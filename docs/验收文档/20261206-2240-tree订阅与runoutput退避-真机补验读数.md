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

## 本轮没验掉的

- **agent 起来后能否自动接上**。要验这个得让宿主以 `java.agent` 方式启动目标应用
  （宿主负责注入 agent 与配置）。本轮试过两种手工路径都不成立：
  - `jshell -J-javaagent:<jar>` 挂一个空 JVM → 12 秒内 `17890–17900` 无监听
  - `java -javaagent:<jar> -jar jpa-jar-model-demo-1.0.0.jar`（Spring Boot 2.6.3 / JDK 17，确实起了，
    监听 `8088` 并在跑 Hibernate 查询）→ agent **零日志、零监听**
  - agent 清单是 `Premain-Class: cn.song.mybatisplus.sqlvis.agent.AgentShim`，加载了但没动作，
    推测它需要宿主注入时带的参数。插件源码里没有 `javaagent` 字样（`grep -rn javaagent src/` 为空），
    说明这段由宿主 `binaries.java.agent` 负责 —— 手工复现不了。
  - **结论**：这项仍然待验，需要一个能从 IDE 里以 agent 方式启动的应用。
- 顺带确认：本机没有 maven（`mvn` 不在 PATH，`~/.m2/wrapper` 无），`mybatis-plus-demo` 只有
  `target/classes`（87 个 class）没有 fat jar，所以起不来。

## 仍然挂着的旧账（与本轮无关）

- C4「关掉承载拍子的窗口，另一窗口靠 `ensure_armed` 兜底」—— 需要两个窗口
- 两个工程各自等各自的 agent（`capture_waiting` 是进程级单例）—— 需要两个工程
- B1 有一次拨号 3.58 s（其余 1.4–1.5 s）—— 原因未查
- 上游 #8379「新编辑器 gutter 图标 0 枚」—— 我们这侧没修，等上游
