//! `open-query-console`: open the IDE's Query Console for a Database node, with
//! a statement typed in and **never run** (API 1.21).
//!
//! ## Filled in, not executed
//!
//! This is the whole point of the command and the one rule it must never
//! break: `Project::database_open_console` prefills the console and stops
//! there. The user presses Run themselves, in the IDE's own console, after
//! reading what was typed for them. This module therefore has no path to
//! `database_execute_query` at all — [`the_command_never_names_the_execution_api`]
//! is the guard that keeps one from growing back, and the Output line this
//! command writes says so in as many words.
//!
//! ## What the console opens on
//!
//! The selection comes from one of the four Database context menus
//! ([`crate::commands::db_menu`]). The statement is deliberately plain —
//! `SELECT * FROM public.users` for a table, `SELECT email FROM public.users`
//! for a column, nothing at all for a source or a schema (neither names a
//! table) — and identifiers are left unquoted, because the quoting a dialect
//! wants differs per driver and a wrong guess is worse than none. A reserved
//! word is one keystroke away from fixed *in the console*, which is exactly
//! where the user is.
//!
//! ## Why the Output line rather than a notification
//!
//! The console itself comes forward and shows the statement, so the answer is
//! already on screen; a notification would be a second copy of it. The Output
//! line is what the user — or a bug report — reads to confirm the plugin
//! stopped at "filled in": it repeats the statement and says it was not run.

use std::fmt::Write as _;

use openidea_plugin::{Error, Invocation};

use crate::commands::common::{self, CliError};
use crate::commands::db_menu;

/// Matches `[[contributes.commands]] id` in `plugin.toml`.
pub const ID: &str = "open-query-console";

/// `describe-table`'s usage string plus the column form, since one command
/// serves all four menus a user can reach by hand.
pub const USAGE: &str =
    r#"{"tables":[{"sourceId":"pg:inventory","schema":"public","table":"users"}]}"#;

/// The message key for "the console would not open". It sits outside the
/// `KEY_*` naming the i18n scan watches, exactly like `describe_table`'s key:
/// the text lives in `src/i18n.rs` under the `db.schema` prefix this lane
/// already owns.
pub const UNAVAILABLE_KEY: &str = "db.schema.console-unavailable";

/// Dispatch entry.
pub fn run(ctx: &Invocation, arg: Option<&str>) -> Result<Option<String>, Error> {
    // D-31: a table-node menu item may add `"kind":"explain"` / `"count"` to
    // the host's own selection JSON. Absent or unrecognised is the plain
    // `SELECT *`, so the existing menu entry keeps its behaviour.
    // ([`parse_console_kind`](db_menu::parse_console_kind) never refuses: a
    // malformed argument is `parse`'s error to report, below.)
    let kind = db_menu::parse_console_kind(ctx, arg).unwrap_or_default();
    open_with_kind(ctx, arg, ID, kind)
}

/// [`run`] with the statement kind and the command name passed in.
///
/// The two table-node commands of D-31
/// ([`crate::commands::console_table`]) fix their own kind and report under
/// their own name through this same entry, so "filled in, not executed" has
/// exactly one implementation and one Output shape.
pub(crate) fn open_with_kind(
    ctx: &Invocation,
    arg: Option<&str>,
    command: &str,
    kind: db_menu::ConsoleKind,
) -> Result<Option<String>, Error> {
    match open(ctx, arg, command, kind) {
        Ok(text) => {
            common::emit_showing(&text)?;
            Ok(None)
        }
        // A refused grant is answered with the translated advice alone; the
        // host's raw refusal still reaches Output.
        Err(err) if err.capability.is_some() => common::fail_localized(err),
        Err(err) => common::fail(err),
    }
}

fn open(
    ctx: &Invocation,
    arg: Option<&str>,
    command: &str,
    kind: db_menu::ConsoleKind,
) -> Result<String, CliError> {
    let arg = arg.ok_or_else(|| common::missing_arg(USAGE))?;
    let selection = db_menu::parse(ctx, Some(arg))?;
    let plan = selection.console_plan_with(kind)?;
    let project = common::project(ctx)?;
    project
        .database_open_console(&plan.source_id, plan.sql.as_deref(), plan.schema.as_deref())
        .map_err(|error| unavailable(&plan, &error))?;

    let mut text = String::new();
    let _ = writeln!(text, "-- {command}: {}{}", plan.label, plan.detail);
    match plan.sql.as_deref() {
        Some(sql) => {
            let _ = writeln!(
                text,
                "-- typed into the Query Console, NOT run — press Run there when you are ready:"
            );
            let _ = writeln!(text, "{sql}");
        }
        None => {
            let _ = writeln!(
                text,
                "-- opened the Query Console on {}{} — nothing was typed and nothing was run",
                plan.label, plan.detail
            );
        }
    }
    if plan.ignored > 0 {
        let _ = writeln!(
            text,
            "-- note: {} node(s) were also selected; one console opens per click, so only the \
             first is used",
            plan.ignored
        );
    }
    Ok(text)
}

/// The command's failure for a console the host would not open.
///
/// The detail stays the host's raw reason; the translated advice is the key's
/// text, so [`common::fail_localized`] does not print it twice.
fn unavailable(plan: &db_menu::ConsolePlan, error: &Error) -> CliError {
    let err = CliError::new(UNAVAILABLE_KEY, format!("{}: {error}", plan.label));
    // A refused `database.schema` is fixed in Settings, not by retyping the
    // command: mark it so the notification offers the permissions page.
    match error {
        Error::Denied(capability) => err.denied(capability.clone()),
        _ => err,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use openidea_plugin::mock::MockHost;

    fn host_with(capabilities: &[&str]) -> MockHost {
        let host = MockHost::install().with_capabilities(capabilities);
        host.set_project_root(Some("/project"));
        host
    }

    fn output(host: &MockHost) -> String {
        host.output()[common::CHANNEL].clone()
    }

    const TABLE_ARG: &str = r#"{"tables":[{"sourceId":"pg:inventory","catalog":null,
        "schema":"public","table":"users","kind":"table","driver":"postgres"}]}"#;

    #[test]
    fn a_table_node_opens_a_console_with_a_select_star_filled_in() {
        let host = host_with(&["project.read", "database.schema"]);
        run(&host.invocation(), Some(TABLE_ARG)).unwrap();

        // The host call, field for field: the statement is prefilled, the
        // schema is the one to switch to.
        assert_eq!(
            host.opened_db_consoles(),
            [(
                "/project".to_string(),
                "pg:inventory".to_string(),
                Some("SELECT * FROM public.users".to_string()),
                Some("public".to_string())
            )]
        );
        let text = output(&host);
        assert!(
            text.contains("-- open-query-console: public.users"),
            "{text}"
        );
        assert!(
            text.contains("NOT run"),
            "the Output line says the statement was not executed: {text}"
        );
        assert!(text.contains("SELECT * FROM public.users"), "{text}");
    }

    /// D-31: the two extra table-node menu items. `kind` rides in the host's own
    /// selection JSON; absent (or unknown) is the plain `SELECT *`, so the
    /// existing menu entry keeps its behaviour.
    #[test]
    fn a_table_node_can_prefill_explain_and_count() {
        let host = host_with(&["project.read", "database.schema"]);
        let arg = |kind: &str| {
            format!(
                r#"{{"tables":[{{"sourceId":"pg:inventory","schema":"public","table":"users","kind":"table"}}],"kind":"{kind}"}}"#
            )
        };
        run(&host.invocation(), Some(&arg("explain"))).unwrap();
        assert_eq!(
            host.opened_db_consoles()[0].2.as_deref(),
            Some("EXPLAIN SELECT * FROM public.users"),
            "the explain menu item"
        );
        run(&host.invocation(), Some(&arg("count"))).unwrap();
        assert_eq!(
            host.opened_db_consoles()[1].2.as_deref(),
            Some("SELECT COUNT(*) FROM public.users"),
            "the count menu item"
        );
        // Default: unchanged.
        run(&host.invocation(), Some(&arg("select"))).unwrap();
        assert_eq!(
            host.opened_db_consoles()[2].2.as_deref(),
            Some("SELECT * FROM public.users")
        );
        // An unknown kind is the default, not a refusal: a typo must not break
        // a selection the host produced.
        run(&host.invocation(), Some(&arg("nonsense"))).unwrap();
        assert_eq!(
            host.opened_db_consoles()[3].2.as_deref(),
            Some("SELECT * FROM public.users")
        );
        // Nothing is ever run, whatever the kind.
        for (_, _, sql, _) in host.opened_db_consoles() {
            assert!(
                sql.as_deref()
                    .is_none_or(|sql| !sql.to_ascii_lowercase().contains("insert")),
                "a fill-in command must not build a write: {sql:?}"
            );
        }
    }

    /// A column node gets the same two kinds, written against its own column.
    #[test]
    fn a_column_node_can_prefill_explain_and_count_too() {
        let host = host_with(&["project.read", "database.schema"]);
        let column = r#""columns":[{"sourceId":"pg:inventory","schema":"public","table":"users","column":"email","typeName":"varchar"}]"#;
        run(
            &host.invocation(),
            Some(&format!(r#"{{{column},"kind":"explain"}}"#)),
        )
        .unwrap();
        run(
            &host.invocation(),
            Some(&format!(r#"{{{column},"kind":"count"}}"#)),
        )
        .unwrap();
        assert_eq!(
            host.opened_db_consoles()[0].2.as_deref(),
            Some("EXPLAIN SELECT email FROM public.users")
        );
        assert_eq!(
            host.opened_db_consoles()[1].2.as_deref(),
            Some("SELECT COUNT(email) FROM public.users")
        );
    }

    /// The hard requirement: this command must never reach the execution API.
    ///
    /// A behavioural assertion cannot see an execution that the mock happily
    /// answers, so the guard is on the source: the production half of this
    /// module (everything above the test module) does not name the execute
    /// call. Adding one turns this red.
    #[test]
    fn the_command_never_names_the_execution_api() {
        let source = include_str!("open_query_console.rs");
        let production = source
            .split("#[cfg(test)]")
            .next()
            .expect("the file has a production half");
        // Comments are stripped first: the module's own documentation names the
        // call it must never make, and that sentence must not read as the call.
        let code = crate::commands::db_menu::tests_support::code_lines(production);
        for forbidden in ["execute_query", "database_execute_query", "database.query"] {
            assert!(
                !code.contains(forbidden),
                "`{forbidden}` must not appear in the production code of a \
                 fill-in-only command (and `database.query` is not even granted to it)"
            );
        }
    }

    #[test]
    fn a_column_node_fills_in_a_select_of_that_column() {
        let host = host_with(&["project.read", "database.schema"]);
        run(
            &host.invocation(),
            Some(
                r#"{"columns":[{"sourceId":"pg:inventory","schema":"public","table":"users",
                    "column":"email","typeName":"varchar","driver":"postgres"}]}"#,
            ),
        )
        .unwrap();
        assert_eq!(
            host.opened_db_consoles()[0].2.as_deref(),
            Some("SELECT email FROM public.users")
        );
    }

    #[test]
    fn a_source_node_opens_an_empty_console() {
        let host = host_with(&["project.read", "database.schema"]);
        run(
            &host.invocation(),
            Some(r#"{"sources":[{"sourceId":"pg:inventory","name":"Inventory","driver":"postgres"}]}"#),
        )
        .unwrap();
        assert_eq!(
            host.opened_db_consoles(),
            [(
                "/project".to_string(),
                "pg:inventory".to_string(),
                None,
                None
            )],
            "nothing typed, nothing to run"
        );
        assert!(output(&host).contains("nothing was typed and nothing was run"));
    }

    #[test]
    fn a_schema_node_switches_the_console_to_it() {
        let host = host_with(&["project.read", "database.schema"]);
        run(
            &host.invocation(),
            Some(
                r#"{"schemas":[{"sourceId":"pg:inventory","schema":"reporting","kind":"schema"}]}"#,
            ),
        )
        .unwrap();
        assert_eq!(
            host.opened_db_consoles(),
            [(
                "/project".to_string(),
                "pg:inventory".to_string(),
                None,
                Some("reporting".to_string())
            )]
        );
    }

    #[test]
    fn a_refused_grant_offers_the_permissions_page_and_opens_no_console() {
        // No `database.schema`.
        let host = host_with(&["project.read"]);
        common::reset_notices();
        let err = run(&host.invocation(), Some(TABLE_ARG)).unwrap_err();
        assert!(
            matches!(err, Error::Failed(ref text) if text.contains(UNAVAILABLE_KEY)),
            "{err:?}"
        );
        assert!(
            host.opened_db_consoles().is_empty(),
            "a refused grant must not leave a half-opened console"
        );
        let boxes = host.notifications_with_actions();
        assert_eq!(boxes.len(), 1, "{boxes:?}");
        assert_eq!(
            boxes[0].actions[0].command,
            common::OPEN_PERMISSIONS_COMMAND
        );
        assert!(
            boxes[0].notification.body.contains("database.schema"),
            "the box names the grant to tick: {}",
            boxes[0].notification.body
        );
    }

    #[test]
    fn an_untrusted_project_is_reported_as_a_localized_refusal() {
        let host = host_with(&["project.read", "database.schema"]);
        host.set_restricted(true);
        common::reset_notices();
        let err = run(&host.invocation(), Some(TABLE_ARG)).unwrap_err();
        assert!(
            matches!(err, Error::Failed(ref text) if text.contains(UNAVAILABLE_KEY)),
            "{err:?}"
        );
        assert!(host.opened_db_consoles().is_empty());
    }

    #[test]
    fn a_selection_of_several_tables_opens_one_console_and_says_so() {
        let host = host_with(&["project.read", "database.schema"]);
        run(
            &host.invocation(),
            Some(
                r#"{"tables":[{"sourceId":"pg","schema":"public","table":"a"},
                    {"sourceId":"pg","schema":"public","table":"b"}]}"#,
            ),
        )
        .unwrap();
        assert_eq!(host.opened_db_consoles().len(), 1);
        assert_eq!(
            host.opened_db_consoles()[0].2.as_deref(),
            Some("SELECT * FROM public.a")
        );
        assert!(output(&host).contains("1 node(s) were also selected"));
    }

    #[test]
    fn without_a_project_the_command_says_so() {
        let host = MockHost::install().with_capabilities(&["project.read", "database.schema"]);
        host.set_project_root(None);
        let err = run(&host.invocation(), Some(TABLE_ARG)).unwrap_err();
        assert!(
            matches!(err, Error::Failed(ref text) if text.contains(common::KEY_NO_PROJECT)),
            "{err:?}"
        );
    }

    #[test]
    fn a_missing_or_malformed_argument_keeps_the_shared_key() {
        let host = host_with(&["project.read", "database.schema"]);
        let err = run(&host.invocation(), None).unwrap_err();
        assert!(
            matches!(err, Error::Failed(ref text) if text.contains(common::KEY_MISSING_ARG)),
            "{err:?}"
        );
        let err = run(&host.invocation(), Some("{nope")).unwrap_err();
        assert!(
            matches!(err, Error::Failed(ref text) if text.contains(common::KEY_JSON_INVALID)),
            "{err:?}"
        );
    }
}
