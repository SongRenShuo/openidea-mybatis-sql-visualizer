//! `sqlv_explain`: format an EXPLAIN result, or run one (裁决 4 / D-02).
//!
//! Three cases, in the order they are tried:
//!
//! - `execute: true` with `sql` + `connection`: the plugin starts its bundled
//!   engine (`process:java`) and runs a **read-only** `EXPLAIN`, returning the
//!   plan the database produced. Writes, DDL and multi-statement input are
//!   refused before any process is spawned (`explain.reject.*`), and an engine
//!   that cannot be used degrades to `unresolved` with
//!   `engine.explain.unavailable` — never a fabricated plan;
//! - the caller passes the result it already obtained: it is formatted as a
//!   table (MySQL row shape) or a tree (nested plan shape) and returned as
//!   `exact` text;
//! - neither: `unresolved` with `engine.explain.unavailable`.
//!
//! `readOnly` stays true: `EXPLAIN` is a plan, not an execution, and the tool
//! cannot be talked into running anything else.

use serde::Deserialize;
use serde_json::{Map, Value, json};

use crate::execute::explain::{self, ExplainResult};
use crate::mcp::contract::{invalid, parse_args, success};
use crate::sidecar::proto::{ConnSpec, DEFAULT_EXPLAIN_TIMEOUT_MS};

const KEY_EXPLAIN_UNAVAILABLE: &str = "engine.explain.unavailable";

/// The connection an `execute: true` call opens.
///
/// A `url` may be given directly; otherwise `host` + `database` are assembled
/// into one for `dialect`. Exactly one of the two forms is accepted — building
/// a URL from a half-filled host/port set would be a guess.
#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct ConnectionArg {
    #[serde(default)]
    url: Option<String>,
    #[serde(default)]
    host: Option<String>,
    #[serde(default)]
    port: Option<u16>,
    #[serde(default)]
    database: Option<String>,
    #[serde(default)]
    user: Option<String>,
    #[serde(default)]
    password: Option<String>,
    #[serde(default)]
    timeout_ms: Option<u64>,
}

impl ConnectionArg {
    /// The JDBC URL, or the reason it cannot be assembled.
    fn jdbc_url(&self, dialect: &str) -> Result<String, String> {
        let url = self.url.as_deref().map(str::trim).filter(|u| !u.is_empty());
        if let Some(url) = url {
            if self.host.is_some() || self.database.is_some() {
                return Err(
                    "give either connection.url or connection.host+database, not both".to_string(),
                );
            }
            return Ok(url.to_string());
        }
        let host = self
            .host
            .as_deref()
            .map(str::trim)
            .filter(|h| !h.is_empty())
            .ok_or_else(|| "connection needs url, or host and database".to_string())?;
        let database = self
            .database
            .as_deref()
            .map(str::trim)
            .filter(|d| !d.is_empty())
            .ok_or_else(|| "connection needs url, or host and database".to_string())?;
        let port = self.port.map(|port| format!(":{port}")).unwrap_or_default();
        let prefix = jdbc_prefix(dialect).ok_or_else(|| {
            format!("no JDBC URL shape for dialect `{dialect}`; pass connection.url instead")
        })?;
        Ok(format!("{prefix}://{host}{port}/{database}"))
    }
}

/// The JDBC URL prefix for a dialect name, for the dialects whose
/// `//host[:port]/database` shape is unambiguous.
///
/// Deliberately short: Oracle's thin URL is `…:@host:port:sid`, SQL Server's
/// carries `;databaseName=`, and both would be guessed wrong from
/// host/port/database, so those dialects must supply `connection.url`.
fn jdbc_prefix(dialect: &str) -> Option<&'static str> {
    match dialect.to_ascii_lowercase().as_str() {
        "mysql" => Some("jdbc:mysql"),
        "postgresql" | "postgres" => Some("jdbc:postgresql"),
        "mariadb" => Some("jdbc:mariadb"),
        _ => None,
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
enum Layout {
    Table,
    Tree,
}

impl Layout {
    fn as_str(self) -> &'static str {
        match self {
            Layout::Table => "table",
            Layout::Tree => "tree",
        }
    }
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct Args {
    #[serde(default)]
    result: Option<Value>,
    #[serde(default)]
    format: Option<Layout>,
    /// Run the plan instead of formatting one.
    #[serde(default)]
    execute: bool,
    /// The statement to run (`execute: true` only).
    #[serde(default)]
    sql: Option<String>,
    /// The dialect label and, for `host`+`database` connections, the URL shape.
    #[serde(default)]
    dialect: Option<String>,
    /// Where to run it (`execute: true` only).
    #[serde(default)]
    connection: Option<ConnectionArg>,
}

pub fn run(arguments: &str) -> String {
    let args = match parse_args::<Args>(arguments) {
        Ok(args) => args,
        Err(failure) => return failure,
    };
    let layout = args.format.unwrap_or(Layout::Table);
    if args.execute {
        return execute(&args);
    }
    if args.sql.is_some() || args.connection.is_some() {
        return invalid("sql and connection only apply with execute=true");
    }
    match args.result {
        None | Some(Value::Null) => success(
            "unresolved",
            json!({
                "available": false,
                "format": layout.as_str(),
                "text": "",
                "message_keys": [KEY_EXPLAIN_UNAVAILABLE],
            }),
        ),
        Some(value @ (Value::Array(_) | Value::Object(_))) => {
            let text = match (&value, layout) {
                (Value::Array(rows), Layout::Table) => table_text(rows),
                (Value::Array(rows), Layout::Tree) => tree_rows(rows),
                (Value::Object(map), Layout::Tree) => tree_object(map),
                (Value::Object(map), Layout::Table) => table_object(map),
                _ => unreachable!("the match arm only admits arrays and objects"),
            };
            success(
                "exact",
                json!({
                    "available": true,
                    "format": layout.as_str(),
                    "text": text,
                }),
            )
        }
        Some(other) => invalid(format!(
            "result must be an object, an array or null; got {}",
            crate::mcp::contract::json_type(&other)
        )),
    }
}

/// The `execute: true` branch: really run the plan through the sidecar.
///
/// Every outcome is `confidence`-tagged: only a plan the database produced is
/// `exact`. A refusal keeps `executed: false` so the caller can tell "we never
/// asked the database" from "the database said no".
fn execute(args: &Args) -> String {
    let Some(sql) = args
        .sql
        .as_deref()
        .map(str::trim)
        .filter(|sql| !sql.is_empty())
    else {
        return invalid("execute=true needs sql");
    };
    let Some(connection) = args.connection.as_ref() else {
        return invalid("execute=true needs connection (url, or host and database)");
    };
    let dialect = args
        .dialect
        .as_deref()
        .map(str::trim)
        .filter(|dialect| !dialect.is_empty())
        .unwrap_or("MySQL")
        .to_string();
    let url = match connection.jdbc_url(&dialect) {
        Ok(url) => url,
        Err(reason) => return invalid(reason),
    };
    let conn = ConnSpec {
        url,
        user: connection.user.clone().unwrap_or_default(),
        password: connection.password.clone().unwrap_or_default(),
        timeout_ms: connection
            .timeout_ms
            .unwrap_or(DEFAULT_EXPLAIN_TIMEOUT_MS)
            .clamp(500, 600_000),
    };
    match explain::run_explain(sql, &dialect, &conn) {
        ExplainResult::Plan(plan) => success(
            "exact",
            json!({
                "available": true,
                "executed": true,
                "format": match plan.format {
                    explain::ExplainFormat::Json => "json",
                    explain::ExplainFormat::Xml => "xml",
                    explain::ExplainFormat::Text => "text",
                },
                "dialect": plan.dialect,
                "text": plan.plan,
            }),
        ),
        unanswered => success(
            "unresolved",
            json!({
                "available": false,
                "executed": false,
                "format": args.format.unwrap_or(Layout::Table).as_str(),
                "text": "",
                "message_keys": unanswered.message_keys(),
                "detail": unanswered.detail(),
            }),
        ),
    }
}

fn table_text(rows: &[Value]) -> String {
    let mut columns: Vec<String> = Vec::new();
    for row in rows {
        if let Some(map) = row.as_object() {
            for key in map.keys() {
                if !columns.iter().any(|column| column == key) {
                    columns.push(key.clone());
                }
            }
        }
    }
    if columns.is_empty() {
        return rows.iter().map(cell_text).collect::<Vec<_>>().join("\n");
    }
    let mut lines = Vec::with_capacity(rows.len() + 2);
    lines.push(columns.join(" | "));
    lines.push(
        columns
            .iter()
            .map(|_| "---")
            .collect::<Vec<_>>()
            .join(" | "),
    );
    for row in rows {
        let cells = columns
            .iter()
            .map(|column| row.get(column).map(cell_text).unwrap_or_default())
            .collect::<Vec<_>>();
        lines.push(cells.join(" | "));
    }
    lines.join("\n")
}

fn table_object(map: &Map<String, Value>) -> String {
    map.iter()
        .map(|(key, value)| format!("{key}: {}", cell_text(value)))
        .collect::<Vec<_>>()
        .join("\n")
}

fn tree_rows(rows: &[Value]) -> String {
    let mut lines = Vec::new();
    for row in rows {
        render_node(row, 0, &mut lines);
    }
    lines.join("\n")
}

fn tree_object(map: &Map<String, Value>) -> String {
    let mut lines = Vec::new();
    render_node(&Value::Object(map.clone()), 0, &mut lines);
    lines.join("\n")
}

fn render_node(value: &Value, depth: usize, lines: &mut Vec<String>) {
    match value {
        Value::Object(map) => {
            if let Some(plan) = map.get("Plan").or_else(|| map.get("plan")) {
                node_line(plan, depth, lines);
                for (key, item) in map {
                    if key == "Plan" || key == "plan" {
                        continue;
                    }
                    render_detail(key, item, depth + 1, lines);
                }
                return;
            }
            for (key, item) in map {
                render_detail(key, item, depth, lines);
            }
        }
        Value::Array(items) => {
            for item in items {
                render_node(item, depth, lines);
            }
        }
        other => lines.push(format!("{}{}", indent(depth), cell_text(other))),
    }
}

fn node_line(value: &Value, depth: usize, lines: &mut Vec<String>) {
    let Some(map) = value.as_object() else {
        lines.push(format!("{}{}", indent(depth), cell_text(value)));
        return;
    };
    let mut label = map
        .get("Node Type")
        .or_else(|| map.get("node_type"))
        .or_else(|| map.get("type"))
        .and_then(Value::as_str)
        .unwrap_or("Plan")
        .to_string();
    if let Some(relation) = map
        .get("Relation Name")
        .or_else(|| map.get("relation_name"))
        .and_then(Value::as_str)
    {
        label.push_str(" on ");
        label.push_str(relation);
    }
    if let Some(cost) = map.get("Total Cost").or_else(|| map.get("total_cost")) {
        label.push_str(&format!(" (cost={})", cell_text(cost)));
    }
    lines.push(format!("{}{}", indent(depth), label));
    for child_key in ["Plans", "plans", "children"] {
        if let Some(Value::Array(children)) = map.get(child_key) {
            for child in children {
                node_line(child, depth + 1, lines);
            }
            break;
        }
    }
    for (key, item) in map {
        if matches!(
            key.as_str(),
            "Node Type"
                | "node_type"
                | "type"
                | "Relation Name"
                | "relation_name"
                | "Total Cost"
                | "total_cost"
                | "Plans"
                | "plans"
                | "children"
        ) {
            continue;
        }
        render_detail(key, item, depth + 1, lines);
    }
}

fn render_detail(key: &str, value: &Value, depth: usize, lines: &mut Vec<String>) {
    match value {
        Value::Object(_) | Value::Array(_) => {
            lines.push(format!("{}{key}:", indent(depth)));
            render_node(value, depth + 1, lines);
        }
        other => lines.push(format!("{}{key}: {}", indent(depth), cell_text(other))),
    }
}

fn cell_text(value: &Value) -> String {
    match value {
        Value::Null => "NULL".to_string(),
        Value::String(text) => text.clone(),
        other => other.to_string(),
    }
}

fn indent(depth: usize) -> String {
    "  ".repeat(depth)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn call(args: Value) -> Value {
        serde_json::from_str(&run(&args.to_string())).expect("valid JSON")
    }

    // ---- execute=true: the gate (裁决 4) ----

    #[test]
    fn execute_needs_a_statement_and_a_connection() {
        for args in [
            json!({ "execute": true }),
            json!({ "execute": true, "sql": "  " }),
            json!({ "execute": true, "sql": "SELECT 1" }),
            json!({ "execute": true, "sql": "SELECT 1", "connection": { "host": "db" } }),
            json!({ "execute": true, "sql": "SELECT 1", "connection": { "password": "x" } }),
        ] {
            let response = call(args.clone());
            assert_eq!(response["ok"], false, "{args} -> {response}");
            assert_eq!(response["error"]["code"], "invalid_arguments", "{args}");
        }
    }

    #[test]
    fn a_write_is_refused_structurally_and_never_marks_the_call_executed() {
        // No MockHost: the refusal happens before any process is spawned, so
        // reaching `host::` here would panic — which is the guarantee.
        for sql in [
            "DELETE FROM users WHERE id = 1",
            "UPDATE users SET name = 'x'",
            "DROP TABLE users",
            "SELECT 1; DELETE FROM users",
        ] {
            let response = call(json!({
                "execute": true,
                "sql": sql,
                "connection": { "url": "jdbc:mysql://db:3306/app", "user": "u", "password": "p" }
            }));
            assert_eq!(response["ok"], true, "{sql} -> {response}");
            assert_eq!(response["confidence"], "unresolved", "{sql} -> {response}");
            assert_eq!(response["data"]["executed"], false, "{sql} -> {response}");
            assert_eq!(response["data"]["text"], "", "no plan for a refusal");
            let keys = response["data"]["message_keys"]
                .as_array()
                .expect("message keys")
                .iter()
                .filter_map(Value::as_str)
                .collect::<Vec<_>>();
            assert!(
                keys.iter()
                    .any(|key| *key == "explain.reject.writeStatement"
                        || *key == "explain.reject.multiStatement"),
                "{sql} -> {keys:?}"
            );
        }
    }

    #[test]
    fn a_url_and_a_host_together_are_rejected_instead_of_guessed() {
        let response = call(json!({
            "execute": true,
            "sql": "SELECT 1",
            "connection": { "url": "jdbc:mysql://db/app", "host": "db", "database": "app" }
        }));
        assert_eq!(response["error"]["code"], "invalid_arguments", "{response}");
        assert!(
            response["error"]["detail"]["reason"]
                .as_str()
                .is_some_and(|reason| reason.contains("either")),
            "{response}"
        );
    }

    #[test]
    fn an_unknown_dialect_needs_an_explicit_url() {
        let response = call(json!({
            "execute": true,
            "sql": "SELECT 1",
            "dialect": "DB2",
            "connection": { "host": "db", "database": "app" }
        }));
        assert_eq!(response["error"]["code"], "invalid_arguments", "{response}");
        assert!(
            response["error"]["detail"]["reason"]
                .as_str()
                .is_some_and(|reason| reason.contains("DB2")),
            "{response}"
        );
    }

    #[test]
    fn without_an_engine_the_call_degrades_with_the_unavailable_key() {
        let _host = openidea_plugin::mock::MockHost::install();
        let response = call(json!({
            "execute": true,
            "sql": "SELECT 1",
            "dialect": "MySQL",
            "connection": {
                "url": "jdbc:mysql://db:3306/app",
                "user": "auditor",
                "password": "s3cr3t-pass"
            }
        }));
        assert_eq!(response["ok"], true, "{response}");
        assert_eq!(response["confidence"], "unresolved");
        assert_eq!(response["data"]["available"], false);
        assert_eq!(response["data"]["executed"], false);
        assert_eq!(
            response["data"]["message_keys"][0],
            "engine.explain.unavailable"
        );
        let text = response.to_string();
        assert!(
            !text.contains("s3cr3t-pass") && !text.contains("jdbc:mysql"),
            "neither the password nor the URL may echo back: {text}"
        );
    }

    // ---- the connection argument ----

    #[test]
    fn the_jdbc_url_is_assembled_only_for_known_shapes() {
        let with_port = ConnectionArg {
            host: Some("db".into()),
            port: Some(3306),
            database: Some("app".into()),
            ..Default::default()
        };
        assert_eq!(
            with_port.jdbc_url("MySQL").unwrap(),
            "jdbc:mysql://db:3306/app"
        );
        let without_port = ConnectionArg {
            host: Some("db".into()),
            database: Some("app".into()),
            ..Default::default()
        };
        assert_eq!(
            without_port.jdbc_url("PostgreSQL").unwrap(),
            "jdbc:postgresql://db/app"
        );
        // Oracle's thin URL and SQL Server's `;databaseName=` shape would be
        // guessed wrong, so those dialects must bring their own url.
        assert!(without_port.jdbc_url("Oracle").is_err());
        assert!(without_port.jdbc_url("SQLServer").is_err());
        assert!(without_port.jdbc_url("CubeDB").is_err());
    }

    #[test]
    fn an_explicit_url_wins_and_needs_no_dialect() {
        let url_only = ConnectionArg {
            url: Some("jdbc:sqlserver://db:1433;databaseName=app".into()),
            ..Default::default()
        };
        assert_eq!(
            url_only.jdbc_url("SQLServer").unwrap(),
            "jdbc:sqlserver://db:1433;databaseName=app"
        );
    }

    // ---- the formatting branch keeps its old behaviour ----

    #[test]
    fn sql_without_execute_is_an_argument_error() {
        let response = call(json!({ "sql": "SELECT 1" }));
        assert_eq!(response["error"]["code"], "invalid_arguments", "{response}");
    }
}
