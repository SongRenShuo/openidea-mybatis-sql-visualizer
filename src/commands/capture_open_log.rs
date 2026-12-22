//! `capture-open-log`: read an exported console log into the SQL Logs panel.
//!
//! This is the no-agent path (T4-5): the platform cannot read a run console, so
//! the user exports it and points this command at the file. The whole text goes
//! through [`crate::core::log::parse`] once for the summary and through
//! [`views::log_panel::set_log_text`] so the panel owns the rows, filtering and
//! pagination (the panel re-parses lazily, exactly as it does for live frames).
//!
//! The command does not fail when the file has no SQL: it says so with a key.
//!
//! What it **does** refuse is a source file: opening `UserServiceImpl.java` by
//! mistake used to load the Java text as a log, "parse" nineteen statements out
//! of its Javadoc blocks and save them into "SQL history" (lane
//! history-sql-source). A source file is refused before anything is read into
//! the buffer, so the panel keeps its rows and no snapshot is written.
//!
//! **Follow mode (W2-14).** The first call in a window reads the whole file, as
//! it always did. A later read on the *same* path while the panel still holds
//! what this command left there appends only what appeared since:
//! [`crate::capture::file_tail::TailState`] keeps the byte offset of the last
//! complete line, so a grown file hands the
//! panel the new lines instead of re-reading (and re-parsing) the whole log. A
//! file that shrank (rotation) says `reset` and the whole text is loaded again.
//!
//! The later read is driven by the host's `schedule` beat
//! ([`crate::capture::follow`]), not by calling the command again: opening a log
//! arms a timer that re-reads the file on a fixed cadence, appends the new lines
//! and pushes the panel. The page only consumes pushes and starts no timer of its
//! own. The host's `read_file` has no incremental form, so the read itself is
//! still the whole file — what follow mode saves is the panel replace plus the
//! panel's re-parse of everything already there, not the I/O.

use std::fmt::Write as _;

use openidea_plugin::{Error, Invocation, host};

use crate::capture::bridge;
use crate::capture::follow::{self, Step};
use crate::commands::common::{self, CliError};
use crate::core::log::{parse, source_file};
use crate::views::log_panel;

/// Matches `[[contributes.commands]] id` in `plugin.toml`.
pub const ID: &str = "capture-open-log";

/// What the command accepts as `arg`.
pub const USAGE: &str = "<log path> | @<log path>";

/// The refusal of a source file (its sentence lives in the key's translation,
/// hence [`common::fail_localized`]).
pub const KEY_SOURCE_FILE: &str = "cmd.open_log.source_file";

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
        // The refusal says everything in the user's language, so the box carries
        // that sentence alone; the path and what was detected stay in Output.
        // No permission is involved, so it is not `fail_localized`'s
        // permission-shaped box.
        Err(err) if err.key == KEY_SOURCE_FILE => common::fail_translated(err),
        Err(err) => common::fail(err),
    }
}

/// Why this file is not a log, or `None` when it may be read as one.
///
/// Both answers (the name and the text) come from [`source_file`], the one
/// judgement shared by everything that accepts a text as a log — `render-log`
/// and `open-workbench` call the same function, so the four commands cannot
/// drift apart on what "this is source, not data" means.
fn not_a_log(path: &str, text: &str) -> Option<String> {
    source_file::source_tell(path, text)
}

fn open_log(ctx: &Invocation, arg: Option<&str>) -> Result<String, CliError> {
    let arg = common::arg_or_selected(ctx, arg, USAGE)?;
    let path = arg.strip_prefix('@').unwrap_or(&arg).trim();
    if path.is_empty() {
        return Err(CliError::new(common::KEY_EMPTY_ARG, "no log file path"));
    }
    // The whole chain runs inside a task — including `read_file`, so a >32 MiB
    // read is metered by the task's 60 s budget rather than the bare call's 5 s.
    // Outside one, the host meters this command's single call against 5e9 fuel
    // and a 1.5 MiB log already spends it (`crashed … exceeded its CPU budget`,
    // P33). Inside a task the host does not meter that way — measured 2026-12-08
    // on the same machine: 2, 12, 30 and 50 MiB logs all opened with no crash,
    // and the 50 MiB one peaked at 144 MiB of heap (under the 160 MiB budget)
    // with the panel cut at 8 MiB. So the size ceiling is memory again, not CPU,
    // and the 1 MiB gate that stood in for the task is gone.
    //
    // Early exits below (`read_file` error, `not_a_log`) are safe: `Task` is a
    // WIT resource whose drop ends it (`wit/events.wit` "dropping it ends it" →
    // host `task_end`), and the host also ends every open task when the call
    // returns (runtime.rs "Tasks don't outlive the call that began them").
    let task = host::begin_task(&crate::i18n::t("capture.open_log.task"), false);
    let text = common::read_file(ctx, path)?;
    if let Some(reason) = not_a_log(path, &text) {
        return Err(CliError::new(KEY_SOURCE_FILE, reason));
    }

    let options = bridge::parse_options();
    // Follow mode (W2-14): the same window calling the command again on the same
    // path while the panel still holds what this command left there only hands
    // the panel the lines that appeared since (`file_tail::TailState`). The beat
    // that re-reads the file on its own lives in `capture::follow`.
    let key = bridge::WaitKey::of_ctx(ctx);
    let step = follow::advance(&key, path, &text);
    let (summary_text, followed) = match &step {
        Step::Whole | Step::Unchanged => (text.as_str(), None),
        Step::Append(chunk) => (chunk.appended.as_str(), Some(chunk)),
    };
    let analysis = parse(summary_text, &options);
    task.report(1, Some(3), None);

    // The imported log belongs to the window's project (lane
    // multiwindow-isolation): a file opened in window B must land in B's panel,
    // and a push that happens to be built for another window must not move it.
    match &step {
        Step::Whole => {
            log_panel::set_log_text_in(&key, &text);
            follow::remember(&key, path, &text);
        }
        // Nothing new: the panel keeps its rows and no snapshot is rewritten.
        Step::Unchanged => {}
        Step::Append(chunk) => follow::append(&key, chunk),
    }
    // Arm the host beat that catches the file up while it grows (W2-14): the page
    // consumes pushes and starts no timer of its own. Re-arming on every call
    // also revives a beat that died with its window (a webview reload).
    follow::arm(&key);
    task.report(2, Some(3), None);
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
        summary_text.lines().count(),
        analysis.entries.len(),
        analysis.unparsed_lines.len()
    );
    if let Some(chunk) = followed {
        let _ = writeln!(
            out,
            "-- followed: +{} lines (offset {})",
            chunk.lines_emitted, chunk.next_offset
        );
    }
    if matches!(step, Step::Unchanged) {
        let _ = writeln!(out, "-- followed: no new lines");
    }
    if analysis.entries.is_empty() {
        // D1 (12-05): `entries: 0` used to be the whole story even when the file
        // was full of MyBatis rows the configured `log.prefix` could not match.
        // The probe runs only here, and the panel's empty state shows the same
        // sentence (one wording, two channels).
        if let Some(notice) = crate::notice::prefix_notice(summary_text, &options) {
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
        // Install **before** the reset: the panel store is keyed by the window's
        // project (`WaitKey::here`), which is a host call, so a reset that runs
        // first panics with "no mock host". `log_panel::test_host` has the same
        // order for the same reason (lane multiwindow-isolation).
        let host = MockHost::install();
        crate::views::log_panel::reset_for_tests();
        // The follow table is process-wide too (W2-14): a follower left by
        // whichever test held the lock last must not arm this one's beat.
        crate::capture::follow::reset_for_tests();
        (host, guard)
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

    /// The task starts before `read_file`, so an early exit (here: `read_file`
    /// refused by a missing capability) still runs inside a task — and that task
    /// must be ended, not left spinning. This pins `begin_task`'s position: if it
    /// moves back after `read_file`, the early-exit path opens no task and this
    /// count drops to zero.
    #[test]
    fn commands_capture_open_log_begins_its_task_before_reading_and_ends_it_on_early_exit() {
        let guard = crate::views::test_state_lock();
        // No `project.read`: `read_file` returns Err after `begin_task` already ran.
        // Install before the reset: the reset reads the panel store, which is
        // keyed by the window's project — a host call.
        let host = openidea_plugin::mock::MockHost::install().with_capabilities(&[]);
        crate::views::log_panel::reset_for_tests();
        let err = run(&host.invocation(), Some("/project/app.log")).unwrap_err();
        assert!(
            matches!(err, Error::Failed(ref text) if text.contains(common::KEY_FILE_UNREADABLE)
                || text.contains("project.read")),
            "the read is refused before a task can finish parsing: {err:?}"
        );
        let tasks = host.tasks();
        assert_eq!(tasks.len(), 1, "the early exit still runs inside one task");
        assert!(
            tasks[0].ended,
            "the task from the early exit was left running (leaked)"
        );
        drop(guard);
    }

    // -----------------------------------------------------------------------
    // Lane history-sql-source: a source file is not a log
    // -----------------------------------------------------------------------
    //
    // `UserServiceImpl.java` opened by mistake used to be read as a log, and the
    // parser "found" nineteen statements in it (one per Javadoc block). The
    // command now refuses it before the buffer and the history see it.

    /// The shape of the file that started the lane: a Spring `ServiceImpl` with
    /// Javadoc'd Wrapper methods (one fixture for the three test modules).
    use crate::core::log::source_file::SERVICE_IMPL_FIXTURE as JAVA_SERVICE;

    /// The panel's rows, after a push the test asks for.
    fn panel_state(host: &openidea_plugin::mock::MockHost) -> serde_json::Value {
        crate::views::log_panel::push_state().expect("the mock view accepts a push");
        crate::views::log_panel::test_support::state_of(host)
    }

    #[test]
    fn commands_capture_open_log_refuses_a_java_source_by_its_name() {
        let (host, _guard) = host_with_store_lock();
        host.set_locale("zh-CN");
        host.set_setting("log.autoSaveEnabled", "true");
        host.add_file("/project/UserServiceImpl.java", JAVA_SERVICE);
        // A real log is open in the panel: the refusal must leave it alone.
        host.add_file("/project/app.log", LOG);
        run(&host.invocation(), Some("/project/app.log")).unwrap();
        let before = panel_state(&host)["rows"].as_array().unwrap().len();
        assert_eq!(before, 2, "the premise: the real log is showing");

        let err = run(&host.invocation(), Some("/project/UserServiceImpl.java")).unwrap_err();
        assert!(
            matches!(err, Error::Failed(ref text) if text.contains(KEY_SOURCE_FILE)),
            "{err:?}"
        );
        let out = &host.output()[common::CHANNEL];
        assert!(out.contains(KEY_SOURCE_FILE), "{out}");
        assert!(
            out.contains("UserServiceImpl.java: source file extension"),
            "Output names the path and what was detected: {out}"
        );
        // The box carries the translated sentence, not a key or the raw detail.
        let notices = host.notifications();
        let boxed = notices.last().expect("a notification");
        assert_eq!(boxed.title, "命令执行失败", "{boxed:?}");
        assert!(
            boxed
                .body
                .contains("这是一个源码文件，不是导出的控制台日志"),
            "{boxed:?}"
        );
        assert!(
            host.notifications_with_actions().is_empty(),
            "no permission can fix this, so no grant button is attached"
        );

        // The buffer still holds the real log: no rows were replaced.
        let after = panel_state(&host);
        assert_eq!(
            after["rows"].as_array().unwrap().len(),
            before,
            "the refused file never reached the buffer: {after}"
        );
        // And no snapshot was written: the history holds the real log's only.
        let storage = host.storage();
        let snapshots: Vec<&String> = storage
            .keys()
            .filter(|key| key.starts_with("history.") && key.contains(".file."))
            .collect();
        assert_eq!(
            snapshots.len(),
            1,
            "only the real log's snapshot exists: {snapshots:?}"
        );
        assert!(
            storage
                .values()
                .all(|value| !value.contains("LambdaQueryWrapper")),
            "no snapshot carries the Java text"
        );
    }

    #[test]
    fn commands_capture_open_log_refuses_source_text_behind_a_log_name() {
        // The other half: the same file saved as `console.log` still is not a
        // log, and the name cannot tell.
        let (host, _guard) = host_with_store_lock();
        host.add_file("/project/console.log", JAVA_SERVICE);
        let err = run(&host.invocation(), Some("/project/console.log")).unwrap_err();
        assert!(
            matches!(err, Error::Failed(ref text) if text.contains(KEY_SOURCE_FILE)),
            "{err:?}"
        );
        let out = &host.output()[common::CHANNEL];
        assert!(
            out.contains("console.log: source signature"),
            "Output says which tell fired: {out}"
        );
        assert!(host.view_messages().is_empty(), "no state was pushed");
        assert!(
            host.revealed_views().is_empty(),
            "the panel was never opened"
        );
    }

    #[test]
    fn commands_capture_open_log_follows_a_growing_file_on_the_second_call() {
        // W2-14: the same window pointing at the same path again appends only
        // what appeared since — the rows already in the panel are not replaced
        // and not re-parsed.
        let (host, _guard) = host_with_store_lock();
        host.add_file("/project/app.log", LOG);
        run(&host.invocation(), Some("/project/app.log")).unwrap();
        assert_eq!(log_panel::snapshot().entries.len(), 2);

        let grown = format!(
            "{LOG}Preparing: UPDATE user SET name = ? WHERE id = ?\nParameters: 3(String), 4(Long)\n"
        );
        host.add_file("/project/app.log", &grown);
        run(&host.invocation(), Some("/project/app.log")).unwrap();
        let out = host.output()[common::CHANNEL].clone();
        assert!(out.contains("-- followed: +2 lines"), "{out}");
        assert_eq!(
            log_panel::snapshot().entries.len(),
            3,
            "the two old rows are still there and the new one joined them"
        );
    }

    #[test]
    fn commands_capture_open_log_says_when_the_followed_file_has_not_grown() {
        let (host, _guard) = host_with_store_lock();
        host.add_file("/project/app.log", LOG);
        run(&host.invocation(), Some("/project/app.log")).unwrap();
        run(&host.invocation(), Some("/project/app.log")).unwrap();
        let out = host.output()[common::CHANNEL].clone();
        assert!(out.contains("-- followed: no new lines"), "{out}");
        assert_eq!(log_panel::snapshot().entries.len(), 2);
    }

    #[test]
    fn commands_capture_open_log_reads_a_different_path_whole() {
        let (host, _guard) = host_with_store_lock();
        host.add_file("/project/app.log", LOG);
        run(&host.invocation(), Some("/project/app.log")).unwrap();
        host.add_file("/project/other.log", LOG);
        run(&host.invocation(), Some("/project/other.log")).unwrap();
        let out = host.output()[common::CHANNEL].clone();
        assert!(
            !out.contains("-- followed:"),
            "another file replaces the panel instead of appending: {out}"
        );
        assert!(out.contains("entries: 2"), "{out}");
    }

    #[test]
    fn commands_capture_open_log_rereads_a_file_that_shrank() {
        // Rotation: the offset is past EOF, so the whole text is loaded again
        // instead of appending onto the old rows.
        let (host, _guard) = host_with_store_lock();
        host.add_file("/project/app.log", LOG);
        run(&host.invocation(), Some("/project/app.log")).unwrap();
        host.add_file("/project/app.log", "Preparing: SELECT 1\n");
        run(&host.invocation(), Some("/project/app.log")).unwrap();
        let out = host.output()[common::CHANNEL].clone();
        assert!(!out.contains("-- followed:"), "{out}");
        assert_eq!(log_panel::snapshot().entries.len(), 1);
    }

    /// W2-14, the beat: opening a log arms the host's `schedule` timer, and one
    /// beat later the lines the application appended are in the panel — no second
    /// command call, no page timer. This is the "定时跟随" the previous lane left
    /// undone; it drives the real command's follower state through `follow::on_timer`.
    #[test]
    fn commands_capture_open_log_arms_a_host_beat_that_catches_a_growing_file() {
        let (host, _guard) = host_with_store_lock();
        host.add_file("/project/app.log", LOG);
        run(&host.invocation(), Some("/project/app.log")).unwrap();
        assert_eq!(log_panel::snapshot().entries.len(), 2);
        assert_eq!(
            host.timers().get(crate::capture::follow::TIMER_ID),
            Some(&crate::capture::follow::FOLLOW_MS),
            "opening a log did not arm the follow beat: {:?}",
            host.timers()
        );

        // The application appends another statement while the panel is open.
        let grown = format!(
            "{LOG}Preparing: UPDATE user SET name = ? WHERE id = ?\nParameters: 3(String), 4(Long)\n"
        );
        host.add_file("/project/app.log", &grown);
        let event = host
            .fire_timer(crate::capture::follow::TIMER_ID)
            .expect("the follow beat is pending");
        let openidea_plugin::Event::Timer(id) = event else {
            panic!("fire_timer returned {event:?}");
        };
        assert!(
            crate::capture::follow::on_timer(&host.invocation(), &id),
            "the beat is the follow's own"
        );
        assert_eq!(
            log_panel::snapshot().entries.len(),
            3,
            "the beat did not catch the appended statement"
        );
        assert!(
            host.timers().contains_key(crate::capture::follow::TIMER_ID),
            "the beat re-armed for the next rhythm"
        );
    }

    /// W2-14, the rotation branch through the beat: a file that shrank is read
    /// whole again rather than appended onto the old rows.
    #[test]
    fn commands_capture_open_log_beat_reads_a_rotated_file_whole() {
        let (host, _guard) = host_with_store_lock();
        host.add_file("/project/app.log", LOG);
        run(&host.invocation(), Some("/project/app.log")).unwrap();
        assert_eq!(log_panel::snapshot().entries.len(), 2);

        // Rotation: the log is replaced with a shorter, different file.
        host.add_file(
            "/project/app.log",
            "Preparing: SELECT 1\nParameters: 9(Long)\n",
        );
        let event = host
            .fire_timer(crate::capture::follow::TIMER_ID)
            .expect("pending");
        let openidea_plugin::Event::Timer(id) = event else {
            panic!("fire_timer returned {event:?}");
        };
        assert!(crate::capture::follow::on_timer(&host.invocation(), &id));
        assert_eq!(
            log_panel::snapshot().entries.len(),
            1,
            "the rotated file was read whole (one row), not appended (three)"
        );
    }

    /// W2-14, the stop path: `capture-stop` must take the follow beat with it —
    /// a beat left armed would re-read the file after the user stopped.
    #[test]
    fn commands_capture_open_log_stop_cancels_the_follow_beat() {
        let (host, _guard) = host_with_store_lock();
        host.add_file("/project/app.log", LOG);
        run(&host.invocation(), Some("/project/app.log")).unwrap();
        assert!(
            host.timers().contains_key(crate::capture::follow::TIMER_ID),
            "the follow beat was armed"
        );
        crate::commands::capture_stop::run(&host.invocation(), None).unwrap();
        assert!(
            !host.timers().contains_key(crate::capture::follow::TIMER_ID),
            "capture-stop left the follow beat armed: {:?}",
            host.timers()
        );
    }

    #[test]
    fn commands_capture_open_log_still_reads_a_sql_file_and_a_suffixless_log() {
        // The guard must not turn into a whitelist: a saved `.sql` and a log
        // with no suffix at all are both legitimate inputs.
        let (host, _guard) = host_with_store_lock();
        host.add_file("/project/statements.sql", "select id from users\n");
        run(&host.invocation(), Some("/project/statements.sql")).unwrap();
        assert!(
            host.output()[common::CHANNEL].contains("entries: 1"),
            "{}",
            &host.output()[common::CHANNEL]
        );
        host.add_file("/project/catalina.out", LOG);
        run(&host.invocation(), Some("/project/catalina.out")).unwrap();
        assert!(
            host.output()[common::CHANNEL].contains("entries: 2"),
            "{}",
            &host.output()[common::CHANNEL]
        );
    }
}
