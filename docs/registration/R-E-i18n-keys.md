# 车道 R-E（L-F 的 50 条文案键进表 + 调用点接 `t()` + 死键清理）注册说明

任务书：`.local/lanes/T-gap-alignment/r2/R-E-i18n-keys.md`；权威来源：`docs/registration/L-F-preview-panel.md` §1。
只改了 `src/i18n.rs`、`src/views/workbench.rs`、`web/preview.js`、`tests/i18n_dead_keys.rs` 与本文。
`plugin.toml`、`src/lib.rs`、`src/settings.rs`、`locales/*.json`、`contracts/**` 未动。

## 1. `src/i18n.rs` 的 `TABLE`

L-F §1.1–1.7 的 50 条 `view.workbench.*` 全部进表。其中 **2 条原本就在表里**（`action.rollback`、
`rollback.note`），按 L-F 给的文案**改写了文本**（旧文「Generate Rollback / 生成回滚」与「工作台没有
表/主键元数据…」已被 B-60 作废：面板现在真的按 wrapper 链的主键生成回滚计划）。所以：
**48 条新增 + 2 条改写 = 50 条**。

另外改了 1 条**不在那 50 条里**的既有键：`view.workbench.execute.note`。L-F §1.7「现状」里点了
「改过的 `executeNote`」——页面的 `PV_TEXT` 已经改成指向 Query Console，可宿主这条旧文
（“EXPLAIN runs on the engine side”）经 `labels.executeNote` 覆盖了页面、顶到读者眼前。既然 R-E 的
口径是「文案只有一个主人」，这里把表里的文本改成页面那份（指向「在 Query Console 打开」、仍不执行）。

一处**与 L-F 表格的字面差异**：`view.workbench.plan.next_connect`。L-F 表里写的是
`next: connect a data source (…)` / `下一步：连接数据源（…）`——括号里是省略。表里落的是完整句子
（与 `PV_TEXT.planNextConnect`、`explain_status` 现有句子逐字一致）：
`next: connect a data source (this plugin holds no connection; call sqlv_explain with connection arguments)`。

## 2. 调用点

### 2.1 `src/views/workbench.rs`

- 26 处 `preset_text("中文", "English")` 改成 `t("view.workbench....")`；带占位符的走
  `.replace("{0}", …)`（`preset_saved` / `preset_applied` / `preset_renamed` / `preset_full` /
  `preset_too_large` / `preset_duplicate`），与仓里既有写法一致。
- `diff_previous_label()` / `diff_current_label()` 从 `&'static str` 改成 `String`（`t()` 的返回值），
  「与上次对比」的状态行改用 `t("view.workbench.status.diff_vs_previous")`。
- `labels()` 补 24 条页面标签（名字与 `web/preview.js` 的 `PV_TEXT` 键同名，`L(key)` 才找得到）：
  `warningCount` / `copyDiagnostics` / `copyWarnings` / `copyError`、`fixedScope` / `fixedTag` /
  `fixedConditionNote`、`multiTitlePaste` / `multiTitleEdit` / `multiHint` / `multiDedup` / `multiCount`、
  `shareTitle` / `shareFmtMd` / `shareFmtTable` / `shareFmtSql` / `shareFmtHtml` / `shareDiag` /
  `shareDiagNote`、`tabPlan` / `planUnavailable` / `planNextConnect`、`openConsole` / `openConsoleNote`。
  （`tabPlan` 顺带补上一个真缺陷：`PV_TAB_KEYS.plan` 一直指 `labels.tabPlan`，而宿主从没下发过，
  第 4 个页签的标题此前显示的是裸键名 `plan`。）
- **`preset_text` 没有删**：`open_console_state()` 里还有 3 句 L-F 没登记键的话（没有可送出的 SQL /
  已在 Query Console 预填成功 / 被拒后改走剪贴板）。`share_text_of` 也没删：分享报告自己的小节标题里
  还有 5 个没键的（报告标题「MyBatis SQL 预览」、诊断信息、性能建议、来源、表）；有键的 3 个
  （方言 / 置信度 / 参数）已改成 `t("view.workbench.dialect|confidence|params")`。

### 2.2 `web/preview.js`

- `L(key)` 改为 **labels 优先**：`tabs.preview.labels` 里有同名标签就用它，没有才回落到 `PV_TEXT`。
  于是宿主拿到文案所有权，`PV_TEXT` 只剩「旧宿主兜底」这一个职责（保留不删，见文件头注释）。
- `PV_TEXT` 补 `copyWarnings`（B-56 的第三档），`applyCopyError()` 的标签选择改成三档
  （diagnostics / warnings / error）；`warningCount` 的英文跟着表里的 `view.workbench.banner.count`
  变成 `{0} items`。
- 顺手删掉 `PV_TEXT` 里 `rollbackNote` 的**重复条目**（对象字面量里同名键写了两遍，zh/en 各一处，
  后者静默覆盖前者；旧的「本构建不持有表/主键元数据…」已作废）。
- **一处可见的措辞变化**（仓里没有测试锁它，但要知道）：`L('clear')` 现在读到宿主的
  `labels.clear` = `view.workbench.action.clear`（「清空」），不再是 `PV_TEXT.clear` 的「清除」。
  两者都是「清空全部参数值」，`clearNote` 本来就写着「清空全部参数值…」，所以统一到宿主的词更自洽。

## 3. 死键清理（`tests/i18n_dead_keys.rs`）

删 27 条、`MAX_DEAD_KEYS` 从 29 降到 **2**（读数：`TABLE` 861 键 / 2 死）。删的是：
`view.logs.title`、`view.logs.category.{normal,duplicate,n_plus_one,slow,error}`、
`view.logs.column.{time,duration,sql,params,category}`、`view.logs.expand`、`view.logs.collapse`、
`view.logs.badge.n_plus_one`、`view.logs.crud.{bar,background,off}`、
`view.logs.display_mode.{single,keyword_wrap,formatted}`、
`view.logs.settings.{display_mode,show_duration,slow_threshold,crud_style,on,off}`。

删前逐个查过动态拼键（`format!("view.logs.…")` / `'view.logs.' + x` / 模板字面量）：**一处都没有**；
`rows.rs` 的 `RowCategory::token()` 只输出 `normal` 之类的 CSS/导出令牌，页面从不拿它拼 i18n 键。
`tests/i18n_dead_keys.rs` 里原来那句 `t("view.logs.title")` 的 locale 断言改用 `view.logs.button.pause`
（同义、有读取点）。另外守卫扫到的一条「键」`"the index is not used, do this"` 其实是 `TABLE` 上方注释里的
`("…")` 被 `table_keys()` 误当成元组——注释改成反引号后不再是假键。

**留着的 2 条（有理由，不是漏网）**：

| 键 | 为什么留 |
| --- | --- |
| `capture.agent.config_watchdog` | `src/commands/capture_poll.rs` 把它印成 `[capture.agent.config_watchdog]`（方括号诊断码）。死键守卫只认整条带引号的字面量，而 `src/i18n.rs` 的 `every_key_literal_that_reaches_a_reader_has_text` 认方括号形式、会要求它在表里——删了那条守卫就红。 |
| `view.logs.tab.more` | `web/log-panel.html` 的 `#tabMore` 读 `L.tabMore`，但宿主 `src/views/log_panel/mod.rs` 的 `labels_base()` 从没下发 `tabMore`，页面一直回落英文 `All tabs`。键是对的、**接线缺一步**；那个文件不归 R-E。 |

## 4. 门禁读数（本车道，2026-12-19）

| 门禁 | 读数 |
| --- | --- |
| `cargo test --lib` | 2464 passed / 0 failed / 5 ignored |
| `cargo test --lib i18n` | 11 passed（含 `every_key_literal_that_reaches_a_reader_has_text`、`keys_are_unique…`） |
| `cargo test --lib views::workbench` | 146 passed |
| `cargo test --test i18n_dead_keys` | 1 passed（861 键 / 2 死，limit 2） |
| `cargo check --all-targets` | 通过 |
| `cargo fmt --all --check` | 通过 |
| `node scripts/check-web-syntax.mjs` | `ok: 6 web script(s) parse` |
| `node scripts/check-web-contract.mjs` | `ok（119 个 op / 538 个 id / 6 条高亮接线）` |
| `cargo test --test l11_commands --test l16_arg_entry` | 1154 + 776 passed |

## 5. 留给主控的两件事

1. **`view.logs.tab.more` 的接线**（不归本车道）：在 `src/views/log_panel/mod.rs` 的
   `labels_base()` 里加一行 `"tabMore": t("view.logs.tab.more"),`，页面的「全部页签」就跟着语言走；
   加了之后 `MAX_DEAD_KEYS` 可再降到 1。
2. **`locales/*.json` 与 `TABLE` 的三处旧文**：`view.workbench.action.rollback` /
   `view.workbench.rollback.note` / `view.workbench.execute.note` 在语言包里还是旧文案（那是设置页
   目录，R-E 不许改）。运行时不读它，但两份语料已经不一致，归语言包的主人。
