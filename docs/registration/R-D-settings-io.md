# R-D 注册申请（B-49 设置导入 / 导出）

车道 `lane/R-D-settings-io`，工作树 `.worktrees/lane-R-D-settings-io`，基座 `464a5b6`。
本车道独占：`src/commands/settings_io.rs`（新）、`src/commands/mod.rs`（加一行 `pub mod`）、
`src/i18n.rs`（TABLE 追加键）、本文件。`plugin.toml` / `src/lib.rs` / `src/settings.rs` /
`settings/*.json` / `locales/*.json` 一律未改，需要主控在合并时应用下文。

## 1 plugin.toml（两条命令，都不标 hidden）

```toml
# B-49：把本插件的设置导出成一份 JSON（写进 Output），以及反向读一份 JSON 校验后给出
# 「待改清单」。导出的文档形状固定并带版本号：
#   { "version": 1, "plugin": "songrenshuo.mybatis-sql-visualizer", "keys": 143,
#     "settings": { "<key>": <json value>, ... } }
# 全量导出（143 个声明键全写，值取生效值：host::setting(key) 优先，未设置时取
# settings::definitions() 的默认），便于两台机器逐键比对。
# 导入**不写回设置**：平台 settings 接口只有 get / open / open-permissions（wit/views.wit），
# 没有 setter；它只做校验 + 列出「键: 当前值 → 导入值」，由用户在设置页手工改。
# 参数可选：settings-import 无参数时读剪贴板（clipboard.read，已在可选能力里）。
[[contributes.commands]]
id = "settings-export"
title = "Export settings"
category = "MyBatis SQL Visualizer"

[[contributes.commands]]
id = "settings-import"
title = "Import settings"
category = "MyBatis SQL Visualizer"
```

不新增能力：剪贴板读取复用已声明的可选能力 `clipboard.read`（`plugin.toml`
`contributes.capabilities.optional`）。拒绝它时命令给出「授予权限」按钮（`open-permissions`
命令），并提示改用「把 JSON 作为命令参数传入」这条路。

## 2 src/lib.rs（dispatch 两行）

`src/commands/mod.rs` 已由本车道加好 `pub mod settings_io;`（带 `#[allow(dead_code)]`，
因为合并前 crate 内无人调用；合入 dispatch 后可以去掉那行的 `#[allow(dead_code)]`）。

`run_command` 的 `match id` 末尾（`open_preview_in_console` 之后、`_ =>` 之前）加：

```rust
            // Lane R-D (B-49): settings export / import.
            commands::settings_io::ID_EXPORT => commands::settings_io::run_export(ctx, arg),
            commands::settings_io::ID_IMPORT => commands::settings_io::run_import(ctx, arg),
```

## 3 About 页入口（建议）

导出 / 导入是「用户按一次看结果」的命令，最自然的入口是 About 页的动作条，
`plugin.toml` 的 `[[contributes.settings.pages]] id = "about"` 的 `actions` 里追加两条：

```toml
actions = [
    { title = "Clear caches", command = "cache-clear" },
    { title = "Build number", command = "build-info" },
    { title = "Export settings", command = "settings-export" },
    { title = "Import settings", command = "settings-import" },
]
```

两条命令都不标 hidden，所以 `Find Action` 也能直接搜到（导出无参数；导入无参数时读剪贴板，
也可以把 JSON 作为参数传入，如 `{"dialect.default":"Oracle"}`、`@<path>` 或工程内路径）。

## 4 locales 命令标题（en / zh-CN）

`locales/*.json` 的键是清单里的英文 `title` 原文：

| key | en.json | zh-CN.json |
| --- | --- | --- |
| `Export settings` | `Export settings` | `导出设置` |
| `Import settings` | `Import settings` | `导入设置` |

（若用 §3 的 About 页 `actions`，同一对键就是那两个按钮的文案。）

## 5 本车道已合入的 i18n 键（`src/i18n.rs` TABLE，中英齐）

| 键 | 用途 |
| --- | --- |
| `cmd.settings_export.title` | 导出后通知框标题 |
| `cmd.settings_export.done` | 导出后通知框正文：`{keys}` 个键已写入 Output |
| `cmd.settings_import.summary` | Output 首行汇总：`{keys}` `{changes}` `{same}` `{unknown}` `{type}` `{value}` |
| `cmd.settings_import.version` | 文档格式版本与本次支持的不同时的一行说明 |
| `cmd.settings_import.no_write` | **平台边界**：本平台不给插件写设置的接口，本次没有写回任何设置 |
| `cmd.settings_import.next` | 下一步：在 设置 › 插件 › MyBatis SQL Visualizer 手工改，或把清单贴给 AI |
| `cmd.settings_import.change` | 一行待改：`- {key}: {current} → {imported}` |
| `cmd.settings_import.unknown` | 未知键（本版无此设置项） |
| `cmd.settings_import.wrong_type` | 类型不符（对照 `SettingDef.kind`） |
| `cmd.settings_import.bad_value` | Enum 取值不在允许清单内（列出全部允许值） |
| `cmd.settings_import.no_changes` | 导入合法但无差异 |
| `cmd.settings_import.bad_shape` | 文档既不是本插件导出也不是纯 `键 → 值` 对象 |
| `cmd.settings_import.clipboard_denied` | 剪贴板被拒（附 `open-permissions` 按钮）+ 改走参数 |
| `cmd.settings_import.clipboard_empty` | 剪贴板无文本 + 改走参数 |

坏 JSON 复用既有 `cmd.json.invalid`（`common::KEY_JSON_INVALID`），没有新键。

## 6 建议补进 docs/LIMITS.md（本车道无该文件所有权，未改）

`docs/LIMITS.md` 目前**没有**这条，建议主控加一条（编号沿用现有序列）：

> **插件改不了自己的设置**：平台的 `settings` 接口只有 `get` / `open` /
> `open-permissions`（`wit/views.wit`），没有写入 API；`project.write` 写的是工程文件，
> 不是全局设置存储。所以 `settings-import` 只能校验一份 JSON 并输出「键: 当前值 → 导入值」
> 的待改清单，改值必须在 设置 › 插件 › MyBatis SQL Visualizer 的对应页手工进行。

## 7 合并后自检（给主控）

- `cargo fmt --all --check`；
- `cargo test --lib commands::settings_io`（12 例：导出 4 + 导入 8）；
- 合入 dispatch 后 `cargo check --all-targets`，并确认 `settings_io` 的
  `#[allow(dead_code)]` 可以去掉。
