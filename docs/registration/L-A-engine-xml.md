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
// note 的 detail 是 `id (databaseId="oracle")`，由 `reason_body` 在句末加括号显示。
"xml.database_id.fallback": {
  "en": "This mapper has no statement variant for the dialect asked for; the default (no databaseId) statement was rendered instead, so the SQL below may not be what that database would run.",
  "zh": "这个 mapper 没有所求方言的语句变体，已改用不带 databaseId 的默认版渲染，下面的 SQL 未必是那个数据库会跑的那条。"
},
// C-57：<selectKey> 出现在 DTD 不允许的位置。真机整份 mapper 加载失败。
// note 的 detail 是写它的父元素（`<sql>` / `<select>` / `<if>` …）。
"xml.select_key.illegal_position": {
  "en": "<selectKey> appears where the mapper DTD does not allow it (only directly inside <insert> / <update>). It was left out of the preview, but MyBatis refuses to load the whole mapper file at runtime. Move it directly under the statement.",
  "zh": "<selectKey> 写在了 mapper DTD 不允许的位置（只能直接写在 <insert> / <update> 下）。预览里已把它摘掉，但 MyBatis 运行时会整份 mapper 加载失败。请把它移到语句的直接子级。"
},
// C-10：iBatis 比较值无法按声明的 jdbcType 换算。
// note 的 detail 是 `<jdbcType>: <值1> vs <值2>`。
"ibatis.compare.unconvertible": {
  "en": "The compare value could not be converted to the declared jdbcType, so the condition was treated as not satisfied.",
  "zh": "比较值无法换算成声明的 jdbcType，这个条件按「不成立」处理。"
},
```

> 文案里**不要写 `{0}`**：这些键走 `i18n::reason_body(key, detail)`，detail 由它加括号
> 追加（中文 `文案（detail）` / 英文只显示 detail），`t(key)` 本身不做占位替换。
> 具体值（databaseId、父元素名、jdbcType 与两个值）都在 detail 里。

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
    /// 新（C-58）：所有已加载文件的 `<resultMap>`，按需算。
    pub fn result_maps(&self) -> Vec<result_map::ResultMap>;
}

// core::xml::render（W2-3 / C-41）
pub const WRAPPER_BINDING: &str = "ew";
/// `@Param` 的原始文本 → 绑定名：`"ew"` / `Constants.WRAPPER` / 任意
/// `…Constants.WRAPPER` / 裸 `WRAPPER` 都算 `"ew"`，其它名字 `None`。
pub fn wrapper_binding_name(param: &str) -> Option<&'static str>;

// core::annotation（W2-3 / C-40）
/// `render_annotated` 的详细版：注解 SQL 走与 XML 链同一个 `render_nodes_detailed`。
pub fn render_annotated_with(statement: &AnnotatedStatement, params: &Value) -> DetailedRender;

// core::xml::render（C-57）
pub const KEY_SELECT_KEY_ILLEGAL_POSITION: &str = "xml.select_key.illegal_position";

// core::xml::result_map（C-58，新模块）
pub struct ResultMapColumn { pub column: String, pub property: String, pub is_id: bool }
pub struct ResultMap {
    pub id: String,
    pub namespace: Option<String>,
    pub type_name: Option<String>,
    pub extends: Option<String>,
    pub columns: Vec<ResultMapColumn>,
}
impl ResultMap {
    pub fn column_for_property(&self, property: &str) -> Option<&str>;
    pub fn property_for_column(&self, column: &str) -> Option<&str>;
    pub fn id_columns(&self) -> Vec<&str>;
}
/// 一份 mapper 文档的全部 `<resultMap>`，按文档顺序。
pub fn collect_result_maps(root: &Element) -> Vec<ResultMap>;
/// 裸 id 在本文件里找；`namespace.id` 只认该 namespace 的 map。
pub fn find_result_map<'a>(maps: &'a [ResultMap], id: &str) -> Option<&'a ResultMap>;

// core::ibatis（C-09）
/// 语句的 `<selectKey>` 子语句单独渲染。`None` = 这条语句没有 `<selectKey>`；
/// 文档解析失败 / 缺该 id → `Some(unresolved(…))`（与 `ibatis::render` 同一判定）。
pub fn render_select_key(xml: &str, statement_id: &str, params: &Value)
    -> Option<RenderOutput>;

// core::ibatis::render（C-10，模块私有，仅供 crate 内使用）
pub const KEY_COMPARE_UNCONVERTIBLE: &str = "ibatis.compare.unconvertible";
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
| **L-B（引擎 · Wrapper / `src/analyze/`）** | C-41：`@Param(Constants.WRAPPER)` 实参名归一。`sources.rs` 在读 `@Param(...)` 时，把 `Constants.WRAPPER` / `com.x.Constants.WRAPPER` / 字面量 `"ew"` 三种形态都归一成绑定名 `ew`，再把调用处的 Wrapper 片段（`customSqlSegment` / `sqlSelect` / `sqlSet`）以 `params.ew = {customSqlSegment: "WHERE …"}` 注入 XML / 注解两条渲染链。**归一规则本车道已交付**：`render::wrapper_binding_name(param)`（`"ew"` / `Constants.WRAPPER` / 任意限定 `…Constants.WRAPPER` / 裸 `WRAPPER` → `Some("ew")`，其它 → `None`），`sources.rs` 直接调它即可。本车道的 `ew.*` 槽（`render::is_ew_…` → `render_dollar`）已经认 `params.ew`，不需要改。 | `render::wrapper_binding_name` + `WRAPPER_BINDING`；`render::render_dollar` 的 `ew.*` 槽与 `xml.ew.missing_segment` note 已就位 |
| **L-B** | C-40 的 gutter 入口：注解方法带 `${ew.customSqlSegment}` 时，从该方法形参的 `@Param("ew") Wrapper` + 调用处实参取片段，经 `render_annotated_with(statement, params)`（见下）注入 | `annotation::render_annotated_with` 已交付：注解字符串走与 XML 链**同一个** `render_nodes_detailed`，所以 `${ew.*}` 求值、`xml.ew.missing_segment`、fail-closed 三者与 XML 链逐字一致 |
| **L-B** | N-2：`parse_calls` 嵌套 lambda 深度上限（`src/analyze/wrapper.rs`，不归本车道） | — |
| 主控（文档） | `docs/ARCHITECTURE.md` §4「`test` 表达式例外」一节仍写「`${…}` 与 `<bind>` 相反，仍然 fail-closed」。C-55 之后 `<bind>` 不再是 fail-closed（绑 null + partial），只有 `${…}` 是。需订正该节。 | — |
| 主控（文档） | `docs/LIMITS.md` 若有「bind 失败整条不出 SQL」的条目，同步订正 | — |

## 新增对拍语料（`cases/cases.jsonl`，只追加）

文件末尾 11 条（`xml-bind-001/002`、`xml-selectkey-insert`、`xml-ognl-*` 等 id 早已被
既有用例占用，所以新用例改用了不冲突的名字）：

| id | 钉的缺口 |
| --- | --- |
| `xml-ognl-too-deep-001` | 70 个 `!` 的 `test` → fail-open，partial + `ognl.test.unresolved` |
| `xml-ognl-at-limit-001` | 64 个 `!`（正好在上限）→ exact，无 note |
| `xml-bind-failed-001` | `<bind>` 求值失败 → 绑 null、仍出 SQL、partial + `xml.bind.failed` |
| `xml-bind-or-bar-001` | `\|\|…\|\|` 写法可解析 + `ognl.or_bar_wrap` |
| `xml-dbid-001` / `xml-dbid-002` | 按 `(id, databaseId)` 取变体；缺变体退默认版 + `xml.database_id.fallback` |
| `xml-selectkey-illegal-position-001` | `<sql>` 里的 `<selectKey>` → `xml.select_key.illegal_position` |
| `annotation-ew-001` | 注解模版 `${ew.customSqlSegment}` 由 `params.ew` 填上 |
| `ibatis-selectkey-001` | `<selectKey>` 子语句单独渲染 |
| `ibatis-jdbctype-001` / `-002` | `<parameterMap>` 声明 DATE 后按日期比（成立 / 不成立） |

`tests/cases_parity.rs` 为此加了两个**可选**入参（缺省走原路径，既有用例一字未改）：
`xml` 用例的 `input.database_id` → `render_statement_for` / `MapperSet::render_for`；
`ibatis` 用例的 `input.select_key: true` → `ibatis::render_select_key`。
该文件不在本车道目录，若与语料车道的改动冲突，取「两边都加」的合并。

## 口径变化与风险（合入前请看一眼）

1. **OGNL 深度上限是 64，左结合链也按项数算**（`MAX_EXPR_DEPTH`）。`a && b && …`
   折成左倾树，丢树时要逐层递归，所以 65 个 `and` 已经算「一层一个操作数」。
   实测：`MAX_EXPR_DEPTH` 个运算符仍解析，多一个即 `ognl.too_deep`。正常 mapper 的
   `test` 不会到 65 项；真遇到会把语句标成 partial 并在 note 里点名表达式。
   `a.b.c.d…` 这种纯属性链**不受限**（100 000 步仍能求值）。
2. **`<selectKey>` 的 note 分两档**：`<insert>` / `<update>` 直接子级 → 既有
   `xml.select_key.skipped`（语义未变）；其余位置 → 新增
   `xml.select_key.illegal_position`。`<sql>` 片段里的那一档在**展开阶段**判（片段先
   内联再建树，内联后父元素已变成包含它的语句，建树期判会误判为合法）。
3. **C-10 的「声明类型」取自 `<parameterMap>`**：iBATIS 2 的条件标签本身没有
   `jdbcType` 属性，声明在 `<parameterMap><parameter property jdbcType/></parameterMap>`
   上（`#x:TYPE#` 内联写法不参与判定）。没有声明、或声明成 VARCHAR 之类 → 比较口径与
   改动前逐字一致。换算读不出来时出 `ibatis.compare.unconvertible`，且六个比较标签
   **一律不成立**（含 `<isNotEqual>` / `<isLessThan>`——`NOT_COMPARABLE` 是负数会让它们
   变真，空值那档 quirk 保留不变）。
4. **本车道没碰的文件**：`src/i18n.rs`（见上）、`src/analyze/sources.rs`（L-B）、
   `src/providers/gutter.rs`、`src/commands/*`、`src/mcp/*`、`plugin.toml`、`Cargo.toml`。
5. **未做的**：`<parameterMap>` / `<cache>` / `<cache-ref>` 的渲染层建模、`<resultMap>`
   的嵌套（`<association>` / `<collection>`）与 `<constructor>` 的 `<idArg>` / `<arg>`
   ——按计划「先只做」的边界留在文档里，没有半成品代码。
