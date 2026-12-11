# T-multiwindow-log-panel-isolation 开发计划

- 立项：2026-12-11 10:15（UTC+8）
- 来源：用户真机报告「A 窗口的运行项目被 B 窗口的 SQL 面板捕获到了」+ 调研报告 `.local/isolation-investigation.md`
- 目标：两个 IDE 窗口的 SQL 日志面板各自只看自己项目的捕获，互不串味

## 1 根因（调研已查实，均带 file:line）

三层叠加，缺一不可：

1. **单 store**：`src/views/log_panel/state.rs:362` `static STORE: OnceLock<Mutex<Store>>`，`Store` 无 project 字段（`:255` 起）
2. **单 view id + 广播投递**：`src/views/log_panel/mod.rs:80` `pub const VIEW_ID: &str = "sqlv-logs"`（常量）；
   `push_state()`（`:625`）→ `:641 post_view_message(VIEW_ID)` → `api.rs:4182/4189 emit(None)` →
   `src-tauri/.../plugin.rs:52` 的 `None => subs.retain(每个窗口都发)`，`types.rs:467-470` 明写 `None = broadcast`
3. **载荷无项目标识**：run-output 事件 `run_output.rs:147 {run_id, config_id, stream, text}`，宿主同四字段
   （`ide-plugin/types.rs:460`），**没有 root**；`run_output.rs:621/625/746` 的 feed 直接 `append_text` 进共享 store

附带同源问题：
- agent session 是**进程级单例**：`bridge.rs:995 static SESSION: OnceLock<Mutex<Option<Session>>>`；
  只有等待表按项目（`bridge.rs:1535 by_key`）
- `AUTO_START`（`capture_start.rs:782`）/ `console_capture_on` 也是进程级 → 一个窗口「停止」停全局

## 2 修法（本次范围：插件侧根治）

### 必做核心

| # | 改动 | 位置 | 说明 |
| --- | --- | --- | --- |
| I1 | **`STORE` 改成按项目键化**：`HashMap<WaitKey, Store>`（或 `HashMap<String, Store>`，key 用 `normalize_root`） | `state.rs:362` 及所有访问点 | 不做这条，后面都是给错数据贴别人的名字 |
| I2 | **所有写入点带上它自己的 project root**：`run_output` 的 feed、`bridge` 的 `append_text`、日志导入、命令写入 | `run_output.rs:621/625/746`、`bridge.rs:661/2101`、`log_panel/mod.rs` 的写入函数 | 写入函数签名加 `root: &str` 或 `&WaitKey` |
| I3 | **`build_state` 加 `projectRoot`** | `log_panel/mod.rs:227` | 页面据此判断这一帧是不是自己的 |
| I4 | **页面握手学自己的 root**：`ready` 带随机 token → 插件回一条带 root 的 identify 消息 → 页面记住 root，只 `applyState` 匹配 root 的帧 | `log_panel/mod.rs:1121`（ready 处理）+ `web/log-panel.html` 的 `onMessage` | `views.wit:198 post-message` 没有窗口参数，只能靠 token 认领 |

### 顺手（同源，避免只修一半）

| # | 改动 | 说明 |
| --- | --- | --- |
| I5 | `console_capture_on` / `AUTO_START` 的停止意图按项目键化 | 现在一窗「停止」停全局 |
| I6 | `probe_if_due` 的等待闸在键化后仍要正确（用 `of_ctx(ctx)` 或 `any_waiting`） | 已在 T-capture-budget-and-port-hints 改过，键化后复查 |

### 明确不做（留给宿主）

- `views.post-message` 加 `client` 参数并 `emit(Some(client))`
- `run-output` 载荷加 `root`
- 这两条是长期正解，但要动 `PluginApi` 构造与宿主 API，另立上游提案

## 3 验收判据

### 单测（`cargo test --lib`）

- `a_run_in_one_project_does_not_fill_another_projects_store`：向 root A 写一条，root B 的 state 行数为 0
- `build_state_reports_its_own_project_root`：A/B 的 state `projectRoot` 各自正确
- `a_panel_identifies_itself_and_ignores_other_roots`：页面侧握手协议（host 发 identify，页面只应用匹配 root 的帧）——若页面逻辑难单测，至少断言 host 侧的 identify 消息内容
- `stopping_capture_in_one_project_does_not_stop_another`：I5

**反向验证**：I1-I4 分别临时回退，对应用例变红；还原后变绿。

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

两个窗口同开各一个面板：
1. 只在 A 窗口运行应用 → A 面板有行、B 面板**行数不变**
2. B 面板状态行与 B 的项目一致（pid/端口属于 B 自己）
3. 在 A 点「停止」→ B 的捕获态不受影响（I5 验收）

## 4 分工

- 子智能体：只改 `src/`、`web/`（页面握手必须改）与单测；**不重启 IDE、不提交、不 push**。
- 主智能体：真机 CDP 复验，读数回填本计划与验收记录。

## 5 实施读数（2026-12-11 12:2x，主会话复核）

### 5.1 门禁（全绿）

| 项 | 读数 |
| --- | --- |
| `cargo fmt --all --check` | exit 0 |
| `cargo test --lib` | **2100 passed / 0 failed / 5 ignored**（62.5s） |
| `cargo clippy --all-targets -- -D warnings` | No issues found |
| `node scripts/check-web-syntax.mjs` | ok: 6 web script(s) parse |
| `node scripts/check-web-contract.mjs` | ok（100 op / 438 id / 6 条高亮接线） |
| `openidea-plugin build .` | ok |
| `openidea-plugin check .` | ok |

### 5.2 新增守卫（4 条，全绿）

- `a_run_in_one_project_does_not_fill_another_projects_store`（state 层：A 的行不进 B 的表）
- `build_state_reports_its_own_project_root`（帧自带 root，且只带自己的行）
- `a_panel_identifies_itself_and_ignores_other_roots`（`identify` 回包带 token + root）
- `stopping_capture_in_one_project_does_not_stop_another`（I5 停止键化）

### 5.3 收口时修掉的两个真缺陷

1. **`marker()` 自死锁**：`if let Marker::Unread = auto_start_slot().marker { … auto_start_slot()… }` —— Rust 2021 下 `if let` 的临时 `MutexGuard` 活到整块结束，块内二次取同一把非重入锁 ⇒ 测试 `a_slow_storage_read_does_not_spend_the_auto_budget` 挂死 20s+。改为先 `clone` 出当前值、离开作用域后再读/写。
2. **测试辅助顺序**：`capture_open_log` 的 `host_with_store_lock()` 先 `reset_for_tests()` 后 `MockHost::install()`，而 reset 里的 `store()` 会走 `WaitKey::here()` → `host::invoking_project()` ⇒ 报 “no mock host”，该模块 13 例全红。改为先 install 再 reset（与 `log_panel::test_host` 同序）。

### 5.4 真机 CDP 读数（双窗口）

两窗口各一个面板（`iframe` 两条 target，parent 分别是 `visualizer-demo` 与 `mybatis-plus-demo`）。

| 窗口 | `identify`/`state.root` | 行数 |
| --- | --- | --- |
| visualizer-demo | `f:/code/…/visualizer-demo` | 0（`已扫描 0 行`） |
| mybatis-plus-demo | `f:/code/…/visualizer-demo/mybatis-plus-demo` | 1（`已扫描 18 行`） |

只在 `mybatis-plus-demo` 触发运行，另一窗口全程 0 行、root 仍是自己的 ⇒ **隔离成立**。

### 5.5 探针坑（供下次复用）

- `state` 的 `projectRoot` / `rows` 是**顶层字段**，不是 `status.projectRoot` / `status.rows`；读错路径会得到 `undefined`，看起来就像“rows 恒 0”。
- 页面在加载时发一次 `{op:'ready'}`；**不要手工伪造 `ready` 做探针**——它会跑 `rearm_after_view_rebuild` 重置 store，读数会被自己打乱。
- `Page.reload` 会替换整个 JS 上下文，`Runtime.evaluate` 装的 hook 随之丢失；要跨重载观测得用 `Page.addScriptToEvaluateOnNewDocument`。