# 本平台不支持的功能

下面第一节列的是 IntelliJ 版有、而在 OpenIDEA 的插件模型上做不到或只做到一部分的项——不是没做，
是平台没有对应扩展点。每条都写了替代做法，能用的功能都还在，只是入口换了地方。
编号沿用调研清单（F 编号），便于和两个仓的发行说明对照。

**怎么数（2026-12-19 订正）**：第一节 23 条（其中第 22 条已划掉，现行 22 条），第二节「本版实现边界」41 条
（划掉 4 条，现行 37 条），两节合计现行 **59 条**。两节各自从 1 编号，所以引用时必须带节名
（「第一节第 6 条」≠「第二节第 6 条」）。旧文写「19 项」是首版读数，后补了第 20–23 条没同步。
划线（`~~…~~`）表示**该限制已解除**，保留原文只为让老读者对得上号。

**源码结构类**

1. **F13 CriteriaQuery 链**：JPA Criteria 是拼在 lambda 里的类型化查询，平台没有类型推断，读不出最终 SQL；请改用 `@Query`/JPQL，或在 Wrapper 面板查看等价条件。
2. **F21 MBG Example 调用点还原**：要把「哪个 `example.createCriteria()` 拼到哪条 SQL」反推回去，需要全项目引用检索加方法体内变量追踪，平台给不了；请在 XML 语句或注解处直接预览。
3. **F59 MBG Example 条件还原**：根因同 F21，条件分散在调用点；请改用 Wrapper 中间模型（P5 起支持）。
4. **F64 CriteriaQuery / CriteriaBuilder**：需要变量类型与变量追踪；替代同 F13。
5. **F65 Spring Data Specification（lambda）**：需要分析 lambda 体，平台无 AST；替代同 F13。

**IDE 集成类**

6. **F26 数据库表节点右键（API 1.20 起部分可用）**：平台自 1.20 起把表 / 视图节点右键菜单
   （`database.table.context`）与只读表结构（`database.describe-table`）开放给插件，本版据此提供
   **「Describe Table」**：右键表节点即可在 Output 面板看到列 / 索引 / 外键 / 注释的只读文本表。
   仍然做不到的是**在表节点上直接生成 CRUD 源码**：那需要写工程文件（`project.write`）并把结果落进
   源码树，本版没有接。替代做法是**在实体类上执行「生成 CRUD」**：右键那个 `.java` →
   「SQL Visualizer › Generate CRUD」（`.java` 上该子菜单只剩这一项，会被摊平成一项直接出现），
   命令读实体自己的 `@TableName` / `@TableId` / `@TableField` / `@TableLogic` / `@Version`，
   并把父类链上的字段一并合并；逻辑删除与乐观锁列按注解**指名的列**出语句，不按 `deleted`/`version`
   这类命名约定去猜。普通 Java 类会被明确拒绝（提示「这不是 MyBatis-Plus 实体类」），不会生成猜表名的 SQL。
   没有实体类时，把表结构按 JSON 贴进 `generate-crud`（`{"table","columns","pk","dialect"}`）。
   已知差异：`@TableId(type = IdType.AUTO)` 的自增信息本版没读，所以 `INSERT` 的列清单会包含自增主键列。
   另两处仍受平台限制：结构只能读**已连接**的数据源（插件不替你连接），且每个元数据集合最多 4096 项
   （到达上限时输出会标注「可能还有更多」）。
7. **F95 平台方言注册（DM 等 5 个方言）**：平台没有方言注册扩展点，新增方言无法让 IDE 自带的 SQL 功能认识；这些方言仅在插件自己的校验里生效（插件自带解析器）。
8. **F98 方言映射到 IDE SQL 语言**：没有写入文件语言属性的 API，无法把 `*.mapper.xml` 里的方言段落声明成某种 SQL；预览结果以纯文本呈现，不着色。
9. **F131 源码拦截器模板注入**：需要 PSI 写与模板解析；改为把生成的模板输出到 Output 面板或剪贴板，由你粘贴进源码。
10. **F142 JOIN 虚拟外键注入原生关系图**：没有 `modelRelationProvider` 的等价物，关系图塞不进 IDE 原生 Diagrams；JOIN 关系图用插件自绘的 HTML 视图呈现。
11. **F145 数据源下拉接管**：平台没有替换内置动作的机制，抢不了 Database 的数据源下拉；保留原下拉，插件提供独立入口。
12. **F147 执行文档写入纪律**：IntelliJ 版靠「先存盘再执行」保证执行的是磁盘上的 SQL，平台用版本化编辑直接接管，这一层纪律不再需要。
13. **F178 设置项进 IDE 全局搜索**：没有设置项贡献到搜索的接口；插件设置页自带搜索框。
14. **F182 自建更新三通道**：平台没有自建更新通道，更新统一走插件市场或自建索引（自建索引可用，闭源发行也走这条路）。
15. **F187 workspace.xml 自愈**：平台没有 VFS/PropertiesComponent 那套配置落盘，配置只存在插件的 storage 里，不存在损坏修复问题。
16. **F196 iBatis DTD 离线映射**：不能向平台注册离线 DTD 资源；包内自带 DTD 文本，由插件自己做 iBatis 语法校验。
17. **F200 缩进/空白偏好对齐**：读不到编辑器的缩进与空白设置；生成的 SQL 使用固定两空格缩进，可在插件设置里改。
18. **F201 竞品共存让位**：没有「已安装插件列表」API，检测不到同类插件；导航/注入/inlay 默认开启，诊断默认关闭（需要列清单才给结果），都可在设置里改，改后需重开文件或重启。

**AI 协作类**

19. **F175 ACP 会话 MCP 传输修复**：那是 AI Assistant 专有面，新平台无对应实现；MCP 能力走平台标准的工具声明（P6 阶段交付）。
20. **方法/请求来源（PSI 级）**：平台没有 PSI/类型解析；想借 IDE 的 jdtls 代劳也不行——插件能发的 LSP 只允许**服务器自有命名空间**，
    `textDocument/*`、`workspace/*`、`callHierarchy/*` 等 14 个标准命名空间在宿主侧被直接拒绝
    （`crates/ide-lsp/src/plugin_requests.rs:11-38` 的 `plugin_method_allowed`），所以 `documentSymbol` / `definition` 发不出去。
    替代做法：日志行自带的 logger 名就是 `类.方法`（如 `c.e.m.mapper.UserMapper.selectById`），列表头用它显示 `[类#方法]`；
    文件:行与「跳转 Java」用插件自建的 Java 方法索引（`src/indexer/`）反查；请求维度只在日志里出现 `traceId`/`requestId` 时显示，没有就不显示。
21. **MCP 工具入参上限 1 MiB**：宿主在调用插件工具前就拒绝更大的参数（实测 1.3 MB 日志返回
    `MCP arguments exceed 1 MiB`）。大日志请走面板（`capture-open-log` 读文件）或 `render-log` 命令；MCP 的
    `sqlv_render_logs` 适合中小片段（实测 7200 行 / 935 KB 可用，median 231 ms）。

22. ~~**本版还没有插件模态对话框**~~ → **已支持（2026-11-27，插件 API 1.18）**：原版「SQL 预览」
    从 gutter 图标/`Alt+Shift+Q` 弹出 `SqlPreviewDialog`（模态窗），本版现在也是模态弹窗
    （`sqlv-preview`，`[[contributes.dialogs]]`，900×600——尺寸以 `plugin.toml` 的
    `width`/`height` 为准，2026-12-01 复核改正过此处；Esc／关闭按钮／尺寸记忆由 IDE 负责），
    渲染链与原版一致。页签形态仍可选：设置 `SQL Preview › Open preview in` 选 `tab` 即回到
    `SQL 日志` 工具窗第 5 页签（`SQL 预览`），工具窗里的「在弹框中打开」也能随时弹出当前语句。
    关掉弹窗再打开保留上次的输入与结果（清掉的只是「待打开/待改写输入框」这类瞬态标记）。
    升级前的限制与能力验证见 `docs/调研报告/20261126-2330-OpenIDEA插件弹窗能力到货验证-调研报告.md`。

23. **导航图文件上限 20,000（超限截断并警告一次）、关联上限 200,000（超限整图拒绝），且标记有索引延迟**：
    宿主的插件导航图一次最多装 2 万个匹配文件、整图 20 万个关联（定义/引用/标记/别名）。
    **关联超限**仍是整图拒绝更新（`navigation association limit reached`），Ctrl+B / usages 在这张图上不可用；
    gutter 标记默认走本插件的本机索引（`nav.localMarkers`），不受影响；渲染、预览、面板也不受影响。
    **文件数超限**在上游修复 [openidea#6940](https://github.com/l0ng-ai/openidea/issues/6940) / PR #6958（合并提交
    `ac88059`，2026-11-30）之后改为「取范围内、非 git-ignored 的前 20,000 个照常建图」，并弹一条警告说明
    「插件导航仅覆盖 <工程名> 中 M 个文件里的 N 个；可排除文件夹以缩小范围」。**已进 `v0.1.57` 正式版**（2026-12-03 05:59Z 发布）：`compare/ac88059...v0.1.57` 为 behind_by=0，该 tag 的 `crates/ide-host/src/plugins/index_ops.rs` 里 `supports up to 20,000` 字符串已消失；2026-12-03 在 nightly 实测 21,636 → 20,000，不再整份拒绝。装 `v0.1.56` 及更早版本时，文件数超限仍表现为整份索引被拒、usages 不可用。
    本版只为 Mapper 接口发布方法级关联（普通 Java 文件只发布类型定义），Mapper 特别多、方法特别密的工程
    仍可能触顶关联上限。标记还依赖索引：项目打开后宿主按 16 个文件一批索引，
    跨文件的标记得等接口那一批索引完才出现；`Index Stats` 命令给出 java/xml 索引的文件数与被跳过的文件数。
    本插件对 `*Mapper.java` / `*Dao.java` 豁免索引总预算，生成代码再多也不会把跳转目标挤掉。

## 还有一类：本版实现边界

下面这些不是平台做不到，而是本版刻意缩小了口径；每条都写清替代做法，避免把「能做」误读成「全做」。
1. **渲染不读选区**：`render-xml` 的输入是工程内 mapper 文件路径（可带 `#namespace.id`），
   不申请 `editor.read`，所以不读光标位置或选区；需要预览某条语句时用路径 + 语句 id。
2. **MPJ 联表已支持（2026-11-28）**：`leftJoin`/`innerJoin`/`rightJoin`/`fullJoin`
   的三参 / 四参别名 / 五参右别名 / lambda ON / `ext` 追加、raw join 片段、
   `selectAll`/`select`/`selectAs`/聚合族/`selectIgnore`、`groupBy`/`having`、
   `in`/`exists` 子查询均已渲染；ON 与条件列按**列自己的实体类**定别名（原版 A47 语义），
   联表实体的表名与列从工程索引读实体类得到。副表实体不在索引里时该链 `unresolved`
   （不猜表名）。列别名按原版分位：ON 侧按列自己的实体类（A47），条件/ORDER BY/GROUP BY
   一律主表别名 `t`（`columnPrefix`），SELECT 列按列自己的实体类查不到回落主表，
   `selectAll(Class)` 永远展开主表列（原版 `parseSelectAll` 语义）。子表 MConsumer 形态（`leftJoin(C, t -> t.setAlias("tt").selectAll().ge(…), left, right)`）
   渲染为 `LEFT JOIN (SELECT tt.c1, … FROM sub tt WHERE …) tt ON tt.left = 主.right`，
   子别名取 lambda 内 `setAlias`、无则类名首字母小写。联表更新与删除（`JoinWrappers.update(C)`
   / `JoinWrappers.delete(C)`，原版 UpdateJoinConverter / DeleteJoinConverter 语义）渲染整条
   `UPDATE 表 别名 [JOIN…] SET … WHERE …` / `DELETE t, t1 FROM 表 t …`：SET 全族
   （set/setIfExists/setSql/setApply/setIncrBy/setDecrBy/setUpdateEntity*）、删除目标四形态
   （delete(Class/String)/deleteAll()/缺省主别名）；方法引用 SET 列一律主表别名近似，
   setUpdateEntity 的实体值运行期不可知 → 非主键全列 `?` 占位（`@TableId` 列排除）；
   SET 条目解析失败剔除并 `partial`，全部失败 → `unresolved`（没有 SET 的 UPDATE 不是语句）。
   `in`/`exists` lambda 子查询含运行期参数时参数按位置就地嵌入（树序即 SQL 序）；
   子查询有丢条件等其它缺口仍 `unresolved`。MPJ 方法引用出现在值槽一律列对列比较
   （原版 `simple()`），子查询内渲染裸列。SELECT/FROM 侧六形态也已渲染（原版语义，
   逐形态清单见 `docs/registration/L35a.md` §16）：`selectFunc`（模板 `%s` 槽 +
   `DefaultFuncEnum` 枚举）、`selectSub`（子 SELECT 列，AS 目标属性）、
   `selectCollection`（一对多子查询 join，复用同类 leftJoin 的 ON 且该 leftJoin
   不重复渲染）、`selectAssociation`（纯映射标记不产 SQL，no-op）、`from`（数据源
   子查询，缺省别名 `tb`）、`around`（语句前后包裹，`{i}` 模板支持）。仍未做
   （`unresolved`，不出 SQL）：`join("关键字")` 自定义关键字；`selectSub`/
   `selectFunc` 子查询含运行期参数或 `{i}` 值、`selectCollection` 子/孙表不在投影
   （原版猜 snake_case 表名，本仓不猜）。
   实体注解注入（2026-11-29，原版 `injectLogicDeleteCondition` /
   `injectOptimisticLockCondition` 语义）：查询 / 删除读到实体 `@TableLogic` 时在顶层 WHERE
   末尾追加逻辑删除条件，联表 SELECT 的副表条件进该 JOIN 的 ON；联表 UPDATE 读到 `@Version`
   时 SET 末尾加自增、WHERE 末尾加版本条件。逻辑删除值取设置项
   （`preview.logicDeleteValue`），不读 `@TableLogic(value/delval)`，也不读工程 yml；
   UPDATE 不注入逻辑删除；显式 `set` / 条件已写该列时整体跳过；注入项只出现在 SQL 文本里，
   不进条件勾选区。**普通 `LambdaUpdateWrapper` 只渲染条件片段，乐观锁只能在 WHERE 侧加
   `version = ?`，SET 侧加不上**（SET 来自 mapper，本仓不出 UPDATE 骨架）；方法级批量
   （`updateById` / `deleteById` / `removeByIds`）不在渲染范围。
3. **Wrapper 渲染在 wasm 侧**：引擎 jar 的 `render` 只覆盖日志/检查/性能三类；
   `LambdaQueryWrapper` 文本→链由 `src/analyze` 解析（无 PSI 的类型推断），
   `unresolved` 时只给原因，不出 Java 代码。
   Java 源码左侧的预览图标覆盖两族：Wrapper 链根（变量声明行 / 内联 `new …Wrapper`）
   与 `@Select/@Insert/@Update/@Delete` 注解行；链内续写语句与注解方法体内的链不再重复
   出图标（一条语句一枚）。JdbcTemplate / 方法名字符串 SQL / JPA / HQL / Criteria 仍无图标
   （无 PSI，只能按名字猜，误亮比不亮更糟），见 `docs/registration/L35a.md` §13。
   预览按**光标所在语句**抽链（`preview-sql` 的 Java 文件入口）：光标落在链上取该语句，
   落在 `wrapper.eq(...)` 这类续写语句时回溯变量声明并把中间的续写语句拼上；整文件只有一个链时
   即使没有光标也取它，多个链则只在光标指明时取，不猜。实体类不在工程索引里时渲染为
   `unresolved`（无可用的字段→列投影）。页面输入框里手贴的 Wrapper 链仍按原文 SQL 处理
   （输入框是无工程上下文的纯文本通道），Wrapper 预览请走命令 / gutter 入口。
   布尔条件首参（`eq(condition, col, val)` 的 `condition`）可以是字面量或**任意运行时表达式**
   （`StringUtils.hasText(x)`、`q.getStatus() != null` 等，原版 `QueryWrapperParser.analyzeFlag`
   口径）。运行时表达式**按「成立」渲染**（MP 的 `condition` 缺省 true），条件行尾标「恒真·缺省」，
   整条渲染降 `partial`——**预览 SQL 与运行期实际执行的语句可能差这一个过滤条件**，因为它是否参与
   要到运行期才知道。字面量 `true`/`false` 分别标「恒真」/「恒假」，`false` 不参与渲染。
4. **EXPLAIN 可经宿主已连接数据源执行（API 1.21）**：平台 `database` 自 1.21 起有
   `execute-query`（仅作用于已连接源、需高风险 `database.query` 授权、max-rows 钳在 1..=1000），
   执行面不再只有 sidecar 的 JVM。宿主路径复用 `validate_live_sql` 只读闸，**先 gate 再包装**
   （2026-12-19，L-D：只读闸现在显式拒绝锁读 `FOR UPDATE/SHARE`、`SELECT … INTO`、可写 CTE 与 MySQL
   可执行注释 `/*! … */`，并修了分句器 `--\r` 与 `--`+非 ASCII 空白两个词法盲区）：
   MySQL/MariaDB 发 `EXPLAIN <sql>`，PostgreSQL 发 `EXPLAIN (FORMAT JSON) <sql>`，
   永不 `EXPLAIN ANALYZE`（会真执行）；Oracle / SQL Server 结构化拒绝——宿主单次
   `execute-query` 拿不到它们的计划（Oracle 要再读 `PLAN_TABLE`，SQL Server 计划在第二结果集），
   不假装拿到。`sourceId` 显式给就用；没给且只有一个已连接源则静默选用并明说「已选用 XXX」；
   多源且没给则报「请指定 sourceId」并列出可选源。`has_more` 写进 `truncated`，大计划不声称完整。
   sidecar 路径保留给调用方自带 `connection`（每次传 JDBC URL / 账号密码，不落盘）：引擎 jar
   自带 **PostgreSQL JDBC 42.7.1（BSD-2）** 与 **mssql-jdbc 12.4.2（MIT）**，对 PostgreSQL /
   SQL Server 跑**只读** `EXPLAIN`（PG 返回 JSON、SQL Server 返回 ShowPlan XML）；MySQL/MariaDB
   的 sidecar 仍不执行，Connector/J 是 GPLv2+FOSS、H2 是 MPL/EPL，均不在许可白名单内。
   写语句、DDL、多语句一律结构化拒绝，连接只读 + 查询超时。schema 自省仍不做，
   `sqlv_schema_context` 只格式化调用方给的结构；`sqlv_explain` 缺结果时返回 `unresolved`。
5. **schema 由调用方提供**：`sqlv_schema_context` 格式化入参里的表/列/索引，不做数据库自省；
   诊断与 inlay 在没有列清单时一律不出结果（宁可不报，也不误报）。
6. **MCP `sqlv_history_search` 默认只搜入参文本；`source="storage"` 可搜已存的历史**（2026-12-19 订正）：
   UI 的「SQL 历史」页会把快照按项目存进插件 storage（每个项目最多 10 个、单文件 512 KB，打开/捕获日志时
   自动保存）。MCP 工具按 `source` 分两路：`text`（默认）只对本次调用传入的日志文本做字面量搜索；
   `storage` 读本插件为**调用方项目**存下的历史快照（`src/mcp/handlers/history_search.rs`），响应里带
   `source` 与 `scanned_sources`，不会把「我传的文本里没有」说成「历史里没有」。仍然做不到的只有一件：
   读 IDE **全局**的 SQL 历史——平台没有供插件跨工具读取那份记录的 API。
7. **捕获只覆盖三类运行配置**：`[[contributes.javaAgents]]` 只注入 Application / Spring Boot /
   JAR Application（Run 与 Debug）；JUnit、Maven/Gradle goal、应用服务器、远程目标不注入。
   没有 agent 时用 `capture-open-log` 读工程内导出的日志文件；项目外路径需要额外文件授权。
8. **agent 的端口是静态钉的，但扫描会顺延**（2026-12-19 订正）：manifest 的 agent `args` 是静态串，
   装不下运行期协商的临时端口，所以 agent 永远绑在钉死的 `17890` 上（`DEFAULT_PORT`）。插件侧
   **不是**只拨这一个口：`capture-start` 先拨 `17890`，拨不上再扫设置项 `capture.port` 起的
   10 个端口的窗口（`src/capture/bridge.rs` 的 `probe_ports`）。也就是说设置项挪动端口**不会**让
   agent 跟着挪——`17890` 被别的进程占用时，仍要改 manifest 的 agent 参数并重启目标应用。
   另注：宿主的 WebSocket 是**纯二进制通道**（`crates/ide-host/src/plugins/websocket.rs` 把
   `websocket.send(bytes)` 一律封成 `Message::Binary`，且只把收到的 `Message::Binary` 转给插件），
   而 agent 的 WS 编解码原本只认 RFC 6455 文本帧。两边都不报错、只静默丢帧，症状是「连上了但
   一条数据都没有」，JVM 控制台 15 秒后打一条 CONFIG 看门狗报停采。agent 侧已改成入站 TEXT/BINARY
   同等接受、出站镜像对端 opcode，`WsSenderLoopEndToEndTest` 的二进制客户端用例钉住这条。
9. **引擎 jar 不入库**：仓库只钉 `engine/ENGINE_VERSION` 与 sha256；安装态首次使用需要
   `engine.downloadUrl`（默认空）。留空即不联网，直接用本地/仓库 jar，缺失时降级为纯文本模式。
10. **SQL 历史的存储位置不同**：原版把日志自动保存成 `.idea` 下的日志文件，历史页读那个目录；
   本版把快照按项目写进插件 `storage`（每项目最多 10 个、单文件 512 KB），因此历史文件不会出现在
   项目树里、不能被外部编辑器打开，也不跨机器同步。交互（文件列表 / 语句列表 / 返回 / 刷新 /
   滚动到底 / 快速预览 / 复制 / 跳转）按原版对齐。
11. **预览「更多」里的「含表列名」只占位、不可用**：把每列渲染成 `表名.列名` 需要渲染器知道
   每个列来自哪张表，这属于引擎职责，本仓不做 SQL 改写。查过两处，都没有这个开关：
   `grep -rn -i "qualif|tablePrefix|table_prefix|withTable|includeColumns|include_columns"`
   在 `src/core/` 只命中 6 处无关位置（`format.rs` 的 `JOIN_QUALIFIERS` 是格式化时识别
   `ON`/`AND` 一类的连接词；`gen/rollback.rs` 的 `qualified` 是 `表.列` 的主键拼接；
   `dialect/keywords.rs` 的 `"qualify"` 是关键字表里的一条；`perf/rules.rs` 判断列是否已带前缀；
   `log/params.rs` 的测试名），`src/sidecar/proto.rs` 零命中，`RenderRequest` 也只有
   `kind`/`source`/`dialect`/`params`/`entity_tables` 五个字段。因此菜单项存在但禁用，
   tooltip 说明需要引擎支持；等引擎侧加上该开关后，本仓只加一个 `preview-qualify` 的转发
   即可，不在平台侧拼 SQL。
12. **预览「更多」不提供「切换数据源」**：预览工作在纯文本模型上（原文 / SQL / 列信息），
   本仓没有数据源 API，也不连接数据库（`sqlv_schema_context` 只格式化调用方给的结构）；
   切换数据源只在原版的「执行 + EXPLAIN」链里有意义，本版执行面走 sidecar 的只读 EXPLAIN，
   预览页不持有数据源，因此不设该入口。用 EXPLAIN 时请用 `sqlv_explain` 并给出连接参数。
13. **预览「更多」不提供「AI 上下文」**：本仓与 AI 的通道只有平台标准 MCP 工具（`sqlv_*`，供 AI 客户端
   主动调用），没有「把当前预览整理成脱敏上下文块」的出口。**订正（2026-12-19，L-E）**：本仓的
   脱敏器 `settings::mask_text()`（手机号 / 身份证 / 银行卡 / 邮箱打码，开关 `mcp.mask` /
   `log.desensitize` / `log.displayMask`）已覆盖**四个出口**——MCP 出口（`src/mcp/mod.rs`）、
   面板行、复制/六种导出（`src/views/log_panel/logs.rs`）与 `render-log` 输出；对齐计划 N-3 / W1-2 已收。
   宿主侧也没有 AI 会话接口。要用 AI 就调 MCP 工具。
14. **预览「更多」的「分享」不联网（四档本地格式）**：没有分享服务；联网能力只有 `net:127.0.0.1`
   （连本机 agent 的采集端口，出不了本机），没有对外 HTTP 客户端。**订正（2026-12-19，L-F）**：
   分享不再只是复制——四档格式（Markdown 代码块 / Markdown 表格 / 可执行 SQL / HTML）由插件本地
   生成，可选「附诊断信息」（置信度、方言、警示与性能建议）；复制走剪贴板，HTML 那档走平台的标准
   保存对话框（`host::save_file`）由用户选路径落盘，不写文件系统路径。需要成文报告时用「更多」→
   「导出」写进 Output 面板再自行保存。
   同页的「执行计划」页签与「回滚计划」（2026-12-19，L-F + 主控接线）：执行计划页签调 `explain`
   命令，有 host 计划时画 `ExplainPlan.tree`，没有时显示「计划不可用 + messageKey + 下一步」，
   从不编造计划；回滚弹框只出计划、不执行（`rollback-plan` 只读）。
15. **屏蔽规则是「显示时过滤」，不是入队即丢**：原版在 SQL 进缓冲时就把命中行丢掉，本版在
   展示层过滤——命中行仍在缓冲文本与 SQL 历史快照里。删掉规则当场恢复显示，但「屏蔽期间
   新产生的 SQL」在历史快照里依然存在，不会凭空消失。规则按**当前项目**存（原版是应用级、
   跨项目共享），拦截次数随规则持久化（原版只在会话内计数），上限 500 条，超限拒新增而不淘汰。
16. **读取剪贴板要单独授权**：`clipboard.read` 是可选能力，宿主没授予时「从剪贴板读取」与
   SQL→Java 的「从剪贴板导入」都不可用，界面会写明原因而不是静默失败。此时可手输或粘贴；
   写入剪贴板（复制）不受影响。需要在宿主侧为该插件授予 `clipboard.read` 后才能用。
17. ~~**日志面板的「设置」按钮不打开 IDE 设置页**~~ → **已支持（2026-11-30，插件 API 1.19）**：
   齿轮现在调 `host::open_settings(Some("sql-log"))`，直接打开「插件 › MyBatis SQL Visualizer ›
   SQL 日志」子页，不再在面板里弹只读的设置摘要；宿主拒绝时（不在窗口命令/事件里，或页面 id
   不存在）退回在 Output 里写路径，按钮不会变成静默无效。权限被拒时可从通知上的
   「打开权限面板」按钮直达「设置 › 插件 › 已安装 › Permissions」（`open-permissions` 命令调
   `host::open_permissions()`；覆盖增强捕获与 `preview-sql` 的 `editor.read` 两条拒绝路径）。
   **首次打开设置窗要等宿主建窗口（插件侧改不动）**：设置窗每个 IDE 进程**只建一次**，
   这一次的耗时全在平台侧——窗口 target 几十到两百毫秒就出现，但里面装设置页的 webview
   要等宿主腾出手才导航过去；真机读数：安静时 **0.98 s**，宿主正在做启动索引（本机开着
   14.6 万文件的工程，索引写快照要 7–30 s、jdtls 启动要 30–135 s）时 **6.9–16.8 s**；
   窗口已在后再点只要 **14 ms**。三变体冷开实验（8 页 137 键 / 1 页 3 键 / 见开发计划 §三）
   证明这与我们声明的设置页数量无关：裁剪到 1 页 3 键，那 14 秒一次没少。所以本仓不做
   「优化跳转」，只做能做的一半——点击当场在状态栏写「正在打开设置…」，窗口拿到焦点或
   20 s 到期后撤掉。要更快只有平台改：预创建设置窗，或把建窗口挪出启动高峰。
   记录见 `docs/开发计划/20261202-0920-T-设置窗冷开16秒-开发计划.md`。
   **派生能力 `java.agent` 的说明暂缺**：0.1.56 的 `[capabilities.reasons]` 只收 `required`/`optional`
   里的能力（`manifest.rs:396` 直接拒），而 `java.agent` 由 `[[contributes.javaAgents]]` 派生、又不许写进
   那两个列表，所以 Permissions 页这一项只有宿主的通用说明。上游已按
   [openidea#7088](https://github.com/l0ng-ai/openidea/issues/7088) 修复（PR
   [#7101](https://github.com/l0ng-ai/openidea/pull/7101)，合并于 `8ac194c`，采用「reasons 接受贡献点
   派生的能力」，不需要新 API 档位），随 **`v0.1.57` 正式版**到货（`compare/8ac194c...v0.1.57` 为
   behind_by=0）。本仓已补这条说明：`plugin.toml` 的 `[capabilities.reasons]` 里
   `"java.agent" = "Attaches the capture agent to …"`，中文在 `locales/zh-CN.json`，Permissions 页
   这一项现在会显示插件自己的用途说明。
   原版设置页里的「修改快捷键」录制器仍做不到——快捷键页只列出默认键位并指向 IDE Keymap。
18. **项目级覆盖由宿主原生提供，无需自建**（2026-11-28 修正，原条目「没有项目级设置页」过时）：
   插件设置页右上角有 `Global / This project` 切换（设置页头注明「插件的设置；项目可以覆盖」），
   宿主读值时按当前项目取覆盖后的生效值（`plugin_settings(plugin, root)` 走项目的
   `settings.effective()`，见 `crates/ide-host/src/plugins/api.rs`）。原版 `SQL Visualizer
   （当前项目）` 的按项目覆盖语义由此覆盖，插件侧无需再做。
19. **颜色项是文本，不是取色器**：设置的 schema 只有 `boolean / integer / string / enum` 四种
   控件，CRUD 四色因此是 `#RRGGBB` 文本框（带校验与默认值），没有原版的颜色选择器。
20. **预览 SQL 区是只读展示**：原版预览编辑器可直接改 SQL；本版 web 编辑器做行号 + 高亮 + 复制，
   编辑走输入区（页签模式下）或重新从源码发起预览，保证复制与渲染始终对应同一份产物。
21. **读不到「任意」控制台，但 Run / Debug 控制台能订阅；权限被拒的捕获不会等待**（2026-12-19 订正）：
   旧文说「本平台插件读不到控制台」，那句是 API 1.20 时的口径。API 1.21 起平台给 `run.output`
   事件（中风险，仅受信工程）：宿主把每个 Run / Debug 配置的 stdout / stderr 推给插件，本仓在
   `src/capture/run_output.rs` 订阅并在激活时就挂上——**这是第一条零配置的捕获通道**，不需要 agent，
   也不需要导出日志文件。所以 SQL 来源其实是三条：`run.output` 订阅（零配置）、agent 增强捕获
   （需 `java.agent` 与 `net:127.0.0.1`，多出真实参数与耗时）、把控制台日志粘进「日志转 SQL」页签
   （无需任何权限）。仍然做不到的：读**不是 Run 配置**的控制台（Terminal、数据库控制台、服务窗口），
   以及在不受信的工程里订阅（宿主静默不发）。若安装时拒授了捕获相关权限，`capture-start` 当场报
   「增强捕获不可用」并指向粘贴兜底，不会显示成「等待目标应用启动」让用户干等。
22. ~~**详情页描述只有一整段纯文本，设置子页顺序也不受清单控制**~~ → **已支持（2026-11-30，OpenIDEA
    0.1.56）**：平台 #6776（Markdown 描述 + `description-file`，提交 `10242d2e5`）与 #6828（子页按
    manifest 数组序，`04e68f6a1`）随 0.1.56 到货。长描述现在在 `description.md`（英文为基）与
    `description.zh-CN.md`（同目录 `<stem>.<tag>.md` 约定，两者都进安装包），内联 `description` 只留
    列表卡片用的一句话；设置树按 `[[contributes.settings.pages]]` 的书写顺序排列。0.1.55 及更早的宿主
    不认识 `description-file`（清单严格反序列化，未知字段会让整个插件加载失败），所以本版把
    `engines.openidea` 与 SDK 一起抬到 `^1.19`。
23. **实体父类字段：工程内可读的祖先照常合并，读不到的祖先不再被说成「字段不存在」**（2026-11-29）。
   Wrapper 的字段→列投影沿 `extends` 向上读，父类字段在前、子类同名覆盖（`@TableField`/`@TableId`
   随字段生效，与 IntelliJ 版同一口径）；接口不追（接口没有实例字段），循环继承与超过 8 层的链在
   那一层停下。祖先源码不在工程索引里时（基类在 jar、二方包，或 `extends Model<SysConfig>` 这类框架
   基类），这条链仍按 `unresolved` 处理、不出 SQL——**变的是原因**：note 从
   `cannot map … (field not in EntityColumns)` 改成「`X` extends `Base` whose source is not in the
   project index, so a field declared there cannot be ruled out」（message key
   `wrapper.column_unmapped_parent`）。这类基类的字段请显式写 `@TableField` 列名，或让基类源码进
   工程索引。
   两条输入通道的缺列含义不同，看报错形态就能分辨：面板/gutter 预览（`preview-sql`）的列来自工程索引
   读实体源码，缺列属于上一条；MCP `sqlv_render_sql`（kind=wrapper）的列由调用方在 `entity.columns`
   里显式给出，缺列是调用方给漏了，工具没有工程上下文、也不会替你补——把父类的列一起列进去即可。
   判别方法：面板输出渲染成 `[wrapper.render.note] 包装器渲染说明（…）`，MCP 返回的是
   `message_keys` 数组。
24. **预览 SQL 会删除模板留下的纯空白行**（2026-11-30，T-D305）。MBG 风格模板把每个
   `<if>` / `<where>` / `<foreach>` 独占一行，未展开的分支只留下缩进，渲染结果中间就出现空行。
   本版在渲染出口把「整行只有空白、且不在字符串或注释里」的行丢掉：`'…'`、`"…"`、`` `…` ``
   字面量内部、`--` / `#` 行注释与 `/* … */` 块注释内部的空行原样保留，非空白字符的内容与
   顺序不变。多余空白对数据库没有意义，预览、复制、导出的 SQL 与真机执行语义等价；但把预览
   结果当文本做 diff 时，这些空行两边都不会出现。
25. **同时只能挂一个目标应用，日志缓冲不按工程隔离**（2026-12-01 登记，计划 D-05）：捕获侧只有一个
   会话（`src/capture/bridge.rs` 的单个 `Session` + `OnceLock`），`capture-start` 一次只连一个
   agent，第二个工程要连就得先停掉第一个；日志面板的缓冲也不带工程键（`src/views/log_panel/state.rs`
   单个 `Store`），所以在同一个 IDE 里切换工程时看到的是同一份流，不是「每工程一份」。
   替代做法：一次盯一个应用，换应用先 `capture-stop`；需要真并行时开第二个 IDE 窗口（各挂一个工程）。
26. **GBK 日志读成乱码**（2026-12-01 登记，计划 D-10）：文件通道只按 UTF-8 切行
   （`src/capture/file_tail.rs` 的“分段永远落在行边界、不切断 UTF-8 字符”这条不变量就是这么来的），
   中文 Windows 上 `-Dfile.encoding=GBK` 导出的控制台日志会被替换成 U+FFFD 或整行读不出，
   `Parameters:` 段的中文参数尤其明显。原版 IntelliJ 版也只在 `Charset.defaultCharset()` 上「碰巧能用」，
   没有专门的编码协商。替代做法：重跑一次加 `-Dfile.encoding=UTF-8`（或 `-Dsun.stdout.encoding=UTF-8`）
   再导出；或把日志文本直接粘进「日志转 SQL」页签——那条通道收的是插件消息里的字符串，
   不经文件解码。
27. **`@类@常量` 静态引用不支持**（2026-12-01 登记，C-05）：OGNL 里 `@c.e.Const@FIELD` 这种静态引用
   在 `src/core/xml/ognl.rs` 遇到 `@` 就判 unsupported（`static references (@Class@field / @Class@method)
   are not supported`）。出现在 `test` 里时当前实现把整条判 `unresolved`（不出 SQL；计划决策 1 落地后
   改为 fail-open：出 SQL + `partial` + 告警行）；出现在 `${}` / `<bind>` 值槽时一律不出 SQL，
   因为那两处直接改 SQL 文本，猜错会产出伪 SQL。替代做法：把常量写成字面量，或先用 `<bind>`
   赋一个字面量再引用。
28. **栈帧数等 3 项设置已接线；脱敏四出口已补**（2026-12-01 登记，计划 D-07；2026-12-19 二次订正）：
   旧文把 6 项一并写成「暂不生效」，今天全部已接线——
   - **已接线且是真开关**：`log.enhancedCapture`（`src/capture/bridge.rs`、`capture-start`：关掉即走
     日志文件回落、不注入 agent）。
   - **已接线（四出口统一打码）**：`log.desensitize`、`log.displayMask`（`settings::mask_text`）——
     面板行、`copy-line` / `copy-all`、六种导出与 `render-log` 均已打码（对齐计划 N-3 / W1-2，L-E 完成）。
   - **已接线（随 CONFIG 帧下发）**：`log.stackMaxFrames`、`log.sourceFrameSkipPrefixes`、
     `log.sourceFrameBizJarPrefixes` 由 `capture::bridge::AgentConfig` 读设置并写进 CONFIG 帧
     （`stackFrames` / `skipPrefixes` / `bizJarPrefixes`）；栈帧数钳在 12–64。这几项只对增强捕获
     （agent 通道）生效——日志文件通道不采集调用栈。
29. ~~**ShardingSphere 日志族未实现**~~ → **已支持（2026-12-17，T-PluginMiddleware P1 D-a）**：`core/log/shardingsphere.rs`
   解析 ShardingSphere 双段日志——`Logic SQL:` 起条目、`Actual SQL:` 只消费不作回填（参数/物理 SQL 不回填），
   下一条 `Logic SQL:` 或刷新结束条；开关 `log.shardingSphereEnabled`（默认开）已真实生效（关闭后这两类行按未识别行处理）。
   `Actual SQL:` 文本不单独保留（`LogEntry` 无原版 `actualSql` 附注字段，缺口已记在模块头）。
30. **`<selectKey>` 不出现在预览 SQL 里——这是有意偏离原版**（2026-12-01，计划 §七 决策 6）。
   MyBatis 3.5.19 在构建语句时就把 `<selectKey>` 摘掉：它是一次**独立**的往返（insert 前取序列，
   或 insert 后取自增主键），数据库收到的这条语句里没有它。本版按 MyBatis 行为剔除，insert 照常
   渲染出 SQL，另给一条 `xml.select_key.skipped` 说明「这里少了一次额外查询」并降 `partial`；
   **订正（2026-12-19）**：上面「IntelliJ 版会当未知标签报错」一句已过期。原版 2026-12-12 起
   （`3e6eb1d29`，D330）同样先摘除再建树：`XmlSelectKey.stripSelectKeys` 对 `<insert>`/`<update>` 的
   直接子级按合法位摘除，对 `<sql>`/`<select>` 等非法位也摘除并另给一条「真机会整份加载失败」的
   警告。所以两版在「主语句照常出 SQL」上已一致，本条不再是有意偏离。**仍剩的差别**：原版对
   非法位给失败档警告，本版一律静默摘除、只留 `xml.select_key.skipped` 一条说明（对齐计划 C-57）。
   预览的承诺仍是「数据库会收到什么」。
31. **OGNL 静态引用 `@类@字段` / `@类@方法` 不支持**：`test="@com.x.Const@ENABLED"` 这类写法在
   `test` 里按「求值失败」展开为成立（`partial` + `ognl.test.unresolved`），在 `${…}` / `<bind>` 里
   直接 `unresolved`（`ognl.unsupported`）。原因是平台没有「这个常量类里那个字段等于什么」的来源：
   没有 PSI/类型解析，也没有编译期常量表，猜一个值等于在 SQL 里写一个不存在的常量。替代做法：把
   要比的值作为参数传进预览（`params` 里给该键），或在 `test` 里直接写条件。
32. **`code.semantics` 只有 XML→Java 一个方向**（2026-12-06 登记，API 1.21）：`mapper-goto` 的解析
   链路是「内存索引 → `code.semantics` → 磁盘回源」。`code.semantics` 能回答「XML 语句 id → Java
   方法位置」，反过来 Java→XML 它答不了——Java 侧由 JDT/LemMinX 管，不在它的语义图里，所以仍走
   磁盘回源 + Find-in-Files。`ensure_xml` 也还是两级（索引 → 磁盘），没有第三级。
33. **`jdt://` 可读，但 jar 内的 mapper 不支持**（2026-12-06 登记）：`code.semantics` 返回的符号
   路径能解析到 `jdt://` 开头的依赖 jar 内条目（路径可读），但**位置索引只收工程内的 `.java`**，
   jar 里的 mapper 接口与 XML 不在索引范围内，跳转与预览都拿不到。替代做法：把依赖 jar 的源码解出来
   作为工程的一部分，或直接把 XML 路径喂给 `render-xml`。
34. **EXPLAIN 能跑了；仍开着的只剩 `engine.javaPath` 未接线**（2026-12-06 登记，2026-12-19 订正）：
   旧文说「成功路径仍 blocked」，其中两条已不成立——
   ① **命令入口已接**：`explain` 命令（Find Action）读选区或光标处的语句，经宿主 `database_execute_query`
   发到**已连接**的数据源（API 1.21，需高风险 `database.query`），结果写 Output；没连数据源时给
   「不可用」的结构化说明，不假装拿到计划。Oracle / SQL Server 的宿主路径仍拿不到计划（见第二节第 4 条）。
   ② **在命令内起 JVM 已不需要**：走宿主路径不启进程；只有调用方自带 `connection` 的 MCP
   `sqlv_explain` 才起 sidecar（引擎 jar），而它由 MCP 调用（预算 60 s），不受命令的 5 s 看门狗约束。
   ③ ~~**`engine.javaPath` 仍零读取**~~ → **已接线（2026-12-19，L-D）**：`sidecar::lifecycle::resolve_java`
   读该项，解析顺序为 `MPSV_ENGINE_JAVA`（仅原生测试）→ `engine.javaPath`（按填写内容原样使用，不留白）→
   `JAVA_HOME` → `PATH`（对齐计划 D-03 / W1-9 已收）。
35. **inlay 列提示与列级诊断在生产不可达**（2026-12-06 登记）：`src/providers/inlay.rs` 的列提示与
   `src/providers/diag.rs` 的列诊断都要经 `providers::set_column_lookup` 拿到「表 → 列」，
   而该函数**没有任何生产调用方**——全仓只有 `inlay.rs:185` 的测试复位会调 `set_column_lookup(None)`。
   结果是这两条能力只在单测里成立：真实工程里永远拿不到列名，提示与诊断一律不出现（也不会报错，
   因为「没有 schema」被当成正常的缺省）。
   这不是 bug，是**没接线**：`ColumnLookup` 是个裸函数指针 `fn(&str) -> Option<Vec<String>>`，
   要接通得先有「进程级 schema 缓存 + 谁去填（`describe-table` 的结果？）+ 一个读缓存的函数」三件，
   属新功能。当前替代做法：用「表结构」页签或 `sqlv_schema_context` 显式查列名。
36. ~~**面板状态无法按窗口隔离——`post_view_message` 是广播**~~ → **已解锁（2026-12-08，宿主
   `0.1.59-nightly.20261207`）**：上游按我们的 [#8420](https://github.com/l0ng-ai/openidea/issues/8420)
   修了，[PR #8425](https://github.com/l0ng-ai/openidea/pull/8425)（merge `3dd6c76`）让
   `HostApi::post_view_message` 带 `client: Option<&str>`，与 `open_terminal` / `reveal` / `set-badge`
   同一套投递：**在窗口的命令或事件里推送只到那个窗口的 view**，没有窗口上下文（`activate`、后台任务）
   时才仍按广播发。签名没变（`views.wit` 只补了注释），所以本仓的 `2026.12.7` 包直接受益，
   不需要抬 SDK、不需要重新授权。
   登记时的旧读数（留档）：两个工程同时等 agent 时，在 A 窗口点「启用增强捕获」，两个窗口的
   `capture_waiting.attempts` 一起归 2 再一起往上爬（2 → 29 → 30）——那是读侧被广播抹平。
   等待态的分表（`WaitKey` / `waiting_in(root)`）本来就是对的存储，现在用户也能看到隔离效果了。
   **仍存在的边界**：捕获会话本身仍是进程级单例（§25），一次只盯一个应用；「各窗口各显示自己的
   等待态」与「同时等两个应用」是两件事，后者仍未做。
37. **单次整文件读取有三道上限（2026-12-08 起）**，三道都要知道，因为它们拒的不是同一件事：
   ① **IDE 给的 16 MiB**——宿主自己的读文件上限，插件改不了；超过它就打不开，
   报的是「文件大于 16 MiB」（这句是插件的翻译，原文是宿主的 `file is larger than 16 MiB`）；
   ② **单次命令的 CPU 预算**——IDE 给每次插件调用 5e9 fuel，超了按崩溃处理（插件重启、索引与日志面板
   全部清空）。**在任务上下文里跑就不受这条约束**：「打开捕获日志」现在整条链都在 `begin_task` 里，
   实测 2 / 12 / 30 / 50 MiB 的日志都能打开（50 MiB 那次堆峰值 144 MiB，面板按 ③ 截到 8 MiB）。
   所以真正拦住大文件的是 ① 和 ③，不是 CPU；
   ③ **插件整份读 32 MiB**——给「文件已开在编辑器里」那条路留的第二道内存闸（那条路绕开 ①）。
   替代做法都一样：在编辑器里只截取需要的一段，或日志按时间段分段导出、一次打开一段。
   想看当前占用：命令面板执行**「内存读数」**（`memory-stats`），它报当前堆、峰值与三个 store 的用量。
38. **SQL 日志面板内存里只保留最新 8 MiB 文本**：更早的行按整行丢弃，状态里会标出「已截断」——
   不静默。已保存的 SQL 历史文件不受影响，仍在盘上；面板的「清空」也可以随时把缓冲释放掉。
39. **IDE 的导航索引最多覆盖 20,000 个文件（宿主上限，插件改不了）**：宿主自己的导航图
   `crates/ide-host/src/plugins/navigation.rs:15` 写着 `const MAX_FILES: usize = 20_000`，第 20,001 个
   不重复路径会被它以 `navigation file limit reached` 拒掉——**静默拒绝**，不写日志，只给用户一句
   「插件导航索引未完成」。后果：文件数超过 2 万（只数 java/xml 这类被 `extensions` 选中的）之后，
   新加入的文件**根本不会送到插件**，那些文件的「跳转 Java / 跳转 Mapper XML」不可用。
   `index-stats` 现在会打一行 `-- navigation: IDE cap 20000 files, this project reached N`，
   到了上限再补一句「files past the cap never reach the plugin」。这不是本仓的 `max_files`
   （那条只限制我们自己的位置索引，与宿主导航无关）。
40. **两个索引有内存预算**：Java 方法索引 64 MiB、mapper XML 语句索引 24 MiB（都是按堆估算）。
   预算满时新文件不进索引（`index-stats` 会报 `skipped` 计数），表现是那部分文件的「跳转 Java /
   跳转 Mapper XML」不可用，而不是插件崩溃。
41. **SQL 日志行的数据库角标只来自 agent 的连接 URL**（2026-12-16，T-SqlLogDbTypeBadge，对齐原版
   IntelliJ 版）：角标唯一来源是增强捕获（agent）事件里的 `url`（connect 的 JDBC URL），按
   `core::dialect::jdbc_url` 的子协议表得到 `方言` 或 `方言 · 库名@host:port`；`user:password@`、
   Oracle thin 登录前缀与整个 query 串在解析期剔除，原始 URL 不进面板 state、日志文本、历史或导出。
   - **无 URL 的行不显示角标**（控制台日志、粘贴的语句、旧 agent）：不回落成设置里配置的方言
     （`dialect.default` 只用于格式化/预览），也不从 SQL 文本猜。
   - **不读 MyBatis(-Plus) 的 `databaseId`、不读实例的 SQL 兼容模式**：原版也如此（磐维
     `db_compatibility`、GoldenDB `oracleMode` 两次成文撤回同理）。
   - 因此海量 Vastbase（Oracle 兼容模式、`databaseId=oracle`）若用 pgjdbc 的 `jdbc:postgresql://`
     连接，角标如实显示 `[PostgreSQL]`；只有 `jdbc:vastbase://` / `jdbc:dws:iam://` 才显示
     `[Vastbase]`。想纠正请显式改设置里的方言（角标不变），或另行立项（见
     `docs/开发计划/20261216-2145-T-SqlLogDbTypeBadge-…-开发计划.md` §1.7/T6）。
   - 不展示连接名（agent 协议里没有）；Oracle TNS 长描述形态不猜。
42. **插件改不了自己的设置（2026-12-19，B-49）**：平台的 `settings` 接口只有 `get` / `open` /
   `open-permissions`（`sdk/rust/openidea-plugin/wit/views.wit`），没有写入 API；`project.write`
   写的是工程文件，不是全局设置存储。所以 `settings-import` 只校验一份 JSON 并输出
   「键: 当前值 → 导入值」的待改清单（`settings-export` 可全量导出 144 个声明键），改值必须
   在 设置 › 工具 › MyBatis SQL Visualizer 的对应页手工进行——不要在别处找「一键导入」。
