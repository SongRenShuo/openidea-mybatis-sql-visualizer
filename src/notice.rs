//! The one sentence that explains an empty capture (D1 of the 2026-12-05
//! acceptance).
//!
//! Three call sites show it — the panel's empty state, `capture-open-log` and
//! `render-log` — and they must not drift into three different sentences, so the
//! wording lives here once, at the crate root, reachable from `views` and from
//! `commands` alike. The detection is [`crate::core::log::prefix::detect`]
//! (pure, no platform types); this module only localises it and adds the one
//! fact the core cannot know: which settings layer supplied the prefix.

use crate::core::log::ParseOptions;
use crate::core::log::prefix;
use crate::i18n::t;
use crate::settings::{self, Scope};

/// The prefix-mismatch notice for `text` parsed with `opts`, or `None` when the
/// text carries no MyBatis rows the configured prefix missed.
///
/// Callers run this **only** when a pass produced no entries: it is a second
/// linear scan, and on a healthy log there is nothing to say.
pub fn prefix_notice(text: &str, opts: &ParseOptions) -> Option<String> {
    let mismatch = prefix::detect(text, opts)?;
    let mut parts = vec![
        t("log.prefix.mismatch")
            .replace("{0}", &mismatch.suspect_lines.to_string())
            .replace("{1}", &mismatch.configured_prefix),
        t("log.prefix.mismatch.hint").replace("{0}", &mismatch.detected_marker),
    ];
    // The lenient-prefix switch is the second way to get zero entries out of the
    // same text, and the fix for it is a different row on the same page.
    if !mismatch.mixed_prefix {
        parts.push(t("log.prefix.mismatch.mixed"));
    }
    // D3: the settings window reopens on `Global`, so the value it shows may not
    // be the one in force. Naming the project layer here is what makes an
    // override visible where the failure actually surfaces.
    if settings::scope_of("log.prefix") == Scope::Project {
        parts.push(t("log.prefix.mismatch.project"));
    }
    Some(parts.join(" "))
}

#[cfg(test)]
mod tests {
    use super::*;
    use openidea_plugin::mock::MockHost;

    const LOGBACK: &str = "\
2026-12-05 10:00:00.100 DEBUG 4242 --- [nio-8080-exec-1] c.s.m.m.UserMapper.selectById : ==>  Preparing: SELECT id, username FROM user WHERE id = ?
2026-12-05 10:00:00.105 DEBUG 4242 --- [nio-8080-exec-1] c.s.m.m.UserMapper.selectById : ==> Parameters: 1(Integer)
2026-12-05 10:00:00.110 DEBUG 4242 --- [nio-8080-exec-1] c.s.m.m.UserMapper.selectById : <==      Total: 1
";

    fn options(prefix: &str) -> ParseOptions {
        ParseOptions {
            sql_prefix: prefix.to_string(),
            ..ParseOptions::default()
        }
    }

    #[test]
    fn the_notice_names_the_prefix_in_force_and_the_one_the_log_uses() {
        let host = MockHost::install();
        host.set_locale("zh-CN");
        let notice = prefix_notice(LOGBACK, &options("Preparing2:")).expect("a notice");
        assert!(notice.contains("识别到 3 行疑似 MyBatis 日志"), "{notice}");
        assert!(notice.contains("`Preparing2:`"), "{notice}");
        // The hint names what to type instead, from the marker really seen.
        assert!(notice.contains("`Preparing:`"), "{notice}");
        assert!(notice.contains("设置"), "the hint names the page: {notice}");
    }

    #[test]
    fn english_is_a_whole_sentence_too() {
        let host = MockHost::install();
        host.set_locale("en");
        let notice = prefix_notice(LOGBACK, &options("Preparing2:")).expect("a notice");
        assert!(notice.contains("look like MyBatis log rows"), "{notice}");
        assert!(notice.contains("`Preparing2:`"), "{notice}");
    }

    #[test]
    fn a_matching_prefix_says_nothing() {
        let _host = MockHost::install();
        assert_eq!(prefix_notice(LOGBACK, &options("Preparing:")), None);
        // And text without MyBatis rows says nothing either.
        assert_eq!(
            prefix_notice(
                "2026-12-05 10:00:00.100 INFO 4242 --- [main] c.e.App : up\n",
                &options("X:")
            ),
            None
        );
    }

    #[test]
    fn the_switched_off_lenient_prefix_is_called_out() {
        let host = MockHost::install();
        host.set_locale("zh-CN");
        let opts = ParseOptions {
            mixed_prefix: false,
            ..options("Preparing:")
        };
        let notice = prefix_notice(LOGBACK, &opts).expect("a notice");
        assert!(notice.contains("启用混合前缀"), "{notice}");
    }

    #[test]
    fn a_project_override_is_named_in_the_notice() {
        // D3: this is the line that makes "the page shows Preparing:, the plugin
        // runs Preparing2:" readable at the place the user sees the failure.
        let host = MockHost::install();
        host.set_locale("zh-CN");
        // The host resolves the value (project over global); the file is what
        // tells the plugin *which* layer that was.
        host.set_setting("log.prefix", "\"Preparing2:\"");
        host.add_file(
            ".openidea/settings.toml",
            "plugins = { \"songrenshuo.mybatis-sql-visualizer\" = { \"log.prefix\" = \"Preparing2:\" } }\n",
        );
        let notice = prefix_notice(LOGBACK, &options("Preparing2:")).expect("a notice");
        assert!(notice.contains(".openidea/settings.toml"), "{notice}");
        assert!(notice.contains("覆盖"), "{notice}");
        // Without the project entry the sentence stays out: no claim, no noise.
        host.add_file(".openidea/settings.toml", "");
        let plain = prefix_notice(LOGBACK, &options("Preparing2:")).expect("a notice");
        assert!(!plain.contains(".openidea/settings.toml"), "{plain}");
    }
}
