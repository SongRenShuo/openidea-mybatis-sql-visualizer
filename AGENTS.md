# AGENTS.md（OpenIDEA 插件仓）

本仓是 IntelliJ 版 `mybatis-plus-sql-visualizer` 的 OpenIDEA 端口。开始改动前按顺序读：

1. `docs/ROADMAP.md`——阶段、退出门禁、待证伪前提（**排期与验收的唯一权威**）。
2. `docs/ARCHITECTURE.md`——平台硬约束、双路径、引擎契约、置信度模型。
3. `docs/FEATURES.md`——201 条四档范围，18 条明确不做（2026-12-19：F26 翻案移出，F178 改「部分」）。
4. `docs/LIMITS.md`——对用户明示的不支持项。

能力边界与证据在 **IntelliJ 仓**：`docs/调研报告/20261125-1336-OpenIDEA全面支持-调研报告.md`（提交 `816e8c0a0`）+ `docs/调研报告/20261125-openidea-support/`。两处冲突：**能力以该报告为准，排期以本仓 ROADMAP 为准。**

## 基线与工具链

| 项 | 值 |
| --- | --- |
| 插件 API | `engines.openidea = "^1.26"`（OpenIDEA 0.1.63 起，`v0.1.63` 正式版随附 API 1.26.0）；`api` 面以宿主 `API_VERSION` 为准，**不得**使用晚于 1.26 的特性。1.22–1.25 的新能力**已接 5 项**：`commands.hidden`（7 条管线命令）、`ui.message`（`build-info`）、`dialogs.modeless`（`sqlv-preview` / `sqlv-crud`）、`editor.refresh-line-markers`（薄封装已落、无调用点）、`editor.context` 菜单 `when` 可读 `resource*` 键（1.25 / 0.1.62 `#11689`，车道 L-B 实施）；`ui.pick-at`、`webTabs`、`documentIndexers.filenames`、`change-review` 与 1.25 其余新增（`rendered-doc` provider / `renderedDoc.context` 菜单、`contributes.documentSessions`、`events.input` 的 `input-method-changed`、`host::set_inline_labels`、`host::open_review_diff_at`、HTTP Client environment API、Tools 子菜单）**仍未接**。1.26 新增能力按 `docs/开发计划/20261225-0845-T-平台基线抬到OpenIDEA0.1.63与插件API1.26-开发计划.md` §一立项 L-B–L-G（基线抬升外均尚未实施）；1.26 只新增能力族 `url.handle:<host>`（由 `[[contributes.urlHandlers]]` 派生，本仓不声明），故本仓能力清单不变。逐项状态见 `docs/开发计划/20261218-1125-T-接入API122-124新能力-开发计划.md` §六、`docs/开发计划/20261223-1310-T-平台基线抬到OpenIDEA0.1.62与插件API1.25-开发计划.md` §一/§五 与上述 1.26 计划 §一/§五；要用先看 `docs/能力档.md` 与 `scripts/check-manifest-api.sh` |
| SDK | `openidea-plugin = { git = "https://github.com/l0ng-ai/openidea", tag = "v0.1.63" }`（插件 API 1.26，`Cargo.lock` rev `7e204e15`）；CLI 同步 `CLI_TAG: v0.1.63`（`build.yml`/`release.yml`/`cli-windows.yml`，release 附 linux CLI 资产，`release.yml` 断言 `grep -F "0.1.63"`）；本机 Windows CLI 由 `.github/workflows/cli-windows.yml` 在 GitHub Actions 编译并上传 artifact（`gh workflow run cli-windows.yml` → `gh run download <run-id> -n openidea-plugin-windows-x86_64 -D <dir>` → 放到 `~/.cargo/bin/openidea-plugin.exe`）；本机已装 **0.1.62**（API 1.25.0，未重装；验包走 CI v0.1.63 CLI） |
| Rust | 1.98.1（`rust-toolchain.toml`），target `wasm32-wasip2` |
| Node | 22.22.3（`.nvmdrc`，NVM Desktop 目录级切换） |
| 版本号 | `YYYY.M.D` 日期制（与原版仓一致），tag 不带 `v`；规则见 `docs/规范/版本号规范-说明文档.md` |

## 门禁（本地定向，全量交 CI）

完整门禁**不在本机跑**：公开仓的标准 runner 免费，而十几条车道各自编译 wasm SDK 会把内存与磁盘打满。分三层：

| 层 | 在哪跑 | 内容 |
| --- | --- | --- |
| 车道内 | 本地 | `cargo fmt --all --check` + 只跑本模块测试（`cargo test <module>`）；不跑 clippy、不跑全量 |
| 合并点 | 本地 | 一次 `cargo test`（增量）+ 一次 `openidea-plugin build && openidea-plugin check .`（约 5 s，缓存后） |
| **改 `web/**` 时** | 本地 | `node scripts/check-web-syntax.mjs`。Rust 侧从不读 `web/`，`cargo` 全绿证明不了面板能跑：一次 JS 解析失败（例如模板字符串里出现反引号）就让整个工具窗没有页签、没有回调、正文空白 |
| 权威全量 | CI（`.github/workflows/build.yml`） | `fmt` + `clippy -D warnings` + `test` + `build` + `check` + `scripts/verify-engine.sh` + `check-manifest-api` + `check-web-syntax` + 上传 wasm |

- 合并候选不想动 master 时：`git push github HEAD:refs/heads/ci/gate-<n>`，CI 的 `ci/**` 触发已接好，`gh run watch` 读结论。
- 子代理与长命令一律**后台**：Agent 默认异步，派完立刻做下一件事；**禁止**阻塞等待（`TaskOutput(block=true)` 长等、`sleep`、空转）。靠 task-notification 继续；要看进度只 `tail` 一次。
- 超过约 20 秒的命令一律后台跑，靠通知继续；**禁止** `sleep` 轮询。
- `openidea-plugin pack` 不校验组件新鲜度：发布前必须「先 build 再 pack」。
- **CLI 不在本机源码编译**（Windows 无预编译资产，源码编译约 27 分钟、1.2 GB 临时目录，2026-12-18 起的口径；用户明确用 CI 的 CLI、不占本地资源）：CI 的 `build.yml` / `release.yml` 直接下载 release 的 linux CLI 资产（`openidea-plugin-linux-x86_64.gz`）跑 `build`/`check`；**本机 Windows 的 CLI 由 `.github/workflows/cli-windows.yml`（`workflow_dispatch`）在 GitHub Actions 上编译**——它用 **dev profile**（`CARGO_PROFILE_DEV_DEBUG=false`，`cargo build --locked -p ide-host --bin openidea-plugin`）而不是上游 release 的 `codegen-units=1 + lto="thin"`，缓存用 `key: dev-profile`（rust-cache 默认 key 不区分 profile，不加会命中旧 release 缓存又不保存自己的）——并上传 artifact `openidea-plugin-windows-x86_64`，下载后把 `openidea-plugin.exe` 放到 `~/.cargo/bin/`。
  **耗时实测（2026-12-23 windows-latest）**：旧 release profile 冷构建 **48m39s**；dev profile 冷构建（空缓存）**26m18s**；`key: dev-profile` 缓存命中（同 tag）Build **9m07s** / 整 run **10m19s**（依赖全复用、工作区 47 个 crate 重编）。**换 tag 升级估 10–25 分钟**（rust-cache 按锁文件哈希回退，依赖大概率复用）。
  本地要验包/清单也可以 push `ci/gate-*` 分支让 CI 跑。本机已装 0.1.62（`~/.cargo/bin`，API 1.25.0；基线抬到 1.26 后本机 CLI 不重装，验包走 CI 的 v0.1.63 CLI）。
- CI 的 `build` / `check` 步骤只在 CLI 就绪时跑：`build.yml` 取 CLI 的那一步是 `continue-on-error`，下载、源码构建都失败时改由 cargo 只编 wasm 放行（`dist/plugin.wasm` 照常产出），清单由 `tests/l21_baseline.rs` 走真实 SDK 的 `Manifest::load()` 守。这是 nightly 不发 CLI 期间的降级，**不许**把它当成「build/check 可以长期不跑」：CI 日志里出现 `openidea-plugin CLI was not available` 就说明包门禁没真跑。

## 引擎（jar）边界

- 引擎**不复制**进本仓：只认 `engine/ENGINE_VERSION`（版本 + sha256），由 `process:java` 启动。
- 改引擎（`EngineApi` 门面、类型投影规则、方言表）去 **IntelliJ 仓** `sub-projects/engine-jar`，再在新仓升 `ENGINE_VERSION`。
- 引擎返回的是 `messageKey`，不是文案；本仓负责 key → 本地化。
- 版本不匹配或 sidecar 起不来时：**降级为纯文本模式**并在 UI 明示，绝不跑错版本。

## 产品纪律：不猜

每条渲染结果带 `confidence`：`exact` / `partial` / `unresolved`。`unresolved` 不出 SQL，只给原因与补充入口；MCP 工具禁止把 `partial` 当 `exact` 返回。

## 依赖与许可

- 新增 crate 必须许可白名单（Apache-2.0 / MIT / BSD 系）；**禁 GPL/AGPL**。
- 不为小功能引入大依赖；能在 wasm 侧手写的不加 crate。
- 第三方许可变化要同步 `NOTICE`。

## 提交与推送

- 提交信息中文、单一主题；用 `git commit -F <文件>`（**禁 `-m` 带反引号**，Git Bash 会吃掉内容）。
- **不擅自 push / 建 tag / 发 Release**：需用户明确授权。
- GitHub 推送走 `gh` 凭据（本机已 `gh auth setup-git`，不弹 GCM）；Gitee 用仓库级令牌，**新仓必须在令牌的「选择仓库」范围内**，否则 403 且提示同「无权限」。
- 禁止裸推到未配置的 remote；`github` remote 固定 https。
- **推送前用 `rebase`，不要 `merge`**：`badge.yml`（master gate 完成后刷新 `assets/badge/gate.svg`）与 `market-refresh.yml`（每日 03:17 UTC 刷新 `market/index.json`）会各自以 `github-actions[bot]` 身份直接推 master，本地推送因此常被 non-fast-forward 拒。正确处理是 `git fetch` 后 rebase 本地**未推**提交到远端顶端（两者只碰单个文件，不会冲突），保持历史线性；不要 `git merge github/master` 制造多余的 merge 节点。两者都不要关：badge 是仓内 SVG（IDE 预览不拉远程图），market 必须每日合并官方索引，否则新插件永远进不来。

## 能力（capabilities）

新增能力必须同时：① 在 `plugin.toml` 声明；② 在 `README.md` 能力表写「为什么需要」；③ 高风险能力（`process`/`java.agent`/`fs.write`）标 optional，缺省时必须有可用降级。

## 已知平台坑（别重踩）

| 坑 | 事实 |
| --- | --- |
| provider 预算 | 软 50 ms / 硬 500 ms；每次传整文档 → 必须增量 + 缓存 |
| 无 PSI | 类型/成员查询官方推到 API 2.0；`textDocument/*` 对插件封死 |
| `database` 不执行 SQL | EXPLAIN/预览执行只能走 sidecar |
| 读不到运行控制台 | 只对**非 Run 配置**的控制台成立。API 1.21 的 `run.output`（中风险、仅受信工程）已能订阅 Run / Debug 控制台，本仓已接（`src/capture/run_output.rs`）；agent 与「导出日志 + 读文件」是另两条通道 |
| 无 provider 失效接口 | 设置改完不重开文件不生效，设置页要写明 |
| `web/**` 的 JS 没有任何 cargo 门禁 | 面板逻辑在 `web/*.js` 与 `log-panel.html` 的行内 `<script type="module">` 里，Rust 侧从不读它们。一次解析失败（如模板字符串里出现反引号）会让整段脚本不执行 → 页签无文字、按钮无回调、正文空白，看着像宿主断链。改完必跑 `node scripts/check-web-syntax.mjs` |
