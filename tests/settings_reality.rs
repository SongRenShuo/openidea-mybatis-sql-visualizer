//! G1（计划 §4.6.2 守卫差集）：每个设置键要么有人读，要么被写明「还没人读」。
//!
//! ## 守的是什么
//!
//! 一个键写进 `src/settings.rs` 的 `DEFINITIONS`、也画在设置页上，而**没有任何
//! 代码读它**，就是一个假开关：用户改它什么也不会发生。这类键在仓库里没法靠
//! 编译器看见（`DEFINITIONS` 自己就是一个字面量表，键名永远「出现过」），所以
//! 这条守卫按源码字面量扫一遍，把「零读取」的键逼到台面上。
//!
//! 「读取点」的口径写死在这里，免得它随实现漂移：
//!
//! * `src/` 下**非 `#[cfg(test)]` 模块**里的字面量 `"键名"`（测试里出现不算读取）；
//! * `src/settings.rs` 的 `DEFINITIONS` 表**之外**也算（表里那一处是声明，不是读）；
//! * 键名被拼出来（`format!("view.{k}")`）不算——这条守卫只认字面量，宁可漏报
//!   也不要把一个拼串当成读取点。
//!
//! ## 两个方向
//!
//! * **零读取且不在 `PREVIOUSLY_UNNAMED` 里** → 真缺陷。今天有 2 个
//!   （[`UNREAD_UNLISTED`]，见下），所以本车道把它们钉成常量，让「又多一个」
//!   立刻红；清理本体在 `src/settings.rs`（L-E 的地盘），已写进
//!   `docs/registration/L-G-trigger-nav-docs.md` §E。
//! * **在 `PREVIOUSLY_UNNAMED` 里但其实有人读** → 台账过期。今天 24 条
//!   （`listed_but_read`，只打印、不失败）：那 80 条是 W14 车道按当时的读数钉的，
//!   后来别的车道给这些键接上了读取点，台账没跟着减。同样点名 L-E。
//!
//! 数字（2026-12-19 读数）：143 个键 / 58 个零读取 / 台账 80 条 /
//! 其中 2 条零读取未登记（`about.buildNumber`、`dialect.mode`）/ 24 条已有人读。

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

/// 零读取、且不在 `PREVIOUSLY_UNNAMED` 台账里的键——**今天就是这两个**。
///
/// 钉住而不是忽略，是因为 `tests/` 不能改 `src/settings.rs`（那是 L-E 的地盘）：
/// 少了它这条守卫要么红着提交，要么写成空断言。台账（`PREVIOUSLY_UNNAMED`）与本
/// 常量的区别：台账在 `src/settings.rs` 里、是产品侧的声明；这一份是**守卫侧的
/// 差额**，只许变小——某个键哪天有了读取点，本测试会红并要求把它从这里删掉。
const UNREAD_UNLISTED: &[&str] = &["about.buildNumber", "dialect.mode"];

fn repo() -> &'static Path {
    Path::new(env!("CARGO_MANIFEST_DIR"))
}

fn read(path: &Path) -> String {
    std::fs::read_to_string(path).unwrap_or_else(|err| panic!("{}: {err}", path.display()))
}

/// Every `.rs` under `src/`, sorted.
fn src_files() -> Vec<PathBuf> {
    fn walk(dir: &Path, out: &mut Vec<PathBuf>) {
        let entries =
            std::fs::read_dir(dir).unwrap_or_else(|err| panic!("{}: {err}", dir.display()));
        for entry in entries.filter_map(Result::ok) {
            let path = entry.path();
            if path.is_dir() {
                walk(&path, out);
            } else if path.extension().is_some_and(|ext| ext == "rs") {
                out.push(path);
            }
        }
    }
    let mut out = Vec::new();
    walk(&repo().join("src"), &mut out);
    out.sort();
    out
}

/// The source with its `#[cfg(test)] mod …` block cut off.
///
/// A trailing test module is the shape every file here uses; cutting at the
/// attribute (rather than parsing Rust) is what makes "not in a test" a text
/// property this guard can check at all.
fn without_tests(text: &str) -> &str {
    let mut search = 0usize;
    while let Some(at) = text[search..].find("#[cfg(test)]") {
        let cut = search + at;
        // The attribute must be followed by a `mod` (possibly `pub mod`) — a
        // `#[cfg(test)]` on a single fn inside a live module is not a test module.
        let rest = &text[cut + "#[cfg(test)]".len()..];
        let head = rest
            .trim_start()
            .trim_start_matches("#[")
            .split_whitespace()
            .next()
            .unwrap_or("");
        if head.starts_with("allow") || head.starts_with("expect") {
            search = cut + 1;
            continue;
        }
        let next = rest.trim_start();
        if next.starts_with("mod ") || next.starts_with("pub mod ") || next.starts_with("#[") {
            return &text[..cut];
        }
        search = cut + 1;
    }
    text
}

/// The `key: "…"` strings of `pub static DEFINITIONS`.
fn definition_keys(settings: &str) -> Vec<String> {
    let live = without_tests(settings);
    let start = live
        .find("pub static DEFINITIONS")
        .expect("src/settings.rs declares `pub static DEFINITIONS`");
    let end = live[start..]
        .find("\n];")
        .map(|at| start + at)
        .expect("the DEFINITIONS array is closed");
    let body = &live[start..end];
    let mut out = Vec::new();
    for line in body.lines() {
        let line = line.trim();
        let Some(rest) = line.strip_prefix("key:") else {
            continue;
        };
        let rest = rest.trim();
        let Some(literal) = rest.strip_prefix('"') else {
            continue;
        };
        if let Some(close) = literal.find('"') {
            out.push(literal[..close].to_string());
        }
    }
    out
}

/// The `PREVIOUSLY_UNNAMED` ledger, as `src/settings.rs` states it.
fn previously_unnamed(settings: &str) -> BTreeSet<String> {
    let start = settings
        .find("const PREVIOUSLY_UNNAMED")
        .expect("src/settings.rs keeps the PREVIOUSLY_UNNAMED ledger");
    let body = &settings[start..];
    let end = body.find("\n    ];").unwrap_or(body.len());
    let mut out = BTreeSet::new();
    for line in body[..end].lines() {
        let line = line.trim();
        if !line.starts_with('"') {
            continue;
        }
        if let Some(close) = line[1..].find('"') {
            out.insert(line[1..1 + close].to_string());
        }
    }
    out
}

/// Every non-test byte of `src/` that could read a key, minus the declaration
/// table itself.
fn read_sites() -> String {
    let mut out = String::new();
    for path in src_files() {
        let text = read(&path);
        let live = without_tests(&text);
        if path.ends_with("settings.rs") {
            // The `DEFINITIONS` table is the declaration, not a read: cut it so
            // every remaining literal in settings.rs is a real accessor.
            match live.find("pub static DEFINITIONS") {
                Some(start) => {
                    let end = live[start..]
                        .find("\n];")
                        .map(|at| start + at + 3)
                        .unwrap_or(live.len());
                    out.push_str(&live[..start]);
                    out.push_str(&live[end..]);
                }
                None => out.push_str(live),
            }
            continue;
        }
        out.push_str(live);
        out.push('\n');
    }
    out
}

/// The keys nothing reads, in `DEFINITIONS` order.
fn unread_keys() -> Vec<String> {
    let settings = read(&repo().join("src/settings.rs"));
    let corpus = read_sites();
    definition_keys(&settings)
        .into_iter()
        .filter(|key| !corpus.contains(&format!("\"{key}\"")))
        .collect()
}

#[test]
fn every_setting_is_read_somewhere_or_written_down_as_unread() {
    let settings = read(&repo().join("src/settings.rs"));
    let listed = previously_unnamed(&settings);
    let unread = unread_keys();

    let mut undeclared: Vec<String> = Vec::new();
    for key in &unread {
        if listed.contains(key) || UNREAD_UNLISTED.contains(&key.as_str()) {
            continue;
        }
        undeclared.push(key.clone());
    }
    assert!(
        undeclared.is_empty(),
        "these settings have no read site in `src/` and are in neither \
         `PREVIOUSLY_UNNAMED` nor UNREAD_UNLISTED: {undeclared:?}\n\
         A setting nobody reads is a switch that does nothing — give it a reader, or \
         declare it in PREVIOUSLY_UNNAMED (src/settings.rs, lane L-E)."
    );

    // The pinned difference may only shrink: once a key gets a reader, drop it
    // here instead of letting the pin rot.
    let stale: Vec<&str> = UNREAD_UNLISTED
        .iter()
        .copied()
        .filter(|key| !unread.iter().any(|known| known == key))
        .collect();
    assert!(
        stale.is_empty(),
        "these keys now have a read site — remove them from UNREAD_UNLISTED: {stale:?}"
    );
}

/// The two numbers the G1 report quotes. Printed on purpose; asserts nothing
/// about the ledger's staleness because fixing that is `src/settings.rs`'s job
/// (lane L-E) — see `docs/registration/L-G-trigger-nav-docs.md` §E.
#[test]
fn the_unread_settings_and_the_ledger_are_counted_out_loud() {
    let settings = read(&repo().join("src/settings.rs"));
    let keys = definition_keys(&settings);
    let listed = previously_unnamed(&settings);
    let unread = unread_keys();
    let unread_set: BTreeSet<&String> = unread.iter().collect();
    let ledger_but_read: Vec<&String> = listed
        .iter()
        .filter(|key| !unread_set.contains(key))
        .collect();
    let unread_unlisted: Vec<&String> =
        unread.iter().filter(|key| !listed.contains(*key)).collect();

    eprintln!(
        "G1: {} settings, {} with no read site, ledger {} entries, \
         {} unread-and-unlisted ({:?}), {} ledger entries that are read after all ({:?})",
        keys.len(),
        unread.len(),
        listed.len(),
        unread_unlisted.len(),
        unread_unlisted,
        ledger_but_read.len(),
        ledger_but_read
    );

    // Sanity floors, so a broken scan cannot report "0 unread" and pass quietly.
    assert!(
        keys.len() >= 140,
        "the DEFINITIONS scan found {} keys",
        keys.len()
    );
    // The ledger held 80 entries when L-G wrote this guard; lane L-E then gave
    // four of them real read sites (`log.timestampEnabled`, `log.timestampFormat`,
    // `log.timestampSource`, `log.showMethodName`) and moved them out of
    // `PREVIOUSLY_UNNAMED`, so today's reading is 76. The floor only has to
    // catch a broken scan reporting an empty ledger, not pin the count.
    assert!(
        listed.len() >= 70,
        "the ledger scan found {} entries",
        listed.len()
    );
    assert!(
        !unread.is_empty(),
        "the read-site scan found a read for every key"
    );
}
