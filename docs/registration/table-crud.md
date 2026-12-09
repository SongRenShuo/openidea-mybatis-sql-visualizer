# lane-table-crud 注册申请（表节点生成 CRUD 源码，API 1.20 + `project.write`）

命令实现：`src/commands/generate_crud_files.rs`（`ID = "generate-crud-files"`，已 `pub mod` 进
`src/commands/mod.rs`，带临时 `#[allow(dead_code)]`——`lib.rs` 分发落地后请删掉那两行注释与豁免）。
本文件是**主控合并后统一应用**的清单，车道自己不改这些文件。

## plugin.toml — 命令

```toml
# F26（API 1.20）+ project.write：Database 工具窗表节点右键，按 MyBatis-Plus 惯例
# 生成实体 / Mapper 接口 / Mapper XML 三个文件。参数与 describe-table 是同一份宿主
# JSON `{"tables":[…]}`。
[[contributes.commands]]
id = "generate-crud-files"
title = "Generate CRUD Files"
category = "MyBatis SQL Visualizer"
```

## plugin.toml — 菜单

```toml
# 与 describe-table 同点、两条并列；`database.table.context` 只出现在表/视图/物化视图
# 节点上，因此不写 when。
[[contributes.menus]]
menu = "database.table.context"
command = "generate-crud-files"
```

调研报告 §6① 建议写 `submenu = "SQL Visualizer"` 把两条收进同一子菜单；本车道不坚持，
按 `ui_points.rs:1543` 的 `submenu='Generate'` 测试串，宿主支持该键。

## plugin.toml — 能力

```toml
# 加进已有的 optional 列表（high risk、可选）：
optional = ["clipboard", "clipboard.read", "process:java", "net:127.0.0.1", "editor.read", "database.schema", "project.write"]
```

`project.write` = `workspace.write-file`（`wit/workspace.wit:88`，SDK `Project::write_file`）：
写工程文件（自动建父目录、拒绝爬出工程根、保留编码与 BOM）。**被拒时本命令一个文件都不写**，
把三份内容原样打到输出页，通知带「打开权限面板」按钮——所以拒绝不影响任何其它功能。

## plugin.toml — `[capabilities.reasons]`

```toml
"project.write" = "Writes the entity, mapper interface and mapper XML for a table you right-click in the Database tool window. It only creates new files under the three directories and the package name you configure in Settings, and skips every path that already exists. Refusing it prints the three files in the Output tab instead of writing them."
```

（中文译文按仓库惯例以同一句英文为键写进 `locales/zh-CN.json`。）

## src/lib.rs — 分发

```rust
            commands::generate_crud::ID => commands::generate_crud::run(ctx, arg),
            commands::generate_crud_files::ID => commands::generate_crud_files::run(ctx, arg),
            commands::describe_table::ID => commands::describe_table::run(ctx, arg),
```

## locales/*.json — 清单标题

```json
  "Generate CRUD Files": "生成 CRUD 文件"
```

## 设置页：5 个 `gen.java.*` 键的 manifest 片段

`src/settings.rs` 的 `DEFINITIONS` 已加这 5 行（数组长度 138 → 143，新分组 `SQL → Java`）。
**车道改不动的两侧**是 `settings/*.json` 与 `locales/*.json`，两者必须一起加，否则
`cargo test settings` 的 3 条用例会红（`schema_json_matches_the_code_definitions`、
`every_key_reads_back_what_the_user_stored`、`locales_cover_every_title_and_group_with_the_same_key_set`）。

落位选择：**加在 `settings/sql-preview.json` 的末尾，分组 `SQL → Java`**。
理由：宿主是「一个页面一个文件」，新开第 9 个页面要同时改 `plugin.toml` 的
`[[contributes.settings.pages]]` 与 `src/settings.rs` 测试里的
`page_texts() -> [(&str, &str); 8]`（数组长度写死），收益只有一条分隔线。
若主控决定单开一页，把下面 `properties` 整段搬进 `settings/codegen.json`，并把
`page_texts()` 改成 9 元数组即可。

```json
    "gen.java.package": {
      "type": "string",
      "title": "生成源码的包名（空则不生成）",
      "group": "SQL → Java",
      "default": "",
      "description": "生成 CRUD 文件时写进 Java 文件的包名；留空则整批拒绝、一个文件都不写（本版不猜包名）。实体与 Mapper 接口共用这一个包名，只是根目录可以不同。"
    },
    "gen.java.entityDir": {
      "type": "string",
      "title": "实体根目录（相对工程根）",
      "group": "SQL → Java",
      "default": "src/main/java",
      "description": "实体文件的根目录，相对工程根；文件落在该目录下按包名展开的路径里。留空、写绝对路径或用 `..` 爬出工程根都会整批拒绝。"
    },
    "gen.java.mapperDir": {
      "type": "string",
      "title": "Mapper 接口根目录（相对工程根）",
      "group": "SQL → Java",
      "default": "src/main/java",
      "description": "Mapper 接口的根目录，相对工程根，规则与实体根目录相同；默认与实体同目录，因为两者同包。"
    },
    "gen.java.mapperXmlDir": {
      "type": "string",
      "title": "Mapper XML 根目录（相对工程根）",
      "group": "SQL → Java",
      "default": "src/main/resources/mapper",
      "description": "Mapper XML 的根目录，相对工程根；XML 直接落在该目录下、不再按包名展开（绑定靠 namespace，resources 目录不是包树）。"
    },
    "gen.java.tablePrefix": {
      "type": "string",
      "title": "表前缀（推导类名时去掉，如 t_、sys_）",
      "group": "SQL → Java",
      "default": "",
      "description": "推导类名时先去掉的表前缀：t_user → User。留空则整个表名转驼峰（sys_role → SysRole）。"
    }
```

### locales 的 11 行（标题 5 + 说明 5 + 分组 1）

设置页把 `title` / `description` **原样**当文案键，所以中文就是键、英文是译文（`en` 的值
必须与中文键不同，否则 `locales_cover_every_description_with_the_same_key_set` 会红）：

```json
  "生成源码的包名（空则不生成）": "Package for generated sources (empty: nothing is generated)",
  "实体根目录（相对工程根）": "Entity root directory (relative to the project)",
  "Mapper 接口根目录（相对工程根）": "Mapper interface root directory (relative to the project)",
  "Mapper XML 根目录（相对工程根）": "Mapper XML root directory (relative to the project)",
  "表前缀（推导类名时去掉，如 t_、sys_）": "Table prefix dropped from the class name (e.g. t_, sys_)",
  "生成 CRUD 文件时写进 Java 文件的包名；留空则整批拒绝、一个文件都不写（本版不猜包名）。实体与 Mapper 接口共用这一个包名，只是根目录可以不同。": "The Java package written into generated CRUD files. Empty refuses the whole run and writes nothing — this build does not guess a package name. Entity and mapper interface share this one package; only their roots may differ.",
  "实体文件的根目录，相对工程根；文件落在该目录下按包名展开的路径里。留空、写绝对路径或用 `..` 爬出工程根都会整批拒绝。": "Root directory of generated entity files, relative to the project root; the file goes under the package path below it. An empty value, an absolute path, or a path that climbs out with `..` refuses the whole run.",
  "Mapper 接口的根目录，相对工程根，规则与实体根目录相同；默认与实体同目录，因为两者同包。": "Root directory of generated mapper interfaces, relative to the project root; same rules as the entity root, and the same directory by default because both are in one package.",
  "Mapper XML 的根目录，相对工程根；XML 直接落在该目录下、不再按包名展开（绑定靠 namespace，resources 目录不是包树）。": "Root directory of generated mapper XML files, relative to the project root. The XML lands directly in it with no package path — the namespace does the binding, and a resources directory is not a package tree.",
  "推导类名时先去掉的表前缀：t_user → User。留空则整个表名转驼峰（sys_role → SysRole）。": "Table prefix dropped before the class name is derived: t_user → User. Empty camel-cases the whole table name (sys_role → SysRole).",
  "SQL → Java": "SQL → Java",
```

## README 能力表（若该表列出了 high risk 能力）

| `project.write` | high | 右键表节点生成实体 / Mapper 接口 / Mapper XML 三个文件；只在你配置的三个目录与包名下新建，已存在的路径一律跳过 |

## 真机验收（合入后）

右键表 → 「生成 CRUD Files」：三文件落到正确目录、能 `mvn compile`；把 `gen.java.package`
清空看整批拒绝；在权限面板取消 `project.write` 再跑一次，确认零文件写入且输出页有三份内容。
