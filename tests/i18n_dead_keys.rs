//! G4（计划 §4.6.2 守卫差集）：`src/i18n.rs` 的 `TABLE` 里有多少键没人用。
//!
//! ## 为什么要数
//!
//! `TABLE` 是「键 → 英/中两行文案」的一张表，编译期就在包里。一个键没有任何
//! 代码读它，它占着的是三条字符串（键、英文、中文）和读者的注意力——`docs/SDK-REF.md`
//! 早先自陈过「282 键里 212 个是死键」。清理它归 `src/i18n.rs` 的主人（L-E），
//! 本车道能做的是**把数钉住**：多于 [`MAX_DEAD_KEYS`] 就红，逼着加键的人顺手接上
//! 读取点，或者说明它为什么必须在表里。
//!
//! ## 「有人用」的口径
//!
//! 键的字面量 `"键名"` 出现在以下任何一处就不算死：
//!
//! * `src/` 下非 `#[cfg(test)]` 模块（测试里出现不算——测试引用一个死键只是让
//!   测试通过，用户看不到）；
//! * `plugin.toml`（`[[contributes.menus]]`/设置项等清单侧引用）；
//! * `web/**`、`locales/**`、`settings/**`（页面与设置 schema 直接引用的键）。
//!
//! 键被拼出来（`format!("view.logs.status.{name}")`）**不算**读取点：这条守卫只认
//! 字面量，宁可漏报也不要把拼串当证据。
//!
//! 读数（2026-12-19，车道 R-E 清理后）：`TABLE` 861 键 / **2 个死键**；R-E 之前是
//! 840 键 / 29 死（50 条 `view.workbench.*` 文案键进表、27 条 `view.logs.*` 表头 /
//! 设置项键删掉）。`docs/SDK-REF.md` 记的「282 键 212 死」是 2026-12 初的数字，此后
//! 各条车道补了大量键与读取点，表的规模与死键数都变了。
//!
//! 剩下这 2 个是**有理由留着**的，不是漏网：
//!
//! * `capture.agent.config_watchdog` —— `src/commands/capture_poll.rs` 把它写在
//!   `[capture.agent.config_watchdog]` 这种方括号里（Reader 看到的是这条诊断码），
//!   而本守卫只认整条带引号的字面量；`src/i18n.rs` 的
//!   `every_key_literal_that_reaches_a_reader_has_text` 恰好认方括号形式，会要求
//!   它在表里——删了那条守卫就红。
//! * `view.logs.tab.more` —— `web/log-panel.html` 的 `#tabMore` 读 `L.tabMore`，
//!   可宿主侧 `src/views/log_panel/mod.rs` 的 `labels_base()` 一直没下发 `tabMore`
//!   （页面只好回落英文 `All tabs`）。键是对的、接线缺一步；那个文件不归 R-E，
//!   所以键留着、缺口写在 R-E 的报告里，别删掉中文再补回来。

use std::path::{Path, PathBuf};

/// 死键数的上限：当天读数。**只许变小**——加了新键没人用就会红。
const MAX_DEAD_KEYS: usize = 2;

fn repo() -> &'static Path {
    Path::new(env!("CARGO_MANIFEST_DIR"))
}

fn read(path: &Path) -> String {
    std::fs::read_to_string(path).unwrap_or_else(|err| panic!("{}: {err}", path.display()))
}

fn walk(dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.filter_map(Result::ok) {
        let path = entry.path();
        if path.is_dir() {
            walk(&path, out);
        } else {
            out.push(path);
        }
    }
}

/// The source with its trailing `#[cfg(test)] mod …` block cut off.
fn without_tests(text: &str) -> &str {
    let mut search = 0usize;
    while let Some(at) = text[search..].find("#[cfg(test)]") {
        let cut = search + at;
        let rest = &text[cut + "#[cfg(test)]".len()..];
        let next = rest.trim_start();
        if next.starts_with("mod ") || next.starts_with("pub mod ") {
            return &text[..cut];
        }
        if next.starts_with("#[") {
            // Another attribute between `#[cfg(test)]` and `mod`.
            let after_attr = match next.find(']') {
                Some(close) => next[close + 1..].trim_start(),
                None => next,
            };
            if after_attr.starts_with("mod ") || after_attr.starts_with("pub mod ") {
                return &text[..cut];
            }
        }
        search = cut + 1;
    }
    text
}

/// The keys of `pub const TABLE` in `src/i18n.rs`: the **first** string of each
/// tuple — the one right after the `(`.
///
/// A tuple may be written on one line (`("key", "English", "中文"),`) or wrapped
/// (`(\n        "key",\n        "English",\n        "中文",\n    ),`), so the scan
/// looks for `(` followed by optional whitespace and then a string literal; the
/// English and Chinese texts sit behind a comma and are never picked up.
fn table_keys(i18n: &str) -> Vec<String> {
    let start = i18n
        .find("pub const TABLE")
        .expect("src/i18n.rs declares `pub const TABLE`");
    let body = &i18n[start..];
    let end = body.find("\n];").unwrap_or(body.len());
    let body = &body[..end];
    let bytes = body.as_bytes();
    let mut out: Vec<String> = Vec::new();
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i] != b'(' {
            i += 1;
            continue;
        }
        let mut j = i + 1;
        while j < bytes.len() && bytes[j].is_ascii_whitespace() {
            j += 1;
        }
        if bytes.get(j) != Some(&b'"') {
            i += 1;
            continue;
        }
        let value_start = j + 1;
        let Some(close) = body[value_start..].find('"') else {
            i += 1;
            continue;
        };
        out.push(body[value_start..value_start + close].to_string());
        i = value_start + close + 1;
    }
    out.sort();
    out.dedup();
    out
}

/// Every non-test byte that could read a translation key.
fn usage_corpus() -> String {
    let mut out = String::new();
    let mut src = Vec::new();
    walk(&repo().join("src"), &mut src);
    src.sort();
    for path in src {
        if path.ends_with("i18n.rs") {
            continue;
        }
        if path.extension().is_some_and(|ext| ext == "rs") {
            out.push_str(without_tests(&read(&path)));
            out.push('\n');
        }
    }
    out.push_str(&read(&repo().join("plugin.toml")));
    out.push('\n');
    for dir in ["web", "locales", "settings"] {
        let mut files = Vec::new();
        walk(&repo().join(dir), &mut files);
        files.sort();
        for path in files {
            out.push_str(&read(&path));
            out.push('\n');
        }
    }
    out
}

#[test]
fn the_number_of_dead_translation_keys_never_grows() {
    let i18n = read(&repo().join("src/i18n.rs"));
    let keys = table_keys(&i18n);
    let corpus = usage_corpus();
    let dead: Vec<&String> = keys
        .iter()
        .filter(|key| !corpus.contains(&format!("\"{key}\"")))
        .collect();

    eprintln!(
        "G4: TABLE has {} keys, {} are referenced nowhere (limit {})",
        keys.len(),
        dead.len(),
        MAX_DEAD_KEYS
    );
    eprintln!("G4 dead keys: {:?}", dead);

    // A scan that finds nothing at all is a broken scan, not a clean bundle.
    assert!(
        keys.len() > 500,
        "the TABLE scan found only {} keys",
        keys.len()
    );
    assert!(
        dead.len() <= MAX_DEAD_KEYS,
        "{} dead translation keys, up from {MAX_DEAD_KEYS}: a new key was added to \
         `src/i18n.rs` with no reader. Wire it up, or raise MAX_DEAD_KEYS with a reason \
         (cleanup itself belongs to lane L-E, which owns src/i18n.rs).\n{dead:#?}",
        dead.len()
    );
}
