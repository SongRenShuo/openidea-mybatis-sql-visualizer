//! `build-info`: the About page's "Build number" action.
//!
//! The reference reads an `MPV-Build` millisecond timestamp out of its jar
//! manifest — build-time injected, unique per rebuild, so same-day rebuilds of
//! one version can be told apart in bug reports. This port has no jar; `build.rs`
//! bakes the same kind of stamp into the wasm at compile time and this command
//! prints it. The settings row's static identity (plugin version + pinned
//! engine digest) complements it: that one survives, this one identifies the
//! exact rebuild.
//!
//! The rows go to the Output tab (the long-lived copy, like `index-stats` and
//! `memory-stats`), and the same stamp and version are raised once as an API
//! 1.23 `ui.message` info dialog: the button lives on the About page, so the
//! user who pressed it gets the answer in place, one OK away, instead of only a
//! tab switch. Both carry the same facts, so the two surfaces cannot disagree.

use std::fmt::Write as _;

use openidea_plugin::{Error, Invocation, LogLevel, NotificationLevel, host};

use crate::commands::common;
use crate::i18n::t;
use crate::views::log_panel::format_epoch_ms;

/// Matches `[[contributes.commands]] id` in `plugin.toml`.
pub const ID: &str = "build-info";

/// i18n key of the dialog's title.
const KEY_DIALOG_TITLE: &str = "cmd.build_info.title";
/// i18n key of its body: `{0}` the stamp, `{1}` its UTC wall clock, `{2}` the
/// plugin version. The placeholders are filled here because the numbers are
/// only known at this call.
const KEY_DIALOG_BODY: &str = "cmd.build_info.body";
/// The greppable host-log line when the host refuses the dialog.
const KEY_DIALOG_REFUSED: &str = "cmd.build_info.refused";

/// Dispatch entry.
pub fn run(_ctx: &Invocation, _arg: Option<&str>) -> Result<Option<String>, Error> {
    let stamp: i64 = env!("MPV_BUILD").parse().unwrap_or(0);
    let clock = format_epoch_ms(stamp);
    let version = env!("CARGO_PKG_VERSION");
    let mut out = String::new();
    let _ = writeln!(out, "-- MPV-Build: {} ({})", stamp, clock);
    let _ = writeln!(out, "-- version: {}", version);
    let _ = writeln!(
        out,
        "-- report this number when filing an issue so same-day rebuilds can be told apart"
    );
    common::emit_showing(&out)?;
    announce(stamp, &clock, version);
    Ok(None)
}

/// The `ui.message` info dialog (API 1.23) shown over the Output rows: one OK
/// button, no choice to make, so `message` and not `confirm`.
///
/// Best-effort, like [`common::push_view_best_effort`]: the rows are already in
/// the tab, and the host refuses `message` when the window is closing or the
/// request is cancelled — neither says the build number could not be produced,
/// so a refusal is one greppable host-log line, never a failed command.
fn announce(stamp: i64, clock: &str, version: &str) {
    let body = t(KEY_DIALOG_BODY)
        .replace("{0}", &stamp.to_string())
        .replace("{1}", clock)
        .replace("{2}", version);
    let title = t(KEY_DIALOG_TITLE);
    if let Err(error) = host::message(NotificationLevel::Info, &title, &body) {
        host::log(
            LogLevel::Warn,
            &format!("-- {ID} [{KEY_DIALOG_REFUSED}]: {error}"),
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use openidea_plugin::mock::MockHost;

    #[test]
    fn commands_build_info_prints_the_stamp_and_version() {
        let host = MockHost::install();
        run(&host.invocation(), None).unwrap();
        let text = &host.output()[common::CHANNEL];
        assert!(text.contains("MPV-Build:"), "{text}");
        assert!(
            text.contains(&format!("version: {}", env!("CARGO_PKG_VERSION"))),
            "{text}"
        );
        // The stamp the build script baked in must be a real timestamp, and the
        // rendered line shows its UTC wall clock.
        let stamp: i64 = env!("MPV_BUILD").parse().unwrap_or(0);
        assert!(stamp > 0, "build.rs must bake a positive stamp");
        assert!(text.contains(&format!("MPV-Build: {stamp}")), "{text}");
    }

    /// Lane L4 (API 1.23): the About action also raises one info dialog
    /// carrying the same stamp and version, in the IDE's own language — the
    /// Output rows are the second copy, not the only one.
    #[test]
    fn commands_build_info_raises_an_info_message_with_the_stamp_and_version() {
        let stamp: i64 = env!("MPV_BUILD").parse().unwrap_or(0);
        assert!(stamp > 0, "build.rs must bake a positive stamp");
        let clock = format_epoch_ms(stamp);
        let version = env!("CARGO_PKG_VERSION");

        for locale in ["en", "zh-CN"] {
            let host = MockHost::install();
            host.set_locale(locale);
            run(&host.invocation(), None).unwrap();

            let calls = host.message_calls();
            assert_eq!(calls.len(), 1, "{locale}: {calls:?}");
            let call = &calls[0];
            assert_eq!(call.level, NotificationLevel::Info, "{locale}");

            // The title is translated, never the raw key, and is the text the
            // table holds for this locale.
            assert_eq!(call.title, t(KEY_DIALOG_TITLE), "{locale}");
            assert_ne!(call.title, KEY_DIALOG_TITLE, "{locale}: untranslated title");
            assert!(!call.title.is_empty(), "{locale}");

            // The body carries the three facts, and none of the placeholders is
            // left unfilled.
            assert!(
                call.body.contains(&stamp.to_string()),
                "{locale}: {}",
                call.body
            );
            assert!(call.body.contains(&clock), "{locale}: {}", call.body);
            assert!(call.body.contains(version), "{locale}: {}", call.body);
            for slot in ["{0}", "{1}", "{2}"] {
                assert!(
                    !call.body.contains(slot),
                    "{locale}: {slot} left in {}",
                    call.body
                );
            }
            assert_eq!(
                call.body,
                crate::i18n::t_in(locale, KEY_DIALOG_BODY)
                    .replace("{0}", &stamp.to_string())
                    .replace("{1}", &clock)
                    .replace("{2}", version)
            );
        }
    }

    /// The dialog is localized, not English-only: the same build under the two
    /// UI languages must not raise the same sentence.
    #[test]
    fn commands_build_info_message_text_follows_the_ide_language() {
        let en = MockHost::install();
        en.set_locale("en");
        run(&en.invocation(), None).unwrap();
        let en_calls = en.message_calls();

        let zh = MockHost::install();
        zh.set_locale("zh-CN");
        run(&zh.invocation(), None).unwrap();
        let zh_calls = zh.message_calls();

        assert_eq!(en_calls.len(), 1, "{en_calls:?}");
        assert_eq!(zh_calls.len(), 1, "{zh_calls:?}");
        assert_ne!(en_calls[0].title, zh_calls[0].title);
        assert_ne!(en_calls[0].body, zh_calls[0].body);
        assert_eq!(en_calls[0].title, crate::i18n::t_in("en", KEY_DIALOG_TITLE));
        assert_eq!(
            zh_calls[0].title,
            crate::i18n::t_in("zh-CN", KEY_DIALOG_TITLE)
        );
    }
}
