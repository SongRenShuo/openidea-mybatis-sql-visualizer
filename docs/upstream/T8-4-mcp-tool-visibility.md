# T8-4：MCP 工具可见性（上游改为独立导出 `mcp-tool-visibility`）

状态：已接受上游（[#7574](https://github.com/l0ng-ai/openidea/issues/7574)，2026-12-03，`planned`）；形状改为独立导出 `mcp-tool-visibility`，见文末「上游处置」
范围：OpenIDEA 插件 API 的 MCP 能力缺口。本文是「问题 / 现状证据 / 提议 / 影响面 / 兼容与降级 / 测试设计 / 开放问题」的完整提案，不含本仓实现代码。
证据基线：上游 `main` 提交 `304674d0`（2026-12-02 16:01:25Z，插件 API 1.20；`wit/mcp.wit` 的 package 为 `openidea:plugin@1.20.0`），行号于 2026-12-03 回读。

## 一、问题

插件声明了一组 MCP 工具（`[[contributes.mcpTools]]`）后，**能否让某个工具在运行时不出现在 `tools/list` 里，由插件自己决定？** 当前不能。

`McpProvider` 只有一个方法 `call`。工具清单由宿主在启动/加载时按清单静态构建，插件没有任何回调参与。因此：

- 用户关掉插件的「启用 MCP 工具」开关后，工具**仍然出现在 `tools/list` 里**，只是每次调用返回错误；
- 用户在「禁用工具」清单里点名某个工具后，它**仍然可见**，同样只能靠调用时拒绝。

对 AI agent 来说，「列出来的工具」就是「我可以调的工具」。可见但永远失败的工具有两个实际代价：
1. agent 会反复尝试、把失败当成临时错误来重试（我们在自己的日志里看到过）；
2. 工具面被污染后，agent 的选择质量下降——它无法区分「这个工具不存在」与「这个工具被管理员关了」。

## 二、现状证据

**1. 接口只有 `call`。** `wit/mcp.wit:10-16`（`main` `304674d0`，插件 API 1.20）：

```wit
interface mcp-provider {
    use types.{error};
    use invocation.{invocation};
    /// Calls the declared local tool name with JSON arguments and the project's window context.
    call: func(tool: string, arguments: string, ctx: borrow<invocation>) -> result<string, error>;
}
```

**2. 清单是静态的。** `plugin.toml` 的 `[[contributes.mcpTools]]` 每项只有 `name` / `description` / `inputSchema` / `readOnly` / `destructive`；宿主据此构建 `tools/list`，插件没有覆盖点。

**3. SDK 里没有别的入口。** 七个 checkout 的 `McpProvider` trait 都是单方法签名（`sdk/rust/openidea-plugin/src/` 下按 `mcp` 检索只有 `call` 一处实现点）。

**4. 已发布快照同样只有 `call`。** `sdk/rust/openidea-plugin/tests/api/released/mcp.wit` 与现行的 `wit/mcp.wit` 在这一段一致——说明这不是「新版才有的限制」，而是从最初设计就这样。

## 三、提议

新增一个**可选**导出 `mcp-tool-visibility`，宿主在构建 `tools/list` 时调用它（`mcp-provider` 是已发布导出，不改它）：

```wit
/// Unchanged: the published export keeps only `call`.
interface mcp-provider {
    use types.{error};
    use invocation.{invocation};
    call: func(tool: string, arguments: string, ctx: borrow<invocation>) -> result<string, error>;
}

/// New optional export: which declared tools this plugin currently exposes.
/// The host calls it per project window, right before building tools/list,
/// and caches the answer for the window's lifetime.
interface mcp-tool-visibility {
    use types.{error};
    use invocation.{invocation};
    exposed-tools: func(ctx: borrow<invocation>) -> result<list<tool-visibility>, error>;
}

record tool-visibility {
    /// Local tool name, exactly as declared in contributes.mcpTools.
    name: string,
    /// When false the host omits the tool from tools/list and refuses calls
    /// with a `tool-not-exposed` error.
    exposed: bool,
    /// Optional, replaces the manifest description for this window only.
    description: option<string>,
}
```

设计理由：

- **返回全量 + `exposed: bool`，而不是「只返回可见的那几个」。** 这样插件漏掉某个工具时表现是「按清单默认暴露」，不会因为一次返回不全就把工具静默弄丢。缺失键 = 遵循清单，这是 fail-safe 的方向。
- **按窗口取，因为可见性可能跟项目走。** 例如「只在含 mapper XML 的工程里暴露渲染工具」。若按进程缓存会串味。
- **可选实现。** 用 `option<func>` 或在 `types` 里加一个「未实现」的错误码都可以；前者对 WASM 组件模型更自然。
- **失效时机：** 插件设置变化，或插件调用新增的 `mcp.tools-changed()` 时，宿主丢弃缓存并向已连接客户端发 `notifications/tools/list_changed`。

替代方案（更小，但不够）：只在清单里加一个 `enabledByDefault = false`，让宿主读一个**全局**开关。够用在「总开关」这一种场景，但补不了「按工具」「按项目」，而且又引入一个插件读不到的状态。

## 四、影响面

| 面 | 影响 |
| --- | --- |
| 宿主 | 构建 `tools/list` 时要多一次跨边界调用，需要缓存（每窗口 + 设置变更失效），否则每次 list 都过一次 WASM |
| 插件 | 新增一个可选导出；不实现时行为完全不变 |
| 已发布 API | 不动 `mcp-provider`；新增独立可选导出 `mcp-tool-visibility`，按「接口增长」规则升 minor，更新 `tests/api/released/` 快照 |
| 权限/同意 UI | 无变化：可见性不是新能力，只是既有工具面的运行时过滤 |
| 文档 | `plugins/README.md` 的 MCP 一节需要写清「清单是默认值，exposed-tools 是覆盖」 |

## 五、兼容与降级

1. **不实现 = 现状**：清单即事实，调用即权限，与 1.20 行为一字不差。
2. **实现但返回空列表**：等于「全部隐藏」，宿主必须把它当成合法答案（用户真的可能想全关）。
3. **实现但报错**：宿主按「遵循清单」处理并记一条警告，不能因此让整个插件不加载——一个可见性问题不该升级成插件不可用。
4. **调用侧兜底**：`call` 到未暴露的工具时返回专用错误码（建议 `tool-not-exposed`，与「工具不存在」区分），这样 agent 能读懂「知道有这个工具，但被关掉了」。

## 六、测试设计

1. 清单 3 个工具，插件不实现 `exposed-tools` → `tools/list` 3 个（回归）。
2. 实现并返回 `[a: true, b: false, c: true]` → `tools/list` 只见 a、c；`call(b)` 得 `tool-not-exposed`。
3. 实现并返回空列表 → `tools/list` 为空；`call(任意)` 得 `tool-not-exposed`。
4. 实现但返回 `Err` → `tools/list` 回到清单全集，并有一条宿主警告。
5. 返回里漏掉 c → c 仍按清单暴露（fail-safe）。
6. 切换项目窗口（同一插件实例）→ 各窗口的 `tools/list` 各自正确（验证按窗口缓存而不是按进程）。
7. 设置变更后失效：改设置 → 立刻重新查询，不重启窗口。

## 七、开放问题

1. **要不要顺带支持 `inputSchema` 覆盖？** 有些插件想让同一工具在不同工程里暴露不同参数（例如「只读模式」去掉写参数）。技术上同一个 record 加字段即可，但会显著增加宿主的校验与缓存复杂度，建议先不做。
2. **缓存失效的触发面**：只认插件自己的设置变更，还是也认「工程文件变化」（例如工具只在含 mapper 的工程里出现）？后者需要宿主把 MCP 可见性挂到索引就绪事件上，成本不低。
3. **`listChanged: true` 要不要配合？** 若插件能在运行中改变可见性，理想情况是通知 agent 刷新工具表。当前 `tools/list` 的能力声明里 `listChanged` 是 `false`，这个也要一并考虑。
4. **是否该有「全局禁用」的宿主级入口？** 用户可能希望不依赖插件就关掉某插件的全部 MCP 工具。那是宿主产品决策，不由本提案覆盖，但若做了，本提案的插件级过滤就只剩「按工具/按项目」这一档价值。

## 八、本仓的临时口径（提案落地前）

在 1.20 上，本插件的行为固定为：

- `mcp.enabled = false` → 12 个工具**仍列出**，但每次调用返回 `mcp_disabled` / `mcp.error.disabled`；
- `mcp.disabledTools` 点名的工具**仍列出**，调用返回 `tool_disabled` / `mcp.error.tool_disabled`；
- 两者都**留审计痕迹**（含拒绝），便于用户自查「为什么 agent 一直报错」。

这段口径写在 `src/mcp/mod.rs` 的模块文档与 `docs/LIMITS.md` 里，避免用户以为开关没生效。

## 九、上游处置（2026-12-03）

维护者接受方向并标记 `planned`，但形状改为独立导出：

- `mcp-provider` 是已发布导出，1.x 不能往里加函数；可见性做成新的可选导出 `mcp-tool-visibility`，里面放 `exposed-tools`；
- 宿主按项目窗口调用并缓存；插件设置变化或插件调用 `mcp.tools-changed()` 时失效，同时向已连接客户端发 `notifications/tools/list_changed`；
- 不实现该导出维持现状；返回 Err 回退 manifest 全集并记一条警告；
- 调用未暴露工具返回 `tool-not-exposed`。

待确认（回帖草稿见 `submissions/20261203-replies.md`）：`mcp.tools-changed()` 与 `mcp-tool-visibility` 是否同批交付；`tool-visibility` 记录放 `types` 还是该接口内。
