# T-exists-bool-prefix-and-readme-database-capability 开发计划

- 立项：2026-12-11 14:25（UTC+8）
- 来源：官方登记仓 PR [#645](https://github.com/l0ng-ai/openidea-plugins/pull/645) 维护者 review（OWNER，CHANGES_REQUESTED，2026-12-11T06:18Z），两项 P2
- 目标：修掉 review 指出的两个问题，发正式版 `2026.12.12`，更新 PR #645 的 URL/sha 后再请复核

## 1 问题（已只读核实）

### P2-1 两参数 `exists`/`notExists` 丢布尔前缀

- 现象：`new QueryWrapper<UserDO>().exists(false, "select 1 from audit")` 被解析成 `flag: None`，输出 `WHERE EXISTS (...)`，本该关闭的条件被当成无条件存在。
- 根因：`src/analyze/fragment.rs:221` 的 `exists_op` 只在 `rest.len() > 2` 时识别并记录布尔前缀；但 `raw_template`（`:496-511`）在 `args.len() >= 2 && is_condition_prefix(first)` 时也会跳过首参。两参数时两条路判定不一致——模板跳过了布尔首参，flag 却没记。三参数（带绑定值）两条路都认，所以对照通过。
- 证据：维护者离线定向 exists 测试 7 通过 1 失败，失败正是两参数独立回归；三参数带绑定对照通过。已读源码确认根因属实。

### P2-2 README 与实现冲突

- 现象：`README.md:86` 写「`sqlv_explain` 只格式化调用方提供的计划，从不执行 SQL」，但实现里 `src/mcp/handlers/explain.rs:191-282` 的 `execute=true` 分支会选已连接数据源，经 `src/execute/host_explain.rs:237-240` 调 `database_execute_query` 执行包装后的 EXPLAIN；另有显式 connection 的 sidecar 路径。
- 根因：数据库能力接线后 README 没同步，权限表也没解释高风险 `database.query`。
- 要求：按登记仓 listing rules，在 README 解释 `database.query`、触发条件/数据源选择、拒绝授权时行为，把「只格式化/从不执行」改成实际的两种模式；manifest reason 不能替代 README。

## 2 修法

1. **exists 布尔前缀**：让 `exists_op` 与 `raw_template` 的判定统一——两参数（bool + 模板）也识别并记录 flag，覆盖 `exists`/`notExists` 的 true/false/运行期条件、有/无绑定值组合。不动三参数既有行为。
2. **README**：改正 `sqlv_explain` 描述（格式化模式 vs `execute=true` 宿主已连接源模式 vs 显式 connection sidecar 模式），权限表补 `database.query` 说明与拒绝授权行为。

## 3 验收判据

- 新增守卫：两参数 `exists(false, "sql")`/`notExists(false, "sql")` 保留 flag 且 `default_off` 生效；true/false/运行期条件；有/无绑定值；三参数回归不退化。
- 全量门禁：`cargo fmt --all --check`、`cargo test --lib`、`cargo clippy --all-targets -- -D warnings`、web syntax/contract、`openidea-plugin build`/`check`、`check-version-format.sh`、`release-preflight.sh`。
- 反向验证：把修复改坏一处，确认新守卫恰好红；还原复绿。
- 真机 CDP：`node scripts/cdp-e2e.mjs --launch --prepare` 8/8 PASS。
- 发版：`2026.12.12` 正式版，tag 双端，CI `release.yml` 三 job 全绿，三方 sha256 一致，端到端 market 索引拉包实算匹配。
- PR #645：分支 `add-mpsv-2026.12.11` 更新为 2026.12.12 条目 + 新 sha（或按维护者要求同 PR 追加），回复 review 说明两项已修。

## 4 边界

- 不改上游 IntelliJ 仓、demo 仓。
- 不提新的市场 PR，只更新已有 PR #645。
- `update/update.json`（用户本人维护）不动。
- about.buildNumber 里的 engine 摘要不动。
