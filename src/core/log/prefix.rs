//! "Parsed nothing, but the text looks like MyBatis" probe.
//!
//! `log.prefix` is matched as a case-insensitive substring (or line head, see
//! [`super::text::after_prefix`]). A value that does not match the console's
//! real prefix makes the whole MyBatis family parse to zero entries, and until
//! this module existed nothing said so: the panel showed its normal empty state,
//! the commands printed `entries: 0`, and the only way to find the cause was to
//! read the settings page and notice the prefix had been edited.
//!
//! [`detect`] answers one question — "did this text carry MyBatis rows that the
//! configured prefix failed to match?" — and the callers run it **only** when a
//! pass produced no entries, so the normal path pays nothing. It is a plain
//! linear scan with no allocation beyond the returned struct.

use super::model::ParseOptions;
use super::text::{after_prefix, find_ci, is_log_framework_line};

/// What the probe found.
///
/// Everything here is data; the wording lives in `crate::i18n` (the core never
/// returns display strings, the same rule the `message_keys` follow).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PrefixMismatch {
    /// Rows that carry a MyBatis marker: `==>  Preparing:` / `==> Parameters:` /
    /// `<==      Total:` / a bare `Preparing:` row.
    pub suspect_lines: usize,
    /// `log.prefix` in force, trimmed — the value the parser required.
    pub configured_prefix: String,
    /// The marker the rows really carry (`Preparing:`, `Parameters:`, …), which
    /// is the value the notice suggests.
    pub detected_marker: String,
    /// `log.mixedPrefix` in force. When it is off, an in-line `==>  Preparing:`
    /// is not a prefix at all — a second, independent way to get zero entries.
    pub mixed_prefix: bool,
}

/// Statement markers a MyBatis row carries, lower-case for matching.
const BODY_MARKERS: [(&str, &str); 3] = [
    ("preparing:", "Preparing:"),
    ("parameters:", "Parameters:"),
    ("executing:", "Executing:"),
];

/// Close-row markers (`<==      Total: 1` / `<==    Updates: 1`).
const CLOSE_MARKERS: [(&str, &str); 2] = [("total:", "Total:"), ("updates:", "Updates:")];

/// Markers that open a statement. Only these count on a logger-prefixed row
/// without an arrow: a business line may well say `parameters: 3`, while a
/// statement row starts with `Preparing:` / `Executing:`.
const STATEMENT_MARKERS: [(&str, &str); 2] =
    [("preparing:", "Preparing:"), ("executing:", "Executing:")];

/// The rows that look like MyBatis output while the configured prefix matched
/// nothing, or `None` when this is not a prefix problem.
///
/// Three guards keep the probe from blaming the setting for something else:
///
/// - an empty `log.prefix` disables the family on purpose, so there is nothing
///   to "fix";
/// - any line the configured prefix *does* match means the zero-entry result has
///   another cause (an empty body waiting for its SQL, a filter, …);
/// - a line only counts when it carries a marker in a MyBatis shape (an arrow,
///   a logger prefix, or a bare marker at the line head), so a business row that
///   merely says `parameters:` is not counted.
pub fn detect(text: &str, opts: &ParseOptions) -> Option<PrefixMismatch> {
    let configured = opts.sql_prefix.trim();
    if configured.is_empty() {
        return None;
    }
    let needle = configured.to_ascii_lowercase();
    let mut suspect_lines = 0usize;
    let mut detected: Option<&'static str> = None;
    for line in text.lines() {
        if after_prefix(line, &needle, opts.mixed_prefix).is_some() {
            return None;
        }
        if let Some(marker) = marker_of(line) {
            suspect_lines += 1;
            detected.get_or_insert(marker);
        }
    }
    Some(PrefixMismatch {
        suspect_lines,
        configured_prefix: configured.to_string(),
        detected_marker: detected?.to_string(),
        mixed_prefix: opts.mixed_prefix,
    })
}

/// The MyBatis marker `line` carries, in display form.
fn marker_of(line: &str) -> Option<&'static str> {
    // A bare row (`Preparing: SELECT …`) — the shape `log.prefix` defaults to.
    if let Some(found) = BODY_MARKERS
        .iter()
        .find(|(marker, _)| after_prefix(line.trim_start(), marker, false).is_some())
    {
        return Some(found.1);
    }
    // Standard logback MyBatis: `… Mapper.select : ==>  Preparing: SELECT …`
    // and `… : <==      Total: 1`.
    if find_ci(line, "==>").is_some()
        && let Some(found) = BODY_MARKERS
            .iter()
            .find(|(marker, _)| find_ci(line, marker).is_some())
    {
        return Some(found.1);
    }
    if find_ci(line, "<==").is_some()
        && let Some(found) = CLOSE_MARKERS
            .iter()
            .find(|(marker, _)| find_ci(line, marker).is_some())
    {
        return Some(found.1);
    }
    // A logger-prefixed row without the arrows (`… MyMapper.select : Preparing: …`).
    if is_log_framework_line(line)
        && let Some(found) = STATEMENT_MARKERS
            .iter()
            .find(|(marker, _)| find_ci(line, marker).is_some())
    {
        return Some(found.1);
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A logback console with the three-row MyBatis triple, the shape the
    /// 2026-12-05 acceptance fixture had (nine statements, twenty-seven rows).
    const LOGBACK: &str = "\
2026-12-05 10:00:00.100 DEBUG 4242 --- [nio-8080-exec-1] c.s.m.m.UserMapper.selectById : ==>  Preparing: SELECT id, username FROM user WHERE id = ?
2026-12-05 10:00:00.105 DEBUG 4242 --- [nio-8080-exec-1] c.s.m.m.UserMapper.selectById : ==> Parameters: 1(Integer)
2026-12-05 10:00:00.110 DEBUG 4242 --- [nio-8080-exec-1] c.s.m.m.UserMapper.selectById : <==      Total: 1
";

    fn options(prefix: &str) -> ParseOptions {
        ParseOptions {
            sql_prefix: prefix.to_string(),
            ..ParseOptions::default()
        }
    }

    #[test]
    fn a_wrong_prefix_is_reported_with_the_marker_that_was_really_there() {
        let found = detect(LOGBACK, &options("Preparing2:")).expect("a mismatch");
        assert_eq!(found.suspect_lines, 3, "all three rows of the triple");
        assert_eq!(found.configured_prefix, "Preparing2:");
        assert_eq!(found.detected_marker, "Preparing:");
        assert!(found.mixed_prefix);
    }

    #[test]
    fn the_default_prefix_matches_so_nothing_is_reported() {
        // Guard two: a line the configured prefix matches means the zero-entry
        // result has another cause, and the setting is not to blame.
        assert_eq!(detect(LOGBACK, &options("Preparing:")), None);
    }

    #[test]
    fn an_empty_prefix_is_a_deliberate_disable_not_a_mismatch() {
        assert_eq!(detect(LOGBACK, &options("")), None);
        assert_eq!(detect(LOGBACK, &options("   ")), None);
    }

    #[test]
    fn text_without_mybatis_rows_is_not_reported() {
        let text = "2026-12-05 10:00:00.100 INFO 4242 --- [main] c.e.App : started\n";
        assert_eq!(detect(text, &options("Preparing2:")), None);
        // A business row that merely contains `parameters:` is not a marker.
        let business = "2026-12-05 10:00:00.100 INFO 4242 --- [main] c.e.App : parameters: 3\n";
        assert_eq!(detect(business, &options("Preparing2:")), None);
    }

    #[test]
    fn a_bare_console_row_is_recognised_too() {
        let found = detect(
            "Preparing: SELECT 1\nParameters: 1(Long)\n",
            &options("SQL:"),
        )
        .expect("a mismatch");
        assert_eq!(found.suspect_lines, 2);
        assert_eq!(found.detected_marker, "Preparing:");
    }

    #[test]
    fn a_logger_row_without_arrows_still_counts() {
        let text = "2026-12-05 10:00:00.100 DEBUG 4242 --- [main] c.s.m.UserMapper : Preparing: SELECT 1\n";
        let found = detect(text, &options("SQL:")).expect("a mismatch");
        assert_eq!(found.suspect_lines, 1);
    }

    #[test]
    fn the_lenient_prefix_switch_is_reported() {
        // `log.mixedPrefix` off + an in-line prefix: the rows are there, the
        // prefix is right, and the switch is what refused them.
        let opts = ParseOptions {
            mixed_prefix: false,
            ..options("Preparing:")
        };
        let found = detect(LOGBACK, &opts).expect("a mismatch");
        assert_eq!(found.suspect_lines, 3);
        assert!(!found.mixed_prefix, "the notice says the switch is off");
    }

    #[test]
    fn a_close_row_alone_names_its_own_marker() {
        let text = "2026-12-05 10:00:00.110 DEBUG 4242 --- [nio-8080-exec-1] c.s.m.UserMapper : <==      Total: 1\n";
        let found = detect(text, &options("Preparing2:")).expect("a mismatch");
        assert_eq!(found.detected_marker, "Total:");
    }
}
