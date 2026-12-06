//! Clickable SQL in the Run/Debug console (API 1.21 `host::set-console-links`).
//!
//! A console link rule is a regular expression plus one of this plugin's
//! declared commands. When the host matches a rule in a console line it runs the
//! command with a JSON payload `{ text, line, argument }` — the matched text, the
//! whole console line, and the rule's own static argument
//! (`src/features/run/ConsoleView.tsx`). The plugin never sees the rest of the
//! console, so this module works from that one line.
//!
//! Two rules, both MyBatis: `Preparing:` and `Parameters:`. They are kept
//! deliberately narrow — a marker that only a MyBatis log carries, never a bare
//! word — because every rule widens what turns into a link and a wrong link is
//! worse than no link. The host validates each pattern with a backtracking-cost
//! check (`crates/ide-host/src/plugins/console_rules.rs`); both here are a word
//! boundary, a literal and one `.*`, which is the cheapest shape there is.
//!
//! ## Why the two lines are remembered
//!
//! MyBatis logs a statement as two lines: `Preparing:` with `?` placeholders and
//! `Parameters:` with the values. A click delivers one line, so a single click
//! can never fill the values in. The command therefore remembers the last
//! `Preparing:` line and, when the user clicks its `Parameters:` line next, runs
//! the project's own MyBatis log parser over the two lines together — the same
//! `core::log` parser the log panel uses — and previews the restored SQL. The
//! remembered line is process-wide (this plugin keeps one panel state for all
//! windows, see `views::log_panel`), which is the same trade the panel makes.

use std::sync::{Mutex, OnceLock};

use openidea_plugin::ConsoleLinkRule;

use crate::i18n::t;

/// The command every rule runs (matches `[[contributes.commands]] id`).
pub const COMMAND: &str = crate::commands::console_sql::ID;

/// The MyBatis "statement text" marker. Anchored with a word boundary so a
/// logger prefix (`2026-12-06 … DEBUG … ==>`), which precedes it, does not
/// matter, and followed by `.*` so the link covers the whole statement.
pub const PREPARING_PATTERN: &str = r"\bPreparing:.*";

/// The MyBatis "bound values" marker, same shape.
pub const PARAMETERS_PATTERN: &str = r"\bParameters:.*";

/// The rules pushed once at activation.
///
/// Case-sensitive on purpose: `Preparing:` / `Parameters:` are MyBatis's own
/// spelling, and an ignore-case rule would also link prose like
/// "preparing: the migration".
pub fn rules() -> Vec<ConsoleLinkRule> {
    let preparing = ConsoleLinkRule::new(PREPARING_PATTERN, COMMAND)
        .tooltip(&t("console.link.preparing.tooltip"))
        .style("underline");
    let parameters = ConsoleLinkRule::new(PARAMETERS_PATTERN, COMMAND)
        .tooltip(&t("console.link.parameters.tooltip"))
        .style("underline");
    vec![preparing, parameters]
}

/// Push the rules to the host. Called once from `Main::activate`; the host keeps
/// them until the plugin stops, and an empty list would remove them.
pub fn publish() -> Result<(), openidea_plugin::Error> {
    let rules = rules();
    openidea_plugin::host::set_console_links(&rules)
}

// --- the click payload ----------------------------------------------------

/// What the host hands the command when a console link is clicked.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Click {
    /// The matched text (`Preparing: SELECT …`).
    pub text: String,
    /// The whole console line, logger prefix and timestamps included.
    pub line: String,
    /// The rule's static argument, always `None` for these rules.
    pub argument: Option<String>,
}

/// Decode the click payload, or `None` when the argument is not that JSON shape
/// (a bare log line, from Find Action or a test).
///
/// Only an object with a `line` string is accepted: a rule argument that happens
/// to be JSON must not be mistaken for a click.
pub fn parse_click(arg: &str) -> Option<Click> {
    let trimmed = arg.trim_start();
    if !trimmed.starts_with('{') {
        return None;
    }
    let value: serde_json::Value = serde_json::from_str(trimmed).ok()?;
    let object = value.as_object()?;
    let line = object.get("line")?.as_str()?.to_string();
    if line.trim().is_empty() {
        return None;
    }
    Some(Click {
        text: object
            .get("text")
            .and_then(|value| value.as_str())
            .unwrap_or_default()
            .to_string(),
        line,
        argument: object
            .get("argument")
            .and_then(|value| value.as_str())
            .map(str::to_string),
    })
}

/// The console line a command argument stands for: the click's `line`, else the
/// argument itself (a bare log line).
pub fn console_line(arg: &str) -> Option<String> {
    if let Some(click) = parse_click(arg) {
        return Some(click.line);
    }
    let arg = arg.trim();
    if arg.is_empty() {
        None
    } else {
        Some(arg.to_string())
    }
}

// --- the statement behind one line ----------------------------------------

/// What one console line yields.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Found {
    /// A rendered statement (parameters filled when the pair was complete).
    Sql {
        sql: String,
        /// True when a `Preparing:` line was paired with its `Parameters:` line.
        with_parameters: bool,
    },
    /// A `Parameters:` line with no `Preparing:` line remembered yet.
    ParametersOnly,
}

/// The last `Preparing:` line, remembered so its `Parameters:` line can be
/// paired with it on the next click.
fn pending() -> &'static Mutex<Option<String>> {
    static PENDING: OnceLock<Mutex<Option<String>>> = OnceLock::new();
    PENDING.get_or_init(|| Mutex::new(None))
}

fn is_preparing(line: &str) -> bool {
    line.contains("Preparing:")
}

fn is_parameters(line: &str) -> bool {
    line.contains("Parameters:")
}

/// Turn one console line into something previewable, remembering a `Preparing:`
/// line so the following `Parameters:` click can complete it.
pub fn statement(line: &str) -> Option<Found> {
    if !is_preparing(line) && !is_parameters(line) {
        return None;
    }
    let options = crate::settings::log_parse_options();
    if is_preparing(line) {
        if let Ok(mut slot) = pending().lock() {
            *slot = Some(line.to_string());
        }
        // A lone `Preparing:` line parses to its placeholders: show it now so the
        // click answers immediately, and it gets its values on the next click.
        let sql = first_sql(line, &options)?;
        return Some(Found::Sql {
            sql,
            with_parameters: false,
        });
    }
    // A `Parameters:` line: pair it with the remembered `Preparing:` line when
    // there is one.
    let preparing = pending().lock().ok().and_then(|slot| slot.clone());
    let Some(preparing) = preparing else {
        return Some(Found::ParametersOnly);
    };
    let pair = format!("{preparing}\n{line}");
    let sql = first_sql(&pair, &options)?;
    Some(Found::Sql {
        sql,
        with_parameters: true,
    })
}

/// The restored SQL of the first parsed entry of `text`, or `None` when the
/// parser recognised nothing.
fn first_sql(text: &str, options: &crate::core::log::ParseOptions) -> Option<String> {
    let analysis = crate::core::log::parse(text, options);
    analysis
        .entries
        .into_iter()
        .find(|entry| entry.has_sql())
        .map(|entry| entry.sql)
}

#[cfg(test)]
mod tests {
    use super::*;
    use regex::Regex;

    const PREPARING: &str = "2026-12-06 12:00:00.123 DEBUG 7 --- [main] c.a.m.UserMapper : ==>  Preparing: SELECT id, name FROM t_user WHERE id = ?";
    const PARAMETERS: &str =
        "2026-12-06 12:00:00.130 DEBUG 7 --- [main] c.a.m.UserMapper : ==> Parameters: 42(Long)";

    fn compile(pattern: &str) -> Regex {
        Regex::new(pattern).expect("the pushed pattern compiles")
    }

    /// A host for i18n and the settings the parser reads; the state lock because
    /// the remembered `Preparing:` line is process-wide.
    fn setup() -> (
        openidea_plugin::mock::MockHost,
        crate::views::StateLockGuard,
    ) {
        let guard = crate::views::test_state_lock();
        let host = openidea_plugin::mock::MockHost::install();
        super::pending().lock().map(|mut slot| *slot = None).ok();
        (host, guard)
    }

    #[test]
    fn the_rules_name_our_own_command() {
        let _setup = setup();
        let rules = rules();
        assert_eq!(rules.len(), 2);
        assert!(rules.iter().all(|rule| rule.command == COMMAND));
        assert!(rules.iter().all(|rule| rule.enabled));
    }

    #[test]
    fn the_preparing_rule_matches_the_common_shapes() {
        let re = compile(PREPARING_PATTERN);
        for line in [
            PREPARING,
            "==>  Preparing: SELECT 1",
            "Preparing: SELECT 1",
            "[main] WARN user.Mapper : <==  Preparing: update t set a=?",
        ] {
            assert!(re.is_match(line), "should match: {line}");
        }
    }

    #[test]
    fn the_preparing_rule_ignores_plain_log_lines_and_timestamps() {
        let re = compile(PREPARING_PATTERN);
        for line in [
            "2026-12-06 12:00:00.123 DEBUG 7 --- [main] c.a.Application : Started in 1.2s",
            "2026-12-06 12:00:00.123 INFO 7 --- [main] c.a.Pool : Preparing to close the pool",
            "[main] o.s.b.w.s.c.WelcomePageHandlerMapping : Adding welcome page",
            "",
        ] {
            assert!(!re.is_match(line), "should not match: {line}");
        }
    }

    #[test]
    fn the_parameters_rule_matches_and_rejects() {
        let re = compile(PARAMETERS_PATTERN);
        assert!(re.is_match(PARAMETERS));
        assert!(re.is_match("==> Parameters: null"));
        assert!(!re.is_match("Parameters are read from the request"));
        assert!(!re.is_match("2026-12-06 12:00:00.130 DEBUG Started"));
    }

    #[test]
    fn a_click_payload_is_decoded() {
        let _setup = setup();
        let payload =
            r#"{"text":"Preparing: SELECT 1","line":"==>  Preparing: SELECT 1","argument":null}"#;
        let click = parse_click(payload).expect("the payload decodes");
        assert_eq!(click.line, "==>  Preparing: SELECT 1");
        assert_eq!(click.text, "Preparing: SELECT 1");
        assert_eq!(click.argument, None);
        assert!(
            parse_click("SELECT 1").is_none(),
            "a bare line is not a click"
        );
    }

    #[test]
    fn a_preparing_line_renders_and_is_remembered() {
        let _setup = setup();
        let found = statement(PREPARING).expect("a Preparing line is found");
        match found {
            Found::Sql {
                sql,
                with_parameters,
            } => {
                assert!(!with_parameters);
                assert!(sql.contains("SELECT id, name FROM t_user"), "{sql}");
            }
            other => panic!("expected SQL, got {other:?}"),
        }
    }

    #[test]
    fn a_parameters_line_completes_the_remembered_statement() {
        let _setup = setup();
        let _ = statement(PREPARING);
        let found = statement(PARAMETERS).expect("a Parameters line is found");
        match found {
            Found::Sql {
                sql,
                with_parameters,
            } => {
                assert!(with_parameters, "the pair fills the value in");
                assert!(sql.contains("42"), "the parameter is restored: {sql}");
                assert!(!sql.contains('?'), "no placeholders left: {sql}");
            }
            other => panic!("expected SQL, got {other:?}"),
        }
    }

    #[test]
    fn a_parameters_line_alone_is_reported_as_such() {
        let _setup = setup();
        // Clear any remembered Preparing first (tests share the process slot).
        if let Ok(mut slot) = pending().lock() {
            *slot = None;
        }
        assert_eq!(statement(PARAMETERS), Some(Found::ParametersOnly));
    }

    #[test]
    fn a_plain_line_is_not_sql() {
        let _setup = setup();
        assert_eq!(statement("2026-12-06 DEBUG Started in 1.2s"), None);
    }
}
