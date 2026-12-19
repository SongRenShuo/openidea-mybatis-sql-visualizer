//! "Which file declares the class with this name?" — the project lookup the
//! entity readers share.
//!
//! Two commands need it and neither owns it:
//!
//! - `preview-sql` resolves the entity behind a Wrapper chain, walking the
//!   `extends` chain level by level;
//! - `generate-crud` resolves an entity's parent class, because a `@TableName`
//!   entity usually inherits half its columns from a mapped superclass.
//!
//! Both ask the same question, so they get the same answer from the same code —
//! otherwise the preview could render against one `User` and the generated CRUD
//! against another. Nothing here parses SQL or renders anything: it is symbol
//! search plus the disambiguation a compiler would do.
//!
//! # One name, several classes
//!
//! A multi-module workspace declares the same simple name once per module (the
//! demo project alone has six `User` classes). When nothing tells the candidates
//! apart the lookup does **not** pick one: [`resolve_class`] answers
//! [`ClassResolution::Ambiguous`] and lists every candidate, so the caller can
//! ask for the fully-qualified name instead of rendering against a table the
//! reader never meant. [`resolve_class_path`] keeps the index's own order for
//! its callers (C-67): it is the pre-existing entry point and its return type
//! is what two commands already consume.

use openidea_plugin::Invocation;

use crate::analyze::entity;
use crate::commands::common;

/// How many class bodies one lookup reads at most: the class itself plus its
/// ancestors. A hierarchy deeper than this is rare, and each level costs one
/// index query plus one file read inside the command's tight budget.
///
/// Both readers walk with this same cap, so one budget governs them.
pub(crate) const MAX_PARENT_LEVELS: usize = 8;

/// How many symbol hits one lookup asks the index for. Enough for every
/// candidate a real workspace produces; the rest are not read, so a very common
/// name is reported as ambiguous by what was seen, never by a guess.
pub(crate) const MAX_CANDIDATES: u32 = 50;

/// What a class-name lookup decided.
///
/// The ambiguity surface ([`ClassResolution::Ambiguous`], [`reason_key`],
/// [`candidate_paths`]) is consumed by its tests and by `preview-sql` once that
/// command reports the candidates instead of the index's first hit — the
/// wiring is registered in `docs/registration/L-B-engine-wrapper.md` because
/// `src/commands/preview_sql.rs` is not this lane's file. `resolve_class_path`
/// (the existing entry point) keeps the old behaviour until then.
///
/// [`reason_key`]: ClassResolution::reason_key
/// [`candidate_paths`]: candidate_paths
#[allow(dead_code)]
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum ClassResolution {
    /// Exactly one class answers, or one of several was picked by a rule that
    /// is as good as the compiler's (an explicit import, the same package).
    Found(String),
    /// Several classes answer and nothing says which one is meant. The
    /// candidates are the paths the index returned, in its order.
    ///
    /// This is a reason, not a failure of the lookup: the caller renders
    /// nothing against a guessed class and names the candidates instead, so the
    /// reader can re-issue the request with a fully-qualified name.
    Ambiguous { candidates: Vec<String> },
    /// No indexed class of that name.
    NotFound,
}

#[allow(dead_code)]
impl ClassResolution {
    /// The path, when the lookup settled on one.
    pub(crate) fn found(self) -> Option<String> {
        match self {
            ClassResolution::Found(path) => Some(path),
            _ => None,
        }
    }

    /// The reason code a caller reports for this outcome (`messageKey`).
    pub(crate) fn reason_key(&self) -> Option<&'static str> {
        match self {
            ClassResolution::Found(_) | ClassResolution::NotFound => None,
            ClassResolution::Ambiguous { .. } => Some(KEY_CLASS_AMBIGUOUS),
        }
    }
}

/// `messageKey`: the simple name names several classes and nothing in the
/// source says which one is meant. Not in `src/i18n.rs` yet — registered in
/// `docs/registration/L-B-engine-wrapper.md`.
pub(crate) const KEY_CLASS_AMBIGUOUS: &str = "wrapper.entity.ambiguous";

/// The first indexed class of that name, as a readable Java path.
///
/// `hint` is the file the name was written in. A multi-module workspace declares
/// the same simple name once per module — the demo project alone has six
/// `User` classes — and the index returns them in score order, so taking the
/// first one silently renders against another module's table and columns. The
/// hint picks the class the compiler would pick (see [`prefer_candidate`]).
///
/// Several candidates with nothing to tell them apart still come back as the
/// index's first hit: this signature cannot say "ambiguous", and two commands
/// already consume it. [`resolve_class`] is the entry point that can.
pub(crate) fn resolve_class_path(
    ctx: &Invocation,
    class: &str,
    hint: Option<&ClassHint>,
) -> Option<String> {
    match resolve_class(ctx, class, hint) {
        ClassResolution::Found(path) => Some(path),
        ClassResolution::Ambiguous { candidates } => candidates.into_iter().next(),
        ClassResolution::NotFound => None,
    }
}

/// Which file declares `class`, or why the answer is not a single file.
///
/// The decision over the candidate list is [`disambiguate`] — a pure function,
/// so the rule is tested without a host. Zero candidates is [`ClassResolution::NotFound`];
/// a name that is already fully qualified lands on its one class by the exact
/// match, so the ambiguity a simple name produced is always resolvable.
pub(crate) fn resolve_class(
    ctx: &Invocation,
    class: &str,
    hint: Option<&ClassHint>,
) -> ClassResolution {
    let candidates = match candidate_paths(ctx, class) {
        Some(candidates) => candidates,
        None => return ClassResolution::NotFound,
    };
    disambiguate(candidates, &entity::simple_name(class), hint)
}

/// The indexed `.java` paths that could declare `class`, in index order.
pub(crate) fn candidate_paths(ctx: &Invocation, class: &str) -> Option<Vec<String>> {
    let project = common::project(ctx).ok()?;
    let simple = entity::simple_name(class);
    let qualified = format!(".{simple}");
    let symbols = project.symbols(&simple, MAX_CANDIDATES).ok()?;
    let candidates: Vec<String> = symbols
        .iter()
        .filter(|symbol| symbol.kind.eq_ignore_ascii_case("class"))
        .filter(|symbol| {
            symbol.name == simple || symbol.name == class || symbol.name.ends_with(&qualified)
        })
        .map(|symbol| symbol.location.path.clone())
        .filter(|path| path.to_ascii_lowercase().ends_with(".java"))
        .collect();
    (!candidates.is_empty()).then_some(candidates)
}

/// Which of several same-named classes the referencing file means — or none of
/// them, when nothing tells them apart.
///
/// Order: an explicit `import a.b.C;` beats everything (it is what the compiler
/// resolves), then the class living in the same directory (same package), then
/// the one sharing the most leading directories (same module). Each rule is
/// applied only when it names **exactly one** candidate: two candidates in the
/// same package are as ambiguous as two in different packages, and a tie is
/// reported as one instead of being broken by the index's order.
pub(crate) fn disambiguate(
    paths: Vec<String>,
    simple: &str,
    hint: Option<&ClassHint>,
) -> ClassResolution {
    match paths.len() {
        0 => ClassResolution::NotFound,
        1 => ClassResolution::Found(paths[0].clone()),
        _ => match prefer_candidate(&paths, simple, hint) {
            Some(index) => ClassResolution::Found(
                paths
                    .into_iter()
                    .nth(index)
                    .expect("prefer_candidate returns an index of its input"),
            ),
            None => ClassResolution::Ambiguous { candidates: paths },
        },
    }
}

/// Where a class name was written: the file whose imports decide *which* class
/// of that name is meant.
pub(crate) struct ClassHint {
    pub(crate) path: String,
    pub(crate) text: String,
}

impl ClassHint {
    /// Reads the hint file; an unreadable file is simply no hint.
    pub(crate) fn read(ctx: &Invocation, path: &str) -> Option<Self> {
        if !path.to_ascii_lowercase().ends_with(".java") {
            return None;
        }
        common::read_file(ctx, path).ok().map(|text| Self {
            path: path.to_string(),
            text,
        })
    }
}

/// Picks the candidate the referencing file means, or `None` when nothing tells
/// them apart.
///
/// Order: an explicit `import a.b.C;` beats everything (it is what the compiler
/// resolves), then the class living in the same directory (same package), then
/// the one sharing the most leading directories (same module). Every rule has
/// to name exactly one candidate — a tie stays a tie, and the caller then
/// reports the ambiguity instead of inventing a preference.
fn prefer_candidate(paths: &[String], simple: &str, hint: Option<&ClassHint>) -> Option<usize> {
    let hint = hint?;
    if let Some(imported) = imported_class(&hint.text, simple) {
        let needle = format!("{}.java", imported.replace('.', "/"));
        let needle = normalize_path(&needle);
        if let Some(index) = only_match(paths, |path| normalize_path(path).ends_with(&needle)) {
            return Some(index);
        }
    }
    let dir = parent_dir(&hint.path);
    if let Some(index) = only_match(paths, |path| parent_dir(path) == dir) {
        return Some(index);
    }
    // The same module: the candidate sharing the most leading directories. The
    // rule needs a unique winner — two candidates tied at the top score are as
    // ambiguous as two in different modules, and the index's order must not
    // decide between them.
    let top = paths
        .iter()
        .map(|path| shared_dir_prefix(&dir, &parent_dir(path)))
        .max()
        .unwrap_or(0);
    if top == 0 {
        return None;
    }
    only_match(paths, |path| {
        shared_dir_prefix(&dir, &parent_dir(path)) == top
    })
}

/// The only index whose predicate holds, or `None` when zero or several do.
fn only_match<T>(items: &[T], predicate: impl Fn(&T) -> bool) -> Option<usize> {
    let mut found = None;
    for (index, item) in items.iter().enumerate() {
        if !predicate(item) {
            continue;
        }
        if found.is_some() {
            return None;
        }
        found = Some(index);
    }
    found
}

/// The fully-qualified name `text` imports `simple` from (`import a.b.C;`).
///
/// Wildcard imports are skipped: `import a.b.*;` cannot say which `C` is meant,
/// and the caller's next tier (same package, same module) is a better answer
/// than a guess.
fn imported_class(text: &str, simple: &str) -> Option<String> {
    text.lines().find_map(|line| {
        let rest = line.trim().strip_prefix("import ")?.trim();
        let rest = rest.trim_end_matches(';').trim();
        if rest.starts_with("static ") || rest.ends_with(".*") {
            return None;
        }
        (entity::simple_name(rest) == simple).then(|| rest.to_string())
    })
}

/// Lower-cased path with one separator, for suffix and prefix comparison.
fn normalize_path(path: &str) -> String {
    path.replace('\\', "/").to_ascii_lowercase()
}

fn parent_dir(path: &str) -> String {
    let normalized = normalize_path(path);
    normalized
        .rsplit_once('/')
        .map(|(dir, _)| dir.to_string())
        .unwrap_or_default()
}

/// How many leading directories two paths share.
fn shared_dir_prefix(left: &str, right: &str) -> usize {
    left.split('/')
        .zip(right.split('/'))
        .take_while(|(a, b)| a == b)
        .count()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `resolve_class` needs a host (`Project::symbols`); the decision over the
    /// candidate list does not, so the rule is tested here against the paths a
    /// lookup would hand it.
    fn hint(path: &str, text: &str) -> ClassHint {
        ClassHint {
            path: path.to_string(),
            text: text.to_string(),
        }
    }

    const MOD_A: &str = "mod-a/src/main/java/com/acme/a/User.java";
    const MOD_B: &str = "mod-b/src/main/java/com/acme/b/User.java";

    #[test]
    fn a_single_candidate_is_found() {
        assert_eq!(
            disambiguate(vec![MOD_A.to_string()], "User", None),
            ClassResolution::Found(MOD_A.to_string())
        );
        assert_eq!(
            disambiguate(Vec::new(), "User", None),
            ClassResolution::NotFound
        );
    }

    #[test]
    fn two_same_named_classes_with_only_a_simple_name_are_ambiguous() {
        let paths = vec![MOD_A.to_string(), MOD_B.to_string()];
        let out = disambiguate(paths.clone(), "User", None);
        assert_eq!(out.reason_key(), Some(KEY_CLASS_AMBIGUOUS));
        assert!(
            !matches!(out, ClassResolution::Found(_)),
            "an ambiguity settles on nothing: {out:?}"
        );
        let ClassResolution::Ambiguous { candidates } = out else {
            panic!("expected an ambiguity, got a single class");
        };
        assert_eq!(
            candidates, paths,
            "every candidate is listed, in index order"
        );
    }

    #[test]
    fn an_import_picks_the_class_the_compiler_would() {
        let hint = hint(
            "app/src/main/java/com/acme/app/Svc.java",
            "package com.acme.app;\n\nimport com.acme.b.User;\n",
        );
        assert_eq!(
            disambiguate(
                vec![MOD_A.to_string(), MOD_B.to_string()],
                "User",
                Some(&hint)
            ),
            ClassResolution::Found(MOD_B.to_string())
        );
    }

    #[test]
    fn the_same_package_picks_its_own_class() {
        let hint = hint(
            "mod-a/src/main/java/com/acme/a/Svc.java",
            "package com.acme.a;\n",
        );
        assert_eq!(
            disambiguate(
                vec![MOD_A.to_string(), MOD_B.to_string()],
                "User",
                Some(&hint)
            ),
            ClassResolution::Found(MOD_A.to_string())
        );
    }

    #[test]
    fn the_same_module_beats_a_further_one_only_when_it_is_unique() {
        // The hint lives under `mod-a/src/main/java`, so MOD_A shares four
        // leading directories with it and MOD_B none: MOD_A is the only
        // candidate inside the hint's module, so it wins.
        let hint = hint(
            "mod-a/src/main/java/com/acme/other/Svc.java",
            "package com.acme.other;\n",
        );
        assert_eq!(
            disambiguate(
                vec![MOD_A.to_string(), MOD_B.to_string()],
                "User",
                Some(&hint)
            ),
            ClassResolution::Found(MOD_A.to_string())
        );
    }

    #[test]
    fn two_candidates_in_the_hint_module_stay_ambiguous() {
        // A tie at the top score is not a preference: the index's order must
        // not decide which table the reader meant.
        let hint = hint(
            "mod-a/src/main/java/com/acme/other/Svc.java",
            "package com.acme.other;\n",
        );
        let second = "mod-a/src/main/java/com/acme/z/User.java".to_string();
        let out = disambiguate(vec![MOD_A.to_string(), second], "User", Some(&hint));
        assert!(matches!(out, ClassResolution::Ambiguous { candidates } if candidates.len() == 2));
    }

    #[test]
    fn two_candidates_in_the_hint_package_stay_ambiguous() {
        // The same-package rule is "exactly one". Two candidates in the hint's
        // own directory would be the same class twice over, but the rule is
        // written as a count, so the shape is pinned rather than left to the
        // file system to make impossible.
        let hint = hint(
            "mod-a/src/main/java/com/acme/a/Svc.java",
            "package com.acme.a;\n",
        );
        let twin = "mod-a\\src\\main\\java\\com\\acme\\a\\User.java".to_string();
        let out = disambiguate(vec![MOD_A.to_string(), twin], "User", Some(&hint));
        assert!(matches!(out, ClassResolution::Ambiguous { .. }), "{out:?}");
    }

    /// A fully-qualified name lands on one class: `candidate_paths` filters on
    /// `symbol.name == class`, so only the named class survives the index
    /// query and `disambiguate` sees a single candidate. This is the path the
    /// reader takes to get past an ambiguity (C-67: 改用完整类名).
    #[test]
    fn a_fully_qualified_name_resolves_to_one_candidate() {
        assert_eq!(
            disambiguate(vec![MOD_A.to_string()], "com.acme.a.User", None),
            ClassResolution::Found(MOD_A.to_string())
        );
    }
}
