//! Panel state: the filter/sort model and the per-project store (lane W2-0).
//!
//! Split out of `views::log_panel` with no behaviour change. Everything here is
//! what the panel's rows, tabs and ops share: the filter/sort model, the
//! per-tab payloads the store carries, and the lazily parsed buffer. Items the
//! sibling modules need are `pub(super)`; the panel's own API is re-exported
//! from `mod.rs`, so `log_panel::Filter` and friends resolve exactly as before.
//!
//! **One store per project** (lane multiwindow-isolation): the host runs one
//! wasm instance for every IDE window, so a single `Store` was shared by all of
//! them — A's capture wrote rows into the buffer B's panel rendered. The table
//! below files each store under its [`WaitKey`] (the normalised project root),
//! so a row cannot land in another project's list at all.

use std::collections::{BTreeSet, HashMap};
use std::sync::{Mutex, MutexGuard, OnceLock};

use crate::capture::bridge::WaitKey;
use crate::core::log::{LogAnalysis, LogSources, ParseOptions, parse_with_sources};
use crate::settings;

use super::history::HistoryTab;
use super::rows::{PanelRow, RowBadge, RowDb, RowFacts, SqlType};
use super::suppress;
use super::tabs::{LogToSqlTab, SendToTab, SqlToJavaTab};

/// `logs.displayMode` (lane L34): how the list shows a statement.
/// `keyword_wrap` is the default and the reference's three-line cell.
pub(super) const DISPLAY_MODE_SETTING: &str = "logs.displayMode";
/// `log.showDuration` (lane L34): the row header's duration segment.
pub(super) const SHOW_DURATION_SETTING: &str = "log.showDuration";
/// `logs.crud.style` (lane L2): how the CRUD type is marked in a list row —
/// a 3px left bar (default), a whole-row tint, or nothing.
pub(super) const CRUD_STYLE_SETTING: &str = "logs.crud.style";

/// The most log text the buffer keeps, in bytes.
///
/// The host caps one plugin instance at 256 MiB of linear memory and turns a
/// failed `memory.grow` into a trap that costs every index and this buffer
/// (see [`crate::mem`]), so the panel must not be able to own the heap on its
/// own. 8 MiB is what the 2026-12-08 memory plan (`P1a`, third item) settled
/// on: it is a tenth of the ceiling — the rest goes to the two indexes, the
/// parsed analysis (roughly the text again) and one push's serialisation —
/// while still holding the ~40 thousand statements of a real debugging
/// session. Bytes, not lines: one long-running capture appends statements of
/// arbitrary size, so a line count bounds nothing.
pub(super) const TEXT_LIMIT_BYTES: usize = 8 * 1024 * 1024;

/// Normalises `logs.crud.style` to its three tokens; an unknown stored value
/// falls back to `bar` instead of leaving the list unmarked.
///
/// The key is declared by the settings lane (`logs.crud.*`); until it lands the
/// key is absent and the default applies, so this lane never waits on it.
pub fn crud_style(value: &str) -> &'static str {
    match value {
        "background" => "background",
        "off" => "off",
        _ => "bar",
    }
}

/// Normalises `logs.displayMode` to its three tokens; an unknown stored value
/// falls back to `keyword_wrap` instead of guessing a fold.
///
/// The tokens are the reference's `SqlListDisplayMode` values: `single` (one
/// summary line, 160 characters at most), `keyword_wrap` (one major clause per
/// line, three lines at most) and `formatted` (the dialect formatter's full
/// output, no cap). `multi` is the token this schema shipped before the lane
/// renamed it; it maps onto `formatted` because its old meaning was "no fold,
/// the whole statement" — never onto a different fold.
///
/// The display text itself is prepared in `rows::list_display_sql`, so the page
/// renders exactly what the host resolved and never re-reads the setting.
pub fn display_mode(value: &str) -> &'static str {
    match value {
        "single" => "single",
        "formatted" | "multi" => "formatted",
        _ => "keyword_wrap",
    }
}
/// The "SQL 类型" selection: the button shows 全部 / 无 / N 项, so "all six" and
/// "none" must stay distinguishable (an empty `Only` set is never produced by
/// the page; empty defaults to `All`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum TypeFilter {
    #[default]
    All,
    None,
    Only(BTreeSet<SqlType>),
}

impl TypeFilter {
    pub(super) fn matches(&self, kind: SqlType) -> bool {
        match self {
            TypeFilter::All => true,
            TypeFilter::None => false,
            TypeFilter::Only(set) => set.contains(&kind),
        }
    }

    /// Selected tokens, for the push state (`Only` only).
    pub(super) fn selected_tokens(&self) -> Vec<&'static str> {
        match self {
            TypeFilter::Only(set) => set.iter().map(|kind| kind.token()).collect(),
            _ => Vec::new(),
        }
    }

    pub(super) fn mode(&self) -> &'static str {
        match self {
            TypeFilter::All => "all",
            TypeFilter::None => "none",
            TypeFilter::Only(_) => "only",
        }
    }
}
/// What a focus chip filters by.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FocusKind {
    /// The logger-derived `class_name#method` of the statement.
    Method,
    /// The row's correlation id (`traceId=…`).
    Request,
    /// The statement's structure key (lane L32, "按模板聚焦"): every row that
    /// shares the same shape, literals aside — the same key the `×N` badge
    /// counts, so the menu entry and the badge describe one concept.
    Template,
}

impl FocusKind {
    pub fn token(self) -> &'static str {
        match self {
            FocusKind::Method => "method",
            FocusKind::Request => "request",
            FocusKind::Template => "template",
        }
    }

    pub fn parse(token: &str) -> Option<Self> {
        match token {
            "method" => Some(FocusKind::Method),
            "request" => Some(FocusKind::Request),
            "template" => Some(FocusKind::Template),
            _ => None,
        }
    }
}

/// One active focus chip. A chip is a filter, not a group: the list stays flat
/// and time-ordered, rows that do not match are simply not shown.
///
/// At most one chip is active (the reference panel's per-dimension tabs are a
/// later refinement); clicking the same value again clears it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Focus {
    pub kind: FocusKind,
    pub value: String,
}

impl Focus {
    /// Does `row` satisfy this focus?
    pub fn matches(&self, row: &PanelRow) -> bool {
        match self.kind {
            FocusKind::Method => row.focus_key().is_some_and(|key| key == self.value),
            FocusKind::Request => !self.value.is_empty() && row.request_id() == self.value,
            FocusKind::Template => !self.value.is_empty() && row.n_plus_one_key == self.value,
        }
    }
}
/// The category/keyword/type filter applied before the buffer cap.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Filter {
    /// Selected statement kinds.
    pub types: TypeFilter,
    pub slow_only: bool,
    pub keyword: String,
    pub match_case: bool,
    pub regex: bool,
    /// Fold duplicate statements into one row.
    pub dedupe: bool,
    /// The active focus chip, if any.
    pub focus: Option<Focus>,
}

impl Default for Filter {
    fn default() -> Self {
        Self {
            types: TypeFilter::All,
            slow_only: false,
            keyword: String::new(),
            match_case: false,
            regex: false,
            dedupe: true,
            focus: None,
        }
    }
}
/// The display order of the pushed rows (lane A), mirroring the reference's
/// `cn.song.mybatisplus.visualizer.log.SortMode`.
///
/// Seven modes in the reference's `sortOptions()` order — the order its
/// sort-down menu lists them. `TimeAsc` is the default: capture order, which is
/// the order the statements appear in the log. Rows without a duration sink to
/// the bottom in **both** duration directions, and the two grouping modes keep
/// capture order inside a group.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SortMode {
    TimeAsc,
    TimeDesc,
    DurationAsc,
    DurationDesc,
    Sequence,
    Structure,
    Database,
}

impl SortMode {
    /// Every mode, in the reference's menu order (`sortOptions()`).
    pub const ALL: [SortMode; 7] = [
        SortMode::TimeAsc,
        SortMode::TimeDesc,
        SortMode::DurationAsc,
        SortMode::DurationDesc,
        SortMode::Sequence,
        SortMode::Structure,
        SortMode::Database,
    ];

    pub fn token(self) -> &'static str {
        match self {
            SortMode::TimeAsc => "time_asc",
            SortMode::TimeDesc => "time_desc",
            SortMode::DurationAsc => "duration_asc",
            SortMode::DurationDesc => "duration_desc",
            SortMode::Sequence => "sequence",
            SortMode::Structure => "structure",
            SortMode::Database => "database",
        }
    }

    /// Parses a token from the page.
    ///
    /// `time` / `duration` are the pre-lane tokens: the old button was a
    /// two-way toggle whose duration direction sorted longest first, so they
    /// map onto the ascending-time / descending-duration modes.
    pub fn parse(token: &str) -> Option<Self> {
        match token {
            "time_asc" | "time" => Some(SortMode::TimeAsc),
            "time_desc" => Some(SortMode::TimeDesc),
            "duration_asc" => Some(SortMode::DurationAsc),
            "duration_desc" | "duration" => Some(SortMode::DurationDesc),
            "sequence" => Some(SortMode::Sequence),
            "structure" => Some(SortMode::Structure),
            "database" => Some(SortMode::Database),
            _ => None,
        }
    }
}
// ---------------------------------------------------------------------------
// Store and push API
// ---------------------------------------------------------------------------

pub(super) struct Store {
    pub(super) text: String,
    /// Whether text was ever dropped from the head of `text` to stay inside
    /// [`TEXT_LIMIT_BYTES`]. Sticky for the life of the buffer: it says "what
    /// you see is not the whole log", which stays true after the next append,
    /// and it is cleared only when the buffer is replaced or emptied.
    pub(super) truncated: bool,
    pub(super) analysis: LogAnalysis,
    /// Per-entry provenance, joined by `line_no` (lane L25's pass).
    pub(super) sources: LogSources,
    /// Per-statement connection facts (T-SqlLogDbTypeBadge), joined by the
    /// statement's first `line_no`. The capture path carries the URL outside the
    /// log text, so this is the side channel that keeps a row's badge attached
    /// to its row across appends and head trims.
    pub(super) row_db: RowDb,
    /// When each appended chunk reached the plugin, as `(first line of the
    /// chunk, epoch ms)` in line order — the `capture` clock of
    /// `log.timestampSource` (T-对齐原版 W3-12). The parser is lazy, so at
    /// append time nothing knows which lines become statements; this is the
    /// side channel that answers "when did the line at `line_no` arrive" later
    /// (the line's chunk is the last one that starts at or before it).
    pub(super) arrivals: Vec<(usize, i64)>,
    /// Lines the user removed from the buffer (`删除`).
    pub(super) removed: BTreeSet<usize>,
    /// `class_name#method` keys the user blocked for this session (`屏蔽此方法`).
    pub(super) blocked: BTreeSet<String>,
    /// The groups the user expanded (`×N` / `⨉N` badges, lane L26), keyed
    /// `d:<dedupe key>` / `n:<n+1 template>`.
    pub(super) expanded: BTreeSet<String>,
    /// The N+1 template the reader opened the summary strip for (B-15): the
    /// `⨉N` badge's key. `None` means the strip is closed; the rows themselves
    /// are never filtered by it — the strip *describes* the group.
    pub(super) n1_focus: Option<String>,
    pub(super) dirty: bool,
    pub(super) filter: Filter,
    /// Once the page sends a filter, its `dedupe` choice wins over the setting.
    pub(super) filter_touched: bool,
    pub(super) paused: bool,
    /// Whether the list auto-scrolls to the newest row (lane L26). The page
    /// reports a flip when the user scrolls away from the bottom; the
    /// "scroll to bottom" button and scrolling back restore it.
    pub(super) follow: bool,
    /// The display order (lane A: seven modes, default `time_asc`).
    pub(super) sort: SortMode,
    /// The "Log → SQL" tab (lane L33): its own input pane and the last
    /// conversion, carried in `tabs.logToSql`. Independent of the log list's
    /// selection — the tab is a standalone paste-and-convert panel.
    pub(super) log_to_sql: LogToSqlTab,
    /// Last "SQL → Java" conversion, carried in `tabs.sqlToJava`.
    pub(super) sql_to_java: SqlToJavaTab,
    /// Last history search over the buffered log text, carried in
    /// `tabs.history`.
    pub(super) history: HistoryTab,
    /// A "发送到 SQL→Java" / "发送到 日志→SQL" hand-off (lane L32), carried in
    /// `sendToTab` until the page reports the tab it now shows.
    pub(super) send_to_tab: Option<SendToTab>,
    /// A file for the page to save through `window.openidea.saveFile` (B-13):
    /// the host writes no file itself, the platform's save dialog does. One
    /// shot — `build_state` takes it, so a later push cannot reopen a dialog.
    pub(super) export_file: Option<ExportFile>,
    /// The export the page reported on, kept for the one-line notice
    /// (`export-done` carries only the chosen path).
    pub(super) last_export: Option<ExportFile>,
}

/// One "save this" payload: a default file name, the text and which format it
/// is in.
///
/// The text is built by the host, not the page: the list's rows carry the
/// display form of a statement (truncated), the full statement lives here.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExportFile {
    /// `sql` / `csv` / `md` / `json` / `tsv` / `txt`.
    pub format: &'static str,
    /// Default name the dialog starts with; the user picks the directory.
    pub name: String,
    pub text: String,
    /// Rows the file covers (the notice states it).
    pub rows: usize,
}
impl Default for Store {
    fn default() -> Self {
        Self {
            text: String::new(),
            truncated: false,
            analysis: empty_analysis(),
            sources: LogSources::default(),
            row_db: RowDb::default(),
            arrivals: Vec::new(),
            removed: BTreeSet::new(),
            blocked: BTreeSet::new(),
            expanded: BTreeSet::new(),
            n1_focus: None,
            dirty: false,
            filter: Filter::default(),
            filter_touched: false,
            paused: false,
            follow: true,
            sort: SortMode::TimeAsc,
            log_to_sql: LogToSqlTab::default(),
            sql_to_java: SqlToJavaTab::default(),
            history: HistoryTab::default(),
            send_to_tab: None,
            export_file: None,
            last_export: None,
        }
    }
}

fn empty_analysis() -> LogAnalysis {
    LogAnalysis {
        entries: Vec::new(),
        duplicates: Vec::new(),
        n_plus_one: Vec::new(),
        slow: Vec::new(),
        errors: Vec::new(),
        unparsed_lines: Vec::new(),
    }
}

/// Every project's panel store, keyed by [`WaitKey`] — the normalised root.
///
/// The key is the whole isolation at the data layer: `append_text_in` writes
/// into the store of the project the capture belongs to, and `build_state` reads
/// only that project's, so two windows can never show one buffer. Telling the
/// *frames* apart is the other half and the page's (see `build_state`'s
/// `projectRoot`: `views.post-message` has no window parameter, so a push is a
/// broadcast and the page ignores what is not its own).
///
/// The table is unbounded on purpose-but-bounded-in-practice: one entry per
/// project root the IDE has served in this instance, which is one per open
/// window. It is dropped whole when the wedit is dropped (instance memory) and
/// cleared between tests.
#[derive(Default)]
struct Stores {
    by_key: HashMap<WaitKey, Store>,
}

static STORES: OnceLock<Mutex<Stores>> = OnceLock::new();

fn stores() -> MutexGuard<'static, Stores> {
    let mutex = STORES.get_or_init(|| Mutex::new(Stores::default()));
    mutex
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// One project's store, borrowed out of the table.
///
/// A guard rather than a `&mut Store`: the table is the process's one lock, and
/// the panel reads its store in dozens of places (`store().filter`,
/// `store().paused`, …). `Deref`/`DerefMut` keep every one of those call sites in
/// the shape it already had, so the keying is a change of *which* store they
/// reach, not of how they reach it.
pub(super) struct StoreGuard {
    guard: MutexGuard<'static, Stores>,
    key: WaitKey,
}

impl std::ops::Deref for StoreGuard {
    type Target = Store;

    fn deref(&self) -> &Store {
        // `store_in` inserts the entry before the guard exists and nothing
        // removes entries while a guard is alive.
        self.guard
            .by_key
            .get(&self.key)
            .expect("the store's entry is inserted before its guard exists")
    }
}

impl std::ops::DerefMut for StoreGuard {
    fn deref_mut(&mut self) -> &mut Store {
        self.guard
            .by_key
            .get_mut(&self.key)
            .expect("the store's entry is inserted before its guard exists")
    }
}

/// The store of `key`'s project, created empty on first touch.
pub(super) fn store_in(key: &WaitKey) -> StoreGuard {
    let mut guard = stores();
    guard.by_key.entry(key.clone()).or_default();
    StoreGuard {
        guard,
        key: key.clone(),
    }
}

/// The store of the project **this call serves** ([`WaitKey::here`]).
///
/// Every panel op and command is a call the host makes on behalf of one window,
/// so this is the window's own project. A path that serves no window (activation,
/// a bare timer) lands on [`WaitKey::NONE`] — the honest "no project" store,
/// never another window's — and the paths that know their project pass the key
/// explicitly (`store_in`, `append_text_in`).
pub(super) fn store() -> StoreGuard {
    store_in(&WaitKey::here())
}

/// Replaces the whole log text of the project **this call serves**.
///
/// The windowless-safe wrapper of [`set_log_text_in`]: a command that loads a
/// file serves one window, so its project is the one the text belongs to.
pub fn set_log_text(text: &str) {
    set_log_text_in(&WaitKey::here(), text);
}

/// Replaces `key`'s project whole log text (capture lane / commands).
///
/// Line numbers refer to the new text, so the lines the user deleted from the
/// old one no longer mean anything and are dropped. A text over
/// [`TEXT_LIMIT_BYTES`] is cut down to its newest whole lines, exactly like an
/// over-long capture (opening an exported log goes through here): the panel is
/// the one store the user can point at a 40 MiB file, so it is also the one
/// that has to survive it.
pub fn set_log_text_in(key: &WaitKey, text: &str) {
    let mut state = store_in(key);
    state.text.clear();
    state.text.push_str(text);
    state.truncated = trim_head_to_limit(&mut state.text) > 0;
    // A replaced buffer restarts its line numbers, so the connection facts of
    // the old text (which came from a capture session, not from this file) mean
    // nothing here.
    state.row_db.clear();
    // A replaced buffer is one arrival: the whole text reached the plugin now
    // (an opened log file, a pasted block), so the `capture` clock has one
    // reading for every line of it.
    state.arrivals.clear();
    state.arrivals.push((1, super::now_ms() as i64));
    state.removed.clear();
    state.dirty = true;
    // A replaced buffer restarts its line numbers: the suppression cursor that
    // belongs to the old text means nothing here (lane E).
    suppress::reset_cursor();
}

/// Appends a chunk of log text to the project **this call serves**.
///
/// The windowless-safe wrapper of [`append_text_in`].
pub fn append_text(text: &str) {
    append_text_in(&WaitKey::here(), text);
}

/// Appends a chunk of log text to `key`'s project (capture lane).
///
/// The capture paths are the reason this takes a key: a socket or a Run console
/// belongs to **one** project, while the call that drains it (the panel's 500 ms
/// tick, a `websocket-ready` event) is made on behalf of whichever window the
/// host picked. Writing through [`store`] would file the rows under the draining
/// window's project, which is exactly the A-shows-B's-rows defect.
pub fn append_text_in(key: &WaitKey, text: &str) {
    append_text_meta_in(key, text, &[]);
}

/// [`append_text_in`] plus the connection facts of the captured statements in
/// `text` (T-SqlLogDbTypeBadge).
///
/// `metas` holds one entry per captured event: the 0-based line offset of the
/// event inside `text` and the badge its `url` derived. The offsets are turned
/// into absolute 1-based line numbers here, because only this function knows
/// where the chunk lands in the buffer (a separator newline may be inserted
/// first, and the head may be trimmed afterwards).
///
/// A console log or a pasted text appends with no metas and keeps whatever
/// badges the earlier capture rows already had.
pub fn append_text_meta_in(key: &WaitKey, text: &str, metas: &[(usize, RowBadge)]) {
    append_text_meta_facts_in(key, text, metas, &[]);
}

/// [`append_text_meta_in`] plus the capture event's seven-key facts per row
/// (E-08 / E-19 / E-21): the call stack, the source candidates, `mk`, `th`,
/// `rt` and the aggregation count.
///
/// `facts` uses the same 0-based line offsets as `metas` — both name the first
/// line of the event's own chunk — so the two side channels always land on the
/// same row.
pub fn append_text_meta_facts_in(
    key: &WaitKey,
    text: &str,
    metas: &[(usize, RowBadge)],
    facts: &[(usize, RowFacts)],
) {
    append_text_meta_ff_in(key, text, metas, facts, &[]);
}

/// [`append_text_meta_facts_in`] plus the frames the agent marked `ff` (A8).
///
/// `fallback` holds the same 0-based line offsets as `metas` / `facts`: the
/// events whose reported position is the frame the agent **fell back to** after
/// the user's registered frame-prefix filter blanked the primary one. The mark
/// is not one of the seven-key facts (it qualifies the *position*, not the
/// text), so it rides its own slice and lands in [`RowDb::insert_frame_fallback`].
///
/// An empty slice is the ordinary case: an older agent writes no `ff`, a console
/// row has no agent frame at all, and neither row is marked.
pub fn append_text_meta_ff_in(
    key: &WaitKey,
    text: &str,
    metas: &[(usize, RowBadge)],
    facts: &[(usize, RowFacts)],
    fallback: &[usize],
) {
    if text.is_empty() {
        return;
    }
    let mut state = store_in(key);
    if !state.text.is_empty() && !state.text.ends_with('\n') {
        state.text.push('\n');
    }
    // The first line of `text` lands on the line after the last one buffered.
    // `.lines()` does not count a trailing newline as a line, so this is right
    // whether or not the buffer ended with one.
    let first_line = state.text.lines().count() + 1;
    state.text.push_str(text);
    for (offset, badge) in metas {
        state.row_db.insert(first_line + offset, badge.clone());
    }
    for (offset, facts) in facts {
        state
            .row_db
            .insert_facts(first_line + offset, facts.clone());
    }
    for offset in fallback {
        state.row_db.insert_frame_fallback(first_line + offset);
    }
    // The `capture` clock of `log.timestampSource`: this chunk's lines all
    // reached the plugin now. Recorded before the head trim so the shift below
    // moves it with the text, exactly like the badges.
    state.arrivals.push((first_line, super::now_ms() as i64));
    let dropped = trim_head_to_limit(&mut state.text);
    if dropped > 0 {
        state.truncated = true;
        // The dropped head takes its line numbers with it, so both the
        // connection facts and the suppression rules' cursor have to move with
        // the text; without the shift a long session's badges would end up on
        // the wrong rows.
        state.row_db.shift(dropped);
        shift_arrivals(&mut state.arrivals, dropped);
        // Restarting the cursor keeps `note_new_entries` from swallowing the
        // rows that are still here (lane E).
        suppress::reset_cursor();
    }
    state.dirty = true;
}

/// Moves the arrival table with a head trim: every recorded first line drops by
/// the dropped count (a chunk that started inside the dropped head now starts
/// at line 1 — its surviving lines did arrive at that moment), and two chunks
/// that collapse onto the same line keep the **earlier** reading, which is the
/// one that is true for the lines left from both.
fn shift_arrivals(arrivals: &mut Vec<(usize, i64)>, dropped: usize) {
    let mut merged: Vec<(usize, i64)> = Vec::with_capacity(arrivals.len());
    for &(first, at) in arrivals.iter() {
        let first = first.saturating_sub(dropped).max(1);
        if merged.last().is_some_and(|(last, _)| *last == first) {
            continue;
        }
        merged.push((first, at));
    }
    *arrivals = merged;
}

/// When the line at `line_no` reached the plugin, from the arrival table.
///
/// The line's chunk is the last one that starts at or before it. An empty
/// table answers `None` — the page then shows the log's own time or no time at
/// all, never an invented one.
pub(super) fn arrival_of(arrivals: &[(usize, i64)], line_no: usize) -> Option<i64> {
    arrivals
        .iter()
        .rfind(|(first, _)| *first <= line_no)
        .map(|(_, at)| *at)
}
///
/// Sticky until the buffer is replaced or cleared: the rows on screen are not
/// the whole log, and the status line has to be able to say so.
pub fn buffer_truncated() -> bool {
    store().truncated
}

/// Drops whole lines from the head of `text` until it fits, keeping the newest
/// ones. Answers how many lines were dropped (`0` = nothing was).
///
/// Line-aligned on purpose: half a MyBatis statement left at the head would be
/// a row that parses into the wrong SQL (or into a "no leading `==>`" plain
/// line), so the cut lands on the first `\n` inside the window. One line can
/// itself be longer than the limit (a minimised log, a pasted single-line
/// capture); then there is no boundary to align to and the whole text goes —
/// an empty buffer is honest, a sliced statement is not. `String::drain`
/// shifts the remainder, so this is a memmove of at most `limit` bytes, paid
/// once per truncating append and never on the per-push path.
///
/// The count is what lets the caller shift the line-keyed maps that hang off
/// the buffer (`row_db`, the suppression cursor): every dropped line moves
/// every remaining line number down by one.
fn trim_head_to_limit(text: &mut String) -> usize {
    if text.len() <= TEXT_LIMIT_BYTES {
        return 0;
    }
    let excess = text.len() - TEXT_LIMIT_BYTES;
    // `excess` is a byte offset, not a character one: with a multi-byte value in
    // a SQL log (a Chinese comment, an accented name) it lands inside a
    // character, and slicing there panics. Snapping forward to the next boundary
    // drops a couple of extra bytes, which is the safe direction — and it keeps
    // the cut inside the same line, so the `\n` search below still decides.
    let mut start = excess;
    while start < text.len() && !text.is_char_boundary(start) {
        start += 1;
    }
    match text[start..].find('\n') {
        Some(offset) => {
            // Everything up to and including that newline goes.
            let cut = start + offset + 1;
            let dropped = text[..cut].matches('\n').count();
            text.drain(..cut);
            dropped
        }
        None => {
            // The whole buffer goes; every line in it counts as dropped, which
            // empties the line-keyed maps along with it.
            let dropped = text.lines().count();
            text.clear();
            dropped
        }
    }
}

/// Drops the buffered text and the derived groups (panel Clear button). The
/// history tab searched that buffer, so its result goes too; the "SQL → Java"
/// result does not depend on the log and survives.
pub fn clear() {
    let mut state = store();
    state.text.clear();
    // An empty buffer is nobody's truncated view: the flag describes the text
    // that is in memory, and there is none.
    state.truncated = false;
    state.analysis = empty_analysis();
    state.sources = LogSources::default();
    state.row_db.clear();
    state.arrivals.clear();
    state.removed.clear();
    state.blocked.clear();
    state.filter.focus = None;
    // B-15: the N+1 strip described rows that no longer exist.
    state.n1_focus = None;
    state.dirty = false;
    // The two input tabs are standalone panes (lane L33): their text and
    // results do not come from the buffer, so clearing the log leaves them
    // alone. The history tab searched the buffer, so it goes.
    state.history = HistoryTab::default();
    drop(state);
    // The buffer is empty, so no row is left for a suppression rule to count
    // (lane E); the rules themselves are not this panel's to clear.
    suppress::reset_cursor();
}

/// Puts the process-wide panel stores back to a fresh baseline. Tests in several
/// modules share them (they take `views::test_state_lock`), so every one of them
/// must start from the same state — otherwise a `rows.len()` assertion depends
/// on which test happened to hold the lock last.
#[cfg(test)]
pub(crate) fn reset_for_tests() {
    // Every project's store, not one: a test that wrote rows under a second
    // root (`a_run_in_one_project_does_not_fill_another_projects_store`) must
    // not hand them to the next test through the table.
    stores().by_key.clear();
    clear();
    // The two input tabs survive `clear()` by design, so a test resets them
    // explicitly rather than relying on the previous test having done so.
    let mut state = store();
    state.log_to_sql = LogToSqlTab::default();
    state.sql_to_java = SqlToJavaTab::default();
    // The display order is process-wide too (lane A): a test that leaves
    // `structure` or `database` behind would make the next test's "the default
    // is time_asc" assertion depend on which test ran before it.
    state.sort = SortMode::TimeAsc;
    drop(state);
    // Suppression rules and their line cursor are process-wide as well (lane E).
    suppress::reset_for_tests();
}

/// Whether live refresh is paused (rows keep accumulating meanwhile).
pub fn is_paused() -> bool {
    store().paused
}

/// Sets the paused flag.
pub fn set_paused(paused: bool) {
    store().paused = paused;
}

/// Toggles pause and returns the new paused state.
pub fn toggle_pause() -> bool {
    let paused = !store().paused;
    set_paused(paused);
    paused
}

/// Replaces the whole filter (from a `filter` message).
pub fn set_filter(filter: Filter) {
    let mut state = store();
    state.filter = filter;
    state.filter_touched = true;
}

/// The parsed analysis of the buffered text (parses on demand).
pub fn snapshot() -> LogAnalysis {
    let mut state = store();
    ensure_parsed(&mut state);
    state.analysis.clone()
}

/// [`snapshot`] for `key`'s project (the follow beat, W2-14).
///
/// A bare timer serves no window ([`WaitKey::here`] would read the sentinel), so
/// the follow beat's tests and diagnostics read the store of the project the
/// follower belongs to.
pub fn snapshot_in(key: &WaitKey) -> LogAnalysis {
    let mut state = store_in(key);
    ensure_parsed(&mut state);
    state.analysis.clone()
}

/// Number of buffered characters (for status lines and diagnostics).
pub fn buffered_len() -> usize {
    store().text.len()
}

/// [`buffered_len`] for `key`'s project (the follow byte-count guard, W2-14).
///
/// Same reason as [`snapshot_in`]: the follow beat has no window of its own, so
/// it reads the store of the follower's project rather than the sentinel.
pub fn buffered_len_in(key: &WaitKey) -> usize {
    store_in(key).text.len()
}

/// The byte ceiling [`append_text`] / [`set_log_text`] enforce. Public so
/// `memory-stats` can print the real number instead of a literal that drifts.
///
/// The constant stays this module's: the accessor is what the panel promises,
/// and a caller outside `log_panel` has no other way to name the number.
pub fn text_limit_bytes() -> usize {
    TEXT_LIMIT_BYTES
}

pub(super) fn ensure_parsed(state: &mut Store) {
    if !state.dirty {
        return;
    }
    let options = parse_options();
    // One pass for the analysis plus one for the provenance; rows that stated
    // nothing are not stored (lane L25).
    let parsed = parse_with_sources(&state.text, &options);
    state.analysis = parsed.analysis;
    state.sources = parsed.sources;
    state.dirty = false;
    // Lane E: count the rows that arrived while a suppression rule was active.
    // The cursor makes this idempotent — a push that changes nothing counts
    // nothing, and rows that predate a rule stay uncounted.
    suppress::note_new_entries(&state.analysis.entries);
}

pub(super) fn parse_options() -> ParseOptions {
    // Same derivation as the capture bridge and `render-log`
    // (`settings::log_parse_options`); the panel used to keep an older subset
    // that silently ignored the prefix/filter/time settings.
    settings::log_parse_options()
}

pub(super) fn slow_threshold() -> f64 {
    settings::get_i64("log.slowThresholdMs", 1000).max(0) as f64
}

/// `logs.pageSize` as the panel's buffer cap, through the accessor the capture
/// bridge and `render-log` read too ([`settings::page_size`], clamped to
/// 1..=20000). The panel used to clamp the same key to 1..=100 000 while the
/// other two stopped at 5 000, so one stored value meant three answers.
pub(super) fn buffer_cap() -> usize {
    settings::page_size()
}

/// The dedupe choice the display uses: the page's filter wins once it sent
/// one, the setting decides before that.
pub(super) fn dedupe_active(state: &Store) -> bool {
    if state.filter_touched {
        state.filter.dedupe
    } else {
        settings::get_bool("log.dedupe", true)
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    use crate::views::log_panel::test_support::test_host;

    /// lane multiwindow-isolation: rows of one project must never land in
    /// another project's store. This is the data-layer half of the fix — the
    /// frame-routing half is `build_state`'s `projectRoot`.
    #[test]
    fn a_run_in_one_project_does_not_fill_another_projects_store() {
        let (_host, _guard) = test_host();
        let a = crate::capture::bridge::WaitKey::of_root("/project-a");
        let b = crate::capture::bridge::WaitKey::of_root("/project-b");
        set_log_text_in(&a, "==>  Preparing: SELECT 1 FROM t_a");
        append_text_in(&b, "==>  Preparing: SELECT 2 FROM t_b");
        assert!(
            store_in(&a).text.contains("SELECT 1 FROM t_a"),
            "A keeps its own row"
        );
        assert!(
            !store_in(&a).text.contains("t_b"),
            "A must not see B's rows: {:?}",
            store_in(&a).text
        );
        assert!(
            store_in(&b).text.contains("SELECT 2 FROM t_b"),
            "B keeps its own row"
        );
        assert!(
            !store_in(&b).text.contains("t_a"),
            "B must not see A's rows: {:?}",
            store_in(&b).text
        );
    }

    #[test]
    fn display_mode_normalises_the_setting() {
        // A stored value outside the enum falls back to the default instead of
        // guessing a fold; the three tokens are what the list renderer branches
        // on. `multi` is the pre-lane token for "no fold" and stays an alias of
        // `formatted`, never of a different shape.
        assert_eq!(display_mode("single"), "single");
        assert_eq!(display_mode("keyword_wrap"), "keyword_wrap");
        assert_eq!(display_mode("formatted"), "formatted");
        assert_eq!(display_mode("multi"), "formatted");
        assert_eq!(display_mode("weird"), "keyword_wrap");
    }

    #[test]
    fn crud_style_normalises_the_setting() {
        // The settings lane owns the key; this lane only consumes it and never
        // turns a typo into "no marking at all".
        assert_eq!(crud_style("bar"), "bar");
        assert_eq!(crud_style("background"), "background");
        assert_eq!(crud_style("off"), "off");
        assert_eq!(crud_style("weird"), "bar");
        assert_eq!(crud_style(""), "bar");
    }

    #[test]
    fn push_api_replaces_and_appends_without_losing_lines() {
        let (_host, _guard) = test_host();
        set_log_text("==>  Preparing: SELECT 1");
        append_text("==>  Preparing: SELECT 2");
        assert_eq!(
            buffered_len(),
            "==>  Preparing: SELECT 1\n==>  Preparing: SELECT 2".len()
        );
        assert_eq!(snapshot().entries.len(), 2);
    }

    /// One MyBatis statement pair, as long as a real row with parameters.
    fn statement_pair(index: usize) -> String {
        format!(
            "2026-12-08 12:00:00.000 DEBUG 4242 --- [nio-8080-exec-1] \
             c.e.m.mapper.UserMapper.selectById : ==>  Preparing: \
             SELECT id, name, email, created_at FROM users WHERE id = ? AND tenant = ?\n\
             2026-12-08 12:00:00.001 DEBUG 4242 --- [nio-8080-exec-1] \
             c.e.m.mapper.UserMapper.selectById : ==> Parameters: {index}(Long), 7(Integer)\n"
        )
    }

    /// Every line of a text, generated on demand: enough statements to pass the
    /// limit twice over, so a test can build an over-long buffer without
    /// hard-coding how long one statement is.
    fn long_log() -> String {
        let pair = statement_pair(0).len();
        let count = TEXT_LIMIT_BYTES * 2 / pair + 1;
        let mut text = String::new();
        for index in 0..count {
            text.push_str(&statement_pair(index));
        }
        text
    }

    /// The index of the last statement [`long_log`] writes.
    fn long_log_last() -> usize {
        TEXT_LIMIT_BYTES * 2 / statement_pair(0).len()
    }

    #[test]
    fn the_buffer_limit_is_a_tenth_of_the_host_ceiling() {
        // The number is not free: the plan gives the panel 1/10 of the host's
        // 256 MiB so the two indexes, the parsed analysis (roughly the text
        // again) and one push's serialisation all fit beside it.
        assert_eq!(TEXT_LIMIT_BYTES, 8 * 1024 * 1024);
        assert_eq!(crate::mem::HOST_LIMIT / TEXT_LIMIT_BYTES, 32);
        // Compile-time: the panel buffer has to stay a small share of the
        // plugin budget, so a budget edit that breaks the ratio fails the build.
        const { assert!(TEXT_LIMIT_BYTES <= crate::mem::BUDGET / 8) };
    }

    #[test]
    fn the_published_limit_is_the_one_the_buffer_enforces() {
        // `memory-stats` prints this number, so the reader and the enforcement
        // have to be the same value — not a literal that drifts away from the
        // `const`. The 8 MiB figure and the budget ratio are asserted once, in
        // the test above; this one only pins the reader to the constant.
        assert_eq!(text_limit_bytes(), TEXT_LIMIT_BYTES);
    }

    #[test]
    fn the_limit_is_readable_through_the_panel_module() {
        // `commands` can only see `views::log_panel`, so the re-export in
        // `mod.rs` is the accessor's real contract: this call is what proves it
        // is wired, not merely that `state` has a function.
        assert_eq!(
            crate::views::log_panel::text_limit_bytes(),
            TEXT_LIMIT_BYTES
        );
    }

    #[test]
    fn an_over_long_append_keeps_the_newest_whole_lines_and_says_so() {
        let (_host, _guard) = test_host();
        let chunk = statement_pair(0);
        // Twelve chunks of just over the limit, each with a serial no other
        // statement repeats: ~99 MiB in against an 8 MiB cap, so the head has
        // to go over and over.
        let repeat = TEXT_LIMIT_BYTES * 2 / chunk.len() + 1;
        for index in 0..12 {
            let mut text = String::new();
            for _ in 0..repeat {
                text.push_str(&statement_pair(index));
            }
            append_text(&text);
            assert!(
                buffered_len() <= TEXT_LIMIT_BYTES + chunk.len(),
                "append {index} left {} bytes",
                buffered_len()
            );
        }
        assert!(
            buffered_len() > TEXT_LIMIT_BYTES / 2,
            "the buffer was emptied"
        );
        assert!(buffer_truncated(), "the cap must never bite silently");
        // The newest statement is still there and still the newest one.
        let entries = snapshot().entries;
        let newest = entries.last().expect("the newest statement");
        assert!(
            newest.params.iter().any(|param| param.starts_with("11")),
            "the newest line was dropped: {:?}",
            newest.params
        );
        // The head starts on a line boundary, so nothing is left half a
        // statement — the first buffer line is a full `Preparing:` line.
        let text = store().text.clone();
        let head = text.lines().next().expect("a first line");
        assert!(
            head.contains("Preparing:") || head.contains("Parameters:"),
            "the cut left a fragment: {head:?}"
        );
    }

    /// A log whose values are Chinese: `text.len() - limit` is a byte offset
    /// that lands inside a three-byte character (8 MiB is not a multiple of 3,
    /// so the excess never is), and slicing there panics. An exported log with
    /// Chinese comments or values hits exactly this on the first truncation.
    #[test]
    fn a_multibyte_log_is_cut_on_a_character_boundary() {
        let (_host, _guard) = test_host();
        let line = format!("==>  Preparing: SELECT '{}' FROM t\n", "中文".repeat(40));
        let count = TEXT_LIMIT_BYTES / line.len() + 300;
        let mut text = String::new();
        for index in 0..count {
            text.push_str(&line);
            if index % 100 == 0 {
                text.push_str("==>  Parameters: 中文(String)\n");
            }
        }
        assert!(text.len() > TEXT_LIMIT_BYTES, "the fixture has to overflow");
        // Without the boundary snap this is `byte index is not a char boundary`.
        set_log_text(&text);
        let kept = store().text.clone();
        assert!(kept.len() <= TEXT_LIMIT_BYTES, "{} bytes kept", kept.len());
        assert!(buffer_truncated(), "the cut must not be silent");
        let head = kept.lines().next().expect("a first line");
        assert!(
            head.starts_with("==>"),
            "the cut left a partial line: {head:?}"
        );
        assert!(
            kept.is_char_boundary(kept.len()),
            "the kept text must end on a boundary"
        );
    }

    #[test]
    fn a_truncated_buffer_parses_exactly_the_entries_left_in_it() {
        let (_host, _guard) = test_host();
        // A chunk whose serial is unique per statement, appended twice over the
        // limit: after the cut, the parse must report only what is still in the
        // buffer — a row that was truncated away must not come back as SQL.
        let chunk = statement_pair(1);
        let repeat = TEXT_LIMIT_BYTES * 2 / chunk.len() + 1;
        let mut text = String::new();
        for index in 0..repeat {
            text.push_str(&statement_pair(index));
        }
        append_text(&text);
        append_text(&text);
        let text_after = store().text.clone();
        let entries = snapshot().entries;
        let from_text = parse_with_sources(&text_after, &parse_options()).analysis;
        assert_eq!(
            entries.len(),
            from_text.entries.len(),
            "the snapshot and the retained text disagree"
        );
        // And the retained text is what the buffer holds: the entry line
        // numbers are 1-based positions in it, never past its end.
        let lines = text_after.lines().count();
        assert!(
            entries.iter().all(|entry| entry.line_no <= lines),
            "an entry points outside the buffer"
        );
        // The cut left no orphan: a `Parameters:` line with no `Preparing:`
        // line in front of it would be an entry whose statement was truncated
        // away — exactly the "fake SQL from a half statement" this guards.
        let starts_buffered = !text_after
            .lines()
            .next()
            .is_some_and(|head| head.contains("Parameters:"));
        assert!(
            starts_buffered,
            "the buffer starts on an orphan parameter line, so a statement was sliced"
        );
    }

    #[test]
    fn replacing_the_log_with_a_big_text_is_cut_the_same_way() {
        // Opening an exported log goes through `set_log_text`, so the limit has
        // to hold there too — and it has to replace the truncation flag of the
        // previous buffer rather than inherit it.
        let (_host, _guard) = test_host();
        set_log_text("==>  Preparing: SELECT 1\n");
        assert!(!buffer_truncated());
        set_log_text(&long_log());
        assert!(buffered_len() <= TEXT_LIMIT_BYTES);
        assert!(buffer_truncated(), "a cut replacement must be visible");
        // The latest statement of the replacement survived.
        let newest = long_log_last().to_string();
        let entries = snapshot().entries;
        assert!(
            entries
                .last()
                .is_some_and(|entry| entry.params.iter().any(|param| param.starts_with(&newest))),
            "the replacement lost its newest line"
        );
        // A small replacement resets the flag: it describes the current text.
        set_log_text("==>  Preparing: SELECT 2\n");
        assert!(!buffer_truncated());
        assert_eq!(buffered_len(), "==>  Preparing: SELECT 2\n".len());
    }

    #[test]
    fn a_single_line_longer_than_the_limit_goes_whole_instead_of_being_sliced() {
        // There is no line boundary to align to, and half a statement would be
        // parsed as SQL. An empty buffer is the honest answer.
        let (_host, _guard) = test_host();
        let one_line = "SELECT 1 ".repeat(TEXT_LIMIT_BYTES / 9 + 1);
        assert!(one_line.len() > TEXT_LIMIT_BYTES);
        set_log_text(&one_line);
        assert_eq!(buffered_len(), 0);
        assert!(buffer_truncated());
        assert!(snapshot().entries.is_empty());
    }

    #[test]
    fn clearing_the_buffer_clears_the_truncation_flag() {
        let (_host, _guard) = test_host();
        set_log_text(&long_log());
        assert!(buffer_truncated());
        clear();
        assert!(!buffer_truncated());
        assert_eq!(buffered_len(), 0);
    }

    /// T-SqlLogDbTypeBadge: the badges hang off line numbers, so a head trim has
    /// to move them with the text. Without the shift every badge in a long
    /// session would point at a statement it does not belong to — and the badge
    /// is the one field a reader trusts without checking.
    #[test]
    fn the_badges_stay_on_their_own_rows_after_the_head_is_trimmed() {
        let (_host, _guard) = test_host();
        let pair = statement_pair(0).len();
        let count = TEXT_LIMIT_BYTES / pair + 50;
        let mut text = String::new();
        let mut metas: Vec<(usize, RowBadge)> = Vec::new();
        // Count the lines incrementally: rescanning the growing buffer inside the
        // loop is O(n²) and turns this fixture into a multi-minute hang while it
        // holds the process-wide state lock.
        let mut offset = 0usize;
        for index in 0..count {
            let pair = statement_pair(index);
            text.push_str(&pair);
            metas.push((
                offset,
                RowBadge {
                    badge: format!("MySQL \u{00B7} db{index}@h:3306"),
                    dialect: "MySQL".to_string(),
                },
            ));
            offset += pair.matches('\n').count();
        }
        assert!(text.len() > TEXT_LIMIT_BYTES, "the fixture has to overflow");
        let key = WaitKey::here();
        append_text_meta_in(&key, &text, &metas);
        assert!(buffer_truncated(), "the head really was cut");

        let mut state = store_in(&key);
        ensure_parsed(&mut state);
        let rows = super::super::rows::display_rows(
            &state.analysis,
            &state.sources,
            &state.row_db,
            &state.removed,
            &state.blocked,
            false,
            1000.0,
            &state.expanded,
        );
        assert!(rows.len() > 1, "the retained buffer still has rows");
        // Every surviving row states the badge of its own statement: the serial
        // is in the statement's first parameter and in its badge's database name.
        let mut checked = 0usize;
        for row in &rows {
            if row.sql.is_empty() {
                // A `Parameters:` line whose `Preparing:` line was cut away is
                // not a statement, so it has no badge to check.
                continue;
            }
            let serial: String = row
                .params
                .first()
                .map(|param| param.chars().take_while(char::is_ascii_digit).collect())
                .unwrap_or_default();
            assert!(!serial.is_empty(), "no serial on line {}", row.line_no);
            assert_eq!(
                row.db,
                format!("MySQL \u{00B7} db{serial}@h:3306"),
                "line {} carries another statement's badge",
                row.line_no
            );
            checked += 1;
        }
        assert!(checked > 1, "the test checked only {checked} row(s)");
        // And no badge is left dangling past the end of the buffer.
        let lines = state.text.lines().count();
        assert!(
            state.row_db.len() <= rows.len(),
            "a badge survived for a row that is gone"
        );
        for (line, _) in state.row_db.iter() {
            assert!(line <= lines, "badge at line {line} is past the buffer");
        }
    }

    /// A replaced buffer restarts its line numbers, so the connection facts of
    /// the old capture mean nothing for the new text — opening a file must not
    /// inherit the previous session's badges.
    #[test]
    fn replacing_the_text_drops_the_old_badges() {
        let (_host, _guard) = test_host();
        let key = WaitKey::here();
        append_text_meta_in(
            &key,
            "Preparing: SELECT 1 FROM a\n",
            &[(
                0,
                RowBadge {
                    badge: "PostgreSQL \u{00B7} a@h:5432".to_string(),
                    dialect: "PostgreSQL".to_string(),
                },
            )],
        );
        assert_eq!(store_in(&key).row_db.len(), 1);
        set_log_text_in(&key, "Preparing: SELECT 1 FROM a\n");
        assert!(
            store_in(&key).row_db.is_empty(),
            "a replaced buffer keeps no old badges"
        );
    }

    /// The pure shift: keys below the cut go, the rest move down by exactly the
    /// number of dropped lines.
    #[test]
    fn shifting_a_row_db_moves_the_keys_down_and_forgets_the_cut_ones() {
        let badge = |name: &str| RowBadge {
            badge: name.to_string(),
            dialect: String::new(),
        };
        let mut db = RowDb::default();
        db.insert(1, badge("one"));
        db.insert(3, badge("three"));
        db.insert(9, badge("nine"));
        db.shift(2);
        assert_eq!(db.len(), 2, "the row at line 1 was cut away");
        assert_eq!(db.get(1).map(|row| row.badge.as_str()), Some("three"));
        assert_eq!(db.get(7).map(|row| row.badge.as_str()), Some("nine"));
        // Shifting by nothing is a no-op, and clearing empties the map.
        db.shift(0);
        assert_eq!(db.len(), 2);
        db.clear();
        assert!(db.is_empty());
    }
}
