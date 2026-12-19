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
//! Matching is a case-insensitive substring test per line of the `text`
//! argument, and per **stored statement** on `storage`: the history keeps
//! rendered statements rather than the text they came from (lane
//! history-sql-source). `limit` caps the returned hits and `truncated` reports
//! whether more existed.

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
    /// Keep only hits saved at or after this epoch millisecond (D-14b).
    ///
    /// Read leniently: the runtime schema does not declare it yet (see
    /// `docs/registration/L-D-capture-mcp.md` §5.1), so a caller that passes
    /// it gets the filter and a caller that does not is unaffected.
    #[serde(default)]
    from_ms: Option<i64>,
    /// Keep only hits whose source location is this file (D-14b).
    #[serde(default)]
    source_file: Option<String>,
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
    // Both filters narrow a hit by facts only a stored snapshot carries (when it
    // was saved, where in the code it came from). A line of pasted text has
    // neither, so honouring them would silently return hits the caller asked to
    // exclude — refuse instead.
    let source = args.source.unwrap_or(Source::Text);
    if source == Source::Text {
        if args.from_ms.is_some() {
            return invalid("from_ms needs source=storage: pasted text carries no timestamp");
        }
        if args.source_file.is_some() {
            return invalid(
                "source_file needs source=storage: pasted text carries no source location",
            );
        }
    }
    match source {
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
    let truncated = total_matches > returned;
    success(
        confidence(truncated),
        json!({
            "query": args.query,
            "source": Source::Text.as_str(),
            "scanned_sources": [Source::Text.as_str()],
            "total_matches": total_matches,
            "returned": returned,
            "truncated": truncated,
            "matches": matches,
        }),
    )
}

/// `exact` only when every hit is in the answer.
///
/// A hit the `limit` cut away is a hit the caller did not get, so the answer is
/// a **partial** one — reporting `exact` over a truncated list is exactly the
/// "partial as exact" the product discipline forbids (D-14b; the original
/// reports `READ_ONLY`-style confidence the same way).
fn confidence(truncated: bool) -> &'static str {
    if truncated { "partial" } else { "exact" }
}

/// `source: "storage"`: this project's saved history snapshots, newest first.
fn search_storage(args: &Args, ctx: Option<&Invocation>) -> String {
    let root = match project_read::project_root(ctx) {
        Ok(root) => root,
        Err(failure) => return failure,
    };
    let snapshots = history_store::snapshots(&root);
    let needle = args.query.to_lowercase();
    let wanted_file = args
        .source_file
        .as_deref()
        .map(str::trim)
        .filter(|file| !file.is_empty());
    let mut matches = Vec::new();
    let mut total_matches = 0usize;
    let mut total_statements = 0usize;
    let mut snapshots_read = 0usize;
    for snapshot in &snapshots {
        // `from_ms` keeps a snapshot saved at or after that instant. A
        // snapshot whose `saved` does not parse cannot be shown to satisfy the
        // filter, so it is left out rather than let through (D-14b).
        if let Some(from_ms) = args.from_ms {
            let Some(saved_ms) = parse_saved_ms(&snapshot.saved) else {
                continue;
            };
            if saved_ms < from_ms {
                continue;
            }
        }
        snapshots_read += 1;
        // One hit per stored statement, reported with the log line it came from
        // and where in the code it originated.
        for entry in &snapshot.entries {
            total_statements += 1;
            if !entry.sql.to_lowercase().contains(&needle) {
                continue;
            }
            // `source_file` keeps hits that came from that file. The stored
            // location is `File.java:line` (or `class#method`), i.e. whatever
            // the panel could resolve, so a full path the caller passed matches
            // on its tail.
            if let Some(wanted) = wanted_file
                && !location_matches(&entry.location, wanted)
            {
                continue;
            }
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
    let returned = matches.len();
    let truncated = total_matches > returned;
    success(
        confidence(truncated),
        json!({
            "query": args.query,
            "source": Source::Storage.as_str(),
            "scanned_sources": [Source::Storage.as_str()],
            // How many snapshots were actually read: 0 says "no history saved
            // yet" instead of pretending the search covered something. With
            // `from_ms` this counts the snapshots that survived the filter.
            "snapshots": snapshots_read,
            // Statements the read snapshots hold.
            "statements": total_statements,
            "total_matches": total_matches,
            "returned": returned,
            "truncated": truncated,
            "matches": matches,
        }),
    )
}

/// `saved` (`YYYYMMDD-HHMMSS`, UTC — what the panel writes) as epoch ms.
///
/// `None` for anything else: a value this side cannot place in time must not be
/// read as "recent enough".
fn parse_saved_ms(saved: &str) -> Option<i64> {
    let text = saved.trim();
    let (date, time) = text.split_once('-')?;
    if date.len() != 8 || time.len() != 6 {
        return None;
    }
    let number = |part: &str| -> Option<i64> { part.parse::<i64>().ok() };
    let year = number(&date[0..4])?;
    let month = number(&date[4..6])?;
    let day = number(&date[6..8])?;
    let hour = number(&time[0..2])?;
    let minute = number(&time[2..4])?;
    let second = number(&time[4..6])?;
    if !(1..=12).contains(&month) || !(1..=31).contains(&day) {
        return None;
    }
    if hour > 23 || minute > 59 || second > 60 {
        return None;
    }
    let days = days_from_civil(year, month, day);
    Some(((days * 24 + hour) * 60 + minute) * 60 * 1000 + second * 1000)
}

/// Days since 1970-01-01 for a proleptic Gregorian date (Howard Hinnant's
/// `days_from_civil`), so no calendar crate is needed for one conversion.
fn days_from_civil(year: i64, month: i64, day: i64) -> i64 {
    let year = if month <= 2 { year - 1 } else { year };
    let era = if year >= 0 { year } else { year - 399 } / 400;
    let year_of_era = year - era * 400;
    let shifted_month = (month + 9) % 12;
    let day_of_year = (153 * shifted_month + 2) / 5 + day - 1;
    let day_of_era = year_of_era * 365 + year_of_era / 4 - year_of_era / 100 + day_of_year;
    era * 146_097 + day_of_era - 719_468
}

/// Does a stored `location` (`File.java:12`, `pkg.Type#method`) come from
/// `wanted`?
///
/// The two are compared as path tails: the panel stores what it could resolve
/// (often just the file name), the caller passes whatever it has (often a full
/// path). Separators and a trailing `:line` are normalised away, and a case
/// difference is not a different file on the platforms this runs on.
fn location_matches(location: &str, wanted: &str) -> bool {
    let file_of_location = location
        .split_once('#')
        .map(|(file, _)| file)
        .unwrap_or(location);
    let file_of_location = file_of_location
        .rsplit_once(':')
        .map(|(file, line)| {
            // `C:/a/B.java:12` splits at the last `:`; keep the drive letter.
            if line.chars().all(|c| c.is_ascii_digit()) && !line.is_empty() {
                file
            } else {
                file_of_location
            }
        })
        .unwrap_or(file_of_location);
    let wanted = wanted
        .rsplit_once(':')
        .filter(|(_, line)| !line.is_empty() && line.chars().all(|c| c.is_ascii_digit()))
        .map(|(file, _)| file)
        .unwrap_or(wanted);
    let normalise = |text: &str| text.replace('\\', "/").to_ascii_lowercase();
    let location_file = normalise(file_of_location);
    let wanted_file = normalise(wanted);
    if location_file.is_empty() || wanted_file.is_empty() {
        return false;
    }
    wanted_file == location_file || wanted_file.ends_with(&format!("/{location_file}"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use openidea_plugin::mock::MockHost;

    fn call_with(host: &MockHost, args: serde_json::Value) -> serde_json::Value {
        let ctx = host.invocation();
        serde_json::from_str(&run_in(&args.to_string(), Some(&ctx))).expect("valid JSON")
    }

    /// Writes a snapshot in the shape `views::log_panel::history` writes — one
    /// statement per line, `line` = its 1-based position — so this test breaks if
    /// the read side and the writer drift apart.
    fn store_snapshot(id: &str, name: &str, statements: &[&str]) {
        let key = format!(
            "{}{id}",
            history_store::prefix(&history_store::scope_key("/project"))
        );
        let entries: Vec<serde_json::Value> = statements
            .iter()
            .enumerate()
            .map(|(index, sql)| serde_json::json!({ "line": index + 1, "sql": sql }))
            .collect();
        let snapshot = serde_json::json!({
            "name": name,
            "saved": "20261201-101500",
            "bytes": 900,
            "count": entries.len(),
            "entries": entries,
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
        store_snapshot("00000001", "old.log", &["SELECT id FROM user WHERE id = 1"]);
        store_snapshot(
            "00000002",
            "new.log",
            &[
                "SELECT name FROM order WHERE state = 1",
                "UPDATE user SET name = 'bob'",
            ],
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
    fn storage_does_not_report_a_value_without_statements() {
        // `sqlv_history_search` and the panel must give one answer about what
        // history exists: a value with no `entries` is not history in either, so
        // nothing in it — a `.java` method body, a real log line — is a hit.
        let host = MockHost::install();
        let prefix = history_store::prefix(&history_store::scope_key("/project"));
        for (id, name, text) in [
            (
                "00000001",
                "UserServiceImpl.java.log",
                crate::core::log::source_file::SERVICE_IMPL_FIXTURE,
            ),
            (
                "00000002",
                "real-log.log",
                "==>  Preparing: SELECT id FROM user WHERE id = 1",
            ),
        ] {
            let snapshot = json!({
                "name": name,
                "saved": "20261205-093000",
                "bytes": text.len(),
                "count": 19,
                "text": text,
            });
            openidea_plugin::host::storage::set(&format!("{prefix}{id}"), &snapshot.to_string())
                .expect("storage");
        }
        for query in ["LambdaQueryWrapper", "SELECT"] {
            let response = call_with(&host, json!({ "source": "storage", "query": query }));
            assert_eq!(response["ok"], true, "{response}");
            assert_eq!(
                response["data"]["total_matches"], 0,
                "no value without statements is history: {response}"
            );
            assert_eq!(response["data"]["snapshots"], 0, "{response}");
        }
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
        store_snapshot("00000001", "a.log", &["SELECT 1", "SELECT 2", "SELECT 3"]);
        let response = call_with(
            &host,
            json!({ "source": "storage", "query": "SELECT", "limit": 2 }),
        );
        assert_eq!(response["data"]["total_matches"], 3);
        assert_eq!(response["data"]["returned"], 2);
        assert_eq!(response["data"]["truncated"], true);
        // D-14b: a hit the limit cut away is a hit the caller did not get, so
        // the answer is partial — `exact` over a truncated list is "partial
        // reported as exact".
        assert_eq!(response["confidence"], "partial", "{response}");
    }

    /// D-14b, the other half: with nothing cut away the answer is still
    /// `exact`, so the new rule cannot make every search look uncertain.
    #[test]
    fn an_untruncated_search_is_still_exact() {
        let host = MockHost::install();
        store_snapshot("00000001", "a.log", &["SELECT 1", "SELECT 2"]);
        let response = call_with(
            &host,
            json!({ "source": "storage", "query": "SELECT", "limit": 2 }),
        );
        assert_eq!(response["data"]["truncated"], false, "{response}");
        assert_eq!(response["confidence"], "exact", "{response}");
        let text = call_with(
            &host,
            json!({ "text": "SELECT 1\nSELECT 2", "query": "select", "limit": 5 }),
        );
        assert_eq!(text["data"]["truncated"], false, "{text}");
        assert_eq!(text["confidence"], "exact", "{text}");
    }

    /// D-14b: `from_ms` keeps only the snapshots saved at or after that instant.
    /// The stored `saved` is the panel's UTC `YYYYMMDD-HHMMSS`, so the filter is
    /// the conversion plus a comparison — pinned against hand-computed instants.
    #[test]
    fn from_ms_keeps_only_the_snapshots_saved_at_or_after_it() {
        let host = MockHost::install();
        let prefix = history_store::prefix(&history_store::scope_key("/project"));
        for (id, name, saved) in [
            ("00000001", "old.log", "20261201-101500"),
            ("00000002", "new.log", "20261207-093000"),
        ] {
            let snapshot = json!({
                "name": name,
                "saved": saved,
                "bytes": 10,
                "count": 1,
                "entries": [{"line": 1, "sql": "SELECT id FROM user"}],
            });
            openidea_plugin::host::storage::set(&format!("{prefix}{id}"), &snapshot.to_string())
                .expect("storage");
        }
        // 2026-12-05T00:00:00Z is between the two snapshots.
        let cutoff = parse_saved_ms("20261205-000000").expect("the panel's format parses");
        let response = call_with(
            &host,
            json!({ "source": "storage", "query": "user", "from_ms": cutoff }),
        );
        assert_eq!(response["ok"], true, "{response}");
        assert_eq!(response["data"]["snapshots"], 1, "{response}");
        assert_eq!(response["data"]["total_matches"], 1, "{response}");
        let matches = response["data"]["matches"].as_array().expect("matches");
        assert_eq!(matches[0]["file"], "new.log");

        // At-or-after, not strictly after: the cutoff equal to a snapshot's own
        // instant keeps it.
        let exact = parse_saved_ms("20261207-093000").expect("parses");
        let response = call_with(
            &host,
            json!({ "source": "storage", "query": "user", "from_ms": exact }),
        );
        assert_eq!(response["data"]["total_matches"], 1, "{response}");

        // Past both: nothing, and the answer is still a clean `exact`.
        let response = call_with(
            &host,
            json!({ "source": "storage", "query": "user", "from_ms": exact + 1 }),
        );
        assert_eq!(response["data"]["total_matches"], 0, "{response}");
        assert_eq!(response["confidence"], "exact", "{response}");
    }

    /// The conversion the filter rests on, pinned on instants whose epoch value
    /// is known independently of this code.
    #[test]
    fn the_saved_timestamp_converts_to_epoch_milliseconds() {
        assert_eq!(parse_saved_ms("19700101-000000"), Some(0));
        assert_eq!(parse_saved_ms("19700101-000001"), Some(1_000));
        assert_eq!(parse_saved_ms("19700102-000000"), Some(86_400_000));
        // 2026-12-07T09:30:00Z = 1796635800 s (checked against the epoch, not
        // against a second copy of this function).
        assert_eq!(
            parse_saved_ms("20261207-093000"),
            Some(1_796_635_800_000),
            "the panel's UTC `YYYYMMDD-HHMMSS`"
        );
        // A value this side cannot place in time is not "recent enough".
        for bad in [
            "",
            "2026-12-07",
            "20261207",
            "20261307-093000",
            "20261207-253000",
            "not-a-timestamp",
            "2026120-093000",
        ] {
            assert_eq!(parse_saved_ms(bad), None, "{bad}");
        }
    }

    /// D-14b: `source_file` keeps the hits that came from that file. The panel
    /// stores what it could resolve (`File.java:line`), the caller may pass a
    /// full path — a tail match, not string equality.
    #[test]
    fn source_file_keeps_only_the_hits_from_that_file() {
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
                {"line": 3, "sql": "SELECT id FROM user WHERE id = 1", "location": "UserMapper.java:12"},
                {"line": 8, "sql": "SELECT id FROM user WHERE id = 2", "location": "AdminMapper.java:4"},
            ]
        });
        openidea_plugin::host::storage::set(&key, &snapshot.to_string()).expect("storage");

        let response = call_with(
            &host,
            json!({ "source": "storage", "query": "user", "source_file": "UserMapper.java" }),
        );
        assert_eq!(response["ok"], true, "{response}");
        assert_eq!(response["data"]["total_matches"], 1, "{response}");
        let matches = response["data"]["matches"].as_array().expect("matches");
        assert_eq!(matches[0]["source"], "UserMapper.java:12");

        // A full path (either separator, with or without the line) matches the
        // bare file name the panel stored.
        for wanted in [
            "src/main/java/c/s/UserMapper.java",
            "src\\main\\java\\c\\s\\UserMapper.java",
            "src/main/java/c/s/UserMapper.java:12",
        ] {
            let response = call_with(
                &host,
                json!({ "source": "storage", "query": "user", "source_file": wanted }),
            );
            assert_eq!(
                response["data"]["total_matches"], 1,
                "{wanted} -> {response}"
            );
        }
        // Not a prefix and not a substring: `Mapper.java` is a different file.
        let response = call_with(
            &host,
            json!({ "source": "storage", "query": "user", "source_file": "Mapper.java" }),
        );
        assert_eq!(response["data"]["total_matches"], 0, "{response}");
    }

    /// Both new filters narrow a hit by facts only a stored snapshot carries. A
    /// pasted text has neither, so honouring them would silently return hits the
    /// caller asked to exclude — refused instead.
    #[test]
    fn the_new_filters_are_refused_where_they_cannot_apply() {
        let host = MockHost::install();
        for args in [
            json!({ "text": "SELECT 1", "query": "select", "from_ms": 1 }),
            json!({ "text": "SELECT 1", "query": "select", "source_file": "UserMapper.java" }),
        ] {
            let response = call_with(&host, args.clone());
            assert_eq!(response["ok"], false, "{args} -> {response}");
            assert_eq!(response["error"]["code"], "invalid_arguments", "{response}");
            assert_eq!(response["confidence"], "unresolved", "{response}");
        }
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
