//! MyBatis-Plus interceptor semantics for the preview (C14).
//!
//! The reference edition resolves the entity (`TableInfo`) and then injects
//! clauses into its structured statement model: `TenantLineEnhancer`,
//! `PaginationSimulator`, `injectLogicDeleteCondition`. This build has no
//! entity and no SQL AST — a mapper statement is text with `?` placeholders —
//! so the same semantics are applied to the rendered text, and only when the
//! settings page turns them on:
//!
//! | interceptor | shape | statements |
//! | --- | --- | --- |
//! | logic delete | `AND deleted = 0` (a literal, like the reference) | SELECT / DELETE |
//! | tenant line | `AND tenant_id = ?` (a placeholder + its value) | SELECT / UPDATE / DELETE |
//! | pagination | `LIMIT ?, ?` / `LIMIT ? OFFSET ?` / `OFFSET ? ROWS FETCH NEXT ? ROWS ONLY` | SELECT |
//! | table prefix | `FROM sys_user` | every statement |
//!
//! Three rules keep this honest:
//!
//! - a column the statement already mentions is not injected a second time
//!   (the reference's `conditionReferencesColumn`), and the page is told so;
//! - a statement that already has `LIMIT` / `OFFSET` / `FETCH` is left alone;
//! - rewriting table names is the one heuristic here — the words after
//!   `FROM` / `JOIN` / `INTO` / `UPDATE` are taken to be tables. A rewrite sets
//!   `partial`, per the product rule that a guessed name is never `exact`.
//!
//! Insert statements get no tenant column: the reference adds it to the INSERT
//! column list through the entity's fields (`BatchOperationConverter`), and
//! aligning a column list with its value list from text alone would be guesswork.

use crate::core::dialect::oracle_limit::{OracleLimitShape, hint_key as oracle_limit_hint_key};
use crate::core::dialect::{Dialect, LimitValue, PaginationStyle};

pub const KEY_LOGIC_DELETE: &str = "preview.intercept.logicDelete";
pub const KEY_TENANT: &str = "preview.intercept.tenant";
pub const KEY_PAGINATION: &str = "preview.intercept.pagination";
pub const KEY_TABLE_PREFIX: &str = "preview.intercept.tablePrefix";
pub const KEY_TABLE_SUFFIX: &str = "preview.intercept.tableSuffix";
pub const KEY_REMOVE_TABLE_PREFIX: &str = "preview.intercept.removeTablePrefix";
pub const KEY_REMOVE_TABLE_SUFFIX: &str = "preview.intercept.removeTableSuffix";
pub const KEY_SKIP_EXISTING: &str = "preview.intercept.skipExisting";
pub const KEY_TABLE_NOT_PREFIXED: &str = "preview.intercept.tableNotPrefixed";
pub const KEY_PAGINATION_ORDER_BY: &str = "preview.intercept.paginationOrderBy";

/// A column and the value it is compared with.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ColumnValue {
    pub column: String,
    pub value: String,
}

/// The page the pagination interceptor simulates (`Page(current, size)`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Page {
    pub current: i64,
    pub size: i64,
}

impl Page {
    fn offset(self) -> i64 {
        (self.current.max(1) - 1).saturating_mul(self.size.max(0))
    }
}

/// What the settings page asks the render to simulate.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct InterceptConfig {
    pub logic_delete: Option<ColumnValue>,
    pub tenant: Option<ColumnValue>,
    pub pagination: Option<Page>,
    /// Non-empty means "prepend this to every table name".
    pub table_prefix: Option<String>,
    /// Non-empty means "append this to every table name".
    pub table_suffix: Option<String>,
    /// `;`-separated: the first entry a table name starts with is removed.
    pub remove_prefix: Option<String>,
    /// `;`-separated: the first entry a table name ends with is removed.
    pub remove_suffix: Option<String>,
    /// C-63: which Oracle pagination shape the runtime is believed to use.
    ///
    /// Nothing in this edition probes the Hibernate major or the Oracle server
    /// version, so production always passes [`OracleLimitShape::UNKNOWN`], which
    /// keeps the `FETCH` tail and never guesses a `ROWNUM` wrapper. A future
    /// version probe — or a test — fills it in to select the wrapper.
    pub oracle_shape: OracleLimitShape,
}

impl InterceptConfig {
    /// True when nothing is switched on, so the render can skip the work.
    pub fn is_empty(&self) -> bool {
        self.logic_delete.is_none()
            && self.tenant.is_none()
            && self.pagination.is_none()
            && self.table_rules().is_none()
    }

    /// The four `table.*` rows as one bundle, `None` when all of them are blank.
    fn table_rules(&self) -> Option<TableRules> {
        let rules = TableRules::from_config(self);
        (!rules.is_empty()).then_some(rules)
    }
}

/// The table-name mapping the `table.*` rows ask for, applied in one pass.
///
/// Symmetric to the prefix: a table is renamed by stripping the configured
/// prefix/suffix first and adding the configured ones after, so
/// `table.removePrefix = "t_"` plus `table.prefix = "sys_"` turns `t_user` into
/// `sys_user`. The removal lists are `;`-separated and only the first entry that
/// matches is removed, which is what the settings page promises.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct TableRules {
    prefix: String,
    suffix: String,
    remove_prefix: Vec<String>,
    remove_suffix: Vec<String>,
}

impl TableRules {
    fn from_config(config: &InterceptConfig) -> Self {
        let single = |value: &Option<String>| {
            value
                .as_deref()
                .map(str::trim)
                .unwrap_or_default()
                .to_string()
        };
        let list = |value: &Option<String>| {
            value
                .as_deref()
                .map(|value| {
                    value
                        .split(';')
                        .map(str::trim)
                        .filter(|rule| !rule.is_empty())
                        .map(str::to_string)
                        .collect()
                })
                .unwrap_or_default()
        };
        Self {
            prefix: single(&config.table_prefix),
            suffix: single(&config.table_suffix),
            remove_prefix: list(&config.remove_prefix),
            remove_suffix: list(&config.remove_suffix),
        }
    }

    fn is_empty(&self) -> bool {
        self.prefix.is_empty()
            && self.suffix.is_empty()
            && self.remove_prefix.is_empty()
            && self.remove_suffix.is_empty()
    }

    /// The table's name after the mapping, or `None` when the rules leave it
    /// alone (so the caller can leave the statement's text untouched).
    fn rename(&self, name: &str) -> Option<String> {
        let mut body = name;
        if let Some(rule) = self
            .remove_prefix
            .iter()
            .find(|rule| body.starts_with(rule.as_str()))
        {
            body = &body[rule.len()..];
        }
        if let Some(rule) = self
            .remove_suffix
            .iter()
            .find(|rule| body.ends_with(rule.as_str()))
        {
            body = &body[..body.len() - rule.len()];
        }
        let renamed = format!("{}{}{}", self.prefix, body, self.suffix);
        (renamed != name).then_some(renamed)
    }
}

/// A `?` the interceptor appended, with the name the parameter pane shows.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InjectedParam {
    pub name: String,
    pub value: String,
}

/// One thing the simulation did (or refused to do), keyed for the page.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InterceptNote {
    pub message_key: &'static str,
    pub detail: String,
}

/// What the simulated statement looks like.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InterceptOutcome {
    pub sql: String,
    /// The appended placeholders, in SQL order (they follow the statement's own
    /// `?`, so the parameter list stays aligned with the SQL).
    pub params: Vec<InjectedParam>,
    pub notes: Vec<InterceptNote>,
    /// A table name was rewritten: the render is `partial`.
    pub partial: bool,
}

impl InterceptOutcome {
    fn unchanged(sql: &str) -> Self {
        Self {
            sql: sql.to_string(),
            params: Vec::new(),
            notes: Vec::new(),
            partial: false,
        }
    }
}

/// Applies the switched-on interceptors to a rendered statement.
pub fn apply(sql: &str, dialect: Option<&Dialect>, config: &InterceptConfig) -> InterceptOutcome {
    if config.is_empty() || sql.trim().is_empty() {
        return InterceptOutcome::unchanged(sql);
    }
    let (body, terminator) = split_terminator(sql);
    let kind = statement_kind(body);
    if kind == StatementKind::Other {
        // A statement no interceptor rewrites (`WITH …` included: the shape
        // would need a real parser to place a WHERE).
        return InterceptOutcome::unchanged(sql);
    }

    let mut out = InterceptOutcome::unchanged(sql);
    let mut text = body.to_string();

    if let Some(rules) = config.table_rules() {
        let (rewritten, skipped) = rewrite_tables(&text, &rules);
        if rewritten != text {
            out.partial = true;
            // One note per configured rule, in the settings page's order, so
            // the reader sees every rule that shaped the name.
            let remove_prefix = rules.remove_prefix.join(";");
            let remove_suffix = rules.remove_suffix.join(";");
            for (key, rule) in [
                (KEY_TABLE_PREFIX, rules.prefix.as_str()),
                (KEY_TABLE_SUFFIX, rules.suffix.as_str()),
                (KEY_REMOVE_TABLE_PREFIX, remove_prefix.as_str()),
                (KEY_REMOVE_TABLE_SUFFIX, remove_suffix.as_str()),
            ] {
                if !rule.is_empty() {
                    out.notes.push(InterceptNote {
                        message_key: key,
                        detail: rule.to_string(),
                    });
                }
            }
            text = rewritten;
        }
        for name in skipped {
            out.notes.push(InterceptNote {
                message_key: KEY_TABLE_NOT_PREFIXED,
                detail: name,
            });
        }
    }

    if matches!(kind, StatementKind::Select | StatementKind::Delete)
        && let Some(logic) = &config.logic_delete
    {
        if column_mentioned(&text, &logic.column) {
            out.notes.push(InterceptNote {
                message_key: KEY_SKIP_EXISTING,
                detail: logic.column.clone(),
            });
        } else {
            let condition = format!("{} = {}", logic.column, literal(&logic.value));
            text = append_condition(&text, &condition);
            out.notes.push(InterceptNote {
                message_key: KEY_LOGIC_DELETE,
                detail: condition,
            });
        }
    }

    if matches!(
        kind,
        StatementKind::Select | StatementKind::Update | StatementKind::Delete
    ) && let Some(tenant) = &config.tenant
    {
        if column_mentioned(&text, &tenant.column) {
            out.notes.push(InterceptNote {
                message_key: KEY_SKIP_EXISTING,
                detail: tenant.column.clone(),
            });
        } else {
            let condition = format!("{} = ?", tenant.column);
            text = append_condition(&text, &condition);
            out.params.push(InjectedParam {
                name: tenant.column.clone(),
                value: tenant.value.clone(),
            });
            out.notes.push(InterceptNote {
                message_key: KEY_TENANT,
                detail: condition,
            });
        }
    }

    if kind == StatementKind::Select
        && let Some(page) = config.pagination
    {
        // A statement that already paginates itself (`ROWNUM` included) is left
        // alone, exactly like one that already has a `LIMIT`.
        if has_top_level(&text, &["LIMIT", "OFFSET", "FETCH", "ROWNUM"]) {
            out.notes.push(InterceptNote {
                message_key: KEY_SKIP_EXISTING,
                detail: "LIMIT".to_string(),
            });
        } else {
            let shape = config.oracle_shape;
            let style = dialect
                .map(|dialect| dialect.capabilities.pagination)
                .unwrap_or(PaginationStyle::Pg);
            // C-63: Oracle's `ROWNUM` shape is a whole-statement wrapper, not a
            // tail. It is selected only when the shape decision says so; an
            // unprobed shape keeps the `FETCH` tail (fail-closed) and hints.
            let effective = if style == PaginationStyle::OracleFetch && shape.uses_rownum_wrapper()
            {
                PaginationStyle::OracleRownum
            } else {
                style
            };
            // SQL Server's OFFSET/FETCH needs an ORDER BY; without one the
            // simulated statement would not run there.
            let order_by_missing = effective == PaginationStyle::SqlServerOffsetFetch
                && !has_top_level(&text, &["ORDER"]);
            match pagination_clause(effective, shape, page, &text, dialect) {
                PaginationClause::Tail { clause, params } => {
                    text = append_clause(&text, &clause);
                    out.params.extend(params);
                    out.notes.push(InterceptNote {
                        message_key: KEY_PAGINATION,
                        detail: clause,
                    });
                }
                PaginationClause::Wrapper { sql, params } => {
                    text = sql;
                    out.params.extend(params);
                    out.notes.push(InterceptNote {
                        message_key: KEY_PAGINATION,
                        detail: rownum_detail(page),
                    });
                }
            }
            // Oracle's shape is unprobed: say the page is `FETCH`-shaped and
            // never claim the runtime's `ROWNUM` wrapper (C-63, fail-closed).
            if style == PaginationStyle::OracleFetch
                && let Some(key) = oracle_limit_hint_key(shape)
            {
                out.notes.push(InterceptNote {
                    message_key: key,
                    detail: String::new(),
                });
            }
            if order_by_missing {
                out.partial = true;
                out.notes.push(InterceptNote {
                    message_key: KEY_PAGINATION_ORDER_BY,
                    detail: String::new(),
                });
            }
        }
    }

    out.sql = format!("{text}{terminator}");
    out
}

/// What a pagination simulation adds to a statement.
enum PaginationClause {
    /// A tail clause appended after the statement (every style but `ROWNUM`).
    Tail {
        clause: String,
        params: Vec<InjectedParam>,
    },
    /// A whole-statement wrapper (Oracle `ROWNUM`): it replaces the text.
    Wrapper {
        sql: String,
        params: Vec<InjectedParam>,
    },
}

/// The pagination clause in the dialect's shape, plus the values in the order
/// the placeholders appear.
///
/// Every style but [`PaginationStyle::OracleRownum`] renders a tail clause;
/// `OracleRownum` is the wrapper the reference's `renderWrappedLimit` builds, so
/// it goes through [`Dialect::render_limit_wrapped`] (the one `ROWNUM` renderer)
/// with the page's concrete numbers. `dialect` is only read for that wrapper; an
/// unknown dialect never reaches `OracleRownum`.
fn pagination_clause(
    style: PaginationStyle,
    shape: OracleLimitShape,
    page: Page,
    sql: &str,
    dialect: Option<&Dialect>,
) -> PaginationClause {
    let offset = page.offset();
    let size = page.size.max(0);
    let offset_param = || InjectedParam {
        name: "page.offset".to_string(),
        value: offset.to_string(),
    };
    let size_param = || InjectedParam {
        name: "page.size".to_string(),
        value: size.to_string(),
    };
    let tail = |clause: &str, params: Vec<InjectedParam>| PaginationClause::Tail {
        clause: clause.to_string(),
        params,
    };
    match style {
        PaginationStyle::MySql => tail("LIMIT ?, ?", vec![offset_param(), size_param()]),
        PaginationStyle::Pg => tail("LIMIT ? OFFSET ?", vec![size_param(), offset_param()]),
        PaginationStyle::OracleFetch => tail(
            "OFFSET ? ROWS FETCH NEXT ? ROWS ONLY",
            vec![offset_param(), size_param()],
        ),
        PaginationStyle::SqlServerOffsetFetch => tail(
            "OFFSET ? ROWS FETCH NEXT ? ROWS ONLY",
            vec![offset_param(), size_param()],
        ),
        PaginationStyle::OracleRownum => {
            let offset_value = (offset > 0).then_some(LimitValue::Rows(offset as u64));
            if let Some(dialect) = dialect
                && let Some(rendered) = dialect.render_limit_wrapped(
                    sql,
                    LimitValue::Rows(size as u64),
                    offset_value,
                    shape,
                    "\n",
                )
            {
                return PaginationClause::Wrapper {
                    sql: rendered.sql,
                    params: Vec::new(),
                };
            }
            // Only reached when the shape says `FETCH` after all (or the dialect
            // is not Oracle): keep the honest `FETCH` tail instead of guessing.
            tail(
                "OFFSET ? ROWS FETCH NEXT ? ROWS ONLY",
                vec![offset_param(), size_param()],
            )
        }
    }
}

/// The note detail for a simulated `ROWNUM` page.
fn rownum_detail(page: Page) -> String {
    format!(
        "ROWNUM wrapper (offset {}, size {})",
        page.offset(),
        page.size.max(0)
    )
}

/// The statement's own literal: a number stays bare, anything else is quoted.
///
/// `pub(crate)` so the wrapper path's `@Version` / `@TableLogic` injection
/// (`analyze::inject`) reuses this escaping instead of growing a second copy.
pub(crate) fn literal(value: &str) -> String {
    let trimmed = value.trim();
    if trimmed.eq_ignore_ascii_case("null") {
        return "NULL".to_string();
    }
    if is_number(trimmed) {
        return trimmed.to_string();
    }
    format!("'{}'", trimmed.replace('\'', "''"))
}

fn is_number(text: &str) -> bool {
    let bytes = text.as_bytes();
    let body = match bytes.first() {
        Some(b'+') | Some(b'-') => &bytes[1..],
        _ => bytes,
    };
    !body.is_empty()
        && body
            .iter()
            .all(|byte| byte.is_ascii_digit() || *byte == b'.')
        && body.iter().any(u8::is_ascii_digit)
        && body.iter().filter(|byte| **byte == b'.').count() <= 1
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum StatementKind {
    Select,
    Insert,
    Update,
    Delete,
    Other,
}

fn statement_kind(sql: &str) -> StatementKind {
    match first_word(sql).as_str() {
        "SELECT" => StatementKind::Select,
        "INSERT" => StatementKind::Insert,
        "UPDATE" => StatementKind::Update,
        "DELETE" => StatementKind::Delete,
        _ => StatementKind::Other,
    }
}

fn first_word(sql: &str) -> String {
    scan_words(sql)
        .into_iter()
        .next()
        .map(|word| word.upper)
        .unwrap_or_default()
}

/// Appends `condition` as a WHERE conjunct: an existing WHERE gets `AND`, a
/// statement without one gets `WHERE`, and both keep any trailing clause
/// (`ORDER BY`, `GROUP BY`, `LIMIT`, …) after the condition.
///
/// `pub(crate)` so the wrapper path's injection (`analyze::inject`) makes the
/// same `AND` / `WHERE` decision from one place.
pub(crate) fn append_condition(sql: &str, condition: &str) -> String {
    let words = scan_words(sql);
    let has_where = words
        .iter()
        .any(|word| word.depth == 0 && word.upper == "WHERE");
    let at = insertion_point(sql, &words);
    let head = sql[..at].trim_end();
    let tail = sql[at..].trim_start();
    let connector = if has_where { "AND" } else { "WHERE" };
    // A statement ending in a `--` comment must break the line first, or the
    // appended words would become part of that comment.
    let separator = if tail.is_empty() && ends_in_line_comment(head) {
        "\n"
    } else {
        " "
    };
    let mut out = format!("{head}{separator}{connector} {condition}");
    if !tail.is_empty() {
        out.push(' ');
        out.push_str(tail);
    }
    out
}

/// Appends a standalone clause (`LIMIT …`) at the very end.
///
/// The clause starts on its own line: the statement may end in a `--` comment,
/// and text appended to that line would become part of the comment.
fn append_clause(sql: &str, clause: &str) -> String {
    let head = sql.trim_end();
    match head.is_empty() {
        true => clause.to_string(),
        false => format!("{head}\n{clause}"),
    }
}

/// The byte offset a WHERE conjunct is inserted at: the start of the first
/// top-level trailing clause after it, else the end of the statement.
fn insertion_point(sql: &str, words: &[Word]) -> usize {
    const TRAILING: [&str; 10] = [
        "ORDER",
        "GROUP",
        "LIMIT",
        "OFFSET",
        "FETCH",
        "FOR",
        "WINDOW",
        "UNION",
        "HAVING",
        "RETURNING",
    ];
    words
        .iter()
        .find(|word| word.depth == 0 && TRAILING.contains(&word.upper.as_str()))
        .map(|word| word.start)
        .unwrap_or(sql.len())
}

/// True when the text's last line comment runs to its end.
fn ends_in_line_comment(sql: &str) -> bool {
    let bytes = sql.as_bytes();
    let mut index = 0usize;
    let mut inside = false;
    while index < bytes.len() {
        match bytes[index] {
            b'\'' | b'"' | b'`' => index = skip_quoted(bytes, index),
            b'-' if bytes.get(index + 1) == Some(&b'-') => {
                inside = true;
                index += 2;
            }
            b'\n' => {
                inside = false;
                index += 1;
            }
            _ => index += 1,
        }
    }
    inside
}

/// `(statement, terminator)` — the trailing semicolon is kept aside so clause
/// insertion never lands after it.
fn split_terminator(sql: &str) -> (&str, &str) {
    let trimmed = sql.trim_end();
    match trimmed.strip_suffix(';') {
        Some(body) => (body.trim_end(), ";"),
        None => (trimmed, ""),
    }
}

/// True when `column` already appears as a word anywhere in the statement
/// (`t.deleted` counts as `deleted`). Conservative: a hit means "do not
/// inject", exactly like the reference's `conditionReferencesColumn`.
fn column_mentioned(sql: &str, column: &str) -> bool {
    let leaf = column.rsplit('.').next().unwrap_or(column);
    let wanted = leaf.to_ascii_uppercase();
    scan_words(sql).iter().any(|word| word.upper == wanted)
}

fn has_top_level(sql: &str, keywords: &[&str]) -> bool {
    scan_words(sql)
        .iter()
        .any(|word| word.depth == 0 && keywords.contains(&word.upper.as_str()))
}

/// Applies [`TableRules`] to every table name in a `FROM` / `JOIN` / `INTO` /
/// `UPDATE` position.
///
/// Returns the rewritten text and the names it deliberately left alone (a
/// schema-qualified name, a comma-separated table list, a table function), so
/// the page can say why a statement does not look fully mapped.
fn rewrite_tables(sql: &str, rules: &TableRules) -> (String, Vec<String>) {
    // Keywords that may follow FROM / JOIN / INTO / UPDATE without naming a
    // table (a subquery, a value list, another clause, a lock hint).
    const NOT_A_TABLE: [&str; 30] = [
        "SELECT", "VALUES", "SET", "WHERE", "ON", "USING", "AS", "JOIN", "INNER", "LEFT", "RIGHT",
        "FULL", "OUTER", "CROSS", "NATURAL", "GROUP", "ORDER", "LIMIT", "OFFSET", "FETCH", "UNION",
        "HAVING", "LATERAL", "DUAL", "ONLY", "WITH", "NOWAIT", "SKIP", "LOCKED", "SHARE",
    ];
    let words = scan_words(sql);
    let mut edits: Vec<(usize, usize, String)> = Vec::new();
    let mut skipped: Vec<String> = Vec::new();
    for (index, word) in words.iter().enumerate() {
        let leads_with_table = match word.upper.as_str() {
            "FROM" | "JOIN" | "INTO" => true,
            // `UPDATE` is a table lead only as the statement's first word: the
            // same word ends `SELECT … FOR UPDATE`.
            "UPDATE" => index == 0,
            _ => false,
        };
        if !leads_with_table {
            continue;
        }
        let Some(next) = words.get(index + 1) else {
            continue;
        };
        if NOT_A_TABLE.contains(&next.upper.as_str()) {
            continue;
        }
        let name = &sql[next.start..next.end];
        let before = sql[..next.start].chars().next_back();
        let after = sql[next.end..].chars().next();
        if after == Some('(') {
            // A table function (`generate_series(…)`), not a table.
            continue;
        }
        let skipped_name = if before == Some('.') || after == Some('.') {
            // Schema-qualified: the prefix belongs on the table, but splitting
            // the qualified name is not what the setting promises.
            Some(name.to_string())
        } else if comma_follows(sql, next.end) {
            // `FROM a, b` — prefixing only `a` would produce a half-prefixed
            // statement, so the whole list is left alone.
            Some(name.to_string())
        } else {
            None
        };
        match skipped_name {
            Some(name) => skipped.push(name),
            // A name the rules leave alone is not an edit at all: the rules
            // combine (strip, then add), so only the final name matters.
            None => {
                if let Some(renamed) = rules.rename(name) {
                    edits.push((next.start, next.end, renamed));
                }
            }
        }
    }
    if edits.is_empty() {
        return (sql.to_string(), skipped);
    }
    let mut out = String::with_capacity(sql.len() + 16 * edits.len());
    let mut cursor = 0;
    for (start, end, replacement) in edits {
        out.push_str(&sql[cursor..start]);
        out.push_str(&replacement);
        cursor = end;
    }
    out.push_str(&sql[cursor..]);
    (out, skipped)
}

fn comma_follows(sql: &str, from: usize) -> bool {
    sql[from..].chars().find(|c| !c.is_whitespace()) == Some(',')
}

/// A depth-annotated word of the statement, outside strings and comments.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Word {
    start: usize,
    end: usize,
    upper: String,
    depth: usize,
}

/// Every identifier-ish word of `sql`, outside `'…'` / `"…"` / `` `…` ``,
/// line comments and block comments, annotated with its parenthesis depth.
fn scan_words(sql: &str) -> Vec<Word> {
    let bytes = sql.as_bytes();
    let mut words = Vec::new();
    let mut depth = 0usize;
    let mut index = 0usize;
    while index < bytes.len() {
        match bytes[index] {
            b'\'' | b'"' | b'`' => index = skip_quoted(bytes, index),
            b'-' if bytes.get(index + 1) == Some(&b'-') => {
                while index < bytes.len() && bytes[index] != b'\n' {
                    index += 1;
                }
            }
            b'/' if bytes.get(index + 1) == Some(&b'*') => {
                index += 2;
                while index < bytes.len()
                    && !(bytes[index] == b'*' && bytes.get(index + 1) == Some(&b'/'))
                {
                    index += 1;
                }
                index = (index + 2).min(bytes.len());
            }
            b'(' => {
                depth += 1;
                index += 1;
            }
            b')' => {
                depth = depth.saturating_sub(1);
                index += 1;
            }
            byte if is_word_start(byte) => {
                let start = index;
                while index < bytes.len() && is_word_char(bytes[index]) {
                    index += 1;
                }
                words.push(Word {
                    start,
                    end: index,
                    upper: sql[start..index].to_ascii_uppercase(),
                    depth,
                });
            }
            _ => index += 1,
        }
    }
    words
}

/// Skips a quoted span starting at `open`; doubled quotes and a backslash
/// escape stay inside it (MySQL accepts `\'`, the doubled quote is standard).
fn skip_quoted(bytes: &[u8], open: usize) -> usize {
    let quote = bytes[open];
    let mut index = open + 1;
    while index < bytes.len() {
        if bytes[index] == b'\\' && quote != b'`' {
            index += 2;
            continue;
        }
        if bytes[index] == quote {
            if bytes.get(index + 1) == Some(&quote) {
                index += 2;
                continue;
            }
            return index + 1;
        }
        index += 1;
    }
    bytes.len()
}

fn is_word_start(byte: u8) -> bool {
    byte.is_ascii_alphabetic() || byte == b'_'
}

fn is_word_char(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || byte == b'_' || byte == b'$'
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::dialect;
    use crate::core::dialect::oracle_limit::{HibernateMajor, OracleServerVersion};

    fn config() -> InterceptConfig {
        InterceptConfig::default()
    }

    fn mysql() -> &'static Dialect {
        dialect::by_name("MySQL").expect("MySQL")
    }

    #[test]
    fn an_empty_config_changes_nothing() {
        let sql = "SELECT * FROM user WHERE id = ?";
        let out = apply(sql, Some(mysql()), &config());
        assert_eq!(out.sql, sql);
        assert!(out.params.is_empty());
        assert!(out.notes.is_empty());
        assert!(!out.partial);
    }

    #[test]
    fn logic_delete_appends_and_or_where() {
        let mut cfg = config();
        cfg.logic_delete = Some(ColumnValue {
            column: "deleted".to_string(),
            value: "0".to_string(),
        });
        let out = apply("SELECT id FROM user WHERE name = ?", Some(mysql()), &cfg);
        assert_eq!(
            out.sql,
            "SELECT id FROM user WHERE name = ? AND deleted = 0"
        );
        assert_eq!(out.output_notes(), vec![KEY_LOGIC_DELETE]);
        let out = apply("DELETE FROM user", Some(mysql()), &cfg);
        assert_eq!(out.sql, "DELETE FROM user WHERE deleted = 0");
    }

    #[test]
    fn a_condition_lands_before_a_trailing_clause() {
        let mut cfg = config();
        cfg.logic_delete = Some(ColumnValue {
            column: "deleted".to_string(),
            value: "0".to_string(),
        });
        let out = apply(
            "SELECT id FROM user WHERE name = 'x' ORDER BY id DESC",
            Some(mysql()),
            &cfg,
        );
        assert_eq!(
            out.sql,
            "SELECT id FROM user WHERE name = 'x' AND deleted = 0 ORDER BY id DESC"
        );
    }

    #[test]
    fn an_existing_column_is_not_injected_twice() {
        let mut cfg = config();
        cfg.logic_delete = Some(ColumnValue {
            column: "deleted".to_string(),
            value: "0".to_string(),
        });
        let out = apply("SELECT id FROM user WHERE deleted = 0", Some(mysql()), &cfg);
        assert_eq!(out.sql, "SELECT id FROM user WHERE deleted = 0");
        assert_eq!(out.output_notes(), vec![KEY_SKIP_EXISTING]);
    }

    #[test]
    fn logic_delete_leaves_update_and_insert_alone() {
        let mut cfg = config();
        cfg.logic_delete = Some(ColumnValue {
            column: "deleted".to_string(),
            value: "0".to_string(),
        });
        let sql = "UPDATE user SET name = ? WHERE id = ?";
        assert_eq!(apply(sql, Some(mysql()), &cfg).sql, sql);
        let sql = "INSERT INTO user (name) VALUES (?)";
        assert_eq!(apply(sql, Some(mysql()), &cfg).sql, sql);
    }

    #[test]
    fn tenant_adds_a_placeholder_and_its_value() {
        let mut cfg = config();
        cfg.tenant = Some(ColumnValue {
            column: "tenant_id".to_string(),
            value: "7".to_string(),
        });
        let out = apply("SELECT id FROM user", Some(mysql()), &cfg);
        assert_eq!(out.sql, "SELECT id FROM user WHERE tenant_id = ?");
        assert_eq!(
            out.params,
            vec![InjectedParam {
                name: "tenant_id".to_string(),
                value: "7".to_string(),
            }]
        );
        let out = apply("UPDATE user SET name = ? WHERE id = ?", Some(mysql()), &cfg);
        assert_eq!(
            out.sql,
            "UPDATE user SET name = ? WHERE id = ? AND tenant_id = ?"
        );
        // The injected placeholder follows the statement's own, so the value
        // list stays aligned with the SQL.
        assert_eq!(out.params.len(), 1);
    }

    #[test]
    fn pagination_follows_the_dialect_shape() {
        let mut cfg = config();
        cfg.pagination = Some(Page {
            current: 3,
            size: 20,
        });
        // The clause starts on its own line (a statement may end in a comment).
        let out = apply("SELECT id FROM user", Some(mysql()), &cfg);
        assert_eq!(compact(&out.sql), "SELECT id FROM user LIMIT ?, ?");
        assert_eq!(
            out.params,
            vec![
                InjectedParam {
                    name: "page.offset".to_string(),
                    value: "40".to_string(),
                },
                InjectedParam {
                    name: "page.size".to_string(),
                    value: "20".to_string(),
                },
            ]
        );
        let pg = dialect::by_name("PostgreSQL").expect("PostgreSQL");
        let out = apply("SELECT id FROM user", Some(pg), &cfg);
        assert_eq!(compact(&out.sql), "SELECT id FROM user LIMIT ? OFFSET ?");
        assert_eq!(out.params[0].value, "20", "size first for LIMIT ? OFFSET ?");
        assert_eq!(out.params[1].value, "40");
        let oracle = dialect::by_name("Oracle").expect("Oracle");
        let out = apply("SELECT id FROM user", Some(oracle), &cfg);
        assert_eq!(
            compact(&out.sql),
            "SELECT id FROM user OFFSET ? ROWS FETCH NEXT ? ROWS ONLY"
        );
    }

    /// C-63: with a known Hibernate 5.x / ≤11g shape the Oracle page renders the
    /// `ROWNUM` wrapper (the fifth variant) instead of the `FETCH` tail.
    #[test]
    fn an_oracle_page_uses_the_rownum_wrapper_when_the_shape_is_known() {
        let oracle = dialect::by_name("Oracle").expect("Oracle");
        let mut cfg = config();
        cfg.pagination = Some(Page {
            current: 1,
            size: 10,
        });
        cfg.oracle_shape = OracleLimitShape {
            hibernate: Some(HibernateMajor::H5),
            oracle: None,
        };
        // Max-only: a single wrapper layer.
        let out = apply("SELECT id FROM user", Some(oracle), &cfg);
        assert_eq!(
            compact(&out.sql),
            "SELECT * FROM ( SELECT id FROM user ) WHERE ROWNUM <= 10"
        );
        assert!(!out.sql.contains("FETCH"), "no FETCH tail: {}", out.sql);
        assert_eq!(out.output_notes(), vec![KEY_PAGINATION]);
        assert!(
            out.notes[0].detail.contains("ROWNUM"),
            "{}",
            out.notes[0].detail
        );
        // The wrapper binds no `?`: the page's numbers are literal.
        assert!(out.params.is_empty());

        // An offset adds the second layer and sums the inner bound (10 + 10).
        cfg.pagination = Some(Page {
            current: 2,
            size: 10,
        });
        let out = apply("SELECT id FROM user", Some(oracle), &cfg);
        assert_eq!(
            compact(&out.sql),
            "SELECT * FROM ( SELECT row_.*, ROWNUM rownum_ FROM ( SELECT id FROM user ) row_ \
             WHERE ROWNUM <= 20 ) WHERE rownum_ > 10"
        );
    }

    /// C-63 negative: an unprobed shape keeps the `FETCH` tail and only hints —
    /// it never guesses the `ROWNUM` wrapper (the round-two criterion).
    #[test]
    fn an_unprobed_oracle_shape_keeps_the_fetch_tail_and_only_hints() {
        let oracle = dialect::by_name("Oracle").expect("Oracle");
        let mut cfg = config();
        cfg.pagination = Some(Page {
            current: 1,
            size: 10,
        });
        // The default shape is UNKNOWN: fail-closed.
        let out = apply("SELECT id FROM user", Some(oracle), &cfg);
        assert_eq!(
            compact(&out.sql),
            "SELECT id FROM user OFFSET ? ROWS FETCH NEXT ? ROWS ONLY"
        );
        assert!(
            !out.sql.to_ascii_uppercase().contains("ROWNUM"),
            "the wrapper is never guessed: {}",
            out.sql
        );
        assert_eq!(
            out.output_notes(),
            vec![KEY_PAGINATION, "dialect.oracle_limit_rownum_unprobed"]
        );

        // A known 6.x + 12c shape also keeps the FETCH tail, but without a hint.
        cfg.oracle_shape = OracleLimitShape {
            hibernate: Some(HibernateMajor::H6),
            oracle: Some(OracleServerVersion::AtLeast12c),
        };
        let out = apply("SELECT id FROM user", Some(oracle), &cfg);
        assert_eq!(
            compact(&out.sql),
            "SELECT id FROM user OFFSET ? ROWS FETCH NEXT ? ROWS ONLY"
        );
        assert_eq!(out.output_notes(), vec![KEY_PAGINATION]);
    }

    /// C-63: a statement that already carries `ROWNUM` is left alone, so the
    /// wrapper is never nested on top of an existing page.
    #[test]
    fn an_existing_rownum_is_not_wrapped_again() {
        let oracle = dialect::by_name("Oracle").expect("Oracle");
        let mut cfg = config();
        cfg.pagination = Some(Page {
            current: 1,
            size: 10,
        });
        cfg.oracle_shape = OracleLimitShape {
            hibernate: Some(HibernateMajor::H5),
            oracle: None,
        };
        let sql = "SELECT id FROM user WHERE ROWNUM <= 5";
        let out = apply(sql, Some(oracle), &cfg);
        assert_eq!(out.sql, sql);
        assert_eq!(out.output_notes(), vec![KEY_SKIP_EXISTING]);
    }

    /// Whitespace-insensitive comparison for the clause-append tests.
    fn compact(sql: &str) -> String {
        sql.split_whitespace().collect::<Vec<_>>().join(" ")
    }

    #[test]
    fn pagination_is_select_only_and_skips_an_existing_limit() {
        let mut cfg = config();
        cfg.pagination = Some(Page {
            current: 1,
            size: 10,
        });
        let sql = "UPDATE user SET a = ? WHERE id = ?";
        assert_eq!(apply(sql, Some(mysql()), &cfg).sql, sql);
        let out = apply("SELECT id FROM user LIMIT 5", Some(mysql()), &cfg);
        assert_eq!(out.sql, "SELECT id FROM user LIMIT 5");
        assert_eq!(out.output_notes(), vec![KEY_SKIP_EXISTING]);
    }

    #[test]
    fn sql_server_pagination_flags_the_missing_order_by() {
        let mut cfg = config();
        cfg.pagination = Some(Page {
            current: 1,
            size: 10,
        });
        let sql_server = dialect::by_name("SQL Server").expect("SQL Server");
        let out = apply("SELECT id FROM user", Some(sql_server), &cfg);
        assert!(out.partial, "OFFSET/FETCH without ORDER BY will not run");
        assert_eq!(
            out.output_notes(),
            vec![KEY_PAGINATION, KEY_PAGINATION_ORDER_BY]
        );
        let out = apply("SELECT id FROM user ORDER BY id", Some(sql_server), &cfg);
        assert!(!out.partial, "ORDER BY makes OFFSET/FETCH valid");
    }

    #[test]
    fn the_table_prefix_rewrites_from_join_update_and_into() {
        let mut cfg = config();
        cfg.table_prefix = Some("sys_".to_string());
        let out = apply(
            "SELECT u.id FROM user u JOIN dept d ON d.id = u.dept_id",
            Some(mysql()),
            &cfg,
        );
        assert_eq!(
            out.sql,
            "SELECT u.id FROM sys_user u JOIN sys_dept d ON d.id = u.dept_id"
        );
        assert!(out.partial, "table positions are identified heuristically");
        let out = apply("UPDATE user SET a = ? WHERE id = ?", Some(mysql()), &cfg);
        assert_eq!(out.sql, "UPDATE sys_user SET a = ? WHERE id = ?");
        let out = apply("INSERT INTO user (name) VALUES (?)", Some(mysql()), &cfg);
        assert_eq!(out.sql, "INSERT INTO sys_user (name) VALUES (?)");
        let out = apply("DELETE FROM user WHERE id = ?", Some(mysql()), &cfg);
        assert_eq!(out.sql, "DELETE FROM sys_user WHERE id = ?");
    }

    /// The four `table.*` rows in every combination: each direction alone, the
    /// pairs, then all four at once (strip first, add after).
    #[test]
    fn the_table_suffix_and_the_removal_rules_are_symmetric_to_the_prefix() {
        #[derive(Debug, Default)]
        struct Case {
            prefix: &'static str,
            suffix: &'static str,
            remove_prefix: &'static str,
            remove_suffix: &'static str,
        }
        let cases = [
            // An added suffix alone.
            (
                Case {
                    suffix: "_bak",
                    ..Case::default()
                },
                "user",
                "user_bak",
            ),
            // A removed prefix alone.
            (
                Case {
                    remove_prefix: "t_",
                    ..Case::default()
                },
                "t_user",
                "user",
            ),
            // A removed suffix alone.
            (
                Case {
                    remove_suffix: "_t",
                    ..Case::default()
                },
                "user_t",
                "user",
            ),
            // Added prefix and suffix together.
            (
                Case {
                    prefix: "sys_",
                    suffix: "_bak",
                    ..Case::default()
                },
                "user",
                "sys_user_bak",
            ),
            // Stripped prefix, added prefix.
            (
                Case {
                    prefix: "sys_",
                    remove_prefix: "t_",
                    ..Case::default()
                },
                "t_user",
                "sys_user",
            ),
            // Stripped suffix, added prefix.
            (
                Case {
                    prefix: "sys_",
                    remove_suffix: "_t",
                    ..Case::default()
                },
                "user_t",
                "sys_user",
            ),
            // All four at once.
            (
                Case {
                    prefix: "sys_",
                    suffix: "_bak",
                    remove_prefix: "t_",
                    remove_suffix: "_t",
                },
                "t_user_t",
                "sys_user_bak",
            ),
            // A rule that does not match leaves the name alone.
            (
                Case {
                    remove_prefix: "x_",
                    ..Case::default()
                },
                "user",
                "user",
            ),
        ];
        for (case, table, expected) in cases {
            let mut cfg = config();
            let set =
                |value: &'static str| Some(value.to_string()).filter(|value| !value.is_empty());
            cfg.table_prefix = set(case.prefix);
            cfg.table_suffix = set(case.suffix);
            cfg.remove_prefix = set(case.remove_prefix);
            cfg.remove_suffix = set(case.remove_suffix);
            let out = apply(&format!("SELECT id FROM {table}"), Some(mysql()), &cfg);
            assert_eq!(
                out.sql,
                format!("SELECT id FROM {expected}"),
                "case {case:?}"
            );
        }
    }

    #[test]
    fn a_removal_list_takes_the_first_matching_entry() {
        let mut cfg = config();
        cfg.remove_prefix = Some("t_; tmp_".to_string());
        let out = apply("SELECT id FROM tmp_order", Some(mysql()), &cfg);
        assert_eq!(out.sql, "SELECT id FROM order");
        assert_eq!(out.output_notes(), vec![KEY_REMOVE_TABLE_PREFIX]);
        // The note carries the configured list, so the page can show the rule.
        assert_eq!(out.notes[0].detail, "t_;tmp_");
        let out = apply("SELECT id FROM order", Some(mysql()), &cfg);
        assert_eq!(out.sql, "SELECT id FROM order");
        assert!(out.notes.is_empty(), "no rule matched, nothing to report");
    }

    #[test]
    fn the_table_prefix_skips_subqueries_lists_and_qualified_names() {
        let mut cfg = config();
        cfg.table_prefix = Some("sys_".to_string());
        // A subquery's own FROM is found at its own depth.
        let out = apply("SELECT * FROM (SELECT id FROM user) t", Some(mysql()), &cfg);
        assert_eq!(out.sql, "SELECT * FROM (SELECT id FROM sys_user) t");
        // A comma list would end up half prefixed: left alone, with a note.
        let out = apply("SELECT * FROM user, dept", Some(mysql()), &cfg);
        assert_eq!(out.sql, "SELECT * FROM user, dept");
        assert_eq!(out.output_notes(), vec![KEY_TABLE_NOT_PREFIXED]);
        let out = apply("SELECT * FROM app.user", Some(mysql()), &cfg);
        assert_eq!(out.sql, "SELECT * FROM app.user");
        assert_eq!(out.output_notes(), vec![KEY_TABLE_NOT_PREFIXED]);
        // A table function is not a table.
        let out = apply("SELECT * FROM generate_series(1, 3)", Some(mysql()), &cfg);
        assert_eq!(out.sql, "SELECT * FROM generate_series(1, 3)");
        assert!(out.notes.is_empty());
    }

    #[test]
    fn a_for_update_lock_clause_is_not_a_table() {
        // `FOR UPDATE NOWAIT` ends a select; neither word starts a table.
        let mut cfg = config();
        cfg.table_prefix = Some("sys_".to_string());
        let out = apply("SELECT * FROM user FOR UPDATE NOWAIT", Some(mysql()), &cfg);
        assert_eq!(out.sql, "SELECT * FROM sys_user FOR UPDATE NOWAIT");
        assert_eq!(out.output_notes(), vec![KEY_TABLE_PREFIX]);
    }

    #[test]
    fn strings_and_comments_are_never_rewritten_or_injected() {
        let mut cfg = config();
        cfg.logic_delete = Some(ColumnValue {
            column: "deleted".to_string(),
            value: "0".to_string(),
        });
        cfg.table_prefix = Some("sys_".to_string());
        let sql = "SELECT * FROM user WHERE note = 'FROM x ORDER BY y' -- FROM z\n";
        let out = apply(sql, Some(mysql()), &cfg);
        assert!(out.sql.contains("FROM sys_user"), "{}", out.sql);
        assert!(out.sql.contains("'FROM x ORDER BY y'"), "{}", out.sql);
        assert!(out.sql.contains("-- FROM z"), "{}", out.sql);
    }

    #[test]
    fn a_trailing_semicolon_stays_last() {
        let mut cfg = config();
        cfg.logic_delete = Some(ColumnValue {
            column: "deleted".to_string(),
            value: "0".to_string(),
        });
        let out = apply("SELECT id FROM user;", Some(mysql()), &cfg);
        assert_eq!(out.sql, "SELECT id FROM user WHERE deleted = 0;");
    }

    #[test]
    fn a_with_statement_is_left_alone() {
        let mut cfg = config();
        cfg.logic_delete = Some(ColumnValue {
            column: "deleted".to_string(),
            value: "0".to_string(),
        });
        let sql = "WITH x AS (SELECT id FROM user) SELECT * FROM x";
        assert_eq!(apply(sql, Some(mysql()), &cfg).sql, sql);
    }

    /// The message keys the outcome carries, in order (test helper).
    impl InterceptOutcome {
        fn output_notes(&self) -> Vec<&'static str> {
            self.notes.iter().map(|note| note.message_key).collect()
        }
    }
}
