//! Contract-consistency tests for the MCP envelope (U7).
//!
//! Four things are pinned, and each names its source in
//! `contracts/mcp/tools.json`:
//!
//! | what | source |
//! | --- | --- |
//! | envelope shape (camelCase out, `messageKey`/`detail`) | `envelope` |
//! | invariants (`ok:false` ⇒ `unresolved` and no `data`, …) | `envelope.invariants` |
//! | the eight error codes | `errorCodes.values` |
//! | the twelve tool names | `tools[].name` |
//!
//! The two parity cases read the contract file from this worktree. Until the
//! contracts lane merges `contracts/mcp/` they print `SKIP` (with the path they
//! looked for) and pass — they go green on their own once the directory lands,
//! and the SKIP line says which assertion went unchecked, so this can never
//! look like a passing parity check.

use serde_json::{Value, json};

use super::contract::{self, ERROR_CODES, normalize_code};
use super::{TOOLS, call_in, call_tool};

// ---------------------------------------------------------------------------
// Helpers
// ---------------------------------------------------------------------------

fn call(tool: &str, args: Value) -> Value {
    let text = call_tool(tool, &args.to_string()).expect("call_tool never returns Err");
    let value: Value = serde_json::from_str(&text).expect("every response is JSON");
    check_invariants(&value, tool);
    value
}

fn code_of(value: &Value) -> &str {
    value["error"]["code"]
        .as_str()
        .unwrap_or_else(|| panic!("no error code in {value}"))
}

/// The invariants from `contracts/mcp/tools.json` → `envelope.invariants`,
/// plus the casing rule they are read with.
///
/// Every envelope this module builds goes through here, so a handler that
/// starts emitting `data` next to `ok:false`, or a fifth key in `error`, fails
/// the case that produced it.
fn check_invariants(value: &Value, what: &str) {
    let object = value
        .as_object()
        .unwrap_or_else(|| panic!("{what}: the envelope must be a JSON object: {value}"));
    let ok = object
        .get("ok")
        .and_then(Value::as_bool)
        .unwrap_or_else(|| panic!("{what}: `ok` must be a boolean: {value}"));
    let confidence = object
        .get("confidence")
        .and_then(Value::as_str)
        .unwrap_or_else(|| panic!("{what}: `confidence` is required: {value}"));
    assert!(
        matches!(confidence, "exact" | "partial" | "unresolved"),
        "{what}: confidence `{confidence}` is not one of exact|partial|unresolved: {value}"
    );
    if ok {
        assert!(
            !object.contains_key("error"),
            "{what}: `ok:true` must not carry `error`: {value}"
        );
        assert!(
            object.contains_key("data"),
            "{what}: a success carries `data`: {value}"
        );
        return;
    }
    // Failure.
    assert_eq!(
        confidence, "unresolved",
        "{what}: `ok:false` ⇒ confidence == \"unresolved\": {value}"
    );
    assert!(
        !object.contains_key("data"),
        "{what}: `ok:false` must not carry `data`: {value}"
    );
    let error = object
        .get("error")
        .and_then(Value::as_object)
        .unwrap_or_else(|| panic!("{what}: `ok:false` carries an `error` object: {value}"));
    let code = error
        .get("code")
        .and_then(Value::as_str)
        .unwrap_or_else(|| panic!("{what}: error.code is required: {value}"));
    assert!(
        contract::is_contract_code(code),
        "{what}: `{code}` is not one of the registered codes {ERROR_CODES:?}"
    );
    let message_key = error
        .get("messageKey")
        .and_then(Value::as_str)
        .unwrap_or_else(|| panic!("{what}: error.messageKey (camelCase) is required: {value}"));
    assert!(
        !message_key.is_empty(),
        "{what}: error.messageKey must not be empty: {value}"
    );
    // Compat one version: the snake_case key is written next to `messageKey`
    // with the same value, and is deleted in the next version.
    assert_eq!(
        error.get("message_key").and_then(Value::as_str),
        Some(message_key),
        "{what}: the legacy `message_key` must be present and equal to `messageKey`: {value}"
    );
    assert!(
        error.contains_key("detail"),
        "{what}: error.detail is required (an empty object is fine): {value}"
    );
}

/// `contracts/mcp/tools.json`, or `None` when this worktree has not merged the
/// contracts lane yet.
fn contract_tools() -> Option<Value> {
    let path = concat!(env!("CARGO_MANIFEST_DIR"), "/contracts/mcp/tools.json");
    match std::fs::read_to_string(path) {
        Ok(text) => Some(serde_json::from_str(&text).expect("contracts/mcp/tools.json is JSON")),
        Err(error) => {
            println!("SKIP contracts/mcp/tools.json not in this worktree ({path}: {error})");
            None
        }
    }
}

// ---------------------------------------------------------------------------
// Envelope shape
// ---------------------------------------------------------------------------

#[test]
fn a_failure_is_camel_case_with_the_legacy_key_written_alongside() {
    let value: Value = serde_json::from_str(&contract::failure(
        contract::CODE_PATH_REJECTED,
        contract::KEY_PATH_REJECTED,
        json!({ "path": "../x" }),
    ))
    .unwrap();
    check_invariants(&value, "failure()");
    let error = value["error"].as_object().unwrap();
    assert_eq!(value["ok"], false);
    assert_eq!(value["confidence"], "unresolved");
    assert_eq!(error["code"], "path_rejected");
    // camelCase is the contract key; snake_case is the one-version copy.
    assert_eq!(error["messageKey"], "mcp.error.path_rejected");
    assert_eq!(error["message_key"], error["messageKey"]);
    assert_eq!(error["detail"]["path"], "../x");
    // Exactly the four documented keys: nothing else is added to `error`.
    let mut keys: Vec<&str> = error.keys().map(String::as_str).collect();
    keys.sort_unstable();
    assert_eq!(
        keys,
        ["code", "detail", "messageKey", "message_key"],
        "{value}"
    );
}

#[test]
fn a_success_keeps_ok_confidence_data_and_has_no_error() {
    let value = call("sqlv_index_stats", json!({}));
    assert_eq!(value["ok"], true);
    assert_eq!(value["confidence"], "exact");
    assert!(value["data"].is_object(), "{value}");
    assert!(value.get("error").is_none(), "{value}");
    // The success field names are the contract's, unchanged by this lane.
    assert!(value.get("ok").is_some() && value.get("confidence").is_some());
}

#[test]
fn every_tool_answers_with_a_conforming_envelope_both_ways() {
    // Success path: the minimal valid arguments each tool accepts.
    let successes: &[(&str, Value)] = &[
        (
            "sqlv_render_sql",
            json!({ "statement_id": "find", "xml": "<mapper namespace=\"M\"><select id=\"find\">SELECT 1</select></mapper>" }),
        ),
        ("sqlv_render_logs", json!({ "text": "SELECT 1" })),
        ("sqlv_check_sql", json!({ "sql": "SELECT 1" })),
        (
            "sqlv_perf_advice",
            json!({ "sql": "SELECT id FROM user WHERE id = 1" }),
        ),
        (
            "sqlv_crud_sql",
            json!({
                "table": {
                    "name": "user",
                    "columns": [{ "name": "id", "primary_key": true }, { "name": "name" }]
                }
            }),
        ),
        (
            "sqlv_rollback_plan",
            json!({
                "sql": "DELETE FROM user WHERE id = ?",
                "table": { "name": "user", "columns": [{ "name": "id", "primary_key": true }] }
            }),
        ),
        (
            "sqlv_reverse_sql",
            json!({ "sql": "SELECT id FROM user WHERE id = 1", "entity": "User" }),
        ),
        (
            "sqlv_mapper_check",
            json!({ "documents": [{ "path": "M.xml", "text": "<mapper namespace=\"M\"><select id=\"a\">SELECT 1</select></mapper>" }] }),
        ),
        (
            "sqlv_history_search",
            json!({ "text": "SELECT 1\nSELECT 2", "query": "SELECT" }),
        ),
        (
            "sqlv_schema_context",
            json!({ "schema": { "tables": [{ "name": "user", "columns": [{ "name": "id", "type": "bigint" }] }] } }),
        ),
        ("sqlv_explain", json!({ "result": [{ "id": 1 }] })),
        ("sqlv_index_stats", json!({})),
    ];
    assert_eq!(successes.len(), TOOLS.len(), "cover every declared tool");
    for (tool, args) in successes {
        let value = call(tool, args.clone());
        assert_eq!(value["ok"], true, "{tool}: {value}");
    }
    // Failure path: `{}` is invalid for most tools and harmless for the rest;
    // either way the envelope must conform.
    for spec in TOOLS {
        let value = call(spec.name, json!({}));
        assert!(
            value["ok"].is_boolean(),
            "{}: no envelope: {value}",
            spec.name
        );
    }
    // …and an unknown name is a structured refusal, not a panic.
    let unknown = call("sqlv_not_a_tool", json!({}));
    assert_eq!(code_of(&unknown), "unknown_tool", "{unknown}");
}

#[test]
fn partial_is_never_upgraded_to_exact() {
    // `sqlv_rollback_plan` reports `partial` (the before-image is not read),
    // `sqlv_index_stats` reports `exact`, `sqlv_check_sql` reports `partial`
    // for a statement it only classified. Each keeps its own word: nothing
    // here may promote `partial` to `exact`.
    let partial = call(
        "sqlv_rollback_plan",
        json!({
            "sql": "DELETE FROM user WHERE id = ?",
            "table": { "name": "user", "columns": [{ "name": "id", "primary_key": true }] }
        }),
    );
    assert_eq!(partial["confidence"], "partial", "{partial}");
    let classified = call("sqlv_check_sql", json!({ "sql": "SELECT 1" }));
    assert_eq!(classified["confidence"], "partial", "{classified}");
    let exact = call("sqlv_index_stats", json!({}));
    assert_eq!(exact["confidence"], "exact", "{exact}");
}

// ---------------------------------------------------------------------------
// Error codes and their reachability
// ---------------------------------------------------------------------------

#[test]
fn an_unregistered_or_alias_code_never_reaches_the_agent() {
    // Registered codes are themselves.
    for code in ERROR_CODES {
        assert_eq!(normalize_code(code), code);
        assert!(contract::is_contract_code(code));
    }
    // The reference build's uppercase codes land on registered ones.
    for (alias, expected) in [
        ("MCP_READ_ONLY", "invalid_arguments"),
        ("SQL_BLOCKED", "invalid_arguments"),
        ("INVALID_ARGUMENT", "invalid_arguments"),
        ("SOURCE_NOT_FOUND", "file_unreadable"),
        ("TOOL_DISABLED", "tool_disabled"),
        ("PROJECT_NOT_READY", "no_project"),
        ("DATASOURCE_UNREACHABLE", "generation_failed"),
        ("DIALECT_UNSUPPORTED", "generation_failed"),
    ] {
        assert_eq!(normalize_code(alias), expected, "{alias}");
    }
    // Anything else — invent nothing.
    for junk in ["", "oops", "Invalid_Arguments", "mcp_disabled "] {
        assert_eq!(normalize_code(junk), "invalid_arguments", "{junk}");
    }
    // A failure built from an unregistered code is normalized in the body.
    let value: Value = serde_json::from_str(&contract::failure(
        "MADE_UP_CODE",
        "mcp.error.invalid_arguments",
        json!({}),
    ))
    .unwrap();
    check_invariants(&value, "failure(MADE_UP_CODE)");
    assert_eq!(code_of(&value), "invalid_arguments", "{value}");
}

#[test]
fn the_code_table_is_the_contracts_eight_codes() {
    let Some(contract) = contract_tools() else {
        return;
    };
    let declared: Vec<&str> = contract["errorCodes"]["values"]
        .as_array()
        .expect("errorCodes.values")
        .iter()
        .map(|value| value.as_str().expect("a code string"))
        .collect();
    let mut declared_sorted = declared.clone();
    declared_sorted.sort_unstable();
    let mut registered = ERROR_CODES.to_vec();
    registered.sort_unstable();
    assert_eq!(registered, declared_sorted, "error code table drift");
    // The argument ceiling the contract states is the one enforced here.
    assert_eq!(
        contract["errorCodes"]["limits"]["maxArgumentBytes"].as_u64(),
        Some(contract::MAX_ARGUMENT_BYTES as u64),
    );
}

#[test]
fn every_code_is_reachable_without_a_window() {
    // invalid_arguments: a required field is missing.
    let invalid = call("sqlv_check_sql", json!({}));
    assert_eq!(code_of(&invalid), "invalid_arguments", "{invalid}");
    // unknown_tool: no such tool.
    let unknown = call("sqlv_nope", json!({}));
    assert_eq!(code_of(&unknown), "unknown_tool", "{unknown}");
    // generation_failed: the reverse statement cannot be built.
    let generation = call(
        "sqlv_rollback_plan",
        json!({
            "sql": "DELETE FROM user WHERE name = ?",
            "table": { "name": "user", "columns": [{ "name": "name" }] }
        }),
    );
    assert_eq!(code_of(&generation), "generation_failed", "{generation}");
    // no_project: `file_path` needs the invoking window's project.
    let no_project = call(
        "sqlv_render_sql",
        json!({ "file_path": "M.xml", "line": 1 }),
    );
    assert_eq!(code_of(&no_project), "no_project", "{no_project}");
}

#[test]
fn every_code_that_needs_a_window_is_reachable_with_one() {
    let host = openidea_plugin::mock::MockHost::install();
    host.set_project_root(Some("/project"));
    host.add_file(
        "Mapper.xml",
        "<mapper namespace=\"M\"><select id=\"find\">SELECT 1</select></mapper>",
    );
    let ctx = host.invocation();
    let render = |args: Value| {
        let text = call_in("sqlv_render_sql", &args.to_string(), Some(&ctx));
        let value: Value = serde_json::from_str(&text).unwrap();
        check_invariants(&value, "sqlv_render_sql (window)");
        value
    };

    // path_rejected: `..` never resolves, it is refused.
    let rejected = render(json!({ "file_path": "../outside.xml", "line": 1 }));
    assert_eq!(code_of(&rejected), "path_rejected", "{rejected}");
    // file_unreadable: in-project but not a file the project holds.
    let unreadable = render(json!({ "file_path": "Missing.xml", "line": 1 }));
    assert_eq!(code_of(&unreadable), "file_unreadable", "{unreadable}");
    // …and the same call succeeds when the file *is* there (the codes above are
    // about the argument, not about the tool being broken).
    let ok = render(json!({ "file_path": "Mapper.xml", "line": 1 }));
    assert_eq!(ok["ok"], true, "{ok}");

    // mcp_disabled: the whole surface is off.
    host.set_setting("mcp.enabled", "false");
    let disabled: Value = serde_json::from_str(&call_in(
        "sqlv_check_sql",
        r#"{"sql":"SELECT 1"}"#,
        Some(&ctx),
    ))
    .unwrap();
    check_invariants(&disabled, "mcp_disabled");
    assert_eq!(code_of(&disabled), "mcp_disabled", "{disabled}");
    host.set_setting("mcp.enabled", "true");

    // tool_disabled: one name is switched off.
    host.set_setting("mcp.disabledTools", "\"sqlv_check_sql\"");
    let tool_disabled: Value = serde_json::from_str(&call_in(
        "sqlv_check_sql",
        r#"{"sql":"SELECT 1"}"#,
        Some(&ctx),
    ))
    .unwrap();
    check_invariants(&tool_disabled, "tool_disabled");
    assert_eq!(code_of(&tool_disabled), "tool_disabled", "{tool_disabled}");
    host.set_setting("mcp.disabledTools", "");
}

// ---------------------------------------------------------------------------
// Tool names and the manifest
// ---------------------------------------------------------------------------

#[test]
fn the_twelve_tool_names_are_the_contracts_twelve() {
    let Some(contract) = contract_tools() else {
        return;
    };
    let declared: Vec<&str> = contract["tools"]
        .as_array()
        .expect("tools[]")
        .iter()
        .map(|tool| tool["name"].as_str().expect("tools[].name"))
        .collect();
    let ours: Vec<&str> = TOOLS.iter().map(|spec| spec.name).collect();
    assert_eq!(ours.len(), declared.len(), "{ours:?} vs {declared:?}");
    for name in &declared {
        assert!(ours.contains(name), "{name} is missing on this side");
    }
    for name in &ours {
        assert!(declared.contains(name), "{name} is not in the contract");
    }
    // The flags the contract states for every tool.
    for spec in TOOLS {
        assert!(spec.read_only, "{} must be readOnly", spec.name);
        assert!(!spec.destructive, "{} must not be destructive", spec.name);
    }
}
