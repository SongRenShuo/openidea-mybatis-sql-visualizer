//! EXPLAIN through the host's already-connected data sources (T-数据库打通).
//!
//! API 1.21's `Project::database_execute_query` executes a statement and hands
//! back columns/rows; it has no EXPLAIN mode. This module does the three things
//! the callers must not do twice or in the wrong order:
//!
//! 1. resolve a `sourceId` — explicit wins; otherwise a single connected source
//!    is selected silently (and named in the report), several are an error;
//! 2. gate **first**, then wrap the gated query per driver. Wrapping here (not
//!    forwarding the caller's own `EXPLAIN ANALYZE …`) is what guarantees the
//!    database never sees `ANALYZE`, which would really execute the query;
//! 3. execute with the host's row cap and surface `has_more` as `truncated`.
//!
//! No credentials are accepted or stored: the source id is the only input.

use std::fmt::Write as _;

use openidea_plugin::{ConnectedDataSource, DatabaseQueryColumn, Project};

use super::{ExplainError, ExplainFormat, ExplainNode, ExplainPlan, read_only_query};

/// The host clamps `max_rows` to `1..=1000`; ask for the cap so the report can
/// say exactly how many rows it holds, and render `has_more` as `truncated`.
pub const MAX_EXPLAIN_ROWS: u32 = 1000;

const KEY_SOURCE: &str = "explain.error.connection";
const KEY_DIALECT: &str = "explain.reject.dialect";
const KEY_HOST: &str = "explain.error.other";

/// Why no host plan could be produced. Every variant carries a stable i18n key
/// and a readable reason; none of them fabricates a plan.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HostPlanError {
    NoProject,
    NoConnectedSource,
    AmbiguousSources(Vec<String>),
    Refused(ExplainError),
    UnsupportedDialect(String),
    Host(String),
}

impl HostPlanError {
    pub fn message_key(&self) -> &'static str {
        match self {
            HostPlanError::Refused(error) => error.message_key,
            HostPlanError::UnsupportedDialect(_) => KEY_DIALECT,
            HostPlanError::Host(_) => KEY_HOST,
            HostPlanError::NoProject
            | HostPlanError::NoConnectedSource
            | HostPlanError::AmbiguousSources(_) => KEY_SOURCE,
        }
    }

    /// A bilingual, concrete reason. The key stays visible next to it in the
    /// report, so a reader can act on either the translation or the detail.
    pub fn reason(&self) -> String {
        self.reason_text()
    }

    /// What the reader can do about it (D-23).
    ///
    /// The report used to end with one sentence for every case — "pass
    /// `connection` to `sqlv_explain`" — which is the wrong advice when the
    /// problem is a dialect the host cannot explain at all. One actionable line
    /// per case, in the same bilingual form as [`reason`](Self::reason).
    pub fn next_step(&self) -> &'static str {
        match self {
            HostPlanError::NoProject => {
                "open the project this window belongs to, then run the command again / 先打开项目，再重跑这条命令"
            }
            HostPlanError::NoConnectedSource => {
                "connect a data source in the Database tool window (View | Tool Windows | Database), then run the command again / 在 Database 工具窗连接一个数据源后重跑"
            }
            HostPlanError::AmbiguousSources(_) => {
                "pass `sourceId` with the connection you mean (the list above names them) / 用 `sourceId` 指明要用哪个连接（上面已列出）"
            }
            HostPlanError::Refused(_) => {
                "the statement is not a plain read; send a SELECT/WITH/VALUES/TABLE query without EXPLAIN / 换成普通只读查询，不要自带 EXPLAIN"
            }
            HostPlanError::UnsupportedDialect(_) => {
                "this dialect's plan needs a second statement the host cannot issue: run EXPLAIN by hand in the Query Console, or use sqlv_explain with a connection / 这个方言的计划要第二条语句，宿主拿不到：在 Query Console 里手跑 EXPLAIN，或用带连接的 sqlv_explain"
            }
            HostPlanError::Host(_) => {
                "the database refused the EXPLAIN; the detail above is the database's own message / 数据库拒绝了这次 EXPLAIN，上面一行是数据库自己的原因"
            }
        }
    }

    fn reason_text(&self) -> String {
        match self {
            HostPlanError::NoProject => {
                "没有打开的项目，拿不到宿主已连接数据源 / no project is open in this window".into()
            }
            HostPlanError::NoConnectedSource => {
                "没有已连接数据源；请先在 Database 工具窗连接一个源 / no connected data source"
                    .into()
            }
            HostPlanError::AmbiguousSources(sources) => format!(
                "请指定 sourceId；可选源 / specify sourceId; available: {}",
                sources.join(", ")
            ),
            HostPlanError::Refused(error) => error.detail.clone(),
            HostPlanError::UnsupportedDialect(detail) => detail.clone(),
            HostPlanError::Host(detail) => {
                format!("宿主执行失败 / host execute-query failed: {detail}")
            }
        }
    }
}

/// Where the statement will run. The report names an auto-selected source so
/// a silent choice is never a hidden one.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SourceChoice {
    Explicit(String),
    Auto {
        source_id: String,
        name: String,
        driver: String,
    },
}

impl SourceChoice {
    pub fn source_id(&self) -> &str {
        match self {
            SourceChoice::Explicit(id) => id,
            SourceChoice::Auto { source_id, .. } => source_id,
        }
    }

    /// The driver of an auto-selected source; an explicit id carries no extra
    /// metadata, so its dialect comes from the caller.
    pub fn driver(&self) -> Option<&str> {
        match self {
            SourceChoice::Explicit(_) => None,
            SourceChoice::Auto { driver, .. } if !driver.trim().is_empty() => Some(driver.trim()),
            SourceChoice::Auto { .. } => None,
        }
    }

    /// `id (name)`, the form used in the "please specify sourceId" list.
    pub fn label(&self) -> String {
        match self {
            SourceChoice::Explicit(id) => id.clone(),
            SourceChoice::Auto {
                source_id, name, ..
            } if name.trim().is_empty() => source_id.clone(),
            SourceChoice::Auto {
                source_id, name, ..
            } => format!("{source_id} ({name})"),
        }
    }

    /// The line that makes an automatic choice explicit in the report.
    pub fn auto_note(&self) -> Option<String> {
        match self {
            SourceChoice::Auto {
                source_id, name, ..
            } => {
                let shown = if name.trim().is_empty() {
                    source_id.clone()
                } else {
                    format!("{name} [{source_id}]")
                };
                Some(format!("已选用 {shown}（唯一已连接数据源，auto-selected）"))
            }
            SourceChoice::Explicit(_) => None,
        }
    }
}

/// Explicit id wins. Without one, exactly one connected source is used; zero
/// or several are refused instead of guessed.
pub fn select_source(
    explicit: Option<&str>,
    sources: &[ConnectedDataSource],
) -> Result<SourceChoice, HostPlanError> {
    if let Some(id) = explicit.map(str::trim).filter(|id| !id.is_empty()) {
        return Ok(SourceChoice::Explicit(id.to_string()));
    }
    match sources {
        [] => Err(HostPlanError::NoConnectedSource),
        [only] => Ok(SourceChoice::Auto {
            source_id: only.source_id.clone(),
            name: only.name.clone(),
            driver: only.driver.clone(),
        }),
        many => Err(HostPlanError::AmbiguousSources(
            many.iter()
                .map(|source| {
                    if source.name.trim().is_empty() {
                        source.source_id.clone()
                    } else {
                        format!("{} ({})", source.source_id, source.name)
                    }
                })
                .collect(),
        )),
    }
}

/// The statement actually sent to the host, plus the format its plan rows use.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WrappedExplain {
    pub sql: String,
    pub format: ExplainFormat,
    pub dialect: String,
}

/// Gate **first**, then wrap by driver.
///
/// MySQL/MariaDB and PostgreSQL are supported; Oracle and SQL Server are
/// refused structurally because a single host `execute-query` cannot retrieve
/// their plan (Oracle needs a second read of `PLAN_TABLE`, SQL Server puts the
/// plan in a second result set). `read_only_query` strips any caller-supplied
/// `EXPLAIN`/`ANALYZE` wrapper, so the wrapped SQL is always `EXPLAIN <query>`
/// or `EXPLAIN (FORMAT JSON) <query>` — never `EXPLAIN ANALYZE`.
pub fn wrap_explain(sql: &str, driver: &str) -> Result<WrappedExplain, HostPlanError> {
    let query = read_only_query(sql).map_err(HostPlanError::Refused)?;
    let dialect = driver.trim();
    let (wrapped, format) = match dialect.to_ascii_lowercase().as_str() {
        "mysql" | "mariadb" => (format!("EXPLAIN {query}"), ExplainFormat::Text),
        "postgresql" | "postgres" => (
            format!("EXPLAIN (FORMAT JSON) {query}"),
            ExplainFormat::Json,
        ),
        "oracle" => {
            return Err(HostPlanError::UnsupportedDialect(
                "Oracle 的 EXPLAIN PLAN FOR 会写 PLAN_TABLE，还要第二条语句读计划；宿主单次 execute-query 拿不到，不假装拿到计划 / Oracle EXPLAIN PLAN FOR writes PLAN_TABLE and needs a second statement".into(),
            ));
        }
        "sqlserver" | "mssql" | "sql_server" | "sql server" => {
            return Err(HostPlanError::UnsupportedDialect(
                "SQL Server 的 SHOWPLAN/STATISTICS XML 是多结果集，计划在第二集；宿主单次 execute-query 拿不到，不假装拿到计划 / SQL Server SHOWPLAN XML is a second result set".into(),
            ));
        }
        other => {
            return Err(HostPlanError::UnsupportedDialect(format!(
                "本版未支持方言 `{other}` 的宿主 EXPLAIN，不把普通查询结果当成计划 / no host EXPLAIN wrapper for dialect `{other}`"
            )));
        }
    };
    Ok(WrappedExplain {
        sql: wrapped,
        format,
        dialect: dialect.to_string(),
    })
}

/// A plan made of the rows the database really returned.
#[derive(Debug, Clone)]
pub struct HostPlan {
    pub source: SourceChoice,
    pub dialect: String,
    pub wrapped_sql: String,
    pub columns: Vec<DatabaseQueryColumn>,
    pub rows: Vec<Vec<Option<String>>>,
    pub has_more: bool,
    pub elapsed_ms: u64,
    pub format: ExplainFormat,
}

impl HostPlan {
    /// One host call, with the row cap surfaced by `has_more`. No second query
    /// is issued when rows are truncated: the report says so instead.
    pub fn execute(
        project: &Project,
        source: &SourceChoice,
        wrapped: &WrappedExplain,
    ) -> Result<Self, HostPlanError> {
        let result = project
            .database_execute_query(source.source_id(), &wrapped.sql, Some(MAX_EXPLAIN_ROWS))
            .map_err(|error| HostPlanError::Host(format!("{error:?}")))?;
        Ok(Self {
            source: source.clone(),
            dialect: wrapped.dialect.clone(),
            wrapped_sql: wrapped.sql.clone(),
            columns: result.columns,
            rows: result.rows,
            has_more: result.has_more,
            elapsed_ms: result.elapsed_ms,
            format: wrapped.format,
        })
    }

    pub fn truncated(&self) -> bool {
        self.has_more
    }

    pub fn format_name(&self) -> &'static str {
        match self.format {
            ExplainFormat::Json => "json",
            ExplainFormat::Xml => "xml",
            ExplainFormat::Text => "table",
        }
    }

    /// Reuse the existing plan model rather than inventing a second one. Host
    /// EXPLAIN columns are dialect-defined, so they cannot be forced into the
    /// engine's fixed seven-column `ExplainRow`; `plan` carries the verbatim
    /// rendered table and `format` carries its encoding.
    ///
    /// `tree` is filled from the rows (D-02b): a PG `FORMAT JSON` plan becomes
    /// the node tree PostgreSQL itself describes, and MySQL's table form is
    /// folded by `id` / `select_type` into one node per select. Before this the
    /// tree was always empty, so a preview panel had nothing to draw for a host
    /// plan and could only show the table text.
    pub fn plan(&self) -> ExplainPlan {
        ExplainPlan {
            dialect: self.dialect.clone(),
            tree: self.tree(),
            table: Vec::new(),
            format: self.format,
            plan: self.table_text(),
        }
    }

    /// The tree view of the rows, per encoding.
    fn tree(&self) -> Vec<ExplainNode> {
        match self.format {
            ExplainFormat::Json => self.json_tree(),
            // `Xml` has no host wrapper (Oracle / SQL Server are refused in
            // `wrap_explain`), so anything that is not JSON is the table form.
            ExplainFormat::Text | ExplainFormat::Xml => self.table_tree(),
        }
    }

    /// A PostgreSQL `EXPLAIN (FORMAT JSON)` plan: one row, one cell, the whole
    /// plan as JSON text — `[{"Plan": {…}, "Planning Time": …}]`.
    ///
    /// The node count matches the number of `Plan` objects in the JSON: every
    /// object with a `Node Type` is one node, and `Plans` is its children. A
    /// cell that is not JSON, or has no `Plan`, yields no tree rather than a
    /// made-up one.
    fn json_tree(&self) -> Vec<ExplainNode> {
        let Some(text) = self
            .rows
            .first()
            .and_then(|row| row.iter().flatten().find(|cell| !cell.trim().is_empty()))
        else {
            return Vec::new();
        };
        let Ok(value) = serde_json::from_str::<serde_json::Value>(text.trim()) else {
            return Vec::new();
        };
        // The outer array wraps one entry per statement; a single-statement
        // EXPLAIN has exactly one.
        let entry = value
            .as_array()
            .and_then(|items| items.first())
            .unwrap_or(&value);
        let plan = entry.get("Plan").unwrap_or(entry);
        pg_node(plan, 0).into_iter().collect()
    }

    /// MySQL / MariaDB `EXPLAIN` as a table: fold the rows by `id`, which is the
    /// select number, and label each node with its `select_type`
    /// (`PRIMARY`, `SUBQUERY`, `DERIVED` …).
    ///
    /// The first select is the root; every other select hangs off it, and the
    /// remaining rows of a select are its children — which is the shape the
    /// plan really has, and is what a tree view needs to be worth drawing.
    fn table_tree(&self) -> Vec<ExplainNode> {
        let Some(id_col) = self.column_index("id") else {
            // No `id` column (an engine we do not know): every row is a
            // sibling, exactly like the engine's own flat tree.
            return (0..self.rows.len())
                .map(|index| self.row_node(index, 0))
                .collect();
        };
        let select_type_col = self.column_index("select_type");
        // Consecutive rows with the same `id` are one select.
        let mut groups: Vec<(Option<String>, Vec<usize>)> = Vec::new();
        for index in 0..self.rows.len() {
            let id = self.cell(index, id_col);
            match groups.last_mut() {
                Some((last, rows)) if *last == id => rows.push(index),
                _ => groups.push((id, vec![index])),
            }
        }
        let mut groups = groups.into_iter();
        let Some((id, rows)) = groups.next() else {
            return Vec::new();
        };
        let mut root = self.select_node(id, rows, select_type_col, 0);
        for (id, rows) in groups {
            root.children
                .push(self.select_node(id, rows, select_type_col, 1));
        }
        vec![root]
    }

    /// One select: `select_type` as the label, its first row's summary as the
    /// detail, and the select's remaining rows as children.
    fn select_node(
        &self,
        id: Option<String>,
        rows: Vec<usize>,
        select_type_col: Option<usize>,
        depth: u32,
    ) -> ExplainNode {
        let label = select_type_col
            .and_then(|col| self.cell(rows[0], col))
            .filter(|text| !text.trim().is_empty())
            .unwrap_or_else(|| format!("select #{}", id.as_deref().unwrap_or("?").trim()));
        let children = rows[1..]
            .iter()
            .map(|index| self.row_node(*index, depth + 1))
            .collect();
        ExplainNode {
            depth,
            label,
            detail: self.row_summary(rows[0]),
            children,
        }
    }

    /// One table row as a leaf: the table name as the label, the plan's own
    /// columns as the detail.
    fn row_node(&self, index: usize, depth: u32) -> ExplainNode {
        ExplainNode {
            depth,
            label: self
                .cell(index, self.column_index("table").unwrap_or(usize::MAX))
                .filter(|text| !text.trim().is_empty())
                .unwrap_or_else(|| "row".to_string()),
            detail: self.row_summary(index),
            children: Vec::new(),
        }
    }

    /// The columns a reader scans first, in order, as `key=value` pairs.
    fn row_summary(&self, index: usize) -> String {
        let mut parts = Vec::new();
        for name in ["type", "key", "rows", "filtered", "Extra"] {
            let Some(col) = self.column_index(name) else {
                continue;
            };
            let Some(value) = self.cell(index, col) else {
                continue;
            };
            if value.trim().is_empty() {
                continue;
            }
            parts.push(format!("{name}={value}"));
        }
        parts.join(" ")
    }

    /// The index of a column by name, case-insensitively.
    fn column_index(&self, name: &str) -> Option<usize> {
        self.columns
            .iter()
            .position(|column| column.name.eq_ignore_ascii_case(name))
    }

    /// One cell of one row, `None` for a NULL or a short row.
    fn cell(&self, row: usize, column: usize) -> Option<String> {
        self.rows
            .get(row)?
            .get(column)?
            .as_deref()
            .map(str::to_owned)
    }

    /// The columns/rows as text — the `text` field of the MCP result and the
    /// table block of the command's Output report.
    pub fn table_text(&self) -> String {
        let mut lines = Vec::with_capacity(self.rows.len() + 2);
        lines.push(
            self.columns
                .iter()
                .map(|column| column.name.as_str())
                .collect::<Vec<_>>()
                .join(" | "),
        );
        lines.push(
            self.columns
                .iter()
                .map(|_| "---")
                .collect::<Vec<_>>()
                .join(" | "),
        );
        for row in &self.rows {
            lines.push(
                row.iter()
                    .map(|cell| cell.as_deref().unwrap_or("NULL"))
                    .collect::<Vec<_>>()
                    .join(" | "),
            );
        }
        lines.join("\n")
    }

    /// Append the full verdict block to a report that already printed its
    /// header (and therefore already printed `dialect:`).
    pub fn render(&self, text: &mut String) {
        let _ = writeln!(text, "verdict: executed");
        let _ = writeln!(text, "source-id: {}", self.source.source_id());
        if let Some(note) = self.source.auto_note() {
            let _ = writeln!(text, "selected: {note}");
        }
        let _ = writeln!(text, "rows: {}", self.rows.len());
        let _ = writeln!(text, "truncated: {}", self.truncated());
        let _ = writeln!(text, "elapsed: {}ms", self.elapsed_ms);
        let _ = writeln!(text, "format: {}", self.format_name());
        let _ = writeln!(text, "{}", self.table_text());
    }
}

/// One PostgreSQL plan object as a tree node, recursively.
///
/// `Node Type` is what makes an object a plan node — an object without it (the
/// outer `{"Plan": …, "Planning Time": …}` wrapper, or a stray field) is not
/// counted, which is what keeps the node count equal to the number of `Plan`
/// objects in the JSON.
fn pg_node(value: &serde_json::Value, depth: u32) -> Option<ExplainNode> {
    let node_type = value.get("Node Type")?.as_str()?;
    let label = match value.get("Relation Name").and_then(|name| name.as_str()) {
        Some(relation) => format!("{node_type} on {relation}"),
        None => node_type.to_string(),
    };
    let mut parts = Vec::new();
    for (key, label) in [
        ("Startup Cost", "startup"),
        ("Total Cost", "cost"),
        ("Plan Rows", "rows"),
        ("Actual Rows", "actual"),
        ("Actual Total Time", "time"),
    ] {
        if let Some(number) = value.get(key).and_then(|value| value.as_f64()) {
            parts.push(format!("{label}={number}"));
        }
    }
    if let Some(filter) = value.get("Filter").and_then(|filter| filter.as_str()) {
        parts.push(format!("filter={filter}"));
    }
    let children = value
        .get("Plans")
        .and_then(|plans| plans.as_array())
        .map(|plans| {
            plans
                .iter()
                .filter_map(|child| pg_node(child, depth + 1))
                .collect()
        })
        .unwrap_or_default();
    Some(ExplainNode {
        depth,
        label,
        detail: parts.join(" "),
        children,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn source(id: &str, driver: &str) -> ConnectedDataSource {
        ConnectedDataSource {
            source_id: id.into(),
            name: format!("DB {id}"),
            driver: driver.into(),
            database: None,
        }
    }

    // ---- source resolution (拍板 4) ----

    #[test]
    fn an_explicit_source_id_wins_over_the_connected_list() {
        let choice = select_source(Some("  explicit  "), &[source("only", "mysql")]).unwrap();
        assert_eq!(choice.source_id(), "explicit");
        assert_eq!(choice.auto_note(), None);
    }

    #[test]
    fn a_single_connected_source_is_selected_and_named() {
        let choice = select_source(None, &[source("only", "mysql")]).unwrap();
        assert_eq!(choice.source_id(), "only");
        assert_eq!(choice.driver(), Some("mysql"));
        assert!(
            choice.auto_note().unwrap().contains("已选用 DB only"),
            "{choice:?}"
        );
    }

    #[test]
    fn zero_sources_and_several_sources_are_both_refused_without_guessing() {
        assert_eq!(
            select_source(None, &[]).unwrap_err(),
            HostPlanError::NoConnectedSource
        );
        let error =
            select_source(None, &[source("a", "mysql"), source("b", "postgresql")]).unwrap_err();
        let reason = error.reason();
        let HostPlanError::AmbiguousSources(list) = &error else {
            panic!("{error:?}");
        };
        assert_eq!(list, &vec!["a (DB a)", "b (DB b)"]);
        assert!(reason.contains("请指定 sourceId"));
    }

    // ---- gate before wrap (铁律 2) ----

    #[test]
    fn a_write_is_refused_before_it_can_be_wrapped_for_the_host() {
        for sql in [
            "DELETE FROM users WHERE id = 1",
            "DROP TABLE users",
            "SELECT 1; DELETE FROM users",
        ] {
            let error = wrap_explain(sql, "mysql").unwrap_err();
            assert!(
                matches!(error, HostPlanError::Refused(_)),
                "{sql} -> {error:?}"
            );
        }
    }

    #[test]
    fn dialect_wrapping_is_exact_and_never_contains_analyze() {
        let mysql = wrap_explain("SELECT * FROM t WHERE id = 1", "MySQL").unwrap();
        assert_eq!(mysql.sql, "EXPLAIN SELECT * FROM t WHERE id = 1");
        assert_eq!(mysql.format, ExplainFormat::Text);
        let pg = wrap_explain("SELECT * FROM t WHERE id = 1", "PostgreSQL").unwrap();
        assert_eq!(pg.sql, "EXPLAIN (FORMAT JSON) SELECT * FROM t WHERE id = 1");
        assert_eq!(pg.format, ExplainFormat::Json);
        // Even if the caller brought an EXPLAIN ANALYZE, the gated query is
        // rewrapped without it — ANALYZE would really execute the statement.
        // Each row is `(input, the query the caller actually wrote)`: the
        // statement sent must be `EXPLAIN ` plus exactly that query, in the
        // caller's own case (the gate is not a normaliser).
        for (sql, bare) in [
            ("EXPLAIN ANALYZE SELECT * FROM t", "SELECT * FROM t"),
            (
                "EXPLAIN (ANALYZE, FORMAT JSON) SELECT * FROM t",
                "SELECT * FROM t",
            ),
            (
                "EXPLAIN (ANALYZE, BUFFERS) SELECT * FROM t",
                "SELECT * FROM t",
            ),
            ("explain analyze select * from t", "select * from t"),
            ("EXPLAIN ANALYSE SELECT * FROM t", "SELECT * FROM t"),
            (
                "EXPLAIN (FORMAT JSON) ANALYZE SELECT * FROM t",
                "SELECT * FROM t",
            ),
            ("EXPLAIN (ANALYZE) /*x*/ SELECT * FROM t", "SELECT * FROM t"),
            ("EXPLAIN /*c*/ ANALYZE SELECT * FROM t", "SELECT * FROM t"),
        ] {
            for driver in ["mysql", "postgresql"] {
                let wrapped = wrap_explain(sql, driver).unwrap();
                let lowered = wrapped.sql.to_ascii_lowercase();
                assert!(
                    !lowered.contains("analyze") && !lowered.contains("analyse"),
                    "{sql} / {driver} -> {wrapped:?}"
                );
                assert!(
                    wrapped.sql.starts_with("EXPLAIN "),
                    "{sql} / {driver} -> {wrapped:?}"
                );
            }
            let wrapped = wrap_explain(sql, "mysql").unwrap();
            assert_eq!(wrapped.sql, format!("EXPLAIN {bare}"), "{sql}");
        }
    }

    #[test]
    fn an_explain_behind_a_leading_comment_is_refused_not_rewrapped() {
        // `EXPLAIN /*c*/ EXPLAIN ANALYZE …` must never be what gets sent.
        for sql in [
            "/*c*/ EXPLAIN ANALYZE SELECT * FROM t",
            "-- lead\nEXPLAIN ANALYZE SELECT * FROM t",
            "# lead\nEXPLAIN ANALYZE SELECT * FROM t",
        ] {
            for driver in ["mysql", "postgresql"] {
                let wrapped = wrap_explain(sql, driver);
                assert!(
                    matches!(wrapped, Err(HostPlanError::Refused(_))),
                    "{sql} / {driver} -> {wrapped:?}"
                );
            }
        }
    }

    #[test]
    fn a_plain_parameterised_query_still_goes_through_unchanged() {
        let wrapped = wrap_explain("SELECT * FROM t WHERE id = ?", "mysql").unwrap();
        assert_eq!(wrapped.sql, "EXPLAIN SELECT * FROM t WHERE id = ?");
    }

    #[test]
    fn oracle_and_sql_server_are_refused_structurally() {
        for driver in ["oracle", "SQL Server", "mssql"] {
            let error = wrap_explain("SELECT 1", driver).unwrap_err();
            let HostPlanError::UnsupportedDialect(detail) = &error else {
                panic!("{driver} -> {error:?}");
            };
            assert_eq!(error.message_key(), "explain.reject.dialect");
            assert!(detail.contains("execute-query"), "{driver} -> {detail}");
        }
    }

    // ---- has_more / row cap (铁律 4) ----

    #[test]
    fn a_truncated_result_is_reported_not_silently_refetched() {
        let host = openidea_plugin::mock::MockHost::install();
        host.set_connected_data_sources("/project", vec![source("only", "mysql")]);
        let wrapped = wrap_explain("SELECT 1", "mysql").unwrap();
        let result = openidea_plugin::DatabaseQueryResult {
            columns: vec![openidea_plugin::DatabaseQueryColumn {
                name: "id".into(),
                type_name: "bigint".into(),
            }],
            rows: vec![vec![Some("1".into())]],
            has_more: true,
            elapsed_ms: 7,
            ..Default::default()
        };
        host.set_database_query_result("/project", "only", &wrapped.sql, result);
        let project = openidea_plugin::host::invoking_project().unwrap();
        let plan =
            HostPlan::execute(&project, &SourceChoice::Explicit("only".into()), &wrapped).unwrap();
        assert!(plan.truncated());
        assert_eq!(plan.rows.len(), 1, "no second query, no silent refill");
        assert_eq!(plan.format_name(), "table");
        let mut text = String::new();
        plan.render(&mut text);
        assert!(text.contains("truncated: true"), "{text}");
        assert!(text.contains("rows: 1"), "{text}");
        assert!(text.contains("id\n---\n1"), "{text}");
        let reused = plan.plan();
        assert_eq!(reused.format, ExplainFormat::Text);
        assert!(
            reused.plan.contains("id\n---\n1"),
            "reuses ExplainPlan: {reused:?}"
        );
    }

    #[test]
    fn the_row_cap_is_the_host_maximum() {
        assert_eq!(MAX_EXPLAIN_ROWS, 1000);
    }

    // ---- R7：清单与文案一致性 ----

    #[test]
    fn the_database_query_purpose_no_longer_claims_the_plugin_never_runs_sql() {
        let manifest = include_str!("../../plugin.toml");
        let line = manifest
            .lines()
            .find(|line| line.contains("\"database.query\" ="))
            .expect("database.query purpose line");
        assert!(
            line.contains("EXPLAIN") && line.contains("read-only"),
            "the purpose must describe the new read-only host EXPLAIN: {line}"
        );
        assert!(
            !line.contains("never runs a statement of its own"),
            "the stale claim must be gone: {line}"
        );
        let zh = include_str!("../../locales/zh-CN.json");
        assert!(
            zh.contains("经宿主已连接数据源执行只读 EXPLAIN"),
            "the Chinese capability text must be updated too"
        );
    }

    // ---- the tree view (D-02b) -------------------------------------------

    /// A host plan with no tree was the gap: the preview had only the table
    /// text. Build one for a plan we control — the tree is derived from rows,
    /// so a hand-made `HostPlan` is a real fixture.
    fn host_plan(
        format: ExplainFormat,
        columns: &[&str],
        rows: Vec<Vec<Option<&str>>>,
    ) -> HostPlan {
        HostPlan {
            source: SourceChoice::Explicit("db".to_string()),
            dialect: if format == ExplainFormat::Json {
                "PostgreSQL".to_string()
            } else {
                "MySQL".to_string()
            },
            wrapped_sql: "EXPLAIN SELECT 1".to_string(),
            columns: columns
                .iter()
                .map(|name| DatabaseQueryColumn {
                    name: (*name).to_string(),
                    type_name: String::new(),
                })
                .collect(),
            rows: rows
                .into_iter()
                .map(|row| {
                    row.into_iter()
                        .map(|cell| cell.map(str::to_string))
                        .collect()
                })
                .collect(),
            has_more: false,
            elapsed_ms: 3,
            format,
        }
    }

    /// A PostgreSQL `FORMAT JSON` plan: the node count is the number of `Plan`
    /// objects in the JSON, and the shape is the one PostgreSQL describes.
    #[test]
    fn a_postgres_json_plan_becomes_the_tree_it_describes() {
        // Shaped like a real `EXPLAIN (FORMAT JSON)` answer: the whole plan in
        // one cell, an outer array, and the `Plan` object inside it.
        let plan = r#"[{"Plan":{"Node Type":"Hash Join","Startup Cost":1.2,"Total Cost":42.5,"Plan Rows":100,"Plans":[{"Node Type":"Seq Scan","Relation Name":"users","Total Cost":10.0,"Plan Rows":50,"Filter":"(id > 1)"},{"Node Type":"Hash","Total Cost":5.0,"Plan Rows":10,"Plans":[{"Node Type":"Seq Scan","Relation Name":"orders","Total Cost":2.0,"Plan Rows":10}]}]},"Planning Time":0.12}]"#;
        let host = host_plan(ExplainFormat::Json, &["QUERY PLAN"], vec![vec![Some(plan)]]);
        let tree = host.plan().tree;
        assert_eq!(tree.len(), 1, "one root: {tree:?}");
        let root = &tree[0];
        assert_eq!(root.depth, 0);
        assert_eq!(root.label, "Hash Join");
        assert!(root.detail.contains("cost=42.5"), "{}", root.detail);
        assert!(root.detail.contains("rows=100"), "{}", root.detail);
        assert_eq!(root.children.len(), 2, "the two Plans entries");

        let seq_scan = &root.children[0];
        assert_eq!(seq_scan.label, "Seq Scan on users");
        assert_eq!(seq_scan.depth, 1);
        assert!(
            seq_scan.detail.contains("filter=(id > 1)"),
            "{}",
            seq_scan.detail
        );
        assert!(seq_scan.children.is_empty());

        let hash = &root.children[1];
        assert_eq!(hash.label, "Hash");
        assert_eq!(hash.children.len(), 1);
        assert_eq!(hash.children[0].label, "Seq Scan on orders");
        assert_eq!(hash.children[0].depth, 2);

        // The count matches the number of `Node Type` objects in the JSON: the
        // assertion is on the JSON itself, not on a second copy of the parser.
        let counted = count_plan_nodes(&serde_json::from_str::<serde_json::Value>(plan).unwrap());
        assert_eq!(count_nodes(&tree), counted, "one tree node per Plan object");
        assert_eq!(counted, 4);
    }

    /// MySQL's table form folds by `id`: one node per select, labelled with its
    /// `select_type`, and the subquery's rows hang off the primary one.
    #[test]
    fn a_mysql_table_plan_folds_into_a_tree_by_select() {
        let host = host_plan(
            ExplainFormat::Text,
            &["id", "select_type", "table", "type", "key", "rows", "Extra"],
            vec![
                vec![
                    Some("1"),
                    Some("PRIMARY"),
                    Some("users"),
                    Some("ALL"),
                    None,
                    Some("1000"),
                    Some("Using where"),
                ],
                vec![
                    Some("1"),
                    Some("PRIMARY"),
                    Some("orders"),
                    Some("ref"),
                    Some("idx_user"),
                    Some("3"),
                    None,
                ],
                vec![
                    Some("2"),
                    Some("SUBQUERY"),
                    Some("roles"),
                    Some("index"),
                    Some("PRIMARY"),
                    Some("5"),
                    Some("Using index"),
                ],
            ],
        );
        let plan = host.plan();
        assert_eq!(plan.tree.len(), 1, "one root select: {:?}", plan.tree);
        let root = &plan.tree[0];
        assert_eq!(root.label, "PRIMARY");
        assert_eq!(root.depth, 0);
        assert!(root.detail.contains("type=ALL"), "{}", root.detail);
        assert!(root.detail.contains("rows=1000"), "{}", root.detail);
        assert!(root.detail.contains("Extra=Using where"), "{}", root.detail);
        // The second row of the same select, then the subquery.
        assert_eq!(root.children.len(), 2, "{:?}", root.children);
        assert_eq!(root.children[0].label, "orders");
        assert!(root.children[0].detail.contains("key=idx_user"));
        assert_eq!(root.children[1].label, "SUBQUERY");
        assert_eq!(root.children[1].depth, 1);
        // The subquery is one row, so the node *is* that row: its own summary
        // carries the table and the index it used.
        assert!(
            root.children[1].detail.contains("type=index"),
            "{}",
            root.children[1].detail
        );
        assert!(root.children[1].children.is_empty());
        // The table view is unchanged: the text the MCP result carries.
        assert!(plan.plan.contains("PRIMARY | users"), "{}", plan.plan);
    }

    /// A plan whose rows carry no `id` column (an engine we do not know) is a
    /// flat tree — the rows are siblings, exactly like the engine's own.
    #[test]
    fn a_table_plan_without_an_id_column_stays_flat() {
        let host = host_plan(
            ExplainFormat::Text,
            &["operation", "object"],
            vec![
                vec![Some("scan"), Some("users")],
                vec![Some("join"), Some("orders")],
            ],
        );
        let tree = host.plan().tree;
        assert_eq!(tree.len(), 2);
        assert!(
            tree.iter()
                .all(|node| node.depth == 0 && node.children.is_empty())
        );
        // No recognised column: the label falls back rather than inventing one.
        assert_eq!(tree[0].label, "row");
    }

    /// A cell that is not the JSON we expect yields no tree rather than a
    /// made-up one, and the table text still carries what the database said.
    #[test]
    fn a_json_plan_this_side_cannot_read_yields_no_tree() {
        for cell in [
            "not json at all",
            "[]",
            "[{\"Planning Time\": 0.1}]",
            "[{\"Plan\": {}}]",
        ] {
            let host = host_plan(ExplainFormat::Json, &["QUERY PLAN"], vec![vec![Some(cell)]]);
            let plan = host.plan();
            assert!(plan.tree.is_empty(), "{cell} -> {:?}", plan.tree);
            assert!(plan.plan.contains(cell), "the table text keeps the cell");
        }
    }

    /// The plan is serializable now (D-02b): a preview panel can consume the
    /// tree without a second projection on this side.
    #[test]
    fn the_plan_and_its_tree_serialize() {
        let host = host_plan(
            ExplainFormat::Text,
            &["id", "select_type", "table", "type"],
            vec![vec![Some("1"), Some("PRIMARY"), Some("users"), Some("ALL")]],
        );
        let value = serde_json::to_value(host.plan()).expect("serializes");
        assert_eq!(value["tree"][0]["label"], "PRIMARY");
        assert_eq!(value["tree"][0]["depth"], 0);
        assert_eq!(value["format"], "text");
    }

    fn count_nodes(nodes: &[ExplainNode]) -> usize {
        nodes
            .iter()
            .map(|node| 1 + count_nodes(&node.children))
            .sum()
    }

    fn count_plan_nodes(value: &serde_json::Value) -> usize {
        match value {
            serde_json::Value::Object(object) => {
                let own = usize::from(object.contains_key("Node Type"));
                own + object.values().map(count_plan_nodes).sum::<usize>()
            }
            serde_json::Value::Array(items) => items.iter().map(count_plan_nodes).sum(),
            _ => 0,
        }
    }
}
