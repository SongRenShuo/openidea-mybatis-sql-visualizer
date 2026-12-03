# 提交稿：截断提示的标题与正文矛盾

> 状态：**已发送（2026-12-03）**：[#7635](https://github.com/l0ng-ai/openidea/issues/7635)。基线 `v0.1.57-nightly.20261202.2`（2026-12-02 18:55Z）。

## 标题

[Bug] 插件导航截断时通知标题仍写「索引未完成」，与正文「仅覆盖 N/M」矛盾

## Environment

- OpenIDEA `0.1.57-nightly.20261202.2`，Windows 11
- 工程：`mybatis-plus-sql-visualizer-demo`（xml + java 匹配 21,636 个）
- 插件：`songrenshuo.mybatis-sql-visualizer`（声明 `documentIndexers` = xml / java）

## Steps to reproduce

1. 打开匹配文件超过 20,000 的工程，等导航发现完成。
2. 看右下角通知。

## Expected behavior

截断是预期行为，标题应表达「部分覆盖 / 已截断」，例如「插件导航索引已截断」。

## Actual behavior

- 标题：「插件导航索引未完成」
- 正文：「插件导航仅覆盖 … 中 21,636 个文件里的 20,000 个；可排除文件夹以缩小范围」

标题读起来像失败，正文却是成功截断；用户第一反应是「问题又出现了」。

## Root cause

`src/features/plugins/navigation.ts` 里错误路径与截断路径共用同一个标题字符串：

- `:46` 错误路径 `title: "Plugin navigation indexing incomplete"`
- `:59` 截断路径 `title: "Plugin navigation indexing incomplete"`
- 正文由 `reportTruncated()` 在 `:60` 单独生成。

## Suggested fix

给截断路径单独一个标题（例如 `Plugin navigation indexing truncated` / 中文「插件导航索引已截断」），
或在标题里带上计数；错误路径保持不变。

## Additional context

#6940 / #6958 的行为修复已验证：不再整份拒绝，改为覆盖前 20,000 个并弹一次警告。本 issue 只针对标题措辞。