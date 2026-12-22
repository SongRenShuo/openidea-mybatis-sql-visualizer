# R-C 登记（G1：三条一次性引导 + feedback 入口 + 设置台账收口）

车道 `lane/R-C-onboarding`（子智能体两次都卡在读代码阶段、0 提交，第二次因 API 连接中断失败），
**由主控接手在集成分支上直接实施**。提交 `87d5252`。

## 1 做了什么

| 项 | 文件 | 读数 |
| --- | --- | --- |
| 三条一次性引导 | `src/onboarding.rs`（新，约 230 行） | `cargo test --lib onboarding::` **3 passed** |
| 反馈命令 | `src/commands/feedback.rs`（新）+ `plugin.toml` `feedback` + About 动作 | `cargo test --lib commands::feedback` **3 passed** |
| 三条设置转「已实现」 | `src/settings.rs`、`settings/ui-actions.json` | `UNAVAILABLE_COUNT` 46 → **43** |
| 设置台账收口 | `src/settings.rs` `PREVIOUSLY_UNNAMED` | 80 → **51** 条（删 27 条已有人读 + 补 2 条真零读取） |
| 守卫侧差额清空 | `tests/settings_reality.rs` | `UNREAD_UNLISTED` → `&[]`，台账下限 70 → 50 |
| i18n | `src/i18n.rs` 13 键 + `locales/*.json` 标题/组名 | `cargo test --lib i18n` **11 passed** |

## 2 三条引导的口径

* `ui.onboardingAnchorTip`：`file-opened` 事件 → 路径像 mapper XML / Java 源才提示，按钮
  `preview-sql @<path>`。判据只看路径（不读文件），见 `looks_previewable`。
* `ui.firstCaptureGuide`：`capture-poll` 拿到 `report.entries > 0` 的那一次提示，按钮 `open-logs`。
* `ui.dialectTip`：`preview-sql` 落到兜底方言（`dialect.default` 为空）时提示，无按钮
  （改方言的入口只有设置页，通知按钮只能跑命令）。
* 三条都「提示过一次就记」：`host::storage` 前缀键 `onboarding.`，**一个进程只读一次**
  （`storage::keys` 一次取回），内存缓存；通知被拒（`notify_with_actions` 返回 Err）时**不记账**。
  `host::notify` 无返回值，那一条无条件记账——否则每次预览都弹。

## 3 平台约束（写进了 `docs/LIMITS.md` §42 之外的一条事实）

`feedback` 用 `host::open_url`（无能力要求）+ `host::copy_to_clipboard`（已声明的 `clipboard`）。
正文只带版本、`MPV-Build`、`dialect.default` 与两段空模板，**不带**任何工程路径、SQL 或设置值。

## 4 待真机确认

* 宿主的 `file-opened` 是否真的在打开文件时推送（CDP 走查里点一个 mapper XML 验证）；
* 通知按钮 `preview-sql @<path>` 的参数形态在真机里能否直接渲染（单测只证明了参数拼法）。
