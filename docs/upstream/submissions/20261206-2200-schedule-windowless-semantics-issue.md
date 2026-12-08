# `events.schedule` 对「无窗口的调用」语义未定义：`activate` 里 arm 的 timer 会以 `workspace_root = None` 投回插件

> 状态：**已提**（2026-12-06 22:14 Asia/Shanghai）→ https://github.com/l0ng-ai/openidea/issues/8390
> **已定稿（2026-12-07，进 `0.1.59-nightly.20261207`）**：维护者裁定**保持现有行为**，PR
> [#8550](https://github.com/l0ng-ai/openidea/pull/8550)（merge `52498b4`）把语义写进 `wit/events.wit`
> 的 `schedule` 注释并补了宿主测试：`schedule` 冻结发起调用时的上下文——窗口命令/事件里 arm 的到点按那个
> 窗口投递（`client`、`project()` 都有），无窗口调用（`lifecycle.activate`、`scheduled`、另一个无窗口的
> timer）里 arm 的是**全局 timer**，到点 `client` 与 `workspace-root` 都是 `none`，即使开着工程窗口。
> 不拒绝无窗口 timer（插件本身是全局的）；要按工程定时就在窗口命令或 `project-opened` 里 arm。
> 本仓口径：`sqlv.capture-retry` 由窗口命令 arm，因此到点仍带工程上下文，无需改动。
> 环境：OpenIDEA `0.1.58-nightly.20261205`（提交 `593875bef`，Windows / WebView2），插件 API 1.21
> 前情：`#8195` 已按 COMPLETED 关闭（`#8239` 实现了 `schedule` / `cancel_schedule`）。这条**不是**要求重开，
> 是那个 API 落地后暴露出来的一个**语义缺口**——功能本身工作正常，缺的是「调用不服务于任何窗口时会发生什么」的定义。

## 一句话

`schedule` 会把发起调用的窗口 label 冻结进 `Timer`。`activate` 里没有窗口，于是 client 是 `None`；
宿主照常接受、照常到点投递，但投回来的是一条 **`client: None` / `workspace_root: None`** 的 invocation，
插件侧拿不到工程。这件事在 WIT 文档里没有定义，在宿主测试里也没有覆盖。

## 事实（每跳都可点开，`v0.1.58-nightly.20261205`）

1. **`schedule` 冻结发起调用的 client**
   `crates/ide-plugin/src/wit_host.rs:1910` 取当前 invocation 的 client，`crates/ide-host/src/plugins/api.rs:3874`
   把它存进 `Timer { id, due, client }`。

2. **`activate` 没有窗口，所以 client 必为 `None`**
   `crates/ide-plugin/src/runtime.rs:2393` 用 `Invocation::default()` 调 `activate`；
   激活拿到的 `Context` 只有 `plugin-id / plugin-version / api-version / capabilities`，没有窗口（`wit/types.wit:83-90`）；
   `start()` 的预激活也显式传 `None`（`crates/ide-host/src/plugins/mod.rs:3261`）。

3. **宿主接受这种 timer，不报错**
   `api.rs:3864-3876` 只在「client 已关闭」或「超过 16 个」时报错，`client == None` 一路 `Ok`。

4. **到点照常投递，投到 `(plugin, None)` 队列**
   宿主自己的泵线程无条件运行（`crates/ide-host/src/plugins/remote_host.rs:325` 起，`459-476` 每 250 ms 一拍），
   到期按冻结的 client 入队（`mod.rs:2373-2384`）。`flush_events_at` 遍历的是**全部队列键**，没有 `client.is_some()` 的门。

5. **交付时 `workspace_root` 由 client 推导，于是也是 `None`**
   `mod.rs:2686-2693`：`workspace_root: client.as_deref().and_then(|c| self.shared.project_of(c))`。
   插件侧 `invocation.project()` 因此返回 `none`（`wit_host.rs:1476-1482`）。

6. **这其实是宿主既有的设计，只是没写进 `events.schedule` 的文档**
   `on-schedule` 的周期激活就是硬编码投到同一个 `(plugin, None)` 队列（`mod.rs:3010-3018`）。
   所以「无窗口投递」本身是自洽的；缺的是 `wit/events.wit:96-105` 只承诺了
   「arrives … in the window of the call that scheduled it」，对「没有这个窗口」完全没说。

7. **这个场景没有测试覆盖**
   `crates/ide-host/tests/integration/plugin_timers.rs` 的用例全部是 `client: Some("main")`。

## 我们的真机现象（说明它不是纸面问题）

插件有个设置「启动工程时自动开始捕获」，开着时 `activate` 里会 arm 第一拍。结果：

- 面板停在「等待目标应用启动 · N 秒后重试」，**94 分钟零拨号**，宿主帧 0 条
- 目标应用（javaagent）已经在端口监听，仍然 0 次拨号
- 用户点一次「停止捕捉」再「开始捕捉」（有窗口的调用）→ **0.12 s 接上**
- 但档位确实从 2 s 爬到了 10 s —— 这说明**拍子是到了的**，只是每一拍都在「先取工程」那一步返回

我们自己的那一半已经修了（不在 `activate` 里 arm、失败落日志）。剩下这一半是语义问题。

## 想请你们定的（三选一，都行）

- **a) 写进文档**：在 `events.wit` 里明确「无窗口的调用会被接受，并以 `client: None`、`workspace_root: None`
  的 invocation 投递」。不改代码，但插件作者能据此写对。
- **b) 让 timer 带上 arm 时的工程**：`Timer` 除了 client 也记 `workspace_root`，无窗口拍子仍能定位工程。
  对我们这种「进程级、不绑窗口」的等待态最友好。
- **c) 直接拒收**：无窗口时 `schedule` 返回一个可判定的错误，让插件能显式回退到页面驱动。

## 附带一处（可独立处理，不必和上面绑在一起）

`flush_events_at` 在 `deliver` **之前**就把队列 `remove` 掉了（`mod.rs:2585-2588`），
而 `deliver` 在两种情况下静默 `return false`：该插件 `pending` 非空（`2682`）、`ensure_active` 失败（`2685`）。
这两条路径上的事件会被**永久丢弃，且没有任何日志**。定时器事件也走这条路。
