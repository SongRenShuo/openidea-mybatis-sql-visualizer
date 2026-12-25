//! EXPLAIN result → render model + error classification (T5-5).
//!
//! The plugin does **not** execute EXPLAIN itself ("执行在引擎侧",
//! `docs/ARCHITECTURE.md` §1 — `database` cannot run SQL). The engine returns
//! normalized rows/errors; this module turns them into the two views the UI
//! needs (a tree and a flat table) and classifies a failure so the UI can show
//! the right guidance. Pure: no `host::`, no JDBC.
//!
//! ## Error classification
//!
//! Timeout / permission / syntax / connection are the four cases a user can act
//! on; anything else is [`ExplainErrorKind::Other`]. Classification is
//! keyword-based and deterministic; the message text itself is never shown raw
//! (the UI maps [`ExplainError::message_key`] to localized prose).

// The host-executed EXPLAIN path lives beside this module so it shares the
// pure gate/model without a second module registration outside this write set.
#[path = "host_explain.rs"]
pub mod host_explain;

use serde::{Deserialize, Serialize};

use crate::sidecar::lifecycle::{DegradeReason, EngineHandle};
use crate::sidecar::proto::{
    ConnSpec, ErrorValue, ExplainExecuteRequest, ExplainExecuteResponse, Request,
};

/// The four act-on-able failure families plus a catch-all.
///
/// The gate's refusals all report [`ExplainErrorKind::Syntax`]: they are
/// input problems the caller fixes by changing the statement, which is what
/// `Syntax` already means to every consumer (key → localized prose). Keeping
/// one kind means no downstream `match` on the enum needs a new arm; the
/// *reason* is carried by the stable [`ExplainError::message_key`] instead.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ExplainErrorKind {
    Timeout,
    Permission,
    Syntax,
    Connection,
    Other,
}

impl ExplainErrorKind {
    pub fn message_key(self) -> &'static str {
        match self {
            ExplainErrorKind::Timeout => "explain.error.timeout",
            ExplainErrorKind::Permission => "explain.error.permission",
            ExplainErrorKind::Syntax => "explain.error.syntax",
            ExplainErrorKind::Connection => "explain.error.connection",
            ExplainErrorKind::Other => "explain.error.other",
        }
    }
}

/// A classified EXPLAIN failure.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExplainError {
    pub kind: ExplainErrorKind,
    pub message_key: &'static str,
    pub detail: String,
}

impl ExplainError {
    pub fn new(kind: ExplainErrorKind, detail: impl Into<String>) -> Self {
        ExplainError {
            kind,
            message_key: kind.message_key(),
            detail: detail.into(),
        }
    }

    /// A classified error with an explicit stable key (rejections use keys the
    /// five-kind mapping does not cover, e.g. `explain.reject.writeStatement`).
    pub fn with_key(
        kind: ExplainErrorKind,
        message_key: &'static str,
        detail: impl Into<String>,
    ) -> Self {
        ExplainError {
            kind,
            message_key,
            detail: detail.into(),
        }
    }
}

/// The plan's encoding as the engine returned it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ExplainFormat {
    Json,
    Xml,
    Text,
}

impl ExplainFormat {
    pub fn from_wire(value: Option<&str>) -> ExplainFormat {
        match value {
            Some(v) if v.eq_ignore_ascii_case("json") => ExplainFormat::Json,
            Some(v) if v.eq_ignore_ascii_case("xml") => ExplainFormat::Xml,
            _ => ExplainFormat::Text,
        }
    }
}

/// One normalized EXPLAIN row.
///
/// `id`/`parent_id` carry the nesting when the engine reports it (Postgres-style
/// plan trees); MySQL-style tabular EXPLAIN leaves `parent_id` `None`.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ExplainRow {
    pub id: Option<i64>,
    pub parent_id: Option<i64>,
    pub operation: String,
    pub object: Option<String>,
    pub cost: Option<f64>,
    pub rows: Option<u64>,
    pub extra: Option<String>,
}

/// A node in the tree view.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ExplainNode {
    pub depth: u32,
    pub label: String,
    pub detail: String,
    pub children: Vec<ExplainNode>,
}

/// Both render views over the same rows.
///
/// For a **live** plan ([`run_live`]) the tree/table are empty and the raw
/// engine output is carried verbatim in `plan` with its [`ExplainFormat`]; a
/// caller that wants the normalized views feeds rows through [`build_plan`].
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ExplainPlan {
    pub dialect: String,
    pub tree: Vec<ExplainNode>,
    pub table: Vec<ExplainRow>,
    pub format: ExplainFormat,
    pub plan: String,
}

/// Classify an engine error message into an [`ExplainErrorKind`].
pub fn classify(message: &str) -> ExplainErrorKind {
    let m = message.to_ascii_lowercase();
    let has = |needle: &str| m.contains(needle);
    if has("timeout") || has("timed out") || has("deadline") {
        ExplainErrorKind::Timeout
    } else if has("permission")
        || has("access denied")
        || has("not authorized")
        || has("privilege")
        || has("insufficient")
    {
        ExplainErrorKind::Permission
    } else if has("syntax")
        || has("parse error")
        || has("unexpected token")
        || has("unexpected end")
    {
        ExplainErrorKind::Syntax
    } else if has("connection")
        || has("could not connect")
        || has("refused")
        || has("no route")
        || has("unknown host")
        || has("communications link")
        || has("socket")
    {
        ExplainErrorKind::Connection
    } else {
        ExplainErrorKind::Other
    }
}

/// Classify and wrap an engine error message.
pub fn classify_error(message: &str) -> ExplainError {
    ExplainError::new(classify(message), message)
}

// ---------------------------------------------------------------------------
// Live EXPLAIN (T5-5): ask the engine to connect and run the plan.
// ---------------------------------------------------------------------------

/// Stable message keys the engine can send back; only these are adopted as
/// `&'static str` (anything else falls back to the kind's own key).
///
/// The `explain.reject.*` entries are also this side's own gate keys, so a
/// refusal means the same thing whether the wasm gate or the engine raised it.
const MESSAGE_KEYS: [&str; 12] = [
    "explain.error.timeout",
    "explain.error.permission",
    "explain.error.syntax",
    "explain.error.connection",
    "explain.error.other",
    "explain.reject.writeStatement",
    "explain.reject.multiStatement",
    "explain.reject.dialect",
    "explain.reject.lockingRead",
    "explain.reject.selectInto",
    "explain.reject.executableComment",
    "explain.reject.hiddenExplain",
];

pub const REJECT_WRITE_KEY: &str = "explain.reject.writeStatement";
pub const REJECT_MULTI_KEY: &str = "explain.reject.multiStatement";
/// A locking read (`FOR UPDATE` / `FOR SHARE` / `LOCK IN SHARE MODE` and the
/// PG lock modes). Its own key so an MCP caller can tell *why* it was refused
/// (the original splits `READ_ONLY` from `SQL_BLOCKED` the same way).
pub const REJECT_LOCKING_READ_KEY: &str = "explain.reject.lockingRead";
/// `INTO OUTFILE` / `INTO DUMPFILE` / `INTO @var` / `INTO <table>`.
pub const REJECT_SELECT_INTO_KEY: &str = "explain.reject.selectInto";
/// A MySQL/MariaDB executable comment (`/*! … */`, `/*M! … */`): the server
/// runs its contents, so this side cannot reason about what it hides.
pub const REJECT_EXECUTABLE_COMMENT_KEY: &str = "explain.reject.executableComment";
/// An `EXPLAIN` the prefix stripper did not remove (a leading comment sits in
/// front of it). Refused rather than wrapped, so a caller's `ANALYZE` can
/// never ride into the statement this side sends.
pub const REJECT_HIDDEN_EXPLAIN_KEY: &str = "explain.reject.hiddenExplain";

/// First keywords a live plan may start with (mirrors the engine's
/// `ExplainGate.ALLOWED_FIRST_KEYWORDS`, which is the single source of truth
/// on the Kotlin side).
const ALLOWED_FIRST_KEYWORDS: [&str; 4] = ["select", "with", "values", "table"];

/// Locking-read phrases, matched on the comment- and literal-stripped text
/// (word-boundary, case-insensitive). Mirrors the original
/// `McpSelectGuard.FORBIDDEN_PHRASES` lock entries; the PG `FOR NO KEY UPDATE`
/// / `FOR KEY SHARE` modes are covered by the `for update` / `for share`
/// entries only in part, so they are listed too.
const LOCKING_READ_PHRASES: [&str; 6] = [
    "for update",
    "for share",
    "for no key update",
    "for key share",
    "lock in share mode",
    "for browse",
];

/// Words that, standing free inside a `WITH` body or as the statement the CTEs
/// feed, make it a write (the original `SqlTypeClassifier.DML_KEYWORDS`).
const CTE_WRITE_WORDS: [&str; 4] = ["insert", "update", "delete", "merge"];

/// Words that may sit between `EXPLAIN` and the query (PG's option list).
const EXPLAIN_OPTION_WORDS: [&str; 21] = [
    "analyze",
    "analyse",
    "verbose",
    "costs",
    "buffers",
    "format",
    "timing",
    "summary",
    "settings",
    "wal",
    "generic_plan",
    "memory",
    "serialize",
    "text",
    "json",
    "xml",
    "yaml",
    "true",
    "false",
    "on",
    "off",
];

fn static_message_key(key: Option<&str>) -> Option<&'static str> {
    let key = key?;
    MESSAGE_KEYS.iter().copied().find(|known| *known == key)
}

/// Run a live EXPLAIN through the engine sidecar.
///
/// Safety is decided **before** the wire: [`validate_live_sql`] rejects writes,
/// DDL and multi-statement input, so a rejected query never reaches a database
/// (the engine repeats the gate defensively). Transport failures degrade to a
/// [`ExplainErrorKind::Connection`] error, never a panic.
pub fn run_live(
    engine: &EngineHandle,
    conn: &ConnSpec,
    sql: &str,
) -> Result<ExplainPlan, ExplainError> {
    validate_live_sql(sql)?;
    let request: Request = ExplainExecuteRequest {
        sql: sql.to_string(),
        conn: conn.clone(),
    }
    .into();
    let line = serde_json::to_string(&request).map_err(|e| {
        ExplainError::new(
            ExplainErrorKind::Other,
            format!("encode explain.execute request: {e}"),
        )
    })?;
    // `request_line` never returns the reply body in the error; the degrade
    // reason is a stable key, so no credential can leak through this path.
    let reply = engine.request_line(&line).map_err(|reason| {
        ExplainError::new(
            ExplainErrorKind::Connection,
            format!("engine request failed: {}", reason.message_key()),
        )
    })?;
    parse_live_response(&reply)
}

/// Decode an `explain.execute` reply into a plan or a classified error.
///
/// Kept separate from [`run_live`] so the wire contract is unit-testable
/// without a process.
pub fn parse_live_response(reply: &str) -> Result<ExplainPlan, ExplainError> {
    let response: ExplainExecuteResponse = serde_json::from_str(reply.trim()).map_err(|e| {
        ExplainError::new(
            ExplainErrorKind::Other,
            format!("decode explain.execute reply: {e}"),
        )
    })?;
    if response.ok {
        Ok(ExplainPlan {
            dialect: String::new(),
            tree: Vec::new(),
            table: Vec::new(),
            format: ExplainFormat::from_wire(response.format.as_deref()),
            plan: response.plan.unwrap_or_default(),
        })
    } else {
        Err(error_from_response(&response))
    }
}

fn error_from_response(response: &ExplainExecuteResponse) -> ExplainError {
    // `detail` is a one-line message; the structured dispatcher error
    // (`{"ok":false,"kind":"invalid","error":"…"}`) is the only other shape.
    let detail = response
        .detail
        .clone()
        .or_else(|| match &response.error {
            Some(ErrorValue::Message(message)) => Some(message.clone()),
            Some(ErrorValue::Structured(error)) => Some(error.message.clone()),
            None => None,
        })
        .unwrap_or_default();
    let kind = match response.kind.as_deref() {
        Some("timeout") => ExplainErrorKind::Timeout,
        Some("permission") => ExplainErrorKind::Permission,
        Some("syntax") => ExplainErrorKind::Syntax,
        Some("connection") => ExplainErrorKind::Connection,
        Some("other") => ExplainErrorKind::Other,
        // The engine uses `rejected` for the static gate; the actionable
        // family is a syntax/input problem, with a more specific key.
        Some("rejected") => ExplainErrorKind::Syntax,
        _ => classify(&detail),
    };
    match static_message_key(response.message_key.as_deref()) {
        Some(key) => ExplainError::with_key(kind, key, detail),
        None => ExplainError::new(kind, detail),
    }
}

// ---------------------------------------------------------------------------
// Production entry point (裁决 4): one call that really runs the plan
// ---------------------------------------------------------------------------

/// The key every "no plan, and not because the database said no" outcome
/// reports: the engine is missing, refused, or did not answer.
pub const KEY_EXPLAIN_UNAVAILABLE: &str = "engine.explain.unavailable";

/// Below this the reply budget cannot be honoured by the process wait; above
/// it a wedged JVM would block the calling command for too long.
const MIN_REQUEST_MS: u64 = 500;
const MAX_REQUEST_MS: u64 = 600_000;

/// Why no plan could be produced: the engine itself is unusable here.
///
/// `engine_key` is the lifecycle's own degrade key (`engine.spawn.failed`,
/// `engine.download.disabled`, …) so the reader gets the actionable sentence as
/// well as the generic [`KEY_EXPLAIN_UNAVAILABLE`] one. It never carries a
/// credential: [`DegradeReason`] holds none.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExplainUnavailable {
    pub engine_key: &'static str,
    pub detail: String,
}

/// The outcome of one production EXPLAIN.
///
/// There is no `partial`: either a plan came back (`exact`) or it did not
/// (`unresolved`, with the reason). The distinction the enum keeps is *why* —
/// refused before the wire, the engine is unusable, or the database said no —
/// because each one has a different reader action.
#[derive(Debug, Clone, PartialEq)]
pub enum ExplainResult {
    /// The engine connected and returned a plan.
    Plan(ExplainPlan),
    /// The engine jar / process is unusable in this install or session.
    Unavailable(ExplainUnavailable),
    /// Refused before the wire: a write, DDL or several statements.
    Rejected(ExplainError),
    /// The engine ran and reported a classified failure.
    Failed(ExplainError),
}

impl ExplainResult {
    /// `exact` / `unresolved` — the two values the MCP contract admits here.
    pub fn confidence(&self) -> &'static str {
        match self {
            ExplainResult::Plan(_) => "exact",
            _ => "unresolved",
        }
    }

    pub fn plan(&self) -> Option<&ExplainPlan> {
        match self {
            ExplainResult::Plan(plan) => Some(plan),
            _ => None,
        }
    }

    /// Every stable key this outcome reports, most specific first. Empty when a
    /// plan came back.
    pub fn message_keys(&self) -> Vec<&'static str> {
        match self {
            ExplainResult::Plan(_) => Vec::new(),
            ExplainResult::Unavailable(unavailable) => {
                let mut keys = vec![KEY_EXPLAIN_UNAVAILABLE];
                if unavailable.engine_key != KEY_EXPLAIN_UNAVAILABLE {
                    keys.push(unavailable.engine_key);
                }
                keys
            }
            ExplainResult::Rejected(error) | ExplainResult::Failed(error) => {
                vec![error.message_key]
            }
        }
    }

    /// A readable one-liner for the Output panel and the MCP `detail`.
    pub fn detail(&self) -> String {
        match self {
            ExplainResult::Plan(_) => String::new(),
            ExplainResult::Unavailable(unavailable) => unavailable.detail.clone(),
            ExplainResult::Rejected(error) | ExplainResult::Failed(error) => error.detail.clone(),
        }
    }
}

/// The engine surface [`run_explain`] needs.
///
/// A trait rather than a direct [`EngineHandle`] call so the reply handling (a
/// plan, a classified failure, a dead process) is testable without a JVM: the
/// production implementation is one line.
pub trait ExplainTransport {
    fn request(&self, line: &str, timeout_ms: u32) -> Result<String, DegradeReason>;
}

impl ExplainTransport for EngineHandle {
    fn request(&self, line: &str, timeout_ms: u32) -> Result<String, DegradeReason> {
        self.request_line_with_timeout(line, timeout_ms)
    }
}

/// The reply budget for one `explain.execute`, clamped to
/// [`MIN_REQUEST_MS`]..=[`MAX_REQUEST_MS`].
///
/// Taken from the connection so the JVM's own statement budget (sent on the
/// wire as `timeoutMs`) and the budget this side waits for cannot drift apart.
pub fn request_timeout_ms(conn: &ConnSpec) -> u32 {
    conn.timeout_ms.clamp(MIN_REQUEST_MS, MAX_REQUEST_MS) as u32
}

/// Run one read-only EXPLAIN through the engine sidecar (裁决 4).
///
/// The steps, in the order they must happen:
///
/// 1. [`validate_live_sql`] — a write, a DDL or a second statement is refused
///    **before** any process is spawned, so it costs no JVM and can never reach
///    a database ([`ExplainResult::Rejected`]).
/// 2. [`crate::sidecar::start`] — resolve + verify + handshake the pinned jar.
///    Any failure degrades with [`KEY_EXPLAIN_UNAVAILABLE`] plus the engine's
///    own key ([`ExplainResult::Unavailable`]); nothing is guessed.
/// 3. one `explain.execute` round trip bounded by the connection's timeout.
/// 4. the engine is stopped again, whatever the outcome.
///
/// `dialect` is a label, not a request field: the engine derives the dialect
/// from the JDBC URL it is given, which is the only value that cannot disagree
/// with the connection actually opened. It is carried into the returned plan so
/// the caller can show what it asked for.
pub fn run_explain(sql: &str, dialect: &str, conn: &ConnSpec) -> ExplainResult {
    if let Err(error) = validate_live_sql(sql) {
        return ExplainResult::Rejected(error);
    }
    let mut handle = match crate::sidecar::start(crate::sidecar::pinned_version()) {
        Ok(handle) => handle,
        Err(reason) => return ExplainResult::Unavailable(degrade(&reason)),
    };
    let result = exchange(&handle, conn, sql, dialect);
    let _ = handle.stop();
    result
}

/// The wire half of [`run_explain`], over any [`ExplainTransport`].
///
/// Public because it is the seam the tests drive; production reaches it through
/// [`run_explain`], which owns the gate and the process lifecycle.
pub fn exchange<T: ExplainTransport>(
    transport: &T,
    conn: &ConnSpec,
    sql: &str,
    dialect: &str,
) -> ExplainResult {
    // Defence in depth: no caller of `exchange` can skip the gate.
    if let Err(error) = validate_live_sql(sql) {
        return ExplainResult::Rejected(error);
    }
    let request: Request = ExplainExecuteRequest {
        sql: sql.to_string(),
        conn: conn.clone(),
    }
    .into();
    let line = match serde_json::to_string(&request) {
        Ok(line) => line,
        Err(error) => {
            return ExplainResult::Failed(ExplainError::new(
                ExplainErrorKind::Other,
                format!("encode explain.execute request: {error}"),
            ));
        }
    };
    // `request` never appears in a detail string: `ConnSpec`'s Debug redacts the
    // password and the degrade reason is a stable key.
    let reply = match transport.request(&line, request_timeout_ms(conn)) {
        Ok(reply) => reply,
        Err(reason) => return ExplainResult::Unavailable(degrade(&reason)),
    };
    match parse_live_response(&reply) {
        Ok(mut plan) => {
            plan.dialect = dialect.to_string();
            ExplainResult::Plan(plan)
        }
        Err(error) => ExplainResult::Failed(error),
    }
}

/// A lifecycle failure as the structured degrade the callers report.
fn degrade(reason: &DegradeReason) -> ExplainUnavailable {
    ExplainUnavailable {
        engine_key: reason.message_key(),
        detail: degrade_detail(reason),
    }
}

/// One readable line per lifecycle failure. No variant carries a credential.
///
/// Public because the `explain` command prints the same line: one wording for
/// "why the engine is not running", whichever entry point asked.
pub fn degrade_detail(reason: &DegradeReason) -> String {
    match reason {
        DegradeReason::BinaryMissing => "the engine jar is not in the plugin directory".to_string(),
        DegradeReason::DownloadDisabled => {
            "the engine jar is missing and engine.downloadUrl is empty".to_string()
        }
        DegradeReason::DownloadFailed(detail) => format!("engine download failed: {detail}"),
        DegradeReason::Sha256Malformed(detail) => {
            format!("the engine sha256 pin is malformed: {detail}")
        }
        DegradeReason::Sha256Mismatch { expected, actual } => {
            format!("engine sha256 mismatch: expected {expected}, got {actual}")
        }
        DegradeReason::SpawnFailed(detail) => format!("engine spawn failed: {detail}"),
        DegradeReason::ProgramNotGranted => "process:java is not granted".to_string(),
        DegradeReason::ProgramNotApproved => {
            "process:java is granted but no java executable is approved yet".to_string()
        }
        DegradeReason::ProgramChanged => {
            "the approved java executable changed or disappeared".to_string()
        }
        DegradeReason::JavaUnsupportedVersion {
            class_file,
            max_supported,
        } => format!(
            "the engine jar needs class file version {class_file} and this java accepts up to \
             {max_supported}: install a newer JDK (17 or later)"
        ),
        DegradeReason::HandshakeFailed(detail) => format!("engine handshake failed: {detail}"),
        DegradeReason::VersionMismatch { expected, got } => {
            format!("engine version mismatch: expected {expected}, got {got}")
        }
        DegradeReason::Crashed => "the engine process crashed".to_string(),
    }
}

/// The pure half of the live gate: exactly one read-only query statement.
///
/// The clause list mirrors the engine's `ExplainGate` (SELECT / WITH / VALUES /
/// TABLE). An `EXPLAIN` prefix is stripped first (including PG's option list
/// and `ANALYZE`, which would actually execute the query).
///
/// After the first keyword is admitted, the statement is checked again on
/// text with comments and literals blanked out, for the read shapes the
/// original `McpSelectGuard` refuses and a first-keyword test cannot see:
/// locking reads, `SELECT … INTO`, and a `WITH` that writes. The checks are
/// lexical (there is no SQL parser on this side), so they run on the masked
/// text — a column called `update_time` or a literal `'for update'` must not
/// trip them.
///
/// This is the one gate every entry point shares: [`run_explain`] calls it
/// before it spawns anything, [`exchange`] repeats it defensively, and the
/// engine repeats it once more on its own side.
pub fn validate_live_sql(sql: &str) -> Result<(), ExplainError> {
    if sql.trim().is_empty() {
        return Err(ExplainError::with_key(
            ExplainErrorKind::Syntax,
            "explain.error.syntax",
            "sql is empty",
        ));
    }
    // First, before anything is parsed: a MySQL/MariaDB executable comment is
    // SQL to the server and "just a comment" to this lexer, so nothing this
    // side would conclude about the rest of the statement can be trusted.
    if let Some(opener) = find_executable_comment(sql) {
        return Err(executable_comment_error(opener));
    }
    let statements = split_top_level_statements(sql);
    if statements.len() != 1 {
        return Err(ExplainError::with_key(
            ExplainErrorKind::Syntax,
            REJECT_MULTI_KEY,
            format!(
                "exactly one statement can be explained, got {}",
                statements.len()
            ),
        ));
    }
    let statement = statements[0];
    // An `EXPLAIN` a leading comment hides from `strip_explain_prefix`. It is
    // already refused by the first-keyword test below (`explain` is not an
    // allowed leading word); naming it here keeps that outcome explicit rather
    // than a side effect of the two functions disagreeing about comments.
    if first_keyword(statement).as_deref() == Some("explain")
        && strip_explain_prefix(statement).len() == statement.len()
    {
        return Err(ExplainError::with_key(
            ExplainErrorKind::Syntax,
            REJECT_HIDDEN_EXPLAIN_KEY,
            "an EXPLAIN prefix behind a leading comment cannot be stripped; send the bare query",
        ));
    }
    let query = strip_explain_prefix(statement);
    let keyword = first_keyword(query);
    if !matches!(&keyword, Some(k) if ALLOWED_FIRST_KEYWORDS.contains(&k.as_str())) {
        return Err(ExplainError::with_key(
            ExplainErrorKind::Syntax,
            REJECT_WRITE_KEY,
            format!(
                "only read-only SELECT/WITH/VALUES/TABLE queries can be explained, first keyword: {}",
                keyword.as_deref().unwrap_or("<none>")
            ),
        ));
    }
    let lower = mask_comments_and_literals(query).to_ascii_lowercase();
    // For a `WITH`, "it writes" is the more specific reason than "it has an
    // INTO somewhere": `INSERT INTO …` inside a CTE body would otherwise be
    // reported as a `SELECT INTO`. Either way it is refused.
    let refused = (keyword.as_deref() == Some("with"))
        .then(|| cte_write_reason(&lower))
        .flatten()
        .or_else(|| locking_read_reason(&lower))
        .or_else(|| select_into_reason(&lower, query));
    if let Some((key, reason)) = refused {
        return Err(ExplainError::with_key(
            ExplainErrorKind::Syntax,
            key,
            reason,
        ));
    }
    Ok(())
}

/// The first locking-read clause in the masked text, as `(key, reason)`.
fn locking_read_reason(lower: &str) -> Option<(&'static str, String)> {
    LOCKING_READ_PHRASES
        .iter()
        .find(|phrase| contains_free_phrase(lower, phrase))
        .map(|phrase| {
            (
                REJECT_LOCKING_READ_KEY,
                format!("locking read clause `{phrase}`"),
            )
        })
}

/// What a `SELECT … INTO` would write to, if the statement has one.
///
/// `INTO` followed by anything but whitespace is a write: `OUTFILE` /
/// `DUMPFILE` write a server file, `@var` a session variable, a bare name a
/// new table. An `INTO` at the very end is malformed and refused rather than
/// read as harmless (the original `SqlTypeClassifier.intoWrites` is
/// fail-closed the same way).
///
/// Runs on the **masked** text, where a quoted identifier (`[bak]`, `` `bak` ``)
/// has been blanked. `INTO [bak]` creates a table just as `INTO bak` does, so
/// a target that was masked out must still count: the rule is therefore "any
/// non-whitespace run after `INTO` is a target". The reason names the target's
/// first word from the masked text, and the unmasked source (`source`) is
/// consulted only to tell a quoted target from an unquoted one. The one thing
/// that may follow `INTO` harmlessly is nothing — a `SELECT … FROM a INTO` is
/// malformed on every dialect here.
fn select_into_reason(lower: &str, source: &str) -> Option<(&'static str, String)> {
    // The first `INTO` decides: in a SELECT a free-standing `INTO` *is* the
    // INTO clause (it is reserved on every dialect here), and whatever follows
    // it is what gets written. So the decision is already made; the rest of
    // this only names the target for the reason.
    let at = find_free_word(lower, "into")?;
    // A quoted identifier was blanked in the masked text, so the next *word*
    // there is not the target: `INTO [bak] FROM [s]` would be reported as
    // writing `from`. Read the first byte of the target from the **unmasked**
    // source instead — masking keeps every offset, so `at + 4` names the same
    // place in both strings.
    let first = source
        .get(at + 4..)
        .map(|tail| tail.trim_start().as_bytes().first().copied())
        .unwrap_or(None);
    let Some(first) = first else {
        return Some((
            REJECT_SELECT_INTO_KEY,
            "SELECT INTO with nothing after it".to_string(),
        ));
    };
    if matches!(first, b'\'' | b'"' | b'`' | b'[') {
        return Some((
            REJECT_SELECT_INTO_KEY,
            "SELECT INTO writes a quoted target".to_string(),
        ));
    }
    // Not quoted: the word after `INTO` is the target, read from the masked
    // text so that a comment splitting the clause is not what gets named.
    let after = lower[at + 4..].trim_start();
    let target = after
        .chars()
        .take_while(|c| {
            c.is_ascii_alphanumeric() || *c == '_' || *c == '@' || *c == '.' || *c == '$'
        })
        .collect::<String>();
    let reason = if target.is_empty() {
        "SELECT INTO writes a target this side does not name".to_string()
    } else {
        format!("SELECT INTO writes `{target}`")
    };
    Some((REJECT_SELECT_INTO_KEY, reason))
}

/// The first free-standing DML word after the leading `WITH`.
fn cte_write_reason(lower: &str) -> Option<(&'static str, String)> {
    free_words(lower)
        .skip(1)
        .find(|word| CTE_WRITE_WORDS.contains(word))
        .map(|word| (REJECT_WRITE_KEY, format!("WITH body contains `{word}`")))
}

/// The single read-only statement underneath any `EXPLAIN` wrapper.
///
/// Host callers run the shared gate with [`validate_live_sql`] and then use
/// this to build a dialect-specific EXPLAIN. Stripping here (not forwarding
/// the caller's text) is what keeps `ANALYZE` — which really executes the
/// query — out of the statement sent to the database.
pub fn read_only_query(sql: &str) -> Result<&str, ExplainError> {
    validate_live_sql(sql)?;
    let statements = split_top_level_statements(sql);
    debug_assert_eq!(statements.len(), 1, "the gate admitted exactly one");
    Ok(strip_explain_prefix(statements[0]).trim())
}

/// Split at top-level `;`, skipping string literals and comments.
///
/// The executable-comment refusal lives in [`validate_live_sql`], which every
/// caller goes through first; this only counts statements.
fn split_top_level_statements(sql: &str) -> Vec<&str> {
    let bytes = sql.as_bytes();
    let mut statements = Vec::new();
    let mut start = 0;
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            quote @ (b'\'' | b'"' | b'`') => {
                i += 1;
                while i < bytes.len() {
                    if bytes[i] == quote {
                        if i + 1 < bytes.len() && bytes[i + 1] == quote {
                            i += 2; // doubled quote stays inside the literal
                            continue;
                        }
                        i += 1;
                        break;
                    }
                    i += 1;
                }
            }
            b'[' => {
                i += 1;
                while i < bytes.len() && bytes[i] != b']' {
                    i += 1;
                }
                if i < bytes.len() {
                    i += 1;
                }
            }
            // `--` starts a comment only when followed by whitespace or the
            // end of input. MySQL reads `--\u{a0}` (a non-ASCII space) as two
            // minus signs, so the text after it is *not* a comment there; if
            // this side swallowed it, `--\u{a0}; DELETE …` would count as one
            // statement and go to the server as two.
            b'-' if bytes.get(i + 1) == Some(&b'-') && is_line_comment_start(bytes, i) => {
                // The comment ends at `\r` as well as `\n`: PostgreSQL's lexer
                // ends a `--` comment at a bare `\r`, and `SELECT 1 --\r; DELETE`
                // is two statements to the server.
                while i < bytes.len() && bytes[i] != b'\n' && bytes[i] != b'\r' {
                    i += 1;
                }
            }
            b'/' if bytes.get(i + 1) == Some(&b'*') => {
                i += 2;
                while i + 1 < bytes.len() && !(bytes[i] == b'*' && bytes[i + 1] == b'/') {
                    i += 1;
                }
                i = (i + 2).min(bytes.len());
            }
            b';' => {
                let statement = sql[start..i].trim();
                if !statement.is_empty() {
                    statements.push(statement);
                }
                i += 1;
                start = i;
            }
            _ => i += 1,
        }
    }
    let tail = sql[start..].trim();
    if !tail.is_empty() {
        statements.push(tail);
    }
    statements
}

/// The refusal for an executable comment that opens with `opener`.
fn executable_comment_error(opener: &str) -> ExplainError {
    ExplainError::with_key(
        ExplainErrorKind::Syntax,
        REJECT_EXECUTABLE_COMMENT_KEY,
        format!("executable comments are not explained: the server runs their contents ({opener})"),
    )
}

/// Is the `--` at `i` a line-comment opener (MySQL: only before whitespace,
/// a control char, or the end of input)?
fn is_line_comment_start(bytes: &[u8], i: usize) -> bool {
    match bytes.get(i + 2) {
        None => true,
        Some(next) => next.is_ascii_whitespace(),
    }
}

/// The opener of the first MySQL/MariaDB executable comment, if any.
///
/// `/*!` and `/*M!` (case-insensitive, optionally followed by a version number
/// such as `/*!50000`) are comments to this lexer but SQL to the server. Found
/// outside string literals — a quoted `'/*!'` is just text.
fn find_executable_comment(sql: &str) -> Option<&'static str> {
    let bytes = sql.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            quote @ (b'\'' | b'"' | b'`') => {
                i += 1;
                while i < bytes.len() {
                    if bytes[i] == quote {
                        if i + 1 < bytes.len() && bytes[i + 1] == quote {
                            i += 2;
                            continue;
                        }
                        i += 1;
                        break;
                    }
                    i += 1;
                }
            }
            b'-' if bytes.get(i + 1) == Some(&b'-') && is_line_comment_start(bytes, i) => {
                while i < bytes.len() && bytes[i] != b'\n' && bytes[i] != b'\r' {
                    i += 1;
                }
            }
            b'/' if bytes.get(i + 1) == Some(&b'*') => {
                if is_executable_comment_opener(bytes, i) {
                    return Some(if bytes[i + 2] == b'!' { "/*!" } else { "/*M!" });
                }
                i += 2;
                while i + 1 < bytes.len() && !(bytes[i] == b'*' && bytes[i + 1] == b'/') {
                    i += 1;
                }
                i = (i + 2).min(bytes.len());
            }
            _ => i += 1,
        }
    }
    None
}

/// `/*!` or `/*M!` (either case) at `i`.
fn is_executable_comment_opener(bytes: &[u8], i: usize) -> bool {
    debug_assert!(bytes[i] == b'/' && bytes.get(i + 1) == Some(&b'*'));
    match bytes.get(i + 2) {
        Some(b'!') => true,
        Some(b'm' | b'M') => bytes.get(i + 3) == Some(&b'!'),
        _ => false,
    }
}

fn starts_with_explain_keyword(sql: &str) -> bool {
    let bytes = sql.as_bytes();
    if bytes.len() < 7 || !bytes[..7].eq_ignore_ascii_case(b"EXPLAIN") {
        return false;
    }
    bytes.len() == 7 || !(bytes[7].is_ascii_alphanumeric() || bytes[7] == b'_')
}

/// Strip `EXPLAIN` plus its option list; returns the query text (or `""`).
fn strip_explain_prefix(sql: &str) -> &str {
    if !starts_with_explain_keyword(sql) {
        return sql;
    }
    let bytes = sql.as_bytes();
    let len = bytes.len();
    let mut i = 7;
    while i < len {
        match bytes[i] {
            byte if byte.is_ascii_whitespace() => i += 1,
            b'-' if bytes.get(i + 1) == Some(&b'-') && is_line_comment_start(bytes, i) => {
                while i < len && bytes[i] != b'\n' && bytes[i] != b'\r' {
                    i += 1;
                }
            }
            b'/' if bytes.get(i + 1) == Some(&b'*') => {
                i += 2;
                while i + 1 < len && !(bytes[i] == b'*' && bytes[i + 1] == b'/') {
                    i += 1;
                }
                i = (i + 2).min(len);
            }
            b'(' => i = skip_balanced_parentheses(bytes, i),
            byte if byte.is_ascii_alphanumeric() || byte == b'_' || byte == b'$' => {
                let mut j = i;
                while j < len
                    && (bytes[j].is_ascii_alphanumeric() || bytes[j] == b'_' || bytes[j] == b'$')
                {
                    j += 1;
                }
                if !EXPLAIN_OPTION_WORDS.contains(&sql[i..j].to_ascii_lowercase().as_str()) {
                    return &sql[i..];
                }
                i = j;
            }
            _ => return &sql[i..],
        }
    }
    ""
}

fn skip_balanced_parentheses(bytes: &[u8], from: usize) -> usize {
    let mut depth = 0usize;
    let mut i = from;
    while i < bytes.len() {
        match bytes[i] {
            b'(' => depth += 1,
            b')' => {
                depth -= 1;
                if depth == 0 {
                    return i + 1;
                }
            }
            _ => {}
        }
        i += 1;
    }
    bytes.len()
}

/// The first word of a statement (lowercased), skipping comments and leading
/// parentheses — the same lexical boundary the engine's `ExplainGate` uses.
fn first_keyword(sql: &str) -> Option<String> {
    let bytes = sql.as_bytes();
    let len = bytes.len();
    let mut i = 0;
    while i < len {
        match bytes[i] {
            byte if byte.is_ascii_whitespace() => i += 1,
            b'(' => i += 1,
            b'#' => {
                while i < len && bytes[i] != b'\n' && bytes[i] != b'\r' {
                    i += 1;
                }
            }
            b'-' if bytes.get(i + 1) == Some(&b'-') && is_line_comment_start(bytes, i) => {
                while i < len && bytes[i] != b'\n' && bytes[i] != b'\r' {
                    i += 1;
                }
            }
            b'/' if bytes.get(i + 1) == Some(&b'*') => {
                i += 2;
                while i + 1 < len && !(bytes[i] == b'*' && bytes[i + 1] == b'/') {
                    i += 1;
                }
                i = (i + 2).min(len);
            }
            byte if byte.is_ascii_alphanumeric() || byte == b'_' || byte == b'$' => {
                let mut j = i;
                while j < len
                    && (bytes[j].is_ascii_alphanumeric() || bytes[j] == b'_' || bytes[j] == b'$')
                {
                    j += 1;
                }
                return Some(sql[i..j].to_ascii_lowercase());
            }
            _ => return None,
        }
    }
    None
}

/// The statement with every comment and every quoted region replaced by
/// spaces, so only the words the database would parse as SQL remain.
///
/// Unquoted text is left exactly as it is (including case); callers lowercase
/// the result. The literal's own quotes are blanked too, so a quote character
/// never survives to be mistaken for a delimiter.
fn mask_comments_and_literals(sql: &str) -> String {
    let bytes = sql.as_bytes();
    let len = bytes.len();
    let mut out = sql.to_string().into_bytes();
    let mut i = 0;
    // Blank `[from, to)` — but keep line breaks, so the text stays line-oriented.
    let blank = |out: &mut Vec<u8>, from: usize, to: usize| {
        for byte in &mut out[from..to] {
            if *byte != b'\n' && *byte != b'\r' {
                *byte = b' ';
            }
        }
    };
    while i < len {
        match bytes[i] {
            quote @ (b'\'' | b'"' | b'`') => {
                let start = i;
                i += 1;
                while i < len {
                    if bytes[i] == quote {
                        if i + 1 < len && bytes[i + 1] == quote {
                            i += 2; // doubled quote stays inside the literal
                            continue;
                        }
                        i += 1;
                        break;
                    }
                    i += 1;
                }
                blank(&mut out, start, i.min(len));
            }
            b'[' => {
                let start = i;
                i += 1;
                while i < len && bytes[i] != b']' {
                    i += 1;
                }
                if i < len {
                    i += 1;
                }
                blank(&mut out, start, i.min(len));
            }
            b'#' => {
                let start = i;
                while i < len && bytes[i] != b'\n' && bytes[i] != b'\r' {
                    i += 1;
                }
                blank(&mut out, start, i);
            }
            b'-' if bytes.get(i + 1) == Some(&b'-') && is_line_comment_start(bytes, i) => {
                let start = i;
                while i < len && bytes[i] != b'\n' && bytes[i] != b'\r' {
                    i += 1;
                }
                blank(&mut out, start, i);
            }
            b'/' if bytes.get(i + 1) == Some(&b'*') => {
                let start = i;
                i += 2;
                while i + 1 < len && !(bytes[i] == b'*' && bytes[i + 1] == b'/') {
                    i += 1;
                }
                i = (i + 2).min(len);
                blank(&mut out, start, i);
            }
            _ => i += 1,
        }
    }
    // Only ASCII bytes were replaced, so the string is still valid UTF-8.
    String::from_utf8(out).unwrap_or_default()
}

fn is_word_byte(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || byte == b'_' || byte == b'$'
}

/// Offset of the first `needle` in `haystack` that stands as a whole word
/// (not glued to an identifier character on either side).
fn find_free_word(haystack: &str, needle: &str) -> Option<usize> {
    let bytes = haystack.as_bytes();
    let needle_bytes = needle.as_bytes();
    let mut from = 0;
    while let Some(at) = haystack[from..].find(needle) {
        let at = from + at;
        let before_ok = at == 0 || !is_word_byte(bytes[at - 1]);
        let end = at + needle_bytes.len();
        let after_ok = end >= bytes.len() || !is_word_byte(bytes[end]);
        if before_ok && after_ok {
            return Some(at);
        }
        from = at + 1;
    }
    None
}

/// Does `phrase` (words separated by single spaces) occur in `haystack` with
/// any run of whitespace between its words, each word standing free?
fn contains_free_phrase(haystack: &str, phrase: &str) -> bool {
    let words: Vec<&str> = phrase.split(' ').collect();
    let bytes = haystack.as_bytes();
    let mut from = 0;
    while let Some(at) = find_free_word(&haystack[from..], words[0]) {
        let at = from + at;
        let mut cursor = at + words[0].len();
        let mut matched = true;
        for word in &words[1..] {
            // Exactly the whitespace between two words: no punctuation, no
            // comment remnant — `for -- x\n update` has a blanked comment
            // between the words and is still a comment, not a clause.
            let ws = cursor
                + haystack[cursor..]
                    .bytes()
                    .take_while(|b| b.is_ascii_whitespace())
                    .count();
            if ws == cursor || !haystack[ws..].starts_with(word) {
                matched = false;
                break;
            }
            let end = ws + word.len();
            if end < bytes.len() && is_word_byte(bytes[end]) {
                matched = false;
                break;
            }
            cursor = end;
        }
        if matched {
            return true;
        }
        from = at + 1;
    }
    false
}

/// Every identifier-shaped word in the masked text, in order.
fn free_words(masked: &str) -> impl Iterator<Item = &str> {
    let bytes = masked.as_bytes();
    let mut i = 0;
    std::iter::from_fn(move || {
        while i < bytes.len() && !is_word_byte(bytes[i]) {
            i += 1;
        }
        if i >= bytes.len() {
            return None;
        }
        let start = i;
        while i < bytes.len() && is_word_byte(bytes[i]) {
            i += 1;
        }
        Some(&masked[start..i])
    })
}

/// Build both views for a dialect from normalized rows.
pub fn build_plan(dialect: &str, rows: Vec<ExplainRow>) -> ExplainPlan {
    let tree = build_tree(&rows);
    ExplainPlan {
        dialect: dialect.to_string(),
        tree,
        table: rows,
        format: ExplainFormat::Text,
        plan: String::new(),
    }
}

/// Normalize `column → value` rows (e.g. MySQL `EXPLAIN` output) into [`ExplainRow`]s.
pub fn rows_from_columns(rows: &[Vec<(String, String)>]) -> Vec<ExplainRow> {
    rows.iter()
        .map(|cols| {
            let get = |key: &str| {
                cols.iter()
                    .find(|(k, _)| k.eq_ignore_ascii_case(key))
                    .map(|(_, v)| v.trim())
                    .filter(|v| !v.is_empty())
            };
            ExplainRow {
                id: get("id").and_then(|v| v.parse().ok()),
                parent_id: get("parent_id").and_then(|v| v.parse().ok()),
                operation: get("select_type")
                    .or_else(|| get("operation"))
                    .or_else(|| get("type"))
                    .or_else(|| get("node type"))
                    .unwrap_or("")
                    .to_string(),
                object: get("table").map(str::to_string),
                cost: get("cost")
                    .or_else(|| get("total_cost"))
                    .and_then(|v| v.parse().ok()),
                rows: get("rows").and_then(|v| v.parse().ok()),
                extra: get("extra").map(str::to_string),
            }
        })
        .collect()
}

fn label(row: &ExplainRow) -> String {
    match &row.object {
        Some(object) if !object.is_empty() => format!("{} on {}", row.operation, object),
        _ => row.operation.clone(),
    }
}

fn detail(row: &ExplainRow) -> String {
    let mut parts = Vec::new();
    if let Some(cost) = row.cost {
        parts.push(format!("cost={cost}"));
    }
    if let Some(rows) = row.rows {
        parts.push(format!("rows={rows}"));
    }
    if let Some(extra) = &row.extra
        && !extra.is_empty()
    {
        parts.push(extra.clone());
    }
    parts.join(", ")
}

fn build_tree(rows: &[ExplainRow]) -> Vec<ExplainNode> {
    if rows.iter().any(|r| r.parent_id.is_some()) {
        let ids: std::collections::BTreeSet<i64> = rows.iter().filter_map(|r| r.id).collect();
        rows.iter()
            .filter(|r| match r.parent_id {
                None => true,
                Some(parent) => !ids.contains(&parent),
            })
            .map(|r| build_node(r, 0, rows))
            .collect()
    } else {
        // Tabular EXPLAIN: rows are siblings; the tree is a flat list.
        rows.iter()
            .map(|r| ExplainNode {
                depth: 0,
                label: label(r),
                detail: detail(r),
                children: Vec::new(),
            })
            .collect()
    }
}

fn build_node(row: &ExplainRow, depth: u32, all: &[ExplainRow]) -> ExplainNode {
    let children = match row.id {
        Some(id) => all
            .iter()
            .filter(|c| c.parent_id == Some(id))
            .map(|c| build_node(c, depth + 1, all))
            .collect(),
        None => Vec::new(),
    };
    ExplainNode {
        depth,
        label: label(row),
        detail: detail(row),
        children,
    }
}

#[cfg(test)]
mod tests {
    use super::host_explain::{HostPlanError, wrap_explain};
    use super::*;

    fn row(id: Option<i64>, parent: Option<i64>, op: &str, obj: &str) -> ExplainRow {
        ExplainRow {
            id,
            parent_id: parent,
            operation: op.to_string(),
            object: Some(obj.to_string()),
            cost: Some(1.5),
            rows: Some(10),
            extra: None,
        }
    }

    // ---- classification (≥4) ----

    #[test]
    fn classifies_timeout() {
        let e = classify_error("canceling statement due to statement timeout");
        assert_eq!(e.kind, ExplainErrorKind::Timeout);
        assert_eq!(e.message_key, "explain.error.timeout");
    }

    #[test]
    fn classifies_permission() {
        assert_eq!(
            classify("SELECT command denied: permission denied for table t"),
            ExplainErrorKind::Permission
        );
    }

    #[test]
    fn classifies_syntax() {
        assert_eq!(
            classify("You have an error: syntax error near 'FORM'"),
            ExplainErrorKind::Syntax
        );
    }

    #[test]
    fn classifies_connection() {
        assert_eq!(
            classify("Communications link failure: connection refused"),
            ExplainErrorKind::Connection
        );
    }

    #[test]
    fn classifies_other_and_prefers_timeout_over_connection() {
        assert_eq!(classify("something odd happened"), ExplainErrorKind::Other);
        // "connection timeout" is a timeout (the actionable cause), not generic.
        assert_eq!(
            classify("connection timeout exceeded"),
            ExplainErrorKind::Timeout
        );
        assert_eq!(ExplainErrorKind::Other.message_key(), "explain.error.other");
    }

    // ---- tree / table views (≥3) ----

    #[test]
    fn tabular_rows_become_a_flat_tree_and_full_table() {
        let rows = vec![
            row(Some(1), None, "SIMPLE", "sys_user"),
            row(Some(1), None, "SIMPLE", "sys_order"),
        ];
        let plan = build_plan("MySQL", rows);
        assert_eq!(plan.table.len(), 2, "table view keeps every row");
        assert_eq!(plan.tree.len(), 2, "no parent ids → flat siblings");
        assert_eq!(plan.tree[0].label, "SIMPLE on sys_user");
        assert_eq!(plan.tree[0].depth, 0);
        assert_eq!(plan.dialect, "MySQL");
    }

    #[test]
    fn parent_ids_build_a_nested_tree() {
        let rows = vec![
            row(Some(1), None, "Nested Loop", "(root)"),
            row(Some(2), Some(1), "Index Scan", "sys_user"),
            row(Some(3), Some(2), "Bitmap Heap Scan", "sys_order"),
        ];
        let plan = build_plan("PostgreSQL", rows);
        assert_eq!(plan.table.len(), 3);
        assert_eq!(plan.tree.len(), 1, "one root");
        let root = &plan.tree[0];
        assert_eq!(root.depth, 0);
        assert_eq!(root.children.len(), 1);
        assert_eq!(root.children[0].depth, 1);
        assert_eq!(root.children[0].children[0].depth, 2);
        assert_eq!(root.children[0].label, "Index Scan on sys_user");
    }

    #[test]
    fn rows_from_mysql_columns_maps_the_known_keys() {
        let cols = vec![
            vec![
                ("id".to_string(), "1".to_string()),
                ("select_type".to_string(), "SIMPLE".to_string()),
                ("table".to_string(), "sys_user".to_string()),
                ("type".to_string(), "ALL".to_string()),
                ("rows".to_string(), "42".to_string()),
                ("Extra".to_string(), "Using where".to_string()),
            ],
            vec![
                ("id".to_string(), "1".to_string()),
                ("select_type".to_string(), "SIMPLE".to_string()),
                ("table".to_string(), "sys_order".to_string()),
                ("rows".to_string(), "7".to_string()),
            ],
        ];
        let rows = rows_from_columns(&cols);
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].id, Some(1));
        assert_eq!(rows[0].operation, "SIMPLE");
        assert_eq!(rows[0].object.as_deref(), Some("sys_user"));
        assert_eq!(rows[0].rows, Some(42));
        assert_eq!(rows[0].extra.as_deref(), Some("Using where"));
        assert!(rows[1].extra.is_none());
    }

    // ---- live gate: validation (pure, no connection) ----

    #[test]
    fn allows_single_read_only_queries() {
        for sql in [
            "SELECT 1",
            "select * from sys_user where id = 1",
            "SELECT * FROM t WHERE id = ?",
            "WITH x AS (SELECT 1) SELECT * FROM x",
            "VALUES (1), (2)",
            "TABLE sys_user",
            "EXPLAIN SELECT 1",
            "EXPLAIN ANALYZE (FORMAT JSON) SELECT 1",
            "-- get users\nSELECT 1",
            "SELECT ';' AS semicolon",
            // Ordinary comments and the lexical shapes they may take.
            "SELECT 1 /* ; not a statement */",
            "SELECT 1 -- ; not a statement\n",
            "SELECT * FROM t -- normal comment\r\n",
            "SELECT 1 --\tcomment\n",
            "SELECT * FROM t /* x is not executable: no bang */",
            // A comment between EXPLAIN and its ANALYZE option, or between the
            // option and the query, is still stripped.
            "EXPLAIN ANALYZE /* x */ SELECT 1",
            "EXPLAIN (ANALYZE) /*x*/ SELECT 1",
            "EXPLAIN ANALYSE SELECT 1",
            "EXPLAIN (ANALYZE, BUFFERS) SELECT * FROM t",
            "explain analyze select 1",
        ] {
            assert!(validate_live_sql(sql).is_ok(), "should accept: {sql}");
        }
    }

    #[test]
    fn read_shapes_the_original_guard_refuses_are_refused_here() {
        // Each refused shape with the key a caller branches on and the text
        // that names the rule that fired. The key is what the caller reads
        // once the four read-shape keys are merged (they alias
        // `writeStatement` until then); the reason is distinct today, so it is
        // what proves *which* rule refused — a `WITH … INSERT INTO …` must be
        // reported as a writable CTE, not as a `SELECT INTO`.
        let cases: &[(&str, &str, &str)] = &[
            // Locking reads (McpSelectGuard.FORBIDDEN_PHRASES).
            (
                "SELECT * FROM t FOR UPDATE",
                REJECT_LOCKING_READ_KEY,
                "locking read clause `for update`",
            ),
            (
                "SELECT * FROM t FOR UPDATE OF t NOWAIT",
                REJECT_LOCKING_READ_KEY,
                "locking read clause `for update`",
            ),
            (
                "SELECT * FROM t FOR UPDATE SKIP LOCKED",
                REJECT_LOCKING_READ_KEY,
                "locking read clause `for update`",
            ),
            (
                "SELECT * FROM t FOR SHARE",
                REJECT_LOCKING_READ_KEY,
                "locking read clause `for share`",
            ),
            (
                "SELECT * FROM t FOR NO KEY UPDATE",
                REJECT_LOCKING_READ_KEY,
                "locking read clause `for no key update`",
            ),
            (
                "SELECT * FROM t FOR KEY SHARE",
                REJECT_LOCKING_READ_KEY,
                "locking read clause `for key share`",
            ),
            (
                "SELECT * FROM t LOCK IN SHARE MODE",
                REJECT_LOCKING_READ_KEY,
                "locking read clause `lock in share mode`",
            ),
            (
                "TABLE t FOR UPDATE",
                REJECT_LOCKING_READ_KEY,
                "locking read clause `for update`",
            ),
            // SELECT INTO: file, session variable, new table.
            (
                "SELECT * FROM t INTO OUTFILE '/tmp/x'",
                REJECT_SELECT_INTO_KEY,
                "SELECT INTO writes `outfile`",
            ),
            (
                "SELECT * FROM t INTO DUMPFILE '/tmp/x'",
                REJECT_SELECT_INTO_KEY,
                "SELECT INTO writes `dumpfile`",
            ),
            (
                "SELECT * FROM t INTO @v",
                REJECT_SELECT_INTO_KEY,
                "SELECT INTO writes `@v`",
            ),
            (
                "SELECT * FROM t INTO new_t",
                REJECT_SELECT_INTO_KEY,
                "SELECT INTO writes `new_t`",
            ),
            // A comment splitting the clause is not a way around it.
            (
                "SELECT * FROM t INTO /*! x */ OUTFILE '/tmp/x'",
                REJECT_EXECUTABLE_COMMENT_KEY,
                "executable comments are not explained: the server runs their contents (/*!)",
            ),
            (
                "SELECT * FROM t INTO /* x */ OUTFILE '/tmp/x'",
                REJECT_SELECT_INTO_KEY,
                "SELECT INTO writes `outfile`",
            ),
            (
                "SELECT [a] INTO [bak] FROM [s]",
                REJECT_SELECT_INTO_KEY,
                "SELECT INTO writes a quoted target",
            ),
            // The masked target on its own, with nothing after it: the shape
            // that a "first word after INTO" rule would have let through.
            (
                "SELECT * FROM t INTO [bak]",
                REJECT_SELECT_INTO_KEY,
                "SELECT INTO writes a quoted target",
            ),
            (
                "SELECT * FROM t INTO `bak`",
                REJECT_SELECT_INTO_KEY,
                "SELECT INTO writes a quoted target",
            ),
            // A writable CTE, and a CTE feeding a DML statement.
            (
                "WITH d AS (DELETE FROM t RETURNING *) SELECT * FROM d",
                REJECT_WRITE_KEY,
                "WITH body contains `delete`",
            ),
            (
                "WITH d AS (SELECT 1) DELETE FROM t",
                REJECT_WRITE_KEY,
                "WITH body contains `delete`",
            ),
            (
                "WITH x AS (INSERT INTO t VALUES (1) RETURNING *) SELECT * FROM x",
                REJECT_WRITE_KEY,
                "WITH body contains `insert`",
            ),
            (
                "WITH x AS (UPDATE t SET a = 1 RETURNING *) SELECT * FROM x",
                REJECT_WRITE_KEY,
                "WITH body contains `update`",
            ),
            (
                "WITH s AS (SELECT 1) MERGE INTO t USING s ON t.id = s.id WHEN MATCHED THEN UPDATE SET a = 1",
                REJECT_WRITE_KEY,
                "WITH body contains `merge`",
            ),
            (
                "EXPLAIN (COSTS, BUFFERS) WITH d AS (DELETE FROM t RETURNING *) SELECT * FROM d",
                REJECT_WRITE_KEY,
                "WITH body contains `delete`",
            ),
        ];
        for (sql, key, reason) in cases {
            let error = validate_live_sql(sql).expect_err("must refuse");
            assert_eq!(error.kind, ExplainErrorKind::Syntax, "{sql}");
            assert_eq!(error.message_key, *key, "{sql}");
            assert_eq!(error.detail, *reason, "{sql}");
        }
    }

    #[test]
    fn executable_comments_are_refused_whatever_they_wrap() {
        for sql in [
            "SELECT 1 /*! , (SELECT 1) */",
            "SELECT 1 /*! ; DELETE FROM t */",
            "SELECT 1 /*!50000 ; DELETE FROM t */",
            "SELECT 1 /*M! ; DELETE FROM t */",
            "SELECT * FROM t /*! INTO OUTFILE '/tmp/x' */",
            "SELECT 1 /*! FOR UPDATE */",
            "SELECT 1; /*! */ DELETE FROM t",
            "SELECT 'it''s' /*! ; DELETE FROM t */",
            "SELECT * FROM t /*! FOR UPDATE */ , (SELECT 1) d",
            "SELECT /*!50000 SQL_NO_CACHE */ * FROM t FOR UPDATE",
            "SELECT 1 \u{a0}/*! DELETE FROM t */",
            // Case and the version-number form.
            "SELECT 1 /*!m ; DELETE FROM t */",
            "SELECT 1 /*M!100100 ; DELETE FROM t */",
            // The executable comment sits between EXPLAIN and its option: the
            // prefix would be stripped cleanly, but what is left is not
            // something this side can vouch for.
            "EXPLAIN ANALYZE /*! x */ SELECT pg_sleep(10)",
        ] {
            let error = validate_live_sql(sql).expect_err("must refuse");
            assert_eq!(error.message_key, REJECT_EXECUTABLE_COMMENT_KEY, "{sql}");
            // The host path refuses before anything is wrapped.
            for driver in ["mysql", "postgresql"] {
                let wrapped = wrap_explain(sql, driver);
                assert!(
                    matches!(wrapped, Err(HostPlanError::Refused(_))),
                    "{sql} / {driver} -> {wrapped:?}"
                );
            }
        }
        // A quoted `/*!` is text, not an executable comment.
        assert!(validate_live_sql("SELECT '/*! not a comment */' AS s").is_ok());
        assert!(validate_live_sql("SELECT note FROM t WHERE note = '/*M! x */'").is_ok());
    }

    #[test]
    fn a_comment_that_the_server_ends_earlier_cannot_hide_a_second_statement() {
        // `--\r`: PostgreSQL's lexer ends the comment at a bare CR, so the
        // text after it is a second statement there. The host's own
        // integration test uses this very payload.
        for sql in [
            "SELECT 1 --\r; DELETE FROM t",
            "SELECT 1 --\r; COMMIT; DELETE FROM t; --",
            "SELECT 1 --\u{a0}; DELETE FROM t",
        ] {
            let error = validate_live_sql(sql).expect_err("must refuse");
            assert_eq!(error.message_key, REJECT_MULTI_KEY, "{sql}");
        }
    }

    #[test]
    fn rejects_writes_ddl_and_unknown_leading_words() {
        for sql in [
            "DELETE FROM sys_user",
            "UPDATE sys_user SET name = 'x'",
            "INSERT INTO sys_user VALUES (1)",
            "CREATE TABLE t (a int)",
            "DROP TABLE t",
            "SELECTED_IS_NOT_A_KEYWORD",
            "EXPLAIN DELETE FROM t",
            "/*c*/ DELETE FROM t",
        ] {
            let error = validate_live_sql(sql).expect_err("must reject");
            assert_eq!(error.kind, ExplainErrorKind::Syntax);
            assert_eq!(error.message_key, REJECT_WRITE_KEY, "{sql}");
        }
    }

    #[test]
    fn rejects_multi_statement_input_before_connecting() {
        let error = validate_live_sql("SELECT 1; DELETE FROM t").expect_err("must reject");
        assert_eq!(error.message_key, REJECT_MULTI_KEY);
        assert!(
            validate_live_sql("SELECT 1;").is_ok(),
            "a trailing semicolon is still one statement"
        );
        assert!(
            validate_live_sql("SELECT 1;;").is_ok(),
            "empty statements do not count"
        );
    }

    #[test]
    fn an_explain_behind_a_leading_comment_is_refused_by_name() {
        // The brief warned this shape might wrap into `EXPLAIN /*c*/ EXPLAIN
        // ANALYZE …`. It was already refused (the first keyword is `explain`);
        // the gate now says so explicitly instead of relying on two functions
        // happening to disagree about comments.
        for sql in [
            "/*c*/ EXPLAIN ANALYZE SELECT * FROM t",
            "-- lead\nEXPLAIN ANALYZE SELECT * FROM t",
            "# lead\nEXPLAIN ANALYZE SELECT * FROM t",
            "/*c*/ EXPLAIN SELECT * FROM t",
        ] {
            let error = validate_live_sql(sql).expect_err("must refuse");
            assert_eq!(error.message_key, REJECT_HIDDEN_EXPLAIN_KEY, "{sql}");
            assert!(error.detail.contains("bare query"), "{sql}");
        }
    }

    /// Case, comment and whitespace variants of every refused shape: the
    /// gate must not depend on any of the three.
    #[test]
    fn refused_shapes_do_not_depend_on_case_comment_or_whitespace() {
        let variants: Vec<(&str, &str)> = vec![
            ("select * from t for update", REJECT_LOCKING_READ_KEY),
            ("Select * From t For   Update", REJECT_LOCKING_READ_KEY),
            ("SELECT * FROM t FOR\tSHARE", REJECT_LOCKING_READ_KEY),
            (
                "SELECT * FROM t LOCK\nIN\tSHARE  MODE",
                REJECT_LOCKING_READ_KEY,
            ),
            (
                "/* lead */ SELECT * FROM t FOR UPDATE",
                REJECT_LOCKING_READ_KEY,
            ),
            (
                "SELECT * FROM t /* mid */ FOR UPDATE",
                REJECT_LOCKING_READ_KEY,
            ),
            (
                "SELECT * FROM t FOR /* mid */ UPDATE",
                REJECT_LOCKING_READ_KEY,
            ),
            (
                "SELECT * FROM t -- trail\nFOR UPDATE",
                REJECT_LOCKING_READ_KEY,
            ),
            (
                "select * from t into outfile '/tmp/x'",
                REJECT_SELECT_INTO_KEY,
            ),
            (
                "SELECT * FROM t\nINTO\tDUMPFILE '/tmp/x'",
                REJECT_SELECT_INTO_KEY,
            ),
            (
                "with d as (delete from t returning *) select * from d",
                REJECT_WRITE_KEY,
            ),
            ("WITH d AS (SELECT 1) delete FROM t", REJECT_WRITE_KEY),
            (
                "EXPLAIN analyze select * from t FOR UPDATE",
                REJECT_LOCKING_READ_KEY,
            ),
        ];
        assert!(variants.len() >= 10);
        for (sql, key) in variants {
            let error = validate_live_sql(sql).expect_err("must refuse");
            assert_eq!(error.message_key, key, "{sql}");
        }
    }

    #[test]
    fn words_inside_identifiers_and_literals_do_not_trip_the_read_shape_checks() {
        // The original guard's "identifiers containing a reserved substring"
        // cases, plus the shapes each new check could over-match.
        for sql in [
            "SELECT last_update, update_time, updatex FROM t",
            "SELECT * FROM t WHERE remark LIKE '%update%'",
            "SELECT * FROM t WHERE name = 'drop table x'",
            "SELECT * FROM t WHERE note = 'for update'",
            "SELECT * FROM t WHERE name = 'delete'",
            "SELECT update_time FROM t",
            "SELECT deleted_at FROM t",
            // `POINT` contains `into`; a function call after INTO is not a write target here.
            "SELECT ST_X(ST_PointFromText('POINT(1 2)'))",
            "SELECT * FROM t WHERE created_at > now() - interval '1 day'",
            // The scalar-function forms the original exempts.
            "SELECT insert('abc', 1, 2, 'x')",
            "SELECT INSERT (name, 1, 2, 'x') FROM t",
            "SELECT TRUNCATE(price, 2) FROM orders",
            "SELECT insert_log, inserted FROM t",
            // A read-only CTE with column names that contain DML substrings.
            "WITH c AS (SELECT id, updated_at FROM a) SELECT * FROM c",
            // `for` as a bare word is not a locking clause.
            "SELECT * FROM t WHERE a = 1 FOR /* not a clause */",
        ] {
            assert!(validate_live_sql(sql).is_ok(), "should accept: {sql}");
        }
    }

    #[test]
    fn strips_explain_prefix_and_its_options() {
        assert_eq!(strip_explain_prefix("EXPLAIN SELECT 1"), "SELECT 1");
        assert_eq!(
            strip_explain_prefix("EXPLAIN (FORMAT JSON) SELECT 1"),
            "SELECT 1"
        );
        assert_eq!(
            strip_explain_prefix("explain analyze verbose select 1"),
            "select 1"
        );
        assert_eq!(strip_explain_prefix("SELECT 1"), "SELECT 1");
        assert_eq!(strip_explain_prefix("EXPLAIN"), "");
    }

    // ---- masking helpers ----

    #[test]
    fn masking_blanks_comments_and_literals_but_keeps_the_sql_words() {
        let source = "SELECT 'a b' /* c */ FROM t -- d\nWHERE x = 1";
        let masked = mask_comments_and_literals(source);
        // Same length, line breaks kept, every commented or quoted byte → space.
        assert_eq!(masked.len(), source.len());
        // Each quoted or bracketed region becomes exactly as many spaces as it
        // had bytes, so the words that follow stay where they were. Asserted by
        // length and by content rather than by counting spaces in a literal.
        for (source, masked_len) in [
            ("SELECT `for update` FROM t", "`for update`".len()),
            ("SELECT [into outfile] FROM t", "[into outfile]".len()),
            ("SELECT 'a' FROM t", "'a'".len()),
        ] {
            let masked = mask_comments_and_literals(source);
            assert_eq!(masked.len(), source.len(), "{source}");
            let after_select = masked.trim_start_matches("SELECT ");
            let blanked = after_select.chars().take_while(|c| *c == ' ').count();
            assert_eq!(blanked, 1 + masked_len, "{source} -> {masked:?}");
            assert!(masked.ends_with(" FROM t"), "{source} -> {masked:?}");
            assert!(
                !masked.contains("for") && !masked.contains("into"),
                "{source} -> {masked:?}"
            );
        }
        // An unterminated literal masks to the end and is still harmless text.
        assert_eq!(
            mask_comments_and_literals("SELECT 'for update"),
            "SELECT            "
        );
    }

    #[test]
    fn free_word_matching_respects_identifier_boundaries() {
        assert_eq!(find_free_word("a into b", "into"), Some(2));
        assert_eq!(find_free_word("point into", "into"), Some(6));
        assert_eq!(
            find_free_word("st_pointfromtext('point(1 2)')", "into"),
            None
        );
        assert_eq!(find_free_word("into_x", "into"), None);
        assert_eq!(find_free_word("x_into", "into"), None);
        assert!(contains_free_phrase("a for    update b", "for update"));
        assert!(contains_free_phrase("a for\nupdate b", "for update"));
        assert!(contains_free_phrase("a for\tupdate b", "for update"));
        assert!(!contains_free_phrase("a forx update b", "for update"));
        assert!(!contains_free_phrase("a for updatex b", "for update"));
        assert!(!contains_free_phrase("force update b", "for update"));
        // A blanked comment between the two words is whitespace to the match,
        // and to the server it is nothing — `for /* x */ update` is a clause.
        assert!(contains_free_phrase(
            "a for          update b",
            "for update"
        ));
    }

    // ---- live wire: request / response ----

    #[test]
    fn explain_execute_request_serializes_the_dot_kind_and_connection() {
        let request: Request = ExplainExecuteRequest {
            sql: "SELECT 1".into(),
            conn: ConnSpec::new("jdbc:postgresql://db:5432/x", "u", "test-secret")
                .with_timeout_ms(1_500),
        }
        .into();
        let json = serde_json::to_string(&request).unwrap();
        assert!(json.contains(r#""kind":"explain.execute""#), "{json}");
        assert!(
            json.contains(r#""url":"jdbc:postgresql://db:5432/x""#),
            "{json}"
        );
        assert!(json.contains(r#""timeoutMs":1500"#), "{json}");
        assert!(json.contains(r#""sql":"SELECT 1""#), "{json}");
    }

    #[test]
    fn parses_a_json_plan_from_a_successful_reply() {
        let plan = parse_live_response(r#"{"ok":true,"format":"json","plan":"[{\"Plan\":{}}]"}"#)
            .expect("ok reply");
        assert_eq!(plan.format, ExplainFormat::Json);
        assert!(plan.plan.contains("Plan"));
        assert!(plan.tree.is_empty() && plan.table.is_empty());
    }

    #[test]
    fn parses_an_xml_plan_and_defaults_unknown_formats_to_text() {
        let xml = parse_live_response(r#"{"ok":true,"format":"xml","plan":"<ShowPlanXML/>"}"#)
            .expect("ok reply");
        assert_eq!(xml.format, ExplainFormat::Xml);
        let text = parse_live_response(r#"{"ok":true,"plan":"Seq Scan"}"#).expect("ok reply");
        assert_eq!(text.format, ExplainFormat::Text);
        assert_eq!(text.plan, "Seq Scan");
    }

    #[test]
    fn maps_engine_error_kinds_and_message_keys() {
        let timeout = parse_live_response(
            r#"{"ok":false,"kind":"timeout","messageKey":"explain.error.timeout","detail":"57014: canceling statement"}"#,
        )
        .expect_err("timeout");
        assert_eq!(timeout.kind, ExplainErrorKind::Timeout);
        assert_eq!(timeout.message_key, "explain.error.timeout");
        assert!(timeout.detail.starts_with("57014"));

        let permission = parse_live_response(
            r#"{"ok":false,"kind":"permission","messageKey":"explain.error.permission","detail":"42501"}"#,
        )
        .expect_err("permission");
        assert_eq!(permission.kind, ExplainErrorKind::Permission);

        let rejected = parse_live_response(
            r#"{"ok":false,"kind":"rejected","messageKey":"explain.reject.writeStatement","detail":"only read-only"}"#,
        )
        .expect_err("rejected");
        assert_eq!(rejected.kind, ExplainErrorKind::Syntax);
        assert_eq!(rejected.message_key, REJECT_WRITE_KEY);

        let generic =
            parse_live_response(r#"{"ok":false,"kind":"invalid","error":"missing kind"}"#)
                .expect_err("generic");
        assert_eq!(generic.kind, ExplainErrorKind::Other);
        assert_eq!(generic.message_key, "explain.error.other");
        assert_eq!(generic.detail, "missing kind");

        let bare = parse_live_response(r#"{"ok":false,"error":"Communications link failure"}"#)
            .expect_err("bare");
        assert_eq!(bare.kind, ExplainErrorKind::Connection);
    }

    #[test]
    fn conn_spec_debug_redacts_the_password() {
        let text = format!(
            "{:?}",
            ConnSpec::new("jdbc:sqlserver://db:1433", "sa", "test-secret")
        );
        assert!(text.contains("<redacted>"), "{text}");
        assert!(!text.contains("test-secret"), "{text}");
    }

    // ---- production entry point (裁决 4) ----

    /// A transport that answers with a canned line, so the reply handling is
    /// exercised without a JVM.
    struct FakeTransport {
        reply: Result<String, DegradeReason>,
    }

    impl FakeTransport {
        fn answering(line: &str) -> Self {
            FakeTransport {
                reply: Ok(line.to_string()),
            }
        }
        fn failing(reason: DegradeReason) -> Self {
            FakeTransport { reply: Err(reason) }
        }
    }

    impl ExplainTransport for FakeTransport {
        fn request(&self, _line: &str, _timeout_ms: u32) -> Result<String, DegradeReason> {
            self.reply.clone()
        }
    }

    fn pg_conn() -> ConnSpec {
        ConnSpec::new("jdbc:postgresql://db:5432/app", "u", "test-secret")
    }

    #[test]
    fn a_write_is_rejected_before_any_process_is_spawned() {
        // No `MockHost::install()` on purpose: reaching `host::` at all would
        // make this test panic, which is exactly the guarantee being asserted.
        for sql in [
            "DELETE FROM t",
            "EXPLAIN DROP TABLE t",
            "SELECT 1; DELETE FROM t",
        ] {
            let rejected = run_explain(sql, "MySQL", &pg_conn());
            assert!(
                matches!(rejected, ExplainResult::Rejected(_)),
                "{sql} -> {rejected:?}"
            );
            assert_eq!(rejected.confidence(), "unresolved");
            assert!(rejected.plan().is_none(), "a rejection carries no plan");
            assert!(
                rejected
                    .message_keys()
                    .iter()
                    .any(|key| *key == REJECT_WRITE_KEY || *key == REJECT_MULTI_KEY),
                "{sql} -> {:?}",
                rejected.message_keys()
            );
        }
    }

    #[test]
    fn a_missing_engine_degrades_to_the_structured_unavailable_result() {
        let host = openidea_plugin::mock::MockHost::install();
        host.set_program_state("java", openidea_plugin::ProgramState::Ready);
        let result = run_explain("SELECT 1", "MySQL", &pg_conn());
        let ExplainResult::Unavailable(unavailable) = &result else {
            panic!("a bare mock has no engine jar; run_explain must degrade: {result:?}");
        };
        assert_eq!(result.confidence(), "unresolved");
        assert_eq!(
            result.message_keys().first().copied(),
            Some(KEY_EXPLAIN_UNAVAILABLE),
            "the generic key comes first"
        );
        assert!(
            matches!(
                unavailable.engine_key,
                "engine.download.disabled" | "engine.spawn.failed" | "engine.handshake.failed"
            ),
            "the engine's own key rides along: {}",
            unavailable.engine_key
        );
        assert!(!unavailable.detail.is_empty());
        assert!(
            !unavailable.detail.contains("test-secret"),
            "the degrade line must not carry the password: {}",
            unavailable.detail
        );
    }

    #[test]
    fn a_successful_reply_becomes_a_plan_labelled_with_the_caller_dialect() {
        let transport = FakeTransport::answering(r#"{"ok":true,"format":"json","plan":"[{}]"}"#);
        let result = exchange(&transport, &pg_conn(), "SELECT 1", "PostgreSQL");
        let ExplainResult::Plan(plan) = &result else {
            panic!("an ok reply must become a plan: {result:?}");
        };
        assert_eq!(result.confidence(), "exact");
        assert!(result.message_keys().is_empty());
        assert_eq!(plan.format, ExplainFormat::Json);
        assert_eq!(plan.plan, "[{}]");
        assert_eq!(plan.dialect, "PostgreSQL", "the caller's label is kept");
    }

    #[test]
    fn an_engine_error_reply_is_classified_not_degraded() {
        let transport = FakeTransport::answering(
            r#"{"ok":false,"kind":"permission","messageKey":"explain.error.permission","detail":"42501"}"#,
        );
        let result = exchange(&transport, &pg_conn(), "SELECT 1", "PostgreSQL");
        let ExplainResult::Failed(error) = &result else {
            panic!("a classified engine error is a failure, not a degrade: {result:?}");
        };
        assert_eq!(error.kind, ExplainErrorKind::Permission);
        assert_eq!(result.message_keys(), vec!["explain.error.permission"]);
        assert_eq!(result.confidence(), "unresolved");
    }

    #[test]
    fn a_dead_transport_degrades_rather_than_reporting_an_empty_plan() {
        let transport = FakeTransport::failing(DegradeReason::HandshakeFailed("no reply".into()));
        let result = exchange(&transport, &pg_conn(), "SELECT 1", "PostgreSQL");
        let ExplainResult::Unavailable(unavailable) = &result else {
            panic!("a dead engine degrades: {result:?}");
        };
        assert_eq!(unavailable.engine_key, "engine.handshake.failed");
        assert_eq!(
            result.message_keys(),
            vec![KEY_EXPLAIN_UNAVAILABLE, "engine.handshake.failed"]
        );
        assert!(result.detail().contains("no reply"));
    }

    #[test]
    fn exchange_repeats_the_gate_so_no_caller_can_skip_it() {
        let transport = FakeTransport::answering(r#"{"ok":true,"format":"text","plan":"x"}"#);
        let result = exchange(&transport, &pg_conn(), "UPDATE t SET a = 1", "MySQL");
        assert!(matches!(result, ExplainResult::Rejected(_)), "{result:?}");
        assert_eq!(result.message_keys(), vec![REJECT_WRITE_KEY]);
    }

    #[test]
    fn the_reply_budget_comes_from_the_connection_and_is_clamped() {
        assert_eq!(request_timeout_ms(&pg_conn()), 5_000);
        let short = pg_conn().with_timeout_ms(1);
        assert_eq!(request_timeout_ms(&short), MIN_REQUEST_MS as u32);
        let long = pg_conn().with_timeout_ms(u64::MAX);
        assert_eq!(request_timeout_ms(&long), MAX_REQUEST_MS as u32);
    }

    // ---- live end-to-end (ignored: needs a database and the pinned jar) ----

    fn env_triplet(prefix: &str) -> Option<ConnSpec> {
        let url = std::env::var(format!("{prefix}_URL")).ok()?;
        let user = std::env::var(format!("{prefix}_USER")).ok()?;
        let password = std::env::var(format!("{prefix}_PASSWORD")).ok()?;
        Some(ConnSpec::new(url, user, password))
    }

    #[test]
    #[ignore = "live database: set MPSV_PG_URL/USER/PASSWORD and provide the pinned engine jar"]
    fn live_explain_postgres_returns_a_json_plan() {
        let Some(conn) = env_triplet("MPSV_PG") else {
            eprintln!("skip: MPSV_PG_URL/USER/PASSWORD not set");
            return;
        };
        let mut engine = match crate::sidecar::start(crate::sidecar::pinned_version()) {
            Ok(engine) => engine,
            Err(reason) => {
                eprintln!("skip: engine unavailable: {}", reason.message_key());
                return;
            }
        };
        let result = run_live(&engine, &conn, "SELECT 1");
        let _ = engine.stop();
        let plan = result.expect("live PostgreSQL EXPLAIN should succeed");
        assert_eq!(plan.format, ExplainFormat::Json);
        assert!(!plan.plan.trim().is_empty());
    }

    #[test]
    #[ignore = "live database: set MPSV_MSSQL_URL/USER/PASSWORD and provide the pinned engine jar"]
    fn live_explain_sqlserver_returns_an_xml_plan() {
        let Some(conn) = env_triplet("MPSV_MSSQL") else {
            eprintln!("skip: MPSV_MSSQL_URL/USER/PASSWORD not set");
            return;
        };
        let mut engine = match crate::sidecar::start(crate::sidecar::pinned_version()) {
            Ok(engine) => engine,
            Err(reason) => {
                eprintln!("skip: engine unavailable: {}", reason.message_key());
                return;
            }
        };
        let result = run_live(&engine, &conn, "SELECT 1");
        let _ = engine.stop();
        let plan = result.expect("live SQL Server EXPLAIN should succeed");
        assert_eq!(plan.format, ExplainFormat::Xml);
        assert!(!plan.plan.trim().is_empty());
    }
}
