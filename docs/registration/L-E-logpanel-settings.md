# L-E 注册片段：日志面板 + 设置（T-gap-alignment 车道 L-E）

分支 `lane/L-E-logpanel-settings`，工作树 `.worktrees/lane-L-E-logpanel-settings`。
本车道独占：`web/log-panel.html`、`src/views/log_panel/**`、`src/settings.rs`、
`settings/*.json`、`src/i18n.rs`、`locales/*.json`、`src/commands/render_log.rs`。

`plugin.toml` / `src/lib.rs` / `Cargo.*` **未改**，也**不需要**改（没有新命令、视图、
provider、MCP 工具、能力）。下文「需要主控 / 别的车道做的」逐条列出。

## 1 本车道已合入的 i18n 键（`src/i18n.rs` TABLE，中英齐）

E-11（复制 SQL 按显示模式）：

| 键 | en | zh-CN |
| --- | --- | --- |
| `view.logs.menu.copy_sql_mode` | Copy SQL (by display mode) | 复制 SQL（按显示模式） |
| `view.logs.copy_mode.single` | Single line | 单行 |
| `view.logs.copy_mode.keyword_wrap` | Keyword wrap | 关键字换行 |
| `view.logs.copy_mode.formatted` | Formatted | 格式化 |

E-13（历史右键四项 + 比较窗格）：

| 键 | en | zh-CN |
| --- | --- | --- |
| `view.logs.tab.history.copy_time` | Copy timestamp | 复制时间戳 |
| `view.logs.tab.history.compare` | Compare with the previewed row | 与预览行比较 |
| `view.logs.tab.history.export` | Export this history… | 导出这份历史… |
| `view.logs.tab.history.focus_template` | Focus by template | 按模板聚焦 |
| `view.logs.tab.history.compare_same` | same structure | 结构相同 |
| `view.logs.tab.history.compare_diff` | different structure | 结构不同 |
| `view.logs.tab.history.focus_chip` | template focus: {template} | 模板聚焦：{template} |
| `view.logs.tab.history.export_empty` | nothing to export | 没有可导出的语句 |

E-16（诊断原因段，14 键）：`view.logs.diag.attach_zero` /
`attach_no_weave` / `attach_skipped_version` / `attach_failed` /
`attach_catch_all_killed` / `attach_interface` / `attach_unregistered` /
`blind` / `nest_stale` / `assemble_failed` / `suppressed` 与三个下一步
`view.logs.diag.hint.gate` / `hint.no_source` / `hint.no_weave` / `hint.no_sql`。
`view.logs.status.health_why` 增 `{skipped}` / `{interface}` 两个占位符（旧文案里的
占位符全部保留，旧宿主不受影响）。

E-17（导出 TSV / TXT）：`view.logs.export.tsv` / `view.logs.export.txt`。

`locales/*.json` 同步了 3 条改过的设置描述（见 §3），两个 catalog 键集仍一致。

## 2 本车道已合入的设置键 / accessor（`src/settings.rs`）

新增 accessor（都读既有键，**没有新键**）：

| accessor | 键 |
| --- | --- |
| `timestamp_enabled()` / `show_method_name()` | `log.timestampEnabled` / `log.showMethodName` |
| `timestamp_format() -> TimestampFormat`（五档白名单） | `log.timestampFormat` |
| `timestamp_source() -> TimestampSource`（log / capture） | `log.timestampSource` |
| `mcp_declared_tools()`（读 `contracts/mcp/tools.json`，12 个全名） | — |
| `mcp_unknown_disabled_tools()`（报出 `mcp.disabledTools` 里拼错的名字） | `mcp.disabledTools` |

四个 `log.timestamp*` / `log.showMethodName` 已从 `PREVIOUSLY_UNNAMED` 移出
（80 → 76），`未实现（本版）` 计数 `UNAVAILABLE_COUNT` 54 → 50。
`log.autoSavePath` 仍维持声明未读（`docs/LIMITS.md:165-168`，存储位置平台不可行）。

## 3 改过的设置描述（`settings/*.json` + `locales/*.json`）

- `mcp.enabled`：删掉「该车道接入之前，本开关不改变 tools/list 的输出」，改成实情 +
  状态说明（tools/list 在 API 1.19 读不到插件设置，所以工具仍列出；本开关决定调得动
  与否；另受平台 MCP 挂载门控）。B-47。
- `mcp.disabledTools`：「不暴露」→「仍列出、调用被拒绝并返回 `tool_disabled`」，
  列出 12 个全名，并说明拼错的名字由 `mcp_unknown_disabled_tools()` 报出。B-48 / W1-8。
- `table.prefix`：「仅存储，尚未接线」→「已接线（`settings::table_prefix()`，预览侧
  `src/views/workbench.rs`）」。W1-8。
- `log.autoSaveMaxFiles`：写明上限 10（实现硬夹 `HISTORY_MAX_FILES`，原版默认 30）与
  采集期节流落盘。E-15。
- `log.displayMask`：写明四个出口（面板行 / 复制 / 六种导出 / render-log）与「缓冲与
  历史快照仍是原值」。N-3。
- 四个 `log.timestamp*` / `log.showMethodName`：标题去掉「（本版不可用）」，分组从
  `未实现（本版）` 改到 `List display`。

## 4 需要别的车道做的（跨车道依赖）

| # | 依赖 | 说明 |
| --- | --- | --- |
| 1 | **L-C**：`N_PLUS_ONE_AMBER_MIN` | 面板侧现在是 `views::log_panel::N_PLUS_ONE_AMBER_MIN = 3`（经 `state.nPlusOneAmberMin` 透出，页面缺省也回落 3）。L-C 在解析侧常量化后，把这一处改成 re-export，值只写一次。 |
| 2 | **L-D**：`AgentHealth` 的可选计数 | 页面的 `healthVerdict` 已经会读 `agent_health.unreg` / `blind` / `nestStale` / `assembleFailures`（缺省不显示、不报错）。L-D 补进心跳并透出到 state 后即生效，面板侧不用再改。 |
| 3 | **L-D**：`capture_pause` / `capture_resume` | 工具栏暂停按钮现在调既有 op `toggle-pause`（暂停面板刷新：行冻结、状态行照更，见 D-21 用例）。若 L-D 落地的采集级暂停命令要接到同一个按钮，改 `web/log-panel.html` 里 `#pauseBtn` 的那一句 `post({op: …})` 即可（命令 id 以 L-D 的 registration 为准）。2026-12-24 已按用户决定去掉工具栏暂停按钮（lane/toolbar-remove-pause），toggle-pause 能力保留。 |
| 4 | **L-D**：MCP 侧报出拼错的工具名 | `settings::mcp_unknown_disabled_tools()` 已就绪，但 `src/mcp`（L-D）还只调 `disabled_tools()`。建议在 `gate()` 之前把未知名字写一行 Output（`mcp.disabledTools` 拼错是静默失败）。 |
| 5 | **L-A / L-C**：导出 `structure_template` | `core::log::parser::structure_template` 对 `log_panel` 是私有的，历史页的「比较两条 / 按模板聚焦」用了一份本地 `template_of`（同语义：折叠空白、去尾分号、字面量换 `?`）。parser 侧 `pub` 出来后删掉这份副本。 |
| 6 | **L-D**：`events_chunk` 后的落盘时机 | E-15 现在挂在面板自己的 `push_state` 上（20 s 节流 + 内容 hash 去重）。若 L-D 愿意在 `bridge.rs` 里直接调 `history::auto_save_tick()`，面板侧这份钩子可以撤掉——两者都调也无害（幂等）。 |
| 7 | **主控**：E-12 最近执行记录对话框 | 本轮**未做**：需要 `web/recent-exec.html` + 一个 view + `plugin.toml` 的 `[[contributes.dialogs]]`（`plugin.toml` 本车道不许改）。 |

## 5 没做 / 部分做（本车道内）

- **E-08 / E-08a 调用栈悬停层**：依赖 L-D 的 `sd` / `cands` 字段，本轮未做（页面侧
  空态也没加）。数据字段到位后按「≤16 帧 + 无源码帧标注 + 前缀过滤帧标注」补。
- **E-19 / E-21 / §4.4.6 面板消费 `u` / `th` / `c` / `sd` / `cands` / `mk` / `rt`**：
  同上，依赖 L-C + L-D 的字段，本轮未做。
- **B-52 关于页披露分组**：本版设置页里没有独立的「披露段」——`about.buildNumber`
  是唯一一条，且它计入 `UNAVAILABLE_COUNT`（50）与三条守卫断言。改分组要连带改
  settings.rs 的计数与断言，本轮未动。
- **E-18 / D-22 首次捕获成功轻提示**：本轮未做（`ui.firstCaptureGuide` 仍是「本版
  不可用」）。
- **E-14 的 `#行号`**：主面板本版只有大小写 / 正则两个开关，没有 `#行号` 输入框；
  历史页搜索支持 `#123` 按行号命中（两侧都认这个形状）。
