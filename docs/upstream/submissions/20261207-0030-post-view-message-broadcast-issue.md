# `post_view_message` 没有 client 参数：同一个 view 的多个窗口只能收到同一份状态

> 状态：**已提**（2026-12-07 00:36 Asia/Shanghai）→ https://github.com/l0ng-ai/openidea/issues/8420
> **已修复（2026-12-07，进 `0.1.59-nightly.20261207`）**：PR
> [#8425](https://github.com/l0ng-ai/openidea/pull/8425)（merge `3dd6c76`）按本 issue 的方案 (a) 在宿主层
> 落地——`HostApi::post_view_message` 加 `client: Option<&str>`，与 `open_terminal` / `reveal` / `set-badge`
> 同一套投递：窗口命令/事件里推送只到那个窗口的 view，无窗口上下文（`activate`、后台任务）仍按广播发。
> 签名没变（`views.wit` 只补注释），API 1.21 的包不受影响；`behind_by=0`。`docs/LIMITS.md` §36 据此销账。
> 环境：OpenIDEA `0.1.58-nightly.20261205`，插件 API 1.21，Windows / WebView2

## 一句话

`host::post_view_message(view, message)` 的宿主实现是 `sink.emit(None, event)` —— **不带 client**，
所以对同一个 view id，一次推送会发给**所有窗口**。插件因此无法让两个窗口的面板显示不同的状态。

## 事实

`crates/ide-host/src/plugins/api.rs:3305`：

```rust
fn post_view_message(&self, view: &str, message: String) -> Result<(), HostError> {
    // …declared 检查…
    let event = PluginEvent::ViewMessage { plugin_id: self.id().to_owned(), view: view.to_owned(), message };
    self.shared.sink.emit(None, event);   // ← None：广播
    Ok(())
}
```

同一个文件里的 `open_terminal` 是**带 client** 的：

```rust
fn open_terminal(&self, client: Option<&str>, title: String, …) {
    let event = PluginEvent::OpenTerminal { … };
    self.shared.sink.emit(client, event);   // ← 按窗口
}
```

也就是说宿主有按窗口投递的能力，只是视图推送这个 API 没开这个口。

## 真机读数（两个工程、两个窗口）

插件这边把「等待目标应用启动」的状态按工程根分表存好了，每个窗口应该显示自己那份。
实测在 A 窗口点一次「启用增强捕获」，两个窗口收到的 `capture_waiting` **逐拍相同**：

| 采样 | A 窗口 attempts | B 窗口 attempts |
| --- | --- | --- |
| 点后 6 s | 2 | 2 |
| 12 s | 29 | 29 |
| 18 s | 29 | 29 |
| 24 s | 30 | 30 |

（读数是把两个面板的 `window.addEventListener('message')` 原始帧抓下来解析的，不是看页面文案。）

## 为什么插件侧绕不过去

- payload 里塞工程根没用：payload 是**同一份**，两个窗口收到的一模一样。
- 让页面自己过滤也没用：面板 URL 是
  `http://openidea-plugin.localhost/<pluginId>/<packageHash>/web/log-panel.html`，**不含工程**，
  页面没有任何办法知道自己属于哪个工程。
- `host::invoking_project()` 能给出「这次调用属于哪个工程」，但它决定的是**内容**，不是**收件人**。

## 想请你们定的

- **a)** 给 `post_view_message` 加一个 `client: Option<&str>` 参数（与 `open_terminal` 对齐），
  `None` 保持现在的广播语义，向后兼容。
- **b)** 另开一个 `post_view_message_to(client, view, message)`，老函数不动。
- **c)** 如果你们认为「一个 view 就该只有一份状态」，那也请明确写进文档——
  那插件就只能接受「多窗口共享一套面板状态」，我们会据此调整 UI（比如面板里不再声称是「本工程的」状态）。

## 一个相关问题

同一批读数里还看到：面板的「N 秒后重试」不是活倒计时，只在状态变化时才更新。
这条不确定是设计还是漏了，如果你们觉得该动我另开一条，不混在这条里。
