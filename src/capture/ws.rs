//! Loopback WebSocket consumer for agent-captured SQL events (T4-3).
//!
//! The IDE sandbox has no raw socket, so the capture chain reaches a Java agent
//! through `host::WebSocket` (API 1.6, `net.websocket-connect`). This module
//! keeps the testable policy (URL rules, frame decoding, bounded staging queue,
//! connection budget, reconnect schedule) separate from the thin host wrapper.
//!
//! Wire contract with the agent (`sub-projects/sql-visualizer-agent`, T4-1):
//!
//! - every frame is UTF-8 JSON text;
//! - an event frame is `{"cmd":1,"body":"<the exact JSON body TCP sent>"}`, so
//!   the event payload is byte-identical to the TCP transport and its semantics
//!   do not change (`{"sql":…,"ts":…,"dn":…,"p":…,…}`); `dn` is **nanoseconds**
//!   and keeps its sub-millisecond part here, because a statement that took
//!   0.4 ms is timed, not untimed;
//! - a canonical flat frame `{"id":…,"timestamp_ms":…,"sql":…,"params":…,
//!   "duration_ms":…,"source":…,"error":…,"url":…}` is accepted too, for
//!   producers that emit the projection directly. `url` is the `connect` URL the
//!   agent writes on every event; it is the only source of the row's
//!   target-database badge ([`crate::core::dialect::jdbc_url`]);
//! - control frames (`cmd` 2 heartbeat, 4 hello, 5 config ack) carry no SQL and
//!   are reported as controls, never as events. Two of them say something about
//!   the agent itself, so their bodies are read: the heartbeat's counters
//!   ([`AgentHealth`]) and the hello's pid (identity — which process on this
//!   machine is actually attached).
//!
//! Bounds (all explicit, never "pretend it was sent"):
//!
//! | bound | value |
//! | --- | --- |
//! | open connections | [`MAX_CONNECTIONS`] (8) |
//! | staging frames | [`MAX_QUEUED_FRAMES`] (256) |
//! | staging bytes | [`MAX_QUEUE_BYTES`] (8 MiB) |
//! | one frame | [`MAX_FRAME_BYTES`] (1 MiB) |

use std::collections::VecDeque;

use openidea_plugin::Error;
use openidea_plugin::host::{self, Project, WebSocket, WebSocketRequest};
use serde::{Deserialize, Serialize};
use serde_json::Value;

/// A plugin may hold eight background WebSockets (SDK `WebSocket::connect`).
pub const MAX_CONNECTIONS: usize = 8;
/// Frames the consumer may stage before it starts rejecting.
pub const MAX_QUEUED_FRAMES: usize = 256;
/// Most frames one `host::WebSocket::drain` may ask for.
///
/// The host refuses a larger request instead of clamping it: `drain()` answers
/// `invalid drain limit` for `limit == 0 || limit > DRAIN_BATCH`, and
/// `DRAIN_BATCH` is **32** (`crates/ide-host/src/plugins/websocket.rs`). Asking
/// for our own larger queue size therefore failed **every** drain, which left
/// the panel showing a healthy connection and zero rows forever — the failure
/// only became visible once the drain error was reported to the Output channel.
pub const HOST_DRAIN_LIMIT: usize = 32;
/// Rounds of `drain` one poll may make, so a backlog catches up without
/// holding the plugin for more than a few host calls.
pub const MAX_DRAIN_ROUNDS: usize = 8;
/// Bytes the consumer may stage (frames + payloads) before it starts rejecting.
pub const MAX_QUEUE_BYTES: usize = 8 * 1024 * 1024;
/// Largest single frame accepted. A larger frame is rejected, not truncated.
pub const MAX_FRAME_BYTES: usize = 1024 * 1024;

/// The `limit` to hand `host::WebSocket::drain`: its own batch cap, never our
/// queue size.
fn drain_request(limit: u32) -> u32 {
    limit.clamp(1, HOST_DRAIN_LIMIT as u32)
}

/// `cmd` values shared with the agent's `EventBus`.
pub const CMD_EVENT: i64 = 1;
pub const CMD_HEARTBEAT: i64 = 2;
pub const CMD_CONFIG: i64 = 3;
pub const CMD_HELLO: i64 = 4;
pub const CMD_CONFIG_ACK: i64 = 5;

/// Message keys this module returns; the locale files map them (T4-2).
pub const KEY_BAD_URL: &str = "capture.ws.bad_url";
pub const KEY_TOO_MANY: &str = "capture.ws.too_many";
pub const KEY_HOST: &str = "capture.ws.host_error";
pub const KEY_GIVE_UP: &str = "capture.ws.give_up";
/// The host refused the dial because a capability was not granted. Unlike a
/// plain connection failure this never becomes "the application is not up
/// yet": no retry can succeed, so the panel must say so instead of waiting.
pub const KEY_DENIED: &str = "capture.start.denied";

/// What the agent says about itself in every `HEARTBEAT` body.
///
/// The agent counts what its weaving did (`weavable` / `woven` / `failed` /
/// `matched`), what it had to skip (`unmodifiable`, `skippedByVersion`) and why
/// it stopped on its own (`gate`: 1 = the CONFIG watchdog fired). Without these
/// numbers "connected but nothing captured" cannot be attributed: hooks that
/// never attached, hooks that attached but never fired, and a session the agent
/// stopped all look alike from the plugin side.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
pub struct AgentHealth {
    /// Classes whose bytecode the agent could rewrite.
    pub weavable: u64,
    /// Classes actually rewritten.
    pub woven: u64,
    /// Classes the rewrite failed on.
    pub failed: u64,
    /// Attach attempts that matched a hook target.
    pub matched: u64,
    /// Targets skipped because their module/class refused modification.
    pub unmodifiable: u64,
    /// Targets matched through an interface and woven that way.
    pub interface_woven: u64,
    /// Targets skipped because of the class-file version.
    pub skipped_by_version: u64,
    /// Whether the catch-all fallback is active (0/1).
    pub catch_all: u64,
    /// `0` = none, `1` = the CONFIG watchdog stopped capture.
    pub gate: u64,
    /// Events dropped after the agent's own overflow ledger gave up.
    pub dropped: u64,

    // ---- the heartbeat keys this side did not read (D-06b) -----------------
    //
    // The agent has always written them (`SenderLoop.heartbeatBody`); they were
    // dropped on arrival, which is why "connected but not one statement" could
    // not be told apart: a driver the whitelist does not know (`unreg`) and a
    // nested-depth leak (`nestStale`) both just looked like an empty panel.
    /// Targets matched through the interface fallback — the other half of
    /// `matched`, and the counter to compare `interface_woven` against.
    pub matched_by_interface: u64,
    /// Classes whose interface matched but whose driver is not on the agent's
    /// whitelist (comma-separated, at most 8, always present — empty when there
    /// are none). This is the "which driver is the next unknown one" answer.
    pub unreg: Vec<String>,
    /// Prepared-statement implementation classes the agent could not read a
    /// statement out of (comma-separated, at most 8). Pairs with the cumulative
    /// blind count on the agent side.
    pub blind: Vec<String>,
    /// Nested entries whose chain age was past the threshold — the direct
    /// reading of a depth leak (`nestSuppressed` alone is 0 for the "outermost
    /// frame itself was suppressed" shape).
    pub nest_stale: u64,
    /// Event-assembly failures swallowed by the agent's outer catch: the events
    /// that never became a frame at all.
    pub assemble_failures: u64,
}

impl AgentHealth {
    /// Reads a heartbeat body; a body without any known key is `None` so a
    /// foreign producer cannot fake health.
    pub fn from_body(body: &str) -> Option<Self> {
        let value: Value = serde_json::from_str(body).ok()?;
        let object = value.as_object()?;
        let num = |key: &str| object.get(key).and_then(Value::as_u64).unwrap_or(0);
        let known = [
            "weavable",
            "woven",
            "failed",
            "matched",
            "unmodifiable",
            "skippedByVersion",
            "gate",
            // D-06b: a body that carries only the new keys is still this
            // agent's heartbeat, so these count as known too.
            "matchedByInterface",
            "unreg",
            "blind",
            "nestStale",
            "assembleFailures",
        ];
        if !known.iter().any(|key| object.contains_key(*key)) {
            return None;
        }
        Some(Self {
            weavable: num("weavable"),
            woven: num("woven"),
            failed: num("failed"),
            matched: num("matched"),
            unmodifiable: num("unmodifiable"),
            interface_woven: num("interfaceWoven"),
            skipped_by_version: num("skippedByVersion"),
            catch_all: num("catchAll"),
            gate: num("gate"),
            dropped: num("dropped"),
            matched_by_interface: num("matchedByInterface"),
            unreg: name_list(object, "unreg"),
            blind: name_list(object, "blind"),
            nest_stale: num("nestStale"),
            assemble_failures: num("assembleFailures"),
        })
    }

    /// One line for the Output channel: the numbers a reader needs first.
    ///
    /// The D-06b counters are appended so the existing shape stays greppable;
    /// `unreg` / `blind` appear only when they name something — "empty" is the
    /// ordinary case and a trailing `unreg=` on every line is noise.
    pub fn summary(&self) -> String {
        let mut line = format!(
            "woven={} matched={} failed={} unmodifiable={} skippedByVersion={} catchAll={} gate={} dropped={} matchedByInterface={} nestStale={} assembleFailures={}",
            self.woven,
            self.matched,
            self.failed,
            self.unmodifiable,
            self.skipped_by_version,
            self.catch_all,
            self.gate,
            self.dropped,
            self.matched_by_interface,
            self.nest_stale,
            self.assemble_failures
        );
        for (label, names) in [("unreg", &self.unreg), ("blind", &self.blind)] {
            if !names.is_empty() {
                line.push_str(&format!(" {label}={}", names.join(",")));
            }
        }
        line
    }

    /// The agent stopped capture on its own because no `CONFIG` arrived.
    pub fn stopped_by_watchdog(&self) -> bool {
        self.gate == 1
    }
}

/// A comma-separated class-name list from a heartbeat body.
///
/// The agent writes these as one string (`unreg":"a.B,c.D"`, always present,
/// empty when there are none) because the IDE side scans the body without a
/// JSON parser. A JSON array is accepted too, so an agent that switches to one
/// needs no change here. Blank entries and blanks around them are dropped.
fn name_list(object: &serde_json::Map<String, Value>, key: &str) -> Vec<String> {
    match object.get(key) {
        Some(Value::String(text)) => text
            .split(',')
            .map(str::trim)
            .filter(|name| !name.is_empty())
            .map(str::to_owned)
            .collect(),
        Some(Value::Array(items)) => items
            .iter()
            .filter_map(Value::as_str)
            .map(str::trim)
            .filter(|name| !name.is_empty())
            .map(str::to_owned)
            .collect(),
        _ => Vec::new(),
    }
}

/// One captured SQL event, as the agent sends it.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct CaptureEvent {
    /// Monotonic consumer-assigned id (`0` when the producer did not send one).
    #[serde(default)]
    pub id: u64,
    /// Epoch milliseconds at execute start.
    #[serde(default)]
    pub timestamp_ms: u64,
    #[serde(default)]
    pub sql: String,
    /// Parameter snapshots verbatim: `[index, value, type]` from the agent, or
    /// plain values from a canonical producer.
    #[serde(default)]
    pub params: Vec<Value>,
    /// Execution time in milliseconds, **sub-millisecond part kept**, or `None`
    /// when the producer reported no time at all.
    ///
    /// Three different facts used to share this one slot: "not measured"
    /// (`None`), "measured zero" and "measured 0.4 ms" — the last two both
    /// arrived as whole milliseconds and both collapsed to `0`. The agent
    /// measures with `System.nanoTime()` and always sends `dn` in nanoseconds,
    /// so the 0 was ours: `dn / 1_000_000` threw the fraction away, and the
    /// panel then drew `—` for a statement that had in fact been timed.
    #[serde(default)]
    pub duration_ms: Option<f64>,
    /// `file:line` (agent legacy keys `sf`/`sl`).
    #[serde(default)]
    pub source: String,
    #[serde(default)]
    pub error: Option<String>,
    /// The JDBC URL the agent connected with (`url` on the wire, written by
    /// `StatementHandler` on every event).
    ///
    /// This is the **only** source of the row's target-database badge: the
    /// reference plugin states the connection fact and never falls back to the
    /// configured dialect. It lives in the decoded event and nowhere else — the
    /// badge is derived once (`core::dialect::jdbc_url`) and only the sanitised
    /// string travels on, so the raw URL (which may carry credentials) never
    /// reaches the panel state, the log text, the history or an export.
    ///
    /// `None` for an older agent, a console log or a hand-pasted statement: the
    /// row then shows no badge at all.
    #[serde(default)]
    pub url: Option<String>,

    // ---- the seven keys the agent writes and this side used to drop (E-19 /
    // E-21, plan §4.4.6-4.1) ------------------------------------------------
    //
    // The agent has always sent these (`Jsons.writeEvent`); `decode_frame` read
    // eight keys and threw the rest away, so the information reached the plugin
    // and stopped there. They are all optional: a frame without the key (an
    // older agent, a console log, a hand-pasted statement) leaves `None`, which
    // is exactly the behaviour before this existed.
    /// `u` — rows the statement changed (`SqlEvent.updateCount`, written only
    /// when the driver reported one). `None` is "not reported", never 0.
    #[serde(default)]
    pub affected_rows: Option<i64>,
    /// `cands` — source candidates the agent found, in its own order: the
    /// fallback for when `sf`/`sl` cannot be resolved on this side.
    #[serde(default)]
    pub source_candidates: Vec<SourceCandidate>,
    /// `mk` — `{SimpleClass}#{method}` the agent attributed the statement to.
    #[serde(default)]
    pub method_key: Option<String>,
    /// `sd` — call-stack snapshot, at most 16 frames of `类#方法:行` separated by
    /// newlines (the agent's `stackDigest`).
    #[serde(default)]
    pub stack_digest: Option<String>,
    /// `th` — the thread that ran the statement. Two rows from one thread inside
    /// a short window is what an N+1 looks like.
    #[serde(default)]
    pub thread_name: Option<String>,
    /// `rt` — the request tag the agent's MDC carried (a trace/request id).
    #[serde(default)]
    pub request_tag: Option<String>,
    /// `c` — how many same-template events this one stands for. The agent writes
    /// the key only when it aggregated (`aggregatedCount > 1`), so a frame
    /// without it is **one** event, not zero.
    #[serde(default)]
    pub aggregated_count: u32,
    /// `ff` — the agent's **frame-fallback** mark (A8): this frame's main
    /// position is not the primary one, but the frame the agent fell back to
    /// after the user's registered frame-prefix filter blanked the primary
    /// (`SqlEvent.frameFallback`, written as `ff: 1` only when true —
    /// `Jsons.writeEvent`; the reference reads `(ff as number ?: 0) > 0`,
    /// `AgentEvent.kt:98-100`).
    ///
    /// `false` for a frame without the key (an older agent, a console log) and
    /// for a malformed value: the mark is an annotation on the position, never a
    /// reason to drop the statement.
    #[serde(default)]
    pub frame_fallback: bool,
}

impl CaptureEvent {
    /// How many events this one stands for: at least one.
    ///
    /// The agent's `c` is written only when it aggregated, so `0` (absent key)
    /// means one event. Read through this rather than the field, so a caller
    /// cannot accidentally count an ordinary event as zero.
    pub fn event_count(&self) -> u32 {
        self.aggregated_count.max(1)
    }
}

/// One `cands` entry: `[file, line, className, method]` (the agent appends
/// columns, so an older agent's 2-column entry still parses — `class_name` and
/// `method` stay `None`).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SourceCandidate {
    /// The file the agent attributed the statement to.
    #[serde(default)]
    pub file: String,
    /// 1-based line, `0` when the agent did not know one.
    #[serde(default)]
    pub line: u64,
    /// Declaring class, when the agent sent the third column.
    #[serde(default)]
    pub class_name: Option<String>,
    /// Method name, when the agent sent the fourth column.
    #[serde(default)]
    pub method: Option<String>,
}

/// What a single frame turned into.
///
/// `CaptureEvent` grew with the seven agent keys (lane L-D), so the `Event`
/// variant dwarfs the rest. The value is decoded and matched per frame — never
/// stored in a collection — so boxing would only add an allocation to the hot
/// path for no resident memory win.
#[allow(clippy::large_enum_variant)]
#[derive(Clone, Debug, PartialEq)]
pub enum FrameDecode {
    Event(CaptureEvent),
    /// The agent's `HELLO`: identity, not counters.
    ///
    /// The body is read for the pid so the panel can name the process actually
    /// attached (the reference plugin shows it, and without it "enhanced
    /// capture is on" cannot be told from "a different JVM is on that port").
    /// `pid` stays `None` when the body carries no usable number — an older
    /// agent, a foreign producer, or a value that is not a `u32` — and the
    /// frame is still a control frame, never [`FrameDecode::Bad`]: a missing
    /// pid is not a malformed frame.
    Hello {
        pid: Option<u32>,
    },
    /// A non-event frame (`cmd` heartbeat/config ack). Not a SQL event.
    Control {
        cmd: i64,
    },
    /// A malformed frame. The caller counts it and keeps going.
    Bad {
        reason: String,
    },
}

/// Why a frame was rejected before it entered the staging queue.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PushRejection {
    /// The frame alone exceeds [`MAX_FRAME_BYTES`].
    FrameTooLarge { size: usize, limit: usize },
    /// The staging queue already holds the maximum frames or bytes.
    QueueFull { frames: usize, bytes: usize },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PushOutcome {
    Queued,
    Rejected(PushRejection),
}

/// Bounded staging queue between the host's FIFO and the decoder.
#[derive(Debug, Default)]
pub struct FrameQueue {
    frames: VecDeque<Vec<u8>>,
    bytes: usize,
    rejected: u64,
}

impl FrameQueue {
    pub fn new() -> Self {
        Self::default()
    }

    /// Stages `frame`, or returns an explicit rejection. A rejected frame is
    /// never counted as delivered.
    pub fn push(&mut self, frame: Vec<u8>) -> PushOutcome {
        if frame.len() > MAX_FRAME_BYTES {
            self.rejected += 1;
            return PushOutcome::Rejected(PushRejection::FrameTooLarge {
                size: frame.len(),
                limit: MAX_FRAME_BYTES,
            });
        }
        if self.frames.len() >= MAX_QUEUED_FRAMES || self.bytes + frame.len() > MAX_QUEUE_BYTES {
            self.rejected += 1;
            return PushOutcome::Rejected(PushRejection::QueueFull {
                frames: self.frames.len(),
                bytes: self.bytes,
            });
        }
        self.bytes += frame.len();
        self.frames.push_back(frame);
        PushOutcome::Queued
    }

    pub fn pop(&mut self) -> Option<Vec<u8>> {
        let frame = self.frames.pop_front()?;
        self.bytes -= frame.len();
        Some(frame)
    }

    pub fn len(&self) -> usize {
        self.frames.len()
    }

    pub fn is_empty(&self) -> bool {
        self.frames.is_empty()
    }

    pub fn bytes(&self) -> usize {
        self.bytes
    }

    pub fn rejected(&self) -> u64 {
        self.rejected
    }
}

/// Decodes one UTF-8 frame into an event, a control frame, or a bad frame.
///
/// Never panics and never fails the stream: a bad frame is a value the caller
/// counts (`bad_frames`) and discards.
pub fn decode_frame(frame: &str) -> FrameDecode {
    let value: Value = match serde_json::from_str(frame) {
        Ok(value) => value,
        Err(err) => {
            return FrameDecode::Bad {
                reason: format!("invalid json: {err}"),
            };
        }
    };
    let object = match value.as_object() {
        Some(object) => object,
        None => {
            return FrameDecode::Bad {
                reason: "frame is not a JSON object".to_owned(),
            };
        }
    };
    if let Some(cmd) = object.get("cmd").and_then(Value::as_i64) {
        if cmd == CMD_HELLO {
            return FrameDecode::Hello {
                pid: hello_pid(object.get("body")),
            };
        }
        if cmd != CMD_EVENT {
            return FrameDecode::Control { cmd };
        }
        return match object.get("body") {
            Some(Value::String(body)) => decode_event_body(body),
            Some(body @ Value::Object(_)) => decode_canonical(body),
            _ => FrameDecode::Bad {
                reason: "event frame has no body".to_owned(),
            },
        };
    }
    decode_canonical(&value)
}

/// The pid out of a `HELLO` body, in either shape the wire allows.
///
/// The envelope embeds the body as a JSON **string** (`{"cmd":4,"body":
/// "{\"pid\":1234}"}`), but a producer that emits the projection directly may
/// put the object itself in `body`. Both are read; anything else — a missing
/// body, a body that is not JSON, a body that is not an object, a `pid` that is
/// not a non-negative integer fitting `u32` — is `None`. Nothing here fails the
/// frame: an older agent's hello simply carries no pid.
fn hello_pid(body: Option<&Value>) -> Option<u32> {
    let body = body?;
    let parsed;
    let object = match body {
        Value::String(text) => {
            parsed = serde_json::from_str::<Value>(text).ok()?;
            parsed.as_object()?
        }
        other => other.as_object()?,
    };
    // `as_u64` rejects negatives, fractions and strings; `try_from` rejects
    // anything above `u32::MAX` (a pid is a 32-bit value on every platform we
    // run on, and a larger number is not one).
    u32::try_from(object.get("pid")?.as_u64()?).ok()
}

/// Builds the agent envelope `{"cmd":…,"body":…}` used for control frames the
/// plugin sends (CONFIG). The body is embedded as a JSON string, so it stays
/// byte-identical to what the TCP transport would have carried.
///
/// **The key order is part of the protocol.** The agent parses this by hand
/// (`WsFrameCodec.decodeEnvelope`): it finds `"cmd":`, reads the number, then
/// looks for `"body":` *after* those digits. `serde_json::json!` builds a
/// `BTreeMap` here (the `preserve_order` feature is off), so the generic form
/// emitted `{"body":…,"cmd":…}` — alphabetically sorted — and the agent dropped
/// every CONFIG frame with `无法解析入站 WS 信封`. That looked like "connected
/// but capturing nothing", with only the 15s watchdog to show for it. Build the
/// string in the documented order instead of trusting a map's ordering.
pub fn encode_envelope(cmd: i64, body: &str) -> String {
    // `to_string` on a &str only fails on an allocation error; an empty string
    // is still a valid envelope, so a fallback cannot corrupt the framing.
    let quoted = serde_json::to_string(body).unwrap_or_else(|_| "\"\"".to_owned());
    format!("{{\"cmd\":{cmd},\"body\":{quoted}}}")
}

/// Extracts `(cmd, body)` from an envelope, for callers that need the body.
pub fn decode_envelope(text: &str) -> Option<(i64, String)> {
    let value: Value = serde_json::from_str(text).ok()?;
    let object = value.as_object()?;
    let cmd = object.get("cmd")?.as_i64()?;
    let body = match object.get("body")? {
        Value::String(body) => body.clone(),
        other => other.to_string(),
    };
    Some((cmd, body))
}

/// Agent envelope body: legacy `EventBus`/`Jsons.writeEvent` keys, or the
/// canonical projection keys (canonical names win when both are present).
fn decode_event_body(body: &str) -> FrameDecode {
    let value: Value = match serde_json::from_str(body) {
        Ok(value) => value,
        Err(err) => {
            return FrameDecode::Bad {
                reason: format!("invalid event body: {err}"),
            };
        }
    };
    decode_canonical(&value)
}

/// Reads an event object. Legacy keys are accepted because the agent's TCP body
/// is reused verbatim: `ts` epoch ms, `dn` duration **nanoseconds**, `p`
/// parameters, `sf`/`sl` source, `err` error. The agent always writes `dn`
/// (`Jsons.writeEvent` has no "absent" branch), so a missing duration on this
/// path means a non-agent producer, never "the agent did not measure".
fn decode_canonical(value: &Value) -> FrameDecode {
    let object = match value.as_object() {
        Some(object) => object,
        None => {
            return FrameDecode::Bad {
                reason: "event is not a JSON object".to_owned(),
            };
        }
    };
    let sql = match object.get("sql") {
        Some(Value::String(sql)) => sql.clone(),
        _ => {
            return FrameDecode::Bad {
                reason: "event has no string sql".to_owned(),
            };
        }
    };

    let id = object.get("id").and_then(Value::as_u64).unwrap_or(0);
    let timestamp_ms = object
        .get("timestamp_ms")
        .and_then(Value::as_u64)
        .or_else(|| object.get("ts").and_then(Value::as_u64))
        .unwrap_or(0);
    let duration_ms = decode_duration(object);
    let params = match object.get("params").or_else(|| object.get("p")) {
        Some(Value::Array(items)) => items.clone(),
        _ => Vec::new(),
    };
    let source = match object.get("source") {
        Some(Value::String(source)) => source.clone(),
        _ => legacy_source(object),
    };
    let error = match object.get("error").or_else(|| object.get("err")) {
        Some(Value::String(error)) => Some(error.clone()),
        _ => None,
    };
    // `url` is the connect URL the agent writes on every event (`Jsons.writeEvent`
    // emits the key verbatim). A missing key, a `null` or any non-string is "no
    // URL" rather than a guess: the row then carries no badge, exactly like the
    // reference for an older agent.
    let url = match object.get("url") {
        Some(Value::String(url)) if !url.trim().is_empty() => Some(url.clone()),
        _ => None,
    };

    FrameDecode::Event(CaptureEvent {
        id,
        timestamp_ms,
        sql,
        params,
        duration_ms,
        source,
        error,
        url,
        affected_rows: decode_affected_rows(object),
        source_candidates: decode_source_candidates(object),
        method_key: decode_text(object, "mk", "method_key"),
        stack_digest: decode_text(object, "sd", "stack_digest"),
        thread_name: decode_text(object, "th", "thread_name"),
        request_tag: decode_text(object, "rt", "request_tag"),
        aggregated_count: decode_aggregated_count(object),
        frame_fallback: decode_frame_fallback(object),
    })
}

/// A trimmed, non-empty string under either the agent's short key or the
/// canonical long one (the canonical name wins, as it does for `ts`/`dn`).
///
/// A blank value is "the agent said nothing", not a value: the row would
/// otherwise carry an empty badge or an empty request tag.
fn decode_text(object: &serde_json::Map<String, Value>, short: &str, long: &str) -> Option<String> {
    let value = object.get(long).or_else(|| object.get(short))?;
    let text = value.as_str()?.trim();
    (!text.is_empty()).then(|| text.to_owned())
}

/// `u` / `affected_rows`: rows the statement changed.
///
/// Only a non-negative integer counts. A negative or fractional value is not an
/// affected-row count, and `null` is "the driver did not report one" — both stay
/// `None` rather than becoming a 0 the panel would show as a measurement.
fn decode_affected_rows(object: &serde_json::Map<String, Value>) -> Option<i64> {
    let value = object.get("affected_rows").or_else(|| object.get("u"))?;
    match value {
        Value::Number(number) => number
            .as_i64()
            .filter(|rows| *rows >= 0)
            .or_else(|| number.as_u64().and_then(|rows| i64::try_from(rows).ok())),
        _ => None,
    }
}

/// `cands` / `source_candidates`: `[[file, line, className, method], …]`.
///
/// The agent appends columns, so a 2-column entry from an older agent parses
/// (class and method stay `None`) and an entry this side cannot read at all is
/// dropped rather than failing the frame — a lost candidate is a lost hint, not
/// a lost statement.
fn decode_source_candidates(object: &serde_json::Map<String, Value>) -> Vec<SourceCandidate> {
    let items = match object
        .get("source_candidates")
        .or_else(|| object.get("cands"))
    {
        Some(Value::Array(items)) => items,
        _ => return Vec::new(),
    };
    items
        .iter()
        .filter_map(|item| {
            let columns = item.as_array()?;
            let file = columns.first()?.as_str()?.trim();
            if file.is_empty() {
                return None;
            }
            let line = columns
                .get(1)
                .and_then(|value| match value {
                    Value::Number(number) => number.as_u64(),
                    Value::String(text) => text.trim().parse::<u64>().ok(),
                    _ => None,
                })
                .unwrap_or(0);
            let class_name = columns
                .get(2)
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|text| !text.is_empty())
                .map(str::to_owned);
            let method = columns
                .get(3)
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|text| !text.is_empty())
                .map(str::to_owned);
            Some(SourceCandidate {
                file: file.to_owned(),
                line,
                class_name,
                method,
            })
        })
        .collect()
}

/// `c` / `aggregated_count`: how many same-template events this frame stands for.
///
/// The agent writes the key only when it aggregated, so an absent key is one
/// event — `0` here means "not aggregated", and [`CaptureEvent::event_count`] is
/// what a counter should add.
fn decode_aggregated_count(object: &serde_json::Map<String, Value>) -> u32 {
    let value = object.get("aggregated_count").or_else(|| object.get("c"));
    match value {
        Some(Value::Number(number)) => number
            .as_u64()
            .and_then(|count| u32::try_from(count).ok())
            .unwrap_or(0),
        _ => 0,
    }
}

/// `ff` / `frame_fallback`: whether this frame's position is the one the agent
/// **fell back to** after the user's registered frame-prefix filter blanked the
/// primary position (`SqlEvent.frameFallback`).
///
/// The reference's read is `(o["ff"] as number ?: 0) > 0`
/// (`AgentEvent.kt:98-100`): the agent writes `ff: 1` only when true, so an
/// absent key is `false`, and so is a value that is not a number (`"yes"`,
/// `null`, a string) — a malformed mark must not turn into a claim about the
/// position. A `0` and a negative read `false` too, the same way `> 0` does.
fn decode_frame_fallback(object: &serde_json::Map<String, Value>) -> bool {
    let value = object.get("frame_fallback").or_else(|| object.get("ff"));
    match value {
        // `as_i64` covers every integer the agent writes; the float fallback
        // keeps a `1.0` (a JSON number that is not stored as an integer) from
        // reading as "malformed".
        Some(Value::Number(number)) => number
            .as_i64()
            .map(|flag| flag > 0)
            .or_else(|| number.as_f64().map(|flag| flag > 0.0))
            .unwrap_or(false),
        _ => false,
    }
}

/// Execution time in milliseconds, or `None` when the producer reported none.
///
/// `duration_ms` is already milliseconds and wins when present. The agent's
/// legacy `dn` is **nanoseconds**, so it is divided by `1_000_000` as a float:
/// truncating to whole milliseconds turned every sub-millisecond statement
/// (the common case for a primary-key lookup) into `0`, which downstream read as
/// "no duration" and drew as `—`. Absent keys stay `None` — a producer that
/// says nothing must not be rendered as a measured zero, and a producer that
/// says `0` has measured something.
fn decode_duration(object: &serde_json::Map<String, Value>) -> Option<f64> {
    if let Some(ms) = object.get("duration_ms").and_then(number) {
        return Some(ms);
    }
    object.get("dn").and_then(number).map(|ns| ns / 1_000_000.0)
}

/// A non-negative, finite JSON number. Strings, booleans, `null` and negatives
/// are "not a duration" rather than a silent zero.
fn number(value: &Value) -> Option<f64> {
    value
        .as_f64()
        .filter(|value| value.is_finite() && *value >= 0.0)
}

/// `sf` + optional `sl` → `file:line`, the projection the panel shows.
fn legacy_source(object: &serde_json::Map<String, Value>) -> String {
    let file = match object.get("sf").and_then(Value::as_str) {
        Some(file) => file,
        None => return String::new(),
    };
    match object.get("sl").and_then(Value::as_u64) {
        Some(line) if line > 0 => format!("{file}:{line}"),
        _ => file.to_owned(),
    }
}

/// A validated WebSocket endpoint. Credentials, query strings and fragments are
/// rejected: headers carry authentication, so the URL stays free of secrets.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WsEndpoint {
    pub url: String,
    pub host: String,
    pub port: Option<u16>,
    pub secure: bool,
    pub path: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UrlError {
    NotWebSocket,
    MissingHost,
    InvalidHost,
    InsecureNonLoopback,
    Credentials,
    Query,
    Fragment,
    BadPort,
}

impl UrlError {
    pub fn message_key(self) -> &'static str {
        KEY_BAD_URL
    }
}

/// Validates a capture WebSocket URL.
///
/// Rules: `ws://` only for loopback (`127.0.0.1`, `localhost`); every other
/// host needs `wss://`. No credentials (`@`), no query (`?`), no fragment (`#`).
pub fn validate_url(raw: &str) -> Result<WsEndpoint, UrlError> {
    let (secure, rest) = if let Some(rest) = raw.strip_prefix("wss://") {
        (true, rest)
    } else if let Some(rest) = raw.strip_prefix("ws://") {
        (false, rest)
    } else {
        return Err(UrlError::NotWebSocket);
    };
    if rest.contains('@') {
        return Err(UrlError::Credentials);
    }
    if rest.contains('?') {
        return Err(UrlError::Query);
    }
    if rest.contains('#') {
        return Err(UrlError::Fragment);
    }
    let (authority, path) = match rest.find('/') {
        Some(index) => (&rest[..index], &rest[index..]),
        None => (rest, "/"),
    };
    if authority.is_empty() {
        return Err(UrlError::MissingHost);
    }
    let (host, port_text) = match authority.split_once(':') {
        Some((host, port)) => (host, Some(port)),
        None => (authority, None),
    };
    if host.is_empty() {
        return Err(UrlError::MissingHost);
    }
    if !host
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || c == '.' || c == '-')
    {
        return Err(UrlError::InvalidHost);
    }
    let port = match port_text {
        None => None,
        Some(text) => {
            if text.is_empty() {
                return Err(UrlError::BadPort);
            }
            match text.parse::<u16>() {
                Ok(0) | Err(_) => return Err(UrlError::BadPort),
                Ok(port) => Some(port),
            }
        }
    };
    let host_lower = host.to_ascii_lowercase();
    if !secure && !is_loopback_host(&host_lower) {
        return Err(UrlError::InsecureNonLoopback);
    }
    Ok(WsEndpoint {
        url: raw.to_owned(),
        host: host_lower,
        port,
        secure,
        path: path.to_owned(),
    })
}

fn is_loopback_host(host: &str) -> bool {
    host == "127.0.0.1" || host == "localhost"
}

/// Exponential reconnect schedule: 200 ms doubling, capped at 5 s, at most 3
/// attempts, then the capture chain degrades with [`KEY_GIVE_UP`].
///
/// The default policy is the short one a *single* dial sequence uses. The
/// capture chain uses [`ReconnectPolicy::capture`], which keeps the same
/// backoff shape and only raises the attempt budget (D-04).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ReconnectPolicy {
    pub initial_ms: u64,
    pub max_ms: u64,
    pub max_attempts: u32,
}

/// How many consecutive failed reconnect rounds the capture chain allows
/// before it stops dialling for good.
///
/// **Why 32.** The original agent gives up on its own pre-main reconnect after
/// `AgentManager.MAX_PREMAIN_RECONNECTS = 32` rounds, and the number has to
/// clear the same bar here: a round of the capture ladder is 2 s → 4 s → 8 s →
/// 10 s, so 32 rounds is about five minutes of dialling — long enough for an
/// IDE restart, a rebooted target application or a slow `mvn spring-boot:run`,
/// and short enough that "the application is not coming back" turns into a
/// stated give-up instead of an endless 「重连中」. Anything smaller gives up
/// while the user is still starting the application; anything larger is
/// indistinguishable from the "10 s forever" this replaces.
pub const GIVE_UP_AFTER_ROUNDS: u32 = 32;

impl Default for ReconnectPolicy {
    fn default() -> Self {
        Self {
            initial_ms: 200,
            max_ms: 5_000,
            max_attempts: 3,
        }
    }
}

impl ReconnectPolicy {
    /// The capture chain's policy: the default backoff, [`GIVE_UP_AFTER_ROUNDS`]
    /// attempts (D-04).
    pub fn capture() -> Self {
        Self {
            max_attempts: GIVE_UP_AFTER_ROUNDS,
            ..Self::default()
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ReconnectDecision {
    Reconnect {
        attempt: u32,
        delay_ms: u64,
    },
    GiveUp {
        attempts: u32,
        message_key: &'static str,
    },
}

/// Pure reconnect schedule. `on_connected` resets it; `on_disconnect` advances.
#[derive(Clone, Debug, Default)]
pub struct ReconnectPlan {
    policy: ReconnectPolicy,
    attempts: u32,
    degraded: bool,
}

impl ReconnectPlan {
    pub fn new(policy: ReconnectPolicy) -> Self {
        Self {
            policy,
            attempts: 0,
            degraded: false,
        }
    }

    pub fn on_connected(&mut self) {
        self.attempts = 0;
        self.degraded = false;
    }

    pub fn on_disconnect(&mut self) -> ReconnectDecision {
        if self.degraded {
            return ReconnectDecision::GiveUp {
                attempts: self.attempts,
                message_key: KEY_GIVE_UP,
            };
        }
        self.attempts += 1;
        if self.attempts > self.policy.max_attempts {
            self.degraded = true;
            return ReconnectDecision::GiveUp {
                attempts: self.attempts,
                message_key: KEY_GIVE_UP,
            };
        }
        ReconnectDecision::Reconnect {
            attempt: self.attempts,
            delay_ms: self.delay_for(self.attempts),
        }
    }

    fn delay_for(&self, attempt: u32) -> u64 {
        let shift = attempt.saturating_sub(1).min(63);
        self.policy
            .initial_ms
            .saturating_mul(1u64 << shift)
            .min(self.policy.max_ms)
    }

    pub fn attempts(&self) -> u32 {
        self.attempts
    }

    pub fn degraded(&self) -> bool {
        self.degraded
    }
}

/// The eight-connection budget, checked before asking the host.
#[derive(Clone, Debug, Default)]
pub struct ConnectionSlots {
    open: usize,
}

impl ConnectionSlots {
    pub fn try_open(&mut self) -> Result<(), WsError> {
        if self.open >= MAX_CONNECTIONS {
            return Err(WsError::TooManyConnections {
                limit: MAX_CONNECTIONS,
            });
        }
        self.open += 1;
        Ok(())
    }

    pub fn release(&mut self) {
        self.open = self.open.saturating_sub(1);
    }

    pub fn open_count(&self) -> usize {
        self.open
    }
}

/// Supervises the connection budget plus the reconnect schedule, so a caller
/// cannot reconnect past the limit or after giving up.
#[derive(Clone, Debug, Default)]
pub struct WsSupervisor {
    slots: ConnectionSlots,
    plan: ReconnectPlan,
}

impl WsSupervisor {
    pub fn new(policy: ReconnectPolicy) -> Self {
        Self {
            slots: ConnectionSlots::default(),
            plan: ReconnectPlan::new(policy),
        }
    }

    /// Reserves a slot unless capture already degraded.
    pub fn open(&mut self) -> Result<(), WsError> {
        if self.plan.degraded() {
            return Err(WsError::Degraded {
                message_key: KEY_GIVE_UP,
            });
        }
        self.slots.try_open()
    }

    pub fn on_connected(&mut self) {
        self.plan.on_connected();
    }

    pub fn on_disconnected(&mut self) -> ReconnectDecision {
        self.slots.release();
        self.plan.on_disconnect()
    }

    pub fn degraded(&self) -> bool {
        self.plan.degraded()
    }

    pub fn attempts(&self) -> u32 {
        self.plan.attempts()
    }

    pub fn open_count(&self) -> usize {
        self.slots.open_count()
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum WsError {
    InvalidUrl(UrlError),
    TooManyConnections {
        limit: usize,
    },
    Degraded {
        message_key: &'static str,
    },
    Host(String),
    /// The host named a capability the grant ledger has not recorded. Kept
    /// structured (not folded into `Host`) so the capture start can tell
    /// "denied, stop waiting" from "not up yet, keep retrying".
    Denied {
        capability: String,
    },
}

impl WsError {
    pub fn message_key(&self) -> &'static str {
        match self {
            Self::InvalidUrl(error) => error.message_key(),
            Self::TooManyConnections { .. } => KEY_TOO_MANY,
            Self::Degraded { message_key } => message_key,
            Self::Host(_) => KEY_HOST,
            Self::Denied { .. } => KEY_DENIED,
        }
    }
}

impl From<Error> for WsError {
    fn from(error: Error) -> Self {
        match error {
            Error::Denied(capability) => Self::Denied { capability },
            other => Self::Host(other.to_string()),
        }
    }
}

impl std::fmt::Display for WsError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::InvalidUrl(error) => write!(f, "invalid capture URL: {error:?}"),
            Self::TooManyConnections { limit } => {
                write!(f, "at most {limit} capture WebSocket connections")
            }
            Self::Degraded { message_key } => write!(f, "capture degraded ({message_key})"),
            Self::Host(message) => write!(f, "WebSocket host call failed: {message}"),
            Self::Denied { capability } => {
                write!(f, "permission denied: {capability} is not granted")
            }
        }
    }
}

/// What one `poll` produced.
#[derive(Clone, Debug, Default)]
pub struct PollOutcome {
    pub events: Vec<CaptureEvent>,
    pub controls: Vec<i64>,
    /// Cumulative malformed frames (never fatal).
    pub bad_frames: u64,
    /// Cumulative rejected frames (too large or queue full).
    pub rejected: u64,
    /// Frames still staged for the next poll.
    pub queued: usize,
    /// The peer reported its final close.
    pub closed: bool,
    /// The newest `HEARTBEAT` body in this batch, when the agent sent one.
    pub health: Option<AgentHealth>,
    /// The pid this socket announced in its `HELLO`, as of the end of this
    /// poll: `None` before one arrives, when it carried no pid, and once the
    /// socket is closed (a pid names one process on one socket).
    pub agent_pid: Option<u32>,
}

/// Thin wrapper over one `host::WebSocket` plus the pure policy above.
pub struct WsConsumer {
    socket: WebSocket,
    endpoint: WsEndpoint,
    queue: FrameQueue,
    bad_frames: u64,
    closed: bool,
    /// The pid the current socket announced in its `HELLO`; `None` until one
    /// arrives, when it carried no pid, and after the socket closed. One socket
    /// is one agent process, so a reconnect (a new `WsConsumer`) starts empty
    /// and cannot inherit the previous session's pid.
    agent_pid: Option<u32>,
    /// Whether this socket has said `HELLO` (`cmd` 4) at all.
    ///
    /// Not `agent_pid.is_some()`: the hello of an older agent (or of a producer
    /// this plugin did not write) may carry no usable pid, and "the pid is
    /// unusable" must not read as "no hello arrived" — the identity gate
    /// (`capture::bridge::dial_scanning`) is exactly a question about whether a
    /// hello came, not about what it contained. Set once per socket and cleared
    /// wherever the socket stops being that socket (see `poll` and `close`),
    /// because a closed socket has announced nothing.
    hello_seen: bool,
    /// Frames traced to the IDE log so far. The host forwards inbound frames to
    /// plugins only as **binary** messages (`crates/ide-host/src/plugins/
    /// websocket.rs`: `Message::Text` falls through to `_ => {}`), so a peer
    /// that writes text is invisible here and the panel just stays empty. The
    /// first few frames with their `cmd` make that visible instead of silent.
    traced: usize,
}

impl WsConsumer {
    /// Validates `url`, then asks the host for a loopback WebSocket.
    pub fn connect(
        project: &Project,
        url: &str,
        headers: Vec<(String, String)>,
    ) -> Result<Self, WsError> {
        let endpoint = validate_url(url).map_err(WsError::InvalidUrl)?;
        let request = WebSocketRequest {
            url: endpoint.url.clone(),
            headers,
            subprotocol: String::new(),
        };
        let socket = WebSocket::connect(project, &request).map_err(WsError::from)?;
        Ok(Self {
            socket,
            endpoint,
            queue: FrameQueue::new(),
            bad_frames: 0,
            closed: false,
            agent_pid: None,
            hello_seen: false,
            traced: 0,
        })
    }

    /// Writes the first frames of a session to the IDE log: which `cmd`, how
    /// many bytes.
    ///
    /// The host hands a plugin only **binary** inbound messages, so a peer that
    /// writes text leaves no trace in the panel and no error anywhere. Logging
    /// the first frames makes "the socket is up and nothing arrives" read as
    /// "frames were text, the host dropped them" instead of silence. Twelve
    /// frames per session is enough to see the handshake; the rest stay quiet.
    fn trace_frame(&mut self, decoded: &FrameDecode, len: usize) {
        const TRACE_FRAMES: usize = 12;
        if self.traced > TRACE_FRAMES {
            return;
        }
        self.traced += 1;
        if self.traced > TRACE_FRAMES {
            host::log(
                openidea_plugin::LogLevel::Warn,
                "capture.ws: first 12 frames traced; later frames are not logged",
            );
            return;
        }
        let label = match decoded {
            FrameDecode::Event(_) => "event".to_owned(),
            FrameDecode::Hello { pid } => match pid {
                Some(pid) => format!("hello (pid {pid})"),
                None => "hello (no pid)".to_owned(),
            },
            FrameDecode::Control { cmd } => format!("cmd {cmd}"),
            FrameDecode::Bad { reason } => format!("bad: {reason}"),
        };
        host::log(
            openidea_plugin::LogLevel::Warn,
            &format!("capture.ws frame #{}: {label} ({len} bytes)", self.traced),
        );
    }

    pub fn endpoint(&self) -> &WsEndpoint {
        &self.endpoint
    }

    pub fn socket_id(&self) -> u64 {
        self.socket.id()
    }

    /// Drains the host FIFO into the bounded queue, then decodes up to
    /// `decode_limit` staged frames. Rejections are counted, never dropped
    /// silently.
    pub fn poll(&mut self, drain_limit: u32, decode_limit: usize) -> Result<PollOutcome, WsError> {
        // The host rejects anything above its own `DRAIN_BATCH` (32) instead of
        // clamping — it answered `invalid drain limit` for our old request of 256
        // on every single poll, so no frame was ever read. Ask for what it
        // accepts, and keep asking while it hands back a full batch, so a backlog
        // still catches up inside one tick.
        let per_drain = drain_request(drain_limit);
        for _ in 0..MAX_DRAIN_ROUNDS {
            let batch = match self.socket.drain(per_drain) {
                Ok(batch) => batch,
                Err(error) => {
                    // The host answers `unknown WebSocket connection` once the
                    // connection is gone. Keeping the session "open" would leave
                    // the panel's tick polling a dead socket twice a second.
                    self.closed = true;
                    // The pid belonged to that socket: forget it here so a
                    // reader cannot name a process that is no longer attached.
                    self.agent_pid = None;
                    // The hello belonged to it too: a closed socket has
                    // announced nothing, and the identity gate must not read a
                    // dead socket as proven.
                    self.hello_seen = false;
                    return Err(WsError::from(error));
                }
            };
            let full = batch.messages.len() as u32 >= per_drain;
            for message in batch.messages {
                let _ = self.queue.push(message);
            }
            if batch.closed {
                self.closed = true;
                // Same reason as the drain error above: a closed socket has no
                // attached process to name.
                self.agent_pid = None;
                self.hello_seen = false;
                break;
            }
            if !full || self.queue.len() >= MAX_QUEUED_FRAMES {
                break;
            }
        }

        let mut outcome = PollOutcome::default();
        let limit = decode_limit.min(MAX_QUEUED_FRAMES);
        for _ in 0..limit {
            let Some(frame) = self.queue.pop() else {
                break;
            };
            match std::str::from_utf8(&frame) {
                Ok(text) => {
                    let decoded = decode_frame(text);
                    self.trace_frame(&decoded, frame.len());
                    match decoded {
                        FrameDecode::Event(event) => outcome.events.push(event),
                        FrameDecode::Hello { pid } => {
                            // The latest hello on this socket wins: a `None`
                            // here is an honest "this agent does not say", not
                            // a reason to keep an older number alive.
                            self.agent_pid = pid;
                            // The identity gate's answer, and independent of
                            // the pid above: a hello this socket has said is
                            // proven whether or not it knew its own pid.
                            self.hello_seen = true;
                            // Still a control frame: the counters that count
                            // frames must not lose it.
                            outcome.controls.push(CMD_HELLO);
                        }
                        FrameDecode::Control { cmd } => {
                            // The heartbeat carries the agent's own counters, which is
                            // the only way to tell "hooks never fired" from "the
                            // session stopped" when no SQL arrives.
                            if cmd == CMD_HEARTBEAT
                                && let Some((_, body)) = decode_envelope(text)
                                && let Some(health) = AgentHealth::from_body(&body)
                            {
                                outcome.health = Some(health);
                            }
                            outcome.controls.push(cmd);
                        }
                        FrameDecode::Bad { reason } => {
                            self.bad_frames += 1;
                            host::log(
                                openidea_plugin::LogLevel::Warn,
                                &format!("capture.ws bad frame: {reason}"),
                            );
                        }
                    }
                }
                Err(err) => {
                    self.bad_frames += 1;
                    host::log(
                        openidea_plugin::LogLevel::Warn,
                        &format!("capture.ws non-UTF-8 frame: {err}"),
                    );
                }
            }
        }
        outcome.bad_frames = self.bad_frames;
        outcome.rejected = self.queue.rejected();
        outcome.queued = self.queue.len();
        outcome.closed = self.closed;
        outcome.agent_pid = self.agent_pid();
        Ok(outcome)
    }

    /// Sends one UTF-8 payload. The host frames it as a **binary** WebSocket
    /// message (`crates/ide-host/src/plugins/websocket.rs` wraps every
    /// `websocket.send(bytes)` in `Message::Binary`, and only forwards inbound
    /// `Message::Binary` to plugins), so the agent must accept binary frames —
    /// it does, and mirrors the opcode back. The name avoids saying "text":
    /// that would be a lie the next reader could act on.
    pub fn send_payload(&self, text: &str) -> Result<(), WsError> {
        self.socket.send(text.as_bytes()).map_err(WsError::from)
    }

    /// Sends a control envelope (e.g. CONFIG: `{"disabled":true}`). The agent
    /// watchdog stops capture if no CONFIG arrives, so the ws transport must
    /// keep that channel alive exactly like TCP.
    pub fn send_control(&self, cmd: i64, body: &str) -> Result<(), WsError> {
        self.send_payload(&encode_envelope(cmd, body))
    }

    pub fn close(&mut self) -> Result<(), WsError> {
        self.closed = true;
        self.agent_pid = None;
        self.hello_seen = false;
        self.socket.close().map_err(WsError::from)
    }

    pub fn is_closed(&self) -> bool {
        self.closed
    }

    /// The pid this socket announced in its `HELLO`.
    ///
    /// `None` before one arrives, when the hello carried no usable pid, and
    /// once the socket is closed — a pid names one process on one socket, so a
    /// closed socket must never keep showing the last one it saw.
    pub fn agent_pid(&self) -> Option<u32> {
        if self.closed { None } else { self.agent_pid }
    }

    /// Whether this socket has said `HELLO`.
    ///
    /// The one fact that separates this plugin's agent from any other service
    /// that happens to speak WebSocket on the same path: a successful upgrade
    /// only proves *something* accepted the handshake. `false` before the first
    /// hello, for a hello that carried no pid (identity is not pid-dependent,
    /// see the field), and once the socket closed or was closed by us.
    pub fn saw_hello(&self) -> bool {
        self.hello_seen
    }

    pub fn queued(&self) -> usize {
        self.queue.len()
    }

    pub fn rejected(&self) -> u64 {
        self.queue.rejected()
    }

    pub fn bad_frames(&self) -> u64 {
        self.bad_frames
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use openidea_plugin::mock::MockHost;
    use serde_json::json;

    fn canonical() -> String {
        json!({
            "id": 7,
            "timestamp_ms": 1_700_000_000_123u64,
            "sql": "select * from t where id = ?",
            "params": [[1, "42", "Long"], [2, null, null]],
            "duration_ms": 3,
            "source": "UserMapper.java:88",
            "error": null,
        })
        .to_string()
    }

    fn agent_envelope() -> String {
        json!({
            "cmd": CMD_EVENT,
            "body": "{\"sql\":\"update t set a = ?\",\"ts\":1700000000456,\"dn\":2500000,\
                     \"err\":\"java.sql.SQLException: boom\",\"sf\":\"T.java\",\"sl\":12,\
                     \"p\":[[1,\"x\",\"String\"]]}",
        })
        .to_string()
    }

    #[test]
    fn decodes_the_canonical_event_shape() {
        match decode_frame(&canonical()) {
            FrameDecode::Event(event) => {
                assert_eq!(event.id, 7);
                assert_eq!(event.timestamp_ms, 1_700_000_000_123);
                assert_eq!(event.sql, "select * from t where id = ?");
                assert_eq!(event.params.len(), 2);
                assert_eq!(event.params[0], json!([1, "42", "Long"]));
                assert_eq!(event.duration_ms, Some(3.0));
                assert_eq!(event.source, "UserMapper.java:88");
                assert_eq!(event.error, None);
            }
            other => panic!("expected event, got {other:?}"),
        }
    }

    /// The seven keys the agent writes and this side used to drop (E-19 / E-21,
    /// plan §4.4.6-4.1). The frame below is the shape `Jsons.writeEvent` emits,
    /// key for key.
    #[test]
    fn the_seven_agent_keys_reach_the_decoded_event() {
        let body = json!({
            "sql": "update t set a = ?",
            "ts": 1_700_000_000_456u64,
            "dn": 2_500_000,
            "u": 3,
            "err": "",
            "sf": "T.java",
            "sl": 12,
            "cands": [
                ["UserMapper.java", 12, "c.s.UserMapper", "updateById"],
                ["Other.java", 4],
            ],
            "mk": "UserMapper#updateById",
            "rt": "req-7f3a",
            "sd": "UserMapper#updateById:12\nUserServiceImpl#save:40",
            "th": "http-nio-8080-exec-3",
            "url": "jdbc:mysql://h:3306/app",
            "c": 5,
            "p": [[1, "x", "String"]],
        });
        let FrameDecode::Event(event) = decode_frame(&body.to_string()) else {
            panic!("expected an event");
        };
        assert_eq!(event.affected_rows, Some(3), "u");
        assert_eq!(
            event.source_candidates,
            vec![
                SourceCandidate {
                    file: "UserMapper.java".to_string(),
                    line: 12,
                    class_name: Some("c.s.UserMapper".to_string()),
                    method: Some("updateById".to_string()),
                },
                // An older agent's 2-column entry still parses.
                SourceCandidate {
                    file: "Other.java".to_string(),
                    line: 4,
                    class_name: None,
                    method: None,
                },
            ],
            "cands"
        );
        assert_eq!(event.method_key.as_deref(), Some("UserMapper#updateById"));
        assert_eq!(
            event.stack_digest.as_deref(),
            Some("UserMapper#updateById:12\nUserServiceImpl#save:40")
        );
        assert_eq!(event.thread_name.as_deref(), Some("http-nio-8080-exec-3"));
        assert_eq!(event.request_tag.as_deref(), Some("req-7f3a"));
        assert_eq!(event.aggregated_count, 5, "c");
        assert_eq!(event.event_count(), 5, "an aggregated event counts as five");
        // The eight keys that were already read are unaffected.
        assert_eq!(event.source, "T.java:12");
        assert_eq!(event.duration_ms, Some(2.5));
    }

    /// A frame without the seven keys is exactly what it was before: `None`
    /// everywhere, and one event — the agent writes `c` only when it aggregated,
    /// so an absent `c` must not count as zero.
    #[test]
    fn a_frame_without_the_seven_keys_leaves_them_empty() {
        let FrameDecode::Event(event) = decode_frame(&canonical()) else {
            panic!("expected an event");
        };
        assert_eq!(event.affected_rows, None);
        assert!(event.source_candidates.is_empty());
        assert_eq!(event.method_key, None);
        assert_eq!(event.stack_digest, None);
        assert_eq!(event.thread_name, None);
        assert_eq!(event.request_tag, None);
        assert_eq!(event.aggregated_count, 0);
        assert_eq!(event.event_count(), 1, "an ordinary event is one event");
    }

    /// A8: `ff` — the agent's frame-fallback mark. It writes the key as `1` only
    /// when the reported position is the frame it fell back to after the user's
    /// registered frame-prefix filter blanked the primary one, so a missing key
    /// is `false` and so is `0`.
    #[test]
    fn the_frame_fallback_mark_reaches_the_decoded_event() {
        let marked = json!({"sql": "select 1", "sf": "a/B.java", "sl": 9, "ff": 1});
        let FrameDecode::Event(event) = decode_frame(&marked.to_string()) else {
            panic!("expected an event");
        };
        assert!(event.frame_fallback, "ff > 0 is the mark");

        for body in [
            json!({"sql": "select 1", "sf": "a/B.java", "sl": 9}),
            json!({"sql": "select 1", "sf": "a/B.java", "sl": 9, "ff": 0}),
            // A malformed value is *not* a mark: the reference reads
            // `(ff as number ?: 0) > 0`, and the row must not claim a fallback
            // the agent never stated.
            json!({"sql": "select 1", "ff": "yes"}),
            json!({"sql": "select 1", "ff": null}),
            json!({"sql": "select 1", "ff": true}),
            json!({"sql": "select 1", "ff": -1}),
        ] {
            let FrameDecode::Event(event) = decode_frame(&body.to_string()) else {
                panic!("expected an event: {body}");
            };
            assert!(!event.frame_fallback, "{body}");
        }

        // The canonical long key is read too, and the short agent key wins no
        // special treatment over it — both name one fact.
        let long = json!({"sql": "select 1", "frame_fallback": 1});
        let FrameDecode::Event(event) = decode_frame(&long.to_string()) else {
            panic!("expected an event");
        };
        assert!(event.frame_fallback);
    }

    /// A value this side cannot read is "not reported", not a measurement: a
    /// negative row count, a string where a number belongs, a blank thread name
    /// and a `null` all stay empty rather than becoming a 0 the panel would draw.
    #[test]
    fn an_unreadable_value_for_a_new_key_is_not_a_measurement() {
        for body in [
            json!({"sql": "select 1", "u": -1}),
            json!({"sql": "select 1", "u": "3"}),
            json!({"sql": "select 1", "u": null}),
        ] {
            let FrameDecode::Event(event) = decode_frame(&body.to_string()) else {
                panic!("expected an event: {body}");
            };
            assert_eq!(event.affected_rows, None, "{body}");
        }
        for body in [
            json!({"sql": "select 1", "th": "   "}),
            json!({"sql": "select 1", "th": null}),
            json!({"sql": "select 1", "th": 7}),
        ] {
            let FrameDecode::Event(event) = decode_frame(&body.to_string()) else {
                panic!("expected an event: {body}");
            };
            assert_eq!(event.thread_name, None, "{body}");
        }
        // Candidates this side cannot place are dropped, and the rest of the
        // frame survives: a lost candidate is a lost hint, not a lost statement.
        let body = json!({
            "sql": "select 1",
            "cands": [["", 1], "not an array", ["Ok.java", "9", "", "m"], 42],
        });
        let FrameDecode::Event(event) = decode_frame(&body.to_string()) else {
            panic!("expected an event");
        };
        assert_eq!(
            event.source_candidates,
            vec![SourceCandidate {
                file: "Ok.java".to_string(),
                // A line that arrives as a string still counts; a blank class
                // name is "not sent".
                line: 9,
                class_name: None,
                method: Some("m".to_string()),
            }]
        );
    }

    #[test]
    fn decodes_the_agent_envelope_and_legacy_keys() {
        match decode_frame(&agent_envelope()) {
            FrameDecode::Event(event) => {
                assert_eq!(event.sql, "update t set a = ?");
                assert_eq!(event.timestamp_ms, 1_700_000_000_456);
                // `dn` is nanoseconds and keeps its sub-millisecond part: 2.5 ms
                // used to arrive here as 2 (integer division), which also made
                // every sub-millisecond statement indistinguishable from untimed.
                assert_eq!(event.duration_ms, Some(2.5));
                assert_eq!(event.source, "T.java:12");
                assert_eq!(event.error.as_deref(), Some("java.sql.SQLException: boom"));
                assert_eq!(event.params, vec![json!([1, "x", "String"])]);
                assert_eq!(event.id, 0, "legacy bodies carry no id");
            }
            other => panic!("expected event, got {other:?}"),
        }
    }

    /// A sub-millisecond statement is timed, not untimed. The agent measures
    /// with `System.nanoTime()` and always writes `dn`; `dn / 1_000_000` as an
    /// integer threw the fraction away, so `dn: 400_000` arrived as `0` — the
    /// same value an absent duration produced — and the panel drew `—` for the
    /// majority of a fast workload (7 of the 9 event frames in the 2026-12-04
    /// host log).
    #[test]
    fn a_sub_millisecond_dn_keeps_its_fraction() {
        for (nanos, expected) in [
            (400_000u64, 0.4),
            (1_000u64, 0.001),
            (999_999u64, 0.999_999),
            (0u64, 0.0),
            (1_000_000u64, 1.0),
            (1_500_000u64, 1.5),
        ] {
            let frame = json!({
                "cmd": CMD_EVENT,
                "body": format!("{{\"sql\":\"select 1\",\"ts\":1700000000000,\"dn\":{nanos}}}"),
            })
            .to_string();
            match decode_frame(&frame) {
                FrameDecode::Event(event) => assert_eq!(
                    event.duration_ms,
                    Some(expected),
                    "dn={nanos} ns must decode to {expected} ms"
                ),
                other => panic!("expected event, got {other:?}"),
            }
        }
    }

    /// "Not measured" and "measured zero" are different facts and must not share
    /// a representation: the panel renders `None` as `—` and `Some(0.0)` as
    /// `0ms`, and only one of those is the truth for each frame.
    #[test]
    fn an_absent_duration_is_none_not_zero() {
        let frame = json!({
            "cmd": CMD_EVENT,
            "body": "{\"sql\":\"select 1\",\"ts\":1700000000000}",
        })
        .to_string();
        match decode_frame(&frame) {
            FrameDecode::Event(event) => assert_eq!(event.duration_ms, None),
            other => panic!("expected event, got {other:?}"),
        }
        // A canonical producer that states `duration_ms: 0` has measured zero.
        match decode_frame(&json!({"sql": "select 1", "duration_ms": 0}).to_string()) {
            FrameDecode::Event(event) => assert_eq!(event.duration_ms, Some(0.0)),
            other => panic!("expected event, got {other:?}"),
        }
    }

    /// `duration_ms` is already milliseconds: it wins over `dn` and is not
    /// divided a second time.
    #[test]
    fn canonical_duration_ms_wins_over_dn() {
        match decode_frame(&json!({"sql": "select 1", "duration_ms": 12, "dn": 999}).to_string()) {
            FrameDecode::Event(event) => assert_eq!(event.duration_ms, Some(12.0)),
            other => panic!("expected event, got {other:?}"),
        }
    }

    /// T-SqlLogDbTypeBadge: the frame's `url` is the only source of the row's
    /// target-database badge. Before this lane the key was silently dropped by
    /// serde, so the panel fell back to the configured dialect and a PostgreSQL
    /// application read `[MySQL]`.
    #[test]
    fn the_agent_url_is_decoded_and_derives_the_badge() {
        // The real agent shape: the legacy TCP body carries `url`.
        let frame = json!({
            "cmd": CMD_EVENT,
            "body": "{\"sql\":\"select * from orders where id = ?\",\"ts\":1700000000123,\
                     \"dn\":12000000,\"p\":[[1,\"42\",\"Long\"]],\
                     \"url\":\"jdbc:postgresql://10.0.0.5:5432/orders\"}",
        })
        .to_string();
        let FrameDecode::Event(event) = decode_frame(&frame) else {
            panic!("expected an event");
        };
        assert_eq!(
            event.url.as_deref(),
            Some("jdbc:postgresql://10.0.0.5:5432/orders")
        );
        assert_eq!(
            crate::core::dialect::jdbc_url::badge_name(event.url.as_deref()).as_deref(),
            Some("PostgreSQL \u{00B7} orders@10.0.0.5:5432")
        );
        // The canonical flat projection carries the same key.
        let FrameDecode::Event(event) =
            decode_frame(&json!({"sql": "select 1", "url": "jdbc:dm://h:5236/app"}).to_string())
        else {
            panic!("expected an event");
        };
        assert_eq!(event.url.as_deref(), Some("jdbc:dm://h:5236/app"));
    }

    /// An older agent (or a console log) sends no `url`, and a foreign producer
    /// may send something that is not a string: both mean "no badge", never a
    /// guess and never the configured dialect.
    #[test]
    fn a_frame_without_a_usable_url_has_none() {
        for frame in [
            json!({"cmd": CMD_EVENT, "body": "{\"sql\":\"select 1\",\"ts\":1700000000000}"}),
            json!({"sql": "select 1"}),
            json!({"sql": "select 1", "url": null}),
            json!({"sql": "select 1", "url": 7}),
            json!({"sql": "select 1", "url": ["jdbc:mysql://h/db"]}),
            json!({"sql": "select 1", "url": "   "}),
        ] {
            match decode_frame(&frame.to_string()) {
                FrameDecode::Event(event) => {
                    assert_eq!(event.url, None, "{frame}");
                    assert_eq!(
                        crate::core::dialect::jdbc_url::badge_name(event.url.as_deref()),
                        None,
                        "{frame}"
                    );
                }
                other => panic!("expected an event for {frame}, got {other:?}"),
            }
        }
    }

    #[test]
    fn control_frames_are_not_events() {
        assert_eq!(
            decode_frame(&json!({"cmd": CMD_HEARTBEAT, "body": "{}"}).to_string()),
            FrameDecode::Control { cmd: CMD_HEARTBEAT }
        );
        assert_eq!(
            decode_frame(
                &json!({"cmd": CMD_CONFIG_ACK, "body": "{\"disabled\":false}"}).to_string()
            ),
            FrameDecode::Control {
                cmd: CMD_CONFIG_ACK
            }
        );
    }

    /// The hello is the one frame that says *which process* is attached, so its
    /// body is read instead of dropped. The envelope carries the body as a JSON
    /// string; a producer that emits the projection directly may send the
    /// object itself.
    #[test]
    fn the_hello_pid_is_read_from_both_body_shapes() {
        assert_eq!(
            decode_frame(&json!({"cmd": CMD_HELLO, "body": "{\"pid\":1}"}).to_string()),
            FrameDecode::Hello { pid: Some(1) }
        );
        assert_eq!(
            decode_frame(&json!({"cmd": CMD_HELLO, "body": {"pid": 4242}}).to_string()),
            FrameDecode::Hello { pid: Some(4242) }
        );
        // A real pid from a real agent envelope round-trips through the same
        // encoder the plugin uses for CONFIG.
        assert_eq!(
            decode_frame(&encode_envelope(CMD_HELLO, "{\"pid\":65535}")),
            FrameDecode::Hello { pid: Some(65535) }
        );
    }

    /// A hello without a usable pid is still a hello: an older agent, a foreign
    /// producer and a malformed value must not be counted as a bad frame, or the
    /// panel would report a healthy socket as a broken one.
    #[test]
    fn a_hello_without_a_usable_pid_is_not_a_bad_frame() {
        for body in [
            json!({}),
            json!("{}"),
            json!("not json"),
            json!({"pid": -1}),
            json!({"pid": "1234"}),
            json!({"pid": 1.5}),
            // 2^32: a number, but not a pid on any platform we run on.
            json!({"pid": 4_294_967_296u64}),
            json!([1, 2]),
        ] {
            let frame = json!({"cmd": CMD_HELLO, "body": body}).to_string();
            assert_eq!(
                decode_frame(&frame),
                FrameDecode::Hello { pid: None },
                "body {frame}"
            );
        }
        // No body at all, and a hello whose pid sits outside the body.
        assert_eq!(
            decode_frame(&json!({"cmd": CMD_HELLO}).to_string()),
            FrameDecode::Hello { pid: None }
        );
        assert_eq!(
            decode_frame(&json!({"cmd": CMD_HELLO, "pid": 7}).to_string()),
            FrameDecode::Hello { pid: None },
            "the pid is read from the body, the way the agent writes it"
        );
    }

    /// The agent's heartbeat is the only place its counters exist, so the plugin
    /// has to read them: "connected, zero events" is otherwise unattributable.
    #[test]
    fn the_heartbeat_body_becomes_agent_health() {
        // The shape `SenderLoop.heartbeatBody()` writes, verbatim.
        let body = "{\"weavable\":42,\"woven\":41,\"failed\":1,\"matched\":7,\
                    \"unmodifiable\":2,\"matchedByInterface\":3,\"interfaceWoven\":3,\
                    \"skippedByVersion\":1,\"catchAll\":0,\"gate\":1,\"dropped\":5}";
        let health = AgentHealth::from_body(body).expect("counters present");
        assert_eq!(health.weavable, 42);
        assert_eq!(health.woven, 41);
        assert_eq!(health.matched, 7);
        assert_eq!(health.interface_woven, 3);
        assert_eq!(health.skipped_by_version, 1);
        assert_eq!(health.dropped, 5);
        assert!(
            health.stopped_by_watchdog(),
            "gate=1 is the CONFIG watchdog"
        );
        assert!(health.summary().contains("woven=41"));
        assert!(health.summary().contains("gate=1"));
    }

    /// D-06b: the heartbeat keys that were dropped on arrival. `unreg` is the
    /// "this driver is not on the agent's whitelist" answer and `nestStale` the
    /// "nested depth is leaking" one — the two shapes of 「连上了却一条没有」
    /// that used to look identical.
    #[test]
    fn the_heartbeat_blind_spots_reach_agent_health() {
        // The shape `SenderLoop.heartbeatBody()` writes, verbatim: the two name
        // lists are comma-separated strings, always present, empty when there is
        // nothing to name.
        let body = "{\"weavable\":42,\"woven\":41,\"failed\":1,\"matched\":7,\
                    \"unmodifiable\":2,\"matchedByInterface\":3,\"interfaceWoven\":3,\
                    \"skippedByVersion\":1,\"catchAll\":0,\"gate\":0,\"dropped\":5,\
                    \"unreg\":\"com.panwei.PanWeiDriver\",\
                    \"blind\":\"com.panwei.PSImpl, com.other.PSImpl\",\
                    \"assembleFailures\":4,\"nestStale\":2}";
        let health = AgentHealth::from_body(body).expect("counters present");
        assert_eq!(health.matched_by_interface, 3);
        assert_eq!(health.unreg, vec!["com.panwei.PanWeiDriver".to_string()]);
        assert_eq!(
            health.blind,
            vec![
                "com.panwei.PSImpl".to_string(),
                "com.other.PSImpl".to_string()
            ],
            "the comma-separated list is split and trimmed"
        );
        assert_eq!(health.assemble_failures, 4);
        assert_eq!(health.nest_stale, 2);
        let summary = health.summary();
        assert!(summary.contains("nestStale=2"), "{summary}");
        assert!(summary.contains("assembleFailures=4"), "{summary}");
        assert!(
            summary.contains("unreg=com.panwei.PanWeiDriver"),
            "{summary}"
        );
        assert!(
            summary.contains("blind=com.panwei.PSImpl,com.other.PSImpl"),
            "{summary}"
        );

        // Empty strings are the ordinary "nothing to name" case, and the summary
        // then says nothing about them rather than printing `unreg=`.
        let quiet = AgentHealth::from_body(
            "{\"woven\":9,\"unreg\":\"\",\"blind\":\"\",\"nestStale\":0,\"assembleFailures\":0}",
        )
        .expect("counters present");
        assert!(quiet.unreg.is_empty() && quiet.blind.is_empty());
        assert!(!quiet.summary().contains("unreg="), "{}", quiet.summary());
        assert!(!quiet.summary().contains("blind="), "{}", quiet.summary());

        // An older agent's body has none of the keys: everything is empty, and
        // the frame is still health.
        let old = AgentHealth::from_body("{\"woven\":9,\"gate\":0}").expect("counters present");
        assert_eq!(old.matched_by_interface, 0);
        assert!(old.unreg.is_empty() && old.blind.is_empty());
        assert_eq!(old.nest_stale, 0);
        assert_eq!(old.assemble_failures, 0);

        // A body that carries only a new key is still this agent's heartbeat.
        let only_new =
            AgentHealth::from_body("{\"unreg\":\"a.B\"}").expect("a new key is a known key");
        assert_eq!(only_new.unreg, vec!["a.B".to_string()]);
        // An array is accepted too, so an agent that switches to one needs no
        // change here.
        let as_array =
            AgentHealth::from_body("{\"blind\":[\"a.PS\",\"b.PS\"]}").expect("counters present");
        assert_eq!(as_array.blind, vec!["a.PS".to_string(), "b.PS".to_string()]);
    }

    /// The host rejects a drain request above its own `DRAIN_BATCH` (32) instead
    /// of clamping it, so asking for our 256-frame queue made **every** poll
    /// fail with `invalid drain limit`: the panel showed a connected socket and
    /// zero rows for the whole session.
    #[test]
    fn a_drain_request_never_exceeds_the_hosts_batch_limit() {
        assert_eq!(drain_request(MAX_QUEUED_FRAMES as u32), 32);
        assert_eq!(drain_request(1), 1);
        assert_eq!(drain_request(0), 1, "0 is refused by the host too");
        assert_eq!(HOST_DRAIN_LIMIT, 32, "host DRAIN_BATCH");
        // Both relations are compile-time facts; a const block keeps clippy's
        // `assertions_on_constants` quiet without weakening them.
        const {
            assert!(HOST_DRAIN_LIMIT <= MAX_QUEUED_FRAMES);
            assert!(MAX_DRAIN_ROUNDS >= 1);
        }
    }

    #[test]
    fn a_foreign_body_is_not_health() {
        // No known counter: a different producer's heartbeat must not be read as
        // "the agent reports zero of everything".
        assert_eq!(AgentHealth::from_body("{\"pid\":7}"), None);
        assert_eq!(AgentHealth::from_body("not json"), None);
        // Partial bodies keep the keys they do carry.
        let health = AgentHealth::from_body("{\"woven\":3}").expect("one counter is enough");
        assert_eq!(health.woven, 3);
        assert_eq!(health.gate, 0);
    }

    #[test]
    fn a_heartbeat_envelope_yields_health_through_the_decode_path() {
        let body = "{\"woven\":9,\"matched\":4,\"gate\":0}";
        let frame = encode_envelope(CMD_HEARTBEAT, body);
        assert_eq!(
            decode_frame(&frame),
            FrameDecode::Control { cmd: CMD_HEARTBEAT }
        );
        let (cmd, decoded_body) = decode_envelope(&frame).expect("envelope");
        assert_eq!(cmd, CMD_HEARTBEAT);
        assert_eq!(decoded_body, body);
        assert_eq!(
            AgentHealth::from_body(&decoded_body).map(|health| health.woven),
            Some(9)
        );
    }

    #[test]
    fn bad_json_becomes_a_bad_frame() {
        match decode_frame("{not json") {
            FrameDecode::Bad { reason } => assert!(reason.starts_with("invalid json"), "{reason}"),
            other => panic!("expected bad frame, got {other:?}"),
        }
    }

    #[test]
    fn an_event_without_sql_is_a_bad_frame() {
        for frame in [
            r#"{"id":1,"timestamp_ms":2}"#,
            r#"{"cmd":1,"body":"[1,2]"}"#,
            r#"{"cmd":1}"#,
        ] {
            match decode_frame(frame) {
                FrameDecode::Bad { reason } => assert!(!reason.is_empty()),
                other => panic!("expected bad frame for {frame}, got {other:?}"),
            }
        }
    }

    #[test]
    fn frames_over_one_mib_are_rejected_explicitly() {
        let mut queue = FrameQueue::new();
        let frame = vec![b'x'; MAX_FRAME_BYTES + 1];
        assert_eq!(
            queue.push(frame),
            PushOutcome::Rejected(PushRejection::FrameTooLarge {
                size: MAX_FRAME_BYTES + 1,
                limit: MAX_FRAME_BYTES,
            })
        );
        assert_eq!(queue.len(), 0);
        assert_eq!(queue.rejected(), 1);
    }

    #[test]
    fn exactly_one_mib_is_accepted() {
        let mut queue = FrameQueue::new();
        assert_eq!(queue.push(vec![b'x'; MAX_FRAME_BYTES]), PushOutcome::Queued);
        assert_eq!(queue.len(), 1);
        assert_eq!(queue.bytes(), MAX_FRAME_BYTES);
    }

    #[test]
    fn the_frame_count_bound_is_inclusive() {
        let mut queue = FrameQueue::new();
        for _ in 0..MAX_QUEUED_FRAMES {
            assert_eq!(queue.push(b"{}".to_vec()), PushOutcome::Queued);
        }
        assert_eq!(queue.len(), MAX_QUEUED_FRAMES);
        assert!(matches!(
            queue.push(b"{}".to_vec()),
            PushOutcome::Rejected(PushRejection::QueueFull {
                frames: MAX_QUEUED_FRAMES,
                ..
            })
        ));
        assert_eq!(queue.rejected(), 1);
    }

    #[test]
    fn the_byte_bound_is_inclusive_and_fifo_order_is_kept() {
        let mut queue = FrameQueue::new();
        for index in 0..(MAX_QUEUE_BYTES / MAX_FRAME_BYTES) {
            let mut frame = vec![b'0'; MAX_FRAME_BYTES];
            frame[0] = index as u8;
            assert_eq!(queue.push(frame), PushOutcome::Queued);
        }
        assert_eq!(queue.bytes(), MAX_QUEUE_BYTES);
        assert!(matches!(
            queue.push(vec![b'x']),
            PushOutcome::Rejected(PushRejection::QueueFull { .. })
        ));
        for index in 0..(MAX_QUEUE_BYTES / MAX_FRAME_BYTES) {
            let frame = queue.pop().expect("staged frame");
            assert_eq!(frame[0], index as u8);
        }
        assert!(queue.pop().is_none());
        assert_eq!(queue.bytes(), 0);
    }

    #[test]
    fn eight_connections_are_allowed_and_the_ninth_is_refused() {
        let mut slots = ConnectionSlots::default();
        for _ in 0..MAX_CONNECTIONS {
            slots.try_open().expect("within the budget");
        }
        assert_eq!(
            slots.try_open(),
            Err(WsError::TooManyConnections {
                limit: MAX_CONNECTIONS
            })
        );
        slots.release();
        slots.try_open().expect("a released slot is reusable");
    }

    #[test]
    fn loopback_ws_urls_are_accepted() {
        for url in [
            "ws://127.0.0.1:9000/capture",
            "ws://localhost:9000",
            "ws://127.0.0.1",
        ] {
            let endpoint = validate_url(url).unwrap_or_else(|error| panic!("{url}: {error:?}"));
            assert!(!endpoint.secure);
            assert!(is_loopback_host(&endpoint.host));
        }
        let endpoint = validate_url("ws://127.0.0.1:9000/capture").unwrap();
        assert_eq!(endpoint.port, Some(9000));
        assert_eq!(endpoint.path, "/capture");
    }

    #[test]
    fn insecure_non_loopback_urls_are_rejected() {
        assert_eq!(
            validate_url("ws://capture.example:9000"),
            Err(UrlError::InsecureNonLoopback)
        );
        assert!(validate_url("wss://capture.example:9000/capture").is_ok());
    }

    #[test]
    fn urls_with_credentials_query_or_fragment_are_rejected() {
        let with_userinfo = format!("ws://user:{}@127.0.0.1:9000", "pw");
        assert_eq!(validate_url(&with_userinfo), Err(UrlError::Credentials));
        assert_eq!(
            validate_url("ws://127.0.0.1:9000/?token=1"),
            Err(UrlError::Query)
        );
        assert_eq!(
            validate_url("ws://127.0.0.1:9000/#frag"),
            Err(UrlError::Fragment)
        );
    }

    #[test]
    fn malformed_urls_are_rejected() {
        assert_eq!(
            validate_url("http://127.0.0.1:9000"),
            Err(UrlError::NotWebSocket)
        );
        assert_eq!(validate_url("ws://:9000"), Err(UrlError::MissingHost));
        assert_eq!(validate_url("ws://127.0.0.1:0"), Err(UrlError::BadPort));
        assert_eq!(validate_url("ws://127.0.0.1:70000"), Err(UrlError::BadPort));
        assert_eq!(validate_url("ws://127.0.0.1:abc"), Err(UrlError::BadPort));
        assert_eq!(
            validate_url("file://127.0.0.1:9000"),
            Err(UrlError::NotWebSocket)
        );
    }

    #[test]
    fn reconnect_backs_off_200_400_800_then_gives_up() {
        let mut plan = ReconnectPlan::new(ReconnectPolicy::default());
        assert_eq!(
            plan.on_disconnect(),
            ReconnectDecision::Reconnect {
                attempt: 1,
                delay_ms: 200
            }
        );
        assert_eq!(
            plan.on_disconnect(),
            ReconnectDecision::Reconnect {
                attempt: 2,
                delay_ms: 400
            }
        );
        assert_eq!(
            plan.on_disconnect(),
            ReconnectDecision::Reconnect {
                attempt: 3,
                delay_ms: 800
            }
        );
        assert_eq!(
            plan.on_disconnect(),
            ReconnectDecision::GiveUp {
                attempts: 4,
                message_key: KEY_GIVE_UP
            }
        );
        assert!(plan.degraded());
        assert_eq!(
            plan.on_disconnect(),
            ReconnectDecision::GiveUp {
                attempts: 4,
                message_key: KEY_GIVE_UP
            },
            "degraded is sticky until a successful connect"
        );
    }

    #[test]
    fn reconnect_delay_is_capped_at_five_seconds() {
        let policy = ReconnectPolicy {
            initial_ms: 200,
            max_ms: 5_000,
            max_attempts: 10,
        };
        let mut plan = ReconnectPlan::new(policy);
        let mut delays = Vec::new();
        for _ in 0..10 {
            match plan.on_disconnect() {
                ReconnectDecision::Reconnect { delay_ms, .. } => delays.push(delay_ms),
                other => panic!("unexpected {other:?}"),
            }
        }
        assert_eq!(&delays[..5], &[200, 400, 800, 1_600, 3_200]);
        assert!(delays.iter().all(|delay| *delay <= 5_000), "{delays:?}");
        assert_eq!(*delays.last().unwrap(), 5_000);
    }

    #[test]
    fn a_successful_connect_resets_the_schedule() {
        let mut plan = ReconnectPlan::new(ReconnectPolicy::default());
        let _ = plan.on_disconnect();
        let _ = plan.on_disconnect();
        plan.on_connected();
        assert_eq!(plan.attempts(), 0);
        assert!(!plan.degraded());
        assert_eq!(
            plan.on_disconnect(),
            ReconnectDecision::Reconnect {
                attempt: 1,
                delay_ms: 200
            }
        );
    }

    #[test]
    fn the_supervisor_refuses_to_open_after_giving_up() {
        let mut supervisor = WsSupervisor::new(ReconnectPolicy {
            initial_ms: 200,
            max_ms: 5_000,
            max_attempts: 1,
        });
        supervisor.open().expect("first connection");
        supervisor.on_connected();
        let _ = supervisor.on_disconnected();
        assert_eq!(
            supervisor.on_disconnected(),
            ReconnectDecision::GiveUp {
                attempts: 2,
                message_key: KEY_GIVE_UP
            }
        );
        assert_eq!(
            supervisor.open(),
            Err(WsError::Degraded {
                message_key: KEY_GIVE_UP
            })
        );
        assert_eq!(supervisor.open_count(), 0);
    }

    #[test]
    fn envelopes_round_trip_escaped_control_bodies() {
        let body = "{\"disabled\":true,\"note\":\"a \\\"quoted\\\" line\\nnext\"}";
        let frame = encode_envelope(CMD_CONFIG, body);
        assert_eq!(decode_envelope(&frame), Some((CMD_CONFIG, body.to_owned())));
        assert_eq!(
            decode_frame(&frame),
            FrameDecode::Control { cmd: CMD_CONFIG }
        );
    }

    /// The agent's `WsFrameCodec.decodeEnvelope` is a hand-written parser that
    /// requires `"cmd":` first, then looks for `"body":` *after* the cmd digits.
    /// A body-first envelope makes it return null and drop the frame, which the
    /// panel sees as "connected but capturing nothing".
    ///
    /// This asserts the exact bytes, not just "it round-trips": the previous
    /// version accepted either key order (`starts_with body || starts_with cmd`)
    /// and so blessed the very bug that shipped — `serde_json`'s map is a
    /// `BTreeMap` and sorted the keys to body-first.
    #[test]
    fn the_envelope_writes_cmd_before_body_as_the_agent_expects() {
        let frame = encode_envelope(CMD_CONFIG, "{\"disabled\":false}");
        assert_eq!(frame, "{\"cmd\":3,\"body\":\"{\\\"disabled\\\":false}\"}");
        let cmd_at = frame.find("\"cmd\":").expect("cmd key");
        let body_at = frame.find("\"body\":").expect("body key");
        assert!(
            cmd_at < body_at,
            "the agent searches `\"body\":` only after the cmd digits: {frame}"
        );
        // And the digits must sit between the two keys, which is what that
        // search relies on.
        let digits_at = frame.find('3').expect("cmd value");
        assert!(cmd_at < digits_at && digits_at < body_at, "{frame}");
    }

    /// A host capability denial must survive the `Error → WsError` conversion
    /// structured: folding it into `Host` is exactly what made the panel wait
    /// forever (the denial dressed up as "the application is not up yet").
    #[test]
    fn a_capability_denial_stays_structured_through_the_conversion() {
        let error = WsError::from(Error::Denied("net:127.0.0.1".to_owned()));
        assert_eq!(
            error,
            WsError::Denied {
                capability: "net:127.0.0.1".to_owned()
            },
            "the capability is kept, not folded into the host text"
        );
        assert_eq!(error.message_key(), KEY_DENIED);
        assert_eq!(
            error.to_string(),
            "permission denied: net:127.0.0.1 is not granted",
            "the display matches the host's own wording"
        );
        // Other host errors keep their old shape.
        assert_eq!(
            WsError::from(Error::Failed("boom".to_owned())),
            WsError::Host("boom".to_owned())
        );
    }

    // -- `saw_hello`: the identity gate's answer (lane agent-hello-gate) ----
    //
    // A successful WebSocket upgrade only proves *something* accepted the
    // handshake; `HELLO` is the only frame that proves it is this plugin's agent.
    // These pin the fact itself — `capture::bridge::dial_scanning` then builds the
    // scan's verdict on it.

    /// A consumer on a mock socket plus the mock itself, so a test can make the
    /// peer say things. The mock accepts any `wss://127.0.0.1` URL; production
    /// dials `ws://`, which the mock refuses (the same reason every dial test in
    /// `capture::bridge` passes its own scheme).
    fn open(port: u16) -> (MockHost, WsConsumer) {
        let host = MockHost::install().with_capabilities(&["project.read", "net:127.0.0.1"]);
        let project = host.invocation().project().expect("the mock project");
        let consumer = WsConsumer::connect(
            &project,
            &format!("wss://127.0.0.1:{port}/mpsv"),
            Vec::new(),
        )
        .expect("the mock accepts the dial");
        (host, consumer)
    }

    /// Pushes one `HELLO` with `body` and polls it in.
    fn say_hello(host: &MockHost, consumer: &mut WsConsumer, body: &str) {
        let frame = encode_envelope(CMD_HELLO, body);
        host.push_websocket_message(consumer.socket_id(), frame.as_bytes())
            .expect("the mock socket is open");
        consumer.poll(1, HOST_DRAIN_LIMIT).expect("the mock drains");
    }

    #[test]
    fn a_hello_proves_the_socket() {
        let (host, mut consumer) = open(17890);
        assert!(
            !consumer.saw_hello(),
            "an upgraded socket has said nothing yet"
        );
        say_hello(&host, &mut consumer, "{\"pid\":4242}");
        assert!(consumer.saw_hello(), "the hello is the proof");
        assert_eq!(consumer.agent_pid(), Some(4242));
    }

    /// The pid is a bonus, not the judgement: an older agent's hello (or a
    /// producer that never fills the body in) still says "I am this plugin's
    /// agent". Judging by `agent_pid.is_some()` is exactly the mistake this
    /// assertion exists to keep out of the gate.
    #[test]
    fn a_hello_without_a_pid_still_proves_the_socket() {
        let (host, mut consumer) = open(17891);
        say_hello(&host, &mut consumer, "{}");
        assert!(consumer.saw_hello(), "a pid-less hello is a hello");
        assert_eq!(consumer.agent_pid(), None, "and it names no process");
    }

    /// A closed socket has announced nothing: both ways of closing (our own
    /// `close`, and the peer's) must clear the proof, or a session that outlived
    /// its socket would still read as our agent's.
    #[test]
    fn closing_the_socket_ourselves_forgets_the_hello() {
        let (host, mut consumer) = open(17892);
        say_hello(&host, &mut consumer, "{\"pid\":7}");
        assert!(consumer.saw_hello());
        consumer.close().expect("close");
        assert!(!consumer.saw_hello(), "we closed it");
        assert_eq!(consumer.agent_pid(), None);
    }

    #[test]
    fn a_peers_close_forgets_the_hello_too() {
        let (host, mut consumer) = open(17893);
        say_hello(&host, &mut consumer, "{\"pid\":8}");
        assert!(consumer.saw_hello());
        host.close_websocket(consumer.socket_id())
            .expect("the peer hangs up");
        let outcome = consumer
            .poll(1, HOST_DRAIN_LIMIT)
            .expect("the drain answers");
        assert!(outcome.closed, "the peer's close is reported");
        assert!(!consumer.saw_hello(), "the peer closed it");
        assert_eq!(consumer.agent_pid(), None);
    }
}
