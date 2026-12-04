# lane-f26-table-menu 注册申请（F26 数据库表节点右键与表结构，API 1.20）

命令实现：`src/commands/describe_table.rs`（`ID = "describe-table"`，已 `pub mod` 进
`src/commands/mod.rs`）。本文件是**主控合并后统一应用**的清单，车道自己不改这些文件。

## plugin.toml — 命令

```toml
# F26（API 1.20）：Database 工具窗的表/视图节点右键，读列/索引/外键/注释。
# 参数是宿主给的 JSON 字符串 `{"tables":[…]}`，不含连接配置与凭据。
[[contributes.commands]]
id = "describe-table"
title = "Describe Table"
category = "MyBatis SQL Visualizer"
```

## plugin.toml — 菜单

```toml
# `database.table.context` 只出现在表 / 视图 / 物化视图节点上，因此不写 when：
# 三种节点都该能看结构。混选（含列、文件夹）宿主本就不显示这些命令。
[[contributes.menus]]
menu = "database.table.context"
command = "describe-table"
```

若主控希望只在真表上出现，可写
`when = "databaseObjectKind == table"`（宿主对每个选中项逐一求值）。
`database.table.context` 这个菜单名是 1.20 的新贡献点，`scripts/check-manifest-api.sh`
的映射表需要加一条 `1.20  contributes.menus menu = "database.table.context"`
（脚本按 `menu =` 的值判定，与 `contributes.menus` 这个通用键区分开）。

## plugin.toml — 能力

```toml
# 加进已有的 optional 列表：
optional = ["clipboard", "clipboard.read", "process:java", "net:127.0.0.1", "editor.read", "database.schema"]
```

理由：`database.schema` 是**中风险、可选**能力，只给 `database.describe-table` 用——
读已连接数据源的表元数据（列/索引/外键/注释），不返回行数据与凭据、不能执行 SQL、不会
自己连接数据源。拒绝时 `describe-table` 仍可运行：它把拒绝写成 `db.schema.unavailable`
并弹出带「打开权限面板」按钮的通知，其它功能完全不受影响。

## plugin.toml — [capabilities.reasons]（授权对话框里的一句自述）

```toml
"database.schema" = "Reads column, index, foreign-key and comment metadata of a table you right-click in the Database tool window. It never returns rows or credentials and never executes SQL. Refusing it only disables Describe Table."
```

（中文译文按仓库惯例以同一句英文为键写进 `locales/zh-CN.json`。）

## src/lib.rs — 分发

```rust
            commands::generate_crud::ID => commands::generate_crud::run(ctx, arg),
            commands::describe_table::ID => commands::describe_table::run(ctx, arg),
```

应用后请顺手删掉 `src/commands/mod.rs` 里 `describe_table` 上的
`#[allow(dead_code)]` 与其注释（那是「lib.rs 还没分发」期间的临时豁免）。

## locales/*.json — 清单标题

```json
  "Describe Table": "描述表结构"
```

## src/i18n.rs — 一个文案键（本车道不拥有该文件）

```rust
    (
        "db.schema.unavailable",
        "The table's structure could not be read: connect the data source in the Database tool window and grant the `database.schema` permission",
        "读不到这张表的结构：请先在 Database 工具窗连上数据源，并授予 `database.schema` 权限",
    ),
```

建议同时把 `db.schema` 加进 `src/i18n.rs` 测试里的 `KEY_PREFIXES`，让以后同族键也被
「每个键都必须有文案」的扫描盯住（现在它不在名单里，所以这条键落地前扫描不会红）。

## README.md — 能力表

```md
| `database.schema` | medium | 读你在 Database 工具窗右键的表的结构（列/索引/外键/注释），给「Describe Table」用；不返回行数据与凭据，不执行 SQL，拒绝时只有该命令不可用 |
```

## docs/LIMITS.md 第 6 条（主控改）

现文：

> 6. **F26 数据库表节点右键**：Database 面板不向插件暴露表节点，右键菜单挂不上去；请在实体类上执行「生成 CRUD」。

建议改为：

> 6. **F26 数据库表节点右键（API 1.20 起部分可用）**：平台自 1.20 起把表 / 视图节点右键菜单
> （`database.table.context`）与只读表结构（`database.describe-table`）开放给插件，本版据此提供
> **「Describe Table」**：右键表节点即可在 Output 面板看到列 / 索引 / 外键 / 注释的只读文本表。
> 仍然做不到的是**在表节点上直接生成 CRUD 源码**：那需要写工程文件（`project.write`）与把生成结果
> 落进源码树，本版没有接；请在实体类上执行「生成 CRUD」，或把表结构贴进 `generate-crud` 命令。
> 另外两处仍受平台限制：结构只能读**已连接**的数据源（插件不能替你连接），且每个元数据集合最多
> 4096 项（到达上限时输出会标注「可能还有更多」）。

## 车道侧不动的文件

`plugin.toml` / `src/lib.rs` / `Cargo.toml` / `Cargo.lock` / `README.md` /
`locales/*.json` / `.github/**` / `docs/LIMITS.md` / `src/i18n.rs` —— 全部留给主控。
