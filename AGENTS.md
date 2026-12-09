# AGENTS.md（OpenIDEA 插件仓）

本仓是 IntelliJ 版 `mybatis-plus-sql-visualizer` 的 OpenIDEA 端口。开始改动前按顺序读：

1. `docs/ROADMAP.md`——阶段、退出门禁、待证伪前提（**排期与验收的唯一权威**）。
2. `docs/ARCHITECTURE.md`——平台硬约束、双路径、引擎契约、置信度模型。
3. `docs/FEATURES.md`——201 条四档范围，19 条明确不做。
4. `docs/LIMITS.md`——对用户明示的不支持项。

能力边界与证据在 **IntelliJ 仓**：`docs/调研报告/20261125-1336-OpenIDEA全面支持-调研报告.md`（提交 `816e8c0a0`）+ `docs/调研报告/20261125-openidea-support/`。两处冲突：**能力以该报告为准，排期以本仓 ROADMAP 为准。**

## 基线与工具链

| 项 | 值 |
| --- | --- |
| 插件 API | `engines.openidea = "^1.21"`（OpenIDEA 0.1.58-nightly 起；1.21 **只在 nightly**，`v0.1.58` 正式版出来后才是正式档，所以本版装在 0.1.57 上加载不了）；`api` 面以宿主 `API_VERSION` 为准，**不得**使用晚于 1.21 的特性 |
| SDK | `openidea-plugin = { git = "...", tag = "v0.1.58-nightly.20261205" }`（插件 API 1.21）；CLI 同步 `CLI_TAG: v0.1.58-nightly.20261205`。**已知阻塞**：nightly release 不附 `openidea-plugin-*` CLI 资产——`build.yml` 已改成「先下载，404 就按同 tag 源码构建并按 tag 缓存」（实测首次约 17 分钟），`release.yml` / `market-refresh.yml` 仍是裸下载，在 nightly tag 上会 404；本机 0.1.57 CLI 对 `^1.21` 会直接报 `does not match this IDE's plugin API 1.20.0`。草稿见 `docs/upstream/submissions/20261206-*-nightly-no-plugin-cli-issue.md`（未发） |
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
| 读不到运行控制台 | 捕获只能 `java.agent` 或「导出日志 + 读文件」 |
| 无 provider 失效接口 | 设置改完不重开文件不生效，设置页要写明 |
| `web/**` 的 JS 没有任何 cargo 门禁 | 面板逻辑在 `web/*.js` 与 `log-panel.html` 的行内 `<script type="module">` 里，Rust 侧从不读它们。一次解析失败（如模板字符串里出现反引号）会让整段脚本不执行 → 页签无文字、按钮无回调、正文空白，看着像宿主断链。改完必跑 `node scripts/check-web-syntax.mjs` |
