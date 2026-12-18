# 评论草案：给 `#9517`（IntelliJ IDEA parity list）一份移植侧读数

> 状态：**草案·未发送**（2026-12-17 起草）。等用户确认文字后才发。
> 目标 issue：[l0ng-ai/openidea#9517](https://github.com/l0ng-ai/openidea/issues/9517)
> ——「IntelliJ IDEA parity list: priorities, and core vs plugin」，`state=OPEN`、label `needs-decision`、
> 作者 `wildcatDownstairs`、创建于 2026-12-11T02:57:55Z、**零评论**（2026-12-17 只读回读 `gh issue view`）。
> 作者身份：MyBatis SQL Visualizer 作者（插件 `songrenshuo.mybatis-sql-visualizer` 已上架 OpenIDEA 市场，
> 2026.12.17 版在架）。同一插件另有 IntelliJ 版，本评论只谈移植到 OpenIDEA 之后的读数。
> 依据：`docs/调研报告/20261217-1638-idea与openidea插件中间层转换层-调研报告.md` §8.2 **D4**（「提交，但精简」
> + 只发 3 条被卡缺口 + 已到货能力正面反馈 + 不贴 18 行矩阵）、§7.2（平台性限制）；
> `.local/research/20261217-middleware/E-upstream-ecosystem.md` §2（上游 issue/PR 事实）。
> 免责：本文件**不发送、不发 PR、不发 issue**，只落盘。

## 口径与红线

- 只引用公开信息：插件 id、公开 GitHub 仓、公开 issue 编号、本仓 `docs/LIMITS.md` 文件名。
- 不出现任何凭据、私网 IP、内部域名、邮箱、token；不贴宿主内部实现行号（那是 `docs/upstream/T8-*.md` 的事）。
- 不承诺时间表、不催版本、不给 18 行完整矩阵（D4 结论：精简才有人读）。

---

## 评论正文（可直接粘贴到 #9517，**中文**）

仓库里 19 份上游提交稿（`docs/upstream/submissions/`）与它们的 issue 正文都是中文、维护者也用中文回复，
所以这份评论按同一语言写。英文版见文末「附录 B」，需要英文就说一声。

> 我们把这个插件从 IntelliJ 移植到了 OpenIDEA，现在市场里能装到：`songrenshuo.mybatis-sql-visualizer`
> （Apache-2.0，源码 https://github.com/SongRenShuo/openidea-mybatis-sql-visualizer ；平台做不到的 19 条逐条
> 写在仓里的 `docs/LIMITS.md`，每条都给了替代做法）。
>
> 移植规模：约 3 周，169 个 Rust 文件 / 132,050 行。其中**手写的文本解析占了 13,492 行（10 个文件，
> `src/analyze/`）——它存在的唯一理由是没有 PSI**。就这份清单的优先级，我们这半年的读数就三条：
>
> **1. 没有 PSI / 类型解析，账全落在插件侧，而且有几类能力原理上不可达。**
> 那 13,492 行在做「XML 语句 → SQL → 参数」的文本级还原：靠缩进、引号、`#{}` 语法和一套自己的
> 作用域规则，出错只能靠用例兜。真正的损失是不可达那一块——CriteriaQuery 链、Spring Data
> Specification 的 lambda 体、`@com.x.Const@ENABLED` 这种 OGNL 常量类引用，没有类型与 AST 就猜不出最终
> SQL，我们只能把它们写进 `docs/LIMITS.md` 让用户改写（`@Query` / 直接把值当参数传）。
> H1（不重写 IDEA 的 PSI 与 inspection 引擎）我们理解也认同——java-analyzer / jdtls 那条路是对的；
> 这里不是请求 PSI，只是说明**这份成本会由每个从 IntelliJ 迁过来的插件各自付一遍**。若 #7575 承诺的
> API 2.0 类型/成员查询能带着 `detail` 到货，我们这边能整块删掉一段解析。
>
> **2. `textDocument/*` 黑名单（#7576）把「借 IDE 已经连好的服务器」这条路堵死了。**
> 我们不要文档同步、不碰服务器生命周期，要的只是宿主已经拿到的那份只读结果（definition / references /
> hover）与它的合并行为。现状（API 1.24）插件只能调服务器自己的扩展方法，14 个 LSP 命名空间一律
> `invalid`；`[[contributes.languageServers]]` 允许我们自己再拉一个服务器，但**读不到宿主那个服务器对同一
> 文件的任何结果**——同一份 jdtls 被启动两次，位置坐标与缓存还得自己再解一遍。#7576 里「宿主固定白名单 +
> 服务器必须声明对应 capability」的双闸设计对我们完全够用。
>
> **3. provider 的 50 ms 软 / 500 ms 硬预算，撞上「列级语义来源没有接线」。**
> gutter 那条你们已经在 #8379 修成「报 `lateGutterActions` + 1 s 内重问最多 3 次」，谢谢，改完确实不丢了。
> 但列级 inlay 与「未知列」诊断要的是「表 → 列」：宿主有 `database.describe-table`（`database.schema`），
> 那是命令上下文的能力，编辑器 provider 里没有等价的同步读。我们的绕法是进程内 schema 缓存，卡在没有
> 「谁填、什么时候失效」的语义上——`providers::set_column_lookup` 至今没有生产调用方，所以这两条能力
> 在生产里不可达（我们 `docs/LIMITS.md` §35）。如果 provider 上下文能拿到一个**已缓存的、可显式失效的
> schema 快照**（拿不到就返回 `None`、降级成不提示），列级提示当天就能点亮，不用把 describe-table 塞进
> 50 ms。
>
> 以下是已经用到、并且直接决定「能不能移植」的已到货能力，一并致谢：
>
> - `run.output`（API 1.21，16 KiB/块）：最有用的一条。日志捕获不用用户改 logback、不用去指文件；拒绝授权
>   时还能退回「粘控制台日志」，降级是干净降级。
> - `database.execute-query`（能力名 `database.query`，high）：EXPLAIN 走宿主已连接源，插件不再自带 JDBC
>   驱动、不复刻凭据读取；`max-rows` 1..=1000 对我们够用。
> - `database.schema` + `describe-table`：表结构页签整块是它撑起来的。
> - `documentIndexers`：按 `extensions` 声明一次、进程内解析一次，正好接了 #7575 里给我们的建议。
> - `javaAgents` + 派生能力 `java.agent`：增强捕获（真实参数与耗时）只能靠它。jar 哈希被宿主钉住这点我们
>   接受——换来的是「插件读不到的东西，agent 也读不到」这条边界很清楚。
> - `gutter-actions`：所有预览入口都挂在行首；1.24 的 `editor.refresh-line-markers` 把「编辑后按钮失效」
>   这个老坑填了。
> - 声明式贡献面（`[[contributes.*]]` + 每个 world 一个导出）：我们的功能大部分没有要求新宿主函数就能落地。
>   （插件间那个 `extension_contributions(point)` 我们还没用上，这条只是说明贡献面本身够宽。）
>
> 不要求时间表，也不指望 H1 改口。需要更多读数的话我们这边有现成的：19 条不可达能力与它们的替代做法、
> 「每能力改动文件数 / 工时」这类移植成本读数、以及 169 个文件里有多少纯粹在为平台缺口做替代——都可以
> 整理成表贴进来，说一声就发。

---

## 附录 A：正文引用的事实与出处（供复核，**不贴进 issue**）

| 正文说法 | 读数 / 出处 |
| --- | --- |
| 13,492 行 / 10 个文件文本解析 | 本车道 `find src/analyze -name '*.rs'` = 10 文件，`cat` 合计 = 13,492 行（2026-12-17） |
| 169 个 Rust 文件 / 132,050 行 | 本车道 `find src -name '*.rs'` = 169 / 132,050 行；与调研报告 §6.2 基线一致 |
| 19 条平台不支持 | `docs/LIMITS.md` 抬头「下面 19 项来自 IntelliJ 版」 |
| 列级 inlay / 诊断不可达 | `docs/LIMITS.md` §35；`providers::set_column_lookup` 无生产调用方（全仓只 `inlay.rs` 测试复位） |
| provider 50 ms 软 / 500 ms 硬 | 上游 `plugins/README.md:3773-3776`、`:1927-1930`（B 子报告 §1.5 复核） |
| 14 个 LSP 命名空间黑名单 | 上游 `plugins/README.md:1286-1357`（E 子报告 §2.4） |
| #7576 `lsp.read:<server>` 未实现 | E 子报告 §2.2：截至 API 1.24 `wit/language-servers.wit` 仍只有 `request`/`notify` + 黑名单 |
| #7575 类型/成员查询归 API 2.0 | E 子报告 §2.2/§2.3；`plugins/README.md:1241` |
| H1 = 不重写 PSI 与 inspection | #9517 正文「Engine」「H. Suggested not to do」；调研报告 §7.2 |
| `run.output` 16 KiB/块、API 1.21 | 上游 `plugins/README.md:1508-1536` |
| `database.query` max-rows 1..=1000 | 调研报告 §7.2；`docs/en/plugins/versioning.mdx` 1.21.0 行 |
| gutter 50 ms 迟到 ↔ #8379 的 1 s×3 重问 | `docs/upstream/README.md` 缺陷表 #8379 行；上游 PR #8391 / #8450 |
| 市场在架 + 仓公开 | `plugin.toml` id/version（`songrenshuo.mybatis-sql-visualizer`，2026.12.17）；`gh repo view` 只读回读 `isPrivate=false`（2026-12-17） |

## 附录 B：英文版（备选，不发）

> We ported this plugin from IntelliJ to OpenIDEA; it's on the marketplace as
> `songrenshuo.mybatis-sql-visualizer` (Apache-2.0, source:
> https://github.com/SongRenShuo/openidea-mybatis-sql-visualizer ; the 19 platform gaps, each with a
> workaround, are in `docs/LIMITS.md`).
>
> The port took about 3 weeks: 169 Rust files, 132,050 lines. **13,492 of those lines (10 files under
> `src/analyze/`) are hand-written text parsing that exists only because there is no PSI.** Three data
> points on priorities:
>
> 1. **No PSI / type resolution means the cost lands on every plugin that ports.** The unreachable part
>    is what hurts: CriteriaQuery chains, Spring Data `Specification` lambdas, OGNL constant references
>    (`@com.x.Const@ENABLED`) — we cannot derive the SQL without types and an AST, so they go into
>    `docs/LIMITS.md` as "rewrite it this way". We agree with H1 (no PSI rebuild; java-analyzer + jdtls);
>    the ask is not PSI — it is that #7575's type/member queries (API 2.0, with `detail`) would let us
>    delete a whole parsing pass.
> 2. **The `textDocument/*` blacklist (#7576) blocks reusing a server the IDE already runs.** We don't
>    want document sync or lifecycle control — just the read-only results the host already has. At 1.24
>    a plugin may add its own server but cannot read one result of the host's server for the same file;
>    jdtls ends up started twice and we re-solve positions and caching. The whitelist + declared-capability
>    gate designed in #7576 is enough for us.
> 3. **The 50 ms soft / 500 ms hard provider budget meets a missing column-level source.** The gutter case
>    was fixed in #8379 (late markers + three re-asks within 1 s) — thank you, it no longer drops. But
>    column inlay hints and unknown-column diagnostics need "table → columns": `describe-table` is a
>    command-context capability with no equivalent synchronous read inside a provider. Our workaround is
>    an in-process schema cache, blocked on who fills it and when it expires — `providers::set_column_lookup`
>    still has no production caller, so both features are unreachable in production (`docs/LIMITS.md` §35).
>    A cached, explicitly invalidatable schema snapshot reachable from a provider (returning `None` to
>    degrade) would light these up the same day.
>
> Delivered capabilities we already depend on, and are grateful for: `run.output` (API 1.21, 16 KiB
> chunks — log capture without editing logback, with a clean fallback when denied);
> `database.execute-query` (`database.query`, high — EXPLAIN on the host's connected source, no bundled
> JDBC; `max-rows` 1..=1000 is enough); `database.schema` + `describe-table`; `documentIndexers`
> (declare once, parse once — exactly the advice in #7575); `javaAgents` and the derived `java.agent`
> (the only way to get real parameters and timings; pinned jar hashes are a fine trade); `gutter-actions`
> plus 1.24's `editor.refresh-line-markers`.
>
> No timeline requested and no expectation that H1 changes. If more readings help, we can tabulate: the
> 19 unreachable capabilities with workarounds, per-capability file-count and effort numbers for the port,
> and how much of those 169 files exists purely to work around platform gaps.

---

## 发送前检查清单

| # | 检查项 | 现状 |
| --- | --- | --- |
| 1 | 用户逐字确认正文 | **未做**——本文件是草案，未经确认不发送 |
| 2 | 语言 | 中文（与仓库内 19 份提交稿及它们的 issue 正文、维护者回复一致）；英文版见附录 B，需要就替换 |
| 3 | 是否 @ 人 | 建议**不 @**（维护者已在跟 #9517；这是数据帖不是催办）。若要 @，只 @ 该 issue 作者 `wildcatDownstairs`，需用户点头 |
| 4 | 链接可达 | GitHub 仓 `isPrivate=false`（2026-12-17 `gh repo view` 回读）；`docs/LIMITS.md` 在该仓默认分支可达；#7575 / #7576 / #8379 均为公开 issue |
| 5 | 无敏感信息 | 已核：无凭据、无私网 IP、无内部域名、无邮箱、无 token；只引用插件 id、公开仓 URL、公开 issue 号 |
| 6 | 不越界 | 不贴 18 行矩阵、不承诺时间表、不提宿主内部实现行号、不夹带 feature request（那是 #7575/#7576 的事） |
| 7 | 发送动作 | `gh issue comment 9517 -R l0ng-ai/openidea --body-file <正文>`——**本轮禁止执行**，需用户明确指令 |
| 8 | 发完回填 | 把本文件抬头改成「已发送 + 评论 URL + 字符数」，并在 `docs/upstream/README.md` 索引行同步状态 |
