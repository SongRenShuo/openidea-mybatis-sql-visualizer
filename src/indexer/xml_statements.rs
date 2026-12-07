//! `namespace` + statement id → the mapper XML file and line that declares it.
//!
//! "Jump to Mapper XML" needs a location, and [`JavaMethodIndex`](super::JavaMethodIndex)
//! only answers Java methods: `resolve_statement` maps a statement id to the
//! interface method, which is a different place. [`MapperGraph`](super::MapperGraph)
//! does answer XML ranges, but it rebuilds every document's edges on each
//! lookup, which is too much for a per-row query on the panel's push path.
//!
//! This is the small index that asks the one question the panel asks:
//! `(namespace, id)` → `(file, line)`. It reads the same text-only
//! [`index_xml`](super::index_xml) facts the document indexer already builds and
//! stores four fields per statement, so a 4k-file mapper tree costs a few
//! hundred kilobytes, not a graph.
//!
//! Namespace matching follows the Java side's rule (`class_matches`): written
//! exactly, or segment-wise from the right with Spring's single-letter
//! shortening (`c.e.m.mapper.UserMapper`). An ambiguous answer is `None` — the
//! panel never picks one of several.

use std::collections::{HashMap, HashSet};

use super::XmlFacts;
use super::java_methods::dotted_suffix_matches;
use super::xml::index_xml;

/// Files refused by the cap or by an excluded path. 95 mapper files were
/// skipped at the previous 4096 cap on a 21-module demo project whose whole
/// indexing cost stayed under 2 s, so the cap now covers repositories that size.
const MAX_FILES: usize = 12000;

/// One statement element, as the XML states it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct XmlStatementLocation {
    /// Path exactly as the host handed it in.
    pub file: String,
    /// The file's `<mapper namespace>`, verbatim.
    pub namespace: String,
    /// `<select|insert|update|delete id="…">`.
    pub id: String,
    /// 0-based line of the `id` attribute.
    pub line: u32,
    /// UTF-16 column of the `id` value, so the caret lands on the id.
    pub character: u32,
}

impl XmlStatementLocation {
    /// 1-based line, for anything a human reads (`UserMapper.xml:42`).
    pub fn display_line(&self) -> u32 {
        self.line + 1
    }
}

/// Statement declarations of one project's mapper XML.
#[derive(Debug, Clone, Default)]
pub struct XmlStatementIndex {
    /// `id` → slots. The namespace is compared afterwards, so a lookup costs
    /// "statements with this id", not "every statement in the project".
    by_id: HashMap<String, Vec<usize>>,
    statements: Vec<Option<XmlStatementLocation>>,
    files: HashMap<String, Vec<usize>>,
    /// `namespace` → the files that declare it, statements or not. A mapper
    /// interface's jump to its XML needs the file even when the file holds no
    /// statement yet (T-D308 §1.C).
    namespaces: HashMap<String, Vec<String>>,
    /// The paths that declare a `<mapper namespace>`: the Project tool window
    /// pane groups exactly these (a `pom.xml` or a log config in the same folder
    /// is not one), and a project-wide scan of `namespaces` per child would be
    /// O(#namespaces) on every directory the pane paints.
    mappers: HashSet<String>,
    skipped: usize,
}

impl XmlStatementIndex {
    pub fn new() -> Self {
        Self::default()
    }

    /// Live statement declarations (removed files' slots are dropped at reload).
    pub fn len(&self) -> usize {
        self.statements.len()
    }

    pub fn is_empty(&self) -> bool {
        self.statements.is_empty()
    }

    /// Files currently contributing.
    pub fn file_count(&self) -> usize {
        self.files.len()
    }

    /// Files refused: over the cap, in an excluded directory, or a duplicate
    /// path over budget.
    pub fn skipped_files(&self) -> usize {
        self.skipped
    }

    /// True when `path` declares a `<mapper namespace>` (statements or not).
    ///
    /// The Project tool window pane ([`crate::providers::project_pane`]) asks
    /// this per XML child, so it is a set lookup rather than a scan of every
    /// namespace the project has.
    pub fn is_mapper_file(&self, path: &str) -> bool {
        self.mappers.contains(path)
    }

    /// True once [`MAX_FILES`] files contribute, so a new path would be refused.
    ///
    /// The project-tree warm-up ([`super::tree`]) asks this before reading a
    /// file: a read the index is going to refuse is a read worth not spending.
    pub fn at_capacity(&self) -> bool {
        self.files.len() >= MAX_FILES
    }

    /// Indexes one mapper XML. Returns how many statements it added.
    ///
    /// Re-adding the same path replaces that file's statements. A file that
    /// declares no `<mapper namespace>` contributes nothing.
    pub fn add_file(&mut self, path: &str, text: &str) -> usize {
        let facts = index_xml(path, text);
        self.add_facts(&facts)
    }

    /// Indexes facts already parsed for the document graph, so one document
    /// costs one parse (T-D308 §1.B).
    ///
    /// Same rules as [`Self::add_file`]: an excluded or non-XML path counts as
    /// skipped, a new file over the cap is refused, and a known path is
    /// replaced.
    pub fn add_facts(&mut self, facts: &XmlFacts) -> usize {
        self.add_facts_slice(facts, 0, usize::MAX).1
    }

    /// Enters up to `limit` of `facts`' statements, starting at statement index
    /// `from`, and answers `(the index to continue from, how many were
    /// entered)`.
    ///
    /// `from == 0` replaces what the path contributed before, exactly like
    /// [`Self::add_facts`]; a later slice appends to the same file slot, so a
    /// mapper XML with thousands of statements is entered in bounded pieces
    /// across several index calls instead of one long pass (see
    /// [`super::budget`]).
    pub fn add_facts_slice(
        &mut self,
        facts: &XmlFacts,
        from: usize,
        limit: usize,
    ) -> (usize, usize) {
        let total = facts.statements.len();
        let path = facts.path.as_str();
        if from == 0 {
            if !self.accepts(path) {
                self.skipped += 1;
                return (total, 0);
            }
            if self.files.contains_key(path) {
                self.remove_file(path);
            }
            let Some(namespace) = facts.namespace.as_ref().map(|named| named.name.clone()) else {
                self.files.insert(path.to_owned(), Vec::new());
                return (total, 0);
            };
            let recorded = self.namespaces.entry(namespace).or_default();
            if !recorded.iter().any(|known| known == path) {
                recorded.push(path.to_owned());
            }
            self.mappers.insert(path.to_owned());
            // The file is registered before its statements so an interface's
            // jump to its mapper XML works while the slices are still running.
            self.files.entry(path.to_owned()).or_default();
        } else if !self.files.contains_key(path) {
            // The file slot went away (the index was cleared) between calls:
            // re-registering would reset what the first slice recorded.
            return (total, 0);
        }
        let Some(namespace) = facts.namespace.as_ref().map(|named| named.name.clone()) else {
            return (total, 0);
        };
        let mut slots = Vec::new();
        let mut at = from.min(total);
        while at < total && slots.len() < limit {
            let Some(id) = &facts.statements[at].id else {
                at += 1;
                continue;
            };
            at += 1;
            let slot = self.statements.len();
            self.by_id.entry(id.name.clone()).or_default().push(slot);
            self.statements.push(Some(XmlStatementLocation {
                file: path.to_owned(),
                namespace: namespace.clone(),
                id: id.name.clone(),
                line: id.range.start.line,
                character: id.range.start.character,
            }));
            slots.push(slot);
        }
        let entered = slots.len();
        if let Some(known) = self.files.get_mut(path) {
            known.extend(slots);
        }
        (at, entered)
    }

    /// The path and capacity gates `add_file` / `add_facts` share.
    fn accepts(&self, path: &str) -> bool {
        if !path.to_ascii_lowercase().ends_with(".xml") || excluded_path(path) {
            return false;
        }
        self.files.contains_key(path) || self.files.len() < MAX_FILES
    }

    /// Drops one file's statements. Returns how many were removed.
    pub fn remove_file(&mut self, path: &str) -> usize {
        let Some(slots) = self.files.remove(path) else {
            return 0;
        };
        self.mappers.remove(path);
        self.namespaces.retain(|_, files| {
            files.retain(|known| known != path);
            !files.is_empty()
        });
        let mut removed = 0;
        for slot in slots {
            if self.statements.get(slot).is_some_and(Option::is_some) {
                removed += 1;
            }
            if let Some(entry) = self.statements.get_mut(slot) {
                *entry = None;
            }
        }
        self.compact();
        removed
    }

    /// Rewrites the slot vectors without the dropped entries.
    fn compact(&mut self) {
        let mut remap: Vec<Option<usize>> = vec![None; self.statements.len()];
        let mut live: Vec<Option<XmlStatementLocation>> = Vec::with_capacity(self.statements.len());
        for (slot, entry) in self.statements.drain(..).enumerate() {
            if entry.is_some() {
                remap[slot] = Some(live.len());
                live.push(entry);
            }
        }
        self.statements = live;
        for slots in self.by_id.values_mut() {
            *slots = slots
                .iter()
                .filter_map(|slot| remap[*slot])
                .collect::<Vec<_>>();
        }
        self.by_id.retain(|_, slots| !slots.is_empty());
        for slots in self.files.values_mut() {
            *slots = slots.iter().filter_map(|slot| remap[*slot]).collect();
        }
    }

    /// Every statement of `namespace` with `id`.
    ///
    /// Overloads and same-named statements in several namespaces all come back:
    /// the caller decides, this index never picks one.
    pub fn lookup(&self, namespace: &str, id: &str) -> Vec<&XmlStatementLocation> {
        let namespace = namespace.trim();
        let id = id.trim();
        if namespace.is_empty() || id.is_empty() {
            return Vec::new();
        }
        let mut out = Vec::new();
        let Some(slots) = self.by_id.get(id) else {
            return out;
        };
        for slot in slots {
            let Some(Some(location)) = self.statements.get(*slot) else {
                continue;
            };
            if namespace_matches(namespace, &location.namespace) {
                out.push(location);
            }
        }
        out
    }

    /// The single statement `(namespace, id)` names, or `None` when the answer
    /// is ambiguous or absent. Never guesses.
    pub fn lookup_unique(&self, namespace: &str, id: &str) -> Option<&XmlStatementLocation> {
        let only = self.lookup(namespace, id);
        (only.len() == 1).then(|| only[0])
    }

    /// Every mapper XML file the index holds, sorted by path.
    ///
    /// [`Self::files_for_namespace`] answers "who declares *this* namespace";
    /// the rename provider also needs "everybody else", because a statement id
    /// can be referenced fully qualified from another mapper's XML
    /// (`<association select="com.acme.mapper.UserMapper.findById">`). Those
    /// references live in files this index has but no namespace query returns.
    ///
    /// Read-only on purpose: the fields stay what the jump and the panel
    /// already rely on, so nothing that asserts on this struct's shape moves.
    /// Paths are returned as fed (the caller normalises before de-duplicating).
    pub fn all_files(&self) -> Vec<&str> {
        let mut out: Vec<&str> = self
            .namespaces
            .values()
            .flat_map(|files| files.iter().map(String::as_str))
            .collect();
        out.sort_unstable();
        out.dedup();
        out
    }

    /// The mapper XML files that declare `namespace`, sorted by path.
    ///
    /// Used by the interface→XML jump: the interface's fully qualified name is
    /// the XML's namespace, and a mapper with no statement is still the file to
    /// open. Namespace matching is the same rule [`Self::lookup`] uses.
    pub fn files_for_namespace(&self, namespace: &str) -> Vec<&str> {
        let namespace = namespace.trim();
        if namespace.is_empty() {
            return Vec::new();
        }
        let mut out: Vec<&str> = Vec::new();
        for (real, files) in &self.namespaces {
            if !namespace_matches(namespace, real) {
                continue;
            }
            for file in files {
                if !out.contains(&file.as_str()) {
                    out.push(file.as_str());
                }
            }
        }
        out.sort_unstable();
        out
    }
}

/// Does `written` (FQN or Spring-abbreviated FQN) denote `real`?
fn namespace_matches(written: &str, real: &str) -> bool {
    written == real || (written.contains('.') && dotted_suffix_matches(written, real))
}

/// True when any path segment is a build-output or tooling directory.
///
/// The one list lives in [`super::excluded_path`] so the document indexer,
/// the Java index and this one refuse the same paths.
fn excluded_path(path: &str) -> bool {
    super::excluded_path(path)
}

#[cfg(test)]
mod tests {
    use super::*;

    const MAPPER: &str = r#"<mapper namespace="com.example.mapper.UserMapper">
  <select id="findById">select 1</select>
  <insert id="insert">insert</insert>
</mapper>"#;

    #[test]
    fn a_statement_resolves_to_its_file_and_line() {
        let mut index = XmlStatementIndex::new();
        assert_eq!(index.add_file("/project/UserMapper.xml", MAPPER), 2);
        let hit = index
            .lookup_unique("com.example.mapper.UserMapper", "findById")
            .expect("the declaration");
        assert_eq!(hit.file, "/project/UserMapper.xml");
        assert_eq!(hit.display_line(), 2, "0-based line 1 is the select tag");
        assert!(
            index
                .lookup_unique("com.example.mapper.UserMapper", "nope")
                .is_none()
        );
    }

    #[test]
    fn a_shortened_namespace_still_matches() {
        let mut index = XmlStatementIndex::new();
        index.add_file("/project/UserMapper.xml", MAPPER);
        assert!(
            index
                .lookup_unique("c.e.mapper.UserMapper", "findById")
                .is_some(),
            "Spring's c.e.m shortening matches the real namespace"
        );
        assert!(
            index
                .lookup_unique("other.mapper.UserMapper", "findById")
                .is_none(),
            "a namespace whose segments differ is not a match"
        );
    }

    #[test]
    fn two_files_declaring_the_same_statement_are_ambiguous() {
        let mut index = XmlStatementIndex::new();
        index.add_file("/project/a/UserMapper.xml", MAPPER);
        index.add_file("/project/b/UserMapper.xml", MAPPER);
        assert_eq!(
            index
                .lookup("com.example.mapper.UserMapper", "findById")
                .len(),
            2
        );
        assert!(
            index
                .lookup_unique("com.example.mapper.UserMapper", "findById")
                .is_none(),
            "two candidates are never narrowed to one"
        );
    }

    #[test]
    fn re_adding_a_path_replaces_its_statements() {
        let mut index = XmlStatementIndex::new();
        index.add_file("/project/UserMapper.xml", MAPPER);
        let without = r#"<mapper namespace="com.example.mapper.UserMapper">
  <select id="findById">select 1</select>
</mapper>"#;
        index.add_file("/project/UserMapper.xml", without);
        assert_eq!(index.file_count(), 1);
        assert!(
            index
                .lookup_unique("com.example.mapper.UserMapper", "insert")
                .is_none(),
            "the dropped statement is gone"
        );
        assert!(
            index
                .lookup_unique("com.example.mapper.UserMapper", "findById")
                .is_some()
        );
    }

    #[test]
    fn all_files_lists_every_mapper_of_every_namespace_once() {
        let mut index = XmlStatementIndex::new();
        index.add_file("/project/UserMapper.xml", MAPPER);
        index.add_file(
            "/project/OrderMapper.xml",
            r#"<mapper namespace="com.example.mapper.OrderMapper">
  <select id="findOrders">select 2</select>
</mapper>"#,
        );
        // A mapper with no statement is still a file a rename has to look at.
        index.add_file(
            "/project/EmptyMapper.xml",
            r#"<mapper namespace="com.example.mapper.EmptyMapper"/>"#,
        );
        // A non-mapper XML contributes nothing (it is not skipped either).
        index.add_file("/project/pom.xml", "<project/>");

        assert_eq!(
            index.all_files(),
            vec![
                "/project/EmptyMapper.xml",
                "/project/OrderMapper.xml",
                "/project/UserMapper.xml",
            ],
            "every namespace's file once, sorted, non-mappers excluded"
        );
        assert_eq!(
            index.files_for_namespace("com.example.mapper.UserMapper"),
            vec!["/project/UserMapper.xml"],
            "the namespace query still answers one namespace only"
        );
    }

    #[test]
    fn excluded_paths_and_non_xml_files_are_skipped_and_counted() {
        let mut index = XmlStatementIndex::new();
        assert_eq!(index.add_file("/project/target/UserMapper.xml", MAPPER), 0);
        assert_eq!(index.add_file("/project/UserMapper.java", MAPPER), 0);
        assert_eq!(index.skipped_files(), 2);
        // An XML without `<mapper namespace>` contributes nothing and is not a
        // skip: it is simply not a mapper.
        assert_eq!(index.add_file("/project/pom.xml", "<project/>"), 0);
        assert_eq!(index.skipped_files(), 2);
    }
}
