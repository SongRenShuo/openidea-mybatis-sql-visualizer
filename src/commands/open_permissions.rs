//! `open-permissions`: open Settings › Plugins at this plugin's permissions.
//!
//! API 1.19's `host::open_permissions()` is only reachable from a command or
//! event, so the notification a refused optional capability raises attaches this
//! command as its button (see `commands::common::notify_denied`). It is also a
//! palette entry for anyone who knows the capability is missing but not where the
//! grant lives.

use openidea_plugin::{Error, Invocation, host};

use crate::commands::common::{self, CliError};

/// Matches `[[contributes.commands]] id` in `plugin.toml`; the constant lives in
/// `common` so the notification button can name it without pulling this module
/// into the parity test binaries.
pub const ID: &str = common::OPEN_PERMISSIONS_COMMAND;

/// Where to go by hand if the host refuses the call.
pub const KEY_UNAVAILABLE: &str = "cmd.open_permissions.unavailable";

/// Dispatch entry.
pub fn run(_ctx: &Invocation, _arg: Option<&str>) -> Result<Option<String>, Error> {
    // Opening settings is the whole effect; Output would only steal focus.
    match host::open_permissions() {
        Ok(()) => Ok(None),
        Err(error) => common::fail(CliError::new(KEY_UNAVAILABLE, error.to_string())),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use openidea_plugin::mock::MockHost;

    #[test]
    fn commands_open_permissions_asks_the_host_once_and_writes_nothing() {
        let host = MockHost::install();
        run(&host.invocation(), None).unwrap();
        assert_eq!(host.opened_permissions(), 1);
        assert!(
            !host.output().contains_key(common::CHANNEL),
            "opening the permissions page writes no Output line"
        );
        assert!(host.notifications().is_empty());
    }
}
