//! `explain`: show what the database would do with a statement (D-02).
//!
//! The third entry point of the engine path — next to the preview panel's
//! "执行计划" button and the `sqlv_explain` MCP tool — and the only one a user
//! reaches from Find Action. It reports, in this order:
//!
//! 1. **the read-only gate** ([`crate::execute::explain::validate_live_sql`]):
//!    one statement, starting with `SELECT` / `WITH` / `VALUES` / `TABLE`. A
//!    write, a DDL or a second statement is refused here, before a JVM exists;
//! 2. **whether the bundled engine can run at all**
//!    ([`crate::sidecar::resolve_engine_path`], which resolves and re-verifies
//!    the pinned jar without spawning it) plus the `java` the spawn would use
//!    ([`crate::sidecar::resolve_java`]) — so a wrong JDK is at least named.
//!    The JDK-too-old verdict itself needs a spawn and is reported by the paths
//!    that do spawn (the panel's EXPLAIN button, `sqlv_explain`) as
//!    `engine.java.unsupportedVersion`;
//! 3. **where the plan comes from** — a host already-connected data source:
//!    pass `sourceId` in the JSON argument, or let a single connected source be
//!    selected (and named in the report). The gated statement is wrapped per
//!    driver and executed by the host, never with `ANALYZE`. A caller-supplied
//!    `connection` stays the sidecar route of `sqlv_explain` and is not stored.
//!
//! Nothing here guesses. Without an engine the degrade names both keys
//! (`engine.explain.unavailable` and the lifecycle's own reason, e.g.
//! `engine.download.disabled`), never an empty plan.
//!
//! ## Argument matrix
//!
//! | argument | what is explained |
//! | --- | --- |
//! | `<sql>` | that statement |
//! | `@<path>` | the statement in that project file |
//! | `<path>` | the same, for a bare project path (the form the project view passes) |
//! | none / blank | the focused editor's selection (a whole Java file is not one statement, so an empty selection is a usage error) |

use std::fmt::Write as _;

use openidea_plugin::{ConnectedDataSource, Error, Invocation};
use serde::Deserialize;

use crate::commands::common::{self, CliError};
use crate::execute::explain::host_explain::{
    HostPlan, HostPlanError, SourceChoice, select_source, wrap_explain,
};
use crate::execute::explain::{KEY_EXPLAIN_UNAVAILABLE, degrade_detail, validate_live_sql};
use crate::i18n::t;

/// Matches `[[contributes.commands]] id` in `plugin.toml`.
pub const ID: &str = "explain";

/// What the command accepts as `arg` (also the text of a missing-argument
/// error). The JSON form is the one that carries a host `sourceId`; without it
/// a single connected source is selected and named in the report.
pub const USAGE: &str =
    "<sql> | @<path> | <path> | {\"sql\":…,\"sourceId\":…} | (no argument: the editor selection)";

/// The JSON argument form. `sourceId` is optional on purpose: zero/one/many
/// connected sources are resolved by [`select_source`].
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ExplainArg {
    #[serde(default)]
    sql: Option<String>,
    #[serde(default, alias = "source_id")]
    source_id: Option<String>,
}

// The host plan the last `explain` run on this thread produced (B-62).
//
// The preview panel's 计划 tab calls `run` and then reads this, so the tab
// draws the same tree the report rendered instead of running the query a
// second time. `None` whenever the host branch produced no plan (refusal,
// no connected source, host error).
thread_local! {
    static LAST_PLAN: std::cell::RefCell<Option<crate::execute::explain::ExplainPlan>> =
        const { std::cell::RefCell::new(None) };
}

/// Takes the plan the last `explain` run on this thread produced.
pub fn take_last_plan() -> Option<crate::execute::explain::ExplainPlan> {
    LAST_PLAN.with(|slot| slot.borrow_mut().take())
}

/// Dispatch entry.
pub fn run(ctx: &Invocation, arg: Option<&str>) -> Result<Option<String>, Error> {
    let result = explain(ctx, arg);
    // API 1.27: engine.program.notApproved is a file-level degraded state with
    // a one-click fix (engine-approve-program); any other outcome clears it.
    if let Some(path) = crate::editor_notice::path_of(ctx, arg) {
        if matches!(&result, Ok(text) if text.contains("engine-key: engine.program.notApproved")) {
            if let Ok(notice) = crate::editor_notice::engine_not_approved() {
                let _ =
                    crate::editor_notice::set(&path, crate::editor_notice::SCOPE_ENGINE, &notice);
            }
        } else {
            crate::editor_notice::clear(&path, crate::editor_notice::SCOPE_ENGINE);
        }
    }
    match result {
        Ok(text) => {
            // The verdict has no other surface: it is the Output tab, so bring
            // it forward (`emit_showing`, same as build-info / index-stats).
            common::emit_showing(&text)?;
            Ok(None)
        }
        Err(err) => common::fail(err),
    }
}

fn explain(ctx: &Invocation, arg: Option<&str>) -> Result<String, CliError> {
    LAST_PLAN.with(|slot| *slot.borrow_mut() = None);
    let (sql, source_label, explicit_source) = input(ctx, arg)?;
    if sql.trim().is_empty() {
        return Err(common::missing_arg(USAGE));
    }
    let configured = common::configured_dialect();
    let mut text = String::new();
    let _ = writeln!(text, "-- explain");
    if let Some(source) = &source_label {
        let _ = writeln!(text, "source: {source}");
    }

    // 1. The gate. A refusal costs no process and can never reach a database.
    if let Err(refusal) = validate_live_sql(&sql) {
        let _ = writeln!(text, "dialect: {}", shown_dialect(&configured));
        let _ = writeln!(text, "verdict: refused");
        key_line(&mut text, "reason", refusal.message_key);
        let _ = writeln!(text, "engine: not started (a refused statement never is)");
        return Ok(text);
    }

    // 2. Resolve the source and driver. An explicit sourceId is used as given;
    //    without one, a single connected source is selected and named.
    let (source, driver) =
        match resolve_source_and_driver(ctx, explicit_source.as_deref(), &configured) {
            Ok(pair) => pair,
            Err(error) => {
                let _ = writeln!(text, "dialect: {}", shown_dialect(&configured));
                let _ = writeln!(text, "verdict: read-only");
                host_unavailable(&mut text, &error);
                return Ok(text);
            }
        };
    let _ = writeln!(text, "dialect: {driver}");
    let _ = writeln!(text, "verdict: read-only");

    // 3. Gate again inside the wrapper (defensive), then wrap by driver.
    //    ANALYZE is never forwarded: read_only_query strips it first.
    let wrapped = match wrap_explain(&sql, &driver) {
        Ok(wrapped) => wrapped,
        Err(error) => {
            host_unavailable(&mut text, &error);
            return Ok(text);
        }
    };

    // 4. One host call with the row cap, and the real rows in this report.
    let project = match common::project(ctx) {
        Ok(project) => project,
        Err(_) => {
            host_unavailable(&mut text, &HostPlanError::NoProject);
            return Ok(text);
        }
    };
    match HostPlan::execute(&project, &source, &wrapped) {
        Ok(plan) => {
            // B-62: hand the normalised tree to the preview panel's plan tab.
            LAST_PLAN.with(|slot| *slot.borrow_mut() = Some(plan.plan()));
            plan.render(&mut text);
        }
        Err(error) => host_unavailable(&mut text, &error),
    }
    Ok(text)
}

fn shown_dialect(configured: &str) -> String {
    if configured.trim().is_empty() {
        "(unset)".to_string()
    } else {
        configured.trim().to_string()
    }
}

/// The connected sources of the invoking window's project.
fn connected_sources(ctx: &Invocation) -> Result<Vec<ConnectedDataSource>, HostPlanError> {
    let project = common::project(ctx).map_err(|_| HostPlanError::NoProject)?;
    project
        .connected_data_sources()
        .map_err(|error| HostPlanError::Host(format!("{error:?}")))
}

/// Explicit id wins. Without one the connected-source list decides; the
/// driver comes from the source when known, else from the configured dialect
/// (MySQL is the same default `sqlv_explain` uses).
fn resolve_source_and_driver(
    ctx: &Invocation,
    explicit: Option<&str>,
    configured: &str,
) -> Result<(SourceChoice, String), HostPlanError> {
    let fallback = || {
        let dialect = configured.trim();
        if dialect.is_empty() {
            "MySQL".to_string()
        } else {
            dialect.to_string()
        }
    };
    if let Some(id) = explicit {
        let driver = connected_sources(ctx)
            .ok()
            .and_then(|sources| sources.into_iter().find(|source| source.source_id == id))
            .map(|source| source.driver)
            .filter(|driver| !driver.trim().is_empty())
            .unwrap_or_else(fallback);
        return Ok((SourceChoice::Explicit(id.to_string()), driver));
    }
    let sources = connected_sources(ctx)?;
    let choice = select_source(None, &sources)?;
    let driver = choice.driver().map(str::to_string).unwrap_or_else(fallback);
    Ok((choice, driver))
}

/// The honest degrade when no host plan can be produced. It keeps the report
/// shape readers already know (the engine probe is still reported, never
/// spawned) while naming the actual reason instead of claiming "no setting".
fn host_unavailable(text: &mut String, error: &HostPlanError) {
    let _ = writeln!(text, "plan: unavailable");
    key_line(text, "reason", error.message_key());
    let _ = writeln!(text, "detail: {}", error.reason());
    // Explains why the old sidecar route still exists, without starting a JVM.
    let java = crate::sidecar::resolve_java();
    let _ = writeln!(text, "java: {java}");
    match crate::sidecar::resolve_engine_path(crate::sidecar::pinned_version()) {
        Ok(resolved) => {
            let _ = writeln!(text, "engine: located (version {})", resolved.version);
        }
        Err(reason) => {
            let _ = writeln!(text, "engine: unavailable");
            key_line(text, "degrade", KEY_EXPLAIN_UNAVAILABLE);
            key_line(text, "engine-key", reason.message_key());
            let _ = writeln!(text, "detail: {}", degrade_detail(&reason));
        }
    }
    let _ = writeln!(text, "connection: {}", error.reason());
    // D-23: the next step depends on *why* no plan could be produced. One
    // sentence for every case told a reader with an unsupported dialect to pass
    // a connection, which cannot help.
    let _ = writeln!(text, "next: {}", error.next_step());
}

/// The statement to explain, where it came from and an explicit sourceId.
/// Only inline JSON (`{…}`) is decoded as JSON; `@path` and bare paths stay
/// SQL-file arguments so every pre-existing form keeps its meaning.
fn input(
    ctx: &Invocation,
    arg: Option<&str>,
) -> Result<(String, Option<String>, Option<String>), CliError> {
    let Some(arg) = arg.map(str::trim).filter(|arg| !arg.is_empty()) else {
        let (sql, source) = selection(ctx)?;
        return Ok((sql, source, None));
    };
    if arg.starts_with('{') {
        let decoded: ExplainArg = common::json_arg(ctx, Some(arg))?;
        let sql = decoded
            .sql
            .filter(|sql| !sql.trim().is_empty())
            .ok_or_else(|| common::missing_arg(USAGE))?;
        return Ok((sql, None, decoded.source_id));
    }
    let (sql, source) = common::sql_arg(ctx, Some(arg))?;
    Ok((sql, source, None))
}

/// The focused editor's first non-empty selection, trimmed.
fn selection(ctx: &Invocation) -> Result<(String, Option<String>), CliError> {
    let Some(editor) = ctx.editor() else {
        return Err(common::missing_arg(USAGE));
    };
    let path = editor.path();
    let unreadable = |error: &Error| {
        CliError::new(
            common::KEY_FILE_UNREADABLE,
            format!("{path}: the editor text could not be read: {error}"),
        )
    };
    let document = editor.document().map_err(|error| unreadable(&error))?;
    let selections = editor.selections().map_err(|error| unreadable(&error))?;
    let selected = selections
        .iter()
        .filter_map(|range| document.text_in(*range))
        .find(|text| !text.trim().is_empty())
        .map(|text| text.trim().to_string());
    match selected {
        Some(text) => Ok((text, Some(path))),
        None => Err(common::missing_arg(USAGE)),
    }
}

/// `label: [key] localized text` — the key stays visible, as everywhere else.
fn key_line(text: &mut String, label: &str, key: &str) {
    let _ = writeln!(text, "{label}: [{key}] {}", t(key));
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::execute::explain::host_explain::wrap_explain;
    use openidea_plugin::mock::MockHost;
    use openidea_plugin::{ConnectedDataSource, DatabaseQueryColumn, DatabaseQueryResult};

    fn output(host: &MockHost) -> String {
        host.output()[common::CHANNEL].clone()
    }

    fn source(id: &str, driver: &str) -> ConnectedDataSource {
        ConnectedDataSource {
            source_id: id.into(),
            name: format!("DB {id}"),
            driver: driver.into(),
            database: None,
        }
    }

    fn tiny_plan() -> DatabaseQueryResult {
        DatabaseQueryResult {
            columns: vec![DatabaseQueryColumn {
                name: "id".into(),
                type_name: "bigint".into(),
            }],
            rows: vec![vec![Some("42".into())]],
            affected: None,
            has_more: false,
            elapsed_ms: 9,
        }
    }

    fn host_with(
        sources: Vec<ConnectedDataSource>,
        result: Option<DatabaseQueryResult>,
    ) -> MockHost {
        let host = MockHost::install();
        host.set_connected_data_sources("/project", sources.clone());
        if let Some(result) = result {
            for source in sources {
                if let Ok(wrapped) = wrap_explain("SELECT 1", &source.driver) {
                    host.set_database_query_result(
                        "/project",
                        &source.source_id,
                        &wrapped.sql,
                        result.clone(),
                    );
                }
            }
        }
        host
    }

    /// D-23: the unavailable branch names a next step that fits the reason. One
    /// sentence for every case told a reader with an unsupported dialect to pass
    /// a connection, which cannot help them.
    #[test]
    fn the_unavailable_report_names_the_next_step_for_its_own_reason() {
        // No connected data source.
        let host = host_with(Vec::new(), None);
        run(&host.invocation(), Some("SELECT 1")).unwrap();
        let text = output(&host);
        assert!(text.contains("plan: unavailable"), "{text}");
        assert!(
            text.contains("next:") && text.contains("Database tool window"),
            "the next step must say where to connect a source: {text}"
        );

        // A dialect the host cannot explain: a connection would not help.
        let host = host_with(vec![source("ora", "oracle")], None);
        run(&host.invocation(), Some("SELECT 1")).unwrap();
        let text = output(&host);
        assert!(text.contains("plan: unavailable"), "{text}");
        assert!(
            text.contains("next:") && text.contains("Query Console"),
            "the next step must name the fallback that works: {text}"
        );
        assert!(
            !text.contains("next: pass connection"),
            "the one-size sentence must be gone: {text}"
        );
    }

    #[test]
    fn a_single_connected_source_renders_the_real_plan_rows() {
        let host = host_with(vec![source("mysql-1", "mysql")], Some(tiny_plan()));
        run(&host.invocation(), Some("SELECT 1")).unwrap();
        let text = output(&host);
        assert!(text.contains("verdict: executed"), "{text}");
        assert!(text.contains("source-id: mysql-1"), "{text}");
        assert!(text.contains("已选用 DB mysql-1"), "{text}");
        assert!(text.contains("rows: 1"), "{text}");
        assert!(text.contains("truncated: false"), "{text}");
        assert!(text.contains("id\n---\n42"), "{text}");
        assert!(!text.contains("connection: none configured"), "{text}");
        assert!(!text.contains("next: pass connection"), "{text}");
    }

    #[test]
    fn an_explicit_json_source_id_is_used_as_given() {
        let host = host_with(vec![source("explicit", "mysql")], Some(tiny_plan()));
        run(
            &host.invocation(),
            Some(r#"{"sql":"SELECT 1","sourceId":"explicit"}"#),
        )
        .unwrap();
        let text = output(&host);
        assert!(text.contains("verdict: executed"), "{text}");
        assert!(text.contains("source-id: explicit"), "{text}");
        assert!(
            !text.contains("已选用"),
            "an explicit id is not a silent choice: {text}"
        );
    }

    #[test]
    fn several_sources_without_an_id_are_refused_with_the_available_list() {
        let host = host_with(vec![source("a", "mysql"), source("b", "postgresql")], None);
        run(&host.invocation(), Some("SELECT 1")).unwrap();
        let text = output(&host);
        assert!(text.contains("plan: unavailable"), "{text}");
        assert!(text.contains("请指定 sourceId"), "{text}");
        assert!(
            text.contains("a (DB a)") && text.contains("b (DB b)"),
            "{text}"
        );
        assert!(!text.contains("verdict: executed"), "{text}");
    }

    #[test]
    fn a_write_with_an_explicit_source_id_is_refused_before_any_host_call() {
        let host = host_with(vec![source("mysql-1", "mysql")], None);
        run(
            &host.invocation(),
            Some(r#"{"sql":"DELETE FROM users","sourceId":"mysql-1"}"#),
        )
        .unwrap();
        let text = output(&host);
        assert!(text.contains("verdict: refused"), "{text}");
        assert!(text.contains("[explain.reject.writeStatement]"), "{text}");
        assert!(
            !text.contains("source-id:"),
            "no host call followed: {text}"
        );
    }

    #[test]
    fn has_more_is_reported_as_truncated_without_a_second_query() {
        let mut result = tiny_plan();
        result.has_more = true;
        let host = host_with(vec![source("mysql-1", "mysql")], Some(result));
        run(&host.invocation(), Some("SELECT 1")).unwrap();
        let text = output(&host);
        assert!(text.contains("truncated: true"), "{text}");
        assert!(text.contains("rows: 1"), "{text}");
    }

    #[test]
    fn a_json_argument_without_sql_is_a_usage_error() {
        let host = MockHost::install();
        let error =
            run(&host.invocation(), Some(r#"{"sourceId":"x"}"#)).expect_err("a usage error");
        assert!(
            matches!(error, Error::Failed(ref text) if text.contains(common::KEY_MISSING_ARG)),
            "{error:?}"
        );
    }

    #[test]
    fn the_execution_api_is_wired_to_the_host_explain_path() {
        let implementation = include_str!("../execute/host_explain.rs");
        assert!(
            implementation.contains("database_execute_query"),
            "the host path really calls the execution API"
        );
        assert!(
            implementation.contains("Some(MAX_EXPLAIN_ROWS)"),
            "the call asks for the bounded row cap"
        );
    }

    #[test]
    fn a_read_only_statement_passes_the_gate_and_reports_the_engine_state() {
        let host = MockHost::install();
        run(&host.invocation(), Some("SELECT id FROM user WHERE id = 1")).unwrap();
        let text = output(&host);
        assert!(text.starts_with("-- explain"), "{text}");
        assert!(text.contains("verdict: read-only"), "{text}");
        // A bare mock has no engine jar, so the honest answer is a degrade with
        // both keys — never an empty plan.
        assert!(text.contains("engine: unavailable"), "{text}");
        assert!(
            text.contains("[engine.explain.unavailable]"),
            "the generic key is named: {text}"
        );
        assert!(
            text.contains("[engine.download.disabled]"),
            "the lifecycle's own reason rides along: {text}"
        );
        // D-23: the next step names what to do about *this* reason (no
        // connected data source), not one sentence for every case.
        assert!(
            text.contains("next:") && text.contains("Database tool window"),
            "{text}"
        );
    }

    #[test]
    fn a_write_is_refused_before_any_process_is_started() {
        let host = MockHost::install();
        run(&host.invocation(), Some("DELETE FROM user WHERE id = 1")).unwrap();
        let text = output(&host);
        assert!(text.contains("verdict: refused"), "{text}");
        assert!(text.contains("[explain.reject.writeStatement]"), "{text}");
        assert!(text.contains("engine: not started"), "{text}");
    }

    #[test]
    fn two_statements_are_refused_with_the_multi_statement_key() {
        let host = MockHost::install();
        run(&host.invocation(), Some("SELECT 1; DELETE FROM user")).unwrap();
        let text = output(&host);
        assert!(text.contains("verdict: refused"), "{text}");
        assert!(text.contains("[explain.reject.multiStatement]"), "{text}");
    }

    #[test]
    fn at_path_reads_the_statement_from_the_project() {
        let host = MockHost::install();
        host.add_file("/project/q.sql", "SELECT id FROM user WHERE id = 9");
        run(&host.invocation(), Some("@/project/q.sql")).unwrap();
        let text = output(&host);
        assert!(text.contains("source: /project/q.sql"), "{text}");
        assert!(text.contains("verdict: read-only"), "{text}");
    }

    #[test]
    fn without_an_argument_the_editor_selection_is_explained() {
        let host = MockHost::install();
        // The command explains what the editor selected, verbatim: it does not
        // dig a SQL literal out of surrounding Java, so the fixture selects the
        // statement itself (same convention as `preview-sql`'s selection test).
        host.open_editor(
            "/project/notes.txt",
            "text",
            "hello\nSELECT 1\nworld",
            &[(1, 0, 1, 8)],
        );
        run(&host.invocation(), None).unwrap();
        let text = output(&host);
        assert!(text.contains("source: /project/notes.txt"), "{text}");
        assert!(text.contains("verdict: read-only"), "{text}");
    }

    #[test]
    fn a_blank_argument_falls_back_to_the_selection() {
        let host = MockHost::install();
        host.open_editor("/project/q.sql", "sql", "SELECT 2", &[(0, 0, 0, 8)]);
        run(&host.invocation(), Some("   ")).unwrap();
        let text = output(&host);
        assert!(text.contains("source: /project/q.sql"), "{text}");
        assert!(text.contains("verdict: read-only"), "{text}");
    }

    #[test]
    fn no_argument_and_no_selection_is_a_usage_error() {
        let host = MockHost::install();
        host.open_editor("/project/Notes.java", "java", "class A {}", &[(0, 0, 0, 0)]);
        let error = run(&host.invocation(), None).expect_err("a usage error");
        assert!(
            matches!(error, Error::Failed(ref text) if text.contains(common::KEY_MISSING_ARG)),
            "{error:?}"
        );
    }

    #[test]
    fn a_write_from_the_editor_selection_is_refused_too() {
        let host = MockHost::install();
        host.open_editor("/project/q.sql", "sql", "DROP TABLE user", &[(0, 0, 0, 15)]);
        run(&host.invocation(), None).unwrap();
        let text = output(&host);
        assert!(text.contains("verdict: refused"), "{text}");
        assert!(text.contains("[explain.reject.writeStatement]"), "{text}");
    }
}
