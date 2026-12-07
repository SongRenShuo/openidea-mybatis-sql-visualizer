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

use openidea_plugin::Invocation;

use crate::analyze::entity;
use crate::commands::common;

/// How many class bodies one lookup reads at most: the class itself plus its
/// ancestors. A hierarchy deeper than this is rare, and each level costs one
/// index query plus one file read inside the command's tight budget.
///
/// Both readers walk with this same cap, so one budget governs them.
pub(crate) const MAX_PARENT_LEVELS: usize = 8;

/// The first indexed class of that name, as a readable Java path.
///
/// `hint` is the file the name was written in. A multi-module workspace declares
/// the same simple name once per module — the demo project alone has six
/// `User` classes — and the index returns them in score order, so taking the
/// first one silently renders against another module's table and columns. The
/// hint picks the class the compiler would pick (see [`prefer_candidate`]).
pub(crate) fn resolve_class_path(
    ctx: &Invocation,
    class: &str,
    hint: Option<&ClassHint>,
) -> Option<String> {
    let project = common::project(ctx).ok()?;
    let simple = entity::simple_name(class);
    let qualified = format!(".{simple}");
    let symbols = project.symbols(&simple, 50).ok()?;
    let candidates: Vec<String> = symbols
        .iter()
        .filter(|symbol| symbol.kind.eq_ignore_ascii_case("class"))
        .filter(|symbol| {
            symbol.name == simple || symbol.name == class || symbol.name.ends_with(&qualified)
        })
        .map(|symbol| symbol.location.path.clone())
        .filter(|path| path.to_ascii_lowercase().ends_with(".java"))
        .collect();
    match candidates.len() {
        0 => None,
        1 => candidates.into_iter().next(),
        _ => {
            let pick = prefer_candidate(&candidates, &simple, hint).unwrap_or(0);
            candidates.into_iter().nth(pick)
        }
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
/// the one sharing the most leading directories (same module). A tie stays a
/// tie: the caller then keeps the index's own order instead of inventing a
/// preference.
fn prefer_candidate(paths: &[String], simple: &str, hint: Option<&ClassHint>) -> Option<usize> {
    let hint = hint?;
    if let Some(imported) = imported_class(&hint.text, simple) {
        let needle = format!("{}.java", imported.replace('.', "/"));
        let needle = normalize_path(&needle);
        if let Some(index) = paths
            .iter()
            .position(|path| normalize_path(path).ends_with(&needle))
        {
            return Some(index);
        }
    }
    let dir = parent_dir(&hint.path);
    if let Some(index) = paths.iter().position(|path| parent_dir(path) == dir) {
        return Some(index);
    }
    let mut best: Option<(usize, usize)> = None;
    for (index, path) in paths.iter().enumerate() {
        let score = shared_dir_prefix(&dir, &parent_dir(path));
        if score > 0 && best.is_none_or(|(top, _)| score > top) {
            best = Some((score, index));
        }
    }
    best.map(|(_, index)| index)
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
