//! Port-side parity runner for the vendored contract fixtures
//! (`contracts/fixtures/parity.jsonl`, 12 cases, `kind ∈ logs/perf/check`).
//!
//! This is the OpenIDEA-side twin of the upstream `mpsv.engine.ContractParityTest`:
//! same fixtures, same `expect` vocabulary (defined in
//! `contracts/README.md` §7 — **an unknown key is a failure**, fail-closed),
//! evaluated against this repo's Rust core instead of `EngineApi`.
//!
//! | kind | port entry point | upstream |
//! | --- | --- | --- |
//! | `logs` | `core::log::parse_with_sources` | `EngineApi.renderLogs` |
//! | `perf` | `core::perf::analyze` | `EngineApi.perfAdvice` |
//! | `check` | `core::perf::check` | `EngineApi.checkSql` |
//!
//! Two deliberate, documented translations happen at the seam — both are
//! vocabulary maps the contract itself sanctions, never assertion relaxations:
//!
//! - **log source names.** The contract's `sources` vocabulary is the upstream
//!   `SqlSource.name.lowercase()` set (`mybatis` / `hibernate` / `jdbc` /
//!   `shardingsphere`); this repo's `log::Family` is (`mybatis` / `p6spy` /
//!   `hibernate` / `jdbc_template` / `unknown`). `contracts/README.md` §8 row 2
//!   says both sides keep a mapping table, so `SOURCE_ALIAS` below is that
//!   table. Only `jdbc_template → jdbc` is a rename; the rest pass through
//!   unchanged, so a family the contract does not know about still fails loudly
//!   instead of being mapped to something convenient.
//! - **`ok` / `error`.** `core::log` / `core::perf` are pure functions with no
//!   envelope, so `ok` is derived from the guard the port's own MCP handler
//!   applies to the same input (`src/mcp/handlers/render_logs.rs:113`,
//!   `perf_advice.rs:64`, `check_sql.rs:48`): empty text/sql is rejected, so
//!   `ok:false` with the handler's own message. Everything else comes straight
//!   from the core return values.
//!
//! Real semantic divergences are **not** greenwashed here: they are listed in
//! `contracts/fixtures/parity.divergences.json` (a port-side file, outside the
//! vendored fingerprint — see `contracts/VENDORED.md` §5). For a listed
//! `(id, field)` the runner still prints a `WARN` line with both values and
//! counts it as a divergence, and it **fails** if the divergence has since
//! closed, so a stale excuse cannot linger.

use std::collections::{BTreeMap, BTreeSet};

use serde_json::{Value, json};

use openidea_plugin_mybatis_plus_sql_visualizer::core::dialect;
use openidea_plugin_mybatis_plus_sql_visualizer::core::log::{
    self, EntryClass, Family, ParseOptions,
};
use openidea_plugin_mybatis_plus_sql_visualizer::core::perf::{self, Severity};

const FIXTURES: &str = include_str!("../contracts/fixtures/parity.jsonl");
const DIVERGENCES: &str = include_str!("../contracts/fixtures/parity.divergences.json");

/// `log::Family` → the contract's `sources` vocabulary. `contracts/README.md`
/// §8 row 2: "两侧各留映射表；夹具只钉原版现状". `jdbc_template` is the same
/// family the upstream calls `jdbc`; everything else is passed through so an
/// unmapped family shows up as a diff.
fn contract_source(family: Family) -> &'static str {
    match family {
        Family::MyBatis => "mybatis",
        Family::Hibernate => "hibernate",
        Family::JdbcTemplate => "jdbc",
        Family::P6Spy => "p6spy",
        Family::Unknown => "unknown",
    }
}

/// `check` findings: this repo's `rule_id` vocabulary. The upstream
/// `checkSql` reports the same hits under UpperSnake `kind`s; the fixtures
/// assert the upstream spelling, so the raw rule id is what we compare with
/// (see `contracts/fixtures/parity.divergences.json` when that differs).
fn finding_kind(rule_id: &str) -> String {
    rule_id.to_string()
}

fn statement_type(class: EntryClass) -> &'static str {
    // Same mapping as `src/mcp/handlers/check_sql.rs:167` (`class_name`).
    match class {
        EntryClass::Select => "QUERY",
        EntryClass::Insert | EntryClass::Update | EntryClass::Delete => "DML",
        EntryClass::Ddl => "DDL",
        EntryClass::Other | EntryClass::Error => "UNKNOWN",
    }
}

fn severity_name(severity: Severity) -> &'static str {
    match severity {
        Severity::Error => "ERROR",
        Severity::Warn => "WARN",
        Severity::Info => "INFO",
    }
}

/// Whitespace-insensitive SQL form — the same normalisation
/// `tests/cases_parity.rs` calls `compact()`.
fn compact(sql: &str) -> String {
    sql.split_whitespace().collect::<Vec<_>>().join(" ")
}

// ---------------------------------------------------------------------------
// Fixtures
// ---------------------------------------------------------------------------

#[derive(Debug)]
struct Case {
    id: String,
    kind: String,
    input: Value,
    expect: Value,
    line: usize,
}

fn load_cases() -> Vec<Case> {
    let mut out = Vec::new();
    let mut seen: BTreeSet<String> = BTreeSet::new();
    for (index, raw) in FIXTURES.lines().enumerate() {
        let line = index + 1;
        let trimmed = raw.trim();
        if trimmed.is_empty() || trimmed.starts_with("//") || trimmed.starts_with('#') {
            continue;
        }
        let value: Value = serde_json::from_str(trimmed)
            .unwrap_or_else(|e| panic!("parity.jsonl line {line}: invalid JSON: {e}\n{trimmed}"));
        let object = value
            .as_object()
            .unwrap_or_else(|| panic!("parity.jsonl line {line}: expected a JSON object"));
        let id = object
            .get("id")
            .and_then(Value::as_str)
            .unwrap_or_else(|| panic!("parity.jsonl line {line}: missing string `id`"))
            .to_string();
        if !seen.insert(id.clone()) {
            panic!("parity.jsonl line {line}: duplicate id {id}");
        }
        let kind = object
            .get("kind")
            .and_then(Value::as_str)
            .unwrap_or_else(|| panic!("fixture {id}: missing string `kind`"))
            .to_string();
        let input = object
            .get("input")
            .cloned()
            .unwrap_or_else(|| panic!("fixture {id}: missing `input`"));
        let expect = object
            .get("expect")
            .cloned()
            .unwrap_or_else(|| panic!("fixture {id}: missing `expect`"));
        if !expect.is_object() {
            panic!("fixture {id}: `expect` must be an object");
        }
        out.push(Case {
            id,
            kind,
            input,
            expect,
            line,
        });
    }
    out
}

fn load_divergences() -> BTreeMap<(String, String), Value> {
    let value: Value = serde_json::from_str(DIVERGENCES).unwrap_or_else(|e| {
        panic!("contracts/fixtures/parity.divergences.json: invalid JSON: {e}")
    });
    let entries = value
        .as_array()
        .unwrap_or_else(|| panic!("parity.divergences.json must be a JSON array"));
    let mut out = BTreeMap::new();
    for entry in entries {
        let id = entry
            .get("id")
            .and_then(Value::as_str)
            .unwrap_or_else(|| panic!("divergence entry missing `id`: {entry}"))
            .to_string();
        let field = entry
            .get("field")
            .and_then(Value::as_str)
            .unwrap_or_else(|| panic!("divergence entry {id} missing `field`"))
            .to_string();
        for required in ["expected", "actual", "reason", "evidence"] {
            assert!(
                entry.get(required).is_some(),
                "divergence entry ({id}, {field}) is missing `{required}`"
            );
        }
        if out
            .insert((id.clone(), field.clone()), entry.clone())
            .is_some()
        {
            panic!("parity.divergences.json lists {id}.{field} twice");
        }
    }
    out
}

// ---------------------------------------------------------------------------
// Port output, per kind
// ---------------------------------------------------------------------------

fn require_text<'a>(case: &'a Case) -> &'a str {
    case.input
        .get("text")
        .and_then(Value::as_str)
        .unwrap_or_else(|| panic!("fixture {}: input.text is missing or not a string", case.id))
}

fn input_dialect(case: &Case) -> &str {
    case.input
        .get("dialect")
        .and_then(Value::as_str)
        .unwrap_or("mysql")
}

fn logs_output(case: &Case) -> Value {
    let text = require_text(case);
    // `src/mcp/handlers/render_logs.rs:113`: `text must not be empty`.
    if text.trim().is_empty() {
        return json!({ "ok": false, "kind": "logs", "error": "text must not be empty" });
    }
    let parsed = log::parse_with_sources(text, &ParseOptions::default());
    let statements: Vec<Value> = parsed
        .analysis
        .entries
        .iter()
        .map(|entry| {
            json!({
                "source": contract_source(entry.family),
                "sql": entry.sql,
            })
        })
        .collect();
    json!({
        "ok": true,
        "kind": "logs",
        "count": statements.len(),
        "statements": statements,
    })
}

fn perf_output(case: &Case) -> Value {
    let text = require_text(case);
    // `src/mcp/handlers/perf_advice.rs:64`: `sql must not be empty`.
    if text.trim().is_empty() {
        return json!({ "ok": false, "kind": "perf", "error": "sql must not be empty" });
    }
    let dialect = input_dialect(case);
    let findings = perf::analyze(text, dialect);
    let warnings: Vec<Value> = findings
        .iter()
        .map(|finding| {
            json!({
                "ruleId": finding.rule_id,
                "severity": severity_name(finding.severity),
                "messageKey": finding.message_key,
            })
        })
        .collect();
    // The upstream echoes the *resolved* dialect name and falls back to MySQL
    // for an unknown one (`DialectRegistry.byName`). This repo's registry is
    // exact-match with no fallback (`core::dialect::resolve` → `None`), so an
    // unknown name produces no dialect echo at all.
    json!({
        "ok": true,
        "kind": "perf",
        "dialect": dialect::resolve(dialect).map(|d| d.name),
        "count": findings.len(),
        "warnings": warnings,
    })
}

fn check_output(case: &Case) -> Value {
    let text = require_text(case);
    // `src/mcp/handlers/check_sql.rs:48`: `sql must not be empty`.
    if text.trim().is_empty() {
        return json!({ "ok": false, "kind": "check", "error": "sql must not be empty" });
    }
    let report = perf::check(text, input_dialect(case));
    json!({
        "ok": true,
        "kind": "check",
        "statementCount": report.statements.len(),
        "statements": report
            .statements
            .iter()
            .map(|statement| json!({ "type": statement_type(statement.class) }))
            .collect::<Vec<_>>(),
        // Upstream `dangerous` is "an unbounded write happened"; destructive DDL
        // is reported separately and is *not* dangerous (contract README §7).
        "dangerous": report.unbounded_write,
        // Merged per rule id, matching the handler's own payload
        // (`findings_payload`).
        "findings": report
            .findings
            .iter()
            .map(|summary| json!({ "kind": finding_kind(&summary.rule_id) }))
            .collect::<Vec<_>>(),
    })
}

fn port_output(case: &Case) -> Value {
    match case.kind.as_str() {
        "logs" => logs_output(case),
        "perf" => perf_output(case),
        "check" => check_output(case),
        other => panic!(
            "fixture {}: kind {other:?} has no port-side entry point; the contract only allows \
             logs/perf/check",
            case.id
        ),
    }
}

// ---------------------------------------------------------------------------
// `expect` vocabulary (contracts/README.md §7)
// ---------------------------------------------------------------------------

fn statements(output: &Value) -> &[Value] {
    output
        .get("statements")
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or(&[])
}

fn warnings(output: &Value) -> &[Value] {
    output
        .get("warnings")
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or(&[])
}

fn string_field<'a>(value: &'a Value, key: &str) -> &'a str {
    value.get(key).and_then(Value::as_str).unwrap_or("")
}

/// Every `expect` key of one fixture → its diffs. An unknown key is a diff,
/// not a silent pass.
fn diff_field(case: &Case, output: &Value, field: &str, expected: &Value) -> Vec<String> {
    let mut diffs = Vec::new();
    match field {
        "ok" => {
            let want = expected.as_bool().unwrap_or(false);
            let actual = output.get("ok").and_then(Value::as_bool).unwrap_or(false);
            if want != actual {
                diffs.push(format!("ok: expected {want}, actual {actual}"));
            }
        }
        "errorContains" => {
            let want = expected.as_str().unwrap_or("");
            let actual = string_field(output, "error");
            if !actual.contains(want) {
                diffs.push(format!(
                    "errorContains: expected to contain {want:?}, actual {actual:?}"
                ));
            }
        }
        "dialect" => {
            let want = expected.as_str();
            let actual = output.get("dialect").and_then(Value::as_str);
            if want != actual {
                diffs.push(format!("dialect: expected {want:?}, actual {actual:?}"));
            }
        }
        "count" => {
            let want = expected.as_u64();
            let actual = output.get("count").and_then(Value::as_u64);
            if want != actual {
                diffs.push(format!("count: expected {want:?}, actual {actual:?}"));
            }
        }
        "countMin" => {
            let want = expected.as_u64().unwrap_or(0);
            let actual = output.get("count").and_then(Value::as_u64).unwrap_or(0);
            if actual < want {
                diffs.push(format!("countMin: expected >= {want}, actual {actual}"));
            }
        }
        "sources" => {
            let want: Vec<&str> = expected
                .as_array()
                .map(|a| a.iter().map(|v| v.as_str().unwrap_or("")).collect())
                .unwrap_or_default();
            let actual: Vec<&str> = statements(output)
                .iter()
                .map(|s| string_field(s, "source"))
                .collect();
            if want != actual {
                diffs.push(format!("sources: expected {want:?}, actual {actual:?}"));
            }
        }
        "allSqlContains" => {
            let sqls: Vec<String> = statements(output)
                .iter()
                .map(|s| compact(string_field(s, "sql")))
                .collect();
            for needle in expected.as_array().map(Vec::as_slice).unwrap_or(&[]) {
                let needle = compact(needle.as_str().unwrap_or(""));
                if !sqls.iter().any(|sql| sql.contains(&needle)) {
                    diffs.push(format!(
                        "allSqlContains: no statement contains {needle:?}; actual {sqls:?}"
                    ));
                }
            }
        }
        "ruleIds" => {
            let actual: Vec<&str> = warnings(output)
                .iter()
                .map(|w| string_field(w, "ruleId"))
                .collect();
            for rule in expected.as_array().map(Vec::as_slice).unwrap_or(&[]) {
                let rule = rule.as_str().unwrap_or("");
                if !actual.iter().any(|r| *r == rule) {
                    diffs.push(format!(
                        "ruleIds: expected to contain {rule:?}, actual {actual:?}"
                    ));
                }
            }
        }
        "ruleIdsAbsent" => {
            let actual: Vec<&str> = warnings(output)
                .iter()
                .map(|w| string_field(w, "ruleId"))
                .collect();
            for rule in expected.as_array().map(Vec::as_slice).unwrap_or(&[]) {
                let rule = rule.as_str().unwrap_or("");
                if actual.iter().any(|r| *r == rule) {
                    diffs.push(format!(
                        "ruleIdsAbsent: expected NOT to contain {rule:?}, actual {actual:?}"
                    ));
                }
            }
        }
        "severities" => {
            for (rule, want) in expected.as_object().into_iter().flatten() {
                match warnings(output)
                    .iter()
                    .find(|w| string_field(w, "ruleId") == rule.as_str())
                {
                    Some(warning) => {
                        let actual = string_field(warning, "severity");
                        if Some(actual) != want.as_str() {
                            diffs.push(format!(
                                "severities[{rule}]: expected {want}, actual {actual:?}"
                            ));
                        }
                    }
                    None => diffs.push(format!("severities[{rule}]: rule did not fire")),
                }
            }
        }
        "messageKeys" => {
            let actual: Vec<&str> = warnings(output)
                .iter()
                .map(|w| string_field(w, "messageKey"))
                .collect();
            for key in expected.as_array().map(Vec::as_slice).unwrap_or(&[]) {
                let key = key.as_str().unwrap_or("");
                if !actual.iter().any(|k| *k == key) {
                    diffs.push(format!(
                        "messageKeys: expected to contain {key:?}, actual {actual:?}"
                    ));
                }
            }
        }
        "statementCount" => {
            let want = expected.as_u64();
            let actual = output.get("statementCount").and_then(Value::as_u64);
            if want != actual {
                diffs.push(format!(
                    "statementCount: expected {want:?}, actual {actual:?}"
                ));
            }
        }
        "statementTypes" => {
            let want: Vec<&str> = expected
                .as_array()
                .map(|a| a.iter().map(|v| v.as_str().unwrap_or("")).collect())
                .unwrap_or_default();
            let actual: Vec<&str> = statements(output)
                .iter()
                .map(|s| string_field(s, "type"))
                .collect();
            if want != actual {
                diffs.push(format!(
                    "statementTypes: expected {want:?}, actual {actual:?}"
                ));
            }
        }
        "dangerous" => {
            let want = expected.as_bool().unwrap_or(false);
            let actual = output
                .get("dangerous")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            if want != actual {
                diffs.push(format!("dangerous: expected {want}, actual {actual}"));
            }
        }
        "findingCount" => {
            let want = expected.as_u64();
            let actual = output
                .get("findings")
                .and_then(Value::as_array)
                .map(|f| f.len() as u64);
            if want != actual {
                diffs.push(format!(
                    "findingCount: expected {want:?}, actual {actual:?}"
                ));
            }
        }
        "findingKinds" => {
            let actual: Vec<&str> = output
                .get("findings")
                .and_then(Value::as_array)
                .map(Vec::as_slice)
                .unwrap_or(&[])
                .iter()
                .map(|f| string_field(f, "kind"))
                .collect();
            for kind in expected.as_array().map(Vec::as_slice).unwrap_or(&[]) {
                let kind = kind.as_str().unwrap_or("");
                if !actual.iter().any(|k| *k == kind) {
                    diffs.push(format!(
                        "findingKinds: expected to contain {kind:?}, actual {actual:?}"
                    ));
                }
            }
        }
        other => diffs.push(format!(
            "expect.{other}: unknown key — the vocabulary is closed \
             (contracts/README.md §7); a typo must not pass silently"
        )),
    }
    diffs
}

/// The two contract-level invariants every fixture is checked against, on top
/// of its own `expect` (contracts/README.md §7): `ok:false` ⇒ some error text
/// and no `sql`; `ok:true` ⇒ no `error`.
fn invariant_diffs(output: &Value) -> Vec<String> {
    let mut diffs = Vec::new();
    let ok = output.get("ok").and_then(Value::as_bool).unwrap_or(false);
    if ok {
        if output.get("error").is_some() {
            diffs.push("invariant: ok:true must not carry `error`".to_string());
        }
    } else {
        let has_error = output.get("error").is_some() || output.get("messageKey").is_some();
        if !has_error {
            diffs.push(
                "invariant: ok:false must carry `error` or `messageKey` (none present)".to_string(),
            );
        }
        if output.get("sql").is_some() {
            diffs.push("invariant: ok:false must not carry `sql`".to_string());
        }
    }
    diffs
}

// ---------------------------------------------------------------------------
// Runner
// ---------------------------------------------------------------------------

#[test]
fn parity_fixtures_match_port_core() {
    let cases = load_cases();
    assert_eq!(
        cases.len(),
        12,
        "contracts/fixtures/parity.jsonl must hold 12 cases, found {}",
        cases.len()
    );
    let kinds: BTreeSet<&str> = cases.iter().map(|c| c.kind.as_str()).collect();
    assert_eq!(
        kinds,
        BTreeSet::from(["logs", "perf", "check"]),
        "the fixture set must cover logs, perf and check"
    );

    let divergences = load_divergences();
    let mut failures: Vec<String> = Vec::new();
    let mut warnings: Vec<String> = Vec::new();
    let mut applied: BTreeSet<(String, String)> = BTreeSet::new();
    let mut passed = 0usize;

    for case in &cases {
        let output = port_output(case);
        let mut case_diffs: Vec<String> = invariant_diffs(&output);

        for (field, expected) in case.expect.as_object().expect("expect object") {
            let diffs = diff_field(case, &output, field, expected);
            let key = (case.id.clone(), field.clone());
            match divergences.get(&key) {
                Some(_) if diffs.is_empty() => {
                    applied.insert(key);
                    case_diffs.push(format!(
                        "{field}: recorded as a divergence but no longer diverges — the record in \
                         contracts/fixtures/parity.divergences.json is stale and must be deleted"
                    ));
                }
                Some(record) => {
                    applied.insert(key);
                    warnings.push(format!(
                        "WARN parity divergence {} [{}]: {} (recorded: expected {:?}, actual {:?}; reason: {})",
                        case.id,
                        field,
                        diffs.join("; "),
                        record.get("expected").unwrap_or(&Value::Null),
                        record.get("actual").unwrap_or(&Value::Null),
                        record
                            .get("reason")
                            .and_then(Value::as_str)
                            .unwrap_or("<no reason>")
                    ));
                }
                None => case_diffs.extend(diffs),
            }
        }

        if case_diffs.is_empty() {
            passed += 1;
        } else {
            failures.push(format!(
                "fixture {} (line {}):\n  {}",
                case.id,
                case.line,
                case_diffs.join("\n  ")
            ));
        }
    }

    for (id, field) in divergences.keys() {
        if !applied.contains(&(id.clone(), field.clone())) {
            failures.push(format!(
                "parity.divergences.json: {id}.{field} does not name a fixture field — a stale \
                 or misspelled divergence record hides nothing but still documents a lie"
            ));
        }
    }

    for line in &warnings {
        println!("{line}");
    }
    println!(
        "parity: {} fixtures, passed: {}, divergences: {}, failed: {}",
        cases.len(),
        passed,
        warnings.len(),
        failures.len()
    );

    assert!(
        failures.is_empty(),
        "port core does not match the vendored contract fixtures:\n{}\n\
         Do NOT edit contracts/fixtures/parity.jsonl here (contracts/VENDORED.md §2). A genuine \
         semantic divergence is registered in contracts/fixtures/parity.divergences.json with \
         expected/actual/reason/evidence; a bug in the port is fixed in src/core.",
        failures.join("\n")
    );
}
