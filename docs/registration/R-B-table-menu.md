# R-B 注册申请（D-31 退路：`console-explain-table` / `console-count-table`）

> 车道：`lane/R-B-table-menu`，工作树 `.worktrees/lane-R-B-table-menu`，基座 `464a5b6`。
> 本车道**未动** `plugin.toml`、`src/lib.rs`、`Cargo.toml`、`locales/*.json`、
> `tests/api124_hidden_commands.rs`、`src/i18n.rs`（**无需新文案键**，见 §5）。
> 需要的注册改动全部写在这里，由主控在合并点统一应用。

## 0 状态一览

| 任务 | 状态 | 说明 |
| --- | --- | --- |
| 两个新命令 `console-explain-table` / `console-count-table` | **可合** | `src/commands/console_table.rs`（新文件），`run_explain` / `run_count` |
| 复用 `open-query-console` 的解析 / 预填 / Output 形状 | **已完成** | `open_query_console::open_with_kind(ctx, arg, command, kind)`（最小改，见 §3） |
| 不是 hidden，进 `USER_COMMANDS` | **待主控** | §1 / §4.4 |
| `[[contributes.menus]]` 两条（`database.table.context`，无 `when`） | **待主控** | §4.2 |
| `src/lib.rs` dispatch 两行 | **待主控** | §4.3 |
| locales 命令标题（en / zh-CN） | **待主控** | §4.5 |
| `src/i18n.rs` | **不需要** | 两个命令的错误文案复用既有 `db.schema.console-unavailable`（§5） |

---

## 1 为什么是两个命令（D-31 退路）

第一轮 L-D 已把 `ConsoleKind { Select, Explain, Count }` 与
`Selection::console_plan_with(kind)` 落在 `src/commands/db_menu.rs`，并且
`open-query-console` 会从**同一份宿主选择 JSON 的顶层 `kind` 字段**读它
（`db_menu::parse_console_kind`）。

缺的不是能力，是**把那个字段塞进去的办法**：`[[contributes.menus]]` 只有
`menu` / `command`（/ `submenu`），没有 `args`，菜单项无法给宿主生成的选择 JSON 追加字段。
所以走任务书定的退路：两个命令，各自把 kind 固定死，菜单项只是把它们绑到表节点菜单上。

两个命令是薄壳（`src/commands/console_table.rs` 里只有两行函数体），
解析、语句生成、宿主调用、Output 文案全走
`open_query_console::open_with_kind`，不存在第二份「只预填不执行」的实现。

行为与 `open-query-console` 完全一致，只在两处不同：

- 语句：`EXPLAIN SELECT * FROM t` / `SELECT COUNT(*) FROM t`（列选择时是
  `EXPLAIN SELECT c FROM t` / `SELECT COUNT(c) FROM t`，由 `db_menu` 既有实现决定）；
- Output 首行前缀：`-- console-explain-table: …` / `-- console-count-table: …`。

---

## 2 本车道改动文件（已在分支上）

- `src/commands/console_table.rs`（新，含 7 个单测）
- `src/commands/mod.rs`：`pub mod console_table;`（带 `#[allow(dead_code)]` + 注释，同
  `capture_pause` / `mcp_audit` 的既有写法；合入 `lib.rs` 后可去掉 `#[allow]`）
- `src/commands/open_query_console.rs`：抽出 `open_with_kind`（§3），`run` 改为调用它
- `docs/registration/R-B-table-menu.md`（本文件）

`src/i18n.rs` **未改**（§5）。

---

## 3 `open_query_console.rs` 的最小改（请主控复核）

原来的 `pub fn run(ctx, arg)` 现在只是：

```rust
pub fn run(ctx: &Invocation, arg: Option<&str>) -> Result<Option<String>, Error> {
    let kind = db_menu::parse_console_kind(ctx, arg).unwrap_or_default();
    open_with_kind(ctx, arg, ID, kind)
}
```

新增（`pub(crate)`）：

```rust
pub(crate) fn open_with_kind(
    ctx: &Invocation,
    arg: Option<&str>,
    command: &str,
    kind: db_menu::ConsoleKind,
) -> Result<Option<String>, Error>
```

- `command` 只影响 Output 首行前缀（`-- {command}: {label}{detail}`）；
- `unavailable(...)`（错误文案 / `db.schema.console-unavailable` / 权限页按钮）原样复用；
- 既有 `open-query-console` 的行为**未变**：`kind` 缺省或写错仍是 `SELECT *`，
  三个 `ConsoleKind` 的产物与第一轮 L-D 的单测逐条相同（`cargo test --lib commands` 全绿，见 §6）。

`parse_console_kind` 的签名没动（仍在 `db_menu.rs`，本车道不许改）；它从不返回 `Err`，
所以这里用 `unwrap_or_default()`。

---

## 4 待主控应用的注册项

### 4.1 `plugin.toml` — `[[contributes.commands]]` 两条（**不 hidden**）

用户在 Find Action 也能找到、也能敲出来跑，所以 `hidden` 一律不写。参数与
`open-query-console` 是同一份宿主选择 JSON（`{"tables":[…]}`）。

```toml
# D-31：表节点右键的两个固定 kind 命令。`open-query-console` 已经能从选择 JSON 的顶层
# `kind` 读 explain / count，但 `[[contributes.menus]]` 没有 `args`，菜单项塞不进那个字段，
# 所以退成两个命令各固定一种 kind（`src/commands/console_table.rs`）。
# 不 hidden：用户在 Find Action 里也能找到它们。
[[contributes.commands]]
id = "console-explain-table"
title = "EXPLAIN This Table"
category = "MyBatis SQL Visualizer"

[[contributes.commands]]
id = "console-count-table"
title = "Count Rows in This Table"
category = "MyBatis SQL Visualizer"
```

> 标题里的 `This Table` 是为了在 Find Action 的列表里与现有的 `Explain SQL (read-only)`
> 区分开：后者是对编辑器里选中的 SQL 做 EXPLAIN（真的执行），这两个只是**预填**。

### 4.2 `plugin.toml` — `[[contributes.menus]]` 两条

`database.table.context` 只在表 / 视图 / 物化视图节点上出现，所以**不需要 `when`**
（与同菜单其余条目一致）。现有菜单条目都没有 `title` / `title.zh-CN`（菜单文案取命令标题），
按现有写法对齐：

```toml
# D-31：同一个表节点菜单上的第三条 / 第四条（`describe-table` / `generate-crud-files` /
# `open-query-console` / `view-table-data` 之后）。两者都只把语句**预填**进 Query Console，
# 不执行；用户自己按 Run。
[[contributes.menus]]
menu = "database.table.context"
command = "console-explain-table"

[[contributes.menus]]
menu = "database.table.context"
command = "console-count-table"
```

> 只挂表节点菜单。源 / schema / 列三种菜单不挂：前两者没有表，无从 EXPLAIN 或计数；
> 列节点请走既有的 `open-query-console`（手动敲命令时两个新命令仍接受 `{"columns":[…]}`）。

### 4.3 `src/lib.rs` — dispatch 两行

与相邻命令同一处（`commands::open_query_console::ID => …` 之后）：

```rust
commands::console_table::ID_EXPLAIN => commands::console_table::run_explain(ctx, arg),
commands::console_table::ID_COUNT => commands::console_table::run_count(ctx, arg),
```

合入后可一并把 `src/commands/mod.rs` 里 `console_table` 的 `#[allow(dead_code)]`
与那两行「Registered … at merge time」注释删掉。

### 4.4 `tests/api124_hidden_commands.rs` — 进 `USER_COMMANDS`

两个命令都不是 hidden，`every_command_is_accounted_for` 会把它们判成「没人决定」，
所以按字母序加进 `USER_COMMANDS`：

```rust
    "console-count-table",
    "console-explain-table",
```

（位置：`"capture-stop"` 之后、`"check-sql"` 之前，保持现有排序。）

`the_hidden_commands_are_exactly_the_pipeline_commands` 不受影响（`HIDDEN` 不变，仍是 7 条）。

### 4.5 `locales/en.json` / `locales/zh-CN.json` — 两条命令标题

locale 的键是 `plugin.toml` 里的英文标题，值是本地化标题。放在现有
`"Open in Query Console"` 附近：

`locales/en.json`：

```json
  "EXPLAIN This Table": "EXPLAIN This Table",
  "Count Rows in This Table": "Count Rows in This Table",
```

`locales/zh-CN.json`：

```json
  "EXPLAIN This Table": "EXPLAIN 这张表",
  "Count Rows in This Table": "统计这张表的行数",
```

菜单项没有 `title`，所以不需要额外的菜单标题文案。

---

## 5 `src/i18n.rs`：**不需要**新增键

- 两个命令的唯一 messageKey 是 `db.schema.console-unavailable`（复用
  `open_query_console::UNAVAILABLE_KEY`，避免自己造第二个同义键），文案已在 `TABLE` 里；
- 参数缺失 / 空选择 / JSON 非法仍是 `common::KEY_MISSING_ARG` / `KEY_EMPTY_ARG` /
  `KEY_JSON_INVALID`；
- Output 里的 `-- console-explain-table: …` 是**上报文本**（Output 行），不是 messageKey，
  与 `open-query-console` 的 Output 同风格：英文、不翻译（`src/i18n.rs` 的键前缀扫描
  只认 `db.schema` 等点名前缀，`console-explain-table` 不在其中）。

`cargo test --lib i18n` 已绿（§6）。

---

## 6 本车道门禁读数（工作树内）

| 门禁 | 命令 | 读数 |
| --- | --- | --- |
| 格式 | `cargo fmt --all --check` | 0 差异（exit 0） |
| 类型 | `cargo check --all-targets` | 通过，0 error / 0 warning |
| 单测 | `cargo test --lib commands` | 391 passed / 0 failed / 1 ignored |
| 新命令单测 | `cargo test --lib commands::console_table` | 7 passed / 0 failed |
| 文案扫描 | `cargo test --lib i18n` | 11 passed / 0 failed |

新增的 7 个用例（`src/commands/console_table.rs`）：

- `explain_prefills_an_explain_select_and_opens_one_console` — 单表选择 →
  `database_open_console` 被调 **1 次**，SQL 是 `EXPLAIN SELECT * FROM public.users`，
  schema 是 `public`，Output 含 `-- console-explain-table: public.users` 与 `NOT run`；
- `count_prefills_a_row_count_and_opens_one_console` — 同上，SQL 是
  `SELECT COUNT(*) FROM public.users`；
- `the_shared_rules_still_hold` — 无 schema 不写前缀；多选只开一个控制台并倒数；
- `a_selection_that_names_no_table_opens_an_empty_console` — 源选择：空控制台、无语句；
- `a_missing_empty_or_malformed_argument_keeps_the_shared_keys` — 无参数 / 空选择 /
  坏 JSON 分别落到 `cmd.arg.missing` / `cmd.arg.empty` / `cmd.json.invalid`，
  且**没有**留下半开的控制台；
- `a_refused_grant_offers_the_permissions_page_and_opens_no_console` — 缺
  `database.schema` 时报 `db.schema.console-unavailable` 并给权限页按钮；
- `neither_command_names_the_execution_api` — 源码级守卫：本模块生产代码不得出现
  `execute_query` / `database_execute_query` / `database.query`（与
  `open_query_console` 的同名守卫一致，用 `db_menu::tests_support::code_lines` 先剥注释）。

未做：全量 `cargo test`、`cargo clippy --all-targets`、`openidea-plugin build`
（按任务书 §3 不跑，留给合并点 `run-gate.sh`）。
