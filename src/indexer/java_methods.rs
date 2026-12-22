//! Text-only Java method index: `class#method` → file:line, without PSI.
//!
//! The platform exposes no type resolution to the plugin, so the only way to
//! point at the method a log row or a mapper statement came from is to read
//! Java sources as text. This module does exactly that and nothing else:
//!
//! - `package` + top-level `class` / `interface` / `enum` / `record` +
//!   nested types → fully qualified names;
//! - member-level method declarations (modifiers, generics, `throws`,
//!   `@Override`) → name, line, parameter count;
//! - comments, string literals, char literals and text blocks (`"""…"""`) are
//!   skipped, so a method name mentioned in prose or in a SQL string is never
//!   a hit.
//!
//! It is a scanner, not a parser: a truncated or syntactically broken file is
//! skipped and counted, never a panic. Everything operates on `&str` handed in
//! by the host (the crate is wasm; there is no file system here), and the
//! budget mirrors the document indexer's own (2 MiB a document).
//!
//! ## Matching is conservative
//!
//! Lookups never pick one of several candidates. Spring shortens package
//! prefixes in the logger name (`com.example.myapp` → `c.e.m`), so a class is
//! matched segment-wise from the right: a written segment that is a single
//! letter matches a real segment starting with that letter, everything else
//! must be equal. Ambiguity (two `UserMapper` types, an overload set) yields
//! more than one location; [`JavaMethodIndex::lookup_unique`] then answers
//! `None` instead of guessing.

use std::collections::{HashMap, HashSet};

use serde::{Deserialize, Serialize};

use crate::core::log::SourceRef;

use super::JavaFacts;

/// Keyword-led statements that are not method declarations.
const NOT_METHODS: [&str; 12] = [
    "if",
    "for",
    "while",
    "switch",
    "catch",
    "new",
    "return",
    "super",
    "this",
    "try",
    "synchronized",
    "assert",
];

/// Caps for one project's Java index.
///
/// The per-file cap is the document indexer's own 2 MiB. The totals are two
/// different questions: [`Self::max_files`] bounds how many files the index
/// tracks, [`Self::max_heap_bytes`] bounds what the index may keep on the wasm
/// heap. Only the second one stops the 256 MiB trap — the source-text total
/// ([`Self::max_total_bytes`]) says how much input was read, and a scanned file
/// costs more heap than the text it came from (see [`heap_cost`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct JavaIndexBudget {
    pub max_files: usize,
    pub max_file_bytes: usize,
    pub max_total_bytes: usize,
    /// What the index's own structures may occupy, estimated by [`heap_cost`].
    ///
    /// The host gives the whole instance 256 MiB (`src/mem.rs`), the panel
    /// buffer and the XML index share it, and wasm linear memory never shrinks,
    /// so the Java index gets a quarter of it: 64 MiB is ~200k method
    /// declarations at the settled per-row cost, which the demo project
    /// (≈500k declarations) is cut down to instead of taking the heap with it.
    pub max_heap_bytes: usize,
}

impl Default for JavaIndexBudget {
    fn default() -> Self {
        Self {
            max_files: 20000,
            max_file_bytes: 2 * 1024 * 1024,
            // Kept for the `index-stats` reading (how much source the index
            // covers), no longer a refusal: the heap cap below is the gate.
            max_total_bytes: 256 * 1024 * 1024,
            max_heap_bytes: 64 * 1024 * 1024,
        }
    }
}

/// Estimated wasm-heap cost of one method row plus the strings it owns.
///
/// The row is priced the way the dedup tables store it, on wasm32 (`usize` /
/// pointer 4 B, a `u32` 4 B, a `Box<str>` 8 B, a `String` 12 B):
///
/// * the compact row is 6 × `u32` = 24 B — path id, class id, name id,
///   line, character, arity (plus the 4 B `Option` tag the slot still carries);
/// * the method name is the one string a row owns: 8 B of `Box<str>` header
///   plus `method_len` bytes;
/// * 8 B for its entry in `by_method`'s bucket, and 8 B for the same entry in
///   `FileSlot.methods`;
/// * 16 B of allocator headroom (dlmalloc's header, alignment, slack), which is
///   also what keeps the estimate on the safe side of the real allocation.
///
/// `file_len` / `fqn_len` / `simple_len` are the lengths of the strings the row
/// *reaches*, not copies: they cost the file once, in the dedup tables, and
/// `heap_cost` is called once per row to price the row's own share of them
/// (`ROWS_PER_FILE_SHARE` below amortises that share away from pure per-row
/// geometry). Before the dedup tables each of the four fields was a `String` of
/// its own — 4 × 12 B of headers plus every character, ~300 B a row — which is
/// what this function is measuring against.
fn heap_cost(file_len: usize, fqn_len: usize, simple_len: usize, method_len: usize) -> usize {
    // The row, its name, its two index slots and the allocator's slack.
    let row = 24 + 8 + method_len + 8 + 8 + 16;
    // The dedup tables hold one copy of the path and of each class name per
    // file, so a row's share of them is amortised: the entry is 8 B of header
    // plus the characters, divided across the rows of the file. A file with a
    // single method pays it whole; a file with a thousand barely notices.
    let shared = (file_len + 8) + (fqn_len + 8) + (simple_len + 8);
    row + shared / ROWS_PER_FILE_SHARE
}

/// Divisor for the per-file strings in [`heap_cost`], so a row's share of the
/// dedup tables is an amortised fraction rather than a full copy.
///
/// It is a constant rather than "the file's real row count" because the price
/// has to be computable before a file is stored (the budget gate runs on facts
/// that are not in the index yet). 16 matches the demo project's average
/// methods per file; being slightly pessimistic for small files is the safe
/// direction, since the alternative is a trap the plugin cannot recover from.
const ROWS_PER_FILE_SHARE: usize = 16;

/// One file's accounting, so a reload can drop exactly its methods.
#[derive(Debug, Clone, Default)]
struct FileSlot {
    bytes: usize,
    methods: Vec<u32>,
    /// `(simple, fqn)` of every type the file declared.
    declared: Vec<(String, String)>,
    /// The class locations this file declared, removed with it.
    class_fqns: Vec<String>,
}

/// The one copy of every path / fully qualified class / simple class name the
/// index holds, and a compact row's way of naming one.
///
/// The point of the whole structure: a file with forty methods used to carry
/// forty copies of its own path (55 characters each in the demo project) and
/// forty of the same `com.acme.mapper.UserMapper`. Now the path is stored once
/// per file, the class names once per distinct type, and a
/// [`CompactRow`] stores a `u32` id into each table.
///
/// Entries are never removed one by one — a stale id would point at the wrong
/// string the moment a table is compacted. [`JavaMethodIndex::compact`]
/// rebuilds the tables from the rows it keeps, so what remains is exactly what
/// some live row still names.
#[derive(Debug, Clone, Default)]
struct Interned {
    /// Path → id, so re-indexing the same path reuses its entry.
    files: Vec<Box<str>>,
    file_ids: HashMap<Box<str>, u32>,
    /// Fully qualified type names (`com.acme.mapper.UserMapper`).
    classes: Vec<Box<str>>,
    class_ids: HashMap<Box<str>, u32>,
    /// Simple type names (`UserMapper`), one per distinct nested type too.
    simples: Vec<Box<str>>,
    simple_ids: HashMap<Box<str>, u32>,
    /// Method names, shared by every row and by `by_method`'s key.
    names: Vec<Box<str>>,
    name_ids: HashMap<Box<str>, u32>,
}

/// One dedup table after a compaction: its surviving entries, the text → id
/// map rebuilt for exactly those, and the old id → new id map the caller applies
/// to its rows and lookup maps.
///
/// An alias, not a struct: the three move together and nothing reads them apart,
/// and a named tuple would only add `.0`/`.1` at every call site.
type RebuiltTable = (Vec<Box<str>>, HashMap<Box<str>, u32>, HashMap<u32, u32>);

impl Interned {
    /// The id of `value` in `table`, adding it when it is new.
    fn intern(value: &str, table: &mut Vec<Box<str>>, ids: &mut HashMap<Box<str>, u32>) -> u32 {
        if let Some(id) = ids.get(value) {
            return *id;
        }
        let id = table.len() as u32;
        let entry: Box<str> = value.into();
        table.push(entry.clone());
        ids.insert(entry, id);
        id
    }

    fn file(&mut self, path: &str) -> u32 {
        Self::intern(path, &mut self.files, &mut self.file_ids)
    }

    fn class(&mut self, fqn: &str) -> u32 {
        Self::intern(fqn, &mut self.classes, &mut self.class_ids)
    }

    fn simple(&mut self, name: &str) -> u32 {
        Self::intern(name, &mut self.simples, &mut self.simple_ids)
    }

    fn name(&mut self, name: &str) -> u32 {
        Self::intern(name, &mut self.names, &mut self.name_ids)
    }

    fn file_str(&self, id: u32) -> &str {
        self.files.get(id as usize).map_or("", |s| s)
    }

    fn class_str(&self, id: u32) -> &str {
        self.classes.get(id as usize).map_or("", |s| s)
    }

    fn simple_str(&self, id: u32) -> &str {
        self.simples.get(id as usize).map_or("", |s| s)
    }

    fn name_str(&self, id: u32) -> &str {
        self.names.get(id as usize).map_or("", |s| s)
    }

    /// Drops every entry no longer named by `kept`, answers the old id → new id
    /// map the caller applies to its rows and lookup maps.
    ///
    /// One pass per table, no per-row clone of a `String`: only the entries that
    /// survived are copied, and the rows themselves are plain numbers.
    fn rebuild(table: &[Box<str>], kept: &HashSet<u32>) -> RebuiltTable {
        let mut fresh: Vec<Box<str>> = Vec::with_capacity(kept.len());
        let mut ids: HashMap<Box<str>, u32> = HashMap::with_capacity(kept.len());
        let mut remap: HashMap<u32, u32> = HashMap::with_capacity(kept.len());
        let mut old: Vec<u32> = kept.iter().copied().collect();
        old.sort_unstable();
        for id in old {
            let Some(entry) = table.get(id as usize) else {
                continue;
            };
            let new_id = fresh.len() as u32;
            fresh.push(entry.clone());
            ids.insert(entry.clone(), new_id);
            remap.insert(id, new_id);
        }
        (fresh, ids, remap)
    }
}

/// One method declaration, stored as four integers into [`Interned`] plus its
/// three numbers.
///
/// 24 bytes: the path, the type and the method name are ids, not strings. The
/// public shape a caller sees is still [`JavaMethodLocation`], which
/// [`JavaMethodIndex::location`] builds on demand.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct CompactRow {
    /// Id into [`Interned::files`].
    file: u32,
    /// Id into [`Interned::classes`] (the fully qualified name).
    class: u32,
    /// Id into [`Interned::simples`] (the last segment).
    simple: u32,
    /// Id into [`Interned::names`].
    name: u32,
    line: u32,
    character: u32,
    arity: u32,
}

/// One method declaration, as the text states it.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct JavaMethodLocation {
    /// Path exactly as the host handed it in.
    pub file: String,
    /// `com.acme.mapper.UserMapper`, nested types joined with `.`.
    pub fqn: String,
    /// Last segment of [`Self::fqn`].
    pub class_simple: String,
    pub method: String,
    /// 0-based, the same convention as `Position::line` (`Range`).
    pub line: u32,
    /// UTF-16 column of the declaration name, so the caret lands on the name.
    pub character: u32,
    /// Declared parameter count, which is what tells overloads apart.
    pub arity: usize,
}

impl JavaMethodLocation {
    /// 1-based line, for anything a human reads (`Foo.java:42`).
    pub fn display_line(&self) -> u32 {
        self.line + 1
    }
}

/// A type declaration found while scanning one file.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum TypeKind {
    Class,
    Interface,
    Enum,
    Record,
}

/// A type declaration's file position: the mapper-interface jump target.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct JavaClassLocation {
    pub file: String,
    /// Fully qualified name (`com.acme.mapper.UserMapper`).
    pub fqn: String,
    pub class_simple: String,
    /// 0-based line of the type name.
    pub line: u32,
    /// UTF-16 column of the type name.
    pub character: u32,
}

/// The resolved method/class index of one project.
///
/// Rows are [`CompactRow`]s into [`Self::interned`]; a [`JavaMethodLocation`]
/// (the public, owned shape) is built only where an answer is returned.
#[derive(Debug, Clone, Default)]
pub struct JavaMethodIndex {
    budget: JavaIndexBudget,
    /// The one copy of every string the rows name.
    interned: Interned,
    /// Method slots; `None` is a row dropped by [`Self::remove_file`].
    methods: Vec<Option<CompactRow>>,
    /// `name id` → slots. Keyed by the bare name because a class is matched
    /// segment-wise afterwards: that makes a lookup cost "methods with this name",
    /// not "every class in the project". The key is an id into
    /// [`Interned::names`], so no row clones a name.
    by_method: HashMap<u32, Vec<u32>>,
    /// `Simple` → fully qualified names, including types that declare no
    /// method (a marker interface still resolves).
    classes: HashMap<String, Vec<String>>,
    /// FQN → declaration position, for the `<mapper namespace>` jump.
    class_locations: HashMap<String, JavaClassLocation>,
    files: HashMap<String, FileSlot>,
    bytes: usize,
    /// Running total of [`heap_cost`] over every live entry, kept in step by
    /// [`Self::store`], [`Self::append_locations`] and [`Self::remove_file`].
    heap: usize,
    dead: usize,
    skipped: usize,
}

impl JavaMethodIndex {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn with_budget(budget: JavaIndexBudget) -> Self {
        Self {
            budget,
            ..Self::default()
        }
    }

    /// Number of live method declarations.
    pub fn len(&self) -> usize {
        self.methods.len() - self.dead
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Files currently contributing to the index.
    pub fn file_count(&self) -> usize {
        self.files.len()
    }

    /// Files refused by the budget, the exclusion list, or truncated syntax.
    pub fn skipped_files(&self) -> usize {
        self.skipped
    }

    /// Bytes of source text currently indexed.
    pub fn indexed_bytes(&self) -> usize {
        self.bytes
    }

    /// Estimated wasm-heap bytes the index holds right now (see [`heap_cost`]).
    ///
    /// This is what [`JavaIndexBudget::max_heap_bytes`] bounds, and what
    /// `index-stats` / `memory-stats` report: the source-text total
    /// ([`Self::indexed_bytes`]) says how much input was read, this says what
    /// it costs.
    pub fn indexed_heap_bytes(&self) -> usize {
        self.heap
    }

    /// Indexes one Java source. Returns how many methods it added.
    ///
    /// Re-adding the same path replaces that file's methods. A path outside the
    /// rules (not `.java`, excluded directory, over budget) adds nothing and
    /// counts as skipped.
    pub fn add_file(&mut self, path: &str, text: &str) -> usize {
        if !path.to_ascii_lowercase().ends_with(".java") || excluded_path(path) {
            self.skipped += 1;
            return 0;
        }
        if !self.within_file_budget(path, text.len()) {
            self.skipped += 1;
            return 0;
        }

        let (locations, declared, class_locations, truncated) = scan_file(path, text);
        if truncated {
            self.skipped += 1;
        }
        // The heap gate needs the scan's result (its cost, not the text length),
        // so it is decided here: a file that would push the index past
        // `max_heap_bytes` is dropped whole and counted, never half-entered.
        if !self.within_heap_budget(path, &locations, &class_locations) {
            self.skipped += 1;
            return 0;
        }
        if self.files.contains_key(path) {
            self.remove_file(path);
        }
        self.store(path, text.len(), locations, declared, class_locations)
    }

    /// Indexes facts the document graph already parsed, so one document costs
    /// one parse (T-D308 §1.B).
    ///
    /// Only valid when [`facts_cover_file`] says those facts describe everything
    /// the file declares; otherwise the caller keeps [`Self::add_file`], whose
    /// recursive scan also reaches nested types and enum bodies.
    ///
    /// Answers how many locations it entered.
    pub fn add_facts(&mut self, facts: &JavaFacts, text_len: usize) -> usize {
        self.add_facts_slice(facts, text_len, 0, usize::MAX).1
    }

    /// Enters up to `limit` of `facts`' method locations, starting at method
    /// index `from`, and answers `(the index to continue from, how many were
    /// entered)`.
    ///
    /// `from == 0` replaces what the path contributed before, exactly like
    /// [`Self::add_facts`]; a later slice appends to that same file slot. A
    /// method-dense document (a generated example class declares a thousand
    /// methods) is then entered in bounded pieces across several index calls
    /// instead of one long pass — the only way to keep a single
    /// `documentIndexers` call off the thread long enough for a gutter request
    /// to be answered inside the host's 50 ms soft budget (see
    /// [`super::budget`]).
    ///
    /// `next >= facts.methods.len()` means the document is complete.
    pub fn add_facts_slice(
        &mut self,
        facts: &JavaFacts,
        text_len: usize,
        from: usize,
        limit: usize,
    ) -> (usize, usize) {
        let total = facts.methods.len();
        let path = facts.path.as_str();
        if from == 0 {
            if !path.to_ascii_lowercase().ends_with(".java") || excluded_path(path) {
                self.skipped += 1;
                return (total, 0);
            }
            if !self.within_file_budget(path, text_len) {
                self.skipped += 1;
                return (total, 0);
            }
        } else if !self.files.contains_key(path) {
            // A continuation has nothing to append to: the file slot went away
            // between calls (the index was cleared), and re-registering here
            // would reset what the first slice recorded.
            return (total, 0);
        }
        let Some(fqn) = facts.fqn.as_deref() else {
            if from == 0 {
                self.store(path, text_len, Vec::new(), Vec::new(), Vec::new());
            }
            return (total, 0);
        };
        let simple = facts
            .type_name
            .as_ref()
            .map(|name| name.name.as_str())
            .unwrap_or_else(|| fqn.rsplit('.').next().unwrap_or(fqn));
        if from == 0 {
            // The whole document is priced before a single location is entered:
            // facts are already in hand, so a document that cannot fit is
            // refused here rather than entered in pieces until the heap cap
            // trips (a half-entered document would lose jump targets silently).
            // Nothing is interned for a refused document either.
            let planned: Vec<JavaMethodLocation> = facts
                .methods
                .iter()
                .filter(|method| method.name.name != simple)
                .map(|method| JavaMethodLocation {
                    file: path.to_owned(),
                    fqn: fqn.to_owned(),
                    class_simple: simple.to_owned(),
                    method: method.name.name.clone(),
                    line: method.name.range.start.line,
                    character: method.name.range.start.character,
                    arity: method.params.len(),
                })
                .collect();
            let class_location = JavaClassLocation {
                file: path.to_owned(),
                fqn: fqn.to_owned(),
                class_simple: simple.to_owned(),
                line: facts
                    .type_name
                    .as_ref()
                    .map_or(0, |name| name.range.start.line),
                character: facts
                    .type_name
                    .as_ref()
                    .map_or(0, |name| name.range.start.character),
            };
            let fits =
                self.within_heap_budget(path, &planned, std::slice::from_ref(&class_location));
            drop(planned);
            if !fits {
                self.skipped += 1;
                return (total, 0);
            }
        }
        if from == 0 {
            // The type itself is one location, and it is what the XML namespace
            // and the class row jump to: it goes in with the first slice so a
            // document is navigable before its methods are.
            let (line, character) = facts
                .type_name
                .as_ref()
                .map(|name| (name.range.start.line, name.range.start.character))
                .unwrap_or((0, 0));
            let declared = vec![(simple.to_owned(), fqn.to_owned())];
            let class_locations = vec![JavaClassLocation {
                file: path.to_owned(),
                fqn: fqn.to_owned(),
                class_simple: simple.to_owned(),
                line,
                character,
            }];
            self.store(path, text_len, Vec::new(), declared, class_locations);
        }
        let mut rows = Vec::new();
        let mut at = from.min(total);
        while at < total && rows.len() < limit {
            let method = &facts.methods[at];
            at += 1;
            if method.name.name == simple {
                // The constructor is the type's own location, already entered.
                continue;
            }
            rows.push((method.name.name.as_str(), method));
        }
        let entered = rows.len();
        self.append_rows(path, fqn, simple, rows);
        (at, entered)
    }

    /// Appends method rows to a file [`Self::store`] already registered.
    ///
    /// The strings enter the dedup tables here; the rows themselves are four
    /// integers each.
    fn append_rows<'a>(
        &mut self,
        path: &str,
        fqn: &str,
        simple: &str,
        rows: Vec<(&'a str, &'a super::java::JavaMethod)>,
    ) {
        if rows.is_empty() && !self.files.contains_key(path) {
            return;
        }
        // Charged exactly like `store` charges (same `heap_cost`, same dedup
        // rule), so the running total keeps matching what `slot_heap` releases.
        // The path and the type names were already paid for by the `store` that
        // created this slot: a slice adds rows, their `u32` slot entries, and the
        // dedup entry of a name no earlier row used.
        let mut added = rows.len() * std::mem::size_of::<u32>();
        let file = self.interned.file(path);
        let class = self.interned.class(fqn);
        let simple_id = self.interned.simple(simple);
        let mut slots: Vec<u32> = Vec::with_capacity(rows.len());
        for (name, method) in rows {
            added += heap_cost(path.len(), fqn.len(), simple.len(), name.len());
            if !self.interned.name_ids.contains_key(name) {
                added += name.len() + std::mem::size_of::<Box<str>>();
            }
            let name_id = self.interned.name(name);
            let index = self.methods.len() as u32;
            self.by_method.entry(name_id).or_default().push(index);
            self.methods.push(Some(CompactRow {
                file,
                class,
                simple: simple_id,
                name: name_id,
                line: method.name.range.start.line,
                character: method.name.range.start.character,
                arity: method.params.len() as u32,
            }));
            slots.push(index);
        }
        let Some(mut slot) = self.files.remove(path) else {
            // The slot went away between slices: the rows still answer (they are
            // in `methods`), but nothing records them for a later removal, so
            // they are dropped again to keep the index consistent.
            for index in slots {
                if let Some(entry) = self.methods.get_mut(index as usize)
                    && entry.take().is_some()
                {
                    self.dead += 1;
                }
            }
            return;
        };
        slot.methods.extend(slots);
        self.heap = self.heap.saturating_add(added);
        self.files.insert(path.to_owned(), slot);
    }

    /// The limits decidable *before* the text is scanned: the per-file cap and
    /// the file count.
    ///
    /// A file already in the index never counts against [`Self::files`]: it
    /// replaces its own slot.
    fn within_file_budget(&self, path: &str, text_len: usize) -> bool {
        let known = self.files.contains_key(path);
        let too_many_files = !known && self.files.len() >= self.budget.max_files;
        text_len <= self.budget.max_file_bytes && !too_many_files
    }

    /// Whether the locations one file would add still fit
    /// [`JavaIndexBudget::max_heap_bytes`].
    ///
    /// Decided after the scan (or from the facts), because what costs heap is
    /// the row count and the strings it implies, not the text length. A path
    /// already in the index is priced net of what it currently holds: it is
    /// about to be replaced, not added to.
    ///
    /// There is no mapper exemption here. Being the XML namespace's jump target
    /// is a reason to keep a mapper past the *file-count* cap, never past the
    /// heap cap: the demo project alone has 3600 `*Mapper.java`, and letting
    /// them through is one of the two ways the plugin reached the host's 256 MiB
    /// ceiling (see `docs/开发计划/20261208-1230-T-插件内存超限崩溃-开发计划.md`).
    fn within_heap_budget(
        &self,
        path: &str,
        locations: &[JavaMethodLocation],
        class_locations: &[JavaClassLocation],
    ) -> bool {
        // A path already in the index is about to be replaced, not added to: its
        // current cost is released before the new one is charged.
        let released = self
            .files
            .get(path)
            .map_or(0, |slot| self.slot_heap(path, slot));
        let cost = Self::rows_heap(path, locations, class_locations);
        self.heap.saturating_sub(released).saturating_add(cost) <= self.budget.max_heap_bytes
    }

    /// What one file costs the index: its rows, its class declarations, and the
    /// dedup entries for its own path and class names.
    ///
    /// **One** function for the three places that price a file (the budget gate
    /// before storing, the running total while storing, and the release on
    /// removal). A second copy of this arithmetic is how a running total starts
    /// to drift from the rows it is supposed to describe.
    ///
    /// Every row is priced with its **own** type name: a file also declares
    /// nested types, and their rows answer to the nested FQN.
    fn rows_heap(
        path: &str,
        locations: &[JavaMethodLocation],
        class_locations: &[JavaClassLocation],
    ) -> usize {
        // The rows: 24 B each plus the name they own (see `heap_cost`), and one
        // `u32` each in the slot's index.
        let rows: usize = locations
            .iter()
            .map(|location| {
                heap_cost(
                    path.len(),
                    location.fqn.len(),
                    location.class_simple.len(),
                    location.method.len(),
                )
            })
            .sum::<usize>()
            + locations.len() * std::mem::size_of::<u32>();
        // The dedup tables: one entry per distinct string, charged to the file
        // that first names it (this is an estimate, so a string shared by two
        // files is charged twice rather than under-counted).
        let mut distinct: HashSet<(&str, &str, &str)> = HashSet::new();
        for location in locations {
            distinct.insert((
                location.fqn.as_str(),
                location.class_simple.as_str(),
                location.method.as_str(),
            ));
        }
        let names: usize = distinct
            .iter()
            .map(|(fqn, simple, name)| {
                fqn.len() + simple.len() + name.len() + 3 * std::mem::size_of::<Box<str>>()
            })
            .sum();
        let tables = path.len() + std::mem::size_of::<Box<str>>() + names;
        // The class declarations: `classes` (simple → fqn) holds the names, and
        // `class_locations` (fqn → position) holds one entry per declared type.
        // They describe the same declarations, so the strings are charged once
        // and each map only pays for its own keys and values.
        let declared: usize = class_locations
            .iter()
            .map(|class| {
                class.fqn.len()
                    + class.class_simple.len()
                    + path.len()
                    + 3 * std::mem::size_of::<String>()
            })
            .sum();
        // The slot itself.
        rows + tables + declared + path.len() + std::mem::size_of::<FileSlot>()
    }

    /// What one file slot currently contributes to [`Self::heap`].
    ///
    /// Priced from the rows the slot actually indexes (never from a cached
    /// number), so the bookkeeping and the rows can never drift apart and
    /// `remove_file` releases exactly what `store` charged.
    fn slot_heap(&self, path: &str, slot: &FileSlot) -> usize {
        let mut locations: Vec<JavaMethodLocation> = Vec::with_capacity(slot.methods.len());
        for index in &slot.methods {
            if let Some(row) = self.methods.get(*index as usize).and_then(Option::as_ref) {
                locations.push(self.location(row));
            }
        }
        let class_locations: Vec<JavaClassLocation> = slot
            .class_fqns
            .iter()
            .filter_map(|fqn| self.class_locations.get(fqn).cloned())
            .collect();
        Self::rows_heap(path, &locations, &class_locations)
    }

    /// Stores one file's scan result, replacing an earlier version of the same
    /// path.
    fn store(
        &mut self,
        path: &str,
        text_len: usize,
        locations: Vec<JavaMethodLocation>,
        declared: Vec<(String, String)>,
        class_locations: Vec<JavaClassLocation>,
    ) -> usize {
        // Each row names its own type: a file also declares nested types, and a
        // nested type's methods answer to the nested FQN, not the outer one.
        let added = Self::rows_heap(path, &locations, &class_locations);
        let file = self.interned.file(path);
        let mut slots = Vec::with_capacity(locations.len());
        for location in locations {
            let class = self.interned.class(&location.fqn);
            let simple_id = self.interned.simple(&location.class_simple);
            let name = self.interned.name(&location.method);
            let index = self.methods.len() as u32;
            self.by_method.entry(name).or_default().push(index);
            self.methods.push(Some(CompactRow {
                file,
                class,
                simple: simple_id,
                name,
                line: location.line,
                character: location.character,
                arity: location.arity as u32,
            }));
            slots.push(index);
        }
        for (simple, fqn) in &declared {
            let known = self.classes.entry(simple.clone()).or_default();
            if !known.contains(fqn) {
                known.push(fqn.clone());
            }
        }
        let mut class_fqns = Vec::new();
        for location in &class_locations {
            self.class_locations
                .insert(location.fqn.clone(), location.clone());
            class_fqns.push(location.fqn.clone());
        }
        self.bytes += text_len;
        self.heap = self.heap.saturating_add(added);
        self.files.insert(
            path.to_owned(),
            FileSlot {
                bytes: text_len,
                methods: slots.clone(),
                declared,
                class_fqns,
            },
        );
        slots.len()
    }

    /// Drops every method `path` contributed, leaving the rest addressable.
    pub fn remove_file(&mut self, path: &str) -> usize {
        let Some(slot) = self.files.remove(path) else {
            return 0;
        };
        self.bytes = self.bytes.saturating_sub(slot.bytes);
        let released = self.slot_heap(path, &slot);
        self.heap = self.heap.saturating_sub(released);
        for fqn in &slot.class_fqns {
            let still_declared = self
                .files
                .iter()
                .any(|(other, other_slot)| other != path && other_slot.class_fqns.contains(fqn));
            if !still_declared {
                self.class_locations.remove(fqn);
            }
        }
        for (simple, fqn) in &slot.declared {
            let still_declared = self
                .files
                .values()
                .any(|other| other.declared.iter().any(|(_, name)| name == fqn));
            if still_declared {
                continue;
            }
            if let Some(fqns) = self.classes.get_mut(simple) {
                fqns.retain(|existing| existing != fqn);
                if fqns.is_empty() {
                    self.classes.remove(simple);
                }
            }
        }
        for index in &slot.methods {
            if let Some(entry) = self.methods.get_mut(*index as usize)
                && entry.take().is_some()
            {
                self.dead += 1;
            }
        }
        if self.dead > 64 && self.dead * 2 > self.methods.len() {
            self.compact();
        }
        slot.methods.len()
    }

    /// Rewrites the rows and every lookup map without the dead entries, and
    /// drops the dedup entries no live row names any more.
    ///
    /// Pure number work: the rows are `u32`s that only need renumbering, and the
    /// dedup tables are rebuilt from the rows that survived — there is no
    /// intermediate `Vec<(String, usize)>` and no per-row `String` clone.
    fn compact(&mut self) {
        let mut methods: Vec<Option<CompactRow>> = Vec::with_capacity(self.len());
        let mut remap: HashMap<u32, u32> = HashMap::with_capacity(self.len());
        let (mut files, mut classes, mut simples, mut names) = (
            HashSet::new(),
            HashSet::new(),
            HashSet::new(),
            HashSet::new(),
        );
        for (index, row) in self.methods.iter().enumerate() {
            let Some(row) = row else {
                continue;
            };
            let new_index = methods.len() as u32;
            remap.insert(index as u32, new_index);
            methods.push(Some(*row));
            files.insert(row.file);
            classes.insert(row.class);
            simples.insert(row.simple);
            names.insert(row.name);
        }
        let (files_table, file_ids, file_remap) = Interned::rebuild(&self.interned.files, &files);
        let (classes_table, class_ids, class_remap) =
            Interned::rebuild(&self.interned.classes, &classes);
        let (simples_table, simple_ids, simple_remap) =
            Interned::rebuild(&self.interned.simples, &simples);
        let (names_table, name_ids, name_remap) = Interned::rebuild(&self.interned.names, &names);
        self.interned = Interned {
            files: files_table,
            file_ids,
            classes: classes_table,
            class_ids,
            simples: simples_table,
            simple_ids,
            names: names_table,
            name_ids,
        };
        for row in methods.iter_mut().flatten() {
            row.file = file_remap.get(&row.file).copied().unwrap_or(row.file);
            row.class = class_remap.get(&row.class).copied().unwrap_or(row.class);
            row.simple = simple_remap.get(&row.simple).copied().unwrap_or(row.simple);
            row.name = name_remap.get(&row.name).copied().unwrap_or(row.name);
        }
        self.by_method.clear();
        for (index, row) in methods.iter().enumerate() {
            if let Some(row) = row {
                self.by_method
                    .entry(row.name)
                    .or_default()
                    .push(index as u32);
            }
        }
        for slot in self.files.values_mut() {
            slot.methods = slot
                .methods
                .iter()
                .filter_map(|index| remap.get(index).copied())
                .collect();
        }
        self.methods = methods;
        self.dead = 0;
    }

    /// The public shape of one row, built on demand.
    fn location(&self, row: &CompactRow) -> JavaMethodLocation {
        JavaMethodLocation {
            file: self.interned.file_str(row.file).to_owned(),
            fqn: self.interned.class_str(row.class).to_owned(),
            class_simple: self.interned.simple_str(row.simple).to_owned(),
            method: self.interned.name_str(row.name).to_owned(),
            line: row.line,
            character: row.character,
            arity: row.arity as usize,
        }
    }

    /// Methods named by `target`, written `FQN#method` or `Simple#method`.
    ///
    /// Overloads and same-named classes all come back: the caller decides, this
    /// index never picks one.
    ///
    /// Answers owned [`JavaMethodLocation`]s: the index no longer stores one per
    /// row, so there is nothing to borrow. Every caller already cloned the two
    /// fields it used.
    pub fn lookup(&self, target: &str) -> Vec<JavaMethodLocation> {
        let Some((class, method)) = target.split_once('#') else {
            return Vec::new();
        };
        let class = class.trim();
        if class.is_empty() || method.is_empty() {
            return Vec::new();
        }
        let mut out = Vec::new();
        let mut seen: HashSet<(&str, u32)> = HashSet::new();
        let Some(name_id) = self.interned.name_ids.get(method) else {
            return Vec::new();
        };
        let Some(slots) = self.by_method.get(name_id) else {
            return out;
        };
        for slot in slots {
            let Some(Some(row)) = self.methods.get(*slot as usize) else {
                continue;
            };
            let fqn = self.interned.class_str(row.class);
            let simple = self.interned.simple_str(row.simple);
            if !class_matches(class, fqn, simple) {
                continue;
            }
            if seen.insert((self.interned.file_str(row.file), row.line)) {
                out.push(self.location(row));
            }
        }
        out
    }

    /// The single location `target` names, or `None` when the answer is
    /// ambiguous or absent. Never guesses.
    pub fn lookup_unique(&self, target: &str) -> Option<JavaMethodLocation> {
        let only = self.lookup(target);
        (only.len() == 1).then(|| only.into_iter().next()).flatten()
    }

    /// Fully qualified names `name` may denote.
    ///
    /// `name` may be a simple name (`UserMapper`), a full name, or the
    /// abbreviated prefix Spring prints in a logger name
    /// (`c.e.m.mapper.UserMapper`).
    pub fn lookup_class(&self, name: &str) -> Vec<String> {
        let name = name.trim();
        if name.is_empty() {
            return Vec::new();
        }
        let mut out: Vec<String> = Vec::new();
        if let Some(exact) = self.classes.get(name) {
            out.extend(exact.iter().cloned());
        }
        if name.contains('.') {
            // FQN or abbreviated FQN: compare segments from the right.
            for fqns in self.classes.values() {
                for fqn in fqns {
                    if out.contains(fqn) {
                        continue;
                    }
                    if dotted_suffix_matches(name, fqn) {
                        out.push(fqn.clone());
                    }
                }
            }
        }
        out.sort();
        out.dedup();
        out
    }

    /// `namespace#statementId` → Java methods: the mapper XML↔interface join.
    ///
    /// `namespace` is the interface's fully qualified name; the method is
    /// matched by name only (parameters live in XML, not in the statement id),
    /// so a statement id that overloads several methods returns them all.
    pub fn resolve_statement(
        &self,
        namespace: &str,
        statement_id: &str,
    ) -> Vec<JavaMethodLocation> {
        self.lookup(&format!("{namespace}#{statement_id}"))
    }

    /// Java methods a log row's logger-derived source points at.
    pub fn lookup_source(&self, source: &SourceRef) -> Vec<JavaMethodLocation> {
        self.lookup(&source.key())
    }

    /// The single method a log row points at, or `None` when ambiguous.
    pub fn lookup_source_unique(&self, source: &SourceRef) -> Option<JavaMethodLocation> {
        self.lookup_unique(&source.key())
    }

    /// The declaration positions of the types `namespace` names.
    pub fn class_location(&self, namespace: &str) -> Vec<&JavaClassLocation> {
        self.lookup_class(namespace)
            .into_iter()
            .filter_map(|fqn| self.class_locations.get(&fqn))
            .collect()
    }
}

/// Does `written` (FQN, simple name or abbreviated FQN) denote the class
/// `fqn` / `simple` name?
fn class_matches(written: &str, fqn: &str, simple: &str) -> bool {
    written == fqn
        || written == simple
        || (written.contains('.') && dotted_suffix_matches(written, fqn))
}

/// `written` is a suffix of `real` (segment by segment), where a single-letter
/// written segment is Spring's shortening of a longer one.
///
/// Shared with the XML statement index so both sides match a mapper name the
/// same way.
pub(crate) fn dotted_suffix_matches(written: &str, real: &str) -> bool {
    let written: Vec<&str> = written.split('.').collect();
    let real: Vec<&str> = real.split('.').collect();
    if written.len() > real.len() {
        return false;
    }
    let offset = real.len() - written.len();
    for (segment, candidate) in written.iter().zip(&real[offset..]) {
        if *segment == *candidate {
            continue;
        }
        // `c` for `com`, `e` for `example`: only a single letter shortens, and
        // only to a longer segment it starts. Logback shortens the class-name
        // segment the same way, keeping its capital (`c.s.m.m.U` for
        // `cn.song.mybatisplusdemo.mapper.UserMapper`), so the letter is
        // matched whatever its case.
        let mut chars = segment.chars();
        let only = chars.next();
        if chars.next().is_some() || only.is_none() {
            return false;
        }
        let only = only.unwrap_or('\0');
        if only.is_alphabetic() && candidate.starts_with(only) && candidate.len() > 1 {
            continue;
        }
        return false;
    }
    true
}

/// True when any path segment is a build-output or tooling directory.
fn excluded_path(path: &str) -> bool {
    super::excluded_path(path)
}

/// One file's scan result: its methods, the `(simple, fqn)` of every type it
/// declares, those types' declaration positions, and whether the text ended
/// inside a type body (a half-written file cannot be trusted).
type ScannedFile = (
    Vec<JavaMethodLocation>,
    Vec<(String, String)>,
    Vec<JavaClassLocation>,
    bool,
);

/// True when the file declares exactly one plain type and no nested type: the
/// shape [`super::index_java`] describes completely.
///
/// [`JavaMethodIndex::add_facts`] may only be used then. An enum (its constant
/// list is not a member list), a nested type, a second top-level type or an
/// unbalanced body all need [`scan_file`]'s recursive walk, so they answer
/// `false` and the caller stays with [`JavaMethodIndex::add_file`].
pub(crate) fn facts_cover_file(text: &str) -> bool {
    let bytes = text.as_bytes();
    let Some((kind, _, _, open)) = next_type_decl(text, 0, text.len()) else {
        return false;
    };
    if !matches!(
        kind,
        TypeKind::Class | TypeKind::Interface | TypeKind::Record
    ) {
        return false;
    }
    let Some(close) = matching(bytes, open) else {
        return false;
    };
    next_type_decl(text, open + 1, close).is_none()
        && next_type_decl(text, close + 1, text.len()).is_none()
}

/// Reads one file into a [`ScannedFile`].
fn scan_file(path: &str, text: &str) -> ScannedFile {
    let mut scan = FileScan {
        path,
        text,
        line_starts: {
            let mut starts = vec![0];
            starts.extend(text.match_indices('\n').map(|(at, _)| at + 1));
            starts
        },
        package: package_of(text),
        methods: Vec::new(),
        declared: Vec::new(),
        class_locations: Vec::new(),
        truncated: false,
    };
    scan.scan_types(0, text.len(), None);
    (
        scan.methods,
        scan.declared,
        scan.class_locations,
        scan.truncated,
    )
}

/// One file's scan state; a struct because the walk is recursive in two
/// dimensions (declaration regions and type bodies).
struct FileScan<'a> {
    path: &'a str,
    text: &'a str,
    /// Byte offset of every line start: computing a position costs a binary
    /// search and the line's own length, not a scan of the whole file. A large
    /// generated file has thousands of declarations, and a per-declaration scan
    /// put an index call over the provider budget.
    line_starts: Vec<usize>,
    package: Option<String>,
    methods: Vec<JavaMethodLocation>,
    /// `(simple, fqn)` of every declared type, method-less ones included.
    declared: Vec<(String, String)>,
    class_locations: Vec<JavaClassLocation>,
    truncated: bool,
}

impl FileScan<'_> {
    /// UTF-16 `(line, character)` of a byte offset, the same convention as
    /// `Position`.
    fn position(&self, offset: usize) -> (u32, u32) {
        let at = offset.min(self.text.len());
        let line = self.line_starts.partition_point(|&start| start <= at) - 1;
        let start = self.line_starts[line];
        let character = self.text[start..at]
            .chars()
            .map(|c| c.len_utf16() as u32)
            .sum();
        (line as u32, character)
    }

    /// Walks a region that may contain type declarations, recursing into every
    /// type body it finds.
    fn scan_types(&mut self, start: usize, end: usize, prefix: Option<&str>) {
        let text = self.text;
        let mut cursor = start;
        while cursor < end {
            let Some((kind, name_start, name_end, open)) = next_type_decl(text, cursor, end) else {
                break;
            };
            let close = match matching(text.as_bytes(), open) {
                Some(close) => close,
                _ => {
                    self.truncated = true;
                    break;
                }
            };
            let simple = &text[name_start..name_end];
            let fqn = match prefix {
                Some(parent) => format!("{parent}.{simple}"),
                None => match self.package.as_deref() {
                    Some(package) if !package.is_empty() => format!("{package}.{simple}"),
                    _ => simple.to_owned(),
                },
            };
            if !self.declared.iter().any(|(_, known)| known == &fqn) {
                self.declared.push((simple.to_owned(), fqn.clone()));
                let (line, character) = self.position(name_start);
                self.class_locations.push(JavaClassLocation {
                    file: self.path.to_owned(),
                    fqn: fqn.clone(),
                    class_simple: simple.to_owned(),
                    line,
                    character,
                });
            }
            self.scan_members(open + 1, close, &fqn, simple, kind);
            cursor = close + 1;
        }
    }

    /// Records the methods declared directly in one type body.
    fn scan_members(
        &mut self,
        body_start: usize,
        body_end: usize,
        fqn: &str,
        simple: &str,
        kind: TypeKind,
    ) {
        let text = self.text;
        // An enum's constant list is not a member list; members start after the
        // first `;` at top level. Without one there are only constants.
        let start = match kind {
            TypeKind::Enum => match enum_members_start(text, body_start, body_end) {
                Some(start) => start,
                None => return,
            },
            _ => body_start,
        };
        for (member_start, member_end) in member_spans(text, start, body_end) {
            let segment = &text[member_start..member_end];
            // A nested type is a member too, but its declarations belong to it.
            if next_type_decl(segment, 0, segment.len()).is_some() {
                self.scan_types(member_start, member_end, Some(fqn));
                continue;
            }
            let Some(decl) = method_decl_of(segment) else {
                continue;
            };
            let name = &segment[decl.name.0..decl.name.1];
            if name == simple {
                // A constructor is not a statement method.
                continue;
            }
            let (line, character) = self.position(member_start + decl.name.0);
            self.methods.push(JavaMethodLocation {
                file: self.path.to_owned(),
                fqn: fqn.to_owned(),
                class_simple: simple.to_owned(),
                method: name.to_owned(),
                line,
                character,
                arity: decl.arity,
            });
        }
    }
}

fn package_of(text: &str) -> Option<String> {
    let bytes = text.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'"' | b'\'' => i = skip_literal(bytes, i),
            b'/' if matches!(bytes.get(i + 1), Some(b'/' | b'*')) => i = skip_comment(bytes, i),
            b if ident_byte(b) => {
                let start = i;
                while i < bytes.len() && ident_byte(bytes[i]) {
                    i += 1;
                }
                if &text[start..i] != "package" {
                    continue;
                }
                let name_start = skip_trivia(bytes, i);
                let mut end = name_start;
                while end < bytes.len() && !matches!(bytes[end], b';' | b'{') {
                    end += 1;
                }
                let name = text[name_start..end].trim();
                return (!name.is_empty()).then(|| name.to_owned());
            }
            _ => i += 1,
        }
    }
    None
}

/// Finds the next `class` / `interface` / `enum` / `record` declaration in
/// `start..end`.
///
/// Returns `(kind, name span, index of the body's `{`)`. A `X.class` literal
/// (the word preceded by `.`) and the `Class<…>` type are not declarations.
fn next_type_decl(text: &str, start: usize, end: usize) -> Option<(TypeKind, usize, usize, usize)> {
    let bytes = text.as_bytes();
    let end = end.min(bytes.len());
    let mut i = start;
    while i < end {
        match bytes[i] {
            b'"' | b'\'' => i = skip_literal(bytes, i),
            b'/' if matches!(bytes.get(i + 1), Some(b'/' | b'*')) => i = skip_comment(bytes, i),
            b'@' => {
                i += 1;
                while i < end && (ident_byte(bytes[i]) || bytes[i] == b'.') {
                    i += 1;
                }
                let args = skip_trivia(bytes, i);
                if bytes.get(args) == Some(&b'(')
                    && let Some(close) = matching(bytes, args)
                {
                    i = close + 1;
                }
            }
            b if ident_byte(b) => {
                let word_start = i;
                while i < end && ident_byte(bytes[i]) {
                    i += 1;
                }
                let kind = match &text[word_start..i] {
                    "class" => TypeKind::Class,
                    "interface" => TypeKind::Interface,
                    "enum" => TypeKind::Enum,
                    "record" => TypeKind::Record,
                    _ => continue,
                };
                // `Foo.class`, `obj.getClass()`: a type literal, not a type.
                let before = text[..word_start].trim_end();
                if before.ends_with('.') || before.ends_with('(') || before.ends_with("new") {
                    continue;
                }
                let name_start = skip_trivia(bytes, i);
                let mut name_end = name_start;
                while name_end < end && ident_byte(bytes[name_end]) {
                    name_end += 1;
                }
                if name_end == name_start {
                    continue;
                }
                let Some(open) = body_open(text, name_end, end) else {
                    continue;
                };
                return Some((kind, name_start, name_end, open));
            }
            _ => i += 1,
        }
    }
    None
}

/// Index of the `{` opening a type body, searching past `extends`/`implements`
/// clauses and a record's component list.
fn body_open(text: &str, from: usize, end: usize) -> Option<usize> {
    let bytes = text.as_bytes();
    let mut i = from;
    while i < end {
        match bytes[i] {
            b'"' | b'\'' => i = skip_literal(bytes, i),
            b'/' if matches!(bytes.get(i + 1), Some(b'/' | b'*')) => i = skip_comment(bytes, i),
            b'{' => return Some(i),
            b';' => return None,
            b'(' => i = matching(bytes, i).map_or(end, |close| close + 1),
            b'@' => {
                i += 1;
                while i < end && (ident_byte(bytes[i]) || bytes[i] == b'.') {
                    i += 1;
                }
                let args = skip_trivia(bytes, i);
                if bytes.get(args) == Some(&b'(')
                    && let Some(close) = matching(bytes, args)
                {
                    i = close + 1;
                }
            }
            _ => i += 1,
        }
    }
    None
}

/// Offset just past the enum constant list's `;`.
fn enum_members_start(text: &str, start: usize, end: usize) -> Option<usize> {
    let bytes = text.as_bytes();
    let mut i = start;
    let mut depth = 0usize;
    while i < end {
        match bytes[i] {
            b'"' | b'\'' => i = skip_literal(bytes, i),
            b'/' if matches!(bytes.get(i + 1), Some(b'/' | b'*')) => i = skip_comment(bytes, i),
            b'{' | b'(' | b'[' => {
                depth += 1;
                i += 1;
            }
            b'}' | b')' | b']' => {
                depth = depth.saturating_sub(1);
                i += 1;
            }
            b';' if depth == 0 => return Some(i + 1),
            _ => i += 1,
        }
    }
    None
}

/// A method declaration's name span and parameter count.
#[derive(Debug, Clone, Copy)]
struct MethodDecl {
    name: (usize, usize),
    arity: usize,
}

/// The method declaration in `segment`, or `None` for a field, an initializer
/// or anything else that only looks like a call.
fn method_decl_of(segment: &str) -> Option<MethodDecl> {
    let bytes = segment.as_bytes();
    let mut i = 0;
    // The first `(` that is not an annotation's argument list.
    let paren = loop {
        if i >= bytes.len() {
            return None;
        }
        match bytes[i] {
            b'"' | b'\'' => i = skip_literal(bytes, i),
            b'/' if matches!(bytes.get(i + 1), Some(b'/' | b'*')) => i = skip_comment(bytes, i),
            b'@' => {
                i += 1;
                while i < bytes.len() && (ident_byte(bytes[i]) || bytes[i] == b'.') {
                    i += 1;
                }
                let args = skip_trivia(bytes, i);
                if bytes.get(args) == Some(&b'(') {
                    i = matching(bytes, args)? + 1;
                }
            }
            b'(' => break i,
            _ => i += 1,
        }
    };
    let head = &segment[..paren];
    // `Foo f = bar(1);` is a field with an initializer, not a method.
    if has_top_level_eq(head) {
        return None;
    }
    let (name, name_start, name_end) = last_ident(head)?;
    if NOT_METHODS.contains(&name.as_str()) {
        return None;
    }
    if head[..name_start].trim_end().ends_with('.') {
        return None;
    }
    let close = matching(bytes, paren)?;
    let after = segment[close + 1..].trim_start();
    let declaration_like = after.starts_with('{')
        || after.starts_with(';')
        || after.starts_with("throws")
        || after.is_empty();
    if !declaration_like {
        return None;
    }
    let arity = param_parts(&segment[paren + 1..close]).len();
    Some(MethodDecl {
        name: (name_start, name_end),
        arity,
    })
}

/// True when `head` holds an `=` outside generics, strings and annotations.
fn has_top_level_eq(head: &str) -> bool {
    let bytes = head.as_bytes();
    let mut i = 0;
    let mut angle = 0usize;
    while i < bytes.len() {
        match bytes[i] {
            b'"' | b'\'' => i = skip_literal(bytes, i),
            b'/' if matches!(bytes.get(i + 1), Some(b'/' | b'*')) => i = skip_comment(bytes, i),
            b'@' => {
                i += 1;
                while i < bytes.len() && (ident_byte(bytes[i]) || bytes[i] == b'.') {
                    i += 1;
                }
                let args = skip_trivia(bytes, i);
                if bytes.get(args) == Some(&b'(')
                    && let Some(close) = matching(bytes, args)
                {
                    i = close + 1;
                }
            }
            b'<' if i > 0 && ident_byte(bytes[i - 1]) => {
                angle += 1;
                i += 1;
            }
            b'>' if angle > 0 => {
                angle = angle.saturating_sub(1);
                i += 1;
            }
            b'=' if angle == 0 => return true,
            _ => i += 1,
        }
    }
    false
}

/// Member spans of a type body, cut at `;` and after a member's block closes.
///
/// A block ends a member only when it opens at member level and outside
/// parentheses, so `@Select({"a", "b"})` cannot cut its member in two. Text
/// blocks are one literal even when they contain braces.
fn member_spans(text: &str, start: usize, end: usize) -> Vec<(usize, usize)> {
    let bytes = text.as_bytes();
    let mut out = Vec::new();
    let mut depth = 0usize;
    let mut paren = 0usize;
    let mut blocks: Vec<bool> = Vec::new();
    let mut member_start = start;
    let mut i = start;
    while i < end {
        match bytes[i] {
            b'"' | b'\'' => i = skip_literal(bytes, i),
            b'/' if matches!(bytes.get(i + 1), Some(b'/' | b'*')) => i = skip_comment(bytes, i),
            b'(' => {
                paren += 1;
                i += 1;
            }
            b')' => {
                paren = paren.saturating_sub(1);
                i += 1;
            }
            b'{' => {
                blocks.push(paren == 0);
                depth += 1;
                i += 1;
            }
            b'}' => {
                let body = blocks.pop().unwrap_or(false);
                depth = depth.saturating_sub(1);
                if depth == 0 && body {
                    out.push((member_start, i + 1));
                    member_start = i + 1;
                }
                i += 1;
            }
            b';' if depth == 0 => {
                out.push((member_start, i));
                member_start = i + 1;
                i += 1;
            }
            _ => i += 1,
        }
    }
    if member_start < end {
        out.push((member_start, end));
    }
    out
}

/// Parameter parts split at top-level commas, with generics, arrays and
/// annotations taken into account (mirrors the mapper index's own rule).
fn param_parts(list: &str) -> Vec<(usize, usize)> {
    let bytes = list.as_bytes();
    let mut parts = Vec::new();
    let (mut round, mut angle) = (0usize, 0usize);
    let mut start = 0usize;
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'"' | b'\'' => i = skip_literal(bytes, i),
            b'/' if matches!(bytes.get(i + 1), Some(b'/' | b'*')) => i = skip_comment(bytes, i),
            b'(' | b'{' | b'[' => {
                round += 1;
                i += 1;
            }
            b')' | b'}' | b']' => {
                round = round.saturating_sub(1);
                i += 1;
            }
            b'<' if i > 0 && ident_byte(bytes[i - 1]) => {
                angle += 1;
                i += 1;
            }
            b'>' if angle > 0 => {
                angle = angle.saturating_sub(1);
                i += 1;
            }
            b',' if round == 0 && angle == 0 => {
                parts.push((start, i));
                start = i + 1;
                i += 1;
            }
            _ => i += 1,
        }
    }
    if list[start..].trim().is_empty() {
        return parts;
    }
    parts.push((start, list.len()));
    parts
}

fn last_ident(text: &str) -> Option<(String, usize, usize)> {
    let chars: Vec<(usize, char)> = text.char_indices().collect();
    let mut end = chars.len();
    while end > 0 && !ident_char(chars[end - 1].1) {
        end -= 1;
    }
    if end == 0 {
        return None;
    }
    let mut start = end;
    while start > 0 && ident_char(chars[start - 1].1) {
        start -= 1;
    }
    let (s, _) = chars[start];
    let (e, c) = chars[end - 1];
    Some((text[s..e + c.len_utf8()].to_owned(), s, e + c.len_utf8()))
}

/// Whether `b` continues a Java identifier. Bytes, not chars: the scanner walks
/// bytes and slices the text by those indices, so a UTF-8 lead byte (e.g. 0xE9
/// of `面`) must never count as an identifier character — that used to advance
/// the index into the middle of a char and panic on the next slice.
fn ident_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_' || b == b'$'
}

/// The same test on a decoded char, for the char-based helpers below.
fn ident_char(c: char) -> bool {
    c.is_alphanumeric() || c == '_' || c == '$'
}

fn skip_trivia(bytes: &[u8], mut i: usize) -> usize {
    loop {
        while i < bytes.len() && bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        if bytes.get(i) == Some(&b'/') && matches!(bytes.get(i + 1), Some(b'/' | b'*')) {
            i = skip_comment(bytes, i);
            continue;
        }
        return i;
    }
}

/// Past the `//…`, `/*…*/` comment opening at `i`.
fn skip_comment(bytes: &[u8], mut i: usize) -> usize {
    if bytes.get(i + 1) == Some(&b'/') {
        bytes[i + 2..]
            .iter()
            .position(|&b| b == b'\n')
            .map_or(bytes.len(), |n| i + 2 + n)
    } else {
        i += 2;
        while i + 1 < bytes.len() && (bytes[i] != b'*' || bytes[i + 1] != b'/') {
            i += 1;
        }
        (i + 2).min(bytes.len())
    }
}

/// Past the string, char or text-block literal opening at `i`.
///
/// Java literals cannot span lines (text blocks can), and an unterminated
/// literal stops at the newline so one editing glitch cannot swallow the file.
fn skip_literal(bytes: &[u8], i: usize) -> usize {
    if bytes[i] == b'"' && bytes.get(i + 1) == Some(&b'"') && bytes.get(i + 2) == Some(&b'"') {
        return find_bytes(bytes, i + 3, b"\"\"\"").map_or(bytes.len(), |at| at + 3);
    }
    let quote = bytes[i];
    let mut j = i + 1;
    while j < bytes.len() {
        match bytes[j] {
            b'\n' | b'\r' => return j,
            b'\\' => j += 2,
            b if b == quote => return j + 1,
            _ => j += 1,
        }
    }
    bytes.len()
}

fn find_bytes(bytes: &[u8], from: usize, needle: &[u8]) -> Option<usize> {
    if needle.is_empty() || from >= bytes.len() {
        return None;
    }
    bytes[from..]
        .windows(needle.len())
        .position(|window| window == needle)
        .map(|offset| from + offset)
}

/// Index of the bracket closing the one at `open`, minding literals, comments
/// and all three bracket kinds together.
fn matching(bytes: &[u8], open: usize) -> Option<usize> {
    let mut depth = 0usize;
    let mut i = open;
    while i < bytes.len() {
        match bytes[i] {
            b'"' | b'\'' => i = skip_literal(bytes, i),
            b'/' if matches!(bytes.get(i + 1), Some(b'/' | b'*')) => i = skip_comment(bytes, i),
            b'(' | b'{' | b'[' => {
                depth += 1;
                i += 1;
            }
            b')' | b'}' | b']' => {
                depth = depth.saturating_sub(1);
                if depth == 0 {
                    return Some(i);
                }
                i += 1;
            }
            _ => i += 1,
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    const MAPPER_PATH: &str = "src/main/java/com/example/myapp/mapper/UserMapper.java";

    const MAPPER: &str = r#"package com.example.myapp.mapper;

import java.util.List;
import org.apache.ibatis.annotations.Mapper;
import org.apache.ibatis.annotations.Param;
import org.apache.ibatis.annotations.Select;

@Mapper
public interface UserMapper extends BaseMapper<User> {
    @Override
    User selectById(Long id);

    List<User> selectByCondition(@Param("name") String name, int limit);

    // 注释里的 fakeInComment 不是方法
    @Select("select 'fakeInString' from dual")
    String fromString();

    <T> T genericOne(User entity) throws Exception;

    int overloaded(Long id);

    int overloaded(Long id, String name);

    default String defaultValue() {
        return "x";
    }

    interface Inner {
        int innerCount();
    }

    class Nested<T> {
        public Nested() {
        }

        T value() {
            return null;
        }
    }
}
"#;

    const GUARD: &str = r#"package com.example.guard;

public class Guard {
    // void fakeInLineComment() { }
    /* int fakeInBlockComment() { return 0; } */

    private static final String QUERY = "select fakeInString() from t";

    private static final String SCRIPT = """
        class FakeInTextBlock {
            void fakeInTextBlock() { }
        }
        """;

    private final java.util.function.Function<String, String> normalise = value -> value.trim();

    static {
        java.util.Objects.requireNonNull(QUERY);
    }

    public int realMethod(int a) {
        return a;
    }
}
"#;

    const KINDS: &str = r#"package com.example.kinds;

public enum Status {
    ACTIVE,
    DISABLED(1) {
        @Override
        public int rank() { return 2; }
    };

    public int rank() { return 0; }
}

record Point(int x, int y) {
    public int sum() { return x + y; }
}
"#;

    fn line_of(text: &str, needle: &str) -> u32 {
        text.lines()
            .position(|line| line.contains(needle))
            .unwrap_or_else(|| panic!("fixture 里没有 {needle}")) as u32
    }

    fn mapper_index() -> JavaMethodIndex {
        let mut index = JavaMethodIndex::new();
        assert!(index.add_file(MAPPER_PATH, MAPPER) > 0);
        index
    }

    #[test]
    fn methods_carry_file_and_zero_based_line() {
        let index = mapper_index();
        let found = index.lookup("com.example.myapp.mapper.UserMapper#selectById");
        assert_eq!(found.len(), 1);
        let location = &found[0];
        assert_eq!(location.file, MAPPER_PATH);
        assert_eq!(location.fqn, "com.example.myapp.mapper.UserMapper");
        assert_eq!(location.class_simple, "UserMapper");
        assert_eq!(location.arity, 1);
        assert_eq!(location.line, line_of(MAPPER, "User selectById(Long id);"));
        assert_eq!(location.display_line(), location.line + 1);
    }

    #[test]
    fn a_chinese_identifier_and_a_text_block_never_split_a_character() {
        // 面 is 0xE9 0x9D 0xA2. With the old byte-as-char predicate the lead byte
        // looked like a letter, the word loop advanced one byte into the char and
        // `text[word_start..i]` panicked. Chinese identifiers are legal in Java,
        // and a text block can hold any of it, so both shapes must be scanned
        // byte-wise (ASCII ident bytes only) without panicking.
        let source = r#"package com.acme;

public interface 面Mapper {
    String NOTE = """
        中文说明：面
        """;
    int ping();
}
"#;
        let mut index = JavaMethodIndex::new();
        // The ASCII-only scanner cannot name `面Mapper`, so it indexes the file
        // without methods; what matters is that scanning the bytes never panics.
        let added = index.add_file("/p/MianMapper.java", source);
        assert_eq!(added, 0);
        assert_eq!(index.file_count(), 1, "the file itself is still tracked");
        assert_eq!(index.lookup("MianMapper#ping").len(), 0);
    }

    #[test]
    fn chinese_comments_and_strings_never_split_a_character() {
        // The UTF-8 lead byte of a CJK char (0xE9 for 面) is not an identifier
        // byte. Treating it as one advanced the byte scanner into the middle of
        // the char and the next slice panicked (`end byte index … is not a char
        // boundary`), which killed the plugin while indexing the demo project's
        // Chinese comments.
        let source = r#"package com.acme;

/** 金仓 GoldenDB 方言 Mapper：中文注释与中文串 */
public interface GoldenDbDeviceMapper extends BaseMapper<GoldenDbDevice> {
    // 多行 VALUES 批量插入（由 @Code DefaultSqlInjector 注入（InsertBatchSomeColumn））
    int insertBatchSomeColumn(List<GoldenDbDevice> entityList);

    /**
     * DELETE ... ORDER BY ... LIMIT n：GoldenDB DELETE 文法
     */
    @Delete("DELETE FROM `gdb_device` ORDER BY `id` DESC LIMIT #{n}")
    int deleteNewest(@Param("n") int n);
}
"#;
        let mut index = JavaMethodIndex::new();
        let added = index.add_file("/p/GoldenDbDeviceMapper.java", source);
        assert_eq!(added, 2, "both methods are indexed");
        assert_eq!(
            index
                .lookup("GoldenDbDeviceMapper#insertBatchSomeColumn")
                .len(),
            1
        );
        assert_eq!(index.lookup("GoldenDbDeviceMapper#deleteNewest").len(), 1);
        assert!(
            index
                .lookup_unique("com.acme.GoldenDbDeviceMapper#deleteNewest")
                .is_some()
        );
    }

    #[test]
    fn annotations_generics_and_default_methods_are_recognised() {
        let index = mapper_index();
        let generic = index
            .lookup_unique("UserMapper#genericOne")
            .expect("泛型方法");
        assert_eq!(generic.arity, 1);
        assert_eq!(generic.fqn, "com.example.myapp.mapper.UserMapper");
        let default = index
            .lookup_unique("UserMapper#defaultValue")
            .expect("default 方法");
        assert_eq!(default.arity, 0);
        let with_params = index
            .lookup_unique("UserMapper#selectByCondition")
            .expect("@Param 方法");
        assert_eq!(with_params.arity, 2);
    }

    #[test]
    fn overloads_are_all_returned_and_the_unique_lookup_declines() {
        let index = mapper_index();
        let mut arity: Vec<usize> = index
            .lookup("com.example.myapp.mapper.UserMapper#overloaded")
            .iter()
            .map(|location| location.arity)
            .collect();
        arity.sort_unstable();
        assert_eq!(arity, vec![1, 2], "重载全部返回，不猜一个");
        assert!(index.lookup_unique("UserMapper#overloaded").is_none());
    }

    #[test]
    fn comments_and_strings_never_produce_methods() {
        let mut index = JavaMethodIndex::new();
        index.add_file("Guard.java", GUARD);
        for (target, why) in [
            ("Guard#fakeInLineComment", "行注释"),
            ("Guard#fakeInBlockComment", "块注释"),
            ("Guard#fakeInString", "字符串里的 SQL"),
            ("Guard#FakeInTextBlock", "文本块里的 class"),
            ("Guard#fakeInTextBlock", "文本块里的方法"),
            ("Guard#trim", "lambda 里的方法调用"),
            ("Guard#requireNonNull", "静态初始化块里的调用"),
        ] {
            assert!(index.lookup(target).is_empty(), "{why}：{target}");
        }
        assert_eq!(index.lookup("Guard#realMethod")[0].arity, 1);
        assert_eq!(index.len(), 1, "只有 realMethod 一个真方法");
    }

    #[test]
    fn nested_types_get_their_own_fqn_and_constructors_are_skipped() {
        let index = mapper_index();
        let inner = index
            .lookup_unique("com.example.myapp.mapper.UserMapper.Inner#innerCount")
            .expect("嵌套接口的方法");
        assert_eq!(inner.class_simple, "Inner");
        assert!(
            index.lookup("UserMapper#Nested").is_empty(),
            "构造器不是方法"
        );
        assert_eq!(index.lookup("UserMapper.Nested#value").len(), 1);
        assert_eq!(
            index.lookup_class("Nested"),
            vec!["com.example.myapp.mapper.UserMapper.Nested".to_owned()]
        );
    }

    #[test]
    fn enums_index_methods_but_not_constant_bodies() {
        let mut index = JavaMethodIndex::new();
        index.add_file("Status.java", KINDS);
        let ranks = index.lookup("com.example.kinds.Status#rank");
        assert_eq!(ranks.len(), 1, "常量体里的 rank 不算");
        assert_eq!(
            ranks[0].line,
            line_of(KINDS, "public int rank() { return 0; }")
        );
        let sum = index
            .lookup_unique("com.example.kinds.Point#sum")
            .expect("record 的成员方法");
        assert_eq!(sum.fqn, "com.example.kinds.Point");
    }

    #[test]
    fn a_truncated_file_is_skipped_and_counted() {
        let mut index = JavaMethodIndex::new();
        let added = index.add_file(
            "Broken.java",
            "package p;\npublic class Broken {\n    void ok() {\n",
        );
        assert_eq!(added, 0);
        assert_eq!(index.skipped_files(), 1);
        assert!(index.lookup("Broken#ok").is_empty());
    }

    #[test]
    fn budget_and_exclusions_are_enforced() {
        let mut index = JavaMethodIndex::with_budget(JavaIndexBudget {
            max_file_bytes: 16,
            ..JavaIndexBudget::default()
        });
        assert_eq!(index.add_file("pom.xml", "<project/>"), 0);
        assert_eq!(index.add_file("m/target/gen/Foo.java", GUARD), 0);
        assert_eq!(index.add_file("m/src/Foo.java", GUARD), 0, "超过单文件预算");
        assert_eq!(index.skipped_files(), 3);
        assert!(index.is_empty());

        let mut index = JavaMethodIndex::with_budget(JavaIndexBudget {
            max_files: 1,
            ..JavaIndexBudget::default()
        });
        assert!(index.add_file("a/One.java", "package a; class One { void m() {} }") > 0);
        assert_eq!(
            index.add_file("a/Two.java", "package a; class Two { void m() {} }"),
            0
        );
        assert_eq!(index.file_count(), 1);
    }

    #[test]
    fn a_mapper_interface_does_not_bypass_the_heap_budget() {
        // The mapper exemption only ever bought a *file count* seat: being the
        // XML namespace's jump target is no reason to spend the heap. The demo
        // project has 3600 `*Mapper.java` and 308 `*Dao.java`, so letting them
        // past the heap cap is how the index reached the host's 256 MiB ceiling
        // (`docs/开发计划/20261208-1230-T-插件内存超限崩溃-开发计划.md` §2.3).
        let mut index = JavaMethodIndex::with_budget(JavaIndexBudget {
            max_heap_bytes: 512,
            ..JavaIndexBudget::default()
        });
        // A plain file that fits: the budget is not a blanket refusal.
        assert_eq!(
            index.add_file(
                "app/src/com/acme/Role.java",
                "package com.acme; class Role { int id() { return 0; } }",
            ),
            1
        );
        let skipped = index.skipped_files();
        let heap = index.indexed_heap_bytes();
        // A mapper with a hundred methods costs far more than 512 bytes.
        let mut mapper = String::from("package com.acme;\ninterface RoleMapper {\n");
        for n in 0..100 {
            mapper.push_str(&format!("    int selectByCondition{n}(Long id);\n"));
        }
        mapper.push_str("}\n");
        assert_eq!(
            index.add_file("app/src/com/acme/RoleMapper.java", &mapper),
            0,
            "mapper 文件也走堆上限，不再豁免"
        );
        assert_eq!(index.skipped_files(), skipped + 1, "被拒的文件计数");
        assert_eq!(index.indexed_heap_bytes(), heap, "被拒的文件不占账");
        assert!(
            index.class_location("com.acme.RoleMapper").is_empty(),
            "被拒的文件没有跳转目标"
        );
        assert!(
            index.class_location("com.acme.Role").len() == 1,
            "先前的文件不受影响"
        );
    }

    #[test]
    fn the_heap_budget_gates_a_file_but_the_file_count_still_gates_first() {
        // Two separate gates, two separate refusals: the file count is decided
        // before the text is read, the heap after the scan.
        let mut index = JavaMethodIndex::with_budget(JavaIndexBudget {
            max_files: 1,
            ..JavaIndexBudget::default()
        });
        assert!(index.add_file("a/One.java", "package a; class One { void m() {} }") > 0);
        assert_eq!(
            index.add_file("a/Two.java", "package a; class Two { void m() {} }"),
            0,
            "文件数到顶"
        );
        let mut index = JavaMethodIndex::with_budget(JavaIndexBudget {
            max_heap_bytes: 64,
            ..JavaIndexBudget::default()
        });
        assert_eq!(
            index.add_file("a/One.java", "package a; class One { void m() {} }"),
            0,
            "堆字节到顶"
        );
        assert_eq!(index.skipped_files(), 1);
        assert!(index.is_empty(), "被拒的文件一点都不进索引");
    }

    #[test]
    fn indexed_heap_bytes_grows_with_rows_not_with_repeated_strings() {
        // The estimate is what `index-stats` reports and what the budget gates
        // on, so it must not drift with the input's shape. The property that
        // matters: adding a method to a file costs a row, **not** another copy of
        // the file's path and class name (which is what four `String`s per row
        // used to cost, ~300 B).
        let index = mapper_index();
        let rows = index.len();
        let estimate = index.indexed_heap_bytes();
        assert!(estimate > 0);
        assert!(rows > 1);
        let per_row = estimate / rows;
        assert!(per_row < 300, "每行 {per_row} B：路径与类名仍在逐条复制");
        // Scaling the same file up must be linear in the row count: ten times
        // the methods, ten times the rows' share, and the file's own strings
        // paid exactly once.
        let mut wide = String::from("package com.example.myapp.mapper;\n");
        wide.push_str("public interface UserMapper {\n");
        for method in 0..90 {
            wide.push_str(&format!("    int selectById{method}(Long id);\n"));
        }
        wide.push_str("}\n");
        let mut wide_index = JavaMethodIndex::new();
        assert_eq!(wide_index.add_file(MAPPER_PATH, &wide), 90);
        let wide_estimate = wide_index.indexed_heap_bytes();
        // 90 rows at the same per-row cost, plus one file's worth of fixed cost.
        assert!(
            wide_estimate <= 90 * 200 + 1024,
            "90 行 {wide_estimate} B：固定开销之外只能按行增长"
        );
        // Ten times the rows, far less than ten times the bytes per row: the
        // path (54 B) and the fqn (35 B) are not multiplied by the row count.
        let ratio = wide_estimate as f64 / estimate as f64;
        assert!(
            ratio < 90.0,
            "行数 ×10 而估算只该近似 ×10 减掉固定的重复：{ratio}"
        );
        // Nothing left over once every file is removed.
        let mut index = index;
        index.remove_file(MAPPER_PATH);
        assert_eq!(index.indexed_heap_bytes(), 0, "删空之后账面归零");
    }

    #[test]
    fn dedup_tables_hold_no_entry_after_compact() {
        // A stale id would point at the wrong string the moment the table is
        // rebuilt, so `compact` must leave exactly what some live row names —
        // one entry per distinct path, class and simple name, no duplicates.
        let mut index = JavaMethodIndex::new();
        for file in 0..40 {
            let path = format!("m/src/com/acme/Gen{file}Mapper.java");
            let text = format!(
                "package com.acme; interface Gen{file}Mapper {{ int call{file}(); int other(); }}"
            );
            assert!(index.add_file(&path, &text) > 0);
        }
        // Removing half the files leaves the dead rows for `compact`.
        for file in 0..20 {
            index.remove_file(&format!("m/src/com/acme/Gen{file}Mapper.java"));
        }
        index.compact();
        let unique = |table: &[Box<str>]| -> usize {
            let mut seen: HashSet<&str> = table.iter().map(|entry| &**entry).collect();
            let distinct = seen.len();
            seen.clear();
            distinct
        };
        let interned = &index.interned;
        assert_eq!(
            unique(&interned.files),
            interned.files.len(),
            "同一路径只该有一条表项"
        );
        assert_eq!(
            unique(&interned.classes),
            interned.classes.len(),
            "同一 fqn 只该有一条表项"
        );
        assert_eq!(
            unique(&interned.simples),
            interned.simples.len(),
            "同一简单名只该有一条表项"
        );
        assert_eq!(
            unique(&interned.names),
            interned.names.len(),
            "同一方法名只该有一条表项"
        );
        assert_eq!(interned.files.len(), 20, "只留下还有行的文件");
        assert_eq!(interned.classes.len(), 20, "只留下还有行的类");
        // Every remaining row still resolves through the rebuilt ids.
        for file in 20..40 {
            assert!(
                index
                    .lookup_unique(&format!("com.acme.Gen{file}Mapper#call{file}"))
                    .is_some(),
                "Gen{file}Mapper 的方法还在"
            );
        }
        for file in 0..20 {
            assert!(
                index
                    .lookup(&format!("com.acme.Gen{file}Mapper#call{file}"))
                    .is_empty(),
                "Gen{file}Mapper 已经删掉"
            );
        }
    }

    #[test]
    fn a_method_dense_file_is_fully_addressable_inside_the_budget() {
        // A generated example class declares a thousand methods. Every one of
        // them must answer, and the file must fit the default heap cap — the
        // dedup tables are what makes those two facts compatible.
        let mut source = String::from("package com.acme;\npublic interface DenseMapper {\n");
        for method in 0..1000 {
            source.push_str(&format!(
                "    int findById{method}(Long id, String name);\n"
            ));
        }
        source.push_str("}\n");
        let mut index = JavaMethodIndex::new();
        let added = index.add_file("m/src/com/acme/DenseMapper.java", &source);
        assert_eq!(added, 1000);
        assert_eq!(index.skipped_files(), 0, "预算内不该有文件被拒");
        for method in [0usize, 1, 499, 998, 999] {
            let found = index
                .lookup_unique(&format!("com.acme.DenseMapper#findById{method}"))
                .unwrap_or_else(|| panic!("findById{method} 查得到"));
            assert_eq!(found.arity, 2);
            assert_eq!(found.file, "m/src/com/acme/DenseMapper.java");
        }
        assert!(
            index.indexed_heap_bytes() <= 64 * 1024 * 1024,
            "一千个方法远在默认 64 MiB 预算之内"
        );
    }

    #[test]
    fn removing_a_file_drops_its_methods_and_its_classes() {
        let mut index = mapper_index();
        assert!(index.remove_file(MAPPER_PATH) > 0);
        assert!(index.lookup("UserMapper#selectById").is_empty());
        assert!(index.lookup_class("UserMapper").is_empty());
        assert!(index.is_empty());
        assert_eq!(index.file_count(), 0);
        assert_eq!(index.remove_file(MAPPER_PATH), 0, "再删一次是空操作");
    }

    #[test]
    fn reindexing_the_same_path_replaces_its_methods() {
        let mut index = mapper_index();
        let before = index.len();
        index.add_file(
            MAPPER_PATH,
            "package com.example.myapp.mapper;\ninterface UserMapper {\n  int renamed();\n}\n",
        );
        assert_eq!(index.len(), 1, "旧方法全部失效，不是累加");
        assert!(index.lookup("UserMapper#renamed").len() == 1);
        assert!(index.lookup("UserMapper#selectById").is_empty());
        assert!(before > 1);
    }

    #[test]
    fn an_abbreviated_logger_class_still_resolves() {
        let index = mapper_index();
        let line = "2026-11-25 21:00:01.001 DEBUG 4242 --- [nio-8080-exec-1] c.e.m.mapper.UserMapper.selectById : ==>  Preparing: SELECT 1";
        let source = crate::core::log::source_of_line(line)
            .source
            .expect("logger 来源");
        assert_eq!(source.class_name, "c.e.m.mapper.UserMapper");
        let found = index.lookup_source_unique(&source);
        let location = found.expect("缩写包名按段匹配");
        assert_eq!(location.file, MAPPER_PATH);
        assert_eq!(location.method, "selectById");
    }

    /// Logback also shortens the *class* segment to its capital (`c.e.m.m.U`)
    /// once the logger name is long enough — the shape a real console printed
    /// for `cn.song.mybatisplusdemo.mapper.UserMapper.selectByMultiParamXml`.
    /// The single capital has to shorten a class name just like `c` does a
    /// package.
    #[test]
    fn an_abbreviated_class_name_with_its_capital_still_resolves() {
        let index = mapper_index();
        let line = "2026-12-22 18:21:58 DEBUG 1 --- [nio-8081-exec-1] c.e.m.m.U.selectById : ==>  Preparing: SELECT 1";
        let source = crate::core::log::source_of_line(line)
            .source
            .expect("logger 来源");
        assert_eq!(source.class_name, "c.e.m.m.U");
        let location = index
            .lookup_source_unique(&source)
            .expect("大写单字母的类名缩写也要按段匹配");
        assert_eq!(location.file, MAPPER_PATH);
        assert_eq!(location.method, "selectById");
        // The capital only shortens a segment it starts: `X` names nothing here.
        assert!(index.lookup("c.e.m.m.X#selectById").is_empty());
    }

    #[test]
    fn a_simple_name_with_two_owners_is_not_resolved_to_one() {
        let mut index = JavaMethodIndex::new();
        index.add_file(
            "a/UserMapper.java",
            "package a; interface UserMapper { int find(); }",
        );
        index.add_file(
            "b/UserMapper.java",
            "package b; interface UserMapper { int find(); }",
        );
        assert_eq!(index.lookup_class("UserMapper").len(), 2);
        assert_eq!(index.lookup("UserMapper#find").len(), 2);
        assert!(index.lookup_unique("UserMapper#find").is_none());
    }

    #[test]
    fn a_mapper_xml_namespace_resolves_to_the_interface_method() {
        let index = mapper_index();
        let xml = r#"<mapper namespace="com.example.myapp.mapper.UserMapper">
  <select id="selectById" resultType="com.example.myapp.model.User">select * from user where id = #{id}</select>
</mapper>"#;
        let facts = crate::indexer::index_xml("resources/mapper/UserMapper.xml", xml);
        let namespace = facts.namespace.as_ref().expect("namespace").name.clone();
        let found = index.resolve_statement(&namespace, "selectById");
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].file, MAPPER_PATH);
        assert_eq!(found[0].line, line_of(MAPPER, "User selectById(Long id);"));
    }

    #[test]
    fn an_unknown_statement_id_returns_nothing() {
        let index = mapper_index();
        assert!(
            index
                .resolve_statement("com.example.myapp.mapper.UserMapper", "nope")
                .is_empty()
        );
        assert!(
            index
                .resolve_statement("com.example.other.Mapper", "selectById")
                .is_empty()
        );
        assert!(index.lookup("no-separator").is_empty());
        assert!(index.lookup("#method").is_empty());
    }
}
