//! `on-event:window-focused` (API 1.26, shipped with v0.1.64) — window-scoped
//! state refresh.
//!
//! The host delivers `Event::Other { kind: "window-focused", data: "{}" }` in
//! the focused window's invocation when a window takes focus, opens or shows
//! another project, and once on subscribe. It requires `events` (already a
//! required grant) and is gated at `needs_api("on-event:window-focused", 26)`
//! in the v0.1.64 manifest, so this lane's `^1.27` floor is comfortably above
//! it.
//!
//! The event batch has a 500 ms hard ceiling, so this handler does **no**
//! `host::fetch`, no index warm-up and no storage walk: it only writes the
//! window's own status item with the state already in hand. A repeated focus
//! of the same window (same project root, same text) writes nothing at all.
//! A refused subscription is one WARN line, never an activation failure — the
//! plugin's commands and other events still work.

use std::sync::{Mutex, OnceLock};

use openidea_plugin::{Error, Event, EventKind, Invocation, LogLevel, StatusItem, host};

use crate::commands;

/// The event kind the host names it by.
pub const EVENT_KIND: &str = "window-focused";
/// Window-scoped status item owned by this lane.
pub const STATUS_ID: &str = "sqlv.window";

#[derive(Default)]
struct State {
    /// Last (project root, status text) this window wrote.
    last: Option<(Option<String>, String)>,
}

static STATE: OnceLock<Mutex<State>> = OnceLock::new();

fn state() -> &'static Mutex<State> {
    STATE.get_or_init(|| Mutex::new(State::default()))
}

/// Subscribes at activation; a denial is one WARN and never breaks activation.
pub fn ensure_subscription_at_activate() {
    if let Err(error) = host::subscribe(EventKind::WindowFocused) {
        host::log(
            LogLevel::Warn,
            &format!("window-focus: subscribing to {EVENT_KIND} failed: {error}"),
        );
    }
}

/// Dispatches only `window-focused`; every other event is left alone.
pub fn on_event(event: &Event, ctx: &Invocation) {
    if let Event::Other { kind, .. } = event
        && kind == EVENT_KIND
    {
        on_window_focused(ctx);
    }
}

/// Refreshes the focused window's status item, skipping an identical repeat.
pub fn on_window_focused(ctx: &Invocation) {
    let _ = refresh_with(ctx, &mut |item| {
        host::set_window_status_item(STATUS_ID, item)
    });
}

/// The injectable core so dedupe can be tested by counting dials, not by
/// guessing how many times the mock host was called.
fn refresh_with(ctx: &Invocation, dial: &mut dyn FnMut(&StatusItem) -> Result<(), Error>) -> bool {
    let root = ctx.project().and_then(|project| project.root().ok());
    let text = status_text(root.as_deref());
    {
        let mut slot = state().lock().unwrap_or_else(|e| e.into_inner());
        if slot.last.as_ref() == Some(&(root.clone(), text.clone())) {
            return false;
        }
        slot.last = Some((root.clone(), text.clone()));
    }
    let item = StatusItem {
        text: text.clone(),
        tooltip: Some("MyBatis SQL Visualizer — window status".to_owned()),
        command: Some(commands::capture_status::ID.to_owned()),
    };
    if let Err(error) = dial(&item) {
        host::log(
            LogLevel::Warn,
            &format!("window-focus: setting window status item failed: {error}"),
        );
    }
    true
}

/// The window status text: no project read, no settings read, no I/O.
fn status_text(root: Option<&str>) -> String {
    match root
        .and_then(|root| root.rsplit(['/', '\\']).next())
        .filter(|name| !name.is_empty())
    {
        Some(name) => format!("SQLV · {name}"),
        None => "SQLV".to_owned(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use openidea_plugin::mock::MockHost;

    fn reset() {
        *state().lock().unwrap_or_else(|e| e.into_inner()) = State::default();
    }

    /// `STATE` is process-global; serialize these tests so a parallel run does
    /// not reset another test's dedupe memory mid-flight.
    static TEST_LOCK: Mutex<()> = Mutex::new(());

    fn locked_reset() -> std::sync::MutexGuard<'static, ()> {
        let guard = TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        reset();
        guard
    }

    #[test]
    fn subscription_refusal_is_a_warn_and_does_not_break_activation() {
        let _guard = locked_reset();
        let host = MockHost::install().with_capabilities(&[]);
        ensure_subscription_at_activate();
        assert!(
            !host.subscriptions().contains(&EventKind::WindowFocused),
            "a denied subscription must not claim to be subscribed"
        );
        assert!(
            host.logs()
                .iter()
                .any(|(level, line)| *level == LogLevel::Warn && line.contains(EVENT_KIND)),
            "a refusal must leave one WARN line"
        );
    }

    #[test]
    fn a_window_focused_event_writes_only_the_window_status_item() {
        let _guard = locked_reset();
        let host = MockHost::install().with_capabilities(&["project.read", "events"]);
        host.set_project_root(Some("/project"));
        let mut plugin = crate::Main;
        openidea_plugin::Plugin::handle_events(
            &mut plugin,
            &[Event::Other {
                kind: EVENT_KIND.to_owned(),
                data: "{}".to_owned(),
            }],
            &host.invocation(),
        );
        let status = host.status_items();
        assert_eq!(status.len(), 1, "only the window status item is written");
        assert_eq!(status[STATUS_ID].text, "SQLV · project");
        assert_eq!(
            status[STATUS_ID].command.as_deref(),
            Some(commands::capture_status::ID)
        );
        assert!(
            host.requests().is_empty(),
            "no host::fetch on an event batch"
        );
    }

    #[test]
    fn repeated_focus_of_the_same_window_does_not_write_again() {
        let _guard = locked_reset();
        let host = MockHost::install();
        host.set_project_root(Some("/project"));
        let ctx = host.invocation();
        let writes = std::cell::RefCell::new(Vec::new());
        let mut dial = |item: &StatusItem| {
            writes.borrow_mut().push(item.text.clone());
            Ok(())
        };
        assert!(refresh_with(&ctx, &mut dial));
        assert!(
            !refresh_with(&ctx, &mut dial),
            "same window, same text: no write"
        );
        assert_eq!(*writes.borrow(), ["SQLV · project"]);

        host.set_project_root(Some("/other"));
        assert!(
            refresh_with(&ctx, &mut dial),
            "a different window writes again"
        );
        assert_eq!(*writes.borrow(), ["SQLV · project", "SQLV · other"]);
    }
}
