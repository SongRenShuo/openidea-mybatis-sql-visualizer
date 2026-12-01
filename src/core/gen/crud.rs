//! CRUD SQL generation from a table description.
//!
//! Identifiers are always quoted using the dialect's canonical style, so the
//! output is independent of the reserved-word tables owned by the dialect
//! lanes. Auto-increment columns are omitted from INSERT and UPDATE SET lists
//! (MyBatis-Plus `IdType.AUTO` semantics), while they stay in SELECT lists and
//! in the primary-key predicate.
//!
//! Three families beyond the original five statements (C-22) mirror the
//! reference `CrudSqlGenerator`:
//!
//! | family | statement |
//! | --- | --- |
//! | full-table SELECT | `SELECT <cols> FROM <t>` |
//! | logic delete | `SELECT … WHERE <pk> AND deleted = 0` / `UPDATE <t> SET deleted = 1 WHERE <pk> AND deleted = 0` |
//! | `@Version` | `UPDATE <t> SET <cols>, version = version + 1 WHERE <pk> AND version = ?` |
//!
//! Which column plays each part is a **parameter**, never a global setting: the
//! caller passes [`CrudOptions`]. `Auto` (the default) accepts the
//! MyBatis-Plus convention — a column named `deleted` for logic delete, one
//! named `version` for optimistic locking — and `Off`/`Named(…)` let a caller
//! opt out or point at another column. A table without such a column simply
//! gets the original five statements.
//!
//! # 与原版的有意差异
//!
//! 1. **`update_by_id` 不排除 `version` 列**（沿用本仓既有语义）。原版
//!    `updateById` 会把 `@Version` 列渲染成 `version = version + 1` 并从 `SET`
//!    里剔除；本模块保留原语句 —— 表里有 `version` 列时它照旧渲染成
//!    `version = ?` 并计入 `params`。乐观锁走**单独的** `update_by_id_versioned`
//!    语句，两种口径各自完整、都不静默改变另一条语句。
//!    这样做的理由：`update_by_id` 的 SQL 与参数是既有调用方（命令面板、MCP、
//!    语料）已经钉住的契约，换口径会让它们在同一次升级里同时变；而「想要乐观锁」
//!    的调用方本来就要多传一个 `version` 参数，让它选一条新语句比让它察觉旧语句
//!    的 `params` 少了一项更容易发现。
//! 2. **`SELECT 全表` / 逻辑删除 / `@Version` 三族只在有对应列时出现**。
//!    原版按实体注解无条件生成；本模块不猜注解，只认 [`CrudOptions`]，所以
//!    没有 `deleted` / `version` 列的表拿到的仍是原来的五条语句。
//! 3. **逻辑删除值可以配置**（`deleted_value` / `alive_value`），原版读
//!    `@TableLogic(delval, value)`；这里由调用方把已解析好的字面量传进来，
//!    模块不解析注解。

use serde::{Deserialize, Serialize};

use super::{GenError, TableSpec, prepare};

/// The generated statement kinds.
///
/// The first five are the original set (their SQL is unchanged); the rest are
/// the C-22 families. New variants are appended so existing callers keep
/// matching on the original five.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CrudKind {
    SelectAll,
    SelectById,
    Insert,
    UpdateById,
    UpdateByIdVersioned,
    DeleteById,
    SelectByIdLogicDelete,
    LogicDeleteById,
    BatchInsert,
}

/// One generated statement plus the parameter sources, in placeholder order.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CrudStatement {
    pub kind: CrudKind,
    pub sql: String,
    /// Column names backing each `?`, in order.
    pub params: Vec<String>,
}

/// How a convention column (logic delete / optimistic lock) is chosen.
///
/// `Auto` never invents a column: it only picks a column the table really has,
/// by the MyBatis-Plus default name. A caller that knows the mapping
/// (`@TableLogic(delval)`, `@Version` on a differently named field) passes
/// [`ColumnPick::Named`], and one that wants the original five statements back
/// passes [`ColumnPick::Off`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ColumnPick {
    /// Use the convention-named column when the table has it.
    Auto,
    /// Never emit the family.
    Off,
    /// Use exactly this column; a table without it is an explicit error rather
    /// than a silent omission.
    Named(String),
}

impl Default for ColumnPick {
    fn default() -> Self {
        ColumnPick::Auto
    }
}

/// Column name the reference logic-delete variant assumes (MyBatis-Plus
/// `GlobalConfig.DbConfig.logicDeleteField` default).
pub const DEFAULT_LOGIC_DELETE_COLUMN: &str = "deleted";
/// `logic-delete-value` default: what a soft-deleted row holds.
pub const DEFAULT_DELETED_VALUE: &str = "1";
/// `logic-not-delete-value` default: what a live row holds.
pub const DEFAULT_ALIVE_VALUE: &str = "0";
/// Field name the reference `@Version` rendering is written against.
pub const DEFAULT_VERSION_COLUMN: &str = "version";

/// How the extended families are generated.
///
/// Defaults reproduce the reference: `Auto`/`Auto`, `deleted = 1` for the
/// soft-delete write, `deleted = 0` for the live-row predicate, and the
/// full-table `SELECT` switched on.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CrudOptions {
    #[serde(default)]
    pub logic_delete: ColumnPick,
    /// Value written by the soft-delete statement (`logic-delete-value`).
    #[serde(default = "default_deleted_value")]
    pub deleted_value: String,
    /// Value a live row must hold (`logic-not-delete-value`).
    #[serde(default = "default_alive_value")]
    pub alive_value: String,
    #[serde(default)]
    pub version_column: ColumnPick,
    /// Emit the full-table `SELECT`.
    #[serde(default = "default_true")]
    pub select_all: bool,
}

fn default_deleted_value() -> String {
    DEFAULT_DELETED_VALUE.to_string()
}

fn default_alive_value() -> String {
    DEFAULT_ALIVE_VALUE.to_string()
}

fn default_true() -> bool {
    true
}

impl Default for CrudOptions {
    fn default() -> Self {
        Self {
            logic_delete: ColumnPick::Auto,
            deleted_value: default_deleted_value(),
            alive_value: default_alive_value(),
            version_column: ColumnPick::Auto,
            select_all: true,
        }
    }
}

/// Generate the standard CRUD set with default [`CrudOptions`]. The batch
/// example uses two rows; use [`crud_batch`] for a different row count.
pub fn crud(spec: &TableSpec, dialect: &str) -> Result<Vec<CrudStatement>, GenError> {
    crud_batch(spec, dialect, 2)
}

/// Generate the standard CRUD set with `batch_rows` placeholder rows in the
/// batch insert, and default [`CrudOptions`].
pub fn crud_batch(
    spec: &TableSpec,
    dialect: &str,
    batch_rows: usize,
) -> Result<Vec<CrudStatement>, GenError> {
    crud_batch_with(spec, dialect, batch_rows, &CrudOptions::default())
}

/// [`crud`] with explicit [`CrudOptions`].
pub fn crud_with(
    spec: &TableSpec,
    dialect: &str,
    options: &CrudOptions,
) -> Result<Vec<CrudStatement>, GenError> {
    crud_batch_with(spec, dialect, 2, options)
}

/// [`crud_batch`] with explicit [`CrudOptions`].
pub fn crud_batch_with(
    spec: &TableSpec,
    dialect: &str,
    batch_rows: usize,
    options: &CrudOptions,
) -> Result<Vec<CrudStatement>, GenError> {
    let profile = prepare(spec, dialect)?;
    let pks = spec.primary_keys();
    if pks.is_empty() {
        return Err(GenError::NoPrimaryKey);
    }
    if batch_rows == 0 {
        return Err(GenError::unresolved(
            "gen.crud.batch_rows_zero",
            serde_json::json!({ "table": spec.name }),
        ));
    }

    let table = profile.quote_table(spec.schema.as_deref(), &spec.name);
    let select_columns = spec
        .columns
        .iter()
        .map(|c| profile.quote(&c.name))
        .collect::<Vec<_>>()
        .join(", ");
    let where_pk = pks
        .iter()
        .map(|c| format!("{} = ?", profile.quote(&c.name)))
        .collect::<Vec<_>>()
        .join(" AND ");
    let pk_params = pks.iter().map(|c| c.name.clone()).collect::<Vec<_>>();

    let logic_column = resolve_column(
        spec,
        &options.logic_delete,
        DEFAULT_LOGIC_DELETE_COLUMN,
        "gen.crud.logic_column_missing",
    )?;
    let version_column = resolve_column(
        spec,
        &options.version_column,
        DEFAULT_VERSION_COLUMN,
        "gen.crud.version_column_missing",
    )?;

    let insert_columns = spec.writable_columns();
    if insert_columns.is_empty() {
        return Err(GenError::NoColumns);
    }
    let insert_names = insert_columns
        .iter()
        .map(|c| profile.quote(&c.name))
        .collect::<Vec<_>>()
        .join(", ");
    let insert_placeholders = vec!["?"; insert_columns.len()].join(", ");

    // SET columns of the plain UPDATE: everything that is neither a key nor an
    // auto-increment column. This is the original set, unchanged — a table with
    // a `version` column keeps rendering `version = ?` there, so callers that
    // already relied on this statement see no difference. The optimistic-lock
    // rendering lives in its own `update_by_id_versioned` statement.
    let set_columns = spec
        .columns
        .iter()
        .filter(|c| !c.primary_key && !c.auto_increment)
        .collect::<Vec<_>>();
    if set_columns.is_empty() {
        return Err(GenError::NoColumns);
    }
    let set_sql = set_columns
        .iter()
        .map(|c| format!("{} = ?", profile.quote(&c.name)))
        .collect::<Vec<_>>()
        .join(", ");
    // The versioned statement drops the lock column from the plain SET list and
    // renders it as `version = version + 1` instead.
    // The versioned statement also drops the logic-delete column: that flag is
    // part of the WHERE guard (`deleted = 0`), never something a version bump
    // rewrites — same rule MyBatis-Plus applies to `updateById`.
    let versioned_set_columns = set_columns
        .iter()
        .filter(|c| {
            version_column
                .as_deref()
                .is_none_or(|v| !c.name.eq_ignore_ascii_case(v))
                && logic_column
                    .as_deref()
                    .is_none_or(|l| !c.name.eq_ignore_ascii_case(l))
        })
        .copied()
        .collect::<Vec<_>>();

    let mut statements = Vec::new();

    if options.select_all {
        statements.push(CrudStatement {
            kind: CrudKind::SelectAll,
            sql: format!("SELECT {select_columns} FROM {table}"),
            params: Vec::new(),
        });
    }

    statements.push(CrudStatement {
        kind: CrudKind::SelectById,
        sql: format!("SELECT {select_columns} FROM {table} WHERE {where_pk}"),
        params: pk_params.clone(),
    });

    if let Some(logic) = logic_column.as_deref() {
        statements.push(CrudStatement {
            kind: CrudKind::SelectByIdLogicDelete,
            sql: format!(
                "SELECT {select_columns} FROM {table} WHERE {where_pk} AND {logic} = {alive}",
                logic = profile.quote(logic),
                alive = literal(&options.alive_value),
            ),
            params: pk_params.clone(),
        });
    }

    statements.push(CrudStatement {
        kind: CrudKind::Insert,
        sql: format!("INSERT INTO {table} ({insert_names}) VALUES ({insert_placeholders})"),
        params: insert_columns.iter().map(|c| c.name.clone()).collect(),
    });

    let mut update_params: Vec<String> = set_columns.iter().map(|c| c.name.clone()).collect();
    update_params.extend(pk_params.iter().cloned());
    statements.push(CrudStatement {
        kind: CrudKind::UpdateById,
        sql: format!("UPDATE {table} SET {set_sql} WHERE {where_pk}"),
        params: update_params,
    });

    if let Some(version) = version_column.as_deref() {
        let quoted_version = profile.quote(version);
        let versioned_set_sql = versioned_set_columns
            .iter()
            .map(|c| format!("{} = ?", profile.quote(&c.name)))
            .collect::<Vec<_>>()
            .join(", ");
        let set_sql = if versioned_set_sql.is_empty() {
            format!("{quoted_version} = {quoted_version} + 1")
        } else {
            format!("{versioned_set_sql}, {quoted_version} = {quoted_version} + 1")
        };
        let mut params: Vec<String> = versioned_set_columns
            .iter()
            .map(|c| c.name.clone())
            .collect();
        params.extend(pk_params.iter().cloned());
        params.push(version.to_string());
        statements.push(CrudStatement {
            kind: CrudKind::UpdateByIdVersioned,
            sql: format!("UPDATE {table} SET {set_sql} WHERE {where_pk} AND {quoted_version} = ?"),
            params,
        });
    }

    statements.push(CrudStatement {
        kind: CrudKind::DeleteById,
        sql: format!("DELETE FROM {table} WHERE {where_pk}"),
        params: pk_params.clone(),
    });

    if let Some(logic) = logic_column.as_deref() {
        statements.push(CrudStatement {
            kind: CrudKind::LogicDeleteById,
            sql: format!(
                "UPDATE {table} SET {logic} = {deleted} WHERE {where_pk} AND {logic} = {alive}",
                logic = profile.quote(logic),
                deleted = literal(&options.deleted_value),
                alive = literal(&options.alive_value),
            ),
            params: pk_params,
        });
    }

    let row = format!("({})", vec!["?"; insert_columns.len()].join(", "));
    let batch_values = vec![row; batch_rows].join(", ");
    let batch_params = (0..batch_rows)
        .flat_map(|_| insert_columns.iter().map(|c| c.name.clone()))
        .collect();
    statements.push(CrudStatement {
        kind: CrudKind::BatchInsert,
        sql: format!("INSERT INTO {table} ({insert_names}) VALUES {batch_values}"),
        params: batch_params,
    });

    Ok(statements)
}

/// Resolve one convention column.
///
/// `Auto` only ever picks a column that exists (case-insensitively) under the
/// convention name; `Named` demands that exact column, so a caller's explicit
/// mapping cannot silently degrade into "no statement".
fn resolve_column(
    spec: &TableSpec,
    pick: &ColumnPick,
    convention: &str,
    missing_key: &str,
) -> Result<Option<String>, GenError> {
    match pick {
        ColumnPick::Off => Ok(None),
        ColumnPick::Auto => Ok(spec
            .columns
            .iter()
            .find(|c| c.name.eq_ignore_ascii_case(convention))
            .map(|c| c.name.clone())),
        ColumnPick::Named(name) => spec
            .columns
            .iter()
            .find(|c| c.name.eq_ignore_ascii_case(name))
            .map(|c| Some(c.name.clone()))
            .ok_or_else(|| {
                GenError::unresolved(
                    missing_key,
                    serde_json::json!({ "table": spec.name, "column": name }),
                )
            }),
    }
}

/// Render a configured value: a bare number stays numeric (matching the
/// reference's `deleted = 1`), anything else is single-quoted with the quote
/// doubled. Never guesses a type — the caller supplies the text.
fn literal(value: &str) -> String {
    if !value.is_empty()
        && value
            .chars()
            .all(|c| c.is_ascii_digit() || matches!(c, '-' | '+' | '.'))
    {
        value.to_string()
    } else {
        format!("'{}'", value.replace('\'', "''"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::r#gen::ColumnSpec;

    fn user_table() -> TableSpec {
        TableSpec::new(
            "user",
            vec![
                ColumnSpec::new("id").primary_key().auto_increment(),
                ColumnSpec::new("name"),
                ColumnSpec::new("status"),
            ],
        )
    }

    fn versioned_table() -> TableSpec {
        TableSpec::new(
            "user",
            vec![
                ColumnSpec::new("id").primary_key().auto_increment(),
                ColumnSpec::new("name"),
                ColumnSpec::new("version"),
            ],
        )
    }

    fn soft_delete_table() -> TableSpec {
        TableSpec::new(
            "user",
            vec![
                ColumnSpec::new("id").primary_key().auto_increment(),
                ColumnSpec::new("name"),
                ColumnSpec::new("deleted"),
            ],
        )
    }

    fn stmt(out: &[CrudStatement], kind: CrudKind) -> &CrudStatement {
        out.iter().find(|s| s.kind == kind).expect("statement")
    }

    fn has_kind(out: &[CrudStatement], kind: CrudKind) -> bool {
        out.iter().any(|s| s.kind == kind)
    }

    #[test]
    fn full_table_select_leads_the_set_and_takes_no_params() {
        let out = crud(&user_table(), "mysql").unwrap();
        assert_eq!(out.first().map(|s| s.kind), Some(CrudKind::SelectAll));
        let select_all = stmt(&out, CrudKind::SelectAll);
        assert_eq!(select_all.sql, "SELECT `id`, `name`, `status` FROM `user`");
        assert!(select_all.params.is_empty());
        assert_eq!(out.len(), 6, "five original statements plus SELECT all");
        // Opting out restores the original five.
        let plain = crud_with(
            &user_table(),
            "mysql",
            &CrudOptions {
                select_all: false,
                ..CrudOptions::default()
            },
        )
        .unwrap();
        assert_eq!(plain.len(), 5);
        assert!(!has_kind(&plain, CrudKind::SelectAll));
    }

    #[test]
    fn logic_delete_variants_are_generated_from_the_default_column() {
        let out = crud(&soft_delete_table(), "mysql").unwrap();
        let select = stmt(&out, CrudKind::SelectByIdLogicDelete);
        assert_eq!(
            select.sql,
            "SELECT `id`, `name`, `deleted` FROM `user` \
             WHERE `id` = ? AND `deleted` = 0"
        );
        assert_eq!(select.params, vec!["id"]);
        let logical = stmt(&out, CrudKind::LogicDeleteById);
        assert_eq!(
            logical.sql,
            "UPDATE `user` SET `deleted` = 1 WHERE `id` = ? AND `deleted` = 0"
        );
        assert_eq!(logical.params, vec!["id"]);
        // The original variants keep their exact SQL.
        assert_eq!(
            stmt(&out, CrudKind::DeleteById).sql,
            "DELETE FROM `user` WHERE `id` = ?"
        );
        assert_eq!(
            stmt(&out, CrudKind::SelectById).sql,
            "SELECT `id`, `name`, `deleted` FROM `user` WHERE `id` = ?"
        );
    }

    #[test]
    fn logic_delete_values_and_column_are_configurable() {
        let table = TableSpec::new(
            "doc",
            vec![
                ColumnSpec::new("id").primary_key(),
                ColumnSpec::new("body"),
                ColumnSpec::new("is_removed"),
            ],
        );
        let options = CrudOptions {
            logic_delete: ColumnPick::Named("is_removed".to_string()),
            // Values are rendered through `literal()`, which quotes strings
            // itself — so these are the bare values, not pre-quoted literals.
            deleted_value: "Y".to_string(),
            alive_value: "N".to_string(),
            ..CrudOptions::default()
        };
        let out = crud_with(&table, "postgresql", &options).unwrap();
        assert_eq!(
            stmt(&out, CrudKind::SelectByIdLogicDelete).sql,
            "SELECT \"id\", \"body\", \"is_removed\" FROM \"doc\" \
             WHERE \"id\" = ? AND \"is_removed\" = 'N'"
        );
        assert_eq!(
            stmt(&out, CrudKind::LogicDeleteById).sql,
            "UPDATE \"doc\" SET \"is_removed\" = 'Y' WHERE \"id\" = ? AND \"is_removed\" = 'N'"
        );
    }

    #[test]
    fn a_named_logic_column_that_does_not_exist_is_an_explicit_error() {
        let options = CrudOptions {
            logic_delete: ColumnPick::Named("gone".to_string()),
            ..CrudOptions::default()
        };
        let err = crud_with(&user_table(), "mysql", &options).unwrap_err();
        assert_eq!(err.message_key(), Some("gen.crud.logic_column_missing"));
    }

    #[test]
    fn logic_delete_off_emits_no_variant_even_when_the_column_exists() {
        let options = CrudOptions {
            logic_delete: ColumnPick::Off,
            ..CrudOptions::default()
        };
        let out = crud_with(&soft_delete_table(), "mysql", &options).unwrap();
        assert!(!has_kind(&out, CrudKind::SelectByIdLogicDelete));
        assert!(!has_kind(&out, CrudKind::LogicDeleteById));
    }

    #[test]
    fn versioned_update_bumps_the_lock_column_and_filters_on_it() {
        let out = crud(&versioned_table(), "mysql").unwrap();
        let versioned = stmt(&out, CrudKind::UpdateByIdVersioned);
        assert_eq!(
            versioned.sql,
            "UPDATE `user` SET `name` = ?, `version` = `version` + 1 \
             WHERE `id` = ? AND `version` = ?"
        );
        assert_eq!(versioned.params, vec!["name", "id", "version"]);
        // The plain UPDATE keeps rendering the lock column as a bound value.
        assert_eq!(
            stmt(&out, CrudKind::UpdateById).sql,
            "UPDATE `user` SET `name` = ?, `version` = ? WHERE `id` = ?"
        );
    }

    #[test]
    fn versioned_update_of_a_lock_only_table_still_renders() {
        let table = TableSpec::new(
            "counter",
            vec![
                ColumnSpec::new("id").primary_key(),
                ColumnSpec::new("version"),
            ],
        );
        let out = crud(&table, "mysql").unwrap();
        assert_eq!(
            stmt(&out, CrudKind::UpdateByIdVersioned).sql,
            "UPDATE `counter` SET `version` = `version` + 1 \
             WHERE `id` = ? AND `version` = ?"
        );
        assert_eq!(
            stmt(&out, CrudKind::UpdateByIdVersioned).params,
            vec!["id", "version"]
        );
    }

    #[test]
    fn composite_key_with_logic_delete_and_version_combines_both_variants() {
        let table = TableSpec::new(
            "order_item",
            vec![
                ColumnSpec::new("order_id").primary_key(),
                ColumnSpec::new("line_no").primary_key(),
                ColumnSpec::new("qty"),
                ColumnSpec::new("deleted"),
                ColumnSpec::new("version"),
            ],
        );
        let out = crud(&table, "mysql").unwrap();
        assert_eq!(
            stmt(&out, CrudKind::LogicDeleteById).sql,
            "UPDATE `order_item` SET `deleted` = 1 \
             WHERE `order_id` = ? AND `line_no` = ? AND `deleted` = 0"
        );
        assert_eq!(
            stmt(&out, CrudKind::UpdateByIdVersioned).params,
            vec!["qty", "order_id", "line_no", "version"]
        );
    }

    #[test]
    fn options_are_serde_roundtrippable() {
        let options = CrudOptions {
            logic_delete: ColumnPick::Named("flag".to_string()),
            deleted_value: "9".to_string(),
            alive_value: "0".to_string(),
            version_column: ColumnPick::Off,
            select_all: false,
        };
        let json = serde_json::to_string(&options).unwrap();
        let back: CrudOptions = serde_json::from_str(&json).unwrap();
        assert_eq!(back, options);
        // The default is the reference convention.
        let default: CrudOptions = serde_json::from_str("{}").unwrap();
        assert_eq!(default, CrudOptions::default());
        assert_eq!(default.alive_value, "0");
        assert_eq!(default.deleted_value, "1");
        assert!(default.select_all);
    }

    #[test]
    fn mysql_quotes_with_backticks_and_skips_auto_column_on_insert() {
        let out = crud(&user_table(), "mysql").unwrap();
        let select = stmt(&out, CrudKind::SelectById);
        assert_eq!(
            select.sql,
            "SELECT `id`, `name`, `status` FROM `user` WHERE `id` = ?"
        );
        let insert = stmt(&out, CrudKind::Insert);
        assert_eq!(
            insert.sql,
            "INSERT INTO `user` (`name`, `status`) VALUES (?, ?)"
        );
        assert_eq!(insert.params, vec!["name", "status"]);
    }

    #[test]
    fn postgresql_quotes_with_double_quotes() {
        let out = crud(&user_table(), "postgresql").unwrap();
        assert_eq!(
            stmt(&out, CrudKind::DeleteById).sql,
            "DELETE FROM \"user\" WHERE \"id\" = ?"
        );
    }

    #[test]
    fn sqlserver_quotes_with_brackets() {
        let out = crud(&user_table(), "sqlserver").unwrap();
        assert_eq!(
            stmt(&out, CrudKind::SelectById).sql,
            "SELECT [id], [name], [status] FROM [user] WHERE [id] = ?"
        );
    }

    #[test]
    fn oracle_quotes_with_double_quotes() {
        let out = crud(&user_table(), "oracle").unwrap();
        assert!(stmt(&out, CrudKind::Insert).sql.contains("INTO \"user\""));
    }

    #[test]
    fn update_sets_non_key_columns_and_filters_by_key() {
        let out = crud(&user_table(), "mysql").unwrap();
        let update = stmt(&out, CrudKind::UpdateById);
        assert_eq!(
            update.sql,
            "UPDATE `user` SET `name` = ?, `status` = ? WHERE `id` = ?"
        );
        assert_eq!(update.params, vec!["name", "status", "id"]);
    }

    #[test]
    fn composite_primary_key_uses_and_predicate() {
        let table = TableSpec::new(
            "order_item",
            vec![
                ColumnSpec::new("order_id").primary_key(),
                ColumnSpec::new("line_no").primary_key(),
                ColumnSpec::new("qty"),
            ],
        );
        let out = crud(&table, "mysql").unwrap();
        assert_eq!(
            stmt(&out, CrudKind::SelectById).sql,
            "SELECT `order_id`, `line_no`, `qty` FROM `order_item` \
             WHERE `order_id` = ? AND `line_no` = ?"
        );
        assert_eq!(
            stmt(&out, CrudKind::DeleteById).params,
            vec!["order_id", "line_no"]
        );
    }

    #[test]
    fn batch_insert_repeats_placeholders_for_each_row() {
        let out = crud_batch(&user_table(), "mysql", 3).unwrap();
        let batch = stmt(&out, CrudKind::BatchInsert);
        assert_eq!(
            batch.sql,
            "INSERT INTO `user` (`name`, `status`) VALUES (?, ?), (?, ?), (?, ?)"
        );
        assert_eq!(batch.params.len(), 6);
        assert_eq!(
            batch.params,
            vec!["name", "status", "name", "status", "name", "status"]
        );
    }

    #[test]
    fn one_row_batch_matches_plain_insert_shape() {
        let out = crud_batch(&user_table(), "mysql", 1).unwrap();
        let batch = stmt(&out, CrudKind::BatchInsert);
        assert_eq!(
            batch.sql,
            "INSERT INTO `user` (`name`, `status`) VALUES (?, ?)"
        );
    }

    #[test]
    fn schema_is_qualified() {
        let table = user_table().with_schema("app");
        let out = crud(&table, "postgresql").unwrap();
        assert!(
            stmt(&out, CrudKind::Insert)
                .sql
                .contains("\"app\".\"user\"")
        );
    }

    #[test]
    fn no_primary_key_is_rejected() {
        let table = TableSpec::new("log", vec![ColumnSpec::new("message")]);
        assert_eq!(crud(&table, "mysql"), Err(GenError::NoPrimaryKey));
    }

    #[test]
    fn empty_columns_are_rejected() {
        let table = TableSpec::new("empty", vec![]);
        assert_eq!(crud(&table, "mysql"), Err(GenError::NoColumns));
    }

    #[test]
    fn unknown_dialect_is_rejected() {
        let err = crud(&user_table(), "no-such-db").unwrap_err();
        assert_eq!(err, GenError::UnknownDialect("no-such-db".to_string()));
    }

    #[test]
    fn zero_batch_rows_is_rejected() {
        let err = crud_batch(&user_table(), "mysql", 0).unwrap_err();
        assert_eq!(err.message_key(), Some("gen.crud.batch_rows_zero"));
    }

    #[test]
    fn table_with_only_auto_key_cannot_insert() {
        let table = TableSpec::new(
            "seq",
            vec![ColumnSpec::new("id").primary_key().auto_increment()],
        );
        assert_eq!(crud(&table, "mysql"), Err(GenError::NoColumns));
    }

    #[test]
    fn auto_increment_column_is_not_updated() {
        let table = TableSpec::new(
            "seq",
            vec![
                ColumnSpec::new("id").primary_key(),
                ColumnSpec::new("seq_no").auto_increment(),
                ColumnSpec::new("name"),
            ],
        );
        let out = crud(&table, "mysql").unwrap();
        let update = stmt(&out, CrudKind::UpdateById);
        assert!(update.sql.contains("SET `name` = ?"));
        assert!(!update.sql.contains("`seq_no` = ?"));
    }

    #[test]
    fn statements_are_serde_roundtrippable() {
        let out = crud(&user_table(), "mysql").unwrap();
        let json = serde_json::to_string(&out).unwrap();
        let back: Vec<CrudStatement> = serde_json::from_str(&json).unwrap();
        assert_eq!(back, out);
    }
}
