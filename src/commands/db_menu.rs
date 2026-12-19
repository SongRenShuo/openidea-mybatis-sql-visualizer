//! What the Database tool window's four context menus hand a command (API 1.21).
//!
//! API 1.20 gave the plugin one menu, `database.table.context`. API 1.21 adds
//! three more — `database.source.context`, `database.schema.context` and
//! `database.column.context` — and each names its own selection in its own
//! shape (`ide-extension/src/features/plugins/uiPoints.tsx` builds them):
//!
//! | menu | argument |
//! | --- | --- |
//! | `database.table.context` | `{"tables":[{"sourceId","catalog","schema","table","kind","driver"}]}` |
//! | `database.source.context` | `{"sources":[{"sourceId","name","driver","readOnly"}]}` |
//! | `database.schema.context` | `{"schemas":[{"sourceId","catalog","schema","kind","driver"}]}` |
//! | `database.column.context` | `{"columns":[{"sourceId","catalog","schema","table","column","typeName","nullable","primaryKey","foreignKey","driver"}]}` |
//!
//! None of them carries connection settings or credentials. A table may also be
//! passed bare (`{"sourceId":…,"table":…}`) by a user typing the command by
//! hand, which is what [`crate::commands::describe_table`] already accepts; this
//! module accepts the same.
//!
//! ## Why one parser for both commands
//!
//! `Open in Query Console` and `View Table Data` read overlapping selections
//! (a table node, a column node's table), so the parse and the "which one do I
//! act on" rule live here instead of in each command. The rule: **one console,
//! one grid** — the first selected node is the one acted on and the rest are
//! counted, because opening three consoles for three ticked tables leaves the
//! last one showing and silently discards the other two.

use openidea_plugin::{DatabaseTableRef, Invocation};
use serde::Deserialize;

use crate::commands::common::{self, CliError};

/// The first selected node of whatever the menu passed, plus how many it left.
#[derive(Debug, Clone)]
pub struct ConsolePlan {
    pub source_id: String,
    /// The statement to prefill; `None` opens the console empty.
    pub sql: Option<String>,
    /// The schema to switch the console to, when the selection names one.
    pub schema: Option<String>,
    /// What to call the selection in the notification and the Output line.
    pub label: String,
    /// The node's own descriptive fields (`kind=table, driver=postgres,
    /// source=pg:inventory`), for the Output line — the same ones the menu's
    /// `when` clauses see. Empty when the host sent none.
    pub detail: String,
    /// Selected nodes that were not acted on (0 for the usual single click).
    pub ignored: usize,
}

/// A table to open the native data grid for.
#[derive(Debug, Clone)]
pub struct TablePlan {
    pub table: DatabaseTableRef,
    pub label: String,
    /// See [`ConsolePlan::detail`].
    pub detail: String,
    pub ignored: usize,
}

/// What statement a table (or column) node prefills the console with (D-31).
///
/// `Select` is the menu's own behaviour and the default; `Explain` and `Count`
/// are the two extra table-node menu items. All three are **typed into** the
/// console and never run — see [`crate::commands::open_query_console`].
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ConsoleKind {
    /// `SELECT * FROM t` — the plain "Open in Query Console".
    #[default]
    Select,
    /// `EXPLAIN SELECT * FROM t` — the same statement, asking for its plan.
    Explain,
    /// `SELECT COUNT(*) FROM t` — how many rows the table has.
    Count,
}

/// The `kind` the argument carries, if any.
///
/// Read on its own (not through [`Argument`]) so a menu item can add
/// `"kind":"explain"` to the host's own selection JSON without changing what
/// `view-table-data` sees. Anything unrecognised is `Select`: a typo must not
/// make the command refuse a selection the host produced.
pub fn parse_console_kind(ctx: &Invocation, arg: Option<&str>) -> Result<ConsoleKind, CliError> {
    #[derive(Deserialize)]
    struct KindArgument {
        #[serde(default)]
        kind: Option<ConsoleKind>,
    }
    // A malformed argument is `parse`'s refusal to make, with its own message;
    // here it only means "no kind".
    let Ok(argument) = common::json_arg::<KindArgument>(ctx, arg) else {
        return Ok(ConsoleKind::Select);
    };
    Ok(argument.kind.unwrap_or_default())
}

/// Parses the host's menu argument (or a hand-typed one).
pub fn parse(ctx: &Invocation, arg: Option<&str>) -> Result<Selection, CliError> {
    let argument = common::json_arg::<Argument>(ctx, arg)?;
    let selection = match argument {
        Argument::Tables(list) => Selection::Tables(list.tables),
        Argument::Sources(list) => Selection::Sources(list.sources),
        Argument::Schemas(list) => Selection::Schemas(list.schemas),
        Argument::Columns(list) => Selection::Columns(list.columns),
        Argument::Table(table) => Selection::Tables(vec![table]),
    };
    if selection.len() == 0 {
        return Err(CliError::new(
            common::KEY_EMPTY_ARG,
            "the selection is empty; tick a node in the Database tool window",
        ));
    }
    selection.validate()?;
    Ok(selection)
}

/// The parsed selection, one variant per menu.
#[derive(Debug, Clone)]
pub enum Selection {
    Tables(Vec<TableNode>),
    Sources(Vec<SourceNode>),
    Schemas(Vec<SchemaNode>),
    Columns(Vec<ColumnNode>),
}

impl Selection {
    pub fn len(&self) -> usize {
        match self {
            Self::Tables(list) => list.len(),
            Self::Sources(list) => list.len(),
            Self::Schemas(list) => list.len(),
            Self::Columns(list) => list.len(),
        }
    }

    /// The name of the menu the selection came from, for a refusal's detail.
    pub fn kind(&self) -> &'static str {
        match self {
            Self::Tables(_) => "tables",
            Self::Sources(_) => "sources",
            Self::Schemas(_) => "schemas",
            Self::Columns(_) => "columns",
        }
    }

    /// Refuses a selection the host could never have produced, naming the entry:
    /// a missing `sourceId` must not turn into a "not found" from the host, which
    /// would blame the data source.
    fn validate(&self) -> Result<(), CliError> {
        let sources: Vec<&str> = match self {
            Self::Tables(list) => list.iter().map(|node| node.source_id.as_str()).collect(),
            Self::Sources(list) => list.iter().map(|node| node.source_id.as_str()).collect(),
            Self::Schemas(list) => list.iter().map(|node| node.source_id.as_str()).collect(),
            Self::Columns(list) => list.iter().map(|node| node.source_id.as_str()).collect(),
        };
        for (index, source) in sources.iter().enumerate() {
            if source.trim().is_empty() {
                return Err(CliError::new(
                    common::KEY_JSON_INVALID,
                    format!(
                        "{}[{index}] has no `sourceId`; pass the host's selection through unchanged",
                        self.kind()
                    ),
                ));
            }
        }
        Ok(())
    }

    /// The console to open: the first selected node, with the statement this
    /// plugin would type for it (never run — see
    /// [`crate::commands::open_query_console`]). `kind` picks which statement a
    /// table-node menu item asked for
    /// (D-31): `SELECT *` (the default), `EXPLAIN SELECT *`, or `SELECT COUNT(*)`.
    ///
    /// A source or a schema names no table, so no kind can write a statement
    /// for it — those open an empty console exactly as before.
    pub fn console_plan_with(&self, kind: ConsoleKind) -> Result<ConsolePlan, CliError> {
        let ignored = self.len().saturating_sub(1);
        let plan = match self {
            Self::Tables(list) => {
                let node = &list[0];
                let sql = match kind {
                    ConsoleKind::Select => node.select_all(),
                    ConsoleKind::Explain => node.explain_select(),
                    ConsoleKind::Count => node.count_select(),
                };
                ConsolePlan {
                    source_id: node.source_id.clone(),
                    sql,
                    schema: non_empty(&node.schema),
                    label: node.label(),
                    detail: node.detail(),
                    ignored,
                }
            }
            // A source says nothing about which schema to type against, so the
            // console opens on the source with no statement.
            Self::Sources(list) => {
                let node = &list[0];
                ConsolePlan {
                    source_id: node.source_id.clone(),
                    sql: None,
                    schema: None,
                    label: node.label(),
                    detail: node.detail(),
                    ignored,
                }
            }
            // A schema is exactly what `open_console`'s third argument switches
            // to; there is no table to write a statement about.
            Self::Schemas(list) => {
                let node = &list[0];
                ConsolePlan {
                    source_id: node.source_id.clone(),
                    sql: None,
                    schema: non_empty(&node.schema),
                    label: node.label(),
                    detail: node.detail(),
                    ignored,
                }
            }
            Self::Columns(list) => {
                let node = &list[0];
                let sql = match kind {
                    ConsoleKind::Select => node.select_column(),
                    ConsoleKind::Explain => node.explain_column(),
                    ConsoleKind::Count => node.count_column(),
                };
                ConsolePlan {
                    source_id: node.source_id.clone(),
                    sql,
                    schema: non_empty(&node.schema),
                    label: node.label(),
                    detail: node.detail(),
                    ignored,
                }
            }
        };
        Ok(plan)
    }

    /// The table whose data grid to open. A column node names the table it
    /// belongs to, so `View Table Data` works there too; a source or a schema
    /// names no table, so it is refused rather than guessed.
    pub fn table_plan(&self) -> Result<TablePlan, CliError> {
        match self {
            Self::Tables(list) => {
                let node = &list[0];
                Ok(TablePlan {
                    table: node.reference(),
                    label: node.label(),
                    detail: node.detail(),
                    ignored: self.len().saturating_sub(1),
                })
            }
            Self::Columns(list) => {
                let node = &list[0];
                Ok(TablePlan {
                    table: node.reference(),
                    label: reference_label(&node.schema, &node.table),
                    detail: node.detail(),
                    ignored: self.len().saturating_sub(1),
                })
            }
            other => Err(CliError::new(
                common::KEY_EMPTY_ARG,
                format!(
                    "`View Table Data` needs a table or a column, not a {} selection",
                    other.kind()
                ),
            )),
        }
    }
}

/// `schema.table`, or the bare table name when the source has no schema. Used
/// in the generated statement and in the label, so both agree.
fn qualified(schema: &str, table: &str) -> String {
    let table = table.trim();
    let schema = schema.trim();
    if schema.is_empty() {
        table.to_string()
    } else {
        format!("{schema}.{table}")
    }
}

/// `public.users`, or the bare table name when the source reports no schema.
pub fn reference_label(schema: &str, table: &str) -> String {
    qualified(schema, table)
}

/// ` (kind=table, driver=postgres, source=pg:inventory)` — every field the node
/// actually carried, in a stable order. Empty when it carried none.
///
/// These are the host's own field names (the ones its menu `when` clauses use),
/// so a bug report's line can be matched against the node that produced it.
fn details(parts: &[(&str, Option<&str>)]) -> String {
    let listed: Vec<String> = parts
        .iter()
        .filter_map(|(name, value)| {
            let value = (*value)?.trim();
            if value.is_empty() {
                None
            } else {
                Some(format!("{name}={value}"))
            }
        })
        .collect();
    if listed.is_empty() {
        String::new()
    } else {
        format!(" ({})", listed.join(", "))
    }
}

/// `Some(text)` for a non-blank string: the host reports a schema-less source as
/// `""`, and passing `Some("")` would ask the console to switch to nothing.
fn non_empty(text: &str) -> Option<String> {
    let text = text.trim();
    if text.is_empty() {
        None
    } else {
        Some(text.to_string())
    }
}

#[derive(Debug, Deserialize)]
#[serde(untagged)]
enum Argument {
    Tables(TablesArgument),
    Sources(SourcesArgument),
    Schemas(SchemasArgument),
    Columns(ColumnsArgument),
    /// A single table on its own, for a hand-typed argument.
    Table(TableNode),
}

#[derive(Debug, Deserialize)]
struct TablesArgument {
    tables: Vec<TableNode>,
}

#[derive(Debug, Deserialize)]
struct SourcesArgument {
    sources: Vec<SourceNode>,
}

#[derive(Debug, Deserialize)]
struct SchemasArgument {
    schemas: Vec<SchemaNode>,
}

#[derive(Debug, Deserialize)]
struct ColumnsArgument {
    columns: Vec<ColumnNode>,
}

/// One selected table. The host's own field names, plus `kind` / `driver`, which
/// describe the node the user right-clicked and are not used for a host call.
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TableNode {
    #[serde(alias = "source_id")]
    pub source_id: String,
    #[serde(default)]
    pub catalog: Option<String>,
    /// Required by the host's `table-ref`, but empty for sources without
    /// schemas; never invented here.
    #[serde(default)]
    pub schema: String,
    #[serde(default)]
    pub table: String,
    #[serde(default)]
    pub kind: Option<String>,
    #[serde(default)]
    pub driver: Option<String>,
}

impl TableNode {
    /// The host call's argument, field for field.
    pub fn reference(&self) -> DatabaseTableRef {
        DatabaseTableRef {
            source_id: self.source_id.clone(),
            catalog: self.catalog.clone(),
            schema: self.schema.clone(),
            table: self.table.clone(),
        }
    }

    pub fn label(&self) -> String {
        reference_label(&self.schema, &self.table)
    }

    /// ` (kind=table, driver=postgres, catalog=inventory, source=pg:inventory)`.
    pub fn detail(&self) -> String {
        details(&[
            ("kind", self.kind.as_deref()),
            ("driver", self.driver.as_deref()),
            ("catalog", self.catalog.as_deref()),
            ("source", Some(self.source_id.as_str())),
        ])
    }

    /// `SELECT * FROM public.users`.
    ///
    /// Nothing is quoted: the identifier quoting a dialect wants (`"…"`,
    /// `` `…` ``, `[…]`) differs per driver and a wrong guess is worse than none.
    /// The statement is only ever *typed into* a console — see
    /// [`crate::commands::open_query_console`] — so the user can fix a reserved
    /// word before pressing Run.
    pub fn select_all(&self) -> Option<String> {
        let table = self.table.trim();
        if table.is_empty() {
            return None;
        }
        Some(format!("SELECT * FROM {}", qualified(&self.schema, table)))
    }

    /// `EXPLAIN SELECT * FROM public.users` (D-31).
    ///
    /// The same statement as [`select_all`](Self::select_all) with `EXPLAIN` in
    /// front: the user asked for this table's plan, and the console is where
    /// they can edit it before pressing Run. It is **not** run here.
    pub fn explain_select(&self) -> Option<String> {
        self.select_all().map(|sql| format!("EXPLAIN {sql}"))
    }

    /// `SELECT COUNT(*) FROM public.users` (D-31).
    pub fn count_select(&self) -> Option<String> {
        let table = self.table.trim();
        if table.is_empty() {
            return None;
        }
        Some(format!(
            "SELECT COUNT(*) FROM {}",
            qualified(&self.schema, table)
        ))
    }
}

/// One selected data source.
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SourceNode {
    #[serde(alias = "source_id")]
    pub source_id: String,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub driver: Option<String>,
    #[serde(default)]
    pub read_only: Option<bool>,
}

impl SourceNode {
    fn label(&self) -> String {
        let name = self.name.trim();
        if name.is_empty() {
            self.source_id.clone()
        } else {
            name.to_string()
        }
    }

    /// ` (driver=postgres, readOnly=false, source=pg:inventory)`.
    pub fn detail(&self) -> String {
        let read_only = self
            .read_only
            .map(|value| if value { "true" } else { "false" });
        details(&[
            ("driver", self.driver.as_deref()),
            ("readOnly", read_only),
            ("source", Some(self.source_id.as_str())),
        ])
    }
}

/// One selected schema (or database, for drivers that call it that).
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SchemaNode {
    #[serde(alias = "source_id")]
    pub source_id: String,
    #[serde(default)]
    pub catalog: Option<String>,
    #[serde(default)]
    pub schema: String,
    #[serde(default)]
    pub kind: Option<String>,
    #[serde(default)]
    pub driver: Option<String>,
}

impl SchemaNode {
    fn label(&self) -> String {
        let schema = self.schema.trim();
        if schema.is_empty() {
            self.source_id.clone()
        } else {
            schema.to_string()
        }
    }

    /// ` (kind=schema, driver=postgres, catalog=inventory, source=pg:inventory)`.
    pub fn detail(&self) -> String {
        details(&[
            ("kind", self.kind.as_deref()),
            ("driver", self.driver.as_deref()),
            ("catalog", self.catalog.as_deref()),
            ("source", Some(self.source_id.as_str())),
        ])
    }
}

/// One selected column. It names the table it belongs to, which is what lets
/// `View Table Data` work from a column node.
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ColumnNode {
    #[serde(alias = "source_id")]
    pub source_id: String,
    #[serde(default)]
    pub catalog: Option<String>,
    #[serde(default)]
    pub schema: String,
    #[serde(default)]
    pub table: String,
    #[serde(default)]
    pub column: String,
    #[serde(default)]
    pub type_name: Option<String>,
    #[serde(default)]
    pub nullable: Option<bool>,
    #[serde(default)]
    pub primary_key: Option<bool>,
    #[serde(default)]
    pub foreign_key: Option<bool>,
    #[serde(default)]
    pub driver: Option<String>,
}

impl ColumnNode {
    /// The table the column belongs to.
    pub fn reference(&self) -> DatabaseTableRef {
        DatabaseTableRef {
            source_id: self.source_id.clone(),
            catalog: self.catalog.clone(),
            schema: self.schema.clone(),
            table: self.table.clone(),
        }
    }

    fn label(&self) -> String {
        let column = self.column.trim();
        if column.is_empty() {
            self.table.clone()
        } else {
            format!("{column} ({})", qualified(&self.schema, &self.table))
        }
    }

    /// ` (type=varchar, nullable=true, primaryKey=false, driver=postgres,
    /// source=pg:inventory)`.
    pub fn detail(&self) -> String {
        let flag = |value: Option<bool>| value.map(|value| if value { "true" } else { "false" });
        details(&[
            ("type", self.type_name.as_deref()),
            ("nullable", flag(self.nullable)),
            ("primaryKey", flag(self.primary_key)),
            ("foreignKey", flag(self.foreign_key)),
            ("driver", self.driver.as_deref()),
            ("source", Some(self.source_id.as_str())),
        ])
    }

    /// `SELECT email FROM public.users`.
    pub fn select_column(&self) -> Option<String> {
        let table = self.table.trim();
        let column = self.column.trim();
        if table.is_empty() || column.is_empty() {
            return None;
        }
        Some(format!(
            "SELECT {column} FROM {}",
            qualified(&self.schema, table)
        ))
    }

    /// `EXPLAIN SELECT email FROM public.users` (D-31).
    pub fn explain_column(&self) -> Option<String> {
        self.select_column().map(|sql| format!("EXPLAIN {sql}"))
    }

    /// `SELECT COUNT(email) FROM public.users` (D-31).
    ///
    /// `COUNT(email)`, not `COUNT(*)`: the user right-clicked a *column*, so
    /// the non-null count of that column is the question they asked.
    pub fn count_column(&self) -> Option<String> {
        let table = self.table.trim();
        let column = self.column.trim();
        if table.is_empty() || column.is_empty() {
            return None;
        }
        Some(format!(
            "SELECT COUNT({column}) FROM {}",
            qualified(&self.schema, table)
        ))
    }
}

/// Helpers the sibling command tests share. `#[cfg(test)]`, so none of it
/// reaches the shipped wasm.
#[cfg(test)]
pub mod tests_support {
    /// `source` with its comments removed, so a guard that forbids a token in a
    /// command cannot trip on the documentation that forbids it.
    ///
    /// Full-line comments, trailing `//` comments and `/* … */` blocks are
    /// dropped; a `//` inside a string literal is (wrongly) treated as a comment
    /// start, which none of the guarded modules has.
    pub fn code_lines(source: &str) -> String {
        let mut out = String::with_capacity(source.len());
        let mut in_block = false;
        for line in source.lines() {
            let chars: Vec<char> = line.chars().collect();
            let mut code = String::new();
            let mut i = 0;
            while i < chars.len() {
                if in_block {
                    if chars[i] == '*' && chars.get(i + 1) == Some(&'/') {
                        in_block = false;
                        i += 2;
                        continue;
                    }
                    i += 1;
                    continue;
                }
                if chars[i] == '/' && chars.get(i + 1) == Some(&'/') {
                    break;
                }
                if chars[i] == '/' && chars.get(i + 1) == Some(&'*') {
                    in_block = true;
                    i += 2;
                    continue;
                }
                code.push(chars[i]);
                i += 1;
            }
            out.push_str(&code);
            out.push('\n');
        }
        out
    }

    #[test]
    fn code_lines_drops_documentation_but_keeps_the_code() {
        let source = "/// mentions `database_execute_query` in prose\nfn a() { x.execute(); }\n/* block\n database.query */\nfn b() {} // trailing\n";
        let code = code_lines(source);
        assert!(!code.contains("database_execute_query"), "{code}");
        assert!(!code.contains("database.query"), "{code}");
        assert!(!code.contains("trailing"), "{code}");
        assert!(code.contains("fn a()"), "{code}");
        assert!(code.contains("x.execute()"), "{code}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use openidea_plugin::mock::MockHost;

    fn host() -> MockHost {
        let host = MockHost::install();
        host.set_project_root(Some("/project"));
        host
    }

    #[test]
    fn the_table_menu_shape_yields_a_select_star_console() {
        let host = host();
        let ctx = host.invocation();
        let selection = parse(
            &ctx,
            Some(
                r#"{"tables":[{"sourceId":"pg:inventory","catalog":null,"schema":"public",
                    "table":"users","kind":"table","driver":"postgres"}]}"#,
            ),
        )
        .unwrap();
        let plan = selection.console_plan_with(ConsoleKind::Select).unwrap();
        assert_eq!(plan.source_id, "pg:inventory");
        assert_eq!(plan.schema.as_deref(), Some("public"));
        assert_eq!(plan.sql.as_deref(), Some("SELECT * FROM public.users"));
        assert_eq!(plan.label, "public.users");
        assert_eq!(plan.ignored, 0);
    }

    #[test]
    fn the_source_menu_shape_opens_a_console_with_no_statement() {
        let host = host();
        let ctx = host.invocation();
        let plan = parse(
            &ctx,
            Some(r#"{"sources":[{"sourceId":"pg:inventory","name":"Inventory","driver":"postgres","readOnly":false}]}"#),
        )
        .unwrap()
        .console_plan_with(ConsoleKind::Select)
        .unwrap();
        assert_eq!(plan.source_id, "pg:inventory");
        assert_eq!(plan.sql, None, "a source names no table to write about");
        assert_eq!(plan.schema, None);
        assert_eq!(plan.label, "Inventory");
    }

    #[test]
    fn the_schema_menu_shape_switches_the_console_to_that_schema() {
        let host = host();
        let ctx = host.invocation();
        let plan = parse(
            &ctx,
            Some(
                r#"{"schemas":[{"sourceId":"pg:inventory","catalog":null,"schema":"public",
                    "kind":"schema","driver":"postgres"}]}"#,
            ),
        )
        .unwrap()
        .console_plan_with(ConsoleKind::Select)
        .unwrap();
        assert_eq!(plan.sql, None);
        assert_eq!(plan.schema.as_deref(), Some("public"));
        assert_eq!(plan.label, "public");
    }

    #[test]
    fn the_column_menu_shape_selects_that_one_column() {
        let host = host();
        let ctx = host.invocation();
        let selection = parse(
            &ctx,
            Some(
                r#"{"columns":[{"sourceId":"pg:inventory","catalog":null,"schema":"public",
                    "table":"users","column":"email","typeName":"varchar","nullable":true,
                    "primaryKey":false,"foreignKey":false,"driver":"postgres"}]}"#,
            ),
        )
        .unwrap();
        let plan = selection.console_plan_with(ConsoleKind::Select).unwrap();
        assert_eq!(plan.sql.as_deref(), Some("SELECT email FROM public.users"));
        assert_eq!(plan.label, "email (public.users)");

        // The same node lets `View Table Data` open the column's own table.
        let table = selection.table_plan().unwrap();
        assert_eq!(table.label, "public.users");
        assert_eq!(table.table.table, "users");
    }

    #[test]
    fn a_source_without_a_schema_writes_no_prefix() {
        let host = host();
        let ctx = host.invocation();
        let plan = parse(
            &ctx,
            Some(r#"{"tables":[{"sourceId":"lite","schema":"","table":"users"}]}"#),
        )
        .unwrap()
        .console_plan_with(ConsoleKind::Select)
        .unwrap();
        assert_eq!(plan.sql.as_deref(), Some("SELECT * FROM users"));
        assert_eq!(plan.schema, None, "Some(\"\") would ask for no schema");
        assert_eq!(plan.label, "users");
    }

    #[test]
    fn one_click_acts_on_the_first_node_and_counts_the_rest() {
        let host = host();
        let ctx = host.invocation();
        let selection = parse(
            &ctx,
            Some(
                r#"{"tables":[{"sourceId":"pg","schema":"public","table":"a"},
                    {"sourceId":"pg","schema":"public","table":"b"},
                    {"sourceId":"pg","schema":"public","table":"c"}]}"#,
            ),
        )
        .unwrap();
        let plan = selection.console_plan_with(ConsoleKind::Select).unwrap();
        assert_eq!(plan.label, "public.a", "one console, one grid");
        assert_eq!(plan.ignored, 2);
    }

    #[test]
    fn view_table_data_refuses_a_source_or_a_schema_selection() {
        let host = host();
        let ctx = host.invocation();
        for (arg, kind) in [
            (r#"{"sources":[{"sourceId":"pg","name":"pg"}]}"#, "sources"),
            (
                r#"{"schemas":[{"sourceId":"pg","schema":"public"}]}"#,
                "schemas",
            ),
        ] {
            let selection = parse(&ctx, Some(arg)).unwrap();
            let err = selection.table_plan().unwrap_err();
            assert!(
                err.detail.contains(kind),
                "the refusal names the menu: {err:?}"
            );
        }
    }

    #[test]
    fn a_selection_without_a_source_id_is_refused_before_any_host_call() {
        let host = host();
        let ctx = host.invocation();
        let err = parse(
            &ctx,
            Some(r#"{"tables":[{"sourceId":"  ","schema":"public","table":"users"}]}"#),
        )
        .unwrap_err();
        assert!(
            err.detail.contains("tables[0] has no `sourceId`"),
            "{err:?}"
        );
    }

    #[test]
    fn a_payload_that_is_none_of_the_five_shapes_keeps_the_shared_json_key() {
        let host = host();
        let ctx = host.invocation();
        for arg in ["{not json", "{}", r#"{"tables":"users"}"#, r#"{"weird":1}"#] {
            let err = parse(&ctx, Some(arg)).unwrap_err();
            assert_eq!(err.key, common::KEY_JSON_INVALID, "{arg}: {err:?}");
        }
    }

    #[test]
    fn an_empty_selection_is_an_argument_error() {
        let host = host();
        let ctx = host.invocation();
        for arg in [
            r#"{"tables":[]}"#,
            r#"{"sources":[]}"#,
            r#"{"schemas":[]}"#,
            r#"{"columns":[]}"#,
        ] {
            let err = parse(&ctx, Some(arg)).unwrap_err();
            assert_eq!(err.key, common::KEY_EMPTY_ARG, "{arg}: {err:?}");
        }
    }

    #[test]
    fn a_hand_typed_bare_table_is_accepted() {
        let host = host();
        let ctx = host.invocation();
        let selection = parse(
            &ctx,
            Some(r#"{"sourceId":"pg:inventory","schema":"public","table":"users"}"#),
        )
        .unwrap();
        assert_eq!(selection.kind(), "tables");
        assert_eq!(
            selection
                .console_plan_with(ConsoleKind::Select)
                .unwrap()
                .sql
                .as_deref(),
            Some("SELECT * FROM public.users")
        );
    }

    /// The four menu levels are what a user actually clicks; a command that
    /// exists in Find Action but is in no menu is invisible where it belongs.
    #[test]
    fn every_database_menu_level_is_wired_in_the_manifest() {
        let manifest = include_str!("../../plugin.toml");
        for (menu, command) in [
            ("database.table.context", "describe-table"),
            ("database.table.context", "open-query-console"),
            ("database.table.context", "view-table-data"),
            ("database.source.context", "open-query-console"),
            ("database.schema.context", "open-query-console"),
            ("database.column.context", "open-query-console"),
            ("database.column.context", "view-table-data"),
        ] {
            let block = format!("menu = \"{menu}\"\ncommand = \"{command}\"");
            assert!(
                manifest.contains(&block),
                "plugin.toml has no `{command}` entry on `{menu}`"
            );
        }
        for id in [
            crate::commands::open_query_console::ID,
            crate::commands::view_table_data::ID,
        ] {
            assert!(
                manifest.contains(&format!("id = \"{id}\"\ntitle = ")),
                "plugin.toml declares no command `{id}`"
            );
        }
        // Levels a command does not fit must stay off: `View Table Data` needs a
        // table, and neither a source nor a schema names one.
        for (menu, command) in [
            ("database.source.context", "view-table-data"),
            ("database.schema.context", "view-table-data"),
        ] {
            let block = format!("menu = \"{menu}\"\ncommand = \"{command}\"");
            assert!(
                !manifest.contains(&block),
                "`{command}` must not be offered on `{menu}`: it names no table"
            );
        }
    }

    #[test]
    fn a_table_with_no_name_writes_no_statement() {
        let node = TableNode {
            source_id: "pg".into(),
            catalog: None,
            schema: "public".into(),
            table: "  ".into(),
            kind: None,
            driver: None,
        };
        assert_eq!(node.select_all(), None);
    }
}
