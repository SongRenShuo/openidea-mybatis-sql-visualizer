//! `project-tree-expanded` → incremental index warm-up (API 1.21).
//!
//! ## The hole this fills
//!
//! Both location indexes ([`super::java_methods`],
//! [`super::xml_statements`]) are filled by the host's own document feed. That
//! feed is the host's file inventory, and on a large repository it is far
//! smaller than the project: the host discovers at most 20,000 files
//! (`navigation.rs` `MAX_FILES`), and after a restart it can report a few dozen
//! while `indexing` already reads `false` (measured 2026-12-05 on a
//! 31,082-file project: 99 documents against 24,738 Java files). Everything the
//! feed left out is invisible to a jump until [`locate`](super::locate) reads it
//! on demand — one file at a time, on the user's click.
//!
//! API 1.21 gives the plugin a second, *user-driven* inventory: every time the
//! user expands a folder, `project-tree-expanded` arrives with the absolute
//! paths of the folders that just opened (one batch per expand, multi-level
//! expands included), and once with the folders already expanded when the
//! plugin subscribes. Those are exactly the folders a user is about to look
//! inside, so warming their `.java` / `.xml` files turns the next click into an
//! index hit instead of a disk read.
//!
//! ## Debounce and limits
//!
//! One expand of a generated-sources folder can name thousands of files, and
//! the subscription's initial push can name hundreds of folders. The pass is
//! therefore bounded four ways — see [`MAX_DIRS_PER_BATCH`],
//! [`MAX_FILES_PER_DIR`], [`MAX_FILES_PER_BATCH`], [`REWARM_AFTER_MS`] and
//! [`BUDGET_MS`] — and every cut is named in one `Warn` log line: a warm-up
//! that silently stopped is indistinguishable from a project with nothing to
//! index, which is the confusion this module exists to remove.
//!
//! "Debounce" here means three things, none of which needs a timer (the host's
//! `schedule` is a separate lane's surface and a scheduled tick would have to be
//! routed back into the index anyway):
//!
//! 1. **per batch** — every `project-tree-expanded` event in one
//!    [`Plugin::handle_events`](openidea_plugin::Plugin::handle_events) call is
//!    merged into one work list by [`collect`], so a batch that names a folder
//!    twice reads it once;
//! 2. **per folder** — a folder warmed less than [`REWARM_AFTER_MS`] ago is
//!    skipped, so collapse→expand ping-pong and the subscription's initial push
//!    overlapping a real expand cost nothing;
//! 3. **per file** — a path this session already fed is not read again, so the
//!    second expand of a folder is one glob and no reads.
//!
//! ## The host's own cap still governs
//!
//! This module never raises [`super::java_methods::JavaIndexBudget::max_files`]
//! (20,000) or [`super::xml_statements`]' file cap (12,000) and has no way to:
//! it feeds files through [`super::index_source`], and both indexes refuse a new
//! path past their cap and count it in `skipped_files`. The pass stops reading
//! as soon as both are at their cap, so a warm-up cannot spend the host's I/O
//! budget on files that would be refused.
//!
//! ## A refused subscription is paced, not retried per call
//!
//! The subscription can be refused — the kind is an `events`-family one and
//! `events` is a required grant, so the host that says no is an old one, but a
//! no is a no. [`ensure_subscription`] therefore records the refusal instead of
//! only logging it: the next try waits a backoff (5 s → 30 s → 2 min, the last
//! tier repeating) and the same reason is `Warn`ed once, then `Debug`ed, through
//! the same [`crate::subscription`] guard `run-output` uses. Nothing here depends
//! on the caller asking once per activation: a caller that asked once per event
//! batch would leave the same one line.

use std::collections::{BTreeSet, HashMap};
use std::sync::{Mutex, MutexGuard, OnceLock};

use openidea_plugin::{Context, Error, Event, EventKind, Invocation, LogLevel, Project, host};

use super::{excluded_path, index_source};
use crate::subscription::Retry;

/// The event kind the host names it by.
pub const EVENT_KIND: &str = "project-tree-expanded";

/// The capability the subscription needs.
///
/// `project-tree-expanded` is an `events`-family kind, and `events` is one of
/// this plugin's *required* grants, so the only host that refuses it is one old
/// enough not to know the kind — which is why this refusal is rarer than
/// `run.output`'s, not why it needs a weaker guard.
pub const CAPABILITY: &str = "events";

/// The most folders one batch may warm.
///
/// A multi-level expand names the folders along the expanded path — a dozen at
/// most — and the subscription's initial push names every folder the user had
/// open. 64 fits either with room to spare, and bounds the one case that is
/// unbounded: a session that had hundreds of folders open before the plugin
/// was activated.
pub const MAX_DIRS_PER_BATCH: usize = 64;

/// The most files one folder contributes per extension.
///
/// Also the `find-files` limit for each of the two globs, so one folder costs at
/// most 800 reads. A Java package past 400 files, or a mapper `resources`
/// folder past 400 XMLs, is unusual enough that the cut is worth logging; the
/// rest stay reachable through the on-demand read in
/// [`locate`](super::locate).
pub const MAX_FILES_PER_DIR: u32 = 400;

/// The most files one batch may read, summed over its folders.
///
/// The pass also stops at [`BUDGET_MS`], so this is the bound that holds when
/// reads are fast: 2,000 files is roughly what the 40 ms budget buys, and it
/// keeps a 64-folder batch from turning into a 25,600-read pass.
pub const MAX_FILES_PER_BATCH: usize = 2_000;

/// A folder warmed less than this many milliseconds ago is skipped.
///
/// The subscription pushes the already-expanded folders once, at the same
/// moment the user may be expanding one of them, so a zero window would read
/// those folders twice. 500 ms is shorter than a deliberate second look and
/// long enough to fold that overlap plus the collapse→expand ping-pong a user
/// does while scanning a tree.
pub const REWARM_AFTER_MS: u128 = 500;

/// Wall-clock budget for one batch, in milliseconds.
///
/// The host kills a *command* at 500 ms; an event has no published budget, so
/// the pass stays at a tenth of that: a warm-up must never be the reason a
/// click feels slow. When the budget runs out the rest is dropped and named in
/// the log line — the next expand of that folder warms it.
pub const BUDGET_MS: u128 = 40;

/// What one warm-up pass did.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct WarmReport {
    /// Folders the pass looked at (after de-duplication).
    pub folders: usize,
    /// Folders actually warmed.
    pub warmed: usize,
    /// Folders skipped: warmed recently, outside the project, or excluded.
    pub skipped: usize,
    /// Folders dropped by [`MAX_DIRS_PER_BATCH`] / [`BUDGET_MS`].
    pub dropped: usize,
    /// Files read and fed to an index.
    pub files: usize,
}

/// The process-wide warm-up state: the subscription guard and the
/// per-folder "warmed at" clock.
#[derive(Default)]
struct Warm {
    /// Subscribed for this process; a refusal leaves it `false`.
    subscribed: bool,
    /// The refusals of that subscription: how many in a row, when the next try
    /// is allowed, and the reason already reported at `Warn`. The ladder and the
    /// dedupe are shared with `run-output`'s guard ([`crate::subscription`]).
    retry: Retry,
    /// Folder → the unix millisecond it was warmed at.
    folders: HashMap<String, u128>,
    /// Files already read into an index this session.
    files: BTreeSet<String>,
}

fn state() -> MutexGuard<'static, Warm> {
    static STATE: OnceLock<Mutex<Warm>> = OnceLock::new();
    STATE
        .get_or_init(|| Mutex::new(Warm::default()))
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// Subscribes to `project-tree-expanded` once per process; answers whether this
/// call did it (so activation can tell "subscribed now" from "already active").
///
/// The host pushes the folders already expanded at subscribe time, so
/// subscribing late is not the same as missing everything before it.
///
/// A refusal is one `Warn`, never a silent hole: a warm-up that does nothing
/// must not look like a project with nothing to index — that is the exact
/// confusion this module exists to end.
///
/// The guard holds on its own, so neither the pace nor the log depends on how
/// often the caller asks: after a refusal the next try waits [`backoff_ms`]
/// (5 s → 30 s → 2 min, the last tier repeating) and the same reason is `Warn`ed
/// once, then `Debug`ed. Today the only caller is
/// [`Plugin::activate`](crate::Main::activate), so a refusal costs one line per
/// activation; should this ever be asked from
/// [`handle_events`](crate::Main::handle_events) — once per event batch — the
/// pace and the log stay the same.
///
/// [`backoff_ms`]: crate::subscription::backoff_ms
pub fn ensure_subscription() -> bool {
    ensure_subscription_with(None, &real_clock, &real_dial)
}

/// [`ensure_subscription`] at activation, where `ctx` carries the grants this
/// instance was built with.
///
/// That snapshot is the only signal a grant change produces: API 1.21 has no
/// capability event, and `settings-changed` carries only this plugin's own
/// setting keys. What the host does instead is stop and start the plugin when a
/// grant is given or taken away in Settings › Plugins (`set_capability` calls
/// `self.stop(&plugin)` then `self.start(&plugin)`,
/// `crates/ide-host/src/plugins/mod.rs:1401-1403`), so the instance is dropped
/// and `activate` runs again for a new one.
///
/// That restart is *not* enough on its own here: this module's state is
/// process-wide (the indexes it feeds are), so the refusals the previous
/// instance recorded survive it. The activation context is what lifts them — a
/// snapshot that says `events` is granted drops the pending backoff, so the
/// reactivation subscribes at once instead of waiting up to the last tier
/// (2 min) for the tree warm-up to come alive.
///
/// A snapshot **without** the grant leaves the backoff alone: the grant may
/// have arrived since the instance was built, so the snapshot is permission to
/// skip the wait, never a reason to refuse a try that was due anyway.
pub fn ensure_subscription_at_activate(ctx: &Context) -> bool {
    ensure_subscription_with(Some(ctx.has(CAPABILITY)), &real_clock, &real_dial)
}

/// The backoff's time source: unix milliseconds. Injected so the ladder is
/// tested by moving the clock rather than by waiting.
type Clock<'a> = &'a dyn Fn() -> u64;

fn real_clock() -> u64 {
    crate::providers::debug::epoch_ms() as u64
}

/// Asks the host for the subscription. Injected for the same reason as the
/// clock: the mock records only *successful* subscriptions, so the guard for
/// "a refusal is not retried per call" has to count the attempts themselves.
type Dial<'a> = &'a dyn Fn() -> Result<(), Error>;

fn real_dial() -> Result<(), Error> {
    host::subscribe(EventKind::ProjectTreeExpanded)
}

/// `grant_arrived` is what the activation context said about `events` (`None`
/// outside activation).
fn ensure_subscription_with(grant_arrived: Option<bool>, clock: Clock, dial: Dial) -> bool {
    // Decided under the lock, dialled outside it: `handle_events` can be
    // re-entered from another thread, and two readers that both saw a due retry
    // would each dial the host.
    let try_now = {
        let mut state = state();
        if state.subscribed {
            return false;
        }
        if grant_arrived == Some(true) {
            // The grant is here; a pending backoff has nothing left to pace.
            state.retry.settle();
        }
        state.retry.due(clock())
    };
    if !try_now {
        return false;
    }
    match dial() {
        Ok(()) => {
            let mut state = state();
            state.subscribed = true;
            // A success ends the ladder: a later refusal starts at 5 s again.
            state.retry.succeeded();
            true
        }
        Err(error) => {
            let detail = error.to_string();
            let (message, level) = {
                let mut state = state();
                let refusal = state.retry.refuse(&detail, clock());
                // One `Warn` per reason: while the same reason keeps coming back
                // the line drops to `Debug`, because it was already said. A new
                // reason is news.
                let message = if refusal.repeated {
                    format!("indexwarm: {EVENT_KIND} subscription failed again: {detail}")
                } else {
                    format!("indexwarm: {EVENT_KIND} subscription failed: {detail}")
                };
                (message, refusal.level)
            };
            // A line, not a dialog: a refused grant is a documented state, and
            // the warm-up simply does not happen.
            host::log(level, &message);
            false
        }
    }
}

/// Whether the subscription is live (a failed one stays `false`).
pub fn subscribed() -> bool {
    state().subscribed
}

/// The folders named by every `project-tree-expanded` event in `events`, merged
/// and de-duplicated in first-seen order.
///
/// This is the per-batch debounce: one `handle_events` call is one user action
/// as far as the host is concerned, so a folder named by two of its events is
/// one folder.
pub fn collect(events: &[Event]) -> Vec<String> {
    let mut folders: Vec<String> = Vec::new();
    let mut seen: BTreeSet<String> = BTreeSet::new();
    for event in events {
        let Event::Other { kind, data } = event else {
            continue;
        };
        if kind != EVENT_KIND {
            continue;
        }
        for path in parse_paths(data) {
            // The host sends absolute paths; a control character in one would
            // be a corrupt payload, not a folder.
            if path.chars().any(char::is_control) {
                continue;
            }
            if seen.insert(path.clone()) {
                folders.push(path);
            }
        }
    }
    folders
}

/// The absolute paths in one event's JSON array; anything else is one `Warn`,
/// not a panic (the payload belongs to the host).
fn parse_paths(data: &str) -> Vec<String> {
    match serde_json::from_str::<Vec<String>>(data) {
        Ok(paths) => paths,
        Err(error) => {
            host::log(
                LogLevel::Warn,
                &format!("indexwarm: {EVENT_KIND} payload ignored ({error}): {data:.120}"),
            );
            Vec::new()
        }
    }
}

/// Warms the index for `folders`: reads their `.java` and `.xml` files through
/// `project.read` and feeds them to the same indexes the host's feed fills.
///
/// Every bound is reported, never silently applied: see [`WarmReport`] and the
/// module docs.
pub fn warm(ctx: &Invocation, folders: &[String]) -> WarmReport {
    let mut report = WarmReport {
        folders: folders.len(),
        ..WarmReport::default()
    };
    if folders.is_empty() {
        return report;
    }
    let Some(project) = ctx.project() else {
        return report;
    };
    let Ok(root) = project.root() else {
        return report;
    };
    let root = normalize(&root);
    let started = crate::providers::debug::epoch_ms();
    let mut budget = Budget {
        files: MAX_FILES_PER_BATCH,
        at_capacity: at_capacity(),
    };

    for (index, folder) in folders.iter().enumerate() {
        let now = crate::providers::debug::epoch_ms();
        // Two ways the pass stops early, both named in one line: the folder cap,
        // the wall-clock budget, the batch's read budget, or both indexes
        // already at their own file cap.
        if index >= MAX_DIRS_PER_BATCH || now.saturating_sub(started) > BUDGET_MS || budget.spent()
        {
            report.dropped = folders.len() - index;
            break;
        }
        let Some(rel) = relative(&root, folder) else {
            report.skipped += 1;
            continue;
        };
        if excluded_path(folder) {
            report.skipped += 1;
            continue;
        }
        if recently_warmed(folder, now) {
            report.skipped += 1;
            continue;
        }
        let read = warm_folder(&project, &rel, &mut budget);
        if read == 0 {
            // Nothing read: no reason to remember the folder, and remembering
            // it would hide a folder that gains a file a minute later.
            continue;
        }
        report.warmed += 1;
        report.files += read;
        remember(folder, crate::providers::debug::epoch_ms());
    }

    if report.files > 0 || report.dropped > 0 {
        report_log(&report, started);
    }
    report
}

/// How one pass spends its read budget.
struct Budget {
    /// Reads left in [`MAX_FILES_PER_BATCH`].
    files: usize,
    /// Both indexes are at their own file cap, so nothing more can be entered.
    at_capacity: bool,
}

impl Budget {
    fn spent(&self) -> bool {
        self.files == 0 || self.at_capacity
    }
}

/// Reads and feeds one folder's `.java` and `.xml` files; answers how many.
///
/// The two globs are anchored at the folder (`<rel>/*.java`): a `*` does not
/// cross `/`, so this lists the folder's direct children and nothing deeper —
/// which is what "the user expanded this folder" means.
fn warm_folder(project: &Project, rel: &str, budget: &mut Budget) -> usize {
    let mut read = 0usize;
    for extension in ["java", "xml"] {
        if budget.spent() {
            break;
        }
        let pattern = format!("{rel}*.{extension}");
        let limit = MAX_FILES_PER_DIR.min(budget.files as u32);
        for path in project.find_files(&pattern, limit).unwrap_or_default() {
            if budget.spent() {
                break;
            }
            if already_fed(&path) || excluded_path(&path) {
                continue;
            }
            let Ok(text) = project.read_file(&path) else {
                // A file the index cannot have (binary, too large, deleted
                // between the glob and the read) costs nothing more.
                continue;
            };
            index_source(&path, &text);
            mark_fed(path);
            budget.files -= 1;
            read += 1;
        }
    }
    read
}

/// True when both indexes have reached their own file caps.
fn at_capacity() -> bool {
    let java = super::java_methods();
    let java_full = java.file_count() >= super::JavaIndexBudget::default().max_files;
    drop(java);
    let xml = super::xml_statements();
    let xml_full = xml.at_capacity();
    drop(xml);
    java_full && xml_full
}

/// True when `path` was already read into an index this session.
fn already_fed(path: &str) -> bool {
    state().files.contains(path)
}

fn mark_fed(path: String) {
    state().files.insert(path);
}

/// True when `folder` was warmed less than [`REWARM_AFTER_MS`] ago.
fn recently_warmed(folder: &str, now: u128) -> bool {
    state()
        .folders
        .get(&normalize(folder))
        .is_some_and(|at| now.saturating_sub(*at) < REWARM_AFTER_MS)
}

fn remember(folder: &str, at: u128) {
    state().folders.insert(normalize(folder), at);
}

/// Forgets every warm folder and every fed path, so the pass starts over.
///
/// `cache-clear` and the test harness empty both indexes; what this module
/// remembers describes those emptied indexes, so it goes with them.
pub fn forget() {
    let mut state = state();
    state.folders.clear();
    state.files.clear();
}

/// One `Warn` line naming what the pass did and what it had to cut.
fn report_log(report: &WarmReport, started: u128) {
    let mut line = format!(
        "indexwarm: {} folder(s) expanded, {} warmed, {} file(s) read in {} ms",
        report.folders,
        report.warmed,
        report.files,
        crate::providers::debug::epoch_ms().saturating_sub(started)
    );
    if report.skipped > 0 {
        line.push_str(&format!(", {} skipped", report.skipped));
    }
    if report.dropped > 0 {
        line.push_str(&format!(
            ", {} folder(s) left for the next expand (at most {MAX_DIRS_PER_BATCH} per batch, \
             {MAX_FILES_PER_BATCH} files per batch, {BUDGET_MS} ms)",
            report.dropped
        ));
    }
    host::log(LogLevel::Warn, &line);
}

/// Absolute paths use `/` on every platform the host runs on, but a payload
/// built from a Windows path can carry `\`; one spelling keeps the prefix test
/// and the folders map honest.
fn normalize(path: &str) -> String {
    path.replace('\\', "/")
}

/// `folder` relative to `root`, slash-normalised and without a leading `/`;
/// the root itself is `""`. `None` when the folder is not inside the project.
///
/// The comparison is case-insensitive on the root prefix only: Windows drive
/// letters reach a plugin in either case, while two folders that differ in case
/// are still two folders.
fn relative(root: &str, folder: &str) -> Option<String> {
    let root = root.trim_end_matches('/');
    let folder = normalize(folder);
    let head = folder.get(..root.len())?;
    if !head.eq_ignore_ascii_case(root) {
        return None;
    }
    let tail = &folder[root.len()..];
    // A prefix is not a parent: `/project2` is not inside `/project`, and
    // `C:/work/project` is not inside `C:/work/proj`.
    let rest = match tail.strip_prefix('/') {
        Some(rest) => rest,
        None if tail.is_empty() => "",
        None => return None,
    };
    // `<rel>/` and nothing else: `find_files` globs are root-relative.
    Some(if rest.is_empty() {
        String::new()
    } else {
        format!("{rest}/")
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::subscription::RETRY_BACKOFF_MS;
    use openidea_plugin::mock::MockHost;
    use std::cell::Cell;
    use std::rc::Rc;

    /// A host with a project, the grants this module needs, and the index lock:
    /// both indexes are process-wide, so a test that clears and fills them is
    /// visible to every other test in the binary.
    fn host() -> (MockHost, crate::views::StateLockGuard) {
        let guard = crate::indexer::test_index_lock();
        crate::indexer::clear_indexes();
        let host = MockHost::install().with_capabilities(&["project.read", "events"]);
        host.set_project_root(Some("/project"));
        (host, guard)
    }

    /// The files the indexes now hold, as `java/xml` counts.
    fn counts() -> (usize, usize) {
        let stats = crate::indexer::index_stats();
        (stats.java_files, stats.xml_files)
    }

    fn expanded(folders: &[&str]) -> Event {
        Event::Other {
            kind: EVENT_KIND.into(),
            data: serde_json::to_string(folders).unwrap(),
        }
    }

    #[test]
    fn an_expanded_folder_feeds_its_java_and_xml_files_and_nothing_else() {
        let (host, _guard) = host();
        host.add_file(
            "/project/base/src/main/java/com/acme/UserMapper.java",
            "package com.acme; public interface UserMapper { int findById(int id); }",
        );
        host.add_file(
            "/project/base/src/main/resources/mapper/UserMapper.xml",
            r#"<mapper namespace="com.acme.UserMapper"><select id="findById">SELECT 1</select></mapper>"#,
        );
        host.add_file(
            "/project/base/src/main/resources/application.properties",
            "spring.application.name=demo",
        );

        let folders = collect(&[expanded(&["/project/base/src/main/java/com/acme"])]);
        assert_eq!(folders, ["/project/base/src/main/java/com/acme"]);
        let report = warm(&host.invocation(), &folders);
        assert_eq!(report.warmed, 1, "{report:?}");
        assert_eq!(
            report.files, 1,
            "the .properties file is not ours: {report:?}"
        );
        assert_eq!(counts(), (1, 0), "only the Java file was in that folder");

        // The XML folder in its own expand.
        let folders = collect(&[expanded(&["/project/base/src/main/resources/mapper"])]);
        assert_eq!(warm(&host.invocation(), &folders).files, 1);
        assert_eq!(counts(), (1, 1), "{:?}", crate::indexer::index_stats());
        assert!(
            host.logs()
                .iter()
                .any(|(level, line)| *level == LogLevel::Warn && line.starts_with("indexwarm:")),
            "the pass says what it did: {:?}",
            host.logs()
        );
    }

    #[test]
    fn one_batch_that_names_a_folder_twice_reads_it_once() {
        let (host, _guard) = host();
        host.add_file("/project/src/A.java", "class A { void a() {} }");
        let folder = "/project/src";
        // Two events in one `handle_events` call: one user action, one warm-up.
        let folders = collect(&[expanded(&[folder]), expanded(&[folder, folder])]);
        assert_eq!(folders, [folder], "merged and de-duplicated in one pass");
        let report = warm(&host.invocation(), &folders);
        assert_eq!(report.files, 1, "{report:?}");
        assert_eq!(
            crate::indexer::index_stats().documents,
            1,
            "one read, not three"
        );
    }

    #[test]
    fn a_folder_warmed_moments_ago_is_skipped() {
        let (host, _guard) = host();
        host.add_file("/project/src/A.java", "class A { void a() {} }");
        let folders = ["/project/src".to_string()];
        assert_eq!(warm(&host.invocation(), &folders).warmed, 1);
        assert_eq!(crate::indexer::index_stats().documents, 1);

        let again = warm(&host.invocation(), &folders);
        assert_eq!(again.warmed, 0, "inside the {REWARM_AFTER_MS} ms window");
        assert_eq!(again.skipped, 1);
        assert_eq!(
            crate::indexer::index_stats().documents,
            1,
            "the second expand read nothing"
        );

        // Past the window the folder is looked at again — and still costs no
        // read, because the file it holds was already fed.
        forget_folder_clock();
        let later = warm(&host.invocation(), &folders);
        assert_eq!(later.warmed, 0, "no file left to read: {later:?}");
        assert_eq!(
            crate::indexer::index_stats().documents,
            1,
            "a re-expand of an indexed folder reads nothing"
        );
    }

    /// Ages every warm folder past [`REWARM_AFTER_MS`] without touching the fed
    /// paths: the second guard is what this test is about.
    fn forget_folder_clock() {
        state().folders.clear();
    }

    #[test]
    fn a_folder_with_more_files_than_the_cap_is_cut_and_the_cut_is_logged() {
        let (host, _guard) = host();
        let total = MAX_FILES_PER_DIR as usize + 25;
        for index in 0..total {
            host.add_file(
                &format!("/project/gen/C{index}.java"),
                &format!("class C{index} {{ void m() {{}} }}"),
            );
        }
        let report = warm(&host.invocation(), &["/project/gen".to_string()]);
        assert_eq!(
            report.files, MAX_FILES_PER_DIR as usize,
            "one folder contributes at most {MAX_FILES_PER_DIR} files: {report:?}"
        );
        assert_eq!(counts().0, MAX_FILES_PER_DIR as usize);
        assert!(
            host.logs()
                .iter()
                .any(|(_, line)| line.contains(&MAX_FILES_PER_DIR.to_string())),
            "the cut is named: {:?}",
            host.logs()
        );
    }

    #[test]
    fn a_batch_of_more_folders_than_the_cap_names_the_rest() {
        let (host, _guard) = host();
        let folders = (0..MAX_DIRS_PER_BATCH + 3)
            .map(|index| format!("/project/d{index}"))
            .collect::<Vec<_>>();
        let report = warm(&host.invocation(), &folders);
        assert_eq!(report.folders, MAX_DIRS_PER_BATCH + 3);
        assert_eq!(report.dropped, 3, "{report:?}");
        assert!(
            host.logs().iter().any(|(_, line)| line.contains(&format!(
                "3 folder(s) left for the next expand (at most {MAX_DIRS_PER_BATCH} per batch"
            ))),
            "{:?}",
            host.logs()
        );
    }

    #[test]
    fn a_folder_outside_the_project_is_ignored() {
        let (host, _guard) = host();
        host.add_file("/project/src/A.java", "class A { void a() {} }");
        let report = warm(
            &host.invocation(),
            &["/elsewhere/src".to_string(), "/project2/src".to_string()],
        );
        assert_eq!(report.warmed, 0);
        assert_eq!(report.skipped, 2);
        assert_eq!(counts(), (0, 0));
    }

    #[test]
    fn an_excluded_folder_is_never_read() {
        let (host, _guard) = host();
        host.add_file("/project/target/gen/A.java", "class A { void a() {} }");
        let report = warm(&host.invocation(), &["/project/target/gen".to_string()]);
        assert_eq!(report.warmed, 0);
        assert_eq!(
            crate::indexer::index_stats().documents,
            0,
            "a build output folder is not worth a read"
        );
    }

    #[test]
    fn the_project_root_itself_is_a_folder_like_any_other() {
        let (host, _guard) = host();
        host.add_file("/project/A.java", "class A { void a() {} }");
        host.add_file("/project/deep/B.java", "class B { void b() {} }");
        let report = warm(&host.invocation(), &["/project".to_string()]);
        assert_eq!(report.files, 1, "direct children only: {report:?}");
        assert_eq!(counts(), (1, 0));
    }

    #[test]
    fn a_backslash_path_from_a_windows_payload_is_the_same_folder() {
        let root = normalize("C:\\work\\proj");
        assert_eq!(root, "C:/work/proj");
        assert_eq!(
            relative(&root, "C:\\work\\proj\\src\\main\\java").as_deref(),
            Some("src/main/java/")
        );
        assert_eq!(
            relative(&root, "c:/work/proj/src").as_deref(),
            Some("src/"),
            "a drive letter in either case is the same project"
        );
        assert_eq!(relative(&root, "C:\\work\\proj"), Some(String::new()));
        assert_eq!(relative(&root, "C:\\work\\other"), None);
        assert_eq!(relative(&root, "C:\\work\\project"), None);
    }

    #[test]
    fn a_payload_that_is_not_an_array_of_paths_is_one_warn_not_a_panic() {
        let (host, _guard) = host();
        let folders = collect(&[
            Event::Other {
                kind: EVENT_KIND.into(),
                data: r#"{"not":"an array"}"#.into(),
            },
            Event::Other {
                kind: "files-changed".into(),
                data: r#"["ignored"]"#.into(),
            },
            expanded(&["/project/src"]),
        ]);
        assert_eq!(folders, ["/project/src"], "the good event still counts");
        assert_eq!(
            host.logs()
                .iter()
                .filter(|(_, line)| line.contains("payload ignored"))
                .count(),
            1
        );
    }

    #[test]
    fn a_subscription_that_is_refused_is_one_warn_and_stays_off() {
        // No `events` grant: the host refuses the subscription.
        let _guard = crate::indexer::test_index_lock();
        let host = MockHost::install().with_capabilities(&["project.read"]);
        reset_subscription();
        assert!(!ensure_subscription());
        assert!(
            !subscribed(),
            "a refused subscription is not remembered as done"
        );
        assert!(
            host.logs()
                .iter()
                .any(|(level, line)| *level == LogLevel::Warn
                    && line.contains(&format!("{EVENT_KIND} subscription failed"))),
            "{:?}",
            host.logs()
        );
    }

    #[test]
    fn the_subscription_happens_once_per_process() {
        let _guard = crate::indexer::test_index_lock();
        let _host = MockHost::install().with_capabilities(&["project.read", "events"]);
        reset_subscription();
        assert!(ensure_subscription(), "the first call subscribes");
        assert!(!ensure_subscription(), "the second is a flag read");
        assert!(subscribed());
    }

    /// Puts the process-wide guard back to "never subscribed, nothing refused".
    ///
    /// The refusals have to go with the flag: they are process-wide too, so a
    /// backoff left by one test would put the next test's first try off.
    fn reset_subscription() {
        let mut state = state();
        state.subscribed = false;
        state.retry = Retry::new();
    }

    // -- the guard holds on its own, whatever the caller's pace --------------

    /// Every subscription failure is logged under this prefix, at either level.
    const FAILED_PREFIX: &str = "indexwarm:";

    /// The log lines about the subscription failure, as `(level, message)`.
    fn failure_logs(host: &MockHost) -> Vec<(LogLevel, String)> {
        host.logs()
            .into_iter()
            .filter(|(_, line)| {
                line.starts_with(FAILED_PREFIX) && line.contains("subscription failed")
            })
            .collect()
    }

    /// A host with no `events` grant, a fresh guard and a frozen clock.
    ///
    /// It holds [`crate::indexer::test_index_lock`] for as long as it lives: the
    /// guard is one process-wide `static`, so two of these tests running at the
    /// same time would reset and re-deny each other's state. (The mock host is
    /// thread-local and does not help; the lock is what the rest of the crate
    /// uses for its process-wide stores.)
    struct Refused {
        host: MockHost,
        now: Rc<Cell<u64>>,
        /// Held, never read: dropping it is what releases the lock.
        _lock: crate::views::StateLockGuard,
    }

    impl Refused {
        fn new() -> Self {
            let lock = crate::indexer::test_index_lock();
            let host = MockHost::install().with_capabilities(&["project.read"]);
            reset_subscription();
            Self {
                host,
                now: Rc::new(Cell::new(1_000_000)),
                _lock: lock,
            }
        }

        /// The injected clock: reads the frozen `now`.
        fn clock(&self) -> impl Fn() -> u64 + use<> {
            let now = self.now.clone();
            move || now.get()
        }

        /// Advances the frozen clock and returns the new `now`.
        fn advance(&self, ms: u64) -> u64 {
            self.now.set(self.now.get() + ms);
            self.now.get()
        }
    }

    /// The defect this lane fixes, as a caller that asks far more often than
    /// once per activation would: a guard that only remembered *success* would
    /// dial the host and write the same `Warn` on every one of these ten calls.
    ///
    /// The attempt count is read from the injected `dial`, not inferred from the
    /// mock's subscriptions (it records only successes) nor from the log (the
    /// log line is itself what this lane changes).
    #[test]
    fn a_refused_subscription_is_not_retried_on_every_call() {
        let refused = Refused::new();
        let dials = Cell::new(0);
        let dial = || {
            dials.set(dials.get() + 1);
            host::subscribe(EventKind::ProjectTreeExpanded)
        };
        for _ in 0..10 {
            assert!(!ensure_subscription_with(None, &refused.clock(), &dial));
        }
        assert_eq!(
            dials.get(),
            1,
            "ten calls, one attempt: a refusal is a recorded state"
        );
        let logs = failure_logs(&refused.host);
        assert_eq!(logs.len(), 1, "{logs:?}");
        assert_eq!(logs[0].0, LogLevel::Warn);
        assert!(!subscribed(), "a refusal is not a subscription");
        {
            let current = state();
            assert_eq!(current.retry.failures(), 1, "one refusal was counted");
            assert_eq!(
                current.retry.retry_at(),
                Some(1_000_000 + RETRY_BACKOFF_MS[0]),
                "the next try waits the first tier"
            );
        }
    }

    /// The ladder: 5 s, then 30 s, then 2 min for the third and every later
    /// refusal. The clock is moved to each tier's edge, so the retry moments are
    /// values this test states rather than waits for.
    #[test]
    fn the_retry_backs_off_5s_30s_2min() {
        let refused = Refused::new();
        let dials = Cell::new(0);
        let dial = || {
            dials.set(dials.get() + 1);
            host::subscribe(EventKind::ProjectTreeExpanded)
        };
        let attempt = || ensure_subscription_with(None, &refused.clock(), &dial);
        let refused_at = |ms: u64| {
            refused.advance(ms);
            // Not yet: one millisecond short of the tier.
            refused.now.set(refused.now.get() - 1);
            assert!(!attempt(), "a retry fired before its tier elapsed");
            refused.now.set(refused.now.get() + 1);
        };

        // 1st attempt at the frozen clock's start.
        assert!(!attempt());
        let first = refused.now.get();

        refused_at(5_000);
        assert!(!attempt(), "the 2nd attempt, 5 s after the 1st");
        let second = refused.now.get();
        assert_eq!(second - first, RETRY_BACKOFF_MS[0]);

        refused_at(30_000);
        assert!(!attempt(), "the 3rd attempt, 30 s after the 2nd");
        let third = refused.now.get();
        assert_eq!(third - second, RETRY_BACKOFF_MS[1]);

        refused_at(120_000);
        assert!(!attempt(), "the 4th attempt, 2 min after the 3rd");
        assert_eq!(refused.now.get() - third, RETRY_BACKOFF_MS[2]);

        // The last tier repeats: still 2 min, not more.
        refused_at(120_000);
        assert!(!attempt(), "the cap holds");
        assert_eq!(dials.get(), 5);
    }

    /// A refusal that is not a denial — an older host that does not know the
    /// kind — is paced exactly like a denied grant.
    #[test]
    fn a_failed_subscription_backs_off_like_a_refused_grant() {
        let refused = Refused::new();
        let dials = Cell::new(0);
        let dial = || {
            dials.set(dials.get() + 1);
            Err(Error::Invalid(
                "no event kind project-tree-expanded in this OpenIDEA".to_owned(),
            ))
        };
        for _ in 0..10 {
            assert!(!ensure_subscription_with(None, &refused.clock(), &dial));
        }
        assert_eq!(dials.get(), 1);
        assert_eq!(failure_logs(&refused.host).len(), 1);
    }

    /// The log stays quiet while the same reason comes back: the first refusal
    /// is a `Warn`, a retry refused for the same reason drops to `Debug`, and a
    /// new reason is `Warn` again.
    #[test]
    fn the_same_reason_is_reported_once_at_warn() {
        let refused = Refused::new();
        let dial = || host::subscribe(EventKind::ProjectTreeExpanded);
        assert!(!ensure_subscription_with(None, &refused.clock(), &dial));
        refused.advance(RETRY_BACKOFF_MS[0]);
        assert!(!ensure_subscription_with(None, &refused.clock(), &dial));
        refused.advance(RETRY_BACKOFF_MS[1]);
        assert!(!ensure_subscription_with(None, &refused.clock(), &dial));
        let levels: Vec<LogLevel> = failure_logs(&refused.host)
            .into_iter()
            .map(|(level, _)| level)
            .collect();
        assert_eq!(levels, [LogLevel::Warn, LogLevel::Debug, LogLevel::Debug]);

        // A new reason is news: back to `Warn`, and it becomes the one that is
        // remembered.
        refused.advance(RETRY_BACKOFF_MS[2]);
        assert!(!ensure_subscription_with(None, &refused.clock(), &|| {
            Err(Error::Invalid("host out of event slots".to_owned()))
        }));
        refused.advance(RETRY_BACKOFF_MS[2]);
        assert!(!ensure_subscription_with(None, &refused.clock(), &|| {
            Err(Error::Invalid("host out of event slots".to_owned()))
        }));
        let tail: Vec<LogLevel> = failure_logs(&refused.host)[3..]
            .iter()
            .map(|(level, _)| *level)
            .collect();
        assert_eq!(tail, [LogLevel::Warn, LogLevel::Debug]);
    }

    /// A subscription that landed is final: no later call dials again, whatever
    /// it says — including an activation whose context carries the grant.
    #[test]
    fn a_live_subscription_is_never_dialled_again() {
        let _lock = crate::indexer::test_index_lock();
        let host = MockHost::install().with_capabilities(&["project.read", "events"]);
        reset_subscription();
        let dials = Cell::new(0);
        let dial = || {
            dials.set(dials.get() + 1);
            host::subscribe(EventKind::ProjectTreeExpanded)
        };
        assert!(
            ensure_subscription_with(None, &real_clock, &dial),
            "the first call subscribes"
        );
        for _ in 0..5 {
            assert!(
                !ensure_subscription_with(None, &real_clock, &dial),
                "the rest are a flag read"
            );
        }
        assert!(!ensure_subscription_with(Some(true), &real_clock, &dial));
        assert_eq!(dials.get(), 1, "a live subscription is never re-dialled");
        assert!(subscribed());
        assert!(
            host.subscriptions()
                .contains(&EventKind::ProjectTreeExpanded),
            "the host recorded the subscription"
        );
    }

    /// The late grant. A refusal recorded by the previous instance survives the
    /// host's stop→start (this guard is process-wide), so the activation
    /// context is what lifts it: `events` in the snapshot drops the pending
    /// backoff and the subscription is tried at once.
    #[test]
    fn a_granted_activation_subscribes_at_once_despite_the_backoff() {
        let refused = Refused::new();
        // Refused at activation, as on a host that withheld `events`.
        let denied = Context {
            capabilities: vec!["project.read".to_owned(), "storage".to_owned()],
            ..Context::default()
        };
        assert!(!ensure_subscription_at_activate(&denied));
        assert!(!subscribed());
        // Well inside the first tier: an ordinary call stays put, and stays put
        // by not dialling — the count is what tells "paced" from "tried again".
        refused.advance(1_000);
        assert!(!ensure_subscription());
        assert_eq!(
            state().retry.failures(),
            1,
            "the ordinary call stayed inside the tier instead of dialling again"
        );

        // The user grants `events`; the host stops and starts the plugin, so
        // `activate` runs again with the grant in its context. The mock's
        // ledger is what `host::subscribe` asks.
        let _granted_host =
            MockHost::install().with_capabilities(&["project.read", "events", "storage"]);
        let granted = Context {
            capabilities: vec![
                "project.read".to_owned(),
                "events".to_owned(),
                "storage".to_owned(),
            ],
            ..Context::default()
        };
        assert!(
            ensure_subscription_at_activate(&granted),
            "a granted activation subscribes at once, backoff or not"
        );
        assert!(subscribed());
        // And the ladder is forgotten: the next refusal starts at 5 s.
        assert_eq!(state().retry.failures(), 0);
        assert_eq!(state().retry.retry_at(), None);
    }

    /// The same recovery through `Plugin::activate`, which is the path the host
    /// really takes after a grant change (`set_capability` → stop → start).
    #[test]
    fn a_reactivation_after_the_grant_subscribes_at_once() {
        let _lock = crate::indexer::test_index_lock();
        reset_subscription();
        let mut plugin = crate::Main;
        // Denied: the instance was built without the grant.
        {
            let host = MockHost::install().with_capabilities(&["project.read", "storage"]);
            openidea_plugin::Plugin::activate(&mut plugin, &host.context("plugin")).unwrap();
            assert!(!subscribed(), "a refusal is not a subscription");
            assert!(
                !host
                    .subscriptions()
                    .contains(&EventKind::ProjectTreeExpanded)
            );
        }
        // Granted: the host rebuilt the instance, so `activate` runs again.
        {
            let host =
                MockHost::install().with_capabilities(&["project.read", "events", "storage"]);
            openidea_plugin::Plugin::activate(&mut plugin, &host.context("plugin")).unwrap();
            assert!(
                subscribed(),
                "the backoff must not hold back a granted activation"
            );
            assert!(
                host.subscriptions()
                    .contains(&EventKind::ProjectTreeExpanded),
                "the host recorded the subscription"
            );
        }
    }

    /// An activation whose context does **not** carry the grant is not a licence
    /// to dial, and does not shorten the pending tier either.
    #[test]
    fn an_activation_without_the_grant_keeps_the_backoff() {
        let refused = Refused::new();
        let dials = Cell::new(0);
        let dial = || {
            dials.set(dials.get() + 1);
            host::subscribe(EventKind::ProjectTreeExpanded)
        };
        assert!(!ensure_subscription_with(None, &refused.clock(), &dial));
        assert_eq!(dials.get(), 1);

        refused.advance(1_000);
        assert!(!ensure_subscription_with(
            Some(false),
            &refused.clock(),
            &dial
        ));
        assert_eq!(dials.get(), 1, "still inside the first tier");

        // One millisecond short of the tier: still nothing.
        refused.advance(RETRY_BACKOFF_MS[0] - 1_000 - 1);
        assert!(!ensure_subscription_with(
            Some(false),
            &refused.clock(),
            &dial
        ));
        assert_eq!(dials.get(), 1);
        // The tier elapses: a try happens, whether or not activation asked.
        refused.advance(1);
        assert!(!ensure_subscription_with(
            Some(false),
            &refused.clock(),
            &dial
        ));
        assert_eq!(dials.get(), 2);
    }

    #[test]
    fn forget_drops_both_guards() {
        let (host, _guard) = host();
        host.add_file("/project/src/A.java", "class A { void a() {} }");
        warm(&host.invocation(), &["/project/src".to_string()]);
        assert_eq!(counts(), (1, 0));

        // `cache-clear` empties the indexes and this module's memory together.
        crate::indexer::clear_indexes();
        assert_eq!(counts(), (0, 0));
        let rebuilt = warm(&host.invocation(), &["/project/src".to_string()]);
        assert_eq!(rebuilt.files, 1, "the file is read again: {rebuilt:?}");
        assert_eq!(counts(), (1, 0));
    }
}
