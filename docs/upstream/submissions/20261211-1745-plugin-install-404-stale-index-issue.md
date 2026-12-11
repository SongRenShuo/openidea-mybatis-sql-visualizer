# 提交稿：索引刷新删掉旧版本资产，持有旧缓存的 IDE 点安装直接 404

> 状态：**已提交** [openidea#9611](https://github.com/l0ng-ai/openidea/issues/9611)
> （2026-12-11 17:44 UTC+8 由用户确认发布；`state=open`、author=songrenshuo、正文 2337 字符、无 label）
> 目标仓库：`l0ng-ai/openidea`。
> 证据基线：2026-12-11 17:30–17:40（UTC+8）实测——IDE 0.1.59 本地缓存
> `%APPDATA%\ai.l0ng.openidea\plugins\market-index.json`（16:13 抓取）、IDE 日志
> `logs/openidea.2026-12-11.log:181373`、`v0.1.59` release 的 `plugins-index.json`
> （17:00 更新）、`l0ng-ai/openidea-plugins` tag `index` 的资产清单。
> 定性：**安装被阻塞**（不是发现性问题），但成因是「旧资产被删 + 索引每日只读一次」的组合，
> 触发条件是常规发布动作，不是异常操作。

## 标题

`Installing a plugin fails with HTTP 404 when the index still points at a version whose asset was pruned`

## Environment

- IDE：OpenIDEA 0.1.59（Windows，`D:\RuanJian\OpenIDEA\openidea.exe`）
- 索引源：`v0.1.59` release 的 `plugins-index.json`（427 条，绝对下载 URL）
- 本地缓存：`%APPDATA%\ai.l0ng.openidea\plugins\market-index.json`
- 插件：`songrenshuo.mybatis-sql-visualizer`，2026.12.8 → 2026.12.12
- 观测时间：2026-12-11 17:30–17:40 UTC+8

## 现象

在插件市场点安装，报错原文：

```
https://github.com/l0ng-ai/openidea-plugins/releases/download/index/songrenshuo.mybatis-sql-visualizer-2026.12.8.oiplugin: HTTP 404 Not Found
```

IDE 日志（`logs/openidea.2026-12-11.log:181373`）：

```
2026-12-11T09:29:21.184144Z  WARN ide_host::plugins::market: plugins: songrenshuo.mybatis-sql-visualizer
from https://github.com/l0ng-ai/openidea-plugins/releases/download/index/songrenshuo.mybatis-sql-visualizer-2026.12.8.oiplugin
failed: https://github.com/l0ng-ai/openidea-plugins/releases/download/index/songrenshuo.mybatis-sql-visualizer-2026.12.8.oiplugin: HTTP 404 Not Found
```

## 复现路径

1. IDE 缓存了某个索引快照，其中该插件是版本 A，下载 URL 指向 A 的资产。
2. 发布者发布版本 B；上游 CI 重新生成索引，**删掉 A 的资产**——这是文档写明的规则：
   `docs/zh/plugins/publishing/marketplace.mdx:76`「索引对每种 API 要求只保留最新的一个版本」。
3. 用户在缓存有效期内点安装（`:20`「IDE 每天读取一次索引」）→ 旧 URL 已经不存在 → 404。

不需要任何异常操作，走正常发布流程就会命中。

## 实测读数（2026-12-11 17:30–17:40 UTC+8）

| 检查项 | 读数 |
| --- | --- |
| `2026.12.8` 资产 `HEAD` | **404** |
| `2026.12.12` 资产 `HEAD` | **200**（1,783,801 字节） |
| `openidea-plugins` tag `index` 里本插件的资产 | 只有 `…-2026.12.12.oiplugin` |
| 本地缓存快照（16:13） | `version: 2026.12.8`，绝对 URL |
| 现网 `plugins-index.json`（17:00 更新） | `version: 2026.12.12` |
| 两份快照之间换版的插件 id | **3 个**：`songrenshuo.mybatis-sql-visualizer`、`yunmx.restfulbox`、`zry.stock-price` |
| 这 3 个的旧资产 `HEAD` | **全部 404** |

所以这不是单个插件的问题：**索引每刷新一批版本，任何持有旧缓存的客户端点这 N 个插件都会 404**，
窗口最长 24 小时（每日读一次索引）。

## 为什么值得修

- 报错是一行裸 404，没有任何「索引过期」提示，用户第一反应是插件坏了或被下架。
- **没有回退版本**：旧资产已被删除，客户端连降级安装都做不到。
- 触发条件是常规发布动作（发新版），不需要异常操作；索引刷新越勤，命中面越大。

## 建议（按代价从低到高）

1. **IDE 侧兜底**：下载 404 时自动重取一次索引并重试一次；仍失败则提示「索引已过期，请在
   设置 › 插件 的齿轮菜单点 重新扫描插件」。
2. **索引侧保留回退**：`plugins-index.json` 每条带 `previous`（上一版本），或直接保留上一版资产，
   404 时回退安装。
3. **资产保留策略**：删旧资产时至少保留最近 N 个版本 / 保留 24–48 小时，覆盖最长缓存周期。

## 当前绕过

设置 › 插件 › 齿轮菜单 → **重新扫描插件**（立即重取索引）；或等每日刷新。
绕过已验证：把最新 `plugins-index.json` 覆盖本地缓存后，`openidea-plugin check` 对
`2026.12.12` 包返回 `ok`，资产可达。

## 提交记录

- 2026-12-11 17:44（UTC+8）：`gh issue create --repo l0ng-ai/openidea` → [openidea#9611](https://github.com/l0ng-ai/openidea/issues/9611)
  - 标题：`Installing a plugin fails with HTTP 404 when the index still points at a version whose asset was pruned`
  - 正文 2337 字符（从 `## Environment` 起，去掉本文件头部状态块）；`state=open`、无 label、未 @ 维护者。
  - 回读命中关键读数：404 / 1,783,801 / `yunmx.restfulbox` / `zry.stock-price` / `marketplace.mdx:76` / `181373`。
- 本文件提交状态：**untracked，未 commit 未 push**（本轮用户只授权提 issue）。
