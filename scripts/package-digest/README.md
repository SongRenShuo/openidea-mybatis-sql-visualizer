# package-digest

算市场索引条目里 `digest` 该填的那个值：**解包内容的 blake3**，不是 `.oiplugin` 的 sha256。

## 为什么有这个目录

2026-12-08 真机发现：已发行的 `2026.12.7` 被宿主移出安装目录，日志每 60 秒一条
`failed: the download does not match the marketplace's entry`。根因是 `market/index.json` 的
`digest` 填成了压缩包的 sha256，而宿主比对的是 `package_digest`（解包内容摘要）：

- 比对处：`crates/ide-host/src/plugins/market.rs` 的 `verify_market_package`
- 定义处：`crates/ide-extension/src/package.rs:44-48` + `ledger.rs:513-525`
- 字段语义：`package.rs:343` 的注释就是「[`package_digest`] of its contents」

## 口径（照着上游实现抄的）

```
相对路径按 "/" 分隔、字典序排序去重；
每条依次喂  path + 0x00 + 文件字节 + 0x00  给 blake3。
```

**参与哈希的 `files` 不是「解包目录里有什么」**，而是宿主 `package_files_in` → `prepare(pkg)`
算出来的**声明集**（`crates/ide-host/src/plugins/mod.rs:3051`）：`plugin.toml`、它 `descriptions`
引用的文档、`wasm`、`icon` / `icon-dark`，以及 `[[contributes.*]]` 里引用到的路径。
所以：

- `SIGNATURE.json` 不参与（它签的就是这个 digest，否则自指）；
- 打包时顺手放进去、但清单**没有声明**的 `README.md` / `NOTICE` / `LICENSE` 也不参与。

本工具**从 `plugin.toml` 推出**声明集，不硬编码文件名：

1. 取清单里所有基本字符串字面量（跳过多行字符串块与注释），留下在解包目录里真能落地的：
   文件算一个声明文件，目录算整个目录；
2. 声明文件所在目录整目录计入（宿主会把同目录的资源一起声明，所以 `web/.gitkeep`
   这类没人单独引用的文件也在集合里），**包根除外**——`README.md` / `NOTICE` / `LICENSE`
   正落在这一层，于是自然被排除；
3. 再补两类宿主派生出来的家族：`description-file` 的多语言兄弟（`description.zh-CN.md`，
   `plugin_docs` → `discover_localized_markdown`）与 `locales/<tag>.json` 语言包
   （`read_locale_catalogs`）；
4. 并入 `plugin.toml`，去掉 `SIGNATURE.json`。

跑完把「目录里有、但没进集合」的文件打到 stderr；将来包里多出别的未声明文件，这行会提醒。

## 自检（钉死的读数）

| 输入 | 期望 |
| --- | --- |
| 解包 `2026.12.7` 发行包 | `029ce142aa2318c7df6e4980fdea081a51a95c27426824bcd5b61e6bbf510405` |
| 同上，但把 `README.md` 也算进去（反面用例） | `99eb1314d210331dc7ffde17369a3251b33a909ded169ad2bce47d35e04303` |

第二个值就是 2026-12-08 第一版工具（整目录遍历）算出来的，被宿主拒收——留在这里当反例。
别再用「随便拿一个官方包」当自检：包里不带 README 的那种会碰巧一致。

口径不是只对自家包成立的。拿三个别家已上市的包对官方索引里的 `digest`，全部逐字相同：

| 包 | 本工具输出 | 官方索引条目 |
| --- | --- | --- |
| `felix.mybatis-transql-0.2.1` | `955386e946e0cc82c85c88f7be32866da9639ac3bb2354ac28abe56b531c2a93` | 同值 |
| `nc.jslt-0.1.6` | `516e5dd0a0e25eb7565dc6f7139534338a06c06be18cd06ff3237d2708c8b20d` | 同值 |
| `ruyimg.mybatis-pro-0.6.1` | `e713abf942382493035c6ebe62209c9720990df8a65758b5ad98c9afa51e429e` | 同值 |

（这三个包里同样带着 `README.md` / `LICENSE` / `NOTICE`，被正确排除。）

## 用法

```sh
# 1) 解包（.oiplugin 是 zip）
python -c "import zipfile,sys;zipfile.ZipFile(sys.argv[1]).extractall(sys.argv[2])" \
  pkg.oiplugin "$LOCALAPPDATA/Temp/unpacked"

# 2) 算
cargo run --release --offline --manifest-path scripts/package-digest/Cargo.toml -- \
  "$LOCALAPPDATA/Temp/unpacked"
```

输出 64 位十六进制，直接填进 `market/index.json` 的 `digest`（以及
`market/official-pr/registry-entry.json` 的同名字段）。
