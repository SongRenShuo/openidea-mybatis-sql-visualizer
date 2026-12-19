//! `sqlv_check_sql`: lightweight statement classification and write-safety
//! checks.
//!
//! This is a text-level classifier built in this lane, not an executed plan:
//! it knows the leading keyword and the presence of a top-level `WHERE`,
//! nothing about the catalog. It therefore always reports `partial` — never
//! `exact`.
//!
//! `;`-separated statements are checked one by one (`core::perf::check`), so a
//! later statement's `WHERE` can no longer hide an earlier unbounded write.
//! The checks are:
//! - `unbounded_write`: any UPDATE/DELETE without a top-level WHERE;
//! - `destructive_ddl`: any DROP or TRUNCATE (the statement destroys data or
//!   objects).
//!
//! The historical payload fields keep their meaning; a multi-statement input
//! adds `statements` (per-statement summary) and `evidence` (which statements
//! triggered each verdict), and each finding carries `count` plus the
//! `statements` that produced it. Performance findings come from the same core
//! module, so rule ids and message keys match the rest of the plugin.

use serde::Deserialize;
use serde_json::{Value, json};

use crate::core::log::EntryClass;
use crate::core::perf::dialect::profile;
use crate::core::perf::{SqlCheck, check};
use crate::mcp::contract::{invalid, max_findings, parse_args, success, truncate_findings};

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct Args {
    sql: String,
    #[serde(default = "default_dialect")]
    dialect: String,
    /// How many findings the answer may carry (D-15; default 30, clamped to
    /// `1..=200` — see `contract::max_findings`). Read leniently: the runtime
    /// schema does not declare it yet (`docs/registration/L-D-capture-mcp.md`
    /// §5.2).
    #[serde(default)]
    max_findings: Option<usize>,
}

fn default_dialect() -> String {
    "mysql".to_string()
}

pub fn run(arguments: &str) -> String {
    let args = match parse_args::<Args>(arguments) {
        Ok(args) => args,
        Err(failure) => return failure,
    };
    if args.sql.trim().is_empty() {
        return invalid("sql must not be empty");
    }
    if profile(&args.dialect).is_none() {
        return invalid(format!("unsupported dialect: {}", args.dialect));
    }

    let report = check(&args.sql, &args.dialect);
    let checks = check_entries(&report);
    let mut findings = findings_payload(&report);
    let total_findings = findings.len();
    let truncated = truncate_findings(&mut findings, max_findings(args.max_findings));
    success(
        // Always `partial` (a text-level classifier, never `exact`), so a
        // truncated list cannot be reported as `exact` here either; `truncated`
        // is what tells the caller the list is short (D-15).
        "partial",
        json!({
            "class": class_name(report.class),
            "keyword": report.keyword,
            "dialect": args.dialect,
            "unbounded_write": report.unbounded_write,
            "destructive": report.destructive,
            "checks": checks,
            "findings": findings,
            "total_findings": total_findings,
            "truncated": truncated,
            "statements": report
                .statements
                .iter()
                .map(|statement| json!({
                    "index": statement.index,
                    "class": class_name(statement.class),
                    "keyword": statement.keyword,
                    "findings": statement.findings.len(),
                    "unbounded_write": report.unbounded_statements.contains(&statement.index),
                    "destructive": report.destructive_statements.contains(&statement.index),
                }))
                .collect::<Vec<_>>(),
            "evidence": {
                "unbounded_write": report.unbounded_statements,
                "destructive": report.destructive_statements,
            },
        }),
    )
}

/// `checks` entries, one per offending statement. The historical `detail`
/// shape (`{"statement": …}` / `{"keyword": …}`) is kept for a single
/// statement; multi-statement input adds the `index`.
fn check_entries(report: &SqlCheck) -> Vec<Value> {
    let multi = report.is_multi_statement();
    let mut checks: Vec<Value> = Vec::new();
    for index in &report.unbounded_statements {
        let statement = statement_keyword(report, *index);
        checks.push(json!({
            "rule_id": "unbounded_write",
            "message_key": "check.unbounded_write",
            "severity": "error",
            "detail": if multi {
                json!({ "statement": statement, "index": index })
            } else {
                json!({ "statement": statement })
            },
        }));
    }
    for index in &report.destructive_statements {
        let keyword = statement_keyword(report, *index);
        checks.push(json!({
            "rule_id": "destructive_ddl",
            "message_key": "check.destructive_ddl",
            "severity": "error",
            "detail": if multi {
                json!({ "keyword": keyword, "index": index })
            } else {
                json!({ "keyword": keyword })
            },
        }));
    }
    checks
}

/// Findings for the payload.
///
/// A single statement keeps the historical shape: every raw hit, in rule order,
/// with its byte `range` and structured `detail`.
///
/// Several statements reuse `SqlCheck::findings`, which is already merged by
/// `rule_id`, and add back the evidence the collapse used to drop: `count` (how
/// many hits in total) and `statements` (1-based indexes of the statements that
/// hit). Without them a rule that fired three times was indistinguishable from
/// one that fired once.
fn findings_payload(report: &SqlCheck) -> Vec<Value> {
    if !report.is_multi_statement() {
        return report
            .statements
            .first()
            .map_or_else(Vec::new, |statement| {
                statement
                    .findings
                    .iter()
                    .map(|finding| serde_json::to_value(finding).unwrap_or(Value::Null))
                    .collect()
            });
    }
    report
        .findings
        .iter()
        .map(|summary| {
            json!({
                "rule_id": summary.rule_id,
                "message_key": summary.message_key,
                "severity": summary.severity,
                "range": summary.range,
                "detail": summary.detail,
                "count": summary.count,
                "statements": summary.statements,
            })
        })
        .collect()
}

fn statement_keyword(report: &SqlCheck, index: usize) -> &str {
    report
        .statements
        .get(index.saturating_sub(1))
        .map_or("", |statement| statement.keyword.as_str())
}

fn class_name(class: EntryClass) -> &'static str {
    match class {
        EntryClass::Select => "QUERY",
        EntryClass::Insert | EntryClass::Update | EntryClass::Delete => "DML",
        EntryClass::Ddl => "DDL",
        EntryClass::Other | EntryClass::Error => "UNKNOWN",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn call(arguments: Value) -> Value {
        let raw = run(&arguments.to_string());
        serde_json::from_str(&raw).expect("handler must answer with JSON")
    }

    fn finding<'a>(data: &'a Value, rule_id: &str) -> &'a Value {
        data["findings"]
            .as_array()
            .expect("findings")
            .iter()
            .find(|finding| finding["rule_id"] == rule_id)
            .unwrap_or_else(|| panic!("finding {rule_id} missing: {data}"))
    }

    /// M-5: the historical single-statement payload is untouched — raw hits in
    /// rule order, no merge fields.
    #[test]
    fn single_statement_findings_keep_their_historical_shape() {
        let response = call(json!({ "sql": "UPDATE user SET name = 'x'" }));
        assert_eq!(response["ok"], true);
        let findings = response["data"]["findings"].as_array().expect("findings");
        assert!(!findings.is_empty());
        for finding in findings {
            assert!(
                finding.get("count").is_none() && finding.get("statements").is_none(),
                "single-statement findings stay unmerged: {finding}"
            );
            assert!(finding.get("rule_id").is_some());
            assert!(finding.get("message_key").is_some());
            assert!(finding.get("severity").is_some());
            assert!(finding.get("detail").is_some());
        }
        assert_eq!(findings[0]["rule_id"], "missing_where");
    }

    /// M-5: a multi-statement input used to collapse by `rule_id` and lose how
    /// often the rule fired and where.
    #[test]
    fn multi_statement_findings_report_count_and_statements() {
        let response = call(json!({
            "sql": "DELETE FROM users;\nDELETE FROM orders WHERE id = 1;\nUPDATE users SET name = 'x';"
        }));
        let data = &response["data"];
        assert_eq!(data["statements"].as_array().map(Vec::len), Some(3));

        let missing_where = finding(data, "missing_where");
        assert_eq!(missing_where["count"], 2, "two statements had no WHERE");
        assert_eq!(missing_where["statements"], json!([1, 3]));
        assert!(missing_where["message_key"].is_string());
        assert!(missing_where["severity"].is_string());
        assert!(missing_where.get("range").is_some(), "range stays reported");

        // Rules are still reported once each, in first-hit order.
        let rules: Vec<&str> = data["findings"]
            .as_array()
            .expect("findings")
            .iter()
            .map(|finding| finding["rule_id"].as_str().expect("rule id"))
            .collect();
        let mut unique = rules.clone();
        unique.sort_unstable();
        unique.dedup();
        assert_eq!(rules.len(), unique.len(), "findings must not repeat a rule");
    }

    /// A rule that fires in every statement of a longer text keeps counting.
    #[test]
    fn a_rule_hitting_every_statement_keeps_the_full_count() {
        let response = call(json!({
            "sql": "DELETE FROM a;\nDELETE FROM b;\nDELETE FROM c;"
        }));
        let missing_where = finding(&response["data"], "missing_where");
        assert_eq!(missing_where["count"], 3);
        assert_eq!(missing_where["statements"], json!([1, 2, 3]));
    }
}
