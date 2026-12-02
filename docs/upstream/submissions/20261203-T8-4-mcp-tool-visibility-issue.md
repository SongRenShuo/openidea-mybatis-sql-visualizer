# 提交稿：T8-4 MCP 工具可见性

> 状态：待发送（2026-12-03 起草）。目标仓 `l0ng-ai/openidea`。证据基线 `main` `304674d0`（2026-12-02 16:01:25Z，插件 API 1.20）。
> 完整提案：`docs/upstream/T8-4-mcp-tool-visibility.md`

## 标题

[Feature] 插件 API：给 MCP 工具面一个可见性钩子（而不是只能拒调）

## Problem

插件声明了一组 MCP 工具（`[[contributes.mcpTools]]`）后，无法在运行时决定某个工具是否出现在
`tools/list` 里。`McpProvider` 只有一个方法 `call`（`wit/mcp.wit:10-16`），工具清单由宿主按 manifest
静态构建，插件没有任何回调参与。

后果：

- 用户关掉插件的「启用 MCP 工具」开关后，工具仍然出现在 `tools/list` 里，只是每次调用返回错误；
- 用户在「禁用工具」清单里点名某个工具后，它仍然可见，同样只能靠调用时拒绝。

对 AI agent 来说，「列出来的工具」就是「我可以调的工具」。可见但永远失败的工具有两个实际代价：
agent 会反复重试并把失败当成临时错误；工具面被污染后，agent 无法区分「工具不存在」与「工具被管理员关了」。

## Proposed solution

给 `mcp-provider` 增加一个**可选**的可见性查询，宿主在构建 `tools/list` 时调用它：

```wit
package openidea:plugin@1.21.0;

interface mcp-provider {
    use types.{error};
    use invocation.{invocation};
    use types.{tool-visibility};

    call: func(tool: string, arguments: string, ctx: borrow<invocation>) -> result<string, error>;

    /// Optional: which of the declared tools this plugin currently exposes.
    /// The host calls it per project window, before building tools/list,
    /// and caches the answer for the window lifetime.
    exposed-tools: func(ctx: borrow<invocation>) -> result<list<tool-visibility>, error>;
}

record tool-visibility {
    name: string,
    exposed: bool,
    description: option<string>,
}
```

设计要点：

1. 返回**全量 + `exposed: bool`**，不是只返回可见项；插件漏写某个工具时按 manifest 默认暴露，fail-safe。
2. 宿主按**项目窗口**调用并缓存（设置变更失效），避免多窗口串味。
3. 不实现该函数 = 完全维持现状；返回空列表 = 全部隐藏（合法）；返回 Err = 回退 manifest 并记一条警告。
4. 调用未暴露的工具返回专用错误 `tool-not-exposed`，与「工具不存在」区分开。

## Acceptance criteria

- [ ] manifest 声明 3 个工具、插件不实现 `exposed-tools` 时，`tools/list` 仍列出 3 个（回归）。
- [ ] 返回 `[a: true, b: false, c: true]` 时只列出 a、c；`call(b)` 返回 `tool-not-exposed`。
- [ ] 返回空列表时 `tools/list` 为空；`call(任意)` 返回 `tool-not-exposed`。
- [ ] 返回 Err 时 `tools/list` 回到 manifest 全集，并有一条宿主警告。
- [ ] 返回里漏掉 c 时 c 仍按 manifest 暴露。
- [ ] 切换项目窗口后，各窗口的 `tools/list` 各自正确（按窗口缓存，不按进程）。
- [ ] 修改设置后立即重新查询，不重启窗口。
- [ ] 未实现该函数的插件行为与 1.20 完全一致。

## Alternatives

1. **manifest 增加 `enabledByDefault = false` + 宿主全局开关**：只覆盖「总开关」，补不了「按工具 / 按项目」，
   还引入一个插件读不到的状态。
2. **宿主级全局禁用入口**：可以作为产品功能，但解决不了插件自己按工具/按项目过滤的需求。
3. **维持现状（只能调用时拒绝）**：已否决。agent 会反复重试，且无法区分不存在与被关闭。