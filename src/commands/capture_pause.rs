//! `capture-pause` / `capture-resume`: stop the rows without closing the socket
//! (D-21).
//!
//! There used to be only "stop": it told the agent to stop, closed the socket
//! and forgot the wait, so resuming meant dialling again and waiting for the
//! next retry beat. Pausing is the other thing a user wants when a busy
//! application is flooding the panel: keep the connection, tell the agent
//! `disabled:true`, and pick up where it stopped.
//!
//! Two commands, not one with an argument: a panel button and a Find Action
//! entry can bind each of them directly, and a command that needs an argument
//! cannot be run from the palette at all.
//!
//! What a pause does and does not do is in [`crate::capture::bridge::pause`]:
//! the agent stops producing, this side discards what was already in flight,
//! and the **heartbeat keeps updating** [`crate::capture::ws::AgentHealth`] —
//! a paused capture is not a disconnected one.
//!
//! The Output lines carry **no message key**: a new `capture.pause.*` key needs
//! text in `src/i18n.rs` (not this lane's file), and a key without text is a
//! raw key in front of the user. The lines say what happened in words instead,
//! the way `capture-stop`'s own statistics lines do.

use openidea_plugin::{Error, Invocation, LogLevel, host};

use crate::capture::bridge::{self, BridgeError};
use crate::commands::common::{self, CliError};
use crate::views::log_panel;

/// Matches `[[contributes.commands]] id` in `plugin.toml`.
pub const ID_PAUSE: &str = "capture-pause";
/// The other half of the pair.
pub const ID_RESUME: &str = "capture-resume";

/// Dispatch entry for `capture-pause`.
pub fn run_pause(_ctx: &Invocation, _arg: Option<&str>) -> Result<Option<String>, Error> {
    let started = log_panel::now_ms();
    let was_paused = bridge::paused();
    let outcome = bridge::pause_capture();
    // The page repaints only on a push, and the label has to change now rather
    // than on the next 500 ms tick.
    common::push_view_best_effort(log_panel::VIEW_ID, log_panel::push_state());
    host::log(
        LogLevel::Warn,
        &format!(
            "-- {}: click paused={} took {} ms",
            ID_PAUSE,
            outcome.is_ok(),
            log_panel::now_ms().saturating_sub(started)
        ),
    );
    match outcome {
        Ok(()) if was_paused => common::emit("-- capture-pause: already paused\n")?,
        Ok(()) => common::emit(
            "-- capture-pause: paused; the socket stays open and no rows arrive until capture-resume\n",
        )?,
        // Nothing open: a readable no-op, not an error — the command is also a
        // toolbar button and may be pressed at any time.
        Err(BridgeError::NotConnected) => {
            common::emit("-- capture-pause: no capture WebSocket is open\n")?
        }
        Err(error) => return common::fail(CliError::new(error.message_key(), error.detail())),
    }
    Ok(None)
}

/// Dispatch entry for `capture-resume`.
pub fn run_resume(_ctx: &Invocation, _arg: Option<&str>) -> Result<Option<String>, Error> {
    let started = log_panel::now_ms();
    let was_paused = bridge::paused();
    let outcome = bridge::resume_capture();
    common::push_view_best_effort(log_panel::VIEW_ID, log_panel::push_state());
    host::log(
        LogLevel::Warn,
        &format!(
            "-- {}: click paused={} took {} ms",
            ID_RESUME,
            outcome.is_ok(),
            log_panel::now_ms().saturating_sub(started)
        ),
    );
    match outcome {
        Ok(()) if !was_paused => common::emit("-- capture-resume: capture was not paused\n")?,
        // No dial, no wait, no ladder: the connection never went away.
        Ok(()) => common::emit("-- capture-resume: resumed on the same socket\n")?,
        Err(BridgeError::NotConnected) => {
            common::emit("-- capture-resume: no capture WebSocket is open\n")?
        }
        Err(error) => return common::fail(CliError::new(error.message_key(), error.detail())),
    }
    Ok(None)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::capture::bridge::test_guard;
    use openidea_plugin::mock::MockHost;

    /// Pausing with nothing open is a readable no-op, not an error: the command
    /// is also a toolbar button and may be pressed at any time.
    #[test]
    fn pausing_without_a_session_says_so_instead_of_failing() {
        let host = MockHost::install();
        let _guard = test_guard();
        run_pause(&host.invocation(), None).expect("the command answers");
        let text = &host.output()[common::CHANNEL];
        assert!(text.contains("no capture WebSocket is open"), "{text}");
        assert!(text.contains("-- capture-pause:"), "{text}");
        assert!(!bridge::paused(), "a no-op must not leave the flag set");
    }

    #[test]
    fn resuming_without_a_session_says_so_instead_of_failing() {
        let host = MockHost::install();
        let _guard = test_guard();
        run_resume(&host.invocation(), None).expect("the command answers");
        let text = &host.output()[common::CHANNEL];
        assert!(text.contains("no capture WebSocket is open"), "{text}");
        assert!(text.contains("-- capture-resume:"), "{text}");
        assert!(!bridge::paused());
    }

    /// Both commands push the panel state: the button label is built from the
    /// paused flag, and the page repaints only on a push.
    #[test]
    fn both_commands_push_the_panel_state() {
        let host = MockHost::install();
        let _guard = test_guard();
        let _ = run_pause(&host.invocation(), None);
        let _ = run_resume(&host.invocation(), None);
        let pushes = host
            .view_messages()
            .iter()
            .filter(|(view, _)| view == log_panel::VIEW_ID)
            .count();
        assert!(pushes >= 2, "expected a push per click, got {pushes}");
    }
}
