//! Zero-configuration capture from the Run console (`run-output`, API 1.21).
//!
//! The two older capture paths both need the user to set something up: the log
//! file has to be exported (`logback` appender, then a path in Settings) and the
//! Java agent has to be granted `java.agent` and attached. `run-output` needs
//! nothing: the host already reads every run configuration's console, and once
//! the plugin subscribes and holds `run.output` it forwards that text.
//!
//! What the host really does (read from `v0.1.58-nightly.20261205`,
//! `crates/ide-host/src/plugins/execution.rs` and `crates/ide-host/src/ops/run.rs`):
//!
//! - [`wrap_run_output`] wraps the console sink inside `run_start`, which is the
//!   **single entry point for every run**, so a configuration the user launched
//!   themselves is covered too. It is gated on `plugin_host()` being present and
//!   `project.require_trust()` succeeding — an untrusted project simply gets no
//!   handle, with no error and no event, which is why "untrusted" has no
//!   observable state here (see [`State`]).
//! - Nothing is buffered at all unless a plugin subscribed: `has_run_output_subscribers`
//!   short-circuits to the untouched sink. So a denied `run.output` grant costs
//!   nothing, and no event is ever posted (`wants` checks the grant).
//! - A chunk is clipped to [`MAX_CHUNK_BYTES`] (16 KiB) by **truncation**, not by
//!   splitting: a single chunk larger than that loses its tail. The host does not
//!   tell us it did, so this module cannot report the loss; it only documents it.
//!
//! Chunks are arbitrary slices of the stream, not lines, so [`Reassembler`] puts
//! the lines back together before the existing log parser sees them: the panel
//! parser is line-oriented (`Preparing:` / `Parameters:`), and
//! `log_panel::append_text` inserts its own `\n` when the buffer does not end
//! with one — feeding a half line would split one statement into two rows.
//!
//! Only `stdout` and `stderr` reach the parser ([`Stream::is_application_output`]):
//! `system` is the host's own console chrome ("Process finished with exit code
//! 0"), and the Debug path passes the DAP category through, where `console` is
//! the debugger's own text and `telemetry` is protocol noise.

use std::collections::BTreeMap;
use std::sync::{Mutex, MutexGuard, OnceLock};

use openidea_plugin::host;
use openidea_plugin::{Context, Error, Event, EventKind, LogLevel};

use crate::capture::bridge::WaitKey;
use crate::capture::refresh::{RefreshAction, RefreshPolicy, RefreshState};
use crate::commands::common;
use crate::subscription::Retry;
use crate::views::log_panel;

/// The `Event::Other` kind the host delivers.
pub const EVENT_KIND: &str = "run-output";
/// The capability that makes the subscription legal and the events flow.
pub const CAPABILITY: &str = "run.output";

/// Message keys the panel and the Output tab render (T4-2 style).
pub const KEY_DENIED: &str = "capture.run.denied";
pub const KEY_FAILED: &str = "capture.run.failed";
pub const KEY_WAITING: &str = "capture.run.waiting";
pub const KEY_RECEIVING: &str = "capture.run.receiving";
/// Lane capture-auto-on-run: without this grant there is no run signal, so
/// 「工程运行时自动开始监听」 degrades to waiting for the application — said out
/// loud instead of leaving an unexplained wait.
pub const KEY_NO_RUN_SIGNAL: &str = "capture.run.no_run_signal";
/// Lane capture-auto-on-run: the console source follows the capture button, so a
/// stop stops its rows too.
pub const KEY_GATED: &str = "capture.run.gated";

/// Largest chunk the host forwards, after clipping (`MAX_RUN_OUTPUT_CHUNK_BYTES`).
///
/// Used to size the reassembly bound, not to reject anything: the host has
/// already truncated by the time we see the text.
pub const MAX_CHUNK_BYTES: usize = 16 * 1024;

/// Longest single line we hold waiting for its `\n`.
///
/// A statement may legitimately span chunks, so the pending tail is kept rather
/// than dropped; but a producer that never emits a newline must not grow it
/// without bound, so past this the tail is flushed as one line.
pub const MAX_PENDING_LINE: usize = 256 * 1024;

/// Run/stream pairs whose pending tail is tracked at once.
///
/// Two windows can each run several configurations; past this the smallest key
/// is dropped (deterministic, not LRU), which loses at most one half line.
pub const MAX_TRACKED_STREAMS: usize = 16;

/// Which console a chunk came from.
///
/// The host sends `stdout` / `stderr` / `system` for a run
/// (`OutputChunk` in `crates/ide-run`), and the Debug path forwards the DAP
/// category (`stdout`, `stderr`, `console`, `telemetry`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Stream {
    Stdout,
    Stderr,
    /// The host's own console line (start banner, exit code): not the app's.
    System,
    /// The debugger's own text (DAP `console`).
    Console,
    /// DAP `telemetry`, which is protocol noise.
    Telemetry,
    /// A category this build does not know: counted, never parsed.
    Other,
}

impl Default for Stream {
    /// An event with no `stream` field is one this build cannot classify, which
    /// is exactly what [`Stream::Other`] means.
    fn default() -> Self {
        Self::Other
    }
}

impl Stream {
    /// Reads the `stream` field; an unknown value becomes [`Stream::Other`]
    /// rather than an error, because a newer host may add one.
    pub fn parse(raw: &str) -> Self {
        match raw {
            "stdout" => Self::Stdout,
            "stderr" => Self::Stderr,
            "system" => Self::System,
            "console" => Self::Console,
            "telemetry" => Self::Telemetry,
            _ => Self::Other,
        }
    }

    /// The token the panel reports.
    pub fn token(self) -> &'static str {
        match self {
            Self::Stdout => "stdout",
            Self::Stderr => "stderr",
            Self::System => "system",
            Self::Console => "console",
            Self::Telemetry => "telemetry",
            Self::Other => "other",
        }
    }

    /// Whether this stream carries the application's own output.
    ///
    /// Only these two reach the log parser. `system` is the host talking about
    /// the process, and `console` / `telemetry` are the debugger's own text;
    /// parsing them would invent rows out of chrome.
    pub fn is_application_output(self) -> bool {
        matches!(self, Self::Stdout | Self::Stderr)
    }
}

/// One `run-output` event, as `{runId, configId, stream, text}`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RunOutputEvent {
    /// `run-<id>` for a run, `debug-<id>` for a debug session.
    pub run_id: String,
    /// The configuration that produced it; `None` for a debug session.
    pub config_id: Option<String>,
    pub stream: Stream,
    pub text: String,
}

/// The wire shape; kept separate so [`Stream`] does not need serde.
#[derive(serde::Deserialize)]
struct Wire {
    #[serde(rename = "runId")]
    run_id: Option<String>,
    #[serde(rename = "configId")]
    config_id: Option<String>,
    stream: Option<String>,
    text: Option<String>,
}

impl RunOutputEvent {
    /// Parses the event body. A body that is not this event's JSON is `None`,
    /// never a panic: the same `Other` channel carries every other kind too.
    pub fn parse(data: &str) -> Option<Self> {
        let wire: Wire = serde_json::from_str(data).ok()?;
        Some(Self {
            run_id: wire.run_id.unwrap_or_default(),
            config_id: wire.config_id,
            stream: Stream::parse(wire.stream.as_deref().unwrap_or_default()),
            text: wire.text.unwrap_or_default(),
        })
    }
}

/// Completed lines ready for the panel, plus what had to be given up.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Feed {
    /// Whole lines, each terminated by `\n` (a `\r\n` was stripped).
    pub lines: String,
    /// A single line passed [`MAX_PENDING_LINE`] and was flushed unterminated.
    pub flushed_long_line: bool,
}

/// Puts chunk slices back into lines, per run and per stream.
///
/// Keyed per stream so a half `stderr` line cannot be glued to a `stdout` one.
#[derive(Debug, Default)]
pub struct Reassembler {
    pending: BTreeMap<(String, Stream), String>,
}

impl Reassembler {
    pub fn new() -> Self {
        Self::default()
    }

    /// Number of half lines currently held (tests and the panel read it).
    pub fn tracked(&self) -> usize {
        self.pending.len()
    }

    /// The bytes held for one run's stream, if any.
    pub fn pending_for(&self, run_id: &str, stream: Stream) -> Option<&str> {
        self.pending
            .get(&(run_id.to_owned(), stream))
            .map(String::as_str)
    }

    /// Feeds one event; `None` when nothing complete came out of it.
    ///
    /// `None` is the normal answer for a chunk that ended mid-line, for a
    /// non-application stream, and for empty text.
    ///
    /// An empty tail is not stored, so [`tracked`](Self::tracked) is exactly the
    /// number of half lines currently held, and a stream whose last chunk ended
    /// on a newline leaves nothing behind.
    pub fn accept(&mut self, event: &RunOutputEvent) -> Option<Feed> {
        if event.text.is_empty() || !event.stream.is_application_output() {
            return None;
        }
        let key = (event.run_id.clone(), event.stream);
        // Take any existing tail out so the map can be updated while owning it.
        let mut buffer = self.pending.remove(&key).unwrap_or_default();
        buffer.push_str(&event.text);

        // Split at the last newline: everything before it is whole lines, the
        // rest is a line still arriving.
        let (lines, tail, flushed) = match buffer.rfind('\n') {
            Some(end) => {
                let tail = buffer.split_off(end + 1);
                (buffer, tail, false)
            }
            None if buffer.len() > MAX_PENDING_LINE => {
                // A producer that never sends a newline: flush what we have so
                // the buffer stays bounded, and say it was not terminated.
                buffer.push('\n');
                (buffer, String::new(), true)
            }
            None => (String::new(), buffer, false),
        };

        if !tail.is_empty() {
            if self.pending.len() >= MAX_TRACKED_STREAMS {
                // Deterministic eviction: drop the smallest key rather than grow.
                if let Some(oldest) = self.pending.keys().next().cloned() {
                    self.pending.remove(&oldest);
                }
            }
            self.pending.insert(key, tail);
        }
        if lines.is_empty() {
            return None;
        }
        // `\r\n` consoles: the log grammars do not expect the `\r`.
        let lines = if lines.contains('\r') {
            lines.replace("\r\n", "\n")
        } else {
            lines
        };
        // Spring Boot colours its console when it thinks a terminal is attached
        // (`\x1b[2m2026-…` around the timestamp, `\x1b[32mDEBUG\x1b[0;39m`
        // around the level). Those escapes sit in front of the logger name, so
        // `source_of_line` reads `2m2026-…` as the token before the logger and
        // the row gets no `class#method` — and with no `focus_key` the panel's
        // "jump to Java / Mapper XML" and focus items are all disabled. The
        // escapes carry no log data; strip them before the parser sees a line.
        let lines = if lines.contains('\u{1b}') {
            strip_ansi(&lines)
        } else {
            lines
        };
        Some(Feed {
            lines,
            flushed_long_line: flushed,
        })
    }
}

/// Removes ANSI/VT escape sequences from a console line.
///
/// Spring Boot's coloured console wraps the timestamp, level and thread in CSI
/// sequences (`ESC [ 2 m … ESC [ 0 ; 39 m`). They are terminal control bytes,
/// not log content, and left in place they break the logger-name read that
/// gives a row its `class#method` (`focus_key`) — the panel's jump items stay
/// disabled for every coloured console row.
///
/// Handles the two shapes a console emits:
///
/// * **CSI** — `ESC [` then parameter/intermediate bytes (`0x20..=0x3F`), then a
///   final byte in `0x40..=0x7E` (covers `m` colours, `K` erase, `H` cursor).
/// * **OSC** — `ESC ]` then anything up to `BEL` or `ESC \` (terminal title and
///   hyperlink sequences), dropped whole.
///
/// An `ESC` that starts neither shape is dropped on its own (and its next byte
/// left alone), so a stray control byte can never swallow the text after it.
pub fn strip_ansi(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = String::with_capacity(text.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] != 0x1b {
            // Copy the whole UTF-8 char the byte starts (never split one).
            let start = i;
            i += 1;
            while i < bytes.len() && (bytes[i] & 0xC0) == 0x80 {
                i += 1;
            }
            out.push_str(&text[start..i]);
            continue;
        }
        match bytes.get(i + 1) {
            Some(b'[') => {
                // CSI: skip until the final byte (0x40..=0x7E), inclusive.
                let mut j = i + 2;
                while j < bytes.len() && !(0x40..=0x7E).contains(&bytes[j]) {
                    j += 1;
                }
                i = if j < bytes.len() { j + 1 } else { bytes.len() };
            }
            Some(b']') => {
                // OSC: ends at BEL, or at ESC \ (string terminator).
                let mut j = i + 2;
                while j < bytes.len() {
                    if bytes[j] == 0x07 {
                        j += 1;
                        break;
                    }
                    if bytes[j] == 0x1b && bytes.get(j + 1) == Some(&b'\\') {
                        j += 2;
                        break;
                    }
                    j += 1;
                }
                i = j;
            }
            _ => i += 1,
        }
    }
    out
}

/// Why the channel is (not) feeding the panel.
///
/// There is no `Untrusted` variant on purpose: the host gates delivery on
/// `project.require_trust()` internally and never reports it, so a plugin cannot
/// tell "untrusted project" from "trusted project, nothing has run yet". Both
/// read as [`State::Waiting`]; the panel's wording carries the caveat instead of
/// claiming a trust state this module cannot see.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum State {
    /// No subscription attempt yet (the panel opened before activation).
    Off,
    /// The `run.output` grant is missing: subscribing was refused.
    Denied,
    /// The subscription itself failed for another reason.
    Failed,
    /// Subscribed; no chunk has arrived yet.
    Waiting,
    /// At least one chunk has been fed to the panel.
    Receiving,
}

impl State {
    /// The token the panel renders (`state.run_console.state`).
    pub fn token(self) -> &'static str {
        match self {
            Self::Off => "off",
            Self::Denied => "denied",
            Self::Failed => "failed",
            Self::Waiting => "waiting",
            Self::Receiving => "receiving",
        }
    }

    /// The message key that explains this state, `None` when there is nothing
    /// to explain (`off` is the panel not open yet, `receiving` speaks for
    /// itself).
    pub fn reason_key(self) -> Option<&'static str> {
        match self {
            Self::Off => None,
            Self::Denied => Some(KEY_DENIED),
            Self::Failed => Some(KEY_FAILED),
            Self::Waiting => Some(KEY_WAITING),
            Self::Receiving => Some(KEY_RECEIVING),
        }
    }
}

/// What the panel shows about this source.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Stats {
    pub state: Option<State>,
    /// Events fed to the parser.
    pub chunks: u64,
    /// Lines handed to the panel buffer.
    pub lines: u64,
    /// Events dropped before parsing: `system` / `console` / `telemetry`.
    pub skipped: u64,
    /// Events dropped because the agent channel is the higher-priority source.
    pub suppressed: u64,
    /// Half lines currently held waiting for their newline.
    pub pending: usize,
    /// A line was flushed unterminated because it passed [`MAX_PENDING_LINE`].
    pub long_lines: u64,
}

/// The beat that flushes a deferred refresh (the second half of the panel
/// refresh throttle, lane T4-4's state machine).
///
/// Every fed batch asks [`RefreshState::on_items`] to repaint, and the window's
/// first change does so at once. Anything that lands **inside** the window is
/// merged into `pending` and is flushed by [`RefreshState::tick`] at the
/// window's end — and that half needs a beat of its own: the page's
/// `capture-poll` does not run on the console channel (it is gated on the agent
/// connection) and nothing else calls the state machine. Without the beat the
/// console path repainted once, on the very first line, and never again: the
/// rows were in the buffer while the webview kept showing the empty state
/// (`chunks=120 lines=771` with `rows=0` on a real machine).
const REFRESH_TIMER_ID: &str = "sqlv.console-refresh";

/// How long a deferred refresh waits for its beat.
///
/// The throttle window itself, and that is also what `host::schedule` accepts
/// as its floor: a batch that lands inside the window asks for a beat that fires
/// at the window's end, so [`RefreshState::tick`] always sees the window elapsed.
const REFRESH_BEAT_MS: u32 = crate::capture::refresh::DEFAULT_THROTTLE_MS as u32;

/// How far past a beat's own window [`ensure_refresh_beat`] tolerates before it
/// treats the still-armed beat as lost.
///
/// `host::schedule` delivers a beat to the window that armed it, so a beat armed
/// from a call that served no window is accepted and then never delivered. The
/// console feed is posted to the window that started the run, so the windowless
/// arm lane capture-auto-arm-fix describes does not apply here; this is the
/// same cheap insurance, kept so a beat that died with its window cannot leave a
/// merged batch stranded for good.
const REFRESH_STALE_GRACE_MS: u64 = 1_000;

struct Slot {
    state: Option<State>,
    detail: Option<String>,
    chunks: u64,
    lines: u64,
    skipped: u64,
    suppressed: u64,
    long_lines: u64,
    reassembler: Reassembler,
    /// The refusals of the subscription: how many in a row, the earliest moment
    /// another try is allowed, and the reason already reported at `Warn`. The
    /// ladder and the dedupe live in [`crate::subscription`], shared with the
    /// `project-tree-expanded` guard.
    retry: Retry,
    refresh: RefreshState,
    /// A deferred refresh beat is outstanding with the host.
    ///
    /// Mirrors `retry::Ladder::armed`: one beat for one batch, and a batch that
    /// arrives while the beat is pending does not ask for a second one — the
    /// window's end is where the merged batch is already going to be flushed.
    refresh_armed: bool,
    /// When the beat was armed, in epoch ms (`0` for "never").
    refresh_armed_at_ms: u64,
    /// The project the last fed chunk belonged to (lane multiwindow-isolation):
    /// the deferred beat has no invocation, so this is what its frame is filed
    /// under. [`WaitKey::NONE`] until a chunk arrives.
    key: WaitKey,
}

impl Default for Slot {
    fn default() -> Self {
        Self {
            state: None,
            detail: None,
            chunks: 0,
            lines: 0,
            skipped: 0,
            suppressed: 0,
            long_lines: 0,
            reassembler: Reassembler::new(),
            retry: Retry::new(),
            refresh: RefreshState::new(RefreshPolicy::default()),
            refresh_armed: false,
            refresh_armed_at_ms: 0,
            key: WaitKey::NONE,
        }
    }
}

static SLOT: OnceLock<Mutex<Slot>> = OnceLock::new();

fn slot() -> MutexGuard<'static, Slot> {
    let mutex = SLOT.get_or_init(|| Mutex::new(Slot::default()));
    mutex
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// Subscribes to `run-output` once per process.
///
/// Returns whether this call did the subscription. A refusal is recorded in the
/// slot for the panel and logged (one `Warn` per reason, then `Debug`), never
/// returned as an error: the whole point of this source is that it is
/// optional, so a missing grant must not make anything else fail.
///
/// `run.output` needs API 1.21 (`Manifest::validate` gates the capability on
/// it), so on an older host the subscription is the failure, not the manifest:
/// a host that knows the kind but withholds the grant answers `Denied`, and
/// one that does not know it answers `Invalid` ([`State::Failed`]). Either way
/// the refusal is recorded for the panel and backs off the same way.
///
/// A refusal is a terminal state with a backoff, not something to retry per
/// call. [`handle_events`](crate::Plugin::handle_events) asks here at the top
/// of every event batch, so a guard that treats only `Waiting` / `Receiving` as
/// settled re-subscribes once per batch while the grant is missing — measured
/// on a real machine as one `Warn` per L1 ladder beat, 0.9 s → 1.5 s → 4 s →
/// 10 s apart. After each consecutive refusal the next try waits
/// [`crate::subscription::RETRY_BACKOFF_MS`]; a success zeroes the ladder.
pub fn ensure_subscription() -> bool {
    ensure_subscription_with(None, &real_clock, &real_dial)
}

/// [`ensure_subscription`] at activation, where `ctx` carries the grants this
/// instance was built with.
///
/// That snapshot is the only signal a grant change produces: API 1.21 has no
/// capability event, and `settings-changed` carries only this plugin's own
/// setting keys. What the host does instead is restart the plugin when a grant
/// is given or taken away in Settings › Plugins — the instance is dropped,
/// its subscriptions with it, and the next use activates a new one. So
/// `activate` runs again with the new grants, and this slot, being instance
/// memory, starts fresh. When the snapshot says `run.output` is granted, a
/// pending backoff is dropped and the subscription is tried at once: the user
/// just ticked the box, so nothing is gained by waiting.
///
/// A snapshot **without** the grant leaves the backoff alone. The grant may
/// have arrived since the instance was built (the host only re-reads grants
/// when it rebuilds one), so the snapshot is permission to skip the wait, never
/// a reason to refuse a try that was due anyway.
///
/// There is no other hook: no capability event exists in API 1.21, so a grant
/// that arrives without the plugin being restarted would be picked up by the
/// backoff alone, at worst [`crate::subscription::RETRY_BACKOFF_MS`]'s last tier
/// (2 min) later.
pub fn ensure_subscription_at_activate(ctx: &Context) -> bool {
    let granted = ctx.has(CAPABILITY);
    ensure_subscription_with(Some(granted), &real_clock, &real_dial)
}

/// The backoff's time source: unix milliseconds. Injected so the ladder is
/// tested by moving the clock rather than by waiting.
type Clock<'a> = &'a dyn Fn() -> u64;

fn real_clock() -> u64 {
    crate::providers::debug::epoch_ms() as u64
}

/// Asks the host for the subscription. Injected for the same reason as the
/// clock: the mock only records *successful* subscriptions, so the guard for
/// "a refusal is not retried per batch" has to count the attempts themselves.
type Dial<'a> = &'a dyn Fn() -> Result<(), Error>;

fn real_dial() -> Result<(), Error> {
    host::subscribe(EventKind::RunOutput)
}

/// `grant_arrived` is what the activation context said about `run.output`
/// (`None` outside activation).
fn ensure_subscription_with(grant_arrived: Option<bool>, clock: Clock, dial: Dial) -> bool {
    // Decided and recorded under one lock: `handle_events` can be re-entered
    // from another thread, and two readers that both saw `Denied` would each
    // dial the host.
    let try_now = {
        let mut current = slot();
        if matches!(current.state, Some(State::Waiting | State::Receiving)) {
            return false;
        }
        if grant_arrived == Some(true) {
            // The grant is here; a pending backoff has nothing left to pace.
            current.retry.settle();
        }
        // A try is due unless a refusal put one off to a moment still ahead.
        current.retry.due(clock())
    };
    if !try_now {
        return false;
    }
    match dial() {
        Ok(()) => {
            let mut current = slot();
            current.state = Some(State::Waiting);
            current.detail = None;
            // A success ends the ladder: the next refusal starts at 5 s again.
            current.retry.succeeded();
            true
        }
        Err(error) => {
            let denied = matches!(error, Error::Denied(_));
            let state = if denied { State::Denied } else { State::Failed };
            let detail = error.to_string();
            let (message, level) = {
                let mut current = slot();
                let refusal = current.retry.refuse(&detail, clock());
                current.state = Some(state);
                current.detail = Some(detail.clone());
                // One `Warn` per reason. While the same reason keeps coming
                // back the log stays below `Warn` — the panel already shows it
                // in the status-bar hover — and only a new reason is news.
                let message = if refusal.repeated {
                    format!("capture: run-output subscription failed again: {detail}")
                } else {
                    format!("capture: run-output subscription failed: {detail}")
                };
                (message, refusal.level)
            };
            // A line, not a dialog: a refused grant is a documented state.
            host::log(level, &message);
            false
        }
    }
}

/// Whether the subscription is live (the panel uses it for the source label).
pub fn subscribed() -> bool {
    matches!(slot().state, Some(State::Waiting | State::Receiving))
}

/// The capability standing between this build and a run signal, when there is
/// one — `None` while the subscription is live.
///
/// The difference matters for
/// [`crate::commands::capture_start::bootstrap`]: a live console means the
/// automatic start will fire on the project's run and needs no explanation, while
/// a refused or never-attempted one means it cannot, and the degradation has to be
/// said out loud (lane capture-auto-on-run, plan §4.6).
///
/// A never-attempted slot answers the capability too: `activate` subscribes, but
/// an activation that happened on an older build, or one whose attempt is still
/// backed off, must not read as "the console is fine".
pub fn missing_capability() -> Option<String> {
    let current = slot();
    if matches!(current.state, Some(State::Waiting | State::Receiving)) {
        return None;
    }
    // The host's own refusal body is the most precise answer when it quoted the
    // capability (`denied run.output`); otherwise the grant this module needs is
    // the one to name.
    let quoted = current
        .detail
        .as_deref()
        .and_then(|detail| detail.split_whitespace().find(|word| *word == CAPABILITY));
    Some(quoted.unwrap_or(CAPABILITY).to_owned())
}

/// The panel's view of this source.
pub fn stats() -> Stats {
    let current = slot();
    Stats {
        state: current.state,
        chunks: current.chunks,
        lines: current.lines,
        skipped: current.skipped,
        suppressed: current.suppressed,
        pending: current.reassembler.tracked(),
        long_lines: current.long_lines,
    }
}

/// The deferred-refresh beat's own state: whether one is armed and how many
/// rows are waiting for it. Read by `capture-status` so a beat that never fires
/// (the host accepted the schedule and dropped it) is visible instead of
/// showing up as "rows never appear".
pub fn refresh_state() -> (bool, usize) {
    let current = slot();
    (current.refresh_armed, current.refresh.pending())
}

/// Handles one workbench event; `true` when it was a `run-output` event.
///
/// Two gates sit in front of the sink, and both are the same idea — this source
/// may not put rows into a panel that says capture is off:
///
/// - the agent channel wins: while it is connected the same statements are
///   already arriving with real parameters and timings, and the console copy
///   would show up as a duplicate row;
/// - capture itself must be on (lane capture-auto-on-run, plan §4.7 choice A).
///   The console used to feed the panel unconditionally, so pressing Stop left
///   the button on 「捕捉」 while SQL kept appearing — the second way the panel
///   looked like capture had turned itself on. The subscription stays either way:
///   it is what delivers the run signal
///   ([`crate::commands::capture_start::on_run_output`]) that starts capture in
///   the first place.
///
/// Events are counted, not fed, so the panel can say why.
///
/// `key` is the project the event belongs to — the project of the window the
/// batch serves (`lib::run_trigger` reads it from the invocation). Both the rows
/// and the frame that shows them are filed under it (lane
/// multiwindow-isolation): the console is one stream per process, but the call
/// that delivers it is made on behalf of whichever window the host picked, and
/// feeding through the calling window's store put A's statements in B's panel.
pub fn on_event(event: &Event, key: &WaitKey) -> bool {
    let suppressed = crate::capture::bridge::channel() == crate::capture::bridge::Channel::Agent
        || !crate::commands::capture_start::console_capture_on_for(key);
    let before = slot().lines;
    let fed = on_event_with(event, suppressed, &mut |text: &str| {
        log_panel::append_text_in(key, text)
    });
    if fed && !suppressed {
        // Remember whose rows these are: the deferred beat (`on_timer`) has no
        // invocation of its own, and its frame has to name the same project as
        // the rows it flushes (lane multiwindow-isolation).
        slot().key = key.clone();
        let added = (slot().lines.saturating_sub(before)) as usize;
        if added > 0 {
            let now = (real_clock)();
            let action = slot().refresh.on_items(added, now);
            match action {
                RefreshAction::Refresh { .. } => {
                    // The window closed, so the merged batch is being repainted
                    // now: a beat behind it would fire into an empty `pending`.
                    disarm_refresh_beat();
                    // Both: `host::refresh_view` emits a `ViewChanged` the
                    // desktop's view store only turns into a re-render on some
                    // paths (measured on the real machine, the console burst left
                    // `#list` at zero rows until a tab switch forced a render),
                    // so the frame is also pushed straight through the bridge.
                    // The throttle above still caps this to one frame per window.
                    host::refresh_view(log_panel::VIEW_ID);
                    common::push_view_best_effort(
                        log_panel::VIEW_ID,
                        log_panel::push_state_for(key),
                    );
                }
                // Merged into the window that is still open: the batch is
                // flushed by the beat, and it is the beat — not a later event —
                // that repaints. A burst that ends inside the window never gets
                // a later event, so without it the panel would keep its stale
                // frame until something else asked for a push.
                RefreshAction::None => ensure_refresh_beat(now),
            }
        }
    }
    fed
}

/// Arms the deferred refresh beat when a merged batch is waiting for it.
///
/// One beat at a time: a batch that lands while a beat is pending does not ask
/// for a second, because the window's end is where the merged batch is already
/// going to be flushed — the pending count grows, the beat does not.
///
/// Nothing is armed while paused (`RefreshState::tick` refuses while paused and
/// the resume path pushes the whole frame) or while nothing is waiting, so a
/// stream that ends does not leave a beat behind.
fn ensure_refresh_beat(now_ms: u64) {
    let arm = {
        let current = slot();
        if current.refresh.pending() == 0 || current.refresh.is_paused() {
            false
        } else if current.refresh_armed {
            let stale_after = REFRESH_BEAT_MS as u64 + REFRESH_STALE_GRACE_MS;
            now_ms.saturating_sub(current.refresh_armed_at_ms) > stale_after
        } else {
            true
        }
    };
    if !arm {
        return;
    }
    match host::schedule(REFRESH_TIMER_ID, REFRESH_BEAT_MS) {
        Ok(()) => {
            let mut current = slot();
            current.refresh_armed = true;
            current.refresh_armed_at_ms = now_ms;
        }
        Err(error) => {
            // The panel is already showing what it has; the next batch arms a
            // fresh beat, so this is a fact to read rather than a failure the
            // user has to act on.
            host::log(
                LogLevel::Debug,
                &format!(
                    "-- run-console: schedule({REFRESH_TIMER_ID}, {REFRESH_BEAT_MS} ms) refused: \
                     {error}; the merged batch stays pending"
                ),
            );
        }
    }
}

/// Cancels the deferred refresh beat: a window that closed repaints through
/// [`RefreshState::on_items`], so the beat that was waiting for the window's end
/// would only fire into an empty `pending`.
fn disarm_refresh_beat() {
    if slot().refresh_armed {
        host::cancel_schedule(REFRESH_TIMER_ID);
        let mut current = slot();
        current.refresh_armed = false;
        current.refresh_armed_at_ms = 0;
    }
}

/// The host fired the deferred refresh beat (API 1.21 `Event::Timer`).
///
/// Returns `true` when the event was ours, so the caller can tell a beat from
/// any other `Timer` id. The state machine decides the repaint — the beat only
/// asks it to [`tick`](RefreshState::tick), never forces a refresh — so the
/// host's timer is an extra opportunity, not a bypass of the throttle.
pub fn on_timer(id: &str) -> bool {
    if id != REFRESH_TIMER_ID {
        return false;
    }
    let now = (real_clock)();
    let action = {
        let mut current = slot();
        current.refresh_armed = false;
        current.refresh.tick(now)
    };
    if matches!(action, RefreshAction::Refresh { .. }) {
        // The beat serves no invocation, so the frame is filed under the project
        // of the chunks it is flushing (`Slot::key`, lane multiwindow-isolation).
        let key = slot().key.clone();
        host::refresh_view(log_panel::VIEW_ID);
        common::push_view_best_effort(log_panel::VIEW_ID, log_panel::push_state_for(&key));
    }
    // A tick that found the window still open — or the panel paused — leaves the
    // batch pending, and a beat is what will flush it.
    ensure_refresh_beat(now);
    true
}

/// Where a chunk's finished text goes. An alias, like [`Clock`] and [`Dial`], so
/// the shape stays readable in a signature.
type Sink<'a> = &'a mut dyn FnMut(&str);

/// The same decision, with the priority gate and the sink injected so tests do
/// not touch the process-wide panel store or a live session.
fn on_event_with(event: &Event, suppressed: bool, sink: Sink) -> bool {
    let Event::Other { kind, data } = event else {
        return false;
    };
    if kind != EVENT_KIND {
        return false;
    }
    let Some(parsed) = RunOutputEvent::parse(data) else {
        // A body this build cannot read is counted, not guessed at.
        slot().skipped += 1;
        return true;
    };
    if !parsed.stream.is_application_output() {
        slot().skipped += 1;
        return true;
    }
    if suppressed {
        slot().suppressed += 1;
        return true;
    }

    let (feed, state) = {
        let mut current = slot();
        let feed = current.reassembler.accept(&parsed);
        (feed, current.state)
    };
    let Some(feed) = feed else {
        // A chunk that ended mid-line: nothing complete yet, but the source is
        // clearly alive.
        let mut current = slot();
        if current.state != Some(State::Receiving) {
            current.state = Some(State::Receiving);
        }
        return true;
    };

    sink(&feed.lines);
    {
        let mut current = slot();
        current.chunks += 1;
        current.lines += feed.lines.lines().count() as u64;
        if feed.flushed_long_line {
            current.long_lines += 1;
        }
        current.state = Some(State::Receiving);
    }
    if state != Some(State::Receiving) {
        // The first line turns the label on: repaint once, not per chunk.
        host::refresh_view(log_panel::VIEW_ID);
    }
    true
}

/// Puts the process-wide slot back to a fresh baseline (tests share it).
///
/// `reset_for_tests` (the non-test one) resets the whole capture stack; this is
/// the console's own reset, and since lane capture-auto-on-run it is the one the
/// shared test guard calls too — the slot remembers whether the subscription
/// landed, and a test that inherits another test's `Waiting` skips its own
/// subscribe (`ensure_subscription_with` returns early), so its events never
/// flow.
#[cfg(test)]
pub(crate) fn reset_for_tests() {
    *slot() = Slot::default();
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::subscription::RETRY_BACKOFF_MS;
    use openidea_plugin::LogLevel;
    use openidea_plugin::mock::MockHost;

    fn event(run_id: &str, stream: Stream, text: &str) -> RunOutputEvent {
        RunOutputEvent {
            run_id: run_id.to_owned(),
            config_id: Some("spring-boot".to_owned()),
            stream,
            text: text.to_owned(),
        }
    }

    fn other(kind: &str, data: &str) -> Event {
        Event::Other {
            kind: kind.to_owned(),
            data: data.to_owned(),
        }
    }

    fn body(run_id: &str, stream: &str, text: &str) -> String {
        serde_json::json!({
            "runId": run_id,
            "configId": "spring-boot",
            "stream": stream,
            "text": text,
        })
        .to_string()
    }

    /// The key of the mock host's one project — what production resolves from the
    /// invocation (`lib::run_trigger`) before it calls [`on_event`].
    fn here() -> WaitKey {
        WaitKey::here()
    }

    /// The demo application's console shape: MyBatis `StdOutImpl` rows, three
    /// lines per statement, no logger prefix — what the default `log.prefix`
    /// (`Preparing:`, `log.mixedPrefix` on) is written for.
    fn demo_burst(statements: usize) -> String {
        let mut out = String::new();
        for index in 0..statements {
            out.push_str(&format!(
                "==>  Preparing: SELECT id, name, created_at FROM orders WHERE id = ?\n\
                 ==> Parameters: {index}(Long)\n\
                 <==      Total: 1\n"
            ));
        }
        out
    }

    /// `text` cut into `count` arbitrary byte slices — the host's chunks are
    /// slices of the stream, not lines.
    fn chunks_of(text: &str, count: usize) -> Vec<String> {
        let bytes = text.as_bytes();
        let size = bytes.len().div_ceil(count);
        bytes
            .chunks(size)
            .map(|chunk| String::from_utf8(chunk.to_vec()).expect("ascii"))
            .collect()
    }

    /// Drives one event through the real decision with a local sink, so the
    /// process-wide panel buffer is never touched.
    fn feed(suppressed: bool, event: &Event) -> (bool, String) {
        let mut out = String::new();
        let handled = on_event_with(event, suppressed, &mut |text: &str| out.push_str(text));
        (handled, out)
    }

    // -- wire shape ---------------------------------------------------------

    #[test]
    fn the_documented_body_parses() {
        let parsed = RunOutputEvent::parse(&body(
            "run-7",
            "stdout",
            "==>  Preparing: SELECT id FROM users WHERE id = ?\n",
        ))
        .expect("the documented shape parses");
        assert_eq!(parsed.run_id, "run-7");
        assert_eq!(parsed.config_id.as_deref(), Some("spring-boot"));
        assert_eq!(parsed.stream, Stream::Stdout);
        assert!(parsed.text.starts_with("==>  Preparing:"));
    }

    #[test]
    fn an_unknown_stream_is_kept_but_not_parsed() {
        let parsed = RunOutputEvent::parse(&body("run-1", "socket", "hello")).unwrap();
        assert_eq!(parsed.stream, Stream::Other);
        assert!(!parsed.stream.is_application_output());
    }

    #[test]
    fn a_debug_category_is_read_as_its_own_stream() {
        // The Debug path forwards the DAP category verbatim.
        assert_eq!(Stream::parse("console"), Stream::Console);
        assert_eq!(Stream::parse("telemetry"), Stream::Telemetry);
        assert!(!Stream::Console.is_application_output());
        assert!(!Stream::Telemetry.is_application_output());
        assert!(!Stream::System.is_application_output());
    }

    #[test]
    fn a_foreign_body_is_none_not_a_panic() {
        assert_eq!(RunOutputEvent::parse("not json"), None);
        assert_eq!(RunOutputEvent::parse("[]"), None);
        // A JSON object with no fields is this event with everything missing.
        let empty = RunOutputEvent::parse("{}").expect("an empty object still parses");
        assert_eq!(empty.stream, Stream::Other);
        assert!(empty.text.is_empty());
    }

    // -- stream routing -----------------------------------------------------

    #[test]
    fn stdout_and_stderr_are_parsed_and_system_is_not() {
        let mut reassembler = Reassembler::new();
        assert!(
            reassembler
                .accept(&event("run-1", Stream::Stdout, "a\n"))
                .is_some()
        );
        assert!(
            reassembler
                .accept(&event("run-1", Stream::Stderr, "b\n"))
                .is_some()
        );
        assert_eq!(
            reassembler.accept(&event("run-1", Stream::System, "c\n")),
            None
        );
        assert_eq!(
            reassembler.accept(&event("run-1", Stream::Console, "d\n")),
            None
        );
        assert_eq!(
            reassembler.accept(&event("run-1", Stream::Telemetry, "e\n")),
            None
        );
        assert_eq!(
            reassembler.accept(&event("run-1", Stream::Other, "f\n")),
            None
        );
    }

    #[test]
    fn a_half_stdout_line_is_not_glued_to_a_stderr_one() {
        let mut reassembler = Reassembler::new();
        // Each stream keeps its own tail: the two halves never merge.
        assert_eq!(
            reassembler.accept(&event("run-1", Stream::Stdout, "SELECT 1")),
            None
        );
        assert_eq!(
            reassembler.accept(&event("run-1", Stream::Stderr, "boom")),
            None
        );
        assert_eq!(reassembler.tracked(), 2);
        let out = reassembler
            .accept(&event("run-1", Stream::Stdout, " FROM dual\n"))
            .expect("the stdout line completes on its own");
        assert_eq!(out.lines, "SELECT 1 FROM dual\n");
        let err = reassembler
            .accept(&event("run-1", Stream::Stderr, "!\n"))
            .expect("the stderr line completes on its own");
        assert_eq!(err.lines, "boom!\n");
    }

    // -- line reassembly ----------------------------------------------------

    #[test]
    fn a_statement_split_across_chunks_reaches_the_parser_as_one_line() {
        // Chunks are arbitrary slices, not lines. The panel parser is
        // line-oriented, so both halves must arrive as one `Preparing:` line.
        let mut reassembler = Reassembler::new();
        assert_eq!(
            reassembler.accept(&event(
                "run-1",
                Stream::Stdout,
                "==>  Preparing: SELECT id, name FROM us"
            )),
            None
        );
        let out = reassembler
            .accept(&event("run-1", Stream::Stdout, "ers WHERE id = ?\n"))
            .expect("the second half completes the line");
        assert_eq!(
            out.lines,
            "==>  Preparing: SELECT id, name FROM users WHERE id = ?\n"
        );
        assert_eq!(
            reassembler.tracked(),
            0,
            "a line ending on a newline leaves no tail"
        );
        assert_eq!(reassembler.pending_for("run-1", Stream::Stdout), None);
    }

    #[test]
    fn several_lines_in_one_chunk_come_out_together() {
        let mut reassembler = Reassembler::new();
        let out = reassembler
            .accept(&event(
                "run-1",
                Stream::Stdout,
                "Preparing: SELECT 1\nParameters: \nPreparing: SELECT 2\nPar",
            ))
            .expect("two whole lines and a tail");
        assert_eq!(
            out.lines,
            "Preparing: SELECT 1\nParameters: \nPreparing: SELECT 2\n"
        );
        assert_eq!(
            reassembler.pending_for("run-1", Stream::Stdout),
            Some("Par")
        );
    }

    #[test]
    fn a_crlf_console_loses_its_carriage_return() {
        let mut reassembler = Reassembler::new();
        let out = reassembler
            .accept(&event("run-1", Stream::Stdout, "Preparing: SELECT 1\r\n"))
            .expect("the line is complete");
        assert_eq!(out.lines, "Preparing: SELECT 1\n");
    }

    #[test]
    fn a_coloured_console_line_loses_its_ansi_escapes_before_the_parser() {
        // Spring Boot's coloured console prefix, as the demo app's run console
        // prints it (ESC as `\u{1b}` here). Left in, the logger read gets
        // `2m2026-…` as the token before `c.s.m.mapper.UserMapper.selectById`
        // and the row has no `focus_key` at all.
        let coloured = "\u{1b}[2m2026-12-22 17:02:33.989\u{1b}[0;39m \u{1b}[32mDEBUG\u{1b}[0;39m \
                        \u{1b}[35m2496\u{1b}[0;39m \u{1b}[2m---\u{1b}[0;39m \
                        \u{1b}[2m[   scheduling-1]\u{1b}[0;39m \u{1b}[36mc.s.m.mapper.UserMapper.selectById\u{1b}[0;39m \
                        : ==>  Preparing: SELECT id FROM user WHERE id = ?\n";
        let mut reassembler = Reassembler::new();
        let out = reassembler
            .accept(&event("run-1", Stream::Stdout, coloured))
            .expect("the line is complete");
        assert!(
            !out.lines.contains('\u{1b}'),
            "no escape survives: {:?}",
            out.lines
        );
        assert!(
            out.lines
                .starts_with("2026-12-22 17:02:33.989 DEBUG 2496 --- [   scheduling-1]"),
            "the plain text is byte-identical to the uncoloured line: {:?}",
            out.lines
        );
        assert!(
            out.lines
                .contains("c.s.m.mapper.UserMapper.selectById : ==>  Preparing:")
        );
        // And the parser reads the logger out of the stripped line.
        let parsed = crate::core::log::parse_with_sources(
            &out.lines,
            &crate::core::log::ParseOptions::default(),
        );
        let source = parsed
            .sources
            .get(1)
            .and_then(|line| line.source.as_ref())
            .expect("the logger name survives the colour codes");
        assert_eq!(source.class_simple, "UserMapper");
        assert_eq!(source.method, "selectById");
    }

    #[test]
    fn ansi_stripping_keeps_utf8_and_drops_stray_escapes_only() {
        // A CJK message stays intact; OSC (title/hyperlink) goes whole; a bare
        // ESC that starts no sequence is dropped without eating its follower.
        let text = "\u{1b}[31m错误\u{1b}[0m \u{1b}]0;title\u{07}end \u{1b}x";
        assert_eq!(strip_ansi(text), "错误 end x");
        assert_eq!(strip_ansi("No escapes here"), "No escapes here");
    }

    #[test]
    fn a_line_that_never_ends_is_flushed_instead_of_growing_forever() {
        let mut reassembler = Reassembler::new();
        let huge = "x".repeat(MAX_PENDING_LINE + 1);
        let out = reassembler
            .accept(&event("run-1", Stream::Stdout, &huge))
            .expect("past the bound the tail is flushed");
        assert!(out.flushed_long_line);
        assert!(out.lines.ends_with('\n'));
        assert_eq!(reassembler.pending_for("run-1", Stream::Stdout), None);
    }

    #[test]
    fn the_tracked_streams_stay_bounded() {
        let mut reassembler = Reassembler::new();
        for index in 0..(MAX_TRACKED_STREAMS + 4) {
            // Each run leaves a half line behind.
            reassembler.accept(&event(&format!("run-{index:02}"), Stream::Stdout, "tail"));
        }
        assert_eq!(reassembler.tracked(), MAX_TRACKED_STREAMS);
    }

    // -- the parser is the existing one -------------------------------------

    #[test]
    fn the_fed_lines_parse_into_sql_with_the_existing_parser() {
        // The acceptance criterion: a stubbed event pair becomes a SQL row
        // through `core::log::parse`, the same parser the log-file path uses.
        // `log_parse_options` reads settings through the host, hence the mock.
        let _host = MockHost::install();
        let mut reassembler = Reassembler::new();
        let mut fed = String::new();
        for (stream, text) in [
            (
                Stream::Stdout,
                "2026-12-06 10:00:01.001 DEBUG 4242 --- [main] c.e.m.UserMapper.findById : ==>  Preparing: SELECT id, name FROM users WHERE id = ?\n",
            ),
            (
                Stream::Stdout,
                "2026-12-06 10:00:01.002 DEBUG 4242 --- [main] c.e.m.UserMapper.findById : ==> Parameters: 42(Long)\n",
            ),
        ] {
            let out = reassembler
                .accept(&event("run-1", stream, text))
                .expect("each chunk is a whole line");
            fed.push_str(&out.lines);
        }
        let analysis = crate::core::log::parse(&fed, &crate::settings::log_parse_options());
        assert_eq!(analysis.entries.len(), 1, "one statement, not two: {fed:?}");
        let entry = &analysis.entries[0];
        assert_eq!(entry.sql, "SELECT id, name FROM users WHERE id = 42");
        assert_eq!(entry.family.as_str(), "mybatis");
    }

    // -- a refusal is terminal, with a backoff ------------------------------

    /// The prefix every subscription failure is logged under, at either level.
    const FAILED_PREFIX: &str = "capture: run-output subscription failed";

    /// Log lines about the subscription failure, as `(level, message)`.
    fn failure_logs(host: &MockHost) -> Vec<(LogLevel, String)> {
        host.logs()
            .into_iter()
            .filter(|(_, line)| line.starts_with(FAILED_PREFIX))
            .collect()
    }

    /// A host with no `run.output` grant, a fresh slot and a frozen clock.
    ///
    /// It holds [`crate::views::test_state_lock`] for as long as it lives: the
    /// slot is one process-wide `static`, so two of these tests running at the
    /// same time would reset and re-deny each other's slot. (The mock host is
    /// thread-local and does not help; the lock is what the rest of the crate
    /// uses for its process-wide stores.)
    struct Refused {
        host: MockHost,
        now: std::rc::Rc<std::cell::Cell<u64>>,
        /// Held, never read: dropping it is what releases the lock.
        _lock: crate::views::StateLockGuard,
    }

    impl Refused {
        fn new() -> Self {
            let lock = crate::views::test_state_lock();
            let host = MockHost::install().with_capabilities(&["project.read", "events"]);
            reset_for_tests();
            Self {
                host,
                now: std::rc::Rc::new(std::cell::Cell::new(1_000_000)),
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

    /// The real machine's bug: `handle_events` asks at the top of every batch,
    /// so a guard that treats only `Waiting` / `Receiving` as settled dials the
    /// host once per batch for as long as the grant is missing, and writes the
    /// same `Warn` each time.
    ///
    /// The attempt count is read from the injected `dial`, not inferred from the
    /// mock's subscriptions (it records only successes) nor from the log (the
    /// log line is itself what this lane changes).
    #[test]
    fn a_refused_grant_is_not_retried_on_every_event() {
        let refused = Refused::new();
        let dials = std::cell::Cell::new(0);
        let dial = || {
            dials.set(dials.get() + 1);
            host::subscribe(EventKind::RunOutput)
        };
        for _ in 0..10 {
            assert!(!ensure_subscription_with(None, &refused.clock(), &dial));
        }
        assert_eq!(
            dials.get(),
            1,
            "ten batches, one attempt: the refusal is a terminal state"
        );
        // And one `Warn`: the panel already shows the reason.
        let logs = failure_logs(&refused.host);
        assert_eq!(logs.len(), 1, "{logs:?}");
        assert_eq!(logs[0].0, LogLevel::Warn);
        assert_eq!(stats().state, Some(State::Denied));
    }

    /// The bug as the real machine showed it: `handle_events` is called once per
    /// event batch, and every batch used to leave one more failure line in the
    /// host log. Ten batches must leave one.
    ///
    /// This walks the production entry, where the dial cannot be injected, so it
    /// reads the log rather than counting attempts; the attempt count itself is
    /// what [`a_refused_grant_is_not_retried_on_every_event`] measures. Every
    /// real attempt writes exactly one line (a `Warn`, or a `Debug` once the
    /// reason is known), so the two readings agree.
    #[test]
    fn handle_events_leaves_one_failure_line_not_one_per_batch() {
        // The plain lock (the slot is process-wide); `bridge::test_guard()` would
        // reset the bridge before any host is installed.
        let _lock = crate::views::test_state_lock();
        let host = MockHost::install().with_capabilities(&["project.read", "events"]);
        reset_for_tests();
        let mut plugin = crate::Main;
        // Ten batches, as many `handle_events` calls as the host would deliver
        // while the grant is missing.
        for _ in 0..10 {
            openidea_plugin::Plugin::handle_events(
                &mut plugin,
                &[Event::Scheduled],
                &host.invocation(),
            );
        }
        let logs = failure_logs(&host);
        assert_eq!(logs.len(), 1, "{logs:?}");
        // A `Warn`, and nothing at all after it: no batch re-asked the host.
        assert_eq!(logs[0].0, LogLevel::Warn);
        assert_eq!(stats().state, Some(State::Denied));
    }

    /// Lane capture-auto-on-run + the throttle: the console source must repaint on
    /// **every** throttle window, not only on the first line — the rows land in
    /// the panel buffer (`append_text`), and without a `refresh_view` the webview
    /// keeps showing the empty state. The bug H8 hit on a real machine (rows in
    /// the buffer, `rows=0` in the DOM); [`a_console_burst_is_drawn_by_the_deferred_refresh_beat`]
    /// covers the other half of it, a burst that ends inside one window.
    #[test]
    fn console_batches_repaint_the_panel_after_the_first_line() {
        let _lock = crate::views::test_state_lock();
        let host = MockHost::install().with_capabilities(&["run.output"]);
        reset_for_tests();
        // The switch is what gates the console feed; a real click sets it too.
        crate::commands::capture_start::note_user_start();
        let first = other(
            EVENT_KIND,
            &body("run-1", "stdout", "==>  Preparing: SELECT 1\n"),
        );
        assert!(on_event(&first, &here()));
        // Past the 250 ms throttle window, so the second batch is a new window.
        std::thread::sleep(std::time::Duration::from_millis(300));
        let second = other(
            EVENT_KIND,
            &body("run-1", "stdout", "==>  Preparing: SELECT 2\n"),
        );
        assert!(on_event(&second, &here()));
        let refreshed = host.refreshed_views();
        let ours = refreshed
            .iter()
            .filter(|view| view.as_str() == log_panel::VIEW_ID)
            .count();
        assert!(
            ours >= 2,
            "the second batch must repaint too, not just the first line: {refreshed:?}"
        );
    }

    /// The ladder: the first refusal waits 5 s, the next 30 s, the third and
    /// every later one 2 min. The clock is moved to each tier's edge, so the
    /// retry moments are values this test states rather than waits for.
    #[test]
    fn the_retry_backs_off_5s_30s_2min() {
        let refused = Refused::new();
        let dials = std::cell::Cell::new(0);
        let dial = || {
            dials.set(dials.get() + 1);
            host::subscribe(EventKind::RunOutput)
        };
        let attempt = || ensure_subscription_with(None, &refused.clock(), &dial);
        let refused_at = |ms: u64| {
            refused.advance(ms);
            // Not yet: one millisecond short of the tier.
            refused.now.set(refused.now.get() - 1);
            assert!(!attempt(), "a retry fired before its tier elapsed");
            refused.now.set(refused.now.get() + 1);
        };

        // 1st attempt at t=0 (the frozen clock's start).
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

    /// A failure that is not a denial (an older host, a refused kind) is a
    /// terminal state with the same backoff, not a per-batch retry either.
    #[test]
    fn a_failed_subscription_backs_off_like_a_denied_one() {
        let refused = Refused::new();
        let dials = std::cell::Cell::new(0);
        let dial = || {
            dials.set(dials.get() + 1);
            Err(Error::Invalid(
                "no event kind run-output in this OpenIDEA".to_owned(),
            ))
        };
        for _ in 0..10 {
            assert!(!ensure_subscription_with(None, &refused.clock(), &dial));
        }
        assert_eq!(dials.get(), 1);
        assert_eq!(stats().state, Some(State::Failed));
        assert_eq!(failure_logs(&refused.host).len(), 1);
    }

    /// The log stays quiet while the same reason comes back: the first refusal
    /// is a `Warn`, a retry that is refused for the same reason drops to
    /// `Debug`, and a new reason is `Warn` again.
    #[test]
    fn the_same_reason_is_reported_once_at_warn() {
        let refused = Refused::new();
        let dial = || host::subscribe(EventKind::RunOutput);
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
        assert!(!ensure_subscription_with(None, &refused.clock(), &|| Err(
            Error::Invalid("host out of event slots".to_owned())
        )));
        refused.advance(RETRY_BACKOFF_MS[2]);
        assert!(!ensure_subscription_with(None, &refused.clock(), &|| Err(
            Error::Invalid("host out of event slots".to_owned())
        )));
        let tail: Vec<LogLevel> = failure_logs(&refused.host)[3..]
            .iter()
            .map(|(level, _)| *level)
            .collect();
        assert_eq!(tail, [LogLevel::Warn, LogLevel::Debug]);
    }

    /// A success ends the ladder. What is left of the refusals is cleared on the
    /// spot: `failures`, the pending `retry_at` and the remembered reason all go
    /// back to a fresh slot's values.
    ///
    /// (The *next* refusal's tier is not observable in this process, and does
    /// not need to be: a live subscription is final here, and when the host
    /// withdraws a grant it destroys the instance, which takes this slot with
    /// it. So the ladder a rebuilt instance starts from is always the first
    /// tier — by construction, not by state left over.)
    #[test]
    fn a_successful_retry_zeroes_the_backoff() {
        let refused = Refused::new();
        // Climb to the cap on refusals, so there is a ladder to zero.
        for wait in [0, 5_000, 30_000, 120_000] {
            refused.advance(wait);
            assert!(!ensure_subscription_with(None, &refused.clock(), &|| Err(
                Error::Denied(CAPABILITY.to_owned())
            )));
        }
        {
            let current = slot();
            assert_eq!(current.retry.failures(), 4, "four refusals were counted");
            assert_eq!(
                current.retry.retry_at(),
                Some(refused.now.get() + RETRY_BACKOFF_MS[2]),
                "a fifth try is pending on the cap"
            );
            assert!(
                current.retry.reported().is_some(),
                "the reason is remembered"
            );
        }

        // The grant lands, inside the pending tier: an ordinary call would still
        // wait, but the host restarts the plugin and `activate` comes with the
        // grant in its context, which drops the wait and the retry succeeds.
        assert!(!ensure_subscription_with(
            None,
            &refused.clock(),
            &|| Ok(())
        ));
        assert!(
            ensure_subscription_with(Some(true), &refused.clock(), &|| Ok(())),
            "the activation that carries the grant tries at once"
        );
        assert_eq!(stats().state, Some(State::Waiting));
        {
            let current = slot();
            assert_eq!(current.retry.failures(), 0);
            assert_eq!(
                current.retry.retry_at(),
                None,
                "nothing is pending any more"
            );
            assert_eq!(current.retry.reported(), None, "the reason is forgotten");
            assert_eq!(current.detail, None);
        }
        // And a live subscription is not re-asked for, whatever the dial says.
        assert!(!ensure_subscription_with(None, &refused.clock(), &|| {
            panic!("a live subscription must not dial the host again")
        }));
    }

    // -- a late grant -------------------------------------------------------

    /// The grant change has no event of its own (API 1.21): what the host does
    /// is stop the instance and start it again, so `activate` runs with a
    /// context that now lists `run.output`. That is the signal, and it must not
    /// wait for the backoff: the user just ticked the box.
    #[test]
    fn a_late_grant_recovers() {
        let refused = Refused::new();
        // Refused at activation, as on a host that withheld the grant.
        let denied = Context {
            capabilities: vec!["project.read".to_owned(), "events".to_owned()],
            ..Context::default()
        };
        assert!(!ensure_subscription_at_activate(&denied));
        assert_eq!(stats().state, Some(State::Denied));
        // Well inside the first tier: an ordinary call stays put.
        refused.advance(1_000);
        assert!(!ensure_subscription());

        // The user ticks `run.output`; the host restarts the plugin and
        // `activate` runs again, now with the grant in its context.
        let granted = Context {
            capabilities: vec![
                "project.read".to_owned(),
                "events".to_owned(),
                CAPABILITY.to_owned(),
            ],
            ..Context::default()
        };
        // The host would grant it by now; the mock's ledger is what
        // `host::subscribe` asks.
        let _granted_host =
            MockHost::install().with_capabilities(&["project.read", "events", "run.output"]);
        assert!(
            ensure_subscription_at_activate(&granted),
            "a granted activation subscribes at once, backoff or not"
        );
        assert_eq!(stats().state, Some(State::Waiting));
        assert!(subscribed());
        // And the ladder is forgotten: the next refusal starts at 5 s.
        assert_eq!(slot().retry.failures(), 0);
        assert_eq!(slot().retry.retry_at(), None);
    }

    /// The same recovery through `Plugin::activate`, which is the path the
    /// host really takes after a grant change.
    #[test]
    fn a_reactivation_after_the_grant_subscribes_at_once() {
        // The plain lock, not `bridge::test_guard()`: that one resets the
        // bridge, which dials the host — and no host is installed yet here.
        let _lock = crate::views::test_state_lock();
        let mut plugin = crate::Main;
        // Denied: the instance was built without the grant.
        {
            let host = MockHost::install().with_capabilities(&["project.read", "events"]);
            reset_for_tests();
            openidea_plugin::Plugin::activate(&mut plugin, &host.context("plugin")).unwrap();
            assert_eq!(stats().state, Some(State::Denied));
        }
        // Granted: the host rebuilt the instance, so `activate` runs again.
        {
            let host =
                MockHost::install().with_capabilities(&["project.read", "events", "run.output"]);
            openidea_plugin::Plugin::activate(&mut plugin, &host.context("plugin")).unwrap();
            assert_eq!(
                stats().state,
                Some(State::Waiting),
                "the backoff must not hold back a granted activation"
            );
            assert!(
                host.subscriptions().contains(&EventKind::RunOutput),
                "the host recorded the subscription"
            );
        }
    }

    /// An activation whose context does **not** carry the grant is not a
    /// licence to dial: the backoff still holds there.
    #[test]
    fn an_activation_without_the_grant_keeps_the_backoff() {
        let refused = Refused::new();
        assert!(!ensure_subscription_at_activate(&Context {
            capabilities: vec!["events".to_owned()],
            ..Context::default()
        }));
        let dials = std::cell::Cell::new(0);
        refused.advance(1_000);
        for _ in 0..5 {
            assert!(!ensure_subscription_with(None, &refused.clock(), &|| {
                dials.set(dials.get() + 1);
                Err(Error::Denied(CAPABILITY.to_owned()))
            }));
        }
        assert_eq!(dials.get(), 0, "still inside the first tier");
    }

    // -- capability and trust ----------------------------------------------

    #[test]
    fn a_granted_capability_subscribes() {
        // The slot is process-wide: the lock keeps the other slot tests out.
        let _lock = crate::views::test_state_lock();
        let host = MockHost::install().with_capabilities(&["project.read", "events", "run.output"]);
        reset_for_tests();
        assert!(ensure_subscription(), "the first call subscribes");
        assert!(
            host.subscriptions().contains(&EventKind::RunOutput),
            "the host recorded the subscription"
        );
        assert_eq!(stats().state, Some(State::Waiting));
        assert!(!ensure_subscription(), "the second call is a no-op");
    }

    // -- lane capture-auto-on-run: the console follows the capture button ------

    /// Plan §4.7 choice A: with capture off, console text does not become rows.
    ///
    /// This was the second way the panel "looked like capture turned itself on":
    /// the button said 捕捉 and SQL kept appearing, because `on_event` fed the
    /// panel unconditionally. The subscription itself is untouched — it is what
    /// delivers the run signal that starts capture.
    ///
    /// Asserted through `on_event`, i.e. the real gate, and with the panel buffer
    /// as the observable: a local sink would prove `on_event_with` works but not
    /// that `on_event` passes the gate in.
    #[test]
    fn console_text_does_not_become_rows_while_capture_is_off() {
        let _lock = crate::views::test_state_lock();
        let host = MockHost::install().with_capabilities(&["project.read", "events", "run.output"]);
        crate::capture::bridge::reset_capture_for_tests();
        reset_for_tests();
        crate::views::log_panel::clear();

        // Capture off (a fresh process): the subscription is fine, the rows are
        // not.
        assert!(ensure_subscription(), "the console itself is subscribed");
        assert!(
            !crate::commands::capture_start::console_capture_on(),
            "a fresh process has no capture running"
        );
        assert!(on_event(
            &other(
                EVENT_KIND,
                &body(
                    "run-1",
                    "stdout",
                    "Preparing: SELECT 1\nParameters: 1(Integer)\n"
                ),
            ),
            &here()
        ));
        assert!(
            crate::views::log_panel::snapshot().entries.is_empty(),
            "capture is off, so nothing may reach the list"
        );
        let stats = stats();
        assert!(stats.suppressed > 0, "the drop is counted: {stats:?}");
        assert_eq!(stats.chunks, 0, "nothing was fed to the parser");

        // Capture on: the same chunk becomes a row.
        crate::commands::capture_start::note_user_start();
        assert!(on_event(
            &other(
                EVENT_KIND,
                &body(
                    "run-1",
                    "stdout",
                    "Preparing: SELECT 1\nParameters: 1(Integer)\n"
                ),
            ),
            &here()
        ));
        assert_eq!(
            crate::views::log_panel::snapshot().entries.len(),
            1,
            "with capture on the console feeds the same buffer the agent feeds"
        );
        crate::views::log_panel::clear();
        reset_for_tests();
        let _ = host;
    }

    /// The degraded path's sentence is reachable from the slot: a refused
    /// subscription names the capability, so `bootstrap` can explain why the
    /// automatic start will never fire (plan §4.6, R1).
    #[test]
    fn a_refused_console_names_the_capability_it_needs() {
        let _lock = crate::views::test_state_lock();
        let _host = MockHost::install().with_capabilities(&["project.read", "events"]);
        reset_for_tests();
        assert_eq!(
            missing_capability(),
            Some(CAPABILITY.to_owned()),
            "before any attempt the grant is what is missing"
        );
        assert!(!ensure_subscription());
        assert_eq!(
            missing_capability(),
            Some(CAPABILITY.to_owned()),
            "a refusal names the grant to ask for"
        );
        reset_for_tests();
        let _host =
            MockHost::install().with_capabilities(&["project.read", "events", "run.output"]);
        assert!(ensure_subscription());
        assert_eq!(
            missing_capability(),
            None,
            "a live console has nothing missing"
        );
        reset_for_tests();
    }

    /// H8, the real-machine reading: 120 chunks / 771 lines in the buffer,
    /// `suppressed=0`, and the panel drew `rows=0`.
    ///
    /// The rows were never missing — the panel was never asked to draw them
    /// again. The console channel has no page-side tick (`capture-poll` runs
    /// only while the agent channel is connected), so a batch that lands inside
    /// the throttle window is merged into `pending` and needs the host's refresh
    /// beat to flush it. This drives a burst that ends inside one window and
    /// asserts that the panel is repainted **after** the burst, with no console
    /// event behind it, and that the frame the repaint builds carries the rows.
    #[test]
    fn a_console_burst_is_drawn_by_the_deferred_refresh_beat() {
        let _lock = crate::views::test_state_lock();
        let host = MockHost::install().with_capabilities(&["run.output", "project.read", "events"]);
        host.set_project_root(Some("/project"));
        crate::views::log_panel::reset_for_tests();
        crate::capture::bridge::reset_capture_for_tests();
        reset_for_tests();
        crate::commands::capture_start::note_user_start();
        let mut plugin = crate::Main;

        // 40 statements = 120 lines in 12 chunks: the whole burst lands inside
        // the throttle window, as the real run's console did.
        let text = demo_burst(40);
        for chunk in chunks_of(&text, 12) {
            let event = other(EVENT_KIND, &body("run-1", "stdout", &chunk));
            assert!(
                on_event(&event, &here()),
                "the console chunk feeds: {event:?}"
            );
        }

        // The buffer holds the whole burst and the parser turns it into rows —
        // the data path is sound; only the repaint was missing.
        assert_eq!(stats().lines, 120, "the burst's lines: {:?}", stats());
        assert!(
            crate::views::log_panel::snapshot().entries.len() >= 40,
            "the parser produces the rows from the console text"
        );
        // The first chunk repaints at once; the rest of the burst is merged.
        assert_eq!(
            host.timers().get(REFRESH_TIMER_ID),
            Some(&REFRESH_BEAT_MS),
            "the merged batch must ask the host for a beat: {:?}",
            host.timers()
        );
        let repaints_after_burst = host.refreshed_views().len();
        assert!(repaints_after_burst > 0, "the first batch repaints");

        // The host fires the beat, with no console event behind it: the repaint
        // arrives after the burst, not on the first line. The beat is a 250 ms
        // `host::schedule`, so the wait is the window's own length.
        std::thread::sleep(std::time::Duration::from_millis(300));
        let event = host
            .fire_timer(REFRESH_TIMER_ID)
            .expect("the merged batch armed a beat");
        assert!(
            matches!(&event, openidea_plugin::Event::Timer(id) if id == REFRESH_TIMER_ID),
            "fire_timer returned {event:?}"
        );
        openidea_plugin::Plugin::handle_events(&mut plugin, &[event], &host.invocation());
        assert!(
            host.refreshed_views().len() > repaints_after_burst,
            "the merged batch must repaint after the burst: {:?}",
            host.refreshed_views()
        );

        // And that repaint is the frame the host renders, which carries rows.
        crate::views::log_panel::render_panel();
        let frame = crate::views::log_panel::test_support::state_of(&host);
        let rows = frame["rows"].as_array().map_or(0, Vec::len);
        assert!(
            rows > 0,
            "the repainted frame is empty: rows={rows} counts={}",
            frame["counts"]
        );
        assert_eq!(
            frame["counts"]["total"], 40,
            "every statement of the burst is a row"
        );
        // The beat does not leave itself behind: it fires into a finished batch.
        assert!(
            !host.timers().contains_key(REFRESH_TIMER_ID),
            "a beat for a finished batch stays armed: {:?}",
            host.timers()
        );

        crate::views::log_panel::clear();
        reset_for_tests();
    }

    /// The beat flushes a merged window; it does not repaint per chunk.
    ///
    /// Two properties the throttle owns, which the beat must not weaken: a burst
    /// inside one window asks the host for **one** beat — a batch that lands while
    /// the beat is pending adds to `pending` and does not arm a second — and a
    /// beat that flushed everything leaves no beat behind, so an idle console
    /// holds no timer at all.
    #[test]
    fn the_deferred_beat_repaints_once_per_window_and_does_not_spin() {
        let _lock = crate::views::test_state_lock();
        let host = MockHost::install().with_capabilities(&["run.output"]);
        reset_for_tests();
        crate::commands::capture_start::note_user_start();

        let text = demo_burst(20);
        for chunk in chunks_of(&text, 8) {
            on_event(
                &other(EVENT_KIND, &body("run-1", "stdout", &chunk)),
                &here(),
            );
        }
        // One window, eight chunks: one repaint (the first chunk) and one beat.
        let repaints = host.refreshed_views().len();
        assert_eq!(
            host.timers().get(REFRESH_TIMER_ID),
            Some(&REFRESH_BEAT_MS),
            "{:?}",
            host.timers()
        );

        // More chunks inside the same window: still one beat, still no extra
        // repaint — the beat behind it is not re-armed and the window is still
        // open.
        let more = demo_burst(4);
        on_event(&other(EVENT_KIND, &body("run-1", "stdout", &more)), &here());
        assert_eq!(
            host.refreshed_views().len(),
            repaints,
            "a batch inside the window must not repaint on its own"
        );
        assert_eq!(
            host.timers().len(),
            1,
            "the pending beat was re-armed for the same window: {:?}",
            host.timers()
        );

        // The beat flushes exactly one repaint and then clears itself. The beat
        // fires a window after it was armed, so the wait is the window's length.
        std::thread::sleep(std::time::Duration::from_millis(300));
        let event = host
            .fire_timer(REFRESH_TIMER_ID)
            .expect("the merged batch armed a beat");
        let openidea_plugin::Event::Timer(id) = event else {
            panic!("fire_timer returned {event:?}");
        };
        assert!(on_timer(&id), "the beat is ours");
        assert_eq!(
            host.refreshed_views().len(),
            repaints + 1,
            "one beat, one repaint"
        );
        assert!(
            host.timers().is_empty(),
            "a finished batch left a beat behind: {:?}",
            host.timers()
        );
        assert!(
            host.fire_timer(REFRESH_TIMER_ID).is_none(),
            "the beat was re-armed for a batch that was already flushed"
        );
    }

    /// A beat for a foreign id is left alone: the ladder owns its own id, and the
    /// router in `handle_events` asks each of them in turn.
    ///
    /// The slot is process-wide, so this reset has to hold the shared lock like
    /// every other test that touches it. Without it the reset landed **inside**
    /// another test's burst and zeroed its counters mid-stream
    /// (`a_console_burst_is_drawn_by_the_deferred_refresh_beat` read `chunks: 11,
    /// lines: 111` instead of 12/120, intermittently, ~1 full-suite run in 2).
    #[test]
    fn a_foreign_refresh_beat_id_is_not_ours() {
        let _lock = crate::views::test_state_lock();
        reset_for_tests();
        assert!(!on_timer(crate::capture::retry::TIMER_ID));
        assert!(!on_timer("something.else"));
    }

    /// While the panel is paused nothing is armed: [`RefreshState::tick`]
    /// refuses to refresh while paused and the resume path pushes the whole
    /// frame, so a beat here would spend a host timer every window for nothing.
    /// The next batch after the resume arms one again.
    #[test]
    fn a_paused_panel_does_not_arm_the_refresh_beat() {
        let _lock = crate::views::test_state_lock();
        let host = MockHost::install().with_capabilities(&["run.output"]);
        reset_for_tests();
        crate::views::log_panel::reset_for_tests();
        crate::commands::capture_start::note_user_start();
        crate::views::log_panel::set_paused(true);

        on_event(
            &other(
                EVENT_KIND,
                &body("run-1", "stdout", "==>  Preparing: SELECT 1 FROM dual\n"),
            ),
            &here(),
        );
        assert!(
            !crate::views::log_panel::snapshot().entries.is_empty(),
            "capture on: the paused panel still buffers the text"
        );
        assert!(
            host.timers().is_empty(),
            "a paused panel asked the host for a beat"
        );

        // Resume, then a new batch: the window's beat is armed again.
        crate::views::log_panel::set_paused(false);
        on_event(
            &other(
                EVENT_KIND,
                &body("run-1", "stdout", "==>  Preparing: SELECT 2 FROM dual\n"),
            ),
            &here(),
        );
        assert_eq!(
            host.timers().get(REFRESH_TIMER_ID),
            Some(&REFRESH_BEAT_MS),
            "{:?}",
            host.timers()
        );

        crate::views::log_panel::clear();
        reset_for_tests();
    }

    #[test]
    fn a_refused_grant_is_a_silent_off_switch() {
        // No `run.output` in the ledger: the subscription is refused, nothing
        // panics, nothing is fed, and the panel has a reason to print.
        let _lock = crate::views::test_state_lock();
        let host = MockHost::install().with_capabilities(&["project.read", "events"]);
        reset_for_tests();
        assert!(!ensure_subscription());
        assert!(
            !host.subscriptions().contains(&EventKind::RunOutput),
            "a refused subscription must not be recorded"
        );
        let stats = stats();
        assert_eq!(stats.state, Some(State::Denied));
        assert_eq!(State::Denied.reason_key(), Some(KEY_DENIED));
        assert_eq!(stats.chunks, 0);
        // And an event that somehow still arrives is handled, not fed — and
        // nothing panics either way.
        let (handled, fed) = feed(
            false,
            &other(
                EVENT_KIND,
                &body("run-1", "stdout", "Preparing: SELECT 1\n"),
            ),
        );
        assert!(handled);
        assert!(
            fed.contains("Preparing: SELECT 1"),
            "the event still feeds: {fed:?}"
        );
    }

    #[test]
    fn another_event_kind_is_left_alone() {
        let (handled, fed) = feed(false, &other("run-started", "{\"id\":\"run-1\"}"));
        assert!(!handled);
        assert!(fed.is_empty());
        let (handled, fed) = feed(false, &Event::Scheduled);
        assert!(!handled);
        assert!(fed.is_empty());
    }

    // -- the priority rule --------------------------------------------------

    #[test]
    fn the_agent_channel_wins_and_the_console_copy_is_counted_not_fed() {
        let _lock = crate::views::test_state_lock();
        reset_for_tests();
        // The first fed line calls `host::refresh_view`, which needs a host.
        let _host = MockHost::install();
        let payload = body(
            "run-1",
            "stdout",
            "==>  Preparing: SELECT 1 FROM dual\n==> Parameters: \n",
        );
        // Agent connected: the console copy would be a duplicate row.
        let (handled, fed) = feed(true, &other(EVENT_KIND, &payload));
        assert!(handled);
        assert!(fed.is_empty(), "suppressed, got {fed:?}");
        assert_eq!(stats().suppressed, 1);
        assert_eq!(stats().chunks, 0);
        // Agent gone: the same event now feeds.
        let (handled, fed) = feed(false, &other(EVENT_KIND, &payload));
        assert!(handled);
        assert!(fed.contains("Preparing: SELECT 1"), "{fed:?}");
        assert_eq!(stats().chunks, 1);
        assert_eq!(stats().state, Some(State::Receiving));
    }

    #[test]
    fn the_non_application_streams_are_counted_as_skipped() {
        let _lock = crate::views::test_state_lock();
        reset_for_tests();
        // A host so that, if the filter ever regressed, the failure is the
        // assertion below rather than a missing-host panic.
        let _host = MockHost::install();
        for stream in ["system", "console", "telemetry"] {
            let (handled, fed) = feed(
                false,
                &other(
                    EVENT_KIND,
                    &body("run-1", stream, "Process finished with exit code 0\n"),
                ),
            );
            assert!(handled);
            assert!(
                fed.is_empty(),
                "host chrome never reaches the parser: {fed:?}"
            );
        }
        assert_eq!(stats().skipped, 3);
        assert_eq!(stats().chunks, 0);
    }
}
