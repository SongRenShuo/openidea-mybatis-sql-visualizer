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
//! * A `Logic SQL:` row **closes the previous statement** and opens a new one;
//!   the last statement of a text has no successor row, so it is closed by the
//!   pass's own flush (`Parser::flush_open`, which is what the reference's
//!   `closePending()` does for `EngineApi.renderLogs`).
//! * Actual parameters are physical-SQL values: pagination rewriting changes
//!   them, so they can never be mapped back to the Logic SQL. The Logic SQL
//!   keeps its own text and its own placeholders; the `Actual SQL:` text is a
//!   separate, read-only note in the reference (`LogSqlEntry.actualSql`), never
//!   substituted into the statement.
//!
//! ## Known gap against the reference
//!
//! [`super::model::LogEntry`] has no `actual_sql` field (nothing in this build
//! renders the folded note), so `Actual SQL:` segments are consumed and dropped
//! instead of being attached. They are **not** turned into a second entry and
//! **not** merged into the Logic SQL — the two things the reference forbids.
//!
//! Noise rows do not close an open statement (the reference keeps the pair until
//! the next `Logic SQL:` row): interleaving with another family's rows is the
//! one case the reference's own TODO leaves unsampled.

use super::model::{Confidence, Family, message_keys};
use super::parser::{Emitter, PendingEntry, cap_sql};
use super::text::classify;

/// `Logic SQL:` — the statement row (case-sensitive, like the reference).
const LOGIC_SQL_PREFIX: &str = "Logic SQL:";
/// `Actual SQL:` — the routing copy printed under a `Logic SQL:` row.
const ACTUAL_SQL_PREFIX: &str = "Actual SQL:";

/// One open `Logic SQL:` statement, waiting for its successor row.
struct Pending {
    /// Statement text as written after the keyword (trimmed, uncapped).
    sql: String,
    line_no: usize,
    /// Whole `Logic SQL:` row, kept for `raw_line` when the SQL is truncated.
    raw_line: String,
    timestamp: Option<i64>,
    duration: Option<f64>,
    thread: Option<String>,
}

#[derive(Default)]
pub(crate) struct ShardingSphereState {
    pending: Option<Pending>,
}

impl ShardingSphereState {
    pub(crate) fn feed(&mut self, line_no: usize, line: &str, emitter: &mut Emitter<'_>) -> bool {
        // 1. `Actual SQL:` → consumed. Unpaired rows are dropped (waiting-state
        // pairing, same convention as JdbcTemplate's parameter rows).
        if after_keyword(line, ACTUAL_SQL_PREFIX).is_some() {
            return true;
        }
        // 2. `Logic SQL:` → close the previous statement, open this one.
        if let Some(segment) = after_keyword(line, LOGIC_SQL_PREFIX) {
            self.close(emitter);
            let sql = segment.trim();
            // A blank remainder opens nothing (reference: 5.x never prints the
            // keyword alone, so an empty tail is not a statement).
            if sql.is_empty() {
                return true;
            }
            self.pending = Some(Pending {
                sql: sql.to_string(),
                line_no,
                raw_line: line.to_string(),
                timestamp: emitter.current_timestamp(),
                duration: emitter.current_duration(),
                thread: emitter.current_thread(),
            });
            return true;
        }
        false
    }

    /// Emit the open statement, if any.
    pub(crate) fn close(&mut self, emitter: &mut Emitter<'_>) {
        let Some(pending) = self.pending.take() else {
            return;
        };
        let (raw_sql, truncated) = cap_sql(&pending.sql, emitter.opts.max_sql_len);
        // No parameters are ever restored from the `Actual SQL:` copy, so what
        // the row printed is already the executable form.
        let sql = raw_sql.clone();
        let confidence = if truncated {
            Confidence::Partial
        } else {
            Confidence::Exact
        };
        emitter.emit(PendingEntry {
            family: Family::ShardingSphere,
            line_no: pending.line_no,
            timestamp_ms: pending.timestamp,
            duration_ms: pending.duration,
            raw_sql,
            sql,
            params: Vec::new(),
            class: classify(&pending.sql),
            confidence,
            affected_rows: None,
            raw_line: truncated.then(|| pending.raw_line.clone()),
            message_keys: if truncated {
                vec![message_keys::ENTRY_SQL_TRUNCATED.to_string()]
            } else {
                Vec::new()
            },
            thread: pending.thread,
        });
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
