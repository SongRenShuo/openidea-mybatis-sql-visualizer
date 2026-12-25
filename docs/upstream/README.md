# 上游提案索引（T8）

状态：已提交并全部 `planned`（2026-12-03）：T8-4 #7574、T8-2 #7575（归 2.0）、T8-3 #7576、T8-1 #7577（能力名改为 `database.query`）。
范围：OpenIDEA 插件 API 的四项能力缺口。每份都是「问题 / 现状证据 / 提议 / 影响面 / 兼容与降级 /
测试设计 / 开放问题」的完整提案，不含本仓实现代码。

| 编号 | 提案 | 核心主张 | 建议能力 | 风险 |
| --- | --- | --- | --- | --- |
| T8-1 | [`T8-1-database-execute.md`](T8-1-database-execute.md) | 给插件一条只读、逐次确认的 SQL 执行 / EXPLAIN 通道，而不是逼它自带 JDBC sidecar | `database.query`（原 `database.execute`） | high，optional |
| T8-2 | [`T8-2-symbols-detail.md`](T8-2-symbols-detail.md) | 把宿主索引里已有的语法级 detail（字段类型、形参、返回类型、bases）暴露出来 | 无新能力（`project.read`） | 低 |
| T8-3 | [`T8-3-lsp-readonly-whitelist.md`](T8-3-lsp-readonly-whitelist.md) | 只放行 LSP 只读方法白名单，不碰同步、生命周期与任何编辑 | `lsp.read:<server>` | medium，optional |
| T8-4 | [`T8-4-mcp-tool-visibility.md`](T8-4-mcp-tool-visibility.md) | 让插件在运行时决定哪些 MCP 工具出现在 `tools/list`，而不是只能拒调 | 无新能力（扩 `mcp-provider`） | 低，optional 实现 |

## 提交稿（2026-12-03 已全部发送）

四份提案已按 `main` `304674d0`（2026-12-02 16:01:25Z，插件 API 1.20）重校全部 `文件:行号`，
并按上游 `feature_request.yml` 起草了 issue 正文（已按此提交）：

| 编号 | 提交稿 | 建议顺序 |
| --- | --- | --- |
| T8-4 | [`submissions/20261203-T8-4-mcp-tool-visibility-issue.md`](submissions/20261203-T8-4-mcp-tool-visibility-issue.md) | 1（最小、无新能力） |
| T8-2 | [`submissions/20261203-T8-2-symbols-detail-issue.md`](submissions/20261203-T8-2-symbols-detail-issue.md) | 2（复用 `project.read`） |
| T8-3 | [`submissions/20261203-T8-3-lsp-readonly-issue.md`](submissions/20261203-T8-3-lsp-readonly-issue.md) | 3（medium 风险） |
| T8-1 | [`submissions/20261203-T8-1-database-execute-issue.md`](submissions/20261203-T8-1-database-execute-issue.md) | 4（high 风险，需产品决策） |

已按上表顺序于 2026-12-03 全部提交，对应 issue：T8-4 [#7574](https://github.com/l0ng-ai/openidea/issues/7574)、T8-2 [#7575](https://github.com/l0ng-ai/openidea/issues/7575)、T8-3 [#7576](https://github.com/l0ng-ai/openidea/issues/7576)、T8-1 [#7577](https://github.com/l0ng-ai/openidea/issues/7577)。维护者已全部标记 `planned`：T8-2 归入 API 2.0，其余排后续 minor；回复要点与待确认项见各文档「上游处置」与 `submissions/20261203-replies.md`。

## 评论稿（草案，**未发送**）

| 日期 | 文件 | 目标 | 内容 | 状态 |
| --- | --- | --- | --- | --- |
| 2026-12-17 | [`submissions/20261217-1850-intellij-parity-9517-comment.md`](submissions/20261217-1850-intellij-parity-9517-comment.md) | [#9517](https://github.com/l0ng-ai/openidea/issues/9517)「IntelliJ IDEA parity list」（`open` / `needs-decision` / 零评论） | 移植侧读数，精简三条被卡缺口（无 PSI/类型解析 → 13,492 行文本解析；`textDocument/*` 黑名单 #7576；provider 50 ms/500 ms 预算 + 列级来源未接线）+ 已到货能力正面反馈，不贴 18 行矩阵 | **草案·未发送**，等用户确认文字后再发（调研报告 §8.2 D4） |

## 缺陷报告（非 API 提案）

| 文件 | 问题 | 上游落点 | 状态 |
| --- | --- | --- | --- |
| [`issue-navigation-20000-limit.md`](issue-navigation-20000-limit.md) | 工程 `xml`+`java` 超 20,000 个时插件导航整份被拒，提示不说工程名与命中数；`files_with_extensions` 漏 `!ignored` 过滤；错误正文被逐词词典译成中英混排 | `ide-host/plugins/index_ops.rs:30`、`ide-index/src/lib.rs:262`、`platform/locales/text/zh.json:5174` | **已修复**：[openidea#6940](https://github.com/l0ng-ai/openidea/issues/6940)（`closed / completed`），实现 PR [#6958](https://github.com/l0ng-ai/openidea/pull/6958) 合并于 `ac88059`（2026-11-30）。**已进 `v0.1.57` 正式版**（2026-12-03 05:59Z；`compare/ac88059...v0.1.57` behind_by=0，该 tag 源码里 `supports up to 20,000` 已消失；2026-12-03 在 nightly 实测 21,636 → 20,000）；行为见该文件文末「上游处置」与「真机复验」 |
| [`submissions/20261203-truncation-title-issue.md`](submissions/20261203-truncation-title-issue.md) | 导航截断时通知标题仍写「索引未完成」，与正文「仅覆盖 N/M」矛盾 | `src/features/plugins/navigation.ts:46`、`:59` | [#7635](https://github.com/l0ng-ai/openidea/issues/7635) **closed / completed**（2026-12-03 06:30Z），修复 PR [#7685](https://github.com/l0ng-ai/openidea/pull/7685) 合并提交 `dfe4784`；**只在 nightly**（`compare/dfe4784...v0.1.57` behind 9），到货判据是 `v0.1.58` 正式版 |
| [`submissions/20261204-mock-capability-list-issue.md`](submissions/20261204-mock-capability-list-issue.md) | SDK 的 `MockHost::install()` 文档说「授予插件能持有的全部能力」，但 `ALL` 只有 13 条，缺它自己会 `require` 的 `project.write` / `database.schema` / `secrets` / `agents`，作者按文档写测试会拿到误导性的 `denied` | `sdk/rust/openidea-plugin/src/mock.rs:263-278`（`ALL`）、`:1539-1541`（require project.write）、`:2708-2712`（require database.schema）、`crates/ide-extension/src/capability.rs:283-330`（28 条 `Display`） | **已修复**：[#7946](https://github.com/l0ng-ai/openidea/issues/7946) `closed / completed`（2026-12-04 07:54Z），修复 PR [#7983](https://github.com/l0ng-ai/openidea/pull/7983) 合并于 `81d1285e`：`MockHost::install()` 现在装齐它自己会 `require` 的能力。属 SDK 测试工具问题，不影响宿主与已发布插件 |
| [`submissions/20261206-1955-gutter-actions-not-rendered-in-new-editor-issue.md`](submissions/20261206-1955-gutter-actions-not-rendered-in-new-editor-issue.md) | 新打开的编辑器里 gutter 动作图标 0 枚（插件侧 `actions=59 ms=19.22` 已返回，DOM 里没有），且陈旧/派发失败都静默 | 宿主 `plugin_language_visuals` 的 50 ms `edit_soft` 预算（迟到即丢，且无人重问）；编辑器侧 `lspExecuteCommand` 失败只进 console | **已修复**：[#8379](https://github.com/l0ng-ai/openidea/issues/8379) `closed / completed`（2026-12-07 00:44Z）。第 1 点 PR [#8391](https://github.com/l0ng-ai/openidea/pull/8391)（merge `a1aa9eb`）：`plugin_language_visuals` 报 `lateGutterActions`，编辑器在该调用越过 `edit_hard` 后 1 s 重问、每轮最多 3 次；第 2 点 PR [#8450](https://github.com/l0ng-ai/openidea/pull/8450)（merge `252ea5c`）：陈旧动作与失败命令都改在行内提示。**已进 `0.1.59-nightly.20261207`**（两个 merge sha 对 tag 的 `compare` 均 `behind_by=0`） |
| [`submissions/20261207-0030-post-view-message-broadcast-issue.md`](submissions/20261207-0030-post-view-message-broadcast-issue.md) | `post_view_message` 无 client 参数，宿主实现是 `sink.emit(None, …)`，一次推送发给该 view 的所有窗口；两个工程同时等 agent 时两边 `capture_waiting.attempts` 逐拍相同 | `crates/ide-host/src/plugins/api.rs` 的视图推送（对照 `open_terminal` 的 `client: Option<&str>`） | **已修复**：[#8420](https://github.com/l0ng-ai/openidea/issues/8420) `closed / completed`；PR [#8425](https://github.com/l0ng-ai/openidea/pull/8425)（merge `3dd6c76`）给 `HostApi::post_view_message` 加 `client`，窗口命令/事件里推送只到该窗口，无窗口上下文仍广播；签名不变（`views.wit` 只补注释），API 1.21 的包不受影响。**已进 `0.1.59-nightly.20261207`**（`behind_by=0`），`docs/LIMITS.md` §36 据此销账 |
| [`submissions/20261206-2200-schedule-windowless-semantics-issue.md`](submissions/20261206-2200-schedule-windowless-semantics-issue.md) | `events.schedule` 在无窗口调用（`activate`、后台任务）里 arm 的 timer，到点以 `client: None` / `workspace_root: None` 投回，WIT 没定义、宿主测试没覆盖 | `crates/ide-plugin/src/runtime.rs` 的 `Timer` 冻结调用窗口；`wit/events.wit` 的 `schedule` 注释 | **已定稿**：[#8390](https://github.com/l0ng-ai/openidea/issues/8390) `closed / completed`（2026-12-07 09:49Z）。维护者裁定**保持行为**，PR [#8550](https://github.com/l0ng-ai/openidea/pull/8550)（merge `52498b4`）把语义写进 WIT 注释与宿主测试：谁 arm 谁收，无窗口 arm 的是全局 timer，要按工程就在窗口命令或 `project-opened` 里 arm。**已进 `0.1.59-nightly.20261207`**（`behind_by=0`） |
| [`issue-java-agent-reason.md`](issue-java-agent-reason.md) | 派生能力 `java.agent` 无法写 `[capabilities.reasons]`（`manifest.rs:396` 只收 required/optional），Permissions 页这一项只有宿主通用说明，插件补不了 | `ide-extension/src/manifest.rs:396`（归属校验）、`:434`（禁止 java.agent 进列表）、`ide-host/src/plugins/java_agents.rs` 的 `Decl` 无描述字段 | **已修复 [openidea#7088](https://github.com/l0ng-ai/openidea/issues/7088)**（`closed / completed`）：PR [#7101](https://github.com/l0ng-ai/openidea/pull/7101) 合并于 `8ac194c`（2026-11-30，方案 A——reasons 接受贡献点派生的能力，不需要新 API 档位）。**已进 `v0.1.57` 正式版**（2026-12-03 05:59Z；`compare/8ac194c...v0.1.57` behind_by=0）；本仓已补 `java.agent` 的 reason（英文 `plugin.toml`、中文 `locales/zh-CN.json`），文案出自计划文档 §五 |

## 已提交并被上游采纳

| 编号 | 提案 | 上游状态 | 落地版本 |
| --- | --- | --- | --- |
| #6012 | 插件模态／非模态浮层窗口（本仓 2026-11-26 提交） | issue `closed / completed`；实现 PR #6178（dialogs）、#6046（overlays）均已合并 | **已发布**：API 1.18 早已随正式版到货，本仓已接入 `[[contributes.dialogs]]`（`sqlv-preview` 等三个 dialog）并随 `v0.1.63` / API 1.26 基线运行。〔2026-12-19 订正：原写「尚未发布，最新 `v0.1.53` 只到 1.17」是 11-26 的读数；**具体是哪个正式版首个带 1.18，本轮未核到**——SDK 快照与本仓文档都没有记录，不在此写版本号〕。到货验证见 [`../调研报告/20261126-2330-OpenIDEA插件弹窗能力到货验证-调研报告.md`](../调研报告/20261126-2330-OpenIDEA插件弹窗能力到货验证-调研报告.md) |
| #6940 | 插件导航 20,000 文件整份拒绝、计数含 git-ignored、提示中英混排（本仓 2026-11-30 提交的缺陷报告） | issue `closed / completed`；实现 PR #6958 合并于 `ac88059`，三档建议全部采纳 | **已进 `v0.1.57` 正式版**（2026-12-03 05:59Z）：先于 nightly `v0.1.57-nightly.20261202.2` 验证过 2026-12-03 实测 21,636 → 20,000，正式版 compare behind_by=0 且报错字符串消失。逐条对照见 [`issue-navigation-20000-limit.md`](issue-navigation-20000-limit.md) 的「上游处置」与「真机复验」 |

## 证据基线

四份提案起草时的上游 `main` 提交 `304674d0`（2026-12-02 16:01:25Z，插件 API 1.20）；**这不是当前基线**——本仓今天钉的是上游正式版 `v0.1.63` / 插件 API 1.26（`scripts/upstream-baseline.json`，`recordedAt = 2026-12-25`），SDK 快照 `7e204e15`。四份提案里的 `wit/…`、
`crates/…`、`plugins/README.md` 都相对这个提交；行号已于 2026-12-03 逐条 `grep -n` 回读。上游继续
更新后行号仍会漂移，提交 issue 前应按最新 checkout 再复核一次。

证据优先级：SDK/WIT 源码与 `plugins/README.md` 为一级；上游 `crates/` 实现为二级（用于宿主落点）；
本仓 IntelliJ 调研报告分册为三级（只用于背景，不单独支撑 API 断言）。

## 提交上游的前置

| 项 | 现状 | 出处 |
| --- | --- | --- |
| 开源许可 | Apache-2.0；提案中的接口草案可按同一许可提交 | `LICENSE:2-3` |
| 仓库 | 公开 GitHub 仓库 `l0ng-ai/openidea` | `README.md:17` |
| Issue 模板 | 使用 `.github/ISSUE_TEMPLATE/feature_request.yml`：Problem / Proposed solution / Acceptance criteria / Alternatives | `.github/ISSUE_TEMPLATE/feature_request.yml:1`、`:17`、`:24`、`:31`、`:41` |
| 受理流程 | 一 issue 一事；维护者打 `planned` 后才进入实现 | `CONTRIBUTING.md:8`、`:12` |
| PR 纪律 | 一 PR 一事；必须写「How it was verified」；UI 变更要前后截图 | `CONTRIBUTING.md:19`、`:27` |
| CLA | 未在仓库根 `CONTRIBUTING.md` / `README.md` / `LICENSE` 找到 CLA 条款（grep 未命中）；是否另有外部 CLA 需向上游确认 | 未确认 |
| API 演进 | 已发布版本冻结；新增宿主函数要升 minor、更新 `tests/api/released/` 快照，并同步 SDK 的 `wit/` 副本 | `plugins/README.md:3518-3559`、`:3562-3578` |
| 新函数落点 | WIT、`wit_host.rs`、`runtime.rs`、`ide-host/plugins/api.rs`、SDK 与 mock、能力与同意 UI、README、快照 | `plugins/README.md:3580-3593` |

提交顺序建议：先 T8-4（不加能力、不新增风险），再 T8-2（复用 `project.read`、争议最小），然后 T8-3
（只读、边界清晰），最后 T8-1（涉及执行与高风险能力，需要产品决策）。四者都依赖同一次 minor 升级
（`@1.21.0`）；按上游「一 issue 一事」，不要合成一个 issue；若要体现关联，可另开一个 tracking issue
链到四个独立 issue，但实现与评审仍分开。

## 三份提案的共同约定

1. 接口用新类型而不是改已发布的记录 / 变体。`types.error` 冻结（`plugins/README.md:3031-3039`），
   T8-1 因此单列 `query-error`；若上游坚持单一错误类型，文档里给了字符串码的等价方案。
2. 能力名按「对象.动作」：`database.query`（上游定名，原文 `database.execute`）、`lsp.read:<server>`；T8-2 复用 `project.read`。
3. 高风险能力一律 optional，拒绝时必须有可用降级；降级不得把「没结果」显示成「没问题」。
4. 预算按平台既有档位设计：provider 50 ms / 500 ms、command 5 s、task 60 s、内存 256 MiB
   （`plugins/README.md:1506`、`:2649-2653`）。超预算的查询进 task，provider 只读缓存。
5. 所有结果有硬上限：行/项数、单串、总字节、超时；超限显式标记或报错，不静默截断。

## 复核记录

- 每份提案完成后，对其中的每个 `文件:行号` 用 `grep -n` / `sed -n` 回读一次；发现的漂移已在
  对应文件内修正（例如 LSP 命名空间常量与生命周期常量在源码里的真实位置，见 T8-3 的现状表）。
- 本索引不重复提案内的引用；引用总数与逐条复核结果见各提案正文与提交说明。