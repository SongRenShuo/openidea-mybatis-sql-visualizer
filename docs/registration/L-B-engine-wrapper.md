# L-B 注册申请（lane/L-B-engine-wrapper · 引擎 · Wrapper / MPJ / 实体）

> 车道：`.worktrees/lane-L-B-engine-wrapper`，基座 `639615e`，当前 HEAD `527775b`。
> 任务来自
> `docs/开发计划/20261218-2307-T-对齐原版插件-功能缺口深度盘点-开发计划.md` §七 的
> W1-6（C-67）/ W2-1（C-42、C-18）/ W2-2（C-43）/ W2-6（C-65、C-66）/ W2-7（C-47、
> C-48）/ W2-8（C-61 + C-45）、N-2 / W1-1（嵌套深度上限），以及 L-G 转达的 A-32
> （`docs/registration/L-G-trigger-nav-docs.md` §G）。
> 本车道是引擎逻辑层：不新增命令、视图、provider、MCP 工具或依赖。

## plugin.toml

无。

## capabilities

无。

## src/lib.rs

无（`src/analyze/mod.rs` 已声明 `entity / wrapper / sources / fragment / inject` 等）。

## Cargo.toml 依赖

无新增。

## locales 键（**主控必须先合这一节**）

`src/i18n.rs` 的两条守卫（`every_core_message_key_constant_has_text`、
`every_key_literal_that_reaches_a_reader_has_text`）扫描 `src/*` 下的键常量并要求
表里有中英文案。**本车道自己改了 `src/i18n.rs`**（+15 行，5 个键），所以这几条
守卫在本车道分支上是绿的；但主控合入其他车道时，若 `src/i18n.rs` 发生冲突，取
「两边都加」。**合入后请复跑 `cargo test --lib i18n::tests`。**

```jsonc
// W2-1（C-42）：*IfExists 条件的取值是运行时表达式，无法判断「存在」，按成立渲染。
"wrapper.if_exists.runtime_value": {
  "en": "An *IfExists condition's value is a runtime expression, so the condition renders as if the value existed",
  "zh": "*IfExists 条件的取值是运行时表达式，已按「取值存在」渲染该条件"
},
// W1-6（C-67）：同名实体类有多个，没有线索判断指哪一个。
"wrapper.entity.ambiguous": {
  "en": "Several classes share that name and nothing says which one is meant; use the fully-qualified name",
  "zh": "有多个同名类，无法判断指哪一个；请用全限定名"
},
// N-2 / W1-1：嵌套 lambda 体或子查询超过上限，拒绝递归并明说（不出 SQL）。
"wrapper.too_deep": {
  "en": "The chain nests lambda bodies or sub-selects deeper than this version reads; no SQL is emitted",
  "zh": "该链嵌套的 lambda 体或子查询层数超过本版能读的上限，因此不输出 SQL"
},
```

另有两个既有键的口径未变，只是被更多路径用到：`wrapper.receiver_mismatch`、
`wrapper.unsupported_method`。**本车道没有新增 `KEY_*` 常量**（键都是字面量走
`push_key(ctx, "…")`，与既有风格一致），所以不改 `src/core`。

## 交付 API（其他车道按此调用）

```rust
// analyze::sources —— 锚点与检测（A-32 后）
pub fn looks_like_wrapper(text: &str) -> bool;          // 认 wrapper 类 token、`Wrappers.`、Service 层 `.lambdaQuery(` / `.lambdaUpdate(`
pub fn looks_like_java_fragment(text: &str) -> bool;
pub fn wrapper_chain_starts(java: &str) -> Vec<usize>;  // gutter 锚点；三类锚点：类 token / 类型声明 / service.lambdaQuery()
pub fn wrapper_chain_at(java: &str, caret: usize) -> Option<String>;
pub fn wrapper_chain_near(java: &str, caret: Option<usize>) -> Option<String>;
pub fn wrapper_entity_class(text: &str) -> Option<String>;  // 泛型实参 / X.class / User::getX 兜底（A-32 加）

// analyze::sources —— 注解链（C-41 新增）
/// 被注解方法的 Wrapper 形参名；`@Param("ew")` / `@Param(Constants.WRAPPER)` /
/// 限定常量 / 裸 `WRAPPER` 都算，归一规则调用 L-A 的
/// `core::xml::render::wrapper_binding_name`（本车道不复制规则）。无 Wrapper 形参 → None。
pub fn wrapper_argument_name(java: &str, statement: &AnnotatedStatement) -> Option<String>;
/// 把按 Java 形参名给的 Wrapper 片段补绑到 `ew`；显式给 `ew` 的不动。
pub fn wrapper_params(java: &str, statement: &AnnotatedStatement, params: &Value) -> Value;
/// `wrapper_params` + `annotation::render_annotated`。**生产调用方应改用这个**
/// （`render_annotation` 保留，语义不变但拿不到 Java 源）。
pub fn render_annotation_in(java: &str, statement: &AnnotatedStatement, params: &Value) -> RenderOutput;

// analyze::wrapper —— 渲染（C-45 后）
pub struct WrapperChain { …, pub count_only: bool }     // 链尾 `count()` 置位
// `count()` → 投影换成 `COUNT(*)`（MP 的 selectCount 语义，链点名的列被丢弃）
// `list()` / `one()` / `listObjs()` / `topOne()` → no-op（改结果类型不改 SQL）
```

本车道**没有**改 `plugin.toml` 的 `locales` / `contributes`，也没有新 MCP 工具或
命令：所有改动都在既有命令（`preview-sql` / `open-workbench`）与既有 MCP 工具
（`sqlv_render_sql`）的行为内部。

## 已接线的调用方（不在本车道目录，合入时请确认）

| 文件 | 改了什么 |
| --- | --- |
| `src/commands/preview_sql.rs` | `annotation_model` 的 `render_annotation` → `render_annotation_in(java, statement, …)`（1 行） |
| `src/mcp/handlers/render_sql.rs` | `from_source_file` 与 `kind=annotation` 两处同样换成 `render_annotation_in`（2 行） |
| `tests/cases_parity.rs` | `annotation_case` 改调 `sources::render_annotation_in(java, …)`（1 行） |

这三处**与集成分支的对应行完全一致**（`git diff HEAD integration/T-gap-alignment`
在 `src/mcp/handlers/render_sql.rs` 上为空；`preview_sql.rs` / `cases_parity.rs` 有
别的车道的改动，但本车道只动了那一行，主控合并时取「两边都加」即可）。

## 跨车道需求

| 方向 | 需求 | 状态 |
| --- | --- | --- |
| **L-B ← L-A** | C-41 归一规则 `core::xml::render::wrapper_binding_name` / `WRAPPER_BINDING` | **已消费**：本车道先合了 `lane/L-A-engine-xml`（提交 `a02a23c`，唯一冲突是 `cases/cases.jsonl` 的两边追加，取并集）。L-A 已在集成分支（`dd5616d`），主控再合 L-B 时这次合并是空操作 |
| **L-B ← L-G** | A-32（`docs/registration/L-G-trigger-nav-docs.md` §G） | 见下「A-32 三类锚点」 |
| **L-B ← L-A** | C-40 的 `annotation::render_annotated_with` | 未消费（不需要）：`render_annotation_in` 走的是 `render_annotated`，`${ew.*}` 求值已在其中 |

### A-32 三类锚点：做了 1 类，另 2 类**未做**

L-G 转达的原需求（原样）：「`chain_token_at` 的 token 表缺三类锚点——Service 层写法
（`service.lambdaQuery()`）、批量写法（`updateBatchById` 族）、空 Wrapper 写法
（`mapper.delete(null)` / `service.remove(null)` / `update(entity, null)`）」。

| 锚点 | 状态 | 说明 |
| --- | --- | --- |
| Service 层 `service.lambdaQuery()` / `lambdaUpdate()` | **已做**（提交 `ad8fb73`） | `SERVICE_CHAIN_TOKENS` + `service_chain_start`（带 receiver 守卫：接口声明 `LambdaQueryChainWrapper<User> lambdaQuery();` 与静态 import 都不算）；锚点偏移取 **receiver** 起点，链文本因此是 `service.lambdaQuery().eq(…)`；`wrapper_entity_class` 增 `User::getX` 兜底（service 链没有泛型实参） |
| 批量写法 `updateBatchById` 族 | **未做** | 它**不带 Wrapper**，是 MP 注入的 CRUD 方法：整条 SQL 由实体字段 + 主键推出（`UPDATE sys_user SET … WHERE id = ?` 逐条）。本车道没有「注入方法骨架表」，硬加一个锚点只会让图标点开拿到「无 SQL」，比不亮更差。属 C-45 的 `update(entity, w)` 同一族，需另立节点 |
| 空 Wrapper 写法 `mapper.delete(null)` / `service.remove(null)` / `update(entity, null)` | **未做** | 同理：`delete(null)` **没有任何条件**，SQL 是 `DELETE FROM sys_user`（`service.remove(null)` 还带逻辑删除语义），`update(entity, null)` 的 SET 清单来自实体实例的**运行时**字段值，文本侧拿不到。这些都需要实体 CRUD 骨架表（同 `updateBatchById`），一并留给那个节点 |

## 未做与原因（合入前请看一眼）

| 节点 | 状态 | 原因 |
| --- | --- | --- |
| C-45 消费方法族里的 **mapper/service 侧**消费调用（`selectMaps` / `selectPage` / `selectOne` / `selectByIds`）与 IService 全族 | **未做** | 这些名字在**链文本之外** —— `mapper.selectMaps(wrapper)` 里 `selectMaps` 属于 mapper 调用、不属于 wrapper 链，渲染入口看不到它。要做得把调用点方法名传进渲染入口（`sources.rs` → `preview_sql.rs` / MCP 入参 / 面板契约都要动）再加一张「消费方法 → 语句骨架」表，是跨 `sources.rs` 与 MCP/面板契约的改动 |
| C-45 的 `update(entity, w)` | **未做** | 同 `updateBatchById`：SET 清单来自实体实例的运行时字段，文本侧读不出来（是「不能」，不是「没做」） |
| C-45 的 `count()` —— **该子项已做**（提交 `ad8fb73`） | 已做 | `WrapperChain.count_only`：链尾 `count()` 把投影换成 `COUNT(*)`，其余子句不动（MP 的 `selectCount` 语义）。`list()` / `one()` / `listObjs()` / `topOne()` 记作 no-op |
| A-32 的批量写法与空 Wrapper 写法 | **未做** | 见上节 |

**已做的 C-45 部分是「链内」的消费方法**（`count()` / `list()` / `one()` —— 它们写
在链上，渲染器读得到）；**未做的部分是「链外」的消费调用**（`mapper.selectXxx(w)`
—— 方法名在链外，渲染器读不到）。这条界线就是本车道的边界。

## 新增对拍语料（`cases/cases.jsonl`，只追加）

文件末尾 19 条（W2-1 7 条 + W2-2 3 条 + N-2 1 条 + W2-7 1 条 + W2-8 2 条 +
C-45 3 条 + A-32 1 条 + C-41 1 条）：

| id | 钉的缺口 |
| --- | --- |
| `wrapper-w21-if-exists-eq-001` / `-like-001` | `eqIfExists` / `likeIfExists` 字面量 → 出基础条件，exact |
| `wrapper-w21-if-exists-absent-001` | 值证明为 null → 条件丢弃 |
| `wrapper-w21-in-if-not-empty-runtime-001` | `inIfNotEmpty` 运行时值 → `IN (?)` + partial + note |
| `wrapper-w21-all-eq-str-001` | MPJ `allEqStr` 展开成括号组 |
| `wrapper-w21-clear-001` | `clear()` 清空此前条件，之后的照常渲染 |
| `wrapper-w21-noop-markers-001` | `checkSqlInjection` / `enableAutoMapping` / `disableAutoMapping` 三个开关不出条件 |
| `wrapper-w22-in-list-literal-001` / `-array-initializer-001` / `-runtime-001` | 集合字面量展开 / 数组初始化式展开 / 含运行时元素仍出 `?` |
| `wrapper-n2-nested-past-limit-001` | 嵌套超过上限 → unresolved + `wrapper.too_deep`，不递归 |
| `wrapper-c17-logic-del-to-where-001` | MPJ `logicDelToWhere()`：子表逻辑删除并进 WHERE |
| `wrapper-w28-update-skeleton-001` / `-set-param-001` | 普通 `LambdaUpdateWrapper` 有 `set` → 出完整 `UPDATE … SET … WHERE …` |
| `wrapper-c45-chain-count-001` | `service.lambdaQuery().eq(…).count()` → `SELECT COUNT(*) FROM … WHERE …` |
| `wrapper-c45-chain-list-001` | `.list()` 不再报 `wrapper.unsupported_method` |
| `wrapper-c45-mpj-count-drops-columns-001` | MPJ `selectAll(…)` 之后 `count()` → 点名的列被丢弃，出 `COUNT(*)` |
| `wrapper-a32-lambda-update-chain-001` | `this.lambdaUpdate().set(…).eq(…).update()` → 完整 UPDATE |
| `annotation-ew-param-name-001` | `@Param(Constants.WRAPPER) Wrapper<User> wrapper` 但参数按 `wrapper` 传 → 仍填 `${ew.customSqlSegment}` |

## 口径变化与风险（合入前请看一眼）

1. **`wrapper_entity_class` 多了 fallback**：泛型实参 / `X.class` 都找不到时，读
   `Uppercase::getX` 形式的形参引用。好处是 Service 层链能拿到实体；风险是
   `Other::getStatus` 这种**另一个类**的引用也会被认成实体（`wrapper.receiver_mismatch`
   仍会在渲染时提醒）。既有断言（`User` 泛型实参优先）不受影响。
2. **`looks_like_wrapper` 的快筛放宽**：原来 `contains("Wrapper")` 一道门，现在是
   「有 `Wrapper` **或** 有 `.lambdaQuery(` / `.lambdaUpdate(`」。后者带 receiver 守卫，
   所以接口声明与静态 import 不误报；但**任何** `xxx.lambdaQuery(…)` 都会进 wrapper
   渲染路径。若项目里有自定义的 `lambdaQuery()` 方法（非 MP），它会得到
   「无实体类」的 unresolved，而不是被当 SQL 文本——比原来静默不认更容易看懂。
3. **`count_only` 会丢列**：`.select(User::getName).count()` 出 `SELECT COUNT(*)`，
   点名的列不在 SQL 里。这是 MP `selectCount` 的真实行为（`count()` 数的是行）。
4. **C-41 的绑定补全只补不覆盖**：`params` 里已有 `ew` 键时一律不覆盖；`@Param`
   归一失败（如 `@Param("w")` 但形参类型不是 Wrapper，只是名字里有 `w`）时
   `wrapper_argument_name` 返回 `None`，行为与改动前逐字一致。
5. **本车道没碰的文件**：`plugin.toml`、`src/lib.rs`、`Cargo.toml`、`src/core/**`
   （除合入的 L-A 内容）、`src/providers/**`、`src/i18n.rs` 只加了 5 个键。
6. **`src/i18n.rs` 合入提醒**：L-A / L-D / L-B 三个车道都改了这张表。主控合并
   `src/i18n.rs` 时取并集，然后复跑 `cargo test --lib i18n::tests`。
