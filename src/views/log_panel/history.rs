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
//! Snapshots an older build wrote stored the raw text and re-parsed it on open.
//! [`list_history_files`] handles them once, in place: a real log is migrated to
//! the statement shape, and a source file is hidden — never silently deleted,
//! and stated in the tab's status line (`skipped`).

use std::hash::{Hash, Hasher};
use std::sync::{Mutex, MutexGuard, OnceLock};

use openidea_plugin::{Error, Invocation, host};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::commands::common;
use crate::core::log::source_file;
use crate::core::log::{LogAnalysis, LogSources, SourceRef, parse_with_sources};
use crate::i18n::t;
use crate::indexer;

use super::logs::try_open;
use super::rows::{locate_java_source, locate_xml_source};
use super::state::{ensure_parsed, parse_options, store};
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

/// The first level, plus the snapshots the read-side gate hid.
#[derive(Debug, Clone, Default, PartialEq)]
struct HistoryListing {
    files: Vec<HistoryFile>,
    /// Snapshots an older build wrote from a source file. They stay in storage
    /// (nothing is deleted behind the user's back) but are never listed, so the
    /// page cannot show a Java method body as a statement again. The count
    /// reaches the user through the tab's `skipped` field.
    skipped: usize,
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
    /// History files hidden by the read-side gate ([`HistoryListing::skipped`]).
    skipped: usize,
    /// Quick preview under the list (the reference's docked preview toggle).
    preview: bool,
    preview_line: Option<usize>,
    /// Whether a keyword has been applied at this level.
    ran: bool,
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
/// The one shape that still carries `text` is a snapshot an **older build** wrote
/// (it stored the raw buffer and re-parsed it); [`list_history_files`] migrates
/// those and hides the ones whose text was a source file.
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
    /// The raw log text — **only** on snapshots an older build wrote. Read once
    /// to migrate them; this build never writes it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    text: Option<String>,
}

impl HistorySnapshot {
    /// True when the snapshot is in the current shape (rendered statements).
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
    let entries: Vec<Value> = tab
        .entries
        .iter()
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
        // Snapshots an older build wrote from a source file: hidden (not
        // deleted), and stated in the list's status line so their absence is
        // explained rather than mysterious.
        "skipped": tab.skipped,
        "preview": tab.preview,
        "previewLine": tab.preview_line,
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
        text: None,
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

/// The first level: every snapshot, with the older-shape ones gated.
///
/// A snapshot an older build wrote stored the raw buffer instead of statements,
/// so this is the one place that still parses — **once**, to migrate it. Two
/// outcomes:
///
/// - its text is a real log → the statements are written back at the same key in
///   the current shape, and the file is listed (its history survives the upgrade;
///   from then on it opens without the parser);
/// - its text is a source file, or holds no statement → it is **hidden**, not
///   deleted (`HistoryListing::skipped`), so no `.java` method body can come back
///   as a "statement" and nothing is removed from the user's store behind their
///   back.
fn list_history_files() -> HistoryListing {
    let prefix = history_prefix();
    let mut listing = HistoryListing::default();
    // One settings read for every migration in this pass.
    let mut options: Option<crate::core::log::ParseOptions> = None;
    for key in host::storage::keys(&prefix).unwrap_or_default() {
        let Some(id) = key.strip_prefix(&prefix).map(str::to_string) else {
            continue;
        };
        let Some(encoded) = host::storage::get(&key).ok().flatten() else {
            continue;
        };
        let Ok(mut snapshot) = serde_json::from_str::<HistorySnapshot>(&encoded) else {
            continue;
        };
        if !snapshot.is_current() {
            let options = options.get_or_insert_with(parse_options);
            if !migrate_snapshot(&key, &mut snapshot, options) {
                listing.skipped += 1;
                continue;
            }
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

/// Rewrites an older snapshot in the current shape, at its own key.
///
/// `false` means "the text is a source file", "the text holds no statement" or
/// "the store refused the write"; either way the caller hides the file, because a
/// snapshot that cannot be opened must not sit in the list. Nothing is deleted:
/// the hidden key stays where it was, so a user's real history is never dropped
/// as a side effect of an upgrade.
fn migrate_snapshot(
    key: &str,
    snapshot: &mut HistorySnapshot,
    options: &crate::core::log::ParseOptions,
) -> bool {
    // Scoped so the borrow of `snapshot.text` ends before the snapshot itself is
    // replaced below; the parse result owns its data.
    let parsed = {
        let Some(text) = snapshot
            .text
            .as_deref()
            .filter(|text| !source_file::looks_like_source_text(text))
        else {
            return false;
        };
        parse_with_sources(text, options)
    };
    let entries = stored_entries(&parsed.analysis, &parsed.sources);
    if entries.is_empty() {
        return false;
    }
    let count = parsed
        .analysis
        .entries
        .iter()
        .filter(|entry| entry.has_sql())
        .count();
    let migrated = HistorySnapshot {
        name: snapshot.name.clone(),
        saved: snapshot.saved.clone(),
        bytes: snapshot.bytes,
        count,
        entries,
        text: None,
    };
    let Ok(encoded) = serde_json::to_string(&migrated) else {
        return false;
    };
    if host::storage::set(key, &encoded).is_err() {
        return false;
    }
    *snapshot = migrated;
    true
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
    let key = format!("{}{id}", history_prefix());
    let Some(encoded) = host::storage::get(&key).ok().flatten() else {
        return false;
    };
    let Ok(snapshot) = serde_json::from_str::<HistorySnapshot>(&encoded) else {
        return false;
    };
    // The snapshot holds the statements the panel had rendered: opening is a
    // read, not a parse. A snapshot with none (an older build's source file, or
    // a text with no statement) has nothing to open — and must not fall back to
    // the parser, which is what used to resurrect the Java text.
    if !snapshot.is_current() {
        return false;
    }
    let (entries, total, truncated) = build_history_entries(&snapshot, keyword);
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
        skipped: listing.skipped,
        preview: state.history.preview,
        preview_line: None,
        ran: !keyword.trim().is_empty(),
    };
    true
}

fn build_history_entries(
    snapshot: &HistorySnapshot,
    keyword: &str,
) -> (Vec<HistoryEntry>, usize, bool) {
    let keyword = keyword.trim().to_lowercase();
    // `render.truncateSql`: read once for the whole list, not per entry, and
    // applied here rather than stored, so changing the setting reshapes the
    // rows of the files already saved.
    let budget = sql_display_chars();
    let mut out = Vec::new();
    let mut total = 0usize;
    for stored in &snapshot.entries {
        if !keyword.is_empty() {
            let haystack = format!(
                "{}\n{}\n{}",
                stored.sql.to_lowercase(),
                stored.location.to_lowercase(),
                stored
                    .source
                    .as_ref()
                    .map(|value| value.key().to_lowercase())
                    .unwrap_or_default()
            );
            if !haystack.contains(&keyword) {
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
            let folded = keyword.to_lowercase();
            let files: Vec<HistoryFile> = if folded.is_empty() {
                listing.files
            } else {
                listing
                    .files
                    .into_iter()
                    .filter(|file| file.name.to_lowercase().contains(&folded))
                    .collect()
            };
            let total = files.len();
            let mut state = store();
            state.history.files = files;
            state.history.total = total;
            state.history.skipped = listing.skipped;
        }
        HistoryLevel::Entries => filter_history(&keyword),
    }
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
            skipped: listing.skipped,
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
        state.history.skipped = listing.skipped;
    } else {
        let keyword = store().history.keyword.clone();
        filter_history(&keyword);
    }
    let _ = push_state();
    Ok(())
}

/// `history`: filters the files (level 1) or the statements (level 2).
pub(super) fn run(message: &Value) -> Result<(), Error> {
    let keyword = message.get("keyword").and_then(Value::as_str).unwrap_or("");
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

    /// Writes a snapshot in the shape **an older build** wrote: the raw text and
    /// no statements.
    fn store_legacy(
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
    fn an_older_snapshots_source_file_is_hidden_counted_and_kept() {
        // What the user's machine really holds: `UserServiceImpl.java.log` saved
        // by an older build. It must not be listed as a history file, must not be
        // deletable by accident, and its absence must be stated.
        let (host, _guard) = test_host();
        host.set_locale("zh-CN");
        // One panel message sets this project's storage scope.
        handle_panel_message(&host, "{\"op\":\"history-list\"}").unwrap();
        store_legacy(
            &host,
            "00000001",
            "UserServiceImpl.java.log",
            crate::core::log::source_file::SERVICE_IMPL_FIXTURE,
            19,
        );
        // A business log with no statement in it is hidden by the same gate.
        store_legacy(
            &host,
            "00000002",
            "business.log",
            "nothing to see here\n",
            0,
        );

        handle_panel_message(&host, "{\"op\":\"history-list\"}").unwrap();
        let tab = state_of(&host)["tabs"]["history"].clone();
        assert_eq!(tab["level"], "files", "{tab}");
        assert!(
            tab["files"].as_array().unwrap().is_empty(),
            "no Java source is listed as a history file: {tab}"
        );
        assert_eq!(tab["total"], 0);
        assert_eq!(tab["skipped"], 2, "both are accounted for: {tab}");
        // The sentence the page shows with the count.
        let label = state_of(&host)["labels"]["tabHistorySkipped"]
            .as_str()
            .expect("the label")
            .to_string();
        assert!(label.contains("已跳过 {n} 个无效历史文件"), "{label}");

        // Nothing was deleted behind the user's back.
        assert_eq!(stored(&host).len(), 2, "the keys are still there");
        // And the file cannot be opened into a list of Java "statements".
        handle_panel_message(&host, "{\"op\":\"history-open-file\",\"id\":\"00000001\"}").unwrap();
        let tab = state_of(&host)["tabs"]["history"].clone();
        assert_eq!(tab["level"], "files", "still the files level: {tab}");
    }

    #[test]
    fn an_older_snapshots_real_log_is_migrated_and_still_opens() {
        // The other half of the upgrade: a genuine console log an older build
        // saved keeps working. It is parsed once, here, and written back in the
        // statement shape — from then on opening it is a read.
        let (host, _guard) = test_host();
        handle_panel_message(&host, "{\"op\":\"history-list\"}").unwrap();
        store_legacy(
            &host,
            "00000001",
            "sql-history-2026-12-04.sql",
            MIXED_LOG,
            3,
        );

        handle_panel_message(&host, "{\"op\":\"history-list\"}").unwrap();
        let tab = state_of(&host)["tabs"]["history"].clone();
        assert_eq!(tab["skipped"], 0, "{tab}");
        let files = tab["files"].as_array().unwrap();
        assert_eq!(files.len(), 1, "{tab}");
        assert_eq!(files[0]["count"], 3, "{tab}");
        assert_eq!(files[0]["name"], "sql-history-2026-12-04.sql");

        // The key was rewritten in place: statements, no raw text.
        let snapshots = stored(&host);
        assert_eq!(snapshots.len(), 1, "same key, no duplicate: {snapshots:?}");
        assert!(
            snapshots[0].1.get("text").is_none(),
            "migrated, not re-saved as text: {}",
            snapshots[0].1
        );
        assert_eq!(
            snapshots[0].1["entries"].as_array().unwrap().len(),
            3,
            "{}",
            snapshots[0].1
        );

        // And it opens with the rendered statements.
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
}
