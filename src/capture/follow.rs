//! Follow a growing, already-opened capture log on the host's `schedule`
//! (W2-14).
//!
//! `capture-open-log` reads a file once. When that file is one an application is
//! still writing (an exported console log), a later read only has to hand the
//! panel what appeared since: [`TailState`] keeps the byte offset of the last
//! complete line. Until this lane the later read had to be **asked for** — the
//! page has no timer it can arm (`host::schedule` is a host function a packaged
//! page cannot call) and nothing re-issued the command — so a followed log sat
//! still until the user opened it again.
//!
//! This module is that missing beat. It owns the per-window follow table (which
//! file, where the last read stopped, how many bytes the panel held) and arms one
//! `host::schedule` beat that re-reads the file on a fixed cadence, appends only
//! what appeared, and pushes the panel. A file that shrank (rotation/truncation)
//! is read whole again. The page only consumes pushes; it starts no timer.
//!
//! **Why the host's timer, not the page's.** `capture::retry` (API 1.21) already
//! moved its backoff off a page `setTimeout` for the same reasons: `host::schedule`
//! survives a page reload and a push that re-renders the page does not restart the
//! clock. One timer id (`TIMER_ID`) paces every window, exactly like the retry
//! ladder, so a second window replacing the beat is the same accepted limit that
//! module documents — one project following is the common case and is what this
//! beat is for.
//!
//! **Lifecycle.** The beat is a host timer, so the host drops it together with the
//! window that armed it — closing the panel stops the follow with no page
//! `setTimeout` left to clear. `capture-stop` also stops it outright
//! ([`stop_in`]), because "stop capture" is the user ending the session and a
//! follow is part of it. The table is keyed like the panel store ([`WaitKey`]), so
//! one window's follow never advances another's offset (lane multiwindow-isolation).

use std::collections::BTreeMap;
use std::sync::{Mutex, OnceLock};

use openidea_plugin::{Invocation, LogLevel, host};

use crate::capture::bridge::WaitKey;
use crate::capture::file_tail::{LineSink, TailChunk, TailState};
use crate::commands::common;
use crate::views::log_panel;

/// The timer id. One per plugin, like [`crate::capture::retry::TIMER_ID`]: the
/// follow *state* is per project ([`WaitKey`]), but `host::schedule` takes one
/// id, so the whole process shares one beat. The name is outside the message-key
/// vocabulary on purpose (it looks like a key otherwise).
pub const TIMER_ID: &str = "sqlv.log-follow";

/// How often the beat re-reads the file. A fixed rhythm: fast enough that a line
/// the application appends is on screen within a second, slow enough that the
/// whole-file read each beat (the host has no incremental read) is not a spin.
pub const FOLLOW_MS: u32 = 1000;

/// How far past a beat's own cadence [`ensure_armed`] tolerates before it treats
/// the still-armed beat as lost — the same safety net `retry::ensure_armed` has:
/// a beat armed from a call that served no window, or left behind when its window
/// was rebuilt, is accepted by the host and then never delivered.
pub const STALE_GRACE_MS: u64 = 1000;

/// The file one window's panel is following.
struct Follower {
    /// The path the panel was filled from; a different path starts over.
    path: String,
    /// Where the next incremental read starts (byte offset + next line).
    state: TailState,
    /// Bytes the panel held right after this module left it. A panel that no
    /// longer holds that many was replaced by another writer (the live capture
    /// feed, `render-log`, the Clear button), so the next read loads the whole
    /// file instead of appending onto somebody else's log. Wrong in the safe
    /// direction only.
    held_bytes: usize,
    /// A `host::schedule` call for [`TIMER_ID`] is outstanding.
    armed: bool,
    /// When the beat was armed, in epoch ms (`0` for "never"); [`ensure_armed`]
    /// uses it to notice a beat that was accepted but never delivered.
    armed_at_ms: u64,
}

/// The sink `read_increment` insists on. The appended text itself comes back in
/// [`TailChunk::appended`], so this only has to exist.
struct NoLines;

impl LineSink for NoLines {
    fn push_line(&mut self, _line_no: u32, _line: &str) {}
}

/// What one advance should hand the panel.
pub enum Step {
    /// Read the whole file into the panel (first read, another path, another
    /// writer's rows, or a file that shrank).
    Whole,
    /// The file has not grown since the last read: leave the panel alone.
    Unchanged,
    /// Append exactly these new complete lines.
    Append(TailChunk),
}

/// The per-window follow table, keyed like the panel store itself.
fn followers() -> &'static Mutex<BTreeMap<WaitKey, Follower>> {
    static FOLLOW: OnceLock<Mutex<BTreeMap<WaitKey, Follower>>> = OnceLock::new();
    FOLLOW.get_or_init(|| Mutex::new(BTreeMap::new()))
}

fn lock_followers() -> std::sync::MutexGuard<'static, BTreeMap<WaitKey, Follower>> {
    followers()
        .lock()
        .unwrap_or_else(|poison| poison.into_inner())
}

fn has_any() -> bool {
    !lock_followers().is_empty()
}

/// Advances `key`'s follow state over the freshly-read `whole` text and says what
/// the caller must do to the panel.
///
/// Reads back [`log_panel::buffered_len_in`] as the guard: a panel whose byte
/// count moved since this module last left it was written by someone else, so the
/// safe answer is the whole file again rather than appending onto a stranger's
/// rows. A file that shrank (`reset`) drops the follower and answers [`Step::Whole`];
/// [`remember`] rebuilds it from the whole read.
pub fn advance(key: &WaitKey, path: &str, whole: &str) -> Step {
    let held_bytes = log_panel::buffered_len_in(key);
    if held_bytes == 0 {
        return Step::Whole;
    }
    let mut table = lock_followers();
    let Some(entry) = table.get_mut(key) else {
        return Step::Whole;
    };
    if entry.path != path || entry.held_bytes != held_bytes {
        return Step::Whole;
    }
    let chunk = entry.state.read_increment(whole, &mut NoLines);
    if chunk.reset {
        // The file shrank (rotation/truncation): the offset is meaningless now,
        // so the whole text is loaded and a fresh tail state is recorded.
        table.remove(key);
        return Step::Whole;
    }
    if chunk.lines_emitted == 0 {
        return Step::Unchanged;
    }
    Step::Append(chunk)
}

/// Records `whole` as the start of a follow for `path` in `key`'s window, with the
/// byte count the panel holds now (the guard [`advance`] reads back).
///
/// Called after the caller has replaced the panel with `whole` ([`Step::Whole`]).
pub fn remember(key: &WaitKey, path: &str, whole: &str) {
    let mut state = TailState::new();
    let _ = state.read_increment(whole, &mut NoLines);
    let held_bytes = log_panel::buffered_len_in(key);
    lock_followers().insert(
        key.clone(),
        Follower {
            path: path.to_owned(),
            state,
            held_bytes,
            armed: false,
            armed_at_ms: 0,
        },
    );
}

/// Appends a [`Step::Append`] chunk to the panel and refreshes the byte-count
/// guard. The `step` already advanced the stored offset/line.
pub fn append(key: &WaitKey, chunk: &TailChunk) {
    log_panel::append_text_in(key, &chunk.appended);
    refresh_held(key);
}

fn refresh_held(key: &WaitKey) {
    let held_bytes = log_panel::buffered_len_in(key);
    if let Some(entry) = lock_followers().get_mut(key) {
        entry.held_bytes = held_bytes;
    }
}

/// Arms the follow beat for `key`'s window. A refused `schedule` is logged once
/// and otherwise swallowed: a host that cannot schedule must not fail the user's
/// open, and the file is still shown — it just stops growing on screen, which the
/// log line names.
pub fn arm(key: &WaitKey) {
    if !lock_followers().contains_key(key) {
        return;
    }
    match host::schedule(TIMER_ID, FOLLOW_MS) {
        Ok(()) => {
            if let Some(entry) = lock_followers().get_mut(key) {
                entry.armed = true;
                entry.armed_at_ms = log_panel::now_ms();
            }
        }
        Err(error) => {
            if let Some(entry) = lock_followers().get_mut(key) {
                entry.armed = false;
            }
            host::log(
                LogLevel::Warn,
                &format!(
                    "-- log-follow: schedule({TIMER_ID}, {FOLLOW_MS} ms) refused: {error}; \
                     the file stops following"
                ),
            );
        }
    }
}

/// Ends the follow for `key`'s window and cancels the beat when nothing is left
/// to follow. `capture-stop` calls this through [`stop`]; the panel closing stops
/// the beat by the host dropping the window's timers.
pub fn stop_in(key: &WaitKey) {
    let removed = lock_followers().remove(key).is_some();
    if !removed {
        return;
    }
    if has_any() {
        // One id paces every window; re-arm it for whoever is left.
        let _ = host::schedule(TIMER_ID, FOLLOW_MS);
    } else {
        host::cancel_schedule(TIMER_ID);
    }
}

/// [`stop_in`] for the window `ctx` serves (the `capture-stop` command path).
pub fn stop(ctx: &Invocation) {
    stop_in(&WaitKey::of_ctx(ctx));
}

/// Re-arms a beat that died with its window (a webview reload drops the host's
/// timers). Called from the panel's `ready` handshake, exactly like
/// [`crate::capture::retry::ensure_armed`]. A fresh beat is left alone so a chatty
/// page cannot push a live deadline back.
pub fn ensure_armed(ctx: &Invocation) {
    let key = WaitKey::of_ctx(ctx);
    let now = log_panel::now_ms();
    let due = {
        let table = lock_followers();
        match table.get(&key) {
            None => false,
            Some(entry) => {
                let stale_after = u64::from(FOLLOW_MS.saturating_add(STALE_GRACE_MS as u32));
                !entry.armed || now.saturating_sub(entry.armed_at_ms) > stale_after
            }
        }
    };
    if due {
        arm(&key);
    }
}

/// The host fired [`TIMER_ID`] (API 1.21). One follow beat: re-read the file,
/// append what appeared (or read it whole after a rotation), push the panel, and
/// re-arm.
///
/// Returns `true` when the id was ours, so the caller can tell a follow beat from
/// the other timers' (`run_output`, `retry`). A beat for a window that follows
/// nothing is answered `true` and does nothing — the follow was stopped, and the
/// host delivered a beat that was already in flight.
pub fn on_timer(ctx: &Invocation, id: &str) -> bool {
    if id != TIMER_ID {
        return false;
    }
    let key = WaitKey::of_ctx(ctx);
    let path = match lock_followers().get(&key) {
        Some(entry) => entry.path.clone(),
        None => return true,
    };
    // The host has no incremental read: read the whole file, then let `advance`
    // slice out only the tail since the last beat.
    let whole = match common::read_file(ctx, &path) {
        Ok(text) => text,
        Err(error) => {
            // The file vanished or became unreadable (deleted, permissions, over
            // the size ceiling). Follow cannot continue, so end it rather than
            // leave a beat talking to a file nobody can read.
            host::log(
                LogLevel::Warn,
                &format!(
                    "-- log-follow: {} [{}/{}]: stop following",
                    crate::i18n::reason_body(&error.key, &error.detail),
                    error.key,
                    path
                ),
            );
            stop_in(&key);
            return true;
        }
    };
    let step = advance(&key, &path, &whole);
    let changed = !matches!(step, Step::Unchanged);
    match step {
        Step::Whole => {
            log_panel::set_log_text_in(&key, &whole);
            remember(&key, &path, &whole);
        }
        Step::Unchanged => {}
        Step::Append(chunk) => append(&key, &chunk),
    }
    if changed {
        // The beat serves no invocation of its own: file the frame under the
        // project of the follower it advanced (lane multiwindow-isolation).
        common::push_view_best_effort(log_panel::VIEW_ID, log_panel::push_state_for(&key));
        host::refresh_view(log_panel::VIEW_ID);
    }
    arm(&key);
    true
}

/// Forgets the follow table without touching the host: tests only.
#[cfg(test)]
pub(crate) fn reset_for_tests() {
    lock_followers().clear();
}

#[cfg(test)]
mod tests {
    use super::*;
    use openidea_plugin::mock::MockHost;

    const LOG: &str = "\
Preparing: SELECT id, name FROM user WHERE id = ?
Parameters: 1(Long)
Preparing: DELETE FROM user WHERE id = ?
Parameters: 2(Long)
";

    /// The panel store and the follow table are process-wide; the same lock the
    /// `commands` tests take serialises them, and every test starts from the same
    /// baseline.
    fn host() -> (MockHost, crate::views::StateLockGuard) {
        let guard = crate::views::test_state_lock();
        // Install before the reset: the reset reads the panel store, which is
        // keyed by the window's project (a host call).
        let host = MockHost::install();
        crate::views::log_panel::reset_for_tests();
        reset_for_tests();
        (host, guard)
    }

    /// A live vault: the row count the panel currently shows.
    fn entries(key: &WaitKey) -> usize {
        log_panel::snapshot_in(key).entries.len()
    }

    fn key(host: &MockHost) -> WaitKey {
        WaitKey::of_ctx(&host.invocation())
    }

    /// Seed a follower exactly as `capture-open-log` leaves one: whole read into
    /// the panel, then `remember` + `arm`.
    fn open(host: &MockHost, path: &str, text: &str) -> WaitKey {
        let key = key(host);
        log_panel::set_log_text_in(&key, text);
        remember(&key, path, text);
        arm(&key);
        key
    }

    #[test]
    fn opening_arms_a_beat_the_host_holds() {
        let (host, _guard) = host();
        host.add_file("/project/app.log", LOG);
        let key = open(&host, "/project/app.log", LOG);
        assert_eq!(
            host.timers().get(TIMER_ID),
            Some(&FOLLOW_MS),
            "opening a briefly-lived follow did not arm the host beat"
        );
        assert!(lock_followers().contains_key(&key));
    }

    #[test]
    fn a_beat_appends_only_the_lines_that_grew() {
        let (host, _guard) = host();
        host.add_file("/project/app.log", LOG);
        let key = open(&host, "/project/app.log", LOG);
        assert_eq!(entries(&key), 2, "the premise: two rows are showing");

        // The application appends one more statement.
        let grown = format!(
            "{LOG}Preparing: UPDATE user SET name = ? WHERE id = ?\nParameters: 3(String), 4(Long)\n"
        );
        host.add_file("/project/app.log", &grown);
        let event = host.fire_timer(TIMER_ID).expect("the beat is pending");
        let openidea_plugin::Event::Timer(id) = event else {
            panic!("fire_timer returned {event:?}");
        };
        assert!(on_timer(&host.invocation(), &id), "the beat is ours");

        assert_eq!(
            entries(&key),
            3,
            "the two old rows are still there and the new one joined them"
        );
        assert!(
            host.timers().contains_key(TIMER_ID),
            "the beat re-armed for the next rhythm"
        );
        // The push is what the page repaints from; no page timer exists.
        assert!(
            host.view_messages()
                .iter()
                .any(|(view, _)| view == log_panel::VIEW_ID),
            "the beat pushed the panel"
        );
    }

    #[test]
    fn a_beat_on_an_unchanged_file_appends_nothing_but_keeps_the_beat() {
        let (host, _guard) = host();
        host.add_file("/project/app.log", LOG);
        let key = open(&host, "/project/app.log", LOG);
        let pushed_before = host.view_messages().len();

        let event = host.fire_timer(TIMER_ID).expect("pending");
        let openidea_plugin::Event::Timer(id) = event else {
            panic!("fire_timer returned {event:?}");
        };
        assert!(on_timer(&host.invocation(), &id));

        assert_eq!(entries(&key), 2, "nothing was appended");
        assert_eq!(
            host.view_messages().len(),
            pushed_before,
            "an unchanged beat must not push a frame every second"
        );
        assert!(
            host.timers().contains_key(TIMER_ID),
            "the beat stays armed so a later append is still caught"
        );
    }

    #[test]
    fn a_rotated_file_is_read_whole_again() {
        // Rotation: the offset is past EOF, so `advance` says `reset` and the
        // whole new text replaces the panel instead of appending onto the old
        // rows — the "轮转→整读" branch.
        let (host, _guard) = host();
        host.add_file("/project/app.log", LOG);
        let key = open(&host, "/project/app.log", LOG);
        assert_eq!(entries(&key), 2);

        host.add_file(
            "/project/app.log",
            "Preparing: SELECT 1\nParameters: 9(Long)\n",
        );
        let event = host.fire_timer(TIMER_ID).expect("pending");
        let openidea_plugin::Event::Timer(id) = event else {
            panic!("fire_timer returned {event:?}");
        };
        assert!(on_timer(&host.invocation(), &id));

        assert_eq!(
            entries(&key),
            1,
            "the shrunken file was read whole (one row), not appended (which would be three)"
        );
        // And the beat keeps following the rotated file.
        assert!(host.timers().contains_key(TIMER_ID));
        let grown_again =
            "Preparing: SELECT 1\nParameters: 9(Long)\nPreparing: SELECT 2\nParameters: 8(Long)\n";
        host.add_file("/project/app.log", grown_again);
        let event = host.fire_timer(TIMER_ID).expect("pending");
        let openidea_plugin::Event::Timer(id) = event else {
            panic!("fire_timer returned {event:?}");
        };
        assert!(on_timer(&host.invocation(), &id));
        assert_eq!(entries(&key), 2, "the fresh tail is caught after the reset");
    }

    #[test]
    fn stopping_the_capture_cancels_the_follow_beat() {
        // `capture-stop` ends the session, so it must take the beat with it — a
        // follow left armed would re-read the file after the user stopped.
        let (host, _guard) = host();
        host.add_file("/project/app.log", LOG);
        open(&host, "/project/app.log", LOG);
        assert!(host.timers().contains_key(TIMER_ID), "a beat is pending");

        stop(&host.invocation());
        assert!(
            host.timers().is_empty(),
            "the stop left a follow beat armed: {:?}",
            host.timers()
        );
        assert!(!has_any(), "the follow table kept the stopped entry");
    }

    #[test]
    fn a_beat_delivered_after_the_stop_dials_nothing() {
        let (host, _guard) = host();
        host.add_file("/project/app.log", LOG);
        open(&host, "/project/app.log", LOG);
        stop(&host.invocation());
        // A beat that was already in flight when the stop landed: the host
        // removes it, but answer the handler directly to prove it is inert.
        let event = host.fire_timer(TIMER_ID);
        assert!(event.is_none(), "the stop already removed the pending beat");
        assert!(on_timer(&host.invocation(), TIMER_ID), "still ours");
        assert!(host.timers().is_empty(), "a stale beat re-armed itself");
    }

    #[test]
    fn ensure_armed_re_arms_a_beat_that_died_with_its_window() {
        let (host, _guard) = host();
        host.add_file("/project/app.log", LOG);
        open(&host, "/project/app.log", LOG);
        // The beat dies with a webview reload: consume the pending timer without
        // running the handler, so `armed` stays set.
        let _ = host.fire_timer(TIMER_ID).expect("armed");
        assert!(!host.timers().contains_key(TIMER_ID), "the beat is gone");
        // Backdate the arm past the grace so the staleness check fires.
        if let Some(entry) = lock_followers().get_mut(&key(&host)) {
            entry.armed_at_ms = 0;
        }
        ensure_armed(&host.invocation());
        assert!(
            host.timers().contains_key(TIMER_ID),
            "a beat that died with its window was never re-armed: {:?}",
            host.timers()
        );
    }

    #[test]
    fn a_foreign_timer_id_is_not_ours() {
        let (host, _guard) = host();
        assert!(!on_timer(
            &host.invocation(),
            crate::capture::retry::TIMER_ID
        ));
        assert!(!on_timer(&host.invocation(), "something.else"));
        assert!(host.timers().is_empty());
    }
}
