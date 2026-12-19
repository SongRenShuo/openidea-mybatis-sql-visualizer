//! MyBatis & iBatis 2.x console family (reference `MyBatisLogParser`).
//!
//! Supported shapes:
//! - MyBatis: `==> Preparing: SELECT ...` / `==> Parameters: 1(Long), abc(String)`
//! - native: `Preparing:` / `Parameters:`
//! - `==>  Executing: ...` (`statementType="STATEMENT"`, no parameters)
//! - `<==      Total: N` closes a parameterless statement and records the count
//! - multi-line SQL: bare rows after `Preparing:` are appended
//! - iBatis 2.x (E-02): `{pstm-N} Executing Statement:` / `Parameters:` / `Types:`
//!   three-line groups, `{stmt-N} Statement:` direct output, `{conn-N}` consumed
//!   without emitting duplicate entries
//! - per-thread bucketing via [`ThreadRouter`] so concurrent threads never
//!   cross-pair `Preparing:` and `Parameters:` lines

use super::model::{Confidence, Family, message_keys};
use super::params::{
    Param, apply_ibatis_types, param_types, parse_ibatis_params, parse_ibatis_types, parse_mybatis,
    render_params,
};
use super::parser::{CloseRow, Emitter, PendingEntry, cap_sql};
use super::restore::restore;
use super::router::ThreadRouter;
use super::text::{after_ci, after_prefix, classify, find_ci, is_log_framework_line};

/// Cap on concurrently buffered iBatis `{pstm-N}` pending groups so malformed
/// logs cannot grow memory without bound.
const MAX_IBATIS_PENDING: usize = 64;

#[derive(Default)]
struct MyBatisBucket {
    pending_sql: Option<String>,
    pending_line_no: usize,
    pending_raw_line: String,
    pending_timestamp: Option<i64>,
    pending_thread: Option<String>,
    start_duration: Option<f64>,
    params: Vec<Param>,
    wait_sql: bool,
    wait_params: bool,
    continuing: bool,
    truncated: bool,
}

impl MyBatisBucket {
    fn is_collecting(&self) -> bool {
        self.continuing || self.wait_sql || self.wait_params
    }

    fn is_idle(&self) -> bool {
        self.pending_sql.is_none() && !self.wait_sql && !self.wait_params
    }

    /// Settle-eligible (E-06): complete pending SQL that is NOT waiting for
    /// missing `Parameters:` or a bare `Preparing:` SQL body.
    ///
    /// A single-line `Preparing: SELECT ... WHERE id = ?` carries a `placeholder`
    /// and is incomplete until `Parameters:` arrives; a parameterless statement
    /// (no `?`) is complete and may settle once its bucket is silent.
    fn has_settleable_complete(&self) -> bool {
        self.pending_sql
            .as_deref()
            .is_some_and(|sql| !self.wait_params && !self.wait_sql && !has_placeholders(sql))
    }

    fn append_continuation(&mut self, line: &str) -> bool {
        if !self.continuing {
            return false;
        }
        let Some(current) = self.pending_sql.as_mut() else {
            self.continuing = false;
            return false;
        };
        if current.len() + 1 + line.len() > 20_000 {
            self.continuing = false;
            self.truncated = true;
            return true;
        }
        current.push('\n');
        current.push_str(line.trim_end());
        true
    }

    fn start(&mut self, sql: &str, line_no: usize, line: &str, emitter: &Emitter<'_>) {
        self.pending_sql = Some(sql.to_string());
        self.pending_line_no = line_no;
        self.pending_raw_line = line.to_string();
        self.pending_timestamp = emitter.current_timestamp();
        self.pending_thread = emitter.current_thread();
        self.start_duration = emitter.current_duration();
        self.params.clear();
        self.wait_sql = false;
        self.wait_params = false;
        self.continuing = true;
        self.truncated = false;
    }

    /// Emit the pending statement (if any) and reset.
    fn close(&mut self, emitter: &mut Emitter<'_>, extra_key: Option<&str>) {
        let Some(sql) = self.pending_sql.take() else {
            self.continuing = false;
            self.wait_params = false;
            self.pending_thread = None;
            return;
        };
        let thread = self.pending_thread.take();
        let truncated = self.truncated;
        self.continuing = false;
        self.wait_params = false;
        self.wait_sql = false;
        self.truncated = false;

        let params = std::mem::take(&mut self.params);
        let (raw_sql, cut) = cap_sql(&sql, emitter.opts.max_sql_len);
        let restored = restore(&raw_sql, &params);
        let mut message_keys = Vec::new();
        let mut confidence = Confidence::Exact;

        if cut || truncated {
            confidence = Confidence::Partial;
            message_keys.push(message_keys::ENTRY_SQL_TRUNCATED.to_string());
        }
        if restored.placeholders == 0 && !params.is_empty() {
            confidence = Confidence::Partial;
            message_keys.push(message_keys::ENTRY_PARAMS_UNUSED.to_string());
        } else if restored.used < restored.placeholders {
            confidence = Confidence::Partial;
            message_keys.push(message_keys::ENTRY_PARAMS_MISSING.to_string());
        }
        if let Some(key) = extra_key {
            confidence = Confidence::Partial;
            message_keys.push(key.to_string());
        }

        let (rendered, param_note) = render_params(&params);
        if let Some(key) = param_note {
            confidence = Confidence::Partial;
            message_keys.push(key.to_string());
        }
        emitter.emit(PendingEntry {
            family: Family::MyBatis,
            line_no: self.pending_line_no,
            timestamp_ms: self.pending_timestamp,
            duration_ms: self.start_duration,
            raw_sql: raw_sql.clone(),
            sql: restored.sql,
            params: rendered,
            class: classify(&raw_sql),
            confidence,
            affected_rows: None,
            raw_line: (confidence != Confidence::Exact).then(|| self.pending_raw_line.clone()),
            message_keys,
            error_text: None,
            actual_sql: None,
            param_types: param_types(&params),
            thread,
        });
        self.pending_line_no = 0;
        self.pending_raw_line.clear();
        self.pending_timestamp = None;
        self.start_duration = None;
    }
}

/// One iBatis 2.x `{pstm-N}` statement waiting for its `Types:` companion row.
struct IbatisPending {
    sql: String,
    line_no: usize,
    raw_line: String,
    timestamp: Option<i64>,
    duration: Option<f64>,
    thread: Option<String>,
    /// `None` until `{pstm-N} Parameters:` arrives; `Some` once parameters are
    /// captured and the group is waiting for `{pstm-N} Types:`.
    params: Option<Vec<Param>>,
    last_activity_ms: Option<i64>,
}

#[derive(Default)]
pub(crate) struct MyBatisState {
    router: ThreadRouter<MyBatisBucket>,
    /// iBatis 2.x pending groups keyed by `{pstm-N}` numeric id, in insertion
    /// order (`Vec` keeps deterministic flush order without pulling in extra
    /// dependencies; capped at [`MAX_IBATIS_PENDING`]).
    ibatis_pending: Vec<(String, IbatisPending)>,
    /// Configured prefixes, already trimmed and lower-cased (computed once so
    /// the per-line path stays allocation-light).
    sql_prefix: String,
    param_prefix: String,
}

impl MyBatisState {
    /// State with the prefixes from `log.prefix` / `log.paramPrefix`.
    pub(crate) fn with_options(opts: &super::model::ParseOptions) -> Self {
        Self {
            router: ThreadRouter::new(false),
            ibatis_pending: Vec::new(),
            sql_prefix: opts.sql_prefix.trim().to_ascii_lowercase(),
            param_prefix: opts.param_prefix.trim().to_ascii_lowercase(),
        }
    }

    pub(crate) fn continuing(&self) -> bool {
        self.router.any(|b| b.continuing)
    }

    pub(crate) fn append_continuation_for_current_thread(&mut self, line: &str) -> bool {
        let Some(key) = self.router.most_recent_where(|b| b.continuing) else {
            return false;
        };
        self.router.get_mut(&key).append_continuation(line)
    }

    pub(crate) fn feed(
        &mut self,
        line_no: usize,
        line: &str,
        emitter: &mut Emitter<'_>,
        opts: &super::model::ParseOptions,
    ) -> bool {
        let token = emitter.current_thread();
        let now_ms = emitter.effective_timestamp();
        let key = self.router.route(
            token.as_deref(),
            now_ms,
            MyBatisBucket::is_collecting,
            MyBatisBucket::is_idle,
            |evicted| evicted.close(emitter, None),
        );

        // Branch 0 (E-02): iBatis 2.x `{pstm-N}` / `{conn-N}` / `{stmt-N}` rows.
        // Consumed unconditionally so they never fall through to configurable
        // MyBatis prefixes.
        if self.feed_ibatis(&key, line_no, line, emitter) {
            return true;
        }

        if let Some(after) = after_prefix(line, &self.sql_prefix, opts.mixed_prefix) {
            self.flush_ibatis(emitter);
            self.router.get_mut(&key).close(emitter, None);
            let rest = line[after..].trim();
            let bucket = self.router.get_mut(&key);
            if rest.is_empty() {
                bucket.wait_sql = true;
                bucket.wait_params = false;
                bucket.continuing = false;
            } else {
                bucket.start(rest, line_no, line, emitter);
            }
            return true;
        }

        if let Some(after) = after_prefix(line, &self.param_prefix, opts.mixed_prefix) {
            let bucket = self.router.get_mut(&key);
            if bucket.wait_sql || bucket.pending_sql.is_none() {
                bucket.wait_sql = false;
                bucket.wait_params = false;
                emitter.unparsed(line_no, line, message_keys::UNPARSED_ORPHAN_PARAMETERS);
                return true;
            }
            let rest = line[after..].trim();
            if rest.is_empty() {
                bucket.wait_params = true;
                bucket.continuing = false;
                return true;
            }
            bucket.params.extend(parse_mybatis(rest));
            bucket.close(emitter, None);
            return true;
        }

        // `SimpleStatementHandler`: `==>  Executing: <sql>` — already complete.
        if let Some(after) = after_ci(line, "executing:") {
            self.flush_ibatis(emitter);
            self.router.get_mut(&key).close(emitter, None);
            let sql = line[after..].trim();
            if sql.is_empty() {
                return true;
            }
            let (raw_sql, truncated) = cap_sql(sql, opts.max_sql_len);
            let restored = restore(&raw_sql, &[]);
            emitter.emit(PendingEntry {
                family: Family::MyBatis,
                line_no,
                timestamp_ms: emitter.current_timestamp(),
                duration_ms: emitter.current_duration(),
                raw_sql: raw_sql.clone(),
                sql: restored.sql,
                params: Vec::new(),
                class: classify(&raw_sql),
                confidence: if truncated {
                    Confidence::Partial
                } else {
                    Confidence::Exact
                },
                affected_rows: None,
                raw_line: truncated.then(|| line.to_string()),
                message_keys: if truncated {
                    vec![message_keys::ENTRY_SQL_TRUNCATED.to_string()]
                } else {
                    Vec::new()
                },
                error_text: None,
                actual_sql: None,
                param_types: Vec::new(),
                thread: emitter.current_thread(),
            });
            return true;
        }

        // Both mybatis close rows finish the current statement: `Total:` reports
        // result rows, `Updates:` reports changed rows. They also carry the only
        // end timestamp available, so the statement duration is the gap between
        // its `Preparing:` line and this row.
        if let Some(after) = after_ci(line, "total:") {
            let rows = parse_leading_u64(&line[after..]);
            if self.router.get_mut(&key).pending_sql.is_some() {
                self.router.get_mut(&key).close(emitter, None);
            }
            emitter.close_row(line_no, rows, CloseRow::Total);
            return true;
        }

        if let Some(after) = after_ci(line, "updates:") {
            let rows = parse_leading_u64(&line[after..]);
            if self.router.get_mut(&key).pending_sql.is_some() {
                self.router.get_mut(&key).close(emitter, None);
            }
            emitter.close_row(line_no, rows, CloseRow::Updates);
            return true;
        }

        if self.router.get_mut(&key).wait_sql {
            if line.trim().is_empty() {
                return true;
            }
            if is_log_framework_line(line) || is_foreign_statement_line(line) {
                return false;
            }
            let bucket = self.router.get_mut(&key);
            bucket.wait_sql = false;
            bucket.start(line.trim(), line_no, line, emitter);
            return true;
        }

        if self.router.get_mut(&key).wait_params {
            let bucket = self.router.get_mut(&key);
            bucket.wait_params = false;
            if line.trim().is_empty() {
                return true;
            }
            if find_ci(line, "preparing:").is_some() {
                // The statement has no parameters and the next statement starts
                // here; close and process this line as a new statement.
                bucket.close(emitter, None);
                return self.feed(line_no, line, emitter, opts);
            }
            if is_log_framework_line(line) || is_foreign_statement_line(line) {
                // The statement really has no parameters (MyBatis prints an
                // empty `Parameters:` prefix for some versions). Close and let
                // the line be processed by its own family.
                bucket.close(emitter, None);
                return false;
            }
            bucket.params.extend(parse_mybatis(line.trim()));
            bucket.close(emitter, None);
            return true;
        }

        false
    }

    /// Handle iBatis 2.x `{pstm-N}` / `{conn-N}` / `{stmt-N}` rows (E-02).
    fn feed_ibatis(
        &mut self,
        bucket_key: &Option<String>,
        line_no: usize,
        line: &str,
        emitter: &mut Emitter<'_>,
    ) -> bool {
        let Some((kind, id, rest)) = parse_ibatis_marker(line) else {
            return false;
        };
        match kind {
            IbatisKind::Conn => {
                // `{conn-N} Preparing Statement: <sql>` (and other conn rows):
                // consume without emitting; flush open iBatis groups when a new
                // prepare starts.
                if rest.starts_with("Preparing Statement:") {
                    self.flush_ibatis(emitter);
                }
            }
            IbatisKind::Stmt => {
                // `{stmt-N} Statement: <sql>` — plain Statement, already
                // complete with inline literals, no Parameters/Types rows.
                if let Some(sql_raw) = rest.strip_prefix("Statement:") {
                    self.router.get_mut(bucket_key).close(emitter, None);
                    let sql = sql_raw.trim();
                    if !sql.is_empty() {
                        emit_ibatis_sql(
                            sql,
                            line_no,
                            line,
                            Vec::new(),
                            emitter.current_timestamp(),
                            emitter.current_duration(),
                            emitter.current_thread(),
                            emitter,
                        );
                    }
                }
            }
            IbatisKind::Pstm => {
                if let Some(sql_raw) = rest.strip_prefix("Executing Statement:") {
                    // Same pstm id reused: close the prior pending group untyped.
                    if let Some(prev) = self.remove_ibatis(&id) {
                        emit_ibatis_pending(prev, emitter);
                    }
                    self.router.get_mut(bucket_key).close(emitter, None);
                    let sql = sql_raw.trim();
                    if !sql.is_empty() {
                        self.push_ibatis(
                            id,
                            IbatisPending {
                                sql: sql.to_string(),
                                line_no,
                                raw_line: line.to_string(),
                                timestamp: emitter.current_timestamp(),
                                duration: emitter.current_duration(),
                                thread: emitter.current_thread(),
                                params: None,
                                last_activity_ms: emitter.current_timestamp(),
                            },
                            emitter,
                        );
                    }
                } else if let Some(params_raw) = rest.strip_prefix("Parameters:") {
                    let parsed = parse_ibatis_params(params_raw.trim());
                    if let Some(pos) = self.ibatis_pending.iter().position(|(k, _)| k == &id) {
                        if self.ibatis_pending[pos].1.params.is_some() {
                            // Batch / repeated execution on same pstm id: close
                            // prior untyped, start a fresh group for this batch.
                            let prev = self.ibatis_pending.remove(pos).1;
                            let sql = prev.sql.clone();
                            let prev_line_no = prev.line_no;
                            let prev_raw_line = prev.raw_line.clone();
                            let prev_ts = prev.timestamp;
                            let prev_dur = prev.duration;
                            let prev_thread = prev.thread.clone();
                            emit_ibatis_pending(prev, emitter);
                            self.push_ibatis(
                                id,
                                IbatisPending {
                                    sql,
                                    line_no: prev_line_no,
                                    raw_line: prev_raw_line,
                                    timestamp: prev_ts,
                                    duration: prev_dur,
                                    thread: prev_thread,
                                    params: Some(parsed),
                                    last_activity_ms: emitter.current_timestamp(),
                                },
                                emitter,
                            );
                        } else {
                            let entry = &mut self.ibatis_pending[pos].1;
                            entry.params = Some(parsed);
                            if emitter.current_timestamp().is_some() {
                                entry.last_activity_ms = emitter.current_timestamp();
                            }
                        }
                    }
                } else if let Some(types_raw) = rest.strip_prefix("Types:") {
                    if let Some(pos) = self.ibatis_pending.iter().position(|(k, _)| k == &id) {
                        let has_params = self.ibatis_pending[pos].1.params.is_some();
                        if has_params {
                            let pending = self.ibatis_pending.remove(pos).1;
                            let params = pending.params.as_deref().unwrap_or(&[]);
                            let types = parse_ibatis_types(types_raw.trim());
                            let merged = apply_ibatis_types(params, &types);
                            emit_ibatis_sql(
                                &pending.sql,
                                pending.line_no,
                                &pending.raw_line,
                                merged,
                                pending.timestamp,
                                pending.duration,
                                pending.thread,
                                emitter,
                            );
                        }
                    }
                }
            }
        }
        true
    }

    fn push_ibatis(&mut self, id: String, pending: IbatisPending, emitter: &mut Emitter<'_>) {
        while self.ibatis_pending.len() >= MAX_IBATIS_PENDING {
            let (_, oldest) = self.ibatis_pending.remove(0);
            emit_ibatis_pending(oldest, emitter);
        }
        self.ibatis_pending.push((id, pending));
    }

    fn remove_ibatis(&mut self, id: &str) -> Option<IbatisPending> {
        let pos = self.ibatis_pending.iter().position(|(k, _)| k == id)?;
        Some(self.ibatis_pending.remove(pos).1)
    }

    fn flush_ibatis(&mut self, emitter: &mut Emitter<'_>) {
        if self.ibatis_pending.is_empty() {
            return;
        }
        let items = std::mem::take(&mut self.ibatis_pending);
        for (_, pending) in items {
            emit_ibatis_pending(pending, emitter);
        }
    }

    fn flush_ibatis_settled(&mut self, now_ms: i64, settle_ms: i64, emitter: &mut Emitter<'_>) {
        let mut remaining = Vec::with_capacity(self.ibatis_pending.len());
        let items = std::mem::take(&mut self.ibatis_pending);
        for (id, pending) in items {
            let settled = pending
                .last_activity_ms
                .is_some_and(|last| now_ms.saturating_sub(last) >= settle_ms);
            if settled {
                emit_ibatis_pending(pending, emitter);
            } else {
                remaining.push((id, pending));
            }
        }
        self.ibatis_pending = remaining;
    }

    fn ibatis_has_settleable(&self) -> bool {
        !self.ibatis_pending.is_empty()
    }

    pub(crate) fn close_key(
        &mut self,
        key: &Option<String>,
        emitter: &mut Emitter<'_>,
        extra_key: Option<&str>,
    ) {
        if let Some(bucket) = self.router.get_mut_opt(key) {
            bucket.close(emitter, extra_key);
        }
    }

    /// Flush every open bucket and iBatis group (deterministic order).
    pub(crate) fn close_all(&mut self, emitter: &mut Emitter<'_>, extra_key: Option<&str>) {
        self.flush_ibatis(emitter);
        for key in self.router.all_keys_ordered() {
            self.close_key(&key, emitter, extra_key);
        }
    }

    /// Flush only settle-eligible buckets whose last activity is at least
    /// `settle_ms` before `now_ms` (E-06).
    pub(crate) fn close_settled(&mut self, now_ms: i64, settle_ms: i64, emitter: &mut Emitter<'_>) {
        self.flush_ibatis_settled(now_ms, settle_ms, emitter);
        for key in self.router.settled_keys(now_ms, settle_ms) {
            if self
                .router
                .get_mut_opt(&key)
                .is_some_and(|b| b.has_settleable_complete())
            {
                self.router.get_mut(&key).close(emitter, None);
            }
        }
    }

    /// True when any settle-eligible complete statement exists (independent of
    /// wall-clock elapsed time).
    pub(crate) fn has_settleable_complete(&self) -> bool {
        self.ibatis_has_settleable() || self.router.any(MyBatisBucket::has_settleable_complete)
    }

    /// Flush open buckets belonging to `thread` (when `Some`), or all buckets
    /// when `thread` is `None`.
    pub(crate) fn close_for_thread(
        &mut self,
        thread: Option<&str>,
        emitter: &mut Emitter<'_>,
        extra_key: Option<&str>,
    ) {
        match thread {
            Some(target) => {
                let key = Some(target.to_string());
                self.close_key(&key, emitter, extra_key);
            }
            None => self.close_all(emitter, extra_key),
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum IbatisKind {
    Pstm,
    Conn,
    Stmt,
}

/// Parse `{pstm-N}` / `{conn-N}` / `{stmt-N}` from a console line, returning
/// `(kind, numeric_id, trimmed_remainder_after_marker)`.
fn parse_ibatis_marker(line: &str) -> Option<(IbatisKind, String, &str)> {
    let bytes = line.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'{' {
            let rest = &line[i + 1..];
            let (kind, prefix_len) = if rest.starts_with("pstm-") {
                (IbatisKind::Pstm, 5)
            } else if rest.starts_with("conn-") {
                (IbatisKind::Conn, 5)
            } else if rest.starts_with("stmt-") {
                (IbatisKind::Stmt, 5)
            } else {
                i += 1;
                continue;
            };
            let id_start = i + 1 + prefix_len;
            let mut j = id_start;
            while j < bytes.len() && bytes[j].is_ascii_digit() {
                j += 1;
            }
            if j > id_start && j < bytes.len() && bytes[j] == b'}' {
                let id = line[id_start..j].to_string();
                let tail = line[j + 1..].trim();
                return Some((kind, id, tail));
            }
        }
        i += 1;
    }
    None
}

fn emit_ibatis_pending(pending: IbatisPending, emitter: &mut Emitter<'_>) {
    let params = pending.params.unwrap_or_default();
    emit_ibatis_sql(
        &pending.sql,
        pending.line_no,
        &pending.raw_line,
        params,
        pending.timestamp,
        pending.duration,
        pending.thread,
        emitter,
    );
}

#[allow(clippy::too_many_arguments)]
fn emit_ibatis_sql(
    sql: &str,
    line_no: usize,
    raw_line: &str,
    params: Vec<Param>,
    timestamp_ms: Option<i64>,
    duration_ms: Option<f64>,
    thread: Option<String>,
    emitter: &mut Emitter<'_>,
) {
    let (raw_sql, cut) = cap_sql(sql, emitter.opts.max_sql_len);
    let restored = restore(&raw_sql, &params);
    let mut message_keys = Vec::new();
    let mut confidence = Confidence::Exact;
    if cut {
        confidence = Confidence::Partial;
        message_keys.push(message_keys::ENTRY_SQL_TRUNCATED.to_string());
    }
    if restored.placeholders == 0 && !params.is_empty() {
        confidence = Confidence::Partial;
        message_keys.push(message_keys::ENTRY_PARAMS_UNUSED.to_string());
    } else if restored.used < restored.placeholders {
        confidence = Confidence::Partial;
        message_keys.push(message_keys::ENTRY_PARAMS_MISSING.to_string());
    }
    let (rendered, param_note) = render_params(&params);
    if let Some(key) = param_note {
        confidence = Confidence::Partial;
        message_keys.push(key.to_string());
    }
    emitter.emit(PendingEntry {
        family: Family::Ibatis,
        line_no,
        timestamp_ms,
        duration_ms,
        raw_sql: raw_sql.clone(),
        sql: restored.sql,
        params: rendered,
        class: classify(&raw_sql),
        confidence,
        affected_rows: None,
        raw_line: (confidence != Confidence::Exact).then(|| raw_line.to_string()),
        message_keys,
        error_text: None,
        actual_sql: None,
        param_types: param_types(&params),
        thread,
    });
}

fn has_placeholders(sql: &str) -> bool {
    !super::restore::placeholder_positions(sql).is_empty()
}

fn parse_leading_u64(text: &str) -> Option<u64> {
    let mut value = 0u64;
    let mut digits = 0;
    for b in text.bytes() {
        if b.is_ascii_digit() {
            value = value.saturating_mul(10).saturating_add(u64::from(b - b'0'));
            digits += 1;
        } else if b == b' ' || b == b'\t' {
            if digits > 0 {
                break;
            }
        } else {
            break;
        }
    }
    (digits > 0).then_some(value)
}

/// Lines belonging to another family must not be taken as a MyBatis SQL block.
fn is_foreign_statement_line(line: &str) -> bool {
    let lower = line.to_ascii_lowercase();
    line.trim_start().starts_with("/*")
        || find_ci(line, "hibernate:").is_some()
        || find_ci(line, "binding parameter").is_some()
        || find_ci(line, "setting sql statement parameter value").is_some()
        || lower.contains("executing prepared sql")
        || find_ci(line, "calling stored procedure").is_some()
        || line.contains('|') && super::p6spy::looks_like_row(line)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::log::model::ParseOptions;
    use crate::core::log::parse;

    fn run(lines: &[&str]) -> Vec<super::super::model::LogEntry> {
        parse(&lines.join("\n"), &ParseOptions::default()).entries
    }

    #[test]
    fn pairs_preparing_and_parameters() {
        let entries = run(&[
            "==>  Preparing: SELECT id, name FROM user WHERE id = ? AND status = ?",
            "==> Parameters: 1(Long), active(String)",
        ]);
        assert_eq!(entries.len(), 1);
        assert_eq!(
            entries[0].sql,
            "SELECT id, name FROM user WHERE id = 1 AND status = 'active'"
        );
        assert_eq!(entries[0].params, vec!["1", "'active'"]);
        assert_eq!(entries[0].confidence, Confidence::Exact);
    }

    #[test]
    fn parameterless_statement_closes_on_total() {
        let entries = run(&["==>  Preparing: SELECT COUNT(*) FROM user", "==> Total: 1"]);
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].sql, "SELECT COUNT(*) FROM user");
        assert_eq!(entries[0].result_rows, Some(1));
        assert_eq!(entries[0].affected_rows, None);
        assert_eq!(entries[0].class, super::super::model::EntryClass::Select);
    }

    #[test]
    fn updates_row_records_affected_rows_not_result_rows() {
        let entries = run(&[
            "==>  Preparing: UPDATE user SET state = ? WHERE id = ?",
            "==> Parameters: 1(Integer), 2(Long)",
            "<==    Updates: 3",
        ]);
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].affected_rows, Some(3));
        assert_eq!(entries[0].result_rows, None);
    }

    #[test]
    fn multiline_sql_is_joined() {
        let entries = run(&[
            "2026-08-15 10:00:00.123 INFO x - ==>  Preparing: SELECT id",
            "  , name FROM user",
            " WHERE id = ?",
            "2026-08-15 10:00:00.124 INFO x - ==> Parameters: 7(Long)",
        ]);
        assert_eq!(entries.len(), 1);
        assert_eq!(
            entries[0].sql,
            "SELECT id\n  , name FROM user\n WHERE id = 7"
        );
    }
}
