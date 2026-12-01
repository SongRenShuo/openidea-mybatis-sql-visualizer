# 上游跟踪：Alma 子代理 `maxSteps` 硬限制不可配

状态：**已在既有 issue 下补充证据**（不新开重复 issue）
- 既有 issue：[yetone/alma-releases#71](https://github.com/yetone/alma-releases/issues/71)
  「[Bug] 子代理达到 maxSteps (100步) 硬限制时被直接掐断，缺乏优雅收尾机制且不可配置」
  开于 2026-09-13，`OPEN`，之前 **0 条评论**
- 本轮补充：2026-12-01 23:2x（UTC+8），[comment-7315679157](https://github.com/yetone/alma-releases/issues/71#issuecomment-7315679157)
- 定位发布方的方式：`D:\RuanJian\AI\Alma\Alma.exe` 里含 `api.github.com/repos/yetone/alma-releases`；
  `yetone/alma` 本体不可见（未开源），`yetone/alma-releases` 开了 issues，是官方反馈入口
- 本机版本：`Alma.exe` FileVersion `0.4.1417`（`alma status` / `alma health` 都不返回版本号，只能读文件版本）

## 为什么没有新开 issue

`#71` 已经把根因写对了（`stopWhen: stepCountIs(100)` 硬编码、不可配、无优雅收尾）。新开只会被并回去。
本轮做的是**补证据 + 把提案写成可验收的形式**。

## 本轮补充的内容（摘）

### 1. 三处配置面复核（0.4.1417 仍然够不到）

| 面 | 结论 |
| --- | --- |
| `~/.config/alma/api-spec.md` 的 `settings.agents` | 只有 `enabled` / `allowSubagentDelegation` / `subagentFastMode` / `subagents` / `profiles[]`，**无 `maxSteps`** |
| `alma config list` 全量（2612 B） | 无相关键 |
| `app_settings.settings_data`（2098 B） | 无 `step` / `maxSteps` / `iterations` |

### 2. 新增量化读数：命中率 4/7，且总丢「最便宜的那一步」

2026-12-01 一次 7 车道并行（每车道：读 15+ 文件 → 改 8+ 文件 → 3 条测试 → `git commit`）：
- **4 条撞上 100 步上限**；
- 中止位置高度一致：**代码改完、未格式化/未测试/未提交**；
- 因此 `git commit`（一步就能完成、但排在最后）被系统性牺牲。改动留在工作树（这点是好的），但零提交，必须人工接盘。

结论：光「把 100 调大」不解决问题——**预算对模型不可见**时，它必然把预算花在「先读清楚」，最后一步照样丢。

### 3. 一处已改善（要在 issue 里承认）

0.4.1417 触顶时子代理**能写状态报告**了（结构化「已改 / 未改 / 未验证」），不再是 `#71` 描述的 `O.text` 为空。
问题已从「烂尾无答复」退化为「答复了但没提交」。工作树保留也做到了。

### 4. 提案（已按可验收形式写进评论）

| 优先级 | 事项 |
| --- | --- |
| P0 | Task 卡片显示「已用 N / 上限 M」；剩余 20% / 10% 注入预警（「请先提交已完成改动」） |
| P0 | `Settings → Agents` 加 `maxSteps`（默认 100，范围 10–500）+ `profiles[]` 按角色覆盖；落进 `api-spec.md` |
| P1 | `Task` 增加可选 `maxSteps`，单次覆盖 |
| P2 | 若 `subagentFastMode` 间接影响步数，写明或解耦 |

验收标准四条（默认值 / 同任务对比到 commit hash / 预警后能提交 / 单次覆盖不串）已写进评论。

### 5. 附带建议

`alma status` 与 `alma health` 不返回 `version`，填 issue 的 Environment 段只能翻 `Alma.exe` 文件版本。

## 对本仓的影响与规避

在上游给出 `maxSteps` 之前，本地做法固定为三条：
1. **子代理每完成一组就提交**，不攒到最后一次——触顶也不丢成果（本轮已用此规则）；
2. **大车道拆小**（一轮只做一类事），降低单次步数需求；
3. **收尾由主控做**（fmt / 测试 / 提交），主控回合预算比子代理宽。

若上游落地 `maxSteps`，第 1 条仍建议保留（中间提交本身就是好习惯），第 2、3 条可以放宽。
