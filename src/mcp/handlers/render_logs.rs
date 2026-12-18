//! `sqlv_render_logs`: parse caller-supplied log text into statements.
//!
//! Nothing is read from the IDE console (the platform exposes no console API);
//! the caller passes the text. The output is the core `LogAnalysis` unchanged,
//! except for the entry cap: `options.max_entries` (default 2000, 1..=20000)
//! truncates `data.entries` and then the envelope carries `truncated: true`
//! plus `total_entries`, so an agent can see it is looking at a prefix instead
//! of silently believing the text held 2000 statements. The duplicate / N+1 /
//! slow / error summaries are unchanged; `confidence` is computed from the
//! whole text, never from the truncated prefix.
//!
//! The envelope confidence summarises the whole analysis:
//! - `unresolved` when no entry carried SQL (error-only or empty result);
//! - `partial` when any entry is partial/unresolved or a line stayed unparsed;
//! - `exact` when every entry is exact and nothing was left unparsed.

use serde::Deserialize;
use serde_json::{Value, json};

use crate::core::log::{Confidence as LogConfidence, LogAnalysis, ParseOptions, parse};
use crate::mcp::contract::{invalid, parse_args, success, success_with};

/// Default cap for `data.entries`; a runaway 8 MB console paste answers with
/// the first 2000 statements instead of the whole text.
const DEFAULT_MAX_ENTRIES: usize = 2000;
/// Hard ceiling for `options.max_entries`.
const MAX_ENTRIES_LIMIT: usize = 20_000;

#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct OptionsArg {
    #[serde(default)]
    max_entries: Option<usize>,
    #[serde(default)]
    slow_threshold_ms: Option<f64>,
    #[serde(default)]
    n_plus_one_threshold: Option<usize>,
    #[serde(default)]
    ignore_params_in_dedupe: Option<bool>,
    #[serde(default)]
    dedupe_window_ms: Option<i64>,
    #[serde(default)]
    max_sql_len: Option<usize>,
    #[serde(default)]
    timestamp_offset_minutes: Option<i32>,
    #[serde(default)]
    recognize_bare_sql: Option<bool>,
}

impl OptionsArg {
    /// Parser knobs plus the entry cap resolved from the request.
    fn into_options(self) -> Result<(ParseOptions, usize), String> {
        let max_entries = self.max_entries.unwrap_or(DEFAULT_MAX_ENTRIES);
        if max_entries == 0 || max_entries > MAX_ENTRIES_LIMIT {
            return Err(invalid(format!(
                "options.max_entries must be between 1 and {MAX_ENTRIES_LIMIT}"
            )));
        }
        let mut options = ParseOptions::default();
        if let Some(value) = self.slow_threshold_ms {
            if !value.is_finite() || value < 0.0 {
                return Err(invalid(
                    "options.slow_threshold_ms must be a finite number >= 0",
                ));
            }
            options.slow_threshold_ms = value;
        }
        if let Some(value) = self.n_plus_one_threshold {
            if value < 2 {
                return Err(invalid("options.n_plus_one_threshold must be at least 2"));
            }
            options.n_plus_one_threshold = value;
        }
        if let Some(value) = self.ignore_params_in_dedupe {
            options.ignore_params_in_dedupe = value;
        }
        if let Some(value) = self.dedupe_window_ms {
            if value < 0 {
                return Err(invalid("options.dedupe_window_ms must be >= 0"));
            }
            options.dedupe_window_ms = Some(value);
        }
        if let Some(value) = self.max_sql_len {
            if value < 100 {
                return Err(invalid("options.max_sql_len must be at least 100"));
            }
            options.max_sql_len = value;
        }
        if let Some(value) = self.timestamp_offset_minutes {
            options.timestamp_offset_minutes = value;
        }
        if let Some(value) = self.recognize_bare_sql {
            options.recognize_bare_sql = value;
        }
        Ok((options, max_entries))
    }
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct Args {
    text: String,
    #[serde(default)]
    options: Option<OptionsArg>,
}

pub fn run(arguments: &str) -> String {
    let args = match parse_args::<Args>(arguments) {
        Ok(args) => args,
        Err(failure) => return failure,
    };
    if args.text.trim().is_empty() {
        // The reference `EngineApi.render` refuses an empty text with
        // "text is empty." (EngineApi.kt:146); same refusal, same wording, so the
        // vendored fixture `logs-empty-text` reads the same on both sides.
        return invalid("text is empty.");
    }
    let (options, max_entries) = match args.options {
        Some(options) => match options.into_options() {
            Ok(resolved) => resolved,
            Err(failure) => return failure,
        },
        None => (ParseOptions::default(), DEFAULT_MAX_ENTRIES),
    };
    let analysis = parse(&args.text, &options);
    // Confidence is decided on the whole text, before any truncation.
    let confidence = overall_confidence(&analysis);
    let total_entries = analysis.entries.len();
    let truncated = total_entries > max_entries;
    let mut data = serde_json::to_value(&analysis).unwrap_or(Value::Null);
    if truncated && let Some(entries) = data.get_mut("entries").and_then(Value::as_array_mut) {
        entries.truncate(max_entries);
    }
    if analysis.entries.is_empty() {
        success_with(
            confidence,
            data,
            &[("message_keys", json!(["log.parse.no_entries"]))],
        )
    } else if truncated {
        success_with(
            confidence,
            data,
            &[
                ("truncated", json!(true)),
                ("total_entries", json!(total_entries)),
            ],
        )
    } else {
        success(confidence, data)
    }
}

fn overall_confidence(analysis: &LogAnalysis) -> &'static str {
    if analysis.entries.is_empty()
        || analysis
            .entries
            .iter()
            .all(|entry| entry.confidence == LogConfidence::Unresolved)
    {
        return "unresolved";
    }
    let degraded = analysis
        .entries
        .iter()
        .any(|entry| entry.confidence != LogConfidence::Exact)
        || !analysis.unparsed_lines.is_empty();
    if degraded { "partial" } else { "exact" }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn call(arguments: Value) -> Value {
        let raw = run(&arguments.to_string());
        serde_json::from_str(&raw).expect("handler must answer with JSON")
    }

    fn mybatis_lines(count: usize) -> String {
        (0..count)
            .map(|i| {
                format!("==>  Preparing: SELECT id FROM t WHERE id = ?\n==> Parameters: {i}(Long)")
            })
            .collect::<Vec<_>>()
            .join("\n")
    }

    /// D-15: over the cap the payload is cut and the envelope says so.
    #[test]
    fn entries_over_the_cap_are_truncated_and_reported() {
        let response = call(json!({
            "text": mybatis_lines(5),
            "options": { "max_entries": 2 }
        }));
        assert_eq!(response["ok"], true);
        assert_eq!(response["confidence"], "exact");
        assert_eq!(
            response["data"]["entries"].as_array().map(Vec::len),
            Some(2),
            "entries are capped"
        );
        assert_eq!(response["truncated"], true);
        assert_eq!(response["total_entries"], 5);
        // The summary collections still describe the whole text.
        assert_eq!(
            response["data"]["entries"][0]["sql"],
            "SELECT id FROM t WHERE id = 0"
        );
    }

    #[test]
    fn entries_under_the_cap_keep_the_historical_envelope() {
        let response = call(json!({
            "text": mybatis_lines(3),
            "options": { "max_entries": 3 }
        }));
        assert_eq!(
            response["data"]["entries"].as_array().map(Vec::len),
            Some(3)
        );
        assert!(response.get("truncated").is_none(), "{response}");
        assert!(response.get("total_entries").is_none(), "{response}");
    }

    #[test]
    fn the_default_cap_is_two_thousand_entries() {
        let response = call(json!({ "text": mybatis_lines(2001) }));
        assert_eq!(
            response["data"]["entries"].as_array().map(Vec::len),
            Some(DEFAULT_MAX_ENTRIES)
        );
        assert_eq!(response["truncated"], true);
        assert_eq!(response["total_entries"], 2001);
    }

    #[test]
    fn max_entries_outside_1_to_20000_is_rejected() {
        for value in [0, 20_001] {
            let response = call(json!({
                "text": mybatis_lines(1),
                "options": { "max_entries": value }
            }));
            assert_eq!(response["ok"], false, "{value}");
            assert_eq!(response["confidence"], "unresolved", "{value}");
            assert!(
                response["error"]["detail"]["reason"]
                    .as_str()
                    .unwrap_or_default()
                    .contains("max_entries"),
                "{response}"
            );
        }
    }
}
