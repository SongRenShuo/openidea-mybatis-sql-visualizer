# gutter 动作图标在「新打开的编辑器」里不渲染，且 stale / 派发失败都静默

> 状态：**已提**（2026-12-06 20:34 Asia/Shanghai）→ https://github.com/l0ng-ai/openidea/issues/8379
> **已修复（2026-12-07，进 `0.1.59-nightly.20261207`）**：第 1 点 PR
> [#8391](https://github.com/l0ng-ai/openidea/pull/8391)（merge `a1aa9eb`，`plugin_language_visuals` 报
> `lateGutterActions`，编辑器在越过 `edit_hard` 后 1 s 重问、每轮最多 3 次）；第 2 点 PR
> [#8450](https://github.com/l0ng-ai/openidea/pull/8450)（merge `252ea5c`，陈旧动作在行内提示「正在按编辑后的
> 文本更新」，命令失败也在行内报错）；第 3 点维护者确认本来就有（使动作变陈旧的那次编辑会触发刷新）。
> 两个 merge sha 对 `v0.1.59-nightly.20261207` 的 `compare` 均 `behind_by=0`。
> 环境：OpenIDEA `0.1.58-nightly.20261205`（Windows，WebView2），插件 `songrenshuo.mybatis-sql-visualizer` `2026.12.6`，插件 API 1.21
> 工程：多模块工程根（31,074 个 java+xml）
> 相关：`#8056` / `#8087`（merge `494d1a9b`）同族，但本条在该构建上仍复现

## 现象

插件注册的是文档级 `gutter-actions`（`plugin.toml`：`kinds = ["gutter-actions"]`，`languages = ["xml","java"]`）。图标能画出来、能点，但在**新打开的编辑器**里不出现，且长时间不恢复。

实测（同一窗口、同一个 `UserMapper.java`）：

| 侧 | 读数 |
| --- | --- |
| 插件侧 | `kind=gutter UserMapper.java … actions=59 memo=miss ms=19.22` —— 59 个动作已返回 |
| DOM 侧 | `.cm-plugin-gutter-action` = **0**，`.cm-plugin-mapping-button` = **0**，`cm-openidea-iconSpacer` = **1**（只留了一格宽） |
| 编辑器 | 47 行，整文件在屏内（排除虚拟滚动） |
| 等待 | 等 5 秒与等 8 分钟读数相同 |
| stale 标记 | 无 `cm-plugin-actions-stale` |

触发路径：在 `UserMapper.xml` 上点「跳转到 Mapper 接口」图标 → 宿主打开 `UserMapper.java` → 插件返回 59 个动作 → DOM 不渲染。

同一构建里 `src/editor/coalescedRefresh.ts` 已存在（即 `#8087` 的合并已包含），所以不是「刷新被合并后丢弃」那一条。

## 另一处：两处静默

`src/features/plugins/languageVisuals.ts`：

1. `:96-98` —— `if (!actionsCurrent(view.state)) return;`。`actionsCurrent` 比的是 `state.field(actions).text === state.doc`（**对象同一性**）。文档被替换或编辑后，旧标记仍留在屏幕上（只把 `opacity` 压到 `.5`、`cursor: default`），但点击一律在这里静默早退。
2. `:104` —— `call(...).catch(console.warn)`。`lspExecuteCommand` 的任何拒绝只进 WebView console，UI 上零反馈。

结果就是「图标在、点了没反应、没有通知、宿主日志也没有行」。我们这边每条失败路径都会 `notify` + 写 Output，所以「完全无反馈」等于命令根本没进来。

## 复现步骤

1. 用多模块工程根打开窗口，首屏停在某个 mapper XML。
2. 点该 XML 上的「跳转到 Mapper 接口」gutter 图标。
3. 观察跳过去的 `.java` 编辑器：插件侧日志有 `kind=gutter … actions=<n>`，DOM 里 `.cm-plugin-gutter-action` 为 0，且不再恢复。

## 期望

1. 新打开编辑器的视觉层结果能落地（与 `#8087` 同一目标，但当前构建仍有此现象）。
2. stale 或派发失败时给一句可见反馈（状态栏一行即可），不要只进 console。
3. 可选：stale 状态下点击自动重试一次刷新。

## 顺带澄清一个不是缺陷的

我们曾收到「工程树模块节点上的 gutter 图标点不动」的报障。核对后：宿主工程树没有 gutter 列（`src/features/project-tree/ProjectView.tsx` 行内容只有 `iconStack` + `labelGroup`，`grep gutter` 零命中），本插件也只注册文档级 `gutter-actions`，不向树节点贡献图标。**这条报障不成立**，不作为缺陷提出，仅说明我们排查过。

## 我们这边的核对结果（不占用你们时间）

我们一度怀疑是自己把重复失败的通知节流了导致「静默」。核对后否掉：`emit` 每次都写 Output，节流只作用于通知框。所以本条没有插件侧待办。
