//! The negated fuzzy/range families: `notLike`, `notLikeLeft`, `notLikeRight`
//! and `notBetween`.
//!
//! [`super::wrapper`] owns the condition tree and the statement layout; this
//! module owns what these two families decide on their own, so the renderer
//! asks here instead of growing a second copy of each table:
//!
//! - the method → [`Op`] mapping ([`op_of`]),
//! - the `LIKE` / `NOT LIKE` keyword and the wildcard side ([`like_keyword`],
//!   [`like_pattern`]),
//! - the `BETWEEN` / `NOT BETWEEN` keyword ([`between_keyword`]).
//!
//! The reference is `converter/QueryWrapperParser.kt`: `notLike*` route to
//! `like(…, negated = true, …)` (`:208-212`) and `notBetween` to
//! `between(…, negated = true)` (`:218`), so the negation changes **only** the
//! keyword — the operands are read exactly like their positive counterparts.
//!
//! Wildcard placement comes from `model/Condition.kt` `LikePosition` and its
//! renderer (`sql/SqlGenerator.kt:580-583`): `LEFT` = `%value`, `RIGHT` =
//! `value%`, `ANYWHERE` = `%value%`. `notLikeLeft` keeps the leading wildcard,
//! `notLikeRight` the trailing one; nothing moves when the comparator is
//! negated.

use super::wrapper::Op;

/// The method → operator mapping of the four negated methods.
pub fn op_of(name: &str) -> Option<Op> {
    Some(match name {
        "notLike" => Op::NotLike,
        "notLikeLeft" => Op::NotLikeLeft,
        "notLikeRight" => Op::NotLikeRight,
        "notBetween" => Op::NotBetween,
        _ => return None,
    })
}

/// The `LIKE` / `NOT LIKE` keyword of a fuzzy-comparison operator.
pub fn like_keyword(op: Op) -> &'static str {
    match op {
        Op::NotLike | Op::NotLikeLeft | Op::NotLikeRight => "NOT LIKE",
        _ => "LIKE",
    }
}

/// The pattern with its wildcards.
///
/// The three negated forms mirror `like` / `likeLeft` / `likeRight` one for
/// one: `NotLikeLeft` is the leading-wildcard form (`%value`), `NotLikeRight`
/// the trailing one (`value%`), `NotLike` both sides (`%value%`).
pub fn like_pattern(op: Op, raw: &str) -> String {
    match op {
        Op::LikeLeft | Op::NotLikeLeft => format!("%{raw}"),
        Op::LikeRight | Op::NotLikeRight => format!("{raw}%"),
        _ => format!("%{raw}%"),
    }
}

/// The `BETWEEN` / `NOT BETWEEN` keyword of a range operator.
pub fn between_keyword(op: Op) -> &'static str {
    match op {
        Op::NotBetween => "NOT BETWEEN",
        _ => "BETWEEN",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The invariant most likely to drift: a negated form must place its `%`
    /// exactly where its positive counterpart does.
    #[test]
    fn negated_like_mirrors_the_positive_wildcard_side() {
        for (negated, positive) in [
            (Op::NotLike, Op::Like),
            (Op::NotLikeLeft, Op::LikeLeft),
            (Op::NotLikeRight, Op::LikeRight),
        ] {
            assert_eq!(
                like_pattern(negated, "ab"),
                like_pattern(positive, "ab"),
                "{negated:?} must wrap like {positive:?}"
            );
            assert_eq!(like_keyword(negated), "NOT LIKE");
        }
        assert_eq!(like_pattern(Op::NotLike, "ab"), "%ab%");
        assert_eq!(like_pattern(Op::NotLikeLeft, "ab"), "%ab");
        assert_eq!(like_pattern(Op::NotLikeRight, "ab"), "ab%");
        assert_eq!(between_keyword(Op::NotBetween), "NOT BETWEEN");
        assert_eq!(between_keyword(Op::Between), "BETWEEN");
    }

    #[test]
    fn method_names_map_to_their_operator() {
        assert_eq!(op_of("notLike"), Some(Op::NotLike));
        assert_eq!(op_of("notLikeLeft"), Some(Op::NotLikeLeft));
        assert_eq!(op_of("notLikeRight"), Some(Op::NotLikeRight));
        assert_eq!(op_of("notBetween"), Some(Op::NotBetween));
        assert_eq!(op_of("like"), None);
    }
}
