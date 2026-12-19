//! Fold regions for mapper statements (A-12, the `folding` provider kind).
//!
//! The reference's `SqlMapperFoldingBuilder` folds the statement tags of a
//! mapper XML and `<sql id="…">` fragments so a long mapper can be collapsed.
//! Its own note says the platform already folds XML tags — the value it adds is
//! the **placeholder text** (`select#findById`), which tells a collapsed
//! statement apart at a glance.
//!
//! ## What this port can and cannot say
//!
//! `[[contributes.providers]] kinds = ["folding"]` returns
//! `openidea_plugin::language_features::FoldRange`, and the WIT record behind it
//! (`wit/language-features.wit:56`) carries **three** fields: `start-line`,
//! `end-line`, `kind`. There is no placeholder field, and `kind` is a closed
//! vocabulary (`region` / `comment` / `imports`; anything else becomes a
//! region). So the fold regions can be declared and the `select#id` placeholder
//! **cannot**: the host draws whatever it draws for a region. That gap is
//! registered in `docs/registration/L-G-trigger-nav-docs.md` §C2 rather than
//! papered over.
//!
//! ## What is folded
//!
//! Exactly what the reference folds, and nothing else:
//!
//! * the statement tags (`select` / `insert` / `update` / `delete`), `<sql>`
//!   fragments **with an id**, and iBatis 2's `<statement>` / `<procedure>`;
//! * only when the element spans more than one line — a one-line statement has
//!   nothing to fold;
//! * only inside a `<mapper>` or `<sqlMap>` root: the same two roots
//!   `providers::sqltext` reads, so a `pom.xml` folds nothing here (the host's
//!   own XML folding still applies to it).
//!
//! ## Cost
//!
//! One `scan::elements` pass over the document and one line table. The host
//! merges these with tree-sitter's folds and dedupes by start/end lines, so a
//! region that duplicates a tree-sitter fold costs a comparison, not a bug.

use openidea_plugin::language_features::{Document, FoldRange};

/// The provider kind this module answers.
pub const KIND: &str = "folding";

/// The language the kind is declared for.
pub const LANGUAGE: &str = "xml";

/// The only fold kind the SDK's closed vocabulary offers for a tag.
const FOLD_KIND: &str = "region";

/// The tags folded: the four statements, `<sql>` (when it carries an id) and the
/// two iBatis 2 statement rows.
const FOLD_TAGS: [&str; 6] = [
    "select",
    "insert",
    "update",
    "delete",
    "statement",
    "procedure",
];

/// Fold regions of a mapper XML document, in document order.
///
/// A document that is not `<mapper>` / `<sqlMap>`-rooted yields nothing.
pub fn folding_in(doc: &Document) -> Vec<FoldRange> {
    if !super::is_xml(&doc.path) && doc.language != LANGUAGE {
        return Vec::new();
    }
    fold_ranges(&doc.text)
}

/// The pure part, so the unit tests need no host.
pub fn fold_ranges(text: &str) -> Vec<FoldRange> {
    // Cheap prefilter: no statement root, no fold — and no scan of the line
    // table either.
    if !text.contains("<mapper") && !text.contains("<sqlMap") {
        return Vec::new();
    }
    let elements = crate::indexer::scan::elements(text);
    let Some(root) = elements.iter().position(|element| element.parent.is_none()) else {
        return Vec::new();
    };
    if !matches!(elements[root].name, "mapper" | "sqlMap") {
        return Vec::new();
    }
    let lines = LineTable::new(text);
    let mut out = Vec::new();
    for element in &elements {
        if element.parent != Some(root) {
            continue;
        }
        let foldable = FOLD_TAGS.contains(&element.name)
            || (element.name == "sql"
                && element
                    .attr("id")
                    .is_some_and(|attr| !attr.value.trim().is_empty()));
        if !foldable {
            continue;
        }
        // The region runs from the start tag's `<` to the end tag's `>`; a
        // self-closing tag has no end and nothing to fold.
        if element.self_closing {
            continue;
        }
        let start_line = lines.line_of(element.start);
        let end_line = lines.line_of(element.end.saturating_sub(1));
        if end_line <= start_line {
            continue;
        }
        out.push(FoldRange {
            start_line,
            end_line,
            kind: FOLD_KIND.to_string(),
        });
    }
    out
}

/// Byte offset → 0-based line, by bisection over the line starts.
struct LineTable {
    starts: Vec<usize>,
}

impl LineTable {
    fn new(text: &str) -> Self {
        let mut starts = vec![0usize];
        starts.extend(text.match_indices('\n').map(|(at, _)| at + 1));
        Self { starts }
    }

    fn line_of(&self, offset: usize) -> u32 {
        // `partition_point` answers how many line starts are ≤ `offset`, which
        // is the 0-based line number.
        self.starts
            .partition_point(|start| *start <= offset)
            .saturating_sub(1) as u32
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const XML: &str = "<mapper namespace=\"n\">\n\
  <select id=\"findById\">\n\
    select id, name\n\
    from t_user\n\
  </select>\n\
  <update id=\"touch\">update t_user set n = 1</update>\n\
  <sql id=\"cols\">\n\
    id, name\n\
  </sql>\n\
  <sql>\n\
    no id, no fold\n\
  </sql>\n\
</mapper>";

    #[test]
    fn multi_line_statements_and_sql_fragments_fold() {
        let folds = fold_ranges(XML);
        let spans: Vec<(u32, u32)> = folds
            .iter()
            .map(|fold| (fold.start_line, fold.end_line))
            .collect();
        // `<select id="findById">` is lines 1..4, the `<sql id="cols">` is 6..8.
        assert_eq!(spans, vec![(1, 4), (6, 8)]);
        assert!(folds.iter().all(|fold| fold.kind == "region"));
    }

    #[test]
    fn a_one_line_statement_has_nothing_to_fold() {
        let folds = fold_ranges(XML);
        assert!(
            !folds.iter().any(|fold| fold.start_line == 5),
            "the one-line `<update>` is not a fold region: {folds:?}"
        );
    }

    #[test]
    fn a_sql_fragment_without_an_id_is_not_folded() {
        let folds = fold_ranges(XML);
        assert!(
            !folds.iter().any(|fold| fold.start_line == 9),
            "`<sql>` with no id is not a named statement: {folds:?}"
        );
    }

    #[test]
    fn a_plain_xml_document_folds_nothing() {
        assert!(fold_ranges("<beans>\n  <bean id=\"a\">\n    x\n  </bean>\n</beans>").is_empty());
    }

    #[test]
    fn an_ibatis_sqlmap_folds_its_statement_rows() {
        let text = "<sqlMap namespace=\"User\">\n\
  <statement id=\"any\">\n\
    select 1\n\
  </statement>\n\
</sqlMap>";
        let folds = fold_ranges(text);
        assert_eq!(
            folds
                .iter()
                .map(|fold| (fold.start_line, fold.end_line))
                .collect::<Vec<_>>(),
            vec![(1, 3)]
        );
    }

    #[test]
    fn the_trait_impl_answers_for_xml_only() {
        use openidea_plugin::language_features::LanguageFeatures;
        let mut plugin = crate::Main;
        let xml = Document {
            path: "/p/UserMapper.xml".into(),
            language: "xml".into(),
            version: 1,
            text: XML.into(),
        };
        assert_eq!(LanguageFeatures::folding(&mut plugin, &xml).len(), 2);
        let java = Document {
            path: "/p/M.java".into(),
            language: "java".into(),
            version: 1,
            text: XML.into(),
        };
        assert!(LanguageFeatures::folding(&mut plugin, &java).is_empty());
    }
}
