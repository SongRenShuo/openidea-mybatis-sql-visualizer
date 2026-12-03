# 提交稿：T8-1 `database.execute` / `database.explain`

> 状态：待发送（2026-12-03 起草）。目标仓 `l0ng-ai/openidea`。证据基线 `main` `304674d0`（2026-12-02 16:01:25Z，插件 API 1.20）。
> 完整提案（证据表、只读判定、测试矩阵、开放问题）：`docs/upstream/T8-1-database-execute.md`
> 后续：上游已接受并标记 `planned`（#7577），能力名定为 `database.query`；本文保留提交时的原文，名称差异见提案文末「上游处置」。

## 标题

[Feature] 插件 API：给 database 增加只读 execute / explain 通道（显式确认 + 硬上限）

## Problem

插件能把 MyBatis 语句渲染成 SQL，却无法验证它在真实库上的执行计划，也无法预览只读结果。

1.20 的 `database` 接口有 6 个函数：`upsert-source` / `remove-source` / `sources` / `set-credential` /
`connect`，以及 1.20 新增的 `describe-table`。`describe-table` 只读表结构，注释明确它
「never connects a source, returns credentials/rows, or executes caller SQL」（`wit/database.wit:68-71`）。
整个接口没有任何执行或 EXPLAIN 入口。

宿主内部其实已经具备这两件事：`DbManager::execute_from`（`crates/ide-db/src/lib.rs:1945`）、
`DbManager::explain`（`crates/ide-db/src/lib.rs:2044`），渲染进程侧的 `db_execute` / `db_execute_stream` /
`db_explain`（`crates/ide-host/src/ops/db.rs:498`、`:585`、`:439`）也在用；只是没有任何一条路径通到 WIT。

结果是插件只能自带 Java/JDBC sidecar：重复实现驱动管理、凭据读取、方言识别与取消，还拿不到 IDE
已建立的连接和它的只读会话设置。这是插件 API 的暴露缺口，不是 IDE 能力缺口。

## Proposed solution

新增独立接口 `database-query`（不往已发布的 `database` 记录里加字段），package 升一个 minor：

```wit
package openidea:plugin@1.21.0;

interface database-query {
    use workspace.{project};

    record result-column { name: string, type-name: string }
    record query-result {
        statement: string,
        columns: list<result-column>,
        rows: list<list<option<string>>>,
        affected: option<f64>,
        has-more: bool,
        skip: u32,
        returned-bytes: u64,
        truncated: bool,
        elapsed-ms: f64,
        execution-ms: f64,
    }
    record plan-property { name: string, value: string }
    record plan-node {
        parent: option<u32>,
        operation: string,
        params: string,
        properties: list<plan-property>,
    }
    record execute-options {
        skip: u32,
        max-rows: u32,
        timeout-ms: u32,
        schema: option<string>,
    }

    /// Runs exactly one read-only statement on a plugin-owned source.
    /// The host asks the user to confirm before it runs.
    execute: func(project: borrow<project>, source: string, statement: string, options: execute-options)
        -> result<query-result, error>;
    /// Explains exactly one read-only statement without running it.
    /// The host builds the dialect EXPLAIN text itself.
    explain: func(project: borrow<project>, source: string, statement: string, schema: option<string>)
        -> result<list<plan-node>, error>;
}
```

新能力 `database.execute`，建议 high 风险、optional。拒绝时插件回落到 sidecar 或纯静态分析。

只读与安全规则（宿主侧执行，插件无法绕过）：

1. 单条语句；`execute` 只放行 `SELECT` / `WITH`，`EXPLAIN` 一律走 `explain` 函数。
2. 拒绝 data-modifying CTE、`SELECT ... INTO`、`FOR UPDATE` / `FOR SHARE`、任何 DDL、`SET` / `SHOW` /
   `PRAGMA` / `COPY` / `CALL` / `EXEC`，以及多语句。
3. 每次执行弹宿主确认框；插件拿不到「已确认」开关。
4. 行数 / 单元格 / 总字节 / 超时都在宿主侧截断：默认 200 行、硬上限 1000 行、单格 64 KiB、总量 4 MiB、
   默认 15 s / 硬上限 30 s。
5. 第二道防线是数据库会话级只读（PostgreSQL `default_transaction_read_only`、MySQL
   `SET SESSION TRANSACTION READ ONLY`、SQLite `PRAGMA query_only` 等）；SQL Server 没有等价设置，
   需在文档中注明缺口。
6. 结果与错误文本都不含密码或连接串；错误在宿主侧脱敏。

## Acceptance criteria

- [ ] `execute` 对单条 `SELECT` 返回列名、类型、行、`has-more` / `truncated` / 耗时；NULL 用 none 表示。
- [ ] `execute` 拒绝 `INSERT` / `UPDATE` / `DELETE` / `CREATE` / `DROP` / `TRUNCATE` / `MERGE` / `CALL` /
      `SET` / `SHOW` / `PRAGMA` / `COPY`，以及 `SELECT 1; DROP TABLE t` 这类多语句。
- [ ] `WITH d AS (DELETE FROM t RETURNING *) SELECT * FROM d`、`SELECT * INTO t2 FROM t`、
      `SELECT * FROM t FOR UPDATE` 全部拒绝。
- [ ] `explain` 自己拼 EXPLAIN，永不 `ANALYZE`；调用方传入 `EXPLAIN ...` 直接 `invalid`。
- [ ] SQLite / PostgreSQL / MySQL / SQL Server / ClickHouse / Oracle 各返回至少一个计划节点，根节点
      `parent = none`；自定义 JDBC 返回 `invalid`。
- [ ] 拒绝确认时不触达连接池；接受后只执行一次。
- [ ] 慢语句在硬超时内返回 `timeout` 并丢弃连接；取消返回 `cancelled`。
- [ ] 未授予 `database.execute` 时返回 `denied`；插件降级为纯分析，不把「没有结果」显示成「没有问题」。
- [ ] `tests/api/released/` 快照与 `tests/wit_coverage.rs` 更新；SDK 的 `wit/` 副本同步。

## Alternatives

1. **把 `execute` / `explain` 直接并入现有 `database` 接口**：可行，能力名 `database.execute` 不变；
   本文选独立接口只是便于整体评审与单一能力门。
2. **维持 sidecar 现状**：已否决。重复实现驱动与凭据、拿不到 IDE 连接和只读会话，且用户要额外授权
   `process:java`。
3. **直接暴露通用 SQL 控制台**：已否决。写语句、DDL、事务与结果集编辑的风险面不可控。