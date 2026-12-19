//! `open-preview-in-console`: type the preview's statement into the IDE's Query
//! Console (D-23b).
//!
//! The preview panel already renders a statement the user is about to run; the
//! next thing they want is to try it, and the console is where they can edit it
//! first. This is the same discipline as [`crate::commands::open_query_console`]:
//! **the statement is typed into the console and never run**, so the command
//! must not name the execution API at all (its own test enforces that).
//!
//! The argument is the SQL plus, optionally, the data source:
//!
//! ```text
//! {"sql":"SELECT * FROM users WHERE id = 1","sourceId":"pg:inventory"}
//! ```
//!
//! Without a `sourceId` a single connected source is used and named in the
//! Output; several are refused with the list, exactly as the host EXPLAIN
//! path does — guessing a connection is how a statement lands on the wrong
//! database.

use std::fmt::Write as _;

use openidea_plugin::{Error, Invocation};
use serde::Deserialize;

use crate::commands::common::{self, CliError};
use crate::execute::explain::host_explain::select_source;

/// Matches `[[contributes.commands]] id` in `plugin.toml`.
pub const ID: &str = "open-preview-in-console";

/// The argument shape, for a missing-argument refusal.
pub const USAGE: &str = r#"{"sql":"SELECT * FROM users","sourceId":"pg:inventory"}"#;

/// The same key `open-query-console` uses: the host would not open a console.
pub const UNAVAILABLE_KEY: &str = "db.schema.console-unavailable";

#[derive(Debug, Deserialize)]
struct PreviewArg {
    sql: String,
    #[serde(default, rename = "sourceId", alias = "source_id")]
    source_id: Option<String>,
}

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

/// The preview panel's entry (D-23b): same path as the command, but the caller
/// keeps the report text and decides what status line to show.
pub fn open_with(ctx: &Invocation, sql: &str, source_id: Option<&str>) -> Result<String, CliError> {
    open_sql(ctx, sql, source_id)
}

fn open(ctx: &Invocation, arg: Option<&str>) -> Result<String, CliError> {
    let arg = arg.ok_or_else(|| common::missing_arg(USAGE))?;
    let preview: PreviewArg = common::json_arg(ctx, Some(arg))?;
    open_sql(ctx, &preview.sql, preview.source_id.as_deref())
}

fn open_sql(ctx: &Invocation, sql: &str, source_id: Option<&str>) -> Result<String, CliError> {
    let sql = sql.trim();
    if sql.is_empty() {
        return Err(CliError::new(
            common::KEY_EMPTY_ARG,
            "sql is empty; pass the statement the preview shows",
        ));
    }
    let project = common::project(ctx)?;
    let sources = project
        .connected_data_sources()
        .map_err(|error| CliError::new(UNAVAILABLE_KEY, format!("{error:?}")))?;
    // The same rule the host EXPLAIN path uses: an explicit id wins, one
    // connected source is selected and named, several are refused with the list.
    let choice = select_source(source_id, &sources)
        .map_err(|error| CliError::new(error.message_key(), error.reason()))?;
    let source_id = choice.source_id().to_string();
    project
        .database_open_console(&source_id, Some(sql), None)
        .map_err(|error| unavailable(&source_id, &error))?;

    let mut text = String::new();
    let _ = writeln!(text, "-- open-preview-in-console: {source_id}");
    if let Some(note) = choice.auto_note() {
        let _ = writeln!(text, "-- selected: {note}");
    }
    let _ = writeln!(
        text,
        "-- typed into the Query Console, NOT run — press Run there when you are ready:"
    );
    let _ = writeln!(text, "{sql}");
    Ok(text)
}

fn unavailable(source_id: &str, error: &Error) -> CliError {
    let err = CliError::new(UNAVAILABLE_KEY, format!("{source_id}: {error}"));
    match error {
        Error::Denied(capability) => err.denied(capability.clone()),
        _ => err,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use openidea_plugin::{ConnectedDataSource, mock::MockHost};

    fn source(id: &str, driver: &str) -> ConnectedDataSource {
        ConnectedDataSource {
            source_id: id.into(),
            name: format!("DB {id}"),
            driver: driver.into(),
            database: None,
        }
    }

    fn host_with(sources: Vec<ConnectedDataSource>) -> MockHost {
        let host = MockHost::install().with_capabilities(&["project.read", "database.schema"]);
        host.set_project_root(Some("/project"));
        host.set_connected_data_sources("/project", sources);
        host
    }

    fn output(host: &MockHost) -> String {
        host.output()[common::CHANNEL].clone()
    }

    #[test]
    fn the_preview_statement_is_typed_into_the_single_connected_source() {
        let host = host_with(vec![source("pg:inventory", "postgresql")]);
        run(
            &host.invocation(),
            Some(r#"{"sql":"SELECT * FROM users WHERE id = 1"}"#),
        )
        .unwrap();
        assert_eq!(
            host.opened_db_consoles(),
            [(
                "/project".to_string(),
                "pg:inventory".to_string(),
                Some("SELECT * FROM users WHERE id = 1".to_string()),
                None
            )]
        );
        let text = output(&host);
        assert!(text.contains("NOT run"), "{text}");
        assert!(text.contains("已选用 DB pg:inventory"), "{text}");
    }

    #[test]
    fn an_explicit_source_id_is_used_as_given() {
        let host = host_with(vec![source("a", "mysql"), source("b", "postgresql")]);
        run(
            &host.invocation(),
            Some(r#"{"sql":"SELECT 1","sourceId":"b"}"#),
        )
        .unwrap();
        assert_eq!(host.opened_db_consoles()[0].1, "b");
    }

    /// Several connected sources and no `sourceId`: refused with the list rather
    /// than guessing a connection.
    #[test]
    fn several_sources_without_a_source_id_are_refused() {
        let host = host_with(vec![source("a", "mysql"), source("b", "postgresql")]);
        let err = run(&host.invocation(), Some(r#"{"sql":"SELECT 1"}"#)).unwrap_err();
        let text = format!("{err:?}");
        assert!(text.contains("a (DB a)"), "{text}");
        assert!(
            host.opened_db_consoles().is_empty(),
            "a refused selection must not open a console"
        );
    }

    #[test]
    fn an_empty_statement_and_a_missing_argument_are_readable_refusals() {
        let host = host_with(vec![source("a", "mysql")]);
        let err = run(&host.invocation(), Some(r#"{"sql":"   "}"#)).unwrap_err();
        assert!(
            format!("{err:?}").contains(common::KEY_EMPTY_ARG),
            "{err:?}"
        );
        let err = run(&host.invocation(), None).unwrap_err();
        assert!(
            format!("{err:?}").contains(common::KEY_MISSING_ARG),
            "{err:?}"
        );
    }

    /// The hard requirement, the same one `open-query-console` carries: this
    /// command fills the console in and must never reach the execution API.
    #[test]
    fn the_command_never_names_the_execution_api() {
        let source = include_str!("open_preview_in_console.rs");
        let production = source
            .split("#[cfg(test)]")
            .next()
            .expect("the file has a production half");
        let code = crate::commands::db_menu::tests_support::code_lines(production);
        for forbidden in ["execute_query", "database_execute_query", "database.query"] {
            assert!(
                !code.contains(forbidden),
                "`{forbidden}` must not appear in the production code of a \
                 fill-in-only command"
            );
        }
    }
}
