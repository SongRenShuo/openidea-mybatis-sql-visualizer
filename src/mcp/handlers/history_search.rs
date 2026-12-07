//! `sqlv_history_search`: find a query in log text or in the plugin's history.
//!
//! Two sources, chosen by `source`:
//!
//! | `source` | what is searched |
//! | --- | --- |
//! | `text` (default) | the `text` argument of this call — the pre-裁决-9 behaviour, unchanged |
//! | `storage` | the SQL history snapshots this plugin saved for the invoking project |
//!
//! `storage` reads the plugin's **own** store (`views::log_panel::history` is
//! the writer; [`crate::mcp::history_store`] is this process's read side), not
//! the IDE's global history: the platform really has no API for the latter, but
//! it does have one for the former, which is what `docs/LIMITS.md` §6 got wrong.
//!
//! The response always names where the hits came from — `source` and
//! `scanned_sources` — so a caller cannot mistake "nothing in the text I passed"
//! for "nothing in the history".
//!
//! Matching is a case-insensitive substring test per line — per **stored
//! statement** on the current snapshot shape, since the history keeps rendered
//! statements rather than the text they came from (lane history-sql-source).
//! `limit` caps the returned hits and `truncated` reports whether more existed.

use openidea_plugin::Invocation;
use serde::Deserialize;
use serde_json::json;

use crate::mcp::contract::{invalid, parse_args, success};
use crate::mcp::history_store;
use crate::mcp::project_read;

const DEFAULT_LIMIT: usize = 20;
const MAX_LIMIT: usize = 200;

/// Where to look.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
enum Source {
    /// The `text` argument (default; the historical behaviour).
    Text,
    /// The snapshots in this plugin's storage for the invoking project.
    Storage,
}

impl Source {
    fn as_str(self) -> &'static str {
        match self {
            Source::Text => "text",
            Source::Storage => "storage",
        }
    }
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct Args {
    /// The text to search; required when `source` is `text`.
    #[serde(default)]
    text: Option<String>,
    query: String,
    #[serde(default = "default_limit")]
    limit: usize,
    /// `text` (default) or `storage`.
    #[serde(default)]
    source: Option<Source>,
}

fn default_limit() -> usize {
    DEFAULT_LIMIT
}

/// [`run_in`] without a window: the entry point the unit tests drive, since
/// `source: "storage"` cannot answer without one.
#[cfg(test)]
pub fn run(arguments: &str) -> String {
    run_in(arguments, None)
}

/// [`run`] with the invoking window, which `source: "storage"` needs.
pub fn run_in(arguments: &str, ctx: Option<&Invocation>) -> String {
    let args = match parse_args::<Args>(arguments) {
        Ok(args) => args,
        Err(failure) => return failure,
    };
    if args.query.trim().is_empty() {
        return invalid("query must not be empty");
    }
    if args.limit == 0 || args.limit > MAX_LIMIT {
        return invalid(format!("limit must be between 1 and {MAX_LIMIT}"));
    }
    match args.source.unwrap_or(Source::Text) {
        Source::Text => search_text(&args),
        Source::Storage => search_storage(&args, ctx),
    }
}

/// The default source: the text this call carries.
fn search_text(args: &Args) -> String {
    let Some(text) = args.text.as_deref() else {
        return invalid("source=text needs text");
    };
    if text.trim().is_empty() {
        return invalid("text must not be empty");
    }
    let needle = args.query.to_lowercase();
    let mut matches = Vec::new();
    let mut total_matches = 0usize;
    for (index, line) in text.lines().enumerate() {
        if line.to_lowercase().contains(&needle) {
            total_matches += 1;
            if matches.len() < args.limit {
                matches.push(json!({ "line_no": index + 1, "text": line }));
            }
        }
    }
    let returned = matches.len();
    success(
        "exact",
        json!({
            "query": args.query,
            "source": Source::Text.as_str(),
            "scanned_sources": [Source::Text.as_str()],
            "total_matches": total_matches,
            "returned": returned,
            "truncated": total_matches > returned,
            "matches": matches,
        }),
    )
}

/// `source: "storage"`: this project's saved history snapshots, newest first.
fn search_storage(args: &Args, ctx: Option<&Invocation>) -> String {
    let root = match project_read::project_root(ctx) {
        Ok(root) => root,
        Err(failure) => return failure,
    };
    let snapshots = history_store::snapshots(&root);
    let needle = args.query.to_lowercase();
    let mut matches = Vec::new();
    let mut total_matches = 0usize;
    let mut total_statements = 0usize;
    for snapshot in &snapshots {
        // The current shape: one hit per stored statement, reported with the log
        // line it came from and where in the code it originated.
        for entry in &snapshot.entries {
            total_statements += 1;
            if entry.sql.to_lowercase().contains(&needle) {
                total_matches += 1;
                if matches.len() < args.limit {
                    matches.push(json!({
                        "file": snapshot.name,
                        "saved": snapshot.saved,
                        "line_no": entry.line,
                        "text": entry.sql,
                        "source": entry.location,
                        "kind": "statement",
                    }));
                }
            }
        }
        // An older build's snapshot stores the log text instead: its lines are
        // the only thing there is to match.
        if snapshot.has_entries() {
            continue;
        }
        for (index, line) in snapshot
            .text
            .as_deref()
            .unwrap_or_default()
            .lines()
            .enumerate()
        {
            if line.to_lowercase().contains(&needle) {
                total_matches += 1;
                if matches.len() < args.limit {
                    matches.push(json!({
                        "file": snapshot.name,
                        "saved": snapshot.saved,
                        "line_no": index + 1,
                        "text": line,
                        "kind": "line",
                    }));
                }
            }
        }
    }
    let returned = matches.len();
    success(
        "exact",
        json!({
            "query": args.query,
            "source": Source::Storage.as_str(),
            "scanned_sources": [Source::Storage.as_str()],
            // How many snapshots were actually read: 0 says "no history saved
            // yet" instead of pretending the search covered something.
            "snapshots": snapshots.len(),
            // Statements the read snapshots hold (the current shape only; an
            // older snapshot's lines are not statements).
            "statements": total_statements,
            "total_matches": total_matches,
            "returned": returned,
            "truncated": total_matches > returned,
            "matches": matches,
        }),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use openidea_plugin::mock::MockHost;

    fn call_with(host: &MockHost, args: serde_json::Value) -> serde_json::Value {
        let ctx = host.invocation();
        serde_json::from_str(&run_in(&args.to_string(), Some(&ctx))).expect("valid JSON")
    }

    /// Writes a snapshot in the shape `views::log_panel::history` writes, so
    /// this test breaks if the read side and the writer drift apart.
    fn store_snapshot(id: &str, name: &str, text: &str) {
        let key = format!(
            "{}{id}",
            history_store::prefix(&history_store::scope_key("/project"))
        );
        let snapshot = serde_json::json!({
            "name": name,
            "saved": "20261201-101500",
            "bytes": text.len(),
            "count": 1,
            "text": text,
        });
        openidea_plugin::host::storage::set(&key, &snapshot.to_string())
            .expect("the mock grants storage");
    }

    #[test]
    fn text_stays_the_default_source_and_keeps_its_shape() {
        let host = MockHost::install();
        let response = call_with(
            &host,
            json!({ "text": "SELECT 1\nSELECT 2", "query": "select" }),
        );
        assert_eq!(response["confidence"], "exact");
        assert_eq!(response["data"]["source"], "text");
        assert_eq!(response["data"]["scanned_sources"], json!(["text"]));
        assert_eq!(response["data"]["total_matches"], 2);
        assert_eq!(response["data"]["matches"][0]["line_no"], 1);
    }

    #[test]
    fn storage_searches_the_plugin_history_and_names_where_it_looked() {
        let host = MockHost::install();
        store_snapshot(
            "00000001",
            "old.log",
            "==>  Preparing: SELECT id FROM user WHERE id = ?",
        );
        store_snapshot(
            "00000002",
            "new.log",
            "==>  Preparing: SELECT name FROM order WHERE state = ?\n==>  Preparing: UPDATE user SET name = ?",
        );
        let response = call_with(&host, json!({ "source": "storage", "query": "select" }));
        assert_eq!(response["ok"], true, "{response}");
        assert_eq!(response["confidence"], "exact");
        assert_eq!(response["data"]["source"], "storage");
        assert_eq!(response["data"]["scanned_sources"], json!(["storage"]));
        assert_eq!(response["data"]["snapshots"], 2);
        assert_eq!(response["data"]["total_matches"], 2);
        let matches = response["data"]["matches"].as_array().expect("matches");
        assert_eq!(matches[0]["file"], "new.log", "newest snapshot first");
        assert_eq!(matches[0]["line_no"], 1);
        assert_eq!(matches[1]["file"], "old.log");
    }

    #[test]
    fn storage_searches_the_stored_statements_of_the_current_shape() {
        // What this build writes: rendered statements, no raw text. A hit is one
        // statement (not one line of a console dump) and names where it came
        // from.
        let host = MockHost::install();
        let key = format!(
            "{}{id}",
            history_store::prefix(&history_store::scope_key("/project")),
            id = "00000001"
        );
        let snapshot = json!({
            "name": "sql-history-2026-12-07.sql",
            "saved": "20261207-093000",
            "bytes": 900,
            "count": 2,
            "entries": [
                {
                    "line": 3,
                    "time": "10:00:00.100",
                    "duration_ms": 4.0,
                    "source": {"class_name": "c.s.UserMapper", "class_simple": "UserMapper", "method": "selectById"},
                    "location": "UserMapper.java:12",
                    "sql": "SELECT id, name FROM user WHERE id = 1"
                },
                {"line": 8, "sql": "UPDATE user SET name = 'bob' WHERE id = 2"}
            ]
        });
        openidea_plugin::host::storage::set(&key, &snapshot.to_string()).expect("storage");

        let response = call_with(&host, json!({ "source": "storage", "query": "user" }));
        assert_eq!(response["ok"], true, "{response}");
        assert_eq!(response["data"]["snapshots"], 1);
        assert_eq!(response["data"]["statements"], 2);
        assert_eq!(response["data"]["total_matches"], 2);
        let matches = response["data"]["matches"].as_array().expect("matches");
        assert_eq!(matches[0]["kind"], "statement");
        assert_eq!(matches[0]["line_no"], 3, "the statement's log line");
        assert_eq!(matches[0]["text"], "SELECT id, name FROM user WHERE id = 1");
        assert_eq!(matches[0]["source"], "UserMapper.java:12");
        assert_eq!(matches[1]["line_no"], 8);
        // The rendered statement is what is searched: the placeholder form of the
        // same query is not in the store.
        let response = call_with(&host, json!({ "source": "storage", "query": "id = ?" }));
        assert_eq!(response["data"]["total_matches"], 0, "{response}");
    }

    #[test]
    fn storage_does_not_report_the_source_file_an_older_build_saved() {
        // `sqlv_history_search` and the panel must give one answer about what
        // history exists: the `.java` snapshots are hidden in both.
        let host = MockHost::install();
        let prefix = history_store::prefix(&history_store::scope_key("/project"));
        let source = json!({
            "name": "UserServiceImpl.java.log",
            "saved": "20261205-093000",
            "bytes": 10379,
            "count": 19,
            "text": crate::core::log::source_file::SERVICE_IMPL_FIXTURE,
        });
        openidea_plugin::host::storage::set(&format!("{prefix}00000001"), &source.to_string())
            .expect("storage");
        let response = call_with(
            &host,
            json!({ "source": "storage", "query": "LambdaQueryWrapper" }),
        );
        assert_eq!(response["ok"], true, "{response}");
        assert_eq!(
            response["data"]["total_matches"], 0,
            "no Java source is history: {response}"
        );
        assert_eq!(response["data"]["snapshots"], 0, "{response}");
    }

    #[test]
    fn storage_without_history_reports_zero_rather_than_pretending() {
        let host = MockHost::install();
        let response = call_with(&host, json!({ "source": "storage", "query": "select" }));
        assert_eq!(response["confidence"], "exact");
        assert_eq!(response["data"]["snapshots"], 0);
        assert_eq!(response["data"]["total_matches"], 0);
        assert_eq!(response["data"]["matches"], json!([]));
    }

    #[test]
    fn storage_respects_the_limit_and_flags_the_truncation() {
        let host = MockHost::install();
        store_snapshot("00000001", "a.log", "SELECT 1\nSELECT 2\nSELECT 3");
        let response = call_with(
            &host,
            json!({ "source": "storage", "query": "SELECT", "limit": 2 }),
        );
        assert_eq!(response["data"]["total_matches"], 3);
        assert_eq!(response["data"]["returned"], 2);
        assert_eq!(response["data"]["truncated"], true);
    }

    #[test]
    fn storage_without_a_window_is_a_structured_failure() {
        let response: serde_json::Value = serde_json::from_str(&run(
            &json!({ "source": "storage", "query": "x" }).to_string(),
        ))
        .expect("valid JSON");
        assert_eq!(response["ok"], false);
        assert_eq!(response["error"]["code"], "no_project");
        assert_eq!(response["confidence"], "unresolved");
    }

    #[test]
    fn the_argument_errors_are_unchanged() {
        let host = MockHost::install();
        for args in [
            json!({ "query": "x" }),
            json!({ "text": "  ", "query": "x" }),
            json!({ "text": "a", "query": " " }),
            json!({ "text": "a", "query": "a", "limit": 0 }),
            json!({ "text": "a", "query": "a", "limit": 500 }),
            json!({ "source": "ide", "query": "a" }),
        ] {
            let response = call_with(&host, args.clone());
            assert_eq!(response["ok"], false, "{args} -> {response}");
            assert_eq!(response["error"]["code"], "invalid_arguments", "{args}");
        }
    }
}
