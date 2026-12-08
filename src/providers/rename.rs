//! Cross-language rename for MyBatis mappers (API 1.21, `rename-provider`).
//!
//! MyBatis binds a mapper interface method to the XML statement that has the
//! same `id` in the interface's namespace: `UserMapper.findById` runs
//! `<select id="findById">` of `<mapper namespace="…UserMapper">`. So a rename
//! that touches only one half leaves a program that fails at startup with
//! `BindingException: Invalid bound statement`. That gap is what this provider
//! closes — the IntelliJ edition has had it for years, this port did not.
//!
//! ## What can be renamed
//!
//! | caret on | edits |
//! | --- | --- |
//! | a method of a **mapper interface** | the method name, plus `<select\|insert\|update\|delete id>` in the XML of that namespace, plus every nested-query `select=` that names it |
//! | a statement `id` attribute in mapper XML | the `id`, plus the matching interface method, plus every nested-query `select=` that names it |
//! | a `<resultMap id>` attribute in mapper XML | the `<resultMap id>`, plus every `resultMap=`/`extends=`/`@ResultMap`/`@Results(id=)` that resolves to it in the same namespace |
//!
//! A nested query is the `select` attribute of an `<association>` or a
//! `<collection>`: `<association property="manager" select="findById"/>` runs the
//! statement `findById` of this namespace for every row. Renaming the statement
//! and leaving that value behind breaks the `resultMap` that owns it
//! (`BindingException: Invalid bound statement`), so the reference follows the
//! declaration. Only the id segment of the value is swapped: a value written
//! `com.acme.UserMapper.findById` keeps its prefix, and a value that points into
//! **another** namespace (`com.other.OtherMapper.findById`) is a different
//! statement and is left alone. `<include refid>` is not a statement reference —
//! it names a `<sql>` fragment — so it never takes part in a statement rename.
//!
//! The reference surface crosses mapper files in the other direction too:
//! `OrderMapper.xml` may run `UserMapper`'s statement by its fully qualified
//! name (`<association select="com.acme.mapper.UserMapper.findById"/>`). Renaming
//! `findById` has to carry that value along even though it lives in a file whose
//! own `<mapper namespace>` is somebody else's — a rename that fixes
//! `UserMapper.xml` and leaves `OrderMapper.xml` behind is the same half-applied
//! refactoring, one file further out. Those files are found through the statement
//! index ([`xml_statements`]) and scanned with the same tag scanner; only the
//! **fully qualified** spelling counts there, because a bare `select="findById"`
//! in `OrderMapper.xml` resolves against `OrderMapper`'s namespace and is that
//! mapper's own statement.
//!
//! Nothing else is touched. The edits are the ranges the indexer recorded for
//! those attribute values (and for the Java method name / `@ResultMap` string
//! contents), so a `<select>` body that merely mentions `findById` in a comment
//! or a SQL string literal stays exactly as it was — the "不误伤" case. The
//! nested-query values are read from the document text through the shared tag
//! scanner, so a `select="findById"` written inside a comment or a CDATA body is
//! not a reference either.
//!
//! ## Refuse, never guess
//!
//! A refactoring that half applies is worse than one that refuses, so every
//! precondition is checked first and a failure returns [`Error::Invalid`] with
//! the reason (no partial edits reach the host):
//!
//! * the new name must be a Java identifier;
//! * the caret must be on one of the three symbol kinds above;
//! * the document and every file the rename would edit must be a filesystem
//!   path inside the **same writable project root** — a virtual/read-only
//!   document (`jar://`, `jdt://`), a file in another project root, or a file
//!   the project refuses to read are all refused;
//! * the target id must be unique in the namespace (a second `<select
//!   id="newName">`, `<sql id="newName">`, `<resultMap id="newName">` or a
//!   same-named Java method is a conflict);
//! * the declaration must be unique too (the same id declared twice in one
//!   namespace makes every reference ambiguous);
//! * an XML statement whose namespace has no reachable mapper interface is
//!   refused, because renaming the `id` alone would leave the interface (and
//!   any `<namespace>.<id>` string caller) behind.
//!
//! ## Budget
//!
//! `prepare_rename` runs on the editing path (50 ms soft / 500 ms hard) and only
//! parses the document in hand; to keep from offering a rename that `rename`
//! would refuse, it also counts the cross-namespace files from the in-process
//! index (a listing — no file reads). `rename` runs on the command budget and
//! may read the counterpart files, exactly like `mapper_goto` does. The
//! cross-mapper pass is the one unbounded-looking read in this provider, so it
//! is bounded by a file count ([`MAX_CROSS_NAMESPACE_FILES`]) rather than by a
//! clock — the same rename has to touch the same files on every run. A file that
//! cannot be read is skipped, but when the **count** of other-namespace files
//! exceeds the cap the whole rename is refused: a reference sitting in the file
//! just past the cap would otherwise keep the old id and only fail at runtime.

use openidea_plugin::providers::{Document, PrepareRename, RenameProvider};
use openidea_plugin::{Error, Position, Project, Range, TextEdit, host};

use crate::indexer::{
    JavaFacts, Named, XmlFacts, index_java, index_xml, java_methods, locate, scan, xml_statements,
};

/// True when `path` is an absolute filesystem path (not a `jar://` / `jdt://`
/// style virtual document). A virtual document is read-only by construction, so
/// a rename that would edit it is refused up front.
fn scheme_of(path: &str) -> Option<&str> {
    let (scheme, _rest) = path.split_once("://")?;
    if scheme.is_empty() || scheme.contains('/') || scheme.contains('\\') {
        return None;
    }
    Some(scheme)
}

/// A legal Java identifier — the shape both a method name and a statement id
/// bound to a method must have.
pub fn is_identifier(name: &str) -> bool {
    let mut chars = name.chars();
    match chars.next() {
        Some(c) if c.is_alphabetic() || c == '_' || c == '$' => {}
        _ => return false,
    }
    chars.all(|c| c.is_alphanumeric() || c == '_' || c == '$')
}

/// `range.start <= at < range.end` (both halves are half-open positions).
fn contains(range: Range, at: Position) -> bool {
    range.start <= at && at < range.end
}

/// A refusal: the reason is a bilingual string from [`crate::i18n`].
fn refuse(key: &str) -> Error {
    Error::Invalid(crate::i18n::t(key))
}

fn refuse_with(key: &str, detail: &str) -> Error {
    Error::Invalid(format!("{} {}", crate::i18n::t(key), detail))
}

/// What the caret is on.
enum Target {
    /// `index` into `facts.methods`.
    Method { facts: JavaFacts, index: usize },
    /// `index` into `facts.statements`.
    Statement { facts: XmlFacts, index: usize },
    /// `index` into `facts.result_maps`.
    ResultMap { facts: XmlFacts, index: usize },
}

/// A resolved rename target: where it is, what it is called, what kind it is.
struct Hit {
    target: Target,
    range: Range,
    name: String,
}

/// The target under `at`, or `None` when the caret is not on one.
fn target_in(doc: &Document, at: Position) -> Option<Hit> {
    if crate::providers::is_java(&doc.path) {
        let facts = index_java(&doc.path, &doc.text);
        // Only mapper interfaces: a plain `@Mapper`-less class is not ours.
        if !facts.is_mapper {
            return None;
        }
        let index = facts
            .methods
            .iter()
            .position(|m| contains(m.name.range, at))?;
        let name = facts.methods[index].name.clone();
        Some(Hit {
            range: name.range,
            name: name.name,
            target: Target::Method { facts, index },
        })
    } else if crate::providers::is_xml(&doc.path) {
        let facts = index_xml(&doc.path, &doc.text);
        if let Some(index) = facts
            .statements
            .iter()
            .position(|s| s.id.as_ref().is_some_and(|id| contains(id.range, at)))
        {
            let id = facts.statements[index].id.clone()?;
            return Some(Hit {
                range: id.range,
                name: id.name,
                target: Target::Statement { facts, index },
            });
        }
        let index = facts
            .result_maps
            .iter()
            .position(|rm| rm.id.as_ref().is_some_and(|id| contains(id.range, at)))?;
        let id = facts.result_maps[index].id.clone()?;
        Some(Hit {
            range: id.range,
            name: id.name,
            target: Target::ResultMap { facts, index },
        })
    } else {
        None
    }
}

/// Edits grouped per file, in first-touch order.
#[derive(Default)]
struct Plan {
    files: Vec<(String, Vec<TextEdit>)>,
}

impl Plan {
    fn add(&mut self, path: &str, edit: TextEdit) {
        if let Some(entry) = self.files.iter_mut().find(|(p, _)| p == path) {
            entry.1.push(edit);
            return;
        }
        self.files.push((path.to_owned(), vec![edit]));
    }

    fn count(&self) -> usize {
        self.files.iter().map(|(_, edits)| edits.len()).sum()
    }

    /// Sorted, de-duplicated edits: the host applies them in order and rejects
    /// overlapping ranges, so two paths to the same symbol must not both land.
    fn finish(self) -> Vec<(String, Vec<TextEdit>)> {
        self.files
            .into_iter()
            .filter_map(|(path, mut edits)| {
                edits.sort_by_key(|e| (e.range.start, e.range.end));
                edits.dedup_by(|a, b| a.range == b.range);
                (!edits.is_empty()).then_some((path, edits))
            })
            .collect()
    }
}

/// The project that holds `path`, or a refusal.
fn project_of(path: &str) -> Result<Project, Error> {
    host::project_of(path).ok_or_else(|| refuse("rename.no_project"))
}

/// Reads `path` — the document in hand when it is the current one, otherwise
/// through the project that holds it.
///
/// This is also where the "writable project root" rule lives, because it is the
/// first moment we touch the other file: a virtual/read-only document, a file in
/// another project root, and a file the project refuses to read are three
/// different refusals so the user learns which one bit. Ranges are always
/// computed from the text this returns, never from a stale index range.
fn read(root: &str, path: &str, current: &Document) -> Result<String, Error> {
    if path == current.path {
        return Ok(current.text.clone());
    }
    if scheme_of(path).is_some() {
        return Err(refuse_with("rename.read_only", path));
    }
    let holder = project_of(path)?;
    match holder.root() {
        Ok(other) if other == root => {}
        _ => return Err(refuse_with("rename.cross_root", path)),
    }
    holder
        .read_file(path)
        .map_err(|_| refuse_with("rename.unreadable", path))
}

/// A `<select|insert|update|delete id>` value as the XML declares it, with its
/// edit range.
fn statement_ids(facts: &XmlFacts) -> impl Iterator<Item = &Named> {
    facts.statements.iter().filter_map(|s| s.id.as_ref())
}

/// Every nested-query reference of one mapper document: the `select` attribute
/// value of an `<association>` / `<collection>`, with the range of the whole
/// value.
///
/// The facts carry no attribute table, so this reads the tags with the shared
/// scanner — which also means a `select="…"` inside a comment or a CDATA body is
/// not a reference, and both quote styles (`"` and `'`) arrive the same way.
/// Byte offsets are turned into UTF-16 positions by the same `scan::Positions` the
/// indexer uses, so a value behind a Chinese comment still lands on the right
/// column.
fn nested_select_refs(text: &str) -> Vec<Named> {
    let mut positions = scan::Positions::new(text);
    let mut refs = Vec::new();
    for element in scan::elements(text) {
        if !matches!(element.name, "association" | "collection") {
            continue;
        }
        let Some(select) = element.attr("select") else {
            continue;
        };
        if select.value.is_empty() {
            continue;
        }
        refs.push(Named {
            name: select.value.to_owned(),
            range: positions.range(select.value_start, select.value_end),
        });
    }
    refs
}

/// Appends the edits that carry the nested-query references of `text` along with
/// a statement `old` → `new_name`: a bare `select="old"` becomes
/// `select="new_name"`, and `select="namespace.old"` keeps its prefix and swaps
/// only the id. A reference into another namespace names somebody else's
/// statement, so it produces no edit at all.
fn add_nested_select_edits(
    plan: &mut Plan,
    path: &str,
    text: &str,
    facts: &XmlFacts,
    old: &str,
    new_name: &str,
) {
    let local_old = local_name(facts, old);
    for reference in nested_select_refs(text) {
        if !reference_names(&reference, facts, &local_old) {
            continue;
        }
        plan.add(
            path,
            TextEdit {
                range: reference.range,
                text: rewrite_ref(&reference, &local_old, new_name),
            },
        );
    }
}

/// How many **other** namespaces' mapper files one rename may read.
///
/// The statement index caps at 12 000 mapper files, and every one of them can
/// carry a fully qualified reference to the statement being renamed, so an
/// unbounded pass would read the whole project on one keystroke. The cap is a
/// count, not a clock: the set of files read has to be the same on every run or
/// the same rename would rewrite a different subset of references each time.
/// Measured: 50 / 300 / 1000 other mappers cost 2.4 / 5.6 / 10.0 ms in process,
/// and the 1000 case reads the same 256 files as the 300 case (plan doc §4).
const MAX_CROSS_NAMESPACE_FILES: usize = 256;

/// The other namespaces' mapper files a rename must scan, plus how many there
/// really were before the cap was applied.
///
/// [`files`](Self::files) is what the pass reads; [`total`](Self::total) is the
/// full count. A caller that finds `total > files.len()` knows the cap cut a
/// reference off the end and refuses the rename rather than ship an edit set
/// that silently misses it (openidea-plugins#537, third review).
struct CrossScan {
    /// The files to read, sorted, de-duplicated and capped.
    files: Vec<String>,
    /// How many other-namespace files there were before the cap.
    total: usize,
}

/// The mapper XML files of every namespace **except** `namespace`, normalised to
/// `/` and de-duplicated, capped at [`MAX_CROSS_NAMESPACE_FILES`], together with
/// the pre-cap total so the caller can refuse a truncated scan.
///
/// Normalisation happens **before** de-duplication for the reason `namespace_files`
/// records: the host's feed spells paths with `/` while `locate` hands back `\`,
/// so the same document can be indexed under two spellings and a string-level
/// dedup keeps both. A cross-namespace reference would then be edited twice —
/// the second time against a range the first edit already moved.
fn cross_namespace_files(namespace: &str) -> CrossScan {
    let index = xml_statements();
    let mut files: Vec<String> = index
        .all_files()
        .into_iter()
        .map(|path| path.replace('\\', "/"))
        .collect();
    drop(index);
    files.sort();
    files.dedup();
    // Our own namespace's files are scanned by the caller, with the rules that
    // belong to a same-namespace reference (a bare `select="old"` is ours
    // there). Excluding them keeps each file read once and each rule in one
    // place.
    let own = namespace_files(namespace);
    files.retain(|path| !own.contains(path));
    // Count before truncating: the caller has to know a reference was cut off.
    let total = files.len();
    files.truncate(MAX_CROSS_NAMESPACE_FILES);
    CrossScan { files, total }
}

/// Refuses the rename when the cross-namespace scan would be truncated.
///
/// A full scan past the cap was not performed, so a fully qualified reference in
/// the file just past [`MAX_CROSS_NAMESPACE_FILES`] would keep the old id and
/// only blow up at runtime (`BindingException: Invalid bound statement`). Rather
/// than apply a half-set of edits, the whole rename stops here — before any edit
/// is planned. The message carries the real count and the cap so the reader can
/// tell "the scan was cut" from "there was nothing to change".
fn refuse_if_scan_truncated(scan: &CrossScan) -> Result<(), Error> {
    if scan.total <= MAX_CROSS_NAMESPACE_FILES {
        return Ok(());
    }
    let detail = if crate::i18n::is_chinese() {
        format!(
            "其它命名空间有 {} 个 mapper，超过上限 {}；本次重命名已取消。",
            scan.total, MAX_CROSS_NAMESPACE_FILES
        )
    } else {
        format!(
            "{} mapper files in other namespaces; cap {}; the rename was cancelled.",
            scan.total, MAX_CROSS_NAMESPACE_FILES
        )
    };
    Err(refuse_with("rename.scan_truncated", &detail))
}

/// Whether the rename this [`Hit`] starts would be refused for a truncated
/// cross-namespace scan. Only the method and statement paths run that scan; a
/// result-map rename never leaves its namespace, so it is never truncated.
fn scan_would_truncate(hit: &Hit) -> bool {
    let namespace = match &hit.target {
        Target::Method { facts, .. } => facts.fqn.as_deref().map(str::to_owned),
        Target::Statement { facts, .. } => facts.namespace.as_ref().map(|ns| ns.name.clone()),
        Target::ResultMap { .. } => return false,
    };
    let Some(namespace) = namespace else {
        return false;
    };
    cross_namespace_files(&namespace).total > MAX_CROSS_NAMESPACE_FILES
}

/// True when `reference` names the statement `old` of `namespace` **fully
/// qualified**: the prefix is that namespace byte for byte and the last segment
/// is `old`.
///
/// Only the qualified spelling counts here. A bare `select="old"` inside another
/// mapper resolves against *that* mapper's namespace (MyBatis resolves an
/// unqualified statement id against the mapper that declares the `resultMap`),
/// so it names that namespace's statement — possibly one with the same id — and
/// is not ours to touch. Spring's shortened spelling (`c.a.m.UserMapper.old`) is
/// not accepted either: a rename that edits a prefix it did not verify byte for
/// byte is a rename that can hit another project's mapper.
fn cross_reference_names(reference: &Named, namespace: &str, old: &str) -> bool {
    match reference.name.rsplit_once('.') {
        Some((prefix, id)) => prefix == namespace && id == old,
        None => false,
    }
}

/// Appends the edits that carry the cross-mapper references to `old` along with
/// the rename: `<association select="namespace.old">` in **any other** mapper's
/// XML becomes `<association select="namespace.new_name">`, prefix untouched.
///
/// A file the project refuses to read (deleted between the index and the read,
/// binary, outside this root) is skipped rather than fatal: the rename stays
/// correct for every reference it could read, and a refusal here would make one
/// stale file block a rename that has nothing to do with it.
fn add_cross_namespace_edits(
    plan: &mut Plan,
    doc: &Document,
    root: &str,
    namespace: &str,
    files: &[String],
    old: &str,
    new_name: &str,
) {
    for path in files {
        let Ok(text) = read(root, path, doc) else {
            continue;
        };
        for reference in nested_select_refs(&text) {
            if !cross_reference_names(&reference, namespace, old) {
                continue;
            }
            plan.add(
                path,
                TextEdit {
                    range: reference.range,
                    text: rewrite_ref(&reference, old, new_name),
                },
            );
        }
    }
}

/// Rename a mapper interface method and the statement it binds to.
fn plan_method(
    doc: &Document,
    facts: &JavaFacts,
    index: usize,
    new_name: &str,
    project: &Project,
    root: &str,
) -> Result<Plan, Error> {
    let method = &facts.methods[index];
    let old = method.name.name.clone();
    // A sibling method already using the new name is a Java compile error.
    if facts
        .methods
        .iter()
        .enumerate()
        .any(|(i, m)| i != index && m.name.name == new_name)
    {
        return Err(refuse_with("rename.conflict", new_name));
    }
    let namespace = facts
        .fqn
        .clone()
        .ok_or_else(|| refuse("rename.not_a_target"))?;

    // Refuse up front if the cross-mapper pass would be truncated: a fully
    // qualified reference in the file just past the cap would keep the old id
    // and only fail at runtime. The check runs before any edit is added, so a
    // truncated scan leaves the plan empty (openidea-plugins#537, third review).
    let scan = cross_namespace_files(&namespace);
    refuse_if_scan_truncated(&scan)?;

    let mut plan = Plan::default();
    plan.add(
        &doc.path,
        TextEdit {
            range: method.name.range,
            text: new_name.to_owned(),
        },
    );

    // The XML half. A mapper may have no XML at all (a `BaseMapper`-derived
    // method or an annotation), in which case only the interface changes.
    let mut paths = namespace_files(&namespace);
    if paths.is_empty() {
        locate::ensure_xml_in(project, &namespace, &doc.path);
        paths = namespace_files(&namespace);
    }
    let mut declaring = 0usize;
    for path in &paths {
        let text = read(root, path, doc)?;
        let xml = index_xml(path, &text);
        // A `<select id="newName">` already present in this namespace collides.
        if statement_ids(&xml).any(|id| id.name == new_name)
            || xml.fragments.iter().any(|f| f.name == new_name)
        {
            return Err(refuse_with("rename.conflict", new_name));
        }
        let hits: Vec<&Named> = statement_ids(&xml).filter(|id| id.name == old).collect();
        if hits.len() > 1 {
            return Err(refuse_with("rename.ambiguous", &old));
        }
        if let Some(id) = hits.first() {
            declaring += 1;
            plan.add(
                path,
                TextEdit {
                    range: id.range,
                    text: new_name.to_owned(),
                },
            );
        }
        // The reference side: an `<association>`/`<collection>` of this namespace
        // that runs the statement by name follows the declaration, otherwise the
        // `resultMap` owning it would resolve a statement that no longer exists.
        add_nested_select_edits(&mut plan, path, &text, &xml, &old, new_name);
    }
    if declaring > 1 {
        // The same id in two XML files of one namespace: MyBatis already treats
        // that as a broken mapper, so there is no single statement to rename.
        return Err(refuse_with("rename.ambiguous", &old));
    }
    // The other half of the reference surface: another mapper's XML may run this
    // statement by its fully qualified name, and that file is not one of
    // `paths`. It has to be scanned before the plan is returned, or the rename
    // reports success with a reference in a third file still pointing at an id
    // that no longer exists (openidea-plugins#537, second review). `scan` was
    // taken up front, so a truncated set was already refused.
    add_cross_namespace_edits(
        &mut plan,
        doc,
        root,
        &namespace,
        &scan.files,
        &old,
        new_name,
    );
    Ok(plan)
}

/// Rename a statement id and the interface method it binds to.
fn plan_statement(
    doc: &Document,
    facts: &XmlFacts,
    index: usize,
    new_name: &str,
    project: &Project,
    root: &str,
) -> Result<Plan, Error> {
    let statement = &facts.statements[index];
    let old = statement
        .id
        .as_ref()
        .map(|id| id.name.clone())
        .ok_or_else(|| refuse("rename.not_a_target"))?;
    let id_range = statement
        .id
        .as_ref()
        .map(|id| id.range)
        .ok_or_else(|| refuse("rename.not_a_target"))?;
    let namespace = facts
        .namespace
        .as_ref()
        .map(|ns| ns.name.clone())
        .ok_or_else(|| refuse("rename.not_a_target"))?;

    if statement_ids(facts).any(|id| id.name == new_name)
        || facts.fragments.iter().any(|f| f.name == new_name)
    {
        return Err(refuse_with("rename.conflict", new_name));
    }
    if statement_ids(facts).filter(|id| id.name == old).count() > 1 {
        return Err(refuse_with("rename.ambiguous", &old));
    }

    // Same up-front refusal as `plan_method`: a truncated cross-mapper scan
    // means a reference would keep the old id, so no edit is produced at all.
    let scan = cross_namespace_files(&namespace);
    refuse_if_scan_truncated(&scan)?;

    let java_path = interface_path(project, &namespace, &doc.path)?
        .ok_or_else(|| refuse_with("rename.no_interface", &namespace))?;
    let java_text = read(root, &java_path, doc)?;
    let java = index_java(&java_path, &java_text);
    let method = java
        .methods
        .iter()
        .find(|m| m.name.name == old)
        .ok_or_else(|| refuse_with("rename.unpaired", &old))?;

    let mut plan = Plan::default();
    plan.add(
        &doc.path,
        TextEdit {
            range: id_range,
            text: new_name.to_owned(),
        },
    );
    plan.add(
        &java_path,
        TextEdit {
            range: method.name.range,
            text: new_name.to_owned(),
        },
    );
    // The reference side: a nested query of this namespace that runs `old` by
    // name follows the id it points at…
    add_nested_select_edits(&mut plan, &doc.path, &doc.text, facts, &old, new_name);
    // …and so does a fully qualified reference from another mapper's XML, which
    // this document never holds. Sibling files of *this* namespace stay out of
    // scope, exactly as before: this path edits the document in hand plus the
    // interface, and reading the rest of the namespace would add a new refusal
    // surface (an unreadable sibling) to a rename that works today. `scan` was
    // taken up front, so a truncated set was already refused.
    add_cross_namespace_edits(
        &mut plan,
        doc,
        root,
        &namespace,
        &scan.files,
        &old,
        new_name,
    );
    Ok(plan)
}

/// Rename a `<resultMap id>` and every reference to it in its namespace.
fn plan_result_map(
    doc: &Document,
    facts: &XmlFacts,
    index: usize,
    new_name: &str,
    project: &Project,
    root: &str,
) -> Result<Plan, Error> {
    let result_map = &facts.result_maps[index];
    let old = result_map
        .id
        .as_ref()
        .map(|id| id.name.clone())
        .ok_or_else(|| refuse("rename.not_a_target"))?;
    let namespace = facts
        .namespace
        .as_ref()
        .map(|ns| ns.name.clone())
        .ok_or_else(|| refuse("rename.not_a_target"))?;

    // Every XML of the namespace, the current document first.
    let mut paths = namespace_files(&namespace);
    if paths.is_empty() {
        locate::ensure_xml_in(project, &namespace, &doc.path);
        paths = namespace_files(&namespace);
    }
    if !paths.iter().any(|p| p == &doc.path) {
        paths.insert(0, doc.path.clone());
    }

    let mut plan = Plan::default();
    let mut declarations = 0usize;
    for path in &paths {
        let text = read(root, path, doc)?;
        let xml = if path == &doc.path {
            facts.clone()
        } else {
            index_xml(path, &text)
        };
        let local_new = local_name(&xml, new_name);
        let local_old = local_name(&xml, &old);
        // A second result map with the new name is a conflict.
        if xml
            .result_maps
            .iter()
            .any(|rm| rm.id.as_ref().is_some_and(|id| id.name == local_new))
        {
            return Err(refuse_with("rename.conflict", new_name));
        }
        let declares: Vec<&Named> = xml
            .result_maps
            .iter()
            .filter_map(|rm| rm.id.as_ref())
            .filter(|id| id.name == local_old)
            .collect();
        if declares.len() > 1 {
            return Err(refuse_with("rename.ambiguous", &old));
        }
        if let Some(id) = declares.first() {
            declarations += 1;
            plan.add(
                path,
                TextEdit {
                    range: id.range,
                    text: rewrite_ref(id, &local_old, new_name),
                },
            );
        }
        // `resultMap=` references (statements, associations, collections, cases).
        for reference in &xml.result_map_refs {
            if reference_names(reference, &xml, &local_old) {
                plan.add(
                    path,
                    TextEdit {
                        range: reference.range,
                        text: rewrite_ref(reference, &local_old, new_name),
                    },
                );
            }
        }
        // `extends=` on another result map.
        for rm in &xml.result_maps {
            if let Some(extends) = &rm.extends
                && reference_names(extends, &xml, &local_old)
            {
                plan.add(
                    path,
                    TextEdit {
                        range: extends.range,
                        text: rewrite_ref(extends, &local_old, new_name),
                    },
                );
            }
        }
    }
    if declarations == 0 {
        return Err(refuse_with("rename.not_a_target", &old));
    }
    if declarations > 1 {
        return Err(refuse_with("rename.ambiguous", &old));
    }

    // The Java side: `@Results(id = "old")` declares the same namespace id and
    // `@ResultMap("old")` references it. Editing them keeps the pair together.
    // A result map with no mapper interface has no Java `@ResultMap` side, so a
    // missing interface is fine here; an ambiguous one is still refused.
    if let Some(java_path) = interface_path(project, &namespace, &doc.path)? {
        let java_text = read(root, &java_path, doc)?;
        let java = index_java(&java_path, &java_text);
        for method in &java.methods {
            for id in &method.result_ids {
                if id.name == old {
                    plan.add(
                        &java_path,
                        TextEdit {
                            range: id.range,
                            text: new_name.to_owned(),
                        },
                    );
                }
            }
            for reference in &method.result_maps {
                if reference_names(reference, facts, &old) {
                    plan.add(
                        &java_path,
                        TextEdit {
                            range: reference.range,
                            text: rewrite_ref(reference, &old, new_name),
                        },
                    );
                }
            }
        }
    }
    Ok(plan)
}

/// The namespace-local form of `name` in `facts`: a reference written
/// `namespace.name` is matched on its `name` half.
fn local_name(facts: &XmlFacts, name: &str) -> String {
    match (name.rsplit_once('.'), facts.namespace.as_ref()) {
        (Some((ns, local)), Some(namespace)) if ns == namespace.name => local.to_owned(),
        _ => name.to_owned(),
    }
}

/// True when `reference` names the result map id `local` of `facts`, either
/// bare or with this namespace's prefix.
fn reference_names(reference: &Named, facts: &XmlFacts, local: &str) -> bool {
    local_name(facts, &reference.name) == local
}

/// The replacement text for a reference: keep a `namespace.` prefix, swap the id.
fn rewrite_ref(reference: &Named, local_old: &str, new_name: &str) -> String {
    match reference.name.rsplit_once('.') {
        Some((prefix, id)) if id == local_old => format!("{prefix}.{new_name}"),
        _ => new_name.to_owned(),
    }
}

/// The XML files that declare `namespace`, from the in-process statement index,
/// sorted so the edit order does not depend on hashing.
fn namespace_files(namespace: &str) -> Vec<String> {
    let index = xml_statements();
    // One file, one key. The host's feed spells paths with `/` while `locate`
    // hands back `\`, so an exact-string dedup kept the same document twice —
    // and the plan then carried one half of a file's edits under each spelling
    // (2026-12-07: the nested `select=` edit landed in the entry the host did
    // not apply, so the rename reported success with the reference untouched).
    let mut files: Vec<String> = index
        .files_for_namespace(namespace)
        .into_iter()
        .map(|p| p.replace('\\', "/"))
        .collect();
    drop(index);
    files.sort();
    files.dedup();
    files
}

/// The file of the mapper interface `namespace`, reading it from disk when the
/// host's feed left it out. Two files declaring the same fully-qualified type is
/// a broken project, and renaming through one of them would silently miss the
/// other, so that is a refusal too.
fn interface_path(project: &Project, namespace: &str, near: &str) -> Result<Option<String>, Error> {
    let mut hits = interface_paths_indexed(namespace);
    if hits.is_empty() {
        locate::ensure_java_in(project, namespace, near);
        hits = interface_paths_indexed(namespace);
    }
    match hits.as_slice() {
        [only] => Ok(Some(only.clone())),
        [] => Ok(None),
        _ => Err(refuse_with("rename.ambiguous", namespace)),
    }
}

/// Every indexed file whose top-level type is exactly `namespace`.
fn interface_paths_indexed(namespace: &str) -> Vec<String> {
    let java = java_methods();
    let mut hits: Vec<String> = java
        .class_location(namespace)
        .into_iter()
        .filter(|l| l.fqn == namespace)
        .map(|l| l.file.clone())
        .collect();
    drop(java);
    hits.sort();
    hits.dedup();
    hits
}

impl RenameProvider for crate::Main {
    fn prepare_rename(&mut self, doc: &Document, at: Position) -> Option<PrepareRename> {
        let hit = target_in(doc, at)?;
        // The editing path has no error channel (`Option`, not `Result`), so a
        // rename that `rename` would refuse for a truncated cross-mapper scan is
        // simply not offered here — better than lighting up a rename that will
        // then stop with the numbered reason.
        if scan_would_truncate(&hit) {
            return None;
        }
        Some(PrepareRename {
            range: hit.range,
            placeholder: Some(hit.name),
        })
    }

    fn rename(
        &mut self,
        doc: &Document,
        at: Position,
        new_name: &str,
    ) -> Result<Vec<(String, Vec<TextEdit>)>, Error> {
        let new_name = new_name.trim();
        if !is_identifier(new_name) {
            return Err(refuse("rename.bad_name"));
        }
        let hit = target_in(doc, at).ok_or_else(|| refuse("rename.not_a_target"))?;
        if hit.name == new_name {
            // Renaming to the same name: nothing to do, and nothing to refuse.
            return Ok(Vec::new());
        }
        // A virtual document is read-only; refuse before touching any project.
        if scheme_of(&doc.path).is_some() {
            return Err(refuse_with("rename.read_only", &doc.path));
        }
        let project = project_of(&doc.path)?;
        let root = project
            .root()
            .map_err(|_| refuse_with("rename.no_project", &doc.path))?;

        let plan = match hit.target {
            Target::Method { facts, index } => {
                plan_method(doc, &facts, index, new_name, &project, &root)?
            }
            Target::Statement { facts, index } => {
                plan_statement(doc, &facts, index, new_name, &project, &root)?
            }
            Target::ResultMap { facts, index } => {
                plan_result_map(doc, &facts, index, new_name, &project, &root)?
            }
        };
        if plan.count() == 0 {
            return Err(refuse("rename.not_a_target"));
        }
        Ok(plan.finish())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::indexer::{clear_indexes, index_source};

    const OWN: &str = "<mapper namespace=\"com.acme.mapper.UserMapper\">\n  <select id=\"findById\">select 1</select>\n</mapper>";

    /// One mapper XML of another namespace, `n` statements and a fully
    /// qualified reference to ours, so a cross-namespace pass has something to
    /// find in every file it reads.
    fn other_mapper(n: usize) -> String {
        format!(
            "<mapper namespace=\"com.acme.mapper.Mapper{n}\">\n  <resultMap id=\"R\">\n    <association property=\"u\" column=\"user_id\" select=\"com.acme.mapper.UserMapper.findById\"/>\n  </resultMap>\n  <select id=\"findById\">select 1</select>\n</mapper>"
        )
    }

    /// The cross-mapper pass reads every *other* namespace's mapper, so it is
    /// capped. The cap is a count and not a clock: the same rename has to touch
    /// the same files on every run, and a wall-clock cut-off would rewrite a
    /// different subset on a loaded machine.
    #[test]
    fn providers_rename_caps_the_cross_namespace_files_it_reads() {
        let _guard = crate::views::test_state_lock();
        clear_indexes();
        index_source("/project/mapper/UserMapper.xml", OWN);
        // The same document under the other separator spelling: the host's feed
        // and `locate` disagree, so it must not count twice.
        index_source(r"/project\mapper\UserMapper.xml", OWN);
        let total = MAX_CROSS_NAMESPACE_FILES + 40;
        for n in 0..total {
            index_source(&format!("/project/mapper/Mapper{n}.xml"), &other_mapper(n));
        }

        let scan = cross_namespace_files("com.acme.mapper.UserMapper");
        assert_eq!(
            scan.total, total,
            "the pre-cap total is reported so the caller can refuse a truncated scan"
        );
        let files = scan.files;
        assert_eq!(
            files.len(),
            MAX_CROSS_NAMESPACE_FILES,
            "one rename reads at most the cap, never the whole project"
        );
        assert!(
            files.iter().all(|path| !path.contains('\\')),
            "paths are normalised before de-duplication: {files:?}"
        );
        assert!(
            !files.iter().any(|path| path.ends_with("UserMapper.xml")),
            "our own namespace's files are the caller's business, not this pass's"
        );
        let mut sorted = files.clone();
        sorted.sort();
        sorted.dedup();
        assert_eq!(sorted, files, "sorted and de-duplicated, deterministic");
        clear_indexes();
    }

    /// Only the fully qualified spelling names our statement. A bare id in
    /// another mapper resolves against *that* mapper's namespace, and a
    /// shortened prefix was never verified byte for byte.
    #[test]
    fn providers_rename_only_matches_a_fully_qualified_cross_reference() {
        let _guard = crate::views::test_state_lock();
        let named = |name: &str| Named {
            name: name.to_owned(),
            range: Range::default(),
        };
        let namespace = "com.acme.mapper.UserMapper";
        assert!(cross_reference_names(
            &named("com.acme.mapper.UserMapper.findById"),
            namespace,
            "findById"
        ));
        assert!(
            !cross_reference_names(&named("findById"), namespace, "findById"),
            "a bare id is that mapper's own statement"
        );
        assert!(
            !cross_reference_names(&named("c.a.m.UserMapper.findById"), namespace, "findById"),
            "a shortened prefix is not this namespace byte for byte"
        );
        assert!(
            !cross_reference_names(
                &named("com.acme.mapper.UserMapper.findByIdX"),
                namespace,
                "findById"
            ),
            "the last segment has to be the id"
        );
        assert!(
            !cross_reference_names(
                &named("com.acme.mapper.UserMapperX.findById"),
                namespace,
                "findById"
            ),
            "a namespace that merely starts the same way is another mapper"
        );
    }
}
