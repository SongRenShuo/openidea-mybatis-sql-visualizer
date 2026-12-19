# R-G 注册说明（计划表回填 + W6-7 真机欠账核对，只动文档）

- 车道：`.worktrees/lane-R-G-docs` / 分支 `lane/R-G-docs`，基座 `464a5b6`（`master`）
- 权威计划：`docs/开发计划/20261219-1530-T-对齐原版插件-功能缺口第二轮-开发计划.md` §一 #7
- 任务书：`.local/lanes/T-gap-alignment/r2/R-G-docs.md`
- 无代码改动：`src/`、`tests/`、`settings/`、`locales/`、`contracts/`、`plugin.toml` 一行未动。

## 1 改了什么

| 文件 | 改动 |
| --- | --- |
| `docs/开发计划/20261218-2307-T-对齐原版插件-功能缺口深度盘点-开发计划.md` | §4.1.2 / §4.2.2 / §4.3 / §4.4.3 / §4.5.2 五张缺口表的**判定列**回填 81 行（`缺失/部分` → `**已实施（待真机）**` 或 `**已实施（部分）**`，每行带提交哈希或验收文档引用）；§七 六张波次表 63 行加「｜ **已实施 / 部分实施 / 未做**」标记（改法：加在「事项」格，不新增列，表结构不变）；§2.3 若干措辞订正（见 §3） |
| `docs/索引/开发计划.md` | 第 9 行（主计划）状态：`🔵 已立项 · 待拍板` → **已实施**，写明第一轮 7 车道收口 `adb8269` 的读数与两份验收文档指针 |
| `docs/验收文档/20261219-1530-T-对齐原版插件功能缺口-真机欠账销账记录.md` | **新建**：W6-7，V-1~V-17（含 `V-10b`，共 18 行）逐条结论 |
| `docs/registration/R-G-docs.md` | 本文件 |
| `docs/验收文档/20261219-1415-T-对齐原版插件功能缺口盘点-验收文档.md` | **未改**（核过，与第二轮 §五 措辞一致，无需订正） |

## 2 回填口径（怎么算出来的）

- 唯一依据：`git log 639615e..adb8269`（87 提交）的提交信息与正文 + 第一轮验收文档
  `docs/验收文档/20261219-1415-T-对齐原版插件功能缺口盘点-验收文档.md`（合并点门禁 GREEN 4484 passed / 0 failed / 15 ignored；CI run `50454349967` success；CDP 8/8；语料 387 条）。
- **逐条**：判定列引用的每个哈希都跑过机器核对 —— 哈希可解析（0 unresolvable），且提交信息/正文点名了该行的编号（8 行是「同一次提交覆盖多条编号」，已在行内写出对应关系，例如 `d2bdc31 = E-11/E-13 同一提交`、`ef3e342 = A-34/A-35/A-36 三命令`）。
- 只有**第一轮真做了**的行才改状态；未做的保留原判定（如 E-12「缺失（未动）」、M-3 所在的 W1-5 标「未做（待拍板 §六-5）」）。
- 语料类读数实测：`cases/cases.jsonl` **387 条**（按 kind：dialect 104 / perf 63 / xml 63 / wrapper 50 / log 29 / gen 28 / params 19 / ibatis 17 / annotation 14；基座 `639615e` 是 203 条）。
- 不破表结构：改前改后逐行比过列数（811 行表格，0 行不一致）。

## 3 §2.3 「不做」清单核对（E-23 / W5 整族 / N18 / W6-6 / E-12）

| 条目 | 主计划 / 验收文档现状 | 结论 |
| --- | --- | --- |
| E-23 | 主计划 §4.5.2 判定「部分（只影响契约 / MCP 消费方）」，修法写「契约 `class` 拆 create/drop（+1 `contractVersion`）」；验收文档 §二写「未做（阻塞）」＋同样的理由 | 一致；W2-13 补一句指向 `第二轮 §五「不做」` |
| W5 整族 | 主计划 §七 W5 标题「整族评估（先立项评估，不直接派）」，§六-1 只是**建议**「不整族做」（待拍板） | **订正一处**：W5-3 行原写「§六-1 拍板不整族做」→ 改为「第二轮 §五 列入本轮不做；§六-1 仍待拍板」（没有拍板记录，不能写成已拍板） |
| N18 / W6-6 | 第二轮 §五 列「N18 换 agent jar」「W6-6 契约重 vendor」不做；主计划 W6-6 行与 D-16b 行（`N18：换 jar 需用户重新批准`）一致 | 一致；W6-6 波次行标「未做（第二轮 §五 明列不做）」。另订正 D-16b 的「落后 2 个提交」加注 `scripts/upstream-baseline.json` 的 12-17 读数 `agent.sourceBehindCommits = 4`（同一事实的两次口径，原先两个数无出处相撞） |
| E-12 | 第二轮 §五 不做；主计划 §4.5.2 E-12「缺失（未动）」，§4.5.3 已判「gutter 右键二级菜单」是平台不可行的入口形态；验收文档 §二「未做」 | 一致；但 §七 W4-9 与 §4.1.2 A-37 的修法都写「用 `hover-actions` 挂 gutter 入口」，与本仓 12-06 的决定（`docs/开发计划/20261206-1255-T-插件API121全量落地-开发计划.md` §4.2「不导出 `hover-actions`」，守卫 `src/providers/decorations.rs:707`）冲突 —— 已在 W4-9 那行注明入口形态见 §4.5.3 与那份决定 |

## 4 W6-7 结论摘要

**已销账 3**（V-9 `memory-stats` 峰值 58.6/58.6 MiB，12-08 真机记录 `:16,32-36`；V-10 35 MiB → `cmd.file.host_limit` 文案，12-08 `:19,46`；V-11 F26 表节点右键，12-09 `:470-475`、`:556-566` 三条命令真机 pass）
· **可销账 2**（V-14 对齐复评表已在 12-09 `:251-269`；V-17 `demo_e2e` 17 passed / 0 failed / 8 ignored，`74fec7f` ＋ 验收文档 §一 #4）
· **仍需真机 13**（V-1 切语言 · V-2 Keymap/picker · V-3 控制台链接 · V-4 尺寸记忆 · V-5 p95 · V-6 injections · V-7 国内网络索引 · V-8 Ctrl+B 双向 · V-10b 面板四跳转 · V-12 面板 `prefixNotice` · V-13 运行触发自动捕获 · V-15 陈旧状态栏（登记未修，非阻塞）· V-16 安装态包右键/导出矩阵）。

每条的依据都写了 path:line；**没有一条写「通过」是没跑过的** —— 本轮 R-G 没执行任何新的真机或自动化运行。

## 5 门禁读数（本车道跑出来的原样）

```text
# 1) PYTHONIOENCODING=utf-8 python scripts/check-doc-tables.py
FAIL: docs/能力档.md: `src/analyze` 说 13500 行，实际 15875
FAIL: docs/能力档.md: `src/views/log_panel` 说 14634 行，实际 14602
FAIL: docs/能力档.md: `src/core/log` 说 10177 行，实际 10174
FAIL: docs/能力档.md: `src/providers` 说 7819 行，实际 7825
check-doc-tables: 4 mismatch(es)
（README 两项仍过：设置项 143 / 实现 143；API 1.24 / 清单 ^1.24）

# 2) bash scripts/check-notes-markdown.sh
ok (3 份文案：plugin.toml:change-notes、description.md、description.zh-CN.md)
```

**4 处 mismatch 与本车道无关**：把 `git archive 464a5b6` 的 `src/` + `docs/能力档.md` + `README.md` + `plugin.toml` 解到临时目录后，用 `--root` 指过去跑同一脚本，**同样的 4 条**一字不差（基座就红）。根因：`docs/能力档.md` §3 的行数读数是 12-19 车道 `732e503` 那一刻量的，此后第一轮各车道的代码合流（`cc74cbf` 等）又改了这些目录的行数。`docs/能力档.md` 不在本车道所有权（任务书 §1），**未改**；本车道也没动任何 `src/`（`git status --short -- src docs/能力档.md README.md plugin.toml` 为空）。归合并点主控订正。

## 6 遗留（不在本车道所有权内，未改）

- `docs/ROADMAP.md:34,42,45,46` 四处仍写「待真机 / 待复验」，与 V-9 / V-10 / V-11 / V-10b 的结论相反。
- `README.md:164` 仍写「Database 面板不向插件暴露表节点，右键挂不上去」，与 `plugin.toml:678` 的 `database.table.context` 菜单（`describe-table` / `generate-crud-files`）矛盾 —— README 不属本车道。
- `plugin.toml:21,236` 注释与 `Cargo.toml:15` 注释仍写 API `^1.21` / SDK v0.1.58（实际 `plugin.toml:162` 是 `^1.24`）—— `plugin.toml` 禁止改。
- `market/PUBLISHING.md:12,26,35,82`、`market/index.json` 自建条目 `"engine": "^1.21"` 仍写 0.1.57 / 1.20 / 1.21 —— 需发版时统一刷。
