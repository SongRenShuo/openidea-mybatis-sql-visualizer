//! Shared contract for the MCP tools (T6-1~T6-3).
//!
//! One place for the tool declarations, the success/error envelopes and the
//! argument validation every handler goes through. Handlers themselves are
//! plain functions over `&str` → `String`; nothing here touches `host::`, so
//! the whole surface is unit-testable without an IDE.
//!
//! Envelopes (`contracts/mcp/tools.json` → `envelope`, U7):
//! - success: `{"ok":true,"confidence":"exact|partial|unresolved","data":…}`
//!   (plus a few optional top-level fields such as `messageKeys`/`notes`);
//! - failure: `{"ok":false,"error":{"code","messageKey","detail"},
//!   "confidence":"unresolved"}` — **output fields are camelCase**; the
//!   snake_case `message_key` is written alongside `messageKey` for one
//!   version (see [`failure`]) and removed in the next.
//!
//! `partial` is never reported as `exact`, and any `unresolved` result carries
//! no SQL (each handler also enforces that where the core already guarantees
//! it). A failure never carries `data`.
//!
//! Casing scope: the contract pins the *envelope*. Keys inside `data` are the
//! tools' own payloads (pinned by the twelve schemas) and are not renamed here.

use serde::de::DeserializeOwned;
use serde_json::{Map, Value, json};

use crate::core::r#gen::{ColumnSpec, GenError, TableSpec};

/// Upper bound for the raw argument text, mirroring the host limit.
pub(crate) const MAX_ARGUMENT_BYTES: usize = 1 << 20;

pub(crate) const CODE_INVALID_ARGUMENTS: &str = "invalid_arguments";
pub(crate) const CODE_UNKNOWN_TOOL: &str = "unknown_tool";
pub(crate) const CODE_GENERATION_FAILED: &str = "generation_failed";

pub(crate) const KEY_INVALID_ARGUMENTS: &str = "mcp.error.invalid_arguments";
pub(crate) const KEY_UNKNOWN_TOOL: &str = "mcp.error.unknown_tool";

// ---- the registered code table (contracts/mcp/tools.json) -----------------

/// The eight registered codes, in the contract's order.
///
/// `contracts/mcp/tools.json` → `errorCodes.values` is the sole definition;
/// this array mirrors it and `cargo test` fails when the two drift apart (see
/// `envelope_tests::the_code_table_is_the_contracts_eight_codes`). A ninth code
/// needs the contract to name it first — see [`normalize_code`] for what
/// happens to anything else.
pub(crate) const ERROR_CODES: [&str; 8] = [
    CODE_INVALID_ARGUMENTS, // invalid_arguments
    CODE_UNKNOWN_TOOL,      // unknown_tool
    CODE_GENERATION_FAILED, // generation_failed
    CODE_DISABLED,          // mcp_disabled
    CODE_TOOL_DISABLED,     // tool_disabled
    CODE_NO_PROJECT,        // no_project
    CODE_FILE_UNREADABLE,   // file_unreadable
    CODE_PATH_REJECTED,     // path_rejected
];

/// The reference plugin's uppercase codes (its `mcp/McpToolErrors.kt`) mapped
/// onto the registered ones.
///
/// The contract registers them as this side's `aliases` — they are what a
/// caller migrating off the reference build still sends, and they must land on
/// a registered code rather than invent a ninth. The mapping is the closest
/// registered code, not a new concept:
///
/// - read-only / shape refusals are argument refusals (`MCP_READ_ONLY`,
///   `SQL_BLOCKED`, `INVALID_ARGUMENT`);
/// - "the projection refused to build the answer" is `generation_failed`
///   (`DATASOURCE_*`, `SCHEMA_NOT_AVAILABLE`, `DIALECT_UNSUPPORTED`);
/// - "the source file would not yield the statement" is `file_unreadable`
///   (`SOURCE_NOT_FOUND`);
/// - the gate and project codes map one-to-one (`TOOL_DISABLED`,
///   `PROJECT_NOT_READY`).
const ALIASES: [(&str, &str); 10] = [
    ("MCP_READ_ONLY", CODE_INVALID_ARGUMENTS),
    ("SQL_BLOCKED", CODE_INVALID_ARGUMENTS),
    ("INVALID_ARGUMENT", CODE_INVALID_ARGUMENTS),
    ("DATASOURCE_NOT_FOUND", CODE_GENERATION_FAILED),
    ("DATASOURCE_UNREACHABLE", CODE_GENERATION_FAILED),
    ("SCHEMA_NOT_AVAILABLE", CODE_GENERATION_FAILED),
    ("DIALECT_UNSUPPORTED", CODE_GENERATION_FAILED),
    ("SOURCE_NOT_FOUND", CODE_FILE_UNREADABLE),
    ("TOOL_DISABLED", CODE_TOOL_DISABLED),
    ("PROJECT_NOT_READY", CODE_NO_PROJECT),
];

/// The registered code `code` stands for.
///
/// A registered code maps to itself, a reference-build alias to its registered
/// counterpart, and anything else to `invalid_arguments` — the contract's
/// "未知 / 未登记的 code 落 invalid_arguments 或 unknown_tool 兜底，不许自由发挥
/// 字符串". Callers that know the fallback is a tool name use
/// [`normalize_code_or`].
pub(crate) fn normalize_code(code: &str) -> &'static str {
    normalize_code_or(code, CODE_INVALID_ARGUMENTS)
}

/// [`normalize_code`] with an explicit fallback (which must itself be
/// registered; an unregistered fallback becomes `invalid_arguments`).
pub(crate) fn normalize_code_or(code: &str, fallback: &str) -> &'static str {
    let registered = |candidate: &str| {
        ERROR_CODES
            .iter()
            .find(|known| **known == candidate)
            .copied()
    };
    if let Some(known) = registered(code) {
        return known;
    }
    if let Some((_, mapped)) = ALIASES.iter().find(|(alias, _)| *alias == code) {
        return registered(mapped).unwrap_or(CODE_INVALID_ARGUMENTS);
    }
    registered(fallback).unwrap_or(CODE_INVALID_ARGUMENTS)
}

/// Is `code` one of the eight registered codes? (The tests ask; production
/// code only ever needs [`normalize_code`], which already lands on one.)
#[cfg(test)]
pub(crate) fn is_contract_code(code: &str) -> bool {
    ERROR_CODES.contains(&code)
}

// ---- gate and project access (裁决 3 / D-13) ------------------------------

/// `mcp.enabled` is off: the whole surface is refused.
pub(crate) const CODE_DISABLED: &str = "mcp_disabled";
pub(crate) const KEY_DISABLED: &str = "mcp.error.disabled";

/// The tool is named in `mcp.disabledTools`.
pub(crate) const CODE_TOOL_DISABLED: &str = "tool_disabled";
pub(crate) const KEY_TOOL_DISABLED: &str = "mcp.error.tool_disabled";

/// The call needs the invoking window's project and there is none.
pub(crate) const CODE_NO_PROJECT: &str = "no_project";
pub(crate) const KEY_NO_PROJECT: &str = "mcp.error.no_project";

/// A `file_path` argument could not be read through the project.
pub(crate) const CODE_FILE_UNREADABLE: &str = "file_unreadable";
pub(crate) const KEY_FILE_UNREADABLE: &str = "mcp.error.file_unreadable";

/// A `file_path` argument left the project (`..` or an outside absolute path).
pub(crate) const CODE_PATH_REJECTED: &str = "path_rejected";
pub(crate) const KEY_PATH_REJECTED: &str = "mcp.error.path_rejected";

/// The project read refused a capability (`project.read`).
pub(crate) const KEY_DENIED: &str = "mcp.error.denied";

/// One declared tool. `schema_path` is package-relative and is what
/// `plugin.toml` lists as `inputSchema`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ToolSpec {
    pub name: &'static str,
    pub description: &'static str,
    pub schema_path: &'static str,
    pub read_only: bool,
    pub destructive: bool,
}

/// Success envelope.
pub(crate) fn success(confidence: &str, data: Value) -> String {
    success_with(confidence, data, &[])
}

/// Success envelope with extra top-level fields (load issues, message keys).
pub(crate) fn success_with(confidence: &str, data: Value, extra: &[(&str, Value)]) -> String {
    let mut envelope = Map::new();
    envelope.insert("ok".into(), Value::Bool(true));
    envelope.insert("confidence".into(), Value::String(confidence.to_owned()));
    envelope.insert("data".into(), data);
    for (key, value) in extra {
        envelope.insert((*key).to_owned(), value.clone());
    }
    Value::Object(envelope).to_string()
}

/// Failure envelope (the shared error contract, `contracts/mcp/tools.json`).
///
/// `code` goes through [`normalize_code`], so an unregistered code can never
/// reach an agent. The envelope body is camelCase (`messageKey`); the
/// snake_case `message_key` is written with the same value for one version —
/// existing callers, audit reads and tests still use it — and is deleted in
/// the next version. `ok:false` never carries `data` and always says
/// `confidence:"unresolved"`.
pub(crate) fn failure(code: &str, message_key: &str, detail: Value) -> String {
    json!({
        "ok": false,
        "error": {
            "code": normalize_code(code),
            "messageKey": message_key,
            // Compat one version: same value, removed next version.
            "message_key": message_key,
            "detail": detail,
        },
        "confidence": "unresolved",
    })
    .to_string()
}

/// Argument error with a human-readable reason.
pub(crate) fn invalid(reason: impl Into<String>) -> String {
    failure(
        CODE_INVALID_ARGUMENTS,
        KEY_INVALID_ARGUMENTS,
        json!({ "reason": reason.into() }),
    )
}

// ---- list caps (D-15) ------------------------------------------------------

/// How many findings / issues a list-returning tool puts in its answer by
/// default.
///
/// The original caps its perf advice at `MAX_FINDINGS = 30`
/// (`mcp/SqlVisualizerPerfAdviceTool.kt:31`). Without a cap a single pathological
/// statement could return thousands of entries, which is both unreadable for an
/// agent and a way to walk into the host's 4 MiB output limit (N12).
pub(crate) const MAX_FINDINGS_DEFAULT: usize = 30;

/// The largest `max_findings` a caller may ask for. Above this the argument is
/// clamped rather than refused: the caller wanted "more than usual", and the cap
/// is the answer, not an error.
pub(crate) const MAX_FINDINGS_LIMIT: usize = 200;

/// `max_findings` as the caller passed it, clamped to `1..=MAX_FINDINGS_LIMIT`.
pub(crate) fn max_findings(requested: Option<usize>) -> usize {
    requested
        .unwrap_or(MAX_FINDINGS_DEFAULT)
        .clamp(1, MAX_FINDINGS_LIMIT)
}

/// Cuts `items` down to `max`, returning whether anything was dropped.
///
/// The caller puts the answer in `truncated` and — per the product discipline
/// ("`partial` is never reported as `exact`") — drops the confidence to
/// `partial`: a list the cap cut is a list the caller did not fully get.
pub(crate) fn truncate_findings<T>(items: &mut Vec<T>, max: usize) -> bool {
    if items.len() <= max {
        return false;
    }
    items.truncate(max);
    true
}

/// Parses and validates the arguments object for one tool.
///
/// The host validates against `inputSchema` first; this second layer keeps the
/// same guarantees for direct calls and gives an error agents can act on.
/// Missing required fields, wrong types, unknown fields and oversized input all
/// become `Ok(Err(failure_json))` — never a panic.
pub(crate) fn parse_args<T: DeserializeOwned>(arguments: &str) -> Result<T, String> {
    if arguments.len() > MAX_ARGUMENT_BYTES {
        return Err(invalid(format!(
            "arguments exceed {MAX_ARGUMENT_BYTES} bytes (got {})",
            arguments.len()
        )));
    }
    let value: Value = serde_json::from_str(arguments)
        .map_err(|e| invalid(format!("arguments are not valid JSON: {e}")))?;
    if !value.is_object() {
        return Err(invalid(format!(
            "arguments must be a JSON object, got {}",
            json_type(&value)
        )));
    }
    serde_json::from_value(value)
        .map_err(|e| invalid(format!("arguments do not match the tool schema: {e}")))
}

/// Maps a generator failure onto the shared error contract.
pub(crate) fn gen_failure(err: &GenError) -> String {
    match err {
        GenError::NoPrimaryKey => failure(
            CODE_GENERATION_FAILED,
            "gen.error.no_primary_key",
            json!({}),
        ),
        GenError::NoColumns => failure(CODE_GENERATION_FAILED, "gen.error.no_columns", json!({})),
        GenError::EmptySql => failure(CODE_GENERATION_FAILED, "gen.error.empty_sql", json!({})),
        GenError::UnknownDialect(name) => failure(
            CODE_GENERATION_FAILED,
            "gen.error.unknown_dialect",
            json!({ "dialect": name }),
        ),
        GenError::Unresolved {
            message_key,
            detail,
        } => failure(CODE_GENERATION_FAILED, message_key, detail.clone()),
    }
}

/// JSON type name for diagnostics (stable, lowercase).
pub(crate) fn json_type(value: &Value) -> &'static str {
    match value {
        Value::Null => "null",
        Value::Bool(_) => "boolean",
        Value::Number(_) => "number",
        Value::String(_) => "string",
        Value::Array(_) => "array",
        Value::Object(_) => "object",
    }
}

/// Table description as accepted by `sqlv_crud_sql` / `sqlv_rollback_plan`.
#[derive(Debug, Clone, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct TableArg {
    pub name: String,
    #[serde(default)]
    pub schema: Option<String>,
    pub columns: Vec<ColumnArg>,
}

#[derive(Debug, Clone, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct ColumnArg {
    pub name: String,
    #[serde(default)]
    pub primary_key: bool,
    #[serde(default)]
    pub auto_increment: bool,
}

impl TableArg {
    pub(crate) fn to_spec(&self) -> TableSpec {
        let mut spec = TableSpec::new(
            self.name.clone(),
            self.columns
                .iter()
                .map(|column| ColumnSpec {
                    name: column.name.clone(),
                    primary_key: column.primary_key,
                    auto_increment: column.auto_increment,
                })
                .collect(),
        );
        if let Some(schema) = &self.schema {
            spec = spec.with_schema(schema.clone());
        }
        spec
    }
}

/// Structural validation the core would otherwise fail on with a less specific
/// message. Returns a ready-made failure envelope.
pub(crate) fn validate_table(table: &TableArg) -> Result<(), String> {
    if table.name.trim().is_empty() {
        return Err(invalid("table.name must not be empty"));
    }
    if table.columns.is_empty() {
        return Err(invalid("table.columns must not be empty"));
    }
    if table.columns.iter().any(|c| c.name.trim().is_empty()) {
        return Err(invalid("every table column needs a non-empty name"));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde::Deserialize;

    #[derive(Debug, Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Probe {
        value: String,
    }

    #[test]
    fn parse_args_reports_missing_required_field() {
        let err = parse_args::<Probe>("{}").unwrap_err();
        let value: Value = serde_json::from_str(&err).unwrap();
        assert_eq!(value["ok"], false);
        assert_eq!(value["error"]["code"], CODE_INVALID_ARGUMENTS);
        assert!(
            value["error"]["detail"]["reason"]
                .as_str()
                .unwrap()
                .contains("value")
        );
    }

    #[test]
    fn parse_args_rejects_non_object_and_unknown_fields() {
        assert!(parse_args::<Probe>("[]").is_err());
        assert!(parse_args::<Probe>(r#"{"value":"x","extra":1}"#).is_err());
        let parsed = parse_args::<Probe>(r#"{"value":"x"}"#).unwrap();
        assert_eq!(parsed.value, "x");
    }

    #[test]
    fn parse_args_rejects_oversized_input() {
        let big = format!(r#"{{"value":"{}"}}"#, "x".repeat(MAX_ARGUMENT_BYTES));
        let err = parse_args::<Probe>(&big).unwrap_err();
        assert!(err.contains("exceed"));
    }

    #[test]
    fn table_arg_maps_to_core_spec() {
        let table = TableArg {
            name: "user".into(),
            schema: Some("app".into()),
            columns: vec![ColumnArg {
                name: "id".into(),
                primary_key: true,
                auto_increment: true,
            }],
        };
        let spec = table.to_spec();
        assert_eq!(spec.name, "user");
        assert_eq!(spec.schema.as_deref(), Some("app"));
        assert!(spec.columns[0].primary_key);
        assert!(spec.columns[0].auto_increment);
    }
}
