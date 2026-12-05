//! `sql-to-java`: hand a statement to the log panel's "SQL → Java" tab.
//!
//! The IntelliJ edition binds `Alt+Shift+J` to `SendToSqlToJavaAction`: the
//! statement the user is on lands in the SQL→Java tool window's input box and
//! that window comes forward. This build has the same tab inside the SQL log
//! panel (`web/log-panel.html`), so the command does what the panel's own row
//! action does and reuses the very protocol that action uses: reveal the panel,
//! then push one `state` whose `sendToTab` carries `{tab, text, selectTab}`. The
//! page fills `#s2jInput` with `text` and switches to `tab` (lane L32). No new
//! message shape, no page change.
//!
//! The argument is optional:
//!
//! | argument | the text handed over |
//! | --- | --- |
//! | SQL text | that text, verbatim |
//! | none | the focused editor's first non-empty selection, else the whole document |
//!
//! `editor.read` is optional. When it is refused — or when there is no editor,
//! or it is empty — the command still brings the tab forward and pre-fills
//! nothing, and writes the reason to the Output tab: an empty input pane with no
//! explanation reads as a command that did nothing. The notification carries the
//! button that opens the permissions page, because a refusal is fixed in
//! Settings, not by retyping the command.
//!
//! The reason keys are the preview command's ([`KEY_EDITOR_UNREADABLE`],
//! [`KEY_NO_INPUT`]): they already say "this could not be read from the editor,
//! pass the text as the argument", which is precisely this degradation, and the
//! message table is not this lane's file to extend.

use std::fmt::Write as _;

use openidea_plugin::{Error, Invocation, host};

use crate::capture::bridge;
use crate::commands::common::{self, CliError};
use crate::i18n::t;
use crate::views::log_panel;

/// Matches `[[contributes.commands]] id` in `plugin.toml`.
pub const ID: &str = "sql-to-java";

/// The tab the hand-off names: the page's `sendToTab.tab` for the "SQL → Java"
/// pane (the other value the protocol knows is `logToSql`).
pub const TAB: &str = "sqlToJava";

/// What the command accepts as `arg`; also the usage line the empty-input
/// reasons quote.
pub const USAGE: &str =
    "<SQL text> | (no argument: the current editor's selection, else the whole document)";

/// The focused editor exists but its text cannot be read (`editor.read` missing,
/// or the document changed between the two host calls).
pub const KEY_EDITOR_UNREADABLE: &str = "preview.error.editor_unreadable";

/// There is nothing to hand over: no editor is focused, or it is empty.
pub const KEY_NO_INPUT: &str = "preview.error.no_input";

/// Dispatch entry.
pub fn run(ctx: &Invocation, arg: Option<&str>) -> Result<Option<String>, Error> {
    match hand_off(ctx, arg) {
        // The panel is the surface: a hand-off that carried text must not also
        // pop the Output tab open on every `Alt+Shift+J`. A degraded run has one
        // line to leave there, and `emit` writes it without bringing the tab
        // forward — the focus belongs to the tab that was just opened.
        Ok(note) => {
            if let Some(note) = note {
                common::emit(&note)?;
            }
            Ok(None)
        }
        Err(err) => common::fail(err),
    }
}

/// Reveal the panel and push the hand-off; returns the Output note of a
/// degraded run (nothing was pre-filled).
fn hand_off(ctx: &Invocation, arg: Option<&str>) -> Result<Option<String>, CliError> {
    let (text, note) = match input(ctx, arg) {
        Input::Text(text) => (text, None),
        Input::Empty(reason) => {
            if reason.refused.is_some() {
                // A refusal is fixed in Settings, not by retyping the command:
                // the box carries the button that opens the permissions page
                // (API 1.19). The Output line below is what someone reads later.
                common::notify_denied(&t(reason.key));
            }
            (String::new(), Some(reason.note()))
        }
    };

    host::reveal_view(log_panel::VIEW_ID)
        .map_err(|error| CliError::new(bridge::KEY_VIEW_UNAVAILABLE, error.to_string()))?;
    // No `refresh_view` after the push, unlike `open-logs`: a refresh makes the
    // IDE render the view again, which reloads the packaged page. The page would
    // then ask for the state afresh *after* reporting the tab it shows, and the
    // hand-off would already be consumed — the textarea would come up empty.
    // The hand-off lives in the store until that report, so one push is enough
    // even for a panel that was hidden a moment ago.
    log_panel::set_send_to_tab(TAB, &text, true);
    // Best-effort (P22): the hand-off lives in the store until the page reports
    // the tab it shows, so a refused push is taken on the next `ready` — the
    // textarea comes up filled either way.
    common::push_view_best_effort(log_panel::VIEW_ID, log_panel::push_state());
    Ok(note)
}

/// What goes into the tab's input pane — or, when nothing does, why.
enum Input {
    /// The text to pre-fill.
    Text(String),
    /// Nothing to pre-fill: the panel still opens on the tab.
    Empty(EmptyInput),
}

/// Why the input pane keeps whatever it had, and what Output says about it.
struct EmptyInput {
    /// The message key naming the failure.
    key: &'static str,
    /// The machine-readable context: the path, or what was missing.
    detail: String,
    /// The capability the host refused, when the refusal is the reason.
    refused: Option<String>,
}

impl EmptyInput {
    fn new(key: &'static str, detail: impl Into<String>) -> Self {
        Self {
            key,
            detail: detail.into(),
            refused: None,
        }
    }

    /// `path` exists but its text could not be read (or the document moved).
    fn unreadable(path: &str, error: &Error) -> Self {
        let mut empty = Self::new(KEY_EDITOR_UNREADABLE, format!("{path}: {error}"));
        if let Error::Denied(capability) = error {
            empty.refused = Some(capability.clone());
        }
        empty
    }

    /// The Output block, in the shape the capture lane's `-- capture-start: …`
    /// lines use: the translated reason, its stable key, then the context.
    fn note(&self) -> String {
        let mut note = String::new();
        let _ = writeln!(
            note,
            "-- sql-to-java: {} [{}] ({})",
            t(self.key),
            self.key,
            self.detail
        );
        // The panel really did come forward; say so, because "no error and no
        // text" would otherwise look like the command was never wired.
        let _ = writeln!(
            note,
            "-- sql-to-java: the SQL → Java tab is open; nothing was pre-filled"
        );
        note
    }
}

/// The statement to hand over: the argument, else the editor's selection, else
/// its whole document.
fn input(ctx: &Invocation, arg: Option<&str>) -> Input {
    if let Some(text) = arg.map(str::trim).filter(|text| !text.is_empty()) {
        return Input::Text(text.to_string());
    }
    let Some(editor) = ctx.editor() else {
        return Input::Empty(EmptyInput::new(
            KEY_NO_INPUT,
            format!("no editor is focused; usage: {USAGE}"),
        ));
    };
    let path = editor.path();
    let document = match editor.document() {
        Ok(document) => document,
        Err(error) => return Input::Empty(EmptyInput::unreadable(&path, &error)),
    };
    let selections = match editor.selections() {
        Ok(selections) => selections,
        Err(error) => return Input::Empty(EmptyInput::unreadable(&path, &error)),
    };
    // The selection wins: a fragment the user marked is what they mean, even
    // when the document around it holds more statements.
    let selected = selections
        .iter()
        .filter_map(|range| document.text_in(*range))
        .find(|text| !text.trim().is_empty());
    if let Some(text) = selected {
        return Input::Text(text.trim().to_string());
    }
    if document.text.trim().is_empty() {
        return Input::Empty(EmptyInput::new(
            KEY_NO_INPUT,
            format!("{path}: the editor is empty; usage: {USAGE}"),
        ));
    }
    // No selection: the whole document, trimmed of the trailing newline the
    // textarea would otherwise show as a blank last line.
    Input::Text(document.text.trim().to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use openidea_plugin::mock::MockHost;
    use openidea_plugin::views::ViewEvent;
    use serde_json::{Value, json};

    /// The states the command pushed to the panel, in order.
    fn pushed_states(host: &MockHost) -> Vec<Value> {
        host.view_messages()
            .iter()
            .map(|(view, text)| {
                assert_eq!(view, log_panel::VIEW_ID);
                serde_json::from_str(text).expect("valid JSON")
            })
            .collect()
    }

    /// The single state a successful hand-off produced.
    fn pushed_state(host: &MockHost) -> Value {
        let states = pushed_states(host);
        assert_eq!(states.len(), 1, "{states:?}");
        states.into_iter().next().expect("one state")
    }

    /// Consumes the hand-off the way the page does — `{op:"tab"}` is the report
    /// that closes it (`log_panel`'s `tab` arm).
    ///
    /// Every test here ends with this: the hand-off is a process-wide one-shot,
    /// so leaving it pending would pre-fill the next test's state push.
    fn consume(host: &MockHost) {
        let message = json!({ "op": "tab", "tab": TAB }).to_string();
        log_panel::handle_panel_event(ViewEvent::Message(message), &host.invocation())
            .expect("the tab report is accepted");
    }

    #[test]
    fn commands_sql_to_java_hands_the_editor_selection_to_the_tab() {
        let _guard = crate::views::test_state_lock();
        let host = MockHost::install();
        host.open_editor(
            "/project/notes.txt",
            "text",
            "hello\nSELECT id FROM user\nworld",
            &[(1, 0, 1, 19)],
        );

        run(&host.invocation(), None).unwrap();

        assert_eq!(host.revealed_views(), [log_panel::VIEW_ID.to_string()]);
        let state = pushed_state(&host);
        assert_eq!(state["sendToTab"]["tab"], TAB);
        assert_eq!(
            state["sendToTab"]["text"], "SELECT id FROM user",
            "the selection, not the whole document"
        );
        assert_eq!(
            state["sendToTab"]["selectTab"], true,
            "the page has to bring the tab forward: {state}"
        );
        assert!(
            !host.output().contains_key(common::CHANNEL),
            "a hand-off with text has nothing to explain"
        );
        consume(&host);
    }

    #[test]
    fn commands_sql_to_java_without_a_selection_takes_the_whole_document() {
        let _guard = crate::views::test_state_lock();
        let host = MockHost::install();
        host.open_editor(
            "/project/notes.sql",
            "sql",
            "SELECT * FROM users\n",
            &[(0, 0, 0, 0)],
        );

        run(&host.invocation(), None).unwrap();

        let state = pushed_state(&host);
        assert_eq!(state["sendToTab"]["tab"], TAB);
        assert_eq!(state["sendToTab"]["text"], "SELECT * FROM users");
        assert_eq!(state["sendToTab"]["selectTab"], true);
        assert!(!host.output().contains_key(common::CHANNEL));
        consume(&host);
    }

    #[test]
    fn commands_sql_to_java_switches_the_tab_even_with_nothing_to_pre_fill() {
        let _guard = crate::views::test_state_lock();
        let host = MockHost::install();
        host.open_editor("/project/empty.sql", "sql", "   \n", &[(0, 0, 0, 0)]);

        run(&host.invocation(), None).unwrap();

        assert_eq!(host.revealed_views(), [log_panel::VIEW_ID.to_string()]);
        let state = pushed_state(&host);
        assert_eq!(state["sendToTab"]["tab"], TAB);
        assert_eq!(state["sendToTab"]["text"], "", "nothing to hand over");
        assert_eq!(
            state["sendToTab"]["selectTab"], true,
            "an empty hand-off still brings the tab forward: {state}"
        );
        // Not silent: the reason names the empty editor and the usage.
        let output = host.output()[common::CHANNEL].clone();
        assert!(output.contains(KEY_NO_INPUT), "{output}");
        assert!(output.contains("/project/empty.sql"), "{output}");
        assert!(output.contains("usage:"), "{output}");
        consume(&host);
    }

    #[test]
    fn commands_sql_to_java_without_editor_read_degrades_and_says_why() {
        let _guard = crate::views::test_state_lock();
        let host = MockHost::install().with_capabilities(&["project.read"]);
        host.open_editor("/project/notes.sql", "sql", "SELECT 1", &[]);
        common::reset_notices();

        run(&host.invocation(), None).unwrap();

        // The tab still comes forward: the panel is the one surface that works
        // without the capability, so the user can paste the statement there.
        assert_eq!(host.revealed_views(), [log_panel::VIEW_ID.to_string()]);
        let state = pushed_state(&host);
        assert_eq!(state["sendToTab"]["tab"], TAB);
        assert_eq!(state["sendToTab"]["text"], "");
        assert_eq!(state["sendToTab"]["selectTab"], true);

        // The degradation is written down, with the stable key and the reason.
        let output = host.output()[common::CHANNEL].clone();
        assert!(output.contains(KEY_EDITOR_UNREADABLE), "{output}");
        assert!(output.contains("/project/notes.sql"), "{output}");
        assert!(
            output.contains("editor.read"),
            "the refusal names the capability: {output}"
        );
        // A refusal is fixed in Settings, so the box carries the button for it.
        let boxes = host.notifications_with_actions();
        assert_eq!(boxes.len(), 1, "{boxes:?}");
        assert_eq!(
            boxes[0].actions[0].command,
            common::OPEN_PERMISSIONS_COMMAND
        );
        consume(&host);
    }

    #[test]
    fn commands_sql_to_java_without_an_editor_degrades_and_says_why() {
        let _guard = crate::views::test_state_lock();
        let host = MockHost::install();

        run(&host.invocation(), None).unwrap();

        let state = pushed_state(&host);
        assert_eq!(state["sendToTab"]["text"], "");
        assert_eq!(state["sendToTab"]["selectTab"], true);
        let output = host.output()[common::CHANNEL].clone();
        assert!(output.contains(KEY_NO_INPUT), "{output}");
        assert!(output.contains("no editor is focused"), "{output}");
        consume(&host);
    }

    #[test]
    fn commands_sql_to_java_uses_the_argument_verbatim() {
        let _guard = crate::views::test_state_lock();
        let host = MockHost::install();

        run(&host.invocation(), Some("  select * from user  ")).unwrap();

        let state = pushed_state(&host);
        assert_eq!(state["sendToTab"]["tab"], TAB);
        assert_eq!(state["sendToTab"]["text"], "select * from user");
        assert_eq!(state["sendToTab"]["selectTab"], true);
        // The argument form needs no editor, so it never touches Output.
        assert!(!host.output().contains_key(common::CHANNEL));
        consume(&host);
    }

    #[test]
    fn commands_sql_to_java_hands_over_once_per_report() {
        // The protocol's own rule (lane L32): the hand-off stays pending until
        // the page reports the tab it shows, and is gone on the next push. This
        // is what lets one push reach a page that was still loading.
        let _guard = crate::views::test_state_lock();
        let host = MockHost::install();

        run(&host.invocation(), Some("SELECT 1")).unwrap();
        assert_eq!(pushed_state(&host)["sendToTab"]["tab"], TAB);

        consume(&host);
        log_panel::push_state().unwrap();
        let states = pushed_states(&host);
        let last = states.last().expect("a state after the report");
        assert!(
            last["sendToTab"].is_null(),
            "the report consumes the hand-off: {last}"
        );
    }
}
