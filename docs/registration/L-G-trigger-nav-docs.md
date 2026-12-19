# L-G 注册申请：触发面 / 导航 / 命令入口 / 文档与语料

> 车道 `lane/L-G-trigger-nav-docs`（工作树 `.worktrees/lane-L-G-trigger-nav-docs`，基座 `639615e`）。
> 任务书：`.local/lanes/T-gap-alignment/L-G-trigger-nav-docs.md`；权威计划：
> `docs/开发计划/20261218-2307-T-对齐原版插件-功能缺口深度盘点-开发计划.md`（下称「计划」）。
> 本文件是车道里**唯一**登记注册类改动的地方——`plugin.toml` / `src/lib.rs` / `scripts/check-manifest-api.sh` /
> `README.md` / `market/**` / `src/i18n.rs` / `src/settings.rs` 车道都没碰，主控合并时按下面的片段应用。
> 状态标记：`[待应用]` 主控粘贴即可；`[跨车道]` 点名车道；`[待真机]` 需真机读数。

本文件随车道推进逐节追加；每节末尾的「对账测试」指向车道里已经写好、不依赖注册也能跑的守卫。

<!-- REGISTRATION:SECTIONS -->

## A 文档口径订正里不在本车道手里的条目（计划 §4.6.3 的 D 域 3 处 + F 域转出项）

车道已直接改掉的条目见报告；下面这些的宿主文件归主控 / L-E，**只登记，未改**。

### A1 `README.md`（D-01 ~ D-04，注册类单点）

| 计划编号 | 位置 | 现写 | 应为 |
| --- | --- | --- | --- |
| D-01 | `README.md:98` | 设置页「144 项」 | **143 项**（`settings/*.json` 逐文件 1+7+3+5+48+44+8+27 = 143；`src/settings.rs` `DEFINITIONS: [SettingDef; 143]`） |
| D-02 | `README.md:118` | 「本仓需要插件 API 1.19（`engines.openidea = "^1.19"`，即 OpenIDEA 0.1.56 或更新）」 | **`^1.24` / OpenIDEA 0.1.61 或更新**（`plugin.toml` `engines.openidea = "^1.24"`；`Cargo.toml` `tag = "v0.1.61"`） |
| D-03 | `README.md:166` | 「该修复已在 `v0.1.57-nightly.20261202.2` 到货…正式版待 `v0.1.57`」 | 已进 `v0.1.57` 正式版（2026-12-03）。依据：`docs/upstream/README.md` #6940 行已写「已进 `v0.1.57` 正式版（2026-12-03 05:59Z）」 |
| D-04 | `README.md` 权限表（`:137-141` 附近） | 只列到 `[capabilities.reasons]`（API 1.19） | 现清单 `[capabilities.reasons]` 共 **13 条**，含 1.21 以后的 `database.query`（高风险）与 `code.semantics`；见 `plugin.toml` 的 `[capabilities.reasons]` |

> `scripts/check-doc-tables.py`（本车道新增，见 §F）会把 `README.md` 的「设置页 N 项」与 API 线也钉住，
> 所以这四条**不订正它就一直红**——主控应用 A1 后它才转绿；在车道里它对 `README.md` 的两条断言是红的，
> 这是预期读数，不是守卫写错。

### A2 `market/PUBLISHING.md`（D-10 ~ D-13，`market/**` 禁改）

| 计划编号 | 位置 | 现写 | 应为 |
| --- | --- | --- | --- |
| D-10 | `market/PUBLISHING.md:12` | 「`openidea-plugin --help`（0.1.57）共 11 个子命令」 | CLI **0.1.61**；子命令数**未重数**（本仓没记 0.1.61 的 `--help` 读数，车道纪律禁跑 CLI）——主控跑一次 `openidea-plugin --help` 再填 |
| D-11 | `market/PUBLISHING.md:26` | 「CI 固定 CLI 0.1.57 + Rust 1.98.1」 | CLI **0.1.61**（Rust 1.98.1 与 `rust-toolchain.toml` 一致，不用改） |
| D-12 | `market/PUBLISHING.md:35` | 「API 线 `^1.20`（OpenIDEA 0.1.57+）…用到的 1.20 面：…」 | **`^1.24`（OpenIDEA 0.1.61+）**，且用到 1.21–1.24 的面：`run.output`、`code.semantics`、`database_execute_query`、`commands.hidden`、`ui.message`、`dialogs.modeless` |
| D-13 | `market/PUBLISHING.md:82` | 「0.1.57 仍没有 `revoke` 子命令」 | 需按 0.1.61 重核（同 D-10，车道没跑 CLI） |

### A3 自建索引的引擎下限过期（上架缺陷，`market/**` 禁改）

`market/index.json` 里本插件条目：

```text
songrenshuo.mybatis-sql-visualizer  2026.12.17  engine ^1.21
```

而 `plugin.toml` 已是 `engines.openidea = "^1.24"`。后果：0.1.58–0.1.60 的宿主据索引判「能装」，装上后
宿主 `needs_api(...)` 发现下限不够，**整包不激活**。处置：随下个版本重跑 `scripts/build-index.sh`（计划 §六-8 的
原话「自建索引随下个版本重跑」）。读数来源：车道内 `python -I` 解析 `market/index.json` 得到的 `engine` 字段。

### A4 `plugin.toml` / `Cargo.toml` 的注释（D-07 / D-08 / D-09）

| 计划编号 | 位置 | 现写 | 应为 |
| --- | --- | --- | --- |
| D-08 | `plugin.toml` `[capabilities.reasons]` 上方注释（原 `:236`） | 「校验是 `needs_api("capabilities.reasons", 19)`；`engines.openidea` 现为 `^1.21`（1.21 只在 0.1.58-nightly 里）」 | **`^1.24`**（`v0.1.61` 正式版） |
| D-07 | `plugin.toml` `change-notes` 里 2026.12.17 条目 | 「`engines.openidea` 仍是 ^1.21」 | 历史条目、描述的是当时状态，**可不改**；若改，加半句「（同文件 `engines.openidea` 现为 `^1.24`）」 |
| D-09 | `Cargo.toml` SDK 依赖上方注释（原 `:15`） | 「Pinned to the SDK shipped with openidea-plugin v0.1.58 (plugin API 1.21, …)」 | **v0.1.61 / plugin API 1.24**（`Cargo.lock` rev `2ecabf4a`） |
| — | `plugin.toml` `mapper-goto` / `mapper-preview` 注释（原 `:394,410`） | 「隐藏后 gutter 图标与 code-lens 动作照常可点」 | 全仓从未注册 `code-lenses`，删掉「与 code-lens 动作」（计划 §4.1.2 末尾的备注） |

### A5 `process:java` 的授权说明（计划 W6-4 / D-17，上架审核项）——`[待应用]`

现状两处把 `process:java` 说成「for Wrapper rendering」，而 Wrapper 渲染在 wasm 侧、不启任何进程；
该能力的真实用途只有两个：① 调用方自带 `connection` 时起引擎 jar 跑只读 EXPLAIN；② 派生 `java.agent`（捕获）。

`plugin.toml` 的 optional 能力注释（原 `:177-179`），建议替换为：

```toml
# process:java: starts the pinned engine jar (engine/ENGINE_VERSION) only for a
# read-only EXPLAIN whose caller supplies its own JDBC connection (the MCP
# `sqlv_explain` connection branch), and lets the Java capture agent attach.
# Wrapper rendering runs in the wasm and starts no process. Refusing it
# degrades EXPLAIN to a structured "unavailable" note and capture to the
# log-file path; every other feature still works.
```

`[capabilities.reasons]` 的 `"process:java"` 一行**已经**与真实行为一致（「…run a read-only EXPLAIN for a
statement you choose…rendering, checking and generation keep working without the engine」），不用改。
`docs/能力档.md` §3 的两行（Wrapper 链 / EXPLAIN）车道已直接订正。

> 计划原文建议改成「EXPLAIN（调用方自带连接）」。上面对齐现 `reasons` 文案的口径（不提 agent 是因为
> `java.agent` 有自己的派生能力条目），主控二选一即可，两处（注释 + reasons）要同口径。

### A6 跨车道的源码注释与登记项 `[跨车道]`

| 车道 | 位置 | 内容 |
| --- | --- | --- |
| L-A / L-C | `src/core/xml/script.rs:181` | 注释「the reference implementation reports "Unknown element" instead」已过期：原版 2026-12-12（D330）起同样先摘除再建树。建议改成「原版对非法位另给失败档警告（计划 C-57），本仓一律静默摘除」 |
| L-E | `src/settings.rs` | 见 §D1（G1 的 `PREVIOUSLY_UNNAMED` 差额）与 §D2（G4 死键） |
| L-D | `src/commands/explain.rs` | 见 §B3（光标处标识符回落） |
| L-B | `src/analyze/sources.rs` | 见 §G（A-32 Wrapper 锚点形态） |
| L-A | `src/core/xml/mod.rs` `find_statement` | 见 §E（`database_id` 参数） |

## B 触发面补齐（计划 §4.1 的 A-34 / A-35 / A-36 / D-24，波次 W3-1）

车道**没有**改 `plugin.toml`（禁改）。下面三段是可直接粘贴的 TOML，粘到
`plugin.toml` 的 `editor.context` 三条（现 `:593-613`）之后、`database.table.context` 之前。

### B1 `editor.context` 三条（A-36 SQL→Java / A-35 打开工作台 / A-34·D-24 表名三连）`[待应用]`

```toml
# A-36：SQL→Java 的编辑器右键项。命令与键位（Alt+Shift+J）早在 `plugin.toml:473-479`，
# 只是右键菜单里没有它 —— 原版把它挂在 `EditorPopupMenu`（`plugin.xml:662-669`）。
# 无 `when`：宿主对 `editor.context` 求 `when` 时不带 `resourceExtname`
# （见同文件 generate-crud 那条的注释），加了就会到处都看不见。
[[contributes.menus]]
menu = "editor.context"
command = "sql-to-java"
submenu = "SQL Visualizer"

# A-35：打开 SQL 预览工作台（原版 `OpenSqlPreview`，`plugin.xml:675-682` 挂在
# `ToolsMenu` + 两套 keymap）。项目视图右键里已有它，编辑器里原来点不到。
[[contributes.menus]]
menu = "editor.context"
command = "open-workbench"
submenu = "SQL Visualizer"

# A-34 / D-24：光标或选区处表名的三连（原版 `SelectedTableSqlTemplateActions`，
# `plugin.xml:707-726`：EXPLAIN / COUNT / 抽样 10 行）。
# `explain` 已存在（`src/commands/explain.rs`，ID = "explain"），它现在只吃**选区**；
# 光标处标识符的回落见 §B3（归 L-D）。后两条是 L-D 的 D-24 命令，id 以 L-D 的
# registration 为准 —— 若那边用了别的 id，改这两行的 `command` 即可
# （`tests/lg_editor_entries.rs` 的 `PENDING` 表要同步改，见 §B4）。
[[contributes.menus]]
menu = "editor.context"
command = "explain"
submenu = "SQL Visualizer"

[[contributes.menus]]
menu = "editor.context"
command = "console-count"
submenu = "SQL Visualizer"

[[contributes.menus]]
menu = "editor.context"
command = "console-sample"
submenu = "SQL Visualizer"
```

### B2 `open-workbench` 绑 `Alt+Shift+P`（A-35）`[待应用]`

原版 `OpenSqlPreview` 有 Windows/Linux 与 macOS 两套 keymap（`plugin.xml:675-682`）。
`[[contributes.keymaps]]` 的 `mac` 键存在（SDK `plugins/README.md:141`）。粘到
`plugin.toml:479` 的 `sql-to-java` 键位块之后：

```toml
# A-35：原版 `OpenSqlPreview` 的键位（Windows/Linux `Alt+Shift+P`，macOS 同键位）。
[[contributes.keymaps]]
command = "open-workbench"
key = "Alt+Shift+P"
mac = "Alt+Shift+P"
```

> 原版 mac 侧写的是 `alt shift P`（同一组合），所以 `mac` 与 `key` 同值；写出来是为了
> 明示两平台都有键位，不是为了换键。

### B3 `explain` 的光标处标识符回落（A-34）`[跨车道·L-D]`

`src/commands/explain.rs` 归 L-D，车道只读、没改。需求：**无选区时取光标所在词**做表名，
即 `explain.rs:241-261` 的选区解析后面加一条回落 —— 取 `editor.selections()[0]` 的空选区
起点，向前后各扩到标识符边界（`[A-Za-z0-9_$.]`），非空则用它。三条菜单项（§B1）在无选区
时就会走这条回落。

### B4 对账测试

`tests/lg_editor_entries.rs`：把本文件（`docs/registration/L-G-trigger-nav-docs.md`）里
**全部 ` ```toml ` 代码块**当清单读，抽出每个 `command = "…"`，然后对账：

* 不在 `PENDING` 表里的 id，必须在 `src/commands/*.rs` 里有 `pub const ID = "<id>"`，
  且在 `src/commands/mod.rs` 里 `pub mod` 过；
* `PENDING` 表里的 id（别的车道的 D-24 两条）必须**还没**实现 —— 一旦实现，测试变红，
  提醒合并的人把它从 `PENDING` 挪走并核对 id 拼写。

同一份清单还断言 `[[contributes.menus]]` 的每一条都有 `menu` 和 `command` 两个键、
`[[contributes.keymaps]]` 的每一条都有 `command` 和 `key`，免得片段本身写坏。

## C provider kind 与 Live Template（A-30 / A-12 / A-13，波次 W3-2 / W3-3）

实现都在车道里写好了（`src/providers/completion.rs`、`src/providers/folding.rs`），
差的是两行 `kinds` 声明和一份片段文件。**`plugin.toml` 与 `src/lib.rs` 车道没碰。**

### C1 `completion` kind（A-30）`[待应用]`

粘到 `plugin.toml` 的 `[[contributes.providers]]` 那一段（现 `:865-903`）之后：

```toml
# Completion inside mapper XML (A-30): `#{}`/`${}` parameter names, SQL keywords
# and the entity columns a statement's resultType/parameterType names. Declared
# for `xml` only — completion inside a Java `@Select("…")` string would need a
# second declaration and a Java candidate set (plan A-30 lists it; this lane did
# not do it).
[[contributes.providers]]
kinds = ["completion"]
languages = ["xml"]
```

`src/lib.rs` 不用动：`register_plugin!` 的 `providers` 那一项已经在了，而
`Providers` 是**一个** trait、`crate::Main` 的实现在 `src/providers/nav.rs`
（`completion` 是新增的 trait 方法，与 `definition` 并列）。用 `completion_list`
（API 1.16）换 `completion` 也不必——本次返回的是完整列表（`incomplete = false`）。

`scripts/check-manifest-api.sh` 的映射表**不用加行**：`contributes.providers` 早在
1.15 就有，`kinds` 里的值不是该脚本判的键（该脚本只看 section 键）。

### C2 `folding` kind（A-12）`[待应用]` + 平台缺口

```toml
# Fold regions for the statement tags of a mapper XML (A-12).
[[contributes.providers]]
kinds = ["folding"]
languages = ["xml"]
```

实现在 `src/providers/folding.rs`，挂 `impl LanguageFeatures for crate::Main`
（`src/providers/gutter.rs` 里那一个，`folding` 是新增的 trait 方法）。

**原版的 `select#id` 占位文本这一版做不到**，这是平台面而不是实现偷懒：
`openidea_plugin::language_features::FoldRange` 只有 `start_line` / `end_line` /
`kind` 三个字段（WIT 侧 `wit/language-features.wit:56` 的 `record fold-range`
同形），`kind` 是封闭词表（`region` / `comment` / `imports`，未知一律当 region），
**没有 placeholder 字段**。原版能写 `select#findById` 是因为 IntelliJ 的
`FoldingDescriptor` 带 `placeholderText`。所以本车道交付的是「折叠区本身」，
占位文本列为平台缺口（计划 A-12 的验收要改口径，或等宿主加字段）。

### C3 Live Template `cd` / `co`（A-13）`[待应用]`

```toml
# A-13: `cd` (CDATA wrapper) and `co` (foreach skeleton) for mapper XML. The
# reference keeps them in a MyBatis-only template context
# (`templates/mybatis-sql.xml:8-27`); the SDK has no template context, so they
# apply to the whole `xml` language — accepted trade-off, see
# docs/registration/L-G-trigger-nav-docs.md §C3.
[[contributes.snippets]]
language = "xml"
path = "snippets/mapper-xml.json"
```

片段文件已在车道里：`snippets/mapper-xml.json`（包内路径，与 `agent/`、`icons/`
同级）。两条：

| prefix | body | 对应原版 |
| --- | --- | --- |
| `cd` | `<![CDATA[$1]]>$0` | `templates/mybatis-sql.xml:12` 的 `&lt;![CDATA[$SELECTION$]]&gt;$END$` |
| `co` | `<foreach collection="${1:collection}" item="item" open="(" separator="," close=")">` / `    #{item}` / `</foreach>$0` | 同文件 `:20-21` |

**已知取舍（计划 A-13 行）**：SDK 的 `[[contributes.snippets]]` 只按 `language`
生效，没有「只在 mapper 语句内」的作用域，所以 `cd` / `co` 在**任何** XML 文件里
都会出现在补全列表里（`pom.xml` 里也能打出来）。接受这个代价，换来的是两条
最常用的骨架；`$SELECTION$`（用选区内容替换）SDK 没有，`cd` 因此是空占位而不是
包裹选区。

### C4 对账测试

`tests/lg_provider_kinds.rs`：读本文件 §C 的 TOML 块，对账

* 每个 `[[contributes.providers]]` 的 `kinds` 值都在 SDK 的 provider kind 词表里
  （`completion` / `folding` / `definition` / `gutter-actions` / … 见
  `plugins/README.md:2016`），且**实现侧**在 `src/` 里有对应的 trait 方法名；
* `[[contributes.snippets]]` 的 `path` 在包里真的存在，JSON 能解析，每个条目的
  `prefix` 与 `body` 都是字符串或字符串数组，且 `body` 里的占位符是 SDK 认的形态
  （`$1` / `${1:…}` / `$0`）。

## D 守卫差集（计划 W6-2 的 G1 / G4 / G6）

三条守卫都在车道里，各自能红（反向验证见提交说明）。**清理本体都归别的车道**，
下面把差额与要动的文件点名。

### D1 G1：设置键的读取点差额 `[跨车道·L-E]`

守卫：`tests/settings_reality.rs`（两条测试）。

读数（2026-12-19，本车道工作树）：

```text
G1: 143 settings, 58 with no read site, ledger 80 entries,
    2 unread-and-unlisted (["dialect.mode", "about.buildNumber"]),
    24 ledger entries that are read after all
```

要 L-E 在 `src/settings.rs` 做两件事：

1. **`PREVIOUSLY_UNNAMED` 加两条**：`dialect.mode`、`about.buildNumber` —— 这两个键
   在非测试 `src/` 里没有任何字面量读取点，也不在台账里（就是计划 N-4 说的「零读取」
   还漏登记的）。或者给它们接上读取点（`dialect.mode` 大概该被方言选择读）。
2. **`PREVIOUSLY_UNNAMED` 减 24 条**（台账过期）：`diagnostics.dialectQuotes`、
   `diagnostics.unknownColumn`、`engine.autoDownload`、`engine.downloadUrl`、
   `injections.language`、`inlay.insertColumns`、`log.autoCaptureOnStart`、
   `log.autoSaveEnabled`、`log.autoSaveFileNamePattern`、`log.autoSaveMaxFiles`、
   `log.dataSourceBadgeDetail`、`log.enhancedCapture`、`log.hibernateParamPrefix`、
   `log.hibernateSqlPrefix`、`log.ignoreParamsInDedupe`、`log.nPlusOneThreshold`、
   `log.refreshIntervalMs`、`log.shardingSphereEnabled`、`log.timestampOffsetMinutes`、
   `nav.localMarkers`、`nav.showLineMarkers`、`ui.gutter.annotation`、
   `ui.gutter.mapperXml`、`ui.gutter.wrapperChain`。这些键今天**有人读**，留在
   「零读取」台账里会让人误判覆盖面。

守卫侧现在把这两个键钉在 `UNREAD_UNLISTED` 常量里（`tests/settings_reality.rs:39`），
**只许变小**：L-E 给它们接上读取点后，本测试会红并要求把它从常量里删掉。L-E 把
它们加进台账后，本车道也可以把常量清空——两个方向都不会静默。

### D2 G4：`src/i18n.rs` 的死键 `[跨车道·L-E]`

守卫：`tests/i18n_dead_keys.rs`。

读数（2026-12-19）：`TABLE` **795 键 / 29 个死键**（上限钉在 `MAX_DEAD_KEYS = 29`，
只许变小）。死键清单（节选，完整清单见 `cargo test --test i18n_dead_keys -- --nocapture`）：
`capture.agent.config_watchdog`、`view.logs.column.*`（5 条）、`view.logs.category.*`（5 条）、
`view.logs.collapse`、`view.logs.badge.n_plus_one`、`the index is not used, do this`（一条
明显的调试残留文案）等。清理归 `src/i18n.rs`（L-E）。

`docs/SDK-REF.md` 自陈的「282 键 212 死」是 12 月初的读数，**现在是 795 键 29 死**
（12 条车道补了键与读取点），若主控要同步那份文档，请用这两个数。

### D3 G6：`scripts/check-doc-tables.py` `[待应用]`

新增脚本 + `scripts/check-doc-tables.test.sh`（都只读，退出码 0/1/2 稳定）。
校验三处：

1. `docs/能力档.md` §3 每个 `src/…/` 旁边的「N 文件 / N 行 / N 个 `.rs` / N 个 JSON」
   ——车道已把 §3 的 6 处过期读数订正（见提交 `docs(订正): 能力档 §3 的文件数/行数`）；
2. `README.md` 的「设置页 N 项」↔ `src/settings.rs` 的 `DEFINITIONS` 条数与
   `settings/*.json` 的 key 数（现 **144 vs 143**）；
3. `README.md` 的 API 线 ↔ `plugin.toml` 的 `engines.openidea`（现 **1.19 vs ^1.24**）。

**第 2、3 条在车道里是红的**，因为要改的是 `README.md`（D-01 / D-02，禁改文件）——
主控应用 §A1 之后转绿。`bash scripts/check-doc-tables.test.sh` 因此把「仓库跑一次」
的期望写成 `0 或 1`（**2 不算过**），合并后可以收紧成 `0`。

> 合并注意：§3 的文件数/行数会随其它车道合并再次漂移（本车道加完 `completion.rs` /
> `folding.rs` 后 `src/providers/` 已是 14 文件 7,819 行）。脚本每次都会打印
> 「文档说 X / 实际 Y」，合并点跑一次、按读数改文档即可。

### D4 新的 messageKey `preview.pick.title` `[跨车道·L-E]`

A-03 的选择框标题现在借用现成的 `view.workbench.statement`（"Statement / 目标语句"）。
更准确的键是 `preview.pick.title`（"Pick the statement to preview" / "选择要预览的语句"），
但 `src/i18n.rs` 是 L-E 的地盘，车道没有加。要加的话在 `src/i18n.rs` 的 `TABLE` 里加一行，
并把 `src/commands/preview_sql.rs` 的 `pick_annotation` 里那行 `crate::i18n::t("view.workbench.statement")`
换掉。

## E A-31 / C-54：`find_statement` 的 `database_id` 参数 `[跨车道·L-A]`

A-03 在命令侧做完了「按光标定位语句 + 多候选 `host::pick`」，但**方言变体的分发**
要 `find_statement` 收一个 `database_id: Option<&str>`（A-31 / C-54，L-A 正在做）。
本车道在 `src/commands/preview_sql.rs` 的调用点预留了一处注释（`statement_id_at`
之后那条路由：`Input::Mapper { statement: Some(id) }`），合并后把 `databaseId` 传下去
即可，签名以 L-A 的 registration 为准。

## F A-38：平台没有 `references` provider kind（只读核实，未实施）

计划 A-38 判「部分」，要求先读 SDK README 确认平台是否提供 `references` 这类
provider。核实结果：**没有**。

- `plugins/README.md:2016` 的 provider kinds 列表与该节的大表里，可声明的 kind 是
  `definition` / `line-markers` / `completion` / `inline-completion` / `code-actions` /
  `semantic-tokens` / `hover` / `inlay-hints` / `diagnostics` / `folding` / `colors` /
  `document-links` / `code-lenses` / `selection-ranges` / `document-symbols` /
  `implementation` / `type-definition` / `gutter-actions` / `hover-actions` / `rename` /
  `injections`——**没有 `references`**；
- 平台侧能拿到「引用」的只有两条路：① `Project::lsp_references`（`plugins/README.md:380`，
  API 1.21、`code.semantics` 能力、问宿主的语言服务器）；② `documentIndexers` 发边
  （本仓已在发语句/方法级关联，`src/indexer/mod.rs`）。

结论：维持现状（`definition` 跳转 + 索引图），**不新增 kind**；Find Usages 仍由宿主
的语言服务器回答。若将来宿主加 `references` kind，`tests/lg_provider_kinds.rs` 的
`SDK_KINDS` 表要同步加一行。

## G A-32：Wrapper 锚点形态 `[跨车道·L-B]`

计划 A-32 的可做部分在 `src/analyze/sources.rs`（L-B 的地盘），本车道没有实施。
需求原样转达：`chain_token_at` 的 token 表（现只有 `new …Wrapper` / `Wrappers.` /
四个类型声明）缺三类锚点——Service 层写法（`service.lambdaQuery()`）、批量写法
（`updateBatchById` 族）、空 Wrapper 写法（`mapper.delete(null)` / `service.remove(null)`
/ `update(entity, null)`）。这三类整行不亮图标，而 Service 层写法是 MyBatis-Plus 最常见
的用法。L-B 的任务书里已有 C-48 的 `CHAIN_TOKENS`，若未覆盖这三类，主控合并后另派。

<!-- REGISTRATION:APPEND -->
