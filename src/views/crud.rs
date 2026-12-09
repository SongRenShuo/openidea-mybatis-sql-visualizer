//! The CRUD candidate dialog (`[[contributes.dialogs]] id = "sqlv-crud"`).
//!
//! The IntelliJ edition's CRUD flow has two surfaces: a `JBPopup` chooser that
//! lists every generated statement (filterable by typing), and a non-modal
//! `SqlPreviewDialog` that shows the chosen statement. This port has no Java
//! `DialogWrapper`; the platform's declared dialog is the shell, and the page
//! (`web/crud.html` + `web/crud.js`) draws both stages in that one shell. There
//! is no second modal for picking a statement.
//!
//! The model here is a *copy* of what `commands::generate_crud` produced. The
//! command still writes the byte-identical Output text (the degraded surface),
//! posts the same statements to this view and reveals it. Closing the dialog
//! forgets only the transient selection; the artifact stays so the page's
//! `crud-ready` handshake can paint it again on reopen.

use std::sync::{Mutex, MutexGuard, OnceLock};

use openidea_plugin::views::ViewEvent;
use openidea_plugin::{Error, Invocation, host};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::i18n::t;

/// The id declared in `[[contributes.dialogs]]`.
pub const VIEW_ID: &str = "sqlv-crud";

/// One candidate statement, in the generator's own order.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CrudCandidate {
    /// The generator's `CrudKind` label, e.g. `select_by_id`.
    pub id: String,
    /// Human-facing statement kind, e.g. `SELECT by id`.
    pub label: String,
    /// The exact SQL the Output text also carries.
    pub sql: String,
    /// Placeholder sources, in placeholder order.
    pub params: Vec<String>,
}

/// The generated statements and the Output text, byte for byte.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct CrudArtifact {
    pub table: String,
    pub dialect: String,
    /// The legacy Output text, including its `-- generate-crud:` header.
    pub text: String,
    pub candidates: Vec<CrudCandidate>,
}

#[derive(Debug, Default)]
struct State {
    artifact: Option<CrudArtifact>,
    /// Which candidate the page last selected; transient, dropped on `closed`.
    selected: Option<String>,
}

fn store() -> MutexGuard<'static, State> {
    static STORE: OnceLock<Mutex<State>> = OnceLock::new();
    STORE
        .get_or_init(|| Mutex::new(State::default()))
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// The current artifact, if a command has generated one.
pub fn artifact() -> Option<CrudArtifact> {
    store().artifact.clone()
}

/// Stores a fresh result and posts it to the dialog. A second generation
/// replaces the old list wholesale — there is no notion of appending to a
/// previous CRUD preview.
pub fn push(next: &CrudArtifact) -> Result<(), Error> {
    {
        let mut guard = store();
        guard.artifact = Some(next.clone());
        guard.selected = None;
    }
    post_state()
}

/// The SQL of the selected candidate, or `None` when nothing is selected.
pub fn selected_sql() -> Option<String> {
    let guard = store();
    let id = guard.selected.as_deref()?;
    guard
        .artifact
        .as_ref()?
        .candidates
        .iter()
        .find(|candidate| candidate.id == id)
        .map(|candidate| candidate.sql.clone())
}

fn post_state() -> Result<(), Error> {
    let guard = store();
    let message = json!({
        "op": "crud-state",
        "artifact": guard.artifact,
        "selected": guard.selected,
        "labels": {
            "filter": t("view.crud.filter"),
            "note": t("view.crud.note"),
            "empty": t("view.crud.empty"),
            "params": t("view.crud.params"),
            "copy": t("view.crud.copy"),
            "close": t("view.crud.close"),
        },
    });
    drop(guard);
    host::post_view_message(VIEW_ID, &message.to_string())
}

/// Handles the dialog page's messages and its `closed` event.
///
/// `closed` clears the selection only. The statements stay in the store: the
/// page asks for them again with `crud-ready` when it mounts, so closing and
/// reopening the dialog shows the same list as the reference does.
pub fn handle_event(event: ViewEvent, _ctx: &Invocation) -> Result<(), Error> {
    if event.closed() {
        store().selected = None;
        return Ok(());
    }
    let ViewEvent::Message(text) = event else {
        return Ok(());
    };
    let message: Value =
        serde_json::from_str(&text).map_err(|error| Error::Invalid(error.to_string()))?;
    let op = message
        .get("op")
        .and_then(Value::as_str)
        .unwrap_or_default();
    // The page prefixes every op (`crud-ready`, `crud-select`) so it shares one
    // channel with the other views; this handler owns the CRUD dialog, so the
    // prefix is stripped exactly as `views::workbench` strips `preview-` before
    // matching `preview-ready`. The first state push happens before the dialog
    // frame exists (the host only delivers to a mounted frame), so answering
    // the page's `crud-ready` is what actually paints the dialog — compare
    // `workbench::handle_dialog_event`, which re-pushes on every message.
    let op = op.strip_prefix("crud").unwrap_or(op);
    let op = op.strip_prefix('-').unwrap_or(op);
    match op {
        "ready" => post_state(),
        "select" => {
            let id = message
                .get("id")
                .and_then(Value::as_str)
                .ok_or_else(|| Error::Invalid("crud-select needs an id".to_string()))?;
            store().selected = Some(id.to_string());
            post_state()
        }
        "copy" => {
            let sql = selected_sql().unwrap_or_default();
            if sql.is_empty() {
                return Ok(());
            }
            host::copy_to_clipboard(&sql)
        }
        _ => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use openidea_plugin::mock::MockHost;

    // This source is also compiled into `tests/l11_commands.rs`, which has no
    // `views::test_state_lock`; the lock only has to serialise this module's
    // tests, so it lives here instead of reaching outside the file.
    fn test_lock() -> MutexGuard<'static, ()> {
        static LOCK: OnceLock<Mutex<()>> = OnceLock::new();
        LOCK.get_or_init(|| Mutex::new(()))
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    fn sample() -> CrudArtifact {
        CrudArtifact {
            table: "sys_user".to_string(),
            dialect: "MySQL".to_string(),
            text: "-- generate-crud: SysUser -> sys_user (MySQL)\n".to_string(),
            candidates: vec![
                CrudCandidate {
                    id: "select_all".to_string(),
                    label: "SELECT all".to_string(),
                    sql: "SELECT `id` FROM `sys_user`".to_string(),
                    params: vec![],
                },
                CrudCandidate {
                    id: "select_by_id".to_string(),
                    label: "SELECT by id".to_string(),
                    sql: "SELECT `id` FROM `sys_user` WHERE `id` = ?".to_string(),
                    params: vec!["id".to_string()],
                },
            ],
        }
    }

    fn closed_event() -> ViewEvent {
        ViewEvent::Other {
            kind: "closed".to_string(),
            data: "{}".to_string(),
        }
    }

    fn last_message(host: &MockHost) -> Value {
        let messages = host.view_messages();
        let (view, raw) = messages.last().expect("a posted message");
        assert_eq!(view, VIEW_ID);
        serde_json::from_str(raw).expect("JSON")
    }

    #[test]
    fn a_fresh_result_is_addressed_to_the_declared_dialog() {
        let _guard = test_lock();
        let host = MockHost::install();
        push(&sample()).unwrap();
        let message = last_message(&host);
        assert_eq!(message["op"], "crud-state");
        assert_eq!(message["artifact"]["table"], "sys_user");
        assert_eq!(
            message["artifact"]["candidates"].as_array().unwrap().len(),
            2
        );
        assert!(message["selected"].is_null());
    }

    #[test]
    fn crud_ready_handshake_repushes_state_after_the_dialog_mounts() {
        let _guard = test_lock();
        let host = MockHost::install();
        push(&sample()).unwrap();
        let before = host.view_messages();
        assert_eq!(before.len(), 1, "{before:?}");
        assert_eq!(before[0].0, VIEW_ID);

        // The real host drops that first push: `post_view_message` only reaches
        // listeners of a mounted frame, and the command pushes before `reveal`.
        // What the page actually posts once its script runs is this exact op.
        let page = include_str!("../../web/crud.js");
        assert!(
            page.contains("post({ op: 'crud-ready' });"),
            "the handshake must stay in the shipped page"
        );

        // Feed the exact page op to this view's handler. The companion
        // integration test drives it through `Views::handle` as the host does.
        handle_event(
            ViewEvent::Message(r#"{"op":"crud-ready"}"#.into()),
            &host.invocation(),
        )
        .expect("the page's handshake is answered");

        let after = host.view_messages();
        assert_eq!(
            after.len(),
            before.len() + 1,
            "the dropped pre-reveal push must be repaired by the handshake: {after:?}"
        );
        let (view, raw) = after.last().expect("a fresh state push");
        assert_eq!(view, VIEW_ID);
        let state: Value = serde_json::from_str(raw).expect("valid JSON");
        assert_eq!(state["op"], "crud-state");
        assert_eq!(state["artifact"]["table"], "sys_user");
        assert_eq!(state["artifact"]["candidates"].as_array().unwrap().len(), 2);
    }

    #[test]
    fn a_closed_dialog_forgets_the_selection_but_keeps_the_statements() {
        let _guard = test_lock();
        let host = MockHost::install();
        push(&sample()).unwrap();
        let ctx = host.invocation();
        handle_event(
            ViewEvent::Message(r#"{"op":"select","id":"select_by_id"}"#.into()),
            &ctx,
        )
        .unwrap();
        assert_eq!(artifact().unwrap(), sample());
        assert_eq!(
            selected_sql().as_deref(),
            Some("SELECT `id` FROM `sys_user` WHERE `id` = ?")
        );

        handle_event(closed_event(), &ctx).unwrap();
        assert_eq!(selected_sql(), None, "the selection is transient");
        assert_eq!(artifact().unwrap(), sample(), "the statements survive");

        // The page's reopen handshake gets the retained artifact back.
        handle_event(ViewEvent::Message(r#"{"op":"ready"}"#.into()), &ctx).unwrap();
        let message = last_message(&host);
        assert_eq!(message["artifact"]["table"], "sys_user");
        assert!(message["selected"].is_null());
    }

    #[test]
    fn copy_posts_the_selected_candidate_not_the_whole_output() {
        let _guard = test_lock();
        let host = MockHost::install();
        push(&sample()).unwrap();
        let ctx = host.invocation();
        handle_event(ViewEvent::Message(r#"{"op":"copy"}"#.into()), &ctx).unwrap();
        assert_eq!(host.clipboard(), None, "nothing selected: copy is a no-op");
        handle_event(
            ViewEvent::Message(r#"{"op":"select","id":"select_all"}"#.into()),
            &ctx,
        )
        .unwrap();
        handle_event(ViewEvent::Message(r#"{"op":"copy"}"#.into()), &ctx).unwrap();
        assert_eq!(
            host.clipboard().as_deref(),
            Some("SELECT `id` FROM `sys_user`")
        );
    }
}
