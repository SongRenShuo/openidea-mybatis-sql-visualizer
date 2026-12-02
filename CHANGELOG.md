# 更新记录

发行说明的唯一来源，`.oiplugin` 的 change notes 由它生成。
每条一行、一版不超过八条：用户在升级弹窗里能一眼看完。

## [2026.12.3-beta.1]

第三个内测版。装了 `2026.11.30-beta.2` 的用户会收到升级提示。

### 新增

- Wrapper 预览按实体注解补注入：`@TableLogic` 给查询 / 删除追加逻辑删除条件（值取设置项，不读注解的 `value`/`delval`），`@Version` 给联表 UPDATE 追加 SET 自增与 WHERE 版本条件；显式写了该列就跳过，注入项不进条件勾选区。
- 插件详情页改用 Markdown 长描述（分段与列表），中英各一份；插件列表卡片仍用一句话简介。
- 授权对话框与「设置 › 插件」里，每个能力下方显示插件自己写的用途说明与拒绝后的降级方式。
- 权限被拒时（增强捕获、无参预览的 `editor.read`），通知上多了「打开权限面板」按钮，直达本插件的 Permissions 列表。

### 修复

- 实体继承父类时，Wrapper 渲染把父类字段当成「字段不存在」，条件整条丢掉、SQL 不出。现在沿 `extends` 读工程内的父类，父类字段照常映射；父类源码读不到（jar、二方包、框架基类）时改说「父类源码不在工程索引」，不再断言字段不存在。
- 实体没写 `@TableField`/`@TableName` 时，列名与表名的驼峰转换改为 MyBatis-Plus 的朴素规则：`URLPath` 转 `u_r_l_path`、`userID` 转 `user_i_d`。此前按「连续大写算一个词」转成 `url_path` / `user_id`，渲染出的名字与真实 SQL 不符。

### 变更

- 日志面板的齿轮不再弹只读的设置摘要，直接打开「插件 › MyBatis SQL Visualizer › SQL 日志」设置页；打开失败时退回在 Output 里写路径。本版要求 OpenIDEA 0.1.56 或更新（插件 API 1.19）。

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
