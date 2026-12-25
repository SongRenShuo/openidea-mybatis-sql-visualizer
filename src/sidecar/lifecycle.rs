//! `process:java` engine lifecycle: path resolution, spawn, handshake, health,
//! retry/degradation, shutdown.
//!
//! ## Transport: stdin/stdout JSON lines, not a TCP port
//!
//! `process:java` runs the engine on the host machine, but the plugin itself is
//! a wasm sandbox: it has no socket API (`docs/ARCHITECTURE.md` §1 — "沙箱：无裸
//! socket"). A jar listening on `--port 0` would be unreachable. The only
//! channel the plugin has to a child process is its stdin/stdout, so the engine
//! is started as `java -jar <jar> --stdio` and speaks one JSON object per line:
//!
//! ```text
//! -> {"protocol":1,"kind":"health"}
//! <- {"ok":true,"version":"0.1.0"}
//! ```
//!
//! ## What is pure vs host-facing
//!
//! Everything that can be reasoned about is a pure function with unit tests:
//! the health state machine ([`HealthMonitor`]), the retry schedule
//! ([`retry_delays_ms`]), candidate ordering
//! ([`dev_repo_candidates`]), handshake parsing
//! ([`parse_health_version`]), which JVM runs the engine
//! ([`resolve_java_with`]), the launch argv ([`engine_command`]) and path
//! resolution against a probe ([`resolve_engine_path_with`]). Only [`start`] /
//! [`stop`] touch `host::`.
//!
//! ## Which `java` runs the jar
//!
//! [`resolve_java`] is the plugin's answer and [`resolve_java_native`] the
//! real-process test's, but both are one line over the same
//! [`resolve_java_with`]: `SQLV_ENGINE_JAVA` → `engine.javaPath` →
//! `JAVA_HOME/bin/java[.exe]` (only when that file exists) → `java` on `PATH`.
//! A JVM too old for the jar degrades as
//! [`DegradeReason::JavaUnsupportedVersion`], not as a spawn failure — the
//! process ran, it just refused the bytecode.
//!
//! ## The jar-side entry point is not present yet
//!
//! The pinned jar (see `engine/`) currently exposes `EngineApi` as a library and
//! a `SmokeMain` demo, but no `--stdio` dispatcher and no `Main-Class`
//! manifest attribute. Until the IntelliJ repo adds one (T5-3's jar extension,
//! blocked here by the main-repo gate — see `docs/registration/L8.md`), [`start`]
//! resolves and verifies the jar, then degrades with
//! [`DegradeReason::HandshakeFailed`]. That is deliberate: the plugin must never
//! pretend an engine answered when it did not.

use openidea_plugin::host::{self, Child, Command, PendingResponse, ProcessOptions, Task};
use openidea_plugin::{Event, HttpRequest, LogLevel, ProgramState};

use super::download::{self, DOWNLOAD_TIMEOUT_MS};
use super::{Sha256Error, pinned_sha256_hex, verify_sha256};

// ---------------------------------------------------------------------------
// Public model
// ---------------------------------------------------------------------------

/// Where a resolved jar came from (drives diagnostics, not behaviour).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EnginePathSource {
    /// `<fs.plugin_dir()>/sqlv-engine-<version>.jar` — installed or downloaded.
    PluginDir,
    /// A developer `link` run that found `engine/sqlv-engine-<version>.jar`.
    DevRepo,
    /// Fetched from `engine.downloadUrl` on this run.
    Downloaded,
}

/// A jar selected for launch.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedEngine {
    pub path: String,
    pub source: EnginePathSource,
    pub version: String,
}

/// Lifecycle state of the engine for one plugin instance.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EngineStatus {
    Stopped,
    Starting,
    Ready { version: String },
    Degraded { reason: DegradeReason },
}

impl EngineStatus {
    pub fn is_ready(&self) -> bool {
        matches!(self, EngineStatus::Ready { .. })
    }

    /// The `message_key` to show, or `None` when everything is fine.
    pub fn message_key(&self) -> Option<&'static str> {
        match self {
            EngineStatus::Degraded { reason } => Some(reason.message_key()),
            _ => None,
        }
    }
}

/// Why the engine is unavailable. Each variant maps to a localization key the
/// UI shows (the plugin owns the text; the engine side never carries prose).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DegradeReason {
    /// No local jar and no download URL — plain-text mode only.
    BinaryMissing,
    /// `engine.downloadUrl` is empty, so fetching was not attempted.
    DownloadDisabled,
    /// The fetch or the write into `plugin_dir` failed.
    DownloadFailed(String),
    /// The pin file itself is malformed (64 hex expected).
    Sha256Malformed(String),
    /// The bytes are not the pinned engine.
    Sha256Mismatch { expected: String, actual: String },
    /// `java` could not be started at all (approved `process:java`, PATH…).
    SpawnFailed(String),
    /// `process:java` is undeclared or refused (API 1.26 `program_state`).
    ProgramNotGranted,
    /// `process:java` was granted before `java` was installed, so no executable
    /// is pinned yet; the `engine-approve-program` command can confirm the one
    /// on PATH.
    ProgramNotApproved,
    /// The approved `java` executable changed or disappeared.
    ProgramChanged,
    /// The `java` that ran the engine is older than the jar's class files, so
    /// the JVM refused the jar before any of our code ran.
    ///
    /// Split out of [`DegradeReason::SpawnFailed`] because the two have
    /// different fixes: a spawn failure is a missing/refused program, this one
    /// is "the program works, it is just too old" — the user has to install or
    /// point the plugin at a newer JDK, and the numbers say which.
    JavaUnsupportedVersion {
        /// The class-file version the jar was compiled for (e.g. `55.0`).
        class_file: String,
        /// The highest class-file version the JVM accepts (e.g. `52.0`).
        max_supported: String,
    },
    /// The process ran but never produced the health reply.
    HandshakeFailed(String),
    /// The process reported a version other than the pin.
    VersionMismatch { expected: String, got: String },
    /// The process died the maximum number of times.
    Crashed,
}

impl DegradeReason {
    /// Localization key; see `docs/registration/L8.md` for the text.
    pub fn message_key(&self) -> &'static str {
        match self {
            DegradeReason::BinaryMissing => "engine.download.disabled",
            DegradeReason::DownloadDisabled => "engine.download.disabled",
            DegradeReason::DownloadFailed(_) => "engine.download.failed",
            DegradeReason::Sha256Malformed(_) => "engine.sha256.malformed",
            DegradeReason::Sha256Mismatch { .. } => "engine.sha256.mismatch",
            DegradeReason::SpawnFailed(_) => "engine.spawn.failed",
            DegradeReason::ProgramNotGranted => "engine.program.notGranted",
            DegradeReason::ProgramNotApproved => "engine.program.notApproved",
            DegradeReason::ProgramChanged => "engine.program.changed",
            DegradeReason::JavaUnsupportedVersion { .. } => "engine.java.unsupportedVersion",
            DegradeReason::HandshakeFailed(_) => "engine.handshake.failed",
            DegradeReason::VersionMismatch { .. } => "engine.version.mismatch",
            DegradeReason::Crashed => "engine.crashed",
        }
    }

    pub(crate) fn from_sha(err: Sha256Error) -> Self {
        match err {
            Sha256Error::Malformed(got) => DegradeReason::Sha256Malformed(got),
            Sha256Error::Mismatch { expected, actual } => {
                DegradeReason::Sha256Mismatch { expected, actual }
            }
        }
    }
}

/// Health state machine (pure).
///
/// A crash or a failed health check is retried up to `max_restarts` times; after
/// that the engine stays degraded. Fatal startup errors (missing jar, bad hash,
/// wrong version, spawn failure) are **not** retried — retrying cannot fix them
/// and would only delay the text-mode fallback.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HealthMonitor {
    max_restarts: u32,
    restarts: u32,
    status: EngineStatus,
}

/// What the caller should do next after a transition.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Action {
    /// Spawn (or respawn) the process.
    Restart,
    /// Stop trying; show the degraded UI.
    Degrade,
}

impl HealthMonitor {
    pub fn new(max_restarts: u32) -> Self {
        HealthMonitor {
            max_restarts,
            restarts: 0,
            status: EngineStatus::Stopped,
        }
    }

    /// The plugin instance starts using the engine.
    pub fn start(&mut self) -> Action {
        self.status = EngineStatus::Starting;
        Action::Restart
    }

    /// The handshake succeeded and reported `version`.
    pub fn started(&mut self, version: &str) {
        self.status = EngineStatus::Ready {
            version: version.to_string(),
        };
    }

    /// The process crashed (or the health reply failed). Retries until the cap.
    pub fn crash(&mut self) -> Action {
        if self.restarts < self.max_restarts {
            self.restarts += 1;
            self.status = EngineStatus::Starting;
            Action::Restart
        } else {
            self.status = EngineStatus::Degraded {
                reason: DegradeReason::Crashed,
            };
            Action::Degrade
        }
    }

    /// A fatal error: degrade immediately, no retry.
    pub fn fatal(&mut self, reason: DegradeReason) -> Action {
        self.status = EngineStatus::Degraded { reason };
        Action::Degrade
    }

    pub fn status(&self) -> &EngineStatus {
        &self.status
    }

    pub fn restarts(&self) -> u32 {
        self.restarts
    }
}

/// Timeouts in milliseconds. `cold_start_ms` is the handshake budget (target
/// ≤2000 ms); `request_ms` is the per-request budget used by the protocol layer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Timeouts {
    pub cold_start_ms: u32,
    pub request_ms: u32,
}

/// The compiled-in pair: the handshake target the chain was built around, kept
/// as the fallback a build without a settings host resolves to.
pub const DEFAULT_TIMEOUTS: Timeouts = Timeouts {
    cold_start_ms: 2_000,
    request_ms: 5_000,
};

/// [`Timeouts`] in force: `engine.startupTimeoutMs` / `engine.requestTimeoutMs`,
/// clamped to 500..=600000 ms by [`crate::settings::engine_timeouts`].
///
/// The two rows are the Engine settings page's, so raising them changes the
/// handshake and reply budgets with no restart. Read per use (one host call per
/// handshake / request), never cached: a value changed while the engine is
/// down must apply to the next spawn.
pub fn timeouts() -> Timeouts {
    let configured = crate::settings::engine_timeouts();
    Timeouts {
        cold_start_ms: configured.startup_ms,
        request_ms: configured.request_ms,
    }
}

/// Exponential backoff (ms) for up to `max` restarts: 250, 500, 1000, …
pub fn retry_delays_ms(max: u32) -> Vec<u32> {
    (0..max)
        .map(|i| 250u32.saturating_mul(1 << i.min(6)))
        .collect()
}

// ---------------------------------------------------------------------------
// Pure helpers
// ---------------------------------------------------------------------------

/// The jar's file name for a version.
pub fn jar_file_name(version: &str) -> String {
    format!("sqlv-engine-{version}.jar")
}

fn join(dir: &str, name: &str) -> String {
    format!("{}/{}", dir.trim_end_matches(['/', '\\']), name)
}

/// Candidate dev-repo paths, walking up from `start_dir`.
///
/// `link` runs put the plugin's data somewhere under the repo (e.g.
/// `<repo>/build/plugin-data`), so an ancestor's `engine/` directory holds the
/// developer jar. Returns `<anc>/engine/<jar_name>` from the deepest ancestor
/// outward. Pure, so the ordering is unit-tested.
pub fn dev_repo_candidates(start_dir: &str, jar_name: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut dir = Some(start_dir.trim_end_matches(['/', '\\']).to_string());
    while let Some(d) = dir {
        if d.is_empty() {
            break;
        }
        // Join without doubling the separator at the filesystem root ("/" -> "/engine/..").
        let base = d.trim_end_matches(['/', '\\']);
        out.push(if base.is_empty() {
            format!("/engine/{jar_name}")
        } else {
            format!("{base}/engine/{jar_name}")
        });
        dir = parent_of(&d);
    }
    out
}

fn parent_of(path: &str) -> Option<String> {
    let p = path.trim_end_matches(['/', '\\']);
    if p.is_empty() {
        return None; // filesystem root: stop the walk instead of looping on "/"
    }
    match p.rfind(['/', '\\']) {
        Some(0) => Some("/".to_string()), // "/x" -> "/"
        Some(i) => Some(p[..i].to_string()),
        None => None, // "C:" or a bare name
    }
}

/// Parse the engine's health reply (one JSON object line) for its version.
///
/// Tolerant by design: the engine is a separate artifact with its own
/// serializer, so we only require `ok: true` and a `version` string.
pub fn parse_health_version(stdout: &str) -> Option<String> {
    for line in stdout.lines() {
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        let value: serde_json::Value = match serde_json::from_str(line) {
            Ok(value) => value,
            Err(_) => continue,
        };
        if value.get("ok").and_then(|v| v.as_bool()) != Some(true) {
            continue;
        }
        if let Some(version) = value.get("version").and_then(|v| v.as_str()) {
            return Some(version.to_string());
        }
    }
    None
}

// ---------------------------------------------------------------------------
// Resolution (probe-driven so tiers are testable without real files)
// ---------------------------------------------------------------------------

/// One non-blocking poll of a started engine download (API 1.26
/// `pending-response.poll`). Never waits for the network.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DownloadPoll {
    /// Still in flight.
    Pending,
    /// The response arrived with its body (HTTP status already checked).
    Ready(Vec<u8>),
    /// The request failed, was refused or timed out.
    Failed(String),
}

/// The started request handle kept across calls until it is polled or cancelled.
pub trait DownloadHandle {
    fn poll(&self) -> DownloadPoll;
    fn cancel(&self);
}

/// The detached progress task kept across calls (API 1.26 `tasks.begin-detached`).
/// Dropping the handle ends the task.
pub trait ProgressTask {
    fn report(&self, done: u32, total: Option<u32>, message: Option<&str>);
    fn is_cancelled(&self) -> bool;
}

/// The filesystem, network and budget surface resolution needs, split into
/// start/poll so nothing blocks inside a command or view call.
pub trait EngineProbe {
    fn plugin_dir(&self) -> Option<String>;
    fn exists(&self, path: &str) -> bool;
    /// Starts a background request with the given completion timer id.
    fn start_download(&self, url: &str, timer_id: &str) -> Option<Box<dyn DownloadHandle>>;
    fn store(&self, path: &str, bytes: &[u8]) -> bool;
    /// `(answer_ms, interrupt_ms)` from `call-budget.remaining()` (API 1.26).
    fn call_budget(&self) -> (Option<u32>, u32);
    fn begin_detached(&self, id: &str, title: &str) -> Option<Box<dyn ProgressTask>>;
    fn schedule(&self, id: &str, after_ms: u32) -> bool;
    fn cancel_schedule(&self, id: &str);
}

/// Resolve which jar to use, in the documented order, against any probe.
///
/// `expected_sha` is verified **before** a downloaded jar is enabled; local
/// tiers are verified by [`start`] after this returns (so a path can be shown
/// even when the hash is wrong, with the mismatch reported by the caller).
/// Tier 3 never blocks on the network: it joins a running download or starts
/// one with the 1.26 coordinator and returns a degrade for this call.
pub fn resolve_engine_path_with<P: EngineProbe>(
    probe: &P,
    version: &str,
    expected_sha: &str,
    download_url: Option<&str>,
) -> Result<ResolvedEngine, DegradeReason> {
    let name = jar_file_name(version);
    let plugin_dir = probe.plugin_dir().ok_or(DegradeReason::BinaryMissing)?;

    // 1) previously installed / downloaded copy
    let in_plugin_dir = join(&plugin_dir, &name);
    if probe.exists(&in_plugin_dir) {
        let source = if download::was_just_downloaded(&in_plugin_dir) {
            EnginePathSource::Downloaded
        } else {
            EnginePathSource::PluginDir
        };
        return Ok(ResolvedEngine {
            path: in_plugin_dir,
            source,
            version: version.to_string(),
        });
    }

    // 2) developer repo (`link`)
    for candidate in dev_repo_candidates(&plugin_dir, &name) {
        if probe.exists(&candidate) {
            return Ok(ResolvedEngine {
                path: candidate,
                source: EnginePathSource::DevRepo,
                version: version.to_string(),
            });
        }
    }
    for candidate in dev_repo_candidates("engine", &name) {
        // A relative walk from the working directory ("engine/sqlv-engine-*.jar").
        if probe.exists(&candidate) {
            return Ok(ResolvedEngine {
                path: candidate,
                source: EnginePathSource::DevRepo,
                version: version.to_string(),
            });
        }
    }

    // 3) download into plugin_dir, non-blocking, verified before use
    match download_url.map(str::trim).filter(|u| !u.is_empty()) {
        Some(url) => {
            let key = download::DownloadKey {
                path: in_plugin_dir.clone(),
                url: url.to_string(),
                expected_sha: expected_sha.to_string(),
            };
            match download::resolve_or_start(probe, key) {
                download::Outcome::Stored => Ok(ResolvedEngine {
                    path: in_plugin_dir,
                    source: EnginePathSource::Downloaded,
                    version: version.to_string(),
                }),
                download::Outcome::Pending(detail) => Err(DegradeReason::DownloadFailed(detail)),
                download::Outcome::Degraded(reason) => Err(reason),
            }
        }
        None => Err(DegradeReason::DownloadDisabled),
    }
}

/// Routes the API 1.26 events owned by the background download to its
/// coordinator. Called once per event from [`Main::handle_events`].
///
/// [`Main::handle_events`]: crate::Main::handle_events
pub fn on_event(event: &Event) {
    match event {
        Event::Timer(id) => {
            download::on_timer(&HostProbe, id);
        }
        Event::Other { kind, data } => {
            download::on_task_cancelled(&HostProbe, kind, data);
        }
        _ => {}
    }
}

struct HostDownload(PendingResponse);

impl DownloadHandle for HostDownload {
    fn poll(&self) -> DownloadPoll {
        match self.0.poll() {
            None => DownloadPoll::Pending,
            Some(Ok(response)) if (200..300).contains(&response.status) => {
                DownloadPoll::Ready(response.body)
            }
            Some(Ok(response)) => DownloadPoll::Failed(format!("HTTP {}", response.status)),
            Some(Err(error)) => DownloadPoll::Failed(error.to_string()),
        }
    }

    fn cancel(&self) {
        self.0.cancel();
    }
}

impl ProgressTask for Task {
    fn report(&self, done: u32, total: Option<u32>, message: Option<&str>) {
        openidea_plugin::Task::report(self, done, total, message);
    }

    fn is_cancelled(&self) -> bool {
        openidea_plugin::Task::is_cancelled(self)
    }
}

/// Host-backed probe.
struct HostProbe;

impl EngineProbe for HostProbe {
    fn plugin_dir(&self) -> Option<String> {
        host::fs::plugin_dir().ok()
    }

    fn exists(&self, path: &str) -> bool {
        host::fs::stat(path).is_ok()
    }

    fn start_download(&self, url: &str, timer_id: &str) -> Option<Box<dyn DownloadHandle>> {
        let mut request = HttpRequest::get(url);
        request.timeout_ms = Some(DOWNLOAD_TIMEOUT_MS);
        let pending = host::start_fetch(&request, Some(timer_id))
            .map_err(|error| {
                host::log(
                    LogLevel::Warn,
                    &format!("-- engine-download: net.start refused: {error}"),
                );
            })
            .ok()?;
        Some(Box::new(HostDownload(pending)))
    }

    fn store(&self, path: &str, bytes: &[u8]) -> bool {
        host::fs::write_bytes(path, bytes).is_ok()
    }

    fn call_budget(&self) -> (Option<u32>, u32) {
        let budget = host::call_budget();
        (budget.answer_ms, budget.interrupt_ms)
    }

    fn begin_detached(&self, id: &str, title: &str) -> Option<Box<dyn ProgressTask>> {
        let task = host::begin_detached_task(id, title)
            .map_err(|error| {
                host::log(
                    LogLevel::Warn,
                    &format!("-- engine-download: tasks.begin-detached refused: {error}"),
                );
            })
            .ok()?;
        Some(Box::new(task))
    }

    fn schedule(&self, id: &str, after_ms: u32) -> bool {
        host::schedule(id, after_ms)
            .map_err(|error| {
                host::log(
                    LogLevel::Warn,
                    &format!("-- engine-download: events.schedule refused: {error}"),
                );
            })
            .is_ok()
    }

    fn cancel_schedule(&self, id: &str) {
        host::cancel_schedule(id);
    }
}

/// The `engine.autoDownload` switch (default on).
pub const AUTO_DOWNLOAD_SETTING: &str = "engine.autoDownload";

/// Read the `engine.downloadUrl` setting (default empty ⇒ no download).
fn download_url() -> Option<String> {
    host::setting_string("engine.downloadUrl")
        .or_else(|| host::setting("engine.downloadUrl"))
        .map(|s| s.trim().trim_matches('"').to_string())
        .filter(|s| !s.is_empty())
}

/// The URL a fetch may use: [`download_url`], unless `engine.autoDownload` is
/// off (lane W47).
///
/// Off has to reach the resolver as *no URL* rather than as a flag: the row's
/// own text is "关闭后即使填了下载地址也不自动下载", and with no URL the
/// resolver already answers [`DegradeReason::DownloadDisabled`], whose message
/// says exactly that ("the engine jar is missing and automatic download is
/// off"). One meaning, one code path.
fn auto_download_url() -> Option<String> {
    if !crate::settings::bool_setting(AUTO_DOWNLOAD_SETTING) {
        return None;
    }
    download_url()
}

/// Resolve the engine jar for the running plugin (host-backed).
///
/// Local tiers are answered immediately; a missing jar with `engine.autoDownload`
/// on and a configured `engine.downloadUrl` starts an API 1.26 background
/// download instead of blocking this call. The remaining `call-budget` is
/// checked first: too little and the download is skipped with the
/// [`DegradeReason::DownloadDisabled`] plain-text-mode text.
pub fn resolve_engine_path(version: &str) -> Result<ResolvedEngine, DegradeReason> {
    let url = auto_download_url();
    resolve_engine_path_with(&HostProbe, version, pinned_sha256_hex(), url.as_deref())
}

// ---------------------------------------------------------------------------
// Which `java` runs the engine (one resolution, two callers)
// ---------------------------------------------------------------------------

/// The environment and filesystem surface [`resolve_java_with`] needs.
///
/// Two callers, one resolution: the plugin ([`HostJavaEnv`]) and the
/// real-process tests ([`NativeJavaEnv`]). They differ only in what they can
/// see, never in the order they try — a second hand-written copy is how the
/// plugin and the test drift into disagreeing about which JVM ran.
pub trait JavaEnv {
    /// `name`'s value, or `None` when it is unset or invisible.
    fn var(&self, name: &str) -> Option<String>;
    /// Whether `path` is an existing file.
    fn exists(&self, path: &str) -> bool;
}

/// Overrides the JVM the engine runs on: a full path to `java` / `java.exe`.
pub const ENV_ENGINE_JAVA: &str = "SQLV_ENGINE_JAVA";

/// Legacy spelling of [`ENV_ENGINE_JAVA`], still honoured when the new name is unset.
const LEGACY_ENV_ENGINE_JAVA: &str = "MPSV_ENGINE_JAVA";

/// The JDK whose `bin/java` is used when [`ENV_ENGINE_JAVA`] is unset.
pub const ENV_JAVA_HOME: &str = "JAVA_HOME";

/// The last tier: whatever `java` the host's `PATH` resolves to.
pub const PATH_JAVA: &str = "java";

/// `<home>/bin/java.exe` and `<home>/bin/java`, in that order.
///
/// Both are offered on every platform instead of branching on `cfg!(windows)`:
/// the plugin compiles for `wasm32-wasip2`, where `cfg!(windows)` is `false`
/// even when the host is Windows, so a `cfg` check would look for the POSIX
/// name on the machine that only has the `.exe`. Existence decides, not a
/// compile-time guess.
pub fn java_home_candidates(home: &str) -> [String; 2] {
    let base = home.trim().trim_end_matches(['/', '\\']);
    [format!("{base}/bin/java.exe"), format!("{base}/bin/java")]
}

fn non_blank(value: Option<String>) -> Option<String> {
    value
        .map(|v| v.trim().to_string())
        .filter(|v| !v.is_empty())
}

/// The `java` to launch, in the documented order.
///
/// 1. [`ENV_ENGINE_JAVA`] (with [`LEGACY_ENV_ENGINE_JAVA`] as a fallback) — an
///    explicit override, used **as given**. A wrong value then fails as "cannot
///    start <that path>", naming what the user wrote; falling through to `PATH`
///    instead would run a different JVM and turn a typo into a confusing "your
///    JDK is too old".
/// 2. `engine.javaPath` (the `java_path` argument) — the setting the user fills
///    in on the Engine page, also used **as given** for the same reason. Blank
///    or whitespace-only counts as unset. (D-03: this tier existed as a
///    declared setting with no reader, so filling it in did nothing.)
/// 3. `JAVA_HOME/bin/java[.exe]` — only when that file really exists, so a
///    stale `JAVA_HOME` cannot point the engine at nothing.
/// 4. [`PATH_JAVA`] — the host resolves it against the login-shell `PATH`.
///
/// The environment tier stays above the setting on purpose: `SQLV_ENGINE_JAVA`
/// is a debugging override for the native harness (the sandboxed plugin cannot
/// read the environment at all, so in the product the setting *is* the first
/// tier that can fire), and an override that the ambient configuration could
/// silently beat would be no override.
pub fn resolve_java_with(env: &dyn JavaEnv, java_path: Option<&str>) -> String {
    if let Some(path) =
        non_blank(env.var(ENV_ENGINE_JAVA)).or_else(|| non_blank(env.var(LEGACY_ENV_ENGINE_JAVA)))
    {
        return path;
    }
    if let Some(path) = non_blank(java_path.map(str::to_string)) {
        return path;
    }
    if let Some(home) = non_blank(env.var(ENV_JAVA_HOME)) {
        for candidate in java_home_candidates(&home) {
            if env.exists(&candidate) {
                return candidate;
            }
        }
    }
    PATH_JAVA.to_string()
}

/// The setting key the `java_path` tier reads: a full path to `java` /
/// `java.exe`. Declared in `settings/engine.json`; read here through the
/// generic accessor, so no per-setting accessor is needed for it.
pub const ENGINE_JAVA_PATH_SETTING: &str = "engine.javaPath";

/// The plugin's view: a real filesystem, no environment.
///
/// A plugin runs sandboxed — `wit/plugin.wit` says it plainly ("no file system,
/// network, environment"); the filesystem later arrived as an explicit
/// capability, the environment never did. So the plugin cannot read
/// [`ENV_ENGINE_JAVA`] or `JAVA_HOME` and falls to the `PATH` tier, while the
/// native tests exercise the same function with the real environment. The
/// plugin's own lever for a newer JDK is the `PATH` the IDE was started with.
pub struct HostJavaEnv;

impl JavaEnv for HostJavaEnv {
    fn var(&self, _name: &str) -> Option<String> {
        None
    }

    fn exists(&self, path: &str) -> bool {
        host::fs::stat(path).is_ok()
    }
}

/// The `java` this plugin will launch (host-backed).
///
/// The `engine.javaPath` tier is read here: the plugin cannot see the
/// environment, so the setting is the only user-facing lever this side has.
pub fn resolve_java() -> String {
    let configured = crate::settings::string_setting(ENGINE_JAVA_PATH_SETTING);
    resolve_java_with(&HostJavaEnv, Some(configured.as_str()))
}

/// The native view: the real process environment and filesystem.
///
/// Used by the real-process tests, so "which JVM ran" is decided by the same
/// function the plugin calls rather than by a copy that can rot.
#[cfg(not(target_arch = "wasm32"))]
pub struct NativeJavaEnv;

#[cfg(not(target_arch = "wasm32"))]
impl JavaEnv for NativeJavaEnv {
    fn var(&self, name: &str) -> Option<String> {
        std::env::var(name).ok()
    }

    fn exists(&self, path: &str) -> bool {
        std::path::Path::new(path).is_file()
    }
}

/// [`resolve_java`] against the real environment (tests / e2e harness).
#[cfg(not(target_arch = "wasm32"))]
pub fn resolve_java_native() -> String {
    resolve_java_with(&NativeJavaEnv, None)
}

/// The two class-file versions in a JVM's `UnsupportedClassVersionError`.
///
/// An old JVM prints one line to stderr and exits before running any of the
/// jar's code:
///
/// ```text
/// Exception in thread "main" java.lang.UnsupportedClassVersionError: sqlv/engine/StdioMain
///     has been compiled by a more recent version of the Java Runtime
///     (class file version 55.0), this version of the Java Runtime only
///     recognizes class file versions up to 52.0
/// ```
///
/// Returns `(55.0, 52.0)` — what the jar needs, and what this JVM accepts. Both
/// numbers reach the degrade detail, so "install a newer JDK" comes with the
/// evidence instead of as a guess.
pub fn parse_unsupported_class_version(stderr: &str) -> Option<(String, String)> {
    let at = stderr.find("UnsupportedClassVersionError")?;
    let tail = &stderr[at..];
    let class_file = version_after(tail, "class file version ")?;
    let max_supported = version_after(tail, "up to ")?;
    Some((class_file, max_supported))
}

/// The dotted number that follows `marker`, e.g. `55.0` after `up to `.
fn version_after(text: &str, marker: &str) -> Option<String> {
    let start = text.find(marker)? + marker.len();
    let digits: String = text[start..]
        .chars()
        .take_while(|c| c.is_ascii_digit() || *c == '.')
        .collect();
    let trimmed = digits.trim_end_matches('.').to_string();
    (!trimmed.is_empty()).then_some(trimmed)
}

// ---------------------------------------------------------------------------
// Start / stop (host-facing)
// ---------------------------------------------------------------------------

/// A running engine process. Dropping it releases the child (the host ends the
/// process when the plugin instance goes away, per the SDK's `Child` contract).
pub struct EngineHandle {
    pub path: String,
    pub source: EnginePathSource,
    pub version: String,
    /// The `java` this process was launched with ([`resolve_java`]), kept for
    /// diagnostics: "which JVM ran" is the first question every degrade asks.
    pub java: String,
    pub status: EngineStatus,
    pub restarts: u32,
    child: Option<Child>,
}

impl EngineHandle {
    /// Send a request line and read one reply line, bounded by `request_ms`.
    ///
    /// Returns the raw reply text; protocol decoding lives in [`crate::sidecar::proto`].
    pub fn request_line(&self, line: &str) -> Result<String, DegradeReason> {
        self.request_line_with_timeout(line, timeouts().request_ms)
    }

    /// [`EngineHandle::request_line`] with an explicit reply budget.
    ///
    /// The production EXPLAIN caller passes the connection's own timeout
    /// (`ConnSpec::timeout_ms`) so the JVM's statement budget and the budget
    /// this side waits for cannot drift: a plan that takes longer than the
    /// caller is willing to wait is a timeout, not a hung command.
    pub fn request_line_with_timeout(
        &self,
        line: &str,
        timeout_ms: u32,
    ) -> Result<String, DegradeReason> {
        let child = self
            .child
            .as_ref()
            .ok_or_else(|| DegradeReason::HandshakeFailed("engine is not running".into()))?;
        child
            .write(&format!("{}\n", line.trim_end()))
            .map_err(|e| DegradeReason::HandshakeFailed(e.to_string()))?;
        let chunk = child
            .wait(timeout_ms)
            .map_err(|e| DegradeReason::HandshakeFailed(e.to_string()))?;
        if chunk.stdout.trim().is_empty()
            && let Some(code) = chunk.status
        {
            return Err(DegradeReason::HandshakeFailed(format!(
                "engine exited {code}: {}",
                chunk.stderr.trim()
            )));
        }
        Ok(chunk.stdout)
    }

    /// Stop the process and mark the engine stopped.
    pub fn stop(&mut self) -> Result<(), DegradeReason> {
        if let Some(child) = self.child.as_ref() {
            // Best effort: ask it to leave, then make sure it does.
            let _ = child.write("{\"protocol\":1,\"kind\":\"shutdown\"}\n");
            child
                .kill()
                .map_err(|e| DegradeReason::SpawnFailed(e.to_string()))?;
        }
        self.child = None;
        self.status = EngineStatus::Stopped;
        Ok(())
    }

    fn kill_quietly(&mut self) {
        if let Some(child) = self.child.as_ref() {
            let _ = child.kill();
        }
        self.child = None;
    }
}

/// The argv used to launch the engine's stdio dispatcher.
///
/// Pure and shared by [`start`] and the real-process test, so the plugin and the
/// test can never drift on the launch contract. The jar carries
/// `Main-Class: sqlv.engine.StdioMain` (see `sub-projects/engine-jar/build.gradle.kts`),
/// so `java -jar` is enough — no separate stdio jar, no classpath assembly.
///
/// `java` is a parameter rather than the literal `"java"`: which JVM runs the
/// engine is decided by [`resolve_java_with`] and passed in, so this stays a
/// pure function a test can pin and the launch path has exactly one opinion
/// about the program name.
pub fn engine_command(java: &str, jar: &str) -> (String, Vec<String>) {
    (
        java.to_string(),
        vec!["-jar".to_string(), jar.to_string(), "--stdio".to_string()],
    )
}

/// The engine-side degrade for an API 1.26 `process:java` grant that is not
/// ready to start. `Ready` returns `None` (the normal spawn path continues);
/// the other three states each have a distinct fix and hence a distinct key.
/// Pure so the four states are pinned by tests without touching the host.
pub fn degrade_for_program_state(state: ProgramState) -> Option<DegradeReason> {
    match state {
        ProgramState::Ready => None,
        ProgramState::NotGranted => Some(DegradeReason::ProgramNotGranted),
        ProgramState::NotApproved => Some(DegradeReason::ProgramNotApproved),
        ProgramState::Changed => Some(DegradeReason::ProgramChanged),
    }
}

/// Start the pinned engine over stdin/stdout JSON lines.
///
/// Steps: check the `process:java` grant → resolve the jar → verify sha256 →
/// resolve the `java` → spawn `<java> -jar <jar> --stdio` → handshake (a `ping`
/// line, version check) within [`timeouts`].
pub fn start(version: &str) -> Result<EngineHandle, DegradeReason> {
    // API 1.26: check the grant before resolving/downloading the jar or reaching
    // `start_stream`. `program_state` never prompts or starts a process; on a
    // 1.25 host it returns an error and we fall through to the existing
    // `engine.spawn.failed` path. The three non-ready states get their own
    // actionable keys, while a ready grant keeps the generic spawn semantics.
    if let Ok(state) = host::program_state("java", None)
        && let Some(reason) = degrade_for_program_state(state)
    {
        return Err(reason);
    }

    let resolved = resolve_engine_path(version)?;

    // Verify local tiers too (the download tier already verified).
    let bytes = host::fs::read_bytes(&resolved.path)
        .map_err(|e| DegradeReason::SpawnFailed(format!("read {}: {e}", resolved.path)))?;
    verify_sha256(&bytes, pinned_sha256_hex()).map_err(DegradeReason::from_sha)?;

    let java = resolve_java();
    let (program, args) = engine_command(&java, &resolved.path);
    let mut command = Command::new(&program);
    for arg in &args {
        command = command.arg(arg);
    }
    let options = ProcessOptions {
        max_output_bytes: Some(4 * 1024 * 1024),
        buffer_bytes: None,
    };
    let child = host::start_stream(&command, None, Some(options))
        .map_err(|e| DegradeReason::SpawnFailed(e.to_string()))?;

    let mut handle = EngineHandle {
        path: resolved.path,
        source: resolved.source,
        version: version.to_string(),
        java,
        status: EngineStatus::Starting,
        restarts: 0,
        child: Some(child),
    };

    match handle.handshake(version) {
        Ok(reported) => {
            handle.status = EngineStatus::Ready { version: reported };
            Ok(handle)
        }
        Err(reason) => {
            handle.kill_quietly();
            Err(reason)
        }
    }
}

impl EngineHandle {
    fn handshake(&self, expected_version: &str) -> Result<String, DegradeReason> {
        let child = self
            .child
            .as_ref()
            .ok_or_else(|| DegradeReason::HandshakeFailed("no child process".into()))?;
        child
            .write("{\"protocol\":1,\"kind\":\"ping\"}\n")
            .map_err(|e| DegradeReason::HandshakeFailed(e.to_string()))?;
        let chunk = child
            .wait(timeouts().cold_start_ms)
            .map_err(|e| DegradeReason::HandshakeFailed(e.to_string()))?;

        if let Some(reported) = parse_health_version(&chunk.stdout) {
            if reported == expected_version {
                return Ok(reported);
            }
            return Err(DegradeReason::VersionMismatch {
                expected: expected_version.to_string(),
                got: reported,
            });
        }
        Err(handshake_failure(
            &chunk.stdout,
            &chunk.stderr,
            chunk.status,
        ))
    }
}

/// Why the handshake produced no usable version, given what the process printed.
///
/// Pure, so the precedence is pinnable: a JDK older than the jar's class files
/// starts, prints nothing on stdout and exits, and its stderr says exactly what
/// is wrong. That answer must win over the generic "exited N" / "no health
/// reply", which would send the user looking for a missing engine instead of a
/// newer JDK.
fn handshake_failure(stdout: &str, stderr: &str, status: Option<i32>) -> DegradeReason {
    if let Some((class_file, max_supported)) = parse_unsupported_class_version(stderr) {
        return DegradeReason::JavaUnsupportedVersion {
            class_file,
            max_supported,
        };
    }
    match status {
        Some(code) => {
            DegradeReason::HandshakeFailed(format!("engine exited {code}: {}", stderr.trim()))
        }
        None => DegradeReason::HandshakeFailed(format!("no health reply: {}", stdout.trim())),
    }
}

/// Stop an engine handle (free-function form of [`EngineHandle::stop`]).
pub fn stop(handle: &mut EngineHandle) -> Result<(), DegradeReason> {
    handle.stop()
}

// ---------------------------------------------------------------------------
// Tests — pure logic only; start/stop are exercised in wasm/mock integration.
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use openidea_plugin::mock::MockHost;
    use std::collections::HashSet;

    // ---- API 1.26 process:java grant state ----

    #[test]
    fn program_state_maps_to_distinct_degrade_keys_and_ready_continues() {
        assert_eq!(degrade_for_program_state(ProgramState::Ready), None);
        for (state, expected) in [
            (ProgramState::NotGranted, "engine.program.notGranted"),
            (ProgramState::NotApproved, "engine.program.notApproved"),
            (ProgramState::Changed, "engine.program.changed"),
        ] {
            let reason = degrade_for_program_state(state).expect("non-ready state degrades");
            assert_eq!(reason.message_key(), expected);
            assert_ne!(reason.message_key(), "engine.spawn.failed");
        }
        // Generic spawn failure keeps its original key and semantics.
        assert_eq!(
            DegradeReason::SpawnFailed("no java".into()).message_key(),
            "engine.spawn.failed"
        );
    }

    #[test]
    fn start_reads_program_state_before_resolving_or_spawning() {
        for (state, expected) in [
            (ProgramState::NotGranted, "engine.program.notGranted"),
            (ProgramState::NotApproved, "engine.program.notApproved"),
            (ProgramState::Changed, "engine.program.changed"),
        ] {
            let host = MockHost::install();
            host.set_program_state("java", state);
            let Err(reason) = start(crate::sidecar::pinned_version()) else {
                panic!("{state:?} must degrade before resolving the jar");
            };
            assert_eq!(reason.message_key(), expected, "{state:?} → {reason:?}");
        }
        // A ready grant falls through to the existing jar-resolution path.
        let host = MockHost::install();
        host.set_program_state("java", ProgramState::Ready);
        let Err(reason) = start(crate::sidecar::pinned_version()) else {
            panic!("no jar in the mock host");
        };
        assert!(
            matches!(
                reason,
                DegradeReason::BinaryMissing | DegradeReason::DownloadDisabled
            ),
            "a ready grant falls through to the jar path: {reason:?}"
        );
    }

    // ---- health state machine (≥4 cases) ----

    #[test]
    fn state_machine_reaches_ready_after_start() {
        let mut m = HealthMonitor::new(3);
        assert_eq!(m.status(), &EngineStatus::Stopped);
        assert_eq!(m.start(), Action::Restart);
        assert_eq!(m.status(), &EngineStatus::Starting);
        m.started("0.1.0");
        assert_eq!(
            m.status(),
            &EngineStatus::Ready {
                version: "0.1.0".into()
            }
        );
        assert!(m.status().is_ready());
        assert_eq!(m.status().message_key(), None);
    }

    #[test]
    fn state_machine_retries_crashes_up_to_the_cap_then_degrades() {
        let mut m = HealthMonitor::new(3);
        m.start();
        assert_eq!(m.crash(), Action::Restart);
        assert_eq!(m.crash(), Action::Restart);
        assert_eq!(m.crash(), Action::Restart);
        assert_eq!(m.restarts(), 3);
        assert_eq!(m.crash(), Action::Degrade);
        assert_eq!(
            m.status(),
            &EngineStatus::Degraded {
                reason: DegradeReason::Crashed
            }
        );
        assert_eq!(m.status().message_key(), Some("engine.crashed"));
        // Further crashes stay degraded and do not grow the counter.
        assert_eq!(m.crash(), Action::Degrade);
        assert_eq!(m.restarts(), 3);
    }

    #[test]
    fn state_machine_fatal_error_degrades_without_retry() {
        let mut m = HealthMonitor::new(3);
        m.start();
        let action = m.fatal(DegradeReason::Sha256Mismatch {
            expected: "aa".into(),
            actual: "bb".into(),
        });
        assert_eq!(action, Action::Degrade);
        assert_eq!(m.restarts(), 0, "fatal errors are not retried");
        assert_eq!(
            m.status().message_key(),
            Some("engine.sha256.mismatch"),
            "degraded status surfaces the reason's key"
        );
    }

    #[test]
    fn state_machine_recovers_from_a_crash_below_the_cap() {
        let mut m = HealthMonitor::new(3);
        m.start();
        m.started("0.1.0");
        assert_eq!(m.crash(), Action::Restart); // one transient crash
        m.started("0.1.0");
        assert!(m.status().is_ready(), "a respawn can become ready again");
        assert_eq!(m.restarts(), 1);
    }

    // ---- retry schedule (≥3 cases) ----

    #[test]
    fn retry_schedule_is_exponential_and_bounded_by_max() {
        assert_eq!(retry_delays_ms(0), Vec::<u32>::new());
        assert_eq!(retry_delays_ms(1), vec![250]);
        assert_eq!(retry_delays_ms(3), vec![250, 500, 1000]);
        assert_eq!(retry_delays_ms(3).len(), 3);
    }

    #[test]
    fn retry_schedule_does_not_overflow_for_a_large_cap() {
        let v = retry_delays_ms(10);
        assert_eq!(v.len(), 10);
        assert!(v.windows(2).all(|w| w[0] <= w[1]), "non-decreasing");
    }

    #[test]
    #[allow(clippy::assertions_on_constants)] // the target is intentionally pinned
    fn default_cold_start_budget_meets_the_two_second_target() {
        assert_eq!(DEFAULT_TIMEOUTS.cold_start_ms, 2_000);
        assert!(DEFAULT_TIMEOUTS.request_ms >= DEFAULT_TIMEOUTS.cold_start_ms);
    }

    #[test]
    fn the_timeouts_come_from_the_engine_settings() {
        // The Engine page owns both rows; the chain reads them per use, so a
        // stored value lands on the next handshake / request.
        let host = MockHost::install();
        host.set_setting("engine.startupTimeoutMs", "30000");
        host.set_setting("engine.requestTimeoutMs", "60000");
        let configured = timeouts();
        assert_eq!(configured.cold_start_ms, 30_000);
        assert_eq!(configured.request_ms, 60_000);
        // The accessor's clamp still applies: an unusable value cannot make the
        // chain give up in a millisecond or wait forever.
        host.set_setting("engine.startupTimeoutMs", "1");
        assert_eq!(timeouts().cold_start_ms, 500);
    }

    // ---- path candidates ----

    #[test]
    fn dev_repo_candidates_walk_up_to_the_repo_root() {
        let got = dev_repo_candidates("/repo/build/plugin-data", "sqlv-engine-0.1.0.jar");
        assert_eq!(
            got,
            vec![
                "/repo/build/plugin-data/engine/sqlv-engine-0.1.0.jar".to_string(),
                "/repo/build/engine/sqlv-engine-0.1.0.jar".to_string(),
                "/repo/engine/sqlv-engine-0.1.0.jar".to_string(),
                "/engine/sqlv-engine-0.1.0.jar".to_string(),
            ]
        );
    }

    #[test]
    fn jar_file_name_is_exact() {
        assert_eq!(jar_file_name("0.1.0"), "sqlv-engine-0.1.0.jar");
    }

    #[test]
    fn engine_command_is_java_jar_stdio() {
        let (program, args) = engine_command("java", "/x/sqlv-engine-0.1.0.jar");
        assert_eq!(program, "java");
        assert_eq!(
            args,
            vec![
                "-jar".to_string(),
                "/x/sqlv-engine-0.1.0.jar".to_string(),
                "--stdio".to_string()
            ]
        );
    }

    #[test]
    fn engine_command_uses_the_java_it_is_given() {
        // No hardcoded "java": the program name is the resolver's answer, and a
        // test can pin it, so "which JVM ran" cannot silently drift back to PATH.
        let (program, args) = engine_command(
            "C:/Users/dev/.jdks/ms-17.0.19/bin/java.exe",
            "/x/sqlv-engine-0.1.0.jar",
        );
        assert_eq!(program, "C:/Users/dev/.jdks/ms-17.0.19/bin/java.exe");
        assert_eq!(args.first().map(String::as_str), Some("-jar"));
        assert_eq!(args.last().map(String::as_str), Some("--stdio"));
        let (empty, _) = engine_command("", "/x/sqlv-engine-0.1.0.jar");
        assert_eq!(empty, "", "the program name is passed through verbatim");
    }

    // ---- which java runs the engine (3 tiers) ----

    /// Controlled environment, real filesystem: `exists` asks the disk, so the
    /// `JAVA_HOME` tier is tested against a file that is really there.
    struct FsEnv {
        vars: Vec<(&'static str, String)>,
    }

    impl FsEnv {
        fn new(vars: Vec<(&'static str, String)>) -> Self {
            FsEnv { vars }
        }
    }

    impl JavaEnv for FsEnv {
        fn var(&self, name: &str) -> Option<String> {
            self.vars
                .iter()
                .find(|(key, _)| *key == name)
                .map(|(_, value)| value.clone())
        }

        fn exists(&self, path: &str) -> bool {
            std::path::Path::new(path).is_file()
        }
    }

    /// A temp dir holding an empty `bin/java.exe`, i.e. a JDK-shaped tree.
    struct FakeJdk {
        root: std::path::PathBuf,
    }

    impl FakeJdk {
        fn new(tag: &str) -> Self {
            let root =
                std::env::temp_dir().join(format!("sqlv-java-home-{}-{}", tag, std::process::id()));
            let _ = std::fs::remove_dir_all(&root);
            std::fs::create_dir_all(root.join("bin")).expect("create the fake JDK tree");
            std::fs::write(root.join("bin").join("java.exe"), b"").expect("write the fake java");
            FakeJdk { root }
        }

        fn path(&self) -> String {
            self.root.to_string_lossy().replace('\\', "/")
        }
    }

    impl Drop for FakeJdk {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.root);
        }
    }

    #[test]
    fn java_tier1_the_override_wins_over_java_home_and_path() {
        let jdk = FakeJdk::new("override");
        let env = FsEnv::new(vec![
            (ENV_ENGINE_JAVA, "D:/tools/jdk-21/bin/java.exe".to_string()),
            (ENV_JAVA_HOME, jdk.path()),
        ]);
        assert_eq!(
            resolve_java_with(&env, None),
            "D:/tools/jdk-21/bin/java.exe",
            "an explicit override is used as given"
        );
    }

    #[test]
    fn java_tier1_an_override_that_does_not_exist_is_still_used() {
        // Falling through to PATH here would run a *different* JVM and turn a
        // typo into a misleading "your JDK is too old"; the spawn error names
        // the path the user wrote instead.
        let env = FsEnv::new(vec![(
            ENV_ENGINE_JAVA,
            "D:/nope/does-not-exist/java.exe".to_string(),
        )]);
        assert_eq!(
            resolve_java_with(&env, None),
            "D:/nope/does-not-exist/java.exe"
        );
    }

    #[test]
    fn java_tier2_java_home_bin_java_when_it_exists() {
        let jdk = FakeJdk::new("home");
        let env = FsEnv::new(vec![(ENV_JAVA_HOME, jdk.path())]);
        let got = resolve_java_with(&env, None);
        assert_eq!(
            got,
            format!("{}/bin/java.exe", jdk.path()),
            "JAVA_HOME's own bin/java is preferred over PATH"
        );
        assert!(
            std::path::Path::new(&got).is_file(),
            "the tier only answers with a file that exists: {got}"
        );
    }

    #[test]
    fn java_tier2_a_stale_java_home_falls_through_to_path() {
        let env = FsEnv::new(vec![(
            ENV_JAVA_HOME,
            "D:/uninstalled/jdk-11".to_string(), // no bin/java there
        )]);
        assert_eq!(
            resolve_java_with(&env, None),
            PATH_JAVA,
            "a JAVA_HOME pointing at nothing must not become the program name"
        );
    }

    #[test]
    fn java_tier3_path_is_the_last_resort() {
        assert_eq!(resolve_java_with(&FsEnv::new(vec![]), None), "java");
        // A blank value counts as unset: `SQLV_ENGINE_JAVA=` in a shell profile
        // must not become the empty program name.
        let blank = FsEnv::new(vec![
            (ENV_ENGINE_JAVA, "   ".to_string()),
            (ENV_JAVA_HOME, String::new()),
        ]);
        assert_eq!(resolve_java_with(&blank, None), PATH_JAVA);
    }

    /// D-03: `engine.javaPath` is a real tier now. The plugin cannot read the
    /// environment (`HostJavaEnv::var` is always `None`), so this setting was
    /// the one lever the user had — and it did nothing, because nothing read
    /// it. Filled in, it wins over `JAVA_HOME` and `PATH`; blank, it is
    /// skipped as if unset.
    #[test]
    fn java_setting_tier_wins_over_java_home_and_path() {
        let jdk = FakeJdk::new("setting");
        let env = FsEnv::new(vec![(ENV_JAVA_HOME, jdk.path())]);
        assert_eq!(
            resolve_java_with(&env, Some("D:/tools/jdk-21/bin/java.exe")),
            "D:/tools/jdk-21/bin/java.exe",
            "the setting is used as given, above JAVA_HOME and PATH"
        );
        // An empty or whitespace-only setting is "not configured": the next
        // tier answers exactly as it did before the setting existed.
        for blank in ["", "   ", "\t"] {
            assert_eq!(
                resolve_java_with(&env, Some(blank)),
                format!("{}/bin/java.exe", jdk.path()),
                "a blank setting ({blank:?}) must be skipped"
            );
        }
        assert_eq!(
            resolve_java_with(&env, None),
            format!("{}/bin/java.exe", jdk.path())
        );
    }

    /// The environment override still beats the setting: `SQLV_ENGINE_JAVA` is
    /// the native harness's debugging lever, and a tier the ambient
    /// configuration could silently beat would be no override.
    #[test]
    fn the_env_override_stays_above_the_java_path_setting() {
        let env = FsEnv::new(vec![(
            ENV_ENGINE_JAVA,
            "D:/override/bin/java.exe".to_string(),
        )]);
        assert_eq!(
            resolve_java_with(&env, Some("D:/setting/bin/java.exe")),
            "D:/override/bin/java.exe"
        );
    }

    #[test]
    fn the_legacy_env_override_is_a_fallback_and_the_new_name_wins() {
        let legacy = FsEnv::new(vec![(
            LEGACY_ENV_ENGINE_JAVA,
            "D:/legacy/bin/java.exe".to_string(),
        )]);
        assert_eq!(
            resolve_java_with(&legacy, Some("D:/setting/bin/java.exe")),
            "D:/legacy/bin/java.exe"
        );
        let both = FsEnv::new(vec![
            (LEGACY_ENV_ENGINE_JAVA, "D:/legacy/bin/java.exe".to_string()),
            (ENV_ENGINE_JAVA, "D:/override/bin/java.exe".to_string()),
        ]);
        assert_eq!(
            resolve_java_with(&both, Some("D:/setting/bin/java.exe")),
            "D:/override/bin/java.exe"
        );
    }

    #[test]
    fn java_home_candidates_accept_a_trailing_separator() {
        assert_eq!(
            java_home_candidates("C:/jdk17/"),
            [
                "C:/jdk17/bin/java.exe".to_string(),
                "C:/jdk17/bin/java".to_string()
            ]
        );
        assert_eq!(
            java_home_candidates("C:\\jdk17\\"),
            [
                "C:\\jdk17/bin/java.exe".to_string(),
                "C:\\jdk17/bin/java".to_string()
            ]
        );
    }

    // ---- a JDK too old for the jar ----

    /// The real line shape a JDK 8 JVM prints for the sqlv engine jar compiled
    /// for Java 11 (`java -jar sqlv-engine-0.1.0.jar --stdio`).
    const TOO_OLD_STDERR: &str = "Exception in thread \"main\" java.lang.UnsupportedClassVersionError: sqlv/engine/StdioMain has been compiled by a more recent version of the Java Runtime (class file version 55.0), this version of the Java Runtime only recognizes class file versions up to 52.0\n";

    #[test]
    fn an_old_jdk_is_parsed_into_both_class_file_versions() {
        assert_eq!(
            parse_unsupported_class_version(TOO_OLD_STDERR),
            Some(("55.0".to_string(), "52.0".to_string())),
            "the jar needs 55.0, this JVM stops at 52.0"
        );
        assert_eq!(
            parse_unsupported_class_version("Exception in thread ..."),
            None
        );
        assert_eq!(parse_unsupported_class_version(""), None);
    }

    #[test]
    fn an_old_jdk_degrades_as_unsupported_version_not_as_a_spawn_failure() {
        // The whole point of the split: the process *did* start, so the reason
        // must not be `SpawnFailed` (that text sends the user hunting for a
        // missing java) nor a bare `HandshakeFailed`.
        let reason = handshake_failure("", TOO_OLD_STDERR, Some(1));
        assert_eq!(
            reason,
            DegradeReason::JavaUnsupportedVersion {
                class_file: "55.0".to_string(),
                max_supported: "52.0".to_string(),
            }
        );
        assert_eq!(reason.message_key(), "engine.java.unsupportedVersion");
        assert_ne!(reason.message_key(), "engine.spawn.failed");
        assert!(
            !matches!(
                reason,
                DegradeReason::SpawnFailed(_) | DegradeReason::HandshakeFailed(_)
            ),
            "an old JDK is its own reason, not a spawn or handshake failure"
        );
    }

    #[test]
    fn the_resolved_jdk_decides_the_too_old_verdict() {
        // The whole chain over its pure parts: which java the resolver picks →
        // the argv it becomes → the verdict when *that* JVM refuses the jar.
        // Hardcoding `"java"` anywhere in it (the launch program or the failure
        // classification) turns this red, which is the point: the JVM that ran
        // and the reason reported have to be the same JVM.
        let jdk8 = "D:/HuanJing/Java/jdk1.8.0_181/bin/java.exe";
        let env = FsEnv::new(vec![(ENV_ENGINE_JAVA, jdk8.to_string())]);
        let java = resolve_java_with(&env, None);
        let (program, args) = engine_command(&java, "engine/sqlv-engine-0.1.0.jar");
        assert_eq!(
            program, jdk8,
            "the engine runs on the JVM the resolver chose"
        );
        assert_eq!(args.first().map(String::as_str), Some("-jar"));
        assert_eq!(
            handshake_failure("", TOO_OLD_STDERR, Some(1)),
            DegradeReason::JavaUnsupportedVersion {
                class_file: "55.0".to_string(),
                max_supported: "52.0".to_string(),
            }
        );
    }

    #[test]
    fn a_dead_process_without_that_error_stays_a_handshake_failure() {
        let reason = handshake_failure("", "java: could not reserve enough space", Some(1));
        assert!(
            matches!(reason, DegradeReason::HandshakeFailed(ref detail) if detail.contains("exited 1")),
            "{reason:?}"
        );
        let silent = handshake_failure("noise", "", None);
        assert!(
            matches!(silent, DegradeReason::HandshakeFailed(ref detail) if detail.contains("no health reply")),
            "{silent:?}"
        );
    }

    // ---- handshake parsing ----

    #[test]
    fn parses_the_health_reply() {
        assert_eq!(
            parse_health_version("{\"ok\":true,\"version\":\"0.1.0\"}\n"),
            Some("0.1.0".into())
        );
        assert_eq!(
            parse_health_version("noise\n{\"ok\":true,\"version\":\"9.9.9\"}\n"),
            Some("9.9.9".into())
        );
        assert_eq!(parse_health_version("{\"ok\":false,\"error\":\"x\"}"), None);
        assert_eq!(parse_health_version("garbage"), None);
    }

    // ---- resolution against a fake probe (3 tiers + fallbacks) ----

    use std::cell::{Cell, RefCell};
    use std::collections::VecDeque;

    struct MapDownload {
        polls: RefCell<VecDeque<DownloadPoll>>,
        cancelled: Cell<bool>,
    }

    impl DownloadHandle for MapDownload {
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

    struct MapTask;

    impl ProgressTask for MapTask {
        fn report(&self, _done: u32, _total: Option<u32>, _message: Option<&str>) {}
        fn is_cancelled(&self) -> bool {
            false
        }
    }

    struct MapProbe {
        dir: Option<String>,
        files: RefCell<HashSet<String>>,
        download: Option<Vec<u8>>,
        budget: (Option<u32>, u32),
        polls: RefCell<VecDeque<DownloadPoll>>,
        scheduled: RefCell<Vec<(String, u32)>>,
        cancelled_schedules: RefCell<Vec<String>>,
    }

    impl MapProbe {
        fn with_download(
            dir: Option<String>,
            files: HashSet<String>,
            bytes: Option<Vec<u8>>,
        ) -> Self {
            let poll = match &bytes {
                Some(body) => DownloadPoll::Ready(body.clone()),
                None => DownloadPoll::Pending,
            };
            Self {
                dir,
                files: RefCell::new(files),
                download: bytes,
                budget: (Some(5000), 5000),
                polls: RefCell::new(VecDeque::from([poll])),
                scheduled: RefCell::new(Vec::new()),
                cancelled_schedules: RefCell::new(Vec::new()),
            }
        }
    }

    impl EngineProbe for MapProbe {
        fn plugin_dir(&self) -> Option<String> {
            self.dir.clone()
        }
        fn exists(&self, path: &str) -> bool {
            self.files.borrow().contains(path)
        }
        fn start_download(&self, _url: &str, timer_id: &str) -> Option<Box<dyn DownloadHandle>> {
            let _ = timer_id;
            self.download.as_ref()?;
            Some(Box::new(MapDownload {
                polls: self.polls.clone(),
                cancelled: Cell::new(false),
            }))
        }
        fn store(&self, path: &str, bytes: &[u8]) -> bool {
            self.files.borrow_mut().insert(path.to_string());
            let _ = bytes;
            true
        }
        fn call_budget(&self) -> (Option<u32>, u32) {
            self.budget
        }
        fn begin_detached(&self, _id: &str, _title: &str) -> Option<Box<dyn ProgressTask>> {
            Some(Box::new(MapTask))
        }
        fn schedule(&self, id: &str, after_ms: u32) -> bool {
            self.scheduled.borrow_mut().push((id.to_string(), after_ms));
            true
        }
        fn cancel_schedule(&self, id: &str) {
            self.cancelled_schedules.borrow_mut().push(id.to_string());
        }
    }

    #[test]
    fn resolves_tier1_the_plugin_dir_copy() {
        let mut files = HashSet::new();
        files.insert("/p/sqlv-engine-0.1.0.jar".to_string());
        let probe = MapProbe::with_download(Some("/p".into()), files, None);
        let r = resolve_engine_path_with(&probe, "0.1.0", "aa", None).unwrap();
        assert_eq!(r.path, "/p/sqlv-engine-0.1.0.jar");
        assert_eq!(r.source, EnginePathSource::PluginDir);
    }

    #[test]
    fn resolves_tier2_the_dev_repo_jar() {
        let mut files = HashSet::new();
        files.insert("/repo/engine/sqlv-engine-0.1.0.jar".to_string());
        let probe = MapProbe::with_download(Some("/repo/build/plugin-data".into()), files, None);
        let r = resolve_engine_path_with(&probe, "0.1.0", "aa", None).unwrap();
        assert_eq!(r.path, "/repo/engine/sqlv-engine-0.1.0.jar");
        assert_eq!(r.source, EnginePathSource::DevRepo);
    }

    #[test]
    fn resolves_tier3_by_downloading_then_verifying() {
        download::reset_for_tests();
        let bytes = b"engine-bytes".to_vec();
        let expected = crate::sidecar::sha256_hex(&bytes);
        let probe = MapProbe::with_download(Some("/p".into()), HashSet::new(), Some(bytes));
        // The first call starts the background request without blocking.
        match resolve_engine_path_with(&probe, "0.1.0", &expected, Some("https://x/e.jar")) {
            Err(DegradeReason::DownloadFailed(detail)) => {
                assert!(detail.contains("engine download started"), "{detail}");
            }
            other => panic!("expected an in-progress degrade, got {other:?}"),
        }
        // The timer collects the outcome; the next call enables the verified jar.
        assert!(download::on_timer(&probe, download::TIMER_ID));
        let r =
            resolve_engine_path_with(&probe, "0.1.0", &expected, Some("https://x/e.jar")).unwrap();
        assert_eq!(r.path, "/p/sqlv-engine-0.1.0.jar");
        assert_eq!(r.source, EnginePathSource::Downloaded);
    }

    #[test]
    fn a_download_with_a_bad_hash_is_refused() {
        download::reset_for_tests();
        let probe =
            MapProbe::with_download(Some("/p".into()), HashSet::new(), Some(b"wrong".to_vec()));
        let expected = crate::sidecar::sha256_hex(b"right");
        assert!(
            resolve_engine_path_with(&probe, "0.1.0", &expected, Some("https://x/e.jar")).is_err()
        );
        assert!(download::on_timer(&probe, download::TIMER_ID));
        match resolve_engine_path_with(&probe, "0.1.0", &expected, Some("https://x/e.jar")) {
            Err(DegradeReason::Sha256Mismatch {
                expected: e,
                actual: a,
            }) => {
                assert_eq!(e, expected);
                assert_eq!(a, crate::sidecar::sha256_hex(b"wrong"));
            }
            other => panic!("expected Sha256Mismatch, got {other:?}"),
        }
    }

    #[test]
    fn no_jar_and_no_url_degrades_as_download_disabled() {
        let probe = MapProbe::with_download(Some("/p".into()), HashSet::new(), None);
        match resolve_engine_path_with(&probe, "0.1.0", "aa", None) {
            Err(reason) => assert_eq!(reason.message_key(), "engine.download.disabled"),
            Ok(r) => panic!("expected a degrade, resolved {r:?}"),
        }
    }

    #[test]
    fn no_plugin_dir_is_binary_missing() {
        let probe = MapProbe::with_download(None, HashSet::new(), None);
        assert_eq!(
            resolve_engine_path_with(&probe, "0.1.0", "aa", None),
            Err(DegradeReason::BinaryMissing)
        );
    }

    #[test]
    fn the_auto_download_switch_gates_the_fetch_url() {
        download::reset_for_tests();
        // `engine.autoDownload` (lane W47): the row's own text promises that a
        // filled-in URL is not fetched while the switch is off. That promise
        // reaches the resolver as "no URL", whose answer is already the
        // `DownloadDisabled` degrade the user reads.
        let host = MockHost::install();
        host.set_setting("engine.downloadUrl", "https://x/e.jar");
        assert_eq!(
            auto_download_url().as_deref(),
            Some("https://x/e.jar"),
            "on by default, the declared default"
        );
        host.set_setting(AUTO_DOWNLOAD_SETTING, "false");
        assert_eq!(
            auto_download_url(),
            None,
            "off means the stored URL never reaches the resolver"
        );
        let probe = MapProbe::with_download(
            Some("/p".into()),
            HashSet::new(),
            Some(b"engine-bytes".to_vec()),
        );
        assert_eq!(
            resolve_engine_path_with(&probe, "0.1.0", "aa", auto_download_url().as_deref()),
            Err(DegradeReason::DownloadDisabled),
            "no local jar and the fetch refused: plain-text mode, with the reason"
        );
        // Back on: the same probe and URL start the background download; the
        // timer collects it and the next call enables the verified jar.
        host.set_setting(AUTO_DOWNLOAD_SETTING, "true");
        let expected = crate::sidecar::sha256_hex(b"engine-bytes");
        assert!(
            resolve_engine_path_with(&probe, "0.1.0", &expected, auto_download_url().as_deref())
                .is_err()
        );
        assert!(download::on_timer(&probe, download::TIMER_ID));
        let resolved =
            resolve_engine_path_with(&probe, "0.1.0", &expected, auto_download_url().as_deref())
                .expect("the download succeeds once the switch is on");
        assert_eq!(resolved.source, EnginePathSource::Downloaded);
    }

    // ---- API 1.26 wiring against the real host wrappers (MockHost) ----

    #[test]
    fn the_host_probe_downloads_asynchronously_and_its_timer_collects_the_jar() {
        use openidea_plugin::{HttpResponse, mock::MockHost};

        download::reset_for_tests();
        let host = MockHost::install().with_capabilities(&["events", "net:x"]);
        host.set_call_budget(Some(5000), 5000);
        let bytes = b"engine-from-net-start".to_vec();
        let expected = crate::sidecar::sha256_hex(&bytes);
        let response_body = bytes.clone();
        host.on_fetch(move |_| {
            Ok(HttpResponse {
                status: 200,
                headers: Vec::new(),
                body: response_body.clone(),
            })
        });

        // The command that finds no local jar starts the request and returns
        // without waiting for the response.
        match resolve_engine_path_with(&HostProbe, "0.1.0", &expected, Some("https://x/e.jar")) {
            Err(DegradeReason::DownloadFailed(detail)) => {
                assert!(detail.contains("engine download started"), "{detail}");
            }
            other => panic!("expected an in-progress degrade, got {other:?}"),
        }
        assert_eq!(host.requests().len(), 1, "one background request");
        assert_eq!(host.tasks().len(), 1, "one detached progress task");
        assert_eq!(
            host.tasks()[0].detached_id.as_deref(),
            Some(download::TASK_ID)
        );
        assert!(
            host.timers().contains_key(download::TIMER_ID),
            "the heartbeat timer is armed"
        );

        // The IDE fires the completion timer; handle_events routes it here.
        let events = host.finish_fetches();
        assert_eq!(events, vec![Event::Timer(download::TIMER_ID.to_string())]);
        for event in &events {
            on_event(event);
        }
        assert!(
            !host.timers().contains_key(download::TIMER_ID),
            "the heartbeat was cancelled on success"
        );
        assert!(
            host.tasks().iter().all(|t| t.ended),
            "the progress task ended"
        );

        // The jar is now in plugin_dir and passes SHA-256 on the next call,
        // without any further network request.
        let resolved =
            resolve_engine_path_with(&HostProbe, "0.1.0", &expected, Some("https://x/e.jar"))
                .expect("the downloaded jar is found locally");
        assert_eq!(resolved.source, EnginePathSource::Downloaded);
        assert_eq!(host.requests().len(), 1, "no second fetch");
    }

    #[test]
    fn a_task_cancelled_event_cancels_the_host_request_and_progress() {
        use openidea_plugin::{HttpResponse, mock::MockHost};

        download::reset_for_tests();
        let host = MockHost::install().with_capabilities(&["events", "net:x"]);
        host.set_call_budget(Some(5000), 5000);
        host.on_fetch(|_| {
            Ok(HttpResponse {
                status: 200,
                headers: Vec::new(),
                body: b"bytes".to_vec(),
            })
        });
        assert!(
            resolve_engine_path_with(&HostProbe, "0.1.0", "aa", Some("https://x/e.jar")).is_err()
        );
        host.cancel_tasks();
        on_event(&Event::Other {
            kind: download::TASK_CANCELLED_KIND.to_owned(),
            data: serde_json::json!(download::TASK_ID).to_string(),
        });
        assert!(
            host.tasks().iter().all(|t| t.ended),
            "the detached task ended"
        );
        assert!(
            !host.timers().contains_key(download::TIMER_ID),
            "the heartbeat timer was cancelled"
        );
        // The recorded cancel degrades the next call instead of restarting.
        match resolve_engine_path_with(&HostProbe, "0.1.0", "aa", Some("https://x/e.jar")) {
            Err(DegradeReason::DownloadFailed(detail)) => {
                assert!(detail.contains("cancelled"), "{detail}");
            }
            other => panic!("expected a cancelled degrade, got {other:?}"),
        }
        assert_eq!(host.requests().len(), 1, "no zombie request was started");
    }

    #[test]
    fn start_degrades_in_a_bare_mock_instead_of_pretending() {
        download::reset_for_tests();
        let host = openidea_plugin::mock::MockHost::install();
        host.set_program_state("java", ProgramState::Ready);
        match start("0.1.0") {
            Err(reason) => assert!(matches!(
                reason,
                DegradeReason::BinaryMissing | DegradeReason::DownloadDisabled
            )),
            Ok(_) => panic!("a bare mock has no engine jar; start must degrade"),
        }
    }

    // ---- real-process end-to-end (ignored; needs the built engine jar) ----

    /// Drives the **real** engine jar's `--stdio` dispatcher over std::process:
    /// ping handshake (measuring cold start), a `check` round-trip with `id`
    /// echo, an `explain`, and a bad-JSON request that must not kill the process.
    ///
    /// Run:
    /// `SQLV_ENGINE_JAR=<path/to/sqlv-engine-0.1.0.jar> cargo test sidecar -- --ignored`
    ///
    /// The JVM comes from [`resolve_java_native`] and the argv from
    /// [`engine_command`] — the same two the plugin uses — so this test cannot
    /// pass on a JDK the plugin would have refused.
    #[test]
    #[ignore = "spawns the real engine jar; needs SQLV_ENGINE_JAR"]
    fn real_jar_stdio_round_trip() {
        use std::io::{BufRead, BufReader, Write};
        use std::process::{Command, Stdio};
        use std::time::Instant;

        let jar =
            std::env::var("SQLV_ENGINE_JAR").expect("set SQLV_ENGINE_JAR to the engine jar path");
        let java = resolve_java_native();
        let (program, args) = engine_command(&java, &jar);
        eprintln!("engine java: {program}");

        let started = Instant::now();
        let mut child = Command::new(program)
            .args(&args)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .expect("spawn engine");
        // A free helper (not a closure) keeps the child borrows simple: it takes
        // `&mut` only for the write, then stdout/kill are used afterwards.
        fn send(child: &mut std::process::Child, line: &str) {
            let stdin = child.stdin.as_mut().expect("stdin");
            writeln!(stdin, "{line}").expect("write request");
        }

        // 1) ping handshake + cold start
        send(&mut child, r#"{"protocol":1,"kind":"ping"}"#);
        let mut lines = BufReader::new(child.stdout.take().expect("stdout")).lines();
        let ping: serde_json::Value =
            serde_json::from_str(&lines.next().expect("ping line").expect("ping io")).unwrap();
        let cold_start_ms = started.elapsed().as_millis();
        assert_eq!(ping["ok"], true, "ping: {ping}");
        assert_eq!(ping["version"], "0.1.0");

        // 2) check with an id echo
        send(
            &mut child,
            r#"{"protocol":1,"kind":"check","id":7,"source":{"path":"x","text":"SELECT 1"}}"#,
        );
        let check: serde_json::Value =
            serde_json::from_str(&lines.next().expect("check line").expect("check io")).unwrap();
        assert_eq!(check["ok"], true, "check: {check}");
        assert_eq!(check["statementCount"], 1);
        assert_eq!(check["id"], 7, "id is echoed");

        // 3) explain shaping
        send(
            &mut child,
            r#"{"protocol":1,"kind":"explain","sql":"SELECT * FROM t WHERE id = 1","dialect":"MySQL"}"#,
        );
        let explain: serde_json::Value =
            serde_json::from_str(&lines.next().expect("explain line").expect("explain io"))
                .unwrap();
        assert_eq!(explain["ok"], true, "explain: {explain}");
        assert!(
            explain["explainSql"]
                .as_str()
                .unwrap_or_default()
                .starts_with("EXPLAIN")
        );

        // 4) bad JSON: structured error, process stays alive
        send(&mut child, "not json");
        let bad: serde_json::Value =
            serde_json::from_str(&lines.next().expect("bad line").expect("bad io")).unwrap();
        assert_eq!(bad["ok"], false, "bad: {bad}");
        assert_eq!(bad["kind"], "invalid");

        let _ = child.kill();
        let _ = child.wait(); // reap the child so the test leaves no zombie
        eprintln!("L8 real jar: cold_start_ms={cold_start_ms} (target <= 2000)");
        assert!(cold_start_ms < 10_000, "engine hung: {cold_start_ms} ms");
    }
}
