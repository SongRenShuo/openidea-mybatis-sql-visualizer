//! The heap water-mark and the one budget every process-wide store shares.
//!
//! The host gives one plugin instance 256 MiB of linear memory and turns a
//! failed `memory.grow` into a trap (`StoreLimitsBuilder::memory_size` +
//! `.trap_on_grow_failure(true)` in `crates/ide-plugin/src/runtime.rs`), so an
//! allocation that lands one page over the ceiling does not fail — it kills the
//! instance and every `static` in it. The analysis and the plan are in
//! `docs/开发计划/20261208-1230-T-插件内存超限崩溃-开发计划.md`.
//!
//! Two facts shape everything here:
//!
//! * **wasm linear memory never shrinks.** Freeing a buffer returns it to the
//!   allocator, not to the host, so what matters is the *peak*, not the live
//!   set at any moment.
//! * **a trap is not catchable.** Nothing in the plugin can recover from it;
//!   the only defence is to stay off the ceiling, which is what [`BUDGET`] and
//!   [`admit`] are for.
//!
//! Nothing else in the crate may hard-code 256 MiB: a store asks this module
//! for its share, so the numbers can move in one place.

use std::sync::atomic::{AtomicUsize, Ordering};

/// The host's per-instance ceiling: `StoreLimitsBuilder::memory_size` in the
/// platform runtime. A plugin cannot raise it.
pub const HOST_LIMIT: usize = 256 * 1024 * 1024;

/// What this plugin's own stores may keep live, summed over every store.
///
/// The remaining [`HEADROOM`] is what the host boundary and one operation's
/// temporaries need: a document handed in (up to 2 MiB), a log file read whole,
/// one panel snapshot's serialisation, and the allocator's slack.
pub const BUDGET: usize = 160 * 1024 * 1024;

/// Kept free below [`HOST_LIMIT`] for everything [`BUDGET`] does not account
/// for. Never spend this on a durable store.
pub const HEADROOM: usize = HOST_LIMIT - BUDGET;

/// How much room one [`admit`] must leave untouched beyond the request itself.
///
/// A read is not the only allocation it causes: parsing builds its own copy,
/// rendering builds another, and the panel keeps what it parsed. 32 MiB is the
/// reserve the plan settled on for "one more operation can still finish".
pub const ADMIT_RESERVE: usize = 32 * 1024 * 1024;

/// One wasm page. `memory.size` counts pages, not bytes.
pub const PAGE: usize = 64 * 1024;

/// The heap the instance holds right now, in bytes.
///
/// Zero off wasm: the native test binaries have no linear memory, and a test
/// that asserted on this would be asserting on the test runner's allocator.
#[cfg(target_arch = "wasm32")]
pub fn heap_bytes() -> usize {
    core::arch::wasm32::memory_size::<0>() * PAGE
}

/// [`heap_bytes`] off wasm.
#[cfg(not(target_arch = "wasm32"))]
pub fn heap_bytes() -> usize {
    0
}

/// The highest [`heap_bytes`] seen since the instance started.
static PEAK: AtomicUsize = AtomicUsize::new(0);

/// Samples the heap and lifts the peak when it grew. Answers the sample.
///
/// Called from the few boundaries the plan names (index call, panel push,
/// capture append, command return), never per allocation: `memory.size` is
/// cheap but a log line per call is not.
pub fn sample() -> usize {
    let now = heap_bytes();
    if now > 0 {
        PEAK.fetch_max(now, Ordering::Relaxed);
    }
    now
}

/// The highest heap seen, in bytes (0 when nothing has been sampled off wasm).
pub fn peak_bytes() -> usize {
    PEAK.load(Ordering::Relaxed)
}

/// [`peak_bytes`] folded into the current reading, as a pair for one log line.
pub fn reading() -> (usize, usize) {
    (sample(), peak_bytes())
}

/// Whether `bytes` more may be taken without eating [`ADMIT_RESERVE`].
///
/// `false` means the caller must refuse the operation with a message that says
/// why, not that it should try and hope: a failed grow is a trap, and a trap
/// costs the user every index and the panel buffer.
pub fn admit(bytes: usize) -> bool {
    let now = heap_bytes();
    // Off wasm there is no ceiling to respect; the callers' own limits still
    // apply, so answering `true` keeps the native tests on the same code path.
    if now == 0 {
        return true;
    }
    now.saturating_add(bytes).saturating_add(ADMIT_RESERVE) <= HOST_LIMIT
}

/// Bytes as MiB, for the log lines and `index-stats`.
pub fn mib(bytes: usize) -> f64 {
    bytes as f64 / (1024.0 * 1024.0)
}

/// `heap 12.3 MiB peak 45.6 MiB`, the one shape every caller logs.
pub fn reading_text() -> String {
    let (now, peak) = reading();
    format!("heap {:.1} MiB peak {:.1} MiB", mib(now), mib(peak))
}

/// Forgets the peak (tests only: one process runs many cases).
#[cfg(test)]
pub fn reset_peak() {
    PEAK.store(0, Ordering::Relaxed);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_budget_leaves_room_for_the_host_and_one_more_operation() {
        // Compile-time, not a runtime check: these relations are constants, so a
        // bad edit has to fail the build rather than one test (and a plain
        // `assert!` on constants is what `clippy::assertions_on_constants` bans).
        // The plugin must not own the whole heap.
        const { assert!(BUDGET < HOST_LIMIT) };
        assert_eq!(BUDGET + HEADROOM, HOST_LIMIT);
        // The reserve has to fit inside the headroom.
        const { assert!(HEADROOM >= ADMIT_RESERVE) };
    }

    #[test]
    fn a_page_is_the_wasm_granularity() {
        assert_eq!(PAGE, 0x10000);
        assert_eq!(
            HOST_LIMIT % PAGE,
            0,
            "the ceiling is a whole number of pages"
        );
    }

    #[test]
    fn off_wasm_nothing_is_refused_and_nothing_is_measured() {
        // These run on the native target, where `heap_bytes` answers 0: the
        // admission gate must stay open so a test exercises the caller's own
        // limits rather than this module's.
        assert_eq!(heap_bytes(), 0);
        assert!(admit(usize::MAX / 2));
        reset_peak();
        assert_eq!(peak_bytes(), 0);
        assert_eq!(sample(), 0);
    }

    #[test]
    fn the_peak_text_is_the_shape_the_logs_use() {
        reset_peak();
        assert_eq!(reading_text(), "heap 0.0 MiB peak 0.0 MiB");
        assert_eq!(mib(HOST_LIMIT), 256.0);
    }
}
