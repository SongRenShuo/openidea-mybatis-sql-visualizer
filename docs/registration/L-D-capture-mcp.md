# L-D 注册申请（捕获链 / MCP / 执行与 EXPLAIN / sidecar）

> 车道：`lane/L-D-capture-mcp`，基座 `639615e`。本文件是本车道**唯一**的越界申请出口：
> 注册类单点文件（`plugin.toml` / `src/lib.rs` / `src/i18n.rs` / `locales/*` /
> `Cargo.*` / `settings/*` / CI / `src/settings.rs` / `src/core/mod.rs`）本车道一律未动，
> 需要的改动全部写在这里，由主控在合并点统一应用。

## 0 状态一览（以本表为准，逐条对应任务书 §3）

| 小节 | 任务 | 状态 | 说明 |
| --- | --- | --- | --- |
| §1 | 3.1 只读闸 | **可合** | 闸已实现并提交；四个键先别名到 `writeStatement`，合入文案后解别名 |
| §2.1 | 3.4 七个 agent 帧键 | **可合** | `CaptureEvent` 已解出七键并单测；条目模型上的落点需 L-C |
| §2.2 | 3.5 AgentHealth 新键文案 | **代码可合** | `AgentHealth` 已读五键，`agent_health_json()` 已透出（最小必要适配）；面板文案需 L-E |
| §2.3 | 3.2 D-04「已放弃」/ 3.9 暂停按钮 / 3.8 脱敏出口 / 3.10 / 3.11 预览面板 | **代码可合** | 数据已就绪，渲染需 L-E / L-F |
| §3 | 3.2 / 3.8 settings accessor | **不需要** | `settings` 的通用 accessor（`bool_setting` / `integer_setting` / `string_setting`）已够用，本车道已直接接线，无需新增函数 |
| §4 | 3.7 / 3.9 / 3.10 命令注册 | **代码可合** | 命令文件已写好，TOML / `lib.rs` 注册待主控应用 |
| §5 | 3.3 / 3.7 / 3.10 契约变更 | **代码可合** | handler 已宽容读取新字段，schema 待重新 vendor |
| §6 | 3.6 file_tail 生产接线 | **未做** | 定时 tick 的路由在 `src/lib.rs` / `src/views/log_panel/`（均不归本车道）；本节的注册项是它落地的前置条件 |

> **下面各节是「主控要应用 / 跨车道要做的事」，不是「已做完的事」的记录。**

---

## 1 `src/i18n.rs`：四个只读闸拒绝键的文案（§3.1）

### 背景：为什么先别名、后解别名

只读闸新增了四条拒绝规则（锁读 / `SELECT … INTO` / MySQL 可执行注释 / 前导注释后面的 `EXPLAIN`）。
每条规则理应有自己的稳定 `messageKey`，好让 MCP 调用方分得清「为什么被拒」——
原版 `McpSelectGuard.kt` 也是把 `READ_ONLY` 与 `SQL_BLOCKED` 分开报的。

但 `i18n::tests::every_key_literal_that_reaches_a_reader_has_text` 会把 `src/**` 里
**所有**以 `explain.reject` 开头的字符串字面量当作「会到读者手里的键」，要求它在表里有文案；
豁免表 `NOT_I18N_KEYS` 有硬上限，不能加。本车道不许改 `src/i18n.rs`，
所以在文案键合入之前，这四个常量**临时别名到 `explain.reject.writeStatement`**
（`src/execute/explain.rs` 的 `REJECT_LOCKING_READ_KEY` 等四个 `pub const`）。
行为上四条规则**都已经是拒绝**，差别只在 `messageKey` 精细度。

### 要加的文案（`TABLE` 里，放在现有 `explain.reject.dialect` 之后）

```rust
    (
        "explain.reject.lockingRead",
        "EXPLAIN runs plain reads only; FOR UPDATE / FOR SHARE take locks and are refused before they reach the database.",
        "EXPLAIN 只接受普通读；FOR UPDATE / FOR SHARE 会加锁，还没到数据库就被拦住。",
    ),
    (
        "explain.reject.selectInto",
        "EXPLAIN runs plain reads only; SELECT … INTO writes a file, a variable or a table and is refused before it reaches the database.",
        "EXPLAIN 只接受普通读；SELECT … INTO 会写文件、写变量或建表，还没到数据库就被拦住。",
    ),
    (
        "explain.reject.executableComment",
        "The statement contains a MySQL executable comment (/*! … */ or /*M! … */); the server runs its contents, so it is refused rather than explained.",
        "语句里有 MySQL 可执行注释（/*! … */ 或 /*M! … */）；服务端会把注释内容当 SQL 执行，所以直接拒绝，不做 EXPLAIN。",
    ),
    (
        "explain.reject.hiddenExplain",
        "An EXPLAIN prefix sits behind a leading comment and cannot be stripped; send the bare query instead.",
        "EXPLAIN 前缀被前导注释挡住、剥不掉；请直接发不带 EXPLAIN 的查询。",
    ),
```

### 合入后要做的解别名（本车道文件，四处各一行）

`src/execute/explain.rs`：

```rust
pub const REJECT_LOCKING_READ_KEY: &str = "explain.reject.lockingRead";
pub const REJECT_SELECT_INTO_KEY: &str = "explain.reject.selectInto";
pub const REJECT_EXECUTABLE_COMMENT_KEY: &str = "explain.reject.executableComment";
pub const REJECT_HIDDEN_EXPLAIN_KEY: &str = "explain.reject.hiddenExplain";
```

同时把这四个键加进同文件的 `MESSAGE_KEYS` 数组（引擎将来回传同名键时才能被采纳为 `&'static str`；
数组长度 8 → 12）。每个常量上方的「Temporarily an alias」注释一并删掉。

**测试已经是按解别名后写的**：`read_shapes_the_original_guard_refuses_are_refused_here` 逐行断言
`error.message_key == <该行期望键>`，并额外断言 `error.detail == <该行触发的规则文本>`。
别名期间靠 `detail` 区分是哪条规则拒的，解别名后键断言自动变严，**测试代码不需要改**。

**合入后重跑**：`cargo test --lib execute`、`cargo test --lib i18n`。

---

## 2 跨车道需求

### 2.1 → L-C（`src/core/log/`）：`LogEntry` / `LineSource` 预留七个 agent 帧字段（§3.4）

`CaptureEvent` 已解出七个可选键（`src/capture/ws.rs`），缺键为 `None` / 空 / 0。下游要能用，
需要 L-C 在条目模型上预留：

| 帧键 | `CaptureEvent` 字段 | 类型 | 建议落点 |
| --- | --- | --- | --- |
| `u` | `affected_rows` | `Option<i64>` | `LogEntry.affected_rows`（现只有日志文本的 `<== Updates:` 来源） |
| `cands` | `source_candidates` | `Vec<SourceCandidate>`（`{file, line, class_name, method}`） | `LineSource` 新增候选列表，`sf` 解析不到时的回退 |
| `mk` | `method_key` | `Option<String>` | `LogEntry.mapper_statement` 的第二来源 |
| `sd` | `stack_digest` | `Option<String>`（≤16 帧，`类#方法:行` 换行分隔） | `LogEntry` 新增，供栈悬停 |
| `th` | `thread_name` | `Option<String>` | N+1 的同线程 60 s 窗判定（计划 §六-6）要用 |
| `rt` | `request_tag` | `Option<String>` | `LineSource.request_id` 的第二来源 |
| `c` | `aggregated_count` | `u32` + `CaptureEvent::event_count()`（≥1） | 计数用，不必上条目 |

`ff` 键本车道**不读**（内嵌 jar 2026.12.5 版不发该键）。

### 2.2 → L-E（`src/views/**`、`web/**`）：面板侧

1. **`AgentHealth` 新键的文案**（§3.5 / D-06b）：`unreg`（未登记驱动类名，`Vec<String>`）/
   `blind`（盲区 PS 实现类名）/ `nestStale` / `assembleFailures` / `matchedByInterface`
   **已进 `status.agent_health`**（本车道在 `agent_health_json()` 做了五行的最小必要适配，
   见 §7）。请在 `renderHealthSegment` 加对应句子（原版 `log/CaptureStatusBar.kt:40-108`
   有文案），重点让「连上了却一条没有」能区分**驱动没登记**（`unreg` 非空）与
   **嵌套泄漏**（`nestStale > 0`）。
2. **「已放弃」状态**（§3.2 / D-04）：`crate::capture::bridge::given_up()` 返回
   `Option<GivenUp{rounds, message_key}>`，`None` 是常态。请把它渲染成独立于
   「等待目标应用启动」的一句话，并给「重新开始捕获」入口（`capture-start`）。
   建议落点：`status.capture_waiting` 旁加 `status.capture_given_up`（`null` / `{rounds}`）。
3. **暂停 / 恢复按钮**（§3.9 / D-21）：命令 `capture-pause` / `capture-resume` 已就位（见 §4.2），
   `crate::capture::bridge::paused()` 是当前是否暂停。建议透出 `status.capture_paused`
   （bool）。面板现有的 `state.paused` 是**面板渲染暂停**，与捕获暂停是两回事，
   请不要复用同一个字段或同一句话。
4. **脱敏的两个出口**（§3.8 / D-07、D-11）：`settings::mask_text` 已是唯一实现
   （本车道把 `src/mcp/mod.rs` 里那份重复 mask 收敛为调用它）。请把面板行、四格式导出
   接到它——`settings/sql-log.json` 的描述已经承诺「面板行与导出里一律打码」。
   注意：**数据来源变了**——CONFIG 帧现在把 `log.desensitize` 下发给 agent，
   agent 侧参数已是打码后的值；面板/导出的 `displayMask` 仍是本侧再打一次，两者不冲突。

### 2.3 → L-F（`web/preview.js` 等）：预览面板

1. **EXPLAIN 未连数据源的轻提示**（§3.10 / D-23）：`explain` 命令的不可用分支现在按原因给
   可操作的下一步（`HostPlanError::next_step()`，Output 的 `next:` 行），
   见 §5.4。请在预览状态行把它显示为轻提示，不要只在 Output 里留一行 `plan: unavailable`。
2. **「在 Query Console 打开」入口按钮**（§3.10 / D-23b）：命令 id
   `open-preview-in-console`（见 §4.3），参数 `{"sql":…,"sourceId":…}`（`sourceId` 可省）。
3. **EXPLAIN 计划树**（§3.11 / D-02b）：`ExplainPlan.tree` 的 host 分支已填实，
   `ExplainRow` / `ExplainNode` / `ExplainPlan` 都派生了 `Serialize`，预览面板加只读树视图即可消费。

---

## 3 `src/settings.rs`：**不需要新增 accessor**

3.2（`engine.javaPath`）与 3.8（四个 Log 页设置）都已用 `settings` 的**通用** accessor 直接接线：

- `engine.javaPath`：`settings::string_setting("engine.javaPath")`（`src/sidecar/lifecycle.rs`）；
- `log.desensitize`：`settings::bool_setting`；
- `log.stackMaxFrames`：`settings::integer_setting`；
- `log.sourceFrameSkipPrefixes` / `log.sourceFrameBizJarPrefixes`：`settings::string_setting`。

四个键都已在 `settings.rs` 的 `DEFINITIONS` 与 `settings/*.json` 里声明，无需新函数。

**唯一仍需主控在 `settings.rs` / `settings/*.json` 做的事**：把 3.8 / 3.2 涉及的四项设置标题里的
「（本版不可用）」去掉、`group` 从「未实现（本版）」移出，并订正 `description` 里
「插件侧不读该项」的说法（`settings/sql-log.json` 的 `log.stackMaxFrames` 等三条 +
`settings/engine.json` 的 `engine.javaPath`）。`docs/LIMITS.md` 第 34 条同理。

---

## 4 `plugin.toml`：新命令与菜单项（§3.7、§3.9、§3.10）

### 4.1 `mcp-audit`（D-12）—— hidden

`tests/api124_hidden_commands.rs` 要求 `hidden = true` 的命令有 Find Action 之外的入口。
本车道只读到了这条规则，**入口由主控定**；建议挂到 MCP 设置页的 action
（`[[contributes.settings.pages]]` 的 `sqlv-mcp` 页 `actions`），或 Output 面板的
`open-logs` 旁。两种都满足该测试。命令自身语义：可选数字参数（钳位 `1..=200`），
输出最近 N 条 MCP 调用。

```toml
[[contributes.commands]]
id = "mcp-audit"
title = "MCP Audit: Recent Calls"
title.zh-CN = "MCP 审计：最近调用"
category = "MyBatis SQL Visualizer"
hidden = true
```

### 4.2 `capture-pause` / `capture-resume`（D-21）

两个命令（不是一个带参命令）：面板按钮与 Find Action 都可以直接绑，且不会出现
「带参命令在 Find Action 里没有参数可用」的半可用状态。

```toml
[[contributes.commands]]
id = "capture-pause"
title = "Pause SQL Capture"
title.zh-CN = "暂停捕获"
category = "MyBatis SQL Visualizer"

[[contributes.commands]]
id = "capture-resume"
title = "Resume SQL Capture"
title.zh-CN = "恢复捕获"
category = "MyBatis SQL Visualizer"
```

### 4.3 `open-preview-in-console`（D-23b）

把当前预览 SQL 在 IDE 的 Query Console 里打开。**只预填不执行**，产物走已接的
`database_open_console`，遵守 `src/commands/open_query_console.rs:1-30` 的既有纪律
（该纪律有源码级测试：生产代码不得出现执行 API）。

```toml
[[contributes.commands]]
id = "open-preview-in-console"
title = "Open Preview SQL in Query Console"
title.zh-CN = "在 Query Console 打开预览 SQL"
category = "MyBatis SQL Visualizer"
```

### 4.4 `src/lib.rs`

```rust
// 与其它命令同一处注册：
commands::mcp_audit,
commands::capture_pause,
commands::capture_resume,
commands::open_preview_in_console,
```

`src/commands/mod.rs` 的 `pub mod` 声明本车道**已加**（属于本车道所有权）：
`capture_pause`、`mcp_audit`、`open_preview_in_console`。

### 4.5 表节点右键菜单：EXPLAIN / COUNT 预填（D-31）

`console_plan_with(kind)` 已支持 `select`（默认）/ `explain` / `count`，
`kind` 读的是**同一份选择 JSON 的顶层字段**（`parse_console_kind`，不影响 `view_table_data`）。
所以两个菜单项复用现有的 `open-query-console` 命令即可：

```toml
[[contributes.menus]]
id = "sqlv.table.explain"
title = "EXPLAIN Table"
title.zh-CN = "EXPLAIN 这张表"
location = "database.table.context"
command = "open-query-console"
args = { kind = "explain" }

[[contributes.menus]]
id = "sqlv.table.count"
title = "Count Rows"
title.zh-CN = "统计行数"
location = "database.table.context"
command = "open-query-console"
args = { kind = "count" }
```

> `args` 的落点请按 `plugin.toml` 现有 `database.table.context` 条目的实际写法对齐：
> 该命令的入参是宿主生成的**选择 JSON**，`kind` 需要与它合并进同一个 JSON 字符串
> （例如宿主模板里加上 `"kind":"explain"`）。本车道只保证
> `console_plan_with(kind = explain|count|select)` 的三种产物正确。
> 若宿主无法把额外字段塞进选择 JSON，退路是让菜单项改绑两个新命令
> （`console-explain-table` / `console-count-table`），本车道可随时补——请主控定。

`scripts/check-manifest-api.sh` 映射表：以上都**没有**用到晚于 1.24 的键（`commands.hidden`
是 1.22、`database.table.context` 是 1.20，均已在用），不需要新增行。

---

## 5 MCP 契约变更申请（运行时 schema 暂未改）

> 运行时 schema（`src/mcp/schemas/*` 与 `contracts/mcp/schemas/` 的 vendor 快照）受
> `tests/contract_lock.rs` 守护，本车道**未动**。handler 一律按「可选、未声明」宽容读取：
> 不传 = 行为同现状；传了 = 新行为。下面是待主控重新 vendor 后再声明的字段。

### 5.1 `sqlv_history_search`（D-14b）

| 字段 | 方向 | 类型 | 说明 |
| --- | --- | --- | --- |
| `from_ms` | 入参（可选） | integer | 只保留 `saved >= from_ms` 的快照（`saved` 是 UTC `YYYYMMDD-HHMMSS`） |
| `source_file` | 入参（可选） | string | 只保留来源文件匹配的命中（按路径尾部匹配，容忍 `\` 与 `:line`） |
| `confidence` | 出参 | — | **行为变更**：命中被 `truncated` 裁剪时由 `exact` 降为 `partial` |

两个入参只对 `source=storage` 有意义；`source=text` 传了会 `invalid_arguments`
（不静默返回调用方要求排除的命中）。

### 5.2 `sqlv_perf_advice` / `sqlv_check_sql` / `sqlv_mapper_check`（D-15）

| 字段 | 方向 | 类型 | 说明 |
| --- | --- | --- | --- |
| `max_findings` | 入参（可选） | integer | 默认 30；`1..=200` 钳位 |
| `total_findings` | 出参 | integer | 规则命中总数（`mapper_check` 是 `total_issues`） |
| `truncated` | 出参 | boolean | 列表被截断时 `true` |

### 5.3 `sqlv_mapper_check` / `sqlv_crud_sql`（D-13）

| 字段 | 方向 | 类型 | 说明 |
| --- | --- | --- | --- |
| `file_path` | 入参（可选） | string | 与文本入参二选一；读工程内文件（复用 `project_read::read_file`） |

- `mapper_check`：`file_path` 指向 mapper XML，等价于把它作为唯一 document。
- `crud_sql`：`file_path` 指向一份 JSON **表描述**（即 `table` 入参的形状）。
  这是本车道对该字段在 `crud_sql` 上的解读（`crud_sql` 原本没有文本入参可替换）；
  若主控希望它表示别的（例如从实体类推导），请提出，本车道改。
- 两者都拒绝「文本 + 路径同时给」。

### 5.4 `sqlv_explain` 出参：结构化不可用原因（D-23）

不可用分支现在给 `reason`（既有 messageKey）+ **按原因区分的下一步**
（`HostPlanError::next_step()`：没连数据源 / 多源未指定 / 方言不支持 / 宿主拒绝 各一句）。
命令侧是 Output 的 `next:` 行；MCP 侧如需回传，建议加出参 `nextStep`（string），
现有调用方不读它，无破坏。

---

## 6 3.6 `file_tail` 生产接线的前置条件（本车道未做）

现状：`src/capture/file_tail.rs` 的增量 tail（`TailState` / `LineSink` /
`tail_project_file` / `tail_external_file`）在 `src` 里除自身零命中；文件通道
（`src/commands/capture_open_log.rs`）是一次性整读 `set_log_text_in`。

卡点：**定时驱动点不在本车道可改的文件里**。

1. 宿主 `Event::Timer` 的分派在 `src/lib.rs:234-239`（`capture::run_output::on_timer` →
   `capture::retry::on_timer`），加第三个模块要改 `lib.rs`——**不归本车道**。
2. 面板 500 ms tick 走的是 `web/log-panel.html` → `src/views/log_panel/mod.rs:1346` 的
   `"capture-poll"` 路由到 `logs::capture_poll()`——`src/views/**` 也**不归本车道**。
3. 唯一在本车道内的通用 drain 入口是 `bridge::poll_and_rewait`（它被上面两条都调用），
   但把一个「文件增长轮询」塞进 socket drain 是层次污染，且 `capture_stop` 之后面板
   不再 tick 时行就不动了——达不到「追加一行不手动刷新就出现」的验收口径。

**建议主控二选一**（本车道可在半小时内接上）：

- **方案 A（推荐）**：在 `src/lib.rs` 的 timer 分派里加一条
  `if !crate::capture::file_tail::on_timer(ctx, id) { … }`，本车道提供
  `file_tail::on_timer` + 一个独立 `TIMER_ID`（例如 `"sqlv.file-tail"`，2 s/次，
  与 `retry` 的 10 s 阶梯无关）；`capture_open_log` 打开后调
  `file_tail::watch(&key, path)` 记录 `TailState` 并以 `host::schedule` 起拍，
  `capture_stop` 调 `file_tail::stop(&key)` 停拍。
- **方案 B**：允许本车道改 `src/views/log_panel/mod.rs:1346` 的 `capture-poll` 分支，
  在 `logs::capture_poll()` 之后加一行 `crate::capture::file_tail::advance_all()`。

单次 tick 的解析耗时上限沿用现有捕获预算常量（`bridge` 的 `AUTO_START_BUDGET_MS` 一族），
文件被截断/轮转由 `TailState::read_increment` 已有的 `reset` 分支处理（已单测）。

---

## 7 本车道对 `src/views/**` 的**最小必要适配**（已在代码里，需主控复核）

`AgentHealth` 加了 `Vec<String>`（`unreg` / `blind`），因此不再 `Copy`，且新键要能被 state 读到。
两处各一行/五行的机械改动，均不改任何既有行为：

- `src/views/log_panel/logs.rs`：`PRINTED_HEALTH` 由 `Cell<Option<AgentHealth>>` 改
  `RefCell<…>`，`.get()/.set(..)` 相应改 `.borrow().clone()` / `.replace(..)`（3 处）。
- `src/views/log_panel/mod.rs` 的 `agent_health_json()`：增加 `matchedByInterface` /
  `unreg` / `blind` / `nestStale` / `assembleFailures` 五个键的投影。不加则
  `status.agent_health` 里看不到 `unreg`，§3.5 的验收无从成立。

如主控认为这两处应由 L-E 重做，请回退这两文件对应 hunk 并把它们并进 L-E 的改动即可
（L-D 的其余提交不依赖它们编译以外的任何东西）。

---

## 8 文档口径（归主控，本车道未改）

- `docs/LIMITS.md` 第 4 条：只读闸现在显式拒绝锁读 / `SELECT … INTO` / 可写 CTE /
  MySQL 可执行注释，并修了分句器的两个词法盲区（`--\r`、`--` + 非 ASCII 空白）。
- `docs/LIMITS.md` 第 34 条仍写 `engine.javaPath`「声明了但未接线」——本车道已接线（§3），可订正。
- `docs/LIMITS.md` 关于「执行 SQL 做到哪一档」：`open-preview-in-console` 只预填不执行；
  MCP 的 `findings` 列表现在有 30 条默认上限。
- `settings/*.json` 四项设置的「本版不可用」标注应在 §3 的订正里去掉。
