//! `capture-stop`: ask the agent to stop, close the socket and print statistics.
//!
//! Stopping when nothing is open is a readable no-op, not an error: the command
//! is also used from a toolbar button.

use std::fmt::Write as _;

use openidea_plugin::{Error, Invocation, LogLevel, host};

use crate::capture::bridge::{self, BridgeError};
use crate::commands::common::{self, CliError};
use crate::views::log_panel;

/// Matches `[[contributes.commands]] id` in `plugin.toml`.
pub const ID: &str = "capture-stop";

pub const KEY_STOP_NOT_CONNECTED: &str = "capture.stop.not_connected";
pub const KEY_STOP_WAITING: &str = "capture.stop.waiting";

/// Dispatch entry.
pub fn run(ctx: &Invocation, _arg: Option<&str>) -> Result<Option<String>, Error> {
    let started = crate::views::log_panel::now_ms();
    // `disconnect` clears the waiting state itself, so ask before calling it:
    // "nothing was open" and "you cancelled a start that was waiting for the
    // application" are different outcomes and deserve different text.
    // A stop is final for the session: without this the bootstrap re-dialled on
    // the next `file-opened` — of the *other* open window too — so capture
    // appeared to keep running and the Stop button (and its shortcut) did
    // nothing.
    // This window's project's wait, and only that one (lane waiting-per-project):
    // with two projects open, stopping here must not forget the other window's
    // pending start — that is half of what the single slot got wrong. The stop
    // intent is keyed the same way (lane multiwindow-isolation): the click is
    // this project's decision, and it used to close the console gate for every
    // open window.
    let key = bridge::WaitKey::of_ctx(ctx);
    // W2-14: a followed log's host beat belongs to the capture session, so the
    // stop ends it too — otherwise the beat would keep re-reading the file after
    // the user stopped.
    crate::capture::follow::stop_in(&key);
    crate::commands::capture_start::note_user_stop_in(&key);
    let was_waiting = bridge::waiting_in(&key).is_some();
    let outcome = bridge::disconnect(&key);
    // The button's own frame, before anything else can spend a host round-trip
    // (lane capture-button): the page repaints only on a push, and the Output
    // write below is one more host call between the click and the label. A stop
    // that closed the socket is a stop even if the panel is gone by the time it
    // is told, so a failed push must not fail the command.
    common::push_view_best_effort(log_panel::VIEW_ID, log_panel::push_state());
    // One greppable line per click. `capture-start` has written its stage lines
    // since lane W17; the stop wrote none at all, so "the button did nothing"
    // left no trace in the host log (0 `capture.stop` lines in a whole day of
    // the 2026-12-05 log, while the panel was visibly stuck). `waiting` says
    // whether there was a pending start to cancel, `closed` whether a socket was
    // actually closed.
    host::log(
        LogLevel::Warn,
        &format!(
            "-- capture-stop: click waiting={was_waiting} closed={} took {} ms",
            outcome.is_ok(),
            crate::views::log_panel::now_ms().saturating_sub(started)
        ),
    );
    match outcome {
        Ok(stats) => {
            let mut out = String::new();
            let _ = writeln!(
                out,
                "-- capture-stop: closed; frames={} events={} bad={} dropped={}",
                stats.frames, stats.events, stats.bad_frames, stats.dropped
            );
            if let Some(error) = stats.last_error {
                let _ = writeln!(out, "-- last error: {error}");
            }
            common::emit(&out)?;
            Ok(None)
        }
        Err(BridgeError::NotConnected) if was_waiting => {
            common::emit(&format!(
                "-- capture-stop: {} [{KEY_STOP_WAITING}]\n",
                crate::i18n::t(KEY_STOP_WAITING)
            ))?;
            Ok(None)
        }
        Err(BridgeError::NotConnected) => {
            common::emit(&format!(
                "-- capture-stop: no capture WebSocket is open [{KEY_STOP_NOT_CONNECTED}]\n"
            ))?;
            Ok(None)
        }
        Err(error) => common::fail(CliError::new(error.message_key(), error.detail())),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::capture::bridge::test_guard;
    use openidea_plugin::mock::MockHost;

    #[test]
    fn commands_capture_stop_without_a_session_is_readable() {
        let host = MockHost::install();
        let _guard = test_guard();
        run(&host.invocation(), None).unwrap();
        let text = &host.output()[common::CHANNEL];
        assert!(text.contains(KEY_STOP_NOT_CONNECTED), "{text}");
        assert!(text.contains("-- capture-stop:"), "{text}");
        // The page repaints only on a push, so stopping must push its own frame
        // instead of waiting for the next tick (lane W19).
        assert!(
            host.view_messages()
                .iter()
                .any(|(view, _)| view == crate::views::log_panel::VIEW_ID),
            "capture-stop pushes the panel state"
        );
    }

    /// Stopping a capture that is still waiting for the target application is a
    /// different outcome from "nothing was ever open": the user did start it,
    /// so the text must say the wait was cancelled rather than imply a mistake.
    #[test]
    fn commands_capture_stop_cancels_a_waiting_start() {
        let host =
            MockHost::install().with_capabilities(&["project.read", "events", "net:127.0.0.1"]);
        let _guard = test_guard();
        // A dial to a loopback port with no listener is what a start looks like
        // before the target application runs; the mock host refuses it the same
        // way the real one does.
        crate::commands::capture_start::run(&host.invocation(), Some("17890")).unwrap();
        assert!(
            bridge::waiting().is_some(),
            "the refused dial has to leave a waiting state for this to be the case under test"
        );
        run(&host.invocation(), None).unwrap();
        let text = &host.output()[common::CHANNEL];
        assert!(text.contains(KEY_STOP_WAITING), "{text}");
        assert!(
            !text.contains(KEY_STOP_NOT_CONNECTED),
            "the generic text would read like the user never started capture: {text}"
        );
        assert!(bridge::waiting().is_none(), "the wait must be cleared");
    }

    /// The frame the panel actually repaints from has to say "no wait" — the
    /// page's button label is `agent_connected || capture_waiting`, so a push
    /// that still carried the wait would leave the button on 停止捕捉 after a
    /// stop that did work (lane capture-button).
    #[test]
    fn commands_capture_stop_pushes_a_frame_without_the_wait() {
        let host =
            MockHost::install().with_capabilities(&["project.read", "events", "net:127.0.0.1"]);
        let _guard = test_guard();
        crate::commands::capture_start::run(&host.invocation(), Some("17890")).unwrap();
        assert!(bridge::waiting().is_some(), "a refused dial waits");
        run(&host.invocation(), None).unwrap();
        let frame = host
            .view_messages()
            .iter()
            .filter(|(view, _)| view == crate::views::log_panel::VIEW_ID)
            .map(|(_, message)| message.clone())
            .next_back()
            .expect("capture-stop pushes the panel state");
        let state: serde_json::Value = serde_json::from_str(&frame).expect("state frame is JSON");
        assert_eq!(
            state["status"]["capture_waiting"],
            serde_json::Value::Null,
            "the pushed frame still claims a pending start: {frame}"
        );
    }

    /// The stop wrote no line to the host log at all, so a click that changed
    /// nothing left no trace to diagnose it from (a whole day's log on
    /// 2026-12-05 had zero `capture.stop` lines while the panel was stuck).
    /// One line per click, carrying what the click found.
    #[test]
    fn commands_capture_stop_writes_one_host_log_line() {
        let host =
            MockHost::install().with_capabilities(&["project.read", "events", "net:127.0.0.1"]);
        let _guard = test_guard();
        crate::commands::capture_start::run(&host.invocation(), Some("17890")).unwrap();
        run(&host.invocation(), None).unwrap();
        let lines: Vec<String> = host
            .logs()
            .into_iter()
            .map(|(_, message)| message)
            .filter(|message| message.contains("capture-stop: click"))
            .collect();
        assert_eq!(lines.len(), 1, "one line per stop click: {lines:?}");
        assert!(
            lines[0].contains("waiting=true") && lines[0].contains("closed=false"),
            "the line has to say what the click found: {lines:?}"
        );
    }
}
