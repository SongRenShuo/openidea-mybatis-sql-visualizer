//! Boolean first-argument ("condition prefix") detection for wrapper calls.
//!
//! MyBatis-Plus writes every condition in two shapes: the plain one
//! (`eq(User::getStatus, "A")`) and the conditional one, whose first argument
//! is a boolean (`eq(cond, User::getStatus, "A")`). The conditional shape only
//! adds the condition when that boolean holds, so it must be stripped before
//! the column and the value are read — otherwise the boolean expression is
//! taken for the column and the whole statement degrades.
//!
//! The reference (IntelliJ edition) decides this twice, with nearly the same
//! rules: `QueryWrapperParser.analyzeFlag()` for the condition methods and
//! `WrapperConverter.isFlagArgument()` for the join-update SET family. The
//! second one adds one exclusion — a runtime argument that carries a SQL
//! fragment (`setSql("a = " + x, v)`) is the template, not a boolean prefix.
//! [`condition_flag`] is the single decision both families (and the group /
//! orderBy families) share here.
//!
//! # What this module deliberately does not do
//!
//! It does not judge arity. "The first argument is a boolean prefix" is only
//! true when the call has one argument more than the method's real shape
//! (`isNull` takes one, `eq` takes two, …), and that arity table belongs to the
//! caller which knows the method. With no type system on the text side, arity
//! is the only thing standing between "a runtime boolean" and "a runtime
//! column name"; keeping it in the caller keeps that check next to the table it
//! guards.

/// What a condition prefix evaluates to, as far as the text can tell.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FlagKind {
    /// A `true` literal: the condition renders with the prefix dropped.
    AlwaysTrue,
    /// A `false` literal: the runtime never adds this condition (or SET entry).
    AlwaysFalse,
    /// A runtime boolean (`StringUtils.hasText(x)`, `q.getStatus() != null`):
    /// its value is unknown at read time, so the condition renders as if it
    /// held and the result degrades to `Partial`.
    Runtime,
}

/// The family the first argument belongs to. The families differ in one
/// exclusion each — the SET family also rules out SQL fragments.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FlagOwner {
    /// The condition methods (`eq` / `like` / `in` / `between` / `isNull` / …),
    /// the reference's `CONDITION_METHODS`.
    Condition,
    /// The group methods `and` / `or` / `nested` / `not` / `func`.
    Group,
    /// The join-update SET family (`set`, `setSql`, `setApply`, `setIncrBy`, …).
    Set,
    /// The `orderBy(cond, isAsc, …)` flag.
    OrderBy,
}

/// Can `raw` be a boolean condition prefix, and which one?
///
/// Rules, in the reference's order (each short-circuits):
///
/// 1. `true` / `false` — bare or quoted, the reference compares the literal's
///    unquoted text — is the flag itself.
/// 2. A method reference (`User::getStatus`) is a column, never a flag
///    (the reference's `ColumnArg` exclusion).
/// 3. A lambda (`w -> w.eq(…)`) is a nested body, never a flag
///    (`NestedArg` exclusion).
/// 4. A string literal that is not `true`/`false` is a string column
///    (`between("create_time", start, end)`), never a flag. This is what keeps
///    the string-column forms from being stripped.
/// 5. In the SET family, an argument built by concatenation
///    (`"a = " + x`) is the SQL template, not a flag
///    (`isFlagArgument`'s `asSqlFragment` exclusion).
/// 6. Anything else is a runtime expression.
///
/// `None` means "not a flag": the caller keeps its arguments as they are.
pub fn condition_flag(raw: &str, owner: FlagOwner) -> Option<FlagKind> {
    let text = raw.trim();
    if text.is_empty() {
        return None;
    }

    // Rule 1: a boolean literal. The reference reads `SqlValue.Literal`'s
    // unquoted text, so `"true"` counts the same as `true`.
    match quoted_literal(text).unwrap_or(text) {
        "true" => return Some(FlagKind::AlwaysTrue),
        "false" => return Some(FlagKind::AlwaysFalse),
        _ => {}
    }

    // Rules 2 and 3: column references and nested lambdas.
    if text.contains("::") || text.contains("->") {
        return None;
    }

    // Rule 4: any other string literal is a string column / string value.
    if quoted_literal(text).is_some() {
        return None;
    }

    // Rule 5: the SET family's fragment form.
    if owner == FlagOwner::Set && has_top_level_concat(text) {
        return None;
    }

    // Rule 6: a runtime expression (`StringUtils.hasText(x)`, `x != null`, a
    // bare boolean variable).
    Some(FlagKind::Runtime)
}

/// The content of `text` when it is one complete quoted literal.
fn quoted_literal(text: &str) -> Option<&str> {
    let bytes = text.as_bytes();
    let quote = *bytes.first()?;
    if quote != b'"' && quote != b'\'' {
        return None;
    }
    if bytes.len() < 2 || bytes[bytes.len() - 1] != quote {
        return None;
    }
    let inner = &text[1..text.len() - 1];
    // A closing quote preceded by an odd number of backslashes is escaped, so
    // the literal does not end here.
    let trailing = inner.chars().rev().take_while(|c| *c == '\\').count();
    if trailing % 2 == 1 {
        return None;
    }
    Some(inner)
}

/// A `+` at the argument's own level (not inside a string or a nested call):
/// the text form of the reference's "this runtime argument carries a SQL
/// fragment" (`"a = " + x`). Approximate by nature — see the plan's P2.
fn has_top_level_concat(text: &str) -> bool {
    let bytes = text.as_bytes();
    let mut depth = 0i32;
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
            b')' | b']' | b'}' => depth -= 1,
            b'+' if depth == 0 => return true,
            _ => {}
        }
        i += 1;
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn literals_are_always_known() {
        assert_eq!(
            condition_flag("true", FlagOwner::Condition),
            Some(FlagKind::AlwaysTrue)
        );
        assert_eq!(
            condition_flag(" false ", FlagOwner::Set),
            Some(FlagKind::AlwaysFalse)
        );
        // The reference compares the literal's unquoted text.
        assert_eq!(
            condition_flag(r#""true""#, FlagOwner::Condition),
            Some(FlagKind::AlwaysTrue)
        );
    }

    #[test]
    fn column_and_lambda_arguments_are_never_flags() {
        assert_eq!(
            condition_flag("User::getStatus", FlagOwner::Condition),
            None
        );
        assert_eq!(
            condition_flag("w -> w.eq(User::getId, 1)", FlagOwner::Group),
            None
        );
    }

    #[test]
    fn string_columns_are_not_flags_but_runtime_expressions_are() {
        assert_eq!(
            condition_flag(r#""create_time""#, FlagOwner::Condition),
            None
        );
        assert_eq!(
            condition_flag("StringUtils.hasText(x)", FlagOwner::Condition),
            Some(FlagKind::Runtime)
        );
        assert_eq!(
            condition_flag("query.getStatus() != null", FlagOwner::Condition),
            Some(FlagKind::Runtime)
        );
    }

    #[test]
    fn the_set_family_rules_out_a_concatenated_template() {
        assert_eq!(condition_flag(r#""a = " + x"#, FlagOwner::Set), None);
        assert_eq!(
            condition_flag(r#""a = " + x"#, FlagOwner::Condition),
            Some(FlagKind::Runtime)
        );
        // A `+` inside a string or a nested call is not a concatenation.
        assert_eq!(
            condition_flag(r#""1+1""#, FlagOwner::Set),
            None,
            "a string literal is still not a flag"
        );
        assert_eq!(
            condition_flag("Math.max(a + 1, 2) > 3", FlagOwner::Set),
            Some(FlagKind::Runtime)
        );
    }
}
