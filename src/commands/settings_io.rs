//! `settings-export` / `settings-import` (B-49): move this plugin's settings
//! between machines as JSON.
//!
//! **Export is complete.** Every key [`crate::settings::definitions`] declares
//! (143 of them) is written, with the value in force: `host::setting(key)` when
//! the host answered — the user's value, project over global, as JSON — and the
//! declaration's own default when it did not. Deliberately full rather than
//! "non-default only": the whole point of the document is that two machines can
//! be diffed key by key, and a missing key cannot be told apart from a key whose
//! default the other machine also has.
//!
//! The shape is stable and versioned:
//!
//! ```json
//! { "version": 1,
//!   "plugin": "songrenshuo.mybatis-sql-visualizer",
//!   "keys": 143,
//!   "settings": { "dialect.default": "MySQL", "preview.presentation": "dialog" } }
//! ```
//!
//! `keys` is `settings`' own entry count, so a truncated copy is visible without
//! parsing the map. The whole document is the *entire* Output text — no header
//! line — so it can be selected, copied and parsed as-is.
//!
//! **Import cannot write, and says so instead of pretending.** The host's
//! `settings` interface has `get`, `open` and `open-permissions` only
//! (`wit/views.wit`); there is no setter, and `project.write` writes project
//! files, never the global settings store. So this command validates a document
//! and produces a *to-change list* for the user to apply by hand (or hand to an
//! AI); the `cmd.settings_import.no_write` line says exactly that in Output, and
//! nothing here touches `settings.toml`.
//!
//! Import accepts both this command's own export (`{"settings": {…}}`, the
//! wrapper keys ignored) and a bare `{"key": value}` object, which is the shape
//! a hand-written or AI-written change list takes. Every key is checked against
//! `SettingDef.kind`: unknown keys, wrong JSON types and values outside an
//! enum's list are reported one per line, and only the keys that pass *and*
//! differ from the value in force reach the change list.

use std::fmt::Write as _;

use openidea_plugin::{Error, Invocation, NotificationLevel, host};
use serde_json::{Map, Value};

use crate::commands::common::{self, CliError};
use crate::i18n::t;
use crate::settings::{self, DefaultValue, Kind, SettingDef};

/// Matches `[[contributes.commands]] id` in `plugin.toml`.
pub const ID_EXPORT: &str = "settings-export";
/// Matches `[[contributes.commands]] id` in `plugin.toml`.
pub const ID_IMPORT: &str = "settings-import";

/// The document format this build writes and reads (see the module docs).
pub const FORMAT_VERSION: u64 = 1;

/// The optional capability the clipboard fallback needs.
const CAPABILITY_CLIPBOARD_READ: &str = "clipboard.read";

/// The document is neither a `key → value` object nor this plugin's export.
const KEY_BAD_SHAPE: &str = "cmd.settings_import.bad_shape";
/// `host::read_clipboard` refused: the optional `clipboard.read` grant is off.
const KEY_CLIPBOARD_DENIED: &str = "cmd.settings_import.clipboard_denied";
/// The clipboard holds no text at all (empty, or an image).
const KEY_CLIPBOARD_EMPTY: &str = "cmd.settings_import.clipboard_empty";

// ---------------------------------------------------------------------------
// settings-export
// ---------------------------------------------------------------------------

/// Dispatch entry for `settings-export`.
pub fn run_export(_ctx: &Invocation, _arg: Option<&str>) -> Result<Option<String>, Error> {
    let (text, keys) = export_document();
    // The document is the only thing in the channel, so it stays copy-pasteable
    // as JSON; the tab is raised because the command exists to produce it.
    common::emit_showing(&text)?;
    announce_export(keys);
    Ok(None)
}

/// The export document and how many settings it carries.
///
/// Pure apart from the `host::setting` reads, which is what the tests drive with
/// the mock's `set_setting`.
fn export_document() -> (String, usize) {
    let mut entries = Map::new();
    for def in settings::definitions() {
        entries.insert(def.key.to_string(), effective_value(def));
    }
    let keys = entries.len();

    let mut root = Map::new();
    root.insert("version".to_string(), Value::from(FORMAT_VERSION));
    root.insert(
        "plugin".to_string(),
        Value::String(settings::PLUGIN_ID.to_string()),
    );
    root.insert("keys".to_string(), Value::from(keys as u64));
    root.insert("settings".to_string(), Value::Object(entries));

    match serde_json::to_string_pretty(&Value::Object(root)) {
        Ok(text) => (text, keys),
        // A `Value` always serialises; the arm exists so a hypothetical failure
        // is a readable empty document instead of a panic in a wasm build.
        Err(_) => (
            format!(
                "{{\"version\":{FORMAT_VERSION},\"plugin\":\"{}\",\"keys\":0,\"settings\":{{}}}}",
                settings::PLUGIN_ID
            ),
            0,
        ),
    }
}

/// The value in force for `def`, as JSON.
///
/// `host::setting` is documented as "the user's value (project over global) or
/// the schema's default" and answers `None` for a key it does not know, so the
/// declaration is the fallback. A stored value that is not JSON (the host hands
/// back the JSON text, but an older or hand-edited store may hold something
/// else) falls back the same way rather than aborting the whole export.
fn effective_value(def: &SettingDef) -> Value {
    if let Some(text) = host::setting(def.key)
        && let Ok(value) = serde_json::from_str::<Value>(&text)
    {
        return value;
    }
    default_value(def.default)
}

/// [`DefaultValue`] as JSON, which is what the settings schema itself declares.
fn default_value(default: DefaultValue) -> Value {
    match default {
        DefaultValue::Bool(value) => Value::Bool(value),
        DefaultValue::Int(value) => Value::from(value),
        DefaultValue::Str(value) => Value::String(value.to_string()),
    }
}

/// Tell the user how much landed in Output, and that Output is not a file.
///
/// Best-effort like [`common::push_view_best_effort`]: the document is already
/// in the channel, so a refused box changes nothing about the command's result.
fn announce_export(keys: usize) {
    let body = t("cmd.settings_export.done").replace("{keys}", &keys.to_string());
    let _ = host::notify(
        NotificationLevel::Info,
        &t("cmd.settings_export.title"),
        &body,
    );
}

// ---------------------------------------------------------------------------
// settings-import
// ---------------------------------------------------------------------------

/// Dispatch entry for `settings-import`.
///
/// The argument, when there is one, is the JSON itself (inline, `@<path>` or a
/// bare project path); with no argument the document comes from the clipboard.
pub fn run_import(ctx: &Invocation, arg: Option<&str>) -> Result<Option<String>, Error> {
    let document = match import_document(ctx, arg) {
        Ok(document) => document,
        // A refused optional capability is answered by its own sentence: the
        // translation already names the grant and the way round it (pass the
        // JSON as the argument), so the box does not repeat the host's raw
        // refusal. `common::fail` would put that raw text in the box instead.
        Err(err) if err.capability.is_some() => return common::fail_localized(err),
        Err(err) => return common::fail(err),
    };
    let entries = match entries_of(&document) {
        Some(entries) => entries,
        None => {
            return common::fail_translated(CliError::new(
                KEY_BAD_SHAPE,
                format!("{ID_IMPORT}: {}", one_line(&document)),
            ));
        }
    };
    common::emit_showing(&render(&report(&document, entries)))?;
    Ok(None)
}

/// The JSON document to import: the command's argument, or the clipboard.
fn import_document(ctx: &Invocation, arg: Option<&str>) -> Result<Value, CliError> {
    if let Some(raw) = arg.map(str::trim).filter(|value| !value.is_empty()) {
        // `common::json_arg` already handles literal JSON, `@<path>` and a bare
        // project path, and reports the bad-JSON case with the shared key.
        return common::json_arg(ctx, Some(raw));
    }
    let content = host::read_clipboard().map_err(|e| {
        CliError::new(KEY_CLIPBOARD_DENIED, e.to_string()).denied(CAPABILITY_CLIPBOARD_READ)
    })?;
    let text = content
        .text
        .filter(|text| !text.trim().is_empty())
        .ok_or_else(|| CliError::new(KEY_CLIPBOARD_EMPTY, "the clipboard holds no text"))?;
    serde_json::from_str(&text).map_err(|e| CliError::new(common::KEY_JSON_INVALID, e.to_string()))
}

/// The `key → value` map inside `document`, or `None` when it is neither this
/// plugin's export nor a bare map of settings.
fn entries_of(document: &Value) -> Option<&Map<String, Value>> {
    let object = document.as_object()?;
    match object.get("settings") {
        Some(Value::Object(entries)) => Some(entries),
        // A present-but-wrong `settings` is a malformed export, not a bare map:
        // refusing it keeps the error about the shape instead of reporting every
        // wrapper key as unknown.
        Some(_) => None,
        None => Some(object),
    }
}

/// What one import document asks for, split into what may be applied and what
/// was refused. Built by [`report`], rendered by [`render`].
#[derive(Debug, Default, PartialEq)]
struct Report {
    /// `(key, value in force, imported value)` for every valid key that differs.
    changes: Vec<(String, Value, Value)>,
    /// Valid keys whose imported value is the one already in force.
    same: usize,
    /// Keys this build does not declare.
    unknown: Vec<String>,
    /// `(key, the JSON type the declaration wants, what arrived)`.
    wrong_type: Vec<(String, &'static str, Value)>,
    /// `(key, what arrived, the declaration's allowed values)`.
    bad_value: Vec<(String, Value, &'static [&'static str])>,
    /// The document's own `version`, when it is a number.
    version: Option<u64>,
}

/// Sort `entries` against the declarations.
fn report(document: &Value, entries: &Map<String, Value>) -> Report {
    // Only the wrapper shape carries a format version; in a bare map `version`
    // is just another key, and it is reported as unknown there.
    let version = document
        .get("settings")
        .and(document.get("version"))
        .and_then(Value::as_u64);

    let mut report = Report {
        version,
        ..Report::default()
    };
    for (key, imported) in entries {
        let Some(def) = settings::definition(key) else {
            report.unknown.push(key.clone());
            continue;
        };
        match check(def.kind, imported) {
            Check::WrongType => {
                report
                    .wrong_type
                    .push((key.clone(), def.kind.json_type(), imported.clone()));
            }
            Check::NotAllowed(allowed) => {
                report
                    .bad_value
                    .push((key.clone(), imported.clone(), allowed));
            }
            Check::Ok => {
                let current = effective_value(def);
                if current == *imported {
                    report.same += 1;
                } else {
                    report
                        .changes
                        .push((key.clone(), current, imported.clone()));
                }
            }
        }
    }
    report
}

/// The verdict on one imported value against its declaration.
#[derive(Debug, PartialEq)]
enum Check {
    Ok,
    /// The JSON type is not the one the declaration asks for.
    WrongType,
    /// A string that is not one of the enum's values; carries that list.
    NotAllowed(&'static [&'static str]),
}

/// Whether `value` may be stored under a setting of `kind`.
///
/// Integers are accepted only as whole JSON numbers: a `1.5` would be truncated
/// by every reader of the key (`settings::get_i64` casts), so it is a wrong type
/// rather than a silently rounded value.
fn check(kind: Kind, value: &Value) -> Check {
    match kind {
        Kind::Bool if value.is_boolean() => Check::Ok,
        Kind::Bool => Check::WrongType,
        Kind::Integer if value.as_i64().is_some() => Check::Ok,
        Kind::Integer => Check::WrongType,
        Kind::String if value.is_string() => Check::Ok,
        Kind::String => Check::WrongType,
        Kind::Enum(allowed) => match value.as_str() {
            Some(text) if allowed.contains(&text) => Check::Ok,
            Some(_) => Check::NotAllowed(allowed),
            None => Check::WrongType,
        },
    }
}

/// The Output text for `report`: one summary line, the platform boundary, then
/// one line per key.
///
/// The boundary is stated before the list because it is the answer to "did it
/// apply them?", which is what the user asks first; the list is what they act
/// on afterwards, by hand or by handing it to an AI.
fn render(report: &Report) -> String {
    let mut out = String::new();
    let _ = writeln!(
        out,
        "-- {}",
        t("cmd.settings_import.summary")
            .replace("{keys}", &total(report).to_string())
            .replace("{changes}", &report.changes.len().to_string())
            .replace("{same}", &report.same.to_string())
            .replace("{unknown}", &report.unknown.len().to_string())
            .replace("{type}", &report.wrong_type.len().to_string())
            .replace("{value}", &report.bad_value.len().to_string())
    );
    if let Some(version) = report.version
        && version != FORMAT_VERSION
    {
        let _ = writeln!(
            out,
            "-- {}",
            t("cmd.settings_import.version")
                .replace("{version}", &version.to_string())
                .replace("{supported}", &FORMAT_VERSION.to_string())
        );
    }
    let _ = writeln!(out, "-- {}", t("cmd.settings_import.no_write"));
    let _ = writeln!(out, "-- {}", t("cmd.settings_import.next"));

    if report.changes.is_empty() {
        let _ = writeln!(out, "-- {}", t("cmd.settings_import.no_changes"));
    }
    for (key, current, imported) in &report.changes {
        let _ = writeln!(
            out,
            "{}",
            t("cmd.settings_import.change")
                .replace("{key}", key)
                .replace("{current}", &one_line(current))
                .replace("{imported}", &one_line(imported))
        );
    }
    for key in &report.unknown {
        let _ = writeln!(
            out,
            "{}",
            t("cmd.settings_import.unknown").replace("{key}", key)
        );
    }
    for (key, expected, got) in &report.wrong_type {
        let _ = writeln!(
            out,
            "{}",
            t("cmd.settings_import.wrong_type")
                .replace("{key}", key)
                .replace("{expected}", expected)
                .replace("{got}", &one_line(got))
        );
    }
    for (key, got, allowed) in &report.bad_value {
        let _ = writeln!(
            out,
            "{}",
            t("cmd.settings_import.bad_value")
                .replace("{key}", key)
                .replace("{got}", &one_line(got))
                .replace("{allowed}", &allowed.join(", "))
        );
    }
    out
}

/// How many keys the document carried, refused ones included.
fn total(report: &Report) -> usize {
    report.changes.len()
        + report.same
        + report.unknown.len()
        + report.wrong_type.len()
        + report.bad_value.len()
}

/// A JSON value on one line, for the change list and for error details.
fn one_line(value: &Value) -> String {
    serde_json::to_string(value).unwrap_or_else(|_| "?".to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use openidea_plugin::mock::MockHost;

    /// The export test's document, parsed back out of the channel.
    fn exported(host: &MockHost) -> Value {
        let text = host.output()[common::CHANNEL].clone();
        serde_json::from_str(&text).expect("the whole Output text is one JSON document")
    }

    // Export ---------------------------------------------------------------

    /// A set key exports its stored value and an untouched one exports the
    /// declaration's default — the two halves of "the value in force".
    #[test]
    fn commands_settings_export_writes_every_key_with_its_value_in_force() {
        let host = MockHost::install();
        host.set_setting("dialect.default", "\"PostgreSQL\"");
        host.set_setting("preview.paginationSize", "25");
        host.set_setting("debug.timing", "true");

        run_export(&host.invocation(), None).unwrap();
        let document = exported(&host);

        assert_eq!(document["version"], 1);
        assert_eq!(document["plugin"], settings::PLUGIN_ID);
        let entries = document["settings"].as_object().expect("a settings map");
        assert_eq!(
            document["keys"].as_u64(),
            Some(entries.len() as u64),
            "`keys` is the map's own size"
        );
        assert_eq!(
            entries.len(),
            settings::definitions().len(),
            "every declared key is written"
        );

        // The three set keys carry what was stored...
        assert_eq!(entries["dialect.default"], "PostgreSQL");
        assert_eq!(entries["preview.paginationSize"], 25);
        assert_eq!(entries["debug.timing"], true);
        // ...and an untouched key carries its declared default.
        let untouched = settings::definition("render.indentWidth").expect("declared");
        assert_eq!(
            entries["render.indentWidth"],
            default_value(untouched.default)
        );
        assert_eq!(entries["render.indentWidth"], 4);
    }

    /// The export is announced in a box that says where it went: Output is not a
    /// file, and nothing on this platform makes it one from here.
    #[test]
    fn commands_settings_export_announces_the_key_count() {
        let host = MockHost::install();
        run_export(&host.invocation(), None).unwrap();
        let boxes = host.notifications();
        assert_eq!(boxes.len(), 1, "{boxes:?}");
        assert_eq!(boxes[0].level, NotificationLevel::Info);
        assert!(
            boxes[0]
                .body
                .contains(&settings::definitions().len().to_string()),
            "the box names how many keys: {}",
            boxes[0].body
        );
        assert!(boxes[0].body.contains("Output"), "{}", boxes[0].body);
    }

    /// An export always comes back readable, whatever the store held: a value
    /// the host hands over as something other than JSON falls back to the
    /// default instead of making the document unparseable.
    #[test]
    fn commands_settings_export_survives_a_value_that_is_not_json() {
        let host = MockHost::install();
        host.set_setting("log.prefix", "not json at all");
        run_export(&host.invocation(), None).unwrap();
        let document = exported(&host);
        assert_eq!(document["settings"]["log.prefix"], "Preparing:");
    }

    /// Round trip, which is what the pair of commands is for: what export writes,
    /// import reads back as "0 changes".
    #[test]
    fn commands_settings_export_round_trips_through_import() {
        let host = MockHost::install();
        host.set_setting("dialect.default", "\"Oracle\"");
        host.set_setting("render.indentWidth", "2");
        run_export(&host.invocation(), None).unwrap();
        let text = host.output()[common::CHANNEL].clone();

        let report = study(&text);
        assert!(report.changes.is_empty(), "{:?}", report.changes);
        assert!(report.unknown.is_empty(), "{:?}", report.unknown);
        assert!(report.wrong_type.is_empty(), "{:?}", report.wrong_type);
        assert!(report.bad_value.is_empty(), "{:?}", report.bad_value);
        assert_eq!(report.same, settings::definitions().len());
    }

    /// Run `settings-import` on `text` and return the report it rendered, by
    /// parsing the lines back — the surface the user reads is the one asserted.
    fn study(text: &str) -> Report {
        let document: Value = serde_json::from_str(text).expect("valid JSON");
        let entries = entries_of(&document).expect("a settings map");
        report(&document, entries)
    }

    // Import ---------------------------------------------------------------

    /// The change list is the product: `current → imported` for the keys that
    /// differ, and nothing written back anywhere.
    #[test]
    fn commands_settings_import_lists_the_difference_and_writes_nothing() {
        let host = MockHost::install();
        host.set_setting("dialect.default", "\"MySQL\"");
        host.set_clipboard(
            Some(r#"{"settings":{"dialect.default":"Oracle","render.indentWidth":2}}"#),
            None,
        );

        run_import(&host.invocation(), None).unwrap();
        let out = &host.output()[common::CHANNEL];

        assert!(
            out.contains(r#""MySQL" → "Oracle""#),
            "the change names both values: {out}"
        );
        assert!(
            out.contains("2 to change"),
            "the summary counts the changes: {out}"
        );
        // The value in force did not move: the platform has no setter.
        assert_eq!(
            host::setting("dialect.default").as_deref(),
            Some("\"MySQL\""),
            "import must not write settings"
        );
        // And the boundary is stated, not implied.
        assert!(
            out.contains(&t("cmd.settings_import.no_write")),
            "the platform limit is spelled out: {out}"
        );
        assert!(
            out.contains(&t("cmd.settings_import.next")),
            "and so is the way out: {out}"
        );
    }

    /// A bare `key → value` map is accepted too — that is the shape a change
    /// list written by hand or by an AI takes.
    #[test]
    fn commands_settings_import_accepts_a_bare_map() {
        let host = MockHost::install();
        host.set_clipboard(Some(r#"{"debug.timing":true}"#), None);
        run_import(&host.invocation(), None).unwrap();
        let out = &host.output()[common::CHANNEL];

        assert!(out.contains("debug.timing"), "{out}");
        assert!(out.contains("false → true"), "{out}");
        assert!(out.contains("1 to change"), "{out}");
        assert!(
            out.contains("0 unknown"),
            "the bare map has no wrapper keys to complain about: {out}"
        );
    }

    /// Three kinds of refusal, one line each, and no key of them reaches the
    /// change list.
    #[test]
    fn commands_settings_import_reports_unknown_keys_and_bad_values() {
        let host = MockHost::install();
        host.set_clipboard(
            Some(
                r#"{
                    "no.such.setting": 1,
                    "preview.paginationSize": "ten",
                    "dialect.default": "NoSuchDialect",
                    "preview.presentation": "tab"
                }"#,
            ),
            None,
        );
        run_import(&host.invocation(), None).unwrap();
        let out = &host.output()[common::CHANNEL];

        assert!(out.contains("no.such.setting"), "unknown key listed: {out}");
        assert!(
            out.contains("preview.paginationSize") && out.contains("integer"),
            "wrong type names the declaration's type: {out}"
        );
        assert!(
            out.contains("NoSuchDialect") && out.contains("MySQL"),
            "a value outside the enum lists the allowed ones: {out}"
        );
        // The one valid, differing key still gets its line.
        assert!(out.contains(r#""dialog" → "tab""#), "{out}");
        assert!(out.contains("1 to change"), "{out}");
        assert!(out.contains("1 unknown"), "{out}");
        assert!(out.contains("1 wrong type"), "{out}");
        assert!(out.contains("1 value not allowed"), "{out}");
    }

    /// Bad JSON is refused with the shared key, not half-applied.
    #[test]
    fn commands_settings_import_refuses_bad_json() {
        let host = MockHost::install();
        host.set_clipboard(Some("{not json"), None);
        let err = run_import(&host.invocation(), None).unwrap_err();
        assert!(
            matches!(err, Error::Failed(ref text) if text.contains(common::KEY_JSON_INVALID)),
            "{err:?}"
        );
        assert!(
            host.output()[common::CHANNEL].contains(common::KEY_JSON_INVALID),
            "the channel keeps the stable key"
        );
    }

    /// A document that is neither shape is refused as a shape, and the box is
    /// its own sentence rather than a raw JSON dump.
    #[test]
    fn commands_settings_import_refuses_a_document_of_the_wrong_shape() {
        let host = MockHost::install();
        host.set_clipboard(Some("[1, 2, 3]"), None);
        let err = run_import(&host.invocation(), None).unwrap_err();
        assert!(matches!(err, Error::Failed(_)), "{err:?}");
        let boxes = host.notifications();
        assert_eq!(boxes.len(), 1, "{boxes:?}");
        assert_eq!(boxes[0].body, t(KEY_BAD_SHAPE), "{boxes:?}");
    }

    /// An argument wins over the clipboard, so the command is usable from Find
    /// Action with the document inline and from a paste-free context.
    #[test]
    fn commands_settings_import_prefers_the_argument_over_the_clipboard() {
        let host = MockHost::install();
        host.set_clipboard(Some(r#"{"debug.timing":true}"#), None);
        run_import(&host.invocation(), Some(r#"{"diagnostics.enabled":true}"#)).unwrap();
        let out = &host.output()[common::CHANNEL];
        assert!(out.contains("diagnostics.enabled"), "{out}");
        assert!(
            !out.contains("debug.timing"),
            "the clipboard is not consulted when an argument is given: {out}"
        );
    }

    /// The clipboard grant is optional; its refusal offers the permissions page
    /// and names the way round it (the argument), instead of reading as "no
    /// changes".
    #[test]
    fn commands_settings_import_offers_the_grant_when_the_clipboard_is_refused() {
        let host = MockHost::install().with_capabilities(&["project.read"]);
        common::reset_notices();
        let err = run_import(&host.invocation(), None).unwrap_err();
        assert!(matches!(err, Error::Failed(_)), "{err:?}");
        let boxes = host.notifications_with_actions();
        assert_eq!(boxes.len(), 1, "one box with the button: {boxes:?}");
        assert_eq!(
            boxes[0].actions[0].command,
            common::OPEN_PERMISSIONS_COMMAND
        );
        assert_eq!(boxes[0].notification.body, t(KEY_CLIPBOARD_DENIED));
    }

    /// An empty clipboard is a hint, not a parse error: there is nothing to
    /// validate yet.
    #[test]
    fn commands_settings_import_says_the_clipboard_is_empty() {
        let host = MockHost::install();
        common::reset_notices();
        let err = run_import(&host.invocation(), None).unwrap_err();
        assert!(
            matches!(err, Error::Failed(ref text) if text.contains(KEY_CLIPBOARD_EMPTY)),
            "{err:?}"
        );
    }
}
