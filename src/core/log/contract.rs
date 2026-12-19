//! U2 log contract projection: [`LogEntry`] → `contracts/log-entry.schema.json`
//! and [`LogEvent`] (the port's `CaptureEvent` fields) →
//! `contracts/log-event.schema.json` (C §U2).
//!
//! Pure projection, like the rest of `core`: no `host::` calls, no I/O, no
//! clock, no config, no PSI/index. The contract is the unique truth; this
//! module never decides a fact, it only renames this crate's fields to the
//! contract's camelCase keys (`contracts/README.md` §5.1 has the mapping
//! table) and drops what this side has no source for.
//!
//! | contract key | port source |
//! | --- | --- |
//! | `family` | `LogEntry.family` via [`family_of`] (`ShardingSphere` → `sharding`, not the enum's own name) |
//! | `lineNo` | `LogEntry.line_no` (1-based line in the analysed text) |
//! | `timestampMs` / `durationMs` | `timestamp_ms` / `duration_ms` (`null` = 未知) |
//! | `sql` / `rawSql` | `sql` / `raw_sql` |
//! | `params` | `params: Vec<String>` + `param_types` → `[{value, type}]` (`type: null` when the row stated no type — never guessed) |
//! | `class` | `class: EntryClass` via [`class_of`] |
//! | `confidence` | `confidence: Confidence` via [`confidence_of`] |
//! | `affectedRows` / `resultRows` | `affected_rows` / `result_rows` (`<== Updates:` / `<== Total:`) |
//! | `messageKeys` | `message_keys` (keys only, never text) |
//! | `threadName` / `mapperStatement` / `requestTag` | `LineSource.thread` / `SourceRef::key()` / `LineSource.request_id`, when the caller passes the row's [`LineSource`] |
//! | `errorText` | `LogEntry.error_text` (error text bound back from the same thread, E-04) |
//! | `actualSql` | `LogEntry.actual_sql` (ShardingSphere `Actual SQL:` note, E-05) |
//!
//! Deliberately **omitted** (no source on this side; an absent key is the
//! schema's documented default, a made-up value would be a lie): `durationKind`,
//! `dedupeKey`, `nPlusOneKey`, `sourceFile`, `sourceLine`,
//! `sourceCandidates`, `stackDigest`, `sourceFrameFallback`,
//! `sourceFrameJarOnly`, `databaseName`, `dialectName`,
//! `captureProvenance`, `networkEndpoint`. `dedupeKey` /
//! `nPlusOneKey` / `sourceFile` / `sourceLine` live on the panel row or the
//! analysis (`LogRow` is host-shell, not contract); the rest are facts only the
//! IntelliJ-side capture produces.
//!
//! `raw_line` stays out too: it is the unparsed original text kept for the
//! panel, not a `LogEntry` contract field.
//!
//! Invariants I1/I2/I3 (`allOf` in `log-entry.schema.json`) are properties of
//! the parser's output — `unresolved` rows carry no SQL and are `error`/`other`,
//! every other row carries SQL — so the adapter projects `confidence`, `sql`
//! and `class` verbatim and asserts the invariants in debug builds
//! ([`debug_assert_invariants`]) instead of silently rewriting facts.

use serde_json::{Value, json};

use super::model::{Confidence, EntryClass, Family, LogEntry};
use super::source::LineSource;

/// `Family` → contract `family` (7-value converged enum).
///
/// No wildcard arm: a new `Family` variant fails to compile here until someone
/// maps it on purpose. `ShardingSphere` is `sharding` in the contract — the
/// contract value is not this enum's own `as_str()`.
pub fn family_of(family: Family) -> &'static str {
    match family {
        Family::MyBatis => "mybatis",
        Family::Ibatis => "ibatis",
        Family::P6Spy => "p6spy",
        Family::Hibernate => "hibernate",
        Family::JdbcTemplate => "jdbc_template",
        Family::ShardingSphere => "sharding",
        Family::Unknown => "unknown",
    }
}

/// `EntryClass` → contract `class` (same value domain, so one-to-one).
pub fn class_of(class: EntryClass) -> &'static str {
    match class {
        EntryClass::Select => "select",
        EntryClass::Insert => "insert",
        EntryClass::Update => "update",
        EntryClass::Delete => "delete",
        EntryClass::Ddl => "ddl",
        EntryClass::Other => "other",
        EntryClass::Error => "error",
    }
}

/// `Confidence` → contract `confidence` (`exact | partial | unresolved`).
pub fn confidence_of(confidence: Confidence) -> &'static str {
    match confidence {
        Confidence::Exact => "exact",
        Confidence::Partial => "partial",
        Confidence::Unresolved => "unresolved",
    }
}

/// Project one parsed log entry to the contract JSON text.
pub fn log_entry_to_contract(entry: &LogEntry) -> String {
    log_entry_to_contract_with_source(entry, None)
}

/// Same, plus the row provenance keys the caller can supply
/// (`threadName` / `mapperStatement` / `requestTag`). Pass
/// `parsed.sources.get(entry.line_no)`; `None` leaves those keys out.
pub fn log_entry_to_contract_with_source(entry: &LogEntry, source: Option<&LineSource>) -> String {
    serde_json::to_string(&log_entry_to_value(entry, source)).expect("contract fields serialise")
}

/// The contract object as a [`Value`] — what the JSON text is built from and
/// what a parity runner diffs field by field.
pub fn log_entry_to_value(entry: &LogEntry, source: Option<&LineSource>) -> Value {
    let mut value = json!({
        "family": family_of(entry.family),
        "lineNo": entry.line_no,
        "timestampMs": entry.timestamp_ms,
        "durationMs": duration_of(entry.duration_ms),
        "sql": entry.sql,
        "rawSql": entry.raw_sql,
        "params": entry
            .params
            .iter()
            .enumerate()
            .map(|(index, param)| {
                let ty = entry
                    .param_types
                    .get(index)
                    .cloned()
                    .flatten()
                    .map(Value::String)
                    .unwrap_or(Value::Null);
                json!({ "value": param, "type": ty })
            })
            .collect::<Vec<_>>(),
        "class": class_of(entry.class),
        "confidence": confidence_of(entry.confidence),
        "affectedRows": entry.affected_rows,
        "resultRows": entry.result_rows,
        "messageKeys": entry.message_keys,
    });
    let fields = value.as_object_mut().expect("object literal");
    if let Some(error_text) = &entry.error_text {
        fields.insert("errorText".to_string(), json!(error_text));
    }
    if let Some(actual_sql) = &entry.actual_sql {
        fields.insert("actualSql".to_string(), json!(actual_sql));
    }
    if let Some(line) = source {
        if let Some(thread) = &line.thread {
            fields.insert("threadName".to_string(), json!(thread));
        }
        if let Some(request_id) = &line.request_id {
            fields.insert("requestTag".to_string(), json!(request_id));
        }
        if let Some(reference) = &line.source {
            fields.insert("mapperStatement".to_string(), json!(reference.key()));
        }
    }
    debug_assert_invariants(&value);
    value
}

/// The wire event fields the U2 `log-event` contract projects, borrowed as a
/// plain struct instead of `crate::capture::ws::CaptureEvent`.
///
/// Why a local struct: `core` must not import the capture layer (`ws.rs` pulls
/// `host::` in, and the `#[path]` test harnesses — `tests/l11_commands.rs`,
/// `tests/l16_arg_entry.rs` — include `src/core/mod.rs` **without**
/// `capture`, so a `crate::capture` path would not compile there). The call
/// site is one line:
///
/// ```ignore
/// use crate::core::log::contract::LogEvent;
/// let contract = LogEvent {
///     sql: &event.sql,
///     params: &event.params,
///     timestamp_ms: event.timestamp_ms,
///     duration_ms: event.duration_ms,
///     error: event.error.as_deref(),
///     url: event.url.as_deref(),
///     source: &event.source,
/// };
/// log_event_to_contract(&contract);
/// ```
#[derive(Debug, Clone, Copy)]
pub struct LogEvent<'a> {
    /// `CaptureEvent.sql` — the placeholder-form SQL (E1 requires non-blank).
    pub sql: &'a str,
    /// `CaptureEvent.params` — raw `[index, value, type]` tuples or bare values.
    pub params: &'a [Value],
    /// `CaptureEvent.timestamp_ms`.
    pub timestamp_ms: u64,
    /// `CaptureEvent.duration_ms` (milliseconds, sub-ms part kept).
    pub duration_ms: Option<f64>,
    /// `CaptureEvent.error`.
    pub error: Option<&'a str>,
    /// `CaptureEvent.url` — the raw connect URL; stays in the contract's `url`
    /// field only.
    pub url: Option<&'a str>,
    /// `CaptureEvent.source` (`file:line`).
    pub source: &'a str,
}

/// Project one captured event to `log-event.schema.json` JSON text.
///
/// `None` when the event carries no SQL: invariant E1 says a blank event is not
/// a log event (the receiver drops it and counts it, per the schema). Never
/// fabricate an entry for it.
pub fn log_event_to_contract(event: &LogEvent<'_>) -> Option<String> {
    Some(serde_json::to_string(&log_event_to_value(event)?).expect("contract fields serialise"))
}

/// The `log-event` object as a [`Value`], or `None` for the E1 blank-SQL case.
///
/// Projected: `sql`, `params` (the agent's `[index, value, type]` triples drop
/// `index` and become `{value, type}` — order is placeholder order),
/// `timestampMs`, `durationMs`, `errorText`, `url`, and `sourceFile` /
/// `sourceLine` split out of the `file:line` string.
///
/// Omitted (absent key = the schema's default, not guessed): `family` (the
/// channel decides it, this event carries no family), `durationKind` (same),
/// `updateCount`, `sourceCandidates`, `sourceFrameFallback`, `stackDigest`,
/// `threadName`, `requestTag`, `mapperStatement`, `aggregatedCount`.
///
/// **Credential red line**: `url` is the one field the contract allows the raw
/// connection URL in, and it goes nowhere else — no parsed `databaseName` /
/// `dialectName` / `networkEndpoint` is derived here.
pub fn log_event_to_value(event: &LogEvent<'_>) -> Option<Value> {
    if !event.sql.chars().any(|c| !c.is_whitespace()) {
        return None;
    }
    let mut value = json!({
        "sql": event.sql,
        "params": event.params.iter().map(event_param).collect::<Vec<_>>(),
        "timestampMs": event.timestamp_ms,
        "durationMs": duration_of(event.duration_ms),
        "errorText": event.error,
        "url": event.url,
    });
    let fields = value.as_object_mut().expect("object literal");
    let (file, line) = source_parts(event.source);
    if let Some(file) = file {
        fields.insert("sourceFile".to_string(), json!(file));
    }
    if let Some(line) = line {
        fields.insert("sourceLine".to_string(), json!(line));
    }
    Some(value)
}

/// `durationMs` is `minimum: 0` in both schemas, and a NaN/infinity would not
/// serialise: anything unusable becomes `null` (= not measured), never `0`.
fn duration_of(ms: Option<f64>) -> Option<f64> {
    ms.filter(|ms| ms.is_finite() && *ms >= 0.0)
}

/// One event parameter as `{value, type}` (both keys always present; `null` is
/// "unknown", not "no such key").
///
/// Accepted shapes, mirroring the capture bridge: the agent tuple
/// `[index, value, type]`, an object `{value, type}`, or a bare value (then
/// `type` is null — this side does not guess a JVM type name).
fn event_param(param: &Value) -> Value {
    let (value, kind) = match param {
        Value::Array(items) => (
            items.get(1).and_then(value_text),
            items.get(2).and_then(Value::as_str).map(str::to_string),
        ),
        Value::Object(map) => (
            map.get("value")
                .or_else(|| map.get("val"))
                .and_then(value_text),
            map.get("type")
                .or_else(|| map.get("ty"))
                .and_then(Value::as_str)
                .map(str::to_string),
        ),
        other => (value_text(other), None),
    };
    json!({ "value": value, "type": kind })
}

/// The printed form of a parameter value; `null` = the SQL `null` literal.
fn value_text(value: &Value) -> Option<String> {
    match value {
        Value::Null => None,
        Value::String(text) => Some(text.clone()),
        Value::Bool(flag) => Some(flag.to_string()),
        Value::Number(number) => Some(number.to_string()),
        other => Some(other.to_string()),
    }
}

/// `UserMapper.java:88` → `("UserMapper.java", Some(88))`. A missing or
/// unparsable line number is `None` (= unknown), never `0` by guess; an empty
/// string yields nothing at all.
fn source_parts(source: &str) -> (Option<&str>, Option<u64>) {
    let trimmed = source.trim();
    if trimmed.is_empty() {
        return (None, None);
    }
    match trimmed.rsplit_once(':') {
        Some((file, line)) => {
            let file = file.trim();
            let line = line.trim().parse::<u64>().ok();
            ((!file.is_empty()).then_some(file), line)
        }
        None => (Some(trimmed), None),
    }
}

/// Invariants `allOf` I1/I2/I3 of `log-entry.schema.json`.
///
/// Debug-only on purpose: the parser owns these facts (an unresolved row is an
/// error row: no SQL, `error` class; every other row has SQL). If a producer
/// ever breaks one, the contract output would be schema-invalid — fail the test
/// instead of quietly rewriting `sql` / `confidence` / `class` here.
fn debug_assert_invariants(fields: &Value) {
    let confidence = fields
        .get("confidence")
        .and_then(Value::as_str)
        .unwrap_or("");
    let sql = fields.get("sql").and_then(Value::as_str).unwrap_or("");
    let class = fields.get("class").and_then(Value::as_str).unwrap_or("");
    match confidence {
        "unresolved" => {
            debug_assert!(
                sql.is_empty(),
                "U2 I1: unresolved must not carry SQL: {fields}"
            );
            debug_assert!(
                matches!(class, "error" | "other"),
                "U2 I3: unresolved class must be error/other: {fields}"
            );
        }
        "exact" | "partial" => debug_assert!(
            !sql.is_empty(),
            "U2 I2: {confidence} requires non-empty sql: {fields}"
        ),
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;
    use std::path::Path;

    use serde_json::{Value, json};

    use super::*;
    use crate::core::log::{ParseOptions, parse, parse_with_sources};

    /// Every key `log-entry.schema.json` declares in `properties` (30 fields).
    const SCHEMA_KEYS: [&str; 30] = [
        "family",
        "lineNo",
        "timestampMs",
        "durationMs",
        "durationKind",
        "sql",
        "rawSql",
        "params",
        "class",
        "confidence",
        "affectedRows",
        "resultRows",
        "errorText",
        "messageKeys",
        "dedupeKey",
        "nPlusOneKey",
        "sourceFile",
        "sourceLine",
        "sourceCandidates",
        "stackDigest",
        "threadName",
        "sourceFrameFallback",
        "sourceFrameJarOnly",
        "mapperStatement",
        "requestTag",
        "databaseName",
        "dialectName",
        "actualSql",
        "captureProvenance",
        "networkEndpoint",
    ];

    /// `required` of `log-entry.schema.json`.
    const REQUIRED_KEYS: [&str; 7] = [
        "family",
        "lineNo",
        "sql",
        "rawSql",
        "params",
        "confidence",
        "messageKeys",
    ];

    const CONTRACT_FAMILIES: [&str; 7] = [
        "mybatis",
        "ibatis",
        "hibernate",
        "jdbc_template",
        "p6spy",
        "sharding",
        "unknown",
    ];

    const CONTRACT_CLASSES: [&str; 7] = [
        "select", "insert", "update", "delete", "ddl", "other", "error",
    ];

    const CONTRACT_CONFIDENCES: [&str; 3] = ["exact", "partial", "unresolved"];

    fn entry() -> LogEntry {
        LogEntry {
            family: Family::MyBatis,
            line_no: 3,
            timestamp_ms: Some(1_700_000_000_000),
            duration_ms: Some(12.5),
            sql: "SELECT * FROM t WHERE a = 1 AND b = 'x'".to_string(),
            params: vec!["1".to_string(), "x".to_string()],
            class: EntryClass::Select,
            confidence: Confidence::Exact,
            raw_sql: "SELECT * FROM t WHERE a = ? AND b = ?".to_string(),
            affected_rows: Some(3),
            result_rows: Some(2),
            raw_line: None,
            message_keys: vec!["log.entry.params_unused".to_string()],
            error_text: None,
            actual_sql: None,
            param_types: Vec::new(),
            thread: None,
        }
    }

    fn value_of(entry: &LogEntry) -> Value {
        serde_json::from_str(&log_entry_to_contract(entry)).expect("contract output is JSON")
    }

    // ------------------------------------------------------------------
    // Enum mapping
    // ------------------------------------------------------------------

    #[test]
    fn family_maps_every_variant_into_the_contract_enum() {
        assert_eq!("mybatis", family_of(Family::MyBatis));
        assert_eq!("ibatis", family_of(Family::Ibatis));
        assert_eq!("p6spy", family_of(Family::P6Spy));
        assert_eq!("hibernate", family_of(Family::Hibernate));
        assert_eq!("jdbc_template", family_of(Family::JdbcTemplate));
        // 契约值域没有 `shardingsphere`，收敛值是 `sharding`
        assert_eq!("sharding", family_of(Family::ShardingSphere));
        assert_eq!("unknown", family_of(Family::Unknown));

        let contract: BTreeSet<&str> = CONTRACT_FAMILIES.into_iter().collect();
        for family in [
            Family::MyBatis,
            Family::Ibatis,
            Family::P6Spy,
            Family::Hibernate,
            Family::JdbcTemplate,
            Family::ShardingSphere,
            Family::Unknown,
        ] {
            assert!(
                contract.contains(family_of(family)),
                "映射结果不在契约枚举内: {family:?} → {}",
                family_of(family)
            );
        }
    }

    #[test]
    fn class_and_confidence_map_every_variant_into_the_contract_enum() {
        let classes: BTreeSet<&str> = CONTRACT_CLASSES.into_iter().collect();
        for class in [
            EntryClass::Select,
            EntryClass::Insert,
            EntryClass::Update,
            EntryClass::Delete,
            EntryClass::Ddl,
            EntryClass::Other,
            EntryClass::Error,
        ] {
            assert!(classes.contains(class_of(class)), "{class:?}");
        }
        assert_eq!("select", class_of(EntryClass::Select));
        assert_eq!("insert", class_of(EntryClass::Insert));
        assert_eq!("update", class_of(EntryClass::Update));
        assert_eq!("delete", class_of(EntryClass::Delete));
        assert_eq!("ddl", class_of(EntryClass::Ddl));
        assert_eq!("other", class_of(EntryClass::Other));
        assert_eq!("error", class_of(EntryClass::Error));

        let confidences: BTreeSet<&str> = CONTRACT_CONFIDENCES.into_iter().collect();
        for confidence in [
            Confidence::Exact,
            Confidence::Partial,
            Confidence::Unresolved,
        ] {
            assert!(
                confidences.contains(confidence_of(confidence)),
                "{confidence:?}"
            );
        }
        assert_eq!("exact", confidence_of(Confidence::Exact));
        assert_eq!("partial", confidence_of(Confidence::Partial));
        assert_eq!("unresolved", confidence_of(Confidence::Unresolved));
    }

    // ------------------------------------------------------------------
    // Field projection
    // ------------------------------------------------------------------

    #[test]
    fn projects_camel_case_keys_with_port_values() {
        let value = value_of(&entry());
        let obj = value.as_object().expect("object");

        assert_eq!("mybatis", obj["family"]);
        assert_eq!(3, obj["lineNo"]);
        assert_eq!(1_700_000_000_000i64, obj["timestampMs"]);
        assert_eq!(12.5, obj["durationMs"]);
        assert_eq!("SELECT * FROM t WHERE a = 1 AND b = 'x'", obj["sql"]);
        assert_eq!("SELECT * FROM t WHERE a = ? AND b = ?", obj["rawSql"]);
        assert_eq!("select", obj["class"]);
        assert_eq!("exact", obj["confidence"]);
        assert_eq!(3, obj["affectedRows"]);
        assert_eq!(2, obj["resultRows"]);
        assert_eq!(json!(["log.entry.params_unused"]), obj["messageKeys"]);

        // 可选但本侧无来源的字段一律省略（缺键 = schema 的缺省语义）
        for omitted in [
            "durationKind",
            "errorText",
            "dedupeKey",
            "nPlusOneKey",
            "sourceFile",
            "sourceLine",
            "sourceCandidates",
            "stackDigest",
            "threadName",
            "sourceFrameFallback",
            "sourceFrameJarOnly",
            "mapperStatement",
            "requestTag",
            "databaseName",
            "dialectName",
            "actualSql",
            "captureProvenance",
            "networkEndpoint",
        ] {
            assert!(!obj.contains_key(omitted), "不许编造字段: {omitted}");
        }
        // `raw_line` 是面板原文，不进契约
        assert!(!obj.contains_key("raw_line"));
    }

    #[test]
    fn absent_scalars_are_json_null_and_arrays_stay_arrays() {
        let mut entry = entry();
        entry.timestamp_ms = None;
        entry.duration_ms = None;
        entry.affected_rows = None;
        entry.result_rows = None;
        entry.params.clear();
        entry.message_keys.clear();

        let text = log_entry_to_contract(&entry);
        assert!(text.contains("\"params\":[]"), "{text}");
        assert!(text.contains("\"messageKeys\":[]"), "{text}");
        assert!(!text.contains("\"params\":null"), "{text}");
        assert!(!text.contains("\"messageKeys\":null"), "{text}");

        let value: Value = serde_json::from_str(&text).expect("JSON");
        let obj = value.as_object().expect("object");
        assert!(obj["timestampMs"].is_null());
        assert!(obj["durationMs"].is_null());
        assert!(obj["affectedRows"].is_null());
        assert!(obj["resultRows"].is_null());
    }

    #[test]
    fn params_carry_value_with_null_type_and_both_keys() {
        let entry = entry();
        let value = value_of(&entry);
        let params = value["params"].as_array().expect("params array");
        assert_eq!(2, params.len());
        assert_eq!("1", params[0]["value"]);
        assert!(params[0].as_object().expect("obj").contains_key("type"));
        assert!(params[0]["type"].is_null(), "本仓无类型标注 → null（不猜）");
        assert_eq!("x", params[1]["value"]);
        assert!(params[1]["type"].is_null());
        assert_eq!(
            2,
            params[1].as_object().expect("obj").len(),
            "只有 value/type 两键"
        );
    }

    #[test]
    fn params_carry_the_declared_type_when_the_row_stated_one() {
        let analysis = super::super::parse(
            "==>  Preparing: SELECT * FROM t WHERE a = ? AND b = ?\n==> Parameters: 1(Long), x(String)",
            &super::super::ParseOptions::default(),
        );
        let value = value_of(&analysis.entries[0]);
        let params = value["params"].as_array().expect("params array");
        assert_eq!("1", params[0]["value"]);
        assert_eq!(
            "Long", params[0]["type"],
            "E-20: 原版 LogSqlParam(value, type) 的类型原样带出，不猜"
        );
        assert_eq!("'x'", params[1]["value"]);
        assert_eq!("String", params[1]["type"]);
    }

    #[test]
    fn actual_sql_is_projected_only_when_the_row_folded_one() {
        let mut entry = entry();
        assert!(
            value_of(&entry).get("actualSql").is_none(),
            "无 Actual 段时不出键（schema 缺省 = null）"
        );
        entry.actual_sql = Some("ds_0 ::: SELECT * FROM t_0 WHERE a = 1 ::: []".to_string());
        let value = value_of(&entry);
        assert_eq!(
            "ds_0 ::: SELECT * FROM t_0 WHERE a = 1 ::: []",
            value["actualSql"]
        );
    }

    #[test]
    fn source_provenance_adds_thread_mapper_and_request_tag() {
        let entry = entry();
        let lines = [
            "2026-11-25 21:00:01.001 DEBUG 4242 --- [nio-8080-exec-1] c.e.m.mapper.UserMapper.selectById : ==>  Preparing: SELECT * FROM t WHERE a = ?",
            "2026-11-25 21:00:01.002 DEBUG 4242 --- [nio-8080-exec-1] c.e.m.mapper.UserMapper.selectById : ==> Parameters: 1(Integer)",
            "2026-11-25 21:00:01.003 DEBUG 4242 --- [nio-8080-exec-1] c.e.m.mapper.UserMapper.selectById : <==      Total: 2",
        ];
        let parsed = parse_with_sources(&lines.join("\n"), &ParseOptions::default());
        assert_eq!(1, parsed.analysis.entries.len());
        let parsed_entry = &parsed.analysis.entries[0];
        let source = parsed.sources.get(parsed_entry.line_no);
        assert!(
            source.is_some(),
            "line source must be read off the MyBatis prefix"
        );

        let value = log_entry_to_value(parsed_entry, source);
        let obj = value.as_object().expect("object");
        assert_eq!("nio-8080-exec-1", obj["threadName"]);
        assert_eq!(
            "c.e.m.mapper.UserMapper#selectById", obj["mapperStatement"],
            "SourceRef::key() 的 class#method 形态"
        );
        assert!(!obj.contains_key("requestTag"), "前缀里没有 MDC：不许编造");
        // 单参 LogEntry 入口不带行来源，三键都省略
        let plain = value_of(&entry);
        assert!(!plain.as_object().expect("obj").contains_key("threadName"));
    }

    #[test]
    fn escaping_round_trips_through_a_real_json_parser() {
        let mut entry = entry();
        entry.sql = "SELECT 'a\"b'\n\t\\".to_string();
        entry.raw_sql = "SELECT 'a?b'".to_string();
        let text = log_entry_to_contract(&entry);
        let value: Value = serde_json::from_str(&text).expect("escaping must be valid JSON");
        let obj = value.as_object().expect("object");
        assert_eq!("SELECT 'a\"b'\n\t\\", obj["sql"]);
        assert_eq!("SELECT 'a?b'", obj["rawSql"]);
        assert!(!obj.contains_key("errorText"));
    }

    #[test]
    fn duration_that_is_not_a_usable_number_becomes_null() {
        let mut entry = entry();
        entry.duration_ms = Some(f64::NAN);
        assert!(value_of(&entry)["durationMs"].is_null());
        entry.duration_ms = Some(-1.0);
        assert!(
            value_of(&entry)["durationMs"].is_null(),
            "schema minimum: 0"
        );
        entry.duration_ms = Some(0.0);
        assert_eq!(
            0.0,
            value_of(&entry)["durationMs"],
            "0 是测到的零，不是缺失"
        );
    }

    // ------------------------------------------------------------------
    // Key set / schema reconciliation
    // ------------------------------------------------------------------

    #[test]
    fn emitted_keys_are_contract_keys_and_required_ones_are_all_there() {
        let allowed: BTreeSet<&str> = SCHEMA_KEYS.into_iter().collect();
        let mut entry = entry();
        let line = LineSource {
            thread: Some("nio-8080-exec-1".to_string()),
            request_id: Some("trace-1".to_string()),
            source: Some(crate::core::log::SourceRef {
                class_name: "c.e.m.mapper.UserMapper".to_string(),
                class_simple: "UserMapper".to_string(),
                method: "selectById".to_string(),
            }),
        };

        for value in [
            log_entry_to_value(&entry, None),
            log_entry_to_value(&entry, Some(&line)),
        ] {
            let obj = value.as_object().expect("object");
            for key in obj.keys() {
                assert!(allowed.contains(key.as_str()), "契约之外多出键: {key}");
                assert!(!key.contains('_'), "契约键名必须 camelCase: {key}");
            }
            for required in REQUIRED_KEYS {
                assert!(obj.contains_key(required), "缺 required 键: {required}");
            }
        }

        // 本仓字段名（snake_case）不许泄漏
        entry.raw_line = Some("raw".to_string());
        let obj = value_of(&entry);
        let keys: BTreeSet<&str> = obj
            .as_object()
            .expect("object")
            .keys()
            .map(String::as_str)
            .collect();
        for leaked in [
            "line_no",
            "raw_sql",
            "timestamp_ms",
            "message_keys",
            "affected_rows",
            "result_rows",
            "raw_line",
        ] {
            assert!(!keys.contains(leaked), "snake_case 源字段泄漏: {leaked}");
        }
    }

    /// Reconciles against the vendored schema when this branch has it. The
    /// contracts/ vendor lands on the controller's branch (P9), so on a lane
    /// branch the file may be absent — then only the hard-coded sets above run.
    #[test]
    fn reconciles_with_vendored_schema_when_present() {
        let path = Path::new("contracts/log-entry.schema.json");
        let Ok(text) = std::fs::read_to_string(path) else {
            return;
        };
        let schema: Value = serde_json::from_str(&text).expect("schema JSON");
        let properties: BTreeSet<&str> = schema["properties"]
            .as_object()
            .expect("properties")
            .keys()
            .map(String::as_str)
            .collect();
        assert_eq!(
            properties,
            SCHEMA_KEYS.into_iter().collect::<BTreeSet<&str>>(),
            "测试里的 SCHEMA_KEYS 与 vendored schema 不一致"
        );
        let required: BTreeSet<&str> = schema["required"]
            .as_array()
            .expect("required")
            .iter()
            .map(|value| value.as_str().expect("string"))
            .collect();
        assert_eq!(
            required,
            REQUIRED_KEYS.into_iter().collect::<BTreeSet<&str>>()
        );
        let emitted = value_of(&entry());
        let emitted_keys: BTreeSet<&str> = emitted
            .as_object()
            .expect("object")
            .keys()
            .map(String::as_str)
            .collect();
        assert!(emitted_keys.is_subset(&properties));
        assert!(required.is_subset(&emitted_keys));
    }

    // ------------------------------------------------------------------
    // Invariants (I1/I2/I3) on real parser output
    // ------------------------------------------------------------------

    #[test]
    fn invariants_hold_on_real_parsed_entries() {
        // error row + mybatis exact + hibernate with binding params + p6spy
        let text = [
            "java.sql.SQLSyntaxErrorException: Table 'shop.nope' doesn't exist",
            "2026-11-25 21:00:01.001 DEBUG 4242 --- [nio-8080-exec-1] c.e.m.mapper.UserMapper.selectById : ==>  Preparing: SELECT * FROM t WHERE a = ?",
            "2026-11-25 21:00:01.002 DEBUG 4242 --- [nio-8080-exec-1] c.e.m.mapper.UserMapper.selectById : ==> Parameters: 1(Integer)",
            "2026-11-25 21:00:01.003 DEBUG 4242 --- [nio-8080-exec-1] c.e.m.mapper.UserMapper.selectById : <==      Total: 2",
            "Hibernate: select u.id from User u where u.name = ?",
            "binding parameter [1] as [VARCHAR] - [bob]",
        ]
        .join("\n");
        let analysis = parse(&text, &ParseOptions::default());
        assert!(analysis.entries.len() >= 2, "{:?}", analysis.entries);

        let mut saw_unresolved = false;
        let mut saw_sql = false;
        for entry in &analysis.entries {
            let value = log_entry_to_value(entry, None);
            let obj = value.as_object().expect("object");
            let confidence = obj["confidence"].as_str().expect("confidence");
            let sql = obj["sql"].as_str().expect("sql");
            let class = obj["class"].as_str().expect("class");
            match confidence {
                "unresolved" => {
                    saw_unresolved = true;
                    assert_eq!("", sql, "I1: unresolved 不得带 SQL");
                    assert!(
                        matches!(class, "error" | "other"),
                        "I3: unresolved class 只能是 error/other，得到 {class}"
                    );
                }
                "exact" | "partial" => {
                    saw_sql = true;
                    assert!(!sql.is_empty(), "I2: {confidence} 必须带非空 SQL");
                }
                other => panic!("契约枚举外的 confidence: {other}"),
            }
        }
        assert!(saw_unresolved, "样本必须覆盖 unresolved 行（错误行）");
        assert!(saw_sql, "样本必须覆盖带 SQL 的行");
    }

    #[test]
    fn error_row_is_unresolved_error_class_with_empty_sql() {
        let analysis = parse(
            "java.sql.SQLSyntaxErrorException: Table 'shop.nope' doesn't exist",
            &ParseOptions::default(),
        );
        let entry = analysis.entries.first().expect("error entry");
        let obj = value_of(entry);
        assert_eq!("unresolved", obj["confidence"]);
        assert_eq!("", obj["sql"]);
        assert_eq!("error", obj["class"]);
        assert_eq!(
            "unknown", obj["family"],
            "错误行 family = Unknown → unknown"
        );
        assert_eq!(json!(["log.entry.sql_missing"]), obj["messageKeys"]);
    }

    // ------------------------------------------------------------------
    // log-event
    // ------------------------------------------------------------------

    #[test]
    fn log_event_projects_wire_fields_and_drops_index() {
        let params = vec![
            json!([0, "abc", "String"]),
            json!([1, 42, "Long"]),
            json!([2, null, null]),
            json!("bare"),
        ];
        let event = LogEvent {
            timestamp_ms: 1_700_000_000_123,
            sql: "SELECT * FROM t WHERE a = ?",
            params: &params,
            duration_ms: Some(0.4),
            source: "UserMapper.java:88",
            error: None,
            url: Some("jdbc:mysql://localhost:3306/shop"),
        };
        let text = log_event_to_contract(&event).expect("sql present → contract event");
        let value: Value = serde_json::from_str(&text).expect("JSON");
        let obj = value.as_object().expect("object");
        assert_eq!("SELECT * FROM t WHERE a = ?", obj["sql"]);
        assert_eq!(1_700_000_000_123i64, obj["timestampMs"]);
        assert_eq!(0.4, obj["durationMs"]);
        assert!(obj["errorText"].is_null());
        assert_eq!("jdbc:mysql://localhost:3306/shop", obj["url"]);
        assert_eq!("UserMapper.java", obj["sourceFile"]);
        assert_eq!(88, obj["sourceLine"]);

        let params_out = obj["params"].as_array().expect("params");
        assert_eq!(4, params_out.len());
        assert_eq!(json!({"value": "abc", "type": "String"}), params_out[0]);
        assert_eq!(json!({"value": "42", "type": "Long"}), params_out[1]);
        assert_eq!(json!({"value": null, "type": null}), params_out[2]);
        assert_eq!(json!({"value": "bare", "type": null}), params_out[3]);
        // 事件里不得出现派生/展示字段（那些属 LogEntry / 宿主壳）
        for forbidden in [
            "lineNo",
            "dedupeKey",
            "nPlusOneKey",
            "class",
            "confidence",
            "id",
        ] {
            assert!(!obj.contains_key(forbidden), "log-event 不得带 {forbidden}");
        }
    }

    #[test]
    fn log_event_without_sql_is_dropped() {
        let event = LogEvent {
            sql: "   ",
            params: &[],
            timestamp_ms: 0,
            duration_ms: None,
            error: None,
            url: None,
            source: "",
        };
        assert!(
            log_event_to_contract(&event).is_none(),
            "E1: 空白 SQL 不是日志事件"
        );
        assert!(log_event_to_contract(&LogEvent { sql: "", ..event }).is_none());
        assert!(
            log_event_to_contract(&LogEvent {
                sql: "SELECT 1",
                ..event
            })
            .is_some()
        );
    }

    #[test]
    fn log_event_keeps_unknowns_unknown() {
        let event = LogEvent {
            sql: "UPDATE t SET a = 1",
            params: &[],
            timestamp_ms: 0,
            duration_ms: None,
            error: Some("java.sql.SQLException: boom"),
            url: None,
            source: "Bare.java",
        };
        let value = log_event_to_value(&event).expect("event");
        let obj = value.as_object().expect("object");
        assert_eq!("Bare.java", obj["sourceFile"]);
        assert!(
            !obj.contains_key("sourceLine"),
            "行号缺失 → 省略（0 = 未知），不猜"
        );
        assert!(obj["durationMs"].is_null(), "没测到 → null，不是 0");
        assert!(obj["url"].is_null());
        assert_eq!("java.sql.SQLException: boom", obj["errorText"]);
        // 通道决定的字段本结构不带 → 省略，走 schema 缺省
        for omitted in ["family", "durationKind", "updateCount", "aggregatedCount"] {
            assert!(!obj.contains_key(omitted), "{omitted} 由通道决定，不许现编");
        }
        let blank_source = LogEvent {
            source: "  ",
            ..event
        };
        let obj = log_event_to_value(&blank_source).expect("event");
        assert!(!obj.as_object().expect("object").contains_key("sourceFile"));
    }
}
