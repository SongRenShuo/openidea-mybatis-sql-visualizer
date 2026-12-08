//! 复算 OpenIDEA 的 `package_digest`，也就是市场索引条目里 `digest` 该填的那个值。
//!
//! 为什么需要它：索引的 `digest` **不是** `.oiplugin` 压缩包的 sha256，而是解包内容的摘要。
//! 口径见上游 `crates/ide-extension/src/package.rs:44-48`（`package_digest` =
//! `package_hash(dir, files ∪ plugin.toml)`）与 `ledger.rs:513-525`（`package_hash`）：
//!
//! ```text
//! 相对路径按 "/" 分隔、字典序排序去重；
//! 每条依次喂  path + 0x00 + 文件字节 + 0x00  给 blake3；
//! ```
//!
//! **`files` 不是「解包目录里有什么」**，而是宿主 `package_files_in` → `prepare(pkg)` 算出来的
//! **声明集**（`crates/ide-host/src/plugins/mod.rs:3051`）：`plugin.toml`、它的 `descriptions`
//! 引用的文档、`wasm`、`icon` / `icon-dark`，以及 `[[contributes.*]]` 里引用到的路径。
//! 打包时顺手放进去、但清单没声明的文件（`README.md` / `NOTICE` / `LICENSE`）**不参与**；
//! `SIGNATURE.json` 也不参与（它签的就是这个 digest，否则自指）。
//!
//! 本工具从 `plugin.toml` **推出**声明集，不再硬编码几个文件名：
//!
//! 1. 取清单里所有基本字符串字面量（跳过 `"""` / `'''` 块与注释），留下在解包目录里
//!    真能落地的那些——文件算一个声明文件，目录算「整个目录」；
//! 2. 声明文件所在的目录整目录计入（宿主为 web 页面/设置页把同目录的资源一起声明，
//!    所以 `web/.gitkeep` 这类没人单独引用的文件也在集合里），包根除外——
//!    `README.md` / `NOTICE` / `LICENSE` 就落在这一层，于是自然被排除；
//! 3. 并入 `plugin.toml`，去掉 `SIGNATURE.json`。
//!
//! 跑完会把「目录里有、但没进集合」的文件打到 stderr 上——将来包里多出别的未声明文件，
//! 这一行会提醒你口径可能又漂了。
//!
//! 填错的表现（2026-12-08 实测）：宿主每 60 秒重试一次安装，日志里
//! `failed: the download does not match the marketplace's entry`，装过的插件还会被移出安装目录。
//!
//! 用法：
//! ```text
//! # 1) 解包（.oiplugin 是 zip）
//! python -c "import zipfile,sys;zipfile.ZipFile(sys.argv[1]).extractall(sys.argv[2])" pkg.oiplugin /tmp/unpacked
//! # 2) 算内容摘要
//! cargo run --release --offline --manifest-path scripts/package-digest/Cargo.toml -- /tmp/unpacked
//! ```
//!
//! 自检（钉死的两个读数，别再拿「随便一个官方包」当自检——不带 README 的包会碰巧一致）：
//!
//! ```text
//! 解包 2026.12.7 的发行包 → 必须是 029ce142aa2318c7df6e4980fdea081a51a95c27426824bcd5b61e6bbf510405
//! 同上但把 README.md 也算进去 → 会得到 99eb1314d210331dc7ffde17369a3251b33a909ded169ad2bce47d35e04303（反面用例）
//! ```

use std::collections::BTreeSet;
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};

/// `SIGNATURE.json` 是签名产物，签的正是这个 digest，不能进哈希。
const SIGNATURE: &str = "SIGNATURE.json";
/// `package_digest` 显式并入清单文件（`package.rs:46`）。
const MANIFEST: &str = "plugin.toml";

fn walk(root: &Path, rel: &Path, out: &mut Vec<PathBuf>) {
    let Ok(entries) = fs::read_dir(root.join(rel)) else {
        return;
    };
    for entry in entries.flatten() {
        let child = rel.join(entry.file_name());
        let path = root.join(&child);
        if path.is_dir() {
            walk(root, &child, out);
        } else if path.is_file() {
            out.push(child);
        }
    }
}

/// `/` 分隔的相对路径，Windows 上也一样（`ledger.rs:529-531` 的 `hashed_path`）。
fn hashed_path(rel: &Path) -> String {
    rel.components()
        .map(|c| c.as_os_str().to_string_lossy())
        .collect::<Vec<_>>()
        .join("/")
}

/// `plugin.toml` 里的基本字符串字面量：跳过注释、跳过多行字符串块（`"""` / `'''`）。
fn manifest_strings(text: &str) -> Vec<String> {
    let bytes = text.as_bytes();
    let mut out = Vec::new();
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'#' => {
                while i < bytes.len() && bytes[i] != b'\n' {
                    i += 1;
                }
            }
            b'"' | 39 => {
                let quote = bytes[i];
                let triple = i + 2 < bytes.len() && bytes[i + 1] == quote && bytes[i + 2] == quote;
                if triple {
                    i += 3;
                    while i + 2 < bytes.len()
                        && !(bytes[i] == quote && bytes[i + 1] == quote && bytes[i + 2] == quote)
                    {
                        i += 1;
                    }
                    i += 3;
                    continue;
                }
                i += 1;
                let start = i;
                let mut value = String::new();
                while i < bytes.len() && bytes[i] != quote {
                    if bytes[i] == 92 && i + 1 < bytes.len() {
                        i += 1;
                    }
                    value.push(bytes[i] as char);
                    i += 1;
                }
                let _ = start;
                i += 1;
                out.push(value);
            }
            _ => i += 1,
        }
    }
    out
}

/// 清单声明的文件集：清单里能落地的路径 + 它们所在目录的整目录 + `plugin.toml`。
fn declared_set(root: &Path, files: &[PathBuf]) -> BTreeSet<String> {
    let text = fs::read_to_string(root.join(MANIFEST)).unwrap_or_default();
    let mut dirs: BTreeSet<String> = BTreeSet::new();
    let mut exact: BTreeSet<String> = BTreeSet::new();

    for raw in manifest_strings(&text) {
        let candidate = raw.trim().replace(char::from(92), "/");
        if candidate.is_empty()
            || candidate.starts_with('/')
            || candidate.starts_with('@')
            || candidate.contains("://")
            || candidate.contains(char::is_whitespace)
            || candidate.split('/').any(|p| p.is_empty() || p == "." || p == "..")
        {
            continue;
        }
        let path = root.join(&candidate);
        if path.is_file() {
            exact.insert(candidate);
        } else if path.is_dir() {
            dirs.insert(candidate.trim_end_matches('/').to_owned());
        }
    }

    // 声明文件所在目录整目录计入；包根除外（README/NOTICE/LICENSE 就落在那）。
    for name in &exact {
        if let Some((parent, _)) = name.rsplit_once('/') {
            dirs.insert(parent.to_owned());
        }
    }
    // `locales/` 是约定目录：语言包按目录整体读取（plugin_docs → read_locale_catalogs）。
    if root.join("locales").is_dir() {
        dirs.insert("locales".to_owned());
    }

    // 宿主还会派生出两类文件：`description-file` 的多语言兄弟（`description.zh-CN.md`，
    // plugin_docs → discover_localized_markdown）与 `locales/<tag>.json` 语言包
    // （plugin_docs → read_locale_catalogs）。它们没人以路径形式写进清单，得按家族认。
    let mut families: Vec<(String, String, String)> = Vec::new();
    for name in &exact {
        let (dir, file) = match name.rsplit_once('/') {
            Some((d, f)) => (format!("{d}/"), f.to_owned()),
            None => (String::new(), name.clone()),
        };
        if let Some((stem, ext)) = file.rsplit_once('.') {
            if !stem.is_empty() && !ext.is_empty() {
                families.push((dir, stem.to_owned(), ext.to_owned()));
            }
        }
    }

    let mut set = exact;
    for file in files {
        let name = hashed_path(file);
        if name == SIGNATURE || name == MANIFEST {
            continue;
        }
        let in_dir = dirs.iter().any(|d| name.starts_with(&format!("{d}/")));
        let in_family = families.iter().any(|(dir, stem, ext)| {
            let (d, f) = match name.rsplit_once('/') {
                Some((d, f)) => (format!("{d}/"), f),
                None => (String::new(), name.as_str()),
            };
            d == *dir && f.starts_with(&format!("{stem}.")) && f.ends_with(&format!(".{ext}"))
        });
        if in_dir || in_family {
            set.insert(name);
        }
    }
    set.insert(MANIFEST.to_owned());
    set
}

fn digest(root: &Path, files: &[PathBuf], set: &BTreeSet<String>) -> std::io::Result<String> {
    let ignored: Vec<String> = files
        .iter()
        .map(|f| hashed_path(f))
        .filter(|p| p != SIGNATURE && !set.contains(p))
        .collect();
    if !ignored.is_empty() {
        eprintln!("ignored (not declared by {MANIFEST}): {}", ignored.join(", "));
    }

    let mut hasher = blake3::Hasher::new();
    let mut buf = vec![0u8; 64 * 1024];
    for name in set {
        hasher.update(name.as_bytes());
        hasher.update(&[0]);
        let mut file = fs::File::open(root.join(name))?;
        loop {
            let n = file.read(&mut buf)?;
            if n == 0 {
                break;
            }
            hasher.update(&buf[..n]);
        }
        hasher.update(&[0]);
    }
    eprintln!("declared: {} files", set.len());
    Ok(hasher.finalize().to_hex().to_string())
}

fn main() {
    let mut args = std::env::args().skip(1);
    let Some(dir) = args.next() else {
        eprintln!("usage: package-digest <unpacked-package-dir>");
        std::process::exit(2);
    };
    let root = Path::new(&dir);
    if !root.join(MANIFEST).is_file() {
        eprintln!("package-digest: {dir} has no {MANIFEST} — unzip the .oiplugin first");
        std::process::exit(2);
    }
    let mut files: Vec<PathBuf> = Vec::new();
    walk(root, Path::new(""), &mut files);
    let set = declared_set(root, &files);
    match digest(root, &files, &set) {
        Ok(hex) => println!("{hex}"),
        Err(e) => {
            eprintln!("package-digest: {e}");
            std::process::exit(1);
        }
    }
}
