//! API 1.22 `contributes.commands.hidden` — the guard for lane L1 of
//! `docs/开发计划/20261218-1125-T-接入API122-124新能力-开发计划.md`.
//!
//! # What `hidden` costs
//!
//! `hidden = true` keeps a command out of Search Everywhere, the Keymap, the
//! Keymap Reference and the toolbar picker, but leaves it runnable from
//! everything that names it: gutter, hover and code-lens actions, console
//! links, notification actions, status bar items, `[[contributes.menus]]`,
//! `[[contributes.keymaps]]`, `prepareCommand` and `host::execute_command`
//! (SDK tag `v0.1.61`, `plugins/README.md` § API 1.22; the host reads the flag
//! at `crates/ide-host/src/plugins/points.rs:45`, where it also requires
//! `engines.openidea >= ^1.22`).
//!
//! So hiding is only safe for a command that some other entry still names. A
//! hidden command with no such entry is not "tidier" — it is a command the user
//! can no longer reach at all. This file therefore asserts both directions: the
//! hidden set is exactly the pipeline commands, and every one of them has an
//! entry that is not Find Action.
//!
//! # Why a source scan and not just the manifest
//!
//! Three of the seven (`mapper-goto`, `mapper-preview`, `console-sql`) are in no
//! menu and no keymap: they are named by gutter / code-lens actions and by the
//! console-link rules the plugin installs at runtime, which only exist in the
//! Rust sources. A manifest-only test would call them unreachable and be wrong.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

// ---------------------------------------------------------------------------
// The decision under guard
// ---------------------------------------------------------------------------

/// The pipeline commands L1 hides. Each takes an argument the user cannot type
/// (`<xml>#<namespace>.<id>`, `<Mapper.java>@<byteOffset>`, the host's
/// `{"tables":[…]}` JSON, the console-link payload), so the palette entry could
/// only ever produce `cmd.arg.missing`.
const HIDDEN: &[&str] = &[
    "console-sql",
    "describe-table",
    "generate-crud-files",
    "mapper-goto",
    "mapper-preview",
    "open-query-console",
    "view-table-data",
];

/// Commands a person runs by hand from Find Action or the palette. None may be
/// hidden: for these the palette is the entry.
///
/// `open-permissions` is here for a reason the plan wrote down (§二 L1): the
/// notification button is one way in, but a user looking for the permission page
/// types its name into Find Action.
const USER_COMMANDS: &[&str] = &[
    "build-info",
    "cache-clear",
    "capture-open-log",
    "capture-pause",
    "capture-resume",
    "capture-start",
    "capture-status",
    "capture-stop",
    "check-sql",
    "console-count-table",
    "console-explain-table",
    "engine-approve-program",
    "explain",
    "feedback",
    "generate-crud",
    "index-stats",
    "mcp-audit",
    "memory-stats",
    "open-logs",
    "open-permissions",
    "open-settings",
    "open-preview-in-console",
    "open-workbench",
    "perf-advice",
    "preview-sql",
    "preview-sql-diff",
    "render-log",
    "render-xml",
    "rollback-plan",
    "settings-export",
    "settings-import",
    "sql-to-java",
];

/// The one command that is neither hidden nor hand-run — see
/// [`capture_poll_is_not_hidden_because_only_find_action_names_it`].
const CAPTURE_POLL: &str = "capture-poll";

// ---------------------------------------------------------------------------
// Manifest reading
// ---------------------------------------------------------------------------

/// One `[[contributes.commands]]` block, as far as this guard cares.
#[derive(Debug, Default, Clone)]
struct CommandDecl {
    id: String,
    hidden: bool,
}

fn manifest() -> String {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("plugin.toml");
    std::fs::read_to_string(&path).unwrap_or_else(|err| panic!("{}: {err}", path.display()))
}

/// Every `[[contributes.commands]]` block, in file order.
///
/// A line scan rather than a TOML parser, like `tests/ctx_menu_when.rs`: the
/// manifest is hand-written, one key per line, and pulling a TOML dependency
/// into the test build for two keys is not worth the compile time.
fn command_decls() -> Vec<CommandDecl> {
    let mut out: Vec<CommandDecl> = Vec::new();
    let mut current: Option<CommandDecl> = None;
    for raw in manifest().lines() {
        let line = raw.trim();
        if line.starts_with('[') {
            if let Some(entry) = current.take() {
                out.push(entry);
            }
            if line == "[[contributes.commands]]" {
                current = Some(CommandDecl::default());
            }
            continue;
        }
        let Some(entry) = current.as_mut() else {
            continue;
        };
        if line.starts_with('#') {
            continue;
        }
        let Some((key, value)) = line.split_once('=') else {
            continue;
        };
        let value = value.trim();
        match key.trim() {
            "id" => entry.id = value.trim_matches('"').to_string(),
            "hidden" => entry.hidden = value == "true",
            _ => {}
        }
    }
    if let Some(entry) = current.take() {
        out.push(entry);
    }
    out
}

fn hidden_set() -> BTreeSet<String> {
    command_decls()
        .into_iter()
        .filter(|decl| decl.hidden)
        .map(|decl| decl.id)
        .collect()
}

/// The `command = "…"` values of every block of one contribution point
/// (`[[contributes.menus]]`, `[[contributes.keymaps]]`).
fn block_commands(header: &str) -> BTreeSet<String> {
    let mut out = BTreeSet::new();
    let mut inside = false;
    for raw in manifest().lines() {
        let line = raw.trim();
        if line.starts_with('[') {
            inside = line == header;
            continue;
        }
        if !inside || line.starts_with('#') {
            continue;
        }
        let Some((key, value)) = line.split_once('=') else {
            continue;
        };
        if key.trim() == "command" {
            out.insert(value.trim().trim_matches('"').to_string());
        }
    }
    out
}

// ---------------------------------------------------------------------------
// Source scanning
// ---------------------------------------------------------------------------

fn rust_sources(dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            rust_sources(&path, out);
        } else if path.extension().and_then(|ext| ext.to_str()) == Some("rs") {
            out.push(path);
        }
    }
}

/// The non-Find-Action entries that name `id`, as readable labels.
///
/// A command is reachable without the palette when
///
/// * `[[contributes.menus]]` or `[[contributes.keymaps]]` names it, or
/// * some plugin source names it outside the two places every command appears
///   in anyway: its own `ID` declaration (`src/commands/<mod>.rs`) and the
///   dispatch table (`src/lib.rs`) — the dispatch table *is* the palette path,
///   so counting it would make the guard vacuous.
///
/// The scan looks for the `<mod>::ID` constant, not the bare string. A bare
/// `"capture-poll"` is not a command reference: the log panel posts it as a
/// *view message* op (`src/views/log_panel/mod.rs`), which goes straight to
/// `logs::capture_poll()` and never through the command dispatcher. Counting
/// literals would have read that as an entry and hidden a command that nothing
/// else can run. The plugin also never calls `host::execute_command`, so that
/// escape hatch does not exist here.
fn entry_points(id: &str) -> Vec<String> {
    let mut out = Vec::new();
    if block_commands("[[contributes.menus]]").contains(id) {
        out.push("[[contributes.menus]]".to_string());
    }
    if block_commands("[[contributes.keymaps]]").contains(id) {
        out.push("[[contributes.keymaps]]".to_string());
    }
    let module = id.replace('-', "_");
    let needle = format!("{module}::ID");
    let own = format!("src/commands/{module}.rs");
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let mut files = Vec::new();
    rust_sources(&root.join("src"), &mut files);
    for path in files {
        let rel = path
            .strip_prefix(root)
            .unwrap_or(&path)
            .to_string_lossy()
            .replace('\\', "/");
        if rel == "src/lib.rs" || rel == own {
            continue;
        }
        let Ok(text) = std::fs::read_to_string(&path) else {
            continue;
        };
        if text.contains(&needle) {
            out.push(rel);
        }
    }
    out
}

// ---------------------------------------------------------------------------
// The guards
// ---------------------------------------------------------------------------

/// The hidden set is exactly the seven pipeline commands — no more (a command a
/// person runs got hidden by accident) and no fewer (a pipeline command is
/// still cluttering Search Everywhere).
#[test]
fn the_hidden_commands_are_exactly_the_pipeline_commands() {
    let expected: BTreeSet<String> = HIDDEN.iter().map(|id| id.to_string()).collect();
    let actual = hidden_set();
    assert_eq!(
        actual, expected,
        "the `hidden = true` set drifted from the L1 decision"
    );
    assert_eq!(actual.len(), 7, "expected seven hidden commands");
}

/// Hiding a command is only safe while something else still names it.
#[test]
fn every_hidden_command_still_has_a_non_palette_entry() {
    for id in HIDDEN {
        let entries = entry_points(id);
        assert!(
            !entries.is_empty(),
            "`{id}` is hidden but only the palette names it: hiding it makes it \
             unreachable. Either un-hide it or record the entry that reaches it."
        );
    }
}

/// The commands a person runs from Find Action stay visible.
#[test]
fn the_commands_a_person_runs_are_not_hidden() {
    let hidden = hidden_set();
    for id in USER_COMMANDS {
        assert!(
            !hidden.contains(*id),
            "`{id}` is run by hand from Find Action / the palette; hiding it takes \
             away the way in"
        );
    }
}

/// `capture-poll` is the one candidate from the plan that was **not** hidden,
/// and this pins the reason: the command itself has no entry but the palette.
///
/// The log panel's 500 ms tick is not an entry. The page posts the *view
/// message* `{ "op": "capture-poll" }`, which `handle_panel_message` routes
/// straight to `logs::capture_poll()` — the same drain, a different mechanism
/// that never touches the command. Nothing in the plugin calls
/// `host::execute_command`, no menu or keymap lists it, and no source names
/// `capture_poll::ID` outside the dispatch table.
///
/// If this test starts failing on the `entry_points` assertion, the command has
/// gained a real entry (a menu, a gutter action, an `execute_command` call) and
/// can be hidden — move it to [`HIDDEN`] and update the comment in
/// `plugin.toml`.
#[test]
fn capture_poll_is_not_hidden_because_only_find_action_names_it() {
    let decl = command_decls()
        .into_iter()
        .find(|decl| decl.id == CAPTURE_POLL)
        .unwrap_or_else(|| panic!("`{CAPTURE_POLL}` is not declared in plugin.toml"));
    assert!(
        !decl.hidden,
        "`{CAPTURE_POLL}` has no entry but the palette — hiding it would remove \
         the only way to run it"
    );
    assert!(
        entry_points(CAPTURE_POLL).is_empty(),
        "`{CAPTURE_POLL}` gained a non-palette entry {:?}: it can be hidden now — \
         move it to HIDDEN and say so in plugin.toml",
        entry_points(CAPTURE_POLL)
    );
}

/// Every declared command is accounted for: hidden, hand-run, or the one
/// documented exception. A new command that is in none of the three fails here
/// until someone decides whether it is plumbing.
#[test]
fn every_command_is_accounted_for() {
    let all: BTreeSet<String> = command_decls().into_iter().map(|decl| decl.id).collect();
    let mut known: BTreeSet<String> = HIDDEN.iter().map(|id| id.to_string()).collect();
    known.extend(USER_COMMANDS.iter().map(|id| id.to_string()));
    known.insert(CAPTURE_POLL.to_string());
    assert_eq!(
        all, known,
        "a command is in none of HIDDEN / USER_COMMANDS / CAPTURE_POLL — decide \
         whether it is plumbing before it ships"
    );
}
