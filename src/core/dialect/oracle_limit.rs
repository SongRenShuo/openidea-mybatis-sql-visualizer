//! Oracle `ROWNUM <=` pagination shape (C-63).
//!
//! Ported from the IntelliJ edition's `sql/OracleLimitShape.kt` and
//! `OracleDialect.renderWrappedLimit` (`sql/Dialect.kt`): Hibernate 5.x sends
//! **every** Oracle page as a `ROWNUM` wrapper (measured against hibernate-core
//! 5.6.4 — including `Oracle12cDialect`), and a server at 11g or older has no
//! `FETCH FIRST` syntax at all. Only 6.x on 12c+ speaks `OFFSET … FETCH`, which
//! is what [`super::PaginationStyle::OracleFetch`] already renders.
//!
//! ## How this sits next to `PaginationStyle`
//!
//! The `ROWNUM` wrapper is **not** a tail clause, so it is not a dialect's static
//! [`super::PaginationStyle`] capability — Oracle keeps
//! [`super::PaginationStyle::OracleFetch`] as its default. The shape is a
//! **decision** carried next to the dialect — [`OracleLimitShape`] — and the
//! wrapper is a render entry of its own ([`super::Dialect::render_limit_wrapped`]),
//! exactly like the reference's `renderWrappedLimit` beside `renderLimit`.
//!
//! The fifth [`super::PaginationStyle::OracleRownum`] variant exists so
//! `core/xml/intercept.rs`'s `pagination_clause` can **recognise** the shape and
//! route it to that wrapper; the shape decision (below) is still what decides
//! *whether* the wrapper is used, and it is fail-closed — nothing probed means
//! the `FETCH` tail plus a hint, never a guessed wrapper.
//!
//! ## How the shape is picked (documented, fail-closed)
//!
//! The criterion is the reference's, compressed to one line:
//! **ROWNUM ⟺ known Hibernate 5.x ∥ known Oracle ≤ 11g**
//! ([`OracleLimitShape::uses_rownum_wrapper`]). Everything else — 6.x on 12c, or
//! nothing probed at all — keeps the `FETCH` tail this crate has always
//! rendered: turning a 12c+ user from "same shape as runtime" into "different
//! shape" on a hunch is a regression, not a feature.
//!
//! This build **probes nothing by itself**: there is no dependency/version
//! reader in the command layer (the SDK exposes no project library list, and
//! `dialect.mode` is declared but deliberately unread — see
//! `tests/settings_reality.rs`), so the shape every caller passes today is
//! [`OracleLimitShape::UNKNOWN`] and [`render`] answers `None`. The two
//! dimensions are still expressible, so a future version probe only has to fill
//! them in. [`hint_key`] is the message key a caller shows when the shape fell
//! back to `FETCH` for want of evidence (`None` once evidence decided it).

use super::{Dialect, LimitValue, RenderedLimit};

/// Hibernate's major line (`OracleLimitShape.kt`'s `HibernateMajor`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HibernateMajor {
    /// 5.x: Oracle pages are always `ROWNUM` wrappers.
    H5,
    /// 6.x and later: `OFFSET … FETCH` on 12c+, `ROWNUM` on ≤ 11g.
    H6,
}

/// Oracle server version band (`FETCH FIRST` exists from 12c on).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OracleServerVersion {
    /// 11g and older: `FETCH FIRST` is not valid syntax.
    AtMost11g,
    /// 12c and later.
    AtLeast12c,
}

/// The pagination shape decision for one Oracle render.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct OracleLimitShape {
    /// The project's Hibernate major line, when it was probed.
    pub hibernate: Option<HibernateMajor>,
    /// The Oracle server's version band, when it was probed.
    pub oracle: Option<OracleServerVersion>,
}

impl OracleLimitShape {
    /// Nothing probed: keep the `FETCH` tail and show [`hint_key`].
    pub const UNKNOWN: Self = Self {
        hibernate: None,
        oracle: None,
    };

    /// Whether this render uses the `ROWNUM` wrapper (true) or keeps the
    /// `FETCH` tail (false) — **known Hibernate 5.x ∥ known Oracle ≤ 11g**.
    pub fn uses_rownum_wrapper(&self) -> bool {
        self.hibernate == Some(HibernateMajor::H5)
            || self.oracle == Some(OracleServerVersion::AtMost11g)
    }

    /// Whether anything at all was probed.
    pub fn is_known(&self) -> bool {
        self.hibernate.is_some() || self.oracle.is_some()
    }
}

/// The message key a caller shows when the shape fell back to `FETCH` because
/// nothing was probed, or `None` once evidence decided the shape.
///
/// The reference keeps an information-level warning on the same condition
/// (`OracleLimitShape.kt` / `oracleLimitShapeWarning`): the preview cannot know
/// which shape the runtime uses, so it says so rather than pretending.
pub fn hint_key(shape: OracleLimitShape) -> Option<&'static str> {
    if shape.is_known() {
        None
    } else {
        Some("dialect.oracle_limit_rownum_unprobed")
    }
}

/// Render `sql` with the `ROWNUM` wrapper around it, or `None` when this render
/// keeps the `FETCH` tail.
///
/// Shapes, transcribed from hibernate-core 5.6.4's `LimitHandler`:
///
/// * max only → `SELECT * FROM ( <sql> ) WHERE ROWNUM <= {count}`;
/// * offset + max → `SELECT * FROM ( SELECT row_.*, ROWNUM rownum_ FROM ( <sql> )
///   row_ WHERE ROWNUM <= {offset+count}) WHERE rownum_ > {offset}`.
///
/// A literal `offset` at or below zero (and an absent one) takes the single
/// layer — Hibernate's own `RowSelection#getFirstRow() > 0` test. A placeholder
/// cannot be compared, so it takes the two layers; the inner bound is then `?`
/// (statically uncomputable), and the caller binds `offset + count` there —
/// this build does not pretend that is byte-identical to the runtime.
///
/// `None` for every dialect but Oracle, and for an Oracle render whose shape
/// says `FETCH` (including [`OracleLimitShape::UNKNOWN`]): the caller then
/// appends [`Dialect::render_limit_params`] as it always did.
pub fn render(
    dialect: &Dialect,
    sql: &str,
    limit: LimitValue,
    offset: Option<LimitValue>,
    shape: OracleLimitShape,
    separator: &str,
) -> Option<RenderedLimit> {
    if dialect.capabilities.pagination != super::PaginationStyle::OracleFetch {
        return None;
    }
    if !shape.uses_rownum_wrapper() {
        return None;
    }
    let mut params = 0usize;
    let count = render_value(limit, &mut params);
    let offset_text = offset.map(value_of);
    match (offset, offset_text.as_deref()) {
        (None, _) | (Some(_), Some("0")) => Some(RenderedLimit {
            sql: format!("SELECT * FROM ({separator}{sql}{separator}) WHERE ROWNUM <= {count}"),
            params,
        }),
        _ => {
            let inclusive = match (offset, limit) {
                (Some(LimitValue::Rows(o)), LimitValue::Rows(c)) => (o + c).to_string(),
                // A placeholder on either side makes the sum uncomputable.
                _ => {
                    params += 1;
                    "?".to_string()
                }
            };
            let offset_value = offset.unwrap_or(LimitValue::Rows(0));
            let outer = render_value(offset_value, &mut params);
            Some(RenderedLimit {
                sql: format!(
                    "SELECT * FROM ({separator}SELECT row_.*, ROWNUM rownum_ FROM ({separator}{sql}{separator}) row_ WHERE ROWNUM <= {inclusive}{separator}) WHERE rownum_ > {outer}"
                ),
                params,
            })
        }
    }
}

fn render_value(value: LimitValue, params: &mut usize) -> String {
    match value {
        LimitValue::Rows(n) => n.to_string(),
        LimitValue::Placeholder => {
            *params += 1;
            "?".to_string()
        }
    }
}

fn value_of(value: LimitValue) -> String {
    match value {
        LimitValue::Rows(n) => n.to_string(),
        LimitValue::Placeholder => "?".to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::dialect::by_name;

    fn oracle() -> &'static Dialect {
        by_name("Oracle").expect("Oracle is registered")
    }

    fn rownum() -> OracleLimitShape {
        OracleLimitShape {
            hibernate: Some(HibernateMajor::H5),
            oracle: None,
        }
    }

    #[test]
    fn the_dialect_entry_renders_the_wrapper_only_for_a_rownum_shape() {
        // `Dialect::render_limit_wrapped` is the wrapper-aware sibling of
        // `render_limit` (C-63): it routes the shape decision to this module.
        let wrapped = oracle()
            .render_limit_wrapped(
                "SELECT id FROM t",
                LimitValue::Rows(10),
                None,
                rownum(),
                " ",
            )
            .expect("ROWNUM wrapper");
        assert_eq!(
            wrapped.sql,
            "SELECT * FROM ( SELECT id FROM t ) WHERE ROWNUM <= 10"
        );
        // An unprobed / FETCH shape answers `None`: the caller keeps the FETCH
        // tail and never guesses a wrapper.
        assert!(
            oracle()
                .render_limit_wrapped(
                    "SELECT id FROM t",
                    LimitValue::Rows(10),
                    None,
                    OracleLimitShape::UNKNOWN,
                    " ",
                )
                .is_none()
        );
        // A non-Oracle dialect never wraps, whatever the shape says.
        assert!(
            by_name("MySQL")
                .unwrap()
                .render_limit_wrapped(
                    "SELECT id FROM t",
                    LimitValue::Rows(10),
                    None,
                    rownum(),
                    " ",
                )
                .is_none()
        );
    }

    #[test]
    fn the_criterion_is_known_h5_or_known_11g() {
        // Known Hibernate 5.x: ROWNUM whatever the server is.
        assert!(
            OracleLimitShape {
                hibernate: Some(HibernateMajor::H5),
                oracle: Some(OracleServerVersion::AtLeast12c),
            }
            .uses_rownum_wrapper()
        );
        // Known ≤ 11g: ROWNUM whatever the library is.
        assert!(
            OracleLimitShape {
                hibernate: Some(HibernateMajor::H6),
                oracle: Some(OracleServerVersion::AtMost11g),
            }
            .uses_rownum_wrapper()
        );
        // 6.x on 12c and "nothing probed" keep the FETCH tail.
        assert!(
            !OracleLimitShape {
                hibernate: Some(HibernateMajor::H6),
                oracle: Some(OracleServerVersion::AtLeast12c),
            }
            .uses_rownum_wrapper()
        );
        assert!(!OracleLimitShape::UNKNOWN.uses_rownum_wrapper());
        assert!(hint_key(OracleLimitShape::UNKNOWN).is_some());
        assert!(hint_key(rownum()).is_none());
        assert!(
            hint_key(OracleLimitShape {
                hibernate: Some(HibernateMajor::H6),
                oracle: Some(OracleServerVersion::AtLeast12c),
            })
            .is_none()
        );
    }

    #[test]
    fn max_only_wraps_once() {
        let rendered = render(
            oracle(),
            "SELECT id FROM t",
            LimitValue::Rows(10),
            None,
            rownum(),
            "\n",
        )
        .expect("ROWNUM wrapper");
        assert_eq!(
            rendered.sql,
            "SELECT * FROM (\nSELECT id FROM t\n) WHERE ROWNUM <= 10"
        );
        assert_eq!(rendered.params, 0);

        // A placeholder count renders `?` and counts one bind parameter.
        let rendered = render(
            oracle(),
            "SELECT id FROM t",
            LimitValue::Placeholder,
            None,
            rownum(),
            " ",
        )
        .expect("ROWNUM wrapper");
        assert_eq!(
            rendered.sql,
            "SELECT * FROM ( SELECT id FROM t ) WHERE ROWNUM <= ?"
        );
        assert_eq!(rendered.params, 1);

        // A literal zero offset is the same single layer.
        let rendered = render(
            oracle(),
            "SELECT id FROM t",
            LimitValue::Rows(5),
            Some(LimitValue::Rows(0)),
            rownum(),
            " ",
        )
        .expect("ROWNUM wrapper");
        assert_eq!(
            rendered.sql,
            "SELECT * FROM ( SELECT id FROM t ) WHERE ROWNUM <= 5"
        );
    }

    #[test]
    fn offset_and_max_wrap_twice_with_the_summed_inner_bound() {
        let rendered = render(
            oracle(),
            "SELECT id FROM t",
            LimitValue::Rows(10),
            Some(LimitValue::Rows(5)),
            rownum(),
            " ",
        )
        .expect("ROWNUM wrapper");
        assert_eq!(
            rendered.sql,
            "SELECT * FROM ( SELECT row_.*, ROWNUM rownum_ FROM ( SELECT id FROM t ) row_ \
             WHERE ROWNUM <= 15 ) WHERE rownum_ > 5"
        );
        assert_eq!(rendered.params, 0);

        // Placeholder offset: the inner bound cannot be summed, so it is `?`.
        let rendered = render(
            oracle(),
            "SELECT id FROM t",
            LimitValue::Rows(10),
            Some(LimitValue::Placeholder),
            rownum(),
            " ",
        )
        .expect("ROWNUM wrapper");
        assert!(
            rendered
                .sql
                .ends_with("WHERE ROWNUM <= ? ) WHERE rownum_ > ?")
        );
        assert_eq!(rendered.params, 2);
    }

    #[test]
    fn every_other_dialect_and_every_fetch_shape_answers_none() {
        // MySQL has no ROWNUM wrapper at all.
        assert!(
            render(
                by_name("MySQL").unwrap(),
                "SELECT id FROM t",
                LimitValue::Rows(10),
                None,
                rownum(),
                " "
            )
            .is_none()
        );
        // Oracle, but the shape says FETCH (unknown evidence included): the
        // caller keeps appending `render_limit_params`.
        assert!(
            render(
                oracle(),
                "SELECT id FROM t",
                LimitValue::Rows(10),
                None,
                OracleLimitShape::UNKNOWN,
                " "
            )
            .is_none()
        );
        assert!(
            render(
                oracle(),
                "SELECT id FROM t",
                LimitValue::Rows(10),
                None,
                OracleLimitShape {
                    hibernate: Some(HibernateMajor::H6),
                    oracle: Some(OracleServerVersion::AtLeast12c),
                },
                " "
            )
            .is_none()
        );
        // …and Oracle's own tail keeps working next to it.
        assert_eq!(oracle().render_limit(10, None), "FETCH FIRST 10 ROWS ONLY");
    }
}
