//! ShardingSphere 5.x `sql-show` console family (reference
//! `ShardingSphereLogParser`, R10 `T-ShardingSphereCompat`).
//!
//! Supported shapes (anchored on the reference's real 5.5.2/H2 fixture):
//! - `Logic SQL: select ...` — the statement, opened as one entry;
//! - `Actual SQL: ds_0 ::: select ... ::: [100, BOOK,100]` — the routing /
//!   physical copy printed under it;
//! - both may sit behind a log-framework prefix
//!   (`2026-08-15 10:00:00.123 INFO 4242 --- [nio-8080-exec-1]
//!   ShardingSphere-SQL : Logic SQL: select …`).
//!
//! ## What the reference does, and what this port keeps
//!
//! * The keyword is located with a plain `indexOf` — **case-sensitive**, and
//!   anywhere in the line, not only at its start (`extractAfterKeyword`). The
//!   text after it is trimmed and stored as-is; a `Logic SQL:` row whose
//!   remainder is blank opens nothing (5.x has no such shape, and the reference
//!   rejects it rather than inventing an entry).
//! * A `Logic SQL:` row **closes the previous statement** in the same thread
//!   bucket and opens a new one; the last statement of a text has no successor
//!   row, so it is closed by the pass's own flush (`Parser::flush_open`, which
//!   is what the reference's `closePending()` does for `EngineApi.renderLogs`).
//! * Actual parameters are physical-SQL values: pagination rewriting changes
//!   them, so they can never be mapped back to the Logic SQL. The Logic SQL
//!   keeps its own text and its own placeholders; the `Actual SQL:` text is a
//!   separate, read-only note in the reference (`LogSqlEntry.actualSql`), never
//!   substituted into the statement. This port folds the segments into
//!   [`super::model::LogEntry::actual_sql`] (E-05), one `\n`-joined note per
//!   statement, capped like the reference (`MAX_ACTUAL_LINES`, `max_sql_len`).
//! * Per-thread bucketing via [`ThreadRouter`] keeps concurrent ShardingSphere
//!   `Logic SQL:` / `Actual SQL:` pairs isolated across threads.

use super::model::{Confidence, Family, message_keys};
use super::parser::{Emitter, PendingEntry, cap_sql};
use super::router::ThreadRouter;
use super::text::classify;

/// `Logic SQL:` — the statement row (case-sensitive, like the reference).
const LOGIC_SQL_PREFIX: &str = "Logic SQL:";
/// `Actual SQL:` — the routing copy printed under a `Logic SQL:` row.
const ACTUAL_SQL_PREFIX: &str = "Actual SQL:";
/// Cap on folded `Actual SQL:` segments per statement (reference
/// `MAX_ACTUAL_LINES = 64`).
const MAX_ACTUAL_LINES: usize = 64;

/// One open `Logic SQL:` statement inside a thread bucket, waiting for its
/// successor row.
#[derive(Default)]
struct ShardingBucket {
    /// Statement text as written after the keyword (trimmed, uncapped).
    sql: Option<String>,
    line_no: usize,
    /// Whole `Logic SQL:` row, kept for `raw_line` when the SQL is truncated.
    raw_line: String,
    timestamp: Option<i64>,
    duration: Option<f64>,
    thread: Option<String>,
    /// `Actual SQL:` segments folded under this statement, in print order.
    actual_lines: Vec<String>,
    /// Joined length of `actual_lines` (separators included), so the cap check
    /// does not rebuild the string on every row.
    actual_joined_len: usize,
}

impl ShardingBucket {
    fn is_collecting(&self) -> bool {
        self.sql.is_some()
    }

    fn is_idle(&self) -> bool {
        self.sql.is_none()
    }

    fn has_settleable_complete(&self) -> bool {
        self.sql.is_some()
    }

    /// Fold one `Actual SQL:` segment under the open statement (E-05).
    ///
    /// Same guards as the reference: only a statement already open accepts an
    /// actual row, at most [`MAX_ACTUAL_LINES`] segments, and the joined text
    /// stops growing once it reaches `max_sql_len`.
    fn push_actual(&mut self, segment: &str, max_len: usize) {
        if self.sql.is_none()
            || self.actual_lines.len() >= MAX_ACTUAL_LINES
            || self.actual_joined_len >= max_len
        {
            return;
        }
        let segment = segment.trim();
        if segment.is_empty() {
            return;
        }
        let capped = super::text::truncate_chars(segment, max_len).0;
        if !self.actual_lines.is_empty() {
            self.actual_joined_len += 1;
        }
        self.actual_joined_len += capped.len();
        self.actual_lines.push(capped);
    }

    /// The folded `Actual SQL:` note, or `None` when the statement had none.
    fn take_actual(&mut self) -> Option<String> {
        let joined = self.actual_lines.join("\n");
        self.actual_lines.clear();
        self.actual_joined_len = 0;
        (!joined.is_empty()).then_some(joined)
    }

    fn close(&mut self, emitter: &mut Emitter<'_>) {
        let Some(sql) = self.sql.take() else {
            return;
        };
        let (raw_sql, truncated) = cap_sql(&sql, emitter.opts.max_sql_len);
        // No parameters are ever restored from the `Actual SQL:` copy, so what
        // the row printed is already the executable form.
        let restored = raw_sql.clone();
        let confidence = if truncated {
            Confidence::Partial
        } else {
            Confidence::Exact
        };
        let thread = self.thread.take().or_else(|| emitter.current_thread());
        let actual_sql = self.take_actual();
        emitter.emit(PendingEntry {
            family: Family::ShardingSphere,
            line_no: self.line_no,
            timestamp_ms: self.timestamp,
            duration_ms: self.duration,
            raw_sql,
            sql: restored,
            params: Vec::new(),
            class: classify(&sql),
            confidence,
            affected_rows: None,
            raw_line: truncated.then(|| self.raw_line.clone()),
            message_keys: if truncated {
                vec![message_keys::ENTRY_SQL_TRUNCATED.to_string()]
            } else {
                Vec::new()
            },
            error_text: None,
            actual_sql,
            param_types: Vec::new(),
            thread,
        });
        self.line_no = 0;
        self.raw_line.clear();
        self.timestamp = None;
        self.duration = None;
    }
}

#[derive(Default)]
pub(crate) struct ShardingSphereState {
    router: ThreadRouter<ShardingBucket>,
}

impl ShardingSphereState {
    pub(crate) fn feed(&mut self, line_no: usize, line: &str, emitter: &mut Emitter<'_>) -> bool {
        let token = emitter.current_thread();
        let now_ms = emitter.effective_timestamp();
        let key = self.router.route(
            token.as_deref(),
            now_ms,
            ShardingBucket::is_collecting,
            ShardingBucket::is_idle,
            |evicted| evicted.close(emitter),
        );

        // 1. `Actual SQL:` → folded onto the open Logic SQL as a read-only note
        // (E-05). An unpaired row (nothing open in this bucket) is dropped, the
        // same waiting-state convention as JdbcTemplate's parameter rows.
        if let Some(segment) = after_keyword(line, ACTUAL_SQL_PREFIX) {
            self.router
                .get_mut(&key)
                .push_actual(segment, emitter.opts.max_sql_len);
            return true;
        }
        // 2. `Logic SQL:` → close the previous statement in this bucket, open this one.
        if let Some(segment) = after_keyword(line, LOGIC_SQL_PREFIX) {
            self.router.get_mut(&key).close(emitter);
            let sql = segment.trim();
            // A blank remainder opens nothing (reference: 5.x never prints the
            // keyword alone, so an empty tail is not a statement).
            if sql.is_empty() {
                return true;
            }
            let bucket = self.router.get_mut(&key);
            bucket.sql = Some(sql.to_string());
            bucket.line_no = line_no;
            bucket.raw_line = line.to_string();
            bucket.timestamp = emitter.current_timestamp();
            bucket.duration = emitter.current_duration();
            bucket.thread = emitter.current_thread();
            return true;
        }
        false
    }

    /// Flush every open bucket (deterministic order).
    pub(crate) fn close_all(&mut self, emitter: &mut Emitter<'_>) {
        for key in self.router.all_keys_ordered() {
            self.close_key(&key, emitter);
        }
    }

    /// True when any bucket holds a settle-eligible complete statement.
    pub(crate) fn any_settleable_complete(&self) -> bool {
        self.router.any(ShardingBucket::has_settleable_complete)
    }

    /// Flush only settle-eligible complete buckets (E-06).
    pub(crate) fn close_settled(&mut self, now_ms: i64, settle_ms: i64, emitter: &mut Emitter<'_>) {
        for key in self.router.settled_keys(now_ms, settle_ms) {
            if self
                .router
                .get_mut_opt(&key)
                .is_some_and(|b| b.has_settleable_complete())
            {
                self.router.get_mut(&key).close(emitter);
            }
        }
    }

    /// Flush open buckets belonging to `thread` (when `Some`), or all buckets
    /// when `thread` is `None`.
    pub(crate) fn close_for_thread(&mut self, thread: Option<&str>, emitter: &mut Emitter<'_>) {
        match thread {
            Some(target) => self.close_key(&Some(target.to_string()), emitter),
            None => self.close_all(emitter),
        }
    }

    fn close_key(&mut self, key: &Option<String>, emitter: &mut Emitter<'_>) {
        if let Some(bucket) = self.router.get_mut_opt(key) {
            bucket.close(emitter);
        }
    }
}

/// Text after `keyword`, when the line carries it.
///
/// Case-sensitive and position-independent, exactly like the reference's
/// `line.indexOf(keyword)` + `substring` — that is what lets a
/// `ShardingSphere-SQL : Logic SQL: …` logger row be recognised.
fn after_keyword<'a>(line: &'a str, keyword: &str) -> Option<&'a str> {
    line.find(keyword)
        .map(|index| &line[index + keyword.len()..])
}

#[cfg(test)]
mod tests {
    use crate::core::log::model::{EntryClass, Family, ParseOptions};
    use crate::core::log::{parse, parse_with_sources};

    use super::super::model::LogEntry;

    fn run(lines: &[&str]) -> Vec<LogEntry> {
        parse(&lines.join("\n"), &ParseOptions::default()).entries
    }

    #[test]
    fn logic_sql_alone_is_one_entry() {
        // The parity fixture `logs-shardingsphere-logic` (contracts/README §7):
        // one row, no successor, still one statement.
        let entries = run(&["Logic SQL: SELECT id FROM user WHERE id = 1"]);
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].family, Family::ShardingSphere);
        assert_eq!(entries[0].sql, "SELECT id FROM user WHERE id = 1");
        assert_eq!(entries[0].raw_sql, entries[0].sql);
        assert_eq!(entries[0].class, EntryClass::Select);
        assert!(entries[0].params.is_empty());
    }

    #[test]
    fn actual_sql_is_never_mapped_back_onto_the_logic_sql() {
        let entries = run(&[
            "Logic SQL: SELECT id FROM book WHERE type = ?",
            "Actual SQL: ds_0 ::: SELECT id FROM book_0 WHERE type = ? ::: [BOOK]",
        ]);
        assert_eq!(entries.len(), 1, "the Actual row is a note, not an entry");
        assert_eq!(
            entries[0].sql, "SELECT id FROM book WHERE type = ?",
            "the physical SQL and its parameters must not replace the Logic SQL"
        );
        assert!(entries[0].params.is_empty());
        assert_eq!(
            entries[0].actual_sql.as_deref(),
            Some("ds_0 ::: SELECT id FROM book_0 WHERE type = ? ::: [BOOK]"),
            "E-05: the routing copy is kept as a read-only note"
        );
    }

    #[test]
    fn actual_sql_rows_fold_into_one_note_and_unpaired_rows_are_dropped() {
        let entries = run(&[
            "Actual SQL: ds_9 ::: SELECT 0 ::: []",
            "Logic SQL: SELECT id FROM book WHERE type = ?",
            "Actual SQL: ds_0 ::: SELECT id FROM book_0 WHERE type = ? ::: [BOOK]",
            "Actual SQL: ds_1 ::: SELECT id FROM book_1 WHERE type = ? ::: [BOOK]",
        ]);
        assert_eq!(entries.len(), 1);
        assert_eq!(
            entries[0].actual_sql.as_deref(),
            Some(
                "ds_0 ::: SELECT id FROM book_0 WHERE type = ? ::: [BOOK]\n\
                 ds_1 ::: SELECT id FROM book_1 WHERE type = ? ::: [BOOK]"
            ),
            "sharded routes fold into one \\n-joined note; the unpaired row before \
             the Logic SQL is dropped"
        );
    }

    #[test]
    fn a_logic_sql_without_actual_rows_keeps_actual_sql_empty() {
        let entries = run(&["Logic SQL: SELECT 1"]);
        assert_eq!(entries[0].actual_sql, None);
    }

    #[test]
    fn the_next_logic_row_closes_the_previous_statement() {
        let entries = run(&[
            "Logic SQL: SELECT 1",
            "Actual SQL: ds_0 ::: SELECT 1 ::: []",
            "Logic SQL: SELECT 2",
            "Actual SQL: ds_1 ::: SELECT 2 ::: []",
        ]);
        assert_eq!(entries.len(), 2);
        assert_eq!(entries[0].sql, "SELECT 1");
        assert_eq!(entries[0].line_no, 1, "the Logic row owns the entry");
        assert_eq!(entries[1].sql, "SELECT 2");
        assert_eq!(entries[1].line_no, 3);
        assert_eq!(
            entries[0].actual_sql.as_deref(),
            Some("ds_0 ::: SELECT 1 ::: []")
        );
        assert_eq!(
            entries[1].actual_sql.as_deref(),
            Some("ds_1 ::: SELECT 2 ::: []")
        );
    }

    #[test]
    fn a_log_framework_prefix_is_tolerated_and_its_thread_kept() {
        let entries = run(&[
            "2026-08-15 10:00:01.123 INFO 4242 --- [nio-8080-exec-1] ShardingSphere-SQL : Logic SQL: select id from t where id = 1",
            "2026-08-15 10:00:01.124 INFO 4242 --- [nio-8080-exec-1] ShardingSphere-SQL : Actual SQL: ds_0 ::: select id from t_0 where id = 1 ::: []",
        ]);
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].sql, "select id from t where id = 1");
        assert!(entries[0].timestamp_ms.is_some(), "the Logic row's stamp");
    }

    #[test]
    fn the_keyword_match_is_case_sensitive_like_the_reference() {
        // `indexOf("Logic SQL:")` does not match `logic sql:`; such a row stays
        // noise instead of becoming a statement.
        let entries = run(&["logic sql: select 1"]);
        assert!(
            entries.is_empty(),
            "lower-case keyword is not the 5.x shape"
        );
    }

    #[test]
    fn a_blank_remainder_opens_nothing_but_closes_the_previous() {
        let entries = run(&["Logic SQL: select 1", "Logic SQL:   "]);
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].sql, "select 1");
    }

    #[test]
    fn an_unpaired_actual_row_is_dropped_and_never_lands_in_unparsed() {
        let analysis = parse(
            "Actual SQL: ds_0 ::: select 1 ::: []",
            &ParseOptions::default(),
        );
        assert!(analysis.entries.is_empty());
        assert!(
            analysis.unparsed_lines.is_empty(),
            "an Actual row is a known shape, not an unparsed line: {:?}",
            analysis.unparsed_lines
        );
    }

    #[test]
    fn provenance_pass_sees_the_shardingsphere_family() {
        let parsed = parse_with_sources(
            "Logic SQL: SELECT id FROM user WHERE id = 1",
            &ParseOptions::default(),
        );
        assert_eq!(parsed.analysis.entries.len(), 1);
        assert_eq!(parsed.analysis.entries[0].family.as_str(), "shardingsphere");
    }

    #[test]
    fn the_switch_turns_the_family_off() {
        let options = ParseOptions {
            shardingsphere_enabled: false,
            ..ParseOptions::default()
        };
        let analysis = parse("Logic SQL: select 1", &options);
        assert!(analysis.entries.is_empty());
    }
}
