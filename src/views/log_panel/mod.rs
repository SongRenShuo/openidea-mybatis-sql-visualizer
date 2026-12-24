//! SQL log panel (T2-1, lane L17).
//!
//! Data is pushed by the capture lane and by commands: [`set_log_text`] and
//! [`append_text`] fill a module-level buffer, and the panel parses it lazily.
//! The panel UI is the packaged page `web/log-panel.html`
//! (`web = "web/log-panel.html"` in `plugin.toml`, applied by the controller):
//! the page owns the DOM and posts user actions (`ready`, `filter`, `copy-line`,
//! `open-line`, `capture-start` / `capture-stop` / `capture-retry`, `clear`,
//! `sort`, `export`), and the plugin answers with the full state through
//! [`host::post_view_message`]. No HTML is built in Rust any more, so the page
//! always renders text with `textContent` (no injection).
//!
//! The store lives in a `OnceLock<Mutex<_>>` because `Main` belongs to the
//! controller (wasm is single-threaded; the mutex only serialises test threads).
//!
//! Lane W2-0 split the file by concern so the second-wave lanes can each work on
//! one file without conflicts: [`state`] holds the filter/sort model and the
//! process-wide store, [`rows`] the row assembly/filtering/sorting, [`logs`] the
//! log list's ops, [`tabs`] the two input tabs plus the preview routing, and
//! [`history`] the snapshot list. Nothing public changed: the items below keep
//! their old `log_panel::…` paths through the re-exports.

use std::sync::atomic::{AtomicUsize, Ordering};

use openidea_plugin::host;
use openidea_plugin::views::{Body, View, ViewEvent, Views};
use openidea_plugin::{Error, Invocation, LogLevel};
use serde_json::{Value, json};

use crate::capture::bridge::WaitKey;
use crate::i18n::t;
use crate::indexer;
use crate::notice::prefix_notice;
use crate::settings;

mod history;
mod logs;
mod rows;
mod state;
mod tabs;

pub use self::history::history_capture;
pub use self::logs::visible_sql;
// A hand-off whose text the caller holds (the `sql-to-java` command) instead of
// resolving it from a row: the store and the `SendToTab` payload live in
// [`tabs`], and the command is the only caller outside this module.
pub use self::rows::{
    PanelRow, RowBadge, RowCategory, RowDb, RowFacts, SqlType, StackFrame, build_rows,
    build_rows_with, filter_row_refs, filter_rows, frame_target, regex_is_invalid, row_matches,
    stack_frames,
};
#[cfg(test)]
pub(crate) use self::state::reset_for_tests;
pub use self::state::{
    Filter, Focus, FocusKind, SortMode, TypeFilter, append_text, append_text_in,
    append_text_meta_facts_in, append_text_meta_ff_in, append_text_meta_in, buffer_truncated,
    buffered_len, buffered_len_in, clear, display_mode, is_paused, set_filter, set_log_text,
    set_log_text_in, set_paused, snapshot, snapshot_in, text_limit_bytes, toggle_pause,
};
pub(crate) use self::tabs::set_send_to_tab;

/// `preview-jump-frame`: a frame click in the preview's call-stack card. The
/// page sends the log row's line and the 0-based frame index — the same
/// contract as the panel's own `jump-frame` — and the log panel reads the
/// digest back out of the row's own facts (the page never sends a path).
/// The row's call-stack snapshot and thread for the preview page: the capture
/// facts (`row_db`) first — a live row's `sd`/`th` live on the side channel,
/// not in the parsed text — and the parsed entry as the fallback (history rows).
pub(crate) fn row_stack_for_preview(line: usize) -> (Option<String>, Option<String>) {
    let mut state = store();
    ensure_parsed(&mut state);
    let entry = state
        .analysis
        .entries
        .iter()
        .find(|entry| entry.line_no == line);
    let facts = state.row_db.facts(line);
    let stack = facts
        .and_then(|facts| facts.stack_digest.clone())
        .or_else(|| entry.and_then(|entry| entry.stack_digest.clone()))
        .filter(|digest| !digest.trim().is_empty());
    let thread = facts
        .and_then(|facts| facts.thread.clone())
        .or_else(|| entry.and_then(|entry| entry.thread.clone()))
        .filter(|thread| !thread.trim().is_empty());
    (stack, thread)
}

pub(crate) fn jump_frame_at(
    line: usize,
    index: usize,
    ctx: &openidea_plugin::Invocation,
) -> Result<(), openidea_plugin::Error> {
    self::logs::jump_frame_op(&serde_json::json!({ "line": line, "frame": index }), ctx)
}

use self::history::history_state;
use self::logs::all_sql;
use self::rows::{
    apply_sort, cached_list_display_sql, dedupe_key_token, display_rows, java_target,
    n_plus_one_key_token, xml_target,
};
use self::state::{
    CRUD_STYLE_SETTING, DISPLAY_MODE_SETTING, SHOW_DURATION_SETTING, buffer_cap, crud_style,
    dedupe_active, ensure_parsed, parse_options, slow_threshold, store, store_in,
};
use self::tabs::{log_to_sql_state, sql_to_java_state};

// Lane E's SQL suppression rules live in `src/views/suppress.rs`. The `#[path]`
// keeps `views/mod.rs` (not this lane's file) untouched; the module is declared
// here because this file is the panel whose rows it filters. The path is
// relative to `views/log_panel/` since lane W2-0 moved this file into a
// directory.
#[path = "../suppress.rs"]
pub mod suppress;

/// The id declared in `[[contributes.views]]`.
pub const VIEW_ID: &str = "sqlv-logs";

/// Default refresh interval for pushed rows (also the parse throttle window).
pub const DEFAULT_REFRESH_MS: u64 = 250;

/// E-07 (T-对齐原版 W2-10): how many statements a template group needs before
/// the list prints its amber `同结构 N 条` badge — the reference's
/// `TEMPLATE_BADGE_MIN_COUNT` (`LogSqlModels.kt:477`). The page used to badge
/// every pair (`group_count > 1`), so two identical statements read as a
/// pattern.
///
/// Pushed as `state.nPlusOneAmberMin` so the page and this side cannot drift.
/// Lane L-C is constantising the same number on the parser side; when it
/// lands, this re-export becomes a re-export of that constant and the value is
/// named once (see `docs/registration/L-E-logpanel-settings.md`).
pub const N_PLUS_ONE_AMBER_MIN: u64 = 3;
/// The default SQL characters shown before truncation — the value the settings
/// schema declares for `render.truncateSql` (the full statement is kept in the
/// store and copied/exported in full). The value actually in force is
/// [`sql_display_chars`]; this constant only spells out the fallback.
/// Only the test below reads it: production takes the value from the schema
/// through [`sql_display_chars`], so a `const` with no reader would be dead code
/// in the lib build (and clippy says so).
#[cfg(test)]
pub(super) const SQL_DISPLAY_CHARS: usize = 180;

/// `render.truncateSql`: characters of one statement shown in a list.
///
/// Read once per push (and once per history build) rather than per row, so a
/// long buffer does not make one host call per statement. The clamp and the
/// default live in `settings::truncate_chars`.
pub(super) fn sql_display_chars() -> usize {
    settings::truncate_chars()
}

// ---------------------------------------------------------------------------
// State push
// ---------------------------------------------------------------------------

/// B-15: one N+1 group described for the strip above the list — how many
/// statements it holds, when the first and the last of them ran, and on which
/// threads. The wording is the host's (`view.logs.n1.summary`), so the page
/// renders one ready-made line and never assembles a sentence of its own.
///
/// `None` when the focused template has no row in the current view: a rule, a
/// filter or a cleared buffer can all take them away, and an empty strip would
/// claim a group that is not on screen.
///
/// `time_text` is the push's own time formatter (the shape and the clock the
/// three `log.timestamp*` keys select), so the strip's first / last times read
/// exactly like the row headers it describes.
fn n_plus_one_summary_json(
    rows: &[&PanelRow],
    key: &str,
    time_text: &dyn Fn(&PanelRow) -> String,
) -> Option<Value> {
    let members: Vec<&&PanelRow> = rows
        .iter()
        .filter(|row| row.n_plus_one_key == key)
        .collect();
    if members.is_empty() {
        return None;
    }
    // Rows arrive in capture order (sorting happens after this), so "first" is
    // the earliest statement of the group and "last" the newest.
    let first = members
        .first()
        .map(|row| time_text(row))
        .unwrap_or_default();
    let last = members.last().map(|row| time_text(row)).unwrap_or_default();
    let mut threads: Vec<String> = Vec::new();
    for row in &members {
        let thread = row.thread();
        if !thread.is_empty() && !threads.iter().any(|known| known == thread) {
            threads.push(thread.to_string());
        }
    }
    // A row is a *folded* duplicate group: `dedupe_count` is how many statements
    // it stands for. The user asked "how many queries did this group run", so
    // the summary counts statements, not visible rows — with dedupe on, one row
    // can stand for six.
    let statements: usize = members.iter().map(|row| row.dedupe_count.max(1)).sum();
    let thread_text = threads.join(", ");
    let text = t("view.logs.n1.summary")
        .replace("{count}", &statements.to_string())
        .replace("{first}", &first)
        .replace("{last}", &last)
        .replace("{threads}", &thread_text);
    Some(json!({
        "key": key,
        "count": statements,
        "rows": members.len(),
        "first": first,
        "last": last,
        "threads": threads,
        "text": text,
    }))
}

/// The agent's newest heartbeat counters, as the page reads them.
///
/// `null` before the first heartbeat: the socket being up while the agent has
/// said nothing is a different state from an agent reporting zero woven classes.
fn agent_health_json() -> Value {
    match crate::capture::bridge::agent_health() {
        Some(health) => json!({
            // B-14: `weavable` is what makes "no hooks woven" readable — the
            // agent found classes it could rewrite but rewrote none, which is a
            // different failure from finding none at all.
            "weavable": health.weavable,
            "woven": health.woven,
            "matched": health.matched,
            "failed": health.failed,
            "unmodifiable": health.unmodifiable,
            "skippedByVersion": health.skipped_by_version,
            "catchAll": health.catch_all,
            // E-16: the targets woven through the interface fallback. It was in
            // the heartbeat and never reached the page, so the one *positive*
            // attach fact (the reference's `log.diag.attachInterface`) could not
            // be stated.
            "interfaceWoven": health.interface_woven,
            "gate": health.gate,
            "dropped": health.dropped,
            // D-06b: the heartbeat keys that used to be dropped on arrival.
            // `unreg` non-empty is "the driver is not on the agent's whitelist"
            // and `nestStale > 0` is "a nested depth leak" — the two shapes of
            // 「连上了却一条没有」 this bar has to tell apart. The wording for
            // both is L-E's (see docs/registration/L-D-capture-mcp.md §2.2).
            "matchedByInterface": health.matched_by_interface,
            "unreg": health.unreg,
            "blind": health.blind,
            "nestStale": health.nest_stale,
            "assembleFailures": health.assemble_failures,
        }),
        None => Value::Null,
    }
}

/// Why the enhanced channel produced nothing while its socket was up: every
/// fact the agent's heartbeat counters prove, as already-localised notes, plus
/// the one next step that fits (E-16 / D-06b, T-对齐原版 W2-10).
///
/// This is the reference's `attachCoverageNotes` (`CaptureDiagnostics.kt:78-107`)
/// with its `log.diag.*` wording, decided here rather than in the page so that
/// each cause has a unit test and the page only concatenates. A note is stated
/// only when its counter proves it — the common case states nothing.
///
/// Order is the reference's: the lead names the first cause that holds
/// (`gate`, then "matched nothing", then "matched but wove nothing"), and every
/// other fact that still holds follows, so "nothing wove" and "three classes
/// were skipped by the version gate" are never collapsed into one sentence.
fn health_notes(health: &crate::capture::ws::AgentHealth) -> (Vec<String>, String) {
    let mut notes = Vec::new();
    // Zero-match is `max(matched, weavable) <= 0`, the reference's `matchedTotal`
    // (`AgentAttachStats.kt:96`, `zeroMatched` `:99`). `matched` is only
    // accumulated while attaching, over the classes loaded *at that moment*
    // (agent `AgentMain.java:206-208`), while `weavable`/`woven` are counted by
    // the transformer as classes load (`SqlHookTransformer.java:112-119`) — so
    // a premain/late-loaded driver gives `matched = 0` with `weavable > 0` as
    // the normal state. Reading `matched` alone called a channel that was
    // producing events "not one driver matched" (real reading: agent_events
    // 451, weavable 14, woven 13, matched 0).
    let matched_total = health.matched.max(health.weavable);
    let hint = if health.gate > 0 {
        notes.push(t("view.logs.status.agent_gate"));
        t("view.logs.diag.hint.gate")
    } else {
        if health.woven == 0 {
            if matched_total == 0 {
                notes.push(t("view.logs.diag.attach_zero"));
            } else {
                notes.push(
                    t("view.logs.diag.attach_no_weave")
                        .replace("{matched}", &matched_total.to_string())
                        .replace("{weavable}", &health.weavable.to_string())
                        .replace("{woven}", &health.woven.to_string()),
                );
            }
        }
        if health.skipped_by_version > 0 {
            notes.push(
                t("view.logs.diag.attach_skipped_version")
                    .replace("{n}", &health.skipped_by_version.to_string()),
            );
        }
        if health.failed > 0 {
            notes
                .push(t("view.logs.diag.attach_failed").replace("{n}", &health.failed.to_string()));
        }
        if health.catch_all > 0 {
            notes.push(t("view.logs.diag.attach_catch_all_killed"));
        }
        if health.interface_woven > 0 {
            notes.push(
                t("view.logs.diag.attach_interface")
                    .replace("{n}", &health.interface_woven.to_string()),
            );
        }
        if matched_total == 0 {
            t("view.logs.diag.hint.no_source")
        } else if health.woven > 0 {
            t("view.logs.diag.hint.no_sql")
        } else {
            t("view.logs.diag.hint.no_weave")
        }
    };
    (notes, hint)
}

/// The Run-console source, as the page reads it (API 1.21 `run.output`).
///
/// `reason` is a message key, not a sentence: the page already owns the label
/// map, and one wording shared with the Output tab is what keeps the two from
/// drifting. A state that cannot know the truth says so by staying `waiting`
/// with the caveat in the sentence — the host never reports project trust, so
/// "untrusted" is not a state this plugin can claim.
fn run_console_json(key: &WaitKey) -> Value {
    let stats = crate::capture::run_output::stats();
    // Lane capture-auto-on-run: the console follows the capture button, so its
    // rows stop when capture is off. A subscribed source that is being dropped
    // has to say so, otherwise "subscribed, waiting for a run" and "subscribed,
    // but nothing reaches the list" read the same on the bar.
    //
    // The gate is asked of **this state's** project (lane multiwindow-isolation):
    // a stop in window A used to close the console for B as well, so B's panel
    // said `gated: true` over rows its own run was still producing.
    let gated = !crate::commands::capture_start::console_capture_on_for(key);
    json!({
        "state": stats.state.map(|state| state.token()).unwrap_or("off"),
        "reason": stats.state.and_then(|state| state.reason_key()),
        "gated": gated,
        "chunks": stats.chunks,
        "lines": stats.lines,
        // Chunks the host sent that are not the application's own output
        // (`system` / `console` / `telemetry`): counted so an empty list is
        // explainable, never parsed.
        "skipped": stats.skipped,
        // Chunks dropped because the agent channel is the higher-priority
        // source and already reported the same statements.
        "suppressed": stats.suppressed,
        // Half lines held waiting for their newline, and lines that were
        // flushed unterminated past the buffer bound.
        "pending": stats.pending,
        "longLines": stats.long_lines,
    })
}

/// Builds the full push state of `key`'s project (see the lane contract in
/// `docs/registration/L17.md`).
///
/// Every key here is the page's contract: `web/log-panel.html` reads the shape,
/// so a key may be **added** (the page ignores what it does not know) but never
/// renamed, moved or given another type. The tests below assert against this
/// shape through `state_of(&host)`, which sees what the page sees — the JSON
/// text, not the `Value`.
///
/// `key` is which project's store this frame describes, and it is not always the
/// calling window's: a capture drain pushes the state of the project the socket
/// belongs to (lane multiwindow-isolation). `projectRoot` is what makes that
/// safe over a broadcast — the page applies a frame only when the root is its
/// own (see `identify`).
fn build_state(key: &WaitKey) -> Value {
    let mut state = store_in(key);
    ensure_parsed(&mut state);

    // Lane L2: the list display mode and the configured dialect decide how a
    // row's statement text is prepared. Both are read before the rows are
    // serialised, so the page only renders what the host resolved (the folding
    // and the formatter's casing never disagree between push and render).
    let display = display_mode(&settings::get_string(DISPLAY_MODE_SETTING, "keyword_wrap"));
    let (list_dialect, _) = crate::views::workbench::configured_dialect();
    // T-SqlLogDbTypeBadge: the row badge's display gate. Off (the reference
    // default) shows only the database type, on the whole connection fact. It
    // is a display gate only: the row carries the full string either way.
    let badge_detail = settings::badge_detail();

    let slow_threshold_ms = slow_threshold();
    let dedupe = dedupe_active(&state);
    let rows = display_rows(
        &state.analysis,
        &state.sources,
        &state.row_db,
        &state.removed,
        &state.blocked,
        dedupe,
        slow_threshold_ms,
        &state.expanded,
    );
    // Lane E: a suppression rule hides the rows it matches. This is a display
    // filter, not a buffer drop — deleting the rule brings these rows back.
    let suppression = suppress::matcher();
    let rows: Vec<PanelRow> = if suppression.is_empty() {
        rows
    } else {
        rows.into_iter()
            .filter(|row| !suppression.hidden(&row.sql, &row.raw_sql))
            .collect()
    };

    let filter = state.filter.clone();
    let mut filtered = filter_row_refs(&rows, &filter, slow_threshold_ms);
    let total = filtered.len();
    let slow = filtered
        .iter()
        .filter(|row| row.duration_ms.is_some_and(|ms| ms >= slow_threshold_ms))
        .count();
    let n_plus_one = filtered.iter().filter(|row| row.n_plus_one).count();
    let blocked = state.blocked.len();
    // T-对齐原版 W3-12 (E-22 / B-75): the three time keys and the method gate,
    // read once per push so a change lands with the next frame.
    let timestamp_enabled = settings::timestamp_enabled();
    let timestamp_shape = settings::timestamp_format();
    let show_method_name = settings::show_method_name();
    // `log.timestampSource`: `capture` takes the moment the line reached the
    // plugin from the store's arrival table; `log` keeps the time the log line
    // states (for an agent event that is the agent's own execution time).
    let use_arrival = settings::timestamp_source() == settings::TimestampSource::Capture;
    // The time a row's header prints, or `None` when the chosen clock has no
    // reading for it (a line with no timestamp under `log`, an empty table
    // under `capture`).
    let row_time = |row: &PanelRow| -> Option<i64> {
        if use_arrival {
            state::arrival_of(&state.arrivals, row.line_no)
        } else {
            row.timestamp_ms
        }
    };
    let time_text = |row: &PanelRow| -> String {
        row_time(row)
            .map(|ms| format_epoch_ms_as(ms, timestamp_shape))
            .unwrap_or_else(|| "-".to_string())
    };
    // B-15: the summary strip an `⨉N` badge opens. Computed over the filtered
    // rows — the buffer cap below only shortens the list, it does not change
    // what the group is — and `null` when the group has no row left, so a stale
    // focus draws nothing instead of an empty strip.
    let n1_summary = state
        .n1_focus
        .as_deref()
        .and_then(|key| n_plus_one_summary_json(&filtered, key, &time_text));

    // The buffer cap keeps the newest `cap` rows in capture order, then the
    // display order sorts that window. Sorting before the cap would let a
    // descending mode drop the very rows it puts first (the old duration toggle
    // kept the fastest rows of a longest-first list).
    let cap = buffer_cap();
    let start = total.saturating_sub(cap);
    let mut shown: Vec<&PanelRow> = filtered.drain(start..).collect();
    apply_sort(&mut shown, state.sort);
    let truncated = total > shown.len();

    // D1 (12-05): a buffer that parsed to nothing is usually a mis-set
    // `log.prefix`, and the empty state used to say only "no statements yet".
    // The probe is a second scan, so it runs **only** when the pass produced no
    // entries at all — the normal path pays nothing for it. Computed here
    // because the store guard is held (`state.text`), and a notice without the
    // buffered text is not answerable later.
    let prefix_notice_text = if state.analysis.entries.is_empty() {
        prefix_notice(&state.text, &parse_options())
    } else {
        None
    };
    // D3 (12-05): `logs.pageSize` is a project-scoped value too, and "the value
    // I typed did not persist" was really "the project layer holds another
    // one". The truncation segment names the layer, once per push and only
    // while the cap is actually cutting rows.
    let cap_scope =
        truncated.then(|| settings::scope_of(crate::capture::bridge::PAGE_SIZE_SETTING).token());

    // The two location indexes are queried once per push, on the rows actually
    // sent, and only through memory: each lookup is a hash lookup over an index
    // the host filled in its own background batches. No file is read here.
    let java_targets: Vec<Option<(String, u32)>> = {
        let java = indexer::java_methods();
        shown.iter().map(|row| java_target(row, &java)).collect()
    };
    let xml_targets: Vec<Option<(String, u32)>> = {
        let xml = indexer::xml_statements();
        shown.iter().map(|row| xml_target(row, &xml)).collect()
    };
    // E-08 / E-08a: the call-stack frames of the rows that carry a stack
    // digest, resolved against the same in-memory index as the row jump. A frame
    // that resolves to nothing in this project is a **jar-only** frame: the
    // page then states「无源码，不可跳转」instead of offering a dead click.
    // Computed only for rows that have a digest, so a console-only session pays
    // nothing for it.
    let stack_targets: Vec<Vec<Value>> = {
        let java = indexer::java_methods();
        shown
            .iter()
            .map(|row| stack_frames_json(row.stack_digest(), &java))
            .collect()
    };

    // `render.truncateSql`: one character budget for the whole list, read once
    // per push. It is applied after the display mode has prepared the text, so
    // the cap is the same in every mode.
    let display_budget = sql_display_chars();
    // N-3 / D-11 (T-对齐原版 W1-2): with a masking switch on, the text the page
    // is handed for each row goes through `settings::mask_text` — the statement
    // (and therefore its display form and the docked preview that reads it), the
    // raw line under an error row and the parameters the search runs over. The
    // store keeps the original, so this is a projection and not a rewrite; the
    // read is one host call per push, never per row.
    let mask_display = settings::mask_enabled();

    let rows_json: Vec<Value> = shown
        .iter()
        .enumerate()
        .map(|(index, row)| {
            let jump = java_targets.get(index).and_then(Option::as_ref);
            let xml = xml_targets.get(index).and_then(Option::as_ref);
            let stack = stack_targets.get(index).cloned().unwrap_or_default();
            // N-3: the masked projection, only while a masking switch is on.
            // The formatted text is then derived from the masked statement, so
            // neither the display cache nor the frame ever holds the original.
            let masked = mask_display.then(|| self::logs::mask_row((*row).clone()));
            let row = masked.as_ref().unwrap_or(*row);
            // `logs.displayMode`: the display text for this row and the muted
            // `(+N)` tail (empty outside the folded keyword-wrap mode). The full
            // statement stays in the store — copy, export and the row actions
            // never read this field.
            //
            // The dialect is the row's own when its captured URL named one, and
            // the configured dialect otherwise: a PostgreSQL statement is
            // formatted as PostgreSQL even when the settings still say MySQL.
            let row_dialect = if row.dialect.is_empty() {
                list_dialect.as_str()
            } else {
                row.dialect.as_str()
            };
            let (sql_text, sql_tail) = cached_list_display_sql(&row.sql, display, row_dialect);
            let sql_text = truncate_chars(&sql_text, display_budget);
            json!({
                "line": row.line_no,
                "seq": start + index + 1,
                // The header's time, in the shape and from the clock the three
                // `log.timestamp*` keys select (`-` when the clock has none).
                "time": time_text(row),
                "duration_ms": row.duration_ms,
                // T-SqlLogDbTypeBadge: the row's own target-database badge, the
                // full string from the agent's `url`. Empty means "no URL" —
                // the page then draws no badge at all (never the configured
                // dialect, which is `state.dialect` and only feeds the
                // formatter and the preview tab).
                "db": row.db,
                "rows_affected": row.affected_rows,
                "dedupe_count": row.dedupe_count,
                "group_count": row.group_count,
                "n_plus_one": row.n_plus_one,
                // Provenance (lane L28). `class_simple` + `method` are what the
                // row header shows; `focus_key` is what a method chip filters by.
                "class_name": row.class_name(),
                "class_simple": row.class_simple(),
                "method": row.method(),
                "focus_key": row.focus_key(),
                "thread": row.thread(),
                "request_id": row.request_id(),
                // E-21: the agent's own request tag (`rt`). `request_id` above
                // is the *display* label (prefix id, else this), so the page can
                // tell "the line said so" from "the agent said so".
                "request_tag": row.source.request_tag,
                // E-21: `mk`, the agent's `{SimpleClass}#{method}`.
                "method_key": row.method_key(),
                // A8: the agent's `ff` — this row's position is the frame it
                // fell back to after the user's registered frame-prefix filter
                // blanked the primary one. `false` for a console row, an older
                // agent and every frame the filter never touched.
                "frame_fallback": row.frame_fallback(),
                // E-08: the call stack, as `类#方法:行` lines and as resolved
                // frames for the hover layer (`file` null = jar-only frame).
                // Empty for a console log — the page then draws no stack at all.
                "stack_digest": row.stack_digest(),
                "stack_frames": stack,
                // E-21: the agent's source candidates, in its own stack order,
                // used as the fallback when the index resolves no `jump_file`.
                "source_candidates": row
                    .source_candidates
                    .iter()
                    .map(|candidate| json!({
                        "file": candidate.file,
                        "line": candidate.line,
                        "class": candidate.class_name,
                        "method": candidate.method,
                    }))
                    .collect::<Vec<_>>(),
                // Only a unique resolution is offered; a multi-candidate row
                // states nothing rather than picking one (1-based lines).
                "jump_file": jump.map(|(file, _)| file.clone()),
                "jump_line": jump.map(|(_, line)| line + 1),
                "xml_file": xml.map(|(file, _)| file.clone()),
                "xml_line": xml.map(|(_, line)| line + 1),
                "sql": sql_text,
                "sqlTail": sql_tail,
                "error_text": row.error_text(),
                // E-05: ShardingSphere `Actual SQL:` note (empty = none).
                "actual_sql": row.actual_sql,
                "category": row.category.token(),
                "sql_type": row.sql_type.token(),
                // Group expansion (lane L26): the keys the ⨉N / ×N badges
                // toggle, and whether this row belongs to an expanded group.
                "dedupe_key": row.dedupe_key,
                "n_plus_one_key": row.n_plus_one_key,
                "expanded": state.expanded.contains(&dedupe_key_token(&row.dedupe_key))
                    || state.expanded.contains(&n_plus_one_key_token(&row.n_plus_one_key)),
            })
        })
        .collect();

    let console_lines = state.text.lines().count() as u64;
    let paused = state.paused;
    let follow = state.follow;
    let sort = state.sort;
    let blocked_keys: Vec<String> = state.blocked.iter().cloned().collect();
    // Read while the guard is held (`counts.bufferTruncated`).
    let buffer_truncated = state.truncated;
    let log_to_sql = log_to_sql_state(&mut state.log_to_sql);
    let sql_to_java = sql_to_java_state(&mut state.sql_to_java);
    let history = history_state(&state.history);
    let send_to_tab = state.send_to_tab.clone();
    // B-13: a pending export rides this push and nobody else's (`take`), so a
    // later refresh cannot reopen the platform's save dialog.
    let export_file = state.export_file.take();
    drop(state);

    // Lane L34: the duration segment switch. Read on every push, so a change
    // lands with the next state and needs no restart.
    let show_duration = settings::get_bool(SHOW_DURATION_SETTING, true);
    // Lane L2: `logs.crud.style` — bar / background / off. The settings lane
    // declares the key; an absent key resolves to the default, so this lane
    // never waits on it.
    let crud = crud_style(&settings::get_string(CRUD_STYLE_SETTING, "bar"));
    // Lane W9: the four `logs.crud.*` colours (`settings::crud_colors`). The
    // page keeps a colour per type in a table of its own, so the host pushes the
    // configured ones and lets the rest fall back to the theme variables.
    let type_colors = type_colors_json();

    // The fifth tab (lane L23) is the preview workbench: the model and the
    // ops live in `views::workbench`, the state, the page and the push channel
    // are this panel's. `selectTab` is `null` unless something asked for it
    // (`open-workbench`, a double-click on a row) and stays set until the page
    // reports the tab it shows.
    let preview = crate::views::workbench::preview_tab();
    let select_tab = crate::views::workbench::select_tab();
    // The configured dialect, the same one the preview tab states
    // (`list_dialect`, resolved before the rows), so the two never disagree.
    //
    // It is **not** the row badge any more (T-SqlLogDbTypeBadge): the badge is
    // the row's own connection fact (`row.db`, from the agent's `url`) and a row
    // without a URL shows no badge at all, exactly like the reference. This
    // value stays for the formatter, the preview tab and the SQL → Java hand-off.
    let dialect_name = list_dialect.clone();
    let send_to_tab_json = match &send_to_tab {
        Some(send) => json!({
            "tab": send.tab,
            "text": send.text,
            "selectTab": send.select_tab,
        }),
        None => Value::Null,
    };
    // B-13: the file the page hands to `window.openidea.saveFile`. `null` on
    // every other push, so the page's check doubles as "a dialog is due".
    let export_file_json = match &export_file {
        Some(file) => json!({
            "format": file.format,
            "name": file.name,
            "text": file.text,
            "rows": file.rows,
        }),
        None => Value::Null,
    };

    let stats = crate::capture::bridge::Stats::current();
    // A capture start whose dial was refused (the target application is not up
    // yet) is a waiting state, not an error: the page ticks `capture-retry` on
    // its backoff ladder while this is set.
    // Lane W17: the channel the panel is really on. `stored && granted` is the
    // effective value, so a switch that is on without the grant reads as
    // `denied` here and the status bar never claims the enhanced channel is up.
    let capture_channel = crate::capture::bridge::channel().token();
    // E-16: the cause notes and the next step the heartbeat counters prove,
    // already localised (see [`health_notes`]). `null` before a heartbeat.
    let agent_diag = crate::capture::bridge::agent_health().map(|health| {
        let (notes, hint) = health_notes(&health);
        json!({ "notes": notes, "hint": hint })
    });
    // `key`'s own entry, not the calling window's: the wait a frame describes is
    // the one of the project the frame is about (lane multiwindow-isolation —
    // the table is already keyed, so this is the read that matches the write).
    let waiting = crate::capture::bridge::waiting_in(key);
    let capture_waiting = waiting
        .as_ref()
        .map(|waiting| {
            json!({
                "port": waiting.port,
                "attempts": waiting.attempts,
                "lastError": waiting.last_error,
                // The refusal's message key: the page can tell a wrong port
                // from a host refusal without parsing the error text.
                "lastKey": waiting.last_key,
                // Lane capture-port-range: the window this start scans and
                // whether the last round walked all of it. `exhausted` is what
                // makes the bar say "ports X–Y are all taken" instead of
                // "waiting on port X" — the number alone would hide the fact
                // that nine more ports were tried.
                "first": waiting.first,
                "last": waiting.last,
                // B2: the port the scan tries **outside** that window — the
                // agent's pinned one — and the whole phrase already spelled out
                // (`17890、17891–17900`), so the bar cannot describe a range the
                // agent was never in.
                "fallbackPort": waiting.fallback,
                "rangeText": waiting.range_text(),
                "tried": waiting.tried,
                "exhausted": waiting.exhausted,
                // H7: the page renders the sentence named by this key rather
                // than guessing from `allTaken`. A single false peer among free
                // ports is not a busy window and not an idle one either.
                "statusKey": waiting.status_key(),
                // The listener that answered without `HELLO`, when there is
                // one; the bar names it instead of the next retry's port.
                "reasonPort": waiting.reason_port,
                // Whether "walked" means "something else holds every port" or
                // "nothing answered at all": only the first is a busy window.
                "allTaken": waiting.all_taken,
                // Lane L1 (API 1.21): the wait before the next retry, in ms. The
                // ladder lives in `capture::retry` now — `host::schedule` is a
                // host function the page cannot call — so the page renders the
                // tier instead of owning it. Keeping the tier in the page was the
                // two-window bug: one wait, one process-wide value, but a copy of
                // the tier per webview, and another window's push reset it.
                "retryMs": crate::capture::retry::next_delay_ms(),
            })
        })
        .unwrap_or(Value::Null);

    let mut out = json!({
        "op": "state",
        // Which project this frame describes (lane multiwindow-isolation). The
        // host's `views.post-message` has no window parameter — it broadcasts —
        // so this is the only way a page can tell its own state from another
        // window's. The page compares it with the root the `identify` reply
        // taught it (see the `ready` arm) and drops what is not its own.
        "projectRoot": key.as_str(),
        "rows": rows_json,
        "selectTab": select_tab,
        "dialect": dialect_name,
        // T-SqlLogDbTypeBadge: `log.dataSourceBadgeDetail`. Off (the reference
        // default) the page cuts each row's badge at the ` · ` separator, on it
        // shows the whole connection fact. Pushed on every state, so a change
        // lands with the next push and needs no restart.
        "badgeDetail": badge_detail,
        "sendToTab": send_to_tab_json,
        // B-13: a one-shot "save this file" payload (see `logs::export`).
        "exportFile": export_file_json,
        "tabs": {
            "logToSql": log_to_sql,
            "sqlToJava": sql_to_java,
            "history": history,
            "preview": preview,
        },
        "filter": {
            "types": filter.types.selected_tokens(),
            "types_mode": filter.types.mode(),
            "slow_only": filter.slow_only,
            "keyword": filter.keyword,
            "match_case": filter.match_case,
            "regex": filter.regex,
            "dedupe": dedupe,
            "regex_error": regex_is_invalid(&filter),
            // The active focus chip; the page only draws it (the filtering is
            // this module's).
            "focus": match &filter.focus {
                Some(focus) => json!({"kind": focus.kind.token(), "value": focus.value}),
                None => Value::Null,
            },
            // The blocked keys themselves (lane L26: the eye-off popup lists
            // them); the count stays in `counts.blocked`.
            "blocked": blocked_keys,
        },
        // B-15: the `⨉N` badge's summary strip — `null` while it is closed.
        "nPlusOne": match &n1_summary {
            Some(summary) => summary.clone(),
            None => Value::Null,
        },
        "counts": {
            "total": total,
            "shown": shown.len(),
            "slow": slow,
            "n_plus_one": n_plus_one,
            "truncated": truncated,
            "cap": cap,
            // D3: `project` / `global` / `default` — which layer the cap came
            // from, so an override cannot look like a lost value. `null` while
            // nothing is being cut.
            "capScope": match &cap_scope {
                Some(scope) => json!(scope),
                None => Value::Null,
            },
            "blocked": blocked,
            // The buffer's own cap (8 MiB, `state::TEXT_LIMIT_BYTES`): `true`
            // once the oldest lines were dropped to stay inside it. A new key,
            // so the page's existing `counts` readers are unaffected; `truncated`
            // above keeps its old meaning (the push's row cap, not the buffer).
            "bufferTruncated": buffer_truncated,
        },
        // D1: the empty state's diagnosis, `null` whenever the buffer parsed
        // into at least one statement (or carries no MyBatis rows at all).
        "prefixNotice": match &prefix_notice_text {
            Some(text) => json!(text),
            None => Value::Null,
        },
        "status": {
            "console_lines": console_lines,
            "agent_connected": stats.connected,
            "agent_events": stats.events,
            // P17: the pid the agent announced in its `HELLO`. `null` before one
            // arrives (and for an agent whose hello carries no pid), so the page
            // states no pid instead of a placeholder. Identity only — the
            // heartbeat counters below stay the diagnosis.
            "agent_pid": match stats.agent_pid {
                Some(pid) => json!(pid),
                None => Value::Null,
            },
            "paused": paused,
            "follow": follow,
            // Non-null while a refused capture start waits for the target
            // application; `null` once it connected or capture stopped.
            "capture_waiting": capture_waiting,
            // Lane L-D §2.2 (D-21): the capture itself is paused (agent told
            // to stop, socket kept) — NOT the panel list freeze (`paused`).
            "capture_paused": crate::capture::bridge::paused(),
            // Lane L-D §2.2 (D-04): `null` normally; `{rounds, key}` once the
            // reconnect budget ran out. The page says so and offers a restart
            // (`capture-start`).
            "capture_given_up": match crate::capture::bridge::given_up() {
                Some(given_up) => json!({
                    "rounds": given_up.rounds,
                    "key": given_up.message_key,
                }),
                None => Value::Null,
            },
            // Lane capture-port-range: the port the session is really on and the
            // window's first port, so the bar can say "moved to 17891 (17890 was
            // taken)" instead of silently showing a number nobody asked for.
            "capture_port": match stats.port {
                Some(port) => json!(port),
                None => Value::Null,
            },
            "capture_port_first": match stats.port_first {
                Some(port) => json!(port),
                None => Value::Null,
            },
            // Lane W17: `agent` / `run_console` / `log` / `denied` — the channel
            // capture is really on, and `capture_enhanced` the stored switch it
            // comes from.
            "capture_channel": capture_channel,
            "capture_enhanced": crate::capture::bridge::enhanced_enabled(),
            // API 1.21 `run.output`: the zero-configuration source. `state` is
            // `off` / `denied` / `failed` / `waiting` / `receiving`, and
            // `reason` the message key that explains a state that is not
            // feeding — the panel says why in words instead of erroring.
            "run_console": run_console_json(key),
            // The agent's own counters from its heartbeat (lane W2-1): the only
            // way to tell "hooks never fired" from "the agent stopped itself"
            // when the panel is empty while the socket is up.
            "agent_health": agent_health_json(),
            // E-16: `{notes: [...], hint: "..."}` — the cause notes and the
            // next step for the heartbeat above, decided and localised here.
            "agent_diag": agent_diag,
            // E-16: how many rows the project's own suppression rules took so
            // far (the reference's `log.diag.suppressed`). "Connected, events
            // arrived, list still empty" has exactly one cause the heartbeat
            // cannot see, and it used to take a trip to the rule list to find.
            "suppressedCount": suppress::rules().iter().map(|rule| rule.hits).sum::<u64>(),
        },
        // E-07: the count a template group needs before the list prints its
        // amber badge (the reference's `TEMPLATE_BADGE_MIN_COUNT = 3`). Lane
        // L-C owns the Rust-side constant; until it lands the page reads the
        // reference's 3 from its own default, so the two agree either way.
        "nPlusOneAmberMin": N_PLUS_ONE_AMBER_MIN,
        "sort": sort.token(),
        "slow_threshold_ms": slow_threshold_ms,
        // Lane L34: `logs.displayMode` / `log.showDuration`.
        "displayMode": display,
        "showDuration": show_duration,
        // T-对齐原版 W3-12: `log.timestampEnabled` drops the header's time
        // segment; `log.showMethodName` (off by default, like the reference)
        // gates the `Class#method` segment the page used to print unconditionally.
        "showTimestamp": timestamp_enabled,
        "showMethodName": show_method_name,
        // Lane L2: `logs.crud.style` (bar / background / off).
        "crudStyle": crud,
        // Lane W9: `logs.crud.select/insert/update/delete` as the row's type
        // colours. `create` / `drop` / `error` / `other` have no row on the
        // settings page, so the page keeps its own colours for those.
        "typeColors": type_colors,
        "labels": labels_json(),
    });
    // D-21 (T-对齐原版 W3-11): what "pause" means on this panel — the list is
    // frozen where it was, and the status line is not. While `paused`, the
    // rows and their counts are served from the frame the list was paused at,
    // so a reader who pauses to inspect a statement is not scrolled away from
    // it; everything else in this frame (the health segment, the capture
    // status, the history tab) is rebuilt fresh on every push, so "paused"
    // never means "blind". The store keeps capturing: the rows reappear the
    // moment the button is pressed again.
    if paused {
        let frozen = FROZEN_LIST.with(|cell| {
            let mut slot = cell.borrow_mut();
            match slot.clone() {
                Some(frozen) => Some(frozen),
                None => {
                    let rows = out["rows"].clone();
                    let counts = out["counts"].clone();
                    *slot = Some((rows, counts));
                    None
                }
            }
        });
        if let Some((rows, counts)) = frozen {
            out["rows"] = rows;
            out["counts"] = counts;
        }
    } else {
        FROZEN_LIST.with(|cell| *cell.borrow_mut() = None);
    }
    out
}

// The `(rows, counts)` pair a paused list is frozen at (D-21).
//
// One thread-local rather than a store field: it is a projection of the last
// push, not captured state — a restart rebuilds it, and nothing else reads it.
thread_local! {
    static FROZEN_LIST: std::cell::RefCell<Option<(Value, Value)>> =
        const { std::cell::RefCell::new(None) };
}

/// Posts the full state to the packaged page.
///
/// The tree and its JSON never stand side by side for the whole call: `build_state`
/// is serialised into one `String` and the `Value` is dropped **before**
/// [`host::post_view_message`] sees it, so the peak is "the tree, while it is
/// being written" and then "the string, while the host copies it" — not the sum
/// of both plus whatever the host adds on its own side. wasm memory never
/// shrinks, so every MiB this saves is a MiB the instance keeps for its two
/// indexes (see [`crate::mem`]).
///
/// The shape the page reads is unchanged: it receives the same JSON text as
/// before (the tests below parse that text through `state_of`).
///
/// Pushes the state of the project **this call serves**; the capture paths push
/// the project the socket or run belongs to through [`push_state_for`].
pub fn push_state() -> Result<(), Error> {
    push_state_for(&WaitKey::here())
}

/// Posts `key`'s project state to the packaged page.
///
/// The frame is a broadcast (`views.post-message` takes no window), so this can
/// be — and is — called from a call that serves another window: a drain of the
/// capture socket pushes the state of the project that dialled it, and the page
/// of that project is the one that applies the frame.
pub fn push_state_for(key: &WaitKey) -> Result<(), Error> {
    // Every push consumes the workbench's one-shot `replace_input`/`handoff`
    // flags, so a test that pushes without the lock steals another test's flag
    // and fails it later, somewhere else. This assert turns that into a
    // deterministic failure at the offending call (test builds only).
    #[cfg(test)]
    crate::views::assert_state_lock_held("log_panel::push_state");
    crate::mem::sample();
    // E-15 (T-对齐原版 W3-13): the throttled history snapshot. Every captured
    // row reaches the page through this push, so this is the one hook the panel
    // owns — `capture::bridge` is lane L-D's file. Throttled to one write per
    // 20 s, and content-hashed inside `save_history`, so a quiet session costs
    // one integer compare and writes nothing.
    history::auto_save_tick();
    // `serde_json::Error` has no `From` into the host's `Error`, and this push
    // has always been infallible apart from the host call itself (the previous
    // form was `(&state).to_string()`, which cannot fail). A `Value` built by
    // `json!` cannot fail to serialise either, so the impossible case becomes
    // the host's generic error instead of an `unwrap`.
    let body = serde_json::to_string(&build_state(key))
        .map_err(|error| Error::Invalid(error.to_string()))?;
    note_heap_after_push();
    host::post_view_message(VIEW_ID, &body)
}

/// The highest [`HEAP_WARN_TIERS`] tier a push has already reported.
static REPORTED_TIER: AtomicUsize = AtomicUsize::new(0);

/// The heap tiers that write one `Warn` line each: 96 / 144 / 192 MiB.
///
/// 96 MiB is a third of the host's ceiling — the point where the two indexes
/// plus this panel start to be a problem worth a line. 144 MiB is the plugin's
/// own [`crate::mem::BUDGET`]; 192 MiB leaves only a quarter of the heap for
/// the host boundary and one operation's temporaries. A tier is reported once
/// per process (the peak never comes back down: wasm pages are not returned),
/// so a push every 500 ms cannot flood the log.
const HEAP_WARN_TIERS: [usize; 3] = [96 * 1024 * 1024, 144 * 1024 * 1024, 192 * 1024 * 1024];

/// Samples the heap after the push's own allocations and reports the highest
/// tier crossed since the last push.
///
/// The line names the panel so a reader can tell which surface was growing:
/// `log_panel: heap 151.2 MiB peak 153.0 MiB (push)`.
fn note_heap_after_push() {
    let (now, peak) = crate::mem::reading();
    let tier = HEAP_WARN_TIERS
        .iter()
        .rposition(|&bound| peak >= bound)
        .map_or(0, |index| index + 1);
    if tier > REPORTED_TIER.load(Ordering::Relaxed)
        && REPORTED_TIER.swap(tier, Ordering::Relaxed) < tier
    {
        host::log(
            LogLevel::Warn,
            &format!(
                "log_panel: heap {:.1} MiB peak {:.1} MiB (push)",
                crate::mem::mib(now),
                crate::mem::mib(peak)
            ),
        );
    }
}

/// `logs.crud.*` as the page's per-type colours (`state.typeColors`).
///
/// The panel pushes only the four types the settings page owns; `create`,
/// `drop`, `error` and `other` keep the colours the page already has. A blank
/// value travels as `null`, which is the page's own signal to keep the theme
/// variable for that type.
fn type_colors_json() -> Value {
    let colors = settings::crud_colors();
    json!({
        "select": type_color(&colors.select),
        "insert": type_color(&colors.insert),
        "update": type_color(&colors.update),
        "delete": type_color(&colors.delete),
    })
}

/// One configured colour as the page's value: `null` for a blank row.
fn type_color(value: &str) -> Value {
    if value.is_empty() {
        Value::Null
    } else {
        json!(value)
    }
}

/// One row's call-stack frames, resolved for the hover layer (E-08 / E-08a).
///
/// Each entry is `{text, class, method, line, file, jump_line, jar_only}`:
///
/// - `text` is the frame as the agent wrote it (`类#方法:行`), so the page can
///   show the stack verbatim even for a frame this side cannot resolve;
/// - `file` / `jump_line` are the resolved target (`null` when there is none);
///   `jump_line` is **1-based** for the page, like the row's own `jump_line`;
/// - `jar_only` is E-08a's flag: the frame resolved to nothing in this project,
///   so its source lives in a JAR (or nowhere) and the page states
///   「无源码，不可跳转」instead of offering a click that does nothing.
///
/// An empty digest answers an empty list, so a console row's JSON is unchanged.
fn stack_frames_json(digest: &str, java: &indexer::JavaMethodIndex) -> Vec<Value> {
    if digest.trim().is_empty() {
        return Vec::new();
    }
    rows::stack_frames(digest)
        .into_iter()
        .map(|frame| {
            let target = rows::frame_target(&frame, java);
            // The frame's own 1-based line wins; the index's declaration line is
            // the fallback when the frame stated none (`0`/absent).
            let jump_line = if frame.line > 0 {
                Some(frame.line)
            } else {
                target.as_ref().map(|(_, line)| line + 1)
            };
            json!({
                "text": frame.class_method,
                "class": frame.class_name,
                "method": frame.method,
                "line": frame.line,
                "file": target.as_ref().map(|(file, _)| file.clone()),
                "jump_line": jump_line,
                "jar_only": target.is_none(),
            })
        })
        .collect()
}

/// The label map the page binds (see [`labels_base`] and [`labels_actions`]).
///
/// The two halves are separate `json!` objects because one object literal of
/// this size exceeds the macro's recursion limit; merging keeps the page's
/// single `labels` object.
fn labels_json() -> Value {
    let mut base = labels_base();
    for extra in [labels_actions(), labels_tabs(), labels_sheets()] {
        if let (Some(target), Value::Object(extra)) = (base.as_object_mut(), extra) {
            target.extend(extra);
        }
    }
    base
}

fn labels_base() -> Value {
    json!({
        "typesTitle": t("view.logs.filter.types_title"),
        "typesAll": t("view.logs.filter.all"),
        "typesNone": t("view.logs.filter.none"),
        "typesCountSuffix": t("view.logs.filter.count_suffix"),
        "selectAll": t("view.logs.filter.select_all"),
        "selectNone": t("view.logs.filter.select_none"),
        "slowOnly": t("view.logs.filter.slow_only"),
        "search": t("view.logs.filter.search"),
        // Row fragments (lane L32): the duration unit and the affected-row
        // suffix the reference prints as `12ms` and `(3 rows)`.
        "durationUnit": t("view.logs.row.duration_suffix"),
        "rowsSuffix": t("view.logs.row.rows_suffix"),
        // R-A / E-08 / E-08a / E-21: the call-stack hover layer's five strings.
        "stackTitle": t("view.logs.stack.title"),
        "stackHint": t("view.logs.stack.hint"),
        "stackJarOnly": t("view.logs.stack.jar_only"),
        "stackCandidates": t("view.logs.stack.candidates"),
        "stackCandidatesHint": t("view.logs.stack.candidates_hint"),
        // 页签过多时的「全部页签」入口（页读 `L.tabMore`，此前从没下发）。
        "tabMore": t("view.logs.tab.more"),
        // The page draws its own action row: a packaged view gets no host toolbar.
        "pause": t("view.logs.button.pause"),
        "resume": t("view.logs.button.resume"),
        "clear": t("view.logs.button.clear"),
        "copyAll": t("view.logs.button.copy"),
        "dedupe": t("view.logs.filter.dedupe"),
        "keywordPlaceholder": t("view.logs.filter.keyword"),
        "matchCase": t("view.logs.filter.match_case"),
        "matchCaseTitle": t("view.logs.filter.match_case_title"),
        "regex": t("view.logs.filter.regex"),
        "regexTitle": t("view.logs.filter.regex_title"),
        "hitsSuffix": t("view.logs.filter.hits_suffix"),
        "regexError": t("view.logs.filter.regex_error"),
        "slowPrefix": t("view.logs.slow_prefix"),
        "empty": t("view.logs.empty"),
        // Lane A: the reference's empty state is a two-line guidance block in
        // the platform's muted `StatusText` ink (`log.panel.empty`), not a
        // one-line note.
        "emptyHint": t("view.logs.empty.hint"),
        // B-18: the empty state's action row. Three entries, three real paths
        // into data — none of them is a hint dressed as a button.
        "emptyActionCapture": t("view.logs.empty.action_capture"),
        "emptyActionLogToSql": t("view.logs.empty.action_log_to_sql"),
        "emptyActionCopyExample": t("view.logs.empty.action_copy_example"),
        "paused": t("view.logs.paused"),
        "statusConsolePrefix": t("view.logs.status.console_prefix"),
        "statusConsoleSuffix": t("view.logs.status.console_suffix"),
        "statusAgentOff": t("view.logs.status.agent_off"),
        // Lane A: the status line names a refused capture start while the
        // plugin keeps dialling; `{port}` is filled in by the page.
        "statusCaptureWaiting": t("view.logs.status.capture_waiting"),
        "statusCapturePaused": t("view.logs.status.capture_paused"),
        "statusCaptureGivenUp": t("view.logs.status.capture_given_up"),
        "statusCaptureRestart": t("view.logs.status.capture_restart"),
        // Lane capture-retry-backoff: the tier the retry ladder is on, appended
        // to the sentence above; `{secs}` is filled in by the page.
        "statusCaptureRetryNext": t("view.logs.status.capture_retry_next"),
        // Lane capture-port-range: the two window states — a session on a
        // neighbour of the pinned port, and the whole window walked.
        "statusCaptureShifted": t("view.logs.status.capture_shifted"),
        "statusCaptureFellBack": t("view.logs.status.capture_fell_back"),
        "statusCaptureExhausted": t("view.logs.status.capture_exhausted"),
        "statusCaptureWindowIdle": t("view.logs.status.capture_window_idle"),
        // B2: appended to both range sentences when the scan also tried the
        // port the agent's manifest pins, which is outside the setting's window.
        // `{port}` is filled in by the page.
        "statusCaptureFallback": t("view.logs.status.capture_fallback"),
        // A4: the reason an automatic start skipped its round, in the user's
        // language. The bar used to fall through to the generic "waiting for the
        // target application" while the only sentence carrying the reason was
        // the English machine string in `lastError`.
        "statusCaptureBudget": t("capture.start.budget"),
        // H7: a listener that upgraded but never said HELLO. The bar names the
        // port and says it is not ours; it does not claim the whole window is
        // taken or that nothing is listening.
        "statusCaptureNotOurAgent": t("view.logs.status.capture_not_our_agent"),
        // P16: the gear's answer while the host builds the settings window
        // (the first build in a process can take seconds on the platform side).
        "settingsOpening": t("view.logs.settings.opening"),
        // Lane W17: the current-channel segment. `denied` is a state of its own
        // so the bar can never read "enhanced: on" without the grant.
        "statusChannelAgent": t("view.logs.status.channel_agent"),
        "statusChannelLog": t("view.logs.status.channel_log"),
        "statusChannelDenied": t("view.logs.status.channel_denied"),
        "statusChannelAction": t("view.logs.status.channel_action"),
        // API 1.21: the third source. `run.output` reads the Run console, so the
        // user does not have to export a logback file or install the agent.
        "statusChannelRunConsole": t("view.logs.status.channel_run_console"),
        // Why the console is not feeding, in the same words the Output tab uses
        // (a refused grant, a failed subscription, and the trusted-project
        // caveat the host never reports).
        "runConsoleDenied": t("capture.run.denied"),
        "runConsoleFailed": t("capture.run.failed"),
        "runConsoleWaiting": t("capture.run.waiting"),
        "runConsoleReceiving": t("capture.run.receiving"),
        // Lane capture-auto-on-run: the console is subscribed but gated — the
        // capture button is off, so nothing reaches the list.
        "runConsoleGated": t("capture.run.gated"),
        // And why the automatic start cannot fire without it.
        "runConsoleNoRunSignal": t("capture.run.no_run_signal"),
        // Lane W17: the optimistic label the page paints on click.
        "captureConnecting": t("view.logs.button.capture_connecting"),
        "statusAgentEventsPrefix": t("view.logs.status.agent_events_prefix"),
        // Why the enhanced channel is empty while the socket is up: the agent's
        // heartbeat counters (lane W2-1).
        "statusAgentGate": t("view.logs.status.agent_gate"),
        "statusAgentNoHooks": t("view.logs.status.agent_no_hooks"),
        "statusAgentIdle": t("view.logs.status.agent_idle"),
        // E-16: the notes the page appends itself — the suppression count and
        // lane L-D's optional heartbeat counters, which the host's verdict
        // cannot see until those keys reach `AgentHealth`. The causes the
        // counters already prove are localised in `health_notes` instead.
        "diagAttachUnregistered": t("view.logs.diag.attach_unregistered"),
        "diagBlind": t("view.logs.diag.blind"),
        "diagNestStale": t("view.logs.diag.nest_stale"),
        "diagAssembleFailed": t("view.logs.diag.assemble_failed"),
        "diagSuppressed": t("view.logs.diag.suppressed"),
        // B-14: the diagnosis segment's counter template. `{weavable}`,
        // `{woven}`, `{failed}`, `{matched}`, `{unmodifiable}`, `{gate}` and
        // `{dropped}` are filled by the page from `status.agent_health`.
        "statusHealthWhy": t("view.logs.status.health_why"),
        "totalPrefix": t("view.logs.status.total_prefix"),
        "totalSuffix": t("view.logs.status.total_suffix"),
        "truncatedPrefix": t("view.logs.status.truncated_prefix"),
        // The 8 MiB buffer's own cap (`counts.bufferTruncated`): the page states
        // it when the oldest lines were dropped even though the row count is
        // under `logs.pageSize`, so a 12 MB log no longer looks complete.
        "bufferTruncated": t("view.logs.status.buffer_truncated"),
        // D3: the truncation segment's suffix while `counts.capScope` is
        // `project` — the page states where the cap came from.
        "capProject": t("view.logs.status.cap_project"),
        "nPlusOne": t("view.logs.badge.n_plus_one_suspect"),
        // B-15: the N+1 summary strip's "back to all" entry. The strip's own
        // wording travels ready-made in `nPlusOne.text`.
        "n1Back": t("view.logs.n1.back"),
        "n1Expand": t("view.logs.n1.expand"),
        // E-05: the ShardingSphere `Actual SQL:` note's own label.
        "actualSql": t("view.logs.row.actual_sql"),
        "dedupeBadgePrefix": t("view.logs.badge.dedupe_prefix"),
        "groupBadgePrefix": t("view.logs.badge.group_prefix"),
        "menuCopySql": t("view.logs.menu.copy_sql"),
        // E-11: the 14th row action — copy the statement in one of the three
        // display shapes (single / keyword wrap / formatted).
        "menuCopySqlMode": t("view.logs.menu.copy_sql_mode"),
        "copyModeSingle": t("view.logs.copy_mode.single"),
        "copyModeKeywordWrap": t("view.logs.copy_mode.keyword_wrap"),
        "copyModeFormatted": t("view.logs.copy_mode.formatted"),
        "menuCopyTime": t("view.logs.menu.copy_time"),
        "menuExport": t("view.logs.menu.export"),
        // B-13: the shapes the export entry offers. The labels live here
        // so the popup is translated with the rest of the page. E-17 added
        // `tsv` / `txt`, the two the reference's menu has on top.
        "exportTitle": t("view.logs.export.menu"),
        "exportSql": t("view.logs.export.sql"),
        "exportCsv": t("view.logs.export.csv"),
        "exportTsv": t("view.logs.export.tsv"),
        "exportTxt": t("view.logs.export.txt"),
        "exportMd": t("view.logs.export.md"),
        "exportJson": t("view.logs.export.json"),
        // Row actions (lane L28).
        "menuJumpJava": t("view.logs.menu.jump_java"),
        "menuJumpXml": t("view.logs.menu.jump_xml"),
        "menuFocusMethod": t("view.logs.menu.focus_method"),
        "menuFocusRequest": t("view.logs.menu.focus_request"),
        "menuFocusTemplate": t("view.logs.menu.focus_template"),
        "menuDelete": t("view.logs.menu.delete"),
        "menuBlockMethod": t("view.logs.menu.block_method"),
        "menuSuppress": t("view.logs.menu.suppress"),
        // Lane L32: the two "发送到" hand-offs into the input tabs.
        "menuSendSqlToJava": t("view.logs.menu.send_sql_to_java"),
        "menuSendLogToSql": t("view.logs.menu.send_log_to_sql"),
        "focusMethodPrefix": t("view.logs.focus.method_prefix"),
        "focusRequestPrefix": t("view.logs.focus.request_prefix"),
        "focusTemplatePrefix": t("view.logs.focus.template_prefix"),
        "focusClear": t("view.logs.focus.clear"),
        "blockedPrefix": t("view.logs.blocked.prefix"),
        "blockedClear": t("view.logs.blocked.clear"),
        "typeSelect": t("view.logs.type.select"),
        "typeInsert": t("view.logs.type.insert"),
        "typeUpdate": t("view.logs.type.update"),
        "typeDelete": t("view.logs.type.delete"),
        "typeCreate": t("view.logs.type.create"),
        "typeDrop": t("view.logs.type.drop"),
    })
}

/// In-panel sheets and the phrase badges (lane L2), split out for the same
/// macro-budget reason as [`labels_tabs`]: the settings/community/help
/// overlays and the `同结构 N 条` phrase added enough entries to outgrow one
/// `json!` call.
fn labels_sheets() -> Value {
    json!({
        // The reference prints the template count as a phrase (`同结构 N 条`),
        // with `{n}` filled by the page.
        "groupBadge": t("view.logs.badge.group"),
        // Help and community are the two in-panel sheets left; the gear opens
        // the plugin's own settings page through the host (API 1.19), so no
        // settings labels travel with the state any more.
        "sheetClose": t("view.logs.sheet.close"),
        "helpTitle": t("view.logs.help.title"),
        "helpSearch": t("view.logs.help.search"),
        "helpTab": t("view.logs.help.tab"),
        "helpDblclick": t("view.logs.help.dblclick"),
        "helpMenu": t("view.logs.help.menu"),
        "helpScroll": t("view.logs.help.scroll"),
        "helpSort": t("view.logs.help.sort"),
        "helpBlocked": t("view.logs.help.blocked"),
        "communityAuthor": t("view.logs.community.author"),
        "communityAuthorDesc": t("view.logs.community.author_desc"),
        "communityGroup": t("view.logs.community.group"),
        "communityGroupDesc": t("view.logs.community.group_desc"),
    })
}

/// The seven sort options in the reference's `sortOptions()` order.
fn sort_option_labels() -> Value {
    Value::Array(
        SortMode::ALL
            .iter()
            .map(|mode| json!({ "token": mode.token(), "label": sort_label(*mode) }))
            .collect(),
    )
}

/// One sort-mode label (`log.sort.*` in the reference bundle).
fn sort_label(mode: SortMode) -> String {
    let key = match mode {
        SortMode::TimeAsc => "view.logs.sort.time_asc",
        SortMode::TimeDesc => "view.logs.sort.time_desc",
        SortMode::DurationAsc => "view.logs.sort.duration_asc",
        SortMode::DurationDesc => "view.logs.sort.duration_desc",
        SortMode::Sequence => "view.logs.sort.sequence",
        SortMode::Structure => "view.logs.sort.structure",
        SortMode::Database => "view.logs.sort.database",
    };
    t(key)
}

/// Tab strip and per-tab captions (lanes L22/L23), split out of
/// [`labels_base`] so no single `json!` call outgrows the macro's recursion
/// budget — the merge in [`labels_json`] puts every entry in one object.
fn labels_tabs() -> Value {
    json!({
        // Tabs (lane L22).
        "tabLogs": t("view.logs.tab.logs"),
        "tabLogToSql": t("view.logs.tab.log_to_sql"),
        "tabSqlToJava": t("view.logs.tab.sql_to_java"),
        "tabHistory": t("view.logs.tab.history"),
        // Fifth tab, the preview workbench (lane L23).
        "tabPreview": t("view.logs.tab.preview"),
        // Docked quick preview under the log list (lane L32): the reference's
        // three `log.dockedPreview.*` status texts plus its restore label.
        "dockedEmpty": t("view.logs.docked.empty"),
        "dockedTitle": t("view.logs.docked.title"),
        "dockedPinned": t("view.logs.docked.pinned"),
        "dockedRestore": t("view.logs.docked.restore"),
        // The two input tabs (lane L33): each is a standalone pane with an
        // input editor on top, a result editor below and a status line.
        "tabLogToSqlConvert": t("view.logs.tab.log_to_sql.convert"),
        "tabLogToSqlReadClipboard": t("view.logs.tab.log_to_sql.read_clipboard"),
        "tabLogToSqlClearInput": t("view.logs.tab.log_to_sql.clear_input"),
        "tabLogToSqlHintInput": t("view.logs.tab.log_to_sql.hint_input"),
        "tabLogToSqlHintResult": t("view.logs.tab.log_to_sql.hint_result"),
        "tabLogToSqlCopy": t("view.logs.tab.log_to_sql.copy"),
        "tabLogToSqlToggleFormat": t("view.logs.tab.log_to_sql.toggle_format"),
        "tabLogToSqlClearResult": t("view.logs.tab.log_to_sql.clear_result"),
        "tabLogToSqlEmpty": t("view.logs.tab.log_to_sql.empty"),
        "tabLogToSqlNoEntry": t("view.logs.tab.log_to_sql.no_entry"),
        "tabLogToSqlConverted": t("view.logs.tab.log_to_sql.converted"),
        "tabLogToSqlUnresolved": t("view.logs.tab.log_to_sql.unresolved"),
        "tabLogToSqlCopied": t("view.logs.tab.log_to_sql.copied"),
        "tabSqlToJavaConvert": t("view.logs.tab.sql_to_java.convert"),
        "tabSqlToJavaFormat": t("view.logs.tab.sql_to_java.format"),
        "tabSqlToJavaClearInput": t("view.logs.tab.sql_to_java.clear_input"),
        "tabSqlToJavaHintInput": t("view.logs.tab.sql_to_java.hint_input"),
        "tabSqlToJavaHintResult": t("view.logs.tab.sql_to_java.hint_result"),
        "tabSqlToJavaCopy": t("view.logs.tab.sql_to_java.copy"),
        "tabSqlToJavaClearResult": t("view.logs.tab.sql_to_java.clear_result"),
        "tabSqlToJavaFormatLabel": t("view.logs.tab.sql_to_java.format_label"),
        "tabSqlToJavaFormatLambda": t("view.logs.tab.sql_to_java.format_lambda"),
        "tabSqlToJavaFormatString": t("view.logs.tab.sql_to_java.format_string"),
        "tabSqlToJavaEntityLabel": t("view.logs.tab.sql_to_java.entity_label"),
        "tabSqlToJavaEntityHint": t("view.logs.tab.sql_to_java.entity_hint"),
        "tabSqlToJavaCallerLabel": t("view.logs.tab.sql_to_java.caller_label"),
        "tabSqlToJavaCallerHint": t("view.logs.tab.sql_to_java.caller_hint"),
        "tabSqlToJavaReturnLabel": t("view.logs.tab.sql_to_java.return_label"),
        "tabSqlToJavaReturnHint": t("view.logs.tab.sql_to_java.return_hint"),
        "tabSqlToJavaEmpty": t("view.logs.tab.sql_to_java.empty"),
        "tabSqlToJavaGenerated": t("view.logs.tab.sql_to_java.generated"),
        "tabSqlToJavaFixedLambda": t("view.logs.tab.sql_to_java.fixed_lambda"),
        "tabSqlToJavaNoCode": t("view.logs.tab.sql_to_java.no_code"),
        "tabSqlToJavaCopied": t("view.logs.tab.sql_to_java.copied"),
        "tabHistoryKeyword": t("view.logs.tab.history.keyword"),
        "tabHistorySearch": t("view.logs.tab.history.search"),
        "tabHistoryEmpty": t("view.logs.tab.history.empty"),
        "tabHistoryNoMatch": t("view.logs.tab.history.no_match"),
        "tabHistoryCountSuffix": t("view.logs.tab.history.count_suffix"),
        "tabHistorySource": t("view.logs.tab.history.source"),
        "tabHistoryTruncated": t("view.logs.tab.history.truncated"),
        "tabHistoryFilesEmpty": t("view.logs.tab.history.files_empty"),
        "tabHistoryEntriesEmpty": t("view.logs.tab.history.entries_empty"),
        "tabHistorySearchFiles": t("view.logs.tab.history.search_files"),
        "tabHistorySearchEntries": t("view.logs.tab.history.search_entries"),
        "tabHistoryFileCountSuffix": t("view.logs.tab.history.file_count_suffix"),
        "tabHistoryFilesCountSuffix": t("view.logs.tab.history.files_count_suffix"),
        "tabHistoryBack": t("view.logs.tab.history.back"),
        "tabHistoryRefresh": t("view.logs.tab.history.refresh"),
        "tabHistoryScrollEnd": t("view.logs.tab.history.scroll_end"),
        "tabHistoryPreviewToggle": t("view.logs.tab.history.preview_toggle"),
        "tabHistoryPreviewEmpty": t("view.logs.tab.history.preview_empty"),
        "tabHistoryCopy": t("view.logs.tab.history.copy"),
        "tabHistoryJumpJava": t("view.logs.tab.history.jump_java"),
        "tabHistoryJumpXml": t("view.logs.tab.history.jump_xml"),
        "tabHistoryOpenPreview": t("view.logs.tab.history.open_preview"),
        // E-13: the four history row actions added on top (compare / export /
        // copy time / focus by template), and the compare pane's own words.
        "tabHistoryCompare": t("view.logs.tab.history.compare"),
        "tabHistoryExport": t("view.logs.tab.history.export"),
        "tabHistoryCopyTime": t("view.logs.tab.history.copy_time"),
        "tabHistoryFocusTemplate": t("view.logs.tab.history.focus_template"),
        "tabHistoryCompareSame": t("view.logs.tab.history.compare_same"),
        "tabHistoryCompareDiff": t("view.logs.tab.history.compare_diff"),
        "tabHistoryFocusChip": t("view.logs.tab.history.focus_chip"),
        "tabHistoryExportEmpty": t("view.logs.tab.history.export_empty"),
    })
}

/// Toolbar actions and interactions (lane L26).
fn labels_actions() -> Value {
    json!({
        "captureStart": t("view.logs.button.capture_start"),
        "captureStop": t("view.logs.button.capture_stop"),
        // Lane capture-button: the stop's own frame, painted before the host
        // answers (see `stopOptimistically` in `web/log-panel.html`).
        "captureStopping": t("view.logs.button.capture_stopping"),
        "scrollEnd": t("view.logs.button.scroll_end"),
        // Sort menu (lane A): the reference's seven `sortOptions()` entries in
        // menu order, and the `Sort: <current mode>` tooltip prefix. The page
        // builds the popup from this list, so the order and the wording have a
        // single source on the host side.
        "sortLabel": t("view.logs.sort.label"),
        "sortOptions": sort_option_labels(),
        "blocked": t("view.logs.button.blocked"),
        "blockedTitle": t("view.logs.blocked.title"),
        "blockedEmpty": t("view.logs.blocked.empty"),
        // Lane E: the eye-off toolbar action now opens the suppression-rule
        // manager (the reference's fifth action), so its tooltip names that.
        "manageSuppress": t("view.suppress.manage"),
        "settings": t("view.logs.button.settings"),
        "menuSettingsPage": t("view.logs.menu.settings_page"),
        "help": t("view.logs.button.help"),
        // Lane L32: the two toolbar entries the reference has and this build
        // gained — quick preview and the community page.
        "preview": t("view.logs.button.preview"),
        "community": t("view.logs.button.community"),
        "followOn": t("view.logs.status.follow_on"),
        "followOff": t("view.logs.status.follow_off"),
        "groupExpand": t("view.logs.group.expand"),
        "groupCollapse": t("view.logs.group.collapse"),
    })
}

// ---------------------------------------------------------------------------
// Rendering (toolbar + status chrome; the body is the packaged page)
// ---------------------------------------------------------------------------

/// Builds the panel view for a `web =` view.
///
/// The page is the body **and** the chrome: it draws the reference's action row,
/// its footer and its status line itself. The host renders `View::toolbar` as a
/// separate strip above the body (`features/plugins/views/PluginView.tsx`), so
/// anything pushed here appears *in addition to* the page's own controls —
/// that is what put a stray second row above the panel. The one-shot state push
/// stays: the live capture path (`refresh_view`) has no other way to reach the
/// page.
pub fn render_panel() -> View {
    // D-21: the push happens whether or not refresh is paused. A paused list
    // serves the rows it froze at (`build_state`), while the status line — the
    // health segment, the capture state — keeps updating; skipping the push
    // outright made "paused" indistinguishable from "the channel died".
    let _ = push_state();
    View::new(Body::Html(String::new()))
}

// ---------------------------------------------------------------------------
// Events
// ---------------------------------------------------------------------------

/// Handles toolbar buttons and messages posted by the packaged page.
pub fn handle_panel_event(event: ViewEvent, ctx: &Invocation) -> Result<(), Error> {
    match event {
        ViewEvent::Button(id) if id == "toggle-pause" => {
            toggle_pause();
            let _ = push_state();
            host::refresh_view(VIEW_ID);
        }
        ViewEvent::Button(id) if id == "clear" => {
            clear();
            let _ = push_state();
            host::refresh_view(VIEW_ID);
        }
        ViewEvent::Button(id) if id == "copy-all" => {
            host::copy_to_clipboard(&all_sql())?;
        }
        ViewEvent::Message(text) => handle_message(&text, ctx)?,
        _ => {}
    }
    Ok(())
}
/// The plugin's half of the window handshake (lane multiwindow-isolation).
///
/// The isolation has two halves and this is the second one. Keying the stores
/// per project stops a row from landing in another project's list, but a state
/// frame is still a **broadcast**: `views.post-message` (`wit/views.wit:198`)
/// takes a view id and a message and no window, and the host's
/// `PluginRuntime::post_view_message` fans it out to every subscriber
/// (`None => subs.retain(…)`). So every window's page receives every push, and
/// the plugin cannot address one of them.
///
/// The way out is for the page to know **which project it is** and drop what is
/// not its own. It cannot read that itself — a packaged page has no host API for
/// "which project is this window" — so it asks: its `ready` carries a random
/// token, and this answers with the root of the project the call serves, echoing
/// the token so that only the page which asked accepts the answer (the other
/// windows receive it too, and must not adopt a stranger's root).
///
/// The root travels **normalised** ([`WaitKey::as_str`]) — the same string
/// `state.projectRoot` carries — so the two are comparable by construction.
/// A call that serves no window answers the empty root, which is the honest
/// "no project" and matches the empty root of such a frame.
fn post_identify(token: &str, key: &WaitKey) -> Result<(), Error> {
    let body = json!({
        "op": "identify",
        "token": token,
        "projectRoot": key.as_str(),
    })
    .to_string();
    host::post_view_message(VIEW_ID, &body)
}

fn handle_message(text: &str, ctx: &Invocation) -> Result<(), Error> {
    let message: Value =
        serde_json::from_str(text).map_err(|error| Error::Invalid(error.to_string()))?;
    let op = message
        .get("op")
        .and_then(|value| value.as_str())
        .unwrap_or("");
    // History storage is keyed by project; every history op states which
    // project it belongs to before touching storage.
    if op.starts_with("history") {
        history::set_history_scope(ctx);
    }
    // Suppression rules are per project too (lane E): point the rule store at
    // this window's project before any op reads or writes it.
    suppress::set_scope(ctx);
    // One arm per op; the work itself lives in the submodule named on the right
    // (lane W2-0), so a later lane edits that file without touching the
    // dispatch.
    match op {
        // The packaged page asks for the state once its script is ready.
        // Lane L1: it is also the point where a retry beat that died with its
        // window is re-armed (see `capture::retry::ensure_armed`).
        //
        // Lane capture-rearm: `ready` is *also* the plugin's only proof that the
        // view connection was rebuilt, because the host has no callback for it
        // (`EventKind` and `ViewEvent` in API 1.21 carry no view-lifecycle
        // variant) and a reload takes the capture socket down with the webview.
        // The page posts this once per load over the new connection, so receiving
        // it means the connection works; the re-arm then decides from the user's
        // standing intent whether capture comes back. It runs **before** the push
        // so the frame the page repaints from already carries the new session.
        "ready" | "page" => {
            // Lane multiwindow-isolation: the page learns **which project it is**
            // before it sees a state frame, because a push is a broadcast and
            // every window's page receives it (see `post_identify`). The token
            // is the page's own random string, echoed so only the page that
            // asked claims the answer.
            let key = WaitKey::here();
            let token = message.get("token").and_then(Value::as_str).unwrap_or("");
            let _ = post_identify(token, &key);
            crate::capture::retry::ensure_armed();
            // W2-14: a webview reload drops the host's timers, so the follow beat
            // that catches an opened log up dies with it. `ready` is the one proof
            // the page is back; re-arm a beat that was lost (a fresh one is left
            // alone).
            crate::capture::follow::ensure_armed(ctx);
            crate::commands::capture_start::rearm_after_view_rebuild(ctx);
            let _ = push_state_for(&key);
            // The page only runs when the tool window is on screen, so this is
            // also "the user is looking at the panel": clear the unseen-SQL badge
            // (API 1.21, `views.set-badge`).
            crate::views::badge::panel_shown();
        }
        // Tool-window visibility from the page's own `visibilitychange`
        // (`web/log-panel.html`): the badge counts only what arrives off screen.
        "panel-visible" => crate::views::badge::panel_shown(),
        "panel-hidden" => crate::views::badge::panel_hidden(),
        "filter" => logs::filter(&message)?,
        "toggle-pause" => logs::toggle_pause_op()?,
        "clear" => logs::clear_op()?,
        "copy-all" => logs::copy_all()?,
        "copy-line" => logs::copy_line(&message)?,
        // E-11: "copy SQL by display mode" — `single` / `keyword_wrap` /
        // `formatted`, through the list's own transform.
        "copy-line-mode" => logs::copy_line_mode(&message)?,
        "copy-time" => logs::copy_time(&message)?,
        // B-18: the empty state's "copy a sample log" entry — the third path
        // into data that costs no permission at all.
        "copy-example" => logs::copy_example()?,
        // B-13: `format` picks one of the four shapes (`sql` / `csv` / `md` /
        // `json`); the host builds the text and the page saves it through the
        // platform's dialog. `export-output` is the fallback a page without
        // `window.openidea.saveFile` uses, and `export-done` is the page's
        // report after the dialog closed.
        "export" => logs::export(&message)?,
        "export-output" => logs::export_output()?,
        "export-done" => logs::export_done(&message)?,
        "open-line" => logs::open_line(&message, ctx)?,
        // Tab strip: the page reports the tab it now shows, which closes a
        // pending "switch to the preview tab" request and any pending
        // "send to a tab" hand-off (lane L32).
        "tab" => {
            crate::views::workbench::note_page_tab();
            store().send_to_tab = None;
            // Lane L34: reporting the tab is also the point where a hand-off
            // (open-workbench / open-line / history-open / preview-sql) has
            // landed, so `render.formatOnPreview` is applied here. A changed
            // model needs its own push: the page is already showing the tab and
            // would otherwise keep the unformatted statement.
            if crate::views::workbench::format_handoff_sql() {
                let _ = push_state();
            }
        }
        // Lane L32: "发送到 SQL→Java" / "发送到 日志→SQL" (see `tabs`).
        "send-to-tab" => tabs::send_to_tab(&message)?,
        // "Log → SQL" tab (lane L33): the tab's own input pane converts the
        // pasted log text; the list's selection plays no part any more.
        "log-to-sql-convert" => tabs::log_to_sql_convert(&message)?,
        "log-to-sql-clear" => tabs::log_to_sql_clear()?,
        "log-to-sql-read-clipboard" => tabs::log_to_sql_read_clipboard()?,
        // "SQL → Java" tab (lane L33): the input and the option row come from
        // the page, the conversion is the `sqlv_reverse_sql` handler.
        "sql-to-java-convert" => tabs::sql_to_java_convert(&message)?,
        "sql-to-java-format" => tabs::sql_to_java_format(&message)?,
        "sql-to-java-clear" => tabs::sql_to_java_clear()?,
        // Copy from either tab's result pane (see `tabs::copy_text`).
        "copy-text" => tabs::copy_text(&message)?,
        // "SQL history": a file list, then the statements of the opened file.
        "history-list" => history::list()?,
        "history-open-file" => history::open_file(&message)?,
        "history-back" => history::back()?,
        "history-refresh" => history::refresh()?,
        "history" => history::run(&message)?,
        "history-open" => history::open(&message, ctx)?,
        "history-copy" => history::copy(&message)?,
        // E-13: the four history row actions the reference's history list has
        // on top of copy / preview / jump (HistorySqlLogPanel.kt:933-1155).
        "history-copy-time" => history::copy_time(&message)?,
        "history-compare" => history::compare(&message)?,
        "history-export" => history::export(&message)?,
        "history-focus-template" => history::focus_template(&message)?,
        // Both jumps carry `ctx`: a miss in the index is retried from disk
        // (`indexer::locate`), and only a miss that survives that is reported
        // (lane P28).
        "history-jump-java" => history::jump_java(&message, ctx)?,
        "history-jump-xml" => history::jump_xml(&message, ctx)?,
        "history-preview" => history::preview(&message)?,
        "history-preview-toggle" => history::preview_toggle(&message)?,
        // Row actions (lane L28): jump to the method / to the mapper XML, drop
        // the line, block the method. Each is a no-op when the row does not
        // state the dimension — the page disables those items, the host never
        // guesses a target. The two jumps also carry `ctx` (lane P28): the
        // index miss is retried from disk, and a miss that survives it is
        // stated in Output instead of doing nothing.
        "jump-java" => logs::jump_java_op(&message, ctx)?,
        "jump-xml" => logs::jump_xml_op(&message, ctx)?,
        // E-08 / E-21: one frame of the row's call stack, and one of the
        // agent's source candidates. Both carry `ctx` (a miss is retried from
        // disk) and both re-read the target from the row's own facts: the page
        // never names a file.
        "jump-frame" => logs::jump_frame_op(&message, ctx)?,
        "jump-candidate" => logs::jump_candidate_op(&message, ctx)?,
        "delete-line" => logs::delete_line(&message)?,
        "block-method" => logs::block_method(&message)?,
        // The reference's row action of the same name: a rule from the row's
        // own text, no dialog round-trip (lane E deferred it; added 2026-11-27
        // when a rule pasted by hand failed to hide its own row).
        "suppress-sql" => logs::suppress_sql(&message)?,
        "clear-blocked" => logs::clear_blocked()?,
        // The eye-off toolbar action (the reference's fifth action,
        // `ManageSuppressAction`) opens the suppression-rule manager (lane E).
        // A dialog is revealed from a command or a view event — this is one.
        "manage-suppress" => logs::manage_suppress(ctx)?,
        // Capture controls (lane L26): the toolbar buttons forward to the
        // existing commands, which write their own Output lines (connected /
        // already connected / the failure reason); the panel only refreshes the
        // state so the status line follows the connection.
        // Lane W17: the empty state's entry names the channel it wants
        // (`channel: "agent"`); the toolbar and the palette keep the setting.
        "capture-start" => logs::capture_start(ctx, &message)?,
        // The page's 「去授权」 entry: the same command the refusal notification
        // carries, reachable from the status bar where the user was told.
        "open-permissions" => logs::open_permissions()?,
        "capture-stop" => logs::capture_stop(ctx)?,
        // `capture-retry` is gone (lane L1): the ladder is the host's own
        // `schedule` beat now (`capture::retry`), so the page has nothing to
        // tick. A refused start's next dial is an `Event::Timer`, not an op.
        // The page also ticks this while capture is on: the host's
        // `websocket-ready` fires per arriving frame, so a wake lost while the
        // plugin was idle would leave staged frames unread. The 500 ms stays
        // (plan §四): the frame wake is the real path and this is the fallback,
        // so switching it to `schedule` would spend one of the 16 pending timers
        // permanently for nothing. It is also a cheap place to notice a retry
        // beat that died with its window.
        "capture-poll" => {
            crate::capture::retry::ensure_armed();
            logs::capture_poll()?;
        }
        // Lane V15: the page asks for a fresh frame when the wait it is showing
        // outlived its own retry beat (a plugin restart clears the host's
        // waiting table without pushing anything). Answering with the current
        // state is the whole fix: a restarted host has no wait, so the same
        // frame that says "nothing is waiting" clears the bar's stale
        // 「10 秒后重试」. `WaitKey::here()` resolves to the calling window's
        // project, so the reply matches the page's own `projectRoot`.
        "refresh-state" => {
            let _ = push_state_for(&WaitKey::here());
        }
        // Follow (lane L26): the page reports a flip when the user scrolls
        // away from the bottom; "scroll to bottom" restores it.
        "follow" => logs::follow(&message)?,
        "scroll-end" => logs::scroll_end()?,
        // Display order (lane A): the page's sort popup posts one of the seven
        // tokens; an unknown or legacy token is ignored rather than guessed.
        "sort" => logs::sort(&message)?,
        // Group expansion (lane L26): the ⨉N / ×N badges toggle their group.
        "toggle-group" => logs::toggle_group_op(&message)?,
        // B-15: the `⨉N` badge's summary strip (open by key, or `clear`).
        "n-plus-one-summary" => logs::n_plus_one_summary(&message)?,
        // The platform has no API to open the settings page, so the button
        // points the user there through a notification and the Output channel
        // instead of doing nothing.
        "settings" => logs::settings()?,
        // Help: a one-screen shortcut/interaction cheat sheet in the Output
        // channel.
        "help" => logs::help()?,
        // Community (L32): the toolbar's 交流群 entry, pointed at the project's
        // community page instead of doing nothing.
        "community" => logs::community()?,
        // The preview tab (lane L23): the page prefixes its ops so they cannot
        // collide with this panel's own `clear` / `export` / `copy`; the model
        // and the op handling stay in `views::workbench`, the push is this
        // panel's state.
        _ if op.starts_with("preview") => tabs::preview_message(&message, ctx)?,
        _ => {}
    }
    Ok(())
}

pub(super) fn message_line(message: &Value) -> Option<usize> {
    message
        .get("line")
        .and_then(|value| value.as_u64())
        .map(|line| line as usize)
}

// ---------------------------------------------------------------------------
// Small utilities
// ---------------------------------------------------------------------------

/// The logger-derived provenance of one log row (lane W43).
///
/// The preview's 出处 cell prints `类名#方法`, and that pair lives in the
/// panel's parsed sources rather than in the row's [`crate::core::log::LogEntry`].
/// The workbench asks here instead of re-parsing the buffer, and a row that
/// stated no logger answers `None` (the cell then stays hidden rather than
/// showing a guessed name).
pub(crate) fn source_ref(line_no: usize) -> Option<crate::core::log::SourceRef> {
    let mut state = state::store();
    state::ensure_parsed(&mut state);
    state.sources.source(line_no).cloned()
}

/// The URL-inferred rendering dialect of the statement at `line_no`, when its
/// captured event named one (T-SqlLogDbTypeBadge). `None` keeps the configured
/// dialect — the same fallback the list formatter uses, so a row's header badge
/// and its double-click preview can never disagree.
pub(crate) fn row_dialect(line_no: usize) -> Option<String> {
    let state = state::store();
    state
        .row_db
        .get(line_no)
        .map(|badge| badge.dialect.clone())
        .filter(|dialect| !dialect.is_empty())
}

/// `now` in milliseconds since the Unix epoch (WASI clocks on wasm).
pub fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|duration| duration.as_millis() as u64)
        .unwrap_or(0)
}

/// `YYYY-MM-DD HH:MM:SS.mmm` UTC for an epoch timestamp. Logs rarely carry a
/// zone; the panel shows the raw wall clock rather than guessing one. The
/// `build-info` command renders its stamp with the same helper, so both show
/// one clock.
pub(crate) fn format_epoch_ms(ms: i64) -> String {
    let seconds = ms.div_euclid(1000);
    let millis = ms.rem_euclid(1000);
    let days = seconds.div_euclid(86_400);
    let seconds_of_day = seconds.rem_euclid(86_400);
    let (year, month, day) = civil_from_days(days);
    let hour = seconds_of_day / 3600;
    let minute = (seconds_of_day % 3600) / 60;
    let second = seconds_of_day % 60;
    format!("{year:04}-{month:02}-{day:02} {hour:02}:{minute:02}:{second:02}.{millis:03}")
}

/// An epoch timestamp in one of the shapes `log.timestampFormat` whitelists
/// (T-对齐原版 W3-12, E-22 / B-75).
///
/// The stored format string is never parsed here: [`settings::timestamp_format`]
/// has already matched it against the whitelist, and this only lays the fields
/// out. Same UTC clock as [`format_epoch_ms`]; `log.timestampOffsetMinutes`
/// is applied by the parser to the log's own time, not to this display.
pub(super) fn format_epoch_ms_as(ms: i64, shape: settings::TimestampFormat) -> String {
    use settings::TimestampFormat;
    let seconds = ms.div_euclid(1000);
    let millis = ms.rem_euclid(1000);
    let days = seconds.div_euclid(86_400);
    let seconds_of_day = seconds.rem_euclid(86_400);
    let (year, month, day) = civil_from_days(days);
    let hour = seconds_of_day / 3600;
    let minute = (seconds_of_day % 3600) / 60;
    let second = seconds_of_day % 60;
    match shape {
        TimestampFormat::DateTime => {
            format!("{year:04}-{month:02}-{day:02} {hour:02}:{minute:02}:{second:02}")
        }
        TimestampFormat::DateTimeMillis => format_epoch_ms(ms),
        TimestampFormat::TimeOfDay => format!("{hour:02}:{minute:02}:{second:02}"),
        TimestampFormat::TimeOfDayMillis => {
            format!("{hour:02}:{minute:02}:{second:02}.{millis:03}")
        }
        TimestampFormat::Date => format!("{year:04}-{month:02}-{day:02}"),
    }
}

/// Howard Hinnant's civil-from-days (UTC).
pub(super) fn civil_from_days(days: i64) -> (i64, u32, u32) {
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let day_of_era = (z - era * 146_097) as u64;
    let year_of_era =
        (day_of_era - day_of_era / 1460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let year = year_of_era as i64 + era * 400;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let month_prime = (5 * day_of_year + 2) / 153;
    let day = (day_of_year - (153 * month_prime + 2) / 5 + 1) as u32;
    let month = if month_prime < 10 {
        month_prime + 3
    } else {
        month_prime - 9
    } as u32;
    (if month <= 2 { year + 1 } else { year }, month, day)
}

pub(super) fn format_ms(ms: f64) -> String {
    if (ms - ms.round()).abs() < 0.001 {
        format!("{ms:.0}")
    } else {
        format!("{ms:.1}")
    }
}

pub(super) fn truncate_chars(text: &str, max: usize) -> String {
    if text.chars().count() <= max {
        return text.to_string();
    }
    let mut truncated: String = text.chars().take(max.saturating_sub(1)).collect();
    truncated.push('…');
    truncated
}

// ---------------------------------------------------------------------------
// View trait
// ---------------------------------------------------------------------------

impl Views for crate::Main {
    fn render(
        &mut self,
        view: &str,
        _viewport: Option<openidea_plugin::views::Viewport>,
        _ctx: &Invocation,
    ) -> Result<View, Error> {
        match view {
            VIEW_ID => Ok(render_panel()),
            // Lane L48: the preview dialog. Its page comes from
            // `[[contributes.dialogs]]`, and the host still asks for the view,
            // so the plugin answers with empty chrome (`web/preview.html`
            // builds every control).
            crate::views::workbench::DIALOG_VIEW_ID => Ok(crate::views::workbench::render_dialog()),
            // The suppression manager's page comes from `[[contributes.dialogs]]`
            // too, and the host still asks for the view: a `NotFound` here would
            // leave the dialog blank. Empty chrome, like the preview dialog.
            suppress::VIEW_ID => Ok(View::new(Body::Html(String::new()))),
            // The CRUD chooser is a declared dialog too (`web/crud.html` draws
            // every control); a `NotFound` here would leave it blank.
            crate::views::crud::VIEW_ID => Ok(View::new(Body::Html(String::new()))),
            other => Err(Error::NotFound(format!("view {other}"))),
        }
    }

    fn handle(&mut self, view: &str, event: ViewEvent, ctx: &Invocation) -> Result<(), Error> {
        match view {
            VIEW_ID => handle_panel_event(event, ctx),
            // Lane L48: the dialog's own messages and its `closed` event. The
            // workbench owns both; this panel only routes them, because the
            // `Views` impl lives here.
            crate::views::workbench::DIALOG_VIEW_ID => {
                crate::views::workbench::handle_dialog_event(event, ctx)
            }
            // The suppression manager is a declared dialog (lane E): its page's
            // messages and `closed` event arrive here, under its own id.
            suppress::VIEW_ID => suppress::handle_event(event, ctx),
            // The CRUD dialog's `crud-*` messages and `closed` event route to
            // its own store; this panel only owns the plugin's `Views` impl.
            crate::views::crud::VIEW_ID => crate::views::crud::handle_event(event, ctx),
            other => Err(Error::NotFound(format!("view {other}"))),
        }
    }
}
#[cfg(test)]
pub(crate) mod test_support {
    //! Fixtures shared by the panel's per-module test modules (lane W2-0).
    //!
    //! The store and the workbench model are process-wide, so every module's
    //! tests take the same lock and start from the same baseline.

    use openidea_plugin::mock::MockHost;
    use serde_json::Value;

    use crate::core::log::{LogAnalysis, LogEntry, ParseOptions, parse_with_sources};

    use super::*;

    /// The row store and the workbench model are shared by the whole process;
    /// the lock is the one both panels' tests and the `commands` tests take.
    pub(crate) fn test_host() -> (MockHost, super::super::StateLockGuard) {
        let guard = super::super::test_state_lock();
        let host = MockHost::install();
        // One shared reset: the same baseline the `commands` tests use, so a
        // leftover from whichever test held the lock last cannot leak in.
        super::reset_for_tests();
        set_filter(Filter::default());
        set_paused(false);
        // The location indexes are process-wide too (lane L28).
        crate::indexer::clear_indexes();
        // The capture session and its waiting state are process-wide (lane A):
        // a leftover wait would make `status.capture_waiting` non-null.
        crate::capture::bridge::reset_capture_for_tests();
        // The follow table is process-wide too (W2-14): a leftover follower would
        // arm a beat in the next test's host.
        crate::capture::follow::reset_for_tests();
        // The preview tab's model is process-wide too (lane L23).
        crate::views::workbench::clear();
        crate::views::workbench::note_page_tab();
        (host, guard)
    }

    /// Two statements with different kinds, one slow, one error.
    pub(crate) const MIXED_LOG: &str = "\
Preparing: SELECT id FROM users WHERE id = ?
Parameters: 1(Long)
Preparing: DELETE FROM users WHERE id = ?
Parameters: 2(Long)
Preparing: UPDATE account SET balance = ?
Parameters: 3(Long)
java.sql.SQLException: Table 'demo.user' doesn't exist
";

    pub(crate) fn analysis_of(text: &str) -> LogAnalysis {
        // The panel parses with the provenance pass (lane L28); the helpers keep
        // the same pass so a fixture's sources are present too.
        parse_with_sources(text, &ParseOptions::default()).analysis
    }

    pub(crate) fn rows_of(text: &str) -> Vec<PanelRow> {
        build_rows(&analysis_of(text), true, 1000.0)
    }

    pub(crate) fn state_of(host: &MockHost) -> Value {
        let messages = host.view_messages();
        let last = messages.last().expect("a state message").clone();
        serde_json::from_str(&last.1).expect("state is JSON")
    }

    /// lane multiwindow-isolation: a state names the project it belongs to, and
    /// carries only that project's rows — the frame-routing half of the fix.
    #[test]
    fn build_state_reports_its_own_project_root() {
        let (_host, _guard) = test_host();
        let a = crate::capture::bridge::WaitKey::of_root("/project-a");
        let b = crate::capture::bridge::WaitKey::of_root("/project-b");
        set_log_text_in(&a, "==>  Preparing: SELECT 1 FROM t_a");
        let sa = build_state(&a);
        let sb = build_state(&b);
        assert_eq!(sa["projectRoot"], "/project-a");
        assert_eq!(sb["projectRoot"], "/project-b");
        assert!(
            !sa["rows"].as_array().expect("rows").is_empty(),
            "A's state carries A's row"
        );
        assert!(
            sb["rows"].as_array().expect("rows").is_empty(),
            "B's state carries nothing: {:?}",
            sb["rows"]
        );
    }

    /// The page learns its own root from the identify reply, because
    /// `views.post-message` has no window parameter: the push is a broadcast and
    /// the token is the only thing that lets one page claim its own frame.
    #[test]
    fn a_panel_identifies_itself_and_ignores_other_roots() {
        let (host, _guard) = test_host();
        let key = crate::capture::bridge::WaitKey::of_root("/project-a");
        post_identify("tok-abc", &key).expect("identify");
        let messages = host.view_messages();
        let last = messages.last().expect("a message").1.clone();
        let v: Value = serde_json::from_str(&last).expect("identify is JSON");
        assert_eq!(v["op"], "identify");
        assert_eq!(v["token"], "tok-abc");
        assert_eq!(v["projectRoot"], "/project-a");
    }

    /// The table each pushed row selects from (`FROM <table>`), in display
    /// order — a short, stable stand-in for the whole statement.
    pub(crate) fn row_tables(state: &Value) -> Vec<String> {
        state["rows"]
            .as_array()
            .expect("rows")
            .iter()
            .map(|row| {
                let sql = row["sql"].as_str().unwrap_or("");
                sql.split_whitespace()
                    .skip_while(|word| !word.eq_ignore_ascii_case("FROM"))
                    .nth(1)
                    .unwrap_or("")
                    .to_string()
            })
            .collect()
    }

    /// Two MyBatis statements under a logback prefix, the second one with a
    /// correlation id: the shape Spring Boot prints and the only place a
    /// class/method can be read from.
    pub(crate) const SOURCED_LOG: &str = "\
2026-11-25 21:00:01.001 DEBUG 4242 --- [nio-8080-exec-1] c.e.m.mapper.UserMapper.selectById : ==>  Preparing: SELECT id FROM users WHERE id = ?
2026-11-25 21:00:01.002 DEBUG 4242 --- [nio-8080-exec-1] c.e.m.mapper.UserMapper.selectById : ==> Parameters: 1(Long)
2026-11-25 21:00:02.001 DEBUG 4242 --- [nio-8080-exec-2] traceId=abc123 c.e.m.mapper.OrderMapper.findByUser : ==>  Preparing: SELECT id FROM orders WHERE uid = ?
2026-11-25 21:00:02.002 DEBUG 4242 --- [nio-8080-exec-2] traceId=abc123 c.e.m.mapper.OrderMapper.findByUser : ==> Parameters: 1(Long)
";

    /// The same shape with the logger printed **in full**.
    ///
    /// `SOURCED_LOG` keeps Spring's shortened package (`c.e.m.mapper`), which the
    /// indexes match segment-wise but no disk path can be derived from; the
    /// on-demand read (`indexer::locate`) turns a written name into
    /// `com/example/myapp/mapper/UserMapper.java`, so the "index is empty, the
    /// file is on disk" cases need the unabbreviated form — the one the demo
    /// project's console actually prints.
    pub(crate) const FULL_SOURCED_LOG: &str = "\
2026-11-25 21:00:01.001 DEBUG 4242 --- [nio-8080-exec-1] com.example.myapp.mapper.UserMapper.selectById : ==>  Preparing: SELECT id FROM users WHERE id = ?
2026-11-25 21:00:01.002 DEBUG 4242 --- [nio-8080-exec-1] com.example.myapp.mapper.UserMapper.selectById : ==> Parameters: 1(Long)
";

    pub(crate) const USER_MAPPER_JAVA: &str = "\
package com.example.myapp.mapper;

public interface UserMapper {
    int selectById(Long id);
}
";

    pub(crate) const USER_MAPPER_XML: &str = r#"<mapper namespace="com.example.myapp.mapper.UserMapper">
  <select id="selectById">select 1</select>
</mapper>"#;

    pub(crate) fn row_of_line(state: &Value, line: usize) -> &Value {
        state["rows"]
            .as_array()
            .expect("rows")
            .iter()
            .find(|row| row["line"] == line)
            .expect("the row of that line")
    }

    pub(crate) fn first_line_with(entries: &[LogEntry], needle: &str) -> usize {
        entries
            .iter()
            .find(|entry| entry.sql.contains(needle))
            .expect("a statement")
            .line_no
    }

    pub(crate) fn handle_panel_message(host: &MockHost, message: &str) -> Result<(), Error> {
        handle_panel_event(ViewEvent::Message(message.to_string()), &host.invocation())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::views::log_panel::test_support::{
        MIXED_LOG, SOURCED_LOG, first_line_with, handle_panel_message, row_of_line, state_of,
        test_host,
    };

    /// The packaged page and the preview module it loads. The assertions check
    /// the page's wiring against the state this module pushes.
    const PAGE: &str = include_str!("../../../web/log-panel.html");
    const PREVIEW_JS: &str = include_str!("../../../web/preview.js");
    const PREVIEW_CSS: &str = include_str!("../../../web/preview.css");

    #[test]
    fn ready_message_pushes_rows_and_labels_without_html() {
        let (host, _guard) = test_host();
        set_log_text(MIXED_LOG);
        handle_panel_message(&host, "{\"op\":\"ready\"}").unwrap();
        let state = state_of(&host);
        assert_eq!(state["op"], "state");
        let rows = state["rows"].as_array().expect("rows array");
        assert!(!rows.is_empty());
        assert!(state["labels"]["empty"].as_str().is_some());
        // No pre-rendered HTML leaks into the state.
        let raw = state.to_string();
        assert!(!raw.contains("<div"), "no html markup in state");
        assert!(!raw.contains("<tr"), "no html markup in state");
    }

    /// Lane capture-rearm, the wiring half: the page's `ready` is the only proof
    /// the plugin gets that its view connection was rebuilt, so the recovery has
    /// to hang off that arm. The decision itself (`desired_running` + the five
    /// gates) has its own cases in `commands::capture_start`; a correct decision
    /// that nothing calls recovers nothing, which is what this pins.
    #[test]
    fn the_panel_handshake_re_arms_capture_after_a_view_rebuild() {
        let (host, _guard) = test_host();
        crate::commands::capture_start::note_user_start();
        assert!(
            crate::commands::capture_start::desired_running(),
            "the baseline: the user asked for capture"
        );
        handle_panel_message(&host, "{\"op\":\"ready\"}").unwrap();
        let lines: Vec<String> = host.logs().into_iter().map(|(_, line)| line).collect();
        // "re-dialling", not merely the marker: a *skip* note carries the marker
        // too, and a skip is exactly the failure this test is here to catch.
        assert!(
            lines
                .iter()
                .any(|line| line.contains("capture-start (rearm)") && line.contains("re-dialling")),
            "the `ready` arm never reached the re-arm's dial: {lines:?}"
        );
    }

    /// The same arm, after the user stopped: the handshake arrives on every panel
    /// load, so the wiring must not be the thing that undoes a stop either.
    #[test]
    fn the_panel_handshake_after_a_stop_leaves_capture_alone() {
        let (host, _guard) = test_host();
        crate::commands::capture_start::note_user_stop();
        handle_panel_message(&host, "{\"op\":\"ready\"}").unwrap();
        let lines: Vec<String> = host.logs().into_iter().map(|(_, line)| line).collect();
        assert!(
            !lines
                .iter()
                .any(|line| line.contains("capture-start (rearm)")),
            "a stopped capture was re-armed by a panel load: {lines:?}"
        );
        assert!(
            !crate::commands::capture_start::desired_running(),
            "the handshake turned the intent back on"
        );
    }

    #[test]
    fn the_state_carries_the_display_mode() {
        // The page owns the folding and branches on the pushed token, so the
        // host only normalises the setting; every push carries it.
        for (stored, mode) in [
            ("single", "single"),
            ("keyword_wrap", "keyword_wrap"),
            ("formatted", "formatted"),
            // The pre-lane token for "no fold" still resolves to the mode that
            // means the same thing.
            ("multi", "formatted"),
        ] {
            let (host, _guard) = test_host();
            host.set_setting("logs.displayMode", &format!("\"{stored}\""));
            set_log_text(MIXED_LOG);
            handle_panel_message(&host, "{\"op\":\"ready\"}").unwrap();
            assert_eq!(state_of(&host)["displayMode"], mode, "{stored}");
        }
    }

    /// The console shape the 2026-12-05 acceptance used: standard logback
    /// MyBatis rows, whose prefix is `==>  Preparing:` rather than a line head.
    const LOGBACK_LOG: &str = "\
2026-12-05 10:00:00.100 DEBUG 4242 --- [nio-8080-exec-1] c.s.m.m.UserMapper.selectById : ==>  Preparing: SELECT id, username FROM user WHERE id = ?
2026-12-05 10:00:00.105 DEBUG 4242 --- [nio-8080-exec-1] c.s.m.m.UserMapper.selectById : ==> Parameters: 1(Integer)
2026-12-05 10:00:00.110 DEBUG 4242 --- [nio-8080-exec-1] c.s.m.m.UserMapper.selectById : <==      Total: 1
";

    #[test]
    fn an_unmatched_prefix_is_named_in_the_empty_state() {
        // Guard (defect 1, panel half): before this, a mis-set `log.prefix`
        // produced the ordinary "no statements yet" empty state and nothing
        // else — the user could only conclude the plugin was broken.
        let (host, _guard) = test_host();
        host.set_locale("zh-CN");
        host.set_setting("log.prefix", "\"Preparing2:\"");
        set_log_text(LOGBACK_LOG);
        handle_panel_message(&host, "{\"op\":\"ready\"}").unwrap();
        let state = state_of(&host);
        assert_eq!(state["counts"]["total"], 0, "nothing parses");
        let notice = state["prefixNotice"].as_str().expect("a notice");
        assert!(notice.contains("识别到 3 行疑似 MyBatis 日志"), "{notice}");
        assert!(notice.contains("`Preparing2:`"), "{notice}");
    }

    #[test]
    fn a_working_prefix_leaves_the_empty_state_plain() {
        // The other half of the guard: the normal path must not grow a notice
        // (and must not pay for the second scan).
        let (host, _guard) = test_host();
        host.set_locale("zh-CN");
        set_log_text(LOGBACK_LOG);
        handle_panel_message(&host, "{\"op\":\"ready\"}").unwrap();
        let state = state_of(&host);
        assert_eq!(state["counts"]["total"], 1, "the statement parses");
        assert_eq!(state["prefixNotice"], Value::Null);
    }

    #[test]
    fn the_truncation_segment_names_the_layer_the_cap_came_from() {
        // Guard (defect 2, pageSize half): the acceptance read "5 did not
        // persist" when the project layer simply held 5 and the page showed the
        // global 200. Naming the layer is the fix.
        let (host, _guard) = test_host();
        host.set_setting("logs.pageSize", "2");
        set_log_text(MIXED_LOG);
        handle_panel_message(&host, "{\"op\":\"ready\"}").unwrap();
        let state = state_of(&host);
        assert_eq!(state["counts"]["truncated"], true);
        // A stored value with no project entry is the global layer.
        assert_eq!(state["counts"]["capScope"], "global");

        host.add_file(
            ".openidea/settings.toml",
            "plugins = { \"songrenshuo.mybatis-sql-visualizer\" = { \"logs.pageSize\" = 2 } }\n",
        );
        handle_panel_message(&host, "{\"op\":\"ready\"}").unwrap();
        let state = state_of(&host);
        assert_eq!(state["counts"]["capScope"], "project");
    }

    #[test]
    fn the_state_carries_the_duration_flag() {
        let (host, _guard) = test_host();
        set_log_text(MIXED_LOG);
        handle_panel_message(&host, "{\"op\":\"ready\"}").unwrap();
        assert_eq!(
            state_of(&host)["showDuration"],
            true,
            "the reference default shows the duration"
        );
        host.set_setting("log.showDuration", "false");
        handle_panel_message(&host, "{\"op\":\"ready\"}").unwrap();
        assert_eq!(state_of(&host)["showDuration"], false);
    }

    #[test]
    fn the_state_carries_the_crud_marker_style() {
        // `logs.crud.*` belongs to the settings lane; this panel only consumes
        // it, so an absent key resolves to the default instead of blocking.
        let (host, _guard) = test_host();
        set_log_text(MIXED_LOG);
        handle_panel_message(&host, "{\"op\":\"ready\"}").unwrap();
        assert_eq!(state_of(&host)["crudStyle"], "bar");
        for stored in ["background", "off"] {
            host.set_setting("logs.crud.style", &format!("\"{stored}\""));
            handle_panel_message(&host, "{\"op\":\"ready\"}").unwrap();
            assert_eq!(state_of(&host)["crudStyle"], stored);
        }
        // An unknown stored value falls back to the bar, never to "no marker".
        host.set_setting("logs.crud.style", "\"weird\"");
        handle_panel_message(&host, "{\"op\":\"ready\"}").unwrap();
        assert_eq!(state_of(&host)["crudStyle"], "bar");
        let page = PAGE;
        // The three styles are list-level switches; the type colour rides the
        // row's custom property and DDL is drawn as a dash pattern.
        assert!(page.contains("list.dataset.crud = state.crudStyle || 'bar';"));
        assert!(page.contains(".list[data-crud=\"background\"] .row:not(.sel)"));
        assert!(page.contains(".list[data-crud=\"off\"] .row .bar { display: none; }"));
        assert!(page.contains("el.style.setProperty('--row-type'"));
        assert!(page.contains("bar.classList.add('ddl');"));
        assert!(
            page.contains("repeating-linear-gradient("),
            "DDL uses a dashed bar"
        );
    }

    #[test]
    fn the_state_carries_the_four_crud_colours() {
        // Lane W9: `logs.crud.*` was stored and never read. The four colours now
        // ride every push; a blank row still states the theme variable the page
        // falls back to, and a blank passed by hand is the page's `null`.
        let (host, _guard) = test_host();
        set_log_text(MIXED_LOG);
        handle_panel_message(&host, "{\"op\":\"ready\"}").unwrap();
        let defaults = &state_of(&host)["typeColors"];
        assert_eq!(defaults["select"], "var(--openidea-link)");
        assert_eq!(defaults["insert"], "var(--openidea-success)");
        assert_eq!(defaults["update"], "var(--openidea-warning)");
        assert_eq!(defaults["delete"], "var(--openidea-danger)");

        for (key, colour) in [
            ("select", "#FF0000"),
            ("insert", "#00FF00"),
            ("update", "#0000FF"),
            ("delete", "#123456"),
        ] {
            host.set_setting(&format!("logs.crud.{key}"), &format!("\"{colour}\""));
        }
        handle_panel_message(&host, "{\"op\":\"ready\"}").unwrap();
        let colors = &state_of(&host)["typeColors"];
        assert_eq!(colors["select"], "#FF0000");
        assert_eq!(colors["insert"], "#00FF00");
        assert_eq!(colors["update"], "#0000FF");
        assert_eq!(colors["delete"], "#123456");
        assert_eq!(type_color(""), Value::Null, "a blank colour is null");
        assert_eq!(type_color("#abc"), "#abc");
    }

    // B-24 (T-对齐原版 W1-3): the host computed `typeColors` and the page never
    // read it — `TYPE_COLORS` was a hard-coded table, so a colour the user set
    // on the settings page changed nothing, with no hint. This pins the three
    // links of the chain on the page side: the push is applied, both consumers
    // read the applied table, and a colour change is part of the list identity.
    // Deleting any one of them turns this red.
    #[test]
    fn the_page_consumes_the_pushed_crud_colours() {
        let (_host, _guard) = test_host();
        let page = PAGE;
        // 1. The push reaches the table, before the first row or swatch is drawn.
        let applied = page
            .find("applyTypeColors(state.typeColors);")
            .expect("the page applies state.typeColors");
        let list_sig = page
            .find("rowsSignature(state.rows || [])")
            .expect("the list identity is taken in applyState");
        assert!(
            applied < list_sig,
            "the colours must be applied before the list identity is taken, or a \
             colour-only change redraws nothing"
        );
        // 2. A blank slot (pushed as `null`) falls back to the theme variable,
        //    and only the four owned slots are overwritten.
        assert!(
            page.contains("var THEME_TYPE_COLORS = {"),
            "the four theme fallbacks are named once"
        );
        assert!(
            page.contains(
                "var color = (typeof value === 'string' && value.trim()) ? value.trim() : THEME_TYPE_COLORS[type];"
            ),
            "only a non-blank string is a colour; a blank or missing slot keeps the theme"
        );
        assert!(
            page.contains("TYPE_COLORS[type] = color;"),
            "the applied value overwrites the slot"
        );
        // 3. Both consumers read the table — the row's bar and the type popup's
        //    swatch. A literal colour here would be the old hard-coded table.
        assert!(
            page.contains(
                "el.style.setProperty('--row-type', TYPE_COLORS[row.sql_type] || TYPE_COLORS.other);"
            ),
            "the row bar reads the applied table"
        );
        assert!(
            page.contains(
                "sw.style.background = TYPE_COLORS[token] || 'var(--openidea-fg-muted)';"
            ),
            "the type popup's swatch reads the applied table"
        );
        // 4. A colour change is part of the list identity, so it redraws even
        //    when the captured rows did not move.
        assert!(
            page.contains("(state.badgeDetail ? '1' : '0') + '/' +")
                && page.contains("typeColorsKey;"),
            "typeColorsKey is appended to displayKey"
        );
        // And the four configured slots are exactly the ones the page owns.
        for slot in ["select", "insert", "update", "delete"] {
            assert!(
                page.contains(&format!("{slot}: 'var(--openidea-")),
                "{slot} has a theme fallback"
            );
        }
    }

    #[test]
    fn the_page_applies_the_display_mode_and_the_duration_flag() {
        let (_host, _guard) = test_host();
        let page = PAGE;
        // Lane L2: the host prepares the display text; the page only colours
        // `row.sql` and appends the muted `row.sqlTail`. There is no second
        // folding implementation in the page.
        assert!(
            page.contains("list.dataset.mode = state.displayMode || 'keyword_wrap';"),
            "the cell padding follows the mode"
        );
        assert!(
            page.contains("highlightInto(sql, row.sql);"),
            "the prepared statement is what gets coloured"
        );
        assert!(
            page.contains("if (row.sqlTail) {"),
            "the host states the hidden-line count"
        );
        assert!(
            !page.contains("function foldSql("),
            "the page must not fold a second time"
        );
        assert!(
            !page.contains("modeLineLimit"),
            "the line cap moved to the host"
        );
        // The duration segment (and its tint) is dropped when the flag is off;
        // the rest of the header stays.
        assert!(page.contains("showDuration = state.showDuration !== false;"));
        // A duration attached on a later push must repaint the row: without it
        // the tier (and the `—`) would stay at whatever the first push drew.
        assert!(page.contains("(r.duration_ms == null ? '' : r.duration_ms)"));
        // The segment is only built when the flag is on, so hiding it cannot
        // leave an empty `.dur` node behind.
        let guard = page
            .find("if (showDuration) {")
            .expect("the duration is conditional");
        assert!(page[guard..].contains("meta.appendChild(dur);"));
        // The settings are part of the list identity, so a change re-renders
        // the rows even when no new row was captured.
        assert!(page.contains("function displayKey(state)"));
        assert!(page.contains("+ '#' + (state.dialect || '') + '#' + displayKey(state);"));
    }

    #[test]
    fn the_packaged_page_draws_its_own_action_row() {
        // A `web =` view gets no host toolbar, so the page draws the reference's
        // toolbar actions itself, in the reference order
        // (`SqlLogPanel.toolbarGroup`): capture, capture-pause, clear, settings,
        // block list, search, quick preview, scroll to end, sort, community,
        // help. Each is an IDE icon button: a 24×24 hit area, an inline SVG, and
        // the label in `title` + `aria-label` instead of visible text.
        // 2026-12-24: the capture-pause slot is the one exception — it is not
        // rendered (see the order below).
        let (_host, _guard) = test_host();
        let page = PAGE;
        let bar_start = page.find("class=\"actionbar\"").expect("action row");
        let bar_end = page.find("class=\"filterbar\"").expect("filter row");
        let actionbar = &page[bar_start..bar_end];

        // The reference's `agentPauseAction` sits second in the group and its
        // `update()` hides it unconditionally (方案 B), so this slot is not
        // rendered: D-21's freeze-the-list button was removed on 2026-12-24.
        let order = [
            "captureBtn",
            "clearBtn",
            "settingsBtn",
            "blockedBtn",
            "searchBtn",
            "previewBtn",
            "scrollEndBtn",
            "sortBtn",
            "communityBtn",
            "helpBtn",
        ];
        let mut previous = 0;
        for id in order {
            let at = actionbar
                .find(&format!("id=\"{id}\" class=\"iconbtn\""))
                .unwrap_or_else(|| panic!("missing icon button {id}"));
            assert!(at >= previous, "{id} is out of the reference order");
            previous = at;
        }
        assert_eq!(
            actionbar.matches("class=\"iconbtn\"").count(),
            order.len(),
            "the action row holds exactly these buttons: {order:?}"
        );
        assert!(
            !actionbar.contains("class=\"btn\""),
            "the action row has no text buttons"
        );
        // 2026-12-24: the pause button is gone from the toolbar. The page must
        // not carry the element at all — the `toggle-pause` op and the status
        // line's paused state stay (the host and the `capture-pause` /
        // `capture-resume` commands still use them).
        assert!(
            !page.contains("id=\"pauseBtn\""),
            "the toolbar still renders the pause button"
        );
        // The ops the entries post. The settings gear opens a popup whose items
        // post the L26 `settings` / `help` ops; "copy SQL" is not a toolbar
        // action in the reference (it lives in the row menu).
        for op in [
            "'capture-start'",
            "'capture-stop'",
            "'clear'",
            "'settings'",
            "'clear-blocked'",
            "'open-line'",
            "'scroll-end'",
            "'sort'",
            "'community'",
            "'help'",
        ] {
            assert!(page.contains(op), "missing op {op}");
        }
        // The gear asks the host to open the plugin's own settings page (API
        // 1.19); the in-panel sheet is one overlay now used only by the
        // community and help entries.
        assert!(page.contains("id=\"sheet\""), "missing the in-panel sheet");
        assert!(
            !page.contains("id=\"settingsMenu\""),
            "the gear opens the settings page, not a popup menu"
        );
        for kind in ["community", "help"] {
            assert!(
                page.contains(&format!("openSheet('{kind}')")),
                "missing sheet {kind}"
            );
        }
        assert!(
            !page.contains("openSheet('settings')"),
            "the gear should not draw an in-panel settings copy"
        );
        for id in ["sheetBackdrop", "sheetClose", "sheetTitle", "sheetBody"] {
            assert!(page.contains(&format!("id=\"{id}\"")), "missing {id}");
        }
        // Both icons of the state-dependent capture entry are in the page, and
        // the glyph follows "capture is on" — connected, waiting for the target
        // application, or the Run console channel (`captureActive`) — so a
        // refused start still flips to the stop glyph instead of looking like the
        // click did nothing.
        for id in ["captureRunIcon", "captureStopIcon"] {
            assert!(page.contains(&format!("id=\"{id}\"")), "missing {id}");
        }
        assert!(
            page.contains("s.agent_connected || s.capture_waiting"),
            "the glyph has to answer to the waiting state too"
        );
        // The sort entry is a popup opener (the reference's `sortModeAction`
        // shows a radio menu), so it is a menu anchor with its own menu node.
        assert!(page.contains("id=\"sortMenu\""), "missing sortMenu");
        assert!(page.contains("openSortMenu($('sortMenu').hidden)"));
        // The right edge, in the reference order (`SqlLogPanel.kt`): the slow
        // count, then the SQL-type selector, then the dedupe box.
        let right = actionbar.find("class=\"rightgroup\"").expect("right group");
        let group = &actionbar[right..];
        let slow = group.find("id=\"slowBadge\"").expect("slow count");
        let types = group.find("id=\"typeBtn\"").expect("type selector");
        let dedupe = group.find("id=\"dedupe\"").expect("dedupe box");
        assert!(slow < types, "the slow count comes first");
        assert!(types < dedupe, "the dedupe box comes last");
        // The label binds through `title` and `aria-label`, both fed by the
        // state's `labels`.
        assert!(
            page.contains("node.setAttribute('aria-label', label || '')"),
            "aria-label binding"
        );
        assert!(page.contains("node.title = label || ''"), "title binding");
        let labels = labels_json();
        for key in [
            "clear",
            "captureStart",
            "captureStop",
            "scrollEnd",
            "sortLabel",
            "sortOptions",
            "blocked",
            "settings",
            "menuSettingsPage",
            "help",
            "preview",
            "community",
            "followOn",
            "followOff",
            "groupExpand",
            "groupCollapse",
            // In-panel sheets (L2): the two sheet bodies left after settings
            // moved to the host's own page (API 1.19).
            "sheetClose",
            "helpTitle",
            "helpSearch",
            "helpTab",
            "helpDblclick",
            "helpMenu",
            "helpScroll",
            "helpSort",
            "helpBlocked",
            "communityAuthor",
            "communityAuthorDesc",
            "communityGroup",
            "communityGroupDesc",
            "groupBadge",
        ] {
            assert!(labels.get(key).is_some(), "missing label {key}");
        }
        // The seven sort options, in the reference's menu order.
        let options = labels["sortOptions"].as_array().expect("sort options");
        let tokens: Vec<&str> = options
            .iter()
            .map(|option| option["token"].as_str().unwrap())
            .collect();
        assert_eq!(
            tokens,
            [
                "time_asc",
                "time_desc",
                "duration_asc",
                "duration_desc",
                "sequence",
                "structure",
                "database"
            ]
        );
        assert!(
            options.iter().all(|option| option["label"]
                .as_str()
                .is_some_and(|label| !label.is_empty())),
            "every sort option has a label: {options:?}"
        );
    }

    #[test]
    fn the_help_and_community_entries_render_in_panel_sheets() {
        // L2: the two remaining fallback entries explain themselves inside the
        // panel. Help reuses the cheat-sheet lines; community draws a QR
        // placeholder (no asset ships with the plugin). Settings left the panel
        // at plugin API 1.19: the gear posts `settings` and the host opens the
        // plugin's own page (`host::open_settings`), covered in `logs.rs`.
        let (_host, _guard) = test_host();
        let page = PAGE;
        for needle in [
            "function openSheet(kind)",
            "renderHelpSheet(body)",
            "renderCommunitySheet(body)",
            "L.helpMenu",
            "L.communityAuthor",
            "AUTHOR_QR_SRC",
            "GROUP_QR_SRC",
            "while (body.firstChild) { body.removeChild(body.firstChild); }",
        ] {
            assert!(page.contains(needle), "missing sheet wiring {needle}");
        }
        // The read-only copy of the settings values is gone, markup and all.
        for stale in [
            "renderSettingsSheet",
            "sheet-row",
            "sheet-hint",
            "displayModeLabel(",
            "crudStyleLabel(",
        ] {
            assert!(
                !page.contains(stale),
                "the in-panel settings copy left {stale}"
            );
        }
        // The popped-up two-item settings menu is gone; nothing references it.
        for stale in ["settingsPageItem", "settingsHelpItem", "openSettingsMenu("] {
            assert!(!page.contains(stale), "the old settings popup left {stale}");
        }
        // Wording: the guide names the settings page, the group badge states the
        // reference's phrase, and every sheet label is present.
        use crate::i18n::t_in;
        assert!(t_in("zh-CN", "view.logs.settings.path_hint").contains("SQL 日志"));
        assert!(t_in("en", "view.logs.settings.path_hint").contains("Settings"));
        assert_eq!(t_in("zh-CN", "view.logs.badge.group"), "同结构 {n} 条");
        assert_eq!(
            t_in("zh-CN", "view.logs.badge.n_plus_one_suspect"),
            "疑似 N+1"
        );
        let labels = labels_json();
        for key in ["communityAuthor", "communityGroupDesc"] {
            assert!(
                labels[key].as_str().is_some_and(|text| !text.is_empty()),
                "empty sheet label {key}"
            );
        }
    }

    #[test]
    fn buffer_cap_truncates_rows_but_keeps_the_total() {
        let (host, _guard) = test_host();
        host.set_setting("logs.pageSize", "2");
        let mut text = String::new();
        for index in 0..10 {
            text.push_str(&format!(
                "==>  Preparing: SELECT c{index} FROM t\n==> Parameters: {index}(Integer)\n"
            ));
        }
        set_log_text(&text);
        handle_panel_message(&host, "{\"op\":\"ready\"}").unwrap();
        let state = state_of(&host);
        assert_eq!(state["rows"].as_array().unwrap().len(), 2, "capped to 2");
        assert_eq!(state["counts"]["total"], 10);
        assert_eq!(state["counts"]["truncated"], true);
    }

    /// The buffer cap is `settings::page_size` — the same read `render-log` and
    /// the capture bridge use, so the schema's 20000 maximum survives intact.
    #[test]
    fn the_buffer_cap_is_the_shared_page_size() {
        let (host, _guard) = test_host();
        host.set_setting("logs.pageSize", "20000");
        set_log_text(MIXED_LOG);
        handle_panel_message(&host, "{\"op\":\"ready\"}").unwrap();
        let state = state_of(&host);
        assert_eq!(state["counts"]["cap"], 20000);
    }

    #[test]
    fn truncate_sql_setting_caps_the_list() {
        let (host, _guard) = test_host();
        // With the key untouched the panel shows the schema's default, which is
        // the constant kept beside `sql_display_chars`.
        assert_eq!(sql_display_chars(), SQL_DISPLAY_CHARS);
        host.set_setting("render.truncateSql", "40");
        let long = format!("SELECT {} FROM users", "c, ".repeat(80));
        set_log_text(&format!(
            "==>  Preparing: {long}\n==> Parameters: 1(Long)\n"
        ));
        handle_panel_message(&host, "{\"op\":\"ready\"}").unwrap();
        let state = state_of(&host);
        let sql = state["rows"][0]["sql"].as_str().expect("a row's sql");
        assert_eq!(
            sql.chars().count(),
            40,
            "the list is clipped to render.truncateSql: {sql}"
        );
        assert!(sql.ends_with('…'), "the clipped text says so: {sql}");
    }

    /// D-21: a paused panel is pushed too. What "paused" freezes is the list
    /// (`build_state` serves the rows it held), not the frame — skipping the
    /// push outright froze the status line and the health segment with it, so
    /// "paused" read exactly like "the channel died".
    #[test]
    fn render_pushes_state_even_while_paused() {
        let (host, _guard) = test_host();
        set_log_text(MIXED_LOG);
        let _ = render_panel();
        assert_eq!(host.view_messages().len(), 1, "render pushes the state");
        set_paused(true);
        let _ = render_panel();
        assert_eq!(
            host.view_messages().len(),
            2,
            "render pushes while paused as well: the status line keeps updating"
        );
    }

    /// The page is the chrome. The host draws `View::toolbar` as a strip above
    /// the body, so a button pushed here shows up *next to* the page's own
    /// action row: a second "clear" and a text "Copy" that the reference does
    /// not have. The page also prints the paused note in its own footer, so the
    /// host status is a duplicate too.
    #[test]
    fn the_view_carries_no_host_drawn_chrome() {
        let (_host, _guard) = test_host();
        let view = render_panel();
        assert!(view.toolbar.is_empty(), "the page owns the action row");
        assert!(view.status.is_none(), "the page owns its footer");
    }

    #[test]
    fn tab_message_is_accepted_without_pushing_state() {
        // Switching tabs is DOM-only: the host never answers `tab`, so the
        // page keeps the log list (and its scroll position) untouched.
        let (host, _guard) = test_host();
        set_log_text(MIXED_LOG);
        handle_panel_message(&host, "{\"op\":\"ready\"}").unwrap();
        let before = host.view_messages().len();
        handle_panel_message(&host, "{\"op\":\"tab\",\"tab\":\"history\"}").unwrap();
        assert_eq!(host.view_messages().len(), before, "tab pushes nothing");
        handle_panel_message(&host, "{\"op\":\"tab\"}").unwrap();
        assert_eq!(host.view_messages().len(), before);
    }

    #[test]
    fn the_page_has_five_tabs_and_keeps_the_log_list() {
        let (_host, _guard) = test_host();
        let page = PAGE;
        for id in [
            "tab-logs",
            "tab-logToSql",
            "tab-sqlToJava",
            "tab-history",
            "tab-preview",
            "panelLogs",
            "panelLogToSql",
            "panelSqlToJava",
            "panelHistory",
            "panelPreview",
        ] {
            assert!(page.contains(&format!("id=\"{id}\"")), "missing {id}");
        }
        // The log tab's DOM (list + filters + status) must stay in place.
        for id in ["list", "kw", "typeBtn", "statusLeft", "sortBtn"] {
            assert!(page.contains(&format!("id=\"{id}\"")), "missing {id}");
        }
        // Switching is `hidden` toggling only, and a state push with unchanged
        // rows must not rebuild the list.
        assert!(
            page.contains("panel.hidden = !on"),
            "tab switch hides panels"
        );
        assert!(page.contains("rowsSig"), "rows are signature guarded");
        assert!(page.contains("event.key === 'Tab'"), "Ctrl+Tab cycling");
        // Tab strip (L32): the new-UI **underline** tabs — every tab is a
        // borderless label on the strip's rule and the selected one wears a
        // 2px accent underline instead of a raised card. A narrow strip still
        // scrolls the active tab into view (the host can switch to the fifth).
        assert!(
            page.contains(".tab.active"),
            "the selected tab has its own state class"
        );
        let active_start = page.find(".tab.active {").expect("the active rule");
        let active_end = active_start + page[active_start..].find('}').expect("the rule ends");
        let active_rule = &page[active_start..active_end];
        assert!(
            active_rule.contains("border-bottom-color: var(--openidea-accent)"),
            "the selected tab wears the accent underline: {active_rule}"
        );
        assert!(
            active_rule.contains("color: var(--openidea-fg-strong)"),
            "the selected label uses the strong foreground: {active_rule}"
        );
        assert!(
            !page.contains("border-radius: 4px 4px 0 0"),
            "the card tabs are gone"
        );
        assert!(
            !page.contains(".tab.sel"),
            "tab selection stays on `.active`"
        );
        assert!(
            page.contains("min-width: 32px; height: 32px; padding: 0 6px"),
            "32px tabs: the compression floor is 32px wide with 6px side padding"
        );
        assert!(
            page.contains("flex-shrink: 0.25"),
            "the active tab gives way last, so it keeps the widest slot"
        );
        assert!(
            page.contains("scrollIntoView({ inline: 'nearest', block: 'nearest' })"),
            "the active tab is scrolled into view"
        );
        // The two input tabs' ops (lane L33): each tab converts its own pane,
        // clears its own result, and copies exactly what the page shows.
        for op in [
            "log-to-sql-convert",
            "log-to-sql-clear",
            "log-to-sql-read-clipboard",
            "sql-to-java-convert",
            "sql-to-java-format",
            "sql-to-java-clear",
            "copy-text",
        ] {
            assert!(page.contains(op), "missing op {op}");
        }
        assert!(page.contains("op: 'history'"), "history op");
        for op in [
            "history-list",
            "history-open-file",
            "history-back",
            "history-refresh",
            "history-copy",
            "history-preview",
            "history-preview-toggle",
            "history-jump-java",
            "history-jump-xml",
        ] {
            assert!(page.contains(op), "missing history op {op}");
        }
        // D-组 regression: clicking a history entry must post `history-preview`
        // unconditionally. The old `if (historyTab.preview)` guard made the first
        // click only add `.selected`, leaving `#histPreviewBody` on its placeholder
        // (D23 passed 2026-12-07, so this is a regression, not the design).
        // Assert the unguarded call: `histSelected = el;` immediately followed by
        // the post, with no `if (historyTab.preview)` between them.
        assert!(
            live_line(page, "post({ op: 'history-preview', line: line });"),
            "a history-entry click never asks for the quick preview"
        );
        // The post must be live code, not inside an `if (historyTab.preview)` guard
        // (a comment mentioning the guard is fine; `live_line` skips those).
        assert!(
            live_line(page, "post({ op: 'history-preview', line: line });")
                && !live_line(page, "if (historyTab.preview) {"),
            "the click still gates the preview post behind `if (historyTab.preview)`"
        );
        // 历史右键菜单的回归：右键一个条目会先发 `history-preview`，后端的 state
        // 推回来 `applyHistory` 把整列重建并把 `histSelected` 清空，于是紧接着点
        // 菜单项时 `!histSelected` 直接 return——菜单看着能点、点下去什么都不发生。
        // 菜单作用的行必须记在菜单自己身上（`histMenuLine`），由 `openHistoryMenu`
        // 写入，不能读那个会被重建清掉的 `histSelected`。
        assert!(
            live_line(page, "histMenuLine = entry.line;"),
            "the history menu does not remember the entry it was opened on"
        );
        assert!(
            live_line(page, "if (!item || histMenuLine == null) { return; }"),
            "the history menu click still depends on the rebuilt-away selection"
        );
        assert!(
            !live_line(page, "if (!item || !histSelected) { return; }"),
            "the history menu click is still gated on histSelected"
        );
        // The preview tab's ops carry the `preview-` prefix (lane L23), so the
        // log panel can route them without colliding with its own names. Lane
        // L42 moved the workbench into `web/preview.js`, so most of them live
        // there; the panel page adds the cross-view `preview-send` (its quick
        // preview button) on top of its own ops.
        let module = PREVIEW_JS;
        for op in [
            "preview-render",
            "preview-format",
            "preview-load-file",
            "preview-clear",
            "preview-copy",
            "preview-export",
            "preview-params",
            "preview-refresh",
            "preview-rollback",
            // Lane L44: the two entries L42 left to this lane.
            "preview-diff",
            "preview-share",
        ] {
            assert!(module.contains(op), "missing op {op} in the module");
        }
        assert!(
            page.contains("preview-send"),
            "the panel posts the cross-view hand-off"
        );

        let labels = labels_json();
        for key in [
            "tabLogs",
            "tabLogToSql",
            "tabSqlToJava",
            "tabHistory",
            "tabPreview",
            "tabLogToSqlEmpty",
            "tabSqlToJavaEmpty",
            "tabHistoryEmpty",
            "tabLogToSqlConvert",
            "tabLogToSqlReadClipboard",
            "tabLogToSqlToggleFormat",
            "tabLogToSqlNoEntry",
            "tabLogToSqlCopied",
            "tabSqlToJavaConvert",
            "tabSqlToJavaFormat",
            "tabSqlToJavaFormatLabel",
            "tabSqlToJavaEntityHint",
            "tabSqlToJavaFixedLambda",
            "tabSqlToJavaCopied",
        ] {
            assert!(labels.get(key).is_some(), "missing label {key}");
        }
    }

    #[test]
    fn the_two_input_tabs_have_two_editors_and_a_status_line() {
        // Lane L33: the reference's LogToSqlPanel / SqlToJavaPanel are two
        // editor panes stacked with a splitter between them and one status
        // line under both; each pane carries its own toolbar.
        let (_host, _guard) = test_host();
        let page = PAGE;

        // 日志 → SQL: input pane (convert / clipboard / clear) over the result
        // pane (copy / single↔multi line / clear).
        for id in [
            "l2sInput",
            "l2sOutput",
            "l2sConvert",
            "l2sReadClipboard",
            "l2sClearInput",
            "l2sCopy",
            "l2sToggleFormat",
            "l2sClearResult",
            "l2sStatus",
            "l2sSplitter",
        ] {
            assert!(page.contains(&format!("id=\"{id}\"")), "missing {id}");
        }
        // SQL → Java: the same two-pane shape, plus its option row (wrapper
        // form, entity, caller, result type) as a row of its own.
        for id in [
            "s2jInput",
            "s2jOutput",
            "s2jConvert",
            "s2jFormatSql",
            "s2jClearInput",
            "s2jCopy",
            "s2jClearResult",
            "s2jStatus",
            "s2jSplitter",
            "s2jFormatMode",
            "s2jEntity",
            "s2jCaller",
            "s2jReturnType",
        ] {
            assert!(page.contains(&format!("id=\"{id}\"")), "missing {id}");
        }
        // The option row offers both wrapper forms.
        assert!(page.contains("value=\"lambda\""));
        assert!(page.contains("value=\"stringColumns\""));
        // Its layout is the reference's GridBag shape: the form combo and the
        // entity field span the row, caller and result type sit half each, and
        // the labels live in the placeholders rather than eating width.
        assert!(page.contains("class=\"optselect optwide\""));
        assert!(page.contains("class=\"optinput optfull\""));
        assert_eq!(page.matches("class=\"optinput opthalf\"").count(), 2);
        assert!(page.contains(
            "#panelSqlToJava .optwide,\n    #panelSqlToJava .optfull { grid-column: 1 / -1;"
        ));
        assert!(page.contains("#panelSqlToJava .optionsrow .optlabel { display: none; }"));

        // Red / grey status line: one class, toggled by `statusKind`.
        assert!(
            page.contains(".statusline.error"),
            "the error state has a rule"
        );
        assert!(
            page.contains("node.classList.toggle('error', tab.statusKind === 'error')"),
            "the status line follows statusKind"
        );

        // 压缩↔多行 is a pure display switch: its handler must not post.
        let start = page
            .find("$('l2sToggleFormat').addEventListener")
            .expect("the toggle handler");
        let end = start + page[start..].find("});").expect("the handler ends");
        let handler = &page[start..end];
        assert!(
            !handler.contains("post("),
            "the single/multi-line toggle never asks the host: {handler}"
        );
        assert!(
            handler.contains("renderLogOutput"),
            "it re-renders from the pushed output: {handler}"
        );
        assert!(
            page.contains("function compactSql("),
            "the compact form is derived on the page"
        );

        // "发送到 …" reaches the input panes (L32 hand-off), not just the tab.
        assert!(
            page.contains("$('l2sInput').value = sendText"),
            "the log hand-off fills the log input pane"
        );
        assert!(
            page.contains("$('s2jInput').value = sendText"),
            "the SQL hand-off fills the SQL input pane"
        );
    }

    #[test]
    fn the_log_list_follows_the_jblist_row_style() {
        // L2: the rows read like a JBList cell — a 3px type bar, a muted
        // metadata line, the statement, and a 1px rule between rows. The
        // reference has no alternating-row fill and no hover plate; only the
        // selected row is painted.
        let (_host, _guard) = test_host();
        let page = PAGE;
        for needle in [
            "min-height: 40px",
            ".row.sel { background: var(--openidea-bg-selected); }",
            ".row .bar {",
            "width: 3px; flex: 0 0 3px;",
            "background: var(--row-type, var(--openidea-fg-muted));",
            "padding: 12px 9px 12px 5px;",
            ".list[data-mode=\"single\"] .row .content { padding-top: 8px; padding-bottom: 8px; }",
            "list.dataset.mode = state.displayMode || 'keyword_wrap';",
        ] {
            assert!(page.contains(needle), "missing row style {needle}");
        }
        assert!(
            !page.contains(".row:hover"),
            "the reference list has no hover plate"
        );
        // Metadata is 11px muted with monospace sequence/time/duration; the
        // statement is the IDE's own UI font (the reference inherits the JBList
        // font, not the editor font — `--openidea-font-mono` falls back to
        // Courier New in a frame, which read badly) and wraps.
        for needle in [
            "align-items: center; justify-content: flex-start;",
            "gap: 8px; font-size: 11px;",
            ".meta .time, .meta .dur { font-family: var(--openidea-font-mono, monospace); }",
            "font-family: var(--openidea-font-ui, system-ui, sans-serif);",
            "font-size: var(--openidea-font-size, 13px); line-height: 1.45;",
            "white-space: pre-wrap; word-break: break-word;",
            "margin-top: 3px;",
        ] {
            assert!(page.contains(needle), "missing text style {needle}");
        }
        // The statement fragment is tokenised with the shared highlighter, and
        // a selected row projects every fragment onto the selection foreground
        // (the reference drops syntax colours while a row is selected).
        assert!(
            page.contains(
                "import { into as highlightInto, installStyles } from './sql-highlight.js';"
            ),
            "the list rows use the shared lexer"
        );
        assert!(
            page.contains("installStyles();"),
            "the token classes are installed"
        );
        assert!(
            page.contains("highlightInto(sql, row.sql);"),
            "the SQL is coloured"
        );
        assert!(
            page.contains(".row.sel .content span { color: inherit; }"),
            "selection hides the syntax colours"
        );
        // Badges are 8px-radius 10px capsules tinted 16% with the semantic
        // host variable; the slow duration and the error line take the
        // warning/danger ink.
        assert!(
            page.contains("border-radius: 8px; font-size: 10px;"),
            "capsule badges"
        );
        for tint in ["fg-muted", "warning", "danger"] {
            let rule = format!("color-mix(in srgb, var(--openidea-{tint}) 16%, transparent)");
            assert!(page.contains(&rule), "missing {tint} tint");
        }
        // Duration ink has four tiers, keyed off `log.slowThresholdMs`: red at the
        // threshold, orange at half of it, green below, grey when unknown.
        for tier in ["slow", "warn", "ok", "none"] {
            assert!(
                page.contains(&format!(".meta .dur.{tier} {{ color:")),
                "missing duration tier {tier}"
            );
        }
        assert!(
            page.contains("function durationTier(ms, threshold)"),
            "the tiers are decided once"
        );
        assert!(
            !page.contains(".meta .dur.hot"),
            "the old one-tier tint is gone"
        );
        // The database badge, an MCP row and the affected-row count carry the
        // reference's fragment inks, all through host variables.
        for rule in [
            ".meta .db { color: var(--openidea-info); }",
            ".meta .mcp { color: color-mix(in srgb, var(--openidea-link) 50%, var(--openidea-danger)); }",
            ".meta .rows { color: color-mix(in srgb, var(--openidea-link) 55%, var(--openidea-fg-muted)); }",
        ] {
            assert!(page.contains(rule), "missing meta ink {rule}");
        }
        assert!(
            page.contains("err.textContent = '⛔ ' + row.error_text;"),
            "a failed statement carries the warning prefix"
        );
        assert!(
            page.contains("id=\"slowBadge\" class=\"pill danger\""),
            "the slow count is a right-side capsule"
        );
    }

    /// Slice out one page function/rule body so an assertion can be scoped to
    /// it. `PAGE` is one large string and a bare `contains` elsewhere in the
    /// file would pass for the wrong reason (the list rows call the same
    /// highlighter), so the contracts below look at the docked pane only.
    fn page_slice<'a>(page: &'a str, start: &str, end: &str) -> &'a str {
        let at = page
            .find(start)
            .unwrap_or_else(|| panic!("missing page anchor {start:?}"));
        let rest = &page[at..];
        let len = rest
            .find(end)
            .unwrap_or_else(|| panic!("missing page anchor {end:?} after {start:?}"));
        &rest[..len]
    }

    #[test]
    fn the_docked_preview_colours_its_sql_like_the_list() {
        // Reported bug: selecting a row painted the list row with the shared
        // lexer but the docked pane under the list showed the same statement as
        // plain text. The pane was a bare `<textarea>`, which can only hold
        // text, so it never went through `sql-highlight.js`. The fix stacks a
        // read-only `<pre>` behind the textarea and paints it with
        // `highlightInto`; these assertions pin the overlay so the pane cannot
        // silently fall back to plain text again.
        let (_host, _guard) = test_host();
        let page = PAGE;

        // The layer that can hold `sqlv-*` spans exists, and it sits under the
        // editable layer in source order (both are stacked, so paint order is
        // what puts the textarea's caret above the coloured glyphs).
        assert!(
            page.contains(
                "<pre id=\"dockedSqlView\" class=\"dockedsql-view\" aria-hidden=\"true\">"
            ),
            "the docked SQL needs a layer that can hold token spans"
        );
        assert!(
            page.contains("<div class=\"dockedsql-wrap\">"),
            "the two layers share one positioned box"
        );
        let view_at = page.find("<pre id=\"dockedSqlView\"").expect("view layer");
        let area_at = page
            .find("<textarea id=\"dockedSql\"")
            .expect("textarea layer");
        assert!(view_at < area_at, "the pre sits under the textarea");

        // One painter for both layers: the textarea keeps the text (it is the
        // editing layer, and the pin check reads it), the pre gets the coloured
        // copy from the shared lexer.
        let paint = page_slice(page, "function paintDockedSql(text)", "\n      }");
        assert!(
            paint.contains("highlightInto($('dockedSqlView'), text);"),
            "the docked SQL must go through the shared lexer"
        );
        assert!(
            paint.contains("if (area.value !== text) { area.value = text; }"),
            "the textarea stays the editing layer"
        );
        assert!(
            paint.contains("syncDockedScroll();"),
            "a repaint re-copies the scroll offsets"
        );

        // The selection path — `selectLine` → `refreshDockedPreview` — writes
        // through that painter, including both empty branches that used to blank
        // the textarea only and would otherwise leave the previous row's colours
        // on the view.
        let refresh = page_slice(
            page,
            "function refreshDockedPreview()",
            "function openDockedPreview()",
        );
        assert_eq!(
            refresh.matches("paintDockedSql(").count(),
            3,
            "the row branch and both empty branches paint both layers"
        );
        assert!(
            refresh.contains("paintDockedSql(sql);"),
            "the selected row's SQL is what gets coloured"
        );
        assert!(
            !refresh.contains("area.value ="),
            "no branch may write the textarea without painting the view"
        );
        // Pin/restore semantics are untouched: a pinned pane still stops
        // following before any document is written.
        assert!(refresh.contains("if (dockedPinned) {"));
        assert!(refresh.contains("setDockedStatus(L.dockedPinned || '');"));
        assert!(refresh.contains("$('dockedRestore').hidden = false;"));

        // Editing and scrolling keep the two layers together: `input` repaints
        // (so highlighting survives a hand edit) and `scroll` copies the
        // offsets (so a long statement cannot show two alignments).
        assert!(
            page.contains("paintDockedSql($('dockedSql').value);"),
            "an edit repaints the coloured layer"
        );
        assert!(
            page.contains("$('dockedSql').addEventListener('scroll', syncDockedScroll);"),
            "the view follows the textarea's scroll"
        );
        let sync = page_slice(page, "function syncDockedScroll()", "\n      }");
        assert!(sync.contains("view.scrollTop = area.scrollTop;"));
        assert!(sync.contains("view.scrollLeft = area.scrollLeft;"));

        // Closing the pane clears both layers, so a reopen cannot flash the
        // previously selected row.
        let close = page_slice(
            page,
            "function closeDockedPreview()",
            "function toggleDockedPreview()",
        );
        assert!(
            close.contains("paintDockedSql('');"),
            "closing the pane clears the coloured layer"
        );

        // The layers have to line up: identical font, padding, line height and
        // `white-space: pre` on both, and only the textarea may take pointer
        // events (a hit-testable view would swallow caret clicks).
        let shared = page_slice(page, ".dockedsql, .dockedsql-view {", "}");
        for rule in [
            "padding: 6px 8px",
            "white-space: pre",
            "overflow: auto",
            "font: var(--openidea-font-size, 13px)/1.5 var(--openidea-font-mono, monospace)",
        ] {
            assert!(shared.contains(rule), "the layers must share {rule}");
        }
        let view_css = page_slice(page, "\n    .dockedsql-view {", "}");
        assert!(
            view_css.contains("pointer-events: none;"),
            "the highlighter layer must not take clicks from the textarea"
        );
        let area_css = page_slice(page, ".dockedsql {\n", "}");
        assert!(
            area_css.contains("color: transparent;"),
            "the textarea contributes the caret, not the glyphs"
        );
        assert!(
            area_css.contains("caret-color: var(--openidea-fg);"),
            "the caret stays visible over the coloured text"
        );
        assert!(
            page.contains(".dockedsql::selection { background: var(--openidea-bg-selected); color: var(--openidea-fg); }"),
            "a selection stays readable instead of hiding the glyphs"
        );
    }

    #[test]
    fn the_row_metadata_is_a_left_aligned_flow() {
        // The reference row header is one left-to-right flow:
        // #seq time duration [db] (rows) ⨉N ×N N+1 [file:line] [Class#method].
        // The duration is *not* a right-aligned corner badge; the only
        // right-aligned element of the panel is the slow capsule.
        let (_host, _guard) = test_host();
        let page = PAGE;
        let meta_start = page.find("    .meta {").expect("the meta rule");
        let meta_end = page.find(".meta .seq").expect("the next meta rule");
        let meta = &page[meta_start..meta_end];
        assert!(meta.contains("justify-content: flex-start;"), "{meta}");
        assert!(!meta.contains("space-between"), "{meta}");
        assert!(!meta.contains("margin-left: auto"), "{meta}");
        assert!(
            !page.contains(".meta .dur { margin-left"),
            "the duration stays in the flow"
        );
        // The slow count is no longer pushed right inside a filter row: it is the
        // first control of the toolbar's right edge (lane L32).
        assert!(
            !page.contains("#slowBadge { margin-left: auto; }"),
            "the slow count lives in the toolbar's right group"
        );

        let build_start = page
            .find("function buildRow(row, slowThreshold, isMember, badgeDetail)")
            .unwrap();
        let build_end = page.find("function formatMs(ms)").unwrap();
        let build = &page[build_start..build_end];
        let seq = build.find("makePart('seq'").expect("seq");
        let time = build.find("makePart('part time'").expect("time");
        let dur = build.find("dur.className = 'dur'").expect("duration");
        let badge = build.find("makePart('badge dedupe'").expect("a badge");
        let source = build.find("makePart('part src'").expect("source");
        let method = build
            .find("makePart('part method focusable'")
            .expect("method");
        assert!(seq < time, "seq before time");
        assert!(time < dur, "duration right after the time");
        assert!(dur < badge, "badges after the duration");
        assert!(badge < source, "the source comes after the badges");
        assert!(source < method, "[file:line] before [Class#method]");
    }

    #[test]
    fn the_row_header_matches_the_reference_shape() {
        // `SqlEntryPresentation.headerFragments` (lane L32): the sequence bare,
        // the timestamp bracketed, the duration with its unit, then the database
        // badge; the statement folds to three lines with `… (+N)` on the third.
        let (_host, _guard) = test_host();
        let page = PAGE;
        assert!(
            page.contains("makePart('seq', '#' + row.seq)"),
            "the sequence is bare"
        );
        assert!(
            page.contains("makePart('part time', '[' + (row.time || '-') + ']')"),
            "the timestamp is bracketed"
        );
        // `12ms`: the unit comes from the locale, and an unknown duration draws
        // the reference's em dash.
        assert!(
            page.contains("formatMs(row.duration_ms) + (L.durationUnit || 'ms')"),
            "the duration carries its unit"
        );
        assert!(page.contains("? '—'"), "unknown duration is an em dash");
        // The database badge (T-SqlLogDbTypeBadge) states the row's own
        // connection fact and nothing else: `row.db` is what the host derived
        // from the agent's `url`, `badgeDetail` is the display gate, and a row
        // without a URL draws no badge at all — never the configured dialect.
        assert!(page.contains("var dbText = dbBadge(row.db, badgeDetail);"));
        assert!(
            page.contains("var full = db || '';"),
            "no invented database"
        );
        assert!(
            page.contains("if (!full) { return ''; }"),
            "a row without a URL shows no badge"
        );
        assert!(
            page.contains("var text = badgeDetail ? full : full.split(' · ')[0];"),
            "the detail switch cuts at the separator, like formatDatabaseFragment"
        );
        assert!(
            !page.contains("var engine = dialect || '';"),
            "the configured dialect is no longer the badge"
        );
        // Folding: three clause lines with a muted `… (+N)` tail, prepared by the
        // host (`rows::fold_keyword_wrap`); the page renders the pair as-is.
        assert!(
            page.contains("if (row.sqlTail) {"),
            "the page appends the host's tail"
        );
        assert_eq!(
            super::rows::fold_keyword_wrap("a\nb\nc\nd\ne"),
            ("a\nb\nc".to_string(), " … (+2)".to_string()),
            "three lines and the hidden count"
        );
        assert!(
            !page.contains("sql.title = row.sql;"),
            "the SQL is not repeated in a native hover tooltip (2026-12-24)"
        );
        assert!(
            !page.contains("actual.title = row.actual_sql;"),
            "nor is the ShardingSphere copy"
        );
        assert!(
            page.contains(".sql .sqlTail { color: var(--openidea-fg-muted); }"),
            "the tail is muted"
        );
        // `(N rows)`, the reference's affected-row fragment.
        assert!(page.contains("'(' + row.rows_affected + ' ' + (L.rowsSuffix || 'rows') + ')'"));
    }

    #[test]
    fn the_status_line_uses_the_reference_wording() {
        // `CaptureStatusBar` (lane L32): the left segment is the console channel
        // (`控制台：已扫描 N 行`) and the right one the enhanced channel
        // (`增强：未开启` while it is off). The attached-console count that the
        // reference prints first is not available to this build, so it is not
        // printed rather than guessed.
        let (_host, _guard) = test_host();
        use crate::i18n::t_in;
        assert_eq!(
            t_in("zh-CN", "view.logs.status.console_prefix"),
            "控制台：已扫描"
        );
        assert_eq!(
            t_in("en", "view.logs.status.console_prefix"),
            "Console: scanned"
        );
        assert_eq!(t_in("zh-CN", "view.logs.status.agent_off"), "增强：未开启");
        assert_eq!(
            t_in("en", "view.logs.status.agent_events_prefix"),
            "Enhanced: received"
        );
        let labels = labels_json();
        for key in [
            "statusConsolePrefix",
            "statusConsoleSuffix",
            "statusAgentOff",
            "statusAgentEventsPrefix",
            "statusAgentGate",
            "statusAgentNoHooks",
            "statusAgentIdle",
        ] {
            assert!(labels.get(key).is_some(), "missing label {key}");
        }
        let page = PAGE;
        assert!(
            page.contains("(L.statusConsolePrefix || '') + ' ' + (s.console_lines || 0)"),
            "the console segment is prefix + scanned count"
        );
    }

    #[test]
    fn the_row_header_shows_the_class_and_method_and_filters_on_click() {
        let (_host, _guard) = test_host();
        let page = PAGE;
        // The chip container sits in the filter row, before the slow capsule.
        assert!(
            page.contains("id=\"focusChips\" class=\"chips\""),
            "the chip container is in the filter row"
        );
        // The row header draws [Class#method] from class_simple + method, and a
        // row that states none draws nothing.
        assert!(page.contains("row.class_simple && row.method"));
        assert!(page.contains("'[' + row.class_simple + '#' + row.method + ']'"));
        assert!(page.contains("setFocus('method', row.focus_key)"));
        assert!(page.contains("setFocus('request', row.request_id)"));
        // A chip carries an × and rides the same `filter` op.
        assert!(page.contains("close.className = 'fclose'"));
        assert!(page.contains("close.textContent = '×'"));
        assert!(page.contains("function clearFocus()"));
        assert!(
            page.contains("focus: ui.focus"),
            "the chip rides the filter op"
        );

        let labels = labels_json();
        for key in [
            "menuJumpJava",
            "menuJumpXml",
            "menuFocusMethod",
            "menuFocusRequest",
            "menuDelete",
            "menuBlockMethod",
            "menuSuppress",
            "focusMethodPrefix",
            "focusRequestPrefix",
            "focusClear",
            "blockedPrefix",
            "blockedClear",
        ] {
            assert!(labels.get(key).is_some(), "missing label {key}");
        }
    }

    #[test]
    fn the_context_menu_offers_the_row_actions_and_disables_what_the_row_lacks() {
        let (_host, _guard) = test_host();
        let page = PAGE;
        for act in [
            "jump-java",
            "jump-xml",
            "focus-method",
            "focus-request",
            "focus-template",
            "delete-line",
            "block-method",
            "suppress-sql",
            "copy-sql",
            "copy-time",
            "send-sql-to-java",
            "send-log-to-sql",
            "export",
        ] {
            assert!(
                page.contains(&format!("data-act=\"{act}\"")),
                "missing menu item {act}"
            );
        }
        // The reference's twelve row actions in its order
        // (`SqlLogPanelActions.showContextMenu`), plus this port's
        // mute-method item (the `blocked` feature has no reference row action).
        let menu_start = page.find("id=\"ctxMenu\"").expect("context menu");
        let menu_end = menu_start + page[menu_start..].find("</div>").expect("menu ends");
        let menu = &page[menu_start..menu_end];
        let mut previous = 0;
        for act in [
            "copy-sql",
            // E-11: the 14th action — the statement in one of the three
            // display shapes, right under "Copy SQL".
            "copy-sql-mode",
            "copy-time",
            "delete-line",
            "block-method",
            "suppress-sql",
            "send-sql-to-java",
            "send-log-to-sql",
            "jump-java",
            "jump-xml",
            "focus-method",
            "focus-request",
            "focus-template",
            "export",
        ] {
            let at = menu
                .find(&format!("data-act=\"{act}\""))
                .unwrap_or_else(|| panic!("missing {act}"));
            assert!(at >= previous, "{act} is out of the reference order");
            previous = at;
        }
        assert_eq!(
            menu.matches("<button").count(),
            14,
            "thirteen row actions + mute"
        );
        // An item is disabled exactly when the row does not state the dimension.
        // The two jumps ask for the row's source, not for a resolved file: the
        // host reads the counterpart from disk on the click when the index has
        // not fed it (lane P28), so gating them on `jump_file` / `xml_file` left
        // both entries dead in a session whose index is still empty.
        assert!(page.contains("enableItem('jump-java', !!(row && row.focus_key))"));
        assert!(page.contains("enableItem('jump-xml', !!(row && row.focus_key))"));
        assert!(page.contains("enableItem('focus-method', !!(row && row.focus_key))"));
        assert!(page.contains("enableItem('focus-request', !!(row && row.request_id))"));
        assert!(page.contains("enableItem('block-method', !!(row && row.focus_key))"));
        assert!(page.contains("enableItem('suppress-sql', !!(row && row.sql))"));
        assert!(page.contains(".ctxmenu button[disabled]"));
        // The host ops the items post.
        for op in [
            "jump-java",
            "jump-xml",
            "delete-line",
            "block-method",
            "suppress-sql",
        ] {
            assert!(page.contains(&format!("op: '{op}'")), "missing op {op}");
        }
    }

    #[test]
    fn the_log_page_uses_no_literal_colours() {
        // Everything visual rides on the host's `--openidea-*` variables, so a
        // theme switch recolours the panel without touching the page.
        let (_host, _guard) = test_host();
        let page = PAGE;
        for needle in ["#6C707E", "#DB3B4B", "#208A3C", "#F2FCF3", "rgb(", "hsl("] {
            assert!(!page.contains(needle), "literal colour {needle}");
        }
    }

    #[test]
    fn the_preview_tab_carries_the_workbench_ui() {
        let (_host, _guard) = test_host();
        let page = PAGE;
        // Lane L42: the workbench is one module (`web/preview.js` plus its
        // `web/preview.css`) mounted on the fifth tab, so the DOM assertions
        // follow it there and the panel page keeps only the mount host.
        let module = PREVIEW_JS;
        let css = PREVIEW_CSS;
        assert!(
            page.contains("id=\"panelPreview\""),
            "the fifth tab keeps its mount host"
        );
        assert!(
            page.contains("import { mountPreview } from './preview.js'"),
            "the panel page imports the module"
        );
        assert!(
            page.contains("mountPreview($('panelPreview'), { post: post })"),
            "the module mounts on the fifth tab"
        );
        assert!(
            page.contains("href=\"./preview.css\""),
            "the panel page loads the shared stylesheet"
        );
        // The input pane: statement box plus the four actions the IntelliJ
        // panel's top half has.
        for id in [
            "pvInput",
            "pvResolve",
            "pvFormat",
            "pvLoadFile",
            "pvClear",
            "pvOpenDialog",
        ] {
            assert!(module.contains(&format!("id=\"{id}\"")), "missing {id}");
        }
        // The preview pane (lane L35b follows the reference order): meta row,
        // then Copy SQL / Format / Display mode / Explain / Refresh with Export
        // and Rollback behind "More", then the degradation strip, the two
        // columns and the status-only footer.
        for id in [
            "pvDialectChip",
            "pvCopy",
            "pvFormatPreview",
            "pvMode",
            "pvExplain",
            "pvRefresh",
            "pvMore",
            "pvMoreMenu",
            "pvExport",
            "pvDiff",
            "pvShare",
            // `pvQualify` / `pvRollback` are gone since B-01: this build cannot
            // honour either, and a menu of dead buttons is worse than a shorter
            // menu (see workbench's `the_preview_page_wears_the_reference_layout`).
            "pvBanner",
            "pvBannerText",
            "pvBannerClose",
            "pvParamsList",
            "pvTabActions",
            "pvTabExecute",
            "pvTabBody",
            "pvStatus",
        ] {
            assert!(module.contains(&format!("id=\"{id}\"")), "missing {id}");
        }
        for tab in ["sql", "raw", "columns"] {
            assert!(
                module.contains(&format!("data-pvtab=\"{tab}\"")),
                "missing inner tab {tab}"
            );
        }
        // Lane L27: the parameter column is editable, rebinds through the host
        // and imports a comma/newline separated list from the clipboard; when
        // the clipboard API is absent the import button is greyed with the
        // reason, and the rollback entry explains why it is disabled.
        assert!(css.contains("pv-param-input"), "editable parameter inputs");
        assert!(module.contains("op: 'preview-params'"), "the rebind op");
        assert!(
            module.contains("navigator.clipboard.readText()"),
            "the clipboard read"
        );
        // The import entry is the "more" menu item: with no parameters (or no
        // clipboard API) it is greyed and its tooltip says why.
        assert!(module.contains("moreImport.disabled"), "the degrade branch");
        assert!(
            module.contains("split(/[\\r\\n,]+/)"),
            "comma/newline parsing"
        );
        // B-01 dropped rollback and qualify instead of shipping them disabled
        // (no primary-key metadata here, and qualifying belongs to the renderer).
        assert!(
            !module.contains("op: 'preview-rollback'"),
            "the rollback entry is gone"
        );
        assert!(
            !module.contains("labels.qualifyNote"),
            "the qualify entry is gone"
        );
        assert!(module.contains("op: 'preview-diff'"), "the diff op");
        assert!(module.contains("op: 'preview-share'"), "the share op");
        assert!(
            module.contains("op: 'ai-context', idents: true"),
            "the AI-context pair posts"
        );
        assert!(module.contains("op: 'dml-impact'"), "the DML impact op");
        // B-01 removed the entry outright: the renderer owns the flag, so there
        // is nothing for this page to disable.
        assert!(
            !module.contains("qualifyBtn.disabled"),
            "Qualify is gone, not disabled"
        );
        assert!(
            !module.contains("op: 'preview-qualify'"),
            "the page never asks for qualify"
        );
        // Explain stays disabled with the reason in its tooltip; the page has
        // no external link, no storage and builds no markup from data.
        assert!(
            module.contains("pvSig"),
            "the tab body is signature guarded"
        );
        // B-02: Explain is a live entry that posts its op; it is disabled only
        // for a render with no statement (`applyModel`).
        assert!(
            module.contains("on('pvExplain', function () { post({ op: 'preview-explain' }); });"),
            "the entry asks the host for the explain report"
        );
        assert!(
            module.contains("explainButton.disabled = !m.sql;"),
            "an empty render is the only reason it is disabled"
        );
        assert!(
            module.contains("id=\"pvBanner\" role=\"status\" hidden"),
            "the degradation strip starts hidden"
        );
        assert!(
            module.contains("buttons[i].getAttribute('data-pvtab')"),
            "the three result tabs stay module-side"
        );
        assert!(
            page.contains("openidea.postMessage"),
            "the page talks to the plugin only"
        );
        for (what, text) in [
            ("panel page", page),
            ("preview module", module),
            ("preview stylesheet", css),
        ] {
            for needle in [
                "http://",
                "https://",
                "localStorage",
                "sessionStorage",
                "fetch(",
                "XMLHttpRequest",
                "innerHTML",
                "outerHTML",
                "insertAdjacentHTML",
                "eval(",
            ] {
                assert!(!text.contains(needle), "{what} must not contain {needle}");
            }
        }
    }

    #[test]
    fn the_select_tab_request_survives_until_the_page_reports_its_tab() {
        let (host, _guard) = test_host();
        crate::views::workbench::request_tab();
        handle_panel_message(&host, "{\"op\":\"ready\"}").unwrap();
        assert_eq!(state_of(&host)["selectTab"], "preview");
        // Every push keeps the request until the page confirms.
        handle_panel_message(&host, "{\"op\":\"ready\"}").unwrap();
        assert_eq!(state_of(&host)["selectTab"], "preview");
        handle_panel_message(&host, "{\"op\":\"tab\",\"tab\":\"preview\"}").unwrap();
        handle_panel_message(&host, "{\"op\":\"ready\"}").unwrap();
        assert!(
            state_of(&host)["selectTab"].is_null(),
            "the page confirmed its tab, so the request is done"
        );
    }

    #[test]
    fn a_tab_report_formats_a_handed_off_statement() {
        // Lane L34: `open-workbench` / `open-line` / `preview-sql` set the
        // model and ask for the preview tab; the page's `tab` report is where
        // the hand-off lands, and `render.formatOnPreview` (default on)
        // formats it before the push.
        let (host, _guard) = test_host();
        let input = "select id from t where a = 1";
        crate::views::workbench::set_model(crate::views::workbench::WorkbenchModel::new(
            input,
            Vec::new(),
            "MySQL",
        ));
        crate::views::workbench::request_input_replace();
        handle_panel_message(&host, "{\"op\":\"tab\",\"tab\":\"preview\"}").unwrap();
        let preview = &state_of(&host)["tabs"]["preview"];
        let sql = preview["model"]["sql"].as_str().expect("the model sql");
        assert_ne!(sql, input, "the handed-off statement is formatted");
        assert!(sql.to_uppercase().contains("SELECT"), "{sql}");
        assert_eq!(
            preview["replaceInput"], true,
            "the input box is rewritten with the formatted statement too"
        );
    }

    #[test]
    fn a_tab_report_keeps_the_handed_off_statement_when_formatting_is_off() {
        let (host, _guard) = test_host();
        host.set_setting("render.formatOnPreview", "false");
        let input = "  select id\nfrom t where a=1  ";
        crate::views::workbench::set_model(crate::views::workbench::WorkbenchModel::new(
            input,
            Vec::new(),
            "MySQL",
        ));
        crate::views::workbench::request_input_replace();
        handle_panel_message(&host, "{\"op\":\"tab\",\"tab\":\"preview\"}").unwrap();
        // Nothing to format means no extra push; the model is read directly and
        // the next state (a `ready`, a filter, a capture refresh) carries it.
        assert_eq!(
            crate::views::workbench::model().sql,
            input,
            "with the setting off the statement is byte-identical"
        );
        handle_panel_message(&host, "{\"op\":\"ready\"}").unwrap();
        assert_eq!(
            state_of(&host)["tabs"]["preview"]["model"]["sql"],
            input,
            "the pushed state keeps every byte too"
        );
    }

    #[test]
    fn the_bare_ops_of_the_log_panel_do_not_touch_the_preview() {
        let (host, _guard) = test_host();
        set_log_text(MIXED_LOG);
        crate::views::workbench::set_model(crate::views::workbench::WorkbenchModel::new(
            "select keep",
            Vec::new(),
            "MySQL",
        ));
        handle_panel_message(
            &host,
            "{\"op\":\"preview-render\",\"text\":\"select keep\"}",
        )
        .unwrap();
        // `clear` empties the log buffer; the preview model stays.
        handle_panel_message(&host, "{\"op\":\"clear\"}").unwrap();
        assert_eq!(crate::views::workbench::model().sql, "select keep");
        assert_eq!(
            state_of(&host)["tabs"]["preview"]["model"]["sql"],
            "select keep"
        );
    }

    #[test]
    fn the_state_rows_carry_the_logger_source_thread_and_request() {
        let (host, _guard) = test_host();
        set_log_text(SOURCED_LOG);
        handle_panel_message(&host, "{\"op\":\"ready\"}").unwrap();
        let state = state_of(&host);

        let line = first_line_with(&snapshot().entries, "FROM users");
        let row = row_of_line(&state, line);
        assert_eq!(row["class_simple"], "UserMapper");
        assert_eq!(row["method"], "selectById");
        assert_eq!(row["class_name"], "c.e.m.mapper.UserMapper");
        assert_eq!(row["focus_key"], "c.e.m.mapper.UserMapper#selectById");
        assert_eq!(row["thread"], "nio-8080-exec-1");
        assert_eq!(row["request_id"], "", "this row states no id");

        let line = first_line_with(&snapshot().entries, "FROM orders");
        let row = row_of_line(&state, line);
        assert_eq!(row["class_simple"], "OrderMapper");
        assert_eq!(row["request_id"], "abc123");
    }

    /// Builds `rows` rows of the two-line MyBatis shape the panel parses.
    fn log_text_of(rows: usize) -> String {
        let mut text = String::new();
        for index in 0..rows {
            text.push_str(&format!(
                "2026-11-25 21:00:01.001 DEBUG 4242 --- [nio-8080-exec-1] \
                 c.e.m.mapper.UserMapper.selectById : ==>  Preparing: SELECT c{index} FROM t WHERE id = ?\n"
            ));
            text.push_str(&format!(
                "2026-11-25 21:00:01.001 DEBUG 4242 --- [nio-8080-exec-1] \
                 c.e.m.mapper.UserMapper.selectById : ==> Parameters: {index}(Integer)\n"
            ));
        }
        text
    }

    /// Sets `text` as the log, warms the parse once (a real session parses on the
    /// first push), then returns the fastest of three full pushes: parse + rows +
    /// focus + index queries + JSON. The index is empty here, which is the common
    /// case; a filled index only replaces empty hash lookups with small ones.
    fn fastest_push_of(text: &str) -> (std::time::Duration, Value) {
        set_log_text(text);
        let _ = push_state();
        let mut best = std::time::Duration::MAX;
        let mut state = Value::Null;
        for _ in 0..3 {
            let started = std::time::Instant::now();
            state = build_state(&WaitKey::here());
            best = best.min(started.elapsed());
        }
        (best, state)
    }

    #[test]
    fn a_five_thousand_row_push_stays_within_the_budget() {
        let (host, _guard) = test_host();
        host.set_setting("logs.pageSize", "5000");
        let (best, state) = fastest_push_of(&log_text_of(5000));
        println!("5k-row push (best of 3): {best:?}");
        assert_eq!(state["rows"].as_array().unwrap().len(), 5000);
        // Measured ~180 ms for 5000 shown rows in a debug build (the shipped
        // wasm is optimised); this machine reads ~425 ms with nothing else
        // running, and a loaded suite pushed it past the old 800 ms bound.
        // The number is therefore a sanity ceiling only (a quadratic push is
        // seconds, so 1.5 s still catches it) — the *shape* of the cost is
        // guarded by `doubling_the_rows_does_not_more_than_triple_the_push`,
        // which compares two readings taken under the same load and cannot be
        // moved by a busy machine.
        assert!(
            best < std::time::Duration::from_millis(1500),
            "5k-row push took {best:?}"
        );
    }

    /// The budget above is a wall-clock reading, so a busy machine can cross it
    /// without the work getting slower — that is how this test went red on CI
    /// while passing locally. The shape of the cost is the part that must hold
    /// regardless of load: **twice the rows must not cost much more than twice
    /// the time**. Both readings come from the same process under the same load,
    /// so contention cancels out, and a quadratic regression (4× for 2× rows)
    /// trips the 3× bound while linear work (measured ~1.9×) stays far below it.
    #[test]
    fn doubling_the_rows_does_not_more_than_triple_the_push() {
        let (host, _guard) = test_host();
        host.set_setting("logs.pageSize", "5000");
        let (half, _) = fastest_push_of(&log_text_of(2500));
        let (full, state) = fastest_push_of(&log_text_of(5000));
        assert_eq!(state["rows"].as_array().unwrap().len(), 5000);
        println!(
            "2.5k {half:?} → 5k {full:?} (ratio {:.2})",
            full.as_secs_f64() / half.as_secs_f64()
        );
        assert!(
            full.as_secs_f64() < half.as_secs_f64() * 3.0,
            "doubling the rows cost {full:?} against {half:?} for half — that is \
             super-linear work, not load"
        );
    }

    #[test]
    fn the_page_draws_the_l26_actions_and_the_interaction_state() {
        let (_host, _guard) = test_host();
        let page = PAGE;
        // The two pause concepts stay separate: refresh pause (existing
        // `paused`) and follow pause (`atBottom` / `follow`).
        assert!(page.contains("scrollTop + list.clientHeight >= list.scrollHeight - 4"));
        assert!(page.contains("var follow = true;"));
        assert!(page.contains("post({ op: 'follow', follow: false })"));
        assert!(page.contains("post({ op: 'scroll-end' })"));
        // The sort entry is a radio popup over the host's seven modes (lane A),
        // not the old two-way toggle: the popup is rebuilt from
        // `labels.sortOptions`, marks the current mode, and posts the token.
        assert!(page.contains("var sortMode = 'time_asc';"));
        assert!(page.contains("var mode = state.sort || 'time_asc';"));
        assert!(page.contains("function renderSortMenu()"));
        assert!(page.contains("L.sortOptions"));
        assert!(page.contains("item.setAttribute('data-sort', option.token)"));
        assert!(page.contains("post({ op: 'sort', sort: sortMode })"));
        assert!(page.contains("L.sortLabel"));
        // Icon-only (the reference's toolbar): no visible label next to the
        // icon; the menu carries the check mark and the tooltip names the
        // active option.
        assert!(!page.contains("sortBtnText"));
        // The eye-off toolbar action opens the suppression manager (lane E) —
        // it used to drop a muted-methods popup, replaced by the dialog.
        assert!(page.contains("id=\"blockedBtn\""));
        assert!(page.contains("post({ op: 'manage-suppress' })"));
        assert!(!page.contains("id=\"blockedMenu\""), "the popup is gone");
        // The muted-methods chip still offers a restore-all action.
        assert!(page.contains("post({ op: 'clear-blocked' })"));
        // The group badges are clickable and post toggle-group with the kind.
        assert!(page.contains("badgeButton(dedupeText, 'dedupe', dedupeTitle"));
        assert!(page.contains("badgeButton(groupText, 'group', groupTitle"));
        assert!(page.contains("kind: 'dedupe'"));
        assert!(page.contains("kind: 'group'"));
        assert!(page.contains("content.classList.add('member')"));
        // The capture button is one icon button whose glyph follows the state:
        // "capture is on" is connected, waiting for the target application, *or*
        // the Run console channel — one predicate (`captureActive`), read by
        // `updateLabels` and by the click alike. The three-way rule itself is
        // pinned by `the_capture_button_counts_the_console_channel`.
        assert!(page.contains("post({ op: active ? 'capture-stop' : 'capture-start' })"));
        assert!(page.contains("function captureActive(status)"));
        assert!(page.contains("setHidden($('captureRunIcon'), active)"));
        // `SVGElement` has no `hidden` IDL property: `node.hidden = true` sets an
        // expando and leaves the attribute (and the glyph) alone, which is why
        // the entry sat on the play triangle forever. The page must toggle the
        // attribute, never assign the property.
        assert!(page.contains("node.setAttribute('hidden', '')"));
        assert!(
            !page.contains("Icon').hidden"),
            "an SVG's `hidden` is not a property: toggle the attribute"
        );
        // Lane A → lane L1 (API 1.21): a refused capture start waits for the
        // target application and the **host** retries on a ladder
        // (`capture::retry`, driven by `host::schedule`); the page renders the
        // tier from `status.capture_waiting.retryMs` and owns no timer. The tiers
        // themselves are pinned by `the_ladder_asks_the_host_for_2_4_8_then_10_seconds`.
        assert!(page.contains("s.capture_waiting"));
        assert!(live_line(page, "function captureRetryDelayMs(waiting) {"));
        assert!(
            !live_line(page, "captureRetryTimer = setTimeout("),
            "the page is pacing the retry again: `host::schedule` is the only \
             timer that survives a closed window, and a page-side tier is a \
             second copy of a value the host already owns"
        );
        assert!(
            !live_line(page, "post({ op: 'capture-retry' })"),
            "the page posts `capture-retry`, which the host no longer dispatches"
        );
        // The drain tick: the host's `websocket-ready` is one-shot per arriving
        // frame, so a lost wake would leave frames staged forever. The page ticks
        // a drain while the enhanced channel is on.
        assert!(page.contains("post({ op: 'capture-poll' })"));
        assert!(page.contains("}, 500);"));
        assert!(page.contains("syncCapturePoll(state)"));
        // Settings and help have real feedback paths, not dead buttons.
        assert!(page.contains("post({ op: 'settings' })"));
        assert!(page.contains("post({ op: 'help' })"));
        // The status line names the follow state.
        assert!(page.contains("right = L.followOff || ''"));
        // The scroll-to-bottom tooltip names the follow state too.
        assert!(page.contains("$('scrollEndBtn').title = follow ? (L.followOn"));
    }

    /// 车道 capture-button：「点关闭没反应」的两道守卫。
    ///
    /// Stop 点击原先**一帧都不画**：标签等宿主自己推的那一帧，而宿主在负载下
    /// 可以晚几十秒（实测 0.3 s … 31.8 s），于是一个正常工作的停止和一个死按钮
    /// 在用户眼里完全一样。两条守卫，都是后来改动很容易顺手删掉的那类：
    ///
    /// 1. 点击先画自己的一帧（`stopOptimistically` → 正在停止…）；
    /// 2. 「同一时刻只允许一个 retry 在飞」，否则插件的命令队列会在点击前面堆
    ///    起来（真机 A/B：22.4 s / 22.5 s 对 1.6 s / 2.1 s）。lane L1 之后这条
    ///    由宿主侧的结构保证（下一拍只在拨号返回后才 arm），页面里那份在飞闸
    ///    已删——所以这里反向守「它不许回来」。
    #[test]
    fn capture_button_stop_answers_the_click_and_bounds_the_retry_tick() {
        let (_host, _guard) = test_host();
        let page = PAGE;
        // 1. 点击自己的一帧。
        assert!(
            live_line(page, "if (active) { stopOptimistically(); }"),
            "the Stop click no longer paints its own frame: the label waits for \
             the host's push again, and a late push reads as a dead button"
        );
        assert!(
            live_line(page, "labelIconButton(captureBtn, L.captureStopping"),
            "the stopping label is not bound to the button"
        );
        assert!(
            live_line(page, "current.status.capture_waiting = null;"),
            "the click no longer drops the local wait, so the retry tick keeps \
             queueing dials behind the stop it just posted"
        );
        // 2. 「同一时刻只有一个 retry 在飞」这条现在是**结构性**的（lane L1）：
        //    下一拍只在 `capture_start::retry` 返回之后才 arm，所以页面里那份
        //    在飞闸（`captureRetryInFlight` + 8 s 过期）连同它的页面定时器一起
        //    删掉了。它自己的守卫在 `capture::retry`（真 `MockHost` 的
        //    `timers()` 驱动）。这里拦的是「又搬回页面」。
        assert!(
            !page.contains("captureRetryInFlight"),
            "the in-flight latch is back in the page: it belongs to the host's \
             ladder, where the next beat can only be armed after the dial returned"
        );
        assert!(
            !page.contains("noteRetryAnswered"),
            "the page is answering retry beats again"
        );
        // 标签文案在宿主侧，两种语言都得有；缺了按钮就只剩英文兜底。
        assert!(
            labels_json()["captureStopping"].is_string(),
            "the stopping label is missing from the host's label map"
        );
    }

    /// 真机报障（2026-12-10）：关闭「增强捕获」后点「捕获」，按钮图标不变。
    ///
    /// `log.enhancedCapture` 关掉后 agent 永不拨号，于是
    /// `agent_connected === false`、`capture_waiting === null` —— 而 `active`
    /// 只认这两个字段，唯一还开着的通道 `capture_channel === 'run_console'`
    /// 不在判定里。后果不止是图标：**点击自己用同一份判定决定投哪个 op**，
    /// 所以增强关闭时它永远投 `capture-start`，连「停止」都投不出去。
    ///
    /// `live_line` 是硬要求：把判定注释掉、`contains` 照样命中（反向验证时
    /// 就踩过这个假绿）。
    ///
    /// `run_console.gated` 是宿主那句 `!console_capture_on()`。少了它，订阅在
    /// 「停止」之后依然活着，通道本身会一直宣称捕获开着 —— 停止永远落不了地。
    #[test]
    fn the_capture_button_counts_the_console_channel() {
        let (_host, _guard) = test_host();
        let page = PAGE;

        assert!(
            live_line(page, "function captureActive(status) {"),
            "the page lost the one place that answers \"is capture on\""
        );
        assert!(
            live_line(
                page,
                "var active = !!(s.agent_connected || s.capture_waiting"
            ),
            "the predicate no longer counts the agent channel"
        );
        assert!(
            live_line(page, "|| (s.capture_channel === 'run_console'"),
            "the predicate ignores the Run console — the only channel left once \
             `log.enhancedCapture` is off, and the reason the glyph stayed on play \
             after a click that had worked"
        );
        assert!(
            live_line(page, "&& !(s.run_console && s.run_console.gated)));"),
            "the console channel must follow the host's `gated`, or Stop can never \
             land: the subscription stays live after a stop"
        );
        // 两个读者都得走它：画图标的那一个，和决定投哪个 op 的那一个。
        assert!(
            live_line(page, "var active = captureActive(status);"),
            "`updateLabels` answers on its own again"
        );
        assert!(
            live_line(page, "var active = captureActive(s);"),
            "the click answers on its own again, so with the switch off it can only \
             ever post capture-start"
        );
        assert!(
            live_line(
                page,
                "post({ op: active ? 'capture-stop' : 'capture-start' });"
            ),
            "the click stopped posting the op it decided on"
        );
    }

    /// 车道 capture-retry-backoff → lane L1（API 1.21）：退避阶梯从页面
    /// `setTimeout` 搬到宿主 `host::schedule`，页面只剩渲染。
    ///
    /// 档位本身（2 → 4 → 8 → 10 封顶、同 id 替换、停止时 cancel、两窗口不串）
    /// 由 `capture::retry` 的真 `MockHost` 用例钉住——那是唯一能看到「插件到底
    /// 向宿主申请了多少毫秒」的地方，静态读页面里的字面量证明不了这件事。
    ///
    /// 这里守的是**分层**，也就是后来最容易糊回去的那几处：
    ///
    /// 1. 页面不许再排定时器：`host::schedule` 才是能跨窗口存活的那个，
    ///    页面里的一份档位是宿主已有值的第二份副本（就是两窗口互踩的根因）；
    /// 2. 页面不许再投 `capture-retry`（宿主已不派发这个 op）；
    /// 3. 档位数字必须来自宿主（`retryMs`），旧宿主没有这个字段时**不说**，
    ///    不能印出 "retry in 0 s"。
    #[test]
    fn capture_retry_backs_off_from_2s_to_a_10s_cap() {
        let (_host, _guard) = test_host();
        let page = PAGE;

        // 1. 页面不再拥有阶梯。
        assert!(
            !live_line(page, "captureRetryTimer = setTimeout("),
            "the retry ladder is back in the page: a per-webview tier is a second \
             copy of a value the host already owns, and it is what made two open \
             windows reset each other (2 s ↔ 4 s, 21 times in 40 s)"
        );
        assert!(
            !page.contains("CAPTURE_RETRY_BACKOFF_MS"),
            "the ladder tiers are still in the page; they live in \
             `capture::retry::BACKOFF_MS` now"
        );
        // 2. 也不再投 op。
        assert!(
            !live_line(page, "post({ op: 'capture-retry' })"),
            "the page posts an op the host no longer dispatches"
        );
        // 3. 数字来自宿主。
        assert!(
            live_line(page, "var ms = waiting ? Number(waiting.retryMs) : 0;"),
            "the page stopped reading the host's tier (`retryMs`)"
        );

        // 状态栏的档位句：文案在宿主侧，缺了只剩英文兜底；**数字**也在宿主侧
        // （lane L1 之后页面只渲染 `retryMs`），所以这里同时钉住「文案在」与
        // 「页面读的是宿主给的档位、且没了就不写」。
        assert!(
            labels_json()["statusCaptureRetryNext"].is_string(),
            "the retry-tier label is missing from the host's label map"
        );
        assert!(
            live_line(page, "var tierMs = captureRetryDelayMs(waiting);"),
            "the status bar no longer names the tier it is waiting on"
        );
        assert!(
            live_line(
                page,
                ".replace('{secs}', String(Math.round(tierMs / 1000)));"
            ),
            "the tier is no longer filled into the sentence"
        );
        assert!(
            live_line(page, "if (tierMs > 0) {"),
            "an absent tier would print \"retry in 0 s\" instead of saying nothing"
        );
    }

    /// Lane V15: a state frame with no wait must not leak a retry tier.
    ///
    /// The stale 「10 秒后重试」 the acceptance recorded was rendered from
    /// `status.capture_waiting.retryMs`. With nothing waiting, `capture_waiting`
    /// is `null` and the tier — a process-wide ladder value — must not appear in
    /// the frame at all, or a reader keying on `retryMs` alone would paint a
    /// wait that no longer exists.
    #[test]
    fn a_frame_without_a_wait_carries_no_retry_tier() {
        let (host, _guard) = test_host();
        // `test_host` clears the waiting table, so this frame is the idle case.
        push_state().unwrap();
        let state = state_of(&host);
        assert!(
            state["status"]["capture_waiting"].is_null(),
            "nothing is waiting, so the frame must not carry a wait: {:?}",
            state["status"]["capture_waiting"]
        );
        assert!(
            !state.to_string().contains("retryMs"),
            "a retry tier leaked into a frame that has no wait"
        );
    }

    /// Lane V15, the wiring half: the page's `refresh-state` must be answered
    /// with a fresh frame, or the watchdog that asks for it is a dead post and
    /// the stale wait never clears.
    #[test]
    fn the_refresh_state_op_answers_with_a_fresh_frame() {
        let (host, _guard) = test_host();
        handle_panel_message(&host, "{\"op\":\"refresh-state\"}").unwrap();
        let state = state_of(&host);
        assert_eq!(state["op"], "state");
        assert!(
            state["status"]["capture_waiting"].is_null(),
            "a restarted host has no wait, so the reply must clear it"
        );
    }

    /// Lane V15: the page must watch a wait it is showing and re-ask the host
    /// when the promised beat never comes.
    ///
    /// A plugin restart clears the host's waiting table **without** pushing
    /// anything (there is no wait left to arm a beat for), so the bar's last
    /// 「10 秒后重试」 stayed on screen forever. The watchdog re-asks for state
    /// after one tier plus a grace, and a restarted host answers with no wait —
    /// which is what clears the stale tier. `live_line` because a commented-out
    /// `post` would satisfy `contains` and hide the regression.
    #[test]
    fn the_page_watches_a_shown_wait_and_re_asks_for_state() {
        let (_host, _guard) = test_host();
        let page = PAGE;
        assert!(
            live_line(page, "function armCaptureWaitWatchdog(waiting) {"),
            "the page no longer watches a wait it is showing"
        );
        assert!(
            live_line(page, "post({ op: 'refresh-state' })"),
            "the watchdog posts nothing, so a restart's stale tier never clears"
        );
        assert!(
            live_line(page, "armCaptureWaitWatchdog(s.capture_waiting);"),
            "updateStatus no longer arms/clears the watchdog, so it either never \
             fires or never stops"
        );
        // The watchdog is not a page-owned retry ladder: it re-asks for the
        // host's state and never dials (`capture-retry` stays gone).
        assert!(
            !live_line(page, "post({ op: 'capture-retry' })"),
            "the page is dialling the retry itself again"
        );
    }

    #[test]
    fn the_status_bar_renders_the_identity_verdict_from_the_host_key() {
        let (_host, _guard) = test_host();
        let page = PAGE;
        assert!(
            labels_json()["statusCaptureNotOurAgent"].is_string(),
            "the bar has no sentence for a listener that is not our agent"
        );
        assert!(
            live_line(
                page,
                "statusKey === 'view.logs.status.capture_not_our_agent'"
            ),
            "the page still guesses identity from allTaken"
        );
        assert!(
            live_line(
                page,
                "var reasonPort = Number(waiting.reasonPort || waiting.port || 0);"
            ),
            "the bar does not name the port that answered"
        );
        assert_eq!(
            labels_json()["statusCaptureNotOurAgent"],
            serde_json::json!(crate::i18n::t(
                crate::capture::bridge::KEY_STATUS_NOT_OUR_AGENT
            )),
            "the visible bar sentence must be the host's locale text"
        );
    }

    #[test]
    fn the_status_bar_states_the_buffer_cap_even_when_the_row_count_is_under_the_page_size() {
        // I-组 gap: the 8 MiB buffer drops the oldest lines but the row count
        // stays under `logs.pageSize`, so `counts.truncated` is false and the
        // bar used to say "共 N 条" — a 12 MB log looked complete. The page now
        // reads `counts.bufferTruncated` and the host ships a sentence for it.
        let (_host, _guard) = test_host();
        let page = PAGE;
        assert!(
            labels_json()["bufferTruncated"].is_string(),
            "the bar has no sentence for the 8 MiB buffer cap"
        );
        assert_eq!(
            labels_json()["bufferTruncated"],
            serde_json::json!(crate::i18n::t("view.logs.status.buffer_truncated")),
            "the visible buffer sentence must be the host's locale text"
        );
        assert!(
            live_line(page, "} else if (c.bufferTruncated) {"),
            "the page never branches on counts.bufferTruncated"
        );
        assert!(
            live_line(page, "mid = (L.bufferTruncated ||"),
            "the branch does not put the buffer sentence on the bar"
        );
    }

    /// 命中针的那一行必须是**活代码**，而不是注释。
    ///
    /// 直接 `contains` 会把 `// post({ op: 'toggle-group', … })` 也算命中：
    /// 把接线注释掉、测试照样绿，等于没拦（反向验证时就踩到了这个假绿）。
    /// 这里要求命中行本身不是注释行，且针之前没有 `//`、`<!--`。
    fn live_line(source: &str, needle: &str) -> bool {
        source.lines().any(|line| {
            let Some(at) = line.find(needle) else {
                return false;
            };
            let head = &line[..at];
            !head.contains("//") && !head.contains("<!--") && !line.trim_start().starts_with('*')
        })
    }

    /// 分发匹配臂的写法。针在运行时拼出来，不会以字面量出现在
    /// `log_panel.rs` 源码里，`live_line(source, …)` 才不会自己命中自己。
    fn dispatch_arm(op: &str) -> String {
        format!("\"{op}\" =>")
    }

    #[test]
    fn b4_the_group_badges_stay_wired_to_toggle_group() {
        // B4：`×N` 同结构徽章点了要能展开/折叠。拦的是「删掉徽章的 click 回调
        // 或它的 post」——删了之后徽章还在、看着能点，用户点下去毫无反应，
        // 而后端 `toggle-group` 的测试照样全绿。
        let (_host, _guard) = test_host();
        let page = PAGE;

        // 两个徽章各自把一个 `post({ op: 'toggle-group', … })` 交给
        // `badgeButton` 当 click 回调；回调与 post 两行都要在，缺一行就断开。
        for (badge, kind) in [
            (
                "badgeButton(dedupeText, 'dedupe', dedupeTitle, function () {",
                "dedupe",
            ),
            (
                "badgeButton(groupText, 'group', groupTitle, function () {",
                "group",
            ),
        ] {
            assert!(
                live_line(page, badge),
                "the {kind} badge lost its click callback"
            );
            assert!(
                live_line(
                    page,
                    &format!("post({{ op: 'toggle-group', line: row.line, kind: '{kind}' }});")
                ),
                "the {kind} badge no longer posts toggle-group"
            );
        }

        // 后端分支：删掉这个匹配臂，op 会落进 `_ => {}`，徽章变成死按钮。
        let source = include_str!("mod.rs");
        assert!(
            live_line(source, &dispatch_arm("toggle-group")),
            "the host no longer dispatches toggle-group"
        );
    }

    #[test]
    fn b5_the_blocked_entry_points_stay_wired() {
        // B5：屏蔽方法有两个入口（右键菜单项 + 工具栏 eye-off 的管理入口）。拦的是
        // 「删掉菜单项 / 删掉按行能力的启用条件 / 删掉后端分支」——任何一处被
        // 删，入口就变成常亮或点了没反应的死按钮。eye-off 现在打开屏蔽规则
        // 管理对话框（车道 E），不再弹方法清单。
        let (_host, _guard) = test_host();
        let page = PAGE;
        assert!(
            live_line(page, "data-act=\"block-method\""),
            "the row menu lost its block-method item"
        );
        // 没有 focus_key 的行没有方法可屏蔽，菜单项必须按行能力置灰；
        // 这条丢了就变成「点了才失败」而不是「一眼看出不可用」。
        assert!(
            live_line(page, "enableItem('block-method', !!(row && row.focus_key))"),
            "the block-method item no longer follows the row's focus_key"
        );
        assert!(
            live_line(page, "post({ op: 'manage-suppress' })"),
            "the eye-off action no longer opens the suppression manager"
        );
        let source = include_str!("mod.rs");
        assert!(
            live_line(source, &dispatch_arm("block-method")),
            "the host no longer dispatches block-method"
        );
        assert!(
            live_line(source, &dispatch_arm("manage-suppress")),
            "the host no longer dispatches manage-suppress"
        );
    }

    #[test]
    fn b6_the_slow_badge_reads_the_state_count() {
        // B6：工具栏右侧的慢查询计数胶囊。拦的是「删掉元素、或删掉它跟
        // `counts.slow` 的绑定」——删了之后慢查询还在拦截，但用户看不出有几条。
        let (host, _guard) = test_host();
        let page = PAGE;
        assert!(
            live_line(page, "id=\"slowBadge\" class=\"pill danger\" hidden"),
            "the slow count capsule is gone (or no longer starts hidden)"
        );
        // 元素还在不等于接线还在：计数要来自推送状态的 `counts.slow`，并且
        // 文案真的写进胶囊。
        for needle in [
            "var c = state.counts || {};",
            "if (c.slow > 0) {",
            "setText(slowBadge, (L.slowPrefix || '') + ' ' + c.slow);",
        ] {
            assert!(
                live_line(page, needle),
                "the capsule no longer reads counts.slow: missing {needle}"
            );
        }
        // 状态里确实带着这个字段：一条 1200ms 的慢查询（阈值 1000ms）要计入。
        set_log_text("1723456789014|1200|statement|SELECT * FROM c\n");
        handle_panel_message(&host, "{\"op\":\"ready\"}").unwrap();
        let state = state_of(&host);
        assert_eq!(
            state["counts"]["slow"], 1,
            "the state carries counts.slow: {state}"
        );
    }

    #[test]
    fn b7_the_settings_help_and_community_buttons_stay_wired() {
        // B7：设置 / 帮助 / 交流群三个降级入口。拦的是「按钮留着但 event
        // listener 被删」——点了什么都不发生，用户以为插件卡住。
        let (_host, _guard) = test_host();
        let page = PAGE;
        for id in ["settingsBtn", "helpBtn", "communityBtn"] {
            assert!(
                live_line(page, &format!("id=\"{id}\" class=\"iconbtn\"")),
                "the toolbar lost {id}"
            );
        }
        // 设置入口改成让宿主打开插件自己的设置页（API 1.19）：不再开页内弹层，
        // 但仍要 post 自己的 op，否则点了什么都不发生。帮助与交流群仍开弹层。
        assert!(
            live_line(
                page,
                "$('settingsBtn').addEventListener('click', function (event) {"
            ),
            "the settings button lost its click handler"
        );
        assert!(
            !live_line(page, "openSheet('settings');"),
            "the settings entry still draws an in-panel copy"
        );
        assert!(
            live_line(page, "post({ op: 'settings' })"),
            "the settings entry no longer posts its op"
        );
        // P16：宿主首次创建设置窗要按秒算（真机 0.2–16.8 s，慢的那次是启动索引
        // 抢资源），插件侧改不动这段，只能让点击当场有回应。拦的是「反馈被删」：
        // 状态栏那格还在、setter 还在、而且必须先回答再 post。
        assert!(
            live_line(
                page,
                "id=\"statusSettings\" role=\"status\" aria-live=\"polite\""
            ),
            "the status bar lost the segment the settings click answers in"
        );
        assert!(
            live_line(page, "setSettingsPending(true);"),
            "the settings click no longer answers before the window opens"
        );
        // 顺序也要管：先回答再问宿主，反过来就是「等了宿主一趟才画字」，
        // 那正是这题要修的现象。
        let answer = page.find("setSettingsPending(true);");
        let ask = page.find("post({ op: 'settings' })");
        assert!(
            answer.is_some() && ask.is_some() && answer < ask,
            "the settings click asks the host before it answers"
        );
        assert!(
            live_line(page, "$('helpBtn').addEventListener('click', function () {"),
            "the help button lost its click handler"
        );
        assert!(
            live_line(page, "openSheet('help');"),
            "the help entry no longer opens the sheet"
        );
        assert!(
            live_line(page, "post({ op: 'help' })"),
            "the help entry no longer posts its op"
        );
        assert!(
            live_line(
                page,
                "$('communityBtn').addEventListener('click', function () {"
            ),
            "the community button lost its click handler"
        );
        assert!(
            live_line(page, "openSheet('community');"),
            "the community entry no longer opens the sheet"
        );
        assert!(
            live_line(page, "post({ op: 'community' })"),
            "the community entry no longer posts its op"
        );
        // 层要能关：× 与遮罩都走 closeSheet，Esc 先关层再关菜单。
        assert!(
            live_line(
                page,
                "$('sheetClose').addEventListener('click', closeSheet);"
            ),
            "the close button lost its handler"
        );
        assert!(
            live_line(
                page,
                "$('sheetBackdrop').addEventListener('click', closeSheet);"
            ),
            "the backdrop lost its handler"
        );
        assert!(
            live_line(page, "if (!$('sheet').hidden) { closeSheet(); return; }"),
            "Escape closes the sheet first"
        );
    }

    #[test]
    fn b8_the_parameter_column_stays_editable_and_rebindable() {
        // B8：工作台参数列可编辑并写入 SQL（L42 起在 `web/preview.js`）。原版
        // 没有「重绑定」按钮——`buildParamRow` 的 DocumentListener 每击键都调
        // `scheduleRender`（150 ms 防抖）。这里拦的是同一件事：输入框还在、
        // 输入事件还绑着、停手后仍会把值 post 给宿主。
        let (_host, _guard) = test_host();
        let module = PREVIEW_JS;
        assert!(
            live_line(module, "input.className = 'pv-param-input';"),
            "the parameter inputs are no longer created"
        );
        assert!(
            live_line(module, "const PARAM_DEBOUNCE_MS = 150;"),
            "the reference's 150 ms render debounce is gone"
        );
        assert!(
            live_line(
                module,
                "paramsHost.addEventListener('input', onParamInput);"
            ),
            "the parameter inputs no longer report edits"
        );
        // 防抖回调体里既要读输入框，又要把它 post 出去；只剩一行就断链。
        assert!(
            live_line(module, "const inputs = paramInputs();"),
            "the rebind no longer reads the parameter inputs"
        );
        assert!(
            live_line(module, "post({ op: 'preview-params', values: values });"),
            "the rebind no longer posts the edited values"
        );
        assert!(
            !module.contains("pvRebindBtn"),
            "the parameter column must not grow buttons of its own"
        );
    }

    #[test]
    fn epoch_timestamps_render_as_utc() {
        assert_eq!(format_epoch_ms(0), "1970-01-01 00:00:00.000");
        assert_eq!(
            format_epoch_ms(1_705_314_645_123),
            "2024-01-15 10:30:45.123"
        );
    }

    /// The five whitelisted shapes of `log.timestampFormat`, laid out from the
    /// same UTC clock as [`format_epoch_ms`].
    #[test]
    fn the_timestamp_format_shapes_lay_out_the_same_clock() {
        use crate::settings::TimestampFormat;
        let ms = 1_705_314_645_123;
        assert_eq!(
            format_epoch_ms_as(ms, TimestampFormat::DateTime),
            "2024-01-15 10:30:45"
        );
        assert_eq!(
            format_epoch_ms_as(ms, TimestampFormat::DateTimeMillis),
            "2024-01-15 10:30:45.123"
        );
        assert_eq!(
            format_epoch_ms_as(ms, TimestampFormat::TimeOfDay),
            "10:30:45"
        );
        assert_eq!(
            format_epoch_ms_as(ms, TimestampFormat::TimeOfDayMillis),
            "10:30:45.123"
        );
        assert_eq!(format_epoch_ms_as(ms, TimestampFormat::Date), "2024-01-15");
        // Every whitelisted shape round-trips through its own token.
        for shape in TimestampFormat::ALL {
            assert_eq!(TimestampFormat::parse(shape.token()), Some(shape));
        }
    }

    // T-对齐原版 W3-12 (E-22 / B-75): four keys that sat on the SQL Log page
    // under 未实现（本版） while the list always printed the time in one shape
    // and always printed `Class#method`. Each is now read on every push.
    #[test]
    fn the_timestamp_switch_hides_the_header_time_segment() {
        let (host, _guard) = test_host();
        set_log_text(SOURCED_LOG);
        handle_panel_message(&host, "{\"op\":\"ready\"}").unwrap();
        let state = state_of(&host);
        assert_eq!(state["showTimestamp"], json!(true), "on by default");
        assert!(
            row_of_line(&state, 1)["time"]
                .as_str()
                .is_some_and(|time| time.starts_with("2026-11-25 21:00:01")),
            "{}",
            row_of_line(&state, 1)["time"]
        );
        host.set_setting("log.timestampEnabled", "false");
        handle_panel_message(&host, "{\"op\":\"ready\"}").unwrap();
        assert_eq!(state_of(&host)["showTimestamp"], json!(false));
        // The page builds the segment only while the switch is on, so hiding it
        // cannot leave an empty bracket behind.
        let page = PAGE;
        let guard = page
            .find("if (showTimestamp) {")
            .expect("the time segment is conditional");
        assert!(
            page[guard..]
                .contains("meta.appendChild(makePart('part time', '[' + (row.time || '-') + ']'))"),
            "the bracketed time sits under the guard"
        );
        assert!(
            page.contains("showTimestamp = state.showTimestamp !== false;"),
            "the page reads the flag"
        );
    }

    #[test]
    fn the_timestamp_format_changes_what_the_header_prints() {
        let (host, _guard) = test_host();
        set_log_text(SOURCED_LOG);
        handle_panel_message(&host, "{\"op\":\"ready\"}").unwrap();
        assert_eq!(
            row_of_line(&state_of(&host), 1)["time"],
            "2026-11-25 21:00:01"
        );

        // Every whitelisted shape reaches the row.
        for (stored, expected) in [
            ("yyyy-MM-dd HH:mm:ss.SSS", "2026-11-25 21:00:01.001"),
            ("HH:mm:ss", "21:00:01"),
            ("HH:mm:ss.SSS", "21:00:01.001"),
            ("yyyy-MM-dd", "2026-11-25"),
        ] {
            host.set_setting("log.timestampFormat", &format!("\"{stored}\""));
            handle_panel_message(&host, "{\"op\":\"ready\"}").unwrap();
            assert_eq!(
                row_of_line(&state_of(&host), 1)["time"],
                expected,
                "the stored shape {stored}"
            );
        }
        // A format string off the whitelist is not handed to anything: it reads
        // as the declared default, so a typo cannot blank the column.
        host.set_setting("log.timestampFormat", "\"dd/MM/yyyy HH:mm 'at' zzz\"");
        handle_panel_message(&host, "{\"op\":\"ready\"}").unwrap();
        assert_eq!(
            row_of_line(&state_of(&host), 1)["time"],
            "2026-11-25 21:00:01",
            "an off-whitelist shape falls back to the default"
        );
        // The strip above the list reads the same shape as the rows it describes.
        host.set_setting("log.timestampFormat", "\"HH:mm:ss\"");
        let mut text = String::new();
        for id in 0..5 {
            text.push_str(&format!(
                "2026-11-25 21:00:0{id}.000 DEBUG 1 --- [main] c.e.m.mapper.UserMapper.selectById : ==>  Preparing: SELECT * FROM t WHERE id = ?\n2026-11-25 21:00:0{id}.001 DEBUG 1 --- [main] c.e.m.mapper.UserMapper.selectById : ==> Parameters: {id}(Integer)\n"
            ));
        }
        set_log_text(&text);
        handle_panel_message(&host, "{\"op\":\"ready\"}").unwrap();
        let state = state_of(&host);
        let key = state["rows"][0]["n_plus_one_key"]
            .as_str()
            .unwrap()
            .to_string();
        handle_panel_message(
            &host,
            &format!("{{\"op\":\"n-plus-one-summary\",\"key\":\"{key}\"}}"),
        )
        .unwrap();
        let summary = state_of(&host)["nPlusOne"].clone();
        assert_eq!(summary["first"], "21:00:00", "{summary}");
        assert_eq!(summary["last"], "21:00:04", "{summary}");
    }

    /// `capture`: the moment the line reached the plugin, from the store's
    /// arrival table — for a log that prints no timestamps of its own.
    #[test]
    fn the_capture_clock_takes_the_moment_the_line_arrived() {
        let (host, _guard) = test_host();
        // No timestamps in these lines: under `log` the header has none.
        set_log_text("==>  Preparing: SELECT 1 FROM a\n==> Parameters: \n");
        handle_panel_message(&host, "{\"op\":\"ready\"}").unwrap();
        assert_eq!(row_of_line(&state_of(&host), 1)["time"], "-", "no log time");

        host.set_setting("log.timestampSource", "\"capture\"");
        handle_panel_message(&host, "{\"op\":\"ready\"}").unwrap();
        let captured = row_of_line(&state_of(&host), 1)["time"]
            .as_str()
            .unwrap()
            .to_string();
        assert_ne!(captured, "-", "the capture clock has a reading");
        assert!(
            captured.starts_with("20"),
            "it is a wall clock, not the log's own time: {captured}"
        );
        // Each chunk has its own reading: a later append lands later.
        let before = super::now_ms() as i64;
        host.set_setting("log.timestampSource", "\"log\"");
        host.set_setting("log.timestampSource", "\"capture\"");
        append_text("==>  Preparing: SELECT 2 FROM b\n==> Parameters: \n");
        handle_panel_message(&host, "{\"op\":\"ready\"}").unwrap();
        let state = state_of(&host);
        let second = row_of_line(&state, 3)["time"].as_str().unwrap().to_string();
        assert!(
            row_of_line(&state, 1)["time"].as_str().unwrap() <= second.as_str(),
            "the second chunk did not arrive before the first: {} / {second}",
            row_of_line(&state, 1)["time"]
        );
        assert!(
            super::now_ms() as i64 >= before,
            "the clock is monotonic enough for the check"
        );
        // An unknown token keeps the default clock instead of inventing a third.
        host.set_setting("log.timestampSource", "\"weird\"");
        handle_panel_message(&host, "{\"op\":\"ready\"}").unwrap();
        assert_eq!(
            row_of_line(&state_of(&host), 1)["time"],
            "-",
            "an unknown source reads as log"
        );
    }

    /// `log.showMethodName` gates the `Class#method` segment; off is the
    /// reference's default. The page used to print it unconditionally, which
    /// made the page's switch dead.
    #[test]
    fn the_method_segment_follows_show_method_name() {
        let (host, _guard) = test_host();
        set_log_text(SOURCED_LOG);
        handle_panel_message(&host, "{\"op\":\"ready\"}").unwrap();
        assert_eq!(
            state_of(&host)["showMethodName"],
            json!(false),
            "off by default, like the reference"
        );
        host.set_setting("log.showMethodName", "true");
        handle_panel_message(&host, "{\"op\":\"ready\"}").unwrap();
        assert_eq!(state_of(&host)["showMethodName"], json!(true));
        // The row still carries the source either way — the gate is on the
        // page's segment, not on the data (the row menu's focus entry needs it).
        assert_eq!(
            row_of_line(&state_of(&host), 1)["class_simple"],
            "UserMapper"
        );

        let page = PAGE;
        assert!(
            page.contains("if (showMethodName && row.class_simple && row.method) {"),
            "the segment is built only while the switch is on"
        );
        assert!(
            page.contains("showMethodName = state.showMethodName === true;"),
            "the page reads the flag"
        );
    }

    #[test]
    fn the_preview_dialog_is_routed_to_the_workbench() {
        // Lane L48: the dialog (`sqlv-preview`) is a view of its own, and the
        // `Views` impl that the host calls lives in this module, so the router
        // is the one thing that can break the dialog silently: a missing arm
        // means `NotFound`, an empty dialog and no `closed` event.
        let (host, _guard) = test_host();
        let mut plugin = crate::Main;

        // `render` answers with empty chrome: the page comes from
        // `[[contributes.dialogs]]` and builds every control itself.
        let view = plugin
            .render(
                crate::views::workbench::DIALOG_VIEW_ID,
                None,
                &host.invocation(),
            )
            .expect("the dialog has a view");
        assert!(view.toolbar.is_empty(), "the platform draws the chrome");
        assert!(matches!(view.body, Body::Html(ref html) if html.is_empty()));

        // A message reaches the workbench and is answered on the dialog view.
        crate::views::workbench::set_model(crate::views::workbench::WorkbenchModel::new(
            "SELECT 1",
            Vec::new(),
            "MySQL",
        ));
        plugin
            .handle(
                crate::views::workbench::DIALOG_VIEW_ID,
                ViewEvent::Message("{\"op\":\"preview-ready\"}".to_string()),
                &host.invocation(),
            )
            .expect("the handshake is answered");
        assert!(
            host.view_messages()
                .iter()
                .any(|(view, _)| view == crate::views::workbench::DIALOG_VIEW_ID),
            "the dialog gets its own payload"
        );

        // `closed` clears the transient flags and keeps the model. The host
        // delivers it as the newer event kind, which reaches the plugin as an
        // `Other` event (`ViewEvent::closed`).
        crate::views::workbench::request_tab();
        plugin
            .handle(
                crate::views::workbench::DIALOG_VIEW_ID,
                ViewEvent::Other {
                    kind: "closed".to_string(),
                    data: "{}".to_string(),
                },
                &host.invocation(),
            )
            .expect("closed is answered");
        assert!(
            crate::views::workbench::select_tab().is_none(),
            "the open marker is cleared on close"
        );
        assert_eq!(crate::views::workbench::model().sql, "SELECT 1");

        // Any other view id is still an error, so the router did not become a
        // catch-all.
        assert!(matches!(
            plugin.render("no-such-view", None, &host.invocation()),
            Err(Error::NotFound(_))
        ));
    }

    // P17: the status carries the pid the agent announced in its hello, so the
    // bar can name the process actually attached. `agent_health` keeps its own
    // heartbeat meaning: a hello is identity, not counters.
    #[test]
    fn the_status_carries_the_agent_pid_without_touching_the_health() {
        let (host, _guard) = test_host();
        // A dial needs the loopback network capability, which the panel's own
        // tests never ask for.
        let host = host.with_capabilities(&["project.read", "events", "net:127.0.0.1"]);
        handle_panel_message(&host, "{\"op\":\"ready\"}").unwrap();
        let state = state_of(&host);
        assert_eq!(
            state["status"]["agent_pid"],
            Value::Null,
            "no session, no pid — and no placeholder"
        );

        let project = host.invocation().project().expect("project");
        let socket = crate::capture::bridge::connect(&project, "wss://127.0.0.1:17900/mpsv")
            .expect("connect");
        let hello =
            crate::capture::ws::encode_envelope(crate::capture::ws::CMD_HELLO, "{\"pid\":4321}");
        host.push_websocket_message(socket, hello.as_bytes())
            .expect("push the hello frame");
        crate::capture::bridge::poll(1_000).expect("poll");

        handle_panel_message(&host, "{\"op\":\"ready\"}").unwrap();
        let state = state_of(&host);
        assert_eq!(state["status"]["agent_pid"], json!(4321));
        assert_eq!(state["status"]["agent_connected"], json!(true));
        assert_eq!(
            state["status"]["agent_health"],
            Value::Null,
            "a hello must not be read as a heartbeat"
        );

        // The page appends the pid only while connected and only as a number;
        // without one it adds nothing at all.
        assert!(PAGE.contains("var agentPid = Number(s.agent_pid);"));
        assert!(PAGE.contains("if (agentPid > 0) { right += ' · pid ' + agentPid; }"));
    }

    // Lane W10 / B-14: the diagnosis segment. An empty list with a live socket
    // used to be a mystery; the segment answers it from the agent's own
    // heartbeat counters, all seven of which have to reach the page.
    #[test]
    fn the_diagnosis_segment_names_every_heartbeat_counter() {
        let (host, _guard) = test_host();
        set_log_text(MIXED_LOG);
        handle_panel_message(&host, "{\"op\":\"ready\"}").unwrap();
        let state = state_of(&host);
        // No heartbeat in a test host: the field is null, never a zeroed body
        // that would read as "the agent reported nothing".
        assert_eq!(state["status"]["agent_health"], Value::Null);
        // The wording is the host's; the page only fills the numbers in.
        let why = state["labels"]["statusHealthWhy"]
            .as_str()
            .expect("the health template is pushed");
        for placeholder in [
            "{weavable}",
            "{woven}",
            "{failed}",
            "{matched}",
            "{unmodifiable}",
            "{gate}",
            "{dropped}",
        ] {
            assert!(why.contains(placeholder), "{placeholder} missing in {why}");
        }
        // The page draws the segment and reads every counter from the push.
        assert!(PAGE.contains("id=\"statusWhy\""), "the segment exists");
        assert!(
            PAGE.contains("function renderHealthSegment(s)"),
            "the segment is rendered from the heartbeat"
        );
        for field in [
            "weavable",
            "woven",
            "failed",
            "matched",
            "unmodifiable",
            "gate",
            "dropped",
        ] {
            assert!(
                PAGE.contains(&format!(".replace('{{{field}}}', String(h.{field} || 0))")),
                "the page fills {field}"
            );
        }
        // An idle channel draws no diagnosis: a list with rows needs none, and
        // an off channel is already stated by the right-hand segment.
        assert!(PAGE.contains("if (!h || !s.agent_connected || s.agent_events > 0) {"));
        // `weavable` — the counter this lane added to the push — keeps its own
        // name in the heartbeat body, so the page's template can name it.
        let health = crate::capture::ws::AgentHealth {
            weavable: 7,
            woven: 3,
            ..Default::default()
        };
        let raw = serde_json::to_value(health).unwrap();
        assert_eq!(raw["weavable"], 7);
        assert_eq!(raw["woven"], 3);
    }

    // E-16 / D-06b (T-对齐原版 W2-10): the diagnosis segment's causes. The
    // three leads it had (gate / no hooks / idle) could not tell "matched but
    // stopped by the version gate" from "the JVM refused the retransform" from
    // "the interface fallback tripped" — all of which read as "no hooks
    // woven". Each cause the heartbeat can prove is one note, in the
    // reference's order, and the next step follows the cause.
    #[test]
    fn each_attach_cause_is_its_own_note() {
        let (host, _guard) = test_host();
        host.set_locale("zh-CN");
        // Owned strings, so no borrow has to outlive the call; the expected
        // side is built with `Vec::from` for the same reason.
        fn note(health: &crate::capture::ws::AgentHealth) -> Vec<String> {
            health_notes(health).0
        }
        use crate::capture::ws::AgentHealth;
        // The reference's `log.diag.attachZero`: not one driver matched.
        assert_eq!(
            note(&AgentHealth::default()),
            Vec::from([t("view.logs.diag.attach_zero")]),
            "a heartbeat with nothing matched names that"
        );
        assert_eq!(
            t("view.logs.diag.attach_zero"),
            "attach 未命中任何驱动——增强捕获本次会话没有事件来源"
        );
        // `attachNoWeave`: matched, nothing woven.
        let no_weave = AgentHealth {
            matched: 4,
            weavable: 9,
            ..Default::default()
        };
        assert_eq!(
            note(&no_weave),
            Vec::from(["attach 命中 9 个驱动但未织入（可织 9 / 已织 0）"])
        );
        // `attachSkippedVersion` + `attachFailed` + `attachCatchAllKilled`:
        // three hard reasons for "matched but not woven", each its own note.
        let gated = AgentHealth {
            matched: 4,
            weavable: 9,
            skipped_by_version: 3,
            failed: 2,
            catch_all: 1,
            ..Default::default()
        };
        assert_eq!(
            note(&gated),
            Vec::from([
                "attach 命中 9 个驱动但未织入（可织 9 / 已织 0）",
                "3 个类因类文件版本过高被跳过",
                "attach 失败 2 个类（JVM 拒绝重转换）",
                "接口兜底已熔断（连续失败后整体退回白名单）",
            ]),
            "no cause is collapsed into another"
        );
        // `attachInterface`: the positive fact, stated only when it happened.
        let via_interface = AgentHealth {
            woven: 2,
            matched: 2,
            interface_woven: 2,
            ..Default::default()
        };
        assert_eq!(note(&via_interface), Vec::from(["接口兜底匹配 2 个驱动"]));
        // A healthy attach states nothing: the common case must not add noise.
        let healthy = AgentHealth {
            woven: 5,
            matched: 5,
            ..Default::default()
        };
        assert!(note(&healthy).is_empty(), "{:?}", note(&healthy));
        // `gate`: the agent stopped itself, and that is the whole lead.
        let stopped = AgentHealth {
            gate: 1,
            woven: 5,
            ..Default::default()
        };
        assert_eq!(note(&stopped), Vec::from(["agent 已自停：未收到 CONFIG"]));
    }

    /// The next step follows the cause: the reference's three hints
    /// (`waiting` / `noOutput` / `noSql`), mapped onto what this plugin's
    /// channel can actually tell.
    #[test]
    fn the_diagnosis_hint_follows_the_cause() {
        let (host, _guard) = test_host();
        host.set_locale("zh-CN");
        use crate::capture::ws::AgentHealth;
        let hint = |health: &AgentHealth| health_notes(health).1;
        assert_eq!(
            hint(&AgentHealth::default()),
            "下一步：agent 一个驱动都没命中——确认 JDBC 驱动在 agent 白名单里，再带 agent 重启应用"
        );
        assert_eq!(
            hint(&AgentHealth {
                matched: 3,
                ..Default::default()
            }),
            "下一步：命中了驱动却没织上——对照上面的版本闸与 JVM 拒绝重转换计数"
        );
        assert_eq!(
            hint(&AgentHealth {
                matched: 3,
                woven: 3,
                ..Default::default()
            }),
            "下一步：钩子已装好——在应用里触发一次查询，或检查屏蔽规则是否拦掉了所有行"
        );
        // A5（增强捕获独立立项）：零命中判据是 `max(matched, weavable)`，不是
        // `matched` 本身。真机读数就是这一组（agent_events 451 / weavable 14 /
        // woven 13 / matched 0）：`matched` 只在 attach 那一刻遍历已加载类时
        // 累加，premain/驱动晚加载时它是 0 而织入照常发生，判成「一个驱动都没
        // 命中」是误导。
        let premain = AgentHealth {
            matched: 0,
            weavable: 14,
            woven: 13,
            ..Default::default()
        };
        assert_ne!(
            hint(&premain),
            "下一步：agent 一个驱动都没命中——确认 JDBC 驱动在 agent 白名单里，再带 agent 重启应用",
            "weavable 14 / woven 13 说明驱动命中了：不得报零命中"
        );
        assert_eq!(
            hint(&premain),
            "下一步：钩子已装好——在应用里触发一次查询，或检查屏蔽规则是否拦掉了所有行",
            "织入了就是「已装好」那一支（woven > 0 → no_sql）"
        );
        // 同一口径的 note 侧：attach 命中过（weavable>0）就不说「没命中任何驱动」。
        let (notes, _) = health_notes(&premain);
        assert!(
            !notes.iter().any(|note| note.contains("未命中任何驱动")),
            "weavable>0 不算零命中：{notes:?}"
        );
        assert_eq!(
            hint(&AgentHealth {
                gate: 1,
                ..Default::default()
            }),
            "下一步：重新开始捕获——agent 没收到 CONFIG 才自停的"
        );
    }

    /// E-16: `interfaceWoven` was in the heartbeat and never reached the page,
    /// and the suppression count — the one cause of "connected, rows arrived,
    /// list empty" the heartbeat cannot see — was not stated at all.
    #[test]
    fn the_status_carries_the_interface_count_and_the_suppression_count() {
        let (host, _guard) = test_host();
        host.set_locale("zh-CN");
        set_log_text(MIXED_LOG);
        handle_panel_message(&host, "{\"op\":\"ready\"}").unwrap();
        let status = &state_of(&host)["status"];
        assert_eq!(
            status["agent_diag"],
            Value::Null,
            "no heartbeat, no verdict"
        );
        assert_eq!(
            status["suppressedCount"],
            json!(0),
            "nothing suppressed yet"
        );

        // A suppression rule that catches one of the fixture's statements. The
        // rules count only rows parsed *after* they exist (`note_new_entries`
        // advances past the buffer's old rows, so a rule never claims an
        // interception it did not make): `set_log_text` replaces the buffer and
        // resets that cursor, so feeding the text again makes every row new.
        assert_eq!(
            suppress::add_rule("DELETE FROM users WHERE id = ?"),
            suppress::AddOutcome::Added
        );
        set_log_text(MIXED_LOG);
        handle_panel_message(&host, "{\"op\":\"ready\"}").unwrap();
        assert_eq!(
            state_of(&host)["status"]["suppressedCount"],
            json!(1),
            "the row the rule took is counted on the status"
        );
        assert!(suppress::clear_rules());

        // The heartbeat's own counters, `interfaceWoven` included, reach the
        // page once a heartbeat exists. The push reads the session's stored
        // health, which needs a live socket: dial one and feed a heartbeat.
        let host = host.with_capabilities(&["project.read", "events", "net:127.0.0.1"]);
        let project = host.invocation().project().expect("project");
        let socket = crate::capture::bridge::connect(&project, "wss://127.0.0.1:17903/mpsv")
            .expect("connect");
        let beat = crate::capture::ws::encode_envelope(
            crate::capture::ws::CMD_HEARTBEAT,
            r#"{"weavable":9,"woven":0,"matched":4,"skippedByVersion":3,"interfaceWoven":0}"#,
        );
        host.push_websocket_message(socket, beat.as_bytes())
            .expect("push the heartbeat frame");
        crate::capture::bridge::poll(1_000).expect("poll");
        handle_panel_message(&host, "{\"op\":\"ready\"}").unwrap();
        let status = state_of(&host)["status"].clone();
        assert_eq!(status["agent_health"]["interfaceWoven"], json!(0));
        assert_eq!(status["agent_health"]["skippedByVersion"], json!(3));
        let diag = &status["agent_diag"];
        assert_eq!(
            diag["notes"],
            json!([
                "attach 命中 9 个驱动但未织入（可织 9 / 已织 0）",
                "3 个类因类文件版本过高被跳过",
            ]),
            "{diag}"
        );
        assert_eq!(
            diag["hint"],
            "下一步：命中了驱动却没织上——对照上面的版本闸与 JVM 拒绝重转换计数"
        );
    }

    /// E-07 (page half): the amber badge waits for the reference's count, which
    /// the host owns; the page no longer badges every pair. L-D's optional
    /// counters are absent on this host, and the page must neither throw nor
    /// print an empty note for them.
    #[test]
    fn the_amber_badge_threshold_is_pushed_and_the_page_tolerates_the_missing_counters() {
        let (_host, _guard) = test_host();
        set_log_text(MIXED_LOG);
        let state = build_state(&WaitKey::here());
        assert_eq!(state["nPlusOneAmberMin"], json!(N_PLUS_ONE_AMBER_MIN));
        assert_eq!(
            N_PLUS_ONE_AMBER_MIN, 3,
            "the reference's TEMPLATE_BADGE_MIN_COUNT"
        );
        let page = PAGE;
        assert!(
            page.contains("if (row.group_count >= nPlusOneAmberMin) {"),
            "the badge waits for the threshold, not for the second row"
        );
        assert!(
            !page.contains("row.group_count > 1"),
            "the old pair rule is gone"
        );
        assert!(
            page.contains("nPlusOneAmberMin = amberMinOf(state);"),
            "the threshold comes from the state"
        );
        assert!(
            page.contains("amberMinOf(state) + '/' +"),
            "it is part of the list identity, so a change redraws"
        );
        assert!(
            page.contains("var value = Number(state && state.nPlusOneAmberMin);"),
            "and a host without the key keeps the reference's default"
        );
        // The optional counters are read only behind a presence/positivity
        // test, and every note is filtered before it is joined: a missing key
        // adds no note and no stray separator.
        for guard in [
            "if (h.unreg && h.unreg.length) {",
            "if (h.blind && h.blind.length) {",
            "if (Number(h.nestStale) > 0) {",
            "if (h.assembleFailures && h.assembleFailures.length) {",
        ] {
            assert!(
                page.contains(guard),
                "the optional counter is guarded: {guard}"
            );
        }
        assert!(
            page.contains("return { notes: notes.filter(Boolean), hint: diag.hint || '' };"),
            "empty notes never reach the status bar"
        );
        // The verdict itself is the host's; the page keeps the three leads it
        // could always name only as the fallback for a host without it.
        assert!(page.contains("function healthVerdict(s) {"));
        assert!(
            page.contains("var diag = (s && s.agent_diag) || {};"),
            "a missing verdict is tolerated"
        );
        assert!(page.contains("if (!notes.length) {"));
    }

    // Lane W10 / B-15: the `N+1` capsule opens a summary of its group instead of
    // only asserting "suspicious". Count, first/last time and threads come from
    // the rows the host already sends; "back to all" closes it again.
    #[test]
    fn the_n_plus_one_badge_summarises_its_group() {
        let (host, _guard) = test_host();
        // Every statement keeps its own row: the parser folds duplicates when
        // the gap to the previous one is *below* `log.dedupeWindowMs`, so a 1 ms
        // window splits entries that are 1 ms apart. (0 means "no window at
        // all", which folds the whole text into one group.)
        host.set_setting("log.dedupe", "false");
        host.set_setting("log.dedupeWindowMs", "1");
        let mut log = String::new();
        // E-07: the red N+1 badge needs `nPlusOneThreshold` (5) repeats of one
        // template **on one thread** inside a 60 s window, so exec-1 carries
        // five runs and exec-2 one — six rows, two threads, one suspect group.
        for (index, (thread, runs)) in [("nio-8080-exec-1", 5usize), ("nio-8080-exec-2", 1usize)]
            .iter()
            .enumerate()
        {
            for id in 0..*runs {
                log.push_str(&format!(
                    "2026-11-25 21:00:0{index}.00{id} DEBUG 4242 --- [{thread}] c.e.m.mapper.UserMapper.selectById : ==>  Preparing: SELECT id FROM users WHERE id = ?\n\
                     2026-11-25 21:00:0{index}.00{id} DEBUG 4242 --- [{thread}] c.e.m.mapper.UserMapper.selectById : ==> Parameters: {id}(Long)\n"
                ));
            }
        }
        set_log_text(&log);
        handle_panel_message(&host, "{\"op\":\"ready\"}").unwrap();
        let state = state_of(&host);
        assert_eq!(state["nPlusOne"], Value::Null, "the strip starts closed");
        let rows = state["rows"].as_array().expect("rows");
        let key = rows
            .iter()
            .find(|row| row["n_plus_one"] == true)
            .and_then(|row| row["n_plus_one_key"].as_str())
            .expect("the group carries a key")
            .to_string();
        assert!(!key.is_empty());

        handle_panel_message(
            &host,
            &format!("{{\"op\":\"n-plus-one-summary\",\"key\":\"{key}\"}}"),
        )
        .unwrap();
        let state = state_of(&host);
        let summary = &state["nPlusOne"];
        assert_eq!(summary["key"], key, "the strip names its group");
        assert_eq!(summary["count"], 6, "every statement of the group counts");
        assert_ne!(summary["first"], "-", "the earliest time is stated");
        assert_ne!(summary["last"], "-", "the newest time is stated");
        let threads = summary["threads"].as_array().expect("threads");
        assert_eq!(threads.len(), 2, "both threads are listed: {threads:?}");
        let text = summary["text"].as_str().expect("one ready-made line");
        assert!(text.contains('6'), "the count is in the line: {text}");
        assert!(
            text.contains("nio-8080-exec-1"),
            "the threads are in the line: {text}"
        );

        // The page renders that line and closes the strip through the same op.
        assert!(PAGE.contains("id=\"n1Summary\""), "the strip exists");
        assert!(PAGE.contains("function updateN1Summary(state)"));
        assert!(PAGE.contains("post({ op: 'n-plus-one-summary', key: row.n_plus_one_key })"));
        assert!(PAGE.contains("post({ op: 'n-plus-one-summary', clear: true })"));
        assert!(PAGE.contains("setText($('n1Back'), L.n1Back || '');"));

        handle_panel_message(&host, "{\"op\":\"n-plus-one-summary\",\"clear\":true}").unwrap();
        assert_eq!(
            state_of(&host)["nPlusOne"],
            Value::Null,
            "back to all closes it"
        );
        // A key that no longer has a row draws nothing rather than an empty
        // strip claiming a group that is not on screen.
        handle_panel_message(&host, "{\"op\":\"n-plus-one-summary\",\"key\":\"n:gone\"}").unwrap();
        assert_eq!(state_of(&host)["nPlusOne"], Value::Null);
    }

    // Lane W10 / B-18: an empty list offers a way out. The three entries are
    // wired to real ops — no text-only empty state, no dead button.
    #[test]
    fn the_empty_state_offers_three_working_entries() {
        let (host, _guard) = test_host();
        handle_panel_message(&host, "{\"op\":\"ready\"}").unwrap();
        let state = state_of(&host);
        for key in [
            "emptyActionCapture",
            "emptyActionLogToSql",
            "emptyActionCopyExample",
        ] {
            let label = state["labels"][key]
                .as_str()
                .unwrap_or_else(|| panic!("{key} is pushed"));
            assert!(!label.is_empty(), "{key} has text");
        }
        // The page builds the row and wires each entry.
        assert!(
            PAGE.contains("className = 'emptyactions'"),
            "the row exists"
        );
        assert!(
            PAGE.contains("post({ op: 'capture-start', channel: 'agent' })"),
            "capture asks for the agent channel explicitly"
        );
        assert!(PAGE.contains("selectTab('logToSql', true)"), "tab switch");
        assert!(PAGE.contains("post({ op: 'copy-example' })"), "sample copy");
        // The third entry really copies: the host owns the sample text, so the
        // page never carries a hard-coded log block of its own.
        handle_panel_message(&host, "{\"op\":\"copy-example\"}").unwrap();
        let copied = host.clipboard().expect("the sample reached the clipboard");
        assert!(copied.contains("Preparing: SELECT"), "{copied}");
        assert!(
            !PAGE.contains("Preparing: SELECT"),
            "the sample text lives in the i18n table, not in the page"
        );
    }

    /// The buffer cap's one visible signal (`counts.bufferTruncated`).
    ///
    /// The page ignores a key it does not know, which is why this rides
    /// `counts` — but "ignored by the page" must not become "invisible to a
    /// reader of the state". The rest of `counts` keeps exactly the types it
    /// had: a boolean added beside five numbers and a string is additive, a
    /// renamed or retyped sibling would break `web/log-panel.html`.
    #[test]
    fn the_push_states_whether_the_buffer_was_cut() {
        let (host, _guard) = test_host();
        set_log_text(MIXED_LOG);
        handle_panel_message(&host, "{\"op\":\"ready\"}").unwrap();
        let state = state_of(&host);
        assert_eq!(
            state["counts"]["bufferTruncated"], false,
            "a small buffer states `false`, not `null`"
        );
        for key in ["total", "shown", "slow", "n_plus_one", "blocked"] {
            assert!(
                state["counts"][key].as_u64().is_some(),
                "counts.{key} is still a number"
            );
        }
        assert!(
            state["counts"]["truncated"].is_boolean(),
            "counts.truncated is still the row cap's boolean"
        );
        assert!(
            state["counts"]["cap"].as_u64().is_some(),
            "counts.cap is still a number"
        );

        // An over-long buffer flips it — and only it.
        let chunk = "==>  Preparing: SELECT id FROM users WHERE id = ?\n";
        let repeat = crate::views::log_panel::state::TEXT_LIMIT_BYTES / chunk.len() + 1;
        set_log_text(&chunk.repeat(repeat));
        handle_panel_message(&host, "{\"op\":\"ready\"}").unwrap();
        let state = state_of(&host);
        assert_eq!(state["counts"]["bufferTruncated"], true);
        assert_eq!(state["op"], "state");
        assert!(state["rows"].is_array(), "rows is still an array");
        assert!(state["labels"].is_object(), "labels is still an object");
        assert!(
            state["counts"]["truncated"].is_boolean(),
            "the buffer cap did not take over the row cap's key"
        );
    }

    // -----------------------------------------------------------------------
    // T-SqlLogDbTypeBadge: the row badge is the connection fact, not the
    // settings' dialect
    // -----------------------------------------------------------------------

    /// One agent frame decoded the way the capture chain decodes it, so these
    /// tests cover the whole chain but the socket: frame → `CaptureEvent` →
    /// panel text + badge → row.
    fn captured_frame(sql: &str, url: Option<&str>) -> crate::capture::ws::CaptureEvent {
        let mut body = json!({
            "sql": sql,
            "ts": 1_700_000_000_123u64,
            "dn": 12_000_000,
            "p": [[1, "42", "Long"]],
        });
        if let Some(url) = url {
            body["url"] = json!(url);
        }
        let frame =
            json!({"cmd": crate::capture::ws::CMD_EVENT, "body": body.to_string()}).to_string();
        match crate::capture::ws::decode_frame(&frame) {
            crate::capture::ws::FrameDecode::Event(event) => event,
            other => panic!("expected an event, got {other:?}"),
        }
    }

    /// Appends one captured event the way the capture bridge does — text,
    /// connection badge and the seven-key facts, through the one entry point.
    fn append_captured(event: &crate::capture::ws::CaptureEvent) {
        let chunk = crate::capture::bridge::events_chunk(std::slice::from_ref(event));
        append_text_meta_ff_in(
            &crate::capture::bridge::WaitKey::here(),
            &chunk.text,
            &chunk.metas,
            &chunk.facts,
            &chunk.fallback,
        );
    }

    /// The defect this lane fixes: an application connected to PostgreSQL used
    /// to read `[MySQL]`, because the frame's `url` was dropped and the badge
    /// fell back to `dialect.default`.
    #[test]
    fn a_captured_statement_states_its_own_database() {
        let (host, _guard) = test_host();
        host.set_setting("dialect.default", "\"MySQL\"");
        append_captured(&captured_frame(
            "select * from orders where id = ?",
            Some("jdbc:postgresql://10.0.0.5:5432/orders"),
        ));
        handle_panel_message(&host, "{\"op\":\"ready\"}").unwrap();
        let state = state_of(&host);
        let row = &state["rows"][0];
        assert_eq!(
            row["db"], "PostgreSQL \u{00B7} orders@10.0.0.5:5432",
            "the row states the connection fact: {row:?}"
        );
        // The configured dialect is still pushed — for the formatter and the
        // preview tab — but it is no longer the badge.
        assert_eq!(state["dialect"], "MySQL");
        // `log.dataSourceBadgeDetail` defaults off, like the reference.
        assert_eq!(state["badgeDetail"], false);
    }

    /// The badge is a display gate: the row always carries the full string, the
    /// page cuts it when the switch is off, and the switch rides every push.
    #[test]
    fn the_badge_detail_switch_only_gates_the_display() {
        let (host, _guard) = test_host();
        append_captured(&captured_frame(
            "select * from orders where id = ?",
            Some("jdbc:postgresql://10.0.0.5:5432/orders"),
        ));
        handle_panel_message(&host, "{\"op\":\"ready\"}").unwrap();
        let state = state_of(&host);
        assert_eq!(state["badgeDetail"], false, "the reference default is off");
        assert_eq!(
            state["rows"][0]["db"], "PostgreSQL \u{00B7} orders@10.0.0.5:5432",
            "the full string is in the row either way"
        );

        host.set_setting("log.dataSourceBadgeDetail", "true");
        handle_panel_message(&host, "{\"op\":\"ready\"}").unwrap();
        let state = state_of(&host);
        assert_eq!(state["badgeDetail"], true);
        assert_eq!(
            state["rows"][0]["db"], "PostgreSQL \u{00B7} orders@10.0.0.5:5432",
            "turning the switch on changes the display, not the row"
        );
    }

    /// No URL, no badge. A console log or a pasted statement is not a captured
    /// connection, and the reference never falls back to the configured dialect.
    #[test]
    fn a_row_without_a_url_shows_no_badge_at_all() {
        let (host, _guard) = test_host();
        set_log_text(MIXED_LOG);
        // And an event from an older agent (no `url` key) is the same case.
        append_captured(&captured_frame("select 1 from dual", None));
        handle_panel_message(&host, "{\"op\":\"ready\"}").unwrap();
        let state = state_of(&host);
        let rows = state["rows"].as_array().expect("rows");
        assert!(rows.len() >= 4, "{rows:?}");
        for row in rows {
            assert_eq!(row["db"], "", "no URL means no badge: {row:?}");
        }
        // The configured dialect is still stated — it is just not the badge.
        assert_eq!(state["dialect"], "MySQL");
        // What the page does with an empty value, and with the separator.
        assert!(
            PAGE.contains("if (!full) { return ''; }"),
            "an empty db draws no badge"
        );
        let separator = crate::core::dialect::jdbc_url::BADGE_DETAIL_SEPARATOR;
        assert!(
            PAGE.contains(&format!("full.split('{separator}')[0]")),
            "the page cuts on the separator the host builds the badge with"
        );
    }

    /// The Vastbase case, aligned with the reference: the badge is what the URL
    /// says. `jdbc:vastbase:` / `jdbc:dws:iam:` state Vastbase; a pgjdbc URL
    /// states PostgreSQL even when the project is an Oracle-compatible Vastbase
    /// and the configured dialect says Vastbase. The reference does not read the
    /// MyBatis-Plus `databaseId` or the compatibility mode for this, and neither
    /// does this port (registered as a known boundary).
    #[test]
    fn the_vastbase_urls_state_what_the_url_says() {
        let (host, _guard) = test_host();
        host.set_setting("dialect.default", "\"Vastbase\"");
        append_captured(&captured_frame(
            "select * from t_vastbase where id = ?",
            Some("jdbc:vastbase://10.0.0.9:5432/app"),
        ));
        append_captured(&captured_frame(
            "select * from t_pg where id = ?",
            Some("jdbc:postgresql://10.0.0.9:5432/app"),
        ));
        append_captured(&captured_frame(
            "select * from t_dws where id = ?",
            Some("jdbc:dws:iam://10.0.0.9:5432/app"),
        ));
        handle_panel_message(&host, "{\"op\":\"ready\"}").unwrap();
        let state = state_of(&host);
        let rows = state["rows"].as_array().expect("rows");
        let dbs: Vec<&str> = rows
            .iter()
            .map(|row| row["db"].as_str().unwrap_or(""))
            .collect();
        assert_eq!(
            dbs,
            [
                "Vastbase \u{00B7} app@10.0.0.9:5432",
                "PostgreSQL \u{00B7} app@10.0.0.9:5432",
                // `jdbc:dws:iam:` has no `//authority` after the subprotocol, so
                // the badge is the dialect alone — the reference's rule too.
                "Vastbase",
            ],
            "rows: {rows:?}"
        );
        // The configured dialect is Vastbase and stays Vastbase: it is the
        // formatter's fallback, not the badge.
        assert_eq!(state["dialect"], "Vastbase");
    }

    /// D-21 (T-对齐原版 W3-11): pausing holds the list where it is and nothing
    /// else. The status line — the health segment above all — is rebuilt on
    /// every push, so a paused panel is not a blind one.
    #[test]
    fn a_paused_list_freezes_its_rows_while_the_status_line_keeps_updating() {
        let (host, _guard) = test_host();
        set_log_text(MIXED_LOG);
        handle_panel_message(&host, "{\"op\":\"ready\"}").unwrap();
        let frozen = state_of(&host)["counts"]["total"].clone();
        assert_ne!(frozen, json!(0), "statements before the pause");
        assert_eq!(
            state_of(&host)["status"]["paused"],
            json!(false),
            "the panel is live by default"
        );

        handle_panel_message(&host, "{\"op\":\"toggle-pause\"}").unwrap();
        let state = state_of(&host).clone();
        assert_eq!(state["status"]["paused"], json!(true), "the switch landed");
        assert_eq!(
            state["counts"]["total"], frozen,
            "the frame that reports the pause still shows the same rows"
        );

        // A rule that catches the statement arriving while paused: the list
        // must not move, and the diagnosis count in the status line must.
        assert_eq!(
            suppress::add_rule("SELECT 99 FROM extra"),
            suppress::AddOutcome::Added
        );
        append_text("==>  Preparing: SELECT 99 FROM extra\n==> Parameters: \n");
        handle_panel_message(&host, "{\"op\":\"ready\"}").unwrap();
        let state = state_of(&host).clone();
        assert_eq!(
            state["counts"]["total"], frozen,
            "the list is frozen while paused: {}",
            state["counts"]
        );
        assert!(
            !state["rows"].to_string().contains("SELECT 99"),
            "the row that arrived during the pause is not shown: {}",
            state["rows"]
        );
        assert_eq!(
            state["status"]["suppressedCount"],
            json!(1),
            "the status line kept updating: {}",
            state["status"]
        );
        assert!(suppress::clear_rules());

        // Resuming shows what arrived in the meantime — the store never stopped
        // capturing, only the projection was held.
        handle_panel_message(&host, "{\"op\":\"toggle-pause\"}").unwrap();
        let state = state_of(&host).clone();
        assert_eq!(state["status"]["paused"], json!(false));
        assert!(
            state["rows"].to_string().contains("SELECT 99"),
            "the row captured during the pause shows again: {}",
            state["rows"]
        );
    }

    /// R-A / E-08 / E-08a: the call-stack hover layer's page wiring. The state
    /// half (the frames, their resolution and the jar-only flag) has its own
    /// cases in `logs`; this pins that the page really consumes the fields and
    /// posts the two ops, so a rename on either side cannot pass silently.
    #[test]
    fn the_page_draws_the_call_stack_layer_and_posts_the_two_jumps() {
        assert!(PAGE.contains("id=\"stackHover\""), "the hover card exists");
        assert!(PAGE.contains("id=\"stackHoverFrames\""));
        assert!(
            PAGE.contains("function showStackHover(row, anchor)"),
            "the layer is built from the row's own frames"
        );
        assert!(
            PAGE.contains("post({ op: 'jump-frame', line: row.line, frame: index })"),
            "a frame click carries the row line and the frame index, never a path"
        );
        assert!(
            PAGE.contains("post({ op: 'jump-candidate', line: row.line, candidate: index })"),
            "the candidate fallback has its own op"
        );
        // E-08a: a jar-only frame is marked and not clickable.
        assert!(PAGE.contains("frame.jar_only ? ' jaronly' : ''"));
        assert!(PAGE.contains("line.title = L.stackJarOnly || ''"));
        // The row's entry into the layer: the chip toggles the card on click /
        // Enter, and hovering a row no longer pops it (2026-12-24).
        assert!(PAGE.contains(
            "'[' + (L.stackTitle || 'Call stack') + ' ' + row.stack_frames.length + ']'"
        ));
        assert!(
            PAGE.contains("toggleStackHover(row, el);"),
            "the chip is the one way in"
        );
        assert!(
            !PAGE.contains("showStackHover(row, el); })"),
            "no mouseenter listener opens the card"
        );
        // The labels ride the push, so the page never hard-codes a sentence.
        let (host, _guard) = test_host();
        handle_panel_message(&host, "{\"op\":\"ready\"}").unwrap();
        let state = state_of(&host);
        for key in [
            "stackTitle",
            "stackHint",
            "stackJarOnly",
            "stackCandidates",
            "stackCandidatesHint",
        ] {
            assert!(
                state["labels"][key]
                    .as_str()
                    .is_some_and(|text| !text.is_empty()),
                "labels.{key} missing from the push"
            );
        }
    }

    /// A1（增强捕获独立立项）: an enhanced-channel row's `focus_key` is non-empty,
    /// and it comes off the agent's own facts — the agent's text carries no
    /// logger, so `source_of_line` finds nothing there.
    #[test]
    fn an_enhanced_row_pushes_the_source_the_agent_named() {
        let (host, _guard) = test_host();
        let body = json!({
            "sql": "select id from users where id = ?",
            "ts": 1_700_000_000_123u64,
            "dn": 4_000_000,
            "p": [[1, "42", "Long"]],
            "cands": [["cn/song/WrapperExtController.java", 145,
                       "cn.song.mybatisplus.visualizer.demo.WrapperExtController", "xmlPage"]],
            "mk": "WrapperExtServiceImpl#selectX",
            "th": "http-nio-8080-exec-1",
        });
        let frame = json!({
            "cmd": crate::capture::ws::CMD_EVENT,
            "body": body.to_string(),
        })
        .to_string();
        let crate::capture::ws::FrameDecode::Event(event) =
            crate::capture::ws::decode_frame(&frame)
        else {
            panic!("expected an event");
        };
        append_captured(&event);
        handle_panel_message(&host, "{\"op\":\"ready\"}").unwrap();
        let state = state_of(&host);
        let row = &state["rows"][0];
        assert_eq!(
            row["focus_key"], "cn.song.mybatisplus.visualizer.demo.WrapperExtController#xmlPage",
            "cands' first class+method pair is the row's focus_key: {row:?}"
        );
        assert_eq!(row["class_simple"], "WrapperExtController");
        assert_eq!(row["method"], "xmlPage");
        assert_eq!(
            row["method_key"], "WrapperExtServiceImpl#selectX",
            "mk 原样透出"
        );
        // A8: no `ff` on this frame → the mark is off.
        assert_eq!(row["frame_fallback"], false);
    }

    /// A1: with no usable candidate the `mk` fallback supplies the source, and a
    /// row whose facts name neither keeps `focus_key: null` (never a guess).
    #[test]
    fn a_row_without_source_facts_pushes_a_null_focus_key() {
        let (host, _guard) = test_host();
        append_captured(&captured_frame("select 1 from dual", None));
        handle_panel_message(&host, "{\"op\":\"ready\"}").unwrap();
        let state = state_of(&host);
        let row = &state["rows"][0];
        assert!(row["focus_key"].is_null(), "{row:?}");
        assert_eq!(row["frame_fallback"], false);

        let mk_only = json!({
            "sql": "select name from accounts where id = ?",
            "ts": 1_700_000_000_123u64,
            "dn": 1_000_000,
            "p": [[1, "7", "Long"]],
            "mk": "WrapperExtServiceImpl#selectX",
        });
        let frame = json!({
            "cmd": crate::capture::ws::CMD_EVENT,
            "body": mk_only.to_string(),
        })
        .to_string();
        let crate::capture::ws::FrameDecode::Event(event) =
            crate::capture::ws::decode_frame(&frame)
        else {
            panic!("expected an event");
        };
        append_captured(&event);
        handle_panel_message(&host, "{\"op\":\"ready\"}").unwrap();
        let state = state_of(&host);
        let rows = state["rows"].as_array().expect("rows");
        let last = rows.last().expect("a row");
        assert_eq!(
            last["focus_key"], "WrapperExtServiceImpl#selectX",
            "mk is the fallback source: {last:?}"
        );
    }

    /// A8: the agent's `ff` reaches the state row JSON — `true` for the frame it
    /// fell back to, `false` for every other row of the same push.
    #[test]
    fn the_frame_fallback_mark_reaches_the_row_json() {
        let (host, _guard) = test_host();
        let marked = json!({
            "sql": "select id from users where id = ?",
            "ts": 1_700_000_000_123u64,
            "dn": 4_000_000,
            "p": [[1, "42", "Long"]],
            "sf": "cn/song/WrapperExtController.java",
            "sl": 145,
            "ff": 1,
        });
        let frame = json!({
            "cmd": crate::capture::ws::CMD_EVENT,
            "body": marked.to_string(),
        })
        .to_string();
        let crate::capture::ws::FrameDecode::Event(event) =
            crate::capture::ws::decode_frame(&frame)
        else {
            panic!("expected an event");
        };
        append_captured(&event);
        // A second, unmarked frame in the same session.
        append_captured(&captured_frame("select 1 from dual", None));
        handle_panel_message(&host, "{\"op\":\"ready\"}").unwrap();
        let state = state_of(&host);
        let rows = state["rows"].as_array().expect("rows");
        assert_eq!(rows.len(), 2, "{rows:?}");
        assert_eq!(rows[0]["frame_fallback"], true, "ff=1 → 标记");
        assert_eq!(rows[1]["frame_fallback"], false, "无 ff → 不标记");
        // The console channel has no agent frame at all.
        set_log_text(MIXED_LOG);
        handle_panel_message(&host, "{\"op\":\"ready\"}").unwrap();
        let state = state_of(&host);
        for row in state["rows"].as_array().expect("rows") {
            assert_eq!(row["frame_fallback"], false, "{row:?}");
        }
    }
}
