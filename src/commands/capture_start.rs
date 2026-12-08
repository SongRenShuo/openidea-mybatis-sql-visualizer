//! `capture-start`: open the agent's loopback WebSocket capture stream.
//!
//! The argument is the port (optional): it wins over the `capture.port` setting,
//! which wins over [`bridge::DEFAULT_PORT`]. Discovery is a known gap — the
//! agent abandons capture when `port <= 0` — so the output always carries the
//! line telling the user the agent needs `port=`.
//!
//! A dial that is refused because the target application is not running yet is
//! **not** an error: the sandbox gives the plugin a WebSocket client only (the
//! reference owns a `ServerSocket` and the agent dials in), so the plugin must
//! dial out and the agent has to be up first. The click therefore records a
//! waiting state ([`bridge::Waiting`]) and the panel retries on a backoff ladder
//! (2 s, 4 s, 8 s, then 10 s forever — `capture-retry`), which restores "click
//! Capture, then start the app".
//!
//! Thin shell: the session, the frame decoding and the refresh policy live in
//! [`crate::capture`]; this module only parses the port and formats the result.

use std::fmt::Write as _;
use std::sync::{Mutex, MutexGuard, OnceLock};

use openidea_plugin::{Error, Invocation, LogLevel, host};

use crate::capture::bridge::{self, BridgeError};
use crate::capture::ws::MAX_QUEUED_FRAMES;
use crate::commands::common::{self, CliError};
use crate::i18n::t;
use crate::views::log_panel;

/// Matches `[[contributes.commands]] id` in `plugin.toml`.
pub const ID: &str = "capture-start";

/// `log.enhancedCapture` is off, so capture runs on the log-file fallback and
/// the agent port is never dialled (lane W17). Said out loud on purpose: a
/// silent fallback is what made the old empty-state button read as a lie.
pub const KEY_SETTING_OFF: &str = "capture.start.setting_off";
/// Where to turn the switch on. The plugin cannot write its own settings
/// (the platform exposes no write call), so naming the row is all it can do.
pub const KEY_SETTING_OFF_HINT: &str = "capture.start.setting_off_hint";

/// A retry beat that fired but could not dial. The beat used to swallow this
/// failure, so the ladder stopped with nothing in any log; `capture::retry`
/// writes it as a localized WARN and puts the host's own error in the Output
/// tab (lane capture-auto-arm-fix).
pub const KEY_RETRY_FAILED: &str = "capture.start.retry_failed";

/// Dispatch entry. The optional argument is the capture port; without it the
/// `capture.port` setting (default 17890) is used.
pub fn run(ctx: &Invocation, arg: Option<&str>) -> Result<Option<String>, Error> {
    // Asking for capture withdraws an earlier Stop, so a later project still
    // gets its automatic start.
    note_user_start();
    match start(ctx, arg) {
        Ok(text) => {
            settle_current(ctx);
            common::emit(&text)?;
            Ok(None)
        }
        Err(err) => common::fail(err),
    }
}

/// The total budget an **automatic** start must stay inside, in milliseconds
/// (lane capture-budget).
///
/// The host kills a plugin whose activation or event batch overruns 500 ms
/// (`crashed (1), restarting in 1s: timed out after 500ms` in its log), and
/// [`bootstrap`] is reached from all three of those entry points. The probe is
/// the one stage whose cost the plugin cannot bound — a measured 343 ms against
/// a 300 ms request — so the chain adds up what it has spent after the probe and
/// **skips the dial** instead of gambling on the rest: one round without a
/// connection costs the panel's 2 s `capture-retry` tick, while an overrun costs
/// the plugin.
///
/// 400 ms leaves the probe's 120 ms, the first frame and one state push inside
/// the host's 500 ms. A click is not gated: it runs under the command's own 5 s
/// limit, and the user is watching it.
pub const AUTO_START_BUDGET_MS: u64 = 400;

/// One stage of the click-to-state clock (lane W17).
///
/// `host::log` is the only channel a shipped plugin can read back, so each
/// stage writes one line with its own step and the running total: that is what
/// turns "the click takes 2 s" into an owner.
struct Clock {
    /// The line prefix: `capture.start` for the click, `capture.start (auto)`
    /// for [`bootstrap`], so the host log says which of the two chains ran.
    label: &'static str,
    start: u64,
    last: u64,
    /// The total budget this chain has to stay inside, when it has one. Only
    /// the automatic start does: a click runs under the command's own limit.
    budget_ms: Option<u64>,
    /// A frozen "milliseconds since the start", fed straight to the budget
    /// decision. `None` is the real host clock; tests set it so a budget
    /// assertion never depends on how loaded the machine is (this repository
    /// already had `one_hundred_thousand_lines_parse_within_the_budget` go red
    /// under parallel load).
    frozen_elapsed_ms: Option<u64>,
}

impl Clock {
    fn new() -> Self {
        Self::with_label("capture.start", None)
    }

    /// The bootstrap's clock. The click and the automatic start share one chain,
    /// so the stages alone cannot tell them apart — and "not one
    /// `capture-start (auto)` line in the host log" is how this lane's bug read.
    fn auto() -> Self {
        Self::with_label("capture.start (auto)", Some(AUTO_START_BUDGET_MS))
    }

    /// The re-arm after a rebuilt view connection (lane capture-rearm).
    ///
    /// It runs from a view event, and the host kills a plugin whose event batch
    /// overruns 500 ms exactly as it does an activation, so it carries the same
    /// budget the automatic start does. Its own label, because "which of the
    /// three chains dialled" is what a host log has to answer: the click
    /// (`capture.start`), the switch (`capture.start (auto)`) and this one.
    fn rearm() -> Self {
        Self::with_label("capture.start (rearm)", Some(AUTO_START_BUDGET_MS))
    }

    /// The automatic start's clock frozen at `elapsed_ms`: the injected time
    /// source the budget tests use, so "over the line" and "inside the line" are
    /// values a test states rather than something it waits for.
    #[cfg(test)]
    fn fixed(elapsed_ms: u64) -> Self {
        Self {
            frozen_elapsed_ms: Some(elapsed_ms),
            ..Self::auto()
        }
    }

    fn with_label(label: &'static str, budget_ms: Option<u64>) -> Self {
        let now = crate::views::log_panel::now_ms();
        Self {
            label,
            start: now,
            last: now,
            budget_ms,
            frozen_elapsed_ms: None,
        }
    }

    /// "Now" on this clock: the host's clock, or the frozen one a test set.
    fn now(&self) -> u64 {
        match self.frozen_elapsed_ms {
            Some(elapsed) => self.start.saturating_add(elapsed),
            None => crate::views::log_panel::now_ms(),
        }
    }

    /// Milliseconds since this chain started (its entry point, not its first
    /// stage: a bootstrap that spends 300 ms looking for the project has spent
    /// it just the same).
    fn elapsed_ms(&self) -> u64 {
        self.now().saturating_sub(self.start)
    }

    /// The total budget this chain has to stay inside, when it has one. Only the
    /// automatic start does; the click runs under the command's own limit.
    fn budget(&self) -> Option<u64> {
        self.budget_ms
    }

    /// The budget this chain is already past, if any: `Some(budget)` means "do
    /// not dial". `None` for a chain with no budget (the click) and for one that
    /// is still inside it — exactly at the budget is not over it.
    fn spent_budget(&self) -> Option<u64> {
        let budget = self.budget_ms?;
        (self.elapsed_ms() > budget).then_some(budget)
    }

    fn mark(&mut self, stage: &str) {
        let now = self.now();
        let step = now.saturating_sub(self.last);
        let total = now.saturating_sub(self.start);
        host::log(
            LogLevel::Warn,
            &format!("{}: {stage} took {step} ms (t+{total} ms)", self.label),
        );
        self.last = now;
    }
}

fn start(ctx: &Invocation, arg: Option<&str>) -> Result<String, CliError> {
    let mut clock = Clock::new();
    // Stage 1: the port (argument, then `capture.port`, then the default).
    let port = resolve_port(arg)?;
    clock.mark("settings");
    // Stage 2: the project handle.
    let project = common::project(ctx)?;
    clock.mark("project");
    connect(&project, port, &mut clock)
}

/// The port, from the argument then `capture.port` then [`bridge::DEFAULT_PORT`].
fn resolve_port(arg: Option<&str>) -> Result<u16, CliError> {
    let setting = host::setting_number(bridge::PORT_SETTING).map(|value| value as i64);
    bridge::resolve_port(arg, setting).map_err(|error| CliError::new(error.key, error.detail))
}

/// The chain after the port and the project handle: enhanced gate, first frame,
/// subscription, port window, dial. **One** implementation, because
/// [`auto_start_on_activate`] must start capture exactly the way the click does —
/// a second copy is how the two drift apart.
///
/// `port` is the **first** port of the window (lane capture-port-range): the
/// agent binds the first free one from there, so the chain probes and dials the
/// candidates in order until one answers as this plugin's agent.
fn connect(
    project: &openidea_plugin::Project,
    port: u16,
    clock: &mut Clock,
) -> Result<String, CliError> {
    connect_with(project, port, clock, bridge::capture_url)
}

/// [`connect`] with the URL builder handed in — the same seam
/// [`bridge::dial_scanning`] and [`bridge::retry_with`] have, for the same
/// reason: production dials `ws://` on loopback, which the mock host refuses
/// (it only accepts `wss://`), so a test that has to prove "the re-arm really
/// reconnected" needs its own scheme. Nothing else about the chain changes.
fn connect_with(
    project: &openidea_plugin::Project,
    port: u16,
    clock: &mut Clock,
    url_of: impl Fn(u16) -> String,
) -> Result<String, CliError> {
    let mut out = String::new();

    // Lane W17: `log.enhancedCapture` is a real switch now. Off means "do not
    // dial the agent at all", and it is said out loud.
    if !bridge::enhanced_enabled() {
        let _ = writeln!(
            out,
            "-- capture-start: {} [{}]",
            t(KEY_SETTING_OFF),
            KEY_SETTING_OFF
        );
        let _ = writeln!(
            out,
            "-- {} [{}]",
            t(KEY_SETTING_OFF_HINT),
            KEY_SETTING_OFF_HINT
        );
        common::push_view_best_effort(log_panel::VIEW_ID, log_panel::push_state());
        return Ok(out);
    }

    // The click's first frame (lane W19): paint "capture is on, waiting for the
    // application" before the probe and the dial. Both of those spend the host's
    // budget (the probe up to `PROBE_TIMEOUT_MS`, a refused dial up to 4.75 s),
    // and until this push the button sits on "Connecting…" for that whole time.
    // The frame carries no reason yet; the probe's answer overwrites it.
    //
    // The wait belongs to **this** project (lane waiting-per-project): the key is
    // the project root, so a start in one window cannot paint over the other
    // window's pending start.
    let key = bridge::WaitKey::of_project(project);
    if bridge::waiting_in(&key).is_none() {
        bridge::mark_connecting(&key, port);
        common::push_view_best_effort(log_panel::VIEW_ID, log_panel::push_state());
    }
    clock.mark("first-frame");

    // Subscribe before connecting: the first `websocket-ready` can arrive with
    // the very first frame, and an unsubscribed event is lost.
    let subscribed = bridge::ensure_websocket_subscription();
    let subscription = if subscribed {
        "subscribed"
    } else if bridge::websocket_subscription_active() {
        "already subscribed"
    } else {
        "unavailable (events denied?)"
    };
    clock.mark("subscribe");

    // The port window (lane capture-port-range): the agent binds the first free
    // port from `port`, so the chain walks the window probing each candidate and
    // dialling the one that answers. The probe stays in front of the dial (a dial
    // with no listener spends the host's whole handshake budget), and the
    // automatic start's budget gate (lane capture-budget) moved inside the scan,
    // to the two points where a cost begins: the probe of a *new* candidate and
    // the dial. Losing one round is what the panel's 2 s tick absorbs;
    // overrunning the host's 500 ms kill line is what costs the plugin.
    let scan = bridge::dial_scanning(project, port, port, url_of, || {
        clock.spent_budget().is_some()
    });
    clock.mark("dial");
    match scan {
        bridge::Scan::Connected {
            port: found,
            socket,
            tried,
        } => {
            bridge::clear_waiting(&key);
            let _ = writeln!(
                out,
                "-- capture-start: {} [{}] (socket {socket}, websocket-ready: {subscription})",
                connected_text(found),
                bridge::KEY_CONNECTED,
            );
            // The port moved: say which one answered and which ones did not, so
            // a panel reading "17891" is explained where the user is looking.
            if !tried.is_empty() {
                let _ = writeln!(
                    out,
                    "-- capture-start: {} [{}] (tried: {})",
                    deferred_text(port, found),
                    bridge::KEY_DEFERRED,
                    tried_text(&tried),
                );
            }
            let _ = writeln!(
                out,
                "-- limits: {} frames per drain, {MAX_QUEUED_FRAMES} staged, 8 connections per plugin",
                crate::capture::ws::HOST_DRAIN_LIMIT
            );
            let _ = writeln!(
                out,
                "-- agent: start the JVM with `port={port}`; the agent does not report on port 0 [{}]",
                bridge::KEY_GUIDANCE
            );
            // The page starts its drain tick only once a state push tells it the
            // socket is up. The command may be run from the palette rather than
            // the panel's button, and then nothing else would push: frames would
            // arrive into the host's queue with no poll asking for them.
            common::push_view_best_effort(log_panel::VIEW_ID, log_panel::push_state());
            Ok(out)
        }
        bridge::Scan::AlreadyConnected => {
            bridge::clear_waiting(&key);
            let stats = bridge::Stats::current();
            let _ = writeln!(
                out,
                "-- capture-start: already connected on port {} [{}]",
                stats.port.unwrap_or(port),
                bridge::KEY_ALREADY_CONNECTED
            );
            Ok(out)
        }
        bridge::Scan::Denied { capability } => {
            // The one fallback that is allowed, and it is spelled out: the grant
            // is missing, here is the way to it, and the log channel still works.
            // Waiting cannot fix it — the grant ledger does not change while the
            // panel ticks.
            bridge::clear_waiting(&key);
            let text = denied_text(&capability);
            let _ = writeln!(
                out,
                "-- capture-start: {} [{}] ({capability})",
                text,
                bridge::KEY_DENIED,
            );
            let _ = writeln!(
                out,
                "-- agent: start the JVM with `port={port}` [{}]",
                bridge::KEY_GUIDANCE
            );
            common::push_view_best_effort(log_panel::VIEW_ID, log_panel::push_state());
            common::notify_denied(&text);
            Ok(out)
        }
        bridge::Scan::Paused { next, tried, .. } => {
            // The automatic start ran out of its budget mid-window: record where
            // the next round starts instead of gambling on the rest.
            let budget_ms = clock.budget().unwrap_or(AUTO_START_BUDGET_MS);
            let error = BridgeError::Budget {
                elapsed_ms: clock.elapsed_ms(),
                budget_ms,
            };
            let waiting = bridge::mark_waiting(&key, port, next, tried, false, false, &error);
            let _ = writeln!(
                out,
                "-- capture-start: {} [{}] ({})",
                waiting_text(&waiting),
                bridge::KEY_WAITING,
                waiting.last_error,
            );
            let _ = writeln!(out, "-- {} [{}]", t(bridge::KEY_BUDGET), bridge::KEY_BUDGET);
            let _ = crate::views::log_panel::push_state();
            Ok(out)
        }
        bridge::Scan::Exhausted {
            tried,
            answered,
            last,
        } => {
            // The whole window was walked and none of it is this plugin's agent.
            // Both ends are named, and the two ways out are spelled out; the
            // panel's 2 s tick keeps re-scanning from the first port, because the
            // target application may still be starting.
            //
            // `answered` separates the two readings of "walked": a window where
            // something else holds every port is taken, a window where nothing
            // answered at all is simply waiting for the application.
            let waiting =
                bridge::mark_waiting(&key, port, port, tried, true, !answered.is_empty(), &last);
            let _ = writeln!(
                out,
                "-- capture-start: {} [{}] ({})",
                waiting_text(&waiting),
                bridge::KEY_WAITING,
                waiting.last_error,
            );
            let _ = writeln!(
                out,
                "-- capture-start: {} [{}]",
                range_busy_text(waiting.first, waiting.last),
                bridge::KEY_RANGE_BUSY,
            );
            // Lane agent-hello-gate: the window was not empty — something
            // accepted the upgrade on the agent's path and never said `HELLO`.
            // That reading is the opposite of "nothing is listening yet", and it
            // is the one that sends a reader looking at the wrong application, so
            // it is said in the user's language instead of only in the machine
            // detail above (which is English on purpose).
            if waiting.last_key == bridge::KEY_NOT_OUR_AGENT {
                // The port named is one something really answered on (the first
                // of them), not the window: "somebody is on 17890" is what the
                // reader has to act on.
                let port = answered.first().copied().unwrap_or(port);
                let _ = writeln!(
                    out,
                    "-- capture-start: {} [{}]",
                    t(bridge::KEY_NOT_OUR_AGENT).replace("{port}", &port.to_string()),
                    bridge::KEY_NOT_OUR_AGENT,
                );
            }
            let _ = writeln!(
                out,
                "-- agent: start the JVM with `port={port}`; the panel retries on a 2 s → 10 s backoff [{}]",
                bridge::KEY_GUIDANCE
            );
            let _ = crate::views::log_panel::push_state();
            Ok(out)
        }
    }
}

/// The panel's 「启用增强捕获」 entry (lane W17, choice A).
///
/// The platform gives a plugin no way to write its own setting, so "flip the row
/// to true" stays the user's step; what this entry can do is the part that
/// matters — dial the agent channel now, and when the permission is missing say
/// so with the grant entry instead of falling back in silence.
pub fn request_enhanced(ctx: &Invocation) -> Result<Option<String>, Error> {
    if bridge::enhanced_enabled() {
        return run(ctx, None);
    }
    // The switch is off: naming it and opening that page is the honest answer.
    // Dialling anyway would make the stored row a lie, which is exactly the
    // complaint this lane started from.
    let mut out = String::new();
    let _ = writeln!(
        out,
        "-- capture-start: {} [{}]",
        t(KEY_SETTING_OFF),
        KEY_SETTING_OFF
    );
    let _ = writeln!(
        out,
        "-- {} [{}]",
        t(KEY_SETTING_OFF_HINT),
        KEY_SETTING_OFF_HINT
    );
    let _ = host::open_settings(Some("sql-log"));
    common::emit(&out)?;
    common::push_view_best_effort(log_panel::VIEW_ID, log_panel::push_state());
    Ok(None)
}

// ---------------------------------------------------------------------------
// `log.autoCaptureOnStart`: start capture for a project that is really there
// ---------------------------------------------------------------------------
//
// The row says "start listening when the project starts"; lane W47 wired it to
// `Plugin::activate`, and the host does not call `activate` per project. The
// manifest declares no `on-startup-finished` (`plugin.toml:34`), so the host
// builds the runtime on the first code call and reuses it for the rest of the
// session (`ide-host/src/plugins/mod.rs`, `ensure_active`: a live actor is
// returned without calling `activate` again). `activate` therefore runs exactly
// once, at whatever moment the host first needed this plugin's code — usually
// *before* a project is mounted (one provider or view call during window
// construction is enough), and never again once the project is there.
//
// So this is a bootstrap, not an activation hook: activation, every command and
// every event batch ask for it (the `file-opened` subscription below is what
// turns "the user opened a file of the project" into a wake-up), and it starts
// capture **at most once per project root** so a command loop cannot dial twice.

/// Project key standing for "any project": what a stop click settles when the
/// window it came from names no project.
const ANY_PROJECT: &str = "*";

/// What the bootstrap has already done, per project root.
#[derive(Default)]
struct AutoStart {
    /// The projects the hook started capture for or reported a refusal for.
    ///
    /// A **set**, not one slot: two windows open means the bootstrap alternates
    /// between two roots, and a single slot made them overwrite each other —
    /// A settles, B does not match and starts, which overwrites the slot with B,
    /// so A starts again on the next event. On a real machine that read as
    /// "capture keeps restarting and the Stop button does nothing".
    settled: std::collections::HashSet<String>,
    /// The user pressed Stop (or ran `capture-stop`): no project is started
    /// automatically until they ask for capture again. A stop that only settled
    /// one root lost to the other window on the very next event.
    stopped_by_user: bool,
    /// The user **wants** capture running: a click, a keybinding, the empty
    /// state's 「启用增强捕获」, or a `log.autoCaptureOnStart` start that actually
    /// ran. This is the standing intent, not the session state — which is the
    /// whole point (lane capture-rearm): a session can die without the intent
    /// dying with it, and the intent is the only thing that can tell
    /// "the panel's view connection was rebuilt, put capture back" apart from
    /// "the user turned capture off".
    ///
    /// Deliberately a flag of its own rather than `!stopped_by_user`:
    /// `stopped_by_user` starts out `false` for a process where capture was
    /// never started, so the negation would read "wanted" on a fresh session.
    desired_running: bool,
    /// The "no project is open" reason was written for this episode: one line
    /// per episode, not one per command or per event batch.
    no_project_reported: bool,
}

static AUTO_START: OnceLock<Mutex<AutoStart>> = OnceLock::new();

fn auto_start_slot() -> MutexGuard<'static, AutoStart> {
    let mutex = AUTO_START.get_or_init(|| Mutex::new(AutoStart::default()));
    mutex
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// `log.autoCaptureOnStart`: start capture for the project open right now.
///
/// The one entry every chance goes through — activation, every command, every
/// event batch (see the block comment above). Returns `true` only when this call
/// actually started the chain; the switch being off (the default), a project
/// that is already settled, and "no project open yet" all return `false`.
///
/// Outcomes, and why each one is what it is:
///
/// - **off**: silent and stateless, so turning the switch on later in the same
///   session still gets its chance;
/// - **no project yet**: the reason is written once per episode (Output tab and
///   one WARN, which is what the host keeps) and the hook stays un-settled — the
///   next chance, i.e. the project appearing, starts capture;
/// - **the chain ran** (connected, waiting for the application, denied, or the
///   enhanced-channel switch off): settled for that project, one attempt only.
///   The chain's own waiting state keeps retrying the dial; a second bootstrap
///   would just spend the probe again.
pub fn bootstrap() -> bool {
    // The clock starts here, at the entry point, not at the first stage: the
    // budget is about how long the host is kept waiting, and finding the project
    // is part of that (lane capture-budget).
    let mut clock = Clock::auto();
    bootstrap_with(&mut clock)
}

/// [`bootstrap`] with its clock handed in: the automatic start's budget needs an
/// injectable time source, or "over 400 ms" could only be tested by making a
/// test wait for 400 ms (and by going red whenever the machine is loaded).
fn bootstrap_with(clock: &mut Clock) -> bool {
    if !crate::settings::auto_capture_on_start() {
        return false;
    }
    // Wake on the first file of a project being opened: the host has no
    // project-open event, and without this a window that already shows the panel
    // would only notice the project on the next command.
    let _ = bridge::ensure_project_subscription();

    let project = match auto_project() {
        Ok(project) => project,
        Err(error) => return report_auto_once(&error),
    };
    let key = project.root().unwrap_or_else(|_| ANY_PROJECT.to_string());
    {
        let state = auto_start_slot();
        if state.stopped_by_user
            || state.settled.contains(&key)
            || state.settled.contains(ANY_PROJECT)
        {
            return false;
        }
    }
    // The one line that makes an auto start findable in the host log whatever
    // the dial does next: "no `capture-start (auto)` line at all" is exactly how
    // the bug behind this lane looked.
    host::log(
        LogLevel::Warn,
        &format!("-- capture-start (auto): starting for {key}"),
    );
    // A start that got past the Stop gate is the user's standing intent: the
    // switch says "listen when the project starts", so a later view rebuild has
    // something to restore (lane capture-rearm). Set here and not earlier: the
    // `stopped_by_user` return above must not be overridden by a hook that only
    // ran because the user opened a file.
    auto_start_slot().desired_running = true;
    // The activation context serves no window (`auto_project` says so), and
    // `host::schedule` delivers a beat to the window of the call that armed it.
    // A beat armed here would be accepted by the host and then never delivered —
    // the real-machine bug that opened lane capture-auto-arm-fix: the panel sat
    // on "retry in 2 s" for 94 minutes with no dial. So a windowless chance
    // records the wait and defers the first beat to the panel's `ready`
    // (`retry::ensure_armed`); a chance that does belong to a window — a command
    // or an event batch — arms it right away, exactly as the click does.
    let windowless = host::invoking_project().is_none();
    let started = match resolve_port(None) {
        Ok(port) => {
            clock.mark("settings");
            let _deferred = windowless.then(crate::capture::retry::defer_arm);
            match connect(&project, port, clock) {
                Ok(text) => {
                    let _ = common::emit(&text);
                    true
                }
                Err(error) => report_auto(&error),
            }
        }
        Err(error) => report_auto(&error),
    };
    // Settled whether or not capture came up: one attempt per project.
    let mut state = auto_start_slot();
    state.settled.insert(key);
    state.no_project_reported = false;
    started
}

/// A stop click turns the automatic start off for the whole session, so the
/// bootstrap never re-dials capture the user just turned off.
///
/// Per project is not enough: with two windows open, the other project's next
/// `file-opened` was a fresh root and started capture again — the Stop button
/// looked dead (and its own shortcut, which is the same command, looked dead
/// too). Stopping is a decision about the session, not about one window.
pub fn note_user_stop() {
    let mut state = auto_start_slot();
    state.stopped_by_user = true;
    // The explicit stop is the one thing that clears the standing intent, and it
    // is why a rebuilt view connection must not put capture back: "I turned it
    // off" outlives a webview reload (lane capture-rearm). `capture-stop` calls
    // this before it touches the session, so a stop that finds nothing open
    // still counts as the decision.
    state.desired_running = false;
    state.no_project_reported = false;
}

/// The user asked for capture again (click or keybinding): the stop decision is
/// withdrawn, and the project that just started needs no second probe.
pub fn note_user_start() {
    let mut state = auto_start_slot();
    state.stopped_by_user = false;
    state.desired_running = true;
    state.no_project_reported = false;
}

/// Whether the user still wants capture running (lane capture-rearm).
///
/// `true` after a click / keybinding / the empty state's entry, and after an
/// automatic start that got past the Stop gate; `false` from a fresh process and
/// after an explicit stop. The session's own state is **not** part of this
/// answer — that is the point: a socket can die while the intent survives, and
/// the rebuilt view connection is what turns the intent back into a session.
pub fn desired_running() -> bool {
    auto_start_slot().desired_running
}

/// Clears the process-wide hook state. Tests share [`AUTO_START`] and run in
/// parallel, so a test that counts `capture-start (auto)` lines has to start
/// from a known state: another test's Stop would otherwise read as "the switch
/// is on but nothing started".
#[cfg(test)]
pub fn reset_auto_start_state() {
    let mut state = auto_start_slot();
    state.settled.clear();
    state.stopped_by_user = false;
    state.desired_running = false;
    state.no_project_reported = false;
}

/// The click settles the project too: the bootstrap must not spend a second
/// probe on a project `capture-start` already runs for. A click that names no
/// project changes nothing.
fn settle_current(ctx: &Invocation) {
    let Some(key) = ctx.project().and_then(|project| project.root().ok()) else {
        return;
    };
    let mut state = auto_start_slot();
    state.settled.insert(key);
}

#[cfg(test)]
pub(crate) fn reset_auto_start_for_tests() {
    *auto_start_slot() = AutoStart::default();
}

/// The project an automatic start belongs to.
///
/// The invoking window's project wins (a command or an event serves one window),
/// which `host::invoking_project` answers; activation serves no window, so the
/// first open project is used — the choice `views::workbench` already makes when
/// it lists files. "No project open" is a failure with a reason, never a silent
/// no-op.
fn auto_project() -> Result<openidea_plugin::Project, CliError> {
    if let Some(project) = host::invoking_project() {
        return Ok(project);
    }
    host::projects()
        .map_err(|error| CliError::new(common::KEY_NO_PROJECT, error.to_string()))?
        .into_iter()
        .next()
        .ok_or_else(|| CliError::new(common::KEY_NO_PROJECT, "no project is open in this window"))
}

/// [`report_auto`], once per "no project" episode: a command loop without a
/// project must not rewrite the Output tab or the host log on every call.
fn report_auto_once(error: &CliError) -> bool {
    {
        let mut state = auto_start_slot();
        if state.no_project_reported {
            return false;
        }
        state.no_project_reported = true;
    }
    report_auto(error)
}

/// Writes an automatic start's failure where it can be read: the Output tab (the
/// reason sits there for the first click to find) and one WARN line, since the
/// host's own log keeps WARN and above. Returns `false`: nothing started.
fn report_auto(error: &CliError) -> bool {
    let line = format!(
        "-- capture-start (auto): {} [{}]\n",
        error.detail, error.key
    );
    let _ = common::emit(&line);
    host::log(LogLevel::Warn, line.trim_end());
    false
}

/// The localized "waiting for the target application" sentence.
///
/// `{port}` carries the whole window once the scan walked it (`17890–17899`), so
/// one sentence covers both "waiting on the port we asked for" and "nothing in
/// the window answered" without inventing a second phrasing.
fn waiting_text(waiting: &bridge::Waiting) -> String {
    t(bridge::KEY_WAITING).replace("{port}", &waiting.range_text())
}

/// The localized "denied, here is what still works" sentence.
fn denied_text(capability: &str) -> String {
    t(bridge::KEY_DENIED).replace("{capability}", capability)
}

/// The localized "connected" sentence.
fn connected_text(port: u16) -> String {
    t(bridge::KEY_CONNECTED).replace("{port}", &port.to_string())
}

/// The localized "the agent was found further along the window" sentence.
fn deferred_text(first: u16, port: u16) -> String {
    // Two directions, two sentences. `port < first` is the fallback: the window
    // above the setting was walked with nothing answering, and the scan went on
    // to the port the agent manifest pins — nothing was "taken" there, so the
    // forward sentence would be a lie (2026-12-07: the bar read
    // "已顺延到端口 17890（17891 被占用）" with 17891 empty).
    if port < first {
        return t(bridge::KEY_DEFERRED_BACKWARD)
            .replace("{first}", &first.to_string())
            .replace("{port}", &port.to_string());
    }
    t(bridge::KEY_DEFERRED)
        .replace("{first}", &first.to_string())
        .replace("{last}", &bridge::port_window_end(first).to_string())
        .replace("{port}", &port.to_string())
}

/// The localized "nothing in the window answered, here is what to do" sentence.
fn range_busy_text(first: u16, last: u16) -> String {
    t(bridge::KEY_RANGE_BUSY)
        .replace("{first}", &first.to_string())
        .replace("{last}", &last.to_string())
}

/// The ports a round probed, as the Output line lists them.
fn tried_text(tried: &[u16]) -> String {
    tried
        .iter()
        .map(u16::to_string)
        .collect::<Vec<_>>()
        .join(", ")
}

/// One quiet reconnect for the panel's 2 s tick (`capture-retry`).
///
/// While the dial keeps being refused nothing is printed — the panel would
/// otherwise rewrite the Output tab twice a second; the attempt count and the
/// reason ride the panel state instead. A dial that succeeds prints the
/// "connected" line once, and a refusal retrying cannot fix (an invalid port)
/// clears the wait so the loop stops and the real reason is shown.
pub fn retry(ctx: &Invocation) -> Result<(), Error> {
    // The project comes **first**: the wait this tick is allowed to dial is that
    // project's wait (lane waiting-per-project), and a context that names no
    // project is the one failure this function reports (the beat's WARN + Output
    // line). Asking "is anything waiting" first would answer for some other
    // project and then dial one nobody asked about.
    let project = common::project(ctx)
        .map_err(|error| Error::Failed(format!("{}: {}", error.key, error.detail)))?;
    if bridge::waiting_for(&project).is_none() {
        return Ok(());
    }
    match bridge::retry(&project) {
        Ok(None) => {
            let stats = bridge::Stats::current();
            let port = stats.port.unwrap_or(bridge::DEFAULT_PORT);
            common::emit(&format!(
                "-- capture-start: {} [{}]\n",
                connected_text(port),
                bridge::KEY_CONNECTED,
            ))?;
            // The tick walks the window too, so it can land on a port the start
            // did not ask for. The session records where the scan began, which is
            // the same fact the click's own line states.
            if let Some(first) = stats.port_first.filter(|first| *first != port) {
                common::emit(&format!(
                    "-- capture-start: {} [{}] (scan started at {first})\n",
                    deferred_text(first, port),
                    bridge::KEY_DEFERRED,
                ))?;
            }
        }
        // Still refused: the state carries the new attempt count and reason.
        Ok(Some(_)) => {}
        Err(error) => {
            // A denial ends the tick loop (`bridge::retry` cleared the wait):
            // say so in the user's language with the fallback that still
            // works, not as a bare host error string.
            if let Some(capability) = bridge::denied_capability(&error) {
                common::emit(&format!(
                    "-- capture-start: {} [{}] ({capability})\n",
                    denied_text(&capability),
                    bridge::KEY_DENIED,
                ))?;
            } else {
                common::emit(&format!(
                    "-- capture-start: {} [{}]\n",
                    error.detail(),
                    error.message_key()
                ))?;
            }
        }
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// A rebuilt view connection: put capture back (lane capture-rearm)
// ---------------------------------------------------------------------------
//
// The panel is a `plugin view`, so the host hands it a webview. Replacing that
// webview (a CDP reload, an IDE view refresh) takes every WebSocket the plugin
// had open on it down with it — the capture socket included. The host answers
// `unknown WebSocket connection` for both kinds of connection, and the capture
// half is the one that reaches the log as
// `capture: capture.ws.host_error …` ([`bridge::on_websocket_ready`]); a refused
// *view* push is a different line (`view.push.degraded`, lane P22).
//
// Nothing puts capture back on its own. The retry ladder only runs while a
// *waiting* start exists (`crate::capture::retry`), and a session that had
// connected has none; the panel cannot ask either, because its 500 ms drain tick
// only starts after the state frame that says `agent_connected` — the very frame
// it just lost. So the only surviving signal is the page's own handshake:
// `ready`, posted once per page load (`web/log-panel.html`) and arriving **over
// the new connection**, which is what makes receiving it a proof that the view is
// live again rather than a hope.
//
// Acting on `ready` is what has to be careful, not noticing it: the same message
// arrives on a plain first load, on a tool window being shown again, and after
// the user pressed Stop. Hence the ordered gates below, the first of which is the
// one the whole lane turns on — an explicit stop is a decision about the session,
// so a rebuilt connection must never quietly undo it.

/// The page's handshake arrived, so its connection is new (lane capture-rearm).
///
/// Called from the panel's `ready` / `page` arm **before** the state push, so the
/// frame the page repaints from already carries the re-armed session.
///
/// Quiet on purpose in every branch but the dial: a `ready` arrives on every
/// panel load, and one WARN line per load about a decision that was never in
/// question ("nobody asked for capture") is noise. The skip lines exist for the
/// case a reader has to explain — "capture was wanted, and it still did not come
/// back" — and they name the gate that stopped it.
pub fn rearm_after_view_rebuild(ctx: &Invocation) {
    rearm_with(ctx, bridge::capture_url);
}

/// [`rearm_after_view_rebuild`] with the URL builder handed in (the same seam
/// [`connect_with`] has, and for the same reason: the mock host refuses `ws://`).
fn rearm_with(ctx: &Invocation, url_of: impl Fn(u16) -> String) {
    // Gate 1 — the user's standing intent. `false` is the default of a fresh
    // process and the state an explicit Stop leaves behind; both mean "there is
    // nothing to restore", and the second one is the semantics this lane must not
    // break. Silent: this is the ordinary case.
    if !desired_running() {
        return;
    }
    // Gate 2 — the ladder already owns the dial. It re-dials on its own beats, so
    // a second chain here would fight it for the one process-wide session.
    if bridge::waiting().is_some() {
        rearm_note("skipped: the retry ladder is already dialling");
        return;
    }
    // Gate 3 — the channel is switched off. `connect` would refuse to dial and
    // rewrite the Output tab with the reason on every panel load; say it once, in
    // the host log, and leave the tab alone.
    if !bridge::enhanced_enabled() {
        rearm_note(&format!("skipped: `{}` is off", bridge::ENHANCED_SETTING));
        return;
    }
    // Gate 4 — a recorded denial. No amount of re-dialling changes the grant
    // ledger, and the panel already carries the 「去授权」 entry that does.
    if let Some(capability) = bridge::denial() {
        rearm_note(&format!("skipped: the dial is denied ({capability})"));
        return;
    }
    // Gate 5 — the socket still answers. `Stats::connected` cannot answer this:
    // it only turns false once a drain has failed, so a reloaded webview leaves a
    // stale `true` behind. One drain turns it into an answer, and a live session
    // needs nothing but the state push the caller is about to make anyway.
    if bridge::verify_session() {
        rearm_note("skipped: the capture socket still answers (only the view broke)");
        return;
    }
    // Gate 6 — capture was on, the user never stopped it, and the socket is gone:
    // dial it again, exactly the way the click does.
    let mut clock = Clock::rearm();
    let project = match common::project(ctx) {
        Ok(project) => project,
        Err(error) => {
            rearm_note(&format!("cannot re-dial: {} [{}]", error.detail, error.key));
            return;
        }
    };
    let port = match resolve_port(None) {
        Ok(port) => port,
        Err(error) => {
            rearm_note(&format!("cannot re-dial: {} [{}]", error.detail, error.key));
            return;
        }
    };
    clock.mark("settings");
    rearm_note(&format!(
        "the panel's view connection was rebuilt and the capture socket is gone; re-dialling port {port}"
    ));
    let text = match connect_with(&project, port, &mut clock, url_of) {
        Ok(text) => text,
        Err(error) => format!(
            "-- capture-start (rearm): {} [{}]\n",
            error.detail, error.key
        ),
    };
    // Appended, never `common::emit`: that clears the Output tab first, and an
    // automatic recovery must not wipe the block the user is reading.
    let _ = host::output_append(common::CHANNEL, &common::capped(&text));
}

/// One greppable line for the re-arm's decisions.
///
/// No message key: nothing here is user-facing (the Output tab carries the
/// dial's own localized lines), and a `capture.*`-shaped literal would read as a
/// key to `i18n`'s scanner. The `(rearm)` marker is what tells the three chains
/// apart in a host log — `capture.start`, `capture.start (auto)`, this one.
fn rearm_note(body: &str) {
    host::log(LogLevel::Warn, &format!("-- capture-start (rearm): {body}"));
}

#[cfg(test)]
mod tests {
    use super::*;
    use openidea_plugin::mock::MockHost;
    use std::rc::Rc;

    #[test]
    fn commands_capture_start_rejects_an_invalid_port() {
        let host = MockHost::install();
        // `run` now pushes the panel state; `test_guard()` already holds that lock.
        let _guard = crate::capture::bridge::test_guard();
        let err = run(&host.invocation(), Some("not-a-port")).unwrap_err();
        assert!(
            matches!(err, Error::Failed(ref text) if text.contains(bridge::KEY_BAD_PORT)),
            "{err:?}"
        );
        assert!(
            host.output()[common::CHANNEL].contains(bridge::KEY_BAD_PORT),
            "the Output tab explains the rejected port"
        );
    }

    #[test]
    fn commands_capture_start_uses_the_setting_when_no_argument_is_given() {
        // The probe needs the loopback grant; without it the branch is `denied`.
        let host =
            MockHost::install().with_capabilities(&["project.read", "events", "net:127.0.0.1"]);
        // `run` now pushes the panel state; `test_guard()` already holds that lock.
        let _guard = crate::capture::bridge::test_guard();
        host.set_setting(bridge::PORT_SETTING, "17891");
        // The mock refuses the `ws://` dial, so this is the waiting path: the
        // command still succeeds and the port comes from the setting.
        let out = run(&host.invocation(), None).unwrap();
        assert!(out.is_none(), "the text goes to the Output channel");
        let text = &host.output()[common::CHANNEL];
        assert!(!text.contains(bridge::KEY_BAD_PORT), "{text}");
        let waiting = bridge::waiting().expect("a refused dial waits");
        assert_eq!(waiting.port, 17891, "the setting picked the port");
    }

    #[test]
    fn a_refused_dial_waits_instead_of_failing() {
        // The sandbox has no listening socket and the agent has to be up first:
        // a refused dial must not turn the click into an error. Lane W17 puts a
        // port probe in front of the dial (120 ms since lane capture-budget), so
        // the recorded reason is the probe's, not the host's handshake error.
        let host =
            MockHost::install().with_capabilities(&["project.read", "events", "net:127.0.0.1"]);
        // `run` now pushes the panel state; `test_guard()` already holds that lock.
        let _guard = crate::capture::bridge::test_guard();
        assert!(bridge::waiting().is_none(), "a clean baseline");

        let out = run(&host.invocation(), Some("17890")).unwrap();
        assert!(out.is_none());
        let text = &host.output()[common::CHANNEL];
        assert!(text.contains(bridge::KEY_WAITING), "{text}");
        // Lane capture-port-range: "waiting" now names the whole window, because
        // the chain walked all ten ports before saying nobody is home.
        assert!(
            text.contains(&t(bridge::KEY_WAITING).replace("{port}", "17890–17899")),
            "the line names the window and the wait: {text}"
        );
        assert!(
            text.contains(bridge::KEY_RANGE_BUSY),
            "and it says the window is taken, not just that one port is: {text}"
        );
        assert!(
            text.contains("nothing answered on 127.0.0.1:17899"),
            "the refusal reason sits in parentheses and names the last probe: {text}"
        );

        let waiting = bridge::waiting().expect("the wait is recorded");
        // The window was walked, so the next round starts over at the first port
        // — a snapshot, not a verdict.
        assert_eq!(waiting.port, 17890);
        assert_eq!((waiting.first, waiting.last), (17890, 17899));
        assert!(waiting.exhausted, "the whole window was tried");
        assert_eq!(waiting.tried, bridge::port_window(17890));
        assert_eq!(waiting.attempts, 1);
        assert!(!waiting.last_error.is_empty(), "the reason is kept");
        assert!(!waiting.last_key.is_empty(), "the key is kept");
    }

    #[test]
    fn a_disabled_switch_never_dials_the_agent() {
        // Lane W17: `log.enhancedCapture` off means "log fallback, no agent
        // dial" — and the Output says so instead of starting a silent wait.
        let host = MockHost::install();
        let _guard = crate::capture::bridge::test_guard();
        host.set_setting(bridge::ENHANCED_SETTING, "false");
        assert!(bridge::waiting().is_none(), "a clean baseline");

        let out = run(&host.invocation(), Some("17890")).unwrap();
        assert!(out.is_none());
        let text = &host.output()[common::CHANNEL];
        assert!(text.contains(KEY_SETTING_OFF), "{text}");
        assert!(
            !text.contains(bridge::KEY_WAITING),
            "no dial, so no waiting state: {text}"
        );
        assert!(
            bridge::waiting().is_none(),
            "the switch is off: the agent port must not be touched"
        );
    }

    #[test]
    fn the_first_frame_does_not_count_as_a_refused_dial() {
        // Lane W19: `start` paints a provisional wait before the probe so the
        // button settles in one round-trip. That frame must not inflate the
        // attempt counter the status line shows — only the probe's own answer
        // counts as attempt 1.
        let host =
            MockHost::install().with_capabilities(&["project.read", "events", "net:127.0.0.1"]);
        let _guard = crate::capture::bridge::test_guard();
        assert!(bridge::waiting().is_none(), "a clean baseline");

        run(&host.invocation(), Some("17890")).unwrap();
        let waiting = bridge::waiting().expect("the refused probe waits");
        assert_eq!(waiting.attempts, 1, "one dial, not two");
        assert_eq!(waiting.port, 17890);
    }

    #[test]
    fn retry_bumps_the_attempt_count_and_stays_quiet() {
        // The probe needs the loopback grant; without it the branch is `denied`.
        let host =
            MockHost::install().with_capabilities(&["project.read", "events", "net:127.0.0.1"]);
        // `run` now pushes the panel state; `test_guard()` already holds that lock.
        let _guard = crate::capture::bridge::test_guard();
        run(&host.invocation(), Some("17890")).unwrap();
        let before = host.output()[common::CHANNEL].clone();

        retry(&host.invocation()).unwrap();
        let waiting = bridge::waiting().expect("still waiting");
        assert_eq!(waiting.attempts, 2, "the tick counted a dial");
        assert_eq!(
            host.output()[common::CHANNEL],
            before,
            "a still-refused retry does not rewrite the Output tab"
        );
    }

    #[test]
    fn retry_without_a_pending_wait_is_a_no_op() {
        let host = MockHost::install();
        // `run` now pushes the panel state; `test_guard()` already holds that lock.
        let _guard = crate::capture::bridge::test_guard();
        assert!(bridge::waiting().is_none());
        retry(&host.invocation()).unwrap();
        assert!(bridge::waiting().is_none());
    }

    #[test]
    fn disconnect_clears_the_wait() {
        // The probe needs the loopback grant; without it the branch is `denied`.
        let host =
            MockHost::install().with_capabilities(&["project.read", "events", "net:127.0.0.1"]);
        // `run` now pushes the panel state; `test_guard()` already holds that lock.
        let _guard = crate::capture::bridge::test_guard();
        run(&host.invocation(), Some("17890")).unwrap();
        assert!(bridge::waiting().is_some());
        let _ = bridge::disconnect(&bridge::WaitKey::of_ctx(&host.invocation()));
        assert!(
            bridge::waiting().is_none(),
            "capture-stop stops the retry loop"
        );
    }

    // -----------------------------------------------------------------
    // The automatic start's budget (lane capture-budget)
    // -----------------------------------------------------------------
    //
    // Every case here *feeds* the elapsed time in through `Clock::fixed`. The
    // bug was measured with the host's real clock (`probe took 343 ms`); a test
    // must not wait for a clock — this repository already had
    // `one_hundred_thousand_lines_parse_within_the_budget` go red under load.

    /// The row the bootstrap reads, named once so a test says which switch it
    /// turned on instead of carrying a bare literal.
    const AUTO_SETTING: &str = "log.autoCaptureOnStart";

    /// A host where the automatic start reaches the probe: the loopback grant is
    /// what separates `NotListening` from `Denied`.
    fn auto_host() -> MockHost {
        MockHost::install().with_capabilities(&["project.read", "events", "net:127.0.0.1"])
    }

    /// Something answers the port probe, so the chain reaches the one branch a
    /// dial would follow.
    fn port_answers(host: &MockHost) {
        host.on_fetch(|_| {
            Ok(openidea_plugin::HttpResponse {
                status: 200,
                headers: Vec::new(),
                body: Vec::new(),
            })
        });
    }

    /// The worst case the plugin controls is the probe's own ceiling, and it has
    /// to fit inside the budget the host enforces: 300 ms probe + 61 ms first
    /// frame = 361 ms of a 500 ms kill line is the arithmetic this lane opened
    /// with (343 ms measured, i.e. already past the requested 300).
    #[test]
    fn the_probe_ceiling_fits_inside_the_auto_start_budget() {
        assert_eq!(
            bridge::PROBE_TIMEOUT_MS,
            120,
            "300 ms ate the host's budget"
        );
        assert_eq!(AUTO_START_BUDGET_MS, 400);
        assert!(
            u64::from(bridge::PROBE_TIMEOUT_MS) <= AUTO_START_BUDGET_MS,
            "the probe alone has to fit: {} > {AUTO_START_BUDGET_MS}",
            bridge::PROBE_TIMEOUT_MS
        );
    }

    /// The gate itself, with no host involved: only the automatic start has a
    /// budget, and being *at* the budget is still allowed (the host's line is
    /// over 500 ms, not at it).
    #[test]
    fn the_budget_is_spent_only_past_the_line_and_only_for_the_auto_start() {
        assert_eq!(Clock::fixed(AUTO_START_BUDGET_MS - 1).spent_budget(), None);
        assert_eq!(
            Clock::fixed(AUTO_START_BUDGET_MS).spent_budget(),
            None,
            "at the budget is not over it"
        );
        assert_eq!(
            Clock::fixed(AUTO_START_BUDGET_MS + 1).spent_budget(),
            Some(AUTO_START_BUDGET_MS)
        );
        assert_eq!(
            Clock::fixed(500).elapsed_ms(),
            500,
            "the decision reads the injected clock, not the wall clock"
        );
        assert_eq!(
            Clock::new().spent_budget(),
            None,
            "a click has no budget gate: it runs under the command's own limit"
        );
    }

    /// Acceptance 1: nobody is listening, so the chain never reaches a dial — and
    /// with the probe's 120 ms ceiling it also never reaches the budget. The
    /// elapsed reading is the injected one, i.e. the probe's worst case.
    ///
    /// Lane capture-port-range: "nobody is listening" now means the whole window
    /// (ten probes), which is what the `tried`/`exhausted` assertions pin.
    #[test]
    fn an_auto_start_nobody_answers_stays_inside_the_budget_and_never_dials() {
        let host = auto_host();
        let _guard = bridge::test_guard();
        host.set_setting(AUTO_SETTING, "true");

        // The probe at its ceiling, plus the round-trip around it.
        let mut clock = Clock::fixed(u64::from(bridge::PROBE_TIMEOUT_MS) + 10);
        assert!(
            bootstrap_with(&mut clock),
            "the first chance runs the chain"
        );
        assert_eq!(
            clock.spent_budget(),
            None,
            "{} ms of probe is still inside the {AUTO_START_BUDGET_MS} ms budget",
            clock.elapsed_ms()
        );

        let waiting = bridge::waiting().expect("a probe with no answer waits");
        assert_eq!(waiting.port, bridge::DEFAULT_PORT);
        assert_eq!(waiting.attempts, 1, "one round, and no dial behind it");
        // Lane capture-port-range: every port in the window is probed, so the
        // reason kept is the *last* probe's (17899) — and the round is marked as
        // having walked the whole window.
        assert!(
            waiting
                .last_error
                .contains("nothing answered on 127.0.0.1:17899"),
            "the probe's answer is the reason: {}",
            waiting.last_error
        );
        assert!(waiting.exhausted, "the whole window was tried");
        assert_eq!(
            waiting.tried,
            bridge::port_window(bridge::DEFAULT_PORT),
            "all ten ports, in order"
        );
        assert!(
            waiting.last_error.contains("120 ms"),
            "the reason states the probe's new ceiling: {}",
            waiting.last_error
        );
        assert!(
            !waiting.last_error.contains("wss"),
            "the dial was never attempted: {}",
            waiting.last_error
        );
        let text = &host.output()[common::CHANNEL];
        assert!(text.contains(bridge::KEY_WAITING), "{text}");
        assert!(
            !text.contains(bridge::KEY_BUDGET),
            "the budget gate did not fire: {text}"
        );
        assert!(!bridge::Stats::current().connected);
    }

    /// Acceptance 2: the probe came back and the chain has already spent more
    /// than its budget — what a Windows `connect_timeout` produces on a loaded
    /// machine. The plugin must skip the dial, say why, and leave the rest to the
    /// panel's 2 s tick instead of risking the host's 500 ms kill line.
    #[test]
    fn an_auto_start_over_budget_skips_the_dial_and_waits() {
        let host = auto_host();
        let _guard = bridge::test_guard();
        port_answers(&host);
        host.set_setting(AUTO_SETTING, "true");

        let mut clock = Clock::fixed(500);
        assert!(
            bootstrap_with(&mut clock),
            "the chain ran; it just did not dial"
        );

        let text = &host.output()[common::CHANNEL];
        assert!(
            text.contains(&format!(
                "auto start skipped: budget 500 ms > {AUTO_START_BUDGET_MS} ms"
            )),
            "the reason is readable and states both numbers: {text}"
        );
        assert!(
            text.contains(bridge::KEY_BUDGET),
            "and it carries the key the reader can look up: {text}"
        );
        assert!(!text.contains("wss"), "no dial was attempted: {text}");

        let waiting = bridge::waiting().expect("a skipped round still waits");
        assert_eq!(waiting.port, bridge::DEFAULT_PORT);
        assert_eq!(waiting.attempts, 1);
        assert_eq!(waiting.last_key, bridge::KEY_BUDGET);
        assert!(!bridge::Stats::current().connected);
    }

    /// Acceptance 3: a port that answers and a chain inside the budget behaves
    /// exactly as before — the dial happens. The mock refuses `ws://` (it only
    /// accepts `wss://`), so the recorded reason is the *dial's*: that is how
    /// this case tells "went past the gate" from "skipped".
    #[test]
    fn a_reachable_port_still_dials_when_the_budget_is_intact() {
        let host = auto_host();
        let _guard = bridge::test_guard();
        port_answers(&host);
        host.set_setting(AUTO_SETTING, "true");

        let mut clock = Clock::fixed(AUTO_START_BUDGET_MS - 1);
        assert!(bootstrap_with(&mut clock));

        let waiting = bridge::waiting().expect("the refused dial waits");
        assert_eq!(
            waiting.last_key,
            crate::capture::ws::KEY_HOST,
            "the reason is the dial's, so the gate let it through: {:?}",
            waiting.last_error
        );
        assert!(
            waiting.last_error.contains("wss"),
            "the dial really ran: {}",
            waiting.last_error
        );
    }

    /// Acceptance 1's literal entry point — `bootstrap()`, which is what
    /// `activate`, `run_command` and `handle_events` call — on the host's real
    /// clock. No elapsed assertion here on purpose (the frozen clock above is
    /// what reads the budget); what is pinned is that it runs the chain once and
    /// settles the project.
    #[test]
    fn bootstrap_runs_the_chain_once_and_never_dials_without_a_listener() {
        let host = auto_host();
        let _guard = bridge::test_guard();
        host.set_setting(AUTO_SETTING, "true");

        assert!(bootstrap(), "the switch is on and a project is open");
        let waiting = bridge::waiting().expect("the probe's refusal waits");
        assert_eq!(waiting.port, bridge::DEFAULT_PORT);
        assert!(!bridge::Stats::current().connected);
        assert!(!bootstrap(), "one attempt per project");
    }

    /// Lane capture-auto-arm-fix guard 4: the automatic start from a **windowless**
    /// context must not arm the beat itself.
    ///
    /// `Main::activate` serves no window (`auto_project` says so), and
    /// `host::schedule` delivers a beat to the window of the call that set it —
    /// so a beat armed here is accepted by the host and never delivered. The
    /// real machine showed exactly that: "retry in 2 s" with no dial for 94
    /// minutes. The bootstrap records the wait and leaves the first beat to the
    /// panel's `ready` (`retry::ensure_armed`).
    ///
    /// Counted through `MockHost::timers()`: the arm *is* a host call, so "was a
    /// beat asked for" is the presence of the timer.
    #[test]
    fn an_auto_start_without_a_window_defers_the_first_beat_to_the_panel() {
        let host = auto_host();
        let _guard = bridge::test_guard();
        crate::capture::retry::reset_for_tests();
        // `activate` has no invoking window; the project comes from the fallback.
        host.set_project_root(None);
        host.add_project("/project");
        host.set_setting(AUTO_SETTING, "true");

        let mut clock = Clock::fixed(u64::from(bridge::PROBE_TIMEOUT_MS) + 10);
        assert!(
            bootstrap_with(&mut clock),
            "the windowless chance runs the chain"
        );
        // Filed under the project the fallback found, not under the sentinel: a
        // windowless call writes for the project it resolved. The *read* side
        // stays windowless here too, so it sees nothing — that is the sentinel
        // rule (a windowless read must not borrow another project's wait), and
        // the window that owns `/project` reads it back below.
        let key = bridge::WaitKey::of_root("/project");
        assert!(
            bridge::waiting_in(&key).is_some(),
            "a refused start waits, filed under the project it started for"
        );
        assert!(
            bridge::waiting().is_none(),
            "a windowless read borrowed a project's wait"
        );

        assert!(
            !host.timers().contains_key(crate::capture::retry::TIMER_ID),
            "a windowless bootstrap armed a beat no window will deliver: {:?}",
            host.timers()
        );

        // The panel's first `ready` belongs to a window, and arms the beat.
        crate::capture::retry::ensure_armed();
        assert_eq!(
            host.timers().get(crate::capture::retry::TIMER_ID),
            Some(&crate::capture::retry::next_delay_ms()),
            "the panel's ensure_armed did not arm the deferred first beat: {:?}",
            host.timers()
        );
    }

    /// Lane capture-auto-arm-fix guard 5, the other half: the **click** runs in a
    /// window, so it still arms the first beat immediately — the deferral is only
    /// for the windowless automatic start, never the normal path.
    #[test]
    fn the_click_still_arms_the_first_beat_right_away() {
        let host = auto_host();
        let _guard = bridge::test_guard();
        crate::capture::retry::reset_for_tests();

        let out = run(&host.invocation(), Some("17890")).unwrap();
        assert!(out.is_none());
        assert!(bridge::waiting().is_some(), "a refused click waits");
        assert!(
            host.timers().contains_key(crate::capture::retry::TIMER_ID),
            "the click no longer arms the first beat: {:?}",
            host.timers()
        );
    }

    #[test]
    fn the_denial_sentence_names_the_capability_and_the_fallback() {
        // The mock's dials fail as plain host errors (it only accepts wss://),
        // so the denied branch of `start` is covered from `bridge`'s side; this
        // pins the sentence the user reads instead.
        let _host = MockHost::install();
        let text = denied_text("net:127.0.0.1");
        assert!(text.contains("net:127.0.0.1"), "{text}");
        assert!(
            text.contains("Log to SQL"),
            "the permission-free fallback is named: {text}"
        );
    }

    // -- lane capture-rearm: a rebuilt view connection puts capture back ------
    //
    // The defect: reloading the panel's webview takes the capture socket down
    // with it, nothing re-dials (the retry ladder only runs for a *waiting*
    // start), and the panel comes back on 「增强捕获：未开启」 until the user
    // clicks the button again. `ready` — the page's own handshake, posted once
    // per load over the new connection — is the only surviving signal, and these
    // cases pin what acting on it must and must not do.

    /// The mock host only accepts `wss://`; production dials `ws://` on loopback.
    /// The re-arm therefore takes its URL builder as a parameter, the same seam
    /// [`connect_with`] and `bridge::retry_with` have.
    fn rearm_url(port: u16) -> String {
        format!("wss://127.0.0.1:{port}{}", bridge::WS_PATH)
    }

    fn project_of(host: &MockHost) -> openidea_plugin::Project {
        host.invocation().project().expect("the mock project")
    }

    fn rearm_lines(host: &MockHost) -> Vec<String> {
        host.logs()
            .into_iter()
            .map(|(_, line)| line)
            .filter(|line| line.contains("capture-start (rearm)"))
            .collect()
    }

    /// The defect itself. A session is live, the webview reloads (the mock
    /// forgets the socket, which is what the host does with every connection the
    /// replaced webview owned), and the re-arm has to dial again — not merely
    /// record a wait, so the assertion is a *new socket id* and a live session.
    #[test]
    fn a_view_rebuild_re_dials_a_capture_socket_the_host_forgot() {
        // In an `Rc` because the re-dial is a **scan**: it goes through the
        // identity gate, which needs the mock agent's `HELLO` (a real one writes
        // it on attach; the mock has no agent behind the socket).
        let host = Rc::new(auto_host());
        let _guard = bridge::test_guard();
        crate::capture::retry::reset_for_tests();
        port_answers(&host);
        let project = project_of(&host);

        note_user_start();
        let first = bridge::connect(&project, &rearm_url(17890)).expect("a live session");
        assert!(
            bridge::Stats::current().connected,
            "the baseline is a live socket"
        );

        host.close_websocket(first)
            .expect("the mock knows the socket");
        // The JVM is still up, so the agent on the port says `HELLO` again.
        bridge::the_mock_agent_says_hello(&host, Some(4242));
        rearm_with(&host.invocation(), rearm_url);

        let stats = bridge::Stats::current();
        assert!(stats.connected, "the re-arm did not reconnect: {stats:?}");
        assert_ne!(
            stats.socket_id,
            Some(first),
            "the same socket answered: nothing was re-dialled"
        );
        assert!(
            bridge::waiting().is_none(),
            "a re-dial that worked left a wait behind"
        );
        assert_eq!(
            rearm_lines(&host).len(),
            1,
            "one line per re-arm: {:?}",
            rearm_lines(&host)
        );
        assert!(
            rearm_lines(&host)[0].contains("re-dialling port 17890"),
            "the line has to name what it did: {:?}",
            rearm_lines(&host)
        );
        // The Output tab carries the chain's own localized line, appended rather
        // than replacing whatever the user was reading.
        assert!(
            host.output()[common::CHANNEL].contains(bridge::KEY_CONNECTED),
            "the re-dial's own line is missing: {:?}",
            host.output()
        );
    }

    /// The semantics this lane must not break: an explicit stop outlives a
    /// rebuilt view connection. `capture-stop` clears the intent before it
    /// touches the session, so even a stop that finds the socket already gone
    /// counts as the decision.
    #[test]
    fn an_explicit_stop_keeps_capture_stopped_across_a_view_rebuild() {
        let host = auto_host();
        let _guard = bridge::test_guard();
        crate::capture::retry::reset_for_tests();
        port_answers(&host);
        let project = project_of(&host);

        note_user_start();
        let first = bridge::connect(&project, &rearm_url(17890)).expect("a live session");
        crate::commands::capture_stop::run(&host.invocation(), None).expect("the stop runs");
        assert!(!desired_running(), "the stop left the intent behind");
        // The webview reloads after the stop: the socket is forgotten too.
        let _ = host.close_websocket(first);

        rearm_with(&host.invocation(), rearm_url);

        assert!(
            !bridge::Stats::current().connected,
            "capture came back after an explicit stop"
        );
        assert!(
            bridge::waiting().is_none(),
            "the stop was turned into a retry ladder"
        );
        assert!(
            rearm_lines(&host).is_empty(),
            "an explicit stop must not even reach the re-arm: {:?}",
            rearm_lines(&host)
        );
    }

    /// Only the view connection broke: the capture socket still answers, so the
    /// recovery is the state push the `ready` arm makes anyway. Spending a probe
    /// and a dial here would replace a healthy session for nothing.
    #[test]
    fn a_live_capture_socket_is_not_dialled_again() {
        let host = auto_host();
        let _guard = bridge::test_guard();
        crate::capture::retry::reset_for_tests();
        port_answers(&host);
        let project = project_of(&host);

        note_user_start();
        let first = bridge::connect(&project, &rearm_url(17890)).expect("a live session");
        rearm_with(&host.invocation(), rearm_url);

        assert_eq!(
            bridge::Stats::current().socket_id,
            Some(first),
            "the re-arm replaced a healthy session"
        );
        assert_eq!(
            host.websockets().len(),
            1,
            "a second WebSocket was opened for nothing"
        );
        assert!(
            rearm_lines(&host)
                .iter()
                .any(|line| line.contains("still answers")),
            "the skip has to say why: {:?}",
            rearm_lines(&host)
        );
    }

    /// Nobody ever asked for capture: a panel load must not start it. This is the
    /// other half of the intent flag — its default is `false`, and no session
    /// state can turn it on.
    #[test]
    fn a_view_rebuild_without_a_start_never_dials() {
        let host = auto_host();
        let _guard = bridge::test_guard();
        crate::capture::retry::reset_for_tests();
        port_answers(&host);

        assert!(!desired_running(), "a fresh process wants nothing");
        rearm_with(&host.invocation(), rearm_url);

        assert!(!bridge::Stats::current().connected);
        assert!(bridge::waiting().is_none());
        assert!(
            host.websockets().is_empty(),
            "a socket was opened without an intent: {:?}",
            host.websockets()
        );
        assert!(
            rearm_lines(&host).is_empty(),
            "nothing to restore, nothing to say: {:?}",
            rearm_lines(&host)
        );
    }

    /// A refused start is already being retried by the ladder. A second chain
    /// here would dial on top of it for the same one process-wide session.
    #[test]
    fn the_retry_ladder_owns_the_dial_while_a_start_waits() {
        let host = auto_host();
        let _guard = bridge::test_guard();
        crate::capture::retry::reset_for_tests();

        run(&host.invocation(), Some("17890")).expect("the click waits");
        let before = bridge::waiting().expect("a refused click waits");
        assert_eq!(before.attempts, 1);

        rearm_with(&host.invocation(), rearm_url);

        let after = bridge::waiting().expect("the wait survives the panel load");
        assert_eq!(after.attempts, 1, "the re-arm dialled on top of the ladder");
        assert!(
            rearm_lines(&host)
                .iter()
                .any(|line| line.contains("retry ladder is already dialling")),
            "{:?}",
            rearm_lines(&host)
        );
    }

    /// The intent flag is written by the two commands and nothing else: a fresh
    /// process wants nothing, a start wants capture, a stop does not, and an
    /// automatic start that got past the Stop gate wants it again.
    #[test]
    fn the_intent_flag_tracks_the_two_capture_commands() {
        let host = auto_host();
        let _guard = bridge::test_guard();
        crate::capture::retry::reset_for_tests();

        assert!(!desired_running(), "a fresh process wants nothing");
        run(&host.invocation(), Some("17890")).expect("the click waits");
        assert!(desired_running(), "a click did not record the intent");
        crate::commands::capture_stop::run(&host.invocation(), None).expect("the stop runs");
        assert!(!desired_running(), "the stop did not clear the intent");

        // The switch is the other way to want capture — but only once the hook is
        // past the Stop gate, so the stop has to be forgotten first.
        reset_auto_start_for_tests();
        assert!(!desired_running(), "the reset did not clear the intent");
        host.set_setting(AUTO_SETTING, "true");
        assert!(bootstrap(), "the switch is on and a project is open");
        assert!(desired_running(), "an automatic start is an intent too");
    }

    /// The sentence has to follow the direction the scan moved. `port > first`
    /// means the window's first port was busy; `port < first` means the window
    /// was empty and the fallback met the agent — claiming "was taken" there
    /// names a busy port that is not busy (2026-12-07 field report).
    #[test]
    fn the_deferral_sentence_matches_which_way_the_scan_moved() {
        let _host = MockHost::install();
        let forward = deferred_text(17891, 17893);
        assert!(forward.contains("17893"), "{forward}");
        assert!(forward.contains("taken by something else"), "{forward}");

        let back = deferred_text(17891, 17890);
        assert!(back.contains("17890") && back.contains("17891"), "{back}");
        assert!(back.contains("fell back to"), "{back}");
        assert!(!back.contains("taken by something else"), "{back}");
    }
}
