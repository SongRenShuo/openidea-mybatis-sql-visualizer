//! Shared scaffolding for the command shells.
//!
//! Commands are thin: they parse their argument, read a file through the
//! project, call one pure entry point in [`crate::core`] and format the result.
//! This module owns the parts every command repeats — the Output channel, the
//! byte cap, uniform error reporting and the argument/JSON helpers.
//!
//! No SQL is parsed here; statement classification and rendering stay in
//! `crate::core`.

use std::fmt::Write as _;
// Only the production throttle needs a mutex; tests keep theirs per thread.
#[cfg(not(test))]
use std::sync::Mutex;
use std::time::{Duration, Instant};

use openidea_plugin::{Error, Invocation, LogLevel, NotificationAction, NotificationLevel, host};
use serde::Deserialize;
use serde::de::DeserializeOwned;

use crate::core::r#gen::{ColumnSpec, GenError, TableSpec};
use crate::core::log::EntryClass;
use crate::core::log::source_file;
use crate::core::perf::{Finding, FindingSummary, Severity};
use crate::i18n::{reason_body, t};

/// The Output tab's channel name; 1–128 bytes, no control characters.
pub const CHANNEL: &str = "MyBatis SQL Visualizer";

/// Commands write at most this many bytes; anything longer is truncated with a
/// visible notice so a 100k-line log cannot stall the Output view.
pub const MAX_OUTPUT_BYTES: usize = 200 * 1024;

pub const KEY_MISSING_ARG: &str = "cmd.arg.missing";
pub const KEY_EMPTY_ARG: &str = "cmd.arg.empty";
/// Neither an argument nor a project-tree selection: the two ways a context
/// menu command can be given a value are both empty.
pub const KEY_NO_ARG_SELECTION: &str = "cmd.arg.missing_selection";
pub const KEY_FILE_UNREADABLE: &str = "cmd.file.unreadable";
pub const KEY_NO_PROJECT: &str = "cmd.project.missing";
pub const KEY_JSON_INVALID: &str = "cmd.json.invalid";
pub const KEY_OUTPUT_TRUNCATED: &str = "cmd.output.truncated";
/// A source file handed to a command that reads SQL text (`check-sql`,
/// `perf-advice`).
pub const KEY_SOURCE_NOT_SQL: &str = "cmd.source_file.not_sql";
/// A mapper XML handed to a command that reads SQL *text*. The XML is SQL, but
/// not in the form those commands parse: it has to be rendered first.
pub const KEY_MAPPER_XML_NOT_SQL: &str = "cmd.mapper_xml.not_sql";

/// The marker on the one host-log line a degraded view push writes.
///
/// A push into a packaged page can fail while the command itself succeeded (the
/// view's connection is gone — the host reports `unknown WebSocket connection`).
/// That is not the user's failure, so it never reaches the notification or the
/// command's result; it goes to the host log under this marker instead, which is
/// what someone greps when the panel looks stale. The page re-asks for its state
/// on `ready` / `preview-ready`, so the next handshake repairs the miss.
pub const LOG_PUSH_DEGRADED: &str = "view.push.degraded";

/// The settings page's key for the SQL dialect (`settings.schema.json`). Older
/// builds read `sql.dialect`, which the schema never declared, so a value set in
/// Settings never reached the commands; it stays as a fallback only.
pub const DIALECT_SETTING: &str = "dialect.default";

/// The pre-schema key, honoured only when the declared one is empty.
pub const DIALECT_SETTING_LEGACY: &str = "sql.dialect";

/// A failure the command turns into a readable Output block plus an `Err`.
///
/// `key` is a stable message key, `detail` the machine-readable context.
/// `capability` is set when the host refused an optional capability: the
/// notification then carries the "open permissions" button that fixes the grant
/// (API 1.19 `host::open_permissions`). It is `None` for every other failure —
/// a wrong path is not fixed in Settings.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CliError {
    pub key: String,
    pub detail: String,
    pub capability: Option<String>,
}

impl CliError {
    pub fn new(key: impl Into<String>, detail: impl Into<String>) -> Self {
        Self {
            key: key.into(),
            detail: detail.into(),
            capability: None,
        }
    }

    /// This failure is a refusal of `capability`; the notification gets the
    /// button that opens Settings › Plugins at the plugin's permissions.
    pub fn denied(mut self, capability: impl Into<String>) -> Self {
        self.capability = Some(capability.into());
        self
    }
}

/// The error for a missing argument, carrying the command's usage line so the
/// user sees what to type instead of only "this command needs an argument".
pub fn missing_arg(usage: &str) -> CliError {
    CliError::new(KEY_MISSING_ARG, format!("usage: {usage}"))
}

/// Write `text` to the command channel, replacing whatever was there, without
/// bringing the Output tab forward.
///
/// The rendering and checking commands already show their result where the user
/// is looking (the preview panel, the tool window); opening a second tab beside
/// the editor and moving the focus there for every command is noise, and the
/// IntelliJ edition has no such tab at all. Anything worth interrupting for uses
/// [`emit_showing`].
pub fn emit(text: &str) -> Result<(), Error> {
    host::output_clear(CHANNEL)?;
    host::output_append(CHANNEL, &capped(text))?;
    Ok(())
}

/// [`emit`], and bring the Output tab forward.
///
/// For the diagnostic commands the user runs on purpose to read something that
/// has no other surface — the build number, the index stats, a cache clear's
/// confirmation, the CRUD statements of `generate-crud`. All of them are started
/// from the project tree or Find Action, so raising the tab does not interrupt
/// typing; a command that wrote the tab and left it behind looks like it did
/// nothing at all (measured on a real IDE: click, no pixel changes).
pub fn emit_showing(text: &str) -> Result<(), Error> {
    emit(text)?;
    host::output_reveal(CHANNEL)?;
    #[cfg(test)]
    reveal_trace::record(CHANNEL);
    Ok(())
}

/// The visible signal `emit_showing` produces, recorded for tests only.
///
/// The mock host does record the reveal (`revealed_output`,
/// `sdk/rust/openidea-plugin/src/mock.rs:139`) but exposes no accessor for it, so
/// without this a test could only assert the text that was written, not that
/// anything was brought forward — and "wrote the tab, left it hidden" is exactly
/// the defect this seam exists to keep from coming back. Per thread, like
/// `LAST_NOTICE` above and for the same reason: every `#[test]` runs on its own
/// thread, so parallel tests do not see each other's reveals. The plugin itself
/// is one wasm thread, and the whole module is compiled out of a production
/// build.
#[cfg(test)]
#[allow(dead_code)] // `tests/l11_*` / `l16_*` compile this file in without these tests
pub(crate) mod reveal_trace {
    std::thread_local! {
        // `//`, not `///`: rustdoc does not document macro invocations, and a doc
        // comment on one is an `unused_doc_comments` warning (`-D warnings`).
        static SHOWN: std::cell::RefCell<Vec<String>> = const { std::cell::RefCell::new(Vec::new()) };
    }

    pub(crate) fn record(channel: &str) {
        SHOWN.with(|cell| cell.borrow_mut().push(channel.to_owned()));
    }

    /// Take what `emit_showing` revealed on this thread since the last call.
    pub(crate) fn take() -> Vec<String> {
        SHOWN.with(|cell| std::mem::take(&mut *cell.borrow_mut()))
    }
}

/// Truncate `text` to [`MAX_OUTPUT_BYTES`] on a character boundary and append a
/// notice naming the message key.
pub fn capped(text: &str) -> String {
    if text.len() <= MAX_OUTPUT_BYTES {
        return text.to_string();
    }
    let mut end = MAX_OUTPUT_BYTES;
    while end > 0 && !text.is_char_boundary(end) {
        end -= 1;
    }
    let mut out = String::with_capacity(end + 160);
    out.push_str(&text[..end]);
    let _ = write!(
        out,
        "\n-- output truncated [{KEY_OUTPUT_TRUNCATED}]: showing {end} of {} bytes\n",
        text.len()
    );
    out
}

/// `N (delete 1, select 1)` — statement count plus per-class counts, in
/// first-appearance order. Shared by `check-sql` and `perf-advice` so both
/// surfaces describe a multi-statement text the same way.
pub fn class_mix(classes: impl Iterator<Item = EntryClass>) -> String {
    let mut counts: Vec<(EntryClass, usize)> = Vec::new();
    let mut total = 0usize;
    for class in classes {
        total += 1;
        match counts.iter_mut().find(|(held, _)| *held == class) {
            Some((_, count)) => *count += 1,
            None => counts.push((class, 1)),
        }
    }
    let parts = counts
        .iter()
        .map(|(class, count)| format!("{} {count}", class.as_str()))
        .collect::<Vec<_>>()
        .join(", ");
    format!("{total} ({parts})")
}

/// Severity label used by every finding line.
pub fn severity_label(severity: Severity) -> &'static str {
    match severity {
        Severity::Error => "error",
        Severity::Warn => "warn",
        Severity::Info => "info",
    }
}

/// One line per rule hit (`- [warn] rule_id message_key detail`).
pub fn finding_line(text: &mut String, finding: &Finding) {
    let _ = writeln!(
        text,
        "- [{}] {} {} {}",
        severity_label(finding.severity),
        finding.rule_id,
        finding.message_key,
        finding.detail
    );
}

/// One line per rule, with `count` and statement evidence (multi-statement
/// output; the same rule firing in several statements is not repeated).
pub fn finding_summary_line(text: &mut String, summary: &FindingSummary) {
    let _ = writeln!(
        text,
        "- [{}] {} {} {} count={} statements={}",
        severity_label(summary.severity),
        summary.rule_id,
        summary.message_key,
        summary.detail,
        summary.count,
        summary
            .statements
            .iter()
            .map(|index| format!("#{index}"))
            .collect::<Vec<_>>()
            .join(",")
    );
}

/// Emit a readable error block, raise a notification where the user is, and
/// return the failure as the command's error.
///
/// A failure needs a surface the user is already looking at. It used to be the
/// Output tab alone, brought forward — which moves the user away from the
/// editor they were reading (a click on a gutter icon is the common case), so
/// the tab now stays put and the notification carries the answer. The channel
/// still gets the readable line with the stable key: it is what someone reads
/// later to work out what happened.
pub fn report(key: &str, detail: &str) -> Result<Option<String>, Error> {
    report_with_actions(key, detail, &[])
}

/// [`report`] with notification buttons; choosing one runs the plugin command
/// it names (the host closes the notification and dispatches it).
pub fn report_with_actions(
    key: &str,
    detail: &str,
    actions: &[NotificationAction],
) -> Result<Option<String>, Error> {
    report_titled(key, detail, &failure_title(key), actions)
}

/// [`report_with_actions`] with the headline supplied by the caller: a refused
/// capability is not "the command failed", it is "a permission is needed".
fn report_titled(
    key: &str,
    detail: &str,
    title: &str,
    actions: &[NotificationAction],
) -> Result<Option<String>, Error> {
    report_titled_body(key, detail, &reason_body(key, detail), title, actions)
}

/// [`report_titled`] with the notification body supplied whole.
///
/// Chinese appends the detail to the translated reason, which is right when the
/// detail is a host message the user has never seen. It is wrong when the detail
/// would repeat the reason's own advice — a refused grant, where the detail is
/// the host's English refusal and the reason already says where to tick. There
/// the body is the translated sentence alone and the detail stays in Output.
fn report_titled_body(
    key: &str,
    detail: &str,
    body: &str,
    title: &str,
    actions: &[NotificationAction],
) -> Result<Option<String>, Error> {
    if first_notice(key, detail) {
        let level = failure_level(key);
        if actions.is_empty() {
            host::notify(level, title, body);
        } else {
            // A notification the host refuses must not turn this failure into a
            // different one; the Output line below still carries it.
            let _ = host::notify_with_actions(level, title, body, actions);
        }
    }
    let _ = emit(&format!("-- error [{key}]: {detail}\n"));
    Err(Error::Failed(format!("{key}: {detail}")))
}

/// How long the same failure stays quiet: a user clicking the same broken entry
/// twice in a row would otherwise stack identical boxes.
const NOTICE_THROTTLE: Duration = Duration::from_secs(60);

/// The last notification this process raised: `(key\0detail, when)`. The Output
/// line is written every time; only the box is throttled.
#[cfg(not(test))]
static LAST_NOTICE: Mutex<Option<(String, Instant)>> = Mutex::new(None);

// The same slot, per thread, for tests. It cannot be a doc comment: rustdoc
// does not document macro invocations.
//
// Every `#[test]` runs on its own thread, and every command shell reports a
// failure as a side effect of *any* error path — `check_sql` and
// `generate_crud` reach `fail` from their missing-argument and bad-input
// cases. With one process-wide slot, such a parallel test replaced this
// thread's signature, so a repeated `report()` looked like a first sighting
// and raised a second box. That is exactly how
// `a_missing_argument_is_a_warning_and_the_same_failure_stays_quiet` failed on
// CI (`left: 2, right: 1`) while passing locally. The plugin runs on a single
// wasm thread, so production behaviour is unchanged.
#[cfg(test)]
std::thread_local! {
    static LAST_NOTICE: std::cell::RefCell<Option<(String, Instant)>> = const { std::cell::RefCell::new(None) };
}

/// The notification's headline, in the reader's language.
///
/// The keys are the plugin's own: a jump that cannot resolve names the jump, a
/// missing argument names the argument. Everything else shares one headline and
/// says what went wrong in the body (the `message_key`'s sentence).
fn failure_title(key: &str) -> String {
    t(match key {
        "nav.goto.not_indexed" => "nav.goto.pending.title",
        "nav.goto.unresolved" => "nav.goto.failed.title",
        KEY_MISSING_ARG | KEY_EMPTY_ARG | KEY_NO_ARG_SELECTION => "cmd.arg.title",
        _ => "cmd.failed.title",
    })
}

/// A missing or empty argument is the user's own command still being typed, not
/// a broken document; it gets the quieter level. A counterpart that is merely
/// still indexing is the same story, with a retry button attached.
fn failure_level(key: &str) -> NotificationLevel {
    if matches!(
        key,
        KEY_MISSING_ARG | KEY_EMPTY_ARG | KEY_NO_ARG_SELECTION | "nav.goto.not_indexed"
    ) {
        NotificationLevel::Warning
    } else {
        NotificationLevel::Error
    }
}

/// True when this failure has not been shown within [`NOTICE_THROTTLE`].
fn first_notice(key: &str, detail: &str) -> bool {
    let signature = format!("{key}\u{0}{detail}");
    let now = Instant::now();

    #[cfg(test)]
    return LAST_NOTICE.with(|cell| {
        let mut last = cell.borrow_mut();
        if let Some((previous, at)) = last.as_ref()
            && *previous == signature
            && now.duration_since(*at) < NOTICE_THROTTLE
        {
            return false;
        }
        *last = Some((signature, now));
        true
    });

    #[cfg(not(test))]
    {
        let mut last = LAST_NOTICE
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if let Some((previous, at)) = last.as_ref()
            && *previous == signature
            && now.duration_since(*at) < NOTICE_THROTTLE
        {
            return false;
        }
        *last = Some((signature, now));
        true
    }
}

/// Clears this thread's throttle so one test's box does not silence the next
/// one's.
#[cfg(test)]
pub(crate) fn reset_notices() {
    LAST_NOTICE.with(|cell| *cell.borrow_mut() = None);
}

/// [`report`] for a [`CliError`] produced by an argument helper. A refusal of an
/// optional capability carries the notification button that opens the permission
/// list, so the user can fix the grant where they were told about it.
pub fn fail(err: CliError) -> Result<Option<String>, Error> {
    match err.capability {
        Some(_) => report_titled(
            &err.key,
            &err.detail,
            &t("cmd.permission.title"),
            &[grant_action()],
        ),
        None => report(&err.key, &err.detail),
    }
}

/// [`fail`] for a refusal whose advice already lives in the key's translation:
/// the box carries the translated sentence alone (both languages), and the host's
/// raw reason stays in Output. Use it when appending the detail would say the
/// same thing twice.
pub fn fail_localized(err: CliError) -> Result<Option<String>, Error> {
    report_titled_body(
        &err.key,
        &err.detail,
        &t(&err.key),
        &t("cmd.permission.title"),
        &[grant_action()],
    )
}

/// [`fail_localized`] for a refusal that has nothing to do with a permission:
/// same shape (the key's sentence is the whole box, the detail stays in Output),
/// but the ordinary failure title and no grant button.
///
/// The permission-shaped sibling above says "Permission needed" and offers
/// "Open permissions" — right for a capability refusal, plainly wrong for, say,
/// "this is a source file, not a log", which no permission can fix.
pub fn fail_translated(err: CliError) -> Result<Option<String>, Error> {
    report_titled_body(
        &err.key,
        &err.detail,
        &t(&err.key),
        &t("cmd.failed.title"),
        &[],
    )
}

/// Pushes `state` into the packaged page `view`, best-effort.
///
/// The panel and the preview dialog are packaged pages: `refresh_view` alone does
/// not reach them, so a command pushes the new state over the view message
/// channel. That channel can be gone — a closed dialog, a tool window the host
/// re-created, the `unknown WebSocket connection` the host answers with — and
/// the push then fails *after* the command has already done its work. Reporting
/// that as a command failure told the user "command failed" over a panel that
/// was in fact populated (`capture-open-log` printed its nine rows and still
/// raised the box), so the failure now stops here: one greppable host-log line,
/// no change to the command's result, and the page's own `ready` /
/// `preview-ready` handshake re-asks for the state it missed.
///
/// Returning `()` is the point: there is nothing for a call site to `?`.
pub fn push_view_best_effort(view: &str, pushed: Result<(), Error>) {
    let Err(error) = pushed else {
        return;
    };
    host::log(
        LogLevel::Warn,
        &format!("-- {view} [{LOG_PUSH_DEGRADED}]: {error}"),
    );
}

/// The `open-permissions` command's id, kept here so this module does not have
/// to name `commands::open_permissions`: the parity tests compile this file into
/// their own binary through `#[path]`, where that module is not present.
pub const OPEN_PERMISSIONS_COMMAND: &str = "open-permissions";

/// The notification button that opens Settings › Plugins at this plugin's
/// permissions (API 1.19). A notification action can only invoke a declared
/// command, hence `open-permissions` in `plugin.toml`.
pub fn grant_action() -> NotificationAction {
    NotificationAction::new(t("cmd.permission.action"), OPEN_PERMISSIONS_COMMAND)
}

/// Raise a refused optional capability as a notification carrying the grant
/// button. The caller already says what still works (`body`); this adds the way
/// to change the grant, never a second explanation of the same refusal.
pub fn notify_denied(body: &str) {
    let _ = host::notify_with_actions(
        NotificationLevel::Warning,
        &t("cmd.permission.title"),
        body,
        &[grant_action()],
    );
}

/// The invoking window's project.
pub fn project(ctx: &Invocation) -> Result<openidea_plugin::Project, CliError> {
    ctx.project()
        .ok_or_else(|| CliError::new(KEY_NO_PROJECT, "no project is open in this window"))
}

/// Read `path` (absolute or project-relative) through `Project::read_file`.
pub fn read_file(ctx: &Invocation, path: &str) -> Result<String, CliError> {
    let project = project(ctx)?;
    project
        .read_file(path)
        .map_err(|e| CliError::new(KEY_FILE_UNREADABLE, format!("{path}: {e}")))
}

/// The command's argument, trimmed; an absent or empty argument is an error.
pub fn required_arg(arg: Option<&str>) -> Result<&str, CliError> {
    let arg =
        arg.ok_or_else(|| CliError::new(KEY_MISSING_ARG, "this command needs an argument"))?;
    let arg = arg.trim();
    if arg.is_empty() {
        return Err(CliError::new(KEY_EMPTY_ARG, "the argument is empty"));
    }
    Ok(arg)
}

/// The command's argument, or the project tree's selection when the host passed
/// no argument.
///
/// `plugin.toml` promises that the first selected path *becomes* the argument
/// for the `projectView.context` entries, but the host keeps the two apart
/// (`Invocation::arg` and `Invocation::selected_paths`) and does not always fill
/// the first: a file selected with the left button and then right-clicked
/// arrived with an empty `arg` and a populated selection, so every command in
/// that submenu answered `cmd.arg.missing` on a click that named a file. The
/// selection is therefore the second source, not a nicety.
///
/// A typed argument always wins: the palette form of the same command has no
/// selection, and a user who types a path means that path.
pub fn arg_or_selected(
    ctx: &Invocation,
    arg: Option<&str>,
    usage: &str,
) -> Result<String, CliError> {
    if let Some(value) = arg.map(str::trim).filter(|value| !value.is_empty()) {
        return Ok(value.to_string());
    }
    if let Some(path) = ctx
        .selected_paths()
        .into_iter()
        .map(|path| path.trim().to_string())
        .find(|path| !path.is_empty())
    {
        return Ok(path);
    }
    Err(CliError::new(
        KEY_NO_ARG_SELECTION,
        format!("usage: {usage}"),
    ))
}

/// True when `arg` can only be a path candidate: non-empty and free of
/// whitespace.
///
/// Inline SQL and inline JSON almost always contain a space, so a whitespace
/// argument is never probed as a file. That keeps `UPDATE user SET …` from
/// being mistaken for a (unreadable) path.
fn path_candidate(arg: &str) -> bool {
    !arg.is_empty() && !arg.chars().any(char::is_whitespace)
}

/// The path behind `@<path>`, or the error for a bare `@`.
fn at_path(raw_path: &str) -> Result<&str, CliError> {
    let path = raw_path.trim();
    if path.is_empty() {
        return Err(CliError::new(
            KEY_EMPTY_ARG,
            "`@` needs a file path after it",
        ));
    }
    Ok(path)
}

/// SQL argument: literal SQL, `@<path>`, or a bare project file path.
///
/// The bare-path form exists for the project-view context menu, which hands the
/// command a path and nothing else. Only an argument free of whitespace is
/// probed as a file; when the read fails the argument is taken as literal SQL.
/// Returns the SQL and the file path when it came from a file.
pub fn sql_arg(ctx: &Invocation, arg: Option<&str>) -> Result<(String, Option<String>), CliError> {
    let arg = required_arg(arg)?;
    if let Some(raw_path) = arg.strip_prefix('@') {
        let path = at_path(raw_path)?;
        let text = read_file(ctx, path)?;
        return Ok((text, Some(path.to_string())));
    }
    if path_candidate(arg)
        && let Ok(text) = read_file(ctx, arg)
    {
        return Ok((text, Some(arg.to_string())));
    }
    Ok((arg.to_string(), None))
}

/// Decode a JSON command argument: inline JSON, `@<path>`, or a bare project
/// file path holding JSON.
///
/// Only an argument that neither looks like inline JSON (`{` / `[`) nor
/// contains whitespace is probed as a file; every other form is parsed as
/// literal JSON so the existing `cmd.json.invalid` report still applies.
pub fn json_arg<T: DeserializeOwned>(ctx: &Invocation, arg: Option<&str>) -> Result<T, CliError> {
    let arg = required_arg(arg)?;
    let text = if let Some(raw_path) = arg.strip_prefix('@') {
        read_file(ctx, at_path(raw_path)?)?
    } else if !arg.starts_with('{') && !arg.starts_with('[') && path_candidate(arg) {
        // A bare path that is not readable is not an error here: fall back to
        // parsing the argument itself, which reports `cmd.json.invalid`.
        read_file(ctx, arg).unwrap_or_else(|_| arg.to_string())
    } else {
        arg.to_string()
    };
    serde_json::from_str(&text).map_err(|e| CliError::new(KEY_JSON_INVALID, e.to_string()))
}

/// Why `text` read from `path` is not SQL text, or `None` when it may be
/// analysed by `check-sql` / `perf-advice`.
///
/// Both commands used to accept **any** file and report success on it: Java
/// source came back as `class: UNKNOWN` / `score: 0 (low)` with `findings: 0`,
/// which reads as "checked, nothing wrong" — worse than an error, because
/// nobody looks twice at a clean report. The judgement is on the **content**, so
/// a `.sql` that really holds Java is refused too.
///
/// Two tells, both narrow on purpose:
///
/// - the source signature ([`source_file::source_signature_tell`]) — the
///   shared, deliberately conservative one (`package`/`import` lines plus a type
///   declaration). The extension half is **not** used here: `.xml` is an input
///   these commands declare (a mapper), and a suffix test would refuse a file
///   the menu was told to offer.
/// - an XML document (the text starts with `<`). SQL never does, so this cannot
///   refuse a statement, and it is the honest answer for a mapper: the SQL is in
///   there, but it has to be rendered before it can be checked.
///
/// Anything else is analysed as before. In particular plain prose typed into the
/// palette still gets the historical `recognized: false` report — that is the
/// caller's own text, not a file we claimed to read.
pub fn not_sql_text(path: &str, text: &str) -> Option<(&'static str, String)> {
    if let Some(reason) = source_file::source_signature_tell(path, text) {
        return Some((KEY_SOURCE_NOT_SQL, reason));
    }
    if text.trim_start().starts_with('<') {
        return Some((KEY_MAPPER_XML_NOT_SQL, format!("{path}: XML document")));
    }
    None
}

/// True when `err` is [`not_sql_text`]'s refusal, i.e. a refusal whose advice
/// already lives in the key's translation and whose box should carry that
/// sentence alone ([`fail_translated`]) rather than a raw detail.
pub fn is_not_sql_text(err: &CliError) -> bool {
    err.key == KEY_SOURCE_NOT_SQL || err.key == KEY_MAPPER_XML_NOT_SQL
}

/// The configured dialect name (`dialect.default`), or an empty string when unset.
///
/// The schema's default is `MySQL`, so the legacy key is only consulted when the
/// declared one yields nothing at all (an IDE without that schema field).
pub fn configured_dialect() -> String {
    let value = host::setting_string(DIALECT_SETTING).unwrap_or_default();
    if value.trim().is_empty() {
        return host::setting_string(DIALECT_SETTING_LEGACY).unwrap_or_default();
    }
    value
}

/// Split a [`GenError`] into its message key and readable detail.
pub fn gen_error_parts(err: &GenError) -> (String, String) {
    match err {
        GenError::NoPrimaryKey => ("gen.error.no_primary_key".to_string(), String::new()),
        GenError::NoColumns => ("gen.error.no_columns".to_string(), String::new()),
        GenError::EmptySql => ("gen.error.empty_sql".to_string(), String::new()),
        GenError::UnknownDialect(name) => (
            "gen.error.unknown_dialect".to_string(),
            format!("dialect `{name}` is not supported"),
        ),
        GenError::Unresolved {
            message_key,
            detail,
        } => (message_key.clone(), detail.to_string()),
    }
}

/// A [`GenError`] as a [`CliError`].
pub fn gen_error(err: &GenError) -> CliError {
    let (key, detail) = gen_error_parts(err);
    CliError::new(key, detail)
}

/// One column in a `generate-crud` / `rollback-plan` JSON argument. Either a
/// bare name or an object matching `ColumnSpec` (snake_case or camelCase).
#[derive(Debug, Clone, Deserialize)]
#[serde(untagged)]
pub enum ColumnInput {
    Name(String),
    Spec(ColumnSpecInput),
}

#[derive(Debug, Clone, Deserialize)]
pub struct ColumnSpecInput {
    pub name: String,
    #[serde(default, alias = "primaryKey")]
    pub primary_key: bool,
    #[serde(default, alias = "autoIncrement")]
    pub auto_increment: bool,
}

/// Build the core table description from the command's JSON columns and the
/// optional `pk` name list.
pub fn build_table_spec(
    table: &str,
    schema: Option<&str>,
    columns: &[ColumnInput],
    pk: &[String],
) -> TableSpec {
    let columns = columns
        .iter()
        .map(|input| match input {
            ColumnInput::Name(name) => {
                let mut column = ColumnSpec::new(name);
                if pk.iter().any(|k| k.eq_ignore_ascii_case(name)) {
                    column = column.primary_key();
                }
                column
            }
            ColumnInput::Spec(spec) => {
                let mut column = ColumnSpec::new(&spec.name);
                if spec.primary_key {
                    column = column.primary_key();
                }
                if spec.auto_increment {
                    column = column.auto_increment();
                }
                column
            }
        })
        .collect::<Vec<_>>();
    let mut spec = TableSpec::new(table, columns);
    if let Some(schema) = schema {
        spec = spec.with_schema(schema);
    }
    spec
}

#[cfg(test)]
mod tests {
    use super::*;
    use openidea_plugin::mock::MockHost;

    #[test]
    fn report_raises_a_notification_and_keeps_the_output_line() {
        let host = MockHost::install();
        reset_notices();
        let err = report(KEY_FILE_UNREADABLE, "/project/a.sql: gone").unwrap_err();
        assert!(matches!(err, Error::Failed(ref text) if text.contains(KEY_FILE_UNREADABLE)));

        let boxes = host.notifications();
        assert_eq!(boxes.len(), 1, "a failure raises one box");
        assert_eq!(boxes[0].level, NotificationLevel::Error);
        assert_eq!(boxes[0].title, t("cmd.failed.title"));
        assert!(boxes[0].body.contains("/project/a.sql: gone"), "{boxes:?}");

        let out = &host.output()[CHANNEL];
        assert!(
            out.contains(&format!("-- error [{KEY_FILE_UNREADABLE}]")),
            "the channel keeps the stable key and the detail: {out}"
        );
    }

    #[test]
    fn a_refused_capability_offers_the_permissions_page() {
        let host = MockHost::install();
        reset_notices();
        let err = fail(
            CliError::new(KEY_FILE_UNREADABLE, "/project/a.sql: denied").denied("editor.read"),
        )
        .unwrap_err();
        assert!(matches!(err, Error::Failed(_)));

        let boxes = host.notifications_with_actions();
        assert_eq!(boxes.len(), 1, "one box, with the button: {boxes:?}");
        assert_eq!(boxes[0].notification.title, t("cmd.permission.title"));
        assert_eq!(
            boxes[0].actions,
            [NotificationAction::new(
                t("cmd.permission.action"),
                OPEN_PERMISSIONS_COMMAND
            )],
            "the button opens the plugin's permissions page"
        );
        // The plain channel line is still there for whoever reads the log later.
        assert!(host.output()[CHANNEL].contains(KEY_FILE_UNREADABLE));

        // A failure that is not a refusal keeps the button-less box.
        let plain = MockHost::install();
        reset_notices();
        fail(CliError::new(KEY_FILE_UNREADABLE, "/project/b.sql: gone")).unwrap_err();
        assert!(plain.notifications_with_actions().is_empty());
        assert_eq!(plain.notifications().len(), 1);
    }

    #[test]
    fn notify_denied_is_the_same_button_without_a_channel_line() {
        let host = MockHost::install();
        notify_denied("net:127.0.0.1 was refused");
        let boxes = host.notifications_with_actions();
        assert_eq!(boxes.len(), 1);
        assert_eq!(boxes[0].actions[0].command, OPEN_PERMISSIONS_COMMAND);
        assert!(
            !host.output().contains_key(CHANNEL),
            "the caller already wrote the line; this only adds the button"
        );
    }

    #[test]
    fn a_missing_argument_is_a_warning_and_the_same_failure_stays_quiet() {
        let host = MockHost::install();
        reset_notices();
        let _ = report(KEY_MISSING_ARG, "usage: x");
        let _ = report(KEY_MISSING_ARG, "usage: x");

        let boxes = host.notifications();
        assert_eq!(boxes.len(), 1, "the same failure does not stack");
        assert_eq!(boxes[0].level, NotificationLevel::Warning);
        assert_eq!(boxes[0].title, t("cmd.arg.title"));
    }

    /// The CI failure this guards, in miniature: another thread reporting a
    /// *different* failure must not make this thread's repeated one look new.
    /// With a single process-wide slot the third `report` below raises a second
    /// box, which is the `left: 2, right: 1` seen on the gate.
    #[test]
    fn another_threads_failure_does_not_reopen_this_ones_notice() {
        let host = MockHost::install();
        reset_notices();
        let _ = report(KEY_MISSING_ARG, "usage: x");

        std::thread::spawn(|| {
            let _host = MockHost::install();
            let _ = report(KEY_FILE_UNREADABLE, "/project/a.sql: gone");
        })
        .join()
        .unwrap();

        let _ = report(KEY_MISSING_ARG, "usage: x");
        assert_eq!(
            host.notifications().len(),
            1,
            "another thread's failure must not stack this one's box"
        );
    }

    #[test]
    fn sql_arg_at_path_reads_the_file() {
        let host = MockHost::install();
        host.add_file("/project/a.sql", "SELECT 1");
        let (sql, source) = sql_arg(&host.invocation(), Some("@/project/a.sql")).unwrap();
        assert_eq!(sql, "SELECT 1");
        assert_eq!(source.as_deref(), Some("/project/a.sql"));
    }

    #[test]
    fn sql_arg_bare_path_reads_the_file() {
        let host = MockHost::install();
        host.add_file("/project/b.sql", "DELETE FROM user WHERE id = 1");
        let (sql, source) = sql_arg(&host.invocation(), Some("/project/b.sql")).unwrap();
        assert_eq!(sql, "DELETE FROM user WHERE id = 1");
        assert_eq!(source.as_deref(), Some("/project/b.sql"));
    }

    #[test]
    fn sql_arg_text_with_spaces_is_never_probed_as_a_path() {
        let host = MockHost::install();
        // A file exists under the literal text, yet the space keeps it inline.
        host.add_file("SELECT 1", "should not be read");
        let (sql, source) = sql_arg(&host.invocation(), Some("SELECT 1")).unwrap();
        assert_eq!(sql, "SELECT 1");
        assert_eq!(source, None);
    }

    #[test]
    fn sql_arg_missing_bare_path_stays_a_literal() {
        let host = MockHost::install();
        let (sql, source) = sql_arg(&host.invocation(), Some("/project/missing.sql")).unwrap();
        assert_eq!(sql, "/project/missing.sql");
        assert_eq!(source, None);
    }

    #[test]
    fn json_arg_inline_literal_is_parsed() {
        let host = MockHost::install();
        let value: serde_json::Value = json_arg(&host.invocation(), Some(r#"{"a":1}"#)).unwrap();
        assert_eq!(value["a"], 1);
    }

    #[test]
    fn json_arg_at_path_reads_json_from_the_project() {
        let host = MockHost::install();
        host.add_file("/project/c.json", r#"{"a":2}"#);
        let value: serde_json::Value =
            json_arg(&host.invocation(), Some("@/project/c.json")).unwrap();
        assert_eq!(value["a"], 2);
    }

    #[test]
    fn json_arg_bare_path_reads_json_from_the_project() {
        let host = MockHost::install();
        host.add_file("/project/d.json", r#"{"a":3}"#);
        let value: serde_json::Value =
            json_arg(&host.invocation(), Some("/project/d.json")).unwrap();
        assert_eq!(value["a"], 3);
    }

    #[test]
    fn json_arg_invalid_json_keeps_the_key() {
        let host = MockHost::install();
        let err = json_arg::<serde_json::Value>(&host.invocation(), Some("{not json")).unwrap_err();
        assert_eq!(err.key, KEY_JSON_INVALID);
    }

    #[test]
    fn capped_keeps_short_text_untouched() {
        assert_eq!(capped("SELECT 1\n"), "SELECT 1\n");
    }

    #[test]
    fn capped_truncates_on_a_character_boundary_and_names_the_key() {
        let text = "中".repeat(MAX_OUTPUT_BYTES);
        let out = capped(&text);
        let prefix = out
            .split("\n-- output truncated")
            .next()
            .expect("a truncated body");
        assert!(prefix.len() <= MAX_OUTPUT_BYTES);
        assert!(prefix.len() > MAX_OUTPUT_BYTES - 4);
        assert!(
            prefix.chars().all(|c| c == '中'),
            "cut on a 3-byte boundary"
        );
        assert!(out.contains(KEY_OUTPUT_TRUNCATED));
        assert!(out.len() < MAX_OUTPUT_BYTES + 300);
    }

    #[test]
    fn build_table_spec_marks_pk_names_and_flags() {
        let columns = vec![
            ColumnInput::Spec(ColumnSpecInput {
                name: "id".into(),
                primary_key: true,
                auto_increment: true,
            }),
            ColumnInput::Name("name".into()),
            ColumnInput::Name("code".into()),
        ];
        let spec = build_table_spec("user", None, &columns, &["code".to_string()]);
        assert_eq!(spec.primary_keys().len(), 2);
        assert_eq!(spec.columns[0].name, "id");
        assert!(spec.columns[0].auto_increment);
        assert!(spec.columns[2].primary_key);
        assert_eq!(spec.schema, None);
    }

    #[test]
    fn gen_errors_carry_stable_keys() {
        assert_eq!(
            gen_error_parts(&GenError::NoPrimaryKey).0,
            "gen.error.no_primary_key"
        );
        let unresolved = GenError::Unresolved {
            message_key: "gen.test".into(),
            detail: serde_json::json!({"x": 1}),
        };
        let (key, detail) = gen_error_parts(&unresolved);
        assert_eq!(key, "gen.test");
        assert!(detail.contains("\"x\":1"));
    }

    // P22 · the project tree's selection as the second argument source.

    #[test]
    fn arg_or_selected_prefers_a_typed_argument() {
        let host = MockHost::install();
        host.select_paths(&["/project/selected.sql"]);
        let arg = arg_or_selected(&host.invocation(), Some("  /typed.sql "), "<usage>").unwrap();
        assert_eq!(
            arg, "/typed.sql",
            "a typed argument wins over whatever the tree has selected"
        );
    }

    #[test]
    fn arg_or_selected_falls_back_to_the_first_selected_path() {
        let host = MockHost::install();
        host.select_paths(&["/project/a.log", "/project/b.log"]);
        assert_eq!(
            arg_or_selected(&host.invocation(), None, "<usage>").unwrap(),
            "/project/a.log"
        );
        // A blank argument is no argument: the live failure carried an empty
        // string rather than `None`, and the selection has to be used then too.
        assert_eq!(
            arg_or_selected(&host.invocation(), Some("   "), "<usage>").unwrap(),
            "/project/a.log"
        );
    }

    #[test]
    fn arg_or_selected_reports_both_sources_empty() {
        let host = MockHost::install();
        let err = arg_or_selected(&host.invocation(), None, "<usage>").unwrap_err();
        assert_eq!(err.key, KEY_NO_ARG_SELECTION);
        assert_eq!(err.detail, "usage: <usage>");
        assert!(
            err.capability.is_none(),
            "nothing is fixed in Settings here"
        );
    }

    // P22 · a refused view push is a log line, not a command failure.

    #[test]
    fn a_refused_view_push_is_logged_and_swallowed() {
        // The live symptom: `capture-open-log` printed its nine rows and still
        // raised "command failed / unknown WebSocket connection".
        let host = MockHost::install();
        push_view_best_effort(
            "sqlv-logs",
            Err(Error::Failed("unknown WebSocket connection".into())),
        );
        let logs = host.logs();
        assert_eq!(logs.len(), 1, "one line, not a notification: {logs:?}");
        assert_eq!(logs[0].0, LogLevel::Warn);
        assert!(logs[0].1.contains(LOG_PUSH_DEGRADED), "{logs:?}");
        assert!(
            logs[0].1.contains("sqlv-logs"),
            "the view is named: {logs:?}"
        );
        assert!(
            logs[0].1.contains("unknown WebSocket connection"),
            "the host's own reason survives: {logs:?}"
        );
        assert!(
            host.notifications().is_empty(),
            "a degraded push must not interrupt the user"
        );
        assert!(
            !host.output().contains_key(CHANNEL),
            "and it must not write to the command channel either"
        );
    }

    #[test]
    fn a_successful_view_push_writes_nothing() {
        let host = MockHost::install();
        push_view_best_effort("sqlv-logs", Ok(()));
        assert!(host.logs().is_empty(), "{:?}", host.logs());
    }

    /// Every `.rs` file under `src/commands` with its test module cut off.
    ///
    /// `mod tests {` is the last thing in each of them, so cutting there leaves
    /// the production code only — the tests push to a view directly to inspect
    /// the state, which is not a call site. `common.rs` is skipped: it owns the
    /// helper and calls it from the tests above.
    fn command_production_sources() -> Vec<(String, String)> {
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src/commands");
        let mut out = Vec::new();
        for entry in std::fs::read_dir(&root).expect("the commands directory is readable") {
            let path = entry.expect("directory entry").path();
            if path.extension().is_none_or(|ext| ext != "rs") {
                continue;
            }
            let name = path
                .file_name()
                .unwrap_or_default()
                .to_string_lossy()
                .to_string();
            if name == "common.rs" {
                continue;
            }
            let source = std::fs::read_to_string(&path).expect("command source is readable");
            let production = match source.rfind("mod tests {") {
                Some(index) => source[..index].to_string(),
                None => source,
            };
            out.push((name, production));
        }
        out.sort();
        out
    }

    #[test]
    fn no_command_turns_a_refused_view_push_into_a_command_failure() {
        // The defect this pins: six call sites answered a refused
        // `post_view_message` with `…map_err(…)?`, so a panel whose connection
        // had gone made a *successful* command report itself as failed. A push
        // result may therefore never be `?`-ed or `map_err`-ed, and a command
        // that pushes at all must go through the logging helper.
        let mut checked = 0;
        for (name, production) in command_production_sources() {
            let mut pushes = 0;
            for push in ["push_state()", "push_dialog()"] {
                for (index, _) in production.match_indices(push) {
                    // The whole statement: from the start of the line the push is
                    // on to the next `;`, so a failure shows the offending call
                    // (`push_state().map_err(…)?`) and not just its first token.
                    let start = production[..index].rfind('\n').map_or(0, |at| at + 1);
                    let end = production[index..]
                        .find(';')
                        .map_or(production.len(), |at| index + at);
                    let statement = production[start..end].trim();
                    assert!(
                        !statement.contains('?') && !statement.contains("map_err"),
                        "{name}: `{push}` is turned into a command error — a refused view push \
                         goes through `common::push_view_best_effort`: {statement}"
                    );
                    pushes += 1;
                }
            }
            if pushes > 0 {
                assert!(
                    production.contains("push_view_best_effort("),
                    "{name}: pushes into a view but never logs a refused push"
                );
            }
            checked += pushes;
        }
        assert!(
            checked >= 10,
            "the scan found only {checked} view pushes — did `src/commands` move?"
        );
    }
}
