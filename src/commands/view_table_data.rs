//! `view-table-data`: open the IDE's native table data grid for a Database node
//! (API 1.21).
//!
//! `Project::database_open_table_data` hands the table to the IDE's own data
//! grid. That is the point: the rows are rendered by the IDE, never pass through
//! this plugin, and this command therefore returns no data of its own — it is
//! the IntelliJ edition's "Jump to Data" (F26's sibling), which
//! `docs/LIMITS.md` had listed as impossible before API 1.21 gave a plugin the
//! `database.query` grant and this call.
//!
//! ## Why this command is so small
//!
//! It must be. The capability it needs is the high-risk one — "opens a table's
//! data grid" is as close to "reads your data" as a grant can read — so the
//! command's whole job is one host call and one sentence back, and it names no
//! other database API at all ([`the_command_only_opens_the_grid`]). Anything
//! larger belongs in the IDE's grid, which the user already trusts with rows.
//!
//! ## Which nodes offer it
//!
//! A table node, and a column node (which names its table). A source or a schema
//! names no table, so it is refused rather than guessed — see
//! [`crate::commands::db_menu::Selection::table_plan`].

use std::fmt::Write as _;

use openidea_plugin::{Error, Invocation};

use crate::commands::common::{self, CliError};
use crate::commands::db_menu;

/// Matches `[[contributes.commands]] id` in `plugin.toml`.
pub const ID: &str = "view-table-data";

pub const USAGE: &str =
    r#"{"tables":[{"sourceId":"pg:inventory","schema":"public","table":"users"}]}"#;

/// The message key for "the data grid would not open". Outside the `KEY_*`
/// naming the i18n scan watches, like the sibling keys in `describe_table` and
/// `open_query_console`; its text lives in `src/i18n.rs` under `db.schema`.
pub const UNAVAILABLE_KEY: &str = "db.schema.data-unavailable";

/// Dispatch entry.
pub fn run(ctx: &Invocation, arg: Option<&str>) -> Result<Option<String>, Error> {
    match open(ctx, arg) {
        Ok(text) => {
            common::emit_showing(&text)?;
            Ok(None)
        }
        Err(err) if err.capability.is_some() => common::fail_localized(err),
        Err(err) => common::fail(err),
    }
}

fn open(ctx: &Invocation, arg: Option<&str>) -> Result<String, CliError> {
    let arg = arg.ok_or_else(|| common::missing_arg(USAGE))?;
    let selection = db_menu::parse(ctx, Some(arg))?;
    let plan = selection.table_plan()?;
    let project = common::project(ctx)?;
    project
        .database_open_table_data(&plan.table)
        .map_err(|error| unavailable(&plan, &error))?;

    let mut text = String::new();
    let _ = writeln!(text, "-- view-table-data: {}{}", plan.label, plan.detail);
    let _ = writeln!(
        text,
        "-- opened the IDE's table data grid; this plugin read no rows and ran no SQL"
    );
    if plan.ignored > 0 {
        let _ = writeln!(
            text,
            "-- note: {} node(s) were also selected; one grid opens per click, so only the \
             first is used",
            plan.ignored
        );
    }
    Ok(text)
}

/// The command's failure for a grid the host would not open.
fn unavailable(plan: &db_menu::TablePlan, error: &Error) -> CliError {
    let err = CliError::new(UNAVAILABLE_KEY, format!("{}: {error}", plan.label));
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
    fn a_table_node_opens_the_ides_data_grid() {
        let host = host_with(&["project.read", "database.query"]);
        run(&host.invocation(), Some(TABLE_ARG)).unwrap();
        let opened = host.opened_db_tables();
        assert_eq!(opened.len(), 1, "{opened:?}");
        assert_eq!(opened[0].0, "/project");
        assert_eq!(opened[0].1.source_id, "pg:inventory");
        assert_eq!(opened[0].1.schema, "public");
        assert_eq!(opened[0].1.table, "users");
        let text = output(&host);
        assert!(text.contains("-- view-table-data: public.users"), "{text}");
        assert!(
            text.contains("read no rows and ran no SQL"),
            "the Output line says where the data went: {text}"
        );
        assert!(
            host.opened_db_consoles().is_empty(),
            "opening a grid must not also open a console"
        );
    }

    #[test]
    fn a_column_node_opens_the_grid_for_its_own_table() {
        let host = host_with(&["project.read", "database.query"]);
        run(
            &host.invocation(),
            Some(
                r#"{"columns":[{"sourceId":"pg:inventory","schema":"public","table":"users",
                    "column":"email","driver":"postgres"}]}"#,
            ),
        )
        .unwrap();
        assert_eq!(host.opened_db_tables()[0].1.table, "users");
    }

    /// The capability is the high-risk one, so the command must touch nothing
    /// else: no console call, no query execution (the latter is not even
    /// granted to it).
    #[test]
    fn the_command_only_opens_the_grid() {
        let source = include_str!("view_table_data.rs");
        let production = source
            .split("#[cfg(test)]")
            .next()
            .expect("the file has a production half");
        let code = crate::commands::db_menu::tests_support::code_lines(production);
        for forbidden in [
            "database_open_console",
            "database_execute_query",
            "execute_query",
        ] {
            assert!(
                !code.contains(forbidden),
                "`{forbidden}` must not appear in the production code of the data-grid command"
            );
        }
    }

    #[test]
    fn a_refused_grant_offers_the_permissions_page_and_opens_no_grid() {
        // No `database.query`.
        let host = host_with(&["project.read", "database.schema"]);
        common::reset_notices();
        let err = run(&host.invocation(), Some(TABLE_ARG)).unwrap_err();
        assert!(
            matches!(err, Error::Failed(ref text) if text.contains(UNAVAILABLE_KEY)),
            "{err:?}"
        );
        assert!(
            host.opened_db_tables().is_empty(),
            "a refused grant must not leave a half-opened grid"
        );
        let boxes = host.notifications_with_actions();
        assert_eq!(boxes.len(), 1, "{boxes:?}");
        assert_eq!(
            boxes[0].actions[0].command,
            common::OPEN_PERMISSIONS_COMMAND
        );
        assert!(
            boxes[0].notification.body.contains("database.query"),
            "the box names the grant to tick: {}",
            boxes[0].notification.body
        );
    }

    #[test]
    fn a_source_selection_is_refused_without_touching_the_host() {
        let host = host_with(&["project.read", "database.query"]);
        let err = run(
            &host.invocation(),
            Some(r#"{"sources":[{"sourceId":"pg","name":"pg"}]}"#),
        )
        .unwrap_err();
        assert!(
            matches!(err, Error::Failed(ref text) if text.contains(common::KEY_EMPTY_ARG)),
            "{err:?}"
        );
        assert!(host.opened_db_tables().is_empty());
    }

    #[test]
    fn a_missing_or_malformed_argument_keeps_the_shared_key() {
        let host = host_with(&["project.read", "database.query"]);
        let err = run(&host.invocation(), None).unwrap_err();
        assert!(
            matches!(err, Error::Failed(ref text) if text.contains(common::KEY_MISSING_ARG)),
            "{err:?}"
        );
        let err = run(&host.invocation(), Some("[]")).unwrap_err();
        assert!(
            matches!(err, Error::Failed(ref text) if text.contains(common::KEY_JSON_INVALID)),
            "{err:?}"
        );
    }
}
