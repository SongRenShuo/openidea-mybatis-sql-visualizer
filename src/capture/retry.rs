//! The capture-retry ladder, paced by the host's `schedule` (API 1.21).
//!
//! A refused capture start is a *waiting* state (see
//! [`crate::capture::bridge::Waiting`]): the target application is not up yet, so
//! the plugin dials again a little later. Until API 1.21 that ladder lived in the
//! packaged page as a chained `setTimeout` (2 s → 4 s → 8 s → 10 s, capped),
//! because the host's only timer was `on-schedule` with a 60 s floor.
//!
//! **Why the ladder moved here.** `host::schedule` is a host function the page
//! cannot call — a page-side ladder would need an op per beat *plus* a new
//! host→page message for "the beat fired", and would still keep its tier in
//! per-webview JS. That per-webview tier is exactly what the two-window bug was:
//! the wait itself is **one** process-wide value ([`bridge::waiting`] reads a
//! single `static`), while every open window ran its own copy of the tier, so a
//! push caused by window A's beat reset window B's ladder — measured on the real
//! machine, the status bar flipped between 2 s and 4 s twenty-one times in 40 s
//! and never reached 8 or 10. Keeping the tier next to the wait it paces makes
//! the ladder a single fact with a single owner.
//!
//! Two more things fall out of the move:
//!
//! - **One dial in flight, structurally.** The next beat is armed only *after*
//!   `capture_start::retry` returned, so a beat can never be queued behind a dial
//!   the host has not answered. The page needed an explicit latch plus an 8 s
//!   expiry for this; here it is the order of two statements.
//! - **The stop cancels the beat.** `capture-stop` already ends the wait
//!   ([`bridge::clear_waiting`]); the same call now cancels the pending timer, so
//!   a stop cannot be followed by one more dial nobody asked for.
//!
//! The tier is still the one the plan pins: 2 s, 4 s, 8 s, then 10 s forever. A
//! target application that starts late must be picked up in seconds, not minutes.

use std::sync::{Mutex, MutexGuard, OnceLock};

use openidea_plugin::{Error, Invocation, LogLevel, host};

/// The timer id. One per plugin, because the wait it paces is one per plugin:
/// `bridge::waiting()` is a single process-wide slot, not a per-window one.
///
/// `host::schedule` delivers `Event::Timer(id)` to the window of the call that
/// set it, so the beat comes back to whichever window armed it — and since
/// scheduling the same id again replaces it, the whole ladder uses this one id
/// and the "next delay" is simply the tier the next [`arm`] passes.
///
/// The name is deliberately **outside** the message-key vocabulary
/// (`i18n::tests::every_key_literal_that_reaches_a_reader_has_text` treats every
/// `capture.*` literal as a key a reader can see, and its exclusion table is
/// capped at 8 entries on purpose). A timer id that looks like a key is a
/// false positive waiting to happen; the hyphen also keeps it out of the
/// scanner's `segment.segment` shape.
pub const TIMER_ID: &str = "sqlv.capture-retry";

/// The wait before the 1st, 2nd, 3rd … retry. The last tier repeats, which is
/// the cap: [`next_delay_ms`] clamps to it, so the ladder never grows past 10 s.
pub const BACKOFF_MS: [u32; 4] = [2000, 4000, 8000, 10000];

/// The host refuses a timer shorter than this (API 1.21), so a tier below it
/// would be an error rather than a fast retry. Ours start at 2 s; the floor is
/// named here so a future tier cannot silently go under it.
pub const MIN_SCHEDULE_MS: u32 = 250;

/// The ladder's own state: which tier is pending and whether a beat is armed.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
struct Ladder {
    /// Index into [`BACKOFF_MS`]; clamped on use, so it may sit at the last tier.
    step: usize,
    /// A `host::schedule` call for [`TIMER_ID`] is outstanding. Guarded so an
    /// unrelated state push cannot push the pending beat's deadline back.
    armed: bool,
}

static LADDER: OnceLock<Mutex<Ladder>> = OnceLock::new();

fn ladder_slot() -> MutexGuard<'static, Ladder> {
    let mutex = LADDER.get_or_init(|| Mutex::new(Ladder::default()));
    mutex
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// The wait the next beat will use, in ms — clamped to the last tier.
///
/// This is what the panel's status line reports ("retry in 2 s"), so it names the
/// beat that is *pending*, not the one that just fired: the tier advances after
/// the dial, which is why a tick's own dial is followed by the next tier.
pub fn next_delay_ms() -> u32 {
    delay_for(ladder_slot().step)
}

/// The tier index, for tests and diagnostics.
pub fn step() -> usize {
    ladder_slot().step
}

/// Whether a beat is armed. The panel does not need it; the guard tests do.
pub fn is_armed() -> bool {
    ladder_slot().armed
}

fn delay_for(step: usize) -> u32 {
    let index = step.min(BACKOFF_MS.len() - 1);
    BACKOFF_MS[index].max(MIN_SCHEDULE_MS)
}

/// A wait began (or continued) — called from [`bridge`](crate::capture::bridge)
/// wherever it records the waiting state.
///
/// `attempts` is the round counter the state carries. A wait whose first round
/// has not been answered yet (`attempts <= 1`) is a **new** wait, and that — and
/// only that — returns the ladder to its first tier. Counting pushes here instead
/// is what made two open windows reset each other forever: window B's beat is a
/// push like any other.
///
/// The arm is guarded by `armed`: a push that arrives while a beat is pending must
/// not push its deadline back, or a chatty panel would starve the retry entirely.
/// The same guard covers the beat's own dial, which re-enters here through
/// `mark_waiting` — see [`on_timer`].
pub fn note_wait_began(attempts: u32) {
    let (delay, arm_now) = {
        let mut ladder = ladder_slot();
        if attempts <= 1 {
            ladder.step = 0;
        }
        (delay_for(ladder.step), !ladder.armed)
    };
    if arm_now {
        arm(delay);
    }
}

/// The wait ended — a successful dial, a denial, or the user's stop.
///
/// The pending beat is cancelled here rather than in the page: `capture-stop`
/// clears the wait, and a page-side cancel would not run when the window is gone
/// or when the push that carried the stop was lost.
pub fn note_wait_ended() {
    let was_armed = {
        let mut ladder = ladder_slot();
        let was_armed = ladder.armed;
        ladder.step = 0;
        ladder.armed = false;
        was_armed
    };
    // Only when something is pending: this runs on every successful dial too, and
    // a host call with nothing to cancel is a round-trip for nothing.
    if was_armed {
        host::cancel_schedule(TIMER_ID);
    }
}

/// Re-arms the beat if a wait is live and nothing is pending.
///
/// The one case the ladder cannot see by itself: `host::schedule` delivers the
/// beat to the window of the call that set it, and the host drops a window's
/// timers when that window closes. The wait is process-wide, so a wait started in
/// window A survives A's close — with its beat gone, and nothing left to re-dial
/// it. This is the hook the panel's own `ready` (its script starting, i.e. a
/// window opening or reopening the panel) and the drain tick call, so the ladder
/// resumes without a second click.
///
/// It is deliberately **not** called from [`build_state`](crate::views::log_panel):
/// a state push must stay free of side effects — the tests push state from every
/// corner, and one of them would then arm a timer it never fires.
pub fn ensure_armed() {
    let (delay, arm_now) = {
        let ladder = ladder_slot();
        (delay_for(ladder.step), !ladder.armed)
    };
    if arm_now && crate::capture::bridge::waiting().is_some() {
        arm(delay);
    }
}

/// The host fired [`TIMER_ID`] (API 1.21). One beat of the ladder.
///
/// Returns `true` when the event was ours, so the caller can tell an unhandled
/// `other` event from a handled one.
///
/// The dial happens **before** the re-arm, which is the whole in-flight guarantee:
/// a beat cannot be queued behind a dial the host has not finished. A dial that
/// succeeds or is denied clears the wait, and then there is no next beat at all.
pub fn on_timer(ctx: &Invocation, id: &str) -> Result<bool, Error> {
    if id != TIMER_ID {
        return Ok(false);
    }
    if crate::capture::bridge::waiting().is_none() {
        // The wait ended while the beat was pending (a stop whose cancel did not
        // reach us, or a successful dial): forget the tier so the next wait
        // starts at 2 s instead of resuming on 8 s.
        let mut ladder = ladder_slot();
        ladder.armed = false;
        ladder.step = 0;
        return Ok(true);
    }
    // The dial re-enters this module: the refused round records a wait, and
    // `note_wait_began` must not arm a second beat at the old tier while this
    // one is still in flight. That is exactly why `armed` is **left set** across
    // the dial, and why the bookkeeping below runs on every path: a `?` here
    // would leave `armed` on with no timer behind it, and the ladder would be
    // stuck for good.
    let dialed = crate::commands::capture_start::retry(ctx);
    if dialed.is_ok() {
        // The push carries the new attempt count *and* the tier now pending, so
        // the status line follows the ladder in the same frame the dial went out.
        let _ = crate::views::log_panel::push_state();
    }
    // Advance after the dial: the tier names the wait that is now pending.
    let (delay, still_waiting) = {
        let mut ladder = ladder_slot();
        ladder.armed = false;
        if ladder.step < BACKOFF_MS.len() - 1 {
            ladder.step += 1;
        }
        (
            delay_for(ladder.step),
            crate::capture::bridge::waiting().is_some(),
        )
    };
    if still_waiting {
        arm(delay);
    } else {
        // Connected, or a denial retrying cannot fix. Nothing left to pace.
        ladder_slot().step = 0;
    }
    dialed.map(|()| true)
}

/// Arms the beat. A refused `schedule` is logged once per beat and otherwise
/// swallowed: a host that cannot schedule must not fail the user's click, and the
/// wait itself still works — it just stops retrying, which the log line names.
fn arm(delay_ms: u32) {
    match host::schedule(TIMER_ID, delay_ms) {
        Ok(()) => ladder_slot().armed = true,
        Err(error) => {
            ladder_slot().armed = false;
            host::log(
                LogLevel::Warn,
                &format!(
                    "-- capture-retry: schedule({TIMER_ID}, {delay_ms} ms) refused: {error}; \
                     the wait stays but nothing re-dials it"
                ),
            );
        }
    }
}

/// Forgets the ladder without touching the host: tests only.
#[cfg(test)]
pub(crate) fn reset_for_tests() {
    let mut ladder = ladder_slot();
    *ladder = Ladder::default();
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::capture::bridge::BridgeError;
    use openidea_plugin::mock::MockHost;

    /// A host that can dial loopback, so a beat walks the port window instead of
    /// being denied (a denial ends the wait and the ladder with it).
    fn host() -> (MockHost, crate::views::StateLockGuard) {
        let (host, guard) = crate::views::log_panel::test_support::test_host();
        let host = host.with_capabilities(&["project.read", "events", "net:127.0.0.1"]);
        host.set_project_root(Some("/project"));
        reset_for_tests();
        (host, guard)
    }

    /// Seeds a wait exactly as a refused click leaves one — through
    /// `bridge::mark_waiting`, so the wiring that arms the first beat is under
    /// test too (a ladder that nothing arms never ticks).
    fn wait(host: &MockHost) {
        crate::capture::bridge::mark_waiting(
            17890,
            17890,
            Vec::new(),
            false,
            &BridgeError::NotConnected,
        );
        assert!(
            host.timers().contains_key(TIMER_ID),
            "recording a refused round did not arm the first beat: {:?}",
            host.timers()
        );
    }

    /// The tier sequence is the plan's, and it is what `host::schedule` is asked
    /// for — 2 s, 4 s, 8 s, 10 s, then 10 s forever.
    ///
    /// Driven through `MockHost::timers()` / `fire_timer(id)` because that is the
    /// only place the *real* delay the host was asked for is visible: the page
    /// could be read for a literal, but a literal in the page proves nothing about
    /// what the plugin schedules.
    #[test]
    fn the_ladder_asks_the_host_for_2_4_8_then_10_seconds() {
        let (host, _guard) = host();
        wait(&host);
        let mut seen = Vec::new();
        for _ in 0..6 {
            let pending = host.timers();
            let delay = *pending
                .get(TIMER_ID)
                .unwrap_or_else(|| panic!("no beat armed: {pending:?}"));
            seen.push(delay);
            // Fire it as the IDE would; the event goes to the plugin's handler.
            let event = host.fire_timer(TIMER_ID).expect("the beat was armed");
            let openidea_plugin::Event::Timer(id) = event else {
                panic!("fire_timer returned {event:?}");
            };
            on_timer(&host.invocation(), &id).expect("the beat dials");
        }
        assert_eq!(
            seen,
            vec![2000, 4000, 8000, 10000, 10000, 10000],
            "the waits must be 2 s → 4 s → 8 s → 10 s and then stay on 10 s"
        );
    }

    /// Re-arming the same id is a replacement, not a second timer: the whole
    /// ladder uses one id, so the host never holds two beats for one wait (the
    /// host caps a plugin at 16 pending timers).
    #[test]
    fn the_ladder_uses_one_timer_id_that_replaces_itself() {
        let (host, _guard) = host();
        wait(&host);
        assert_eq!(host.timers().keys().collect::<Vec<_>>(), vec![TIMER_ID]);
        // A second wait-began push while the beat is pending must not arm a
        // second timer *and* must not push the deadline back.
        note_wait_began(1);
        assert_eq!(
            host.timers().get(TIMER_ID),
            Some(&2000),
            "an unrelated push re-armed the pending beat"
        );
        assert_eq!(host.timers().len(), 1);
    }

    /// A stop cancels the pending beat — the page used to clear a `setTimeout`,
    /// and a stop that left the timer behind dialled once more after it.
    #[test]
    fn stopping_the_capture_cancels_the_pending_beat() {
        let (host, _guard) = host();
        wait(&host);
        assert!(host.timers().contains_key(TIMER_ID), "a beat is pending");
        crate::capture::bridge::clear_waiting();
        assert!(
            host.timers().is_empty(),
            "the stop left a beat armed: {:?}",
            host.timers()
        );
        assert_eq!(step(), 0, "the next wait must start on the first tier");
    }

    /// A `Timer` event for a wait that is already gone does nothing: no dial, no
    /// new beat, and the tier is forgotten.
    #[test]
    fn a_beat_that_arrives_after_the_wait_ended_dials_nothing() {
        let (host, _guard) = host();
        wait(&host);
        let pushed = host.view_messages().len();
        let _ = host.fire_timer(TIMER_ID).expect("armed");
        // Drop the wait without the cancel reaching the ladder, as a lost stop
        // or a successful dial from another path would.
        crate::capture::bridge::clear_waiting();
        reset_for_tests();
        ladder_slot().step = 3;
        on_timer(&host.invocation(), TIMER_ID).expect("a stale beat is not an error");
        assert_eq!(
            host.view_messages().len(),
            pushed,
            "a stale beat pushed a frame"
        );
        assert!(host.timers().is_empty(), "a stale beat re-armed itself");
        assert_eq!(step(), 0, "a stale beat kept the old tier");
    }

    /// Two windows, one wait: a push that arrives while the beat is pending —
    /// the shape of window B's page reacting to window A's dial — must not move
    /// the tier. This is the 21-jump bug (2 s ↔ 4 s for 40 s, never 8 or 10).
    #[test]
    fn another_windows_push_cannot_reset_the_tier() {
        let (host, _guard) = host();
        wait(&host);
        // Climb to the third tier through real beats.
        for _ in 0..2 {
            let _ = host.fire_timer(TIMER_ID).expect("armed");
            on_timer(&host.invocation(), TIMER_ID).expect("dial");
        }
        assert_eq!(
            host.timers().get(TIMER_ID),
            Some(&8000),
            "{:?}",
            host.timers()
        );
        // Window B's page pushes its state (the other window's tick, a file
        // event, anything): the panel rebuilds the wait from the shared state.
        for _ in 0..5 {
            crate::views::log_panel::push_state().expect("push");
            note_wait_began(crate::capture::bridge::waiting().map_or(0, |w| w.attempts));
        }
        assert_eq!(
            host.timers().get(TIMER_ID),
            Some(&8000),
            "a push from another window reset the tier: {:?}",
            host.timers()
        );
        assert_eq!(step(), 2, "the tier moved on an unrelated push");
    }

    /// A new wait starts at the first tier even if the previous one climbed to
    /// the cap: the tier is a property of the wait, not of the plugin's lifetime.
    #[test]
    fn a_new_wait_returns_to_the_first_tier() {
        let (host, _guard) = host();
        wait(&host);
        for _ in 0..4 {
            let _ = host.fire_timer(TIMER_ID).expect("armed");
            on_timer(&host.invocation(), TIMER_ID).expect("dial");
        }
        assert_eq!(
            host.timers().get(TIMER_ID),
            Some(&10000),
            "{:?}",
            host.timers()
        );
        // The stop, then a fresh click's first frame.
        crate::capture::bridge::clear_waiting();
        crate::capture::bridge::mark_connecting(17890);
        note_wait_began(0);
        assert_eq!(
            host.timers().get(TIMER_ID),
            Some(&2000),
            "{:?}",
            host.timers()
        );
    }

    /// A `timer` event that is not ours is left alone — the host delivers every
    /// `other` event through the same entry, and swallowing one would hide it.
    #[test]
    fn a_foreign_timer_id_is_not_ours() {
        let (host, _guard) = host();
        assert!(!on_timer(&host.invocation(), "something.else").expect("ok"));
        assert!(host.timers().is_empty());
    }
}
