# 更新记录

发行说明的唯一来源，`.oiplugin` 的 change notes 由它生成。
每条一行：用户在升级弹窗里能一眼看完。条数不设硬上限（2026-12-06 定），但一条只说一件事。

## [2026.12.8] - 2026-12-08

本版不抬能力基线（`engines.openidea` 仍是 `^1.21`，能力清单未变），升级不需要重新授权。
**插件代码没有变化**：这一版修的是发行链——自建市场索引的 `digest` 一直填的是发行包的 sha256，
而宿主比对的是「清单声明的文件集」的内容摘要；两者不等就整包拒收
（`the download does not match the marketplace's entry`），已装的还会被移出安装目录。

### 修复

- `2026.12.8 — 修自建市场索引的安装与更新：索引 digest 改为清单声明文件集的内容摘要（`029ce142…`），宿主的 `verify_market_package` 重新通过；升级不再把已装的插件移出安装目录。`

### 工具与门禁（不进 `plugin.toml` 的 change-notes）

- `scripts/package-digest`：从 `plugin.toml` 推出声明文件集并复算内容摘要，带自测（`scripts/package-digest/test.sh`）。
- `scripts/check-market-digest.sh`：索引 `digest` 不得等于登记表的 `sha256`（那是压缩包哈希）。
- `scripts/check-market-caps.sh`：索引条目的 `capabilities` 必须等于清单的 required ∪ optional ∪ 派生（上游 `l0ng-ai/openidea#8720`）。

### 已知限制

- 本版没有插件功能变化，升级只为把发行链修好；上一版 `2026.12.7` 的功能条目仍然有效。

## [2026.12.7] - 2026-12-07

本版不抬能力基线（`engines.openidea` 仍是 `^1.21`，能力清单未变），升级不需要重新授权。
主线是三件：日志与 SQL 历史不再被 Java 源码污染、工程树右键按文件类型显示、「生成 CRUD」接上 Java 实体类。

### 新增

- 「生成 CRUD」可直接对 Java 实体类执行：读 `@TableName` / `@TableId` / `@TableField` / `@TableLogic` / `@Version`
  与父类链上的字段；逻辑删除列与乐观锁列按注解**指名的列**出语句，不按 `deleted` / `version` 这类命名约定去猜。
- 只有表结构时照旧可贴 JSON 描述执行，两条入口并存。

### 修复

- 跨 mapper 扫描超过上限时**拒绝整条重命名**：以前按排序把「其它命名空间的 mapper」截断到 256 个，
  第 257 个之后的文件不扫——带全限定引用的文件若恰好排在后面，重命名会报成功却漏改那条引用
  （运行期才 `BindingException: Invalid bound statement`）。现在其它命名空间的 mapper 文件总数
  超过 256 就直接取消本次重命名并说明原因，一条编辑都不产出；256 及以下照常工作。
- 重命名同步**跨 mapper** 的全限定嵌套引用：`OrderMapper.xml` 里
  `<association select="com.acme.mapper.UserMapper.findById">` 这种指向别的 mapper 的全限定引用，之前只在本命名空间的 XML 里找，
  改 `UserMapper.findById` 时它不会跟着改，于是 `OrderMapper` 的 `resultMap` 每行都在解析一个不存在的语句
  （`BindingException: Invalid bound statement`）。现在会扫其它命名空间的 mapper（一次最多读 256 个文件，排序后截断——
  限的是文件数而不是时钟，同一份重命名每次都命中同一批文件），只认**全限定且前缀逐字节等于本命名空间**的引用、只换尾段；
  别的命名空间里的裸名（解析到它自己的命名空间）与缩写前缀一律不动，`refid` 照旧不碰；读不到的文件跳过，
  不让一条过期的文件把整条 rename 拦死。
- 重命名 mapper 方法时，`<resultMap>` 里 `<association>` / `<collection>` 的 `select="旧名"` 不跟着改，命令还报成功。
  根因一：`plan_method` / `plan_statement` 只收集语句 id 的**声明**、不收集**引用**，`XmlFacts` 里没有属性表，
  `select=` 从没被读出过；新增 `nested_select_refs` + `add_nested_select_edits`：裸名命中、
  本命名空间全限定只换尾段保留前缀、异命名空间（`com.other.OtherMapper.findById`）不动、
  单引号与双引号同一条分支，`refid`（指向 `<sql>` 片段，不是语句）不碰。
  根因二（真机复验才暴露）：宿主索引喂 `/` 路径、`locate` 回填 `\` 路径，`namespace_files` 的字符串去重挡不住，
  同一 XML 进 plan 两次，两条编辑被拆到两个条目，宿主按路径落盘只应用了一条；
  现在先把 `\` 归一成 `/` 再去重，一个文件只有一个键。
- 「导出可见行集」的四个导出格式点不到：弹层一开就被同一次点击关上（点了之后 `#exportMenu` 立即 `hidden`）——
  `click` 处理器调完 `openExportMenu()` 没 `stopPropagation()`，同一次点击继续冒泡到 document 的「关闭所有浮层」。现在弹层留得住。
- 工程树右键 mapper XML 上的「检查 SQL」「性能建议」是死项：这两个命令对以 `<` 开头的文本一律拒
  （`cmd.mapper_xml.not_sql`），而 mapper XML 必然以 `<` 开头，那两项在 XML 上只会报错；菜单 `when` 现在只留 `.sql`。
- 工程树右键的「还原 mapper XML」「检查 SQL」「性能建议」「还原 SQL 日志」点完不置前：成功路径只写 Output，
  Output 页签没开着时右键看起来毫无反应；现在与「生成 CRUD」「Describe Table」同口径（`emit_showing`）。
- Wrapper 预览的提示把话说错：实体其实有 `@TableName` 和部分 `@TableField`，旧文案却说成「没有 `@TableName` / `@TableField`」；
  现在说清是「部分字段没有 `@TableField`，列名按默认命名」。
- 上一条提示现在会列出**哪些**字段走了默认命名（前 6 个 + 「and N more」；只有表名是推导的时候改说表名），不再只说「部分列」。
- SQL 历史里出现 Java 源码：日志的多行注释块关闭后，后面的正文曾被整段吞成一条「SQL」，
  一个真实的 `UserServiceImpl.java` 因此「解析」出 19 条假 SQL（现为 0 条）。
- 「捕捉 › 打开日志」把 `.java` 当日志读：现在读入后、解析前直接拒绝，并说明该指向应用导出的日志文件；缓冲区与 SQL 历史都不再被源码污染。
- 「还原 SQL 日志」在源码文件上报出 `entries: 0` 这种**看起来像成功**的读数：现在明确拒绝并给出替代做法。
- 「检查 SQL」「性能建议」在源码文件上打印 `class: UNKNOWN` / `score: 0 (low)`：那不是「检查过、没问题」，现在提示这不是 SQL 文本。
- 「打开工作台」选中非 SQL 文件时把整份源码塞进预览框并标成「精确」：现在输入框留空，并在 Output 说明原因。
- 面板输入框里的 Wrapper 链现在真渲染出 SQL：此前一条 Java Wrapper 链被标成精确 SQL；
  渲染不了时降级为「未解析」并提示去编辑器预览。
- 「生成 CRUD」对普通 Java 类报 `cmd.json.invalid`：现在提示「这不是 MyBatis-Plus 实体类」并说明它读哪些注解。
- 「生成 CRUD」读不到父类时静默给出不全的列：现在明确提示「父类读不出来，它声明的列可能缺失」。
- 生成 CRUD 成功后自动切到 Output 页签，不再静默。
- `.log` 拒收文案指向真实菜单名「打开捕获日志」，空态提示指向真实按钮名「开始捕捉」。
- 工程树右键的「SQL Visualizer」子菜单对**任何**文件都显示 8 项（`pom.xml`、目录、Java 源码上一样多）：
  现在按文件类型显示——Java 类 2 项、SQL 文件 3 项、日志文件 3 项、mapper XML 2 项
  （`检查 SQL` / `性能建议` 随后从 `.xml` 撤掉，见上一条）；目录只剩「打开工作台」。
- 增强捕获连不上钉在 17890 的 agent：宿主按 `plugin.toml` 里 `[[contributes.javaAgents]]` 的 `args="port=17890"`
  把 agent 钉在 17890，而 `capture.port` 是用户可以挪的设置；把它改成 17891 后插件只扫 17891–17900，
  两边永远错开，面板一直说「没有服务在监听」。现在窗口扫完会兜底再试一次 `DEFAULT_PORT`（17890）。
- 增强捕获把别家的 WebSocket 当成自己的 agent：端口上有服务完成 WS 升级，不代表它就是本插件的 agent；
  现在升级成功后 250 ms 内收不到 `HELLO` 就断开、继续扫下一个端口，并报 `capture.not_our_agent`
  （「端口上有服务在应答，但没回捕获握手」）——与「没有服务在监听」是两句不同的话。
- 端口回退时状态栏把话说成占用：`capture.port` 高于清单钉的端口时，扫完窗口回退下去，
  旧文案说「{first} 被占用」，可那个端口上什么都没有；现在说「agent 在端口 {port} 上（{first} 上没有服务）」，
  Output 侧同步改用 `capture.start.deferred.backward`。

### 优化

- SQL 历史改为保存**已渲染的 SQL 条目**：打开即读，不再每次开页重新解析；参数已代进 SQL，来源只作副标题。
- MCP 的 `sqlv_history_search` 与面板共用同一份历史判定（按条目匹配，不再按行），两边对「有哪些历史」只有一个答案。
- 「回滚方案」从工程树右键移除：它要的是一段 JSON 描述，工程树里没有对应的文件类型；命令面板与 MCP `sqlv_rollback_plan` 照旧可用。
- 已知限制：从 `2026.12.6` 升级上来时，机器上已有的 SQL 历史（旧格式快照）不再出现在列表里；
  文件没被删除，界面也不再提示跳过（本版移除了旧数据兼容层）。
- 已知限制：`@TableId(type = IdType.AUTO)` 的自增信息本版没读，`INSERT` 的列清单仍会包含自增主键列。

## [2026.12.6]

能力基线抬到插件 API **1.21**（OpenIDEA `v0.1.58` 正式版，2026-12-07 发布）。
这个包在 `v0.1.57`（API 1.20）上加载不了，升级 0.1.58 即可。

### 新增（API 1.21）

- 捕获重试改由宿主定时器 `schedule` 驱动（上游 l0ng-ai/openidea#8195）：面板不再自己轮询，
  退避档位只保留一份，两个工程窗口同开也不再互相重置。
- 跳转优先问 IDE 的语言服务器（`code.semantics`）：重启后索引没回灌，也能从 mapper XML 跳到 Java 方法。
  仅 XML→Java 一个方向；jar 内的 mapper 不支持（实测 `jdt://` 的结果落在工程根之外）。
- 运行控制台直接捕获（`run.output`）：应用日志里的 SQL 不配 logback、不挂 agent 就能进面板。
  仅受信任工程；能力可拒，拒绝时其余捕获路径照常。
- 展开工程树目录时增量预热索引，缓解重启后大量文件没进索引。
- 语句 id 与方法名上带按钮的悬停卡（预览 / 跳转 / 检查）；运行控制台里的 `Preparing:` / `Parameters:` 行可点击还原。
- SQL Visualizer 工具窗按钮上显示未查看的 SQL 条数。
- Database 工具窗：表节点可「在查询控制台打开」「查看表数据」，并补上数据源 / schema / 列三级右键菜单。
- 跨语言重命名：改 Mapper 接口方法名会同步改 XML 里的 statement id 与 resultMap 引用
  （只读 / 跨工程根 / id 冲突时拒绝并说明）。

### 修复

- 重启后面板里四个「跳转」入口报未索引或没反应（P28）：「SQL 历史」两处接上按需回源；
  日志行右键两处原本查不到就静默返回、且前端按钮直接置灰，现在按钮按「这一行有没有来源」启用，
  确实找不到时在 Output 给出提示。

### 构建

- nightly release 不附 `openidea-plugin` CLI 资产：`build.yml` 改为「缓存 → 下载 → 按 tag 源码构建」
  三级兜底（首次约 17 分钟）；`market-refresh.yml` 去掉从不使用的 CLI 安装步骤。

## [2026.12.5]

正式版。装了 `2026.12.3` 的用户会收到升级提示：新增 Database 工具窗的表结构描述，修掉自动捕获超宿主 500 ms 预算被杀的问题。

### 新增

- `describe-table`（F26）：Database 工具窗的表/视图节点右键「Describe Table」读表结构——列、索引、外键、注释按宿主返回值原样列出；宿主没给的值标「未提供」不编造，集合到 4096 上限时标注。
- 「SQL 转 Java」命令并绑定 `Alt+Shift+J`：编辑器选中或整篇 SQL 送进日志面板的「SQL 转 Java」页签。

### 修复

- 自动捕获超过宿主 500 ms 预算被 `timed out after 500ms` 杀掉：探针超时由 300 ms 收到 120 ms，自动启动再加 400 ms 总预算闸，超预算立刻显示「等待应用」而不是被清掉。
- 「自动开始监听」改在工程出现时补启动、按工程去重、停止改按会话生效；亚毫秒耗时不再被抹成 0。
- Wrapper 预览：光标落在方法体内时改走该方法自己的 Wrapper 链；无注解的 Service 不再报「注解缺字符串值」；渲染说明不再塞进「未能还原的原因」。
- `describe-table` 等可选能力被拒时，消息写清去哪里授权，且只说一遍。
- 快捷键设置页改成只读参考，并修掉 EXPLAIN 那一行的错事实。

### 优化

- 市场分类改为 frameworks / tools / linters，与同类 MyBatis 插件同货架；能力基线抬到 OpenIDEA 0.1.57（插件 API 1.20），新增 `database.schema` 可选能力。

## [2026.12.3]

首个正式版（插件市场）。装了 `2026.12.3-beta.1` 的用户会收到升级提示。同版本重发：内容已包含今日合并的预览顶行、索引让路、设置项接线与历史跳转修复。

### 新增

- Wrapper 预览按实体注解补注入：`@TableLogic` 追加逻辑删除条件（值取设置项），`@Version` 给联表 UPDATE 追加 SET 自增与 WHERE 版本条件；显式写了该列就跳过。
- 插件详情页改用 Markdown 长描述（中英各一份）；授权对话框与「设置 › 插件」里每个能力下方显示用途与拒绝后的降级方式，权限被拒时通知上带「打开权限面板」。

### 修复

- 设置里「项目启动时自动开始监听」「自动保存历史 SQL」「首次使用时自动下载引擎」以前只存值、没有任何行为，现在真正生效：开启后激活会自动连接（失败说明原因），关掉自动保存后历史页签不再写快照，关掉自动下载后不再取引擎。
- 实体继承父类时 Wrapper 渲染把父类字段当成「字段不存在」、条件整条丢掉；列名/表名驼峰转换改为 MyBatis-Plus 朴素规则（`URLPath` → `u_r_l_path`）。
- 预览顶行不再把文件路径塞进「来源」：日志来源显示 `出处: 类名#方法`，编辑器来源不显路径；工具栏由 8 个文字按钮收成 4 个图标开关 + 3 个动作，窄窗不再挤爆（「复制错误信息」移到横幅）。
- 冷启动时索引不再长时间占满单线程：位置索引按片入队、启动 30 秒内降配，gutter 图标不再因等待超过宿主 50 ms 预算而丢失。
- SQL 历史里「跳转 Java 方法 / 跳转 Mapper XML」失败时不再静默：条目没有 `类名#方法`、工程索引里找不到该类方法、文件打开失败，三种都写明原因；能找到时照旧打开并定位到行。

### 变更

- 日志面板的齿轮直达「插件 › MyBatis SQL Visualizer › SQL 日志」设置页；本版要求 OpenIDEA 0.1.56 或更新（插件 API 1.19）。设置页把 61 个本版用不了的项标成「（本版不可用）」并集中到页尾「未实现（本版）」分组；「自动保存历史 SQL」默认关闭，需要时在设置里打开。

## [2026.11.30-beta.2]

第二个内测版。装了 `2026.11.30-beta.1` 的用户会收到升级提示。

### 新增

- Wrapper 条件补齐原版口径：`notLike` / `notLikeLeft` / `notLikeRight`、`notBetween`、`nested` / `not` / `func`、`orderBy` / `orderByStr` / `groupByStr`、`first`、`comment`，以及按原版收成带括号组的 `allEq`。
- 布尔条件首参（`eq(condition, col, val)` 里的 `condition`）接受任意运行时表达式（`StringUtils.hasText(x)`、`q.getStatus() != null`），按「成立」渲染并降 `partial`——它到底参不参与要到运行期才知道，预览与实际执行的语句可能差这一个过滤条件。

### 修复

- 恒假的布尔前缀条件过去会把整条 where 丢掉，现在按原版不参与渲染。

### 变更

- 预览页签给每个条件标出三档来源（恒真 / 恒假 / 运行时），点击 chip 不再翻转条件勾选。

## [2026.11.30-beta.1]

内测版。装了 `2026.11.29` 的用户会收到升级提示；装了本版的用户，正式版发布后照常升级。

### 修复

- 快速预览与 IntelliJ 版对齐：工具栏按钮改为开关，在日志列表下方打开停靠面板并跟随选中行；可就地编辑，编辑后固定，「恢复并跟随」回到原 SQL。以前是跳到「SQL 预览」页签。
- 渲染、校验、CRUD、回滚计划这类命令不再抢开「输出」页签：结果本来就在预览面板里，多弹一个页签只是噪音。构建号、索引统计这类没有别的落点的诊断命令仍然会打开它；出错时也会。

### 变更

- 插件标识改为 `songrenshuo.mybatis-sql-visualizer`。**装过旧版的请先卸载旧版**：宿主按标识分目录安装，改名等于一个全新插件，两者会同时出现在插件页。
- 发行版的插件市场索引每日自动并入官方索引；本仓另提供一份含本插件的自建索引，装签名包时需要把市场地址指向它。

## [2026.11.29]

首个正式版。`0.1.0` 是切换前的试验版，已撤下，其功能并入本版。

> **本版已撤下（2026-11-29）**：包内插件 id 仍是改名前的 `songrenshuo.mybatis-plus-sql-visualizer`，
> 宿主按「包内 id = 索引 id」校验会判不符（`verify_market_package`），故 GitHub 与 Gitee 的发行版
> 与 tag 均已删除，不再提供下载。内容已进入 `2026.11.30-beta` 内测线，正式版 `2026.11.30` 发布后照常升级。

### 新增

- 16 个命令：渲染 mapper XML、校验 SQL、性能建议、生成 CRUD、回滚计划、渲染 SQL 日志、捕获启停与状态、打开日志、索引统计，以及预览 SQL（mapper 语句 / 路径 / 行内 SQL / 当前编辑器 / 注解 SQL / iBatis 2 / MyBatis-Plus Wrapper 链）与差异预览（原文↔SQL）；mapper 语句行的 gutter 按钮、`Alt+Shift+Q`、右键三处入口。
- `SQL Visualizer` 工具窗五个页签（SQL 日志 / 日志转 SQL / SQL 转 Java / 历史 / SQL 预览），46 项设置分页，界面中英双语；导航、SQL 注入与 inlay 默认开启，诊断默认关闭。
- 日志列表按原版形态（`#序号 [时间] 耗时 [库] [类#方法]`、折叠 `… (+N)`、类型色条与徽章、按方法/请求/模板聚焦），SQL 历史两级浏览，快照按项目持久化。
- 编辑期反馈：语句与 ResultMap 标记、`*Mapper.xml` 文件图标、SQL 高亮、Mapper↔XML 双向跳转、语句悬停出 SQL、INSERT 列 inlay、列名与方言引号诊断；gutter 标记由宿主图绘制，大工程不再触顶导航关联上限。
- 纯逻辑引擎：XML 动态标签、受限 OGNL、include 环检测、注解 SQL、iBatis 2.x、15 方言、参数绑定、21 条性能规则、CRUD 与 Java 生成、四族日志解析；中文注释与中文标识符不再导致索引崩溃。
- Java agent 经回环 WebSocket 实时捕获，无 agent 时读导出日志；引擎 sidecar 按版本与 sha256 钉住，不匹配降级纯文本。
- 12 个只读 MCP 工具复用同一引擎，结果带 `exact` / `partial` / `unresolved`；生成 SQL 判不出来时标 unresolved 并给原因，绝不猜。

### 变更

- 版本号改成日期制 `YYYY.M.D`（与原版 IntelliJ 版一致），发行标签同步改成不带 `v` 前缀的版本号原文。
