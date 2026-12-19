//! SQL history: snapshots in plugin storage and the two-level tab (lane W2-0).
//!
//! Split out of `views::log_panel` with no behaviour change: the snapshot
//! save/prune/list/open path (the reference's auto-saver), the entries built
//! from one snapshot, and the `history-*` ops.
//!
//! ## What a snapshot holds (lane history-sql-source)
//!
//! The statements the panel rendered — `sql` with its parameters substituted,
//! plus the `class#method` and `File.java:line` they came from — not the text
//! they were parsed from (the reference's `LogSqlEntry` shape). Opening a file
//! is therefore a read, not a parse: a snapshot cannot change meaning when the
//! parser changes, and a text that was once mis-read (a `.java` opened as a log,
//! whose Javadoc blocks became "statements") cannot come back as SQL.
//!
//! There is no older shape to read: a snapshot holds `entries` or it is not
//! history. A value without statements is not listed, not opened and not
//! migrated — the plugin has not been released, so no data of that shape exists
//! in the wild.

use std::hash::{Hash, Hasher};
use std::sync::{Mutex, MutexGuard, OnceLock};

use openidea_plugin::{Error, Invocation, host};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::commands::common;
use crate::core::log::{LogAnalysis, LogSources, SourceRef};
use crate::i18n::t;
use crate::indexer;

use super::logs::try_open;
use super::rows::{keyword_matches, locate_java_source, locate_xml_source};
use super::state::{ensure_parsed, store};
use super::{
    civil_from_days, format_epoch_ms, message_line, now_ms, push_state, sql_display_chars,
    truncate_chars,
};

// SQL history (parity with the reference's HistorySqlLogPanel): snapshots are
// persisted in the plugin storage, one key per file, and the tab lists them as
// files first, then the statements of the file. Storage is per plugin, not per
// project, so every key is prefixed with a hash of the project root — the
// reference keeps one history directory per project.
const HISTORY_BASE: &str = "history";
/// The storage budget: at most this many history files (the oldest are dropped).
///
/// `log.autoSaveMaxFiles` chooses the retention **inside** this budget — the
/// settings page and the manifest's `storage` reason both promise "at most 10
/// files", so a stored 30 (the row's default) means "no tighter than the
/// budget", not "raise it".
const HISTORY_MAX_FILES: usize = 10;
/// A snapshot larger than this is not stored; the panel keeps working.
const HISTORY_MAX_BYTES: usize = 512 * 1024;
/// Statements handed to the entries level (the rest are counted, not listed).
const HISTORY_MAX_ENTRIES: usize = 500;

/// The project root the history keys belong to (set from the invocation before
/// any history operation).
static HISTORY_SCOPE: OnceLock<Mutex<String>> = OnceLock::new();

fn history_scope() -> MutexGuard<'static, String> {
    HISTORY_SCOPE
        .get_or_init(|| Mutex::new(String::new()))
        .lock()
        .unwrap_or_else(|error| error.into_inner())
}

fn history_scope_key(ctx: &Invocation) -> String {
    let root = ctx
        .project()
        .and_then(|project| project.root().ok())
        .unwrap_or_default();
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    root.hash(&mut hasher);
    format!("{:016x}", hasher.finish())
}

pub(super) fn set_history_scope(ctx: &Invocation) {
    let key = history_scope_key(ctx);
    *history_scope() = key;
}

fn history_prefix() -> String {
    format!("{HISTORY_BASE}.{}.file.", *history_scope())
}

fn history_seq_key() -> String {
    format!("{HISTORY_BASE}.{}.seq", *history_scope())
}

fn history_hash_key() -> String {
    format!("{HISTORY_BASE}.{}.last_hash", *history_scope())
}
/// One statement inside an opened history file.
#[derive(Debug, Clone, PartialEq)]
struct HistoryEntry {
    /// 1-based line of the statement in the log it came from (the page keys its
    /// `history-*` ops by it).
    line: usize,
    time: String,
    duration_ms: Option<f64>,
    /// `class#method` when the logger stated it.
    source: Option<SourceRef>,
    /// Resolved `File.java:line` when the Java index knows the source.
    location: String,
    /// Full SQL for copy / preview (the row shows [`Self::summary`]).
    sql: String,
    /// Truncated SQL for the list.
    summary: String,
    has_sql: bool,
}

/// One row of the first level.
#[derive(Debug, Clone, PartialEq)]
struct HistoryFile {
    id: String,
    name: String,
    bytes: usize,
    count: usize,
    saved: String,
}

/// The first level.
#[derive(Debug, Clone, Default, PartialEq)]
struct HistoryListing {
    files: Vec<HistoryFile>,
}

/// The two levels the reference panel uses.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
enum HistoryLevel {
    #[default]
    Files,
    Entries,
}

/// State of the "SQL history" tab: a file list, then the statements of the
/// opened file (the reference's `HistorySqlLogPanel`).
#[derive(Debug, Clone, Default, PartialEq)]
pub(super) struct HistoryTab {
    level: HistoryLevel,
    keyword: String,
    files: Vec<HistoryFile>,
    /// Id of the opened snapshot (`None` at the files level).
    current: Option<String>,
    current_name: String,
    entries: Vec<HistoryEntry>,
    /// Statements before the keyword filter (the file's own count).
    total: usize,
    truncated: bool,
    /// Quick preview under the list (the reference's docked preview toggle).
    preview: bool,
    preview_line: Option<usize>,
    /// The two entries `history-compare` is showing side by side, as
    /// `(left, right)` line numbers. `None` when nothing is being compared.
    compare: Option<(usize, usize)>,
    /// `history-focus-template`: show only the statements whose structure
    /// template equals this one (the reference's "按模板聚焦" on the history
    /// list). `None` shows every statement of the file.
    focus_template: Option<String>,
    /// Whether a keyword has been applied at this level.
    ran: bool,
    /// E-14: the list's own search switches. The history search used to be
    /// `to_lowercase().contains()`, so `order_*id` or `Order.*Id` could not be
    /// expressed at all; these travel with the keyword through the same
    /// matcher the list uses.
    match_case: bool,
    regex: bool,
}

/// One statement as it is stored (the reference's `LogSqlEntry`).
///
/// What is kept is the **rendered** statement — parameters substituted, exactly
/// what the row shows — together with where it came from. A statement is
/// therefore never "re-interpreted" when the file is opened: a text that the
/// parser once mis-read cannot turn into a different set of rows later.
#[derive(Debug, Clone, Serialize, Deserialize)]
struct StoredEntry {
    /// 1-based line of the statement in the log it came from (the page keys its
    /// ops by it).
    line: usize,
    #[serde(default)]
    time: String,
    #[serde(default)]
    duration_ms: Option<f64>,
    /// `class#method` when the logger stated it.
    #[serde(default)]
    source: Option<SourceRef>,
    /// `File.java:line` as the index resolved it at save time.
    #[serde(default)]
    location: String,
    /// The rendered statement, placeholders replaced.
    sql: String,
}

/// The JSON stored per history file: the statements, not the text they were
/// parsed from.
///
/// The reference's auto-saver writes `LogSqlEntry` records for the same reason —
/// the history is a record of what the panel showed, and re-running the parser on
/// open made the record depend on the current settings and on every parser fix.
#[derive(Debug, Clone, Serialize, Deserialize)]
struct HistorySnapshot {
    name: String,
    /// UTC stamp `YYYYMMDD-HHMMSS`, used as the file name and the saved label.
    saved: String,
    /// Size of the log the statements came from (the first level's "size").
    bytes: usize,
    /// Statements the log had (may exceed [`HISTORY_MAX_ENTRIES`]).
    count: usize,
    #[serde(default)]
    entries: Vec<StoredEntry>,
}

impl HistorySnapshot {
    /// True when the snapshot holds statements — the only shape this build
    /// reads (one without them is not history).
    fn is_current(&self) -> bool {
        !self.entries.is_empty()
    }
}
/// `tabs.history`: the last search over the buffered log text.
pub(super) fn history_state(tab: &HistoryTab) -> Value {
    let files: Vec<Value> = tab
        .files
        .iter()
        .map(|file| {
            json!({
                "id": file.id,
                "name": file.name,
                "bytes": file.bytes,
                "count": file.count,
                "saved": file.saved,
            })
        })
        .collect();
    // `history-focus-template` (E-13): the list is narrowed to one structure
    // template here, at push time, so the tab keeps its full entry list and the
    // focus can be dropped again without re-reading the file.
    let focus = tab.focus_template.as_deref();
    let entries: Vec<Value> = tab
        .entries
        .iter()
        .filter(|item| focus.is_none_or(|template| template_of(&item.sql) == template))
        .map(|item| {
            json!({
                "line": item.line,
                "time": item.time,
                "duration_ms": item.duration_ms,
                "source": item.location,
                "method": item
                    .source
                    .as_ref()
                    .map(|source| source.key())
                    .unwrap_or_default(),
                "sql": item.summary,
                "has_sql": item.has_sql,
            })
        })
        .collect();
    // `history-compare` (E-13): both statements in full, plus whether their
    // structure templates agree — the one fact the reader opened the comparison
    // for. `null` when nothing is being compared or one side left the list.
    let compare = tab.compare.and_then(|(left, right)| {
        let left_entry = tab.entries.iter().find(|item| item.line == left)?;
        let right_entry = tab.entries.iter().find(|item| item.line == right)?;
        Some(json!({
            "left": left,
            "right": right,
            "leftSql": left_entry.sql,
            "rightSql": right_entry.sql,
            "leftTime": left_entry.time,
            "rightTime": right_entry.time,
            "sameTemplate": template_of(&left_entry.sql) == template_of(&right_entry.sql),
        }))
    });
    json!({
        "level": match tab.level {
            HistoryLevel::Files => "files",
            HistoryLevel::Entries => "entries",
        },
        "ran": tab.ran,
        "keyword": tab.keyword,
        "files": files,
        "current": tab.current,
        "currentName": tab.current_name,
        "entries": entries,
        "total": tab.total,
        "truncated": tab.truncated,
        "preview": tab.preview,
        "previewLine": tab.preview_line,
        "compare": compare,
        "focusTemplate": tab.focus_template,
        "matchCase": tab.match_case,
        "regex": tab.regex,
    })
}
/// Saves the current buffer as a history file (the reference's auto-saver).
///
/// The snapshot is stored in plugin storage under this project's key prefix,
/// deduped by a content hash, and pruned to the retention limit below. Called
/// after `capture-open-log` and whenever the history tab is listed, so a session
/// is not lost when the panel closes.
pub fn history_capture(ctx: &Invocation, name: &str) {
    set_history_scope(ctx);
    let _ = save_history(Some(name));
}

/// How often the live buffer is snapshotted while capture is running (E-15).
///
/// 20 s: `push_state` fires many times a second and `save_history` re-parses
/// and re-hashes the whole buffer, so the tick has to be rare; and a crash or an
/// IDE restart should lose at most the last few statements of a session, so it
/// has to be short. A quiet session writes nothing at all — the write is
/// content-hashed and returns early when the buffer did not move.
const AUTO_SAVE_THROTTLE_MS: i64 = 20_000;

thread_local! {
    /// When the throttled tick last ran, so the common case is one integer
    /// compare rather than a parse.
    static LAST_AUTO_SAVE_TICK: std::cell::Cell<i64> = const { std::cell::Cell::new(0) };
}

/// The panel's own save trigger (E-15, §六-7: the *moment* of the write changes,
/// not where it goes).
///
/// Called from every state push — `capture::bridge` is lane L-D's file, so the
/// hook lives on this side, on the one path every captured row reaches. Without
/// it a session was only saved when the history tab was opened, so an agent
/// capture that never opened the tab left nothing behind.
pub(super) fn auto_save_tick() {
    if !crate::settings::auto_save_enabled() {
        return;
    }
    let now = now_ms() as i64;
    let due = LAST_AUTO_SAVE_TICK.with(|cell| {
        if now - cell.get() < AUTO_SAVE_THROTTLE_MS {
            false
        } else {
            cell.set(now);
            true
        }
    });
    if due {
        let _ = save_history(None);
    }
}

fn save_history(source_name: Option<&str>) -> Option<String> {
    // `log.autoSaveEnabled` (lane W47): off means nothing is written. This is the
    // one choke point every auto-save goes through (`capture-open-log`, listing
    // the tab, refreshing it), so one gate covers all three — the switch used to
    // be absent here and the three paths saved regardless.
    if !crate::settings::auto_save_enabled() {
        return None;
    }
    let (text, entries, count) = {
        let mut state = store();
        ensure_parsed(&mut state);
        let count = state
            .analysis
            .entries
            .iter()
            .filter(|entry| entry.has_sql())
            .count();
        let entries = stored_entries(&state.analysis, &state.sources);
        (state.text.clone(), entries, count)
    };
    if text.trim().is_empty() || entries.is_empty() {
        // Nothing rendered, nothing to record: the history keeps statements, and
        // a buffer the parser found no SQL in used to be stored anyway (it was
        // then "re-parsed" on every open, which is how a source file's Javadoc
        // blocks came back as statements month after month).
        return None;
    }
    let hash = text_hash(&text).to_string();
    if host::storage::get(&history_hash_key())
        .ok()
        .flatten()
        .as_deref()
        == Some(hash.as_str())
    {
        return None;
    }
    let seq = host::storage::get(&history_seq_key())
        .ok()
        .flatten()
        .and_then(|value| value.parse::<u64>().ok())
        .unwrap_or(0)
        + 1;
    let now = now_ms() as i64;
    let stamp = format_stamp(now);
    let name = match source_name {
        Some(name) if !name.trim().is_empty() => format!("{}.log", name.trim()),
        _ => auto_save_name(now),
    };
    let snapshot = HistorySnapshot {
        name,
        saved: stamp,
        bytes: text.len(),
        count,
        entries,
    };
    let encoded = serde_json::to_string(&snapshot).ok()?;
    if encoded.len() > HISTORY_MAX_BYTES {
        return None;
    }
    let id = format!("{seq:08}");
    host::storage::set(&format!("{}{id}", history_prefix()), &encoded).ok()?;
    host::storage::set(&history_seq_key(), &seq.to_string()).ok();
    host::storage::set(&history_hash_key(), &hash).ok();
    prune_history();
    Some(id)
}

fn prune_history() {
    let prefix = history_prefix();
    let keep = retention_limit();
    let mut keys = host::storage::keys(&prefix).unwrap_or_default();
    keys.sort();
    while keys.len() > keep {
        let oldest = keys.remove(0);
        host::storage::delete(&oldest).ok();
    }
}

/// `log.autoSaveMaxFiles` inside the [`HISTORY_MAX_FILES`] budget.
///
/// The stored number is honoured downwards and folded into the budget upwards:
/// a snapshot is up to 512 KB, and the manifest tells the user "at most 10
/// files". A blank/0/negative row keeps one file — "save history but keep
/// nothing" is not a state the tab can show.
fn retention_limit() -> usize {
    (crate::settings::auto_save_max_files() as usize).clamp(1, HISTORY_MAX_FILES)
}

/// The snapshot's name for an auto-saved buffer: `log.autoSaveFileNamePattern`
/// with its `$…$` date tokens expanded, or the built-in name when the row is
/// blank or expands to nothing.
fn auto_save_name(ms: i64) -> String {
    let expanded = expand_name_pattern(&crate::settings::auto_save_file_name_pattern(), ms);
    if expanded.is_empty() {
        format!("sql-log-{}.log", format_stamp(ms))
    } else {
        expanded
    }
}

/// Expands the pattern's `$…$` groups: `$yyyy-MM-dd$` → `2026-12-03`,
/// `$yyyyMMdd-HHmmss$` → `20261203-171000`.
///
/// Tokens are `yyyy`, `MM`, `dd`, `HH`, `mm` and `ss`; anything else inside a
/// `$…$` group is left as the user wrote it, and an unclosed `$` is kept verbatim
/// rather than swallowing the rest of the name. The result is a **name**, not a
/// path: separators and control characters become `-`, because the snapshot
/// lives in plugin storage, not in a directory.
fn expand_name_pattern(pattern: &str, ms: i64) -> String {
    let secs = ms.div_euclid(1000);
    let days = secs.div_euclid(86_400);
    let rem = secs.rem_euclid(86_400);
    let (year, month, day) = civil_from_days(days);
    let (hour, minute, second) = (rem / 3600, (rem % 3600) / 60, rem % 60);
    let mut out = String::new();
    let mut rest = pattern;
    while let Some(start) = rest.find('$') {
        out.push_str(&rest[..start]);
        let after = &rest[start + 1..];
        let Some(end) = after.find('$') else {
            out.push_str(&rest[start..]);
            rest = "";
            break;
        };
        let token = &after[..end];
        out.push_str(
            &token
                .replace("yyyy", &format!("{year:04}"))
                .replace("MM", &format!("{month:02}"))
                .replace("dd", &format!("{day:02}"))
                .replace("HH", &format!("{hour:02}"))
                .replace("mm", &format!("{minute:02}"))
                .replace("ss", &format!("{second:02}")),
        );
        rest = &after[end + 1..];
    }
    out.push_str(rest);
    out.chars()
        .map(|c| {
            if c.is_control() || matches!(c, '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|') {
                '-'
            } else {
                c
            }
        })
        .collect::<String>()
        .trim()
        .to_string()
}

fn text_hash(text: &str) -> u64 {
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    text.hash(&mut hasher);
    hasher.finish()
}

/// UTC `YYYYMMDD-HHMMSS` from epoch milliseconds (the save time labels the
/// history file, like the reference's auto-saver).
fn format_stamp(ms: i64) -> String {
    let secs = ms.div_euclid(1000);
    let days = secs.div_euclid(86_400);
    let rem = secs.rem_euclid(86_400);
    let (year, month, day) = civil_from_days(days);
    format!(
        "{year:04}{month:02}{day:02}-{:02}{:02}{:02}",
        rem / 3600,
        (rem % 3600) / 60,
        rem % 60
    )
}

fn saved_label(stamp: &str) -> String {
    if stamp.len() == 15 {
        format!(
            "{}-{}-{} {}:{}:{}",
            &stamp[0..4],
            &stamp[4..6],
            &stamp[6..8],
            &stamp[9..11],
            &stamp[11..13],
            &stamp[13..15]
        )
    } else {
        String::new()
    }
}

/// The first level: every stored snapshot that holds statements.
///
/// A key whose value is unreadable, or whose snapshot has no `entries`, is not a
/// history file: it is skipped and **left where it is** (listing never writes and
/// never deletes), so a value this build cannot read is simply not part of the
/// list.
fn list_history_files() -> HistoryListing {
    let prefix = history_prefix();
    let mut listing = HistoryListing::default();
    for key in host::storage::keys(&prefix).unwrap_or_default() {
        let Some(id) = key.strip_prefix(&prefix).map(str::to_string) else {
            continue;
        };
        let Some(encoded) = host::storage::get(&key).ok().flatten() else {
            continue;
        };
        let Ok(snapshot) = serde_json::from_str::<HistorySnapshot>(&encoded) else {
            continue;
        };
        if snapshot.entries.is_empty() {
            continue;
        }
        listing.files.push(HistoryFile {
            id,
            name: snapshot.name,
            bytes: snapshot.bytes,
            count: snapshot.count,
            saved: saved_label(&snapshot.saved),
        });
    }
    listing.files.sort_by(|a, b| b.id.cmp(&a.id));
    listing
}

/// The statements a pass over `analysis` renders, capped for storage.
fn stored_entries(analysis: &LogAnalysis, sources: &LogSources) -> Vec<StoredEntry> {
    analysis
        .entries
        .iter()
        .filter(|entry| entry.has_sql())
        .take(HISTORY_MAX_ENTRIES)
        .map(|entry| {
            let source = sources.source(entry.line_no).cloned();
            StoredEntry {
                line: entry.line_no,
                time: entry
                    .timestamp_ms
                    .map(format_epoch_ms)
                    .unwrap_or_else(|| "-".to_string()),
                duration_ms: entry.duration_ms,
                location: history_location(source.as_ref()),
                source,
                sql: entry.sql.clone(),
            }
        })
        .collect()
}

fn open_history_file(id: &str, keyword: &str) -> bool {
    // E-14: the search switches are the tab's own, read here so every path that
    // re-filters the list (`history`, `history-refresh`, opening a file with a
    // keyword) applies the same two.
    let (case_sensitive, regex) = search_switches();
    let key = format!("{}{id}", history_prefix());
    let Some(encoded) = host::storage::get(&key).ok().flatten() else {
        return false;
    };
    let Ok(snapshot) = serde_json::from_str::<HistorySnapshot>(&encoded) else {
        return false;
    };
    // The snapshot holds the statements the panel had rendered: opening is a
    // read, not a parse. A snapshot with none has nothing to open — and must not
    // fall back to the parser, which is what used to resurrect the Java text.
    if !snapshot.is_current() {
        return false;
    }
    let (entries, total, truncated) =
        build_history_entries(&snapshot, keyword, case_sensitive, regex);
    let listing = list_history_files();
    let mut state = store();
    state.history = HistoryTab {
        level: HistoryLevel::Entries,
        keyword: keyword.to_string(),
        files: listing.files,
        current: Some(id.to_string()),
        current_name: snapshot.name,
        entries,
        total,
        truncated,
        preview: state.history.preview,
        preview_line: None,
        compare: None,
        focus_template: None,
        ran: !keyword.trim().is_empty(),
        match_case: case_sensitive,
        regex,
    };
    true
}

fn build_history_entries(
    snapshot: &HistorySnapshot,
    keyword: &str,
    case_sensitive: bool,
    regex: bool,
) -> (Vec<HistoryEntry>, usize, bool) {
    let keyword = keyword.trim().to_string();
    // E-14: `#123` is a line number, not a keyword — the same reading the list's
    // own search gives it. Anything else goes through the list's matcher, so
    // `order_*id` is a regular expression here exactly as it is there.
    let line_wanted = line_search(&keyword);
    // `render.truncateSql`: read once for the whole list, not per entry, and
    // applied here rather than stored, so changing the setting reshapes the
    // rows of the files already saved.
    let budget = sql_display_chars();
    let mut out = Vec::new();
    let mut total = 0usize;
    for stored in &snapshot.entries {
        if !keyword.is_empty() {
            let matched = match line_wanted {
                Some(line) => stored.line == line,
                None => {
                    let haystack = format!(
                        "{}\n{}\n{}",
                        stored.sql,
                        stored.location,
                        stored
                            .source
                            .as_ref()
                            .map(SourceRef::key)
                            .unwrap_or_default()
                    );
                    keyword_matches(&keyword, case_sensitive, regex, &haystack)
                }
            };
            if !matched {
                continue;
            }
        }
        total += 1;
        if out.len() >= HISTORY_MAX_ENTRIES {
            continue;
        }
        out.push(HistoryEntry {
            line: stored.line,
            time: stored.time.clone(),
            duration_ms: stored.duration_ms,
            source: stored.source.clone(),
            location: stored.location.clone(),
            sql: stored.sql.clone(),
            summary: truncate_chars(&stored.sql, budget),
            has_sql: !stored.sql.trim().is_empty(),
        });
    }
    // `truncated` covers both cuts: the file had more statements than were
    // stored, or this list stopped at `HISTORY_MAX_ENTRIES`.
    let truncated = total > HISTORY_MAX_ENTRIES || snapshot.count > snapshot.entries.len();
    (out, total, truncated)
}

fn history_location(source: Option<&SourceRef>) -> String {
    let Some(source) = source else {
        return String::new();
    };
    let java = indexer::java_methods();
    match java.lookup_source_unique(source) {
        Some(location) => {
            let name = location
                .file
                .rsplit(['/', '\\'])
                .next()
                .unwrap_or(&location.file);
            format!("{name}:{}", location.line + 1)
        }
        None => source.key(),
    }
}

/// Rebuilds the entries level's filter from the opened snapshot.
fn filter_history(keyword: &str) {
    let current = store().history.current.clone();
    let Some(id) = current else {
        return;
    };
    open_history_file(&id, keyword);
}

/// `history` op: filter files (level 1) or statements (level 2).
fn run_history(keyword: &str) {
    let keyword = keyword.trim().to_string();
    {
        let mut state = store();
        state.history.keyword = keyword.clone();
        state.history.ran = !keyword.is_empty();
        state.history.preview_line = None;
    }
    let level = store().history.level;
    match level {
        HistoryLevel::Files => {
            let listing = list_history_files();
            let (case_sensitive, regex) = search_switches();
            let files: Vec<HistoryFile> = if keyword.is_empty() {
                listing.files
            } else {
                listing
                    .files
                    .into_iter()
                    .filter(|file| keyword_matches(&keyword, case_sensitive, regex, &file.name))
                    .collect()
            };
            let total = files.len();
            let mut state = store();
            state.history.files = files;
            state.history.total = total;
        }
        HistoryLevel::Entries => filter_history(&keyword),
    }
}

/// The two search switches the tab is holding (`log` search's own pair).
fn search_switches() -> (bool, bool) {
    let state = store();
    (state.history.match_case, state.history.regex)
}

/// `#123` as a line number (E-14). `None` for every other keyword, including a
/// `#` that is not followed by a number.
fn line_search(keyword: &str) -> Option<usize> {
    keyword.strip_prefix('#')?.trim().parse::<usize>().ok()
}

fn history_entry(line: usize) -> Option<HistoryEntry> {
    store()
        .history
        .entries
        .iter()
        .find(|entry| entry.line == line)
        .cloned()
}

/// Why a jump could not open its target.
///
/// The three arms are the three ways a jump used to silently do nothing; each
/// reaches the user through [`report_miss`]. The log list's row actions report
/// their misses the same way (lane P28), which is why both live here rather than
/// in two copies.
pub(super) enum JumpMiss {
    /// The log line states no `class#method` to look up.
    NoSource,
    /// The line states a source, but the index holds no unique target for it.
    NotIndexed(String),
    /// The target resolved, but the host refused to open the location.
    OpenFailed {
        file: String,
        line: u32,
        reason: String,
    },
}

/// States a failed jump in the Output channel, so the click is never a no-op.
///
/// Appended, never cleared (like `-- suppress:`): the line lands under whatever
/// the capture diagnostics wrote, and losing those would hide why a stream is
/// empty. The Output tab is revealed because this is the only feedback the
/// action has. The shape matches the capture diagnostics' `-- … [KEY]` lines.
pub(super) fn report_miss(miss: JumpMiss) -> Result<(), Error> {
    let (body, key) = match miss {
        JumpMiss::NoSource => {
            let key = "view.logs.history.jump.no_source";
            (t(key), key)
        }
        JumpMiss::NotIndexed(target) => {
            let key = "view.logs.history.jump.not_indexed";
            (t(key).replace("{target}", &target), key)
        }
        JumpMiss::OpenFailed { file, line, reason } => {
            let key = "view.logs.history.jump.open_failed";
            let position = format!("{file}:{}", line + 1);
            (
                t(key)
                    .replace("{position}", &position)
                    .replace("{reason}", &reason),
                key,
            )
        }
    };
    host::output_append(common::CHANNEL, &format!("-- {body} [{key}]\n"))?;
    let _ = host::output_reveal(common::CHANNEL);
    Ok(())
}

/// Opens the entry's Java method. `None` means it opened; `Some(miss)` says why
/// it did not (the old code returned `Ok(())` and swallowed every miss).
///
/// A miss in the index is retried from disk first: the host's document feed is
/// bounded and can arrive nearly empty after a restart, so "not in the index" is
/// not "not in the project" (see [`locate_java_source`]).
fn reveal_java_source(ctx: &Invocation, source: &SourceRef) -> Option<JumpMiss> {
    reveal_at(locate_java_source(ctx, source), source.key())
}

/// Opens the entry's mapper XML statement (see [`reveal_java_source`]).
fn reveal_xml_source(ctx: &Invocation, source: &SourceRef) -> Option<JumpMiss> {
    reveal_at(locate_xml_source(ctx, source), source.key())
}

/// Opens a resolved `(file, 0-based line)`; `None` is a miss the index cannot
/// place. Shared by the Java and XML sides so the two cannot drift.
fn reveal_at(location: Option<(String, u32)>, target: String) -> Option<JumpMiss> {
    let Some((file, line)) = location else {
        return Some(JumpMiss::NotIndexed(target));
    };
    match try_open(&file, line) {
        Ok(()) => None,
        Err(error) => {
            // Keep `reveal`'s "position still reaches you" promise even though
            // this path reports the reason instead of the generic line.
            let _ = host::copy_to_clipboard(&format!("{file}:{}", line + 1));
            Some(JumpMiss::OpenFailed {
                file,
                line,
                reason: error.to_string(),
            })
        }
    }
}
// ---------------------------------------------------------------------------
// Ops (the dispatch in `mod.rs` calls one of these per arm)
// ---------------------------------------------------------------------------

/// `history-list`: the file list. Listing saves the current buffer first (the
/// reference's auto-saver).
pub(super) fn list() -> Result<(), Error> {
    let _ = save_history(None);
    let listing = list_history_files();
    let total = listing.files.len();
    let keyword = store().history.keyword.clone();
    {
        let mut state = store();
        state.history = HistoryTab {
            level: HistoryLevel::Files,
            files: listing.files,
            total,
            keyword: keyword.clone(),
            ..HistoryTab::default()
        };
    }
    if !keyword.trim().is_empty() {
        run_history(&keyword);
    }
    let _ = push_state();
    Ok(())
}

/// `history-open-file`: opens one snapshot at the entries level.
pub(super) fn open_file(message: &Value) -> Result<(), Error> {
    let id = message.get("id").and_then(Value::as_str).unwrap_or("");
    if open_history_file(id, "") {
        let _ = push_state();
    }
    Ok(())
}

/// `history-back`: returns to the files level.
pub(super) fn back() -> Result<(), Error> {
    let mut state = store();
    state.history.level = HistoryLevel::Files;
    state.history.current = None;
    state.history.current_name.clear();
    state.history.entries.clear();
    state.history.keyword.clear();
    state.history.ran = false;
    state.history.total = state.history.files.len();
    state.history.preview_line = None;
    state.history.compare = None;
    state.history.focus_template = None;
    drop(state);
    let _ = push_state();
    Ok(())
}

/// `history-refresh`: re-reads the current level.
pub(super) fn refresh() -> Result<(), Error> {
    if store().history.level == HistoryLevel::Files {
        let _ = save_history(None);
        let listing = list_history_files();
        let total = listing.files.len();
        let mut state = store();
        state.history.files = listing.files;
        state.history.total = total;
    } else {
        let keyword = store().history.keyword.clone();
        filter_history(&keyword);
    }
    let _ = push_state();
    Ok(())
}

/// `history`: filters the files (level 1) or the statements (level 2).
///
/// E-14: the two switches the list's own search has (`match_case` / `regex`)
/// travel with the keyword; a page that sends neither gets the old
/// case-insensitive substring search.
pub(super) fn run(message: &Value) -> Result<(), Error> {
    let keyword = message.get("keyword").and_then(Value::as_str).unwrap_or("");
    {
        let mut state = store();
        state.history.match_case = message
            .get("match_case")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        state.history.regex = message
            .get("regex")
            .and_then(Value::as_bool)
            .unwrap_or(false);
    }
    run_history(keyword);
    let _ = push_state();
    Ok(())
}

/// `history-open`: an entry opens the preview workbench (the reference's
/// double-click).
pub(super) fn open(message: &Value, _ctx: &Invocation) -> Result<(), Error> {
    if let Some(line) = message_line(message)
        && let Some(entry) = history_entry(line)
        && !entry.sql.trim().is_empty()
    {
        crate::commands::open_workbench::open_dialog_sql(&entry.sql)?;
    }
    Ok(())
}

/// `history-copy`: copies one entry's full statement.
pub(super) fn copy(message: &Value) -> Result<(), Error> {
    if let Some(line) = message_line(message)
        && let Some(entry) = history_entry(line)
    {
        host::copy_to_clipboard(&entry.sql)?;
    }
    Ok(())
}

/// `history-copy-time` (E-13 / B-66, T-对齐原版 W3-9): copies one entry's
/// timestamp — the reference's `copyTimeAction` on the history list.
///
/// A row with no time carries `-` on screen, which is a word and not a value:
/// it is not copied.
pub(super) fn copy_time(message: &Value) -> Result<(), Error> {
    if let Some(line) = message_line(message)
        && let Some(entry) = history_entry(line)
        && !entry.time.trim().is_empty()
        && entry.time != "-"
    {
        host::copy_to_clipboard(&entry.time)?;
    }
    Ok(())
}

/// `history-compare` (E-13 / B-66): compares two statements of the file by
/// structure — the reference's `compareAction` (`HistorySqlLogPanel.kt:933`).
///
/// The comparison needs two rows, so the first click picks the anchor (the
/// quick-preview row) and the second compares against it. Clicking a row that
/// is already the anchor drops the comparison instead of comparing it with
/// itself.
pub(super) fn compare(message: &Value) -> Result<(), Error> {
    let Some(line) = message_line(message) else {
        return Ok(());
    };
    {
        let mut state = store();
        let anchor = state.history.preview_line;
        match anchor {
            Some(other) if other != line => state.history.compare = Some((other, line)),
            Some(_) => state.history.compare = None,
            None => {
                state.history.preview = true;
                state.history.preview_line = Some(line);
                state.history.compare = None;
            }
        }
    }
    push_state()?;
    Ok(())
}

/// `history-focus-template` (E-13 / B-66): narrows the statement list to the
/// clicked entry's structure template — the reference's "按模板聚焦".
///
/// Clicking a row that is already the focus clears it, like the list's own
/// focus chips: a filter you cannot switch off is a trap.
pub(super) fn focus_template(message: &Value) -> Result<(), Error> {
    let Some(line) = message_line(message) else {
        return Ok(());
    };
    let Some(entry) = history_entry(line) else {
        return Ok(());
    };
    let template = template_of(&entry.sql);
    {
        let mut state = store();
        state.history.focus_template = if state.history.focus_template.as_deref() == Some(&template)
        {
            None
        } else {
            Some(template)
        };
    }
    push_state()?;
    Ok(())
}

/// `history-export` (E-13 / B-66): hands the page a file holding the statements
/// the history tab shows, in one of the four shapes the history list can carry.
///
/// The panel's own export (`logs::export`) builds its rows from the live
/// buffer; these rows are the stored statements, which carry a time *string*
/// and a `class#method` rather than a `PanelRow`'s fields, so the shapes are
/// written here — same shape, fewer columns (there is no thread, no target
/// database and no affected-row count in a snapshot).
pub(super) fn export(message: &Value) -> Result<(), Error> {
    let format = match message.get("format").and_then(Value::as_str) {
        Some("csv") => "csv",
        Some("tsv") => "tsv",
        Some("txt") => "txt",
        _ => "sql",
    };
    let entries: Vec<HistoryEntry> = store().history.entries.clone();
    if entries.is_empty() {
        return common::emit(&format!("-- {}\n", t("view.logs.status.export_empty")));
    }
    let stamp = format_epoch_ms(now_ms() as i64)
        .replace([' ', ':'], "")
        .replace('-', "");
    let file = super::state::ExportFile {
        format,
        name: format!("sqlv-history-{stamp}.{format}"),
        text: history_export_body(format, &entries),
        rows: entries.len(),
    };
    {
        let mut state = store();
        state.last_export = Some(file.clone());
        state.export_file = Some(file);
    }
    push_state()?;
    Ok(())
}

/// The four shapes `history-export` writes, over the stored statements.
fn history_export_body(format: &str, entries: &[HistoryEntry]) -> String {
    match format {
        "csv" => history_separated(entries, ','),
        "tsv" => history_separated(entries, '\t'),
        "txt" => {
            let mut out = String::new();
            for (index, entry) in entries.iter().enumerate() {
                out.push_str(&format!("-- === SQL #{} ===\n", index + 1));
                let mut meta = format!("-- time: {}", entry.time);
                if let Some(source) = entry.source.as_ref() {
                    meta.push_str(&format!(" | source: {}", source.key()));
                }
                if let Some(ms) = entry.duration_ms {
                    meta.push_str(&format!(" | {ms} ms"));
                }
                out.push_str(&meta);
                out.push('\n');
                out.push_str(entry.sql.trim_end());
                out.push_str("\n\n");
            }
            out
        }
        _ => {
            let mut out = format!("-- mybatis-sql history export: {} row(s)\n", entries.len());
            for entry in entries {
                out.push_str(entry.sql.trim_end());
                out.push_str(";\n");
            }
            out
        }
    }
}

/// CSV / TSV over the stored statements: the same columns in both, separated by
/// `separator`. A CSV field is quoted the way `logs::csv_field` quotes one; a
/// TSV field has no escape, so its tabs and line breaks become spaces.
fn history_separated(entries: &[HistoryEntry], separator: char) -> String {
    let header = ["time", "duration_ms", "source", "sql"].join(&separator.to_string());
    let mut out = format!("{header}\n");
    for entry in entries {
        let cells = [
            entry.time.clone(),
            entry
                .duration_ms
                .map(|ms| format!("{ms}"))
                .unwrap_or_default(),
            entry
                .source
                .as_ref()
                .map(SourceRef::key)
                .unwrap_or_default(),
            entry.sql.clone(),
        ];
        let line = cells
            .iter()
            .map(|cell| {
                if separator == '\t' {
                    cell.replace(['\t', '\n', '\r'], " ")
                } else if cell.contains([',', '"', '\n', '\r']) {
                    format!("\"{}\"", cell.replace('"', "\"\""))
                } else {
                    cell.clone()
                }
            })
            .collect::<Vec<_>>()
            .join(&separator.to_string());
        out.push_str(&line);
        out.push('\n');
    }
    out
}

/// Literal-parameterised, whitespace-normalised SQL — the same shape the
/// parser's own `structure_template` produces, for the two history actions
/// that compare statements by structure.
///
/// `core::log::parser::structure_template` (and its two helpers) are private to
/// that module, which lanes L-A / L-C own, so this is a local copy of the same
/// idea rather than a second implementation of the parser: collapse whitespace,
/// drop a trailing `;`, and replace every literal with `?`. See
/// `docs/registration/L-E-logpanel-settings.md` for the cross-lane ask (export
/// the parser's own function and this goes away).
fn template_of(sql: &str) -> String {
    let mut collapsed = String::with_capacity(sql.len());
    let mut space = false;
    for ch in sql.chars() {
        if ch.is_whitespace() {
            space = true;
            continue;
        }
        if space && !collapsed.is_empty() {
            collapsed.push(' ');
        }
        space = false;
        collapsed.push(ch);
    }
    let trimmed = collapsed.trim().trim_end_matches(';').trim();
    let mut out = String::with_capacity(trimmed.len());
    let mut chars = trimmed.chars().peekable();
    while let Some(ch) = chars.next() {
        match ch {
            '\'' => {
                // A quoted literal: consume through the closing quote, honouring
                // the doubled `''` escape.
                out.push('?');
                while let Some(inner) = chars.next() {
                    if inner == '\'' {
                        if chars.peek() == Some(&'\'') {
                            chars.next();
                            continue;
                        }
                        break;
                    }
                }
            }
            '0'..='9' => {
                out.push('?');
                while let Some(next) = chars.peek() {
                    if next.is_ascii_digit() || *next == '.' {
                        chars.next();
                    } else {
                        break;
                    }
                }
            }
            _ => out.push(ch),
        }
    }
    out
}

/// `history-jump-java`: opens the entry's Java method and states any miss.
pub(super) fn jump_java(message: &Value, ctx: &Invocation) -> Result<(), Error> {
    let Some(entry) = message_line(message).and_then(history_entry) else {
        return Ok(());
    };
    let Some(source) = entry.source else {
        return report_miss(JumpMiss::NoSource);
    };
    match reveal_java_source(ctx, &source) {
        Some(miss) => report_miss(miss),
        None => Ok(()),
    }
}

/// `history-jump-xml`: opens the entry's mapper XML statement and states any miss.
pub(super) fn jump_xml(message: &Value, ctx: &Invocation) -> Result<(), Error> {
    let Some(entry) = message_line(message).and_then(history_entry) else {
        return Ok(());
    };
    let Some(source) = entry.source else {
        return report_miss(JumpMiss::NoSource);
    };
    match reveal_xml_source(ctx, &source) {
        Some(miss) => report_miss(miss),
        None => Ok(()),
    }
}

/// `history-preview`: shows one entry in the quick preview.
pub(super) fn preview(message: &Value) -> Result<(), Error> {
    if let Some(line) = message_line(message) {
        let mut state = store();
        state.history.preview = true;
        state.history.preview_line = Some(line);
    }
    let _ = push_state();
    Ok(())
}

/// `history-preview-toggle`: opens or closes the quick preview.
pub(super) fn preview_toggle(message: &Value) -> Result<(), Error> {
    let on = message.get("on").and_then(Value::as_bool).unwrap_or(false);
    let mut state = store();
    state.history.preview = on;
    if !on {
        state.history.preview_line = None;
    }
    drop(state);
    let _ = push_state();
    Ok(())
}
#[cfg(test)]
mod tests {
    use super::*;
    use crate::views::log_panel::set_log_text;
    use crate::views::log_panel::test_support::{
        FULL_SOURCED_LOG, MIXED_LOG, SOURCED_LOG, USER_MAPPER_JAVA, USER_MAPPER_XML,
        handle_panel_message, state_of, test_host,
    };

    /// `log.autoSaveEnabled` is off by default (lane W47): the tests below are
    /// about the tab's behaviour, so they switch the auto-saver on first.
    fn auto_save_on(host: &openidea_plugin::mock::MockHost) {
        host.set_setting("log.autoSaveEnabled", "true");
    }

    /// The `history.files` names the page is showing.
    fn listed_names(host: &openidea_plugin::mock::MockHost) -> Vec<String> {
        state_of(host)["tabs"]["history"]["files"]
            .as_array()
            .expect("the files level")
            .iter()
            .filter_map(|file| file["name"].as_str().map(str::to_string))
            .collect()
    }

    #[test]
    fn history_lists_saved_files_then_statements_and_filters_both_levels() {
        let (host, _guard) = test_host();
        auto_save_on(&host);
        set_log_text(MIXED_LOG);

        // Listing saves the buffer and shows the file level.
        handle_panel_message(&host, "{\"op\":\"history-list\"}").unwrap();
        let tab = state_of(&host)["tabs"]["history"].clone();
        assert_eq!(tab["level"], "files", "{tab}");
        let files = tab["files"].as_array().unwrap();
        assert_eq!(files.len(), 1, "{tab}");
        assert_eq!(files[0]["count"], json!(3), "three parsed statements");
        // Where the name comes from is the Auto save page's business
        // (`auto_save_file_name_pattern_names_the_snapshot`); here it only has
        // to exist.
        assert!(
            files[0]["name"]
                .as_str()
                .is_some_and(|name| !name.is_empty())
        );
        let id = files[0]["id"].as_str().unwrap().to_string();

        // Opening the file switches to the entries level.
        handle_panel_message(
            &host,
            &format!("{{\"op\":\"history-open-file\",\"id\":\"{id}\"}}"),
        )
        .unwrap();
        let tab = state_of(&host)["tabs"]["history"].clone();
        assert_eq!(tab["level"], "entries", "{tab}");
        assert_eq!(tab["current"], json!(id));
        assert!(!tab["entries"].as_array().unwrap().is_empty());

        // Keyword search filters statements, not files.
        handle_panel_message(&host, "{\"op\":\"history\",\"keyword\":\"users\"}").unwrap();
        let tab = state_of(&host)["tabs"]["history"].clone();
        assert_eq!(tab["ran"], true);
        assert_eq!(tab["total"], 2, "{tab}");
        let entries = tab["entries"].as_array().unwrap();
        assert_eq!(entries.len(), 2);
        assert!(entries.iter().all(|item| item["has_sql"] == true));
        assert!(
            entries[0]["sql"]
                .as_str()
                .is_some_and(|sql| sql.contains("SELECT id FROM users")),
            "{entries:?}"
        );

        // No match is a result, not an error.
        handle_panel_message(&host, "{\"op\":\"history\",\"keyword\":\"no-such-line\"}").unwrap();
        let tab = state_of(&host)["tabs"]["history"].clone();
        assert_eq!(tab["total"], 0);
        assert!(tab["entries"].as_array().unwrap().is_empty());

        // Back returns to the files level.
        handle_panel_message(&host, "{\"op\":\"history-back\"}").unwrap();
        let tab = state_of(&host)["tabs"]["history"].clone();
        assert_eq!(tab["level"], "files");
        assert_eq!(tab["current"], Value::Null);
    }

    #[test]
    fn history_saves_each_buffer_once_and_filters_file_names() {
        let (host, _guard) = test_host();
        auto_save_on(&host);
        set_log_text(MIXED_LOG);
        handle_panel_message(&host, "{\"op\":\"history-list\"}").unwrap();
        assert_eq!(
            state_of(&host)["tabs"]["history"]["files"]
                .as_array()
                .unwrap()
                .len(),
            1
        );
        // The same buffer is not saved twice.
        handle_panel_message(&host, "{\"op\":\"history-list\"}").unwrap();
        assert_eq!(
            state_of(&host)["tabs"]["history"]["files"]
                .as_array()
                .unwrap()
                .len(),
            1
        );
        // A different buffer becomes a second file.
        set_log_text("Preparing: SELECT 1 FROM dual\nParameters: \n");
        handle_panel_message(&host, "{\"op\":\"history-list\"}").unwrap();
        let tab = state_of(&host)["tabs"]["history"].clone();
        assert_eq!(tab["files"].as_array().unwrap().len(), 2, "{tab}");

        // At the files level the keyword filters by file name.
        handle_panel_message(&host, "{\"op\":\"history\",\"keyword\":\"no-such-file\"}").unwrap();
        let tab = state_of(&host)["tabs"]["history"].clone();
        assert_eq!(tab["total"], 0, "{tab}");
        assert!(tab["files"].as_array().unwrap().is_empty());
    }

    #[test]
    fn history_actions_open_preview_copy_and_toggle_quick_preview() {
        let (host, _guard) = test_host();
        auto_save_on(&host);
        // The reference's history double-click opens `SqlPreviewDialog`, not
        // the preview tab; the tab stays independent.
        set_log_text(MIXED_LOG);
        handle_panel_message(&host, "{\"op\":\"history-list\"}").unwrap();
        let id = state_of(&host)["tabs"]["history"]["files"][0]["id"]
            .as_str()
            .unwrap()
            .to_string();
        handle_panel_message(
            &host,
            &format!("{{\"op\":\"history-open-file\",\"id\":\"{id}\"}}"),
        )
        .unwrap();
        let entries = state_of(&host)["tabs"]["history"]["entries"]
            .as_array()
            .unwrap()
            .clone();
        let line = entries[0]["line"].as_u64().unwrap();

        // The reference's double-click opens the SQL preview workbench.
        handle_panel_message(
            &host,
            &format!("{{\"op\":\"history-open\",\"line\":{line}}}"),
        )
        .unwrap();
        assert_eq!(
            host.revealed_views(),
            [crate::views::workbench::DIALOG_VIEW_ID.to_string()],
            "history double-click opens the dialog, not the preview tab"
        );

        // Copy hands the full statement to the clipboard.
        handle_panel_message(
            &host,
            &format!("{{\"op\":\"history-copy\",\"line\":{line}}}"),
        )
        .unwrap();
        assert!(
            host.clipboard().is_some_and(|text| !text.trim().is_empty()),
            "{:?}",
            host.clipboard()
        );

        // Quick preview keeps the selected line until toggled off.
        handle_panel_message(
            &host,
            &format!("{{\"op\":\"history-preview\",\"line\":{line}}}"),
        )
        .unwrap();
        let tab = state_of(&host)["tabs"]["history"].clone();
        assert_eq!(tab["preview"], true);
        assert_eq!(tab["previewLine"], json!(line));
        handle_panel_message(&host, "{\"op\":\"history-preview-toggle\",\"on\":false}").unwrap();
        let tab = state_of(&host)["tabs"]["history"].clone();
        assert_eq!(tab["preview"], false);
        assert_eq!(tab["previewLine"], Value::Null);
    }

    // -----------------------------------------------------------------------
    // Lane history-sql-source: the snapshot holds rendered statements
    // -----------------------------------------------------------------------
    //
    // The history used to store the raw buffer and re-parse it on every open, so
    // a text the parser mis-read once kept coming back as "SQL" (a `.java`'s
    // Javadoc blocks, nineteen of them) and a settings change silently reshaped
    // old files. What is stored now is what the panel rendered.

    /// The snapshot JSON the store holds, by key.
    fn stored(host: &openidea_plugin::mock::MockHost) -> Vec<(String, serde_json::Value)> {
        let mut out: Vec<(String, serde_json::Value)> = host
            .storage()
            .iter()
            .filter(|(key, _)| key.starts_with("history.") && key.contains(".file."))
            .map(|(key, value)| {
                (
                    key.clone(),
                    serde_json::from_str(value).expect("a snapshot is JSON"),
                )
            })
            .collect();
        out.sort_by(|a, b| a.0.cmp(&b.0));
        out
    }

    /// Writes a snapshot that holds **no statements** — a value this build does
    /// not treat as history. `text` is an unknown field to the reader, which is
    /// the point: whatever a value carries, `entries` decides.
    fn store_without_statements(
        host: &openidea_plugin::mock::MockHost,
        id: &str,
        name: &str,
        text: &str,
        count: usize,
    ) {
        let snapshot = json!({
            "name": name,
            "saved": "20261205-093000",
            "bytes": text.len(),
            "count": count,
            "text": text,
        });
        openidea_plugin::host::storage::set(
            &format!("{}{id}", history_prefix()),
            &snapshot.to_string(),
        )
        .expect("the mock grants storage");
        let _ = host;
    }

    /// Writes a snapshot in the shape this build writes: the rendered statements.
    fn store_with_statements(
        host: &openidea_plugin::mock::MockHost,
        id: &str,
        name: &str,
        statements: &[(&str, usize)],
    ) {
        let entries: Vec<serde_json::Value> = statements
            .iter()
            .map(|(sql, line)| json!({ "line": line, "time": "-", "sql": sql }))
            .collect();
        let snapshot = json!({
            "name": name,
            "saved": "20261207-093000",
            "bytes": 900,
            "count": entries.len(),
            "entries": entries,
        });
        openidea_plugin::host::storage::set(
            &format!("{}{id}", history_prefix()),
            &snapshot.to_string(),
        )
        .expect("the mock grants storage");
        let _ = host;
    }

    #[test]
    fn a_snapshot_stores_the_rendered_statements_and_not_the_text() {
        let (host, _guard) = test_host();
        auto_save_on(&host);
        set_log_text(MIXED_LOG);
        handle_panel_message(&host, "{\"op\":\"history-list\"}").unwrap();

        let snapshots = stored(&host);
        assert_eq!(snapshots.len(), 1, "{snapshots:?}");
        let snapshot = &snapshots[0].1;
        assert!(
            snapshot.get("text").is_none(),
            "the raw buffer is not what a snapshot keeps: {snapshot}"
        );
        let entries = snapshot["entries"].as_array().expect("statements");
        assert_eq!(entries.len(), 3, "{snapshot}");
        assert_eq!(snapshot["count"], 3);
        // Rendered: the parameters are already substituted, so the row, the
        // copy action and the stored record are the same string.
        assert_eq!(entries[0]["sql"], "SELECT id FROM users WHERE id = 1");
        assert_eq!(entries[1]["sql"], "DELETE FROM users WHERE id = 2");
        assert_eq!(entries[2]["sql"], "UPDATE account SET balance = 3");
        assert_eq!(entries[0]["line"], 1);
        assert_eq!(entries[2]["line"], 5);
    }

    #[test]
    fn opening_a_snapshot_renders_what_was_stored_without_parsing_it_again() {
        // The behavioural half of "no re-parse": a setting change that would make
        // a fresh pass find nothing must not empty a file that is already saved.
        let (host, _guard) = test_host();
        auto_save_on(&host);
        set_log_text(MIXED_LOG);
        handle_panel_message(&host, "{\"op\":\"history-list\"}").unwrap();
        let id = state_of(&host)["tabs"]["history"]["files"][0]["id"]
            .as_str()
            .expect("the saved snapshot")
            .to_string();

        // `Preparing:` is no longer the recognised prefix, so re-parsing this
        // text yields zero statements.
        host.set_setting("log.prefix", "\"Preparing2:\"");
        handle_panel_message(
            &host,
            &format!("{{\"op\":\"history-open-file\",\"id\":\"{id}\"}}"),
        )
        .unwrap();
        let tab = state_of(&host)["tabs"]["history"].clone();
        assert_eq!(tab["level"], "entries", "{tab}");
        assert_eq!(tab["total"], 3, "the stored statements: {tab}");
        let entries = tab["entries"].as_array().unwrap();
        assert_eq!(entries.len(), 3);
        assert_eq!(entries[0]["sql"], "SELECT id FROM users WHERE id = 1");
        assert_eq!(entries[0]["has_sql"], true);
    }

    #[test]
    fn a_snapshot_without_statements_is_not_listed_and_nothing_is_deleted() {
        // `entries` decides what is history. A value that holds something else —
        // the raw text an older shape carried, a text with no statement, a source
        // file — is not a history file: it does not appear in the list, it does
        // not open, and it is not rewritten or deleted on the way.
        let (host, _guard) = test_host();
        // One panel message sets this project's storage scope.
        handle_panel_message(&host, "{\"op\":\"history-list\"}").unwrap();
        store_without_statements(
            &host,
            "00000001",
            "UserServiceImpl.java.log",
            crate::core::log::source_file::SERVICE_IMPL_FIXTURE,
            19,
        );
        store_without_statements(
            &host,
            "00000002",
            "business.log",
            "nothing to see here\n",
            0,
        );
        store_without_statements(&host, "00000003", "real-log.log", MIXED_LOG, 3);

        handle_panel_message(&host, "{\"op\":\"history-list\"}").unwrap();
        let tab = state_of(&host)["tabs"]["history"].clone();
        assert_eq!(tab["level"], "files", "{tab}");
        assert!(
            tab["files"].as_array().unwrap().is_empty(),
            "nothing without statements is listed as a history file: {tab}"
        );
        assert_eq!(tab["total"], 0);

        // Nothing was deleted behind the user's back, and nothing was rewritten.
        let snapshots = stored(&host);
        assert_eq!(snapshots.len(), 3, "the keys are still there");
        assert!(
            snapshots
                .iter()
                .all(|(_, value)| value.get("entries").is_none()),
            "listing does not migrate a value it cannot read: {snapshots:?}"
        );
        // And the file cannot be opened into a list of Java "statements".
        handle_panel_message(&host, "{\"op\":\"history-open-file\",\"id\":\"00000001\"}").unwrap();
        let tab = state_of(&host)["tabs"]["history"].clone();
        assert_eq!(tab["level"], "files", "still the files level: {tab}");
    }

    #[test]
    fn a_snapshot_with_statements_is_listed_and_opens_without_the_others() {
        // The other half of the rule: a snapshot that holds statements is listed
        // and opens with them, while a value without any sits in the same prefix
        // and is simply not there.
        let (host, _guard) = test_host();
        handle_panel_message(&host, "{\"op\":\"history-list\"}").unwrap();
        store_without_statements(&host, "00000001", "real-log.log", MIXED_LOG, 3);
        store_with_statements(
            &host,
            "00000002",
            "sql-history-2026-12-04.sql",
            &[
                ("SELECT id FROM users WHERE id = 1", 1),
                ("DELETE FROM users WHERE id = 2", 3),
                ("UPDATE account SET balance = 3", 5),
            ],
        );

        handle_panel_message(&host, "{\"op\":\"history-list\"}").unwrap();
        let tab = state_of(&host)["tabs"]["history"].clone();
        let files = tab["files"].as_array().unwrap();
        assert_eq!(files.len(), 1, "{tab}");
        assert_eq!(files[0]["count"], 3, "{tab}");
        assert_eq!(files[0]["name"], "sql-history-2026-12-04.sql");

        // It opens with the statements it holds — no parser involved.
        let id = files[0]["id"].as_str().unwrap().to_string();
        handle_panel_message(
            &host,
            &format!("{{\"op\":\"history-open-file\",\"id\":\"{id}\"}}"),
        )
        .unwrap();
        let tab = state_of(&host)["tabs"]["history"].clone();
        assert_eq!(tab["total"], 3, "{tab}");
        assert_eq!(
            tab["entries"][0]["sql"], "SELECT id FROM users WHERE id = 1",
            "{tab}"
        );
        // The other value is still untouched in the store.
        assert_eq!(stored(&host).len(), 2, "nothing was deleted");
    }

    // -----------------------------------------------------------------------
    // Lane W47: the Auto save rows
    // -----------------------------------------------------------------------

    #[test]
    fn auto_save_switch_decides_whether_a_snapshot_is_written() {
        // Off is the default the SQL Log page declares. Before lane W47 listing
        // the tab saved no matter what the row said, which is why turning it off
        // changed nothing observable.
        let (host, _guard) = test_host();
        set_log_text(MIXED_LOG);
        handle_panel_message(&host, "{\"op\":\"history-list\"}").unwrap();
        assert!(
            listed_names(&host).is_empty(),
            "off writes nothing: {:?}",
            listed_names(&host)
        );
        assert_eq!(state_of(&host)["tabs"]["history"]["total"], json!(0));

        // On: the same listing now leaves one snapshot behind.
        auto_save_on(&host);
        handle_panel_message(&host, "{\"op\":\"history-list\"}").unwrap();
        assert_eq!(
            listed_names(&host).len(),
            1,
            "on saves the buffer: {:?}",
            listed_names(&host)
        );

        // And back off: refreshing the tab does not add a second file, even
        // though the buffer changed (the gate sits in front of every save).
        host.set_setting("log.autoSaveEnabled", "false");
        set_log_text("Preparing: SELECT 1 FROM dual\nParameters: \n");
        handle_panel_message(&host, "{\"op\":\"history-refresh\"}").unwrap();
        assert_eq!(
            listed_names(&host).len(),
            1,
            "off again, so the new buffer is not saved: {:?}",
            listed_names(&host)
        );
    }

    #[test]
    fn auto_save_max_files_trims_the_history_list() {
        let (host, _guard) = test_host();
        auto_save_on(&host);
        // One snapshot per distinct buffer; three buffers, retention 2.
        for sql in [
            "SELECT 1 FROM dual",
            "SELECT 2 FROM dual",
            "SELECT 3 FROM dual",
        ] {
            set_log_text(&format!("Preparing: {sql}\nParameters: \n"));
            handle_panel_message(&host, "{\"op\":\"history-list\"}").unwrap();
        }
        assert_eq!(listed_names(&host).len(), 3, "below the default retention");
        host.set_setting("log.autoSaveMaxFiles", "2");
        set_log_text("Preparing: SELECT 4 FROM dual\nParameters: \n");
        handle_panel_message(&host, "{\"op\":\"history-list\"}").unwrap();
        assert_eq!(
            listed_names(&host).len(),
            2,
            "the row decides how many are kept"
        );
        // 0 keeps one: a tab that can show nothing is not a state the page has.
        host.set_setting("log.autoSaveMaxFiles", "0");
        set_log_text("Preparing: SELECT 5 FROM dual\nParameters: \n");
        handle_panel_message(&host, "{\"op\":\"history-list\"}").unwrap();
        assert_eq!(retention_limit(), 1);
        assert_eq!(listed_names(&host).len(), 1);
    }

    #[test]
    fn auto_save_file_name_pattern_names_the_snapshot() {
        let (host, _guard) = test_host();
        auto_save_on(&host);
        set_log_text(MIXED_LOG);
        // The declared default, with its `$yyyy-MM-dd$` token expanded.
        handle_panel_message(&host, "{\"op\":\"history-list\"}").unwrap();
        let names = listed_names(&host);
        assert_eq!(names.len(), 1, "{names:?}");
        let name = &names[0];
        assert!(
            name.starts_with("sql-history-") && name.ends_with(".sql"),
            "the default pattern's shape: {name}"
        );
        assert!(
            name.trim_start_matches("sql-history-")
                .trim_end_matches(".sql")
                .split('-')
                .all(|part| part.len() == 2 || part.len() == 4),
            "the date tokens were expanded: {name}"
        );

        // A different pattern names the next snapshot differently. String
        // settings are stored as JSON (quotes included), and the pattern is
        // assembled from pieces so its `$…$` tokens stay readable here.
        let custom = ["snap-", "$", "yyyy", "$", "-", "$", "MM", "$", ".log"].concat();
        host.set_setting("log.autoSaveFileNamePattern", &format!("\"{custom}\""));
        set_log_text("Preparing: SELECT 7 FROM dual\nParameters: \n");
        handle_panel_message(&host, "{\"op\":\"history-list\"}").unwrap();
        let names = listed_names(&host);
        let newest = names.first().expect("the new snapshot");
        assert!(
            newest.starts_with("snap-") && newest.ends_with(".log"),
            "the row's own pattern: {newest} (all: {names:?})"
        );
        assert_eq!(
            newest
                .trim_start_matches("snap-")
                .trim_end_matches(".log")
                .len(),
            7,
            "yyyy-MM is 7 characters: {newest}"
        );

        // A blank pattern is not a nameless snapshot: the built-in name returns.
        host.set_setting("log.autoSaveFileNamePattern", "\"\"");
        set_log_text("Preparing: SELECT 8 FROM dual\nParameters: \n");
        handle_panel_message(&host, "{\"op\":\"history-list\"}").unwrap();
        assert!(
            listed_names(&host)
                .iter()
                .any(|name| name.starts_with("sql-log-")),
            "{:?}",
            listed_names(&host)
        );
    }

    #[test]
    fn the_name_pattern_expands_date_tokens_and_stays_a_file_name() {
        // 2024-05-06 07:08:09 UTC, a stamp whose parts are all distinct so a
        // swapped token shows up as a wrong digit.
        let ms = 1_714_979_289_000;
        let parts = |pattern: &str| expand_name_pattern(pattern, ms);
        assert_eq!(
            parts("sql-history-$yyyy-MM-dd$.sql"),
            "sql-history-2024-05-06.sql"
        );
        assert_eq!(parts("$yyyyMMdd-HHmmss$.log"), "20240506-070809.log");
        assert_eq!(parts("plain.sql"), "plain.sql", "no token, no change");
        assert_eq!(parts("a$b$c"), "abc", "an unknown token stays as written");
        assert_eq!(parts("tail$"), "tail$", "an unclosed `$` is not swallowed");
        assert_eq!(
            parts("$yyyy$/$MM$/x.sql"),
            "2024-05-x.sql",
            "the name is not a path: separators become `-`"
        );
        assert_eq!(parts(""), "");
    }

    // -----------------------------------------------------------------------
    // Lane W49: `history-jump-java` / `history-jump-xml`
    // -----------------------------------------------------------------------
    // Both ops leaned on `reveal_*_source`, which returned `Ok(())` for a line
    // with no source and for an unknown index entry alike: the click was
    // invisible on a real IDE. These pin the two directions per op — the jump
    // really opens the target, and a miss really says something the user sees.

    const MAPPER_JAVA: &str = "/project/src/main/java/com/example/myapp/mapper/UserMapper.java";
    const MAPPER_XML: &str = "/project/src/main/resources/mapper/UserMapper.xml";

    /// The Output channel text — the only surface a failed jump has.
    fn output_of(host: &openidea_plugin::mock::MockHost) -> String {
        host.output()
            .get(crate::commands::common::CHANNEL)
            .cloned()
            .unwrap_or_default()
    }

    /// Saves the current buffer as one snapshot (the auto-saver must be on),
    /// opens it at the entries level, and returns the line of the first
    /// statement whose SQL contains `needle`.
    fn open_snapshot_entry(host: &openidea_plugin::mock::MockHost, needle: &str) -> u64 {
        handle_panel_message(host, "{\"op\":\"history-list\"}").unwrap();
        let id = state_of(host)["tabs"]["history"]["files"][0]["id"]
            .as_str()
            .expect("the saved snapshot")
            .to_string();
        handle_panel_message(
            host,
            &format!("{{\"op\":\"history-open-file\",\"id\":\"{id}\"}}"),
        )
        .unwrap();
        state_of(host)["tabs"]["history"]["entries"]
            .as_array()
            .expect("entries")
            .iter()
            .find(|entry| {
                entry["sql"]
                    .as_str()
                    .is_some_and(|sql| sql.contains(needle))
            })
            .and_then(|entry| entry["line"].as_u64())
            .expect("an entry with that statement")
    }

    #[test]
    fn history_jump_java_opens_the_unique_method_at_its_line() {
        let (host, _guard) = test_host();
        auto_save_on(&host);
        crate::indexer::index_source(MAPPER_JAVA, USER_MAPPER_JAVA);
        set_log_text(SOURCED_LOG);
        let line = open_snapshot_entry(&host, "FROM users");
        handle_panel_message(
            &host,
            &format!("{{\"op\":\"history-jump-java\",\"line\":{line}}}"),
        )
        .unwrap();
        assert_eq!(
            host.opened_locations(),
            vec![(MAPPER_JAVA.to_string(), 3, 0)],
            "0-based line 3 is selectById"
        );
        assert!(
            !output_of(&host).contains("无法跳转"),
            "a successful jump stays silent: {}",
            output_of(&host)
        );
    }

    #[test]
    fn history_jump_java_reads_an_unfed_method_from_disk() {
        // The state a restart leaves: the host fed nothing to the indexer while
        // the interface is on disk. The click reads it and jumps (lane P28).
        let (host, _guard) = test_host();
        auto_save_on(&host);
        host.add_file(MAPPER_JAVA, USER_MAPPER_JAVA);
        set_log_text(FULL_SOURCED_LOG);
        assert_eq!(
            crate::indexer::index_stats().java_files,
            0,
            "the premise: nothing is indexed before the click"
        );
        let line = open_snapshot_entry(&host, "FROM users");
        handle_panel_message(
            &host,
            &format!("{{\"op\":\"history-jump-java\",\"line\":{line}}}"),
        )
        .unwrap();
        assert_eq!(
            host.opened_locations(),
            vec![(MAPPER_JAVA.to_string(), 3, 0)],
            "the interface was read from disk and the jump landed on the method"
        );
        assert!(
            !output_of(&host).contains("无法跳转"),
            "a jump that lands says nothing: {}",
            output_of(&host)
        );
        assert_eq!(
            crate::indexer::index_stats().java_files,
            1,
            "and it stays indexed, so the next click is a plain lookup"
        );
    }

    #[test]
    fn history_jump_java_reports_a_line_without_a_source() {
        // `MIXED_LOG` names no `class#method`, so there is nothing to look up;
        // this used to do nothing at all.
        let (host, _guard) = test_host();
        host.set_locale("zh-CN");
        auto_save_on(&host);
        set_log_text(MIXED_LOG);
        let line = open_snapshot_entry(&host, "FROM users");
        handle_panel_message(
            &host,
            &format!("{{\"op\":\"history-jump-java\",\"line\":{line}}}"),
        )
        .unwrap();
        let out = output_of(&host);
        assert!(
            out.contains("无法跳转：这条日志没有类名#方法信息"),
            "the miss is stated: {out}"
        );
        assert!(out.contains("view.logs.history.jump.no_source"), "{out}");
        assert!(host.opened_locations().is_empty(), "nothing to open");
    }

    #[test]
    fn history_jump_java_reports_a_source_the_index_does_not_hold() {
        // The line names `UserMapper#selectById`, but nothing is indexed for it.
        let (host, _guard) = test_host();
        host.set_locale("zh-CN");
        auto_save_on(&host);
        set_log_text(SOURCED_LOG);
        let line = open_snapshot_entry(&host, "FROM users");
        handle_panel_message(
            &host,
            &format!("{{\"op\":\"history-jump-java\",\"line\":{line}}}"),
        )
        .unwrap();
        let out = output_of(&host);
        assert!(out.contains("无法跳转"), "{out}");
        assert!(out.contains("工程索引里找不到"), "{out}");
        assert!(
            out.contains("UserMapper#selectById"),
            "the logger's class is named: {out}"
        );
        assert!(out.contains("view.logs.history.jump.not_indexed"), "{out}");
        assert!(host.opened_locations().is_empty());
    }

    #[test]
    fn history_jump_xml_opens_the_unique_mapper_statement() {
        let (host, _guard) = test_host();
        auto_save_on(&host);
        crate::indexer::index_source(MAPPER_XML, USER_MAPPER_XML);
        set_log_text(SOURCED_LOG);
        let line = open_snapshot_entry(&host, "FROM users");
        handle_panel_message(
            &host,
            &format!("{{\"op\":\"history-jump-xml\",\"line\":{line}}}"),
        )
        .unwrap();
        assert_eq!(
            host.opened_locations(),
            vec![(MAPPER_XML.to_string(), 1, 0)],
            "0-based line 1 is the select tag"
        );
        assert!(
            !output_of(&host).contains("无法跳转"),
            "a successful jump stays silent: {}",
            output_of(&host)
        );
    }

    #[test]
    fn history_jump_xml_reads_an_unfed_mapper_from_disk() {
        // The same restart state on the XML side (lane P28).
        let (host, _guard) = test_host();
        auto_save_on(&host);
        host.add_file(MAPPER_XML, USER_MAPPER_XML);
        set_log_text(FULL_SOURCED_LOG);
        assert_eq!(
            crate::indexer::index_stats().xml_files,
            0,
            "the premise: nothing is indexed before the click"
        );
        let line = open_snapshot_entry(&host, "FROM users");
        handle_panel_message(
            &host,
            &format!("{{\"op\":\"history-jump-xml\",\"line\":{line}}}"),
        )
        .unwrap();
        assert_eq!(
            host.opened_locations(),
            vec![(MAPPER_XML.to_string(), 1, 0)],
            "the mapper XML was read from disk and the jump landed on the statement"
        );
        assert!(
            !output_of(&host).contains("无法跳转"),
            "a jump that lands says nothing: {}",
            output_of(&host)
        );
        assert_eq!(
            crate::indexer::index_stats().xml_files,
            1,
            "and it stays indexed"
        );
    }

    #[test]
    fn history_jump_xml_reports_a_line_without_a_source() {
        let (host, _guard) = test_host();
        host.set_locale("zh-CN");
        auto_save_on(&host);
        set_log_text(MIXED_LOG);
        let line = open_snapshot_entry(&host, "FROM users");
        handle_panel_message(
            &host,
            &format!("{{\"op\":\"history-jump-xml\",\"line\":{line}}}"),
        )
        .unwrap();
        let out = output_of(&host);
        assert!(
            out.contains("无法跳转：这条日志没有类名#方法信息"),
            "the miss is stated: {out}"
        );
        assert!(out.contains("view.logs.history.jump.no_source"), "{out}");
        assert!(host.opened_locations().is_empty());
    }

    #[test]
    fn history_jump_xml_reports_a_source_the_index_does_not_hold() {
        // Only the Java side is indexed: the XML jump has nothing to open, and
        // it says so instead of returning `Ok(())`.
        let (host, _guard) = test_host();
        host.set_locale("zh-CN");
        auto_save_on(&host);
        crate::indexer::index_source(
            "/project/src/main/java/com/example/mapper/UserMapper.java",
            USER_MAPPER_JAVA,
        );
        set_log_text(SOURCED_LOG);
        let line = open_snapshot_entry(&host, "FROM users");
        handle_panel_message(
            &host,
            &format!("{{\"op\":\"history-jump-xml\",\"line\":{line}}}"),
        )
        .unwrap();
        let out = output_of(&host);
        assert!(out.contains("无法跳转"), "{out}");
        assert!(out.contains("工程索引里找不到"), "{out}");
        assert!(
            out.contains("UserMapper#selectById"),
            "the logger's class is named: {out}"
        );
        assert!(out.contains("view.logs.history.jump.not_indexed"), "{out}");
        assert!(host.opened_locations().is_empty());
    }

    // -----------------------------------------------------------------------
    // E-13 (T-对齐原版 W3-9): the four history row actions the reference's
    // history list has on top of copy / preview / jump — compare two
    // statements, export the list, copy a timestamp, focus by template.
    // -----------------------------------------------------------------------

    /// Two statements of one template and a third of another, each with a time
    /// and a logger, so a comparison has something to agree and disagree about.
    const HISTORY_ACTIONS_LOG: &str = "\
2026-11-25 21:00:01.001 DEBUG 1 --- [main] c.e.m.mapper.UserMapper.selectById : ==>  Preparing: SELECT id FROM users WHERE id = ?
2026-11-25 21:00:01.002 DEBUG 1 --- [main] c.e.m.mapper.UserMapper.selectById : ==> Parameters: 1(Long)
2026-11-25 21:00:02.001 DEBUG 1 --- [main] c.e.m.mapper.UserMapper.selectById : ==>  Preparing: SELECT id FROM users WHERE id = ?
2026-11-25 21:00:02.002 DEBUG 1 --- [main] c.e.m.mapper.UserMapper.selectById : ==> Parameters: 2(Long)
2026-11-25 21:00:03.001 DEBUG 1 --- [main] c.e.m.mapper.UserMapper.selectById : ==>  Preparing: DELETE FROM users WHERE id = ?
2026-11-25 21:00:03.002 DEBUG 1 --- [main] c.e.m.mapper.UserMapper.selectById : ==> Parameters: 3(Long)
";

    /// Opens the snapshot the log above saves and returns its entries, as the
    /// page reads them.
    fn history_entries(host: &openidea_plugin::mock::MockHost) -> Vec<Value> {
        auto_save_on(host);
        set_log_text(HISTORY_ACTIONS_LOG);
        handle_panel_message(host, "{\"op\":\"history-list\"}").unwrap();
        let id = state_of(host)["tabs"]["history"]["files"][0]["id"]
            .as_str()
            .expect("the saved snapshot")
            .to_string();
        handle_panel_message(
            host,
            &format!("{{\"op\":\"history-open-file\",\"id\":\"{id}\"}}"),
        )
        .unwrap();
        state_of(host)["tabs"]["history"]["entries"]
            .as_array()
            .expect("entries")
            .clone()
    }

    #[test]
    fn history_copy_time_puts_the_rows_own_time_on_the_clipboard() {
        let (host, _guard) = test_host();
        let entries = history_entries(&host);
        let line = entries[0]["line"].as_u64().expect("a line number");
        let time = entries[0]["time"].as_str().expect("a time").to_string();
        assert_ne!(time, "-", "the fixture states its own time");
        handle_panel_message(
            &host,
            &format!("{{\"op\":\"history-copy-time\",\"line\":{line}}}"),
        )
        .unwrap();
        assert_eq!(host.clipboard().as_deref(), Some(time.as_str()));
    }

    #[test]
    fn history_compare_pairs_the_clicked_row_with_the_previewed_one() {
        let (host, _guard) = test_host();
        let entries = history_entries(&host);
        assert_eq!(entries.len(), 3, "{entries:?}");
        let select = entries
            .iter()
            .find(|entry| {
                entry["sql"]
                    .as_str()
                    .is_some_and(|sql| sql.contains("SELECT"))
            })
            .and_then(|entry| entry["line"].as_u64())
            .expect("a SELECT");
        let other_select = entries
            .iter()
            .filter(|entry| {
                entry["sql"]
                    .as_str()
                    .is_some_and(|sql| sql.contains("SELECT"))
            })
            .nth(1)
            .and_then(|entry| entry["line"].as_u64())
            .expect("a second SELECT");
        let delete = entries
            .iter()
            .find(|entry| {
                entry["sql"]
                    .as_str()
                    .is_some_and(|sql| sql.contains("DELETE"))
            })
            .and_then(|entry| entry["line"].as_u64())
            .expect("a DELETE");

        // The first click picks the anchor: it becomes the previewed row and
        // nothing is compared yet.
        handle_panel_message(
            &host,
            &format!("{{\"op\":\"history-compare\",\"line\":{select}}}"),
        )
        .unwrap();
        let tab = state_of(&host)["tabs"]["history"].clone();
        assert_eq!(tab["previewLine"], json!(select), "{tab}");
        assert_eq!(tab["compare"], Value::Null, "{tab}");

        // The second click compares: same template, stated as such.
        handle_panel_message(
            &host,
            &format!("{{\"op\":\"history-compare\",\"line\":{other_select}}}"),
        )
        .unwrap();
        let tab = state_of(&host)["tabs"]["history"].clone();
        let compare = tab["compare"].clone();
        assert_eq!(compare["left"], json!(select), "{compare}");
        assert_eq!(compare["right"], json!(other_select), "{compare}");
        assert_eq!(compare["sameTemplate"], json!(true), "{compare}");
        assert!(
            compare["leftSql"]
                .as_str()
                .is_some_and(|sql| sql.contains("SELECT id FROM users")),
            "{compare}"
        );

        // A different statement compares as different — the one fact the
        // comparison is opened for.
        handle_panel_message(
            &host,
            &format!("{{\"op\":\"history-compare\",\"line\":{delete}}}"),
        )
        .unwrap();
        let compare = state_of(&host)["tabs"]["history"]["compare"].clone();
        assert_eq!(compare["right"], json!(delete), "{compare}");
        assert_eq!(compare["sameTemplate"], json!(false), "{compare}");
    }

    #[test]
    fn history_focus_template_narrows_the_list_and_clears_on_a_second_click() {
        let (host, _guard) = test_host();
        let entries = history_entries(&host);
        let select = entries
            .iter()
            .find(|entry| {
                entry["sql"]
                    .as_str()
                    .is_some_and(|sql| sql.contains("SELECT"))
            })
            .and_then(|entry| entry["line"].as_u64())
            .expect("a SELECT");
        handle_panel_message(
            &host,
            &format!("{{\"op\":\"history-focus-template\",\"line\":{select}}}"),
        )
        .unwrap();
        let tab = state_of(&host)["tabs"]["history"].clone();
        assert!(
            tab["focusTemplate"]
                .as_str()
                .is_some_and(|template| template.contains("SELECT id FROM users WHERE id = ?")),
            "{tab}"
        );
        let shown = tab["entries"].as_array().unwrap();
        assert_eq!(
            shown.len(),
            2,
            "only the two SELECTs share the template: {tab}"
        );
        assert!(
            shown.iter().all(|entry| entry["sql"]
                .as_str()
                .is_some_and(|sql| sql.contains("SELECT"))),
            "{shown:?}"
        );
        // The tab keeps every entry: dropping the focus needs no re-read.
        assert_eq!(tab["total"], json!(3), "{tab}");

        // Clicking the same row again clears the focus, like the list's chips.
        handle_panel_message(
            &host,
            &format!("{{\"op\":\"history-focus-template\",\"line\":{select}}}"),
        )
        .unwrap();
        let tab = state_of(&host)["tabs"]["history"].clone();
        assert_eq!(tab["focusTemplate"], Value::Null, "{tab}");
        assert_eq!(tab["entries"].as_array().unwrap().len(), 3, "{tab}");
    }

    #[test]
    fn history_export_hands_the_page_a_file_of_the_listed_statements() {
        let (host, _guard) = test_host();
        let entries = history_entries(&host);
        let first_sql = entries[0]["sql"].as_str().expect("a statement").to_string();
        handle_panel_message(&host, "{\"op\":\"history-export\",\"format\":\"csv\"}").unwrap();
        let file = state_of(&host)["exportFile"].clone();
        assert_eq!(file["format"], "csv", "{file}");
        assert_eq!(file["rows"], json!(3), "{file}");
        assert!(
            file["name"]
                .as_str()
                .is_some_and(|name| name.starts_with("sqlv-history-") && name.ends_with(".csv")),
            "{file}"
        );
        let text = file["text"].as_str().expect("the file text");
        assert!(text.starts_with("time,duration_ms,source,sql\n"), "{text}");
        assert_eq!(text.lines().count(), 4, "{text}");
        assert!(text.contains(&first_sql), "{text}");
        assert!(text.contains("2026-11-25 21:00:01.001"), "{text}");
        assert!(
            text.contains("c.e.m.mapper.UserMapper#selectById"),
            "{text}"
        );

        // TSV and TXT are the other two shapes, and an unknown token is SQL.
        handle_panel_message(&host, "{\"op\":\"history-export\",\"format\":\"tsv\"}").unwrap();
        let file = state_of(&host)["exportFile"].clone();
        assert!(
            file["text"]
                .as_str()
                .is_some_and(|text| text.starts_with("time\tduration_ms\tsource\tsql\n")),
            "{file}"
        );
        handle_panel_message(&host, "{\"op\":\"history-export\",\"format\":\"txt\"}").unwrap();
        let file = state_of(&host)["exportFile"].clone();
        assert!(
            file["text"]
                .as_str()
                .is_some_and(|text| text.starts_with("-- === SQL #1 ===\n-- time: ")),
            "{file}"
        );
        handle_panel_message(&host, "{\"op\":\"history-export\",\"format\":\"nope\"}").unwrap();
        assert_eq!(state_of(&host)["exportFile"]["format"], "sql");
    }

    // -----------------------------------------------------------------------
    // E-14 / E-15 (T-对齐原版 W3-13): the history search's two switches plus
    // `#line`, and the throttled snapshot the panel writes while capture runs.
    // -----------------------------------------------------------------------

    /// The history search is the list's own search: a regular expression, a
    /// case switch, and `#123` as a line number.
    #[test]
    fn the_history_search_takes_regex_case_and_a_line_number() {
        let (host, _guard) = test_host();
        let entries = history_entries(&host);
        let select_line = entries
            .iter()
            .find(|entry| {
                entry["sql"]
                    .as_str()
                    .is_some_and(|sql| sql.contains("SELECT"))
            })
            .and_then(|entry| entry["line"].as_u64())
            .expect("a SELECT");

        // `SELECT.*FROM` is a shape no substring search could express: the two
        // SELECTs match, the DELETE does not.
        handle_panel_message(
            &host,
            "{\"op\":\"history\",\"keyword\":\"SELECT.*FROM\",\"regex\":true}",
        )
        .unwrap();
        let tab = state_of(&host)["tabs"]["history"].clone();
        assert_eq!(tab["regex"], json!(true), "{tab}");
        assert_eq!(tab["total"], json!(2), "{tab}");

        // Case matters only when the switch says so. `WHERE` is written in
        // upper case in all three statements, so a case-sensitive `where`
        // matches none of them and a case-insensitive one matches all three.
        handle_panel_message(&host, "{\"op\":\"history\",\"keyword\":\"where\"}").unwrap();
        assert_eq!(state_of(&host)["tabs"]["history"]["total"], json!(3));
        handle_panel_message(
            &host,
            "{\"op\":\"history\",\"keyword\":\"where\",\"match_case\":true}",
        )
        .unwrap();
        let tab = state_of(&host)["tabs"]["history"].clone();
        assert_eq!(tab["matchCase"], json!(true), "{tab}");
        assert_eq!(tab["total"], json!(0), "{tab}");
        handle_panel_message(
            &host,
            "{\"op\":\"history\",\"keyword\":\"WHERE\",\"match_case\":true}",
        )
        .unwrap();
        assert_eq!(state_of(&host)["tabs"]["history"]["total"], json!(3));

        // A regular expression that does not compile matches nothing instead of
        // taking the tab down.
        handle_panel_message(
            &host,
            "{\"op\":\"history\",\"keyword\":\"SELECT(((\",\"regex\":true}",
        )
        .unwrap();
        assert_eq!(state_of(&host)["tabs"]["history"]["total"], json!(0));

        // `#123` is a line number, not a keyword.
        handle_panel_message(
            &host,
            &format!("{{\"op\":\"history\",\"keyword\":\"#{select_line}\"}}"),
        )
        .unwrap();
        let tab = state_of(&host)["tabs"]["history"].clone();
        assert_eq!(tab["total"], json!(1), "{tab}");
        assert_eq!(tab["entries"][0]["line"], json!(select_line), "{tab}");

        // The switches are part of the tab, so a refresh keeps them.
        handle_panel_message(
            &host,
            "{\"op\":\"history\",\"keyword\":\"SELECT.*FROM\",\"regex\":true}",
        )
        .unwrap();
        handle_panel_message(&host, "{\"op\":\"history-refresh\"}").unwrap();
        let tab = state_of(&host)["tabs"]["history"].clone();
        assert_eq!(tab["total"], json!(2), "the refresh kept the regex: {tab}");
    }

    /// E-15: the snapshot is written while capture runs, without the history tab
    /// ever being opened — and no more than once per throttle window.
    #[test]
    fn the_throttled_tick_saves_without_the_history_tab_being_opened() {
        let (host, _guard) = test_host();
        auto_save_on(&host);
        set_log_text(SOURCED_LOG);
        // Nothing has listed the history tab; the push is the only writer.
        handle_panel_message(&host, "{\"op\":\"ready\"}").unwrap();
        assert_eq!(
            list_history_files().files.len(),
            1,
            "the state push saved the buffer"
        );

        // A second push inside the throttle window writes nothing, even though
        // the buffer moved: the window is 20 s and a test runs in milliseconds.
        set_log_text(HISTORY_ACTIONS_LOG);
        handle_panel_message(&host, "{\"op\":\"ready\"}").unwrap();
        assert_eq!(
            list_history_files().files.len(),
            1,
            "the second push stayed inside the throttle window"
        );

        // With auto-save off nothing is written at all, however long the panel
        // runs (the tick is one settings read in that case).
        host.set_setting("log.autoSaveEnabled", "false");
        super::auto_save_tick();
        assert_eq!(list_history_files().files.len(), 1);
    }

    /// The template is literal-parameterised and whitespace-normalised, so two
    /// statements that differ only in their parameters compare as one structure.
    #[test]
    fn the_structure_template_ignores_literals_and_whitespace() {
        assert_eq!(
            template_of("SELECT  id FROM users\n  WHERE id = 42 AND name = 'a'"),
            template_of("SELECT id FROM users WHERE id = 7 AND name = 'bb'")
        );
        assert_ne!(
            template_of("SELECT id FROM users WHERE id = 1"),
            template_of("DELETE FROM users WHERE id = 1")
        );
        assert_eq!(
            template_of("SELECT * FROM t WHERE id = 1;"),
            template_of("SELECT * FROM t WHERE id = 2")
        );
    }
}
