//! `capture-open-log`: read an exported console log into the SQL Logs panel.
//!
//! This is the no-agent path (T4-5): the platform cannot read a run console, so
//! the user exports it and points this command at the file. The whole text goes
//! through [`crate::core::log::parse`] once for the summary and through
//! [`views::log_panel::set_log_text`] so the panel owns the rows, filtering and
//! pagination (the panel re-parses lazily, exactly as it does for live frames).
//!
//! The command does not fail when the file has no SQL: it says so with a key.

use std::fmt::Write as _;

use openidea_plugin::{Error, Invocation, host};

use crate::capture::bridge;
use crate::commands::common::{self, CliError};
use crate::core::log::parse;
use crate::views::log_panel;

/// Matches `[[contributes.commands]] id` in `plugin.toml`.
pub const ID: &str = "capture-open-log";

/// What the command accepts as `arg`.
pub const USAGE: &str = "<log path> | @<log path>";

/// Dispatch entry.
///
/// No early return for a missing argument: the project-tree selection is the
/// second source (see [`common::arg_or_selected`]), so "no argument" only means
/// "look at what the user selected" until both are empty.
pub fn run(ctx: &Invocation, arg: Option<&str>) -> Result<Option<String>, Error> {
    match open_log(ctx, arg) {
        Ok(text) => {
            common::emit(&text)?;
            Ok(None)
        }
        Err(err) => common::fail(err),
    }
}

fn open_log(ctx: &Invocation, arg: Option<&str>) -> Result<String, CliError> {
    let arg = common::arg_or_selected(ctx, arg, USAGE)?;
    let path = arg.strip_prefix('@').unwrap_or(&arg).trim();
    if path.is_empty() {
        return Err(CliError::new(common::KEY_EMPTY_ARG, "no log file path"));
    }
    let text = common::read_file(ctx, path)?;
    // One derivation for the pass and for the mismatch probe below, so the
    // prefix the notice names is the prefix that was really applied.
    let options = bridge::parse_options();
    let analysis = parse(&text, &options);

    log_panel::set_log_text(&text);
    // A loaded log becomes a history file (the reference's auto-saver); the
    // file stem names it so the history list is readable.
    let stem = path.rsplit(['/', '\\']).next().unwrap_or(path);
    let stem = stem.strip_suffix(".log").unwrap_or(stem);
    log_panel::history_capture(ctx, stem);
    host::reveal_view(log_panel::VIEW_ID)
        .map_err(|error| CliError::new(bridge::KEY_VIEW_UNAVAILABLE, error.to_string()))?;
    // The body is a packaged page: the host never re-renders it, so push the new
    // state explicitly (a freshly loaded page asks for it again with `ready`).
    // Best-effort: a push the host refuses means the page is gone, not that the
    // log failed to load — the rows are already in the store, and the `ready`
    // handshake re-asks for them.
    common::push_view_best_effort(log_panel::VIEW_ID, log_panel::push_state());
    // The panel chrome (status line) is host-drawn; ask for one refresh.
    host::refresh_view(log_panel::VIEW_ID);

    let page = bridge::panel_page_size();
    let mut out = String::new();
    let _ = writeln!(
        out,
        "-- capture-open-log: {path} (lines: {}, entries: {}, unparsed: {})",
        text.lines().count(),
        analysis.entries.len(),
        analysis.unparsed_lines.len()
    );
    if analysis.entries.is_empty() {
        // D1 (12-05): `entries: 0` used to be the whole story even when the file
        // was full of MyBatis rows the configured `log.prefix` could not match.
        // The probe runs only here, and the panel's empty state shows the same
        // sentence (one wording, two channels).
        if let Some(notice) = crate::notice::prefix_notice(&text, &options) {
            let _ = writeln!(out, "-- {notice}");
        }
        let _ = writeln!(
            out,
            "-- no SQL entries found [{}]",
            bridge::KEY_OPEN_LOG_NO_ENTRIES
        );
    } else if analysis.entries.len() > page {
        let _ = writeln!(
            out,
            "-- {} entries; the panel buffer is capped at `logs.pageSize` ({page}) [{}]",
            analysis.entries.len(),
            bridge::KEY_OPEN_LOG_LIMITED
        );
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use openidea_plugin::mock::MockHost;

    const LOG: &str = "\
Preparing: SELECT id, name FROM user WHERE id = ?
Parameters: 1(Long)
Preparing: DELETE FROM user WHERE id = ?
Parameters: 2(Long)
";

    /// The panel's row store is process-wide: `views::log_panel` tests hold the
    /// same lock, so this test never sees their rows and they never see ours.
    /// Resetting matters as much as locking — without it the count asserted
    /// below depends on which test happened to hold the lock last, which is how
    /// this case went red in CI while passing locally.
    fn host_with_store_lock() -> (MockHost, crate::views::StateLockGuard) {
        let guard = crate::views::test_state_lock();
        crate::views::log_panel::reset_for_tests();
        (MockHost::install(), guard)
    }

    #[test]
    fn commands_capture_open_log_parses_a_file_and_reveals_the_panel() {
        let (host, _guard) = host_with_store_lock();
        host.add_file("/project/app.log", LOG);
        run(&host.invocation(), Some("/project/app.log")).unwrap();
        let text = &host.output()[common::CHANNEL];
        assert!(
            text.contains("-- capture-open-log: /project/app.log"),
            "{text}"
        );
        assert!(text.contains("entries: 2"), "{text}");
        assert!(text.contains("unparsed: 0"), "{text}");
        assert!(!text.contains(bridge::KEY_OPEN_LOG_LIMITED), "{text}");
        assert_eq!(host.revealed_views(), [log_panel::VIEW_ID.to_string()]);
        assert!(
            host.refreshed_views()
                .iter()
                .any(|view| view == log_panel::VIEW_ID),
            "an already-open panel must be refreshed, not only revealed"
        );
        // The page only renders what it is sent: the new rows must be pushed.
        let pushed = host.view_messages();
        assert_eq!(pushed.len(), 1, "{pushed:?}");
        assert_eq!(pushed[0].0, log_panel::VIEW_ID);
        let state: serde_json::Value = serde_json::from_str(&pushed[0].1).expect("valid JSON");
        assert_eq!(state["op"], "state");
        assert_eq!(state["rows"].as_array().map(Vec::len), Some(2));
    }

    /// P22: the live failure was `cmd.arg.missing` on a file the user had just
    /// left-clicked and then right-clicked, so the selection has to load the
    /// same file the argument form loads.
    #[test]
    fn commands_capture_open_log_uses_the_project_tree_selection() {
        let (host, _guard) = host_with_store_lock();
        host.add_file("/project/app.log", LOG);
        host.select_paths(&["/project/app.log"]);
        run(&host.invocation(), None).unwrap();
        let text = &host.output()[common::CHANNEL];
        assert!(
            text.contains("-- capture-open-log: /project/app.log"),
            "{text}"
        );
        assert!(text.contains("entries: 2"), "{text}");
        assert_eq!(
            host.revealed_views(),
            [log_panel::VIEW_ID.to_string()],
            "the panel still comes forward"
        );
    }

    #[test]
    fn commands_capture_open_log_still_needs_a_value_without_a_selection() {
        let (host, _guard) = host_with_store_lock();
        let err = run(&host.invocation(), None).unwrap_err();
        assert!(
            matches!(err, Error::Failed(ref text) if text.contains(common::KEY_NO_ARG_SELECTION)),
            "{err:?}"
        );
        assert!(
            host.output()[common::CHANNEL].contains(common::KEY_NO_ARG_SELECTION),
            "Output explains that both sources were empty"
        );
    }

    #[test]
    fn commands_capture_open_log_accepts_the_at_form() {
        let (host, _guard) = host_with_store_lock();
        host.add_file("/project/app.log", LOG);
        run(&host.invocation(), Some("@/project/app.log")).unwrap();
        assert!(host.output()[common::CHANNEL].contains("entries: 2"));
    }

    #[test]
    fn commands_capture_open_log_says_when_only_the_first_page_is_shown() {
        let (host, _guard) = host_with_store_lock();
        host.set_setting(bridge::PAGE_SIZE_SETTING, "1");
        host.add_file("/project/app.log", LOG);
        run(&host.invocation(), Some("/project/app.log")).unwrap();
        let text = &host.output()[common::CHANNEL];
        assert!(text.contains(bridge::KEY_OPEN_LOG_LIMITED), "{text}");
        assert!(text.contains("2 entries"), "{text}");
        assert!(text.contains("`logs.pageSize` (1)"), "{text}");
    }

    /// The 2026-12-05 fixture shape: standard logback MyBatis rows, matched by
    /// `==>  Preparing:` rather than a line head.
    const LOGBACK: &str = "\
2026-12-05 10:00:00.100 DEBUG 4242 --- [nio-8080-exec-1] c.s.m.m.UserMapper.selectById : ==>  Preparing: SELECT id, username FROM user WHERE id = ?
2026-12-05 10:00:00.105 DEBUG 4242 --- [nio-8080-exec-1] c.s.m.m.UserMapper.selectById : ==> Parameters: 1(Integer)
2026-12-05 10:00:00.110 DEBUG 4242 --- [nio-8080-exec-1] c.s.m.m.UserMapper.selectById : <==      Total: 1
";

    #[test]
    fn commands_capture_open_log_explains_an_unmatched_prefix() {
        // Guard (defect 1, command half): `entries: 0` used to be the whole
        // story. The Output now names the prefix in force and where to fix it.
        let (host, _guard) = host_with_store_lock();
        host.set_locale("zh-CN");
        host.set_setting("log.prefix", "\"Preparing2:\"");
        host.add_file("/project/app.log", LOGBACK);
        run(&host.invocation(), Some("/project/app.log")).unwrap();
        let text = &host.output()[common::CHANNEL];
        assert!(text.contains("entries: 0"), "{text}");
        assert!(text.contains("识别到 3 行疑似 MyBatis 日志"), "{text}");
        assert!(text.contains("`Preparing2:`"), "{text}");
        assert!(text.contains(bridge::KEY_OPEN_LOG_NO_ENTRIES), "{text}");
    }

    #[test]
    fn commands_capture_open_log_says_nothing_extra_when_the_prefix_matches() {
        let (host, _guard) = host_with_store_lock();
        host.set_locale("zh-CN");
        host.add_file("/project/app.log", LOGBACK);
        run(&host.invocation(), Some("/project/app.log")).unwrap();
        let text = &host.output()[common::CHANNEL];
        assert!(text.contains("entries: 1"), "{text}");
        assert!(!text.contains("疑似 MyBatis 日志"), "{text}");
    }

    #[test]
    fn commands_capture_open_log_reports_a_file_without_sql() {
        let (host, _guard) = host_with_store_lock();
        host.add_file("/project/business.log", "nothing to see here\n");
        run(&host.invocation(), Some("/project/business.log")).unwrap();
        assert!(
            host.output()[common::CHANNEL].contains(bridge::KEY_OPEN_LOG_NO_ENTRIES),
            "{}",
            &host.output()[common::CHANNEL]
        );
    }

    #[test]
    fn commands_capture_open_log_reports_a_missing_file() {
        let (host, _guard) = host_with_store_lock();
        let err = run(&host.invocation(), Some("/project/nope.log")).unwrap_err();
        assert!(
            matches!(err, Error::Failed(ref text) if text.contains(common::KEY_FILE_UNREADABLE)),
            "{err:?}"
        );
        assert!(
            host.output()[common::CHANNEL].contains(common::KEY_FILE_UNREADABLE),
            "the Output tab explains the failure"
        );
    }
}
