# 车道 capture-budget（自动捕获超 500 ms 预算被杀）注册申请

## 结论：无需注册

本车道只改运行时行为，**不新增命令、视图、设置项、事件、权限或依赖**，所以
`plugin.toml` 一行都不用动，`locales/*.json` 也不用动（新增的是
`src/i18n.rs` 的 message key，不是设置页标题/描述）。

## 写集

- `src/capture/bridge.rs`：`PROBE_TIMEOUT_MS` 300 → 120；新增
  `KEY_BUDGET = "capture.start.budget"` 与 `BridgeError::Budget { elapsed_ms, budget_ms }`
- `src/commands/capture_start.rs`：新增 `AUTO_START_BUDGET_MS = 400`；`Clock` 增加
  `budget_ms` / `frozen_elapsed_ms` 两个字段与 `spent_budget()`；`connect()` 在
  `Probe::Reachable` 分支加总预算闸；`bootstrap()` 拆成「入口取起点 + `bootstrap_with(&mut Clock)`」
- `src/i18n.rs`：`TABLE` 里 `capture.start.connected` 之后追加 1 个键
  `capture.start.budget`（中英各一句）。前缀 `capture` 已在 `KEY_PREFIXES` 里，无需新增前缀
- 本文件

没有改 `plugin.toml`、`src/lib.rs`、`Cargo.toml`、`Cargo.lock`、`README.md`、
`locales/*.json`、`.github/**`、`docs/LIMITS.md`。

## 为什么不进 manifest

预算闸与探针超时都是**进程内**的时序决策：入口仍是已有的 `capture-start` 命令与
`log.autoCaptureOnStart` 设置行，宿主侧看到的接口没有变化。行为变化只有一条——
自动启动这一轮若已超预算就**不拨号**，改由已有的面板 2 s `capture-retry` tick 补上，
所以没有新的贡献点需要声明。
