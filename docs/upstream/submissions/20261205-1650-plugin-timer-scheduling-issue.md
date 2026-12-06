# 提交稿：插件缺少「定时器 / 延迟调度」原语，退避重试只能由面板页硬轮询

> 状态：**已提交** —— issue [#8195](https://github.com/l0ng-ai/openidea/issues/8195)（2026-12-05 16:52 Asia/Shanghai）
> 上游回应（2026-12-05 18:55）：**认同方案 B**（一次性 `schedule` / `cancel`，经 `other` 投递带 `id`），作为 1.x 内的增量加入，
> 并接受本文列的约束（最小间隔、在飞上限、同 `id` 替换、停用/卸载/关工程自动取消、到点唤醒空闲插件）；
> 同时建议先把面板轮询改成「上一次返回后再排下一次」—— 该条已在 master 落地（`1665608` / `e32b0c6` / `fa1cd8f`）。
> **已实现并关闭（2026-12-05 22:31）**：PR [#8239](https://github.com/l0ng-ai/openidea/pull/8239) 合并（`3f74972f11cc`），
> 作为**插件 API 1.21（尚未随版本发布）**：`host::schedule(id, after_ms)` 250 ms–24 h、每插件最多 16 个待触发、
> 同 id 替换、`host::cancel_schedule(id)`、`Event::Timer(id)` 按调用所属窗口送达、无需额外能力；
> 插件需声明 `engines.openidea = "^1.21"`，SDK 带 `MockHost::timers()` / `fire_timer(id)`。
> 我们的下一步：等带它的 nightly 出来后把捕获重试切过去，再把 A/B 读数交回。
> 回复稿 `docs/upstream/submissions/20261205-2245-plugin-timer-scheduling-reply-v2.md` **已发**
> （[issuecomment-7440206351](https://github.com/l0ng-ai/openidea/issues/8195#issuecomment-7440206351)，2026-12-05 23:11 Asia/Shanghai）；
> 旧回复稿 `20261205-1910-plugin-timer-scheduling-reply.md` 已作废
> 运行实例：OpenIDEA `0.1.58-nightly.20261204`（Windows，WebView2）
> 插件：MyBatis SQL Visualizer `songrenshuo.mybatis-sql-visualizer` `2026.12.5`（`engines.openidea = "^1.20"`）
> 影响面：任何需要「过一会儿再试一次」的插件——连接重试、端口探测、文件 tail、状态轮询、去抖
> 结论先行：现在只能让**面板网页**用 `setInterval` 硬轮询；实测在宿主繁忙时会把用户的点击排到 **22–32 秒**之后才生效

---

## 标题

[Feature] 给插件一条「定时器 / 延迟调度」原语（`set-interval` 或一次性 `schedule`），让重试与轮询不必由面板页硬轮询

## Environment

```text
宿主: OpenIDEA 0.1.58-nightly.20261204（Windows，WebView2）
插件 API: 1.20
插件: songrenshuo.mybatis-sql-visualizer 2026.12.5（wasm 组件，沙盒）
相关能力: process:java、net:127.0.0.1（回环，客户端）、events
```

## 一、问题：插件（wasm）没有任何时间维度

插件能做的事只有两类：**响应宿主事件**（编辑器/文件/版本控制）和**响应命令**。`wit/*.wit` 与 SDK 里都没有
interval/timer/schedule 一类原语。于是任何「过 N 秒再试一次」都只能：

1. 由面板网页 `setInterval` 发 `{op:'capture-retry'}`；
2. 或者什么都不做，等下一次事件碰巧到来。

第 1 条在我们这里直接造成了可观测的故障。

## 二、实测证据（同一个插件、同一台机器）

背景：增强捕获要连 agent 在回环端口上的 WebSocket。目标应用没起来时，面板处于「等待目标应用启动」，
需要周期性重试。当前实现是页面固定 2 s 一次，**不管上一条有没有处理完**。

一次被拒的拨号要花宿主约 **1.1 s**（单程握手预算），于是重试请求在命令队列里堆到用户点击前面：

| 条件 | 点击「停止捕捉」→ 面板重绘 |
| --- | --- |
| 等待 0.76 s 后点击 | < 500 ms |
| 等待 20 s 后点击，**抑制**重试投递（A/B 对照） | **1.6 s / 2.1 s** |
| 等待 20 s 后点击，**正常**投递（A/B 对照） | **22.4 s / 22.5 s** |
| 另一次（带打点 trace） | stop 在 **t+31.8 s** 才被处理 |

同一时期宿主队列往返（页面 `ready` 到下一帧状态）：空闲 **120 ms** → 1071 → 2041 → 2099 → 2155 → 2049 ms。
也就是说重试把队列占满后，**任何**用户操作都要排在这些重试后面。

另一条副作用：面板关闭/重连后重试就断了；而「目标应用起来了」这件事恰恰发生在面板没开的时候。

## 三、提案（两种形态，择一即可）

### A. `set-interval` / `clear-interval`

```wit
// 宿主 → 插件：注册一个周期性回调
set-interval: func(id: string, every-ms: u32) -> result<_, error>;
clear-interval: func(id: string) -> result<_, error>;
```

- 宿主在 `every-ms` 到点时调用插件导出的 handler（与现有事件回调同一条通道，带 `id` 区分）
- 插件停用/卸载/进程退出时自动清理
- 有下限钳制（例如 ≥ 250 ms）与合并（同一 tick 只调一次）

### B. 一次性 `schedule`（更适合做退避）

```wit
schedule: func(id: string, after-ms: u32) -> result<_, error>;
cancel: func(id: string) -> result<_, error>;
```

插件在回调里自己重算下一次间隔（2 s → 4 s → 8 s → 10 s 封顶），宿主只负责「到点叫醒我」。
这个形态对我们更合适：退避曲线是插件自己的策略，不该塞进宿主。

### 共同需要说清的点

1. **节流与配额**：单插件在飞定时器数量、最小间隔、每秒回调上限（防插件用定时器打满宿主）
2. **空闲合并**：编辑器空闲/窗口不可见时是否合并或降频
3. **生命周期**：插件停用、工程关闭、宿主退出时如何取消（必须保证不漏调、不悬空）
4. **可观测性**：宿主侧计数（注册数、触发数、被节流数），便于排查「为什么没按时叫醒」
5. **权限模型**：是否需要新能力名；若挂在 `events` 下，说明它对现有授权的影响

## 四、备选方案与否决理由

| 方案 | 为什么不够 |
| --- | --- |
| 页面 `setInterval`（现状） | 见 §二：把用户操作排在重试后面；面板关闭即断；插件无法感知节奏 |
| 插件在每个事件里检查「是否到时间」 | 没有事件就没有 tick；空闲工程上永不重试 |
| 宿主提供「重试命令」原语（deferred work） | 只解决重试一种场景，文件 tail、状态轮询仍无解；不如给通用时间原语 |
| 插件自己起线程/定时器 | wasm 沙盒里没有；也不该给 |

## 五、影响面

需要这条能力的插件不止我们一家：任何「连接外部进程/端口并等待其就绪」（调试器附加、语言服务器桥、
本地服务探活）、「跟随文件增长」（日志 tail）、「周期性刷新状态」的插件都会撞同一面墙。
对照 IntelliJ 平台有 `Alarm`/`ScheduledExecutorService`，VS Code 扩展宿主有 `setInterval`/`setTimeout`。

## 六、临时绕过（已上线，不阻塞本提案）

我们把页面轮询改成指数退避（2 → 4 → 8 → 10 s 封顶）+ 同一时刻只允许一条在飞，把点击延迟从 22 s 压回 2 s 级；
但这只是把「无界堆积」压成「有界堆积」，面板关闭后重试仍会断——根因仍在缺时间原语。
