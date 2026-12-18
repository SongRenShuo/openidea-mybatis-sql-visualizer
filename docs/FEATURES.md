# Feature scope

> 201 条功能的逐条映射（编号 F01–F201、证据行号）在主仓报告第 3 章（提交 `816e8c0a0`）。
> 本文件是**本仓的范围约定**：每组做到什么档、哪些明确不做。逐条编号变化时两处同步。

## 1 四档总账

| 档位 | 条数 | 含义 |
| --- | ---: | --- |
| 现成可做 | 98 | 平台接口已具备，只需按新形态重写 |
| 变通可做 | 84 | 无直接接口，可组合达成，或有精度/体验损失（含 F26，2026-12-19 翻案移入，见 §3 注） |
| 需上游 | 1 | 控制台输出读取（PR #5361 open） |
| 不可行 | 18 | 不迁移，文档与设置页明示 |

## 2 分组分布

| 组 | 范围 | 条目 | 现成 | 变通 | 上游 | 不可行 |
| --- | --- | ---: | ---: | ---: | ---: | ---: |
| A1 gutter 触发面 | F01–F21 | 21 | 5 | 14 | 0 | 2 |
| A2 Action/右键 | F22–F28 | 7 | 2 | 5 | 0 | 0 |
| A3 工具窗与面板 | F29–F38 | 10 | 7 | 3 | 0 | 0 |
| A4 Wrapper/MPJ/其他 ORM | F39–F51 | 13 | 0 | 13 | 0 | 0 |
| A5 XML/注解/iBatis | F52–F60 | 9 | 5 | 3 | 0 | 1 |
| A6 JPA/Hibernate | F61–F71 | 11 | 0 | 9 | 0 | 2 |
| A7 JdbcTemplate/字符串 | F72–F75 | 4 | 1 | 3 | 0 | 0 |
| A8 参数与语义还原 | F76–F91 | 16 | 12 | 4 | 0 | 0 |
| A9 方言与格式化 | F92–F98 | 7 | 4 | 1 | 0 | 2 |
| A10 agent 捕获 | F99–F113 | 15 | 12 | 3 | 0 | 0 |
| A11 日志链与面板 | F114–F132 | 19 | 14 | 3 | 1 | 1 |
| A12 执行与安全 | F133–F149 | 17 | 4 | 10 | 0 | 3 |
| A13 生成与转换 | F150–F162 | 13 | 12 | 1 | 0 | 0 |
| A14 MCP 工具 | F163–F175 | 13 | 7 | 5 | 0 | 1 |
| A15 平台接入 | F176–F201 | 26 | 13 | 7 | 0 | 6 |
| **合计** | | **201** | **98** | **84** | **1** | **18** |

## 3 明确不做（18 条）

> **2026-12-19 复核（对齐原版计划 §五）**：本表原 19 条，按 API 1.24 逐条重判——**F26 翻案移出**（API 1.20
> 的 `database.table.context` 已接 `describe-table` / `open-query-console` / `view-table-data` / `generate-crud`，
> `plugin.toml` 的四条 `database.table.context` 菜单；§1 / §2 的「不可行」因此 19 → 18、「变通可做」83 → 84），
> **F178 改「部分」**（`host::open_settings(Some(page))`
> 自 API 1.19 起能直达子页；「进 IDE 全局搜索」本身仍无 API，`docs/能力档.md` N24 仍是硬约束）。两条都改记在 §6
> 「增量能力登记」。**计数口径**：F178 仍留在本表（划线），所以总账是「18 不可行，其中 1 条实为部分可做」——
> 不再把它从「不可行」列减掉，这样 §1 / §2 / §3 三处数字互相咬合（18 = 本表行数）。其余 17 条按 `docs/能力档.md` §1 的
> N1–N28 仍是现行硬约束。
>
> 另：补全（`completion` kind）、语句折叠（`folding` kind）、Live Template（`[[contributes.snippets]]`，API 1.4）
> 三项**不是平台限制**，本表从未登记它们；它们是「没接」，归对齐原版计划 A-30 / A-12 / A-13。

| 编号 | 功能 | 原因 |
| --- | --- | --- |
| F13 | CriteriaQuery 链预览 | 需 lambda 体与类型推断 |
| F21 | MBG Example 调用点还原 | 需全项目引用检索 + 同方法体变量解析 |
| F59 | MBG Example 条件还原 | 同 F21 |
| F64 | CriteriaQuery | 需类型与变量追踪 |
| F65 | Specification（lambda） | 需 lambda 体分析 |
| F95 | 平台方言注册（DM 等 5 个） | 无方言注册扩展点 |
| F98 | 方言映射到 IDE SQL 语言 | 无文件语言属性写入 API |
| F131 | 源码拦截器模板注入 | 需 PSI 写 + 模板解析 |
| F142 | JOIN 虚拟外键注入原生图 | 无 modelRelationProvider 等价 |
| F145 | 数据源下拉接管 | 无 ActionManager 等价 |
| F147 | 执行文档写入纪律 | 平台以版本化编辑接管 |
| F175 | ACP 会话 MCP 传输修复 | AI Assistant 专有面 |
| ~~F178~~ | ~~设置项进 IDE 搜索~~ → **改「部分」（2026-12-19）**：可直达设置子页，不可进全局搜索；移至 §6 |
| F182 | 自建更新三通道 | 无自建更新通道（走市场/自建索引） |
| F187 | workspace.xml 自愈 | 无 VFS / PropertiesComponent |
| F196 | iBatis DTD 离线映射 | 无 standardResource 等价 |
| F200 | 编辑器缩进偏好对齐 | 无编辑器设置读写 API |
| F201 | 竞品共存让位 | 无已装插件列表 API |

## 4 与宿主重叠（不当作卖点）

| 宿主已有 | 影响 |
| --- | --- |
| mapper XML 内 SQL 着色/表列补全/不可解析检查（PR #3641 已合并） | 我方价值放在「渲染出可执行 SQL」，不与着色/补全竞争 |
| 内置文件图标/主题/语言定义 | 只补 markerIcons / fileIcons，不做通用着色 |

## 5 优先顺序（决定 P1–P6 排期）

1. **日志还原**（纯文本、低权限、竞品只做编辑器级，我方做项目感知）
2. **XML/注解/iBatis 渲染**（现成档最密集，价值最直接）
3. **方言校验 + 写安全预检 + 回滚计划**（纯逻辑，差异明显）
4. **MCP 11 工具**（市场空白，五家竞品均无）
5. **Wrapper 渲染**（依赖 sidecar 与文本定位，P5）
6. **导航**（已商品化，默认关闭）

## 6 增量能力登记

四档总账之外的补充能力，记在这里，避免与总账条数混淆。

| 能力 | 档位 | 说明 |
| --- | --- | --- |
| 数据库表节点右键（F26） | 变通可做（2026-12-19 翻案） | API 1.20 `database.table.context` 只出现在表 / 视图 / 物化视图节点：`describe-table`（只读列 / 索引 / 外键 / 注释）、`open-query-console`（在 IDE 原生 Query Console 预填不执行）、`view-table-data`（原生表数据网格，`database.query`）、`generate-crud-files`（按表生成实体 / Mapper / XML，`project.write`）。原判「无 DbTable 节点 API」是 API 1.15 时的读数 |
| 设置项直达（F178） | 变通可做（2026-12-19 改档） | `host::open_settings(Some(page))`（API 1.19）直达本插件的设置子页（About 页动作、通知按钮均走它）；「设置项进 IDE 全局搜索 / Search Everywhere」仍无 API（`docs/能力档.md` N24），也不支持中文短词别名 |
| 实体注解注入（Wrapper 预览） | 变通可做 | 读到实体 `@TableLogic` 时给查询 / 删除追加逻辑删除条件（联表 SELECT 的副表进 ON），读到 `@Version` 时给联表 UPDATE 加 SET 自增与 WHERE 版本条件；值取设置项，不读注解的 `value`/`delval`，不读工程 yml。原版对应「模拟 MP 拦截器」，本仓此前只做了 XML 路径的设置项版本 |

## 7 「与原版一致」的例外（2026-12-01 复核更正）

此前若干处把注解来源写成「与原版一致」。逐条核过之后只有直写形态一致，**provider 形态不一致**，
所以结论要更正，不要再用「Provider 一致」这种说法：

- **`@*Provider`（`@SelectProvider` / `@InsertProvider` / `@UpdateProvider` / `@DeleteProvider`）**
  本仓**未实现**。原版 `AnnotationSqlPreviewService` 会把 provider 的 `type` + `method` 解析到方法体里，
  再按 L1 口径做常量折叠，最终拼出 SQL；本仓是纯文本抽取器（`src/core/annotation.rs` 开头即写明
  provider 注解 out of scope），没有 PSI、也不执行用户代码，因此 provider 形态只能判 `unresolved`
  并给出原因，不出 SQL。对应主计划的 **C-11**（`@*Provider` L1 常量折叠）与 **C-12**（`@Lang`
  非默认驱动提示），两条都还是缺口。
- **直写注解 SQL 一致**：`@Select` / `@Insert` / `@Update` / `@Delete` 的字符串或 `<script>` 体，
  照原版语义渲染（`${}` / `#{}` 与 mapper 文本同口径），这一档没打折。
- **另有 `@Lang` 未识别**：写了自定义 `languageDriver` 的注解按默认 XML 语义渲染，不提示驱动不同。

登记位置：差距与成本见 `docs/开发计划/20261201-2207-T-原版功能对齐与隐藏缺陷清账-开发计划.md`
§4.3 的 C-11/C-12；本文件第 2 节 A5 组的条数不变（仍是 9 条），变的是「注解 SQL」这一条的完成度。

