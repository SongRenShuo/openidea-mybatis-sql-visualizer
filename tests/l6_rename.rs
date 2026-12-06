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
