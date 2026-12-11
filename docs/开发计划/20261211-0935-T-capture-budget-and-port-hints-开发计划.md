# T-capture-budget-and-port-hints 开发计划

- 立项：2026-12-11 09:35（UTC+8）
- 来源：`2026.12.10-beta.2` 真机验收后排查（增强捕获「没生效」的三个独立问题）
- 目标：把「自动启动被预算挡掉」和「端口窗口文案不点名兜底端口」两件事一次修完

## 0 背景：真机读数（已查实，均带证据）

### 0.1 自动启动预算

真机 state：

```
attempts: 2
lastError: "auto start skipped: budget 512 ms > 400 ms"
lastKey:   "capture.start.budget"
```

- 判定点：`src/commands/capture_start.rs:412-416`（`connect` 的 `Scan::Paused` 分支）
- 文案：`src/capture/bridge.rs:846-849`
- `512` = `Clock::elapsed_ms()` 墙钟实测；`400` = `AUTO_START_BUDGET_MS`（`capture_start.rs:82`，
  按宿主 500ms 杀线留 100ms）
- **大头不是探针**：`suppressed()` 的 `host::storage::get` 在 Windows 实测 300–400 ms
  （`capture_start.rs:1044-1056`），400ms 的预算当初没把它算进去
- 跳过 ≠ 失败：走 `mark_waiting` → 阶梯 2s 后补拨（`bridge.rs:1678` 的 `|| false` 无预算闸）；
  手动点「捕捉」走 `Clock::new()`（`budget_ms = None`）永不跳过

### 0.2 端口窗口

真机 state：

```json
{"first": 17891, "last": 17900, "tried": [17891,...,17900, 17890]}
```

- 来源：项目级 `mybatis-plus-demo/.openidea/settings.toml` 的 `capture.port = 17891`
  （宿主 `effective()` 逐层 deep_merge，项目覆盖全局，`plugins` 不在 `USER_ONLY` 排除名单）
- `port_window(17891)` = 17891..17900；`probe_ports` 追加 `DEFAULT_PORT`(17890) 作兜底
- 文案只报 `first..last`（`bridge.rs:1541`/`1571` 的 `last: port_window_end(first)`），
  **兜底端口不在窗口里所以不显示** → 用户看到「17891–17900 没有服务」以为范围错

## 1 修改项（全部实施）

### 组 A：自动启动预算

| # | 改动 | 位置 | 说明 |
| --- | --- | --- | --- |
| A1 | **把 `suppressed()` 的 storage 读移出预算窗口** | `capture_start.rs:689-696`、`:907-915` | 300–400ms 是 512ms 的大头。在 `Clock::auto()` 之前读，或保证 `AutoStart.suppressed` 已有值再建 Clock |
| A2 | **超预算时仍拨第一个应答的候选** | `bridge.rs:709-716` | 现在连唯一有应答的端口都不拨；一次握手 `HELLO_WAIT_MS` 250ms 远小于扫 10 个候选。**实施时若发现会破坏既有用例语义，改为只放宽预算值并在交付说明写清理由** |
| A3 | **擦边也留痕**：t+300ms 起写一行 WARN 带 `stages_line()` | `capture_start.rs:224-231` | 现在只有超支才留痕，擦边轮次完全静默 |
| A4 | **面板渲染 `last_key` 的 i18n 文案，而不是 `last_error` 原文** | `bridge.rs:1226-1231` + 面板消费处 | 用户现在看到英文机器串 `auto start skipped: budget 512 ms > 400 ms`；`capture.start.budget` 的中文文案已经写好却没用上 |
| A5 | **`auto_runs` 去重键改用 `normalize_root`**（lookup 与 insert 同键） | `capture_start.rs:878-884` vs `:921`；`bridge::normalize_root` 已存在（`bridge.rs:1374`） | 现在 lookup 用事件 root、insert 用 `project.root()`，拼写不同就 miss，每个 chunk 重跑一轮 |
| A6 | **`probe_if_due` 的「已等待」闸换成 `any_waiting()` 或 `waiting_in(&WaitKey::of_ctx(ctx))`** | `capture_start.rs:700-702` | `WaitKey::here()` 在无窗口时退化成 `NONE`，闸放行导致重复整轮 |

### 组 B：端口窗口与文案

| # | 改动 | 位置 | 说明 |
| --- | --- | --- | --- |
| B1 | **`probe_ports` 先试 `DEFAULT_PORT`，再扫设置窗口** | `bridge.rs:191-197` | agent 端口由 `plugin.toml` 的 `args=port=17890` 写死，先试它命中率最高；用户设置窗口是「agent 顺延后的位置」 |
| B2 | **文案点名兜底端口** | `bridge.rs:1541`/`1571` 的 `last` 计算 + `src/i18n.rs` 对应文案 | 显示「17890、17891–17900」或「17890–17900」，不再只报窗口 |
| B3 | **`capture.port != DEFAULT_PORT` 时给一句可读警告** | `capture_start.rs` 的 `connect` 入口 + Output | 「agent 钉在 17890，你设置的端口是 X」；让用户能自己发现错配，而不是靠猜 |

## 2 验收判据

### 单测（`cargo test --lib`）

- `a_slow_storage_read_does_not_spend_the_auto_budget`：storage 读耗时 400ms 时自动链不判超支
- `a_budget_overrun_still_dials_the_answering_port`：预算耗尽但已有应答时仍拨一次（若 A2 改为只放宽阈值，则改为断言预算值）
- `the_panel_shows_the_budget_reason_in_the_user_locale`：`last_key` 走 i18n，不出现英文机器串
- `the_same_run_is_not_started_twice_when_root_spelling_differs`：root 拼写不同（`F:\` vs `f:/`）时只起一轮
- `probe_if_due_does_not_restart_while_a_wait_is_pending`：无 invoking window 时闸仍生效
- `the_default_port_is_probed_before_the_setting_window`：`probe_ports(17891)` 的首项是 17890
- `the_window_sentence_names_the_fallback_port`：`first=17891` 时文案含 17890
- `a_moved_port_says_where_the_agent_is_pinned`：`capture.port != 17890` 时给出警告文案

**反向验证（必做）**：每组改动分别临时回退，确认对应用例变红；还原后变绿。把红→绿读数写进交付说明。

### 门禁（全跑）

```
cargo fmt --all --check
cargo test --lib
cargo clippy --all-targets -- -D warnings
node scripts/check-web-syntax.mjs
node scripts/check-web-contract.mjs
openidea-plugin build
openidea-plugin check .
```

### 真机（主智能体 CDP 做）

1. **A 组**：把项目级 `capture.port` 设为 17891（复现原场景），应用启动后自动链不应再报 `budget 512 ms > 400 ms`；
   若仍超支，面板应显示中文文案而不是英文机器串。
2. **B 组**：同样场景下面板文案应同时点名 17890 与 17891–17900；且 agent 在 17890 时应**第一次就命中**
   （`tried` 首项为 17890）。
3. **回归**：增强捕获 agent 通道仍能连上（17890 或顺延端口），收事件正常。

## 3 分工

- 子智能体：只改 `src/` 与单测，只跑本模块测试 + 门禁；**不重启 IDE、不提交、不 push、不改 `.local/`**。
- 主智能体：真机 CDP 复验，读数回填本计划 §2 与验收记录，然后由用户决定是否合并推送。
