//! The read side of the SQL history snapshots (裁决 9 / D-14).
//!
//! The log panel already persists its snapshots in the plugin's own key-value
//! store (`storage` capability, per project, at most ten files of 512 KB — see
//! `views::log_panel::history`, the **writer**). That store is readable from
//! this process, so `sqlv_history_search` can search real history instead of
//! only the text a caller pastes in. `docs/LIMITS.md` §6 said the platform has
//! no unified history API; that is true of the IDE's global history and
//! irrelevant for the plugin's own store.
//!
//! ## Why the key shape is repeated here
//!
//! `mcp` must not depend on `views` (plan §11.2: the dependency runs
//! views → mcp-producers, never the other way — a wasm MCP call has no panel
//! state to read). So the layout lives in two places and the two must agree:
//!
//! ```text
//! history.<project-scope>.file.<8-digit id>   one JSON snapshot
//! history.<project-scope>.seq                 next id
//! history.<project-scope>.last_hash           dedupe hash
//! ```
//!
//! `<project-scope>` is `{:016x}` of a `DefaultHasher` over the project root
//! string — the same hash `views::log_panel::history` computes, which is what
//! makes one project's snapshots invisible to another.
//!
//! A snapshot is `{ name, saved, bytes, count, entries }` — the statements the
//! panel rendered (lane history-sql-source). `entries[i].sql` is what the search
//! reads; `name`/`saved` label the hit. Only that shape is read: a value with no
//! statements is not history, so it is not returned (and the panel does not list
//! it either — the two surfaces give one answer about what history exists).
//!
//! Unknown extra fields are tolerated (the writer may add one), a malformed
//! value is skipped.

use std::hash::{Hash, Hasher};

use openidea_plugin::host;
use serde::Deserialize;

/// The prefix of every history key (`views::log_panel::history::HISTORY_BASE`).
const HISTORY_BASE: &str = "history";

/// One statement inside a snapshot (the writer's `StoredEntry`).
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Entry {
    /// 1-based line of the statement in the log it came from.
    #[serde(default)]
    pub line: usize,
    /// The rendered statement — what the history row shows and copies.
    pub sql: String,
    /// `File.java:line` / `class#method` as the panel resolved it.
    #[serde(default)]
    pub location: String,
}

/// One stored snapshot, as the panel wrote it.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Snapshot {
    /// `sql-log-20261201-101500.log`, or the name the capture used.
    pub name: String,
    /// UTC `YYYYMMDD-HHMMSS`.
    #[serde(default)]
    pub saved: String,
    /// Size of the log the statements came from.
    #[serde(default)]
    pub bytes: usize,
    /// Statements the panel counted.
    #[serde(default)]
    pub count: usize,
    /// The rendered statements — the only thing there is to search.
    #[serde(default)]
    pub entries: Vec<Entry>,
}

impl Snapshot {
    /// True when the snapshot holds statements.
    pub fn has_entries(&self) -> bool {
        !self.entries.is_empty()
    }
}

/// The per-project scope token: `{:016x}` of the hashed project root.
pub fn scope_key(root: &str) -> String {
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    root.hash(&mut hasher);
    format!("{:016x}", hasher.finish())
}

/// The key prefix of one project's snapshots.
pub fn prefix(scope: &str) -> String {
    format!("{HISTORY_BASE}.{scope}.file.")
}

/// Every searchable snapshot of the project rooted at `root`, newest first.
///
/// Storage errors and malformed values are dropped: a broken snapshot must not
/// fail the search (the panel's own listing behaves the same way). A value with
/// no statements is dropped too — it is not history.
pub fn snapshots(root: &str) -> Vec<Snapshot> {
    let prefix = prefix(&scope_key(root));
    let mut keys = host::storage::keys(&prefix).unwrap_or_default();
    keys.sort();
    keys.into_iter()
        .rev()
        .filter_map(|key| host::storage::get(&key).ok().flatten())
        .filter_map(|encoded| serde_json::from_str::<Snapshot>(&encoded).ok())
        .filter(Snapshot::has_entries)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use openidea_plugin::mock::MockHost;

    fn store_snapshot(root: &str, id: &str, snapshot: &str) {
        let key = format!("{}{id}", prefix(&scope_key(root)));
        host::storage::set(&key, snapshot).expect("the mock grants storage");
    }

    #[test]
    fn the_prefix_is_the_documented_shape() {
        let scope = scope_key("/project");
        assert_eq!(scope.len(), 16, "16 hex characters: {scope}");
        assert!(scope.chars().all(|c| c.is_ascii_hexdigit()));
        assert_eq!(prefix(&scope), format!("history.{scope}.file."));
    }

    #[test]
    fn two_roots_get_different_scopes_and_one_root_is_stable() {
        assert_eq!(scope_key("/project"), scope_key("/project"));
        assert_ne!(scope_key("/project"), scope_key("/other"));
    }

    #[test]
    fn snapshots_are_read_newest_first_and_tolerate_the_documented_shape() {
        let _host = MockHost::install();
        let root = "/project";
        store_snapshot(
            root,
            "00000001",
            r#"{"name":"a.log","saved":"20261201-101500","bytes":9,"count":1,"entries":[{"line":1,"sql":"SELECT 1"}]}"#,
        );
        // A snapshot written by a later build may carry an extra field.
        store_snapshot(
            root,
            "00000002",
            r#"{"name":"b.log","saved":"20261201-101600","bytes":9,"count":1,"entries":[{"line":1,"sql":"SELECT 2"}],"extra":true}"#,
        );
        let found = snapshots(root);
        assert_eq!(found.len(), 2);
        assert_eq!(found[0].name, "b.log", "newest first");
        assert_eq!(found[1].entries[0].sql, "SELECT 1");
    }

    #[test]
    fn the_shape_carries_statements() {
        // What this build writes: the rendered statements.
        let _host = MockHost::install();
        store_snapshot(
            "/project",
            "00000001",
            r#"{"name":"a.log","saved":"20261201-101500","bytes":900,"count":2,"entries":[{"line":1,"time":"-","duration_ms":3.5,"source":{"class_name":"c.UserMapper","class_simple":"UserMapper","method":"selectById"},"location":"UserMapper.java:12","sql":"SELECT id FROM users WHERE id = 1"},{"line":3,"time":"-","sql":"DELETE FROM users WHERE id = 2"}]}"#,
        );
        let found = snapshots("/project");
        assert_eq!(found.len(), 1);
        assert!(found[0].has_entries());
        assert_eq!(found[0].entries.len(), 2);
        assert_eq!(found[0].entries[0].line, 1);
        assert_eq!(found[0].entries[0].sql, "SELECT id FROM users WHERE id = 1");
        assert_eq!(found[0].entries[0].location, "UserMapper.java:12");
        // Absent optional fields default rather than failing the whole read.
        assert_eq!(found[0].entries[1].location, "");
    }

    #[test]
    fn a_snapshot_without_statements_is_not_returned() {
        // `entries` decides. A value carrying raw text instead — whatever that
        // text is, a `.java` or a real log — is not history here, and the panel
        // does not list it either (one answer, two surfaces).
        let _host = MockHost::install();
        store_snapshot(
            "/project",
            "00000001",
            &serde_json::json!({
                "name": "UserServiceImpl.java.log",
                "saved": "20261205-093000",
                "bytes": 10379,
                "count": 19,
                "text": crate::core::log::source_file::SERVICE_IMPL_FIXTURE,
            })
            .to_string(),
        );
        store_snapshot(
            "/project",
            "00000002",
            r#"{"name":"panel-acceptance.log","saved":"20261205-094000","count":1,"text":"Preparing: SELECT 1 FROM dual"}"#,
        );
        // The one value with statements is what survives.
        store_snapshot(
            "/project",
            "00000003",
            r#"{"name":"saved.log","saved":"20261206-100000","count":1,"entries":[{"line":2,"sql":"SELECT 1 FROM dual"}]}"#,
        );
        let found = snapshots("/project");
        assert_eq!(found.len(), 1, "only the snapshot with statements");
        assert_eq!(found[0].name, "saved.log");
    }

    #[test]
    fn a_malformed_snapshot_is_skipped_not_fatal() {
        let _host = MockHost::install();
        let root = "/project";
        store_snapshot(root, "00000001", "{not json");
        store_snapshot(
            root,
            "00000002",
            r#"{"name":"ok.log","entries":[{"line":1,"sql":"SELECT 1"}]}"#,
        );
        let found = snapshots(root);
        assert_eq!(found.len(), 1, "the broken one is dropped");
        assert_eq!(found[0].name, "ok.log");
        assert_eq!(found[0].count, 0, "absent fields default");
    }

    #[test]
    fn another_projects_snapshots_are_invisible() {
        let _host = MockHost::install();
        store_snapshot(
            "/project-a",
            "00000001",
            r#"{"name":"a.log","entries":[{"line":1,"sql":"SELECT 1"}]}"#,
        );
        store_snapshot(
            "/project-b",
            "00000001",
            r#"{"name":"b.log","entries":[{"line":1,"sql":"SELECT 2"}]}"#,
        );
        let found = snapshots("/project-a");
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].name, "a.log");
    }
}
