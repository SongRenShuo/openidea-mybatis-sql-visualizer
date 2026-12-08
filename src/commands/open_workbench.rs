//! `open-workbench`: send a statement to the preview and bring it to the front.
//!
//! Since lane L23 the preview workbench also lives as the fifth tab of the SQL
//! log panel (`sqlv-logs`), exactly as the IntelliJ edition's "SQL 预览" tab
//! lives inside the SQL Log tool window. Lane L48 added the modal dialog
//! (`sqlv-preview`, API 1.18), so this command sets the workbench model and
//! then opens whichever shell `preview.presentation` names: the dialog by
//! default, the fifth tab (`selectTab: "preview"` + reveal `sqlv-logs`) when
//! the user chose `tab`.
//!
//! The argument is optional SQL text, `@<path>`, or a bare project file path
//! (the form the project view context menu passes). The plugin-side model is
//! set too, because the page asks for the state again when it finishes loading
//! (`{op:"preview-ready"}` in the dialog, `{op:"ready"}` in the panel) — that
//! handshake would otherwise overwrite the load with an empty model.
//!
//! A file that is not SQL opens the workbench **empty** and says why in Output
//! ([`KEY_NOT_SQL`]). The alternative — filling the box and labelling the source
//! — was rejected: the box's header presents its content as the SQL preview with
//! `confidence: exact`, so a Java file in it reads as "this is the statement",
//! and pressing format/render on it produces nonsense. The empty box is a state
//! the page already has (the no-argument form), so nothing new had to be
//! rendered.

use std::fmt::Write as _;

use openidea_plugin::{Error, Invocation, host};

use crate::capture::bridge;
use crate::commands::common::{self, CliError};
use crate::core::log::source_file;
use crate::i18n::t;
use crate::views::{log_panel, workbench};

/// Matches `[[contributes.commands]] id` in `plugin.toml`.
pub const ID: &str = "open-workbench";

/// The note left in Output when the box was deliberately left empty because the
/// file is not SQL.
pub const KEY_NOT_SQL: &str = "open_workbench.not_sql";

/// Dispatch entry. The optional argument is SQL text or `@<path>`; without it
/// the workbench opens empty.
pub fn run(ctx: &Invocation, arg: Option<&str>) -> Result<Option<String>, Error> {
    match open(ctx, arg) {
        // The panel is the surface; a successful hand-off must not also pop the
        // Output tab open. The one thing that does reach Output is the note
        // explaining an empty box, because the box itself cannot say why.
        Ok(Some(note)) => {
            common::emit(&note)?;
            Ok(None)
        }
        Ok(None) => Ok(None),
        Err(err) => common::fail(err),
    }
}

fn open(ctx: &Invocation, arg: Option<&str>) -> Result<Option<String>, CliError> {
    let (sql, source) = match arg.map(str::trim).filter(|text| !text.is_empty()) {
        Some(_) => common::sql_arg(ctx, arg)?,
        None => (String::new(), None),
    };
    // The project-tree entry hands over whatever file was right-clicked, so a
    // Java source file used to land in the SQL input box marked `confidence:
    // exact` — the box then claims to show SQL that the tool understood. The
    // box has no visual state for "this is not SQL", so the honest move is to
    // open it empty (the state the no-argument form already uses) and say why in
    // Output. The workbench still opens: that is what this command is for.
    let refused = source
        .as_deref()
        .and_then(|path| source_file::source_tell(path, &sql));
    let (sql, source) = match refused {
        Some(_) => (String::new(), None),
        None => (sql, source),
    };
    let note = refused.map(|reason| {
        let mut text = String::new();
        let _ = writeln!(text, "-- {} [{KEY_NOT_SQL}]", t(KEY_NOT_SQL));
        let _ = writeln!(text, "-- {reason}");
        text
    });
    let configured = common::configured_dialect();
    let dialect = if configured.trim().is_empty() {
        "MySQL".to_string()
    } else {
        configured
    };

    let mut model = workbench::WorkbenchModel::new(&sql, Vec::new(), &dialect);
    model.confidence = if sql.trim().is_empty() {
        String::new()
    } else {
        "exact".to_string()
    };
    if let Some(source) = &source {
        model.source = source.clone();
    }
    workbench::set_model(model);

    // The page renders the `state` shape of the log panel and shows the
    // statement in the preview tab's input pane. The tab is requested only by
    // the tab shell: a dialog hand-off must not pull the tool window forward or
    // leave a `selectTab` behind for the next unrelated state push.
    workbench::request_input_replace();
    workbench::format_handoff_sql();
    // Lane L48: the shell comes from `preview.presentation`. The dialog is a
    // view of its own, so it is revealed instead of the tool window; the
    // payload follows from `push_dialog` / the page's `preview-ready`
    // handshake, never from the panel's `state` push.
    // Both pushes are best-effort (P22): the model is already in the store, so a
    // refused push only means the page will take it on its next handshake
    // (`preview-ready` / `ready`) — never that the hand-off failed. Revealing
    // the shell stays fatal: a view that cannot open is a real failure.
    match workbench::preview_target() {
        workbench::PreviewTarget::Dialog => {
            workbench::note_page_tab();
            common::push_view_best_effort(workbench::DIALOG_VIEW_ID, workbench::push_dialog());
            host::reveal_view(workbench::DIALOG_VIEW_ID)
                .map_err(|error| CliError::new(bridge::KEY_VIEW_UNAVAILABLE, error.to_string()))?;
        }
        workbench::PreviewTarget::Tab => {
            workbench::request_tab();
            common::push_view_best_effort(log_panel::VIEW_ID, log_panel::push_state());
            host::reveal_view(log_panel::VIEW_ID)
                .map_err(|error| CliError::new(bridge::KEY_VIEW_UNAVAILABLE, error.to_string()))?;
        }
    }

    Ok(note)
}

/// Opens one log row in the preview dialog, with its parameters and raw form.
///
/// A double-click is the reference's `SqlPreviewDialog`: it always opens the
/// dialog, never the preview tab, and it carries the row's placeholder form
/// (`sql_base`) so the parameter boxes can rebind. Keeping this separate from
/// [`open`] is deliberate — the `preview.presentation` setting belongs to the
/// command, not to a double-click.
pub fn open_dialog_model(model: workbench::WorkbenchModel, base: &str) -> Result<(), Error> {
    // A dialog hand-off must not inherit a tab selection another hand-off left
    // pending; the tab stays exactly where the reader put it.
    workbench::note_page_tab();
    workbench::set_model_with_base(model, base);
    workbench::request_input_replace();
    workbench::format_handoff_sql();
    // Best-effort (P22), like the command's own hand-off: the model is in the
    // store, so the dialog's `preview-ready` handshake takes it even when this
    // push is refused. Revealing the dialog is what can still fail.
    common::push_view_best_effort(workbench::DIALOG_VIEW_ID, workbench::push_dialog());
    host::reveal_view(workbench::DIALOG_VIEW_ID)?;
    Ok(())
}

/// Opens a statement that has no structured parameters in the preview dialog.
///
/// The history tab keeps the full statement but not the log row's parameter
/// list, so it cannot use [`open_dialog_model`]'s row model; it still gets the
/// reference's dialog shell and the same on-open formatting.
pub fn open_dialog_sql(sql: &str) -> Result<(), Error> {
    let configured = common::configured_dialect();
    let dialect = if configured.trim().is_empty() {
        "MySQL".to_string()
    } else {
        configured
    };
    let mut model = workbench::WorkbenchModel::new(sql, Vec::new(), &dialect);
    model.confidence = if sql.trim().is_empty() {
        String::new()
    } else {
        "exact".to_string()
    };
    open_dialog_model(model, sql)
}

#[cfg(test)]
mod tests {
    use super::*;
    use openidea_plugin::mock::MockHost;
    use serde_json::{Value, json};

    /// Restores the process-wide workbench store, which the view tests share;
    /// the lock is the view tests' own, so the two modules never interleave.
    ///
    /// Every one-shot flag has to be restored, not just the model:
    /// `replace_input` is consumed by the next state push (`mem::take`), so a
    /// test that leaves it `false` makes the *next* test's assertion on
    /// `replaceInput` fail — which is exactly how this stayed green locally
    /// (fewer threads, friendlier order) and went red on CI.
    fn with_model_restore<T>(body: impl FnOnce() -> T) -> T {
        let _guard = workbench::test_store_lock();
        let previous = workbench::model();
        let flags = workbench::take_oneshot_flags();
        let out = body();
        workbench::set_model(previous);
        workbench::note_page_tab();
        workbench::restore_oneshot_flags(flags);
        out
    }

    /// The preview payload the command produced, whatever shell it went to.
    ///
    /// Lane L48: the dialog is the default and receives
    /// `{op:"preview-tab", tab}`; the tab shell receives the panel's whole
    /// `state`. Both carry the same `tabs.preview` object, so the tests read it
    /// through this one helper and stay shell-independent.
    fn preview_state(host: &MockHost) -> Value {
        let messages = host.view_messages();
        assert_eq!(messages.len(), 1, "{messages:?}");
        let value: Value = serde_json::from_str(&messages[0].1).expect("valid JSON");
        match workbench::preview_target() {
            workbench::PreviewTarget::Dialog => {
                assert_eq!(messages[0].0, workbench::DIALOG_VIEW_ID);
                assert_eq!(value["op"], "preview-tab");
                json!({
                    "selectTab": workbench::select_tab(),
                    "tabs": { "preview": value["tab"].clone() },
                })
            }
            workbench::PreviewTarget::Tab => {
                assert_eq!(messages[0].0, log_panel::VIEW_ID);
                value
            }
        }
    }

    #[test]
    fn commands_open_workbench_carries_the_statement_and_reveals_the_shell() {
        with_model_restore(|| {
            let host = MockHost::install();
            host.set_setting("render.formatOnPreview", "false");
            run(&host.invocation(), Some("select * from user")).unwrap();

            let value = preview_state(&host);
            assert!(
                value["selectTab"].is_null(),
                "a dialog hand-off does not select the tab"
            );
            let preview = &value["tabs"]["preview"];
            assert_eq!(preview["model"]["sql"], "select * from user");
            assert_eq!(preview["model"]["params"], json!([]));
            assert!(
                preview["model"]["dialect"]
                    .as_str()
                    .is_some_and(|d| !d.is_empty())
            );
            assert_eq!(
                preview["replaceInput"], true,
                "the statement has to show up in the input box"
            );
            assert!(preview["labels"].is_object());
            assert_eq!(
                host.revealed_views(),
                [workbench::preview_target().view_id().to_string()]
            );
            assert!(!host.output().contains_key(common::CHANNEL));
        });
    }

    #[test]
    fn commands_open_workbench_reads_an_at_path() {
        with_model_restore(|| {
            let host = MockHost::install();
            host.set_setting("render.formatOnPreview", "false");
            host.add_file("/project/pick.sql", "SELECT id FROM user WHERE id = 1\n");
            run(&host.invocation(), Some("@/project/pick.sql")).unwrap();
            let value = preview_state(&host);
            let preview = &value["tabs"]["preview"]["model"];
            assert!(
                preview["sql"]
                    .as_str()
                    .is_some_and(|sql| sql.contains("SELECT id FROM user"))
            );
            assert!(
                preview["source"]
                    .as_str()
                    .is_some_and(|source| source == "/project/pick.sql")
            );
        });
    }

    #[test]
    fn commands_open_workbench_accepts_an_empty_argument() {
        with_model_restore(|| {
            let host = MockHost::install();
            run(&host.invocation(), None).unwrap();
            let value = preview_state(&host);
            let preview = &value["tabs"]["preview"]["model"];
            assert_eq!(preview["sql"], "");
            assert_eq!(preview["confidence"], "");
            assert!(
                value["selectTab"].is_null(),
                "the dialog opens without selecting the tab"
            );
        });
    }

    /// The project-tree entry hands over the right-clicked file. A Java source
    /// file used to land in the SQL box marked `confidence: exact`, so the box
    /// presented the whole class as "the statement, understood exactly".
    ///
    /// The box is now left empty — the state the no-argument form already uses —
    /// and Output says why. Opening empty is the honest option: the page has no
    /// visual state for "this is not SQL", and a prefilled dump invites pressing
    /// format/render on Java.
    #[test]
    fn commands_open_workbench_leaves_the_box_empty_for_a_source_file() {
        with_model_restore(|| {
            let host = MockHost::install();
            host.set_locale("zh-CN");
            host.add_file(
                "/project/UserServiceImpl.java",
                crate::core::log::source_file::SERVICE_IMPL_FIXTURE,
            );
            run(&host.invocation(), Some("/project/UserServiceImpl.java")).unwrap();

            // The workbench still opens — that is this command's job.
            let value = preview_state(&host);
            let preview = &value["tabs"]["preview"]["model"];
            assert_eq!(preview["sql"], "", "no source text reaches the box");
            assert_eq!(preview["confidence"], "", "and nothing is claimed exact");
            assert_eq!(preview["source"], "", "the source path is not attributed");

            // Output carries the sentence and the tell.
            let out = &host.output()[common::CHANNEL];
            assert!(out.contains(KEY_NOT_SQL), "{out}");
            assert!(
                out.contains("UserServiceImpl.java: source file extension"),
                "Output names the file and the tell: {out}"
            );
            assert!(
                out.contains("这是一个源码文件") || out.contains("SQL 输入框留空"),
                "{out}"
            );
            // Opening empty is not a failure.
            assert!(
                host.notifications().is_empty(),
                "{:?}",
                host.notifications()
            );
        });
    }

    /// A `.sql` file is what this command is for: it still fills the box.
    #[test]
    fn commands_open_workbench_still_fills_the_box_from_a_sql_file() {
        with_model_restore(|| {
            let host = MockHost::install();
            host.set_setting("render.formatOnPreview", "false");
            host.add_file("/project/statement.sql", "select * from user");
            run(&host.invocation(), Some("/project/statement.sql")).unwrap();
            let value = preview_state(&host);
            assert_eq!(
                value["tabs"]["preview"]["model"]["sql"],
                "select * from user"
            );
            // A hand-off that needs no explanation writes nothing at all.
            assert!(
                host.output()
                    .get(common::CHANNEL)
                    .is_none_or(|out| !out.contains(KEY_NOT_SQL)),
                "no note when the file really is SQL"
            );
        });
    }

    #[test]
    fn commands_open_workbench_keeps_the_tab_shell_when_the_setting_says_so() {
        // Lane L48: `preview.presentation = tab` restores the shell this build
        // shipped before API 1.18 — the panel's own `state` push and the tool
        // window brought forward.
        with_model_restore(|| {
            let host = MockHost::install();
            host.set_setting("preview.presentation", "\"tab\"");
            host.set_setting("render.formatOnPreview", "false");
            run(&host.invocation(), Some("select 1")).unwrap();

            let value = preview_state(&host);
            assert_eq!(value["op"], "state");
            assert_eq!(value["selectTab"], "preview");
            assert_eq!(value["tabs"]["preview"]["model"]["sql"], "select 1");
            assert_eq!(host.revealed_views(), [log_panel::VIEW_ID.to_string()]);
        });
    }

    #[test]
    fn commands_open_workbench_opens_the_dialog_by_default() {
        // Lane L48: the default shell is the modal dialog, so the statement goes
        // to `sqlv-preview` and the tool window stays where it is.
        with_model_restore(|| {
            let host = MockHost::install();
            host.set_setting("render.formatOnPreview", "false");
            run(&host.invocation(), Some("select 2")).unwrap();

            let messages = host.view_messages();
            assert_eq!(messages.len(), 1, "{messages:?}");
            assert_eq!(messages[0].0, workbench::DIALOG_VIEW_ID);
            let value: Value = serde_json::from_str(&messages[0].1).expect("valid JSON");
            assert_eq!(value["op"], "preview-tab");
            assert_eq!(value["tab"]["model"]["sql"], "select 2");
            assert_eq!(
                host.revealed_views(),
                [workbench::DIALOG_VIEW_ID.to_string()]
            );
        });
    }
}
