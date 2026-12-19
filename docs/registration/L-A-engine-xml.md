# L-A 注册申请（lane/L-A-engine-xml · 引擎 · XML / OGNL / iBatis）

> 车道：`.worktrees/lane-L-A-engine-xml`，基座 `639615e`。任务来自
> `docs/开发计划/20261218-2307-T-对齐原版插件-功能缺口深度盘点-开发计划.md` §七 的
> W1-1 / W1-7 / W2-4 / W2-3（XML 侧）/ C-57 / C-58 / C-09 / C-10。
> 本车道是纯逻辑层：不新增命令、视图、provider、MCP 工具或依赖，
> `plugin.toml` / `src/lib.rs` / `Cargo.toml` / `README.md` 均无需改动。

## plugin.toml

无。

## capabilities

无。

## src/lib.rs

无（`src/core/mod.rs` 已声明 `xml / ibatis / annotation`）。

## Cargo.toml 依赖

无新增。

## locales 键（**主控必须先合这一节**）

`src/i18n.rs` 的两条守卫（`every_core_message_key_constant_has_text`、
`every_key_literal_that_reaches_a_reader_has_text`）会扫描 `src/core` 下全部
`pub const KEY_*` 常量，并要求表里有中英文案。本车道新增了下表的键，所以在
这份 registration 合入 `src/i18n.rs` **之前**，这两条守卫测试在车道分支上是**红的**——
这是注册制的预期状态，不是缺陷；合入后即绿。本车道没有跑过「合入后」的读数
（`src/i18n.rs` 不归本车道改），**请主控合入时复跑 `cargo test --lib i18n::tests`**。

```jsonc
// W1-1（N-1）：OGNL 表达式嵌套超限。`test` 里出现时走 fail-open（partial + note）；
// `${}` 里出现时 fail-closed（unresolved）；`<bind>` 里出现时绑 null + partial。
"ognl.too_deep": {
  "en": "This expression nests deeper than the preview evaluates (the limit is far above anything a mapper needs), so it was not evaluated. Simplify the expression.",
  "zh": "这个表达式的嵌套层数超过了预览能安全求值的深度（上限远高于正常 mapper 的写法），所以没有求值。请简化这个表达式。"
},
// W1-7（C-56）：`||expr||` 双竖线包裹的历史写法。预览按内部表达式兼容解析，
// 但 MyBatis 运行时会解析失败。
"ognl.or_bar_wrap": {
  "en": "This expression is wrapped in || (as in ||expr||), which is not valid OGNL: the preview reads the inner expression, but MyBatis fails to parse it at runtime. Remove the surrounding ||.",
  "zh": "这个表达式被 || 包住（形如 ||expr||），不是合法的 OGNL：预览按里面的表达式解析了，但 MyBatis 运行时会解析失败。请去掉首尾的 ||。"
},
// W2-4（C-54）：请求的 databaseId 变体不存在，已退回默认版语句。
"xml.database_id.fallback": {
  "en": "No statement with databaseId \"{0}\" exists for this id; the default (no databaseId) statement was rendered instead.",
  "zh": "这个 id 下没有 databaseId 为 \"{0}\" 的语句，已改用不带 databaseId 的默认版来渲染。"
},
// C-57：<selectKey> 出现在 DTD 不允许的位置。真机整份 mapper 加载失败。
"xml.select_key.illegal_position": {
  "en": "<selectKey> appears inside {0}, where the mapper DTD does not allow it (only directly inside <insert> / <update>). It was left out of the preview, but MyBatis refuses to load the whole mapper file at runtime. Move it directly under the statement.",
  "zh": "<selectKey> 出现在 {0} 里，mapper DTD 不允许这个位置（只能直接写在 <insert> / <update> 下）。预览里已把它摘掉，但 MyBatis 运行时会整份 mapper 加载失败。请把它移到语句的直接子级。"
},
// C-10：iBatis 比较值无法按声明的 jdbcType 换算。
"ibatis.compare.unconvertible": {
  "en": "The compare value could not be converted to the declared jdbcType {0}; the condition was treated as not satisfied.",
  "zh": "比较值无法换算成声明的 jdbcType {0}，这个条件按「不成立」处理。"
},
```

`xml.bind.failed` 的文案建议同步改口径（既有键，C-55 之后语义变了——不再让语句不出 SQL）：

```jsonc
"xml.bind.failed": {
  "en": "A <bind> variable could not be evaluated and was bound as null. Tests and placeholders that use it see null, so the SQL below may lack a clause the running application would add.",
  "zh": "有一个 <bind> 变量求值失败，已按 null 绑定。后面引用它的 test 与占位符拿到的都是 null，下面的 SQL 可能比运行时少一个子句。"
},
```

## 交付 API（其他车道按此调用）

```rust
// core::xml::ognl（W1-1 / C-56）
pub const MAX_EXPR_DEPTH: usize = 64;      // 与 render::MAX_NEST_DEPTH 同值，理由见该常量文档
pub const KEY_TOO_DEEP: &str = "ognl.too_deep";
pub fn or_bar_wrap(text: &str) -> (bool, &str);   // (是否被 ||…|| 包住, 解析器实际看到的文本)

// core::xml::render（W1-7）
pub const KEY_BIND_OR_BAR_WRAP: &str = "ognl.or_bar_wrap";
// `<bind>` 求值失败：绑 Null + partial + `xml.bind.failed`（原先 ctx.fail → unresolved）

// core::xml（W2-4）—— 语句键从 id 扩成 (id, databaseId)
pub struct StatementKey<'a> { pub id: &'a str, pub database_id: Option<&'a str> }

/// 旧签名，行为不变：database_id = None。调用方不必改。
pub fn render_statement(xml: &str, statement_id: &str, params: &Value) -> RenderOutput;

/// 新：按方言选变体。`database_id` 是调用方给的方言名（如 "oracle"）。
/// 取值顺序对齐原版 XmlPreviewService.selectStatement：
///   1. 同 id 且 databaseId == database_id 的语句；
///   2. 否则同 id 且无 databaseId 的默认版（此时结果带 `xml.database_id.fallback` note）；
///   3. 都没有 → `xml.statement.not_found`。
pub fn render_statement_for(
    xml: &str,
    statement_id: &str,
    database_id: Option<&str>,
    params: &Value,
) -> RenderOutput;

/// `detailed` 版本同上（预览面板用，带参数元数据与条件开关）。
pub fn render_statement_for_detailed(
    xml: &str,
    statement_id: &str,
    database_id: Option<&str>,
    params: &Value,
    switched: ConditionSwitches<'_>,
) -> DetailedRender;

impl MapperSet {
    /// 旧签名不变。
    pub fn render(&self, qualified_id: &str, params: &Value) -> RenderOutput;
    /// 新：按方言选变体，取值顺序同 render_statement_for。
    pub fn render_for(&self, qualified_id: &str, database_id: Option<&str>, params: &Value)
        -> RenderOutput;
    /// 新：某 id 有哪些变体（None = 默认版），供 gutter / 面板列出并分发。
    pub fn statement_variants(&self, qualified_id: &str) -> Vec<Option<String>>;
}
```

### 调用方怎么把方言传进来（A-31，**不在本车道目录**）

| 调用方 | 文件 | 建议接法 |
| --- | --- | --- |
| gutter 语句行预览 | `src/providers/gutter.rs` | 语句行的 action 参数带上该元素的 `databaseId` 属性值（没有就不带）；命令侧转成 `Option<&str>` |
| `render-xml` 命令 / MCP `sqlv_render_sql` | `src/commands/render_xml.rs`、`src/mcp/handlers/render_sql.rs` | 入参加可选 `database_id`；不传时走旧语义（默认版） |
| 预览面板整篇渲染 | `src/commands/preview_sql.rs:895` | `MapperSet::statement_variants` 列出同 id 的全部变体，各渲染一条，标题带 `[databaseId]` |
| 方言名来源 | `src/core/dialect/jdbc_url.rs`（`dialect_name(url)`，L2 既有） | 有连接 URL 时取方言名，大小写不敏感比较（见下） |

**`databaseId` 匹配口径**：MyBatis 把 `databaseIdProvider.getProperty()` 的返回值与属性原样 `equals`。
本侧按**大小写不敏感**比较（`oracle` / `Oracle` / `ORACLE` 视为同一个），因为调用方拿到的是
`Dialect.name()`（`Oracle`），而 mapper 里习惯写小写。若要与 MyBatis 逐字一致，改
`statement_matches_database_id` 一处即可。

## 跨车道需求

| 车道 | 需求 | 本车道已交付的部分 |
| --- | --- | --- |
| **L-B（引擎 · Wrapper / `src/analyze/`）** | C-41：`@Param(Constants.WRAPPER)` 实参名归一。`sources.rs` 在读 `@Param(...)` 时，把 `Constants.WRAPPER` / `com.x.Constants.WRAPPER` / 字面量 `"ew"` 三种形态都归一成绑定名 `ew`，再把调用处的 Wrapper 片段（`customSqlSegment` / `sqlSelect` / `sqlSet`）以 `params.ew = {customSqlSegment: "WHERE …"}` 注入 XML / 注解两条渲染链。本车道的 `ew.*` 槽（`render::is_ew_…` → `render_dollar`）已经认 `params.ew`，不需要改。 | 无需改 XML 侧；`render::render_dollar` 的 `ew.*` 槽与 `xml.ew.missing_segment` note 已就位 |
| **L-B** | C-40 的 gutter 入口：注解方法带 `${ew.customSqlSegment}` 时，从该方法形参的 `@Param("ew") Wrapper` + 调用处实参取片段，经 `render_annotated_with(statement, params)`（见下）注入 | `annotation::render_annotated_with` 已交付：注解字符串走与 XML 链**同一个** `render_nodes_detailed`，所以 `${ew.*}` 求值、`xml.ew.missing_segment`、fail-closed 三者与 XML 链逐字一致 |
| **L-B** | N-2：`parse_calls` 嵌套 lambda 深度上限（`src/analyze/wrapper.rs`，不归本车道） | — |
| 主控（文档） | `docs/ARCHITECTURE.md` §4「`test` 表达式例外」一节仍写「`${…}` 与 `<bind>` 相反，仍然 fail-closed」。C-55 之后 `<bind>` 不再是 fail-closed（绑 null + partial），只有 `${…}` 是。需订正该节。 | — |
| 主控（文档） | `docs/LIMITS.md` 若有「bind 失败整条不出 SQL」的条目，同步订正 | — |

## 新增对拍语料（`cases/cases.jsonl`，只追加）

见该文件末尾，id 前缀 `xml-ognl-…` / `xml-bind-…` / `xml-dbid-…` / `xml-selectkey-…` /
`annotation-ew-…` / `ibatis-selectkey-…` / `ibatis-jdbctype-…`。
