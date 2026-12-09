//! View panels and their data assembly (T2-1~T2-2).
//!
//! Lane L5 owns this directory; see `docs/TASKS.md` P2.

pub mod badge;
pub mod crud;
pub mod icons;
pub mod log_panel;
pub mod workbench;

/// Serialises the tests of every process-wide store: the panel row stores, the
/// workbench model **and** the two indexes in [`crate::indexer`]. All of them are
/// `static`, so a test in `commands` (loading a log, indexing a file, opening the
/// workbench) would otherwise be observed by a parallel test in `views` or
/// `indexer`.
///
/// One lock for all of them, not one each: two locks invite a lock-order
/// inversion (a command indexes and then pushes, a poll pushes and then
/// indexes), and the deadlock would be worse than the race it replaced.
///
/// The returned guard also records that this thread holds the lock, which
/// [`assert_state_lock_held`] checks from the places that cannot be made safe by
/// convention alone: [`log_panel::push_state`], and the indexer's `clear_indexes`
/// / `index_source` / `index_prepared`. Every push consumes the workbench's
/// one-shot `replace_input` flag (`mem::take`), so a test that pushes without the
/// lock silently eats another test's flag — three separate CI failures came from
/// exactly that, and none of them reproduced locally. The indexer's version is the
/// same story one level down: two `clear_indexes` interleaved with a lookup made
/// `index_stats` report `java 0 files` and `mapper_goto` lose its mapper.
///
/// **Reentrant per thread**: a test that already holds the lock (say
/// `test_host()` took it) and then reaches a helper that takes it again gets a
/// guard that holds nothing and only bumps the depth. `std::sync::Mutex` is not
/// reentrant, so without this a nested take would deadlock instead of failing.
#[cfg(test)]
pub(crate) fn test_state_lock() -> StateLockGuard {
    static LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
    if HOLDING.with(|depth| depth.get()) > 0 {
        HOLDING.with(|depth| depth.set(depth.get() + 1));
        return StateLockGuard { _inner: None };
    }
    let inner = LOCK.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    HOLDING.with(|depth| depth.set(depth.get() + 1));
    StateLockGuard {
        _inner: Some(inner),
    }
}

#[cfg(test)]
thread_local! {
    /// How many [`StateLockGuard`]s this thread holds. A count, not a flag,
    /// because `test_guard()` hands the same lock out and a test may wrap a
    /// helper that takes it again (which [`test_state_lock`] turns into a no-op
    /// take rather than a deadlock).
    static HOLDING: std::cell::Cell<u32> = const { std::cell::Cell::new(0) };
}

/// The test lock's guard. Wraps the `MutexGuard` so dropping it also clears the
/// thread-local depth. The inner guard is only there to hold the lock; nothing
/// reads it, hence the underscore. `None` means this thread already held the
/// lock (nested take): the depth still has to come back down on drop.
#[cfg(test)]
pub(crate) struct StateLockGuard {
    _inner: Option<std::sync::MutexGuard<'static, ()>>,
}

#[cfg(test)]
impl Drop for StateLockGuard {
    fn drop(&mut self) {
        HOLDING.with(|depth| depth.set(depth.get().saturating_sub(1)));
    }
}

/// Panics when the caller does not hold [`test_state_lock`]. Test-only, and
/// deliberately a panic rather than a warning: the failures it guards against
/// (a push stealing another test's one-shot flag, an index cleared between
/// another test's index and its lookup) are otherwise rare, order-dependent reds
/// that only show up on CI.
#[cfg(test)]
pub(crate) fn assert_state_lock_held(what: &str) {
    HOLDING.with(|depth| {
        assert!(
            depth.get() > 0,
            "{what} touches a process-wide store (panel rows, workbench model, \
             Java/XML index) without views::test_state_lock(); take the lock or \
             it will race another test"
        );
    });
}
