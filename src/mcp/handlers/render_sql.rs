//! `sqlv_render_sql`: render one statement to SQL.
//!
//! Four sources, selected by `kind`:
//!
//! | `kind` | input | renderer |
//! | --- | --- | --- |
//! | `mapper` (default) | `statement_id` + `xml` or `documents` | `core::xml` |
//! | `annotation` | `text` (Java source) + optional `method` | `core::annotation` |
//! | `ibatis` | `statement_id` + `xml` (a `<sqlMap>` document) | `core::ibatis` |
//! | `wrapper` | `text` (a wrapper chain) + `entity` mapping | `analyze::wrapper` |
//!
//! The output is the core [`RenderOutput`] unchanged, whatever the source, so
//! an agent reads the same `sql` / `params` / `confidence` / `notes` /
//! `message_keys` shape everywhere. `unresolved` results are re-checked to carry
//! no SQL.
//!
//! # Why the wrapper kind needs `entity`
//!
//! Rendering a wrapper chain requires knowing which Java field is which column.
//! The preview command reads that from the entity class in the project; this
//! tool has no entity index of its own (the only project read it performs is
//! the explicit `file_path` below), so the caller supplies the mapping. Without
//! it the result is `unresolved` (`wrapper.entity.not_found`), never a guessed
//! table or column.
//!
//! # `file_path` + `line` instead of pasting the text (D-13)
//!
//! A caller that names a project file and a line gets the statement *at* that
//! position — the reference's `McpFilePathResolver` shape — so an agent does not
//! have to round-trip the file through its own context:
//!
//! | file | what is located |
//! | --- | --- |
//! | `*.xml` with a `<mapper>` root | the `<select>`/`<insert>`/`<update>`/`<delete>`/`<sql>` element containing that line |
//! | `*.xml` with a `<sqlMap>` root | the same, rendered as iBatis |
//! | anything else (Java/Kotlin) | the annotated statement whose span contains that line, else the wrapper chain there |
//!
//! Path safety lives in [`crate::mcp::project_read`]: `..` is refused and an
//! absolute path must be inside the project root. A line that falls outside
//! every statement is an argument error that lists the ids the file does have —
//! never "the closest one".
//!
//! ## Why `kind` and `file_path` are mutually exclusive
//!
//! `kind` names *how* to read a text the caller supplies; `file_path` names
//! *where* to read it. Giving both is contradictory (a wrapper chain is not a
//! mapper statement), so it is refused in the handler rather than in the
//! schema: at plugin API 1.19 a schema violation reaches the agent as the single
//! sentence "MCP arguments do not match inputSchema" (plan §二, M-6), while a
//! handler refusal names the two fields and why.

use std::collections::BTreeMap;

use openidea_plugin::Invocation;
use serde::Deserialize;
use serde_json::{Value, json};

use crate::analyze::EntityColumns;
use crate::analyze::sources;
use crate::core::dialect::{self, Dialect};
use crate::core::xml::{Confidence, MapperSet, RenderOutput, render_statement};
use crate::mcp::contract::{invalid, parse_args, success, success_with};
use crate::mcp::project_read;

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct Document {
    path: String,
    text: String,
}

/// The field→column projection `kind = "wrapper"` renders against.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct EntityArg {
    /// The entity class name, for the render's diagnostics; not used to resolve
    /// anything.
    #[serde(default)]
    class: Option<String>,
    table: String,
    /// Java field name → column name (`userName` → `user_name`).
    columns: BTreeMap<String, String>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct Args {
    /// `mapper` | `annotation` | `ibatis` | `wrapper`; absent means `mapper`.
    #[serde(default)]
    kind: Option<String>,
    #[serde(default)]
    statement_id: Option<String>,
    #[serde(default)]
    xml: Option<String>,
    #[serde(default)]
    documents: Option<Vec<Document>>,
    #[serde(default)]
    params: Option<Value>,
    /// Java source (`annotation`) or the wrapper chain (`wrapper`).
    #[serde(default)]
    text: Option<String>,
    /// The annotated method to render; required when the source has several.
    #[serde(default)]
    method: Option<String>,
    #[serde(default)]
    entity: Option<EntityArg>,
    /// Dialect for wrapper rendering; `mysql` when absent.
    #[serde(default)]
    dialect: Option<String>,
    /// A project file to read the statement from (D-13); exclusive with `kind`.
    #[serde(default)]
    file_path: Option<String>,
    /// The 1-based line inside `file_path` that names the statement.
    #[serde(default)]
    line: Option<u32>,
}

/// [`run_in`] without a window: the entry point the unit tests drive, since a
/// call that needs the project (`file_path`) cannot answer without one.
#[cfg(test)]
pub fn run(arguments: &str) -> String {
    run_in(arguments, None)
}

/// [`run`] with the invoking window, which `file_path` needs.
pub fn run_in(arguments: &str, ctx: Option<&Invocation>) -> String {
    let args = match parse_args::<Args>(arguments) {
        Ok(args) => args,
        Err(failure) => return failure,
    };
    // Borrowed then cloned: `args` stays whole for the per-kind helpers.
    let params = match args.params.as_ref() {
        None | Some(Value::Null) => json!({}),
        Some(value) => value.clone(),
    };
    if let Some(file_path) = args
        .file_path
        .as_deref()
        .map(str::trim)
        .filter(|path| !path.is_empty())
    {
        if args.kind.is_some() {
            return invalid(
                "give either kind (the source text) or file_path (where to read it), not both",
            );
        }
        return from_file(&args, file_path, &params, ctx);
    }
    if args.line.is_some() {
        return invalid("line only applies with file_path");
    }
    let kind = args
        .kind
        .as_deref()
        .map(str::trim)
        .filter(|kind| !kind.is_empty())
        .unwrap_or("mapper")
        .to_ascii_lowercase();
    match kind.as_str() {
        "mapper" => mapper(&args, &params),
        "annotation" => annotation(&args, &params),
        "ibatis" => ibatis(&args, &params),
        "wrapper" => match args.text.as_deref() {
            Some(text) => wrapper(&args, text, &[]),
            None => invalid("kind=wrapper needs text (the wrapper chain)"),
        },
        other => invalid(format!(
            "unknown kind `{other}`; use mapper, annotation, ibatis or wrapper"
        )),
    }
}

// ---------------------------------------------------------------------------
// file_path + line (D-13)
// ---------------------------------------------------------------------------

/// Read the file and render the statement `line` points at.
fn from_file(args: &Args, file_path: &str, params: &Value, ctx: Option<&Invocation>) -> String {
    let Some(line) = args.line else {
        return invalid("file_path needs line (the 1-based line of the statement)");
    };
    if line == 0 {
        return invalid("line is 1-based");
    }
    let (path, text) = match project_read::read_file(ctx, file_path) {
        Ok(read) => read,
        Err(failure) => return failure,
    };
    if path.to_ascii_lowercase().ends_with(".xml") {
        return from_xml_file(&path, &text, line, params);
    }
    from_source_file(args, &path, &text, line, params)
}

/// Render the mapper / iBatis statement that spans `line`.
fn from_xml_file(path: &str, xml: &str, line: u32, params: &Value) -> String {
    let Some(found) = xml_statement_at_line(xml, line) else {
        let offered = xml_statement_ids(xml);
        return invalid(format!(
            "line {line} of {path} is not inside a statement; the document has: {}",
            if offered.is_empty() {
                "<none>".to_string()
            } else {
                offered.join(", ")
            }
        ));
    };
    let extra = [
        ("file_path", json!(path)),
        ("line", json!(line)),
        ("statement_id", json!(found.id)),
    ];
    if found.ibatis {
        let ids = match sources::ibatis_statement_ids(xml) {
            Ok(ids) => ids,
            Err(output) => return success(confidence_str(output.confidence), render_value(output)),
        };
        let Some(id) = sources::ibatis_resolve_id(&ids, &found.id) else {
            let output = RenderOutput::unresolved(
                crate::core::ibatis::KEY_STATEMENT_NOT_FOUND,
                format!(
                    "no statement `{}`; the document has: {}",
                    found.id,
                    ids.join(", ")
                ),
            );
            return success_with(
                confidence_str(output.confidence),
                render_value(output),
                &extra,
            );
        };
        let output = crate::core::ibatis::render(xml, &id, params);
        return success_with(
            confidence_str(output.confidence),
            render_value(output),
            &extra,
        );
    }
    let qualified = match &found.namespace {
        Some(namespace) => format!("{namespace}.{}", found.id),
        None => found.id.clone(),
    };
    let (set, issues) = MapperSet::load(&[(path, xml)]);
    let output = set.render(&qualified, params);
    let mut extra = extra.to_vec();
    extra.push(("issues", json!(issues)));
    success_with(
        confidence_str(output.confidence),
        render_value(output),
        &extra,
    )
}

/// Render the annotated statement (or the wrapper chain) that covers `line`.
fn from_source_file(args: &Args, path: &str, text: &str, line: u32, params: &Value) -> String {
    let Some(caret) = line_offset(text, line) else {
        return invalid(format!("line {line} is past the end of {path}"));
    };
    if let Some(statement) = sources::annotation_at(text, caret) {
        let output = sources::render_annotation(&statement, params);
        return success_with(
            confidence_str(output.confidence),
            render_value(output),
            &[
                ("file_path", json!(path)),
                ("line", json!(line)),
                ("method", json!(statement.method_name)),
            ],
        );
    }
    match sources::wrapper_chain_near(text, Some(caret)) {
        // The chain came from the file, not from `text`, so it goes through the
        // same renderer as `kind=wrapper` with the location added to the
        // envelope — one render, no re-parse of the arguments.
        Some(chain) => wrapper(
            args,
            &chain,
            &[("file_path", json!(path)), ("line", json!(line))],
        ),
        None => invalid(format!(
            "line {line} of {path} is not inside an annotated statement or a wrapper chain; the file has {} annotated statement(s): {}",
            sources::annotation_statements(text).len(),
            {
                let names = sources::annotation_methods(&sources::annotation_statements(text));
                if names.is_empty() {
                    "<none>".to_string()
                } else {
                    names.join(", ")
                }
            }
        )),
    }
}

/// One statement element's line span.
#[derive(Debug, Clone, PartialEq, Eq)]
struct StatementAtLine {
    id: String,
    namespace: Option<String>,
    /// The document's root is `<sqlMap>` (iBatis 2), not `<mapper>`.
    ibatis: bool,
}

/// The statement element a 1-based line falls inside.
///
/// Line-based because `core::xml`'s model carries no positions: the parser
/// discards spans, and adding them there would touch the rendering core for a
/// locating convenience. Statement elements never nest, so tracking one open
/// element at a time is enough.
fn xml_statement_at_line(xml: &str, line: u32) -> Option<StatementAtLine> {
    let mut namespace: Option<String> = None;
    let mut ibatis = false;
    // `(name, id, start line)` of the element still open.
    let mut open: Option<(String, String, u32)> = None;
    for (index, text) in xml.lines().enumerate() {
        let number = index as u32 + 1;
        if namespace.is_none()
            && let Some(ns) = attr_value(text, "namespace")
        {
            namespace = Some(ns);
        }
        if text.contains("<sqlMap") {
            ibatis = true;
        }
        if let Some((name, id, start)) = &open {
            if text.contains(&format!("</{name}")) {
                if (*start..=number).contains(&line) {
                    return Some(StatementAtLine {
                        id: id.clone(),
                        namespace,
                        ibatis,
                    });
                }
                open = None;
            }
            continue;
        }
        let Some((name, id, closed_same_line)) = statement_open_tag(text) else {
            continue;
        };
        if closed_same_line {
            if number == line {
                return Some(StatementAtLine {
                    id,
                    namespace,
                    ibatis,
                });
            }
            continue;
        }
        // A body may be on the same line as its closing tag.
        if text.contains(&format!("</{name}")) {
            if number == line {
                return Some(StatementAtLine {
                    id,
                    namespace,
                    ibatis,
                });
            }
            continue;
        }
        open = Some((name, id, number));
    }
    // An element left open to the end of the file still covers later lines.
    open.and_then(|(_, id, start)| {
        (line >= start).then_some(StatementAtLine {
            id,
            namespace,
            ibatis,
        })
    })
}

/// The statement element ids an XML document offers (`select`, `insert`, …), in
/// file order — used only to make the "not inside a statement" error readable.
fn xml_statement_ids(xml: &str) -> Vec<String> {
    xml.lines()
        .filter_map(|text| statement_open_tag(text).map(|(_, id, _)| id))
        .collect()
}

/// `(element name, id attribute, closes on this line)` for a statement start
/// tag on `line`.
fn statement_open_tag(line: &str) -> Option<(String, String, bool)> {
    for name in ["select", "insert", "update", "delete", "sql"] {
        let needle = format!("<{name}");
        let Some(at) = line.find(&needle) else {
            continue;
        };
        let after = line.as_bytes().get(at + needle.len()).copied();
        let boundary = matches!(
            after,
            None | Some(b' ') | Some(b'\t') | Some(b'>') | Some(b'/') | Some(b'\r')
        );
        if !boundary {
            continue;
        }
        let Some(id) = attr_value(line, "id") else {
            continue;
        };
        let tag_end = line[at..].find('>').map(|offset| at + offset);
        let self_closed = tag_end.is_some_and(|end| line[at..end].trim_end().ends_with('/'));
        let has_body = line[at..].contains(&format!("</{name}"));
        return Some((name.to_string(), id, self_closed || has_body));
    }
    None
}

/// An attribute value on `line` (`name="value"` or `name='value'`).
///
/// A tiny scanner rather than a parser: the line comes from a document already
/// known to be XML, and the only caller wants one attribute.
fn attr_value(line: &str, name: &str) -> Option<String> {
    let mut from = 0usize;
    while let Some(at) = line[from..].find(name) {
        let start = from + at;
        let previous = line[..start].chars().next_back();
        let boundary = matches!(
            previous,
            None | Some(' ') | Some('\t') | Some('<') | Some('\n')
        );
        if boundary {
            let rest = line[start + name.len()..].trim_start();
            if let Some(rest) = rest.strip_prefix('=') {
                let rest = rest.trim_start();
                if let Some(quote) = rest.chars().next().filter(|c| *c == '"' || *c == '\'') {
                    if let Some(end) = rest[1..].find(quote) {
                        return Some(rest[1..1 + end].to_string());
                    }
                }
            }
        }
        from = start + name.len();
    }
    None
}

/// The byte offset a 1-based line starts at, or `None` past the end.
fn line_offset(text: &str, line: u32) -> Option<usize> {
    if line == 0 {
        return None;
    }
    let mut current = 1u32;
    let mut offset = 0usize;
    for part in text.split_inclusive('\n') {
        if current == line {
            return Some(offset);
        }
        offset += part.len();
        current += 1;
    }
    // The last line has no trailing newline.
    (current == line && offset == text.len()).then_some(offset)
}

// ---------------------------------------------------------------------------
// Sources
// ---------------------------------------------------------------------------

fn mapper(args: &Args, params: &Value) -> String {
    let Some(statement_id) = args
        .statement_id
        .as_deref()
        .map(str::trim)
        .filter(|id| !id.is_empty())
    else {
        return invalid("kind=mapper needs statement_id");
    };
    match (&args.xml, &args.documents) {
        (Some(_), Some(_)) => invalid("provide exactly one of xml or documents"),
        (None, None) => invalid("provide one of xml or documents"),
        (Some(xml), None) => {
            let output = render_statement(xml, statement_id, params);
            success(confidence_str(output.confidence), render_value(output))
        }
        (None, Some(documents)) => {
            if documents.iter().any(|doc| doc.path.trim().is_empty()) {
                return invalid("every document needs a non-empty path");
            }
            let docs: Vec<(&str, &str)> = documents
                .iter()
                .map(|doc| (doc.path.as_str(), doc.text.as_str()))
                .collect();
            let (set, issues) = MapperSet::load(&docs);
            let output = set.render(statement_id, params);
            success_with(
                confidence_str(output.confidence),
                render_value(output),
                &[("issues", json!(issues))],
            )
        }
    }
}

fn annotation(args: &Args, params: &Value) -> String {
    let Some(java) = args.text.as_deref() else {
        return invalid("kind=annotation needs text (Java source)");
    };
    let statements = sources::annotation_statements(java);
    match sources::annotation_pick(java, &statements, args.method.as_deref(), None, "<text>") {
        Ok(statement) => {
            let output = sources::render_annotation(statement, params);
            success_with(
                confidence_str(output.confidence),
                render_value(output),
                &[
                    ("method", json!(statement.method_name)),
                    ("line", json!(statement.line)),
                ],
            )
        }
        Err(output) => success(confidence_str(output.confidence), render_value(output)),
    }
}

fn ibatis(args: &Args, params: &Value) -> String {
    let Some(xml) = args.xml.as_deref() else {
        return invalid("kind=ibatis needs xml (one <sqlMap> document)");
    };
    if args.documents.is_some() {
        return invalid("kind=ibatis takes one xml document, not documents");
    }
    let Some(requested) = args
        .statement_id
        .as_deref()
        .map(str::trim)
        .filter(|id| !id.is_empty())
    else {
        return invalid("kind=ibatis needs statement_id");
    };
    let ids = match sources::ibatis_statement_ids(xml) {
        Ok(ids) => ids,
        Err(output) => return success(confidence_str(output.confidence), render_value(output)),
    };
    let Some(id) = sources::ibatis_resolve_id(&ids, requested) else {
        let output = RenderOutput::unresolved(
            crate::core::ibatis::KEY_STATEMENT_NOT_FOUND,
            format!(
                "no statement `{requested}`; the document has: {}",
                ids.join(", ")
            ),
        );
        return success(confidence_str(output.confidence), render_value(output));
    };
    let output = crate::core::ibatis::render(xml, &id, params);
    success(confidence_str(output.confidence), render_value(output))
}

/// Renders one wrapper chain with the caller's `entity` mapping.
///
/// `chain` is the chain text: `args.text` for `kind=wrapper`, and the chain the
/// `file_path` locator found when the source came from a file. `extra` becomes
/// part of the outer envelope (`file_path` / `line`), so a reader of the
/// `file_path` form sees where the chain came from without a second parse.
fn wrapper(args: &Args, chain: &str, extra: &[(&str, Value)]) -> String {
    let Some(entity) = args.entity.as_ref() else {
        let output = sources::entity_unknown(
            "<text>",
            sources::wrapper_entity_class(chain).as_deref(),
            "has no field/column mapping in this call; pass `entity`",
        );
        return success_with(
            confidence_str(output.confidence),
            render_value(output),
            extra,
        );
    };
    if entity.table.trim().is_empty() {
        return invalid("entity.table must not be empty");
    }
    if entity.columns.is_empty() {
        return invalid("entity.columns must map at least one field");
    }
    if entity
        .columns
        .iter()
        .any(|(field, column)| field.trim().is_empty() || column.trim().is_empty())
    {
        return invalid("entity.columns needs non-empty field and column names");
    }
    let dialect_name = args.dialect.as_deref().unwrap_or("mysql");
    let Some(dialect) = resolve_dialect(dialect_name) else {
        return invalid(format!("unsupported dialect: {dialect_name}"));
    };
    let class = entity.class.as_deref().unwrap_or_default();
    let mut columns = EntityColumns::new(class, entity.table.trim());
    for (field, column) in &entity.columns {
        columns = columns.with_column(field, column, "");
    }
    // Every mapping was declared by the caller, so nothing is derived and an
    // exact chain stays exact.
    let output = sources::wrapper_render(chain, &columns, false, dialect);
    success_with(
        confidence_str(output.confidence),
        render_value(output),
        extra,
    )
}

fn resolve_dialect(name: &str) -> Option<&'static Dialect> {
    dialect::by_name(name).or_else(|| {
        dialect::all()
            .iter()
            .find(|known| known.name.eq_ignore_ascii_case(name))
    })
}

fn confidence_str(confidence: Confidence) -> &'static str {
    match confidence {
        Confidence::Exact => "exact",
        Confidence::Partial => "partial",
        Confidence::Unresolved => "unresolved",
    }
}

/// The core already keeps `unresolved` SQL empty; re-check so a future core
/// change cannot leak SQL through the MCP surface.
fn render_value(mut output: RenderOutput) -> Value {
    if output.confidence == Confidence::Unresolved {
        output.sql.clear();
        output.params.clear();
    }
    serde_json::to_value(&output).unwrap_or(Value::Null)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn call(args: Value) -> Value {
        serde_json::from_str(&run(&args.to_string())).expect("valid JSON")
    }

    const JAVA: &str = r#"public interface UserMapper {
    @Select("SELECT id, name FROM users WHERE id = #{id}")
    User findById(@Param("id") Long id);

    @Update("UPDATE users SET name = #{name} WHERE id = #{id}")
    int rename(@Param("name") String name, @Param("id") Long id);
}"#;

    const SQLMAP: &str = r#"<sqlMap namespace="User">
    <select id="selectById">SELECT * FROM users WHERE id = #id#</select>
</sqlMap>"#;

    #[test]
    fn mapper_stays_the_default_and_keeps_the_old_behaviour() {
        let response = call(json!({
            "statement_id": "find",
            "xml": "<mapper namespace=\"a\"><select id=\"find\">SELECT ?</select></mapper>"
        }));
        assert_eq!(response["ok"], true);
        assert_eq!(response["confidence"], "exact");
        assert_eq!(response["data"]["sql"], "SELECT ?");
    }

    #[test]
    fn annotation_kind_renders_the_named_method() {
        let response = call(json!({
            "kind": "annotation",
            "text": JAVA,
            "method": "rename",
            "params": {"name": "Ada", "id": 9}
        }));
        assert_eq!(response["ok"], true, "{response}");
        assert_eq!(response["confidence"], "exact");
        assert_eq!(
            response["data"]["sql"],
            "UPDATE users SET name = ? WHERE id = ?"
        );
        assert_eq!(response["data"]["params"], json!(["Ada", 9]));
        assert_eq!(response["method"], "rename");
    }

    #[test]
    fn annotation_kind_without_a_method_is_unresolved_when_several_exist() {
        let response = call(json!({ "kind": "annotation", "text": JAVA }));
        assert_eq!(response["ok"], true);
        assert_eq!(response["confidence"], "unresolved");
        assert_eq!(response["data"]["sql"], "");
        assert_eq!(
            response["data"]["message_keys"],
            json!(["annotation.method.required"])
        );
    }

    #[test]
    fn annotation_kind_keeps_a_script_body() {
        let java = r#"interface M {
            @Select("<script>SELECT * FROM users <where><if test='name != null'>name = #{name}</if></where></script>")
            java.util.List<User> search(@Param("name") String name);
        }"#;
        let response = call(json!({
            "kind": "annotation",
            "text": java,
            "params": {"name": "Ada"}
        }));
        assert_eq!(response["confidence"], "exact");
        assert_eq!(
            response["data"]["sql"],
            "SELECT * FROM users  WHERE name = ?"
        );
    }

    #[test]
    fn ibatis_kind_renders_a_sqlmap_statement() {
        let response = call(json!({
            "kind": "ibatis",
            "statement_id": "selectById",
            "xml": SQLMAP,
            "params": {"id": 3}
        }));
        assert_eq!(response["ok"], true, "{response}");
        assert_eq!(response["confidence"], "exact");
        assert_eq!(response["data"]["sql"], "SELECT * FROM users WHERE id = ?");
        assert_eq!(response["data"]["params"], json!([3]));
    }

    #[test]
    fn ibatis_kind_reports_an_unknown_statement_as_unresolved() {
        let response = call(json!({
            "kind": "ibatis",
            "statement_id": "nope",
            "xml": SQLMAP
        }));
        assert_eq!(response["confidence"], "unresolved");
        assert_eq!(response["data"]["sql"], "");
        assert_eq!(
            response["data"]["message_keys"],
            json!(["ibatis.statement.not_found"])
        );
    }

    #[test]
    fn wrapper_kind_renders_with_the_supplied_columns() {
        let response = call(json!({
            "kind": "wrapper",
            "text": "new LambdaQueryWrapper<User>().eq(User::getStatus, \"A\")",
            "entity": {
                "class": "User",
                "table": "sys_user",
                "columns": {"status": "status", "age": "age"}
            }
        }));
        assert_eq!(response["ok"], true, "{response}");
        assert_eq!(response["confidence"], "exact");
        assert_eq!(
            response["data"]["sql"],
            "SELECT * FROM sys_user
WHERE status = 'A'"
        );
    }

    #[test]
    fn wrapper_kind_without_an_entity_is_unresolved_and_names_the_class() {
        let response = call(json!({
            "kind": "wrapper",
            "text": "new LambdaQueryWrapper<User>().eq(User::getStatus, \"A\")"
        }));
        assert_eq!(response["confidence"], "unresolved");
        assert_eq!(response["data"]["sql"], "");
        assert!(
            response["data"]["notes"][0]["detail"]
                .as_str()
                .is_some_and(|detail| detail.contains("`User`")),
            "{response}"
        );
    }

    #[test]
    fn wrapper_kind_rejects_an_unknown_dialect_and_an_empty_mapping() {
        let bad_dialect = call(json!({
            "kind": "wrapper",
            "text": "new LambdaQueryWrapper<User>()",
            "entity": {"table": "t", "columns": {"id": "id"}},
            "dialect": "nope"
        }));
        assert_eq!(bad_dialect["ok"], false);
        assert_eq!(bad_dialect["error"]["code"], "invalid_arguments");

        let empty = call(json!({
            "kind": "wrapper",
            "text": "new LambdaQueryWrapper<User>()",
            "entity": {"table": "t", "columns": {}}
        }));
        assert_eq!(empty["ok"], false);
    }

    #[test]
    fn an_unknown_kind_is_an_argument_error() {
        let response = call(json!({ "kind": "joins", "text": "x" }));
        assert_eq!(response["ok"], false);
        assert!(
            response["error"]["detail"]["reason"]
                .as_str()
                .is_some_and(|reason| reason.contains("unknown kind")),
            "{response}"
        );
    }

    #[test]
    fn each_kind_requires_its_own_inputs() {
        for args in [
            json!({ "kind": "mapper" }),
            json!({ "kind": "annotation" }),
            json!({ "kind": "ibatis", "xml": SQLMAP }),
            json!({ "kind": "ibatis", "statement_id": "s" }),
            json!({ "kind": "wrapper" }),
        ] {
            let response = call(args.clone());
            assert_eq!(response["ok"], false, "{args} -> {response}");
            assert_eq!(response["error"]["code"], "invalid_arguments", "{args}");
        }
    }
}
