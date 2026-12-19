//! 对账：本车道的注册片段 ↔ 实现代码（计划 W3-1 的 A-34 / A-35 / A-36 / D-24）。
//!
//! 车道不许改 `plugin.toml`，所以 `editor.context` 的三条菜单与 `Alt+Shift+P`
//! 键位都写在 `docs/registration/L-G-trigger-nav-docs.md` 里，由主控粘贴。片段
//! 与代码分家最怕的是**拼错一个 id**：宿主对不上的 `command` 是静默的 —— 菜单
//! 项照样画出来，点下去什么也不发生。这个测试就是拿注册文件当清单，反过来对
//! `src/commands/` 里的实现。
//!
//! 两个方向都查：
//!
//! * 片段里点名的命令（不在 [`PENDING`] 里的）必须有实现：`src/commands/*.rs`
//!   里有一个值为该 id 的 `pub const`，且它所在的模块在 `src/commands/mod.rs`
//!   里 `pub mod` 过（`lib.rs` 的 dispatch 只认这条路径）；
//! * [`PENDING`] 里的命令是**别的车道**的（L-D 的 D-24 两条），必须**还没**实现
//!   —— 一旦实现，这个测试变红，提醒合并的人把它从 `PENDING` 挪走、并核对片段里
//!   的 id 拼写是否与 L-D 的 registration 一致。
//!
//! 片段本身的形状也顺手查：每条 `[[contributes.menus]]` 要有 `menu` 与 `command`，
//! 每条 `[[contributes.keymaps]]` 要有 `command` 与 `key`。

use std::collections::BTreeSet;
use std::path::Path;

/// 注册文件里点名、但归别的车道实现（L-D 的 D-24）的命令。
///
/// 它们是「L-D 的 registration 为准」的两条：车道按「表名三连」的语义先占了这两个
/// id，合并时以 L-D 的 registration 为准改名。写在这里是为了让测试**双向**对账。
const PENDING: &[&str] = &["console-count", "console-sample"];

/// 本车道依赖的、已经存在的命令：右键菜单里的三条（含 `explain`）与 `sql-to-java`、
/// `open-workbench`。这个清单只用于报告，断言靠的是从注册文件里读出来的实际清单。
const EXPECTED_IN_SNIPPET: &[&str] = &["explain", "open-workbench", "sql-to-java"];

fn repo() -> &'static Path {
    Path::new(env!("CARGO_MANIFEST_DIR"))
}

fn read(path: &Path) -> String {
    std::fs::read_to_string(path).unwrap_or_else(|err| panic!("{}: {err}", path.display()))
}

/// Every fenced ```toml block of the registration file, in file order.
fn toml_blocks() -> Vec<String> {
    let text = read(&repo().join("docs/registration/L-G-trigger-nav-docs.md"));
    let mut out = Vec::new();
    let mut current: Option<String> = None;
    for line in text.lines() {
        let trimmed = line.trim_start();
        match &mut current {
            Some(block) => {
                if trimmed.starts_with("```") {
                    out.push(std::mem::take(block));
                    current = None;
                } else {
                    block.push_str(line);
                    block.push('\n');
                }
            }
            None => {
                if trimmed == "```toml" {
                    current = Some(String::new());
                }
            }
        }
    }
    assert!(
        current.is_none(),
        "a ```toml block in the registration file is never closed"
    );
    out
}

/// One `[[contributes.<kind>]]` table of a TOML block.
#[derive(Debug, Default)]
struct Entry {
    kind: String,
    /// key → value, unquoted.
    fields: Vec<(String, String)>,
}

impl Entry {
    fn get(&self, key: &str) -> Option<&str> {
        self.fields
            .iter()
            .find(|(name, _)| name == key)
            .map(|(_, value)| value.as_str())
    }
}

/// Every `[[contributes.*]]` table across every block.
///
/// A line scan, like `tests/api124_hidden_commands.rs`: the snippets are written
/// one key per line and pulling a TOML dependency in for four keys is not worth
/// the compile time.
fn entries() -> Vec<Entry> {
    let mut out: Vec<Entry> = Vec::new();
    let mut current: Option<Entry> = None;
    for block in toml_blocks() {
        for raw in block.lines() {
            let line = raw.trim();
            if line.starts_with("[[") {
                if let Some(entry) = current.take() {
                    out.push(entry);
                }
                let kind = line
                    .trim_start_matches("[[")
                    .trim_end_matches("]]")
                    .trim()
                    .to_string();
                current = Some(Entry {
                    kind,
                    fields: Vec::new(),
                });
                continue;
            }
            let Some(entry) = current.as_mut() else {
                continue;
            };
            let Some((name, value)) = line.split_once('=') else {
                continue;
            };
            let value = value.trim().trim_matches('"').to_string();
            entry.fields.push((name.trim().to_string(), value));
        }
    }
    if let Some(entry) = current {
        out.push(entry);
    }
    out
}

/// `command = "…"` of every menu and keymap entry in the registration file.
fn snippet_commands() -> BTreeSet<String> {
    let mut out = BTreeSet::new();
    for entry in entries() {
        let wanted = match entry.kind.as_str() {
            "contributes.menus" => {
                assert!(
                    entry.get("menu").is_some(),
                    "a [[contributes.menus]] entry has no `menu`: {:?}",
                    entry.fields
                );
                true
            }
            "contributes.keymaps" => {
                assert!(
                    entry.get("key").is_some(),
                    "a [[contributes.keymaps]] entry has no `key`: {:?}",
                    entry.fields
                );
                true
            }
            _ => false,
        };
        if !wanted {
            continue;
        }
        let command = entry
            .get("command")
            .unwrap_or_else(|| panic!("a [[{}]] entry has no `command`", entry.kind));
        assert!(
            !command.trim().is_empty(),
            "a [[{}]] entry has a blank `command`",
            entry.kind
        );
        out.insert(command.to_string());
    }
    out
}

/// `(command id, module name)` for every command module that names its id as a
/// string literal.
///
/// `open-permissions` keeps its id in `common::OPEN_PERMISSIONS_COMMAND`, so the
/// scan reads every `pub const … : &str = "…"` of `src/commands/` and not just
/// `pub const ID` — both spellings are how a command names itself here.
fn implemented_commands() -> Vec<(String, String)> {
    let dir = repo().join("src/commands");
    let mut out = Vec::new();
    let mut paths: Vec<_> = std::fs::read_dir(&dir)
        .unwrap_or_else(|err| panic!("{}: {err}", dir.display()))
        .filter_map(Result::ok)
        .map(|entry| entry.path())
        .filter(|path| path.extension().is_some_and(|ext| ext == "rs"))
        .collect();
    paths.sort();
    for path in paths {
        let module = path
            .file_stem()
            .and_then(|stem| stem.to_str())
            .unwrap_or_default()
            .to_string();
        let text = read(&path);
        for line in text.lines() {
            let line = line.trim();
            if !line.starts_with("pub const ") || !line.contains(": &str = ") {
                continue;
            }
            let Some((_, value)) = line.split_once(": &str = ") else {
                continue;
            };
            let Some(literal) = value.trim().trim_end_matches(';').strip_prefix('"') else {
                continue;
            };
            let Some(literal) = literal.strip_suffix('"') else {
                continue;
            };
            out.push((literal.to_string(), module.clone()));
        }
    }
    out
}

/// The modules `src/commands/mod.rs` declares.
fn declared_modules() -> BTreeSet<String> {
    let text = read(&repo().join("src/commands/mod.rs"));
    text.lines()
        .filter_map(|line| line.trim().strip_prefix("pub mod "))
        .map(|rest| rest.trim_end_matches(';').trim().to_string())
        .collect()
}

#[test]
fn every_command_the_registration_names_is_implemented() {
    let snippet = snippet_commands();
    for expected in EXPECTED_IN_SNIPPET {
        assert!(
            snippet.contains(*expected),
            "the registration no longer names `{expected}`; the editor context menu lost an \
             entry: {snippet:?}"
        );
    }

    let implemented = implemented_commands();
    let modules = declared_modules();
    let mut missing: Vec<String> = Vec::new();
    let mut undeclared: Vec<String> = Vec::new();
    for id in &snippet {
        if PENDING.contains(&id.as_str()) {
            continue;
        }
        match implemented.iter().find(|(known, _)| known == id) {
            None => missing.push(id.clone()),
            Some((_, module)) if !modules.contains(module) => {
                undeclared.push(format!("{id} → src/commands/{module}.rs"));
            }
            Some(_) => {}
        }
    }
    assert!(
        missing.is_empty(),
        "the registration names commands no `src/commands/*.rs` implements: {missing:?}"
    );
    assert!(
        undeclared.is_empty(),
        "these command modules are not `pub mod`-declared in src/commands/mod.rs: {undeclared:?}"
    );
}

/// The other direction: an id parked in [`PENDING`] that now has an
/// implementation means L-D landed its D-24 commands — the merger has to move
/// the id out of `PENDING` and check it against L-D's own registration.
#[test]
fn pending_commands_from_another_lane_are_still_unimplemented() {
    let implemented = implemented_commands();
    let landed: Vec<String> = PENDING
        .iter()
        .filter(|id| implemented.iter().any(|(known, _)| known == *id))
        .map(|id| (*id).to_string())
        .collect();
    assert!(
        landed.is_empty(),
        "these `PENDING` ids now have an implementation — drop them from `PENDING` in \
         tests/lg_editor_entries.rs and check the spelling against the owning lane's \
         registration: {landed:?}"
    );
}
