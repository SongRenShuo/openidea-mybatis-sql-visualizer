//! Per-thread state bucketing for streaming log parsers (E-03, reference
//! `LogThreadRouter`).
//!
//! Concurrent applications interleave `Preparing:` / `Parameters:` (and the
//! Hibernate / JdbcTemplate / ShardingSphere equivalents) across request
//! threads. Keeping one state machine per family causes thread A's `Preparing:`
//! to be overwritten or closed by thread B's line before thread A's parameters
//! arrive.
//!
//! [`ThreadRouter`] maps each extracted console thread token to an independent
//! bucket `B` stored in a `HashMap<Option<String>, BucketSlot<B>>`:
//!
//! - Lines with a thread token route to `Some(token)` (touching LRU order and
//!   activity timestamp).
//! - Lines without a thread token route to:
//!   1. the most recent active bucket when `route_no_token_to_recent` is set
//!      (Hibernate stdout / unprefixed continuation lines);
//!   2. otherwise any currently collecting named bucket (bare multi-line SQL
//!      continuation lines);
//!   3. otherwise the shared default bucket (`None`), preserving single-slot
//!      behaviour for prefix-less console logs.
//! - Memory is bounded by [`DEFAULT_MAX_BUCKETS`] (64) and idle TTL eviction
//!   ([`DEFAULT_BUCKET_TTL_MS`], 5 minutes). The shared default bucket (`None`)
//!   is never evicted.

use std::collections::HashMap;

/// Maximum number of named-thread buckets kept per parser family.
///
/// Rationale for 64: matches the reference `LogThreadRouter.DEFAULT_MAX_BUCKETS`.
/// Typical servlet containers default to 200 worker threads, while concurrent
/// in-flight SQL statements at any instant rarely exceed a few dozen. At a few
/// hundred bytes per bucket, 64 entries stay under ~20 KiB per family while
/// bounding memory when a server spawns unique thread names (virtual threads,
/// short-lived pool workers).
pub(crate) const DEFAULT_MAX_BUCKETS: usize = 64;

/// Default idle TTL for named-thread buckets (5 minutes, in milliseconds).
///
/// Buckets that are both idle (no pending statement) and untouched for this
/// duration are reclaimed during expiry sweeps and before capacity eviction.
pub(crate) const DEFAULT_BUCKET_TTL_MS: i64 = 5 * 60 * 1000;

struct BucketSlot<B> {
    bucket: B,
    last_seq: u64,
    last_activity_ms: Option<i64>,
}

pub(crate) struct ThreadRouter<B> {
    buckets: HashMap<Option<String>, BucketSlot<B>>,
    max_buckets: usize,
    bucket_ttl_ms: i64,
    route_no_token_to_recent: bool,
    recent: Option<String>,
    next_seq: u64,
}

impl<B: Default> Default for ThreadRouter<B> {
    fn default() -> Self {
        Self::new(false)
    }
}

impl<B: Default> ThreadRouter<B> {
    pub(crate) fn new(route_no_token_to_recent: bool) -> Self {
        let mut buckets = HashMap::new();
        buckets.insert(
            None,
            BucketSlot {
                bucket: B::default(),
                last_seq: 0,
                last_activity_ms: None,
            },
        );
        Self {
            buckets,
            max_buckets: DEFAULT_MAX_BUCKETS,
            bucket_ttl_ms: DEFAULT_BUCKET_TTL_MS,
            route_no_token_to_recent,
            recent: None,
            next_seq: 1,
        }
    }

    /// Route one line's thread token to a bucket key (`Some(token)` or `None`
    /// for the shared default bucket), applying TTL expiry and capacity
    /// eviction before allocating a new named bucket.
    pub(crate) fn route(
        &mut self,
        token: Option<&str>,
        now_ms: Option<i64>,
        is_collecting: impl Fn(&B) -> bool,
        is_idle: impl Fn(&B) -> bool,
        mut on_evict: impl FnMut(&mut B),
    ) -> Option<String> {
        if let Some(name) = token {
            let key = Some(name.to_string());
            if self.buckets.contains_key(&key) {
                self.touch(key.as_ref(), now_ms);
                self.recent = Some(name.to_string());
                return key;
            }
            self.evict_for_new_bucket(now_ms, &is_idle, &mut on_evict);
            let seq = self.bump_seq();
            self.buckets.insert(
                key.clone(),
                BucketSlot {
                    bucket: B::default(),
                    last_seq: seq,
                    last_activity_ms: now_ms,
                },
            );
            self.recent = Some(name.to_string());
            return key;
        }

        if self.route_no_token_to_recent
            && let Some(recent_name) = self.recent.clone()
        {
            let key = Some(recent_name);
            if self.buckets.contains_key(&key) {
                self.touch(key.as_ref(), now_ms);
                return key;
            }
        }

        // Without a thread token: if a named thread bucket is actively
        // collecting (e.g. a bare multi-line SQL continuation right after a
        // prefixed header line), route to the most recent collecting bucket so
        // the continuation stays with its statement.
        let collecting_key = self
            .buckets
            .iter()
            .filter(|(key, slot)| key.is_some() && is_collecting(&slot.bucket))
            .max_by_key(|(_, slot)| slot.last_seq)
            .map(|(key, _)| key.clone());
        if let Some(key) = collecting_key {
            self.touch(key.as_ref(), now_ms);
            return key;
        }

        self.touch(None, now_ms);
        None
    }

    /// Access the bucket for a key previously returned by [`Self::route`].
    pub(crate) fn get_mut(&mut self, key: &Option<String>) -> &mut B {
        &mut self
            .buckets
            .get_mut(key)
            .expect("routed bucket key exists")
            .bucket
    }

    /// Access the bucket for a key if present.
    pub(crate) fn get_mut_opt(&mut self, key: &Option<String>) -> Option<&mut B> {
        self.buckets.get_mut(key).map(|slot| &mut slot.bucket)
    }

    /// True when any bucket (including fallback) satisfies `pred`.
    pub(crate) fn any(&self, pred: impl Fn(&B) -> bool) -> bool {
        self.buckets.values().any(|slot| pred(&slot.bucket))
    }

    /// Most recently touched bucket key satisfying `pred`, if any.
    pub(crate) fn most_recent_where(&self, pred: impl Fn(&B) -> bool) -> Option<Option<String>> {
        self.buckets
            .iter()
            .filter(|(_, slot)| pred(&slot.bucket))
            .max_by_key(|(_, slot)| slot.last_seq)
            .map(|(key, _)| key.clone())
    }

    /// Keys of all buckets in deterministic order (named buckets in ascending
    /// `last_seq`, then the shared default bucket `None`).
    pub(crate) fn all_keys_ordered(&self) -> Vec<Option<String>> {
        let mut keys: Vec<(u64, Option<String>)> = self
            .buckets
            .iter()
            .map(|(k, slot)| (slot.last_seq, k.clone()))
            .collect();
        keys.sort_by_key(|(seq, _)| *seq);
        keys.into_iter().map(|(_, k)| k).collect()
    }

    /// Keys of buckets whose last activity is at least `settle_ms` before
    /// `now_ms`, in deterministic order.
    pub(crate) fn settled_keys(&self, now_ms: i64, settle_ms: i64) -> Vec<Option<String>> {
        self.all_keys_ordered()
            .into_iter()
            .filter(|key| {
                self.buckets
                    .get(key)
                    .and_then(|slot| slot.last_activity_ms)
                    .is_some_and(|last| now_ms.saturating_sub(last) >= settle_ms)
            })
            .collect()
    }

    /// Remove expired idle named buckets (TTL sweep).
    pub(crate) fn evict_expired(&mut self, now_ms: i64, is_idle: impl Fn(&B) -> bool) {
        let ttl = self.bucket_ttl_ms;
        self.buckets.retain(|key, slot| {
            if key.is_none() || !is_idle(&slot.bucket) {
                return true;
            }
            let expired = slot
                .last_activity_ms
                .is_some_and(|last| now_ms.saturating_sub(last) >= ttl);
            if expired && key.as_deref() == self.recent.as_deref() {
                self.recent = None;
            }
            !expired
        });
    }

    /// Number of named-thread buckets currently held (excluding the shared
    /// default bucket).
    #[cfg(test)]
    pub(crate) fn named_bucket_count(&self) -> usize {
        self.buckets.keys().filter(|k| k.is_some()).count()
    }

    fn touch(&mut self, key: Option<&String>, now_ms: Option<i64>) {
        let seq = self.bump_seq();
        if let Some(slot) = self.buckets.get_mut(&key.cloned()) {
            slot.last_seq = seq;
            if let Some(now) = now_ms {
                slot.last_activity_ms = Some(now);
            }
        }
    }

    fn bump_seq(&mut self) -> u64 {
        let seq = self.next_seq;
        self.next_seq = self.next_seq.saturating_add(1);
        seq
    }

    fn named_count(&self) -> usize {
        self.buckets.keys().filter(|k| k.is_some()).count()
    }

    fn evict_for_new_bucket(
        &mut self,
        now_ms: Option<i64>,
        is_idle: &impl Fn(&B) -> bool,
        on_evict: &mut impl FnMut(&mut B),
    ) {
        if let Some(now) = now_ms {
            self.evict_expired(now, is_idle);
        }
        if self.named_count() < self.max_buckets {
            return;
        }
        // First evict the least-recently-used idle named bucket.
        let oldest_idle = self
            .buckets
            .iter()
            .filter(|(key, slot)| key.is_some() && is_idle(&slot.bucket))
            .min_by_key(|(_, slot)| slot.last_seq)
            .map(|(key, _)| key.clone());
        if let Some(victim) = oldest_idle {
            if victim.as_deref() == self.recent.as_deref() {
                self.recent = None;
            }
            self.buckets.remove(&victim);
            return;
        }
        // Every named bucket is currently active: flush and evict the oldest
        // one so memory stays strictly bounded without silently losing SQL.
        let oldest_active = self
            .buckets
            .iter()
            .filter(|(key, _)| key.is_some())
            .min_by_key(|(_, slot)| slot.last_seq)
            .map(|(key, _)| key.clone());
        if let Some(victim) = oldest_active {
            if let Some(mut slot) = self.buckets.remove(&victim) {
                on_evict(&mut slot.bucket);
            }
            if victim.as_deref() == self.recent.as_deref() {
                self.recent = None;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn evicts_idle_buckets_at_cap_and_keeps_fallback() {
        let mut router: ThreadRouter<Option<String>> = ThreadRouter::new(false);
        for i in 0..DEFAULT_MAX_BUCKETS {
            let key = router.route(
                Some(&format!("t-{i}")),
                Some(1_000),
                |_| false,
                |b| b.is_none(),
                |_| {},
            );
            *router.get_mut(&key) = None; // idle immediately
        }
        assert_eq!(router.named_bucket_count(), DEFAULT_MAX_BUCKETS);

        // One more distinct thread evicts the oldest idle bucket (t-0).
        let key = router.route(
            Some("t-overflow"),
            Some(2_000),
            |_| false,
            |b| b.is_none(),
            |_| {},
        );
        assert_eq!(key.as_deref(), Some("t-overflow"));
        assert_eq!(router.named_bucket_count(), DEFAULT_MAX_BUCKETS);
        assert!(!router.buckets.contains_key(&Some("t-0".to_string())));
        assert!(router.buckets.contains_key(&None));
    }

    #[test]
    fn evicts_expired_idle_buckets_by_ttl() {
        let mut router: ThreadRouter<Option<String>> = ThreadRouter::new(false);
        let key = router.route(Some("old"), Some(1_000), |_| false, |_| true, |_| {});
        *router.get_mut(&key) = None;
        router.evict_expired(1_000 + DEFAULT_BUCKET_TTL_MS - 1, |b| b.is_none());
        assert_eq!(router.named_bucket_count(), 1);
        router.evict_expired(1_000 + DEFAULT_BUCKET_TTL_MS, |b| b.is_none());
        assert_eq!(router.named_bucket_count(), 0);
        assert!(router.buckets.contains_key(&None));
    }
}
