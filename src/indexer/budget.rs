//! The document indexer's per-call slice (`让路`).
//!
//! The plugin is a single-threaded wasm component: a provider call
//! (`gutter-actions`, `hover`, `definition`) and a `documentIndexers` call never
//! overlap, they queue. The host gives a provider a 50 ms soft budget (the
//! result is dropped) and a 500 ms hard one (the plugin is killed and
//! restarted), so every millisecond an index call holds the thread is a
//! millisecond a provider cannot answer in. Measured on the demo project
//! (2026-12-03, §六 of `docs/开发计划/20261203-1620-T-冷启动gutter图标延迟-开发计划.md`):
//! 5,649 index calls in 102 s occupied the thread for 22.4 s, a gutter request
//! that landed in one of those pulses answered in 31–109 ms, and past 50 ms the
//! host drops the result — the missing icon.
//!
//! ## What one call is made of, and what can move
//!
//! | part | can it be postponed? |
//! | --- | --- |
//! | graph facts + [`Edges`](openidea_plugin::indexing::Edges) for this document | **no.** The host stores what this call returns and never asks for the same document again: a partial `Edges` would lose that file's markers and definitions for good |
//! | the location indexes ([`java_methods`](super::java_methods), [`xml_statements`](super::xml_statements)) | **yes.** They are process-internal, read on demand, and every later call can add the next piece |
//!
//! So only the second part is sliced. A document's locations are entered in
//! pieces of at most [`slice_limit`] entries per call, and the piece that did
//! not fit is kept in [`postpone`]'s queue and continued by a later call — the
//! index ends up identical, only spread over several calls instead of one long
//! pass (measured: the location half is 51 % of the index time and holds the
//! whole tail — a 30 KB method-dense generated class cost 8.9 ms of it, against
//! a 2.4 ms maximum for the graph half).
//!
//! ## The boot window
//!
//! For the first [`BOOT_WINDOW`] after the first index call the slice is a
//! quarter of the steady one ([`SLICE_BOOT`] against [`SLICE_STEADY`]). That is
//! the window in which the user opens files and expects the gutter icon on the
//! file in front of them, so that window belongs to the providers: the index
//! takes a narrower slice and finishes the rest afterwards, out of the queue.
//!
//! ## What this cannot do
//!
//! Work is conserved: postponing does not delete it, and the *hardest* single
//! piece is still a piece. The graph half is never sliced, so one call is at
//! least one document's graph pass (measured maximum 2.4 ms native); a document
//! whose facts need the recursive scan ([`java_facts_cover_file`] says no) is
//! entered in one indivisible pass for the same reason the graph half is. Both
//! are bounded by the host's own 2 MiB document cap.

use std::collections::VecDeque;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, MutexGuard};
use std::time::{Duration, Instant};

use super::Facts;

/// Locations one call enters once the boot window is over.
pub(crate) const SLICE_STEADY: usize = 192;
/// Locations one call enters during the boot window: the editor's providers own
/// that window.
pub(crate) const SLICE_BOOT: usize = 48;
/// The granularity of the wall-clock check inside one slice. A machine slower
/// than the one these numbers came from stops after this many entries instead of
/// overshooting the whole slice; on the measured machine it never fires.
pub(crate) const CHUNK: usize = 16;
/// Wall clock one call may spend entering postponed locations.
const SLICE_MS: f64 = 8.0;
/// How long after the first index call the indexer keeps giving way.
const BOOT_WINDOW: Duration = Duration::from_secs(30);
/// Postponed documents kept at most. Past it a document is entered in the call
/// that handed it in (bounded by nothing but the document), because dropping the
/// piece would leave that file out of the location index for good.
const MAX_PENDING: usize = 256;
/// Postponed source text kept at most (the queue keeps the parsed facts, this is
/// the size of the document they came from).
const MAX_PENDING_BYTES: usize = 8 * 1024 * 1024;

/// The rest of one document's location index work, waiting for a later call.
pub(crate) struct Pending {
    pub path: String,
    /// The facts the document graph already parsed: entering locations from them
    /// costs no second parse.
    pub facts: Facts,
    /// The document's size, for the queue's byte cap and the cost counters.
    pub text_len: usize,
    /// How many locations were entered already. `0` means the next call replaces
    /// whatever the path contributed before, exactly like a first index.
    pub entered: usize,
}

/// The postponed work and its counters.
struct State {
    boot: Option<Instant>,
    pending: VecDeque<Pending>,
    pending_bytes: usize,
}

static STATE: Mutex<State> = Mutex::new(State {
    boot: None,
    pending: VecDeque::new(),
    pending_bytes: 0,
});

/// Documents whose locations were postponed at least once (cumulative).
static DEFERRED: AtomicU64 = AtomicU64::new(0);
/// Documents whose location index work was completed out of the queue.
static RESUMED: AtomicU64 = AtomicU64::new(0);

fn state() -> MutexGuard<'static, State> {
    STATE
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// True during the boot window: the indexer is giving way to the providers.
///
/// The window starts at the first index call, not at activation: that first call
/// is what puts the indexer on the thread, and it is the burst it starts that
/// starves the providers.
pub(crate) fn booting() -> bool {
    state()
        .boot
        .is_some_and(|boot| boot.elapsed() < BOOT_WINDOW)
}

/// How many locations this call may enter.
pub(crate) fn slice_limit() -> usize {
    if booting() { SLICE_BOOT } else { SLICE_STEADY }
}

/// Marks the first index call of this process (or of the run since the last
/// [`reset`]).
pub(crate) fn mark_boot() {
    let mut state = state();
    if state.boot.is_none() {
        state.boot = Some(Instant::now());
    }
}

/// The wall-clock point one call's location work must stop at.
pub(crate) fn slice_deadline() -> Instant {
    Instant::now() + Duration::from_secs_f64(SLICE_MS / 1000.0)
}

/// Keeps the rest of a document's locations for a later call.
///
/// Answers `Err(pending)` when the queue is full: the caller then has to finish
/// the document itself, because a half-entered document would silently lose jump
/// targets.
pub(crate) fn postpone(pending: Pending) -> Result<(), Pending> {
    let mut state = state();
    // A document the host re-sends supersedes its earlier postponed copy: the
    // newer facts describe the text on disk now.
    if let Some(index) = state.pending.iter().position(|q| q.path == pending.path) {
        let old = state.pending.remove(index).expect("the index just matched");
        state.pending_bytes = state.pending_bytes.saturating_sub(old.text_len);
    }
    if state.pending.len() >= MAX_PENDING
        || state.pending_bytes.saturating_add(pending.text_len) > MAX_PENDING_BYTES
    {
        return Err(pending);
    }
    state.pending_bytes += pending.text_len;
    state.pending.push_back(pending);
    DEFERRED.fetch_add(1, Ordering::Relaxed);
    Ok(())
}

/// The oldest postponed document, for this call to continue.
pub(crate) fn pop_pending() -> Option<Pending> {
    let mut state = state();
    let pending = state.pending.pop_front()?;
    state.pending_bytes = state.pending_bytes.saturating_sub(pending.text_len);
    Some(pending)
}

/// Puts a partially entered document back at the front of the queue.
///
/// The piece that was entered already is not redone, so this cannot loop: every
/// call moves the document at least [`CHUNK`] entries further. `Err(pending)`
/// means the queue has no room (another document took the slot in between).
pub(crate) fn requeue(pending: Pending) -> Result<(), Pending> {
    let mut state = state();
    if state.pending.len() >= MAX_PENDING
        || state.pending_bytes.saturating_add(pending.text_len) > MAX_PENDING_BYTES
    {
        return Err(pending);
    }
    state.pending_bytes += pending.text_len;
    state.pending.push_front(pending);
    Ok(())
}

/// One postponed document was entered completely.
pub(crate) fn note_resumed() {
    RESUMED.fetch_add(1, Ordering::Relaxed);
}

/// How many documents are waiting for a later call.
pub(crate) fn pending_len() -> usize {
    state().pending.len()
}

/// What the pacing has done so far.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct PacingStats {
    /// Documents whose location work was postponed at least once.
    pub deferred_documents: u64,
    /// Documents whose location work was completed out of the queue.
    pub resumed_documents: u64,
    /// Documents still waiting for a later call.
    pub pending_documents: usize,
    /// True while the indexer takes the boot window's narrower slice.
    pub booting: bool,
}

/// The pacing counters, for `index-stats`.
pub(crate) fn stats() -> PacingStats {
    let pending = pending_len();
    PacingStats {
        deferred_documents: DEFERRED.load(Ordering::Relaxed),
        resumed_documents: RESUMED.load(Ordering::Relaxed),
        pending_documents: pending,
        booting: booting(),
    }
}

/// Forgets the postponed work and the boot clock (`clear_indexes`).
pub(crate) fn reset() {
    let mut state = state();
    state.boot = None;
    state.pending.clear();
    state.pending_bytes = 0;
    DEFERRED.store(0, Ordering::Relaxed);
    RESUMED.store(0, Ordering::Relaxed);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::indexer::index_java;

    fn facts(path: &str, methods: usize) -> Facts {
        let mut text = String::from("package p;\npublic interface BigMapper {\n");
        for index in 0..methods {
            text.push_str(&format!("  int method{index}(Long id);\n"));
        }
        text.push_str("}\n");
        Facts::Java(index_java(path, &text))
    }

    #[test]
    fn the_queue_keeps_the_oldest_first_and_resumes_where_it_stopped() {
        let _guard = crate::views::test_state_lock();
        reset();
        mark_boot();
        assert!(
            postpone(Pending {
                path: "/p/A.java".into(),
                facts: facts("/p/A.java", 3),
                text_len: 100,
                entered: 0,
            })
            .is_ok()
        );
        assert!(
            postpone(Pending {
                path: "/p/B.java".into(),
                facts: facts("/p/B.java", 3),
                text_len: 100,
                entered: 0,
            })
            .is_ok()
        );
        assert_eq!(pending_len(), 2);
        let mut first = pop_pending().expect("the oldest");
        assert_eq!(first.path, "/p/A.java");
        first.entered = 2;
        assert!(requeue(first).is_ok());
        let again = pop_pending().expect("back at the front");
        assert_eq!(again.path, "/p/A.java");
        assert_eq!(again.entered, 2, "the entered piece is not redone");
        assert_eq!(pop_pending().map(|p| p.path), Some("/p/B.java".to_string()));
        assert_eq!(pending_len(), 0);
        reset();
    }

    #[test]
    fn a_re_sent_document_replaces_its_postponed_copy() {
        let _guard = crate::views::test_state_lock();
        reset();
        assert!(
            postpone(Pending {
                path: "/p/A.java".into(),
                facts: facts("/p/A.java", 3),
                text_len: 100,
                entered: 4,
            })
            .is_ok()
        );
        assert!(
            postpone(Pending {
                path: "/p/A.java".into(),
                facts: facts("/p/A.java", 3),
                text_len: 120,
                entered: 0,
            })
            .is_ok()
        );
        assert_eq!(pending_len(), 1, "one entry per path");
        let queued = pop_pending().expect("the newer copy");
        assert_eq!(queued.text_len, 120);
        assert_eq!(queued.entered, 0, "the newer copy starts over");
        reset();
    }

    #[test]
    fn the_byte_cap_refuses_instead_of_growing_without_bound() {
        let _guard = crate::views::test_state_lock();
        reset();
        let mut refused = false;
        for index in 0..(MAX_PENDING + 4) {
            let path = format!("/p/F{index}.java");
            let queued = postpone(Pending {
                path: path.clone(),
                facts: facts(&path, 2),
                text_len: 64,
                entered: 0,
            });
            if queued.is_err() {
                refused = true;
                break;
            }
        }
        assert!(refused, "the queue has a ceiling");
        assert!(
            pending_len() <= MAX_PENDING,
            "never more than the cap: {}",
            pending_len()
        );
        reset();
    }

    #[test]
    fn the_boot_window_narrows_the_slice_and_reset_reopens_it() {
        let _guard = crate::views::test_state_lock();
        reset();
        assert!(!booting(), "no index call yet: nothing to give way to");
        assert_eq!(slice_limit(), SLICE_STEADY);
        mark_boot();
        assert!(booting());
        assert_eq!(slice_limit(), SLICE_BOOT);
        assert!(SLICE_BOOT < SLICE_STEADY);
        reset();
        assert!(!booting());
        assert_eq!(slice_limit(), SLICE_STEADY);
    }

    #[test]
    fn the_stats_count_what_was_postponed_and_resumed() {
        let _guard = crate::views::test_state_lock();
        reset();
        assert!(
            postpone(Pending {
                path: "/p/A.java".into(),
                facts: facts("/p/A.java", 3),
                text_len: 100,
                entered: 0,
            })
            .is_ok()
        );
        note_resumed();
        let stats = stats();
        assert_eq!(stats.deferred_documents, 1);
        assert_eq!(stats.resumed_documents, 1);
        assert_eq!(stats.pending_documents, 1);
        reset();
        assert_eq!(stats_now(), PacingStats::default());
    }

    fn stats_now() -> PacingStats {
        let mut stats = stats();
        stats.booting = false;
        stats
    }
}
