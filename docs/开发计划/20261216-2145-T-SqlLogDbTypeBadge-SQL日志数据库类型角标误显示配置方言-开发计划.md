# T-SqlLogDbTypeBadge · SQL 日志「数据库类型」角标误显示配置方言 — 开发计划

- 立项：2026-12-16 21:45（UTC+8）
- 来源：用户直接收到用户反馈「SQL 日志的数据库类型显示好像有问题，用 openidea 看的」；21:48 用户补充环境：**国产海量 Vastbase，MyBatis-Plus 配置的 `databaseId=oracle`，部署的是 Oracle 兼容模式，但 JDBC URL 是 `jdbc:postgresql://` 这种**
- 目标：SQL 日志行头的数据库角标改为显示**该条语句实际的数据库类型/方言**，不再一律显示设置里配置的方言；**对齐原版 IntelliJ 插件的实现与契约**（角标=agent 连接 URL 事实；原版调研见 §1.7）
- 约束：本次只立项出计划，**不改代码、不提交、不 push**；实施时车道内只提交，不 push / 不 merge / 不打 tag / 不改版本号

---

## 〇、结论先说

**反馈属实，根因在 OpenIDEA 端口把 agent 帧里的 `url` 字段丢了，角标只能回落到设置页的全局方言（默认 MySQL）。**

| 问题 | 答案 |
| --- | --- |
| 角标现在显示的是什么？ | `configured_dialect()` 读到的 `dialect.default`（默认 `MySQL`），行里 `db` 字段恒为空串 |
| 实际数据库类型从哪来？ | 捕获 agent 的每条事件都带 `url`（connect 时的 JDBC URL），原版据此推断 `PostgreSQL` / `Oracle` / `DM（达梦）` 等 |
| OpenIDEA 为什么拿不到？ | `CaptureEvent` 只有 7 个字段，`decode_canonical` 不读 `url`；`event_text` 转成文本后也不含连接信息 |
| 结果 | 用户用 PostgreSQL / Oracle / 达梦等，只要没改设置里的默认方言，SQL 日志每条都显示 `[MySQL]` |
| 原版对照 | 原版角标默认只显示**URL 推断的数据库类型**（`dataSourceBadgeDetail=false`），打开后显示 `MySQL · 库名@host:port`；无 URL 才不显示 |
| 补充场景（Vastbase） | 海量 Vastbase 默认 A（Oracle）兼容模式、URL 可能走 `jdbc:postgresql://`（pgjdbc）或 `jdbc:vastbase://` / `jdbc:dws:iam://`；**URL 子协议只是连接协议，不等于实际数据库类型/兼容模式**。**原版同样不解决这个场景**：走 `jdbc:postgresql://` 时原版如实显示 `[PostgreSQL]`，并已在源码/调研报告登记为已知边界（§1.7） |

---

## 一、现状取证（均带 file:line）

### 1.1 agent 侧已经发了 `url`（已用入包 jar 实测）

- 入包 agent：`agent/mps-sql-agent.jar`（`agent/AGENT_VERSION` = `2026.12.5`）。
- `javap -p` 实测 `cn.song.mybatisplus.sqlvis.agent.model.SqlEvent` 字段含 `public java.lang.String url;`；
  `cn.song.mybatisplus.sqlvis.agent.hook.StatementHandler` 字节码在组装事件时写入 `SqlEvent.url`；
  `cn.song.mybatisplus.sqlvis.agent.util.Jsons` 的 `writeEvent` 字节码里 `ldc "url"` + `getfield SqlEvent.url`，即线协议 JSON 键就是 `url`。
- 原版来源：`mybatis-plus-sql-visualizer/sub-projects/sql-visualizer-agent/.../StatementHandler.java:155`（`event.url = url; // connect 时 URL（面板据此展示目标库类型）`）、`util/Jsons.java:62`（`str(sb, first, "url", e.url);`）。
- 结论：**不需要换 agent jar、不需要升协议**，OpenIDEA 侧没接这个字段。

### 1.2 OpenIDEA 解码层把 `url` 丢了

- `src/capture/ws.rs:173-190`：`CaptureEvent` 只有 `id / timestamp_ms / sql / params / duration_ms / source / error` 七个字段，没有 `url`（serde 默认忽略未知键，所以帧里的 `url` 静默丢弃）。
- `src/capture/ws.rs:418-462`：`decode_canonical` 逐键取 `sql / id / timestamp_ms / ts / dn / p / source / err`，从不读 `url`。
- `src/capture/bridge.rs:2347-2390`：`event_text` 只把事件转成 `Preparing:` / `Parameters:` / `elapsed` / `Executing:` 文本，连接信息在这一步彻底丢失。
- `src/capture/bridge.rs:2035-2120`（`poll_inner`）与 `:644-665`（`absorb_handshake`）：文本通过 `log_panel::append_text_in` 进面板，全程没有连接元数据通道。

### 1.3 面板角标只认全局设置方言

- `src/views/log_panel/mod.rs:248`：`let (list_dialect, _) = crate::views::workbench::configured_dialect();`
- `src/views/log_panel/mod.rs:426`：`let dialect_name = list_dialect.clone();`
- `src/views/log_panel/mod.rs:515`：`"dialect": dialect_name`（整份 state 只有这一个全局方言值）
- `src/views/log_panel/mod.rs:352`：行 JSON 的 `"db": ""` **硬编码空串**。
- `src/views/workbench.rs:524-534`：`configured_dialect()` 读 `dialect.default`（旧键 `sql.dialect`），读不到就回 `FALLBACK_DIALECT = "MySQL"`（`:67`）。
- `web/log-panel.html:2139-2146`：`dbBadge(db, dialect)` 拼 `[dialect · db]`；`:2289` `var dialect = state.dialect || '';`；`:1987` 用 `dbBadge(row.db, dialect)`。
- 即：行里 `db` 永远为空 → 页面永远只画 `[<配置的方言>]`。

### 1.4 原版对照（功能已在 IntelliJ 版落地）

- `mybatis-plus-sql-visualizer/src/main/kotlin/.../log/agent/AgentEvent.kt:55`：`val url: String? = null`（JSON 键 `url`）。
- `.../log/agent/AgentEventAdapter.kt:86`：`databaseName = JdbcUrlDialects.badgeName(event.url)`。
- `.../log/agent/JdbcUrlDialects.kt:12-90`：子协议 → 显示名表（mysql/postgresql/oracle/sqlserver/dm/kingbase/oceanbase/gaussdb/highgo/vastbase/goldendb/panwei…），`targetOf` 解析库名@host:port 并剔除凭据，`badgeName` 合成 `方言 · 库名@host:port`。
- `.../log/LogEntryRendering.kt:318-331`：`dataSourceBadgeDetail` 默认关 → 只显示 ` · ` 前段（纯数据库类型）；开 → 完整上下文；无 `databaseName` 不显示。

### 1.5 附带不一致（同源，建议同批处理）

1. `settings/sql-log.json:305-311` 与 `src/settings.rs:701-709`：`log.dataSourceBadgeDetail` 标成「未实现（本版）」，且描述写「日志解析拿不到数据源上下文，角标只显示**语句类型**」——实际上角标显示的是配置方言，不是语句类型，描述也不准确。
2. `docs/registration/L34.md:59`：仍写「本端口拿不到连接名……现有角标只写设置里配置的引擎名」——事实是拿不到连接名，但能拿到 URL 推断的数据库类型。
3. `src/views/log_panel/logs.rs:368-384`：CSV 导出 `db` 列恒为空。
4. `src/views/log_panel/rows.rs:296-304`：`SortMode::Database` 因所有行无 db 实际退化成按时间排。

### 1.6 用户补充场景：Vastbase（海量）+ Oracle 兼容模式 + `jdbc:postgresql://`

- 反馈方环境：国产海量 **Vastbase**；MyBatis-Plus 配置 `databaseId=oracle`；实例部署为 **Oracle 兼容模式**；但 JDBC URL 是 `jdbc:postgresql://…`（pgjdbc / PG 协议形态）。
- 原版仓已记录的 Vastbase 事实（只读核实）：
  - `mybatis-plus-sql-visualizer/.../sql/Dialect.kt:1282-1290`：Vastbase G100 兼容模式是**实例级**（`vb_initdb --dbcompatibility` 取 A/B/PG/MSSQL，默认 **A=Oracle**），**URL 里没有模式信息可判**。
  - `.../log/agent/JdbcUrlDialects.kt:34-38` 与 `.../sql/DialectInference.kt:36-41`：海量官方驱动 `cn.com.vastbase.Driver` 认 `jdbc:vastbase:` / `jdbc:dws:iam:` → 显示 `Vastbase`；但 pgjdbc `jdbc:postgresql:` 可连 PG 系内核（Vastbase / HighGo / openGauss），**子协议 postgresql 无法区分产品，也无法区分兼容模式**（原版对 HighGo 走 pgjdbc 也是按 PostgreSQL 不纠正，`DialectInference.kt:37-38`）。
  - `.../sql/Dialect.kt:1232-1240`：Vastbase 方言本身已注册为独立方言 `Vastbase`（OpenIDEA `src/core/dialect/mod.rs:360` 也有同名 `Vastbase`）。
- 结论：**只按 URL 子协议推断会把该用户的库标成 `PostgreSQL`，仍然不符合用户认知（他配置的是 `databaseId=oracle` / Oracle 兼容模式）**。但按用户 21:50 指示「对齐原版插件」，经 §1.7 调研确认：原版同样只按 URL 事实显示 `[PostgreSQL]`，不读 `databaseId`/兼容模式，并把该场景登记为已知边界。本次按原版对齐（角标=URL 事实）；若后续要把 Vastbase 场景纠成 Vastbase，属于超出原版的新需求（见 T6）。
- OpenIDEA 现状：全仓搜索 `databaseId` 零命中（`src/`、`web/`、`settings/` 均无），即端口还没消费 MyBatis(-Plus) 的 `databaseId` 配置。

### 1.7 原版插件实现调研（子智能体只读调研，2026-12-16 21:58）

> 结论：**对齐原版 = 角标只来自 agent 连接 URL；原版不读 `databaseId`、不读兼容模式、无 URL 不显示角标、不回落配置方言。** 对 Vastbase + Oracle 兼容 + `jdbc:postgresql://`，原版也显示 `[PostgreSQL]`，属明文登记的已知边界。

1. **角标唯一来源是 agent 事件 `url`**：
   - `AgentEvent.kt:55,104` 解析 `url`；`AgentEventAdapter.kt:86` `databaseName = JdbcUrlDialects.badgeName(event.url)`；`:45,87` 同 URL 另存 `dialectName = UrlSubprotocolDialects.dialectName(event.url)`。
   - `LogSqlModels.kt:216,229` 两个展示性字段；合并只补空不覆盖（`:601-602`）。
   - 全仓 `databaseName` 赋值点仅 3 处：`AgentEventAdapter.kt:86`（运行期唯一来源）、`SqlLogFileReader.kt:358`（历史读回 `db:` 段）、`McpToolsetSupport.kt:365`（MCP 执行条目用数据源显示名）。**无 IDE 数据源、无 databaseId、无配置文件参与角标**。
2. **渲染**：`LogEntryRendering.kt:325-330`：`entry.databaseName ?: return null`（无值不显示）；`dataSourceBadgeDetail`（`PluginSettings.kt:478`，默认 `false`）只做显示侧门控：关 → ` · ` 前段（纯数据库类型），开 → 完整 `方言 · 库名@host:port`；落盘/检索恒存全量串（`PluginSettings.kt:470-477`）。设置文案见 `MpSqlVisualizerBundle_zh.properties:1347-1348`。
3. **URL 解析规则**：`JdbcUrlDialects.kt:15-51` 子协议→显示名表（含 `vastbase`/`dws` → `Vastbase`、`highgo` → `HighGo`、`panwei`/`panweidb` → `Panwei（磐维）`、`gaussdb` → `GaussDB` 等）；`displayName:57-65`、`badgeName:77-89`、`targetOf:110-197`（`lastIndexOf('@')` 削凭据、丢 query、SQL Server 只认 `databaseName=`、Oracle TNS 长描述不猜）。另有 `UrlSubprotocolDialects`（`DialectInference.kt:13-77`，渲染方言命名空间，panwei→Oracle 等差异；`hsql/gbasedbt` 有角标无方言）。
4. **原版对 Vastbase/Oracle 兼容/`jdbc:postgresql://` 的实际行为**：
   - 角标显示 `[PostgreSQL]`（detail 开则 `[PostgreSQL · 库名@host:5432]`），渲染方言也是 PostgreSQL；**不存在按 URL 判到 Vastbase 的分支**（只有 `jdbc:vastbase:` / `jdbc:dws:iam:` 才命中 Vastbase）。
   - 原版**不读 `databaseId`**：全仓 `databaseId` 只用于 XML 语句变体选择（`XmlPreviewService.kt:96-98,247-261` 等），无一处参与方言/角标。
   - 原版**不按 JDBC 参数/兼容模式推断**：`Dialect.kt:1263-1269` 明写 Vastbase 兼容模式是实例级、`URL 里无模式信息可判`；磐维 `db_compatibility` 参数感知先例被撤回（`DialectInference.kt:42-53`、`pitfall-panwei-db-compatibility-two-params.md`）。
   - 明文限制登记：`DialectInference.kt:37-38`（pgjdbc 走 `jdbc:postgresql:` 按 PostgreSQL 不纠正）、`ProjectDialectEvidence.kt:71-74`（URL 层无 distinguishing 特征）、调研报告 `20261029-2024-瀚高海量与人大金仓三方言支持-调研报告.md:193,259`（`vastbase-jdbc:2.16p` 就是原版 pgjdbc，URL 只能 `jdbc:postgresql:`）。
   - 唯一纠正机制是构建文件驱动坐标 `ProjectDialectEvidence.kt:76-102`（`"vastbase" to "Vastbase"`，低置信 FALLBACK），**只纠正渲染方言，不改变角标**，且要求依赖里真有 `vastbase-jdbc` 坐标。
5. **无 URL / 未知子协议**：`badgeName` 返回 null → 不显示角标；不回落配置方言。未知子协议但能解析 host → 只显示连接事实 `db@host:port`。控制台桥通道不产角标。
6. **其他消费方**：`SortMode.DATABASE_GROUP` 按全量 `databaseName` 排序、未知沉底 `\uFFFF`（`SqlLogPanel.kt:2525-2528`、`LogEntryFiltering.kt:249`）；历史落盘 ` | db: <全量串>`（`SqlLogAutoSaver.kt:499-500`）、读回 `SqlLogFileReader.kt:358-360`、MCP 输出 `db=`（`HistorySearchService.kt:275`、`SqlVisualizerHistorySearchTool.kt:128`）。
7. **对 OpenIDEA 对齐建议**（调研子智能体结论）：
   - P0：宿主解析 `url` + 镜像 `JdbcUrlDialects` 三函数与表；角标 = URL 事实；无 URL 不显示（**去掉当前用 `configured_dialect()` 当角标的语义**）；`dataSourceBadgeDetail` 作为显示侧门控接线。
   - P1：行级方言优先 URL 推断（`dialectName`），面板配置方言降级兜底；`SortMode::Database` 按角标串排序、未知沉底。
   - P2：历史/导出/MCP 带 `db`；Panwei 显示名（端口缺，原版不新增方言对象、渲染按 Oracle）。
   - **Vastbase 专门结论**：照搬原版后该用户会看到 `[PostgreSQL]`（比现在 `[MySQL]` 正确，但不是 `[Vastbase]`）。原版拒绝用 `databaseId`/JDBC 参数隐式推断；若一定要纠成 Vastbase，应走「构建文件驱动坐标纠正（只改方言不改角标）」或「用户显式设置方言」，属**超出原版**的新需求，需单独立项拍板。

---

## 二、复现读数（2026-12-16 21:4x，临时探针，跑完已删）

### 2.1 捕获解码探针

临时集成测试 `tests/repro_db_type_badge.rs`（已删）解码一帧真实 agent 形态事件：

```json
{"sql":"select * from orders where id = ?","ts":1700000000123,"dn":12000000,
 "p":[[1,"42","Long"]],"url":"jdbc:postgresql://10.0.0.5:5432/orders"}
```

读数：

```
CaptureEvent keys = ["duration_ms", "error", "id", "params", "source", "sql", "timestamp_ms"]
event_text = "2023-11-14 22:13:20.123Preparing: select * from orders where id = ?\nParameters: 42(Long)\nelapsed 12 ms\n"
test result: ok. 1 passed
```

即帧里的 `jdbc:postgresql://10.0.0.5:5432/orders` 既没进 `CaptureEvent`，也没进面板文本。

### 2.2 页面角标探针（直接取 `web/log-panel.html` 的 `dbBadge` 执行）

```
configured MySQL, row.db=""      -> "[MySQL]"
configured PostgreSQL, row.db="" -> "[PostgreSQL]"
```

结合 `row.db` 恒为空、`state.dialect` 来自设置默认值 MySQL：**实际连 PostgreSQL 的应用，日志角标显示 `[MySQL]`**——与反馈现象一致。

---

## 三、修法

### T1 捕获解码层：读 `url` 并派生数据库徽标（`src/capture/ws.rs`）

- `CaptureEvent` 增加 `#[serde(default)] pub url: Option<String>`（或 `String` 空串）；`decode_canonical` 读 `url` 键（原版 agent 键名固定为 `url`；兼容 canonical 形态可直接用同键）。
- 新增纯函数模块（建议 `src/core/dialect/jdbc_url.rs`，或 `src/core/log/jdbc_url.rs`）移植原版 `JdbcUrlDialects`：
  - `display_name(url) -> Option<&'static str>`：子协议表与原版对齐（mysql/mariadb/postgresql/opengauss/oracle/sqlserver/h2/sqlite/hsqldb/hsql/dm/kingbase8/kingbase/oceanbase/gaussdb/highgo/vastbase/dws/gbasedbt-sqli/gbasedbt/gbase/panwei/panweidb/goldendb…）；
  - `target(url) -> Option<JdbcTarget{ db_name, host, port }>`：只取最后一个 `@` 之后；丢弃 query；SQL Server 只认 `databaseName=`；Oracle thin service_name / SID 两种形态；畸形端口丢弃；**绝不把凭据带进返回值**；
  - `badge(url) -> Option<String>`：`方言` 或 `方言 · 库名@host:port`（与原版 `badgeName` 同规则）。
- **对齐原版**：表项逐条照抄 `JdbcUrlDialects.kt:15-51`（含 `vastbase`/`dws`→`Vastbase`、`highgo`→`HighGo`、`panwei`/`panweidb`→`Panwei（磐维）`、`gaussdb`→`GaussDB`）；`targetOf` 的凭据剔除/解析规则照搬 `:110-197`。同时产出原版的第二个字段 `dialectName`（`UrlSubprotocolDialects` 口径，`DialectInference.kt:13-77`，panwei→Oracle；`hsql/gbasedbt` 无方言）。
- **Vastbase 场景照搬原版**：`jdbc:postgresql:` 只按 URL 事实标 `PostgreSQL`（原版同样如此，已登记为已知边界，§1.7）；`jdbc:vastbase:` / `jdbc:dws:iam:` 才标 `Vastbase`。**不按 `databaseId` 或 JDBC 参数改写角标**。
- 安全红线：原始 `url` 只存在于解码后的内存事件里，**不写入面板 state / 日志文本 / 历史 / 导出 / 调试输出**；面板只接收 sanitize 后的派生串。

### T2 把每事件的徽标带到对应行（关键，因 capture 走文本再解析）

现状 capture 路径是 `CaptureEvent → event_text 文本 → append_text_in → parse → LogEntry → PanelRow`，URL 不在文本里，因此需要一条元数据旁路。推荐方案：

- `Store`（`src/views/log_panel/state.rs:263` 起）增加 `row_db: HashMap<usize, String>`（key = 该语句首行的 1-based 行号，value = 已按设置解析好的展示串或完整 `方言 · 库名@host:port`）。
- 新增 `append_text_with_meta(key, text, meta: &[(line_offset, String)])`（或 `append_event_entries_in`）：写入前按当前 buffer 行数把事件起始行换算成绝对行号登记；`poll_inner` / `absorb_handshake` 每事件产出 `(chunk, badge)` 一并传入。
- 行号漂移处理：`trim_head_to_limit`（`state.rs:545` 起）丢弃头部行时，同步删除/平移 `row_db` 的 key（返回丢弃行数，所有 key 减 dropped；或整表清空并接受旧行失去角标——建议平移，避免长时间运行后新行角标错位）。
- 历史/快照：`history` 目前只存文本快照（`history.rs`），v1 可不改；若未来要保留徽标，另立。
- 备选方案（不推荐）：在 `event_text` 里插一行内嵌标记让解析器识别并塞进 `LogEntry`——要动核心解析器、污染 raw 文本/导出/未解析行统计；旁路 map 改动面小且不污染日志文本。

### T3 行模型与状态输出（对齐原版 `formatDatabaseFragment`）

- `PanelRow`（`src/views/log_panel/rows.rs:111`）增加 `pub db: String`：存**全量角标串**（`方言` 或 `方言 · 库名@host:port`），无 URL 时为空串（原版 `LogSqlModels.kt:216`「null 表示未知，不占位」）。
- `build_rows_with` / `row_of` 接 `row_db: Option<&HashMap<usize, String>>`，按 `entry.line_no` 取值（去重折叠取代表行）。
- `src/views/log_panel/mod.rs:352`：`"db": row.db` 不再硬编码空串。
- `dbBadge` 契约（对齐原版 `LogEntryRendering.kt:325-330`）：
  - 行有 URL 派生值 → `dataSourceBadgeDetail=false`（默认，`PluginSettings.kt:478`）只显示 ` · ` 前段（纯数据库类型，如 `[MySQL]`）；`true` 显示完整 `[方言 · 库名@host:port]`；无 ` · ` 分隔符的串（仅连接事实）原样保留；
  - 行无 URL（控制台日志 / run-output / 手工粘贴 / 旧 agent）→ **不显示角标**（不再用 `state.dialect` 当角标；这是与原版最大的语义对齐，`mod.rs:422-426` 注释同步改写）；
  - 页面只渲染 host 给的串，不在 JS 里解析 URL/猜连接；`state.dialect` 保留给 SQL 格式化/预览用。
- 行级方言（P1，原版 `AgentEventAdapter.kt:45,87` + `PreviewDialectResolver.kt:59-66`）：行可另存 `dialectName`（URL 推断的注册方言名），列表格式化/双击预览优先用它，`configured_dialect()` 降级为兜底。

### T6 原版对齐结论：不读 `databaseId`；Vastbase 场景照搬原版

- 原版全仓 `databaseId` 只用于 XML 语句变体选择，**不参与角标/方言判定**（§1.7 第 4 条）。
- 因此本计划**不实现**「读 `databaseId=oracle` 改角标/方言」；原版已有两次成文撤回（磐维 `db_compatibility`、GoldenDB `oracleMode`），理由都是连接参数/配置不等于服务端 SQL 兼容模式。
- 对齐原版后的 Vastbase 行为：
  - URL `jdbc:vastbase://` / `jdbc:dws:iam://` → 角标 `Vastbase`；
  - URL `jdbc:postgresql://` → 角标 `PostgreSQL`（无论 MyBatis-Plus `databaseId` 是否 `oracle`），这是原版登记在 `DialectInference.kt:37-38`、`ProjectDialectEvidence.kt:71-74`、调研报告 §5.2 的已知边界；
  - 想纠成 Vastbase 只能走「超出原版」的新需求（另行拍板，不在本次）：
    a. 构建文件驱动坐标证据（`ProjectDialectEvidence.kt:76-102`，`vastbase` → Vastbase，低置信、**只改方言不改角标**）；
    b. 用户显式设置 `dialect.default=Vastbase`（面板/设置手动改选，原版给磐维 PG/MySQL 模式的处置）；
    c. 若要连角标也改，需产品拍板新增「URL+坐标联合判定」并在 UI 披露依据。

### T4 设置键接线与文档订正

- `log.dataSourceBadgeDetail`：从「未实现（本版）」移出，改为原版语义「关闭（默认）时目标库角标仅显示数据库类型；开启后显示完整连接事实（库名@主机:端口）」；`src/settings.rs:702` 定义、`settings/sql-log.json:305` schema、`:3326` 的未实现清单同步。
- 更新 `docs/registration/L34.md:59` 与相关 LIMITS 说明：原版语义是角标=agent URL 事实；本端口之前拿不到 `url` 所以登记为死设置，现已可接线。
- 建议同批：CSV 导出 `db` 列填 `row.db`（`logs.rs:368`）；`SortMode::Database` 按全量 `row.db` 排序、未知沉底（`rows.rs:296`，原版 `SqlLogPanel.kt:2525-2528` + `LogEntryFiltering.kt:249` 的 `\uFFFF`）。

### T5 不做 / 边界

- 不改 `agent/mps-sql-agent.jar`，不升协议，不改 IntelliJ 原版仓。
- 不解析/不展示连接名（agent 协议里没有）；不做 Oracle TNS 长描述推断（与原版一致不猜）。
- 不从 SQL 文本/日志行内容猜数据库类型；非 `jdbc:` URL、未知子协议 → 不回填角标（原版：子协议未知但有 host 时只显示连接事实 `db@host:port`）。
- 不读 `databaseId`/JDBC 参数改角标或方言（对齐原版；超原版选项见 T6）。
- 历史快照、MCP 检索、预览工作台方言不在此次范围（P2 另列）。

---

## 四、验收判据

### 单测（`cargo test --lib`）

1. 解码：事件帧带 `url: "jdbc:postgresql://10.0.0.5:5432/orders"` → `CaptureEvent.url` 有值，且 `badge` 派生为 `PostgreSQL · orders@10.0.0.5:5432`；无 `url` 帧 → `None`（旧 agent 容错）。
2. 解析器表驱动：MySQL/MariaDB/PostgreSQL/Oracle（thin service_name 与 SID）/SQL Server（`;databaseName=`）/DM/KingBase/openGauss/GaussDB/OceanBase/HighGo/Vastbase/GoldenDB/Panwei 各至少一例；未知子协议、空串、非 `jdbc:` → `None`。
3. 凭据剔除：`jdbc:mysql://user:secret@host:3306/db?password=secret` → 结果不含 `user`/`secret`/`password`；只保留 `db@host:3306`。
4. 面板状态：capture 事件带 URL 写入后，`build_state` 的行 `db` 为该事件全量角标串、`dataSourceBadgeDetail=false` 时页面只渲染 ` · ` 前段；无 URL 的行 `db` 为空且**页面不显示角标**（对齐原版，不再回落 `state.dialect`）。
5. 行号漂移：追加多事件 + 超限 trim 头部后，新行仍对应正确徽标。
6. `log.dataSourceBadgeDetail` 开关：false → 仅方言；true → `方言 · 库名@host:port`；未知子协议有 host → 原样显示 `db@host:port`。
7. **Vastbase 场景（对齐原版）**：
   - 事件 URL `jdbc:vastbase://host:5432/db` → 角标 `Vastbase`；
   - 事件 URL `jdbc:postgresql://host:5432/db` + 项目 `databaseId=oracle` → 角标 `PostgreSQL`（原版行为/已知边界，不读 databaseId）；
   - 事件 URL `jdbc:postgresql://host:5432/db` + `dialect.default=Vastbase` → 角标仍为 `PostgreSQL`（角标=连接事实；`dialect.default` 只影响格式化/预览方言）。
8. 反向验证：把 `decode_canonical` 的 `url` 读取摘掉 / 把 `row.db` 写回空串 / 把凭据剔除改坏 / 把 `jdbc:vastbase` 映射改坏 / 把「无 URL 不显示」改回回落配置方言，各对应新用例恰红；还原复绿。

### 门禁

```
cargo fmt --all --check
cargo test --lib
cargo clippy --all-targets -- -D warnings
node scripts/check-web-syntax.mjs
node scripts/check-web-contract.mjs
openidea-plugin build .
openidea-plugin check .
```

### 真机（实施后，主智能体做）

- 用 demo 应用 + 增强捕获（agent）跑一条 PostgreSQL（或非 MySQL）连接，SQL 日志行角标显示实际数据库类型而非 `[MySQL]`；切 `dataSourceBadgeDetail` 后立即变 `方言 · 库名@host:port`；控制台无 URL 行不显示角标（对齐原版）。
- 若环境只有 MySQL，可用单测 + CDP 注入带 `url` 的帧验证页面渲染，真机项如实标注「环境受限未验证」。

---

## 五、实施分工（待用户点头后执行）

- 子智能体（lane 分支）：只改 `src/`、`web/`、`settings/`、单测与相关文档；不重启 IDE、不提交、不 push。
- 主智能体：复核读数、真机/CDP 验收、回填本计划与索引。

## 六、参考文件

- OpenIDEA：`src/capture/ws.rs`、`src/capture/bridge.rs`、`src/views/log_panel/{mod,state,rows,logs}.rs`、`web/log-panel.html`、`src/views/workbench.rs`、`settings/sql-log.json`、`src/settings.rs`、`docs/registration/L34.md`
- 原版：`mybatis-plus-sql-visualizer/src/main/kotlin/cn/song/mybatisplus/visualizer/log/agent/{AgentEvent,AgentEventAdapter,JdbcUrlDialects}.kt`、`log/LogEntryRendering.kt:318-331`
- 历史计划：`docs/开发计划/20261202-0840-T-设置键接线清账-开发计划.md`（D-1 当时未确认 agent 是否发连接事实，本次已用入包 jar 实测确认发 `url`）

## 七、实施与真机 CDP 验收读数（2026-12-16 22:00–22:35）

### 7.1 实施

- 车道：`lane/sqllog-dbtype`，工作树 `.worktrees/lane-sqllog-dbtype`（基点 `d070049`）。
- 改动：15 文件（14 改 + 新增 `src/core/dialect/jdbc_url.rs` 513 行），`+1017/-109`；覆盖 T1-T4/P1：`CaptureEvent.url`、`JdbcUrlDialects`/`UrlSubprotocolDialects` 移植、`RowDb` 行号旁路（含 trim 平移）、`PanelRow.db/dialect`、`dataSourceBadgeDetail` 接线、页面 `dbBadge(row.db, badgeDetail)`、CSV `db` 列、`SortMode::Database` 按全角标串排序（未知 `\uFFFF` 沉底）、L34/LIMITS/设置文案订正。
- 子智能体在收尾报告阶段遇上游接口 400，改动已完整落盘；主智能体复核后修掉一个新增测试夹具的 O(n²) 构造（`state.rs` 的 trim 用例循环内重复扫描整段文本导致持锁挂起），改为增量计数。

### 7.2 门禁

| 项 | 读数 |
| --- | --- |
| `cargo fmt --all --check` | exit 0 |
| `cargo test --lib` | **2128 passed / 0 failed / 5 ignored**（62.55s） |
| `node scripts/check-web-syntax.mjs` | ok: 6 web script(s) parse |
| `node scripts/check-web-contract.mjs` | ok（100 op / 438 id / 6 条高亮接线） |
| `openidea-plugin build .` | ok |
| `openidea-plugin check .` | ok |

### 7.3 真机 CDP 验收（OpenIDEA 0.1.60-nightly，worktree 链接加载）

- 启动：`node scripts/cdp-e2e.mjs --launch --keep`，7/7 checks PASS（首次 `--prepare` 8/8；宿主日志显示已安装的 2026.12.12 优先加载、worktree 链接被 ignored——临时移走已安装插件目录后 worktree 版以 dev hash 加载，验完已还原）。
- 夹具：`.local/acceptance/` 临时假 agent（127.0.0.1:17890，WS `/mpsv`，二进制信封 `HELLO` + 4 条 `EVENT`，与真实 agent 同协议；验完已删）。面板点「开始捕捉」→ 状态 `增强捕获：agent 通道 · 已收事件 4 · pid 43210`。
- **`log.dataSourceBadgeDetail=false`（默认）读数**：

| 行 | 事件 URL | 页面角标 |
| --- | --- | --- |
| #1 | `jdbc:vastbase://10.0.0.9:5432/app` | `[Vastbase]` |
| #2 | `jdbc:postgresql://10.0.0.9:5432/app` | `[PostgreSQL]` |
| #3 | 无 URL | 无角标 |
| #4 | `jdbc:mysql://user:secret@10.0.0.9:3306/app?password=secret` | `[MySQL]` |

- **`log.dataSourceBadgeDetail=true` 读数**：`[Vastbase · app@10.0.0.9:5432]`、`[PostgreSQL · app@10.0.0.9:5432]`、无角标、`[MySQL · app@10.0.0.9:3306]`；页面 DOM 不含 `jdbc:` / `secret`（凭据未泄漏）。
- 与计划判据对照：T1-T4/P1 全部符合；Vastbase + Oracle 兼容 + pg URL 显示 `PostgreSQL`（原版行为，已知边界）。

### 7.4 证据分级

- 真机实测：URL 解码 → 面板行角标 → 页面渲染（默认/完整上下文两态）、无 URL 不显示、凭据剔除、无原始 URL 泄漏。
- 单测收口：`JdbcUrlDialects` 全表、Oracle/SQL Server 形态、行号 trim 平移、`SortMode::Database`、CSV `db` 列。
- 未验：真实 JDBC 应用 + 入包 agent jar 端到端（本次用同协议假 agent 代替）；历史/MCP 检索不在范围。
