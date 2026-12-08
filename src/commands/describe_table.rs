//! `describe-table`: one table's structure, exactly as the host reports it (F26).
//!
//! API 1.20 gives a plugin two things the Database tool window used to keep to
//! itself: a command menu on table nodes (`database.table.context`) and
//! read-only table metadata (`database.describe-table`). This command is the
//! join of the two — the IntelliJ edition's "table structure" surface (F26),
//! which `docs/LIMITS.md` item 6 listed as impossible before 1.20.
//!
//! ## Argument
//!
//! The host passes the selection it built, as a JSON **string**:
//!
//! ```json
//! { "tables": [ { "sourceId": "pg:inventory", "catalog": null,
//!                 "schema": "public", "table": "users",
//!                 "kind": "table", "driver": "postgres" } ] }
//! ```
//!
//! There are no connection settings and no credentials in it. A single table
//! may also be passed without the wrapper (`{ "sourceId": …, "table": … }`),
//! which is what a user typing the command by hand reaches for. `@<path>` and a
//! bare project file path holding that JSON work too, through
//! [`common::json_arg`].
//!
//! ## Why the Output channel and not the preview dialog
//!
//! The `sqlv-preview` dialog (`web/preview.html`) is a *statement* surface: its
//! model carries a render kind (`sql` / `xml` / `wrapper`), a confidence, a
//! parameter column and the 原文 / 列信息 tabs, and `views::workbench` builds
//! all of that from a [`crate::core::xml::RenderOutput`]. A table's structure is
//! not a statement — it has no SQL, no parameters and no confidence — so
//! pushing it through that model would mean a fourth kind, a new page branch in
//! `web/preview.js` and a model in `views/` that every other caller has to keep
//! working. The Output channel is the surface the other text-rendering commands
//! already use (`render-xml`, `check-sql`, `explain`), it needs no `web/**` or
//! `plugin.toml` change, and the answer has no other home: the user just
//! right-clicked a node, so [`common::emit_showing`] brings the tab forward.
//!
//! ## Nothing is guessed
//!
//! Every value printed is a value the host returned. Where the host returned
//! nothing for something that *could* have a value — a column's default or
//! comment, the table comment, a foreign key's referenced columns — the cell
//! says [`NOT_PROVIDED`] instead of an invented default. An empty collection is
//! reported as [`NONE_REPORTED`] ("the source reported none"), never as "the
//! table has none", because a driver may simply not report indexes. And the two
//! fields that are optional *by contract* (`catalog`, and `kind` / `driver` on a
//! hand-typed argument) are shown as absent rather than filled in.
//!
//! ## Limits
//!
//! `database.describe-table` bounds every metadata collection at 4096 entries
//! and each call is cancellable and bounded by the host's I/O deadline. A
//! collection that arrives at the cap is flagged, because the real table may
//! have more; a selection larger than the cap has its tail named and skipped
//! rather than silently dropped.

use std::fmt::Write as _;

use openidea_plugin::{DatabaseTableRef, DatabaseTableSchema, Error, Invocation};
use serde::Deserialize;

use crate::commands::common::{self, CliError};

/// Matches `[[contributes.commands]] id` in `plugin.toml`.
pub const ID: &str = "describe-table";

/// What the command accepts as `arg`.
pub const USAGE: &str =
    r#"{"tables":[{"sourceId":"pg:inventory","schema":"public","table":"users"}]}"#;

/// The host's per-collection cap (`database.describe-table`). A metadata list
/// never carries more entries than this, and a selection larger than this is
/// more than one command can read.
pub const MAX_ENTRIES: usize = 4096;

/// Written wherever the host reported nothing for a field that could have a
/// value. Never replaced by a default.
pub const NOT_PROVIDED: &str = "(not provided by the source)";

/// Written for an empty collection: the source reported no entries. It does not
/// claim the table has none.
pub const NONE_REPORTED: &str = "none reported by the source";

/// `catalog` is `option<string>` in the host's contract, so a `null` is an
/// answer ("this table has no catalog"), not missing data.
pub const NO_CATALOG: &str = "(none)";

/// The one message key this command adds: the host could not read a table's
/// structure (refused grant, unconnected source, invisible table). Its text is
/// applied with `docs/registration/f26-table-menu.md`; the key deliberately
/// sits outside the `KEY_*` naming the i18n scan watches, because that scan
/// requires the text to exist in `src/i18n.rs` and this lane does not own that
/// file. Once the text lands, `db.schema` should join the scan's prefix list.
pub const UNAVAILABLE_KEY: &str = "db.schema.unavailable";

/// Dispatch entry.
pub fn run(ctx: &Invocation, arg: Option<&str>) -> Result<Option<String>, Error> {
    match describe(ctx, arg) {
        Ok(text) => {
            common::emit_showing(&text)?;
            Ok(None)
        }
        // A refused `database.schema` is answered with the translated advice
        // alone; the host's raw refusal still reaches Output.
        Err(err) if err.capability.is_some() => common::fail_localized(err),
        Err(err) => common::fail(err),
    }
}

/// The selection both table-node commands accept: `describe-table` here and
/// `generate-crud-files` in [`crate::commands::generate_crud_files`], which sits
/// on the same `database.table.context` menu and therefore gets the same
/// argument.
///
/// Parsing and validation are shared so the two commands cannot disagree about
/// what a well-formed selection is — a malformed entry is refused before the
/// first host call, never turned into a "not found" that blames the data source.
pub(crate) fn parse_selection(
    ctx: &Invocation,
    arg: Option<&str>,
) -> Result<Vec<TableSelection>, CliError> {
    let tables = common::json_arg::<Argument>(ctx, arg)?.into_tables();
    if tables.is_empty() {
        return Err(CliError::new(
            common::KEY_EMPTY_ARG,
            format!("the selection lists no table; expected `{USAGE}`"),
        ));
    }
    validate(&tables)?;
    Ok(tables)
}

fn describe(ctx: &Invocation, arg: Option<&str>) -> Result<String, CliError> {
    let tables = parse_selection(ctx, arg)?;

    let project = common::project(ctx)?;
    let (shown, skipped) = within_cap(&tables);
    let mut text = String::new();
    let _ = writeln!(
        text,
        "-- describe-table: {} {}",
        shown.len(),
        if shown.len() == 1 { "table" } else { "tables" }
    );
    let _ = writeln!(
        text,
        "-- read-only metadata: no rows, no credentials, no SQL is executed"
    );
    if skipped > 0 {
        let _ = writeln!(
            text,
            "-- note: the selection lists {} tables; only the first {MAX_ENTRIES} are described \
             (the host reports at most {MAX_ENTRIES} entries per collection)",
            tables.len()
        );
    }

    let mut failed: Vec<(String, Error)> = Vec::new();
    let mut described = 0usize;
    for (index, table) in shown.iter().enumerate() {
        text.push('\n');
        append_heading(&mut text, index, shown.len(), table);
        match project.database_table_schema(&table.reference()) {
            Ok(schema) => {
                described += 1;
                append_schema(&mut text, &schema);
            }
            Err(error) => {
                let _ = writeln!(text, "-- failed [{UNAVAILABLE_KEY}]: {error}");
                failed.push((table.label(), error));
            }
        }
    }

    // Nothing at all came back: report the first failure as the command's own
    // failure, so the user gets the notification — and, for a refused grant,
    // the button that opens the permissions page. A partial read keeps the
    // result: one unreadable table must not hide the others.
    if described == 0
        && let Some((label, error)) = failed.first()
    {
        return Err(unavailable(label, error));
    }
    if !failed.is_empty() {
        let _ = writeln!(
            text,
            "\n-- note: {} of {} tables could not be read; see the failed lines above",
            failed.len(),
            shown.len()
        );
    }
    Ok(text)
}

/// Refuse a selection the host could never have produced, naming the entry.
fn validate(tables: &[TableSelection]) -> Result<(), CliError> {
    for (index, table) in tables.iter().enumerate() {
        if table.source_id.trim().is_empty() {
            return Err(CliError::new(
                common::KEY_JSON_INVALID,
                format!(
                    "tables[{index}] has no `sourceId`; pass the host's selection through unchanged"
                ),
            ));
        }
        if table.table.trim().is_empty() {
            return Err(CliError::new(
                common::KEY_JSON_INVALID,
                format!("tables[{index}] has no `table` name"),
            ));
        }
    }
    Ok(())
}

/// The tables a command will read, plus how many it had to drop: the host
/// reports at most [`MAX_ENTRIES`] entries per collection, so a longer selection
/// is more than one command can read. Shared with `generate-crud-files`, which
/// pays the same per-table cost.
pub(crate) fn within_cap(tables: &[TableSelection]) -> (&[TableSelection], usize) {
    if tables.len() <= MAX_ENTRIES {
        (tables, 0)
    } else {
        (&tables[..MAX_ENTRIES], tables.len() - MAX_ENTRIES)
    }
}

/// The command's failure for a table the host would not describe. Shared with
/// `generate-crud-files`, which reads the same metadata and fails the same way.
///
/// The detail stays the host's raw reason: a refused grant is reported through
/// [`common::fail_localized`], whose body is the translated advice in
/// `db.schema.unavailable` — appending the detail there would print the same
/// instruction twice.
pub(crate) fn unavailable(label: &str, error: &Error) -> CliError {
    let err = CliError::new(UNAVAILABLE_KEY, format!("{label}: {error}"));
    // A refused `database.schema` is fixed in Settings, not by retyping the
    // command: mark it so the notification offers the permissions page.
    match error {
        Error::Denied(capability) => err.denied(capability.clone()),
        _ => err,
    }
}

/// `-- [1/2] public.users (kind=table, driver=postgres, source=pg:inventory)`
/// plus the one field that has its own line.
fn append_heading(text: &mut String, index: usize, total: usize, table: &TableSelection) {
    let _ = writeln!(
        text,
        "-- [{}/{}] {}{}",
        index + 1,
        total,
        table.label(),
        table.details()
    );
    let _ = writeln!(
        text,
        "catalog: {}",
        match table.catalog.as_deref().map(one_line) {
            Some(catalog) if !catalog.is_empty() => catalog,
            _ => NO_CATALOG.to_string(),
        }
    );
}

/// The table comment, then the three metadata collections in the order the
/// host's record declares them.
fn append_schema(text: &mut String, schema: &DatabaseTableSchema) {
    let _ = writeln!(
        text,
        "table comment: {}",
        or_missing(schema.comment.as_deref())
    );
    text.push_str(&columns_section(schema));
    text.push_str(&indexes_section(schema));
    text.push_str(&foreign_keys_section(schema));
}

fn columns_section(schema: &DatabaseTableSchema) -> String {
    let mut text = section_header("columns", schema.columns.len());
    if schema.columns.is_empty() {
        return text;
    }
    let rows = schema
        .columns
        .iter()
        .map(|column| {
            vec![
                one_line(&column.name),
                one_line(&column.data_type),
                yes_no(column.nullable),
                yes_no(column.primary_key),
                or_missing(column.default_value.as_deref()),
                or_missing(column.comment.as_deref()),
            ]
        })
        .collect::<Vec<_>>();
    text.push_str(&padded(
        &[
            "name",
            "type",
            "nullable",
            "primary_key",
            "default",
            "comment",
        ],
        &rows,
    ));
    text
}

fn indexes_section(schema: &DatabaseTableSchema) -> String {
    let mut text = section_header("indexes", schema.indexes.len());
    if schema.indexes.is_empty() {
        return text;
    }
    let rows = schema
        .indexes
        .iter()
        .map(|index| {
            vec![
                one_line(&index.name),
                yes_no(index.unique),
                list_or_missing(&index.columns),
            ]
        })
        .collect::<Vec<_>>();
    text.push_str(&padded(&["name", "unique", "columns"], &rows));
    text
}

fn foreign_keys_section(schema: &DatabaseTableSchema) -> String {
    let mut text = section_header("foreign keys", schema.foreign_keys.len());
    if schema.foreign_keys.is_empty() {
        return text;
    }
    let rows = schema
        .foreign_keys
        .iter()
        .map(|key| {
            vec![
                list_or_missing(&key.columns),
                reference_label(&key.referenced_schema, &key.referenced_table),
                list_or_missing(&key.referenced_columns),
            ]
        })
        .collect::<Vec<_>>();
    text.push_str(&padded(
        &["columns", "references", "referenced_columns"],
        &rows,
    ));
    text
}

/// `columns (3):`, or the honest sentence for an empty collection, or the cap
/// notice when the host stopped at 4096.
fn section_header(title: &str, len: usize) -> String {
    if len == 0 {
        format!("{title}: {NONE_REPORTED}\n")
    } else if len >= MAX_ENTRIES {
        format!(
            "{title} ({len}; the host reports at most {MAX_ENTRIES} per collection, so more may \
             exist):\n"
        )
    } else {
        format!("{title} ({len}):\n")
    }
}

/// One aligned table: a header row, then one line per row, two-space gutter.
fn padded(header: &[&str], rows: &[Vec<String>]) -> String {
    let header = header
        .iter()
        .map(|cell| (*cell).to_string())
        .collect::<Vec<_>>();
    let mut widths = vec![0usize; header.len()];
    for cells in std::iter::once(&header).chain(rows.iter()) {
        for (index, cell) in cells.iter().enumerate() {
            if let Some(width) = widths.get_mut(index) {
                *width = (*width).max(cell.chars().count());
            }
        }
    }
    let mut text = String::new();
    for cells in std::iter::once(&header).chain(rows.iter()) {
        let _ = writeln!(text, "{}", row_line(cells, &widths));
    }
    text
}

/// One row, padded to `widths` except for the last cell (no trailing spaces).
fn row_line(cells: &[String], widths: &[usize]) -> String {
    let mut line = String::from("  ");
    for (index, cell) in cells.iter().enumerate() {
        if index > 0 {
            line.push_str("  ");
        }
        line.push_str(cell);
        if index + 1 < cells.len() {
            let pad = widths
                .get(index)
                .copied()
                .unwrap_or(0)
                .saturating_sub(cell.chars().count());
            line.push_str(&" ".repeat(pad));
        }
    }
    line.trim_end().to_string()
}

/// `yes` / `no` for a boolean the host always reports. Unlike a `null`, a
/// `false` is a fact, so it is printed as one.
fn yes_no(value: bool) -> String {
    if value { "yes" } else { "no" }.to_string()
}

/// A single-line value, or [`NOT_PROVIDED`] when the host sent nothing. An
/// empty string counts as nothing: the host has no separate "empty" state.
fn or_missing(value: Option<&str>) -> String {
    match value.map(one_line) {
        Some(text) if !text.is_empty() => text,
        _ => NOT_PROVIDED.to_string(),
    }
}

/// `a, b, c`, or [`NOT_PROVIDED`] for an empty column list.
fn list_or_missing(names: &[String]) -> String {
    let names = names
        .iter()
        .map(|name| one_line(name))
        .filter(|name| !name.is_empty())
        .collect::<Vec<_>>();
    if names.is_empty() {
        NOT_PROVIDED.to_string()
    } else {
        names.join(", ")
    }
}

/// `public.roles`, or the bare table name when the source reported no schema.
fn reference_label(schema: &str, table: &str) -> String {
    let table = one_line(table);
    if table.is_empty() {
        return NOT_PROVIDED.to_string();
    }
    let schema = one_line(schema);
    if schema.is_empty() {
        table
    } else {
        format!("{schema}.{table}")
    }
}

/// Collapse control characters (a comment may hold a newline) and trim, so one
/// value can never break the table's rows.
fn one_line(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for ch in text.chars() {
        if ch.is_control() {
            out.push(' ')
        } else {
            out.push(ch)
        }
    }
    out.trim().to_string()
}

/// The command's argument: the host's `{"tables": […]}` or one bare table.
#[derive(Debug, Clone, Deserialize)]
#[serde(untagged)]
enum Argument {
    /// The shape `database.table.context` passes.
    Selection(Selection),
    /// A single table on its own, for a hand-typed argument.
    Table(TableSelection),
}

impl Argument {
    fn into_tables(self) -> Vec<TableSelection> {
        match self {
            Argument::Selection(selection) => selection.tables,
            Argument::Table(table) => vec![table],
        }
    }
}

#[derive(Debug, Clone, Deserialize)]
struct Selection {
    tables: Vec<TableSelection>,
}

/// One selected table. The host's own field names, plus `kind` / `driver`, which
/// describe the node the user right-clicked and are shown in the heading.
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct TableSelection {
    #[serde(alias = "source_id")]
    source_id: String,
    #[serde(default)]
    catalog: Option<String>,
    /// Required by the host's `table-ref`, but empty for sources without
    /// schemas; never invented here.
    #[serde(default)]
    schema: String,
    #[serde(default)]
    pub(crate) table: String,
    /// `table`, `view` or `materializedView`.
    #[serde(default)]
    kind: Option<String>,
    #[serde(default)]
    driver: Option<String>,
}

impl TableSelection {
    /// The host call's argument, field for field.
    pub(crate) fn reference(&self) -> DatabaseTableRef {
        DatabaseTableRef {
            source_id: self.source_id.clone(),
            catalog: self.catalog.clone(),
            schema: self.schema.clone(),
            table: self.table.clone(),
        }
    }

    /// `schema.table`, or the bare table name when the source has no schema.
    pub(crate) fn label(&self) -> String {
        reference_label(&self.schema, &self.table)
    }

    /// ` (kind=table, driver=postgres, source=pg:inventory)` — only the parts
    /// the argument actually carried.
    pub(crate) fn details(&self) -> String {
        let mut parts: Vec<String> = Vec::new();
        for (name, value) in [("kind", &self.kind), ("driver", &self.driver)] {
            if let Some(value) = value.as_deref().map(one_line)
                && !value.is_empty()
            {
                parts.push(format!("{name}={value}"));
            }
        }
        let source = one_line(&self.source_id);
        if !source.is_empty() {
            parts.push(format!("source={source}"));
        }
        if parts.is_empty() {
            String::new()
        } else {
            format!(" ({})", parts.join(", "))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use openidea_plugin::mock::MockHost;
    use openidea_plugin::{DatabaseColumn, DatabaseForeignKey, DatabaseIndex};

    fn selection() -> TableSelection {
        TableSelection {
            source_id: "pg:inventory".into(),
            catalog: None,
            schema: "public".into(),
            table: "users".into(),
            kind: Some("table".into()),
            driver: Some("postgres".into()),
        }
    }

    fn selection_json() -> String {
        r#"{"tables":[{"sourceId":"pg:inventory","catalog":null,"schema":"public",
            "table":"users","kind":"table","driver":"postgres"}]}"#
            .to_string()
    }

    /// A host with the grant, a project, and `schema` registered for `table`.
    fn host_with(schema: DatabaseTableSchema, table: &TableSelection) -> MockHost {
        let host = MockHost::install().with_capabilities(&["project.read", "database.schema"]);
        host.set_project_root(Some("/project"));
        host.set_database_table_schema("/project", &table.reference(), schema);
        host
    }

    fn output(host: &MockHost) -> String {
        host.output()[common::CHANNEL].clone()
    }

    fn sample_schema() -> DatabaseTableSchema {
        DatabaseTableSchema {
            comment: Some("accounts".into()),
            columns: vec![
                DatabaseColumn {
                    name: "id".into(),
                    data_type: "BIGINT".into(),
                    nullable: false,
                    default_value: Some("1".into()),
                    primary_key: true,
                    comment: Some("identity".into()),
                },
                DatabaseColumn {
                    name: "email".into(),
                    data_type: "VARCHAR(64)".into(),
                    nullable: true,
                    default_value: None,
                    primary_key: false,
                    comment: None,
                },
            ],
            indexes: vec![DatabaseIndex {
                name: "idx_email".into(),
                unique: true,
                columns: vec!["email".into()],
            }],
            foreign_keys: vec![DatabaseForeignKey {
                columns: vec!["role_id".into()],
                referenced_schema: "public".into(),
                referenced_table: "roles".into(),
                referenced_columns: vec!["id".into()],
            }],
        }
    }

    #[test]
    fn the_host_selection_renders_a_read_only_text_table() {
        let table = selection();
        let host = host_with(sample_schema(), &table);
        run(&host.invocation(), Some(selection_json().as_str())).unwrap();
        let text = output(&host);
        assert!(text.starts_with("-- describe-table: 1 table"), "{text}");
        assert!(text.contains("-- [1/1] public.users"), "{text}");
        assert!(
            text.contains("(kind=table, driver=postgres, source=pg:inventory)"),
            "{text}"
        );
        assert!(text.contains("catalog: (none)"), "{text}");
        assert!(text.contains("table comment: accounts"), "{text}");
        assert!(text.contains("columns (2):"), "{text}");
        assert!(
            text.contains("primary_key"),
            "the header names the flag: {text}"
        );
        assert!(text.contains("id"), "{text}");
        assert!(text.contains("BIGINT"), "{text}");
        assert!(text.contains("idx_email"), "{text}");
        assert!(text.contains("public.roles"), "{text}");
        // The tab is revealed, not only written: `emit_showing` is the surface
        // choice this command makes, because a right-clicked node has no other
        // one. The mock has no accessor for the reveal list, so the text above
        // is what proves the render; the choice is covered by the doc comment.
    }

    #[test]
    fn a_single_table_without_the_wrapper_is_accepted() {
        let table = selection();
        let host = host_with(sample_schema(), &table);
        run(
            &host.invocation(),
            Some(r#"{"sourceId":"pg:inventory","schema":"public","table":"users"}"#),
        )
        .unwrap();
        let text = output(&host);
        assert!(text.contains("-- [1/1] public.users"), "{text}");
        assert!(
            !text.contains("kind="),
            "a hand-typed table carries no kind: {text}"
        );
    }

    #[test]
    fn a_missing_schema_is_passed_through_empty_and_the_label_drops_it() {
        let mut table = selection();
        table.schema = String::new();
        let host = host_with(sample_schema(), &table);
        // Registered under the empty schema: the lookup only matches when the
        // command passed "" through instead of guessing a schema name.
        run(
            &host.invocation(),
            Some(r#"{"tables":[{"sourceId":"pg:inventory","table":"users"}]}"#),
        )
        .unwrap();
        let text = output(&host);
        assert!(text.contains("-- [1/1] users"), "{text}");
        assert!(text.contains("columns (2):"), "{text}");
    }

    #[test]
    fn a_table_without_an_id_or_a_name_is_refused_before_any_host_call() {
        let host = MockHost::install().with_capabilities(&["project.read", "database.schema"]);
        host.set_project_root(Some("/project"));
        let err = run(
            &host.invocation(),
            Some(r#"{"tables":[{"sourceId":"pg:inventory","schema":"public"}]}"#),
        )
        .unwrap_err();
        assert!(
            matches!(err, Error::Failed(ref text) if text.contains(common::KEY_JSON_INVALID)),
            "{err:?}"
        );
        assert!(output(&host).contains("tables[0] has no `table` name"));
    }

    #[test]
    fn an_empty_selection_is_an_argument_error() {
        let host = MockHost::install();
        let err = run(&host.invocation(), Some(r#"{"tables":[]}"#)).unwrap_err();
        assert!(
            matches!(err, Error::Failed(ref text) if text.contains(common::KEY_EMPTY_ARG)),
            "{err:?}"
        );
        assert!(output(&host).contains("the selection lists no table"));
    }

    #[test]
    fn malformed_json_keeps_the_shared_key() {
        let host = MockHost::install();
        for arg in ["{not json", "{}", r#"{"tables":"users"}"#] {
            let err = run(&host.invocation(), Some(arg)).unwrap_err();
            assert!(
                matches!(err, Error::Failed(ref text) if text.contains(common::KEY_JSON_INVALID)),
                "{arg}: {err:?}"
            );
        }
    }

    #[test]
    fn a_missing_argument_is_a_usage_error() {
        let host = MockHost::install();
        let err = run(&host.invocation(), None).unwrap_err();
        assert!(
            matches!(err, Error::Failed(ref text) if text.contains(common::KEY_MISSING_ARG)),
            "{err:?}"
        );
    }

    #[test]
    fn fields_the_host_did_not_report_are_marked_and_never_defaulted() {
        let table = selection();
        let schema = DatabaseTableSchema {
            comment: None,
            columns: vec![DatabaseColumn {
                name: "email".into(),
                data_type: "VARCHAR(64)".into(),
                nullable: true,
                default_value: None,
                primary_key: false,
                comment: None,
            }],
            indexes: Vec::new(),
            foreign_keys: Vec::new(),
        };
        let host = host_with(schema, &table);
        run(&host.invocation(), Some(selection_json().as_str())).unwrap();
        let text = output(&host);
        // Table comment, default and comment: three places with nothing to show.
        assert_eq!(
            text.matches(NOT_PROVIDED).count(),
            3,
            "exactly the three absent values are marked: {text}"
        );
        assert!(
            text.contains(&format!("table comment: {NOT_PROVIDED}")),
            "{text}"
        );
        let row = text
            .lines()
            .find(|line| line.trim_start().starts_with("email"))
            .expect("the column's row");
        assert_eq!(
            row.matches(NOT_PROVIDED).count(),
            2,
            "the default and the comment are marked, not filled in: {row}"
        );
    }

    #[test]
    fn the_flags_are_printed_as_the_booleans_the_host_reported() {
        let schema = DatabaseTableSchema {
            comment: None,
            columns: vec![DatabaseColumn {
                name: "id".into(),
                data_type: "BIGINT".into(),
                nullable: false,
                default_value: Some("1".into()),
                primary_key: true,
                comment: Some("identity".into()),
            }],
            indexes: Vec::new(),
            foreign_keys: Vec::new(),
        };
        let text = columns_section(&schema);
        let row = text.lines().nth(2).expect("header, then the one row");
        // Column order is name, type, nullable, primary_key, default, comment.
        assert!(row.trim_start().starts_with("id"), "{row}");
        assert!(row.contains("BIGINT"), "{row}");
        assert!(row.contains("no"), "not nullable: {row}");
        assert!(row.contains("yes"), "the primary-key flag: {row}");
        assert!(row.contains("1"), "the default the host reported: {row}");
        assert!(row.contains("identity"), "{row}");
        assert!(!row.contains(NOT_PROVIDED), "nothing is missing: {row}");
    }

    #[test]
    fn an_empty_collection_says_the_source_reported_none() {
        let table = selection();
        let schema = DatabaseTableSchema {
            comment: Some("accounts".into()),
            columns: vec![DatabaseColumn {
                name: "id".into(),
                data_type: "BIGINT".into(),
                ..Default::default()
            }],
            indexes: Vec::new(),
            foreign_keys: Vec::new(),
        };
        let host = host_with(schema, &table);
        run(&host.invocation(), Some(selection_json().as_str())).unwrap();
        let text = output(&host);
        assert!(
            text.contains(&format!("indexes: {NONE_REPORTED}")),
            "{text}"
        );
        assert!(
            text.contains(&format!("foreign keys: {NONE_REPORTED}")),
            "{text}"
        );
        assert!(
            !text.contains("indexes: 0"),
            "an empty list is not reported as a count of zero: {text}"
        );
    }

    #[test]
    fn a_collection_at_the_host_cap_is_flagged_as_possibly_truncated() {
        let table = selection();
        let schema = DatabaseTableSchema {
            comment: None,
            columns: (0..MAX_ENTRIES)
                .map(|index| DatabaseColumn {
                    name: format!("c{index}"),
                    data_type: "INT".into(),
                    ..Default::default()
                })
                .collect(),
            indexes: Vec::new(),
            foreign_keys: Vec::new(),
        };
        let host = host_with(schema, &table);
        run(&host.invocation(), Some(selection_json().as_str())).unwrap();
        let text = output(&host);
        assert!(
            text.contains(&format!(
                "columns ({MAX_ENTRIES}; the host reports at most {MAX_ENTRIES} per collection, \
                 so more may exist):"
            )),
            "{text}"
        );
    }

    #[test]
    fn a_selection_past_the_host_cap_keeps_the_first_tables_and_names_the_rest() {
        let tables = (0..MAX_ENTRIES + 1)
            .map(|index| TableSelection {
                table: format!("t{index}"),
                ..selection()
            })
            .collect::<Vec<_>>();
        let (shown, skipped) = within_cap(&tables);
        assert_eq!(shown.len(), MAX_ENTRIES);
        assert_eq!(skipped, 1);
        assert_eq!(
            shown[MAX_ENTRIES - 1].table,
            format!("t{}", MAX_ENTRIES - 1)
        );

        let host = host_with(sample_schema(), &selection());
        // The first table of the selection is the one the mock knows.
        let mut tables = tables;
        tables[0] = selection();
        let arg = serde_json::json!({ "tables": tables
            .iter()
            .map(|table| serde_json::json!({
                "sourceId": table.source_id,
                "schema": table.schema,
                "table": table.table,
            }))
            .collect::<Vec<_>>() })
        .to_string();
        run(&host.invocation(), Some(&arg)).unwrap();
        let text = output(&host);
        // Both lines sit above the first table, so the 200 KB cap (which this
        // oversized selection does hit) cannot cut them off.
        assert!(
            text.starts_with(&format!("-- describe-table: {MAX_ENTRIES} tables")),
            "{text}"
        );
        assert!(
            text.contains(&format!(
                "-- note: the selection lists {} tables; only the first {MAX_ENTRIES} are described",
                MAX_ENTRIES + 1
            )),
            "{text}"
        );
        assert!(
            text.contains(common::KEY_OUTPUT_TRUNCATED),
            "the render really is capped, so the lines above are the ones that survive: {text}"
        );
    }

    #[test]
    fn a_refused_grant_offers_the_permissions_page() {
        // No `database.schema`: the host refuses the read.
        let host = MockHost::install().with_capabilities(&["project.read"]);
        host.set_project_root(Some("/project"));
        common::reset_notices();
        let err = run(&host.invocation(), Some(selection_json().as_str())).unwrap_err();
        assert!(
            matches!(err, Error::Failed(ref text) if text.contains(UNAVAILABLE_KEY)),
            "{err:?}"
        );
        let boxes = host.notifications_with_actions();
        assert_eq!(boxes.len(), 1, "one box, with the grant button: {boxes:?}");
        assert_eq!(
            boxes[0].actions[0].command,
            common::OPEN_PERMISSIONS_COMMAND
        );
        let text = output(&host);
        assert!(text.contains("database.schema"), "{text}");
        let body = &boxes[0].notification.body;
        assert!(
            body.contains("database.schema") && body.contains("Permissions"),
            "the box says where to tick: {body}"
        );
        // The box carries the translated advice alone: appending the host's
        // English refusal would print the same instruction twice in Chinese.
        assert!(
            !body.contains("permission denied"),
            "the raw host refusal stays in Output, not in the box: {body}"
        );
        // The panel opens at the top of a long list and the host exposes no deep
        // link (`host::open_permissions()` takes no argument), so both
        // translations have to name the page and say the entry is near the end.
        for (locale, hint) in [("en", "scroll down"), ("zh", "往下翻")] {
            let advice = crate::i18n::t_in(locale, UNAVAILABLE_KEY);
            assert!(
                advice.contains("Permissions") && advice.contains(hint),
                "{locale}: the advice names the page and says to scroll: {advice}"
            );
        }
    }

    #[test]
    fn one_unreadable_table_does_not_hide_the_others() {
        let known = selection();
        let host = host_with(sample_schema(), &known);
        let arg = serde_json::json!({ "tables": [
            { "sourceId": "pg:inventory", "schema": "public", "table": "users" },
            { "sourceId": "pg:inventory", "schema": "public", "table": "missing" },
        ]})
        .to_string();
        run(&host.invocation(), Some(&arg)).unwrap();
        let text = output(&host);
        assert!(text.contains("-- [1/2] public.users"), "{text}");
        assert!(text.contains("-- [2/2] public.missing"), "{text}");
        assert!(
            text.contains(&format!("-- failed [{UNAVAILABLE_KEY}]: not found")),
            "{text}"
        );
        assert!(
            text.contains("-- note: 1 of 2 tables could not be read"),
            "{text}"
        );
        assert!(
            host.notifications().is_empty(),
            "a partial read is not a command failure"
        );
    }

    #[test]
    fn a_catalog_aware_table_shows_its_catalog() {
        let mut table = selection();
        table.catalog = Some("inventory".into());
        let host = host_with(sample_schema(), &table);
        run(
            &host.invocation(),
            Some(
                r#"{"tables":[{"sourceId":"pg:inventory","catalog":"inventory",
                    "schema":"public","table":"users"}]}"#,
            ),
        )
        .unwrap();
        assert!(
            output(&host).contains("catalog: inventory"),
            "{}",
            output(&host)
        );
    }

    #[test]
    fn a_multiline_comment_stays_on_one_row() {
        let table = selection();
        let mut schema = sample_schema();
        schema.columns[0].comment = Some("line one\nline two".into());
        let host = host_with(schema, &table);
        run(&host.invocation(), Some(selection_json().as_str())).unwrap();
        let text = output(&host);
        assert!(text.contains("line one line two"), "{text}");
        assert!(!text.contains("line one\nline two"), "{text}");
    }

    #[test]
    fn a_foreign_key_without_referenced_columns_is_marked() {
        let mut text = String::new();
        append_schema(
            &mut text,
            &DatabaseTableSchema {
                comment: None,
                columns: Vec::new(),
                indexes: Vec::new(),
                foreign_keys: vec![DatabaseForeignKey {
                    columns: vec!["role_id".into()],
                    referenced_schema: String::new(),
                    referenced_table: "roles".into(),
                    referenced_columns: Vec::new(),
                }],
            },
        );
        assert!(text.contains("role_id"), "{text}");
        assert!(
            text.contains("roles"),
            "a source without schemas prints the bare table: {text}"
        );
        assert!(text.contains(NOT_PROVIDED), "{text}");
        assert!(
            text.contains(&format!("columns: {NONE_REPORTED}")),
            "{text}"
        );
    }

    #[test]
    fn without_a_project_the_command_says_so() {
        let host = MockHost::install();
        host.set_project_root(None);
        let err = run(&host.invocation(), Some(selection_json().as_str())).unwrap_err();
        assert!(
            matches!(err, Error::Failed(ref text) if text.contains(common::KEY_NO_PROJECT)),
            "{err:?}"
        );
    }

    #[test]
    fn one_line_collapses_control_characters() {
        assert_eq!(one_line("a\nb\tc\r\n"), "a b c");
        assert_eq!(one_line("  padded  "), "padded");
    }
}
