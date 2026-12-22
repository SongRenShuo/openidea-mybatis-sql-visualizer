//! SQL injections inside mapper XML (T3-3, A-41).
//!
//! Two kinds of range become an injection whose language is
//! `injections.language` (default `"sql"`):
//!
//! * **SQL text nodes** of a `<select|insert|update|delete>` / `<sql>` /
//!   `<selectKey>` element (and the iBatis 2 rows) — `providers::sqltext`
//!   decides which;
//! * **the attribute values a mapper writes an expression in** — `test="…"`,
//!   `collection="…"`, `<bind value="…">` and the `<foreach>` list attributes.
//!   The list is the reference's own whitelist
//!   (`ui/inject/XmlSynHiGate.kt:360` `ATTRIBUTE_WHITELIST`), so the two
//!   editions colour the same attributes and nothing else: `id="…"`,
//!   `resultMap="…"`, `namespace="…"` stay plain XML attributes.
//!
//! A-41: before this, only the text nodes were injected, so
//! `<if test="status != null">` looked exactly like any other XML attribute —
//! the dynamic conditions, which is where a mapper's logic lives, were the one
//! part of the file with no colour at all.
//!
//! Ranges are trimmed to the content so the host colours text, not indentation
//! or quotes, and an attribute value over [`MAX_ATTRIBUTE_VALUE`] is skipped:
//! the reference caps it at the same 4 KiB, because an injected value is handed
//! to a grammar and a generated statement in an attribute is not an expression
//! anybody reads.
//!
//! On by default (`injections.enabled = true`); turn it off when the host's own
//! into MyBatis XML (PR #3641). Running both paints every statement twice.

use openidea_plugin::language_features::{Document, Injection, Injections};

pub const SETTING: &str = "injections.enabled";

/// `injections.language`: the language id an injected range declares.
pub const LANGUAGE_SETTING: &str = "injections.language";

/// The documented language id, used when the key is unset, blank or not a
/// string (a blank id would leave the range with no grammar at all).
const DEFAULT_LANGUAGE: &str = "sql";

/// The attributes whose **value** is injected (A-41).
///
/// The reference's list, in the same order (`XmlSynHiGate.kt:360`): the OGNL
/// expressions (`test`, `<bind value>`) and the `<foreach>` / `<trim>` list
/// fragments. `id`, `namespace`, `resultMap`, `resultType`, `parameterType`,
/// `jdbcType` and every other plain attribute are **not** here on purpose —
/// they are names, not SQL.
pub const ATTRIBUTE_WHITELIST: [&str; 11] = [
    "test",
    "value",
    "collection",
    "item",
    "index",
    "open",
    "close",
    "separator",
    "prefix",
    "prefixOverrides",
    "suffixOverrides",
];

/// The reference's cap on one injected attribute value (bytes).
pub const MAX_ATTRIBUTE_VALUE: usize = 4096;

/// The language id the injected ranges carry, read once per document.
fn language() -> String {
    let stored = crate::settings::get_string(LANGUAGE_SETTING, DEFAULT_LANGUAGE);
    let trimmed = stored.trim();
    if trimmed.is_empty() {
        DEFAULT_LANGUAGE.to_string()
    } else {
        trimmed.to_string()
    }
}

impl Injections for crate::Main {
    fn injections(&mut self, doc: &Document) -> Vec<Injection> {
        if !super::setting_on(SETTING) || !super::is_xml(&doc.path) {
            return Vec::new();
        }
        sql_injections(&doc.text)
    }
}

/// Every injected range of a mapper XML document, in document order: the SQL
/// text nodes first, then the expression-bearing attribute values.
pub fn sql_injections(text: &str) -> Vec<Injection> {
    let mut positions = crate::indexer::scan::Positions::new(text);
    // Read once per document: the id is the same for every range in it.
    let language = language();
    let mut out = Vec::new();
    for region in super::sqltext::regions(text) {
        // Fragments and statements alike: both are SQL text.
        for (start, end) in region.spans {
            let range = positions.range(start, end);
            out.push(Injection {
                range,
                language: language.clone(),
            });
        }
    }
    out.extend(attribute_injections(text, &language, &mut positions));
    // One list in document order: a caller that walks it walks the file.
    out.sort_by_key(|injection| (injection.range.start.line, injection.range.start.character));
    out
}

/// The injected attribute values (A-41).
///
/// Only a `<mapper>` / `<sqlMap>`-rooted document: the same two roots
/// `providers::sqltext` reads, so a `pom.xml` with a `prefix="…"` attribute is
/// left alone.
fn attribute_injections(
    text: &str,
    language: &str,
    positions: &mut crate::indexer::scan::Positions,
) -> Vec<Injection> {
    let elements = crate::indexer::scan::elements(text);
    let Some(root) = elements.iter().position(|element| element.parent.is_none()) else {
        return Vec::new();
    };
    if !matches!(elements[root].name, "mapper" | "sqlMap") {
        return Vec::new();
    }
    let mut out = Vec::new();
    for (index, element) in elements.iter().enumerate() {
        if index == root {
            continue;
        }
        for attr in &element.attrs {
            if !ATTRIBUTE_WHITELIST.contains(&attr.name) {
                continue;
            }
            if attr.value.len() > MAX_ATTRIBUTE_VALUE || attr.value.trim().is_empty() {
                continue;
            }
            let (start, end) =
                crate::indexer::scan::trim_span(text, attr.value_start, attr.value_end);
            if start >= end {
                continue;
            }
            out.push(Injection {
                range: positions.range(start, end),
                language: language.to_string(),
            });
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use openidea_plugin::mock::MockHost;
    use openidea_plugin::providers::Document;

    const XML: &str = r#"<mapper namespace="com.acme.UserMapper">
  <sql id="cols">id, name</sql>
  <select id="findById" test="a &gt; b">
    select <include refid="cols"/>
    from t_user
    <where>
      <if test="id != null">and id = #{id}</if>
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

    fn texts<'a>(text: &'a str, injections: &[Injection]) -> Vec<&'a str> {
        injections
            .iter()
            .map(|i| {
                let start = byte(text, i.range.start);
                let end = byte(text, i.range.end);
                &text[start..end]
            })
            .collect()
    }

    fn byte(text: &str, at: openidea_plugin::Position) -> usize {
        openidea_plugin::text::offset(text, at).unwrap()
    }

    #[test]
    fn every_sql_text_node_is_injected_and_nothing_else() {
        // The language id is a setting, so these calls need a host.
        let _host = MockHost::install();
        let injections = sql_injections(XML);
        assert!(injections.iter().all(|i| i.language == "sql"));
        let found = texts(XML, &injections);
        assert!(found.contains(&"id, name"));
        assert!(found.contains(&"select"));
        assert!(found.contains(&"from t_user"));
        assert!(found.contains(&"and id = #{id}"));
        // A-41: the expression-bearing attribute values are injected too — the
        // two `test` attributes of this document, and nothing else.
        assert!(found.contains(&"a &gt; b"), "{found:?}");
        assert!(found.contains(&"id != null"), "{found:?}");
        // `refid`, `id` and `namespace` are names, not expressions: they stay
        // plain XML attributes.
        assert!(
            !found
                .iter()
                .any(|t| t.contains("refid") || t.contains("cols")),
            "{found:?}"
        );
        assert!(!found.contains(&"com.acme.UserMapper"), "{found:?}");
        // Ranges are trimmed: no leading newline/indent inside them.
        assert!(found.iter().all(|t| t.trim() == *t));
        assert_eq!(injections.len(), found.len());
    }

    /// A-41: the whitelist is the reference's, and it is a whitelist — a
    /// `<bind>` value is injected, a `resultMap` name is not.
    #[test]
    fn only_the_expression_attributes_are_injected() {
        let _host = MockHost::install();
        let xml = r#"<mapper namespace="n">
  <select id="a" resultMap="rm" resultType="com.acme.User">
    select id from t
    <bind name="pattern" value="'%' + name + '%'"/>
    <if test="name != null">and name like #{pattern}</if>
  </select>
</mapper>"#;
        let found = texts(xml, &sql_injections(xml));
        assert!(found.contains(&"'%' + name + '%'"), "{found:?}");
        assert!(found.contains(&"name != null"), "{found:?}");
        assert!(!found.contains(&"rm"), "{found:?}");
        assert!(!found.contains(&"com.acme.User"), "{found:?}");
        assert!(
            !found.contains(&"a"),
            "the statement id is not injected: {found:?}"
        );
    }

    /// The reference's 4 KiB cap, and a blank value costs nothing.
    #[test]
    fn an_oversize_or_blank_attribute_value_is_skipped() {
        let _host = MockHost::install();
        let long = "x".repeat(MAX_ATTRIBUTE_VALUE + 1);
        let xml = format!(
            "<mapper namespace=\"n\"><select id=\"a\">select 1<if test=\"{long}\">x</if><if test=\"  \">y</if></select></mapper>"
        );
        let found = texts(&xml, &sql_injections(&xml));
        assert!(
            !found.iter().any(|text| text.len() > 64),
            "the oversize value is not injected: {:?}",
            found.iter().map(|t| t.len()).collect::<Vec<_>>()
        );
        assert!(!found.iter().any(|text| text.trim().is_empty()));
    }

    #[test]
    fn cdata_is_sql_text() {
        let _host = MockHost::install();
        let xml = "<mapper namespace=\"n\"><select id=\"a\"><![CDATA[select 1 from dual]]></select></mapper>";
        let found = texts(xml, &sql_injections(xml));
        assert_eq!(found, vec!["select 1 from dual"]);
    }

    #[test]
    fn ranges_are_utf16() {
        let _host = MockHost::install();
        let xml = "<mapper namespace=\"n\"><select id=\"a\">select '😀'</select></mapper>";
        let injections = sql_injections(xml);
        assert_eq!(injections.len(), 1);
        let width = injections[0].range.end.character - injections[0].range.start.character;
        assert_eq!(width, "select '😀'".encode_utf16().count() as u32);
        // The row is one line, starting at column 0 for the `<mapper` text.
        assert_eq!(injections[0].range.start.line, 0);
    }

    #[test]
    fn the_setting_gates_the_trait_impl() {
        // Nothing stored: the schema default (`injections.enabled = true`).
        // Four SQL text nodes plus the two `test` attribute values (A-41).
        let _host = MockHost::install();
        let mut plugin = crate::Main;
        assert_eq!(Injections::injections(&mut plugin, &doc(XML)).len(), 6);

        // An explicit `false` wins over the default.
        let host = MockHost::install();
        host.set_setting(SETTING, "false");
        let mut plugin = crate::Main;
        assert!(Injections::injections(&mut plugin, &doc(XML)).is_empty());

        let host = MockHost::install();
        host.set_setting(SETTING, "true");
        let mut plugin = crate::Main;
        assert_eq!(Injections::injections(&mut plugin, &doc(XML)).len(), 6);
        let java = Document {
            path: "/p/M.java".into(),
            language: "java".into(),
            version: 1,
            text: "interface M { @Select(\"select 1\") int a(); }".into(),
        };
        assert!(Injections::injections(&mut plugin, &java).is_empty());
    }

    #[test]
    fn injections_language_comes_from_the_setting() {
        // Untouched: the schema default, `sql`.
        let _host = MockHost::install();
        assert!(sql_injections(XML).iter().all(|i| i.language == "sql"));

        // A chosen grammar id reaches every range.
        let host = MockHost::install();
        host.set_setting(LANGUAGE_SETTING, "\"mysql\"");
        let injections = sql_injections(XML);
        assert!(!injections.is_empty());
        assert!(
            injections.iter().all(|i| i.language == "mysql"),
            "every range carries the configured id: {injections:?}"
        );

        // A blank id is no grammar at all, so the documented default stands.
        host.set_setting(LANGUAGE_SETTING, "\"   \"");
        assert!(sql_injections(XML).iter().all(|i| i.language == "sql"));
    }

    #[test]
    fn a_non_mapper_xml_injects_nothing() {
        let _host = MockHost::install();
        assert!(sql_injections("<beans><select id=\"x\">select 1</select></beans>").is_empty());
    }
}
