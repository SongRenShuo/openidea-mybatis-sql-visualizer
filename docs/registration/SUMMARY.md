# 注册汇总（最终清单）

本文件是 `plugin.toml` / `src/lib.rs` 的**单点事实快照**，由主控在合并全部车道后核对生成；
分车道的申请原文仍在同目录 `L1.md`~`L15.md`。注册是按依赖分三次落地的（基础层、MCP、捕获），
本文件把终态收拢到一处，避免读者在多个提交间拼装。

## 清单计数（`openidea-plugin check .` 的读数）

| 项 | 数量 | 内容 |
| --- | ---: | --- |
| commands | 13 | render-xml / check-sql / perf-advice / generate-crud / rollback-plan / render-log / capture-start / capture-stop / capture-status / capture-poll / capture-open-log / open-logs / open-workbench |
| views | 2 | `sqlv-logs`（bottom，代码渲染）、`sqlv-workbench`（right，包内 web 页） |
| settings | 4 页 | `settings/{ui-actions,sql-preview,sql-log,engine}.json`，45 项；入口名 `MyBatis SQL Visualizer` |
| documentIndexers | 1 | extensions `xml`、`java` |
| providers | 4 | definition+line-markers（xml/java）、injections（xml）、inlay-hints（xml/java）、diagnostics（xml/java） |
| mcpTools | 11 | `sqlv_render_sql` / `render_logs` / `check_sql` / `perf_advice` / `crud_sql` / `rollback_plan` / `reverse_sql` / `mapper_check` / `history_search` / `schema_context` / `explain` |
| markerIcons | 3 | mapper / statement / resultmap（亮暗各一） |
| fileIcons | 1 | `*Mapper.xml`、`*mapper.xml` |
| menus | 1 | `projectView.context` → `capture-open-log`（选中文件路径即参数） |
| javaAgents | 1 | `agent/mps-sql-agent.jar`，`args=port=17890,stackFrames=24`，`vmOptions=-Dmpsv.capture.transport=ws` |

## 能力

| 能力 | 级别 | 为什么需要 | 拒绝后的降级 |
| --- | --- | --- | --- |
| `project.read` | required / low | 读 mapper、Java 源码、日志 | 无法工作 |
| `events` | required / low | 收 `websocket-ready` 唤醒捕获端 | 只剩日志文件路径 |
| `clipboard` | optional / medium | 面板与工作台复制/导出 | 复制/导出按钮失效 |
| `process:java` | optional / high | 启动钉版本引擎 jar（sha256 校验） | 纯文本模式 |
| `net:127.0.0.1` | optional / medium | 连 agent 的 loopback 捕获 socket | 只剩日志文件路径 |
| `java.agent` | 由 manifest 派生 / high | 注入 Application / Spring Boot / JAR 配置 | 不注入，其余可用 |

## 导出（`register_plugin!`）

`views`、`indexing`、`providers`、`injections`、`inlay_hints`、`diagnostics`、`mcp`。

## 依赖与许可

直接依赖只有 `serde` / `serde_json`（MIT/Apache-2.0）与 `openidea-plugin`（tag `v0.1.58-nightly.20261205`，
插件 API 1.21；本仓 2026-12-06 随宿主 nightly 抬上来，上一档是 `v0.1.57` / 1.20）。**1.21 目前只在 nightly**：
`v0.1.58` 正式版未发，`^1.21` 的包在 0.1.57 正式版宿主上加载不了，所以 `2026.12.6` 暂不发行，等正式版 tag 出来再发。
引擎 jar **不入库**：只钉 `engine/ENGINE_VERSION`（版本）与 `engine/ENGINE_VERSION.sha256`。
agent jar **入库**（2026-12-01 更正，此前这里写成「不入库」）：`agent/mps-sql-agent.jar` 是
`plugin.toml` 的 `javaAgents[].path` 指向的那份二进制，版本与 sha256 钉在 `agent/AGENT_VERSION`，
用 `scripts/sync-agent-jar.sh` 从 IntelliJ 仓复制并重钉，`--check` 在 CI 里守这条钉值。
`NOTICE` 记 JSqlParser（Apache-2.0 分支）与 ASM（BSD-3-Clause）。
（L15 已落地：引擎 jar 内含 PostgreSQL JDBC 42.7.1（BSD-2）与 mssql-jdbc 12.4.2（MIT），
NOTICE 第 4 条已记；MySQL 驱动因 GPL 仍不引入。）

## 复读命令

```sh
export PATH="/c/Users/USER/.cargo/bin:$PATH"
openidea-plugin check .        # 应打印上表计数并 ok
cargo test --lib               # 704 passed / 1 ignored
cargo test --test cases_parity # 150 例（144 绿 + 6 白名单）
```

> 上面的计数与测试条数是 2026-11-25 首版注册时的快照，**此后各车道陆续加过命令 / 视图 / MCP 工具 / 设置项，
> 早已不是现行读数**；要看现在登记了什么，以 `plugin.toml` 与 `openidea-plugin check .` 的实际输出为准。
> 本文件只在依赖行上跟到了当前基线（2026-12-06），其余表格没有重新生成。
> 另注：nightly release 不附 CLI 资产，`openidea-plugin check .` 要先从同 tag 源码构建 CLI 才跑得起来。