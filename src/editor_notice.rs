//! File-level editor notices (API 1.27, `host::set_editor_notice` /
//! `clear_editor_notice`): the banner above a mapper XML / Java editor.
//!
//! The host contract (v0.1.64 `wit/decorations.wit:155-169`) allows at most
//! 16 notice ids per plugin, 3 notices per file, 3 actions per notice, one
//! non-empty line of at most 256 characters per notice, and only this plugin's
//! declared commands as action targets; `project.read` is the only capability.
//! All five limits are enforced here before any host call so a degraded-state
//! notice can never become a host error or an undeclared command invocation.
//!
//! Same `scope` id replaces the file's notice ([SCOPE_PARSE],
//! [SCOPE_DIALECT], [SCOPE_ENGINE]); once the condition is fixed the caller
//! clears that scope. A refused host call is one WARN line and never fails the
//! command that triggered it.

use openidea_plugin::{CardAction, EditorNotice, Error, Invocation, LogLevel, host};

use crate::commands;

pub const SCOPE_PARSE: &str = "sqlv.parse";
pub const SCOPE_DIALECT: &str = "sqlv.dialect";
pub const SCOPE_ENGINE: &str = "sqlv.engine";
pub const SCOPE_CAPTURE: &str = "sqlv.capture";

pub const MAX_ACTIONS: usize = 3;
pub const MAX_TEXT_CHARS: usize = 256;
pub const MAX_SCOPE_BYTES: usize = 128;

/// The commands a notice action is allowed to invoke — every entry is a
/// declared `[[contributes.commands]]` id in `plugin.toml`.
pub const DECLARED_COMMANDS: &[&str] = &[
    commands::preview_sql::ID,
    commands::open_settings::ID,
    commands::open_permissions::ID,
    commands::engine_approve_program::ID,
    commands::capture_start::ID,
    commands::capture_status::ID,
    commands::capture_open_log::ID,
    commands::open_logs::ID,
    commands::explain::ID,
];

/// The file a command or its invoking editor refers to, when there is one.
/// Inline text, wrapper chains and windowless calls yield `None`.
pub fn path_of(ctx: &Invocation, arg: Option<&str>) -> Option<String> {
    if let Some(raw) = arg {
        let raw = raw.trim();
        if !raw.is_empty() && !raw.chars().any(char::is_whitespace) && !raw.starts_with('{') {
            let candidate = raw.trim_start_matches('@');
            let path = candidate.split('#').next().unwrap_or(candidate);
            if path.contains('/') || path.contains('\\') {
                return Some(path.to_owned());
            }
        }
    }
    ctx.editor().map(|editor| editor.path().to_owned())
}

/// An action bound to one of this plugin's declared commands.
pub fn action(label: &str, command: &str, argument: Option<&str>) -> Result<CardAction, Error> {
    if !DECLARED_COMMANDS.contains(&command) {
        return Err(Error::Invalid(format!(
            "editor notice action names an undeclared command: {command}"
        )));
    }
    Ok(CardAction {
        icon: None,
        label: one_line(label, 64)?,
        tooltip: None,
        command: command.to_owned(),
        argument: argument.map(str::to_owned),
    })
}

/// Validates the host's notice limits and returns a ready-to-send notice.
pub fn build(
    level: &str,
    text: &str,
    icon: Option<&str>,
    actions: Vec<CardAction>,
) -> Result<EditorNotice, Error> {
    if !matches!(level, "info" | "warning" | "error") {
        return Err(Error::Invalid(format!(
            "invalid editor notice level: {level}"
        )));
    }
    if actions.len() > MAX_ACTIONS {
        return Err(Error::Invalid(format!(
            "at most {MAX_ACTIONS} actions per editor notice, got {}",
            actions.len()
        )));
    }
    for item in &actions {
        if !DECLARED_COMMANDS.contains(&item.command.as_str()) {
            return Err(Error::Invalid(format!(
                "editor notice action names an undeclared command: {}",
                item.command
            )));
        }
    }
    Ok(EditorNotice {
        level: level.to_owned(),
        text: one_line(text, MAX_TEXT_CHARS)?,
        icon: icon.map(str::to_owned),
        actions,
    })
}

/// One non-empty line, at most `limit` characters, without control characters.
/// Callers pass localized sentences from `i18n`; control characters are rejected
/// and whitespace is collapsed so the host's one-line, 256-character contract holds.
fn one_line(text: &str, limit: usize) -> Result<String, Error> {
    if text
        .chars()
        .any(|c| c.is_control() || matches!(c, '\u{2028}' | '\u{2029}'))
    {
        return Err(Error::Invalid(
            "editor notice text must be one line without control characters".into(),
        ));
    }
    let flat: String = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if flat.is_empty() {
        return Err(Error::Invalid("editor notice text is empty".into()));
    }
    if flat.chars().count() > limit {
        return Err(Error::Invalid(format!(
            "editor notice text exceeds {limit} characters"
        )));
    }
    Ok(flat)
}

/// Sets or replaces one scope's notice on `path`.
pub fn set(path: &str, scope: &str, notice: &EditorNotice) -> Result<(), Error> {
    if scope.is_empty() || scope.len() > MAX_SCOPE_BYTES {
        return Err(Error::Invalid(
            "editor notice id must be 1-128 bytes".into(),
        ));
    }
    let _ = build(
        &notice.level,
        &notice.text,
        notice.icon.as_deref(),
        notice.actions.clone(),
    )?;
    if let Err(error) = host::set_editor_notice(path, scope, notice) {
        host::log(
            LogLevel::Warn,
            &format!("editor-notice: set {scope} on {path} failed: {error}"),
        );
        return Err(error);
    }
    Ok(())
}

/// Clears one scope's notice on `path`, best-effort.
pub fn clear(path: &str, scope: &str) {
    if let Err(error) = host::clear_editor_notice(Some(path), scope) {
        host::log(
            LogLevel::Warn,
            &format!("editor-notice: clear {scope} on {path} failed: {error}"),
        );
    }
}

/// Clears one scope's notices on all files, best-effort.
pub fn clear_all(scope: &str) {
    if let Err(error) = host::clear_editor_notice(None, scope) {
        host::log(
            LogLevel::Warn,
            &format!("editor-notice: clear all {scope} failed: {error}"),
        );
    }
}

/// Mapper XML / Java parse failure: retry the preview or open settings.
pub fn parse_failed(path: &str) -> Result<EditorNotice, Error> {
    let name = path.rsplit(['/', '\\']).next().unwrap_or(path);
    let text = format!(
        "[xml.parse.failed] {} could not be parsed; SQL preview is unavailable for this file.",
        one_line(name, 120)?
    );
    build(
        "warning",
        &text,
        None,
        vec![
            action(
                "Preview SQL",
                commands::preview_sql::ID,
                Some(&format!("@{path}")),
            )?,
            action("Open settings", commands::open_settings::ID, None)?,
        ],
    )
}

/// No `dialect.default` configured: preview falls back to MySQL.
pub fn dialect_missing() -> Result<EditorNotice, Error> {
    build(
        "warning",
        "[dialect.default] No SQL dialect is configured; preview falls back to MySQL.",
        None,
        vec![action("Open settings", commands::open_settings::ID, None)?],
    )
}

/// `engine.program.notApproved`: confirm the java executable on PATH.
pub fn engine_not_approved() -> Result<EditorNotice, Error> {
    build(
        "warning",
        "[engine.program.notApproved] The java executable is not approved; engine-backed actions are unavailable.",
        None,
        vec![
            action("Approve java", commands::engine_approve_program::ID, None)?,
            action("Open permissions", commands::open_permissions::ID, None)?,
        ],
    )
}

/// Capture unavailable: start capture or open the log panel.
pub fn capture_unavailable() -> Result<EditorNotice, Error> {
    build(
        "info",
        "SQL capture is not active for this window; start capture or open the log panel.",
        None,
        vec![
            action("Start capture", commands::capture_start::ID, None)?,
            action("Open logs", commands::open_logs::ID, None)?,
        ],
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use openidea_plugin::mock::MockHost;

    fn host() -> MockHost {
        let host = MockHost::install().with_capabilities(&["project.read"]);
        host.set_declared_commands(DECLARED_COMMANDS);
        host.add_file("/project/UserMapper.xml", "<mapper></mapper>");
        host
    }

    #[test]
    fn actions_are_bounded_and_only_declared_commands_are_accepted() {
        let a = || action("Go", commands::preview_sql::ID, None).unwrap();
        assert!(build("warning", "hello", None, vec![a(), a(), a(), a()]).is_err());
        assert!(build("warning", "hello", None, vec![a(), a(), a()]).is_ok());
        assert!(action("Go", "not-a-command", None).is_err());
        assert!(
            build(
                "warning",
                "hello",
                None,
                vec![CardAction {
                    icon: None,
                    label: "Go".into(),
                    tooltip: None,
                    command: "not-a-command".into(),
                    argument: None,
                }]
            )
            .is_err()
        );
    }

    #[test]
    fn text_is_one_line_and_at_most_256_characters() {
        assert!(build("info", &"x".repeat(MAX_TEXT_CHARS), None, vec![]).is_ok());
        assert!(build("info", &"x".repeat(MAX_TEXT_CHARS + 1), None, vec![]).is_err());
        assert!(build("warning", "line one\nline two", None, vec![]).is_err());
        assert!(build("warning", "   ", None, vec![]).is_err());
        assert!(build("debug", "hello", None, vec![]).is_err());
    }

    #[test]
    fn same_scope_replaces_and_fix_clears_the_notice() {
        let host = host();
        let first = parse_failed("/project/UserMapper.xml").unwrap();
        assert!(first.actions.len() <= MAX_ACTIONS);
        assert!(first.text.chars().count() <= MAX_TEXT_CHARS);
        set("/project/UserMapper.xml", SCOPE_PARSE, &first).unwrap();
        assert_eq!(host.editor_notices().len(), 1);

        let replacement = build("info", "retrying", None, vec![]).unwrap();
        set("/project/UserMapper.xml", SCOPE_PARSE, &replacement).unwrap();
        assert_eq!(host.editor_notices().len(), 1, "same scope replaces");
        assert_eq!(
            host.editor_notices()[&(SCOPE_PARSE.to_owned(), "/project/UserMapper.xml".to_owned())]
                .text,
            "retrying"
        );

        set(
            "/project/UserMapper.xml",
            SCOPE_DIALECT,
            &dialect_missing().unwrap(),
        )
        .unwrap();
        assert_eq!(host.editor_notices().len(), 2);
        clear("/project/UserMapper.xml", SCOPE_PARSE);
        assert_eq!(host.editor_notices().len(), 1);
        clear_all(SCOPE_DIALECT);
        assert!(host.editor_notices().is_empty(), "fixed: banner disappears");
    }

    #[test]
    fn degraded_state_constructors_use_only_declared_commands() {
        for notice in [
            parse_failed("/project/a.xml").unwrap(),
            dialect_missing().unwrap(),
            engine_not_approved().unwrap(),
            capture_unavailable().unwrap(),
        ] {
            assert!(notice.actions.len() <= MAX_ACTIONS);
            assert!(notice.text.chars().count() <= MAX_TEXT_CHARS);
            for a in &notice.actions {
                assert!(DECLARED_COMMANDS.contains(&a.command.as_str()));
            }
        }
    }

    #[test]
    fn host_refusal_is_logged_and_never_panics() {
        let host = MockHost::install().with_capabilities(&[]);
        let notice = dialect_missing().unwrap();
        assert!(set("/project/a.xml", SCOPE_DIALECT, &notice).is_err());
        clear("/project/a.xml", SCOPE_DIALECT);
        clear_all(SCOPE_DIALECT);
        assert!(
            host.logs()
                .iter()
                .any(|(level, line)| *level == LogLevel::Warn && line.contains("editor-notice")),
            "a refused host call leaves one WARN"
        );
    }
}
