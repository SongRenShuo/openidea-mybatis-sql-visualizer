//! `engine-approve-program`: confirm the `java` on PATH for a `process:java`
//! grant made before Java was installed (API 1.26).
//!
//! `host::program_state("java", None)` reads the grant without prompting. Only
//! when it reports `NotApproved` does this window command call
//! `host::approve_program("java")`, which is the only API allowed to raise the
//! host's confirmation dialog. `Ready` reports that no approval is needed;
//! `NotGranted` points at the permissions page (with the same button as
//! `open-permissions`); `Changed` points at Settings because approve-program
//! never replaces an existing executable pin.

use openidea_plugin::{Error, Invocation, ProgramState, host};

use crate::commands::common::{self, CliError};
use crate::i18n::t;

/// Matches `[[contributes.commands]] id` in `plugin.toml`.
pub const ID: &str = "engine-approve-program";

/// The four `program-state` values, each with a distinct message key. The
/// three non-ready keys are shared with the engine lifecycle's degrade reasons.
pub const KEY_READY: &str = "cmd.engine_approve_program.ready";
pub const KEY_NOT_GRANTED: &str = "engine.program.notGranted";
pub const KEY_NOT_APPROVED: &str = "engine.program.notApproved";
pub const KEY_CHANGED: &str = "engine.program.changed";

/// Outcomes of `approve-program` itself (the host's three documented results
/// plus a fallback for a host that refuses the call).
pub const KEY_APPROVED: &str = "cmd.engine_approve_program.approved";
pub const KEY_NOT_FOUND: &str = "cmd.engine_approve_program.not_found";
pub const KEY_CANCELLED: &str = "cmd.engine_approve_program.cancelled";
pub const KEY_UNAVAILABLE: &str = "cmd.engine_approve_program.unavailable";

/// The program the engine launches and this command approves.
pub const ENGINE_PROGRAM: &str = "java";

/// The message key for one of the four API 1.26 `ProgramState` values.
pub fn state_key(state: ProgramState) -> &'static str {
    match state {
        ProgramState::Ready => KEY_READY,
        ProgramState::NotGranted => KEY_NOT_GRANTED,
        ProgramState::NotApproved => KEY_NOT_APPROVED,
        ProgramState::Changed => KEY_CHANGED,
    }
}

/// Dispatch entry.
pub fn run(_ctx: &Invocation, _arg: Option<&str>) -> Result<Option<String>, Error> {
    let state = match host::program_state(ENGINE_PROGRAM, None) {
        Ok(state) => state,
        Err(error) => {
            return common::fail_translated(CliError::new(KEY_UNAVAILABLE, error.to_string()));
        }
    };
    match state {
        ProgramState::Ready => report_ready(KEY_READY),
        ProgramState::NotGranted => common::fail_localized(CliError::new(
            KEY_NOT_GRANTED,
            "process:java is not granted",
        )),
        ProgramState::Changed => common::fail_translated(CliError::new(
            KEY_CHANGED,
            "the approved java executable changed or disappeared",
        )),
        ProgramState::NotApproved => match host::approve_program(ENGINE_PROGRAM) {
            Ok(ProgramState::Ready) => report_ready(KEY_APPROVED),
            Ok(other) => common::fail_translated(CliError::new(
                state_key(other),
                format!("approval returned {other:?}"),
            )),
            Err(Error::NotFound(_)) => {
                common::fail_translated(CliError::new(KEY_NOT_FOUND, "java was not found on PATH"))
            }
            Err(Error::Cancelled) => {
                common::fail_translated(CliError::new(KEY_CANCELLED, "approval cancelled"))
            }
            Err(error) => {
                common::fail_translated(CliError::new(KEY_UNAVAILABLE, error.to_string()))
            }
        },
    }
}

/// A successful state gets one localized Output line, with the key alongside
/// the sentence just like the EXPLAIN degrade report.
fn report_ready(key: &str) -> Result<Option<String>, Error> {
    common::emit_showing(&format!("-- engine-approve-program: [{key}] {}\n", t(key)))?;
    Ok(None)
}

#[cfg(test)]
mod tests {
    use super::*;
    use openidea_plugin::mock::MockHost;

    fn output(host: &MockHost) -> String {
        host.output()[common::CHANNEL].clone()
    }

    #[test]
    fn state_key_covers_all_four_program_states() {
        let _host = MockHost::install();
        assert_eq!(state_key(ProgramState::Ready), KEY_READY);
        assert_eq!(state_key(ProgramState::NotGranted), KEY_NOT_GRANTED);
        assert_eq!(state_key(ProgramState::NotApproved), KEY_NOT_APPROVED);
        assert_eq!(state_key(ProgramState::Changed), KEY_CHANGED);
        for state in [
            ProgramState::Ready,
            ProgramState::NotGranted,
            ProgramState::NotApproved,
            ProgramState::Changed,
        ] {
            assert_ne!(t(state_key(state)), state_key(state));
        }
    }

    #[test]
    fn ready_needs_no_prompt_and_reports_the_localized_key() {
        let host = MockHost::install();
        host.set_program_state(ENGINE_PROGRAM, ProgramState::Ready);
        run(&host.invocation(), None).unwrap();
        let text = output(&host);
        assert!(text.contains(KEY_READY), "{text}");
        assert!(text.contains(&t(KEY_READY)), "{text}");
        assert!(host.notifications().is_empty());
    }

    #[test]
    fn not_granted_points_at_the_permissions_page() {
        let host = MockHost::install();
        host.set_program_state(ENGINE_PROGRAM, ProgramState::NotGranted);
        let err = run(&host.invocation(), None).unwrap_err();
        assert!(err.to_string().contains(KEY_NOT_GRANTED), "{err}");
        assert!(output(&host).contains(KEY_NOT_GRANTED));
        let boxes = host.notifications_with_actions();
        assert_eq!(boxes.len(), 1);
        assert_eq!(
            boxes[0].actions[0].command,
            common::OPEN_PERMISSIONS_COMMAND
        );
    }

    #[test]
    fn not_approved_prompts_and_reports_approval() {
        let host = MockHost::install();
        host.set_program_state(ENGINE_PROGRAM, ProgramState::NotApproved);
        host.on_process(ENGINE_PROGRAM, |_, _| {
            Ok(openidea_plugin::ProcessOutput::default())
        });
        host.answer_next_prompt(Some(&[]));
        run(&host.invocation(), None).unwrap();
        let text = output(&host);
        assert!(text.contains(KEY_APPROVED), "{text}");
        assert!(text.contains(&t(KEY_APPROVED)), "{text}");
        assert_eq!(
            host::program_state(ENGINE_PROGRAM, None),
            Ok(ProgramState::Ready)
        );
    }

    #[test]
    fn approve_program_not_found_is_reported_clearly() {
        let host = MockHost::install();
        host.set_program_state(ENGINE_PROGRAM, ProgramState::NotApproved);
        host.answer_next_prompt(Some(&[]));
        let err = run(&host.invocation(), None).unwrap_err();
        assert!(err.to_string().contains(KEY_NOT_FOUND), "{err}");
        assert!(output(&host).contains(KEY_NOT_FOUND));
        assert_eq!(
            host::program_state(ENGINE_PROGRAM, None),
            Ok(ProgramState::NotApproved)
        );
    }

    #[test]
    fn approve_program_cancelled_keeps_the_grant_pending() {
        let host = MockHost::install();
        host.set_program_state(ENGINE_PROGRAM, ProgramState::NotApproved);
        host.on_process(ENGINE_PROGRAM, |_, _| {
            Ok(openidea_plugin::ProcessOutput::default())
        });
        host.answer_next_prompt(None);
        let err = run(&host.invocation(), None).unwrap_err();
        assert!(err.to_string().contains(KEY_CANCELLED), "{err}");
        assert!(output(&host).contains(KEY_CANCELLED));
        assert_eq!(
            host::program_state(ENGINE_PROGRAM, None),
            Ok(ProgramState::NotApproved)
        );
    }

    #[test]
    fn changed_never_prompts_because_approve_program_cannot_replace_a_pin() {
        let host = MockHost::install();
        host.set_program_state(ENGINE_PROGRAM, ProgramState::Changed);
        host.on_process(ENGINE_PROGRAM, |_, _| {
            Ok(openidea_plugin::ProcessOutput::default())
        });
        host.answer_next_prompt(Some(&[]));
        let err = run(&host.invocation(), None).unwrap_err();
        assert!(err.to_string().contains(KEY_CHANGED), "{err}");
        assert!(output(&host).contains(KEY_CHANGED));
        assert_eq!(
            host::program_state(ENGINE_PROGRAM, None),
            Ok(ProgramState::Changed)
        );
    }
}
