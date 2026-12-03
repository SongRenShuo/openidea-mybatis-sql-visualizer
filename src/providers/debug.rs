//! Debug timing (`debug.timing`, default off).
//!
//! Cold-start preview icons sometimes do not appear and then show up by
//! themselves. The host calls a plugin provider on a 50 ms soft / 500 ms hard
//! budget and has logged `timed out after 500ms` (a crash-and-restart that also
//! drops the in-flight request). To tell *which* of the two failure shapes it
//! is, this module records, only when the switch is on:
//!
//! - `kind=gutter` — one line per `gutter_actions` call, carried `memo=hit`
//!   or `memo=miss` and the call's own `ms`, so "entered late" is separated
//!   from "finished fast but the result was dropped";
//! - `kind=index` — one line per `documentIndexers` call, so a provider request
//!   that lands inside an index burst is visible beside it;
//! - `boot` — one line at activation carrying the process's unix epoch in ms,
//!   the reference point for "how long after startup did the request enter".
//!
//! The switch changes no behaviour and writes nothing but these lines. When it
//! is off, callers check [`enabled`] first and do neither the timing read nor
//! any string formatting, so the hot path pays one settings lookup and nothing
//! more.

use openidea_plugin::{LogLevel, host};

/// The switch (`debug.timing`), default off.
pub const TIMING_SETTING: &str = "debug.timing";

/// The fixed prefix every line starts with, so `grep '[mpsv-timing]'` finds
/// them all and nothing else.
pub const PREFIX: &str = "[mpsv-timing]";

/// True when timing logs are enabled.
///
/// Callers read this **once** at function entry, before any formatting, so the
/// disabled path allocates no string and writes no log line.
pub fn enabled() -> bool {
    super::setting_on(TIMING_SETTING)
}

/// Writes one `[mpsv-timing] <msg>` line at `Warn` level.
///
/// Callers reach this only after [`enabled`] returned true; keeping the level
/// and the prefix here is what makes the output a single greppable shape.
///
/// `Warn`, not `Info`, because the host log file keeps `WARN` and above —
/// an `Info` line written by a plugin never reaches `openidea.<date>.log`
/// (measured 2026-12-03: the capture module's `Warn` lines are there, no
/// `Info` line from a plugin is). The switch is off by default, so this
/// level costs nothing until a reader turns it on.
pub fn log(msg: &str) {
    host::log(LogLevel::Warn, &format!("{PREFIX} {msg}"));
}

/// The current wall-clock time in unix milliseconds, `0` if the clock is before
/// the epoch (which cannot happen on a real host, but a plain `unwrap` would
/// turn an exotic clock into a panic in the debug line itself).
pub fn epoch_ms() -> u128 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|elapsed| elapsed.as_millis())
        .unwrap_or(0)
}
