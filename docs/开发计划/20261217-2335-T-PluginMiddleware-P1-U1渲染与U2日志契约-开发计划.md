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
