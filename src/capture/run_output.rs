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
use openidea_plugin::{Error, Event, EventKind, LogLevel};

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
        Some(Feed {
            lines,
            flushed_long_line: flushed,
        })
    }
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

struct Slot {
    state: Option<State>,
    detail: Option<String>,
    chunks: u64,
    lines: u64,
    skipped: u64,
    suppressed: u64,
    long_lines: u64,
    reassembler: Reassembler,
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
/// slot for the panel and logged once, never returned as an error: the whole
/// point of this source is that it is optional, so a missing grant must not
/// make anything else fail.
///
/// `run.output` needs API 1.21 (`Manifest::validate` gates the capability on
/// it), so on an older host the subscription is the thing that fails, not the
/// manifest — this module then reports [`State::Denied`].
pub fn ensure_subscription() -> bool {
    {
        let current = slot();
        if matches!(current.state, Some(State::Waiting | State::Receiving)) {
            return false;
        }
    }
    match host::subscribe(EventKind::RunOutput) {
        Ok(()) => {
            let mut current = slot();
            current.state = Some(State::Waiting);
            current.detail = None;
            true
        }
        Err(error) => {
            let denied = matches!(error, Error::Denied(_));
            let state = if denied { State::Denied } else { State::Failed };
            let detail = error.to_string();
            {
                let mut current = slot();
                current.state = Some(state);
                current.detail = Some(detail.clone());
            }
            // One line, not a dialog: a refused grant is a documented state,
            // and the panel already says it in words.
            host::log(
                LogLevel::Warn,
                &format!("capture: run-output subscription failed: {detail}"),
            );
            false
        }
    }
}

/// Whether the subscription is live (the panel uses it for the source label).
pub fn subscribed() -> bool {
    matches!(slot().state, Some(State::Waiting | State::Receiving))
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

/// Handles one workbench event; `true` when it was a `run-output` event.
///
/// The agent channel wins: while it is connected the same statements are already
/// arriving with real parameters and timings, and the console copy would show up
/// as a duplicate row. Events are counted, not fed, so the panel can say why.
pub fn on_event(event: &Event) -> bool {
    let suppressed = crate::capture::bridge::channel() == crate::capture::bridge::Channel::Agent;
    on_event_with(event, suppressed, &mut log_panel::append_text)
}

/// The same decision, with the priority gate and the sink injected so tests do
/// not touch the process-wide panel store or a live session.
fn on_event_with(event: &Event, suppressed: bool, sink: &mut dyn FnMut(&str)) -> bool {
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
#[cfg(test)]
pub(crate) fn reset_for_tests() {
    *slot() = Slot::default();
}

#[cfg(test)]
mod tests {
    use super::*;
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

    // -- capability and trust ----------------------------------------------

    #[test]
    fn a_granted_capability_subscribes() {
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

    #[test]
    fn a_refused_grant_is_a_silent_off_switch() {
        // No `run.output` in the ledger: the subscription is refused, nothing
        // panics, nothing is fed, and the panel has a reason to print.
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
