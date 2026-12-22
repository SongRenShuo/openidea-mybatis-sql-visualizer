//! The MCP audit trail (D-12): one record per `tools/call`.
//!
//! The reference (`mcp/McpAuditLog.kt`) keeps the last N calls so a user can
//! see what an agent asked the plugin for. This port writes the same trail into
//! the plugin's **own key-value storage** — never the filesystem — under the
//! `mcp.audit.` prefix, as a ring of [`MAX_RECORDS`] entries: the sequence is
//! zero-padded so lexical key order is chronological order, and the oldest key
//! is deleted once the ring is full.
//!
//! ## What a record holds
//!
//! `at_ms`, the tool name, a **summarised** argument string and the result
//! size. The argument summary is truncated to [`MAX_ARGUMENT_BYTES`] and has
//! its sensitive fields (`password`, `token`, `secret`, …) replaced with `***`
//! whatever the `mcp.mask` switch says: the audit trail exists to be read later
//! by someone else, so a credential must not reach it even in "masking off"
//! mode.
//!
//! ## Failure policy
//!
//! Auditing never fails a call: a storage write error is swallowed, because
//! losing a log line is better than refusing an otherwise valid tool call, and
//! so is a missing host (see [`crate::mcp::with_host`]) — a call that got an
//! answer keeps working. Nothing here holds a reference to a secret after it
//! returns.

use openidea_plugin::host;
use serde::{Deserialize, Serialize};
use serde_json::Value;

/// Storage key prefix of every record (`mcp.audit.00000017`).
pub const KEY_PREFIX: &str = "mcp.audit.";
/// Where the last sequence number lives.
const SEQ_KEY: &str = "mcp.audit.seq";
/// How many records survive. The reference keeps a rolling window too.
pub const MAX_RECORDS: usize = 200;
/// The argument summary's budget, in bytes.
pub const MAX_ARGUMENT_BYTES: usize = 512;
/// Field names whose **value** never reaches the trail.
const SENSITIVE_NAMES: &[&str] = &[
    "password",
    "passwd",
    "pwd",
    "secret",
    "token",
    "apikey",
    "api_key",
    "authorization",
    "credential",
];

/// One audited call.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AuditRecord {
    /// Wall clock, epoch milliseconds (`0` when the host has no clock).
    pub at_ms: u64,
    pub tool: String,
    /// [`summarize_arguments`] output.
    pub arguments: String,
    /// Bytes of the response body the agent received.
    pub result_bytes: usize,
    /// The response said `confidence: unresolved`.
    pub unresolved: bool,
    /// The body went through the masker.
    pub masked: bool,
}

/// Append one record for a call. Best effort: errors are dropped.
///
/// A call is audited whether it succeeded or was refused (the refusal is what a
/// user wants to find later), so this runs on every path — including the one
/// where the host is missing and [`crate::mcp::with_host`] is the only thing
/// between the call and a panic.
pub fn record(tool: &str, arguments: &str, body: &str, masked: bool) {
    let record = AuditRecord {
        at_ms: now_ms(),
        tool: tool.to_string(),
        arguments: summarize_arguments(arguments),
        result_bytes: body.len(),
        unresolved: is_unresolved(body),
        masked,
    };
    let Ok(encoded) = serde_json::to_string(&record) else {
        return;
    };
    let _ = crate::mcp::with_host(|| append(&encoded));
}

/// Appends one encoded record to the ring; no host, no record.
fn append(encoded: &str) {
    let seq = host::storage::get(SEQ_KEY)
        .ok()
        .flatten()
        .and_then(|value| value.parse::<u64>().ok())
        .unwrap_or(0)
        + 1;
    if host::storage::set(&record_key(seq), encoded).is_err() {
        return;
    }
    let _ = host::storage::set(SEQ_KEY, &seq.to_string());
    prune();
}

/// [`record`] plus dropping everything: used by tests and by a future
/// "clear audit" action.
#[cfg(test)]
pub fn clear() {
    for key in host::storage::keys(KEY_PREFIX).unwrap_or_default() {
        let _ = host::storage::delete(&key);
    }
    let _ = host::storage::delete(SEQ_KEY);
}

/// The records this build holds, newest first.
///
/// Read by the `mcp-audit` command (D-12): the trail used to exist with only
/// its tests as a caller, so nobody could see what the agent had asked for.
pub fn recent(limit: usize) -> Vec<AuditRecord> {
    record_keys()
        .into_iter()
        .rev()
        .take(limit)
        .filter_map(|key| host::storage::get(&key).ok().flatten())
        .filter_map(|value| serde_json::from_str(&value).ok())
        .collect()
}

/// `mcp.audit.<8-digit sequence>`.
fn record_key(seq: u64) -> String {
    format!("{KEY_PREFIX}{seq:08}")
}

/// The record keys, oldest first. [`SEQ_KEY`] shares the prefix but is the
/// counter, not a record, so it is filtered out here once instead of in every
/// caller.
fn record_keys() -> Vec<String> {
    let mut keys: Vec<String> = host::storage::keys(KEY_PREFIX)
        .unwrap_or_default()
        .into_iter()
        .filter(|key| key != SEQ_KEY)
        .collect();
    keys.sort();
    keys
}

/// Delete the oldest records until the ring is back to [`MAX_RECORDS`].
fn prune() {
    let mut keys = record_keys();
    while keys.len() > MAX_RECORDS {
        let oldest = keys.remove(0);
        let _ = host::storage::delete(&oldest);
    }
}

/// The argument summary: sensitive field values masked, then truncated.
///
/// A JSON object keeps its other keys (they are what makes the trail useful);
/// text that is not JSON is truncated as-is.
pub fn summarize_arguments(arguments: &str) -> String {
    let redacted = match serde_json::from_str::<Value>(arguments) {
        Ok(mut value) => {
            redact(&mut value);
            value.to_string()
        }
        Err(_) => arguments.to_string(),
    };
    truncate_bytes(&redacted, MAX_ARGUMENT_BYTES)
}

/// Replace every sensitive field's value with `***`, at any depth.
fn redact(value: &mut Value) {
    match value {
        Value::Object(map) => {
            for (key, item) in map.iter_mut() {
                let name = key.to_ascii_lowercase();
                if SENSITIVE_NAMES.contains(&name.as_str()) {
                    *item = Value::String("***".to_string());
                } else {
                    redact(item);
                }
            }
        }
        Value::Array(items) => items.iter_mut().for_each(redact),
        Value::Null | Value::Bool(_) | Value::Number(_) | Value::String(_) => {}
    }
}

/// True when the response body is an `unresolved` envelope.
pub fn is_unresolved(body: &str) -> bool {
    serde_json::from_str::<Value>(body)
        .ok()
        .and_then(|value| {
            value
                .get("confidence")
                .and_then(Value::as_str)
                .map(str::to_string)
        })
        .is_some_and(|confidence| confidence == "unresolved")
}

/// Truncate to at most `max` bytes on a character boundary.
fn truncate_bytes(text: &str, max: usize) -> String {
    if text.len() <= max {
        return text.to_string();
    }
    let mut end = max;
    while end > 0 && !text.is_char_boundary(end) {
        end -= 1;
    }
    text[..end].to_string()
}

fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|duration| duration.as_millis() as u64)
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use openidea_plugin::mock::MockHost;

    #[test]
    fn sensitive_fields_are_masked_and_the_rest_is_kept() {
        let summary = summarize_arguments(
            r#"{"sql":"SELECT 1","connection":{"host":"db","password":"hunter2","user":"sa"}}"#,
        );
        assert!(!summary.contains("hunter2"), "{summary}");
        assert!(summary.contains("\"password\":\"***\""), "{summary}");
        assert!(summary.contains("\"host\":\"db\""), "{summary}");
        assert!(summary.contains("SELECT 1"), "{summary}");
    }

    #[test]
    fn the_summary_is_truncated_to_512_bytes_on_a_char_boundary() {
        let long = format!(r#"{{"sql":"{}"}}"#, "SELECT 1;".repeat(200));
        let summary = summarize_arguments(&long);
        assert!(summary.len() <= MAX_ARGUMENT_BYTES, "{}", summary.len());
        assert!(summary.is_char_boundary(summary.len()));
        // Multi-byte text must be cut on a boundary, not mid-character.
        let chinese = format!(r#"{{"sql":"{}"}}"#, "中文".repeat(400));
        let summary = summarize_arguments(&chinese);
        assert!(summary.len() <= MAX_ARGUMENT_BYTES);
        assert!(std::str::from_utf8(summary.as_bytes()).is_ok());
    }

    #[test]
    fn non_json_arguments_are_summarised_as_text() {
        assert_eq!(summarize_arguments("not json"), "not json");
    }

    #[test]
    fn unresolved_is_read_from_the_confidence_field() {
        assert!(is_unresolved(r#"{"ok":true,"confidence":"unresolved"}"#));
        assert!(!is_unresolved(r#"{"ok":true,"confidence":"exact"}"#));
        assert!(!is_unresolved("not json"));
    }

    #[test]
    fn a_call_appends_one_record_and_the_ring_keeps_the_newest() {
        let _host = MockHost::install();
        clear();
        record("sqlv_check_sql", r#"{"sql":"SELECT 1"}"#, "{}", false);
        record(
            "sqlv_explain",
            r#"{"connection":{"password":"hunter2"}}"#,
            r#"{"ok":true,"confidence":"unresolved"}"#,
            false,
        );
        assert_eq!(record_keys().len(), 2, "one record per call");

        let records = recent(10);
        assert_eq!(records.len(), 2);
        assert_eq!(records[0].tool, "sqlv_explain", "newest first");
        assert!(records[0].unresolved);
        assert!(!records[0].arguments.contains("hunter2"), "no credential");
        assert!(!records[0].masked);
        assert_eq!(records[1].tool, "sqlv_check_sql");
        assert_eq!(records[1].result_bytes, 2);
    }

    #[test]
    fn the_ring_drops_the_oldest_record_past_the_cap() {
        let _host = MockHost::install();
        clear();
        for index in 0..(MAX_RECORDS + 3) {
            record(
                "sqlv_check_sql",
                &format!(r#"{{"n":{index}}}"#),
                "{}",
                false,
            );
        }
        assert_eq!(record_keys().len(), MAX_RECORDS, "the ring is bounded");
        let newest = recent(1);
        assert_eq!(newest.len(), 1);
        assert!(
            newest[0].arguments.contains(&(MAX_RECORDS + 2).to_string()),
            "the newest call survives: {}",
            newest[0].arguments
        );
    }
}
