# 提交稿：官网插件市场列表是手工生成的静态快照，已 6 天未刷新，已上架插件在官网搜不到

> 状态：**已提交** [openidea#9580](https://github.com/l0ng-ai/openidea/issues/9580)
> （2026-12-11 15:29 UTC+8 由用户确认发布；原 14:00 草稿，15:27 按最新读数刷新后提交）。
> 目标仓库：`l0ng-ai/openidea`。
> 证据基线：2026-12-11 15:27（UTC+8）实测——上游 `main` 的 `docs/snippets/plugin-catalog.jsx`、
> `scripts/gen-plugin-catalog.ts`、`docs/snippets/marketplace.jsx`；`v0.1.59` 的
> `plugins-index.json`；`l0ng-ai/openidea-plugins` 的 `index.json`（tag `index`）；
> 本插件 `songrenshuo.mybatis-sql-visualizer` 在三层索引中的条目。
> 影响面：只影响**官网上被看见**，不影响 IDE 内的安装与更新——IDE 读的是实时索引，
> 页面底部也明确写了「IDE 中显示的始终是最新列表」。所以这是发现性 / 可信度问题，不是功能阻塞。
> 我们不要求改架构，只建议把已有的生成脚本挂到定时或 CI 上，避免靠人记得手动跑。

## 标题

`openidea.sh/zh/plugins` marketplace list is a manually generated static snapshot; newly registered plugins stay invisible until someone re-runs the generator

## Environment

- 官网：`https://openidea.sh/zh/plugins`（Simplified Chinese；英文页同样）
- 上游文件：`docs/snippets/plugin-catalog.jsx`，`generatedAt: "2026-12-05"`
- 生成脚本：`scripts/gen-plugin-catalog.ts`（`package.json:32` 的 `gen:plugin-catalog`）
- 插件：`songrenshuo.mybatis-sql-visualizer`（publisher `songrenshuo`）
- 观测时间：2026-12-11 15:27 UTC+8（14:00 首查、15:27 复查，读数未变）

## 现象

官网插件市场显示 187 个插件 / 109 位发布者，搜索 `MyBatis SQL Visualizer` 或 `songrenshuo`
都无结果；同类 MyBatis 插件（`felix.mybatis-transql`、`jiusi.mybatis-log`、
`allon2.mybatis-helper`、`ruyimg.mybatis-pro` 等）都在。

同一个插件在 IDE 的实时索引里是能装到的：

| 数据源 | 插件数 | 本插件条目 |
| --- | --- | --- |
| `v0.1.59` release `plugins-index.json` | 427（14:00 时为 426） | **有**，`version: 2026.12.8` |
| `l0ng-ai/openidea-plugins` tag `index` 的 `index.json` | 404（14:00 时为 403） | **有**，`version: 2026.12.8`；release 资产含 `songrenshuo.mybatis-sql-visualizer-2026.12.8.oiplugin` |
| 官网 `docs/snippets/plugin-catalog.jsx` | 187 | **无**，`generatedAt: 2026-12-05` |

也就是说不是没审核、没签名、没上架——条目在两份索引里都在，只是官网那份名单没带上它。

## 根因（已定位到源码）

`docs/zh/plugins.mdx:7,10` 从 `/snippets/plugin-catalog.jsx` 导入 `pluginCatalog` 传给
`Marketplace`；`docs/snippets/marketplace.jsx:1` 的注释写明这份 catalog 是页面的静态导入，
`:143` 直接 `pluginCatalog.plugins`，运行时没有任何 fetch。页面上的卡片数据在构建时写死。

`scripts/gen-plugin-catalog.ts:9` 默认从 `releases/latest/download/plugins-index.json`
拉索引，`:60-63` 按 id 取最高版本，`:66-68` 过滤官方 publisher，`:83` 写
`generatedAt: new Date().toISOString().slice(0, 10)`，`:88` 覆盖写出 jsx。
**这个脚本只在有人手动执行 `pnpm gen:plugin-catalog` 时才跑**——`package.json:32` 就是一条
普通 npm script，没有接在 release / docs deploy 的任何触发点上。

提交史也印证了这一点：

| 提交 | 时间（UTC） | 动作 |
| --- | --- | --- |
| `c1782f01e` | 2026-11-17 | 新增落地页与市场页，首次写入 catalog |
| `11db5c34d` | 2026-12-05 01:09 | 「refresh the marketplace catalog」，提交说明写 200 plugins / 110 publishers |
| `5ee2f62ae` | 2026-12-09 09:22 | 移除官方自带示例插件，当前 catalog 变 187 plugins / 109 publishers |

`generatedAt` 至今仍是 `2026-12-05`。12-05 之后进入索引的插件，在官网上一律看不到，
直到下一次有人想起来手动跑脚本。14:00 → 15:27 这一小时里索引从 426→427 / 403→404
（别的插件在持续上架），官网仍停在 187——正好说明快照不跟随索引更新。

页面自己其实知道这件事：`docs/snippets/marketplace.jsx:82` 的中文提示是
「插件市场索引快照，生成于 {d}。IDE 中显示的始终是最新列表。」——所以严重性有限，
但一个 6 天前的快照会让作者和用户在官网上找不到刚上架的插件，且提示语在页面底部，
搜索无结果时并不会出现。

## 建议

按成本从低到高，任选其一：

1. **最低成本**：在 `plugins-index.yml`（发布 release 索引的那个 workflow）末尾加一步
   `pnpm gen:plugin-catalog` 并提交生成的 jsx。索引一更新，官网快照跟着更新。
2. **更干净**：docs 部署 workflow 在 build 前跑一次 `pnpm gen:plugin-catalog`，
   让快照随文档站发布而刷新；离线构建时把 `index.json` 作参数传入（脚本 `:57` 已支持
   `process.argv[2]`）。
3. **如果刻意保持静态**：至少在页面顶部（搜索框旁边）显示快照日期与「可能缺少新上架插件」，
   而不是只在底部脚注写。

我倾向方案 1：脚本已经能拉远程索引，接一步即可，不需要改页面逻辑。

## Acceptance criteria

- 重跑生成脚本后，`docs/snippets/plugin-catalog.jsx` 中能搜到
  `"id":"songrenshuo.mybatis-sql-visualizer"`。
- 官网 `/zh/plugins` 与 `/en/plugins` 搜索 `MyBatis SQL Visualizer` 能返回该卡片，
  分类过滤（frameworks / tools / linters）也能命中。
- `generatedAt` 不再停留在 2026-12-05；后续若有插件上架或升版，快照随下一次索引发布自动更新。
- 页面已有的「IDE 中显示最新列表」提示继续保留，不误导用户以为官网即实时。

## Alternatives / 不做什么

- **不要求官网改成运行时 fetch 索引**：那会有跨域、缓存与 Snapshot 构建的问题，静态站生成时刷新足够。
- **不要求上游改审核或索引结构**：两份索引里的条目都正确，问题只在官网快照的更新节奏。
- **我们不绕过官网**：本插件不打算在文档站之外自建列表；只请求把现有生成器接到触发链上。

## 本仓侧已确认的事实（供核验，不需上游处理）

- 本插件 id `songrenshuo.mybatis-sql-visualizer` 与 publisher `songrenshuo` 一致，
  包内 id 与登记条目一致；登记仓 release 有对应 `.oiplugin` 资产。
- 官方索引里版本停在 `2026.12.8`；本仓自建索引与 IDE 本机缓存已是 `2026.12.12`
  （15:00 刚发正式版）。这是后续版本只进自建索引的节奏问题，**不是这次官网不可见的原因**——
  就算官网现在重跑脚本，它会显示 12.8 而不是 12.12。要让官网显示最新版，还需我们把后续版本
  补进登记仓索引：登记仓 PR [#645](https://github.com/l0ng-ai/openidea-plugins/pull/645)
  已更新到 2026.12.12 并获 `APPROVED`（15:21Z），registry check 仍在排队；合流后索引会跟上。
  这是我们自己的动作，不归上游。
- 仓库内已有上架材料草稿：`docs/registry/` 与 `market/PUBLISHING.md`，可按需查阅。
