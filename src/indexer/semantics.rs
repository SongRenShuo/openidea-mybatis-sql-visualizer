//! `code.semantics` (plugin API 1.21): a document's symbols, asked from the
//! host's language server instead of read from disk.
//!
//! [`locate`](super::locate) answers a jump by reading the one counterpart file
//! from disk and feeding it to the location index. That works, but it costs a
//! `read_file` and a parse on the click. The host already runs a language server
//! that holds the same project parsed (JDT for Java), and API 1.21 exposes it:
//! [`Project::lsp_document_symbols`] answers a file's outline — the type, its
//! methods and their exact positions — without this plugin reading anything.
//!
//! This module is that tier, and only that tier: it answers the same question
//! [`locate::ensure_java`](super::locate::ensure_java) answers (\"which file
//! declares this type, and where are its methods\"), from the language server,
//! and enters the answer in the same [`JavaMethodIndex`] the disk pass fills. A
//! hit therefore looks exactly like a disk hit to every caller, and a miss is
//! silent: the caller falls through to the disk tiers, which are unchanged.
//!
//! ## What it can and cannot answer
//!
//! | direction | can `code.semantics` answer it? |
//! | --- | --- |
//! | XML `namespace`/`id` → Java type/method | **yes**, through `document-symbols` on the interface file |
//! | Java `fqn` → the mapper XML that declares it | **no** — see below |
//!
//! The Java→XML direction needs the `namespace` *attribute* of a candidate XML
//! file, and a language server's document symbols describe elements, not
//! attribute values (`<mapper>` is one symbol whatever its namespace). There is
//! no way to tell the right file from the symbol list, so that direction keeps
//! [`locate::ensure_xml`](super::locate::ensure_xml) and its disk tiers.
//!
//! `lsp_definition` is not used here either: it asks the *document's* language
//! server, and a mapper XML is served by an XML server (LemMinX) that knows
//! nothing about MyBatis or Java. A definition query from `namespace="…"` has no
//! answer to give.
//!
//! ## Cost
//!
//! One `lsp_document_symbols` per candidate path, cheapest first: the derived
//! Maven/Gradle path under the module root and under the project root, then a
//! `find_files` glob (the host's own project index — no disk read on our side).
//! Nothing is written to disk and nothing is parsed here.
//!
//! ## When the tier is off
//!
//! `code.semantics` only answers on a **trusted** project, and only when the
//! user granted the capability and the project's language server is running.
//! All three failures come back as an error from the host call, and all three
//! end the tier for this invocation at once — the caller then runs the disk
//! tiers exactly as before this module existed. A refusal is never cached, so
//! granting the capability later takes effect on the next click.

use std::collections::HashMap;
use std::sync::{Mutex, MutexGuard, OnceLock};

use openidea_plugin::{Error, Project, SymbolInfo};

use super::java::{JavaFacts, JavaMethod, TypeKind};
use super::{Named, locate};

/// Paths one `find_files` glob may answer with.
const GLOB_LIMIT: u32 = 8;
/// Documents whose symbol list the memo keeps.
const MEMO_LIMIT: usize = 64;

/// What one `lsp_document_symbols` call answered.
enum Answer {
    /// The document's outline.
    Symbols(Vec<SymbolInfo>),
    /// Asked, and there is nothing to read: no such file, no language server
    /// serving it, or a document that declares nothing. The next candidate path
    /// is worth a try.
    Empty,
    /// `code.semantics` is not granted, or the project is not trusted. Every
    /// further call answers the same, so the tier gives up at once instead of
    /// asking once per candidate.
    Unavailable,
}

/// Makes the mapper interface `fqn` resolvable from the language server's own
/// model, entering its type and methods in the Java location index.
///
/// Answers whether the tier produced something; the caller still checks the
/// index (the entry can be refused by its budget), exactly as it does after the
/// disk pass. `near` is the file the caller already holds (the mapper XML); its
/// module narrows the candidate paths.
pub fn ensure_java(project: &Project, fqn: &str, near: &str) -> bool {
    let Some(rel) = locate::relative_source(fqn) else {
        return false;
    };
    let Some(simple) = fqn.rsplit('.').next().filter(|name| !name.is_empty()) else {
        return false;
    };
    // A document already asked about: the language server has not moved it, and
    // the memo is dropped with the indexes (`clear_cache`).
    if let Some(facts) = remembered(fqn) {
        super::java_methods().add_facts(&facts, 0);
        return true;
    }
    for path in candidates(project, &rel, near) {
        let symbols = match ask(project, &path) {
            Answer::Symbols(symbols) => symbols,
            Answer::Empty => continue,
            Answer::Unavailable => return false,
        };
        let Some(facts) = facts_from_symbols(fqn, simple, &symbols) else {
            continue;
        };
        remember(fqn, &facts);
        super::java_methods().add_facts(&facts, 0);
        return true;
    }
    false
}

/// The paths worth asking about, cheapest first.
///
/// The derived ones cost one host call each and answer at once for a
/// Maven/Gradle layout; the glob covers a non-standard source root and a second
/// module. Both are bounded, and neither reads a file.
fn candidates(project: &Project, rel: &str, near: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for base in locate::bases(project, near) {
        for source in ["src/main/java", "src/test/java"] {
            push_unique(&mut out, format!("{base}/{source}/{rel}"));
        }
    }
    for path in project
        .find_files(&format!("**/{rel}"), GLOB_LIMIT)
        .unwrap_or_default()
    {
        push_unique(&mut out, path);
    }
    out
}

fn push_unique(out: &mut Vec<String>, path: String) {
    if !out.contains(&path) {
        out.push(path);
    }
}

/// Asks the host for one path's symbols.
fn ask(project: &Project, path: &str) -> Answer {
    match project.lsp_document_symbols(path) {
        Ok(symbols) if symbols.is_empty() => Answer::Empty,
        Ok(symbols) => Answer::Symbols(symbols),
        // Untrusted project, or the capability was refused: the whole tier is
        // unavailable, not this one path.
        Err(Error::Denied(_)) => Answer::Unavailable,
        // A missing file, a server that does not serve it, a cancelled or timed
        // out call: nothing to read here, try the next candidate.
        Err(_) => Answer::Empty,
    }
}

/// The facts a symbol list states about the type `simple`, or `None` when the
/// list does not describe that type.
///
/// The type is confirmed before anything is entered: a symbol of a type kind
/// named exactly `simple` and declared at the top level. A file that happens to
/// sit at the derived path but declares something else is not a hit, which is
/// the same rule [`locate`](super::locate) applies to text.
fn facts_from_symbols(fqn: &str, simple: &str, symbols: &[SymbolInfo]) -> Option<JavaFacts> {
    let (type_symbol, type_kind) = symbols.iter().find_map(|symbol| {
        let kind = type_kind_of(&symbol.kind)?;
        (symbol.name == simple && symbol.container.is_none()).then_some((symbol, kind))
    })?;
    // The language server spells a Windows path its own way; the index keys on
    // `/` (see `super::canonical`), so fold it before it becomes the facts path.
    let path = super::canonical(&type_symbol.location.path).into_owned();
    // A class inside a jar comes back as a read-only `jdt://` document. The
    // location index holds project `.java` paths and the jump opens project
    // files, so there is nothing to enter and nowhere to land: refusing here is
    // what keeps \"a jar mapper\" from being reported as supported.
    if !path.to_ascii_lowercase().ends_with(".java") {
        return None;
    }
    let methods = symbols
        .iter()
        .filter(|symbol| symbol.container.as_deref() == Some(simple) && is_callable(&symbol.kind))
        .map(|symbol| JavaMethod {
            name: Named {
                name: symbol.name.clone(),
                range: symbol.location.range,
            },
            line: symbol.location.range.start.line,
            // A symbol list carries no signature, so no parameters: the
            // overload rule (`arity`) has nothing to work with here. It only
            // matters for a file the index did not hold at all, where the
            // alternative is not knowing the method either.
            params: Vec::new(),
            sql: Vec::new(),
            provider: None,
            result_maps: Vec::new(),
            result_ids: Vec::new(),
        })
        .collect();
    Some(JavaFacts {
        path,
        package: fqn.rsplit_once('.').map(|(package, _)| package.to_owned()),
        imports: Vec::new(),
        type_name: Some(Named {
            name: type_symbol.name.clone(),
            range: type_symbol.location.range,
        }),
        type_kind: Some(type_kind),
        fqn: Some(fqn.to_owned()),
        // A symbol list cannot tell an annotation from an import, so these facts
        // cannot say \"this is a mapper\". The location index never reads the flag
        // (it only enters positions), and publishing graph edges from a guess is
        // exactly what the document indexer's own parse exists to avoid.
        is_mapper: false,
        supertypes: Vec::new(),
        methods,
    })
}

/// The type kind a host symbol kind names, or `None` for anything that is not a
/// type declaration. The host serialises `SymbolKind` in camelCase.
fn type_kind_of(kind: &str) -> Option<TypeKind> {
    match kind {
        "class" => Some(TypeKind::Class),
        "interface" => Some(TypeKind::Interface),
        "enum" => Some(TypeKind::Enum),
        "record" => Some(TypeKind::Record),
        _ => None,
    }
}

/// Whether a member symbol is something MyBatis can call (a statement id names a
/// method; a constructor is skipped later, as the text parser's is).
fn is_callable(kind: &str) -> bool {
    matches!(kind, "method" | "function" | "constructor")
}

// The memo ---------------------------------------------------------------
//
// The Java index is the durable cache — a hit stays addressable for every later
// lookup — so this only saves the language-server call when the index refused
// the entry (its file budget) or when the same type is asked about twice before
// a hit. It is consulted *only* when the index cannot resolve the type, so a
// file the host has fed since never reads a stale entry, and it is dropped
// together with the indexes.

static MEMO: OnceLock<Mutex<HashMap<String, JavaFacts>>> = OnceLock::new();

fn memo() -> MutexGuard<'static, HashMap<String, JavaFacts>> {
    MEMO.get_or_init(|| Mutex::new(HashMap::new()))
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

fn remembered(fqn: &str) -> Option<JavaFacts> {
    memo().get(fqn).cloned()
}

fn remember(fqn: &str, facts: &JavaFacts) {
    let mut memo = memo();
    if memo.len() >= MEMO_LIMIT && !memo.contains_key(fqn) {
        // Bounded: one arbitrary entry goes. Forgetting costs one more
        // language-server call, never a wrong answer.
        if let Some(any) = memo.keys().next().cloned() {
            memo.remove(&any);
        }
    }
    memo.insert(fqn.to_owned(), facts.clone());
}

/// Empties the memo. Called from [`clear_indexes`](super::clear_indexes), which
/// is what a test and the host's own reset do.
pub fn clear_cache() {
    memo().clear();
}

#[cfg(test)]
mod tests {
    use super::*;
    use openidea_plugin::{Position, Range};

    fn symbol(name: &str, kind: &str, container: Option<&str>, line: u32, ch: u32) -> SymbolInfo {
        SymbolInfo {
            name: name.into(),
            kind: kind.into(),
            container: container.map(str::to_owned),
            location: openidea_plugin::Location {
                path: "/project/demo/src/main/java/com/acme/UserMapper.java".into(),
                range: Range::new(
                    Position::new(line, ch),
                    Position::new(line, ch + name.len() as u32),
                ),
            },
        }
    }

    /// A JDT-shaped outline: the interface, then its methods as flat members.
    fn outline() -> Vec<SymbolInfo> {
        vec![
            symbol("UserMapper", "interface", None, 2, 17),
            symbol("findById", "method", Some("UserMapper"), 3, 6),
            symbol("ping", "method", Some("UserMapper"), 4, 6),
        ]
    }

    #[test]
    fn an_outline_becomes_the_facts_the_index_takes() {
        let facts = facts_from_symbols("com.acme.UserMapper", "UserMapper", &outline())
            .expect("the interface is in the outline");
        assert_eq!(facts.fqn.as_deref(), Some("com.acme.UserMapper"));
        assert_eq!(facts.package.as_deref(), Some("com.acme"));
        assert_eq!(facts.type_kind, Some(TypeKind::Interface));
        assert_eq!(
            facts.type_name.as_ref().map(|n| n.name.as_str()),
            Some("UserMapper")
        );
        assert_eq!(
            facts.type_name.as_ref().map(|n| n.range.start),
            Some(Position::new(2, 17))
        );
        let names: Vec<(&str, u32)> = facts
            .methods
            .iter()
            .map(|method| (method.name.name.as_str(), method.name.range.start.line))
            .collect();
        assert_eq!(names, vec![("findById", 3), ("ping", 4)]);
        assert!(
            !facts.is_mapper,
            "a symbol list cannot tell an annotation from an import"
        );
    }

    #[test]
    fn a_file_that_declares_another_type_is_not_a_hit() {
        let other = vec![symbol("OrderMapper", "interface", None, 2, 17)];
        assert!(
            facts_from_symbols("com.acme.UserMapper", "UserMapper", &other).is_none(),
            "the derived path is not proof: the symbols have to name the type"
        );
    }

    #[test]
    fn a_nested_type_with_the_right_name_is_not_the_top_level_one() {
        let nested = vec![symbol("UserMapper", "interface", Some("Outer"), 2, 17)];
        assert!(
            facts_from_symbols("com.acme.UserMapper", "UserMapper", &nested).is_none(),
            "a nested type is not the mapper the namespace names"
        );
    }

    #[test]
    fn a_jar_class_is_refused_rather_than_half_supported() {
        // What the host answers for a class inside a jar: a read-only `jdt://`
        // document. The index holds project `.java` paths only, so there is
        // nothing to enter and nothing to open.
        let mut in_jar = outline();
        for symbol in &mut in_jar {
            symbol.location.path =
                "jdt://contents/mybatis-plus.jar/com/acme/UserMapper.class".into();
        }
        assert!(
            facts_from_symbols("com.acme.UserMapper", "UserMapper", &in_jar).is_none(),
            "a jdt:// outline is not a project file: refusing is the honest answer"
        );
    }

    #[test]
    fn a_member_of_another_container_is_not_a_method_of_this_type() {
        let mut mixed = outline();
        mixed.push(symbol("helper", "method", Some("Helper"), 9, 4));
        let facts = facts_from_symbols("com.acme.UserMapper", "UserMapper", &mixed)
            .expect("the interface is in the outline");
        assert!(
            !facts.methods.iter().any(|m| m.name.name == "helper"),
            "only the interface's own members are its methods"
        );
    }

    #[test]
    fn the_memo_is_bounded_and_clearable() {
        clear_cache();
        let facts = facts_from_symbols("com.acme.UserMapper", "UserMapper", &outline())
            .expect("the interface is in the outline");
        for index in 0..MEMO_LIMIT + 5 {
            remember(&format!("com.acme.Mapper{index}"), &facts);
        }
        assert!(
            memo().len() <= MEMO_LIMIT,
            "the memo never grows past its cap: {}",
            memo().len()
        );
        assert!(remembered("com.acme.Mapper0").is_none() || memo().len() <= MEMO_LIMIT);
        clear_cache();
        assert!(memo().is_empty());
    }
}
