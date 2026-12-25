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

/// The agent's `port=` is pinned in the manifest, and `capture.port` says
/// something else: the plugin dials the pinned port first, so the mismatch is
/// worth one readable line in the Output tab.
pub const KEY_PORT_PINNED: &str = "capture.port.pinned";

/// Dispatch entry. The optional argument is the capture port; without it the
/// `capture.port` setting (default 17890) is used.
pub fn run(ctx: &Invocation, arg: Option<&str>) -> Result<Option<String>, Error> {
    // Asking for capture withdraws an earlier Stop — in memory and on disk, so a
    // later project still gets its automatic start (lane capture-auto-on-run).
    // This window's project's stop only (lane multiwindow-isolation): the click
    // is about the window it was made in.
    note_user_start_in(&bridge::WaitKey::of_ctx(ctx));
    match start(ctx, arg) {
        Ok(text) => {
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
/// a 300 ms request — so the chain adds up what it has spent and stops instead
/// of gambling on the rest: one round without a connection costs the panel's 2 s
/// `capture-retry` tick, while an overrun costs the plugin.
///
/// Read at both points where a cost begins, and nowhere else: **before every
/// candidate of the one-shot walk** ([`anyone_listening`] — ten candidates, the
/// biggest single spend) and **in front of the dial**
/// ([`bridge::dial_scanning`]). Both refusals stay off the Output tab and say
/// their own line in the host log.
///
/// 400 ms leaves the probe's 120 ms, the first frame and one state push inside
/// the host's 500 ms. A click is not gated: it runs under the command's own 5 s
/// limit, and the user is watching it.
pub const AUTO_START_BUDGET_MS: u64 = 400;

/// The **dial's** own line for an automatic start, in milliseconds: how far past
/// [`AUTO_START_BUDGET_MS`] a candidate that has *already answered its probe* may
/// still be dialled.
///
/// The two stages are priced differently, and the single gate treated them the
/// same. Probing one more candidate is up to [`bridge::PROBE_TIMEOUT_MS`] the
/// plugin cannot bound; dialling a candidate that answered is one loopback
/// upgrade, and a real agent writes `HELLO` about 17 ms after the connection
/// opens. A round that spent its scan budget therefore stopped **without
/// dialling the one port that answered** — the field reading was `attempts: 2`,
/// `lastKey: capture.start.budget` with the agent up and listening on 17890
/// (2026-12-10).
///
/// 460 = the host's 500 ms line minus the 40 ms one loopback upgrade plus the
/// first drain cost, so the widened dial stays inside the line it is protecting.
pub const AUTO_START_DIAL_BUDGET_MS: u64 = 460;

/// Where a budgeted chain starts explaining itself even though it has **not**
/// overrun, in milliseconds.
///
/// Only the rounds that overran used to leave any trace at all, so a chain that
/// spent 350 ms of its 400 and just barely dialled was invisible: "the automatic
/// start is slow" had no owner to read. From three quarters of the budget the
/// chain writes one WARN with every stage in it — one, not one per stage, because
/// the `host::log` calls are themselves part of what pushes a round over the
/// line.
pub const NEAR_BUDGET_MS: u64 = 300;

/// How long a root's one-shot port probe is left alone before it may run again,
/// in milliseconds (lane capture-probe-budget).
///
/// The probe answers "is the application already running?", and that answer can
/// change at any moment — the user may start the app from a terminal, or the
/// first attempt may have been cut short by the budget. Thirty seconds is long
/// enough that a busy event stream cannot turn the probe into a loop (it used to
/// retry on *every* batch, each round costing what the whole call has) and short
/// enough that a user who starts the app by hand and comes back to the IDE finds
/// it connected.
pub const PROBE_RETRY_MS: u64 = 30_000;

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
    /// `(stage, cumulative ms)` in the order the stages ran (lane
    /// capture-probe-budget). Recorded, not logged, on a budgeted chain: the
    /// five `host::log` calls a per-stage line costs are themselves part of what
    /// pushes the call over the host's 500 ms, so the automatic start writes one
    /// line **when it needs to explain itself** — on a spent budget, or once it
    /// has spent [`NEAR_BUDGET_MS`] — with every stage in it. The click keeps its
    /// per-stage lines: it is not budgeted, and "the click takes 2 s" needs an
    /// owner per stage.
    stages: Vec<(&'static str, u64)>,
    /// The near-budget WARN was already written for this chain, so a chain that
    /// crosses the line writes one line and not one per stage.
    near_budget_said: bool,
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
            stages: Vec::new(),
            near_budget_said: false,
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
    /// not probe another candidate". `None` for a chain with no budget (the
    /// click) and for one that is still inside it — exactly at the budget is not
    /// over it.
    fn spent_budget(&self) -> Option<u64> {
        let budget = self.budget_ms?;
        (self.elapsed_ms() > budget).then_some(budget)
    }

    /// What this chain's budget allows right now, which is what
    /// [`bridge::dial_scanning`] asks at every point a cost begins.
    ///
    /// Two lines, not one ([`AUTO_START_DIAL_BUDGET_MS`]): a candidate that has
    /// already answered is still dialled a little past the scan budget, because
    /// that dial is one loopback upgrade and skipping it is what left an
    /// automatic start reporting a budget with the agent listening.
    fn gate(&self) -> bridge::Gate {
        match self.spent_budget() {
            None => bridge::Gate::Open,
            Some(_) if self.elapsed_ms() <= AUTO_START_DIAL_BUDGET_MS => bridge::Gate::DialOnly,
            Some(_) => bridge::Gate::Shut,
        }
    }

    /// Records one stage. A budgeted chain keeps it to itself (see [`Self::stages`])
    /// and writes **one** line when it has spent [`NEAR_BUDGET_MS`] — the round
    /// that just barely made it used to leave no trace at all; the click writes
    /// the line right away, which is what it always did.
    fn mark(&mut self, stage: &'static str) {
        let now = self.now();
        let step = now.saturating_sub(self.last);
        let total = now.saturating_sub(self.start);
        self.stages.push((stage, total));
        self.last = now;
        match self.budget_ms {
            None => host::log(
                LogLevel::Warn,
                &format!("{}: {stage} took {step} ms (t+{total} ms)", self.label),
            ),
            Some(budget) => {
                if total >= NEAR_BUDGET_MS && !self.near_budget_said {
                    self.near_budget_said = true;
                    host::log(
                        LogLevel::Warn,
                        &format!(
                            "{}: near the budget at {stage} (t+{total} ms of {budget} ms) [{}]",
                            self.label,
                            self.stages_line(),
                        ),
                    );
                }
            }
        }
    }

    /// Every stage of this chain as one `name total / name total` list, for the
    /// one line a spent budget writes. Empty when nothing was marked.
    fn stages_line(&self) -> String {
        self.stages
            .iter()
            .map(|(stage, total)| format!("{stage} {total}"))
            .collect::<Vec<_>>()
            .join(" / ")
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

    // The agent's own port is written into the manifest (`[[contributes.javaAgents]]
    // args` carries a static `port=<DEFAULT_PORT>`), so a `capture.port` that
    // disagrees is a mismatch the user can only fix by knowing about it: the
    // plugin dials the pinned port first and the setting's window second, and
    // without this line the only symptom is "nothing is listening" against a port
    // nobody pinned. Said here, in the one chain both triggers run.
    if let Some(default) = port_needs_pinning_notice(port) {
        let _ = writeln!(
            out,
            "-- capture-start: {} [{}]",
            t(KEY_PORT_PINNED)
                .replace("{default}", &default.to_string())
                .replace("{port}", &port.to_string()),
            KEY_PORT_PINNED,
        );
    }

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
    // overrunning the host's 500 ms kill line is what costs the plugin. (The
    // one-shot walk [`anyone_listening`] carries the same gate, read before every
    // candidate.)
    //
    // The two gates are not the same number: the scan stops probing at
    // [`AUTO_START_BUDGET_MS`], while a candidate that **answered** is still
    // dialled up to [`AUTO_START_DIAL_BUDGET_MS`]. Dialling is the cheap half
    // (one loopback upgrade), and skipping it is what left an automatic start
    // reporting a budget with the agent listening.
    let scan = bridge::dial_scanning(project, port, port, url_of, || clock.gate());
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
            //
            // "Moved" is `found != port`, not "something was tried first": since
            // the pinned port is probed before the setting's window, an agent
            // that answers on the setting's own port still leaves `tried`
            // non-empty (`[17890]`), and the forward sentence would then claim
            // "17891 was taken, capture moved to 17891".
            if found != port {
                // The tried list is only appended when there is one: the pinned
                // port answering first is the ordinary case now, and
                // "(tried: )" would read like a bug.
                let tried_part = if tried.is_empty() {
                    String::new()
                } else {
                    format!(" (tried: {})", tried_text(&tried))
                };
                let _ = writeln!(
                    out,
                    "-- capture-start: {} [{}]{tried_part}",
                    deferred_text(port, found),
                    bridge::KEY_DEFERRED,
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
            let elapsed_ms = clock.elapsed_ms();
            let error = BridgeError::Budget {
                elapsed_ms,
                budget_ms,
            };
            let waiting = bridge::mark_waiting(&key, port, next, tried, false, false, &error);
            let _ = writeln!(
                out,
                "-- capture-start: {} [{}]",
                waiting_text(&waiting),
                bridge::KEY_WAITING,
            );
            // The reason is the **localized** sentence, not `last_error`'s
            // machine string: a real machine put
            // `auto start skipped: budget 512 ms > 400 ms` in front of a Chinese
            // UI (2026-12-10). The numbers are still here — as data in
            // parentheses, which is what they are — so a reader keeps the
            // measurement without reading English prose.
            let _ = writeln!(
                out,
                "-- capture-start: {} [{}] (t+{} ms, budget {budget_ms} ms)",
                t(bridge::KEY_BUDGET),
                bridge::KEY_BUDGET,
                elapsed_ms,
            );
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
            // `answered` separates the readings of "walked": only a window
            // answered on every candidate is taken. One false peer among free
            // ports is `capture.not_our_agent`, not "all ports occupied" (H7).
            let all_taken = bridge::all_ports_taken(&tried, &answered);
            let waiting = bridge::mark_waiting(&key, port, port, tried, true, all_taken, &last);
            let _ = writeln!(
                out,
                "-- capture-start: {} [{}] ({})",
                waiting_text(&waiting),
                bridge::KEY_WAITING,
                waiting.last_error,
            );
            if waiting.status_key() == bridge::KEY_STATUS_RANGE_BUSY {
                let _ = writeln!(
                    out,
                    "-- capture-start: {} [{}]",
                    range_busy_text(&waiting),
                    bridge::KEY_RANGE_BUSY,
                );
            }
            // Lane agent-hello-gate / H7: something accepted the upgrade on the
            // agent's path and never said `HELLO`. That reading is the opposite
            // of "nothing is listening yet" and of "the whole window is taken",
            // so it gets its own key in both Output and the status bar.
            if waiting.status_key() == bridge::KEY_STATUS_NOT_OUR_AGENT {
                // The port named is the one that answered, not the window or the
                // port the next retry dials: "somebody is on 17891" is what the
                // reader has to act on.
                let port = waiting.reason_port.unwrap_or(port);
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
    // complaint this lane started from. API 1.26 deep-links to the exact row
    // (`<page>#<settingKey>`), so the host scrolls to and highlights the switch
    // that KEY_SETTING_OFF / KEY_SETTING_OFF_HINT name.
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
    let _ = host::open_settings(Some("sql-log#log.enhancedCapture"));
    common::emit(&out)?;
    common::push_view_best_effort(log_panel::VIEW_ID, log_panel::push_state());
    Ok(None)
}

// ---------------------------------------------------------------------------
// `log.autoCaptureOnStart`: the switch is permission, a run is the trigger
// ---------------------------------------------------------------------------
//
// The row says "start listening when the project starts", and the first port of
// this hook read that as "when the plugin exists": lane W47 wired it to
// `Plugin::activate` and to every command, which on a real machine meant the
// panel was already waiting on the agent port 570 ms after the project was
// mounted, with the target application not running at all (2026-12-08 user
// report). The IntelliJ reference had the same bug and fixed it, and its
// comment is the rule this module now follows:
//
//   **开启设置 ≠ 监听已开启** — the switch *authorises* the automatic start, and
//   the project actually running *is* the start (`SqlLogManager.kt:516-531`).
//
// So the hook has three entry points, each doing one small thing:
//
// - [`bootstrap`] — a **one-shot probe** per project root. Something answering
//   on the agent port means the application is already up (a run that started
//   before this plugin existed), and that is the only case where an activation
//   may dial; it is the reference's `hasMainConsole()` branch. Nothing answering
//   is not a failure and never was one: it is "passive", one line in the host
//   log, nothing in the Output tab.
// - [`on_run_output`] — the first console chunk of a run, i.e. this platform's
//   `onProjectProcessStarted`. The run *is* the user's confirmation, so it
//   clears the stop marker and starts capture.
// - [`on_run_exited`] — the run ended. A run this hook started stops with it
//   (the reference's `onConsoleRemoved`: automatic on means the button goes back
//   to 「捕捉」), and a run the user started by hand is left alone.
//
// Stopping is remembered across restarts through `host::storage`
// ([`SUPPRESSED_KEY`], the reference's `logAutoCaptureSuppressed`), because
// in-process memory made "stop" last exactly as long as the session: the next
// IDE start dialled again (plan D3).

/// The project key that stands for "any project": what a stop settles when the
/// window it came from names no project.
const ANY_PROJECT: &str = "*";

/// `host::storage` key: the user pressed Stop, so no activation starts capture
/// until they run the project or ask for capture again. This is the reference's
/// `logAutoCaptureSuppressed` (`PluginSettings.kt:339-340`), kept in the plugin's
/// own key-value store because the platform gives a plugin no way to write its
/// settings file.
///
/// Deliberately **not** shaped like a message key: `i18n`'s scanner treats every
/// `capture.*` literal as something a reader can see, and this one never leaves
/// the plugin.
pub const SUPPRESSED_KEY: &str = "capture.auto.suppressed";

/// The Run console's start-of-run event (`{id, config, debug}`, API 1.21).
///
/// Not a trigger today: `run.output` is what this plugin is already granted, and
/// its first chunk carries the same fact. Named so a reader looking for "where
/// does a run begin" finds the other half of the host's API next to the one this
/// module uses.
#[allow(dead_code)]
const RUN_STARTED_KIND: &str = "run-started";

/// The Run console's end-of-run event (`{id, config, status, killed}`).
pub const RUN_EXITED_KIND: &str = "run-exited";

/// What the hook has already done, per project root.
#[derive(Default)]
struct AutoStart {
    /// When each root's one-shot port probe last ran, in unix milliseconds.
    ///
    /// A timestamp rather than a bare "done" flag: the probe is skipped once per
    /// [`PROBE_RETRY_MS`], not for the life of the process. A single transient
    /// failure (a spent budget, a host busy with indexing) used to retire the
    /// probe for the whole session, and the case it exists for — "the app was
    /// already running when I opened the project" — then never got a second
    /// chance.
    probed_at: std::collections::HashMap<String, u64>,
    /// The stop marker as this process last read or wrote it (lane
    /// capture-probe-budget).
    ///
    /// Cached because reading it is *expensive*: `host::storage::get` goes
    /// through the host's `storage()`, which creates the storage directory and
    /// re-applies its private ACL on **every** call — measured at 300–400 ms on
    /// Windows, which is most of the 500 ms the host allows one call. That read
    /// used to sit in the automatic start's hot path and pushed the probe past
    /// its budget before it could probe a single port (the crash this lane
    /// fixes). The marker only ever changes through this module, so a
    /// process-local copy cannot go stale.
    ///
    /// Since lane multiwindow-isolation the marker names **which** project was
    /// stopped instead of being one bit for the whole plugin: see [`Marker`].
    marker: Marker,
    /// Roots the "passive, nothing listening" line was already written for. The
    /// probe now retries every [`PROBE_RETRY_MS`], and a line per retry would
    /// turn a quiet idle IDE into a log flood.
    passive_said: std::collections::HashSet<String>,
    /// The run each root's automatic capture was started for (`run-<id>` /
    /// `debug-<id>`). A console is a stream of chunks and every chunk is an
    /// event, so "the first chunk starts capture" needs this: without it the
    /// second chunk spends a second probe on a socket that is already open.
    auto_runs: std::collections::HashMap<String, String>,
    /// The run each root's capture was **stopped for** by the user's own stop
    /// ([`note_user_stop`]): the run whose remaining console chunks must not put
    /// capture back.
    ///
    /// The stop is a decision about *the run the user was watching*, and only
    /// about it: the button goes back to 「捕捉」 and stays there while that run's
    /// console keeps streaming, and the project's **next** run starts capture
    /// again (`log.autoCaptureOnStart`). [`AutoStart::auto_runs`] cannot carry
    /// that on its own — it is the de-duplication record of a *start*, and the
    /// stop used to delete it, so the very next chunk of the run the user had
    /// just stopped read as a new run: it withdrew the stop marker, ran the
    /// whole chain, and (with `log.enhancedCapture` off, where the chain's
    /// switch-off branch returns `Ok` without dialling) set
    /// [`AutoStart::desired_running`] back to `true`. The field reading is
    /// exactly that: `capture-stop: click waiting=false closed=false` followed by
    /// the button stuck on 停止捕捉 for the rest of the run (2026-12-10, H3-b).
    ///
    /// Keyed by run id, not by a per-root "stopped" flag, because the flag must
    /// lift itself: a new run id is the user running the project again.
    stopped_runs: std::collections::HashMap<String, String>,
    /// The roots whose current run **this hook** started. [`on_run_exited`] reads
    /// it to tell the reference's two exit branches apart: the auto-started run
    /// stops capture, a hand-started one keeps waiting.
    started_by_auto: std::collections::HashSet<String>,
    /// The roots whose capture the user **wants** running: a click, a
    /// keybinding, the empty state's 「启用增强捕获」, or an automatic start that
    /// actually ran. This is the standing intent, not the session state — which
    /// is the whole point (lane capture-rearm): a session can die without the
    /// intent dying with it, and the intent is the only thing that can tell "the
    /// panel's view connection was rebuilt, put capture back" apart from "the
    /// user turned capture off".
    ///
    /// A set of roots, not one flag (lane multiwindow-isolation): the intent is
    /// **per project**, because a stop in window A is a decision about A. One
    /// flag meant A's stop also closed B's console gate
    /// ([`console_capture_on_for`]) and A's click opened B's.
    ///
    /// Still session memory rather than `!suppressed()`: the stop marker lives in
    /// the host's storage (one read per call, and a failed read is not a
    /// decision), while this is what the user asked for in this run of the IDE.
    desired_running: std::collections::HashSet<String>,
    /// The roots where [`AutoStart::desired_running`] came from the **user's own**
    /// click or keybinding, rather than from an automatic start that got past
    /// every gate.
    ///
    /// [`on_run_exited`] is the only reader, and it needs the distinction: a run
    /// ending may stop what *this hook* started, but it must never erase a
    /// capture the user asked for — the reference's `userArmed && !autoStart`
    /// (`SqlLogManager.kt:538-580`). Without it, one `run-output` chunk from a
    /// run the user was watching (which marks the run as auto-started even when
    /// `connect` only walked the switch-off branch) made the run's **exit** clear
    /// the click's intent: the Run-console gate in
    /// [`console_capture_on`] closed, and the panel stopped receiving rows with
    /// nothing on screen saying why (2026-12-10 report, the 「没有数据」 half).
    user_armed: std::collections::HashSet<String>,
    /// A storage failure was already reported: one WARN, not one per call.
    storage_warned: bool,
}

/// The persistent stop marker, as this process last read or wrote it.
///
/// [`SUPPRESSED_KEY`] used to hold one bit for the whole plugin (`"1"`), so a
/// stop in window A kept window B's automatic start quiet as well — in this
/// session through [`AutoStart::desired_running`] and after a restart through
/// this marker. Since lane multiwindow-isolation the value is **the normalised
/// root the stop belongs to** ([`ANY_PROJECT`] for a stop from a call that served
/// no window, and for the `"1"` an older build wrote, which meant every project).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
enum Marker {
    /// Not read yet in this process.
    #[default]
    Unread,
    /// Read and absent, or written by a start: no project is stopped.
    Clear,
    /// The marker names this root; the empty string is [`ANY_PROJECT`].
    Stopped(String),
}

static AUTO_START: OnceLock<Mutex<AutoStart>> = OnceLock::new();

fn auto_start_slot() -> MutexGuard<'static, AutoStart> {
    let mutex = AUTO_START.get_or_init(|| Mutex::new(AutoStart::default()));
    mutex
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// The probe, moved to a **command** call (lane capture-probe-budget).
///
/// `bootstrap` runs on activation and on every event batch, both capped at
/// 500 ms; one `host::fetch` costs 300–400 ms there, so the probe could only ever
/// report "budget spent" — and it did, once per batch, occasionally crossing the
/// line and crashing the plugin. A command runs under 5 s, which is the one
/// budget a port walk fits in.
///
/// Called from `run_command` for every command except the two capture commands
/// (an explicit start/stop is the user's own answer). Cheap when it is not due:
/// a settings read and a timestamp.
///
/// Returns `true` when the probe found the application and the chain ran.
pub fn probe_if_due(ctx: &Invocation) -> bool {
    // The stop marker's read happens **before** the clock starts (lane
    // capture-budget-and-port-hints, A1). It is not a stage of the chain the
    // budget prices — it is one host call whose cost the plugin cannot bound
    // (`host::storage::get` measured 300–400 ms on Windows) — and leaving it
    // inside the window is what turned a 512 ms round into "budget 512 ms >
    // 400 ms" with the agent up and listening.
    //
    // The marker is asked of **this window's** project (lane multiwindow-isolation):
    // a stop in another window is not a reason for this one's probe to stay quiet.
    let stopped = suppressed_for(&bridge::WaitKey::of_ctx(ctx));
    let mut clock = Clock::auto();
    probe_if_due_with(ctx, &mut clock, stopped)
}

/// [`probe_if_due`] with its clock and the stop marker handed in, for the budget
/// tests: `stopped` is read by the caller, so a test can state both the time the
/// chain has spent and what the storage read answered.
fn probe_if_due_with(ctx: &Invocation, clock: &mut Clock, stopped: bool) -> bool {
    if !crate::settings::auto_capture_on_start() || stopped {
        return false;
    }
    // Capture already running or already waiting: nothing to discover. "Already
    // waiting" is asked of the **whole table** ([`bridge::any_waiting`]), not of
    // this window's project: the session is one process-wide socket, so a round
    // started here would race the ladder already dialling it. `waiting()` reads
    // the invoking window's entry and degrades to the `NONE` key when the call
    // serves no window, which let the gate through and re-ran the whole round
    // for every event batch.
    if bridge::Stats::current().connected || bridge::any_waiting() {
        return false;
    }
    let Ok(project) = common::project(ctx) else {
        return false;
    };
    clock.mark("project");
    let key = project.root().unwrap_or_else(|_| ANY_PROJECT.to_string());
    if !probe_due(&key) {
        return false;
    }
    let Ok(port) = resolve_port(None) else {
        return false;
    };
    clock.mark("port");
    match anyone_listening(port, clock) {
        Listening::Somebody => {
            host::log(
                LogLevel::Warn,
                &format!(
                    "{}: probe found the application at t+{} ms [{}]",
                    clock.label,
                    clock.elapsed_ms(),
                    clock.stages_line(),
                ),
            );
            start_chain(&project, port, clock, "auto")
        }
        Listening::Nobody => {
            if say_passive_once(
                &key,
                &format!(
                    "-- capture-start (auto): passive for {key}, nothing listening on the agent port"
                ),
            ) {
                report_no_run_signal();
            }
            false
        }
        Listening::OutOfBudget => {
            let budget = clock.budget().unwrap_or(AUTO_START_BUDGET_MS);
            if say_passive_once(
                &key,
                &format!(
                    "-- capture-start (auto): probe budget spent for {key} at t+{} ms (budget {budget} ms), passive [{}]",
                    clock.elapsed_ms(),
                    clock.stages_line(),
                ),
            ) {
                report_no_run_signal();
            }
            false
        }
    }
}

/// Says once, in the Output tab, that the automatic start has no run signal —
/// `run.output` is missing or this host predates it.
///
/// One line per activation, and it goes to the Output tab rather than the host
/// log because it explains something the user can act on: the switch they turned
/// on will not fire until the grant lands. The panel's own status line already
/// names the degraded channel; this is the sentence that ties the two together.
fn report_no_run_signal() {
    let Some(capability) = crate::capture::run_output::missing_capability() else {
        return;
    };
    let line = format!(
        "-- capture-start (auto): {} [{}] ({capability})\n",
        t(crate::capture::run_output::KEY_NO_RUN_SIGNAL).replace("{capability}", &capability),
        crate::capture::run_output::KEY_NO_RUN_SIGNAL,
    );
    let _ = common::emit(&line);
    host::log(LogLevel::Warn, line.trim_end());
}

/// What the one-shot port probe found.
///
/// Three answers rather than a `bool` because two of them lead to the same
/// decision — stay passive — but must not read the same in the host log: "the
/// window was walked and nobody answered" is a conclusion about the port, and
/// "the budget ran out first" is the absence of one.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Listening {
    /// Something answered in the window: the application is already up.
    Somebody,
    /// Every candidate in the window was probed and nothing answered.
    Nobody,
    /// The chain's budget was already spent when the next candidate came up, so
    /// the probe stopped where it stood and never finished the window.
    OutOfBudget,
}

/// Whether **anything** answers anywhere in the agent's port window.
///
/// The window, not the first port: the agent binds the first free one from there
/// (lane capture-port-range), so "the application is up" means "something answers
/// in the window it would have bound". A denial counts as "go and look" — the
/// chain itself says it in the user's language and points at the grant.
///
/// `clock` is the automatic start's budget, and the gate is read **before every
/// candidate** (plan R6, lane capture-budget): this walk is the one stage whose
/// cost the plugin cannot bound — ten candidates at [`bridge::PROBE_TIMEOUT_MS`]
/// each is 1.2 s, against the host's **500 ms** line for an activation or an
/// event batch, which is how this plugin already crashed once. Spending the
/// budget mid-window is not a failure: passive mode is "wait for the run", and
/// the next activation or event batch starts the one-shot over.
fn anyone_listening(first: u16, clock: &Clock) -> Listening {
    // The same candidate list the dial walks ([`bridge::probe_ports`]): the
    // agent's pinned port first, then the setting's window. The window alone
    // missed an agent sitting on 17890 whenever `capture.port` had been moved —
    // the probe then reported "passive" over a running application.
    for port in bridge::probe_ports(first) {
        if clock.spent_budget().is_some() {
            return Listening::OutOfBudget;
        }
        if !matches!(bridge::probe_agent_port(port), bridge::Probe::NotListening) {
            return Listening::Somebody;
        }
    }
    Listening::Nobody
}

/// Whether `key`'s probe is due now, recording the attempt when it is.
///
/// One probe per [`PROBE_RETRY_MS`] per root: a batch stream calls the bootstrap
/// many times a second, and each round can cost the whole call's budget, so "the
/// root has been probed" cannot mean "never again" (a transient failure would
/// retire the probe for the session) nor "every time" (the cost that crashed the
/// plugin).
fn probe_due(key: &str) -> bool {
    probe_due_at(key, crate::views::log_panel::now_ms())
}

/// [`probe_due`] with the clock handed in, so a test states the interval instead
/// of waiting thirty seconds for it.
fn probe_due_at(key: &str, now: u64) -> bool {
    let mut state = auto_start_slot();
    if let Some(last) = state.probed_at.get(key)
        && now.saturating_sub(*last) < PROBE_RETRY_MS
    {
        return false;
    }
    state.probed_at.insert(key.to_owned(), now);
    true
}

/// Writes `line` once per root; `false` when this root already had its line.
///
/// The probe retries every [`PROBE_RETRY_MS`], and the explanation must not: a
/// quiet IDE with the switch on would otherwise write a WARN every half minute
/// for as long as it is open.
fn say_passive_once(key: &str, line: &str) -> bool {
    if !auto_start_slot().passive_said.insert(key.to_owned()) {
        return false;
    }
    host::log(LogLevel::Warn, line);
    true
}

/// A run began: the first console chunk of `run_id` starts capture for `root`.
///
/// This is the alignment's centrepiece (the reference's
/// `onProjectProcessStarted`, `SqlLogManager.kt:486-505`): **the project running
/// is the user confirming the automatic start**, so it withdraws the stop marker
/// *before* it starts anything — "I stopped it yesterday" must not survive "I am
/// running it now". That order is the claim, so it is asserted rather than
/// implied.
///
/// Called once per `run-output` event, i.e. once per console chunk; the run id
/// de-duplicates, so only a run's first chunk starts anything.
///
/// The other half of "the run is the confirmation" is the stop: a stop pressed
/// **while** a run is streaming is about that run, so its remaining chunks are
/// ignored ([`AutoStart::stopped_runs`]) and the confirmation only counts again
/// for the next run's id.
///
/// Returns `true` when this call started the chain.
pub fn on_run_output(root: &str, run_id: &str) -> bool {
    if !crate::settings::auto_capture_on_start() || run_id.is_empty() {
        return false;
    }
    // One key for both sides of the de-duplication ([`bridge::normalize_root`]):
    // the event's root and `project.root()` are two host calls and do not have to
    // spell the same directory the same way (`F:\a\b` vs `f:/a/b/`), and a lookup
    // that misses starts the whole chain again for **every** console chunk.
    let key = bridge::normalize_root(root);
    if auto_start_slot()
        .auto_runs
        .get(&key)
        .is_some_and(|seen| seen == run_id)
    {
        return false;
    }
    // The run the user stopped: its remaining chunks are the *same* run they
    // stopped, and a chunk is not a new decision. This has to come **before**
    // [`clear_suppressed`], which is the whole defect: withdrawing the stop
    // marker per chunk reopened the channel the stop had just closed, and the
    // chain behind it set [`AutoStart::desired_running`] back — with
    // `log.enhancedCapture` off, `connect` returns `Ok` from its switch-off
    // branch without dialling, so nothing failed on the way (2026-12-10, H3-b).
    // A different run id misses this guard and starts capture again, which is
    // the `log.autoCaptureOnStart` half: the next run is the user saying "now".
    if auto_start_slot()
        .stopped_runs
        .get(&key)
        .is_some_and(|stopped| stopped == run_id)
    {
        return false;
    }
    let Ok(project) = auto_project_for(root) else {
        return false;
    };
    let Ok(port) = resolve_port(None) else {
        return false;
    };
    // A run is the confirmation, so the stop marker goes **first**: a start that
    // finds nothing listening yet is then still covered (its retry ladder picks
    // the application up), and the user's "stop" keeps meaning "not until I run
    // something". It goes before the clock for the same reason the read does
    // (A1): `host::storage` is one host call costing 300–400 ms on Windows, and
    // it is not a stage of the chain the budget prices.
    //
    // This project's marker only (lane multiwindow-isolation): running B's
    // application is not the user confirming anything about A.
    clear_suppressed(&bridge::WaitKey::of_root(root));
    let mut clock = Clock::auto();
    clock.mark("settings");
    let started = start_chain(&project, port, &mut clock, "auto/run");
    // The same normalised key the lookup above used, whichever spelling this
    // project's root came back with.
    let key = project
        .root()
        .map_or(key, |root| bridge::normalize_root(&root));
    let mut state = auto_start_slot();
    state.auto_runs.insert(key.clone(), run_id.to_owned());
    if started {
        state.started_by_auto.insert(key);
    }
    started
}

/// A run ended: stop capture when this hook is what started that run.
///
/// The reference's `onConsoleRemoved` (`SqlLogManager.kt:538-580`) has two
/// branches and the condition is `userArmed && !autoStart`; in this plugin's
/// terms, "the user started this one by hand":
///
/// - started automatically here → stop, and the button goes back to 「捕捉」 with
///   nothing left to retry (the project is not running any more);
/// - started by hand → leave the session exactly as it is, which for a waiting
///   start means the retry ladder keeps dialling.
///
/// `run_id` is the exit event's `id`, `run-<n>`, the same shape `run-output`'s
/// `runId` has — which is what lets the two be compared at all.
///
/// The **user's** intent is not this hook's to clear
/// ([`AutoStart::user_armed`]): a run's own console chunk marks the run as
/// auto-started even when the capture behind it was the user's click — the
/// switch-off branch of `connect` returns `Ok` without starting anything — so
/// clearing the intent here on that run's exit is how the Run-console gate
/// ([`console_capture_on`]) used to close under a user who had just clicked
/// 「捕获」: rows stopped, the panel said nothing, and the next click started
/// capture again instead of stopping it (2026-12-10).
pub fn on_run_exited(root: &str, run_id: &str) {
    // The same normalised key [`on_run_output`] wrote (A5): the exit event's root
    // and the start event's root are two host calls and may spell the directory
    // differently.
    let key = bridge::normalize_root(root);
    let (mine, user_armed) = {
        let state = auto_start_slot();
        (
            state
                .auto_runs
                .get(&key)
                .is_some_and(|started| started == run_id)
                && state.started_by_auto.contains(&key),
            // This project's own click (lane multiwindow-isolation): a run of A
            // ending must not read B's standing intent as A's.
            state.user_armed.contains(&key),
        )
    };
    if !mine {
        return;
    }
    // Bookkeeping first: this run is over, and the stopping below must not be
    // undone by a stale entry (the next run of the project has a new id).
    {
        let mut state = auto_start_slot();
        state.started_by_auto.remove(&key);
        state.auto_runs.remove(&key);
    }
    if user_armed {
        // "The user asked for capture, and it is theirs to end": only this
        // hook's claim on the run goes. `desired_running` stays set, so the
        // console gate stays open and a waiting session keeps dialling.
        return;
    }
    host::log(
        LogLevel::Warn,
        &format!("-- capture-start (auto/run): stopping for {root}, the run ended ({run_id})"),
    );
    auto_start_slot().desired_running.remove(&key);
    let wait_key = bridge::WaitKey::of_root(root);
    let _ = bridge::disconnect(&wait_key);
    // This project's frame, not the invoking window's: the exit event's window is
    // the one that owns the run, but the push is a broadcast and the page that
    // must repaint is the project's (lane multiwindow-isolation).
    common::push_view_best_effort(log_panel::VIEW_ID, log_panel::push_state_for(&wait_key));
}

/// The one chain both triggers run: same stages, same budget, same Output.
///
/// `label` only decorates the failure line, so a host log says which trigger it
/// was. The reference has one `startCapture` and two callers; this is that shape.
fn start_chain(
    project: &openidea_plugin::Project,
    port: u16,
    clock: &mut Clock,
    label: &str,
) -> bool {
    match connect(project, port, clock) {
        Ok(text) => {
            let _ = common::emit(&text);
            // Past every gate that could refuse, so the user's standing intent is
            // recorded: a rebuilt view connection has something to restore (lane
            // capture-rearm). Set here and not at the entry point — a probe that
            // found nobody must not leave an intent behind.
            //
            // `was` is the reason for the push below: an automatic start's frames
            // are pushed from **inside** `connect` (the switch-off branch, the
            // first-frame wait, `Connected`), i.e. before this line runs, so the
            // last frame the panel has may still say `run_console.gated: true`
            // ("subscribed, rows dropped") for a start that has just opened the
            // gate. One push when the intent is news is what makes the panel's
            // next frame agree with the host; a click has already set the intent
            // at [`run`]'s entry, so it costs nothing there.
            // This project's intent (lane multiwindow-isolation): the chain runs
            // for one project, and its success says nothing about another
            // window's.
            let key = bridge::WaitKey::of_project(project);
            // `insert` answers "was it news", which is what the push below asks:
            // a click already recorded this project's intent at [`run`]'s entry.
            let is_new = auto_start_slot()
                .desired_running
                .insert(key.as_str().to_owned());
            if is_new {
                // The slot's guard is released above: `push_state` takes its own
                // locks and calls into the host, and holding one across the other
                // is how a deadlock starts.
                common::push_view_best_effort(log_panel::VIEW_ID, log_panel::push_state_for(&key));
            }
            true
        }
        Err(error) => report_auto(label, &error),
    }
}

/// Writes an automatic start's failure where it can be read: the Output tab (the
/// reason sits there for the first click to find) and one WARN line, since the
/// host's own log keeps WARN and above. Returns `false`: nothing started.
fn report_auto(label: &str, error: &CliError) -> bool {
    let line = format!(
        "-- capture-start ({label}): {} [{}]\n",
        error.detail, error.key
    );
    let _ = common::emit(&line);
    host::log(LogLevel::Warn, line.trim_end());
    false
}

/// Whether `key`'s project has been stopped: the in-memory intent or the
/// persistent marker.
///
/// The marker is read **once** per process and kept in [`AutoStart::marker`]: the
/// host's `storage::get` is not the cheap key-value read its name suggests — it
/// resolves the storage directory by creating it and re-applying its private ACL
/// on every call (300–400 ms measured on Windows), which was most of this
/// plugin's 500 ms call budget. The marker only changes through this module, so
/// the copy cannot go stale.
///
/// A failed read answers "not suppressed": a storage the host refuses must not
/// turn into "capture never starts again".
///
/// **Where it is read matters as much as how often** (lane
/// capture-budget-and-port-hints, A1): every caller reads it *before* it starts
/// its [`Clock`], so the 300–400 ms the host spends on this one call is never
/// part of the time the budget prices. Left inside the window it was 300–400 ms
/// of the 512 ms that turned an automatic start into "budget 512 ms > 400 ms"
/// with the agent up and listening.
///
/// Per project since lane multiwindow-isolation: the marker names the root it
/// belongs to, so a stop recorded in one window does not keep another window's
/// project quiet after a restart. One storage read still answers every project —
/// the marker names one root, and every other root is "not stopped" by the same
/// answer.
fn suppressed_for(key: &bridge::WaitKey) -> bool {
    let marker = marker();
    // A marker that names no root ([`ANY_PROJECT`]) stops every project, which is
    // what it meant when it was written: a call with no project, or an older
    // build's `"1"`.
    match marker {
        Marker::Stopped(root) => root.is_empty() || root == key.as_str(),
        Marker::Unread | Marker::Clear => false,
    }
}

/// The marker, read through the host at most once per process.
fn marker() -> Marker {
    // Take the slot's current value out in a scope that ends **before** the
    // storage read below: `if let Marker::Unread = auto_start_slot().marker`
    // keeps that temporary `MutexGuard` alive for the whole `if let` body in
    // Rust 2021, so the write back into the same mutex deadlocks (the slot is
    // one non-reentrant `Mutex`). Clone first, drop the guard, then read/write.
    let current = auto_start_slot().marker.clone();
    if let Marker::Unread = current {
        let read = read_stop_marker();
        auto_start_slot().marker = read;
    }
    auto_start_slot().marker.clone()
}

/// The one `host::storage::get` behind [`marker`], with the cost a test can
/// state (see [`spend_storage_cost_for_tests`]).
fn read_stop_marker() -> Marker {
    let read = match host::storage::get(SUPPRESSED_KEY) {
        Ok(Some(value)) => Marker::Stopped(marker_root(&value)),
        // Absent, or a storage the host refuses: neither is a decision.
        Ok(None) | Err(_) => Marker::Clear,
    };
    #[cfg(test)]
    spend_storage_cost_for_tests();
    read
}

/// The root a stored marker names; the empty string ([`ANY_PROJECT`]) for a
/// marker that names none.
///
/// `"1"` is what this key held before the stop was per project, and it meant
/// "every project"; [`ANY_PROJECT`] is how the same meaning is written now. Both
/// read back as "any", so an IDE that upgrades mid-stop does not silently start
/// dialling again — and a stop from a call that served no window is written the
/// same way.
fn marker_root(value: &str) -> String {
    let trimmed = value.trim();
    if trimmed.is_empty() || trimmed == "1" || trimmed == ANY_PROJECT {
        return String::new();
    }
    bridge::normalize_root(trimmed)
}

// How long one `host::storage` call costs, in milliseconds, when a test says so.
//
// The real number is 300–400 ms on Windows and a test cannot measure the host it
// is not running on, so the cost is *stated* here instead: the case that guards
// A1 spends it and then asserts the automatic start still dialled.
#[cfg(test)]
thread_local! {
    static STORAGE_COST_MS: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
}

/// States the cost of one `host::storage` call for the current test thread
/// (`0`: the mock's own, free, storage).
#[cfg(test)]
fn set_storage_cost_for_tests(ms: u64) {
    STORAGE_COST_MS.with(|cost| cost.set(ms));
}

/// Spends the cost a test stated, once per `host::storage` call.
///
/// A real sleep, not a fake clock: the point of the case is that the *clock*
/// this module measures with does not see this time, so the time has to be spent
/// where the storage call is.
#[cfg(test)]
fn spend_storage_cost_for_tests() {
    let ms = STORAGE_COST_MS.with(std::cell::Cell::get);
    if ms > 0 {
        std::thread::sleep(std::time::Duration::from_millis(ms));
    }
}

/// Records the stop marker for `key`, one WARN when the store refuses it.
///
/// Deliberately non-blocking (plan R5): the stop still holds for this session
/// through [`desired_running_for`], it just will not outlive it, and a stop click
/// must never fail because a key-value write did.
///
/// The stored value is the **root** the stop belongs to ([`ANY_PROJECT`] when the
/// call served no window), so the next IDE start knows which project was stopped
/// instead of stopping all of them (lane multiwindow-isolation).
fn set_suppressed(key: &bridge::WaitKey) {
    // The copy first: a stop must hold for this session even when the write
    // below is refused (the WARN says exactly that).
    auto_start_slot().marker = Marker::Stopped(key.as_str().to_owned());
    let stored = if key.is_none() {
        ANY_PROJECT
    } else {
        key.as_str()
    };
    let written = host::storage::set(SUPPRESSED_KEY, stored);
    #[cfg(test)]
    spend_storage_cost_for_tests();
    if written.is_ok() {
        return;
    }
    let first_time = {
        // The slot's guard is released before the log call below: `host::log` is
        // a host call, and holding a lock across one is how a deadlock starts.
        let mut state = auto_start_slot();
        !std::mem::replace(&mut state.storage_warned, true)
    };
    if first_time {
        host::log(
            LogLevel::Warn,
            &format!(
                "-- capture-start (auto): could not record the stop in {SUPPRESSED_KEY}; this session stays stopped, the next one will not"
            ),
        );
    }
}

/// Withdraws `key`'s stop marker. A run and an explicit start both do this, and
/// both ignore a failure: the marker left in place is already the safe direction.
///
/// Only a marker this project owns is withdrawn (lane multiwindow-isolation): a
/// start in window B must not resurrect the stop window A recorded, which is what
/// one process-wide marker did. A marker that names every project
/// ([`ANY_PROJECT`]) *is* this project's to withdraw — it was the old global
/// marker, and the user asking for capture is the withdrawal it was waiting for.
fn clear_suppressed(key: &bridge::WaitKey) {
    // Read the *slot*, never the storage: this runs on the run path, inside a
    // 500 ms event batch, and `host::storage::get` is one 300–400 ms call (lane
    // capture-budget-and-port-hints, A1 — that read is what turned an automatic
    // start into "budget spent"). An unread marker is therefore withdrawn
    // without being read: a run and a click are the user's own confirmation, and
    // withdrawing is the safe direction. The cost of that shortcut is the one
    // case a per-project marker could otherwise tell apart — a run in A clearing
    // a marker that named B while this process has not read it yet — and B's own
    // next run clears it anyway.
    match auto_start_slot().marker.clone() {
        Marker::Unread => {}
        // Nothing recorded: there is nothing to withdraw, and the memory already
        // says "no project stopped" — skipping the delete saves the same
        // 300–400 ms the read would cost.
        Marker::Clear => return,
        Marker::Stopped(root) if root.is_empty() || root == key.as_str() => {}
        // Another project's stop is not this call's to forget.
        Marker::Stopped(_) => return,
    }
    auto_start_slot().marker = Marker::Clear;
    let _ = host::storage::delete(SUPPRESSED_KEY);
    #[cfg(test)]
    spend_storage_cost_for_tests();
    // A test-visible trace of the withdrawal, and why it is needed: the order
    // "withdraw the stop, then start" is the reference's
    // 项目启动 = 再次确认, and the mock's storage offers no ordering to assert
    // against (its `fetch` holds the state borrow, so a probe handler cannot
    // read storage back). This counter lets a test say "the withdrawal happened
    // before the first port probe" from the inside.
    #[cfg(test)]
    CLEAR_COUNT.with(|count| count.set(count.get() + 1));
}

/// Forgets the marker unconditionally: the test resets, which start from no
/// state at all rather than from one project's decision.
#[cfg(test)]
fn clear_marker_for_tests() {
    auto_start_slot().marker = Marker::Clear;
    let _ = host::storage::delete(SUPPRESSED_KEY);
    spend_storage_cost_for_tests();
}

// How many times `clear_suppressed` ran (tests read it to pin the order, see
// `a_run_withdraws_the_stop_before_it_starts`). A thread-local `Cell`, not a
// slot field, because it is a trace of *when* the withdrawal happened, which is
// the one thing the shared state cannot answer.
#[cfg(test)]
thread_local! {
    static CLEAR_COUNT: std::cell::Cell<u32> = const { std::cell::Cell::new(0) };
}

#[cfg(test)]
pub(crate) fn clear_suppressed_count() -> u32 {
    CLEAR_COUNT.with(std::cell::Cell::get)
}

#[cfg(test)]
pub(crate) fn reset_clear_suppressed_count() {
    CLEAR_COUNT.with(|count| count.set(0));
}

/// A stop click turns the automatic start off **for that project** until the
/// user runs it again or asks for capture themselves.
///
/// Session memory **and** the persistent marker: the marker is what makes a stop
/// outlive the IDE (plan D3 — before this, stopping and restarting the IDE
/// dialled again, so "stop" looked broken).
///
/// The `here()` spelling of [`note_user_stop_in`], for the tests that drive the
/// hook without an invocation. Every production stop has an `Invocation` and
/// passes the key it resolved, so this exists only where "the current window" is
/// the mock's one project.
#[cfg(test)]
pub fn note_user_stop() {
    note_user_stop_in(&bridge::WaitKey::here());
}

/// [`note_user_stop`] for `key`'s project.
///
/// Per project since lane multiwindow-isolation: the click is a decision about
/// the window it was made in. It used to clear `desired_running`,
/// `user_armed` and `started_by_auto` wholesale, so stopping in window A also
/// closed window B's console gate and dropped B's "this hook started it" record —
/// B's panel then stopped receiving rows with nothing on screen saying why.
pub fn note_user_stop_in(key: &bridge::WaitKey) {
    set_suppressed(key);
    let mut state = auto_start_slot();
    // The explicit stop is the one thing that clears the standing intent, and it
    // is why a rebuilt view connection must not put capture back: "I turned it
    // off" outlives a webview reload (lane capture-rearm). `capture-stop` calls
    // this before it touches the session, so a stop that finds nothing open still
    // counts as the decision.
    state.desired_running.remove(key.as_str());
    state.user_armed.remove(key.as_str());
    state.started_by_auto.remove(key.as_str());
    // Which run the stop is about: the one this root is running right now, i.e.
    // the record [`on_run_output`] keeps for de-duplication. It moves to
    // [`AutoStart::stopped_runs`] rather than being dropped, because the console
    // keeps streaming after the click and every further chunk of the *same* run
    // used to re-enter the chain, withdraw the stop marker and reopen the
    // channel (2026-12-10, H3-b — the button stayed on 停止捕捉 for the whole
    // run). Only this root's record moves: another window's run is not this
    // click's to forget.
    if let Some(run) = state.auto_runs.remove(key.as_str()) {
        state.stopped_runs.insert(key.as_str().to_owned(), run);
    }
}

/// The user asked for capture again (click or keybinding): the stop decision is
/// withdrawn, in memory and on disk.
///
/// The only production caller is [`run`] — the click, the keybinding and the
/// palette all land there — which is what makes [`AutoStart::user_armed`] mean
/// "the user asked for this" and not "something started capture".
///
/// The `here()` spelling of [`note_user_start_in`] (see [`note_user_stop`] for
/// why it is test-only).
#[cfg(test)]
pub fn note_user_start() {
    note_user_start_in(&bridge::WaitKey::here());
}

/// [`note_user_start`] for `key`'s project (lane multiwindow-isolation: a click
/// in window A must not withdraw the stop window B recorded).
pub fn note_user_start_in(key: &bridge::WaitKey) {
    clear_suppressed(key);
    let mut state = auto_start_slot();
    state.desired_running.insert(key.as_str().to_owned());
    state.user_armed.insert(key.as_str().to_owned());
    // A click is the user asking for capture **again**, so no run of this project
    // is "the run I stopped" any more: the record only exists to keep a stopped
    // run's own chunks from reopening the channel, and the user has just reopened
    // it.
    state.stopped_runs.remove(key.as_str());
}

/// Whether the user still wants capture running for the project this call serves
/// (lane capture-rearm).
///
/// `true` after a click / keybinding / the empty state's entry, and after an
/// automatic start that got past every gate; `false` from a fresh process and
/// after an explicit stop. The session's own state is **not** part of this
/// answer — that is the point: a socket can die while the intent survives, and
/// the rebuilt view connection is what turns the intent back into a session.
pub fn desired_running() -> bool {
    desired_running_for(&bridge::WaitKey::here())
}

/// [`desired_running`] for `key`'s project (lane multiwindow-isolation).
///
/// A call that serves no window ([`WaitKey::NONE`]) asks about the plugin as a
/// whole: "is capture on?" has no project to be about there, and answering "no"
/// would make a windowless drain treat a live capture as stopped.
pub fn desired_running_for(key: &bridge::WaitKey) -> bool {
    let state = auto_start_slot();
    if key.is_none() {
        return !state.desired_running.is_empty();
    }
    state.desired_running.contains(key.as_str())
}

/// Whether console text may be fed to the panel right now (the project this call
/// serves).
///
/// Lane capture-auto-on-run, the console gate (plan §4.7, choice A): the Run
/// console is a capture *source*, so it follows the same state as the button.
/// Text arriving while capture is off must not become rows — that was the second
/// way the panel "looked like capture turned itself on": the button said 捕捉 and
/// SQL kept appearing. The state is "the user wants capture" or "an automatic
/// start is live for a run"; a stop clears both, and the next run sets the second
/// one again.
///
/// The `here()` spelling of [`console_capture_on_for`] (see [`note_user_stop`]
/// for why it is test-only).
#[cfg(test)]
pub fn console_capture_on() -> bool {
    console_capture_on_for(&bridge::WaitKey::here())
}

/// [`console_capture_on`] for `key`'s project (lane multiwindow-isolation).
///
/// A stop in window A used to close this gate for every project, so B's console
/// went quiet while B's run was still producing. The whole-plugin answer for a
/// call that serves no window is the same degradation as
/// [`desired_running_for`]'s: one subscription, one stream, no project to
/// attribute it to.
pub fn console_capture_on_for(key: &bridge::WaitKey) -> bool {
    let state = auto_start_slot();
    if key.is_none() {
        return !state.desired_running.is_empty() || !state.started_by_auto.is_empty();
    }
    state.desired_running.contains(key.as_str()) || state.started_by_auto.contains(key.as_str())
}

/// Clears the process-wide hook state, and the stop marker with it. Tests share
/// [`AUTO_START`] and run in parallel, so a test that counts `capture-start`
/// lines has to start from a known state: another test's Stop would otherwise
/// read as "the switch is on but nothing started".
///
/// The marker is storage, not memory, so this reset has to clear it too — it is
/// process-wide state exactly like the slot. It is cleared **unconditionally**
/// ([`clear_marker_for_tests`]): a reset starts from no state at all, not from
/// one project's decision.
#[cfg(test)]
pub fn reset_auto_start_state() {
    *auto_start_slot() = AutoStart::default();
    clear_marker_for_tests();
}

#[cfg(test)]
pub(crate) fn reset_auto_start_for_tests() {
    *auto_start_slot() = AutoStart::default();
    clear_marker_for_tests();
}

/// The project an automatic start belongs to.
///
/// The invoking window's project wins (a command or an event serves one window),
/// which `host::invoking_project` answers; activation serves no window, so the
/// first open project is used — the choice `views::workbench` already makes when
/// it lists files.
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

/// The project a run belongs to: the invoking window's when that one is `root`,
/// else the open project whose root is `root`.
///
/// The console event arrives in the window that owns the run, so
/// `host::invoking_project` is normally the answer; matching the root is what
/// keeps two windows from starting capture for each other's project.
fn auto_project_for(root: &str) -> Result<openidea_plugin::Project, CliError> {
    if let Some(project) = host::invoking_project()
        && project.root().is_ok_and(|mine| mine == root)
    {
        return Ok(project);
    }
    if let Some(project) = host::projects()
        .map_err(|error| CliError::new(common::KEY_NO_PROJECT, error.to_string()))?
        .into_iter()
        .find(|project| project.root().is_ok_and(|mine| mine == root))
    {
        return Ok(project);
    }
    // A root the host no longer reports (the project was closed between the run
    // starting and its first chunk): fall back to the invoking project rather than
    // refuse, because the run is really happening.
    auto_project()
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
    // The port below `first` that a scan can land on is the agent's **pinned**
    // one, because that is the only candidate outside the setting's window
    // ([`bridge::fallback_port`]) and it is probed first. Neither of the other
    // two sentences fits it: nothing was "taken" there and nothing "fell back" —
    // the pinned port wins because it is the one the agent binds, and the
    // setting's window is what the plugin tries after it.
    if port == bridge::DEFAULT_PORT && port < first {
        return t(bridge::KEY_DEFERRED_PINNED)
            .replace("{first}", &first.to_string())
            .replace("{port}", &port.to_string());
    }
    // Two directions, two sentences. `port < first` is the remaining fallback:
    // the window above the setting was walked with nothing answering, and the
    // scan went on to a lower port — nothing was "taken" there, so the forward
    // sentence would be a lie (2026-12-07: the bar read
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
fn range_busy_text(waiting: &bridge::Waiting) -> String {
    let mut text = t(bridge::KEY_RANGE_BUSY)
        .replace("{first}", &waiting.first.to_string())
        .replace("{last}", &waiting.last.to_string());
    // The scan tried a port outside the window too, so the sentence names it:
    // "no agent answered on 17891–17900" alone sends the reader looking at a
    // range the agent was never in (B2).
    if let Some(fallback) = waiting.fallback {
        text = format!(
            "{text}; {}",
            t(bridge::KEY_STATUS_FALLBACK).replace("{port}", &fallback.to_string())
        );
    }
    text
}

/// The pinned port a `capture.port` disagrees with, or `None` when they agree.
///
/// The agent's port is not a setting: it is the `port=<n>` argument the host
/// injects from `[[contributes.javaAgents]]`, which is a static
/// [`bridge::DEFAULT_PORT`]. So a moved `capture.port` is not a port the agent
/// will bind — it is a hint the plugin follows *after* the pinned one, and the
/// user is the only one who can decide which side to move.
fn port_needs_pinning_notice(port: u16) -> Option<u16> {
    (port != bridge::DEFAULT_PORT).then_some(bridge::DEFAULT_PORT)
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
            !text.contains(bridge::KEY_RANGE_BUSY),
            "a window where nothing answered is not taken: {text}"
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
        assert_eq!(waiting.status_key(), bridge::KEY_STATUS_WINDOW_IDLE);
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
    fn a_disabled_switch_opens_the_settings_deep_link_to_that_row() {
        // API 1.26: `open_settings("<page>#<key>")` makes the host scroll to and
        // highlight the declared setting. `request_enhanced` is the panel's
        // 「启用增强捕获」 entry, so it must land on the exact switch named by
        // KEY_SETTING_OFF / KEY_SETTING_OFF_HINT.
        let host = MockHost::install();
        let _guard = crate::capture::bridge::test_guard();
        host.set_setting(bridge::ENHANCED_SETTING, "false");

        let out = request_enhanced(&host.invocation()).unwrap();
        assert!(out.is_none(), "the text goes to the Output channel");
        let text = &host.output()[common::CHANNEL];
        assert!(text.contains(KEY_SETTING_OFF), "{text}");
        assert!(text.contains(KEY_SETTING_OFF_HINT), "{text}");
        assert_eq!(
            host.opened_settings(),
            [Some(format!("sql-log#{}", bridge::ENHANCED_SETTING))],
            "the deep link names the disabled switch and no other call is made"
        );
        assert!(bridge::waiting().is_none(), "no dial with the switch off");
    }

    #[test]
    fn the_settings_deep_link_key_is_declared_in_the_sql_log_schema() {
        // The host validates `<page>#<key>` against the page's declared
        // properties and returns NotFound for an unknown key, so the deep-link
        // key must stay in sync with `settings/sql-log.json` (the `sql-log`
        // page's schema in `plugin.toml`).
        let schema: serde_json::Value =
            serde_json::from_str(include_str!("../../settings/sql-log.json")).unwrap();
        assert!(
            schema["properties"]
                .as_object()
                .is_some_and(|props| props.contains_key(bridge::ENHANCED_SETTING)),
            "sql-log#{} must be a declared sql-log property",
            bridge::ENHANCED_SETTING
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
    ///
    /// `storage` is granted because the stop marker lives there since lane
    /// capture-auto-on-run; `run.output` because the console is what delivers the
    /// run signal now.
    fn auto_host() -> MockHost {
        MockHost::install().with_capabilities(&[
            "project.read",
            "events",
            "net:127.0.0.1",
            "run.output",
            "storage",
        ])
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

    /// Acceptance 1, and the lane's headline: nobody is listening, so the chain
    /// never reaches a dial and never paints a frame. **That is the new
    /// behaviour** — before this lane the automatic start dialled anyway, went
    /// into the waiting state and armed the retry ladder, so an IDE start with
    /// the switch on looked like capture was already running (plan D1/D2).
    ///
    /// What is left is one line in the host log: "no `capture-start` line in the
    /// log at all" is exactly how the bug that opened this lane read, so the
    /// passive case has to be findable.
    #[test]
    fn an_auto_start_nobody_answers_stays_passive_and_never_dials() {
        let host = auto_host();
        let _guard = bridge::test_guard();
        host.set_setting(AUTO_SETTING, "true");
        // Real order: `activate` subscribes the console first, then probes. With
        // the grant in place the subscription lands, so the passive case has no
        // degradation to report.
        assert!(
            crate::capture::run_output::ensure_subscription(),
            "the console subscription clicked, so there is a run signal"
        );

        let mut clock = Clock::fixed(u64::from(bridge::PROBE_TIMEOUT_MS) + 10);
        assert!(
            !probe_if_due_with(
                &host.invocation(),
                &mut clock,
                suppressed_for(&bridge::WaitKey::here())
            ),
            "nothing is listening, so nothing starts"
        );
        assert!(
            bridge::waiting().is_none(),
            "passive mode records no wait: the panel must not show a capture in progress"
        );
        // No dial and no wait: passive mode explains nothing about the port on
        // the tab. (A degraded run signal does get one line of its own — that
        // case grants no `run.output`, and
        // `an_auto_start_without_the_console_grant_says_so` pins it.)
        let text = host
            .output()
            .get(common::CHANNEL)
            .cloned()
            .unwrap_or_default();
        assert!(
            !text.contains(bridge::KEY_WAITING) && !text.contains(bridge::KEY_CONNECTED),
            "passive mode reports no dial: {text:?}"
        );
        assert!(
            !text.contains(crate::capture::run_output::KEY_NO_RUN_SIGNAL),
            "the console is granted, so there is no degradation to report: {text:?}"
        );
        assert!(!bridge::Stats::current().connected);
        assert!(
            host.logs()
                .iter()
                .any(|(_, line)| line.contains("capture-start (auto): passive")),
            "the passive decision is findable in the host log: {:?}",
            host.logs()
        );
        // The probe really looked at the whole window.
        assert_eq!(
            host.requests().len(),
            bridge::port_window(bridge::DEFAULT_PORT).len(),
            "every port in the window was probed once"
        );
    }

    /// Acceptance 2: the probe came back and the chain has already spent more
    /// than its budget — what a Windows `connect_timeout` produces on a loaded
    /// machine. The plugin must skip the dial, say why, and leave the rest to the
    /// panel's 2 s tick instead of risking the host's 500 ms kill line.
    ///
    /// Driven through [`connect`] rather than [`bootstrap_with`], because the
    /// bootstrap now stops one stage earlier when the clock is already over the
    /// line (the probe gate,
    /// `an_over_budget_auto_start_probes_no_port_at_all`). This case is the other
    /// half of the same rule: a chain that reaches the scan with a spent budget
    /// must not dial. An application that *is* up still gets the click's chain,
    /// budget and all.
    #[test]
    fn an_over_budget_chain_skips_the_dial_and_waits() {
        let host = auto_host();
        let _guard = bridge::test_guard();
        // Something answers, so the round gets past the probe and reaches the
        // gate that is in front of the dial.
        port_answers(&host);

        let mut clock = Clock::fixed(500);
        let text = connect(&project_of(&host), bridge::DEFAULT_PORT, &mut clock)
            .expect("the chain ran; it just did not dial");

        // The reason is the localized sentence with the numbers as data (A4):
        // the machine string `auto start skipped: budget 500 ms > 400 ms` was the
        // only thing this line used to carry, and it is English prose in a
        // Chinese UI.
        assert!(
            text.contains(&t(bridge::KEY_BUDGET)),
            "the reason is readable and in the user's language: {text}"
        );
        assert!(
            text.contains(&format!("t+500 ms, budget {AUTO_START_BUDGET_MS} ms")),
            "and it still states both numbers: {text}"
        );
        assert!(
            !text.contains("auto start skipped"),
            "the English machine string is gone from the Output tab: {text}"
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

    /// The probe gate (plan R6): the one-shot walk is up to ten candidates at
    /// [`bridge::PROBE_TIMEOUT_MS`] each — 1.2 s — and [`bootstrap`] is reached
    /// from `activate` and from every event batch, whose line is the host's
    /// **500 ms**. A chain that has already spent its budget therefore probes
    /// **nothing** and stays passive.
    ///
    /// Two things are pinned beyond the empty request list. The host log says
    /// "probe budget spent", **not** "nothing listening": the walk never ran, so
    /// it has no conclusion about the port to give, and reporting one would send
    /// a reader looking at the wrong thing. And the round costs one attempt, not
    /// an unbounded series of them: the immediate next batch is inside
    /// [`PROBE_RETRY_MS`] and probes nothing, while a round after it still gets
    /// the probe — "the project was already running, so opening it just connects"
    /// (T2) must not be lost to one loaded activation, and must not turn into a
    /// probe per event batch (the cost that crashed the plugin).
    #[test]
    fn an_over_budget_auto_start_probes_no_port_at_all() {
        let host = auto_host();
        let _guard = bridge::test_guard();
        host.set_setting(AUTO_SETTING, "true");
        // The console is subscribed, so the passive branch has no degradation to
        // report and the Output tab stays clean for the assertion below. (A
        // never-attempted console answers "run.output is missing" and writes its
        // own line — that case is
        // `an_auto_start_without_the_console_grant_says_so`'s.)
        assert!(crate::capture::run_output::ensure_subscription());

        let mut clock = Clock::fixed(AUTO_START_BUDGET_MS + 1);
        assert!(
            !probe_if_due_with(
                &host.invocation(),
                &mut clock,
                suppressed_for(&bridge::WaitKey::here())
            ),
            "passive: the application may well be down, and a spent budget proves nothing either way"
        );
        assert!(
            host.requests().is_empty(),
            "not one port was probed: {:?}",
            host.requests()
        );
        assert!(bridge::waiting().is_none(), "passive mode records no wait");
        assert!(!bridge::Stats::current().connected);
        assert!(
            !host
                .output()
                .get(common::CHANNEL)
                .cloned()
                .unwrap_or_default()
                .contains("-- capture-start"),
            "nothing is written to the Output tab for a spent budget: {:?}",
            host.output()
        );

        let logs = host.logs();
        assert!(
            logs.iter()
                .any(|(_, line)| line.contains("probe budget spent")),
            "the budget is named in the host log: {logs:?}"
        );
        assert!(
            logs.iter()
                .all(|(_, line)| !line.contains("nothing listening")),
            "a probe that never ran has no conclusion about the port: {logs:?}"
        );

        // The immediate next batch is inside the cooldown: it probes nothing, and
        // it does not write the line again — a batch stream is not a log stream.
        let mut again = Clock::fixed(0);
        assert!(!probe_if_due_with(
            &host.invocation(),
            &mut again,
            suppressed_for(&bridge::WaitKey::here())
        ));
        assert!(
            host.requests().is_empty(),
            "the cooldown keeps a batch stream from re-probing: {:?}",
            host.requests()
        );
        assert_eq!(
            host.logs()
                .iter()
                .filter(|(_, line)| line.contains("probe budget spent"))
                .count(),
            1,
            "the explanation is written once per root: {:?}",
            host.logs()
        );

        // A round after [`PROBE_RETRY_MS`] gets the probe the spent one skipped.
        {
            let mut state = auto_start_slot();
            for at in state.probed_at.values_mut() {
                *at = at.saturating_sub(PROBE_RETRY_MS + 1);
            }
        }
        let mut later = Clock::fixed(0);
        assert!(
            !probe_if_due_with(
                &host.invocation(),
                &mut later,
                suppressed_for(&bridge::WaitKey::here())
            ),
            "still nothing is listening"
        );
        assert_eq!(
            host.requests().len(),
            bridge::port_window(bridge::DEFAULT_PORT).len(),
            "the cooldown expired, so the one-shot probe runs again"
        );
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
        assert!(probe_if_due_with(
            &host.invocation(),
            &mut clock,
            suppressed_for(&bridge::WaitKey::here())
        ));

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

    /// The literal entry point — `probe_if_due(&host.invocation())`, which is what `activate` calls —
    /// on the host's real clock. Two things are pinned: a probe runs once per
    /// project root, and with nobody listening it starts nothing at all.
    #[test]
    fn bootstrap_probes_once_per_project_and_starts_nothing_without_a_listener() {
        let host = auto_host();
        let _guard = bridge::test_guard();
        host.set_setting(AUTO_SETTING, "true");

        assert!(
            !probe_if_due(&host.invocation()),
            "the switch is on and a project is open, but no application is running"
        );
        assert!(
            bridge::waiting().is_none(),
            "so there is nothing to wait for"
        );
        assert!(!bridge::Stats::current().connected);
        assert!(!probe_if_due(&host.invocation()), "one probe per project");
    }

    /// The click still arms the first beat itself — the deferral below is only
    /// for a windowless chance, and this lane did not touch the click.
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

        // Since lane capture-auto-on-run the switch alone is **not** an intent:
        // it authorises the automatic start, and the run grants it. So the probe
        // finding nobody leaves `desired_running` false — which is what keeps a
        // rebuilt view connection from re-dialling a capture nobody started.
        reset_auto_start_for_tests();
        assert!(!desired_running(), "the reset did not clear the intent");
        host.set_setting(AUTO_SETTING, "true");
        assert!(
            !probe_if_due(&host.invocation()),
            "nobody is listening, so nothing started"
        );
        assert!(
            !desired_running(),
            "a passive probe is not an intent: the button stays on 捕捉"
        );

        // But an automatic start that really ran **is** one.
        port_answers(&host);
        assert!(
            on_run_output("/project", "run-1"),
            "the run started capture"
        );
        assert!(desired_running(), "an automatic start is an intent too");
    }

    // -- lane capture-auto-on-run: the stop marker and the run trigger --------

    /// The marker a stop writes, and what reads it back.
    fn marker(host: &MockHost) -> Option<String> {
        host.storage().get(SUPPRESSED_KEY).cloned()
    }

    /// M7: stopping is remembered **across processes**. In-process memory made
    /// it last exactly as long as the session, so "stop, then restart the IDE"
    /// dialled again (plan D3).
    #[test]
    fn a_stop_writes_the_persistent_marker_and_a_start_deletes_it() {
        let host = auto_host();
        let _guard = bridge::test_guard();
        assert_eq!(marker(&host), None, "a clean baseline");

        note_user_stop();
        assert_eq!(
            marker(&host).as_deref(),
            Some("/project"),
            "the stop is recorded for this project's root (lane multiwindow-isolation)"
        );
        // A restart: the slot is empty, the storage is not — that is the whole
        // point of putting the marker in `host::storage`. `reset_for_tests`
        // clears both (it stands for "a brand new process"), so the marker is
        // written again here and the *bootstrap* is what has to read it.
        reset_auto_start_for_tests();
        note_user_stop();
        assert_eq!(
            marker(&host).as_deref(),
            Some("/project"),
            "storage keeps the stop across a restart"
        );
        host.set_setting(AUTO_SETTING, "true");
        port_answers(&host);
        assert!(
            !probe_if_due(&host.invocation()),
            "a stopped session must not connect even with the application up"
        );
        assert!(
            bridge::waiting().is_none(),
            "and it must not paint a waiting frame either"
        );

        note_user_start();
        assert_eq!(marker(&host), None, "asking for capture withdraws the stop");
    }

    /// Lane capture-probe-budget: the stop marker is read from `host::storage`
    /// **once** per process and then kept in memory.
    ///
    /// `storage::get` is not the cheap key-value read its name suggests: the
    /// host resolves the storage directory by creating it and re-applying its
    /// private ACL on every call (300–400 ms measured on Windows). That read sat
    /// in the automatic start's hot path, where it ate most of the 500 ms the
    /// host allows one call and pushed the port probe past its budget before it
    /// could probe a single port — the crash this lane fixes. The copy cannot go
    /// stale: the marker only changes through this module.
    #[test]
    fn the_stop_marker_is_read_once_and_then_kept_in_memory() {
        // Installed for the storage it provides; the module path below is what
        // reads and writes it.
        let _host = auto_host();
        let _guard = bridge::test_guard();
        assert!(
            !suppressed_for(&bridge::WaitKey::here()),
            "a clean baseline answers \"not stopped\""
        );

        // Written behind the module's back: a cached read must not see it, or
        // the read was not cached and the cost is back.
        host::storage::set(SUPPRESSED_KEY, "1").expect("the mock grants storage");
        assert!(
            !suppressed_for(&bridge::WaitKey::here()),
            "the second answer is the first one, not a fresh read"
        );

        // A stop through the module updates the copy…
        note_user_stop();
        assert!(suppressed_for(&bridge::WaitKey::here()));
        // …and a start clears it again.
        note_user_start();
        assert!(!suppressed_for(&bridge::WaitKey::here()));
    }

    /// Lane capture-probe-budget: one probe per root per [`PROBE_RETRY_MS`] —
    /// not one per event batch (what re-probing after a spent budget turned
    /// into, each round costing the whole call) and not one per session (which
    /// retired the probe on the first hiccup, so "the app was already running"
    /// never got a second chance).
    #[test]
    fn a_probe_is_due_once_per_interval() {
        // The slot is process-wide and the guard resets it; a host has to exist
        // for the guard itself, not for anything this test asks it.
        let _host = auto_host();
        let _guard = bridge::test_guard();
        assert!(probe_due_at("/p", 1_000), "the first round probes");
        assert!(
            !probe_due_at("/p", 1_000 + PROBE_RETRY_MS - 1),
            "inside the cooldown nothing is probed"
        );
        assert!(
            probe_due_at("/p", 1_000 + PROBE_RETRY_MS),
            "the cooldown expired, so the probe is due again"
        );
        assert!(probe_due_at("/q", 1_000), "each root has its own clock");
    }

    /// A storage the host refuses must not fail the stop click, and must warn
    /// once (plan R5): the session stays stopped, only the next one will not.
    #[test]
    fn a_storage_refusal_does_not_fail_the_stop() {
        // No `storage` grant: the mock answers `Denied` for every access.
        let host =
            MockHost::install().with_capabilities(&["project.read", "events", "net:127.0.0.1"]);
        let _guard = bridge::test_guard();
        host.set_setting(AUTO_SETTING, "true");

        note_user_stop();
        assert!(!desired_running(), "the session stop still holds");
        let warnings = host
            .logs()
            .into_iter()
            .filter(|(_, line)| line.contains("could not record the stop"))
            .count();
        assert_eq!(warnings, 1, "one WARN, not one per call: {:?}", host.logs());
        // And a second call does not repeat it.
        note_user_stop();
        let warnings = host
            .logs()
            .into_iter()
            .filter(|(_, line)| line.contains("could not record the stop"))
            .count();
        assert_eq!(warnings, 1, "the warning is reported once");
    }

    /// M5 + the T5 order: a run **withdraws the stop before it starts**, which is
    /// the reference's "项目启动 = 用户对自动监听的再次确认（设置优先）".
    ///
    /// The order is the claim, so it is *measured* rather than implied. The probe
    /// is the first thing the chain does, and the mock runs its fetch handler
    /// while the request is being made — so a handler that reads
    /// [`clear_suppressed_count`] sees how many withdrawals had happened **by the
    /// time the start began**. Swapping the two statements makes that reading 0
    /// and this case red.
    #[test]
    fn stopping_capture_in_one_project_does_not_stop_another() {
        let host = auto_host();
        let _guard = bridge::test_guard();
        host.set_setting(AUTO_SETTING, "true");
        // A fresh process: the slot has not read the marker yet.
        auto_start_slot().marker = Marker::Unread;
        let a = bridge::WaitKey::of_root("/project-a");
        let b = bridge::WaitKey::of_root("/project-b");
        note_user_stop_in(&a);
        assert!(suppressed_for(&a), "A's own stop is recorded");
        assert!(
            !suppressed_for(&b),
            "A's stop must not stop another project (lane multiwindow-isolation)"
        );
    }

    #[test]
    fn a_run_withdraws_the_stop_before_it_starts() {
        use std::cell::Cell;
        use std::rc::Rc;

        let host = auto_host();
        let _guard = bridge::test_guard();
        host.set_setting(AUTO_SETTING, "true");
        reset_clear_suppressed_count();
        // Withdrawals seen at the first port probe of the chain.
        let at_probe: Rc<Cell<Option<u32>>> = Rc::new(Cell::new(None));
        let seen = Rc::clone(&at_probe);
        host.on_fetch(move |_| {
            // Runs inside the mock's fetch, i.e. at the start of the chain.
            if seen.get().is_none() {
                seen.set(Some(clear_suppressed_count()));
            }
            Ok(openidea_plugin::HttpResponse {
                status: 200,
                headers: Vec::new(),
                body: Vec::new(),
            })
        });

        note_user_stop();
        assert_eq!(marker(&host).as_deref(), Some("/project"));

        let before = host.requests().len();
        assert!(on_run_output("/project", "run-1"), "the run starts capture");
        assert_eq!(marker(&host), None, "the run withdrew the stop");
        assert!(
            bridge::waiting().is_some(),
            "and the chain ran (the mock refuses ws://, which is the wait)"
        );
        assert!(
            host.requests().len() > before,
            "the start really probed the ports: {:?}",
            host.requests()
        );
        assert!(
            at_probe.get().is_some_and(|count| count > 0),
            "the stop was still recorded when the chain began probing              (withdrawals at first probe: {:?}) — a run has to clear it *first*",
            at_probe.get()
        );

        // The marker is gone *because of* the run, not because of the start: a
        // stop after it stays recorded until something clears it again.
        note_user_stop();
        assert_eq!(marker(&host).as_deref(), Some("/project"));
    }

    /// M8's edge: the run clears the marker even when the chain cannot dial yet,
    /// so the *next* chunk (or the panel's ladder) is not blocked by a stop that
    /// the run already withdrew.
    #[test]
    fn a_run_withdraws_the_stop_even_when_nothing_is_listening_yet() {
        let host = auto_host();
        let _guard = bridge::test_guard();
        host.set_setting(AUTO_SETTING, "true");
        // No `port_answers`: the dial has nothing to reach.

        note_user_stop();
        assert_eq!(marker(&host).as_deref(), Some("/project"));

        assert!(
            on_run_output("/project", "run-1"),
            "the chain ran even though nobody answered"
        );
        assert_eq!(
            marker(&host),
            None,
            "the run is the confirmation, whatever the dial did"
        );
        assert!(
            bridge::waiting().is_some(),
            "and the wait is there for the retry ladder"
        );
    }

    /// M6: the run id de-duplicates. A console is a stream of chunks and every
    /// chunk is an event, so a second chunk of the same run must not probe and
    /// dial again.
    #[test]
    fn the_same_run_started_twice_is_one_start() {
        let host = auto_host();
        let _guard = bridge::test_guard();
        host.set_setting(AUTO_SETTING, "true");
        port_answers(&host);

        assert!(on_run_output("/project", "run-4"), "the first chunk starts");
        let probes = host.requests().len();
        assert!(
            !on_run_output("/project", "run-4"),
            "the second chunk of the same run is not a new start"
        );
        assert_eq!(
            host.requests().len(),
            probes,
            "and it does not probe the ports again"
        );
        assert!(
            on_run_output("/project", "run-5"),
            "a different run (the next one) starts capture again"
        );
    }

    // -----------------------------------------------------------------
    // A stop is about the run it was pressed in (2026-12-10, H3-b)
    // -----------------------------------------------------------------
    //
    // The field defect: with `log.enhancedCapture` off, 「停止捕捉」 closed the
    // agent channel only, and the *same* run's next console chunk walked the
    // chain again (the stop had deleted the run's de-duplication record, and the
    // chunk withdrew the stop marker), so `desired_running` came back and the
    // button stayed on 停止捕捉 for the rest of the run. These three cases are the
    // semantics the fix has to hold: same run → stays stopped, next run → starts
    // again, and the frame the page repaints from says so.

    /// The switch off is what the field reading was taken on, and it is also the
    /// worst case for this bug: `connect`'s switch-off branch returns `Ok`
    /// without dialling, so nothing fails on the way and the chunk's chain
    /// silently restores the intent.
    fn switch_off_and_auto_on(host: &MockHost) {
        host.set_setting(AUTO_SETTING, "true");
        host.set_setting(bridge::ENHANCED_SETTING, "false");
    }

    /// A stop keeps the run-console channel shut for the rest of the run it was
    /// pressed in.
    #[test]
    fn a_stop_keeps_the_run_console_channel_closed_for_the_same_run() {
        let host = auto_host();
        let _guard = bridge::test_guard();
        switch_off_and_auto_on(&host);

        assert!(
            on_run_output("/project", "run-1"),
            "the first chunk starts capture"
        );
        assert!(console_capture_on(), "and that is the gate open");

        note_user_stop();
        assert!(!console_capture_on(), "the stop shuts the gate");

        let restarted = on_run_output("/project", "run-1");
        // The symptom first: this is the gate the page's `run_console.gated`
        // reads, so it is the button the user sees.
        assert!(
            !console_capture_on(),
            "the channel the stop closed was reopened by the same run's own \
             console output: the button can never go back to 捕捉"
        );
        assert!(
            !restarted,
            "a chunk of the run the user just stopped is not a new start"
        );
        assert!(
            suppressed_for(&bridge::WaitKey::here()),
            "and the stop marker must survive those chunks too"
        );
    }

    /// …and it does not survive the next run: a new `runId` is the user running
    /// the project again, which is `log.autoCaptureOnStart`'s confirmation.
    #[test]
    fn a_stop_does_not_survive_the_next_run() {
        let host = auto_host();
        let _guard = bridge::test_guard();
        switch_off_and_auto_on(&host);

        assert!(on_run_output("/project", "run-1"), "the run starts capture");
        note_user_stop();
        assert!(
            !on_run_output("/project", "run-1"),
            "the run the stop was pressed in stays stopped"
        );
        assert!(
            !console_capture_on(),
            "and that is the same run, not the next one"
        );

        assert!(
            on_run_output("/project", "run-2"),
            "the next run of the project starts capture again"
        );
        assert!(
            console_capture_on(),
            "so the console gate is open for the new run"
        );
        assert!(
            !suppressed_for(&bridge::WaitKey::here()),
            "and the run withdrew the stop marker"
        );
    }

    /// The button: the page paints 「停止捕捉」 from `run_console.gated`, so the
    /// first frame pushed after a stop has to carry `gated: true` — even when the
    /// stopped run's console is still streaming into the same push interval.
    #[test]
    fn a_stop_clears_the_button_state_on_the_next_push() {
        let host = auto_host();
        let _guard = bridge::test_guard();
        switch_off_and_auto_on(&host);

        assert!(on_run_output("/project", "run-1"), "capture is on");
        note_user_stop();
        // The chunk that used to reopen the channel, then the push the panel
        // repaints from (what `capture-stop` does right after its own stop).
        let restarted = on_run_output("/project", "run-1");
        log_panel::push_state().unwrap();

        let frame = host
            .view_messages()
            .into_iter()
            .filter(|(view, _)| view == log_panel::VIEW_ID)
            .map(|(_, message)| message)
            .next_back()
            .expect("the push produced a state frame");
        let state: serde_json::Value = serde_json::from_str(&frame).expect("state is JSON");
        assert_eq!(
            state["status"]["run_console"]["gated"], true,
            "the frame the page is left holding still opens the console, so the \
             button stays on 停止捕捉: {frame}"
        );
        assert!(
            !restarted,
            "and the chunk behind that frame started nothing"
        );
    }

    /// The switch off means no run signal is acted on: the console may still be
    /// delivered, but the hook does nothing with it.
    #[test]
    fn a_run_does_nothing_while_the_switch_is_off() {
        let host = auto_host();
        let _guard = bridge::test_guard();
        port_answers(&host);
        host.set_setting(AUTO_SETTING, "false");

        assert!(
            !on_run_output("/project", "run-1"),
            "the switch is the permission, so nothing starts"
        );
        assert!(bridge::waiting().is_none());
        assert!(host.requests().is_empty(), "and nothing was probed");
    }

    /// M12: without `run.output` there is no run signal at all, so the automatic
    /// start cannot fire on its trigger — and says so instead of leaving the
    /// switch looking broken (plan §4.6, R1).
    #[test]
    fn an_auto_start_without_the_console_grant_says_so() {
        // No `run.output`: the console subscription is refused.
        let host = MockHost::install().with_capabilities(&[
            "project.read",
            "events",
            "net:127.0.0.1",
            "storage",
        ]);
        let _guard = bridge::test_guard();
        crate::capture::run_output::reset_for_tests();
        host.set_setting(AUTO_SETTING, "true");
        // Activation subscribes the console first; here that is `ensure_subscription`
        // so the refusal is recorded before the probe asks about it.
        assert!(
            !crate::capture::run_output::ensure_subscription(),
            "the grant is missing, so the subscription is refused"
        );

        assert!(
            !probe_if_due(&host.invocation()),
            "nothing is listening, so the probe starts nothing (the degraded path)"
        );
        let text = host
            .output()
            .get(common::CHANNEL)
            .cloned()
            .unwrap_or_default();
        assert!(
            text.contains(crate::capture::run_output::KEY_NO_RUN_SIGNAL),
            "the degradation is named with its key: {text}"
        );
        assert!(
            text.contains(crate::capture::run_output::CAPABILITY),
            "and it names the permission that is missing: {text}"
        );
        assert!(
            !text.contains("-- capture-start: waiting"),
            "still no waiting state: the project is not running: {text}"
        );
        assert!(bridge::waiting().is_none());
        crate::capture::run_output::reset_for_tests();
    }

    /// The sentence has to follow the direction the scan moved. `port > first`
    /// means the window's first port was busy; a `port` **below** `first` is the
    /// port the manifest pins, which the scan now probes first — claiming "was
    /// taken" there names a busy port that is not busy (2026-12-07 field report),
    /// and claiming "fell back" describes the wrong order (B1, 2026-12-11).
    #[test]
    fn the_deferral_sentence_matches_which_way_the_scan_moved() {
        let _host = MockHost::install();
        let forward = deferred_text(17891, 17893);
        assert!(forward.contains("17893"), "{forward}");
        assert!(forward.contains("taken by something else"), "{forward}");

        // The pinned port won: both numbers are named, and neither "taken" nor
        // "fell back" is claimed.
        let pinned = deferred_text(17891, bridge::DEFAULT_PORT);
        assert!(
            pinned.contains("17890") && pinned.contains("17891"),
            "{pinned}"
        );
        assert!(!pinned.contains("taken by something else"), "{pinned}");
        assert!(!pinned.contains("fell back"), "{pinned}");

        // A lower port that is not the pinned one keeps the old backward reading
        // (the scan walked a window above it and nothing answered).
        let back = deferred_text(17905, 17900);
        assert!(back.contains("17900") && back.contains("17905"), "{back}");
        assert!(back.contains("fell back to"), "{back}");
        assert!(!back.contains("taken by something else"), "{back}");
    }

    // -----------------------------------------------------------------
    // Lane capture-budget-and-port-hints (2026-12-11)
    // -----------------------------------------------------------------
    //
    // Two field defects, one round of fixes. The first: the automatic start
    // reported `auto start skipped: budget 512 ms > 400 ms` with the agent up and
    // listening, because the host's `storage::get` (300–400 ms on Windows) sat
    // *inside* the budget window and the dial had the same gate as the probe. The
    // second: with `capture.port = 17891`, the scan probed nine ports before the
    // one the agent is pinned to, and the sentences never named 17890 at all.

    /// Something answers on exactly one port, so a round has one candidate to
    /// dial (and the rest of the window refuses, as a free port does).
    fn only_port_answers(host: &MockHost, port: u16) {
        let url = format!("http://127.0.0.1:{port}/");
        host.on_fetch(move |request| {
            if request.url == url {
                Ok(openidea_plugin::HttpResponse {
                    status: 200,
                    headers: Vec::new(),
                    body: Vec::new(),
                })
            } else {
                Err(Error::NotFound(format!("nothing on {}", request.url)))
            }
        });
    }

    /// A1: the stop marker's read is the expensive half of the chain and it is
    /// not what the budget prices, so it happens before the clock starts.
    ///
    /// The mock's storage is free, so the host's 300–400 ms is **stated** here
    /// (`set_storage_cost_for_tests`) and really spent — the reading under test is
    /// that the chain's own clock does not see it. 500 ms is chosen so that any
    /// reading of it is past the 400 ms budget: with the read inside the window
    /// the round pauses in front of its first probe, and with it outside the round
    /// dials (the mock refuses `ws://`, so the recorded reason is the dial's).
    #[test]
    fn a_slow_storage_read_does_not_spend_the_auto_budget() {
        let host = auto_host();
        let _guard = bridge::test_guard();
        host.set_setting(AUTO_SETTING, "true");
        port_answers(&host);
        // A brand-new process: nothing has read the marker yet, so this is the
        // call that costs.
        auto_start_slot().marker = Marker::Unread;
        set_storage_cost_for_tests(500);

        assert!(
            probe_if_due(&host.invocation()),
            "the chain ran: the storage read is not part of its budget"
        );
        let waiting = bridge::waiting().expect("the refused dial waits");
        assert_ne!(
            waiting.last_key,
            bridge::KEY_BUDGET,
            "the round was skipped for a budget it had not spent: {}",
            waiting.last_error
        );
        assert!(
            waiting.last_error.contains("wss"),
            "the round really dialled: {}",
            waiting.last_error
        );
        set_storage_cost_for_tests(0);
    }

    /// A2: a round that has spent its **scan** budget still dials the candidate
    /// that answered — the dial is one loopback upgrade, and skipping it is what
    /// left the automatic start reporting a budget over a live agent.
    ///
    /// The line is [`AUTO_START_DIAL_BUDGET_MS`], not the scan budget: a round
    /// that is over *both* still pauses (that is
    /// `an_over_budget_chain_skips_the_dial_and_waits`, unchanged).
    #[test]
    fn a_budget_overrun_still_dials_the_answering_port() {
        let host = std::rc::Rc::new(auto_host());
        let _guard = bridge::test_guard();
        only_port_answers(&host, bridge::DEFAULT_PORT);
        // The agent really is there, so a dial can prove itself.
        bridge::the_mock_agent_says_hello(&host, Some(4242));
        let project = project_of(&host);

        let mut clock = Clock::fixed(AUTO_START_BUDGET_MS + 1);
        assert_eq!(
            clock.gate(),
            bridge::Gate::DialOnly,
            "past the scan budget, inside the dial's line"
        );
        let text = connect_with(&project, bridge::DEFAULT_PORT, &mut clock, rearm_url)
            .expect("the chain ran");

        assert!(
            text.contains(bridge::KEY_CONNECTED),
            "the answering port was dialled: {text}"
        );
        assert!(
            bridge::Stats::current().connected,
            "and the session is live, not merely recorded"
        );
        assert!(
            bridge::waiting().is_none(),
            "a connection leaves no wait behind"
        );
        // Past both lines there is nothing to dial: the same round at the host's
        // kill line still pauses.
        assert_eq!(Clock::fixed(500).gate(), bridge::Gate::Shut);
    }

    /// A3: a round that only just fits leaves a line.
    ///
    /// Before this, only the rounds that overran said anything at all, so a chain
    /// that spent 350 ms of its 400 and dialled was invisible.
    #[test]
    fn a_chain_that_only_just_fits_still_leaves_a_line() {
        let host = auto_host();
        let _guard = bridge::test_guard();
        let mut clock = Clock::fixed(NEAR_BUDGET_MS + 1);
        clock.mark("probe");
        assert!(
            host.logs()
                .iter()
                .any(|(_, line)| line.contains("near the budget") && line.contains("probe")),
            "the near miss is in the host log: {:?}",
            host.logs()
        );
        // One line per chain, not one per stage: the log calls are themselves
        // part of what pushes a round over the line.
        clock.mark("dial");
        assert_eq!(
            host.logs()
                .iter()
                .filter(|(_, line)| line.contains("near the budget"))
                .count(),
            1,
            "{:?}",
            host.logs()
        );
    }

    /// A4: the panel states the budget reason in the user's language.
    ///
    /// The field reading had a Chinese UI holding `auto start skipped: budget
    /// 512 ms > 400 ms` in `lastError` while the bar fell through to the generic
    /// "waiting for the target application": the reason was there, in English,
    /// unread. Now the host names the key and pushes the sentence, and the
    /// numbers ride the Output tab as data.
    #[test]
    fn the_panel_shows_the_budget_reason_in_the_user_locale() {
        let host = auto_host();
        let _guard = bridge::test_guard();
        host.set_locale("zh-CN");
        port_answers(&host);

        let mut clock = Clock::fixed(500);
        let text = connect(&project_of(&host), bridge::DEFAULT_PORT, &mut clock)
            .expect("the chain ran; it just did not dial");
        log_panel::push_state().unwrap();

        let sentence = crate::i18n::t_in("zh-CN", bridge::KEY_BUDGET);
        assert!(text.contains(&sentence), "the reason is localized: {text}");
        assert!(
            !text.contains("auto start skipped"),
            "no English machine string in the Output tab: {text}"
        );
        assert!(
            text.contains("t+500 ms") && text.contains("budget 400 ms"),
            "the measurement is still readable as data: {text}"
        );

        let frame = host
            .view_messages()
            .into_iter()
            .filter(|(view, _)| view == log_panel::VIEW_ID)
            .map(|(_, message)| message)
            .next_back()
            .expect("the push produced a state frame");
        let state: serde_json::Value = serde_json::from_str(&frame).expect("state is JSON");
        assert_eq!(
            state["status"]["capture_waiting"]["statusKey"],
            bridge::KEY_BUDGET,
            "the bar is told which sentence to render: {frame}"
        );
        assert_eq!(
            state["labels"]["statusCaptureBudget"], sentence,
            "and the sentence is the user's locale: {frame}"
        );
    }

    /// A5: one run, one start, however the two host calls spell the root.
    ///
    /// The de-duplication lookup used the event's root and the insert used
    /// `project.root()`, so `F:\proj` and `f:/proj/` were two runs: every console
    /// chunk of the same run walked the chain again.
    #[test]
    fn the_same_run_is_not_started_twice_when_root_spelling_differs() {
        let host = auto_host();
        let _guard = bridge::test_guard();
        host.set_setting(AUTO_SETTING, "true");
        port_answers(&host);
        host.set_project_root(Some("f:/proj"));

        assert!(
            on_run_output("F:\\proj", "run-1"),
            "the first chunk starts capture"
        );
        let probes = host.requests().len();
        assert!(probes > 0, "the round really probed");
        assert!(
            !on_run_output("f:/proj/", "run-1"),
            "the same run, spelled differently, is not a new start"
        );
        assert_eq!(
            host.requests().len(),
            probes,
            "and it does not probe the window again"
        );
        assert!(
            on_run_output("F:/proj", "run-2"),
            "the next run still starts capture"
        );
    }

    /// A6: a pending wait keeps the probe from starting a second round.
    ///
    /// `waiting()` reads *this window's* entry and degrades to the `NONE` key when
    /// the call serves no window, which let the gate through and re-ran the whole
    /// chain for every event batch. The capture session is one process-wide
    /// socket, so "anything waiting" is the question the gate has to ask.
    #[test]
    fn probe_if_due_does_not_restart_while_a_wait_is_pending() {
        let host = auto_host();
        let _guard = bridge::test_guard();
        host.set_setting(AUTO_SETTING, "true");
        port_answers(&host);
        // The ladder is already dialling — for a project this call does not serve.
        let other = bridge::WaitKey::of_root("/other");
        bridge::mark_waiting(
            &other,
            bridge::DEFAULT_PORT,
            bridge::DEFAULT_PORT,
            Vec::new(),
            false,
            false,
            &bridge::BridgeError::NotConnected,
        );

        assert!(
            !probe_if_due(&host.invocation()),
            "a pending wait means the ladder owns the dial"
        );
        assert!(
            host.requests().is_empty(),
            "not one port was probed again: {:?}",
            host.requests()
        );
        assert_eq!(
            bridge::waiting_in(&other).map(|waiting| waiting.attempts),
            Some(1),
            "and the pending round is untouched"
        );
    }

    /// B3: a `capture.port` that disagrees with the agent's pinned port is said
    /// out loud, with both numbers, in the chain both triggers run.
    #[test]
    fn a_moved_port_says_where_the_agent_is_pinned() {
        let host = auto_host();
        let _guard = bridge::test_guard();

        run(&host.invocation(), Some("17891")).expect("the start runs");
        let text = &host.output()[common::CHANNEL];
        assert!(text.contains(KEY_PORT_PINNED), "{text}");
        assert!(
            text.contains("17890") && text.contains("17891"),
            "both numbers are named: {text}"
        );

        // The agreeing case says nothing: the warning is not noise on every start.
        assert_eq!(port_needs_pinning_notice(bridge::DEFAULT_PORT), None);
        assert_eq!(
            port_needs_pinning_notice(17891),
            Some(bridge::DEFAULT_PORT),
            "the pinned port is the one to name"
        );
    }
}
