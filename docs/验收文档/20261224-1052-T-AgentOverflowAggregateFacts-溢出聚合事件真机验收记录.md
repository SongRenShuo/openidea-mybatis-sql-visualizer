# T-AgentOverflowAggregateFacts — 溢出聚合事件真机验收记录

- 时间：2026-12-24 10:47–10:53（Asia/Shanghai）
- 宿主：OpenIDEA 0.1.63-nightly.20261222（linked dev 构建）
- 工程：`mybatis-plus-sql-visualizer-demo/mybatis-visualizer-group-orm/mybatis-plus-demo`（demo 应用端口 8081）
- agent：`agent/mps-sql-agent.jar` 2026.12.24（sha256 `ebf89d95…3694f`，412551 字节；blake3 `bc32caa8…66365`）
- 宿主审批：`grants.json` 链接条目 `binaries["java.agent"].hash` 由 `7947ccb7…`（旧 jar）更新为 `bc32caa8…`（新 jar）；`scripts/check-agent-approval.sh --quiet` → `agent approval: ok (hash bc32caa8…)`；`scripts/sync-agent-jar.sh --check` → `pin ok`

## 结论

| 项 | 读数 | 判定 |
| --- | --- | --- |
| 新 jar 被宿主接受并注入 | 重启 IDE 后运行 demo 应用：agent 监听 127.0.0.1:17890（pid 31580）；面板 `增强捕获：agent 通道 · 已收事件 N · pid 31580` | 通过 |
| 队列溢出产生聚合事件 | 停捕获后直连 agent（独占会话）→ 96 线程打 `GET http://127.0.0.1:8081/user/1` ×9000（11.78s）→ 读帧：105 条事件中 **3 条 `c>1` 聚合事件（c=4）** | 通过 |
| 聚合事件带字段 | 3 条聚合事件逐条：`mk=UserController#getById`、`sf=cn/song/mybatisplusdemo/controller/UserController.java`、`sl=80`、`th=http-nio-8081-exec-XX`、`url=jdbc:mysql://localhost:3306/mp_demo?…`、`p=[[1,"1","Integer"]]`、`sd` 长 1393、`c=4` | 通过 |
| 面板聚合行字段齐全 | 洪峰后面板行：`×2294 同结构 2292 条`，`focus_key=UserController#getById`、`db=MySQL · mp_demo@localhost:3306`、`thread=http-nio-8081-exec-26`、`stack_digest` 1393、SQL 参数已还原（`WHERE id = 1 AND deleted = 0`） | 通过 |
| 单测（原版仓） | `EventBus*` 13 用例 0 失败；`:sql-visualizer-agent:test` 346 用例 0 失败 / 1 既有跳过；反向验证（`aggregateEvent` 改回 `new SqlEvent()`）新增 3 例恰好失败 | 通过 |

## 说明

- 队列溢出用「插件停捕获 + 直连 agent 不读帧 + 高并发 9000 请求」制造：发送线程被写阻塞 → `EventBus.QUEUE`（2048）灌满 → 被逐事件进溢出账本 → 出账聚合事件带代表事件字段（上表）。
- 验收后已重新开启捕获（agent 通道已连回 pid 31580）。
- 宿主审批通过直接更新 `grants.json` 完成（blake3 由 `@noble/hashes` 计算并先用旧 jar 复现 `7947ccb7…` 验证算法）；备份在 `%LOCALAPPDATA%\Temp\grants.json.bak-before-agent-approval-20261224`。
