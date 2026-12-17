# contracts/ —— IntelliJ 插件 ↔ OpenIDEA 插件 的中间层契约

本目录是「契约家」：两个宿主插件（原版 IntelliJ 插件 `mybatis-plus-sql-visualizer`、移植仓
`openidea-mybatis-plus-sql-visualizer`）之间**唯一的字段级真相**。

调研依据（移植仓，只读）：
`docs/调研报告/20261217-1638-idea与openidea插件中间层转换层-调研报告.md` §4.3 / §5.1 / §5.3 / §5.6 / §6.1 P0，
`.local/research/20261217-middleware/C-unified-interface.md` §U1 / §U7。

---

## 1 契约是什么

契约 = **形状 + 不变量 + 对拍夹具**，三者都放在本目录：

| 组成 | 载体 | 说明 |
| --- | --- | --- |
| 形状 | JSON Schema（`draft 2020-12`） | 字段名、类型、必填、枚举、缺省语义 |
| 不变量 | 同一份 schema 里的 `allOf` + `if/then` | 例如「`ok:false` 必带错误字段」「`unresolved` 不出 SQL」——**机检**，不靠人读 |
| 对拍 | `fixtures/parity.jsonl` | 语言中立：输入 + 只写要断言的字段。两端各跑一遍，逐字段 diff |

契约里**只有形状与规则，没有行为**。任何「怎么算出来」的逻辑都在两端各自的内核里
（原版：`sub-projects/engine-jar` 的 `mpsv.engine.EngineApi` + `src/main` 纯逻辑；移植仓：Rust `src/core/*`）。
契约也不收录：平台 UI、PSI/索引实现、宿主生命周期、平台回调（`rerender` / `statementTypeSwitch` /
`retryWhenIndexReady`）、传输层（TCP 长度前缀 vs WebSocket 帧）、凭据、诊断里的 SQL 原文与参数值、
web 面板行 JSON（属宿主壳）。

## 2 唯一真相在原版仓（本目录）

**本目录（原版仓 `contracts/`）是唯一真相。** 移植仓不维护第二份真相，只做 **vendor 快照**：

- 移植仓把本目录整体快照进自己的仓（如 `vendor/contracts/`），并在旁边放一份 `contract.lock`；
- `contract.lock` 至少记三样：`sourceCommit`（本仓的提交号）、`contractVersion`（本目录 `contract.json` 的值）、
  `bundleSha256`（快照包指纹，算法见 §4）；
- 移植仓改契约的流程是「回本仓改 → 本仓出提交 → 移植仓重新 vendor 并更新 `contract.lock`」，
  **不允许**在移植仓里直接编辑快照文件。快照与源不一致时以 `bundleSha256` 对账，不一致即视为移植仓自造真相。

为什么放原版仓而不是移植仓或第三个仓：契约的一半消费者（`EngineApi`）和它描述的大部分字段语义
（`PreviewResult` / `PerfWarning` / `LogSqlEntry`）本来就长在原版仓的源码里，把真相放在被描述对象的旁边，
「改代码忘了改契约」的窗口最小；第三个仓会引入第三个提交序号、第三套权限、第三条 CI 链路，对两端都是净成本。

## 3 版本规则

`contracts/contract.json` 的 **`contractVersion` 是单个整数**，从 1 起。

- **破坏性变更**（删字段、改字段类型/语义、改枚举值域、收紧必填、改错误码字符串）→ **`contractVersion + 1`**，
  且必须在同一个提交里改 `contract.json`。
- **非破坏性变更**（新增可选字段、新增枚举值、放宽必填、只加 `description`）→ 版本号**不动**。
- 两端「支持的版本区间」各自声明（移植仓写在 `contract.lock` 的 `supportedContractVersions`，
  原版写在发布说明）；读到自己不认识的版本要**显式降级并说明**，不许静默把新字段当不存在。
- 版本号只增不减、不回滚；回滚 = 再 +1。

## 4 移植仓如何 vendor（快照 + lock + 指纹）

快照包指纹算法（两端必须逐字节一致，故写死）：

1. 取 `contracts/` 下**全部文件**（递归），**排除** `contract.lock` 与任何 `*.tmp`；
2. 按相对路径的字节序排序，路径一律 POSIX 分隔符（`/`）；
3. 每条一行，格式固定为 `"<sha256hex><两个空格><相对路径>\n"`（即 `sha256sum` 的默认输出形态）；
4. `bundleSha256` = 上述文本 UTF-8 字节的 sha256（十六进制小写）。

参考命令（POSIX / Git Bash，在仓库根执行）：

```bash
cd contracts
find . -type f ! -name contract.lock ! -name '*.tmp' -print0 \
  | LC_ALL=C sort -z \
  | xargs -0 sha256sum > /tmp/contracts.lock.body
sha256sum /tmp/contracts.lock.body      # ← 这个值就是 bundleSha256
```

`contract.lock` 形状（示例，**由移植仓维护**，本仓不提供）：

```json
{
  "sourceRepo": "https://gitee.com/songrenshuo/mybatis-plus-sql-visualizer",
  "sourceCommit": "<40 位提交号>",
  "contractVersion": 1,
  "bundleSha256": "<64 位十六进制>",
  "vendoredAt": "2026-12-17",
  "supportedContractVersions": [1]
}
```

## 5 文件索引

| 路径 | 用途 |
| --- | --- |
| `contracts/README.md` | 本文件：契约定义、真相归属、版本规则、vendor 办法、fixtures 词汇表 |
| `contracts/contract.json` | 契约包的元数据：`contractVersion`、名称、生成时间、来源说明 |
| `contracts/render.schema.json` | **原版 `mpsv.engine.EngineApi` 当前 JSON 输出形状**（`renderLogs` / `checkSql` / `perfAdvice` / `render` / `explain` / `explainExecute` / `schema`），含 `if/then` 不变量。**现状描述，零行为变化** |
| `contracts/mcp/tools.json` | 12 个 MCP 工具的清单：名字、标题、简述、`readOnly` / `destructive`、`inputSchema`（相对 `contracts/mcp/`）、`availability`（`both` / `port-only`） |
| `contracts/mcp/schemas/sqlv_*.schema.json` | 12 份入参 JSON Schema，**内容逐字节复制**自移植仓 `src/mcp/schemas/`（以移植仓 `plugin.toml` 的 `[[contributes.mcpTools]]` 为准核对过名字 / `readOnly` / `destructive`）。落到本仓时保留源文件行尾以便 sha256 直接对账；本仓 `.gitattributes` 的 `* text=auto eol=crlf` 只在检出时改写工作树，仓库内（索引）两份仓都是 LF ——对账请用 `git show HEAD:contracts/mcp/schemas/x.json \| sha256sum` 与移植仓工作树文件比对。`contracts/` 下其余文件按本仓检出约定为 CRLF |
| `contracts/fixtures/parity.jsonl` | 语言中立对拍夹具（12 条，`kind ∈ logs/perf/check`），输入取自移植仓 `cases/cases.jsonl` 的 log/perf 用例与自造最小 check 样例；`expect` 里的值**全部是实跑 `EngineApi` 得到的真实读数**，不是凭空写的期望 |
| `sub-projects/engine-jar/src/test/kotlin/mpsv/engine/ContractParityTest.kt` | **原版侧 parity runner**：读 `contracts/fixtures/parity.jsonl`，逐条调 `EngineApi` 断言。跑法见 §7 |

## 6 如何新增 / 修改契约

1. **与功能同一提交**。契约改动与被描述的代码改动必须落在同一个提交里——分两次提交必然出现「契约先说、
   代码后到」或反过来的中间态，而中间态就是别人踩的坑。
2. **先跑出真实读数，再写 `expect`**。夹具的期望值不许凭直觉写：先让实现跑一遍，把真实输出里要断言的字段
   抄进 `expect`。这样夹具描述的是「现在是什么」，不是「我以为应该是什么」。
3. **破坏性改动必须 +1 `contractVersion`**，并在提交信息里写明「破坏性」。
4. 新增 MCP 工具 / 新增 EngineApi 方法：同步补 `tools.json` 条目或 `render.schema.json` 的 `$defs`，
   并至少补 1 条夹具（能实跑的前提是纯逻辑可达；需要 PSI 的能力只登记形状、不写夹具）。
5. 改完跑 §7 的两条命令，绿了再提交。

### 「描述现状、零行为变化」原则

`contracts/` 里的每一份 schema 都是**对现状的照实描述**，不是「我们以后想要的样子」。
如果现状与理想不一致（真实分歧示例：原版 `EngineApi` 没有 `confidence` 字段，三档置信度只存在于移植仓的
`proto::Response`），契约**照实记现状**，另开一条待办去改实现——**不许**在契约里写一个实现根本没有的字段，
那会让 parity runner 永远红、或者让两端各写一个「反正对不上也没人查」的假字段。

配套推论：`contracts/` 的任何改动都**不得**要求同提交的生产代码行为变化。
本次落地的 `render.schema.json` 与 `mcp/tools.json` 均未改动 `src/main` 任何一行。

## 7 原版侧 parity runner

测试放在 `sub-projects/engine-jar/src/test/kotlin/mpsv/engine/`——因为被测对象
`mpsv.engine.EngineApi` 就在这个子项目里（根项目的测试 classpath 看不到 engine-jar 的产物，
而 engine-jar 的主源码又是构建期从 `src/main/kotlin` 机械裁剪生成的投影）。测试源集是
`kotlin("jvm")` 插件自带的 `src/test/kotlin`，唯一新增接线是 `testImplementation("junit:junit:4.13.2")`。

```bash
./gradlew :engine-jar:test --tests "mpsv.engine.ContractParityTest"
```

客户端之外无网络、无数据库、无 IDE：三条 kind（`logs` / `perf` / `check`）都是纯函数，
走的是 `EngineApi.render(kind, text, dialect)` 这个统一入口（顺带覆盖它对三个既有门面的分发）。

### `fixtures/parity.jsonl` 格式

一行一个 JSON 对象（LF 分隔，`//` 开头的行是注释，两端都要跳过）：

```json
{"id":"perf-missing-where","kind":"perf","input":{"text":"DELETE FROM user","dialect":"mysql"},
 "expect":{"ok":true,"dialect":"MySQL","count":1,"ruleIds":["missing_where"],
           "severities":{"missing_where":"ERROR"},"messageKeys":["perf.missing_where"]}}
```

- `id`：仓库内唯一，命名 `<kind>-<主题>-<序号>`。
- `kind`：只用 `EngineApi` 纯逻辑真能产出的三种：`logs`（`renderLogs`）、`perf`（`perfAdvice`）、
  `check`（`checkSql`）。`wrapper` / `xml` / `annotation` / `jpa` / `jdbcTemplate` 需要 PSI，
  引擎只回 `unresolved`，故**不写夹具**（写进去也只会把「本端没有 PSI」断言成契约）。
- `input.dialect`：可选。日志还原本身与方言无关（只回填输出），`perf` 用它选规则集。
  大小写不敏感是现状（`mysql` → 解析成 `MySQL`），夹具里刻意用小写来钉这条归一化。
- `input.text`：必填，喂给 `EngineApi` 的原文。

#### `expect` 词汇表（只写要断言的字段；未列出的字段不校验）

| 键 | 类型 | 判据 |
| --- | --- | --- |
| `ok` | bool | 输出 `ok` 精确相等 |
| `errorContains` | string | 输出 `error` 含该子串（`ok:false` 路径） |
| `dialect` | string | 输出 `dialect` 精确相等（`perf` 回填解析后的方言规范名） |
| `count` | int | 输出 `count` 精确相等 |
| `countMin` | int | 输出 `count >= 该值` |
| `sources` | string[] | `statements[i].source` 按序精确相等（值域是现状：`mybatis` / `hibernate` / `jdbc` / `shardingsphere`） |
| `allSqlContains` | string[] | 每个子串至少出现在**一条** `statements[].sql` 里 |
| `ruleIds` | string[] | 每个都出现在 `warnings[].ruleId` 里 |
| `ruleIdsAbsent` | string[] | 每个都**不**出现在 `warnings[].ruleId` 里 |
| `severities` | object | 每个 `ruleId → severity` 都精确命中（`ERROR` / `WARN` / `INFO`） |
| `messageKeys` | string[] | 每个都出现在 `warnings[].messageKey` 里（**只有键，没有文案**） |
| `statementCount` | int | `check` 输出的 `statementCount` 精确相等 |
| `statementTypes` | string[] | `check` 的 `statements[].type` 按序精确相等（`QUERY` / `DML` / `DDL` / `UNKNOWN`） |
| `dangerous` | bool | `check` 的 `dangerous` 精确相等（注意：只有**无界写**算 dangerous，DDL 不算——这是现状） |
| `findingCount` | int | `check` 的 `findings` 长度精确相等 |
| `findingKinds` | string[] | 每个都出现在 `findings[].kind` 里 |

**未知 `expect` 键 = 失败**（fail-closed：`expect` 写错拼写不许静默通过）。
除 `expect` 之外，runner 对每条夹具**无条件**再校验两条契约级不变量：
`ok:false` ⇒ 有 `error` 或 `messageKey` 且**没有** `sql` 字段；`ok:true` ⇒ **没有** `error` 字段。

## 8 现状与已知分歧（照实记录，不在契约里「修正」）

| # | 分歧 | 现状（本目录照实描述） | 处理 |
| --- | --- | --- | --- |
| 1 | 置信度三档（`exact/partial/unresolved`） | 原版 `EngineApi` **没有** `confidence` 字段；未解析用 `{"ok":false,"kind":"unresolved"}` 表达 | 契约只描述 `kind:"unresolved"` 形态；要加 `confidence` 是行为变更，另立单 |
| 2 | 日志族枚举 | 原版 `source` 值域是 `mybatis/hibernate/jdbc/shardingsphere`（`SqlSource.name.lowercase()`），移植仓是 `mybatis/p6spy/hibernate/jdbc_template/unknown` | 两侧各留映射表；夹具只钉原版现状 |
| 3 | 工具数 11 vs 12 | 原版 11 个工具，移植仓多 `sqlv_index_stats`（依赖自建索引，原版无对应物） | `tools.json` 里该工具标 `availability: "port-only"` |
| 4 | 错误码大小写 | 原版 `[MCP_READ_ONLY]` 大写；移植仓 `read_only` 小写 | 契约取移植仓形状；大写码作 alias 登记在移植仓侧，本目录不重复登记 |
| 5 | 参数类型标注 | 原版 `LogSqlParam(value, type)` 有类型，移植仓 `Vec<String>` 只有值 | 夹具不断言 `params` 形状（`EngineApi.renderLogs` 现状不输出 `params`） |

以上五条都是「测绘结果」，不是「契约缺陷」。改它们要改实现，不在 `contracts/` 里改。
