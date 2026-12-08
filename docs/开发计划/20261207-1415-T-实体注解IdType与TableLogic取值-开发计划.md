# 实体注解取值：`@TableId(type = IdType.AUTO)` 与 `@TableLogic(value/delval)`

- 日期：2026-12-07 14:15
- 状态：**已立项，今日不实施**（用户 2026-12-07 14:07 明确「先单独立项提交 今天先不做」）
- 来源：`docs/验收文档/20261207-1410-右键菜单按类型收口-真机验收记录.md` 与车道 `lane/ctx-menu-when` 的残余风险 1、2

## 一、现象

`generate-crud` 接上 Java 实体类之后，有两处生成的 SQL 与实体声明不符：

| 缺口 | 今天的表现 | 期望（对齐原版） |
|---|---|---|
| `@TableId(type = IdType.AUTO)` | `INSERT` 里**带上**自增主键列，值为占位参数 | 自增列不出现在 `INSERT` 的列清单与 `params` 里 |
| `@TableLogic(value = "0", delval = "1")` | 软删固定写 `1`、活行判 `0` | 用注解里声明的值 |

两处都**不是生成器的能力缺失**，是解析层没把注解参数读出来：

- `src/core/gen/crud.rs:241` 已经会 `.filter(|c| !c.primary_key && !c.auto_increment)` —— 自增列本就会被剔除；
- `src/core/gen/crud.rs:111-127` 的 `CrudOptions` 已经有 `deleted_value` / `alive_value` 两个字段。

## 二、根因（file:line）

1. `src/analyze/entity.rs:31-40` `EntityColumn` 只有 `field / column / sql_type / declared`，**没有 id 类型**。`@TableId` 只被用来判断「这一列是否被声明」（`:776`、`:790` 的 `table_id`），括号里的 `type = IdType.AUTO` 被丢弃。
2. `src/analyze/entity.rs:68-70` 的注释写明：「`@TableLogic` 只读注解是否存在，**值不读**」。`:219-220` 拿到列名后就没有后续。
3. 两个消费点因此都只能吃默认值：
   - `src/commands/generate_crud.rs:272` `spec_of`（构造 `ColumnSpec`，没有 `auto_increment()`）
   - `src/commands/generate_crud.rs:292` `options_of`（`CrudOptions` 用默认 1/0）

## 三、方案

### 3.1 解析层（`src/analyze/entity.rs`）

- `EntityColumn` 增 `pub id_type: Option<String>`（保留原始标识符 `AUTO` / `NONE` / `ASSIGN_ID` …，便于将来区分），或更小的 `pub auto_increment: bool`。**倾向后者**：只表达生成器需要的那一位，不把 MyBatis-Plus 的枚举整个搬进来。
- `EntityModel` 增 `pub logic_delete_values: Option<(String, String)>`（`(value, delval)`），默认 `None`。
- 解析规则：
  - `@TableId(type = IdType.AUTO)`、`@TableId(value = "id", type = IdType.AUTO)` 都认；顺序无关。
  - `@TableLogic(value = "0", delval = "1")`、只写 `delval`、只写 `value` 三种都认；缺省那一侧回落默认值。
  - 父类链继承沿用现有 `:113-160` 的规则（子类显式声明优先）。

### 3.2 消费层（`src/commands/generate_crud.rs`）

- `spec_of`：`auto_increment` 为真时给 `ColumnSpec` 打 `.auto_increment()`。
- `options_of`：`logic_delete_values` 有值时覆盖 `deleted_value` / `alive_value`。

### 3.3 是否影响 SQL 预览面板

`src/commands/preview_sql.rs` 也读 `EntityModel`，但预览面板生成的是 `SELECT` / `UPDATE`，**不涉及 `INSERT` 的列集合**。因此本轮默认**不改预览行为**；如果实施时发现 `EntityColumn` 的新字段改变了 `PartialEq` 语义（`EntityModel` 派生 `PartialEq`），要检查既有断言。

## 四、风险

1. `EntityModel` / `EntityColumn` 派生 `PartialEq`、`Eq`，新增字段会进入相等性比较 —— 既有测试里若用整体相等断言，需逐条复核。
2. `entity.rs` 是共享分析器（预览面板、CRUD、MCP 工具都在用），改动面比上一轮大。
3. 注解参数解析目前是「取第一个字符串字面量」（`first_string`），`type = IdType.AUTO` 是**非字符串**实参，需要另写一个「按名取标识符」的小函数；别把 `IdType.AUTO` 当成列名读进去。

## 五、验收口径

- 单测：`@TableId(type = IdType.AUTO)` 的实体 → `INSERT` 不含该列；`@TableLogic(value="0", delval="1")` → 软删写 `1`、活行判 `0`；`@TableLogic(delval="9")` → 只覆盖 delval、value 回落 `0`。
- 反向验证：把 `auto_increment` 强制设 `false` → 恰好红的用例数；把 `logic_delete_values` 强制 `None` → 恰好红的用例数；各自还原复绿，读数写进实施记录。
- 真机：右键 `User.java`（有 `@TableId`）→ 生成 CRUD，`INSERT` 列清单里没有 `id`。
- 五道门禁照常。

## 六、不在本轮

- `IdType.ASSIGN_ID` / `INPUT` 等其它取值只做「不误判为自增」，不做专门渲染。
- 数据库侧的真实自增（DDL）不推断，只信注解。
