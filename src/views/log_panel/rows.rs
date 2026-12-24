//! Row assembly, classification and filtering (lane W2-0).
//!
//! Split out of `views::log_panel` with no behaviour change: the panel row
//! model, `build_rows` / `build_rows_with`, the duplicate and N+1 grouping, the
//! sort orders, and the pure filter matcher.

use std::collections::{BTreeSet, HashMap};
use std::sync::{Mutex, OnceLock};

use openidea_plugin::Invocation;

use crate::core::log::{
    DuplicateGroup, EntryClass, LineSource, LogAnalysis, LogEntry, LogSources, NPlusOneGroup,
    SourceRef,
};
use crate::core::{dialect, format};
use crate::indexer;
use crate::settings;

use super::state::{Filter, SortMode};
use super::suppress;
use super::{format_epoch_ms, format_ms};

// ---------------------------------------------------------------------------
// Model
// ---------------------------------------------------------------------------

/// Panel category of a row: the display axis used for the text/left-bar colours
/// (normal / duplicate / N+1 / slow / error).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum RowCategory {
    Normal,
    Duplicate,
    NPlusOne,
    Slow,
    Error,
}

impl RowCategory {
    /// Stable token used in the push state (`n_plus_one`).
    pub fn token(self) -> &'static str {
        match self {
            RowCategory::Normal => "normal",
            RowCategory::Duplicate => "duplicate",
            RowCategory::NPlusOne => "n_plus_one",
            RowCategory::Slow => "slow",
            RowCategory::Error => "error",
        }
    }
}

/// SQL statement kind, the axis of the "SQL 类型" multi-select filter and the
/// left colour bar. DDL is split into CREATE and DROP so the two filters the
/// reference UI offers stay distinct.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum SqlType {
    Select,
    Insert,
    Update,
    Delete,
    Create,
    Drop,
    Other,
    Error,
}

impl SqlType {
    /// The six kinds the filter offers, in display order.
    pub const FILTERABLE: [SqlType; 6] = [
        SqlType::Select,
        SqlType::Insert,
        SqlType::Update,
        SqlType::Delete,
        SqlType::Create,
        SqlType::Drop,
    ];

    pub fn token(self) -> &'static str {
        match self {
            SqlType::Select => "select",
            SqlType::Insert => "insert",
            SqlType::Update => "update",
            SqlType::Delete => "delete",
            SqlType::Create => "create",
            SqlType::Drop => "drop",
            SqlType::Other => "other",
            SqlType::Error => "error",
        }
    }

    /// Parses a filter token; unknown tokens are ignored (never "matches all").
    pub fn parse(token: &str) -> Option<Self> {
        [
            SqlType::Select,
            SqlType::Insert,
            SqlType::Update,
            SqlType::Delete,
            SqlType::Create,
            SqlType::Drop,
            SqlType::Other,
            SqlType::Error,
        ]
        .into_iter()
        .find(|kind| kind.token() == token)
    }
}

/// The connection facts one captured statement carries (T-SqlLogDbTypeBadge).
///
/// Both fields derive from the agent event's `url` and from nothing else: the
/// reference plugin's row badge is a fact about the connection, so it never
/// falls back to the dialect configured in the settings, never reads the
/// project's `databaseId` and never guesses from the SQL text. The raw URL does
/// not travel — only these two sanitised strings do.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RowBadge {
    /// The full badge string: `方言` or `方言 · 库名@host:port`
    /// ([`crate::core::dialect::jdbc_url::badge_name`]). Empty when the event
    /// carried no usable URL.
    ///
    /// The full string is what is stored and exported; `log.dataSourceBadgeDetail`
    /// is a **display** gate on the page (off by default → the segment before
    /// ` · `), exactly like the reference's `formatDatabaseFragment`.
    pub badge: String,
    /// The URL's rendering dialect name (the `core::dialect` namespace), empty
    /// when the subprotocol does not identify one. The list formatter prefers it
    /// over the configured dialect; the badge above is unaffected.
    pub dialect: String,
}

/// The rest of the capture event's own facts for one row (E-08 / E-19 / E-21).
///
/// Same side channel as [`RowBadge`] and for the same reason: `event → panel
/// text → parser` throws these keys away, they are not part of the log text,
/// and embedding them would pollute the raw text, the exports and the
/// unparsed-line count. They are not facts the parser could ever recover (a
/// console log carries no call stack, no `cands`, no `mk`), so a row without
/// them simply has none.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RowFacts {
    /// `sd` — the agent's call-stack snapshot (`类#方法:行`, newline separated).
    pub stack_digest: Option<String>,
    /// `cands` — the agent's source candidates, in its own order.
    pub source_candidates: Vec<crate::core::log::SourceCandidate>,
    /// `mk` — `{SimpleClass}#{method}` the agent attributed the statement to.
    pub method_key: Option<String>,
    /// `th` — the thread that ran the statement.
    pub thread: Option<String>,
    /// `rt` — the request tag the agent's MDC carried.
    pub request_tag: Option<String>,
    /// `c` — how many same-template events the frame stands for (`≥ 1`).
    pub aggregated: u32,
    /// `sf` + `sl` — the agent's own source position, written `file:line` with
    /// a source-root-relative path (`cn/song/.../SchedulerDemoTask.java:40`)
    /// and a 1-based line. This is what the reference jumps by first
    /// (`EntryJumpResolver.resolve` → `sourceFile` / `sourceLine`); it is a
    /// position, not a class#method, so it is resolved by path rather than
    /// through the Java method index.
    pub source_path: Option<String>,
}

impl RowFacts {
    /// Nothing to say: the frame carried none of the seven keys.
    pub fn is_empty(&self) -> bool {
        self.stack_digest.is_none()
            && self.source_candidates.is_empty()
            && self.method_key.is_none()
            && self.thread.is_none()
            && self.request_tag.is_none()
            && self.aggregated <= 1
            && self.source_path.is_none()
    }

    /// The provenance patch this row's facts contribute: the source the agent's
    /// own facts name (A1), the thread and the request tag, as [`LineSource`]
    /// carries them.
    pub fn line_source(&self) -> LineSource {
        LineSource {
            source: self.derived_source(),
            thread: self.thread.clone(),
            request_tag: self.request_tag.clone(),
            ..LineSource::default()
        }
    }

    /// The class/method the agent's own facts name, or `None` when they name
    /// none (A1).
    ///
    /// This is the enhanced channel's whole provenance: its `event_text` is
    /// `Preparing:` / `Executing:` and carries no logger, so the parser's
    /// `source_of_line` finds nothing and the row's
    /// [`PanelRow::focus_key`] stayed empty for every agent row. The agent does
    /// say where the statement came from, just on the side channel:
    ///
    /// 1. **`cands` first**: the first candidate that states both a class and a
    ///    method. That is the frame the agent read off the *real* call stack
    ///    (`class` is usually the fully qualified name, `method` the Java
    ///    method), which is the reference's `EntryJumpResolver.resolveCandidates`
    ///    order.
    /// 2. **otherwise `mk`**: the `{SimpleClass}#{method}` the agent attributed
    ///    the statement to. No package, so the class name is the simple name it
    ///    wrote (`source_candidates` is gone into `cands`, this is the fallback).
    /// 3. **otherwise nothing**: a candidate with a file but no class or no
    ///    method, and an `sf`/`sl` pair, name a position without naming a
    ///    method — a `SourceRef` built from either would be invented, so both
    ///    yield `None`. The panel's jump items then stay disabled, exactly like
    ///    the reference's menu for an entry whose resolver finds nothing.
    pub fn derived_source(&self) -> Option<SourceRef> {
        self.candidate_source()
            .or_else(|| self.method_key.as_deref().and_then(method_key_source))
    }

    /// The first candidate that states both a class and a method, as a
    /// [`SourceRef`]. A candidate missing either column names no method and is
    /// skipped rather than filling the row with a half-source.
    fn candidate_source(&self) -> Option<SourceRef> {
        self.source_candidates.iter().find_map(|candidate| {
            let class_name = candidate
                .class_name
                .as_deref()
                .map(str::trim)
                .filter(|name| !name.is_empty())?;
            let method = candidate
                .method
                .as_deref()
                .map(str::trim)
                .filter(|name| !name.is_empty())?;
            Some(SourceRef {
                class_name: class_name.to_string(),
                class_simple: simple_class_name(class_name),
                method: method.to_string(),
            })
        })
    }
}

/// A class name's last segment: `com.example.UserMapper` → `UserMapper`, the
/// simple name a Java file declares. A name without a package is its own simple
/// name.
fn simple_class_name(class_name: &str) -> String {
    class_name
        .rsplit('.')
        .next()
        .unwrap_or(class_name)
        .to_string()
}

/// `{Class}#{method}` → the [`SourceRef`] it names (`mk`, the agent's own
/// attribution key).
///
/// The class part is kept **as written**: the agent's `mk` is
/// `{SimpleClass}#{method}` with no package (`StackLocator.simpleMethodKey`), so
/// `class_name` is that simple name and `class_simple` is its last segment
/// anyway — a fully qualified key (a canonical producer, a hand-written event)
/// keeps its package in `class_name` and still yields a simple name, which is
/// what the Java index matches on. A key with no `#`, an empty class or an empty
/// method names nothing and returns `None`.
fn method_key_source(method_key: &str) -> Option<SourceRef> {
    let (class_name, method) = method_key.split_once('#')?;
    let class_name = class_name.trim();
    let method = method.trim();
    if class_name.is_empty() || method.is_empty() {
        return None;
    }
    Some(SourceRef {
        class_name: class_name.to_string(),
        class_simple: simple_class_name(class_name),
        method: method.to_string(),
    })
}

/// Per-statement connection facts, addressable by the entry's `line_no`.
///
/// The capture path is `event → panel text → parser → LogEntry`, and the URL is
/// not part of that text, so the badge rides a side channel instead of being
/// embedded in the log (which would pollute the raw text, the exports and the
/// unparsed-line count). Rows without a URL are simply absent.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RowDb {
    by_line: HashMap<usize, RowBadge>,
    facts: HashMap<usize, RowFacts>,
    /// The lines whose captured frame carries the agent's `ff` mark (A8): the
    /// frame's position is the one the agent **fell back to** after the user's
    /// registered frame-prefix filter blanked the primary position.
    ///
    /// A separate set rather than a [`RowFacts`] field because the mark is not a
    /// text fact like the seven keys: it is a property of the *position*, and the
    /// seven-key patch is also built by callers outside this module. A line with
    /// no entry here simply has no mark — the ordinary case (an older agent, a
    /// console row, a frame the prefix filter never touched).
    frame_fallback: BTreeSet<usize>,
}

impl RowDb {
    /// The connection facts of the statement starting at `line_no`.
    pub fn get(&self, line_no: usize) -> Option<&RowBadge> {
        self.by_line.get(&line_no)
    }

    /// The capture event's seven-key facts of the row at `line_no`.
    pub fn facts(&self, line_no: usize) -> Option<&RowFacts> {
        self.facts.get(&line_no)
    }

    /// Whether the frame at `line_no` is one the agent fell back to (`ff`).
    pub fn frame_fallback(&self, line_no: usize) -> bool {
        self.frame_fallback.contains(&line_no)
    }

    /// Marks the frame at `line_no` as a fallback position (the agent's `ff`).
    pub fn insert_frame_fallback(&mut self, line_no: usize) {
        self.frame_fallback.insert(line_no);
    }

    /// Records the seven-key facts for `line_no` (1-based, the statement's
    /// first line). A patch that states nothing is dropped, so the map only
    /// holds rows that really carry something.
    pub fn insert_facts(&mut self, line_no: usize, facts: RowFacts) {
        if facts.is_empty() {
            return;
        }
        self.facts.insert(line_no, facts);
    }

    /// Records the facts for `line_no` (1-based, the statement's first line).
    pub fn insert(&mut self, line_no: usize, badge: RowBadge) {
        self.by_line.insert(line_no, badge);
    }

    /// Shifts every line number down by `dropped` and forgets the rows that
    /// went with the trimmed head of the buffer.
    ///
    /// The buffer drops whole lines from its head when it exceeds
    /// [`super::state::TEXT_LIMIT_BYTES`]; without this the badges of a long
    /// session would point at the wrong rows (or at nothing) after the first cut.
    pub fn shift(&mut self, dropped: usize) {
        if dropped == 0 {
            return;
        }
        self.by_line = self
            .by_line
            .iter()
            .filter(|(line, _)| **line > dropped)
            .map(|(line, badge)| (line - dropped, badge.clone()))
            .collect();
        // The seven-key facts move with the text for the same reason: they are
        // keyed by the same absolute line numbers.
        self.facts = self
            .facts
            .iter()
            .filter(|(line, _)| **line > dropped)
            .map(|(line, facts)| (line - dropped, facts.clone()))
            .collect();
        // The `ff` marks ride the same absolute line numbers, so they move too.
        self.frame_fallback = self
            .frame_fallback
            .iter()
            .filter(|line| **line > dropped)
            .map(|line| line - dropped)
            .collect();
    }

    pub fn clear(&mut self) {
        self.by_line.clear();
        self.facts.clear();
        self.frame_fallback.clear();
    }

    pub fn is_empty(&self) -> bool {
        self.by_line.is_empty() && self.facts.is_empty() && self.frame_fallback.is_empty()
    }

    pub fn len(&self) -> usize {
        self.by_line.len()
    }

    /// `(line_no, facts)` pairs, in no particular order.
    pub fn iter(&self) -> impl Iterator<Item = (usize, &RowBadge)> {
        self.by_line.iter().map(|(line, badge)| (*line, badge))
    }

    /// `(line_no, seven-key facts)` pairs, in no particular order.
    pub fn facts_iter(&self) -> impl Iterator<Item = (usize, &RowFacts)> {
        self.facts.iter().map(|(line, facts)| (*line, facts))
    }
}

/// One rendered row: a single entry, or the representative of a folded
/// duplicate group.
#[derive(Debug, Clone, PartialEq)]
pub struct PanelRow {
    pub line_no: usize,
    pub timestamp_ms: Option<i64>,
    pub duration_ms: Option<f64>,
    /// Restored SQL; empty for error rows.
    pub sql: String,
    /// Placeholder form (`?` intact) as the source printed it; empty when the
    /// source had none. Suppression rules must match this form too: a rule
    /// pasted from the console's `Preparing:` line is placeholder text, while
    /// [`Self::sql`] has the parameters substituted.
    pub raw_sql: String,
    pub params: Vec<String>,
    pub category: RowCategory,
    pub sql_type: SqlType,
    /// Size of the folded duplicate group (1 when this row is one occurrence).
    pub dedupe_count: usize,
    /// Size of the N+1 group (1 when the row is not part of one).
    pub group_count: usize,
    pub n_plus_one: bool,
    /// The dedupe group's key when the row is the folded representative
    /// (lane L26: the ⨉N badge toggles this group); empty otherwise.
    pub dedupe_key: String,
    /// The N+1 group's template key when the row belongs to one (lane L26:
    /// the ×N badge toggles this group); empty otherwise.
    pub n_plus_one_key: String,
    /// `<== Total:` affected-row count, when the family prints one.
    pub affected_rows: Option<u64>,
    /// Where the row came from: the logger-derived class/method plus the
    /// console thread and correlation id, when the row stated them (lane L28).
    pub source: LineSource,
    /// Original text for error rows (kept when no SQL was recovered).
    pub raw_line: Option<String>,
    /// The target-database badge, full string (`方言` or `方言 · 库名@host:port`),
    /// derived from the agent's `url`; empty when the row's event carried none.
    ///
    /// Empty is "unknown", not "blank": the page draws no badge at all, the way
    /// the reference's `formatDatabaseFragment` returns `null` (`LogEntryRendering.kt:325`).
    pub db: String,
    /// The URL-inferred rendering dialect name; empty when the URL named none,
    /// in which case the formatter falls back to the configured dialect.
    pub dialect: String,
    /// ShardingSphere `Actual SQL:` routing copy folded under the statement
    /// (E-05); empty when the row had none. Read-only: never substituted into
    /// [`Self::sql`].
    pub actual_sql: String,
    /// Call-stack snapshot of the execution that ran the statement (E-08), as
    /// the agent's `sd` wrote it (`类#方法:行`, newline separated, ≤16 frames).
    /// Empty when the row came from a console log or an older agent.
    pub stack_digest: String,
    /// Source-location candidates the agent found (E-21), in its stack order.
    /// Empty for the console channel; the page falls back to them when the
    /// index resolves no `jump_file`.
    pub source_candidates: Vec<crate::core::log::SourceCandidate>,
    /// `{SimpleClass}#{method}` the agent attributed the statement to (`mk`,
    /// E-21); empty when the frame carried none. A display key, not a resolved
    /// location — it is never jumped to by itself.
    pub method_key: String,
    /// `ff` — the agent fell back to this frame's position after the user's
    /// registered frame-prefix filter blanked the primary position (A8).
    /// `false` for a console row, an older agent and the ordinary case.
    pub frame_fallback: bool,
}

impl PanelRow {
    /// `UserMapper` — the Java file's own name, empty when the row stated none.
    pub fn class_simple(&self) -> &str {
        self.source
            .source
            .as_ref()
            .map(|source| source.class_simple.as_str())
            .unwrap_or("")
    }

    /// `selectById`, empty when the row stated no statement id.
    pub fn method(&self) -> &str {
        self.source
            .source
            .as_ref()
            .map(|source| source.method.as_str())
            .unwrap_or("")
    }

    /// `c.e.m.mapper.UserMapper` — the logger name as written (Spring may have
    /// shortened it), empty when the row stated none.
    pub fn class_name(&self) -> &str {
        self.source
            .source
            .as_ref()
            .map(|source| source.class_name.as_str())
            .unwrap_or("")
    }

    /// `class_name#method`, the value a method focus chip carries.
    pub fn focus_key(&self) -> Option<String> {
        self.source.source.as_ref().map(SourceRef::key)
    }

    /// The logger-derived source, if the row has one.
    pub fn source_ref(&self) -> Option<&SourceRef> {
        self.source.source.as_ref()
    }

    pub fn thread(&self) -> &str {
        self.source.thread.as_deref().unwrap_or("")
    }

    /// The request-level label: the log prefix's correlation id, or the agent's
    /// `rt` when the prefix stated none ([`LineSource::request_label`]).
    pub fn request_id(&self) -> &str {
        self.source.request_label().unwrap_or("")
    }

    /// `sd` — the agent's call-stack snapshot, empty when the row has none.
    pub fn stack_digest(&self) -> &str {
        self.stack_digest.as_str()
    }

    /// `mk` — the agent's `{SimpleClass}#{method}`, empty when it stated none.
    pub fn method_key(&self) -> &str {
        self.method_key.as_str()
    }

    /// `ff` — whether this row's position is the frame the agent **fell back
    /// to** (A8), i.e. the primary position was blanked by the user's
    /// registered frame-prefix filter. `false` for every ordinary row.
    pub fn frame_fallback(&self) -> bool {
        self.frame_fallback
    }

    pub fn time_text(&self) -> String {
        self.timestamp_ms
            .map(format_epoch_ms)
            .unwrap_or_else(|| "-".to_string())
    }

    pub fn duration_text(&self) -> String {
        match self.duration_ms {
            Some(ms) => format_ms(ms),
            None => "-".to_string(),
        }
    }

    /// The original line shown under an error row (empty for non-error rows).
    ///
    /// `log.showRawLine` off empties it for every row: the row then shows the
    /// statement it could restore and nothing else. The raw line stays in the
    /// store — the keyword filter still searches it, and turning the row back on
    /// needs only the next push.
    pub fn error_text(&self) -> String {
        if self.category != RowCategory::Error || !settings::show_raw_line() {
            return String::new();
        }
        self.raw_line.clone().unwrap_or_default()
    }

    /// Full text searched by the keyword/regex filter.
    fn searchable(&self) -> String {
        let mut text = self.sql.clone();
        if let Some(raw) = &self.raw_line {
            text.push('\n');
            text.push_str(raw);
        }
        if !self.params.is_empty() {
            text.push('\n');
            text.push_str(&self.params.join(", "));
        }
        text
    }
}
/// The row's sort timestamp. The panel has one time per row (the parsed log
/// timestamp, which is also what the row header prints); a row that stated none
/// sorts as `0`, exactly like the reference's `displayTimeOf` on a missing value.
fn sort_time(row: &PanelRow) -> i64 {
    row.timestamp_ms.unwrap_or(0)
}

/// The FNV-1a 64-bit hex fingerprint of a literal-parameterised statement.
///
/// This mirrors the reference's `structureFingerprint` (`LogSqlModels.kt`):
/// whitespace is collapsed, a trailing `;` is dropped, every string literal and
/// every bare number is folded to `?`, and the result is hashed with FNV-1a
/// 64-bit. The implementation lives in [`suppress::structure_fingerprint`], one
/// copy shared by the structure sort (lane A) and the suppression rules
/// (lane E), so the two can never disagree on what "the same shape" means.
///
/// The port hashes the parameterised statement's UTF-8 bytes where the
/// reference hashes its UTF-16 code units, so the two produce the same
/// fingerprint for ASCII SQL (every realistic statement) and only diverge on
/// non-ASCII identifiers. Nothing compares across the two plugins: the value is
/// only ever compared with another value from this function, so equal
/// statement shapes always land on the same fingerprint.
fn structure_fingerprint(sql: &str) -> String {
    suppress::structure_fingerprint(sql)
}

/// Orders `rows` in place for `mode`, the reference's `applySort` (`SqlLogPanel.kt`).
///
/// Rust's `sort_by` is stable, so equal rows keep the order they arrived in —
/// the same guarantee the reference gets from `sortedBy` / `sortedWith`.
pub(super) fn apply_sort(rows: &mut Vec<&PanelRow>, mode: SortMode) {
    match mode {
        SortMode::TimeAsc => rows.sort_by_key(|row| sort_time(row)),
        SortMode::TimeDesc => rows.sort_by_key(|row| std::cmp::Reverse(sort_time(row))),
        // Duration: structured duration only (the panel has no text fallback on
        // this side); a missing duration is `MAX` ascending and `MIN`
        // descending, so it sinks in both directions like the reference.
        SortMode::DurationAsc => {
            rows.sort_by(|a, b| duration_asc_key(a).total_cmp(&duration_asc_key(b)))
        }
        SortMode::DurationDesc => {
            rows.sort_by(|a, b| duration_desc_key(b).total_cmp(&duration_desc_key(a)))
        }
        // Row number: the row's own log line, which is what the panel numbers
        // rows by. A row without one (0) sinks to the bottom, as the reference
        // does with its `sequenceNumber`.
        SortMode::Sequence => rows.sort_by_key(|row| {
            if row.line_no > 0 {
                row.line_no
            } else {
                usize::MAX
            }
        }),
        // Structure clusters: same fingerprint adjacent, capture order inside a
        // group (the reference's `compareBy({structureKey}, {displayTimeOf})`).
        SortMode::Structure => {
            let mut keyed: Vec<(String, i64, &PanelRow)> = rows
                .iter()
                .map(|row| (structure_fingerprint(&row.sql), sort_time(row), *row))
                .collect();
            keyed.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(&b.1)));
            rows.clear();
            rows.extend(keyed.into_iter().map(|(_, _, row)| row));
        }
        // Group by target database. The reference keys on `databaseName ?:
        // DATABASE_UNKNOWN_SORT_KEY` (`SqlLogPanel.kt:2525-2528`), so rows that
        // state no database sink to the bottom and keep capture order inside a
        // group. `row.db` is the full badge string (`方言 · 库名@host:port`), which
        // is what the reference stores and sorts on.
        SortMode::Database => {
            let mut keyed: Vec<(String, i64, &PanelRow)> = rows
                .iter()
                .map(|row| {
                    let key = if row.db.is_empty() {
                        DATABASE_UNKNOWN_SORT_KEY.to_string()
                    } else {
                        row.db.clone()
                    };
                    (key, sort_time(row), *row)
                })
                .collect();
            keyed.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(&b.1)));
            rows.clear();
            rows.extend(keyed.into_iter().map(|(_, _, row)| row));
        }
    }
}

/// The key a row with no database sorts under: the reference's
/// `DATABASE_UNKNOWN_SORT_KEY` (`LogEntryFiltering.kt:249`), which sinks below
/// every real badge.
const DATABASE_UNKNOWN_SORT_KEY: &str = "\u{FFFF}";

fn duration_asc_key(row: &PanelRow) -> f64 {
    row.duration_ms.unwrap_or(f64::MAX)
}

fn duration_desc_key(row: &PanelRow) -> f64 {
    row.duration_ms.unwrap_or(f64::MIN)
}
// ---------------------------------------------------------------------------
// List display text (`logs.displayMode`, L2)
// ---------------------------------------------------------------------------

/// `single` mode: the summary stops at the first newline or after this many
/// characters, whichever comes first (the reference's `MAX_SUMMARY_LENGTH`).
pub const LIST_SINGLE_CHARS: usize = 160;

/// `keyword_wrap` mode: the list shows at most this many clause lines and
/// counts the rest in a ` … (+N)` tail on the last one.
pub const LIST_KEYWORD_WRAP_LINES: usize = 3;

/// `keyword_wrap` mode: the statement is clipped at this many characters before
/// formatting. The cap only affects line four and later (the list shows three),
/// but it keeps the lexer's cost from growing with an unbounded `IN` list.
pub const LIST_KEYWORD_WRAP_BUDGET: usize = 4096;

/// The list's display text for one statement, as `(text, tail)`.
///
/// This is the reference's `prepareSqlForList` split into three modes:
///
/// - `single`: the first line, capped at [`LIST_SINGLE_CHARS`], `…` appended
///   when anything was dropped; one line, always.
/// - `keyword_wrap` (default): one major clause per line (the formatter's
///   clause breaks, with its indented continuation lines joined back so a
///   clause stays one line), capped at [`LIST_KEYWORD_WRAP_LINES`]; the tail
///   states how many lines were hidden.
/// - `formatted`: the full formatter output, no cap.
///
/// The returned text is what the page tokenises for colour; the tail is
/// appended as a muted span after it, so it is not part of the SQL text.
pub fn list_display_sql(sql: &str, mode: &str, dialect_name: &str) -> (String, String) {
    if sql.is_empty() {
        return (String::new(), String::new());
    }
    match mode {
        "single" => (single_line_summary(sql), String::new()),
        "formatted" => (formatted_sql(sql, dialect_name), String::new()),
        _ => fold_keyword_wrap(&keyword_wrap_sql(sql, dialect_name)),
    }
}

/// `single`: the reference's `summarizeSql` — first newline before the cap,
/// otherwise the cap itself, with `…` whenever the statement was longer.
pub fn single_line_summary(sql: &str) -> String {
    let chars: Vec<char> = sql.chars().collect();
    let newline = chars.iter().position(|ch| *ch == '\n');
    let end = match newline {
        // Strictly before the cap, exactly like `newlineIdx in 0 until MAX`.
        Some(index) if index < LIST_SINGLE_CHARS => index,
        _ => chars.len().min(LIST_SINGLE_CHARS),
    };
    if end < chars.len() {
        let mut summary: String = chars[..end].iter().collect();
        summary.push('…');
        summary
    } else {
        sql.to_string()
    }
}

/// Clips the keyword-wrap source at [`LIST_KEYWORD_WRAP_BUDGET`] characters,
/// cutting at the last whitespace so an identifier is never split, and appends
/// the reference's `…`.
fn clip_keyword_wrap(sql: &str) -> String {
    let chars: Vec<char> = sql.chars().collect();
    if chars.len() <= LIST_KEYWORD_WRAP_BUDGET {
        return sql.to_string();
    }
    let mut cut = LIST_KEYWORD_WRAP_BUDGET;
    let mut scan = LIST_KEYWORD_WRAP_BUDGET - 1;
    while scan > 0 && !chars[scan].is_whitespace() {
        scan -= 1;
    }
    if scan > 0 {
        cut = scan;
    }
    let mut clipped: String = chars[..cut].iter().collect();
    clipped = clipped.trim_end().to_string();
    clipped.push('…');
    clipped
}

/// `keyword_wrap`: one major clause per line, compacted to clause level.
///
/// The formatter already decides where clauses start and which lines are
/// continuations (indented); joining the continuations back onto their clause
/// gives the reference's three-line cell (`SELECT … / FROM … / WHERE …`)
/// without re-implementing the lexer or the casing rules.
///
/// DDL keeps the formatter's own layout: its column definitions are the line
/// structure the keyword wrap is meant to expose, so joining them would
/// collapse `CREATE TABLE` into one long line.
pub fn keyword_wrap_sql(sql: &str, dialect_name: &str) -> String {
    let clipped = clip_keyword_wrap(sql);
    let fallback = dialect::all();
    let dialect = dialect::by_name(dialect_name)
        .or_else(|| fallback.first())
        .expect("at least one dialect");
    let formatted = format::format(&clipped, dialect);
    if formatted.is_empty() {
        return clipped;
    }
    if matches!(
        first_keyword(sql).as_str(),
        "CREATE" | "ALTER" | "DROP" | "TRUNCATE" | "RENAME"
    ) {
        return formatted;
    }
    let mut out = String::with_capacity(formatted.len());
    for line in formatted.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        if line.starts_with(char::is_whitespace) {
            if !out.is_empty() {
                out.push(' ');
            }
            out.push_str(trimmed);
        } else {
            if !out.is_empty() {
                out.push('\n');
            }
            out.push_str(trimmed);
        }
    }
    out
}

/// Caps a keyword-wrapped statement at [`LIST_KEYWORD_WRAP_LINES`] and states
/// the hidden count as ` … (+N)`; the tail rides the third line, exactly like
/// the reference's `visibleSqlLines`.
pub fn fold_keyword_wrap(text: &str) -> (String, String) {
    let lines: Vec<&str> = text.split('\n').collect();
    if lines.len() <= LIST_KEYWORD_WRAP_LINES {
        return (text.to_string(), String::new());
    }
    let hidden = lines.len() - LIST_KEYWORD_WRAP_LINES;
    (
        lines[..LIST_KEYWORD_WRAP_LINES].join("\n"),
        format!(" … (+{hidden})"),
    )
}

/// `formatted`: the dialect's full formatter output, no line cap.
pub fn formatted_sql(sql: &str, dialect_name: &str) -> String {
    let fallback = dialect::all();
    let Some(dialect) = dialect::by_name(dialect_name).or_else(|| fallback.first()) else {
        return sql.to_string();
    };
    format::format(sql, dialect)
}

/// Display text is a pure function of `(sql, mode, dialect)`, but the state is
/// rebuilt on every push (capture ticks every 500 ms) and a long buffer would
/// re-run the lexer for every row each time. The cache is bounded so a long
/// session cannot grow it without limit.
///
/// Two bounds, because one is not enough. The entry count caps the bookkeeping
/// (a key, two `String`s, a `HashMap` slot — ~150 B of overhead per entry);
/// the byte count caps what the entries *hold*, and each entry is two complete
/// SQL statements, so 512 realistic statements is a few MiB but 512 long ones
/// would be tens. Whichever bound is hit first clears the map: a cache that
/// empties every few pushes still pays for itself (the alternative is the lexer
/// once per row per push), and it can never be the store that fills the heap.
const LIST_TEXT_CACHE_LIMIT: usize = 512;

/// What the cached display texts may hold, in bytes — both `String`s of every
/// entry, keys included. 4 MiB is the share the 2026-12-08 memory plan
/// (`P1a`, fourth item) gives this cache out of the 256 MiB ceiling: it is a
/// memo, never the only copy, so it must stay far below the panel buffer's own
/// 8 MiB ([`super::state::TEXT_LIMIT_BYTES`]).
const LIST_TEXT_CACHE_BYTES: usize = 4 * 1024 * 1024;

/// The memo, with the running byte total the two bounds are checked against.
struct ListTextCache {
    entries: HashMap<String, (String, String)>,
    /// Summed length of every key and value held; kept in step with `entries`
    /// so a bound check is one comparison, not a walk.
    bytes: usize,
}

impl ListTextCache {
    fn new() -> Self {
        Self {
            entries: HashMap::new(),
            bytes: 0,
        }
    }

    fn clear(&mut self) {
        self.entries.clear();
        self.bytes = 0;
    }

    fn get(&self, key: &str) -> Option<&(String, String)> {
        self.entries.get(key)
    }

    /// Whether one more entry of this size would cross a bound.
    fn is_full(&self, key_bytes: usize, value_bytes: usize) -> bool {
        self.entries.len() >= LIST_TEXT_CACHE_LIMIT
            || self
                .bytes
                .saturating_add(key_bytes)
                .saturating_add(value_bytes)
                > LIST_TEXT_CACHE_BYTES
    }

    fn insert(&mut self, key: String, value: (String, String)) {
        let held = key.len() + value.0.len() + value.1.len();
        self.bytes = self.bytes.saturating_add(held);
        self.entries.insert(key, value);
    }
}

fn list_text_cache() -> &'static Mutex<ListTextCache> {
    static CACHE: OnceLock<Mutex<ListTextCache>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(ListTextCache::new()))
}

/// [`list_display_sql`] with the per-statement memo.
pub fn cached_list_display_sql(sql: &str, mode: &str, dialect_name: &str) -> (String, String) {
    if sql.is_empty() {
        return (String::new(), String::new());
    }
    let key = format!("{mode}\u{0}{dialect_name}\u{0}{sql}");
    {
        let cache = list_text_cache()
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if let Some(hit) = cache.get(&key) {
            return hit.clone();
        }
    }
    let value = list_display_sql(sql, mode, dialect_name);
    let mut cache = list_text_cache()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    if cache.is_full(key.len(), value.0.len() + value.1.len()) {
        cache.clear();
    }
    cache.insert(key, value.clone());
    value
}

// ---------------------------------------------------------------------------
// Row assembly
// ---------------------------------------------------------------------------

/// Collapses duplicate groups (when `dedupe`), tags N+1 rows and classifies
/// each row. Rows keep `line_no` order.
pub fn build_rows(analysis: &LogAnalysis, dedupe: bool, slow_threshold_ms: f64) -> Vec<PanelRow> {
    build_rows_with(
        analysis,
        None,
        None,
        &BTreeSet::new(),
        &BTreeSet::new(),
        dedupe,
        slow_threshold_ms,
    )
}

/// [`build_rows`] with the panel's row-level state: the parsed provenance, the
/// per-line connection facts the capture path recorded, the lines the user
/// deleted and the methods the user blocked.
///
/// A removed line and a blocked method drop the entry before anything else, so
/// neither reaches the dedupe fold, the filters or the push.
pub fn build_rows_with(
    analysis: &LogAnalysis,
    sources: Option<&LogSources>,
    row_db: Option<&RowDb>,
    removed: &BTreeSet<usize>,
    blocked: &BTreeSet<String>,
    dedupe: bool,
    slow_threshold_ms: f64,
) -> Vec<PanelRow> {
    let mut duplicate_by_line: HashMap<usize, &DuplicateGroup> = HashMap::new();
    for group in &analysis.duplicates {
        for &line in &group.line_nos {
            duplicate_by_line.insert(line, group);
        }
    }
    let mut n_plus_one_by_line: HashMap<usize, &NPlusOneGroup> = HashMap::new();
    for group in &analysis.n_plus_one {
        for &line in &group.line_nos {
            n_plus_one_by_line.insert(line, group);
        }
    }

    let mut rows = Vec::new();
    let mut folded_groups: BTreeSet<String> = BTreeSet::new();
    for entry in &analysis.entries {
        if removed.contains(&entry.line_no) {
            continue;
        }
        let mut source = sources
            .and_then(|sources| sources.get(entry.line_no))
            .cloned()
            .unwrap_or_default();
        let facts = facts_of(row_db, entry.line_no);
        // A1: a logger-less row's source comes from the agent's own facts, so
        // the blocked-method filter has to see the same key the row's
        // `focus_key` shows — otherwise "屏蔽此方法" on an enhanced row would
        // be enabled but hide nothing.
        source.fill_from(&facts.line_source());
        if source
            .source
            .as_ref()
            .is_some_and(|source| blocked.contains(&source.key()))
        {
            continue;
        }
        let duplicate = duplicate_by_line.get(&entry.line_no).copied();
        let n_plus_one = n_plus_one_by_line.get(&entry.line_no).copied();
        let category = categorize(entry, n_plus_one, slow_threshold_ms);
        let sql_type = sql_type_of(entry);
        let badge = badge_of(row_db, entry.line_no);
        let frame_fallback = frame_fallback_of(row_db, entry.line_no);

        if dedupe && let Some(group) = duplicate {
            if !folded_groups.insert(group.key.clone()) {
                continue;
            }
            rows.push(row_of(
                entry,
                category,
                sql_type,
                group.count.max(1),
                n_plus_one.map(|group| group.count).unwrap_or(1),
                n_plus_one.is_some(),
                source,
                group.key.clone(),
                n_plus_one
                    .map(|group| group.template.clone())
                    .unwrap_or_default(),
                badge,
                facts,
                frame_fallback,
            ));
            continue;
        }

        rows.push(row_of(
            entry,
            category,
            sql_type,
            1,
            n_plus_one.map(|group| group.count).unwrap_or(1),
            n_plus_one.is_some(),
            source,
            String::new(),
            n_plus_one
                .map(|group| group.template.clone())
                .unwrap_or_default(),
            badge,
            facts,
            frame_fallback,
        ));
    }
    rows
}

/// The connection facts of the row at `line_no`, or the empty badge.
///
/// A folded duplicate group keeps the **representative** row's facts: the row
/// on screen is that statement, and a group whose occurrences came from two
/// connections (a migration, a dual-write) states the one it shows rather than
/// inventing a merge.
fn badge_of(row_db: Option<&RowDb>, line_no: usize) -> RowBadge {
    row_db
        .and_then(|row_db| row_db.get(line_no))
        .cloned()
        .unwrap_or_default()
}

/// The capture event's seven-key facts of the row at `line_no`, or nothing.
///
/// Like [`badge_of`]: a folded duplicate group keeps the representative row's
/// facts, because the row on screen is that statement.
fn facts_of(row_db: Option<&RowDb>, line_no: usize) -> RowFacts {
    row_db
        .and_then(|row_db| row_db.facts(line_no))
        .cloned()
        .unwrap_or_default()
}

/// Whether the line at `line_no` is the frame the agent **fell back to** (`ff`,
/// A8). A row with no such mark — a console row, an older agent, a frame the
/// prefix filter never touched — answers `false`.
fn frame_fallback_of(row_db: Option<&RowDb>, line_no: usize) -> bool {
    row_db.is_some_and(|row_db| row_db.frame_fallback(line_no))
}

/// The rows the panel shows: the folded rows, with the groups the user
/// expanded (lane L26) unfolded into their occurrences.
///
/// A group is keyed `d:<dedupe key>` (the ⨉N badge) or `n:<n+1 template>`
/// (the ×N badge). When a key is expanded, the group's occurrences replace
/// the folded representative: the first occurrence keeps the group's counts
/// (its badges stay, now collapsing), the rest are members carrying the same
/// keys so the page renders them indented. When both of a row's groups are
/// expanded, the occurrences are emitted once, as the union of both groups.
///
/// Eight arguments because the panel's row model genuinely combines these
/// independent inputs (parsed log, provenance, connection facts, user
/// removals/blocks, dedupe, threshold, expansion); grouping them into a
/// struct would only move the list to the call sites.
#[allow(clippy::too_many_arguments)]
pub(super) fn display_rows(
    analysis: &LogAnalysis,
    sources: &LogSources,
    row_db: &RowDb,
    removed: &BTreeSet<usize>,
    blocked: &BTreeSet<String>,
    dedupe: bool,
    slow_threshold_ms: f64,
    expanded: &BTreeSet<String>,
) -> Vec<PanelRow> {
    let rows = build_rows_with(
        analysis,
        Some(sources),
        Some(row_db),
        removed,
        blocked,
        dedupe,
        slow_threshold_ms,
    );
    if expanded.is_empty() {
        return rows;
    }
    let entries_by_line: HashMap<usize, &LogEntry> = analysis
        .entries
        .iter()
        .map(|entry| (entry.line_no, entry))
        .collect();
    let dedupe_by_key: HashMap<String, &DuplicateGroup> = analysis
        .duplicates
        .iter()
        .map(|group| (group.key.clone(), group))
        .collect();
    let n_plus_one_by_key: HashMap<String, &NPlusOneGroup> = analysis
        .n_plus_one
        .iter()
        .map(|group| (group.template.clone(), group))
        .collect();

    let mut out = Vec::new();
    let mut emitted: BTreeSet<String> = BTreeSet::new();
    for row in rows {
        let d_key = dedupe_key_token(&row.dedupe_key);
        let n_key = n_plus_one_key_token(&row.n_plus_one_key);
        let d_expand = !d_key.is_empty() && expanded.contains(&d_key);
        let n_expand = !n_key.is_empty() && expanded.contains(&n_key);
        if !d_expand && !n_expand {
            out.push(row);
            continue;
        }
        // The first row of an expanded group emits its occurrences; the other
        // rows of the same group (possible when dedupe is off) are replaced by
        // that emission rather than repeated.
        let d_new = d_expand && emitted.insert(d_key.clone());
        let n_new = n_expand && emitted.insert(n_key.clone());
        if !d_new && !n_new {
            continue;
        }
        let mut lines: Vec<usize> = Vec::new();
        if d_new && let Some(group) = dedupe_by_key.get(&row.dedupe_key) {
            lines.extend(group.line_nos.iter().copied());
        }
        if n_new && let Some(group) = n_plus_one_by_key.get(&row.n_plus_one_key) {
            for line in &group.line_nos {
                if !lines.contains(line) {
                    lines.push(*line);
                }
            }
        }
        let n1_group = n_plus_one_by_key.get(&row.n_plus_one_key).copied();
        for (index, line) in lines.iter().enumerate() {
            let Some(entry) = entries_by_line.get(line).copied() else {
                continue;
            };
            let source = sources.get(*line).cloned().unwrap_or_default();
            let member = row_of(
                entry,
                categorize(entry, n1_group, slow_threshold_ms),
                sql_type_of(entry),
                if index == 0 { row.dedupe_count } else { 1 },
                if index == 0 { row.group_count } else { 1 },
                n1_group.is_some(),
                source,
                row.dedupe_key.clone(),
                row.n_plus_one_key.clone(),
                badge_of(Some(row_db), *line),
                facts_of(Some(row_db), *line),
                frame_fallback_of(Some(row_db), *line),
            );
            out.push(member);
        }
    }
    out
}

/// The expanded-set token for a dedupe group key.
pub(super) fn dedupe_key_token(key: &str) -> String {
    format!("d:{key}")
}

/// The expanded-set token for an N+1 template key.
pub(super) fn n_plus_one_key_token(key: &str) -> String {
    format!("n:{key}")
}

fn categorize(
    entry: &LogEntry,
    n_plus_one: Option<&NPlusOneGroup>,
    slow_threshold_ms: f64,
) -> RowCategory {
    if entry.class == EntryClass::Error {
        RowCategory::Error
    } else if n_plus_one.is_some() {
        RowCategory::NPlusOne
    } else if entry.duration_ms.is_some_and(|ms| ms >= slow_threshold_ms) {
        RowCategory::Slow
    } else {
        RowCategory::Normal
    }
}

/// Statement kind for the filter/colour bar. `EntryClass` groups all DDL into
/// one variant, so the first keyword decides between CREATE and DROP.
fn sql_type_of(entry: &LogEntry) -> SqlType {
    if entry.class == EntryClass::Error {
        return SqlType::Error;
    }
    match first_keyword(&entry.sql).as_str() {
        "SELECT" => SqlType::Select,
        "INSERT" | "REPLACE" => SqlType::Insert,
        "UPDATE" => SqlType::Update,
        "DELETE" => SqlType::Delete,
        "CREATE" => SqlType::Create,
        "DROP" | "TRUNCATE" => SqlType::Drop,
        _ => match entry.class {
            EntryClass::Select => SqlType::Select,
            EntryClass::Insert => SqlType::Insert,
            EntryClass::Update => SqlType::Update,
            EntryClass::Delete => SqlType::Delete,
            EntryClass::Ddl => SqlType::Create,
            _ => SqlType::Other,
        },
    }
}

fn first_keyword(sql: &str) -> String {
    sql.trim_start()
        .chars()
        .take_while(|ch| ch.is_ascii_alphabetic())
        .collect::<String>()
        .to_ascii_uppercase()
}

/// Assembles one list row: the log entry plus the derived columns the list
/// needs to render and filter it. Every argument is a distinct derived value,
/// so bundling them into a struct would only move the same list elsewhere.
#[allow(clippy::too_many_arguments)]
fn row_of(
    entry: &LogEntry,
    category: RowCategory,
    sql_type: SqlType,
    dedupe_count: usize,
    group_count: usize,
    n_plus_one: bool,
    source: LineSource,
    dedupe_key: String,
    n_plus_one_key: String,
    badge: RowBadge,
    facts: RowFacts,
    frame_fallback: bool,
) -> PanelRow {
    // E-19: a frame the agent aggregated stands for `c` events, so the ⨉N
    // badge has to count them — a `c > 1` event must never read as one row of
    // one execution. `aggregated` is `1` (or `0`, never written) for an
    // ordinary frame, so this adds nothing there.
    let dedupe_count = dedupe_count + facts.aggregated.saturating_sub(1) as usize;
    // The provenance the row shows merges the two channels: the logger-derived
    // source and what the log text stated, plus the agent's `th` / `rt` for the
    // fields the line left empty (`LineSource::fill_from`).
    let mut source = source;
    source.fill_from(&facts.line_source());
    PanelRow {
        line_no: entry.line_no,
        timestamp_ms: entry.timestamp_ms,
        duration_ms: entry.duration_ms,
        sql: entry.sql.clone(),
        raw_sql: entry.raw_sql.clone(),
        params: entry.params.clone(),
        category,
        sql_type,
        dedupe_count,
        group_count,
        n_plus_one,
        dedupe_key,
        n_plus_one_key,
        affected_rows: entry.affected_rows,
        source,
        raw_line: entry.raw_line.clone(),
        db: badge.badge,
        dialect: badge.dialect,
        actual_sql: entry.actual_sql.clone().unwrap_or_default(),
        // E-08 / E-21. The agent's facts come first (`row_db`, the side channel)
        // and the entry's own fields are the fallback: an entry parsed out of a
        // log text that already carried a stack keeps it.
        stack_digest: facts
            .stack_digest
            .clone()
            .or_else(|| entry.stack_digest.clone())
            .unwrap_or_default(),
        source_candidates: if facts.source_candidates.is_empty() {
            entry.source_candidates.clone()
        } else {
            facts.source_candidates.clone()
        },
        method_key: facts
            .method_key
            .clone()
            .or_else(|| entry.method_key.clone())
            .unwrap_or_default(),
        // A8: the agent's `ff`. Only the capture side channel states it — a
        // console row has no frame for the agent to fall back to, and the
        // parser has no text to read a mark from.
        frame_fallback,
    }
}

// ---------------------------------------------------------------------------
// Filtering (pure)
// ---------------------------------------------------------------------------

/// A compiled keyword matcher. `Invalid` is what an unparsable regular
/// expression becomes: it matches nothing instead of panicking.
#[derive(Debug)]
enum Matcher {
    Empty,
    Text {
        needle: String,
        case_sensitive: bool,
    },
    Regex(regex::Regex),
    Invalid,
}

impl Matcher {
    fn new(keyword: &str, case_sensitive: bool, regex: bool) -> Self {
        let needle = keyword.trim();
        if needle.is_empty() {
            return Self::Empty;
        }
        if regex {
            match regex::RegexBuilder::new(needle)
                .case_insensitive(!case_sensitive)
                .build()
            {
                Ok(compiled) => Self::Regex(compiled),
                Err(_) => Self::Invalid,
            }
        } else {
            Self::Text {
                needle: needle.to_string(),
                case_sensitive,
            }
        }
    }

    fn is_match(&self, haystack: &str) -> bool {
        match self {
            Self::Empty => true,
            Self::Invalid => false,
            Self::Regex(compiled) => compiled.is_match(haystack),
            Self::Text {
                needle,
                case_sensitive,
            } => {
                if *case_sensitive {
                    haystack.contains(needle)
                } else {
                    haystack.to_lowercase().contains(&needle.to_lowercase())
                }
            }
        }
    }
}

/// Does `haystack` satisfy `keyword` under the list's own matcher?
///
/// The history tab's search goes through this so the two searches cannot
/// disagree about what a regular expression is or whether case matters
/// (E-14: the history search used to be `to_lowercase().contains()`).
pub fn keyword_matches(keyword: &str, case_sensitive: bool, regex: bool, haystack: &str) -> bool {
    Matcher::new(keyword, case_sensitive, regex).is_match(haystack)
}

/// True when `row` passes `filter` at `slow_threshold_ms`.
pub fn row_matches(row: &PanelRow, filter: &Filter, slow_threshold_ms: f64) -> bool {
    if !filter.types.matches(row.sql_type) {
        return false;
    }
    if filter.slow_only {
        let slow = row.duration_ms.is_some_and(|ms| ms >= slow_threshold_ms);
        if !slow {
            return false;
        }
    }
    // A focus chip is a filter: rows without that dimension are hidden, never
    // grouped or reordered.
    if filter
        .focus
        .as_ref()
        .is_some_and(|focus| !focus.matches(row))
    {
        return false;
    }
    let matcher = Matcher::new(&filter.keyword, filter.match_case, filter.regex);
    matcher.is_match(&row.searchable())
}

/// Applies `filter` and returns the surviving rows (order preserved).
pub fn filter_rows(rows: &[PanelRow], filter: &Filter, slow_threshold_ms: f64) -> Vec<PanelRow> {
    rows.iter()
        .filter(|row| row_matches(row, filter, slow_threshold_ms))
        .cloned()
        .collect()
}

/// [`filter_rows`] without the clone, for the push path: a 5k-row buffer is
/// filtered on every push, and cloning every row there is the push's largest
/// avoidable cost.
pub fn filter_row_refs<'a>(
    rows: &'a [PanelRow],
    filter: &Filter,
    slow_threshold_ms: f64,
) -> Vec<&'a PanelRow> {
    rows.iter()
        .filter(|row| row_matches(row, filter, slow_threshold_ms))
        .collect()
}

/// Whether the keyword is a regular expression that fails to compile (so the
/// page can flag it). Only meaningful when `filter.regex` is set.
pub fn regex_is_invalid(filter: &Filter) -> bool {
    filter.regex
        && !filter.keyword.trim().is_empty()
        && regex::RegexBuilder::new(filter.keyword.trim())
            .case_insensitive(!filter.match_case)
            .build()
            .is_err()
}
/// Where "Jump to Java" goes: the one Java method the row's logger names.
///
/// `lookup_source_unique` answers `None` for an overload set or two classes of
/// the same name; the row then offers no jump instead of picking one.
pub(super) fn java_target(
    row: &PanelRow,
    java: &indexer::JavaMethodIndex,
) -> Option<(String, u32)> {
    java_source_location(row.source_ref()?, java)
}

// ---------------------------------------------------------------------------
// 调用栈帧（E-08 / E-08a）
// ---------------------------------------------------------------------------

/// The frame cap this side applies to `stackDigest`: the agent's own upper
/// bound (`AgentState.setStackMaxFrames` clamps `stackFrames` to 12..=64, and
/// `log.stackMaxFrames` can ask for all of them).
///
/// It used to be 16 — the old wire-doc default — which cut the bottom of the
/// agent's default 24-frame digest. The bottom frames are the business caller
/// (`SchedulerDemoTask#pollUser`), so the stack card lost exactly the frames a
/// reader wants to click (2026-12-24). The cap stays so a foreign producer
/// cannot make the layer unbounded.
pub const STACK_FRAME_LIMIT: usize = 64;

/// The separator the agent joins `sd` frames with (its `StackDigest.FRAME_ARROW`,
/// a verbatim contract with the original plugin's `StackDigestFrames.FRAME_SEPARATOR`).
///
/// The stack top is on the **left**: `pkg.Class#method:line<-pkg.Class2#m2:line2`.
const FRAME_SEPARATOR: &str = "<-";

/// What the agent appends when the digest was cut short — by the frame cap or by
/// the character budget. Both cases end with this mark (`StackDigest` 截断标记).
const TRUNCATION_MARK: char = '…';

/// The elision segment the agent writes between its top and bottom windows:
/// `<…中间省略 N 帧…>`.
const OMITTED_PREFIX: &str = "<…中间省略 ";
const OMITTED_SUFFIX: &str = " 帧…>";

/// Whether `segment` is the agent's elision segment (`<…中间省略 N 帧…>`).
///
/// The segment names no frame; the panel skips it (showing an "omitted N frames"
/// node is an optional nicety this side does not have yet).
fn is_omitted_segment(segment: &str) -> bool {
    segment
        .strip_prefix(OMITTED_PREFIX)
        .and_then(|rest| rest.strip_suffix(OMITTED_SUFFIX))
        .is_some_and(|count| !count.is_empty() && count.bytes().all(|b| b.is_ascii_digit()))
}

/// One frame of a `stackDigest` (`类#方法:行`).
///
/// The parse is deliberately strict: a segment that is not `class#method:line`
/// is not a frame and yields `None`, so a garbage digest produces an empty list
/// rather than frames that would jump somewhere invented.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StackFrame {
    /// `类#方法` as written (the class may be a simple name or an FQN).
    pub class_method: String,
    /// Class part, before the `#`.
    pub class_name: String,
    /// Method part, after the `#` and before the `:`.
    pub method: String,
    /// 1-based line, `0` when the frame stated none.
    pub line: u32,
}

/// The frames of one `stackDigest`, newest first, at most
/// [`STACK_FRAME_LIMIT`] of them.
///
/// Two shapes reach this side:
///
/// - the agent's `sd`, one line of `类#方法:行` joined by `<-`
///   ([`FRAME_SEPARATOR`]), which may carry the elision segment
///   `<…中间省略 N 帧…>` and may end with [`TRUNCATION_MARK`];
/// - an older one-frame-per-line digest, kept working for digests that carry
///   no `<-` at all.
///
/// Blank segments and unparsable ones are skipped (a stack printed with the
/// JVM's own `at ... (...)` decoration degrades to the frames that do parse),
/// so this never panics on a foreign string.
pub fn stack_frames(digest: &str) -> Vec<StackFrame> {
    let trimmed = digest.trim();
    if trimmed.is_empty() {
        return Vec::new();
    }
    // Only a digest with no `<-` in it can be the newline shape: an arrow-joined
    // digest never contains one, so the two cannot be confused.
    if trimmed.contains(FRAME_SEPARATOR) || !trimmed.contains('\n') {
        arrow_joined_frames(trimmed)
    } else {
        trimmed
            .lines()
            .filter_map(parse_frame)
            .take(STACK_FRAME_LIMIT)
            .collect()
    }
}

/// The `<-`-joined digest, split the way the original plugin's
/// `StackDigestFrames.parseItems` splits it.
///
/// A truncated digest (`…` at the end) loses its **last** segment outright: that
/// segment is either a whole frame carrying the mark or a half frame cut inside
/// the method name, and a half method name shown in the panel would be a lie.
fn arrow_joined_frames(trimmed: &str) -> Vec<StackFrame> {
    let (body, truncated) = match trimmed.strip_suffix(TRUNCATION_MARK) {
        Some(body) => (body, true),
        None => (trimmed, false),
    };
    if body.is_empty() {
        return Vec::new();
    }
    let segments: Vec<&str> = body.split(FRAME_SEPARATOR).collect();
    let usable = if truncated {
        &segments[..segments.len() - 1]
    } else {
        &segments[..]
    };
    usable
        .iter()
        .filter(|segment| !is_omitted_segment(segment.trim()))
        .filter_map(|segment| parse_frame(segment))
        .take(STACK_FRAME_LIMIT)
        .collect()
}

/// One `类#方法:行` segment as a frame, or `None`.
///
/// The parse is deliberately strict: a line number is required (`Foo#bar:` states
/// no position, and a frame without one cannot be jumped to) and both the class
/// and the method must be named. Anything else is not a frame.
fn parse_frame(segment: &str) -> Option<StackFrame> {
    let trimmed = segment.trim();
    if trimmed.is_empty() {
        return None;
    }
    let (class_method, rest) = trimmed.rsplit_once(':')?;
    let line_no = rest.trim().parse::<u32>().ok()?;
    let (class_name, method) = class_method.split_once('#')?;
    if class_name.trim().is_empty() || method.trim().is_empty() {
        return None;
    }
    Some(StackFrame {
        class_method: class_method.trim().to_string(),
        class_name: class_name.trim().to_string(),
        method: method.trim().to_string(),
        line: line_no,
    })
}

/// Where one stack frame's source lives in this project, or `None`.
///
/// The frame names a class, not a file, so the answer comes from the same
/// index the row's logger jump uses: a unique method declaration wins, and
/// anything ambiguous (an overload set, two classes of the same simple name)
/// yields nothing rather than picking one.
///
/// `None` is also what E-08a calls a **jar-only frame**: the class is not in
/// this project's index, so there is no source here to open. The page then
/// states「无源码，不可跳转」instead of offering a click that does nothing.
pub fn frame_target(frame: &StackFrame, java: &indexer::JavaMethodIndex) -> Option<(String, u32)> {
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
    java.lookup_source_unique(&source)
        .map(|location| (location.file.clone(), location.line))
}

/// Where "Jump to Mapper XML" goes: the one mapper statement with this id.
///
/// `resolve_statement` on the Java index maps the same id to the *interface*
/// method, which is the "Jump to Java" target; the XML element needs its own
/// index ([`indexer::xml_statements`]). A statement declared in two namespaces
/// that both match is ambiguous and yields no jump.
pub(super) fn xml_target(
    row: &PanelRow,
    xml: &indexer::XmlStatementIndex,
) -> Option<(String, u32)> {
    xml_source_location(row.source_ref()?, xml)
}

/// The one Java method `source` names, looked up in `java`.
fn java_source_location(
    source: &SourceRef,
    java: &indexer::JavaMethodIndex,
) -> Option<(String, u32)> {
    java.lookup_source_unique(source)
        .map(|location| (location.file.clone(), location.line))
}

/// The one mapper statement `source` names, looked up in `xml`.
fn xml_source_location(
    source: &SourceRef,
    xml: &indexer::XmlStatementIndex,
) -> Option<(String, u32)> {
    xml.lookup_unique(&source.class_name, &source.method)
        .map(|location| (location.file.clone(), location.line))
}

/// The `near` a panel jump passes to [`indexer::locate`]: a log row carries
/// `class#method` and no file, so there is no counterpart path to narrow the
/// candidate list with. An empty `near` leaves the project root as the only
/// base, which is what the panel can honestly claim to know.
const NO_NEAR: &str = "";

/// Where a *click* on "Jump to Java" lands: the same answer as [`java_target`],
/// retried once from disk when the index does not hold it.
///
/// The push path must not read a file — [`java_target`] runs once per row, tens
/// of them per push — but a click may, and has to: after a restart the host can
/// report an inventory of a few dozen files for a project of tens of thousands,
/// so "the index has no such method" is not "the project has no such method"
/// (see [`indexer::locate`], and `55ce1ff` for the command-side half).
///
/// One limit worth naming: `locate` derives its candidate paths from the FQN, so
/// a logger Spring shortened (`c.e.m.mapper.UserMapper`) cannot be turned back
/// into a path. The index matches such a name segment-wise, disk paths cannot;
/// the jump then reports the miss instead of opening the wrong file.
pub(super) fn locate_java_source(ctx: &Invocation, source: &SourceRef) -> Option<(String, u32)> {
    let indexed = {
        let java = indexer::java_methods();
        java_source_location(source, &java)
    };
    if indexed.is_some() {
        return indexed;
    }
    if !indexer::locate::ensure_java(ctx, &source.class_name, NO_NEAR) {
        return None;
    }
    let java = indexer::java_methods();
    java_source_location(source, &java)
}

/// Where a *click* on "Jump to Mapper XML" lands: [`xml_target`]'s answer,
/// retried once from disk (see [`locate_java_source`] for why the two paths
/// differ).
pub(super) fn locate_xml_source(ctx: &Invocation, source: &SourceRef) -> Option<(String, u32)> {
    let indexed = {
        let xml = indexer::xml_statements();
        xml_source_location(source, &xml)
    };
    if indexed.is_some() {
        return indexed;
    }
    if !indexer::locate::ensure_xml(ctx, &source.class_name, NO_NEAR) {
        return None;
    }
    let xml = indexer::xml_statements();
    xml_source_location(source, &xml)
}

#[cfg(test)]
mod tests {
    use super::super::state::{Focus, FocusKind, TypeFilter};
    use super::*;
    use crate::views::log_panel::test_support::{MIXED_LOG, analysis_of, rows_of, test_host};
    use std::collections::BTreeSet;

    #[test]
    fn build_rows_classifies_statement_kinds() {
        let rows = rows_of(MIXED_LOG);
        let kinds: Vec<&str> = rows.iter().map(|row| row.sql_type.token()).collect();
        assert!(kinds.contains(&"select"), "{kinds:?}");
        assert!(kinds.contains(&"delete"), "{kinds:?}");
        assert!(kinds.contains(&"update"), "{kinds:?}");
        assert!(kinds.contains(&"error"), "{kinds:?}");
    }

    /// The fixture's last line is an unparsed statement: the panel keeps the
    /// original line and the row shows it under the statement.
    #[test]
    fn an_error_row_shows_its_original_line_by_default() {
        let (_host, _guard) = test_host();
        let rows = rows_of(MIXED_LOG);
        let error = rows
            .iter()
            .find(|row| row.category == RowCategory::Error)
            .expect("the fixture has an error row");
        assert_eq!(
            error.error_text(),
            "java.sql.SQLException: Table 'demo.user' doesn't exist"
        );
        // Only an error row ever carries the text; the parsed rows say nothing.
        for row in rows.iter().filter(|row| row.category != RowCategory::Error) {
            assert_eq!(row.error_text(), "", "a parsed row shows no raw line");
        }
    }

    /// `log.showRawLine` off: the row shows the statement it could restore and
    /// no original line. The captured line stays in the store, so a keyword
    /// search still finds it and turning the row back on needs no re-parse.
    #[test]
    fn show_raw_line_off_empties_the_original_line() {
        let (host, _guard) = test_host();
        host.set_setting("log.showRawLine", "false");
        let rows = rows_of(MIXED_LOG);
        let error = rows
            .iter()
            .find(|row| row.category == RowCategory::Error)
            .expect("the fixture has an error row");
        assert!(
            error.raw_line.is_some(),
            "the original line is still captured"
        );
        assert!(
            error.searchable().contains("SQLException"),
            "still searched"
        );
        assert_eq!(error.error_text(), "", "the row shows no original line");
    }

    #[test]
    fn build_rows_splits_ddl_into_create_and_drop() {
        assert_eq!(
            sql_type_of_entry("CREATE TABLE t (id INT)"),
            SqlType::Create
        );
        assert_eq!(sql_type_of_entry("DROP TABLE t"), SqlType::Drop);
        assert_eq!(sql_type_of_entry("TRUNCATE TABLE t"), SqlType::Drop);
        assert_eq!(
            sql_type_of_entry("ALTER TABLE t ADD c INT"),
            SqlType::Create
        );
    }

    fn sql_type_of_entry(sql: &str) -> SqlType {
        let entry = LogEntry {
            family: crate::core::log::Family::MyBatis,
            line_no: 1,
            timestamp_ms: None,
            duration_ms: None,
            sql: sql.to_string(),
            params: Vec::new(),
            class: if sql.to_ascii_uppercase().starts_with("CREATE")
                || sql.to_ascii_uppercase().starts_with("DROP")
                || sql.to_ascii_uppercase().starts_with("TRUNCATE")
                || sql.to_ascii_uppercase().starts_with("ALTER")
            {
                EntryClass::Ddl
            } else {
                EntryClass::Other
            },
            confidence: crate::core::log::Confidence::Exact,
            raw_sql: sql.to_string(),
            affected_rows: None,
            result_rows: None,
            raw_line: None,
            message_keys: Vec::new(),
            error_text: None,
            actual_sql: None,
            param_types: Vec::new(),
            stack_digest: None,
            source_candidates: Vec::new(),
            method_key: None,
            thread: None,
        };
        sql_type_of(&entry)
    }

    #[test]
    fn duplicate_statements_fold_into_one_row_with_a_count() {
        let text = "\
==>  Preparing: SELECT * FROM user WHERE id = ?
==> Parameters: 1(Long)
==>  Preparing: SELECT * FROM user WHERE id = ?
==> Parameters: 1(Long)
";
        let rows = build_rows(&analysis_of(text), true, 1000.0);
        assert_eq!(rows.len(), 1, "the duplicate group is folded");
        assert_eq!(rows[0].dedupe_count, 2);
    }

    #[test]
    fn dedupe_off_keeps_every_occurrence() {
        let text = "\
==>  Preparing: SELECT * FROM user WHERE id = ?
==> Parameters: 1(Long)
==>  Preparing: SELECT * FROM user WHERE id = ?
==> Parameters: 1(Long)
";
        let rows = build_rows(&analysis_of(text), false, 1000.0);
        assert_eq!(rows.len(), 2, "without dedupe both occurrences stay");
        assert_eq!(rows[0].dedupe_count, 1);
    }

    #[test]
    fn n_plus_one_rows_carry_their_group_count() {
        let mut text = String::new();
        for id in 0..5 {
            text.push_str(&format!(
                "==>  Preparing: SELECT * FROM t WHERE id = ?\n==> Parameters: {id}(Integer)\n"
            ));
        }
        let rows = build_rows(&analysis_of(&text), false, 1000.0);
        assert_eq!(rows.len(), 5);
        assert!(rows.iter().all(|row| row.n_plus_one));
        assert_eq!(rows[0].group_count, 5);
    }

    #[test]
    fn empty_type_set_means_all_kinds() {
        let rows = rows_of(MIXED_LOG);
        let filter = Filter::default();
        assert_eq!(filter.types, TypeFilter::All, "default is 全部");
        let kept = filter_rows(&rows, &filter, 1000.0);
        assert_eq!(kept.len(), rows.len());
    }

    #[test]
    fn type_set_narrows_to_selected_kinds() {
        let rows = rows_of(MIXED_LOG);
        let filter = Filter {
            types: TypeFilter::Only([SqlType::Select].into_iter().collect()),
            ..Filter::default()
        };
        let kept = filter_rows(&rows, &filter, 1000.0);
        assert!(!kept.is_empty());
        assert!(kept.iter().all(|row| row.sql_type == SqlType::Select));

        let none = Filter {
            types: TypeFilter::None,
            ..Filter::default()
        };
        assert!(
            filter_rows(&rows, &none, 1000.0).is_empty(),
            "无 shows no rows"
        );
    }

    #[test]
    fn slow_only_keeps_rows_at_or_above_the_threshold() {
        let text = "\
1723456789012|999|statement|SELECT * FROM a
1723456789013|1000|statement|SELECT * FROM b
1723456789014|1200|statement|SELECT * FROM c
";
        let rows = build_rows(&analysis_of(text), true, 1000.0);
        assert_eq!(rows.len(), 3, "the p6spy rows parse: {rows:?}");
        let filter = Filter {
            slow_only: true,
            ..Filter::default()
        };
        let kept = filter_rows(&rows, &filter, 1000.0);
        // Exactly the 1000 ms and 1200 ms rows survive; 999 ms is out.
        assert_eq!(kept.len(), 2, "{kept:?}");
        assert!(
            kept.iter()
                .all(|row| row.duration_ms.is_some_and(|ms| ms >= 1000.0))
        );
    }

    #[test]
    fn keyword_case_insensitive_by_default_and_sensitive_when_asked() {
        let text = "\
==>  Preparing: SELECT Name FROM user
==> Parameters: 1(Long)
";
        let rows = rows_of(text);
        let mut filter = Filter {
            keyword: "name".to_string(),
            ..Filter::default()
        };
        assert_eq!(filter_rows(&rows, &filter, 1000.0).len(), 1);
        filter.keyword = "NAME".to_string();
        assert_eq!(filter_rows(&rows, &filter, 1000.0).len(), 1);

        filter.match_case = true;
        filter.keyword = "NAME".to_string();
        assert_eq!(
            filter_rows(&rows, &filter, 1000.0).len(),
            0,
            "case-sensitive NAME does not match Name"
        );
        filter.keyword = "Name".to_string();
        assert_eq!(filter_rows(&rows, &filter, 1000.0).len(), 1);
    }

    #[test]
    fn regex_filter_matches_and_invalid_regex_is_safe() {
        let text = "\
==>  Preparing: SELECT id FROM orders WHERE id = ?
==> Parameters: 42(Long)
";
        let rows = rows_of(text);
        let mut filter = Filter {
            regex: true,
            keyword: "ord.rs".to_string(),
            ..Filter::default()
        };
        assert_eq!(filter_rows(&rows, &filter, 1000.0).len(), 1);

        filter.keyword = "(".to_string();
        // Must not panic on an invalid pattern.
        assert_eq!(filter_rows(&rows, &filter, 1000.0).len(), 0);
        assert!(regex_is_invalid(&filter));
    }

    #[test]
    fn row_matches_combines_type_slow_and_keyword() {
        let rows = rows_of(MIXED_LOG);
        let select = rows
            .iter()
            .find(|row| row.sql_type == SqlType::Select)
            .unwrap();
        let filter = Filter {
            types: TypeFilter::Only([SqlType::Select].into_iter().collect()),
            keyword: "users".to_string(),
            ..Filter::default()
        };
        assert!(row_matches(select, &filter, 1000.0));
        let delete_only = Filter {
            types: TypeFilter::Only([SqlType::Delete].into_iter().collect()),
            keyword: "users".to_string(),
            ..Filter::default()
        };
        assert!(!row_matches(select, &delete_only, 1000.0));
    }

    #[test]
    fn focus_by_template_keeps_only_that_structure() {
        // Lane L32's "按模板聚焦": the chip filters on the same structure key
        // the `×N` badge counts, so rows of other shapes drop out.
        let mut text = String::new();
        for id in 0..5 {
            text.push_str(&format!(
                "==>  Preparing: SELECT * FROM t WHERE id = ?\n==> Parameters: {id}(Integer)\n"
            ));
        }
        text.push_str(
            "==>  Preparing: SELECT * FROM other WHERE id = ?\n==> Parameters: 9(Integer)\n",
        );
        let rows = build_rows(&analysis_of(&text), false, 1000.0);
        let key = rows[0].n_plus_one_key.clone();
        assert!(!key.is_empty(), "the group row carries its template key");
        let filter = Filter {
            focus: Some(Focus {
                kind: FocusKind::Template,
                value: key.clone(),
            }),
            ..Filter::default()
        };
        let kept = filter_rows(&rows, &filter, 1000.0);
        assert_eq!(kept.len(), 5, "{:?}", kept.len());
        assert!(kept.iter().all(|row| row.n_plus_one_key == key));
        // The chip's kind survives the round trip the page uses.
        assert_eq!(FocusKind::Template.token(), "template");
        assert_eq!(FocusKind::parse("template"), Some(FocusKind::Template));
    }

    #[test]
    fn a_focus_chip_hides_rows_that_state_no_source() {
        let (_host, _guard) = test_host();
        let rows = build_rows_with(
            &analysis_of("Preparing: SELECT 1 FROM t\nParameters: 1(Long)\n"),
            None,
            None,
            &BTreeSet::new(),
            &BTreeSet::new(),
            true,
            1000.0,
        );
        let filter = Filter {
            focus: Some(Focus {
                kind: FocusKind::Method,
                value: "c.e.m.mapper.UserMapper#selectById".to_string(),
            }),
            ..Filter::default()
        };
        assert!(
            filter_rows(&rows, &filter, 1000.0).is_empty(),
            "a row without a method never matches a method chip"
        );
    }

    #[test]
    fn structure_fingerprint_folds_literals_but_not_identifiers() {
        // Same shape with different literals -> same fingerprint.
        assert_eq!(
            super::structure_fingerprint("SELECT * FROM t WHERE id = 1 AND name = 'a'"),
            super::structure_fingerprint("SELECT * FROM t WHERE id = 42 AND name = 'b'")
        );
        // Whitespace and a trailing terminator do not change the shape.
        assert_eq!(
            super::structure_fingerprint("SELECT  *  FROM t WHERE id = 1;"),
            super::structure_fingerprint("SELECT * FROM t WHERE id = 7")
        );
        // Different table / column / IN arity -> different fingerprints.
        assert_ne!(
            super::structure_fingerprint("SELECT * FROM a WHERE id = 1"),
            super::structure_fingerprint("SELECT * FROM b WHERE id = 1")
        );
        assert_ne!(
            super::structure_fingerprint("SELECT * FROM t WHERE id IN (1, 2)"),
            super::structure_fingerprint("SELECT * FROM t WHERE id IN (1, 2, 3)")
        );
        // A digit inside an identifier stays: `t2024` is not a literal.
        assert_ne!(
            super::structure_fingerprint("SELECT * FROM t2024 WHERE id = 1"),
            super::structure_fingerprint("SELECT * FROM t2025 WHERE id = 1")
        );
    }

    // Lane L2: the three display modes are pure functions of (text, mode,
    // dialect); these tests pin the boundaries the page relies on.

    #[test]
    fn single_line_summary_stops_at_the_first_newline_or_160_chars() {
        // Short statement, no newline: verbatim.
        assert_eq!(single_line_summary("SELECT 1"), "SELECT 1");
        // A newline inside the budget wins over the cap.
        assert_eq!(
            single_line_summary("SELECT 1\nFROM t"),
            "SELECT 1…",
            "the summary states that more followed"
        );
        // Exactly 160 characters: nothing was dropped, so no ellipsis.
        let exactly: String = "a".repeat(LIST_SINGLE_CHARS);
        assert_eq!(single_line_summary(&exactly), exactly);
        // One character past the cap: 160 characters plus the ellipsis.
        let longer: String = "b".repeat(LIST_SINGLE_CHARS + 1);
        let summary = single_line_summary(&longer);
        assert_eq!(summary.chars().count(), LIST_SINGLE_CHARS + 1);
        assert!(summary.ends_with('…'), "{summary}");
        // A newline at exactly the cap index is not "before the cap", so the
        // cap wins and the newline itself is not shown.
        let mut newline_at_cap: String = "c".repeat(LIST_SINGLE_CHARS);
        newline_at_cap.push('\n');
        newline_at_cap.push_str("tail");
        let summary = single_line_summary(&newline_at_cap);
        assert_eq!(summary.chars().count(), LIST_SINGLE_CHARS + 1);
        assert!(!summary.contains('\n'), "{summary}");
    }

    #[test]
    fn keyword_wrap_puts_each_major_clause_on_its_own_line() {
        let wrapped = keyword_wrap_sql("select id,name from t where a=1", "MySQL");
        assert!(wrapped.starts_with("SELECT "), "{wrapped}");
        assert!(wrapped.contains("\nFROM t"), "{wrapped}");
        assert!(wrapped.contains("\nWHERE a = 1"), "{wrapped}");
        assert_eq!(
            wrapped.lines().count(),
            3,
            "SELECT/FROM/WHERE are three clause lines: {wrapped}"
        );
        // A join modifier stays on the JOIN line, like the reference; SELECT,
        // FROM, LEFT JOIN and WHERE are four clause lines.
        let joined = keyword_wrap_sql(
            "select a.id from t1 a left join t2 b on a.id=b.id where a.x>0",
            "MySQL",
        );
        assert!(joined.contains("LEFT JOIN t2 b"), "{joined}");
        assert_eq!(joined.lines().count(), 4, "{joined}");
        // A string literal that contains a clause keyword is not split.
        let literal = keyword_wrap_sql("select id from t where note='from where' and x=1", "MySQL");
        assert!(literal.contains("'from where'"), "{literal}");
        assert!(!literal.contains("'from\n"), "{literal}");
    }

    #[test]
    fn keyword_wrap_passes_ddl_through_the_formatter() {
        // DDL has no DML clause keywords, and this port's formatter keeps a
        // definition list on one line. The DDL branch therefore returns the
        // formatter output untouched instead of joining lines that are not
        // continuations (the reference's column-per-line layout is a deviation
        // recorded for the lane, not something this function invents).
        let ddl = keyword_wrap_sql(
            "create table t (id int, name varchar(64), created_at datetime)",
            "MySQL",
        );
        assert!(ddl.starts_with("CREATE TABLE"), "{ddl}");
        assert_eq!(
            ddl,
            formatted_sql(
                "create table t (id int, name varchar(64), created_at datetime)",
                "MySQL"
            )
        );
        assert!(ddl.contains("created_at"), "{ddl}");
    }

    #[test]
    fn keyword_wrap_folds_after_three_lines_and_counts_the_rest() {
        assert_eq!(
            fold_keyword_wrap("SELECT a\nFROM t"),
            ("SELECT a\nFROM t".to_string(), String::new())
        );
        assert_eq!(
            fold_keyword_wrap("SELECT a\nFROM t\nWHERE a = 1"),
            ("SELECT a\nFROM t\nWHERE a = 1".to_string(), String::new()),
            "three lines are shown in full"
        );
        assert_eq!(
            fold_keyword_wrap("SELECT a\nFROM t\nWHERE a = 1\nGROUP BY a\nORDER BY a"),
            (
                "SELECT a\nFROM t\nWHERE a = 1".to_string(),
                " … (+2)".to_string()
            ),
            "the tail counts every hidden clause line"
        );
    }

    #[test]
    fn display_sql_modes_produce_the_expected_shape() {
        let sql = "select id,name from t where a=1";
        let (single, tail) = list_display_sql(sql, "single", "MySQL");
        assert_eq!(tail, "");
        assert!(!single.contains('\n'), "{single}");
        let (wrapped, tail) = list_display_sql(sql, "keyword_wrap", "MySQL");
        assert_eq!(tail, "", "three clauses fit without a tail");
        assert_eq!(wrapped.lines().count(), 3, "{wrapped}");
        let (formatted, tail) = list_display_sql(sql, "formatted", "MySQL");
        assert_eq!(tail, "");
        assert!(
            formatted.lines().count() >= 4,
            "the full formatter breaks the column list too: {formatted}"
        );
        // An unknown dialect falls back rather than dropping the text.
        let (fallback, _) = list_display_sql(sql, "keyword_wrap", "NoSuchDialect");
        assert!(fallback.contains("SELECT"), "{fallback}");
    }

    // -----------------------------------------------------------------------
    // 调用栈摘要切帧（A2）：agent 的 `sd` 用 `<-` 连接，栈顶在左
    // -----------------------------------------------------------------------

    /// 真机增强通道行的那种形态：`<-` 串联三帧，类/方法/行号各归各位。
    #[test]
    fn stack_frames_splits_the_arrow_joined_digest() {
        let frames = stack_frames(
            "com.example.web.UserController#page:88<-com.example.service.UserService#load:17<-com.example.mapper.UserMapper#selectById:42",
        );
        assert_eq!(frames.len(), 3, "{frames:?}");
        assert_eq!(frames[0].class_name, "com.example.web.UserController");
        assert_eq!(frames[0].method, "page");
        assert_eq!(frames[0].line, 88);
        assert_eq!(frames[1].class_name, "com.example.service.UserService");
        assert_eq!(frames[1].method, "load");
        assert_eq!(frames[1].line, 17);
        assert_eq!(frames[2].class_name, "com.example.mapper.UserMapper");
        assert_eq!(frames[2].method, "selectById");
        assert_eq!(frames[2].line, 42);
        // `text` 是展示用的 `类#方法`，不含行号、不含 `<-`。
        assert_eq!(
            frames[0].class_method,
            "com.example.web.UserController#page"
        );
    }

    /// 中段省略标记 `<…中间省略 N 帧…>` 不是帧，跳过它，其余帧照常解析。
    #[test]
    fn stack_frames_skips_the_elision_segment() {
        let frames = stack_frames(
            "com.example.web.UserController#page:88<-<…中间省略 5 帧…><-com.example.mapper.UserMapper#selectById:42",
        );
        assert_eq!(frames.len(), 2, "{frames:?}");
        assert_eq!(frames[0].method, "page");
        assert_eq!(frames[1].class_name, "com.example.mapper.UserMapper");
        assert_eq!(frames[1].method, "selectById");
        assert_eq!(frames[1].line, 42);
    }

    /// 截断串（结尾 `…`）的末段一律丢弃：它要么是带标记的完整帧、要么是
    /// 被字符预算切在半截的半帧，半截方法名展示出来会造假。
    #[test]
    fn stack_frames_drops_the_last_segment_of_a_truncated_digest() {
        // 触顶：末段是带 `…` 的完整帧，仍按丢弃处理。
        let frames = stack_frames("a.One#one:1<-b.Two#two:2<-c.Three#three:3…");
        assert_eq!(frames.len(), 2, "{frames:?}");
        assert_eq!(frames[0].method, "one");
        assert_eq!(frames[1].method, "two");

        // 硬截：末段是半帧 `d.Four#fo`（无行号、方法名残缺），丢弃后不留残帧。
        let frames = stack_frames("a.One#one:1<-b.Two#two:2<-c.Three#three:3<-d.Four#fo…");
        assert_eq!(frames.len(), 3, "{frames:?}");
        assert_eq!(frames[2].method, "three");
        assert_eq!(frames[2].line, 3);

        // 只有一帧且被截断：末段就是那一帧，答案为空。
        assert!(stack_frames("a.One#one:1…").is_empty());
    }

    /// 换行旧形态仍然工作（没有 `<-` 才走换行切）。
    #[test]
    fn stack_frames_still_reads_a_newline_digest() {
        let frames = stack_frames(
            "com.example.UserMapper#selectById:42\ncom.example.UserService#load:17\n\nnot a frame\n",
        );
        assert_eq!(frames.len(), 2, "{frames:?}");
        assert_eq!(frames[0].class_name, "com.example.UserMapper");
        assert_eq!(frames[0].method, "selectById");
        assert_eq!(frames[0].line, 42);
        assert_eq!(frames[1].class_name, "com.example.UserService");
        assert_eq!(frames[1].method, "load");
        assert_eq!(frames[1].line, 17);
    }

    /// 垃圾串一律解析失败、跳过，不 panic（含帧里带 `<`/`>` 的畸形串）。
    #[test]
    fn stack_frames_answers_empty_for_a_garbage_digest() {
        for digest in [
            "",
            "   ",
            "…",
            "<-<-<-",
            "no-class-method-line",
            "Foo#bar:",             // 没有行号
            "Foo#bar:abc",          // 行号不是数字
            "Foo#bar:-1",           // 负数不是 u32
            "#bar:1",               // 没有类
            "Foo#:1",               // 没有方法
            "Foo#bar:1<-<-Foo#bar", // 混进无行号段
            "at java.base/java.lang.Thread.run(Thread.java:1583)",
            "Foo<bar>#baz:1",        // 尖括号畸形：不 panic
            "Foo#bar:1<->Foo#baz:2", // 多出来的 `>` 只影响那一段
        ] {
            let frames = stack_frames(digest);
            assert!(
                frames.is_empty() || frames.iter().all(|f| !f.method.contains("<-")),
                "{digest:?} → {frames:?}"
            );
        }
        // 明确的空答案用例（不含任何可解析段）。
        for digest in [
            "",
            "   ",
            "…",
            "<-<-<-",
            "Foo#bar:",
            "Foo#bar:abc",
            "#bar:1",
            "Foo#:1",
        ] {
            assert!(stack_frames(digest).is_empty(), "{digest:?} 应当没有帧");
        }
    }

    /// 上限仍是 [`STACK_FRAME_LIMIT`]：外来生产方发多长的串都不能让弹层无界。
    #[test]
    fn stack_frames_caps_both_digest_shapes() {
        let arrow = (0..STACK_FRAME_LIMIT + 8)
            .map(|i| format!("pkg.Cls{i}#m{i}:{i}"))
            .collect::<Vec<_>>()
            .join("<-");
        let frames = stack_frames(&arrow);
        assert_eq!(frames.len(), STACK_FRAME_LIMIT);
        assert_eq!(frames[0].method, "m0", "栈顶在左，截的是尾部");

        // 换行旧形态同样有上限。
        let lines = (0..STACK_FRAME_LIMIT + 8)
            .map(|i| format!("pkg.Cls{i}#m{i}:{i}"))
            .collect::<Vec<_>>()
            .join("\n");
        assert_eq!(stack_frames(&lines).len(), STACK_FRAME_LIMIT);
    }

    // A1（增强捕获独立立项）: the enhanced channel's rows state where they came
    // from, off the agent's own facts
    // -----------------------------------------------------------------------

    /// The agent's `cands` row that states both a class and a method.
    fn candidate(class: Option<&str>, method: Option<&str>) -> crate::core::log::SourceCandidate {
        crate::core::log::SourceCandidate {
            file: "src/main/java/cn/song/WrapperExtController.java".to_string(),
            line: 145,
            class_name: class.map(str::to_string),
            method: method.map(str::to_string),
        }
    }

    /// One enhanced-channel statement with the given facts: the text is the
    /// agent's own (`Preparing:` / `Parameters:`, no logger anywhere), so the
    /// parser states no source and the row's provenance can only come from the
    /// side channel.
    fn enhanced_row(facts: RowFacts) -> PanelRow {
        const TEXT: &str = "==>  Preparing: SELECT id FROM users WHERE id = ?\n\
==> Parameters: 1(Long)\n";
        let analysis = analysis_of(TEXT);
        let mut row_db = RowDb::default();
        for entry in &analysis.entries {
            row_db.insert_facts(entry.line_no, facts.clone());
        }
        build_rows_with(
            &analysis,
            None,
            Some(&row_db),
            &BTreeSet::new(),
            &BTreeSet::new(),
            false,
            1000.0,
        )
        .into_iter()
        .next()
        .expect("one row")
    }

    /// A1: `cands` names the frame off the real call stack, so the enhanced row
    /// gets a `focus_key` — the fully qualified class and the method, with the
    /// simple name for the row header. Before this the row had none at all: the
    /// agent's text carries no logger, so `source_of_line` found nothing.
    #[test]
    fn an_enhanced_row_takes_its_source_from_the_agent_candidates() {
        let row = enhanced_row(RowFacts {
            source_candidates: vec![candidate(
                Some("cn.song.mybatisplus.visualizer.demo.WrapperExtController"),
                Some("xmlPage"),
            )],
            aggregated: 1,
            ..RowFacts::default()
        });
        assert_eq!(
            row.focus_key().as_deref(),
            Some("cn.song.mybatisplus.visualizer.demo.WrapperExtController#xmlPage"),
            "cands' first class+method pair is the row's source"
        );
        assert_eq!(
            row.class_simple(),
            "WrapperExtController",
            "the header shows the simple name"
        );
        assert_eq!(row.method(), "xmlPage");
        assert_eq!(
            row.class_name(),
            "cn.song.mybatisplus.visualizer.demo.WrapperExtController",
            "the class name is kept as the agent wrote it"
        );
        let source = row.source_ref().expect("a source");
        assert_eq!(source.key(), row.focus_key().unwrap());
    }

    /// A candidate with a file but no class or no method names no method, so it
    /// is skipped: the *next* candidate that does state both wins, and a list of
    /// half-candidates yields nothing rather than a made-up source.
    #[test]
    fn candidates_missing_a_class_or_a_method_are_skipped_not_guessed() {
        let only_files = enhanced_row(RowFacts {
            source_candidates: vec![
                candidate(None, None),
                candidate(Some("  "), Some("xmlPage")),
                candidate(Some("cn.song.WrapperExtController"), None),
            ],
            aggregated: 1,
            ..RowFacts::default()
        });
        assert_eq!(
            only_files.focus_key(),
            None,
            "no candidate states a class *and* a method"
        );

        let mixed = enhanced_row(RowFacts {
            source_candidates: vec![
                candidate(None, None),
                candidate(Some("cn.song.WrapperExtController"), Some("xmlPage")),
            ],
            aggregated: 1,
            ..RowFacts::default()
        });
        assert_eq!(
            mixed.focus_key().as_deref(),
            Some("cn.song.WrapperExtController#xmlPage"),
            "the first usable candidate wins: {mixed:?}"
        );
    }

    /// A1: with no usable candidate the agent's `mk` is the fallback. It is
    /// `{SimpleClass}#{method}` with no package, so the source's class name is
    /// exactly what the agent wrote and the simple name is the same.
    #[test]
    fn an_enhanced_row_falls_back_to_the_agent_method_key() {
        let row = enhanced_row(RowFacts {
            method_key: Some("WrapperExtServiceImpl#selectX".to_string()),
            aggregated: 1,
            ..RowFacts::default()
        });
        assert_eq!(
            row.focus_key().as_deref(),
            Some("WrapperExtServiceImpl#selectX")
        );
        assert_eq!(row.class_simple(), "WrapperExtServiceImpl");
        assert_eq!(row.class_name(), "WrapperExtServiceImpl");
        assert_eq!(row.method(), "selectX");
    }

    /// The two sources have one order: a usable candidate beats `mk` (it names
    /// the real call-stack frame, `mk` is the agent's own attribution), and `mk`
    /// still fills the gap an unusable candidate list leaves.
    #[test]
    fn the_candidate_wins_over_the_method_key() {
        let row = enhanced_row(RowFacts {
            source_candidates: vec![candidate(
                Some("cn.song.WrapperExtController"),
                Some("xmlPage"),
            )],
            method_key: Some("WrapperExtServiceImpl#selectX".to_string()),
            aggregated: 1,
            ..RowFacts::default()
        });
        assert_eq!(
            row.focus_key().as_deref(),
            Some("cn.song.WrapperExtController#xmlPage")
        );
    }

    /// A row whose facts name no class/method at all stays empty: no candidate,
    /// no `mk`, no source. Console rows and older agents are this case, and the
    /// panel's jump items must stay disabled for them (never a guess).
    #[test]
    fn a_row_without_source_facts_still_states_no_source() {
        let plain = enhanced_row(RowFacts {
            thread: Some("http-nio-8080-exec-1".to_string()),
            aggregated: 1,
            ..RowFacts::default()
        });
        assert_eq!(plain.focus_key(), None, "no cands, no mk → no source");
        assert_eq!(plain.source_ref(), None);

        // A malformed `mk` names nothing either.
        for bad in [
            "WrapperExtController",
            "WrapperExtController#",
            "#xmlPage",
            "  ",
        ] {
            let row = enhanced_row(RowFacts {
                method_key: Some(bad.to_string()),
                aggregated: 1,
                ..RowFacts::default()
            });
            assert_eq!(row.focus_key(), None, "mk {bad:?} names no class#method");
        }
    }

    /// The console channel's own reading is untouched: a row whose *text* states
    /// a logger keeps it, whatever the agent's facts say, because
    /// `LineSource::fill_from` only fills a field the line left `None`. This is
    /// the "既有控制台行为不能变" half of A1.
    #[test]
    fn a_console_row_keeps_its_logger_source_over_the_agent_facts() {
        const TEXT: &str = "2026-11-25 21:00:01.001 DEBUG 4242 --- [nio-8080-exec-1] \
c.e.m.mapper.UserMapper.selectById : ==>  Preparing: SELECT id FROM users WHERE id = ?\n\
2026-11-25 21:00:01.002 DEBUG 4242 --- [nio-8080-exec-1] \
c.e.m.mapper.UserMapper.selectById : ==> Parameters: 1(Long)\n";
        let parsed =
            crate::core::log::parse_with_sources(TEXT, &crate::core::log::ParseOptions::default());
        // With no facts the logger alone names the source.
        let plain = build_rows_with(
            &parsed.analysis,
            Some(&parsed.sources),
            None,
            &BTreeSet::new(),
            &BTreeSet::new(),
            false,
            1000.0,
        );
        assert_eq!(
            plain[0].focus_key().as_deref(),
            Some("c.e.m.mapper.UserMapper#selectById"),
            "the console reading is unchanged"
        );

        // And the facts of the same line cannot overwrite it.
        let mut row_db = RowDb::default();
        for entry in &parsed.analysis.entries {
            row_db.insert_facts(
                entry.line_no,
                RowFacts {
                    source_candidates: vec![candidate(
                        Some("cn.song.WrapperExtController"),
                        Some("xmlPage"),
                    )],
                    method_key: Some("WrapperExtServiceImpl#selectX".to_string()),
                    aggregated: 1,
                    ..RowFacts::default()
                },
            );
        }
        let rows = build_rows_with(
            &parsed.analysis,
            Some(&parsed.sources),
            Some(&row_db),
            &BTreeSet::new(),
            &BTreeSet::new(),
            false,
            1000.0,
        );
        assert_eq!(
            rows[0].focus_key().as_deref(),
            Some("c.e.m.mapper.UserMapper#selectById"),
            "the logger the line printed wins: {}",
            rows[0].focus_key().unwrap_or_default()
        );
    }

    /// A8: the agent's `ff` mark reaches the row, and only the marked frame
    /// carries it.
    #[test]
    fn a_frame_the_agent_fell_back_to_is_marked_on_the_row() {
        const TEXT: &str = "==>  Preparing: SELECT id FROM users WHERE id = ?\n\
==> Parameters: 1(Long)\n\
==>  Preparing: SELECT 1 FROM dual\n\
==> Parameters: \n";
        let analysis = analysis_of(TEXT);
        let marked_line = analysis.entries[0].line_no;
        let plain_line = analysis.entries[1].line_no;
        let mut row_db = RowDb::default();
        row_db.insert_frame_fallback(marked_line);
        let rows = build_rows_with(
            &analysis,
            None,
            Some(&row_db),
            &BTreeSet::new(),
            &BTreeSet::new(),
            false,
            1000.0,
        );
        let marked = rows
            .iter()
            .find(|row| row.line_no == marked_line)
            .expect("the marked row");
        let plain = rows
            .iter()
            .find(|row| row.line_no == plain_line)
            .expect("the plain row");
        assert!(marked.frame_fallback(), "ff marks the row it came with");
        assert!(!plain.frame_fallback(), "an unmarked frame stays ordinary");
        // Without the side channel nothing is marked.
        let rows = build_rows(&analysis, false, 1000.0);
        assert!(rows.iter().all(|row| !row.frame_fallback()));
    }

    /// A8: the mark follows its line when the buffer drops its head — the same
    /// shift the badges and the seven-key facts go through.
    #[test]
    fn the_frame_fallback_mark_moves_with_a_head_trim() {
        let mut db = RowDb::default();
        db.insert_frame_fallback(3);
        db.insert_frame_fallback(9);
        db.shift(2);
        assert!(db.frame_fallback(1), "3 → 1: the mark moved down by two");
        assert!(db.frame_fallback(7), "9 → 7");
        assert!(
            !db.frame_fallback(3),
            "the old line number is not left behind"
        );
        // A mark inside the dropped head goes with it.
        let mut db = RowDb::default();
        db.insert_frame_fallback(1);
        db.shift(4);
        assert!(!db.frame_fallback(1));
        assert!(db.is_empty(), "nothing is left to remember");
    }
}
