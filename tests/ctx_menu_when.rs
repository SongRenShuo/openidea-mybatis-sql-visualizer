//! The project-tree context menu's `when` clauses, evaluated the way the host
//! evaluates them.
//!
//! # Why this test exists
//!
//! A `when` clause can be wrong in two ways, and only one of them is loud:
//!
//! - **Syntax.** The host refuses the package at load time
//!   (`crates/ide-host/src/plugins/ui_points.rs:302` calls `validate_when`), so a
//!   malformed clause fails loudly. Not our risk.
//! - **Meaning.** `resourceExtname == java` — missing the leading dot — is
//!   perfectly valid syntax and evaluates to `false` for every file, so the menu
//!   entry silently disappears and the submenu looks "empty". `validate_when`
//!   only checks grammar, so nothing catches this.
//!
//! A test that asserted the manifest's `when` strings equal some literal would
//! pass on the broken form too (the literal would just be recorded as broken).
//! So this test **reads `plugin.toml`, evaluates each clause against a file
//! extension, and asserts the resulting visibility matrix** — the same
//! judgement the host makes when it decides whether to show the entry.
//!
//! # The evaluator
//!
//! A transcription of the client's `compileWhen` / `evaluateWhen`
//! (`src/platform/context.ts:34-131` of the host checkout at the SDK tag this
//! repo pins), which is the code that actually runs:
//!
//! - tokens: `&&` `||` `==` `!=` (two chars), then `!` `(` `)`, then a quoted
//!   string, then an identifier `[\w.\-:/]+` — the character class includes `.`
//!   and is not anchored away from a leading one, so `.java` is a valid
//!   identifier token (`:58`).
//! - an unquoted value is coerced `"true"` → `true`, `"false"` → `false`, a
//!   finite number → number, **anything else stays the string it spells**
//!   (`:121-122`); the comparison is strict equality (`:123`).
//! - grammar: `or := and ("||" and)*`, `and := unary ("&&" unary)*`,
//!   `unary := "!" unary | "(" or ")" | cmp`, `cmp := key (("==" | "!=") value)?`.
//!
//! The Rust-side validator (`crates/ide-extension/src/when.rs:39`) uses the same
//! identifier character set, so a clause this evaluator accepts is one the
//! package gate accepts too.

use std::collections::BTreeMap;

// ---------------------------------------------------------------------------
// Manifest reading
// ---------------------------------------------------------------------------

/// One `[[contributes.menus]]` block.
#[derive(Debug, Default, Clone)]
struct MenuEntry {
    menu: String,
    command: String,
    submenu: Option<String>,
    when: Option<String>,
}

fn manifest() -> String {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("plugin.toml");
    std::fs::read_to_string(&path).unwrap_or_else(|err| panic!("{}: {err}", path.display()))
}

/// The value of `key = "value"` on one manifest line, unquoted.
fn value_of(line: &str) -> Option<(&str, String)> {
    let (key, value) = line.split_once('=')?;
    let key = key.trim();
    let value = value.trim();
    if !value.starts_with('"') {
        return None;
    }
    let value = value.trim_start_matches('"');
    let end = value.find('"')?;
    Some((key, value[..end].to_string()))
}

/// Every `[[contributes.menus]]` block, in file order.
///
/// A line scan rather than a TOML parser: the manifest is hand-written, one key
/// per line, and pulling a TOML dependency into the test build for four keys is
/// not worth the compile time.
fn menu_entries() -> Vec<MenuEntry> {
    let mut out: Vec<MenuEntry> = Vec::new();
    let mut current: Option<MenuEntry> = None;
    for raw in manifest().lines() {
        let line = raw.trim();
        if line.starts_with('[') {
            if let Some(entry) = current.take() {
                out.push(entry);
            }
            if line == "[[contributes.menus]]" {
                current = Some(MenuEntry::default());
            }
            continue;
        }
        let Some(entry) = current.as_mut() else {
            continue;
        };
        let Some((key, value)) = value_of(line) else {
            continue;
        };
        match key {
            "menu" => entry.menu = value,
            "command" => entry.command = value,
            "submenu" => entry.submenu = Some(value),
            "when" => entry.when = Some(value),
            _ => {}
        }
    }
    if let Some(entry) = current.take() {
        out.push(entry);
    }
    out
}

fn project_view_entries() -> Vec<MenuEntry> {
    menu_entries()
        .into_iter()
        .filter(|entry| entry.menu == "projectView.context")
        .collect()
}

fn when_of(command: &str) -> Option<String> {
    project_view_entries()
        .into_iter()
        .find(|entry| entry.command == command)
        .unwrap_or_else(|| panic!("`{command}` is not registered in projectView.context"))
        .when
}

// ---------------------------------------------------------------------------
// The host's `when` grammar (transcribed)
// ---------------------------------------------------------------------------

#[derive(Debug, PartialEq, Clone)]
enum Tok {
    Id(String),
    Str(String),
    Op(String),
}

fn tokenize(src: &str) -> Vec<Tok> {
    let chars: Vec<char> = src.chars().collect();
    let mut out = Vec::new();
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        if c.is_whitespace() {
            i += 1;
        } else if let Some(op) = ["&&", "||", "==", "!="].iter().find(|op| {
            let mut k = i;
            op.chars().all(|expected| {
                let hit = chars.get(k) == Some(&expected);
                k += 1;
                hit
            })
        }) {
            out.push(Tok::Op((*op).to_string()));
            i += 2;
        } else if matches!(c, '!' | '(' | ')') {
            out.push(Tok::Op(c.to_string()));
            i += 1;
        } else if c == '\'' || c == '"' {
            let quote = c;
            let mut j = i + 1;
            while j < chars.len() && chars[j] != quote {
                j += 1;
            }
            assert!(j < chars.len(), "unterminated string in when clause: {src}");
            out.push(Tok::Str(chars[i + 1..j].iter().collect()));
            i = j + 1;
        } else {
            let mut j = i;
            while j < chars.len()
                && (chars[j].is_alphanumeric() || matches!(chars[j], '_' | '.' | '-' | ':' | '/'))
            {
                j += 1;
            }
            assert!(j > i, "unexpected '{c}' in when clause: {src}");
            out.push(Tok::Id(chars[i..j].iter().collect()));
            i = j;
        }
    }
    out
}

/// A context value: the file-level keys the host injects are strings, booleans
/// and numbers (`uiPoints.tsx:188-198`).
#[derive(Debug, PartialEq, Clone)]
enum Value {
    Str(String),
    Bool(bool),
    Num(f64),
}

impl Value {
    /// The host's coercion of an unquoted literal (`context.ts:121-122`).
    fn literal(tok: &Tok) -> Value {
        match tok {
            Tok::Str(text) => Value::Str(text.clone()),
            Tok::Id(raw) => {
                if raw == "true" {
                    Value::Bool(true)
                } else if raw == "false" {
                    Value::Bool(false)
                } else if let Ok(number) = raw.parse::<f64>() {
                    Value::Num(number)
                } else {
                    Value::Str(raw.clone())
                }
            }
            Tok::Op(op) => panic!("operator `{op}` where a value was expected"),
        }
    }
}

struct Parser<'a> {
    toks: Vec<Tok>,
    pos: usize,
    src: &'a str,
}

impl<'a> Parser<'a> {
    fn new(src: &'a str) -> Self {
        Self {
            toks: tokenize(src),
            pos: 0,
            src,
        }
    }

    fn peek(&self) -> Option<&Tok> {
        self.toks.get(self.pos)
    }

    fn eat(&mut self, op: &str) -> bool {
        if matches!(self.peek(), Some(Tok::Op(found)) if found == op) {
            self.pos += 1;
            true
        } else {
            false
        }
    }

    fn parse_or(&mut self) -> Node {
        let mut left = self.parse_and();
        while self.eat("||") {
            let right = self.parse_and();
            let previous = left;
            left = Box::new(move |ctx| previous(ctx) || right(ctx));
        }
        left
    }

    fn parse_and(&mut self) -> Node {
        let mut left = self.parse_unary();
        while self.eat("&&") {
            let right = self.parse_unary();
            let previous = left;
            left = Box::new(move |ctx| previous(ctx) && right(ctx));
        }
        left
    }

    fn parse_unary(&mut self) -> Node {
        if self.eat("!") {
            let inner = self.parse_unary();
            return Box::new(move |ctx| !inner(ctx));
        }
        if self.eat("(") {
            let inner = self.parse_or();
            assert!(self.eat(")"), "missing ')' in when clause: {}", self.src);
            return inner;
        }
        let tok = self
            .toks
            .get(self.pos)
            .cloned()
            .unwrap_or_else(|| panic!("expected key in when clause: {}", self.src));
        self.pos += 1;
        let Tok::Id(key) = tok else {
            panic!("expected key in when clause: {}", self.src);
        };
        let comparison = match self.peek() {
            Some(Tok::Op(op)) if op == "==" || op == "!=" => op.clone(),
            _ => {
                // A bare key is truthy when set and non-false.
                return Box::new(move |ctx: &BTreeMap<String, Value>| match ctx.get(&key) {
                    None => false,
                    Some(Value::Bool(flag)) => *flag,
                    Some(Value::Str(text)) => !text.is_empty(),
                    Some(Value::Num(number)) => *number != 0.0,
                });
            }
        };
        self.pos += 1;
        let negate = comparison == "!=";
        let value_tok = self
            .toks
            .get(self.pos)
            .cloned()
            .unwrap_or_else(|| panic!("expected value in when clause: {}", self.src));
        self.pos += 1;
        let literal = Value::literal(&value_tok);
        Box::new(move |ctx: &BTreeMap<String, Value>| {
            let hit = ctx.get(&key) == Some(&literal);
            hit != negate
        })
    }
}

type Node = Box<dyn Fn(&BTreeMap<String, Value>) -> bool>;

/// Evaluate `expr` against `ctx`; an empty clause is "always".
fn evaluate(expr: &str, ctx: &BTreeMap<String, Value>) -> bool {
    if expr.trim().is_empty() {
        return true;
    }
    let mut parser = Parser::new(expr);
    let node = parser.parse_or();
    assert_eq!(
        parser.pos,
        parser.toks.len(),
        "unexpected trailing tokens in when clause: {expr}"
    );
    node(ctx)
}

/// The context the host builds for one project-tree file.
///
/// `resourceExtname` carries its **leading dot** (`uiPoints.tsx:188-189`) and is
/// empty for a directory (`dot = -1`), which is why a directory shows none of
/// the gated entries.
fn context_for(extname: &str) -> BTreeMap<String, Value> {
    let mut ctx = BTreeMap::new();
    ctx.insert(
        "resourceExtname".to_string(),
        Value::Str(extname.to_string()),
    );
    ctx.insert(
        "resourceFilename".to_string(),
        Value::Str(if extname.is_empty() {
            "src".to_string()
        } else {
            format!("File{extname}")
        }),
    );
    ctx.insert("resourceIsDir".to_string(), Value::Bool(extname.is_empty()));
    ctx.insert("resourceSelectionCount".to_string(), Value::Num(1.0));
    ctx
}

// ---------------------------------------------------------------------------
// The matrix
// ---------------------------------------------------------------------------

/// File extensions as the host spells them: with the dot, plus `""` for a
/// directory.
const EXTENSIONS: &[&str] = &[
    ".java", ".json", ".xml", ".sql", ".log", ".txt", ".out", "", ".yml",
];

/// `(command, visible on which extensions)`.
///
/// The expectations are the *intent* of the收口, written out independently of
/// the manifest so a wrong clause shows up as a mismatch rather than as an
/// agreed-upon typo.
const EXPECTED: &[(&str, &[&str])] = &[
    ("generate-crud", &[".java", ".json"]),
    ("render-xml", &[".xml"]),
    // `.xml` is gone from both on purpose: the commands refuse text that starts
    // with `<` (`cmd.mapper_xml.not_sql`), which is every mapper XML, so the menu
    // entry could only ever land on an error (2026-12-07 acceptance）。
    ("check-sql", &[".sql"]),
    ("perf-advice", &[".sql"]),
    ("render-log", &[".log", ".txt", ".out"]),
    ("capture-open-log", &[".log", ".txt", ".out"]),
    (
        "open-workbench",
        &[
            ".java", ".json", ".xml", ".sql", ".log", ".txt", ".out", "", ".yml",
        ],
    ),
];

#[test]
fn every_gated_entry_is_visible_on_exactly_the_files_it_is_for() {
    for (command, visible_on) in EXPECTED {
        let when = when_of(command);
        let clause = when.clone().unwrap_or_default();
        for extension in EXTENSIONS {
            let expected = visible_on.contains(extension);
            let actual = evaluate(&clause, &context_for(extension));
            assert_eq!(
                actual,
                expected,
                "`{command}` (when = {clause:?}) should {} on {extension:?}",
                if expected { "show" } else { "hide" }
            );
        }
    }
}

/// `open-workbench` is the one entry with no `when`: the workbench should open
/// from anywhere. Its content problem is fixed inside the command instead.
#[test]
fn open_workbench_has_no_when_clause() {
    assert_eq!(
        when_of("open-workbench"),
        None,
        "the workbench entry must stay unconditional"
    );
}

/// `rollback-plan` takes a JSON description, which no project-tree file
/// naturally is. It is out of the context menu — and the **command** survives,
/// because the palette and `sqlv_rollback_plan` still use it.
#[test]
fn rollback_plan_is_out_of_the_project_tree_but_still_a_command() {
    let commands: Vec<String> = project_view_entries()
        .into_iter()
        .map(|entry| entry.command)
        .collect();
    assert!(
        !commands.iter().any(|command| command == "rollback-plan"),
        "rollback-plan must not be in projectView.context: {commands:?}"
    );
    let manifest = manifest();
    assert!(
        manifest.contains("id = \"rollback-plan\""),
        "the command declaration must stay (palette + MCP)"
    );
}

/// Exactly the seven gated entries, each once: a duplicated block would show the
/// entry twice, and a missing one would silently remove a feature.
#[test]
fn the_project_tree_registers_each_entry_once() {
    let commands: Vec<String> = project_view_entries()
        .into_iter()
        .map(|entry| entry.command)
        .collect();
    let mut sorted = commands.clone();
    sorted.sort();
    let mut expected: Vec<String> = EXPECTED.iter().map(|(c, _)| (*c).to_string()).collect();
    expected.sort();
    assert_eq!(sorted, expected, "registered entries: {commands:?}");
    // All of them sit in the one submenu, so the收口 did not scatter them.
    for entry in project_view_entries() {
        assert_eq!(
            entry.submenu.as_deref(),
            Some("SQL Visualizer"),
            "{} left the submenu",
            entry.command
        );
    }
}

/// Every clause names the key the host actually injects, spelled the way the
/// host spells it. A typo here is the silent-hide failure mode again: an unknown
/// key is simply absent from the context, so the clause is always false.
#[test]
fn every_clause_reads_the_key_the_host_injects() {
    for (command, _) in EXPECTED {
        let Some(clause) = when_of(command) else {
            continue;
        };
        assert!(
            clause.contains("resourceExtname"),
            "`{command}` must gate on resourceExtname, not another key: {clause:?}"
        );
        // The keys the host injects for a project-tree file (uiPoints.tsx:188-198).
        let known = [
            "resourceExtname",
            "resourcePath",
            "resourceFilename",
            "resourceDir",
            "resourceIsDir",
            "resourceSelectionCount",
        ];
        for key in clause.split(|c: char| !(c.is_alphanumeric() || c == '_' || c == '.')) {
            if key.is_empty() || key.starts_with('.') {
                continue;
            }
            assert!(
                known.contains(&key) || matches!(key, "true" | "false"),
                "`{command}` reads `{key}`, which the host does not inject for projectView"
            );
        }
    }
}

/// The leading dot is the whole difference between "works" and "hidden".
///
/// This pins the pitfall the manifest must avoid, and pins the evaluator's
/// strict string comparison at the same time: if `resourceExtname == java`
/// (no dot) ever started matching, the test above would stop being able to
/// catch the typo.
#[test]
fn the_extension_literal_needs_its_leading_dot() {
    let ctx = context_for(".java");
    assert!(evaluate("resourceExtname == .java", &ctx));
    assert!(
        !evaluate("resourceExtname == java", &ctx),
        "a dot-less literal must not match — otherwise the matrix proves nothing"
    );
    // Quoted form is equivalent (the host accepts both); this is the reason the
    // manifest can use the bare token.
    assert!(evaluate("resourceExtname == '.java'", &ctx));
    // And a directory has no extension at all.
    assert!(!evaluate("resourceExtname == .java", &context_for("")));
}

/// A directory shows none of the gated entries. That is the documented
/// consequence of `resourceExtname` being `""` there, and it is what stops the
/// submenu from appearing on every folder in the tree.
#[test]
fn a_directory_shows_no_gated_entry() {
    for (command, visible_on) in EXPECTED {
        if command == &"open-workbench" {
            continue;
        }
        let clause = when_of(command).unwrap_or_default();
        assert!(
            !evaluate(&clause, &context_for("")),
            "`{command}` must not appear on a directory"
        );
        assert!(!visible_on.contains(&""));
    }
}
