//! Structure methods of a wrapper chain (W4): `orderBy`, `orderByStr`,
//! `groupByStr`, `first`, `comment`.
//!
//! The reference (`converter/QueryWrapperParser.kt`) decides these from PSI
//! types; this text reader decides them from the argument text. The rules are
//! the reference's, translated — see [`order_by`] and [`order_by_str`] for the
//! two forms that look alike but are not.
//!
//! Everything here is pure: the functions read the raw argument list and say
//! which arguments are structure and which are columns. Resolving a column
//! (and reporting the ones that do not resolve) stays with the caller, which
//! owns the entity projection and the message keys.

use super::wrapper::{parse_bool, string_literal};

/// One `ORDER BY` argument, with the direction that applies to it.
pub struct OrderArg {
    /// The argument as written (`User::getAge`, `"t.create_time"`).
    pub raw: String,
    /// The content of a string literal argument; `None` for anything else
    /// (a method reference, a variable). `orderBy` resolves [`raw`] either
    /// way; the string forms only accept a literal.
    ///
    /// [`raw`]: OrderArg::raw
    pub text: Option<String>,
    /// True when the argument was declared `DESC`.
    pub desc: bool,
}

/// One `groupByStr` argument.
pub struct ColumnArg {
    /// The argument as written.
    pub raw: String,
    /// The content of a string literal argument; `None` when the argument is
    /// not a literal (a variable column name, which cannot be rendered).
    pub text: Option<String>,
}

/// `orderBy(condition?, isAsc, R...)` — the reference's hand-written branch
/// (`QueryWrapperParser.kt`, the `"orderBy"` arm), which deliberately does not
/// go through the condition-family flag analysis:
///
/// - `condition` is stripped only when the call still carries `isAsc` and at
///   least one column (`arity >= 3`) **and** the argument is the literal
///   `true`/`false`. A runtime expression there is not stripped — the
///   reference does not analyse it, and guessing would move a column.
/// - `isAsc` is likewise only recognised as a literal: `true` is ASC, `false`
///   is DESC. When it is absent (or is not a literal) everything remaining is
///   a column and the direction defaults to ASC, the reference's default.
pub fn order_by(args: &[String]) -> Vec<OrderArg> {
    let mut rest = args;
    // `condition` prefix: only a literal boolean, and only when the `isAsc`
    // argument plus a column follow it.
    if rest.len() >= 3 && rest.first().and_then(|arg| parse_bool(arg)).is_some() {
        rest = &rest[1..];
    }
    // `isAsc`: again a literal only.
    let mut desc = false;
    if let Some(is_asc) = rest.first().and_then(|arg| parse_bool(arg)) {
        desc = !is_asc;
        rest = &rest[1..];
    }
    rest.iter().map(|raw| order_arg(raw, desc)).collect()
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
pub fn order_by_str(args: &[String]) -> Vec<OrderArg> {
    args.iter().map(|raw| order_arg(raw, false)).collect()
}

/// `groupByStr("t.station_id", …)` — `groupBy` with string column names. The
/// same `columnArgs` call the reference makes for both: a string column passes
/// through verbatim (it may carry a table alias, and no prefix is added).
pub fn group_by_str(args: &[String]) -> Vec<ColumnArg> {
    args.iter()
        .map(|raw| ColumnArg {
            raw: raw.clone(),
            text: string_literal(raw),
        })
        .collect()
}

/// `first("…")` — the fragment that leads the statement, verbatim.
pub fn first(args: &[String]) -> Option<String> {
    args.first().and_then(|arg| string_literal(arg))
}

/// `comment("…")` — the statement's trailing comment, verbatim. Its `?` is not
/// a placeholder: MyBatis-Plus wraps it as `/* … */` and never binds anything
/// inside.
pub fn comment(args: &[String]) -> Option<String> {
    args.first().and_then(|arg| string_literal(arg))
}

fn order_arg(raw: &str, desc: bool) -> OrderArg {
    OrderArg {
        raw: raw.to_string(),
        text: string_literal(raw),
        desc,
    }
}
