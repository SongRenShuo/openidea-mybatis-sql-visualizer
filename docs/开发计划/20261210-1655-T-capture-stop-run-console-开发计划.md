# T-capture-stop-run-console 开发计划

- 立项：2026-12-10 16:55（UTC+8）
- 来源：`2026.12.10-beta.2` 发行包真机验收（`docs/验收文档/20261210-1655-2026.12.10-beta.2-发行包真机验收记录.md` §三 H3-b）
- 目标：修好「增强捕获关闭（run_console 通道）时点『停止捕捉』不生效」

## 1 真机读数（beta.2 发行包，非开发版）

设置：`log.enhancedCapture = false`、`capture.port = 17890`、`log.autoCaptureOnStart = true`。

| 时刻 | 操作 | 读数 |
| --- | --- | --- |
| T0 | 点「捕捉」 | `iconbtn run` → `iconbtn`，title「开始捕捉」→「停止捕捉」 |
| T1 | 点「运行 MybatisPlusDemoApplication」 | `控制台：已扫描 11 → 102 行`；`#list .row` = 3 条 |
| T2 | 点「停止捕捉」 | host 日志 `-- capture-stop: click waiting=false closed=false took 30 ms` |
| T2+16s | 无操作 | 按钮仍 `iconbtn` / 「停止捕捉」（不回弹）；扫描 `402 → 1302 行` 继续涨；列表停在 3 行 |

`closed=false` 说明 `bridge::disconnect` 只处理 WebSocket（agent 通道），run_console 通道没有对应的停止动作。

## 2 根因（三处叠加，均已读码确认）

1. **`note_user_stop()` 清空了当前 run 的去重记录**
   `src/commands/capture_start.rs:1088` 起：`state.auto_runs.clear()`。
   于是同一个还在跑的 run 的后续 console chunk，在 `on_run_output` 里不再命中去重
   （`auto_runs.get(root).is_some_and(|seen| seen == run_id)`，`:857`），会重新走一遍启动链。

2. **`on_run_output` 开头就撤销用户的停止标记**
   `:869` `clear_suppressed()`——每个 console chunk 都把 `capture.auto.suppressed` 清掉，
   而 `note_user_stop()` 正是靠这个标记（`set_suppressed()`，`:1090`）让停止跨重启生效。

3. **`start_chain` 在 `connect` 返回 `Ok` 时无条件把 `desired_running` 设回 `true`**
   `:969-972`：`let was = state.desired_running; state.desired_running = true;`
   增强捕获关闭时 `connect` 走 switch-off 分支返回 `Ok`（不真正 dial），
   所以每来一个 chunk 都会把用户的停止意图覆盖掉，`console_capture_on()` 重新变 `true`。

结果：停止只关掉了 WebSocket，run_console 通道被同一个 run 的后续 chunk 反复重新打开；
面板下一次 push 又推 `run_console.gated: false`，按钮回到「停止捕捉」。

> 待子智能体确认：`start_chain` 的 `Ok` 是否真在 switch-off 分支返回；若是，
> `desired_running = true` 就是覆盖点。若 `Ok` 只来自真实连接，则改为确认 `on_run_output`
> 在 stop 后是否仍被调用（host 侧 run-output 订阅是否随 stop 取消）。

## 3 修法（建议，实施时可调整但要写清理由）

核心语义：**用户的显式停止对「当前这个 run」有效，直到下一个新 run 开始**。

- **改动 1**：`note_user_stop()` 不再清 `auto_runs`（或改为只清 `started_by_auto`）。
  同一 run 的后续 chunk 继续被 `auto_runs` 去重挡住。
- **改动 2**：`on_run_output` 在 `clear_suppressed()` 之前判断「用户已停止且是同一个 run」，
  是则直接返回 `false`，不撤销停止标记。
- **改动 3**：`start_chain` 的 `desired_running = true` 只应在「用户意图」路径（点击/快捷键）
  生效；自动路径不应把用户显式停止覆盖回来。可用 `user_armed` 或新增「stopped_for_run」字段区分。

三处至少修 1+2；3 是否改取决于「新 run 开始是否应自动重开」的产品口径——按现有
`autoCaptureOnStart` 语义，新 run 应能重开，所以 3 保持「新 run 可重开、同 run 不可」。

## 4 验收判据（子智能体交付时必须自带单测；真机由主智能体验收）

单测（`cargo test --lib`）至少覆盖：

- `a_stop_keeps_the_run_console_channel_closed_for_the_same_run`：stop 后同一 run_id 的
  `on_run_output` 不得重新打开通道（`console_capture_on() == false`）。
- `a_stop_does_not_survive_the_next_run`：stop 后**新** run_id 的 `on_run_output` 仍能打开通道。
- `a_stop_clears_the_button_state_on_the_next_push`：stop 后 `build_state()` 的
  `run_console.gated == true`。
- 反向验证：把改动 1/2 临时回退，上述用例应变红；还原后变绿（把红→绿读数写进交付说明）。

门禁（全部要跑）：

```
cargo fmt --all --check
cargo test --lib
cargo clippy --all-targets -- -D warnings
node scripts/check-web-syntax.mjs
node scripts/check-web-contract.mjs
openidea-plugin build
openidea-plugin check .
```

真机（主智能体 CDP 做）：

1. 增强捕获关闭 → 点「捕捉」→ 运行 demo → 列表有 SQL；
2. 点「停止捕捉」→ 按钮**回弹**为「开始捕捉」、扫描计数**停止增长**（或列表不再增行）；
3. 再点「运行」→ 新 run 能重新捕获（验证 stop 不跨 run 生效）。

## 4.1 实施与真机复验结果（2026-12-10 17:39–17:42）

实施：`AutoStart` 新增 `stopped_runs: HashMap<root, run_id>`；`note_user_stop()` 把 `auto_runs`
移入 `stopped_runs`（`extend`，不整体替换）；`on_run_output()` 在去重之后、`clear_suppressed()`
之前加守卫（同一 run_id → `return false`）；`note_user_start()` 清空 `stopped_runs`。
`start_chain` 的 `desired_running = true` **未改**（守卫已让覆盖点不可达，改它会破坏
`an_automatic_capture_stops_when_its_run_exits` / `an_automatic_start_with_the_switch_off_pushes_the_open_gate`
与 `autoCaptureOnStart` 口径）。

根因第 3 点已由子智能体读码证实：`connect_with` 的 switch-off 分支（`capture_start.rs:276-290`）
在 `log.enhancedCapture=false` 时确实 `return Ok(out)`——`Ok` 不是「真实连接」专属。

单测：新增 3 条守卫用例；反向验证两半分别回退（只删守卫 / 只回退 `note_user_stop` 的记录）
均 3 条全红，还原后 8/8 绿。读数：`a_stop_clears_the_button_state_on_the_next_push` 报
`left: Bool(false) / right: true`（推出去的 `run_console.gated == false`）。

门禁：`cargo fmt --all --check` 0｜`cargo test --lib` **2087 passed / 0 failed**（连跑两遍）｜
`cargo clippy --all-targets -- -D warnings` 0｜`check-web-syntax.mjs` 6 脚本 parse ok｜
`check-web-contract.mjs` 100 op / 438 id / 6 条高亮接线｜`openidea-plugin build` ok｜`check .` ok。

顺带修：`a_console_burst_is_drawn_by_the_deferred_refresh_beat` 间歇红（`chunks: 11, lines: 111`）——
`a_foreign_refresh_beat_id_is_not_ours` 重置进程级控制台槽没拿 `test_state_lock()`，补锁 +7 行。

真机（link 开发版，增强捕获关闭）：

| 步骤 | 读数 | 判定 |
| --- | --- | --- |
| 点「捕捉」 | `开始捕捉` → `停止捕捉` | 通过 |
| 启动应用 | 扫描 11→24→45→65；rows 0→2 | 通过 |
| 点「停止」 | 4 s 内按钮回弹 `开始捕捉`；扫描**冻结 65**（16 s 四次读数不变）；rows 2 | **通过** |
| 再点「重新运行」 | `run2+8s` 按钮自动变 `停止捕捉`；扫描 65→76→82→95 | **通过**（stop 不跨 run） |
| 再点「停止」 | 按钮回弹；扫描冻结 150（3×5 s 采样不变） | 通过（可重复） |

结论：**已验收**。beta.2 时扫描持续涨（402→1302），修复后 stop 即冻结（65、150 均不变）。

## 5 分工

- 子智能体：只改 `src/` 与 `src/**/tests`，只跑本模块测试 + 门禁；**不重启 IDE、不提交、不 push**。
- 主智能体：真机 CDP 复验，读数回填本计划 §4 与验收记录，然后由用户决定是否合并。
