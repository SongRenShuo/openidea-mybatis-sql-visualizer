# L-F（预览面板）注册申请

本车道做计划 §4.2 的预览面板缺口（B-53 / B-57 / B-61、B-41 / B-42、B-43 / B-44、B-45、
B-60 / B-62 面板侧、D-23b 面板侧）。`plugin.toml`、`src/lib.rs`、`locales/*.json`、
`settings/*.json` 由主控 / L-E 独占，本车道**未改**。

> 状态：随节点追加（一个节点一节）。**需要主控合入的只有 §1「文案键」**——本车道新增的
> 页面文案与状态行句子目前是模块内文本（`workbench.rs` 的 `preset_text` 等），要进
> `src/i18n.rs` 的 `TABLE`（归 L-E）；其余改动都在本车道自有文件里，随合并自动生效。

## 1 新增文案键（申请写入 `src/i18n.rs`，归 L-E）

### 1.1 B-55 / B-56（警示横幅「共 N 条」+ 复制三态）

| key | en | zh-CN |
| --- | --- | --- |
| `view.workbench.banner.count` | `{0} items` | 共 {0} 条 |
| `view.workbench.copy.diagnostics` | Copy diagnostics | 复制诊断信息 |
| `view.workbench.copy.warnings` | Copy warnings | 复制警示 |
| `view.workbench.copy.error` | Copy error | 复制错误信息 |

现状：这三条在 `web/preview.js` 的 `PV_TEXT` 与 `workbench.rs` 的 `copy_kind()` 里
双份维护（页面读不到 `i18n`，宿主按 tier 选载荷）。合并后由 `labels` 下发覆盖。

### 1.2 B-61（「与上次对比」两侧的名字）

| key | en | zh-CN |
| --- | --- | --- |
| `view.workbench.diff.previous` | previous render | 上次渲染 |
| `view.workbench.diff.current` | current render | 本次渲染 |
| `view.workbench.status.diff_vs_previous` | diff opened: previous render vs current render | 已打开对比：上次渲染 ↔ 本次渲染 |

现状：`workbench.rs` 的 `diff_previous_label()` / `diff_current_label()` 与
`open_diff_tab()` 里的内联句子（模块内文本，随 `is_chinese()` 双语）。

### 1.3 B-57（「含固定」作用域）

| key | en | zh-CN |
| --- | --- | --- |
| `view.workbench.conditions.fixed_scope` | incl. fixed | 含固定 |
| `view.workbench.conditions.fixed_tag` | fixed condition | 固定条件 |
| `view.workbench.conditions.fixed_note` | Fixed condition: it has no switch and always takes part at runtime; Select all / none leaves it alone unless "incl. fixed" is ticked | 固定条件：没有判断开关，运行时恒参与；「全选 / 全不选」不动它，勾选「含固定」后才一并处理 |

现状：`web/preview.js` 的 `PV_TEXT`（`fixedScope` / `fixedTag` / `fixedConditionNote`）。

### 1.4 B-41 / B-42（命名方案与参数历史）

| key | en | zh-CN |
| --- | --- | --- |
| `view.workbench.status.preset_saved` | scheme "{0}" saved | 已保存方案「{0}」 |
| `view.workbench.status.preset_applied` | scheme "{0}" applied | 已套用方案「{0}」 |
| `view.workbench.status.preset_renamed` | renamed to "{0}" | 已重命名为「{0}」 |
| `view.workbench.status.preset_deleted` | the scheme was deleted | 已删除方案 |
| `view.workbench.status.preset_name_required` | a scheme needs a name | 方案名不能为空 |
| `view.workbench.status.preset_no_values` | there are no parameter values to save | 当前没有参数值可保存 |
| `view.workbench.status.preset_full` | the scheme list is full ({0}); delete one first | 命名方案已到上限（{0} 个），请先删除一个 |
| `view.workbench.status.preset_too_large` | the scheme is too large (over {0} bytes) and was not saved | 方案太大（超过 {0} 字节），未保存 |
| `view.workbench.status.preset_storage_refused` | the scheme was not saved: the plugin storage refused the write | 命名方案未能保存：插件的 storage 拒绝了这次写入 |
| `view.workbench.status.preset_missing` | no such scheme (it may have been deleted) | 方案不存在（可能已被删除） |
| `view.workbench.status.preset_duplicate` | a scheme named "{0}" already exists | 已有同名方案「{0}」 |
| `view.workbench.status.preset_no_rows` | this render has no parameter rows to fill | 当前预览没有参数行可套用 |
| `view.workbench.status.preset_no_method` | this render names no method to bind to (open it from a file or a table first) | 当前预览没有可绑定的方法（请从文件或数据表渲染后再绑定） |
| `view.workbench.status.preset_bound` | bound to this statement | 已绑定到当前方法 |
| `view.workbench.status.preset_unbound` | the binding was cleared | 已取消绑定 |

现状：`workbench.rs` 的 `preset_text(zh, en)` 模块内文本（见 §2.3）。

### 1.5 B-43 / B-44（多值对话框与批量 INSERT 列勾选）

| key | en | zh-CN |
| --- | --- | --- |
| `view.workbench.multi.paste` | Paste multiple values | 粘贴多个值 |
| `view.workbench.multi.edit` | Edit multiple values | 编辑多个值 |
| `view.workbench.multi.hint` | One value per line, or comma separated; a whole IN ('a','b') loses its wrapper | 一行一个值，或用逗号分隔；整段 IN ('a','b') 会自动剥掉外壳 |
| `view.workbench.multi.dedup` | De-duplicate | 去重 |
| `view.workbench.multi.count` | {0} items | 已识别 {0} 项 |
| `view.workbench.status.not_batch_insert` | this statement is not a batch INSERT with a column list | 当前语句不是可勾选列的批量 INSERT |
| `view.workbench.status.batch_keep_one` | keep at least one column | 批量 INSERT 至少保留一列 |

现状：`web/preview.js` 的 `PV_TEXT`（`multiOpen` / `multiTitlePaste` / `multiTitleEdit` /
`multiHint` / `multiDedup` / `multiCount` / `batchTitle` / `batchNote` / `batchEmpty`）与
`workbench.rs` 里 `apply_batch_columns_state()` 的两条 `preset_text(...)` 模块内文本。

### 1.6 B-45（分享四档格式 + 诊断信息）

| key | en | zh-CN |
| --- | --- | --- |
| `view.workbench.share.title` | Share | 分享 |
| `view.workbench.share.markdown` | Markdown code block | Markdown 代码块 |
| `view.workbench.share.table` | Markdown table | Markdown 表格 |
| `view.workbench.share.sql` | Executable SQL (with parameters) | 可执行 SQL（含参数） |
| `view.workbench.share.html` | HTML (can be saved) | HTML（可落盘） |
| `view.workbench.share.diagnostics` | Attach diagnostics | 附诊断信息 |
| `view.workbench.share.diagnostics.note` | Adds the confidence, dialect, warnings and performance advice | 把置信度、方言、警示与性能建议一并附上 |

现状：`web/preview.js` 的 `PV_TEXT`（`shareTitle` / `shareFmt*` / `shareDiag*` / `shareCopy` /
`shareSave` / `shareClose` / `shareHint`）；四档格式文本里的小标题走 `workbench.rs` 的
`share_text_of(zh, en)`（模块内文本）。

### 1.7 B-60 / B-62 / D-23b（回滚弹框、计划页签、Query Console 入口）

| key | en | zh-CN |
| --- | --- | --- |
| `view.workbench.tab.plan` | Plan | 执行计划 |
| `view.workbench.plan.unavailable` | Plan unavailable | 计划不可用 |
| `view.workbench.plan.next_connect` | next: connect a data source (…) | 下一步：连接数据源（…） |
| `view.workbench.action.rollback` | Rollback SQL | 回滚 SQL |
| `view.workbench.rollback.note` | Builds the rollback plan from the primary key (read-only, nothing runs); needs an entity wrapper chain | 按主键生成回滚计划（只读，不执行）；需要实体 wrapper 链 |
| `view.workbench.status.rollback_planned` | rollback plan built (read-only: this plugin runs no SQL — copy it into a database console) | 已生成回滚计划（只读：本插件不执行 SQL，请复制到数据库控制台执行） |
| `view.workbench.status.rollback_no_table` | a rollback plan needs the table and its primary key: this render is not an entity wrapper chain, so none is built (no table is guessed) | 回滚计划需要表与主键信息：当前预览不来自实体 wrapper 链，无法生成（不猜表名） |
| `view.workbench.status.rollback_copied` | rollback plan copied (read-only: this plugin runs no SQL) | 已复制回滚计划（只读：本插件不执行 SQL） |
| `view.workbench.action.open_console` | Open in Query Console | 在 Query Console 打开 |
| `view.workbench.open_console.note` | Fills the current SQL into the IDE Query Console without running it (falls back to the clipboard when no data source is bound) | 把当前 SQL 预填进 IDE 的 Query Console，只预填、不执行（没有数据源绑定时改为复制到剪贴板） |
| `view.workbench.status.console_no_source` | this build holds no data source, so no Query Console can be opened here: the SQL is on the clipboard — paste it into a Query Console (you press Run; this plugin runs nothing) | 本构建没有数据源绑定，开不出 Query Console：已把当前 SQL 复制到剪贴板，请粘贴到 Query Console（预填后由你按 Run，本插件不执行） |

现状：`web/preview.js` 的 `PV_TEXT`（`tabPlan` / `planUnavailable` / `planNextConnect` /
`rollback*` / `openConsole*` / 改过的 `executeNote`）与 `workbench.rs` 里的
`preset_text(...)` 模块内文本。

**`docs/LIMITS.md` 建议补一条**（本车道不改该文件）：执行计划页签只会显示「计划不可用 +
下一步」，因为预览不持数据源；回滚弹框只出计划、不执行。

## 2 宿主改了什么

### 2.1 B-55 / B-56（已提交 2dc9b81）

| 文件 | 改动 |
| --- | --- |
| `src/views/workbench.rs` | `WorkbenchModel` 加 `warnings: Vec<String>`（在 `set_model_with_base` 里由 `warning_lines()` 从 `reason` 派生，单一来源）；`copy_kind(&self, dialect)` 三态（`diagnostics` / `warnings` / `error` / `none`）；op `preview-copy-error` 按 tier 选载荷。 |
| `web/preview.js` | 横幅按「共 N 条 + 首条摘要 + `title` 全文」渲染；复制按钮文案与可见性由 `model.copyKind` 决定（只有性能建议时也可见）。 |
| `web/preview.css` | 横幅计数与首条摘要的排版。 |

### 2.2 B-53 / B-57 / B-61（已提交 8ab07f3）

| 文件 | 改动 |
| --- | --- |
| `src/views/workbench.rs` | `ConditionView` 加 `fixed: bool`（原版 `ConditionToggle.fixed = flagSource == null`；wrapper 叶子无布尔前缀即固定，mapper 的 `<if>`/`<when>` 与分组行永不固定）；`PreviewStore` 加 `previous_sql`（上次渲染的 SQL），`set_model_with_base` 在 SQL 变了时推进、`rebind_params` 不动它、`clear()` 清空；「与上次对比」左右改为上次 / 本次，首次渲染回落到 raw vs sql。 |
| `web/preview.js` | `#pvTabBody[data-pvpane]` 标出当前页签；条件标题行加「含固定」作用域复选（页面内存态、不落盘，与原版 `PreviewUiState` 同）；`setAllConditions` 与批量按钮的文案跳过固定条件；固定行加 `data-cond-fixed` 与提示。 |
| `web/preview.css` | SQL 页签 `pre-wrap` + `overflow-wrap: anywhere` + `min-width: 0`（原文 / 列信息仍 `pre`）；「含固定」与固定行标记的样式。 |

### 2.3 B-41 / B-42（本节点）

| 文件 | 改动 |
| --- | --- |
| `src/views/workbench.rs` | 新增 `ParamPreset { id, name, values, method_key }`；storage 键 `preview.presets.v1`（整份方案一个键）与 `preview.param_history.v1`（参数名 → 最近 8 个值）；进程内 `ParamMemo` 缓存（第一次用时读一次 storage，状态推送只读内存——`storage::get` 实测 300–400 ms）；`preset_method_key()` = `文件路径#语句 id`，wrapper 链用 `wrapper:表名`，两者都没有则为空（不绑定，不猜）；5 个 op 见 §3；`rebind_params` 记历史、`handle_preview_message_with` 在非 `params` 的 op 头部落盘；`preview_tab()` 多下发 `presets: {items, methodKey, history, max}`。 |
| `web/preview.js` | 预设折叠块改为可用：`#pvPresetSelect`（选中即套用）、`#pvPresetName` + `#pvPresetSave`、`#pvPresetManage`（重命名）、`#pvPresetDelete`、`#pvPresetBind`（绑定到当前方法）；`applyPresets()` / `autoApplyPreset()`（方法键变了且有方案绑到它就套用一次）；每个参数框挂 `<datalist>`（`applyParamHistory()`），值是宿主下发的历史。 |
| `web/preview.css` | `.pv-preset-bind` 一行（对齐上面的行）。 |

### 2.4 B-43 / B-44（本节点）

| 文件 | 改动 |
| --- | --- |
| `src/views/workbench.rs` | 批量 INSERT 形状识别 `batch_insert_shape()`（`insert into t (a, b) values (…), (…)`，引号感知的括号 / 逗号扫描；元组与列名表对不上就不认，页面也就不画勾选框）；`apply_batch_columns()` 按勾选重建语句（列名表 + 每条 VALUES 一起去掉未勾选的列）；`PreviewStore` 加 `batch_columns` / `batch_row_count` / `batch_kept` / `batch_original`（整张列名表与「未勾选前」的原文，所以取消勾选的列能再勾回来）；op `preview-batch-columns`；`rebind_params` 在重绑后重新套用勾选；`preview_tab()` 的 `model.batchInsert` 下发 `{columns, kept, rows}`。 |
| `web/preview.js` | 值框尾加列表图标（`.pv-param-multi`）→ 页内浮层多值对话框（`#pvMulti*`）：初值取该框当前文本（**不读系统剪贴板**）、引号感知拆分、`IN (…)` 外壳剥离、去空、可去重、底部实时回显「已识别 N 项」、确认后按 `, ` 单行形态回填并走同一个防抖重绑；批量 INSERT 的列勾选（`#pvBatchCols`）在参数行上方。 |
| `web/preview.css` | `.pv-multi*`（浮层对话框）、`.pv-param-multi`（列表图标）、`.pv-batch*`（列勾选）。 |

**改写 SQL 的口径**：取消勾选一列会**改写预览里的 SQL**（列名表与每条 VALUES 一起去掉），
这是原版的行为，不是纯展示开关。改写由宿主按解析出的形状重建，VALUES 段的空白会被规范化；
预览、复制、导出拿到的都是这同一份文本。形状认不出来时**不改写**（不猜）。

### 2.5 B-45（本节点）

| 文件 | 改动 |
| --- | --- |
| `src/views/workbench.rs` | `WorkbenchModel::share_text(format, diagnostics)` 四档（`markdown` / `table` / `sql` / `html`，对齐原版 `share/format/*` 四个 formatter）+ `share_params_line()` / `share_meta_parts()` / `share_escape_table()` / `share_escape_html()`；`PreviewStore.share_preview` 存最近一次生成的文本（**随每次推送下发**，新渲染 / 清空即丢弃）；op `preview-share-format` / `preview-share-copy`（后者用生成的那份文本，没有就回落到默认 Markdown）。 |
| `web/preview.js` | 分享浮层（`#pvShareDlg`）：四档下拉 `#pvShareFormat` + 「附诊断信息」`#pvShareDiag` + 只读文本域 `#pvShareText` + 复制 / 保存为 HTML… / 关闭；`pvShare` 改为打开对话框（不再直接复制），`preview.share` 为空时复制回落到旧的 `preview-share` op（老宿主兜底）。 |
| `web/preview.css` | `.pv-share*` 一节。 |

**对 `docs/LIMITS.md` §14 的更新（请主控合并时改，本车道不改该文件）**：原第 14 条写「分享退化为
本地复制……不写文件」，现已不再准确 —— 分享是四档格式（Markdown 代码块 / Markdown 表格 / 可执行
SQL / HTML）加可选诊断信息；**仍然不联网**（没有对外 HTTP 客户端），复制走剪贴板，HTML 那档走
`window.openidea.saveFile` 由用户选路径落盘（平台的标准保存对话框，不需要 `fs.write:<path>`）。
建议改为：「分享不联网；四档格式由插件本地生成，复制走剪贴板，HTML 可另存为文件」。

### 2.6 B-60 / B-62 / D-23b（本节点）

| 文件 | 改动 |
| --- | --- |
| `src/views/workbench.rs` | `PlanView` / `PlanNodeView` + `plan_view_of(&ExplainPlan)`（把 L-D 填的 `ExplainPlan.tree` 转成页面画的树；树空 = 不可用）+ `plan_unavailable(sql)`（复用 `explain_status` 的三档判定）；op `preview-rollback-plan`（走 `core::gen::rollback_plan`，表描述取 wrapper 链的实体投影——列 + 主键；非 wrapper 渲染拒绝并说明）+ `preview-rollback-copy`；op `preview-open-console`（D-23b 面板侧，见 §4 的跨车道说明）；`explain_state` 现在同时下发 `plan`；`explain_status` 在「引擎可用但没有连接」档末尾加「下一步：连接数据源」轻提示；`PreviewStore` 加 `plan` / `rollback`（新渲染 / 清空即丢弃）。 |
| `web/preview.js` | 结果页签加第 4 个「执行计划」（只在宿主推下 `plan` 时出现；有树画缩进树，无树显示「计划不可用 + messageKey + 下一步」）；「更多」加 `#pvRollback`（回滚计划弹框）与 `#pvOpenConsole`；回滚弹框 `#pvRollbackDlg`（只读文本域 + 复制 + 关闭）；「执行 SQL」的两处提示改为指向 Query Console 入口。 |
| `web/preview.css` | `.pv-rollback*` 一节。 |

## 3 新 op（并入 op 全表）

| # | op | 入参 | 出参（`tabs.preview` 内） | 触发点 | Rust 分支 |
| --- | --- | --- | --- | --- | --- |
| 1 | `preview-preset-save` | `name: string`、`values: string[]`、`bind?: bool` | `presets.items` 多/改一项；`status` 说明结果 | 折叠块「保存当前值」 | `"preset-save"` |
| 2 | `preview-preset-apply` | `id: string` | `model.params` / `model.sql` 换成方案里的值（同 `preview-params`） | 下拉选中 / 绑定自动带出 | `"preset-apply"` |
| 3 | `preview-preset-rename` | `id: string`、`name: string` | `presets.items` 的名字；同名拒绝 | 「重命名」 | `"preset-rename"` |
| 4 | `preview-preset-delete` | `id: string` | `presets.items` 少一项 | 「删除」 | `"preset-delete"` |
| 5 | `preview-preset-bind` | `id: string`、`bind: bool` | `presets.items[i].method_key`；无方法键时拒绝并写 `status` | 「绑定到当前方法」 | `"preset-bind"` |
| 6 | `preview-share-format` | `format: markdown\|table\|sql\|html`、`diagnostics?: bool` | `share: {format, diagnostics, text}` 随推送下发；无 SQL 时只写 `status` | 分享对话框的格式 / 诊断开关 | `"share-format"` |
| 7 | `preview-share-copy` | — | 把 `share.text` 放进剪贴板；没有生成过则回落到默认 Markdown | 「复制」 | `"share-copy"` |
| 8 | `preview-rollback-plan` | — | `rollback: {available, kind, table, statements, snapshotSql, beforeImage, notes, messageKey, message}` 随推送下发；缺表 / 主键信息时只写 `status` | 「更多」→「回滚 SQL」 | `"rollback-plan"` |
| 9 | `preview-rollback-copy` | — | 把回滚语句放进剪贴板；没有计划时只写 `status` | 回滚弹框的「复制回滚 SQL」 | `"rollback-copy"` |
| 10 | `preview-open-console` | —（D-23b 合并后带 `sourceId` / `schema` / `table`） | 现在：把当前 SQL 放进剪贴板并在 `status` 说明下一步；模型不动 | 「更多」→「在 Query Console 打开」 | `"open-console"` |
| 11 | `preview-batch-columns` | `columns: string[]`（勾选的列名） | `model.sql` 换成按勾选重建的语句、`model.batchInsert.kept` 跟随；空选择 / 非批量 INSERT 时只写 `status` | 批量 INSERT 的列勾选框 | `"batch-columns"` |

**没有新增 settings 键**（故 `settings/*.json` 无需改动）。

### 3.1 配额与条数（自定，理由）

N11：storage **64 MiB / 插件**，与本仓的 SQL 历史快照（≤10 文件 × 512 KB）共用。

- 方案最多 **20 个**，单个方案编码后 ≤ **8 KB** ⇒ 上限约 160 KB（占 64 MiB 的 0.25 %）。
- 每个参数名留最近 **8** 个值，最多记 **100** 个参数名，整份历史 ≤ **64 KB**。
- 满了**不静默**：到上限 / 单个超限 / `storage::set` 被拒，三种都在状态行说出来。

### 3.2 「绑定到方法」的键

原版绑 `namespace + id`（或文件 + 行）。本平台的渲染只在「从文件来」时才带路径
（`render_input` 把语句 id 写进 `source`，`load_file_state` 再用路径覆盖），所以键是
`<文件路径>#<语句 id>`；wrapper 链没有文件，用 `wrapper:<实体表名>`；内联 SQL 与日志行
两者都没有 ⇒ 键为空 ⇒ 不绑定（只能手动套用），**不猜**。

### 3.3 落盘时机

参数框每次击键都发 `preview-params`（150 ms 防抖），一次 `storage::set` 是 300–400 ms，
所以编辑只把历史标脏，**下一个非 `params` 的 op** 才写一次（`flush_param_history()`）。
`preview-clear` 等 op 天然触发；只改参数然后立刻关掉 IDE 会丢最后一次未落盘的历史。

## 4 跨车道依赖

- **L-E**：§1 的文案键要进 `src/i18n.rs` 的 `TABLE`（本车道不能改）。
- **L-B**：B-43 的集合字面量展开在 `src/analyze/wrapper.rs`（本车道只做面板的多值输入与回填）。
- **L-D**：B-62 的 `ExplainPlan.tree`（host 分支）与不可用分支的结构化原因；D-23b 的
  「在 Query Console 打开」命令 id 以 L-D 的 registration 为准。

  **D-23b 合并时本车道需要改的三行**（`src/views/workbench.rs` 的 `open_console_state`）：
  现在它只把 SQL 放进剪贴板并说明下一步 —— 因为平台开 Query Console 要一个数据源的
  `sourceId`（本构建不持有数据源，N19），而现有的 `open-query-console` 自己拼
  `SELECT * FROM <表>`、**不会**用预览的 SQL，拿它顶替就等于谎报「已预填」。L-D 的
  命令落地后，把 `open_console_state` 换成调用它（页面此时会带 `sourceId`），并把它
  的状态行换成「已预填、未执行」。

  **B-62 合并时**：把 `explain_state` 里的 `plan_unavailable(&sql)` 换成
  `plan_view_of(&plan)`（`plan` 来自 L-D 的 explain 结果），其余渲染与单测不用动。
