# R-F 登记（语义四项 + 方言/性能两条，主控代写）

车道 `lane/R-F-semantics`（子智能体 3h02m 跑完，步数用尽没来得及写本文件；以下按其回报
原样落盘）。合并提交 `428ad51`（5 个车道提交：`9a3d394` W2-5、`bb51ca9` C-62、
`e9dc9c3` C-63、`dc77e7f` W2-14、`bbf30cc` C-44）。

## 1 逐项状态

| 项 | 状态 | 读数 |
| --- | --- | --- |
| W2-5 `param_limit_exceeded` | ✅ | `core::perf` 75 passed；`cases_parity` 3 passed；语料 415 行 |
| C-62 预览方言证据推断 | ✅ | `commands::preview_sql` 57 passed；`core::dialect` 36 passed |
| C-63 Oracle ROWNUM 形态 | ✅ | `core::dialect` 36 passed；`commands::preview_sql` 57 passed |
| W2-14 `file_tail` 接生产调用方 | ✅ | `capture` 268 passed；`commands::capture_open_log` 17 passed（+4 例） |
| C-44 helper 链递归展开 | ✅ | `analyze` 270 passed（+3 例）；`cases_parity` 3 passed |

## 2 口径与限制

* **W2-5**：`contracts/vocabulary.json` 未动（`contract.lock` 指纹保护）；`param_limit_exceeded`
  在契约里仍标「原版独有」——去标注需 ORIG 契约 + 重 vendor（本轮不做）。DM/KingBase 的 1000
  按原版 `UNVERIFIED_LIMIT_DIALECTS` 标 `verified:false` → `Warn` +
  `perf.param_limit_exceeded_unverified`。未加 regex 回落键（本仓无 regex 回落路径）。
* **C-62**：证据三档（`connected_data_sources` driver → 唯一 `databaseId` 变体 → 设置项）；
  矛盾/被拒/无渲染方言一律回落设置项；**未读 `dialect.mode`**。
* **C-63**：**没有**加 `PaginationStyle::OracleRownum` 第五变体（`src/core/xml/intercept.rs:347`
  的 `pagination_clause` 是穷尽 match，不属本车道）；改为独立模块 `core/dialect/oracle_limit.rs`
  （`OracleLimitShape`，fail-closed），并在 `preview_sql` 的 `model.notes` 追加
  `dialect.oracle_limit_rownum_unprobed` 提示。
* **W2-14**：首次调用仍整读（行为不变）；同一窗口再次调用同一路径且面板仍持有上次内容时走
  `file_tail::TailState` 增量 + `log_panel::append_text_in`；文件缩短（轮转）退回整读；
  跟随表按 `WaitKey` 分窗。未做 `host::schedule` 定时器（跟随由重复调用驱动）。
* **C-44**：`tests/cases_parity.rs` 的 wrapper 用例无 Java 文档 / caret，helper 展开在对拍里
  触发不到 → 未追加 `cases.jsonl` 用例，以 `analyze::sources` 单测覆盖（正例 + 环 + 参数名不符）。

## 3 跨车道请求（未做，留档）

1. `src/core/xml/intercept.rs:347` 的 `pagination_clause` 加 `OracleRownum` 分支后，才可把
   `oracle_limit` 接进 `render_limit`；
2. `contracts/vocabulary.json` + 重 vendor 才能去掉 `param_limit_exceeded` 的「原版独有」；
3. `tests/cases_parity.rs` 需支持带 Java 文档的 wrapper 用例才能给 C-44 上语料对拍。
