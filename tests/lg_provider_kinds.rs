//! 对账：注册片段里的 provider `kinds` 与 Live Template（计划 W3-2 / W3-3 的
//! A-30 / A-12 / A-13）。
//!
//! `completion` 与 `folding` 两个 kind 的实现在 `src/providers/`，`plugin.toml`
//! 的 `kinds` 声明在 `docs/registration/L-G-trigger-nav-docs.md` §C。这个测试拿
//! 注册文件当清单，查三件事：
//!
//! * 每个声明的 kind 都在 SDK 的 provider kind 词表里 —— 拼错的 kind 宿主既不
//!   报错也不调用，症状是「功能没反应」，最难查；
//! * 每个 kind 在 `src/providers/` 里都有一个实现了它的函数（表见 [`KIND_IMPL`]）；
//! * `[[contributes.snippets]]` 的 `path` 在包里真的存在，JSON 能解析，每条都有
//!   `prefix` 与 `body`，且 body 里的占位符是 SDK 认的形态（`$1` / `${1:…}` / `$0`）。

use std::collections::BTreeSet;
use std::path::Path;

fn repo() -> &'static Path {
    Path::new(env!("CARGO_MANIFEST_DIR"))
}

fn read(path: &Path) -> String {
    std::fs::read_to_string(path).unwrap_or_else(|err| panic!("{}: {err}", path.display()))
}

/// The provider kinds the host knows (`plugins/README.md:2016` 的 kinds 列表与
/// 该节的大表）。只有这些值会被宿主调用。
const SDK_KINDS: &[&str] = &[
    "code-actions",
    "code-lenses",
    "colors",
    "completion",
    "definition",
    "diagnostics",
    "document-links",
    "document-symbols",
    "folding",
    "gutter-actions",
    "hover",
    "hover-actions",
    "implementation",
    "inlay-hints",
    "injections",
    "inline-completion",
    "line-markers",
    "rename",
    "selection-ranges",
    "semantic-tokens",
    "type-definition",
];

/// kind → (实现文件, 该文件里能证明「实现了这个 kind」的字面量)。
///
/// 只登记本车道声明的两个；别的 kind 的声明在 `plugin.toml` 里，不在本文件读的
/// 注册片段里，所以不会出现在这里。
const KIND_IMPL: &[(&str, &str, &str)] = &[
    (
        "completion",
        "src/providers/completion.rs",
        "pub fn completion_in",
    ),
    ("folding", "src/providers/folding.rs", "pub fn fold_ranges"),
];

/// The fenced ```toml blocks of the registration file.
fn toml_blocks() -> Vec<String> {
    let text = read(&repo().join("docs/registration/L-G-trigger-nav-docs.md"));
    let mut out = Vec::new();
    let mut current: Option<String> = None;
    for line in text.lines() {
        let trimmed = line.trim_start();
        match &mut current {
            Some(block) => {
                if trimmed.starts_with("```") {
                    out.push(std::mem::take(block));
                    current = None;
                } else {
                    block.push_str(line);
                    block.push('\n');
                }
            }
            None => {
                if trimmed == "```toml" {
                    current = Some(String::new());
                }
            }
        }
    }
    assert!(current.is_none(), "a ```toml block is never closed");
    out
}

/// `(section, key, raw value)` for every `key = value` line of every block,
/// together with the `[[section]]` it sits under.
fn key_values() -> Vec<(String, String, String)> {
    let mut out = Vec::new();
    let mut section = String::new();
    for block in toml_blocks() {
        for raw in block.lines() {
            let line = raw.trim();
            if line.starts_with("[[") {
                section = line
                    .trim_start_matches("[[")
                    .trim_end_matches("]]")
                    .trim()
                    .to_string();
                continue;
            }
            if let Some((name, value)) = line.split_once('=') {
                out.push((
                    section.clone(),
                    name.trim().to_string(),
                    value.trim().to_string(),
                ));
            }
        }
    }
    out
}

/// The string elements of a `["a", "b"]` value.
fn string_array(value: &str) -> Vec<String> {
    let value = value.trim().trim_start_matches('[').trim_end_matches(']');
    value
        .split(',')
        .map(|part| part.trim().trim_matches('"').to_string())
        .filter(|part| !part.is_empty())
        .collect()
}

/// Every provider kind the registration declares.
fn declared_kinds() -> BTreeSet<String> {
    let mut out = BTreeSet::new();
    for (section, key, value) in key_values() {
        if section == "contributes.providers" && key == "kinds" {
            out.extend(string_array(&value));
        }
    }
    out
}

#[test]
fn every_declared_provider_kind_is_known_to_the_host_and_implemented() {
    let kinds = declared_kinds();
    assert!(
        !kinds.is_empty(),
        "the registration declares no provider kind — §C lost its blocks"
    );
    for kind in &kinds {
        assert!(
            SDK_KINDS.contains(&kind.as_str()),
            "`{kind}` is not a provider kind the host calls: {SDK_KINDS:?}"
        );
        let (_, file, marker) = KIND_IMPL
            .iter()
            .find(|(known, _, _)| known == kind)
            .unwrap_or_else(|| {
                panic!("`{kind}` is declared but has no implementation registered in KIND_IMPL")
            });
        let text = read(&repo().join(file));
        assert!(
            text.contains(marker),
            "{file} no longer contains `{marker}` — the `{kind}` kind lost its implementation"
        );
    }
    // The two this lane adds must both be there: a merge that drops one of the
    // blocks leaves the other silently working, which is worse than a failure.
    for expected in ["completion", "folding"] {
        assert!(
            kinds.contains(expected),
            "the registration no longer declares the `{expected}` kind: {kinds:?}"
        );
    }
}

#[test]
fn the_snippet_file_exists_and_its_placeholders_are_the_sdk_shape() {
    let snippets: Vec<String> = key_values()
        .into_iter()
        .filter(|(section, key, _)| section == "contributes.snippets" && key == "path")
        .map(|(_, _, value)| value.trim().trim_matches('"').to_string())
        .collect();
    assert!(
        !snippets.is_empty(),
        "the registration declares no `[[contributes.snippets]]` block"
    );
    for path in &snippets {
        let full = repo().join(path);
        assert!(
            full.is_file(),
            "the snippet file the manifest names is not in the package: {path}"
        );
        let body = read(&full);
        let parsed: serde_json::Value =
            serde_json::from_str(&body).unwrap_or_else(|err| panic!("{path}: not JSON: {err}"));
        let entries = parsed
            .as_object()
            .unwrap_or_else(|| panic!("{path}: the top level must be an object of named entries"));
        assert!(!entries.is_empty(), "{path}: no snippets");
        let mut prefixes: Vec<String> = Vec::new();
        for (name, entry) in entries {
            let entry = entry
                .as_object()
                .unwrap_or_else(|| panic!("{path}: `{name}` is not an object"));
            for key in ["prefix", "body"] {
                assert!(entry.contains_key(key), "{path}: `{name}` has no `{key}`");
            }
            let prefix = entry["prefix"].clone();
            let prefix: Vec<String> = match prefix {
                serde_json::Value::String(text) => vec![text],
                serde_json::Value::Array(items) => items
                    .into_iter()
                    .map(|item| {
                        item.as_str()
                            .unwrap_or_else(|| panic!("{path}: `{name}`.prefix is not all strings"))
                            .to_string()
                    })
                    .collect(),
                other => panic!("{path}: `{name}`.prefix is {other}"),
            };
            assert!(
                !prefix.is_empty(),
                "{path}: `{name}` has an empty prefix list"
            );
            prefixes.extend(prefix);
            let body = match entry["body"].clone() {
                serde_json::Value::String(text) => text,
                serde_json::Value::Array(lines) => lines
                    .into_iter()
                    .map(|line| {
                        line.as_str()
                            .unwrap_or_else(|| panic!("{path}: `{name}`.body is not all strings"))
                            .to_string()
                    })
                    .collect::<Vec<_>>()
                    .join("\n"),
                other => panic!("{path}: `{name}`.body is {other}"),
            };
            assert!(
                !body.trim().is_empty(),
                "{path}: `{name}` has an empty body"
            );
            // The SDK's placeholders: `$1`, `${1:default}` and the final `$0`.
            // A `$SELECTION$`-style macro is NOT one of them and would be
            // inserted literally.
            for (at, _) in body.match_indices('$') {
                let rest = &body[at + 1..];
                let ok = rest.starts_with('0')
                    || rest
                        .chars()
                        .next()
                        .is_some_and(|c| c.is_ascii_digit() || c == '{');
                assert!(
                    ok,
                    "{path}: `{name}`.body has a `$` that is not a numbered placeholder: {:?}",
                    &body[at..(at + 12).min(body.len())]
                );
            }
        }
        for expected in ["cd", "co"] {
            assert!(
                prefixes.contains(&expected.to_string()),
                "{path}: the `{expected}` snippet is gone: {prefixes:?}"
            );
        }
    }
}
