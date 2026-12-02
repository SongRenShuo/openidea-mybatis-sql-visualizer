# 提交稿：T8-2 符号 `detail`

> 状态：待发送（2026-12-03 起草）。目标仓 `l0ng-ai/openidea`。证据基线 `main` `304674d0`（2026-12-02 16:01:25Z，插件 API 1.20）。
> 完整提案：`docs/upstream/T8-2-symbols-detail.md`

## 标题

[Feature] 插件 API：symbol-info 暴露语法级 detail（字段类型、形参、返回类型）

## Problem

插件做 MyBatis 渲染时，需要把 Java 标识符落到列名、把方法形参落到 SQL 参数。1.20 的
`workspace.symbols` 只返回 `name` / `kind` / `container` / `location`（`wit/workspace.wit:40-46`），
没有字段类型、方法形参名/类型、返回类型。

上游 README 明确写着「Type resolution and member queries remain deferred to the asynchronous API 2.0」
（`plugins/README.md:1021`）。索引内部 `StoredSymbol` 也只有 name / kind / container / range / bases
（`crates/ide-index/src/data.rs:104-112`），对外 `SymbolMatch` 同样不含 detail（`crates/ide-index/src/lib.rs:49-59`）。

结果是插件只能在 wasm 侧自己再写一遍 Java 词法/结构解析，同一份源码被重复解析，而且拿不到方法签名里的
形参名。

## Proposed solution

新增独立接口 `symbol-details`，不改已发布的 `symbol-info` 记录；不新增能力，仍用 `project.read`：

```wit
package openidea:plugin@1.21.0;

interface symbol-details {
    use types.{error, location};
    use workspace.{project};

    record parameter {
        name: string,
        type-text: option<string>,
        variadic: bool,
    }
    record symbol-detail {
        name: string,
        kind: string,
        container: option<string>,
        location: location,
        type-text: option<string>,
        return-type: option<string>,
        parameters: option<list<parameter>>,
        bases: list<string>,
        signature: option<string>,
        source: string,
        missing: list<string>,
        reason: option<string>,
    }
    record member-list { items: list<symbol-detail>, has-more: bool }

    detail-at: func(project: borrow<project>, at: location, fields: list<string>)
        -> result<option<symbol-detail>, error>;
    members: func(project: borrow<project>, container: string, kinds: list<string>, fields: list<string>, limit: u32)
        -> result<member-list, error>;
}
```

边界：只承诺**语法文本**（例如 `List<User>` 原样返回），不做跨文件泛型实参、重载决议；
`type-text` / `return-type` / `parameters` 取不到时返回 none，并在 `missing` / `reason` 里写明
`language-unsupported` / `parse-failed` / `deadline` / `symbol-not-indexed` / `unsaved-edits`。
这与「不猜」的纪律一致：拿不到就标缺失，不假装完整。

## Acceptance criteria

- [ ] `detail-at` 返回字段的 `type-text`，方法返回 `return-type` 与形参列表（含 `variadic`）。
- [ ] `members` 按 `container` 列成员，支持 kind 过滤，`limit` 夹到 1000。
- [ ] 取不到的字段出现在 `missing`，`reason` 给出上述枚举之一；不是静默空串。
- [ ] `source` 区分 `index` 与 `syntax`；索引命中不触发文件解析。
- [ ] 不承诺跨文件类型解析；泛型实参不在 `EntityColumns` 里时插件仍可判 `unresolved`。
- [ ] `signature` 压成一行、宿主封顶 64 KiB；结果遵守 provider 50 ms 软 / 500 ms 硬预算，
      超预算的查询进 task。
- [ ] 未实现该接口的旧组件行为完全不变；`tests/api/released/` 快照更新。

## Alternatives

1. **直接给 `symbol-info` 加字段**：不可行。已发布记录加字段会导致组件不链接。
2. **等 API 2.0 的完整类型解析**：时间不可控，而且大多数渲染场景只需要声明处的语法文本。
3. **只靠 T8-3 的只读 LSP**：需要语言服务器在跑；纯文本工程、服务器未启动时没有结果。