//! `console-explain-table` / `console-count-table`: the table-node context
//! menu's two extra entries (D-31, `database.table.context` from API 1.20).
//!
//! ## Why two commands instead of one with an argument
//!
//! `open-query-console` already knows how to prefill `EXPLAIN SELECT * FROM t`
//! and `SELECT COUNT(*) FROM t` —
//! [`ConsoleKind`](crate::commands::db_menu::ConsoleKind) picks which, and it
//! is read from the `"kind"` field of the host's own selection JSON
//! ([`parse_console_kind`](crate::commands::db_menu::parse_console_kind)). What
//! is missing is a way to *put* that field there: a `[[contributes.menus]]`
//! entry names a command and nothing else, so a menu item cannot add a field to
//! the selection JSON the host builds for the click.
//!
//! Hence the fallback the plan wrote down: one command per kind, each fixing
//! its own. `console-explain-table` and `console-count-table` are thin wrappers —
//! the parse, the statement, the host call and the Output line are all
//! `open-query-console`'s, reached through
//! [`open_query_console::open_with_kind`], so there is one implementation of
//! "filled in, not executed" rather than three copies of it.
//!
//! ## The one rule these two inherit
//!
//! `Project::database_open_console` prefills the console and stops. Neither
//! command runs the statement, asks for a plan, or names the execution API —
//! the user presses Run in the IDE's own console, after reading what was typed
//! for them. [`neither_command_names_the_execution_api`] is the source-level
//! guard that keeps one from growing back, exactly as
//! [`crate::commands::open_query_console`] has.
//!
//! ## What each accepts
//!
//! The host's selection JSON, byte for byte the shape `open-query-console`
//! takes (`{"tables":[…]}` — or `{"columns":[…]}` if the user runs the command
//! by hand on a column). A source or a schema selection names no table, so no
//! statement can be written for it and the console opens empty; that is
//! [`console_plan_with`](crate::commands::db_menu::Selection::console_plan_with)'s
//! existing rule, kept rather than duplicated.

use openidea_plugin::{Error, Invocation};

use crate::commands::db_menu::ConsoleKind;
use crate::commands::open_query_console;

/// Matches `[[contributes.commands]] id` in `plugin.toml`.
pub const ID_EXPLAIN: &str = "console-explain-table";

/// See [`ID_EXPLAIN`].
pub const ID_COUNT: &str = "console-count-table";

/// Dispatch entry for `console-explain-table`: `EXPLAIN SELECT * FROM t`.
pub fn run_explain(ctx: &Invocation, arg: Option<&str>) -> Result<Option<String>, Error> {
    open_query_console::open_with_kind(ctx, arg, ID_EXPLAIN, ConsoleKind::Explain)
}

/// Dispatch entry for `console-count-table`: `SELECT COUNT(*) FROM t`.
pub fn run_count(ctx: &Invocation, arg: Option<&str>) -> Result<Option<String>, Error> {
    open_query_console::open_with_kind(ctx, arg, ID_COUNT, ConsoleKind::Count)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::commands::common;
    use openidea_plugin::mock::MockHost;

    fn host() -> MockHost {
        let host = MockHost::install().with_capabilities(&["project.read", "database.schema"]);
        host.set_project_root(Some("/project"));
        host
    }

    fn output(host: &MockHost) -> String {
        host.output()[common::CHANNEL].clone()
    }

    const TABLE_ARG: &str = r#"{"tables":[{"sourceId":"pg:inventory","catalog":null,
        "schema":"public","table":"users","kind":"table","driver":"postgres"}]}"#;

    #[test]
    fn explain_prefills_an_explain_select_and_opens_one_console() {
        let host = host();
        run_explain(&host.invocation(), Some(TABLE_ARG)).unwrap();

        // The whole host call: prefilled, schema switched, opened once.
        assert_eq!(
            host.opened_db_consoles(),
            [(
                "/project".to_string(),
                "pg:inventory".to_string(),
                Some("EXPLAIN SELECT * FROM public.users".to_string()),
                Some("public".to_string())
            )]
        );
        let text = output(&host);
        assert!(
            text.contains("-- console-explain-table: public.users"),
            "the Output line names the command that was run: {text}"
        );
        assert!(text.contains("NOT run"), "{text}");
        assert!(
            text.contains("EXPLAIN SELECT * FROM public.users"),
            "{text}"
        );
    }

    #[test]
    fn count_prefills_a_row_count_and_opens_one_console() {
        let host = host();
        run_count(&host.invocation(), Some(TABLE_ARG)).unwrap();

        assert_eq!(
            host.opened_db_consoles(),
            [(
                "/project".to_string(),
                "pg:inventory".to_string(),
                Some("SELECT COUNT(*) FROM public.users".to_string()),
                Some("public".to_string())
            )]
        );
        let text = output(&host);
        assert!(
            text.contains("-- console-count-table: public.users"),
            "{text}"
        );
        assert!(text.contains("NOT run"), "{text}");
        assert!(text.contains("SELECT COUNT(*) FROM public.users"), "{text}");
    }

    /// The two commands differ in the statement and in nothing else, so a
    /// schema-less table (the host reports `""`) and a multi-node selection
    /// behave exactly as they do on `open-query-console`.
    #[test]
    fn the_shared_rules_still_hold() {
        let schema_less = host();
        run_count(
            &schema_less.invocation(),
            Some(r#"{"tables":[{"sourceId":"lite","schema":"","table":"users"}]}"#),
        )
        .unwrap();
        assert_eq!(
            schema_less.opened_db_consoles()[0].2.as_deref(),
            Some("SELECT COUNT(*) FROM users"),
            "no schema means no prefix, not `Some(\"\")`"
        );
        assert_eq!(schema_less.opened_db_consoles()[0].3, None);

        let several = host();
        run_explain(
            &several.invocation(),
            Some(
                r#"{"tables":[{"sourceId":"pg","schema":"public","table":"a"},
                    {"sourceId":"pg","schema":"public","table":"b"}]}"#,
            ),
        )
        .unwrap();
        assert_eq!(
            several.opened_db_consoles().len(),
            1,
            "one console per click"
        );
        assert!(output(&several).contains("1 node(s) were also selected"));
    }

    /// A source or a schema names no table: nothing to EXPLAIN, nothing to
    /// count. The console opens empty rather than the command inventing a
    /// statement for a node that has no table.
    #[test]
    fn a_selection_that_names_no_table_opens_an_empty_console() {
        let host = host();
        run_explain(
            &host.invocation(),
            Some(r#"{"sources":[{"sourceId":"pg:inventory","name":"Inventory"}]}"#),
        )
        .unwrap();
        assert_eq!(
            host.opened_db_consoles(),
            [(
                "/project".to_string(),
                "pg:inventory".to_string(),
                None,
                None
            )]
        );
        assert!(output(&host).contains("nothing was typed and nothing was run"));
    }

    #[test]
    fn a_missing_empty_or_malformed_argument_keeps_the_shared_keys() {
        let host = host();
        for run in [run_explain, run_count] {
            let err = run(&host.invocation(), None).unwrap_err();
            assert!(
                matches!(err, Error::Failed(ref text) if text.contains(common::KEY_MISSING_ARG)),
                "{err:?}"
            );
            let err = run(&host.invocation(), Some(r#"{"tables":[]}"#)).unwrap_err();
            assert!(
                matches!(err, Error::Failed(ref text) if text.contains(common::KEY_EMPTY_ARG)),
                "{err:?}"
            );
            let err = run(&host.invocation(), Some("{nope")).unwrap_err();
            assert!(
                matches!(err, Error::Failed(ref text) if text.contains(common::KEY_JSON_INVALID)),
                "{err:?}"
            );
        }
        assert!(
            host.opened_db_consoles().is_empty(),
            "a refused argument must not leave a half-opened console"
        );
    }

    #[test]
    fn a_refused_grant_offers_the_permissions_page_and_opens_no_console() {
        let host = MockHost::install().with_capabilities(&["project.read"]);
        host.set_project_root(Some("/project"));
        common::reset_notices();
        let err = run_count(&host.invocation(), Some(TABLE_ARG)).unwrap_err();
        assert!(
            matches!(err, Error::Failed(ref text)
                if text.contains(open_query_console::UNAVAILABLE_KEY)),
            "{err:?}"
        );
        assert!(host.opened_db_consoles().is_empty());
        let boxes = host.notifications_with_actions();
        assert_eq!(boxes.len(), 1, "{boxes:?}");
        assert_eq!(
            boxes[0].actions[0].command,
            common::OPEN_PERMISSIONS_COMMAND
        );
    }

    /// Prefill-only, checked where a behavioural assertion cannot reach: the
    /// mock happily answers an execution, so the guard is on the source. The
    /// production half of this module must not name the execution API; adding
    /// one turns this red.
    #[test]
    fn neither_command_names_the_execution_api() {
        let source = include_str!("console_table.rs");
        let production = source
            .split("#[cfg(test)]")
            .next()
            .expect("the file has a production half");
        let code = crate::commands::db_menu::tests_support::code_lines(production);
        for forbidden in ["execute_query", "database_execute_query", "database.query"] {
            assert!(
                !code.contains(forbidden),
                "`{forbidden}` must not appear in the production code of a \
                 fill-in-only command (and `database.query` is not even granted to it)"
            );
        }
    }
}
