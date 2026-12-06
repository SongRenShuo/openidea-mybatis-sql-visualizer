//! The retry guard the two `host::subscribe` callers share.
//!
//! `run-output` ([`crate::capture::run_output`]) and `project-tree-expanded`
//! ([`crate::indexer::tree`]) are both subscribed once per plugin instance, and
//! both can be refused: a grant the user has not ticked, or a host too old to
//! know the kind. A refusal is not something to report and forget — asked again
//! on every call it becomes one subscription attempt *and* one log line per
//! call, and [`Plugin::handle_events`](crate::Main::handle_events) is called once
//! per event batch, so "per call" can mean "per batch".
//!
//! This module is the one place that decides the three things both guards must
//! agree on:
//!
//! - how long a refusal buys before the next try ([`RETRY_BACKOFF_MS`] /
//!   [`backoff_ms`]);
//! - when a try is due ([`due`] / [`Retry::due`]);
//! - when a repeated refusal stops being news ([`Retry::refuse`]).
//!
//! The state itself ([`Retry`]) lives in each module's own slot, because what
//! the two have in common ends at the pacing: `run_output` also keeps a
//! panel-visible [`State`](crate::capture::run_output::State) and a detail
//! string, and `indexer::tree` keeps a one-shot `subscribed` flag. Only the
//! ladder and the dedupe are shared.

use openidea_plugin::LogLevel;

/// How long to wait before trying again after the 1st, 2nd, 3rd … consecutive
/// refusal of one subscription. The last tier repeats, so a host that keeps
/// saying no is asked at most once every 2 minutes.
pub const RETRY_BACKOFF_MS: [u64; 3] = [5_000, 30_000, 120_000];

/// The wait owed after `failures` consecutive refusals.
///
/// `failures` is the count *before* the refusal being recorded, so the first
/// refusal waits `RETRY_BACKOFF_MS[0]` and the count saturates at the last tier
/// instead of growing an unbounded wait.
pub fn backoff_ms(failures: u32) -> u64 {
    let tier = failures.min(RETRY_BACKOFF_MS.len() as u32 - 1) as usize;
    RETRY_BACKOFF_MS[tier]
}

/// Whether a try is due at `now`: nothing is pending, or its moment has passed.
pub fn due(retry_at: Option<u64>, now: u64) -> bool {
    !matches!(retry_at, Some(at) if at > now)
}

/// What one refusal cost.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Refusal {
    /// The level the log line deserves: `Warn` for a reason not reported yet,
    /// `Debug` for one that has been.
    pub level: LogLevel,
    /// Whether this is the reason [`Retry::reported`] already names, so the
    /// caller can word the line as a repeat.
    pub repeated: bool,
}

/// One subscription's refusals: how many in a row, when the next try is
/// allowed, and the reason already reported at `Warn`.
#[derive(Debug, Default)]
pub struct Retry {
    failures: u32,
    retry_at: Option<u64>,
    reported: Option<String>,
}

impl Retry {
    /// Nothing refused yet.
    pub fn new() -> Self {
        Self::default()
    }

    /// Consecutive refusals so far.
    pub fn failures(&self) -> u32 {
        self.failures
    }

    /// The moment another try is allowed; `None` when none is pending.
    pub fn retry_at(&self) -> Option<u64> {
        self.retry_at
    }

    /// The reason already reported at `Warn`, if any.
    pub fn reported(&self) -> Option<&str> {
        self.reported.as_deref()
    }

    /// Whether a try is due at `now`.
    pub fn due(&self, now: u64) -> bool {
        due(self.retry_at, now)
    }

    /// Drops the pending wait but keeps the reason already reported.
    ///
    /// This is what a grant arriving means: an activation whose capability
    /// snapshot carries the grant makes a try due at once, and if that try is
    /// refused for the same reason, it is still the same news.
    pub fn settle(&mut self) {
        self.failures = 0;
        self.retry_at = None;
    }

    /// Forgets everything: the subscription landed, so a later refusal is a
    /// fresh ladder starting at the first tier and a fresh `Warn`.
    pub fn succeeded(&mut self) {
        self.settle();
        self.reported = None;
    }

    /// Records one refusal at `now`, paces the next try and answers what its log
    /// line deserves.
    pub fn refuse(&mut self, reason: &str, now: u64) -> Refusal {
        self.retry_at = Some(now.saturating_add(backoff_ms(self.failures)));
        self.failures = self.failures.saturating_add(1);
        let repeated = self.reported.as_deref() == Some(reason);
        if !repeated {
            self.reported = Some(reason.to_owned());
        }
        Refusal {
            level: if repeated {
                LogLevel::Debug
            } else {
                LogLevel::Warn
            },
            repeated,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_ladder_rises_then_caps() {
        assert_eq!(backoff_ms(0), 5_000);
        assert_eq!(backoff_ms(1), 30_000);
        assert_eq!(backoff_ms(2), 120_000);
        assert_eq!(backoff_ms(3), 120_000, "the last tier repeats");
        assert_eq!(backoff_ms(u32::MAX), 120_000, "and never grows past it");
    }

    #[test]
    fn a_try_is_due_when_nothing_is_pending_or_its_moment_passed() {
        assert!(due(None, 1_000), "no refusal is pending");
        assert!(!due(Some(1_001), 1_000), "one millisecond short");
        assert!(due(Some(1_000), 1_000), "the moment itself is due");
        assert!(due(Some(999), 1_000));
    }

    #[test]
    fn each_refusal_waits_its_tier_and_the_count_saturates() {
        let mut retry = Retry::new();
        assert_eq!(retry.refuse("denied", 10_000).level, LogLevel::Warn);
        assert_eq!(retry.failures(), 1);
        assert_eq!(retry.retry_at(), Some(15_000));

        assert_eq!(retry.refuse("denied", 15_000).level, LogLevel::Debug);
        assert_eq!(retry.retry_at(), Some(45_000), "the 2nd tier: 30 s");

        assert_eq!(retry.refuse("denied", 45_000).level, LogLevel::Debug);
        assert_eq!(retry.retry_at(), Some(165_000), "the 3rd tier: 2 min");

        assert_eq!(retry.refuse("denied", 165_000).level, LogLevel::Debug);
        assert_eq!(retry.failures(), 4);
        assert_eq!(retry.retry_at(), Some(285_000), "the cap holds");
    }

    #[test]
    fn only_a_new_reason_is_news() {
        let mut retry = Retry::new();
        assert_eq!(retry.refuse("denied", 0).level, LogLevel::Warn);
        let again = retry.refuse("denied", 0);
        assert_eq!(again.level, LogLevel::Debug);
        assert!(again.repeated);
        assert_eq!(retry.reported(), Some("denied"));

        let other = retry.refuse("unknown kind", 0);
        assert_eq!(other.level, LogLevel::Warn, "a new reason is a new line");
        assert!(!other.repeated);
        assert_eq!(retry.reported(), Some("unknown kind"));
        assert_eq!(retry.refuse("unknown kind", 0).level, LogLevel::Debug);
    }

    #[test]
    fn settle_keeps_the_reason_and_success_forgets_it() {
        let mut retry = Retry::new();
        retry.refuse("denied", 0);
        retry.settle();
        assert_eq!(retry.failures(), 0);
        assert_eq!(retry.retry_at(), None, "a try is due again");
        assert!(retry.due(0));
        assert_eq!(
            retry.reported(),
            Some("denied"),
            "the line was already said, so the same refusal is a repeat"
        );

        retry.refuse("denied", 0);
        retry.succeeded();
        assert_eq!(retry.failures(), 0);
        assert_eq!(retry.retry_at(), None);
        assert_eq!(retry.reported(), None, "a fresh ladder, a fresh `Warn`");
        assert_eq!(retry.refuse("denied", 0).level, LogLevel::Warn);
    }
}
