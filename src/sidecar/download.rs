//! API 1.26 background engine download: `net.start`, `events.schedule` and
//! `tasks.begin-detached`, with the pending response and progress handle kept
//! across calls.
//!
//! ## Why the handles live in a thread-local
//!
//! `host::start_fetch` returns a [`host::PendingResponse`] whose outcome is
//! collected in a *later* call (`Event::Timer`), and
//! `host::begin_detached_task` returns a [`host::Task`] that must be kept alive
//! until the job ends — dropping it is what ends the detached task. Neither is
//! a setting: they are plugin-instance resources that survive between calls of
//! the same wasm instance, exactly like [`capture::retry`]'s ladder or
//! [`commands::explain::LAST_PLAN`]. A static `Mutex` cannot hold them because
//! `MockHost`'s handles carry `Rc` (`!Send`) and each test installs its own
//! `MockHost` on its own thread, so this coordinator uses `thread_local!`.
//!
//! ## Timer and task handle
//!
//! One timer id ([`TIMER_ID`]) serves both roles: `host::schedule(TIMER_ID, …)`
//! arms a 1 s heartbeat that reports progress and notices a timeout, while
//! `host::start_fetch(&req, Some(TIMER_ID))` asks the IDE to fire that *same*
//! timer as soon as the request finishes. The host replaces a pending timer
//! with that id when the request completes, so a completion cannot be missed
//! between heartbeats and `Main::handle_events` has only one id to route.
//!
//! [`TASK_ID`] is the detached progress task's key. Its handle is created
//! before the request and dropped on every terminal path (stored, cancelled,
//! failed, budget exhausted). Cancellation arrives as `Event::Other` with kind
//! `task-cancelled` and the JSON string `"engine-download"`; the coordinator
//! then calls `PendingResponse::cancel`, cancels the heartbeat and drops the
//! task, leaving no zombie task or pending request behind.
//!
//! ## Call budget
//!
//! `host::call_budget` is read before starting: without at least
//! [`MIN_BUDGET_MS`] remaining the download is skipped and degrades as
//! [`DegradeReason::DownloadDisabled`] (the plain-text-mode sentence already
//! used when `engine.downloadUrl` is empty). A timer callback that cannot
//! afford to poll, verify and store cancels the job and degrades as
//! [`DegradeReason::DownloadFailed`] instead of risking a call interruption
//! halfway through a write.
//!
//! SHA-256 verification and storing into `plugin_dir` stay in [`finalize`],
//! driven by the same [`EngineProbe`] as the synchronous tiers, so a downloaded
//! jar is never enabled before its pin matches.
//!
//! [`capture::retry`]: crate::capture::retry
//! [`commands::explain::LAST_PLAN`]: crate::commands::explain::take_last_plan

use std::cell::RefCell;

use super::lifecycle::{DegradeReason, DownloadHandle, DownloadPoll, EngineProbe, ProgressTask};
use super::verify_sha256;
use crate::views::log_panel::now_ms;

/// Detached progress task id (API 1.26, `tasks.begin-detached`).
pub const TASK_ID: &str = "engine-download";
/// The event kind the host sends when the user cancels that task.
pub const TASK_CANCELLED_KIND: &str = "task-cancelled";
/// Timer id shared by `events.schedule` and `net.start` (API 1.26).
pub const TIMER_ID: &str = "sqlv.engine-download";
/// Status-bar title for the detached progress task.
pub const TASK_TITLE: &str = "Downloading MyBatis SQL Visualizer engine";

/// Minimum remaining call budget (ms) to start a download or to finish one in
/// a timer callback. Enough for the grant check, task/schedule calls, poll,
/// SHA-256 verification of the pinned jar and one `fs.write_bytes`.
pub const MIN_BUDGET_MS: u32 = 200;
/// Heartbeat interval (ms) while a request is in flight. `events.schedule`
/// requires at least 250 ms.
pub const POLL_INTERVAL_MS: u32 = 1000;
/// Whole-request budget (ms), also passed as `HttpRequest::timeout_ms` so the
/// host bounds the request instead of the 5 s command call budget.
pub const DOWNLOAD_TIMEOUT_MS: u32 = 60_000;
/// How long a recorded failure suppresses an automatic restart on the next
/// view/command tick (ms).
pub const FAILURE_COOLDOWN_MS: u64 = 30_000;

/// What `resolve_engine_path_with` needs to know after joining/starting a job.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Outcome {
    /// The jar passed its SHA-256 pin and was written to `plugin_dir`.
    Stored,
    /// The request is in flight; this call must return without waiting.
    Pending(String),
    /// No download was started, or the job ended as a degrade.
    Degraded(DegradeReason),
}

/// Identifies the one download this coordinator can run at a time.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DownloadKey {
    pub path: String,
    pub url: String,
    pub expected_sha: String,
}

struct Job {
    key: DownloadKey,
    handle: Box<dyn DownloadHandle>,
    task: Box<dyn ProgressTask>,
    started_at_ms: u64,
    polls: u32,
}

/// Keeps a terminal degrade from turning the next status push or command into
/// an immediate new request (especially after a cancel or a bad SHA-256).
struct Failure {
    url: String,
    reason: DegradeReason,
    at_ms: u64,
}

thread_local! {
    /// The single in-flight download, if any. Handles are `!Send` in the mock
    /// host and live only as long as this plugin instance.
    static ACTIVE: RefCell<Option<Job>> = const { RefCell::new(None) };
    /// Last terminal degrade for a URL, replayed for [`FAILURE_COOLDOWN_MS`].
    static LAST_FAILURE: RefCell<Option<Failure>> = const { RefCell::new(None) };
    /// The path written by the most recent successful download, so the caller
    /// that picks up the jar in the next call still reports `Downloaded`.
    static LAST_STORED: RefCell<Option<(String, u64)>> = const { RefCell::new(None) };
}

/// Whether `path` was written by a background download in this session
/// (within [`FAILURE_COOLDOWN_MS`]), so the tier-1 lookup can still report
/// [`EnginePathSource::Downloaded`](super::lifecycle::EnginePathSource::Downloaded).
pub fn was_just_downloaded(path: &str) -> bool {
    LAST_STORED.with(|slot| {
        slot.borrow().as_ref().is_some_and(|(stored, at)| {
            stored == path && now_ms().saturating_sub(*at) < FAILURE_COOLDOWN_MS
        })
    })
}

fn take_active() -> Option<Job> {
    ACTIVE.with(|slot| slot.borrow_mut().take())
}

fn put_active(job: Job) {
    ACTIVE.with(|slot| *slot.borrow_mut() = Some(job));
}

fn note_failure(url: &str, reason: DegradeReason) {
    LAST_FAILURE.with(|slot| {
        *slot.borrow_mut() = Some(Failure {
            url: url.to_string(),
            reason,
            at_ms: now_ms(),
        })
    });
}

fn failure_for(url: &str) -> Option<DegradeReason> {
    let found = LAST_FAILURE.with(|slot| {
        slot.borrow()
            .as_ref()
            .filter(|f| f.url == url && now_ms().saturating_sub(f.at_ms) < FAILURE_COOLDOWN_MS)
            .map(|f| f.reason.clone())
    });
    found
}

/// Ends a job: cancels the pending request on a non-success path, cancels the
/// heartbeat timer and drops the detached task handle (which ends the task).
fn finish<P: EngineProbe>(probe: &P, job: Job, success: bool, failure: Option<DegradeReason>) {
    if success {
        LAST_FAILURE.with(|slot| *slot.borrow_mut() = None);
        LAST_STORED.with(|slot| {
            *slot.borrow_mut() = Some((job.key.path.clone(), now_ms()));
        });
    } else {
        job.handle.cancel();
        note_failure(
            &job.key.url,
            failure.unwrap_or_else(|| DegradeReason::DownloadFailed("download failed".into())),
        );
    }
    probe.cancel_schedule(TIMER_ID);
    drop(job.task);
}

/// Verifies the exact SHA-256 pin before enabling the downloaded bytes. Shared
/// by the timer callback and a caller that happens to poll the job first, so
/// there is only one place where a downloaded jar can become a local file.
fn finalize<P: EngineProbe>(
    probe: &P,
    key: &DownloadKey,
    body: Vec<u8>,
) -> Result<(), DegradeReason> {
    verify_sha256(&body, &key.expected_sha).map_err(DegradeReason::from_sha)?;
    if !probe.store(&key.path, &body) {
        return Err(DegradeReason::DownloadFailed(format!(
            "could not write {}",
            key.path
        )));
    }
    Ok(())
}

fn effective_budget<P: EngineProbe>(probe: &P) -> u32 {
    let (answer_ms, interrupt_ms) = probe.call_budget();
    answer_ms.unwrap_or(u32::MAX).min(interrupt_ms)
}

/// Polls an already-started job once, never waiting for the network.
fn poll_job<P: EngineProbe>(probe: &P, mut job: Job) -> Outcome {
    if job.task.is_cancelled() {
        let reason = DegradeReason::DownloadFailed("engine download cancelled".into());
        finish(probe, job, false, Some(reason.clone()));
        return Outcome::Degraded(reason);
    }
    match job.handle.poll() {
        DownloadPoll::Pending => {
            let elapsed = now_ms().saturating_sub(job.started_at_ms);
            if elapsed >= u64::from(DOWNLOAD_TIMEOUT_MS) {
                let reason = DegradeReason::DownloadFailed(format!(
                    "engine download timed out after {} ms",
                    DOWNLOAD_TIMEOUT_MS
                ));
                finish(probe, job, false, Some(reason.clone()));
                return Outcome::Degraded(reason);
            }
            job.polls += 1;
            job.task
                .report(job.polls, None, Some("Downloading engine jar"));
            if !probe.schedule(TIMER_ID, POLL_INTERVAL_MS) {
                let reason = DegradeReason::DownloadFailed(
                    "could not re-arm the engine download timer".into(),
                );
                finish(probe, job, false, Some(reason.clone()));
                return Outcome::Degraded(reason);
            }
            put_active(job);
            Outcome::Pending(format!("engine download in progress (task {TASK_ID})"))
        }
        DownloadPoll::Ready(body) => match finalize(probe, &job.key, body) {
            Ok(()) => {
                job.task.report(1, Some(1), Some("Engine jar ready"));
                finish(probe, job, true, None);
                Outcome::Stored
            }
            Err(reason) => {
                finish(probe, job, false, Some(reason.clone()));
                Outcome::Degraded(reason)
            }
        },
        DownloadPoll::Failed(error) => {
            let reason = DegradeReason::DownloadFailed(format!("engine download failed: {error}"));
            finish(probe, job, false, Some(reason.clone()));
            Outcome::Degraded(reason)
        }
    }
}

/// Joins an in-flight download, replays a recent degrade, or starts a new
/// background download — always returning within the caller's call budget.
pub fn resolve_or_start<P: EngineProbe>(probe: &P, key: DownloadKey) -> Outcome {
    if let Some(job) = take_active() {
        if job.key.url == key.url && job.key.path == key.path {
            return poll_job(probe, job);
        }
        // A different URL was configured while the old request was running.
        finish(
            probe,
            job,
            false,
            Some(DegradeReason::DownloadFailed(
                "engine download superseded by a new URL".into(),
            )),
        );
    }
    if let Some(reason) = failure_for(&key.url) {
        return Outcome::Degraded(reason);
    }
    if effective_budget(probe) < MIN_BUDGET_MS {
        return Outcome::Degraded(DegradeReason::DownloadDisabled);
    }
    // Detached task first: no request is started unless progress can be shown
    // and cancelled. Dropping the task handle ends the status-bar item.
    let Some(task) = probe.begin_detached(TASK_ID, TASK_TITLE) else {
        return Outcome::Degraded(DegradeReason::DownloadFailed(
            "could not start the engine download progress task".into(),
        ));
    };
    // Heartbeat before `start_fetch`: the host replaces a timer of the same
    // id on completion, so the two cannot race.
    if !probe.schedule(TIMER_ID, POLL_INTERVAL_MS) {
        drop(task);
        return Outcome::Degraded(DegradeReason::DownloadFailed(
            "could not arm the engine download timer".into(),
        ));
    }
    let Some(handle) = probe.start_download(&key.url, TIMER_ID) else {
        probe.cancel_schedule(TIMER_ID);
        drop(task);
        return Outcome::Degraded(DegradeReason::DownloadFailed(format!(
            "could not start download of {}",
            key.url
        )));
    };
    task.report(0, None, Some("Downloading engine jar"));
    put_active(Job {
        key,
        handle,
        task,
        started_at_ms: now_ms(),
        polls: 0,
    });
    Outcome::Pending(format!(
        "engine download started in the background (task {TASK_ID}); retry once it completes"
    ))
}

/// `events.schedule` fired [`TIMER_ID`] (either the heartbeat or the
/// `net.start` completion). Returns `true` when the id was ours.
pub fn on_timer<P: EngineProbe>(probe: &P, id: &str) -> bool {
    if id != TIMER_ID {
        return false;
    }
    let Some(job) = take_active() else {
        // A leftover beat after completion, cancellation or window close.
        probe.cancel_schedule(TIMER_ID);
        return true;
    };
    let (answer_ms, interrupt_ms) = probe.call_budget();
    if answer_ms.unwrap_or(u32::MAX).min(interrupt_ms) < MIN_BUDGET_MS {
        let reason = DegradeReason::DownloadFailed(format!(
            "call budget exhausted while polling the engine download \
             (answer={answer_ms:?} ms, interrupt={interrupt_ms} ms)"
        ));
        finish(probe, job, false, Some(reason));
        return true;
    }
    let _ = poll_job(probe, job);
    true
}

/// The user cancelled the detached task (`Event::Other`, kind `task-cancelled`).
/// Returns `true` when the event was ours.
pub fn on_task_cancelled<P: EngineProbe>(probe: &P, kind: &str, data: &str) -> bool {
    if kind != TASK_CANCELLED_KIND {
        return false;
    }
    let Ok(id) = serde_json::from_str::<String>(data) else {
        return false;
    };
    if id != TASK_ID {
        return false;
    }
    if let Some(job) = take_active() {
        finish(
            probe,
            job,
            false,
            Some(DegradeReason::DownloadFailed(
                "engine download cancelled".into(),
            )),
        );
    } else {
        probe.cancel_schedule(TIMER_ID);
    }
    true
}

/// Forgets the active job and recorded failure without calling the host —
/// tests only, so one `MockHost` cannot inherit another's handles.
#[cfg(test)]
pub fn reset_for_tests() {
    ACTIVE.with(|slot| *slot.borrow_mut() = None);
    LAST_FAILURE.with(|slot| *slot.borrow_mut() = None);
    LAST_STORED.with(|slot| *slot.borrow_mut() = None);
}

// ---------------------------------------------------------------------------
// Unit tests — a scripted probe drives start/poll/timer/cancel/budget without
// a real network; the mock-host integration tests live in `lifecycle.rs`.
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::{Cell, RefCell};
    use std::collections::{HashSet, VecDeque};
    use std::rc::Rc;

    struct ScriptedDownload {
        polls: RefCell<VecDeque<DownloadPoll>>,
        cancelled: Cell<bool>,
        timer: RefCell<Option<String>>,
    }

    impl DownloadHandle for Rc<ScriptedDownload> {
        fn poll(&self) -> DownloadPoll {
            self.polls
                .borrow_mut()
                .pop_front()
                .unwrap_or(DownloadPoll::Pending)
        }
        fn cancel(&self) {
            self.cancelled.set(true);
        }
    }

    struct ScriptedTask {
        cancelled: Cell<bool>,
        reports: RefCell<Vec<(u32, Option<u32>, Option<String>)>>,
    }

    impl ProgressTask for Rc<ScriptedTask> {
        fn report(&self, done: u32, total: Option<u32>, message: Option<&str>) {
            self.reports
                .borrow_mut()
                .push((done, total, message.map(str::to_owned)));
        }
        fn is_cancelled(&self) -> bool {
            self.cancelled.get()
        }
    }

    #[derive(Default)]
    struct ScriptedProbe {
        dir: Option<String>,
        files: RefCell<HashSet<String>>,
        polls: VecDeque<DownloadPoll>,
        budget: (Option<u32>, u32),
        can_begin: bool,
        can_schedule: bool,
        can_start: bool,
        can_store: bool,
        last_download: RefCell<Option<Rc<ScriptedDownload>>>,
        tasks: RefCell<Vec<Rc<ScriptedTask>>>,
        scheduled: RefCell<Vec<(String, u32)>>,
        cancelled_schedules: RefCell<Vec<String>>,
    }

    impl ScriptedProbe {
        fn with_body(body: &[u8], _sha: &str) -> Self {
            Self {
                dir: Some("/p".into()),
                budget: (Some(5000), 5000),
                polls: VecDeque::from([DownloadPoll::Ready(body.to_vec())]),
                can_begin: true,
                can_schedule: true,
                can_start: true,
                can_store: true,
                ..Self::default()
            }
        }

        fn key(url: &str, sha: &str) -> DownloadKey {
            DownloadKey {
                path: format!("/p/{}", super::super::jar_file_name("0.1.0")),
                url: url.to_string(),
                expected_sha: sha.to_string(),
            }
        }
    }

    impl EngineProbe for ScriptedProbe {
        fn plugin_dir(&self) -> Option<String> {
            self.dir.clone()
        }
        fn exists(&self, path: &str) -> bool {
            self.files.borrow().contains(path)
        }
        fn start_download(&self, _url: &str, timer_id: &str) -> Option<Box<dyn DownloadHandle>> {
            if !self.can_start {
                return None;
            }
            let handle = Rc::new(ScriptedDownload {
                polls: RefCell::new(self.polls.clone()),
                cancelled: Cell::new(false),
                timer: RefCell::new(Some(timer_id.to_string())),
            });
            *self.last_download.borrow_mut() = Some(Rc::clone(&handle));
            Some(Box::new(handle))
        }
        fn store(&self, path: &str, bytes: &[u8]) -> bool {
            if !self.can_store {
                return false;
            }
            self.files.borrow_mut().insert(path.to_string());
            let _ = bytes;
            true
        }
        fn call_budget(&self) -> (Option<u32>, u32) {
            self.budget
        }
        fn begin_detached(&self, _id: &str, _title: &str) -> Option<Box<dyn ProgressTask>> {
            if !self.can_begin {
                return None;
            }
            let task = Rc::new(ScriptedTask {
                cancelled: Cell::new(false),
                reports: RefCell::new(Vec::new()),
            });
            self.tasks.borrow_mut().push(Rc::clone(&task));
            Some(Box::new(task))
        }
        fn schedule(&self, id: &str, after_ms: u32) -> bool {
            self.scheduled.borrow_mut().push((id.to_string(), after_ms));
            self.can_schedule
        }
        fn cancel_schedule(&self, id: &str) {
            self.cancelled_schedules.borrow_mut().push(id.to_string());
        }
    }

    #[test]
    fn start_then_timer_poll_stores_a_verified_jar() {
        reset_for_tests();
        let bytes = b"engine-bytes".to_vec();
        let sha = crate::sidecar::sha256_hex(&bytes);
        let probe = ScriptedProbe::with_body(&bytes, &sha);
        let key = ScriptedProbe::key("https://x/e.jar", &sha);

        assert!(matches!(
            resolve_or_start(&probe, key.clone()),
            Outcome::Pending(_)
        ));
        assert_eq!(
            probe.scheduled.borrow().as_slice(),
            &[(TIMER_ID.to_string(), POLL_INTERVAL_MS)]
        );
        assert!(on_timer(&probe, TIMER_ID), "our timer is handled");
        assert!(
            probe.files.borrow().contains(&key.path),
            "the jar was written"
        );
        assert_eq!(
            probe.tasks.borrow()[0].reports.borrow().last().unwrap().0,
            1,
            "progress reached 1/1"
        );
        assert!(
            probe
                .cancelled_schedules
                .borrow()
                .contains(&TIMER_ID.to_string()),
            "the heartbeat was cancelled on completion"
        );
    }

    #[test]
    fn a_heartbeat_poll_rearms_the_timer_until_ready() {
        reset_for_tests();
        let bytes = b"engine-bytes".to_vec();
        let sha = crate::sidecar::sha256_hex(&bytes);
        let mut probe = ScriptedProbe::with_body(&bytes, &sha);
        probe.polls = VecDeque::from([
            DownloadPoll::Pending,
            DownloadPoll::Pending,
            DownloadPoll::Ready(bytes.clone()),
        ]);
        let key = ScriptedProbe::key("https://x/e.jar", &sha);

        assert!(matches!(
            resolve_or_start(&probe, key.clone()),
            Outcome::Pending(_)
        ));
        assert!(on_timer(&probe, TIMER_ID));
        assert!(matches!(resolve_or_start(&probe, key), Outcome::Pending(_)));
        assert_eq!(
            probe.scheduled.borrow().len(),
            3,
            "start + two heartbeats armed"
        );
        assert!(on_timer(&probe, TIMER_ID));
        assert!(
            probe
                .files
                .borrow()
                .contains(&ScriptedProbe::key("", "").path)
        );
        assert!(
            probe
                .cancelled_schedules
                .borrow()
                .contains(&TIMER_ID.to_string()),
            "the final heartbeat is cancelled"
        );
    }

    #[test]
    fn a_bad_sha256_in_the_async_path_is_refused() {
        reset_for_tests();
        let sha = crate::sidecar::sha256_hex(b"right");
        let probe = ScriptedProbe::with_body(b"wrong", &sha);
        let key = ScriptedProbe::key("https://x/e.jar", &sha);

        assert!(matches!(
            resolve_or_start(&probe, key.clone()),
            Outcome::Pending(_)
        ));
        assert!(on_timer(&probe, TIMER_ID));
        assert!(probe.files.borrow().is_empty(), "the jar is never enabled");
        match resolve_or_start(&probe, key) {
            Outcome::Degraded(DegradeReason::Sha256Mismatch { expected, actual }) => {
                assert_eq!(expected, sha);
                assert_eq!(actual, crate::sidecar::sha256_hex(b"wrong"));
            }
            other => panic!("expected Sha256Mismatch, got {other:?}"),
        }
    }

    #[test]
    fn task_cancelled_cancels_the_request_and_does_not_restart() {
        reset_for_tests();
        let probe = ScriptedProbe::with_body(b"bytes", "aa");
        let key = ScriptedProbe::key("https://x/e.jar", "aa");

        assert!(matches!(
            resolve_or_start(&probe, key.clone()),
            Outcome::Pending(_)
        ));
        assert!(on_task_cancelled(
            &probe,
            TASK_CANCELLED_KIND,
            &serde_json::json!(TASK_ID).to_string()
        ));
        assert!(
            probe
                .last_download
                .borrow()
                .as_ref()
                .unwrap()
                .cancelled
                .get(),
            "the pending response was cancelled"
        );
        assert!(
            probe
                .cancelled_schedules
                .borrow()
                .contains(&TIMER_ID.to_string())
        );
        assert!(matches!(
            resolve_or_start(&probe, key),
            Outcome::Degraded(DegradeReason::DownloadFailed(detail)) if detail.contains("cancelled")
        ));
    }

    #[test]
    fn a_task_seen_cancelled_on_a_poll_cancels_the_request() {
        reset_for_tests();
        let mut probe = ScriptedProbe::with_body(b"bytes", "aa");
        probe.polls = VecDeque::from([DownloadPoll::Pending]);
        let key = ScriptedProbe::key("https://x/e.jar", "aa");

        assert!(matches!(resolve_or_start(&probe, key), Outcome::Pending(_)));
        probe.tasks.borrow()[0].cancelled.set(true);
        assert!(on_timer(&probe, TIMER_ID));
        assert!(
            probe
                .last_download
                .borrow()
                .as_ref()
                .unwrap()
                .cancelled
                .get()
        );
    }

    #[test]
    fn insufficient_start_budget_degrades_as_download_disabled() {
        reset_for_tests();
        let mut probe = ScriptedProbe::with_body(b"bytes", "aa");
        probe.budget = (Some(100), 400);
        let key = ScriptedProbe::key("https://x/e.jar", "aa");

        assert_eq!(
            resolve_or_start(&probe, key),
            Outcome::Degraded(DegradeReason::DownloadDisabled)
        );
        assert!(
            probe.scheduled.borrow().is_empty(),
            "nothing was armed when the budget was too small"
        );
    }

    #[test]
    fn insufficient_poll_budget_cancels_and_degrades_as_download_failed() {
        reset_for_tests();
        let mut probe = ScriptedProbe::with_body(b"bytes", "aa");
        probe.polls = VecDeque::from([DownloadPoll::Pending]);
        let key = ScriptedProbe::key("https://x/e.jar", "aa");

        assert!(matches!(
            resolve_or_start(&probe, key.clone()),
            Outcome::Pending(_)
        ));
        probe.budget = (Some(30), 120);
        assert!(on_timer(&probe, TIMER_ID));
        assert!(
            probe
                .last_download
                .borrow()
                .as_ref()
                .unwrap()
                .cancelled
                .get()
        );
        assert!(matches!(
            resolve_or_start(&probe, key),
            Outcome::Degraded(DegradeReason::DownloadFailed(detail)) if detail.contains("call budget")
        ));
    }

    #[test]
    fn a_failed_poll_degrades_without_leaving_an_active_job() {
        reset_for_tests();
        let mut probe = ScriptedProbe::with_body(b"bytes", "aa");
        probe.polls = VecDeque::from([DownloadPoll::Failed("network down".into())]);
        let key = ScriptedProbe::key("https://x/e.jar", "aa");

        assert!(matches!(
            resolve_or_start(&probe, key.clone()),
            Outcome::Pending(_)
        ));
        assert!(on_timer(&probe, TIMER_ID));
        assert!(matches!(
            resolve_or_start(&probe, key),
            Outcome::Degraded(DegradeReason::DownloadFailed(detail)) if detail.contains("network down")
        ));
    }

    #[test]
    fn start_and_schedule_failures_leave_no_timer() {
        reset_for_tests();
        let mut probe = ScriptedProbe::with_body(b"bytes", "aa");
        probe.can_start = false;
        assert!(matches!(
            resolve_or_start(&probe, ScriptedProbe::key("https://x/e.jar", "aa")),
            Outcome::Degraded(DegradeReason::DownloadFailed(detail)) if detail.contains("could not start download")
        ));
        assert!(
            probe
                .cancelled_schedules
                .borrow()
                .contains(&TIMER_ID.to_string())
        );

        reset_for_tests();
        let mut probe = ScriptedProbe::with_body(b"bytes", "aa");
        probe.can_schedule = false;
        assert!(matches!(
            resolve_or_start(&probe, ScriptedProbe::key("https://x/e.jar", "aa")),
            Outcome::Degraded(DegradeReason::DownloadFailed(detail)) if detail.contains("timer")
        ));
        assert!(probe.last_download.borrow().is_none());
    }

    #[test]
    fn only_our_timer_and_task_events_are_handled() {
        reset_for_tests();
        let probe = ScriptedProbe::with_body(b"bytes", "aa");
        assert!(!on_timer(&probe, "sqlv.capture-retry"));
        assert!(!on_task_cancelled(&probe, "run-exited", "\"run-1\""));
        assert!(!on_task_cancelled(
            &probe,
            TASK_CANCELLED_KIND,
            "\"other-id\""
        ));
    }
}
