//! `console-sql`: preview the SQL behind a clickable Run/Debug console line.
//!
//! The console link rules in [`crate::console`] make MyBatis `Preparing:` /
//! `Parameters:` lines clickable and run this command with the host's click
//! payload `{ text, line, argument }`. The command pulls the console line back
//! out of that payload, lets [`crate::console::statement`] turn it into SQL (it
//! remembers a `Preparing:` line so the following `Parameters:` click completes
//! it), and hands the result to `preview-sql` — the same preview tab every other
//! entry point opens.
//!
//! Without a payload the argument is treated as a bare log line, so the command
//! is usable from Find Action and from a test without a console.

use openidea_plugin::{Error, Invocation};

use crate::commands::common::{self, CliError};
use crate::console::{self, Found};

/// Matches `[[contributes.commands]] id` in `plugin.toml`.
pub const ID: &str = "console-sql";

/// What the command accepts as `arg`.
pub const USAGE: &str = "<console link payload> | <mybatis log line>";

/// Nothing was handed over at all.
pub const KEY_NO_LINE: &str = "console_sql.no_line";
/// A `Parameters:` line was clicked before any `Preparing:` line was seen.
pub const KEY_PARAMETERS_ONLY: &str = "console_sql.parameters_only";
/// The line is not a MyBatis statement or parameter row.
pub const KEY_NOT_SQL: &str = "console_sql.not_sql";

/// What one invocation should do, decided without touching the host — so the
/// decision (and its message key) is unit-testable.
#[derive(Debug, PartialEq, Eq)]
pub enum Plan {
    /// Preview this SQL through `preview-sql`.
    Preview(String),
    /// Fail with this key and English detail.
    Fail(&'static str, String),
}

/// Decide what `arg` asks for.
pub fn plan(arg: Option<&str>) -> Plan {
    let missing = || Plan::Fail(KEY_NO_LINE, format!("expected {USAGE}"));
    let Some(arg) = arg.map(str::trim).filter(|arg| !arg.is_empty()) else {
        return missing();
    };
    let Some(line) = console::console_line(arg) else {
        return missing();
    };
    match console::statement(&line) {
        Some(Found::Sql { sql, .. }) => Plan::Preview(sql),
        Some(Found::ParametersOnly) => Plan::Fail(
            KEY_PARAMETERS_ONLY,
            "click the `Preparing:` line of this statement first, then its `Parameters:` line"
                .to_string(),
        ),
        None => Plan::Fail(
            KEY_NOT_SQL,
            "the line is not a MyBatis `Preparing:` / `Parameters:` row".to_string(),
        ),
    }
}

/// Dispatch entry.
pub fn run(ctx: &Invocation, arg: Option<&str>) -> Result<Option<String>, Error> {
    match plan(arg) {
        // `preview-sql` owns the preview tab and reports its own failures.
        Plan::Preview(sql) => crate::commands::preview_sql::run(ctx, Some(&sql)),
        Plan::Fail(key, detail) => common::fail(CliError::new(key, detail)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A host for the parser's settings, and the state lock because the
    /// remembered `Preparing:` line is process-wide.
    fn setup() -> (
        openidea_plugin::mock::MockHost,
        crate::views::StateLockGuard,
    ) {
        let guard = crate::views::test_state_lock();
        let host = openidea_plugin::mock::MockHost::install();
        (host, guard)
    }

    #[test]
    fn an_empty_argument_is_reported_instead_of_previewing_nothing() {
        let _setup = setup();
        for arg in [None, Some(""), Some("   ")] {
            match plan(arg) {
                Plan::Fail(key, detail) => {
                    assert_eq!(key, KEY_NO_LINE);
                    assert!(detail.contains("console link payload"), "{detail}");
                }
                other => panic!("expected a failure, got {other:?}"),
            }
        }
    }

    #[test]
    fn a_plain_log_line_is_not_a_statement() {
        let _setup = setup();
        assert!(matches!(
            plan(Some("2026-12-06 12:00:00 DEBUG Started in 1.2s")),
            Plan::Fail(KEY_NOT_SQL, _)
        ));
    }

    #[test]
    fn a_click_payload_previews_the_statement() {
        let _setup = setup();
        let payload = r#"{"text":"Preparing: SELECT ?","line":"==>  Preparing: SELECT id FROM t_user WHERE id = ?","argument":null}"#;
        match plan(Some(payload)) {
            Plan::Preview(sql) => assert!(sql.contains("t_user"), "{sql}"),
            other => panic!("expected a preview, got {other:?}"),
        }
    }
}
