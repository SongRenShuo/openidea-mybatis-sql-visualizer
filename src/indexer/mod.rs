//! Mapper↔XML document graph (T3-1) and its provider-facing helpers.
//!
//! The graph is built from text only: [`index_xml`] and [`index_java`] read a
//! document into facts, [`build_edges`] turns one document's facts into the
//! keys the host resolves, and [`graph::MapperGraph`] answers lookups across
//! documents of a test layout (single module, multi-module, MPJ).
//!
//! ## Keys
//!
//! | key | definition | references |
//! | --- | --- | --- |
//! | `mapper:<namespace>` | `<mapper namespace>` (XML), mapper interface name (Java) | |
//! | `stmt:<namespace>.<id>` | `<select\|insert\|update\|delete id>` (XML) | Java method name |
//! | `frag:<namespace>.<id>` | `<sql id>` (XML) | `<include refid>` |
//! | `rm:<namespace>.<id>` | `<resultMap id>` (XML), `@Results(id)` (Java) | `resultMap=`/`extends=`/`@ResultMap` |
//! | `java:<fqn>#<method>` | Java method name | `<select id>` whose namespace is the interface |
//! | `type:<fqn>` | Java type name | `resultMap type`, `resultType`, `ofType`, `@XxxProvider(type=…)` |
//!
//! `namespace` is the mapper XML's namespace, i.e. the mapper interface's
//! fully qualified name; matching is by that string alone, so a multi-module
//! or MPJ layout needs no file-system scan.
//!
//! Edges are name-level: a reference whose target is absent still resolves once
//! the target document is indexed, which the host does on its own.
//!
//! ## Method locations
//!
//! [`index_java`] answers "what does this mapper declare" for the graph;
//! [`JavaMethodIndex`] answers "where is this method" for a log row or a
//! statement id. Both read text, neither needs PSI.
//!
//! ## One host call, one slice
//!
//! The host calls [`DocumentIndexer::index`] once per document and waits for the
//! answer on the same thread a `gutter-actions` request needs, so a long call is
//! a gutter icon that never appears. The graph half is returned whole (the host
//! never asks again), the location half is entered in slices of
//! [`budget::slice_limit`] entries and the rest waits in [`budget`]'s queue for a
//! later call. See [`budget`] for the measurements and for what this cannot fix.

#[cfg(test)]
mod bench;
pub(crate) mod budget;
pub mod graph;
mod java;
mod java_methods;
pub mod locate;
pub(crate) mod scan;
pub mod semantics;
pub mod tree;
mod xml;
mod xml_statements;

pub use budget::PacingStats;
pub use graph::MapperGraph;
pub use java::{JavaFacts, JavaMethod, JavaProvider, JavaSql, TypeKind, index_java};
pub use java_methods::{JavaIndexBudget, JavaMethodIndex, JavaMethodLocation};
pub use xml::{XmlFacts, XmlResultMap, XmlStatement, index_xml};
pub use xml_statements::{XmlStatementIndex, XmlStatementLocation};

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, MutexGuard, OnceLock};

use openidea_plugin::Range;
use openidea_plugin::indexing::{Anchor, Document, DocumentIndexer, Edges};

/// The process-wide method index the log panel queries while it builds a push.
///
/// One per process, like the panel's own store: the host hands documents in
/// through [`DocumentIndexer`] (project open, then every change), and the panel
/// only ever reads it, so a push never waits on a file read.
static JAVA_INDEX: OnceLock<Mutex<JavaMethodIndex>> = OnceLock::new();
/// The process-wide mapper XML statement locations, filled the same way.
static XML_INDEX: OnceLock<Mutex<XmlStatementIndex>> = OnceLock::new();

/// The shared Java method index.
///
/// Take this guard once per push and query it there: every lookup is a hash
/// lookup over the in-memory index, never a file read.
pub fn java_methods() -> MutexGuard<'static, JavaMethodIndex> {
    JAVA_INDEX
        .get_or_init(|| Mutex::new(JavaMethodIndex::new()))
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// The shared mapper XML statement index.
pub fn xml_statements() -> MutexGuard<'static, XmlStatementIndex> {
    XML_INDEX
        .get_or_init(|| Mutex::new(XmlStatementIndex::new()))
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// The test lock for the two process-wide indexes.
///
/// Both are `static` (the host fills them through [`DocumentIndexer`]), so a
/// test that clears and then indexes is observable by every other test in the
/// same binary — `cargo test` runs them in parallel. Two `clear_indexes` calls
/// interleaved with a lookup is what made `index_stats` report
/// `java 0 files / 0 methods` and `mapper_goto` lose its mapper on CI while
/// passing locally.
///
/// It is the same lock the panel and workbench stores use
/// ([`crate::views::test_state_lock`]), not a second one: a command indexes and
/// then pushes, so two locks would give a lock-order inversion and a deadlock
/// where there used to be a race. Production never takes it.
#[cfg(test)]
pub(crate) fn test_index_lock() -> crate::views::StateLockGuard {
    crate::views::test_state_lock()
}

/// Feeds one document's text into the index its extension belongs to.
///
/// Returns how many methods or statements it contributed (0 for anything
/// else). Re-indexing a path replaces what it contributed before, so a save
/// never doubles a file's entries.
pub fn index_source(path: &str, text: &str) -> usize {
    #[cfg(test)]
    crate::views::assert_state_lock_held("indexer::index_source");
    let started = std::time::Instant::now();
    let contributed = index_text(path, text);
    record_cost(started, text.len());
    contributed
}

/// The location index a path belongs to, parsed from its text.
fn index_text(path: &str, text: &str) -> usize {
    let path = canonical(path);
    let lower = path.to_ascii_lowercase();
    if lower.ends_with(".java") {
        java_methods().add_file(&path, text)
    } else if lower.ends_with(".xml") {
        xml_statements().add_file(&path, text)
    } else {
        0
    }
}

/// One spelling of a path before it enters a location index.
///
/// The host's document feed and a folder glob each print the same file with a
/// different separator on Windows (`F:\a\B.java` / `F:/a/B.java`). The indexes
/// key files by path string, so both spellings would look like two files: the
/// duplicate rows made `lookup_unique` answer "ambiguous" and every panel jump
/// said the method was not indexed, and `index-stats` counted each file twice.
/// Folding `\` to `/` on the way in keeps one entry per file.
pub(crate) fn canonical(path: &str) -> std::borrow::Cow<'_, str> {
    if path.contains('\\') {
        std::borrow::Cow::Owned(path.replace('\\', "/"))
    } else {
        std::borrow::Cow::Borrowed(path)
    }
}

/// Feeds one document into the process indexes, reusing `facts` where the
/// location index can read them instead of scanning the text again
/// (T-D308 §1.B).
///
/// This is the whole document in one go. The document indexer itself takes it in
/// slices instead (see [`index_prepared_slice`]), so that one host call never
/// holds the thread for a method-dense document.
pub fn index_prepared(path: &str, text: &str, facts: Option<&Facts>) -> usize {
    let contributed = index_prepared_slice(
        path,
        text,
        facts,
        0,
        usize::MAX,
        usize::MAX,
        budget::slice_deadline(),
    );
    contributed.1
}

/// Feeds up to `limit` of one document's locations, starting at `from`, stopping
/// at `deadline` (checked every chunk).
///
/// Answers `(the index to continue from, how many were entered)`; for XML the
/// index counts statements, for Java methods. `from == 0` replaces what the path
/// contributed before, so a re-indexed file never doubles its entries.
pub(crate) fn index_prepared_slice(
    path: &str,
    text: &str,
    facts: Option<&Facts>,
    from: usize,
    limit: usize,
    chunk: usize,
    deadline: std::time::Instant,
) -> (usize, usize) {
    #[cfg(test)]
    crate::views::assert_state_lock_held("indexer::index_prepared_slice");
    let plan = fill_plan(path, text, facts);
    let total = plan.total();
    let started = std::time::Instant::now();
    let mut next = from;
    let mut entered = 0usize;
    loop {
        let piece = chunk.min(limit.saturating_sub(entered)).max(1);
        let before = next;
        let (moved_to, moved) = plan.enter(next, piece);
        next = moved_to;
        entered += moved;
        // Complete: `usize::MAX` is the indivisible recursive scan, which has no
        // cursor to continue from.
        if moved_to == usize::MAX || moved_to >= total {
            break;
        }
        let out_of_time = std::time::Instant::now() >= deadline;
        if entered >= limit || out_of_time || (moved == 0 && moved_to == before) {
            break;
        }
    }
    // A document is counted once, when its first slice runs; the byte total is
    // the source text either way.
    record_cost(started, if from == 0 { text.len() } else { 0 });
    (next, entered)
}

/// Where one document's locations come from, decided once per document: the
/// reusable branch means the graph's own parse is enough, the scan branch means
/// only the recursive scan (nested types, enum bodies) can describe the file.
enum Fill<'a> {
    Xml(&'a XmlFacts),
    Java(&'a JavaFacts, usize),
    Scan(&'a str, &'a str),
}

impl Fill<'_> {
    /// How many locations the document has (0 for the scan branch, which has no
    /// cursor).
    fn total(&self) -> usize {
        match self {
            Fill::Xml(xml) => xml.statements.len(),
            Fill::Java(java, _) => java.methods.len(),
            Fill::Scan(_, _) => 0,
        }
    }

    /// Enters at most `piece` locations from `from`.
    fn enter(&self, from: usize, piece: usize) -> (usize, usize) {
        match self {
            Fill::Xml(xml) => xml_statements().add_facts_slice(xml, from, piece),
            Fill::Java(java, text_len) => {
                java_methods().add_facts_slice(java, *text_len, from, piece)
            }
            Fill::Scan(path, text) => {
                if from == 0 {
                    (usize::MAX, index_text(path, text))
                } else {
                    (usize::MAX, 0)
                }
            }
        }
    }
}

/// Picks the branch [`index_prepared_slice`] enters a document from.
fn fill_plan<'a>(path: &'a str, text: &'a str, facts: Option<&'a Facts>) -> Fill<'a> {
    match facts {
        Some(Facts::Xml(xml)) => Fill::Xml(xml),
        Some(Facts::Java(java)) if java_facts_cover_file(text) => Fill::Java(java, text.len()),
        // No reusable facts: the recursive scan is one indivisible pass over the
        // text (it also reaches nested types and enum bodies), so it runs whole.
        _ => Fill::Scan(path, text),
    }
}

/// Cost counters only: they never gate anything, they are what `index-stats`
/// reports when someone asks whether a big project pays for this.
fn record_cost(started: std::time::Instant, len: usize) {
    let micros = started.elapsed().as_micros() as u64;
    COST.documents.fetch_add(1, Ordering::Relaxed);
    COST.bytes.fetch_add(len as u64, Ordering::Relaxed);
    COST.micros.fetch_add(micros, Ordering::Relaxed);
    COST.slowest_micros.fetch_max(micros, Ordering::Relaxed);
}

/// Empties both indexes (the test harness; the host refills them on open).
pub fn clear_indexes() {
    #[cfg(test)]
    crate::views::assert_state_lock_held("indexer::clear_indexes");
    *java_methods() = JavaMethodIndex::new();
    *xml_statements() = XmlStatementIndex::new();
    COST.documents.store(0, Ordering::Relaxed);
    COST.bytes.store(0, Ordering::Relaxed);
    COST.micros.store(0, Ordering::Relaxed);
    COST.slowest_micros.store(0, Ordering::Relaxed);
    // The postponed pieces belong to the indexes just emptied: continuing them
    // would enter locations for files the cleared index does not know.
    budget::reset();
    // The `code.semantics` memo (lane L2) describes the same files: dropping it
    // with the indexes keeps the two from disagreeing about what is known.
    semantics::clear_cache();
    // The warm-up's "already fed" and "warmed moments ago" memories describe
    // these indexes too: keeping them would leave the rebuilt index empty for
    // every folder the user had already expanded.
    tree::forget();
}

/// What indexing has cost so far: documents handed in, their bytes, and the
/// wall time spent inside [`index_source`].
#[derive(Default)]
struct IndexCost {
    documents: AtomicU64,
    bytes: AtomicU64,
    micros: AtomicU64,
    slowest_micros: AtomicU64,
}

static COST: IndexCost = IndexCost {
    documents: AtomicU64::new(0),
    bytes: AtomicU64::new(0),
    micros: AtomicU64::new(0),
    slowest_micros: AtomicU64::new(0),
};

/// What the two process indexes hold.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct IndexStats {
    pub java_files: usize,
    pub java_methods: usize,
    pub java_skipped: usize,
    pub xml_files: usize,
    pub xml_statements: usize,
    pub xml_skipped: usize,
    /// Documents indexed since the indexes were last cleared.
    pub documents: u64,
    /// Their total size in bytes.
    pub bytes: u64,
    /// Total wall time spent indexing them (microseconds).
    pub micros: u64,
    /// The slowest single document (microseconds).
    pub slowest_micros: u64,
    /// Documents whose location index work was sliced across calls because one
    /// call must stay short (see [`budget`]).
    pub deferred_documents: u64,
    /// Documents whose sliced work has been completed.
    pub resumed_documents: u64,
    /// Documents whose slice is still waiting for a later call.
    pub pending_documents: usize,
}

/// A snapshot of both indexes.
pub fn index_stats() -> IndexStats {
    let java = java_methods();
    let mut stats = IndexStats {
        java_files: java.file_count(),
        java_methods: java.len(),
        java_skipped: java.skipped_files(),
        ..IndexStats::default()
    };
    drop(java);
    let xml = xml_statements();
    stats.xml_files = xml.file_count();
    stats.xml_statements = xml.len();
    stats.xml_skipped = xml.skipped_files();
    stats.documents = COST.documents.load(Ordering::Relaxed);
    stats.bytes = COST.bytes.load(Ordering::Relaxed);
    stats.micros = COST.micros.load(Ordering::Relaxed);
    stats.slowest_micros = COST.slowest_micros.load(Ordering::Relaxed);
    let pacing = budget::stats();
    stats.deferred_documents = pacing.deferred_documents;
    stats.resumed_documents = pacing.resumed_documents;
    stats.pending_documents = pacing.pending_documents;
    stats
}

/// The pacing counters alone (`index-stats`, the boot test): how much location
/// work was sliced across calls and how much is still waiting.
pub fn pacing_stats() -> PacingStats {
    budget::stats()
}

/// A name the graph refers to, with the UTF-16 range of the name itself.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Named {
    pub name: String,
    pub range: Range,
}

/// The statement element kinds MyBatis executes.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum StatementKind {
    Select,
    Insert,
    Update,
    Delete,
}

impl StatementKind {
    pub fn as_str(self) -> &'static str {
        match self {
            StatementKind::Select => "select",
            StatementKind::Insert => "insert",
            StatementKind::Update => "update",
            StatementKind::Delete => "delete",
        }
    }

    pub fn from_tag(tag: &str) -> Option<Self> {
        match tag {
            "select" => Some(StatementKind::Select),
            "insert" => Some(StatementKind::Insert),
            "update" => Some(StatementKind::Update),
            "delete" => Some(StatementKind::Delete),
            _ => None,
        }
    }
}

/// One document's facts, whichever language they came from.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Facts {
    Xml(XmlFacts),
    Java(JavaFacts),
}

impl Facts {
    pub fn path(&self) -> &str {
        match self {
            Facts::Xml(f) => &f.path,
            Facts::Java(f) => &f.path,
        }
    }

    /// How many locations these facts describe: statements for mapper XML,
    /// methods for a Java type. This is the length of the work the location index
    /// still owes for the document, which the slice cursor counts against.
    pub(crate) fn len(&self) -> usize {
        match self {
            Facts::Xml(f) => f.statements.len(),
            Facts::Java(f) => f.methods.len(),
        }
    }
}

impl From<XmlFacts> for Facts {
    fn from(value: XmlFacts) -> Self {
        Facts::Xml(value)
    }
}

impl From<JavaFacts> for Facts {
    fn from(value: JavaFacts) -> Self {
        Facts::Java(value)
    }
}

/// Reads `text` as mapper XML or a Java source by its file extension.
pub fn facts_for(path: &str, text: &str) -> Option<Facts> {
    let lower = path.to_ascii_lowercase();
    if lower.ends_with(".xml") {
        Some(Facts::Xml(index_xml(path, text)))
    } else if lower.ends_with(".java") {
        Some(Facts::Java(index_java(path, text)))
    } else {
        None
    }
}

/// Directory names never indexed, wherever they appear in a path.
///
/// `target`/`build`/`out`/`bin`/`node_modules` are build output, the dot
/// directories are tooling metadata, and `.worktrees` keeps a development
/// checkout's other lanes out of its own index. One list for the Java index, the
/// XML index and the document indexer, so all three refuse the same paths.
pub(crate) fn excluded_path(path: &str) -> bool {
    const EXCLUDED: [&str; 9] = [
        "target",
        "build",
        "out",
        "bin",
        "node_modules",
        ".git",
        ".gradle",
        ".worktrees",
        ".idea",
    ];
    path.replace('\\', "/")
        .split('/')
        .any(|segment| EXCLUDED.contains(&segment))
}

/// The XML prefix an ordinary mapper names its root in. A file whose first
/// 16 KiB has no `<mapper` is not a mapper (a `pom.xml`, a log config, a DTD), so
/// it is not parsed at all (T-D308 §1.B).
const XML_HEAD: usize = 16 * 1024;

fn head_names_mapper(text: &str) -> bool {
    let mut end = XML_HEAD.min(text.len());
    while end > 0 && !text.is_char_boundary(end) {
        end -= 1;
    }
    text[..end].contains("<mapper")
}

/// The facts one document's graph needs, without parsing a document that cannot
/// contribute.
///
/// * an excluded path (build output, tooling metadata) is not parsed: the
///   location indexes refuse it too, and the host's graph should not carry its
///   types;
/// * an XML file whose head does not name `<mapper` answers empty facts, which
///   is what a full parse would say minus the cost;
/// * everything else is parsed once and shared with the location index.
pub fn prepare_facts(path: &str, text: &str) -> Option<Facts> {
    if excluded_path(path) {
        return None;
    }
    // The facts' own `path` becomes the index key (`add_facts_slice`), so it is
    // the same canonical spelling `index_text` uses (see [`canonical`]).
    let path = canonical(path);
    let path = path.as_ref();
    let lower = path.to_ascii_lowercase();
    if lower.ends_with(".xml") {
        if !head_names_mapper(text) {
            return Some(Facts::Xml(XmlFacts {
                path: path.to_owned(),
                ..XmlFacts::default()
            }));
        }
        return Some(Facts::Xml(index_xml(path, text)));
    }
    if lower.ends_with(".java") {
        return Some(Facts::Java(index_java(path, text)));
    }
    None
}

/// True when the parsed facts describe the whole file, so the location index can
/// take them instead of scanning the text again.
fn java_facts_cover_file(text: &str) -> bool {
    java_methods::facts_cover_file(text)
}

pub fn mapper_key(namespace: &str) -> String {
    format!("mapper:{namespace}")
}

pub fn statement_key(namespace: &str, id: &str) -> String {
    format!("stmt:{namespace}.{id}")
}

pub fn fragment_key(namespace: &str, id: &str) -> String {
    format!("frag:{namespace}.{id}")
}

pub fn result_map_key(namespace: &str, id: &str) -> String {
    format!("rm:{namespace}.{id}")
}

pub fn java_key(fqn: &str, method: &str) -> String {
    format!("java:{fqn}#{method}")
}

pub fn type_key(fqn: &str) -> String {
    format!("type:{fqn}")
}

/// A reference written `id` or `namespace.id`: the key is
/// `<prefix>:<namespace>.<id>` either way.
pub fn scoped_key(prefix: &str, namespace: &str, reference: &str) -> String {
    match reference.rsplit_once('.') {
        Some(_) => format!("{prefix}:{reference}"),
        None => format!("{prefix}:{namespace}.{reference}"),
    }
}

fn anchor(key: String, range: Range) -> Anchor {
    Anchor { key, range }
}

/// Turns one document's facts into the definitions, references, aliases and
/// markers the host keeps in its project graph.
pub fn build_edges(facts: &Facts) -> Edges {
    match facts {
        Facts::Xml(f) => xml_edges(f),
        Facts::Java(f) => java_edges(f),
    }
}

fn xml_edges(facts: &XmlFacts) -> Edges {
    let mut edges = Edges::default();
    for type_ref in &facts.type_refs {
        edges
            .references
            .push(anchor(type_key(&type_ref.name), type_ref.range));
    }
    let Some(namespace) = &facts.namespace else {
        return edges;
    };
    let ns = namespace.name.as_str();
    edges
        .definitions
        .push(anchor(mapper_key(ns), namespace.range));
    // Root namespace gutter marker → the interface declaration. The host draws
    // markers from its own graph (`navigation_markers` never calls the plugin),
    // so the gutter stays responsive while a big project is still indexing.
    edges.markers.push(anchor(type_key(ns), namespace.range));

    for statement in &facts.statements {
        let Some(id) = &statement.id else { continue };
        let stmt = statement_key(ns, &id.name);
        edges.definitions.push(anchor(stmt, id.range));
        // A statement id names the interface method that runs it; the method
        // may live in another module, and the host matches it by key. The
        // marker uses the same key, so the gutter icon comes back as soon as
        // the interface is indexed — and never blocks on a plugin call.
        let as_java = java_key(ns, &id.name);
        edges.markers.push(anchor(as_java.clone(), id.range));
        edges.references.push(anchor(as_java, id.range));
        if let Some(result_map) = &statement.result_map {
            edges.references.push(anchor(
                scoped_key("rm", ns, &result_map.name),
                result_map.range,
            ));
        }
    }
    for fragment in &facts.fragments {
        edges
            .definitions
            .push(anchor(fragment_key(ns, &fragment.name), fragment.range));
    }
    for include in &facts.includes {
        edges
            .references
            .push(anchor(scoped_key("frag", ns, &include.name), include.range));
    }
    for result_map in &facts.result_maps {
        let Some(id) = &result_map.id else { continue };
        let rm = result_map_key(ns, &id.name);
        edges.definitions.push(anchor(rm.clone(), id.range));
        if let Some(extends) = &result_map.extends {
            edges
                .references
                .push(anchor(scoped_key("rm", ns, &extends.name), extends.range));
            // The parent's members are the child's too: keys under the child
            // resolve through the parent, the way inherited members do.
            edges.aliases.push(openidea_plugin::indexing::Alias {
                prefix: format!("{rm}#"),
                target: format!("{}#", scoped_key("rm", ns, &extends.name)),
            });
        }
    }
    for reference in &facts.result_map_refs {
        // Already pushed for statement attributes; associations/collections/
        // `extends` add theirs here.
        let from_statement = facts
            .statements
            .iter()
            .any(|s| s.result_map.as_ref() == Some(reference));
        let from_map = facts
            .result_maps
            .iter()
            .any(|m| m.extends.as_ref() == Some(reference));
        if !from_statement && !from_map {
            edges.references.push(anchor(
                scoped_key("rm", ns, &reference.name),
                reference.range,
            ));
        }
    }
    edges
}

fn java_edges(facts: &JavaFacts) -> Edges {
    let mut edges = Edges::default();
    let Some(fqn) = facts.fqn.as_deref() else {
        return edges;
    };
    let Some(type_name) = &facts.type_name else {
        return edges;
    };
    edges
        .definitions
        .push(anchor(type_key(fqn), type_name.range));
    // Only a mapper interface carries cross-file navigation. Every other Java
    // file would add one definition per method for a Java↔Java jump the
    // language server already answers, and a large repository then blows the
    // host's 200,000-anchor graph budget ("navigation association limit
    // reached"), which drops the whole plugin graph (T-D308 §1.B: a class named
    // like a mapper gets its `type:` definition and nothing more).
    if !facts.is_mapper || facts.type_kind != Some(TypeKind::Interface) {
        return edges;
    }
    edges
        .definitions
        .push(anchor(mapper_key(fqn), type_name.range));
    // The interface declaration pairs with the XML's root `<mapper namespace>`,
    // so the class row carries the same jump the XML's root marker has.
    edges.markers.push(anchor(mapper_key(fqn), type_name.range));
    for supertype in &facts.supertypes {
        // Methods declared on a base mapper are visible through this interface.
        edges.aliases.push(openidea_plugin::indexing::Alias {
            prefix: format!("java:{fqn}#"),
            target: format!("java:{}#", supertype.name),
        });
    }
    for method in &facts.methods {
        let name = &method.name;
        edges
            .definitions
            .push(anchor(java_key(fqn, &name.name), name.range));
        // The mapper method's gutter marker goes the other way, to the XML
        // statement that implements it; the host resolves both keys from its
        // graph without calling the plugin.
        let stmt = statement_key(fqn, &name.name);
        edges.markers.push(anchor(stmt.clone(), name.range));
        edges.references.push(anchor(stmt, name.range));
        for result_map in &method.result_maps {
            edges.references.push(anchor(
                result_map_key(fqn, &result_map.name),
                result_map.range,
            ));
        }
        for result_id in &method.result_ids {
            edges.definitions.push(anchor(
                result_map_key(fqn, &result_id.name),
                result_id.range,
            ));
        }
        if let Some(provider) = &method.provider
            && let Some(provider_type) = &provider.provider_type
        {
            edges
                .references
                .push(anchor(type_key(&provider_type.name), provider_type.range));
            if let Some(method_name) = &provider.method {
                edges.references.push(anchor(
                    java_key(&provider_type.name, &method_name.name),
                    method_name.range,
                ));
            }
        }
    }
    edges
}

impl DocumentIndexer for crate::Main {
    fn index(&mut self, doc: &Document) -> Edges {
        // Debug timing (`debug.timing`, off by default): the switch is read and
        // the clock started first, so the disabled path formats nothing and
        // writes nothing. When on, one `kind=index` line records this call's
        // duration — the "index window" a slow provider call can be lined up
        // against. `files` is 1 because the host hands one document per call.
        let timing = crate::providers::debug::enabled();
        let start = if timing {
            Some(std::time::Instant::now())
        } else {
            None
        };

        // One call does at most **one** slice of location work, and the piece
        // that does not fit waits for a later call: the host calls the indexer
        // once per document, so a call that fits is a call a gutter request can
        // queue behind and still answer inside the host's 50 ms soft budget (see
        // [`budget`] for the measurements behind the numbers).
        budget::mark_boot();
        let deadline = budget::slice_deadline();
        // The postponed work first: it has been waiting longest, and the piece
        // it already has is never redone, so the queue converges. When it
        // finishes inside this call the document in hand still gets its slice
        // (sharing what is left of the deadline); when it does not, the document
        // waits for the next call instead of making this one twice as long.
        let slice_free = budget::pending_len() == 0 || resume_pending(deadline);

        // The index is background work with its own budget (2 MiB, 16 files a
        // batch): it stays on so Go to Declaration keeps working when the
        // interactive providers are switched off.
        //
        // The same document feed maintains the log panel's two location indexes
        // (lane L28). It is the host's only bulk path — project open, then every
        // changed file — so the panel never needs a workspace scan of its own,
        // and both indexes cap themselves (files, bytes) and count what they
        // refused instead of growing without bound.
        //
        // T-D308 §1.B: the facts are parsed once and the location index reads
        // them when it can (`index_prepared_slice`), and a document that cannot
        // contribute to the graph is not parsed at all (`prepare_facts`).
        let facts = prepare_facts(&doc.path, &doc.text);
        let mut edges = facts.as_ref().map(build_edges).unwrap_or_default();
        // `nav.showLineMarkers` off: publish no gutter markers. The setting is
        // read at index time, so it applies to files indexed after the change
        // (the settings page already says a reopen is needed).
        //
        // `nav.localMarkers` on (the default): also publish none, because the
        // plugin draws the navigation icons itself from the current document
        // (`providers::gutter`) and the host's markers would duplicate them.
        // `nav.enabled` off: navigation is off altogether, so no jump icon
        // should wait for the host's graph either. Every other edge —
        // definitions, references, aliases — is published as before, so
        // `definition` and the host's own navigation keep working.
        if !crate::providers::nav::enabled()
            || !crate::providers::setting_on(crate::providers::nav::MARKERS_SETTING)
            || crate::providers::nav::local_markers()
        {
            edges.markers.clear();
        }
        let deferred = settle_locations(doc, facts, slice_free, deadline);
        if let Some(start) = start {
            crate::providers::debug::log(&format!(
                "kind=index files=1 deferred={} pending={} ms={:.2}",
                usize::from(deferred),
                budget::pending_len(),
                start.elapsed().as_secs_f64() * 1000.0,
            ));
        }
        edges
    }
}

/// Runs the [`index_prepared_slice`] loop over an already-decided [`Fill`].
fn slice_fill(
    plan: Fill<'_>,
    from: usize,
    limit: usize,
    chunk: usize,
    deadline: std::time::Instant,
) -> (usize, usize) {
    let total = plan.total();
    let mut next = from;
    let mut entered = 0usize;
    loop {
        let piece = chunk.min(limit.saturating_sub(entered)).max(1);
        let before = next;
        let (moved_to, moved) = plan.enter(next, piece);
        next = moved_to;
        entered += moved;
        // Complete: `usize::MAX` is the indivisible recursive scan, which has no
        // cursor to continue from.
        if moved_to == usize::MAX || moved_to >= total {
            break;
        }
        let out_of_time = std::time::Instant::now() >= deadline;
        if entered >= limit || out_of_time || (moved == 0 && moved_to == before) {
            break;
        }
    }
    (next, entered)
}

/// Enters everything one postponed document still owes, whatever it costs (the
/// queue was full or the index was cleared: a half-entered document would
/// silently lose jump targets).
fn finish_pending(pending: budget::Pending) {
    let plan = match &pending.facts {
        Facts::Xml(xml) => Fill::Xml(xml),
        Facts::Java(java) => Fill::Java(java, pending.text_len),
    };
    let started = std::time::Instant::now();
    let far = started + std::time::Duration::from_secs(60);
    slice_fill(plan, pending.entered, usize::MAX, usize::MAX, far);
    record_cost(
        started,
        if pending.entered == 0 {
            pending.text_len
        } else {
            0
        },
    );
    budget::note_resumed();
}

/// Continues the oldest postponed document. Answers whether it is now complete,
/// which is what frees this call's slice for the document in hand.
fn resume_pending(deadline: std::time::Instant) -> bool {
    let Some(mut pending) = budget::pop_pending() else {
        return false;
    };
    let plan = match &pending.facts {
        Facts::Xml(xml) => Fill::Xml(xml),
        Facts::Java(java) => Fill::Java(java, pending.text_len),
    };
    let started = std::time::Instant::now();
    let (next, _) = slice_fill(
        plan,
        pending.entered,
        budget::slice_limit(),
        budget::CHUNK,
        deadline,
    );
    record_cost(
        started,
        if pending.entered == 0 {
            pending.text_len
        } else {
            0
        },
    );
    if next >= pending.facts.len() {
        budget::note_resumed();
        return true;
    }
    pending.entered = next;
    if let Err(pending) = budget::requeue(pending) {
        finish_pending(*pending);
        return true;
    }
    false
}

/// Feeds this document's locations into the index, or hands the rest to a later
/// call. Answers whether the document was postponed.
///
/// `slice_free` is false when this call's slice already went to the queue, so
/// the document in hand waits for the next call instead of making this one
/// twice as long.
fn settle_locations(
    doc: &Document,
    facts: Option<Facts>,
    slice_free: bool,
    deadline: std::time::Instant,
) -> bool {
    let Some(facts) = facts else {
        // Nothing for the graph, so nothing to slice. The location index still
        // decides for itself whether it can take the document — and counts the
        // ones it refuses (build output, an excluded directory).
        index_prepared(&doc.path, &doc.text, None);
        return false;
    };
    let plan = fill_plan(&doc.path, &doc.text, Some(&facts));
    // A document the graph's facts cannot describe needs the recursive scan,
    // which is one indivisible pass: slicing it would mean re-scanning the text
    // for every piece.
    if matches!(plan, Fill::Scan(..)) {
        index_prepared(&doc.path, &doc.text, Some(&facts));
        return false;
    }
    let total = facts.len();
    let next = if !slice_free {
        0
    } else {
        let started = std::time::Instant::now();
        let (next, _entered) = slice_fill(plan, 0, budget::slice_limit(), budget::CHUNK, deadline);
        record_cost(started, doc.text.len());
        next
    };
    if next >= total {
        return false;
    }
    match budget::postpone(budget::Pending {
        path: doc.path.clone(),
        facts,
        text_len: doc.text.len(),
        entered: next,
    }) {
        Ok(()) => true,
        Err(pending) => {
            // The queue is full: the document is entered here in full rather
            // than dropped in the middle.
            finish_pending(*pending);
            false
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const XML: &str = r#"<mapper namespace="com.acme.UserMapper">
  <resultMap id="BaseMap" type="com.acme.User"/>
  <sql id="cols">id, name</sql>
  <select id="findById" resultMap="BaseMap">select <include refid="cols"/> from t where id=#{id}</select>
</mapper>"#;

    const JAVA: &str = r#"package com.acme;
@Mapper
public interface UserMapper {
  @Select("select 1") int ping();
  User findById(Long id);
}"#;

    #[test]
    fn xml_keys_are_the_agreed_shape() {
        let edges = build_edges(&Facts::Xml(index_xml("m.xml", XML)));
        let keys: Vec<&str> = edges.definitions.iter().map(|a| a.key.as_str()).collect();
        assert!(keys.contains(&"mapper:com.acme.UserMapper"));
        assert!(keys.contains(&"stmt:com.acme.UserMapper.findById"));
        assert!(keys.contains(&"frag:com.acme.UserMapper.cols"));
        assert!(keys.contains(&"rm:com.acme.UserMapper.BaseMap"));
        let refs: Vec<&str> = edges.references.iter().map(|a| a.key.as_str()).collect();
        assert!(refs.contains(&"frag:com.acme.UserMapper.cols"));
        assert!(refs.contains(&"rm:com.acme.UserMapper.BaseMap"));
        assert!(refs.contains(&"java:com.acme.UserMapper#findById"));
        // Gutter markers: the host resolves these keys from its graph; the
        // statement row points at the interface method, the root at the type.
        let markers: Vec<&str> = edges.markers.iter().map(|a| a.key.as_str()).collect();
        assert_eq!(
            markers,
            vec![
                "type:com.acme.UserMapper",
                "java:com.acme.UserMapper#findById"
            ]
        );
    }

    #[test]
    fn the_marker_switch_clears_markers_from_the_published_edges() {
        let _guard = crate::views::test_state_lock();
        let host = openidea_plugin::mock::MockHost::install();
        let document = Document {
            path: "/p/src/main/resources/mapper/UserMapper.xml".into(),
            text: XML.into(),
            symbols: Vec::new(),
        };
        let mut plugin = crate::Main;
        // `nav.localMarkers` is on by default and the plugin draws the icons
        // itself, so the host's markers are withheld on purpose.
        assert!(
            crate::indexer::DocumentIndexer::index(&mut plugin, &document)
                .markers
                .is_empty(),
            "nav.localMarkers 默认开启：本机绘制图标，不发布宿主标记"
        );
        // With the local icons off, the host's markers come back…
        host.set_setting(crate::providers::nav::LOCAL_MARKERS_SETTING, "false");
        assert!(
            !crate::indexer::DocumentIndexer::index(&mut plugin, &document)
                .markers
                .is_empty(),
            "回退宿主导航图"
        );
        // …and `nav.showLineMarkers` still clears them.
        host.set_setting(crate::providers::nav::MARKERS_SETTING, "false");
        assert!(
            crate::indexer::DocumentIndexer::index(&mut plugin, &document)
                .markers
                .is_empty(),
            "nav.showLineMarkers 关闭后不再发布标记"
        );
        clear_indexes();
    }

    #[test]
    fn java_keys_are_the_agreed_shape() {
        let edges = build_edges(&Facts::Java(index_java("UserMapper.java", JAVA)));
        let keys: Vec<&str> = edges.definitions.iter().map(|a| a.key.as_str()).collect();
        assert!(keys.contains(&"type:com.acme.UserMapper"));
        assert!(keys.contains(&"mapper:com.acme.UserMapper"));
        assert!(keys.contains(&"java:com.acme.UserMapper#findById"));
        assert!(keys.contains(&"java:com.acme.UserMapper#ping"));
    }

    #[test]
    fn the_two_documents_share_every_cross_file_key() {
        let mut graph = MapperGraph::new();
        graph.add_xml(index_xml("m.xml", XML));
        graph.add_java(index_java("UserMapper.java", JAVA));
        graph.add_java(index_java(
            "User.java",
            "package com.acme;\npublic class User {}\n",
        ));
        for key in [
            "mapper:com.acme.UserMapper",
            "stmt:com.acme.UserMapper.findById",
            "java:com.acme.UserMapper#findById",
            "type:com.acme.User",
        ] {
            assert!(
                !graph.definitions(key).is_empty(),
                "no definition for {key}"
            );
        }
        assert_eq!(
            graph.resolve("stmt:com.acme.UserMapper.findById")[0].0,
            "m.xml"
        );
        assert_eq!(
            graph.resolve("java:com.acme.UserMapper#findById")[0].0,
            "UserMapper.java"
        );
    }

    #[test]
    fn result_map_extends_becomes_an_alias() {
        let xml = r#"<mapper namespace="n"><resultMap id="Base" type="a.A"/><resultMap id="Child" extends="Base"/></mapper>"#;
        let edges = build_edges(&Facts::Xml(index_xml("m.xml", xml)));
        assert!(
            edges
                .aliases
                .iter()
                .any(|a| a.prefix == "rm:n.Child#" && a.target == "rm:n.Base#")
        );
        assert!(
            edges.references.iter().any(|a| a.key == "rm:n.Base"),
            "the extends value is a reference"
        );
    }

    #[test]
    fn a_java_only_mapper_still_has_java_keys() {
        let mut graph = MapperGraph::new();
        graph.add_java(index_java("UserMapper.java", JAVA));
        assert!(
            graph
                .definitions("stmt:com.acme.UserMapper.findById")
                .is_empty()
        );
        assert_eq!(
            graph.resolve("java:com.acme.UserMapper#ping")[0].0,
            "UserMapper.java"
        );
    }

    // Process-level indexes (lane L28) ------------------------------------
    //
    // These mutate process-wide state, so they serialise on the same lock the
    // panel's tests take: two tests of different modules must never refill the
    // index while the other one reads it.

    #[test]
    fn index_source_routes_by_extension_and_replaces_a_reloaded_path() {
        let _guard = crate::views::test_state_lock();
        clear_indexes();
        assert_eq!(
            index_source("/project/src/main/java/com/acme/UserMapper.java", JAVA),
            2,
            "ping and findById"
        );
        assert_eq!(
            index_source("/project/UserMapper.xml", XML),
            1,
            "one statement"
        );
        assert_eq!(index_source("/project/README.md", "# hi"), 0);
        let stats = index_stats();
        assert_eq!(stats.java_files, 1);
        assert_eq!(stats.java_methods, 2);
        assert_eq!(stats.xml_files, 1);
        assert_eq!(stats.xml_statements, 1);

        // The same path reloaded with one method fewer: replace, not append.
        let shorter =
            "package com.acme;\n@Mapper\npublic interface UserMapper {\n  int ping();\n}\n";
        index_source("/project/src/main/java/com/acme/UserMapper.java", shorter);
        let stats = index_stats();
        assert_eq!(stats.java_files, 1);
        assert_eq!(stats.java_methods, 1, "the dropped method is gone");
        assert!(
            java_methods()
                .lookup_unique("com.acme.UserMapper#findById")
                .is_none()
        );
        clear_indexes();
    }

    /// The real-machine defect (V-10b): the document feed and the folder glob
    /// each spell the same Windows file differently (`C:\a\B.java` /
    /// `C:/a/B.java`). Both reached the index as separate keys, every method
    /// answered twice, and `lookup_unique` refused the jump — the panel said
    /// "not indexed" for a file that was indexed twice.
    #[test]
    fn one_windows_file_two_separator_spellings_stay_one_entry() {
        let _guard = crate::views::test_state_lock();
        clear_indexes();
        let text =
            "package com.acme;\npublic interface UserMapper {\n  int findById(Long id);\n}\n";
        let slash = "/p/src/main/java/com/acme/UserMapper.java";
        let backslash = slash.replace('/', "\\");
        index_source(slash, text);
        index_source(&backslash, text);
        assert_eq!(
            java_methods().file_count(),
            1,
            "the same file under two spellings is one entry"
        );
        assert!(
            java_methods()
                .lookup_unique("com.acme.UserMapper#findById")
                .is_some(),
            "and the lookup stays unambiguous"
        );
        clear_indexes();
    }

    #[test]
    fn the_document_indexer_fills_the_location_index_from_the_same_parse() {
        // T-D308 §1.B: a single mapper interface is described completely by the
        // graph facts, so `add_facts` fills the location index instead of a
        // second scan (`scan_file`). Arity comes from the facts' parameters.
        let _guard = crate::views::test_state_lock();
        let _host = openidea_plugin::mock::MockHost::install();
        clear_indexes();
        let document = Document {
            path: "/p/src/main/java/com/acme/UserMapper.java".into(),
            text:
                "package com.acme;\n\npublic interface UserMapper {\n  User findById(Long id);\n}\n"
                    .into(),
            symbols: Vec::new(),
        };
        let edges = DocumentIndexer::index(&mut crate::Main, &document);
        assert!(
            edges
                .definitions
                .iter()
                .any(|anchor| anchor.key == "java:com.acme.UserMapper#findById"),
            "the method definition is still published"
        );
        assert!(
            edges.markers.is_empty(),
            "`nav.localMarkers` draws the icons itself, so no host markers"
        );
        let java = java_methods();
        let hit = java
            .lookup_unique("com.acme.UserMapper#findById")
            .expect("the method is indexed");
        assert_eq!(hit.display_line(), 4);
        assert_eq!(hit.arity, 1, "the parameter count came from the facts");
        drop(java);
        assert!(
            !java_methods()
                .class_location("com.acme.UserMapper")
                .is_empty(),
            "the type declaration is indexed too"
        );
        clear_indexes();
    }

    #[test]
    fn a_file_the_facts_cannot_describe_keeps_the_recursive_scan() {
        // A nested type (and an enum body) is outside what `index_java` reads, so
        // the document indexer falls back to `add_file` and the inner methods
        // stay addressable.
        let _guard = crate::views::test_state_lock();
        let _host = openidea_plugin::mock::MockHost::install();
        clear_indexes();
        let document = Document {
            path: "/p/OuterMapper.java".into(),
            text: "package com.acme;\npublic interface OuterMapper {\n  interface Inner { int innerCount(); }\n  int outerCount();\n}\n".into(),
            symbols: Vec::new(),
        };
        DocumentIndexer::index(&mut crate::Main, &document);
        assert!(
            java_methods()
                .lookup_unique("com.acme.OuterMapper.Inner#innerCount")
                .is_some(),
            "the nested type's method survives the fallback"
        );
        assert!(
            java_methods()
                .lookup_unique("com.acme.OuterMapper#outerCount")
                .is_some()
        );
        clear_indexes();
    }

    #[test]
    fn an_excluded_path_never_reaches_the_graph() {
        // Build output is refused by both indexes and must not publish a type
        // definition for the host's graph either (T-D308 §1.B).
        let _guard = crate::views::test_state_lock();
        let _host = openidea_plugin::mock::MockHost::install();
        clear_indexes();
        let document = Document {
            path: "/p/target/generated/com/acme/GenMapper.java".into(),
            text: "package com.acme;\npublic interface GenMapper { int ping(); }\n".into(),
            symbols: Vec::new(),
        };
        let edges = DocumentIndexer::index(&mut crate::Main, &document);
        assert!(edges.definitions.is_empty());
        assert!(edges.markers.is_empty());
        assert!(edges.references.is_empty());
        assert_eq!(index_stats().java_skipped, 1, "still counted as refused");
        clear_indexes();
    }

    #[test]
    fn the_shared_index_answers_the_panel_and_counts_refused_files() {
        let _guard = crate::views::test_state_lock();
        clear_indexes();
        index_source("/project/src/main/java/com/acme/UserMapper.java", JAVA);
        index_source("/project/UserMapper.xml", XML);
        {
            let java = java_methods();
            let hit = java
                .lookup_unique("c.acme.UserMapper#findById")
                .expect("a shortened class name resolves");
            assert!(hit.file.ends_with("UserMapper.java"));
            assert_eq!(hit.display_line(), 5, "0-based line 4 is findById");
        }
        {
            let xml = xml_statements();
            let hit = xml
                .lookup_unique("com.acme.UserMapper", "findById")
                .expect("the XML statement resolves");
            assert_eq!(hit.display_line(), 4, "0-based line 3 is the select tag");
        }
        // A build-output path is refused and counted, never indexed.
        index_source("/project/target/generated/Schema.java", "class S {}");
        assert_eq!(index_stats().java_skipped, 1);
        clear_indexes();
        assert_eq!(index_stats(), IndexStats::default());
    }

    // One host call, one slice (S3 of the cold-start gutter plan) -------

    /// A mapper interface declaring `methods` methods: the shape of the
    /// generated classes that made one index call hold the thread for 100 ms
    /// (thousands of one-line methods).
    fn wide_mapper(name: &str, methods: usize) -> String {
        let mut text = format!("package com.acme;\n\npublic interface {name} {{\n");
        for index in 0..methods {
            text.push_str(&format!("  Long method{index}(Long id);\n"));
        }
        text.push_str("}\n");
        text
    }

    fn index_doc(path: &str, text: &str) -> Document {
        Document {
            path: path.into(),
            text: text.into(),
            symbols: Vec::new(),
        }
    }

    /// How many location entries are in the Java index right now.
    fn java_entries() -> usize {
        java_methods().len()
    }

    #[test]
    fn one_call_enters_one_slice_and_the_graph_half_stays_whole() {
        let _guard = crate::views::test_state_lock();
        let _host = openidea_plugin::mock::MockHost::install();
        clear_indexes();
        assert!(
            !pacing_stats().booting,
            "nothing indexed yet: there is no burst to give way to"
        );
        let text = wide_mapper("BigMapper", 200);
        let document = index_doc("/project/src/main/java/com/acme/BigMapper.java", &text);

        let before = java_entries();
        let edges = DocumentIndexer::index(&mut crate::Main, &document);
        let entered = java_entries() - before;
        assert_eq!(
            entered,
            budget::SLICE_BOOT,
            "one call enters exactly one slice of the location index"
        );
        assert!(
            edges
                .definitions
                .iter()
                .any(|anchor| anchor.key == "java:com.acme.BigMapper#method199"),
            "the graph half is never sliced: the host stores it once and never asks again"
        );
        assert!(
            edges.markers.is_empty(),
            "`nav.localMarkers` is on by default, so the host is given none"
        );
        assert!(
            pacing_stats().booting,
            "the first call opens the window during which the indexer gives way"
        );
        assert_eq!(
            pacing_stats().pending_documents,
            1,
            "the rest waits for a later call"
        );
        assert!(
            java_methods()
                .lookup_unique("com.acme.BigMapper#method199")
                .is_none(),
            "the tail of the document is not entered yet"
        );
        clear_indexes();
    }

    #[test]
    fn the_postponed_rest_of_a_document_is_entered_by_later_calls() {
        let _guard = crate::views::test_state_lock();
        let _host = openidea_plugin::mock::MockHost::install();
        clear_indexes();
        let text = wide_mapper("BigMapper", 200);
        let document = index_doc("/project/src/main/java/com/acme/BigMapper.java", &text);
        DocumentIndexer::index(&mut crate::Main, &document);
        assert_eq!(pacing_stats().pending_documents, 1);

        // The host keeps calling — for other documents, as it does during a
        // project open — and each call also continues the postponed one. A path
        // outside the indexer's extensions is a call that owes nothing itself,
        // so what it does is drain.
        let other = index_doc("/project/README.md", "# notes");
        for call in 0..64 {
            let _ = DocumentIndexer::index(&mut crate::Main, &other);
            if pacing_stats().pending_documents == 0 {
                break;
            }
            assert!(call < 63, "the queue must drain, not stall");
        }
        assert_eq!(pacing_stats().pending_documents, 0, "nothing left behind");
        assert!(
            java_methods()
                .lookup_unique("com.acme.BigMapper#method199")
                .is_some(),
            "the last method of the postponed document is entered too"
        );
        assert_eq!(java_entries(), 200, "every method of the document is there");
        assert_eq!(pacing_stats().deferred_documents, 1);
        assert_eq!(pacing_stats().resumed_documents, 1);
        clear_indexes();
    }

    #[test]
    fn every_document_of_a_batch_ends_up_indexed() {
        let _guard = crate::views::test_state_lock();
        let _host = openidea_plugin::mock::MockHost::install();
        clear_indexes();
        const BATCH: usize = 12;
        const METHODS: usize = 120;
        for file in 0..BATCH {
            let name = format!("Wide{file}Mapper");
            let path = format!("/project/src/main/java/com/acme/{name}.java");
            let text = wide_mapper(&name, METHODS);
            let edges = DocumentIndexer::index(&mut crate::Main, &index_doc(&path, &text));
            assert!(
                edges
                    .definitions
                    .iter()
                    .any(|anchor| anchor.key == format!("type:com.acme.{name}")),
                "{name}: the graph half is complete on the first call"
            );
        }
        assert!(
            pacing_stats().pending_documents > 0,
            "a batch of method-dense documents leaves work for later calls"
        );
        // Later calls (a file the host opens, a save, the next batch) carry it.
        let filler = index_doc("/project/README.md", "# notes");
        for _ in 0..2_000 {
            if pacing_stats().pending_documents == 0 {
                break;
            }
            let _ = DocumentIndexer::index(&mut crate::Main, &filler);
        }
        assert_eq!(pacing_stats().pending_documents, 0);
        for file in 0..BATCH {
            let name = format!("Wide{file}Mapper");
            assert!(
                java_methods()
                    .lookup_unique(&format!("com.acme.{name}#method{}", METHODS - 1))
                    .is_some(),
                "{name}: every method ends up in the index"
            );
        }
        assert_eq!(java_entries(), BATCH * METHODS);
        clear_indexes();
    }

    #[test]
    fn a_batch_bigger_than_the_queue_loses_no_document() {
        // Past `MAX_PENDING` the queue refuses, and the indexer finishes that
        // document in the call that handed it in — slower, never dropped.
        let _guard = crate::views::test_state_lock();
        let _host = openidea_plugin::mock::MockHost::install();
        clear_indexes();
        const BATCH: usize = 300;
        const METHODS: usize = 60;
        for file in 0..BATCH {
            let name = format!("Dense{file}Mapper");
            let path = format!("/project/src/main/java/com/acme/{name}.java");
            let text = wide_mapper(&name, METHODS);
            DocumentIndexer::index(&mut crate::Main, &index_doc(&path, &text));
        }
        assert!(
            pacing_stats().pending_documents > 0,
            "the queue is in use, and it has a ceiling"
        );
        let filler = index_doc("/project/README.md", "# notes");
        for _ in 0..20_000 {
            if pacing_stats().pending_documents == 0 {
                break;
            }
            let _ = DocumentIndexer::index(&mut crate::Main, &filler);
        }
        assert_eq!(pacing_stats().pending_documents, 0, "the queue drained");
        for file in 0..BATCH {
            let name = format!("Dense{file}Mapper");
            assert!(
                java_methods()
                    .lookup_unique(&format!("com.acme.{name}#method{}", METHODS - 1))
                    .is_some(),
                "{name}: the document the queue could not take is still indexed"
            );
        }
        assert_eq!(java_entries(), BATCH * METHODS);
        clear_indexes();
    }

    #[test]
    fn no_call_enters_more_than_one_slice_however_many_documents_arrive() {
        let _guard = crate::views::test_state_lock();
        let _host = openidea_plugin::mock::MockHost::install();
        clear_indexes();
        let limit = budget::slice_limit();
        for file in 0..8 {
            let name = format!("Heavy{file}Mapper");
            let path = format!("/project/src/main/java/com/acme/{name}.java");
            let text = wide_mapper(&name, 300);
            let before = java_entries();
            DocumentIndexer::index(&mut crate::Main, &index_doc(&path, &text));
            let entered = java_entries() - before;
            assert!(
                entered <= limit,
                "{name}: a call entered {entered} locations, past the {limit} budget"
            );
        }
        clear_indexes();
    }

    #[test]
    fn navigation_off_publishes_no_markers() {
        // `nav.enabled` off means no jump icons anywhere, so the host's graph
        // must not be given any: the indexer only does what the host still needs.
        let _guard = crate::views::test_state_lock();
        let host = openidea_plugin::mock::MockHost::install();
        host.set_setting(crate::providers::nav::LOCAL_MARKERS_SETTING, "false");
        clear_indexes();
        let document = index_doc("/p/src/main/resources/mapper/UserMapper.xml", XML);
        assert!(
            !DocumentIndexer::index(&mut crate::Main, &document)
                .markers
                .is_empty(),
            "navigation on (the default): the host draws the markers"
        );
        host.set_setting(crate::providers::nav::SETTING, "false");
        let edges = DocumentIndexer::index(&mut crate::Main, &document);
        assert!(
            edges.markers.is_empty(),
            "navigation off: no marker to draw: {:?}",
            edges.markers
        );
        assert!(
            !edges.definitions.is_empty(),
            "definitions are still published: the host's own navigation uses them"
        );
        clear_indexes();
    }

    // Debug timing (`debug.timing`) -------------------------------------

    fn timing_document() -> Document {
        Document {
            path: "/p/src/main/java/com/acme/TimingProbe.java".into(),
            text: JAVA.into(),
            symbols: Vec::new(),
        }
    }

    #[test]
    fn document_indexer_timing_writes_nothing_when_the_switch_is_off() {
        let _guard = crate::views::test_state_lock();
        let host = openidea_plugin::mock::MockHost::install();
        clear_indexes();
        let _ = DocumentIndexer::index(&mut crate::Main, &timing_document());
        assert!(
            host.logs()
                .iter()
                .all(|(_, message)| !message.contains("[mpsv-timing]")),
            "the switch defaults off, so the indexer writes no timing line"
        );
        clear_indexes();
    }

    #[test]
    fn document_indexer_timing_writes_one_line_when_the_switch_is_on() {
        let _guard = crate::views::test_state_lock();
        let host = openidea_plugin::mock::MockHost::install();
        host.set_setting(crate::providers::debug::TIMING_SETTING, "true");
        clear_indexes();
        let _ = DocumentIndexer::index(&mut crate::Main, &timing_document());
        let lines: Vec<String> = host
            .logs()
            .into_iter()
            .filter(|(level, message)| {
                *level == openidea_plugin::LogLevel::Warn
                    && message.starts_with("[mpsv-timing] kind=index")
            })
            .map(|(_, message)| message)
            .collect();
        assert_eq!(lines.len(), 1, "{lines:?}");
        assert!(lines[0].contains("files=1"), "{}", lines[0]);
        assert!(
            lines[0]
                .split(" ms=")
                .nth(1)
                .map(|text| text.parse::<f64>().is_ok())
                == Some(true),
            "the ms field is a number: {}",
            lines[0]
        );
        clear_indexes();
    }
}
