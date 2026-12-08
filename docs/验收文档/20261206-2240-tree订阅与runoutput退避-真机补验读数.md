# tree 订阅守卫 + `run.output` 退避 —— 真机补验读数

- 时间：2026-12-06 22:26–22:40（Asia/Shanghai）
- 宿主：OpenIDEA `0.1.58-nightly.20261205`，IDE `D:\RuanJian\OpenIDEA\openidea.exe`
- 被测 wasm：`3,209,344 B`，由 master `cdc2bd5` 现场构建（`cargo build --release --locked --target wasm32-wasip2`，1m11s）
- 装入位置：`%APPDATA%\ai.l0ng.openidea\plugins\songrenshuo.mybatis-sql-visualizer\2026.12.6\dist\plugin.wasm`
- 装前备份：`plugin.wasm.bak-before-treesub`（`3,208,660 B`）

## 为什么要补这一轮

之前装着的那份 wasm 是 19:16 构建的（对应 `b65b20e`），而 `tree.rs` 订阅守卫（`d46c004`，合流 `20cbb0b`）
是 19:50 才合的 —— **那笔代码从没进过真机**。本轮把它装上去补验。

## 读数

| 项 | 读数 | 结论 |
| --- | --- | --- |
| 插件加载 | 宿主日志无 `failed to load` / `manifest` / `no such file` | pass |
| `project-tree-expanded` 订阅（tree.rs 路径） | `indexwarm: 1 folder(s) expanded, 1 warmed, 1 file(s) read in 1 ms` → `7 folder(s) expanded, 3 warmed, 15 file(s) read in 33 ms` | pass |
| 同上，恢复授权后重启 | `3 folder(s) expanded, 1 warmed, 1 file(s) read` → `8 folder(s) expanded, 3 warmed, 23 file(s) read in 46 ms, 1 skipped` | pass |
| gutter 图标 | `document.querySelectorAll('.cm-plugin-gutter-action').length = 11` | pass |
| capture 自动启动 | `dial took 384 ms (t+427 ms)`；恢复后 `382 ms (t+423 ms)` | pass |
| 重试拍 | `attempts` 6 → 7 → 8，`retryMs` 恒 `10000` | pass |

`indexwarm` 能连续推进多批，就说明 `project-tree-expanded` 事件在持续到达、订阅是活的 ——
这正是 tree.rs 那笔改动所在的路径。

## `run.output` 退避：拒权对照

方法：把 `2026.12.6` 那条授权记录里的 `run.output` 从 `granted` 移到 `declined`（备份
`grants.json.bak-before-runoutput-deny`），重启宿主，观察 80 秒。

| 条件 | 事件批数 | `run-output subscription failed` 行数 |
| --- | --- | --- |
| `run.output` 被拒 | **103** | **1**（`14:32:12.388`） |
| 恢复授权后 | — | **0** |

修前的行为是「每批事件重试一次并各打一行 warn」，按 103 批算会是约 103 行。现在只有 1 行，
说明 5s/30s/2min 梯子 + 同因降噪生效。

> 注意：降噪意味着后续的 5s / 30s 重试**在日志里看不到**。所以这条读数证明的是「不再刷屏」，
> 不是「重试次数正确」——后者由单测钉住（`src/subscription.rs`）。

## agent 起来后自动接上：已验（22:42–22:55 补）

上一轮手工挂 agent 失败，原因是**两个前置条件都没给**。源码里两条都在：

1. **agent 参数必须有 `port`**。`AgentMain.installOrThrow` 第一件事就是
   `if (args.getPort() <= 0) return;` —— 不给端口就直接放弃挂载，**静默、零日志**。
   参数格式见 `AgentArgs`：`port=17891;logLevel=info`（分号或逗号都容忍）。
2. **传输模式必须切 ws**。默认走 `SenderLoop`，它是**客户端**（`new Socket(host, port)` 往外拨）；
   而插件侧只支持 `WebSocket::connect`。所以 agent 必须 `-Dmpsv.capture.transport=ws`
   （常量 `CaptureTransportMode.TRANSPORT_PROP`）才改成 `WsSenderLoop` 在 loopback 监听。

用 `jpa-jar-model-demo-1.0.0.jar`（Spring Boot 2.6.3 / JDK 17）按这两条起：

```
java -Dmpsv.capture.transport=ws -javaagent:<agent.jar>=port=17891;logLevel=info -jar <demo.jar>
```

| 项 | 读数 | 结论 |
| --- | --- | --- |
| agent 监听 | `TCP 127.0.0.1:17891 LISTENING`（PID 17728） | pass |
| 织入 | `catch-all: premain pass 1/5: matched=5 wove=5`；`首条事件已产出 op=executeQuery sqlLen=297` | pass |
| **插件自动接上** | 面板 4 次采样（间隔 11 s）全部 `agent: true`、`capture_waiting: null` | **pass（未点任何按钮）** |
| 帧流 | `capture.ws frame #8/#9/#10: cmd 2 (371 bytes)` | pass |
| 端到端出数 | 点「启用增强捕获」后：`增强捕获：agent 通道 · 增强：已收事件 1 · pid 66128`，面板出现 SQL 文本 | pass |

**结论**：`log.autoCaptureOnStart = true` 时，agent 晚到也能靠重试阶梯在 ≤10 s 内自动接上，
不需要用户点任何东西。

> 注意：`-javaagent:<jar>` 的 Windows 路径在 Git Bash 里会被 MSYS 改写，导致参数丢失。
> 要用 PowerShell `Start-Process -ArgumentList` 起，或者用正斜杠路径。

## 顺带发现（新，未修）

面板 iframe 重载后，插件侧那条 WebSocket 连接变成 `unknown WebSocket connection`
（`capture: capture.ws.host_error …`），**捕获随之停掉，且不会自动恢复** ——
面板回到「增强：未开启」，必须手动点一次「启用增强捕获」。本轮就是踩到这条才多花了十几分钟。

要不要修（视图重载后自动 re-arm）需要单独定，不在本轮范围内。

## 本机 maven

不是没有，是 `mvnd`：`D:\HuanJing\Maven\maven-mvnd-1.0.3\bin\mvnd`（不在 PATH 里）。
本轮用现成 fat jar，没走构建。

## 仍然挂着的旧账（与本轮无关）

| 项 | 为什么还没做 |
| --- | --- |
| C4「关掉承载拍子的窗口，另一窗口靠 `ensure_armed` 兜底」 | 要两个窗口，本机只有单窗口 |
| 两个工程各自等各自的 agent（`capture_waiting` 是进程级单例） | ~~已知缺陷，得改代码~~ **口径已改（2026-12-08）**：等待态的存储早已按工程根分表（`WaitKey` / `waiting_in(root)`），卡的是读侧——`post_view_message` 当时是广播，A 窗口推的状态 B 窗口也收到。上游 [PR #8425](https://github.com/l0ng-ai/openidea/pull/8425) 已改成按调用窗口投递（`0.1.59-nightly.20261207` 起），复测见 `20261208` 那份验收记录。**仍单例的是捕获会话本身**（`LIMITS.md` §25）：一次只盯一个应用 |
| B1 有一次拨号 3.58 s（其余 1.4–1.5 s） | 一次性离群，没有可复现路径 |
| 上游 #8379「新编辑器 gutter 图标 0 枚」 | **已修（2026-12-07，进 `0.1.59-nightly.20261207`）**：第 1 点 PR [#8391](https://github.com/l0ng-ai/openidea/pull/8391)（迟到后 1 s 重问、最多 3 次）、第 2 点 PR [#8450](https://github.com/l0ng-ai/openidea/pull/8450)（陈旧/失败在行内提示）。本行原记「宿主侧 50 ms 预算问题，等上游」，待 `20261208` 复测记录补读数 |

## 两条车道的真机验收（23:20–23:40）

合流后 master `904f7f0`，wasm `3,226,684 B`。门禁：fmt / clippy / lib 1873 / l11 701 / l16 619 / web 两项全绿。

### 等待态按工程隔离（`lane/waiting-per-project`）

单工程路径无回归：`capture.start (auto): dial took …`、`agent 通道 · 已收事件 1` 正常。
两工程互不顶掉这条**没在真机上验**——需要同时开两个工程，本轮没做；由单测
`two_projects_keep_their_own_waiting_state` / `clearing_one_project_leaves_the_other_waiting` 钉住。

### 视图重连后自动恢复捕获（`lane/capture-rearm`）

**A/B 没做出差别，这点必须记下来。**

| 版本 | 重载面板 iframe 后 | 日志 |
| --- | --- | --- |
| 修后（`904f7f0`） | `agent 通道 · 已收事件 1`，捕获仍在 | `capture-start (rearm): skipped: the retry ladder is already dialling` |
| 修前（`plugin.wasm.bak-before-rearm`） | **同样** `agent 通道 · 已收事件 1`，捕获仍在 | 无 `unknown WebSocket connection` |

也就是说：**用 CDP 重载面板页复现不出 22:47 那个症状**。当时那条
`capture: capture.ws.host_error … unknown WebSocket connection` 很可能是 IDE 把视图**销毁重建**
（而不是页面 reload）造成的，路径不同。本轮没有构造出「视图销毁重建」的场景。

结论：
- 修复本身**没有被真机证明必要**，但也没有回归；它的六道闸在真机上确认会正确短路
  （socket 还在答时 `skipped: the retry ladder is already dialling`）。
- 那个原始症状仍是**未复现、未定级**的观察，不该在对外材料里说成「已修」。

### 附带发现

agent 进程被杀后，捕获**直接变成「增强：未开启」**，不会退回「等待目标应用启动」的重试阶梯。
即重试阶梯只覆盖「一开始就没连上」，不覆盖「连上之后断了」。要不要补，另议。
