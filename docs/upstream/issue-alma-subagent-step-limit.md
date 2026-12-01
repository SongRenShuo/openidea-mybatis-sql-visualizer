# Issue 草稿：子智能体在固定步数预算处静默中止，且该预算无法在设置中配置

状态：**待提交**（`l0ng-ai` 名下 20 个公开仓中没有 `alma`，需确认目标跟踪仓或私有反馈渠道）
起草：2026-12-01 23:12（UTC+8），起草时本机 Alma 为当日最新版（`alma status` 不返回版本号，见文末附带建议）
证据基线：本机 `~/.config/alma/api-spec.md`（应用 API 契约）、`alma config list` 输出、`~/AppData/Roaming/alma/chat_threads.db` 的 `app_settings` 表

---

## 标题

子智能体（Task tool）在固定步数预算处静默中止：预算不可见、不可配，长任务几乎必然丢掉收尾工作

## 现象

派一个子智能体去做「读若干文件 → 改若干文件 → 跑测试 → 提交」这类任务时，它会在中途停止，最后一条消息是：

```
I hit the step limit mid-implementation. Here is an honest status report...
```

之后不再有任何工具调用。工作树里留下**未提交**的半成品（文件在、能接盘），但「跑测试 / 格式化 / 提交」这些收尾动作永远轮不到——因为它们排在预算的最后。

2026-12-01 本轮实测：同时派 7 条并行车道（每条都是「读码 → 改码 → 测试 → 提交」），**4 条撞上该上限**，命中率 4/7。撞线的车道普遍停在「代码改完、尚未编译」的位置。

## 复现

1. 在一个中等规模仓库里派一个子智能体，任务要求「读 15+ 个文件、改 8+ 个文件、跑 3 条测试命令、用 `git commit -F` 提交」。
2. 观察它的工具调用序列。
3. 到达某个固定次数后，它输出一段「hit the step limit」的状态说明并结束；文件的修改保留在工作树里，但没有任何提交。

补充特征（可用来确认是不是同一个问题）：

- 中止点与任务难度无关，更像是**固定次数**；同类任务换个模型也会在相近的位置停。
- 中止时没有预警消息，前面没有任何「还剩 N 步」的提示。
- 会话没有报错、没有红字，看起来像正常完成。

## 影响

1. **成果需要人工接盘**：并行越多，需要接盘的半成品越多；批量并行时这是主要成本。
2. **智能体无法自我规划**：它不知道预算是多少、还剩多少，于是自然把预算花在「先读清楚再动手」上，而「提交」这种最短但最靠后的动作最先被牺牲。结果是**最不该丢的那一步最先丢**。
3. **同样的任务不可重放**：第二次派发时预算重新从零开始，但它已经知道上一轮的结论，于是行为不同——难以稳定复现和度量。

## 现状证据（该预算目前不在任何可配置面里）

**① 设置契约里没有这一项。** `~/.config/alma/api-spec.md` 的 `settings.agents` 段全部字段：

```ts
agents: {
  enabled: boolean;
  allowSubagentDelegation: boolean;
  subagentFastMode: 'inherit' | 'on' | 'off';
  subagents: boolean;
  profiles: Array<{ id; name; category; executionMode; enabled; builtIn;
                    color; summary; focus; delegatesTo; prompt; model? }>;
};
```

没有 `maxSteps` / `maxToolCalls` / `turnLimit` 一类字段，`profiles[]` 也没有按角色覆盖预算的入口。

**② `alma config list` 全量输出里没有相关键。** 实际键集合只有 `onboarding` / `general` / `git` / `activityRecorder` / `ui` / `themeConfig` / `chromeRelayAuthToken` 等。

**③ 应用设置表里也没有。** `~/AppData/Roaming/alma/chat_threads.db` 的 `app_settings.settings_data`（2098 字节）里搜不到 `step` / `maxSteps` / `iterations` 相关键。

**④ 结论**：该上限是运行时（agent 循环）里的内置常量，UI、配置文件、CLI 三处都不可达。

## 提案（按优先级）

### P0 — 设置页可配，默认保持现值

- `Settings → Agents` 新增「每次子智能体运行的最大步数」（整数，默认 = 当前内置值，范围建议 10–500）。
- 支持两级覆盖：全局默认 + `profiles[]` 按角色覆盖（例如 `Explore` 类只读角色可以给更小的预算，`developer` 给更大的）。
- 同步进 `api-spec.md` 与配置文件，使 `alma config get agents.maxSteps` 可读、可写。

### P0 — 预算可见 + 临近上限时预警

- Task 卡片（Crew 面板）显示「已用 N / 上限 M」。
- 剩余 20% 与 10% 时向子智能体注入一条系统提示（例如「预算即将耗尽，请立即保存进度：先提交已完成的改动，再继续」）。
- 让它**有机会主动收尾**，而不是撞墙后被截断。

### P1 — 触顶行为改成结构化收尾

现在触顶后模型会写一段自由文本总结（质量参差）。建议由运行时注入一条固定指令：「预算耗尽。请输出：① 已修改的文件清单 ② 未完成项 ③ 建议的下一步」，并**确保工作树改动不被丢弃**（这一点现状已经做到了，值得保持）。

### P1 — Task 工具支持单次覆盖

`Task` 增加可选参数 `maxSteps`，允许主控为某一个大任务单独放宽预算，而不必改全局设置。

### P2 — 与 fast mode 解耦

如果 `subagentFastMode` 目前会间接影响可用步数，请在文档里写明或解耦；用户会误以为「快」只影响模型选择。

## 验收标准

1. `Settings → Agents` 出现该配置项，默认值与现值一致；改动后 `alma config get agents.maxSteps` 返回新值。
2. 用同一个任务做对比：默认值下在第 N 次工具调用处停止；把它调到 N×2 后，同一任务能走到「提交」并产出 commit hash。
3. 剩余 20% / 10% 时，子智能体的上下文里能看到提示，且它在提示后完成了提交。
4. 触顶时输出包含上述三项固定结构，且工作树改动保留。
5. `Task(maxSteps=...)` 能覆盖全局值，且只影响这一次运行。

## 考虑过的替代方案

- **让智能体自己估算剩余步数**：做不到——预算不对模型可见，任何估算都是猜。
- **把任务拆得更小**：这是用户侧 workaround，不是解法；拆到什么粒度取决于未知的预算，仍然靠试错。
- **提高默认值了事**：能缓解但不能解决「不可见 + 不可控」，且会让简单任务的成本上升。

## 附带建议（与本 issue 弱相关）

`alma status` 与 `alma health` 都不返回应用版本号（`health` 只回 `status/timestamp/name`）。填报 issue 时拿不到 Environment 版本，只能翻安装目录。建议在这两个命令的输出里加 `version` 字段（`alma --version` 也可以）。

---

## English version (short)

**Title:** Subagent runs abort silently at a fixed step budget that is not exposed or configurable

Every `Task` subagent stops mid-work after a fixed number of tool calls, printing only "I hit the step limit mid-implementation". In a 7-lane parallel run today, 4 lanes hit it, all of them right after editing files and before formatting/testing/committing — i.e. the cheapest but last step is always the one lost.

The budget is not reachable from any surface: `settings.agents` in `api-spec.md` has only `enabled` / `allowSubagentDelegation` / `subagentFastMode` / `subagents` / `profiles[]`; `alma config list` has no such key; `app_settings.settings_data` has none either. It is a runtime constant.

Asks, in order: (1) expose `agents.maxSteps` in Settings with per-profile override, default = current value; (2) show "used / limit" on the Task card and inject a warning at 20% / 10% remaining so the agent can commit before it runs out; (3) on exhaustion, force a structured wrap-up (files changed / unfinished / next step) and keep the worktree (the worktree part already works); (4) allow a per-run `maxSteps` on the `Task` tool; (5) document or decouple any interaction with `subagentFastMode`.

Also: `alma status` / `alma health` return no version, which makes filling in an Environment section needlessly hard — please add `version`.
