//! L6 (§九) — cross-language rename (`rename-provider`, API 1.21).
//!
//! The fixture is the mapper pair the feature exists for: one mapper XML and its
//! interface in another file of the same project. The document indexer feed
//! (`indexer::index_source`) is what the host runs on project open and on every
//! change, so this is the same state a real edit session has.
//!
//! Every test name carries `providers` so `cargo test providers` covers them, and
//! `rename` so `cargo test rename` is the focused run.

use openidea_plugin::Position;
use openidea_plugin::mock::MockHost;
use openidea_plugin::providers::{Document, RenameProvider};
use openidea_plugin::{TextEdit, text};
use openidea_plugin_mybatis_plus_sql_visualizer::Main;
use openidea_plugin_mybatis_plus_sql_visualizer::indexer::{self, clear_indexes, index_source};

const XML_PATH: &str = "/project/src/main/resources/mapper/UserMapper.xml";
const JAVA_PATH: &str = "/project/src/main/java/com/acme/mapper/UserMapper.java";

/// A mapper with a result map, a fragment, a comment and a string literal that
/// both spell `findById` — the "不误伤" surface. `extends="BaseMap"` and the
/// `@ResultMap("BaseMap")` in the interface are the reference side.
const XML: &str = r#"<mapper namespace="com.acme.mapper.UserMapper">
  <resultMap id="BaseMap" type="com.acme.User">
    <id column="id" property="id"/>
  </resultMap>
  <sql id="cols">id, name</sql>
  <!-- old note: findById used to be selectOne -->
  <select id="findById" resultMap="BaseMap">
    select <include refid="cols"/> from t_user where id = #{id} and name = 'findById'
  </select>
  <update id="touch">update t_user set updated_at = now()</update>
  <resultMap id="ChildMap" extends="BaseMap"/>
</mapper>"#;

const JAVA: &str = r#"package com.acme.mapper;

import org.apache.ibatis.annotations.ResultMap;

public interface UserMapper {
  @ResultMap("BaseMap")
  com.acme.User findById(Long id);
  int touch(Long id);
}"#;

/// The process-wide indexes are shared by every test of this binary, and
/// `cargo test` runs tests in parallel: hold this while the fixture is indexed
/// and read.
fn serial() -> std::sync::MutexGuard<'static, ()> {
    static LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
    LOCK.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

fn java_doc() -> Document {
    Document {
        path: JAVA_PATH.into(),
        language: "java".into(),
        version: 1,
        text: JAVA.into(),
    }
}

fn xml_doc() -> Document {
    Document {
        path: XML_PATH.into(),
        language: "xml".into(),
        version: 1,
        text: XML.into(),
    }
}

/// The caret position just inside the first `needle`.
fn at(document: &Document, needle: &str) -> Position {
    let offset = document.text.find(needle).expect("needle in text") + 1;
    text::position(&document.text, offset)
}

/// Feeds both files the way the host's document indexer does.
fn index_fixture() {
    clear_indexes();
    index_source(XML_PATH, XML);
    index_source(JAVA_PATH, JAVA);
}

/// Applies `edits` (computed against `text`) and returns the new text. Edits are
/// applied last-first so the earlier ranges stay valid.
fn apply(text: &str, edits: &[TextEdit]) -> String {
    let mut sorted = edits.to_vec();
    sorted.sort_by_key(|e| std::cmp::Reverse((e.range.start, e.range.end)));
    let mut out = text.to_string();
    for edit in &sorted {
        let start = text::offset(&out, edit.range.start).expect("edit start");
        let end = text::offset(&out, edit.range.end).expect("edit end");
        out.replace_range(start..end, &edit.text);
    }
    out
}

fn edits_for<'a>(edits: &'a [(String, Vec<TextEdit>)], path: &str) -> &'a [TextEdit] {
    edits
        .iter()
        .find(|(p, _)| p == path)
        .map(|(_, e)| e.as_slice())
        .unwrap_or_else(|| {
            panic!(
                "no edits for {path} in {:?}",
                edits.iter().map(|(p, _)| p).collect::<Vec<_>>()
            )
        })
}

fn install_host() -> MockHost {
    let host = MockHost::install();
    host.add_file(XML_PATH, XML);
    host.add_file(JAVA_PATH, JAVA);
    host
}

// --- positive -----------------------------------------------------------------

#[test]
fn providers_rename_method_rewrites_the_statement_id_and_nothing_else() {
    let _guard = serial();
    let _host = install_host();
    index_fixture();

    let document = java_doc();
    let mut plugin = Main;
    let edits = plugin
        .rename(&document, at(&document, "findById(Long"), "findByIdNew")
        .expect("renaming a mapper method applies");

    // Two files, one edit each: the method name and the statement id.
    assert_eq!(edits.len(), 2, "{edits:?}");
    let java_edits = edits_for(&edits, JAVA_PATH);
    let xml_edits = edits_for(&edits, XML_PATH);
    assert_eq!(java_edits.len(), 1);
    assert_eq!(xml_edits.len(), 1);

    let new_java = apply(JAVA, java_edits);
    assert!(
        new_java.contains("com.acme.User findByIdNew(Long id);"),
        "{new_java}"
    );
    assert!(!new_java.contains("findById(Long id);"), "{new_java}");

    let new_xml = apply(XML, xml_edits);
    assert!(
        new_xml.contains(r#"<select id="findByIdNew" resultMap="BaseMap">"#),
        "the statement id follows the method:\n{new_xml}"
    );
    // 不误伤: the comment, the string literal, the result-map reference and the
    // unrelated statements are byte-for-byte what they were.
    assert!(
        new_xml.contains("<!-- old note: findById used to be selectOne -->"),
        "{new_xml}"
    );
    assert!(new_xml.contains("and name = 'findById'"), "{new_xml}");
    assert!(
        new_xml.contains(r#"<resultMap id="BaseMap" type="com.acme.User">"#),
        "{new_xml}"
    );
    assert!(
        new_xml.contains(r#"<resultMap id="ChildMap" extends="BaseMap"/>"#),
        "{new_xml}"
    );
    assert!(new_xml.contains(r#"<update id="touch">"#), "{new_xml}");
    // Exactly one `id="findByIdNew"` and no leftover `id="findById"`.
    assert_eq!(
        new_xml.matches(r#"id="findByIdNew""#).count(),
        1,
        "{new_xml}"
    );
    assert_eq!(new_xml.matches(r#"id="findById""#).count(), 0, "{new_xml}");
}

#[test]
fn providers_rename_statement_id_renames_the_interface_method() {
    let _guard = serial();
    let _host = install_host();
    index_fixture();

    let document = xml_doc();
    let mut plugin = Main;
    let edits = plugin
        .rename(&document, at(&document, r#""findById""#), "findByIdNew")
        .expect("renaming a statement id applies");

    let new_xml = apply(XML, edits_for(&edits, XML_PATH));
    let new_java = apply(JAVA, edits_for(&edits, JAVA_PATH));
    assert!(new_xml.contains(r#"<select id="findByIdNew""#), "{new_xml}");
    assert!(new_java.contains("findByIdNew(Long id);"), "{new_java}");
}

#[test]
fn providers_rename_result_map_rewrites_every_reference() {
    let _guard = serial();
    let _host = install_host();
    index_fixture();

    let document = xml_doc();
    let mut plugin = Main;
    let edits = plugin
        .rename(&document, at(&document, r#""BaseMap""#), "UserMap")
        .expect("renaming a result map applies");

    let new_xml = apply(XML, edits_for(&edits, XML_PATH));
    let new_java = apply(JAVA, edits_for(&edits, JAVA_PATH));
    // declaration
    assert!(
        new_xml.contains(r#"<resultMap id="UserMap" type="com.acme.User">"#),
        "{new_xml}"
    );
    // the statement's resultMap= reference
    assert!(
        new_xml.contains(r#"<select id="findById" resultMap="UserMap">"#),
        "{new_xml}"
    );
    // the extends= reference
    assert!(
        new_xml.contains(r#"<resultMap id="ChildMap" extends="UserMap"/>"#),
        "{new_xml}"
    );
    // the Java @ResultMap reference
    assert!(new_java.contains(r#"@ResultMap("UserMap")"#), "{new_java}");
    // and the old name is gone from all four places
    assert_eq!(new_xml.matches("BaseMap").count(), 0, "{new_xml}");
    assert_eq!(new_java.matches("BaseMap").count(), 0, "{new_java}");
}

// --- nested queries: `<association select="…">` follows the statement id ------
//
// A `resultMap` can run another statement per row through the `select` attribute
// of an `<association>` / `<collection>`. That value is a *reference* to a
// statement id of the same namespace, so renaming the id has to carry it along —
// otherwise the `resultMap` resolves a statement that no longer exists
// (`BindingException: Invalid bound statement`, openidea-plugins#537).

/// The maintainer's reproduction: the `resultMap` runs `findById` per row, and
/// `findAll` uses that `resultMap`. Renaming the statement used to leave
/// `select="findById"` behind.
const NESTED_XML: &str = r#"<mapper namespace="com.acme.mapper.UserMapper">
  <resultMap id="WithManager" type="com.acme.User">
    <id column="id" property="id"/>
    <association property="manager" javaType="com.acme.User"
                 column="manager_id" select="findById"/>
  </resultMap>
  <select id="findById" resultType="com.acme.User">select 1</select>
  <select id="findAll" resultMap="WithManager">select 2</select>
</mapper>"#;

/// The same reference written with this namespace's prefix: only the id segment
/// may move.
const NESTED_QUALIFIED_XML: &str = r#"<mapper namespace="com.acme.mapper.UserMapper">
  <resultMap id="WithManager" type="com.acme.User">
    <association property="manager" column="manager_id"
                 select="com.acme.mapper.UserMapper.findById"/>
  </resultMap>
  <select id="findById" resultType="com.acme.User">select 1</select>
</mapper>"#;

/// A same-named id in **another** namespace: a different statement, which must
/// keep its name when ours is renamed.
const NESTED_FOREIGN_XML: &str = r#"<mapper namespace="com.acme.mapper.UserMapper">
  <resultMap id="WithManager" type="com.acme.User">
    <association property="manager" column="manager_id"
                 select="com.other.OtherMapper.findById"/>
  </resultMap>
  <select id="findById" resultType="com.acme.User">select 1</select>
</mapper>"#;

/// The single-quoted spelling of the same attribute.
const NESTED_SINGLE_QUOTED_XML: &str = r#"<mapper namespace="com.acme.mapper.UserMapper">
  <resultMap id="WithManager" type="com.acme.User">
    <collection property="roles" column="id" select='findById'/>
  </resultMap>
  <select id="findById" resultType="com.acme.User">select 1</select>
</mapper>"#;

/// The mock host with `xml` at the mapper path plus the shared interface, both
/// fed to the indexes the way the host's document feed does.
fn install_nested(xml: &str) -> MockHost {
    let host = MockHost::install();
    host.add_file(XML_PATH, xml);
    host.add_file(JAVA_PATH, JAVA);
    clear_indexes();
    index_source(XML_PATH, xml);
    index_source(JAVA_PATH, JAVA);
    host
}

/// A mapper XML document built from `text`.
fn xml_doc_of(text: &str) -> Document {
    Document {
        path: XML_PATH.into(),
        language: "xml".into(),
        version: 1,
        text: text.into(),
    }
}

/// The caret position at the start of the value of the first `name="value"` in
/// `document` — `at` would land on whichever occurrence of the value comes
/// first, and a nested query and a statement id share the same spelling.
fn at_attribute(document: &Document, needle: &str) -> Position {
    let start = document.text.find(needle).expect("attribute in text");
    let value = start + needle.find('"').expect("a quoted value") + 1;
    text::position(&document.text, value)
}

#[test]
fn providers_rename_method_rewrites_a_nested_select_reference() {
    let _guard = serial();
    let _host = install_nested(NESTED_XML);

    let document = java_doc();
    let mut plugin = Main;
    let edits = plugin
        .rename(&document, at(&document, "findById(Long"), "loadById")
        .expect("renaming a mapper method applies");

    let new_java = apply(JAVA, edits_for(&edits, JAVA_PATH));
    let new_xml = apply(NESTED_XML, edits_for(&edits, XML_PATH));

    // The Java declaration and the statement id both moved…
    assert!(
        new_java.contains("com.acme.User loadById(Long id);"),
        "{new_java}"
    );
    assert!(
        new_xml.contains(r#"<select id="loadById" resultType="com.acme.User">"#),
        "{new_xml}"
    );
    // …and the nested query the result map runs moved with them.
    assert!(
        new_xml.contains(r#"select="loadById""#),
        "the association follows the statement:\n{new_xml}"
    );
    assert_eq!(
        new_xml.matches("findById").count(),
        0,
        "no reference to the old id is left:\n{new_xml}"
    );
    // 不误伤: the result map id, the `resultMap=` that uses it, and the sibling
    // statement are byte-for-byte unchanged.
    assert!(
        new_xml.contains(r#"<resultMap id="WithManager" type="com.acme.User">"#),
        "{new_xml}"
    );
    assert!(
        new_xml.contains(r#"<select id="findAll" resultMap="WithManager">"#),
        "{new_xml}"
    );
}

#[test]
fn providers_rename_statement_id_rewrites_a_nested_select_reference() {
    let _guard = serial();
    let _host = install_nested(NESTED_XML);

    let document = xml_doc_of(NESTED_XML);
    let mut plugin = Main;
    let edits = plugin
        .rename(
            &document,
            at_attribute(&document, r#"id="findById""#),
            "loadById",
        )
        .expect("renaming a statement id applies");

    let new_xml = apply(NESTED_XML, edits_for(&edits, XML_PATH));
    let new_java = apply(JAVA, edits_for(&edits, JAVA_PATH));
    assert!(
        new_xml.contains(r#"<select id="loadById" resultType="com.acme.User">"#),
        "{new_xml}"
    );
    assert!(
        new_xml.contains(r#"select="loadById""#),
        "the reference half of the pair follows the id:\n{new_xml}"
    );
    assert_eq!(new_xml.matches("findById").count(), 0, "{new_xml}");
    assert!(new_java.contains("loadById(Long id);"), "{new_java}");
}

#[test]
fn providers_rename_keeps_the_namespace_prefix_of_a_qualified_nested_select() {
    let _guard = serial();
    let _host = install_nested(NESTED_QUALIFIED_XML);

    let document = java_doc();
    let mut plugin = Main;
    let edits = plugin
        .rename(&document, at(&document, "findById(Long"), "loadById")
        .expect("renaming a mapper method applies");

    let new_xml = apply(NESTED_QUALIFIED_XML, edits_for(&edits, XML_PATH));
    // Only the id segment is swapped; the prefix stays.
    assert!(
        new_xml.contains(r#"select="com.acme.mapper.UserMapper.loadById""#),
        "the qualified reference keeps its namespace:\n{new_xml}"
    );
    assert_eq!(new_xml.matches("findById").count(), 0, "{new_xml}");
    assert!(
        new_xml.contains(r#"<select id="loadById" resultType="com.acme.User">"#),
        "{new_xml}"
    );
}

#[test]
fn providers_rename_leaves_a_nested_select_into_another_namespace_alone() {
    let _guard = serial();
    let _host = install_nested(NESTED_FOREIGN_XML);

    let document = java_doc();
    let mut plugin = Main;
    let edits = plugin
        .rename(&document, at(&document, "findById(Long"), "loadById")
        .expect("renaming a mapper method applies");

    // One edit in the XML — the `<select id>` — and none for the foreign
    // reference: `com.other.OtherMapper.findById` is a different statement.
    assert_eq!(edits_for(&edits, XML_PATH).len(), 1, "{edits:?}");
    let new_xml = apply(NESTED_FOREIGN_XML, edits_for(&edits, XML_PATH));
    assert!(
        new_xml.contains(r#"select="com.other.OtherMapper.findById""#),
        "another namespace's statement keeps its name:\n{new_xml}"
    );
    assert!(
        new_xml.contains(r#"<select id="loadById" resultType="com.acme.User">"#),
        "{new_xml}"
    );
}

#[test]
fn providers_rename_rewrites_a_single_quoted_nested_select() {
    let _guard = serial();
    let _host = install_nested(NESTED_SINGLE_QUOTED_XML);

    let document = java_doc();
    let mut plugin = Main;
    let edits = plugin
        .rename(&document, at(&document, "findById(Long"), "loadById")
        .expect("renaming a mapper method applies");

    let new_xml = apply(NESTED_SINGLE_QUOTED_XML, edits_for(&edits, XML_PATH));
    // The quotes are not part of the edit: `'` stays `'`.
    assert!(
        new_xml.contains(r#"select='loadById'"#),
        "a single-quoted value is a reference too:\n{new_xml}"
    );
    assert_eq!(new_xml.matches("findById").count(), 0, "{new_xml}");
}

// --- cross-mapper nested queries: another mapper's fully qualified reference --
//
// `OrderMapper.xml` can run `UserMapper`'s statement by its fully qualified name
// (`<association select="com.acme.mapper.UserMapper.findById"/>`). That value
// lives in a file whose own `<mapper namespace>` is somebody else's, so the
// same-namespace pass never sees it. Renaming the statement has to carry it
// along too, or the rename is half applied one file further out
// (openidea-plugins#537, second review).

const CROSS_MAPPER_PATH: &str = "/project/src/main/resources/mapper/OrderMapper.xml";

/// The maintainer's reproduction: `OrderMapper` reuses `UserMapper.findById`
/// through a fully qualified `select=`, and spells `findById` in places a
/// statement rename must not touch — its own `<select id="findById">` of a
/// *different* namespace, a `refid=`, a `resultMap=`, a `parameterType=`, a
/// comment.
const CROSS_MAPPER_XML: &str = r#"<mapper namespace="com.acme.mapper.OrderMapper">
  <sql id="cols">id, user_id</sql>
  <!-- findById is UserMapper's, not ours -->
  <resultMap id="WithUser" type="com.acme.Order">
    <id column="id" property="id"/>
    <association property="user" javaType="com.acme.User"
                 column="user_id" select="com.acme.mapper.UserMapper.findById"/>
  </resultMap>
  <select id="findOrders" resultMap="WithUser" parameterType="java.lang.Long">
    select <include refid="cols"/> from t_order where user_id = #{id}
  </select>
</mapper>"#;

/// The single-quoted spelling of the same cross-mapper reference.
const CROSS_MAPPER_SINGLE_QUOTED_XML: &str = r#"<mapper namespace="com.acme.mapper.OrderMapper">
  <resultMap id="WithUser" type="com.acme.Order">
    <collection property="orders" column="id"
                select='com.acme.mapper.UserMapper.findById'/>
  </resultMap>
  <select id="findOrders" resultMap="WithUser">select 2</select>
</mapper>"#;

/// `findById` written **bare** in another namespace: MyBatis resolves it against
/// `OrderMapper`, so it is that mapper's own statement — same spelling, different
/// statement, and not ours to rename. `com.acme.OtherMapper.findById` is a third
/// mapper's, and equally out of reach.
const CROSS_MAPPER_BARE_XML: &str = r#"<mapper namespace="com.acme.mapper.OrderMapper">
  <resultMap id="WithUser" type="com.acme.Order">
    <association property="user" column="user_id" select="findById"/>
    <association property="other" column="other_id" select="com.acme.OtherMapper.findById"/>
  </resultMap>
  <select id="findById" resultType="com.acme.Order">select 1</select>
  <select id="findOrders" resultMap="WithUser">select 2</select>
</mapper>"#;

/// Both mappers in the host and in the index, the way the host's document feed
/// leaves them: `user_xml` is the renamed namespace, `order_xml` the referencing
/// one.
fn install_cross(user_xml: &str, order_xml: &str) -> MockHost {
    let host = MockHost::install();
    host.add_file(XML_PATH, user_xml);
    host.add_file(JAVA_PATH, JAVA);
    host.add_file(CROSS_MAPPER_PATH, order_xml);
    clear_indexes();
    index_source(XML_PATH, user_xml);
    index_source(JAVA_PATH, JAVA);
    index_source(CROSS_MAPPER_PATH, order_xml);
    host
}

/// The edits planned for `path`, or an empty slice when the plan does not carry
/// that file at all — a file with no edit is dropped from the plan, and "the plan
/// does not name this file" is exactly the negative the cross-mapper guard needs.
fn maybe_edits_for<'a>(edits: &'a [(String, Vec<TextEdit>)], path: &str) -> &'a [TextEdit] {
    edits
        .iter()
        .find(|(p, _)| p == path)
        .map(|(_, e)| e.as_slice())
        .unwrap_or_default()
}

/// Every `select="…"` / `select='…'` value in `text`, in document order.
///
/// The assertions need "no reference to the old id is left" without counting a
/// comment or a statement body that merely spells it — those are exactly the
/// places a rename must *not* touch, and `<select id=` is not an attribute value
/// so it does not collide with the `select=` split.
fn select_values(text: &str) -> Vec<String> {
    text.split("select=")
        .skip(1)
        .filter_map(|rest| {
            let rest = rest.trim_start();
            let quote = rest.chars().next().filter(|c| *c == '"' || *c == '\'')?;
            let end = rest[1..].find(quote)? + 1;
            Some(rest[1..end].to_owned())
        })
        .collect()
}

#[test]
fn providers_rename_method_rewrites_a_cross_mapper_nested_select() {
    let _guard = serial();
    let _host = install_cross(XML, CROSS_MAPPER_XML);

    let document = java_doc();
    let mut plugin = Main;
    let edits = plugin
        .rename(&document, at(&document, "findById(Long"), "loadById")
        .expect("renaming a mapper method applies");

    // The other mapper's fully qualified reference follows, prefix byte for byte.
    let new_order = apply(CROSS_MAPPER_XML, edits_for(&edits, CROSS_MAPPER_PATH));
    assert!(
        new_order.contains(r#"select="com.acme.mapper.UserMapper.loadById""#),
        "the other mapper's reference follows the id:\n{new_order}"
    );
    assert_eq!(
        select_values(&new_order),
        vec!["com.acme.mapper.UserMapper.loadById".to_owned()],
        "the only `select=` in the other mapper is the renamed one:\n{new_order}"
    );
    // 不误伤: the comment that spells the old id is prose, not a reference — it
    // stays, which is the whole reason the reference scan is tag-shaped and not
    // a `str::replace`.
    assert!(
        new_order.contains("<!-- findById is UserMapper's, not ours -->"),
        "a comment is not a reference:\n{new_order}"
    );
    // The fragment, its `refid`, the `resultMap=` and `parameterType=` on
    // the statement that owns the association, and the association's own
    // attributes are untouched.
    assert!(
        new_order.contains(r#"<sql id="cols">id, user_id</sql>"#),
        "{new_order}"
    );
    assert!(
        new_order.contains(r#"select <include refid="cols"/> from t_order"#),
        "{new_order}"
    );
    assert!(
        new_order.contains(
            r#"<select id="findOrders" resultMap="WithUser" parameterType="java.lang.Long">"#
        ),
        "{new_order}"
    );
    assert!(
        new_order.contains(r#"column="user_id" select="com.acme.mapper.UserMapper.loadById""#),
        "the column attribute next to it is not part of the edit:\n{new_order}"
    );

    // The declaring side still moves: Java method, statement id, and the plan
    // names all three files (the reference file included).
    let new_java = apply(JAVA, edits_for(&edits, JAVA_PATH));
    let new_user = apply(XML, edits_for(&edits, XML_PATH));
    assert!(
        new_java.contains("com.acme.User loadById(Long id);"),
        "{new_java}"
    );
    assert!(
        new_user.contains(r#"<select id="loadById" resultMap="BaseMap">"#),
        "{new_user}"
    );
    let files: Vec<&str> = edits.iter().map(|(path, _)| path.as_str()).collect();
    assert_eq!(
        files.len(),
        3,
        "java + declaring mapper + referencing mapper: {files:?}"
    );
}

#[test]
fn providers_rename_statement_id_rewrites_a_cross_mapper_nested_select() {
    let _guard = serial();
    let _host = install_cross(XML, CROSS_MAPPER_XML);

    // The XML side of the same rename (`plan_statement`).
    let document = xml_doc_of(XML);
    let mut plugin = Main;
    let edits = plugin
        .rename(
            &document,
            at_attribute(&document, r#"id="findById""#),
            "loadById",
        )
        .expect("renaming a statement id applies");

    let new_order = apply(CROSS_MAPPER_XML, edits_for(&edits, CROSS_MAPPER_PATH));
    assert!(
        new_order.contains(r#"select="com.acme.mapper.UserMapper.loadById""#),
        "the statement-id path carries the cross-mapper reference too:\n{new_order}"
    );
    assert_eq!(
        select_values(&new_order),
        vec!["com.acme.mapper.UserMapper.loadById".to_owned()],
        "{new_order}"
    );
    let new_java = apply(JAVA, edits_for(&edits, JAVA_PATH));
    assert!(new_java.contains("loadById(Long id);"), "{new_java}");
}

#[test]
fn providers_rename_rewrites_a_single_quoted_cross_mapper_nested_select() {
    let _guard = serial();
    let _host = install_cross(XML, CROSS_MAPPER_SINGLE_QUOTED_XML);

    let document = java_doc();
    let mut plugin = Main;
    let edits = plugin
        .rename(&document, at(&document, "findById(Long"), "loadById")
        .expect("renaming a mapper method applies");

    let new_order = apply(
        CROSS_MAPPER_SINGLE_QUOTED_XML,
        edits_for(&edits, CROSS_MAPPER_PATH),
    );
    // The quotes are outside the edit range: `'` stays `'`.
    assert!(
        new_order.contains(r#"select='com.acme.mapper.UserMapper.loadById'"#),
        "a single-quoted cross-mapper reference is a reference too:\n{new_order}"
    );
    assert_eq!(new_order.matches("findById").count(), 0, "{new_order}");
}

#[test]
fn providers_rename_leaves_another_mappers_bare_select_alone() {
    let _guard = serial();
    let _host = install_cross(XML, CROSS_MAPPER_BARE_XML);

    let document = java_doc();
    let mut plugin = Main;
    let edits = plugin
        .rename(&document, at(&document, "findById(Long"), "loadById")
        .expect("renaming a mapper method applies");

    // Zero edits for that file: a bare `select="findById"` there names
    // OrderMapper's own statement, and `com.acme.OtherMapper.findById` names a
    // third mapper's. Neither is ours.
    assert!(
        maybe_edits_for(&edits, CROSS_MAPPER_PATH).is_empty(),
        "the other mapper must keep both references: {:?}",
        edits
            .iter()
            .map(|(path, e)| (path.as_str(), e.len()))
            .collect::<Vec<_>>()
    );
    let new_order = apply(
        CROSS_MAPPER_BARE_XML,
        maybe_edits_for(&edits, CROSS_MAPPER_PATH),
    );
    assert_eq!(
        new_order, CROSS_MAPPER_BARE_XML,
        "the other mapper is byte-for-byte unchanged"
    );
    // The rename itself still applied on the declaring side.
    let new_user = apply(XML, edits_for(&edits, XML_PATH));
    assert!(
        new_user.contains(r#"<select id="loadById" resultMap="BaseMap">"#),
        "{new_user}"
    );
}

#[test]
fn providers_rename_skips_a_cross_mapper_file_it_cannot_read() {
    let _guard = serial();
    let host = MockHost::install();
    host.add_file(XML_PATH, XML);
    host.add_file(JAVA_PATH, JAVA);
    clear_indexes();
    index_source(XML_PATH, XML);
    index_source(JAVA_PATH, JAVA);
    // Indexed but not readable: the host feed saw it, the project will not hand
    // it over (deleted between the two, a file outside this root). One stale
    // file must not block a rename that is correct for everything else.
    index_source(CROSS_MAPPER_PATH, CROSS_MAPPER_XML);

    let document = java_doc();
    let mut plugin = Main;
    let edits = plugin
        .rename(&document, at(&document, "findById(Long"), "loadById")
        .expect("an unreadable third file does not refuse the rename");

    let new_user = apply(XML, edits_for(&edits, XML_PATH));
    assert!(
        new_user.contains(r#"<select id="loadById" resultMap="BaseMap">"#),
        "{new_user}"
    );
    assert!(
        maybe_edits_for(&edits, CROSS_MAPPER_PATH).is_empty(),
        "an unreadable file contributes no edit"
    );
}

#[test]
fn providers_prepare_rename_offers_the_symbol_range_and_placeholder() {
    let _guard = serial();
    let _host = install_host();
    index_fixture();

    let document = java_doc();
    let mut plugin = Main;
    let prepared = plugin
        .prepare_rename(&document, at(&document, "findById(Long"))
        .expect("the caret is on a mapper method");
    assert_eq!(prepared.placeholder.as_deref(), Some("findById"));
    let offset = text::offset(&document.text, prepared.range.start).unwrap();
    assert_eq!(
        &document.text[offset..offset + "findById".len()],
        "findById"
    );

    // Not on a symbol: a plain SQL word inside the statement body.
    let xml = xml_doc();
    let inside = at(&xml, "from t_user");
    assert!(
        plugin.prepare_rename(&xml, inside).is_none(),
        "the SQL body is not a rename target"
    );
}

// --- refusals: refuse, do not guess ------------------------------------------

/// The new method name collides with an existing statement id in the namespace
/// → refuse, and the two files are left exactly as they were (an `Err` means the
/// host applies no edit).
#[test]
fn providers_rename_refuses_when_the_new_id_already_exists() {
    let _guard = serial();
    let host = install_host();
    let xml = XML.replace(
        r#"<update id="touch">"#,
        r#"<select id="findByCode">select 1</select>
  <update id="touch">"#,
    );
    host.add_file(XML_PATH, &xml);
    clear_indexes();
    index_source(XML_PATH, &xml);
    index_source(JAVA_PATH, JAVA);

    // Rename the *method*: the XML half would produce a second
    // `<select id="findByCode">`, which MyBatis refuses at startup.
    let document = java_doc();
    let mut plugin = Main;
    let err = plugin
        .rename(&document, at(&document, "findById(Long"), "findByCode")
        .expect_err("a colliding id must be refused");
    let message = format!("{err}");
    assert!(
        message.contains("findByCode"),
        "the reason names the colliding id: {message}"
    );

    // Unchanged: a refused rename writes nothing.
    let read_back = host
        .invocation()
        .project()
        .unwrap()
        .read_file(XML_PATH)
        .unwrap();
    assert_eq!(read_back, xml, "a refused rename writes nothing");
    assert!(
        document.text.contains("findById(Long id);"),
        "the in-flight document is untouched"
    );
}

/// The mapper XML lives in a different project root than the interface → refuse.
#[test]
fn providers_rename_refuses_across_project_roots() {
    let _guard = serial();
    let host = MockHost::install();
    host.add_project("/other");
    host.add_file(JAVA_PATH, JAVA);
    const OTHER_XML: &str = "/other/src/main/resources/mapper/UserMapper.xml";
    host.add_file(OTHER_XML, XML);

    clear_indexes();
    index_source(OTHER_XML, XML);
    index_source(JAVA_PATH, JAVA);

    let document = java_doc();
    let mut plugin = Main;
    let err = plugin
        .rename(&document, at(&document, "findById(Long"), "findByIdNew")
        .expect_err("a cross-root rename must be refused");
    let message = format!("{err}");
    assert!(
        message.contains("/other/"),
        "the reason names the file outside the root: {message}"
    );
}

/// The document being renamed is a read-only virtual document (`jar://`) → refuse
/// before anything is read from a project.
#[test]
fn providers_rename_refuses_a_read_only_document() {
    let _guard = serial();
    let _host = install_host();
    index_fixture();

    let document = Document {
        path: "jar://repo/com/acme/mapper/UserMapper.xml".into(),
        language: "xml".into(),
        version: 1,
        text: XML.into(),
    };
    let mut plugin = Main;
    let err = plugin
        .rename(&document, at(&document, r#""findById""#), "findByIdNew")
        .expect_err("a read-only document must be refused");
    let message = format!("{err}");
    assert!(
        message.contains("jar://"),
        "the reason names the document: {message}"
    );
}

/// The file the rename would edit cannot be read (its current bytes are unknown)
/// → refuse rather than compute ranges against text we cannot see.
#[test]
fn providers_rename_refuses_when_the_target_file_cannot_be_read() {
    let _guard = serial();
    let host = MockHost::install();
    // The index is fed (as the host's change feed does) but `read_file` will fail
    // because the mock holds no such file.
    host.add_file(JAVA_PATH, JAVA);
    clear_indexes();
    index_source(XML_PATH, XML);
    index_source(JAVA_PATH, JAVA);

    let document = java_doc();
    let mut plugin = Main;
    let err = plugin
        .rename(&document, at(&document, "findById(Long"), "findByIdNew")
        .expect_err("an unreadable counterpart must be refused");
    assert!(
        format!("{err}").contains(XML_PATH),
        "the reason names the unreadable file: {err}"
    );
}

/// A new name that is not a Java identifier is refused before any lookup.
#[test]
fn providers_rename_refuses_an_invalid_new_name() {
    let _guard = serial();
    let _host = install_host();
    index_fixture();

    let document = java_doc();
    let mut plugin = Main;
    for bad in ["", "1bad", "two words", "a-b", "find By"] {
        let err = plugin
            .rename(&document, at(&document, "findById(Long"), bad)
            .expect_err("an invalid identifier is refused");
        assert!(
            matches!(err, openidea_plugin::Error::Invalid(_)),
            "{bad:?} → {err:?}"
        );
    }
}

/// A caret that is not on a renamable symbol is refused, not guessed.
#[test]
fn providers_rename_refuses_when_the_caret_is_not_on_a_symbol() {
    let _guard = serial();
    let _host = install_host();
    index_fixture();

    let document = xml_doc();
    let mut plugin = Main;
    let err = plugin
        .rename(&document, at(&document, "from t_user"), "whatever")
        .expect_err("the SQL body is not a target");
    assert!(matches!(err, openidea_plugin::Error::Invalid(_)), "{err:?}");
}

/// Sanity: the fixture itself parses into the statements the tests rename.
#[test]
fn providers_rename_fixture_indexes_the_expected_statements() {
    let _guard = serial();
    index_fixture();
    let stats = indexer::index_stats();
    assert_eq!(stats.xml_statements, 2, "findById and touch");
    assert_eq!(stats.java_methods, 2, "findById and touch");
}

// --- the cross-mapper scan cap: refuse a truncated scan, never a partial edit -
//
// openidea-plugins#537, third review. The cross-mapper pass reads at most
// `MAX_CROSS_NAMESPACE_FILES` (256) other-namespace mappers. The maintainer's
// reproduction pads the project with 256 irrelevant other mappers and puts the
// one that carries the fully qualified reference **last** in sort order, so the
// cap cuts exactly that file. The old code truncated the list, renamed anyway,
// and left the reference on the old id — `BindingException: Invalid bound
// statement` at runtime. Now a truncated scan refuses the whole rename before
// any edit is produced.

/// The referencing mapper's path. `ZOrder…` sorts after every `A*` path, so it
/// is the last file and therefore the one a truncating cap cuts off.
const Z_ORDER_PATH: &str = "/project/src/main/resources/mapper/ZOrderMapper.xml";

/// One irrelevant other-namespace mapper: it never names `UserMapper.findById`.
fn irrelevant_mapper(n: usize) -> String {
    format!(
        "<mapper namespace=\"com.acme.mapper.A{n:03}\"><select id=\"x{n}\">select 1</select></mapper>"
    )
}

/// One other-namespace mapper that runs `UserMapper.findById` by its fully
/// qualified name through an `<association select=…>`.
fn referencing_mapper(namespace: &str) -> String {
    format!(
        "<mapper namespace=\"{namespace}\"><resultMap id=\"R\"><association property=\"u\" column=\"user_id\" select=\"com.acme.mapper.UserMapper.findById\"/></resultMap><select id=\"findOrders\" resultMap=\"R\">select 2</select></mapper>"
    )
}

/// Installs and indexes the fixture plus each `(path, text)` other mapper, the
/// way the host's document feed leaves them.
fn install_many_others(others: &[(String, String)]) -> MockHost {
    let host = MockHost::install();
    host.add_file(XML_PATH, XML);
    host.add_file(JAVA_PATH, JAVA);
    clear_indexes();
    index_source(XML_PATH, XML);
    index_source(JAVA_PATH, JAVA);
    for (path, text) in others {
        host.add_file(path, text);
        index_source(path, text);
    }
    host
}

/// `count` irrelevant other-namespace mappers at `A000Mapper.xml` … plus the one
/// referencing mapper at `ZOrderMapper.xml` (last in sort order).
fn many_others(count: usize) -> Vec<(String, String)> {
    let mut others: Vec<(String, String)> = (0..count)
        .map(|n| {
            (
                format!("/project/src/main/resources/mapper/A{n:03}Mapper.xml"),
                irrelevant_mapper(n),
            )
        })
        .collect();
    others.push((
        Z_ORDER_PATH.to_owned(),
        referencing_mapper("com.acme.mapper.ZOrder"),
    ));
    others
}

/// The maintainer's reproduction: 257 other-namespace mappers (256 irrelevant +
/// the referencing one, sorted last) exceed the 256 cap. Both entry points must
/// refuse, and no edit may reach the host.
#[test]
fn providers_rename_refuses_when_the_cross_mapper_scan_hits_the_cap() {
    let _guard = serial();
    // 256 irrelevant A-files + 1 referencing ZOrder = 257 other mappers; the
    // referencing file sorts last, so it is the one the cap would have cut.
    let _host = install_many_others(&many_others(256));

    let document = java_doc();
    let mut plugin = Main;
    // The editing path has no error channel (`Option`): a rename that `rename`
    // would refuse is not offered at all.
    assert!(
        plugin
            .prepare_rename(&document, at(&document, "findById(Long"))
            .is_none(),
        "prepare_rename must not offer a rename whose cross-mapper scan is truncated"
    );
    // `rename` refuses with the real count and the cap, and produces zero edits.
    match plugin.rename(&document, at(&document, "findById(Long"), "loadById") {
        Ok(edits) => panic!("a truncated scan must produce zero edits, got {edits:?}"),
        Err(err) => {
            let message = format!("{err}");
            assert!(
                message.contains("257"),
                "the reason carries the real count: {message}"
            );
            assert!(
                message.contains("256"),
                "the reason carries the cap: {message}"
            );
            assert!(
                matches!(err, openidea_plugin::Error::Invalid(_)),
                "a refusal is an Error::Invalid: {err:?}"
            );
        }
    }
}

/// The boundary: exactly 256 other-namespace mappers (the referencing one still
/// last) is at the cap, not over it — the scan is complete and the reference
/// follows the rename.
#[test]
fn providers_rename_scans_up_to_the_cap_and_still_applies() {
    let _guard = serial();
    // 255 irrelevant A-files + 1 referencing ZOrder = exactly 256.
    let _host = install_many_others(&many_others(255));

    let document = java_doc();
    let mut plugin = Main;
    // A scan that fits under the cap is still offered…
    assert!(
        plugin
            .prepare_rename(&document, at(&document, "findById(Long"))
            .is_some(),
        "a scan at the cap is not truncated, so the rename is offered"
    );
    // …and applies.
    let edits = plugin
        .rename(&document, at(&document, "findById(Long"), "loadById")
        .expect("exactly at the cap the rename applies");

    // The referencing mapper (last in sort order, within the cap) was read and
    // its fully qualified reference follows.
    let new_order = apply(
        &referencing_mapper("com.acme.mapper.ZOrder"),
        edits_for(&edits, Z_ORDER_PATH),
    );
    assert!(
        new_order.contains(r#"select="com.acme.mapper.UserMapper.loadById""#),
        "the last-in-order referencing mapper is scanned at the cap:\n{new_order}"
    );
    assert_eq!(
        new_order.matches("findById").count(),
        0,
        "no reference to the old id is left:\n{new_order}"
    );

    // The declaring side moved too.
    let new_user = apply(XML, edits_for(&edits, XML_PATH));
    assert!(
        new_user.contains(r#"<select id="loadById" resultMap="BaseMap">"#),
        "{new_user}"
    );
}

/// Our own namespace's XML files are the caller's business, not the
/// cross-namespace pass's. A pile of them (300, well over the cap) must not count
/// against the limit, so the one other-namespace reference still applies.
#[test]
fn providers_rename_does_not_count_own_namespace_files_against_the_cap() {
    let _guard = serial();
    let host = MockHost::install();
    host.add_file(XML_PATH, XML);
    host.add_file(JAVA_PATH, JAVA);
    clear_indexes();
    index_source(XML_PATH, XML);
    index_source(JAVA_PATH, JAVA);
    // 300 sibling XMLs of *our own* namespace: if they counted, the scan would
    // already be over the 256 cap and the rename would be refused.
    for n in 0..300 {
        let path = format!("/project/src/main/resources/mapper/UserExtra{n:03}.xml");
        let text = format!(
            "<mapper namespace=\"com.acme.mapper.UserMapper\"><select id=\"x{n}\">select 1</select></mapper>"
        );
        host.add_file(&path, &text);
        index_source(&path, &text);
    }
    // The only other-namespace file, and it references ours.
    host.add_file(Z_ORDER_PATH, &referencing_mapper("com.acme.mapper.ZOrder"));
    index_source(Z_ORDER_PATH, &referencing_mapper("com.acme.mapper.ZOrder"));

    let document = java_doc();
    let mut plugin = Main;
    let edits = plugin
        .rename(&document, at(&document, "findById(Long"), "loadById")
        .expect("own-namespace files do not count against the cross-namespace cap");
    let new_order = apply(
        &referencing_mapper("com.acme.mapper.ZOrder"),
        edits_for(&edits, Z_ORDER_PATH),
    );
    assert!(
        new_order.contains(r#"select="com.acme.mapper.UserMapper.loadById""#),
        "the one other-namespace reference follows:\n{new_order}"
    );
}
