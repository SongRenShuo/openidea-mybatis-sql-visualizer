//! `generate-crud`: standard CRUD statements from a table description.
//!
//! Two inputs, told apart by what the argument names:
//!
//! - **A Java entity class** (`.java`): the table, columns and primary key come
//!   from the class itself — `@TableName`, `@TableField`/`@TableId`,
//!   `@TableLogic`, `@Version`, with the parent chain merged in. This is the
//!   reference's `GenerateCrudSqlFromEntity` action, and the form the project
//!   view context menu offers.
//! - **A table description** (JSON): `table`, `schema` (optional), `columns`,
//!   `pk` (optional list of primary-key names) and `dialect`. It may also be
//!   `@<path>` or a bare project file path holding that JSON. A column is either
//!   a name or `{ "name", "primary_key", "auto_increment" }`.
//!
//! A `.java` that is not a MyBatis-Plus entity is refused with a sentence
//! saying so — it used to fall through to the JSON parser and answer
//! `cmd.json.invalid` ("check the structure and the quotes"), which describes a
//! mistake the user never made.
//!
//! All generation is [`crate::core::r#gen::crud`]; this module only formats its
//! statements.

use std::collections::BTreeSet;
use std::fmt::Write as _;

use openidea_plugin::{Error, Invocation};
use serde::Deserialize;

use crate::analyze::entity::{self, EntityModel};
use crate::commands::class_lookup::{ClassHint, MAX_PARENT_LEVELS, resolve_class_path};
use crate::commands::common::{self, CliError, ColumnInput};
use crate::core::r#gen::{
    ColumnPick, ColumnSpec, CrudKind, CrudOptions, CrudStatement, TableSpec, crud, crud_with,
};
use crate::core::log::source_file;

/// Matches `[[contributes.commands]] id` in `plugin.toml`.
pub const ID: &str = "generate-crud";

/// What the command accepts as `arg`.
pub const USAGE: &str =
    r#"<entity.java> | {"table":"user","columns":["id","name"],"pk":["id"],"dialect":"mysql"}"#;

/// The refusal of a Java class that is not a MyBatis-Plus entity. The sentence
/// lives in the key's translation (hence [`common::fail_translated`]).
pub const KEY_NOT_ENTITY: &str = "cmd.crud.not_entity";
/// The refusal of an entity whose fields this reader could not turn into
/// columns.
pub const KEY_NO_FIELDS: &str = "cmd.crud.no_fields";
/// The note printed when an ancestor class could not be read: the columns it
/// declares may be missing, and saying nothing would present a partial set as
/// the whole table.
pub const KEY_UNREAD_PARENT: &str = "generate_crud.unread_parent";

#[derive(Debug, Clone, Deserialize)]
struct GenerateCrudInput {
    table: String,
    #[serde(default)]
    schema: Option<String>,
    columns: Vec<ColumnInput>,
    #[serde(default)]
    pk: Vec<String>,
    dialect: String,
}

/// Dispatch entry.
///
/// The argument falls back to the project-tree selection
/// ([`common::arg_or_selected`]): a right-clicked `.json` table description is
/// read through [`common::json_arg`]'s bare-path form, and a right-clicked
/// `.java` entity through [`generate_from_entity`].
pub fn run(ctx: &Invocation, arg: Option<&str>) -> Result<Option<String>, Error> {
    match generate(ctx, arg) {
        // The statements have no other surface — they exist only in Output — and
        // this command is started from the project tree or Find Action, so the
        // tab is raised instead of quietly written: `emit` alone left a
        // right-click looking like it had done nothing (the tab is an editor-area
        // page that does not come forward by itself). Same surface as the sibling
        // `describe-table` on the same submenu.
        Ok(text) => {
            common::emit_showing(&text)?;
            Ok(None)
        }
        // The two entity refusals are whole sentences in the key's translation;
        // the path and what was detected stay in Output.
        Err(err) if err.key == KEY_NOT_ENTITY || err.key == KEY_NO_FIELDS => {
            common::fail_translated(err)
        }
        Err(err) => common::fail(err),
    }
}

fn generate(ctx: &Invocation, arg: Option<&str>) -> Result<String, CliError> {
    let arg = common::arg_or_selected(ctx, arg, USAGE)?;
    if let Some(path) = entity_path(&arg) {
        return generate_from_entity(ctx, &path);
    }
    let input: GenerateCrudInput = common::json_arg(ctx, Some(&arg))?;
    let spec = common::build_table_spec(
        &input.table,
        input.schema.as_deref(),
        &input.columns,
        &input.pk,
    );
    let statements = crud(&spec, &input.dialect).map_err(|err| common::gen_error(&err))?;

    let mut text = String::new();
    let _ = writeln!(
        text,
        "-- generate-crud: {} ({})",
        input.table, input.dialect
    );
    for statement in &statements {
        append_statement(&mut text, statement);
    }
    Ok(text)
}

/// The `.java` path `arg` names, or `None` when it names a table description.
///
/// The extension decides, not "is it readable": inline JSON never ends in
/// `.java`, so this cannot steal an argument the JSON form owns, and a mistyped
/// entity path still reports `cmd.file.unreadable` instead of "check your
/// JSON quotes". The `@<path>` form is accepted here too, as it is everywhere
/// else in this submenu.
fn entity_path(arg: &str) -> Option<String> {
    let path = arg.strip_prefix('@').unwrap_or(arg).trim();
    if source_file::extension_of(path).as_deref() == Some("java") {
        Some(path.to_string())
    } else {
        None
    }
}

/// The CRUD statements of the entity class in `path`.
fn generate_from_entity(ctx: &Invocation, path: &str) -> Result<String, CliError> {
    let java = common::read_file(ctx, path)?;
    let class = class_name(path, &java);
    let (parents, unread) = parent_bodies(ctx, &class, path, &java);
    let mut bodies: Vec<&str> = Vec::with_capacity(parents.len() + 1);
    bodies.push(&java);
    bodies.extend(parents.iter().map(String::as_str));
    // The same parse the preview panel uses, so an entity renders here exactly
    // as the wrapper of that entity renders there.
    let model = entity::parse_entity_chain(&class, &bodies);
    if !is_mp_entity(&model) {
        return Err(CliError::new(
            KEY_NOT_ENTITY,
            format!("{path}: no @TableName/@TableId/@TableField/@TableLogic/@Version annotation"),
        ));
    }
    if model.columns.is_empty() {
        return Err(CliError::new(
            KEY_NO_FIELDS,
            format!(
                "{path}: {} declares no field this reader maps",
                model.class_name
            ),
        ));
    }

    let spec = spec_of(&model);
    let configured = common::configured_dialect();
    let dialect = if configured.trim().is_empty() {
        "MySQL".to_string()
    } else {
        configured
    };
    // `crud_with`, not `crud`: the annotations named the logic-delete and
    // optimistic-lock columns, and guessing them by convention (`deleted`,
    // `version`) would silently emit the wrong column for a `@TableLogic`
    // on `is_deleted`.
    let statements =
        crud_with(&spec, &dialect, &options_of(&model)).map_err(|err| common::gen_error(&err))?;

    let mut text = String::new();
    let _ = writeln!(
        text,
        "-- generate-crud: {} -> {} ({})",
        model.class_name, model.table, dialect
    );
    for name in &unread {
        let _ = writeln!(text, "-- unread parent: {name} [{KEY_UNREAD_PARENT}]");
    }
    for statement in &statements {
        append_statement(&mut text, statement);
    }
    Ok(text)
}

/// The class name to parse `path` as: the type the file declares, else its
/// stem.
///
/// The declared name matters for the table default: `User.java` holding
/// `class SysUser` must derive `sys_user`, not `user` — MyBatis-Plus names the
/// table after the class. The stem is only the fallback for a file whose
/// declaration this reader cannot find (a broken or empty file), where there is
/// nothing better to use.
fn class_name(path: &str, java: &str) -> String {
    entity::declared_type_name(java).unwrap_or_else(|| {
        let name = path.rsplit(['/', '\\']).next().unwrap_or(path);
        name.strip_suffix(".java").unwrap_or(name).to_string()
    })
}

/// The bodies of `class`'s ancestors, nearest first, plus the ancestors the
/// project index could not hand over.
///
/// This is the walk [`crate::commands::preview_sql`] does for the wrapper
/// projection, at the same depth cap and with the same loop guard: a name that
/// appears twice (`A extends B extends A`) ends the walk instead of looping, and
/// each level's own file is the hint for the level above it, so `BaseEntity`
/// resolves inside the package that declares the class extending it.
///
/// An ancestor that cannot be resolved or read is **not** silently dropped: its
/// name comes back in the second vector, and the caller prints it, because a
/// field may live there and a partial column list must not read as the whole
/// table.
fn parent_bodies(
    ctx: &Invocation,
    class: &str,
    path: &str,
    java: &str,
) -> (Vec<String>, Vec<String>) {
    let mut bodies: Vec<String> = Vec::new();
    let mut unread: Vec<String> = Vec::new();
    let mut visited: BTreeSet<String> = BTreeSet::new();
    visited.insert(entity::simple_name(class));
    let mut current = entity::superclass_of(java);
    let mut level_hint = Some(ClassHint {
        path: path.to_string(),
        text: java.to_string(),
    });
    while let Some(name) = current {
        let simple = entity::simple_name(&name);
        if !visited.insert(simple.clone()) {
            break;
        }
        // The class itself takes one of the slots, so the ancestors get one
        // fewer — the same total budget the preview reader uses.
        if bodies.len() + 1 == MAX_PARENT_LEVELS {
            unread.push(simple);
            break;
        }
        let Some(parent_path) = resolve_class_path(ctx, &name, level_hint.as_ref()) else {
            unread.push(simple);
            break;
        };
        let Ok(parent) = common::read_file(ctx, &parent_path) else {
            unread.push(simple);
            break;
        };
        current = entity::superclass_of(&parent);
        level_hint = Some(ClassHint {
            path: parent_path,
            text: parent.clone(),
        });
        bodies.push(parent);
    }
    (bodies, unread)
}

/// True when the class carries a MyBatis-Plus mapping annotation anywhere —
/// the reference's `isMpEntity` (`GenerateCrudSqlFromEntityAction.kt:109-120`).
///
/// A plain POJO must not silently produce CRUD: without `@TableName` the table
/// name would be a guess, and a wrong table in generated SQL is worse than a
/// refusal that says what is missing.
fn is_mp_entity(model: &EntityModel) -> bool {
    model.table_declared
        || model.primary_key.is_some()
        || model.version_column.is_some()
        || model.logic_delete_column.is_some()
        || model.columns.iter().any(|column| column.declared)
}

/// The table description the generator reads, from the entity's own columns.
fn spec_of(model: &EntityModel) -> TableSpec {
    let columns = model
        .columns
        .iter()
        .map(|column| {
            let mut spec = ColumnSpec::new(&column.column);
            if model.primary_key.as_deref() == Some(column.column.as_str()) {
                spec = spec.primary_key();
            }
            spec
        })
        .collect::<Vec<_>>();
    TableSpec::new(&model.table, columns)
}

/// [`CrudOptions`] carrying the entity's own logic-delete and version columns.
///
/// `Named` (not `Auto`) so the annotation is what decides: `Auto` would look for
/// a column literally called `deleted` / `version` and quietly omit the family
/// for a `@TableLogic private Integer isDeleted`.
fn options_of(model: &EntityModel) -> CrudOptions {
    let mut options = CrudOptions::default();
    if let Some(column) = &model.logic_delete_column {
        options.logic_delete = ColumnPick::Named(column.clone());
    }
    if let Some(column) = &model.version_column {
        options.version_column = ColumnPick::Named(column.clone());
    }
    options
}

fn append_statement(text: &mut String, statement: &CrudStatement) {
    let _ = writeln!(text, "\n-- {}", kind_label(statement.kind));
    text.push_str(&statement.sql);
    text.push('\n');
    if !statement.params.is_empty() {
        let _ = writeln!(text, "params: {}", statement.params.join(", "));
    }
}

fn kind_label(kind: CrudKind) -> &'static str {
    match kind {
        CrudKind::SelectAll => "select_all",
        CrudKind::SelectById => "select_by_id",
        CrudKind::Insert => "insert",
        CrudKind::UpdateById => "update_by_id",
        CrudKind::UpdateByIdVersioned => "update_by_id_versioned",
        CrudKind::DeleteById => "delete_by_id",
        CrudKind::SelectByIdLogicDelete => "select_by_id_logic_delete",
        CrudKind::LogicDeleteById => "logic_delete_by_id",
        CrudKind::BatchInsert => "batch_insert",
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use openidea_plugin::mock::MockHost;

    fn text(host: &MockHost) -> String {
        host.output()[common::CHANNEL].clone()
    }

    /// P22: a right-clicked `.json` table description arrives as the selection
    /// and is read through `json_arg`'s bare-path form.
    #[test]
    fn a_right_clicked_json_file_generates_the_crud() {
        let host = MockHost::install();
        host.add_file(
            "/project/user-table.json",
            r#"{"table":"user","columns":["id","name"],"pk":["id"],"dialect":"mysql"}"#,
        );
        host.select_paths(&["/project/user-table.json"]);
        run(&host.invocation(), None).unwrap();
        let text = text(&host);
        assert!(text.contains("-- generate-crud: user (mysql)"), "{text}");
        assert!(
            text.contains("INSERT INTO `user` (`id`, `name`) VALUES (?, ?)"),
            "{text}"
        );
        assert!(text.contains("DELETE FROM `user` WHERE `id` = ?"), "{text}");
    }

    /// The result has to be *visible*, not merely written.
    ///
    /// Output is an editor-area page that the host does not raise on its own, so
    /// `emit` alone left the user looking at an unchanged screen after a
    /// right-click (measured on a real IDE). The visible signal is the reveal:
    /// `emit_showing`, once, on this command's channel.
    #[test]
    fn a_successful_run_reveals_the_output_tab() {
        let host = MockHost::install();
        common::reveal_trace::take();
        run(
            &host.invocation(),
            Some(r#"{"table":"user","columns":["id","name"],"pk":["id"],"dialect":"mysql"}"#),
        )
        .unwrap();
        assert!(
            text(&host).contains("-- generate-crud: user (mysql)"),
            "the statements still go to Output"
        );
        assert_eq!(
            common::reveal_trace::take(),
            [common::CHANNEL.to_owned()],
            "a successful run must bring the Output tab forward"
        );
    }

    #[test]
    fn a_missing_argument_and_no_selection_is_an_error() {
        let host = MockHost::install();
        common::reveal_trace::take();
        let err = run(&host.invocation(), None).unwrap_err();
        assert!(
            matches!(err, Error::Failed(ref text) if text.contains(common::KEY_NO_ARG_SELECTION)),
            "{err:?}"
        );
        // The refusal is already a notification box; raising a tab behind it
        // would be a second, empty surface.
        assert!(
            common::reveal_trace::take().is_empty(),
            "a refusal must not reveal the Output tab"
        );
    }

    #[test]
    fn generates_the_five_statements_for_mysql() {
        let host = MockHost::install();
        run(
            &host.invocation(),
            Some(
                r#"{"table":"user","columns":[
                    {"name":"id","primary_key":true,"auto_increment":true},
                    "name","status"
                ],"dialect":"mysql"}"#,
            ),
        )
        .unwrap();
        let text = text(&host);
        assert!(text.contains("-- select_by_id"));
        assert!(text.contains("SELECT `id`, `name`, `status` FROM `user` WHERE `id` = ?"));
        assert!(text.contains("INSERT INTO `user` (`name`, `status`) VALUES (?, ?)"));
        assert!(text.contains("UPDATE `user` SET `name` = ?, `status` = ? WHERE `id` = ?"));
        assert!(text.contains("DELETE FROM `user` WHERE `id` = ?"));
        assert!(text.contains("params: name, status, id"));
    }

    #[test]
    fn pk_names_mark_columns_by_name() {
        let host = MockHost::install();
        run(
            &host.invocation(),
            Some(r#"{"table":"user","columns":["id","name"],"pk":["ID"],"dialect":"postgresql"}"#),
        )
        .unwrap();
        let text = text(&host);
        assert!(text.contains("DELETE FROM \"user\" WHERE \"id\" = ?"));
    }

    #[test]
    fn an_unknown_dialect_is_refused_with_a_key() {
        let host = MockHost::install();
        let err = run(
            &host.invocation(),
            Some(r#"{"table":"user","columns":["id"],"pk":["id"],"dialect":"nope"}"#),
        )
        .unwrap_err();
        assert!(
            matches!(err, Error::Failed(ref text) if text.contains("gen.error.unknown_dialect"))
        );
        assert!(text(&host).contains("gen.error.unknown_dialect"));
        assert!(!text(&host).contains("SELECT"), "no SQL is produced");
    }

    #[test]
    fn a_table_without_a_primary_key_is_refused() {
        let host = MockHost::install();
        let err = run(
            &host.invocation(),
            Some(r#"{"table":"log","columns":["message"],"dialect":"mysql"}"#),
        )
        .unwrap_err();
        assert!(
            matches!(err, Error::Failed(ref text) if text.contains("gen.error.no_primary_key"))
        );
    }

    #[test]
    fn malformed_json_is_an_error_with_a_key() {
        let host = MockHost::install();
        let err = run(&host.invocation(), Some("{not json")).unwrap_err();
        assert!(matches!(err, Error::Failed(ref text) if text.contains(common::KEY_JSON_INVALID)));
        assert!(text(&host).contains(common::KEY_JSON_INVALID));
    }

    // -----------------------------------------------------------------------
    // The entity entry (the reference's `GenerateCrudSqlFromEntity`)
    // -----------------------------------------------------------------------

    /// A real MyBatis-Plus entity whose logic-delete and version columns are
    /// **not** the convention names: `@TableField("is_deleted")` + `@TableLogic`
    /// and `@TableField("rev")` + `@Version`.
    ///
    /// This is the fixture that makes the `crud_with` wiring observable. With
    /// `crud` (the convention-guessing call this command used before) neither
    /// family appears at all, because no column is literally called `deleted`
    /// or `version` — so the two assertions below are exactly the ones that go
    /// red if the annotation columns stop being passed through.
    const SYS_USER: &str = "\
package com.example.entity;

import com.baomidou.mybatisplus.annotation.TableField;
import com.baomidou.mybatisplus.annotation.TableId;
import com.baomidou.mybatisplus.annotation.TableLogic;
import com.baomidou.mybatisplus.annotation.TableName;
import com.baomidou.mybatisplus.annotation.Version;

@TableName(\"sys_user\")
public class SysUser {
    @TableId(\"id\")
    private Long id;

    @TableField(\"user_name\")
    private String userName;

    @TableField(\"is_deleted\")
    @TableLogic
    private Integer deleted;

    @TableField(\"rev\")
    @Version
    private Integer rev;
}
";

    /// A POJO: no MyBatis-Plus annotation anywhere, so nothing says which table
    /// it maps to.
    const PLAIN_POJO: &str = "\
package com.example;

public class Plain {
    private Long id;
    private String name;
}
";

    #[test]
    fn an_entity_class_generates_the_crud_from_its_annotations() {
        let host = MockHost::install();
        host.add_file("/project/SysUser.java", SYS_USER);
        run(&host.invocation(), Some("/project/SysUser.java")).unwrap();
        let text = text(&host);

        assert!(
            text.contains("-- generate-crud: SysUser -> sys_user (MySQL)"),
            "{text}"
        );
        assert!(
            text.contains("SELECT `id`, `user_name`, `is_deleted`, `rev` FROM `sys_user`"),
            "{text}"
        );
        assert!(text.contains("-- insert"), "{text}");
        assert!(
            text.contains("INSERT INTO `sys_user` (`id`, `user_name`, `is_deleted`, `rev`)"),
            "{text}"
        );
        assert!(
            text.contains("DELETE FROM `sys_user` WHERE `id` = ?"),
            "{text}"
        );
        // The two families the annotations name — the whole point of `crud_with`.
        assert!(text.contains("-- logic_delete_by_id"), "{text}");
        assert!(
            text.contains(
                "UPDATE `sys_user` SET `is_deleted` = 1 WHERE `id` = ? AND `is_deleted` = 0"
            ),
            "{text}"
        );
        assert!(text.contains("-- update_by_id_versioned"), "{text}");
        assert!(
            text.contains("SET `user_name` = ?, `rev` = `rev` + 1 WHERE `id` = ? AND `rev` = ?"),
            "{text}"
        );
        // The JSON parser must not have been reached.
        assert!(!text.contains(common::KEY_JSON_INVALID), "{text}");
    }

    /// The project-tree route: the file arrives as the *selection*, not as the
    /// argument (`common::arg_or_selected`).
    #[test]
    fn a_right_clicked_entity_java_file_is_the_entity() {
        let host = MockHost::install();
        host.add_file("/project/SysUser.java", SYS_USER);
        host.select_paths(&["/project/SysUser.java"]);
        run(&host.invocation(), None).unwrap();
        let text = text(&host);
        assert!(
            text.contains("-- generate-crud: SysUser -> sys_user"),
            "{text}"
        );
        assert!(text.contains("-- logic_delete_by_id"), "{text}");
    }

    #[test]
    fn the_at_form_of_an_entity_path_works_too() {
        let host = MockHost::install();
        host.add_file("/project/SysUser.java", SYS_USER);
        run(&host.invocation(), Some("@/project/SysUser.java")).unwrap();
        assert!(text(&host).contains("-- generate-crud: SysUser -> sys_user"));
    }

    /// A class with no MyBatis-Plus annotation is refused **as that**, not as
    /// malformed JSON. The old answer was `cmd.json.invalid` ("check the
    /// structure and the quotes") — a sentence about a mistake nobody made.
    #[test]
    fn a_plain_java_class_is_refused_as_not_an_entity() {
        let host = MockHost::install();
        host.set_locale("zh-CN");
        host.add_file("/project/Plain.java", PLAIN_POJO);
        let err = run(&host.invocation(), Some("/project/Plain.java")).unwrap_err();
        assert!(
            matches!(err, Error::Failed(ref text) if text.contains(KEY_NOT_ENTITY)),
            "{err:?}"
        );
        let out = text(&host);
        assert!(out.contains(KEY_NOT_ENTITY), "{out}");
        assert!(
            out.contains("Plain.java: no @TableName"),
            "Output names the file and what was missing: {out}"
        );
        assert!(!out.contains(common::KEY_JSON_INVALID), "{out}");
        // The box carries the translated sentence, not a key.
        let notices = host.notifications();
        let boxed = notices.last().expect("a notification");
        assert_eq!(boxed.title, "命令执行失败", "{boxed:?}");
        assert!(
            boxed.body.contains("这不是 MyBatis-Plus 实体类"),
            "{boxed:?}"
        );
    }

    /// An entity with no mappable field says so instead of failing inside the
    /// generator with "no primary key".
    #[test]
    fn an_entity_without_mappable_fields_is_refused_as_that() {
        let host = MockHost::install();
        host.add_file(
            "/project/Empty.java",
            "\
package com.example;

import com.baomidou.mybatisplus.annotation.TableName;
import java.util.List;

@TableName(\"t\")
public class Empty {
    private static final long serialVersionUID = 1L;
    private List<String> tags;
}
",
        );
        let err = run(&host.invocation(), Some("/project/Empty.java")).unwrap_err();
        assert!(
            matches!(err, Error::Failed(ref text) if text.contains(KEY_NO_FIELDS)),
            "{err:?}"
        );
        assert!(text(&host).contains(KEY_NO_FIELDS));
    }

    /// The table default follows the **declared class**, not the file name.
    ///
    /// MyBatis-Plus names the table after the entity class, so a file called
    /// `User.java` holding `class SysUser` (no `@TableName`) must derive
    /// `sys_user`. Reading the file name instead would generate SQL against a
    /// table that does not exist — and it would look entirely plausible.
    #[test]
    fn the_table_default_follows_the_declared_class_not_the_file_name() {
        let host = MockHost::install();
        host.add_file(
            "/project/User.java",
            "\
package com.example;

import com.baomidou.mybatisplus.annotation.TableId;

public class SysUser {
    @TableId(\"id\")
    private Long id;

    private String name;
}
",
        );
        run(&host.invocation(), Some("/project/User.java")).unwrap();
        let text = text(&host);
        assert!(
            text.contains("-- generate-crud: SysUser -> sys_user"),
            "{text}"
        );
        assert!(
            !text.contains("`user`"),
            "the file name must not name the table: {text}"
        );
    }

    /// An entity with a table but no `@TableId` still fails, and the failure is
    /// the generator's own key — the entity entry must not invent a key column.
    #[test]
    fn an_entity_without_a_primary_key_reports_the_generator_key() {
        let host = MockHost::install();
        host.add_file(
            "/project/NoKey.java",
            "\
package com.example;

import com.baomidou.mybatisplus.annotation.TableName;

@TableName(\"log\")
public class NoKey {
    private String message;
}
",
        );
        let err = run(&host.invocation(), Some("/project/NoKey.java")).unwrap_err();
        assert!(
            matches!(err, Error::Failed(ref text) if text.contains("gen.error.no_primary_key")),
            "{err:?}"
        );
    }
}
