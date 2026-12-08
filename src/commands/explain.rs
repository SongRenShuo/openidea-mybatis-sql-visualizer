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
//! 3. **what a plan would still need** — a connection, which this build has no
//!    setting for on purpose: credentials arrive per call through
//!    `sqlv_explain`'s `connection` argument and are never stored.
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

use openidea_plugin::{Error, Invocation};

use crate::commands::common::{self, CliError};
use crate::execute::explain::{KEY_EXPLAIN_UNAVAILABLE, degrade_detail, validate_live_sql};
use crate::i18n::t;

/// Matches `[[contributes.commands]] id` in `plugin.toml`.
pub const ID: &str = "explain";

/// What the command accepts as `arg` (also the text of a missing-argument
/// error).
pub const USAGE: &str = "<sql> | @<path> | <path> | (no argument: the editor selection)";

/// Dispatch entry.
pub fn run(ctx: &Invocation, arg: Option<&str>) -> Result<Option<String>, Error> {
    match explain(ctx, arg) {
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
    let (sql, source) = input(ctx, arg)?;
    if sql.trim().is_empty() {
        return Err(common::missing_arg(USAGE));
    }
    let dialect = common::configured_dialect();
    let mut text = String::new();
    let _ = writeln!(text, "-- explain");
    if let Some(source) = &source {
        let _ = writeln!(text, "source: {source}");
    }
    let _ = writeln!(
        text,
        "dialect: {}",
        if dialect.trim().is_empty() {
            "(unset)"
        } else {
            dialect.trim()
        }
    );

    // 1. The gate. A refusal costs no process and can never reach a database.
    if let Err(refusal) = validate_live_sql(&sql) {
        let _ = writeln!(text, "verdict: refused");
        key_line(&mut text, "reason", refusal.message_key);
        let _ = writeln!(text, "engine: not started (a refused statement never is)");
        return Ok(text);
    }
    let _ = writeln!(text, "verdict: read-only");

    // 2. Can the engine run at all? Resolving verifies the pinned digest and
    //    does not spawn, so a broken install is reported without a JVM.
    //
    //    Deliberately no spawn here: this command is a *report*, and starting a
    //    JVM from it trips the host's 5 s plugin watchdog on a machine whose
    //    `process:java` is slow to boot (measured on 2026-12-05: the plugin was
    //    killed with "timed out after 5s" as soon as the engine really started).
    //    The failures that need a JVM to see — a JDK older than the jar's
    //    bytecode — are reported by the paths that do spawn (the panel's
    //    EXPLAIN button and `sqlv_explain`), as
    //    `engine.java.unsupportedVersion` with both class-file versions.
    let java = crate::sidecar::resolve_java();
    let _ = writeln!(text, "java: {java}");
    match crate::sidecar::resolve_engine_path(crate::sidecar::pinned_version()) {
        Ok(resolved) => {
            let _ = writeln!(text, "engine: located (version {})", resolved.version);
        }
        Err(reason) => {
            let _ = writeln!(text, "engine: unavailable");
            key_line(&mut text, "degrade", KEY_EXPLAIN_UNAVAILABLE);
            key_line(&mut text, "engine-key", reason.message_key());
            let _ = writeln!(text, "detail: {}", degrade_detail(&reason));
        }
    }

    // 3. A plan needs a connection, and Settings deliberately holds none.
    let _ = writeln!(text, "connection: none configured in this build");
    let _ = writeln!(
        text,
        "next: pass connection to sqlv_explain (execute=true) to get the plan"
    );
    Ok(text)
}

/// The statement to explain and where it came from.
fn input(ctx: &Invocation, arg: Option<&str>) -> Result<(String, Option<String>), CliError> {
    if arg.map(str::trim).is_some_and(|arg| !arg.is_empty()) {
        return common::sql_arg(ctx, arg);
    }
    selection(ctx)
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
    use openidea_plugin::mock::MockHost;

    fn output(host: &MockHost) -> String {
        host.output()[common::CHANNEL].clone()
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
        assert!(
            text.contains("next: pass connection to sqlv_explain"),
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
