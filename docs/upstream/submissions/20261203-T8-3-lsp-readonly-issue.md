# 提交稿：T8-3 LSP 只读白名单

> 状态：待发送（2026-12-03 起草）。目标仓 `l0ng-ai/openidea`。证据基线 `main` `304674d0`（2026-12-02 16:01:25Z，插件 API 1.20）。
> 完整提案：`docs/upstream/T8-3-lsp-readonly-whitelist.md`

## 标题

[Feature] 插件 API：语言服务器只读方法白名单（lsp.read:<server>）

## Problem

插件的导航目前只能靠文本启发：`src/providers/nav.rs:1` 的 definition / line-markers 自己解析
mapper XML 与 Java。IDE 的语言定义把 Java 交给 `jdtls`（`languages/java.toml:32-34`），但插件碰不到
任何 LSP 标准方法。

1.20 的 `language-servers`（`wit/host.wit:222`）只放行服务器自有方法；14 个 LSP 命名空间一律拒绝
（`crates/ide-lsp/src/plugin_requests.rs:11-26`、判定在 `:32-38`），README 也写明「Only the server's own
methods pass」（`plugins/README.md:1086-1091`）。于是 `textDocument/definition`、`hover`、
`documentSymbol`、`diagnostic` 这些只读查询也一并被挡，插件只能重复实现或放弃语义精度。

这个封禁对同步、补全、格式化、rename 是合理的；但「只读查询」与「改文档」应该分档。

## Proposed solution

新增独立能力 `lsp.read:<server>`（建议 medium），与现有 high 风险的 `lsp:<server>` 分开；
在 `language-servers` 增加一个只读函数：

```wit
package openidea:plugin@1.21.0;

interface language-servers {
    use types.{error};
    use workspace.{project};

    /// Read-only LSP request. Method must be in the host allowlist and
    /// advertised by the server. The call never starts a server.
    read: func(project: borrow<project>, server: string, method: string, params: option<string>)
        -> result<string, error>;
}
```

允许的方法（只读、不改文档、不执行命令）：`textDocument/definition`、`declaration`、`typeDefinition`、
`implementation`、`hover`、`documentSymbol`、`diagnostic`、`signatureHelp`、`documentHighlight`、
`foldingRange`、`selectionRange`、`references`、`prepareCallHierarchy` / `incomingCalls` / `outgoingCalls`、
`prepareTypeHierarchy` / `supertypes` / `subtypes`、`workspace/symbol`，每项带结果上限。

明确禁止：`rename`、`formatting` / `rangeFormatting` / `onTypeFormatting`、`codeAction`、`completion`、
`workspace/executeCommand`、`workspace/applyEdit`、`didOpen` / `didChange` / `didSave` 等同步方法、
`initialize` / `shutdown` 生命周期、`window/*` / `client/*` / `telemetry/*`、`semanticTokens` / `inlayHint`。

宿主校验：方法在固定白名单且服务器声明了该 capability；服务器必须已为本项目运行，永不代启；项目必须
受信任；params 必须是 JSON、≤1 MiB，所有 URI 必须落在工程根内；出现 `newName` / `edit` / `edits` /
`changes` / `documentChanges` / `arguments` 等编辑键一律拒绝；返回的 `WorkspaceEdit` 永不应用；
结果超 1 MiB 直接 `failed`。

## Acceptance criteria

- [ ] `lsp.read:jdtls` 授予后，`textDocument/definition` / `hover` / `documentSymbol` / `diagnostic` /
      `references` 返回服务器 JSON；结果按上述上限截断或报错。
- [ ] `rename` / `formatting` / `codeAction` / `completion` / `executeCommand` / `applyEdit` / `didChange` /
      `initialize` 一律 `invalid`。
- [ ] 服务器未运行返回 `not-found`，且调用不会启动服务器。
- [ ] 服务器未声明该 capability 时 `invalid`。
- [ ] 项目未受信任返回 `denied`。
- [ ] params 中的 `file://` 越界、`untitled:`、符号链接逃逸全部拒绝。
- [ ] 结果 >1 MiB 返回 `failed`，不截断 JSON；错误文本不含项目外路径、启动参数、环境变量。
- [ ] 未授予 `lsp.read:<server>` 时插件保持现有文本导航，不报错、不空转。
- [ ] `tests/api/released/` 快照与 `tests/wit_coverage.rs` 更新。

## Alternatives

1. **开放全部 LSP 方法**：已否决。同步、补全、格式化、rename 会与 IDE 自己驱动的流程打架。
2. **复用现有 `lsp:<server>` 放行只读方法**：语义不符。`lsp:<server>` 是 high 风险「服务器代插件读写
   项目文件」，用户看到的风险文案与只读查询不匹配。
3. **维持文本导航**：现状可用但精度有限，且每个插件都要重复实现一份语言解析。