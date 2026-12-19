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

use super::{ExplainError, ExplainFormat, ExplainPlan, read_only_query};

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
    pub fn plan(&self) -> ExplainPlan {
        ExplainPlan {
            dialect: self.dialect.clone(),
            tree: Vec::new(),
            table: Vec::new(),
            format: self.format,
            plan: self.table_text(),
        }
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
}
