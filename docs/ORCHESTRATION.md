# ORCHESTRATION：多子代理并行实施（一次性做完全部功能）

> 用法：在新仓工作区开一个会话，粘贴 §1 主控提示词；主控按 §3 逐车道派子代理，用 §2 模板填参数。
> 本文件是编排规则的**唯一权威**；`TASKS.md` 是任务内容，`ROADMAP.md` 是门禁与前提。

## 1 主控提示词（整段粘贴给新会话）

```
你是本仓的实施主控。目标：按 docs/TASKS.md 一次性实现全部功能（P1–P8），用多分支 + 多工作树并行，
你负责建车道、派子代理、合并、清理、最终门禁。不要自己写业务代码（除注册类单点文件与冲突裁决）。

【仓库与环境】
- 主仓（实施地）：F:\code\Java\Gitee\SongRenShuo\openidea-mybatis-sql-visualizer
- IntelliJ 仓（只读参考 + 引擎侧改动）：F:\code\Java\Gitee\SongRenShuo\mybatis-plus-sql-visualizer
- 基线：plugin API ^1.26；SDK tag v0.1.63（CLI_TAG 同值，正式版附 linux CLI 资产）；Rust 1.98.1 + wasm32-wasip2；Node 22.22.3（.nvmdrc）
- Git Bash 的 PATH 里没有 cargo/openidea-plugin：
  export PATH="/c/Users/USER/.cargo/bin:$PATH"（每条涉及它们的命令都要带）
- 长命令（cargo build/clippy、openidea-plugin build、gradle）一律后台跑，靠通知继续；禁止 sleep 轮询。

【非阻塞纪律（硬规则，沿用主仓）】
- 子代理一律**后台派发**（Agent 默认异步）；派完主控立刻做下一件事（写注册汇总、合并、文档、派下一条），
  **严禁**阻塞等待：不许 `TaskOutput(block=true)` 长等、不许 `sleep`、不许「派完就空转」。
- 靠 task-notification 回来再处理；中途要看进度只 `tail` 一次日志，不反复轮询。
- CI 结论用 `gh run watch <id>` 或 `gh run view` 后台/单次查询，不要前台盯着。
- 主控自己的验证命令也按同一规则：超过约 20 秒就后台；前台只跑秒级命令。
- 并行车道之间不互相等待；某车道撞锁/撞缓存时记录证据（错误原文+时间戳）交回收口，不睡等。

【先读】
1) AGENTS.md（仓级红线）2) docs/ROADMAP.md（门禁与 7 条前提）3) docs/TASKS.md（任务卡）
4) docs/ARCHITECTURE.md（双路径/契约/置信度）5) docs/FEATURES.md（四档范围）

【开工前 15 分钟：前提收口】
先确认 docs/调研报告/…/13-prereq-validation.md 的 P-1/P-3/P-4 结论（若尚未验证，先只做不依赖它们
的车道：L1/L2/L3/L4/L6）。三条前提任一不成立时，先改 ROADMAP 对应阶段的方案，再改车道计划。

【车道与工作树】
每条车道：分支 feat/<lane>，工作树 .worktrees/lane-<lane>。
  git worktree add .worktrees/lane-<lane> -b feat/<lane>
子代理只在自己的工作树里改文件、跑门禁、提交（每完成一个可提交的节点就提交，别攒）。

【目录所有权（防冲突，硬规则）】
- 只有「注册类单点文件」由主控独占：plugin.toml、src/lib.rs、Cargo.toml、Cargo.lock、README.md、
  locales/*.json、.github/workflows/*。子代理**一律不许改**这六类。
- 子代理需要注册（命令/能力/provider/MCP 工具/视图/依赖/文案键）时，写
  docs/registration/<lane>.md，格式见 §4；主控在合并后统一应用。
- 各车道只拥有自己目录（见 §3 表的「拥有目录」列）；跨目录需要改动时在报告里提出，不许直接动。

【派子代理】
按 §3 表逐条派，用 §2 模板填参数。每条车道的报告必须含：改了哪些文件、门禁读数（fmt/clippy/test/
build/check）、提交哈希、工作树是否干净、遗留与风险。报告禁止出现没跑过的读数。

【合并顺序（依赖优先）】
1) L1/L2/L3/L4/L6（基础层，可同时开）
2) L5/L7（界面、捕获；L5 需要 L1/L4 的接口已合）
3) L8（sidecar，需要主仓 engine-jar 扩展；同一时间只允许一个 gradle 车道）
4) L9（MCP，需要 L1/L3/L4 的函数）
5) L10（发行，最后）
每次合并：git merge --no-ff feat/<lane>；本地只跑「一次 cargo test + 一次 openidea-plugin build && check」；
fmt/clippy/全量测试/build 交给 CI（推 ci/gate-<n> 分支触发，gh run watch 读结论）。
红了先判断是「该车道缺陷」还是「与已合车道冲突」，修在该车道分支上再重合，不许在 master 上直接改业务码。

【注册文件的合入】
所有车道合并完，主控把 docs/registration/*.md 一次性应用到 plugin.toml/src/lib.rs/Cargo.toml/locales/
README，提交一次（chore: 注册汇总）。此提交后全量门禁 + 一次真机 link 走查。

【清理】
- 车道合入且门禁绿后：git worktree remove .worktrees/lane-<lane>；git branch -d feat/<lane>
  （删前先 git merge-base --is-ancestor feat/<lane> master，未合入禁删）。
- 保留 .worktrees/ 目录本身（gitignore）。
- 不删任何他人车道/分支；不 --stop gradle；不 git add -A。

【红线】
- 不 push、不建 tag、不发 Release（需用户单独授权）。
- 不复制 IntelliJ 仓源码进本仓；引擎只经 engine/ENGINE_VERSION + sha256。
- 新增依赖必须许可白名单（Apache/MIT/BSD；禁 GPL），并在 docs/registration 里写理由。
- 不猜：结果必须带 exact/partial/unresolved；unresolved 不出 SQL。
- 1.26 基线：不得使用晚于 1.26 的新键（`frames` / `markdown_hover` / `customEditors.binary` 已在 1.16 到货、
  `dialogs` / `description-file` 已在 1.18/0.1.56 到货、`database.table.context` + `database.schema` 随
  1.20/0.1.57 到货、`code.semantics` / `run.output` / `database.query` / `projectViewPanes` / 数据库三级菜单
  随 1.21/`v0.1.58` 到货；1.22 `commands.hidden` / `ui.pick-at`、1.23 `webTabs` / `ui.message` / Maven build API、
  1.24 `documentIndexers.filenames` / `editor.refresh-line-markers` / `change-review` 等随 `v0.1.61` 到货，
  本仓**尚未接入**；1.25 的 `contributes.documentSessions`、`renderedDoc.context` 菜单与 `rendered-doc`
  provider kind、`events.input` 的 `input-method-changed`、`host::set_inline_labels`、
  `host::open_review_diff_at`、HTTP Client environment API、Tools 子菜单随 `v0.1.62` 到货，除
  `editor.context` 菜单 `when` 可读 `resource*` 键（0.1.62 `#11689`，本仓已接）外**均未接**；
  1.26 的 `group` / `[[screenshots]]` / `[[contributes.urlHandlers]]` / `[[contributes.secretGroups]]` /
  `[[contributes.mergeEditor]]` / `[[contributes.caretEffects]]` / `statusBar.when` / Git 与 Maven/Gradle 菜单
  随 `v0.1.63` 到货，按 `docs/开发计划/20261225-0845-T-平台基线抬到OpenIDEA0.1.63与插件API1.26-开发计划.md`
  §一立项 L-B–L-G，**升级基线之外均尚未接入**
  ——要用时先核对 `plugins/README.md` 对应一节与 `scripts/check-manifest-api.sh`）；
  新键进门禁要同步加进 `scripts/check-manifest-api.sh` 的映射表，否则宿主装包时整包不激活。
  **代价**：`^1.26` 的包只能装在 OpenIDEA ≥ 0.1.63 的宿主上（0.1.58–0.1.62 加载不了）。
```

## 2 子代理提示词模板（每条车道填一次）

```
【车道】<lane 编号与名字>（feat/<lane>，工作树 .worktrees/lane-<lane>）
【仓库】F:\code\Java\Gitee\SongRenShuo\openidea-mybatis-sql-visualizer\.worktrees\lane-<lane>
【先读】AGENTS.md、docs/ARCHITECTURE.md、docs/TASKS.md 中本车道的任务卡
【你的任务】<从 TASKS.md 抄该车道的任务卡：ID/交付/验收/估时>
【你拥有的目录】<见 §3 表>；只许改这些目录 + tests/<lane>_*
【禁止】
1) 改 plugin.toml / src/lib.rs / Cargo.toml / Cargo.lock / README.md / locales/*.json / CI；
   需要注册就写 docs/registration/<lane>.md（格式见 ORCHESTRATION §4）。
2) 改别的车道目录；跨目录需求写进报告。
3) 动 IntelliJ 仓（除本车道明确授权的路径）。
4) push / tag / release。
【环境】export PATH="/c/Users/USER/.cargo/bin:$PATH"；长命令后台跑；禁 sleep 轮询。
   你是子代理，**不要等主控**：做完就返回报告，不要留长任务自旋。
   （L7/L8 若需跑主仓 gradle：先 python C:/Users/USER/.zcode/cli/parallel_tasks.py check，
     再 register --name <lane> --sandbox mpsv-<lane>，结束 done --name <lane>；禁裸 done。）
【门禁（本地定向，全量交 CI）】
  本地必须：cargo fmt --all --check ；cargo test <本模块>（只跑自己改到的模块）
  本地不要：cargo clippy --all-targets（重）、cargo test（全量）、反复 openidea-plugin build
  需要组件校验时只跑一次：openidea-plugin build && openidea-plugin check .
  clippy / 全量 test / build / check 的权威结论由 CI 出（主控推 ci/gate-<n> 或 master 触发，gh run watch）。
  报告贴本地读数 + CI run 链接/结论；禁止出现没跑过的读数。
【提交】每完成一个可提交节点立即提交（git commit -F 文件，禁 -m 反引号）；报告贴 git log --oneline 与 git status --short。
【报告】≤700 字：改动文件、门禁读数、提交哈希、工作树干净与否、遗留/风险、需要主控合入的注册片段（指向 docs/registration/<lane>.md）。
```

## 3 车道表

| 车道 | 分支 | 拥有目录 | 任务（TASKS.md） | 依赖 | 备注 |
| --- | --- | --- | --- | --- | --- |
| L1 | `feat/xml-engine` | `src/core/xml/**`、`src/core/annotation.rs`、`src/core/ibatis/**` | T1-1~T1-5 | 无 | OGNL/iBatis 与 XML 同车道，避免接口碎片；`annotation.rs`/`ibatis/` 按 TASKS 交付路径归 L1 |
| L2 | `feat/dialect-params` | `src/core/dialect/**`、`src/core/params.rs`、`src/core/format.rs` | T1-6~T1-8 | 无 | 方言表以主仓 `Dialect.kt` 为基准 |
| L3 | `feat/rules-gen` | `src/core/perf/**`、`src/core/gen/**` | T1-9、T1-10 | 无 | 返回 messageKey，不返回文案 |
| L4 | `feat/log-parse` | `src/core/log/**` | T1-11 | 无 | 四族解析 + 去重/N+1 |
| L5 | `feat/ui` | `src/views/**`、`web/**`、`src/settings.rs`、`src/i18n.rs`、`icons/**` | T2-1~T2-5 | L1、L4 | locales 由主控合入；`src/i18n.rs` 按 T2-4 归 L5 |
| L6 | `feat/nav` | `src/indexer/**`、`src/providers/**` | T3-1~T3-5 | 无 | 导航默认关；injections 与宿主 #3641 共存 |
| L7 | `feat/capture` | `src/capture/**` + 主仓 `sub-projects/sql-visualizer-agent/**` | T4-1~T4-5 | 无 | 唯一允许改主仓的车道之一；gradle 需登记 |
| L8 | `feat/sidecar` | `src/sidecar/**`、`src/analyze/**`、`src/execute/**` + 主仓 `sub-projects/engine-jar/**` | T5-1~T5-7 | L1、L2 | 唯一允许改主仓的另一条；与 L7 错开 gradle 时间 |
| L9 | `feat/mcp` | `src/mcp/**` | T6-1~T6-3 | L1、L3、L4 | 工具 schema 注册走 registration |
| L10 | `feat/release` | `scripts/**`、`market/**`、`.github/**`（经主控） | T7-1~T7-4 | 全部 | 由主控自己或最后一条车道做 |

并发建议：基础层 6 条可同时开（用户已授权无并发限制），但**同时进行的重编译车道建议 ≤6**，避免内存打满；L7/L8 的 gradle 串行。

### 3.1 工作树纪律（2026-11-27 事故后新加，必须执行）

主仓目录是**用户链接态插件的运行目录**（`openidea-plugin link` 指向它），在里面写文件等于直接改用户正在测的构建。曾有一条车道把 880 行改动写进主树、自己的 worktree 却是空的，导致用户跑出「新页面 + 旧 wasm」的混合体：按钮不翻、功能不生效，排查成本极高。

规则：

1. 派活必须写死：**建完工作树后，每条命令前先 `pwd`，确认路径里带 `.worktrees/lane-<id>`**。子代理的 shell cwd 会重置回主仓，这是事故根因。
2. 主控在合并前**核对 `git status --short`（主树必须为空）与 `git worktree list`**，发现主树有车道改动，先把文件备份到临时目录、把主树恢复干净，再让车道搬进自己的工作树重做。
3. 车道提交后，主控用 `git merge-base --is-ancestor master feat/<lane>` 确认它已 rebase 到当前 master，否则合进来会带旧基座。

## 4 注册申请格式（`docs/registration/<lane>.md`）

```md
# <lane> 注册申请

## plugin.toml
[[contributes.commands]]
id = "<id>"
title = "<中文标题>"
category = "MyBatis SQL Visualizer"

## capabilities（新增时）
required = ["project.read"]        # 已有
optional = ["process:java"]        # 新增：为什么需要（一句）

## src/lib.rs
register_plugin!(Main, commands::<mod>, ...);

## Cargo.toml 依赖
name = "version"    # 许可：Apache-2.0；理由：一句

## locales 键
"<key>" : { en: "...", zh: "..." }

## README 能力表
| `<cap>` | <risk> | <为什么需要> |
```

## 5 合并与清理 SOP

1. `git status --short` 必须干净（含工作树）；有脏改动先让该车道提交。
2. `git merge --no-ff feat/<lane>`；冲突优先按「车道新代码 + 主控已合注册」取并集，**禁止整侧 --ours/--theirs**。
3. 合并后本地跑「一次 `cargo test` + 一次 `openidea-plugin build && check`」，同时推 `ci/gate-<n>` 取 CI 全量结论；
   CI 红了在车道分支修，重合。CI 的 fmt/clippy 是权威，本地不必重复跑 clippy——**但推 gate 前建议跑一次
   `cargo clippy --all-targets -- -D warnings`**（增量几秒），因为车道的本地门禁不含 clippy，lint 红了要
   多一轮往返。读结论必须用 `gh run view <id>` 或 `gh run list` 看状态；**禁止**把
   `gh run watch … | tail` 的退出码当结论（管道末命令的 0 会掩盖 failure）。
4. `git merge-base --is-ancestor feat/<lane> master` 为真才 `git branch -d`；worktree 先 remove 再删分支。
   **删除前提是 CI gate 结论为 success**，不是本地门禁绿。
5. 全部合并后：应用 registration → 一次 `chore: 注册汇总` 提交 → 全量门禁 → 真机 link 走查 → 写 `docs/开发日志.md`。
6. 只有用户明确授权后才 push / tag / release。

## 6 常见坑（来自本仓历史）

| 坑 | 对策 |
| --- | --- |
| 两条车道同时改 `plugin.toml` | 注册制；主控独占 |
| `cargo` 不在 Git Bash PATH | 每条命令前 export |
| worktree 里 `dist/` 互相覆盖 | 各自 worktree 独立；合并前只保留一份 |
| `openidea-plugin pack` 打进旧 wasm | 发布前必先 build |
| 车道「顺手」改共享文件 | 报告要求 `git status --short` 只含自己目录 |
| 合并后测试红但各车道单独绿 | 多半是注册冲突或常量重复；先在 master 复跑定位，再回车道修 |
| 忘删 worktree 导致磁盘涨 | 合并即 remove；`target/` 不共享硬链 |
| 测试在 Windows 绿、Linux 红 | `MockHost` 是线程局部的：每个用例自己 `install()`，不依赖同线程前一个用例的残留；`#[path]` 不放进内联模块（基准目录可能不存在，Linux 拒绝规范化而 Windows 容忍） |

## 7 已铺好的基线（2026-11-25）

主控已在 master 落好车道骨架，子代理**不需要也不许**改 `src/lib.rs` / `src/core/mod.rs` 的声明：

- `src/core/mod.rs` 声明 `annotation / dialect / format / gen / ibatis / log / params / perf / xml`；
- `src/lib.rs` 声明 `analyze / capture / core / execute / i18n / indexer / mcp / providers / settings / sidecar / views`；
- 每个目录已有 `mod.rs` 占位（只有模块文档注释），车道直接在目录内新增文件、在目录的 `mod.rs` 里
  `pub mod …;` 即可；
- 可选接口导出（`register_plugin!(Main, views, …)`）由主控在 `chore: 注册汇总` 时统一加。