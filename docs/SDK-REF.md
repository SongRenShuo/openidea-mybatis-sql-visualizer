# SDK API 速查（子代理必读）

> 权威只有两处：**SDK 源码** 与 **清单参考**。本文只是索引，签名不符时以源码为准。
> 本机路径（`Cargo.toml:20` 钉 `tag = "v0.1.63"`，`Cargo.lock:109` 钉 rev
> `7e204e15aed6c2305d36e565c8133a2b03639484`；该快照对应**插件 API 1.26**，2026-12-25 发布。
> cargo 已 fetch 到本地 checkout）：

```
SDK_SRC          = C:\Users\USER\.cargo\git\checkouts\openidea-7faf5f9c9e6a9886\7e204e1\sdk\rust\openidea-plugin\src
MANIFEST_REF     = C:\Users\USER\.cargo\git\checkouts\openidea-7faf5f9c9e6a9886\7e204e1\plugins\README.md
OFFICIAL_PLUGINS = （v0.1.61 起已移除，与上游 main 一致；旧快照见 df1af84）
```

> ⚠️ **别再引用 `...\30e72ff\`（v0.1.51，WIT 1.15.0）、`...\df1af84\`（v0.1.58，API 1.21）、
> `...\2ecabf4\`（v0.1.61，API 1.24）或 `...\71464ce\`（v0.1.62，API 1.25）**：那是旧基线，不含
> API 1.22–1.26 的 `ui.pick-at` / `webTabs` / `ui.message` / `documentIndexers.filenames` /
> `editor.refresh-line-markers` / `rendered-doc` provider / `renderedDoc.context` 菜单 /
> `contributes.documentSessions` / `net.start` / `tasks.begin-detached` / `call-budget()` /
> `program_state` 等。
> 记路径前先确认 checkout 是 `7e204e1`。`v0.1.61` 起的 checkout 里 `plugins/official/` 已不在
> （上游 main 之前已移除该目录）；做「官方插件怎么写」的取证只能引旧的 `df1af84` 快照，按弱证据处理。

`MANIFEST_REF` 里逐节写了 `plugin.toml` 的每个 `[[contributes.*]]`、能力风险分级、provider kinds、
视图字段、MCP 工具 schema、javaAgent、事件与预算。**写清单前先读对应小节**。

## 1 入口

```rust
pub trait Plugin: 'static {
    fn activate(&mut self, _ctx: &Context) -> Result<(), Error> { Ok(()) }
    fn deactivate(&mut self) {}
    fn run_command(&mut self, id: &str, ctx: &Invocation, arg: Option<&str>) -> Result<Option<String>, Error>;
    fn handle_events(&mut self, _events: &[Event], _ctx: &Invocation) {}
}
```

可选接口（`register_plugin!(Main, views, providers, indexing, mcp, ...)`，由主控加 token）：

| token | trait | 用途 |
| --- | --- | --- |
| `views` | `openidea_plugin::views::Views` | `[[contributes.views]]` 面板 |
| `providers` | `openidea_plugin::providers::Providers` | completion / definition / line_markers |
| `indexing` | `openidea_plugin::indexing::DocumentIndexer` | `documentIndexers` 图 |
| `mcp` | `openidea_plugin::McpProvider` | `[[contributes.mcpTools]]` |
| `diagnostics` | `openidea_plugin::diagnostics::DiagnosticsProvider` | 未保存文档诊断 |
| `injections` | `openidea_plugin::language_features::Injections` | mapper XML 内 SQL 注入 |
| `inlay_hints` | `openidea_plugin::inlay_hints::InlayHints` | inlay 提示 |

## 2 常用 host 函数（`openidea_plugin::host`）

> **全量口径（`7e204e1`，2026-12-25 逐条核对；上一基线 `71464ce` 为 3,452 行 / 124 个顶层 `pub fn`）**：
> `host.rs`（3,794 行）共 **134 个顶层 `pub fn`**（`host.rs:2462-3792`）+ 嵌套模块 `host::fs`（8 个）
> 与 `host::storage`（4 个），另有 `Project` 上 **53 个方法**（`host.rs:2121-2523`）、`Invocation` 上
> 6 个方法。**下面的清单只是高频子集**，缺什么请直接 grep `SDK_SRC/host.rs` 的 `^pub fn ` 与 `    pub fn `。

工程 / 窗口 / 上下文（`host.rs:2229-2243`、`:2636`）：

```rust
host::projects() -> Result<Vec<Project>, Error>
host::project_of(path: &str) -> Option<Project>
host::invoking_project() -> Option<Project>            // API 1.18：当前窗口的工程
host::open_project(path: &str, new_window: bool) -> Result<(), Error>
host::set_context(key: &str, value: impl Into<ContextValue>) -> Result<(), Error>  // 100 key/插件
host::remove_context(key: &str)
```

事件与定时（`host.rs:2467-2521`）：

```rust
host::subscribe(kind: EventKind) -> Result<(), Error>
host::unsubscribe(kind: EventKind)
host::subscribe_paths(kind: &str, globs: &[&str]) -> Result<(), Error>
host::subscribe_paths_with_options(kind: &str, options: &SubscriptionOptions) -> Result<(), Error>
host::watch_paths(paths: &[&str]) -> Result<(), Error>
host::schedule(id: &str, after_ms: u32) -> Result<(), Error>   // API 1.18，命令上下文里可 < 60 s
host::cancel_schedule(id: &str)                                // API 1.18
```

任务（`host.rs:2324-2337`）：`host::begin_task(title, cancellable) -> Task`，`Task::report(done, total: Option<u32>, message: Option<&str>)`、`Task::is_cancelled() -> bool`。
task 打开期间命令预算从 5 s 抬到 60 s，每次 report 续 fuel。

设置与能力（`host.rs:2061-2095`、`:2071-2078`）：

```rust
host::setting(key: &str) -> Option<String>
host::setting_bool(key) / setting_string(key) / setting_number(key: &str) -> Option<f64>
host::open_settings(page: Option<&str>) -> Result<(), Error>   // API 1.19，可直达子页
host::open_permissions() -> Result<(), Error>                  // API 1.19
```

输出 / 视图 / 编辑器（`host.rs:2020-2055`、`:2342-2460`、`:2753-2768`）：

```rust
host::log(level: LogLevel, message: &str)
host::notify(level, title, body) / host::notify_with_actions(level, title, body, &[NotificationAction]) -> Result<(), Error>
host::output_append(channel, text) / output_clear(channel) / output_reveal(channel)   // 32 通道 × 1 MiB
host::reveal_view(view: &str) -> Result<(), Error>
host::refresh_view(view: &str)                        // 注意：返回 ()
host::post_view_message(view: &str, message: &str) -> Result<(), Error>
host::set_view_badge(view: &str, badge: Option<&str>) -> Result<(), Error>   // API 1.18，无能力门槛，≤4 字符
host::set_console_rules(&[ConsoleRule]) / host::set_console_links(&[ConsoleLinkRule])  // links 是 API 1.21
host::open_editors() -> Result<Vec<OpenEditor>, Error>
host::open_editor(path, selection: Option<Range>) / host::open_editor_as_text(path, selection)
host::open_location(path: &str, line: u32, column: u32) -> Result<(), Error>
host::problems(path: Option<&str>) -> Result<Vec<FileProblems>, Error>
```

装饰 / 诊断（`host.rs:1912`、`:2772-2817`）：

```rust
host::publish_diagnostics(path: &str, items: &[Diagnostic]) -> Result<(), Error>
host::set_decorations(path, set, &[Decoration]) / set_markdown_decorations / set_styled_decorations
host::set_actionable_decorations(path, set, &[ActionableDecoration]) -> Result<(), Error>  // API 1.21
host::clear_decorations(set) / set_file_decoration / clear_file_decorations / set_file_note
host::set_file_icon(path, set, icon, tooltip) / set_file_icons(set, &[(String, String)])
```

交互对话框（`host.rs:2413-2437`、`:2622-2628`）——**只在命令 / 事件 / 代码动作里可用**：

```rust
host::pick(title, &[PickItem]) -> Result<Option<String>, Error> / pick_many(...) -> Result<Option<Vec<String>>, Error>
host::input(prompt, Option<&str>) / input_multiline(prompt, Option<&str>) -> Result<Option<String>, Error>
host::confirm(title, body) -> Result<bool, Error>
host::pick_file(title, &FileDialog) / pick_directory(title, Option<&str>)
host::copy_to_clipboard(text) -> Result<(), Error> / read_clipboard() -> Result<ClipboardContent, Error>
host::open_url(url) -> Result<(), Error>
host::locale() -> String
```

进程 / 网络 / 密钥 / 平台（`host.rs:1919-1928`、`:2101-2224`、`:2700-2735`、`:2903-2935`）：

```rust
host::run_process(program: &str, args: &[String], stdin: Option<&str>) -> Result<ProcessOutput, Error>
host::run_command(cmd: &Command, project: Option<&Project>, stdin) / run_captured(cmd, project, stdin, options)
host::start(cmd, project) -> Result<Child, Error> / start_stream(cmd, project, options)  // Child::poll/write/kill
host::fetch(&HttpRequest) -> Result<HttpResponse, Error> / fetch_stream(...) -> ResponseStream  // 需 net:<host>
host::secret_set(name, value) / secret_is_set(name) -> bool / secret_delete(name)   // 需 secrets
host::ipc_connect(name: &str) -> Result<Connection, Error>                          // 需 ipc:<path>
host::begin_loopback(path: &str) -> Result<Loopback, Error>                        // 最多 2 个监听器
host::execute_command(id: &str, arg: Option<&str>) -> Result<Option<String>, Error> // 需 ide.commands，≤8 层嵌套
host::mcp_stdio_command() -> Option<Vec<String>>
host::extension_contributions(point: &str) -> Result<Vec<Contribution>, Error>
host::fork_agent_session(agent, session_id, cwd) -> Result<String, Error>   // API 1.18，需 agents
host::start_agent_task(&NewTask) -> Result<String, Error>                   // API 1.21，需 agents
```

`host::fs`（`host.rs:2532-2592`，工程外路径需 `fs.read:<path>` / `fs.write:<path>`，`plugin_dir()` 免授权）：

```rust
host::fs::plugin_dir() -> Result<String, Error>
host::fs::read_file(path) -> Result<String, Error> / read_bytes(path) -> Result<Vec<u8>, Error>
host::fs::stat(path) / read_dir(path)
host::fs::write_file(path, text) / write_bytes(path, &[u8])     // 16 MiB 上限、原子写
```

> ⚠️ 旧版本文写的 `host::read_file` / `host::write_file` **不存在**，正确写法是 `host::fs::*`。

`host::storage`（`host.rs:2594-2605`，64 MiB/插件，实测 Windows 上一次 get **300–400 ms**）：

```rust
host::storage::get(key) -> Result<Option<String>, Error>
host::storage::set(key, value) / delete(key)
host::storage::keys(prefix) -> Result<Vec<String>, Error>
```

`Project`（`host.rs:1626-1930`，全部是 `Result<_, Error>`）：

```rust
project.root() -> String                        // 需 project.read
project.read_file(path) / read_bytes(path) / document(path) -> Document / exists(path) / stat(path)
project.write_file(path, text)                  // 需 project.write
project.apply_document_edits(path, version, &[TextEdit]) -> u64    // 需 editor.write
project.find_files(glob, limit) / symbols(query, limit) / search_text(&TextQuery, limit)   // 命中 ≤10,000
project.generation() -> u64                     // API 1.18
project.run_process(program, args, stdin)
project.notify(level, title, body, &[NotificationAction])
```

- 数据库（`host.rs:1626-1690`，`database.schema` / `database.query` / `database.sources`）：
  `database_table_schema(&DatabaseTableRef)`、`database_schemas(source_id)`、`database_tables(source_id, schema)`、
  `database_execute_query(source_id, sql, max_rows: Option<u32>)`（API 1.21，只读、已连接源、钳 1..=1000）、
  `database_open_console(source_id, sql, schema)`、`database_open_table_data(&DatabaseTableRef)`、
  `data_sources()`、`connected_data_sources()`、`upsert_data_source(&PluginDataSource)`、
  `remove_data_source(id)`、`set_data_source_credential(id, password)`、`connect_data_source(id)`。
- LSP 语义（`host.rs:1691-1726`，`code.semantics` 只放行这 6 个只读方法；`language_server_*` 需 `lsp:<server>`）：
  `lsp_definition(path, Position)`、`lsp_type_definition`、`lsp_implementations`、
  `lsp_references(path, at, limit)`、`lsp_hover_info(path, at) -> Option<String>`、
  `lsp_document_symbols(path)`；`language_server_request(server, method, params)` / `language_server_notify(...)`。
- 构建 / VCS（`host.rs:1736-1790`，需 `build.read` / `vcs.read`）：
  `build_dependencies(module)`、`sdks(kind)`、`artifacts()`；`vcs_log(path, limit)`、`vcs_blame(path)`、
  `vcs_diff(path, against)`、`vcs_status()`、`vcs_remotes()`、`vcs_roots()`、`vcs_repository_at(path)`、`vcs_fetch()`。

`host::WebSocket`（`host.rs:1970-2005`）——宿主拥有的 WSS 传输，纯二进制：

```rust
host::WebSocket::connect(&project, &WebSocketRequest { url, headers: Vec<(String, String)>, subprotocol: String })
   -> Result<WebSocket, Error>
ws.id() / ws.send(&[u8]) / ws.drain(limit) -> WebSocketBatch { messages: Vec<Vec<u8>>, closed: bool } / ws.close()
```

`Invocation`（`host.rs:1590-1618`）：

```rust
ctx.project() -> Option<Project> / ctx.editor() -> Option<TextEditor>
ctx.selected_paths() -> Vec<String>
ctx.git_action_context() -> Option<GitActionContext>     // API 1.21，需 vcs.read
```

**预算不等式（写之前先算）**：命令 / 激活 **5 s**、task **60 s**、provider **50 ms 软 / 500 ms 硬**、
fuel **≈5·10⁹ 指令/调用**、内存 **256 MiB**；一次 `host::fetch` 或 `host::storage::get` 就是 **300–400 ms**，
所以一个 5 s 命令里最多塞十几次宿主调用。数字与出处见 `docs/能力档.md` §1。

## 3 视图（L5）

```rust
trait Views {
    fn render(&mut self, view: &str, viewport: Option<Viewport>, ctx: &Invocation) -> Result<View, Error>;
    fn handle(&mut self, view: &str, event: ViewEvent, ctx: &Invocation) -> Result<(), Error> { Ok(()) }
}
```

`View::new(Body)`；`Body::Table` / `Body::sortable_table` / `Body::Fields` / `Body::Html`;
`Button::new(id, label)`、`View::status`、`View::message`。web 视图用 `host::begin_loopback`
起本地页 + `post_view_message`/`refresh_view` 推送（页面侧 `window.openidea`）。CSP 内不得外链。

## 4 导航/注入（L6）

```rust
trait DocumentIndexer { fn index(&mut self, doc: &Document) -> Edges; }   // Edges{definitions,references,aliases,markers}
trait Providers { definition / line_markers / completion / code_actions }
trait Injections { fn injections(&mut self, doc: &Document) -> Vec<Injection>; }
```

`DocumentIndexer::Document` 带 `path/text/symbols`；`Anchor{key, range}`、`Alias{prefix,target}`。
导航默认关：设置键 `nav.enabled=false`，provider 内先读设置再返回空。

## 5 MCP（L9）

```rust
pub trait McpProvider { fn call(&mut self, tool: &str, arguments: &str, ctx: &Invocation) -> Result<String, Error>; }
```

`[[contributes.mcpTools]]`：`name`、`description`、`inputSchema`（包内 JSON Schema 路径）、
`readOnly`、`destructive`。结果 JSON 必须带 `confidence`；`partial` 不得伪装 `exact`。

## 6 置信度与本地化

- 渲染结果一律 `confidence: "exact" | "partial" | "unresolved"`；`unresolved` 不出 SQL。
- 纯逻辑层只返回 `message_key`（如 `perf.leading_wildcard`）与结构化数据，文案由 `src/i18n.rs` 映射。
- 新增文案键写 `docs/registration/<lane>.md`，不要改 `locales/*.json`。

**为什么运行时键不能进 `locales/*.json`（2026-11-27 实测核清）**：上游 `plugins/README.md`
「Plugin locales」一节写明，catalog 是「**英文源文本** → 译文」的映射（例：`{"Count Words": "Compter les mots"}`），
由 IDE 应用到清单里命令/视图/编辑器/设置/文件模板的标题与 tooltip；而「插件自己产生的文本
（通知、错误消息、`html` body、cell data）**不翻译**，要读 `host::locale()` 自己做」。

`view.logs.title` 这类点号键是本仓的运行时 messageKey，由 `src/i18n.rs` 的 `TABLE` 翻译，IDE 的 catalog 不会匹配它们。
实测该文件 282 个键里有 212 个是这种死键（约 75%），另有 87 个 `TABLE` 键在 `locales` 里缺失、6 条文案与 `TABLE` 不一致。
`openidea-plugin check` 只校验「catalog 是 string→string 的对象」，不查键是否可达，所以这批死数据一直没被发现。
结论：**新文案只进 `src/i18n.rs` 的 `TABLE`**；`locales/*.json` 是否需要清理是独立议题，别在功能车道里顺手改。

## 7 门禁

```
export PATH="/c/Users/USER/.cargo/bin:$PATH"
cargo fmt --all --check
cargo test <module>            # 只跑自己模块；不跑全量、不跑 clippy、不 clean
# 需要组件校验时只跑一次：
openidea-plugin build . && openidea-plugin check .
```

不做：`cargo clippy --all-targets`（CI 权威）、`cargo test` 全量、`git add -A`、push。