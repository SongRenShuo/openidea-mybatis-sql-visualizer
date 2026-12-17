# T-PluginMiddleware · P0 契约优先（D1）+ MCP 信封统一（D3）+ 上游提交草案（D4）— 开发计划

- 立项：2026-12-17 18:45（Asia/Shanghai）
- 依据：`docs/调研报告/20261217-1638-idea与openidea插件中间层转换层-调研报告.md` §6.1 P0、§8.2（D1–D4 推荐）
- 用户拍板：2026-12-17 18:34「可以按照推荐」——集成分支 `integration/T-PluginMiddleware`（本仓 + 原版仓各一），子智能体从集成工作树再开车道，主控合流到集成分支、双端推送、CI 绿，**不合 master**
- 范围：**P0 五项 + D3（U7 MCP 信封）+ D4 草案**
- 不在本轮：D2 / D2b（P2 收口：三块重复逻辑归属、引擎运行期 sidecar 退役）——留待下一阶段

---

## 〇、决策落位（来自调研报告 §8.2 推荐）

| 决策 | 落位 |
| --- | --- |
| D1 契约放哪 | **原版仓 `contracts/` 为唯一真相**；移植仓 vendor 快照 + `contract.lock`（源仓 commit + 包 sha256）+ 校验测试 |
| D2 三块重复逻辑 | 本轮不做（P2）；本轮只把 `perf.*` 规则键、方言数据等留给后续契约数据文件 |
| D3 MCP 信封 | **立即统一**：信封 `{ok, confidence, data?, error?}`，出参 camelCase；原版保留 `data.text` 一版兼容；大写错误码进 `aliases`；原版补第 12 个工具 `sqlv_index_stats`（返回 `unsupported`，不假装支持） |
| D4 上游 #9517 | **只起草，不发**：`docs/upstream/submissions/` 下一份精简评论稿，等用户确认文字后再发 |

---

## 一、P0 五项（本轮交付）

| # | 交付 | 落点 |
| --- | --- | --- |
| P0-1 | 契约目录 + 契约版本号 | 原版仓 `contracts/`（README、`contract.json`、`render.schema.json`、`mcp/tools.json` + 12 份 schema、`fixtures/parity.jsonl`） |
| P0-2 | 漂移探针 | 移植仓 `scripts/drift-probe.mjs` + `scripts/upstream-baseline.json` + 自测 |
| P0-3 | `cases.jsonl` 双端对拍 | 原版仓 runner（读 `contracts/fixtures/parity.jsonl`，走 `EngineApi`）+ 移植仓 runner（读同一份 vendored fixtures，走 Rust core） |
| P0-4 | 文档口径订正 | 移植仓 `docs/SDK-REF.md`（SDK 路径 `30e72ff`→`df1af84`、host 清单补 1.18–1.21）、`docs/ARCHITECTURE.md:42`（三个门面→7 个）；原版仓 `docs/架构设计/01-项目架构总览.md`（测试类 1,137→1,170） |
| P0-5 | 能力档清单 | 移植仓 `docs/能力档.md`（28 条不可绕 + 20 条可绕 + 18 行缺口矩阵，来源 `.local/research/20261217-middleware/B-openidea-capability.md`） |

---

## 二、车道划分（子智能体各自 worktree / 分支）

### 原版仓（`mybatis-plus-sql-visualizer`，基线 `integration/T-PluginMiddleware`）

| 车道 | 分支 | 负责文件 | 交付 |
| --- | --- | --- | --- |
| O1 契约家 | `lane/mw-contracts` | `contracts/**` + 原版侧 parity runner 测试 | `contracts/README.md`、`contracts/contract.json`（contractVersion=1）、`contracts/render.schema.json`（描述 `EngineApi` 现状）、`contracts/mcp/tools.json` + `contracts/mcp/schemas/*.schema.json`（12 份，取自移植仓 `src/mcp/schemas/`）、`contracts/fixtures/parity.jsonl` + runner |
| O2 MCP 信封 | `lane/mw-mcp-envelope` | `src/main/kotlin/**/mcp/**`、`src/main/resources/messages/**`、`src/test/kotlin/**/mcp/**` | 信封适配（`data.text` 逐字保留）、错误码小写 + `aliases`、`confidence`、第 12 工具 `sqlv_index_stats`（`unsupported`）、测试 |

### 移植仓（本仓，基线 `integration/T-PluginMiddleware`）

| 车道 | 分支 | 负责文件 | 交付 |
| --- | --- | --- | --- |
| P1 文档订正 + 能力档 | `lane/mw-docs` | `docs/SDK-REF.md`、`docs/ARCHITECTURE.md`、`docs/能力档.md` | P0-4（本仓部分）+ P0-5 |
| P2 漂移探针 | `lane/mw-drift-probe` | `scripts/drift-probe.mjs`、`scripts/upstream-baseline.json`、`scripts/drift-probe.test.sh` | P0-2：API 档 / agent jar / engine jar / cases 单向四类读数，默认 exit 0，`--strict` 红则 1 |
| P3 契约 vendor + 对拍（依赖 O1 合流） | `lane/mw-vendor-contracts` | `contracts/**`（vendored）、`contract.lock`、`tests/contract_lock.rs`、`tests/parity_contract.rs` | 快照 + 锁 + sha256 校验 + `src/mcp/schemas` 与 `contracts/mcp/schemas` 逐字节一致断言 + Rust 侧 parity runner |
| P4 MCP 对齐（依赖 P3 的契约） | `lane/mw-mcp-align` | `src/mcp/contract.rs`、`src/mcp/schemas/*.json`、`src/mcp/**` 测试 | 出参 camelCase（`messageKey`，旧 `message_key` 双写一版）、工具名/数量与 `contracts/mcp/tools.json` 一致断言 |
| P5 上游草案 | `lane/mw-upstream-draft` | `docs/upstream/submissions/20261217-*-intellij-parity-9517.md`、`docs/upstream/README.md` | D4 草案（只落盘，不发） |

---

## 三、验收

- 原版仓：定向测试（O1/O2 新增测试类）绿；`GuardSelfTestCoverageMetaGuardTest` 绿（新增测试类若命中守卫命名规则须登记）
- 移植仓：`cargo fmt --all --check`、`cargo test`（新增测试）、`scripts/check-*.sh` 既有门禁全绿
- 两仓集成分支推送 GitHub + Gitee；CI gate 绿（原版仓 `build-plugin.yml` mode=gate；移植仓 `ci/**` 或 workflow_dispatch）
- **不合并 master**
