# Issue 草稿：派生能力（java.agent）无法带插件自己的用途说明

状态：**已修复 [openidea#7088](https://github.com/l0ng-ai/openidea/issues/7088)**（`closed / completed`，
2026-11-30）：上游按方案 A 实现（PR [#7101](https://github.com/l0ng-ai/openidea/pull/7101)，合并于 `8ac194c`），
**已进 `v0.1.57` 正式版**（2026-12-03 05:59Z，`compare/8ac194c...v0.1.57` behind_by=0）。本仓已按文末
「上游处置」与计划文档 §五 补上 `java.agent` 的 reason。
证据基线：OpenIDEA 0.1.56（`v0.1.56`，插件 API 1.19），本仓 `2026.11.30-beta.2`
相关：`[capabilities.reasons]` 是 API 1.19 的新面（#6830），本仓已按它给 8 个能力写了说明
截图：`assets/java-agent-permissions.png`（Permissions 页里 `java.agent` 只有宿主说明，没有「插件说明：」）

## 现状

插件在 `plugin.toml` 里声明：

```toml
[[contributes.javaAgents]]
path = "agent/mps-sql-agent.jar"
args = "port=17890,stackFrames=24"
vmOptions = ["-Dmpsv.capture.transport=ws"]
```

宿主据此派生可选高风险能力 `java.agent`。但 `[capabilities.reasons]` 写这一项会被**直接拒绝**：

```text
error: InvalidInput: plugin.toml: capabilities.reasons: "java.agent" is not under `required` or `optional`
```

校验位置：`crates/ide-extension/src/manifest.rs:396`（0.1.56 与 main 相同）：

```rust
if !self.capabilities.required.contains(&cap) && !self.capabilities.optional.contains(&cap) {
    return Err(format!("capabilities.reasons: {key:?} is not under `required` or `optional`"));
}
```

而 `java.agent` 又**不允许**出现在 `required` / `optional` 里（`manifest.rs:434` 明确要求移除）。
结果：`java.agent` 在授权对话框与「设置 › 插件 › Permissions」里**只能显示宿主生成的通用说明**
（`Run code inside the Java applications you start; JVM options: …`），插件无法补一句「这个 agent
到底做什么、拒绝后还能用什么」。

同一页面里其他能力都显示「插件说明：…」（`docs.rs::explain_capabilities` 按能力 id 查表），
只有 `java.agent` 这一项空着，观感上是漏了一行，用户会以为插件没写。

## 期望

两种任一即可：

- **A（推荐）** `[capabilities.reasons]` 接受**派生能力**的键：`explain_capabilities` 本来就按
  `cap.id` 查表，派生能力已经在 `CapabilityInfo` 列表里（`preview_install` 的
  `set.capabilities` 分支），只需放宽 `manifest.rs:396` 的归属校验（例如允许
  `Capability::JavaAgent`，或统一按「声明过或派生得到的能力」判断）。
- **B** 给 `[[contributes.javaAgents]]` 加可选 `description`（或 `reason`）字段，同样走
  `locales/<tag>.json` 翻译，显示在该能力的宿主说明下方。

## 影响面

- 只影响**有派生能力**的插件（目前是 `java.agent`；`contributes.javaAgents` 是 API 1.10 起的高风险面）。
- 不写 reasons 的插件行为不变；`needs_api("capabilities.reasons", 19)` 的档位不需要动（A 案），
  B 案需要新 API 档位。
- 本仓的降级：目前只能把 agent 的用途写进 README 与插件长描述，Permissions 页那一行仍是宿主通用说明。

## 兼容与降级

A 案是纯放宽校验，旧清单照常解析；B 案给 `Decl` 加 `#[serde(default)]` 字段，旧清单不受影响。

## 复现

1. 任一插件按上面的 `[[contributes.javaAgents]]` 声明 agent；
2. `plugin.toml` 加 `[capabilities.reasons]` 的 `"java.agent" = "…"`；
3. `openidea-plugin check .` → 上面的 `InvalidInput`。

## 上游处置（2026-12-01 回读）

- issue `closed / completed`，`closed_at` 2026-11-30T19:26:12Z。维护者回复：已在 #7101 修复，
  **采用方案 A**，不需要新的 API 版本，`engines.openidea = "^1.19"` 即可，**下个版本生效**。
- PR [#7101](https://github.com/l0ng-ai/openidea/pull/7101)「fix(plugins): let capabilities.reasons
  explain capabilities a contribution brings」，merge commit `8ac194cf50b1858ca958dfe89f0990c59b669146`
  （2026-11-30T19:26:10Z）。只改 `crates/ide-extension/src/manifest.rs`（+27/−2）与中英
  `docs/*/plugins/capabilities.mdx`。
- 实现细节：新增 `Manifest::derived_capabilities()`，按贡献点列出派生能力——`javaAgents` → `java.agent`、
  `documentIndexers` → `project.read`；`reasons` 的归属校验从「在 required/optional 里」放宽为
  「在 required/optional 里**或**来自贡献点」，错误文案同步加上 `nor comes from a contribution`。
  没有 `javaAgents` 声明却给 `java.agent` 写说明**仍会被拒**。显示侧不变
  （`explain_capabilities` 本来就按 `cap.id` 查表），翻译照旧走 `locales/<tag>.json`。
- **未进 `v0.1.56`**：该 tag 发布于合入前，本机 CLI/宿主 0.1.56 跑 `check` 仍报旧文案
  `is not under required or optional`，所以本仓暂不加这条 reason。
- 本仓后续（步骤与现成文案见 `docs/开发计划/20261129-1925-平台跟进与发版收口-开发计划.md` §五）：
  等含 #7101 的版本发布 → 用 `scripts/upgrade-plugin-api.sh` 抬 CLI/SDK tag（API 仍是 1.19）→
  在 `[capabilities.reasons]` 补 `"java.agent"`、`locales/*.json` 补译文 → 跑 `check` 与 locales 键集测试。
