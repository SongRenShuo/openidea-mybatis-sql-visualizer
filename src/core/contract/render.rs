//! U1 render result projection (`contracts/render-result.schema.json`).
//!
//! Pure logic: reads [`RenderOutput`] (and the caller's optional context) and
//! returns the contract shape. No `host::`, no PSI, no I/O, no hidden state:
//! the same input always produces the same bytes.

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::core::perf::{Finding, Severity};
use crate::core::xml::{Confidence, RenderOutput};

/// Render confidence (three levels): every placeholder/condition resolved.
pub const EXACT: &str = "exact";
/// Render confidence: SQL was produced, but with unresolved parameters or
/// warnings (usable but incomplete).
pub const PARTIAL: &str = "partial";
/// Render confidence: no SQL could be produced (`sql == null` hard invariant).
pub const UNRESOLVED: &str = "unresolved";

/// Warning family: performance rule hit (`ruleId` required).
pub const KIND_PERF: &str = "perf";
/// Warning family: render-process diagnostic (the port's `Note`s).
pub const KIND_RENDER: &str = "render";

/// Lower-case severities (the contract's wire values).
pub const SEVERITY_ERROR: &str = "error";
pub const SEVERITY_WARN: &str = "warn";
pub const SEVERITY_INFO: &str = "info";

/// The one registered U1 failure code (`contracts/vocabulary.json` →
/// `errorCodes`: `render_unresolved`).
pub const ERROR_CODE_RENDER_UNRESOLVED: &str = "render_unresolved";

/// The message key the contract registers for [`ERROR_CODE_RENDER_UNRESOLVED`]
/// (`panel.banner.renderFailed`, an IntelliJ-side key). The port has no text
/// under it, so it is only the fallback for an `unresolved` result with no
/// `Note` at all; whenever the render carried a note, `error.messageKey` is
/// that note's existing port key (which the port's i18n table does translate).
pub const ERROR_MESSAGE_KEY_FALLBACK: &str = "panel.banner.renderFailed";

/// One parameter entry (`$defs.renderParam`).
///
/// The port only ever produces the "determined value" form (`{value}`), so
/// `value` is always written — including as `null` for a bound SQL NULL (a
/// fact, not an absence; the schema's `anyOf` requires `source` or `value` to
/// be present). `source` / `hint` / `unresolved` stay so the shape stays the
/// contract's, and `type` is omitted because the port lost the type annotation
/// ("未知就不写").
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RenderParam {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub source: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub hint: Option<String>,
    pub value: Option<String>,
    #[serde(rename = "type", skip_serializing_if = "Option::is_none")]
    pub value_type: Option<String>,
    #[serde(default, skip_serializing_if = "is_false")]
    pub unresolved: bool,
}

/// One warning (`$defs.warning`), fixed shape.
///
/// `args` is always written (an empty array when the key takes no arguments —
/// never `null`). For this port's keys it is always empty: the render note
/// keys and the `perf.*` keys have no `{0}` placeholders, and neither
/// `Note::detail` nor `Finding::detail` is a MessageFormat argument (they are
/// context — the note detail goes to `notes[]`, the finding detail stays a
/// structured host value).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Warning {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub rule_id: Option<String>,
    pub severity: String,
    pub message_key: String,
    pub args: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub line: Option<i64>,
    pub kind: String,
}

/// Failure model (`$defs.error`, same shape as the MCP failure envelope).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ErrorView {
    pub code: String,
    pub message_key: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
}

/// The unified render result (U1).
///
/// Serialization rules follow the schema's defaults: arrays are always
/// written (`[]`, never `null`); optional scalars are omitted when absent
/// (`skip_serializing_if`); `sql` and `dialectConfidence` are always written
/// because `null` there is a fact (`unresolved` / "no dialect evidence").
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RenderResult {
    pub ok: bool,
    pub render_confidence: String,
    /// Always written; `null` exactly when `renderConfidence == unresolved`.
    pub sql: Option<String>,
    pub params: Vec<RenderParam>,
    pub warnings: Vec<Warning>,
    pub notes: Vec<String>,
    /// Derived: `warnings[].messageKey` de-duplicated in first-seen order.
    pub message_keys: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub dialect: Option<String>,
    /// Always written, `null`: the port has no dialect-decision model, so
    /// there is no evidence on this second axis. It never stands in for
    /// `renderConfidence` (which is required and always present).
    pub dialect_confidence: Option<String>,
    pub has_dollar_raw_segments: bool,
    pub dollar_raw_count: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub table_name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<ErrorView>,
}

/// Optional context the port's `RenderOutput` does not itself carry.
///
/// Everything here is optional: with `RenderContext::default()` the adapter
/// still produces a complete, schema-valid result (`dialect` / `tableName`
/// omitted, no perf warnings).
#[derive(Debug, Clone, Default)]
pub struct RenderContext<'a> {
    /// The dialect the render was judged against / formatted for (contract
    /// `dialect`); `None` = omit.
    pub dialect: Option<&'a str>,
    /// The statement's target table, when the caller knows it (contract
    /// `tableName`); `None` = omit.
    pub table_name: Option<&'a str>,
    /// Performance findings from [`crate::core::perf::analyze`] for the
    /// rendered SQL; projected to `kind: "perf"` warnings, in order.
    pub perf_findings: &'a [Finding],
}

impl<'a> RenderContext<'a> {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn with_dialect(mut self, dialect: &'a str) -> Self {
        self.dialect = Some(dialect);
        self
    }

    pub fn with_table_name(mut self, table_name: &'a str) -> Self {
        self.table_name = Some(table_name);
        self
    }

    pub fn with_perf_findings(mut self, findings: &'a [Finding]) -> Self {
        self.perf_findings = findings;
        self
    }
}

/// Projects a [`RenderOutput`] onto the U1 contract result.
///
/// Named `_from_xml` because `RenderOutput` is the shared output of the XML /
/// annotation / iBatis / wrapper chains; the projection itself is the same for
/// all of them (the chain-specific facts — e.g. the `${}` boolean vs count —
/// are already on the output).
///
/// ## `renderConfidence` derivation (downgrade only, never upgrade)
///
/// | condition | result |
/// | --- | --- |
/// | `sql` blank, or the render already says `unresolved` | `unresolved` (`sql = null`, `ok = false`, `error` set) |
/// | `partial`, or the render carries notes (warnings), | `partial` |
/// | otherwise | `exact` |
///
/// `exact` + notes is downgraded to `partial`: a note is a "there is
/// something to say" claim, and the contract's `partial` is exactly "SQL was
/// produced with warnings". Perf findings do **not** downgrade it (upstream
/// parity: a perf hit is advice about the SQL, not a restoration failure).
pub fn render_result_from_xml(out: &RenderOutput, ctx: &RenderContext<'_>) -> RenderResult {
    // 1) sql / renderConfidence (downgrade only).
    let sql_blank = out.sql.trim().is_empty();
    let render_confidence = if sql_blank || out.confidence == Confidence::Unresolved {
        UNRESOLVED
    } else if out.confidence == Confidence::Partial || !out.notes.is_empty() {
        PARTIAL
    } else {
        EXACT
    };
    let sql = if render_confidence == UNRESOLVED {
        None
    } else {
        Some(out.sql.clone())
    };

    // 2) warnings: render family (the notes) first, perf findings after —
    //    the panel's reading order, fixed so diffs are stable.
    let mut warnings: Vec<Warning> = Vec::with_capacity(out.notes.len() + ctx.perf_findings.len());
    for note in &out.notes {
        warnings.push(Warning {
            rule_id: None,
            // The port's `Note` has no severity; render notes are the
            // "usable but incomplete / reason" family, mapped to `warn` (the
            // failure itself is `ok:false` + `error`, not a severity).
            severity: SEVERITY_WARN.to_string(),
            message_key: note.message_key.clone(),
            // Port render keys have no `{0}` placeholders; `Note.detail` is
            // free-text context, not an i18n argument (see module docs).
            args: Vec::new(),
            // Notes carry no line number; missing = not line-bound.
            line: None,
            kind: KIND_RENDER.to_string(),
        });
    }
    for finding in ctx.perf_findings {
        warnings.push(Warning {
            rule_id: Some(finding.rule_id.clone()),
            severity: severity_token(finding.severity).to_string(),
            message_key: finding.message_key.clone(),
            // The port's `perf.*` keys are registered with zero placeholders
            // and `Finding.detail` is structured JSON, not MessageFormat
            // arguments — args stays empty rather than being fabricated.
            args: Vec::new(),
            // `Finding.range` is a byte range, not a line: omitted, not
            // guessed (a `-1` would claim "line unknown" which the finding
            // never said).
            line: None,
            kind: KIND_PERF.to_string(),
        });
    }

    // 3) messageKeys: derived = warnings[].messageKey de-duplicated, order kept.
    let mut message_keys: Vec<String> = Vec::with_capacity(warnings.len());
    for warning in &warnings {
        if !message_keys.contains(&warning.message_key) {
            message_keys.push(warning.message_key.clone());
        }
    }

    // 4) notes: free text. The port's `Note` is key+detail: the key goes to
    //    `warnings[]`, the detail is unlocalised free-text context (never in
    //    `messageKeys`), which is what the contract's `notes[]` carries.
    let notes: Vec<String> = out
        .notes
        .iter()
        .map(|note| note.detail.trim())
        .filter(|detail| !detail.is_empty())
        .map(str::to_string)
        .collect();

    // 5) params: determined values only; `value` is written even when null.
    let params: Vec<RenderParam> = out
        .params
        .iter()
        .map(|value| RenderParam {
            source: None,
            hint: None,
            value: param_value_text(value),
            value_type: None,
            unresolved: false,
        })
        .collect();

    // 6) error: present exactly when the render is unresolved.
    let error = if render_confidence == UNRESOLVED {
        let first = out.notes.first();
        let message_key = first
            .map(|note| note.message_key.trim())
            .filter(|key| !key.is_empty())
            .map(str::to_string)
            .unwrap_or_else(|| ERROR_MESSAGE_KEY_FALLBACK.to_string());
        let detail = first
            .map(|note| note.detail.trim())
            .filter(|detail| !detail.is_empty())
            .map(str::to_string)
            .unwrap_or_else(|| "sql is empty".to_string());
        Some(ErrorView {
            code: ERROR_CODE_RENDER_UNRESOLVED.to_string(),
            message_key,
            detail: Some(detail),
        })
    } else {
        None
    };

    RenderResult {
        ok: render_confidence != UNRESOLVED,
        render_confidence: render_confidence.to_string(),
        sql,
        params,
        warnings,
        notes,
        message_keys,
        dialect: non_empty(ctx.dialect),
        // The second axis: no dialect-decision evidence in this port, and the
        // field is still emitted (`null` = no evidence). Never merged into
        // `renderConfidence`.
        dialect_confidence: None,
        has_dollar_raw_segments: out.has_dollar_raw_segments,
        dollar_raw_count: out.dollar_raw_count,
        table_name: non_empty(ctx.table_name),
        error,
    }
}

/// [`render_result_from_xml`] serialized to a JSON string.
pub fn render_result_from_xml_json(out: &RenderOutput, ctx: &RenderContext<'_>) -> String {
    render_result_to_json(&render_result_from_xml(out, ctx))
}

/// Serializes a [`RenderResult`] to JSON (camelCase keys, absent optionals
/// omitted, arrays always present).
pub fn render_result_to_json(result: &RenderResult) -> String {
    serde_json::to_string(result).unwrap_or_default()
}

/// `${}` raw-segment **site count**, string-aware (the "bare-SQL chain" fact
/// for [`RenderOutput::dollar_raw_count`]).
///
/// Same scan as the reference's `countDollarRawSegments`: `${` inside a
/// single-quoted SQL literal (`''` is an escaped quote), inside a `--` line
/// comment or a `/* */` block comment is literal text and not counted; `\${`
/// (a backslash right before the `$`) is an escape and not counted.
///
/// Deliberately a separate fact from
/// [`RenderOutput::has_dollar_raw_segments`] (parse-phase token presence in
/// the XML / annotation chains); the contract forbids deriving one from the
/// other.
pub fn count_dollar_raw_sites(text: &str) -> usize {
    let bytes = text.as_bytes();
    let mut count = 0usize;
    let mut in_string = false;
    let mut i = 0usize;
    while i < bytes.len() {
        let c = bytes[i];
        if in_string {
            if c == b'\'' {
                if i + 1 < bytes.len() && bytes[i + 1] == b'\'' {
                    i += 2;
                    continue;
                }
                in_string = false;
            }
        } else if c == b'\'' {
            in_string = true;
        } else if c == b'-' && i + 1 < bytes.len() && bytes[i + 1] == b'-' {
            while i < bytes.len() && bytes[i] != b'\n' {
                i += 1;
            }
            continue;
        } else if c == b'/' && i + 1 < bytes.len() && bytes[i + 1] == b'*' {
            i += 2;
            while i + 1 < bytes.len() && !(bytes[i] == b'*' && bytes[i + 1] == b'/') {
                i += 1;
            }
            i += 1;
        } else if c == b'$' && i + 1 < bytes.len() && bytes[i + 1] == b'{' {
            if i == 0 || bytes[i - 1] != b'\\' {
                count += 1;
            }
            // Skip the `${` pair as one unit (the loop's own step lands after `{`).
            i += 1;
        }
        i += 1;
    }
    count
}

fn severity_token(severity: Severity) -> &'static str {
    // Explicit per-variant mapping (not `format!("{:?}").to_lowercase()`):
    // the wire values are fixed by the contract.
    match severity {
        Severity::Error => SEVERITY_ERROR,
        Severity::Warn => SEVERITY_WARN,
        Severity::Info => SEVERITY_INFO,
    }
}

/// A bound parameter value as contract text: strings bare, `null` as JSON
/// `null` (a bound SQL NULL is a value), everything else its JSON text — the
/// same rendering the port's workbench uses for parameter values.
fn param_value_text(value: &Value) -> Option<String> {
    match value {
        Value::String(text) => Some(text.clone()),
        Value::Null => None,
        other => Some(other.to_string()),
    }
}

fn non_empty(value: Option<&str>) -> Option<String> {
    value
        .map(str::trim)
        .filter(|text| !text.is_empty())
        .map(str::to_string)
}

fn is_false(value: &bool) -> bool {
    !*value
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::xml::{Note, render_statement};
    use serde_json::json;

    /// Every top-level property the schema allows (`additionalProperties:
    /// false`), copied from `contracts/render-result.schema.json` because the
    /// contract package is not vendored into this repo yet.
    const SCHEMA_TOP_LEVEL: &[&str] = &[
        "ok",
        "renderConfidence",
        "sql",
        "compactSql",
        "params",
        "warnings",
        "notes",
        "messageKeys",
        "dialect",
        "dialectConfidence",
        "dialectDecision",
        "hasDollarRawSegments",
        "dollarRawCount",
        "pagination",
        "tableName",
        "wrapperType",
        "stackDigest",
        "threadName",
        "historyFingerprintSeed",
        "error",
    ];

    const SCHEMA_WARNING_KEYS: &[&str] =
        &["ruleId", "severity", "messageKey", "args", "line", "kind"];
    const SCHEMA_PARAM_KEYS: &[&str] = &["source", "hint", "value", "type", "unresolved"];
    const SCHEMA_ERROR_KEYS: &[&str] = &["code", "messageKey", "detail"];

    fn synthetic(
        sql: &str,
        confidence: Confidence,
        notes: Vec<Note>,
        params: Vec<Value>,
        has_dollar_raw_segments: bool,
        dollar_raw_count: usize,
    ) -> RenderOutput {
        let mut message_keys: Vec<String> = Vec::new();
        for note in &notes {
            if !message_keys.contains(&note.message_key) {
                message_keys.push(note.message_key.clone());
            }
        }
        RenderOutput {
            sql: sql.to_string(),
            params,
            confidence,
            notes,
            message_keys,
            has_dollar_raw_segments,
            dollar_raw_count,
        }
    }

    fn note(key: &str, detail: &str) -> Note {
        Note {
            message_key: key.to_string(),
            detail: detail.to_string(),
        }
    }

    // ------------------------------------------------------------------
    // 1. exact / partial / unresolved
    // ------------------------------------------------------------------

    #[test]
    fn exact_render_projects_contract_fields() {
        let xml = r#"<mapper namespace="n"><select id="s">SELECT id, name FROM users WHERE id = #{id} AND status = #{status}</select></mapper>"#;
        let out = render_statement(xml, "s", &json!({"id": 7, "status": "A"}));
        assert_eq!(out.confidence, Confidence::Exact);

        let result = render_result_from_xml(&out, &RenderContext::default());
        assert!(result.ok);
        assert_eq!(result.render_confidence, EXACT);
        assert_eq!(
            result.sql.as_deref(),
            Some("SELECT id, name FROM users WHERE id = ? AND status = ?")
        );
        assert!(result.dialect_confidence.is_none());
        assert!(result.warnings.is_empty());
        assert!(result.message_keys.is_empty());
        assert!(result.notes.is_empty());
        assert!(result.error.is_none());
        assert!(!result.has_dollar_raw_segments);
        assert_eq!(result.dollar_raw_count, 0);
        assert_eq!(result.params.len(), 2);
        assert_eq!(result.params[0].value.as_deref(), Some("7"));
        assert_eq!(result.params[1].value.as_deref(), Some("A"));
        // The port lost the value type annotation: omitted, not guessed.
        assert!(result.params[0].value_type.is_none());
        assert!(!result.params[0].unresolved);

        let parsed = parse_json(&render_result_from_xml_json(
            &out,
            &RenderContext::default(),
        ));
        assert_eq!(parsed["ok"], json!(true));
        assert_eq!(parsed["renderConfidence"], json!("exact"));
        assert_eq!(
            parsed["sql"],
            json!("SELECT id, name FROM users WHERE id = ? AND status = ?")
        );
        assert_eq!(parsed["params"][0]["value"], json!("7"));
        // `dialectConfidence` is emitted with null even with no evidence.
        assert!(
            parsed
                .as_object()
                .unwrap()
                .contains_key("dialectConfidence")
        );
        assert_eq!(parsed["dialectConfidence"], Value::Null);
        assert!(parsed.get("error").is_none());
        assert!(parsed.get("dialect").is_none());
        assert!(parsed.get("tableName").is_none());
    }

    #[test]
    fn exact_with_a_null_param_keeps_value_null() {
        let out = synthetic(
            "SELECT ?",
            Confidence::Exact,
            Vec::new(),
            vec![Value::Null],
            false,
            0,
        );
        let result = render_result_from_xml(&out, &RenderContext::default());
        assert_eq!(result.params.len(), 1);
        // A bound SQL NULL is a determined value: `value: null`, key present.
        assert_eq!(result.params[0].value, None);
        let parsed = parse_json(&render_result_to_json(&result));
        assert!(
            parsed["params"][0]
                .as_object()
                .unwrap()
                .contains_key("value")
        );
        assert_eq!(parsed["params"][0]["value"], Value::Null);
    }

    #[test]
    fn partial_render_from_note_keeps_sql_and_emits_render_warning() {
        let xml = r#"<mapper namespace="n"><select id="s">SELECT id FROM users <include refid="missing"/></select></mapper>"#;
        let out = render_statement(xml, "s", &json!({}));
        assert_eq!(out.confidence, Confidence::Partial);
        assert_eq!(out.notes.len(), 1);
        assert_eq!(out.notes[0].message_key, "xml.include.not_found");

        let result = render_result_from_xml(&out, &RenderContext::default());
        assert!(result.ok);
        assert_eq!(result.render_confidence, PARTIAL);
        let sql = result.sql.as_deref().expect("partial keeps its SQL");
        assert!(sql.contains("SELECT id FROM users"), "{sql}");
        assert_eq!(result.warnings.len(), 1);
        let warning = &result.warnings[0];
        assert_eq!(warning.kind, KIND_RENDER);
        assert_eq!(warning.severity, SEVERITY_WARN);
        assert_eq!(warning.message_key, "xml.include.not_found");
        assert!(warning.args.is_empty());
        assert!(warning.rule_id.is_none());
        assert!(warning.line.is_none());
        // The note's free-text detail is carried in notes[], not in args.
        assert_eq!(result.notes, vec![out.notes[0].detail.clone()]);
        assert_eq!(
            result.message_keys,
            vec!["xml.include.not_found".to_string()]
        );
        assert!(result.error.is_none());
    }

    #[test]
    fn exact_render_with_notes_is_downgraded_to_partial() {
        // Downgrade-only rule: a render the port called exact but that carries
        // notes is `partial` at the contract boundary, never still `exact`.
        let out = synthetic(
            "SELECT 1",
            Confidence::Exact,
            vec![note("wrapper.render.note", "the chain has two groups")],
            Vec::new(),
            false,
            0,
        );
        let result = render_result_from_xml(&out, &RenderContext::default());
        assert_eq!(result.render_confidence, PARTIAL);
        assert!(result.ok);
        assert_eq!(result.notes, vec!["the chain has two groups".to_string()]);
        assert_eq!(result.warnings.len(), 1);
    }

    #[test]
    fn unresolved_render_emits_error_and_null_sql() {
        let xml = r#"<mapper namespace="n"><select id="s">SELECT 1</select></mapper>"#;
        let out = render_statement(xml, "missing_id", &json!({}));
        assert_eq!(out.confidence, Confidence::Unresolved);
        assert_eq!(
            out.message_keys,
            vec!["xml.statement.not_found".to_string()]
        );

        let result = render_result_from_xml(&out, &RenderContext::default());
        assert!(!result.ok);
        assert_eq!(result.render_confidence, UNRESOLVED);
        assert_eq!(result.sql, None);
        let error = result.error.as_ref().expect("unresolved carries error");
        assert_eq!(error.code, ERROR_CODE_RENDER_UNRESOLVED);
        // Port key (existing, translated in this repo) — not a blank banner.
        assert_eq!(error.message_key, "xml.statement.not_found");
        assert_eq!(error.detail.as_deref(), Some("missing_id"));
        // The failure reason is also a render warning, and messageKeys derives it.
        assert_eq!(result.warnings.len(), 1);
        assert_eq!(result.warnings[0].kind, KIND_RENDER);
        assert_eq!(result.warnings[0].message_key, "xml.statement.not_found");
        assert_eq!(
            result.message_keys,
            vec!["xml.statement.not_found".to_string()]
        );

        let parsed = parse_json(&render_result_to_json(&result));
        assert_eq!(parsed["ok"], json!(false));
        assert_eq!(parsed["renderConfidence"], json!("unresolved"));
        assert!(
            parsed.as_object().unwrap().contains_key("sql"),
            "sql must be present as null, not omitted"
        );
        assert_eq!(parsed["sql"], Value::Null);
        assert_eq!(parsed["error"]["code"], json!("render_unresolved"));
        assert_eq!(
            parsed["error"]["messageKey"],
            json!("xml.statement.not_found")
        );
    }

    #[test]
    fn blank_sql_is_unresolved_even_when_the_render_claims_exact() {
        let out = synthetic(
            "   \n  ",
            Confidence::Exact,
            Vec::new(),
            Vec::new(),
            false,
            0,
        );
        let result = render_result_from_xml(&out, &RenderContext::default());
        assert!(!result.ok);
        assert_eq!(result.render_confidence, UNRESOLVED);
        assert_eq!(result.sql, None);
        let error = result.error.as_ref().expect("error");
        assert_eq!(error.code, ERROR_CODE_RENDER_UNRESOLVED);
        assert_eq!(error.message_key, ERROR_MESSAGE_KEY_FALLBACK);
        assert_eq!(error.detail.as_deref(), Some("sql is empty"));
    }

    // ------------------------------------------------------------------
    // 2. `${}` facts (two sources, neither derived from the other)
    // ------------------------------------------------------------------

    #[test]
    fn xml_dollar_fact_is_parse_phase_and_count_stays_zero() {
        let xml = r#"<mapper namespace="n"><select id="s">SELECT * FROM ${tableName} WHERE id = #{id}</select></mapper>"#;
        let out = render_statement(xml, "s", &json!({"tableName": "users", "id": 1}));
        assert_eq!(out.confidence, Confidence::Exact);
        assert_eq!(out.sql, "SELECT * FROM users WHERE id = ?");
        assert!(out.has_dollar_raw_segments);
        // XML chain fills only the boolean; the count is a different fact.
        assert_eq!(out.dollar_raw_count, 0);

        let result = render_result_from_xml(&out, &RenderContext::default());
        assert!(result.has_dollar_raw_segments);
        assert_eq!(result.dollar_raw_count, 0);
        let parsed = parse_json(&render_result_to_json(&result));
        assert_eq!(parsed["hasDollarRawSegments"], json!(true));
        assert_eq!(parsed["dollarRawCount"], json!(0));
    }

    #[test]
    fn dollar_boolean_ignores_branch_truth_and_counts_string_literals() {
        // Disabled branch: `${raw}` never renders, but the parse-phase fact
        // still sees the token.
        let xml = r#"<mapper namespace="n"><select id="s">SELECT 1 <if test="flag != null">, ${raw}</if></select></mapper>"#;
        let out = render_statement(xml, "s", &json!({}));
        assert_eq!(out.confidence, Confidence::Exact);
        assert_eq!(out.sql, "SELECT 1");
        assert!(out.has_dollar_raw_segments);

        // `${}` inside a SQL string literal is still a token (not string-aware).
        let xml = r#"<mapper namespace="n"><select id="s">SELECT '${v}' FROM t</select></mapper>"#;
        let out = render_statement(xml, "s", &json!({"v": "x"}));
        assert_eq!(out.sql, "SELECT 'x' FROM t");
        assert!(out.has_dollar_raw_segments);
    }

    #[test]
    fn escaped_dollar_is_not_a_raw_segment() {
        let xml = r#"<mapper namespace="n"><select id="s">SELECT '\${v}' FROM t</select></mapper>"#;
        let out = render_statement(xml, "s", &json!({}));
        assert!(!out.has_dollar_raw_segments);
        assert_eq!(out.dollar_raw_count, 0);
    }

    #[test]
    fn bare_sql_count_and_xml_boolean_are_independent_facts() {
        // Bare-SQL form: count filled, boolean not derived from it.
        let out = synthetic(
            "SELECT * FROM t WHERE a = '${lit}' AND b = ${raw}",
            Confidence::Exact,
            Vec::new(),
            Vec::new(),
            false,
            3,
        );
        let result = render_result_from_xml(&out, &RenderContext::default());
        assert!(!result.has_dollar_raw_segments);
        assert_eq!(result.dollar_raw_count, 3);
        let parsed = parse_json(&render_result_to_json(&result));
        assert_eq!(parsed["hasDollarRawSegments"], json!(false));
        assert_eq!(parsed["dollarRawCount"], json!(3));

        // XML form: boolean filled, count stays 0 (never derived as 1).
        let xml = r#"<mapper namespace="n"><select id="s">SELECT * FROM ${t}</select></mapper>"#;
        let out = render_statement(xml, "s", &json!({"t": "users"}));
        let result = render_result_from_xml(&out, &RenderContext::default());
        assert!(result.has_dollar_raw_segments);
        assert_eq!(result.dollar_raw_count, 0);
    }

    #[test]
    fn count_dollar_raw_sites_is_string_and_comment_aware() {
        assert_eq!(count_dollar_raw_sites("SELECT * FROM t"), 0);
        assert_eq!(
            count_dollar_raw_sites("SELECT * FROM ${t} WHERE a = '${lit}' AND b = ${b}"),
            2
        );
        // The escaped `''` quote stays in the literal (`${no}` ignored); the
        // `--` comment hides `${c}`; `${yes}` and `${d}` are sites.
        assert_eq!(
            count_dollar_raw_sites("SELECT 'it''s ${no}' WHERE x = ${yes} -- ${c}\n AND y = ${d}"),
            2
        );
        assert_eq!(
            count_dollar_raw_sites("SELECT 1 -- ${comment}\n/* ${block} */ WHERE a = ${x}"),
            1
        );
        assert_eq!(
            count_dollar_raw_sites("WHERE a = \\${escaped} AND b = ${real}"),
            1
        );
    }

    #[test]
    fn ibatis_dollar_facts_fill_both_fields_from_ibatis_sources() {
        let xml = r#"<sqlMap namespace="User"><select id="byTable">SELECT * FROM $table$ WHERE id = #id#</select></sqlMap>"#;
        let out = crate::core::ibatis::render(xml, "byTable", &json!({"table": "users", "id": 1}));
        assert_eq!(out.confidence, Confidence::Exact);
        assert!(out.has_dollar_raw_segments);
        assert_eq!(out.dollar_raw_count, 1);

        // A `$x$` site whose value is null renders nothing: it does not set
        // the boolean but still counts as a site.
        let out = crate::core::ibatis::render(xml, "byTable", &json!({"table": null, "id": 1}));
        assert!(!out.has_dollar_raw_segments);
        assert_eq!(out.dollar_raw_count, 1);
    }

    // ------------------------------------------------------------------
    // 3. warnings / args / messageKeys
    // ------------------------------------------------------------------

    #[test]
    fn perf_findings_become_perf_warnings_with_empty_args_and_keep_confidence() {
        let xml = r#"<mapper namespace="n"><select id="s">SELECT * FROM users</select></mapper>"#;
        let out = render_statement(xml, "s", &json!({}));
        let findings = crate::core::perf::analyze("DELETE FROM users", "mysql");
        let missing_where = findings
            .iter()
            .find(|finding| finding.rule_id == "missing_where")
            .expect("missing_where finding for DELETE without WHERE");

        let ctx = RenderContext::new().with_perf_findings(&findings);
        let result = render_result_from_xml(&out, &ctx);
        // A perf finding is advice about the SQL, not a restoration failure:
        // it never downgrades renderConfidence.
        assert_eq!(result.render_confidence, EXACT);
        assert!(result.ok);
        assert!(result.notes.is_empty());

        let perf_warnings: Vec<&Warning> = result
            .warnings
            .iter()
            .filter(|warning| warning.kind == KIND_PERF)
            .collect();
        assert_eq!(perf_warnings.len(), findings.len());
        let warning = perf_warnings
            .iter()
            .find(|warning| warning.rule_id.as_deref() == Some("missing_where"))
            .expect("missing_where warning");
        assert_eq!(warning.severity, SEVERITY_ERROR);
        assert_eq!(warning.message_key, missing_where.message_key);
        assert!(
            warning.args.is_empty(),
            "port perf keys have zero placeholders; detail is not an i18n arg"
        );
        assert!(
            warning.line.is_none(),
            "Finding.range is a byte range; a line is not fabricated"
        );
    }

    #[test]
    fn message_keys_is_the_deduplicated_warning_keys_in_order() {
        let out = synthetic(
            "SELECT 1 FROM t",
            Confidence::Partial,
            vec![
                note("xml.foreach.empty", "ids"),
                note("xml.foreach.empty", "tags"),
                note("wrapper.render.note", "two groups"),
            ],
            Vec::new(),
            false,
            0,
        );
        let findings = crate::core::perf::analyze("SELECT * FROM t", "mysql");
        let ctx = RenderContext::new().with_perf_findings(&findings);
        let result = render_result_from_xml(&out, &ctx);

        // warnings: render family first (duplicates kept — distinct details),
        // perf family after.
        let kinds: Vec<&str> = result.warnings.iter().map(|w| w.kind.as_str()).collect();
        assert_eq!(kinds[..3], [KIND_RENDER, KIND_RENDER, KIND_RENDER]);
        assert!(kinds[3..].iter().all(|kind| *kind == KIND_PERF));
        assert_eq!(
            result.warnings[0].message_key, result.warnings[1].message_key,
            "two notes sharing a key are two warnings"
        );

        // messageKeys: warnings[].messageKey de-duplicated, first-seen order.
        let mut expected: Vec<String> = Vec::new();
        for warning in &result.warnings {
            if !expected.contains(&warning.message_key) {
                expected.push(warning.message_key.clone());
            }
        }
        assert_eq!(result.message_keys, expected);
        assert_eq!(
            result.message_keys[..2],
            [
                "xml.foreach.empty".to_string(),
                "wrapper.render.note".to_string()
            ]
        );
        let mut unique = result.message_keys.clone();
        let key_count = result.message_keys.len();
        unique.sort();
        unique.dedup();
        assert_eq!(unique.len(), key_count, "messageKeys must be unique");
    }

    // ------------------------------------------------------------------
    // 4. the second axis + optional fields
    // ------------------------------------------------------------------

    #[test]
    fn dialect_confidence_is_always_null_and_dialect_fields_are_optional() {
        let out = synthetic(
            "SELECT 1",
            Confidence::Exact,
            Vec::new(),
            Vec::new(),
            false,
            0,
        );
        let ctx = RenderContext::new()
            .with_dialect("MySQL")
            .with_table_name("sys_user");
        let result = render_result_from_xml(&out, &ctx);
        assert_eq!(result.dialect.as_deref(), Some("MySQL"));
        assert_eq!(result.table_name.as_deref(), Some("sys_user"));
        assert!(result.dialect_confidence.is_none());

        let parsed = parse_json(&render_result_to_json(&result));
        assert!(
            parsed
                .as_object()
                .unwrap()
                .contains_key("dialectConfidence")
        );
        assert_eq!(parsed["dialectConfidence"], Value::Null);
        assert_eq!(parsed["renderConfidence"], json!("exact"));
        assert_eq!(parsed["dialect"], json!("MySQL"));
        assert_eq!(parsed["tableName"], json!("sys_user"));

        // Without context the optional fields are omitted, never null.
        let bare = parse_json(&render_result_from_xml_json(
            &out,
            &RenderContext::default(),
        ));
        assert!(bare.get("dialect").is_none());
        assert!(bare.get("tableName").is_none());
    }

    // ------------------------------------------------------------------
    // 5. shape + invariants (what JSON Schema cannot say, and key sets)
    // ------------------------------------------------------------------

    #[test]
    fn every_emitted_key_is_in_the_schema_and_invariants_hold() {
        let exact_out = render_statement(
            r#"<mapper namespace="n"><select id="s">SELECT id, name FROM users WHERE id = #{id}</select></mapper>"#,
            "s",
            &json!({"id": 3}),
        );
        let partial_out = render_statement(
            r#"<mapper namespace="n"><select id="s">SELECT id FROM users <include refid="missing"/></select></mapper>"#,
            "s",
            &json!({}),
        );
        let unresolved_out = render_statement(
            r#"<mapper namespace="n"><select id="s">SELECT 1</select></mapper>"#,
            "nope",
            &json!({}),
        );
        let findings = crate::core::perf::analyze("SELECT * FROM users", "mysql");
        let ctx = RenderContext::new()
            .with_dialect("MySQL")
            .with_table_name("users")
            .with_perf_findings(&findings);

        let results = [
            ("exact", render_result_from_xml(&exact_out, &ctx)),
            ("partial", render_result_from_xml(&partial_out, &ctx)),
            ("unresolved", render_result_from_xml(&unresolved_out, &ctx)),
        ];
        for (name, result) in &results {
            let parsed = parse_json(&render_result_to_json(result));
            let object = parsed.as_object().expect("JSON object");
            // Key sets: everything emitted is a schema property.
            for key in object.keys() {
                assert!(
                    SCHEMA_TOP_LEVEL.contains(&key.as_str()),
                    "{name}: key {key} is not in the schema"
                );
            }
            // Required fields are always present.
            for required in [
                "ok",
                "renderConfidence",
                "sql",
                "params",
                "warnings",
                "notes",
                "messageKeys",
                "hasDollarRawSegments",
                "dollarRawCount",
            ] {
                assert!(object.contains_key(required), "{name}: missing {required}");
            }
            // Arrays are arrays, never null.
            for array_key in ["params", "warnings", "notes", "messageKeys"] {
                assert!(
                    parsed[array_key].is_array(),
                    "{name}: {array_key} must be an array"
                );
            }
            for warning in parsed["warnings"].as_array().expect("warnings") {
                let warning_obj = warning.as_object().expect("warning object");
                for key in warning_obj.keys() {
                    assert!(
                        SCHEMA_WARNING_KEYS.contains(&key.as_str()),
                        "{name}: warning key {key} not in schema"
                    );
                }
                for required in ["severity", "messageKey", "args", "kind"] {
                    assert!(
                        warning_obj.contains_key(required),
                        "{name}: warning lacks {required}"
                    );
                }
                assert!(
                    warning["args"].is_array(),
                    "{name}: warning args must be an array"
                );
                if warning["kind"] == json!("perf") {
                    assert!(
                        warning_obj.contains_key("ruleId"),
                        "{name}: perf warning must carry ruleId"
                    );
                }
            }
            for param in parsed["params"].as_array().expect("params") {
                for key in param.as_object().expect("param object").keys() {
                    assert!(
                        SCHEMA_PARAM_KEYS.contains(&key.as_str()),
                        "{name}: param key {key} not in schema"
                    );
                }
            }
            if let Some(error) = parsed.get("error") {
                for key in error.as_object().expect("error object").keys() {
                    assert!(
                        SCHEMA_ERROR_KEYS.contains(&key.as_str()),
                        "{name}: error key {key} not in schema"
                    );
                }
            }

            // Invariant 1: unresolved ⇒ sql == null.
            if result.render_confidence == UNRESOLVED {
                assert_eq!(
                    parsed["sql"],
                    Value::Null,
                    "{name}: unresolved must be sql null"
                );
                assert!(
                    object.contains_key("sql"),
                    "{name}: sql key must exist as null"
                );
            } else {
                let sql = parsed["sql"]
                    .as_str()
                    .unwrap_or_else(|| panic!("{name}: sql string"));
                assert!(
                    !sql.trim().is_empty(),
                    "{name}: non-unresolved needs non-empty sql"
                );
            }
            // Invariant 2/3: ok false ⇔ unresolved + error + sql null;
            // ok true ⇒ exact|partial + no error key.
            assert_eq!(result.ok, result.render_confidence != UNRESOLVED);
            if !result.ok {
                assert_eq!(parsed["renderConfidence"], json!("unresolved"));
                assert_eq!(parsed["sql"], Value::Null);
                assert!(
                    parsed.get("error").is_some(),
                    "{name}: ok:false needs error"
                );
            } else {
                assert!(
                    parsed["renderConfidence"] == json!("exact")
                        || parsed["renderConfidence"] == json!("partial"),
                    "{name}: ok:true must not be unresolved"
                );
                assert!(
                    parsed.get("error").is_none(),
                    "{name}: ok:true must not carry error"
                );
            }
            // Invariant 4 shape: renderConfidence is always present, so
            // dialectConfidence can never replace it.
            assert!(
                object.contains_key("renderConfidence"),
                "{name}: renderConfidence must always be present"
            );
            assert!(object.contains_key("dialectConfidence"));
            assert_eq!(parsed["dialectConfidence"], Value::Null);
            // Derived messageKeys ≡ warnings[].messageKey de-duplicated.
            let mut expected: Vec<&str> = Vec::new();
            for warning in result.warnings.iter() {
                if !expected.contains(&warning.message_key.as_str()) {
                    expected.push(warning.message_key.as_str());
                }
            }
            let actual: Vec<&str> = result.message_keys.iter().map(String::as_str).collect();
            assert_eq!(
                actual, expected,
                "{name}: messageKeys must equal dedup(warnings)"
            );
        }
    }

    #[test]
    fn same_input_projects_to_the_same_bytes() {
        let out = render_statement(
            r#"<mapper namespace="n"><select id="s">SELECT id FROM users WHERE id = #{id}</select></mapper>"#,
            "s",
            &json!({"id": 1}),
        );
        let ctx = RenderContext::new().with_dialect("MySQL");
        assert_eq!(
            render_result_from_xml_json(&out, &ctx),
            render_result_from_xml_json(&out, &ctx)
        );
    }

    /// Prints the three scenario samples the python Draft 2020-12 validation
    /// run checks (`contracts/render-result.schema.json`). Nothing is written
    /// into the repository; run with `--nocapture` and read the `SAMPLE `
    /// lines.
    #[test]
    fn print_samples_for_schema_validation() {
        let findings = crate::core::perf::analyze("SELECT * FROM users", "mysql");
        let ctx = RenderContext::new()
            .with_dialect("MySQL")
            .with_table_name("users")
            .with_perf_findings(&findings);
        let exact_out = render_statement(
            r#"<mapper namespace="n"><select id="s">SELECT id, name FROM users WHERE id = #{id}</select></mapper>"#,
            "s",
            &json!({"id": 3}),
        );
        let partial_out = render_statement(
            r#"<mapper namespace="n"><select id="s">SELECT id FROM users <include refid="missing"/> WHERE id = #{id}</select></mapper>"#,
            "s",
            &json!({"id": 3}),
        );
        let unresolved_out = render_statement(
            r#"<mapper namespace="n"><select id="s">SELECT 1</select></mapper>"#,
            "nope",
            &json!({}),
        );
        println!(
            "SAMPLE exact {}",
            render_result_from_xml_json(&exact_out, &ctx)
        );
        println!(
            "SAMPLE partial {}",
            render_result_from_xml_json(&partial_out, &ctx)
        );
        println!(
            "SAMPLE unresolved {}",
            render_result_from_xml_json(&unresolved_out, &ctx)
        );
    }

    fn parse_json(text: &str) -> Value {
        serde_json::from_str(text).expect("contract JSON must parse")
    }
}
