//! Structure methods of a wrapper chain (W4): `orderBy`, `orderByStr`,
//! `groupByStr`, `first`, `comment`.
//!
//! The reference (`converter/QueryWrapperParser.kt`) decides these from PSI
//! types; this text reader decides them from the argument text. The rules are
//! the reference's, translated — see [`order_by`] and [`order_by_str`] for the
//! two forms that look alike but are not.
//!
//! Each function returns the arguments to resolve, already tagged with what the
//! call implies (direction, and for the string forms the unquoted column). The
//! caller resolves them against the entity projection and reports the ones that
//! do not resolve — that part needs the message keys and the projection, which
//! live in `wrapper`.

use super::wrapper::{parse_bool, string_literal};

/// One `ORDER BY` argument, with the direction that applies to it.
pub struct OrderArg {
    /// The argument as written (`User::getAge`, `"t.create_time"`); the caller
    /// resolves it to a column, and prints it in the note when it cannot.
    pub raw: String,
    /// True when the argument was declared `DESC`.
    pub desc: bool,
}

/// One `GROUP BY` / `ORDER BY` string column: the literal's content, verbatim.
pub struct StrColumn {
    /// The argument as written, for the "cannot map" note.
    pub raw: String,
    /// The unquoted content; `None` when the argument is not a string literal
    /// (a variable column name cannot be rendered).
    pub text: Option<String>,
}

/// `orderBy(condition?, isAsc, R...)` — the reference's hand-written branch
/// (the `"orderBy"` arm of `QueryWrapperParser.parseInternal`), which
/// deliberately does not go through the condition-family flag analysis:
///
/// - `condition` is stripped only when the call still carries `isAsc` and at
///   least one column (arity ≥ 3) **and** the argument is the literal
///   `true`/`false`. A runtime expression there is not stripped — the
///   reference does not analyse it, and guessing would move a column.
/// - `isAsc` is likewise recognised only as a literal: `true` is ASC, `false`
///   is DESC. When it is absent (or is not a literal) everything remaining is
///   a column and the direction defaults to ASC, the reference's default.
pub fn order_by(args: &[String]) -> Vec<OrderArg> {
    let mut rest = args;
    // `condition` prefix: only a literal boolean, and only when the `isAsc`
    // argument plus a column follow it.
    if rest.len() >= 3 && rest.first().and_then(|arg| parse_bool(arg)).is_some() {
        rest = &rest[1..];
    }
    // `isAsc`: again a literal only. Absent → ASC, the reference's default.
    let mut desc = false;
    if let Some(is_asc) = rest.first().and_then(|arg| parse_bool(arg)) {
        desc = !is_asc;
        rest = &rest[1..];
    }
    rest.iter()
        .map(|raw| OrderArg {
            raw: raw.clone(),
            desc,
        })
        .collect()
}

/// `orderByStr("t.create_time", …)` — MPJ's string form of `orderBy`.
///
/// Two facts make it *not* a call to [`order_by`] (the reference keeps a
/// separate `orderByStrItems` for exactly this reason):
///
/// - it has **no `isAsc` parameter**: every item is ascending (MPJ's semantics);
/// - **every argument is a column**. `orderByAsc("alias", Entity::getX)` has a
///   table-alias first argument, but `orderByStr` has no alias overload, so
///   treating the first string as an alias would silently drop a column — the
///   trap the reference's comment on `orderByStrItems` calls out.
pub fn order_by_str(args: &[String]) -> Vec<StrColumn> {
    args.iter().map(|raw| str_column(raw)).collect()
}

/// `groupByStr("t.station_id", …)` — `groupBy` with string column names. The
/// reference feeds both through the same `columnArgs`, so a string column
/// passes through verbatim (it may carry a table alias, and no prefix is
/// added).
pub fn group_by_str(args: &[String]) -> Vec<StrColumn> {
    args.iter().map(|raw| str_column(raw)).collect()
}

/// `first("…")` — the fragment that leads the statement, verbatim. The
/// reference stores it as `rawFirst` and the generator puts it before `SELECT`.
pub fn first(args: &[String]) -> Option<String> {
    args.first().and_then(|arg| string_literal(arg))
}

/// `comment("…")` — the statement's comment, verbatim. MyBatis-Plus appends it
/// as `/* … */` at the **end** of the statement (`Join.comment`'s javadoc:
/// "会拼接在 sql 的最后面"), and its `?` is never bound as a placeholder.
pub fn comment(args: &[String]) -> Option<String> {
    args.first().and_then(|arg| string_literal(arg))
}

fn str_column(raw: &str) -> StrColumn {
    StrColumn {
        raw: raw.to_string(),
        text: string_literal(raw),
    }
}
