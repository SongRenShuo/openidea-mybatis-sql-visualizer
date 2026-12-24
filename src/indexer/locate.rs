//! On-demand counterpart resolution: reads the one file a jump needs.
//!
//! The two location indexes ([`java_methods`](super::java_methods),
//! [`xml_statements`](super::xml_statements)) are filled by the host through
//! [`DocumentIndexer`](openidea_plugin::indexing::DocumentIndexer) — project
//! open, then every change. That feed is the host's own file inventory, and it
//! is not the whole project:
//!
//! - the host caps discovery at 20,000 files (`navigation.rs` `MAX_FILES`,
//!   `index_ops.rs` `MAX_NAVIGATION_FILES`), so a 31,000-file repository is
//!   covered only in part;
//! - after a restart the host can report an inventory of a few dozen files while
//!   `indexing` is already `false` (measured 2026-12-05: `snapshot_hydrated=124`,
//!   `discovered=0`, `plugin_navigation_files` total 99 of 24,738 Java files), so
//!   the feed never delivers the rest and the index stays at those few files.
//!
//! A jump needs exactly one counterpart file, so it does not have to wait for
//! that feed: [`ensure_java`] and [`ensure_xml`] read the file from disk through
//! `project.read`, feed it to the same index the host would have fed, and let the
//! caller retry the lookup. Nothing is guessed into a location: a candidate only
//! counts once the index resolves the namespace from its text.
//!
//! ## Three tiers, cheapest first (lane L2, plugin API 1.21)
//!
//! ```text
//! the caller's lookup
//!   → 1. the in-memory index          (java_resolves / xml_resolves)
//!   → 2. `code.semantics`             ([`semantics`]: ask the host's language
//!                                      server for the document's symbols — no
//!                                      file read, no parse)
//!   → 3. the disk pass below          (read_file → feed the index → retry)
//! ```
//!
//! Tier 2 is Java-side only and silent when unavailable: an untrusted project, a
//! refused `code.semantics` grant or a language server that is not running all
//! fall through to tier 3, which behaves exactly as it did before tier 2
//! existed. See [`semantics`] for what it can and cannot answer.
//!
//! ## Cost of the disk pass
//!
//! The host kills a command that runs past 500 ms, so the tiers are ordered by
//! cost and each is bounded:
//!
//! | tier | what it costs |
//! | --- | --- |
//! | derived paths (Maven/Gradle layout) | a handful of `read_file` calls, each a hit or a cheap `not-found` |
//! | `find_files` glob | one host call over the project index |
//! | `search_text` (XML only) | one Find in Files call, deadline-bounded by the host |
//!
//! The common layout answers at the first tier, which is why this runs on a
//! user's click rather than in the background.

use openidea_plugin::{Invocation, Project, TextQuery};

use super::{java_methods, xml_statements};

/// Files a `find_files` glob may answer with.
const GLOB_LIMIT: u32 = 8;
/// Matches `search_text` may answer with (one per declaring file).
const SEARCH_LIMIT: u32 = 20;

/// Makes the mapper interface `fqn` resolvable, reading it from disk when the
/// host's feed left it out. `near` is the file the caller already holds (the
/// mapper XML); its module narrows the candidate paths.
///
/// Answers whether the index now resolves the type. Callers retry the lookup and
/// keep their own "not indexed" answer when this says `false`.
///
/// Tier 2 first (see the module doc): the language server already holds the
/// project parsed, so asking it costs no file read. It answers `false` for an
/// untrusted project, a refused grant, a language server that is not running and
/// a type no server describes — all of which leave the disk pass below exactly
/// as it was.
pub fn ensure_java(ctx: &Invocation, fqn: &str, near: &str) -> bool {
    match ctx.project() {
        Some(project) => ensure_java_in(&project, fqn, near),
        None => false,
    }
}

/// [`ensure_java`] against a project handle the caller already holds.
///
/// The rename provider runs outside a command, so it has no [`Invocation`]: it
/// reaches the project through `host::project_of(doc.path)` and shares the same
/// read-from-disk fallback through this entry point.
pub fn ensure_java_in(project: &Project, fqn: &str, near: &str) -> bool {
    if java_resolves(fqn) {
        return true;
    }
    if super::semantics::ensure_java(project, fqn, near) && java_resolves(fqn) {
        return true;
    }
    let Some(rel) = relative_source(fqn) else {
        return false;
    };
    // Tier 1: the standard layout, relative to the module `near` belongs to and
    // to the project root (a module-less layout).
    for base in bases(project, near) {
        for source in ["src/main/java", "src/test/java"] {
            let path = format!("{base}/{source}/{rel}");
            if feed(project, &path) && java_resolves(fqn) {
                return true;
            }
        }
    }
    // Tier 2: the same relative path anywhere in the project (a non-standard
    // source root, or the interface in another module).
    for path in glob(project, &format!("**/{rel}")) {
        if feed(project, &path) && java_resolves(fqn) {
            return true;
        }
    }
    false
}

/// Makes the mapper XML that declares `fqn` resolvable, reading it from disk
/// when the host's feed left it out. `near` is the interface file the caller
/// already holds.
pub fn ensure_xml(ctx: &Invocation, fqn: &str, near: &str) -> bool {
    let Some(project) = ctx.project() else {
        return false;
    };
    if ensure_xml_in(&project, fqn, near) {
        return true;
    }
    // Tier 3: a file named something else entirely. The namespace declaration is
    // the only thing that names it, so ask Find in Files. The host bounds this
    // call by the invocation's deadline, so it cannot overrun the command budget.
    let query = TextQuery {
        pattern: fqn.to_string(),
        regex: false,
        case_sensitive: true,
        whole_word: false,
        include: vec!["**/*.xml".to_string()],
        exclude: Vec::new(),
    };
    let Ok(found) = project.search_text(&query, SEARCH_LIMIT) else {
        return false;
    };
    for hit in found.matches {
        if feed(&project, &hit.location.path) && xml_resolves(fqn) {
            return true;
        }
    }
    false
}

/// [`ensure_xml`] against a project handle the caller already holds (see
/// [`ensure_java_in`]). The Find in Files tier needs a deadline, which only an
/// [`Invocation`] carries, so it is skipped here; the two `find_files` tiers are
/// the ones that answer for a conventional layout and they cost no search.
pub fn ensure_xml_in(project: &Project, fqn: &str, near: &str) -> bool {
    if xml_resolves(fqn) {
        return true;
    }
    let Some(simple) = fqn.rsplit('.').next().filter(|s| !s.is_empty()) else {
        return false;
    };
    // Tier 1: MyBatis' two conventional homes for a mapper file — the `mapper`
    // folder of the module's resources, and the package-shaped one.
    let packaged = fqn.replace('.', "/") + ".xml";
    for base in bases(project, near) {
        for candidate in [
            format!("{base}/src/main/resources/mapper/{simple}.xml"),
            format!("{base}/src/main/resources/{packaged}"),
            format!("{base}/src/main/resources/{simple}.xml"),
        ] {
            if feed(project, &candidate) && xml_resolves(fqn) {
                return true;
            }
        }
    }
    // Tier 2: a mapper file named after the interface, wherever it lives.
    for path in glob(project, &format!("**/{simple}.xml")) {
        if feed(project, &path) && xml_resolves(fqn) {
            return true;
        }
    }
    false
}

/// True when the Java index already answers the type `name` names.
///
/// `name` may be a fully qualified name (a logger's `com.acme.UserMapper`) or
/// the bare simple name the enhanced channel's `mk` carries
/// (`UserMapper#selectById`). Matching only `l.fqn == name` made the disk
/// fallback below dead for a simple name: the file was read from disk and
/// indexed with its real package (`com.acme.UserMapper`), then this check still
/// compared that FQN against `UserMapper` and answered false — so the jump gave
/// up as "no source". The simple name is compared too.
fn java_resolves(name: &str) -> bool {
    let java = java_methods();
    let hit = java
        .class_location(name)
        .iter()
        .any(|l| l.fqn == name || l.class_simple == name);
    drop(java);
    hit
}

/// True when some indexed mapper XML declares `fqn`.
fn xml_resolves(fqn: &str) -> bool {
    let xml = xml_statements();
    let hit = !xml.files_for_namespace(fqn).is_empty();
    drop(xml);
    hit
}

/// Reads `path` and enters it into the location index its extension belongs to.
///
/// A path the project does not hold is `false` and costs one failed read; the
/// text of a hit replaces whatever the path contributed before, so a file the
/// host already fed is re-entered rather than doubled.
fn feed(project: &Project, path: &str) -> bool {
    if path.is_empty() {
        return false;
    }
    let Ok(text) = project.read_file(path) else {
        return false;
    };
    super::index_source(path, &text);
    true
}

/// The `read_file` bases to try for `near`: its module root first, then the
/// project root.
///
/// Shared with [`semantics`](super::semantics), which derives the same candidate
/// paths to ask the language server about: one layout rule, so the two tiers
/// cannot disagree about where a mapper interface may live.
pub(crate) fn bases(project: &Project, near: &str) -> Vec<String> {
    let mut bases: Vec<String> = Vec::new();
    if let Some(module) = module_root(near) {
        bases.push(module);
    }
    if let Ok(root) = project.root()
        && !bases.iter().any(|base| base == &root)
    {
        bases.push(root);
    }
    bases
}

/// The module a Maven/Gradle-standard path belongs to: everything before its
/// `src/main/` or `src/test/` segment.
fn module_root(path: &str) -> Option<String> {
    let at = path
        .find("/src/main/")
        .or_else(|| path.find("/src/test/"))?;
    Some(path[..at].to_string())
}

/// `com.acme.UserMapper` → `com/acme/UserMapper.java`, or `None` when the name
/// is not a dotted Java type. Shared with [`semantics`](super::semantics).
pub(crate) fn relative_source(fqn: &str) -> Option<String> {
    let fqn = fqn.trim();
    if fqn.is_empty() || !fqn.split('.').all(|segment| !segment.is_empty()) {
        return None;
    }
    Some(format!("{}.java", fqn.replace('.', "/")))
}

/// The absolute paths a project glob answers with, or nothing when the call
/// fails (an unusable pattern, or a project the host cannot enumerate).
fn glob(project: &Project, pattern: &str) -> Vec<String> {
    project.find_files(pattern, GLOB_LIMIT).unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_module_root_is_the_part_before_the_source_set() {
        assert_eq!(
            module_root("/p/shop/src/main/resources/mapper/UserMapper.xml"),
            Some("/p/shop".to_string())
        );
        assert_eq!(
            module_root("/p/shop/src/test/java/com/acme/UserMapper.java"),
            Some("/p/shop".to_string())
        );
        assert_eq!(module_root("/p/flat/UserMapper.xml"), None);
    }

    #[test]
    fn a_dotted_name_becomes_a_source_path_and_a_junk_name_does_not() {
        assert_eq!(
            relative_source("com.acme.mapper.UserMapper"),
            Some("com/acme/mapper/UserMapper.java".to_string())
        );
        assert_eq!(
            relative_source("UserMapper"),
            Some("UserMapper.java".to_string())
        );
        assert_eq!(relative_source("com..UserMapper"), None);
        assert_eq!(relative_source("  "), None);
    }
}
