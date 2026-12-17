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

---

## 四、实施记录（2026-12-17）

- **集成分支**：`integration/T-PluginMiddleware`（计划提交 `31c411c`）
- **车道合入**（`--no-ff`）：`lane/mw-drift-probe` `a8fc624` + `lane/mw-upstream-draft` `2b00231`（merge `4325882`）；`lane/mw-docs` `22a3353`（merge `99a7983`）；`lane/mw-vendor-contracts` `b4ffbda` + `lane/mw-mcp-align` `f46342f`（merge `3e9f337`）
- **P0-1 / P0-3（契约 vendor）**：`contracts/` 17 文件，`contract.lock` sourceCommit = 原版仓 `a666a220744ccc7e09b89b46c551c74f22318e1e`（分支 `integration/T-PluginMiddleware`），bundleSha256 `9586017c…f4494`（LF 归一算法见 `contracts/VENDORED.md`）
- **合并态测试读数**：
  - `cargo fmt --all --check` → 0
  - `cargo test --test contract_lock` → **7 passed / 0 failed**（bundle/逐文件 sha、lock↔contract.json、`src/mcp/schemas` 12 份与 vendored 逐字节一致、plugin.toml 12 条 mcpTools 的 name/readOnly/destructive 与 tools.json 一致）
  - `cargo test --test parity_contract` → **1 passed / 0 failed**，`parity: 12 fixtures, passed: 12, divergences: 6, failed: 0`
  - `cargo test --lib mcp` → **110 passed / 0 failed**
  - `node scripts/drift-probe.mjs` → **8 pass, 3 warn, 1 red, 1 skip**（red = `api.release-gap`：钉 1.21 落后已发布 1.23 两个 minor）；`bash scripts/drift-probe.test.sh` → 41 passed
- **parity 分歧 6 条**（记于 `contracts/fixtures/parity.divergences.json`，测试逐条 WARN 并计数，夹具未改、断言未放宽）：ShardingSphere `Logic SQL:` 日志族原版能解、本仓 `core::log` 只有四族（3 条）；空文本拒绝文案不同（1 条）；未知方言原版回落 MySQL、本仓返回 None（1 条）；`checkSql` finding kind 原版 UpperSnake vs 本仓小写 rule_id（1 条）。裁决留待主控/下一阶段。
- **未做**：全量 `cargo test` / 既有 `scripts/check-*.sh`（由 CI gate 跑）；真机验证（本轮只改文档/契约/脚本，无 UI 行为变更）
- **CI**：首跑 run `50046561198` 红在 `fmt + clippy`（`tests/parity_contract.rs` 6 条、`tests/contract_lock.rs` 2 条 lint：unused var / needless lifetimes / `contains` / `as_chunks`）；本地复现并修掉（提交 `290a0ab`），复跑 run **`50048071793` success**（3/3 job 全绿：test、fmt+clippy、build+check+artifact；headSha `290a0ab`）
