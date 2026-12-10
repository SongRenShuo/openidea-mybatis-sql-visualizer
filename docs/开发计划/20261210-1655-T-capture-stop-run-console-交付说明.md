# T-capture-stop-run-console 交付说明

- 交付：2026-12-10（子智能体，Developer）
- 计划：`docs/开发计划/20261210-1655-T-capture-stop-run-console-开发计划.md`
- 改动文件：`src/commands/capture_start.rs`（实现 + 3 条单测）、`src/capture/run_output.rs`（1 条测试的隔离修复，见 §5）
- 未改：`web/`、`plugin.toml`、`CHANGELOG.md`、`.local/`；未重启 IDE；未 commit / push / tag

## 1 根因：三处都成立，但覆盖点只有一条链

计划里的三点我逐条读码核过，结论与计划一致，其中第 3 点**确认成立**：

| # | 位置 | 读数 |
| --- | --- | --- |
| 1 | `note_user_stop()`（`src/commands/capture_start.rs:1129`）里的 `state.auto_runs.clear()` | 清了当前 run 的去重记录，于是同一 run 的后续 chunk 在 `on_run_output` 的去重判定（`:876-882`）里不再命中 |
| 2 | `on_run_output` 开头 `clear_suppressed()`（`:903`） | 每个 chunk 都把 `note_user_stop` 设的停止标记撤销 |
| 3 | `start_chain` 的 `desired_running = true`（`:1002-1003`，`let was = …; state.desired_running = true;`） | **`connect` 的 switch-off 分支确实返回 `Ok`**：`connect_with` 在 `src/commands/capture_start.rs:276-290` 判断 `!bridge::enhanced_enabled()`（即 `log.enhancedCapture=false`）后直接 `return Ok(out)`，**不拨号、不失败**。所以 `start_chain` 拿到 `Ok` 就无条件把 `desired_running` 设回 true |

也就是说 `enhancedCapture=false` 时，同一个 run 的每个 chunk 都会：命不中去重（1）→ 撤销停止标记（2）→ `connect` 走 switch-off 返回 `Ok`（3）→ `desired_running` 回 true → `console_capture_on()` 回 true → 下一次 push 推出 `run_console.gated: false` → 按钮停在「停止捕捉」。三处叠加，与真机读数完全吻合。

## 2 修法

语义：**用户的显式停止对「当前这个 run」有效，直到下一个新 run 开始**。

1. `AutoStart` 新增 `stopped_runs: HashMap<String, String>`（root → 被停止的 run id）。
2. `note_user_stop()` 不再把 `auto_runs` 丢掉，而是把它**移入** `stopped_runs`（`extend`，不是整体替换：别的窗口的停止记录不归这次点击处置）。
3. `on_run_output()` 在去重判定之后、`clear_suppressed()` **之前**新增守卫：`stopped_runs[root] == run_id` 则直接 `return false`（不撤销停止标记、不跑启动链）。
4. `note_user_start()` 清空 `stopped_runs`：用户又点了「捕捉」，就不再存在「我停掉的那个 run」。

为什么第 3 点（`start_chain` 的 `desired_running`）**不改**：守卫已经把同一 run 挡在 `start_chain` 之前，覆盖点不可达；而把自动路径的 `desired_running = true` 去掉会破坏既有语义与既有用例（`an_automatic_capture_stops_when_its_run_exits` 断言自动启动后 `desired_running` 为 true；`an_automatic_start_with_the_switch_off_pushes_the_open_gate` 断言自动启动推出去的帧 `gated=false`）。计划 §3 自己的口径也是「新 run 可重开、同 run 不可」，保持不变。

## 3 新增单测（`src/commands/capture_start.rs`，`cargo test --lib`）

三条都在 `log.enhancedCapture=false` + `log.autoCaptureOnStart=true` 下跑（真机读数的同一配置，也是本缺陷的最坏情形：switch-off 分支返回 `Ok`，链上没有任何一步会失败）：

- `a_stop_keeps_the_run_console_channel_closed_for_the_same_run`：stop 后同一 `run-1` 再进 `on_run_output` → `console_capture_on()` 仍为 false、`on_run_output` 返回 false、`suppressed()` 仍为 true。
- `a_stop_does_not_survive_the_next_run`：stop 后同一 run 仍关；`run-2` 进 `on_run_output` → 返回 true、`console_capture_on()` 为 true、停止标记被撤销。
- `a_stop_clears_the_button_state_on_the_next_push`：stop → 同一 run 的 chunk → `push_state()` → 页面收到的最后一帧 `status.run_console.gated == true`。

## 4 反向验证（红 → 绿）

我把判据**分别**回退两次，证明两半都真的在守这段代码（不是「单测绿」自证）：

**A. 只删 `on_run_output` 里的守卫**（保留 `note_user_stop` 的记录）：

```
$ cargo test --lib a_stop_
test commands::capture_start::tests::a_stop_clears_the_button_state_on_the_next_push ... FAILED
test commands::capture_start::tests::a_stop_does_not_survive_the_next_run ... FAILED
test commands::capture_start::tests::a_stop_keeps_the_run_console_channel_closed_for_the_same_run ... FAILED
test result: FAILED. 5 passed; 3 failed; 0 ignored; 0 measured; 2084 filtered out
```

**B. 只回退 `note_user_stop` 的记录**（保留守卫 → 守卫永远命不中）：

```
$ cargo test --lib a_stop_
test commands::capture_start::tests::a_stop_clears_the_button_state_on_the_next_push ... FAILED
test commands::capture_start::tests::a_stop_does_not_survive_the_next_run ... FAILED
test commands::capture_start::tests::a_stop_keeps_the_run_console_channel_closed_for_the_same_run ... FAILED
test result: FAILED. 5 passed; 3 failed; 0 ignored; 0 measured; 2084 filtered out
```

具体读数（B 的那次，断言已改成「先症状、后机制」，所以失败点报的是用户可见量）：

```
panicked at src\commands\capture_start.rs:2638:  (a_stop_clears_the_button_state_on_the_next_push)
assertion `left == right` failed: the frame the page is left holding still opens the console, so the button stays on 停止捕捉
  left: Bool(false)      ← 修前：推出去的 run_console.gated == false（页面据此画「停止捕捉」）
 right: true
panicked at src\commands\capture_start.rs:2569:  (a_stop_keeps_the_run_console_channel_closed_for_the_same_run)
  → !console_capture_on() 失败：同一 run 的 chunk 把通道重新打开了
panicked at src\commands\capture_start.rs:2594:  (a_stop_does_not_survive_the_next_run)
  → !on_run_output("/project", "run-1") 失败：被停掉的 run 的 chunk 又被当成一次新启动
```

还原后：

```
$ cargo test --lib a_stop_
test commands::capture_start::tests::a_stop_clears_the_button_state_on_the_next_push ... ok
test commands::capture_start::tests::a_stop_does_not_survive_the_next_run ... ok
test commands::capture_start::tests::a_stop_keeps_the_run_console_channel_closed_for_the_same_run ... ok
test result: ok. 8 passed; 0 failed; 0 ignored; 0 measured; 2084 filtered out
```

## 5 顺手修掉一个让门禁不确定的测试隔离缺陷（`src/capture/run_output.rs`）

跑整仓时 `capture::run_output::tests::a_console_burst_is_drawn_by_the_deferred_refresh_beat`
会间歇性变红（我这边 4 次整仓跑红 2 次）：

```
assertion `left == right` failed: the burst's lines: Stats { state: Some(Receiving), chunks: 11, lines: 111, skipped: 0, suppressed: 0, pending: 0, long_lines: 0 }
  left: 111
 right: 120
```

给 `run_output::reset_for_tests()` 临时加一行线程名跟踪后，抓到现场：

```
RESET-TRACE capture::run_output::tests::a_console_burst_is_drawn_by_the_deferred_refresh_beat   ← 它自己的重置
RESET-TRACE capture::run_output::tests::a_foreign_refresh_beat_id_is_not_ours                    ← 插进别人的 burst 里
thread '…a_console_burst_is_drawn_by_the_deferred_refresh_beat' panicked at src\capture\run_output.rs:1645
```

`a_foreign_refresh_beat_id_is_not_ours` 重置了进程级的控制台槽，却没拿 `views::test_state_lock()`
（本仓库对所有进程级 store 的约定）。重置落在 burst 的第一块之后，于是 `chunks 12→11`、`lines 120→111`。
这是既有竞态（HEAD 上只是没撞上，我这边多 3 条用例改变了线程调度才稳定暴露），修法是给它补上那把锁
（一行 `let _lock = crate::views::test_state_lock();`），跟踪代码已撤除。

## 6 门禁（全部实跑，逐条贴输出）

```
$ cargo fmt --all --check
fmt exit=0                                        （无 diff）

$ cargo test --lib
test result: ok. 2087 passed; 0 failed; 5 ignored; 0 measured; 0 filtered out; finished in 60.12s
test result: ok. 2087 passed; 0 failed; 5 ignored; 0 measured; 0 filtered out; finished in 61.55s   （连跑两遍，含 §5 修复后）

$ cargo clippy --all-targets -- -D warnings
clippy exit=0
    Finished `dev` profile [unoptimized + debuginfo] target(s) in 10.41s

$ node scripts/check-web-syntax.mjs
ok: 6 web script(s) parse
syntax exit=0

$ node scripts/check-web-contract.mjs
check-web-contract: ok（100 个 op / 438 个 id / 6 条高亮接线）
contract exit=0

$ openidea-plugin build
build exit=0 … ok

$ openidea-plugin check .
check exit=0 … ok
```

## 7 交给主智能体的真机复验要点

1. 增强捕获关闭 → 点「捕捉」→ 运行 demo → 列表有 SQL（开始捕获不动）；
2. 点「停止捕捉」→ 按钮**回弹**为「开始捕捉」，且**此后同一 run 的后续 chunk 不再把它顶回去**；列表不再增行；
   `run_console.gated` 应为 `true`（`capture-stop` 自己那一次 push 就会带上）；
3. 再点「运行」→ 新 run 能重新捕获（stop 不跨 run）。

一句说明：`控制台：已扫描 N 行` 的**计数**仍会涨——那是宿主继续投递 chunk、`run_output` 照旧统计
（`gated` 就是用来解释「订阅着但行被丢弃」的），本次只让按钮与列表的行为正确，没有改计数口径。
