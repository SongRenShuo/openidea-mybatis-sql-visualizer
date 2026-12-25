//! `open-settings`: open the plugin's own settings node (「设置 › 工具 › MyBatis SQL Visualizer」).
//!
//! API 1.19's `host::open_settings` is only reachable from a command or event,
//! so the one-time settings-moved notice (`src/onboarding.rs::note_settings_moved`)
//! attaches this command as its button. With `[contributes.settings] group = "tools"`
//! (API 1.26) the host resolves `open_settings` to the node under Settings › Tools
//! while keeping its page ids, stored values and scope unchanged.
//!
//! Two versions later, delete this module together with `note_settings_moved`
//! (see `SETTINGS_MOVED_NOTICE_UNTIL`).

use openidea_plugin::{Error, Invocation, host};

use crate::commands::common;
use crate::i18n::t;

/// Matches `[[contributes.commands]] id` in `plugin.toml`.
pub const ID: &str = "open-settings";

/// The page opened by the notice's button: the first page of the plugin's node.
const PAGE: &str = "ui-actions";

/// Dispatch entry.
pub fn run(_ctx: &Invocation, _arg: Option<&str>) -> Result<Option<String>, Error> {
    match host::open_settings(Some(PAGE)) {
        Ok(()) => Ok(None),
        // Same fallback as the log panel's gear (`src/views/log_panel/logs.rs`):
        // keep the path in Output so the button never becomes a silent no-op.
        Err(_) => {
            common::emit(&format!(
                "-- {}\n{}\n",
                t("view.logs.settings.title"),
                t("cmd.open_settings.path_hint")
            ))?;
            Ok(None)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use openidea_plugin::mock::MockHost;

    #[test]
    fn opens_the_ui_actions_page_and_writes_no_output() {
        let host = MockHost::install();
        run(&host.invocation(), None).unwrap();
        assert_eq!(host.opened_settings(), [Some(PAGE.to_string())]);
        assert!(!host.output().contains_key(common::CHANNEL));
        assert!(host.notifications_with_actions().is_empty());
    }
}
