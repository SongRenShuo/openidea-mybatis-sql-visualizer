//! The log list's ops (lane W2-0).
//!
//! Split out of `views::log_panel` with no behaviour change: row actions
//! (jump / delete / block), the toolbar actions (pause, clear, copy, export,
//! settings, help, community, capture), the sort / follow / group ops and the
//! filter-message parser. `mod.rs` keeps the op dispatch and calls one function
//! per arm here.

use std::collections::BTreeSet;

use openidea_plugin::{Error, Invocation, NotificationLevel, host};
use serde_json::Value;

use crate::commands::common;
use crate::core::log::{LogEntry, SourceRef};
use crate::i18n::t;
use crate::settings;

use super::history::{JumpMiss, report_miss};
use super::rows::{
    PanelRow, SqlType, apply_sort, build_rows_with, dedupe_key_token, display_rows, filter_rows,
    locate_java_source, locate_xml_source, n_plus_one_key_token,
};
use super::state::{
    ExportFile, Filter, Focus, FocusKind, SortMode, TypeFilter, buffer_cap, clear, dedupe_active,
    ensure_parsed, set_filter, slow_threshold, snapshot, store, toggle_pause,
};
use super::suppress;
use super::{VIEW_ID, format_epoch_ms, message_line, push_state};

/// Ticks (500 ms each) of a connected capture with no heartbeat before the
/// Output channel states it once. The agent's heartbeat interval is 10 s, so the
/// window is 20 s: shorter would race the first beat and cry wolf.
const SILENT_TICKS_BEFORE_REPORT: u32 = 40;

/// The machine marker a jar-only frame click leaves in Output (E-08a). The
/// sentence above it is localized; this token is not.
const KEY_FRAME_JAR_ONLY: &str = "view.logs.stack.jar_only";

thread_local! {
    /// The health line last written to Output, so a tick that sees the same
    /// counters stays quiet.
    ///
    /// A `RefCell`, not a `Cell`: `AgentHealth` grew the agent's named blind
    /// spots (`unreg` / `blind`, D-06b) and is no longer `Copy`.
    static PRINTED_HEALTH: std::cell::RefCell<Option<crate::capture::ws::AgentHealth>> =
        const { std::cell::RefCell::new(None) };
    static HAD_HEARTBEAT: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    static MISSING_REPORTED: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    static SILENT_TICKS: std::cell::Cell<u32> = const { std::cell::Cell::new(0) };
    /// A failing drain is reported once per session, not 120 times a minute.
    static DRAIN_ERROR_REPORTED: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

// ---------------------------------------------------------------------------
// Row actions: jump / focus / delete / block (lane L28)
// ---------------------------------------------------------------------------
/// Opens `file` at the 0-based `line` with no fallback: the host's own answer.
///
/// [`reveal`] wraps this with the clipboard/Output fallback the log list uses;
/// the history jump (lane W49) calls it directly because it reports the refusal
/// reason itself instead of the generic "cannot open" line.
pub(super) fn try_open(file: &str, line: u32) -> Result<(), Error> {
    host::open_location(file, line, 0)
}

/// Opens `file` at the 0-based `line`, falling back to a visible copy when the
/// host refuses (a window-less call, a closed project).
///
/// The fallback is what `docs/LIMITS.md` promises for a host that cannot open
/// files: the position still reaches the user, on the clipboard and in the
/// Output channel.
pub(super) fn reveal(file: &str, line: u32) -> Result<(), Error> {
    match try_open(file, line) {
        Ok(()) => Ok(()),
        Err(_) => {
            let position = format!("{file}:{}", line + 1);
            let _ = host::copy_to_clipboard(&position);
            common::emit(&format!(
                "-- {} ({position})\n",
                t("view.logs.jump.unavailable")
            ))?;
            Ok(())
        }
    }
}

/// The row's `class#method`, parsed on demand (the buffer is parsed lazily).
fn row_source(line_no: usize) -> Option<SourceRef> {
    let mut state = store();
    ensure_parsed(&mut state);
    let source = state.sources.source(line_no).cloned();
    drop(state);
    source
}

/// Jumps to the row's Java method.
///
/// The index miss is retried from disk ([`locate_java_source`]): a session whose
/// index is still empty — the state right after a restart — used to make this
/// item do nothing at all. A miss that survives the retry is stated in the
/// Output channel rather than swallowed, which is the same surface the history
/// tab's jump uses.
///
/// A row the enhanced channel produced states no logger at all, so
/// [`row_source`] is empty and this item used to stop at `NoSource`: those rows
/// could never be jumped. The agent's own source candidates are the fallback
/// (lane E-C, A4) — the reference's `EntryJumpResolver.resolveCandidates`
/// (`EntryJumpResolver.kt:65-80`) opens the first candidate the stack order can
/// resolve, and so does this. Every candidate that resolves neither through the
/// index nor through its own path leaves the miss stated, never swallowed.
fn jump_java(ctx: &Invocation, line_no: usize) -> Result<(), Error> {
    let source = row_source(line_no);
    if let Some(source) = &source
        && let Some((file, line)) = locate_java_source(ctx, source)
    {
        return reveal(&file, line);
    }
    // A1b (2026-12-24): the agent's `sf`/`sl` — a source-root-relative path
    // and a 1-based line. The reference jumps by this position first
    // (`EntryJumpResolver.resolve`: `sourceFile` → `sourceLine - 1`), and it
    // works without the Java method index: right after a restart the index
    // may not hold the class yet, while the file is on disk and the path
    // names it. `mk` (the `Simple#method` fallback below) needs the index.
    if let Some((file, line)) = row_source_path_target(ctx, line_no) {
        return reveal(&file, line);
    }
    for candidate in row_candidates(line_no) {
        if let Some((file, line)) = candidate_target(ctx, &candidate) {
            return reveal(&file, line);
        }
    }
    // A3: no logger and no candidates — the agent's `mk` (`Simple#method`) is
    // the only source the row has (the key its `focus_key` shows). Try it
    // before saying the row has no source. A facts source that still cannot be
    // placed is a *miss in the index*, not "this row names no method": saying
    // NoSource here pointed the reader at the log line while the row had in
    // fact named `Simple#method` (the jump item was enabled off `focus_key`).
    if let Some(facts_source) = row_facts_source(line_no) {
        if let Some((file, line)) = locate_java_source(ctx, &facts_source) {
            return reveal(&file, line);
        }
        return report_miss(JumpMiss::NotIndexed(facts_source.key()));
    }
    match source {
        Some(source) => report_miss(JumpMiss::NotIndexed(source.key())),
        None => report_miss(JumpMiss::NoSource),
    }
}

/// The agent's `sf`/`sl` position resolved to a project file, as
/// `(file, 0-based line)`.
///
/// The path is relative to a source root (`cn/song/.../SchedulerDemoTask.java`),
/// so it is tried under the two conventional roots first and then anywhere in
/// the project (multi-module, non-standard layout) — the same order
/// [`locate_java_source`] uses, but by path instead of by class name.
fn row_source_path_target(ctx: &Invocation, line_no: usize) -> Option<(String, u32)> {
    let raw = {
        let mut state = store();
        ensure_parsed(&mut state);
        state
            .row_db
            .facts(line_no)
            .and_then(|facts| facts.source_path.clone())
    }?;
    let (rel, one_based) = split_source_path(&raw);
    let rel = rel.trim().trim_start_matches(['/', '\\']);
    if rel.is_empty() {
        return None;
    }
    let zero_based = one_based.saturating_sub(1);
    let project = ctx.project()?;
    if let Ok(root) = project.root() {
        let root = root.trim_end_matches('/');
        for source in ["src/main/java", "src/test/java"] {
            let path = format!("{root}/{source}/{rel}");
            if project.read_file(&path).is_ok() {
                return Some((path, zero_based));
            }
        }
    }
    for path in project
        .find_files(&format!("**/{rel}"), 8)
        .unwrap_or_default()
    {
        if project.read_file(&path).is_ok() {
            return Some((path, zero_based));
        }
    }
    None
}

/// `file:line` → `(file, line)`; a path without a numeric suffix keeps line `0`
/// (the file opens at its top rather than at an invented position).
fn split_source_path(raw: &str) -> (&str, u32) {
    match raw.rsplit_once(':') {
        Some((file, line)) => match line.trim().parse::<u32>() {
            Ok(number) => (file, number),
            Err(_) => (raw, 0),
        },
        None => (raw, 0),
    }
}

/// The class/method the capture facts name (A1) — the source the row's
/// `focus_key` shows when the log text carries no logger.
fn row_facts_source(line_no: usize) -> Option<SourceRef> {
    let mut state = store();
    ensure_parsed(&mut state);
    let source = state
        .row_db
        .facts(line_no)
        .and_then(|facts| facts.derived_source());
    drop(state);
    source
}

/// Jumps to the row's mapper XML statement (see [`jump_java`]).
///
/// Deliberately **no** candidate fallback here: `cands` is a Java call stack, and
/// its `class#method` is no `namespace.id` — an XML statement id needs the mapper
/// namespace, which no candidate states (the reference's enhanced-channel rows
/// cannot jump to XML either; see the plan's §七 A3).
fn jump_xml(ctx: &Invocation, line_no: usize) -> Result<(), Error> {
    let Some(source) = row_source(line_no) else {
        return report_miss(JumpMiss::NoSource);
    };
    match locate_xml_source(ctx, &source) {
        Some((file, line)) => reveal(&file, line),
        None => report_miss(JumpMiss::NotIndexed(source.key())),
    }
}

/// Removes one line from the buffer (`删除`). The line number is what the page
/// has; the text itself is left alone, so the numbering of every other row
/// stays valid.
fn remove_line(line_no: usize) {
    store().removed.insert(line_no);
}

/// Blocks the row's `class_name#method` for this session (`屏蔽此方法`).
///
/// Returns the key that was blocked, if the row had a source. A row without a
/// logger (the enhanced channel) states its source only on the capture facts
/// (A1) — the same key its `focus_key` shows — so that key is read too: the
/// page enables the item off `focus_key`, and a click that hid nothing would
/// be a dead button.
fn block_line(line_no: usize) -> Option<String> {
    let mut state = store();
    ensure_parsed(&mut state);
    let key = state
        .sources
        .source(line_no)
        .map(SourceRef::key)
        .or_else(|| {
            state
                .row_db
                .facts(line_no)
                .and_then(|facts| facts.derived_source())
                .map(|source| source.key())
        });
    if let Some(key) = &key {
        state.blocked.insert(key.clone());
    }
    key
}

/// Clears the session's blocked methods.
fn unblock_all() {
    store().blocked.clear();
}

/// Flips the expanded state of the group the row's `kind` badge toggles
/// (lane L26).
///
/// `kind` is `dedupe` (the ⨉N badge) or `group` (the ×N badge). A row that
/// states no such group is a no-op: the page only makes the badge clickable
/// when the key exists.
fn toggle_group(line_no: usize, kind: &str) {
    let mut state = store();
    ensure_parsed(&mut state);
    let rows = display_rows(
        &state.analysis,
        &state.sources,
        &state.row_db,
        &state.removed,
        &state.blocked,
        dedupe_active(&state),
        slow_threshold(),
        &state.expanded,
    );
    let Some(row) = rows.iter().find(|row| row.line_no == line_no) else {
        return;
    };
    let key = match kind {
        "dedupe" => row.dedupe_key.clone(),
        _ => row.n_plus_one_key.clone(),
    };
    if key.is_empty() {
        return;
    }
    let combined = if kind == "dedupe" {
        dedupe_key_token(&key)
    } else {
        n_plus_one_key_token(&key)
    };
    if state.expanded.contains(&combined) {
        state.expanded.remove(&combined);
    } else {
        state.expanded.insert(combined);
    }
}

/// The one-screen shortcut/interaction cheat sheet the help button prints.
fn help_text() -> String {
    let lines = [
        t("view.logs.help.title"),
        t("view.logs.help.search"),
        t("view.logs.help.tab"),
        t("view.logs.help.dblclick"),
        t("view.logs.help.menu"),
        t("view.logs.help.scroll"),
        t("view.logs.help.sort"),
        t("view.logs.help.blocked"),
    ];
    let mut out = String::new();
    for line in lines {
        out.push_str("-- ");
        out.push_str(&line);
        out.push('\n');
    }
    out
}
fn filter_from_message(message: &Value) -> Filter {
    let selected: BTreeSet<SqlType> = message
        .get("types")
        .and_then(|value| value.as_array())
        .map(|values| {
            values
                .iter()
                .filter_map(|value| value.as_str())
                .filter_map(SqlType::parse)
                .collect::<BTreeSet<_>>()
        })
        .unwrap_or_default();
    let types = match message
        .get("types_mode")
        .and_then(|value| value.as_str())
        .unwrap_or("")
    {
        "none" => TypeFilter::None,
        "only" => TypeFilter::Only(selected),
        "all" => TypeFilter::All,
        // No mode: an empty selection means "all" (backward-compatible).
        _ if selected.is_empty() => TypeFilter::All,
        _ => TypeFilter::Only(selected),
    };
    let keyword = message
        .get("keyword")
        .and_then(|value| value.as_str())
        .unwrap_or("")
        .to_string();
    // A focus chip rides the same `filter` op as the other filters; `null` or a
    // missing value clears it.
    let focus = message.get("focus").and_then(|value| {
        let kind = FocusKind::parse(value.get("kind")?.as_str()?)?;
        let value = value.get("value")?.as_str()?.trim();
        (!value.is_empty()).then(|| Focus {
            kind,
            value: value.to_string(),
        })
    });
    Filter {
        types,
        slow_only: message
            .get("slow_only")
            .and_then(|value| value.as_bool())
            .unwrap_or(false),
        keyword,
        match_case: message
            .get("match_case")
            .and_then(|value| value.as_bool())
            .unwrap_or(false),
        regex: message
            .get("regex")
            .and_then(|value| value.as_bool())
            .unwrap_or(false),
        dedupe: message
            .get("dedupe")
            .and_then(|value| value.as_bool())
            .unwrap_or(true),
        focus,
    }
}
pub(super) fn all_sql() -> String {
    // Suppressed statements were never meant to be seen again; "Copy all" and
    // the export keep them out, like the rows themselves (lane E).
    let suppression = suppress::matcher();
    // N-3: the host-toolbar "copy all" is a copy exit like the row menu's, so a
    // masking switch on masks it the same way.
    let mask = settings::mask_enabled();
    snapshot()
        .entries
        .iter()
        .filter(|entry| entry.has_sql() && !suppression.hidden(&entry.sql, &entry.raw_sql))
        .map(|entry| {
            if mask {
                settings::mask_text(&entry.sql)
            } else {
                entry.sql.clone()
            }
        })
        .collect::<Vec<_>>()
        .join(";\n")
}

/// SQL of the visible (filtered + capped) rows, joined for the export action.
///
/// The rows leave in the order the list shows them (lane A): the reference's
/// `ExportVisibleAction` exports the visible entries, so the export follows the
/// active sort mode instead of capture order.
pub fn visible_sql() -> String {
    export_rows()
        .iter()
        .map(|row| format!("{};", row.sql))
        .collect::<Vec<_>>()
        .join("\n")
}

/// The visible rows themselves: filtered, capped, sorted, suppression applied,
/// statement present — exactly what the list shows (B-13).
///
/// The export formats all read this one list, so `.sql`, `.csv`, `.md`, `.json`,
/// `.tsv` and `.txt` can never disagree about which rows are in the file.
///
/// N-3 / D-11 (T-对齐原版 W1-2): with a masking switch on
/// ([`crate::settings::mask_enabled`]) the copy-ready text of every row is
/// passed through [`crate::settings::mask_text`] here — once, at the last exit
/// before a row leaves the plugin. The store keeps the original: masking is a
/// projection for the reader, not a rewrite of what was captured (that half is
/// the agent's CONFIG, lane L-D), so turning the switch off needs no re-parse.
fn export_rows() -> Vec<PanelRow> {
    let rows = visible_rows();
    if !settings::mask_enabled() {
        return rows;
    }
    rows.into_iter().map(mask_row).collect()
}

/// [`export_rows`] without the masking projection.
fn visible_rows() -> Vec<PanelRow> {
    let mut state = store();
    ensure_parsed(&mut state);
    let slow_threshold_ms = slow_threshold();
    let dedupe = settings::get_bool("log.dedupe", true);
    let rows = build_rows_with(
        &state.analysis,
        Some(&state.sources),
        Some(&state.row_db),
        &state.removed,
        &state.blocked,
        dedupe,
        slow_threshold_ms,
    );
    let filter = state.filter.clone();
    let sort = state.sort;
    drop(state);
    // A suppressed row is not part of what the list shows, so it is not part of
    // what "Export visible" exports either (lane E).
    let suppression = suppress::matcher();
    let rows: Vec<PanelRow> = if suppression.is_empty() {
        rows
    } else {
        rows.into_iter()
            .filter(|row| !suppression.hidden(&row.sql, &row.raw_sql))
            .collect()
    };
    let filtered = filter_rows(&rows, &filter, slow_threshold_ms);
    let cap = buffer_cap();
    let start = filtered.len().saturating_sub(cap);
    let mut shown: Vec<&PanelRow> = filtered[start..].iter().collect();
    apply_sort(&mut shown, sort);
    shown
        .into_iter()
        .filter(|row| !row.sql.is_empty())
        .cloned()
        .collect()
}

/// One row with its sensitive shapes masked (N-3): the statement, its
/// placeholder form, its parameters and the original line an error row shows.
///
/// The identity of a row — line number, times, counts, the logger it came from
/// — is untouched: the reader still has to be able to tell *which* statement
/// ran. [`crate::settings::mask_text`] is the one implementation; this only
/// decides which fields of a row go through it.
pub(super) fn mask_row(row: PanelRow) -> PanelRow {
    PanelRow {
        sql: settings::mask_text(&row.sql),
        raw_sql: settings::mask_text(&row.raw_sql),
        params: row
            .params
            .iter()
            .map(|param| settings::mask_text(param))
            .collect(),
        raw_line: row.raw_line.as_deref().map(settings::mask_text),
        ..row
    }
}

/// One export format of the visible rows (B-13).
///
/// `format` is the page's token; an unknown one falls back to `sql` instead of
/// inventing a fifth shape. Every format carries the same rows in the list's
/// order, and the statements are the **full** ones from the store — the list
/// truncates for display, an export never does.
pub(super) fn export_body(format: &str, rows: &[PanelRow]) -> String {
    match format {
        "csv" => export_csv(rows),
        "md" => export_md(rows),
        "json" => export_json(rows),
        "tsv" => export_tsv(rows),
        "txt" => export_txt(rows),
        _ => export_sql_text(rows),
    }
}

/// Tab-separated fields (E-17, the reference's `tsvField`): TSV has no escape,
/// so a tab or a line break inside a field would start a new column or row.
/// Both become spaces.
fn tsv_field(value: &str) -> String {
    value.replace(['\t', '\n', '\r'], " ")
}

/// `tsv`: the CSV's columns, tab separated.
fn export_tsv(rows: &[PanelRow]) -> String {
    let mut out =
        String::from("time\tduration_ms\ttype\tdb\trows_affected\tclass\tmethod\tthread\tsql\n");
    for row in rows {
        let cells = export_cells(row);
        out.push_str(
            &cells
                .iter()
                .map(|cell| tsv_field(cell))
                .collect::<Vec<_>>()
                .join("\t"),
        );
        out.push('\n');
    }
    out
}

/// `txt` (E-17, the reference's `formatTxt`): one block per statement — a
/// separator, the time / source / duration line, then the statement with its
/// own line breaks kept. The shape a person reads, not a script.
fn export_txt(rows: &[PanelRow]) -> String {
    let mut out = String::new();
    for (index, row) in rows.iter().enumerate() {
        out.push_str(&format!("-- === SQL #{} ===\n", index + 1));
        let mut meta = format!("-- time: {}", row.time_text());
        if !row.method().is_empty() || !row.class_name().is_empty() {
            meta.push_str(&format!(" | source: {}#{}", row.class_name(), row.method()));
        }
        if let Some(ms) = row.duration_ms {
            meta.push_str(&format!(" | {ms} ms"));
        }
        out.push_str(&meta);
        out.push('\n');
        out.push_str(row.sql.trim_end());
        out.push_str("\n\n");
    }
    out
}

/// The columns the CSV and TSV exports share, in order.
fn export_cells(row: &PanelRow) -> Vec<String> {
    vec![
        row.time_text(),
        row.duration_ms
            .map(|ms| format!("{ms}"))
            .unwrap_or_default(),
        row.sql_type.token().to_string(),
        // T-SqlLogDbTypeBadge: the row's own target-database badge, the
        // full string (`方言` or `方言 · 库名@host:port`); empty when the
        // statement's event carried no URL. The export is a record, so it
        // always carries the full string — `log.dataSourceBadgeDetail` is a
        // display gate on the page only.
        row.db.clone(),
        row.affected_rows.map(|n| n.to_string()).unwrap_or_default(),
        row.class_name().to_string(),
        row.method().to_string(),
        row.thread().to_string(),
        row.sql.clone(),
    ]
}

fn export_sql_text(rows: &[PanelRow]) -> String {
    let mut out = format!("-- mybatis-sql log export: {} row(s)\n", rows.len());
    for row in rows {
        out.push_str(&row.sql);
        out.push_str(";\n");
    }
    out
}

/// RFC 4180 quoting: a field with a quote, a comma or a line break is wrapped
/// and its quotes doubled.
fn csv_field(value: &str) -> String {
    if value.contains([',', '"', '\n', '\r']) {
        format!("\"{}\"", value.replace('"', "\"\""))
    } else {
        value.to_string()
    }
}

fn export_csv(rows: &[PanelRow]) -> String {
    let mut out = String::from("time,duration_ms,type,db,rows_affected,class,method,thread,sql\n");
    for row in rows {
        out.push_str(
            &export_cells(row)
                .iter()
                .map(|cell| csv_field(cell))
                .collect::<Vec<_>>()
                .join(","),
        );
        out.push('\n');
    }
    out
}

fn export_md(rows: &[PanelRow]) -> String {
    let mut out = String::from(
        "| # | time | duration | type | method | thread | sql |\n| --- | --- | --- | --- | --- | --- | --- |\n",
    );
    for (index, row) in rows.iter().enumerate() {
        out.push_str(&format!(
            "| {} | {} | {} | {} | {} | {} | {} |\n",
            index + 1,
            md_cell(&row.time_text()),
            row.duration_ms
                .map(|ms| format!("{ms}ms"))
                .unwrap_or_default(),
            row.sql_type.token(),
            md_cell(row.method()),
            md_cell(row.thread()),
            md_cell(&row.sql),
        ));
    }
    out
}

/// A Markdown table cell: a pipe would split the row and a newline would end
/// it, so both become escapes the renderer keeps as text.
fn md_cell(value: &str) -> String {
    value.replace('|', "\\|").replace(['\r', '\n'], " ")
}

fn export_json(rows: &[PanelRow]) -> String {
    let items: Vec<Value> = rows
        .iter()
        .map(|row| {
            serde_json::json!({
                "time": row.time_text(),
                "durationMs": row.duration_ms,
                "type": row.sql_type.token(),
                "rowsAffected": row.affected_rows,
                "class": row.class_name(),
                "method": row.method(),
                "thread": row.thread(),
                "line": row.line_no,
                "sql": row.sql,
            })
        })
        .collect();
    let text = serde_json::to_string_pretty(&items).unwrap_or_else(|_| "[]".to_string());
    format!("{text}\n")
}

/// `logs.export`-style default name: the format's extension plus a local
/// timestamp, so two exports of one session never collide in the dialog.
fn export_file_name(format: &'static str) -> String {
    let stamp = super::format_epoch_ms(super::now_ms() as i64)
        .replace([' ', ':'], "")
        .replace('-', "");
    format!("sqlv-logs-{stamp}.{format}")
}

/// `export` (B-13): hands the page a file to save through the platform's save
/// dialog (`window.openidea.saveFile`).
///
/// The host never names a path — the page cannot either, so the dialog is the
/// only writer. The payload rides the next state push as a one-shot
/// `exportFile`; the page reports back with `export-done`, which is what turns
/// into the single notice.
pub(super) fn export(message: &Value) -> Result<(), Error> {
    // E-17: `tsv` and `txt` are the two shapes the reference's export menu has
    // that this one lacked. An unknown token still falls back to `sql`.
    let format = match message.get("format").and_then(Value::as_str) {
        Some("csv") => "csv",
        Some("md") => "md",
        Some("json") => "json",
        Some("tsv") => "tsv",
        Some("txt") => "txt",
        _ => "sql",
    };
    let rows = export_rows();
    if rows.is_empty() {
        return common::emit(&format!("-- {}\n", t("view.logs.status.export_empty")));
    }
    let file = ExportFile {
        format,
        name: export_file_name(format),
        text: export_body(format, &rows),
        rows: rows.len(),
    };
    let file_for_notice = file.clone();
    {
        let mut state = store();
        state.export_file = Some(file);
        state.last_export = Some(file_for_notice);
    }
    push_state()?;
    Ok(())
}

/// `export-output`: the fallback for a host whose page has no `saveFile`.
///
/// The visible rows go to the Output channel exactly as before, so the export
/// button is never a dead end on an older host.
pub(super) fn export_output() -> Result<(), Error> {
    common::emit(&visible_sql())?;
    Ok(())
}

/// `export-done`: the page saved (or cancelled) the file it was handed.
///
/// Only a save is reported: a cancelled dialog is the user's decision, not an
/// event worth a balloon.
pub(super) fn export_done(message: &Value) -> Result<(), Error> {
    let saved = message
        .get("path")
        .and_then(Value::as_str)
        .map(str::trim)
        .unwrap_or("");
    if saved.is_empty() {
        return Ok(());
    }
    let last = store().last_export.clone();
    let body = match &last {
        Some(file) => format!(
            "{} → {} ({} row(s))",
            t("view.logs.status.export_saved"),
            saved,
            file.rows
        ),
        None => format!("{} → {}", t("view.logs.status.export_saved"), saved),
    };
    host::notify(NotificationLevel::Info, &t("view.logs.export.title"), &body);
    common::emit(&format!("-- {body}\n"))?;
    Ok(())
}

fn entry_of_line(line_no: usize) -> Option<LogEntry> {
    snapshot()
        .entries
        .into_iter()
        .find(|entry| entry.line_no == line_no)
}

pub(super) fn sql_of_line(line_no: usize) -> Option<String> {
    entry_of_line(line_no)
        .map(|entry| entry.sql)
        .filter(|sql| !sql.is_empty())
}

fn time_of_line(line_no: usize) -> Option<String> {
    snapshot()
        .entries
        .into_iter()
        .find(|entry| entry.line_no == line_no)
        .and_then(|entry| entry.timestamp_ms)
        .map(format_epoch_ms)
}
// ---------------------------------------------------------------------------
// Ops (the dispatch in `mod.rs` calls one of these per arm)
// ---------------------------------------------------------------------------

/// `filter`: replaces the whole filter and pushes the narrowed rows.
pub(super) fn filter(message: &Value) -> Result<(), Error> {
    set_filter(filter_from_message(message));
    let _ = push_state();
    Ok(())
}

/// `toggle-pause`: flips the refresh pause and refreshes the view.
pub(super) fn toggle_pause_op() -> Result<(), Error> {
    toggle_pause();
    let _ = push_state();
    host::refresh_view(VIEW_ID);
    Ok(())
}

/// `clear`: drops the buffered text and the derived groups.
pub(super) fn clear_op() -> Result<(), Error> {
    clear();
    let _ = push_state();
    host::refresh_view(VIEW_ID);
    Ok(())
}

/// `copy-all`: the visible SQL onto the clipboard.
pub(super) fn copy_all() -> Result<(), Error> {
    let sql = visible_sql();
    if !sql.is_empty() {
        host::copy_to_clipboard(&sql)?;
    }
    Ok(())
}

/// `copy-line`: one row's full statement.
///
/// N-3: a masking switch on masks what goes to the clipboard — the row on
/// screen is masked, so a copy that restored the original would be the one
/// unmasked exit left in the panel.
pub(super) fn copy_line(message: &Value) -> Result<(), Error> {
    if let Some(line) = message_line(message) {
        let sql = sql_of_line(line).unwrap_or_default();
        let sql = mask_if_enabled(&sql);
        if !sql.is_empty() {
            host::copy_to_clipboard(&sql)?;
        }
    }
    Ok(())
}

/// `sql` through [`settings::mask_text`] when a masking switch is on, unchanged
/// otherwise. The one place a copy asks; the row projection and the exports
/// go through [`mask_row`].
pub(super) fn mask_if_enabled(sql: &str) -> String {
    if settings::mask_enabled() {
        settings::mask_text(sql)
    } else {
        sql.to_string()
    }
}

/// `copy-line-mode` (E-11 / B-40, T-对齐原版 W3-9): one row's statement copied
/// in one of the three display shapes — `single` / `keyword_wrap` /
/// `formatted` — through the very transform the list uses
/// ([`rows::list_display_sql`]), so what lands on the clipboard is what the row
/// shows. The reference's `CopySqlAction` (`SqlLogPanelActions.kt:187-190`).
///
/// The statement is taken from the store, not from the page: the page's text is
/// truncated to `render.truncateSql`, and a copy built from it would be a
/// shortened copy. The masking switch is applied here exactly as in
/// [`copy_line`], so this is not a new unmasked exit.
pub(super) fn copy_line_mode(message: &Value) -> Result<(), Error> {
    let Some(line) = message_line(message) else {
        return Ok(());
    };
    let sql = sql_of_line(line).unwrap_or_default();
    if sql.is_empty() {
        return Ok(());
    }
    let mode = match message.get("mode").and_then(Value::as_str) {
        Some("keyword_wrap") => "keyword_wrap",
        Some("formatted") => "formatted",
        _ => "single",
    };
    // The row's own dialect when its captured URL named one, the configured one
    // otherwise — the same choice the list formatter makes (`mod.rs`), so a
    // PostgreSQL statement is formatted as PostgreSQL in the copy too.
    let (configured, _) = crate::views::workbench::configured_dialect();
    let dialect = super::row_dialect(line).unwrap_or(configured);
    let (text, _tail) = super::rows::list_display_sql(&sql, mode, &dialect);
    host::copy_to_clipboard(&mask_if_enabled(&text))?;
    Ok(())
}

/// `copy-time`: one row's timestamp.
pub(super) fn copy_time(message: &Value) -> Result<(), Error> {
    if let Some(line) = message_line(message)
        && let Some(time) = time_of_line(line)
    {
        host::copy_to_clipboard(&time)?;
    }
    Ok(())
}

/// `copy-example` (B-18): the empty state's third entry.
///
/// A panel with no rows used to be a dead end — two lines of advice and
/// nothing to click. This op puts a sample console-log block on the clipboard so
/// the reader can paste it into the "Log → SQL" tab and watch the round trip
/// work without waiting for a capture channel. The text comes from the i18n
/// table (`view.logs.empty.example`), so it is localised once, in the host.
pub(super) fn copy_example() -> Result<(), Error> {
    let sample = t("view.logs.empty.example");
    if !sample.trim().is_empty() {
        host::copy_to_clipboard(&sample)?;
    }
    Ok(())
}

/// `open-line`: the row's statement in the preview dialog.
///
/// The row is handed over whole, not as a string: the dialog needs the
/// placeholder form for its rebind base and the parameters for its column. The
/// reference's double-click always opens `SqlPreviewDialog`; it never selects
/// or rewrites the independent preview tab.
pub(super) fn open_line(message: &Value, _ctx: &Invocation) -> Result<(), Error> {
    if let Some(line) = message_line(message)
        && let Some(entry) = entry_of_line(line)
        && !entry.sql.trim().is_empty()
    {
        // W43: the row's logger (`类名#方法`) is what the preview's 出处 cell
        // shows. The entry itself carries no file and no line number, so
        // neither is invented — a row without a logger simply gets no cell.
        let source = crate::views::log_panel::source_ref(line);
        // T-SqlLogDbTypeBadge: the row's URL-inferred dialect (when the agent
        // event carried one) is what the dialog must show and format with, so
        // its `方言` matches the row header's `[PostgreSQL]` instead of falling
        // back to the configured dialect.
        let dialect = crate::views::log_panel::row_dialect(line);
        let (mut model, base) = crate::views::workbench::log_model_with_dialect(
            &entry,
            source.as_ref(),
            dialect.as_deref(),
        );
        // T-对齐原版（2026-12-24）：实时行的调用栈 / 线程在捕获事实（row_db）上，
        // 解析出来的 entry 里没有——预览页的调用栈信息从这里补齐。
        let (stack, thread) = crate::views::log_panel::row_stack_for_preview(line);
        if model.stack_digest.is_none() {
            model.stack_digest = stack;
        }
        if model.thread_name.is_none() {
            model.thread_name = thread;
        }
        model.log_line = Some(line);
        crate::commands::open_workbench::open_dialog_model(model, &base)?;
    }
    Ok(())
}

/// `jump-java`: the row's Java method.
pub(super) fn jump_java_op(message: &Value, ctx: &Invocation) -> Result<(), Error> {
    if let Some(line) = message_line(message) {
        jump_java(ctx, line)?;
    }
    Ok(())
}

/// `jump-xml`: the row's mapper XML statement.
pub(super) fn jump_xml_op(message: &Value, ctx: &Invocation) -> Result<(), Error> {
    if let Some(line) = message_line(message) {
        jump_xml(ctx, line)?;
    }
    Ok(())
}

/// `jump-frame`: one frame of the row's call stack (E-08).
///
/// The page sends the **row's** line number and the 0-based index of the frame
/// it clicked; it never sends a path or a line of its own. The frame is read
/// back out of the row's `stackDigest` here, so the page cannot make the host
/// open a file the agent never named.
///
/// A frame the memory index cannot place is retried from disk once
/// ([`locate_java_source`], the same path the row jump uses): an empty index
/// right after a restart is the ordinary case, and "not indexed (yet)" is not
/// "no source". A frame that survives the retry is a JAR frame (E-08a), and the
/// click states that instead of doing nothing.
pub(super) fn jump_frame_op(message: &Value, ctx: &Invocation) -> Result<(), Error> {
    let Some(line) = message_line(message) else {
        return Ok(());
    };
    let index = message.get("frame").and_then(Value::as_u64).unwrap_or(0) as usize;
    let Some(digest) = row_stack_digest(line) else {
        return report_miss(JumpMiss::NoSource);
    };
    let Some(frame) = crate::views::log_panel::stack_frames(&digest)
        .into_iter()
        .nth(index)
    else {
        return report_miss(JumpMiss::NoSource);
    };
    let source = SourceRef {
        class_name: frame.class_name.clone(),
        class_simple: frame
            .class_name
            .rsplit('.')
            .next()
            .unwrap_or(frame.class_name.as_str())
            .to_string(),
        method: frame.method.clone(),
    };
    // The frame's own line is where execution was (1-based in the digest);
    // `open_location` takes 0-based lines, and the method's declaration line is
    // the fallback when the frame stated no position.
    let open = |file: &str, declaration: u32| {
        if frame.line > 0 {
            reveal(file, frame.line - 1)
        } else {
            reveal(file, declaration)
        }
    };
    match locate_java_source(ctx, &source) {
        Some((file, declaration)) => open(&file, declaration),
        // E-08a: the frame's class is not in this project — its source sits in
        // a JAR (or nowhere). Said out loud, so "the click did nothing" cannot
        // be mistaken for a broken bridge.
        None => {
            common::emit(&format!(
                "-- {} ({}) [{KEY_FRAME_JAR_ONLY}]\n",
                t("view.logs.stack.jar_only"),
                frame.class_method
            ))?;
            Ok(())
        }
    }
}

/// `jump-candidate`: one of the agent's source candidates (E-21).
///
/// `source_candidates` is what the agent read off the *real* call stack, so it
/// is the fallback when the index resolves no `jump_file` for the row. The page
/// again sends only the row line and the 0-based candidate index; the path comes
/// from the row's own facts, never from the page.
///
/// The candidate's line is `0` when the agent did not know one; the file is then
/// opened at its top rather than at an invented position.
pub(super) fn jump_candidate_op(message: &Value, ctx: &Invocation) -> Result<(), Error> {
    let Some(line) = message_line(message) else {
        return Ok(());
    };
    let index = message
        .get("candidate")
        .and_then(Value::as_u64)
        .unwrap_or(0) as usize;
    let Some(candidate) = row_candidates(line).into_iter().nth(index) else {
        return report_miss(JumpMiss::NoSource);
    };
    if candidate.file.trim().is_empty() {
        return report_miss(JumpMiss::NoSource);
    }
    let Some((file, zero_based)) = candidate_target(ctx, &candidate) else {
        return report_miss(JumpMiss::NoSource);
    };
    reveal(&file, zero_based)
}

/// The `class#method` one agent candidate states, as the [`SourceRef`] the index
/// is asked about. `None` when the candidate states no class or no method —
/// there is nothing to look up then, never a guess.
fn candidate_source(candidate: &crate::core::log::SourceCandidate) -> Option<SourceRef> {
    let class_name = candidate.class_name.clone().unwrap_or_default();
    let method = candidate.method.clone().unwrap_or_default();
    if class_name.is_empty() || method.is_empty() {
        return None;
    }
    Some(SourceRef {
        class_simple: class_name
            .rsplit('.')
            .next()
            .unwrap_or(&class_name)
            .to_string(),
        class_name,
        method,
    })
}

/// Where one agent-reported candidate opens, as `(file, 0-based line)`.
///
/// The agent's `cands` path is relative to the project root; `open_location`
/// wants the path the host handed in. The declaration lookup is therefore tried
/// first (`class#method` → the indexed file), and the candidate's own path is
/// the fallback — [`reveal`] puts the position on the clipboard when the host
/// refuses it, so the reader still gets somewhere.
///
/// The candidate's line is `0` when the agent did not know one; the file is then
/// opened at its top rather than at an invented position. `None` when the
/// candidate resolves neither way: no `class#method` the index knows and no path
/// of its own.
fn candidate_target(
    ctx: &Invocation,
    candidate: &crate::core::log::SourceCandidate,
) -> Option<(String, u32)> {
    let zero_based = candidate.line.saturating_sub(1) as u32;
    if let Some(source) = candidate_source(candidate)
        && let Some((file, _)) = locate_java_source(ctx, &source)
    {
        return Some((file, zero_based));
    }
    if candidate.file.trim().is_empty() {
        return None;
    }
    Some((candidate.file.clone(), zero_based))
}

/// The row's call-stack digest: the capture event's `sd` (`row_db`'s side
/// channel) first, then whatever the parsed entry states (the buffer is parsed
/// lazily, so this goes through [`ensure_parsed`]).
fn row_stack_digest(line_no: usize) -> Option<String> {
    let mut state = store();
    ensure_parsed(&mut state);
    let from_event = state
        .row_db
        .facts(line_no)
        .and_then(|facts| facts.stack_digest.clone());
    let from_entry = state
        .analysis
        .entries
        .iter()
        .find(|entry| entry.line_no == line_no)
        .and_then(|entry| entry.stack_digest.clone());
    let digest = from_event.or(from_entry);
    drop(state);
    digest
}

/// The row's agent-reported source candidates, the event's own order first.
fn row_candidates(line_no: usize) -> Vec<crate::core::log::SourceCandidate> {
    let mut state = store();
    ensure_parsed(&mut state);
    let from_event = state
        .row_db
        .facts(line_no)
        .map(|facts| facts.source_candidates.clone())
        .unwrap_or_default();
    if !from_event.is_empty() {
        drop(state);
        return from_event;
    }
    let from_entry = state
        .analysis
        .entries
        .iter()
        .find(|entry| entry.line_no == line_no)
        .map(|entry| entry.source_candidates.clone())
        .unwrap_or_default();
    drop(state);
    from_entry
}

/// `delete-line`: drops one line from the displayed rows.
pub(super) fn delete_line(message: &Value) -> Result<(), Error> {
    if let Some(line) = message_line(message) {
        remove_line(line);
        let _ = push_state();
    }
    Ok(())
}

/// `block-method`: mutes the row's `class_name#method` for this session.
pub(super) fn block_method(message: &Value) -> Result<(), Error> {
    if let Some(line) = message_line(message)
        && block_line(line).is_some()
    {
        let _ = push_state();
    }
    Ok(())
}

/// `clear-blocked`: restores every muted method.
pub(super) fn clear_blocked() -> Result<(), Error> {
    unblock_all();
    let _ = push_state();
    Ok(())
}

/// `manage-suppress`: opens the suppression-rule manager (lane E).
///
/// A dialog is revealed from a command or a view event — this is one.
pub(super) fn manage_suppress(ctx: &Invocation) -> Result<(), Error> {
    suppress::reveal(ctx)
}

/// `suppress-sql`: turns the row's own statement into a suppression rule.
///
/// The placeholder form wins when the row has one: that is the text the
/// console prints on a `Preparing:` line, so a rule made here and a rule
/// pasted from the console are the same rule and match the same rows. The
/// restored form is the fallback for rows that never had placeholders.
pub(super) fn suppress_sql(message: &Value) -> Result<(), Error> {
    let Some(line) = message_line(message) else {
        return Ok(());
    };
    let Some(entry) = snapshot()
        .entries
        .into_iter()
        .find(|entry| entry.line_no == line && entry.has_sql())
    else {
        return Ok(());
    };
    let source = if entry.raw_sql.trim().is_empty() {
        entry.sql
    } else {
        entry.raw_sql
    };
    let text = match suppress::add_rule(&source) {
        suppress::AddOutcome::Added => t("view.logs.suppress.added"),
        suppress::AddOutcome::LimitReached => {
            t("view.suppress.status.limit").replace("{n}", &suppress::MAX_RULES.to_string())
        }
        // The row is already hidden (the action is only reachable from a
        // visible row) or the statement was blank: nothing to say.
        suppress::AddOutcome::Duplicate | suppress::AddOutcome::Blank => {
            let _ = push_state();
            return Ok(());
        }
    };
    // Appended, never cleared: this line lands under whatever the capture
    // diagnostics wrote, and losing those would hide the reason a stream is
    // empty.
    let _ = host::output_append(common::CHANNEL, &format!("-- suppress: {text}\n"));
    let _ = push_state();
    Ok(())
}

/// `capture-start`: forwards to the capture command, which writes its own
/// Output lines (connected / already connected / the failure reason).
pub(super) fn capture_start(ctx: &Invocation, message: &serde_json::Value) -> Result<(), Error> {
    // Lane W17: the empty state's 「启用增强捕获」 entry asks for the agent channel
    // by name instead of re-posting a bare `capture-start`; the toolbar and the
    // palette keep following the stored switch.
    if message.get("channel").and_then(|value| value.as_str()) == Some("agent") {
        let _ = crate::commands::capture_start::request_enhanced(ctx);
    } else {
        let _ = crate::commands::capture_start::run(ctx, None);
    }
    let _ = push_state();
    Ok(())
}

/// `open-permissions`: the panel's 「去授权」 entry (lane W17).
pub(super) fn open_permissions() -> Result<(), Error> {
    let _ = host::open_permissions();
    Ok(())
}

/// `capture-stop`: forwards to the capture command.
pub(super) fn capture_stop(ctx: &Invocation) -> Result<(), Error> {
    let _ = crate::commands::capture_stop::run(ctx, None);
    let _ = push_state();
    Ok(())
}

/// `capture-poll`: drain what the agent has already sent.
///
/// The host emits `websocket-ready` per arriving frame, but that wake only fires
/// on the transition into a non-empty queue; a wake lost while the plugin was
/// idle leaves frames staged with nothing to wake us again. The page ticks this
/// while capture is on, so the queue always drains.
///
/// Lane disconnect-rewait: this is the tick that usually **notices** the agent
/// went away (the drain answers `closed` or fails), so it is also the one that
/// puts the panel back on the waiting ladder — `poll_and_rewait` records the
/// wait, and the `push_state` below is what makes the bar say
/// 「等待目标应用启动」 instead of 「增强：未开启」.
pub(super) fn capture_poll() -> Result<(), Error> {
    match crate::capture::bridge::poll_and_rewait(super::now_ms()) {
        Ok(report) => {
            // Read the session's stored health, not this batch's: the heartbeat
            // may have been drained by `capture-start`'s own poll, and the tick
            // would then keep counting silence forever.
            match crate::capture::bridge::agent_health() {
                Some(health) => {
                    HAD_HEARTBEAT.with(|latch| latch.set(true));
                    SILENT_TICKS.with(|count| count.set(0));
                    if PRINTED_HEALTH.with(|last| last.borrow().clone()) != Some(health.clone()) {
                        PRINTED_HEALTH.with(|last| last.replace(Some(health.clone())));
                        // One line per change of the counters: the panel's status
                        // row is too narrow for them, and "connected with zero
                        // rows" has to be attributable without a command.
                        let _ = common::emit(&format!("-- agent: {}\n", health.summary()));
                    }
                }
                None => {
                    if !MISSING_REPORTED.with(|flag| flag.get()) {
                        let ticks = SILENT_TICKS.with(|count| {
                            let next = count.get() + 1;
                            count.set(next);
                            next
                        });
                        if ticks >= SILENT_TICKS_BEFORE_REPORT {
                            MISSING_REPORTED.with(|flag| flag.set(true));
                            let _ = common::emit(
                                "-- agent: connected but no heartbeat frame arrived \
                                 (the socket is not speaking the capture protocol)\n",
                            );
                        }
                    }
                }
            }
            // A closed report is a state change on its own — `agent_connected`
            // turned false and the wait came back — so it has to repaint even
            // when the last drain of that socket carried no frame. Without this
            // the bar kept claiming 「已收事件 N」 until the *next* tick's failed
            // drain pushed, i.e. up to 500 ms of the panel saying something
            // untrue.
            // 首次真的收到 SQL 行 → 一次性引导（R-C / G1）。提示过就不再提。
            if report.entries > 0 {
                crate::onboarding::note_first_capture();
            }
            if report.fetched > 0 || report.closed {
                let _ = push_state();
            }
        }
        // A tick every 500 ms must not turn "nothing open" into an error; a closed
        // session starts over, so the next capture reports again.
        Err(crate::capture::bridge::BridgeError::NotConnected) => {
            PRINTED_HEALTH.with(|last| last.replace(None));
            HAD_HEARTBEAT.with(|latch| latch.set(false));
            MISSING_REPORTED.with(|flag| flag.set(false));
            SILENT_TICKS.with(|count| count.set(0));
            DRAIN_ERROR_REPORTED.with(|flag| flag.set(false));
        }
        Err(error) => {
            // A drain that keeps failing is exactly the state where the panel
            // says "connected" and shows nothing. Say it once, in the channel the
            // user is already reading, not only in the IDE log.
            if !DRAIN_ERROR_REPORTED.with(|flag| flag.get()) {
                DRAIN_ERROR_REPORTED.with(|flag| flag.set(true));
                let _ = common::emit(&format!(
                    "-- capture: drain failed [{}] {}\n",
                    error.message_key(),
                    error.detail()
                ));
            }
            host::log(
                openidea_plugin::LogLevel::Warn,
                &format!("capture: {} {}", error.message_key(), error.detail()),
            );
            // Tell the page the socket is gone: its tick stops on the next
            // state push, instead of retrying a dead connection twice a second.
            let _ = push_state();
        }
    }
    Ok(())
}

/// `follow`: the page reports a flip when the user scrolls away from the bottom.
pub(super) fn follow(message: &Value) -> Result<(), Error> {
    let follow = message
        .get("follow")
        .and_then(Value::as_bool)
        .unwrap_or(true);
    store().follow = follow;
    let _ = push_state();
    Ok(())
}

/// `scroll-end`: "scroll to bottom" restores the follow.
pub(super) fn scroll_end() -> Result<(), Error> {
    store().follow = true;
    let _ = push_state();
    host::refresh_view(VIEW_ID);
    Ok(())
}

/// `sort`: the page's sort popup posts one of the seven tokens; an unknown or
/// legacy token is ignored rather than guessed.
pub(super) fn sort(message: &Value) -> Result<(), Error> {
    if let Some(mode) = message
        .get("sort")
        .and_then(Value::as_str)
        .and_then(SortMode::parse)
    {
        store().sort = mode;
        let _ = push_state();
    }
    Ok(())
}

/// `toggle-group`: the ⨉N / ×N badges toggle their group.
pub(super) fn toggle_group_op(message: &Value) -> Result<(), Error> {
    if let Some(line) = message_line(message) {
        let kind = message
            .get("kind")
            .and_then(Value::as_str)
            .unwrap_or("group");
        toggle_group(line, kind);
        let _ = push_state();
    }
    Ok(())
}

/// `n-plus-one-summary` (B-15): the `⨉N` badge opens a summary strip above the
/// list.
///
/// The badge used to be a plain capsule: it said "N+1" and nothing else, so a
/// reader could not tell whether the suspicion was five statements or five
/// hundred, over 3 ms or 3 s, on one thread or eight. The message names the
/// template key (`key`) to open, or clears the strip with `clear: true`. This
/// only records which group is described — the rows are never filtered by it,
/// and `build_state` does the counting from the rows it is already sending.
pub(super) fn n_plus_one_summary(message: &Value) -> Result<(), Error> {
    let clear = message
        .get("clear")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let key = message.get("key").and_then(Value::as_str).unwrap_or("");
    {
        let mut state = store();
        state.n1_focus = if clear || key.is_empty() {
            None
        } else {
            Some(key.to_string())
        };
    }
    let _ = push_state();
    Ok(())
}

/// `settings`: opens the plugin's own "SQL Log" settings page (API 1.19
/// `host::open_settings`), so the gear reaches the real controls with live
/// values instead of a read-only copy of them inside the panel.
///
/// The gear is a generic entry to the whole page, so it stays on `sql-log`
/// rather than API 1.26's `<page>#<key>` deep link: no single row is being
/// called out here (unlike `capture_start::request_enhanced`, which explains
/// that `log.enhancedCapture` is off and highlights that row).
///
/// The host only honours the call inside a window's command or event and only
/// for a page the plugin declares; if it refuses, the Output channel keeps the
/// path there as a fallback, so the button never becomes a silent no-op.
pub(super) fn settings() -> Result<(), Error> {
    match host::open_settings(Some("sql-log")) {
        Ok(()) => Ok(()),
        Err(_) => common::emit(&format!(
            "-- {}\n{}\n",
            t("view.logs.settings.title"),
            t("view.logs.settings.path_hint")
        )),
    }
}

/// `help`: a one-screen shortcut/interaction cheat sheet in the Output channel.
pub(super) fn help() -> Result<(), Error> {
    common::emit(&help_text())
}

/// `community`: this build ships no QR asset and the platform has no dialog API
/// for one, so the entry points at the project's community page the way the
/// settings entry points at the settings page, instead of doing nothing.
pub(super) fn community() -> Result<(), Error> {
    host::notify(
        NotificationLevel::Info,
        &t("view.logs.community.title"),
        &t("view.logs.community.guide"),
    );
    common::emit(&format!(
        "-- {}\n{}\n",
        t("view.logs.community.title"),
        t("view.logs.community.guide")
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    use crate::views::log_panel::buffered_len;
    use crate::views::log_panel::set_log_text;
    use crate::views::log_panel::test_support::{
        FULL_SOURCED_LOG, MIXED_LOG, SOURCED_LOG, USER_MAPPER_JAVA, USER_MAPPER_XML,
        first_line_with, handle_panel_message, row_of_line, row_tables, state_of, test_host,
    };
    use crate::views::log_panel::{append_text_meta_in, set_log_text_in};

    /// One `run-output` chunk carrying a MyBatis statement, as the host sends it.
    fn console_chunk(text: &str) -> openidea_plugin::Event {
        openidea_plugin::Event::Other {
            kind: crate::capture::run_output::EVENT_KIND.to_owned(),
            data: json!({
                "runId": "run-1",
                "configId": "spring-boot",
                "stream": "stdout",
                "text": text,
            })
            .to_string(),
        }
    }

    /// 真机报障（2026-12-10）：关闭「增强捕获」后点「捕获」，面板没有数据、
    /// 按钮也不翻。
    ///
    /// 这条守的是后端那一半：`log.enhancedCapture` 关掉后 agent 永不拨号，
    /// 面板唯一的来源是 Run 控制台，所以一次点击必须让推出去的 state 说清
    /// 三件事——
    ///
    /// 1. 意图立起来了（`desired_running`），否则 `console_capture_on()` 是
    ///    false，控制台每一块都被 `run_output::on_event` 数进 `suppressed`；
    /// 2. 通道是 `run_console`（页面靠它判「捕获已开」）；
    /// 3. `run_console.gated` 是 false（页面靠它区分「在喂列表」和「订阅着但
    ///    行被丢弃」，否则「停止」永远落不了地）。
    ///
    /// 最后一段用真实事件走 `on_event`：state 对但行不进，是这次报障的另一种
    /// 样子，只断言 state 会漏掉它。
    #[test]
    fn a_click_with_the_enhanced_switch_off_opens_the_console_channel() {
        let (host, _guard) = test_host();
        let host = host.with_capabilities(&["project.read", "events", "run.output"]);
        host.set_setting(crate::capture::bridge::ENHANCED_SETTING, "false");
        crate::commands::capture_start::reset_auto_start_for_tests();
        crate::capture::run_output::reset_for_tests();
        crate::views::log_panel::clear();
        assert!(
            !crate::capture::bridge::enhanced_enabled(),
            "the premise: the enhanced switch is off"
        );
        assert!(
            crate::capture::run_output::ensure_subscription(),
            "the premise: the console source is live, so it is the only channel left"
        );
        assert!(
            !crate::commands::capture_start::desired_running(),
            "the premise: a fresh process wants nothing"
        );

        // The toolbar button's op, verbatim — `captureBtn` posts this, without a
        // `channel` (the empty state's entry is the one that names the agent).
        handle_panel_message(&host, "{\"op\":\"capture-start\"}").unwrap();

        assert!(
            crate::commands::capture_start::desired_running(),
            "the click did not record the intent, so every console chunk is dropped"
        );
        let state = state_of(&host);
        assert_eq!(
            state["status"]["capture_channel"], "run_console",
            "with the switch off the console is the channel the panel is on: {state}"
        );
        assert_eq!(
            state["status"]["run_console"]["gated"], false,
            "the pushed frame still says the console's rows are dropped: {state}"
        );
        assert_eq!(
            state["status"]["agent_connected"], false,
            "the switch is off, so no agent may be dialled: {state}"
        );
        assert_eq!(
            state["status"]["capture_waiting"],
            Value::Null,
            "and no wait may be painted either: {state}"
        );

        // The half a state assertion cannot show: the source really feeds.
        assert!(crate::capture::run_output::on_event(
            &console_chunk("Preparing: SELECT 1 FROM capture_button\nParameters: 1(Integer)\n"),
            &crate::capture::bridge::WaitKey::here()
        ));
        let entries = snapshot().entries;
        assert_eq!(
            entries.len(),
            1,
            "the console text never reached the panel buffer: {:?}",
            crate::capture::run_output::stats()
        );
        assert_eq!(
            crate::capture::run_output::stats().suppressed,
            0,
            "the chunk was counted as suppressed instead of fed"
        );
    }

    #[test]
    fn filter_message_narrows_the_pushed_rows() {
        let (host, _guard) = test_host();
        set_log_text(MIXED_LOG);
        handle_panel_message(
            &host,
            "{\"op\":\"filter\",\"types\":[\"select\"],\"types_mode\":\"only\",\"keyword\":\"\"}",
        )
        .unwrap();
        assert!(matches!(store().filter.types, TypeFilter::Only(_)));
        let state = state_of(&host);
        assert_eq!(state["filter"]["types_mode"], "only");
        let rows = state["rows"].as_array().unwrap();
        assert!(
            rows.iter().all(|row| row["sql_type"] == "select"),
            "{rows:?}"
        );
    }

    #[test]
    fn toggle_pause_message_flips_state() {
        let (host, _guard) = test_host();
        handle_panel_message(&host, "{\"op\":\"toggle-pause\"}").unwrap();
        assert!(store().paused);
        assert!(host.refreshed_views().contains(&VIEW_ID.to_string()));
        handle_panel_message(&host, "{\"op\":\"toggle-pause\"}").unwrap();
        assert!(!store().paused);
    }

    #[test]
    fn clear_message_empties_the_buffer() {
        let (host, _guard) = test_host();
        set_log_text(MIXED_LOG);
        handle_panel_message(&host, "{\"op\":\"clear\"}").unwrap();
        assert_eq!(buffered_len(), 0);
        let state = state_of(&host);
        assert!(state["rows"].as_array().unwrap().is_empty());
    }

    #[test]
    fn copy_line_message_copies_the_statement() {
        let (host, _guard) = test_host();
        set_log_text(MIXED_LOG);
        let line = snapshot()
            .entries
            .iter()
            .find(|entry| entry.has_sql())
            .unwrap()
            .line_no;
        handle_panel_message(&host, &format!("{{\"op\":\"copy-line\",\"line\":{line}}}")).unwrap();
        assert!(host.clipboard().is_some_and(|text| !text.is_empty()));
    }

    #[test]
    fn copy_all_message_puts_the_visible_sql_on_the_clipboard() {
        let (host, _guard) = test_host();
        set_log_text(MIXED_LOG);
        handle_panel_message(&host, "{\"op\":\"copy-all\"}").unwrap();
        let copied = host.clipboard().expect("the clipboard was written");
        assert!(
            copied.contains("SELECT") || copied.contains("DELETE"),
            "{copied}"
        );
    }

    #[test]
    fn export_message_writes_the_visible_rows_to_output() {
        let (host, _guard) = test_host();
        set_log_text(MIXED_LOG);
        // `export` now hands the page a payload for `openidea.saveFile`;
        // `export-output` is the fallback for hosts without it and is what
        // actually writes the Output channel.
        handle_panel_message(&host, "{\"op\":\"export-output\"}").unwrap();
        let out = &host.output()[common::CHANNEL];
        assert!(out.contains("SELECT") || out.contains("DELETE"), "{out}");
    }

    /// T-SqlLogDbTypeBadge: the export is a record, so the `db` column carries
    /// the row's own badge — the full string, never cut by the display switch
    /// and never the configured dialect.
    #[test]
    fn the_csv_export_states_the_rows_own_database() {
        let (host, _guard) = test_host();
        let key = crate::capture::bridge::WaitKey::here();
        set_log_text_in(
            &key,
            "==>  Preparing: SELECT id FROM orders WHERE id = ?\n==> Parameters: 42(Long)\n",
        );
        append_text_meta_in(
            &key,
            "==>  Preparing: SELECT id FROM invoices WHERE id = ?\n==> Parameters: 7(Long)\n",
            &[(
                0,
                crate::views::log_panel::RowBadge {
                    badge: "Oracle \u{00B7} orcl@h:1521".to_string(),
                    dialect: "Oracle".to_string(),
                },
            )],
        );
        let rows = export_rows();
        assert_eq!(rows.len(), 2, "{rows:?}");
        let csv = export_body("csv", &rows);
        let header = csv.lines().next().expect("a header");
        assert!(header.starts_with("time,duration_ms,type,db,"), "{header}");
        let second = csv.lines().nth(2).expect("the second row");
        assert!(
            second.contains("Oracle \u{00B7} orcl@h:1521"),
            "the db column states the badge: {second}"
        );
        // The first row's event carried no URL: an empty cell, not a guess.
        let first = csv.lines().nth(1).expect("the first row");
        assert!(
            !first.contains("Oracle") && !first.contains("MySQL"),
            "a row without a URL states no database: {first}"
        );
        assert!(
            !csv.contains("jdbc:"),
            "the raw URL never reaches an export: {csv}"
        );
        let _ = host;
    }

    #[test]
    fn open_line_always_opens_the_dialog_even_when_the_tab_shell_is_configured() {
        let (host, _guard) = test_host();
        // The reference's double-click is `SqlPreviewDialog`, independent of
        // the `preview.presentation` setting that belongs to the command.
        host.set_setting("preview.presentation", "\"tab\"");
        set_log_text(MIXED_LOG);
        let line = snapshot()
            .entries
            .iter()
            .find(|entry| entry.has_sql())
            .unwrap()
            .line_no;
        handle_panel_message(&host, &format!("{{\"op\":\"open-line\",\"line\":{line}}}")).unwrap();
        assert_eq!(
            host.revealed_views(),
            [crate::views::workbench::DIALOG_VIEW_ID.to_string()],
            "double-click reveals the dialog, never the tool window"
        );
        assert!(
            !host.revealed_views().contains(&VIEW_ID.to_string()),
            "no tool window comes forward over the editor"
        );
        assert!(
            host.view_messages()
                .iter()
                .any(|(view, _)| view == crate::views::workbench::DIALOG_VIEW_ID),
            "the dialog receives the row"
        );
        // A later panel push (capture refresh, filter, …) must not carry a
        // pending tab selection left by the double-click.
        handle_panel_message(&host, "{\"op\":\"ready\"}").unwrap();
        let state = state_of(&host);
        assert!(
            state["selectTab"].is_null(),
            "the dialog hand-off leaves no tab selection behind: {state}"
        );
    }

    #[test]
    fn open_line_backfills_the_rows_parameters_into_the_dialog() {
        let (host, _guard) = test_host();
        set_log_text(MIXED_LOG);
        let line = snapshot()
            .entries
            .iter()
            .find(|entry| entry.has_sql() && !entry.params.is_empty())
            .unwrap()
            .line_no;
        handle_panel_message(&host, &format!("{{\"op\":\"open-line\",\"line\":{line}}}")).unwrap();
        let posted = host
            .view_messages()
            .iter()
            .find(|(view, _)| view == crate::views::workbench::DIALOG_VIEW_ID)
            .map(|(_, text)| serde_json::from_str::<serde_json::Value>(text).unwrap())
            .expect("the dialog receives its payload");
        let model = &posted["tab"]["model"];
        assert_eq!(model["params"][0].as_str(), Some("1"), "{model}");
        assert_eq!(
            model["parameters"][0]["value"].as_str(),
            Some("1"),
            "{model}"
        );
        assert!(
            model["sql"]
                .as_str()
                .is_some_and(|sql| sql.contains("id = 1")),
            "the executable SQL keeps the restored value: {model}"
        );
        assert!(
            model["sql"].as_str().is_some_and(|sql| sql.contains('\n')),
            "the dialog formats the statement before the first paint: {model}"
        );
        assert_eq!(
            model["tabs"]["raw"].as_str(),
            Some("SELECT id FROM users WHERE id = ?"),
            "the raw form stays the rebind base"
        );
        assert_eq!(model["confidence"].as_str(), Some("exact"));
    }

    #[test]
    fn open_line_hands_the_rows_logger_over_as_the_provenance_cell() {
        // W43: the dialog's meta row shows `类名#方法` for a log row — the
        // reference log list's `basename:line`, minus the line these entries do
        // not carry. The row's `source` stays empty (it never had one), and the
        // path an editor render would carry is not invented here.
        let (host, _guard) = test_host();
        set_log_text(SOURCED_LOG);
        let line = snapshot()
            .entries
            .iter()
            .find(|entry| entry.has_sql())
            .unwrap()
            .line_no;
        handle_panel_message(&host, &format!("{{\"op\":\"open-line\",\"line\":{line}}}")).unwrap();
        let posted = host
            .view_messages()
            .iter()
            .find(|(view, _)| view == crate::views::workbench::DIALOG_VIEW_ID)
            .map(|(_, text)| serde_json::from_str::<serde_json::Value>(text).unwrap())
            .expect("the dialog receives its payload");
        let model = &posted["tab"]["model"];
        assert_eq!(model["origin"].as_str(), Some("log"), "{model}");
        assert_eq!(
            model["location"].as_str(),
            Some("UserMapper#selectById"),
            "{model}"
        );
        assert_eq!(
            model["source"].as_str(),
            Some(""),
            "a log row carries no path: {model}"
        );
    }

    #[test]
    fn open_line_message_opens_the_preview_dialog() {
        // Lane L48: with the default setting the row opens the modal dialog
        // instead of pulling the tool window forward — the statement is posted
        // to `sqlv-preview`, and a closed dialog asks for it again on open.
        let (host, _guard) = test_host();
        set_log_text(MIXED_LOG);
        let line = snapshot()
            .entries
            .iter()
            .find(|entry| entry.has_sql())
            .unwrap()
            .line_no;
        handle_panel_message(&host, &format!("{{\"op\":\"open-line\",\"line\":{line}}}")).unwrap();
        assert_eq!(
            host.revealed_views(),
            [crate::views::workbench::DIALOG_VIEW_ID.to_string()],
            "the dialog is revealed, not the tool window"
        );
        assert!(
            !host.revealed_views().contains(&VIEW_ID.to_string()),
            "no tool window comes forward over the editor"
        );
        let posted = host
            .view_messages()
            .iter()
            .find(|(view, _)| view == crate::views::workbench::DIALOG_VIEW_ID)
            .map(|(_, text)| serde_json::from_str::<serde_json::Value>(text).unwrap())
            .expect("the dialog receives its payload");
        assert_eq!(posted["op"], "preview-tab");
        assert!(
            posted["tab"]["model"]["sql"]
                .as_str()
                .is_some_and(|sql| !sql.is_empty()),
            "the statement reaches the dialog"
        );
    }

    #[test]
    fn open_line_uses_the_rows_url_dialect_not_the_configured_one() {
        // T-SqlLogDbTypeBadge: the list row's badge states the URL-inferred
        // dialect (`[PostgreSQL]`), so the dialog opened by double-click must
        // show and format with that same dialect — not the configured
        // `dialect.default` (default MySQL). Without the row dialect carried
        // into `log_model_with_dialect`, the header says MySQL while the row
        // says PostgreSQL.
        let (host, _guard) = test_host();
        let key = crate::capture::bridge::WaitKey::here();
        set_log_text_in(&key, "");
        append_text_meta_in(
            &key,
            "==>  Preparing: SELECT id, order_no, amount FROM t_order WHERE user_id = ?\n==> Parameters: 42(Long)\n",
            &[(
                0,
                crate::views::log_panel::RowBadge {
                    badge: "PostgreSQL \u{00B7} app@h:5432".to_string(),
                    dialect: "PostgreSQL".to_string(),
                },
            )],
        );
        let line = snapshot()
            .entries
            .iter()
            .find(|entry| entry.has_sql())
            .expect("one statement")
            .line_no;
        assert_eq!(
            crate::views::log_panel::row_dialect(line).as_deref(),
            Some("PostgreSQL"),
            "the row facts are attached to line {line}"
        );
        handle_panel_message(&host, &format!("{{\"op\":\"open-line\",\"line\":{line}}}")).unwrap();
        let posted = host
            .view_messages()
            .iter()
            .find(|(view, _)| view == crate::views::workbench::DIALOG_VIEW_ID)
            .map(|(_, text)| serde_json::from_str::<serde_json::Value>(text).unwrap())
            .expect("the dialog receives its payload");
        let model = &posted["tab"]["model"];
        assert_eq!(model["dialect"].as_str(), Some("PostgreSQL"), "{model}");
        assert_eq!(
            crate::views::log_panel::row_dialect(line).as_deref(),
            Some("PostgreSQL")
        );
    }

    #[test]
    fn a_focus_chip_filters_by_method_and_by_request() {
        let (host, _guard) = test_host();
        set_log_text(SOURCED_LOG);
        let users = first_line_with(&snapshot().entries, "FROM users");

        // Method focus: only the UserMapper statement survives.
        handle_panel_message(
            &host,
            "{\"op\":\"filter\",\"types\":[],\"types_mode\":\"all\",\
             \"focus\":{\"kind\":\"method\",\"value\":\"c.e.m.mapper.UserMapper#selectById\"}}",
        )
        .unwrap();
        let state = state_of(&host);
        assert_eq!(
            state["filter"]["focus"],
            json!({"kind": "method", "value": "c.e.m.mapper.UserMapper#selectById"})
        );
        let rows = state["rows"].as_array().unwrap();
        assert_eq!(rows.len(), 1, "{rows:?}");
        assert_eq!(rows[0]["line"], json!(users));
        assert_eq!(state["counts"]["total"], 1);

        // Request focus: only the row with that correlation id survives.
        handle_panel_message(
            &host,
            "{\"op\":\"filter\",\"types\":[],\"types_mode\":\"all\",\
             \"focus\":{\"kind\":\"request\",\"value\":\"abc123\"}}",
        )
        .unwrap();
        let rows = state_of(&host)["rows"].as_array().cloned().unwrap();
        assert_eq!(rows.len(), 1, "{rows:?}");
        assert_eq!(rows[0]["request_id"], "abc123");

        // A null focus clears the chip and brings every row back.
        handle_panel_message(
            &host,
            "{\"op\":\"filter\",\"types\":[],\"types_mode\":\"all\",\"focus\":null}",
        )
        .unwrap();
        let state = state_of(&host);
        assert_eq!(state["filter"]["focus"], Value::Null);
        assert_eq!(state["rows"].as_array().unwrap().len(), 2);
    }

    #[test]
    fn delete_drops_one_row_and_a_new_log_text_forgets_the_deletions() {
        let (host, _guard) = test_host();
        set_log_text(SOURCED_LOG);
        let users = first_line_with(&snapshot().entries, "FROM users");
        handle_panel_message(
            &host,
            &format!("{{\"op\":\"delete-line\",\"line\":{users}}}"),
        )
        .unwrap();
        let state = state_of(&host);
        let rows = state["rows"].as_array().unwrap();
        assert_eq!(rows.len(), 1);
        assert_ne!(rows[0]["line"], json!(users));

        // The whole text replaced: line numbers refer to the new text.
        set_log_text(SOURCED_LOG);
        handle_panel_message(&host, "{\"op\":\"ready\"}").unwrap();
        assert_eq!(state_of(&host)["rows"].as_array().unwrap().len(), 2);
    }

    #[test]
    fn muting_a_method_hides_every_row_of_it_and_the_counter_clears_it() {
        let (host, _guard) = test_host();
        set_log_text(SOURCED_LOG);
        let users = first_line_with(&snapshot().entries, "FROM users");
        handle_panel_message(
            &host,
            &format!("{{\"op\":\"block-method\",\"line\":{users}}}"),
        )
        .unwrap();
        let state = state_of(&host);
        assert_eq!(state["counts"]["blocked"], 1);
        let rows = state["rows"].as_array().unwrap();
        assert_eq!(rows.len(), 1, "the whole method is hidden: {rows:?}");
        assert_eq!(rows[0]["class_simple"], "OrderMapper");

        handle_panel_message(&host, "{\"op\":\"clear-blocked\"}").unwrap();
        let state = state_of(&host);
        assert_eq!(state["counts"]["blocked"], 0);
        assert_eq!(state["rows"].as_array().unwrap().len(), 2);
    }

    #[test]
    fn jump_java_opens_the_unique_method_at_its_line() {
        let (host, _guard) = test_host();
        crate::indexer::index_source(
            "/project/src/main/java/com/example/myapp/mapper/UserMapper.java",
            USER_MAPPER_JAVA,
        );
        set_log_text(SOURCED_LOG);
        let users = first_line_with(&snapshot().entries, "FROM users");
        handle_panel_message(&host, &format!("{{\"op\":\"jump-java\",\"line\":{users}}}")).unwrap();
        assert_eq!(
            host.opened_locations(),
            vec![(
                "/project/src/main/java/com/example/myapp/mapper/UserMapper.java".to_string(),
                3,
                0
            )],
            "0-based line 3 is selectById"
        );
        // The row offers the jump because the index resolves it uniquely.
        handle_panel_message(&host, "{\"op\":\"ready\"}").unwrap();
        let state = state_of(&host);
        let row = row_of_line(&state, users);
        assert_eq!(row["jump_line"], 4, "1-based for the page");
    }

    #[test]
    fn an_ambiguous_method_is_never_jumped_to() {
        let (host, _guard) = test_host();
        crate::indexer::index_source("/project/a/UserMapper.java", USER_MAPPER_JAVA);
        crate::indexer::index_source("/project/b/UserMapper.java", USER_MAPPER_JAVA);
        set_log_text(SOURCED_LOG);
        let users = first_line_with(&snapshot().entries, "FROM users");
        handle_panel_message(&host, &format!("{{\"op\":\"jump-java\",\"line\":{users}}}")).unwrap();
        assert!(
            host.opened_locations().is_empty(),
            "two candidates: no jump at all"
        );
        handle_panel_message(&host, "{\"op\":\"ready\"}").unwrap();
        let state = state_of(&host);
        let row = row_of_line(&state, users);
        assert_eq!(row["jump_file"], Value::Null);
        assert_eq!(row["jump_line"], Value::Null);
    }

    #[test]
    fn jump_xml_opens_the_unique_mapper_statement() {
        let (host, _guard) = test_host();
        crate::indexer::index_source(
            "/project/src/main/resources/mapper/UserMapper.xml",
            USER_MAPPER_XML,
        );
        set_log_text(SOURCED_LOG);
        let users = first_line_with(&snapshot().entries, "FROM users");
        handle_panel_message(&host, &format!("{{\"op\":\"jump-xml\",\"line\":{users}}}")).unwrap();
        assert_eq!(
            host.opened_locations(),
            vec![(
                "/project/src/main/resources/mapper/UserMapper.xml".to_string(),
                1,
                0
            )],
            "0-based line 1 is the select tag"
        );
        handle_panel_message(&host, "{\"op\":\"ready\"}").unwrap();
        let state = state_of(&host);
        let row = row_of_line(&state, users);
        assert_eq!(row["xml_line"], 2, "1-based for the page");
    }

    #[test]
    fn jump_xml_reports_a_statement_the_index_does_not_hold() {
        let (host, _guard) = test_host();
        // Only the Java side is indexed: the XML item has nothing to open, and
        // since lane P28 it says so instead of returning `Ok(())` in silence.
        crate::indexer::index_source(
            "/project/src/main/java/com/example/mapper/UserMapper.java",
            USER_MAPPER_JAVA,
        );
        set_log_text(SOURCED_LOG);
        let users = first_line_with(&snapshot().entries, "FROM users");
        handle_panel_message(&host, &format!("{{\"op\":\"jump-xml\",\"line\":{users}}}")).unwrap();
        assert!(host.opened_locations().is_empty());
        let out = output_of(&host);
        assert!(
            out.contains("view.logs.history.jump.not_indexed"),
            "the miss is stated: {out:?}"
        );
        assert!(out.contains("UserMapper#selectById"), "{out}");
        handle_panel_message(&host, "{\"op\":\"ready\"}").unwrap();
        assert_eq!(
            row_of_line(&state_of(&host), users)["xml_file"],
            Value::Null
        );
    }

    /// The Output channel text — the only surface a failed jump has.
    fn output_of(host: &openidea_plugin::mock::MockHost) -> String {
        host.output()
            .get(common::CHANNEL)
            .cloned()
            .unwrap_or_default()
    }

    /// A restarted IDE: the host fed nothing to the indexer while both mapper
    /// files are on disk.
    fn unfed_mapper(host: &openidea_plugin::mock::MockHost) {
        host.add_file(
            "/project/src/main/java/com/example/myapp/mapper/UserMapper.java",
            USER_MAPPER_JAVA,
        );
        host.add_file(
            "/project/src/main/resources/mapper/UserMapper.xml",
            USER_MAPPER_XML,
        );
    }

    #[test]
    fn jump_java_reads_an_unfed_method_from_disk() {
        let (host, _guard) = test_host();
        unfed_mapper(&host);
        set_log_text(FULL_SOURCED_LOG);
        assert_eq!(
            crate::indexer::index_stats().java_files,
            0,
            "the premise: nothing is indexed before the click"
        );
        let users = first_line_with(&snapshot().entries, "FROM users");
        handle_panel_message(&host, &format!("{{\"op\":\"jump-java\",\"line\":{users}}}")).unwrap();
        assert_eq!(
            host.opened_locations(),
            vec![(
                "/project/src/main/java/com/example/myapp/mapper/UserMapper.java".to_string(),
                3,
                0
            )],
            "the interface was read from disk and the jump landed on the method"
        );
        assert_eq!(output_of(&host), "", "a jump that lands says nothing");
        assert_eq!(
            crate::indexer::index_stats().java_files,
            1,
            "and it stays indexed, so the next click is a plain lookup"
        );
    }

    /// 增强捕获行只有 agent 的 `mk`（简名 `UserMapper#selectById`）：IDE 重启后
    /// 索引里还没有这个类，点击跳转也要能从磁盘兜底找到它并落到方法行。
    /// 此前 `java_resolves` 只认全限定名，磁盘读了文件仍判「没解析」→ 误报
    /// `no_source`（2026-12-24 真机：`SchedulerDemoTask#pollUser`）。
    #[test]
    fn jump_java_reads_an_unfed_method_from_a_simple_method_key() {
        let (host, _guard) = test_host();
        unfed_mapper(&host);
        let line = append_captured_with_facts(RowFacts {
            method_key: Some("UserMapper#selectById".to_string()),
            aggregated: 1,
            ..RowFacts::default()
        });
        assert_eq!(
            crate::indexer::index_stats().java_files,
            0,
            "the premise: nothing is indexed before the click"
        );
        assert!(row_source(line).is_none(), "增强行没有 logger 来源");
        handle_panel_message(&host, &format!("{{\"op\":\"jump-java\",\"line\":{line}}}")).unwrap();
        assert_eq!(
            host.opened_locations(),
            vec![(
                "/project/src/main/java/com/example/myapp/mapper/UserMapper.java".to_string(),
                3,
                0
            )],
            "the simple-name source was read from disk and the jump landed on the method"
        );
        assert_eq!(output_of(&host), "", "a jump that lands says nothing");
    }

    /// A1b：agent 的 `sf`/`sl`（源码根相对路径 + 1-based 行）是原版
    /// `EntryJumpResolver` 首先用的位置——不依赖 Java 方法索引，重启后索引为空
    /// 也能按路径落到磁盘文件的那一行。
    #[test]
    fn jump_java_follows_the_agent_source_path_without_the_index() {
        let (host, _guard) = test_host();
        unfed_mapper(&host);
        let line = append_captured_with_facts(RowFacts {
            source_path: Some("com/example/myapp/mapper/UserMapper.java:5".to_string()),
            aggregated: 1,
            ..RowFacts::default()
        });
        assert_eq!(
            crate::indexer::index_stats().java_files,
            0,
            "the premise: nothing is indexed before the click"
        );
        assert!(row_source(line).is_none(), "无 logger 来源");
        handle_panel_message(&host, &format!("{{\"op\":\"jump-java\",\"line\":{line}}}")).unwrap();
        assert_eq!(
            host.opened_locations(),
            vec![(
                "/project/src/main/java/com/example/myapp/mapper/UserMapper.java".to_string(),
                4,
                0
            )],
            "sf/sl 直接按路径打开（1-based 5 → 0-based 4），不需要索引"
        );
        assert_eq!(output_of(&host), "", "a jump that lands says nothing");
    }

    #[test]
    fn jump_xml_reads_an_unfed_mapper_from_disk() {
        let (host, _guard) = test_host();
        unfed_mapper(&host);
        set_log_text(FULL_SOURCED_LOG);
        assert_eq!(
            crate::indexer::index_stats().xml_files,
            0,
            "the premise: nothing is indexed before the click"
        );
        let users = first_line_with(&snapshot().entries, "FROM users");
        handle_panel_message(&host, &format!("{{\"op\":\"jump-xml\",\"line\":{users}}}")).unwrap();
        assert_eq!(
            host.opened_locations(),
            vec![(
                "/project/src/main/resources/mapper/UserMapper.xml".to_string(),
                1,
                0
            )],
            "the mapper XML was read from disk and the jump landed on the statement"
        );
        assert_eq!(output_of(&host), "", "a jump that lands says nothing");
        assert_eq!(
            crate::indexer::index_stats().xml_files,
            1,
            "and it stays indexed"
        );
    }

    #[test]
    fn jump_java_reports_a_source_neither_the_index_nor_the_disk_holds() {
        // Nothing indexed and nothing on disk: the retry cannot invent the file,
        // so the click states the miss. Returning `Ok(())` here is what made the
        // item look dead (lane P28).
        let (host, _guard) = test_host();
        set_log_text(FULL_SOURCED_LOG);
        let users = first_line_with(&snapshot().entries, "FROM users");
        handle_panel_message(&host, &format!("{{\"op\":\"jump-java\",\"line\":{users}}}")).unwrap();
        let out = output_of(&host);
        assert!(
            out.contains("view.logs.history.jump.not_indexed"),
            "the miss is stated, not swallowed: {out:?}"
        );
        assert!(
            out.contains("com.example.myapp.mapper.UserMapper#selectById"),
            "and it names what was looked for: {out}"
        );
        assert!(host.opened_locations().is_empty(), "a miss opens nothing");
    }

    #[test]
    fn capture_start_message_forwards_to_the_capture_command() {
        let (host, _guard) = test_host();
        // Already holding the one test lock via `test_host()`; take only the
        // capture-session reset (a second lock on this thread would deadlock).
        crate::capture::bridge::reset_capture_for_tests();
        host.set_project_root(Some("/project"));
        handle_panel_message(&host, "{\"op\":\"capture-start\"}").unwrap();
        let out = &host.output()[common::CHANNEL];
        // The command owns the Output text; the mock host has no agent, so the
        // ws layer names the failure with its own key.
        assert!(out.contains("-- "), "{out}");
        assert!(
            out.contains("capture.start") || out.contains("capture.ws"),
            "{out}"
        );
        // The op refreshes the state so the status line follows the attempt.
        assert!(host.view_messages().iter().any(|(view, _)| view == VIEW_ID));
    }

    /// One beat of the retry ladder — the `timer` event the host delivers for
    /// `capture::retry::TIMER_ID` (lane L1). Drives the same entry the plugin's
    /// event handler uses, so the test covers the wiring, not a private copy.
    fn fire_retry_beat(host: &openidea_plugin::mock::MockHost) {
        let event = host
            .fire_timer(crate::capture::retry::TIMER_ID)
            .expect("a beat is armed while a start waits");
        let openidea_plugin::Event::Timer(id) = event else {
            panic!("fire_timer returned {event:?}");
        };
        crate::capture::retry::on_timer(&host.invocation(), &id).expect("the beat dials");
    }

    #[test]
    fn capture_retry_ticks_only_while_a_start_is_waiting() {
        // Lane A → lane L1: a refused start waits for the target application and
        // the host retries it on a backoff ladder. The beat must dial only while
        // the wait exists, and `capture-stop` must end both.
        let (host, _guard) = test_host();
        // The tick walks the port window (lane capture-port-range), so it needs
        // the loopback grant: without it the first probe is a *denial*, which
        // ends the wait instead of bumping its attempt count.
        let host = host.with_capabilities(&["project.read", "events", "net:127.0.0.1"]);
        host.set_project_root(Some("/project"));
        handle_panel_message(&host, "{\"op\":\"ready\"}").unwrap();
        let pushed = host.view_messages().len();
        // No wait, so no beat is armed — and a stray beat would dial nothing and
        // push nothing (`capture::retry::on_timer` on an empty wait).
        assert!(
            host.timers().is_empty(),
            "a beat was armed with nothing waiting: {:?}",
            host.timers()
        );
        crate::capture::retry::on_timer(&host.invocation(), crate::capture::retry::TIMER_ID)
            .unwrap();
        assert_eq!(
            host.view_messages().len(),
            pushed,
            "a beat with nothing pending is a no-op"
        );

        // Seed the wait directly: `capture-start` now probes the loopback port
        // first, and the mock host refuses that probe without the `net:` grant,
        // which would take the denied branch instead of the waiting one. The
        // tick under test only cares that a wait exists — one port, no window
        // walked (lane capture-port-range widened the signature, not the state).
        crate::capture::bridge::mark_waiting(
            &crate::capture::bridge::WaitKey::of_ctx(&host.invocation()),
            17890,
            17890,
            Vec::new(),
            false,
            false,
            &crate::capture::bridge::BridgeError::NotConnected,
        );
        crate::views::log_panel::push_state().unwrap();
        let state = state_of(&host);
        let waiting = &state["status"]["capture_waiting"];
        assert!(waiting.is_object(), "the refused start waits: {state}");
        assert_eq!(waiting["attempts"], 1, "{waiting}");
        assert!(waiting["port"].as_u64().is_some(), "{waiting}");
        // Lane capture-port-range: the bar needs both ends of the window to say
        // "ports X–Y are all taken", and `exhausted` to know it should.
        assert_eq!(waiting["first"], 17890, "{waiting}");
        assert_eq!(waiting["last"], 17899, "{waiting}");
        assert_eq!(
            waiting["exhausted"], false,
            "no round walked the window yet"
        );
        assert!(
            waiting["lastError"]
                .as_str()
                .is_some_and(|text| !text.is_empty()),
            "the refusal reason is kept: {waiting}"
        );

        fire_retry_beat(&host);
        let state = state_of(&host);
        assert_eq!(
            state["status"]["capture_waiting"]["attempts"], 2,
            "the beat dialled once more"
        );
        assert_eq!(
            state["status"]["capture_waiting"]["exhausted"], true,
            "the tick walked the whole window and nothing answered: {state}"
        );
        // Real machine 2026-12-05 17:5x: ten free ports (netstat: nothing on
        // 17891–17900) were reported as "端口 17891–17900 全被占用". A window
        // that refused every connection is "nothing listening yet", not a taken
        // window; only `allTaken` may select the "taken" sentence.
        assert_eq!(
            state["status"]["capture_waiting"]["allTaken"], false,
            "a window where nothing answered is not a taken window: {state}"
        );
        // The other reading, pinned: something else answering on a port of the
        // window is the only case that may claim the range is taken.
        let _ = crate::capture::bridge::mark_waiting(
            &crate::capture::bridge::WaitKey::of_ctx(&host.invocation()),
            17890,
            17890,
            Vec::new(),
            true,
            true,
            &crate::capture::bridge::BridgeError::NotConnected,
        );
        crate::views::log_panel::push_state().unwrap();
        let state = state_of(&host);
        assert_eq!(
            state["status"]["capture_waiting"]["allTaken"], true,
            "a port answered by something else makes the window taken: {state}"
        );

        // H7: a silent WS on one port among free ports must reach the page as
        // the identity verdict, not as the "whole window is occupied" sentence.
        // The status bar only sees this state; it cannot re-derive identity.
        let _ = crate::capture::bridge::mark_waiting(
            &crate::capture::bridge::WaitKey::of_ctx(&host.invocation()),
            17890,
            17890,
            vec![17890, 17891],
            true,
            false,
            &crate::capture::bridge::BridgeError::NotOurAgent { port: 17891 },
        );
        crate::views::log_panel::push_state().unwrap();
        let state = state_of(&host);
        let waiting = &state["status"]["capture_waiting"];
        assert_eq!(
            waiting["statusKey"],
            crate::capture::bridge::KEY_STATUS_NOT_OUR_AGENT,
            "the page must receive the verdict key: {waiting}"
        );
        assert_eq!(waiting["reasonPort"], 17891, "{waiting}");
        assert_ne!(
            waiting["statusKey"],
            crate::capture::bridge::KEY_STATUS_RANGE_BUSY,
            "one listener is not a taken window: {waiting}"
        );
        assert_ne!(
            waiting["statusKey"],
            crate::capture::bridge::KEY_STATUS_WINDOW_IDLE,
            "a listener answered, so the window is not idle: {waiting}"
        );

        handle_panel_message(&host, "{\"op\":\"capture-stop\"}").unwrap();
        let state = state_of(&host);
        assert_eq!(
            state["status"]["capture_waiting"],
            Value::Null,
            "capture-stop ends the wait so the ladder stops"
        );
        // Lane L1: and the pending beat goes with it. A stop that left the timer
        // behind dialled once more after the click that cancelled it.
        assert!(
            host.timers().is_empty(),
            "capture-stop left a retry beat armed: {:?}",
            host.timers()
        );
    }

    /// Lane capture-port-range: the status carries the port the session is on and
    /// the window's first port — the pair the bar compares to say "port moved".
    ///
    /// A session opened directly claims no deferral (the scan's own deferred case
    /// is pinned in `capture::bridge`); what this pins is that both numbers reach
    /// the page at all, which is the half a cargo test can see.
    #[test]
    fn the_status_carries_the_session_port_and_where_the_window_started() {
        let (host, _guard) = test_host();
        let host = host.with_capabilities(&["project.read", "net:127.0.0.1"]);
        host.set_project_root(Some("/project"));
        let project = host.invocation().project().expect("the mock project");
        crate::capture::bridge::connect(
            &project,
            &format!("wss://127.0.0.1:17891{}", crate::capture::bridge::WS_PATH),
        )
        .expect("connect");
        crate::views::log_panel::push_state().unwrap();

        let state = state_of(&host);
        assert_eq!(state["status"]["agent_connected"], true, "{state}");
        assert_eq!(state["status"]["capture_port"], 17891, "{state}");
        assert_eq!(
            state["status"]["capture_port_first"], 17891,
            "a direct dial is its own window: {state}"
        );
        let _ = crate::capture::bridge::disconnect(&crate::capture::bridge::WaitKey::NONE);
    }

    /// The page ticks a drain every 500 ms while capture is on. With nothing
    /// open that tick must be silent: it is a heartbeat, not a user action.
    #[test]
    fn a_drain_tick_with_nothing_open_is_a_silent_no_op() {
        let (host, _guard) = test_host();
        host.set_project_root(Some("/project"));
        handle_panel_message(&host, "{\"op\":\"ready\"}").unwrap();
        let pushed = host.view_messages().len();
        handle_panel_message(&host, "{\"op\":\"capture-poll\"}").unwrap();
        assert_eq!(host.view_messages().len(), pushed, "nothing to push");
        assert_eq!(host.output().get(common::CHANNEL), None, "no Output noise");
    }

    /// Lane disconnect-rewait, the wiring half: the panel's own 500 ms tick is
    /// what usually notices the agent went away, and the frame it pushes has to
    /// carry the wait — otherwise the bar falls back to 「增强：未开启」 and the
    /// host-side state is right while the panel says the opposite.
    #[test]
    fn the_drain_tick_puts_a_dead_session_back_on_the_waiting_ladder() {
        let (host, _guard) = test_host();
        let host = host.with_capabilities(&["project.read", "events", "net:127.0.0.1"]);
        host.set_project_root(Some("/project"));
        crate::capture::retry::reset_for_tests();
        crate::commands::capture_start::note_user_start();
        let project = host.invocation().project().expect("the mock project");
        let socket = crate::capture::bridge::connect(
            &project,
            &format!("wss://127.0.0.1:17890{}", crate::capture::bridge::WS_PATH),
        )
        .expect("connect");
        host.close_websocket(socket).expect("the agent is killed");

        handle_panel_message(&host, "{\"op\":\"capture-poll\"}").unwrap();

        let state = state_of(&host);
        assert_eq!(
            state["status"]["agent_connected"], false,
            "the socket is gone: {state}"
        );
        let waiting = &state["status"]["capture_waiting"];
        assert!(
            waiting.is_object(),
            "the tick did not put the panel back on the ladder: {state}"
        );
        assert_eq!(
            waiting["lastKey"],
            crate::capture::bridge::KEY_DISCONNECTED,
            "the state has to name the death as the cause: {waiting}"
        );
        assert_eq!(waiting["attempts"], 1, "{waiting}");
        assert_eq!(waiting["port"], 17890, "{waiting}");
        // The tier the bar renders (`retryMs`) is the one the death armed.
        assert_eq!(
            waiting["retryMs"],
            crate::capture::retry::next_delay_ms(),
            "{waiting}"
        );
    }

    #[test]
    fn capture_stop_message_forwards_to_the_capture_command() {
        let (host, _guard) = test_host();
        // Already holding the one test lock via `test_host()`; take only the
        // capture-session reset (a second lock on this thread would deadlock).
        crate::capture::bridge::reset_capture_for_tests();
        handle_panel_message(&host, "{\"op\":\"capture-stop\"}").unwrap();
        let out = &host.output()[common::CHANNEL];
        assert!(out.contains("-- capture-stop:"), "{out}");
        assert!(
            out.contains(crate::commands::capture_stop::KEY_STOP_NOT_CONNECTED),
            "{out}"
        );
        assert!(host.view_messages().iter().any(|(view, _)| view == VIEW_ID));
    }

    #[test]
    fn follow_message_mirrors_the_page_flag_in_the_state() {
        let (host, _guard) = test_host();
        handle_panel_message(&host, "{\"op\":\"follow\",\"follow\":false}").unwrap();
        assert_eq!(state_of(&host)["status"]["follow"], false);
        handle_panel_message(&host, "{\"op\":\"follow\",\"follow\":true}").unwrap();
        assert_eq!(state_of(&host)["status"]["follow"], true);
    }

    #[test]
    fn scroll_end_restores_follow_and_refreshes_the_view() {
        let (host, _guard) = test_host();
        store().follow = false;
        handle_panel_message(&host, "{\"op\":\"scroll-end\"}").unwrap();
        assert_eq!(state_of(&host)["status"]["follow"], true);
        assert!(host.refreshed_views().contains(&VIEW_ID.to_string()));
    }

    #[test]
    fn sort_message_orders_by_duration_and_back_by_time() {
        let (host, _guard) = test_host();
        let text = "\
1723456789012|300|statement|SELECT * FROM a
1723456789013|1000|statement|SELECT * FROM b
1723456789014|50|statement|SELECT * FROM c
";
        set_log_text(text);
        // The default is capture order (`TIME_ASC`, the reference's default).
        handle_panel_message(&host, "{\"op\":\"ready\"}").unwrap();
        assert_eq!(state_of(&host)["sort"], "time_asc");

        handle_panel_message(&host, "{\"op\":\"sort\",\"sort\":\"duration_desc\"}").unwrap();
        let state = state_of(&host);
        assert_eq!(state["sort"], "duration_desc");
        assert_eq!(row_tables(&state), ["b", "a", "c"], "longest first");

        handle_panel_message(&host, "{\"op\":\"sort\",\"sort\":\"duration_asc\"}").unwrap();
        let state = state_of(&host);
        assert_eq!(state["sort"], "duration_asc");
        assert_eq!(row_tables(&state), ["c", "a", "b"], "shortest first");

        handle_panel_message(&host, "{\"op\":\"sort\",\"sort\":\"time_desc\"}").unwrap();
        let state = state_of(&host);
        assert_eq!(state["sort"], "time_desc");
        assert_eq!(row_tables(&state), ["c", "b", "a"], "newest first");

        handle_panel_message(&host, "{\"op\":\"sort\",\"sort\":\"time_asc\"}").unwrap();
        let state = state_of(&host);
        assert_eq!(state["sort"], "time_asc");
        assert_eq!(row_tables(&state), ["a", "b", "c"], "capture order");
    }

    #[test]
    fn legacy_sort_tokens_still_parse() {
        // The old two-way toggle posted `time` / `duration`; `duration` sorted
        // longest first, so it maps onto `duration_desc`.
        let (host, _guard) = test_host();
        set_log_text(
            "1723456789012|300|statement|SELECT * FROM a\n1723456789013|1000|statement|SELECT * FROM b\n",
        );
        handle_panel_message(&host, "{\"op\":\"sort\",\"sort\":\"duration\"}").unwrap();
        let state = state_of(&host);
        assert_eq!(state["sort"], "duration_desc");
        assert_eq!(row_tables(&state), ["b", "a"]);

        handle_panel_message(&host, "{\"op\":\"sort\",\"sort\":\"time\"}").unwrap();
        assert_eq!(state_of(&host)["sort"], "time_asc");
    }

    #[test]
    fn sort_duration_puts_rows_without_a_duration_last() {
        let (host, _guard) = test_host();
        let text = "\
1723456789012|300|statement|SELECT * FROM timed
==>  Preparing: SELECT * FROM untimed WHERE id = ?
==> Parameters: 1(Long)
";
        set_log_text(text);
        for mode in ["duration_desc", "duration_asc"] {
            handle_panel_message(&host, &format!("{{\"op\":\"sort\",\"sort\":\"{mode}\"}}"))
                .unwrap();
            let rows = state_of(&host)["rows"].as_array().cloned().unwrap();
            assert_eq!(rows.len(), 2, "{rows:?}");
            assert!(
                rows[0]["sql"].as_str().unwrap().contains("timed"),
                "{mode} keeps the timed row first: {rows:?}"
            );
            assert_eq!(rows[1]["duration_ms"], Value::Null, "{mode}");
        }
    }

    #[test]
    fn sort_sequence_restores_the_row_number_order() {
        let (host, _guard) = test_host();
        set_log_text(
            "1723456789012|300|statement|SELECT * FROM a\n1723456789013|1000|statement|SELECT * FROM b\n1723456789014|50|statement|SELECT * FROM c\n",
        );
        handle_panel_message(&host, "{\"op\":\"sort\",\"sort\":\"duration_desc\"}").unwrap();
        assert_eq!(row_tables(&state_of(&host)), ["b", "a", "c"]);
        handle_panel_message(&host, "{\"op\":\"sort\",\"sort\":\"sequence\"}").unwrap();
        let state = state_of(&host);
        assert_eq!(state["sort"], "sequence");
        assert_eq!(row_tables(&state), ["a", "b", "c"]);
    }

    #[test]
    fn sort_structure_clusters_rows_of_the_same_shape() {
        // Two calls of the same statement shape (only the literal differs) and
        // one of a different shape: clustering must put the two same-shape rows
        // next to each other, whatever the fingerprint's own order.
        let (host, _guard) = test_host();
        set_log_text(
            "1723456789012|100|statement|SELECT * FROM users WHERE id = 1\n\
             1723456789013|100|statement|SELECT * FROM orders WHERE id = 2\n\
             1723456789014|100|statement|SELECT * FROM users WHERE id = 3\n",
        );
        handle_panel_message(&host, "{\"op\":\"sort\",\"sort\":\"structure\"}").unwrap();
        let state = state_of(&host);
        assert_eq!(state["sort"], "structure");
        let tables = row_tables(&state);
        let users: Vec<usize> = tables
            .iter()
            .enumerate()
            .filter(|(_, table)| table.as_str() == "users")
            .map(|(index, _)| index)
            .collect();
        assert_eq!(users.len(), 2, "{tables:?}");
        assert_eq!(
            users[1] - users[0],
            1,
            "the same shape is adjacent: {tables:?}"
        );
        assert!(
            !tables[users[0]..=users[1]]
                .iter()
                .any(|table| table == "orders")
        );
    }

    #[test]
    fn sort_database_group_orders_by_the_badge_and_sinks_the_unknown() {
        // T-SqlLogDbTypeBadge: the mode keys on the row's own badge, like the
        // reference's `databaseName ?: DATABASE_UNKNOWN_SORT_KEY`. A row whose
        // event carried no URL sorts last, and rows of one database keep
        // capture order inside their group.
        let (host, _guard) = test_host();
        set_log_text(
            "1723456789012|300|statement|SELECT * FROM a\n1723456789013|1000|statement|SELECT * FROM b\n",
        );
        // Two of the three rows state a database: `b` on PostgreSQL, `a` unknown.
        let key = crate::capture::bridge::WaitKey::here();
        append_text_meta_in(
            &key,
            "1723456789014|300|statement|SELECT * FROM c\n",
            &[(
                0,
                crate::views::log_panel::RowBadge {
                    badge: "MySQL · app@h:3306".to_string(),
                    dialect: "MySQL".to_string(),
                },
            )],
        );
        handle_panel_message(&host, "{\"op\":\"sort\",\"sort\":\"database\"}").unwrap();
        let state = state_of(&host);
        assert_eq!(state["sort"], "database");
        let rows = state["rows"].as_array().expect("rows");
        let dbs: Vec<&str> = rows
            .iter()
            .map(|row| row["db"].as_str().unwrap_or(""))
            .collect();
        assert_eq!(
            dbs,
            ["MySQL · app@h:3306", "", ""],
            "the known badge first, the two unknown rows after it: {rows:?}"
        );
        assert_eq!(
            row_tables(&state),
            ["c", "a", "b"],
            "unknown rows keep capture order"
        );
    }

    #[test]
    fn settings_message_opens_the_sql_log_page() {
        let (host, _guard) = test_host();
        handle_panel_message(&host, "{\"op\":\"settings\"}").unwrap();
        // The gear asks the host to open the plugin's own "SQL Log" page
        // (API 1.19 `host::open_settings`); the panel no longer draws a
        // read-only copy of those values, so nothing goes to Output or a
        // notification while the call succeeds.
        assert_eq!(host.opened_settings(), [Some("sql-log".to_owned())]);
        assert!(host.notifications().is_empty(), "no duplicate notification");
        assert!(
            host.output()
                .get(common::CHANNEL)
                .is_none_or(String::is_empty),
            "no Output fallback on success"
        );
    }

    #[test]
    fn help_message_prints_the_cheat_sheet() {
        let (host, _guard) = test_host();
        handle_panel_message(&host, "{\"op\":\"help\"}").unwrap();
        let out = &host.output()[common::CHANNEL];
        assert!(out.contains(&t("view.logs.help.title")), "{out}");
        assert!(out.contains("Ctrl+F"), "{out}");
        assert!(out.contains("Ctrl+Tab"), "{out}");
    }

    #[test]
    fn toggle_group_expands_and_collapses_a_dedupe_group() {
        let (host, _guard) = test_host();
        let text = "\
==>  Preparing: SELECT * FROM user WHERE id = ?
==> Parameters: 1(Long)
==>  Preparing: SELECT * FROM user WHERE id = ?
==> Parameters: 1(Long)
";
        set_log_text(text);
        handle_panel_message(&host, "{\"op\":\"ready\"}").unwrap();
        let state = state_of(&host);
        let rows = state["rows"].as_array().unwrap();
        assert_eq!(rows.len(), 1, "folded while collapsed: {rows:?}");
        assert_eq!(rows[0]["dedupe_count"], 2);
        let key = rows[0]["dedupe_key"].as_str().unwrap().to_string();
        assert!(!key.is_empty());
        let line = rows[0]["line"].as_u64().unwrap();

        handle_panel_message(
            &host,
            &format!("{{\"op\":\"toggle-group\",\"line\":{line},\"kind\":\"dedupe\"}}"),
        )
        .unwrap();
        let state = state_of(&host);
        let rows = state["rows"].as_array().unwrap();
        assert_eq!(rows.len(), 2, "unfolded into its occurrences: {rows:?}");
        assert_eq!(rows[0]["expanded"], true);
        assert_eq!(rows[1]["expanded"], true);
        assert_eq!(rows[0]["dedupe_count"], 2);
        assert_eq!(rows[1]["dedupe_count"], 1);
        assert_eq!(rows[1]["dedupe_key"], json!(key));

        // The same badge collapses it again.
        handle_panel_message(
            &host,
            &format!("{{\"op\":\"toggle-group\",\"line\":{line},\"kind\":\"dedupe\"}}"),
        )
        .unwrap();
        assert_eq!(state_of(&host)["rows"].as_array().unwrap().len(), 1);
    }

    #[test]
    fn toggle_group_expands_an_n_plus_one_group() {
        let (host, _guard) = test_host();
        let mut text = String::new();
        for id in 0..5 {
            text.push_str(&format!(
                "==>  Preparing: SELECT * FROM t WHERE id = ?\n==> Parameters: {id}(Integer)\n"
            ));
        }
        set_log_text(&text);
        handle_panel_message(&host, "{\"op\":\"ready\"}").unwrap();
        let state = state_of(&host);
        let rows = state["rows"].as_array().unwrap();
        assert_eq!(rows.len(), 5);
        assert!(rows.iter().all(|row| row["group_count"] == 5));
        let line = rows[0]["line"].as_u64().unwrap();

        handle_panel_message(
            &host,
            &format!("{{\"op\":\"toggle-group\",\"line\":{line},\"kind\":\"group\"}}"),
        )
        .unwrap();
        let state = state_of(&host);
        let rows = state["rows"].as_array().unwrap();
        assert_eq!(rows.len(), 5, "the group's occurrences: {rows:?}");
        let heads = rows.iter().filter(|row| row["group_count"] == 5).count();
        assert_eq!(heads, 1, "only the head keeps the ×N badge: {rows:?}");
        assert!(rows.iter().all(|row| row["expanded"] == true));
        assert!(rows[1..].iter().all(|row| row["group_count"] == 1));
    }

    #[test]
    fn clear_blocked_empties_the_key_list_in_the_state() {
        let (host, _guard) = test_host();
        set_log_text(SOURCED_LOG);
        let users = first_line_with(&snapshot().entries, "FROM users");
        handle_panel_message(
            &host,
            &format!("{{\"op\":\"block-method\",\"line\":{users}}}"),
        )
        .unwrap();
        let state = state_of(&host);
        let blocked = state["filter"]["blocked"].as_array().unwrap();
        assert_eq!(blocked.len(), 1, "{state}");
        assert_eq!(blocked[0], "c.e.m.mapper.UserMapper#selectById");
        assert_eq!(state["counts"]["blocked"], 1);

        handle_panel_message(&host, "{\"op\":\"clear-blocked\"}").unwrap();
        let state = state_of(&host);
        assert!(state["filter"]["blocked"].as_array().unwrap().is_empty());
        assert_eq!(state["counts"]["blocked"], 0);
    }

    // -----------------------------------------------------------------------
    // N-3 / D-11 (T-对齐原版 W1-2): masking at the panel's exits
    // -----------------------------------------------------------------------
    //
    // `settings::mask_text` existed and only `src/mcp` called it, while the SQL
    // Log page promised that the panel rows and `render-log` would mask too.
    // These pin every exit a row has out of this panel: the pushed row text,
    // the row menu's copy, "copy all", and every export format.

    /// One statement with the three sensitive shapes and one ordinary literal.
    const SENSITIVE_SQL: &str = "SELECT id FROM user WHERE phone = '13812345678' OR id_no = '11010519900307123X' OR email = 'zhang.san@corp.example.com' OR age = 42";

    /// The log that produces [`SENSITIVE_SQL`].
    const SENSITIVE_LOG: &str = "\
==>  Preparing: SELECT id FROM user WHERE phone = ? OR id_no = ? OR email = ? OR age = ?
==> Parameters: 13812345678(String), 11010519900307123X(String), zhang.san@corp.example.com(String), 42(Integer)
";

    const SENSITIVE_ORIGINALS: [&str; 3] = [
        "13812345678",
        "11010519900307123X",
        "zhang.san@corp.example.com",
    ];

    /// The statement with its three sensitive values masked and the ordinary
    /// literal kept.
    const SENSITIVE_MASKED: &str =
        "SELECT id FROM user WHERE phone = '***' OR id_no = '***' OR email = '***' OR age = 42";

    fn assert_no_original(text: &str, context: &str) {
        for original in SENSITIVE_ORIGINALS {
            assert!(
                !text.contains(original),
                "{context} leaks {original}: {text}"
            );
        }
    }

    /// The pushed row: the list's text, the docked preview's source and the
    /// keyword filter's haystack all read this one field. On → masked, off →
    /// the original, on again → masked: the store was never rewritten.
    ///
    /// The default `keyword_wrap` mode folds the statement onto clause lines,
    /// so the assertion is "the originals are there / are gone", not the exact
    /// text; the exact masked line is pinned by [`SENSITIVE_MASKED`] against
    /// the single-line mode.
    #[test]
    fn the_pushed_row_text_follows_the_masking_switch() {
        let (host, _guard) = test_host();
        host.set_setting("logs.displayMode", "\"single\"");
        set_log_text(SENSITIVE_LOG);
        handle_panel_message(&host, "{\"op\":\"ready\"}").unwrap();
        let row = row_of_line(&state_of(&host), 1).clone();
        assert_eq!(
            row["sql"], SENSITIVE_SQL,
            "off (the default) shows the original"
        );

        host.set_setting("log.displayMask", "true");
        handle_panel_message(&host, "{\"op\":\"ready\"}").unwrap();
        let row = row_of_line(&state_of(&host), 1).clone();
        assert_eq!(row["sql"], SENSITIVE_MASKED, "on masks the three shapes");
        assert_eq!(row["sqlTail"], "", "a short statement has no folded tail");
        // The row's identity is untouched: it is still the same statement at
        // the same line, with the same type and logger.
        assert_eq!(row["line"], json!(1));
        assert_eq!(row["sql_type"], "select");
        let whole = state_of(&host).to_string();
        assert_no_original(&whole, "the whole state frame");

        host.set_setting("log.displayMask", "false");
        handle_panel_message(&host, "{\"op\":\"ready\"}").unwrap();
        assert_eq!(
            row_of_line(&state_of(&host), 1)["sql"],
            SENSITIVE_SQL,
            "off again: the original was never rewritten in the store"
        );
    }

    /// The display modes derive their text from the masked statement too, so
    /// switching the mode cannot bring the original back through the formatter.
    #[test]
    fn every_display_mode_derives_its_text_from_the_masked_statement() {
        let (host, _guard) = test_host();
        set_log_text(SENSITIVE_LOG);
        host.set_setting("log.displayMask", "true");
        for mode in ["single", "keyword_wrap", "formatted"] {
            host.set_setting("logs.displayMode", &format!("\"{mode}\""));
            handle_panel_message(&host, "{\"op\":\"ready\"}").unwrap();
            let row = row_of_line(&state_of(&host), 1).clone();
            assert_no_original(&row.to_string(), &format!("{mode} row"));
            assert!(
                row["sql"].as_str().unwrap().contains("phone = '***'"),
                "{mode} keeps the masked literal: {row}"
            );
            assert!(
                row["sql"].as_str().unwrap().contains("age = 42"),
                "{mode} keeps the ordinary literal: {row}"
            );
        }
    }

    /// An error row's original line and the parameters the search runs over are
    /// masked in the frame as well — both are row text the page prints or
    /// searches.
    #[test]
    fn an_error_rows_original_line_is_masked_in_the_frame() {
        let (host, _guard) = test_host();
        set_log_text(
            "java.sql.SQLException: duplicate entry 'zhang.san@corp.example.com' for key 'uq_user_email'\n",
        );
        handle_panel_message(&host, "{\"op\":\"ready\"}").unwrap();
        assert!(
            row_of_line(&state_of(&host), 1)["error_text"]
                .as_str()
                .unwrap()
                .contains("zhang.san@corp.example.com"),
            "off shows the original line"
        );
        host.set_setting("log.displayMask", "true");
        handle_panel_message(&host, "{\"op\":\"ready\"}").unwrap();
        let error_text = row_of_line(&state_of(&host), 1)["error_text"]
            .as_str()
            .unwrap()
            .to_string();
        assert!(
            error_text.contains("duplicate entry '***'"),
            "the e-mail in the error is masked: {error_text}"
        );
        assert_no_original(&error_text, "the error row");
    }

    /// The row menu's "copy SQL" and "copy all": the row on screen is masked, so
    /// a copy that restored the original would be the one unmasked exit left.
    #[test]
    fn copy_line_and_copy_all_follow_the_masking_switch() {
        let (host, _guard) = test_host();
        set_log_text(SENSITIVE_LOG);
        let line = snapshot().entries[0].line_no;

        handle_panel_message(&host, &format!("{{\"op\":\"copy-line\",\"line\":{line}}}")).unwrap();
        assert_eq!(host.clipboard().as_deref(), Some(SENSITIVE_SQL));

        host.set_setting("mcp.mask", "true");
        handle_panel_message(&host, &format!("{{\"op\":\"copy-line\",\"line\":{line}}}")).unwrap();
        assert_eq!(host.clipboard().as_deref(), Some(SENSITIVE_MASKED));

        handle_panel_message(&host, "{\"op\":\"copy-all\"}").unwrap();
        let copied = host.clipboard().expect("copy all wrote the clipboard");
        assert_no_original(&copied, "copy-all");
        assert!(copied.contains("phone = '***'"), "{copied}");

        host.set_setting("mcp.mask", "false");
        handle_panel_message(&host, "{\"op\":\"copy-all\"}").unwrap();
        assert!(
            host.clipboard()
                .is_some_and(|text| text.contains(SENSITIVE_SQL)),
            "off again shows the original: {:?}",
            host.clipboard()
        );
    }

    /// Every export format — the four this panel had and the two E-17 added —
    /// reads the one masked row set, so no format can be the one that leaks.
    #[test]
    fn every_export_format_follows_the_masking_switch() {
        let (host, _guard) = test_host();
        set_log_text(SENSITIVE_LOG);
        host.set_setting("log.displayMask", "true");
        let rows = export_rows();
        assert_eq!(rows.len(), 1, "{rows:?}");
        for format in ["sql", "csv", "md", "json", "tsv", "txt"] {
            let body = export_body(format, &rows);
            assert_no_original(&body, &format!("the {format} export"));
            assert!(
                body.contains("age = 42") || body.contains("age = 42;"),
                "the {format} export keeps the ordinary literal: {body}"
            );
            assert!(
                body.contains("***"),
                "the {format} export carries the mask: {body}"
            );
        }
        // And through the op the page posts, not only the formatter: the payload
        // the page hands to the save dialog is built from the masked rows.
        for format in ["sql", "csv", "md", "json", "tsv", "txt"] {
            handle_panel_message(
                &host,
                &format!("{{\"op\":\"export\",\"format\":\"{format}\"}}"),
            )
            .unwrap();
            let file = &state_of(&host)["exportFile"];
            assert_eq!(file["format"], format, "{file}");
            assert_no_original(file["text"].as_str().expect("the file text"), format);
        }
        // `export-output`, the fallback for a host without `saveFile`.
        handle_panel_message(&host, "{\"op\":\"export-output\"}").unwrap();
        let out = &host.output()[common::CHANNEL];
        assert_no_original(out, "export-output");
        assert!(out.contains("phone = '***'"), "{out}");

        // Off: every format carries the original again.
        host.set_setting("log.displayMask", "false");
        let rows = export_rows();
        for format in ["sql", "csv", "md", "json", "tsv", "txt"] {
            let body = export_body(format, &rows);
            assert!(
                body.contains(SENSITIVE_SQL) || body.contains("13812345678"),
                "off: the {format} export shows the original: {body}"
            );
        }
    }

    // -----------------------------------------------------------------------
    // E-17 (T-对齐原版 W3-9): TSV and TXT exports
    // -----------------------------------------------------------------------

    /// One row as the list shows it, with the columns an export needs.
    fn export_fixture_rows() -> Vec<PanelRow> {
        let (_host, _guard) = test_host();
        set_log_text(SOURCED_LOG);
        export_rows()
    }

    #[test]
    fn the_tsv_export_shares_the_csv_columns_tab_separated() {
        let rows = export_fixture_rows();
        let tsv = export_body("tsv", &rows);
        let csv = export_body("csv", &rows);
        let header = tsv.lines().next().expect("a header");
        assert_eq!(
            header, "time\tduration_ms\ttype\tdb\trows_affected\tclass\tmethod\tthread\tsql",
            "the same columns as the CSV, in the same order"
        );
        assert_eq!(tsv.lines().count(), csv.lines().count(), "{tsv}");
        // Every data line has exactly the header's number of fields: TSV has no
        // quoting, so a stray tab would silently shift a column.
        for (index, line) in tsv.lines().enumerate().skip(1) {
            assert_eq!(
                line.split('\t').count() - 1,
                header.split('\t').count() - 1,
                "line {index}: {line}"
            );
        }
        assert!(
            tsv.contains("UserMapper\tselectById\tnio-8080-exec-1\t"),
            "class, method and thread are their own columns: {tsv}"
        );
        assert!(tsv.contains("SELECT id FROM users WHERE id = 1"), "{tsv}");
    }

    #[test]
    fn a_tab_or_line_break_inside_a_field_cannot_shift_a_tsv_column() {
        // TSV has no escape mechanism, so a tab or a newline inside a value
        // becomes a space rather than a new column or row.
        let mut rows = export_fixture_rows();
        rows[0].sql = "SELECT\t'a',\n'b' FROM t".to_string();
        let tsv = export_body("tsv", &rows);
        let first = tsv.lines().nth(1).expect("the first row");
        // Eight separators = nine fields: the value's tab and newline became
        // spaces inside the last column instead of splitting it.
        assert_eq!(first.split('\t').count(), 9, "{first}");
        assert!(first.ends_with("SELECT 'a', 'b' FROM t"), "{first}");
        assert_eq!(
            tsv.lines().count(),
            1 + rows.len(),
            "no value started a new row: {tsv}"
        );
    }

    #[test]
    fn the_txt_export_is_one_readable_block_per_statement() {
        let rows = export_fixture_rows();
        let txt = export_body("txt", &rows);
        let first = txt
            .split("\n\n")
            .find(|block| block.contains("FROM users"))
            .expect("the users statement");
        assert!(
            first.starts_with("-- === SQL #1 ===\n-- time: "),
            "a separator and a time line open each block: {first}"
        );
        assert!(
            first.contains(" | source: c.e.m.mapper.UserMapper#selectById"),
            "the logger is stated: {first}"
        );
        assert!(
            first.ends_with("SELECT id FROM users WHERE id = 1"),
            "the statement is the block's own line: {first}"
        );
        assert!(
            txt.ends_with("\n\n"),
            "blocks are separated by a blank line: {txt:?}"
        );
        assert_eq!(txt.matches("-- === SQL #").count(), rows.len(), "{txt}");
    }

    #[test]
    fn the_txt_export_states_a_measured_duration_and_skips_an_absent_one() {
        let (_host, _guard) = test_host();
        set_log_text(
            "==>  Preparing: SELECT 1 FROM a\n==> Parameters: \nelapsed 5 ms\n==>  Preparing: SELECT 2 FROM b\n==> Parameters: \n",
        );
        let rows = export_rows();
        let txt = export_body("txt", &rows);
        // These lines state no timestamp, so the time line reads `-` (the
        // list's own word for an unknown time) and the duration is the segment
        // after it.
        assert!(
            txt.contains("-- time: - | 5 ms\n"),
            "a measured duration is on the time line: {txt}"
        );
        assert!(
            txt.contains("-- time: -\nSELECT 2 FROM b"),
            "an unmeasured one adds no segment and no bare separator: {txt}"
        );
    }

    /// The op accepts the two new tokens and names the file after the format.
    #[test]
    fn the_export_op_accepts_tsv_and_txt() {
        let (host, _guard) = test_host();
        set_log_text(MIXED_LOG);
        for format in ["tsv", "txt"] {
            handle_panel_message(
                &host,
                &format!("{{\"op\":\"export\",\"format\":\"{format}\"}}"),
            )
            .unwrap();
            let file = &state_of(&host)["exportFile"];
            assert_eq!(file["format"], format, "{file}");
            assert!(
                file["name"]
                    .as_str()
                    .unwrap()
                    .ends_with(&format!(".{format}")),
                "the default name carries the format's extension: {file}"
            );
            assert_eq!(file["rows"], json!(3), "{file}");
        }
        // An unknown token is still the SQL shape, never a missing file.
        handle_panel_message(&host, "{\"op\":\"export\",\"format\":\"no-such-format\"}").unwrap();
        assert_eq!(state_of(&host)["exportFile"]["format"], "sql");
    }

    // -----------------------------------------------------------------------
    // E-11 (T-对齐原版 W3-9): "copy SQL by display mode" — the 14th row action.
    // -----------------------------------------------------------------------

    /// Each of the three shapes copies exactly what the list would render for
    /// that mode, from the full statement in the store (never from the page's
    /// truncated text).
    #[test]
    fn copy_line_mode_copies_the_statement_in_the_three_display_shapes() {
        let (host, _guard) = test_host();
        set_log_text(SOURCED_LOG);
        let line = snapshot().entries[0].line_no;
        let sql = snapshot().entries[0].sql.clone();
        let (configured, _) = crate::views::workbench::configured_dialect();
        let dialect = super::super::row_dialect(line).unwrap_or(configured);
        let mut seen: Vec<String> = Vec::new();
        for mode in ["single", "keyword_wrap", "formatted"] {
            handle_panel_message(
                &host,
                &format!("{{\"op\":\"copy-line-mode\",\"line\":{line},\"mode\":\"{mode}\"}}"),
            )
            .unwrap();
            let copied = host.clipboard().expect("the copy reached the clipboard");
            let (expected, _) = super::super::rows::list_display_sql(&sql, mode, &dialect);
            assert_eq!(copied, expected, "the {mode} shape");
            assert!(!copied.is_empty(), "the {mode} shape is not empty");
            seen.push(copied);
        }
        // The three shapes are three different texts: a "mode" that fell back
        // to one shape would make two of these equal.
        assert_ne!(seen[0], seen[1], "single and keyword wrap differ");
        assert_ne!(seen[1], seen[2], "keyword wrap and formatted differ");

        // An unknown mode is the single-line shape, not an error and not the
        // full multi-line statement.
        handle_panel_message(
            &host,
            &format!("{{\"op\":\"copy-line-mode\",\"line\":{line},\"mode\":\"nope\"}}"),
        )
        .unwrap();
        assert_eq!(host.clipboard().as_deref(), Some(seen[0].as_str()));

        // N-3: with a masking switch on this exit masks too — it is a copy.
        host.set_setting("log.displayMask", "true");
        set_log_text(
            "==>  Preparing: SELECT id FROM user WHERE email = ?\n==> Parameters: zhang.san@corp.example.com(String)\n",
        );
        let line = snapshot().entries[0].line_no;
        handle_panel_message(
            &host,
            &format!("{{\"op\":\"copy-line-mode\",\"line\":{line},\"mode\":\"single\"}}"),
        )
        .unwrap();
        let copied = host.clipboard().expect("the copy reached the clipboard");
        assert!(!copied.contains("zhang.san@corp.example.com"), "{copied}");
        assert!(copied.contains("'***'"), "{copied}");
    }

    // ------------------------------------------------------------------
    // 调用栈帧与源码候选（R-A / E-08 / E-08a / E-21）
    // ------------------------------------------------------------------

    use crate::core::log::SourceCandidate;
    use crate::views::log_panel::{RowFacts, append_text_meta_facts_in};

    /// One captured statement with the agent's seven keys, as the bridge lands
    /// it: the text carries the SQL, the facts ride the side channel.
    fn append_captured_with_facts(facts: RowFacts) -> usize {
        let key = crate::capture::bridge::WaitKey::here();
        append_text_meta_facts_in(
            &key,
            "==>  Preparing: SELECT id FROM users WHERE id = ?\n==> Parameters: 1(Long)\n",
            &[],
            &[(0, facts)],
        );
        let mut state = store();
        ensure_parsed(&mut state);
        let line = state.analysis.entries[0].line_no;
        drop(state);
        line
    }

    #[test]
    fn the_agent_facts_reach_the_row_json() {
        let (host, _guard) = test_host();
        let line = append_captured_with_facts(RowFacts {
            stack_digest: Some("com.example.UserMapper#selectById:42".to_string()),
            source_candidates: vec![SourceCandidate {
                file: "src/main/java/com/example/UserMapper.java".to_string(),
                line: 42,
                class_name: Some("UserMapper".to_string()),
                method: Some("selectById".to_string()),
            }],
            method_key: Some("UserMapper#selectById".to_string()),
            thread: Some("http-nio-8080-exec-1".to_string()),
            request_tag: Some("req-7".to_string()),
            aggregated: 4,
            source_path: None,
        });
        handle_panel_message(&host, "{\"op\":\"ready\"}").unwrap();
        let state = state_of(&host);
        let row = row_of_line(&state, line);
        assert_eq!(row["thread"], "http-nio-8080-exec-1", "th → thread");
        assert_eq!(row["request_tag"], "req-7", "rt 原样透出");
        assert_eq!(
            row["request_id"], "req-7",
            "日志前缀没给 id 时，行标签用 agent 的 rt"
        );
        assert_eq!(row["method_key"], "UserMapper#selectById");
        assert_eq!(row["stack_digest"], "com.example.UserMapper#selectById:42");
        assert!(
            row.get("stack_frames").is_none(),
            "列表不再下发解析后的帧（调用栈在 SQL 预览页）"
        );
        let candidates = row["source_candidates"].as_array().expect("candidates");
        assert_eq!(candidates.len(), 1);
        assert_eq!(
            candidates[0]["file"],
            "src/main/java/com/example/UserMapper.java"
        );
        assert_eq!(candidates[0]["line"], 42);
        assert_eq!(candidates[0]["class"], "UserMapper");
        // E-19：聚合帧的 c 累加进 ⨉N 计数，不被当成一条
        assert_eq!(row["dedupe_count"], 4, "c = 4 → ⨉4");
    }

    #[test]
    fn a_frame_click_opens_the_source_the_index_resolves() {
        let (host, _guard) = test_host();
        crate::indexer::index_source(
            "/project/src/main/java/com/example/myapp/mapper/UserMapper.java",
            USER_MAPPER_JAVA,
        );
        let line = append_captured_with_facts(RowFacts {
            stack_digest: Some("com.example.myapp.mapper.UserMapper#selectById:42".to_string()),
            aggregated: 1,
            ..RowFacts::default()
        });
        handle_panel_message(
            &host,
            &format!("{{\"op\":\"jump-frame\",\"line\":{line},\"frame\":0}}"),
        )
        .unwrap();
        assert_eq!(
            host.opened_locations(),
            vec![(
                "/project/src/main/java/com/example/myapp/mapper/UserMapper.java".to_string(),
                41,
                0
            )],
            "帧自己的 1-based 行 42 → open_location 的 0-based 41"
        );
    }

    #[test]
    fn a_frame_outside_the_project_states_itself_instead_of_jumping() {
        let (host, _guard) = test_host();
        let line = append_captured_with_facts(RowFacts {
            stack_digest: Some("org.springframework.Foo#bar:7".to_string()),
            aggregated: 1,
            ..RowFacts::default()
        });
        handle_panel_message(
            &host,
            &format!("{{\"op\":\"jump-frame\",\"line\":{line},\"frame\":0}}"),
        )
        .unwrap();
        assert!(host.opened_locations().is_empty(), "E-08a：无源码的帧不跳");
    }

    #[test]
    fn a_candidate_click_opens_the_file_the_agent_reported() {
        let (host, _guard) = test_host();
        let line = append_captured_with_facts(RowFacts {
            source_candidates: vec![SourceCandidate {
                file: "/project/src/main/java/com/example/OrderService.java".to_string(),
                line: 9,
                class_name: Some("OrderService".to_string()),
                method: Some("load".to_string()),
            }],
            aggregated: 1,
            ..RowFacts::default()
        });
        handle_panel_message(
            &host,
            &format!("{{\"op\":\"jump-candidate\",\"line\":{line},\"candidate\":0}}"),
        )
        .unwrap();
        assert_eq!(
            host.opened_locations(),
            vec![(
                "/project/src/main/java/com/example/OrderService.java".to_string(),
                8,
                0
            )],
            "候选自己的 1-based 行 9 → 0-based 8"
        );
    }

    /// 一条没有七键的行：JSON 里这些字段是空的，页面就不画栈、不画候选。
    #[test]
    fn a_row_without_the_agent_keys_states_no_stack() {
        let (host, _guard) = test_host();
        set_log_text("==>  Preparing: SELECT 1 FROM t\n");
        handle_panel_message(&host, "{\"op\":\"ready\"}").unwrap();
        let state = state_of(&host);
        let row = &state["rows"][0];
        assert_eq!(row["stack_digest"], "");
        assert!(row.get("stack_frames").is_none());
        assert_eq!(row["source_candidates"], json!([]));
        assert_eq!(row["method_key"], "");
        assert_eq!(row["request_tag"], Value::Null);
        assert_eq!(row["dedupe_count"], 1, "普通行仍是 1 次");
    }

    // ------------------------------------------------------------------
    // A4（增强捕获通道独立立项）：`jump_java` 的候选兜底
    // ------------------------------------------------------------------

    /// 增强通道的行文本里没有 logger，`row_source` 是空的——以前点「跳转到
    /// Java」停在 `NoSource`，这类行永远跳不了。现在按 agent 的 `cands` 栈序
    /// 兜底：候选的 `class#method` 先在索引里查（打开的是宿主认得的绝对路径），
    /// 查不到才用候选自己的路径。
    #[test]
    fn a_row_without_a_logger_jumps_through_its_candidate() {
        let (host, _guard) = test_host();
        crate::indexer::index_source(
            "/project/src/main/java/com/example/myapp/mapper/UserMapper.java",
            USER_MAPPER_JAVA,
        );
        let line = append_captured_with_facts(RowFacts {
            source_candidates: vec![SourceCandidate {
                // agent 的 `cands` 路径是相对工程根的，宿主不认；
                // `class#method` 才是索引里的键。
                file: "src/main/java/com/example/myapp/mapper/UserMapper.java".to_string(),
                line: 42,
                class_name: Some("com.example.myapp.mapper.UserMapper".to_string()),
                method: Some("selectById".to_string()),
            }],
            aggregated: 1,
            ..RowFacts::default()
        });
        assert!(
            row_source(line).is_none(),
            "增强通道的行没有 logger 来源，才需要候选兜底"
        );
        handle_panel_message(&host, &format!("{{\"op\":\"jump-java\",\"line\":{line}}}")).unwrap();
        assert_eq!(
            host.opened_locations(),
            vec![(
                "/project/src/main/java/com/example/myapp/mapper/UserMapper.java".to_string(),
                41,
                0
            )],
            "索引认得的绝对路径 + 候选自己的 1-based 行 42 → 0-based 41"
        );
    }

    /// 候选栈序：解析不了的那个跳过，取第一个能解析的；候选自己的路径是
    /// `class#method` 查不到时的兜底。
    #[test]
    fn a_row_without_a_logger_takes_the_first_candidate_that_resolves() {
        let (host, _guard) = test_host();
        let line = append_captured_with_facts(RowFacts {
            source_candidates: vec![
                // 第一个候选什么都没给：既没有类/方法，也没有路径 → 跳过。
                SourceCandidate {
                    file: String::new(),
                    line: 0,
                    class_name: None,
                    method: None,
                },
                SourceCandidate {
                    file: "/project/src/main/java/com/example/OrderService.java".to_string(),
                    line: 9,
                    class_name: Some("OrderService".to_string()),
                    method: Some("load".to_string()),
                },
            ],
            aggregated: 1,
            ..RowFacts::default()
        });
        assert!(row_source(line).is_none(), "无 logger 来源");
        handle_panel_message(&host, &format!("{{\"op\":\"jump-java\",\"line\":{line}}}")).unwrap();
        assert_eq!(
            host.opened_locations(),
            vec![(
                "/project/src/main/java/com/example/OrderService.java".to_string(),
                8,
                0
            )],
            "第一个候选落空 → 第二个候选自己的路径（1-based 9 → 0-based 8）"
        );
    }

    /// 候选全部落空：miss 照旧说出口，不吞；候选写了 `class#method` 却说成
    /// 「没有类名#方法信息」是指错方向，按索引里找不到（NotIndexed）报。
    #[test]
    fn a_row_without_a_logger_states_the_miss_when_no_candidate_resolves() {
        let (host, _guard) = test_host();
        let line = append_captured_with_facts(RowFacts {
            source_candidates: vec![SourceCandidate {
                file: String::new(),
                line: 0,
                class_name: Some("com.example.Ghost".to_string()),
                method: Some("nowhere".to_string()),
            }],
            aggregated: 1,
            ..RowFacts::default()
        });
        assert!(row_source(line).is_none(), "无 logger 来源");
        handle_panel_message(&host, &format!("{{\"op\":\"jump-java\",\"line\":{line}}}")).unwrap();
        assert!(
            host.opened_locations().is_empty(),
            "一个候选都解析不了 → 不跳"
        );
        let out = output_of(&host);
        assert!(
            out.contains("view.logs.history.jump.not_indexed"),
            "落空要说出口，且说清是索引里找不到：{out:?}"
        );
        assert!(
            out.contains("com.example.Ghost#nowhere"),
            "报的是行自己写出的那个来源：{out:?}"
        );
    }

    /// 有 logger 来源的行行为不变：`locate_java_source` 命中就按原来的路走，
    /// 候选兜底不该插队。
    #[test]
    fn a_sourced_row_still_jumps_by_its_logger() {
        let (host, _guard) = test_host();
        crate::indexer::index_source(
            "/project/src/main/java/com/example/myapp/mapper/UserMapper.java",
            USER_MAPPER_JAVA,
        );
        let line = append_captured_with_facts(RowFacts {
            source_candidates: vec![SourceCandidate {
                file: "/project/elsewhere/Other.java".to_string(),
                line: 99,
                class_name: Some("Other".to_string()),
                method: Some("somewhere".to_string()),
            }],
            aggregated: 1,
            ..RowFacts::default()
        });
        // 这一行自己的 logger 来源（解析出来的 `class#method`）。
        let mut state = store();
        ensure_parsed(&mut state);
        state.sources.merge(
            line,
            &crate::core::log::LineSource {
                source: Some(SourceRef {
                    class_name: "com.example.myapp.mapper.UserMapper".to_string(),
                    class_simple: "UserMapper".to_string(),
                    method: "selectById".to_string(),
                }),
                ..Default::default()
            },
        );
        drop(state);
        assert!(row_source(line).is_some(), "这一行有 logger 来源");
        handle_panel_message(&host, &format!("{{\"op\":\"jump-java\",\"line\":{line}}}")).unwrap();
        assert_eq!(
            host.opened_locations(),
            vec![(
                "/project/src/main/java/com/example/myapp/mapper/UserMapper.java".to_string(),
                3,
                0
            )],
            "logger 来源优先，候选不插队（0-based 3 是 selectById 的声明行）"
        );
    }

    /// A1 之后增强行也有 `focus_key`（来自 facts 的派生来源），页面「屏蔽此方法」
    /// 随之启用。屏蔽必须真的把这行滤掉——否则点了没反应，是死按钮。
    #[test]
    fn muting_an_enhanced_row_hides_it_by_its_derived_source() {
        let (host, _guard) = test_host();
        let line = append_captured_with_facts(RowFacts {
            source_candidates: vec![SourceCandidate {
                file: "src/main/java/com/example/myapp/mapper/UserMapper.java".to_string(),
                line: 42,
                class_name: Some("com.example.myapp.mapper.UserMapper".to_string()),
                method: Some("selectById".to_string()),
            }],
            aggregated: 1,
            ..RowFacts::default()
        });
        handle_panel_message(
            &host,
            &format!("{{\"op\":\"block-method\",\"line\":{line}}}"),
        )
        .unwrap();
        let state = state_of(&host);
        assert_eq!(state["counts"]["blocked"], 1, "{state}");
        assert!(
            state["rows"].as_array().unwrap().is_empty(),
            "被屏蔽方法的那一行必须被隐藏：{state}"
        );
        assert_eq!(
            state["filter"]["blocked"][0],
            "com.example.myapp.mapper.UserMapper#selectById"
        );

        handle_panel_message(&host, "{\"op\":\"clear-blocked\"}").unwrap();
        let state = state_of(&host);
        assert_eq!(state["counts"]["blocked"], 0);
        assert_eq!(state["rows"].as_array().unwrap().len(), 1);
    }

    /// A3: 无 logger、无候选，只有 `mk`（`Simple#method`）的行也能「跳转到 Java」。
    #[test]
    fn a_row_with_only_a_method_key_jumps_through_it() {
        let (host, _guard) = test_host();
        crate::indexer::index_source(
            "/project/src/main/java/com/example/myapp/mapper/UserMapper.java",
            USER_MAPPER_JAVA,
        );
        let line = append_captured_with_facts(RowFacts {
            method_key: Some("UserMapper#selectById".to_string()),
            aggregated: 1,
            ..RowFacts::default()
        });
        assert!(row_source(line).is_none(), "无 logger 来源");
        assert!(row_candidates(line).is_empty(), "无候选");
        handle_panel_message(&host, &format!("{{\"op\":\"jump-java\",\"line\":{line}}}")).unwrap();
        assert_eq!(
            host.opened_locations(),
            vec![(
                "/project/src/main/java/com/example/myapp/mapper/UserMapper.java".to_string(),
                3,
                0
            )],
            "mk 的 Simple#method 按索引唯一命中即可跳（0-based 3 是声明行）"
        );
    }
}
