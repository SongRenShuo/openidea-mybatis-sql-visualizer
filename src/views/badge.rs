//! The tool-window badge: unseen captured SQL (API 1.21 `views.set-badge`).
//!
//! ## What it counts
//!
//! The number of SQL statements the capture channel has appended since the user
//! last looked at the panel — [`crate::capture::bridge::PollReport::entries`],
//! the same count the poll already pays for. It is a count only: the badge never
//! carries statement text (the host limits it to four characters anyway).
//!
//! ## When it clears
//!
//! Cleared the moment the panel page reports it is on screen — its `ready` boot
//! message or a `panel-visible` message (see `web/log-panel.html`). Two rules
//! make the number mean "not looked at yet":
//!
//! * while the panel is on screen, new statements do **not** raise it (the user
//!   is watching them arrive);
//! * while it is off screen (another tool window chosen, the IDE window in the
//!   background, the panel closed), captured statements accumulate.
//!
//! The plugin's panel state is process-wide (one store for every window, see
//! `views::log_panel`), so this flag is too. With the panel open in one window and
//! closed in another, the open one wins — the count is not per window, which is
//! the same approximation the shared log buffer already makes.
//!
//! ## Where the host call goes
//!
//! `views.set-badge` acts on the invoking window, so it is pushed from the poll
//! (a command or the `websocket-ready` event — both carry a window) rather than
//! from the store. A host that refuses the capability, or an event without a
//! window, only skips the number: the failure is swallowed, never surfaced, so
//! capture keeps working.

use std::sync::Mutex;

use openidea_plugin::host;

use super::log_panel::VIEW_ID;

/// The badge state. `visible` is the panel page's own report; `pending` is the
/// count not yet acknowledged.
struct State {
    visible: bool,
    pending: u32,
}

static STATE: Mutex<State> = Mutex::new(State {
    // Before the page says anything, treat the panel as unseen so a statement
    // captured before the page loads is not silently dropped.
    visible: false,
    pending: 0,
});

fn with<R>(f: impl FnOnce(&mut State) -> R) -> R {
    let mut guard = STATE
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    f(&mut guard)
}

/// Count `entries` newly captured statements. While the panel is visible the
/// count is not raised (the user is watching); the badge is only pushed when the
/// number actually changed.
pub fn note_entries(entries: usize) {
    if entries == 0 {
        return;
    }
    let push = with(|state| {
        if state.visible {
            return None;
        }
        state.pending = state.pending.saturating_add(entries as u32);
        Some(state.pending)
    });
    if let Some(pending) = push {
        push_badge(Some(pending));
    }
}

/// The panel page reports it is on screen: acknowledge everything and clear the
/// badge. Idempotent, so the boot `ready` and a later `panel-visible` can both
/// call it.
pub fn panel_shown() {
    let was = with(|state| {
        let had = state.pending > 0 || !state.visible;
        state.visible = true;
        state.pending = 0;
        had
    });
    if was {
        push_badge(None);
    }
}

/// The panel page reports it went off screen. The count starts from here.
pub fn panel_hidden() {
    with(|state| state.visible = false);
}

/// Put the count (or nothing) on the tool window button. Errors are swallowed:
/// a refused `views.set-badge` must never fail a capture poll.
fn push_badge(pending: Option<u32>) {
    let text = pending.map(|count| count.to_string());
    let _ = host::set_view_badge(VIEW_ID, text.as_deref());
}

/// The current count (tests, and the acceptance read-out).
pub fn pending() -> u32 {
    with(|state| state.pending)
}

/// Back to a fresh baseline for tests in this shared process.
#[cfg(test)]
pub(crate) fn reset_for_tests() {
    with(|state| {
        state.visible = false;
        state.pending = 0;
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn setup() -> crate::views::StateLockGuard {
        // The badge state is process-wide, like the panel store; take the same
        // lock every other store test takes, and keep the guard for the test.
        let guard = crate::views::test_state_lock();
        reset_for_tests();
        guard
    }

    #[test]
    fn unseen_statements_raise_the_badge() {
        let _guard = setup();
        let host = openidea_plugin::mock::MockHost::install();
        note_entries(3);
        assert_eq!(pending(), 3);
        assert_eq!(
            host.view_badges().get(VIEW_ID).map(String::as_str),
            Some("3")
        );
        note_entries(2);
        assert_eq!(pending(), 5);
        assert_eq!(
            host.view_badges().get(VIEW_ID).map(String::as_str),
            Some("5")
        );
    }

    #[test]
    fn a_visible_panel_does_not_raise_the_badge() {
        let _guard = setup();
        let host = openidea_plugin::mock::MockHost::install();
        panel_shown();
        note_entries(4);
        assert_eq!(pending(), 0, "the user is watching them arrive");
        assert!(
            !host.view_badges().contains_key(VIEW_ID),
            "no number while the panel is on screen"
        );
    }

    #[test]
    fn showing_the_panel_clears_the_badge() {
        let _guard = setup();
        let host = openidea_plugin::mock::MockHost::install();
        note_entries(7);
        assert_eq!(
            host.view_badges().get(VIEW_ID).map(String::as_str),
            Some("7")
        );
        panel_shown();
        assert_eq!(pending(), 0);
        assert!(
            !host.view_badges().contains_key(VIEW_ID),
            "the badge is removed, not set to 0"
        );
    }

    #[test]
    fn hiding_the_panel_starts_counting_again() {
        let _guard = setup();
        let host = openidea_plugin::mock::MockHost::install();
        panel_shown();
        panel_hidden();
        note_entries(1);
        assert_eq!(pending(), 1);
        assert_eq!(
            host.view_badges().get(VIEW_ID).map(String::as_str),
            Some("1")
        );
    }

    #[test]
    fn zero_entries_never_pushes_a_badge() {
        let _guard = setup();
        let host = openidea_plugin::mock::MockHost::install();
        note_entries(0);
        assert!(!host.view_badges().contains_key(VIEW_ID));
    }
}
