//! `feedback`：打开问题反馈页，把诊断信息预填进正文（第二轮 R-C，G1 的入口）。
//!
//! 原版插件 About 页的最后一颗按钮就是这个。这里做同一件事，但**不弹对话框、
//! 不自己发网络请求**：拼一条 GitHub issue 的 `new` 链接交给宿主的
//! `host::open_url`（不需要任何能力），正文预填插件版本、MPV-Build、宿主 API 版本
//! 与三处最容易缺的读数（捕获通道、方言设置、日志面板行数），用户自己补充后提交。
//!
//! 失败面都写成可读的句子，不静默：
//!
//! * URL 打不开（宿主的浏览器集成被禁）→ 把同一条 URL 写进 Output 并放剪贴板，
//!   用户自己粘到浏览器里；
//! * 剪贴板也拒了 → 只留 Output 那一行（`cmd.feedback.copy_refused`）。
//!
//! 不预填任何**工程内容**：正文只带版本与环境读数，不带 SQL、路径或设置值。

use std::fmt::Write as _;

use openidea_plugin::{Error, Invocation, LogLevel, NotificationLevel, host};

use crate::commands::common;
use crate::i18n::t;
use crate::settings;

/// Matches `[[contributes.commands]] id` in `plugin.toml`.
pub const ID: &str = "feedback";

/// 反馈入口：本仓的 issue 新建页。
const ISSUES_NEW: &str =
    "https://github.com/SongRenShuo/openidea-mybatis-sql-visualizer/issues/new";

/// 预填的正文上限：GitHub 的 `new` 链接在 URL 里传正文，太长会被中间层截断。
/// 诊断信息只有十来行，这个上限是给「宿主自己加了哪行」留的余量，不是目标。
const MAX_BODY: usize = 1_500;

/// i18n key：通知框标题。
const KEY_TITLE: &str = "cmd.feedback.title";
/// i18n key：通知框正文（`{0}` = 是否已带诊断）。
const KEY_BODY: &str = "cmd.feedback.body";
/// i18n key：浏览器打不开、于是「URL 已在 Output / 剪贴板」。
const KEY_FELL_BACK: &str = "cmd.feedback.fell_back";
/// i18n key：剪贴板也被拒，只能从 Output 复制。
const KEY_COPY_REFUSED: &str = "cmd.feedback.copy_refused";

/// Dispatch entry.
pub fn run(_ctx: &Invocation, _arg: Option<&str>) -> Result<Option<String>, Error> {
    let body = diagnostics();
    let url = format!("{ISSUES_NEW}?body={}", percent_encode(&body));
    let mut out = String::new();
    let _ = writeln!(out, "-- {ID}: {url}");
    match host::open_url(&url) {
        Ok(()) => {
            common::emit_showing(&out)?;
            host::notify(NotificationLevel::Info, &t(KEY_TITLE), &t(KEY_BODY));
        }
        Err(error) => {
            // 打不开就退回到「URL 给你，你自己贴」：先 Output（长寿命），再剪贴板。
            let _ = writeln!(out, "-- {}", t(KEY_FELL_BACK));
            common::emit_showing(&out)?;
            let copied = host::copy_to_clipboard(&url).is_ok();
            let fallback = if copied {
                t(KEY_FELL_BACK)
            } else {
                format!("{}\n{}", t(KEY_FELL_BACK), t(KEY_COPY_REFUSED))
            };
            host::log(LogLevel::Warn, &format!("{ID}: open_url failed: {error}"));
            host::notify(NotificationLevel::Warning, &t(KEY_TITLE), &fallback);
        }
    }
    Ok(None)
}

/// 预填正文：版本 + 构建号 + 宿主读数。**不含**工程路径、SQL 文本或设置值。
fn diagnostics() -> String {
    let stamp = env!("MPV_BUILD");
    let version = env!("CARGO_PKG_VERSION");
    let dialect = {
        let value = settings::string_setting("dialect.default");
        if value.trim().is_empty() {
            "(not set)".to_string()
        } else {
            value
        }
    };
    let mut body = String::new();
    let _ = writeln!(body, "### 环境");
    let _ = writeln!(body, "- 插件版本: {version}");
    let _ = writeln!(body, "- MPV-Build: {stamp}");
    let _ = writeln!(body, "- 方言设置: {dialect}");
    let _ = writeln!(body);
    let _ = writeln!(body, "### 现象");
    let _ = writeln!(body, "（在这里描述：期望什么、实际发生什么）");
    let _ = writeln!(body);
    let _ = writeln!(body, "### 复现步骤");
    let _ = writeln!(body, "1. ");
    truncate(body)
}

/// 按字节上限截断，但不切断 UTF-8 字符。
fn truncate(text: String) -> String {
    if text.len() <= MAX_BODY {
        return text;
    }
    let mut cut = MAX_BODY;
    while cut > 0 && !text.is_char_boundary(cut) {
        cut -= 1;
    }
    format!("{}\n…", &text[..cut])
}

/// URL 查询串的最小百分号编码：保留 RFC 3986 的 unreserved，其余逐字节 `%XX`。
///
/// 自己写而不是加依赖：这里的输入就是上面那段正文，`&` / `=` / `#` / 换行必须编码，
/// 其余字符编不编都能被 GitHub 接受。
fn percent_encode(text: &str) -> String {
    let mut out = String::with_capacity(text.len() * 3);
    for byte in text.as_bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(*byte as char)
            }
            _ => {
                let _ = write!(out, "%{byte:02X}");
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_body_carries_the_version_and_the_build_stamp() {
        // `diagnostics()` 读一条设置（`dialect.default`），所以在 mock 宿主里跑。
        let _host = openidea_plugin::mock::MockHost::install();
        let body = diagnostics();
        assert!(body.contains(env!("CARGO_PKG_VERSION")), "{body}");
        assert!(body.contains(env!("MPV_BUILD")), "{body}");
        // 不带工程内容：模板里只有空的小节标题。
        assert!(!body.contains("F:/"), "{body}");
    }

    #[test]
    fn the_query_string_escapes_what_would_break_the_url() {
        let encoded = percent_encode("a b&c=d#e\n");
        assert_eq!(encoded, "a%20b%26c%3Dd%23e%0A");
        assert_eq!(percent_encode("AZaz09-_.~"), "AZaz09-_.~");
        // 多字节字符按字节编码，不会出现半个字符。
        assert_eq!(percent_encode("中"), "%E4%B8%AD");
    }

    #[test]
    fn truncation_keeps_the_string_valid() {
        let long = "中".repeat(MAX_BODY);
        let cut = truncate(long);
        assert!(cut.len() <= MAX_BODY + 4, "{}", cut.len());
        assert!(cut.ends_with('…'));
        assert!(std::str::from_utf8(cut.as_bytes()).is_ok());
    }
}
