//! Command-side bridge for the live capture chain (T4-2/T4-4).
//!
//! Lane L7 owns the transport ([`crate::capture::ws`]), the tail and the refresh
//! policy; lane L5 owns the panels. This module is the wiring between them and
//! the commands: it keeps the one live [`WsConsumer`] for the process, turns
//! decoded [`CaptureEvent`]s into the log text the panel already parses, and
//! throttles `refresh_view` through [`RefreshState`].
//!
//! Rules it enforces:
//!
//! - **no panic**: every host failure is returned as [`BridgeError`] with a
//!   stable message key (`capture.ws.host_error` for transport errors);
//! - **bounded work**: one poll drains at most [`MAX_QUEUED_FRAMES`] frames and
//!   never sleeps;
//! - **no invented port**: the port is the command argument, then the
//!   `capture.port` setting, then [`DEFAULT_PORT`]; the agent abandonnne quand
//!   `port <= 0`, so the output always says the agent needs `port=`.

use std::fmt::Write as _;
use std::sync::{Mutex, MutexGuard, OnceLock};

use openidea_plugin::host::{self, Project};
use openidea_plugin::{Error, EventKind, HttpRequest, Invocation, LogLevel};
use serde_json::Value;

use crate::capture::refresh::{RefreshAction, RefreshPolicy, RefreshState};
use crate::capture::retry;
use crate::capture::ws::{
    CMD_CONFIG, CaptureEvent, MAX_QUEUED_FRAMES, ReconnectDecision, ReconnectPlan, ReconnectPolicy,
    WsConsumer, WsError,
};
use crate::core::log::{LogEntry, ParseOptions, parse};
use crate::settings;
use crate::views::log_panel;

/// Port the plugin tells the agent to bind when nothing says otherwise.
pub const DEFAULT_PORT: u16 = 17890;
/// Setting the user can pin the port in (read-only for this lane).
pub const PORT_SETTING: &str = "capture.port";
/// Path the agent's WebSocket transport listens on.
pub const WS_PATH: &str = "/mpsv";

/// Entries the `capture-open-log` output admits it is not showing.
pub const PAGE_SIZE_SETTING: &str = "logs.pageSize";

pub const KEY_BAD_PORT: &str = "capture.port.invalid";
pub const KEY_GUIDANCE: &str = "capture.port.guidance";
pub const KEY_ALREADY_CONNECTED: &str = "capture.start.already_connected";
/// A capture start the host refused for a missing capability: reported and
/// stopped, never turned into a waiting tick (the same key `capture::ws` uses).
pub const KEY_DENIED: &str = crate::capture::ws::KEY_DENIED;
/// A capture start that could not dial yet: the panel waits and retries.
pub const KEY_WAITING: &str = "capture.start.waiting";
/// A capture that **had** connected and then lost its agent (the target
/// application was killed). The panel goes back to waiting for it, on the same
/// ladder a refused start uses (lane disconnect-rewait).
pub const KEY_DISCONNECTED: &str = "capture.start.disconnected";
/// An automatic start that spent its time budget before the dial and skipped
/// this round on purpose (lane capture-budget). A wait, not a failure: the
/// panel's 2 s tick dials for real.
pub const KEY_BUDGET: &str = "capture.start.budget";
/// A waiting capture start that finally connected.
pub const KEY_CONNECTED: &str = "capture.start.connected";
/// The agent was found further along the port window (lane capture-port-range):
/// the port the manifest pins was taken, so the connection is on a neighbour.
pub const KEY_DEFERRED: &str = "capture.start.deferred";

/// The same "the port moved" line for the **other** direction: the scan started
/// above the manifest's port and fell back down to it (nothing was taken).
pub const KEY_DEFERRED_BACKWARD: &str = "capture.start.deferred.backward";

/// The "the agent answered on the port its manifest pins, while `capture.port`
/// says something else" line (B1). Neither other direction fits it: nothing was
/// taken, and nothing fell back — the pinned port is simply probed first.
pub const KEY_DEFERRED_PINNED: &str = "capture.start.deferred.pinned";
/// The whole port window was walked and none of it is this plugin's agent.
pub const KEY_RANGE_BUSY: &str = "capture.start.range_busy";
/// Something accepted the WebSocket upgrade on a candidate port but never said
/// `HELLO`, so it is not this plugin's agent (lane agent-hello-gate). A port
/// that answers the probe and the upgrade is not the same thing as our agent.
pub const KEY_NOT_OUR_AGENT: &str = "capture.not_our_agent";
/// The status bar's short sentence for the same verdict as
/// [`KEY_NOT_OUR_AGENT`]. The Output line spells out the missing `HELLO`; the
/// bar only has room for "something is on this port, but it is not ours".
pub const KEY_STATUS_NOT_OUR_AGENT: &str = "view.logs.status.capture_not_our_agent";
/// The status bar's sentence for a window that really was answered on every
/// candidate (as opposed to one foreign listener among free ports).
pub const KEY_STATUS_RANGE_BUSY: &str = "view.logs.status.capture_exhausted";
/// The status bar's sentence for a window where nothing listened at all.
pub const KEY_STATUS_WINDOW_IDLE: &str = "view.logs.status.capture_window_idle";
/// The status bar's sentence naming the port a scan tries **outside** the
/// setting's window ([`fallback_port`]), so "nothing listening in 17891–17900"
/// cannot be read as the whole story while 17890 was tried too.
pub const KEY_STATUS_FALLBACK: &str = "view.logs.status.capture_fallback";
pub const KEY_NOT_CONNECTED: &str = "capture.status.not_connected";
pub const KEY_FILE_HINT: &str = "capture.status.file_hint";
pub const KEY_OPEN_LOG_LIMITED: &str = "capture.open_log.page_limited";
pub const KEY_OPEN_LOG_NO_ENTRIES: &str = "capture.open_log.no_entries";
pub const KEY_POLL_NOT_CONNECTED: &str = "capture.poll.not_connected";
pub const KEY_VIEW_UNAVAILABLE: &str = "capture.view.unavailable";

// ---------------------------------------------------------------------------
// Port resolution
// ---------------------------------------------------------------------------

/// A rejected port. `detail` is machine-readable, the text is localised by the
/// registration's key table.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PortError {
    pub key: &'static str,
    pub detail: String,
}

impl PortError {
    fn invalid(raw: &str, why: &str) -> Self {
        Self {
            key: KEY_BAD_PORT,
            detail: format!("{raw}: {why}"),
        }
    }
}

/// `arg`, then the `capture.port` setting, then [`DEFAULT_PORT`].
///
/// An empty or blank argument counts as absent. A value outside `1..=65535`
/// (including the agent's "give up" value `0`) is an error, never a silent
/// fallback: the agent would not start and the user would blame the plugin.
pub fn resolve_port(arg: Option<&str>, setting: Option<i64>) -> Result<u16, PortError> {
    if let Some(raw) = arg.map(str::trim).filter(|text| !text.is_empty()) {
        let value: i64 = raw
            .parse()
            .map_err(|_| PortError::invalid(raw, "not a number"))?;
        return checked_port(value);
    }
    match setting {
        Some(value) => checked_port(value),
        None => Ok(DEFAULT_PORT),
    }
}

fn checked_port(value: i64) -> Result<u16, PortError> {
    if (1..=65535).contains(&value) {
        Ok(value as u16)
    } else {
        Err(PortError::invalid(
            &value.to_string(),
            "port must be 1-65535; the agent does not report on port 0",
        ))
    }
}

/// The URL the plugin connects to; loopback `ws://` is the only transport the
/// agent exposes (see [`crate::capture::ws::validate_url`]).
pub fn capture_url(port: u16) -> String {
    format!("ws://127.0.0.1:{port}{WS_PATH}")
}

/// How many ports one capture start tries, starting at the resolved one.
///
/// The agent's `port=` is the **first** port of a window this wide: when that
/// port is taken (a stray `motty.exe` on 17890 is the case this lane opened
/// with) the agent binds the next free one instead of giving up, and the plugin
/// walks the same window looking for it. The agent's half of the contract is
/// `WsSenderLoop.PORT_WINDOW` in the other repository —
/// `the_window_is_ten_ports_from_the_resolved_port` pins this half, and
/// `scripts/check-agent-port.sh` keeps the window's *start* equal in the three
/// places it is written.
///
/// Ten, not a hundred: a scan costs one [`PROBE_TIMEOUT_MS`] probe per candidate
/// in the worst case, and a click may not turn into a sweep of the whole
/// ephemeral range.
pub const PORT_SPAN: u16 = 10;

/// The ports one scan tries, in order: `first`, then its neighbours.
///
/// Clamped at the top of the `u16` range instead of wrapping — a window that
/// wrapped would probe 0 and 1, which the agent refuses (`port must be
/// 1-65535`).
pub fn port_window(first: u16) -> Vec<u16> {
    (0..PORT_SPAN)
        .filter_map(|offset| first.checked_add(offset))
        .collect()
}

/// The window's last port, for the sentences that name both ends.
pub fn port_window_end(first: u16) -> u16 {
    port_window(first).last().copied().unwrap_or(first)
}

/// The candidates one scan actually tries, **in order**: [`DEFAULT_PORT`] first,
/// then the configured window.
///
/// The agent the host injects into a run configuration binds the port written
/// in `[[contributes.javaAgents]] args` — a **static** `port=<n>`, which is
/// [`DEFAULT_PORT`]. `capture.port` is a setting a user may move (17890 is a
/// busy port on some machines), and the plugin used to scan the setting's window
/// first and the pinned port only as a last resort: moving the setting by one
/// then meant probing 17891-17900 while the agent sat on 17890, and the panel
/// said "nothing is listening in 17891-17900" forever (2026-12-07). A real
/// machine paid for the ordering too — the field reading was
/// `{"first": 17891, "last": 17900, "tried": [17891, …, 17900, 17890]}`, i.e.
/// nine wasted probes before the port that answered.
///
/// So the pinned port is probed **first**: it is where the agent answers unless
/// the user moved both sides, and the setting's window is where the agent
/// falls back to when that port is taken. The window keeps its own order, and
/// the pinned port is not repeated inside it.
pub fn probe_ports(first: u16) -> Vec<u16> {
    let mut ports = Vec::with_capacity(usize::from(PORT_SPAN) + 1);
    ports.push(DEFAULT_PORT);
    ports.extend(
        port_window(first)
            .into_iter()
            .filter(|port| *port != DEFAULT_PORT),
    );
    ports
}

/// The port a scan tries **outside** the setting's window, when there is one.
///
/// [`DEFAULT_PORT`] is outside the window whenever the setting moved off it
/// (`capture.port = 17891` → `17891–17900`), and the sentences that name "the
/// window" have to name it too: a reader told "nothing is listening in
/// 17891–17900" looks at the wrong range, because the port the agent is pinned
/// to was never in it (2026-12-11 field reading).
pub fn fallback_port(first: u16) -> Option<u16> {
    let last = port_window_end(first);
    (!(first..=last).contains(&DEFAULT_PORT)).then_some(DEFAULT_PORT)
}

// ---------------------------------------------------------------------------
// The enhanced-capture switch (lane W17)
// ---------------------------------------------------------------------------

/// The switch that decides whether `capture-start` dials the agent at all.
/// The reference has the same row (`PluginSettings.enhancedCaptureEnabled = true`),
/// so the default is on.
pub const ENHANCED_SETTING: &str = "log.enhancedCapture";

/// The **stored** switch. The effective channel also needs the
/// `net:127.0.0.1` grant — see [`Channel`].
pub fn enhanced_enabled() -> bool {
    settings::get_bool(ENHANCED_SETTING, true)
}

/// The channel the panel is really on, which is what its status line shows.
///
/// No setting reading can tell the grant apart, so `stored && granted` is only
/// knowable from a dial (or its probe): a denial is recorded in [`DENIAL`] and
/// the panel then says "not granted, using the log fallback" instead of
/// claiming the enhanced channel is up.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Channel {
    /// The agent socket is open.
    Agent,
    /// No agent socket, but the Run console is subscribed (`run.output`, API
    /// 1.21): the statements come from the console with no setup at all.
    RunConsole,
    /// No agent socket; capture runs on the log-file fallback.
    Log,
    /// A dial was refused for a missing capability: the switch cannot take
    /// effect until the grant lands, so the log fallback is what runs.
    Denied,
}

impl Channel {
    /// The token the page renders (`state.status.capture_channel`).
    pub fn token(self) -> &'static str {
        match self {
            Self::Agent => "agent",
            Self::RunConsole => "run_console",
            Self::Log => "log",
            Self::Denied => "denied",
        }
    }
}

/// The precedence rule: agent, then the Run console, then a recorded denial,
/// then the log fallback.
///
/// The Run console sits above the denial because the two are different grants:
/// a refused `net:127.0.0.1` says nothing about `run.output`, and capture is
/// still live through the console in that case.
pub fn channel() -> Channel {
    channel_of(
        Stats::current().connected,
        crate::capture::run_output::subscribed(),
        denial().is_some(),
    )
}

/// The precedence rule itself, without touching the process-wide session slot.
///
/// Kept separate so a test can pin "connected beats a stale denial" without
/// reading a session another test may still hold (that read goes through the
/// host socket handle and is not safe outside a live session).
fn channel_of(connected: bool, run_console: bool, denied: bool) -> Channel {
    if connected {
        Channel::Agent
    } else if run_console {
        Channel::RunConsole
    } else if denied {
        Channel::Denied
    } else {
        Channel::Log
    }
}

static DENIAL: OnceLock<Mutex<Option<String>>> = OnceLock::new();

fn denial_slot() -> MutexGuard<'static, Option<String>> {
    let mutex = DENIAL.get_or_init(|| Mutex::new(None));
    mutex
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// The capability the last refused dial named, until a dial goes through.
pub fn denial() -> Option<String> {
    denial_slot().clone()
}

/// Records a refusal the grant ledger caused (`net:127.0.0.1` missing).
pub fn note_denial(capability: &str) {
    *denial_slot() = Some(capability.to_owned());
}

/// Forgets the recorded denial (a dial that went through).
pub fn clear_denial() {
    *denial_slot() = None;
}

/// How long the port precheck may take.
///
/// A refused dial otherwise burns the host's whole WebSocket handshake budget
/// (4.75 s at the default 5 s command limit) before the panel can say
/// "waiting"; a loopback round-trip that has not answered in 120 ms has no
/// listener worth waiting for.
///
/// 120 ms, not the 300 ms this was (lane capture-budget): the probe also runs
/// inside the host's **500 ms** kill budget, because
/// `crate::commands::capture_start::bootstrap` is called from `activate` and
/// from every event batch. The host log shows what that costs —
/// `crashed (1), restarting in 1s: timed out after 500ms`, with the probe alone
/// taking **343 ms against a 300 ms request**. Windows' `connect_timeout` is
/// "start a connect, then wait", so the requested value is a floor, not a
/// promise; that overshoot is what the total-budget gate in `capture_start`
/// covers, and this value keeps the ordinary case far away from the line.
pub const PROBE_TIMEOUT_MS: u32 = 120;

/// How long a dialled socket has to say `HELLO` before the scan calls it a
/// foreign peer and walks on (lane agent-hello-gate).
///
/// **250 ms, not 500.** The agent measured itself at `HELLO +17ms` after the
/// connection opens (`sub-projects/sql-visualizer-agent/.../SenderLoop.java`),
/// and the frame this side can actually see is the binary re-send it writes the
/// moment our `CONFIG` arrives (`WsSenderLoop.runSession`) — one loopback round
/// trip on top of that. 250 ms is more than ten times the real cost, and it has
/// to stay far away from the host's **500 ms** kill line: this wait runs inside
/// `capture-start`, whose own budget is
/// [`crate::commands::capture_start::AUTO_START_BUDGET_MS`] (400 ms) *after* the
/// probe has already spent up to [`PROBE_TIMEOUT_MS`]. A 500 ms wait would leave
/// nothing for the rest of the round and turn the identity gate into the very
/// crash this plugin already fought (lane capture-budget).
pub const HELLO_WAIT_MS: u64 = 250;
/// How often the identity wait polls the socket while it waits. Small enough
/// that a real agent's hello is acted on in a few tens of milliseconds, large
/// enough that the wait is a handful of host calls rather than a busy loop.
pub const HELLO_POLL_MS: u64 = 25;

/// A bounded "is anything listening on the agent's port" precheck.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Probe {
    /// Something answered on the port: dial it for real.
    Reachable,
    /// Nothing answered within [`PROBE_TIMEOUT_MS`]: say "waiting" now instead
    /// of after the handshake budget expires.
    NotListening,
    /// The host refused the probe itself for a missing capability. That is the
    /// permission signal the setting cannot tell apart on its own.
    Denied(String),
}

/// Probes `http://127.0.0.1:<port>/` with a short budget.
///
/// The probe reuses the project's existing capability check: the same
/// `net:127.0.0.1` grant the WebSocket dial needs guards this call, so
/// `Error::Denied` names the missing capability without inventing a query API
/// the platform does not have. The panel's 2 s retry tick dials the real
/// WebSocket, so a probe that cannot answer while the agent is up costs one
/// 2 s tick and never a lost connection.
pub fn probe_agent_port(port: u16) -> Probe {
    let request = HttpRequest {
        timeout_ms: Some(PROBE_TIMEOUT_MS),
        ..HttpRequest::get(&format!("http://127.0.0.1:{port}/"))
    };
    match host::fetch(&request) {
        Ok(_) => Probe::Reachable,
        Err(Error::Denied(capability)) => Probe::Denied(capability),
        Err(_) => Probe::NotListening,
    }
}

// ---------------------------------------------------------------------------
// The port window (lane capture-port-range)
// ---------------------------------------------------------------------------

/// What the caller's time budget allows at this moment, as [`dial_scanning`]
/// asks it.
///
/// Two costs, two lines: probing another candidate is up to [`PROBE_TIMEOUT_MS`]
/// the plugin cannot bound, while dialling a candidate that has **already
/// answered** is one loopback upgrade, and a real agent says `HELLO` about 17 ms
/// after the connection opens. A round that has spent its scan budget therefore
/// stops probing new candidates but still dials the one that answered — skipping
/// that dial is how an automatic start ended up reporting `budget 512 ms >
/// 400 ms` with the agent up and listening (2026-12-10 field reading).
///
/// A caller with no budget of its own (the click, the panel's retry tick) always
/// answers [`Gate::Open`], which is what the single `|| false` of the older
/// signature meant.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Gate {
    /// Inside the scan budget: probe the next candidate, dial it if it answers,
    /// and wait for its `HELLO`.
    Open,
    /// Past the scan budget, inside the dial's line: no new probe, but a
    /// candidate that already answered may still be dialled and proven.
    DialOnly,
    /// Past both: neither probe nor dial.
    Shut,
}

/// What one pass over [`port_window`] did.
///
/// The agent binds the first free port of the same window (see [`PORT_SPAN`]),
/// so "find the agent" is "probe and dial the candidates in order" — and each
/// way that can end is a variant here instead of an `Option` plus a flag.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Scan {
    /// A candidate answered and the dial went through. `tried` lists the ports
    /// probed (and refused) before it, so an empty list means the primary port
    /// answered — no deferral.
    Connected {
        port: u16,
        socket: u64,
        tried: Vec<u16>,
    },
    /// The time budget ran out before the window was finished; `next` is where
    /// the following round starts (the panel's 2 s tick resumes there). `last`
    /// is the last refusal of the round, if there was one — the caller with a
    /// budget of its own reports the budget instead.
    Paused {
        next: u16,
        tried: Vec<u16>,
        last: Option<BridgeError>,
    },
    /// Every port in the window was tried and none of them is this agent.
    /// A snapshot, not a verdict: the next round starts over at `first`,
    /// because the target application may still be starting.
    ///
    /// `answered` is the ports something *did* accept a TCP connection on
    /// (they are taken, just not by our agent). Empty means the whole window
    /// refused: nothing is listening at all, which is the ordinary "the target
    /// application has not started yet" case and must not be reported as
    /// "ports are taken".
    Exhausted {
        tried: Vec<u16>,
        answered: Vec<u16>,
        /// The reason worth reporting, not necessarily the last candidate's:
        /// a peer that upgraded without `HELLO` outranks a later "nothing
        /// answered", so a single false peer among free ports still says
        /// `capture.not_our_agent` (H7).
        last: BridgeError,
    },
    /// The host refused a probe or a dial for a missing capability.
    Denied { capability: String },
    /// A capture socket is already open.
    AlreadyConnected,
}

/// The reason recorded when a probe found nothing listening on `port`.
///
/// Kept as a host-shaped string on purpose: it is the machine detail that goes
/// into the Output line's parentheses, never the sentence the panel shows.
fn nothing_listening(port: u16) -> BridgeError {
    BridgeError::Ws(WsError::Host(format!(
        "nothing answered on 127.0.0.1:{port} within {} ms",
        PROBE_TIMEOUT_MS
    )))
}

/// Whether the window was answered on **every** candidate.
///
/// One foreign listener among nine free ports is not a taken window (H7): the
/// old `!answered.is_empty()` test made the bar say「端口 17891–17900 全被占用」
/// for a single WebSocket on 17891. Only a full window earns that sentence.
pub(crate) fn all_ports_taken(tried: &[u16], answered: &[u16]) -> bool {
    !tried.is_empty() && answered.len() == tried.len()
}

/// Records one failed candidate, keeping the most useful reason.
///
/// A `NotOurAgent` verdict is evidence about a *service*, while a later
/// "nothing answered" is only evidence about a free port. Overwriting the
/// former with the latter hid `capture.not_our_agent` whenever the false peer
/// was not the last candidate in the window (H7).
fn note_failure(last: &mut Option<BridgeError>, error: BridgeError) {
    let keep_prior_identity = last
        .as_ref()
        .is_some_and(|prior| prior.message_key() == KEY_NOT_OUR_AGENT)
        && error.message_key() != KEY_NOT_OUR_AGENT;
    if !keep_prior_identity {
        *last = Some(error);
    }
}

// ---------------------------------------------------------------------------
// The identity gate (lane agent-hello-gate)
// ---------------------------------------------------------------------------
//
// A successful WebSocket **upgrade** is not "connected to our agent": it is
// "something answered". A service that happens to serve WebSocket on `/mpsv`
// upgrades too, and then the plugin sits on a socket that will never send a
// frame — the panel says「已连接」and no SQL ever appears, which is worse than
// "not connected" because it looks healthy. The only proof of identity this
// protocol carries is `HELLO` (`cmd` 4), which our agent writes on attach.
//
// **Order, and why it cannot be the other way round.** The agent's first `HELLO`
// is a *text* frame; the host hands a plugin only *binary* inbound frames (see
// `capture::ws`), and the agent re-sends `HELLO` as binary the moment the first
// binary frame from us arrives — our `CONFIG` (`WsSenderLoop.runSession`). So
// the CONFIG must be out before the wait can succeed; waiting first would turn
// every real agent into a false peer.

/// What the identity wait decoded on its way to the `HELLO`.
///
/// Normally nothing (see the order note above: the first frame a real agent makes
/// visible *is* the hello). A peer that says something before its hello must not
/// cost the session those frames, so they are carried into the session counters
/// and the panel instead of being dropped with the handshake.
#[derive(Default)]
struct Handshake {
    events: Vec<CaptureEvent>,
    controls: usize,
    /// The consumer's cumulative malformed count at the end of the wait.
    bad_frames: u64,
    health: Option<crate::capture::ws::AgentHealth>,
}

/// How the identity wait ended.
enum Hello {
    /// The socket said `HELLO`: this is our agent.
    Seen(Handshake),
    /// The wait ended with no `HELLO`: an upgrade is not an agent. The frames it
    /// did decode are dropped with the socket — a peer that is not ours keeps
    /// nothing of value.
    Silent,
    /// The caller's budget ran out mid-wait. **Not a verdict about the peer** —
    /// the round cannot afford the answer, so it is reported as the ordinary
    /// "skipped this round" pause and the next tick asks again. Calling it
    /// "not our agent" on a real agent would close a healthy socket.
    OutOfBudget,
}

/// What [`confirm_agent`] decided, and what the scan does with it.
enum Identity {
    /// `HELLO` arrived: the socket is this plugin's agent and stays open.
    Ours,
    /// The upgrade went through but no `HELLO` came. The socket is already
    /// closed and out of the slot; `reason` is what the round records.
    Foreign(BridgeError),
    /// Identity is unproven because the round ran out of time. The socket is
    /// closed and out of the slot; the round reports a pause, not a verdict.
    OutOfBudget,
}

/// Sleeps `ms` without spinning on the host target.
///
/// The shipped component is `wasm32-wasip2`, where `std::thread::sleep` is a
/// wasi primitive this plugin has never exercised — and a panic inside a safety
/// net is the worst place to find out. The wasm build therefore burns the same
/// wall-clock time on `Instant` (already used by the budget code); the host
/// target, tests included, really sleeps.
fn pause(ms: u64) {
    #[cfg(not(target_family = "wasm"))]
    {
        std::thread::sleep(std::time::Duration::from_millis(ms));
    }
    #[cfg(target_family = "wasm")]
    {
        let until = std::time::Instant::now() + std::time::Duration::from_millis(ms);
        while std::time::Instant::now() < until {
            std::hint::spin_loop();
        }
    }
}

/// Waits up to [`HELLO_WAIT_MS`] for `HELLO`, one frame at a time.
///
/// `poll(1, 1)` is deliberate: one drain request, one decode. Anything the wait
/// does not decode stays in the consumer's queue for the session's own drain, so
/// the gate cannot swallow the first statements of a session that turns out to
/// be ours; what it *does* decode comes back in the [`Handshake`].
fn await_hello(
    consumer: &mut WsConsumer,
    gate: &mut impl FnMut() -> Gate,
) -> Result<Hello, WsError> {
    let mut handshake = Handshake::default();
    let started = std::time::Instant::now();
    loop {
        if consumer.saw_hello() {
            return Ok(Hello::Seen(handshake));
        }
        let outcome = consumer.poll(1, 1)?;
        handshake.events.extend(outcome.events);
        handshake.controls += outcome.controls.len();
        handshake.bad_frames = outcome.bad_frames;
        if outcome.health.is_some() {
            handshake.health = outcome.health;
        }
        if consumer.saw_hello() {
            return Ok(Hello::Seen(handshake));
        }
        if outcome.closed {
            return Ok(Hello::Silent);
        }
        // The caller's budget is read before the gate's own deadline: it is the
        // line the host kills a plugin over, and it is smaller than the wait
        // whenever the round already spent itself on probes. `Gate::DialOnly`
        // still waits — it means "the dial was allowed past the scan budget", and
        // the wait is the half that proves identity; a `HELLO` on the first poll
        // (a real agent's, ~17 ms after the connection) is seen above this check
        // either way.
        if matches!(gate(), Gate::Shut) {
            return Ok(Hello::OutOfBudget);
        }
        if started.elapsed().as_millis() as u64 >= HELLO_WAIT_MS {
            return Ok(Hello::Silent);
        }
        pause(HELLO_POLL_MS);
    }
}

/// Counts a handshake's frames into the session, exactly the way
/// [`poll_inner`] counts a poll's.
fn absorb_handshake(session: &mut Session, handshake: Handshake) {
    let bad_delta = handshake.bad_frames.saturating_sub(session.bad_frames);
    session.bad_frames = handshake.bad_frames;
    session.frames += handshake.events.len() as u64 + handshake.controls as u64 + bad_delta;
    session.events += handshake.events.len() as u64;
    if let Some(health) = handshake.health {
        session.health = Some(health);
    }
    // Read back through the consumer, which is the authority on identity: the
    // hello that passed the gate is now the session's, so the panel can name the
    // process straight away instead of on its next tick.
    session.agent_pid = session.consumer.agent_pid();
    if !handshake.events.is_empty() {
        let chunk = events_chunk(&handshake.events);
        if !chunk.text.is_empty() {
            // The session's own project, not the calling window's: the socket
            // belongs to whoever dialled it, and the call that got here is the
            // one the host picked (lane multiwindow-isolation).
            log_panel::append_text_meta_ff_in(
                &session.key,
                &chunk.text,
                &chunk.metas,
                &chunk.facts,
                &chunk.fallback,
            );
        }
    }
}

/// Closes a socket that turned out not to be this plugin's agent and forgets it.
///
/// The close is explicit rather than "drop the struct": the host keeps the
/// connection alive until the plugin closes it, so a foreign peer would otherwise
/// hold one of the eight connection slots. Taking the session out of the slot is
/// the other half — leaving it there would make the next candidate's dial answer
/// `AlreadyConnected` for a socket nobody wants.
fn discard_session(session: &mut Option<Session>) {
    let Some(mut session) = session.take() else {
        return;
    };
    let _ = session.consumer.close();
}

/// Decides whether the session `connect_at` just stored is this plugin's agent.
///
/// A socket that fails the gate is closed and forgotten here, so the caller only
/// ever sees a verdict: the scan's `Ok` arm cannot hand out a socket that has not
/// said `HELLO`.
fn confirm_agent(port: u16, gate: &mut impl FnMut() -> Gate) -> Identity {
    let mut guard = slot();
    let verdict = {
        // No session: the dial that just succeeded was taken down underneath us
        // (a stop, another window). There is nothing to prove and nothing to
        // report — the caller's socket read is already stale.
        let Some(session) = guard.as_mut() else {
            return Identity::Ours;
        };
        let started = std::time::Instant::now();
        let verdict = await_hello(&mut session.consumer, gate);
        let elapsed = started.elapsed().as_millis() as u64;
        match verdict {
            Ok(Hello::Seen(handshake)) => {
                absorb_handshake(session, handshake);
                // The one reading that answers "how long does a real agent need
                // to say hello" on any machine, out of the box.
                host::log(
                    LogLevel::Warn,
                    &format!("capture: HELLO on 127.0.0.1:{port} after {elapsed} ms"),
                );
                Identity::Ours
            }
            Ok(Hello::Silent) => Identity::Foreign(BridgeError::NotOurAgent { port }),
            Ok(Hello::OutOfBudget) => Identity::OutOfBudget,
            // The socket died mid-handshake (`await_hello` marks the consumer
            // closed): no identity, and the transport's own error is the honest
            // reason to record.
            Err(error) => Identity::Foreign(BridgeError::Ws(error)),
        }
    };
    if !matches!(verdict, Identity::Ours) {
        discard_session(&mut guard);
    }
    verdict
}

/// Walks [`probe_ports`] from `from` and returns what stopped it.
///
/// `url_of` builds the dial URL for a candidate (production passes
/// [`capture_url`]; the tests pass their `wss://` variant, because the mock host
/// refuses `ws://` — the same reason every other dial test in this module uses
/// `test_url`). `gate` is the caller's budget, read at every point a cost
/// begins.
///
/// Order matters and is the whole point of the lane:
///
/// 1. **Probe first, dial second.** A dial to a dead port burns the host's whole
///    WebSocket handshake budget (4.75 s at the default 5 s command limit), so a
///    candidate that answers nothing is never dialled.
/// 2. **A listener is not necessarily our agent**, and neither is a peer that
///    completes the WebSocket upgrade. The probe can only prove that *something*
///    speaks HTTP on that port; a refused dial means "not ours", and so does a
///    socket that upgrades but never says `HELLO` within [`HELLO_WAIT_MS`]
///    (lane agent-hello-gate). Both move the scan on instead of reporting a
///    fatal error — the second one used to be reported as **connected**, which is
///    how the panel could say「已连接」over a socket that never carried a row.
/// 3. **The budget is read before work starts**, at the two points where a cost
///    begins (a new probe, and the dial). The round's *first* candidate is exempt
///    from the probe gate: its probe is what tells "nothing is listening" from
///    "the grant is missing", and skipping it would report a budget where the
///    user needs the reason.
///
/// The walk starts at the head of [`probe_ports`] — the agent's pinned port —
/// whenever `from` is the window's first port, which is what a fresh round
/// passes. A round that paused mid-window resumes at its own `next`, so the
/// pinned port is not re-probed for nothing.
pub fn dial_scanning(
    project: &Project,
    first: u16,
    from: u16,
    url_of: impl Fn(u16) -> String,
    mut gate: impl FnMut() -> Gate,
) -> Scan {
    let window = probe_ports(first);
    // A fresh round (`from == first`) starts at the head of the window, which is
    // the agent's pinned port; a paused round resumes where it stopped.
    let start = if from == first {
        0
    } else {
        window.iter().position(|port| *port == from).unwrap_or(0)
    };
    let mut tried: Vec<u16> = Vec::new();
    let mut answered: Vec<u16> = Vec::new();
    let mut last: Option<BridgeError> = None;
    for (index, port) in window.into_iter().enumerate().skip(start) {
        if index > start && !matches!(gate(), Gate::Open) {
            return Scan::Paused {
                next: port,
                tried,
                last,
            };
        }
        match probe_agent_port(port) {
            Probe::Denied(capability) => return Scan::Denied { capability },
            Probe::NotListening => {
                note_failure(&mut last, nothing_listening(port));
                tried.push(port);
            }
            Probe::Reachable => {
                // Lane capture-budget's gate, moved to where the dial happens:
                // the probe is the stage the plugin cannot bound (Windows'
                // connect timeout returns late under load), so a chain that has
                // already spent its scan budget does **not** probe another
                // candidate. The dial has a line of its own ([`Gate::DialOnly`]):
                // a candidate that answered is dialled a little past the scan
                // budget, because the dial is the cheap half.
                if matches!(gate(), Gate::Shut) {
                    return Scan::Paused {
                        next: port,
                        tried,
                        last,
                    };
                }
                match connect_at(project, &url_of(port), Some(first)) {
                    Ok(socket) => {
                        // The upgrade went through; the identity gate decides
                        // whether that socket is this plugin's agent (lane
                        // agent-hello-gate). A peer that is not one has already
                        // been closed and forgotten, and joins the same
                        // "answered, not ours" trail a refused dial leaves.
                        match confirm_agent(port, &mut gate) {
                            Identity::Ours => {
                                return Scan::Connected {
                                    port,
                                    socket,
                                    tried,
                                };
                            }
                            Identity::Foreign(error) => {
                                note_failure(&mut last, error);
                                tried.push(port);
                                answered.push(port);
                            }
                            // Unproven, not foreign: the round ran out of time
                            // mid-wait. Report the ordinary pause so the panel's
                            // next tick re-dials instead of this round lying
                            // about the peer.
                            Identity::OutOfBudget => {
                                return Scan::Paused {
                                    next: port,
                                    tried,
                                    last,
                                };
                            }
                        }
                    }
                    Err(BridgeError::AlreadyConnected) => return Scan::AlreadyConnected,
                    Err(error) => {
                        if let Some(capability) = denied_capability(&error) {
                            return Scan::Denied { capability };
                        }
                        // Something answered but it is not this agent: try the
                        // next port rather than reporting a dial failure.
                        // `answered` is what lets the status line tell "the
                        // window is taken" from "nothing is listening yet".
                        note_failure(&mut last, error);
                        tried.push(port);
                        answered.push(port);
                    }
                }
            }
        }
    }
    Scan::Exhausted {
        tried,
        answered,
        last: last.unwrap_or_else(|| nothing_listening(from)),
    }
}

// ---------------------------------------------------------------------------
// Errors
// ---------------------------------------------------------------------------

/// Everything the bridge can refuse, with the message key the locale table maps.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BridgeError {
    Ws(WsError),
    Port(PortError),
    /// The automatic start had already spent its total budget when the probe
    /// answered, so it did **not** dial (lane capture-budget). A skip on
    /// purpose, not a transport failure: the panel's 2 s tick picks the dial up.
    Budget {
        elapsed_ms: u64,
        budget_ms: u64,
    },
    AlreadyConnected,
    NotConnected,
    /// A socket that **had** connected went away while capture was running (lane
    /// disconnect-rewait): the agent process was killed, so the drain answered
    /// `closed` or failed. Not a refused dial — the target application was up and
    /// is not any more — but the panel's answer is the same one: wait for it to
    /// come back.
    Disconnected {
        port: u16,
    },
    /// A candidate accepted the WebSocket upgrade but never said `HELLO`, so it
    /// is **not** this plugin's agent (lane agent-hello-gate).
    ///
    /// Distinguishable from a refused dial on purpose: `Ws(Host)` means nothing
    /// completed the handshake (nothing is listening yet — the ordinary "start
    /// the application" case), while this one means something **is** listening
    /// and speaking WebSocket on the agent's path, and just is not ours.
    NotOurAgent {
        port: u16,
    },
}

impl BridgeError {
    pub fn message_key(&self) -> &'static str {
        match self {
            Self::Ws(error) => error.message_key(),
            Self::Port(error) => error.key,
            Self::Budget { .. } => KEY_BUDGET,
            Self::AlreadyConnected => KEY_ALREADY_CONNECTED,
            Self::NotConnected => KEY_NOT_CONNECTED,
            Self::Disconnected { .. } => KEY_DISCONNECTED,
            Self::NotOurAgent { .. } => KEY_NOT_OUR_AGENT,
        }
    }

    /// The port this reason names, when it names one. The status bar uses it
    /// to point at the listener that answered instead of the port the next
    /// retry will dial.
    pub fn port(&self) -> Option<u16> {
        match self {
            Self::NotOurAgent { port } | Self::Disconnected { port } => Some(*port),
            _ => None,
        }
    }

    pub fn detail(&self) -> String {
        match self {
            Self::Ws(error) => error.to_string(),
            Self::Port(error) => error.detail.clone(),
            Self::Budget {
                elapsed_ms,
                budget_ms,
            } => format!("auto start skipped: budget {elapsed_ms} ms > {budget_ms} ms"),
            Self::AlreadyConnected => "one capture WebSocket is already open".to_string(),
            Self::NotConnected => "no capture WebSocket is open".to_string(),
            Self::Disconnected { port } => {
                format!(
                    "the capture socket on 127.0.0.1:{port} went away while capture was running"
                )
            }
            Self::NotOurAgent { port } => format!(
                "127.0.0.1:{port} accepted the WebSocket upgrade but sent no HELLO within \
                 {HELLO_WAIT_MS} ms, so it is not this plugin's agent"
            ),
        }
    }

    pub fn into_error(self) -> Error {
        Error::Failed(format!("{}: {}", self.message_key(), self.detail()))
    }
}

impl From<WsError> for BridgeError {
    fn from(error: WsError) -> Self {
        Self::Ws(error)
    }
}

// ---------------------------------------------------------------------------
// Session
// ---------------------------------------------------------------------------

struct Session {
    consumer: WsConsumer,
    port: u16,
    /// The window's first port, i.e. what the start asked for. Equal to `port`
    /// when the primary answered; different means the agent was found further
    /// along the window (lane capture-port-range) and the panel says so.
    port_first: u16,
    /// The waiting-table key of the project whose start dialled this socket
    /// (lane disconnect-rewait).
    ///
    /// A death is a fact about the **session**, not about whoever drains it, so
    /// the wait a death puts back is filed under this key rather than under
    /// [`WaitKey::here`]. The two differ in the case that matters: a
    /// `websocket-ready` event served with no invoking window would file the wait
    /// under [`WaitKey::NONE`], which the panel of the project that started
    /// capture never reads — and the panel would show "capture off" again, which
    /// is the defect this lane fixes.
    key: WaitKey,
    /// The socket died while capture was running and the return to the waiting
    /// ladder has already been recorded.
    ///
    /// The dead session stays in the slot (its counters are what `capture-stop`
    /// reports), so **every** following drain of it reports the death again —
    /// the panel's 500 ms tick would re-record the wait and re-arm the ladder
    /// each time, pushing the attempt count and the tier past anything the plan
    /// pins. This is the latch that makes one death one record.
    rewait_recorded: bool,
    url: String,
    /// Decoded frames (events + controls + malformed), cumulative.
    frames: u64,
    events: u64,
    bad_frames: u64,
    last_error: Option<String>,
    /// The agent's newest self-report (heartbeat body); `None` until one arrives.
    health: Option<crate::capture::ws::AgentHealth>,
    /// The pid the socket's `HELLO` announced; `None` until one arrives, when
    /// that hello carried no pid, and once the socket closed. Identity, not
    /// counters — which is why it is not part of `health`.
    agent_pid: Option<u32>,
    refresh: RefreshState,
}

static SESSION: OnceLock<Mutex<Option<Session>>> = OnceLock::new();
static SUBSCRIBED: OnceLock<Mutex<bool>> = OnceLock::new();
static PROJECT_SUBSCRIBED: OnceLock<Mutex<bool>> = OnceLock::new();
static CLOSED_SUBSCRIBED: OnceLock<Mutex<bool>> = OnceLock::new();

fn slot() -> MutexGuard<'static, Option<Session>> {
    let mutex = SESSION.get_or_init(|| Mutex::new(None));
    mutex
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

fn subscribed() -> MutexGuard<'static, bool> {
    let mutex = SUBSCRIBED.get_or_init(|| Mutex::new(false));
    mutex
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

fn project_subscribed() -> MutexGuard<'static, bool> {
    let mutex = PROJECT_SUBSCRIBED.get_or_init(|| Mutex::new(false));
    mutex
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

fn closed_subscribed() -> MutexGuard<'static, bool> {
    let mutex = CLOSED_SUBSCRIBED.get_or_init(|| Mutex::new(false));
    mutex
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// A snapshot of the capture chain for `capture-status` and `capture-stop`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Stats {
    pub connected: bool,
    pub port: Option<u16>,
    /// The window's first port for this session: the resolved port the start
    /// asked for. `port != port_first` means the agent was found further along
    /// the window (lane capture-port-range).
    pub port_first: Option<u16>,
    pub url: Option<String>,
    pub socket_id: Option<u64>,
    pub frames: u64,
    pub events: u64,
    pub bad_frames: u64,
    pub dropped: u64,
    pub queued: usize,
    pub last_error: Option<String>,
    /// The pid the agent announced in its `HELLO`; `None` when no session is
    /// open, it closed, or that agent's hello carried no pid.
    pub agent_pid: Option<u32>,
}

impl Stats {
    fn of(session: &Session) -> Self {
        Self {
            connected: !session.consumer.is_closed(),
            port: Some(session.port),
            port_first: Some(session.port_first),
            url: Some(session.url.clone()),
            socket_id: Some(session.consumer.socket_id()),
            frames: session.frames,
            events: session.events,
            bad_frames: session.bad_frames,
            dropped: session.consumer.rejected(),
            queued: session.consumer.queued(),
            last_error: session.last_error.clone(),
            agent_pid: session.agent_pid,
        }
    }
}

/// One `capture-poll` result.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PollReport {
    /// Frames drained from the host FIFO and decoded in this call.
    pub fetched: usize,
    pub events: usize,
    /// Log entries the panel text yielded for those events.
    pub entries: usize,
    pub controls: usize,
    /// Cumulative malformed frames.
    pub bad_frames: u64,
    /// Cumulative frames rejected by the bounded queue.
    pub dropped: u64,
    pub queued: usize,
    pub closed: bool,
    /// Characters appended to the panel text.
    pub appended: usize,
    /// Whether the throttle window let this batch trigger `refresh_view`.
    pub refresh: bool,
    /// The agent's newest self-report, when a heartbeat came in this batch.
    pub health: Option<crate::capture::ws::AgentHealth>,
    /// The pid the session's `HELLO` announced, as of this poll (`None` before
    /// one arrives and once the socket closed).
    pub agent_pid: Option<u32>,
}

impl Stats {
    /// Read the state without touching the socket.
    pub fn current() -> Self {
        match slot().as_ref() {
            Some(session) => Self::of(session),
            None => Self::default(),
        }
    }
}

// ---------------------------------------------------------------------------
// The CONFIG body the agent applies (D-07)
// ---------------------------------------------------------------------------

/// `log.desensitize` — mask phone/id/e-mail shapes **as the agent captures**.
pub const LOG_DESENSITIZE_SETTING: &str = "log.desensitize";
/// `log.stackMaxFrames` — how many call-stack frames the agent keeps (12..=64).
pub const LOG_STACK_MAX_FRAMES_SETTING: &str = "log.stackMaxFrames";
/// `log.sourceFrameSkipPrefixes` — prefixes of stack frames to drop.
pub const LOG_SKIP_PREFIXES_SETTING: &str = "log.sourceFrameSkipPrefixes";
/// `log.sourceFrameBizJarPrefixes` — prefixes that mark a JAR's business frame.
pub const LOG_BIZ_JAR_PREFIXES_SETTING: &str = "log.sourceFrameBizJarPrefixes";

/// The CONFIG body the agent applies.
///
/// The frame used to carry `{"disabled":…}` and nothing else, so three of the
/// four Log-page settings did nothing at all and the fourth (`log.desensitize`)
/// only masked on this side, after the parameters had already travelled. The
/// original sends the whole set (`AgentProtocol.configBody`), and the agent
/// reads them in `SenderLoop.handleInbound`.
///
/// **Which keys are sent, and why.** The agent's CONFIG parse is a hand-written
/// scan that only looks for the keys it knows (`payload.contains("\\"desensitize\\"")`
/// and friends): an unknown key is ignored, it can never make the agent reject
/// the frame. So all five go out on every CONFIG, whatever the jar's version —
/// an older agent ignores what it does not know and keeps its own default.
///
/// - `disabled` — always (the pause/stop switch, §3.9).
/// - `desensitize` — always. Note the agent's own default is `true` while this
///   side's setting defaults to `false`, so sending it is what makes the
///   setting mean anything in both directions.
/// - `stackFrames` — always, clamped to the 12..=64 the agent clamps to
///   (`AgentState.setStackMaxFrames`), so a stored out-of-range value cannot
///   disagree with the agent's own reading.
/// - `skipPrefixes` / `bizJarPrefixes` — always, as a JSON array. The agent
///   treats an **absent** key as "clear the list", so an empty list must be
///   sent as `[]` rather than omitted: omitting it and sending `[]` mean the
///   same thing to the agent, and sending it keeps the frame one shape.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AgentConfig {
    /// `disabled` — the agent stops capturing while true.
    pub disabled: bool,
    /// `desensitize` — mask sensitive shapes in the parameters before they
    /// leave the target JVM.
    pub desensitize: bool,
    /// `stackFrames` — call-stack frames per event, 12..=64.
    pub stack_frames: u32,
    /// `skipPrefixes` — frame prefixes the agent drops.
    pub skip_prefixes: Vec<String>,
    /// `bizJarPrefixes` — prefixes that mark a JAR's business frame.
    pub biz_jar_prefixes: Vec<String>,
}

impl AgentConfig {
    /// The four values come from the Log page; `disabled` is the caller's
    /// (the CONFIG sent on connect is `false`, the one sent on stop is `true`).
    pub fn from_settings(disabled: bool) -> Self {
        Self {
            disabled,
            desensitize: settings::bool_setting(LOG_DESENSITIZE_SETTING),
            stack_frames: clamp_stack_frames(settings::integer_setting(
                LOG_STACK_MAX_FRAMES_SETTING,
            )),
            skip_prefixes: prefix_list(&settings::string_setting(LOG_SKIP_PREFIXES_SETTING)),
            biz_jar_prefixes: prefix_list(&settings::string_setting(LOG_BIZ_JAR_PREFIXES_SETTING)),
        }
    }

    /// The body as the agent's hand-written scan reads it: **no space after a
    /// colon**, lowercase booleans, `disabled` first.
    pub fn body(&self) -> String {
        format!(
            "{{\"disabled\":{},\"desensitize\":{},\"stackFrames\":{},\"skipPrefixes\":{},\"bizJarPrefixes\":{}}}",
            self.disabled,
            self.desensitize,
            self.stack_frames,
            string_array(&self.skip_prefixes),
            string_array(&self.biz_jar_prefixes)
        )
    }
}

/// The agent's own clamp (`AgentState.setStackMaxFrames`): 12..=64. Applied
/// here too so a stored out-of-range value cannot make this side's idea of the
/// frame count disagree with the agent's.
fn clamp_stack_frames(value: i64) -> u32 {
    value.clamp(12, 64) as u32
}

/// A "one per line" setting as a prefix list.
///
/// The two settings say 「一行一个」, so newlines split; commas split too,
/// because a one-line entry (`a.,b.`) is the other way people write a list. A
/// blank entry is dropped — an empty prefix would match every frame and drop
/// them all.
fn prefix_list(text: &str) -> Vec<String> {
    text.split(['\n', '\r', ','])
        .map(str::trim)
        .filter(|prefix| !prefix.is_empty())
        .map(str::to_owned)
        .collect()
}

/// A JSON array of strings, escaped by `serde_json` — the agent's extractor
/// understands `\"` and `\\` inside an item.
fn string_array(items: &[String]) -> String {
    let encoded: Vec<String> = items
        .iter()
        .map(|item| serde_json::to_string(item).unwrap_or_else(|_| "\"\"".to_owned()))
        .collect();
    format!("[{}]", encoded.join(","))
}

/// Opens the one capture WebSocket and sends the initial `CONFIG` frame the
/// agent watchdog expects. Returns the host socket id.
///
/// The window's first port is taken from the URL, i.e. a session opened here
/// directly claims "no deferral".
///
/// **This is the transport seam, not the identity check.** It opens the socket
/// and sends `CONFIG`; whether that socket is this plugin's agent is what
/// [`dial_scanning`] asks with [`confirm_agent`] (lane agent-hello-gate). The
/// production dials all go through the scan; this entry exists for the callers
/// (and the tests) that want a socket without a window.
pub fn connect(project: &Project, url: &str) -> Result<u64, BridgeError> {
    connect_at(project, url, None)
}

/// [`connect`] with the window's first port handed in, so the panel can tell
/// "connected on the port we asked for" from "the agent was found further along
/// the window" (lane capture-port-range).
fn connect_at(project: &Project, url: &str, first: Option<u16>) -> Result<u64, BridgeError> {
    let mut guard = slot();
    if let Some(existing) = guard.as_ref()
        && !existing.consumer.is_closed()
    {
        return Err(BridgeError::AlreadyConnected);
    }
    let consumer = match WsConsumer::connect(project, url, Vec::new()) {
        Ok(consumer) => {
            // A dial that went through proves the grant is there, so a denial
            // recorded before the user granted it stops applying.
            clear_denial();
            consumer
        }
        Err(WsError::Denied { capability }) => {
            note_denial(&capability);
            return Err(BridgeError::Ws(WsError::Denied { capability }));
        }
        Err(error) => return Err(BridgeError::Ws(error)),
    };
    let endpoint = consumer.endpoint().clone();
    let port = endpoint.port.unwrap_or(DEFAULT_PORT);
    // A real agent writes `HELLO` the moment the session opens; the mock host has
    // no agent behind the socket, so a test's armed reply stands in for it here
    // (a no-op in the shipped component).
    deliver_test_attach(consumer.socket_id(), port);
    let session = Session {
        port,
        // No scan (a direct dial) claims no deferral: the port is its own window.
        port_first: first.unwrap_or(port),
        // The project that dialled owns the connection, so a death puts the wait
        // back where that project's panel reads it (lane disconnect-rewait).
        key: WaitKey::of_project(project),
        rewait_recorded: false,
        url: endpoint.url.clone(),
        frames: 0,
        events: 0,
        bad_frames: 0,
        last_error: None,
        health: None,
        // A new socket is a new agent process: the previous session's pid must
        // never be inherited by a reconnect.
        agent_pid: None,
        refresh: RefreshState::new(refresh_policy()),
        consumer,
    };
    // The agent stops capture when no CONFIG arrives, so a ws connection that
    // never sends one would look connected while capturing nothing. The body
    // carries the Log page's capture settings too (D-07).
    session
        .consumer
        .send_control(CMD_CONFIG, &AgentConfig::from_settings(false).body())?;
    // Logged because the agent stops capture when no CONFIG arrives, and the
    // symptom (an empty panel, a healthy socket) reads identically whether the
    // CONFIG went out or not. This line lets a reader rule it in or out.
    host::log(
        LogLevel::Warn,
        "capture: CONFIG sent (cmd 3, disabled=false)",
    );
    let id = session.consumer.socket_id();
    *guard = Some(session);
    // A socket is live: the reconnect budget is spent and a previous give-up is
    // over (D-04). Here, not at the scan's success arm, because this is the one
    // place a session becomes live — the direct dial and the scan both end here.
    note_connected();
    // A new socket is never a paused one: the CONFIG just sent says
    // `disabled:false`, so a flag left over from a session that died while
    // paused would have this side discarding events the agent is producing.
    *paused_slot() = false;
    Ok(id)
}

// ---------------------------------------------------------------------------
// Test seam for the identity gate
// ---------------------------------------------------------------------------

// The mock agent's `HELLO`, delivered when a test asks for it.
//
// The SDK's mock `WebSocket::connect` hands back a socket with an empty inbound
// queue and **no process behind it**, so the frame a real agent writes on attach
// never arrives on its own — and the identity gate would then call every mock
// agent a foreign peer. A test arms this with a handle to its own `MockHost` and
// the dial runs it the moment the socket exists. Everything the gate is made of
// — the wait, the drain, the decode, `saw_hello` — still runs for real; only the
// frame's origin is a stand-in, and in `cargo test` the mock is the only place a
// frame can come from at all.
/// What the armed reply is called with: the socket the dial opened, and the port
/// it reached (a test draws the false peer by port).
#[cfg(test)]
type AttachReply = Box<dyn Fn(u64, u16)>;

#[cfg(test)]
thread_local! {
    static ATTACH_REPLY: std::cell::RefCell<Option<AttachReply>> =
        const { std::cell::RefCell::new(None) };
}

/// The mock's host handle, shared with the reply hook (the SDK's `MockHost` is
/// not `Clone`, and it has no "current host" accessor).
#[cfg(test)]
type SharedMockHost = std::rc::Rc<openidea_plugin::mock::MockHost>;

/// Arms that reply: a dial that reaches one of `ports` gets a `HELLO`.
///
/// `ports` empty means **every** port. That is how a test draws the line this
/// lane is about: a port *not* in the list upgrades and says nothing, which is
/// exactly the false peer (`/mpsv` served by somebody else). `pid` `None`
/// reproduces an older agent's hello (a body with nothing usable in it) — the
/// case the gate must accept, because identity is "a hello came", not "the hello
/// knew its pid".
///
/// Arm it **after** taking the test lock: [`test_guard`] clears whatever a
/// previous test left here.
#[cfg(test)]
pub(crate) fn the_mock_agent_says_hello_on(host: &SharedMockHost, ports: &[u16], pid: Option<u32>) {
    let host = std::rc::Rc::clone(host);
    let ports = ports.to_vec();
    ATTACH_REPLY.with(|reply| {
        *reply.borrow_mut() = Some(Box::new(move |socket: u64, port: u16| {
            if !ports.is_empty() && !ports.contains(&port) {
                return;
            }
            let body = match pid {
                Some(pid) => format!("{{\"pid\":{pid}}}"),
                None => "{}".to_string(),
            };
            let frame = crate::capture::ws::encode_envelope(crate::capture::ws::CMD_HELLO, &body);
            // The mock refuses a socket that is already gone; a test that took
            // the socket down has nothing to answer, and that is not an error.
            let _ = host.push_websocket_message(socket, frame.as_bytes());
        }));
    });
}

/// [`the_mock_agent_says_hello_on`] for the ordinary case: the agent is there,
/// so every port it could be on answers.
#[cfg(test)]
pub(crate) fn the_mock_agent_says_hello(host: &SharedMockHost, pid: Option<u32>) {
    the_mock_agent_says_hello_on(host, &[], pid);
}

/// Runs the armed reply, if any (see [`the_mock_agent_says_hello_on`]).
#[cfg(test)]
fn deliver_test_attach(socket: u64, port: u16) {
    ATTACH_REPLY.with(|reply| {
        if let Some(reply) = reply.borrow().as_ref() {
            reply(socket, port);
        }
    });
}

/// The shipped component has no agent to stand in for: nothing to deliver.
#[cfg(not(test))]
fn deliver_test_attach(_socket: u64, _port: u16) {}

fn refresh_policy() -> RefreshPolicy {
    let interval = settings::get_i64(
        "log.refreshIntervalMs",
        crate::capture::refresh::DEFAULT_THROTTLE_MS as i64,
    )
    .max(1) as u64;
    RefreshPolicy::new(interval)
}

// ---------------------------------------------------------------------------
// Waiting for the target application
// ---------------------------------------------------------------------------

/// A capture start whose dial was refused: the agent is not running yet.
///
/// The reference plugin owns a `ServerSocket` on the IDE side and the agent
/// dials in, so "click Capture, then start the application" works there. This
/// platform has no listening socket (the sandbox gives the plugin a WebSocket
/// *client* only), so the plugin must dial the agent — which means the target
/// application has to be up first. Rather than failing the click, a refused
/// dial records this state and the panel retries on a backoff ladder (2 s, 4 s,
/// 8 s, then 10 s forever — a page `setTimeout` chain; `on-schedule` has a 60 s
/// floor).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Waiting {
    /// The port the **next** round starts at: the candidate the following tick
    /// will probe first. Equal to `first` once the window was walked (the next
    /// round starts over).
    pub port: u16,
    pub url: String,
    /// How many dials have failed since the user asked to capture.
    pub attempts: u32,
    /// The last refusal, human-readable (`capture-start` prints it in
    /// parentheses so a wrong port or a denied capability stays visible).
    pub last_error: String,
    /// The last refusal's message key (`capture.ws.host_error`, …).
    pub last_key: String,
    /// The window this start scans: `first` is the resolved port (the one the
    /// manifest pins) and `last` its end. Both are the same number when no scan
    /// ran, so the sentences below read "port N" instead of a range.
    pub first: u16,
    pub last: u16,
    /// The port a scan tries **outside** that window, when the setting moved off
    /// it: [`DEFAULT_PORT`], where the agent is pinned (see [`fallback_port`]).
    ///
    /// Its own field rather than a wider `first`–`last`: the range is the
    /// *window*, and the fallback is a single port outside it. The sentences name
    /// both, because "nothing is listening in 17891–17900" sent a real user
    /// looking at the wrong range while the agent sat on 17890.
    pub fallback: Option<u16>,
    /// The ports the last round probed, in order. Empty for the click's first
    /// frame and for a start that never reached a probe.
    pub tried: Vec<u16>,
    /// The last round walked the whole window without finding the agent, so the
    /// status line names the range instead of a single port.
    pub exhausted: bool,
    /// Every port of the walked window was **answered by something else**, so
    /// the range really is taken. `false` with `exhausted` means at least one
    /// port refused — which may be the ordinary "nothing is listening yet"
    /// case, or one false peer among free ports (H7).
    pub all_taken: bool,
    /// The port the recorded reason names, when it names one. For
    /// `NotOurAgent` this is the listener that upgraded without `HELLO`, not
    /// the port the next retry will dial.
    pub reason_port: Option<u16>,
}

impl Waiting {
    /// The `{from}`–`{to}` text the sentences fill in; a single port when the
    /// window was never walked (`first == last`).
    ///
    /// A window the setting moved off [`DEFAULT_PORT`] names the fallback too
    /// (`17890、17891–17900`): the scan really does try it, so a sentence that
    /// only lists the window describes a range the reader has no reason to
    /// recognise. The separator follows the UI language — `、` in Chinese, `, `
    /// in English — because this string is read by a person, not parsed.
    pub fn range_text(&self) -> String {
        let window = if self.first == self.last {
            self.first.to_string()
        } else {
            format!("{}–{}", self.first, self.last)
        };
        match self.fallback {
            Some(port) => {
                let separator = if crate::i18n::is_chinese() {
                    "、"
                } else {
                    ", "
                };
                format!("{port}{separator}{window}")
            }
            None => window,
        }
    }

    /// The locale key the status bar uses for this wait.
    ///
    /// The identity verdict comes first: a service that answered but is not our
    /// agent is different from both a free window and a fully taken one, and
    /// `all_taken` alone cannot say which (H7).
    pub fn status_key(&self) -> &'static str {
        if self.last_key == KEY_NOT_OUR_AGENT {
            KEY_STATUS_NOT_OUR_AGENT
        } else if self.last_key == KEY_BUDGET {
            // The round skipped its dial on purpose. The bar has to say *that*,
            // in the user's language: it used to fall through to the generic
            // "waiting for the target application", which names no reason, while
            // the only sentence carrying the reason was the English machine
            // string in `last_error` (2026-12-10 field reading).
            KEY_BUDGET
        } else if self.exhausted && self.all_taken {
            KEY_STATUS_RANGE_BUSY
        } else if self.exhausted {
            KEY_STATUS_WINDOW_IDLE
        } else {
            KEY_WAITING
        }
    }
}

// ---------------------------------------------------------------------------
// Whose wait is it: one entry per project root
// ---------------------------------------------------------------------------
//
// The wait used to be one process-wide `Option<Waiting>`, which is wrong the
// moment two projects are open: the second project's first refused round
// overwrote the first project's state (attempts and all), its stop cleared the
// first project's record, and both panels read the same slot — so two windows
// showed one project's port window and one project's attempt count. The table
// below files each wait under its project root, so a wait belongs to the project
// that started it.

/// The key a wait is filed under: the project root, normalised.
///
/// Two spellings of the same root have to land on the same key, or the isolation
/// is only half real: `F:\a\b` written by one host call and `f:/a/b/` by the next
/// would be two entries, each showing half of the same project's state. See
/// [`normalize_root`] for the rules.
#[derive(Clone, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct WaitKey(String);

impl WaitKey {
    /// No project context: a call that serves no window (activation) or one whose
    /// root cannot be read (`project.read` refused).
    ///
    /// A real key with real behaviour — a wait filed under it is read back only
    /// by a call that also has no project — rather than "the one entry that
    /// happens to be there".
    pub const NONE: WaitKey = WaitKey(String::new());

    /// The key of a project root, normalised (see [`normalize_root`]).
    pub fn of_root(root: &str) -> Self {
        Self(normalize_root(root))
    }

    /// The key of `project`; [`WaitKey::NONE`] when its root cannot be read.
    ///
    /// The read side degrades the same way ([`WaitKey::here`]), so a refused
    /// `project.read` makes both sides fall back to the sentinel *together*
    /// instead of leaving writes in one entry and reads in another.
    pub fn of_project(project: &Project) -> Self {
        match project.root() {
            Ok(root) => Self::of_root(&root),
            Err(_) => Self::NONE,
        }
    }

    /// The key of the project of the window `ctx` serves.
    pub fn of_ctx(ctx: &Invocation) -> Self {
        ctx.project()
            .map_or(Self::NONE, |project| Self::of_project(&project))
    }

    /// The key of the project of the window **this call** serves (API 1.18:
    /// `host::invoking_project`, which unlike `project_of` tells overlapping
    /// projects apart).
    ///
    /// This is what the read side uses: the panel state push and the drain that
    /// follows a `capture-poll` are both calls the host makes on behalf of one
    /// window, so "the waiting state" means *that* window's project's waiting
    /// state. A call that serves no window reads the sentinel — nothing waiting —
    /// rather than another project's.
    pub fn here() -> Self {
        host::invoking_project().map_or(Self::NONE, |project| Self::of_project(&project))
    }

    /// The normalised root, for log lines and tests. Empty for [`WaitKey::NONE`].
    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// Whether this is the no-project sentinel.
    pub fn is_none(&self) -> bool {
        self.0.is_empty()
    }
}

/// Normalises a project root into a table key.
///
/// 1. surrounding whitespace is dropped;
/// 2. `\` becomes `/` (one separator);
/// 3. runs of `/` collapse to one — except a UNC root's leading `//`;
/// 4. one trailing `/` is dropped, but a bare root stays `/` (the empty string
///    is [`WaitKey::NONE`], and `/` must not collapse into it);
/// 5. a **Windows-shaped** root is lowercased: the host is case-insensitive
///    there, so `F:\a\b` and `f:/a/b/` are the same project and must be the same
///    key.
///
/// Step 5 is decided by the *shape* of the path (a `\`, a drive letter, or a
/// UNC prefix), not by `cfg!(windows)`: a Unix root is case-**sensitive**, so
/// folding `/home/Me/repo` and `/home/me/repo` together would merge two real
/// projects — worse than the bug being fixed. Deciding by shape also lets the
/// Windows rules be tested on a Linux build.
pub fn normalize_root(root: &str) -> String {
    let trimmed = root.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    let windows = trimmed.contains('\\')
        || trimmed.as_bytes().get(1) == Some(&b':')
        || trimmed.starts_with("//");
    let slashed: String = trimmed
        .chars()
        .map(|ch| if ch == '\\' { '/' } else { ch })
        .collect();
    // `//server/share` is the one place two leading slashes carry meaning.
    let (prefix, rest) = match slashed.strip_prefix("//") {
        Some(rest) => ("//", rest),
        None => ("", slashed.as_str()),
    };
    let mut out = String::with_capacity(slashed.len());
    out.push_str(prefix);
    let mut previous_slash = false;
    for ch in rest.chars() {
        if ch == '/' {
            if previous_slash {
                continue;
            }
            previous_slash = true;
        } else {
            previous_slash = false;
        }
        out.push(ch);
    }
    while out.len() > 1 && out.ends_with('/') {
        out.pop();
    }
    if windows { out.to_lowercase() } else { out }
}

/// One project's wait, plus when it was last written (the eviction order).
#[derive(Debug, Clone)]
struct Slot {
    waiting: Waiting,
    touched_ms: u64,
}

/// At most this many projects' waits are kept.
///
/// A safety net, not the main cleanup: a project that closes is reported by the
/// host ([`on_project_closed`]) and its entry goes then. This bound only matters
/// for a host that never delivers that event — it keeps the table finite without
/// needing an expiry rule a *live* wait could trip over.
pub const MAX_WAITED_PROJECTS: usize = 16;

#[derive(Default)]
struct Waits {
    by_key: std::collections::BTreeMap<WaitKey, Slot>,
}

static WAITS: OnceLock<Mutex<Waits>> = OnceLock::new();

fn waits_slot() -> MutexGuard<'static, Waits> {
    let mutex = WAITS.get_or_init(|| Mutex::new(Waits::default()));
    mutex
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

// ---------------------------------------------------------------------------
// Giving up on the target application (D-04)
// ---------------------------------------------------------------------------
//
// The ladder (`capture::retry`) paces a wait 2 s → 4 s → 8 s → 10 s and then
// "10 s forever". Forever is the defect: a user who never starts the target
// application (or stopped it and walked away) got 「正在重连」 for the rest of
// the session, indistinguishable from the first two seconds of a start that is
// about to work. The original agent gives up instead
// (`AgentManager.MAX_PREMAIN_RECONNECTS = 32`), and [`ReconnectPlan`] is the
// schedule that decision was already written into — it simply had no
// production caller.
//
// What counts as a round: one dial that found no agent, which is exactly what
// [`mark_waiting`] records. That is the death branch of [`poll_and_rewait`]
// (the socket went away → `rewait_after_disconnect` → `mark_waiting`) as well
// as the click's own refused first dial and the panel's 2 s tick — one budget
// for all three, because to the user they are the same wait.
//
// A dial that *works* resets the budget ([`note_connected`]), and so does a
// fresh click ([`mark_connecting`]): the give-up is about one episode of
// "the application is not there", not about the plugin's lifetime.

/// The budget: consecutive failed reconnect rounds since the last live socket.
static RECONNECT: OnceLock<Mutex<ReconnectPlan>> = OnceLock::new();

fn reconnect_slot() -> MutexGuard<'static, ReconnectPlan> {
    let mutex =
        RECONNECT.get_or_init(|| Mutex::new(ReconnectPlan::new(ReconnectPolicy::capture())));
    mutex
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// Why the chain stopped dialling, for a reader that wants to say so.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GivenUp {
    /// The round the budget ran out on (1-based, counted from the last live
    /// socket or the last click).
    pub rounds: u32,
    /// [`crate::capture::ws::KEY_GIVE_UP`] — the key a reader branches on.
    pub message_key: &'static str,
}

static GIVEN_UP: OnceLock<Mutex<Option<GivenUp>>> = OnceLock::new();

fn given_up_slot() -> MutexGuard<'static, Option<GivenUp>> {
    let mutex = GIVEN_UP.get_or_init(|| Mutex::new(None));
    mutex
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// Whether the capture chain has used up its reconnect budget.
///
/// `None` is every ordinary state — including "waiting for the target
/// application", which is [`waiting`]. `Some` means the wait was cleared and
/// nothing will dial again until the user starts capture
/// (`capture-start`) or a dial succeeds on its own.
///
/// Read by the panel state push (`src/views/log_panel`) to tell 「还没起」 from
/// 「已放弃」; see `docs/registration/L-D-capture-mcp.md` §2.2.
pub fn given_up() -> Option<GivenUp> {
    given_up_slot().clone()
}

/// A dial worked: the budget starts over, and a previous give-up is forgotten.
///
/// Called from [`connect_at`] — the one place a session becomes live, so a
/// recovered capture can never stay marked as given up.
pub fn note_connected() {
    reconnect_slot().on_connected();
    *given_up_slot() = None;
}

// ---------------------------------------------------------------------------
// Pausing capture without closing the socket (D-21)
// ---------------------------------------------------------------------------
//
// There was only "stop": it sends `disabled:true`, closes the socket and forgets
// the wait, so resuming meant dialling again (and, with the ladder, waiting for
// the next beat). The original separates the two (`SqlLogManager` /
// `AgentManager`: pause = keep the socket, send CONFIG `disabled:true`; resume =
// `disabled:false`). Pause is therefore a CONFIG frame plus a flag on this side:
//
// - the **agent** stops producing events (it is told to),
// - this side **also** discards whatever is already in flight, so the panel
//   does not fill up with statements that were captured before the click,
// - the **heartbeat** still updates [`AgentHealth`]: a paused session is not a
//   dead one, and the status bar must not say 「未连接」 while it is paused.

static PAUSED: OnceLock<Mutex<bool>> = OnceLock::new();

fn paused_slot() -> MutexGuard<'static, bool> {
    let mutex = PAUSED.get_or_init(|| Mutex::new(false));
    mutex
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// Whether capture is paused (the socket stays open, no events reach the panel).
pub fn paused() -> bool {
    *paused_slot()
}

/// Pauses capture: the agent is told to stop, the socket stays open.
///
/// `Err(NotConnected)` when nothing is open — pausing a capture that is not
/// running is a readable no-op at the command layer, not a state to invent.
pub fn pause_capture() -> Result<(), BridgeError> {
    let mut guard = slot();
    let Some(session) = guard.as_mut() else {
        return Err(BridgeError::NotConnected);
    };
    // The agent stops producing: the same CONFIG the stop sends, without the
    // `close` that would end the session.
    session
        .consumer
        .send_control(CMD_CONFIG, &AgentConfig::from_settings(true).body())?;
    // The flag is set while the session lock is still held, so a drain that
    // races the click cannot slip one more batch into the panel.
    *paused_slot() = true;
    Ok(())
}

/// Resumes a paused capture: `disabled:false` on the **same** socket.
///
/// No dial, no wait, no ladder: the connection never went away.
pub fn resume_capture() -> Result<(), BridgeError> {
    let mut guard = slot();
    let Some(session) = guard.as_mut() else {
        // Nothing to resume; the flag must not stay set, or the next capture
        // would start paused.
        drop(guard);
        *paused_slot() = false;
        return Err(BridgeError::NotConnected);
    };
    session
        .consumer
        .send_control(CMD_CONFIG, &AgentConfig::from_settings(false).body())?;
    *paused_slot() = false;
    Ok(())
}

/// Stops dialling: the wait goes, the give-up is recorded and said out loud.
///
/// The wait going is what stops the ladder — every dial path is gated on a
/// wait existing (`capture::retry::on_timer` and `capture_start::retry` both
/// return early without one) — and `clear_waiting` cancels the pending beat
/// when no other project is waiting.
fn give_up(key: &WaitKey, rounds: u32, message_key: &'static str) {
    clear_waiting(key);
    *given_up_slot() = Some(GivenUp {
        rounds,
        message_key,
    });
    // Two readers, one line each, as the disconnect path does: the host log
    // keeps the greppable marker, the Output tab the localized sentence
    // (appended — a give-up must not wipe the block the user is reading).
    host::log(
        LogLevel::Warn,
        &format!(
            "-- capture: giving up on the target application after {rounds} reconnect rounds [{message_key}]"
        ),
    );
    let body = crate::i18n::t(message_key);
    let _ = host::output_append(
        crate::commands::common::CHANNEL,
        &crate::commands::common::capped(&format!("-- capture: {body} [{message_key}]\n")),
    );
}

/// The pending capture start of **this call's** project (see [`WaitKey::here`]).
///
/// The read side: the panel state push and everything that drains into it ask
/// this, so a window is shown its own project's wait and never another's.
pub fn waiting() -> Option<Waiting> {
    waiting_in(&WaitKey::here())
}

/// The pending capture start of `key`.
pub fn waiting_in(key: &WaitKey) -> Option<Waiting> {
    waits_slot()
        .by_key
        .get(key)
        .map(|slot| slot.waiting.clone())
}

/// The pending capture start of `project`.
pub fn waiting_for(project: &Project) -> Option<Waiting> {
    waiting_in(&WaitKey::of_project(project))
}

/// Whether **any** project is waiting for the target application.
///
/// Only the retry ladder asks this (`capture::retry`): the beat is one
/// process-wide timer (`retry::TIMER_ID`), so "is there anything to pace" is a
/// whole-table question. Nothing the panel displays reads it — a display read
/// that took "any entry" is exactly the defect this table fixes.
pub fn any_waiting() -> bool {
    !waits_slot().by_key.is_empty()
}

/// Writes `waiting` under `key`, evicting the least recently touched project
/// when the table is full (see [`MAX_WAITED_PROJECTS`]).
fn store_waiting(key: &WaitKey, waiting: Waiting) -> Waiting {
    let touched_ms = log_panel::now_ms();
    {
        let mut waits = waits_slot();
        if !waits.by_key.contains_key(key) && waits.by_key.len() >= MAX_WAITED_PROJECTS {
            // Least recently touched first; the key breaks ties so the choice is
            // deterministic (and therefore testable).
            let oldest = waits
                .by_key
                .iter()
                .min_by(|(left_key, left), (right_key, right)| {
                    (left.touched_ms, *left_key).cmp(&(right.touched_ms, *right_key))
                })
                .map(|(oldest_key, _)| oldest_key.clone());
            if let Some(oldest) = oldest {
                waits.by_key.remove(&oldest);
            }
        }
        waits.by_key.insert(
            key.clone(),
            Slot {
                waiting: waiting.clone(),
                touched_ms,
            },
        );
    }
    waiting
}

/// Records one round that found no agent, bumping the attempt counter.
///
/// `first` is the window's start, `next` where the following round begins (equal
/// to `first` when the window was walked), `tried` what this round probed and
/// `exhausted` whether it walked the whole window. The URL is derived from `next`
/// rather than passed in, so the recorded port and the recorded URL can never
/// disagree.
///
/// Recording the wait is also what arms the retry ladder
/// ([`retry::note_wait_began`]): this and [`mark_connecting`] are the only two
/// places a wait begins, so the beat can never be missing while one exists.
///
/// `attempts` is the **project's** round counter: it reads back that project's
/// previous entry, so two projects waiting at once each count their own rounds
/// instead of continuing each other's.
///
/// `all_taken` used to be applied afterwards by a `with_all_taken` builder. It is
/// an argument now because it is part of the same write — the builder existed to
/// keep the call sites at five arguments, and they changed anyway when the key
/// was added.
pub fn mark_waiting(
    key: &WaitKey,
    first: u16,
    next: u16,
    tried: Vec<u16>,
    exhausted: bool,
    all_taken: bool,
    error: &BridgeError,
) -> Waiting {
    let attempts = waiting_in(key).map_or(0, |waiting| waiting.attempts) + 1;
    let waiting = Waiting {
        port: next,
        url: capture_url(next),
        attempts,
        last_error: error.detail(),
        last_key: error.message_key().to_string(),
        first,
        last: port_window_end(first),
        fallback: fallback_port(first),
        tried,
        exhausted,
        all_taken,
        reason_port: error.port(),
    };
    // The round found nothing: this is one failed reconnect (D-04). Past the
    // budget the wait is **not** stored — the ladder dials only while a wait
    // exists, so not storing it is what stops the loop, and the give-up is
    // recorded for the panel to tell 「已放弃」 from 「还没起」.
    //
    // The decision is taken out of the guard before `give_up` runs: that one
    // calls into the host, and no lock of ours is held across a host call.
    let decision = reconnect_slot().on_disconnect();
    if let ReconnectDecision::GiveUp {
        attempts: rounds,
        message_key,
    } = decision
    {
        give_up(key, rounds, message_key);
        // Returned un-stored so the callers that print the round still have a
        // `Waiting` to print; nothing reads it back (there is no entry).
        return waiting;
    }
    // `store_waiting` releases the table before returning: the ladder takes its
    // own lock and calls into the host, and holding one process-wide store across
    // a host call is how a test deadlocks against `push_state`.
    let waiting = store_waiting(key, waiting);
    retry::note_wait_began(attempts);
    waiting
}

/// The click's **first frame**: a start is in progress, before the probe and the
/// dial have answered.
///
/// Not a refused dial, so it does not bump `attempts` — the round's own
/// [`mark_waiting`] is what counts as attempt 1. Painting this before the probe
/// is what makes the button settle in one host round-trip instead of after the
/// probe's 120 ms budget (real machine: 428 ms → the round-trip alone).
pub fn mark_connecting(key: &WaitKey, first: u16) -> Waiting {
    // A click is a fresh episode: the reconnect budget starts over and a
    // previous give-up is forgotten, so 「重新开始捕获」 really does dial again
    // (D-04). Only here and on a live socket — a round that merely failed must
    // not reset the budget it is spending.
    reconnect_slot().on_connected();
    *given_up_slot() = None;
    let attempts = waiting_in(key).map_or(0, |waiting| waiting.attempts);
    let waiting = Waiting {
        port: first,
        url: capture_url(first),
        attempts,
        last_error: String::new(),
        last_key: KEY_WAITING.to_string(),
        first,
        last: port_window_end(first),
        fallback: fallback_port(first),
        tried: Vec::new(),
        exhausted: false,
        all_taken: false,
        reason_port: None,
    };
    let waiting = store_waiting(key, waiting);
    // The click's own frame is the moment a wait begins, so the first beat is
    // armed here rather than after the round: the retry then starts 2 s after the
    // click, which is what the page's ladder did.
    retry::note_wait_began(attempts);
    waiting
}

/// Forgets `key`'s pending capture start (a successful dial, or `capture-stop`).
///
/// The ladder's pending beat is cancelled only when **no** project is waiting any
/// more: with two projects waiting, one project's stop must not cancel the beat
/// that is pacing the other one. That is the second half of the defect this table
/// fixes — the single slot's `clear_waiting()` used to end both.
pub fn clear_waiting(key: &WaitKey) {
    let emptied = {
        let mut waits = waits_slot();
        waits.by_key.remove(key);
        waits.by_key.is_empty()
    };
    if emptied {
        retry::note_wait_ended();
    }
}

/// Forgets every project's wait.
///
/// Two callers, both deliberate and both process-wide on purpose: the test reset
/// (a test must not inherit another test's entry) and `cache-clear` (the user
/// asked to drop the runtime caches, and the pending starts are named in its
/// output). No *automatic* path uses it — `capture-stop` forgets **its own**
/// project's wait, which is the whole point of the table.
pub fn clear_all_waiting() {
    waits_slot().by_key.clear();
    // The reconnect budget and a recorded give-up belong to the same episode as
    // the waits: both callers above mean "forget the runtime state", so they go
    // with it (and a test cannot inherit another test's spent budget).
    reconnect_slot().on_connected();
    *given_up_slot() = None;
    *paused_slot() = false;
    retry::note_wait_ended();
}

/// A project closed: its wait goes with it, so the table does not keep an entry
/// for a project the host has already forgotten.
///
/// Driven by the host's own event (`EventKind::ProjectClosed`, the project root)
/// — there is no need to guess at read time. Returns whether anything was
/// dropped, so the caller-side log line only appears when something was.
pub fn on_project_closed(root: &str) -> bool {
    let key = WaitKey::of_root(root);
    if waiting_in(&key).is_none() {
        return false;
    }
    clear_waiting(&key);
    host::log(
        LogLevel::Info,
        &format!(
            "-- capture: project closed, forgot its waiting capture start [{}]",
            key.as_str()
        ),
    );
    true
}

/// The capability the host named when refusing the dial, if the refusal was a
/// permission denial. Retrying cannot fix it: no amount of waiting makes the
/// grant ledger change, so a denied start reports and stops instead of ticking.
pub fn denied_capability(error: &BridgeError) -> Option<String> {
    match error {
        BridgeError::Ws(WsError::Denied { capability }) => Some(capability.clone()),
        _ => None,
    }
}

/// One reconnect for the panel's 2 s tick.
///
/// This is the **only** other place that walks the port window (the first is
/// `capture-start`): a poll never probes, so the port a session is on is the
/// cached answer for as long as the session lives.
///
/// `Ok(None)` means the connection is up (or there was nothing to retry);
/// `Ok(Some(_))` means the round found nothing again and the returned state
/// carries the new attempt count, the reason and where the next round starts.
/// `Err` is reserved for a refusal retrying cannot fix (a permission denial), so
/// the panel stops spinning.
pub fn retry(project: &Project) -> Result<Option<Waiting>, BridgeError> {
    retry_with(project, capture_url)
}

/// [`retry`] with the URL builder handed in: production passes [`capture_url`],
/// and the tests pass their `wss://` variant because the mock host refuses the
/// production scheme (the same seam [`dial_scanning`] has, for the same reason).
fn retry_with(
    project: &Project,
    url_of: impl Fn(u16) -> String,
) -> Result<Option<Waiting>, BridgeError> {
    // The tick paces **this project's** wait: with two projects open, dialling
    // because the other one is waiting would be a dial nobody asked for.
    let key = WaitKey::of_project(project);
    let Some(current) = waiting_in(&key) else {
        return Ok(None);
    };
    // A tick runs under the command's own limit, so it has no budget of its own:
    // the window is walked to the end and the panel's next tick (or the stop
    // click) is what ends the wait.
    match dial_scanning(project, current.first, current.port, url_of, || Gate::Open) {
        Scan::Connected { .. } | Scan::AlreadyConnected => {
            clear_waiting(&key);
            Ok(None)
        }
        Scan::Denied { capability } => {
            // The grant ledger does not change while the panel ticks, so waiting
            // would dress the refusal up as "the application is not up yet"
            // forever.
            clear_waiting(&key);
            Err(BridgeError::Ws(WsError::Denied { capability }))
        }
        Scan::Paused { next, tried, last } => {
            // Only a budgeted round can pause, and a tick has no budget of its
            // own: the arm is here so the state machine stays total. If it ever
            // fires, the round's own refusal is the reason to show.
            Ok(Some(mark_waiting(
                &key,
                current.first,
                next,
                tried,
                false,
                false,
                &last.unwrap_or_else(|| nothing_listening(next)),
            )))
        }
        Scan::Exhausted {
            tried,
            answered,
            last,
        } => {
            // A snapshot, not a verdict: the application may still be starting,
            // so the next tick starts over at the window's first port.
            let all_taken = all_ports_taken(&tried, &answered);
            Ok(Some(mark_waiting(
                &key,
                current.first,
                current.first,
                tried,
                true,
                all_taken,
                &last,
            )))
        }
    }
}

/// Subscribes to `websocket-ready` once per process. Returns whether this call
/// did the subscription (so the command can say so).
pub fn ensure_websocket_subscription() -> bool {
    let mut done = subscribed();
    if *done {
        return false;
    }
    match host::subscribe(EventKind::WebsocketReady) {
        Ok(()) => {
            *done = true;
            true
        }
        Err(error) => {
            host::log(
                LogLevel::Warn,
                &format!("capture: websocket-ready subscription failed: {error}"),
            );
            false
        }
    }
}

/// Whether `websocket-ready` is currently subscribed (a failed subscription
/// stays `false`, so the command can tell failure from "already active").
pub fn websocket_subscription_active() -> bool {
    *subscribed()
}

/// Subscribes to `file-opened` once per process, so the auto-start hook learns
/// about a project *after* activation.
///
/// The host has no "project opened" event and no activation event for it either
/// (`ide-extension/src/manifest.rs`, `ActivationEvent`); the closest thing a
/// plugin can ask for is the first file of the project being opened, which is
/// also when the SQL log has something to capture. The subscription is only
/// there to wake [`crate::commands::capture_start::bootstrap`] — turn it off and
/// the switch still works, just only on the next command.
///
/// A refusal (the `events` grant missing, or `events` withdrawn) is one WARN, not
/// a silent hole: the switch must never look like it does nothing.
pub fn ensure_project_subscription() -> bool {
    let mut done = project_subscribed();
    if *done {
        return false;
    }
    match host::subscribe(EventKind::FileOpened) {
        Ok(()) => {
            *done = true;
            true
        }
        Err(error) => {
            host::log(
                LogLevel::Warn,
                &format!("capture: file-opened subscription failed: {error}"),
            );
            false
        }
    }
}

/// Forgets that `file-opened` was subscribed, so a test can watch the
/// subscription land on its own [`MockHost`](openidea_plugin::mock::MockHost).
///
/// The flag is process-wide like the session, and every test installs a fresh
/// host: without this reset, "activation subscribed to the project appearing"
/// would depend on whether an earlier test had already subscribed for a host that
/// no longer exists.
#[cfg(test)]
pub(crate) fn reset_project_subscription_for_tests() {
    *project_subscribed() = false;
}

/// Subscribes to `project-closed` once per process, so a closed project's wait
/// entry is dropped when the host says the project is gone.
///
/// This is the cleanup the waiting table needs — the host really does report it
/// (`EventKind::ProjectClosed` carries the project root, API 1.21), so the table
/// does not have to guess from read patterns. A refusal is one WARN (an older
/// host, or `events` withdrawn); the bound in [`MAX_WAITED_PROJECTS`] keeps the
/// table finite either way.
pub fn ensure_project_closed_subscription() -> bool {
    let mut done = closed_subscribed();
    if *done {
        return false;
    }
    match host::subscribe(EventKind::ProjectClosed) {
        Ok(()) => {
            *done = true;
            true
        }
        Err(error) => {
            host::log(
                LogLevel::Warn,
                &format!("capture: project-closed subscription failed: {error}"),
            );
            false
        }
    }
}

/// Asks the agent to stop, closes the socket and returns the final statistics.
///
/// A pending wait is dropped too: `capture-stop` while the plugin was still
/// dialling must stop the panel's retry loop, not leave it spinning. Only the
/// caller's project's wait — see [`WaitKey`].
pub fn disconnect(key: &WaitKey) -> Result<Stats, BridgeError> {
    // Only `key`'s wait: the caller is one window, and with two projects open a
    // stop in one of them must not forget the other one's pending start.
    clear_waiting(key);
    let mut guard = slot();
    let Some(mut session) = guard.take() else {
        return Err(BridgeError::NotConnected);
    };
    let mut stats = Stats::of(&session);
    // A stop ends a pause too: the next capture must not start paused (D-21).
    *paused_slot() = false;
    if let Err(error) = session
        .consumer
        .send_control(CMD_CONFIG, &AgentConfig::from_settings(true).body())
    {
        session.last_error = Some(error.to_string());
        stats.last_error = session.last_error.clone();
    }
    if let Err(error) = session.consumer.close() {
        session.last_error = Some(error.to_string());
        stats.last_error = session.last_error.clone();
    }
    stats.connected = false;
    // The session is gone, so no process is attached to name any more.
    session.agent_pid = None;
    stats.agent_pid = None;
    Ok(stats)
}

/// Drops every staged panel row (the panel's own Clear button does this too);
/// used by tests before a fresh session.
///
/// The auto-start hook is reset too: its "settled for this project" mark is
/// process-wide like the session, so a test that took the lock must not inherit
/// the previous test's project.
#[cfg(test)]
pub(crate) fn reset_for_tests() {
    // Every project's wait, not one: the table is process-wide like the session,
    // so a test must not inherit another test's project entry.
    clear_all_waiting();
    let _ = disconnect(&WaitKey::NONE);
    crate::commands::capture_start::reset_auto_start_for_tests();
    // A previous test's armed `HELLO` belongs to its own `MockHost`: leaving it
    // here would make the next test's gate wait for a reply nothing delivers.
    ATTACH_REPLY.with(|reply| *reply.borrow_mut() = None);
    // The console's slot is process-wide the same way: it remembers that the
    // subscription landed, so a test inheriting another's `Waiting` skips its own
    // subscribe and its `run-output` events never reach the panel (this reset is
    // what the shared `test_guard` calls).
    crate::capture::run_output::reset_for_tests();
    // Likewise the automatic start's own memory: one test's probe or stop marker
    // must not be read as this test's.
    crate::commands::capture_start::reset_auto_start_for_tests();
    // And the `file-opened` flag, which is process-wide for the same reason:
    // "did activation subscribe to the project appearing?" is only answerable
    // against this test's own host.
    reset_project_subscription_for_tests();
}

/// Resets the capture session **without** taking the test lock. For tests that
/// already hold it (`views::test_state_lock`) and must not run the reset side
/// effects a second time. (Taking the lock again is safe now — it is reentrant
/// per thread and a nested take holds nothing — so this exists for the reset,
/// not for the lock.)
#[cfg(test)]
pub(crate) fn reset_capture_for_tests() {
    clear_all_waiting();
    let _ = disconnect(&WaitKey::NONE);
    crate::commands::capture_start::reset_auto_start_for_tests();
}

/// The one test lock for every process-wide store: the capture session, the
/// panel row store and the workbench model. Callers get the same
/// [`crate::views::test_state_lock`] guard, so a test cannot hold "the capture
/// lock" while another holds "the views lock" — that split let a poll test
/// append a panel row while an open-log test counted rows, which is how
/// `commands_capture_open_log_parses_a_file_and_reveals_the_panel` saw three
/// rows instead of two in CI while passing locally.
///
/// Tests that already hold the lock must call [`reset_capture_for_tests`]
/// instead of this.
#[cfg(test)]
pub(crate) fn test_guard() -> crate::views::StateLockGuard {
    let guard = crate::views::test_state_lock();
    reset_for_tests();
    guard
}

// ---------------------------------------------------------------------------
// Polling
// ---------------------------------------------------------------------------

/// One drained batch: the panel text of every event plus the connection facts
/// that belong to their first lines (T-SqlLogDbTypeBadge) and, for the same
/// rows, the capture event's seven-key facts (E-08 / E-19 / E-21).
///
/// The URL is not part of the log text — embedding it would pollute the raw
/// text, the exports and the unparsed-line count — so the badge rides beside the
/// text and the panel attaches it to the row by line number. The stack digest,
/// the source candidates, `mk`, `th`, `rt` and `c` ride the same way, for the
/// same reason.
pub struct CapturedChunk {
    pub text: String,
    /// `(0-based line offset in text, badge)` per captured event that stated a
    /// usable URL. Events without one contribute nothing, and their rows show
    /// no badge.
    pub metas: Vec<(usize, log_panel::RowBadge)>,
    /// `(0-based line offset in text, facts)` per captured event that stated
    /// any of the seven keys. An ordinary frame states none of them and
    /// contributes nothing.
    pub facts: Vec<(usize, log_panel::RowFacts)>,
    /// 0-based line offsets of the events whose frame is the one the agent
    /// **fell back to** (`ff`, A8). An event without the key — the ordinary case
    /// — contributes nothing, and its row is unmarked.
    pub fallback: Vec<usize>,
}

/// Drains up to [`MAX_QUEUED_FRAMES`] queued frames, appends their log text to
/// the panel cache and refreshes the panel when the throttle allows.
///
/// `sink` receives the chunk instead of the panel; tests use it to keep the
/// process-wide panel store untouched.
fn poll_inner(
    now_ms: u64,
    sink: &mut dyn FnMut(&CapturedChunk),
) -> Result<PollReport, BridgeError> {
    let mut guard = slot();
    let Some(session) = guard.as_mut() else {
        return Err(BridgeError::NotConnected);
    };
    let outcome = match session
        .consumer
        .poll(MAX_QUEUED_FRAMES as u32, MAX_QUEUED_FRAMES)
    {
        Ok(outcome) => outcome,
        Err(error) => {
            session.last_error = Some(error.to_string());
            // A failed drain means the socket is gone: the pid it announced
            // must not survive into the next session's display.
            session.agent_pid = None;
            return Err(BridgeError::Ws(error));
        }
    };
    // The consumer already forgets the pid once the socket closes, so this copy
    // clears with it instead of keeping the last value it saw.
    session.agent_pid = outcome.agent_pid;

    let bad_delta = outcome.bad_frames.saturating_sub(session.bad_frames);
    session.bad_frames = outcome.bad_frames;
    session.frames += outcome.events.len() as u64 + outcome.controls.len() as u64 + bad_delta;
    session.events += outcome.events.len() as u64;
    let health = outcome.health;
    if let Some(health) = &health {
        session.health = Some(health.clone());
    }

    // Paused (D-21): the frames are discarded, and the heartbeat above has
    // already updated `session.health` — which is the whole point of keeping
    // the socket open. Nothing reaches the panel while paused, so a batch that
    // was already in flight when the user clicked does not appear after it.
    if paused() {
        return Ok(PollReport {
            fetched: outcome.events.len() + outcome.controls.len() + bad_delta as usize,
            events: outcome.events.len(),
            entries: 0,
            controls: outcome.controls.len(),
            bad_frames: outcome.bad_frames,
            dropped: outcome.rejected,
            queued: outcome.queued,
            closed: outcome.closed,
            appended: 0,
            refresh: false,
            health,
            agent_pid: session.agent_pid,
        });
    }

    let options = parse_options();
    let mut entries = 0usize;
    for event in &outcome.events {
        // E-19: a frame the agent aggregated stands for `event_count()` events
        // (its `c` key), so one frame must never be counted as one execution.
        let parsed = parse(&event_text(event), &options).entries.len();
        entries += parsed * event.event_count() as usize;
    }
    let chunk = events_chunk(&outcome.events);
    if !chunk.text.is_empty() {
        sink(&chunk);
    }
    let text_len = chunk.text.len();

    let refresh = matches!(
        session.refresh.on_items(outcome.events.len(), now_ms),
        RefreshAction::Refresh { .. }
    );
    if outcome.closed {
        session.last_error = Some("the peer closed the capture WebSocket".to_string());
    }

    Ok(PollReport {
        fetched: outcome.events.len() + outcome.controls.len() + bad_delta as usize,
        events: outcome.events.len(),
        entries,
        controls: outcome.controls.len(),
        bad_frames: outcome.bad_frames,
        dropped: outcome.rejected,
        queued: outcome.queued,
        closed: outcome.closed,
        appended: text_len,
        refresh,
        health,
        agent_pid: session.agent_pid,
    })
}

/// The command/event entry point: append to the panel and refresh it.
pub fn poll(now_ms: u64) -> Result<PollReport, BridgeError> {
    // The project the rows belong to is the **session's**, read before the drain
    // (lane multiwindow-isolation): the socket is one per process, but the call
    // that drains it is made on behalf of whichever window the host picked, and
    // appending through the calling window's store is how A's statements showed
    // up in B's panel. The guard is released before `poll_inner` takes it again.
    let key = slot()
        .as_ref()
        .map_or(WaitKey::NONE, |session| session.key.clone());
    let report = poll_inner(now_ms, &mut |chunk| {
        log_panel::append_text_meta_ff_in(
            &key,
            &chunk.text,
            &chunk.metas,
            &chunk.facts,
            &chunk.fallback,
        )
    })?;
    if report.refresh {
        host::refresh_view(log_panel::VIEW_ID);
    }
    // Tool-window badge (API 1.21): the statements this poll appended, counted
    // the same way the panel counts rows. `note_entries` ignores them while the
    // panel is on screen (see `views::badge`), so this is a no-op cost-wise when
    // the user is watching, and one host call when they are not.
    crate::views::badge::note_entries(report.entries);
    Ok(report)
}

/// Whether the open session really still answers, asked of the socket itself.
///
/// [`Stats::connected`] is a **stale bit**: it is `!consumer.is_closed()`, and
/// `closed` only becomes true once a drain has failed. A panel whose webview was
/// reloaded therefore leaves a session that reads "connected" while the host has
/// already forgotten the socket — and `connect_at` would refuse the re-dial with
/// `AlreadyConnected` on that stale bit. This is the one drain that turns the
/// stale bit into an answer:
///
/// - a live socket answers `Ok` (and any frames the panel missed are appended to
///   it on the way, which is the same work a `capture-poll` does);
/// - a socket the host forgot answers `Err`, which marks the consumer closed
///   (see `WsConsumer::poll`) and so lets the next dial through;
/// - no session at all is `false`.
///
/// Lane capture-rearm: this is the "is there anything to re-arm?" half of the
/// view-rebuild recovery. It is a *probe*, not a state change — it never records
/// a wait, never pushes and never dials. That is why it calls [`poll`] and not
/// [`poll_and_rewait`] (lane disconnect-rewait): a probe that recorded a wait
/// would make the re-arm's own gates 2 and 5 fight each other — gate 2 would skip
/// the direct re-dial because gate 5 had just created a wait for the ladder to
/// pick up 2 s later.
pub fn verify_session() -> bool {
    if slot().is_none() {
        return false;
    }
    match poll(log_panel::now_ms()) {
        Ok(report) => !report.closed,
        // `NotConnected` cannot happen (the slot was just read as occupied) and
        // the host's own error is the reload case: either way there is nothing
        // to keep.
        Err(_) => false,
    }
}

// ---------------------------------------------------------------------------
// A socket that had connected and then went away (lane disconnect-rewait)
// ---------------------------------------------------------------------------
//
// The defect this replaces: the ladder covered "the first dial was refused" and
// nothing else. A session that had connected and then lost its agent — the JVM
// was killed, `taskkill`, the machine went to sleep — left **nothing** behind:
// `Stats::connected` turned false, no wait existed (the successful dial had
// cleared it), and every re-dial path in the plugin is gated on a wait
// (`capture::retry::on_timer` and `capture_start::retry` both return early when
// `waiting` is `None`). The panel therefore read 「增强：未开启」 — the same thing
// it shows for "the user never asked for capture" — and never dialled again.
//
// The two facts a death needs to be acted on are both already available at the
// drain that notices it: the session knows which project dialled it, and
// `capture_start` already keeps the user's standing intent (`desired_running`,
// lane capture-rearm). So the fix is a state transition, not a new mechanism:
// the wait comes back, and the existing ladder paces it exactly as it paces a
// refused click.

/// The drain entry point for the callers that can put capture back: [`poll`]
/// plus, when the socket went away while capture was running, the return to the
/// waiting ladder.
///
/// [`poll`] itself stays a pure drain because [`verify_session`] uses it as a
/// probe (see its doc). The three real drain sites — the panel's 500 ms
/// `capture-poll` tick, the manual `capture-poll` command and
/// `websocket-ready` — call this one instead.
pub fn poll_and_rewait(now_ms: u64) -> Result<PollReport, BridgeError> {
    let outcome = poll(now_ms);
    let dead = match &outcome {
        Ok(report) => report.closed,
        // Nothing was open: not a death, just nothing to drain.
        Err(BridgeError::NotConnected) => false,
        // A failed drain is a socket that is gone (see `WsConsumer::poll`).
        Err(_) => true,
    };
    if dead {
        // Recorded before the caller sees the result, so the state frame its
        // push builds already carries the wait.
        rewait_after_disconnect();
    }
    outcome
}

/// Puts the panel back on the "waiting for the target application" ladder after
/// a socket that had connected went away.
///
/// Two gates, in this order:
///
/// 1. **The user's intent** ([`crate::commands::capture_start::desired_running_for`],
///    asked of the **session's** project). `false` from a fresh process and after
///    an explicit stop — and a stop must stay a stop, so "capture was on and the
///    socket died" is the only case that re-waits. `capture-stop` clears the
///    intent **before** it touches the session, so a stop and a death can never be
///    read as one another. The key is the session's, not the draining window's:
///    the intent is per project (lane multiwindow-isolation), and a stop in
///    window B must not stop window A's re-wait.
/// 2. **One record per death** ([`Session::rewait_recorded`]). The dead session
///    stays in the slot — its frame counters are what `capture-stop` reports —
///    so every following drain of it reports the death again; without the latch
///    the panel's 500 ms tick would bump `attempts` and re-arm the ladder on
///    every tick.
///
/// `mark_waiting` is what arms the first beat (through
/// [`retry::note_wait_began`]): `attempts` starts over at 1 because the
/// successful dial cleared the previous wait, so the tier resets to its first
/// value and the next dial is 2 s away — the plan's "arm the first beat, then
/// climb 2 → 4 → 8 → 10 s as before".
fn rewait_after_disconnect() -> Option<Waiting> {
    // Read what the wait needs out of the session, then drop the guard: the
    // waiting table takes its own lock and `retry::note_wait_began` calls into
    // the host (`schedule`), and holding the session lock across either is how a
    // test deadlocks against `push_state`.
    //
    // The intent gate runs **inside** this scope, on the session's key, and the
    // latch is set in the same scope as the read. Reading the intent outside
    // would mean re-taking the lock to latch, and a dial that replaced the
    // session in between would latch a live socket as dead. The only lock taken
    // under this one is the auto-start slot, which is memory and is never held
    // across a session lock anywhere (no caller nests them the other way).
    let (key, first, port) = {
        let mut guard = slot();
        let session = guard.as_mut()?;
        if session.rewait_recorded || !session.consumer.is_closed() {
            return None;
        }
        // The session's project's intent, not the draining window's (lane
        // multiwindow-isolation): a stop in window B must not veto the re-wait
        // of the project that asked for capture.
        if !crate::commands::capture_start::desired_running_for(&session.key) {
            return None;
        }
        session.rewait_recorded = true;
        (session.key.clone(), session.port_first, session.port)
    };
    // A call that serves no window arms a beat the host accepts and never
    // delivers (`retry::defer_arm`): the first beat is then left to the panel's
    // next windowed call, exactly as the automatic start does.
    let windowless = host::invoking_project().is_none();
    let _deferred = windowless.then(retry::defer_arm);
    // The window starts over at its first port: the agent that comes back binds
    // the first free port from there again, so resuming at the port it died on
    // could miss it. `exhausted`/`all_taken` stay false — no scan ran, so nothing
    // about the window is known.
    let error = BridgeError::Disconnected { port };
    let waiting = mark_waiting(&key, first, first, Vec::new(), false, false, &error);
    // Two readers, one line each: the host log keeps the greppable marker (the
    // WARN level is what the host persists), and the Output tab gets the
    // localized sentence — **appended**, like the re-arm's own lines, because an
    // automatic recovery must not wipe the block the user is reading
    // (`common::emit` clears the channel first).
    host::log(
        LogLevel::Warn,
        &format!(
            "-- capture: socket lost (port {port}); waiting for the target application again \
             [{}] attempt {}",
            KEY_DISCONNECTED, waiting.attempts
        ),
    );
    let body = crate::i18n::t(KEY_DISCONNECTED).replace("{port}", &waiting.range_text());
    let _ = host::output_append(
        crate::commands::common::CHANNEL,
        &crate::commands::common::capped(&format!("-- capture: {body} [{KEY_DISCONNECTED}]\n")),
    );
    Some(waiting)
}

/// The agent's newest self-report, if a heartbeat has arrived.
///
/// `None` means no heartbeat yet: the socket may be up while the agent has not
/// reported, which is different from an agent that reports zero woven classes.
pub fn agent_health() -> Option<crate::capture::ws::AgentHealth> {
    slot().as_ref().and_then(|session| session.health.clone())
}

/// The pid the attached agent announced in its `HELLO`, if any.
///
/// `None` when no session is open, when it closed, or when the hello carried no
/// pid (an older agent): the panel then states no pid at all rather than
/// inventing a placeholder. Read it for display only — the pid is identity, not
/// a liveness check.
pub fn agent_pid() -> Option<u32> {
    slot().as_ref().and_then(|session| session.agent_pid)
}

/// `websocket-ready` handler; never panics and never blocks. A stale event
/// (no session, or a session that raced `capture-stop`) is silently ignored.
///
/// The drain is [`poll_and_rewait`], not [`poll`]: this is a real drain, and a
/// socket that went away must put the panel back on the waiting ladder whichever
/// of the three drain sites noticed it first (lane disconnect-rewait).
pub fn on_websocket_ready(_ctx: &Invocation) -> Result<(), Error> {
    match poll_and_rewait(log_panel::now_ms()) {
        Ok(_) => Ok(()),
        Err(BridgeError::NotConnected) => Ok(()),
        Err(error) => {
            host::log(
                LogLevel::Warn,
                &format!("capture: {} {}", error.message_key(), error.detail()),
            );
            Ok(())
        }
    }
}

// ---------------------------------------------------------------------------
// Frame → panel text → LogEntry
// ---------------------------------------------------------------------------

/// Parses one event's panel text the same way the panel does, then folds the
/// event's own seven keys into the entry (E-08 / E-19 / E-21). This is the
/// contract the acceptance tests pin; `poll` uses it per frame to count entries.
///
/// The log text always wins: a value the parsed row already states is kept and
/// the event field only fills a gap (`thread` a text-less frame left `None`,
/// say). Nothing is overwritten and nothing is invented — a version-1 agent
/// that sends none of the keys yields exactly the entry the text parses to.
pub fn event_log_entry(event: &CaptureEvent) -> Option<LogEntry> {
    let entry = parse(&event_text(event), &parse_options())
        .entries
        .into_iter()
        .next()?;
    Some(merge_event_into_entry(entry, event))
}

/// Folds a frame's seven keys into the entry its text parsed to.
///
/// `affected_rows` (`u`) is the one scalar that also comes off the text
/// (`<== Updates:`), and the text value wins there too; `stack_digest` (`sd`),
/// `source_candidates` (`cands`) and `method_key` (`mk`) have no textual
/// counterpart at all, so they are taken whenever the frame stated them.
/// `aggregated_count` is **not** an entry field: it is a count of events, and it
/// is accounted for by the callers that count (`poll_inner`'s entry tally, the
/// panel row's ⨉N) instead of by rewriting the statement.
pub fn merge_event_into_entry(mut entry: LogEntry, event: &CaptureEvent) -> LogEntry {
    if entry.affected_rows.is_none() {
        // `u` is `Option<i64>` on the wire and `Option<u64>` on the entry: a
        // negative count is not a row count, so it stays unknown rather than
        // wrapping around.
        entry.affected_rows = event
            .affected_rows
            .filter(|rows| *rows >= 0)
            .map(|r| r as u64);
    }
    if entry.thread.is_none() {
        entry.thread = non_empty(&event.thread_name);
    }
    if entry.stack_digest.is_none() {
        entry.stack_digest = non_empty(&event.stack_digest);
    }
    if entry.method_key.is_none() {
        entry.method_key = non_empty(&event.method_key);
    }
    if entry.source_candidates.is_empty() {
        entry.source_candidates = event
            .source_candidates
            .iter()
            .map(candidate_of_event)
            .collect();
    }
    entry
}

/// The log-family text one frame becomes.
///
/// - events with parameters: a MyBatis `Preparing:` + `Parameters:` pair, so
///   the panel restores the SQL and shows the rendered literals;
/// - events without parameters that still carry `?`: a p6spy `statement` row,
///   which keeps the timestamp and duration and marks the statement `partial`
///   (`capture` never invents values);
/// - events with no parameters and no placeholder: a MyBatis `Executing:` row;
/// - `error` is appended as a SQL-error row so the panel classifies it.
pub fn event_text(event: &CaptureEvent) -> String {
    let mut out = String::new();
    let stamp = iso_stamp(event.timestamp_ms);
    if !event.params.is_empty() {
        let _ = writeln!(out, "{stamp}Preparing: {}", event.sql);
        let _ = writeln!(out, "Parameters: {}", params_text(&event.params));
        push_elapsed(&mut out, event);
    } else if event.sql.contains('?') {
        // `elapsed N ms` in the duration field, not a bare number: p6spy's
        // extraction would otherwise take a small timestamp for the duration.
        // The field stays even without a measurement — as `-` rather than
        // empty — so the category column keeps its index *and* p6spy's "first
        // small integer field is the duration" fallback has nothing numeric to
        // mistake the epoch for. `-` is this page's own word for "unknown".
        let elapsed = match event.duration_ms {
            Some(ms) => format!("elapsed {} ms", format_ms(ms)),
            None => "-".to_string(),
        };
        let _ = writeln!(
            out,
            "{}|{}|statement|{}|",
            event.timestamp_ms,
            elapsed,
            one_line(&event.sql)
        );
    } else if !event.sql.trim().is_empty() {
        let _ = writeln!(out, "{stamp}Executing: {}", one_line(&event.sql));
        push_elapsed(&mut out, event);
    }
    if let Some(error) = &event.error {
        let _ = writeln!(out, "SQLException: {}", one_line(error));
    }
    out
}

/// The connection facts one event contributes to its row, or `None` when the
/// frame carried no usable URL (T-SqlLogDbTypeBadge).
///
/// This is where the raw `url` stops: only the sanitised badge string and the
/// inferred dialect name leave, so the URL (which may carry credentials) never
/// reaches the panel state, the log text, the history or an export.
pub fn event_badge(event: &CaptureEvent) -> Option<log_panel::RowBadge> {
    let url = event.url.as_deref();
    let badge = crate::core::dialect::jdbc_url::badge_name(url)?;
    Some(log_panel::RowBadge {
        badge,
        dialect: crate::core::dialect::jdbc_url::dialect_name(url)
            .unwrap_or_default()
            .to_string(),
    })
}

/// Every event of one drain turned into one panel chunk: the concatenated text
/// plus, for each event that stated a URL, the 0-based line offset of that
/// event's first line and its badge; plus, for each event that stated any of
/// the seven agent keys, the same offset and those facts (E-08 / E-19 / E-21).
///
/// The offset is accumulated over the **non-empty** chunks only: an event that
/// produces no text (a statement with no SQL, no parameters and no error) would
/// otherwise shift every badge after it by one line.
pub fn events_chunk(events: &[CaptureEvent]) -> CapturedChunk {
    let mut text = String::new();
    let mut metas: Vec<(usize, log_panel::RowBadge)> = Vec::new();
    let mut facts: Vec<(usize, log_panel::RowFacts)> = Vec::new();
    let mut fallback: Vec<usize> = Vec::new();
    for event in events {
        let chunk = event_text(event);
        if chunk.is_empty() {
            continue;
        }
        // The statement's row is the first line of its own chunk: the
        // `Preparing:` / `Executing:` / p6spy line the parser anchors on.
        let offset = text.matches('\n').count();
        if let Some(badge) = event_badge(event) {
            metas.push((offset, badge));
        }
        let row_facts = event_facts(event);
        if !row_facts.is_empty() {
            facts.push((offset, row_facts));
        }
        // A8: the agent's `ff`. A mark on the position, so it rides the chunk
        // beside the facts rather than inside them.
        if event.frame_fallback {
            fallback.push(offset);
        }
        text.push_str(&chunk);
    }
    CapturedChunk {
        text,
        metas,
        facts,
        fallback,
    }
}

/// The seven-key facts one frame contributes to its row (E-08 / E-19 / E-21).
///
/// `aggregated` goes through [`CaptureEvent::event_count`], so it is always
/// `≥ 1`: the agent writes `c` only when it aggregated, and `0` on the wire
/// means one event, never zero.
pub fn event_facts(event: &CaptureEvent) -> log_panel::RowFacts {
    log_panel::RowFacts {
        stack_digest: non_empty(&event.stack_digest),
        source_candidates: event
            .source_candidates
            .iter()
            .map(candidate_of_event)
            .collect(),
        method_key: non_empty(&event.method_key),
        thread: non_empty(&event.thread_name),
        request_tag: non_empty(&event.request_tag),
        aggregated: event.event_count(),
        // A1b (2026-12-24): `sf` + `sl`, the position the reference jumps by
        // first. Decoded into `CaptureEvent.source` and unused until now.
        source_path: Some(event.source.clone()).filter(|path| !path.trim().is_empty()),
    }
}

/// One wire candidate → the core model (`cands` 4-column row).
///
/// The class/method columns stay `None` when the agent sent none (an older
/// agent's 2-column entry) — the file and line are copied verbatim, `0` line
/// and all.
fn candidate_of_event(
    candidate: &crate::capture::ws::SourceCandidate,
) -> crate::core::log::SourceCandidate {
    crate::core::log::SourceCandidate {
        file: candidate.file.clone(),
        line: candidate.line,
        class_name: candidate.class_name.clone(),
        method: candidate.method.clone(),
    }
}

/// `Some` for a non-blank text, `None` otherwise: an agent that writes `""`
/// stated no value, and an empty string must never look like one.
fn non_empty(text: &Option<String>) -> Option<String> {
    text.as_deref()
        .filter(|value| !value.trim().is_empty())
        .map(str::to_owned)
}

/// Appends the `elapsed N ms` line the panel reads as the statement's duration.
///
/// Written whenever the frame carried a measurement — **including a genuine
/// zero** — and omitted only when it carried none. The old gate was
/// `duration_ms > 0`, which could not tell "0 ms" from "not timed": every
/// sub-millisecond statement lost its duration and the panel drew `—`.
fn push_elapsed(out: &mut String, event: &CaptureEvent) {
    if let Some(ms) = event.duration_ms {
        let _ = writeln!(out, "elapsed {} ms", format_ms(ms));
    }
}

/// Milliseconds as the log text spells them: whole numbers without a decimal
/// point, otherwise rounded to at most three decimals with no trailing zeros.
///
/// The sub-millisecond branch is the point — `0.4` must not become `0`, and
/// neither `0.4` nor `1.5` may be rounded to a whole millisecond.
fn format_ms(ms: f64) -> String {
    if !ms.is_finite() || ms < 0.0 {
        return "0".to_string();
    }
    let rounded = (ms * 1000.0).round() / 1000.0;
    if rounded.fract() == 0.0 {
        return format!("{rounded:.0}");
    }
    format!("{rounded:.3}")
        .trim_end_matches('0')
        .trim_end_matches('.')
        .to_string()
}

fn one_line(text: &str) -> String {
    text.replace(['\n', '\r'], " ")
}

fn iso_stamp(ms: u64) -> String {
    if ms == 0 {
        return String::new();
    }
    let seconds = (ms / 1000) as i64;
    let millis = ms % 1000;
    let days = seconds.div_euclid(86_400);
    let seconds_of_day = seconds.rem_euclid(86_400);
    let (year, month, day) = civil_from_days(days);
    let hour = seconds_of_day / 3600;
    let minute = (seconds_of_day % 3600) / 60;
    let second = seconds_of_day % 60;
    format!("{year:04}-{month:02}-{day:02} {hour:02}:{minute:02}:{second:02}.{millis:03}")
}

/// Howard Hinnant's civil-from-days (UTC), the same arithmetic the panel uses.
fn civil_from_days(days: i64) -> (i64, u32, u32) {
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let day_of_era = (z - era * 146_097) as u64;
    let year_of_era =
        (day_of_era - day_of_era / 1460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let year = year_of_era as i64 + era * 400;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let month_prime = (5 * day_of_year + 2) / 153;
    let day = (day_of_year - (153 * month_prime + 2) / 5 + 1) as u32;
    let month = if month_prime < 10 {
        month_prime + 3
    } else {
        month_prime - 9
    } as u32;
    (if month <= 2 { year + 1 } else { year }, month, day)
}

/// `1(Long), x(String), null` — the MyBatis `Parameters:` payload for the
/// structured agent parameters (`[[index, value, type], …]`).
pub fn params_text(params: &[Value]) -> String {
    params.iter().map(param_text).collect::<Vec<_>>().join(", ")
}

fn param_text(value: &Value) -> String {
    let (val, ty) = param_parts(value);
    match val {
        None => "null".to_string(),
        Some(text) => {
            let text = one_line(&text);
            match ty {
                Some(ty) if !ty.is_empty() => format!("{text}({ty})"),
                _ => format!("{text}({})", inferred_type(value)),
            }
        }
    }
}

/// Splits one parameter into `(value text, type annotation)`.
///
/// Accepted shapes: the agent tuple `[index, value, type]`, an object
/// `{value, type}`, or the bare value.
fn param_parts(value: &Value) -> (Option<String>, Option<String>) {
    match value {
        Value::Array(items) => {
            let inner = items.get(1).cloned().unwrap_or(Value::Null);
            let ty = items.get(2).and_then(Value::as_str).map(str::to_string);
            (value_text(&inner), ty)
        }
        Value::Object(map) => {
            let inner = map
                .get("value")
                .or_else(|| map.get("val"))
                .cloned()
                .unwrap_or(Value::Null);
            let ty = map
                .get("type")
                .or_else(|| map.get("ty"))
                .and_then(Value::as_str)
                .map(str::to_string);
            (value_text(&inner), ty)
        }
        other => (value_text(other), None),
    }
}

fn value_text(value: &Value) -> Option<String> {
    match value {
        Value::Null => None,
        Value::String(text) => Some(text.clone()),
        Value::Bool(flag) => Some(flag.to_string()),
        Value::Number(number) => Some(number.to_string()),
        other => Some(other.to_string()),
    }
}

/// Type used when the agent sent no annotation: the JSON kind is authoritative.
fn inferred_type(value: &Value) -> &'static str {
    match value {
        Value::Number(_) => "Long",
        Value::Bool(_) => "Boolean",
        _ => "String",
    }
}

/// Parse options matching the panel's (`log.*` settings), so `capture-open-log`
/// analyses a file exactly as the panel would.
/// The derivation lives in [`crate::settings::log_parse_options`] so the bridge,
/// the panel and `render-log` cannot drift apart; this stays as the bridge's
/// name for it.
pub fn parse_options() -> ParseOptions {
    settings::log_parse_options()
}

/// `logs.pageSize` through [`settings::page_size`], the one read the panel
/// buffer and `render-log` share (clamped to 1..=20000).
///
/// This used to clamp its own copy to 1..=5000 with a 50 fallback, so the
/// bridge, the panel (1..=100000) and the command disagreed about one key.
pub fn panel_page_size() -> usize {
    settings::page_size()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::log::Confidence;
    use openidea_plugin::mock::MockHost;
    use serde_json::json;
    use std::rc::Rc;

    /// The same guard `views::test_state_lock` hands out: one lock for the
    /// capture session, the panel rows and the workbench model.
    fn guard() -> crate::views::StateLockGuard {
        test_guard()
    }

    /// The mock host only accepts `wss://`; the production URL stays `ws://`
    /// (loopback), which the real host allows.
    fn test_url(port: u16) -> String {
        format!("wss://127.0.0.1:{port}{WS_PATH}")
    }

    fn install() -> MockHost {
        MockHost::install().with_capabilities(&["project.read", "events", "net:127.0.0.1"])
    }

    /// [`install`] behind an `Rc`, for the tests that arm the mock agent's
    /// `HELLO`: the reply hook outlives the call that arms it, so it needs a
    /// handle of its own (the SDK mock has no "current host" accessor and
    /// `MockHost` is not `Clone`). Everything else reads the same through
    /// `Deref`.
    fn install_shared() -> Rc<MockHost> {
        Rc::new(install())
    }

    fn project(host: &MockHost) -> Project {
        host.invocation().project().expect("the mock project")
    }

    /// The waiting-table key of the mock's current project — the same key the
    /// production write side derives, so a test that seeds a wait and a read that
    /// asks [`waiting`] (which resolves `WaitKey::here`) agree.
    fn key(host: &MockHost) -> WaitKey {
        WaitKey::of_project(&project(host))
    }

    /// Only `ports` answer the loopback probe; every other port refuses, which is
    /// what a dead port does (a `connect` refused on loopback).
    ///
    /// The agent's own answer to a plain `GET` is a `400 Bad Request`
    /// (`WsFrameCodec.rejectUpgrade`), i.e. *any* HTTP status counts as
    /// "something is listening" — that is what `probe_agent_port` reports.
    fn only_these_ports_answer(host: &MockHost, ports: &[u16]) {
        let answer: Vec<String> = ports
            .iter()
            .map(|port| format!("http://127.0.0.1:{port}/"))
            .collect();
        host.on_fetch(move |request| {
            if answer.contains(&request.url) {
                Ok(openidea_plugin::HttpResponse {
                    status: 400,
                    headers: Vec::new(),
                    body: Vec::new(),
                })
            } else {
                Err(Error::NotFound(format!("nothing on {}", request.url)))
            }
        });
    }

    fn event(
        sql: &str,
        params: Value,
        timestamp_ms: u64,
        duration_ms: Option<f64>,
        error: Option<&str>,
    ) -> CaptureEvent {
        CaptureEvent {
            id: 1,
            timestamp_ms,
            sql: sql.to_string(),
            params: params.as_array().cloned().unwrap_or_default(),
            duration_ms,
            source: "T.java:1".to_string(),
            error: error.map(str::to_string),
            url: None,
            ..CaptureEvent::default()
        }
    }

    /// The same event with the `connect` URL the agent writes on every frame.
    fn event_on(event: CaptureEvent, url: &str) -> CaptureEvent {
        CaptureEvent {
            url: Some(url.to_string()),
            ..event
        }
    }

    /// `logs.pageSize` is read through `settings::page_size` here, in
    /// `render-log` and in the panel buffer: the schema's 20000 maximum
    /// therefore arrives unchanged in all three.
    #[test]
    fn the_panel_page_size_is_the_one_shared_read() {
        let host = install();
        host.set_setting(PAGE_SIZE_SETTING, "20000");
        assert_eq!(panel_page_size(), 20000);
        assert_eq!(crate::settings::page_size(), 20000);
    }

    // -- port resolution ---------------------------------------------------

    #[test]
    fn port_defaults_to_17890_when_nothing_is_set() {
        assert_eq!(resolve_port(None, None), Ok(17890));
        assert_eq!(resolve_port(Some("   "), None), Ok(17890));
    }

    #[test]
    fn port_setting_fills_in_when_the_argument_is_absent() {
        assert_eq!(resolve_port(None, Some(18000)), Ok(18000));
        assert_eq!(resolve_port(Some(""), Some(18001)), Ok(18001));
    }

    #[test]
    fn port_argument_wins_over_the_setting() {
        assert_eq!(resolve_port(Some("19000"), Some(18000)), Ok(19000));
        assert_eq!(resolve_port(Some(" 19001 "), None), Ok(19001));
    }

    #[test]
    fn an_invalid_port_is_refused_with_the_key() {
        for raw in ["abc", "0", "-1", "65536", "70000"] {
            let error = resolve_port(Some(raw), None).unwrap_err();
            assert_eq!(error.key, KEY_BAD_PORT, "{raw}");
            assert!(error.detail.starts_with(raw.trim()), "{raw}");
        }
        let error = resolve_port(None, Some(0)).unwrap_err();
        assert_eq!(error.key, KEY_BAD_PORT);
    }

    #[test]
    fn the_url_is_loopback_ws_on_the_mpsv_path() {
        assert_eq!(capture_url(17890), "ws://127.0.0.1:17890/mpsv");
    }

    // -- denied dials ------------------------------------------------------

    #[test]
    fn the_enhanced_switch_is_on_by_default() {
        // Same default as the reference (`PluginSettings.enhancedCaptureEnabled
        // = true`); the *effective* channel still needs the grant, which is what
        // the channel test below pins.
        let _host = MockHost::install();
        assert!(enhanced_enabled(), "the reference default is on");
    }

    #[test]
    fn a_recorded_denial_is_what_the_channel_reports() {
        // The precedence rule is pinned through the pure helper on purpose: the
        // public `channel()` also reads the process-wide session slot, and
        // reading it after another test's session has gone away touches a host
        // socket handle (STATUS_STACK_BUFFER_OVERRUN in the full run).
        clear_denial();
        assert_eq!(
            channel_of(false, false, denial().is_some()),
            Channel::Log,
            "no socket, no console and no denial: the log fallback"
        );
        note_denial("net:127.0.0.1");
        assert_eq!(
            channel_of(false, false, denial().is_some()),
            Channel::Denied,
            "a stored `true` without the grant is not \"enhanced capture is on\""
        );
        assert_eq!(Channel::Denied.token(), "denied");
        assert_eq!(
            channel_of(true, false, denial().is_some()),
            Channel::Agent,
            "a live socket wins over a stale denial"
        );
        assert_eq!(
            channel_of(true, true, denial().is_some()),
            Channel::Agent,
            "the agent still wins over the Run console: it carries the parameters"
        );
        clear_denial();
        assert_eq!(channel_of(false, false, denial().is_some()), Channel::Log);
    }

    /// `run.output` and `net:127.0.0.1` are different grants: a refused dial
    /// says nothing about the console, so a subscribed console is still a live
    /// capture source and outranks the denial.
    #[test]
    fn the_run_console_outranks_a_refused_dial() {
        assert_eq!(
            channel_of(false, true, true),
            Channel::RunConsole,
            "the console is live even though the agent dial was refused"
        );
        assert_eq!(Channel::RunConsole.token(), "run_console");
        assert_eq!(
            channel_of(false, false, true),
            Channel::Denied,
            "without the console the denial is what the panel must say"
        );
    }

    #[test]
    fn a_denied_dial_names_the_capability() {
        // The mock enforces capabilities like the real host: without the
        // `net:` grant the wss dial comes back as `Error::Denied`, and the
        // conversion must keep it structured so `capture-start` can tell
        // "stop waiting" from "the application is not up yet".
        let host = MockHost::install().with_capabilities(&["project.read", "events"]);
        // `connect` reads the process-wide session slot: without this guard a
        // parallel test's live session turns the dial into AlreadyConnected
        // before the mock's capability check ever runs (CI, full test run).
        let _guard = guard();
        let project = project(&host);
        let error = connect(&project, &test_url(17890)).expect_err("denied without the net grant");
        assert_eq!(error.message_key(), KEY_DENIED, "{error:?}");
        assert_eq!(
            denied_capability(&error).as_deref(),
            Some("net:127.0.0.1"),
            "{error:?}"
        );
    }

    #[test]
    fn other_refusals_are_not_mistaken_for_denials() {
        assert_eq!(denied_capability(&BridgeError::AlreadyConnected), None);
        assert_eq!(denied_capability(&BridgeError::NotConnected), None);
        assert_eq!(
            denied_capability(&BridgeError::Ws(WsError::Host("boom".to_owned()))),
            None
        );
    }

    // -- frame → LogEntry --------------------------------------------------

    #[test]
    fn a_frame_with_a_numeric_parameter_restores_bare_sql() {
        let _host = MockHost::install();
        let event = event(
            "select * from user where id = ?",
            json!([[1, "42", "Long"]]),
            1_700_000_000_123,
            Some(3.0),
            None,
        );
        let entry = event_log_entry(&event).expect("one entry");
        assert_eq!(entry.sql, "select * from user where id = 42");
        assert_eq!(entry.raw_sql, "select * from user where id = ?");
        assert_eq!(entry.params, vec!["42".to_string()]);
        assert_eq!(entry.class, crate::core::log::EntryClass::Select);
        assert_eq!(entry.confidence, Confidence::Exact);
        assert_eq!(entry.timestamp_ms, Some(1_700_000_000_123));
        assert_eq!(entry.duration_ms, Some(3.0));
        assert_eq!(entry.family, crate::core::log::Family::MyBatis);
    }

    #[test]
    fn a_string_parameter_is_quoted() {
        let _host = MockHost::install();
        let event = event(
            "update user set status = ? where id = ?",
            json!([[1, "active", "String"], [2, 7, "Long"]]),
            0,
            None,
            None,
        );
        let entry = event_log_entry(&event).expect("one entry");
        assert!(
            entry.sql.contains("status = 'active'"),
            "sql: {}",
            entry.sql
        );
        assert_eq!(entry.params, vec!["'active'".to_string(), "7".to_string()]);
        assert_eq!(entry.class, crate::core::log::EntryClass::Update);
    }

    #[test]
    fn a_null_parameter_renders_as_sql_null() {
        let _host = MockHost::install();
        let event = event(
            "delete from user where id = ?",
            json!([[1, null, null]]),
            0,
            None,
            None,
        );
        let entry = event_log_entry(&event).expect("one entry");
        assert!(entry.sql.contains("id = NULL"), "sql: {}", entry.sql);
        assert_eq!(entry.params, vec!["NULL".to_string()]);
        assert_eq!(entry.class, crate::core::log::EntryClass::Delete);
    }

    #[test]
    fn a_parameterless_frame_is_exact() {
        let _host = MockHost::install();
        let event = event("select count(*) from user", json!([]), 0, Some(9.0), None);
        let entry = event_log_entry(&event).expect("one entry");
        assert_eq!(entry.sql, "select count(*) from user");
        assert!(entry.params.is_empty());
        assert_eq!(entry.confidence, Confidence::Exact);
        assert_eq!(entry.duration_ms, Some(9.0));
    }

    #[test]
    fn a_parameterless_frame_with_placeholders_is_partial() {
        let _host = MockHost::install();
        let event = event(
            "select * from user where id = ?",
            json!([]),
            5,
            Some(2.0),
            None,
        );
        let entry = event_log_entry(&event).expect("one entry");
        assert_eq!(entry.confidence, Confidence::Partial);
        assert!(
            entry
                .message_keys
                .iter()
                .any(|key| key == "log.entry.params_missing")
        );
        assert_eq!(entry.duration_ms, Some(2.0));
    }

    // -- target-database badge (T-SqlLogDbTypeBadge) -----------------------

    /// The event's `url` becomes the row's badge, and the raw URL never enters
    /// the text that reaches the panel.
    #[test]
    fn an_event_url_becomes_a_badge_and_never_enters_the_log_text() {
        let _host = MockHost::install();
        let event = event_on(
            event(
                "select * from orders where id = ?",
                json!([]),
                1,
                Some(1.0),
                None,
            ),
            "jdbc:postgresql://user:secret@10.0.0.5:5432/orders?password=secret",
        );
        let chunk = events_chunk(std::slice::from_ref(&event));
        assert_eq!(chunk.metas.len(), 1);
        let (offset, badge) = &chunk.metas[0];
        assert_eq!(*offset, 0, "the statement starts on the chunk's first line");
        assert_eq!(badge.badge, "PostgreSQL \u{00B7} orders@10.0.0.5:5432");
        assert_eq!(badge.dialect, "PostgreSQL");
        for leak in ["user", "secret", "password", "jdbc:postgresql"] {
            assert!(
                !chunk.text.contains(leak),
                "{leak} leaked into the panel text: {}",
                chunk.text
            );
        }
    }

    /// No URL means no badge — the reference's "unknown is not a placeholder",
    /// and never the dialect the settings happen to carry.
    #[test]
    fn an_event_without_a_url_contributes_no_badge() {
        let _host = MockHost::install();
        let event = event("select 1", json!([]), 1, Some(1.0), None);
        assert_eq!(event_badge(&event), None);
        assert!(events_chunk(std::slice::from_ref(&event)).metas.is_empty());
    }

    /// The offsets count the lines actually written: an event that produces no
    /// text at all (no SQL, no parameters, no error) must not shift every badge
    /// after it by one line.
    #[test]
    fn the_badge_offsets_follow_the_lines_each_event_wrote() {
        let _host = MockHost::install();
        let first = event_on(
            event(
                "select * from a where id = ?",
                json!([[1, "1", "Long"]]),
                1,
                Some(1.0),
                None,
            ),
            "jdbc:mysql://h:3306/app",
        );
        // Produces nothing: no SQL, no parameters, no error.
        let silent = event_on(event("", json!([]), 2, None, None), "jdbc:dm://h:5236/dm");
        let third = event_on(
            event("select * from c", json!([]), 3, Some(1.0), None),
            "jdbc:oracle:thin:@//h:1521/orcl",
        );
        let chunk = events_chunk(&[first, silent, third]);
        assert_eq!(chunk.metas.len(), 2, "the silent event states nothing");
        let lines: Vec<usize> = chunk.metas.iter().map(|(offset, _)| *offset).collect();
        // `Preparing:` + `Parameters:` + `elapsed` = 3 lines, so the third
        // event starts on the fourth.
        assert_eq!(lines, [0, 3], "offsets: {lines:?}");
        assert_eq!(chunk.metas[0].1.badge, "MySQL \u{00B7} app@h:3306");
        assert_eq!(chunk.metas[1].1.badge, "Oracle \u{00B7} orcl@h:1521");
        assert_eq!(chunk.metas[1].1.dialect, "Oracle");
    }

    /// `poll_inner` is what puts a frame's badge on the sink; this pins that
    /// the drain hands the badge over instead of dropping it on the way.
    #[test]
    fn a_polled_frame_hands_its_badge_to_the_sink() {
        let host = install();
        let _guard = guard();
        let socket = connect(&project(&host), &test_url(17893)).expect("connect");
        let frame = json!({
            "cmd": 1,
            "body": "{\"sql\":\"select 1\",\"ts\":1700000000000,\
                     \"url\":\"jdbc:postgresql://10.0.0.5:5432/orders\"}",
        })
        .to_string();
        host.push_websocket_message(socket, frame.as_bytes())
            .unwrap();

        let mut metas: Vec<(usize, log_panel::RowBadge)> = Vec::new();
        let mut text = String::new();
        let report = poll_inner(1_000, &mut |chunk| {
            text.push_str(&chunk.text);
            metas.extend(chunk.metas.iter().cloned());
        })
        .expect("poll");
        assert_eq!(report.events, 1);
        assert!(text.contains("Executing: select 1"), "{text}");
        assert_eq!(metas.len(), 1);
        assert_eq!(metas[0].0, 0);
        assert_eq!(metas[0].1.badge, "PostgreSQL \u{00B7} orders@10.0.0.5:5432");
    }

    // -- the seven agent keys (R-A / E-19 / E-21) ---------------------------

    /// A frame that carried the agent's own facts folds them into the entry its
    /// text parsed to (`event_log_entry`), and the log text wins wherever it
    /// stated the same thing.
    #[test]
    fn the_seven_agent_keys_are_folded_into_the_parsed_entry() {
        let _host = MockHost::install();
        let event = CaptureEvent {
            sql: "select * from user where id = ?".to_string(),
            params: vec![json!([1, "42", "Long"])],
            duration_ms: Some(1.5),
            affected_rows: Some(3),
            source_candidates: vec![crate::capture::ws::SourceCandidate {
                file: "src/main/java/UserMapper.java".to_string(),
                line: 42,
                class_name: Some("UserMapper".to_string()),
                method: Some("selectById".to_string()),
            }],
            method_key: Some("UserMapper#selectById".to_string()),
            stack_digest: Some("UserMapper#selectById:42\nOrderService#load:88".to_string()),
            thread_name: Some("http-nio-8080-exec-1".to_string()),
            request_tag: Some("req-7".to_string()),
            aggregated_count: 4,
            ..CaptureEvent::default()
        };
        let entry = event_log_entry(&event).expect("one entry");
        assert_eq!(entry.affected_rows, Some(3), "u → affectedRows");
        assert_eq!(entry.thread.as_deref(), Some("http-nio-8080-exec-1"));
        assert_eq!(
            entry.stack_digest.as_deref(),
            Some("UserMapper#selectById:42\nOrderService#load:88")
        );
        assert_eq!(entry.method_key.as_deref(), Some("UserMapper#selectById"));
        assert_eq!(entry.source_candidates.len(), 1);
        assert_eq!(entry.source_candidates[0].line, 42);
        assert_eq!(
            entry.source_candidates[0].class_name.as_deref(),
            Some("UserMapper")
        );
        // `c` 不是语句字段：它数事件，由计数方与面板的 ⨉N 处理，不改写语句
        assert_eq!(4, event.event_count());

        // 文本已给的优先：`<== Updates: 9` 压过帧里的 `u = 3`
        let with_text = CaptureEvent {
            sql: "update t set a = 1".to_string(),
            affected_rows: Some(3),
            ..CaptureEvent::default()
        };
        let parsed = merge_event_into_entry(
            parse(
                &format!("{}<==    Updates: 9", event_text(&with_text)),
                &parse_options(),
            )
            .entries
            .into_iter()
            .next()
            .expect("an entry"),
            &with_text,
        );
        assert_eq!(
            parsed.affected_rows,
            Some(9),
            "文本的 Updates 行优先，事件只填空位"
        );
    }

    /// A frame that states none of the keys leaves the entry exactly as the text
    /// parsed it — the pre-existing behaviour, byte for byte.
    #[test]
    fn a_frame_without_the_seven_keys_leaves_the_entry_alone() {
        let _host = MockHost::install();
        let event = event(
            "select * from user where id = ?",
            json!([[1, "42", "Long"]]),
            1_700_000_000_000,
            Some(1.0),
            None,
        );
        let entry = event_log_entry(&event).expect("one entry");
        assert_eq!(entry.affected_rows, None);
        assert_eq!(entry.stack_digest, None);
        assert_eq!(entry.method_key, None);
        assert!(entry.source_candidates.is_empty());
    }

    /// The chunk carries the seven-key facts beside the text, on the same line
    /// offset as the badge — the panel's side channel (E-08 / E-19 / E-21).
    #[test]
    fn the_chunk_carries_the_facts_of_the_rows_that_state_them() {
        let _host = MockHost::install();
        // A plain frame states no source position either (`sf`/`sl` empty), so it
        // carries none of the facts.
        let plain = CaptureEvent {
            source: String::new(),
            ..event("select * from a", json!([]), 1, Some(1.0), None)
        };
        let rich = CaptureEvent {
            stack_digest: Some("Foo#bar:12".to_string()),
            thread_name: Some("pool-1".to_string()),
            request_tag: Some("req-9".to_string()),
            method_key: Some("Foo#bar".to_string()),
            aggregated_count: 3,
            ..event("select * from c", json!([]), 2, Some(1.0), None)
        };
        let chunk = events_chunk(&[plain, rich]);
        assert_eq!(chunk.facts.len(), 1, "the plain frame states nothing");
        let (offset, facts) = &chunk.facts[0];
        // `select * from c` is one `Executing:` + one `elapsed` line = 2 lines.
        assert_eq!(*offset, 2, "offsets: {:?}", chunk.facts);
        assert_eq!(facts.stack_digest.as_deref(), Some("Foo#bar:12"));
        assert_eq!(facts.thread.as_deref(), Some("pool-1"));
        assert_eq!(facts.request_tag.as_deref(), Some("req-9"));
        assert_eq!(facts.method_key.as_deref(), Some("Foo#bar"));
        assert_eq!(
            facts.source_path.as_deref(),
            Some("T.java:1"),
            "sf/sl → source_path（A1b，原版按它跳转）"
        );
        assert_eq!(facts.aggregated, 3, "c → event_count（≥ 1）");
    }

    /// A8: the chunk carries the `ff` marks on the same offsets as the facts, so
    /// the panel can mark the row the agent fell back to. Only the marked frame
    /// appears: an ordinary frame contributes nothing and its row stays
    /// unmarked.
    #[test]
    fn the_chunk_carries_the_frame_fallback_marks() {
        let _host = MockHost::install();
        let plain = event("select * from a", json!([]), 1, Some(1.0), None);
        let marked = CaptureEvent {
            frame_fallback: true,
            ..event("select * from c", json!([]), 2, Some(1.0), None)
        };
        let chunk = events_chunk(&[plain, marked]);
        assert_eq!(chunk.fallback, vec![2], "the marked frame's first line");
        // `select * from a` is one `Executing:` + one `elapsed` line.
        assert!(
            !chunk.fallback.contains(&0),
            "the unmarked frame is not marked"
        );
        // No mark means no entry at all — the shape before this existed.
        let plain_chunk = events_chunk(&[event("select 1", json!([]), 1, Some(1.0), None)]);
        assert!(plain_chunk.fallback.is_empty());
    }

    /// E-19: an aggregated frame must not be counted as one execution.
    #[test]
    fn an_aggregated_frame_is_counted_as_the_events_it_stands_for() {
        let _host = MockHost::install();
        let aggregated = CaptureEvent {
            aggregated_count: 5,
            ..event("select * from a", json!([]), 1, Some(1.0), None)
        };
        assert_eq!(5, event_facts(&aggregated).aggregated.max(1));
        // 一个普通帧仍然是 1（`c` 没写 = 一次执行），不是 0
        assert_eq!(
            1,
            event_facts(&event("select 1", json!([]), 1, None, None)).aggregated
        );
    }

    // -- duration reachability ---------------------------------------------

    /// The user-visible defect: a sub-millisecond statement used to reach the
    /// panel with `duration_ms = None` and be drawn `—`. The fix is upstream
    /// (`ws` keeps the fraction, `bridge` no longer gates on `> 0`), so this
    /// asserts the whole chain: text → parse → entry.
    #[test]
    fn a_sub_millisecond_frame_still_reports_its_duration() {
        let _host = MockHost::install();
        let event = event(
            "select * from user where id = ?",
            json!([[1, "42", "Long"]]),
            1_700_000_000_000,
            Some(0.4),
            None,
        );
        assert!(
            event_text(&event).contains("elapsed 0.4 ms"),
            "text: {}",
            event_text(&event)
        );
        let entry = event_log_entry(&event).expect("one entry");
        assert_eq!(entry.duration_ms, Some(0.4));
    }

    /// A measured zero is still a measurement: the row states `0ms` rather than
    /// pretending nothing was timed.
    #[test]
    fn a_measured_zero_is_reported_as_zero() {
        let _host = MockHost::install();
        let event = event("select count(*) from user", json!([]), 0, Some(0.0), None);
        assert!(event_text(&event).contains("elapsed 0 ms"));
        let entry = event_log_entry(&event).expect("one entry");
        assert_eq!(entry.duration_ms, Some(0.0));
    }

    /// No measurement stays no measurement: no `elapsed` line is invented, so
    /// the panel's `—` remains honest instead of becoming a fake `0ms`.
    #[test]
    fn an_unmeasured_frame_omits_the_elapsed_line() {
        let _host = MockHost::install();
        let event = event("select count(*) from user", json!([]), 0, None, None);
        assert!(
            !event_text(&event).contains("elapsed"),
            "{}",
            event_text(&event)
        );
        let entry = event_log_entry(&event).expect("one entry");
        assert_eq!(entry.duration_ms, None);
    }

    /// The p6spy-shaped branch used to write `elapsed 0 ms` unconditionally —
    /// the one place where a missing duration was rendered as a real zero. It
    /// now states `-` (this page's word for "unknown"), which p6spy's "first
    /// small integer field is the duration" fallback reads as no duration.
    #[test]
    fn a_placeholder_frame_without_a_duration_claims_none() {
        let _host = MockHost::install();
        let event = event(
            "select * from user where id = ?",
            json!([]),
            1_700_000_000_000,
            None,
            None,
        );
        let text = event_text(&event);
        assert!(text.contains("|-|statement|"), "text: {text}");
        assert!(!text.contains("elapsed"), "text: {text}");
        let entry = event_log_entry(&event).expect("one entry");
        assert_eq!(entry.duration_ms, None);
    }

    /// The same branch with a real 13-digit epoch: the field stays `-` and the
    /// row still parses as a partial statement, not as an untimed nothing.
    #[test]
    fn a_placeholder_frame_with_a_sub_millisecond_duration_keeps_it() {
        let _host = MockHost::install();
        let event = event(
            "select * from user where id = ?",
            json!([]),
            1_700_000_000_000,
            Some(0.4),
            None,
        );
        let text = event_text(&event);
        assert!(text.contains("|elapsed 0.4 ms|statement|"), "text: {text}");
        let entry = event_log_entry(&event).expect("one entry");
        assert_eq!(entry.duration_ms, Some(0.4));
        assert_eq!(entry.confidence, Confidence::Partial);
    }

    /// `format_ms` is what the log text carries: whole milliseconds lose the
    /// decimal point (so the existing `elapsed 3 ms` shape is unchanged), and a
    /// fraction is neither rounded away nor padded with zeros.
    #[test]
    fn durations_are_spelled_without_trailing_zeros() {
        for (ms, expected) in [
            (3.0, "3"),
            (20.0, "20"),
            (0.0, "0"),
            (0.4, "0.4"),
            (1.5, "1.5"),
            (0.001, "0.001"),
            (0.0001, "0"),
        ] {
            assert_eq!(format_ms(ms), expected, "{ms} ms");
        }
    }

    #[test]
    fn an_error_frame_becomes_an_unresolved_error_row() {
        let _host = MockHost::install();
        let event = event("", json!([]), 0, None, Some("java.sql.SQLException: boom"));
        let entry = event_log_entry(&event).expect("one entry");
        assert_eq!(entry.class, crate::core::log::EntryClass::Error);
        assert_eq!(entry.confidence, Confidence::Unresolved);
        assert!(!entry.has_sql());
        assert!(
            entry
                .raw_line
                .as_deref()
                .is_some_and(|line| line.contains("boom"))
        );
    }

    #[test]
    fn the_iso_stamp_matches_the_panel_format() {
        assert_eq!(iso_stamp(1_700_000_000_123), "2023-11-14 22:13:20.123");
        assert_eq!(iso_stamp(0), "");
    }

    // -- session / poll / bad frames --------------------------------------

    #[test]
    fn connect_and_disconnect_round_trip_and_refuse_a_second_socket() {
        let host = install();
        let _guard = guard();
        let url = test_url(17890);
        let socket = connect(&project(&host), &url).expect("connect");
        assert!(socket >= 1);

        let stats = Stats::current();
        assert!(stats.connected);
        assert_eq!(stats.port, Some(17890));
        assert_eq!(stats.url.as_deref(), Some(url.as_str()));
        assert_eq!(stats.socket_id, Some(socket));

        assert_eq!(
            connect(&project(&host), &url).unwrap_err(),
            BridgeError::AlreadyConnected
        );

        let closed = disconnect(&key(&host)).expect("disconnect");
        assert!(!closed.connected);
        assert!(!Stats::current().connected);
        assert_eq!(
            disconnect(&key(&host)).unwrap_err(),
            BridgeError::NotConnected
        );
    }

    #[test]
    fn a_good_frame_is_appended_and_a_bad_one_is_counted() {
        let host = install();
        let _guard = guard();
        let socket = connect(&project(&host), &test_url(17891)).expect("connect");
        let good = json!({
            "cmd": 1,
            "body": "{\"sql\":\"select 1\",\"ts\":1700000000000}",
        })
        .to_string();
        host.push_websocket_message(socket, good.as_bytes())
            .unwrap();
        host.push_websocket_message(socket, b"{not json").unwrap();

        let mut sink = String::new();
        let report = poll_inner(1_000, &mut |chunk| sink.push_str(&chunk.text)).expect("poll");
        assert_eq!(report.events, 1);
        assert_eq!(report.entries, 1);
        assert_eq!(report.bad_frames, 1);
        assert_eq!(report.fetched, 2);
        assert!(sink.contains("Executing: select 1"), "sink: {sink}");

        host.push_websocket_message(socket, b"[1,2]").unwrap();
        let report = poll_inner(1_100, &mut |_| {}).expect("poll");
        assert_eq!(report.events, 0);
        assert_eq!(report.bad_frames, 2);
        assert_eq!(Stats::current().frames, 3);
        assert_eq!(Stats::current().events, 1);
    }

    #[test]
    fn a_silent_close_is_reported() {
        let host = install();
        let _guard = guard();
        let socket = connect(&project(&host), &test_url(17892)).expect("connect");
        host.close_websocket(socket).unwrap();
        let report = poll_inner(1_000, &mut |_| {}).expect("poll");
        assert!(report.closed);
        assert!(!Stats::current().connected);
        assert!(Stats::current().last_error.is_some());
    }

    // -- a socket that had connected and then went away (lane disconnect-rewait)
    //
    // The defect: the ladder only covered "the first dial was refused". Killing
    // the agent of a **connected** session left no wait behind, and every re-dial
    // path is gated on a wait, so the panel read 「增强：未开启」 and never dialled
    // again. These cases pin the two gates that decide what a death means.

    /// The click's standing intent, which is what `capture-start` records before
    /// it dials. Spelled out so a case says *why* the intent is true.
    fn capture_was_wanted() {
        crate::commands::capture_start::note_user_start();
    }

    /// The agent's process is killed: the mock forgets the connection, which is
    /// what the host does when the peer goes away.
    ///
    /// `Stats::connected` is still `true` right after this — it is
    /// `!consumer.is_closed()`, and only a drain turns that stale bit into an
    /// answer (see [`verify_session`]) — so the death is *observed* by the next
    /// drain, which is exactly the mechanism under test. Asserting the stale bit
    /// keeps the case honest: nothing below could be "already known".
    fn kill_the_agent(host: &MockHost, socket: u64) {
        host.close_websocket(socket)
            .expect("the mock knows the socket");
        assert!(
            Stats::current().connected,
            "the death is only visible to a drain, not to the stats bit"
        );
    }

    /// The defect itself. A live session, the user wants capture, the agent dies
    /// — the panel must go back to waiting **and arm the first beat**, so the
    /// next dial is 2 s away and the existing ladder paces the rest.
    #[test]
    fn a_session_that_dies_goes_back_to_waiting_and_arms_the_first_beat() {
        let host = install();
        let _guard = guard();
        retry::reset_for_tests();
        capture_was_wanted();
        let socket = connect(&project(&host), &test_url(17890)).expect("connect");
        assert!(Stats::current().connected, "the baseline is a live socket");

        kill_the_agent(&host, socket);
        let report = poll_and_rewait(1_000).expect("the drain answers");
        assert!(report.closed, "the peer's close is reported");

        let waiting = waiting_in(&key(&host)).expect("a death waits for the agent to come back");
        assert_eq!(waiting.attempts, 1, "one death is one round");
        assert_eq!(
            waiting.last_key, KEY_DISCONNECTED,
            "the reason has to be the death, not a refused dial: {:?}",
            waiting.last_error
        );
        assert_eq!(
            (waiting.first, waiting.port),
            (17890, 17890),
            "the window starts over at the port the session was opened for"
        );
        assert!(
            !waiting.exhausted && !waiting.all_taken,
            "no scan ran, so nothing about the window is known: {waiting:?}"
        );
        // The first beat, at the ladder's first tier: the tier reset because
        // `attempts` started over at 1, which is what "arm the first beat" means.
        assert_eq!(
            host.timers().get(retry::TIMER_ID),
            Some(&2000),
            "the death did not arm the first beat: {:?}",
            host.timers()
        );
        // And the Output tab says *why* the panel went back to waiting — the
        // state frame alone only shows the wait.
        let output = host
            .output()
            .get(crate::commands::common::CHANNEL)
            .cloned()
            .unwrap_or_default();
        assert!(
            output.contains(KEY_DISCONNECTED),
            "the Output does not name the cause: {output:?}"
        );
    }

    /// The other half of the rule, and the one that must never regress: an
    /// explicit stop outlives the death. `capture-stop` clears the intent
    /// **before** it touches the session, so a stop whose socket was already gone
    /// still counts as the decision.
    #[test]
    fn an_explicit_stop_keeps_a_dead_session_dead() {
        let host = install();
        let _guard = guard();
        retry::reset_for_tests();
        capture_was_wanted();
        let socket = connect(&project(&host), &test_url(17890)).expect("connect");
        // The click, then the death, then the stop: the stop is the later
        // decision, and it wins.
        crate::commands::capture_start::note_user_stop();
        kill_the_agent(&host, socket);
        let report = poll_and_rewait(1_000).expect("the drain answers");
        assert!(report.closed);
        assert!(
            waiting_in(&key(&host)).is_none(),
            "an explicit stop was turned into a retry ladder"
        );
        assert!(
            host.timers().is_empty(),
            "a beat was armed after an explicit stop: {:?}",
            host.timers()
        );
    }

    /// The same rule through the real command, which is how a user stops: the
    /// session is closed by `capture-stop` itself, and a poll afterwards finds
    /// nothing to wait for.
    #[test]
    fn a_stop_click_leaves_nothing_for_a_later_poll_to_re_wait() {
        let host = install();
        let _guard = guard();
        retry::reset_for_tests();
        capture_was_wanted();
        connect(&project(&host), &test_url(17890)).expect("connect");
        crate::commands::capture_stop::run(&host.invocation(), None).expect("the stop runs");
        let error = poll_and_rewait(1_000).expect_err("nothing is open any more");
        assert_eq!(error, BridgeError::NotConnected);
        assert!(waiting_in(&key(&host)).is_none());
        assert!(host.timers().is_empty(), "{:?}", host.timers());
    }

    /// The panel ticks every 500 ms, and the dead session stays in the slot (its
    /// counters are what `capture-stop` reports), so every tick drains the same
    /// corpse. One death is **one** record: otherwise `attempts` climbs and the
    /// ladder is re-armed on every tick.
    #[test]
    fn a_dead_session_is_recorded_once_however_often_it_is_drained() {
        let host = install();
        let _guard = guard();
        retry::reset_for_tests();
        capture_was_wanted();
        let socket = connect(&project(&host), &test_url(17890)).expect("connect");
        kill_the_agent(&host, socket);

        for _ in 0..3 {
            let _ = poll_and_rewait(1_000);
        }

        let waiting = waiting_in(&key(&host)).expect("the death waits");
        assert_eq!(waiting.attempts, 1, "each tick recorded another round");
        assert_eq!(
            host.timers().get(retry::TIMER_ID),
            Some(&2000),
            "the pending beat was re-armed (or pushed back) by a later tick: {:?}",
            host.timers()
        );
    }

    /// The ladder still climbs after a death: the wait a death records is an
    /// ordinary wait, so the beats are 2 s → 4 s → 8 s → 10 s. Without this the
    /// fix would only have to arm *one* beat to look right.
    #[test]
    fn the_ladder_climbs_from_the_tier_a_death_armed() {
        let host = install();
        let _guard = guard();
        retry::reset_for_tests();
        capture_was_wanted();
        let socket = connect(&project(&host), &test_url(17890)).expect("connect");
        kill_the_agent(&host, socket);
        let _ = poll_and_rewait(1_000);

        let mut seen = Vec::new();
        for _ in 0..4 {
            let pending = host.timers();
            let delay = *pending
                .get(retry::TIMER_ID)
                .unwrap_or_else(|| panic!("no beat armed: {pending:?}"));
            seen.push(delay);
            let event = host
                .fire_timer(retry::TIMER_ID)
                .expect("the beat was armed");
            let openidea_plugin::Event::Timer(id) = event else {
                panic!("fire_timer returned {event:?}");
            };
            retry::on_timer(&host.invocation(), &id).expect("the beat dials");
        }
        assert_eq!(
            seen,
            vec![2000, 4000, 8000, 10000],
            "a death has to be paced by the same ladder as a refused click"
        );
        // The wait is still there — the target application has not come back.
        assert!(waiting_in(&key(&host)).is_some());
    }

    // -- pausing without closing the socket (D-21) --------------------------

    /// The frame the agent reads: the CONFIG body, with the settings it carries
    /// (D-07). The agent parses this by hand, so the literal form matters —
    /// no space after a colon, lowercase booleans, `disabled` first.
    #[test]
    fn the_config_body_carries_the_capture_settings() {
        let config = AgentConfig {
            disabled: false,
            desensitize: true,
            stack_frames: 24,
            skip_prefixes: vec!["org.springframework.".to_string(), "java.".to_string()],
            biz_jar_prefixes: vec!["com.acme.".to_string()],
        };
        assert_eq!(
            config.body(),
            "{\"disabled\":false,\"desensitize\":true,\"stackFrames\":24,\
             \"skipPrefixes\":[\"org.springframework.\",\"java.\"],\
             \"bizJarPrefixes\":[\"com.acme.\"]}"
        );
        // The paused/stopped frame is the same body with `disabled:true`.
        let stopped = AgentConfig {
            disabled: true,
            ..config
        };
        assert!(stopped.body().starts_with("{\"disabled\":true,"));
        // An empty list is sent as `[]`, never omitted: the agent treats an
        // absent key as "clear the list" and an empty array the same way, so
        // the frame keeps one shape either way.
        let empty = AgentConfig {
            disabled: false,
            desensitize: false,
            stack_frames: 12,
            skip_prefixes: Vec::new(),
            biz_jar_prefixes: Vec::new(),
        };
        assert_eq!(
            empty.body(),
            "{\"disabled\":false,\"desensitize\":false,\"stackFrames\":12,\"skipPrefixes\":[],\"bizJarPrefixes\":[]}"
        );
    }

    /// The Log page's four values, as the CONFIG body reads them.
    #[test]
    fn the_config_reads_the_log_page_settings() {
        let host = install();
        let _guard = guard();
        host.set_setting(LOG_DESENSITIZE_SETTING, "true");
        host.set_setting(LOG_STACK_MAX_FRAMES_SETTING, "40");
        host.set_setting(LOG_SKIP_PREFIXES_SETTING, "\"org.spring.\\njava.\\n\"");
        host.set_setting(LOG_BIZ_JAR_PREFIXES_SETTING, "\"com.acme.,com.other.\"");
        let config = AgentConfig::from_settings(false);
        assert!(config.desensitize, "log.desensitize");
        assert_eq!(config.stack_frames, 40, "log.stackMaxFrames");
        assert_eq!(
            config.skip_prefixes,
            vec!["org.spring.".to_string(), "java.".to_string()],
            "one per line, blanks dropped"
        );
        assert_eq!(
            config.biz_jar_prefixes,
            vec!["com.acme.".to_string(), "com.other.".to_string()],
            "a comma-separated line is the other way people write a list"
        );
        // Out of range is clamped to what the agent itself clamps to, so the
        // two sides cannot disagree about the frame count.
        host.set_setting(LOG_STACK_MAX_FRAMES_SETTING, "999");
        assert_eq!(AgentConfig::from_settings(false).stack_frames, 64);
        host.set_setting(LOG_STACK_MAX_FRAMES_SETTING, "1");
        assert_eq!(AgentConfig::from_settings(false).stack_frames, 12);
    }

    /// Pausing keeps the socket: the agent is told `disabled:true` on the same
    /// connection, and resuming is `disabled:false` on that connection — no
    /// dial, no wait, no ladder.
    #[test]
    fn a_pause_keeps_the_socket_and_resume_reuses_it() {
        let host = install();
        let _guard = guard();
        retry::reset_for_tests();
        capture_was_wanted();
        connect(&project(&host), &test_url(17890)).expect("connect");
        let sockets = host.websockets().len();
        assert_eq!(sockets, 1, "one socket to begin with");

        pause_capture().expect("pause");
        assert!(paused(), "the flag is set");
        assert!(
            Stats::current().connected,
            "the socket is still open — that is what makes this a pause"
        );
        let sent = host.websockets();
        let last = sent.last().expect("a socket").sent.last().expect("a frame");
        let text = String::from_utf8_lossy(last).to_string();
        let (cmd, body) = crate::capture::ws::decode_envelope(&text).expect("an envelope");
        assert_eq!(cmd, crate::capture::ws::CMD_CONFIG);
        assert!(
            body.contains("\"disabled\":true"),
            "the agent is told: {body}"
        );
        assert_eq!(host.websockets().len(), sockets, "pausing dialled again");

        resume_capture().expect("resume");
        assert!(!paused());
        assert_eq!(
            host.websockets().len(),
            sockets,
            "resuming dialled again instead of reusing the socket"
        );
        let sent = host.websockets();
        let last = sent.last().expect("a socket").sent.last().expect("a frame");
        let text = String::from_utf8_lossy(last).to_string();
        let (cmd, body) = crate::capture::ws::decode_envelope(&text).expect("an envelope");
        assert_eq!(cmd, crate::capture::ws::CMD_CONFIG);
        assert!(
            body.contains("\"disabled\":false"),
            "the agent is told to go on: {body}"
        );
        assert!(
            host.timers().is_empty(),
            "resuming armed the retry ladder: {:?}",
            host.timers()
        );
    }

    /// While paused nothing reaches the panel, but the heartbeat still lands:
    /// a paused capture must not look like a dead agent.
    #[test]
    fn a_paused_capture_drops_events_but_keeps_the_heartbeat() {
        let host = install();
        let _guard = guard();
        retry::reset_for_tests();
        capture_was_wanted();
        let socket = connect(&project(&host), &test_url(17890)).expect("connect");
        pause_capture().expect("pause");

        // A statement and a heartbeat arrive on the open socket.
        host.push_websocket_message(
            socket,
            crate::capture::ws::encode_envelope(
                crate::capture::ws::CMD_EVENT,
                "{\"sql\":\"select * from paused\",\"ts\":1,\"dn\":1}",
            )
            .as_bytes(),
        )
        .expect("push");
        host.push_websocket_message(
            socket,
            crate::capture::ws::encode_envelope(
                crate::capture::ws::CMD_HEARTBEAT,
                "{\"woven\":11,\"gate\":0}",
            )
            .as_bytes(),
        )
        .expect("push");
        let report = poll(2_000).expect("the drain answers");
        assert_eq!(
            report.appended, 0,
            "a paused capture put rows in the panel: {}",
            report.appended
        );
        let health = agent_health().expect("the heartbeat still updates the health");
        assert_eq!(health.woven, 11, "a paused capture lost its heartbeat");

        // And the rows are gone for good: resuming does not replay them.
        resume_capture().expect("resume");
        let report = poll(3_000).expect("the drain answers");
        assert_eq!(report.appended, 0, "the discarded rows came back");

        // A statement after the resume does reach the panel again.
        host.push_websocket_message(
            socket,
            crate::capture::ws::encode_envelope(
                crate::capture::ws::CMD_EVENT,
                "{\"sql\":\"select * from resumed\",\"ts\":2,\"dn\":1}",
            )
            .as_bytes(),
        )
        .expect("push");
        let report = poll(4_000).expect("the drain answers");
        assert!(report.appended > 0, "resuming did not put the rows back");
    }

    /// A stop ends a pause, and a new socket is never a paused one: otherwise a
    /// session that died while paused would leave this side discarding events
    /// the agent is producing.
    #[test]
    fn a_stop_and_a_new_socket_both_clear_the_pause() {
        let host = install();
        let _guard = guard();
        retry::reset_for_tests();
        capture_was_wanted();
        connect(&project(&host), &test_url(17890)).expect("connect");
        pause_capture().expect("pause");
        assert!(paused());
        let _ = disconnect(&key(&host));
        assert!(!paused(), "a stop left the pause behind");

        connect(&project(&host), &test_url(17890)).expect("connect");
        pause_capture().expect("pause");
        assert!(paused());
        // A second connect (the first one is still open, so this is refused,
        // but the socket that answers is never paused).
        let _ = disconnect(&key(&host));
        connect(&project(&host), &test_url(17890)).expect("connect");
        assert!(!paused(), "a new socket inherited the pause");
    }

    // -- giving up on the target application (D-04) -------------------------

    /// The defect: the ladder was "10 s forever". A user who never starts the
    /// target application got 「正在重连」 for the rest of the session, which
    /// reads exactly like the first two seconds of a start that is about to
    /// work. Past the budget the wait goes (so nothing dials again) and the
    /// give-up is recorded, so the panel can say 「已放弃」 instead.
    #[test]
    fn the_reconnect_ladder_gives_up_after_its_budget() {
        let host = install();
        let _guard = guard();
        retry::reset_for_tests();
        capture_was_wanted();
        let key = key(&host);
        let error = BridgeError::NotConnected;

        // Inside the budget: the behaviour is exactly what it was — one wait,
        // one more attempt, the beat still armed, no give-up recorded.
        for round in 1..=crate::capture::ws::GIVE_UP_AFTER_ROUNDS {
            let waiting = mark_waiting(&key, 17890, 17890, Vec::new(), false, false, &error);
            assert_eq!(waiting.attempts, round, "round {round}");
            assert!(waiting_in(&key).is_some(), "gave up on round {round}");
            assert_eq!(given_up(), None, "gave up on round {round}");
            assert!(
                host.timers().contains_key(retry::TIMER_ID),
                "round {round} left the ladder unarmed"
            );
        }

        // The round that spends the last of the budget.
        let last = mark_waiting(&key, 17890, 17890, Vec::new(), false, false, &error);
        assert_eq!(last.attempts, crate::capture::ws::GIVE_UP_AFTER_ROUNDS + 1);
        assert!(
            waiting_in(&key).is_none(),
            "the wait survived the give-up, so the ladder keeps dialling"
        );
        assert!(
            host.timers().is_empty(),
            "the give-up left a beat armed: {:?}",
            host.timers()
        );
        let given = given_up().expect("the give-up is not recorded");
        assert_eq!(given.rounds, crate::capture::ws::GIVE_UP_AFTER_ROUNDS + 1);
        assert_eq!(given.message_key, crate::capture::ws::KEY_GIVE_UP);
        let output = host
            .output()
            .get(crate::commands::common::CHANNEL)
            .cloned()
            .unwrap_or_default();
        assert!(
            output.contains(crate::capture::ws::KEY_GIVE_UP),
            "the Output does not say the chain gave up: {output:?}"
        );
    }

    /// A give-up is about one episode. A fresh click starts a new one: the
    /// budget starts over and the recorded give-up is forgotten, so
    /// 「重新开始捕获」 really does dial again.
    #[test]
    fn a_fresh_click_starts_a_new_reconnect_budget() {
        let host = install();
        let _guard = guard();
        retry::reset_for_tests();
        capture_was_wanted();
        let key = key(&host);
        let error = BridgeError::NotConnected;
        for _ in 0..=crate::capture::ws::GIVE_UP_AFTER_ROUNDS {
            mark_waiting(&key, 17890, 17890, Vec::new(), false, false, &error);
        }
        assert!(given_up().is_some(), "the budget was not spent");

        mark_connecting(&key, 17890);
        assert_eq!(given_up(), None, "the click inherited the give-up");
        // And the ladder really has its budget back: the next full budget of
        // rounds still does not give up.
        for round in 1..=crate::capture::ws::GIVE_UP_AFTER_ROUNDS {
            let _ = mark_waiting(&key, 17890, 17890, Vec::new(), false, false, &error);
            assert!(waiting_in(&key).is_some(), "round {round} gave up early");
        }
    }

    /// A live socket spends the budget too: a session that comes back and dies
    /// again is a new episode, not round 33 of the old one.
    #[test]
    fn a_live_socket_resets_the_reconnect_budget() {
        let host = install();
        let _guard = guard();
        retry::reset_for_tests();
        capture_was_wanted();
        let key = key(&host);
        let error = BridgeError::NotConnected;
        for _ in 0..(crate::capture::ws::GIVE_UP_AFTER_ROUNDS / 2) {
            mark_waiting(&key, 17890, 17890, Vec::new(), false, false, &error);
        }
        connect(&project(&host), &test_url(17890)).expect("connect");
        // The dial that worked reset the budget: a whole budget of fresh
        // rounds is available again.
        for round in 1..=crate::capture::ws::GIVE_UP_AFTER_ROUNDS {
            let _ = mark_waiting(&key, 17890, 17890, Vec::new(), false, false, &error);
            assert!(
                waiting_in(&key).is_some(),
                "round {round} gave up on a budget that was reset"
            );
        }
    }

    /// No session at all is not a death: a poll that finds nothing must not
    /// invent a wait (and must not arm anything).
    #[test]
    fn a_poll_with_no_session_records_nothing() {
        let host = install();
        let _guard = guard();
        retry::reset_for_tests();
        capture_was_wanted();
        let error = poll_and_rewait(1_000).expect_err("nothing is open");
        assert_eq!(error, BridgeError::NotConnected);
        assert!(waiting_in(&key(&host)).is_none());
        assert!(host.timers().is_empty(), "{:?}", host.timers());
    }

    /// `poll` stays a pure drain — the re-arm's `verify_session` gate depends on
    /// it (`verify_session` is documented as "never records a wait"). If the
    /// side effect moved into `poll`, that gate would create the very wait it
    /// then refuses to act on, and a rebuilt view would recover 2 s late.
    #[test]
    fn the_plain_drain_records_no_wait_even_when_the_socket_is_gone() {
        let host = install();
        let _guard = guard();
        retry::reset_for_tests();
        capture_was_wanted();
        let socket = connect(&project(&host), &test_url(17890)).expect("connect");
        kill_the_agent(&host, socket);

        assert!(!verify_session(), "a dead socket does not answer");
        assert!(
            waiting_in(&key(&host)).is_none(),
            "the probe recorded a wait: the re-arm's gates would fight each other"
        );
        assert!(host.timers().is_empty(), "{:?}", host.timers());
    }

    // -- agent pid (P17) ---------------------------------------------------

    /// The hello the agent sends on attach, in the exact envelope shape.
    fn hello_frame(pid: u32) -> Vec<u8> {
        crate::capture::ws::encode_envelope(
            crate::capture::ws::CMD_HELLO,
            &format!("{{\"pid\":{pid}}}"),
        )
        .into_bytes()
    }

    #[test]
    fn the_hello_pid_reaches_the_stats_and_dies_with_the_session() {
        let host = install();
        let _guard = guard();
        let socket = connect(&project(&host), &test_url(17896)).expect("connect");
        // Before the hello there is no pid to show — and no placeholder either.
        assert_eq!(agent_pid(), None);
        assert_eq!(Stats::current().agent_pid, None);

        host.push_websocket_message(socket, &hello_frame(4242))
            .unwrap();
        let report = poll_inner(1_000, &mut |_| {}).expect("poll");
        assert_eq!(report.agent_pid, Some(4242));
        assert_eq!(agent_pid(), Some(4242));
        assert_eq!(Stats::current().agent_pid, Some(4242));

        // A pid belongs to one socket: stopping capture drops it, and the stats
        // `capture-stop` prints do not claim a process is still attached.
        let closed = disconnect(&key(&host)).expect("disconnect");
        assert_eq!(closed.agent_pid, None);
        assert_eq!(agent_pid(), None);
        assert_eq!(Stats::current().agent_pid, None);
    }

    #[test]
    fn a_reconnect_starts_without_the_previous_pid() {
        let host = install();
        let _guard = guard();
        let first = connect(&project(&host), &test_url(17897)).expect("connect");
        host.push_websocket_message(first, &hello_frame(111))
            .unwrap();
        poll_inner(1_000, &mut |_| {}).expect("poll");
        assert_eq!(agent_pid(), Some(111));
        disconnect(&key(&host)).expect("disconnect");

        // The second session has not said hello yet: the old pid must not leak
        // into it, or the panel would name a process that is already gone.
        let second = connect(&project(&host), &test_url(17898)).expect("connect");
        assert_eq!(agent_pid(), None);
        host.push_websocket_message(second, &hello_frame(222))
            .unwrap();
        let report = poll_inner(1_100, &mut |_| {}).expect("poll");
        assert_eq!(report.agent_pid, Some(222));
        assert_eq!(agent_pid(), Some(222));
    }

    #[test]
    fn a_hello_without_a_pid_leaves_the_status_silent() {
        let host = install();
        let _guard = guard();
        let socket = connect(&project(&host), &test_url(17899)).expect("connect");
        // An older agent's hello: a body with nothing usable in it.
        let frame = crate::capture::ws::encode_envelope(crate::capture::ws::CMD_HELLO, "{}");
        host.push_websocket_message(socket, frame.as_bytes())
            .unwrap();
        let report = poll_inner(1_000, &mut |_| {}).expect("poll");
        assert_eq!(report.agent_pid, None);
        assert_eq!(agent_pid(), None);
        // Still a control frame, not a bad one: the frame count includes it.
        assert_eq!(report.controls, 1);
        assert_eq!(report.bad_frames, 0);
        assert_eq!(Stats::current().frames, 1);
    }

    // -- the port window (lane capture-port-range) -------------------------
    //
    // Every case here is a *deferral* case: the agent is not on the port the
    // manifest pins, so "did the scan find it anyway" is the whole question. The
    // mock refuses `ws://` (production's scheme), hence the injected `url_of`.

    /// The window's shape is the contract with the agent's `PORT_WINDOW`: the
    /// agent binds the first free port of `[port, port+9]`, so the plugin's own
    /// window has to be the same ten ports, starting at the same number.
    #[test]
    fn the_window_is_ten_ports_from_the_resolved_port() {
        assert_eq!(PORT_SPAN, 10, "the agent's window is ten ports wide");
        assert_eq!(
            port_window(DEFAULT_PORT),
            (17890..=17899).collect::<Vec<u16>>(),
            "17890 is the manifest's port, so the window is 17890-17899"
        );
        assert_eq!(port_window_end(DEFAULT_PORT), 17899);
        assert_eq!(
            port_window(17891).first().copied(),
            Some(17891),
            "a user-set port starts its own window"
        );
        // A window that would run off the top of the u16 range stops instead of
        // wrapping to 0, which the agent refuses ("port must be 1-65535").
        assert_eq!(port_window(65532), vec![65532, 65533, 65534, 65535]);
        assert_eq!(port_window_end(65532), 65535);
    }

    /// The agent the host injects binds the manifest's **static** `port=`, which
    /// is [`DEFAULT_PORT`]. A user who moves `capture.port` to 17891 (17890 is a
    /// busy port on some machines) must still reach it — 2026-12-07 现场：面板
    /// 一直说「17891-17900 内没有服务」，agent 其实就在 17890 上听着。
    ///
    /// Since lane capture-budget-and-port-hints (B1) the pinned port is probed
    /// **first** and the setting's window after it: the field reading was
    /// `tried: [17891, …, 17900, 17890]`, i.e. nine probes spent before the port
    /// that answered. The user's window still wins the *order inside itself*.
    #[test]
    fn the_scan_falls_back_to_the_declared_agent_port() {
        let ports = probe_ports(17891);
        assert_eq!(
            ports.first().copied(),
            Some(DEFAULT_PORT),
            "the agent's own port is tried first"
        );
        assert_eq!(
            ports.get(1).copied(),
            Some(17891),
            "then the setting's window, in its own order"
        );
        assert_eq!(ports.last().copied(), Some(17900), "{ports:?}");
        assert_eq!(ports.len(), PORT_SPAN as usize + 1);

        // A window that already covers it adds nothing.
        assert_eq!(probe_ports(DEFAULT_PORT), port_window(DEFAULT_PORT));

        // Below the default: the pinned port still leads, its window follows.
        let below = probe_ports(17880);
        assert_eq!(below.first().copied(), Some(DEFAULT_PORT));
        assert_eq!(below.get(1).copied(), Some(17880));
        assert_eq!(below.last().copied(), Some(17889));
        assert_eq!(below.len(), PORT_SPAN as usize + 1);
    }

    /// The reported case: 17890 is taken by something that is not our agent, the
    /// agent is on 17891. The scan has to find it and remember where it started.
    #[test]
    fn a_taken_primary_defers_to_the_next_free_port() {
        let host = install_shared();
        let _guard = guard();
        // The agent that answers on 17891 says `HELLO`, as the real one does.
        the_mock_agent_says_hello(&host, Some(4242));
        only_these_ports_answer(&host, &[17891]);

        let scan = dial_scanning(
            &project(&host),
            DEFAULT_PORT,
            DEFAULT_PORT,
            test_url,
            || Gate::Open,
        );
        match scan {
            Scan::Connected { port, tried, .. } => {
                assert_eq!(port, 17891, "the agent's port, not the pinned one");
                assert_eq!(tried, vec![17890], "the taken port is recorded as tried");
            }
            other => panic!("expected a deferred connection, got {other:?}"),
        }
        let stats = Stats::current();
        assert_eq!(stats.port, Some(17891));
        assert_eq!(
            stats.port_first,
            Some(DEFAULT_PORT),
            "the window's start is what the panel compares against"
        );
        assert!(stats.connected);
    }

    /// "Something answers" is not "our agent answers": the probe only proves a
    /// listener, the dial decides. A refused dial moves the scan on instead of
    /// ending it — the `motty.exe` case, where the squatter may well speak HTTP.
    #[test]
    fn a_foreign_listener_is_skipped_instead_of_reported() {
        let host = install_shared();
        let _guard = guard();
        the_mock_agent_says_hello(&host, Some(4242));
        only_these_ports_answer(&host, &[17890, 17891]);

        let scan = dial_scanning(
            &project(&host),
            DEFAULT_PORT,
            DEFAULT_PORT,
            |port| {
                if port == DEFAULT_PORT {
                    // Production's scheme: the mock refuses it, i.e. a dial that
                    // reached a listener which is not this plugin's agent.
                    capture_url(port)
                } else {
                    test_url(port)
                }
            },
            || Gate::Open,
        );
        match scan {
            Scan::Connected { port, tried, .. } => {
                assert_eq!(port, 17891);
                assert_eq!(
                    tried,
                    vec![17890],
                    "the foreign listener was tried, then skipped"
                );
            }
            other => panic!("expected the scan to move on, got {other:?}"),
        }
    }

    // -- the identity gate (lane agent-hello-gate) --------------------------

    /// The real-agent half: the socket that says `HELLO` **is** this plugin's
    /// agent, and the scan reports it on the port it asked for — `tried` empty
    /// means no candidate was skipped, which is what a false "not ours" would
    /// break.
    #[test]
    fn an_agent_that_says_hello_is_connected_on_the_first_candidate() {
        let host = install_shared();
        let _guard = guard();
        the_mock_agent_says_hello(&host, Some(4242));
        only_these_ports_answer(&host, &[DEFAULT_PORT]);

        match dial_scanning(
            &project(&host),
            DEFAULT_PORT,
            DEFAULT_PORT,
            test_url,
            || Gate::Open,
        ) {
            Scan::Connected { port, tried, .. } => {
                assert_eq!(port, DEFAULT_PORT, "the agent is on the pinned port");
                assert!(tried.is_empty(), "nothing was skipped: {tried:?}");
            }
            other => panic!("expected the agent to be found, got {other:?}"),
        }
        // The handshake's own frames belong to the session: the gate counts them
        // and reads the identity straight through, so the panel can name the
        // process without waiting for its next tick.
        let stats = Stats::current();
        assert!(stats.connected);
        assert_eq!(stats.agent_pid, Some(4242), "the hello's pid survived");
        assert_eq!(stats.frames, 1, "the hello is one frame, counted not lost");
    }

    /// The false connection this lane exists for: a service that serves WebSocket
    /// on `/mpsv` **upgrades** and then never says a word. Before the gate the
    /// scan called that "connected" and the panel sat on a socket that would never
    /// carry a row; now the port joins `answered` (something *was* there) and the
    /// scan walks on to the port that really answers as the agent.
    #[test]
    fn a_peer_that_upgrades_but_never_says_hello_is_answered_and_skipped() {
        let host = install_shared();
        let _guard = guard();
        // The agent is on 17891. The socket on 17890 completes the upgrade (the
        // mock accepts any `wss://127.0.0.1` dial) and stays silent.
        the_mock_agent_says_hello_on(&host, &[17891], Some(4242));
        only_these_ports_answer(&host, &[DEFAULT_PORT, 17891]);

        match dial_scanning(
            &project(&host),
            DEFAULT_PORT,
            DEFAULT_PORT,
            test_url,
            || Gate::Open,
        ) {
            Scan::Connected { port, tried, .. } => {
                assert_eq!(port, 17891, "the port that said hello");
                assert_eq!(tried, vec![DEFAULT_PORT], "the silent peer was left behind");
            }
            other => panic!("expected the scan to move on to the agent, got {other:?}"),
        }
        // The false peer's socket was closed and taken out of the slot: the
        // session that is open now is the one on 17891, with its own pid.
        let stats = Stats::current();
        assert_eq!(stats.port, Some(17891));
        assert_eq!(stats.port_first, Some(DEFAULT_PORT));
        assert_eq!(stats.agent_pid, Some(4242));
        // One socket per dial, and the false one is gone: the mock closed the
        // first socket for us (see `discard_session`), so it cannot be read from.
        let sockets = host.websockets();
        assert!(
            sockets.first().is_some_and(|socket| socket.closed),
            "the silent peer's socket must be closed, not abandoned: {sockets:?}"
        );
    }

    /// A window in which **everything** upgrades and nothing says hello: the
    /// round has to end in `Exhausted` with `answered` full, and the reason has to
    /// read "there is something there, it is not ours" — which is the opposite
    /// reading of a free window ("nothing is listening yet", `answered` empty).
    /// If those two collapsed into one sentence the user would be told to start an
    /// application that is already up.
    #[test]
    fn a_window_of_false_peers_is_reported_as_answered_not_as_empty() {
        let host = install_shared();
        let _guard = guard();
        // No `HELLO` anywhere: every port upgrades, none is the agent.
        only_these_ports_answer(&host, &probe_ports(DEFAULT_PORT));

        let scan = dial_scanning(
            &project(&host),
            DEFAULT_PORT,
            DEFAULT_PORT,
            test_url,
            || Gate::Open,
        );
        let taken = match scan {
            Scan::Exhausted {
                tried,
                answered,
                last,
            } => {
                assert_eq!(
                    answered,
                    probe_ports(DEFAULT_PORT),
                    "every port answered the upgrade, none said hello"
                );
                assert_eq!(tried, probe_ports(DEFAULT_PORT));
                assert_eq!(
                    last.message_key(),
                    KEY_NOT_OUR_AGENT,
                    "the reason names the false peer: {}",
                    last.detail()
                );
                assert!(
                    last.detail().contains("127.0.0.1:17899"),
                    "and it names the last candidate: {}",
                    last.detail()
                );
                assert!(
                    crate::i18n::t(KEY_NOT_OUR_AGENT).contains("not this plugin's"),
                    "the sentence says the listener is not ours"
                );
                assert!(!Stats::current().connected, "nothing was connected");
                true
            }
            other => panic!("expected the window to be exhausted, got {other:?}"),
        };
        assert!(taken);

        // The other reading of the same empty result: a window where nothing
        // answers at all. Different key, different sentence, and no `answered`.
        only_these_ports_answer(&host, &[]);
        match dial_scanning(
            &project(&host),
            DEFAULT_PORT,
            DEFAULT_PORT,
            test_url,
            || Gate::Open,
        ) {
            Scan::Exhausted { answered, last, .. } => {
                assert!(answered.is_empty(), "{answered:?}");
                assert_eq!(last.message_key(), crate::capture::ws::KEY_HOST);
                assert_ne!(
                    crate::i18n::t(last.message_key()),
                    crate::i18n::t(KEY_NOT_OUR_AGENT),
                    "the two readings must not share a sentence"
                );
            }
            other => panic!("expected the free window to be exhausted, got {other:?}"),
        }
    }

    /// H7 guard: the three peers a user can actually meet must land in three
    /// different buckets, with three different status keys and sentences.
    /// The defect was the middle case: one silent WebSocket on the first port,
    /// nine free ports after it, and the bar said the whole window was taken
    /// while no `capture.not_our_agent` ever reached the Output.
    #[test]
    fn three_peers_get_three_distinct_status_verdicts() {
        let host = install_shared();
        let _guard = guard();
        let wait_key = key(&host);

        // 1. The real agent: `HELLO` on 17891 wins immediately, no wait exists.
        the_mock_agent_says_hello(&host, Some(4242));
        only_these_ports_answer(&host, &[17891]);
        match dial_scanning(
            &project(&host),
            DEFAULT_PORT,
            DEFAULT_PORT,
            test_url,
            || Gate::Open,
        ) {
            Scan::Connected { port, tried, .. } => {
                assert_eq!(port, 17891);
                assert_eq!(tried, vec![17890], "the free pinned port is skipped");
            }
            other => panic!("expected a real-agent connection, got {other:?}"),
        }
        assert_eq!(KEY_CONNECTED, "capture.start.connected");
        assert_eq!(Stats::current().agent_pid, Some(4242));
        assert!(
            waiting_in(&wait_key).is_none(),
            "no wait for a connected agent"
        );
        let _ = disconnect(&wait_key);
        // Disarm the mock's `HELLO` reply: the next peer is a silent one.
        reset_for_tests();

        // 2. The reported case: 17891 upgrades and stays silent; 17892-17900
        // and 17890 refuse. The identity verdict must survive the later
        // "nothing answered" reasons and outrank the partial `answered` list.
        only_these_ports_answer(&host, &[17891]);
        let scan = dial_scanning(
            &project(&host),
            DEFAULT_PORT,
            DEFAULT_PORT,
            test_url,
            || Gate::Open,
        );
        let (tried, answered, last) = match scan {
            Scan::Exhausted {
                tried,
                answered,
                last,
            } => (tried, answered, last),
            other => panic!("expected the false peer to be skipped, got {other:?}"),
        };
        assert_eq!(answered, vec![17891], "only one port answered");
        assert_eq!(last.message_key(), KEY_NOT_OUR_AGENT);
        assert_eq!(last.port(), Some(17891));
        let all_taken = all_ports_taken(&tried, &answered);
        assert!(
            !all_taken,
            "one listener is not a taken window: {tried:?} / {answered:?}"
        );
        let foreign = mark_waiting(
            &wait_key,
            DEFAULT_PORT,
            DEFAULT_PORT,
            tried,
            true,
            all_taken,
            &last,
        );
        assert_eq!(foreign.last_key, KEY_NOT_OUR_AGENT);
        assert_eq!(foreign.reason_port, Some(17891));
        assert_eq!(foreign.status_key(), KEY_STATUS_NOT_OUR_AGENT);
        let status = crate::i18n::t(foreign.status_key());
        assert!(
            status.contains("not our capture agent") || status.contains("不是本插件"),
            "the bar says it is not ours: {status}"
        );
        assert!(
            !status.contains("全被占用") && !status.contains("all taken"),
            "and never claims a busy window: {status}"
        );
        assert!(!Stats::current().connected);
        clear_waiting(&wait_key);
        reset_for_tests();

        // 3. Nothing listening: same exhausted shape, different verdict and a
        // different sentence. No port was dialled, so there is no false peer.
        only_these_ports_answer(&host, &[]);
        let scan = dial_scanning(
            &project(&host),
            DEFAULT_PORT,
            DEFAULT_PORT,
            test_url,
            || Gate::Open,
        );
        let (tried, answered, last) = match scan {
            Scan::Exhausted {
                tried,
                answered,
                last,
            } => (tried, answered, last),
            other => panic!("expected a free window, got {other:?}"),
        };
        assert!(answered.is_empty());
        assert_eq!(last.message_key(), crate::capture::ws::KEY_HOST);
        assert_ne!(last.message_key(), KEY_NOT_OUR_AGENT);
        let all_taken = all_ports_taken(&tried, &answered);
        let idle = mark_waiting(
            &wait_key,
            DEFAULT_PORT,
            DEFAULT_PORT,
            tried,
            true,
            all_taken,
            &last,
        );
        assert_eq!(idle.reason_port, None);
        assert_eq!(idle.status_key(), KEY_STATUS_WINDOW_IDLE);
        // `i18n::t` resolves locale from the host; tests may see either language.
        let idle_text = crate::i18n::t(idle.status_key());
        assert!(
            idle_text.contains("没有服务在监听") || idle_text.contains("Nothing listening"),
            "unexpected idle status text: {idle_text}"
        );
        assert_ne!(idle.status_key(), foreign.status_key());
    }

    /// The budget is the line the host kills a plugin over, so the gate must not
    /// spend it: a round that runs out of time mid-wait reports the ordinary pause
    /// (`Paused`, the next tick re-dials) instead of either connecting on an
    /// unproven socket or calling a possibly-real agent "not ours" and closing it.
    #[test]
    fn a_round_that_runs_out_of_time_mid_wait_pauses_without_a_verdict() {
        let host = install_shared();
        let _guard = guard();
        only_these_ports_answer(&host, &[DEFAULT_PORT]);

        // Both budget gates in front of the dial still say "go" (probe, then dial),
        // and the line is crossed while the gate is waiting — which is the one
        // place a wait can outlive the round.
        let mut asked = 0_u32;
        let scan = dial_scanning(
            &project(&host),
            DEFAULT_PORT,
            DEFAULT_PORT,
            test_url,
            || {
                asked += 1;
                if asked > 2 { Gate::Shut } else { Gate::Open }
            },
        );
        assert_eq!(
            scan,
            Scan::Paused {
                next: DEFAULT_PORT,
                tried: Vec::new(),
                last: None,
            },
            "an unproven socket is a pause, not a verdict"
        );
        assert!(!Stats::current().connected, "and the socket was taken down");
        assert!(
            host.websockets().iter().all(|socket| socket.closed),
            "an unproven socket must not be left open"
        );
    }

    /// Nothing in the window answers: the whole window is walked (ten probes), the
    /// last refusal is the recorded reason, and **no port is dialled** — a dial to
    /// a dead port would spend the host's whole 4.75 s handshake budget.
    #[test]
    fn a_window_that_answers_nothing_is_reported_whole_and_never_dialled() {
        let host = install();
        let _guard = guard();
        only_these_ports_answer(&host, &[]);

        let scan = dial_scanning(
            &project(&host),
            DEFAULT_PORT,
            DEFAULT_PORT,
            test_url,
            || Gate::Open,
        );
        match scan {
            Scan::Exhausted {
                tried,
                answered,
                last,
            } => {
                assert!(
                    answered.is_empty(),
                    "nothing listens on a free window: {answered:?}"
                );
                assert_eq!(tried, port_window(DEFAULT_PORT), "all ten, in order");
                assert!(
                    last.detail().contains("127.0.0.1:17899"),
                    "the reason names the last candidate: {}",
                    last.detail()
                );
            }
            other => panic!("expected the window to be exhausted, got {other:?}"),
        }
        assert_eq!(
            host.requests().len(),
            usize::from(PORT_SPAN),
            "one probe per candidate"
        );
        assert!(
            host.websockets().is_empty(),
            "a port that answered nothing must never be dialled"
        );
        assert!(!Stats::current().connected);
    }

    /// B1 (lane capture-budget-and-port-hints): the port the agent's manifest
    /// pins is probed **first**, then the setting's window.
    ///
    /// The field reading was `{"first": 17891, "last": 17900, "tried": [17891,
    /// …, 17900, 17890]}`: nine wasted probes before the port that answered.
    /// `capture.port` is a hint the plugin follows *after* the pinned port,
    /// because the agent binds `port=` from `[[contributes.javaAgents]] args`.
    #[test]
    fn the_default_port_is_probed_before_the_setting_window() {
        let host = install_shared();
        let _guard = guard();
        // The agent answers on the pinned port only, while the setting says +1.
        the_mock_agent_says_hello(&host, Some(4242));
        only_these_ports_answer(&host, &[DEFAULT_PORT]);

        let ports = probe_ports(DEFAULT_PORT + 1);
        assert_eq!(
            ports.first(),
            Some(&DEFAULT_PORT),
            "the pinned port is probed first: {ports:?}"
        );
        assert_eq!(
            ports.iter().filter(|port| **port == DEFAULT_PORT).count(),
            1,
            "and it is not probed twice: {ports:?}"
        );
        assert_eq!(
            ports.get(1),
            Some(&(DEFAULT_PORT + 1)),
            "the window follows it in its own order: {ports:?}"
        );
        assert_eq!(ports.len(), usize::from(PORT_SPAN) + 1);

        match dial_scanning(
            &project(&host),
            DEFAULT_PORT + 1,
            DEFAULT_PORT + 1,
            test_url,
            || Gate::Open,
        ) {
            Scan::Connected { port, tried, .. } => {
                assert_eq!(port, DEFAULT_PORT, "the agent is on its pinned port");
                assert!(tried.is_empty(), "nothing was tried before it: {tried:?}");
            }
            other => panic!("expected the pinned port to answer, got {other:?}"),
        }
    }

    /// B2 (lane capture-budget-and-port-hints): the sentence that names the window
    /// names the fallback port too.
    ///
    /// With `capture.port = 17891` the window is 17891–17900 and the scan also
    /// tries 17890, so "nothing is listening in 17891–17900" describes a range the
    /// agent was never in.
    #[test]
    fn the_window_sentence_names_the_fallback_port() {
        let _host = install();
        let _guard = guard();

        let moved = mark_waiting(
            &WaitKey::of_root("/moved"),
            DEFAULT_PORT + 1,
            DEFAULT_PORT + 1,
            Vec::new(),
            true,
            false,
            &BridgeError::NotConnected,
        );
        assert_eq!(moved.fallback, Some(DEFAULT_PORT));
        let text = moved.range_text();
        assert!(
            text.contains(&DEFAULT_PORT.to_string()),
            "the fallback is named: {text}"
        );
        assert!(
            text.contains(&(DEFAULT_PORT + 1).to_string()),
            "and so is the window: {text}"
        );

        // The setting is the pinned port: nothing lies outside the window.
        let pinned = mark_waiting(
            &WaitKey::of_root("/pinned"),
            DEFAULT_PORT,
            DEFAULT_PORT,
            Vec::new(),
            true,
            false,
            &BridgeError::NotConnected,
        );
        assert_eq!(pinned.fallback, None);
        assert_eq!(
            pinned.range_text(),
            format!("{DEFAULT_PORT}–{}", port_window_end(DEFAULT_PORT)),
            "no fallback, so no extra number"
        );
    }

    /// The budget gate in front of the dial (lane capture-budget): a port that
    /// answers is not dialled once the chain has spent its time, and the state
    /// says where to resume — it does not lose the candidate.
    #[test]
    fn an_over_budget_scan_never_dials_and_keeps_its_candidate() {
        let host = install();
        let _guard = guard();
        only_these_ports_answer(&host, &[DEFAULT_PORT]);

        let scan = dial_scanning(
            &project(&host),
            DEFAULT_PORT,
            DEFAULT_PORT,
            test_url,
            || Gate::Shut,
        );
        assert_eq!(
            scan,
            Scan::Paused {
                next: DEFAULT_PORT,
                tried: Vec::new(),
                last: None,
            },
            "the round stopped in front of the dial, not after it"
        );
        assert!(
            host.websockets().is_empty(),
            "the gate is in front of the dial, so nothing was opened"
        );
        assert!(!Stats::current().connected);
    }

    /// The budget gate between candidates: the first probe always runs (it is what
    /// tells "nothing listening" from "grant missing"), and the scan then stops
    /// before beginning a second one.
    #[test]
    fn an_over_budget_scan_stops_between_candidates() {
        let host = install();
        let _guard = guard();
        only_these_ports_answer(&host, &[]);

        let scan = dial_scanning(
            &project(&host),
            DEFAULT_PORT,
            DEFAULT_PORT,
            test_url,
            || Gate::Shut,
        );
        assert_eq!(
            scan,
            Scan::Paused {
                next: 17891,
                tried: vec![17890],
                last: Some(nothing_listening(17890)),
            },
            "one probe, then the gate, and the next candidate is kept"
        );
        assert_eq!(host.requests().len(), 1, "exactly one probe");
    }

    /// A paused round resumes at the candidate it stopped on, and a round that
    /// walked the whole window starts over at the first port — the application may
    /// still be starting, so "exhausted" is a snapshot, not a verdict.
    #[test]
    fn a_retry_resumes_where_it_stopped_and_rescans_after_the_window() {
        let host = install();
        let _guard = guard();
        only_these_ports_answer(&host, &[]);

        mark_waiting(
            &key(&host),
            DEFAULT_PORT,
            17892,
            vec![17890, 17891],
            false,
            false,
            &nothing_listening(17891),
        );
        assert!(retry(&project(&host)).unwrap().is_some(), "still nothing");
        let after = waiting().expect("the wait is kept");
        assert_eq!(
            after.tried,
            (17892..=17899).collect::<Vec<u16>>(),
            "the tick picked the window up where the paused round stopped"
        );
        assert!(after.exhausted, "and it walked the rest of the window");
        assert_eq!(
            after.port, DEFAULT_PORT,
            "the following round starts over at the first port"
        );
        assert_eq!(after.attempts, 2, "the tick counts as one more round");
    }

    /// The tick can land on a neighbour too, and the session records where the
    /// window began — that is what the panel compares to say "port moved".
    #[test]
    fn a_retry_that_lands_on_a_neighbour_records_where_the_window_started() {
        let host = install_shared();
        let _guard = guard();
        the_mock_agent_says_hello(&host, Some(4242));
        only_these_ports_answer(&host, &[17893]);

        mark_waiting(
            &key(&host),
            DEFAULT_PORT,
            DEFAULT_PORT,
            Vec::new(),
            true,
            false,
            &nothing_listening(DEFAULT_PORT),
        );
        assert!(
            retry_with(&project(&host), test_url).unwrap().is_none(),
            "the tick found the agent and cleared the wait"
        );
        assert!(waiting().is_none());
        let stats = Stats::current();
        assert_eq!(stats.port, Some(17893));
        assert_eq!(stats.port_first, Some(DEFAULT_PORT));
    }

    /// The scan runs on a start and a retry — **not** on a poll. A session's port
    /// is the cached answer for as long as the session lives, which is what keeps
    /// the per-frame path free of probes.
    #[test]
    fn a_poll_never_probes_the_window() {
        let host = install();
        let _guard = guard();
        only_these_ports_answer(&host, &[DEFAULT_PORT]);
        connect(&project(&host), &test_url(DEFAULT_PORT)).expect("connect");
        let probes = host.requests().len();

        host.push_websocket_message(1, &frame("select 1")).unwrap();
        poll_inner(1_000, &mut |_| {}).expect("poll");
        assert_eq!(
            host.requests().len(),
            probes,
            "a drain of queued frames must not touch the port window"
        );
        assert_eq!(Stats::current().port, Some(DEFAULT_PORT));
    }

    // -- throttle state machine -------------------------------------------

    #[test]
    fn the_first_batch_refreshes_immediately() {
        let host = install();
        let _guard = guard();
        let socket = connect(&project(&host), &test_url(17893)).expect("connect");
        host.push_websocket_message(socket, &frame("select 1"))
            .unwrap();
        let report = poll_inner(10_000, &mut |_| {}).expect("poll");
        assert!(report.refresh);
    }

    #[test]
    fn a_burst_inside_the_window_does_not_refresh_again() {
        let host = install();
        let _guard = guard();
        let socket = connect(&project(&host), &test_url(17894)).expect("connect");
        host.push_websocket_message(socket, &frame("select 1"))
            .unwrap();
        assert!(poll_inner(10_000, &mut |_| {}).unwrap().refresh);
        host.push_websocket_message(socket, &frame("select 2"))
            .unwrap();
        assert!(!poll_inner(10_100, &mut |_| {}).unwrap().refresh);
        host.push_websocket_message(socket, &frame("select 3"))
            .unwrap();
        assert!(!poll_inner(10_249, &mut |_| {}).unwrap().refresh);
    }

    #[test]
    fn the_next_window_refreshes_with_the_merged_batch() {
        let host = install();
        let _guard = guard();
        let socket = connect(&project(&host), &test_url(17895)).expect("connect");
        host.push_websocket_message(socket, &frame("select 1"))
            .unwrap();
        assert!(poll_inner(10_000, &mut |_| {}).unwrap().refresh);
        host.push_websocket_message(socket, &frame("select 2"))
            .unwrap();
        assert!(!poll_inner(10_100, &mut |_| {}).unwrap().refresh);
        host.push_websocket_message(socket, &frame("select 3"))
            .unwrap();
        assert!(poll_inner(10_250, &mut |_| {}).unwrap().refresh);
    }

    #[test]
    fn polling_without_a_session_is_a_readable_error() {
        // The mock host is per-thread: without installing one here the first
        // host call panics with "no mock host" (it passed on Windows only by
        // reusing the thread a previous test had installed one on).
        let _host = install();
        let _guard = guard();
        assert_eq!(
            poll_inner(0, &mut |_| {}).unwrap_err(),
            BridgeError::NotConnected
        );
        assert_eq!(BridgeError::NotConnected.message_key(), KEY_NOT_CONNECTED);
    }

    fn frame(sql: &str) -> Vec<u8> {
        json!({
            "cmd": 1,
            "body": json!({"sql": sql, "ts": 1_700_000_000_000u64}).to_string(),
        })
        .to_string()
        .into_bytes()
    }

    #[test]
    fn parse_options_read_the_log_page_settings() {
        let host = install();
        host.set_setting("log.prefix", "\"SQL:\"");
        host.set_setting("log.paramPrefix", "\"ARGS:\"");
        host.set_setting("log.mixedPrefix", "false");
        host.set_setting("log.filterKeywords", "\"secret; tmp_\"");
        host.set_setting("log.timePrefix", "\"duration:\"");
        host.set_setting("log.hibernateEnabled", "false");
        host.set_setting("log.jdbcEnabled", "false");
        let opts = parse_options();
        assert_eq!(opts.sql_prefix, "SQL:");
        assert_eq!(opts.param_prefix, "ARGS:");
        assert!(!opts.mixed_prefix);
        assert_eq!(opts.filter_keywords, vec!["secret", "tmp_"]);
        assert_eq!(opts.time_prefix, "duration:");
        assert!(!opts.hibernate_enabled);
        assert!(!opts.jdbc_enabled);
    }

    // -- the waiting table: one entry per project (lane waiting-per-project) --

    /// Two projects waiting at once keep their own state: the second start must
    /// not overwrite the first one's port window or attempt count, which is what
    /// the single process-wide slot did.
    #[test]
    fn two_projects_keep_their_own_waiting_state() {
        let _host = install();
        let _guard = guard();
        let a = WaitKey::of_root("/projects/a");
        let b = WaitKey::of_root("/projects/b");

        mark_waiting(
            &a,
            DEFAULT_PORT,
            17892,
            vec![17890, 17891],
            false,
            false,
            &nothing_listening(17891),
        );
        let a_first = waiting_in(&a).expect("project A waits");
        assert_eq!(a_first.attempts, 1);

        // Project B starts waiting: A's record must be untouched.
        let b_first = mark_waiting(
            &b,
            DEFAULT_PORT,
            DEFAULT_PORT,
            Vec::new(),
            true,
            false,
            &nothing_listening(DEFAULT_PORT),
        );
        assert_eq!(b_first.attempts, 1, "B counts its own first round");

        let a_after = waiting_in(&a).expect("A still waits");
        assert_eq!(a_after.port, 17892, "B's round overwrote A's port");
        assert_eq!(a_after.attempts, 1, "B's round bumped A's attempts");
        assert_eq!(a_after.tried, vec![17890, 17891]);
        assert_eq!(
            waiting_in(&b).map(|waiting| waiting.port),
            Some(DEFAULT_PORT)
        );

        // And A's next round continues A's count, not B's.
        mark_waiting(
            &a,
            DEFAULT_PORT,
            DEFAULT_PORT,
            Vec::new(),
            true,
            false,
            &nothing_listening(DEFAULT_PORT),
        );
        assert_eq!(waiting_in(&a).map(|waiting| waiting.attempts), Some(2));
        assert_eq!(waiting_in(&b).map(|waiting| waiting.attempts), Some(1));
    }

    /// One project's stop forgets that project's wait and leaves the other one
    /// waiting — and, because a wait still exists, does not cancel the beat that
    /// is pacing it.
    #[test]
    fn clearing_one_project_leaves_the_other_waiting() {
        let _host = install();
        let _guard = guard();
        let a = WaitKey::of_root("/projects/a");
        let b = WaitKey::of_root("/projects/b");
        let refusal = nothing_listening(DEFAULT_PORT);
        mark_waiting(
            &a,
            DEFAULT_PORT,
            DEFAULT_PORT,
            Vec::new(),
            true,
            false,
            &refusal,
        );
        mark_waiting(
            &b,
            DEFAULT_PORT,
            DEFAULT_PORT,
            Vec::new(),
            true,
            false,
            &refusal,
        );
        assert!(any_waiting());

        clear_waiting(&b);
        assert!(waiting_in(&b).is_none(), "B's stop forgot B");
        assert!(waiting_in(&a).is_some(), "B's stop forgot A as well");
        assert_eq!(
            waiting_in(&a).map(|waiting| waiting.attempts),
            Some(1),
            "A's attempt count survived B's stop"
        );

        // The last one out still ends the ladder.
        clear_waiting(&a);
        assert!(!any_waiting());
    }

    /// `F:\a\b` and `f:/a/b/` are the same project, so they are the same key: a
    /// wait filed under one spelling is read back under the other.
    #[test]
    fn the_same_root_spelled_differently_is_one_key() {
        let _host = install();
        let _guard = guard();
        assert_eq!(normalize_root(r"F:\a\b"), "f:/a/b");
        assert_eq!(normalize_root("f:/a/b/"), "f:/a/b");
        assert_eq!(normalize_root("F:/A/B"), "f:/a/b");
        assert_eq!(normalize_root(r" F:\a\b\ "), "f:/a/b");
        // A Unix root is case-sensitive: folding it would merge two projects.
        assert_eq!(normalize_root("/home/Me/repo/"), "/home/Me/repo");
        // A bare root must not collapse into the sentinel.
        assert_eq!(normalize_root("/"), "/");
        assert_eq!(normalize_root("   "), "");

        let written = WaitKey::of_root(r"F:\a\b");
        mark_waiting(
            &written,
            DEFAULT_PORT,
            DEFAULT_PORT,
            Vec::new(),
            true,
            false,
            &nothing_listening(DEFAULT_PORT),
        );
        let read = WaitKey::of_root("f:/a/b/");
        assert_eq!(read, written, "the two spellings are one key");
        let seen = waiting_in(&read).expect("the wait is read back under the other spelling");
        assert_eq!(seen.attempts, 1);
        // And a second round through the *other* spelling bumps the same entry.
        mark_waiting(
            &read,
            DEFAULT_PORT,
            DEFAULT_PORT,
            Vec::new(),
            true,
            false,
            &nothing_listening(DEFAULT_PORT),
        );
        assert_eq!(
            waiting_in(&written).map(|waiting| waiting.attempts),
            Some(2),
            "the second spelling started a second entry"
        );
    }

    /// A project whose root cannot be read degrades to the sentinel on **both**
    /// sides, so nothing is filed under (or read from) another project's entry.
    #[test]
    fn a_project_without_a_readable_root_falls_back_to_the_sentinel() {
        // No `project.read`: `Project::root()` is refused.
        let host = MockHost::install().with_capabilities(&["events"]);
        let _guard = guard();
        let project = project(&host);
        assert_eq!(WaitKey::of_project(&project), WaitKey::NONE);

        let real = WaitKey::of_root("/projects/a");
        mark_waiting(
            &real,
            DEFAULT_PORT,
            DEFAULT_PORT,
            Vec::new(),
            true,
            false,
            &nothing_listening(DEFAULT_PORT),
        );
        mark_waiting(
            &WaitKey::NONE,
            DEFAULT_PORT,
            17891,
            Vec::new(),
            false,
            false,
            &nothing_listening(DEFAULT_PORT),
        );
        assert_eq!(
            waiting_in(&real).map(|waiting| waiting.port),
            Some(DEFAULT_PORT),
            "the sentinel write reached a real project's entry"
        );
        assert_eq!(
            waiting_in(&WaitKey::NONE).map(|waiting| waiting.port),
            Some(17891)
        );
        // Clearing the sentinel leaves the real project alone.
        clear_waiting(&WaitKey::NONE);
        assert!(waiting_in(&real).is_some());
    }

    /// The host reports a closed project, and its wait entry goes with it — the
    /// cleanup that keeps the table from holding projects the host has forgotten.
    #[test]
    fn closing_a_project_forgets_its_wait() {
        let _host = install();
        let _guard = guard();
        let a = WaitKey::of_root("/projects/a");
        let b = WaitKey::of_root("/projects/b");
        let refusal = nothing_listening(DEFAULT_PORT);
        mark_waiting(
            &a,
            DEFAULT_PORT,
            DEFAULT_PORT,
            Vec::new(),
            true,
            false,
            &refusal,
        );
        mark_waiting(
            &b,
            DEFAULT_PORT,
            DEFAULT_PORT,
            Vec::new(),
            true,
            false,
            &refusal,
        );

        assert!(on_project_closed("/projects/a"), "the entry was there");
        assert!(waiting_in(&a).is_none(), "the closed project's wait stayed");
        assert!(waiting_in(&b).is_some(), "closing A forgot B");
        // A project that was not waiting is not news.
        assert!(!on_project_closed("/projects/c"));
    }

    /// The table is bounded: a host that never delivers `project-closed` must not
    /// let it grow one entry per project the user ever started capture in.
    #[test]
    fn the_waiting_table_is_bounded() {
        let _host = install();
        let _guard = guard();
        let refusal = nothing_listening(DEFAULT_PORT);
        let total = MAX_WAITED_PROJECTS + 2;
        for index in 0..total {
            let key = WaitKey::of_root(&format!("/projects/{index}"));
            mark_waiting(
                &key,
                DEFAULT_PORT,
                DEFAULT_PORT,
                Vec::new(),
                true,
                false,
                &refusal,
            );
        }
        let kept = waits_slot().by_key.len();
        assert!(
            kept <= MAX_WAITED_PROJECTS,
            "{kept} entries kept, the bound is {MAX_WAITED_PROJECTS}"
        );
        // The newest entry is always the one that was just written.
        let newest = WaitKey::of_root(&format!("/projects/{}", total - 1));
        assert!(waiting_in(&newest).is_some(), "the newest wait was evicted");
    }
}
