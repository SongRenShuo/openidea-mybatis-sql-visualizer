//! The performance rule set.
//!
//! Rules never return prose: each finding carries a stable `message_key` and a
//! structured `detail` payload. The 22 canonical rules mirror the IntelliJ
//! edition (`PerfRulesBatch1..5`) one-for-one so a future parity harness can
//! diff them; five extension rules cover anti-patterns required by the lane
//! card that the IntelliJ set does not contain; seven write-safety rules cover
//! C-25's unbounded-write classes. `CANONICAL_RULE_IDS`,
//! `EXTENSION_RULE_IDS` and `WRITE_SAFETY_RULE_IDS` are public so callers can
//! filter for parity.

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::dialect;
use super::features::{Features, has_row_limit};
use super::sql::{Analysis, StmtKind, SyntaxProblem, TokenKind};

/// The 22 rule ids mirrored from the IntelliJ edition (`PerfRulesBatch1..5`).
pub const CANONICAL_RULE_IDS: [&str; 22] = [
    "missing_where",
    "leading_wildcard_like",
    "select_star",
    "order_by_without_limit",
    "order_by_rand",
    "union_instead_of_union_all",
    "join_without_on",
    "subquery_depth",
    "in_clause_overflow",
    "function_on_column",
    "or_condition_count",
    "distinct_with_join",
    "group_by_without_aggregate",
    "no_limit_large_result",
    "correlated_subquery",
    "implicit_type_conversion",
    "between_on_dates",
    "nested_subquery_in_select",
    "offset_pagination",
    "multiple_group_by_orders",
    "dialect_quote_mismatch",
    "param_limit_exceeded",
];

/// Additional coverage required by the lane card, beyond the IntelliJ set.
pub const EXTENSION_RULE_IDS: [&str; 5] = [
    "not_in_predicate",
    "null_comparison",
    "having_without_group",
    "aggregate_without_group",
    "temporary_table",
];

/// The seven C-25 unbounded-write classes, in detection order.
///
/// They answer one question — "does this UPDATE/DELETE really select specific
/// rows?" — from seven angles the plain `missing_where` check cannot see. A
/// statement produces at most **one** of them; the first class that matches
/// wins, so the report never says the same thing twice.
pub const WRITE_SAFETY_RULE_IDS: [&str; 7] = [
    "unbounded_always_true",
    "unbounded_or_true",
    "unbounded_self_compare",
    "unbounded_like_wildcard",
    "unbounded_subquery_only",
    "unbounded_no_column",
    "unbounded_parse_failure",
];

/// The id of the plain "no WHERE at all" rule. Kept apart from
/// [`WRITE_SAFETY_RULE_IDS`] because its id, severity and payload predate C-25
/// and callers match on them.
const MISSING_WHERE_RULE_ID: &str = "missing_where";

/// Does this rule id mean "the write is not bounded to specific rows"?
///
/// `check()` builds its `unbounded_write` verdict from this, so a new class
/// cannot ship without the verdict following it — the two used to be able to
/// disagree.
pub(crate) fn is_unbounded_write_rule(rule_id: &str) -> bool {
    rule_id == MISSING_WHERE_RULE_ID || WRITE_SAFETY_RULE_IDS.contains(&rule_id)
}

/// Severity levels, serialized lower-case (`error` / `warn` / `info`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Severity {
    Error,
    Warn,
    Info,
}

/// One performance finding. `detail` is structured JSON, never a sentence.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Finding {
    pub rule_id: String,
    pub message_key: String,
    pub severity: Severity,
    pub range: Option<(u32, u32)>,
    pub detail: Value,
}

/// Run every rule against `sql` for `dialect`.
///
/// `dialect` is a plain name (see `super::dialect` for accepted aliases). An
/// unknown or empty name is read as MySQL, the way the reference's
/// `DialectRegistry.byName` resolves it, so the quote-mismatch rule is judged
/// against MySQL's quoting too instead of staying silent.
pub(crate) fn evaluate(sa: &Analysis, dialect: &str) -> Vec<Finding> {
    let f = Features::extract(sa);
    let profile = dialect::profile_or_mysql(dialect);
    let mut out = Vec::new();

    macro_rules! push {
        ($opt:expr) => {
            if let Some(finding) = $opt {
                out.push(finding);
            }
        };
    }

    push!(missing_where(sa, &f));
    push!(unbounded_write(sa));
    push!(leading_wildcard(sa, &f));
    push!(select_star(sa, &f));
    push!(order_by_without_limit(sa, &f));
    push!(order_by_rand(sa, &f));
    push!(union_without_all(sa, &f));
    push!(join_without_on(&f));
    push!(subquery_depth(&f));
    push!(in_clause_overflow(&f));
    push!(function_on_column(sa, &f));
    push!(or_condition_count(sa, &f));
    push!(distinct_with_join(&f));
    push!(group_by_without_aggregate(&f));
    push!(no_limit_large_result(&f));
    push!(correlated_subquery(sa));
    push!(implicit_type_conversion(&f));
    push!(between_on_dates(&f));
    push!(nested_subquery_in_select(&f));
    push!(offset_pagination(&f));
    push!(multiple_group_by_orders(&f));
    push!(dialect_quote_mismatch(sa, profile));
    push!(param_limit_exceeded(&f, dialect));

    // Extension rules.
    push!(not_in_predicate(&f));
    push!(null_comparison(&f));
    push!(having_without_group(&f));
    push!(aggregate_without_group(&f));
    push!(temporary_table(&f));

    out
}

fn finding(
    rule_id: &str,
    message_key: &str,
    severity: Severity,
    range: (u32, u32),
    detail: Value,
) -> Finding {
    Finding {
        rule_id: rule_id.to_string(),
        message_key: message_key.to_string(),
        severity,
        range: Some(range),
        detail,
    }
}

fn tok_range(sa: &Analysis, i: usize) -> (u32, u32) {
    sa.tokens
        .get(i)
        .map(|t| (t.start as u32, t.end as u32))
        .unwrap_or_else(|| sa.stmt_range())
}

fn missing_where(sa: &Analysis, f: &Features) -> Option<Finding> {
    if !f.missing_where {
        return None;
    }
    let statement = match sa.stmt {
        StmtKind::Update => "UPDATE",
        StmtKind::Delete => "DELETE",
        _ => return None,
    };
    Some(finding(
        "missing_where",
        "perf.missing_where",
        Severity::Error,
        sa.stmt_range(),
        json!({ "statement": statement }),
    ))
}

// ---------------------------------------------------------------------------
// C-25: unbounded-write classification
// ---------------------------------------------------------------------------
//
// `missing_where` covers the empty case. The seven classes below cover the
// cases where a WHERE clause exists but does not actually select rows: a
// predicate that is true for every row, one that names no column of the table
// at all, or one whose text cannot be parsed (fail closed — the reference turns
// a JSqlParser `ParseException` into the same verdict).
//
// Only `UPDATE` / `DELETE` are classified: `WHERE 1 = 1` reads nothing, so a
// SELECT is never reported.

/// One unbounded-write shape, with the evidence the finding carries.
#[derive(Debug, Clone, PartialEq, Eq)]
enum UnboundedWrite {
    /// The whole predicate is a constant that is always true (`1 = 1`, `TRUE`).
    AlwaysTrue { predicate: String },
    /// One `OR` branch is always true, so the rest of the predicate is moot.
    OrTrue { branch: String },
    /// A column compared with itself (`id = id`): true for every non-NULL row.
    SelfCompare { column: String },
    /// A bare wildcard `LIKE '%'`: every non-NULL value matches.
    LikeWildcard,
    /// The predicate is a subquery that never looks at the written row.
    SubqueryOnly,
    /// No column of the written table appears anywhere in the predicate.
    NoColumn,
}

impl UnboundedWrite {
    /// `(rule_id, message_key)`. Both are literals: the i18n guard scans source
    /// literals, so a key built by `format!` would ship untranslated.
    fn ids(&self) -> (&'static str, &'static str) {
        match self {
            UnboundedWrite::AlwaysTrue { .. } => {
                ("unbounded_always_true", "perf.unbounded_always_true")
            }
            UnboundedWrite::OrTrue { .. } => ("unbounded_or_true", "perf.unbounded_or_true"),
            UnboundedWrite::SelfCompare { .. } => {
                ("unbounded_self_compare", "perf.unbounded_self_compare")
            }
            UnboundedWrite::LikeWildcard => {
                ("unbounded_like_wildcard", "perf.unbounded_like_wildcard")
            }
            UnboundedWrite::SubqueryOnly => {
                ("unbounded_subquery_only", "perf.unbounded_subquery_only")
            }
            UnboundedWrite::NoColumn => ("unbounded_no_column", "perf.unbounded_no_column"),
        }
    }

    fn class(&self) -> &'static str {
        match self {
            UnboundedWrite::AlwaysTrue { .. } => "always_true",
            UnboundedWrite::OrTrue { .. } => "or_true",
            UnboundedWrite::SelfCompare { .. } => "self_compare",
            UnboundedWrite::LikeWildcard => "like_wildcard",
            UnboundedWrite::SubqueryOnly => "subquery_only",
            UnboundedWrite::NoColumn => "no_column",
        }
    }
}

fn unbounded_write(sa: &Analysis) -> Option<Finding> {
    let statement = match sa.stmt {
        StmtKind::Update => "UPDATE",
        StmtKind::Delete => "DELETE",
        _ => return None,
    };

    // Fail closed: with a broken bracket or an unterminated quote the tokens
    // after the defect were invented by the scanner, so no predicate below can
    // be trusted to bound anything.
    if let Some(problem) = sa.syntax_problem() {
        let defect = match problem {
            SyntaxProblem::ExtraCloseParen(_) => "extra_close_paren",
            SyntaxProblem::UnclosedParen(_) => "unclosed_paren",
            SyntaxProblem::UnterminatedQuote(_) => "unterminated_quote",
        };
        return Some(finding(
            "unbounded_parse_failure",
            "perf.unbounded_parse_failure",
            Severity::Error,
            tok_range(sa, problem.token_index()),
            json!({
                "statement": statement,
                "class": "parse_failure",
                "defect": defect,
            }),
        ));
    }

    let classified = classify_unbounded_write(sa)?;
    let range = sa
        .find_top("WHERE")
        .map(|i| tok_range(sa, i))
        .unwrap_or_else(|| sa.stmt_range());
    let mut detail = json!({
        "statement": statement,
        "class": classified.class(),
    });
    if let Some(fields) = detail.as_object_mut() {
        match &classified {
            UnboundedWrite::AlwaysTrue { predicate } => {
                fields.insert("predicate".to_string(), json!(predicate));
            }
            UnboundedWrite::OrTrue { branch } => {
                fields.insert("branch".to_string(), json!(branch));
            }
            UnboundedWrite::SelfCompare { column } => {
                fields.insert("column".to_string(), json!(column));
            }
            UnboundedWrite::LikeWildcard => {
                fields.insert("pattern".to_string(), json!("%"));
            }
            UnboundedWrite::SubqueryOnly | UnboundedWrite::NoColumn => {}
        }
    }
    let (rule_id, message_key) = classified.ids();
    Some(finding(
        rule_id,
        message_key,
        Severity::Error,
        range,
        detail,
    ))
}

/// Which class, if any, the statement's `WHERE` clause falls into.
fn classify_unbounded_write(sa: &Analysis) -> Option<UnboundedWrite> {
    let (start, end) = where_payload(sa)?;
    let whole = strip_outer_parens(sa, start, end);

    // 1. The whole predicate is a constant true.
    if literal_truth(sa, whole.0, whole.1) == Some(true) {
        return Some(UnboundedWrite::AlwaysTrue {
            predicate: span_text(sa, whole.0, whole.1),
        });
    }

    // 2. One `OR` branch is a constant true — the others cannot matter.
    let disjuncts = split_at_top(sa, start, end, "OR");
    if disjuncts.len() > 1
        && let Some((branch_start, branch_end)) = disjuncts.iter().find_map(|(from, to)| {
            let (from, to) = strip_outer_parens(sa, *from, *to);
            (literal_truth(sa, from, to) == Some(true)).then_some((from, to))
        })
    {
        return Some(UnboundedWrite::OrTrue {
            branch: span_text(sa, branch_start, branch_end),
        });
    }

    // 3. The predicate *is* a subquery that never mentions the written row.
    if subquery_only(sa, start, end) {
        return Some(UnboundedWrite::SubqueryOnly);
    }

    // 4.-5. Every conjunct is vacuous: some compare a column with itself or
    // match everything with `LIKE '%'`, and none of the others bound anything.
    let mut self_compare_column: Option<String> = None;
    let mut wildcard_like = false;
    let mut all_vacuous = true;
    for (from, to) in split_at_top(sa, start, end, "AND") {
        let (from, to) = strip_outer_parens(sa, from, to);
        if let Some(column) = self_compare(sa, from, to) {
            self_compare_column.get_or_insert(column);
        } else if is_wildcard_like(sa, from, to) {
            wildcard_like = true;
        } else if literal_truth(sa, from, to) != Some(true) {
            all_vacuous = false;
            break;
        }
    }
    if all_vacuous {
        if let Some(column) = self_compare_column {
            return Some(UnboundedWrite::SelfCompare { column });
        }
        if wildcard_like {
            return Some(UnboundedWrite::LikeWildcard);
        }
    }

    // 6. Nothing in the predicate is a column of the written table.
    if !(start..end).any(|i| is_column_ref(sa, i)) {
        return Some(UnboundedWrite::NoColumn);
    }

    None
}

/// Token span of the top-level `WHERE` payload.
fn where_payload(sa: &Analysis) -> Option<(usize, usize)> {
    let where_index = sa.find_top("WHERE")?;
    let start = where_index + 1;
    let end = sa.clause_end(start);
    (start < end).then_some((start, end))
}

/// Split `[start, end)` at top-level occurrences of `keyword`.
fn split_at_top(sa: &Analysis, start: usize, end: usize, keyword: &str) -> Vec<(usize, usize)> {
    let mut out = Vec::new();
    let mut item = start;
    for i in start..end {
        if sa.is_top(i) && sa.is_word_at(i, keyword) {
            out.push((item, i));
            item = i + 1;
        }
    }
    out.push((item, end));
    out
}

/// Drop parentheses that wrap the whole span (`( a = 1 )` → `a = 1`).
fn strip_outer_parens(sa: &Analysis, start: usize, end: usize) -> (usize, usize) {
    let (mut start, mut end) = (start, end);
    while end > start + 1
        && sa.tokens.get(start).is_some_and(|t| t.is_punct('('))
        && matching_paren(sa, start) == Some(end - 1)
    {
        start += 1;
        end -= 1;
    }
    (start, end)
}

/// Source text of a token span, for the finding's evidence field.
fn span_text(sa: &Analysis, start: usize, end: usize) -> String {
    let from = sa.tokens.get(start).map(|t| t.start).unwrap_or(0);
    let to = sa
        .tokens
        .get(end.saturating_sub(1))
        .map(|t| t.end)
        .unwrap_or(from);
    sa.sql.get(from..to).unwrap_or_default().trim().to_string()
}

/// Evaluate a predicate that does not depend on any row.
///
/// `Some(true)` only for what the scanner can prove is always true: `TRUE`, a
/// non-zero number, or a comparison between two literals. Everything that
/// depends on data is `None` — the caller never guesses.
fn literal_truth(sa: &Analysis, start: usize, end: usize) -> Option<bool> {
    let (start, end) = strip_outer_parens(sa, start, end);
    match end.checked_sub(start)? {
        1 => {
            let token = sa.tokens.get(start)?;
            match token.kind {
                TokenKind::Word => match token.upper.as_str() {
                    "TRUE" => Some(true),
                    "FALSE" => Some(false),
                    _ => None,
                },
                TokenKind::Number => token
                    .number_value()
                    .and_then(|text| text.parse::<f64>().ok())
                    .map(|value| value != 0.0),
                _ => None,
            }
        }
        3 => {
            let lhs = sa.tokens.get(start)?;
            let op = sa.tokens.get(start + 1)?;
            let rhs = sa.tokens.get(start + 2)?;
            match (lhs.kind, rhs.kind) {
                (TokenKind::Number, TokenKind::Number) => {
                    let a: f64 = lhs.number_value()?.parse().ok()?;
                    let b: f64 = rhs.number_value()?.parse().ok()?;
                    compare_numbers(&op.text, a, b)
                }
                (TokenKind::Str, TokenKind::Str) => {
                    // Text ordering depends on the collation; only equality is
                    // safe to decide here.
                    let same = lhs.value == rhs.value;
                    match op.text.as_str() {
                        "=" | "==" => Some(same),
                        "<>" | "!=" => Some(!same),
                        _ => None,
                    }
                }
                _ => None,
            }
        }
        _ => None,
    }
}

fn compare_numbers(op: &str, a: f64, b: f64) -> Option<bool> {
    match op {
        "=" | "==" => Some(a == b),
        "<>" | "!=" => Some(a != b),
        "<" => Some(a < b),
        "<=" => Some(a <= b),
        ">" => Some(a > b),
        ">=" => Some(a >= b),
        _ => None,
    }
}

/// `col <op> col` on the same column: `Some(column)` when the span is exactly
/// that, `None` otherwise.
fn self_compare(sa: &Analysis, start: usize, end: usize) -> Option<String> {
    let lhs = sa.read_column_ref(start)?;
    let op_index = column_ref_end(sa, start);
    let op = sa.tokens.get(op_index)?;
    if !matches!(
        op.text.as_str(),
        "=" | "==" | "<" | "<=" | ">" | ">=" | "<>" | "!="
    ) {
        return None;
    }
    let rhs_index = op_index + 1;
    let rhs = sa.read_column_ref(rhs_index)?;
    // The span must be the comparison and nothing else.
    if column_ref_end(sa, rhs_index) != end {
        return None;
    }
    if !lhs.column.eq_ignore_ascii_case(&rhs.column) {
        return None;
    }
    // `a.id = b.id` compares two tables; `id = id` and `t.id = id` do not.
    if let (Some(left), Some(right)) = (lhs.alias.as_deref(), rhs.alias.as_deref())
        && !left.eq_ignore_ascii_case(right)
    {
        return None;
    }
    Some(lhs.column)
}

/// Index just past a column reference starting at `i` (`col`, `t.col`,
/// `s.t.col`).
fn column_ref_end(sa: &Analysis, i: usize) -> usize {
    let mut end = i + 1;
    while end + 1 < sa.len()
        && sa.tokens[end].is_punct('.')
        && sa.tokens[end + 1].ident_name().is_some()
    {
        end += 2;
    }
    end
}

/// Words that stand for a value rather than a column even without parentheses
/// (`WHERE CURRENT_DATE > …`).
const VALUE_WORDS: &[&str] = &[
    "CURRENT_DATE",
    "CURRENT_TIME",
    "CURRENT_TIMESTAMP",
    "CURRENT_USER",
    "LOCALTIME",
    "LOCALTIMESTAMP",
    "SYSDATE",
    "SYSTIMESTAMP",
];

/// Is the token at `i` a column of the statement (as opposed to a keyword, a
/// function name or a value word)?
fn is_column_ref(sa: &Analysis, i: usize) -> bool {
    if sa
        .word_at(i)
        .is_some_and(|word| VALUE_WORDS.contains(&word))
    {
        return false;
    }
    sa.read_column_ref(i).is_some()
}

/// Is the span exactly `<column> LIKE '<only wildcards>'`?
fn is_wildcard_like(sa: &Analysis, start: usize, end: usize) -> bool {
    if end != start + 3 || !sa.is_word_at(start + 1, "LIKE") {
        return false;
    }
    if sa.read_column_ref(start).is_none() {
        return false;
    }
    let Some(pattern) = sa.tokens.get(start + 2).and_then(|t| t.string_value()) else {
        return false;
    };
    // `'%'` / `'%%'` match every non-NULL value; `'%a%'` still excludes values
    // without an `a`, so it is not vacuous.
    !pattern.is_empty() && pattern.chars().all(|c| c == '%')
}

/// Is the whole predicate a subquery that never references the written row?
fn subquery_only(sa: &Analysis, start: usize, end: usize) -> bool {
    let start = if sa.is_word_at(start, "NOT") {
        start + 1
    } else {
        start
    };
    // `EXISTS ( … )` and a bare `( SELECT … )` are the two shapes whose value
    // does not depend on the row being written.
    let (open, inner_start) = if sa.is_word_at(start, "EXISTS") {
        let open = start + 1;
        if !sa.tokens.get(open).is_some_and(|t| t.is_punct('(')) {
            return false;
        }
        (open, open + 1)
    } else if sa.tokens.get(start).is_some_and(|t| t.is_punct('(')) {
        (start, start + 1)
    } else {
        return false;
    };
    if !sa
        .tokens
        .get(inner_start)
        .is_some_and(|t| t.is_word("SELECT"))
    {
        return false;
    }
    let Some(close) = matching_paren(sa, open) else {
        return false;
    };
    // Anything after the subquery is another conjunct, which may bound the
    // write on its own.
    if close + 1 != end {
        return false;
    }

    let inner_sql = sa
        .sql
        .get(sa.tokens[inner_start].start..sa.tokens[close].start)
        .unwrap_or_default();
    let inner = Analysis::parse(inner_sql);
    let tables = inner.table_refs();
    let mut inner_names: Vec<String> = Vec::new();
    for table in &tables {
        if let Some(alias) = &table.alias {
            inner_names.push(alias.clone());
        }
        if let Some(last) = table.name.rsplit('.').next() {
            inner_names.push(last.to_string());
        }
    }
    let table_offsets: Vec<usize> = tables.iter().map(|table| table.pos).collect();

    for i in 0..inner.len() {
        // A table name in the subquery's own `FROM` list is not a column.
        if table_offsets.contains(&inner.tokens[i].start) {
            continue;
        }
        let Some(column) = inner.read_column_ref(i) else {
            continue;
        };
        // A qualifier the subquery does not define points at the outer row —
        // the subquery then runs once per written row and does bound it.
        if let Some(alias) = column.alias.as_deref()
            && !inner_names
                .iter()
                .any(|name| name.eq_ignore_ascii_case(alias))
        {
            return false;
        }
    }
    true
}

fn leading_wildcard(sa: &Analysis, f: &Features) -> Option<Finding> {
    if !f.leading_wildcard {
        return None;
    }
    let pos = (0..sa.len()).find(|&i| {
        sa.is_word_at(i, "LIKE")
            && sa
                .tokens
                .get(i + 1)
                .and_then(|t| t.string_value().or(t.value.as_deref()))
                .is_some_and(|v| v.starts_with('%'))
    })?;
    Some(finding(
        "leading_wildcard_like",
        "perf.leading_wildcard",
        Severity::Warn,
        tok_range(sa, pos),
        json!({ "pattern_position": "leading", "wildcard": "%" }),
    ))
}

fn select_star(sa: &Analysis, f: &Features) -> Option<Finding> {
    if !f.select_star {
        return None;
    }
    let sel = sa.main_select?;
    Some(finding(
        "select_star",
        if f.select_star_with_join {
            "perf.select_star_with_join"
        } else {
            "perf.select_star"
        },
        if f.select_star_with_join {
            Severity::Warn
        } else {
            Severity::Info
        },
        tok_range(sa, sel),
        json!({ "has_join": f.select_star_with_join }),
    ))
}

fn order_by_without_limit(sa: &Analysis, f: &Features) -> Option<Finding> {
    if sa.stmt != StmtKind::Select || f.order_by_count == 0 || has_row_limit(sa) {
        return None;
    }
    let pos = sa.find_top_seq(&["ORDER", "BY"])?;
    Some(finding(
        "order_by_without_limit",
        "perf.order_by_without_limit",
        Severity::Info,
        tok_range(sa, pos),
        json!({ "order_by_items": f.order_by_count }),
    ))
}

fn order_by_rand(sa: &Analysis, f: &Features) -> Option<Finding> {
    if !f.order_by_rand {
        return None;
    }
    let order = sa.find_top_seq(&["ORDER", "BY"])?;
    let end = sa.clause_end(order + 2);
    let (name, pos) = (order + 2..end).find_map(|i| {
        sa.word_at(i)
            .filter(|w| matches!(*w, "RAND" | "RANDOM" | "NEWID"))
            .map(|w| (w.to_string(), i))
    })?;
    Some(finding(
        "order_by_rand",
        "perf.order_by_rand",
        Severity::Warn,
        tok_range(sa, pos),
        json!({ "function": name }),
    ))
}

fn union_without_all(sa: &Analysis, f: &Features) -> Option<Finding> {
    if f.union_count == 0 {
        return None;
    }
    let pos = sa.find_top("UNION")?;
    Some(finding(
        "union_instead_of_union_all",
        "perf.union_instead_of_union_all",
        Severity::Info,
        tok_range(sa, pos),
        json!({ "count": f.union_count, "suggestion": "UNION ALL" }),
    ))
}

fn join_without_on(f: &Features) -> Option<Finding> {
    if !f.join_without_on {
        return None;
    }
    Some(Finding {
        rule_id: "join_without_on".to_string(),
        message_key: "perf.join_without_on".to_string(),
        severity: Severity::Error,
        range: None,
        detail: json!({ "kind": "cartesian_product_risk" }),
    })
}

fn subquery_depth(f: &Features) -> Option<Finding> {
    if f.subquery_depth <= 2 {
        return None;
    }
    Some(Finding {
        rule_id: "subquery_depth".to_string(),
        message_key: "perf.subquery_depth".to_string(),
        severity: Severity::Warn,
        range: None,
        detail: json!({ "depth": f.subquery_depth, "threshold": 2 }),
    })
}

fn in_clause_overflow(f: &Features) -> Option<Finding> {
    if f.big_in_lists == 0 {
        return None;
    }
    Some(Finding {
        rule_id: "in_clause_overflow".to_string(),
        message_key: "perf.in_clause_overflow".to_string(),
        severity: Severity::Warn,
        range: None,
        detail: json!({ "lists": f.big_in_lists, "threshold": 100 }),
    })
}

/// W2-5 / reference `PerfRulesBatch5.ParamLimitRule`: one `IN (...)` list longer
/// than the dialect's hard parameter ceiling.
///
/// This is not a shape warning like [`in_clause_overflow`] — over the ceiling
/// the server refuses the statement (Oracle `ORA-01795`, SQL Server's 2100
/// parameters, PostgreSQL's 65535 bind values), so the severity is `Error`.
/// Two things soften it the way the reference does:
///
/// * a dialect whose ceiling nobody measured (`DM（达梦）` / `KingBase（人大金仓）`,
///   the reference's `UNVERIFIED_LIMIT_DIALECTS`) warns with a key that says the
///   limit is unverified, instead of claiming the statement will fail;
/// * the count comes from this crate's own token scan rather than a parser's AST,
///   so a dialect the reference would call "AST" is not distinguished here. The
///   scan is the conservative one [`in_clause_overflow`] already uses: only
///   top-level commas of a non-subquery `IN (...)` list count, so a miscount can
///   only be a *miss*, never a false alarm on a subquery.
///
/// One finding at most, naming the largest list: the reader fixes one place at a
/// time. The rule never rewrites the SQL — silently splitting a batch would make
/// the preview diverge from what the real run sends.
fn param_limit_exceeded(f: &Features, dialect_name: &str) -> Option<Finding> {
    let limit = dialect::in_list_limit(dialect_name)?;
    let largest = f.in_list_items.iter().copied().max()?;
    if largest <= limit.limit {
        return None;
    }
    let (message_key, severity) = if limit.verified {
        ("perf.param_limit_exceeded", Severity::Error)
    } else {
        ("perf.param_limit_exceeded_unverified", Severity::Warn)
    };
    Some(Finding {
        rule_id: "param_limit_exceeded".to_string(),
        message_key: message_key.to_string(),
        severity,
        range: None,
        detail: json!({
            "items": largest,
            "limit": limit.limit,
            "dialect": limit.dialect,
            "verified": limit.verified,
        }),
    })
}

fn function_on_column(sa: &Analysis, f: &Features) -> Option<Finding> {
    if !f.function_on_column {
        return None;
    }
    let w = sa.find_top("WHERE")?;
    let end = sa.clause_end(w + 1);
    let mut names = Vec::new();
    let mut first = None;
    let mut i = w + 1;
    while i < end {
        let Some(word) = sa.word_at(i) else {
            i += 1;
            continue;
        };
        if super::sql::is_keyword(word) || !sa.tokens.get(i + 1).is_some_and(|t| t.is_punct('(')) {
            i += 1;
            continue;
        }
        if let Some(col) = sa.read_column_ref(i + 2)
            && !sa.tokens.get(i + 2).is_some_and(|t| t.is_punct('('))
        {
            names.push(format!("{}({})", word, col.column));
            first.get_or_insert(i);
        }
        i += 1;
    }
    let pos = first?;
    Some(finding(
        "function_on_column",
        "perf.function_on_column",
        Severity::Warn,
        tok_range(sa, pos),
        json!({ "functions": names }),
    ))
}

fn or_condition_count(sa: &Analysis, f: &Features) -> Option<Finding> {
    if f.or_count <= 3 {
        return None;
    }
    let w = sa.find_top("WHERE")?;
    Some(finding(
        "or_condition_count",
        "perf.or_condition_count",
        Severity::Info,
        tok_range(sa, w),
        json!({ "count": f.or_count, "threshold": 3 }),
    ))
}

fn distinct_with_join(f: &Features) -> Option<Finding> {
    if !f.distinct || f.join_count == 0 {
        return None;
    }
    Some(Finding {
        rule_id: "distinct_with_join".to_string(),
        message_key: "perf.distinct_with_join".to_string(),
        severity: Severity::Info,
        range: None,
        detail: json!({ "join_count": f.join_count }),
    })
}

fn group_by_without_aggregate(f: &Features) -> Option<Finding> {
    if !f.group_by || f.select_has_aggregate {
        return None;
    }
    Some(Finding {
        rule_id: "group_by_without_aggregate".to_string(),
        message_key: "perf.group_by_without_aggregate".to_string(),
        severity: Severity::Info,
        range: None,
        detail: json!({ "group_by_items": f.group_by_count }),
    })
}

fn no_limit_large_result(f: &Features) -> Option<Finding> {
    if f.stmt != Some(StmtKind::Select) || f.join_count < 2 || !f.no_limit || f.has_where {
        return None;
    }
    Some(Finding {
        rule_id: "no_limit_large_result".to_string(),
        message_key: "perf.no_limit_large_result".to_string(),
        severity: Severity::Warn,
        range: None,
        detail: json!({ "join_count": f.join_count, "has_where": false }),
    })
}

/// A subquery that references a table alias declared only by the outer query.
fn correlated_subquery(sa: &Analysis) -> Option<Finding> {
    let outer = sa.table_refs();
    let mut outer_aliases: Vec<String> = Vec::new();
    for tr in &outer {
        if let Some(a) = &tr.alias {
            outer_aliases.push(a.clone());
        }
        if let Some(last) = tr.name.rsplit('.').next() {
            outer_aliases.push(last.to_string());
        }
    }
    if outer_aliases.is_empty() {
        return None;
    }

    for open in 0..sa.len() {
        if !sa.tokens[open].is_punct('(')
            || !sa.tokens.get(open + 1).is_some_and(|t| t.is_word("SELECT"))
        {
            continue;
        }
        let Some(close) = matching_paren(sa, open) else {
            continue;
        };
        let inner_sql = &sa.sql[sa.tokens[open].start..sa.tokens[close].end];
        let inner = Analysis::parse(inner_sql);
        let mut inner_aliases: Vec<String> = Vec::new();
        for tr in inner.table_refs() {
            if let Some(a) = &tr.alias {
                inner_aliases.push(a.clone());
            }
            if let Some(last) = tr.name.rsplit('.').next() {
                inner_aliases.push(last.to_string());
            }
        }
        for i in 0..inner.len() {
            let Some(q) = inner.tokens[i].ident_name() else {
                continue;
            };
            let qualified = inner.tokens.get(i + 1).is_some_and(|t| t.is_punct('.'));
            if !qualified {
                continue;
            }
            let refers_outer = outer_aliases.iter().any(|a| a.eq_ignore_ascii_case(q));
            let locally_bound = inner_aliases.iter().any(|a| a.eq_ignore_ascii_case(q));
            if refers_outer && !locally_bound {
                return Some(finding(
                    "correlated_subquery",
                    "perf.correlated_subquery",
                    Severity::Warn,
                    tok_range(sa, open),
                    json!({ "outer_alias": q }),
                ));
            }
        }
    }
    None
}

fn matching_paren(sa: &Analysis, open: usize) -> Option<usize> {
    let mut level = 0i32;
    for i in open..sa.len() {
        if sa.tokens[i].is_punct('(') {
            level += 1;
        } else if sa.tokens[i].is_punct(')') {
            level -= 1;
            if level == 0 {
                return Some(i);
            }
        }
    }
    None
}

fn implicit_type_conversion(f: &Features) -> Option<Finding> {
    if f.implicit_type_columns.is_empty() {
        return None;
    }
    Some(Finding {
        rule_id: "implicit_type_conversion".to_string(),
        message_key: "perf.implicit_type_conversion".to_string(),
        severity: Severity::Warn,
        range: None,
        detail: json!({
            "columns": f.implicit_type_columns,
            "heuristic": "column_name",
            "note_key": "perf.implicit_type_conversion.heuristic",
        }),
    })
}

fn between_on_dates(f: &Features) -> Option<Finding> {
    if f.between_count == 0 {
        return None;
    }
    Some(Finding {
        rule_id: "between_on_dates".to_string(),
        message_key: "perf.between_on_dates".to_string(),
        severity: Severity::Info,
        range: None,
        detail: json!({ "count": f.between_count }),
    })
}

fn nested_subquery_in_select(f: &Features) -> Option<Finding> {
    if f.nested_subquery_in_select == 0 {
        return None;
    }
    Some(Finding {
        rule_id: "nested_subquery_in_select".to_string(),
        message_key: "perf.nested_subquery_in_select".to_string(),
        severity: Severity::Info,
        range: None,
        detail: json!({ "count": f.nested_subquery_in_select }),
    })
}

fn offset_pagination(f: &Features) -> Option<Finding> {
    let offset = f.offset?;
    if offset <= 1000 {
        return None;
    }
    Some(Finding {
        rule_id: "offset_pagination".to_string(),
        message_key: "perf.offset_pagination".to_string(),
        severity: Severity::Info,
        range: None,
        detail: json!({ "offset": offset, "threshold": 1000 }),
    })
}

fn multiple_group_by_orders(f: &Features) -> Option<Finding> {
    if f.group_by_count < 3 || f.order_by_count < 2 {
        return None;
    }
    Some(Finding {
        rule_id: "multiple_group_by_orders".to_string(),
        message_key: "perf.multiple_group_by_orders".to_string(),
        severity: Severity::Info,
        range: None,
        detail: json!({
            "group_by_items": f.group_by_count,
            "order_by_items": f.order_by_count,
        }),
    })
}

/// Double-quoted text can be a string literal (MySQL without ANSI_QUOTES) or a
/// list value. Without an AST the rule stays conservative and skips positions
/// that are syntactically values, so `LIKE "%x"` is not reported as an
/// identifier quote problem.
fn is_literal_position(sa: &Analysis, i: usize) -> bool {
    let Some(prev) = i.checked_sub(1).and_then(|j| sa.tokens.get(j)) else {
        return false;
    };
    matches!(prev.kind, TokenKind::Op)
        || (prev.kind == TokenKind::Word
            && matches!(prev.upper.as_str(), "LIKE" | "IN" | "VALUES" | "VALUE"))
        || prev.is_punct('(')
        || prev.is_punct(',')
}

fn dialect_quote_mismatch(sa: &Analysis, profile: dialect::DialectProfile) -> Option<Finding> {
    let mut offending: Vec<(char, String, usize)> = Vec::new();
    for i in 0..sa.len() {
        if let TokenKind::QuotedIdent(q) = sa.tokens[i].kind
            && !profile.accepts(q)
            && !is_literal_position(sa, i)
        {
            let name = sa.tokens[i]
                .value
                .clone()
                .unwrap_or_else(|| sa.tokens[i].text.clone());
            if !offending
                .iter()
                .any(|(c, n, _)| *c == q && n.eq_ignore_ascii_case(&name))
            {
                offending.push((q, name, i));
            }
        }
    }
    if offending.is_empty() {
        return None;
    }
    // Ambiguous only for MySQL-family double quotes; everything else is a
    // guaranteed syntax error in that dialect.
    let ambiguous = offending
        .iter()
        .find(|(q, _, _)| *q == '"' && profile.mysql_family);
    let accepted: String = {
        let mut chars = profile.accepted_quotes.to_vec();
        chars.sort_unstable();
        chars
            .iter()
            .map(|c| c.to_string())
            .collect::<Vec<_>>()
            .join("/")
    };
    match ambiguous {
        Some((q, _, pos)) => Some(finding(
            "dialect_quote_mismatch",
            "perf.dialect_quote_mismatch_ansi_quotes",
            Severity::Warn,
            tok_range(sa, *pos),
            json!({
                "quote": q.to_string(),
                "dialect": profile.name,
                "accepted": accepted,
                "ambiguous": true,
                "identifiers": offending.iter().map(|(_, n, _)| n).collect::<Vec<_>>(),
            }),
        )),
        None => {
            let (q, _, pos) = offending[0];
            Some(finding(
                "dialect_quote_mismatch",
                "perf.dialect_quote_mismatch",
                Severity::Error,
                tok_range(sa, pos),
                json!({
                    "quote": q.to_string(),
                    "dialect": profile.name,
                    "accepted": accepted,
                    "ambiguous": false,
                    "identifiers": offending.iter().map(|(_, n, _)| n).collect::<Vec<_>>(),
                }),
            ))
        }
    }
}

// ---------------------------------------------------------------------------
// Extension rules
// ---------------------------------------------------------------------------

fn not_in_predicate(f: &Features) -> Option<Finding> {
    if !f.not_in {
        return None;
    }
    Some(Finding {
        rule_id: "not_in_predicate".to_string(),
        message_key: "perf.not_in".to_string(),
        severity: Severity::Warn,
        range: None,
        detail: json!({ "kind": "not_in", "null_semantics": true }),
    })
}

fn null_comparison(f: &Features) -> Option<Finding> {
    if !f.null_comparison {
        return None;
    }
    Some(Finding {
        rule_id: "null_comparison".to_string(),
        message_key: "perf.null_comparison".to_string(),
        severity: Severity::Warn,
        range: None,
        detail: json!({ "suggest": "IS NULL / IS NOT NULL" }),
    })
}

fn having_without_group(f: &Features) -> Option<Finding> {
    if !f.having_without_group {
        return None;
    }
    Some(Finding {
        rule_id: "having_without_group".to_string(),
        message_key: "perf.having_without_group".to_string(),
        severity: Severity::Warn,
        range: None,
        detail: json!({ "has_having": true, "has_group_by": false }),
    })
}

fn aggregate_without_group(f: &Features) -> Option<Finding> {
    if !f.aggregate_without_group {
        return None;
    }
    Some(Finding {
        rule_id: "aggregate_without_group".to_string(),
        message_key: "perf.aggregate_without_group".to_string(),
        severity: Severity::Info,
        range: None,
        detail: json!({ "has_aggregate": true, "has_group_by": false }),
    })
}

fn temporary_table(f: &Features) -> Option<Finding> {
    if !f.temporary_table {
        return None;
    }
    Some(Finding {
        rule_id: "temporary_table".to_string(),
        message_key: "perf.temporary_table".to_string(),
        severity: Severity::Info,
        range: None,
        detail: json!({ "kind": "temporary_table" }),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn findings(sql: &str) -> Vec<Finding> {
        evaluate(&Analysis::parse(sql), "mysql")
    }

    fn find(sql: &str, rule_id: &str) -> Option<Finding> {
        findings(sql)
            .into_iter()
            .find(|finding| finding.rule_id == rule_id)
    }

    /// Every write-safety rule that fired, so a test can assert "exactly one".
    fn write_safety(sql: &str) -> Vec<String> {
        findings(sql)
            .into_iter()
            .map(|finding| finding.rule_id)
            .filter(|rule_id| is_unbounded_write_rule(rule_id))
            .collect()
    }

    fn detail_field<'a>(finding: &'a Finding, field: &str) -> &'a str {
        finding.detail[field].as_str().unwrap_or_default()
    }

    // -- unbounded_always_true ------------------------------------------------

    #[test]
    fn a_constant_true_predicate_is_an_unbounded_write() {
        // The classic: every dynamic condition was skipped, so the wrapper still
        // emits its `WHERE`.
        let update = find(
            "UPDATE user SET name = 'x' WHERE 1 = 1",
            "unbounded_always_true",
        )
        .expect("1 = 1 is always true");
        assert_eq!(update.message_key, "perf.unbounded_always_true");
        assert_eq!(update.severity, Severity::Error);
        assert_eq!(detail_field(&update, "statement"), "UPDATE");
        assert_eq!(detail_field(&update, "class"), "always_true");
        assert_eq!(detail_field(&update, "predicate"), "1 = 1");

        // Text and ordering comparisons the scanner can decide for itself.
        assert!(find("DELETE FROM user WHERE 'a' = 'a'", "unbounded_always_true").is_some());
        assert!(find("DELETE FROM user WHERE 2 > 1", "unbounded_always_true").is_some());
        // Parentheses around the whole predicate do not hide it.
        assert!(find("DELETE FROM user WHERE (1 = 1)", "unbounded_always_true").is_some());
        // `WHERE TRUE` and `WHERE 1` are the same statement in MySQL.
        assert!(find("DELETE FROM user WHERE TRUE", "unbounded_always_true").is_some());
        assert!(find("DELETE FROM user WHERE 1", "unbounded_always_true").is_some());
    }

    #[test]
    fn a_constant_that_is_not_true_leaves_the_write_bounded() {
        // `1 = 2` matches no row at all: loud, but not unbounded.
        assert!(find("DELETE FROM user WHERE 1 = 2", "unbounded_always_true").is_none());
        assert!(find("DELETE FROM user WHERE FALSE", "unbounded_always_true").is_none());
        assert!(find("DELETE FROM user WHERE 'a' = 'b'", "unbounded_always_true").is_none());
        // A real predicate is never reported.
        assert!(find("DELETE FROM user WHERE id = 1", "unbounded_always_true").is_none());
        // And the family is write-only: reading every row is harmless.
        assert!(write_safety("SELECT id FROM user WHERE 1 = 1").is_empty());
    }

    // -- unbounded_or_true ----------------------------------------------------

    #[test]
    fn an_or_branch_that_is_always_true_defeats_the_rest() {
        let delete = find(
            "DELETE FROM user WHERE id = 1 OR 1 = 1",
            "unbounded_or_true",
        )
        .expect("the OR branch is always true");
        assert_eq!(delete.message_key, "perf.unbounded_or_true");
        assert_eq!(detail_field(&delete, "class"), "or_true");
        assert_eq!(detail_field(&delete, "branch"), "1 = 1");

        assert!(
            find(
                "UPDATE user SET status = 'x' WHERE deleted = 0 OR TRUE",
                "unbounded_or_true"
            )
            .is_some()
        );
        // Parentheses around the branch do not save it.
        assert!(
            find(
                "DELETE FROM user WHERE id = 1 OR (2 > 1)",
                "unbounded_or_true"
            )
            .is_some()
        );
    }

    #[test]
    fn or_branches_that_all_name_rows_are_bounded() {
        assert!(
            find(
                "DELETE FROM user WHERE id = 1 OR id = 2",
                "unbounded_or_true"
            )
            .is_none()
        );
        // A single always-true predicate is the first class, not this one.
        assert_eq!(
            write_safety("DELETE FROM user WHERE 1 = 1"),
            vec!["unbounded_always_true"]
        );
    }

    // -- unbounded_self_compare ----------------------------------------------

    #[test]
    fn a_column_compared_with_itself_is_an_unbounded_write() {
        let delete = find("DELETE FROM user WHERE id = id", "unbounded_self_compare")
            .expect("id = id holds for every non-NULL row");
        assert_eq!(delete.message_key, "perf.unbounded_self_compare");
        assert_eq!(detail_field(&delete, "column"), "id");

        assert!(
            find(
                "UPDATE user SET status = 'x' WHERE updated_at = updated_at",
                "unbounded_self_compare"
            )
            .is_some()
        );
        // A qualified side and a bare side name the same column.
        assert!(
            find(
                "DELETE FROM user WHERE user.name = name",
                "unbounded_self_compare"
            )
            .is_some()
        );
        // An ordering comparison is just as vacuous.
        assert!(find("DELETE FROM user WHERE id >= id", "unbounded_self_compare").is_some());
    }

    #[test]
    fn comparing_two_different_columns_stays_bounded() {
        assert!(
            find(
                "DELETE FROM user WHERE id = other_id",
                "unbounded_self_compare"
            )
            .is_none()
        );
        // Two tables compared column-to-column is a join predicate.
        assert!(
            find(
                "DELETE FROM user WHERE a.id = b.id",
                "unbounded_self_compare"
            )
            .is_none()
        );
        // A self-comparison plus a real condition is bounded by the latter.
        assert!(
            find(
                "DELETE FROM user WHERE id = id AND status = 'A'",
                "unbounded_self_compare"
            )
            .is_none()
        );
    }

    // -- unbounded_like_wildcard ---------------------------------------------

    #[test]
    fn a_bare_wildcard_like_matches_every_row() {
        let delete = find(
            "DELETE FROM user WHERE name LIKE '%'",
            "unbounded_like_wildcard",
        )
        .expect("every non-NULL name matches %");
        assert_eq!(delete.message_key, "perf.unbounded_like_wildcard");
        assert_eq!(detail_field(&delete, "pattern"), "%");

        assert!(
            find(
                "UPDATE user SET status = 'x' WHERE name LIKE '%%'",
                "unbounded_like_wildcard"
            )
            .is_some()
        );
        assert!(
            find(
                "DELETE FROM user WHERE `name` LIKE '%'",
                "unbounded_like_wildcard"
            )
            .is_some()
        );
    }

    #[test]
    fn a_like_that_still_requires_something_is_bounded() {
        assert!(
            find(
                "DELETE FROM user WHERE name LIKE '%abc%'",
                "unbounded_like_wildcard"
            )
            .is_none()
        );
        assert!(
            find(
                "DELETE FROM user WHERE name LIKE 'abc%'",
                "unbounded_like_wildcard"
            )
            .is_none()
        );
        // The wildcard alone is vacuous, but another conjunct bounds the write.
        assert!(
            find(
                "DELETE FROM user WHERE name LIKE '%' AND id > 10",
                "unbounded_like_wildcard"
            )
            .is_none()
        );
    }

    // -- unbounded_subquery_only ---------------------------------------------

    #[test]
    fn a_subquery_that_ignores_the_written_row_is_an_unbounded_write() {
        let delete = find(
            "DELETE FROM user WHERE EXISTS (SELECT 1)",
            "unbounded_subquery_only",
        )
        .expect("SELECT 1 does not look at user");
        assert_eq!(delete.message_key, "perf.unbounded_subquery_only");
        assert_eq!(detail_field(&delete, "class"), "subquery_only");

        assert!(
            find(
                "UPDATE user SET status = 'x' WHERE EXISTS (SELECT 1 FROM flag WHERE flag.id = 1)",
                "unbounded_subquery_only"
            )
            .is_some()
        );
        // A bare parenthesised query is the same predicate.
        assert!(
            find(
                "DELETE FROM user WHERE (SELECT count(*) FROM flag)",
                "unbounded_subquery_only"
            )
            .is_some()
        );
    }

    #[test]
    fn a_correlated_subquery_still_bounds_the_write() {
        // `user.deleted` points at the outer row: the subquery runs per row.
        assert!(
            find(
                "DELETE FROM user WHERE EXISTS (SELECT 1 FROM flag WHERE user.deleted = 0)",
                "unbounded_subquery_only"
            )
            .is_none()
        );
        // Another conjunct after the subquery may bound it on its own.
        assert!(
            find(
                "DELETE FROM user WHERE EXISTS (SELECT 1) AND id = 1",
                "unbounded_subquery_only"
            )
            .is_none()
        );
        // An IN list of keys is a real filter.
        assert!(
            find(
                "DELETE FROM user WHERE id IN (SELECT id FROM tmp)",
                "unbounded_subquery_only"
            )
            .is_none()
        );
    }

    // -- unbounded_no_column -------------------------------------------------

    #[test]
    fn a_predicate_that_names_no_column_is_an_unbounded_write() {
        let update = find(
            "UPDATE user SET name = 'x' WHERE NOW() > '2020-01-01'",
            "unbounded_no_column",
        )
        .expect("NOW() is the same for every row");
        assert_eq!(update.message_key, "perf.unbounded_no_column");
        assert_eq!(detail_field(&update, "class"), "no_column");

        assert!(find("DELETE FROM user WHERE ? = ?", "unbounded_no_column").is_some());
        assert!(
            find(
                "DELETE FROM user WHERE CURRENT_DATE > '2020-01-01'",
                "unbounded_no_column"
            )
            .is_some()
        );
    }

    #[test]
    fn a_predicate_that_names_a_column_is_bounded() {
        assert!(find("DELETE FROM user WHERE id = ?", "unbounded_no_column").is_none());
        assert!(
            find(
                "DELETE FROM user WHERE status IN ('A', 'B')",
                "unbounded_no_column"
            )
            .is_none()
        );
        // The column may hide inside a function argument.
        assert!(
            find(
                "DELETE FROM user WHERE DATE(created_at) = '2020-01-01'",
                "unbounded_no_column"
            )
            .is_none()
        );
    }

    // -- unbounded_parse_failure ---------------------------------------------

    #[test]
    fn a_bracket_without_its_partner_fails_closed() {
        let unclosed = find("DELETE FROM user WHERE (id = 1", "unbounded_parse_failure")
            .expect("the parenthesis never closes");
        assert_eq!(unclosed.message_key, "perf.unbounded_parse_failure");
        assert_eq!(detail_field(&unclosed, "defect"), "unclosed_paren");
        assert_eq!(detail_field(&unclosed, "statement"), "DELETE");

        let extra = find("DELETE FROM user WHERE id = 1)", "unbounded_parse_failure")
            .expect("the closing parenthesis has no partner");
        assert_eq!(detail_field(&extra, "defect"), "extra_close_paren");
    }

    #[test]
    fn a_quote_that_never_closes_fails_closed() {
        let update = find(
            "UPDATE user SET name = 'x' WHERE status = 'abc",
            "unbounded_parse_failure",
        )
        .expect("the literal runs to end of input");
        assert_eq!(detail_field(&update, "defect"), "unterminated_quote");
        // A quoted identifier is just as fatal.
        assert!(
            find(
                "DELETE FROM user WHERE `name = 'x'",
                "unbounded_parse_failure"
            )
            .is_some()
        );
        // A closed literal of the same shape is fine, doubled quote included.
        assert!(
            find(
                "DELETE FROM user WHERE name = 'it''s'",
                "unbounded_parse_failure"
            )
            .is_none()
        );
    }

    // -- family-level guarantees ---------------------------------------------

    #[test]
    fn missing_where_keeps_its_id_and_stays_the_only_finding() {
        let hits = findings("DELETE FROM user");
        let ids: Vec<&str> = hits.iter().map(|hit| hit.rule_id.as_str()).collect();
        assert_eq!(ids, vec!["missing_where"]);
        assert_eq!(hits[0].message_key, "perf.missing_where");
        assert_eq!(hits[0].severity, Severity::Error);
        assert_eq!(hits[0].detail["statement"], "DELETE");

        let update = findings("UPDATE user SET name = 'x'");
        assert_eq!(update.len(), 1);
        assert_eq!(update[0].rule_id, "missing_where");
    }

    #[test]
    fn one_statement_produces_at_most_one_write_safety_class() {
        // `1 = 1` is also "no column"; the first class wins and reports once.
        assert_eq!(
            write_safety("UPDATE user SET name = 'x' WHERE 1 = 1"),
            vec!["unbounded_always_true"]
        );
        assert_eq!(
            write_safety("DELETE FROM user WHERE id = id"),
            vec!["unbounded_self_compare"]
        );
        // A bounded write produces nothing from the family.
        assert!(write_safety("DELETE FROM user WHERE id = 1 AND status = 'A'").is_empty());
    }

    #[test]
    fn the_verdict_helper_covers_missing_where_and_every_class() {
        assert!(is_unbounded_write_rule("missing_where"));
        for rule_id in WRITE_SAFETY_RULE_IDS {
            assert!(is_unbounded_write_rule(rule_id), "{rule_id}");
            assert!(!CANONICAL_RULE_IDS.contains(&rule_id), "{rule_id}");
            assert!(!EXTENSION_RULE_IDS.contains(&rule_id), "{rule_id}");
            assert_eq!(
                WRITE_SAFETY_RULE_IDS
                    .iter()
                    .filter(|other| **other == rule_id)
                    .count(),
                1,
                "{rule_id} is listed twice"
            );
        }
        assert!(!is_unbounded_write_rule("select_star"));
        assert!(!is_unbounded_write_rule("leading_wildcard_like"));
    }
}
