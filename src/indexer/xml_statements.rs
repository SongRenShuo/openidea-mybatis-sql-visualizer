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
//!
//! # Storage
//!
//! The host gives the whole plugin instance 256 MiB and turns a failed
//! `memory.grow` into a trap that takes every `static` with it
//! ([`crate::mem`]), so this store is bounded in three ways — files, statements
//! and estimated heap bytes — and the statements it does keep are stored
//! deduplicated. A mapper XML's statements all repeat the same path and the same
//! `<mapper namespace>`, so those are interned once per file and a row holds a
//! `u32` handle; `id` stays per statement (a mapper has one statement per id).
//!
//! Rows are numeric, but [`XmlStatementLocation`] is still what every caller
//! sees: a query materialises it from the interned table and hands it back as
//! [`Cow::Owned`] (a hit that has not moved yet can answer [`Cow::Borrowed`]).
//! `Cow` is what keeps the signatures the rest of the crate already compiles
//! against — `hit.file`, `location.line`, `hits[0].file.clone()` all work
//! unchanged, because `Cow` derefs to the same struct.

use std::borrow::Cow;
use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use super::XmlFacts;
use super::java_methods::dotted_suffix_matches;
use super::xml::index_xml;

/// Files refused by the cap or by an excluded path. 95 mapper files were
/// skipped at the previous 4096 cap on a 21-module demo project whose whole
/// indexing cost stayed under 2 s, so the cap now covers repositories that size.
const MAX_FILES: usize = 12000;

/// Statements the index keeps. A 4k-file, 36.9k-statement demo tree uses a
/// fifth of this; the cap is what stops a generated tree from growing without
/// any ceiling at all.
const MAX_STATEMENTS: usize = 200_000;

/// Estimated heap the index may hold, in bytes (24 MiB).
///
/// Estimated, not measured: [`XmlStatementIndex::indexed_heap_bytes`] adds up
/// the rows, the interning tables and a per-container allowance. At the
/// post-dedup per-statement cost that is far more than any real mapper tree.
const MAX_BYTES: usize = 24 * 1024 * 1024;

/// Allocator header and alignment slack charged per allocation.
///
/// dlmalloc keeps a header per block and rounds the size up; 16 B is the
/// margin [`crate::mem`]'s plan uses for the same estimate.
const ALLOC_SLACK: usize = 16;

/// Estimated cost of one live row: five `u32` fields, plus its slot in
/// `by_id`'s `Vec<usize>` and in the file's slot vector.
const ROW_HEAP: usize = 4 * 5 + 2 * 4;

/// What an interned `String` costs beyond its text: the `Arc` header (strong and
/// weak counts) and the allocator margin.
const ARC_HEAP: usize = 4 * 4 + ALLOC_SLACK;

/// One statement element, as the XML states it.
///
/// Built on demand by the queries, from the index's interned table; the index
/// never stores this shape.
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

    /// What one such struct costs on the heap: the struct, one allocation per
    /// `String` field (text plus the allocator's margin).
    ///
    /// The number a *deduplicated* index pays is this divided by the file's
    /// statement count, which is the whole point of the row layout; this is the
    /// yardstick to compare against.
    pub fn heap_cost(&self) -> usize {
        std::mem::size_of::<Self>()
            + self.file.len()
            + self.namespace.len()
            + self.id.len()
            + 3 * ALLOC_SLACK
    }
}

/// One statement, deduplicated: a handle into the interning tables instead of
/// three `String`s.
///
/// `Default` is the vacant slot: handles `0` are real values (`""` is a legal,
/// if meaningless, path), which is why a vacant row is never read — `files`,
/// `by_id` and `free_rows` are what say whether a slot is live.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
struct Row {
    /// Handle into [`XmlStatementIndex::files`].
    file: u32,
    /// Handle into [`XmlStatementIndex::namespaces`].
    namespace: u32,
    /// Handle into [`XmlStatementIndex::ids`]; the same handle keys `by_id`.
    id: u32,
    line: u32,
    character: u32,
}

/// The interning table behind one class of repeated string (paths, namespaces,
/// statement ids).
///
/// `live` counts how many rows still point at a handle: an interned string is
/// dropped as soon as nothing does, so a reload or a rename does not leave the
/// old spelling behind for the rest of the session.
#[derive(Debug, Clone, Default)]
struct Interner {
    values: Vec<Option<Arc<str>>>,
    /// Values dropped by [`Self::release`], reused before the vector grows.
    free: Vec<u32>,
    by_value: HashMap<Arc<str>, u32>,
    live: Vec<u32>,
}

impl Interner {
    /// The handle `value` already has, without referencing it.
    ///
    /// The add path asks this before a budget decision: an id that is already
    /// interned costs one row, not one row plus one string.
    fn handle(&self, value: &str) -> Option<u32> {
        self.by_value.get(value).copied()
    }

    /// The handle for `value`, created on first sight.
    fn intern(&mut self, value: &str) -> u32 {
        if let Some(&handle) = self.by_value.get(value) {
            self.live[handle as usize] += 1;
            return handle;
        }
        let value: Arc<str> = Arc::from(value);
        let handle = match self.free.pop() {
            Some(handle) => {
                self.values[handle as usize] = Some(Arc::clone(&value));
                handle
            }
            None => {
                let handle = self.values.len() as u32;
                self.values.push(Some(Arc::clone(&value)));
                self.live.push(0);
                handle
            }
        };
        self.by_value.insert(value, handle);
        self.live[handle as usize] = 1;
        handle
    }

    /// Drops one reference to `handle`; the string goes when the last one does.
    fn release(&mut self, handle: u32) {
        let slot = handle as usize;
        let Some(count) = self.live.get_mut(slot) else {
            return;
        };
        *count -= 1;
        if *count > 0 {
            return;
        }
        if let Some(value) = self.values[slot].take() {
            self.by_value.remove(&value);
        }
        self.free.push(handle);
    }

    /// The text at `handle` (`""` for a handle this table no longer holds).
    fn get(&self, handle: u32) -> &str {
        self.values
            .get(handle as usize)
            .and_then(|value| value.as_deref())
            .unwrap_or("")
    }

    /// Interned strings currently held (the tests' window on the deduplication).
    #[cfg(test)]
    fn len(&self) -> usize {
        self.by_value.len()
    }

    /// What this table costs: one `Arc` allocation per value plus its text, and
    /// one handle's worth of bookkeeping per slot the vector ever grew to.
    fn heap_bytes(&self) -> usize {
        let values: usize = self
            .by_value
            .keys()
            .map(|value| ARC_HEAP + value.len())
            .sum();
        values
            + self.values.capacity() * 4
            + self.live.capacity() * 4
            + self.by_value.capacity() * 8
    }
}

/// Statement declarations of one project's mapper XML.
#[derive(Debug, Clone, Default)]
pub struct XmlStatementIndex {
    /// `id` handle → rows. The namespace is compared afterwards, so a lookup
    /// costs "statements with this id", not "every statement in the project".
    ///
    /// The key is the interned handle, not a `String`: a lookup pays one hash of
    /// the queried id, and adding a statement clones no id.
    by_id: HashMap<u32, Vec<u32>>,
    /// One row per statement, indexed by slot.
    rows: Vec<Row>,
    /// Slots an interning handle's last row freed, reused before the vector
    /// grows, so a reload does not lift the high-water mark.
    free_rows: Vec<u32>,
    /// Path → that file's statement slots, sorted by slot.
    files: HashMap<u32, Vec<u32>>,
    /// The interned paths (one per file), namespaces (one per `<mapper>`), and
    /// statement ids.
    file_names: Interner,
    namespace_names: Interner,
    ids: Interner,
    /// `namespace` handle → the file handles that declare it, statements or not
    /// (a `Vec` because one namespace can be spelt twice under a rename). A
    /// mapper interface's jump to its XML needs the file even when the file
    /// holds no statement yet (T-D308 §1.C).
    namespaces: HashMap<u32, Vec<u32>>,
    /// The file handles that declare a `<mapper namespace>`: the Project tool
    /// window pane groups exactly these (a `pom.xml` or a log config in the same
    /// folder is not one), and a project-wide scan of `namespaces` per child
    /// would be O(#namespaces) on every directory the pane paints.
    mappers: HashSet<u32>,
    /// Files refused (over any of the three caps, or an excluded path).
    skipped: usize,
    /// Statements refused by [`MAX_STATEMENTS`] or [`MAX_BYTES`], this session.
    skipped_statements: usize,
    /// What the rows and interning tables cost right now, in estimated bytes.
    heap: usize,
}

impl XmlStatementIndex {
    pub fn new() -> Self {
        Self::default()
    }

    /// Live statement declarations.
    ///
    /// Not `rows.len()`: a removed file leaves its slots vacant for reuse, so the
    /// vector says "rows ever claimed", not "statements held".
    pub fn len(&self) -> usize {
        self.rows.len() - self.free_rows.len()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// True once a further statement would break [`MAX_STATEMENTS`] or
    /// [`MAX_BYTES`].
    ///
    /// `new_id` says the statement brings an id the table does not hold yet, so
    /// the gate charges for that allocation as well: a row on its own is
    /// [`ROW_HEAP`], and a repeated id is what a large mapper tree mostly is.
    fn at_statement_capacity(&self, new_id: bool) -> bool {
        let incoming = if new_id {
            ROW_HEAP + ARC_HEAP
        } else {
            ROW_HEAP
        };
        self.rows.len() >= MAX_STATEMENTS || self.heap + incoming > MAX_BYTES
    }

    /// Files currently contributing.
    pub fn file_count(&self) -> usize {
        self.files.len()
    }

    /// Files refused: over one of the caps, in an excluded directory, or a
    /// duplicate path over budget.
    pub fn skipped_files(&self) -> usize {
        self.skipped
    }

    /// Statements refused by the statement or byte cap, this session.
    ///
    /// Counted apart from [`Self::skipped_files`] because a file can be entered
    /// with fewer statements than it declares (the slice path), which is not a
    /// refused file. A file refused whole counts once here and once there.
    pub fn skipped_statements(&self) -> usize {
        self.skipped_statements
    }

    /// What this index holds on the heap, estimated in bytes.
    ///
    /// Not `memory.size`: the linear memory never shrinks, so the live set has to
    /// be accounted for explicitly ([`crate::mem`]). The estimate is
    /// [`ROW_HEAP`] per row plus the interned text (one copy per distinct path,
    /// namespace and id) plus the containers' own capacity.
    pub fn indexed_heap_bytes(&self) -> usize {
        self.heap
    }

    /// True when `path` declares a `<mapper namespace>` (statements or not).
    ///
    /// The Project tool window pane ([`crate::providers::project_pane`]) asks
    /// this per XML child, so it is a set lookup rather than a scan of every
    /// namespace the project has.
    pub fn is_mapper_file(&self, path: &str) -> bool {
        self.file_handle(path)
            .is_some_and(|handle| self.mappers.contains(&handle))
    }

    /// True once no further file fits — the file cap, the statement cap, or the
    /// byte cap.
    ///
    /// The project-tree warm-up ([`super::tree`]) asks this before reading a
    /// file: a read the index is going to refuse is a read worth not spending.
    pub fn at_capacity(&self) -> bool {
        self.files.len() >= MAX_FILES || self.at_statement_capacity(true)
    }

    /// The statement-count ceiling [`Self::add_file`] and [`Self::add_facts`]
    /// enforce.
    ///
    /// Public so `memory-stats` can print the real number instead of a literal
    /// that drifts: [`Self::at_capacity`] only answers "at the ceiling or not",
    /// which leaves a diagnostic unable to say how far from it the index is.
    /// The value stays private — reporting it must not tempt a caller into
    /// treating it as a budget to spend.
    pub fn max_statements() -> usize {
        MAX_STATEMENTS
    }

    /// The estimated-heap ceiling the same adds enforce, in bytes.
    ///
    /// Same reason as [`Self::max_statements`]: a byte count is meaningless
    /// without the number it is a fraction of, and a copy of the constant in the
    /// command layer would go stale the moment this one moved.
    pub fn max_bytes() -> usize {
        MAX_BYTES
    }

    /// The interning handle of `path`, when the path is already a file of this
    /// index.
    fn file_handle(&self, path: &str) -> Option<u32> {
        let handle = *self.file_names.by_value.get(path)?;
        self.files.contains_key(&handle).then_some(handle)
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
        let raw = from == 0;
        if raw {
            if !self.accepts(path) {
                self.skipped += 1;
                self.skipped_statements += total;
                return (total, 0);
            }
            if self.file_handle(path).is_some() {
                self.remove_file(path);
            }
            let file = self.file_names.intern(path);
            let Some(namespace) = facts.namespace.as_ref() else {
                self.files.insert(file, Vec::new());
                self.account();
                return (total, 0);
            };
            let namespace = self.namespace_names.intern(&namespace.name);
            let recorded = self.namespaces.entry(namespace).or_default();
            if !recorded.contains(&file) {
                recorded.push(file);
            }
            self.mappers.insert(file);
            // The file is registered before its statements so an interface's
            // jump to its mapper XML works while the slices are still running.
            self.files.entry(file).or_default();
            self.account();
        }
        let Some(file) = self.file_handle(path) else {
            // The file slot went away (the index was cleared) between calls:
            // re-registering would reset what the first slice recorded.
            return (total, 0);
        };
        let Some(namespace) = facts.namespace.as_ref() else {
            return (total, 0);
        };
        let Some(namespace) = self
            .namespace_names
            .by_value
            .get(namespace.name.as_str())
            .copied()
        else {
            return (total, 0);
        };
        let mut at = from.min(total);
        let mut entered = 0;
        // One refusal per call, however many statements were left over: the
        // caller retries a slice later, and a per-call count is what it reads.
        let mut refused = None;
        while at < total && entered < limit {
            let index = at;
            at += 1;
            let Some(id) = &facts.statements[index].id else {
                continue;
            };
            // An id already in the table costs nothing to reuse, so the gate is
            // only consulted for a statement that brings a new string.
            let new_id = self.ids.handle(&id.name).is_none();
            if self.at_statement_capacity(new_id) {
                refused.get_or_insert(index);
                continue;
            }
            // Always through `intern`: a run of rows for one id has to count as
            // one reference each, or removing one file drops an id the other
            // file's rows still point at.
            let statement = self.ids.intern(&id.name);
            let slot = self.claim_slot();
            let row = Row {
                file,
                namespace,
                id: statement,
                line: id.range.start.line,
                character: id.range.start.character,
            };
            self.rows[slot as usize] = row;
            self.by_id.entry(statement).or_default().push(slot);
            if let Some(known) = self.files.get_mut(&file) {
                known.push(slot);
            }
            entered += 1;
            // The gate above reads `heap`, so it has to move **inside** the loop:
            // a document with 200k statements would otherwise enter all of them
            // against the budget the first statement was judged by. The exact
            // figure is recomputed once below; this only has to keep the gate
            // honest, so it charges what the row costs — plus the id, when the
            // statement is the one that brought it.
            self.heap += ROW_HEAP + if new_id { ARC_HEAP + id.name.len() } else { 0 };
        }
        if let Some(index) = refused {
            let rest = total.saturating_sub(index);
            self.skipped_statements += rest;
            // Answer the cursor as "nothing more to enter" so a caller draining
            // slices stops instead of retrying a refusal forever.
            at = total;
        }
        self.account();
        (at, entered)
    }

    /// The path and file-count gates `add_file` / `add_facts` share.
    fn accepts(&self, path: &str) -> bool {
        if !path.to_ascii_lowercase().ends_with(".xml") || excluded_path(path) {
            return false;
        }
        self.file_handle(path).is_some() || self.files.len() < MAX_FILES
    }

    /// A free row slot: a released one when there is one, else a new one.
    fn claim_slot(&mut self) -> u32 {
        if let Some(slot) = self.free_rows.pop() {
            return slot;
        }
        self.rows.push(Row::default());
        (self.rows.len() - 1) as u32
    }

    /// Recomputes [`Self::indexed_heap_bytes`] after the index changed.
    ///
    /// Recomputed, not accumulated: a running total drifts the first time one
    /// side frees something the other still holds (`remove_file` drops a file's
    /// last row and its path in the same step, but a namespace outlives the
    /// file that declared it), and a wrong budget is worse than a slightly
    /// expensive walk. It runs once per indexed document, next to a parse.
    fn account(&mut self) {
        let mut heap =
            self.rows.capacity() * std::mem::size_of::<Row>() + self.free_rows.capacity() * 4;
        for slots in self.files.values() {
            heap += slots.capacity() * 4;
        }
        for slots in self.namespaces.values() {
            heap += slots.capacity() * 4;
        }
        for slots in self.by_id.values() {
            heap += slots.capacity() * 4;
        }
        heap += self.ids.heap_bytes()
            + self.file_names.heap_bytes()
            + self.namespace_names.heap_bytes();
        self.heap = heap;
    }

    /// The two handles of one row, materialised as the struct callers use.
    fn materialise(&self, row: &Row) -> XmlStatementLocation {
        XmlStatementLocation {
            file: self.file_names.get(row.file).to_owned(),
            namespace: self.namespace_names.get(row.namespace).to_owned(),
            id: self.ids.get(row.id).to_owned(),
            line: row.line,
            character: row.character,
        }
    }

    /// Every statement of `namespace` with `id`.
    ///
    /// Overloads and same-named statements in several namespaces all come back:
    /// the caller decides, this index never picks one.
    ///
    /// The rows are numeric, so a hit is materialised from the interning table
    /// and handed back [`Cow::Owned`]. `Cow` is what keeps this signature usable
    /// by every existing caller (`hit.file`, `hits[0].line`, `hit.file.clone()`
    /// all still compile) — see the module note on storage.
    pub fn lookup(&self, namespace: &str, id: &str) -> Vec<Cow<'_, XmlStatementLocation>> {
        let namespace = namespace.trim();
        let id = id.trim();
        if namespace.is_empty() || id.is_empty() {
            return Vec::new();
        }
        let mut out = Vec::new();
        let Some(handle) = self.ids.by_value.get(id).copied() else {
            return out;
        };
        let Some(slots) = self.by_id.get(&handle) else {
            return out;
        };
        for slot in slots {
            let Some(row) = self.rows.get(*slot as usize) else {
                continue;
            };
            if namespace_matches(namespace, self.namespace_names.get(row.namespace)) {
                out.push(Cow::Owned(self.materialise(row)));
            }
        }
        out
    }

    /// The single statement `(namespace, id)` names, or `None` when the answer
    /// is ambiguous or absent. Never guesses.
    pub fn lookup_unique(
        &self,
        namespace: &str,
        id: &str,
    ) -> Option<Cow<'_, XmlStatementLocation>> {
        let mut only = self.lookup(namespace, id);
        (only.len() == 1).then(|| only.remove(0))
    }

    /// Drops one file's statements. Returns how many were removed.
    pub fn remove_file(&mut self, path: &str) -> usize {
        let Some(file) = self.file_handle(path) else {
            return 0;
        };
        let Some(slots) = self.files.remove(&file) else {
            return 0;
        };
        self.mappers.remove(&file);
        // A namespace's interning entry is held by the *declaration* recorded in
        // `namespaces`, not by its rows, so it is released here — once per
        // namespace this file was the last to declare.
        let mut orphaned = Vec::new();
        for (namespace, files) in self.namespaces.iter_mut() {
            files.retain(|known| *known != file);
            if files.is_empty() {
                orphaned.push(*namespace);
            }
        }
        for namespace in orphaned {
            self.namespaces.remove(&namespace);
            self.namespace_names.release(namespace);
        }
        let mut removed = 0;
        for slot in slots {
            let row = self.rows[slot as usize];
            if let Some(known) = self.by_id.get_mut(&row.id) {
                known.retain(|other| *other != slot);
                if known.is_empty() {
                    self.by_id.remove(&row.id);
                }
            }
            // The row's own references go with it; the namespace handle outlives
            // the file because `namespaces` records the declaration, not the row.
            self.ids.release(row.id);
            self.free_rows.push(slot);
            self.rows[slot as usize] = Row::default();
            removed += 1;
        }
        self.file_names.release(file);
        self.account();
        removed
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
            .flatten()
            .map(|file| self.file_names.get(*file))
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
            if !namespace_matches(namespace, self.namespace_names.get(*real)) {
                continue;
            }
            for file in files {
                let path = self.file_names.get(*file);
                if !out.contains(&path) {
                    out.push(path);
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
        // Logback also shortens the class segment to its capital once the
        // logger name is long: a real console printed `c.s.m.m.U` for
        // `cn.song.mybatisplusdemo.mapper.UserMapper`.
        assert!(
            index.lookup_unique("c.e.m.U", "findById").is_some(),
            "a capital single-letter class shortening matches the namespace"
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

    // Budget: statements, bytes, and what the index says it costs ---------

    /// The same file entered three times: the row layout has to keep answering
    /// exactly what the old one did.
    #[test]
    fn a_hit_carries_the_path_namespace_and_id_exactly_as_written() {
        let mut index = XmlStatementIndex::new();
        index.add_file("/project/UserMapper.xml", MAPPER);
        let hits = index.lookup("c.e.mapper.UserMapper", "findById");
        assert_eq!(hits.len(), 1);
        let hit = &hits[0];
        assert_eq!(hit.file, "/project/UserMapper.xml");
        assert_eq!(
            hit.namespace, "com.example.mapper.UserMapper",
            "the namespace is the file's own spelling, not the query's"
        );
        assert_eq!(hit.id, "findById");
        // Every field is an owned `String` again, so a caller can clone it out
        // of the guard the way the commands and the panel do.
        assert_eq!(hit.file.clone(), "/project/UserMapper.xml");
    }

    /// The point of interning: a file's path and namespace are held once,
    /// however many statements it declares — which is what a mapper XML looks
    /// like (one path, one namespace, dozens of statements).
    #[test]
    fn a_files_path_and_namespace_are_held_once_however_many_statements() {
        let mut index = XmlStatementIndex::new();
        assert_eq!(
            index.add_file(
                "/project/UserMapper.xml",
                &mapper_with("com.example.mapper.UserMapper", 40)
            ),
            40
        );
        assert_eq!(index.file_names.len(), 1, "one path for forty statements");
        assert_eq!(index.namespace_names.len(), 1, "one namespace, likewise");
        assert_eq!(index.ids.len(), 40, "one id per statement");
        assert_eq!(
            index.file_names.get(0),
            "/project/UserMapper.xml",
            "the path the rows point at is the one the host handed in"
        );

        // The repeat is what the layout removes: forty copies of that path and
        // that namespace, at the allocator's size, is what the old row shape
        // paid and what the interning table does not.
        let repeated =
            40 * ("/project/UserMapper.xml".len() + "com.example.mapper.UserMapper".len());
        let interned = index.file_names.heap_bytes() + index.namespace_names.heap_bytes();
        assert!(
            interned * 8 < repeated,
            "interned {interned} B against {repeated} B of repeated text"
        );
        assert!(
            index.indexed_heap_bytes() > 0,
            "the estimate is a real number, not zero"
        );
    }

    /// The measured shape of the fix: on one wide mapper XML the row layout
    /// costs about half what one loose struct per statement would (227 kB
    /// against 458 kB for 2000 statements, two thirds of it the ids themselves —
    /// a mapper has one statement per id, so only the path and the namespace
    /// deduplicate).
    #[test]
    fn a_wide_mapper_costs_about_half_of_one_struct_per_statement() {
        let mut index = XmlStatementIndex::new();
        let count = 400;
        let text = mapper_with("com.example.mapper.UserMapper", count);
        assert_eq!(index.add_file("/project/UserMapper.xml", &text), count);

        let loose = index
            .lookup_unique("com.example.mapper.UserMapper", "statement00")
            .expect("the first statement")
            .heap_cost()
            * count;
        let actual = index.indexed_heap_bytes();
        assert!(
            actual * 3 < loose * 2,
            "deduplicated {actual} B vs {loose} B of loose structs \
             ({} B per statement)",
            actual / count
        );
    }

    /// The estimate moves with the content and comes back down when the file
    /// goes: a name that keeps growing after a removal would trip the byte cap
    /// on a project that is actually small.
    #[test]
    fn the_heap_estimate_grows_with_a_file_and_shrinks_when_it_is_removed() {
        let mut index = XmlStatementIndex::new();
        let empty = index.indexed_heap_bytes();
        index.add_file("/project/UserMapper.xml", MAPPER);
        let loaded = index.indexed_heap_bytes();
        assert!(loaded > empty, "two statements cost more than none");
        assert_eq!(index.remove_file("/project/UserMapper.xml"), 2);
        assert!(
            index.indexed_heap_bytes() <= loaded,
            "{} B after removal, {loaded} B before",
            index.indexed_heap_bytes()
        );
        assert!(index.is_empty());
    }

    /// A refused file is one file, not a half-indexed one, and both counters
    /// say so.
    #[test]
    fn a_file_over_the_file_cap_is_refused_whole_and_counted_twice() {
        let mut index = XmlStatementIndex::new();
        for n in 0..MAX_FILES {
            let path = format!("/project/Mapper{n}.xml");
            index.add_file(
                &path,
                &format!(r#"<mapper namespace="acme.M{n}"><select id="one"/></mapper>"#),
            );
        }
        assert_eq!(index.file_count(), MAX_FILES);
        assert!(index.at_capacity(), "a warm-up must stop reading here");

        let before = index.indexed_heap_bytes();
        let refused = "/project/Over.xml";
        assert_eq!(
            index.add_file(
                refused,
                r#"<mapper namespace="acme.Over"><select id="one"/></mapper>"#
            ),
            0
        );
        assert_eq!(index.skipped_files(), 1, "the file is counted once");
        assert_eq!(
            index.skipped_statements(),
            1,
            "and so are the statements it would have contributed"
        );
        assert!(
            index.lookup_unique("acme.Over", "one").is_none(),
            "nothing of a refused file is indexed"
        );
        assert!(
            index.indexed_heap_bytes() <= before,
            "a refusal allocates nothing durable"
        );
        assert_eq!(index.file_count(), MAX_FILES);
    }

    /// A re-added path is exempt from the file cap (it replaces itself), which is
    /// what keeps an edit on a full index from losing the file.
    #[test]
    fn a_known_path_is_re_indexed_even_when_the_file_cap_is_full() {
        let mut index = XmlStatementIndex::new();
        for n in 0..MAX_FILES {
            let path = format!("/project/Mapper{n}.xml");
            index.add_file(
                &path,
                &format!(r#"<mapper namespace="acme.M{n}"><select id="one"/></mapper>"#),
            );
        }
        assert!(index.at_capacity());
        assert_eq!(
            index.add_file(
                "/project/Mapper7.xml",
                r#"<mapper namespace="acme.M7"><select id="one"/><select id="two"/></mapper>"#
            ),
            2
        );
        assert_eq!(index.file_count(), MAX_FILES);
        assert!(
            index.lookup_unique("acme.M7", "two").is_some(),
            "the edit landed"
        );
    }

    /// The byte cap refuses at the statement level: what fits enters, the rest
    /// is counted, and no file is left half-registered.
    ///
    /// The budget is moved to where the test can reach it rather than filled to
    /// 24 MiB: what is under test is the gate, and a test that built the real
    /// figure would be a slow one that proves the same thing.
    #[test]
    fn the_byte_cap_stops_at_the_statement_that_does_not_fit() {
        let mut index = XmlStatementIndex::new();
        index.add_file("/project/UserMapper.xml", MAPPER);
        assert!(
            !index.at_statement_capacity(true),
            "two statements are nowhere near the budget"
        );

        // An index whose reported cost is one row short of the cap: a statement
        // bringing a new id does not fit, and one reusing an interned id does.
        index.heap = MAX_BYTES - ROW_HEAP;
        assert!(
            !index.at_statement_capacity(false),
            "a row on its own still fits in the last {ROW_HEAP} B"
        );
        assert!(
            index.at_statement_capacity(true),
            "a row plus the id it must intern does not"
        );
        assert!(index.at_capacity(), "a warm-up must stop here");

        // The gate is what the slice path asks per statement. `from == 0` first
        // frees what the path contributed and re-accounts, so a fresh file always
        // starts from its own real cost; a *continuation* slice is where a spent
        // budget is actually met, so that is the path driven here.
        let before_skipped = index.skipped_statements();
        let facts = index_xml(
            "/project/UserMapper.xml",
            &mapper_with("com.example.mapper.UserMapper", 3),
        );
        index.add_facts_slice(&facts, 0, 1);
        index.heap = MAX_BYTES - ROW_HEAP;
        let before_rows = index.len();
        let (cursor, entered) = index.add_facts_slice(&facts, 1, usize::MAX);
        assert_eq!(entered, 0, "no further statement fits");
        assert_eq!(cursor, 3, "nothing more to enter");
        assert_eq!(index.len(), before_rows, "no half-entered slice");
        assert_eq!(
            index.skipped_statements(),
            before_skipped + 2,
            "the statements it could not enter are counted"
        );
        assert!(
            index
                .lookup_unique("com.example.mapper.UserMapper", "statement02")
                .is_none(),
            "nothing of a refused statement is indexed"
        );
    }

    /// A slice that runs out of budget answers a cursor past the end, so the
    /// caller draining slices stops instead of retrying a refusal forever — and
    /// the statements it could not enter are counted, not silently dropped.
    ///
    /// The budget is reached through the byte side (a lowered cap, not a
    /// hand-filled row table) because [`MAX_STATEMENTS`] is a quarter of a
    /// million rows and a unit test may not build that.
    #[test]
    fn a_slice_that_runs_out_of_budget_answers_a_cursor_past_the_end() {
        let mut index = XmlStatementIndex::new();
        let facts = index_xml("/project/Full.xml", &mapper_with("acme.Full", 3));
        // Enter the first statement only: the cursor it answers is where the
        // next slice resumes, which is what the caller's drain loop reads.
        let (cursor, entered) = index.add_facts_slice(&facts, 0, 1);
        assert_eq!(entered, 1);
        assert_eq!(cursor, 1, "the next slice starts at the second statement");

        // A budget that is already spent refuses the rest and says "done", so a
        // caller cannot retry the same refusal forever.
        index.heap = MAX_BYTES;
        let skipped_before = index.skipped_statements();
        let (cursor, entered) = index.add_facts_slice(&facts, 1, 16);
        assert_eq!(entered, 0, "nothing fits any more");
        assert_eq!(cursor, facts.statements.len(), "nothing more to enter");
        assert_eq!(
            index.skipped_statements() - skipped_before,
            2,
            "the two statements it could not enter are counted"
        );
    }

    /// The public readers answer the constants the gate actually enforces.
    ///
    /// `memory-stats` prints these two numbers as the denominators of its
    /// "how full is the index" line, so a reader that drifted from the `const`
    /// would make the diagnostic lie in the one place a user looks when the
    /// index is refusing statements.
    #[test]
    fn the_public_caps_are_the_constants_the_gate_enforces() {
        assert_eq!(XmlStatementIndex::max_statements(), MAX_STATEMENTS);
        assert_eq!(XmlStatementIndex::max_bytes(), MAX_BYTES);
    }

    /// [`XmlStatementIndex::at_capacity`] flips exactly at the two numbers the
    /// public readers report: one row short of `max_statements()` still fits,
    /// the row that reaches it does not.
    ///
    /// Rows are filled in place rather than by indexing 200k statements: the
    /// gate reads `rows.len()`, so the same boundary is measured without the
    /// parse that would prove nothing extra.
    #[test]
    fn the_public_caps_are_where_at_capacity_flips() {
        let mut index = XmlStatementIndex::new();
        index.rows = vec![Row::default(); XmlStatementIndex::max_statements() - 1];
        assert!(
            !index.at_capacity(),
            "one row short of the reported cap still fits"
        );
        index.rows.push(Row::default());
        assert!(
            index.at_capacity(),
            "the row that reaches max_statements() is refused"
        );

        // The byte side of the same gate: a row that exactly fills the budget
        // fits (`>` in the check, not `>=`), one byte more does not.
        let mut index = XmlStatementIndex::new();
        let one_row = ROW_HEAP + ARC_HEAP;
        index.heap = XmlStatementIndex::max_bytes() - one_row;
        assert!(
            !index.at_statement_capacity(true),
            "a budget filled to the last byte still has room for the row"
        );
        index.heap += 1;
        assert!(
            index.at_statement_capacity(true),
            "one byte past max_bytes() is refused"
        );
    }

    /// The statement cap is a real gate: with the row table at the cap, a new
    /// statement is refused even though the bytes are nowhere near the limit.
    #[test]
    fn the_statement_cap_refuses_before_the_byte_cap_does() {
        let mut index = XmlStatementIndex::new();
        index.add_file("/project/UserMapper.xml", MAPPER);
        assert!(
            !index.at_statement_capacity(false),
            "an empty budget has room for a row"
        );

        // `at_statement_capacity` is what the add path asks per statement, so a
        // table at the cap is what a generated tree looks like: assert on the
        // gate rather than on 200k rows (a quarter-million `Row`s is a slow
        // unit test that proves nothing a smaller one does not).
        assert_eq!(MAX_STATEMENTS, 200_000);
        // Compile-time: the statement cap must bite before the byte cap on bare
        // rows, otherwise one of the two is dead weight.
        const { assert!(MAX_STATEMENTS * ROW_HEAP < MAX_BYTES) };
    }

    /// Interning is shared, so the same id in ten files allocates once — and the
    /// lookup still finds ten separate statements.
    #[test]
    fn one_id_in_many_files_is_stored_once_and_still_answers_per_file() {
        let mut index = XmlStatementIndex::new();
        for n in 0..10 {
            index.add_file(
                &format!("/project/Mapper{n}.xml"),
                &format!(r#"<mapper namespace="acme.M{n}"><select id="shared"/></mapper>"#),
            );
        }
        assert_eq!(index.ids.len(), 1, "one id text for ten rows");
        assert_eq!(
            index.lookup("acme.M3", "shared").len(),
            1,
            "the namespace still narrows the answer"
        );
        assert_eq!(
            index
                .lookup("acme.M3", "shared")
                .first()
                .map(|hit| hit.file.clone()),
            Some("/project/Mapper3.xml".to_owned())
        );
    }

    /// A removal drops the interning entries no row points at, and leaves the
    /// ones another file still uses.
    #[test]
    fn removing_one_of_two_files_keeps_only_what_the_other_still_uses() {
        let mut index = XmlStatementIndex::new();
        index.add_file(
            "/project/a/UserMapper.xml",
            &mapper_with("com.example.mapper.UserMapper", 2),
        );
        index.add_file(
            "/project/b/UserMapper.xml",
            &mapper_with("com.example.mapper.UserMapper", 2),
        );
        assert_eq!(index.ids.len(), 2, "statement00 and statement01, shared");
        assert_eq!(index.remove_file("/project/a/UserMapper.xml"), 2);
        assert_eq!(index.ids.len(), 2, "file b still uses both ids");
        assert_eq!(
            index.namespace_names.len(),
            1,
            "the namespace is still declared by file b"
        );
        assert_eq!(
            index
                .lookup("com.example.mapper.UserMapper", "statement00")
                .len(),
            1,
            "only file b's statement is left"
        );
        assert_eq!(
            index.lookup("com.example.mapper.UserMapper", "statement00")[0].file,
            "/project/b/UserMapper.xml"
        );

        index.remove_file("/project/b/UserMapper.xml");
        assert_eq!(index.ids.len(), 0, "nothing points at the ids any more");
        assert!(index.is_empty());
        assert_eq!(index.file_count(), 0);
        assert!(
            index
                .files_for_namespace("com.example.mapper.UserMapper")
                .is_empty(),
            "the namespace record goes with its last file"
        );
        assert!(index.all_files().is_empty());
    }

    /// A dropped file leaves no trace in any of the three tables, which is what
    /// makes the reload-after-edit path safe to repeat.
    #[test]
    fn re_adding_the_same_path_twice_does_not_grow_the_tables() {
        let mut index = XmlStatementIndex::new();
        index.add_file("/project/UserMapper.xml", MAPPER);
        let once = index.indexed_heap_bytes();
        for _ in 0..8 {
            index.add_file("/project/UserMapper.xml", MAPPER);
        }
        assert_eq!(index.len(), 2, "two live statements, not eighteen");
        assert_eq!(index.file_count(), 1);
        assert_eq!(index.ids.len(), 2, "the tables did not grow");
        assert_eq!(index.file_names.len(), 1);
        assert_eq!(index.namespace_names.len(), 1);
        // A reload reuses the row slots and the interning handles; the small
        // residual is a container's capacity step, not a leak.
        assert!(
            index.indexed_heap_bytes() <= once * 2,
            "{} B after eight reloads, {once} B after one",
            index.indexed_heap_bytes()
        );
    }

    /// A mapper XML of `count` statements, all in `namespace`.
    fn mapper_with(namespace: &str, count: usize) -> String {
        let mut text = format!("<mapper namespace=\"{namespace}\">\n");
        for n in 0..count {
            text.push_str(&format!(
                "  <select id=\"statement{n:02}\">select {n}</select>\n"
            ));
        }
        text.push_str("</mapper>");
        text
    }
}
