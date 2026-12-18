# T-PluginMiddleware · P1：U1 渲染契约 + U2 日志契约 + P0 分歧裁决 — 开发计划

- 立项：2026-12-17 23:35（Asia/Shanghai）
- 来源：用户 2026-12-17 23:27「继续推进」——按调研报告 §6.1 路线图从 P0 进入 P1；P0（U7 MCP 信封 + 契约家 + 漂移探针 + 文档订正 + 能力档）已在集成分支完成（见 `20261217-1845-T-PluginMiddleware-P0-…-开发计划.md`）
- 依据：`docs/调研报告/20261217-1638-idea与openidea插件中间层转换层-调研报告.md` §5.1（U1 字段对照）、§5.2（U2）、§5.6（对账）、§6.1 P1；`.local/research/20261217-middleware/C-unified-interface.md` §U1 / §U2
- 集成分支：`integration/T-PluginMiddleware`（本仓 + 原版仓各一，继续沿用，不另开）；**不合 master**
- 范围：
  1. **U1 渲染契约**：契约文件 + 两端适配器；补齐 `hasDollarRawSegments` / `dollarRawCount`、`warnings[].args[]`、`renderConfidence`（三档）与 `dialectConfidence`（四档）**两轴不合并**
  2. **U2 日志契约**：`log_event` + `log_entry` schema + 两端适配器；`params: [{value,type}]`、`source/family` 枚举映射、camelCase 出参
  3. **P0 6 条 parity 分歧裁决落地**（`contracts/fixtures/parity.divergences.json`）

---

## 一、分歧裁决（P0 遗留，按「用户可见行为默认以原版为准」）

| # | 分歧（原版 vs 移植仓） | 裁决 | 落点 |
| --- | --- | --- | --- |
| D-a | ShardingSphere `Logic SQL:` 日志族：原版能解，移植仓 `core::log` 只有四族（3 条） | **移植仓补 ShardingSphere 族**（对齐原版） | 移植仓 `core/log` + fixtures 3 条转 PASS |
| D-b | 空文本拒绝文案：`text is empty.` vs `text must not be empty` | **移植仓对齐原版文案** | 移植仓 `handlers/render_logs.rs` |
| D-c | 未知方言：原版回落 MySQL 并回显，移植仓返回 None | **移植仓 perf 路径回落 MySQL 并回显**（对齐原版） | 移植仓 `core/perf` / perfAdvice 入口 |
| D-d | `checkSql` finding kind：原版 UpperSnake（`MISSING_WHERE`）vs 移植仓小写 `rule_id` | **契约统一小写 rule_id**；原版适配器把 UpperSnake 映射为小写（不改原版 `checkSql` 既有输出，避免破既有测试/调用方） | 原版 U1 适配器 + 契约词汇表 |

---

## 二、车道划分

### 原版仓（基线 `integration/T-PluginMiddleware`）

| 车道 | 分支 | 交付 |
| --- | --- | --- |
| O3 U1 契约 + 适配器 | `lane/mw-u1-contract` | `contracts/render-result.schema.json`（U1 统一渲染结果：`sql`/`compactSql`/`params`/`renderConfidence`/`dialectConfidence`/`warnings[]`/`notes[]`/`messageKeys[]`/`hasDollarRawSegments`/`dollarRawCount`/`pagination` 等，按 C §U1 对照表；不变量 `if/then`）；Kotlin 纯函数适配器 `RenderContract`（`PreviewResult` → 契约 JSON，含 UpperSnake→小写 rule_id 映射）；单测 |
| O4 U2 契约 + 适配器 | `lane/mw-u2-contract` | `contracts/log-event.schema.json` + `contracts/log-entry.schema.json`（按 C §U2：三层 `LogEvent`→`LogEntry`→（`LogRow` 不进契约）；枚举 `source: mybatis|ibatis|hibernate|jdbc_template|p6spy|sharding|unknown`；`params: [{value,type}]`）；Kotlin 适配器 `LogContract`（`LogSqlEntry` → 契约 JSON）；单测 |

### 移植仓（基线 `integration/T-PluginMiddleware`）

| 车道 | 分支 | 依赖 | 交付 |
| --- | --- | --- | --- |
| P8 分歧修复 | `lane/mw-divergences` | 无（可并行） | D-a ShardingSphere 族 + D-b 文案 + D-c 未知方言回落；更新 `contracts/fixtures/parity.divergences.json`（移除已解项）+ fixtures 3 条转 PASS；单测 |
| P9 契约 vendor v2 | `lane/mw-vendor-v2` | O3/O4 合流后 | 重新 vendor `contracts/`（含 U1/U2 新 schema + 新 fixtures）+ `contract.lock` 更新（sourceCommit/bundleSha256/文件清单）+ `contract_lock`/`parity_contract` 测试适配 |
| P6 U1 移植仓适配器 | `lane/mw-u1-port` | O3 合流后（读原版仓契约） | Rust 侧 U1 契约输出适配（render → 契约 JSON）：补 `hasDollarRawSegments`/`dollarRawCount`（XML/注解 `${}` raw 段事实）、结构化 `warnings[]` 带 `args[]`、`renderConfidence` 与 `dialectConfidence` 两轴；单测 |
| P7 U2 移植仓适配器 | `lane/mw-u2-port` | O4 合流后（读原版仓契约） | Rust 侧 U2 契约输出适配（`LogEntry` → 契约 JSON：`params:[{value,type?}]`、family→source 映射、camelCase、`affectedRows`/`resultRows`、`dedupeKey`/`nPlusOneKey` 等）；单测 |

---

## 三、验收

- 原版仓：O3/O4 新增测试类绿 + `GuardSelfTestCoverageMetaGuardTest` 绿（新增测试类不得命中 `Guard`/`SourceScanTest` 命名规则；若命中须登记）
- 移植仓：`cargo fmt --all --check`、`cargo clippy --all-targets -- -D warnings`、`cargo test`（新增测试）、既有 `scripts/check-*.sh` 全绿；`parity.divergences.json` 清空（0 条）
- 两仓集成分支双端推送 + CI gate 绿（原版 `build-plugin.yml` mode=gate --ref 集成分支；移植 `build.yml` workflow_dispatch --ref 集成分支）
- **不合 master**

---

## 四、实施记录（2026-12-17 23:35 – 12-18 00:4x）

- **集成分支**：`integration/T-PluginMiddleware`（P1 计划 `a41c359`，实现合并至 `e36593c`，未合 master）
- **车道合入**：`lane/mw-divergences` `dc22a25`（merge `0c5819a`）；`lane/mw-vendor-v2` `efe9fc1f5`（merge `caae05a`）；`lane/mw-u1-port` `959d468`（merge `5c77efc`）；`lane/mw-u2-port` `6c0107f`（merge `6b7f1e2`）；跟进 `373ca2f`（设置页 ShardingSphere 开关移出「未实现（本版）」→ `ORM capture` + 双语 locale + `UNAVAILABLE_COUNT 55→54` + `docs/LIMITS.md` §29 转已支持）、`e36593c`（`cases/whitelist.md` 删除过期 `log-parity-sharding-001` 行 + 漂移基线备注更新）
- **P8 分歧修复**：D-a `src/core/log/shardingsphere.rs`（`Logic SQL:` 起条目、`Actual SQL:` 只消费不回填、下一条 Logic 或 flush 闭合、开关 `log.shardingSphereEnabled` 默认开已生效）；D-b 空文本 `"text is empty."`（`render_logs.rs:113`）；D-c perf 未知方言回落 MySQL 并回显（`core::perf::profile_or_mysql` / `resolved_dialect`）
- **P9 契约 vendor v2**：21 文件快照（新增 `render-result.schema.json`、`vocabulary.json`、`log-event.schema.json`、`log-entry.schema.json`），`contract.lock` sourceCommit **`511331846657abf2fde9a0ef08016840ea210a37`**、bundleSha256 **`5ce4e8fb2040e239377b2b041595ba5d85383dd6343f2b519e30030984dea164`**；原版侧同算法复算一致
- **P6 U1 适配器**：`src/core/contract/render.rs`（`render_result_from_xml` / `render_result_to_json`）；`RenderOutput` 增 2 个 `${}` 直替事实字段（`hasDollarRawSegments` 取解析期 `SqlNode::Text` 树事实、`dollarRawCount` iBatis `site_count` / 裸 SQL `count_dollar_raw_sites`，XML 链恒 0 不同源）；`dialectConfidence` 恒 `null`（本仓无四档方言判定轴），不替代 `renderConfidence`；`warnings.args` 恒 `[]`（本仓 `perf.*`/note 键无占位符，不编造）；4 条 `if/then` 不变量；18 单测 + python jsonschema draft 2020-12 3/3 VALID + 负例被拒
- **P7 U2 适配器**：`src/core/log/contract.rs`（`log_entry_to_contract` / `log_entry_to_contract_with_source` / `log_event_to_contract`）；`family` 映射 `ShardingSphere→sharding` 等（穷举无 `_ =>`）；`params:[{value,type:null}]`；`EntryClass` 7 值一一对应；`confidence` 三档；15 单测；jsonschema 校验 `log-entry` 4/4、`log-event` 2/2
- **合并态测试读数**：`cargo fmt --all --check` 干净；`cargo clippy --all-targets -- -D warnings` 0；`cargo test` → lib **2181 passed / 0 failed / 5 ignored**；`cases_parity` 3、`contract_lock` 7、`parity_contract` 1（12 fixtures / passed 12 / **divergences 1** / failed 0）、`l11_commands` 1021、`l16_arg_entry` 700、`l6_rename` 24、`ctx_menu_when` 7、其余集成测试全绿。本地 `demo_e2e` 16 项失败系环境差异：本机 `mybatis-plus-sql-visualizer-demo` 工作区已在新结构 master（`f98a51f7`，`mybatis-plus-demo/` 路径已搬迁），CI 克隆钉在 `a5435af9`（旧路径仍在），与本次改动无关
- **保留的 1 条 parity 分歧**：`check-mixed/findingKinds`（原版 `EngineApi.checkSql` 原始输出 UpperSnake vs 本仓小写 rule_id）——已裁决：**契约词汇表统一小写 rule_id**（`contracts/vocabulary.json` 的 `findingKinds` 7 条映射，原版适配器 `RenderContract.normalizeFindingKind` 负责 UpperSnake→小写）；夹具层比较的是 `EngineApi` 原始输出，故 `parity.divergences.json` 留档此条
- **CI**：`build.yml` workflow_dispatch --ref `integration/T-PluginMiddleware`，run **`50100986008` success**（3/3 job 全绿：test、fmt+clippy、build+check+artifact；headSha `5c2e8dc05`）
