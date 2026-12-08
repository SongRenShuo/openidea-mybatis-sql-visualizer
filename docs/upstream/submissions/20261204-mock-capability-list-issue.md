# 提交稿：SDK 的 `MockHost::install()` 少了 4 条它自己会 `require` 的能力

> 状态：**已修复（2026-12-04）**：[#7946](https://github.com/l0ng-ai/openidea/issues/7946) 已关闭，
> 修复 [#7983](https://github.com/l0ng-ai/openidea/pull/7983)（merge `81d1285e`）：`MockHost::install()` 现在
> 默认授予所有无参能力（补上 `project.write`、`database.schema`、`secrets`、`agents`，以及 `java.agent`），
> 文档注释写明必须用 `with_capabilities` 的那批（`net:` / `net.http:` / `process:` / `fs.read:` /
> `fs.write:` / `ipc:` / `lsp:` / `net:ask`），并加了两条测试把清单钉住（SDK 侧 + 宿主侧）。
> 随下一个 SDK tag 发布。
> 证据基线 `v0.1.57`（tag 提交 `ceb020857`，2026-12-03）。
> 影响面：只影响插件作者写单元测试，不影响宿主与已发布插件。属「文档与实现不一致」，不是安全或数据问题。

## 标题

[Bug] `MockHost::install()` 声称授予「插件能持有的全部能力」，但缺 `project.write` / `database.schema` / `secrets` / `agents`

## Environment

- OpenIDEA SDK tag `v0.1.57`（`sdk/rust/openidea-plugin`，插件 API 1.20）
- 宿主 `0.1.58-nightly.20261203`（行为无关，纯 SDK 侧问题）
- 本仓插件：`songrenshuo.mybatis-sql-visualizer`（用到 `project.write` 与 `database.schema`）

## 现象

`MockHost::install()` 的默认授权来自一个常量：

```rust
// sdk/rust/openidea-plugin/src/mock.rs:263-278
/// Every capability a plugin can hold, except `process:`/`net:`/`fs.read:`.
const ALL: &[&str] = &[
    "ide.commands", "database.sources", "project.read", "editor.read", "editor.write",
    "vcs.read", "vcs.write", "build.read", "storage", "events", "events.input",
    "clipboard", "clipboard.read",
];
```

它只有 13 条，而同一个文件里 `require(s, "…")` 出现的能力有 16 条。**缺的 4 条**：

| 能力 | mock 里在哪里被要求 | 在 `ALL` 里 |
| --- | --- | --- |
| `project.write` | `mock.rs:1539-1541`（`project_write`） | ✗ |
| `database.schema` | `mock.rs:2708-2712`（`database_table_schema`） | ✗ |
| `secrets` | `mock.rs` 的 secrets 族 | ✗ |
| `agents` | `mock.rs` 的 agents 族 | ✗ |

对照 `crates/ide-extension/src/capability.rs:283-330` 的 `Display` 实现（28 条），除参数化的
`net:` / `net.http:` / `process:` / `fs.read:` / `fs.write:` / `ipc:` / `lsp:` / `net:setting:`
之外，固定名能力里只缺上面这 4 条（`net:ask` 由注释里的 `net:` 例外覆盖）。

## 影响

`install()` 的文档说「Every capability a plugin can hold」，使用者据此认为默认就能跑通所有宿主调用。
实际写成：

```rust
let host = MockHost::install();          // 以为 project.write 已授予
Project::write_file(&p, "a.txt", "x")?;  // error::denied
```

作者必须先读到 `with_capabilities` 才发现要手动列一遍，而漏掉时**失败信息是 `denied`，
指向权限而不是指向 mock 的默认值**，很容易误判成「宿主权限模型有问题」。本仓就踩过：
`src/commands/describe_table.rs` 的测试里必须显式写 `with_capabilities(&[…, "database.schema"])`，
否则整条命令测不起来。

## 建议的修法

1. 从 `Capability` 的 `Display` 反推固定名能力，别手抄第二个列表（例如给
   `crates/ide-extension` 加一个 `Capability::fixed_names()` 迭代器，mock 直接用它 + 注释里的例外）；
   若不想跨 crate 依赖，至少把上面 4 条补进 `ALL`。
2. 加一条测试把两个列表钉在一起：遍历 mock 源码里出现的每个 `require(s, "…")` 字符串
   （或用一张手写表），断言它 ∈ `ALL`。这样以后新增能力忘了加 `ALL` 会直接红。
3. 顺手把注释改准：现在的「except process:/net:/fs.read:」没提 `ipc:` / `lsp:` / `secrets` / `agents`
   的去留，读者只能靠猜。

## Acceptance criteria

- `MockHost::install()` 能直接跑通 `Project::write_file` 与 `Project::database_table_schema`
  （默认授权下不再 `denied`）。
- 新增的「`require` 字符串 ⊆ `ALL`」测试在故意删掉 `ALL` 里一条时变红。
- `install()` 的文档注释与实际列表一致。

## Alternatives

- 不改 `ALL`，只把文档改成「grants a common subset; use `with_capabilities` for the rest」——
  诚实但会把发现成本留给每个作者；本仓更希望按 1+2 修。
- 让 `with_capabilities` 接受 `Capability` 而不是 `&str`，编译期就不会拼错；与上面两条不冲突，可另开。
