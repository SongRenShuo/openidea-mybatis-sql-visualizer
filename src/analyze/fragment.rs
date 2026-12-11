//! Wrapper methods whose condition is a SQL fragment or a map of equalities.
//!
//! The reference's `QueryWrapperParser` handles these five families in one
//! place because they share a shape the type-based parser could afford: the
//! condition text is written by the caller (`inSql`, `apply`, `applyFunc`) or
//! spread out of a `Map` (`allEq`, `setEntity`), and the renderer's job is to
//! pass it through and say honestly how much of it it could see.
//!
//! | method | shape | confidence |
//! | --- | --- | --- |
//! | `inSql` / `notInSql` | `col IN (fragment)` | `Partial` — the sub-select's rows are unknown at render time |
//! | `apply` / `applyFunc` | the caller's own fragment | `Partial` — the runtime half of the text is not evaluated |
//! | `allEq(Map)`, `allEq(cond, Map[, null2IsNull])` | `a = 1 AND b = 2` | `Exact` when every entry is a literal, `Partial` otherwise |
//! | `setEntity(entity)` | one `col = ?` per entity column | `Partial` — only non-null fields apply at runtime |
//!
//! The two text-level judgements the reference delegates to PSI types are made
//! here from the argument's shape:
//!
//! - A `Map.of(...)` / `Map.ofEntries(...)` call is expanded; any other
//!   expression is a Map variable whose entries only exist at runtime, and the
//!   reference renders it as a readable placeholder with no `?` at all.
//! - The condition prefix of `allEq(cond, Map)` is a local judgement for now
//!   (a literal `true`/`false`, or an expression that is neither a Map nor a
//!   column); it becomes `analyze::flag::condition_flag` once that module
//!   lands.

use super::flag::{FlagKind, FlagOwner, condition_flag};
use super::sources;
use super::wrapper::{
    Condition, Connector, Ctx, EntityColumns, Op, Value, push_key, render_column_name,
    render_value, resolve_column, split_args, string_literal,
};

/// What one fragment-family call produced.
pub(super) enum Outcome {
    /// One condition node.
    Node(Condition),
    /// A family that expands to several conditions joined by one connector
    /// inside parentheses (`allEq`) — the reference returns a
    /// `Condition.Group(AND, …)`, which is what keeps `allEq(…).or().eq(…)`
    /// meaning `(a AND b) OR c`.
    Group(Connector, Vec<Condition>),
    /// A family that expands to several sibling conditions (`setEntity`) — the
    /// reference appends them flat, so the chain's own connector applies.
    Nodes(Vec<Condition>),
    /// The condition is switched off (`allEq(false, …)`): nothing is added.
    Skip,
    /// The call could not be read; the caller records it as unsupported.
    Failed,
}

/// `col IN (…)` / `col NOT IN (…)` from a caller-written sub-select.
///
/// Reference: `QueryWrapperParser.inSql`. The fragment is passed through
/// verbatim — `"select id from t2"` in, `id IN (select id from t2)` out — and
/// the result is `Partial`: what the sub-select returns is a runtime fact this
/// renderer cannot see, so the statement is honest about being an outline.
pub(super) fn in_sql(name: &str, args: &[String], connector: Connector, ctx: &mut Ctx) -> Outcome {
    // `inSql(col, sql)` and `inSql(cond, col, sql)` — the condition prefix of a
    // boolean (dropped or skipped) is the only two-argument form.
    let mut rest: &[String] = args;
    if rest.len() > 2
        && let Some(flag) = rest.first().and_then(|a| parse_bool_literal(a))
    {
        if !flag {
            return Outcome::Skip;
        }
        rest = &rest[1..];
    }
    // Two lookups, taken one after the other: both need `ctx`, and the
    // fragment arm also registers its `?` sources there.
    let column = rest.first().and_then(|raw| resolve_column(raw, ctx));
    let fragment = rest
        .get(1)
        .and_then(|raw| fragment_with_params(raw, Some(ctx)));
    let Some((column, (fragment, params))) = column.zip(fragment) else {
        ctx.unresolved = true;
        push_key(ctx, "wrapper.unknown_field");
        ctx.notes.push(format!(
            "`.{name}` needs a mapped column and a string fragment"
        ));
        return Outcome::Failed;
    };
    ctx.partial = true;
    push_key(ctx, "wrapper.raw_fragment");
    let keyword = if name == "notInSql" { "NOT IN" } else { "IN" };
    let col = render_column_name(&column, ctx.dialect);
    Outcome::Node(Condition {
        connector,
        op: Op::Raw,
        column: format!("{col} {keyword} ({fragment})"),
        values: params,
        flag: None,
        flag_source: None,
    })
}

/// `eqSql` / `gtSql` / `geSql` / `ltSql` / `leSql` — `col op (fragment)`.
///
/// Reference: `QueryWrapperParser.compareSql`, MP's own
/// `AbstractWrapper.eqSql` (`appendSqlSegments(column, EQ, () -> "(" + sql + ")")`).
/// The right side is caller-written SQL — a literal (`eqSql("id", "1")` renders
/// `id = (1)`) or a whole sub-select (`eqSql("id", "select max(id) from t")`).
/// The result is `Partial` for the same reason `inSql` is: what the fragment
/// returns is a runtime fact this renderer cannot see, so the statement is an
/// honest outline rather than a claim of `Exact`.
///
/// The conditional form `eqSql(cond, col, fragment)` keeps the flag on the
/// node, so a `false` prefix still shows up as a switched-off row instead of
/// disappearing (`parse_leaf`'s rule, shared through [`crate::analyze::flag`]).
pub(super) fn compare_sql(
    name: &str,
    args: &[String],
    connector: Connector,
    ctx: &mut Ctx,
) -> Outcome {
    let operator = match name {
        "eqSql" => "=",
        "gtSql" => ">",
        "geSql" => ">=",
        "ltSql" => "<",
        _ => "<=",
    };
    // Arity is the guard, exactly as in `parse_leaf`: two arguments are the
    // plain shape, a third makes the first one a condition prefix.
    let mut rest: &[String] = args;
    let mut flag = None;
    let mut flag_source = None;
    if rest.len() > 2
        && let Some(kind) = rest
            .first()
            .and_then(|arg| condition_flag(arg, FlagOwner::Condition))
    {
        if kind == FlagKind::Runtime {
            ctx.partial = true;
            push_key(ctx, sources::KEY_WRAPPER_CONDITION_RUNTIME);
            ctx.notes.push(format!(
                "the condition prefix `{}` is a runtime expression; the condition renders as if it held",
                rest[0].trim()
            ));
        }
        flag = Some(kind);
        flag_source = Some(rest[0].trim().to_string());
        rest = &rest[1..];
    }
    // Two lookups, one after the other: both need `ctx`.
    let column = rest.first().and_then(|raw| resolve_column(raw, ctx));
    let fragment = rest
        .get(1)
        .and_then(|raw| fragment_with_params(raw, Some(ctx)));
    let Some((column, (fragment, params))) = column.zip(fragment) else {
        ctx.unresolved = true;
        push_key(ctx, "wrapper.unknown_field");
        ctx.notes.push(format!(
            "`.{name}` needs a mapped column and a string fragment"
        ));
        return Outcome::Failed;
    };
    ctx.partial = true;
    push_key(ctx, "wrapper.raw_fragment");
    let col = render_column_name(&column, ctx.dialect);
    Outcome::Node(Condition {
        connector,
        op: Op::Raw,
        column: format!("{col} {operator} ({fragment})"),
        values: params,
        flag,
        flag_source,
    })
}

/// `apply(fragment)` / `apply(cond, fragment, bindings…)` — the caller's own
/// SQL, `{i}` bindings filled in, runtime halves as `?`.
///
/// Reference: `QueryWrapperParser.parseRawTemplate` + `parseApply`. The
/// condition prefix rule matters here: a first argument that carries a runtime
/// half (`apply("x > " + v, w)`) is the *template*, not a flag — reading it as
/// a flag would swallow the template and take the next argument as the SQL.
pub(super) fn apply(args: &[String], connector: Connector, ctx: &mut Ctx) -> Outcome {
    let Some(template) = raw_template(args, ctx) else {
        return Outcome::Failed;
    };
    ctx.partial = true;
    push_key(ctx, "wrapper.raw_fragment");
    Outcome::Node(Condition {
        connector,
        op: Op::Raw,
        column: template.text,
        values: template.params,
        flag: None,
        flag_source: None,
    })
}

/// `exists("select …")` / `exists("select …", v…)` / `exists(cond, "select …", v…)`
/// — the caller wrote the whole sub-select; `{i}` bindings fill in place and a
/// runtime binding becomes `?`.
///
/// Reference: `QueryWrapperParser.parseExists` + `parseRawTemplate`. The
/// reference's arity guard is **at least one argument**, never `== 1`: MP's
/// `Join` declares `exists(String, Object...)`, so a two-argument call
/// (`exists("… {0}", v)`) is the same method with one binding, not an
/// unsupported shape. The 2026-12-10 real-machine reading
/// (`WrapperFullCoverageServiceImpl#listByApplyParams`) had the old
/// `args.len() == 1` guard drop the whole clause as
/// `[wrapper.unsupported_method]`. A boolean prefix adds one argument to either
/// shape (`exists(cond, "sql")` / `exists(cond, "sql", v)`) and keeps its toggle.
pub(super) fn exists_op(
    name: &str,
    args: &[String],
    connector: Connector,
    ctx: &mut Ctx,
) -> Outcome {
    // The flag prefix: `exists(cond, "sql" [, bindings…])` — one argument more
    // than the plain shape. With two arguments the first is a flag only when
    // `raw_template` reads it as one; agreeing on that rule is what keeps
    // `exists(false, "sql")` from losing its toggle while the template drops
    // the first argument. A two-argument template (`exists("… {0}", v)`) has
    // no flag slot at all.
    let mut rest: &[String] = args;
    let has_flag_slot = match rest.len() {
        0 | 1 => false,
        2 => is_condition_prefix(&rest[0]),
        _ => true,
    };
    let mut flag = None;
    let mut flag_source = None;
    if has_flag_slot
        && let Some(kind) = rest
            .first()
            .and_then(|arg| condition_flag(arg, FlagOwner::Condition))
    {
        if kind == FlagKind::Runtime {
            ctx.partial = true;
            push_key(ctx, sources::KEY_WRAPPER_CONDITION_RUNTIME);
            ctx.notes.push(format!(
                "the condition prefix `{}` is a runtime expression; the condition renders as if it held",
                rest[0].trim()
            ));
        }
        flag = Some(kind);
        flag_source = Some(rest[0].trim().to_string());
        rest = &rest[1..];
    }
    let Some(template) = raw_template(rest, ctx) else {
        ctx.partial = true;
        push_key(ctx, "wrapper.unsupported_method");
        ctx.notes.push(format!("`.{name}` needs a string template"));
        return Outcome::Failed;
    };
    ctx.partial = true;
    push_key(ctx, "wrapper.raw_fragment");
    let op = if name == "exists" {
        Op::Exists
    } else {
        Op::NotExists
    };
    // `SubQuery` carries the `?` sources as plain strings (the tree walk in
    // `param_entries` re-emits them in SQL order). Literal bindings were
    // already inlined into `text` by `bind_braces`, so only runtime halves are
    // left here.
    let params: Vec<String> = template
        .params
        .into_iter()
        .filter_map(|value| match value {
            Value::Param(source) => Some(source),
            _ => None,
        })
        .collect();
    Outcome::Node(Condition {
        connector,
        op,
        column: String::new(),
        values: vec![Value::SubQuery(template.text, params)],
        flag,
        flag_source,
    })
}

/// `applyFunc(template, func -> func.accept(col, …).values(…))` — a fragment
/// whose `%s` slots are column references and whose `{i}` slots are values.
///
/// Reference: `QueryWrapperParser.parseApplyFunc`. MPJ's own API; the `%s`
/// count and the `accept` list must agree, otherwise the call is unreadable
/// (the reference returns null — a fragment with a dangling `%s` is not SQL).
pub(super) fn apply_func(args: &[String], connector: Connector, ctx: &mut Ctx) -> Outcome {
    let Some((template, mut params)) = args
        .first()
        .and_then(|a| fragment_with_params(a, Some(ctx)))
    else {
        ctx.partial = true;
        push_key(ctx, "wrapper.unsupported_method");
        ctx.notes
            .push("`applyFunc` needs a string template".to_string());
        return Outcome::Failed;
    };
    // `func -> func.accept(A::getX, B::getY).values(v1, v2)` — the lambda body
    // is a chain of the same shape the wrapper reader already splits.
    let Some(lambda) = args.get(1) else {
        ctx.partial = true;
        push_key(ctx, "wrapper.unsupported_method");
        ctx.notes
            .push("`applyFunc` needs its `func -> …` argument".to_string());
        return Outcome::Failed;
    };
    let Some((columns, bindings)) = parse_func_lambda(lambda, ctx) else {
        ctx.partial = true;
        push_key(ctx, "wrapper.unsupported_method");
        ctx.notes.push(
            "the `applyFunc` lambda does not name its columns with `accept(…)` and its values with `values(…)`"
                .to_string(),
        );
        return Outcome::Failed;
    };
    let mut text = template.clone();
    for column in &columns {
        if !text.contains("%s") {
            break;
        }
        let rendered = render_column_name(column, ctx.dialect);
        text = text.replacen("%s", &rendered, 1);
    }
    // A leftover `%s` means the template asked for more columns than the lambda
    // supplied: the fragment would not be SQL.
    if text.contains("%s") {
        ctx.partial = true;
        push_key(ctx, "wrapper.unsupported_method");
        ctx.notes.push(
            "the `applyFunc` template has more `%s` slots than the lambda accepts columns"
                .to_string(),
        );
        return Outcome::Failed;
    }
    let (text, bound) = bind_braces(&text, &bindings, ctx);
    params.extend(bound);
    ctx.partial = true;
    push_key(ctx, "wrapper.raw_fragment");
    Outcome::Node(Condition {
        connector,
        op: Op::Raw,
        column: text,
        values: params,
        flag: None,
        flag_source: None,
    })
}

/// `allEq(Map)` / `allEq(cond, Map[, null2IsNull])` — every entry becomes an
/// equality, AND-joined inside one parenthesized group.
///
/// Reference: `QueryWrapperParser.parseAllEq`. Three shapes:
///
/// - a `Map.of(...)` / `Map.ofEntries(...)` literal expands into one condition
///   per entry;
/// - a **variable** Map has no statically known entries, so the reference
///   renders the readable placeholder `<Map 等值条件: col = ? AND col = ? ...>`
///   — no `?`, because there is no parameter to line up;
/// - `null2IsNull` (the last argument being a literal `true`) turns an entry
///   whose value is the literal `null` into `col IS NULL`; everything else
///   stays `col = value`.
pub(super) fn all_eq(args: &[String], connector: Connector, ctx: &mut Ctx) -> Outcome {
    // The condition prefix: `allEq(cond, Map)`. A Map literal or variable is
    // never a flag, and neither is a column reference.
    // TODO(W1): 合流后改用 analyze::flag::condition_flag
    let mut rest: &[String] = args;
    if rest.len() >= 2
        && !is_map_expression(&rest[0])
        && let Some(flag) = local_condition_flag(&rest[0])
    {
        if !flag {
            return Outcome::Skip;
        }
        rest = &rest[1..];
    }
    let Some(map_arg) = rest.first() else {
        return Outcome::Failed;
    };
    // `null2IsNull` is the trailing literal `true`; a runtime expression there
    // cannot be judged statically, and the reference keeps it false.
    let null2_is_null = rest
        .iter()
        .skip(1)
        .any(|arg| parse_bool_literal(arg) == Some(true));

    let Some(entries) = map_entries(map_arg, ctx) else {
        return Outcome::Failed;
    };
    let Some(entries) = entries else {
        // A variable Map: the readable placeholder, verbatim from the
        // reference (it is Chinese there and stays so — it is SQL text the
        // preview shows, not a localised label).
        ctx.partial = true;
        push_key(ctx, "wrapper.raw_fragment");
        return Outcome::Node(Condition {
            connector,
            op: Op::Raw,
            column: "<Map 等值条件: col = ? AND col = ? ...>".to_string(),
            values: Vec::new(),
            flag: None,
            flag_source: None,
        });
    };
    if entries.is_empty() {
        return Outcome::Failed;
    }

    let mut children = Vec::new();
    for (key, raw_value) in entries {
        let column = qualify_key(&key, ctx);
        let is_null = matches!(raw_value.trim(), "null" | "NULL");
        if null2_is_null && is_null {
            children.push(Condition {
                connector: Connector::And,
                op: Op::IsNull,
                column,
                values: Vec::new(),
                flag: None,
                flag_source: None,
            });
            continue;
        }
        let value = super::wrapper::parse_value(&raw_value);
        if value.is_param() {
            ctx.partial = true;
            push_key(ctx, "wrapper.param_value");
        }
        children.push(Condition {
            connector: Connector::And,
            op: Op::Eq,
            column,
            values: vec![value],
            flag: None,
            flag_source: None,
        });
    }

    // One condition per entry, AND-joined inside one group — the reference's
    // `Condition.Group(AND, children)`, which is what keeps `allEq(…).or().eq(…)`
    // meaning `(a AND b) OR c`.
    Outcome::Group(connector, children)
}

/// `setEntity(entity)` — every column of the entity as `col = ?`.
///
/// Reference: `QueryWrapperParser.parseSetEntity`. The runtime entity's field
/// values are unknowable here, so the chain expands every column (the honest
/// approximation: at runtime only the non-null fields apply, which is why the
/// result is `Partial`). Each column gets its **own** parameter key
/// (`query.id`, `query.name`, …) instead of a shared `?`, so the parameter
/// panel keeps one input box per column.
///
/// When the projection carries no columns there is nothing to expand and no
/// honest approximation to offer — the call stays unsupported, with the reason
/// spelled out, rather than inventing columns.
pub(super) fn set_entity(args: &[String], connector: Connector, ctx: &mut Ctx) -> Outcome {
    if ctx.columns.columns.is_empty() {
        ctx.partial = true;
        push_key(ctx, "wrapper.unsupported_method");
        ctx.notes.push(
            "`setEntity` expands the entity's columns, but this chain has no field-to-column projection for it"
                .to_string(),
        );
        return Outcome::Failed;
    }
    ctx.set_entity_seq += 1;
    let prefix = entity_prefix(args.first(), ctx.set_entity_seq);
    ctx.partial = true;
    push_key(ctx, "wrapper.param_value");
    let mut out = Vec::new();
    for (field, column) in columns_of(ctx.columns) {
        let _ = field;
        let source = format!("{prefix}.{column}");
        out.push(Condition {
            connector,
            op: Op::Eq,
            column: qualify_key(&column, ctx),
            values: vec![Value::Param(source)],
            flag: None,
            flag_source: None,
        });
    }
    Outcome::Nodes(out)
}

// ---------------------------------------------------------------------------
// Shared decoding
// ---------------------------------------------------------------------------

/// A raw-template call's text and parameter sources, with the condition prefix
/// stripped — the reference's `RawTemplate`.
struct RawTemplate {
    text: String,
    params: Vec<Value>,
}

/// Reads `[cond,] template [, bindings…]` into the template text with `{i}`
/// filled in.
///
/// The prefix rule (reference `parseRawTemplate`): the first argument is a
/// condition prefix only when there is a second argument **and** the first is
/// a boolean literal or a non-fragment expression. A first argument carrying a
/// runtime half is the template itself.
fn raw_template(args: &[String], ctx: &mut Ctx) -> Option<RawTemplate> {
    let first = args.first()?;
    let start = if args.len() >= 2 && is_condition_prefix(first) {
        1
    } else {
        0
    };
    // The template's own runtime halves (`apply("a > " + x)`) come first in
    // text order; `{i}` bindings then replace their slots in place.
    let (template, mut params) = args
        .get(start)
        .and_then(|a| fragment_with_params(a, Some(ctx)))?;
    let (text, bound) = bind_braces(&template, &args[start + 1..], ctx);
    params.extend(bound);
    Some(RawTemplate { text, params })
}

/// Whether `raw` reads as a condition prefix rather than the fragment.
fn is_condition_prefix(raw: &str) -> bool {
    if parse_bool_literal(raw).is_some() {
        return true;
    }
    // A string literal is the template; a runtime expression without a
    // constant half is a flag (the reference's `Placeholder` branch, minus the
    // fragment case).
    if string_literal(raw).is_some() {
        return false;
    }
    !raw.contains('+')
}

/// Fills `{i}` with the bound arguments; a runtime binding becomes `?` and
/// joins `params` in text order.
fn bind_braces(template: &str, bindings: &[String], ctx: &mut Ctx) -> (String, Vec<Value>) {
    let mut text = template.to_string();
    let mut params = Vec::new();
    for (index, raw) in bindings.iter().enumerate() {
        let placeholder = format!("{{{index}}}");
        if !text.contains(&placeholder) {
            continue;
        }
        let value = super::wrapper::parse_value(raw);
        let rendered = match &value {
            Value::Param(source) => {
                ctx.partial = true;
                push_key(ctx, "wrapper.param_value");
                params.push(Value::Param(source.clone()));
                "?".to_string()
            }
            other => render_value(other, ctx.dialect),
        };
        text = text.replacen(&placeholder, &rendered, 1);
    }
    (text, params)
}

/// The SQL text of a fragment argument — the reference's `asSqlFragment` — with
/// the sources of the `?`s a `"…" + x` concatenation introduces. A plain string
/// literal contributes no parameter.
fn fragment_with_params(raw: &str, mut ctx: Option<&mut Ctx>) -> Option<(String, Vec<Value>)> {
    if let Some(literal) = string_literal(raw) {
        return Some((literal, Vec::new()));
    }
    // `"a = " + x` / `SQL + " AND b = 1"`: keep the literal parts, the
    // expression parts become `?`.
    if !raw.contains('+') {
        return None;
    }
    let mut out = String::new();
    let mut params = Vec::new();
    for piece in split_plus(raw) {
        match string_literal(&piece) {
            Some(literal) => out.push_str(&literal),
            None => {
                out.push('?');
                params.push(Value::Param(piece));
                if let Some(ctx) = ctx.as_deref_mut() {
                    ctx.partial = true;
                    push_key(ctx, "wrapper.param_value");
                }
            }
        }
    }
    Some((out, params))
}

/// Splits a `+` concatenation on top-level plus signs (strings and nested
/// calls untouched).
fn split_plus(text: &str) -> Vec<String> {
    let bytes = text.as_bytes();
    let mut out = Vec::new();
    let mut depth = 0i32;
    let mut start = 0usize;
    let mut i = 0usize;
    while i < bytes.len() {
        match bytes[i] {
            b'"' | b'\'' => {
                let quote = bytes[i];
                i += 1;
                while i < bytes.len() {
                    if bytes[i] == b'\\' {
                        i += 2;
                    } else if bytes[i] == quote {
                        i += 1;
                        break;
                    } else {
                        i += 1;
                    }
                }
                continue;
            }
            b'(' | b'[' | b'{' => depth += 1,
            b')' | b']' | b'}' => depth = (depth - 1).max(0),
            b'+' if depth == 0 => {
                out.push(text[start..i].trim().to_string());
                start = i + 1;
            }
            _ => {}
        }
        i += 1;
    }
    out.push(text[start..].trim().to_string());
    out
}

/// `func -> func.accept(A::getX, B::getY).values(1, 2)` → the resolved columns
/// and the raw binding expressions.
fn parse_func_lambda(lambda: &str, ctx: &mut Ctx) -> Option<(Vec<String>, Vec<String>)> {
    let body = lambda
        .split_once("->")
        .map(|(_, rhs)| rhs)
        .unwrap_or(lambda);
    let accept_at = body.find(".accept(")?;
    let accept_args = call_args_at(body, accept_at + ".accept".len())?;
    let mut columns = Vec::new();
    for raw in split_args(&accept_args) {
        columns.push(resolve_column(&raw, ctx)?);
    }
    let bindings = match body.find(".values(") {
        Some(at) => split_args(&call_args_at(body, at + ".values".len())?),
        None => Vec::new(),
    };
    Some((columns, bindings))
}

/// The raw text between the parentheses whose `(` is at `paren`.
fn call_args_at(text: &str, paren: usize) -> Option<String> {
    let bytes = text.as_bytes();
    if bytes.get(paren) != Some(&b'(') {
        return None;
    }
    let mut depth = 0i32;
    let mut i = paren;
    while i < bytes.len() {
        match bytes[i] {
            b'"' | b'\'' => {
                let quote = bytes[i];
                i += 1;
                while i < bytes.len() {
                    if bytes[i] == b'\\' {
                        i += 2;
                    } else if bytes[i] == quote {
                        break;
                    } else {
                        i += 1;
                    }
                }
            }
            b'(' => depth += 1,
            b')' => {
                depth -= 1;
                if depth == 0 {
                    return Some(text[paren + 1..i].to_string());
                }
            }
            _ => {}
        }
        i += 1;
    }
    None
}

/// `Map.of(k1, v1, …)` / `Map.ofEntries(Map.entry(k, v), …)` → its pairs, or
/// `None` for anything else (a Map variable, `new HashMap<>()`, …).
fn map_entries(raw: &str, ctx: &mut Ctx) -> Option<Option<Vec<(String, String)>>> {
    let text = raw.trim();
    let body = if let Some(at) = text.find("Map.ofEntries(") {
        call_args_at(text, at + "Map.ofEntries".len())?
    } else if let Some(at) = text.find("Map.of(") {
        call_args_at(text, at + "Map.of".len())?
    } else if let Some(at) = text.find("ofEntries(") {
        call_args_at(text, at + "ofEntries".len())?
    } else if let Some(at) = text.find("of(") {
        call_args_at(text, at + "of".len())?
    } else {
        return Some(None);
    };
    let pieces = split_args(&body);
    let mut out = Vec::new();
    if text.contains("ofEntries(") {
        // Each argument is `Map.entry(k, v)`.
        for piece in pieces {
            let Some(at) = piece.find("entry(") else {
                continue;
            };
            let Some(entry_args) = call_args_at(&piece, at + "entry".len()) else {
                continue;
            };
            let pair = split_args(&entry_args);
            if pair.len() < 2 {
                continue;
            }
            if let Some(key) = string_literal(&pair[0]) {
                out.push((key, pair[1].clone()));
            }
        }
    } else {
        let mut index = 0;
        while index + 1 < pieces.len() {
            if let Some(key) = string_literal(&pieces[index]) {
                out.push((key, pieces[index + 1].clone()));
            }
            index += 2;
        }
    }
    let _ = ctx;
    Some(Some(out))
}

/// Whether `raw` is a `Map.of`/`Map.ofEntries` expression (never a flag).
fn is_map_expression(raw: &str) -> bool {
    let text = raw.trim();
    text.contains("Map.of(") || text.contains("ofEntries(")
}

/// The `allEq` condition prefix, judged locally: a literal `true`/`false`, or
/// an expression that is neither a Map nor a column reference. A Map variable
/// (`paramMap`) is the argument, not a flag.
//
// TODO(W1): 合流后改用 analyze::flag::condition_flag
fn local_condition_flag(raw: &str) -> Option<bool> {
    if let Some(literal) = parse_bool_literal(raw) {
        return Some(literal);
    }
    let text = raw.trim();
    // A Map literal/variable and a lambda are never flags.
    if is_map_expression(text) || text.contains("->") || text.starts_with("new ") {
        return None;
    }
    // `query.getFlag()`-style runtime expressions are flags — but so is a bare
    // column reference, which is why a `::` field ref is excluded.
    if text.contains("::") {
        return None;
    }
    Some(true)
}

fn parse_bool_literal(raw: &str) -> Option<bool> {
    match raw.trim() {
        "true" => Some(true),
        "false" => Some(false),
        _ => None,
    }
}

/// A `Map` key (a column name) qualified like any other condition column.
fn qualify_key(key: &str, ctx: &Ctx) -> String {
    if ctx.mpj && !key.contains('.') {
        format!("{}.{key}", ctx.alias_or_main())
    } else {
        key.to_string()
    }
}

impl Ctx<'_> {
    /// The chain's main alias (MPJ) — the prefix condition columns take.
    fn alias_or_main(&self) -> String {
        self.main_alias.clone()
    }
}

/// The `(field, column)` pairs a `setEntity` expansion walks, in declaration
/// order.
fn columns_of(entity: &EntityColumns) -> Vec<(String, String)> {
    entity
        .columns
        .iter()
        .map(|(field, column, _)| (field.clone(), column.clone()))
        .collect()
}

/// The parameter-key prefix a `setEntity` expansion uses: the argument's text
/// when it is a plain identifier chain (`query`, `req.user`), else `entity`;
/// the n-th expansion of the same chain gets `#n`.
fn entity_prefix(first: Option<&String>, sequence: usize) -> String {
    let base = first
        .map(|raw| raw.trim())
        .filter(|text| is_plain_path(text))
        .map(str::to_string)
        .unwrap_or_else(|| "entity".to_string());
    if sequence <= 1 {
        base
    } else {
        format!("{base}#{sequence}")
    }
}

fn is_plain_path(text: &str) -> bool {
    !text.is_empty()
        && text.split('.').all(|segment| {
            let mut chars = segment.chars();
            matches!(chars.next(), Some(c) if c.is_ascii_alphabetic() || c == '_' || c == '$')
                && chars.all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '$')
        })
}
