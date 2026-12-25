# Architecture

> 平台事实与证据在主仓报告（提交 `816e8c0a0`，分册 01/03/04/06）。本文件只写**本仓的实现约定**。
> 分层、目录职责、核心流程与开发测试指南见 `docs/架构设计/`（01 总览 / 02 核心流程 / 03 开发与测试）。

## 1 平台硬约束（决定架构，不可绕）

| 约束 | 事实 | 影响 |
| --- | --- | --- |
| 没有 PSI / 类型解析 | 官方 README：类型解析推迟到 API 2.0；`textDocument/*` 对插件封死 | Wrapper 判型、实体字段类型、JPA 继承都得自建或外挂 |
| 编辑路径预算 | provider 软 50 ms / 硬 500 ms；命令/事件 5 s；`tasks` 后 60 s；内存 256 MiB | 解析必须增量 + 缓存；全项目扫描只能进 task |
| `database` 不执行 SQL | 只有建源/凭据/connect | EXPLAIN、预览执行走 sidecar |
| 读不到运行控制台 | PR #5361 仍 open | 捕获只剩 `java.agent` 或「导出日志文件 + 读文件」 |
| 沙箱 | 无裸 socket、无环境变量、无直连网络 | agent 通信走 loopback WebSocket（`net.websocket-connect`，API 1.6+） |

## 2 双路径

```
编辑器事件 ──► crate/ (wasm)
                 ├─ 即时路径：tree-sitter 解析 + Project::symbols + read-file + 版本缓存
                 │    输出 gutter / inlay / diagnostics / definition
                 └─ 重路径：sidecar 请求（JSON）
                        └─ process:java  ──► sqlv-engine-<ver>.jar
                                             渲染 / 检查 / 性能规则 / EXPLAIN / schema
```

- **即时路径**永不阻塞：首次返回空，后台解析后按 `path+version` 缓存切片。
- **重路径**只在命令、视图动作、MCP 调用里发起；要连库的必须 `tasks.begin` 并周期 `report` 续期。

## 3 引擎契约（jar 侧）

`engine/ENGINE_VERSION` 钉版本 + sha256；调用前校验，不匹配拒绝启动（不降级跑错版本）。

> 现行口径（T-SqlvNaming）：T-SqlvNaming 后上游契约与产物名已收敛到 `sqlv`；本仓 `/mpsv` WS 握手路径、`-- [mpsv]` 输出占位、`[mpsv-timing]` 日志前缀及本仓 `MPSV_*` 发布 env 属自有契约，保持不变。

```
请求  { kind: "wrapper"|"xml"|"annotation"|"jpa"|"jdbcTemplate"|"logs"|"check"|"perf"|"explain",
        source: { path, text, range? }, dialect?, params?, entityTables? }
响应  { ok, sql?, params?, confidence: "exact"|"partial"|"unresolved",
        notes[], findings[], warnings[], messageKeys[] }
```

- jar 不带 `messages/*.properties`，`perf` 等返回的是 **messageKey**（如 `perf.leading_wildcard`）；本仓负责 key → 本地化文案。
- 引擎 `EngineApi` 现有 **7 个门面**：`renderLogs` / `checkSql` / `perfAdvice` / `render` / `explain` / `explainExecute` / `schema`（`EngineApi.kt:57,82,112,145,165,204,400`；旧文档写「三个门面」已过期）。
- `render` 的 `wrapper` / `xml` / `annotation` / `jpa` / `jdbcTemplate` **5 个 kind 在引擎侧恒返 `unresolved`**（`{"ok":false,"kind":"unresolved","error":"render kind 'x' needs PSI, …"}`，`EngineApi.kt:151-154`）——引擎 jar 里没有 PSI，这 5 个 kind 的**真实实现由 wasm 侧 `core` 承担**（`src/core/xml/`、`src/analyze/`）；引擎侧真正走解析的只有 `logs` / `check` / `perf` 三个 kind。
- 版本不匹配或 sidecar 启动失败时：**降级为纯文本模式**并在 UI 明示，不产出可能错的 SQL。
- **分发（2026-11-25 探针实测修正）**：安装态**读不到包内 jar**——安装只复制 manifest 引用的文件 + wasm，且没有安装目录路径，只有 `fs.plugin_dir()`。因此 jar 由插件**首次使用时通过 `net:` 下载到 `fs.plugin_dir()`**，用 `ENGINE_VERSION.sha256` 校验通过后才允许启动；`link` 开发态可直接用仓库根相对路径。下载地址与 sha256 由 P5 产出并写进 `engine/`。

## 4 置信度模型（核心产品纪律）

| 级别 | 条件 | 呈现 |
| --- | --- | --- |
| `exact` | 字面量/注解/XML 直读，无推断 | 正常展示，可复制可执行 |
| `partial` | 部分条件未解析（已标占位） | 显著标注 + 「哪些没解析」 |
| `unresolved` | 关键信息缺失 | **不给 SQL**，给原因与补充入口 |

MCP 工具同样遵守：禁止把 `partial` 当 `exact` 返回给 agent。

### `test` 表达式例外（计划 §七 决策 1）

`<if test>` / `<when test>` 的表达式**求值失败时按 `true` 展开**：这个分支照样拼进 SQL，整条渲染
降为 `partial`，并带一条 `ognl.test.unresolved` 告警（写明是哪个表达式、失败原因）。它**不会**
因为一个算不出来的条件变成 `unresolved`，也不阻断预览。

`${…}` 与 `<bind>` 相反，仍然 **fail-closed**：求值失败即 `unresolved` + 空 SQL
（`ognl.unsupported` / `ognl.eval_failed`），一个字符都不猜。

两个口径不同，是因为猜错的代价不对等：

- `test` 只决定「这段条件要不要拼」。猜错最坏是多一个条件（或少一个），SQL 结构仍然成立，
  而告警已经把「这条可能与运行期不同」写在了脸上；反过来直接不给 SQL，等于把用户要的预览藏起来。
- `${…}` / `<bind>` 改写的是 SQL 文本本身。值猜错会产出**从未有人写过的 SQL**——语法可能照样通过，
  语义已经错了，而且从结果上看不出来。这类只能不给。

（原版 IntelliJ 即此口径；面板与 MCP 侧把 `partial` 原样透出，不升格成 `exact`。）

### 两个深度上限：64 与 128 的分工

| 常量 | 值 | 管什么 | 触发后 |
| --- | --- | --- | --- |
| `render::MAX_NEST_DEPTH` | 64 | **语句元素**的嵌套层数：`<if>` / `<trim>` / `<foreach>` / `<choose>` 分支套分支，从语句元素的子节点算起（同层兄弟不算深） | `unresolved` + `xml.too_deep`，note 里写明实际层数与上限 |
| `xmltree::MAX_ELEMENT_DEPTH` | 128 | **任意 XML 元素**的嵌套层数：解析器愿意建树的最大深度，含 `<mapper>` 与语句元素本身 | 同样报 `xml.too_deep`，但在解析阶段就拒绝，树不会被建出来 |

为什么必须是两个数：

- **64 是给作者看的、可行动的数字**。渲染是递归的，而 release 下 `panic = "abort"`，原生栈溢出
  捕捉不到，所以必须在往下递归之前拦住；报错要给一个「照着拍平」能用的限额。正常 mapper 的嵌套是
  个位数，64 已经很宽松。
- **128 是解析器的护栏，松于 64，因为它在渲染之前**。它不判断「能不能渲染」，只管「别让树建出来
  之后撑爆后面所有递归」——同样递归的还有脚本构建、`<include>` 展开、`Clone` / `Drop`。取 128 是
  为了不把合法输入误判成语法错误：64 层语句元素加上 `<mapper>`、语句标签本身约 66 层，留一倍余量。
- 合成一个数会二选一地出错：要么把合法 mapper 说成「XML 解析失败」，要么放过了渲染走不动的树却
  只给一个无法归因的失败。分工后语义清楚——**建树只要求「不过分」（128），能不能渲染由渲染阶段按
  64 说清楚（`xml.too_deep` + 实际层数）**；两者用同一个 message key，用户看到的是同一句话。

## 5 能力与权限

- 当前仅 `project.read`（Low）；`P4` 加 `process:java`（High，optional），`P5` 视需要加 `editor.read`/`editor.write`。
- 每个新增能力必须在 `README.md` 的能力表里写**为什么需要**（市场审核要求）。
- `process:java` 作为 optional：用户拒绝时插件仍可用，只是失去渲染/EXPLAIN。

## 6 目录职责

| 目录 | 职责 | 不允许 |
| --- | --- | --- |
| `src/commands/` | 命令实现，薄壳，只做参数与编排 | 放解析逻辑 |
| `src/core/` | 纯逻辑（XML/OGNL/方言/规则/日志） | 引用 `host::` |
| `src/providers/` | definition / completion / inlay / diagnostics / injections；gutter 标记由 `src/indexer/` 的 `Edges.markers` 发布，宿主从自己的图里画（不回调插件） | 长耗时同步调用 |
| `src/indexer/` | documentIndexer 图（Mapper↔XML） | 持久化到 storage 当索引 |
| `src/views/` | 面板数据装配 | 在视图里做解析 |
| `src/sidecar/` | jar 生命周期、JSON 协议、降级判定 | 业务规则 |
| `web/` | 预览工作台 / EXPLAIN 页面 | 网络请求、本地存储 |
| `engine/` | `ENGINE_VERSION` 与校验和 | 放 jar 本体 |
