//! Completion inside mapper XML (A-30, the `completion` provider kind).
//!
//! Three tiers, cheapest first — the plan's A-30 row asks for exactly these
//! three and nothing more:
//!
//! | where the caret is | what comes back | kind |
//! | --- | --- | --- |
//! | inside `#{…}` / `${…}` | parameter names | `variable` |
//! | inside a statement's SQL text | SQL keywords | `keyword` |
//! | inside a statement's SQL text | the entity's columns | `field` |
//!
//! ## Parameter names
//!
//! MyBatis binds a `#{name}` from three places, and all three are read here:
//!
//! * the enclosing `<foreach item="…" index="…">` and `<bind name="…">` of the
//!   **same statement** — read from the document, no index, no IO;
//! * `_parameter` / `_databaseId`, which MyBatis always binds;
//! * the mapper interface's method parameters — `@Param("…")` wins, else the
//!   parameter's own name, the same rule `src/indexer/java.rs` already
//!   implements for `JavaMethod::params`.
//!
//! The third source is the only one that leaves the document: the interface is
//! found through the in-process Java index ([`crate::indexer::java_methods`],
//! `resolve_statement`) and its text is read **once** and cached
//! ([`JAVA_PARAMS`]), because completion is invoked per keystroke-of-a-word and
//! a file read per invocation would not fit the 50 ms provider budget. The cache
//! is keyed by `namespace#method`; a Java edit shows up after the entry is
//! evicted (capacity 32) or the plugin reloads — the same trade the column
//! lookup makes.
//!
//! ## What is deliberately not here
//!
//! * **Java-side completion** (inside `@Select("…")`): the plan's A-30 row lists
//!   it, but this lane declares `languages = ["xml"]` only — see
//!   `docs/registration/L-G-trigger-nav-docs.md` §C1.
//! * **OGNL attributes** (`test="…"`): an OGNL expression completes Java-ish
//!   names, not SQL ones; offering SQL keywords there would be wrong.
//! * **resultMap columns**: the reference has a dedicated contributor; here the
//!   statement's `resultType` / `parameterType` entity covers the same ground
//!   for the SQL body.
//!
//! ## Budget
//!
//! The host drops an editor provider's answer after 50 ms and interrupts at
//! 500 ms. Two things keep this inside it: the document is scanned **once per
//! version** and memoised ([`FACTS`], capacity 4, the same shape as
//! `providers::nav`), and every candidate list is built from that scan plus at
//! most one cached file read. A document that is not mapper XML returns before
//! any of that.

use std::collections::VecDeque;
use std::sync::{Arc, Mutex, OnceLock};

use openidea_plugin::Position;
use openidea_plugin::language_features::Document;
use openidea_plugin::providers::{CompletionItem, CompletionKind};

/// The provider kind this module answers (`[[contributes.providers]] kinds`).
pub const KIND: &str = "completion";

/// The language the kind is declared for. Java-side completion would need a
/// second declaration and a different candidate set — out of this lane's scope.
pub const LANGUAGE: &str = "xml";

/// The SQL keywords offered inside a statement's text.
///
/// Not the whole of SQL: what a mapper body actually writes. Order is the order
/// the host shows them in (it sorts by `sort_text`, which is unset here, so the
/// list order is the alphabetical tie-break the host applies to equal items).
const SQL_KEYWORDS: &[&str] = &[
    "SELECT",
    "FROM",
    "WHERE",
    "AND",
    "OR",
    "NOT",
    "IN",
    "NOT IN",
    "EXISTS",
    "BETWEEN",
    "LIKE",
    "IS NULL",
    "IS NOT NULL",
    "ORDER BY",
    "GROUP BY",
    "HAVING",
    "LIMIT",
    "OFFSET",
    "INSERT INTO",
    "VALUES",
    "UPDATE",
    "SET",
    "DELETE FROM",
    "JOIN",
    "LEFT JOIN",
    "INNER JOIN",
    "ON",
    "UNION",
    "UNION ALL",
    "DISTINCT",
    "AS",
    "CASE",
    "WHEN",
    "THEN",
    "ELSE",
    "END",
    "COUNT",
    "SUM",
    "MAX",
    "MIN",
    "AVG",
    "COALESCE",
    "IFNULL",
    "NOW",
];

/// The two names MyBatis binds for every statement.
const BUILTIN_PARAMS: [&str; 2] = ["_parameter", "_databaseId"];

/// The statement tags whose content is SQL.
///
/// `<sql>` is a fragment rather than a statement but its body is SQL text all
/// the same, so completion works there too; `<selectKey>` is a statement body in
/// its own right.
const SQL_TAGS: [&str; 6] = ["select", "insert", "update", "delete", "sql", "selectKey"];

/// One statement (or `<sql>` fragment) of the document, as completion needs it.
struct Statement {
    /// `<select id="…">`; empty when the tag carries no id.
    id: String,
    /// The element's content, byte offsets into the document.
    content_start: usize,
    content_end: usize,
    /// Names bound by `<foreach item/index>` and `<bind name>` inside it.
    vars: Vec<String>,
    /// `resultType` / `parameterType` / `ofType`, when the statement names one.
    class: Option<String>,
}

/// What one document version contributes: the namespace and its statements.
struct Facts {
    namespace: String,
    statements: Vec<Statement>,
}

/// The identity of one scan: a different version, a different length or a
/// different path can never be the same document.
#[derive(Clone, PartialEq, Eq)]
struct MemoKey {
    path: String,
    version: u64,
    len: usize,
}

const FACTS_CAPACITY: usize = 4;

/// LRU cache of document facts keyed by (path, version, len).
type FactsCache = VecDeque<(MemoKey, Arc<Facts>)>;

fn facts_store() -> &'static Mutex<FactsCache> {
    static FACTS: OnceLock<Mutex<FactsCache>> = OnceLock::new();
    FACTS.get_or_init(|| Mutex::new(VecDeque::new()))
}

/// The document's facts, scanned at most once per version.
fn facts(doc: &Document) -> Arc<Facts> {
    let key = MemoKey {
        path: doc.path.clone(),
        version: doc.version,
        len: doc.text.len(),
    };
    if let Ok(mut entries) = facts_store().lock()
        && let Some(index) = entries.iter().position(|(known, _)| *known == key)
    {
        let (_, facts) = entries.remove(index).expect("the index just matched");
        entries.push_front((key, Arc::clone(&facts)));
        return facts;
    }
    let facts = Arc::new(scan(&doc.text));
    if let Ok(mut entries) = facts_store().lock() {
        entries.retain(|(known, _)| *known != key);
        entries.push_front((key, Arc::clone(&facts)));
        while entries.len() > FACTS_CAPACITY {
            entries.pop_back();
        }
    }
    facts
}

/// One pass over the document: the root's namespace, then every SQL statement
/// with the variables it binds.
fn scan(text: &str) -> Facts {
    let elements = crate::indexer::scan::elements(text);
    let Some(root) = elements.iter().position(|e| e.parent.is_none()) else {
        return Facts {
            namespace: String::new(),
            statements: Vec::new(),
        };
    };
    // Only a statement-rooted document completes: `<mapper>` (MyBatis) and
    // `<sqlMap>` (iBatis 2) are the two the rest of the crate reads the same way.
    if !matches!(elements[root].name, "mapper" | "sqlMap") {
        return Facts {
            namespace: String::new(),
            statements: Vec::new(),
        };
    }
    let namespace = elements[root]
        .attr("namespace")
        .map(|attr| attr.value.to_string())
        .unwrap_or_default();
    let mut statements = Vec::new();
    for (index, element) in elements.iter().enumerate() {
        if element.parent != Some(root) {
            continue;
        }
        // iBatis adds `<statement>` / `<procedure>`; both are SQL bodies.
        if !SQL_TAGS.contains(&element.name) && !matches!(element.name, "statement" | "procedure") {
            continue;
        }
        let mut vars: Vec<String> = Vec::new();
        for child in &elements {
            if !descends_from(&elements, child, index) {
                continue;
            }
            match child.name {
                "foreach" => {
                    for name in ["item", "index"] {
                        if let Some(attr) = child.attr(name)
                            && !attr.value.trim().is_empty()
                        {
                            vars.push(attr.value.trim().to_string());
                        }
                    }
                }
                "bind" => {
                    if let Some(attr) = child.attr("name")
                        && !attr.value.trim().is_empty()
                    {
                        vars.push(attr.value.trim().to_string());
                    }
                }
                _ => {}
            }
        }
        vars.sort();
        vars.dedup();
        let class = ["resultType", "parameterType", "ofType"]
            .iter()
            .filter_map(|name| element.attr(name))
            .map(|attr| attr.value.trim())
            .find(|value| !value.is_empty() && !value.contains(' '))
            .map(str::to_string);
        statements.push(Statement {
            id: element
                .attr("id")
                .map(|attr| attr.value.trim().to_string())
                .unwrap_or_default(),
            content_start: element.content_start,
            content_end: element.content_end,
            vars,
            class,
        });
    }
    Facts {
        namespace,
        statements,
    }
}

/// Is `element` (by index) a descendant of `ancestor`?
fn descends_from(
    elements: &[crate::indexer::scan::Element<'_>],
    element: &crate::indexer::scan::Element<'_>,
    ancestor: usize,
) -> bool {
    let mut current = element.parent;
    // The scanner records the parent as an index into the same list; walk up.
    let mut guard = 0;
    while let Some(index) = current {
        if index == ancestor {
            return true;
        }
        guard += 1;
        if guard > elements.len() {
            return false;
        }
        current = elements[index].parent;
    }
    false
}

/// The statement whose content contains `offset`.
fn statement_at(facts: &Facts, offset: usize) -> Option<&Statement> {
    facts
        .statements
        .iter()
        .filter(|statement| offset >= statement.content_start && offset <= statement.content_end)
        .min_by_key(|statement| statement.content_end - statement.content_start)
}

/// True when `offset` sits inside a tag (`<if …|`) rather than in its content.
///
/// A `<` after the last `>` means the caret is between a tag's `<` and `>`;
/// SQL completion must not fire there — the candidates would be SQL keywords in
/// the middle of an attribute name.
fn inside_tag(text: &str, offset: usize) -> bool {
    let head = &text.as_bytes()[..offset.min(text.len())];
    let lt = head.iter().rposition(|&b| b == b'<');
    let gt = head.iter().rposition(|&b| b == b'>');
    match lt {
        Some(lt) => gt.is_none_or(|gt| lt > gt),
        None => false,
    }
}

/// The start of the word the caret is in (an identifier or `.`).
fn word_start(text: &str, offset: usize) -> usize {
    let bytes = text.as_bytes();
    let mut i = offset.min(bytes.len());
    while i > 0 && (bytes[i - 1].is_ascii_alphanumeric() || matches!(bytes[i - 1], b'_' | b'.')) {
        i -= 1;
    }
    i
}

/// The byte offset just past `#{` / `${` when the caret is inside an unclosed
/// placeholder, else `None`.
///
/// The scan is bounded (64 bytes back) and stops at a `}` — a closed placeholder
/// means the caret is in ordinary text again.
fn placeholder_open(text: &str, offset: usize) -> Option<usize> {
    let bytes = text.as_bytes();
    let mut i = offset.min(bytes.len());
    let limit = i.saturating_sub(64);
    while i > limit {
        let b = bytes[i - 1];
        if b == b'}' || b == b'<' || b == b'>' {
            return None;
        }
        if b == b'{' && i >= 2 && matches!(bytes[i - 2], b'#' | b'$') {
            return Some(i);
        }
        i -= 1;
    }
    None
}

/// The parameter-name position the caret is at: `Some(word_start)` when the
/// caret follows `#{` (or `${`) and only whitespace / a `,` separates them.
///
/// After a `,` the caret is in a clause such as `jdbcType=VARCHAR`, not in the
/// name — `#{id, jdbcTy|` must not offer parameter names.
fn param_position(text: &str, offset: usize) -> Option<usize> {
    let open = placeholder_open(text, offset)?;
    let start = word_start(text, offset);
    let between = &text[open..start];
    let only_space = between.chars().all(|c| c.is_whitespace() || c == ',');
    let after_comma = between.contains(',');
    (only_space && !after_comma).then_some(start)
}

/// Everything completion can say about the document at `at`.
pub fn completion_in(doc: &Document, at: Position) -> Vec<CompletionItem> {
    if doc.language != LANGUAGE && !super::is_xml(&doc.path) {
        return Vec::new();
    }
    let Some(offset) = openidea_plugin::text::offset(&doc.text, at) else {
        return Vec::new();
    };
    // Cheap prefilter before the scan: a document with no statement root cannot
    // complete anything, and most XML in a project is not a mapper.
    if !doc.text.contains("<mapper") && !doc.text.contains("<sqlMap") {
        return Vec::new();
    }
    let facts = facts(doc);
    if facts.statements.is_empty() {
        return Vec::new();
    }

    if let Some(start) = param_position(&doc.text, offset) {
        let prefix = &doc.text[start..offset];
        let mut names: Vec<String> = Vec::new();
        if let Some(statement) = statement_at(&facts, offset) {
            names.extend(statement.vars.iter().cloned());
            names.extend(java_params(&facts.namespace, &statement.id));
        }
        names.extend(BUILTIN_PARAMS.iter().map(|name| (*name).to_string()));
        names.sort();
        names.dedup();
        return names
            .into_iter()
            .filter(|name| starts_with_ci(name, prefix))
            .map(|name| item(&name, CompletionKind::Variable, "parameter"))
            .collect();
    }

    // SQL body: keywords plus the entity's columns.
    if inside_tag(&doc.text, offset) {
        return Vec::new();
    }
    let Some(statement) = statement_at(&facts, offset) else {
        return Vec::new();
    };
    let start = word_start(&doc.text, offset);
    let prefix = &doc.text[start..offset];
    // A caret at the end of a word that is a bare number or a `#{` parameter is
    // not a place for keywords; `#{id|}` was handled above, and `id = 1|` would
    // only ever want a value.
    if prefix.chars().next().is_some_and(|c| c.is_ascii_digit()) {
        return Vec::new();
    }
    let mut items: Vec<CompletionItem> = SQL_KEYWORDS
        .iter()
        .filter(|keyword| starts_with_ci(keyword, prefix))
        .map(|keyword| item(keyword, CompletionKind::Keyword, "keyword"))
        .collect();
    for column in entity_columns(statement.class.as_deref()) {
        if starts_with_ci(&column, prefix) {
            items.push(item(&column, CompletionKind::Field, "column"));
        }
    }
    items
}

/// Does `candidate` start with `prefix`, ignoring ASCII case?
fn starts_with_ci(candidate: &str, prefix: &str) -> bool {
    let candidate = candidate.as_bytes();
    let prefix = prefix.as_bytes();
    if prefix.len() > candidate.len() {
        return false;
    }
    candidate[..prefix.len()].eq_ignore_ascii_case(prefix)
}

fn item(label: &str, kind: CompletionKind, detail: &str) -> CompletionItem {
    let mut item = CompletionItem::new(label, kind);
    item.detail = Some(detail.to_string());
    item
}

// --- the two sources outside the document ---------------------------------

/// LRU cache of mapper-method parameter names keyed by "namespace#method".
type JavaParamsCache = VecDeque<(String, Vec<String>)>;

fn java_params_store() -> &'static Mutex<JavaParamsCache> {
    static PARAMS: OnceLock<Mutex<JavaParamsCache>> = OnceLock::new();
    PARAMS.get_or_init(|| Mutex::new(VecDeque::new()))
}

const JAVA_PARAMS_CAPACITY: usize = 32;

/// The mapper interface method's parameter names for `(namespace, method)`.
///
/// Empty when the index does not know the method, the file cannot be read, or
/// the method has no parameters — completion then offers only the in-document
/// names, which is the honest answer for a statement whose interface is not
/// indexed yet.
fn java_params(namespace: &str, method: &str) -> Vec<String> {
    if namespace.trim().is_empty() || method.trim().is_empty() {
        return Vec::new();
    }
    let key = format!("{namespace}#{method}");
    if let Ok(mut entries) = java_params_store().lock()
        && let Some(index) = entries.iter().position(|(known, _)| *known == key)
    {
        let (_, names) = entries.remove(index).expect("the index just matched");
        entries.push_front((key, names.clone()));
        return names;
    }
    let names = read_java_params(namespace, method);
    if let Ok(mut entries) = java_params_store().lock() {
        entries.retain(|(known, _)| *known != key);
        entries.push_front((key, names.clone()));
        while entries.len() > JAVA_PARAMS_CAPACITY {
            entries.pop_back();
        }
    }
    names
}

fn read_java_params(namespace: &str, method: &str) -> Vec<String> {
    let path = {
        let index = crate::indexer::java_methods();
        match index
            .resolve_statement(namespace, method)
            .into_iter()
            .next()
        {
            Some(location) => location.file,
            None => return Vec::new(),
        }
    };
    let Some(text) = read_project_file(&path) else {
        return Vec::new();
    };
    let facts = crate::indexer::index_java(&path, &text);
    facts
        .methods
        .iter()
        .find(|known| known.name.name == method)
        .map(|known| {
            known
                .params
                .iter()
                .map(|param| param.name.clone())
                .collect()
        })
        .unwrap_or_default()
}

/// The columns of the entity a statement names in `resultType` /
/// `parameterType`, when the project index can supply its source.
fn entity_columns(class: Option<&str>) -> Vec<String> {
    let Some(class) = class.map(str::trim).filter(|name| !name.is_empty()) else {
        return Vec::new();
    };
    // A scalar or a JDK type is not an entity: `resultType="java.lang.Long"` and
    // `resultType="int"` are the common cases and must not cost a file read.
    let simple = crate::analyze::entity::simple_name(class);
    if simple.is_empty() || is_scalar(&simple) {
        return Vec::new();
    }
    let path = {
        let index = crate::indexer::java_methods();
        let fqn = match index.lookup_class(class).into_iter().next() {
            Some(fqn) => fqn,
            None => return Vec::new(),
        };
        match index
            .class_location(&fqn)
            .into_iter()
            .next()
            .map(|location| location.file.clone())
        {
            Some(path) => path,
            None => return Vec::new(),
        }
    };
    let Some(text) = read_project_file(&path) else {
        return Vec::new();
    };
    let model = crate::analyze::entity::parse_entity(&simple, &text);
    let mut columns: Vec<String> = model
        .columns
        .iter()
        .map(|column| column.column.clone())
        .filter(|column| !column.is_empty())
        .collect();
    columns.sort();
    columns.dedup();
    columns
}

/// Reads a file the index named, through the project capability.
///
/// Absent project, refused `project.read` or an unreadable file → `None`, and
/// the caller answers with what the document alone knows. The same one-liner
/// `providers::hover` uses for the same job.
fn read_project_file(path: &str) -> Option<String> {
    let project = openidea_plugin::host::project_of(path)?;
    project.read_file(path).ok()
}

/// The names that are never an entity: a scalar, a boxed scalar, `String`, and
/// the collections MyBatis maps a single column into.
fn is_scalar(simple: &str) -> bool {
    const SCALARS: [&str; 20] = [
        "int",
        "long",
        "short",
        "byte",
        "double",
        "float",
        "boolean",
        "char",
        "Integer",
        "Long",
        "Short",
        "Byte",
        "Double",
        "Float",
        "Boolean",
        "Character",
        "String",
        "BigDecimal",
        "BigInteger",
        "Date",
    ];
    SCALARS.contains(&simple)
}

#[cfg(test)]
mod tests {
    use super::*;
    use openidea_plugin::mock::MockHost;

    const XML: &str = r#"<mapper namespace="com.acme.UserMapper">
  <select id="findById" resultType="com.acme.User">
    select id, name from t_user where id = #{id}
  </select>
  <select id="search">
    select * from t_user
    <where>
      <foreach collection="ids" item="uid" index="i" open="(" close=")" separator=",">
        id = #{uid}
      </foreach>
      <if test="name != null">and name like #{name}</if>
    </where>
  </select>
</mapper>"#;

    fn doc(text: &str) -> Document {
        Document {
            path: "/p/UserMapper.xml".into(),
            language: "xml".into(),
            version: 1,
            text: text.into(),
        }
    }

    /// The position of `needle` in `text`, plus `skip` bytes into it.
    fn at(text: &str, needle: &str, skip: usize) -> Position {
        let offset = text.find(needle).unwrap_or_else(|| panic!("{needle}")) + skip;
        let head = &text[..offset];
        let line = head.matches('\n').count() as u32;
        let column = head
            .rsplit('\n')
            .next()
            .unwrap_or("")
            .encode_utf16()
            .count() as u32;
        Position::new(line, column)
    }

    fn labels(items: &[CompletionItem]) -> Vec<&str> {
        items.iter().map(|item| item.label.as_str()).collect()
    }

    #[test]
    fn a_hash_brace_offers_the_foreach_and_builtin_names() {
        let _host = MockHost::install();
        let text = XML;
        // Caret just after `#{` of `#{uid}`.
        let items = completion_in(&doc(text), at(text, "#{uid}", 2));
        let found = labels(&items);
        assert!(found.contains(&"uid"), "{found:?}");
        assert!(found.contains(&"i"), "{found:?}");
        assert!(found.contains(&"_parameter"), "{found:?}");
        assert!(found.contains(&"_databaseId"), "{found:?}");
        assert!(
            !found.contains(&"SELECT"),
            "no keywords inside a placeholder: {found:?}"
        );
    }

    #[test]
    fn a_typed_prefix_narrows_the_parameter_list() {
        let _host = MockHost::install();
        let text = "<mapper namespace=\"n\"><select id=\"a\"><bind name=\"name\" value=\"x\"/>select #{na</select></mapper>";
        let items = completion_in(&doc(text), at(text, "#{na", 4));
        assert_eq!(labels(&items), vec!["name"], "{items:?}");
        // Nothing matches `zz`, and an empty answer is the right one.
        let text = "<mapper namespace=\"n\"><select id=\"a\">select #{zz</select></mapper>";
        assert!(completion_in(&doc(text), at(text, "#{zz", 4)).is_empty());
    }

    #[test]
    fn a_closed_placeholder_or_a_clause_after_a_comma_offers_nothing() {
        let _host = MockHost::install();
        let text = "<mapper namespace=\"n\"><select id=\"a\">select #{id} from t</select></mapper>";
        // Just past the `}` the caret is in SQL text: keywords, not parameters.
        let items = completion_in(&doc(text), at(text, "} from", 1));
        assert!(
            labels(&items).contains(&"FROM"),
            "SQL keywords after the placeholder: {items:?}"
        );
        // `#{id, jdbcTy` is the jdbcType clause, not a name position.
        let text = "<mapper namespace=\"n\"><select id=\"a\">select #{id, jdbcTy</select></mapper>";
        let items = completion_in(&doc(text), at(text, "jdbcTy", 6));
        assert!(items.is_empty(), "{items:?}");
    }

    #[test]
    fn sel_inside_a_select_body_offers_select() {
        let _host = MockHost::install();
        let text = "<mapper namespace=\"n\"><select id=\"a\">SEL</select></mapper>";
        let items = completion_in(&doc(text), at(text, "SEL", 3));
        let found = labels(&items);
        assert!(found.contains(&"SELECT"), "{found:?}");
        assert!(
            found.iter().all(|label| label.starts_with("SEL")),
            "the prefix filters the list: {found:?}"
        );
        assert_eq!(items[0].kind, Some(CompletionKind::Keyword));
    }

    #[test]
    fn a_caret_inside_a_tag_is_not_a_sql_position() {
        let _host = MockHost::install();
        let text =
            "<mapper namespace=\"n\"><select id=\"a\">select 1 <if te</if></select></mapper>";
        let items = completion_in(&doc(text), at(text, "te</if>", 2));
        assert!(items.is_empty(), "{items:?}");
    }

    #[test]
    fn a_plain_xml_document_completes_nothing() {
        let _host = MockHost::install();
        let text = "<beans><bean id=\"a\">SEL</bean></beans>";
        assert!(completion_in(&doc(text), at(text, "SEL", 3)).is_empty());
        let java = Document {
            path: "/p/M.java".into(),
            language: "java".into(),
            version: 1,
            text: "interface M { @Select(\"SEL\") int a(); }".into(),
        };
        assert!(
            completion_in(&java, Position::new(0, 25)).is_empty(),
            "the kind is declared for xml only"
        );
    }

    #[test]
    fn the_interface_methods_parameters_come_from_the_index() {
        let host = MockHost::install();
        let _guard = crate::indexer::test_index_lock();
        let xml = "<mapper namespace=\"com.acme.UserMapper\"><select id=\"find\">select #{</select></mapper>";
        let java = "package com.acme;\npublic interface UserMapper {\n  User find(@Param(\"id\") Long id, String name);\n}\n";
        host.add_file("/project/src/com/acme/UserMapper.java", java);
        crate::indexer::clear_indexes();
        crate::indexer::index_source("/project/src/com/acme/UserMapper.java", java);
        let items = completion_in(&doc(xml), at(xml, "#{", 2));
        let found = labels(&items);
        assert!(found.contains(&"id"), "{found:?}");
        assert!(found.contains(&"name"), "{found:?}");
    }

    #[test]
    fn entity_columns_come_from_the_result_type() {
        let host = MockHost::install();
        let _guard = crate::indexer::test_index_lock();
        let xml = "<mapper namespace=\"com.acme.UserMapper\">\
<select id=\"list\" resultType=\"com.acme.User\">select  from t_user</select></mapper>";
        let java = "package com.acme;\n\
@TableName(\"t_user\")\n\
public class User {\n\
  @TableId private Long id;\n\
  private String nickName;\n\
}\n";
        host.add_file("/project/src/com/acme/User.java", java);
        crate::indexer::clear_indexes();
        crate::indexer::index_source("/project/src/com/acme/User.java", java);
        let items = completion_in(&doc(xml), at(xml, "select  from", 7));
        let found = labels(&items);
        assert!(found.contains(&"id"), "{found:?}");
        assert!(found.contains(&"nick_name"), "{found:?}");
        let column = items
            .iter()
            .find(|item| item.label == "id")
            .expect("the id column");
        assert_eq!(column.kind, Some(CompletionKind::Field));
    }

    #[test]
    fn a_scalar_result_type_costs_no_lookup() {
        assert!(entity_columns(Some("java.lang.Long")).is_empty());
        assert!(entity_columns(Some("int")).is_empty());
        assert!(entity_columns(None).is_empty());
    }

    #[test]
    fn the_answer_stays_inside_the_provider_budget() {
        // A 200-statement mapper: the host drops an editor provider's answer
        // after 50 ms (SDK README § Editor providers), so the scan plus the
        // memo hit must be far below that. The first call pays the scan; every
        // later call for the same version must be the memo.
        let _host = MockHost::install();
        let mut text = String::from("<mapper namespace=\"n\">\n");
        for i in 0..200 {
            text.push_str(&format!(
                "  <select id=\"s{i}\">select id, name from t_user where id = #{{id}}</select>\n"
            ));
        }
        text.push_str("</mapper>");
        let doc = Document {
            path: "/p/Big.xml".into(),
            language: "xml".into(),
            version: 7,
            text: text.clone(),
        };
        let position = at(&text, "#{id}", 2);
        let first = std::time::Instant::now();
        let items = completion_in(&doc, position);
        let first_ms = first.elapsed().as_secs_f64() * 1000.0;
        let second = std::time::Instant::now();
        let again = completion_in(&doc, position);
        let second_ms = second.elapsed().as_secs_f64() * 1000.0;
        assert_eq!(items.len(), again.len());
        assert!(
            first_ms < 50.0,
            "the first (scanning) call took {first_ms:.1} ms"
        );
        assert!(second_ms < 50.0, "the memoised call took {second_ms:.1} ms");
    }
}
