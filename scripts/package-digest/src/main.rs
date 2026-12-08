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
//! 本工具按「声明集」的等价规则实现：遍历解包目录，跳过那四个未声明/自指的文件，其余全部计入，
//! 并把跳过的文件打到 stderr 上——将来包里多出别的未声明文件时，这行会提醒你口径可能又漂了。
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
//! 同上但把 README.md 算进去 → 会得到 99eb1314d210331dc7ffde17369a3251b33a909ded169ad49b2ce47d35e04303（反面用例）
//! ```

use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};

/// `SIGNATURE.json` 是签名产物，签的正是这个 digest，不能进哈希。
const SIGNATURE: &str = "SIGNATURE.json";
/// `package_digest` 显式并入清单文件（`package.rs:46`）。
const MANIFEST: &str = "plugin.toml";
/// 打包时顺带放进去、但清单没有声明的文件：宿主按声明集算，它们不参与。
/// （2026-12-08 实测：把这三个算进去得到 `99eb1314…`，而宿主接受的是 `029ce142…`。）
const UNDECLARED: [&str; 3] = ["README.md", "NOTICE", "LICENSE"];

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

fn digest(root: &Path) -> std::io::Result<String> {
    let mut files: Vec<PathBuf> = Vec::new();
    walk(root, Path::new(""), &mut files);
    let skipped: Vec<String> = files
        .iter()
        .map(|f| hashed_path(f))
        .filter(|p| p == SIGNATURE || UNDECLARED.contains(&p.as_str()))
        .collect();
    if !skipped.is_empty() {
        eprintln!(
            "skipped (not part of the declared set): {}",
            skipped.join(", ")
        );
    }
    files.retain(|f| {
        let p = hashed_path(f);
        p != SIGNATURE && !UNDECLARED.contains(&p.as_str())
    });
    if !files.iter().any(|f| hashed_path(f) == MANIFEST) {
        files.push(PathBuf::from(MANIFEST));
    }
    files.sort_by_key(|p| hashed_path(p));
    files.dedup_by_key(|p| hashed_path(p));

    let mut hasher = blake3::Hasher::new();
    let mut buf = vec![0u8; 64 * 1024];
    for rel in &files {
        hasher.update(hashed_path(rel).as_bytes());
        hasher.update(&[0]);
        let mut file = fs::File::open(root.join(rel))?;
        loop {
            let n = file.read(&mut buf)?;
            if n == 0 {
                break;
            }
            hasher.update(&buf[..n]);
        }
        hasher.update(&[0]);
    }
    Ok(hasher.finalize().to_hex().to_string())
}

fn main() {
    let mut args = std::env::args().skip(1);
    let Some(dir) = args.next() else {
        eprintln!("usage: package-digest <unpacked-package-dir>");
        std::process::exit(2);
    };
    if !Path::new(&dir).join(MANIFEST).is_file() {
        eprintln!("package-digest: {dir} has no {MANIFEST} — unzip the .oiplugin first");
        std::process::exit(2);
    }
    match digest(Path::new(&dir)) {
        Ok(hex) => println!("{hex}"),
        Err(e) => {
            eprintln!("package-digest: {e}");
            std::process::exit(1);
        }
    }
}
