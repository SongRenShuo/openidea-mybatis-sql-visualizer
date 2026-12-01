//! `@Version` / `@TableLogic` injection for the wrapper renderer (T-D304).
//!
//! The reference injects these two annotations into its structured statement
//! model after parsing and before rendering (`SqlPreviewService.kt:535-545`).
//! The injected conditions carry `toggle = null`, so they never appear as a
//! dynamic condition row: they exist only in the final SQL text. This module
//! follows the same rule — it returns text to append, and never touches
//! [`WrapperChain`].
//!
//! # What the reference does (and this module copies)
//!
//! | statement | `@Version` | `@TableLogic` |
//! | --- | --- | --- |
//! | SELECT | — | WHERE `deleted = 0` |
//! | DELETE | — | WHERE `deleted = 0` (the DELETE is not rewritten) |
//! | UPDATE | SET `version = version + 1`, WHERE `version = ?` | — (an update may change `deleted` itself) |
//! | MPJ joined SELECT | — | main table in WHERE, joined tables in their `ON` |
//!
//! Two facts the reference establishes and this port keeps:
//!
//! - the logic-delete value is **not** read from `@TableLogic(value/delval)`;
//!   the annotation is only tested for presence, and the value comes from the
//!   settings page (`preview.logicDeleteValue`, default `0`);
//! - an explicit `set(Entity::getVersion, …)` or a condition that already
//!   references the version column suppresses the whole optimistic-lock
//!   injection (`SqlPreviewService.kt:1674-1677`).

use crate::core::dialect::Dialect;
use crate::core::xml::intercept::{append_condition, literal};

use super::wrapper::{
    CondNode, EntityColumns, SetItem, Value, WrapperChain, WrapperKind, render_column_name,
};

/// The `@Version` / `@TableLogic` columns one entity declares.
///
/// The value of the logic-delete condition lives here too: it comes from a
/// setting, and carrying it on the projection keeps `analyze::wrapper` free of
/// `host::` calls (the command layer fills it in).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EntityIntercepts {
    /// `@Version` column name (`None` = no such field).
    pub version: Option<String>,
    /// `@TableLogic` column name; presence only, the value is a setting.
    pub logic_delete: Option<String>,
    /// The literal the logic-delete condition compares against
    /// (`preview.logicDeleteValue`, default `0`).
    pub logic_delete_value: String,
}

impl Default for EntityIntercepts {
    fn default() -> Self {
        EntityIntercepts {
            version: None,
            logic_delete: None,
            logic_delete_value: "0".to_string(),
        }
    }
}

/// The chain-level logic-delete switches, MPJ's official six methods
/// (`JoinAbstractWrapper.disableLogicDel()` …), evaluated in source order the
/// way the reference's `evaluateLogicDeleteState` does — a chain may turn the
/// injection off and back on, and the last call wins.
///
/// | method | field |
/// | --- | --- |
/// | `disableLogicDel` / `enableLogicDel` | [`main_active`] |
/// | `disableSubLogicDel` / `enableSubLogicDel` | [`sub_active`] |
/// | `logicDelToOn` / `logicDelToWhere` | [`sub_to_where`] |
///
/// `logicDelToOn` / `logicDelToWhere` move only the **joined** tables'
/// condition (ON ↔ end of WHERE); the main table's stays in the WHERE either
/// way, which is what MPJ does (the reference documents this as a correction to
/// its own first approximation).
///
/// [`main_active`]: LogicDeleteState::main_active
/// [`sub_active`]: LogicDeleteState::sub_active
/// [`sub_to_where`]: LogicDeleteState::sub_to_where
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LogicDeleteState {
    /// Inject the main table's logic-delete condition (default on).
    pub main_active: bool,
    /// Inject the joined tables' logic-delete conditions (default on).
    pub sub_active: bool,
    /// Put the joined tables' conditions in the WHERE instead of their ON.
    pub sub_to_where: bool,
}

impl Default for LogicDeleteState {
    fn default() -> Self {
        LogicDeleteState {
            main_active: true,
            sub_active: true,
            sub_to_where: false,
        }
    }
}

/// The condition to append at the end of the statement's top-level WHERE.
///
/// SELECT and DELETE get the logic-delete condition; UPDATE gets the
/// optimistic-lock predicate. `alias` is the main table's alias — `Some` for an
/// MPJ chain (`t.deleted`), `None` for a single-table one (`deleted`).
pub fn where_suffix(
    kind: WrapperKind,
    main: &EntityIntercepts,
    alias: Option<&str>,
    dialect: &Dialect,
) -> Option<String> {
    match kind {
        WrapperKind::Query | WrapperKind::Delete => main.logic_delete.as_ref().map(|column| {
            format!(
                "{} = {}",
                qualified(column, alias, dialect),
                literal(&main.logic_delete_value)
            )
        }),
        WrapperKind::Update => main
            .version
            .as_ref()
            .map(|column| format!("{} = ?", qualified(column, alias, dialect))),
    }
}

/// The assignment to append at the end of an UPDATE's SET list.
///
/// Only UPDATE has a SET list, and only the optimistic lock adds to it.
pub fn set_suffix(
    kind: WrapperKind,
    main: &EntityIntercepts,
    alias: Option<&str>,
    dialect: &Dialect,
) -> Option<String> {
    if kind != WrapperKind::Update {
        return None;
    }
    main.version.as_ref().map(|column| {
        let column = qualified(column, alias, dialect);
        format!("{column} = {column} + 1")
    })
}

/// The logic-delete condition to append to a joined table's `ON` clause.
pub fn join_on_suffix(
    related: &EntityIntercepts,
    alias: &str,
    dialect: &Dialect,
) -> Option<String> {
    related.logic_delete.as_ref().map(|column| {
        format!(
            "{} = {}",
            qualified(column, Some(alias), dialect),
            literal(&related.logic_delete_value)
        )
    })
}

/// Appends `condition` to an already rendered WHERE clause (or starts one).
///
/// The caller passes the clause `render_where` produced — before GROUP BY /
/// ORDER BY / `last` are appended — so the condition lands at the end of the
/// top-level WHERE and never inside a nested group or a sub-select.
pub fn append_where(where_sql: Option<String>, condition: Option<&str>) -> Option<String> {
    match (where_sql, condition) {
        (None, None) => None,
        (Some(where_sql), None) => Some(where_sql),
        // `append_condition` reads a WHERE-less statement as one that needs a
        // new `WHERE`; its result carries the separator space for that case.
        (None, Some(condition)) => Some(append_condition("", condition).trim_start().to_string()),
        (Some(where_sql), Some(condition)) => Some(append_condition(&where_sql, condition)),
    }
}

/// Everything one render has to append, computed once from the chain.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Injection {
    /// Appended at the end of the top-level WHERE.
    pub where_cond: Option<String>,
    /// Appended at the end of an MPJ UPDATE's SET list.
    pub set_fragment: Option<String>,
    /// One entry per `chain.joins`, in order: the condition appended to that
    /// join's `ON`.
    pub join_conds: Vec<Option<String>>,
    /// Parameter sources the WHERE condition introduced (the version `?`).
    pub params: Vec<String>,
    /// Human-readable explanations for what was deliberately skipped.
    pub notes: Vec<String>,
}

/// Works out what this chain needs injected.
///
/// `chain` is the parsed chain *before* the page's switched-off conditions are
/// removed: the reference decides on the statement model it built, so a
/// condition the reader merely hid still suppresses the duplicate injection.
pub fn plan(
    chain: &WrapperChain,
    columns: &EntityColumns,
    alias: Option<&str>,
    dialect: &Dialect,
) -> Injection {
    let main = &columns.intercepts;
    let state = chain.logic_del;
    let mut injection = Injection::default();
    match chain.kind {
        WrapperKind::Update => {
            if let Some(column) = main.version.as_deref() {
                // The reference skips the whole optimistic-lock injection when
                // the version column is already set or compared.
                if sets_mention(chain, column) || conditions_mention(&chain.conditions, column) {
                    injection.notes.push(format!(
                        "`{column}` is already set or compared; the optimistic-lock injection was skipped"
                    ));
                } else {
                    injection.set_fragment = set_suffix(chain.kind, main, alias, dialect);
                    injection.where_cond = where_suffix(chain.kind, main, alias, dialect);
                    if injection.where_cond.is_some() {
                        // The reference shows a bare `?` with no name. A wrapper
                        // parameter row here is named `#<source>`, so `?` would
                        // render as `#?`; the column name reads better.
                        injection.params.push(column.to_string());
                    }
                }
            }
        }
        WrapperKind::Query | WrapperKind::Delete => {
            if let Some(column) = main.logic_delete.as_deref() {
                if conditions_mention(&chain.conditions, column) {
                    injection.notes.push(format!(
                        "`{column}` is already part of the conditions; the logic-delete condition was not appended twice"
                    ));
                } else if !state.main_active {
                    // `disableLogicDel()` on the chain: the runtime injects no
                    // main-table condition, so neither does the preview.
                    injection.notes.push(format!(
                        "the chain disables the logic delete (`disableLogicDel`), so `{column}` is not appended"
                    ));
                } else {
                    injection.where_cond = where_suffix(chain.kind, main, alias, dialect);
                }
            }
        }
    }
    // A joined table's logic delete goes into that join's ON (the reference's
    // `SqlPreviewServiceEnhancements.kt:404-416`) — or, after
    // `logicDelToWhere()`, to the end of the WHERE. UPDATE and DELETE never
    // inject logic delete, so only a joined SELECT gets here.
    //
    // The WHERE-resident conditions trail the main table's: the reference
    // builds `conditions = statement.conditions + main + subWhere`, so the
    // order here has to match or the two statements differ.
    let mut sub_where: Vec<String> = Vec::new();
    for join in &chain.joins {
        let condition = if chain.kind == WrapperKind::Query && state.sub_active {
            columns
                .related
                .iter()
                .find(|entity| !join.table.is_empty() && entity.table == join.table)
                .and_then(|entity| {
                    let column = entity.intercepts.logic_delete.as_deref()?;
                    if join.raw.is_some() || conditions_mention(&join.on, column) {
                        return None;
                    }
                    join_on_suffix(&entity.intercepts, &join.alias, dialect)
                })
        } else {
            None
        };
        match (condition, state.sub_to_where) {
            (Some(condition), true) => {
                sub_where.push(condition);
                injection.join_conds.push(None);
            }
            (condition, _) => injection.join_conds.push(condition),
        }
    }
    if !sub_where.is_empty() {
        let joined = sub_where.join(" AND ");
        injection.where_cond = Some(match injection.where_cond.take() {
            Some(existing) => format!("{existing} AND {joined}"),
            None => joined,
        });
    }
    if chain.kind == WrapperKind::Query && !state.sub_active && !chain.joins.is_empty() {
        injection.notes.push(
            "the chain disables the joined tables' logic delete (`disableSubLogicDel`), so no joined condition is appended"
                .to_string(),
        );
    }
    injection
}

/// The column rendered under the statement's alias, quoted by the dialect.
fn qualified(column: &str, alias: Option<&str>, dialect: &Dialect) -> String {
    match alias.filter(|alias| !alias.is_empty()) {
        Some(alias) => render_column_name(&format!("{alias}.{column}"), dialect),
        None => render_column_name(column, dialect),
    }
}

/// True when a SET item assigns or names the column.
fn sets_mention(chain: &WrapperChain, column: &str) -> bool {
    chain.sets.iter().any(|item| match item {
        SetItem::Assign { column: name, .. } => mentions(name, column),
        SetItem::Raw(fragment) => mentions(fragment, column),
    })
}

/// True when the condition tree references the column.
fn conditions_mention(nodes: &[CondNode], column: &str) -> bool {
    nodes.iter().any(|node| match node {
        CondNode::Leaf(leaf) => {
            // `Op::Raw` keeps a whole rendered fragment in `column`, so the
            // token scan covers it the same way it covers a plain name.
            mentions(&leaf.column, column)
                || leaf.values.iter().any(|value| match value {
                    Value::Column(name) => mentions(name, column),
                    _ => false,
                })
        }
        CondNode::Group { inner, .. } => conditions_mention(inner, column),
    })
}

/// True when `text` contains `column` as an identifier (its last dotted
/// segment, quotes stripped, case-insensitive).
fn mentions(text: &str, column: &str) -> bool {
    text.split(|c: char| {
        !(c.is_alphanumeric()
            || c == '_'
            || c == '.'
            || c == '`'
            || c == '"'
            || c == '['
            || c == ']')
    })
    .filter(|token| !token.is_empty())
    .any(|token| last_segment(token).eq_ignore_ascii_case(column))
}

/// The column part of a possibly qualified / quoted name: `t.\`version\`` →
/// `version`.
fn last_segment(text: &str) -> &str {
    text.rsplit('.')
        .next()
        .unwrap_or(text)
        .trim_matches(|c: char| c == '`' || c == '"' || c == '[' || c == ']')
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::analyze::wrapper::{Condition, Connector, Join, JoinKind, Op};
    use crate::core::dialect;

    fn mysql() -> &'static Dialect {
        dialect::by_name("MySQL").expect("MySQL dialect")
    }

    fn columns(version: Option<&str>, logic_delete: Option<&str>) -> EntityColumns {
        let mut columns = EntityColumns::new("User", "sys_user");
        columns.intercepts = EntityIntercepts {
            version: version.map(str::to_string),
            logic_delete: logic_delete.map(str::to_string),
            logic_delete_value: "0".to_string(),
        };
        columns
    }

    fn condition(column: &str) -> CondNode {
        CondNode::Leaf(Condition {
            connector: Connector::And,
            op: Op::Eq,
            column: column.to_string(),
            values: vec![Value::Num("1".to_string())],
            flag: None,
            flag_source: None,
        })
    }

    fn query(conditions: Vec<CondNode>) -> WrapperChain {
        WrapperChain {
            kind: WrapperKind::Query,
            conditions,
            ..Default::default()
        }
    }

    fn update(sets: Vec<SetItem>, conditions: Vec<CondNode>) -> WrapperChain {
        WrapperChain {
            kind: WrapperKind::Update,
            sets,
            conditions,
            ..Default::default()
        }
    }

    fn delete(conditions: Vec<CondNode>) -> WrapperChain {
        WrapperChain {
            kind: WrapperKind::Delete,
            conditions,
            ..Default::default()
        }
    }

    fn assign(column: &str) -> SetItem {
        SetItem::Assign {
            column: column.to_string(),
            value: Value::Num("1".to_string()),
        }
    }

    /// §5.1-1: SELECT with a user condition gets `AND deleted = 0`.
    #[test]
    fn select_appends_logic_delete_after_the_user_condition() {
        let chain = query(vec![condition("status")]);
        let injection = plan(&chain, &columns(None, Some("deleted")), None, mysql());
        assert_eq!(
            append_where(
                Some("WHERE status = 'A'".to_string()),
                injection.where_cond.as_deref()
            ),
            Some("WHERE status = 'A' AND deleted = 0".to_string())
        );
    }

    /// §5.1-2: SELECT without a user condition gets `WHERE deleted = 0`.
    #[test]
    fn select_without_a_condition_starts_the_where_clause() {
        let chain = query(Vec::new());
        let injection = plan(&chain, &columns(None, Some("deleted")), None, mysql());
        assert_eq!(
            append_where(None, injection.where_cond.as_deref()),
            Some("WHERE deleted = 0".to_string())
        );
    }

    /// §5.1-3: no annotation, nothing appended, no note.
    #[test]
    fn an_entity_without_the_annotations_is_left_alone() {
        let chain = query(vec![condition("status")]);
        let injection = plan(&chain, &columns(None, None), None, mysql());
        assert_eq!(injection.where_cond, None);
        assert!(injection.notes.is_empty(), "{injection:?}");
        assert_eq!(
            append_where(
                Some("WHERE status = 'A'".to_string()),
                injection.where_cond.as_deref()
            ),
            Some("WHERE status = 'A'".to_string())
        );
    }

    /// §5.1-4: DELETE gets the logic-delete condition too (never rewritten).
    #[test]
    fn delete_appends_logic_delete_and_stays_a_delete() {
        let chain = delete(vec![condition("id")]);
        let injection = plan(&chain, &columns(None, Some("deleted")), Some("t"), mysql());
        assert_eq!(
            append_where(
                Some("WHERE t.id = 1".to_string()),
                injection.where_cond.as_deref()
            ),
            Some("WHERE t.id = 1 AND t.deleted = 0".to_string())
        );
    }

    /// §5.1-5: UPDATE never injects the logic-delete condition.
    #[test]
    fn update_does_not_inject_logic_delete() {
        let chain = update(vec![assign("status")], vec![condition("id")]);
        let injection = plan(&chain, &columns(None, Some("deleted")), None, mysql());
        assert_eq!(injection.where_cond, None);
        assert_eq!(injection.set_fragment, None);
        assert!(injection.params.is_empty());
    }

    /// §5.1-6: UPDATE injects the optimistic lock on both sides.
    #[test]
    fn update_injects_the_optimistic_lock() {
        let chain = update(vec![assign("status")], vec![condition("id")]);
        let injection = plan(&chain, &columns(Some("version"), None), None, mysql());
        assert_eq!(
            injection.set_fragment.as_deref(),
            Some("version = version + 1")
        );
        assert_eq!(injection.where_cond.as_deref(), Some("version = ?"));
        assert_eq!(injection.params, vec!["version".to_string()]);
    }

    /// §5.1-7: with both annotations, UPDATE injects only the version.
    #[test]
    fn update_with_both_annotations_injects_only_the_version() {
        let chain = update(vec![assign("status")], vec![condition("id")]);
        let injection = plan(
            &chain,
            &columns(Some("version"), Some("deleted")),
            None,
            mysql(),
        );
        assert_eq!(
            injection.set_fragment.as_deref(),
            Some("version = version + 1")
        );
        assert_eq!(injection.where_cond.as_deref(), Some("version = ?"));
    }

    /// §5.1-8: an explicit `set(version, …)` suppresses both sides.
    #[test]
    fn an_explicit_set_of_the_version_suppresses_the_injection() {
        let chain = update(vec![assign("version")], vec![condition("id")]);
        let injection = plan(&chain, &columns(Some("version"), None), None, mysql());
        assert_eq!(injection.set_fragment, None);
        assert_eq!(injection.where_cond, None);
        assert!(injection.params.is_empty());
        assert_eq!(injection.notes.len(), 1, "{injection:?}");
    }

    /// §5.1-9: an explicit `eq(version, …)` suppresses both sides.
    #[test]
    fn an_explicit_condition_on_the_version_suppresses_the_injection() {
        let chain = update(vec![assign("status")], vec![condition("t.version")]);
        let injection = plan(&chain, &columns(Some("version"), None), None, mysql());
        assert_eq!(injection.set_fragment, None);
        assert_eq!(injection.where_cond, None);
        assert_eq!(injection.notes.len(), 1, "{injection:?}");
    }

    /// §5.1-10: a user-written `deleted` condition is not duplicated.
    #[test]
    fn a_user_written_logic_delete_condition_is_not_duplicated() {
        let chain = query(vec![condition("deleted")]);
        let injection = plan(&chain, &columns(None, Some("deleted")), None, mysql());
        assert_eq!(injection.where_cond, None);
        assert_eq!(injection.notes.len(), 1, "{injection:?}");
        assert!(injection.notes[0].contains("deleted"), "{injection:?}");
    }

    /// A `setSql` fragment that already names the version also suppresses the
    /// injection. The reference misses this case (`SetClause.column == null`);
    /// scanning the raw text is cheap, so this port handles it.
    #[test]
    fn a_set_sql_fragment_that_names_the_version_suppresses_the_injection() {
        let chain = update(
            vec![SetItem::Raw("version = version + 1".to_string())],
            vec![condition("id")],
        );
        let injection = plan(&chain, &columns(Some("version"), None), None, mysql());
        assert_eq!(injection.set_fragment, None);
        assert_eq!(injection.where_cond, None);
        assert_eq!(injection.notes.len(), 1, "{injection:?}");
    }

    /// A joined table's logic delete goes into its own ON.
    #[test]
    fn a_joined_entity_adds_its_logic_delete_to_the_on_clause() {
        let mut columns = columns(None, Some("deleted"));
        let mut address = EntityColumns::new("Address", "user_address");
        address.intercepts = EntityIntercepts {
            version: None,
            logic_delete: Some("deleted".to_string()),
            logic_delete_value: "0".to_string(),
        };
        columns = columns.with_related(address);
        let chain = WrapperChain {
            kind: WrapperKind::Query,
            joins: vec![Join {
                kind: JoinKind::Left,
                table: "user_address".to_string(),
                alias: "address".to_string(),
                on: Vec::new(),
                raw: None,
                sub_select: None,
            }],
            ..Default::default()
        };
        let injection = plan(&chain, &columns, Some("t"), mysql());
        assert_eq!(
            injection.join_conds,
            vec![Some("address.deleted = 0".to_string())]
        );
    }

    /// The logic-delete value follows the projection, not the annotation.
    #[test]
    fn the_logic_delete_value_comes_from_the_intercepts() {
        let mut columns = columns(None, Some("deleted"));
        columns.intercepts.logic_delete_value = "1".to_string();
        let chain = query(Vec::new());
        let injection = plan(&chain, &columns, None, mysql());
        assert_eq!(injection.where_cond.as_deref(), Some("deleted = 1"));
    }

    /// The quoted / qualified forms are recognised when deciding to skip.
    #[test]
    fn mention_detection_strips_qualifiers_and_quotes() {
        assert!(mentions("t.`deleted` = 0", "deleted"));
        assert!(mentions("`deleted`", "deleted"));
        assert!(mentions("version = version + 1", "version"));
        assert!(!mentions("t.deleted_at = 0", "deleted"));
    }

    /// MPJ's `disableLogicDel()`: the chain-level switch wins over the entity's
    /// `@TableLogic`, so the main table's condition is not appended — and the
    /// note names the method, because a silently missing `deleted = 0` changes
    /// which rows the statement touches.
    #[test]
    fn disable_logic_del_skips_the_main_table_condition() {
        let mut chain = query(vec![condition("status")]);
        chain.logic_del.main_active = false;
        let injection = plan(&chain, &columns(None, Some("deleted")), None, mysql());
        assert_eq!(injection.where_cond, None, "{injection:?}");
        assert_eq!(injection.notes.len(), 1, "{injection:?}");
        assert!(
            injection.notes[0].contains("disableLogicDel"),
            "{injection:?}"
        );
        assert_eq!(
            append_where(
                Some("WHERE status = 'A'".to_string()),
                injection.where_cond.as_deref()
            ),
            Some("WHERE status = 'A'".to_string())
        );
    }

    /// MPJ's `logicDelToWhere()`: the joined tables' conditions move out of
    /// their `ON` clauses to the **end** of the WHERE, after the main table's
    /// one — the reference's `conditions + main + subWhere` order. The two
    /// statements differ, so the order is part of the contract.
    #[test]
    fn logic_del_to_where_moves_the_joined_condition_after_the_main_one() {
        let mut columns = columns(None, Some("deleted"));
        let mut address = EntityColumns::new("Address", "user_address");
        address.intercepts = EntityIntercepts {
            version: None,
            logic_delete: Some("deleted".to_string()),
            logic_delete_value: "0".to_string(),
        };
        columns = columns.with_related(address);
        let mut chain = WrapperChain {
            kind: WrapperKind::Query,
            joins: vec![Join {
                kind: JoinKind::Left,
                table: "user_address".to_string(),
                alias: "address".to_string(),
                on: Vec::new(),
                raw: None,
                sub_select: None,
            }],
            ..Default::default()
        };
        chain.logic_del.sub_to_where = true;
        let injection = plan(&chain, &columns, Some("t"), mysql());
        // The ON clause keeps nothing; both conditions live in the WHERE.
        assert_eq!(injection.join_conds, vec![None], "{injection:?}");
        assert_eq!(
            injection.where_cond.as_deref(),
            Some("t.deleted = 0 AND address.deleted = 0"),
            "{injection:?}"
        );
    }
}
