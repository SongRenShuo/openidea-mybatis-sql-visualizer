//! Static guards for the two declarative pieces of the CRUD interaction:
//! the `editor.context` entry and the `sqlv-crud` dialog declaration.
//!
//! Both failures are silent at runtime: a menu entry declared on the wrong
//! `menu` never shows up in the editor, and a dialog whose `web` page is
//! missing opens blank. Neither is caught by `cargo test` on the command shell,
//! so this test reads the manifest the same way the host does.

use std::collections::BTreeMap;
use std::path::Path;

use openidea_plugin::Plugin as _;
use openidea_plugin::mock::MockHost;
use openidea_plugin::views::{ViewEvent, Views};
use openidea_plugin_mybatis_plus_sql_visualizer::{Main, views::crud};

fn manifest() -> String {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("plugin.toml");
    std::fs::read_to_string(&path).unwrap_or_else(|err| panic!("{}: {err}", path.display()))
}

/// One `[[…]]` block's `key = "value"` pairs, in file order.
fn blocks(section: &str) -> Vec<BTreeMap<String, String>> {
    let mut out = Vec::new();
    let mut current: Option<BTreeMap<String, String>> = None;
    for raw in manifest().lines() {
        let line = raw.trim();
        if line.starts_with('#') || line.is_empty() {
            continue;
        }
        if line.starts_with('[') {
            if let Some(block) = current.take() {
                out.push(block);
            }
            current = (line == section).then(BTreeMap::new);
            continue;
        }
        let Some(block) = current.as_mut() else {
            continue;
        };
        let Some((key, value)) = line.split_once('=') else {
            continue;
        };
        let value = value.trim();
        let inner = value
            .strip_prefix('"')
            .and_then(|v| v.strip_suffix('"'))
            .unwrap_or(value);
        if !inner.is_empty() {
            block.insert(key.trim().to_string(), inner.to_string());
        }
    }
    if let Some(block) = current.take() {
        out.push(block);
    }
    out
}

/// A1 + R1: the editor entry must be declared on `editor.context` itself, not
/// duplicated from the project-tree entry. Its `when` is `.java` only: until
/// OpenIDEA 0.1.62 the editor menu was evaluated with no resource context, so
/// any clause hid the item everywhere; plugin API 1.25 (upstream `#11689`)
/// evaluates `resourceExtname` there, and the command accepts the focused
/// editor's file only when it ends in `.java` (the editor menu passes no
/// argument, so the `.json` form stays a project-tree input).
#[test]
fn generate_crud_is_declared_in_both_context_menus() {
    let menus = blocks("[[contributes.menus]]");
    let editor = menus
        .iter()
        .filter(|m| m.get("menu").map(String::as_str) == Some("editor.context"))
        .filter(|m| m.get("command").map(String::as_str) == Some("generate-crud"))
        .collect::<Vec<_>>();
    assert_eq!(
        editor.len(),
        1,
        "exactly one editor.context entry for generate-crud: {menus:?}"
    );
    assert_eq!(
        editor[0].get("submenu").map(String::as_str),
        Some("SQL Visualizer")
    );
    assert_eq!(
        editor[0].get("when").map(String::as_str),
        Some("resourceExtname == .java")
    );

    let tree = menus
        .iter()
        .filter(|m| m.get("menu").map(String::as_str) == Some("projectView.context"))
        .filter(|m| m.get("command").map(String::as_str) == Some("generate-crud"))
        .collect::<Vec<_>>();
    assert_eq!(tree.len(), 1, "the project-tree entry must stay: {menus:?}");
    assert_eq!(
        tree[0].get("when").map(String::as_str),
        Some("resourceExtname == .java || resourceExtname == .json")
    );
}

/// R3: the dialog id must be unique, its page must ship in the package, and
/// its size must satisfy `DialogDecl` (320–1600 × 200–1200).
#[test]
fn the_crud_dialog_is_declared_with_a_real_page_and_a_unique_id() {
    let dialogs = blocks("[[contributes.dialogs]]");
    let crud = dialogs
        .iter()
        .filter(|d| d.get("id").map(String::as_str) == Some("sqlv-crud"))
        .collect::<Vec<_>>();
    assert_eq!(crud.len(), 1, "one sqlv-crud dialog: {dialogs:?}");
    let crud = crud[0];
    assert_eq!(
        crud.get("title").map(String::as_str),
        Some("Generate CRUD SQL")
    );
    let web = crud.get("web").expect("web page");
    let page = Path::new(env!("CARGO_MANIFEST_DIR")).join(web);
    assert!(
        page.is_file(),
        "the dialog page must ship: {}",
        page.display()
    );

    let ids = dialogs
        .iter()
        .filter_map(|d| d.get("id").cloned())
        .chain(
            blocks("[[contributes.views]]")
                .into_iter()
                .filter_map(|v| v.get("id").cloned()),
        )
        .collect::<Vec<_>>();
    assert_eq!(
        ids.iter().filter(|id| id.as_str() == "sqlv-crud").count(),
        1,
        "a dialog must not collide with a view or another dialog: {ids:?}"
    );
    let width: u32 = crud["width"].parse().expect("numeric width");
    let height: u32 = crud["height"].parse().expect("numeric height");
    assert!((320..=1600).contains(&width), "width {width}");
    assert!((200..=1200).contains(&height), "height {height}");
}

/// API 1.24 `dialogs.modeless`: the preview and the CRUD chooser keep the
/// workbench interactive and may be revealed from a background event, while the
/// suppression manager stays modal. Two ways this goes wrong silently: the flag
/// spelled on the wrong entry (the host reads `decl["modeless"]` off the one
/// dialog being revealed, so a typo simply leaves that dialog modal), and
/// `modeless` combined with `popup`, which the host rejects outright —
/// `needs_api(…, 24)` is not the only check (`ui_points.rs`), so a manifest that
/// looks valid to this file still fails to load.
#[test]
fn the_preview_and_crud_dialogs_are_modeless_and_the_suppress_one_is_not() {
    let dialogs = blocks("[[contributes.dialogs]]");
    let by_id = |id: &str| -> &BTreeMap<String, String> {
        dialogs
            .iter()
            .find(|d| d.get("id").map(String::as_str) == Some(id))
            .unwrap_or_else(|| panic!("no [[contributes.dialogs]] id = {id:?}: {dialogs:?}"))
    };
    for id in ["sqlv-preview", "sqlv-crud"] {
        assert_eq!(
            by_id(id).get("modeless").map(String::as_str),
            Some("true"),
            "{id} must stay modeless (API 1.24): the workbench behind it stays interactive"
        );
    }
    assert!(
        !by_id("sqlv-suppress").contains_key("modeless"),
        "the suppression manager is the reference's modal DialogWrapper and stays modal"
    );
    for dialog in &dialogs {
        let id = dialog.get("id").map(String::as_str).unwrap_or("<no id>");
        assert!(
            !(dialog.contains_key("modeless") && dialog.contains_key("popup")),
            "{id} declares both `modeless` and `popup`, which the host rejects"
        );
    }
}

/// The command id stays single: both menus and Find Action run the same shell.
#[test]
fn the_generate_crud_command_is_still_declared_once() {
    let commands = blocks("[[contributes.commands]]")
        .into_iter()
        .filter(|c| c.get("id").map(String::as_str) == Some("generate-crud"))
        .count();
    assert_eq!(
        commands, 1,
        "do not fork the generation logic into a second command"
    );
}

/// The real seam: the command pushes before the dialog frame exists, so the
/// host has no listener to deliver to yet. The page asks again with
/// `crud-ready`; the plugin must answer on the `sqlv-crud` view after the shell
/// is revealed, through the same `Views::handle` entry the host calls.
#[test]
fn crud_ready_handshake_is_answered_on_the_revealed_dialog() {
    let host = MockHost::install();
    let ctx = host.invocation();
    let mut plugin = Main;
    plugin
        .run_command(
            "generate-crud",
            &ctx,
            Some(r#"{"table":"user","columns":["id","name"],"pk":["id"],"dialect":"mysql"}"#),
        )
        .expect("the command succeeds");
    assert_eq!(host.revealed_views(), [crud::VIEW_ID.to_string()]);

    let before = host.view_messages();
    assert_eq!(before.len(), 1, "one pre-reveal push: {before:?}");
    assert_eq!(before[0].0, crud::VIEW_ID);

    plugin
        .handle(
            crud::VIEW_ID,
            ViewEvent::Message(r#"{"op":"crud-ready"}"#.into()),
            &ctx,
        )
        .expect("the page's handshake is routed to the CRUD view");

    let after = host.view_messages();
    assert_eq!(
        after.len(),
        before.len() + 1,
        "the dropped pre-reveal push must be repaired after the dialog mounts: {after:?}"
    );
    let (view, raw) = after.last().expect("a fresh state push");
    assert_eq!(view, crud::VIEW_ID);
    let state: serde_json::Value = serde_json::from_str(raw).expect("valid JSON");
    assert_eq!(state["op"], "crud-state");
    assert_eq!(state["artifact"]["table"], "user");
}
