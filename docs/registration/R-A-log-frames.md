# 车道 R-A（七帧字段接线 + 面板消费 + 调用栈悬停）注册申请

> 任务书：`.local/lanes/T-gap-alignment/r2/R-A-log-frames.md`
> 权威计划：第二轮计划 §一 行 1 / 主计划 E-08 / E-08a / E-19 / E-21 / W2-9 / W4-8

## 结论：`plugin.toml` / `src/lib.rs` / `Cargo.toml` / `contracts/**` 一行都不用动

- 没有新命令、新视图、新设置项、新权限、新依赖。
- 两个新 op（`jump-frame` / `jump-candidate`）是**页面 → 插件**的消息，走
  `handle_panel_message` 的既有 `match op`，不是 `[[contributes.commands]]`。
- `contracts/log-entry.schema.json` 与 `contracts/log-event.schema.json` 里
  `sourceCandidates` / `stackDigest` / `updateCount` / `threadName` / `requestTag` /
  `mapperStatement` / `aggregatedCount` **登记在前**（受 `contract.lock` 保护，本车道未改），
  本车道只是把投影补上。
- 新增的 5 个 i18n 键只在 `src/i18n.rs` 的 `TABLE` 末尾追加；`locales/*.json`
  在主控手上，见下面 §三。

## 一、写集

| 文件 | 改了什么 |
| --- | --- |
| `src/core/log/model.rs` | 新增 `SourceCandidate`（core 自己定义，不依赖 capture 层，字段名即契约的 `file/line/class/method`）；`LogEntry` 新增 `stack_digest` / `source_candidates` / `method_key`（全部 `#[serde(default, skip_serializing_if …)]`，旧数据兼容） |
| `src/core/log/source.rs` | `LineSource` 新增 `request_tag`（agent 的 `rt`，**与 `request_id` 分开存**）；新增 `request_label()`（前缀 id 优先、agent 的 `rt` 补位）与 `fill_from()`（只填空位，不覆盖）；`LogSources::merge()`（按行号就地合并，保持升序） |
| `src/core/log/contract.rs` | `log_entry_to_value` 增投影 `stackDigest` / `sourceCandidates`；`requestTag` 改走 `request_label()`。`LogEvent` 加 7 个可选字段（`#[derive(Default)]`，`..LogEvent::default()` 兼容既有调用），`log_event_to_value` 投影 `updateCount` / `sourceCandidates` / `stackDigest` / `threadName` / `requestTag` / `mapperStatement` / `aggregatedCount`（`c == 1` 不写键：schema 缺省就是 1） |
| `src/core/log/{hibernate,jdbc,mybatis,p6spy,shardingsphere,parser}.rs` | 各 family 的 `LogEntry` 字面量补 `stack_digest: None` / `source_candidates: Vec::new()` / `method_key: None`（解析器不从文本产这三个键） |
| `src/capture/bridge.rs` | `event_log_entry` = 解析 + `merge_event_into_entry`（文本已给的优先，事件的 `u`/`th`/`sd`/`cands`/`mk` 只填空位）；新增 `event_facts`（`c` 经 `event_count()`，恒 ≥1）；`CapturedChunk` 增 `facts: Vec<(usize, RowFacts)>`；`events_chunk` 按同一行偏移收集 facts；`poll_inner` 的 `entries` 计数乘 `event_count()`（E-19：聚合帧不再被当 1 条）；两处 panel 写入改走 `append_text_meta_facts_in` |
| `src/views/log_panel/rows.rs` | 新增 `RowFacts`（七键的每行事实）与 `RowDb::insert_facts/facts`（与 badge 同一 side channel，`shift`/`clear` 同步）；`PanelRow` 增 `stack_digest` / `source_candidates` / `method_key`；`row_of` 把 facts 合进 `LineSource` 并把 `c-1` 累加进 `dedupe_count`；新增 `StackFrame` / `STACK_FRAME_LIMIT(16)` / `stack_frames()` / `frame_target()` |
| `src/views/log_panel/state.rs` | 新增 `append_text_meta_facts_in(key, text, metas, facts)`（`append_text_meta_in` 变成它的空 facts 包装，既有调用点签名不变） |
| `src/views/log_panel/logs.rs` | 新增 `jump_frame_op`（按 row line + 帧下标回读 `sd`，`locate_java_source` 重试；解析不到 → Output 写 E-08a 的「无源码，不可跳转」）、`jump_candidate_op`（按 row line + 候选下标，文件来自行自身 facts） |
| `src/views/log_panel/mod.rs` | 分派 `jump-frame` / `jump-candidate`；`rows_json` 增 `request_tag` / `method_key` / `stack_digest` / `stack_frames` / `source_candidates`；新增 `stack_frames_json()`（帧解析 + 索引解析 + `jar_only`）；`labels` 增 5 条；导出 `RowFacts` / `StackFrame` / `stack_frames` / `frame_target` / `append_text_meta_facts_in` |
| `web/log-panel.html` | 行头 `[调用栈 N]` chip（hover 与 Enter/Space 都能开）+ `#stackHover` 悬停层（≤16 帧，`类#方法:行`；`jar_only` 帧变灰、`title` 说「无源码，不可跳转」、不可点；无 `jump_file` 时列 `source_candidates` 回退）；点击发 `jump-frame` / `jump-candidate`（只带 row line + 下标，**页面从不传路径**）；`renderList` 起始 `hideStackHover()` 清掉过期卡片 |
| `src/i18n.rs` | TABLE 末尾追加 5 键（中英齐全） |

## 二、口径（合入前请核对这五条判断）

1. **`request_tag` 与 `request_id` 并存**（任务书给了二选一）。两条来源不同：`request_id`
   是日志前缀里读到的 correlation id，`request_tag` 是 agent MDC 的 `rt`。显示口径唯一：
   `LineSource::request_label()` = 前缀 id 优先，空则 `rt`；面板 `request_id`、契约
   `requestTag`、历史行共用它，两侧不会给出不同的标签。页面另外收一个 `request_tag`
   原值键，用来区分「日志说的」和「agent 说的」。
2. **聚合计数（E-19）落在两处，不改语句本身**：`poll_inner` 的 `entries` 与面板的
   `dedupe_count` 都按 `c` 计；`LogEntry` 不因 `c` 被复制或改写（一条语句就是一条语句），
   所以复制/导出/契约里的 SQL 不变。
3. **帧跳转的落点用帧自己的行号**：`sd` 帧是 `类#方法:行`，行号是该帧在**自己文件里**的
   执行位置，所以打开 `file` 的 `line-1`；帧没写行号（`0`）时退到索引里的方法声明行。
4. **E-08a 的 `jar_only` 是推导值**：帧的 `类#方法` 在本工程索引里解析不到唯一方法 →
   `jar_only = true`，页面标「无源码，不可跳转」、点击不动作（走 Output 一句话）。
   来源就是「工程里有没有这个类的源码」，所以**索引还没建好的那一瞬也会标 jar_only**，
   与既有 `jump-java` 同一取舍（它同样只认内存索引，点击后才落盘重试；帧点击会重试一次
   `locate_java_source`，重试后仍无才算 jar-only）。
5. **`ff` 键本轮无数据来源**：内嵌 agent jar（2026.12.5）不发 `ff`，N18 换 jar 需用户重批，
   所以 `sourceFrameFallback`（「已按前缀过滤退回帧」）**未实现**，契约里保持缺省。换 jar 后
   只需在 `ws.rs` 解 `ff`、在 `RowFacts`/`PanelRow` 加一个布尔并接到同一悬停层。

## 三、`locales/*.json` 需要主控同步的 5 个键

`src/i18n.rs` 的 `TABLE` 已是权威来源；`locales/*.json` 若要保持一致，请追加：

| key | en | zh-CN |
| --- | --- | --- |
| `view.logs.stack.title` | `Call stack` | `调用栈` |
| `view.logs.stack.hint` | `Click a frame to open its source in this project` | `点任意一帧可跳到它在工程里的源码` |
| `view.logs.stack.jar_only` | `No source in this project — cannot jump (the frame is from a JAR, or the file is outside the project)` | `无源码，不可跳转（帧来自 JAR，或文件不在本工程内）` |
| `view.logs.stack.candidates` | `Source candidates reported by the agent` | `agent 上报的源码候选帧` |
| `view.logs.stack.candidates_hint` | `Used when the project index cannot place the statement` | `工程索引定位不到语句时用这些候选跳转` |

## 四、合入后建议在主控跑的门禁

`cargo fmt --all --check`、`cargo test --lib`（本车道只跑了 `core::log` / `capture::bridge` /
`views::log_panel` / `i18n` / `contract` 五组定向）、`node scripts/check-web-syntax.mjs`、
`node scripts/check-web-contract.mjs`（`jump-frame` / `jump-candidate` 已出现在
`log_panel/mod.rs` 的 match 臂里）、`openidea-plugin build`。
