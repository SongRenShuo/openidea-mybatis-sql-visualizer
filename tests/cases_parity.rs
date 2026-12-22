//! T1-12 parity harness: `cases/cases.jsonl` → `core::*` → assertions.
//!
//! One JSON object per line, one line per case. The runner:
//!
//! 1. parses every line and dispatches on `kind` (`xml`, `annotation`,
//!    `ibatis`, `params`, `dialect`, `perf`, `gen`, `log`, `wrapper`);
//! 2. asserts only the fields the case declares under `expect`, so a case can
//!    pin SQL alone or SQL plus confidence plus parameter values;
//! 3. prints `cases: N, passed: N, whitelisted: M, failed: F`;
//! 4. reads `cases/whitelist.md` and excuses *only* the fields listed there —
//!    and fails when a whitelisted case starts passing, so a stale excuse
//!    cannot linger.
//!
//! SQL comparison is whitespace-insensitive (`split_whitespace` + join), the
//! same normalisation the IntelliJ reference tests call `compact()`. Every
//! other field is compared exactly.

use std::collections::BTreeMap;

use serde_json::{Value, json};

use openidea_plugin_mybatis_plus_sql_visualizer::analyze::{
    EntityColumns, inject::EntityIntercepts, sources,
};
use openidea_plugin_mybatis_plus_sql_visualizer::core::{
    annotation, dialect, r#gen, ibatis, log, params, perf, xml,
};

const CASES: &str = include_str!("../cases/cases.jsonl");
const WHITELIST: &str = include_str!("../cases/whitelist.md");

// ---------------------------------------------------------------------------
// Case model
// ---------------------------------------------------------------------------

#[derive(Debug)]
struct Case {
    id: String,
    kind: String,
    input: Value,
    expect: Value,
    line: usize,
    /// `{"lane": "L-C", "reason": "\u{2026}"}`: the case pins the reference
    /// behaviour and the port is known to get it *wrong* — the opposite
    /// of a whitelist entry (which excuses a documented, accepted difference).
    /// See [`KnownDefect`].
    known_defect: Option<KnownDefect>,
}

/// A corpus case whose expectation is right and the implementation is not.
///
/// The lane that wrote the case may not fix the implementation (another lane
/// owns that directory), so the red result has to be recorded without turning
/// the parity gate red and without touching the expectation. This is narrower
/// than the whitelist on purpose, so it cannot become a drawer for red cases:
///
/// * it is an **object** that must name the owning lane and a reason;
/// * it excuses only `rule_ids_absent` — "the port reports a rule the
///   reference does not". Every other assertion of the case (SQL, confidence,
///   the rules that *must* fire) is still compared strictly;
/// * once the implementation is fixed and every assertion passes, the case is
///   reported **stale** and the gate fails until the marker is removed —
///   the same discipline as `cases/whitelist.md`.
#[derive(Debug, Clone)]
struct KnownDefect {
    lane: String,
    reason: String,
}

/// The only `expect` key a [`KnownDefect`] may excuse.
const KNOWN_DEFECT_EXCUSABLE: &str = "rule_ids_absent";

/// The `expect` keys a case carrying a [`KnownDefect`] may also assert. They
/// all state what the port *must* do (the rules that must fire, and at what
/// severity), so they are compared strictly like every other case's.
const KNOWN_DEFECT_STRICT: [&str; 2] = ["rule_ids_contains", "severities"];

fn load_known_defect(
    object: &serde_json::Map<String, Value>,
    id: &str,
    line: usize,
) -> Option<KnownDefect> {
    let raw = object.get("known_defect")?;
    let body = raw.as_object().unwrap_or_else(|| {
        panic!(
            "cases.jsonl line {line} ({id}): `known_defect` must be an object \
             {{\"lane\": \u{2026}, \"reason\": \u{2026}}}, not {raw}"
        )
    });
    let field = |name: &str| {
        body.get(name)
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|text| !text.is_empty())
            .unwrap_or_else(|| {
                panic!("cases.jsonl line {line} ({id}): `known_defect.{name}` is missing or blank")
            })
            .to_string()
    };
    let defect = KnownDefect {
        lane: field("lane"),
        reason: field("reason"),
    };
    let expect = object
        .get("expect")
        .and_then(Value::as_object)
        .unwrap_or_else(|| panic!("cases.jsonl line {line} ({id}): missing `expect`"));
    assert!(
        expect.contains_key(KNOWN_DEFECT_EXCUSABLE),
        "cases.jsonl line {line} ({id}): a `known_defect` only excuses \
         `{KNOWN_DEFECT_EXCUSABLE}`, and the case does not assert it"
    );
    for key in expect.keys() {
        assert!(
            key == KNOWN_DEFECT_EXCUSABLE || KNOWN_DEFECT_STRICT.contains(&key.as_str()),
            "cases.jsonl line {line} ({id}): `known_defect` cannot excuse `{key}`; a marked \
             case may only assert `{KNOWN_DEFECT_EXCUSABLE}` plus {KNOWN_DEFECT_STRICT:?} \
             (what must fire)"
        );
    }
    Some(defect)
}

fn load_cases() -> Vec<Case> {
    let mut out = Vec::new();
    for (index, raw) in CASES.lines().enumerate() {
        let line = index + 1;
        let trimmed = raw.trim();
        if trimmed.is_empty() || trimmed.starts_with("//") || trimmed.starts_with('#') {
            continue;
        }
        let value: Value = serde_json::from_str(trimmed)
            .unwrap_or_else(|e| panic!("cases.jsonl line {line}: invalid JSON: {e}\n{trimmed}"));
        let object = value
            .as_object()
            .unwrap_or_else(|| panic!("cases.jsonl line {line}: expected a JSON object"));
        let id = object
            .get("id")
            .and_then(Value::as_str)
            .unwrap_or_else(|| panic!("cases.jsonl line {line}: missing string `id`"))
            .to_string();
        let kind = object
            .get("kind")
            .and_then(Value::as_str)
            .unwrap_or_else(|| panic!("case {id}: missing string `kind`"))
            .to_string();
        let known_defect = load_known_defect(object, &id, line);
        out.push(Case {
            id: id.clone(),
            kind,
            input: object.get("input").cloned().unwrap_or(Value::Null),
            expect: object
                .get("expect")
                .cloned()
                .unwrap_or_else(|| panic!("case {id}: missing `expect`")),
            line,
            known_defect,
        });
    }
    out
}

/// Whitelist entry: the fields a documented difference covers, plus the human
/// reason (kept for the report, not asserted).
#[derive(Debug, Clone)]
struct Exemption {
    fields: Vec<String>,
    reason: String,
}

fn load_whitelist() -> BTreeMap<String, Exemption> {
    let mut out = BTreeMap::new();
    for raw in WHITELIST.lines() {
        let line = raw.trim();
        if !line.starts_with('|') {
            continue;
        }
        let cells: Vec<&str> = line.trim_matches('|').split('|').map(str::trim).collect();
        if cells.len() < 3 {
            continue;
        }
        let id = cells[0];
        if !id.contains('-') || id == "id" || id.chars().all(|c| c == '-' || c == ':') {
            continue;
        }
        let fields = cells[1]
            .split(',')
            .map(str::trim)
            .filter(|f| !f.is_empty())
            .map(str::to_string)
            .collect();
        out.insert(
            id.to_string(),
            Exemption {
                fields,
                reason: cells[2].to_string(),
            },
        );
    }
    out
}

// ---------------------------------------------------------------------------
// Comparison helpers
// ---------------------------------------------------------------------------

/// Whitespace-insensitive form used for SQL text (reference `compact`).
fn compact(sql: &str) -> String {
    sql.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn diff_sql(diffs: &mut Vec<String>, field: &str, expected: &str, actual: &str) {
    let want = compact(expected);
    let got = compact(actual);
    if want != got {
        diffs.push(format!(
            "{field}: expected {want:?}\n           actual   {got:?}"
        ));
    }
}

fn diff_exact<T: PartialEq + std::fmt::Debug + ?Sized>(
    diffs: &mut Vec<String>,
    field: &str,
    expected: &T,
    actual: &T,
) {
    if expected != actual {
        diffs.push(format!("{field}: expected {expected:?}, actual {actual:?}"));
    }
}

fn diff_confidence(diffs: &mut Vec<String>, expected: &Value, actual: &str) {
    if let Some(want) = expected.as_str()
        && want != actual
    {
        diffs.push(format!("confidence: expected {want:?}, actual {actual:?}"));
    }
}

fn missing(field: &str, case: &str) -> String {
    format!("case {case}: input.{field} is missing or has the wrong type")
}

fn check_json(diffs: &mut Vec<String>, field: &str, expected: &Value, actual: &Value) {
    if expected != actual {
        diffs.push(format!(
            "{field}: expected {}\n           actual   {}",
            pretty(expected),
            pretty(actual)
        ));
    }
}

fn pretty(value: &Value) -> String {
    serde_json::to_string(value).unwrap_or_else(|_| "<unprintable>".to_string())
}

fn contains_keys(diffs: &mut Vec<String>, expected: &Value, actual: &[String]) {
    if let Some(arr) = expected.as_array() {
        for key in arr {
            if let Some(key) = key.as_str()
                && !actual.iter().any(|k| k == key)
            {
                diffs.push(format!(
                    "message_keys: expected to contain {key:?}, actual {actual:?}"
                ));
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Dispatch
// ---------------------------------------------------------------------------

fn evaluate(case: &Case) -> Result<Vec<String>, String> {
    match case.kind.as_str() {
        "xml" => xml_case(case),
        "annotation" => annotation_case(case),
        "ibatis" => ibatis_case(case),
        "params" => params_case(case),
        "dialect" => dialect_case(case),
        "perf" => perf_case(case),
        "gen" => gen_case(case),
        "log" => log_case(case),
        "wrapper" => wrapper_case(case),
        other => Err(format!("case {}: unknown kind {other:?}", case.id)),
    }
}

fn xml_confidence(value: xml::Confidence) -> &'static str {
    match value {
        xml::Confidence::Exact => "exact",
        xml::Confidence::Partial => "partial",
        xml::Confidence::Unresolved => "unresolved",
    }
}

fn xml_case(case: &Case) -> Result<Vec<String>, String> {
    let statement = case
        .input
        .get("statement")
        .and_then(Value::as_str)
        .ok_or_else(|| missing("statement", &case.id))?;
    let parameters = case.input.get("params").cloned().unwrap_or(Value::Null);
    // C-54: a case may name the dialect it asks for; absent is the default
    // statement, which is what every older case meant.
    let database_id = case.input.get("database_id").and_then(Value::as_str);
    let output = if let Some(docs) = case.input.get("docs").and_then(Value::as_array) {
        let mut owned: Vec<(String, String)> = Vec::new();
        for entry in docs {
            let pair = entry
                .as_array()
                .filter(|p| p.len() == 2)
                .ok_or_else(|| format!("case {}: docs entries must be [path, xml]", case.id))?;
            let path = pair[0].as_str().unwrap_or_default().to_string();
            let text = pair[1].as_str().unwrap_or_default().to_string();
            owned.push((path, text));
        }
        let refs: Vec<(&str, &str)> = owned
            .iter()
            .map(|(p, x)| (p.as_str(), x.as_str()))
            .collect();
        let (set, _issues) = xml::MapperSet::load(&refs);
        set.render_for(statement, database_id, &parameters)
    } else {
        let text = case
            .input
            .get("xml")
            .and_then(Value::as_str)
            .ok_or_else(|| missing("xml", &case.id))?;
        xml::render_statement_for(text, statement, database_id, &parameters)
    };

    let mut diffs = Vec::new();
    if let Some(expected) = case.expect.get("sql") {
        diff_sql(
            &mut diffs,
            "sql",
            expected.as_str().unwrap_or_default(),
            &output.sql,
        );
    }
    if let Some(expected) = case.expect.get("confidence") {
        diff_confidence(&mut diffs, expected, xml_confidence(output.confidence));
    }
    if let Some(expected) = case.expect.get("params") {
        check_json(&mut diffs, "params", expected, &json!(output.params));
    }
    if let Some(expected) = case.expect.get("keys_contains") {
        contains_keys(&mut diffs, expected, &output.message_keys);
    }
    if case.expect.get("keys_empty") == Some(&Value::Bool(true)) && !output.message_keys.is_empty()
    {
        diffs.push(format!(
            "message_keys: expected empty, actual {:?}",
            output.message_keys
        ));
    }
    Ok(diffs)
}

fn annotation_case(case: &Case) -> Result<Vec<String>, String> {
    let java = case
        .input
        .get("java")
        .and_then(Value::as_str)
        .ok_or_else(|| missing("java", &case.id))?;
    let statements = annotation::parse_annotations(java);
    if let Some(expected) = case.expect.get("count") {
        let mut diffs = Vec::new();
        check_json(&mut diffs, "count", expected, &json!(statements.len()));
        return Ok(diffs);
    }
    let statement = if let Some(method) = case.input.get("method").and_then(Value::as_str) {
        statements
            .iter()
            .find(|s| s.method_name.as_deref() == Some(method))
            .ok_or_else(|| format!("case {}: no annotation for method {method:?}", case.id))?
    } else {
        let index = case.input.get("index").and_then(Value::as_u64).unwrap_or(0) as usize;
        statements
            .get(index)
            .ok_or_else(|| format!("case {}: no annotation at index {index}", case.id))?
    };

    let mut diffs = Vec::new();
    if let Some(expected) = case.expect.get("kind") {
        diff_exact(
            &mut diffs,
            "kind",
            expected.as_str().unwrap_or_default(),
            statement.kind.as_str(),
        );
    }
    if let Some(expected) = case.expect.get("is_script") {
        diff_exact(
            &mut diffs,
            "is_script",
            &expected.as_bool().unwrap_or(false),
            &statement.is_script,
        );
    }
    if let Some(expected) = case.expect.get("method_line") {
        check_json(
            &mut diffs,
            "method_line",
            expected,
            &json!(statement.method_line),
        );
    }
    let parameters = case.input.get("params").cloned().unwrap_or(Value::Null);
    // The Java source goes in so a Wrapper fragment keyed by the method's own
    // parameter name still reaches `${ew.…}` (C-41); every other parameter is
    // passed through untouched.
    let output = sources::render_annotation_in(java, statement, &parameters);
    if let Some(expected) = case.expect.get("sql") {
        diff_sql(
            &mut diffs,
            "sql",
            expected.as_str().unwrap_or_default(),
            &output.sql,
        );
    }
    if let Some(expected) = case.expect.get("confidence") {
        diff_confidence(&mut diffs, expected, xml_confidence(output.confidence));
    }
    if let Some(expected) = case.expect.get("keys_contains") {
        contains_keys(&mut diffs, expected, &output.message_keys);
    }
    Ok(diffs)
}

fn ibatis_case(case: &Case) -> Result<Vec<String>, String> {
    let text = case
        .input
        .get("xml")
        .and_then(Value::as_str)
        .ok_or_else(|| missing("xml", &case.id))?;
    let statement = case
        .input
        .get("statement")
        .and_then(Value::as_str)
        .ok_or_else(|| missing("statement", &case.id))?;
    let parameters = case.input.get("params").cloned().unwrap_or(Value::Null);
    // C-09: `select_key: true` renders the `<selectKey>` sub-statement instead
    // of the host — the one query the host render never contains.
    let output = if case.input.get("select_key").and_then(Value::as_bool) == Some(true) {
        match ibatis::render_select_key(text, statement, &parameters) {
            Some(output) => output,
            None => {
                return Ok(vec![format!(
                    "select_key: case {} expects a <selectKey>, the statement has none",
                    case.id
                )]);
            }
        }
    } else {
        ibatis::render(text, statement, &parameters)
    };

    let mut diffs = Vec::new();
    if let Some(expected) = case.expect.get("sql") {
        diff_sql(
            &mut diffs,
            "sql",
            expected.as_str().unwrap_or_default(),
            &output.sql,
        );
    }
    if let Some(expected) = case.expect.get("confidence") {
        diff_confidence(&mut diffs, expected, xml_confidence(output.confidence));
    }
    if let Some(expected) = case.expect.get("params") {
        check_json(&mut diffs, "params", expected, &json!(output.params));
    }
    if let Some(expected) = case.expect.get("keys_contains") {
        contains_keys(&mut diffs, expected, &output.message_keys);
    }
    Ok(diffs)
}

fn params_case(case: &Case) -> Result<Vec<String>, String> {
    let sql = case
        .input
        .get("sql")
        .and_then(Value::as_str)
        .ok_or_else(|| missing("sql", &case.id))?;
    let dialect_name = case
        .input
        .get("dialect")
        .and_then(Value::as_str)
        .ok_or_else(|| missing("dialect", &case.id))?;
    let profile = dialect::by_name(dialect_name)
        .ok_or_else(|| format!("case {}: unknown dialect {dialect_name:?}", case.id))?;
    let values: Vec<Value> = case
        .input
        .get("params")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let bound = params::bind(sql, &values, profile);

    let mut diffs = Vec::new();
    if let Some(expected) = case.expect.get("sql") {
        // `bind` keeps the caller's text; an exact comparison is meaningful.
        diff_exact(
            &mut diffs,
            "sql",
            expected.as_str().unwrap_or_default(),
            &bound.sql,
        );
    }
    if let Some(expected) = case.expect.get("confidence") {
        let actual = match bound.confidence {
            params::Confidence::Exact => "exact",
            params::Confidence::Partial => "partial",
            params::Confidence::Unresolved => "unresolved",
        };
        diff_confidence(&mut diffs, expected, actual);
    }
    if let Some(expected) = case.expect.get("params") {
        check_json(&mut diffs, "params", expected, &json!(bound.params));
    }
    if let Some(expected) = case.expect.get("keys_contains") {
        contains_keys(&mut diffs, expected, &bound.message_keys);
    }
    Ok(diffs)
}

fn string_array(input: &Value) -> Option<Vec<String>> {
    input.as_array().map(|items| {
        items
            .iter()
            .map(|v| v.as_str().unwrap_or_default().to_string())
            .collect()
    })
}

fn dialect_case(case: &Case) -> Result<Vec<String>, String> {
    let dialect_name = case
        .input
        .get("dialect")
        .and_then(Value::as_str)
        .ok_or_else(|| missing("dialect", &case.id))?;
    let expected = case
        .expect
        .get("result")
        .cloned()
        .ok_or_else(|| format!("case {}: expect.result is required", case.id))?;
    let operation = case
        .input
        .get("op")
        .and_then(Value::as_str)
        .ok_or_else(|| missing("op", &case.id))?;

    let actual = match operation {
        "exists" => json!(dialect::by_name(dialect_name).is_some()),
        _ => {
            let profile = dialect::by_name(dialect_name)
                .ok_or_else(|| format!("case {}: unknown dialect {dialect_name:?}", case.id))?;
            match operation {
                "limit" => {
                    let limit = case
                        .input
                        .get("limit")
                        .and_then(Value::as_u64)
                        .ok_or_else(|| missing("limit", &case.id))?;
                    let offset = case.input.get("offset").and_then(Value::as_u64);
                    json!(profile.render_limit(limit, offset))
                }
                "quote_identifier" => {
                    let ident = case
                        .input
                        .get("ident")
                        .and_then(Value::as_str)
                        .ok_or_else(|| missing("ident", &case.id))?;
                    json!(profile.quote_identifier(ident))
                }
                "quote_if_keyword" => {
                    let ident = case
                        .input
                        .get("ident")
                        .and_then(Value::as_str)
                        .ok_or_else(|| missing("ident", &case.id))?;
                    json!(profile.quote_if_keyword(ident))
                }
                "quote_if_needed" => {
                    let ident = case
                        .input
                        .get("ident")
                        .and_then(Value::as_str)
                        .ok_or_else(|| missing("ident", &case.id))?;
                    let source = match case
                        .input
                        .get("source")
                        .and_then(Value::as_str)
                        .unwrap_or("entity")
                    {
                        "catalog" => dialect::IdentifierCaseSource::Catalog,
                        "entity" => dialect::IdentifierCaseSource::Entity,
                        other => {
                            return Err(format!("case {}: unknown source {other:?}", case.id));
                        }
                    };
                    json!(profile.quote_if_needed(ident, source))
                }
                "upsert" => {
                    let key = case
                        .input
                        .get("conflict_key")
                        .and_then(Value::as_str)
                        .ok_or_else(|| missing("conflict_key", &case.id))?;
                    let columns =
                        string_array(case.input.get("update_columns").unwrap_or(&Value::Null))
                            .unwrap_or_default();
                    let refs: Vec<&str> = columns.iter().map(String::as_str).collect();
                    json!(profile.render_upsert(key, &refs))
                }
                "upsert_statement" => {
                    let table = case
                        .input
                        .get("table")
                        .and_then(Value::as_str)
                        .ok_or_else(|| missing("table", &case.id))?;
                    let key = case
                        .input
                        .get("conflict_key")
                        .and_then(Value::as_str)
                        .ok_or_else(|| missing("conflict_key", &case.id))?;
                    let columns = string_array(case.input.get("columns").unwrap_or(&Value::Null))
                        .unwrap_or_default();
                    let refs: Vec<&str> = columns.iter().map(String::as_str).collect();
                    json!(profile.render_upsert_statement(table, &refs, key))
                }
                "identity_wrap" => {
                    let table = case
                        .input
                        .get("table")
                        .and_then(Value::as_str)
                        .ok_or_else(|| missing("table", &case.id))?;
                    let sql = case
                        .input
                        .get("sql")
                        .and_then(Value::as_str)
                        .ok_or_else(|| missing("sql", &case.id))?;
                    json!(profile.render_identity_wrapper(table, sql))
                }
                other => return Err(format!("case {}: unknown op {other:?}", case.id)),
            }
        }
    };

    let mut diffs = Vec::new();
    check_json(&mut diffs, "result", &expected, &actual);
    Ok(diffs)
}

fn severity_str(value: perf::Severity) -> &'static str {
    match value {
        perf::Severity::Error => "error",
        perf::Severity::Warn => "warn",
        perf::Severity::Info => "info",
    }
}

fn perf_case(case: &Case) -> Result<Vec<String>, String> {
    let sql = case
        .input
        .get("sql")
        .and_then(Value::as_str)
        .ok_or_else(|| missing("sql", &case.id))?;
    let dialect_name = case
        .input
        .get("dialect")
        .and_then(Value::as_str)
        .ok_or_else(|| missing("dialect", &case.id))?;
    let findings = perf::analyze(sql, dialect_name);

    let mut diffs = Vec::new();
    let rule_ids: Vec<String> = findings.iter().map(|f| f.rule_id.clone()).collect();
    if let Some(expected) = case.expect.get("rule_ids") {
        check_json(&mut diffs, "rule_ids", expected, &json!(rule_ids));
    }
    if let Some(expected) = case.expect.get("rule_ids_contains")
        && let Some(arr) = expected.as_array()
    {
        for rule in arr {
            let rule = rule.as_str().unwrap_or_default();
            if !rule_ids.iter().any(|r| r == rule) {
                diffs.push(format!(
                    "rule_ids: expected to contain {rule:?}, actual {rule_ids:?}"
                ));
            }
        }
    }
    if let Some(expected) = case.expect.get("rule_ids_absent")
        && let Some(arr) = expected.as_array()
    {
        for rule in arr {
            let rule = rule.as_str().unwrap_or_default();
            if rule_ids.iter().any(|r| r == rule) {
                diffs.push(format!("rule_ids: expected NOT to contain {rule:?}"));
            }
        }
    }
    if let Some(expected) = case.expect.get("severities")
        && let Some(map) = expected.as_object()
    {
        for (rule, want) in map {
            match findings.iter().find(|f| &f.rule_id == rule) {
                Some(f) => {
                    let actual = severity_str(f.severity);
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
    Ok(diffs)
}

// ---------------------------------------------------------------------------
// Generators
// ---------------------------------------------------------------------------

fn table_spec(value: &Value) -> Result<r#gen::TableSpec, String> {
    let name = value
        .get("name")
        .and_then(Value::as_str)
        .ok_or_else(|| "table.name is missing".to_string())?;
    let mut spec = r#gen::TableSpec::new(name, Vec::new());
    if let Some(schema) = value.get("schema").and_then(Value::as_str) {
        spec = spec.with_schema(schema);
    }
    let columns = value
        .get("columns")
        .and_then(Value::as_array)
        .ok_or_else(|| "table.columns is missing".to_string())?;
    for column in columns {
        let column_name = column
            .get("name")
            .and_then(Value::as_str)
            .ok_or_else(|| "column.name is missing".to_string())?;
        let mut entry = r#gen::ColumnSpec::new(column_name);
        if column.get("primary_key").and_then(Value::as_bool) == Some(true) {
            entry = entry.primary_key();
        }
        if column.get("auto_increment").and_then(Value::as_bool) == Some(true) {
            entry = entry.auto_increment();
        }
        spec.columns.push(entry);
    }
    Ok(spec)
}

/// [`r#gen::CrudOptions`] from an optional `input.options` object.
///
/// `logic_delete` / `version_column` take `"auto"` (the default), `"off"`, or a
/// column name, so a case can pin the C-22 families without spelling out the
/// serde shape: `{"logic_delete": "is_removed", "deleted_value": "'Y'"}`.
fn crud_options(value: Option<&Value>) -> Result<r#gen::CrudOptions, String> {
    let mut options = r#gen::CrudOptions::default();
    let Some(value) = value else {
        return Ok(options);
    };
    if value.is_null() {
        return Ok(options);
    }
    if !value.is_object() {
        return Err("input.options must be an object".to_string());
    }
    for (field, pick) in [
        ("logic_delete", &mut options.logic_delete),
        ("version_column", &mut options.version_column),
    ] {
        let Some(raw) = value.get(field).and_then(Value::as_str) else {
            continue;
        };
        *pick = match raw.to_ascii_lowercase().as_str() {
            "auto" => r#gen::ColumnPick::Auto,
            "off" | "none" => r#gen::ColumnPick::Off,
            _ => r#gen::ColumnPick::Named(raw.to_string()),
        };
    }
    if let Some(raw) = value.get("deleted_value").and_then(Value::as_str) {
        options.deleted_value = raw.to_string();
    }
    if let Some(raw) = value.get("alive_value").and_then(Value::as_str) {
        options.alive_value = raw.to_string();
    }
    if let Some(raw) = value.get("select_all").and_then(Value::as_bool) {
        options.select_all = raw;
    }
    Ok(options)
}

fn gen_failure(error: &r#gen::GenError) -> Value {
    match error {
        r#gen::GenError::NoPrimaryKey => json!("gen.error.no_primary_key"),
        r#gen::GenError::NoColumns => json!("gen.error.no_columns"),
        r#gen::GenError::EmptySql => json!("gen.error.empty_sql"),
        r#gen::GenError::UnknownDialect(_) => json!("gen.error.unknown_dialect"),
        r#gen::GenError::Unresolved { message_key, .. } => json!(message_key),
    }
}

fn gen_confidence(value: r#gen::Confidence) -> &'static str {
    match value {
        r#gen::Confidence::Exact => "exact",
        r#gen::Confidence::Partial => "partial",
        r#gen::Confidence::Unresolved => "unresolved",
    }
}

/// CRUD statements may be pinned either as a whole array (exact) or as a list
/// of `{"kind": …, "sql": …, "params": …}` entries matched by kind.
fn check_statements(diffs: &mut Vec<String>, expected: &Value, actual: &[r#gen::CrudStatement]) {
    let Some(items) = expected.as_array() else {
        return;
    };
    let by_kind = items.iter().all(|item| item.get("kind").is_some());
    if !by_kind {
        check_json(diffs, "statements", expected, &json!(actual));
        return;
    }
    for want in items {
        let kind = want.get("kind").and_then(Value::as_str).unwrap_or_default();
        let Some(found) = actual.iter().find(|s| {
            serde_json::to_value(s.kind)
                .ok()
                .and_then(|v| v.as_str().map(str::to_string))
                .as_deref()
                == Some(kind)
        }) else {
            diffs.push(format!("statements[{kind}]: statement not generated"));
            continue;
        };
        if let Some(sql) = want.get("sql") {
            diff_sql(
                diffs,
                &format!("statements[{kind}].sql"),
                sql.as_str().unwrap_or_default(),
                &found.sql,
            );
        }
        if let Some(params) = want.get("params") {
            check_json(
                diffs,
                &format!("statements[{kind}].params"),
                params,
                &json!(found.params),
            );
        }
    }
}

fn gen_case(case: &Case) -> Result<Vec<String>, String> {
    let operation = case
        .input
        .get("op")
        .and_then(Value::as_str)
        .ok_or_else(|| missing("op", &case.id))?;
    let mut diffs = Vec::new();

    match operation {
        "crud" | "crud_batch" => {
            let table = case
                .input
                .get("table")
                .ok_or_else(|| format!("case {}: input.table is required", case.id))?;
            let spec = table_spec(table)?;
            let dialect_name = case
                .input
                .get("dialect")
                .and_then(Value::as_str)
                .ok_or_else(|| missing("dialect", &case.id))?;
            let options = crud_options(case.input.get("options"))?;
            let rows = case
                .input
                .get("batch_rows")
                .and_then(Value::as_u64)
                .unwrap_or(2) as usize;
            let result = r#gen::crud_batch_with(&spec, dialect_name, rows, &options);
            match result {
                Ok(statements) => {
                    if let Some(expected) = case.expect.get("statements") {
                        check_statements(&mut diffs, expected, &statements);
                    } else if let Some(expected) = case.expect.get("statement_count") {
                        check_json(
                            &mut diffs,
                            "statement_count",
                            expected,
                            &json!(statements.len()),
                        );
                    }
                }
                Err(error) => {
                    if let Some(expected) = case.expect.get("error") {
                        check_json(&mut diffs, "error", expected, &gen_failure(&error));
                    } else {
                        diffs.push(format!("unexpected generator error: {error}"));
                    }
                }
            }
        }
        "java" => {
            let sql = case
                .input
                .get("sql")
                .and_then(Value::as_str)
                .ok_or_else(|| missing("sql", &case.id))?;
            let entity = case
                .input
                .get("entity")
                .and_then(Value::as_str)
                .unwrap_or_default();
            match r#gen::to_mybatis_plus_java(sql, entity) {
                Ok(code) => {
                    if let Some(expected) = case.expect.get("confidence") {
                        diff_confidence(&mut diffs, expected, gen_confidence(code.confidence));
                    }
                    if let Some(expected) = case.expect.get("code") {
                        check_json(&mut diffs, "code", expected, &json!(code.code));
                    }
                    if let Some(expected) = case.expect.get("params") {
                        check_json(&mut diffs, "params", expected, &json!(code.params));
                    }
                    if let Some(expected) = case.expect.get("unresolved_key") {
                        let keys: Vec<String> = code
                            .unresolved
                            .iter()
                            .map(|u| u.message_key.clone())
                            .collect();
                        contains_keys(&mut diffs, expected, &keys);
                    }
                }
                Err(error) => {
                    check_json(
                        &mut diffs,
                        "error",
                        &case.expect["error"],
                        &gen_failure(&error),
                    );
                }
            }
        }
        "rollback" => {
            let sql = case
                .input
                .get("sql")
                .and_then(Value::as_str)
                .ok_or_else(|| missing("sql", &case.id))?;
            let table = case
                .input
                .get("table")
                .ok_or_else(|| format!("case {}: input.table is required", case.id))?;
            let spec = table_spec(table)?;
            let dialect_name = case
                .input
                .get("dialect")
                .and_then(Value::as_str)
                .ok_or_else(|| missing("dialect", &case.id))?;
            match r#gen::rollback_plan(sql, &spec, dialect_name) {
                Ok(plan) => {
                    for field in ["statements", "before_image_columns", "primary_key"] {
                        if let Some(expected) = case.expect.get(field) {
                            let actual = match field {
                                "statements" => json!(plan.statements),
                                "before_image_columns" => json!(plan.before_image_columns),
                                _ => json!(plan.primary_key),
                            };
                            check_json(&mut diffs, field, expected, &actual);
                        }
                    }
                    if let Some(expected) = case.expect.get("forward_where") {
                        check_json(
                            &mut diffs,
                            "forward_where",
                            expected,
                            &json!(plan.forward_where),
                        );
                    }
                    if let Some(expected) = case.expect.get("confidence") {
                        diff_confidence(&mut diffs, expected, gen_confidence(plan.confidence));
                    }
                }
                Err(error) => {
                    check_json(
                        &mut diffs,
                        "error",
                        &case.expect["error"],
                        &gen_failure(&error),
                    );
                }
            }
        }
        other => return Err(format!("case {}: unknown gen op {other:?}", case.id)),
    }

    Ok(diffs)
}

// ---------------------------------------------------------------------------
// Log analysis
// ---------------------------------------------------------------------------

fn log_family(value: log::Family) -> &'static str {
    value.as_str()
}

fn log_class(value: log::EntryClass) -> &'static str {
    match value {
        log::EntryClass::Select => "select",
        log::EntryClass::Insert => "insert",
        log::EntryClass::Update => "update",
        log::EntryClass::Delete => "delete",
        log::EntryClass::Ddl => "ddl",
        log::EntryClass::Other => "other",
        log::EntryClass::Error => "error",
    }
}

fn log_confidence(value: log::Confidence) -> &'static str {
    match value {
        log::Confidence::Exact => "exact",
        log::Confidence::Partial => "partial",
        log::Confidence::Unresolved => "unresolved",
    }
}

fn log_case(case: &Case) -> Result<Vec<String>, String> {
    let text = case
        .input
        .get("text")
        .and_then(Value::as_str)
        .ok_or_else(|| missing("text", &case.id))?;
    let options: log::ParseOptions = match case.input.get("options") {
        Some(value) => serde_json::from_value(value.clone())
            .map_err(|e| format!("case {}: invalid options: {e}", case.id))?,
        None => log::ParseOptions::default(),
    };
    let parsed = log::parse_with_sources(text, &options);
    let analysis = parsed.analysis;

    let mut diffs = Vec::new();
    for (field, actual) in [
        ("entry_count", analysis.entries.len()),
        ("duplicate_count", analysis.duplicates.len()),
        ("n_plus_one_count", analysis.n_plus_one.len()),
        ("slow_count", analysis.slow.len()),
        ("errors_count", analysis.errors.len()),
        ("unparsed_count", analysis.unparsed_lines.len()),
    ] {
        if let Some(expected) = case.expect.get(field) {
            check_json(&mut diffs, field, expected, &json!(actual));
        }
    }

    if let Some(entries) = case.expect.get("entries").and_then(Value::as_array) {
        for want in entries {
            let index = want.get("index").and_then(Value::as_u64).unwrap_or(0) as usize;
            let Some(entry) = analysis.entries.get(index) else {
                diffs.push(format!(
                    "entries[{index}]: missing (only {} entries)",
                    analysis.entries.len()
                ));
                continue;
            };
            if let Some(v) = want.get("family") {
                diff_exact(
                    &mut diffs,
                    "family",
                    v.as_str().unwrap_or_default(),
                    log_family(entry.family),
                );
            }
            if let Some(v) = want.get("class") {
                diff_exact(
                    &mut diffs,
                    "class",
                    v.as_str().unwrap_or_default(),
                    log_class(entry.class),
                );
            }
            if let Some(v) = want.get("confidence") {
                diff_confidence(&mut diffs, v, log_confidence(entry.confidence));
            }
            if let Some(v) = want.get("sql") {
                diff_sql(
                    &mut diffs,
                    "sql",
                    v.as_str().unwrap_or_default(),
                    &entry.sql,
                );
            }
            if let Some(v) = want.get("raw_sql") {
                diff_sql(
                    &mut diffs,
                    "raw_sql",
                    v.as_str().unwrap_or_default(),
                    &entry.raw_sql,
                );
            }
            if let Some(v) = want.get("params_count") {
                check_json(&mut diffs, "params_count", v, &json!(entry.params.len()));
            }
            if let Some(v) = want.get("params") {
                check_json(&mut diffs, "params", v, &json!(entry.params));
            }
            if let Some(v) = want.get("affected_rows") {
                check_json(&mut diffs, "affected_rows", v, &json!(entry.affected_rows));
            }
            if let Some(v) = want.get("result_rows") {
                check_json(&mut diffs, "result_rows", v, &json!(entry.result_rows));
            }
            if let Some(v) = want.get("duration_ms") {
                check_json(&mut diffs, "duration_ms", v, &json!(entry.duration_ms));
            }
            // Provenance read off the row itself: the logback `--- [thread]`
            // bracket and an MDC pair in the prefix.
            if let Some(v) = want.get("thread") {
                let actual = parsed
                    .sources
                    .get(entry.line_no)
                    .and_then(|source| source.thread.clone());
                check_json(&mut diffs, "thread", v, &json!(actual));
            }
            if let Some(v) = want.get("request_id") {
                let actual = parsed
                    .sources
                    .get(entry.line_no)
                    .and_then(|source| source.request_id.clone());
                check_json(&mut diffs, "request_id", v, &json!(actual));
            }
            if let Some(v) = want.get("keys_contains") {
                contains_keys(&mut diffs, v, &entry.message_keys);
            }
        }
    }

    if let Some(want) = case.expect.get("duplicates") {
        let actual = json!(analysis.duplicates);
        if let Some(expected_count) = want.get("count") {
            if let Some(first) = analysis.duplicates.first() {
                check_json(
                    &mut diffs,
                    "duplicates[0].count",
                    expected_count,
                    &json!(first.count),
                );
            } else {
                diffs.push("duplicates: expected a group, found none".to_string());
            }
        }
        if let Some(expected) = want.get("first") {
            let first = analysis.duplicates.first().map(|g| {
                json!({
                    "sql": g.sql,
                    "params": g.params,
                    "count": g.count,
                })
            });
            check_json(
                &mut diffs,
                "duplicates[0]",
                expected,
                &first.unwrap_or(Value::Null),
            );
        }
        if want.get("none") == Some(&Value::Bool(true)) && !analysis.duplicates.is_empty() {
            diffs.push(format!("duplicates: expected none, actual {actual}"));
        }
    }

    if let Some(want) = case.expect.get("n_plus_one") {
        if let Some(first) = analysis.n_plus_one.first() {
            if let Some(expected) = want.get("count") {
                check_json(
                    &mut diffs,
                    "n_plus_one[0].count",
                    expected,
                    &json!(first.count),
                );
            }
            if let Some(expected) = want.get("template") {
                check_json(
                    &mut diffs,
                    "n_plus_one[0].template",
                    expected,
                    &json!(first.template),
                );
            }
        } else if want.get("count").is_some() {
            diffs.push("n_plus_one: expected a group, found none".to_string());
        }
    }

    if let Some(want) = case.expect.get("unparsed")
        && let Some(expected) = want.get("keys")
    {
        let keys: Vec<String> = analysis
            .unparsed_lines
            .iter()
            .map(|u| u.message_key.clone())
            .collect();
        check_json(&mut diffs, "unparsed.keys", expected, &json!(keys));
    }

    Ok(diffs)
}

// ---------------------------------------------------------------------------
// Wrapper chains
// ---------------------------------------------------------------------------

/// One entity projection as a case writes it: the same object
/// `sqlv_render_sql(kind = "wrapper")` takes under `entity`, plus the two
/// annotation-derived facts (`@TableLogic` / `@Version`) that the MCP call has
/// no project to read and therefore does not carry.
///
/// | key | meaning |
/// | --- | --- |
/// | `class` | the entity class name, as the chain's lambdas spell it |
/// | `table` | the table name (required) |
/// | `columns` | field → column, required, at least one entry |
/// | `logicDelete` | the `@TableLogic` column, if the entity has one |
/// | `version` | the `@Version` column, if the entity has one |
/// | `logicDeleteValue` | the literal it compares against (`0`) |
fn wrapper_entity(value: &Value, case: &Case) -> Result<EntityColumns, String> {
    let object = value
        .as_object()
        .ok_or_else(|| format!("case {}: entity must be a JSON object", case.id))?;
    let table = object
        .get("table")
        .and_then(Value::as_str)
        .map(str::trim)
        .unwrap_or_default();
    if table.is_empty() {
        return Err(format!("case {}: entity.table is missing", case.id));
    }
    let class = object
        .get("class")
        .and_then(Value::as_str)
        .unwrap_or_default();
    let mapping = object
        .get("columns")
        .and_then(Value::as_object)
        .ok_or_else(|| format!("case {}: entity.columns must be a JSON object", case.id))?;
    if mapping.is_empty() {
        return Err(format!("case {}: entity.columns maps no field", case.id));
    }
    let mut columns = EntityColumns::new(class, table);
    for (field, column) in mapping {
        let Some(column) = column.as_str().filter(|column| !column.trim().is_empty()) else {
            return Err(format!(
                "case {}: entity.columns[{field:?}] must be a non-empty string",
                case.id
            ));
        };
        columns = columns.with_column(field, column, "");
    }
    columns.intercepts = EntityIntercepts {
        version: object
            .get("version")
            .and_then(Value::as_str)
            .map(str::to_string),
        logic_delete: object
            .get("logicDelete")
            .and_then(Value::as_str)
            .map(str::to_string),
        logic_delete_value: object
            .get("logicDeleteValue")
            .and_then(Value::as_str)
            .unwrap_or("0")
            .to_string(),
    };
    Ok(columns)
}

/// The wrapper chain a `kind = "wrapper"` case renders.
///
/// Most cases write the chain directly as `input.text`. C-44 cases instead write
/// the **Java document** (`input.java`) and a caret, so the chain is read by
/// [`sources::wrapper_chain_at`] — the same call the IDE preview makes — and the
/// same-file helper expansion (`bbf30cc`) is exercised end to end. `caret` is
/// either a byte offset or a substring of `java` whose first occurrence is used.
fn wrapper_chain_text(input: &Value, id: &str) -> Result<String, String> {
    if let Some(java) = input.get("java").and_then(Value::as_str) {
        let caret = match input.get("caret") {
            Some(Value::Number(number)) => number.as_u64().map(|n| n as usize),
            Some(Value::String(marker)) => {
                let offset = java.find(marker.as_str()).ok_or_else(|| {
                    format!("case {id}: caret marker {marker:?} is not in `java`")
                })?;
                Some(offset)
            }
            None => None,
            Some(other) => {
                return Err(format!(
                    "case {id}: `caret` must be a byte offset or a substring, got {other}"
                ));
            }
        };
        let caret = caret.ok_or_else(|| format!("case {id}: `caret` is required with `java`"))?;
        return sources::wrapper_chain_at(java, caret)
            .ok_or_else(|| format!("case {id}: no wrapper chain at caret {caret}"));
    }
    input
        .get("text")
        .and_then(Value::as_str)
        .map(str::to_string)
        .ok_or_else(|| missing("text", id))
}

/// `kind = "wrapper"`: a wrapper chain rendered by
/// [`sources::wrapper_render_detailed`] — the same call behind
/// `sqlv_render_sql(kind = "wrapper")` and behind the IDE preview.
///
/// Input:
///
/// - `text` — the chain (`new LambdaQueryWrapper<User>().eq(...)`);
/// - `entity` — the projection, see [`wrapper_entity`];
/// - `related` — the same object shape, once per entity the chain joins to /
///   unions to / selects from, since a joined column has no mapping otherwise;
/// - `dialect` — default `mysql`.
///
/// `expect` may pin:
///
/// - `sql` (whitespace-insensitive), `confidence`, `keys_contains`,
///   `keys_empty` — the shared render contract the MCP surface returns;
/// - `params` — the preview's parameter rows, i.e. one `#name` per `?` in
///   statement order (the detailed render keeps them; the `RenderOutput`
///   projection drops them, so the corpus reads the richer call);
/// - `notes_contains` — substrings, at least one note each;
/// - `unsupported` — the exact list of methods the chain recorded as unrendered.
fn wrapper_case(case: &Case) -> Result<Vec<String>, String> {
    let text = wrapper_chain_text(&case.input, &case.id)?;
    let entity = case
        .input
        .get("entity")
        .ok_or_else(|| missing("entity", &case.id))?;
    let mut columns = wrapper_entity(entity, case)?;
    if let Some(related) = case.input.get("related").and_then(Value::as_array) {
        for entry in related {
            columns = columns.with_related(wrapper_entity(entry, case)?);
        }
    }
    let dialect_name = case
        .input
        .get("dialect")
        .and_then(Value::as_str)
        .unwrap_or("mysql");
    let dialect = dialect::by_name(dialect_name)
        .or_else(|| {
            dialect::all()
                .iter()
                .find(|known| known.name.eq_ignore_ascii_case(dialect_name))
        })
        .ok_or_else(|| format!("case {}: unknown dialect {dialect_name:?}", case.id))?;
    // Every mapping above was declared by the case, so nothing is derived and
    // nothing downgrades for a guessed column.
    let rendered = sources::wrapper_render_detailed(&text, &columns, false, dialect);
    let output = &rendered.output;

    let mut diffs = Vec::new();
    if let Some(expected) = case.expect.get("sql") {
        diff_sql(
            &mut diffs,
            "sql",
            expected.as_str().unwrap_or_default(),
            &output.sql,
        );
    }
    if let Some(expected) = case.expect.get("confidence") {
        diff_confidence(&mut diffs, expected, xml_confidence(output.confidence));
    }
    if let Some(expected) = case.expect.get("params") {
        check_json(&mut diffs, "params", expected, &json!(rendered.params));
    }
    if let Some(expected) = case.expect.get("keys_contains") {
        contains_keys(&mut diffs, expected, &output.message_keys);
    }
    if case.expect.get("keys_empty") == Some(&Value::Bool(true)) && !output.message_keys.is_empty()
    {
        diffs.push(format!(
            "message_keys: expected empty, actual {:?}",
            output.message_keys
        ));
    }
    if let Some(expected) = case.expect.get("notes_contains").and_then(Value::as_array) {
        let details: Vec<&str> = output
            .notes
            .iter()
            .map(|note| note.detail.as_str())
            .collect();
        for needle in expected {
            let needle = needle.as_str().unwrap_or_default();
            if !details.iter().any(|detail| detail.contains(needle)) {
                diffs.push(format!(
                    "notes: expected a note containing {needle:?}, actual {details:?}"
                ));
            }
        }
    }
    if let Some(expected) = case.expect.get("unsupported") {
        check_json(
            &mut diffs,
            "unsupported",
            expected,
            &json!(rendered.chain.unsupported),
        );
    }
    Ok(diffs)
}

// ---------------------------------------------------------------------------
// The test
// ---------------------------------------------------------------------------

#[test]
fn cases_parity() {
    let cases = load_cases();
    assert!(
        cases.len() >= 100,
        "cases.jsonl must hold at least 100 cases, found {}",
        cases.len()
    );

    let exempt = load_whitelist();
    let known: std::collections::BTreeSet<String> = cases.iter().map(|c| c.id.clone()).collect();
    for case in &cases {
        assert!(
            case.known_defect.is_none() || !exempt.contains_key(&case.id),
            "case {} carries both `known_defect` and a whitelist entry: the first says the \
             port is wrong, the second that the difference is accepted — pick one",
            case.id
        );
    }
    for id in exempt.keys() {
        assert!(
            known.contains(id),
            "whitelist.md mentions unknown case {id:?}"
        );
    }

    let mut passed = 0usize;
    let mut whitelisted = 0usize;
    let mut known_defects = 0usize;
    let mut failures: Vec<String> = Vec::new();
    let mut kind_counts: BTreeMap<String, usize> = BTreeMap::new();

    for case in &cases {
        *kind_counts.entry(case.kind.clone()).or_insert(0) += 1;
        let diffs = match evaluate(case) {
            Ok(diffs) => diffs,
            Err(message) => {
                failures.push(format!("{} (line {}): {message}", case.id, case.line));
                continue;
            }
        };

        match exempt.get(&case.id) {
            Some(entry) => {
                if diffs.is_empty() {
                    failures.push(format!(
                        "{}: whitelist entry is stale — the case now passes; remove it from cases/whitelist.md",
                        case.id
                    ));
                    continue;
                }
                let mut unexpected: Vec<String> = Vec::new();
                for diff in &diffs {
                    let field = diff.split(':').next().unwrap_or("");
                    if entry.fields.iter().any(|f| f == field || f == "all") {
                        continue;
                    }
                    unexpected.push(diff.clone());
                }
                if unexpected.is_empty() {
                    whitelisted += 1;
                    eprintln!(
                        "whitelisted {} ({}): {}",
                        case.id,
                        entry.fields.join(","),
                        entry.reason
                    );
                } else {
                    failures.push(format!(
                        "{} (line {}): un-whitelisted differences:\n    {}",
                        case.id,
                        case.line,
                        unexpected.join("\n    ")
                    ));
                }
            }
            None if case.known_defect.is_some() => {
                // The expectation is the reference behaviour and stays as
                // written; only "a rule the reference does not report" is
                // excused, and only while it is still wrong.
                if diffs.is_empty() {
                    failures.push(format!(
                        "{}: known_defect entry is stale — the implementation now matches \
                         the reference; remove the marker",
                        case.id
                    ));
                    continue;
                }
                let defect = case
                    .known_defect
                    .as_ref()
                    .expect("checked by the guard arm");
                let (excused, unexpected): (Vec<String>, Vec<String>) = diffs
                    .into_iter()
                    .partition(|diff| diff.split(':').next() == Some(KNOWN_DEFECT_EXCUSABLE));
                if excused.is_empty() {
                    failures.push(format!(
                        "{} (line {}): un-excused differences under `known_defect`:\n    {}",
                        case.id,
                        case.line,
                        unexpected.join("\n    ")
                    ));
                    continue;
                }
                known_defects += 1;
                eprintln!(
                    "known_defects {} (lane {}): {}: {}",
                    case.id, defect.lane, KNOWN_DEFECT_EXCUSABLE, defect.reason
                );
            }
            None => {
                if diffs.is_empty() {
                    passed += 1;
                } else {
                    failures.push(format!(
                        "{} (line {}):\n    {}",
                        case.id,
                        case.line,
                        diffs.join("\n    ")
                    ));
                }
            }
        }
    }

    let mut kinds = String::new();
    for (kind, count) in &kind_counts {
        kinds.push_str(&format!(" {kind}={count}"));
    }
    println!(
        "cases: {}, passed: {}, whitelisted: {}, known_defects: {}, failed: {}{}",
        cases.len(),
        passed,
        whitelisted,
        known_defects,
        failures.len(),
        format_args!(" | kinds:{kinds}")
    );

    assert!(
        failures.is_empty(),
        "{} parity case(s) failed:\n\n{}",
        failures.len(),
        failures.join("\n\n")
    );
}

/// Guard: a whitelist must not become a dumping ground. The task requires the
/// mechanism to be exercised, not merely present.
#[test]
fn whitelist_is_exercised_and_documented() {
    let exempt = load_whitelist();
    assert!(
        exempt.len() >= 5,
        "expected at least 5 documented differences to prove the whitelist works, found {}",
        exempt.len()
    );
    for (id, entry) in &exempt {
        assert!(
            !entry.reason.trim().is_empty(),
            "whitelist entry {id} has no reason"
        );
    }
}

/// Guard: case ids are unique and each kind has coverage.
#[test]
fn case_inventory_is_sane() {
    let cases = load_cases();
    let mut seen = std::collections::BTreeSet::new();
    for case in &cases {
        assert!(
            seen.insert(case.id.clone()),
            "duplicate case id {:?}",
            case.id
        );
    }
    let mut counts: BTreeMap<&str, usize> = BTreeMap::new();
    for case in &cases {
        *counts.entry(case.kind.as_str()).or_insert(0) += 1;
    }
    for kind in [
        "xml",
        "annotation",
        "ibatis",
        "params",
        "dialect",
        "perf",
        "gen",
        "log",
        "wrapper",
    ] {
        assert!(
            counts.get(kind).copied().unwrap_or(0) > 0,
            "no cases for kind {kind:?}"
        );
    }
}
