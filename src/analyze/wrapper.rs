//! Text → `WrapperChain`: MyBatis-Plus wrapper source to a structured chain and
//! rendered SQL.
//!
//! First version covers `LambdaQueryWrapper`, `LambdaUpdateWrapper` and
//! `QueryWrapper` chains with the methods listed in `docs/TASKS.md` T5-4:
//! `and`/`or`/`eq`/`ne`/`gt`/`ge`/`lt`/`le`/`like`/`likeLeft`/`likeRight`/
//! `notLike`/`notLikeLeft`/`notLikeRight`/
//! `in`/`notIn`/`isNull`/`isNotNull`/`between`/`notBetween`/`orderByAsc`/
//! `orderByDesc`/`limit`/`last`.
//!
//! ## What this module is (and is not) allowed to do
//!
//! - It never calls `host::` — the field→column table is supplied by the caller
//!   (`Project::symbols` + entity annotations), so this stays pure and testable
//!   (`docs/ARCHITECTURE.md` §6, `src/core/` rules).
//! - It never guesses. A field that is not in [`EntityColumns`] makes the result
//!   [`Confidence::Unresolved`] (no SQL). A runtime variable used as a value
//!   renders as a `?` placeholder and downgrades to [`Confidence::Partial`]; an
//!   unsupported method is recorded and downgrades to `Partial`.
//!
//! ## Update wrappers
//!
//! A `LambdaUpdateWrapper`/`UpdateWrapper` renders only its condition fragment
//! (`WHERE …`), marked `Partial`: the `UPDATE <table> SET …` verb and the `SET`
//! list come from the mapper XML, not the wrapper. Emitting a full `UPDATE`
//! from the wrapper alone would be a guess.

use crate::analyze::group::{self, Flag, GroupMethod};
use crate::analyze::structure;
use crate::core::dialect::{Dialect, IdentifierCaseSource};

use super::flag::{FlagKind, FlagOwner, condition_flag};
use super::fragment;
use super::inject::{self, EntityIntercepts};
use super::sources;

/// Result confidence, matching the product model (`docs/ARCHITECTURE.md` §4).
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Confidence {
    /// Every condition resolved from literals; SQL is runnable.
    Exact,
    /// SQL emitted but with at least one placeholder or an unsupported piece.
    Partial,
    /// A key input is missing; no SQL is emitted.
    Unresolved,
}

/// The entity → table/column projection the caller supplies.
///
/// `columns` is `(field_name, column_name, sql_type)` — the exact shape from
/// `docs/TASKS.md` T5-4. The field name is the Java field (`active`), not the
/// getter (`isActive`).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct EntityColumns {
    pub class_name: String,
    pub table: String,
    pub columns: Vec<(String, String, String)>,
    /// Projections of the entities the chain joins to (`leftJoin(Car.class,
    /// …)`): the renderer resolves a lambda column against the entity its
    /// receiver names, which is also how MPJ picks the ON-side table alias.
    /// The command layer fills this from the project index; empty = single-table.
    pub related: Vec<EntityColumns>,
    /// The column `@TableId` names, when the source declared it. The join
    /// update's `setUpdateEntity` expands every non-id column, the way the
    /// reference filters `!it.isId`; `None` expands them all (the honest
    /// approximation when the source never said which column is the id).
    pub primary_key: Option<String>,
    /// Ancestors of this entity whose source the project index could not
    /// supply (a base class in a jar, a second-party package, a name the index
    /// does not hold). Empty means the projection saw the whole chain, so an
    /// unmapped field really does not exist; non-empty means a field declared
    /// in one of these classes cannot be ruled out, and the note says so
    /// instead of asserting the field is missing.
    pub unread_parents: Vec<String>,
    /// The `@Version` / `@TableLogic` columns this entity declares. The render
    /// appends the same conditions the reference's statement injection does
    /// (`analyze::inject`), without touching the chain.
    pub intercepts: EntityIntercepts,
    /// The Java field names that had no `@TableField`, so their column name was
    /// derived from the field name (`analyze::entity::EntityModel::derived_fields`).
    /// Empty when every column was declared — or when the projection was built
    /// by hand (tests, MCP) without an entity model. The renderer reads it only
    /// to name the derived fields in its `wrapper.column.derived` note; it does
    /// not change the SQL.
    pub derived_fields: Vec<String>,
}

impl EntityColumns {
    pub fn new(class_name: &str, table: &str) -> Self {
        EntityColumns {
            class_name: class_name.to_string(),
            table: table.to_string(),
            columns: Vec::new(),
            related: Vec::new(),
            primary_key: None,
            unread_parents: Vec::new(),
            intercepts: EntityIntercepts::default(),
            derived_fields: Vec::new(),
        }
    }

    /// Names the entity's id column (builder style).
    pub fn with_primary_key(mut self, column: &str) -> Self {
        self.primary_key = Some(column.to_string());
        self
    }

    /// Adds a column mapping (builder style).
    pub fn with_column(mut self, field: &str, column: &str, sql_type: &str) -> Self {
        self.columns
            .push((field.to_string(), column.to_string(), sql_type.to_string()));
        self
    }

    /// Adds a joined entity's projection (builder style).
    pub fn with_related(mut self, entity: EntityColumns) -> Self {
        self.related.push(entity);
        self
    }

    /// The column for a Java field, if mapped.
    pub fn column_for(&self, field: &str) -> Option<&str> {
        self.columns
            .iter()
            .find(|(f, _, _)| f == field)
            .map(|(_, c, _)| c.as_str())
    }

    /// The projection a lambda column's receiver names: this entity, or one of
    /// the joined ones. The receiver may be a simple name (`Car`) or fully
    /// qualified (`com.x.Car`); the tail after the last dot decides.
    pub fn find(&self, class_name: &str) -> Option<&EntityColumns> {
        let tail = class_name.rsplit('.').next().unwrap_or(class_name);
        if self.class_name == tail {
            return Some(self);
        }
        self.related.iter().find(|entity| entity.class_name == tail)
    }

    /// MPJ's default table alias for an entity: the class name with its first
    /// letter lowercased (`AddressDO` → `addressDO`), the rule the reference
    /// documents. The main table keeps the short `t` instead.
    pub fn alias_of(&self, class_name: &str) -> String {
        let tail = class_name.rsplit('.').next().unwrap_or(class_name);
        let mut chars = tail.chars();
        match chars.next() {
            Some(first) => first.to_lowercase().collect::<String>() + chars.as_str(),
            None => tail.to_string(),
        }
    }
}

/// Which statement family the wrapper belongs to.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum WrapperKind {
    #[default]
    Query,
    Update,
    /// A `JoinWrappers.delete(C)` chain: the multi-table DELETE the reference's
    /// `DeleteJoinConverter` builds (`DELETE t, t1 FROM user t … WHERE …`).
    Delete,
}

/// One SET assignment of a join-update chain, in call order. The reference's
/// `UpdateJoinConverter.parseSet` produces the same two shapes: an explicit
/// `column = value` pair or a raw fragment it already rendered.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SetItem {
    /// `set(col, val)` / `setIfExists(col, val)`: the qualified column (the
    /// main alias prefix, or a caller-written `t1.tel` verbatim) and its value.
    Assign { column: String, value: Value },
    /// `setSql`/`setApply`/`setIncrBy`/`setDecrBy`: a fully rendered fragment.
    Raw(String),
}

/// One entry of the multi-table DELETE's target list, resolved against the
/// joins at render time (the reference resolves `deleteAll()` the same way).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DeleteTarget {
    /// The main table's alias.
    Main,
    /// `delete(X.class)`: the class's own default alias — the main entity
    /// resolves to the main alias, a joined one to its decapitalised class
    /// name (the reference ignores an explicit join alias here, on purpose).
    Class(String),
    /// `delete("t1")`: the caller's string, verbatim.
    Raw(String),
    /// `deleteAll()`: the main alias plus every join alias.
    All,
}

/// How a condition joins to the previous one.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Connector {
    #[default]
    And,
    Or,
}

/// Comparison operator of a leaf condition.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Op {
    Eq,
    Ne,
    Gt,
    Ge,
    Lt,
    Le,
    Like,
    LikeLeft,
    LikeRight,
    NotLike,
    NotLikeLeft,
    NotLikeRight,
    In,
    NotIn,
    IsNull,
    IsNotNull,
    Between,
    NotBetween,
    Exists,
    NotExists,
    /// A fragment rendered verbatim — `inSql`/`notInSql`'s `col IN (…)`, the
    /// `apply`/`applyFunc` templates and `allEq`'s variable-Map placeholder.
    /// `column` carries the finished SQL text (already quoted and qualified),
    /// `values` the parameter sources of the `?`s it already contains, in
    /// order — `render_leaf` prints the text as-is and adds nothing.
    Raw,
}

/// Which side of a `LIKE` pattern the wildcard sits on — the reference's
/// `LikePosition`, narrowed to the three shapes a wrapper can ask for.
///
/// A literal value gets its `%` at render time ([`crate::analyze::negate::like_pattern`]);
/// a runtime value renders as `?` and the wildcard is applied **when the reader
/// types a value into the preview**, which is why the side travels next to the
/// parameter source instead of being folded into the SQL.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LikeSide {
    /// `%value` — `likeLeft` / `notLikeLeft`.
    Left,
    /// `value%` — `likeRight` / `notLikeRight`.
    Right,
    /// `%value%` — `like` / `notLike`.
    Anywhere,
}

impl LikeSide {
    /// The side a fuzzy operator asks for; `None` for every other operator.
    pub fn of(op: Op) -> Option<LikeSide> {
        Some(match op {
            Op::Like | Op::NotLike => LikeSide::Anywhere,
            Op::LikeLeft | Op::NotLikeLeft => LikeSide::Left,
            Op::LikeRight | Op::NotLikeRight => LikeSide::Right,
            _ => return None,
        })
    }

    /// The wire form the page/state carries (`left` / `right` / `anywhere`).
    pub fn as_str(self) -> &'static str {
        match self {
            LikeSide::Left => "left",
            LikeSide::Right => "right",
            LikeSide::Anywhere => "anywhere",
        }
    }
}

/// A rendered value argument.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Value {
    Str(String),
    /// Kept as the literal text (already a numeric literal).
    Num(String),
    Bool(bool),
    Null,
    /// A runtime expression we cannot evaluate — renders as `?`. The expression
    /// text is kept so the preview can name the parameter row (`#username`)
    /// the way the IntelliJ edition's `ArgResolver` does.
    Param(String),
    /// A column reference used where a value would go — the ON lambda's
    /// `on.eq(AreaDO::getId, AddressDO::getAreaId)` right side. Renders as the
    /// qualified column, never as a parameter.
    Column(String),
    /// A rendered sub-select (`in(User::getId, AddressDO.class, sub -> …)`),
    /// already single-line, with the parameter sources its own `?`s stand for,
    /// in SQL order. The parentheses come from the operator.
    SubQuery(String, Vec<String>),
}

impl Value {
    /// `pub(super)` so the sibling fragment parser can spot runtime values the
    /// same way this module does.
    pub(super) fn is_param(&self) -> bool {
        matches!(self, Value::Param(_))
    }
}

/// One leaf condition.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Condition {
    pub connector: Connector,
    pub op: Op,
    pub column: String,
    pub values: Vec<Value>,
    /// The boolean condition prefix the call carried (`eq(cond, col, val)`),
    /// when there was one. `None` means the call was written in its plain
    /// shape. `Some(FlagKind::Runtime)` is the interesting case: the prefix
    /// exists but its value is unknown, so the condition renders as if it held
    /// and the page marks it (the reference's per-condition toggle).
    pub flag: Option<FlagKind>,
    /// The prefix argument as it was written (`StringUtils.hasText(q.getName())`),
    /// so the page's tooltip can name the expression it assumed true — the
    /// reference's `ConditionToggle.flagSource`.
    pub flag_source: Option<String>,
}

/// A condition tree node: a leaf or a parenthesized group.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CondNode {
    Leaf(Condition),
    Group {
        connector: Connector,
        inner: Vec<CondNode>,
        /// `not(consumer)` renders the group as `NOT (…)`, the reference's
        /// `Condition.Group(connector, children, negated = true)`
        /// (`QueryWrapperParser.kt:566`). The negation is a property of the
        /// group rather than a separate node kind — the reference models it the
        /// same way, so the two trees stay isomorphic.
        negated: bool,
    },
}

/// One `ORDER BY` item.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OrderBy {
    pub column: String,
    pub desc: bool,
}

/// One `union` / `unionAll` clause (MPJ's official API): the sub-select
/// rendered single-line plus the parameter sources its own `?`s stand for, in
/// SQL order. Rendered after every other clause, the reference's
/// `SqlGenerator` order (`ORDER BY` → `LIMIT` → `UNION` → `comment`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UnionClause {
    /// `UNION ALL` when true, `UNION` otherwise.
    pub all: bool,
    pub sql: String,
    /// The `#name` of every `?` in `sql`, in the order the SQL has them.
    pub params: Vec<String>,
}

/// The structured wrapper chain (before rendering).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct WrapperChain {
    pub kind: WrapperKind,
    pub table: Option<String>,
    pub conditions: Vec<CondNode>,
    pub order_by: Vec<OrderBy>,
    pub limit: Option<u64>,
    /// `limit(<runtime expression>)`: the row count only exists at runtime, so
    /// the clause renders `LIMIT ?` (the dialect's own shape, with the number
    /// left open) and the expression becomes a parameter row. `None` when the
    /// chain's limit is a literal (then [`limit`] holds it) or absent.
    ///
    /// [`limit`]: WrapperChain::limit
    pub limit_param: Option<String>,
    pub last: Option<String>,
    /// Parameter sources the `last("… ? …")` tail carries, in SQL order. MP's
    /// `last` is a raw tail with no binding, so a hand-written `?` there has no
    /// value of its own; registering it keeps the preview's parameter rows
    /// lined up with the statement instead of silently dropping a placeholder.
    pub last_params: Vec<String>,
    /// `union` / `unionAll` clauses, in call order.
    pub unions: Vec<UnionClause>,
    /// The chain-level logic-delete switches (`disableLogicDel()` and the other
    /// five MPJ methods). They override what [`inject::plan`] injects; the
    /// defaults inject both the main table's condition and the joined ones'.
    pub logic_del: inject::LogicDeleteState,
    /// Methods seen but not rendered (each also raises a `message_key`).
    pub unsupported: Vec<String>,
    /// MPJ join clauses, in call order.
    pub joins: Vec<Join>,
    /// Tables `selectAll()` / `selectAll(X.class)` named, in call order; the
    /// empty string is the main table. Expanded against the projections at
    /// render time, the way the reference builds `selectAll` columns.
    pub select_tables: Vec<String>,
    /// Columns `selectIgnore` dropped from the expanded list.
    pub select_ignored: Vec<String>,
    /// The column-name prefix `selectAll(X.class, "p")` puts before every
    /// expanded column (`p` + column), the reference's `parseSelectAll` prefix.
    pub select_prefix: Option<String>,
    /// The explicit SELECT list. Empty means "every column of the queried
    /// table(s)" — expanded at render time, the way the reference does.
    pub select: Vec<SelectColumn>,
    /// `select("…")` fragments, passed through verbatim.
    pub select_raw: Vec<String>,
    /// `selectCollection` calls kept for the post-pass that builds their
    /// sub-select joins: `(arguments, joins parsed so far)` — the position the
    /// collection join takes in the FROM clause, in call order. The reference
    /// processes collections after the whole chain is read (they reuse the ON
    /// conditions of the same-child-class `leftJoin`, which may come later).
    pub collection_calls: Vec<(Vec<String>, usize)>,
    /// `from(sub-lambda)`'s rendered sub-select (T-M21-07): the FROM clause
    /// declares `(SELECT … FROM table subAlias WHERE …) mainAlias` instead of
    /// the bare table, the outer alias being the main table's alias. `None`
    /// when the chain has no `from` call (or it refused to render).
    pub from_sub: Option<String>,
    /// `around(first, last)`'s first fragment (T-M21-09, the MPJ official
    /// `Join.around`): rendered before `SELECT`, the way the reference's
    /// `rawFirst` leads the statement.
    pub around_first: Option<String>,
    /// `first("…")`'s fragment (MP's official `first`): rendered before
    /// `SELECT`, the same position as [`around_first`] and a separate field
    /// because the two come from different calls and both may appear.
    ///
    /// [`around_first`]: WrapperChain::around_first
    pub raw_first: Option<String>,
    /// `comment("…")`'s text (MP's official `comment`): MyBatis-Plus appends it
    /// as `/* … */` at the **end** of the statement — the `Join.comment`
    /// javadoc says "会拼接在 sql 的最后面", and the reference renders it after
    /// every other clause. Its `?` is not a placeholder.
    pub comment: Option<String>,
    /// `around(first, last)`'s last fragment — or the template form's rendered
    /// text: rendered after `ORDER BY`, before `LIMIT` (MP's LAST segment
    /// position, which the reference's `rawAround` matches).
    pub around_last: Option<String>,
    /// Parameter sources the `around` last fragment contributed, in SQL order.
    pub around_params: Vec<Value>,
    /// `GROUP BY` columns / fragments.
    pub group_by: Vec<String>,
    /// `having("…", args)` with `{i}` already replaced by the rendered values.
    pub having: Option<String>,
    /// Parameters the HAVING fragment contributed, in SQL order.
    pub having_params: Vec<Value>,
    /// The main table's alias (`setAlias("x")`); MPJ's default is `t`.
    pub main_alias: Option<String>,
    pub distinct: bool,
    /// A join-update chain's SET assignments, in call order.
    pub sets: Vec<SetItem>,
    /// Parameter sources the SET side contributed, in SQL order (SET precedes
    /// WHERE, so these come before the condition parameters).
    pub set_params: Vec<Value>,
    /// A `JoinWrappers.delete` chain's delete targets, in call order.
    pub delete_targets: Vec<DeleteTarget>,
    /// `count()` on a chain wrapper (C-45): MyBatis-Plus's `ChainQuery.count()`
    /// runs `selectCount`, whose projection is `COUNT(*)` whatever columns the
    /// chain named. The chain is still a query — only the SELECT list changes.
    pub count_only: bool,
}

/// How a join combines the joined table (`LEFT JOIN` / `INNER JOIN` / …).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum JoinKind {
    Left,
    Inner,
    Right,
    Full,
}

impl JoinKind {
    fn sql(self) -> &'static str {
        match self {
            JoinKind::Left => "LEFT JOIN",
            JoinKind::Inner => "INNER JOIN",
            JoinKind::Right => "RIGHT JOIN",
            JoinKind::Full => "FULL JOIN",
        }
    }
}

/// One MPJ join clause, resolved against the joined entity's projection.
///
/// `alias` is MPJ's default (the entity class decapitalised) or the explicit
/// one from the four/five-argument form. `on` is the condition tree the chain
/// built for this join — column-to-column comparisons and any `ext` lambda
/// conditions — with every column already qualified by its own entity's alias
/// (the reference's A47 rule, restated over text).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Join {
    pub kind: JoinKind,
    pub table: String,
    pub alias: String,
    pub on: Vec<CondNode>,
    /// A raw join fragment (`leftJoin("user_address addr on t.id = addr.user_id")`)
    /// is passed through verbatim after the join keyword.
    pub raw: Option<String>,
    /// The sub-table consumer form
    /// (`leftJoin(C, t -> t.setAlias("tt").selectAll().ge(…), left, right)`):
    /// the joined relation is `(sub-select)` rather than a table. The reference
    /// renders it as `LEFT JOIN (SELECT … FROM sub tt WHERE …) tt ON …`, with
    /// the sub-alias from the lambda's `setAlias` or the class decapitalised.
    pub sub_select: Option<String>,
}

/// One column of the SELECT list: which table alias it belongs to, its column,
/// and the `AS` name (`selectAs` / the aggregate functions set one).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SelectColumn {
    pub alias: String,
    pub column: String,
    pub as_name: Option<String>,
    /// `COUNT` / `SUM` / `MAX` / `MIN` / `AVG` — wrapped around the column.
    pub function: Option<&'static str>,
    /// The column is a complete expression the renderer passes through verbatim
    /// (`selectFunc`'s template result, `selectSub`'s sub-select) — no alias
    /// prefix, no quoting, the reference's `rawExpr` channel.
    pub raw_expr: bool,
}

/// The render result.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WrapperOutput {
    pub confidence: Confidence,
    pub sql: Option<String>,
    pub chain: WrapperChain,
    /// The runtime expressions that became `?`, in the order the SQL has them.
    /// The preview shows one editable row per entry, named after the expression
    /// (`#username`), the way the IntelliJ edition's parameter column does.
    pub params: Vec<String>,
    /// Per-`?` backfill hint, parallel to [`Self::params`]: the wildcard side a
    /// `LIKE` pattern must be wrapped with when the reader types a value, the
    /// reference's `ParamHint.likePosition`. `None` for every `?` that is not a
    /// fuzzy comparison.
    pub param_hints: Vec<Option<LikeSide>>,
    /// Localization keys for the UI; empty when `Exact`.
    pub message_keys: Vec<String>,
    pub notes: Vec<String>,
}

/// The `#name` of every `?` in `sql`, in order, taken from the chain.
///
/// A leaf renders its values in order, and every leaf in the tree passed in
/// renders, so walking the tree the way `render_nodes` does yields exactly the
/// placeholders' order. Callers pass the tree the statement was built from: a
/// `false`-prefixed condition stays in `chain.conditions` for the page's list,
/// but it is filtered out before this walk, so it contributes no parameter.
pub fn param_sources(nodes: &[CondNode]) -> Vec<String> {
    param_entries(nodes)
        .into_iter()
        .map(|(source, _)| source)
        .collect()
}

/// Every `?` the tree renders, paired with the wildcard side its value needs —
/// the source [`param_sources`] collects plus the [`LikeSide`] carried next to
/// it, in the same SQL order, so callers can build `params` and
/// [`WrapperOutput::param_hints`] from one walk.
///
/// Only a leaf's own runtime value knows its side: `likeLeft(col, x)` renders
/// `?` and the reader's `x` must be backfilled as `%x`. A `?` inside a
/// sub-select is the sub-render's business (its own conditions decided the
/// side), so it contributes no hint here.
pub fn param_entries(nodes: &[CondNode]) -> Vec<(String, Option<LikeSide>)> {
    let mut out = Vec::new();
    for node in nodes {
        match node {
            CondNode::Leaf(condition) => {
                let hint = LikeSide::of(condition.op);
                for value in &condition.values {
                    match value {
                        Value::Param(source) => out.push((source.clone(), hint)),
                        // The `?`s inside a rendered sub-select stand for the
                        // sources the sub-render collected, already in SQL
                        // order (the tree order is the statement order). Their
                        // wildcard side is not guessed: the sub-select's own
                        // conditions already decided it.
                        Value::SubQuery(_, params) => {
                            out.extend(params.iter().map(|source| (source.clone(), None)));
                        }
                        _ => {}
                    }
                }
            }
            CondNode::Group { inner, .. } => out.extend(param_entries(inner)),
        }
    }
    out
}

/// One row per condition: `(id, label)`.
///
/// `id` is the node's position in the tree (`c0`, `c0.1`, …) — stable across a
/// re-render with some branches switched off, which is what lets the page keep
/// the reader's choices under the same paths. A group is one row labelled with
/// its rendered body; its children follow, so a nested `or(…)` can be switched
/// as a whole and per branch, as the reference's Wrapper rows do.
pub fn condition_labels(nodes: &[CondNode], dialect: &Dialect) -> Vec<(String, String)> {
    labels_with(nodes, CONDITION_ID_PREFIX, dialect)
}

fn labels_with(nodes: &[CondNode], prefix: &str, dialect: &Dialect) -> Vec<(String, String)> {
    let mut out = Vec::new();
    for (index, node) in nodes.iter().enumerate() {
        let id = format!("{prefix}{index}");
        let label = match node {
            CondNode::Leaf(condition) => render_leaf(condition, dialect),
            CondNode::Group { inner, negated, .. } => render_group_body(inner, *negated, dialect),
        };
        if label.is_empty() {
            continue;
        }
        out.push((id.clone(), label));
        if let CondNode::Group { inner, .. } = node {
            out.extend(labels_with(inner, &format!("{id}."), dialect));
        }
    }
    out
}

/// A group's parenthesized body, `(…)` or — for `not(consumer)` — `NOT (…)`.
/// The one place the negation turns into text, shared by [`labels_with`] and
/// [`render_nodes`] so a row's label always matches what the statement says.
fn render_group_body(inner: &[CondNode], negated: bool, dialect: &Dialect) -> String {
    let body = render_nodes(inner, dialect, false);
    match (negated, body.is_empty()) {
        (_, true) => String::new(),
        (false, false) => format!("({body})"),
        (true, false) => format!("NOT ({body})"),
    }
}

/// The prefix every condition id starts with, so a page can tell a wrapper row
/// from a mapper `<if>` id at a glance.
const CONDITION_ID_PREFIX: &str = "c";

/// The ids of the leaves a `false` condition prefix switches off.
///
/// The reference keeps such a row in the list and starts it unchecked
/// (`RawTemplate(…, defaultEnabled = flagSource != "false", …)`,
/// `QueryWrapperParser.kt:1278`): a `eq(false, User::getAge, 18)` is visible as
/// a skipped condition instead of vanishing. Rendering has to agree with that
/// row — the condition never reaches the statement and contributes no
/// parameter — so the ids are collected once here and merged into whatever the
/// reader switched off.
///
/// The ids follow [`filter_disabled`]'s rule exactly: a node's position in the
/// *original* tree, a group's children prefixed with the group's id plus a dot.
pub fn default_off_ids(chain: &WrapperChain) -> std::collections::BTreeSet<String> {
    let mut out = std::collections::BTreeSet::new();
    collect_default_off(&chain.conditions, CONDITION_ID_PREFIX, &mut out);
    out
}

fn collect_default_off(
    nodes: &[CondNode],
    prefix: &str,
    out: &mut std::collections::BTreeSet<String>,
) {
    for (index, node) in nodes.iter().enumerate() {
        let id = format!("{prefix}{index}");
        match node {
            CondNode::Leaf(leaf) => {
                if leaf.flag == Some(FlagKind::AlwaysFalse) {
                    out.insert(id);
                }
            }
            CondNode::Group { inner, .. } => {
                collect_default_off(inner, &format!("{id}."), out);
            }
        }
    }
}

/// The tree with the branches the reader switched off removed. Ids are the
/// positions in the *original* tree, so a switch keeps meaning the same node
/// after its neighbours changed.
fn filter_disabled(
    nodes: &[CondNode],
    prefix: &str,
    disabled: &std::collections::BTreeSet<String>,
) -> Vec<CondNode> {
    let mut out = Vec::new();
    for (index, node) in nodes.iter().enumerate() {
        let id = format!("{prefix}{index}");
        if disabled.contains(&id) {
            continue;
        }
        match node {
            CondNode::Leaf(leaf) => out.push(CondNode::Leaf(leaf.clone())),
            CondNode::Group {
                connector,
                inner,
                negated,
            } => out.push(CondNode::Group {
                connector: *connector,
                inner: filter_disabled(inner, &format!("{id}."), disabled),
                negated: *negated,
            }),
        }
    }
    out
}

// ---------------------------------------------------------------------------
// Entry point
// ---------------------------------------------------------------------------

/// Render a wrapper source snippet.
///
/// `columns` supplies the field → column projection; `dialect` controls pagination
/// shape and identifier quoting.
pub fn render(text: &str, columns: &EntityColumns, dialect: &Dialect) -> WrapperOutput {
    render_with(text, columns, dialect, &std::collections::BTreeSet::new())
}

/// [`render`] with the condition branches the preview's reader switched off.
///
/// The returned `chain` keeps the *whole* tree — the page draws one row per
/// node and needs the switched-off ones to stay listed — while `sql` and
/// `params` come from the filtered tree.
pub fn render_with(
    text: &str,
    columns: &EntityColumns,
    dialect: &Dialect,
    disabled: &std::collections::BTreeSet<String>,
) -> WrapperOutput {
    render_with_alias(text, columns, dialect, disabled, None)
}

/// [`render_with`] under an explicit main-table alias: a sub-table consumer
/// renders its joined relation as a sub-select declared under the sub-alias
/// (`(SELECT … FROM sub tt WHERE …) tt`), so every qualified column inside it
/// has to use that name rather than the `t` default.
pub fn render_with_alias(
    text: &str,
    columns: &EntityColumns,
    dialect: &Dialect,
    disabled: &std::collections::BTreeSet<String>,
    alias: Option<&str>,
) -> WrapperOutput {
    render_with_alias_compact(text, columns, dialect, disabled, alias, false)
}

/// [`render_with_alias`], with an explicit compact flag: `false` renders the
/// multi-line clause layout the reference defaults to (`compact = false`),
/// `true` the single-line one its nested sub-selects use.
pub fn render_with_alias_compact(
    text: &str,
    columns: &EntityColumns,
    dialect: &Dialect,
    disabled: &std::collections::BTreeSet<String>,
    alias: Option<&str>,
    compact: bool,
) -> WrapperOutput {
    render_inner(
        text, columns, dialect, disabled, alias, false, compact, true, 0,
    )
}

/// A nested statement (`from(sub)` / a joined sub-table): rendered with the
/// same rules, but **without** the entity-annotation injection. The injection
/// belongs to the statement the user wrote, not to a relation or a sub-select
/// embedded in it (the reference injects into the top-level statement model).
///
/// `depth` is how many statements enclose this one; it feeds [`Ctx::depth`] so
/// the lambda recursion guard sees sub-selects and `and(w -> …)` groups as the
/// one recursion they are.
#[allow(clippy::too_many_arguments)]
fn render_nested_with_alias(
    text: &str,
    columns: &EntityColumns,
    dialect: &Dialect,
    alias: Option<&str>,
    sub_column_values: bool,
    compact: bool,
    depth: usize,
) -> WrapperOutput {
    render_inner(
        text,
        columns,
        dialect,
        &Default::default(),
        alias,
        sub_column_values,
        compact,
        false,
        depth,
    )
}

/// A `selectSub` lambda rendered as its own statement: method-reference values
/// resolve as bare columns (`eq(RefundEntity::getOrderId, OrderEntity::getId)`
/// → `order_id = id`), the way the reference's `QueryWrapperParser` treats a
/// `ColumnArg` right side — there is no alias context inside a sub-select, so
/// the column renders without one.
///
/// `depth` is the enclosing statement count, as in [`render_nested_with_alias`].
fn render_sub_statement(
    text: &str,
    columns: &EntityColumns,
    dialect: &Dialect,
    depth: usize,
) -> WrapperOutput {
    // Sub-selects render compact (single-line): the reference passes
    // `compact = true` to every nested `generate` — the statement lives
    // inside parentheses of the outer one.
    render_nested_with_alias(text, columns, dialect, None, true, true, depth)
}

#[allow(clippy::too_many_arguments)]
fn render_inner(
    text: &str,
    columns: &EntityColumns,
    dialect: &Dialect,
    disabled: &std::collections::BTreeSet<String>,
    alias: Option<&str>,
    sub_column_values: bool,
    compact: bool,
    inject_entity_conditions: bool,
    depth: usize,
) -> WrapperOutput {
    // MPJ recognition must come from the whole text, not from the call list: a
    // chain written `JoinWrappers.lambda(User.class)` names its factory in the
    // *call* (`lambda`), while `new MPJLambdaWrapper<User>()` names it in the
    // construction — neither contains the plain `LambdaQueryWrapper` token.
    let mpj = text.contains("MPJLambdaWrapper")
        || text.contains("MPJQueryWrapper")
        || text.contains("JoinWrappers")
        || text.contains("MPJWrappers");

    let mut ctx = Ctx {
        columns,
        notes: Vec::new(),
        message_keys: Vec::new(),
        partial: false,
        unresolved: false,
        mpj,
        main_alias: alias.unwrap_or("t").to_string(),
        join_aliases: Vec::new(),
        join_seq: 0,
        join_classes: Vec::new(),
        on_mode: false,
        sub_column_values,
        dialect,
        set_entity_seq: 0,
        unmapped_class: String::new(),
        unmapped_parents: Vec::new(),
        depth,
    };

    // N-2: refuse a chain nested past the limit before anything else reads a
    // lambda body. The depth is this statement's own lambda nesting plus the
    // statements enclosing it (`ctx.depth`), so a sub-select ten levels down
    // that nests one more lambda is refused as a whole. The scan is linear and
    // non-recursive, which is what makes refusing a 10⁴-level chain cheap.
    if depth + lambda_nest_depth(text) > MAX_NEST_DEPTH {
        return too_deep(non_empty(&columns.table));
    }

    let calls = extract_calls(text);
    let detected = detect_kind(text);
    // A bare `new LambdaQueryWrapper<User>()` has no chain calls but is still a
    // valid (unconditional) wrapper: it renders a plain SELECT. Only text with
    // neither a wrapper type nor any call is "not a wrapper".
    if calls.is_empty() && detected.is_none() {
        return WrapperOutput {
            confidence: Confidence::Unresolved,
            sql: None,
            chain: WrapperChain {
                table: non_empty(&columns.table),
                ..Default::default()
            },
            params: Vec::new(),
            param_hints: Vec::new(),
            message_keys: vec!["wrapper.not_a_wrapper".to_string()],
            notes: vec!["no wrapper class or method call found in the source".to_string()],
        };
    }

    // Pre-scan the join aliases: a condition may name a joined entity before
    // the join call appears in the chain, and the alias has to be known by then.
    // A class join's default is the join's ordinal (`t1`, `t2`, …, C-47), so the
    // scan counts every join — a raw-fragment join occupies its ordinal even
    // though it names no class.
    if mpj {
        let mut seq = 0usize;
        for call in &calls {
            if !is_join_method(&call.name) && call.name != "join" {
                continue;
            }
            let class_args = if call.name == "join" {
                // The string form puts the keyword first (C-48).
                &call.args[1.min(call.args.len())..]
            } else {
                &call.args[..]
            };
            seq += 1;
            let Some(class) = class_args.first().and_then(|a| class_literal(a)) else {
                continue;
            };
            let alias = class_args
                .get(1)
                .and_then(|a| string_literal(a))
                .unwrap_or_else(|| format!("t{seq}"));
            ctx.join_aliases.push((class, alias));
        }
    }

    let kind = detected.unwrap_or(WrapperKind::Query);
    let mut chain = WrapperChain {
        kind,
        table: non_empty(&columns.table),
        main_alias: if mpj {
            Some(ctx.main_alias.clone())
        } else {
            None
        },
        ..Default::default()
    };

    let mut pending = Connector::And;
    let nodes = parse_calls(&calls, &mut pending, &mut chain, &mut ctx);

    chain.conditions = nodes;

    // `selectCollection` sub-select joins: built after the whole chain is read,
    // because each collection reuses the ON conditions of the same-child-class
    // `leftJoin` — which the source may declare after the collection call.
    if mpj && !chain.collection_calls.is_empty() {
        apply_collections(&mut chain, &mut ctx);
    }

    // Missing table is a hard stop: the statement can't be built.
    if chain.table.is_none() {
        ctx.unresolved = true;
        push_key(&mut ctx, "wrapper.table_unknown");
        ctx.notes
            .push("the entity table is unknown; pass EntityColumns.table".to_string());
    }
    // A plain update wrapper with at least one usable `set` call names the whole
    // statement (C-61): `UPDATE <table> SET … WHERE …`, which is what MP's
    // `Update` injection produces. Without a `set` the wrapper is only the
    // condition fragment — UPDATE and SET come from the mapper, and the render
    // says so instead of inventing a SET list.
    if chain.kind == WrapperKind::Update && !mpj && chain.sets.is_empty() {
        ctx.partial = true;
        push_key(&mut ctx, "wrapper.update_fragment_only");
        ctx.notes.push(
            "update wrappers render only the condition fragment; UPDATE/SET come from the mapper"
                .to_string(),
        );
    }
    // A join-update with no usable SET call is not an UPDATE: the statement
    // would be syntactically wrong, not just less specific. The reference
    // warns about the dropped calls instead; here the whole render refuses.
    if chain.kind == WrapperKind::Update && mpj && chain.sets.is_empty() {
        ctx.unresolved = true;
        push_key(&mut ctx, "wrapper.update_set_missing");
        ctx.notes.push(
            "no `set` call of this join-update chain could be resolved; an UPDATE without SET is not a statement".to_string(),
        );
    }

    let confidence = if ctx.unresolved {
        Confidence::Unresolved
    } else if ctx.partial {
        Confidence::Partial
    } else {
        Confidence::Exact
    };

    // The SQL comes from the switched-on branches only; the chain keeps the
    // whole tree so the page can still list what the reader switched off. A
    // `false` condition prefix starts its row off (the reference's
    // `defaultEnabled = false`), so its ids join the switched-off set instead
    // of the leaf being dropped at parse time.
    let mut effective = chain.clone();
    let mut switched_off = default_off_ids(&chain);
    switched_off.extend(disabled.iter().cloned());
    effective.conditions = filter_disabled(&chain.conditions, CONDITION_ID_PREFIX, &switched_off);

    // `@Version` / `@TableLogic` injection. The decision is made on the parsed
    // chain, not on the filtered copy: a condition the reader merely switched
    // off still means the source already named the column, so the reference's
    // duplicate-suppression rule keeps applying. Only the SQL text changes — the
    // chain the page lists stays untouched (the reference's `toggle = null`).
    let injection = if confidence == Confidence::Unresolved || !inject_entity_conditions {
        inject::Injection::default()
    } else {
        inject::plan(&chain, columns, chain.main_alias.as_deref(), dialect)
    };

    let sql = match (confidence, chain.kind) {
        (Confidence::Unresolved, _) => None,
        (_, WrapperKind::Query) => Some(render_select(
            &effective, columns, dialect, compact, &injection,
        )),
        // A join-update chain (`JoinWrappers.update(C)`) renders the whole
        // UPDATE — joins, SET and WHERE — the way the reference's
        // `UpdateJoinConverter` does. A plain update wrapper keeps the
        // fragment-only shape: UPDATE/SET come from the mapper.
        (_, WrapperKind::Update) if mpj => {
            Some(render_update(&effective, dialect, compact, &injection))
        }
        (_, WrapperKind::Delete) => Some(render_delete(
            &effective, columns, dialect, compact, &injection,
        )),
        // A plain update wrapper with a SET list is a whole statement now
        // (C-61); one without is still only its condition fragment.
        (_, WrapperKind::Update) => {
            render_update_plain(&effective, dialect, compact, &injection, &ctx.main_alias)
                .or_else(|| render_fragment(&effective, dialect, compact, &injection))
        }
    };
    // `comment("…")` renders as `/* … */` at the end of the statement: MP's
    // `sqlComment` is appended last by every injected method (`SelectList`,
    // `Update`, `Delete` alike), and the reference appends it after all
    // clauses. A plain update wrapper renders only its `WHERE` fragment — not a
    // statement — so there is nothing for the comment to trail.
    let sql = match (&sql, &chain.comment, chain.kind) {
        (Some(text), Some(comment), kind) if kind != WrapperKind::Update || mpj => Some(format!(
            "{text}{}/* {comment} */",
            if compact { " " } else { "\n" }
        )),
        _ => sql,
    };

    // The parameter order follows the statement: SET (`t.col = ?`) precedes
    // WHERE, and HAVING comes after the conditions.
    let mut params = Vec::new();
    // Built alongside `params`, one entry per `?` in the same order: the
    // wildcard side the reader's value must be wrapped with when the `?` stands
    // for a fuzzy comparison. Only the condition tree can know a side; every
    // other `?` (SET, injected WHERE, HAVING, `around`, LIMIT, UNION, `last`)
    // gets `None`, so the two lists stay the same length by construction.
    let mut param_hints: Vec<Option<LikeSide>> = Vec::new();
    for value in &chain.set_params {
        if let Value::Param(source) = value {
            params.push(source.clone());
            param_hints.push(None);
        }
    }
    // The `setUpdateEntity` approximation and `set(col, ?)`-style entries
    // carry their runtime value as an Assign, not a raw fragment.
    for item in &chain.sets {
        if let SetItem::Assign {
            value: Value::Param(source),
            ..
        } = item
        {
            params.push(source.clone());
            param_hints.push(None);
        }
    }
    // The one stretch that carries hints: the leaves' own runtime values, in
    // tree order, each with the wildcard side of its operator.
    let entries = param_entries(&effective.conditions);
    params.extend(entries.iter().map(|(source, _)| source.clone()));
    param_hints.extend(entries.iter().map(|(_, hint)| *hint));
    // The injected WHERE condition trails every user condition, so its `?`
    // comes after theirs.
    params.extend(injection.params.iter().cloned());
    params.extend(chain.having_params.iter().filter_map(|value| match value {
        Value::Param(source) => Some(source.clone()),
        _ => None,
    }));
    // The around fragment renders after HAVING and before LIMIT, so its
    // parameters join the order there.
    params.extend(chain.around_params.iter().filter_map(|value| match value {
        Value::Param(source) => Some(source.clone()),
        _ => None,
    }));
    // LIMIT → UNION → `last`: the render order of `render_clauses`, and the
    // order of the `?`s their own clauses carry.
    if let Some(source) = &chain.limit_param {
        params.push(source.clone());
    }
    for union in &chain.unions {
        params.extend(union.params.iter().cloned());
    }
    params.extend(chain.last_params.iter().cloned());
    // The fragment `?`s added above are never fuzzy: pad the hints to the
    // parameter count instead of tracking each `extend` separately. Padding
    // must never truncate — a hint with no `?` to sit behind would mean the two
    // walks diverged, so the shorter side is checked first.
    debug_assert!(
        param_hints.len() <= params.len(),
        "param_hints ({}) outran params ({})",
        param_hints.len(),
        params.len()
    );
    param_hints.resize(params.len(), None);
    debug_assert_eq!(
        param_hints.len(),
        params.len(),
        "param_hints must stay parallel to params"
    );
    ctx.notes.extend(injection.notes.iter().cloned());
    WrapperOutput {
        confidence,
        sql,
        chain,
        // Parallel to `params`: the wildcard side of each `?` that came from a
        // fuzzy comparison (`LIKE` / `NOT LIKE` and their left/right forms).
        // Built in the same walk as `params` so the two lists cannot drift.
        param_hints,
        params,
        message_keys: ctx.message_keys,
        notes: ctx.notes,
    }
}

// ---------------------------------------------------------------------------
// Parsing
// ---------------------------------------------------------------------------

pub(super) struct Ctx<'a> {
    pub(super) columns: &'a EntityColumns,
    pub(super) notes: Vec<String>,
    pub(super) message_keys: Vec<String>,
    pub(super) partial: bool,
    pub(super) unresolved: bool,
    /// True once the chain is recognised as MPJ (`MPJLambdaWrapper`,
    /// `JoinWrappers`, `MPJWrappers`): every column reference then resolves
    /// against its own entity's alias, and the statement renders with table
    /// aliases instead of `SELECT *`.
    pub(super) mpj: bool,
    /// The main table's alias (`t`, or `setAlias("x")`).
    pub(super) main_alias: String,
    /// Explicit join aliases the chain declared, `(class, alias)`, collected by
    /// the pre-scan so a condition before the join call still resolves.
    pub(super) join_aliases: Vec<(String, String)>,
    /// How many joins the parser has read. MPJ's default alias for a class join
    /// is `t<ordinal>` (C-47), so the ordinal is the join's position in the
    /// statement, not a property of the class.
    pub(super) join_seq: usize,
    /// The entity class each parsed join belongs to, parallel to
    /// `chain.joins` — `None` for raw fragments and collection joins. The
    /// `selectCollection` post-pass matches a collection to the same-child-class
    /// join it replaces through this list.
    pub(super) join_classes: Vec<Option<String>>,
    /// True while parsing an ON lambda: the second argument of a comparison is
    /// a column reference, not a value.
    pub(super) on_mode: bool,
    /// True inside a `selectSub` sub-statement: a method-reference value
    /// resolves as a bare column (no alias — a sub-select has no alias
    /// context), the reference's `ColumnArg` column-comparison semantics.
    pub(super) sub_column_values: bool,
    /// The dialect, for rendering `HAVING` fragments and their values at parse
    /// time (the fragment is baked once, in call order).
    pub(super) dialect: &'a Dialect,
    /// How many `setEntity` calls this chain has expanded — the reference's
    /// `setEntitySeq`, which keeps the parameter keys of two expansions apart
    /// (`query.id` then `query#2.id`) instead of letting the second silently
    /// overwrite the first in the parameter panel.
    pub(super) set_entity_seq: usize,
    /// The entity the last column lookup failed on, and the ancestors of that
    /// entity whose source the project index could not supply. The failure
    /// note reads these so a field that may live in an unreadable base class
    /// is never reported as "not a field".
    pub(super) unmapped_class: String,
    pub(super) unmapped_parents: Vec<String>,
    /// How many lambda / sub-statement levels enclose the call list being
    /// parsed. [`parse_calls`] recurses into every `.and(w -> …)` body and
    /// every sub-select, and a hand-written or machine-generated chain can
    /// nest without bound (N-2). The guard stops *before* recursing: a native
    /// stack overflow is not a panic and `catch_unwind` cannot catch it
    /// (`panic = "abort"` in release), the same reason `render::MAX_NEST_DEPTH`
    /// exists. Raised by one on the way into a nested body.
    pub(super) depth: usize,
}

/// `messageKey`: the chain nests lambda bodies or sub-selects deeper than
/// [`MAX_NEST_DEPTH`]. The render is `Unresolved` and ships no SQL. The key is
/// the renderer's own (`xml.too_deep` is the XML renderer's); it is not in
/// `src/i18n.rs` yet — registered in `docs/registration/L-B-engine-wrapper.md`.
pub const KEY_TOO_DEEP: &str = "wrapper.too_deep";

/// How many lambda bodies / sub-selects a chain may nest. 10 is far above what
/// a hand-written wrapper does (two or three `and(w -> …)` levels is already
/// unusual); deeper input is a machine-generated or hostile chain, which is
/// exactly the input the MCP surface can be handed (`sqlv_render_sql`,
/// `kind=wrapper`, ≤ 1 MiB). The limit counts the nesting, not the number of
/// conditions: a flat chain of any length is unaffected.
pub const MAX_NEST_DEPTH: usize = 10;

/// N-2: the deepest lambda nesting of `text`, counted without recursing.
///
/// One pass over the bytes: a stack of frames, one per `(`. A `->` inside a
/// frame marks it as a lambda body; on `)` the frame's depth is `1 + the
/// deepest child` when it is a lambda, else just `the deepest child`. Sibling
/// lambdas (`and(w -> …).and(w -> …)`) are two frames at the same level and
/// do not add up; `and(w -> w.and(x -> …))` does.
///
/// This is the pre-scan that keeps a 10⁴-level chain from costing quadratic
/// time before the recursion guard in [`enter_nested_body`] gets to say no: it
/// is linear, and a text over the limit is refused right here.
pub fn lambda_nest_depth(text: &str) -> usize {
    let bytes = text.as_bytes();
    // `(is_lambda, deepest_child)` per open frame.
    let mut stack: Vec<(bool, usize)> = Vec::new();
    let mut deepest = 0usize;
    let mut index = 0usize;
    while index < bytes.len() {
        match bytes[index] {
            b'"' | b'\'' => {
                index = skip_string(bytes, index);
                continue;
            }
            b'/' if bytes.get(index + 1) == Some(&b'/') => {
                while index < bytes.len() && bytes[index] != b'\n' {
                    index += 1;
                }
                continue;
            }
            b'/' if bytes.get(index + 1) == Some(&b'*') => {
                index += 2;
                while index + 1 < bytes.len() && !(bytes[index] == b'*' && bytes[index + 1] == b'/')
                {
                    index += 1;
                }
                index = (index + 2).min(bytes.len());
                continue;
            }
            b'(' => stack.push((false, 0)),
            b')' => {
                if let Some((is_lambda, child)) = stack.pop() {
                    let depth = child + usize::from(is_lambda);
                    deepest = deepest.max(depth);
                    if let Some((_, parent_child)) = stack.last_mut() {
                        *parent_child = (*parent_child).max(depth);
                    }
                }
            }
            b'-' if bytes.get(index + 1) == Some(&b'>') => {
                if let Some((is_lambda, _)) = stack.last_mut() {
                    *is_lambda = true;
                }
                index += 2;
                continue;
            }
            _ => {}
        }
        index += 1;
    }
    deepest
}

/// The unresolved result for a chain nested past [`MAX_NEST_DEPTH`].
fn too_deep(table: Option<String>) -> WrapperOutput {
    WrapperOutput {
        confidence: Confidence::Unresolved,
        sql: None,
        chain: WrapperChain {
            table,
            ..Default::default()
        },
        params: Vec::new(),
        param_hints: Vec::new(),
        message_keys: vec![KEY_TOO_DEEP.to_string()],
        notes: vec![format!(
            "the chain nests lambda bodies or sub-selects deeper than {MAX_NEST_DEPTH}; no SQL is emitted"
        )],
    }
}

/// N-2: whether the parser may open one more nested body. At or past the limit
/// the render turns `Unresolved` with [`KEY_TOO_DEEP`] and the caller reads no
/// further — the caller's own `return` then drops what it had collected, which
/// is fine because `Unresolved` ships no SQL.
///
/// The check is against the depth *before* entering, so a chain nested exactly
/// [`MAX_NEST_DEPTH`] deep renders and one level more does not.
fn enter_nested_body(ctx: &mut Ctx) -> bool {
    if ctx.depth >= MAX_NEST_DEPTH {
        ctx.unresolved = true;
        ctx.partial = false;
        push_key(ctx, KEY_TOO_DEEP);
        if !ctx.notes.iter().any(|note| note.contains("deeper than")) {
            ctx.notes.push(format!(
                "the chain nests lambda bodies or sub-selects deeper than {MAX_NEST_DEPTH}; no SQL is emitted"
            ));
        }
        return false;
    }
    true
}

/// Runs `body` one nesting level deeper. Paired with [`enter_nested_body`]:
/// the caller checks first, then recurses through here.
fn nested<T>(ctx: &mut Ctx, body: impl FnOnce(&mut Ctx) -> T) -> T {
    ctx.depth += 1;
    let out = body(ctx);
    ctx.depth -= 1;
    out
}

/// Carries a sub-render's [`KEY_TOO_DEEP`] up to the enclosing statement: a
/// sub-select refused for depth is the whole statement refused for depth, and
/// the reader should see that reason rather than a generic "could not render".
fn bubble_too_deep(sub: &WrapperOutput, ctx: &mut Ctx) {
    if sub.message_keys.iter().any(|key| key == KEY_TOO_DEEP) {
        ctx.unresolved = true;
        ctx.partial = false;
        push_key(ctx, KEY_TOO_DEEP);
        if !ctx.notes.iter().any(|note| note.contains("deeper than")) {
            ctx.notes.push(format!(
                "the chain nests lambda bodies or sub-selects deeper than {MAX_NEST_DEPTH}; no SQL is emitted"
            ));
        }
    }
}

/// `messageKey`: an `…IfExists` / `…IfNotEmpty` condition carries a runtime
/// value, so whether the condition exists at run time is not known; it renders
/// as if it did. Not in `src/i18n.rs` yet — registered in
/// `docs/registration/L-B-engine-wrapper.md`.
pub const KEY_IF_EXISTS_RUNTIME: &str = "wrapper.if_exists.runtime_value";

/// The method an `…IfExists` / `…IfNotEmpty` call is a variant of (W2-1, C-42).
///
/// MPJ appends these conditions only when the value exists — not null, not an
/// empty string, not an empty collection — and otherwise renders exactly the
/// base method's condition. The suffix is stripped once, here, so every base
/// arm (`eq`, `like`, `between`, `in`, … and the negated families) handles its
/// variants without knowing they exist.
#[derive(Debug, Clone, PartialEq, Eq)]
struct ConditionVariant {
    /// The base method name (`eqIfExists` → `eq`); the call's own name when it
    /// is not a variant.
    base: String,
    /// `None` for a plain method; `Some(true)` for `…IfNotEmpty` (an empty
    /// collection counts as absent too), `Some(false)` for `…IfExists`.
    variant: Option<bool>,
}

impl ConditionVariant {
    fn of(name: &str) -> Self {
        for (suffix, non_empty) in [("IfNotEmpty", true), ("IfExists", false)] {
            if let Some(base) = name.strip_suffix(suffix)
                && op_of(base).is_some()
            {
                return ConditionVariant {
                    base: base.to_string(),
                    variant: Some(non_empty),
                };
            }
        }
        ConditionVariant {
            base: name.to_string(),
            variant: None,
        }
    }

    /// Decides whether this call's value is known to be absent.
    ///
    /// The value is the last argument — the one after the column, with a
    /// boolean prefix in front of it, the way [`parse_leaf`] reads it. Only a
    /// literal can prove absence; anything that is not a literal is
    /// [`Absence::Runtime`], and the caller says so rather than dropping the
    /// condition on a guess.
    fn absence(&self, args: &[String]) -> Absence {
        if self.variant.is_none() {
            return Absence::Present;
        }
        let Some(raw) = args.last() else {
            return Absence::Runtime;
        };
        match parse_value(raw) {
            Value::Null => Absence::Proven,
            Value::Str(text) if text.is_empty() => Absence::Proven,
            Value::Str(_)
            | Value::Num(_)
            | Value::Bool(_)
            | Value::Column(_)
            | Value::SubQuery(..) => Absence::Present,
            // `inIfNotEmpty(col, ids)`: the one collection shape whose emptiness
            // the text can prove is a factory call with no elements.
            Value::Param(expression)
                if self.variant == Some(true) && is_empty_collection(&expression) =>
            {
                Absence::Proven
            }
            Value::Param(_) => Absence::Runtime,
        }
    }
}

/// Whether an `…IfExists` / `…IfNotEmpty` call's value is known to be absent.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Absence {
    /// The value is a literal the runtime would skip: `null`, an empty string,
    /// or an empty collection literal. The condition is not rendered, and
    /// that is a fact, not a downgrade.
    Proven,
    /// The value is a runtime expression: it may or may not exist at run time.
    Runtime,
    /// The value is a non-empty literal: the condition is certainly appended.
    Present,
}

/// The empty-collection factories: `Arrays.asList()`, `List.of()`, `Set.of()`,
/// `Collections.emptyList()`, each with or without its `java.util.` qualifier.
const EMPTY_COLLECTIONS: [&str; 10] = [
    "Arrays.asList()",
    "List.of()",
    "Set.of()",
    "Collections.emptyList()",
    "Collections.emptySet()",
    "java.util.Arrays.asList()",
    "java.util.List.of()",
    "java.util.Set.of()",
    "java.util.Collections.emptyList()",
    "java.util.Collections.emptySet()",
];

fn is_empty_collection(expression: &str) -> bool {
    let text = expression.trim();
    EMPTY_COLLECTIONS.iter().any(|known| text.ends_with(known))
}

/// The methods whose effect cannot be left out of the SQL: dropping them
/// changes which rows and which columns the statement returns.
///
/// `.apply("...")` merely narrows a condition the renderer did not understand —
/// the statement still means "these rows, with one filter missing", which
/// `Partial` says honestly. A dropped `leftJoin` or `selectAll` is different in
/// kind: `selectList(new MPJLambdaWrapper<User>().selectAll().leftJoin(...))`
/// narrows nothing, it *builds the row shape*, and rendering
/// `SELECT * FROM user` for it hands the reader a statement the query does not
/// produce and that may well select from the wrong rows.
///
/// So this set is "loses structure", not "unsupported": such a chain is
/// [`Confidence::Unresolved`] and ships no SQL, exactly like an unmapped field.
const STRUCTURAL_METHODS: [&str; 10] = [
    "selectFunc",
    "selectSub",
    "selectCollection",
    "selectAssociation",
    "selectMax",
    "selectMin",
    "selectSum",
    "selectAvg",
    "from",
    "around",
];

/// Whether a call builds a FROM-side join clause.
fn is_join_method(name: &str) -> bool {
    matches!(name, "leftJoin" | "innerJoin" | "rightJoin" | "fullJoin")
}

/// A chain-argument entity class (`Car.class` → `Car`). Bare identifiers that
/// merely look like classes are rejected — the `.class` suffix is what MPJ
/// writes.
fn class_literal(arg: &str) -> Option<String> {
    let text = arg.trim();
    let class = text.strip_suffix(".class")?;
    if class.is_empty()
        || !class
            .chars()
            .all(|c| c.is_alphanumeric() || c == '_' || c == '$' || c == '.')
    {
        return None;
    }
    Some(class.rsplit('.').next().unwrap_or(class).to_string())
}

pub(super) fn push_key(ctx: &mut Ctx, key: &str) {
    if !ctx.message_keys.iter().any(|k| k == key) {
        ctx.message_keys.push(key.to_string());
    }
}

struct Call {
    name: String,
    args: Vec<String>,
}

/// Extract `name(args)` calls at punctuation depth 0, skipping strings/comments.
fn extract_calls(text: &str) -> Vec<Call> {
    let bytes = text.as_bytes();
    let mut out = Vec::new();
    let mut depth = 0i32;
    let mut i = 0usize;
    while i < bytes.len() {
        let c = bytes[i] as char;
        match c {
            '"' | '\'' => i = skip_string(bytes, i),
            '/' if bytes.get(i + 1) == Some(&b'/') => {
                while i < bytes.len() && bytes[i] != b'\n' {
                    i += 1;
                }
            }
            '/' if bytes.get(i + 1) == Some(&b'*') => {
                i += 2;
                while i + 1 < bytes.len() && !(bytes[i] == b'*' && bytes[i + 1] == b'/') {
                    i += 1;
                }
                i = (i + 2).min(bytes.len());
            }
            '(' => {
                depth += 1;
                i += 1;
            }
            ')' => {
                depth = (depth - 1).max(0);
                i += 1;
            }
            '.' if depth == 0 => {
                if let Some((call, next)) = try_call(text, bytes, i) {
                    out.push(call);
                    i = next;
                } else {
                    i += 1;
                }
            }
            _ => i += 1,
        }
    }
    out
}

fn skip_string(bytes: &[u8], start: usize) -> usize {
    let quote = bytes[start];
    let mut i = start + 1;
    while i < bytes.len() {
        if bytes[i] == b'\\' {
            i += 2;
        } else if bytes[i] == quote {
            return i + 1;
        } else {
            i += 1;
        }
    }
    i
}

/// Try to read a `.name(args)` call whose dot is at `dot`.
fn try_call(text: &str, bytes: &[u8], dot: usize) -> Option<(Call, usize)> {
    let mut j = dot + 1;
    while j < bytes.len() && bytes[j] == b' ' {
        j += 1;
    }
    let name_start = j;
    while j < bytes.len() && (bytes[j].is_ascii_alphanumeric() || bytes[j] == b'_') {
        j += 1;
    }
    if j == name_start {
        return None;
    }
    let name = text[name_start..j].to_string();
    while j < bytes.len() && bytes[j] == b' ' {
        j += 1;
    }
    if bytes.get(j) != Some(&b'(') {
        return None;
    }
    // Find the matching close paren.
    let mut depth = 0i32;
    let mut k = j;
    while k < bytes.len() {
        match bytes[k] {
            b'"' | b'\'' => {
                k = skip_string(bytes, k);
                continue;
            }
            b'(' => depth += 1,
            b')' => {
                depth -= 1;
                if depth == 0 {
                    let args = split_args(&text[j + 1..k]);
                    return Some((Call { name, args }, k + 1));
                }
            }
            _ => {}
        }
        k += 1;
    }
    None
}

/// Split a call's argument text on top-level commas (respecting nested (), [], {}, strings).
pub(super) fn split_args(text: &str) -> Vec<String> {
    let bytes = text.as_bytes();
    let mut out = Vec::new();
    let mut depth = 0i32;
    let mut start = 0usize;
    let mut i = 0usize;
    while i < bytes.len() {
        match bytes[i] {
            b'"' | b'\'' => {
                i = skip_string(bytes, i);
                continue;
            }
            b'(' | b'[' | b'{' => depth += 1,
            b')' | b']' | b'}' => depth = (depth - 1).max(0),
            b',' if depth == 0 => {
                let arg = text[start..i].trim();
                if !arg.is_empty() {
                    out.push(arg.to_string());
                }
                start = i + 1;
            }
            _ => {}
        }
        i += 1;
    }
    let tail = text[start..].trim();
    if !tail.is_empty() {
        out.push(tail.to_string());
    }
    out
}

fn detect_kind(text: &str) -> Option<WrapperKind> {
    // The MPJ join-update/delete factories name their statement family in the
    // factory call; check them first, before the substring `Wrapper` rules
    // below could mistake them for query chains.
    if text.contains("JoinWrappers.update(") || text.contains("JoinWrappers.updateAndNull(") {
        return Some(WrapperKind::Update);
    }
    if text.contains("JoinWrappers.delete(") {
        return Some(WrapperKind::Delete);
    }
    // Check the longer/more specific names first: "LambdaQueryWrapper" contains
    // the substring "QueryWrapper".
    for (name, kind) in [
        ("LambdaUpdateWrapper", WrapperKind::Update),
        ("UpdateWrapper", WrapperKind::Update),
        ("LambdaQueryWrapper", WrapperKind::Query),
        ("QueryWrapper", WrapperKind::Query),
    ] {
        if text.contains(name) {
            return Some(kind);
        }
    }
    if text.contains("lambdaUpdate") || text.contains("lambdaQuery") {
        return Some(if text.contains("lambdaUpdate") {
            WrapperKind::Update
        } else {
            WrapperKind::Query
        });
    }
    None
}

fn parse_calls(
    calls: &[Call],
    pending: &mut Connector,
    chain: &mut WrapperChain,
    ctx: &mut Ctx,
) -> Vec<CondNode> {
    let mut nodes = Vec::new();
    for call in calls {
        // W2-1 (C-42): MPJ's "append only when the value exists" variants —
        // `eqIfExists` / `likeIfExists` (12 methods, 1.4.9+),
        // `betweenIfExists` / `notBetweenIfExists` and `inIfNotEmpty` /
        // `notInIfNotEmpty` (1.5.6+). Their runtime rule is "skip the condition
        // when the value is null / an empty string / an empty collection";
        // otherwise the condition is the base method's. The suffix is stripped
        // here and the base arm renders it, the reference's own normalisation
        // (`QueryWrapperParser.parseInternal`).
        let variant = ConditionVariant::of(&call.name);
        let name = variant.base.as_str();
        match name {
            // Factory / meta calls that build the wrapper, not conditions. A
            // non-MPJ chain's `delete` is the mapper's consumption point, a
            // no-op here; the join-delete's `delete(X.class, …)` names the
            // tables to delete.
            "lambdaQuery" | "query" | "lambdaUpdate" | "update" | "lambda" => {}
            // Marker methods with no SQL of their own: `stringQuery()` and
            // `lambda()` convert between the two wrapper dialects,
            // `pageByMain()` only steers the paging COUNT towards the main
            // table, and MPJ's `fill(...)` fills result objects after the
            // query. None of them changes the statement, and none of them is a
            // custom method of the reader — recording them as "unsupported"
            // would report a defect that is not there.
            "stringQuery" | "pageByMain" | "fill" => {}
            // C-45: a chain wrapper's *consumption* methods. `list()` /
            // `one()` / `listObjs()` run the statement the chain already
            // describes — they change the result type, not the SQL — and
            // `count()` runs `selectCount`, whose projection is `COUNT(*)`
            // whatever columns the chain named. Recording them as unsupported
            // reported a defect on the most common MyBatis-Plus shape there is
            // (`service.lambdaQuery().eq(…).list()`).
            "list" | "one" | "listObjs" | "topOne" => {}
            "count" if call.args.is_empty() => chain.count_only = true,
            // MP 纯开关：`checkSqlInjection`（3.5.3.2+）是运行期的注入校验，
            // `enableAutoMapping` / `disableAutoMapping`（3.5.18+）只影响结果集
            // 自动映射。三个都不产出 SQL 片段，报出来是误报（W2-1 / C-18；原版
            // `QueryWrapperParser.SILENT_METHOD_NAMES_COMMON`）。
            "checkSqlInjection" | "enableAutoMapping" | "disableAutoMapping" => {}
            // `clear()`：MP 语义清空全部条件——按源码顺序丢弃此前收集的调用，
            // 自身不入链（原版 `WrapperLocator` 的 `truncatedCalls`）。在此之后的
            // 调用照常渲染。语句家族、表、主别名与 MPJ 的逻辑删除开关保留：
            // `clear()` 清的是 `expression` 与参数名序列，不动 wrapper 的属性
            // (`AbstractWrapper.clear`)，`disableLogicDel` 那类开关在运行时照样生效。
            "clear" if call.args.is_empty() => {
                nodes.clear();
                let kept = WrapperChain {
                    kind: chain.kind,
                    table: chain.table.clone(),
                    main_alias: chain.main_alias.clone(),
                    logic_del: chain.logic_del,
                    ..Default::default()
                };
                *chain = kept;
                ctx.join_aliases.clear();
                ctx.join_classes.clear();
                // The join ordinal restarts with the call list: the first join
                // after `clear()` is `t1` again, as the runtime's own alias
                // counter starts over with the truncated expression.
                ctx.join_seq = 0;
                *pending = Connector::And;
            }
            // The chain-level logic-delete switches (MPJ's official six
            // methods). They decide what `inject::plan` appends; the last call
            // of each pair wins, exactly as the runtime evaluates them.
            "disableLogicDel" => chain.logic_del.main_active = false,
            "enableLogicDel" => chain.logic_del.main_active = true,
            "disableSubLogicDel" => chain.logic_del.sub_active = false,
            "enableSubLogicDel" => chain.logic_del.sub_active = true,
            "logicDelToOn" => chain.logic_del.sub_to_where = false,
            "logicDelToWhere" => chain.logic_del.sub_to_where = true,
            "delete" if !ctx.mpj || call.args.is_empty() => {}
            name @ ("delete" | "deleteAll") if ctx.mpj => {
                parse_delete_call(name, &call.args, chain)
            }
            // `setAlias("x")` names the main table; `setTableName` is a runtime
            // table swap the text cannot evaluate (the reference treats it as a
            // no-op too).
            "setAlias" => {
                if ctx.mpj
                    && let Some(alias) = call.args.first().and_then(|a| string_literal(a))
                {
                    chain.main_alias = Some(alias.clone());
                    ctx.main_alias = alias;
                }
            }
            "setTableName" => {}
            "or" if call.args.is_empty() => *pending = Connector::Or,
            "and" if call.args.is_empty() => *pending = Connector::And,
            "and" | "or" => {
                // Group form: `.and(w -> w.eq(..).or().eq(..))`, optionally with
                // a condition prefix: `.and(StringUtils.hasText(x), w -> …)`.
                let connector = if name == "or" {
                    Connector::Or
                } else {
                    Connector::And
                };
                // The prefix has to go before the arguments are joined: joined
                // as-is, its own method call (`hasText(x)`) would be read as a
                // chain method. Same decision the condition methods make.
                let mut args: &[String] = &call.args;
                if args.len() >= 2
                    && let Some(kind) = condition_flag(&args[0], FlagOwner::Group)
                {
                    if kind == FlagKind::AlwaysFalse {
                        // `and(false, w -> …)` never adds the group.
                        continue;
                    }
                    if kind == FlagKind::Runtime {
                        ctx.partial = true;
                        push_key(ctx, sources::KEY_WRAPPER_CONDITION_RUNTIME);
                        ctx.notes.push(format!(
                            "the group prefix `{}` is a runtime expression; the group renders as if it held",
                            args[0].trim()
                        ));
                    }
                    args = &args[1..];
                }
                let inner_text = args.join(",");
                let body = strip_lambda_prefix(&inner_text);
                // N-2: the guard runs before the body is read, not inside the
                // recursive call. Each level re-scans the text it encloses, so
                // a machine-generated chain would cost quadratic time before it
                // ever reached a guard placed one frame deeper.
                if !enter_nested_body(ctx) {
                    return nodes;
                }
                let inner_calls = extract_calls(&body);
                if inner_calls.is_empty() {
                    ctx.partial = true;
                    push_key(ctx, "wrapper.unsupported_method");
                    ctx.notes
                        .push(format!("could not parse the `.{}` group", name));
                    chain.unsupported.push(format!("{}(group)", name));
                } else {
                    let mut inner_pending = Connector::And;
                    let inner = nested(ctx, |ctx| {
                        parse_calls(&inner_calls, &mut inner_pending, chain, ctx)
                    });
                    nodes.push(CondNode::Group {
                        connector,
                        inner,
                        negated: false,
                    });
                }
            }
            // `nested(…)` / `not(…)` / `func(…)`: the group family. All three
            // take an optional boolean first argument (`nested(cond, w -> …)`);
            // `group::parse` strips it and says how the consumer's conditions
            // enter the tree (a parenthesized group, one of them negated, or —
            // for a bare `func(consumer)` — expanded in place with no group).
            name @ ("nested" | "not" | "func") => {
                let method = match name {
                    "nested" => GroupMethod::Nested,
                    "not" => GroupMethod::Not,
                    _ => GroupMethod::Func,
                };
                parse_group_family(method, &call.args, pending, &mut nodes, chain, ctx);
            }
            // Sub-query conditions (`in(col, Class, sub -> …)` / `exists(Class,
            // sub -> …)`): the lambda renders as its own SELECT, wrapped by the
            // operator.
            name @ ("in" | "notIn")
                if call.args.len() == 3
                    && call.args.get(1).and_then(|a| class_literal(a)).is_some() =>
            {
                parse_in_subquery(name, &call.args, pending, chain, ctx, &mut nodes)
            }
            name @ ("exists" | "notExists")
                if call.args.first().and_then(|a| class_literal(a)).is_some() =>
            {
                parse_exists_subquery(name, &call.args, pending, chain, ctx, &mut nodes)
            }
            // `exists("select …")` and its parameterised / flagged overloads
            // (`exists("… {0}", v)`, `exists(cond, "… {0}", v)`): the caller
            // wrote the whole sub-select; `{i}` bindings fill in place and a
            // runtime binding becomes `?`. MP's `Join` declares
            // `exists(String, Object...)`, so the raw form is any non-empty
            // argument list — the old `len() == 1` guard dropped the two-arg
            // case as `[wrapper.unsupported_method]` (2026-12-10 real machine).
            name @ ("exists" | "notExists") if !call.args.is_empty() => {
                let outcome = fragment::exists_op(name, &call.args, *pending, ctx);
                apply_fragment_outcome(name, outcome, pending, chain, &mut nodes);
            }
            // Fragment and map families: the caller's own SQL (`apply` /
            // `applyFunc`), the sub-select of `inSql`/`notInSql`, `allEq`'s Map
            // expansion and `setEntity`'s per-column equalities. They share one
            // text-level judgement — what is a condition prefix, what is SQL —
            // so they live together in `fragment`.
            // `allEqStr` (W2-1): MPJ's string-column `allEq`, the same six
            // overloads with the keys as column names — which is what `allEq`
            // reads here anyway, since the text side has no lambda to resolve.
            name @ ("inSql" | "notInSql" | "apply" | "applyFunc" | "allEq" | "allEqStr"
            | "setEntity") => {
                let outcome = match name {
                    "inSql" | "notInSql" => fragment::in_sql(name, &call.args, *pending, ctx),
                    "apply" => fragment::apply(&call.args, *pending, ctx),
                    "applyFunc" => fragment::apply_func(&call.args, *pending, ctx),
                    "allEq" | "allEqStr" => fragment::all_eq(&call.args, *pending, ctx),
                    _ => fragment::set_entity(&call.args, *pending, ctx),
                };
                apply_fragment_outcome(name, outcome, pending, chain, &mut nodes);
            }
            // The SET family of an update wrapper — MPJ's join-update and, since
            // C-61, a plain `LambdaUpdateWrapper` / `UpdateWrapper` too: a
            // `set` call is what turns the latter from a condition fragment into
            // the whole `UPDATE … SET … WHERE …`. A `set` on a query wrapper
            // still falls through to the unsupported report.
            name if (ctx.mpj || chain.kind == WrapperKind::Update)
                && matches!(
                    name,
                    "set"
                        | "setIfExists"
                        | "setSql"
                        | "setApply"
                        | "setIncrBy"
                        | "setDecrBy"
                        | "setUpdateEntity"
                        | "setUpdateEntityAndNull"
                ) =>
            {
                parse_set_call(name, &call.args, ctx, chain)
            }
            name if is_join_method(name) => parse_join(name, &call.args, chain, ctx),
            // MPJ's string version: the clause is the first argument (C-48).
            "join" => parse_join_keyword(&call.args, chain, ctx),
            name @ ("selectAll" | "select" | "selectAs" | "selectIgnore" | "selectCount"
            | "selectSum" | "selectMax" | "selectMin" | "selectAvg" | "selectLen") => {
                parse_select(name, &call.args, ctx, chain)
            }
            // MPJ's `selectAsClass(源类, 目标类)`: the two entities' common
            // field names become the SELECT list (`t.col AS field`).
            "selectAsClass" if ctx.mpj => parse_select_as_class(&call.args, ctx, chain),
            // MPJ's `selectFilter(类, 谓词)`: the entity's columns filtered by a
            // statically readable whitelist / blacklist predicate.
            "selectFilter" if ctx.mpj => parse_select_filter(&call.args, ctx, chain),
            "selectFunc" => parse_select_func(&call.args, ctx, chain),
            "selectSub" if ctx.mpj => parse_select_sub(&call.args, ctx, chain),
            // `union(SubClass.class, w -> …)` / `unionAll(…)`: the sub-select
            // appended after the main statement.
            name @ ("union" | "unionAll") if ctx.mpj => {
                parse_union(name == "unionAll", &call.args, ctx, chain)
            }
            // `selectCollection` builds its sub-select join after the whole chain
            // is read (it reuses the same-child-class `leftJoin`'s ON conditions,
            // which may be declared later), so the call is recorded and applied
            // by `apply_collections`.
            "selectCollection" if ctx.mpj => {
                chain
                    .collection_calls
                    .push((call.args.clone(), chain.joins.len()));
            }
            // `selectAssociation` is a result-mapping marker only: the leftJoin
            // already expresses the association and the reference emits no SQL
            // for it (T-M7-04).
            "selectAssociation" if ctx.mpj => {}
            "from" if ctx.mpj => parse_from(&call.args, ctx, chain),
            "around" if ctx.mpj => parse_around(&call.args, ctx, chain),
            "groupBy" => {
                for arg in &call.args {
                    match resolve_column(arg, ctx) {
                        Some(column) => chain.group_by.push(column),
                        None => {
                            ctx.unresolved = true;
                            push_key(ctx, "wrapper.unknown_field");
                            ctx.notes
                                .push(format!("cannot map GROUP BY argument `{arg}` to a column"));
                        }
                    }
                }
            }
            "groupByStr" => {
                for arg in structure::group_by_str(&call.args) {
                    match arg.text {
                        Some(column) => chain.group_by.push(column),
                        None => {
                            ctx.unresolved = true;
                            push_key(ctx, "wrapper.unknown_field");
                            ctx.notes.push(format!(
                                "cannot map GROUP BY argument `{}` to a column",
                                arg.raw
                            ));
                        }
                    }
                }
            }
            "having" => parse_having(&call.args, ctx, chain),
            "distinct" => chain.distinct = true,
            "orderByAsc" | "orderByDesc" => {
                let desc = name == "orderByDesc";
                for arg in &call.args {
                    match resolve_column(arg, ctx) {
                        Some(column) => chain.order_by.push(OrderBy { column, desc }),
                        None => {
                            ctx.unresolved = true;
                            push_key(ctx, "wrapper.unknown_field");
                            ctx.notes
                                .push(format!("cannot map ORDER BY argument `{arg}` to a column"));
                        }
                    }
                }
            }
            "orderByStr" => {
                for arg in structure::order_by_str(&call.args) {
                    match arg.text {
                        Some(column) => chain.order_by.push(OrderBy {
                            column,
                            desc: false,
                        }),
                        None => {
                            ctx.unresolved = true;
                            push_key(ctx, "wrapper.unknown_field");
                            ctx.notes.push(format!(
                                "cannot map ORDER BY argument `{}` to a column",
                                arg.raw
                            ));
                        }
                    }
                }
            }
            "orderBy" => {
                for item in structure::order_by(&call.args) {
                    match resolve_column(&item.raw, ctx) {
                        Some(column) => chain.order_by.push(OrderBy {
                            column,
                            desc: item.desc,
                        }),
                        None => {
                            ctx.unresolved = true;
                            push_key(ctx, "wrapper.unknown_field");
                            ctx.notes.push(format!(
                                "cannot map ORDER BY argument `{}` to a column",
                                item.raw
                            ));
                        }
                    }
                }
            }
            "first" => match structure::first(&call.args) {
                Some(fragment) => chain.raw_first = Some(fragment),
                None => {
                    ctx.partial = true;
                    push_key(ctx, "wrapper.unsupported_method");
                    ctx.notes
                        .push("`first` needs a string fragment; the call is dropped".to_string());
                    chain.unsupported.push("first".to_string());
                }
            },
            "comment" => match structure::comment(&call.args) {
                Some(text) => chain.comment = Some(text),
                None => {
                    ctx.partial = true;
                    push_key(ctx, "wrapper.unsupported_method");
                    ctx.notes
                        .push("`comment` needs a string fragment; the call is dropped".to_string());
                    chain.unsupported.push("comment".to_string());
                }
            },
            // `limit(n)`: a literal row count renders the dialect's own clause;
            // a runtime expression (`limit(pageSize)`) renders the same clause
            // with the count left as `?`, and the expression becomes a
            // parameter row — dropping it would change how many rows come back,
            // which no `Partial` can paper over honestly.
            "limit" => {
                // `UPDATE … LIMIT` / `DELETE … LIMIT` exist only in dialects
                // whose `supports_delete_limit` bit is set (the MySQL family).
                // Any other dialect gets no tail at all, and the chain says so
                // rather than dropping the caller's limit silently.
                //
                // 待合并 L4 的 `append_row_limit` / `supports_update_limit`：the
                // UPDATE arm borrows the DELETE bit until the dialect lane adds
                // its own `supports_update_limit`, and the row-limit tail moves
                // to the shared `append_row_limit` helper at the same time.
                let write_tail = chain.kind == WrapperKind::Delete
                    || (chain.kind == WrapperKind::Update && ctx.mpj);
                if write_tail && !ctx.dialect.capabilities.supports_delete_limit {
                    ctx.partial = true;
                    push_key(ctx, "wrapper.limit_dialect_gated");
                    ctx.notes.push(format!(
                        "`{}` has no `{} … LIMIT` clause, so the row limit is not rendered",
                        ctx.dialect.name,
                        if chain.kind == WrapperKind::Delete {
                            "DELETE"
                        } else {
                            "UPDATE"
                        }
                    ));
                    chain.unsupported.push("limit".to_string());
                } else {
                    match call.args.first().and_then(|a| parse_u64(a)) {
                        Some(n) => chain.limit = Some(n),
                        None => match call.args.first() {
                            Some(raw) => {
                                let source = raw.trim().to_string();
                                ctx.partial = true;
                                push_key(ctx, "wrapper.limit_param");
                                ctx.notes.push(format!(
                                    "the row count `{source}` only exists at runtime; the statement renders it as `?`"
                                ));
                                chain.limit_param = Some(source);
                            }
                            None => {
                                ctx.partial = true;
                                push_key(ctx, "wrapper.limit_not_literal");
                                chain.unsupported.push("limit".to_string());
                            }
                        },
                    }
                }
            }
            "last" => match call.args.first().and_then(|a| string_literal(a)) {
                Some(s) => {
                    // `last("LIMIT ?")` writes a placeholder into a tail MP
                    // never binds. The text stays verbatim (it is the caller's
                    // own SQL) but its `?`s are registered as parameter rows,
                    // so the preview cannot show a statement with more
                    // placeholders than the parameter list has values.
                    let placeholders = s.matches('?').count();
                    if placeholders > 0 {
                        ctx.partial = true;
                        push_key(ctx, "wrapper.last_placeholder");
                        ctx.notes.push(format!(
                            "the `last(…)` fragment carries {placeholders} hand-written `?`; MyBatis-Plus binds no value for them"
                        ));
                        for index in 0..placeholders {
                            chain.last_params.push(if index == 0 {
                                "last".to_string()
                            } else {
                                format!("last#{}", index + 1)
                            });
                        }
                    }
                    chain.last = Some(s)
                }
                None => {
                    ctx.partial = true;
                    push_key(ctx, "wrapper.last_not_literal");
                    chain.unsupported.push("last".to_string());
                }
            },
            // `eqOrIsNull(col, val)` (MP 3.5.17+, the reference's `eqOrIsNull`):
            // a value that is statically `null` renders `col IS NULL`, every
            // other value — a literal or a runtime expression — renders
            // `col = val`, which is exactly what MP's
            // `AbstractWrapper.eqOrIsNull` does at runtime.
            "eqOrIsNull" => match parse_eq_or_is_null(&call.args, *pending, ctx) {
                LeafOutcome::Node(node) => nodes.push(CondNode::Leaf(node)),
                LeafOutcome::Failed => {}
            },
            // The comparison-fragment family (`eqSql` / `gtSql` / `geSql` /
            // `ltSql` / `leSql`, MP 3.5.6+): `col op (fragment)`. It belongs to
            // the fragment family because the right side is caller-written SQL,
            // not a value.
            name @ ("eqSql" | "gtSql" | "geSql" | "ltSql" | "leSql") => {
                let outcome = fragment::compare_sql(name, &call.args, *pending, ctx);
                apply_fragment_outcome(name, outcome, pending, chain, &mut nodes);
            }
            name => {
                if let Some(op) = op_of(name) {
                    // W2-1: an `…IfExists` / `…IfNotEmpty` variant drops the
                    // condition only when the text *proves* the value is absent.
                    match variant.absence(&call.args) {
                        Absence::Proven => continue,
                        Absence::Runtime => {
                            // The value is a runtime expression: it may be
                            // null / empty at run time, so the condition may
                            // not be there. Rendering it (as `?`, as every
                            // runtime value already renders) and saying so is
                            // the honest reading — dropping it would claim the
                            // condition does not exist, which is a guess too.
                            ctx.partial = true;
                            push_key(ctx, KEY_IF_EXISTS_RUNTIME);
                            ctx.notes.push(format!(
                                "`.{}` only adds its condition when the value exists; the value `{}` is not known here, so the condition renders as if it did",
                                call.name,
                                call.args.last().map(String::as_str).unwrap_or("?")
                            ));
                        }
                        Absence::Present => {}
                    }
                    match parse_leaf(op, &call.args, *pending, ctx) {
                        LeafOutcome::Node(node) => nodes.push(CondNode::Leaf(node)),
                        LeafOutcome::Failed => {}
                    }
                } else if STRUCTURAL_METHODS.contains(&name) {
                    // Dropping this changes which rows or columns come back, so
                    // the chain cannot be rendered as `SELECT * FROM <table>`:
                    // that statement answers a different question. Same rule as
                    // an unmapped field — no SQL, reason instead.
                    ctx.unresolved = true;
                    push_key(ctx, "wrapper.structural_method");
                    ctx.notes.push(format!(
                        "`.{name}` builds the statement's structure (join or select list); it is not rendered by this version, so no SQL is emitted"
                    ));
                    chain.unsupported.push(name.to_string());
                } else {
                    ctx.partial = true;
                    push_key(ctx, "wrapper.unsupported_method");
                    ctx.notes
                        .push(format!("`.{name}` is not rendered by this version"));
                    chain.unsupported.push(name.to_string());
                }
            }
        }
    }
    nodes
}

/// Folds a fragment-family call's result into the chain: a node joins the tree
/// (clearing any pending `or`), a skipped call adds nothing, and a failure is
/// recorded the way any unreadable method is — `Partial` with a note, so the
/// rest of the chain still renders.
fn apply_fragment_outcome(
    name: &str,
    outcome: fragment::Outcome,
    pending: &mut Connector,
    chain: &mut WrapperChain,
    nodes: &mut Vec<CondNode>,
) {
    match outcome {
        fragment::Outcome::Node(condition) => {
            nodes.push(CondNode::Leaf(condition));
            *pending = Connector::And;
        }
        // `allEq`'s entries stay together in parentheses (the reference's
        // `Condition.Group(AND, …)`), so a neighbouring `or()` cannot reach
        // inside them.
        fragment::Outcome::Group(connector, conditions) => {
            let inner: Vec<CondNode> = conditions.into_iter().map(CondNode::Leaf).collect();
            nodes.push(CondNode::Group {
                connector,
                inner,
                negated: false,
            });
            *pending = Connector::And;
        }
        // `setEntity` expands to one condition per column: the first keeps the
        // caller's connector, the rest AND-join it.
        fragment::Outcome::Nodes(mut conditions) => {
            if let Some(first) = conditions.first_mut() {
                first.connector = *pending;
            }
            for condition in conditions {
                nodes.push(CondNode::Leaf(condition));
            }
            *pending = Connector::And;
        }
        fragment::Outcome::Skip => {}
        fragment::Outcome::Failed => {
            chain.unsupported.push(name.to_string());
        }
    }
}

/// `nested(…)` / `not(…)` / `func(…)` — the group family (W3).
///
/// The reference resolves all three through `stripGroupFlag` +
/// `parseGroup`/`parseNot` (`QueryWrapperParser.kt:601-637`); [`group::parse`]
/// carries the text-side half of that (which argument is the boolean flag, and
/// whether the consumer becomes a group) so this function only assembles the
/// tree:
///
/// - `nested(consumer)` — a parenthesized block, joined like `and`.
/// - `not(consumer)` — the same block with `negated: true` → `NOT (…)`.
/// - `func(consumer)` — the consumer's conditions expand **in place**, no
///   parentheses (the reference's `conditions += children`). With a flag
///   (`func(cond, consumer)`) the child conditions become an AND group whose
///   visibility is the flag, the reference's `Condition.Group(AND, children)`.
fn parse_group_family(
    method: GroupMethod,
    args: &[String],
    pending: &mut Connector,
    nodes: &mut Vec<CondNode>,
    chain: &mut WrapperChain,
    ctx: &mut Ctx,
) {
    let Some(parsed) = group::parse(method, args) else {
        // No consumer argument: the call is not the group shape (the reference
        // takes `NestedArg` and gives up).
        ctx.partial = true;
        push_key(ctx, "wrapper.unsupported_method");
        ctx.notes.push(format!(
            "`.{}(…)` has no condition lambda, so it was not rendered",
            method.name()
        ));
        chain.unsupported.push(format!("{}(group)", method.name()));
        return;
    };

    // A literal `false` flags the whole block off. The reference keeps it as an
    // unchecked toggle; here the branch simply does not render, which is what
    // the runtime does with `false` anyway — so this stays `Exact`.
    if parsed.is_switched_off() {
        return;
    }
    // A runtime flag renders as "held", which the runtime may contradict: say so
    // and downgrade. Same rule and key as the per-condition flag (lane W1).
    if parsed.flag == Some(Flag::Runtime) {
        ctx.partial = true;
        push_key(ctx, sources::KEY_WRAPPER_CONDITION_RUNTIME);
    }

    let inner_text = parsed.args.join(",");
    let body = strip_lambda_prefix(&inner_text);
    // N-2: same guard, same place, as the `and` / `or` branch of `parse_calls`.
    if !enter_nested_body(ctx) {
        return;
    }
    let inner_calls = extract_calls(&body);
    if inner_calls.is_empty() {
        ctx.partial = true;
        push_key(ctx, "wrapper.unsupported_method");
        ctx.notes
            .push(format!("could not parse the `.{}` group", method.name()));
        chain.unsupported.push(format!("{}(group)", method.name()));
        return;
    }
    let mut inner_pending = Connector::And;
    let mut inner = nested(ctx, |ctx| {
        parse_calls(&inner_calls, &mut inner_pending, chain, ctx)
    });
    if inner.is_empty() {
        return;
    }

    match parsed.shape {
        group::Shape::Group { negated } => {
            // The reference's `parseGroup` flattens a lone inner group
            // (`nested(w -> w.or(x -> …))`) so the statement does not grow an
            // `AND ((a OR b))` double layer. `parseNot` does not flatten, so a
            // negation always keeps its own layer.
            let node = if !negated && inner.len() == 1 && matches!(inner[0], CondNode::Group { .. })
            {
                inner.pop().expect("checked one element")
            } else {
                CondNode::Group {
                    connector: Connector::And,
                    inner,
                    negated,
                }
            };
            nodes.push(set_connector(node, *pending));
            *pending = Connector::And;
        }
        group::Shape::Expand => {
            // `func(consumer)` drops the parentheses: its conditions join the
            // enclosing list. The first one inherits the pending connector (a
            // preceding `.or()`), the rest keep the order the lambda wrote.
            for (index, node) in inner.into_iter().enumerate() {
                nodes.push(if index == 0 {
                    set_connector(node, *pending)
                } else {
                    node
                });
            }
            *pending = Connector::And;
        }
    }
}

/// The node with its joining connector replaced. A leaf carries it in the
/// condition, a group on the node itself (`render_nodes` reads it from there).
fn set_connector(mut node: CondNode, connector: Connector) -> CondNode {
    match &mut node {
        CondNode::Leaf(leaf) => leaf.connector = connector,
        CondNode::Group { connector: own, .. } => *own = connector,
    }
    node
}

// ---------------------------------------------------------------------------
// MPJ: joins, select lists, grouping
// ---------------------------------------------------------------------------

/// Records an unrenderable structural method: no SQL comes out of this chain.
fn structural(ctx: &mut Ctx, note: String) {
    ctx.unresolved = true;
    push_key(ctx, "wrapper.structural_method");
    ctx.notes.push(note);
    ctx.partial = false;
}

// ---------------------------------------------------------------------------
// MPJ: the join-update SET family and the join-delete targets
// ---------------------------------------------------------------------------

/// The boolean condition prefix of the join-update SET family
/// (`set(cond, col, val)`, `setSql(cond, "…", …)`), which the reference strips
/// before reading the column and the value — the `WrapperConverter.isFlagArgument`
/// shape: a `true`/`false` literal or a runtime boolean, but never a column and
/// never a concatenated fragment (`setSql("a = " + x, v)`).
fn is_boolean_flag(raw: &str) -> bool {
    condition_flag(raw, FlagOwner::Set).is_some()
}

/// The SET family's boolean condition prefix, decided once for its three
/// shapes (`set` / `setSql` / `setIncrBy`).
enum SetFlag {
    /// No prefix: the column / template is the first argument.
    Absent,
    /// A prefix to strip; the column / template starts at index 1.
    Strip(FlagKind),
    /// A `false` prefix: the runtime never adds this entry, so the whole call
    /// is dropped (the reference's `isFalseFlag`).
    Drop,
}

/// Reads the SET family's prefix at index 0, when the call is long enough to
/// have one (`needed` = the method's own argument count without a prefix).
fn set_flag(args: &[String], needed: usize) -> SetFlag {
    if args.len() < needed || !is_boolean_flag(&args[0]) {
        return SetFlag::Absent;
    }
    match condition_flag(&args[0], FlagOwner::Set) {
        Some(FlagKind::AlwaysFalse) => SetFlag::Drop,
        Some(kind) => SetFlag::Strip(kind),
        // `is_boolean_flag` already said this is a flag; keep the match total.
        None => SetFlag::Absent,
    }
}

/// Records a runtime SET prefix: the entry renders as if the condition held,
/// which is an assumption the result has to own.
fn note_runtime_set_flag(ctx: &mut Ctx, flag: FlagKind, raw: &str) {
    if flag == FlagKind::Runtime {
        ctx.partial = true;
        push_key(ctx, sources::KEY_WRAPPER_CONDITION_RUNTIME);
        ctx.notes.push(format!(
            "the SET prefix `{}` is a runtime expression; the entry renders as if it held",
            raw.trim()
        ));
    }
}

/// Dispatches the join-update SET family to its shape. The reference keeps
/// the same split in `UpdateJoinConverter.parseSet`.
fn parse_set_call(name: &str, args: &[String], ctx: &mut Ctx, chain: &mut WrapperChain) {
    match name {
        "set" | "setIfExists" => parse_set(args, ctx, chain),
        "setSql" | "setApply" => parse_set_sql(name, args, ctx, chain),
        "setIncrBy" | "setDecrBy" => parse_set_incr(name, args, ctx, chain),
        _ => parse_set_entity(ctx, chain),
    }
}

/// `set(col, val)` / `setIfExists(col, val)` — the same rules the reference's
/// `parseSet` documents: a boolean first argument is a condition prefix, a
/// method-reference column always takes the main alias (cross-table ownership
/// is statically unknowable), a string column that already carries `t1.tel`
/// passes through verbatim, and a value taken from another column (the
/// three-argument form) is dropped with a note — the reference leaves that
/// entry out of the SET list too.
fn parse_set(args: &[String], ctx: &mut Ctx, chain: &mut WrapperChain) {
    let start = match set_flag(args, 3) {
        SetFlag::Drop => return,
        SetFlag::Absent => 0,
        SetFlag::Strip(flag) => {
            note_runtime_set_flag(ctx, flag, &args[0]);
            1
        }
    };
    let Some(column) = args.get(start).and_then(|a| render_set_column(a, ctx)) else {
        drop_set_call(ctx, chain, "set", args);
        return;
    };
    match args.get(start + 1) {
        Some(value) if value.contains("::") => {
            ctx.partial = true;
            push_key(ctx, "wrapper.update_set_unparsed");
            ctx.notes.push(format!(
                "`set({column}, …)` takes its value from a column; the SET entry is dropped"
            ));
            chain.unsupported.push("set".to_string());
        }
        Some(value) => {
            let value = parse_value_in(value, ctx);
            chain.sets.push(SetItem::Assign { column, value });
        }
        None => drop_set_call(ctx, chain, "set", args),
    }
}

/// `setSql("t.update_by = {0}", v)` / `setApply(cond, "t.name = concat(%s, …)",
/// c -> c.accept(col), …)`: the fragment renders verbatim with `{i}` replaced
/// by the argument values and, for `setApply`, the `%s` slot by the column the
/// accept-lambda names — the demo's documented shape. Runtime values render
/// as `?` and join the SET-side parameter order (SET precedes WHERE in the
/// statement).
fn parse_set_sql(name: &str, args: &[String], ctx: &mut Ctx, chain: &mut WrapperChain) {
    let start = match set_flag(args, 2) {
        SetFlag::Drop => return,
        SetFlag::Absent => 0,
        SetFlag::Strip(flag) => {
            note_runtime_set_flag(ctx, flag, &args[0]);
            1
        }
    };
    let Some(template) = args.get(start).and_then(|a| string_literal(a)) else {
        drop_set_call(ctx, chain, name, args);
        return;
    };
    let mut out = template;
    let mut params: Vec<Value> = Vec::new();
    let mut rest_index = start + 1;
    if out.contains("%s") {
        let column = args
            .get(rest_index)
            .and_then(|body| accept_argument(body))
            .and_then(|raw| render_set_column(&raw, ctx));
        match column {
            Some(column) => {
                out = out.replace("%s", &column);
                rest_index += 1;
            }
            None => {
                ctx.partial = true;
                push_key(ctx, "wrapper.update_set_unparsed");
                ctx.notes.push(
                    "`setApply(...)` has a `%s` slot its lambda does not fill; it stays verbatim"
                        .to_string(),
                );
            }
        }
    }
    for (index, arg) in args.iter().enumerate().skip(rest_index) {
        let rendered = match parse_value_in(arg, ctx) {
            Value::Param(source) => {
                params.push(Value::Param(source));
                "?".to_string()
            }
            value => render_value(&value, ctx.dialect),
        };
        out = out.replace(&format!("{{{}}}", index - rest_index), &rendered);
    }
    chain.set_params.extend(params);
    chain.sets.push(SetItem::Raw(out));
}

/// `setIncrBy(col, n)` / `setDecrBy(col, n)` render `col = col ± n` against
/// the main alias, the reference's raw-fragment shape. A runtime `n` renders
/// `?` and joins the SET-side parameter order.
fn parse_set_incr(name: &str, args: &[String], ctx: &mut Ctx, chain: &mut WrapperChain) {
    let start = match set_flag(args, 3) {
        SetFlag::Drop => return,
        SetFlag::Absent => 0,
        SetFlag::Strip(flag) => {
            note_runtime_set_flag(ctx, flag, &args[0]);
            1
        }
    };
    let Some(column) = args.get(start).and_then(|a| render_set_column(a, ctx)) else {
        drop_set_call(ctx, chain, name, args);
        return;
    };
    let Some(value) = args.get(start + 1) else {
        drop_set_call(ctx, chain, name, args);
        return;
    };
    let op = if name == "setIncrBy" { "+" } else { "-" };
    let rendered = match parse_value_in(value, ctx) {
        Value::Param(source) => {
            chain.set_params.push(Value::Param(source));
            "?".to_string()
        }
        value => render_value(&value, ctx.dialect),
    };
    chain
        .sets
        .push(SetItem::Raw(format!("{column} = {column} {op} {rendered}")));
}

/// `setUpdateEntity(entity)` / `setUpdateEntityAndNull(entity)`: the entity's
/// runtime field values are statically unknowable, so every non-id column of
/// the main table renders `t.col = ?` — the reference's documented
/// approximation (`AndNull` also includes null fields, statically
/// indistinguishable, so the two share one shape). The id column is excluded
/// when the projection named one.
fn parse_set_entity(ctx: &mut Ctx, chain: &mut WrapperChain) {
    let alias = ctx.main_alias.clone();
    let primary_key = ctx.columns.primary_key.clone();
    for (_, column, _) in &ctx.columns.columns {
        if primary_key.as_deref() == Some(column) {
            continue;
        }
        chain.sets.push(SetItem::Assign {
            column: format!("{alias}.{column}"),
            value: Value::Param(format!("entity.{column}")),
        });
    }
}

/// A SET call the renderer could not turn into an assignment: kept out of the
/// SET list with a note, the way the reference collects `unparsedSets`.
fn drop_set_call(ctx: &mut Ctx, chain: &mut WrapperChain, name: &str, args: &[String]) {
    ctx.partial = true;
    push_key(ctx, "wrapper.update_set_unparsed");
    ctx.notes.push(format!(
        "`{name}({})` could not be resolved to a SET entry; it is dropped",
        args.join(", ")
    ));
    chain.unsupported.push(name.to_string());
}

/// A SET column: a method reference always qualifies by the main alias (the
/// reference's ownership approximation); a string column with its own
/// `t1.tel` qualifier passes through verbatim; a bare string column gets the
/// main alias.
fn render_set_column(raw: &str, ctx: &Ctx) -> Option<String> {
    let alias = ctx.main_alias.clone();
    if let Some(column) = string_literal(raw) {
        return Some(if column.contains('.') {
            column
        } else {
            format!("{alias}.{column}")
        });
    }
    let (class, getter) = parse_field_ref(raw)?;
    let entity = ctx.columns.find(&class)?;
    let field = field_from_getter(&getter);
    let column = entity.column_for(&field)?.to_string();
    Some(format!("{alias}.{column}"))
}

/// The argument of the first `.accept(...)` call in a lambda body
/// (`c -> c.accept(UserDO::getName)` → `UserDO::getName`), the column slot
/// the demo's `setApply` fills.
fn accept_argument(body: &str) -> Option<String> {
    let start = body.find(".accept(")? + ".accept(".len();
    let rest = &body[start..];
    let end = rest.find(')')?;
    let arg = rest[..end].trim();
    (!arg.is_empty()).then(|| arg.to_string())
}

/// The delete targets of a `JoinWrappers.delete` chain: `delete(X.class)` /
/// `delete("t1")` / `deleteAll()`, kept symbolic and resolved against the
/// joins at render time — `deleteAll` may appear before the join calls.
fn parse_delete_call(name: &str, args: &[String], chain: &mut WrapperChain) {
    if name == "deleteAll" {
        chain.delete_targets.push(DeleteTarget::All);
        return;
    }
    for arg in args {
        if let Some(class) = class_literal(arg) {
            chain.delete_targets.push(DeleteTarget::Class(class));
        } else if let Some(table) = string_literal(arg) {
            chain.delete_targets.push(DeleteTarget::Raw(table));
        }
    }
}

/// The table alias MPJ gives `class`: the explicit one a join declared, else
/// the class name decapitalised. The main table always uses `main_alias`.
fn alias_for_class(ctx: &Ctx, class: &str) -> String {
    if ctx
        .columns
        .find(class)
        .is_some_and(|found| found.class_name == ctx.columns.class_name)
    {
        return ctx.main_alias.clone();
    }
    ctx.join_aliases
        .iter()
        .find(|(name, _)| name == class)
        .map(|(_, alias)| alias.clone())
        .unwrap_or_else(|| ctx.columns.alias_of(class))
}

/// A column reference resolved to `(alias, column)`: the alias comes from the
/// entity the lambda's receiver names (the reference's A47 rule — the ON side
/// and the condition side both qualify by their own entity), the column from
/// that entity's projection.
fn resolve_qualified(raw: &str, ctx: &mut Ctx) -> Option<(String, String)> {
    let (class, getter) = parse_field_ref(raw)?;
    let entity = ctx.columns.find(&class)?;
    let field = field_from_getter(&getter);
    let column = entity.column_for(&field)?.to_string();
    Some((alias_for_class(ctx, &class), column))
}

fn parse_join(name: &str, args: &[String], chain: &mut WrapperChain, ctx: &mut Ctx) {
    parse_join_kind(join_kind_of(name), name, args, chain, ctx);
}

/// The clause a class-join method name spells: `leftJoin` → `LEFT JOIN`.
fn join_kind_of(name: &str) -> JoinKind {
    match name {
        "leftJoin" => JoinKind::Left,
        "innerJoin" => JoinKind::Inner,
        "rightJoin" => JoinKind::Right,
        _ => JoinKind::Full,
    }
}

/// MPJ's string version writes the clause as the first argument:
/// `join("LEFT JOIN", Address.class, …)` (C-48). The keyword names the clause
/// and the rest of the arguments are the class-join form [`parse_join`] already
/// reads; an unreadable keyword falls back to `INNER JOIN`, the plain `JOIN`
/// the SQL standard defaults to.
fn parse_join_keyword(args: &[String], chain: &mut WrapperChain, ctx: &mut Ctx) {
    let keyword = args
        .first()
        .and_then(|a| string_literal(a))
        .unwrap_or_default();
    let kind = match keyword.trim().to_ascii_uppercase().as_str() {
        "LEFT" | "LEFT JOIN" | "LEFT OUTER JOIN" => JoinKind::Left,
        "RIGHT" | "RIGHT JOIN" | "RIGHT OUTER JOIN" => JoinKind::Right,
        "FULL" | "FULL JOIN" | "FULL OUTER JOIN" => JoinKind::Full,
        _ => JoinKind::Inner,
    };
    let rest = if args.is_empty() { args } else { &args[1..] };
    parse_join_kind(kind, "join", rest, chain, ctx);
}

fn parse_join_kind(
    kind: JoinKind,
    name: &str,
    args: &[String],
    chain: &mut WrapperChain,
    ctx: &mut Ctx,
) {
    // Every join occupies an ordinal, including a raw fragment: the default
    // alias of the joins after it counts this one (C-47).
    ctx.join_seq += 1;
    // A raw fragment (`leftJoin("user_address addr on t.id = addr.user_id")`)
    // is rendered verbatim after the join keyword — the caller wrote the whole
    // clause, and nothing here can improve on it.
    if let Some(raw) = args.first().and_then(|a| string_literal(a)) {
        ctx.join_classes.push(None);
        chain.joins.push(Join {
            kind,
            table: String::new(),
            alias: String::new(),
            on: Vec::new(),
            raw: Some(raw),
            sub_select: None,
        });
        return;
    }
    let Some(class) = args.first().and_then(|a| class_literal(a)) else {
        structural(
            ctx,
            format!("`.{name}` names no entity class this renderer can read"),
        );
        chain.unsupported.push(name.to_string());
        return;
    };
    let Some(entity) = ctx.columns.find(&class).cloned() else {
        // The joined table is unknown: rendering `LEFT JOIN ??` would be a
        // guess, and a wrong table name is worse than no SQL.
        ctx.unresolved = true;
        push_key(ctx, "wrapper.join_table_unknown");
        ctx.notes.push(format!(
            "the joined entity `{class}` is not in the projection; its table name is needed for the `{name}` clause"
        ));
        ctx.partial = false;
        chain.unsupported.push(name.to_string());
        return;
    };
    // The alias: MPJ's default for a class join is `t<ordinal>` — `t1`, `t2`, …
    // in call order — not the decapitalised class name (C-47). The four/five-
    // argument forms may override it with a string. `class_alias` keeps the
    // class-derived name for the one place that still needs it: a sub-table
    // join's own alias, which the reference decapitalises too.
    let mut index = 1usize;
    let mut alias = format!("t{}", ctx.join_seq);
    if let Some(explicit) = args.get(1).and_then(|a| string_literal(a)) {
        alias = explicit;
        index = 2;
    }
    let class_alias = ctx.columns.alias_of(&class);
    ctx.join_aliases.push((class.clone(), alias.clone()));

    let rest = &args[index..];
    let mut on: Vec<CondNode> = Vec::new();
    let is_lambda = |arg: &str| arg.contains("->");

    // Sub-table consumer: `leftJoin(C, t -> t.setAlias("tt").selectAll().ge(…),
    // left, right)` renders the joined relation as a sub-select —
    // `LEFT JOIN (SELECT … FROM sub tt WHERE …) tt ON tt.left = main.right`.
    // The reference builds it with a nested `QueryWrapperParser` over the child
    // entity's `TableInfo` and takes the sub-alias from the lambda's `setAlias`
    // (the class decapitalised when it names none).
    if rest.len() == 3 && is_lambda(rest.first().map(String::as_str).unwrap_or("")) {
        let body = strip_lambda_prefix(&rest[0]);
        // The sub-alias: `setAlias("tt")` inside the lambda, else the default —
        // the class decapitalised, not the join ordinal: the sub-select declares
        // its own alias.
        let sub_alias = extract_string_call(&body, "setAlias").unwrap_or(class_alias);
        // The class→alias map must carry the alias that reaches the SQL.
        if let Some(entry) = ctx.join_aliases.last_mut() {
            entry.1 = sub_alias.clone();
        }
        // The sub-select's own text: the lambda body with `setAlias(…)` removed
        // (the alias moves into the FROM clause the sub-select declares).
        let inner = remove_call(&body, "setAlias");
        // The sub-select is an MPJ statement in its own right, rendered under
        // the sub-alias so its columns and its conditions agree on one name.
        let sub = {
            let joined = JoinWrappers::rehead(&inner, &entity.class_name);
            render_nested_with_alias(
                &joined,
                &entity,
                ctx.dialect,
                Some(&sub_alias),
                false,
                true,
                ctx.depth + 1,
            )
        };
        bubble_too_deep(&sub, ctx);
        if sub.confidence == Confidence::Unresolved {
            ctx.unresolved = true;
            push_key(ctx, "wrapper.structural_method");
            ctx.notes.push(format!(
                "the `.{}` sub-table lambda could not be rendered as a sub-select; no SQL is emitted",
                name
            ));
            ctx.partial = false;
            chain.unsupported.push(name.to_string());
            return;
        }
        let sub_sql = sub.sql.unwrap_or_default();
        // The ON columns: the joined side is the sub-select, so its column takes
        // the SUB alias (`tt`), not the class-decapsulated one — the reference
        // prefixes the left column with `alias`, which for this form is the
        // sub-alias it just declared.
        let left = resolve_qualified(&rest[1], ctx)
            .map(|(_, column)| (sub_alias.clone(), column))
            .or_else(|| string_literal(&rest[1]).map(|column| (sub_alias.clone(), column)));
        let right = resolve_qualified(&rest[2], ctx)
            .or_else(|| string_literal(&rest[2]).map(|column| (ctx.main_alias.clone(), column)));
        let (Some((left_alias, left_col)), Some((right_alias, right_col))) = (left, right) else {
            ctx.unresolved = true;
            push_key(ctx, "wrapper.unknown_field");
            ctx.notes.push(format!(
                "cannot map the `{name}` ON arguments `{}` / `{}` to columns",
                rest[1], rest[2]
            ));
            ctx.partial = false;
            chain.unsupported.push(name.to_string());
            return;
        };
        ctx.join_classes.push(Some(class.clone()));
        chain.joins.push(Join {
            kind,
            table: String::new(),
            alias: sub_alias,
            on: vec![CondNode::Leaf(Condition {
                connector: Connector::And,
                op: Op::Eq,
                column: format!("{left_alias}.{left_col}"),
                values: vec![Value::Column(format!("{right_alias}.{right_col}"))],
                flag: None,
                flag_source: None,
            })],
            raw: None,
            sub_select: Some(sub_sql),
        });
        return;
    }
    // Lambda ON: `leftJoin(C, on -> on.eq(a, b))` — one lambda builds the whole
    // ON group.
    if rest.len() == 1 && is_lambda(&rest[0]) {
        let body = strip_lambda_prefix(&rest[0]);
        on = parse_on_lambda(&body, ctx, chain);
    } else if rest.len() >= 2 {
        // Column-pair forms. `rest` may still carry a right-side alias string
        // (the five-argument shape `leftJoin(C, "st", left, "t", right)`).
        let mut pieces = rest.to_vec();
        let right_alias_override = if pieces.len() == 3 {
            pieces
                .get(1)
                .and_then(|a| string_literal(a))
                .map(|explicit| {
                    let raw = pieces.remove(1);
                    (raw, explicit)
                })
        } else {
            None
        };
        let left_raw = pieces.first().cloned();
        let right_raw = pieces.get(1).cloned();
        let (Some(left_raw), Some(right_raw)) = (left_raw, right_raw) else {
            structural(
                ctx,
                format!("`.{name}` needs a joined column and a main column"),
            );
            chain.unsupported.push(name.to_string());
            return;
        };
        let left = resolve_qualified(&left_raw, ctx)
            .or_else(|| string_literal(&left_raw).map(|column| (alias.clone(), column)));
        let right = resolve_qualified(&right_raw, ctx)
            .or_else(|| string_literal(&right_raw).map(|column| (ctx.main_alias.clone(), column)));
        let (Some((left_alias, left_col)), Some((right_alias, right_col))) = (left, right) else {
            ctx.unresolved = true;
            push_key(ctx, "wrapper.unknown_field");
            ctx.notes.push(format!(
                "cannot map the `{name}` ON arguments `{left_raw}` / `{right_raw}` to columns"
            ));
            ctx.partial = false;
            chain.unsupported.push(name.to_string());
            return;
        };
        let (right_alias, right_col) = match right_alias_override {
            // The five-argument form names the right column's table alias
            // explicitly (`"t"`); the column itself was already resolved above.
            Some((_, explicit)) => (explicit, right_col),
            None => (right_alias, right_col),
        };
        on.push(CondNode::Leaf(Condition {
            connector: Connector::And,
            op: Op::Eq,
            column: format!("{left_alias}.{left_col}"),
            values: vec![Value::Column(format!("{right_alias}.{right_col}"))],
            flag: None,
            flag_source: None,
        }));
        // A trailing `ext -> …` lambda appends its conditions to the ON group.
        if pieces.len() >= 3 && is_lambda(&pieces[2]) {
            let body = strip_lambda_prefix(&pieces[2]);
            on.extend(parse_on_lambda(&body, ctx, chain));
        }
    } else {
        structural(
            ctx,
            format!("`.{name}` argument shape is not one this renderer reads"),
        );
        chain.unsupported.push(name.to_string());
        return;
    }

    ctx.join_classes.push(Some(class.clone()));
    chain.joins.push(Join {
        kind,
        table: entity.table.clone(),
        alias,
        on,
        raw: None,
        sub_select: None,
    });
}

/// Parses an ON lambda (`on -> on.eq(a, b).or().eq(c, d)`) into condition
/// nodes. Column-to-column comparisons are the point of an ON clause, so the
/// parser runs with `on_mode` on: the second argument of a comparison resolves
/// as a column instead of a runtime value.
fn parse_on_lambda(body: &str, ctx: &mut Ctx, chain: &mut WrapperChain) -> Vec<CondNode> {
    // N-2: an ON lambda is one nesting level, guarded like `and(w -> …)`.
    if !enter_nested_body(ctx) {
        return Vec::new();
    }
    let calls = extract_calls(body);
    if calls.is_empty() {
        ctx.unresolved = true;
        push_key(ctx, "wrapper.structural_method");
        ctx.notes.push(
            "the ON lambda could not be parsed into conditions; no SQL is emitted".to_string(),
        );
        ctx.partial = false;
        return Vec::new();
    }
    let was = ctx.on_mode;
    ctx.on_mode = true;
    let mut pending = Connector::And;
    let nodes = nested(ctx, |ctx| parse_calls(&calls, &mut pending, chain, ctx));
    ctx.on_mode = was;
    nodes
}

/// `selectAll()` / `selectAll(X.class)` name the tables whose columns the
/// statement returns; `selectIgnore` drops named columns from that expansion.
fn parse_select(name: &str, args: &[String], ctx: &mut Ctx, chain: &mut WrapperChain) {
    match name {
        "selectAll" => {
            // The reference expands the MAIN table's columns for every
            // `selectAll` call — `parseSelectAll` uses `table.allColumnNames`
            // and `mainAlias` regardless of the class argument — and treats the
            // second string argument as a column-name prefix. Same here: the
            // class argument is accepted and ignored, so `selectAll(Main.class)`
            // and `selectAll(Other.class)` both mean "all main columns".
            if let Some(prefix) = args.get(1).and_then(|a| string_literal(a)) {
                chain.select_prefix = Some(prefix);
            }
            chain.select_tables.push(String::new());
        }
        "selectIgnore" => {
            for arg in args {
                if let Some(column) = string_literal(arg) {
                    chain.select_ignored.push(column);
                }
            }
        }
        "select" | "selectAs" => {
            for (index, arg) in args.iter().enumerate() {
                if let Some(literal) = string_literal(arg) {
                    if name == "selectAs" {
                        if let Some(as_name) = next_as(args, index + 1) {
                            chain.select_raw.push(format!("{literal} AS {as_name}"));
                        }
                        break;
                    }
                    chain.select_raw.push(literal);
                    continue;
                }
                let resolved = if ctx.mpj {
                    resolve_qualified(arg, ctx)
                } else {
                    // A single-table chain renders its select columns bare: the
                    // statement has one table, so no alias is needed (and the
                    // reference does not add one for a plain `QueryWrapper`).
                    let (_, getter) = match parse_field_ref(arg) {
                        Some(pair) => pair,
                        None => {
                            ctx.unresolved = true;
                            push_key(ctx, "wrapper.unknown_field");
                            ctx.notes
                                .push(format!("cannot map select argument `{arg}` to a column"));
                            ctx.partial = false;
                            continue;
                        }
                    };
                    ctx.columns
                        .column_for(&field_from_getter(&getter))
                        .map(|column| (String::new(), column.to_string()))
                        .or_else(|| {
                            ctx.unresolved = true;
                            push_key(ctx, "wrapper.unknown_field");
                            ctx.notes
                                .push(format!("cannot map select argument `{arg}` to a column"));
                            ctx.partial = false;
                            None
                        })
                };
                let Some((alias, column)) = resolved else {
                    continue;
                };
                let as_name = if name == "selectAs" {
                    next_as(args, index + 1)
                } else {
                    None
                };
                chain.select.push(SelectColumn {
                    alias,
                    column,
                    as_name,
                    function: None,
                    raw_expr: false,
                });
            }
        }
        function => {
            // `selectCount(col[, as])` and the Sum/Max/Min/Avg family: the
            // aggregate wraps the qualified column, the `AS` name comes from
            // the second argument when one is given.
            let keyword = match function {
                "selectCount" => "COUNT",
                "selectSum" => "SUM",
                "selectMax" => "MAX",
                "selectMin" => "MIN",
                // MPJ's `selectLen` wraps the column in `LENGTH(…)` — the
                // reference's `parseAggregate(call, "LENGTH")`.
                "selectLen" => "LENGTH",
                _ => "AVG",
            };
            let Some(first) = args.first() else {
                structural(ctx, format!("`.{function}` needs a column"));
                chain.unsupported.push(function.to_string());
                return;
            };
            let resolved = if ctx.mpj {
                resolve_qualified(first, ctx)
            } else {
                parse_field_ref(first).and_then(|(_, getter)| {
                    ctx.columns
                        .column_for(&field_from_getter(&getter))
                        .map(|column| (String::new(), column.to_string()))
                })
            };
            let Some((alias, column)) = resolved else {
                ctx.unresolved = true;
                push_key(ctx, "wrapper.unknown_field");
                ctx.notes.push(format!("cannot map `{first}` to a column"));
                ctx.partial = false;
                return;
            };
            chain.select.push(SelectColumn {
                alias,
                column,
                as_name: next_as(args, 1),
                function: Some(keyword),
                raw_expr: false,
            });
        }
    }
}

/// `selectAsClass(源类, 目标类)` (MPJ's official API) → one column per **field
/// name** the two entities share, rendered `t.col AS field` — the target
/// entity's own property name is the result-mapping alias.
///
/// The reference's `parseSelectAsClass` builds the same list from the two
/// projections' `fieldName` intersection and prefixes with the main alias.
/// Here the source class resolves through [`expand_select_table`], so a joined
/// source renders under its own join alias instead of the main one (the
/// reference documents that as a known residual: it has no alias table at that
/// layer).
///
/// A source or target class the projection does not hold leaves the SELECT
/// list unknown — the statement would answer with different columns — so the
/// chain is `Unresolved`, the same rule [`STRUCTURAL_METHODS`] states.
fn parse_select_as_class(args: &[String], ctx: &mut Ctx, chain: &mut WrapperChain) {
    let source = args.first().and_then(|arg| class_literal(arg));
    let target = args.get(1).and_then(|arg| class_literal(arg));
    let (Some(source), Some(target)) = (source, target) else {
        structural(
            ctx,
            "`selectAsClass` needs a source and a target entity class".to_string(),
        );
        chain.unsupported.push("selectAsClass".to_string());
        return;
    };
    let Some(target_entity) = ctx.columns.find(&target).cloned() else {
        structural(
            ctx,
            format!(
                "the `selectAsClass` target entity `{target}` is not in the projection; the shared field names are unknown"
            ),
        );
        chain.unsupported.push("selectAsClass".to_string());
        return;
    };
    let Some((source_entity, alias)) = expand_select_table(&source, chain, ctx.columns) else {
        structural(
            ctx,
            format!("the `selectAsClass` source entity `{source}` is not in the projection"),
        );
        chain.unsupported.push("selectAsClass".to_string());
        return;
    };
    let shared: Vec<(String, String)> = source_entity
        .columns
        .iter()
        .filter(|(field, _, _)| {
            target_entity
                .columns
                .iter()
                .any(|(target_field, _, _)| target_field == field)
        })
        .map(|(field, column, _)| (field.clone(), column.clone()))
        .collect();
    if shared.is_empty() {
        structural(
            ctx,
            format!(
                "`{source}` and `{target}` share no field name, so `selectAsClass` selects nothing"
            ),
        );
        chain.unsupported.push("selectAsClass".to_string());
        return;
    }
    for (field, column) in shared {
        chain.select.push(SelectColumn {
            alias: alias.clone(),
            column,
            as_name: Some(field),
            function: None,
            raw_expr: false,
        });
    }
}

/// `selectFilter(类, 谓词)` (MPJ's official API): the given entity's columns
/// filtered by a predicate over the entity's field list.
///
/// The static reading is the reference's `resolveSelectPredicate` plus
/// `selectColumnsByPredicate`: the string literals inside the predicate body
/// name the columns, and a negation (`!`) anywhere in the body turns the list
/// from a whitelist into a blacklist. Both the field name and the column name
/// are accepted — MPJ's own examples name properties while the reference
/// compares column names, and a projection that declares both makes the two
/// readings agree anyway.
///
/// A predicate with no readable literal leaves the column set unknown. The
/// statement still runs, it just selects whatever the runtime predicate picks,
/// so the search keys say so (`Partial`) rather than dropping the call
/// silently — the reference's `noteParseFailure` channel.
fn parse_select_filter(args: &[String], ctx: &mut Ctx, chain: &mut WrapperChain) {
    let class = args.first().and_then(|arg| class_literal(arg));
    let Some(class) = class else {
        // `select(Class, Predicate)` shares the predicate slot; without the
        // class the column set has no source at all.
        structural(
            ctx,
            "`selectFilter` names no entity class, so the columns it selects are unknown"
                .to_string(),
        );
        chain.unsupported.push("selectFilter".to_string());
        return;
    };
    let Some((entity, alias)) = expand_select_table(&class, chain, ctx.columns) else {
        structural(
            ctx,
            format!("the `selectFilter` entity `{class}` is not in the projection"),
        );
        chain.unsupported.push("selectFilter".to_string());
        return;
    };
    let columns: Vec<(String, String)> = entity
        .columns
        .iter()
        .map(|(field, column, _)| (field.clone(), column.clone()))
        .collect();
    let Some(predicate) = args.iter().find(|arg| arg.contains("->")) else {
        ctx.partial = true;
        push_key(ctx, "wrapper.select_filter_unsupported");
        ctx.notes.push(
            "`selectFilter`'s predicate is not a lambda this renderer can read; the entity's whole column list is selected"
                .to_string(),
        );
        chain.unsupported.push("selectFilter".to_string());
        return;
    };
    let body = strip_lambda_prefix(predicate);
    let names: Vec<String> = extract_calls(&body)
        .into_iter()
        .flat_map(|call| call.args)
        .filter_map(|arg| string_literal(&arg))
        .collect();
    if names.is_empty() {
        ctx.partial = true;
        push_key(ctx, "wrapper.select_filter_unsupported");
        ctx.notes.push(
            "`selectFilter`'s predicate names no column literal, so the filtered column list is unknown; the entity's whole column list is selected"
                .to_string(),
        );
        chain.unsupported.push("selectFilter".to_string());
        return;
    }
    // A negation makes the same literals a blacklist, the reference's
    // `hasNegation` rule.
    let excluded = body.contains('!');
    let selected: Vec<(String, String)> = columns
        .into_iter()
        .filter(|(field, column)| {
            let named = names.iter().any(|name| {
                name == field
                    || name == column
                    || field_from_getter(name) == *field
                    || field_from_getter(name) == *column
            });
            named != excluded
        })
        .collect();
    if selected.is_empty() {
        structural(
            ctx,
            "`selectFilter` filtered every column out, so the SELECT list is empty".to_string(),
        );
        chain.unsupported.push("selectFilter".to_string());
        return;
    }
    for (_, column) in selected {
        chain.select.push(SelectColumn {
            alias: alias.clone(),
            column,
            as_name: None,
            function: None,
            raw_expr: false,
        });
    }
}

/// `union(SubClass.class, w -> …)` / `unionAll(…)` (MPJ's official API): the
/// lambda renders as its own single-line SELECT over the sub entity, appended
/// after every other clause as `UNION (…)` / `UNION ALL (…)`.
///
/// The sub-statement is deliberately parsed against the sub entity alone (the
/// reference's `QueryWrapperParser(subTable)`), so its columns carry no outer
/// alias; its `?`s keep their sources and ride along in SQL order, which is
/// what keeps the preview's parameter rows aligned across the union boundary.
fn parse_union(all: bool, args: &[String], ctx: &mut Ctx, chain: &mut WrapperChain) {
    let name = if all { "unionAll" } else { "union" };
    let refuse = |ctx: &mut Ctx, chain: &mut WrapperChain, note: String| {
        structural(ctx, note);
        chain.unsupported.push(name.to_string());
    };
    let Some(class) = args.first().and_then(|arg| class_literal(arg)) else {
        refuse(
            ctx,
            chain,
            format!("`.{name}` names no sub-entity class this renderer can read"),
        );
        return;
    };
    let Some(lambda) = args.get(1) else {
        refuse(ctx, chain, format!("`.{name}` needs a sub-query lambda"));
        return;
    };
    let Some((sql, params)) = subquery_sql(&class, lambda, ctx) else {
        refuse(
            ctx,
            chain,
            format!(
                "`.{name}`'s sub-select could not be rendered as a literal statement; no SQL is emitted"
            ),
        );
        return;
    };
    chain.unions.push(UnionClause { all, sql, params });
}

/// `selectFunc(template, func -> func.accept(col).values(v), alias)` → the
/// template with every `%s` replaced by the accepted columns and every `{i}` by
/// the bound values, rendered as one verbatim SELECT item (`CHAR_LENGTH(t.sex)
/// AS name_len`). Mirrors the reference's `parseSelectFunc` (T-M7-03):
///
/// - `%s` columns take the main alias prefix (`columnPrefix`), whatever entity
///   the receiver names — the same rule MPJ condition columns follow.
/// - `{i}` values render literals as written, runtime expressions as `?`.
/// - An enum first argument (`DefaultFuncEnum.SUM`) maps to the built-in
///   function; an unknown enum drops the column silently, exactly as the
///   reference does.
/// - A template left with a `%s` after substitution (fewer accepted columns
///   than placeholders) cannot render completely and is dropped.
fn parse_select_func(args: &[String], ctx: &mut Ctx, chain: &mut WrapperChain) {
    let (func_columns, func_values) = match args.get(1) {
        Some(lambda) => extract_func_args(lambda, ctx),
        None => (Vec::new(), Vec::new()),
    };
    let as_name = args.get(2).and_then(|arg| next_as_arg(arg));

    // Enum form (`selectFunc(DefaultFuncEnum.SUM, col, alias)`): the first
    // argument is a bare reference, not a string template.
    if let Some(source) = args.first().filter(|arg| string_literal(arg).is_none()) {
        let tail = source.trim().rsplit('.').next().unwrap_or(source.trim());
        let Some(keyword) = enum_function(tail) else {
            // The reference drops an unknown built-in silently; the statement
            // loses the column, which `Partial` says out loud.
            ctx.partial = true;
            push_key(ctx, "wrapper.unsupported_method");
            ctx.notes.push(format!(
                "`selectFunc` function `{tail}` is not a built-in; the column is dropped"
            ));
            chain.unsupported.push("selectFunc".to_string());
            return;
        };
        let Some(column) = func_columns.first() else {
            ctx.partial = true;
            push_key(ctx, "wrapper.unsupported_method");
            ctx.notes
                .push("`selectFunc` names no column to wrap; the column is dropped".to_string());
            chain.unsupported.push("selectFunc".to_string());
            return;
        };
        chain.select.push(SelectColumn {
            alias: String::new(),
            column: format!("{keyword}({column})"),
            as_name,
            function: None,
            raw_expr: true,
        });
        return;
    }

    // Template form: `%s` for the columns, `{i}` for the bound values.
    let Some(template) = args.first().and_then(|arg| string_literal(arg)) else {
        ctx.partial = true;
        push_key(ctx, "wrapper.unsupported_method");
        ctx.notes
            .push("`selectFunc` needs a template string or a built-in function".to_string());
        chain.unsupported.push("selectFunc".to_string());
        return;
    };
    let mut expr = template;
    for column in &func_columns {
        if !expr.contains("%s") {
            break;
        }
        expr = expr.replacen("%s", column, 1);
    }
    for (index, value) in func_values.iter().enumerate() {
        let rendered = match parse_value_in(value, ctx) {
            Value::Param(source) => {
                // A runtime value inside the SELECT list would splice a `?` into
                // the middle of the statement's parameter order — the same
                // boundary the sub-select renderer honors. Refuse rather than
                // misalign the preview's parameter rows.
                ctx.unresolved = true;
                push_key(ctx, "wrapper.structural_method");
                ctx.notes.push(format!(
                    "`selectFunc` value `{source}` is a runtime expression; its `?` cannot be lined up with the statement's parameter order, so no SQL is emitted"
                ));
                ctx.partial = false;
                chain.unsupported.push("selectFunc".to_string());
                return;
            }
            value => render_value(&value, ctx.dialect),
        };
        expr = expr.replace(&format!("{{{index}}}"), &rendered);
    }
    if expr.contains("%s") {
        // Fewer accepted columns than `%s` placeholders: the reference drops the
        // column rather than emit a broken expression.
        ctx.partial = true;
        push_key(ctx, "wrapper.unsupported_method");
        ctx.notes.push(
            "`selectFunc` accepted fewer columns than the template's `%s` placeholders; the column is dropped"
                .to_string(),
        );
        chain.unsupported.push("selectFunc".to_string());
        return;
    }
    chain.select.push(SelectColumn {
        alias: String::new(),
        column: expr,
        as_name,
        function: None,
        raw_expr: true,
    });
}

/// A `selectFunc` third argument: a string literal is the alias itself, a
/// `VO::getProperty` reference contributes the property name.
fn next_as_arg(arg: &str) -> Option<String> {
    if let Some(literal) = string_literal(arg) {
        return Some(literal);
    }
    let (_, getter) = parse_field_ref(arg)?;
    Some(field_from_getter(&getter))
}

/// MPJ built-in function enum name → SQL function name (the reference's
/// `enumFunctionOf`); `None` for anything outside the built-ins.
fn enum_function(name: &str) -> Option<&'static str> {
    match name.trim().to_uppercase().as_str() {
        "SUM" => Some("SUM"),
        "COUNT" => Some("COUNT"),
        "MAX" => Some("MAX"),
        "MIN" => Some("MIN"),
        "AVG" => Some("AVG"),
        "LEN" => Some("LENGTH"),
        "CONCAT" => Some("CONCAT"),
        _ => None,
    }
}

/// The columns and bound values a `selectFunc` consumer declares. Two shapes:
/// the consumer lambda `c -> c.accept(UserDO::getSex).values(0)` — every
/// `accept` argument resolves to its qualified column, every `values` argument
/// is kept for the `{i}` substitution — and the enum form's bare column
/// reference (`selectFunc(DefaultFuncEnum.COUNT, UserDO::getId, "cnt")`).
fn extract_func_args(lambda: &str, ctx: &mut Ctx) -> (Vec<String>, Vec<String>) {
    let body = strip_lambda_prefix(lambda);
    let mut columns = Vec::new();
    let mut values = Vec::new();
    let calls = extract_calls(&body);
    if calls.is_empty() {
        // No consumer lambda: a bare field reference is the column itself.
        if let Some(column) = resolve_column(&body, ctx) {
            columns.push(column);
        } else {
            ctx.unresolved = true;
            push_key(ctx, "wrapper.unknown_field");
            ctx.notes.push(format!(
                "cannot map `selectFunc` column `{body}` to a column"
            ));
            ctx.partial = false;
        }
        return (columns, values);
    }
    for call in calls {
        match call.name.as_str() {
            "accept" => {
                let Some(raw) = call.args.first() else {
                    continue;
                };
                match resolve_column(raw, ctx) {
                    Some(column) => columns.push(column),
                    None => {
                        ctx.unresolved = true;
                        push_key(ctx, "wrapper.unknown_field");
                        ctx.notes.push(format!(
                            "cannot map `selectFunc` column `{raw}` to a column"
                        ));
                        ctx.partial = false;
                    }
                }
            }
            "values" => values.extend(call.args.iter().cloned()),
            _ => {}
        }
    }
    (columns, values)
}

/// `selectSub(SubClass.class, sub -> sub.select(...).eq(...), alias)` →
/// `(SELECT ... FROM sub_table WHERE ...) AS alias` — a sub-select column of the
/// SELECT list (the reference's `parseSelectSub`, M15). The lambda renders as
/// its own single-table statement against the sub entity's projection, bare
/// columns: the reference parses it with `QueryWrapperParser(subTable)` and no
/// alias prefix, and a correlated right side (`eq(RefundEntity::getOrderId,
/// OrderEntity::getId)`) renders bare (`order_id = id`) — static analysis
/// cannot tell the outer table apart, the reference's own test says so.
///
/// A runtime value inside the sub-select would splice a `?` into the middle of
/// the statement's parameter order — the text alone cannot line the preview's
/// parameter rows up — so the render refuses (documented boundary; the
/// reference registers those params but its own ordering is unreliable).
fn parse_select_sub(args: &[String], ctx: &mut Ctx, chain: &mut WrapperChain) {
    let refuse = |ctx: &mut Ctx, chain: &mut WrapperChain, note: String| {
        ctx.unresolved = true;
        push_key(ctx, "wrapper.structural_method");
        ctx.notes.push(note);
        ctx.partial = false;
        chain.unsupported.push("selectSub".to_string());
    };
    let Some(lambda) = args.get(1) else {
        refuse(
            ctx,
            chain,
            "`selectSub` needs a sub-query lambda".to_string(),
        );
        return;
    };
    let Some(alias) = args.get(2).and_then(|arg| next_as_arg(arg)) else {
        // The reference silently drops the column when the alias is missing;
        // the statement would then return one column fewer than the reader
        // asked for, so this refuses instead.
        refuse(
            ctx,
            chain,
            "`selectSub` needs an alias argument to render the sub-select column".to_string(),
        );
        return;
    };
    let Some(class) = args.first().and_then(|arg| class_literal(arg)) else {
        refuse(
            ctx,
            chain,
            "`selectSub` names no sub-entity class this renderer can read".to_string(),
        );
        return;
    };
    let Some(mut sub_entity) = ctx.columns.find(&class).cloned() else {
        refuse(
            ctx,
            chain,
            format!(
                "the `selectSub` entity `{class}` is not in the projection; its table name is needed for the sub-select"
            ),
        );
        return;
    };
    // The sub-lambda may reference any projected entity (a correlated condition
    // names the outer table's class): widen the projection to everything the
    // main chain knows.
    let mut related = Vec::with_capacity(ctx.columns.related.len() + 1);
    related.push(ctx.columns.clone());
    related.extend(ctx.columns.related.iter().cloned());
    sub_entity.related = related;
    let body = strip_lambda_prefix(lambda);
    let out = render_sub_statement(&body, &sub_entity, ctx.dialect, ctx.depth + 1);
    if out.confidence == Confidence::Unresolved || !out.params.is_empty() {
        bubble_too_deep(&out, ctx);
        refuse(
            ctx,
            chain,
            "`selectSub`'s sub-select could not be rendered as a literal statement; no SQL is emitted"
                .to_string(),
        );
        return;
    }
    let Some(sub_sql) = out.sql else {
        refuse(
            ctx,
            chain,
            "`selectSub`'s sub-select could not be rendered as a literal statement; no SQL is emitted"
                .to_string(),
        );
        return;
    };
    chain.select.push(SelectColumn {
        alias: String::new(),
        // The reference renders `rawExpr = "($subSql)"` — the parentheses are
        // part of the expression, not the operator's.
        column: format!("({sub_sql})"),
        as_name: Some(alias),
        function: None,
        raw_expr: true,
    });
}

/// `from(sub-lambda)` (T-M21-07, the MPJ official
/// `JoinAbstractLambdaWrapper.from(MFunction)`): the FROM clause declares the
/// rendered sub-select instead of the table —
/// `FROM (SELECT tb.id, … FROM user tb WHERE tb.id >= 0 LIMIT 10) t` — with the
/// outer alias being the main table's alias. The sub-alias comes from the
/// lambda's `setAlias`, defaulting to `tb` (the reference's default).
///
/// A runtime value inside the sub-select would splice a `?` before the WHERE
/// clause's parameters — the reference renders it but collects no param source
/// for the sub-select, so the preview rows would misalign; this refuses instead.
fn parse_from(args: &[String], ctx: &mut Ctx, chain: &mut WrapperChain) {
    let refuse = |ctx: &mut Ctx, chain: &mut WrapperChain, note: String| {
        ctx.unresolved = true;
        push_key(ctx, "wrapper.structural_method");
        ctx.notes.push(note);
        ctx.partial = false;
        chain.unsupported.push("from".to_string());
    };
    let Some(lambda) = args.first() else {
        refuse(ctx, chain, "`from` needs a sub-query lambda".to_string());
        return;
    };
    let body = strip_lambda_prefix(lambda);
    let sub_alias = extract_string_call(&body, "setAlias").unwrap_or_else(|| "tb".to_string());
    let inner = remove_call(&body, "setAlias");
    let joined = JoinWrappers::rehead(&inner, &ctx.columns.class_name);
    let sub = render_nested_with_alias(
        &joined,
        ctx.columns,
        ctx.dialect,
        Some(&sub_alias),
        false,
        true,
        ctx.depth + 1,
    );
    bubble_too_deep(&sub, ctx);
    if sub.confidence != Confidence::Exact {
        refuse(
            ctx,
            chain,
            "`from`'s sub-select could not be rendered as a literal statement; no SQL is emitted"
                .to_string(),
        );
        return;
    }
    chain.from_sub = sub.sql;
}

/// `around(first, last)` (T-M21-09, the MPJ official `Join.around(firstSql,
/// lastSql)`, 1.4.11+). Two shapes, the reference's `parseAround`:
///
/// - the official two-literal form `around("first", "last")` — the first
///   fragment leads the statement (before `SELECT`), the last renders after
///   `ORDER BY`, before `LIMIT`;
/// - the template form `around("sql {0}", v, …)` — the `{i}` placeholders bind
///   the remaining arguments and the result is the last fragment (the first
///   argument doubles as the template).
fn parse_around(args: &[String], ctx: &mut Ctx, chain: &mut WrapperChain) {
    let Some(first) = args.first().and_then(|arg| string_literal(arg)) else {
        // The reference drops an unrenderable fragment silently; the statement
        // would then lose a piece of its shape, which `Partial` says out loud.
        ctx.partial = true;
        push_key(ctx, "wrapper.unsupported_method");
        ctx.notes
            .push("`around` needs a string fragment; the call is dropped".to_string());
        chain.unsupported.push("around".to_string());
        return;
    };
    // The official two-literal form: the template carries no `{i}` placeholder
    // and both arguments are literals.
    if !first.contains('{')
        && let Some(last) = args.get(1).and_then(|arg| string_literal(arg))
    {
        chain.around_first = Some(first);
        chain.around_last = Some(last);
        return;
    }
    // The template form: `{i}` binds the remaining arguments.
    let mut last = first;
    let mut params: Vec<Value> = Vec::new();
    for (index, arg) in args.iter().enumerate().skip(1) {
        let rendered = match parse_value_in(arg, ctx) {
            Value::Param(source) => {
                params.push(Value::Param(source));
                ctx.partial = true;
                push_key(ctx, "wrapper.param_value");
                "?".to_string()
            }
            value => render_value(&value, ctx.dialect),
        };
        last = last.replace(&format!("{{{}}}", index - 1), &rendered);
    }
    chain.around_last = Some(last);
    chain.around_params = params;
}

/// The first string argument of a call in `text` (`setAlias("tt")` → `tt`).
fn extract_string_call(text: &str, method: &str) -> Option<String> {
    let at = text.find(&format!("{method}("))?;
    let rest = &text[at + method.len() + 1..];
    let close = rest.find(')')?;
    string_literal(&rest[..close])
}

/// Drops one whole call (`setAlias("tt")`) from a chain body, including its
/// argument parentheses, leaving the surrounding chain intact.
fn remove_call(text: &str, method: &str) -> String {
    let needle = format!("{method}(");
    let Some(at) = text.find(&needle) else {
        return text.to_string();
    };
    let after = &text[at + needle.len()..];
    let Some(close) = after.find(')') else {
        return text.to_string();
    };
    let mut out = String::with_capacity(text.len());
    out.push_str(&text[..at]);
    out.push_str(&after[close + 1..]);
    out
}

/// Gives a chain body an MPJ head so it is recognised as a join chain: a
/// sub-table lambda's body (`selectAll().ge(…)`) carries no factory of its own.
struct JoinWrappers;

impl JoinWrappers {
    fn rehead(body: &str, class: &str) -> String {
        format!(
            "JoinWrappers.lambda({class}.class).{}",
            body.trim_start_matches('.')
        )
    }
}

/// The `AS` name for a select argument: a string literal is the name itself, a
/// `VO::getProperty` reference contributes the property (`getAge` → `age`),
/// which is what MPJ aliases to for result mapping.
fn next_as(args: &[String], index: usize) -> Option<String> {
    let arg = args.get(index)?;
    if let Some(literal) = string_literal(arg) {
        return Some(literal);
    }
    let (_, getter) = parse_field_ref(arg)?;
    Some(field_from_getter(&getter))
}

/// `in(User::getId, AddressDO.class, sub -> sub.select(...).eq(...))` →
/// `t.id IN (SELECT user_id FROM user_address WHERE status = 1)`. The lambda is
/// rendered as its own statement against the joined entity's projection — the
/// reference builds the same shape and explicitly does *not* inherit the main
/// table's alias prefix.
///
/// A sub-select that itself degrades (a runtime parameter inside it) refuses
/// the whole render: its `?` would have to splice into the middle of the main
/// statement's parameter order, which the text alone cannot line up.
fn parse_in_subquery(
    name: &str,
    args: &[String],
    pending: &mut Connector,
    chain: &mut WrapperChain,
    ctx: &mut Ctx,
    nodes: &mut Vec<CondNode>,
) {
    let Some(column) = resolve_column(&args[0], ctx) else {
        ctx.unresolved = true;
        push_key(ctx, "wrapper.unknown_field");
        ctx.partial = false;
        return;
    };
    let class = class_literal(&args[1]).expect("dispatch checked");
    let Some((sub, sub_params)) = subquery_sql(&class, &args[2], ctx) else {
        ctx.unresolved = true;
        push_key(ctx, "wrapper.structural_method");
        ctx.notes.push(format!(
            "`.{name}(col, Class, lambda)` could not be rendered as a literal sub-select; no SQL is emitted"
        ));
        ctx.partial = false;
        chain.unsupported.push(name.to_string());
        return;
    };
    let op = if name == "in" { Op::In } else { Op::NotIn };
    nodes.push(CondNode::Leaf(Condition {
        connector: *pending,
        op,
        column,
        values: vec![Value::SubQuery(sub, sub_params)],
        flag: None,
        flag_source: None,
    }));
    *pending = Connector::And;
}

/// `exists(AddressDO.class, sub -> …)` → `EXISTS (SELECT …)`.
fn parse_exists_subquery(
    name: &str,
    args: &[String],
    pending: &mut Connector,
    chain: &mut WrapperChain,
    ctx: &mut Ctx,
    nodes: &mut Vec<CondNode>,
) {
    let class = class_literal(&args[0]).expect("dispatch checked");
    let Some((sub, sub_params)) = subquery_sql(&class, &args[1], ctx) else {
        ctx.unresolved = true;
        push_key(ctx, "wrapper.structural_method");
        ctx.notes.push(format!(
            "`.{name}(Class, lambda)` could not be rendered as a literal sub-select; no SQL is emitted"
        ));
        ctx.partial = false;
        chain.unsupported.push(name.to_string());
        return;
    };
    let op = if name == "exists" {
        Op::Exists
    } else {
        Op::NotExists
    };
    nodes.push(CondNode::Leaf(Condition {
        connector: *pending,
        op,
        column: String::new(),
        values: vec![Value::SubQuery(sub, sub_params)],
        flag: None,
        flag_source: None,
    }));
    *pending = Connector::And;
}

/// The lambda's body rendered as a standalone SELECT, single-line, with the
/// parameter sources of its own `?`s. `None` when the class has no projection
/// or the sub-select is not fully literal. A sub-render with runtime values
/// (`eq(Field, variable)` → `?`) is accepted and the sources ride along in
/// SQL order — the order of the condition tree *is* the order of the `?`s in
/// the statement. Any other gap the sub-render reports (a dropped condition,
/// an unmapped field) still refuses: embedding a partially-blind sub-select
/// would read as a complete one.
fn subquery_sql(class: &str, lambda: &str, ctx: &mut Ctx) -> Option<(String, Vec<String>)> {
    let entity = ctx.columns.find(class)?;
    // The sub-render sees the sub entity as its own table plus every entity
    // the main chain projects: a method-reference value may name the main
    // entity too (`eq(RefundEntity::getOrderId, OrderEntity::getId)` renders
    // `order_id = id`, the bare right column the reference's own test
    // asserts), while columns render bare — there is no alias context inside
    // a sub-select.
    let mut projection = entity.clone();
    for related in std::iter::once(ctx.columns).chain(ctx.columns.related.iter()) {
        if related.class_name != entity.class_name {
            projection = projection.with_related(related.clone());
        }
    }
    let body = strip_lambda_prefix(lambda);
    let out = render_sub_statement(&body, &projection, ctx.dialect, ctx.depth + 1);
    if out.message_keys.iter().any(|key| key == KEY_TOO_DEEP) {
        bubble_too_deep(&out, ctx);
    }
    let sql = out.sql?;
    if out.confidence != Confidence::Exact && out.params.is_empty() {
        return None;
    }
    Some((sql, out.params))
}

// ---------------------------------------------------------------------------
// MPJ: selectCollection post-pass
// ---------------------------------------------------------------------------

/// Builds every `selectCollection`'s sub-select join (the reference's
/// `parseCollection`, P06/P07 + T-M21-03 + T-1800):
///
/// ```text
/// LEFT JOIN (SELECT <cols> FROM <child> <alias>) <alias> ON <main-side> = <child-side>
/// ```
///
/// - The columns come from the map lambda's `id`/`result` calls (`*` when it
///   names none); a nested `collection` call recurses as a LEFT JOIN with the
///   reference's FK convention `grandchild.{parent}_id = {parent}.id`.
/// - The ON conditions are reused from the same-child-class `leftJoin` in the
///   chain — which the collection *replaces* (the plain join is dropped, T-M15-06)
///   — swapped so the main-table column leads, with the join's alias renamed to
///   the collection alias (the prefix form names a different one).
/// - The free form (first argument a VO method reference, no child class) is a
///   result-mapping marker only and produces no SQL, exactly as the reference
///   drops it from `collectionCalls`.
fn apply_collections(chain: &mut WrapperChain, ctx: &mut Ctx) {
    let calls = std::mem::take(&mut chain.collection_calls);
    for (args, position) in calls {
        // Form detection: arg0 a class → the normal form; arg0 a string prefix
        // with arg1 a class → the prefix form; anything else is the free form.
        let (child, alias, map) = if let Some(class) = args.first().and_then(|a| class_literal(a)) {
            let alias = ctx.columns.alias_of(&class);
            (class, alias, args.get(2).cloned())
        } else if let (Some(prefix), Some(class)) = (
            args.first().and_then(|a| string_literal(a)),
            args.get(1).and_then(|a| class_literal(a)),
        ) {
            (class, prefix, args.get(3).cloned())
        } else {
            continue;
        };
        let Some(entity) = ctx.columns.find(&child).cloned() else {
            ctx.unresolved = true;
            push_key(ctx, "wrapper.structural_method");
            ctx.notes.push(format!(
                "the `selectCollection` child entity `{child}` is not in the projection; its table name is needed for the sub-select"
            ));
            ctx.partial = false;
            chain.unsupported.push("selectCollection".to_string());
            return;
        };
        let Some(sub_select) = collection_sub_select(map.as_deref(), &entity, &alias, ctx) else {
            // `collection_sub_select` already marked the reason.
            ctx.partial = false;
            chain.unsupported.push("selectCollection".to_string());
            return;
        };
        // The ON: the same-child-class join's conditions, alias-renamed and
        // swapped; the join itself is replaced by the collection (dropped).
        let on = match ctx
            .join_classes
            .iter()
            .position(|class| class.as_deref() == Some(child.as_str()))
        {
            Some(index) => {
                ctx.join_classes.remove(index);
                let join = chain.joins.remove(index);
                swap_collection_on(join.on, &join.alias, &alias)
            }
            None => Vec::new(),
        };
        ctx.join_classes
            .insert(position.min(ctx.join_classes.len()), None);
        chain.joins.insert(
            position.min(chain.joins.len()),
            Join {
                kind: JoinKind::Left,
                table: String::new(),
                alias,
                on,
                raw: None,
                sub_select: Some(sub_select),
            },
        );
    }
}

/// The map lambda's `id`/`result` columns and the nested `collection` joins,
/// rendered as `SELECT <cols> FROM <child> <alias>` (+ the nested LEFT JOINs).
/// `None` marks the chain unresolved (an unmapped column or an unprojected
/// nested entity — the reference snake-case-guesses the table name there, this
/// renderer refuses to).
fn collection_sub_select(
    map: Option<&str>,
    entity: &EntityColumns,
    alias: &str,
    ctx: &mut Ctx,
) -> Option<String> {
    let mut columns: Vec<String> = Vec::new();
    let mut nested: Vec<String> = Vec::new();
    if let Some(map_text) = map {
        let body = strip_lambda_prefix(map_text);
        for call in extract_calls(&body) {
            match call.name.as_str() {
                "id" | "result" => {
                    let Some(raw) = call.args.first() else {
                        continue;
                    };
                    match collection_column(raw, ctx) {
                        Some(column) => columns.push(column),
                        None => {
                            ctx.unresolved = true;
                            push_key(ctx, "wrapper.unknown_field");
                            ctx.notes.push(format!(
                                "cannot map the `selectCollection` sub-select column `{raw}` to a column"
                            ));
                            return None;
                        }
                    }
                }
                "collection" => {
                    let Some(grandchild) = call
                        .args
                        .first()
                        .and_then(|arg| class_literal(arg))
                        .or_else(|| {
                            // The psi layer may hand the class over as a bare
                            // identifier; accept that shape too.
                            call.args.first().and_then(|arg| {
                                let text = arg.trim();
                                is_ident(text).then(|| text.to_string())
                            })
                        })
                    else {
                        ctx.unresolved = true;
                        push_key(ctx, "wrapper.structural_method");
                        ctx.notes.push(
                            "the `selectCollection` nested collection names no entity class this renderer can read"
                                .to_string(),
                        );
                        return None;
                    };
                    let Some(grand_entity) = ctx.columns.find(&grandchild).cloned() else {
                        ctx.unresolved = true;
                        push_key(ctx, "wrapper.structural_method");
                        ctx.notes.push(format!(
                            "the `selectCollection` nested entity `{grandchild}` is not in the projection; its table name is needed for the sub-select"
                        ));
                        return None;
                    };
                    let grand_alias = ctx.columns.alias_of(&grandchild);
                    // The map lambda is the last lambda-shaped argument.
                    let grand_map = call
                        .args
                        .iter()
                        .rev()
                        .find(|arg| arg.contains("->"))
                        .cloned();
                    let grand_sub = collection_sub_select(
                        grand_map.as_deref(),
                        &grand_entity,
                        &grand_alias,
                        ctx,
                    )?;
                    // The reference's FK convention (R7): the grandchild's column
                    // named after the parent alias + `_id` joins the parent's id.
                    nested.push(format!(
                        "LEFT JOIN ({grand_sub}) {grand_alias} ON {grand_alias}.{alias}_id = {alias}.id"
                    ));
                }
                _ => {}
            }
        }
    }
    if columns.is_empty() {
        columns.push("*".to_string());
    }
    let select = format!(
        "SELECT {} FROM {} {}",
        columns.join(", "),
        entity.table,
        alias
    );
    Some(if nested.is_empty() {
        select
    } else {
        format!("{select} {}", nested.join(" "))
    })
}

/// One `id`/`result` argument → the bare column name (the sub-select renders
/// unqualified columns, exactly as the reference's `renderCollectionSubSelect`).
fn collection_column(raw: &str, ctx: &Ctx) -> Option<String> {
    let (class, getter) = parse_field_ref(raw)?;
    let field = field_from_getter(&getter);
    let entity = ctx.columns.find(&class)?;
    entity.column_for(&field).map(str::to_string)
}

/// The reused join's ON conditions, prepared for the collection join: every
/// column token carrying the join's alias is renamed to the collection alias
/// (the prefix form names a different one, T-1800 Bug3), then each column-to-
/// column equality is swapped so the main-table column leads — the reference's
/// unconditional swap, harmless for equality.
fn swap_collection_on(
    nodes: Vec<CondNode>,
    join_alias: &str,
    collection_alias: &str,
) -> Vec<CondNode> {
    let rename = |token: &str| -> String {
        match token.split_once('.') {
            Some((alias, rest)) if alias == join_alias => {
                format!("{collection_alias}.{rest}")
            }
            _ => token.to_string(),
        }
    };
    nodes
        .into_iter()
        .map(|node| match node {
            CondNode::Leaf(mut leaf) => {
                leaf.column = rename(&leaf.column);
                let swappable = leaf.op == Op::Eq
                    && !leaf.column.is_empty()
                    && leaf.values.len() == 1
                    && matches!(leaf.values[0], Value::Column(_));
                if let Some(Value::Column(right)) = leaf.values.first_mut() {
                    *right = rename(right);
                }
                if swappable {
                    let right = match leaf.values.pop() {
                        Some(Value::Column(right)) => right,
                        _ => unreachable!("checked above"),
                    };
                    let left = std::mem::take(&mut leaf.column);
                    leaf.column = right;
                    leaf.values.push(Value::Column(left));
                }
                CondNode::Leaf(leaf)
            }
            other => other,
        })
        .collect()
}

/// `having("count(*) > {0}", 0)`: the fragment renders verbatim with `{i}`
/// replaced by the argument values; runtime expressions become `?` and join
/// the parameter order after the conditions.
fn parse_having(args: &[String], ctx: &mut Ctx, chain: &mut WrapperChain) {
    let Some(template) = args.first().and_then(|a| string_literal(a)) else {
        structural(ctx, "`having` needs a string fragment".to_string());
        chain.unsupported.push("having".to_string());
        return;
    };
    ctx.partial = true;
    // The clause is the caller's own SQL rendered verbatim, so it downgrades to
    // `Partial` for the same reason `apply` does — and says so with the same
    // key, instead of leaving a bare `partial` with no reason to show.
    push_key(ctx, "wrapper.raw_fragment");
    let mut out = template;
    let mut params: Vec<Value> = Vec::new();
    for (index, arg) in args.iter().enumerate().skip(1) {
        let rendered = match parse_value_in(arg, ctx) {
            Value::Param(source) => {
                params.push(Value::Param(source));
                "?".to_string()
            }
            value => render_value(&value, ctx.dialect),
        };
        out = out.replace(&format!("{{{}}}", index - 1), &rendered);
    }
    chain.having = Some(out);
    chain.having_params = params;
}

fn strip_lambda_prefix(text: &str) -> String {
    // `w -> w.eq(...)` → `w.eq(...)`
    if let Some(idx) = text.find("->") {
        let (lhs, rhs) = text.split_at(idx);
        if lhs
            .trim()
            .chars()
            .all(|c| c.is_alphanumeric() || c == '_' || c.is_whitespace())
        {
            return rhs[2..].to_string();
        }
    }
    text.to_string()
}

fn op_of(name: &str) -> Option<Op> {
    Some(match name {
        "eq" => Op::Eq,
        "ne" => Op::Ne,
        "gt" => Op::Gt,
        "ge" => Op::Ge,
        "lt" => Op::Lt,
        "le" => Op::Le,
        "like" => Op::Like,
        "likeLeft" => Op::LikeLeft,
        "likeRight" => Op::LikeRight,
        "in" => Op::In,
        "notIn" => Op::NotIn,
        "isNull" => Op::IsNull,
        "isNotNull" => Op::IsNotNull,
        "between" => Op::Between,
        // The negated fuzzy/range families live in `negate` (their keyword and
        // wildcard tables are the only thing that differs from the positive
        // forms above).
        _ => return super::negate::op_of(name),
    })
}

enum LeafOutcome {
    Node(Condition),
    Failed,
}

/// `eqOrIsNull(col, val)` — MP's "equal, or `IS NULL` when the value is null"
/// comparison (3.5.17+, `AbstractWrapper.eqOrIsNull`).
///
/// The semantics is **not** `col = ? OR col IS NULL`: MP checks the value at
/// runtime and appends exactly one of the two conditions —
///
/// ```java
/// if (StringUtils.checkValNotNull(val)) addCondition(true, column, EQ, val);
/// else appendSqlSegments(columnToSqlSegment(column), IS_NULL);
/// ```
///
/// so a statically `null` value renders `col IS NULL` and anything else renders
/// `col = val`. A runtime expression cannot be judged here and therefore keeps
/// the `= ?` shape, which is what MP does whenever the value is non-null (the
/// reference's `eqOrIsNull` takes the same two branches).
///
/// Both branches are decided by dropping the last argument and handing the rest
/// to [`parse_leaf`], so the conditional form `eqOrIsNull(cond, col, null)`
/// keeps the same flag handling as every other leaf.
///
/// This is deliberately **not** the `col = ? OR col IS NULL` shape the lane
/// brief first asked for: that would widen the filter at runtime, while MP
/// appends one equality or one `IS NULL`. 与原 brief 的 `OR IS NULL` 说法不同，
/// 以 MyBatis-Plus 3.5.18 `AbstractWrapper#eqOrIsNull` 为准.
fn parse_eq_or_is_null(raw_args: &[String], connector: Connector, ctx: &mut Ctx) -> LeafOutcome {
    let static_null = raw_args
        .last()
        .is_some_and(|arg| parse_value(arg) == Value::Null);
    if static_null && raw_args.len() > 1 {
        parse_leaf(Op::IsNull, &raw_args[..raw_args.len() - 1], connector, ctx)
    } else {
        parse_leaf(Op::Eq, raw_args, connector, ctx)
    }
}

fn parse_leaf(op: Op, raw_args: &[String], connector: Connector, ctx: &mut Ctx) -> LeafOutcome {
    let base = match op {
        Op::IsNull | Op::IsNotNull => 1,
        // A range reads two operands; `between` and `notBetween` alike.
        Op::Between | Op::NotBetween => 2,
        Op::In | Op::NotIn => 1, // column + ≥1 values
        _ => 2,
    };

    // Conditional form `eq(boolean condition, column, value)`: the condition is
    // kept either way, `false` included.
    //
    // The reference's `analyzeFlag` does not drop a `false` condition: the row
    // stays in the list with `defaultEnabled = false` (`flagSource != "false"`),
    // so the reader still sees that a condition was written and skipped. The
    // same `AlwaysFalse` flag is what [`default_off_ids`] turns into "not
    // rendered", which is why the statement — and the parameter list — stay
    // exactly as they were when the parser dropped the call.
    //
    // The prefix is decided by [`condition_flag`], not by `parse_bool`: it also
    // accepts a runtime boolean expression (`eq(StringUtils.hasText(x),
    // User::getStatus, "A")`). Its value is unknown, so the condition renders
    // as if it held and the result says so.
    // Arity is the guard — one argument more than the method's own shape.
    let mut args: &[String] = raw_args;
    let mut flag: Option<FlagKind> = None;
    let mut flag_source: Option<String> = None;
    if args.len() > base
        && let Some(kind) = args
            .first()
            .and_then(|a| condition_flag(a, FlagOwner::Condition))
    {
        if kind == FlagKind::Runtime {
            ctx.partial = true;
            push_key(ctx, sources::KEY_WRAPPER_CONDITION_RUNTIME);
            ctx.notes.push(format!(
                "the condition prefix `{}` is a runtime expression; the condition renders as if it held",
                args[0].trim()
            ));
        }
        flag = Some(kind);
        flag_source = Some(args[0].trim().to_string());
        args = &args[1..];
    }

    let column = match args.first() {
        Some(raw) => match resolve_column(raw, ctx) {
            Some(c) => c,
            None => {
                ctx.unresolved = true;
                if ctx.unmapped_parents.is_empty() {
                    push_key(ctx, "wrapper.unknown_field");
                    ctx.notes.push(format!(
                        "cannot map `{raw}` to a column (field not in EntityColumns)"
                    ));
                } else {
                    // The field may well exist — in an ancestor the project
                    // index could not supply. Asserting "no such field" here
                    // would be a wrong reason for a right verdict.
                    push_key(ctx, "wrapper.column_unmapped_parent");
                    let parents = ctx.unmapped_parents.join("` → `");
                    let class = if ctx.unmapped_class.is_empty() {
                        ctx.columns.class_name.clone()
                    } else {
                        ctx.unmapped_class.clone()
                    };
                    ctx.notes.push(format!(
                        "cannot map `{raw}` to a column: `{class}` extends `{parents}` whose source is not in the project index, so a field declared there cannot be ruled out"
                    ));
                }
                return LeafOutcome::Failed;
            }
        },
        None => return LeafOutcome::Failed,
    };

    let values: Vec<Value> = args
        .iter()
        .skip(1)
        // W2-2 (C-43): `in(col, Arrays.asList("A", "B"))` expands to its
        // elements when — and only when — every element is a literal. The
        // reference's D331 reads the same (`ArgResolver.expandCollectionLiteral`);
        // here a collection with one non-literal element stays the single `?`
        // it always was, because the number of `?`s a partly-known list would
        // produce is not something the text can say.
        .flat_map(|a| match op {
            Op::In | Op::NotIn => {
                expand_collection_literal(a).unwrap_or_else(|| vec![parse_value_in(a, ctx)])
            }
            _ => vec![parse_value_in(a, ctx)],
        })
        .collect();
    // A condition the `false` prefix switches off never reaches the statement,
    // so its values must not degrade the result: reporting `wrapper.param_value`
    // for a `?` the SQL does not contain would describe a placeholder that is
    // not there. The values are still parsed — the row's label shows them.
    let switched_off = flag == Some(FlagKind::AlwaysFalse);
    for v in &values {
        if v.is_param() && !switched_off {
            ctx.partial = true;
            push_key(ctx, "wrapper.param_value");
        }
    }

    match op {
        Op::Between | Op::NotBetween if values.len() != 2 && !switched_off => {
            ctx.partial = true;
            push_key(ctx, "wrapper.between_arity");
            ctx.notes
                .push("between needs exactly two values".to_string());
        }
        Op::In | Op::NotIn if values.is_empty() && !switched_off => {
            ctx.partial = true;
            push_key(ctx, "wrapper.empty_in");
            ctx.notes
                .push("in/notIn with no values renders `IN (NULL)`".to_string());
        }
        _ => {}
    }

    LeafOutcome::Node(Condition {
        connector,
        op,
        column,
        values,
        flag,
        flag_source,
    })
}

// ---------------------------------------------------------------------------
// Argument decoding
// ---------------------------------------------------------------------------

fn non_empty(s: &str) -> Option<String> {
    if s.trim().is_empty() {
        None
    } else {
        Some(s.trim().to_string())
    }
}

pub(super) fn parse_bool(raw: &str) -> Option<bool> {
    match raw.trim() {
        "true" => Some(true),
        "false" => Some(false),
        _ => None,
    }
}

fn parse_u64(raw: &str) -> Option<u64> {
    raw.trim().trim_end_matches(['L', 'l']).parse().ok()
}

fn is_number(raw: &str) -> bool {
    let t = raw.trim();
    if t.is_empty() {
        return false;
    }
    let t = t.trim_end_matches(['L', 'l', 'f', 'F', 'd', 'D']);
    t.parse::<f64>().is_ok()
}

/// The content of a `"..."` or `'...'` literal, or `None`.
pub(super) fn string_literal(raw: &str) -> Option<String> {
    let t = raw.trim();
    let bytes = t.as_bytes();
    if bytes.len() >= 2 {
        let q = bytes[0];
        if (q == b'"' || q == b'\'') && bytes[bytes.len() - 1] == q {
            return Some(unescape(&t[1..t.len() - 1]));
        }
    }
    None
}

fn unescape(inner: &str) -> String {
    let mut out = String::with_capacity(inner.len());
    let mut chars = inner.chars();
    while let Some(c) = chars.next() {
        if c == '\\' {
            match chars.next() {
                Some('n') => out.push('\n'),
                Some('t') => out.push('\t'),
                Some('r') => out.push('\r'),
                Some(other) => out.push(other),
                None => out.push('\\'),
            }
        } else {
            out.push(c);
        }
    }
    out
}

/// `parse_value`, plus the ON-lambda rule: inside an ON condition the second
/// argument of a comparison is itself a column (`on.eq(AreaDO::getId,
/// AddressDO::getAreaId)`), rendered as the qualified column — never as a `?`.
/// And the `selectSub` rule: inside a sub-statement a method-reference value is
/// a bare column of whatever entity the receiver names (`OrderEntity::getId` →
/// `id`), no alias.
fn parse_value_in(raw: &str, ctx: &mut Ctx) -> Value {
    if ctx.on_mode
        && let Some((alias, column)) = resolve_qualified(raw, ctx)
    {
        return Value::Column(format!("{alias}.{column}"));
    }
    // MPJ compares column-to-column wherever a method reference appears in
    // the value slot — the reference's `QueryWrapperParser.simple()` resolves
    // both sides as columns, not only inside ON lambdas. Non-MPJ chains keep
    // the plain-wrapper rule (the value position is a runtime value there).
    if ctx.mpj
        && !ctx.sub_column_values
        && let Some((alias, column)) = resolve_qualified(raw, ctx)
    {
        return Value::Column(format!("{alias}.{column}"));
    }
    if ctx.sub_column_values
        && let Some(column) = resolve_sub_column(raw, ctx)
    {
        return Value::Column(column);
    }
    parse_value(raw)
}

/// A method-reference value inside a `selectSub` sub-statement → the bare
/// column name, resolved against the projection the sub-statement was given
/// (which `parse_select_sub` widened to every projected entity). `None` for
/// anything that is not a resolvable field reference.
fn resolve_sub_column(raw: &str, ctx: &Ctx) -> Option<String> {
    let (class, getter) = parse_field_ref(raw)?;
    let field = field_from_getter(&getter);
    let entity = ctx.columns.find(&class)?;
    entity.column_for(&field).map(str::to_string)
}

pub(super) fn parse_value(raw: &str) -> Value {
    let t = raw.trim();
    if t == "null" || t == "NULL" {
        return Value::Null;
    }
    if let Some(b) = parse_bool(t) {
        return Value::Bool(b);
    }
    if let Some(s) = string_literal(t) {
        return Value::Str(s);
    }
    if is_number(t) {
        return Value::Num(t.trim_end_matches(['L', 'l']).to_string());
    }
    Value::Param(t.to_string())
}

/// The collection factories whose literal elements are expanded into an IN
/// list (W2-2, C-43; the reference's `COLLECTION_LITERAL_FACTORIES`, plus the
/// array initializer the task names). A receiver is required where the
/// reference requires one — a bare `of(…)` is not `List.of`.
const COLLECTION_FACTORIES: [(&str, Option<&str>); 7] = [
    ("asList", Some("Arrays")),
    ("of", Some("List")),
    ("of", Some("Set")),
    ("of", Some("ImmutableList")),
    ("of", Some("ImmutableSet")),
    ("singletonList", Some("Collections")),
    ("singleton", Some("Collections")),
];

/// A collection literal as one [`Value`] per element — `Some(values)` — when
/// `raw` is a collection literal; `None` when it is not, and the caller keeps
/// the argument as the single runtime value it always was.
///
/// Three things are read: a factory call (`Arrays.asList("A", "B")`), an array
/// initializer (`new String[] {"A", "B"}`), and nothing else. A factory whose
/// elements include a variable or a method call is **not** expanded — the
/// reference would render `IN (?, 'b')` for `Arrays.asList(x, "b")`, but that
/// commits the preview to one `?` for a list whose runtime length is unknown,
/// so here it stays the one `?` it was. An empty factory is `Some([])`: no
/// values, which the caller already reports as `wrapper.empty_in`.
pub(super) fn expand_collection_literal(raw: &str) -> Option<Vec<Value>> {
    let text = raw.trim();
    let (elements, _factory) = collection_elements(text)?;
    let values: Vec<Value> = elements.iter().map(|e| parse_value(e)).collect();
    let all_literal = values.iter().all(|value| {
        matches!(
            value,
            Value::Str(_) | Value::Num(_) | Value::Bool(_) | Value::Null
        )
    });
    all_literal.then_some(values)
}

/// The element texts of a collection literal, or `None` when `text` is not one.
fn collection_elements(text: &str) -> Option<(Vec<String>, &'static str)> {
    // `new T[] {a, b}` / `new T[]{a, b}`.
    if let Some(rest) = text.strip_prefix("new ") {
        let open = rest.find("{")?;
        if !rest[open..].ends_with('}') {
            return None;
        }
        let header = rest[..open].trim();
        if !header.ends_with("[]") {
            return None;
        }
        return Some((
            split_args(&rest[open + 1..rest.len() - 1]),
            "array-initializer",
        ));
    }
    // `Receiver.method(args)`.
    let open = text.find('(')?;
    if !text.ends_with(')') {
        return None;
    }
    let head = text[..open].trim_end();
    let (receiver, method) = head.rsplit_once('.')?;
    let known = COLLECTION_FACTORIES
        .iter()
        .find(|(name, owner)| *name == method && owner.map(|o| o == receiver).unwrap_or(false))
        .map(|(name, _)| *name)?;
    Some((split_args(&text[open + 1..text.len() - 1]), known))
}

/// A lambda field reference `User::getStatus` → `(User, getStatus)`.
fn parse_field_ref(raw: &str) -> Option<(String, String)> {
    let t = raw.trim();
    let (recv, getter) = t.split_once("::")?;
    let recv = recv.trim();
    let getter = getter.trim();
    if is_ident(recv) && is_ident(getter) {
        Some((recv.to_string(), getter.to_string()))
    } else {
        None
    }
}

fn is_ident(s: &str) -> bool {
    let mut chars = s.chars();
    match chars.next() {
        Some(c) if c.is_ascii_alphabetic() || c == '_' => {
            chars.all(|c| c.is_ascii_alphanumeric() || c == '_')
        }
        _ => false,
    }
}

/// Map a wrapper condition argument (a lambda field ref or a `QueryWrapper`
/// column string) to the real column.
pub(super) fn resolve_column(raw: &str, ctx: &mut Ctx) -> Option<String> {
    // Every lookup starts clean: the failure note below reads the entity that
    // failed, never a previous one.
    ctx.unmapped_class.clear();
    ctx.unmapped_parents.clear();
    if let Some((recv, getter)) = parse_field_ref(raw) {
        let field = field_from_getter(&getter);
        if ctx.mpj {
            // MPJ condition columns take the MAIN alias unconditionally — the
            // reference's `QueryWrapperParser` prefixes every condition column
            // with `columnPrefix` (the main alias `t`) whatever entity the
            // receiver names. The column name itself must still resolve in the
            // main entity or one of the joined ones; a receiver that is neither
            // is a real error, not a degradation.
            let Some(entity) = ctx.columns.find(&recv) else {
                ctx.unresolved = true;
                push_key(ctx, "wrapper.join_table_unknown");
                ctx.notes.push(format!(
                    "the column's entity `{recv}` is neither the chain's entity nor a joined table"
                ));
                ctx.partial = false;
                return None;
            };
            let Some(column) = entity.column_for(&field) else {
                ctx.unmapped_class = recv.clone();
                ctx.unmapped_parents = entity.unread_parents.clone();
                return None;
            };
            // Inside an ON lambda the column takes its OWN entity's alias (the
            // reference's A47 rule — `ON t.user_id = t.id` is the very defect
            // A47 fixed); everywhere else the reference prefixes condition
            // columns with the main alias unconditionally.
            let alias = if ctx.on_mode {
                alias_for_class(ctx, &recv)
            } else {
                ctx.main_alias.clone()
            };
            return Some(format!("{alias}.{column}"));
        }
        if !ctx.columns.class_name.is_empty() && recv != ctx.columns.class_name {
            ctx.partial = true;
            push_key(ctx, "wrapper.receiver_mismatch");
            ctx.notes.push(format!(
                "receiver `{recv}` differs from entity `{}`",
                ctx.columns.class_name
            ));
        }
        match ctx.columns.column_for(&field) {
            Some(column) => Some(column.to_string()),
            None => {
                ctx.unmapped_class = ctx.columns.class_name.clone();
                ctx.unmapped_parents = ctx.columns.unread_parents.clone();
                None
            }
        }
    } else if ctx.mpj {
        // The string forms of `MPJQueryWrapper` / `JoinWrappers.query`: a
        // fragment that already names its table (`"t.id"`) passes through; a
        // bare column (`"status"`) takes the main alias, the same prefix the
        // reference applies to condition columns.
        let literal = string_literal(raw)?;
        if literal.contains('.') {
            Some(literal)
        } else {
            Some(format!("{}.{literal}", ctx.main_alias))
        }
    } else {
        // QueryWrapper passes the column name directly.
        string_literal(raw)
    }
}

/// `getStatus` → `status`, `isActive` → `active`, `getURL` → `URL`.
fn field_from_getter(getter: &str) -> String {
    if let Some(rest) = getter.strip_prefix("get") {
        decap(rest)
    } else if let Some(rest) = getter.strip_prefix("is") {
        decap(rest)
    } else {
        decap(getter)
    }
}

fn decap(s: &str) -> String {
    let mut chars = s.chars();
    let Some(first) = chars.next() else {
        return String::new();
    };
    let rest: String = chars.collect();
    let second_upper = rest.chars().next().is_some_and(|c| c.is_uppercase());
    if first.is_uppercase() && second_upper {
        format!("{first}{rest}") // JavaBeans: "URL" stays "URL"
    } else {
        let mut out = String::new();
        out.extend(first.to_lowercase());
        out.push_str(&rest);
        out
    }
}

// ---------------------------------------------------------------------------
// Rendering
// ---------------------------------------------------------------------------

fn quote(ident: &str, dialect: &Dialect) -> String {
    dialect.quote_if_needed(ident, IdentifierCaseSource::Entity)
}

/// A possibly table-qualified column (`t.id` / `addressDO.user_id`): the alias
/// renders bare (it is generated here, never a keyword), the column is quoted
/// by the dialect rules — quoting the whole dotted string would produce
/// `` `t.id` ``, which is a different identifier.
pub(super) fn render_column_name(name: &str, dialect: &Dialect) -> String {
    match name.split_once('.') {
        Some((alias, column)) => format!("{alias}.{}", quote(column, dialect)),
        None => quote(name, dialect),
    }
}

fn render_select(
    chain: &WrapperChain,
    columns: &EntityColumns,
    dialect: &Dialect,
    compact: bool,
    injection: &inject::Injection,
) -> String {
    // The reference defaults to the multi-line layout (`compact = false`):
    // every clause starts on a new line, top-level conditions indent under
    // WHERE; compact joins clauses with spaces — and is what its nested
    // sub-selects use.
    let nl = if compact { " " } else { "\n" };
    // `first("…")` and `around(first, …)`'s first fragment both lead the
    // statement (`/* hint */ SELECT …`, the reference's `rawFirst` position).
    // `first` comes first: it is the dedicated method, and a chain that carries
    // both declares them in that reading order.
    let mut sql = String::new();
    if let Some(first) = &chain.raw_first {
        sql.push_str(first);
        sql.push(' ');
    }
    if let Some(first) = &chain.around_first {
        sql.push_str(first);
        sql.push(' ');
    }
    // T-M21-07: `from(sub-lambda)` replaces the FROM target with the rendered
    // sub-select, aliased by the main table's alias.
    //
    // C-45: `count()` on a chain wrapper is MP's `selectCount`, so the
    // projection is `COUNT(*)` whatever columns the chain named — the table,
    // joins and conditions are untouched.
    if let (Some(sub), Some(alias)) = (&chain.from_sub, chain.main_alias.as_deref()) {
        sql.push_str(&format!(
            "SELECT {} FROM ({sub}) {alias}",
            select_projection(chain, columns, dialect)
        ));
    } else {
        sql.push_str(&match chain.table.as_deref() {
            Some(t) if chain.main_alias.is_some() => format!(
                "SELECT {} FROM {} {}",
                select_projection(chain, columns, dialect),
                quote(t, dialect),
                chain.main_alias.as_deref().unwrap_or("t"),
            ),
            // The SELECT list is `*`: the wrapper does not carry a column list, and
            // the mapper's `<select>` supplies it (`SELECT *` is the neutral case).
            Some(t) => format!(
                "SELECT {} FROM {}",
                if chain.count_only {
                    "COUNT(*)".to_string()
                } else {
                    render_single_table_list(chain, dialect)
                },
                quote(t, dialect)
            ),
            None => format!(
                "SELECT {}",
                if chain.count_only {
                    "COUNT(*)".to_string()
                } else {
                    render_single_table_list(chain, dialect)
                }
            ),
        });
    }
    for (index, join) in chain.joins.iter().enumerate() {
        sql.push_str(nl);
        sql.push_str(&render_join(
            join,
            dialect,
            injection
                .join_conds
                .get(index)
                .and_then(|condition| condition.as_deref()),
        ));
    }
    if let Some(where_sql) = inject::append_where(
        render_where(chain, dialect, compact),
        injection.where_cond.as_deref(),
    ) {
        sql.push_str(nl);
        sql.push_str(&where_sql);
    }
    sql.push_str(&render_clauses(chain, dialect, compact));
    sql
}

/// The SELECT list the statement projects: `COUNT(*)` for a chain that ended in
/// `count()` (C-45), the chain's own columns otherwise.
///
/// MP's `ChainQuery.count()` runs `selectCount`, which counts rows — whatever
/// columns the chain named are dropped, and the rest of the statement is the
/// one the chain already built.
fn select_projection(chain: &WrapperChain, columns: &EntityColumns, dialect: &Dialect) -> String {
    if chain.count_only {
        return "COUNT(*)".to_string();
    }
    render_select_list(chain, columns, dialect)
}

/// The single-table SELECT list: the chain's own columns when it named any,
/// `*` otherwise.
fn render_single_table_list(chain: &WrapperChain, dialect: &Dialect) -> String {
    if chain.select.is_empty() && chain.select_raw.is_empty() {
        return "*".to_string();
    }
    let mut items: Vec<String> = chain
        .select
        .iter()
        .map(|column| render_select_column(column, dialect))
        .collect();
    items.extend(chain.select_raw.iter().cloned());
    items.join(", ")
}

/// The MPJ SELECT list: every `selectAll` table expanded to its columns
/// (minus `selectIgnore`), then the explicit columns and fragments. The
/// reference builds the same list from `selectAllCalls` + `base.selectColumns`
/// + `selectAsColumns`; with nothing named at all it expands the main table.
fn render_select_list(chain: &WrapperChain, columns: &EntityColumns, dialect: &Dialect) -> String {
    let mut items: Vec<String> = Vec::new();
    for table in &chain.select_tables {
        let Some((entity, alias)) = expand_select_table(table, chain, columns) else {
            continue;
        };
        let prefix = chain.select_prefix.as_deref().unwrap_or("");
        for (_, column, _) in &entity.columns {
            if chain.select_ignored.iter().any(|ignored| ignored == column) {
                continue;
            }
            items.push(render_column_name(
                &format!("{alias}.{prefix}{column}"),
                dialect,
            ));
        }
    }
    items.extend(
        chain
            .select
            .iter()
            .map(|column| render_select_column(column, dialect)),
    );
    items.extend(chain.select_raw.iter().cloned());
    if items.is_empty() {
        // No select call at all: MPJ still returns the main table's columns,
        // qualified by its alias.
        let alias = chain.main_alias.as_deref().unwrap_or("t");
        for (_, column, _) in &columns.columns {
            if chain.select_ignored.iter().any(|ignored| ignored == column) {
                continue;
            }
            items.push(render_column_name(&format!("{alias}.{column}"), dialect));
        }
    }
    items.join(", ")
}

/// One `selectAll` entry → the entity and the alias its columns render under.
fn expand_select_table<'a>(
    table: &str,
    chain: &WrapperChain,
    columns: &'a EntityColumns,
) -> Option<(&'a EntityColumns, String)> {
    if table.is_empty() {
        return Some((
            columns,
            chain.main_alias.as_deref().unwrap_or("t").to_string(),
        ));
    }
    let entity = columns.find(table)?;
    let alias = if entity.class_name == columns.class_name {
        chain.main_alias.as_deref().unwrap_or("t").to_string()
    } else {
        chain
            .joins
            .iter()
            .find(|join| join.table == entity.table)
            .map(|join| join.alias.clone())
            .unwrap_or_else(|| columns.alias_of(table))
    };
    Some((entity, alias))
}

fn render_select_column(column: &SelectColumn, dialect: &Dialect) -> String {
    // A raw expression (`selectFunc`'s template result, `selectSub`'s
    // sub-select) is already the complete SQL text: the reference renders it
    // through `rawExpr` verbatim — no alias prefix, no quoting.
    let expr = if column.raw_expr {
        column.column.clone()
    } else {
        let qualified = if column.alias.is_empty() {
            render_column_name(&column.column, dialect)
        } else {
            render_column_name(&format!("{}.{}", column.alias, column.column), dialect)
        };
        match column.function {
            Some(function) => format!("{function}({qualified})"),
            None => qualified,
        }
    };
    match &column.as_name {
        Some(as_name) => format!("{expr} AS {as_name}"),
        None => expr,
    }
}

/// One join clause: `LEFT JOIN <table> <alias> ON <conditions>`, or the raw
/// fragment form passed through verbatim.
///
/// `on_suffix` is the joined entity's logic-delete condition (`alias.deleted =
/// 0`): it extends the ON list, or becomes the ON clause when the join declared
/// none.
fn render_join(join: &Join, dialect: &Dialect, on_suffix: Option<&str>) -> String {
    if let Some(raw) = &join.raw {
        return format!("{} {raw}", join.kind.sql());
    }
    let mut body = if join.on.is_empty() {
        String::new()
    } else {
        render_nodes(&join.on, dialect, false)
    };
    if let Some(suffix) = on_suffix {
        if body.is_empty() {
            body = suffix.to_string();
        } else {
            body.push_str(" AND ");
            body.push_str(suffix);
        }
    }
    let on = if body.is_empty() {
        String::new()
    } else {
        format!(" ON {body}")
    };
    let relation = match &join.sub_select {
        Some(sub) => format!("({sub})"),
        None => quote(&join.table, dialect),
    };
    format!("{} {} {}{}", join.kind.sql(), relation, join.alias, on)
}

/// The plain update wrapper's own statement (C-61):
/// `UPDATE <table> SET … WHERE …`.
///
/// MP's `Update` injection builds exactly this shape from the wrapper's SET
/// list and its conditions, so a `LambdaUpdateWrapper` that carries at least one
/// `set` call names the whole statement. The columns take no table alias — the
/// statement declares none, unlike the join-update — so the `t.` prefix the SET
/// list holds (every `set(col, …)` is qualified with the main alias) is dropped
/// here. `None` when there is no SET entry at all: an UPDATE without SET is not
/// a statement, and the caller falls back to the condition fragment.
fn render_update_plain(
    chain: &WrapperChain,
    dialect: &Dialect,
    compact: bool,
    injection: &inject::Injection,
    main_alias: &str,
) -> Option<String> {
    let nl = if compact { " " } else { "\n" };
    let table = chain.table.as_deref().unwrap_or("");
    let mut sets: Vec<String> = chain
        .sets
        .iter()
        .map(|item| match item {
            SetItem::Assign { column, value } => format!(
                "{} = {}",
                render_column_name(unqualified(column, Some(main_alias)), dialect),
                render_value(value, dialect)
            ),
            // `setIncrBy` / `setDecrBy` / `setUpdateEntity` are rendered against
            // the main alias (`t.age = t.age + 1`), but this statement declares
            // no alias — a raw fragment still carrying `t.` is not valid SQL
            // here. Drop only the statement's own main-alias prefix; a caller's
            // own qualifier (`t1.tel`) stays verbatim, like `Assign` above.
            SetItem::Raw(fragment) => {
                let prefix = format!("{main_alias}.");
                let mut out = String::with_capacity(fragment.len());
                let mut rest = fragment.as_str();
                while let Some(at) = rest.find(&prefix) {
                    // only at an identifier boundary (start, or after a
                    // non-identifier char) so `status.` is never touched
                    let boundary = at == 0
                        || !rest.as_bytes()[at - 1].is_ascii_alphanumeric()
                            && rest.as_bytes()[at - 1] != b'_';
                    out.push_str(&rest[..at]);
                    if boundary {
                        rest = &rest[at + prefix.len()..];
                    } else {
                        out.push_str(&prefix);
                        rest = &rest[at + prefix.len()..];
                    }
                }
                out.push_str(rest);
                out
            }
        })
        .collect();
    // The optimistic lock's assignment trails every `set(…)` call, as in the
    // join-update; `set_suffix` renders it unqualified when the statement
    // declares no alias, which is this one.
    if let Some(fragment) = &injection.set_fragment {
        sets.push(fragment.clone());
    }
    if sets.is_empty() {
        return None;
    }
    let mut sql = format!("UPDATE {} SET {}", quote(table, dialect), sets.join(", "));
    if let Some(where_sql) = inject::append_where(
        render_where(chain, dialect, compact),
        injection.where_cond.as_deref(),
    ) {
        sql.push_str(nl);
        sql.push_str(&where_sql);
    }
    if let Some(tail) = write_limit_tail(chain, dialect) {
        // `UPDATE … LIMIT` exists only where the dialect has a row-limited
        // write (the MySQL family). The parse-time gate cannot know yet whether
        // this chain carries a SET list, so the dialect check is repeated here:
        // an Oracle `FETCH FIRST n ROWS ONLY` is not a valid UPDATE tail.
        if dialect.capabilities.supports_delete_limit {
            sql.push_str(nl);
            sql.push_str(&tail);
        }
    }
    if let Some(last) = &chain.last {
        sql.push_str(nl);
        sql.push_str(last);
    }
    Some(sql)
}

/// `t.name` → `name` when the prefix is the statement's own main alias; anything
/// else (`t1.tel`, a caller-written qualifier) stays verbatim.
fn unqualified<'a>(column: &'a str, main_alias: Option<&str>) -> &'a str {
    match (column.split_once('.'), main_alias) {
        (Some((alias, rest)), Some(main)) if alias == main => rest,
        _ => column,
    }
}

fn render_fragment(
    chain: &WrapperChain,
    dialect: &Dialect,
    compact: bool,
    injection: &inject::Injection,
) -> Option<String> {
    // A plain update wrapper has no SET list of its own: only the WHERE side of
    // the optimistic lock can be appended here (see `docs/LIMITS.md`).
    let where_part = inject::append_where(
        render_where(chain, dialect, compact),
        injection.where_cond.as_deref(),
    )?;
    let mut sql = where_part;
    sql.push_str(&render_clauses(chain, dialect, compact));
    Some(sql)
}

/// The join-update statement: `UPDATE <table> <alias> [JOIN…] SET … WHERE …`.
/// The clause order is the reference's `generateUpdate`: joins before SET,
/// then the WHERE, then `last` verbatim at the end. Only `last` carries over
/// from the tail clauses — GROUP BY/HAVING/ORDER BY are not part of an
/// UPDATE.
fn render_update(
    chain: &WrapperChain,
    dialect: &Dialect,
    compact: bool,
    injection: &inject::Injection,
) -> String {
    let nl = if compact { " " } else { "\n" };
    let alias = chain.main_alias.as_deref().unwrap_or("t");
    let table = chain.table.as_deref().unwrap_or("");
    let mut sql = format!("UPDATE {} {alias}", quote(table, dialect));
    for (index, join) in chain.joins.iter().enumerate() {
        sql.push_str(nl);
        sql.push_str(&render_join(
            join,
            dialect,
            injection
                .join_conds
                .get(index)
                .and_then(|condition| condition.as_deref()),
        ));
    }
    let mut sets: Vec<String> = chain
        .sets
        .iter()
        .map(|item| match item {
            SetItem::Assign { column, value } => format!(
                "{} = {}",
                render_column_name(column, dialect),
                render_value(value, dialect)
            ),
            SetItem::Raw(fragment) => fragment.clone(),
        })
        .collect();
    // The optimistic lock's assignment trails every `set(…)` call, the way the
    // reference appends it after the parsed SET list.
    if let Some(fragment) = &injection.set_fragment {
        sets.push(fragment.clone());
    }
    sql.push_str(&format!("{} SET {}", nl, sets.join(", ")));
    if let Some(where_sql) = inject::append_where(
        render_where(chain, dialect, compact),
        injection.where_cond.as_deref(),
    ) {
        sql.push_str(nl);
        sql.push_str(&where_sql);
    }
    if let Some(tail) = write_limit_tail(chain, dialect) {
        sql.push_str(nl);
        sql.push_str(&tail);
    }
    if let Some(last) = &chain.last {
        sql.push_str(nl);
        sql.push_str(last);
    }
    sql
}

/// The `LIMIT` clause of an `UPDATE` / `DELETE` statement, when the chain
/// carries one.
///
/// Parsing already dropped the limit when the dialect has no such clause
/// (`supports_delete_limit`), so this only renders what survived: the literal
/// through [`Dialect::render_limit`], a runtime count through
/// [`render_limit_placeholder`].
fn write_limit_tail(chain: &WrapperChain, dialect: &Dialect) -> Option<String> {
    match (chain.limit, chain.limit_param.is_some()) {
        (Some(limit), _) => Some(dialect.render_limit(limit, None)),
        (None, true) => Some(render_limit_placeholder(dialect)),
        (None, false) => None,
    }
}

/// The join-delete statement: `DELETE <targets> FROM <table> <alias>
/// [JOIN…] [WHERE …]`, the reference's `generateDelete` multi-table shape.
/// `deleteAll()` expands to the main alias plus every join alias; a class
/// target renders its own default alias (the main entity → the main alias),
/// even when the join declared a different one — the reference does the same,
/// documented as its own behaviour.
fn render_delete(
    chain: &WrapperChain,
    columns: &EntityColumns,
    dialect: &Dialect,
    compact: bool,
    injection: &inject::Injection,
) -> String {
    let nl = if compact { " " } else { "\n" };
    let alias = chain.main_alias.as_deref().unwrap_or("t");
    let mut targets: Vec<String> = Vec::new();
    let push_target = |targets: &mut Vec<String>, name: String| {
        if !targets.iter().any(|existing| existing == &name) {
            targets.push(name);
        }
    };
    for target in &chain.delete_targets {
        match target {
            DeleteTarget::Main => push_target(&mut targets, alias.to_string()),
            DeleteTarget::All => {
                push_target(&mut targets, alias.to_string());
                for join in &chain.joins {
                    push_target(&mut targets, join.alias.clone());
                }
            }
            DeleteTarget::Raw(raw) => push_target(&mut targets, raw.clone()),
            DeleteTarget::Class(class) => {
                let name = if columns
                    .find(class)
                    .is_some_and(|e| e.class_name == columns.class_name)
                {
                    alias.to_string()
                } else {
                    // A joined class is deleted through the alias the statement
                    // actually declares for it (`t1`, `t2`, … or the explicit
                    // one) — naming the class-derived default would delete from
                    // an alias no join in the statement carries (C-47).
                    columns
                        .find(class)
                        .and_then(|entity| {
                            chain
                                .joins
                                .iter()
                                .find(|join| join.table == entity.table)
                                .map(|join| join.alias.clone())
                        })
                        .unwrap_or_else(|| columns.alias_of(class))
                };
                push_target(&mut targets, name);
            }
        }
    }
    if targets.is_empty() {
        targets.push(alias.to_string());
    }
    let table = chain.table.as_deref().unwrap_or("");
    let mut sql = format!(
        "DELETE {} FROM {} {alias}",
        targets.join(", "),
        quote(table, dialect)
    );
    for (index, join) in chain.joins.iter().enumerate() {
        sql.push_str(nl);
        sql.push_str(&render_join(
            join,
            dialect,
            injection
                .join_conds
                .get(index)
                .and_then(|condition| condition.as_deref()),
        ));
    }
    if let Some(where_sql) = inject::append_where(
        render_where(chain, dialect, compact),
        injection.where_cond.as_deref(),
    ) {
        sql.push_str(nl);
        sql.push_str(&where_sql);
    }
    if let Some(tail) = write_limit_tail(chain, dialect) {
        sql.push_str(nl);
        sql.push_str(&tail);
    }
    if let Some(last) = &chain.last {
        sql.push_str(nl);
        sql.push_str(last);
    }
    sql
}

/// GROUP BY / HAVING / ORDER BY / LIMIT / LAST (the WHERE clause belongs to
/// the caller); the clause order is the standard SQL one. Multi-line mode
/// starts each clause on its own line, compact mode joins with spaces.
fn render_clauses(chain: &WrapperChain, dialect: &Dialect, compact: bool) -> String {
    let nl = if compact { " " } else { "\n" };
    let mut out = String::new();
    if !chain.group_by.is_empty() {
        let items: Vec<String> = chain
            .group_by
            .iter()
            .map(|column| render_column_name(column, dialect))
            .collect();
        out.push_str(&format!("{nl}GROUP BY "));
        out.push_str(&items.join(", "));
    }
    if let Some(having) = &chain.having {
        out.push_str(&format!("{nl}HAVING "));
        out.push_str(having);
    }
    if !chain.order_by.is_empty() {
        let items: Vec<String> = chain
            .order_by
            .iter()
            .map(|o| {
                format!(
                    "{} {}",
                    render_column_name(&o.column, dialect),
                    if o.desc { "DESC" } else { "ASC" }
                )
            })
            .collect();
        out.push_str(&format!("{nl}ORDER BY "));
        out.push_str(&items.join(", "));
    }
    // `around(…, last)`'s last fragment renders between ORDER BY and LIMIT —
    // MP's LAST segment position, which the reference's `rawAround` matches
    // (T-M21-09).
    if let Some(around) = &chain.around_last {
        out.push_str(nl);
        out.push_str(around);
    }
    if let Some(limit) = chain.limit {
        out.push_str(nl);
        out.push_str(&dialect.render_limit(limit, None));
    } else if chain.limit_param.is_some() {
        out.push_str(nl);
        out.push_str(&render_limit_placeholder(dialect));
    }
    // `union` / `unionAll` render after every other clause, the reference's
    // `SqlGenerator` order (LIMIT → UNION → comment).
    for union in &chain.unions {
        out.push_str(nl);
        out.push_str(union_keyword(union.all));
        out.push_str(&format!(" ({})", union.sql));
    }
    if let Some(last) = &chain.last {
        out.push_str(nl);
        out.push_str(last);
    }
    out
}

fn union_keyword(all: bool) -> &'static str {
    if all { "UNION ALL" } else { "UNION" }
}

/// The dialect's row-limit clause with the row count left as a `?`, for
/// `limit(<runtime expression>)`.
///
/// It goes through [`Dialect::render_limit`] with a sentinel count, so the
/// clause keeps the dialect's own shape (`LIMIT ?` / `FETCH FIRST ? ROWS
/// ONLY` / `OFFSET 0 ROWS FETCH NEXT ? ROWS ONLY`) without a second copy of the
/// pagination table living in this module.
///
/// The dialect-capability decision for parameterised row limits belongs to
/// `src/core/dialect`: 待合并 L4 的 `append_row_limit` / `supports_update_limit`.
/// This helper is the interim shape — it renders through the dialect's own
/// literal clause and swaps the sentinel for `?` — and L4's `append_row_limit`
/// replaces it wholesale (both the tail rendering and the capability bits) once
/// that lands in this branch. It is deliberately not reimplemented here.
fn render_limit_placeholder(dialect: &Dialect) -> String {
    const SENTINEL: u64 = u64::MAX;
    dialect
        .render_limit(SENTINEL, None)
        .replace(&SENTINEL.to_string(), "?")
}

fn render_where(chain: &WrapperChain, dialect: &Dialect, compact: bool) -> Option<String> {
    if chain.conditions.is_empty() {
        return None;
    }
    // Multi-line mode indents the top-level conditions under WHERE (the
    // reference's `renderConditionList(indent = !compact)`); groups and ON
    // lists always render inline.
    let body = render_nodes(&chain.conditions, dialect, !compact);
    if body.is_empty() {
        None
    } else {
        Some(format!("WHERE {body}"))
    }
}

/// One condition tree level. `indent` (true at the top level of a WHERE in
/// multi-line mode) puts every following condition on its own line with four
/// leading spaces before the connector; groups render their body inline and
/// recurse with `indent = false`.
fn render_nodes(nodes: &[CondNode], dialect: &Dialect, indent: bool) -> String {
    let mut parts = Vec::new();
    let mut first = true;
    for node in nodes {
        let (connector, body) = match node {
            CondNode::Leaf(c) => (c.connector, render_leaf(c, dialect)),
            CondNode::Group {
                connector,
                inner,
                negated,
            } => (*connector, render_group_body(inner, *negated, dialect)),
        };
        if body.is_empty() {
            continue;
        }
        if first {
            parts.push(body);
            first = false;
        } else if indent {
            parts.push(format!("\n    {} {}", connector_sql(connector), body));
        } else {
            parts.push(format!("{} {}", connector_sql(connector), body));
        }
    }
    parts.join(if indent { "" } else { " " })
}

fn connector_sql(c: Connector) -> &'static str {
    match c {
        Connector::And => "AND",
        Connector::Or => "OR",
    }
}

fn render_leaf(c: &Condition, dialect: &Dialect) -> String {
    // A ready-made fragment: the text is already quoted/qualified by its
    // parser and its `?`s carry their sources in `values`.
    if c.op == Op::Raw {
        return c.column.clone();
    }
    if matches!(c.op, Op::Exists | Op::NotExists) {
        let keyword = if c.op == Op::Exists {
            "EXISTS"
        } else {
            "NOT EXISTS"
        };
        let Some(Value::SubQuery(sql, _)) = c.values.first() else {
            return String::new();
        };
        return format!("{keyword} ({sql})");
    }
    let col = render_column_name(&c.column, dialect);
    match c.op {
        Op::IsNull => format!("{col} IS NULL"),
        Op::IsNotNull => format!("{col} IS NOT NULL"),
        Op::Between | Op::NotBetween => {
            let kw = super::negate::between_keyword(c.op);
            let a = c.values.first().map(|v| render_value(v, dialect));
            let b = c.values.get(1).map(|v| render_value(v, dialect));
            match (a, b) {
                (Some(a), Some(b)) => format!("{col} {kw} {a} AND {b}"),
                (Some(a), None) => format!("{col} {kw} {a} AND ?"),
                _ => format!("{col} {kw} ? AND ?"),
            }
        }
        Op::In | Op::NotIn => {
            let kw = if c.op == Op::In { "IN" } else { "NOT IN" };
            let list = if c.values.is_empty() {
                "NULL".to_string() // an empty IN matches nothing
            } else {
                c.values
                    .iter()
                    .map(|v| render_value(v, dialect))
                    .collect::<Vec<_>>()
                    .join(", ")
            };
            format!("{col} {kw} ({list})")
        }
        Op::Like
        | Op::LikeLeft
        | Op::LikeRight
        | Op::NotLike
        | Op::NotLikeLeft
        | Op::NotLikeRight => {
            let raw = c
                .values
                .first()
                .map(value_pattern_text)
                .unwrap_or_else(|| "?".to_string());
            let pattern = super::negate::like_pattern(c.op, &raw);
            let quoted = if raw == "?" {
                "?".to_string()
            } else {
                format!("'{}'", escape_sql(&pattern))
            };
            format!("{col} {} {quoted}", super::negate::like_keyword(c.op))
        }
        _ => {
            let op = match c.op {
                Op::Eq => "=",
                Op::Ne => "<>",
                Op::Gt => ">",
                Op::Ge => ">=",
                Op::Lt => "<",
                Op::Le => "<=",
                _ => "=",
            };
            let value = c
                .values
                .first()
                .map(|v| render_value(v, dialect))
                .unwrap_or_else(|| "?".to_string());
            format!("{col} {op} {value}")
        }
    }
}

/// The textual core of a LIKE value (no wildcards yet).
fn value_pattern_text(v: &Value) -> String {
    match v {
        Value::Str(s) => s.clone(),
        Value::Num(n) => n.clone(),
        Value::Bool(b) => b.to_string(),
        Value::Null => "NULL".to_string(),
        Value::Param(_) => "?".to_string(),
        // A column never appears as a LIKE pattern; keep the match total.
        Value::Column(_) => String::new(),
        // Neither does a sub-select.
        Value::SubQuery(..) => String::new(),
    }
}

pub(super) fn render_value(v: &Value, dialect: &Dialect) -> String {
    match v {
        Value::Column(name) => render_column_name(name, dialect),
        Value::SubQuery(sql, _) => sql.clone(),
        Value::Str(s) => format!("'{}'", escape_sql(s)),
        Value::Num(n) => n.clone(),
        Value::Bool(b) => {
            if dialect.capabilities.supports_boolean_literal {
                if *b {
                    "TRUE".to_string()
                } else {
                    "FALSE".to_string()
                }
            } else if *b {
                "1".to_string()
            } else {
                "0".to_string()
            }
        }
        Value::Null => "NULL".to_string(),
        Value::Param(_) => "?".to_string(),
    }
}

fn escape_sql(s: &str) -> String {
    s.replace('\'', "''")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::dialect;

    /// Collapses the multi-line layout to one line: most assertions pin the
    /// statement's content and order, not its formatting (one dedicated test
    /// pins the newlines themselves).
    fn one_line(sql: &str) -> String {
        sql.split_whitespace().collect::<Vec<_>>().join(" ")
    }

    fn cols() -> EntityColumns {
        EntityColumns::new("User", "sys_user")
            .with_column("id", "id", "bigint")
            .with_column("name", "name", "varchar")
            .with_column("status", "status", "varchar")
            .with_column("age", "age", "int")
            .with_column("createdAt", "created_at", "timestamp")
    }

    /// The parameter-hint cases work on string columns only, so every value is
    /// a value the operator accepts and the wildcard side is the only thing
    /// under test.
    fn hint_cols() -> EntityColumns {
        EntityColumns::new("User", "sys_user")
            .with_column("id", "id", "varchar")
            .with_column("username", "username", "varchar")
            .with_column("email", "email", "varchar")
            .with_column("password", "password", "varchar")
            .with_column("remark", "remark", "varchar")
    }

    fn mysql() -> &'static Dialect {
        dialect::by_name("MySQL").expect("MySQL dialect")
    }
    fn pg() -> &'static Dialect {
        dialect::by_name("PostgreSQL").expect("PostgreSQL dialect")
    }
    fn oracle() -> &'static Dialect {
        dialect::by_name("Oracle").expect("Oracle dialect")
    }

    fn exact_sql(src: &str, dialect: &Dialect) -> String {
        let out = render(src, &cols(), dialect);
        assert_eq!(
            out.confidence,
            Confidence::Exact,
            "src={src}\nkeys={:?}\nnotes={:?}",
            out.message_keys,
            out.notes
        );
        one_line(out.sql.expect("an exact result carries SQL").as_str())
    }

    /// The 30-case corpus: every entry must be `exact`, ≥90% is the T5-4 bar
    /// (this corpus is 100% exact; the partial/unresolved cases live below).
    #[test]
    fn corpus_of_thirty_exact_wrapper_renders() {
        let cases: &[(&str, &str)] = &[
            (
                r#"new LambdaQueryWrapper<User>().eq(User::getStatus, "A")"#,
                "SELECT * FROM sys_user WHERE status = 'A'",
            ),
            (
                "new LambdaQueryWrapper<User>().eq(User::getAge, 18)",
                "SELECT * FROM sys_user WHERE age = 18",
            ),
            (
                r#"new LambdaQueryWrapper<User>().ne(User::getStatus, "A")"#,
                "SELECT * FROM sys_user WHERE status <> 'A'",
            ),
            (
                "new LambdaQueryWrapper<User>().gt(User::getAge, 18)",
                "SELECT * FROM sys_user WHERE age > 18",
            ),
            (
                "new LambdaQueryWrapper<User>().ge(User::getAge, 18)",
                "SELECT * FROM sys_user WHERE age >= 18",
            ),
            (
                "new LambdaQueryWrapper<User>().lt(User::getAge, 18)",
                "SELECT * FROM sys_user WHERE age < 18",
            ),
            (
                "new LambdaQueryWrapper<User>().le(User::getAge, 18)",
                "SELECT * FROM sys_user WHERE age <= 18",
            ),
            (
                r#"new LambdaQueryWrapper<User>().like(User::getName, "ab")"#,
                "SELECT * FROM sys_user WHERE name LIKE '%ab%'",
            ),
            (
                r#"new LambdaQueryWrapper<User>().likeLeft(User::getName, "ab")"#,
                "SELECT * FROM sys_user WHERE name LIKE '%ab'",
            ),
            (
                r#"new LambdaQueryWrapper<User>().likeRight(User::getName, "ab")"#,
                "SELECT * FROM sys_user WHERE name LIKE 'ab%'",
            ),
            (
                r#"new LambdaQueryWrapper<User>().notLike(User::getName, "A")"#,
                "SELECT * FROM sys_user WHERE name NOT LIKE '%A%'",
            ),
            (
                r#"new LambdaQueryWrapper<User>().notLikeLeft(User::getName, "A")"#,
                "SELECT * FROM sys_user WHERE name NOT LIKE '%A'",
            ),
            (
                r#"new LambdaQueryWrapper<User>().notLikeRight(User::getName, "A")"#,
                "SELECT * FROM sys_user WHERE name NOT LIKE 'A%'",
            ),
            (
                r#"new LambdaQueryWrapper<User>().in(User::getStatus, "A", "B")"#,
                "SELECT * FROM sys_user WHERE status IN ('A', 'B')",
            ),
            (
                r#"new LambdaQueryWrapper<User>().notIn(User::getStatus, "A")"#,
                "SELECT * FROM sys_user WHERE status NOT IN ('A')",
            ),
            (
                "new LambdaQueryWrapper<User>().isNull(User::getName)",
                "SELECT * FROM sys_user WHERE name IS NULL",
            ),
            (
                "new LambdaQueryWrapper<User>().isNotNull(User::getName)",
                "SELECT * FROM sys_user WHERE name IS NOT NULL",
            ),
            (
                "new LambdaQueryWrapper<User>().between(User::getAge, 18, 30)",
                "SELECT * FROM sys_user WHERE age BETWEEN 18 AND 30",
            ),
            (
                "new LambdaQueryWrapper<User>().notBetween(User::getAge, 18, 30)",
                "SELECT * FROM sys_user WHERE age NOT BETWEEN 18 AND 30",
            ),
            (
                "new LambdaQueryWrapper<User>().orderByAsc(User::getAge)",
                "SELECT * FROM sys_user ORDER BY age ASC",
            ),
            (
                "new LambdaQueryWrapper<User>().orderByDesc(User::getCreatedAt)",
                "SELECT * FROM sys_user ORDER BY created_at DESC",
            ),
            (
                "new LambdaQueryWrapper<User>().limit(10)",
                "SELECT * FROM sys_user LIMIT 10",
            ),
            (
                r#"new LambdaQueryWrapper<User>().last("FOR UPDATE")"#,
                "SELECT * FROM sys_user FOR UPDATE",
            ),
            (
                r#"new LambdaQueryWrapper<User>().eq(User::getStatus, "A").gt(User::getAge, 18)"#,
                "SELECT * FROM sys_user WHERE status = 'A' AND age > 18",
            ),
            (
                r#"new LambdaQueryWrapper<User>().eq(User::getStatus, "A").or().eq(User::getStatus, "B")"#,
                "SELECT * FROM sys_user WHERE status = 'A' OR status = 'B'",
            ),
            (
                "new LambdaQueryWrapper<User>().and(w -> w.eq(User::getAge, 18).or().eq(User::getAge, 30))",
                "SELECT * FROM sys_user WHERE (age = 18 OR age = 30)",
            ),
            (
                r#"new QueryWrapper<User>().eq("status", "A")"#,
                "SELECT * FROM sys_user WHERE status = 'A'",
            ),
            (
                r#"new LambdaQueryWrapper<User>().eq(true, User::getStatus, "A")"#,
                "SELECT * FROM sys_user WHERE status = 'A'",
            ),
            (
                r#"new LambdaQueryWrapper<User>().eq(false, User::getStatus, "A")"#,
                "SELECT * FROM sys_user",
            ),
            (
                "new LambdaQueryWrapper<User>().eq(User::getStatus, true)",
                "SELECT * FROM sys_user WHERE status = TRUE",
            ),
            (
                r#"new LambdaQueryWrapper<User>().like(User::getName, "a'b")"#,
                "SELECT * FROM sys_user WHERE name LIKE '%a''b%'",
            ),
            (
                "new LambdaQueryWrapper<User>().orderByAsc(User::getAge).orderByDesc(User::getCreatedAt)",
                "SELECT * FROM sys_user ORDER BY age ASC, created_at DESC",
            ),
            (
                r#"new LambdaQueryWrapper<User>().limit(3).last("FOR UPDATE")"#,
                "SELECT * FROM sys_user LIMIT 3 FOR UPDATE",
            ),
            (
                "new LambdaQueryWrapper<User>().eq(User::getStatus, 1L)",
                "SELECT * FROM sys_user WHERE status = 1",
            ),
            ("new LambdaQueryWrapper<User>()", "SELECT * FROM sys_user"),
        ];

        assert!(cases.len() >= 30, "corpus must have at least 30 entries");
        let mut exact = 0;
        for (src, expected) in cases {
            let out = render(src, &cols(), mysql());
            assert_eq!(out.confidence, Confidence::Exact, "src={src}\n{out:?}");
            assert_eq!(
                out.sql.as_deref().map(one_line).as_deref(),
                Some(*expected),
                "src={src}\n{out:?}"
            );
            exact += 1;
        }
        assert!(
            exact * 100 / cases.len() >= 90,
            "exact rate {exact}/{} below 90%",
            cases.len()
        );
    }

    #[test]
    fn postgres_and_oracle_pagination_use_the_dialect() {
        assert_eq!(
            exact_sql("new LambdaQueryWrapper<User>().limit(5)", pg()),
            "SELECT * FROM sys_user LIMIT 5"
        );
        assert_eq!(
            exact_sql("new LambdaQueryWrapper<User>().limit(5)", oracle()),
            "SELECT * FROM sys_user FETCH FIRST 5 ROWS ONLY"
        );
    }

    #[test]
    fn oracle_has_no_boolean_literal_so_true_renders_as_one() {
        assert_eq!(
            exact_sql(
                "new LambdaQueryWrapper<User>().eq(User::getStatus, true)",
                oracle()
            ),
            "SELECT * FROM sys_user WHERE status = 1"
        );
    }

    #[test]
    fn update_wrapper_renders_only_a_partial_condition_fragment() {
        let out = render(
            r#"new LambdaUpdateWrapper<User>().eq(User::getStatus, "A")"#,
            &cols(),
            mysql(),
        );
        assert_eq!(out.confidence, Confidence::Partial);
        assert_eq!(
            out.sql.as_deref().map(one_line).as_deref(),
            Some("WHERE status = 'A'")
        );
        assert_eq!(out.chain.kind, WrapperKind::Update);
        assert!(
            out.message_keys
                .contains(&"wrapper.update_fragment_only".to_string())
        );
    }

    /// C-61: a `set` family makes the plain update wrapper a whole statement.
    /// Without one the wrapper stays a condition fragment (the test above).
    #[test]
    fn an_update_wrapper_with_set_calls_renders_the_whole_statement() {
        let out = render(
            r#"new LambdaUpdateWrapper<User>().set(User::getName, "x").eq(User::getId, 1)"#,
            &cols(),
            mysql(),
        );
        assert_eq!(out.confidence, Confidence::Exact, "{out:?}");
        assert_eq!(
            out.sql.as_deref().map(one_line).as_deref(),
            Some("UPDATE sys_user SET name = 'x' WHERE id = 1")
        );
        assert!(
            !out.message_keys
                .contains(&"wrapper.update_fragment_only".to_string()),
            "the statement is complete: {:?}",
            out.message_keys
        );

        // A runtime value in the SET list renders as `?` and its parameter comes
        // first, the way the statement orders it.
        let out = render(
            "new LambdaUpdateWrapper<User>().set(User::getName, nameVar).eq(User::getId, 1)",
            &cols(),
            mysql(),
        );
        assert_eq!(
            out.sql.as_deref().map(one_line).as_deref(),
            Some("UPDATE sys_user SET name = ? WHERE id = 1")
        );
        assert_eq!(out.params, vec!["nameVar"], "{out:?}");

        // `setSql` carries its own fragment; the columns around it stay
        // unqualified — the statement declares no alias.
        let out = render(
            r#"new LambdaUpdateWrapper<User>().setSql("age = age + 1").set(User::getStatus, "B").eq(User::getId, 1)"#,
            &cols(),
            mysql(),
        );
        assert_eq!(
            out.sql.as_deref().map(one_line).as_deref(),
            Some("UPDATE sys_user SET age = age + 1, status = 'B' WHERE id = 1"),
            "{out:?}"
        );

        // `setIncrBy` / `setDecrBy` are rendered against the main alias, but
        // this statement declares none: the `t.` prefix must be dropped with
        // the rest of the SET list's qualification (`t.age = t.age + 1` would
        // be invalid SQL here). A qualifier the caller wrote itself (`u.x`)
        // is kept verbatim.
        let out = render(
            r#"new LambdaUpdateWrapper<User>().setIncrBy(User::getAge, 1).setDecrBy(true, User::getId, 1).eq(User::getStatus, "A")"#,
            &cols(),
            mysql(),
        );
        assert_eq!(
            out.sql.as_deref().map(one_line).as_deref(),
            Some("UPDATE sys_user SET age = age + 1, id = id - 1 WHERE status = 'A'"),
            "{out:?}"
        );

        // `limit` / `last` trail the statement, as they do on the join-update.
        let out = render(
            r#"new LambdaUpdateWrapper<User>().set(User::getStatus, "B").eq(User::getId, 1).last("LIMIT 1")"#,
            &cols(),
            mysql(),
        );
        assert_eq!(
            out.sql.as_deref().map(one_line).as_deref(),
            Some("UPDATE sys_user SET status = 'B' WHERE id = 1 LIMIT 1"),
            "{out:?}"
        );
    }

    /// C-45: a chain wrapper's consumption methods. `count()` is MP's
    /// `selectCount` — the projection becomes `COUNT(*)` and the rest of the
    /// statement is the one the chain built. `list()` / `one()` change the
    /// result type, not the SQL, and were reported as unsupported methods
    /// before this — a defect on the most common MyBatis-Plus shape there is.
    #[test]
    fn a_chain_ending_in_count_selects_count_star() {
        let out = render(
            r#"service.lambdaQuery().eq(User::getStatus, "A").count()"#,
            &cols(),
            mysql(),
        );
        assert_eq!(out.confidence, Confidence::Exact, "{out:?}");
        assert_eq!(
            out.sql.as_deref().map(one_line).as_deref(),
            Some("SELECT COUNT(*) FROM sys_user WHERE status = 'A'")
        );
        assert!(
            !out.message_keys
                .contains(&"wrapper.unsupported_method".to_string()),
            "{:?}",
            out.message_keys
        );

        // The columns a chain named are dropped: `selectCount` counts rows.
        let out = render(
            "new MPJLambdaWrapper<User>().selectAll(User.class).eq(User::getStatus, \"A\").count()",
            &cols(),
            mysql(),
        );
        assert_eq!(
            out.sql.as_deref().map(one_line).as_deref(),
            Some("SELECT COUNT(*) FROM sys_user t WHERE t.status = 'A'"),
            "{out:?}"
        );

        // `count()` takes no argument in MP's `ChainQuery`; a chain method that
        // merely starts with the name is not the consumption point.
        let out = render(
            "new LambdaQueryWrapper<User>().eq(User::getStatus, \"A\").countAll()",
            &cols(),
            mysql(),
        );
        assert!(
            out.message_keys
                .contains(&"wrapper.unsupported_method".to_string()),
            "{:?}",
            out.message_keys
        );
    }

    #[test]
    fn the_chain_terminals_that_only_consume_are_not_unsupported_methods() {
        for src in [
            r#"service.lambdaQuery().eq(User::getStatus, "A").list()"#,
            r#"service.lambdaQuery().eq(User::getStatus, "A").one()"#,
            r#"service.lambdaQuery().eq(User::getStatus, "A").listObjs()"#,
        ] {
            let out = render(src, &cols(), mysql());
            assert_eq!(out.confidence, Confidence::Exact, "src={src}\n{out:?}");
            assert_eq!(
                out.sql.as_deref().map(one_line).as_deref(),
                Some("SELECT * FROM sys_user WHERE status = 'A'"),
                "src={src}"
            );
        }
    }

    #[test]
    fn a_receiver_mismatch_degrades_to_partial_but_still_resolves_the_column() {
        let out = render(
            r#"new LambdaQueryWrapper<User>().eq(Other::getStatus, "A")"#,
            &cols(),
            mysql(),
        );
        assert_eq!(out.confidence, Confidence::Partial);
        assert_eq!(
            out.sql.as_deref().map(one_line).as_deref(),
            Some("SELECT * FROM sys_user WHERE status = 'A'")
        );
        assert!(
            out.message_keys
                .contains(&"wrapper.receiver_mismatch".to_string())
        );
    }

    #[test]
    fn an_unsupported_method_degrades_to_partial_and_is_recorded() {
        // `apply` used to land here; it now renders its fragment (the `apply`
        // tests below pin that), so this uses a method still unrendered.
        let out = render(
            r#"new LambdaQueryWrapper<User>().selectObscure("x")"#,
            &cols(),
            mysql(),
        );
        assert_eq!(out.confidence, Confidence::Partial);
        assert_eq!(
            out.sql.as_deref().map(one_line).as_deref(),
            Some("SELECT * FROM sys_user")
        );
        assert!(
            out.message_keys
                .contains(&"wrapper.unsupported_method".to_string())
        );
        assert!(out.chain.unsupported.contains(&"selectObscure".to_string()));
    }

    // MPJ: joins, select lists and sub-queries (demo-repo parity) --------

    /// The demo repo's `mybatis-plus-join-demo` entities, reduced to the fields
    /// the parity chains below reference. Table names are the `@TableName`
    /// values the demo declares (`car_device_info` is the main table of the
    /// chain this work started from).
    fn device_cols() -> EntityColumns {
        let device = EntityColumns::new("DeviceInfoEntity", "car_device_info")
            .with_column("id", "id", "int")
            .with_column("stationId", "station_id", "int")
            .with_column("deviceName", "device_name", "varchar");
        let station = EntityColumns::new("StationInfoEntity", "station_info")
            .with_column("stationId", "station_id", "int")
            .with_column("stationName", "station_name", "varchar")
            .with_column("merchantId", "merchant_id", "int");
        let driver = EntityColumns::new("DriverInfoEntity", "driver_info")
            .with_column("carId", "car_id", "int");
        device.with_related(station).with_related(driver)
    }

    /// The A47 parity fixture from the reference's own converter test:
    /// `UserDO` + `AddressDO` + `AreaDO`, with the ON side of the second join
    /// belonging to the *first joined* table.
    fn user_cols() -> EntityColumns {
        let user = EntityColumns::new("UserDO", "user")
            .with_column("id", "id", "bigint")
            .with_column("name", "name", "varchar")
            .with_column("sex", "sex", "int")
            .with_column("age", "age", "int")
            .with_column("headImg", "head_img", "varchar")
            .with_primary_key("id");
        let address = EntityColumns::new("AddressDO", "user_address")
            .with_column("id", "id", "bigint")
            .with_column("userId", "user_id", "bigint")
            .with_column("areaId", "area_id", "bigint")
            .with_column("tel", "tel", "varchar")
            .with_column("status", "status", "int");
        let area = EntityColumns::new("AreaDO", "area")
            .with_column("id", "id", "bigint")
            .with_column("province", "province", "varchar")
            .with_column("city", "city", "varchar");
        let station = EntityColumns::new("StationInfoEntity", "station_info").with_column(
            "stationName",
            "station_name",
            "varchar",
        );
        let device = EntityColumns::new("DeviceInfoEntity", "car_device_info").with_column(
            "deviceName",
            "device_name",
            "varchar",
        );
        user.with_related(address)
            .with_related(area)
            .with_related(station)
            .with_related(device)
    }

    #[test]
    fn the_reported_mpj_chain_renders_its_joins_and_its_columns() {
        // The chain from the defect report: `selectAll` + two `leftJoin` + `eq`.
        // Each join names its own table, the conditions qualify by the main
        // alias `t`, and the SELECT expands the named entity's columns.
        let out = render(
            r#"JoinWrappers.lambda(DeviceInfoEntity.class)
                .selectAll(DeviceInfoEntity.class)
                .leftJoin(StationInfoEntity.class, StationInfoEntity::getStationId, DeviceInfoEntity::getStationId)
                .leftJoin(DriverInfoEntity.class, DriverInfoEntity::getCarId, DeviceInfoEntity::getId)
                .eq(DeviceInfoEntity::getId, 1)"#,
            &device_cols(),
            mysql(),
        );
        assert_eq!(out.confidence, Confidence::Exact, "{out:?}");
        let sql = out.sql.as_deref().expect("exact renders SQL");
        assert_eq!(
            one_line(sql),
            "SELECT t.id, t.station_id, t.device_name \
             FROM car_device_info t \
             LEFT JOIN station_info t1 ON t1.station_id = t.station_id \
             LEFT JOIN driver_info t2 ON t2.car_id = t.id \
             WHERE t.id = 1"
        );
    }

    #[test]
    fn on_sides_qualify_by_their_own_entity_a47() {
        // The reference fixed this as A47: the ON side of the second join
        // belongs to the first joined table, not to the main one. Ported from
        // `MpjJoinOnAliasConverterTest`.
        let out = render(
            r#"JoinWrappers.lambda(UserDO.class)
                .selectAll(UserDO.class)
                .leftJoin(AddressDO.class, AddressDO::getUserId, UserDO::getId)
                .rightJoin(AreaDO.class, AreaDO::getId, AddressDO::getAreaId)"#,
            &user_cols(),
            mysql(),
        );
        let sql = out.sql.expect("the chain renders");
        assert!(
            sql.contains("ON t2.id = t1.area_id"),
            "right side follows its own entity: {sql}"
        );
        assert!(
            sql.contains("ON t1.user_id = t.id"),
            "the main side keeps the main alias: {sql}"
        );
        assert!(!sql.contains("t.area_id"), "A47 regression: {sql}");
    }

    #[test]
    fn join_alias_and_right_alias_forms_follow_the_reference() {
        // Four-argument alias (`leftJoin(C, "st", left, right)`) and the
        // five-argument right-alias form from the demo's `joinRightAlias`.
        let out = render(
            r#"JoinWrappers.lambda(DeviceInfoEntity.class)
                .selectAll(DeviceInfoEntity.class)
                .leftJoin(StationInfoEntity.class, "st",
                    StationInfoEntity::getStationId, "t", DeviceInfoEntity::getId)
                .eq(DeviceInfoEntity::getId, 1)"#,
            &device_cols(),
            mysql(),
        );
        let sql = out.sql.expect("the chain renders");
        assert!(
            sql.contains("LEFT JOIN station_info st ON st.station_id = t.id"),
            "{sql}"
        );
    }

    #[test]
    fn lambda_on_and_ext_conditions_join_the_on_group() {
        // Demo `onLambdaApply`: lambda ON plus the three-argument `ext` form.
        let out = render(
            r#"JoinWrappers.lambda(UserDO.class)
                .selectAll(UserDO.class)
                .leftJoin(AddressDO.class, on -> on
                    .eq(AddressDO::getUserId, UserDO::getId)
                    .eq(AddressDO::getStatus, 1))
                .leftJoin(AreaDO.class, AreaDO::getId, AddressDO::getAreaId,
                    ext -> ext.eq(AreaDO::getProvince, "浙江省"))
                .eq(UserDO::getSex, 0)"#,
            &user_cols(),
            mysql(),
        );
        let sql = out.sql.expect("the chain renders");
        assert!(
            sql.contains("LEFT JOIN user_address t1 ON t1.user_id = t.id AND t1.status = 1"),
            "{sql}"
        );
        assert!(
            sql.contains("LEFT JOIN area t2 ON t2.id = t1.area_id AND t2.province = '浙江省'"),
            "{sql}"
        );
    }

    /// The reference's own `selectSub` parity fixture
    /// (`SqlPreviewServiceOfficialApiTest.testOfficialApiUnionAndSelectSub`):
    /// `OrderEntity` + `RefundEntity`, with a correlated sub-select condition.
    fn order_cols() -> EntityColumns {
        let order = EntityColumns::new("OrderEntity", "order_entity")
            .with_column("id", "id", "bigint")
            .with_column("refundAmount", "refund_amount", "varchar");
        let refund = EntityColumns::new("RefundEntity", "refund_entity")
            .with_column("id", "id", "bigint")
            .with_column("orderId", "order_id", "bigint")
            .with_column("amount", "amount", "varchar");
        order.with_related(refund)
    }

    #[test]
    fn select_func_template_form_renders_the_bound_expression() {
        // Demo `aggregateExt`: the template's `%s` takes the main-alias prefix,
        // the alias argument renders `AS name_len`, exactly the reference's
        // `parseSelectFunc`.
        let out = render(
            r#"JoinWrappers.lambda(UserDO.class)
                .select(UserDO::getSex)
                .selectFunc("CHAR_LENGTH(%s)", c -> c.accept(UserDO::getSex), "name_len")
                .selectFunc("IFNULL(%s, 0)", c -> c.accept(UserDO::getSex), "age_or_sex")
                .leftJoin(AddressDO.class, AddressDO::getUserId, UserDO::getId)
                .groupBy(UserDO::getSex)"#,
            &user_cols(),
            mysql(),
        );
        assert_eq!(out.confidence, Confidence::Exact, "{out:?}");
        let sql = out.sql.expect("the chain renders");
        assert!(
            sql.contains(
                "SELECT t.sex, CHAR_LENGTH(t.sex) AS name_len, IFNULL(t.sex, 0) AS age_or_sex FROM",
            ),
            "{sql}"
        );
    }

    #[test]
    fn select_func_enum_form_maps_the_built_ins() {
        // Demo `distinctAndFunc`: `DefaultFuncEnum.COUNT` / `MAX` map to their SQL
        // functions over the main-alias column.
        let out = render(
            r#"JoinWrappers.lambda(UserDO.class)
                .distinct()
                .select(UserDO::getSex)
                .selectFunc(DefaultFuncEnum.COUNT, UserDO::getId, "cnt")
                .selectFunc(DefaultFuncEnum.MAX, UserDO::getAge, "maxAge")"#,
            &user_cols(),
            mysql(),
        );
        assert_eq!(out.confidence, Confidence::Exact, "{out:?}");
        let sql = out.sql.expect("the chain renders");
        assert!(sql.contains("COUNT(t.id) AS cnt"), "{sql}");
        assert!(sql.contains("MAX(t.age) AS maxAge"), "{sql}");
    }

    #[test]
    fn select_func_len_maps_to_length_and_plain_chains_render_bare_columns() {
        // Reference `QueryWrapperParserSelectTest`: `LEN` → `LENGTH`; a plain
        // (non-MPJ) chain has no alias context, so the column renders bare.
        let out = render(
            r#"new LambdaQueryWrapper<User>()
                .selectFunc(DefaultFuncEnum.LEN, f -> f.accept(User::getName), "nameLen")"#,
            &cols(),
            mysql(),
        );
        assert_eq!(out.confidence, Confidence::Exact, "{out:?}");
        assert_eq!(
            out.sql.as_deref().map(one_line).as_deref(),
            Some("SELECT LENGTH(name) AS nameLen FROM sys_user")
        );
    }

    #[test]
    fn select_func_with_a_runtime_bound_value_refuses_the_render() {
        // A runtime `{i}` value would splice a `?` into the SELECT list's
        // parameter order — the same boundary the sub-select renderer honors.
        let out = render(
            r#"JoinWrappers.lambda(UserDO.class)
                .selectFunc("IFNULL(%s, {0})", c -> c.accept(UserDO::getSex).values(minAge), "x")"#,
            &user_cols(),
            mysql(),
        );
        assert_eq!(out.confidence, Confidence::Unresolved, "{out:?}");
        assert_eq!(out.sql, None);
    }

    #[test]
    fn select_func_with_an_unknown_builtin_degrades_to_partial() {
        // The reference drops an unknown built-in's column silently; the port
        // keeps the SQL and says the loss out loud (`Partial`).
        let out = render(
            r#"JoinWrappers.lambda(UserDO.class)
                .select(UserDO::getSex)
                .selectFunc(DefaultFuncEnum.NOPE, UserDO::getId, "x")"#,
            &user_cols(),
            mysql(),
        );
        assert_eq!(out.confidence, Confidence::Partial, "{out:?}");
        assert!(out.sql.is_some());
        assert!(out.chain.unsupported.contains(&"selectFunc".to_string()));
    }

    #[test]
    fn select_sub_renders_a_literal_sub_select_column() {
        // Demo `selectSubQuery`: the lambda renders as its own single-table
        // statement, bare columns, wrapped and aliased in the SELECT list.
        let out = render(
            r#"JoinWrappers.lambda(UserDO.class)
                .selectAll(UserDO.class)
                .selectSub(AddressDO.class, sub -> sub
                    .select(AddressDO::getTel)
                    .eq(AddressDO::getUserId, 1), UserDTO::getTel)
                .leftJoin(AddressDO.class, AddressDO::getUserId, UserDO::getId)
                .eq(UserDO::getId, 1)"#,
            &user_cols(),
            mysql(),
        );
        assert_eq!(out.confidence, Confidence::Exact, "{out:?}");
        let sql = out.sql.expect("the chain renders");
        assert!(
            sql.contains("(SELECT tel FROM user_address WHERE user_id = 1) AS tel",),
            "{sql}"
        );
        // `user` is a reserved word — the reference quotes the table name too.
        assert!(sql.contains("FROM `user` t"), "{sql}");
        assert!(sql.contains("LEFT JOIN user_address t1"), "{sql}");
    }

    #[test]
    fn select_sub_correlated_condition_renders_the_outer_column_bare() {
        // Reference `SqlPreviewServiceOfficialApiTest`: `eq(RefundEntity::getOrderId,
        // OrderEntity::getId)` → `order_id = id` — static analysis cannot tell the
        // outer table apart, so the right side renders bare (the reference's own
        // 近似说明).
        let out = render(
            r#"JoinWrappers.lambda(OrderEntity.class)
                .selectAll(OrderEntity.class)
                .selectSub(RefundEntity.class, r -> r
                    .select(RefundEntity::getAmount)
                    .eq(RefundEntity::getOrderId, OrderEntity::getId), OrderEntity::getRefundAmount)
                .eq(OrderEntity::getId, 1001)"#,
            &order_cols(),
            mysql(),
        );
        assert_eq!(out.confidence, Confidence::Exact, "{out:?}");
        assert_eq!(
            out.sql.as_deref().map(one_line).as_deref(),
            Some(
                "SELECT t.id, t.refund_amount, (SELECT amount FROM refund_entity WHERE order_id = id) AS refundAmount FROM order_entity t WHERE t.id = 1001"
            ),
            "{out:?}"
        );
    }

    #[test]
    fn select_sub_with_a_runtime_value_inside_refuses_the_render() {
        // A runtime value inside the sub-select would splice a `?` into the
        // middle of the statement's parameter order — kept unresolved until the
        // parameter-order scheme lands (documented boundary).
        let out = render(
            r#"JoinWrappers.lambda(UserDO.class)
                .selectAll(UserDO.class)
                .selectSub(AddressDO.class, sub -> sub
                    .select(AddressDO::getTel)
                    .eq(AddressDO::getUserId, userId), UserDTO::getTel)"#,
            &user_cols(),
            mysql(),
        );
        assert_eq!(out.confidence, Confidence::Unresolved, "{out:?}");
        assert_eq!(out.sql, None);
    }

    #[test]
    fn select_collection_replaces_the_same_child_join_with_a_sub_select() {
        // Demo `selectJoinCollection`: the collection's sub-select join reuses the
        // same-child-class leftJoin's ON conditions (swapped so the main column
        // leads) and *replaces* that join — the reference's T-M15-06 dedup.
        let out = render(
            r#"JoinWrappers.lambda(UserDO.class)
                .selectAll(UserDO.class)
                .selectCollection(AddressDO.class, UserDTO::getAddressList)
                .leftJoin(AddressDO.class, AddressDO::getUserId, UserDO::getId)
                .eq(UserDO::getId, 1)"#,
            &user_cols(),
            mysql(),
        );
        assert_eq!(out.confidence, Confidence::Exact, "{out:?}");
        let sql = out.sql.expect("the chain renders");
        assert!(
            sql.contains("LEFT JOIN (SELECT * FROM user_address addressDO) addressDO ON t.id = addressDO.user_id"),
            "{sql}"
        );
        // The plain join it replaced must not render twice.
        assert!(
            !sql.contains("LEFT JOIN user_address addressDO ON"),
            "{sql}"
        );
    }

    #[test]
    fn select_collection_reuses_a_lambda_on_join_s_conditions() {
        // Demo `selectCollectionWithFilter`: the lambda-ON join's column
        // comparison is swapped (main column leads) and its value condition kept.
        let out = render(
            r#"JoinWrappers.lambda(UserDO.class)
                .selectAll(UserDO.class)
                .selectCollection(AddressDO.class, UserDTO::getAddressList)
                .leftJoin(AddressDO.class, on -> on
                    .eq(AddressDO::getUserId, UserDO::getId)
                    .eq(AddressDO::getStatus, 1))
                .eq(UserDO::getSex, 1)"#,
            &user_cols(),
            mysql(),
        );
        assert_eq!(out.confidence, Confidence::Exact, "{out:?}");
        let sql = out.sql.expect("the chain renders");
        assert!(
            sql.contains("LEFT JOIN (SELECT * FROM user_address addressDO) addressDO ON t.id = addressDO.user_id AND addressDO.status = 1"),
            "{sql}"
        );
    }

    #[test]
    fn select_collection_prefix_form_uses_the_prefix_alias_and_map_columns() {
        // T-M21-03 prefix form (`QueryLabel.java`): the prefix is the sub-select's
        // table alias and the map lambda's id/result calls are its columns; the
        // reused join's alias is renamed to the prefix (T-1800 Bug3).
        let out = render(
            r#"JoinWrappers.lambda(UserDO.class)
                .selectAll(UserDO.class)
                .selectCollection("addr", AddressDO.class, UserDTO::getAddressList, m -> m
                    .id(AddressDO::getId)
                    .result(AddressDO::getTel))
                .leftJoin(AddressDO.class, AddressDO::getUserId, UserDO::getId)
                .eq(UserDO::getId, 1)"#,
            &user_cols(),
            mysql(),
        );
        assert_eq!(out.confidence, Confidence::Exact, "{out:?}");
        let sql = out.sql.expect("the chain renders");
        assert!(
            sql.contains(
                "LEFT JOIN (SELECT id, tel FROM user_address addr) addr ON t.id = addr.user_id"
            ),
            "{sql}"
        );
    }

    #[test]
    fn select_collection_free_form_is_a_mapping_marker_without_sql() {
        // T-M21-03 free form (first argument a VO method reference, no child
        // class): no sub-select, no join — the reference drops it the same way.
        let out = render(
            r#"JoinWrappers.lambda(UserDO.class)
                .selectAll(UserDO.class)
                .selectCollection(UserDTO::getAddressList, m -> m.id(AddressDO::getId))
                .eq(UserDO::getId, 1)"#,
            &user_cols(),
            mysql(),
        );
        assert_eq!(out.confidence, Confidence::Exact, "{out:?}");
        let sql = out.sql.expect("the chain renders");
        assert!(!sql.contains("LEFT JOIN"), "{sql}");
    }

    #[test]
    fn select_collection_with_an_unprojected_child_refuses_the_render() {
        // 不猜: the reference snake-case-guesses an unknown child's table name;
        // this renderer refuses (a guessed table is wrong SQL).
        let out = render(
            r#"JoinWrappers.lambda(UserDO.class)
                .selectAll(UserDO.class)
                .selectCollection(RecordEntity.class, UserDTO::getRecords)
                .leftJoin(RecordEntity.class, RecordEntity::getUserId, UserDO::getId)"#,
            &user_cols(),
            mysql(),
        );
        assert_eq!(out.confidence, Confidence::Unresolved, "{out:?}");
        assert_eq!(out.sql, None);
    }

    #[test]
    fn select_association_is_a_mapping_marker_only() {
        // Demo `selectAssociation`: the leftJoin already expresses the
        // association; the reference emits no SQL for the call (T-M7-04) — the
        // chain renders exactly as if it were absent.
        let with_it = render(
            r#"JoinWrappers.lambda(UserDO.class)
                .selectAll(UserDO.class)
                .selectAssociation(AddressDO.class, UserDTO::getDefaultAddress)
                .leftJoin(AddressDO.class, AddressDO::getUserId, UserDO::getId)
                .eq(UserDO::getId, 1)"#,
            &user_cols(),
            mysql(),
        );
        let without_it = render(
            r#"JoinWrappers.lambda(UserDO.class)
                .selectAll(UserDO.class)
                .leftJoin(AddressDO.class, AddressDO::getUserId, UserDO::getId)
                .eq(UserDO::getId, 1)"#,
            &user_cols(),
            mysql(),
        );
        assert_eq!(with_it.confidence, Confidence::Exact, "{with_it:?}");
        assert_eq!(with_it.sql, without_it.sql, "{with_it:?}");
    }

    #[test]
    fn from_renders_the_sub_query_as_the_from_target() {
        // Reference `mpjJoin_from子查询主表` (T-M21-07): the sub-lambda renders
        // under its own alias and the FROM clause declares `(sub-select) t` —
        // the outer alias is the main table's.
        let out = render(
            r#"JoinWrappers.lambda(DeviceInfoEntity.class)
                .selectAll()
                .from(from -> from
                    .setAlias("tb")
                    .selectAll()
                    .ge(DeviceInfoEntity::getId, 0)
                    .last("LIMIT 10"))
                .eq(DeviceInfoEntity::getId, 1001)"#,
            &device_cols(),
            mysql(),
        );
        assert_eq!(out.confidence, Confidence::Exact, "{out:?}");
        assert_eq!(
            out.sql.as_deref().map(one_line).as_deref(),
            Some(
                "SELECT t.id, t.station_id, t.device_name FROM (SELECT tb.id, tb.station_id, tb.device_name FROM car_device_info tb WHERE tb.id >= 0 LIMIT 10) t WHERE t.id = 1001"
            ),
            "{out:?}"
        );
    }

    #[test]
    fn from_without_set_alias_defaults_to_tb_and_keeps_later_joins() {
        // Demo `joinFromAndPage` (minus around): no `setAlias` in the lambda →
        // the reference's `tb` default; joins after `from` still render.
        let out = render(
            r#"JoinWrappers.lambda(DeviceInfoEntity.class)
                .selectAll()
                .from(from -> from
                    .selectAll()
                    .ge(DeviceInfoEntity::getId, 0)
                    .last("LIMIT 100"))
                .leftJoin(StationInfoEntity.class, StationInfoEntity::getStationId, DeviceInfoEntity::getStationId)"#,
            &device_cols(),
            mysql(),
        );
        assert_eq!(out.confidence, Confidence::Exact, "{out:?}");
        let sql = out.sql.expect("the chain renders");
        assert!(
            sql.contains("FROM (SELECT tb.id, tb.station_id, tb.device_name FROM car_device_info tb WHERE tb.id >= 0 LIMIT 100) t"),
            "{sql}"
        );
        assert!(
            sql.contains("LEFT JOIN station_info t1 ON t1.station_id = t.station_id"),
            "{sql}"
        );
    }

    #[test]
    fn around_two_literal_form_leads_and_trails_the_statement() {
        // Reference `mpjJoin_around双字符串形态` (T-M21-09): the first fragment
        // renders before SELECT, the last after WHERE (before LIMIT).
        let out = render(
            r#"JoinWrappers.lambda(DeviceInfoEntity.class)
                .around("/* around hint */", "FOR UPDATE")
                .eq(DeviceInfoEntity::getId, 1)"#,
            &device_cols(),
            mysql(),
        );
        assert_eq!(out.confidence, Confidence::Exact, "{out:?}");
        assert_eq!(
            out.sql.as_deref().map(one_line).as_deref(),
            Some(
                "/* around hint */ SELECT t.id, t.station_id, t.device_name FROM car_device_info t WHERE t.id = 1 FOR UPDATE"
            ),
            "{out:?}"
        );
    }

    #[test]
    fn around_template_form_binds_arguments_and_renders_between_order_and_limit() {
        // Reference `mpjJoin_around位置与参数替换` (T-M21-09): the `{i}` template
        // binds the remaining arguments; the fragment renders after ORDER BY,
        // before LIMIT.
        let out = render(
            r#"JoinWrappers.lambda(DeviceInfoEntity.class)
                .orderByAsc(DeviceInfoEntity::getId)
                .around("AND t.id > {0}", 5)
                .last("LIMIT 10")"#,
            &device_cols(),
            mysql(),
        );
        assert_eq!(out.confidence, Confidence::Exact, "{out:?}");
        assert_eq!(
            out.sql.as_deref().map(one_line).as_deref(),
            Some(
                "SELECT t.id, t.station_id, t.device_name FROM car_device_info t ORDER BY t.id ASC AND t.id > 5 LIMIT 10"
            ),
            "{out:?}"
        );
    }

    #[test]
    fn around_with_a_runtime_template_value_degrades_to_partial_in_order() {
        // A runtime `{0}` value renders `?` and joins the parameter order after
        // the conditions (the fragment sits after ORDER BY).
        let out = render(
            r#"JoinWrappers.lambda(DeviceInfoEntity.class)
                .eq(DeviceInfoEntity::getId, 1)
                .around("AND t.id > {0}", minId)"#,
            &device_cols(),
            mysql(),
        );
        assert_eq!(out.confidence, Confidence::Partial, "{out:?}");
        let sql = out.sql.as_ref().expect("partial carries SQL");
        assert!(sql.ends_with("AND t.id > ?"), "{sql}");
        assert_eq!(out.params, vec!["minId"], "{out:?}");
    }

    #[test]
    fn select_list_forms_render_the_named_columns() {
        // Demo `joinOneAndCount` / `aggregateExt` / `joinListEntity`.
        let out = render(
            r#"JoinWrappers.lambda(UserDO.class)
                .selectAll(UserDO.class)
                .select(AddressDO::getTel)
                .selectAs(StationInfoEntity::getStationName, DeviceInfoEntity::getDeviceName)
                .selectCount(UserDO::getId, "total")
                .leftJoin(AddressDO.class, AddressDO::getUserId, UserDO::getId)
                .eq(UserDO::getId, 1)"#,
            &user_cols(),
            mysql(),
        );
        let sql = out.sql.expect("the chain renders");
        // selectAll expansion first, then the explicit columns in call order.
        assert!(
            sql.starts_with("SELECT t.id, t.name, t.sex, t.age, t.head_img, "),
            "{sql}"
        );
        assert!(sql.contains("t1.tel, "), "{sql}");
        assert!(sql.contains(" AS deviceName"), "{sql}");
        assert!(sql.contains("COUNT(t.id) AS total"), "{sql}");
    }

    #[test]
    fn select_ignore_drops_named_columns_from_the_expansion() {
        // Demo `queryStringExt`'s `selectIgnore` (entity form here).
        let out = render(
            r#"JoinWrappers.lambda(UserDO.class)
                .selectAll(UserDO.class)
                .selectIgnore("head_img")
                .leftJoin(AddressDO.class, AddressDO::getUserId, UserDO::getId)
                .eq(UserDO::getId, 1)"#,
            &user_cols(),
            mysql(),
        );
        let sql = out.sql.expect("the chain renders");
        assert!(
            sql.contains("SELECT t.id, t.name, t.sex, t.age FROM"),
            "{sql}"
        );
        assert!(!sql.contains("head_img"), "{sql}");
    }

    #[test]
    fn group_by_and_having_render_between_where_and_order() {
        let out = render(
            r#"JoinWrappers.lambda(UserDO.class)
                .select(UserDO::getSex)
                .selectCount(UserDO::getId, "total")
                .leftJoin(AddressDO.class, AddressDO::getUserId, UserDO::getId)
                .groupBy(UserDO::getSex)
                .having("count(*) > {0}", 1)
                .eq(UserDO::getId, 1)
                .orderByDesc(UserDO::getSex)"#,
            &user_cols(),
            mysql(),
        );
        let sql = out.sql.expect("the chain renders");
        let group = sql.find("GROUP BY t.sex").expect("group by");
        let having = sql.find("HAVING count(*) > 1").expect("having");
        let order = sql.find("ORDER BY").expect("order by");
        let where_at = sql.find("WHERE").expect("where");
        assert!(
            where_at < group && group < having && having < order,
            "{sql}"
        );
    }

    #[test]
    fn subquery_conditions_render_as_wrapped_selects() {
        // Demo `subqueryConditions`, reduced to one `in` and one `exists`.
        let out = render(
            r#"JoinWrappers.lambda(UserDO.class)
                .selectAll(UserDO.class)
                .in(UserDO::getId, AddressDO.class, sub -> sub
                    .select(AddressDO::getUserId)
                    .eq(AddressDO::getStatus, 1))
                .exists(AreaDO.class, sub -> sub
                    .select(AreaDO::getId)
                    .eq(AreaDO::getProvince, "浙江省"))
                .eq(UserDO::getSex, 1)"#,
            &user_cols(),
            mysql(),
        );
        let sql = out.sql.expect("the chain renders");
        assert!(
            sql.contains("t.id IN (SELECT user_id FROM user_address WHERE status = 1)"),
            "{sql}"
        );
        assert!(
            sql.contains("EXISTS (SELECT id FROM area WHERE province = '浙江省')"),
            "{sql}"
        );
    }

    /// The reference's S94: `{0}` bound to a literal renders the constant, not
    /// `?`. The 2026-12-10 real machine showed the old `len() == 1` guard turn
    /// this whole clause into `[wrapper.unsupported_method]`.
    #[test]
    fn exists_with_a_binding_inlines_the_literal() {
        let out = render(
            r#"Wrappers.<UserDO>lambdaQuery()
                .exists("select 1 from t_order o where o.user_id = id and o.amount > {0}", 100)"#,
            &user_cols(),
            mysql(),
        );
        let sql = out.sql.as_deref().expect("the chain renders");
        assert!(
            sql.contains(
                "EXISTS (select 1 from t_order o where o.user_id = id and o.amount > 100)"
            ),
            "{sql}"
        );
        assert!(out.params.is_empty(), "{:?}", out.params);
    }

    /// The reference's Q14-①: a runtime binding becomes `?` and its source
    /// joins the param table in SQL order.
    #[test]
    fn exists_with_a_runtime_binding_renders_a_question_mark() {
        let out = render(
            r#"Wrappers.<UserDO>lambdaQuery()
                .exists("select 1 from t_order o where o.user_id = id and o.amount > {0}", minAmount)"#,
            &user_cols(),
            mysql(),
        );
        let sql = out.sql.as_deref().expect("the chain renders");
        assert!(
            sql.contains("EXISTS (select 1 from t_order o where o.user_id = id and o.amount > ?)"),
            "{sql}"
        );
        assert_eq!(out.params, vec!["minAmount"], "{out:?}");
    }

    /// `exists(cond, "… {0}", v)` — three arguments, the first one is the flag
    /// and stays on the node (the reference's `ConditionToggle`).
    #[test]
    fn exists_with_a_boolean_prefix_keeps_its_toggle() {
        let out = render(
            r#"Wrappers.<UserDO>lambdaQuery()
                .exists(roleId != null, "select 1 from t_role r where r.id = {0}", roleId)"#,
            &user_cols(),
            mysql(),
        );
        let sql = out.sql.as_deref().expect("the chain renders");
        assert!(
            sql.contains("EXISTS (select 1 from t_role r where r.id = ?)"),
            "{sql}"
        );
        let flagged = out
            .chain
            .conditions
            .iter()
            .any(|node| matches!(node, CondNode::Leaf(c) if c.flag.is_some()));
        assert!(flagged, "the boolean prefix must stay on the node: {out:?}");
        assert_eq!(
            only_exists_leaf(&out),
            (
                Op::Exists,
                Some(FlagKind::Runtime),
                Some("roleId != null".to_string())
            ),
            "the three-argument toggle must not regress: {out:?}"
        );
        assert!(default_off_ids(&out.chain).is_empty(), "{out:?}");
    }

    /// The one EXISTS leaf of a single-condition chain, with its toggle.
    fn only_exists_leaf(out: &WrapperOutput) -> (Op, Option<FlagKind>, Option<String>) {
        match &out.chain.conditions[..] {
            [CondNode::Leaf(leaf)] => (leaf.op, leaf.flag, leaf.flag_source.clone()),
            other => panic!("expected one EXISTS leaf: {other:?}"),
        }
    }

    /// Two arguments: `exists(false, "sql")` keeps the `false` prefix. The
    /// template reader drops the first argument, so `exists_op` has to record
    /// that same decision as a flag — otherwise the clause renders as if the
    /// condition held.
    #[test]
    fn exists_with_two_argument_false_prefix_stays_default_off() {
        let out = render(
            r#"new QueryWrapper<User>().exists(false, "select 1 from audit a where a.user_id = id")"#,
            &user_cols(),
            mysql(),
        );
        assert_eq!(
            one_line(out.sql.as_deref().expect("the chain renders")),
            "SELECT * FROM `user`",
            "{out:?}"
        );
        assert_eq!(
            only_exists_leaf(&out),
            (
                Op::Exists,
                Some(FlagKind::AlwaysFalse),
                Some("false".to_string())
            ),
            "{out:?}"
        );
        assert_eq!(
            default_off_ids(&out.chain),
            std::collections::BTreeSet::from(["c0".to_string()])
        );
        assert!(out.params.is_empty(), "{:?}", out.params);
    }

    /// The same two-argument prefix on `notExists`: the negated clause must
    /// disappear too, not turn into an unconditional `NOT EXISTS`.
    #[test]
    fn not_exists_with_two_argument_false_prefix_stays_default_off() {
        let out = render(
            r#"new QueryWrapper<User>().notExists(false, "select 1 from audit a where a.user_id = id")"#,
            &user_cols(),
            mysql(),
        );
        assert_eq!(
            one_line(out.sql.as_deref().expect("the chain renders")),
            "SELECT * FROM `user`",
            "{out:?}"
        );
        assert_eq!(
            only_exists_leaf(&out),
            (
                Op::NotExists,
                Some(FlagKind::AlwaysFalse),
                Some("false".to_string())
            ),
            "{out:?}"
        );
        assert_eq!(
            default_off_ids(&out.chain),
            std::collections::BTreeSet::from(["c0".to_string()])
        );
    }

    /// `true` is a flag too: the clause renders and the row stays on.
    #[test]
    fn exists_with_two_argument_true_prefix_still_renders() {
        let out = render(
            r#"new QueryWrapper<User>().exists(true, "select 1 from audit a where a.user_id = id")"#,
            &user_cols(),
            mysql(),
        );
        assert_eq!(
            one_line(out.sql.as_deref().expect("the chain renders")),
            "SELECT * FROM `user` WHERE EXISTS (select 1 from audit a where a.user_id = id)",
            "{out:?}"
        );
        assert_eq!(
            only_exists_leaf(&out),
            (
                Op::Exists,
                Some(FlagKind::AlwaysTrue),
                Some("true".to_string())
            ),
            "{out:?}"
        );
        assert!(default_off_ids(&out.chain).is_empty(), "{out:?}");
    }

    #[test]
    fn not_exists_with_two_argument_true_prefix_still_renders() {
        let out = render(
            r#"new QueryWrapper<User>().notExists(true, "select 1 from audit a where a.user_id = id")"#,
            &user_cols(),
            mysql(),
        );
        assert_eq!(
            one_line(out.sql.as_deref().expect("the chain renders")),
            "SELECT * FROM `user` WHERE NOT EXISTS (select 1 from audit a where a.user_id = id)",
            "{out:?}"
        );
        assert_eq!(
            only_exists_leaf(&out),
            (
                Op::NotExists,
                Some(FlagKind::AlwaysTrue),
                Some("true".to_string())
            ),
            "{out:?}"
        );
    }

    /// A runtime prefix is unknown, so the clause renders as if it held and
    /// the result degrades to `Partial` with the runtime-flag reason.
    #[test]
    fn exists_with_two_argument_runtime_prefix_degrades_to_partial() {
        let out = render(
            r#"new QueryWrapper<User>().exists(auditEnabled, "select 1 from audit a where a.user_id = id")"#,
            &user_cols(),
            mysql(),
        );
        assert_eq!(out.confidence, Confidence::Partial, "{out:?}");
        assert!(
            out.message_keys
                .contains(&sources::KEY_WRAPPER_CONDITION_RUNTIME.to_string()),
            "{out:?}"
        );
        assert_eq!(
            one_line(out.sql.as_deref().expect("the chain renders")),
            "SELECT * FROM `user` WHERE EXISTS (select 1 from audit a where a.user_id = id)",
            "{out:?}"
        );
        assert_eq!(
            only_exists_leaf(&out),
            (
                Op::Exists,
                Some(FlagKind::Runtime),
                Some("auditEnabled".to_string())
            ),
            "{out:?}"
        );
    }

    #[test]
    fn not_exists_with_two_argument_runtime_prefix_degrades_to_partial() {
        let out = render(
            r#"new QueryWrapper<User>().notExists(auditEnabled, "select 1 from audit a where a.user_id = id")"#,
            &user_cols(),
            mysql(),
        );
        assert_eq!(out.confidence, Confidence::Partial, "{out:?}");
        assert!(
            out.message_keys
                .contains(&sources::KEY_WRAPPER_CONDITION_RUNTIME.to_string()),
            "{out:?}"
        );
        assert_eq!(
            one_line(out.sql.as_deref().expect("the chain renders")),
            "SELECT * FROM `user` WHERE NOT EXISTS (select 1 from audit a where a.user_id = id)",
            "{out:?}"
        );
        assert_eq!(
            only_exists_leaf(&out),
            (
                Op::NotExists,
                Some(FlagKind::Runtime),
                Some("auditEnabled".to_string())
            ),
            "{out:?}"
        );
    }

    /// With a binding the call has three arguments; the `false` prefix still
    /// switches the whole clause (and its parameter) off.
    #[test]
    fn exists_with_false_prefix_and_binding_stays_default_off() {
        let out = render(
            r#"new QueryWrapper<User>().exists(false, "select 1 from audit a where a.id = {0}", 100)"#,
            &user_cols(),
            mysql(),
        );
        assert_eq!(
            one_line(out.sql.as_deref().expect("the chain renders")),
            "SELECT * FROM `user`",
            "{out:?}"
        );
        assert_eq!(
            only_exists_leaf(&out),
            (
                Op::Exists,
                Some(FlagKind::AlwaysFalse),
                Some("false".to_string())
            ),
            "{out:?}"
        );
        assert!(out.params.is_empty(), "{:?}", out.params);
    }

    /// Control case: a two-argument call whose first argument is a runtime
    /// *template* has no flag slot; `{0}` is its binding, not a prefix.
    #[test]
    fn exists_with_a_runtime_template_and_binding_has_no_flag() {
        let out = render(
            r#"new QueryWrapper<User>().exists("select 1 from audit a where a.id = {0}", auditId)"#,
            &user_cols(),
            mysql(),
        );
        assert_eq!(only_exists_leaf(&out), (Op::Exists, None, None), "{out:?}");
        assert!(
            !out.message_keys
                .contains(&sources::KEY_WRAPPER_CONDITION_RUNTIME.to_string()),
            "a binding is not a condition prefix: {out:?}"
        );
        assert_eq!(out.params, vec!["auditId".to_string()], "{out:?}");
    }

    #[test]
    fn a_raw_join_fragment_passes_through_verbatim() {
        // Demo `queryStringExt`: `leftJoin("user_address addr on t.id = addr.user_id")`.
        let out = render(
            r#"JoinWrappers.query(UserDO.class)
                .selectAll(UserDO.class)
                .leftJoin("user_address addr on t.id = addr.user_id")
                .eq("t.id", 1)"#,
            &user_cols(),
            mysql(),
        );
        let sql = out.sql.expect("the chain renders");
        assert!(
            sql.contains("LEFT JOIN user_address addr on t.id = addr.user_id"),
            "{sql}"
        );
    }

    #[test]
    fn an_unresolvable_join_entity_refuses_the_render() {
        // `Car` is not in the projection: a guessed table name would be wrong
        // SQL, so the chain stays unresolved and names the class.
        let out = render(
            r#"JoinWrappers.lambda(DeviceInfoEntity.class)
                .selectAll(DeviceInfoEntity.class)
                .leftJoin(Car.class, Car::getDeviceId, DeviceInfoEntity::getId)
                .eq(DeviceInfoEntity::getId, 1)"#,
            &device_cols(),
            mysql(),
        );
        assert_eq!(out.confidence, Confidence::Unresolved);
        assert_eq!(out.sql, None, "{:?}", out.sql);
        assert!(
            out.message_keys
                .contains(&"wrapper.join_table_unknown".to_string()),
            "{:?}",
            out.message_keys
        );
    }

    #[test]
    fn a_sub_table_consumer_join_renders_a_sub_select() {
        // Demo `joinExtAndSubTable`'s second join: the joined relation is a
        // sub-select, with the sub-alias from the lambda's `setAlias` and the
        // ON columns following A47. The reference renders
        // `LEFT JOIN (SELECT … FROM sub tt WHERE …) tt ON tt.left = main.right`.
        let out = render(
            r#"JoinWrappers.lambda(DeviceInfoEntity.class)
                .selectAll(DeviceInfoEntity.class)
                .leftJoin(StationInfoEntity.class, t -> t
                    .setAlias("tt")
                    .selectAll()
                    .ge(StationInfoEntity::getMerchantId, 0),
                    StationInfoEntity::getStationId, DeviceInfoEntity::getStationId)"#,
            &device_cols(),
            mysql(),
        );
        assert_eq!(out.confidence, Confidence::Exact, "{out:?}");
        let sql = out.sql.expect("the chain renders");
        // The sub-select carries its own FROM under the sub-alias.
        assert!(
            sql.contains("LEFT JOIN (SELECT tt.station_id, tt.station_name, tt.merchant_id FROM station_info tt WHERE tt.merchant_id >= 0) tt"),
            "{sql}"
        );
        // The ON sides: joined column on the left, main column on the right.
        assert!(sql.contains("ON tt.station_id = t.station_id"), "{sql}");
        // And the outer FROM keeps the main table.
        assert!(sql.contains("FROM car_device_info t"), "{sql}");
    }

    #[test]
    fn a_sub_table_consumer_without_set_alias_uses_the_class_alias() {
        // The reference's fallback: no `setAlias` in the lambda → the child
        // class decapitalised.
        let out = render(
            r#"JoinWrappers.lambda(DeviceInfoEntity.class)
                .selectAll(DeviceInfoEntity.class)
                .leftJoin(StationInfoEntity.class, t -> t
                    .selectAll()
                    .ge(StationInfoEntity::getMerchantId, 0),
                    StationInfoEntity::getStationId, DeviceInfoEntity::getStationId)"#,
            &device_cols(),
            mysql(),
        );
        let sql = out.sql.expect("the chain renders");
        assert!(
            sql.contains("LEFT JOIN (SELECT stationInfoEntity.station_id"),
            "{sql}"
        );
        assert!(sql.contains(") stationInfoEntity ON"), "{sql}");
    }

    // MPJ: join-update / join-delete (the reference's UpdateJoinConverter /
    // DeleteJoinConverter, demo-repo parity) -----------------------------

    #[test]
    fn a_join_update_renders_the_whole_statement() {
        // demo `updateJoinExt` in full: setUpdateEntity (entity values are
        // statically unknowable → every non-id column renders `t.col = ?`),
        // a cross-table `set` (the reference approximates by the main alias),
        // the three-argument form (dropped, with a note — the reference does
        // the same), incr/decr and the `%s` slot of setApply.
        let out = render(
            r#"JoinWrappers.update(UserDO.class)
                .setUpdateEntity(new UserDO().setAge(20))
                .set(AddressDO::getTel, "13800000000")
                .set(UserDO::getHeadImg, UserDO::getName, "addr")
                .setIncrBy(UserDO::getAge, 1)
                .setDecrBy(true, UserDO::getSex, 1)
                .setApply(true, "t.name = concat(%s, '_u')", c -> c.accept(UserDO::getName))
                .innerJoin(AddressDO.class, AddressDO::getUserId, UserDO::getId)
                .eq(AddressDO::getStatus, 1)"#,
            &user_cols(),
            mysql(),
        );
        // The dropped three-argument `set` narrows the SET list, so the
        // statement stays partial, like the reference's warning.
        assert_eq!(out.confidence, Confidence::Partial, "{out:?}");
        let sql = out.sql.as_deref().expect("the chain renders");
        assert_eq!(
            one_line(sql),
            "UPDATE `user` t \
             INNER JOIN user_address t1 ON t1.user_id = t.id \
             SET t.name = ?, t.sex = ?, t.age = ?, t.head_img = ?, \
             t.tel = '13800000000', t.age = t.age + 1, t.sex = t.sex - 1, \
             t.name = concat(t.name, '_u') \
             WHERE t.status = 1"
        );
        // SET parameters precede the condition's.
        assert_eq!(
            out.params,
            vec!["entity.name", "entity.sex", "entity.age", "entity.head_img"],
            "{:?}",
            out.params
        );
    }

    #[test]
    fn a_join_update_takes_its_alias_from_set_alias() {
        // The reference's own test: `setAlias("u")` retitles the statement,
        // the SET and the condition; the lambda ON keeps the entity aliases.
        let out = render(
            r#"JoinWrappers.update(UserDO.class)
                .setAlias("u")
                .leftJoin(AddressDO.class, on -> on
                    .eq(AddressDO::getUserId, UserDO::getId))
                .set(UserDO::getName, "x")
                .eq(UserDO::getId, 1)"#,
            &user_cols(),
            mysql(),
        );
        assert_eq!(out.confidence, Confidence::Exact, "{out:?}");
        assert_eq!(
            out.sql
                .as_deref()
                .map(one_line)
                .as_deref()
                .expect("the chain renders"),
            "UPDATE `user` u \
             LEFT JOIN user_address t1 ON t1.user_id = u.id \
             SET u.name = 'x' \
             WHERE u.id = 1"
        );
    }

    #[test]
    fn a_join_update_passes_raw_joins_and_qualified_columns_through() {
        // The reference's own tests: a boolean prefix before `set`, a raw SQL
        // join fragment, a caller-qualified `t1.tel` SET column and condition.
        let out = render(
            r#"JoinWrappers.update(UserDO.class)
                .set(true, UserDO::getName, "x")
                .set("t1.tel", "138")
                .leftJoin("address t1 on t1.user_id = t.id")
                .eq("t1.status", "1")"#,
            &user_cols(),
            mysql(),
        );
        assert_eq!(out.confidence, Confidence::Exact, "{out:?}");
        assert_eq!(
            out.sql
                .as_deref()
                .map(one_line)
                .as_deref()
                .expect("the chain renders"),
            "UPDATE `user` t \
             LEFT JOIN address t1 on t1.user_id = t.id \
             SET t.name = 'x', t1.tel = '138' \
             WHERE t1.status = '1'"
        );
    }

    #[test]
    fn a_join_update_with_only_unusable_set_calls_refuses() {
        // An UPDATE without a usable SET is not a statement: refuse instead
        // of rendering one that would fail to parse in a real database.
        let out = render(
            r#"JoinWrappers.update(UserDO.class)
                .set(UserDO::getHeadImg, UserDO::getName, "addr")
                .eq(UserDO::getId, 1)"#,
            &user_cols(),
            mysql(),
        );
        assert_eq!(out.confidence, Confidence::Unresolved, "{out:?}");
        assert_eq!(out.sql, None);
        assert!(
            out.message_keys
                .contains(&"wrapper.update_set_missing".to_string()),
            "{:?}",
            out.message_keys
        );
    }

    #[test]
    fn a_join_delete_renders_its_targets_and_joins() {
        // demo `deleteJoinExt`, all three target shapes: no delete call
        // (main alias only), explicit classes (`AddressDO.class` resolves to
        // its own default alias — the join's explicit `addr` stays on the
        // FROM side, exactly as the reference documents) and `deleteAll()`.
        let main_only = render(
            r#"JoinWrappers.delete(UserDO.class)
                .innerJoin(AddressDO.class, AddressDO::getUserId, UserDO::getId)
                .eq(AddressDO::getStatus, 0)"#,
            &user_cols(),
            mysql(),
        );
        assert_eq!(
            main_only
                .sql
                .as_deref()
                .map(one_line)
                .as_deref()
                .expect("the chain renders"),
            "DELETE t FROM `user` t \
             INNER JOIN user_address t1 ON t1.user_id = t.id \
             WHERE t.status = 0"
        );

        let explicit = render(
            r#"JoinWrappers.delete(UserDO.class)
                .delete(UserDO.class, AddressDO.class)
                .innerJoin(AddressDO.class, "addr", AddressDO::getUserId, UserDO::getId)
                .isNull(UserDO::getHeadImg)"#,
            &user_cols(),
            mysql(),
        );
        assert_eq!(
            explicit
                .sql
                .as_deref()
                .map(one_line)
                .as_deref()
                .expect("the chain renders"),
            "DELETE t, addr FROM `user` t \
             INNER JOIN user_address addr ON addr.user_id = t.id \
             WHERE t.head_img IS NULL"
        );

        let all = render(
            r#"JoinWrappers.delete(UserDO.class)
                .deleteAll()
                .leftJoin(AddressDO.class, AddressDO::getUserId, UserDO::getId)
                .eq(UserDO::getId, 1001)"#,
            &user_cols(),
            mysql(),
        );
        assert_eq!(
            all.sql
                .as_deref()
                .map(one_line)
                .as_deref()
                .expect("the chain renders"),
            "DELETE t, t1 FROM `user` t \
             LEFT JOIN user_address t1 ON t1.user_id = t.id \
             WHERE t.id = 1001"
        );
    }

    #[test]
    fn a_subquery_condition_with_runtime_values_embeds_them_in_order() {
        // The rule the previous version refused on: a sub-select whose own
        // conditions carry runtime values renders its `?`s in place, and the
        // parameter sources ride along in statement order. A sub-select with
        // a *dropped* gap would still refuse (the sub-render stays partial
        // with no parameters to embed).
        let out = render(
            r#"JoinWrappers.lambda(UserDO.class)
                .selectAll(UserDO.class)
                .in(UserDO::getId, AddressDO.class, sub -> sub
                    .select(AddressDO::getUserId)
                    .eq(AddressDO::getStatus, minAge))
                .exists(AreaDO.class, sub -> sub
                    .select(AreaDO::getId)
                    .eq(AreaDO::getProvince, "浙江省"))
                .eq(UserDO::getSex, 1)"#,
            &user_cols(),
            mysql(),
        );
        assert_eq!(out.confidence, Confidence::Exact, "{out:?}");
        let sql = out.sql.as_deref().expect("the chain renders");
        assert!(
            sql.contains("t.id IN (SELECT user_id FROM user_address WHERE status = ?)"),
            "{sql}"
        );
        assert!(
            sql.contains("EXISTS (SELECT id FROM area WHERE province = '浙江省')"),
            "{sql}"
        );
        assert_eq!(out.params, vec!["minAge"], "{:?}", out.params);
    }

    #[test]
    fn a_subquery_method_reference_value_renders_the_bare_column() {
        // The reference's own selectSub-style case: the value column belongs
        // to the main entity and renders bare inside the sub-select
        // (`eq(RefundEntity::getOrderId, OrderEntity::getId)` → `order_id = id`).
        let out = render(
            r#"JoinWrappers.lambda(UserDO.class)
                .selectAll(UserDO.class)
                .in(UserDO::getId, AddressDO.class, sub -> sub
                    .select(AddressDO::getUserId)
                    .eq(AddressDO::getUserId, UserDO::getId))"#,
            &user_cols(),
            mysql(),
        );
        assert_eq!(out.confidence, Confidence::Exact, "{out:?}");
        let sql = out.sql.as_deref().expect("the chain renders");
        assert!(
            sql.contains("t.id IN (SELECT user_id FROM user_address WHERE user_id = id)"),
            "{sql}"
        );
    }

    #[test]
    fn an_mpj_condition_value_resolves_as_a_column() {
        // The reference's `QueryWrapperParser.simple()` resolves a method
        // reference in the value slot as a column, wherever it appears —
        // not only inside ON lambdas.
        let out = render(
            r#"JoinWrappers.lambda(UserDO.class)
                .selectAll(UserDO.class)
                .ge(UserDO::getAge, UserDO::getId)"#,
            &user_cols(),
            mysql(),
        );
        assert_eq!(out.confidence, Confidence::Exact, "{out:?}");
        let sql = out.sql.as_deref().expect("the chain renders");
        assert!(sql.contains("WHERE t.age >= t.id"), "{sql}");
    }

    #[test]
    fn a_subquery_with_a_dropped_gap_still_refuses() {
        // `apply` narrows the sub-select with a fragment this renderer cannot
        // expand; the sub-render comes back partial with no parameter to
        // embed, so embedding it would read as a complete sub-select.
        let out = render(
            r#"JoinWrappers.lambda(UserDO.class)
                .selectAll(UserDO.class)
                .in(UserDO::getId, AddressDO.class, sub -> sub
                    .select(AddressDO::getUserId)
                    .apply("status > 0"))
                .eq(UserDO::getSex, 1)"#,
            &user_cols(),
            mysql(),
        );
        assert_eq!(out.confidence, Confidence::Unresolved, "{out:?}");
        assert_eq!(out.sql, None);
    }

    #[test]
    fn a_column_whose_entity_never_joined_is_unresolved() {
        // `eq(AddressDO::getStatus, …)` on a chain that never joined AddressDO:
        // there is no table those columns belong to.
        let out = render(
            r#"JoinWrappers.lambda(UserDO.class)
                .selectAll(UserDO.class)
                .eq(Car::getStatus, 1)"#,
            &user_cols(),
            mysql(),
        );
        assert_eq!(out.confidence, Confidence::Unresolved);
        assert_eq!(out.sql, None);
        assert!(
            out.message_keys
                .contains(&"wrapper.join_table_unknown".to_string()),
            "{:?}",
            out.message_keys
        );
    }

    #[test]
    fn condition_columns_take_the_main_alias_even_for_joined_entities() {
        // The reference's `QueryWrapperParser` prefixes every condition column
        // with `columnPrefix` (the main alias) whatever entity the receiver
        // names — unlike the ON sides, which follow A47. Demo `updateJoinExt`
        // has the shape: `.innerJoin(AddressDO.class, …).eq(AddressDO::getStatus, 1)`.
        let out = render(
            r#"JoinWrappers.lambda(UserDO.class)
                .selectAll(UserDO.class)
                .leftJoin(AddressDO.class, AddressDO::getUserId, UserDO::getId)
                .eq(AddressDO::getStatus, 1)
                .orderByAsc(AddressDO::getTel)"#,
            &user_cols(),
            mysql(),
        );
        let sql = out.sql.expect("the chain renders");
        assert!(sql.contains("WHERE t.status = 1"), "{sql}");
        assert!(sql.contains("ORDER BY t.tel ASC"), "{sql}");
        // The ON sides still follow their own entities.
        assert!(sql.contains("ON t1.user_id = t.id"), "{sql}");
    }

    #[test]
    fn select_all_expands_the_main_table_regardless_of_the_class_argument() {
        // The reference's `parseSelectAll` uses `table.allColumnNames` and
        // `mainAlias` whatever entity the call names — `selectAll(Other.class)`
        // still lists the main table's columns. Ported from
        // `MpjLambdaConverter.parseSelectAll`.
        let out = render(
            r#"JoinWrappers.lambda(UserDO.class)
                .selectAll(AddressDO.class)
                .leftJoin(AddressDO.class, AddressDO::getUserId, UserDO::getId)
                .eq(UserDO::getId, 1)"#,
            &user_cols(),
            mysql(),
        );
        let sql = out.sql.expect("the chain renders");
        assert!(
            sql.starts_with("SELECT t.id, t.name, t.sex, t.age, t.head_img FROM"),
            "{sql}"
        );
        // And the prefix form (`selectAll(X.class, "p")` → `p + column`).
        let out = render(
            r#"JoinWrappers.lambda(UserDO.class)
                .selectAll(UserDO.class, "u.")
                .leftJoin(AddressDO.class, AddressDO::getUserId, UserDO::getId)
                .eq(UserDO::getId, 1)"#,
            &user_cols(),
            mysql(),
        );
        let sql = out.sql.expect("the chain renders");
        assert!(sql.contains("SELECT t.u.id, t.u.name,"), "{sql}");
    }

    #[test]
    fn a_custom_keyword_join_renders_its_clause() {
        // C-48: MPJ's string version puts the clause in the first argument, so
        // `join("FULL JOIN", …)` is a join the renderer reads — the keyword is
        // the clause and the rest is the class-join shape `leftJoin` already
        // takes. The raw fragment goes out verbatim after the keyword.
        for (keyword, clause) in [
            ("LEFT JOIN", "LEFT JOIN"),
            ("FULL JOIN", "FULL JOIN"),
            ("left join", "LEFT JOIN"),
        ] {
            let out = render(
                &format!(
                    r#"JoinWrappers.lambda(UserDO.class)
                .selectAll(UserDO.class)
                .join("{keyword}", "user_address addr on t.id = addr.user_id")
                .eq(UserDO::getId, 1)"#
                ),
                &user_cols(),
                mysql(),
            );
            assert_eq!(out.confidence, Confidence::Exact, "{keyword}: {out:?}");
            let sql = out.sql.expect("the chain renders");
            assert!(
                sql.contains(&format!(
                    "{clause} user_address addr on t.id = addr.user_id"
                )),
                "{keyword}: {sql}"
            );
        }
        // The class form reads the same: the keyword picks the clause and the
        // join takes its ordinal alias like every other class join.
        let out = render(
            r#"JoinWrappers.lambda(UserDO.class)
                .selectAll(UserDO.class)
                .join("INNER JOIN", AddressDO.class, AddressDO::getUserId, UserDO::getId)
                .eq(UserDO::getId, 1)"#,
            &user_cols(),
            mysql(),
        );
        assert_eq!(out.confidence, Confidence::Exact, "{out:?}");
        let sql = out.sql.expect("the chain renders");
        assert!(
            sql.contains("INNER JOIN user_address t1 ON t1.user_id = t.id"),
            "{sql}"
        );
    }

    #[test]
    fn condition_level_unsupported_methods_stay_partial() {
        // The line the structural rule must not cross: `.apply(...)` narrows a
        // filter, it does not change the row shape, so the statement is still
        // the reader's query minus one condition.
        for method in ["apply", "having"] {
            let text =
                format!(r#"new LambdaQueryWrapper<User>().{method}("x").eq(User::getId, 1)"#);
            let out = render(&text, &cols(), mysql());
            assert_eq!(
                out.confidence,
                Confidence::Partial,
                "{method} narrows a filter; it does not lose structure"
            );
            assert!(out.sql.is_some(), "{method}");
        }
    }

    #[test]
    fn an_unknown_field_is_unresolved_and_emits_no_sql() {
        let out = render(
            r#"new LambdaQueryWrapper<User>().eq(User::getNope, "A")"#,
            &cols(),
            mysql(),
        );
        assert_eq!(out.confidence, Confidence::Unresolved);
        assert_eq!(out.sql, None);
        assert!(
            out.message_keys
                .contains(&"wrapper.unknown_field".to_string())
        );
    }

    #[test]
    fn a_runtime_value_renders_as_a_placeholder_and_degrades_to_partial() {
        let out = render(
            r#"new LambdaQueryWrapper<User>().eq(User::getStatus, statusVar)"#,
            &cols(),
            mysql(),
        );
        assert_eq!(out.confidence, Confidence::Partial);
        assert_eq!(
            out.sql.as_deref().map(one_line).as_deref(),
            Some("SELECT * FROM sys_user WHERE status = ?")
        );
        assert!(
            out.message_keys
                .contains(&"wrapper.param_value".to_string())
        );
    }

    #[test]
    fn text_without_a_wrapper_is_unresolved() {
        let out = render("int x = 1;", &cols(), mysql());
        assert_eq!(out.confidence, Confidence::Unresolved);
        assert_eq!(out.sql, None);
        assert!(
            out.message_keys
                .contains(&"wrapper.not_a_wrapper".to_string())
        );
    }

    #[test]
    fn field_from_getter_handles_is_get_and_url_casing() {
        assert_eq!(field_from_getter("getStatus"), "status");
        assert_eq!(field_from_getter("isActive"), "active");
        assert_eq!(field_from_getter("getURL"), "URL");
    }

    /// 验收回归（2026-11-29 真机夹具）：与 `null` 比较的首参在一元方法上
    /// 同样要被识别成条件前缀，而不是被当成列名。`isNull` 自己的形状只吃一个
    /// 参数，因此两个实参里的第一个只能是条件。
    #[test]
    fn a_null_comparison_prefix_on_a_unary_method_is_stripped() {
        let out = render(
            r#"new LambdaQueryWrapper<User>().isNull(name == null, User::getName)"#,
            &cols(),
            mysql(),
        );
        assert_eq!(out.confidence, Confidence::Partial, "{out:?}");
        assert_eq!(
            out.sql.as_deref().map(one_line).as_deref(),
            Some("SELECT * FROM sys_user WHERE name IS NULL")
        );
        assert!(
            out.message_keys
                .contains(&sources::KEY_WRAPPER_CONDITION_RUNTIME.to_string()),
            "{:?}",
            out.message_keys
        );
    }

    /// 同一夹具的另一形态：逻辑与（`a != null && !a.isEmpty()`）作首参。
    #[test]
    fn a_logical_and_prefix_is_stripped() {
        let out = render(
            r#"new LambdaQueryWrapper<User>().eq(name != null && !name.isEmpty(), User::getName, name)"#,
            &cols(),
            mysql(),
        );
        assert_eq!(out.confidence, Confidence::Partial, "{out:?}");
        assert_eq!(
            out.sql.as_deref().map(one_line).as_deref(),
            Some("SELECT * FROM sys_user WHERE name = ?")
        );
        assert!(
            out.message_keys
                .contains(&sources::KEY_WRAPPER_CONDITION_RUNTIME.to_string()),
            "{:?}",
            out.message_keys
        );
    }

    #[test]
    fn in_with_a_literal_collection_expands_to_its_elements() {
        // W2-2 (C-43): a collection whose every element is a literal expands,
        // the reference's D331. The old expectation here was `IN (?)` — a
        // behaviour that contradicted the reference and left the preview with
        // one empty box for a list the source spelled out.
        let out = render(
            r#"new LambdaQueryWrapper<User>().in(User::getStatus, Arrays.asList("A", "B"))"#,
            &cols(),
            mysql(),
        );
        assert_eq!(out.confidence, Confidence::Exact, "{out:?}");
        assert_eq!(
            out.sql.as_deref().map(one_line).as_deref(),
            Some("SELECT * FROM sys_user WHERE status IN ('A', 'B')")
        );
    }

    #[test]
    fn in_with_a_collection_holding_a_runtime_element_stays_one_param() {
        // One non-literal element and the list's runtime length is unknown:
        // the whole argument stays the single `?` it was, not `IN (?, 'B')`.
        let out = render(
            r#"new LambdaQueryWrapper<User>().in(User::getStatus, Arrays.asList(status, "B"))"#,
            &cols(),
            mysql(),
        );
        assert_eq!(out.confidence, Confidence::Partial);
        assert_eq!(
            out.sql.as_deref().map(one_line).as_deref(),
            Some("SELECT * FROM sys_user WHERE status IN (?)")
        );
        assert_eq!(out.params, vec!["Arrays.asList(status, \"B\")".to_string()]);
    }

    /// W2-2 acceptance: four containers × string / numeric literals, and the
    /// two shapes that are deliberately not expanded.
    #[test]
    fn the_four_literal_containers_expand_for_strings_and_numbers() {
        let cases: [(&str, &str); 8] = [
            (
                r#"new LambdaQueryWrapper<User>().in(User::getStatus, Arrays.asList("A", "B"))"#,
                "SELECT * FROM sys_user WHERE status IN ('A', 'B')",
            ),
            (
                r#"new LambdaQueryWrapper<User>().in(User::getAge, Arrays.asList(1, 2))"#,
                "SELECT * FROM sys_user WHERE age IN (1, 2)",
            ),
            (
                r#"new LambdaQueryWrapper<User>().in(User::getStatus, List.of("A", "B"))"#,
                "SELECT * FROM sys_user WHERE status IN ('A', 'B')",
            ),
            (
                r#"new LambdaQueryWrapper<User>().in(User::getAge, List.of(1, 2))"#,
                "SELECT * FROM sys_user WHERE age IN (1, 2)",
            ),
            (
                r#"new LambdaQueryWrapper<User>().in(User::getStatus, Set.of("A", "B"))"#,
                "SELECT * FROM sys_user WHERE status IN ('A', 'B')",
            ),
            (
                r#"new LambdaQueryWrapper<User>().in(User::getAge, Set.of(1, 2))"#,
                "SELECT * FROM sys_user WHERE age IN (1, 2)",
            ),
            (
                r#"new LambdaQueryWrapper<User>().in(User::getStatus, new String[]{"A", "B"})"#,
                "SELECT * FROM sys_user WHERE status IN ('A', 'B')",
            ),
            (
                r#"new LambdaQueryWrapper<User>().in(User::getAge, new Integer[]{1, 2})"#,
                "SELECT * FROM sys_user WHERE age IN (1, 2)",
            ),
        ];
        for (src, expected) in cases {
            let out = render(src, &cols(), mysql());
            assert_eq!(out.confidence, Confidence::Exact, "src={src}\n{out:?}");
            assert_eq!(
                out.sql.as_deref().map(one_line).as_deref(),
                Some(expected),
                "src={src}"
            );
        }
    }

    #[test]
    fn a_quote_inside_an_expanded_string_is_escaped_and_numbers_stay_bare() {
        // String elements go through the dialect's quoting rule, numeric ones
        // do not — the same rule a hand-written value follows.
        let out = render(
            r#"new QueryWrapper<User>().in("name", Arrays.asList("O'Brien", 7L))"#,
            &cols(),
            mysql(),
        );
        assert_eq!(
            out.sql.as_deref().map(one_line).as_deref(),
            Some(r"SELECT * FROM sys_user WHERE name IN ('O''Brien', 7)")
        );
    }

    #[test]
    fn a_bare_of_or_an_unknown_receiver_is_not_a_collection_literal() {
        // `of(…)` with no receiver, or one the reference does not list, is a
        // runtime expression: nothing about it says the elements are the list.
        for src in [
            r#"new LambdaQueryWrapper<User>().in(User::getStatus, of("A", "B"))"#,
            r#"new LambdaQueryWrapper<User>().in(User::getStatus, foo.of("A", "B"))"#,
            r#"new LambdaQueryWrapper<User>().in(User::getStatus, ids)"#,
        ] {
            let out = render(src, &cols(), mysql());
            assert_eq!(out.confidence, Confidence::Partial, "src={src}");
            assert_eq!(
                out.sql.as_deref().map(one_line).as_deref(),
                Some("SELECT * FROM sys_user WHERE status IN (?)"),
                "src={src}"
            );
        }
    }

    #[test]
    fn an_empty_collection_literal_reports_the_empty_in() {
        let out = render(
            "new LambdaQueryWrapper<User>().in(User::getStatus, List.of())",
            &cols(),
            mysql(),
        );
        assert_eq!(out.confidence, Confidence::Partial);
        assert_eq!(
            out.sql.as_deref().map(one_line).as_deref(),
            Some("SELECT * FROM sys_user WHERE status IN (NULL)")
        );
        assert!(out.message_keys.contains(&"wrapper.empty_in".to_string()));
    }

    // Boolean condition prefixes (W1) --------------------------------

    // Boolean condition prefixes (W1) --------------------------------

    /// A runtime boolean prefix renders as if it held: the column and the value
    /// are read from the arguments after it, and the result says the assumption.
    #[test]
    fn a_runtime_boolean_prefix_is_stripped_and_downgrades_to_partial() {
        let out = render(
            r#"new LambdaQueryWrapper<User>().eq(StringUtils.hasText(x), User::getStatus, "A")"#,
            &cols(),
            mysql(),
        );
        assert_eq!(out.confidence, Confidence::Partial, "{out:?}");
        assert_eq!(
            out.sql.as_deref().map(one_line).as_deref(),
            Some("SELECT * FROM sys_user WHERE status = 'A'")
        );
        assert!(
            out.message_keys
                .contains(&sources::KEY_WRAPPER_CONDITION_RUNTIME.to_string()),
            "{:?}",
            out.message_keys
        );
        // The prefix is not a column: no unmapped-field key, no leftover trace
        // of the expression in the SQL.
        assert!(
            !out.message_keys
                .contains(&"wrapper.unknown_field".to_string()),
            "{:?}",
            out.message_keys
        );
        assert!(!out.sql.as_deref().unwrap_or_default().contains("hasText"));
        assert_eq!(
            out.chain.conditions,
            vec![CondNode::Leaf(Condition {
                connector: Connector::And,
                op: Op::Eq,
                column: "status".to_string(),
                values: vec![Value::Str("A".to_string())],
                flag: Some(FlagKind::Runtime),
                // The prefix text rides along for the page's tooltip.
                flag_source: Some("StringUtils.hasText(x)".to_string()),
            })]
        );
    }

    #[test]
    fn a_runtime_comparison_prefix_is_stripped_too() {
        let out = render(
            r#"new LambdaQueryWrapper<User>().eq(query.getStatus() != null, User::getStatus, "A")"#,
            &cols(),
            mysql(),
        );
        assert_eq!(out.confidence, Confidence::Partial, "{out:?}");
        assert_eq!(
            out.sql.as_deref().map(one_line).as_deref(),
            Some("SELECT * FROM sys_user WHERE status = 'A'")
        );
        assert!(
            out.message_keys
                .contains(&sources::KEY_WRAPPER_CONDITION_RUNTIME.to_string()),
            "{:?}",
            out.message_keys
        );
    }

    /// The unary shape: `isNull` takes one argument, so two means a prefix.
    #[test]
    fn a_runtime_prefix_on_a_unary_method_is_stripped() {
        let out = render(
            r#"new LambdaQueryWrapper<User>().isNull(query.getAge() != null, User::getAge)"#,
            &cols(),
            mysql(),
        );
        assert_eq!(out.confidence, Confidence::Partial, "{out:?}");
        assert_eq!(
            out.sql.as_deref().map(one_line).as_deref(),
            Some("SELECT * FROM sys_user WHERE age IS NULL")
        );
        assert!(
            out.message_keys
                .contains(&sources::KEY_WRAPPER_CONDITION_RUNTIME.to_string()),
            "{:?}",
            out.message_keys
        );
    }

    /// The guard against over-stripping: a string first argument is a string
    /// column (`between("create_time", start, end)` — MP's own string form), not
    /// a boolean prefix. Stripping it would read `start` as the column.
    #[test]
    fn a_string_first_argument_is_a_column_not_a_boolean_prefix() {
        let out = render(
            r#"new LambdaQueryWrapper<User>().between("create_time", start, end)"#,
            &cols(),
            mysql(),
        );
        assert_eq!(out.confidence, Confidence::Partial, "{out:?}");
        assert_eq!(
            out.sql.as_deref().map(one_line).as_deref(),
            Some("SELECT * FROM sys_user WHERE create_time BETWEEN ? AND ?")
        );
        assert!(
            !out.message_keys
                .contains(&sources::KEY_WRAPPER_CONDITION_RUNTIME.to_string()),
            "{:?}",
            out.message_keys
        );
        let CondNode::Leaf(leaf) = &out.chain.conditions[0] else {
            panic!("expected one leaf: {:?}", out.chain.conditions);
        };
        assert_eq!(leaf.column, "create_time");
        assert_eq!(leaf.flag, None);
    }

    /// The literal prefix keeps its fixed meaning: `true` renders, a `false`
    /// one never reaches the statement — but its row stays in the tree so the
    /// page can list it as a skipped condition (the reference's
    /// `defaultEnabled = flagSource != "false"`).
    #[test]
    fn a_literal_boolean_prefix_keeps_its_fixed_meaning() {
        let out = render(
            "new LambdaQueryWrapper<User>().eq(true, User::getStatus, \"A\")",
            &cols(),
            mysql(),
        );
        assert_eq!(out.confidence, Confidence::Exact, "{out:?}");
        assert_eq!(
            out.sql.as_deref().map(one_line).as_deref(),
            Some("SELECT * FROM sys_user WHERE status = 'A'")
        );

        let out = render(
            "new LambdaQueryWrapper<User>().eq(false, User::getStatus, \"A\")",
            &cols(),
            mysql(),
        );
        assert_eq!(out.confidence, Confidence::Exact, "{out:?}");
        assert_eq!(
            out.sql.as_deref().map(one_line).as_deref(),
            Some("SELECT * FROM sys_user")
        );
        assert_eq!(
            out.chain.conditions,
            vec![CondNode::Leaf(Condition {
                connector: Connector::And,
                op: Op::Eq,
                column: "status".to_string(),
                values: vec![Value::Str("A".to_string())],
                flag: Some(FlagKind::AlwaysFalse),
                flag_source: Some("false".to_string()),
            })]
        );
        assert!(param_sources(&out.chain.conditions).is_empty());
        assert!(out.params.is_empty(), "{:?}", out.params);
    }

    /// A `false` prefix is a *row*, not a condition: the statement keeps only
    /// the branches that can hold, and the skipped one contributes no `?`.
    #[test]
    fn an_always_false_condition_contributes_no_parameter() {
        let out = render(
            r#"new LambdaQueryWrapper<User>().eq(false, User::getAge, 18).eq(true, User::getStatus, "A").eq(User::getName, name)"#,
            &cols(),
            mysql(),
        );
        assert_eq!(out.confidence, Confidence::Partial, "{out:?}");
        let sql = out.sql.as_deref().map(one_line).expect("SQL");
        assert_eq!(
            sql,
            "SELECT * FROM sys_user WHERE status = 'A' AND name = ?"
        );
        // The skipped `18` is not a parameter and not a placeholder.
        assert_eq!(out.params, vec!["name".to_string()], "{out:?}");
        assert_eq!(sql.matches('?').count(), out.params.len());
        // All three rows are still there, in written order, with their flags.
        let flags: Vec<(String, Option<FlagKind>)> = out
            .chain
            .conditions
            .iter()
            .map(|node| match node {
                CondNode::Leaf(leaf) => (leaf.column.clone(), leaf.flag),
                CondNode::Group { .. } => panic!("expected leaves: {:?}", out.chain.conditions),
            })
            .collect();
        assert_eq!(
            flags,
            vec![
                ("age".to_string(), Some(FlagKind::AlwaysFalse)),
                ("status".to_string(), Some(FlagKind::AlwaysTrue)),
                ("name".to_string(), None),
            ]
        );
        // A skipped branch contributes a hint position neither: the remaining
        // `?` is an equality, so it carries no wildcard side.
        assert_eq!(out.param_hints, vec![None], "hints={:?}", out.param_hints);
    }

    /// The operator → wildcard side mapping the preview uses to backfill a
    /// typed value: `%v` for `likeLeft`, `v%` for `likeRight`, `%v%` for the
    /// plain form, and no hint at all for an equality.
    #[test]
    fn like_side_maps_every_fuzzy_operator() {
        let cases: &[(&str, Option<LikeSide>)] = &[
            (
                r#"new QueryWrapper<User>().likeLeft("username", keyword)"#,
                Some(LikeSide::Left),
            ),
            (
                r#"new QueryWrapper<User>().notLikeLeft("username", keyword)"#,
                Some(LikeSide::Left),
            ),
            (
                r#"new QueryWrapper<User>().like("username", keyword)"#,
                Some(LikeSide::Anywhere),
            ),
            (
                r#"new QueryWrapper<User>().notLike("username", keyword)"#,
                Some(LikeSide::Anywhere),
            ),
            (
                r#"new QueryWrapper<User>().likeRight("username", keyword)"#,
                Some(LikeSide::Right),
            ),
            (
                r#"new QueryWrapper<User>().notLikeRight("username", keyword)"#,
                Some(LikeSide::Right),
            ),
            (r#"new QueryWrapper<User>().eq("username", keyword)"#, None),
        ];
        for (src, expected) in cases {
            let out = render(src, &hint_cols(), mysql());
            assert_eq!(
                out.params,
                vec!["keyword".to_string()],
                "src={src}\nparams={:?}",
                out.params
            );
            assert_eq!(
                out.param_hints,
                vec![*expected],
                "src={src}\nhints={:?}",
                out.param_hints
            );
        }
    }

    /// The demo chain: only the runtime value becomes a `?` (the literal
    /// patterns render their `%` into the SQL), so `params` and `param_hints`
    /// each hold exactly one entry — and they line up.
    #[test]
    fn a_like_chain_carries_one_hint_per_parameter() {
        let out = render(
            "new QueryWrapper<User>()\n\
             .likeLeft(\"username\", keyword)\n\
             .notLike(\"email\", \"test\")\n\
             .notLikeRight(true, \"password\", \"123\")\n\
             .notLikeLeft(\"remark\", \"tmp\")",
            &hint_cols(),
            mysql(),
        );
        assert_eq!(
            out.sql.as_deref().map(one_line).as_deref(),
            Some(
                "SELECT * FROM sys_user WHERE username LIKE ? AND email NOT LIKE '%test%' \
                 AND password NOT LIKE '123%' AND remark NOT LIKE '%tmp'"
            ),
            "{:?}",
            out.sql
        );
        assert_eq!(out.params, vec!["keyword".to_string()], "{out:?}");
        assert_eq!(
            out.param_hints,
            vec![Some(LikeSide::Left)],
            "hints={:?}",
            out.param_hints
        );
    }

    /// Hints follow the parameters' order, not the operators' kind: an `eq`
    /// before a `like` must give `[None, Some(Anywhere)]`.
    #[test]
    fn a_mixed_chain_keeps_the_hint_order_of_its_parameters() {
        let out = render(
            "new LambdaQueryWrapper<User>().eq(User::getStatus, statusVar).like(User::getName, nameVar)",
            &cols(),
            mysql(),
        );
        assert_eq!(
            out.params,
            vec!["statusVar".to_string(), "nameVar".to_string()],
            "{out:?}"
        );
        assert_eq!(
            out.param_hints,
            vec![None, Some(LikeSide::Anywhere)],
            "hints={:?}",
            out.param_hints
        );
    }

    /// The group form: the prefix sits where the lambda would, so it has to go
    /// before the arguments are joined into call text.
    #[test]
    fn a_group_prefix_is_stripped_before_the_group_is_read() {
        let out = render(
            r#"new LambdaQueryWrapper<User>().and(StringUtils.hasText(x), w -> w.eq(User::getId, 1))"#,
            &cols(),
            mysql(),
        );
        assert_eq!(out.confidence, Confidence::Partial, "{out:?}");
        assert_eq!(
            out.sql.as_deref().map(one_line).as_deref(),
            Some("SELECT * FROM sys_user WHERE (id = 1)")
        );
        assert!(
            out.message_keys
                .contains(&sources::KEY_WRAPPER_CONDITION_RUNTIME.to_string()),
            "{:?}",
            out.message_keys
        );

        // A literal `false` group never adds its conditions; `true` is exact.
        let out = render(
            r#"new LambdaQueryWrapper<User>().and(false, w -> w.eq(User::getId, 1))"#,
            &cols(),
            mysql(),
        );
        assert_eq!(out.confidence, Confidence::Exact, "{out:?}");
        assert_eq!(
            out.sql.as_deref().map(one_line).as_deref(),
            Some("SELECT * FROM sys_user")
        );

        let out = render(
            r#"new LambdaQueryWrapper<User>().and(true, w -> w.eq(User::getId, 1))"#,
            &cols(),
            mysql(),
        );
        assert_eq!(out.confidence, Confidence::Exact, "{out:?}");
        assert_eq!(
            out.sql.as_deref().map(one_line).as_deref(),
            Some("SELECT * FROM sys_user WHERE (id = 1)")
        );
    }

    // -----------------------------------------------------------------------
    // W3: the group family — `nested` / `not` / `func`
    // -----------------------------------------------------------------------

    /// `nested(consumer)` is its own parenthesized block, joined like `and`
    /// (the reference's `parseGroupFlagged` → `parseGroup`).
    #[test]
    fn nested_renders_a_parenthesized_block_like_and() {
        assert_eq!(
            exact_sql(
                r#"new LambdaQueryWrapper<User>().nested(w -> w.eq(User::getStatus, "A").eq(User::getAge, 18))"#,
                mysql()
            ),
            "SELECT * FROM sys_user WHERE (status = 'A' AND age = 18)"
        );
        // Same tree as `and(consumer)`.
        assert_eq!(
            exact_sql(
                r#"new LambdaQueryWrapper<User>().and(w -> w.eq(User::getStatus, "A").eq(User::getAge, 18))"#,
                mysql()
            ),
            "SELECT * FROM sys_user WHERE (status = 'A' AND age = 18)"
        );
    }

    /// `not(consumer)` negates the group, the reference's
    /// `Condition.Group(Connector.AND, children, negated = true)`.
    #[test]
    fn not_negates_its_group() {
        assert_eq!(
            exact_sql(
                r#"new LambdaQueryWrapper<User>().not(w -> w.eq(User::getStatus, "A"))"#,
                mysql()
            ),
            "SELECT * FROM sys_user WHERE NOT (status = 'A')"
        );
    }

    /// `func(consumer)` expands the consumer's conditions in place — no
    /// parentheses (the reference's `conditions += children`).
    #[test]
    fn func_without_a_flag_expands_the_conditions_inline() {
        assert_eq!(
            exact_sql(
                r#"new LambdaQueryWrapper<User>().func(w -> w.eq(User::getStatus, "A"))"#,
                mysql()
            ),
            "SELECT * FROM sys_user WHERE status = 'A'"
        );
        // Several conditions from the lambda keep their AND order, unparenthesized.
        assert_eq!(
            exact_sql(
                r#"new LambdaQueryWrapper<User>().func(w -> w.eq(User::getStatus, "A").eq(User::getAge, 18))"#,
                mysql()
            ),
            "SELECT * FROM sys_user WHERE status = 'A' AND age = 18"
        );
    }

    /// `func(condition, consumer)`: with a flag the child conditions become an
    /// AND group — the reference's `Condition.Group(Connector.AND, children)`
    /// hangs the flag on.
    #[test]
    fn func_with_a_flag_wraps_the_conditions_in_a_group() {
        assert_eq!(
            exact_sql(
                r#"new LambdaQueryWrapper<User>().func(true, w -> w.eq(User::getStatus, "A"))"#,
                mysql()
            ),
            "SELECT * FROM sys_user WHERE (status = 'A')"
        );
    }

    /// A literal `false` first argument switches the block off entirely.
    #[test]
    fn a_literal_false_flag_drops_the_whole_group() {
        for method in ["nested", "func"] {
            let src = format!(
                r#"new LambdaQueryWrapper<User>().eq(User::getAge, 20).{method}(false, w -> w.eq(User::getStatus, "A"))"#
            );
            assert_eq!(
                exact_sql(&src, mysql()),
                "SELECT * FROM sys_user WHERE age = 20",
                "method={method}"
            );
        }
        assert_eq!(
            exact_sql(
                r#"new LambdaQueryWrapper<User>().not(false, w -> w.eq(User::getStatus, "A"))"#,
                mysql()
            ),
            "SELECT * FROM sys_user"
        );
    }

    /// A runtime flag renders "held" and downgrades — the runtime may contradict
    /// it, so the confidence cannot stay `Exact`.
    #[test]
    fn a_runtime_flag_renders_the_group_and_downgrades() {
        let out = render(
            r#"new LambdaQueryWrapper<User>().nested(StringUtils.hasText(q.getStatus()), w -> w.eq(User::getStatus, "A"))"#,
            &cols(),
            mysql(),
        );
        assert_eq!(out.confidence, Confidence::Partial, "{out:?}");
        assert_eq!(
            out.sql.as_deref().map(one_line).as_deref(),
            Some("SELECT * FROM sys_user WHERE (status = 'A')")
        );
        assert!(
            out.message_keys
                .contains(&sources::KEY_WRAPPER_CONDITION_RUNTIME.to_string()),
            "keys={:?}",
            out.message_keys
        );
    }

    /// Groups nest: `and(… nested(…) …)` keeps the connectors in order, and a
    /// `not` inside a group renders `NOT (…)` at the inner level.
    #[test]
    fn groups_nest_and_keep_their_connectors() {
        assert_eq!(
            exact_sql(
                r#"new LambdaQueryWrapper<User>().and(w -> w.eq(User::getStatus, "A").nested(w2 -> w2.eq(User::getAge, 18)))"#,
                mysql()
            ),
            "SELECT * FROM sys_user WHERE (status = 'A' AND (age = 18))"
        );
        assert_eq!(
            exact_sql(
                r#"new LambdaQueryWrapper<User>().eq(User::getAge, 20).and(w -> w.not(w2 -> w2.eq(User::getStatus, "A")))"#,
                mysql()
            ),
            "SELECT * FROM sys_user WHERE age = 20 AND (NOT (status = 'A'))"
        );
    }

    /// The group row's label in the preview carries the same text as the SQL,
    /// so a `not` row reads `NOT (…)` there too.
    #[test]
    fn a_not_group_label_carries_the_negation() {
        let chain = render(
            r#"new LambdaQueryWrapper<User>().not(w -> w.eq(User::getStatus, "A"))"#,
            &cols(),
            mysql(),
        )
        .chain;
        let labels = condition_labels(&chain.conditions, mysql());
        assert_eq!(
            labels.first().map(|(_, label)| label.as_str()),
            Some("NOT (status = 'A')")
        );
    }

    // ------------------------------------------------------------------
    // W4: orderBy / orderByStr / groupByStr / first / comment
    // ------------------------------------------------------------------

    #[test]
    fn order_by_strips_both_boolean_prefixes_and_descends_on_false() {
        // `orderBy(condition, isAsc, R...)`: two literal booleans lead the call.
        let out = render(
            "new LambdaQueryWrapper<User>().orderBy(true, false, User::getAge)",
            &cols(),
            mysql(),
        );
        assert_eq!(out.confidence, Confidence::Exact, "{out:?}");
        assert_eq!(
            out.sql.as_deref().map(one_line).as_deref(),
            Some("SELECT * FROM sys_user ORDER BY age DESC")
        );
    }

    #[test]
    fn order_by_true_is_ascending() {
        let out = render(
            "new LambdaQueryWrapper<User>().orderBy(true, true, User::getAge)",
            &cols(),
            mysql(),
        );
        assert_eq!(out.confidence, Confidence::Exact, "{out:?}");
        assert_eq!(
            out.sql.as_deref().map(one_line).as_deref(),
            Some("SELECT * FROM sys_user ORDER BY age ASC")
        );
    }

    #[test]
    fn order_by_with_a_runtime_condition_keeps_the_first_argument_as_a_column() {
        // The reference's `orderBy` branch recognises the condition prefix only
        // as a literal `true`/`false`; anything else stays in the argument
        // list. `hasText(x)` is not a column, so the chain refuses rather than
        // guessing which argument to drop.
        let out = render(
            "new LambdaQueryWrapper<User>().orderBy(StringUtils.hasText(x), true, User::getAge)",
            &cols(),
            mysql(),
        );
        assert_eq!(out.confidence, Confidence::Unresolved, "{out:?}");
        assert_eq!(out.sql, None);
    }

    #[test]
    fn order_by_str_keeps_the_string_column_verbatim_and_is_always_ascending() {
        // MPJ's `orderByStr` has no `isAsc` parameter: every item is ASC, and
        // no `DESC` is emitted. The string may carry its table alias.
        let out = render(
            r#"new LambdaQueryWrapper<User>().orderByStr("t.create_time")"#,
            &cols(),
            mysql(),
        );
        assert_eq!(out.confidence, Confidence::Exact, "{out:?}");
        let sql = one_line(out.sql.as_deref().expect("the chain renders"));
        assert_eq!(sql, "SELECT * FROM sys_user ORDER BY t.create_time ASC");
        assert!(!sql.contains("DESC"), "{sql}");
    }

    #[test]
    fn group_by_str_passes_the_string_column_through() {
        let out = render(
            r#"new LambdaQueryWrapper<User>().groupByStr("t.status")"#,
            &cols(),
            mysql(),
        );
        assert_eq!(out.confidence, Confidence::Exact, "{out:?}");
        assert_eq!(
            out.sql.as_deref().map(one_line).as_deref(),
            Some("SELECT * FROM sys_user GROUP BY t.status")
        );
    }

    #[test]
    fn first_renders_before_select() {
        let out = render(
            r#"new LambdaQueryWrapper<User>().first("/*+ INDEX(t idx) */").eq(User::getStatus, "A")"#,
            &cols(),
            mysql(),
        );
        assert_eq!(out.confidence, Confidence::Exact, "{out:?}");
        assert_eq!(
            out.sql.as_deref().map(one_line).as_deref(),
            Some("/*+ INDEX(t idx) */ SELECT * FROM sys_user WHERE status = 'A'")
        );
    }

    #[test]
    fn comment_renders_at_the_end_of_the_statement() {
        // MP appends `sqlComment` last (`Join.comment`: "会拼接在 sql 的最后面"),
        // and the reference's generator does the same — after every clause.
        let out = render(
            r#"new LambdaQueryWrapper<User>().eq(User::getStatus, "A").comment("统计")"#,
            &cols(),
            mysql(),
        );
        assert_eq!(out.confidence, Confidence::Exact, "{out:?}");
        let sql = one_line(out.sql.as_deref().expect("the chain renders"));
        assert_eq!(sql, "SELECT * FROM sys_user WHERE status = 'A' /* 统计 */");
        assert!(sql.ends_with("/* 统计 */"), "the comment goes last: {sql}");
    }

    #[test]
    fn a_question_mark_inside_a_comment_is_not_a_placeholder() {
        // `comment("trace=?")` renders `/* trace=? */` and binds nothing.
        let out = render(
            r#"new LambdaQueryWrapper<User>().comment("trace=?").eq(User::getStatus, "A")"#,
            &cols(),
            mysql(),
        );
        assert_eq!(out.confidence, Confidence::Exact, "{out:?}");
        assert!(out.params.is_empty(), "{out:?}");
        let sql = one_line(out.sql.as_deref().expect("the chain renders"));
        assert!(sql.ends_with("/* trace=? */"), "{sql}");
    }

    // W5: the fragment and map families (`inSql`/`apply`/`applyFunc`/`allEq`/
    // `setEntity`), the reference's `QueryWrapperParser` parsers of the same
    // names. -----------------------------------------------

    #[test]
    fn in_sql_renders_the_sub_select_verbatim_and_stays_partial() {
        let out = render(
            r#"new LambdaQueryWrapper<User>().inSql(User::getId, "select id from t2")"#,
            &cols(),
            mysql(),
        );
        assert_eq!(out.confidence, Confidence::Partial, "{out:?}");
        assert_eq!(
            out.sql.as_deref().map(one_line).as_deref(),
            Some("SELECT * FROM sys_user WHERE id IN (select id from t2)")
        );
        assert!(
            out.message_keys
                .contains(&"wrapper.raw_fragment".to_string())
        );
        // It renders — it is not a dropped method any more.
        assert!(!out.chain.unsupported.contains(&"inSql".to_string()));
    }

    #[test]
    fn not_in_sql_negates_the_operator() {
        let out = render(
            r#"new LambdaQueryWrapper<User>().notInSql(User::getId, "select id from t2")"#,
            &cols(),
            mysql(),
        );
        assert_eq!(out.confidence, Confidence::Partial, "{out:?}");
        assert_eq!(
            out.sql.as_deref().map(one_line).as_deref(),
            Some("SELECT * FROM sys_user WHERE id NOT IN (select id from t2)")
        );
    }

    #[test]
    fn apply_renders_its_fragment_instead_of_being_unsupported() {
        let out = render(
            r#"new LambdaQueryWrapper<User>().apply("1 = 1")"#,
            &cols(),
            mysql(),
        );
        assert_eq!(out.confidence, Confidence::Partial, "{out:?}");
        let sql = one_line(out.sql.as_deref().expect("the fragment renders"));
        assert_eq!(sql, "SELECT * FROM sys_user WHERE 1 = 1");
        assert!(
            !out.chain.unsupported.contains(&"apply".to_string()),
            "`apply` must no longer be recorded as unsupported: {:?}",
            out.chain.unsupported
        );
    }

    #[test]
    fn apply_fills_brace_bindings_and_keeps_its_place_in_the_order() {
        // `{0}` is a runtime value → `?`; the fragment lands between the two
        // equalities in call order.
        let out = render(
            r#"new LambdaQueryWrapper<User>().eq(User::getId, 1).apply("status = {0}", status).eq(User::getAge, 18)"#,
            &cols(),
            mysql(),
        );
        assert_eq!(out.confidence, Confidence::Partial, "{out:?}");
        let sql = one_line(out.sql.as_deref().expect("renders"));
        assert!(sql.contains("id = 1 AND status = ? AND age = 18"), "{sql}");
        assert_eq!(out.params, vec!["status".to_string()]);
    }

    #[test]
    fn apply_func_expands_its_column_slots() {
        // MPJ's `applyFunc("concat(%s,%s) is not null", func -> func.accept(…))`
        let out = render(
            r#"new MPJLambdaWrapper<User>()
                .applyFunc("concat(%s, '-', %s) is not null", func -> func.accept(User::getName, User::getStatus))"#,
            &cols(),
            mysql(),
        );
        assert_eq!(out.confidence, Confidence::Partial, "{out:?}");
        let sql = one_line(out.sql.as_deref().expect("renders"));
        assert!(
            sql.contains("WHERE concat(t.name, '-', t.status) is not null"),
            "{sql}"
        );
    }

    #[test]
    fn all_eq_expands_a_map_literal_into_equalities() {
        let out = render(
            r#"new LambdaQueryWrapper<User>().allEq(Map.of("status", "A", "age", 18))"#,
            &cols(),
            mysql(),
        );
        assert_eq!(out.confidence, Confidence::Exact, "{out:?}");
        assert_eq!(
            out.sql.as_deref().map(one_line).as_deref(),
            Some("SELECT * FROM sys_user WHERE (status = 'A' AND age = 18)")
        );
    }

    #[test]
    fn all_eq_with_null2isnull_turns_a_null_entry_into_is_null() {
        let out = render(
            r#"new LambdaQueryWrapper<User>().allEq(Map.of("status", null, "age", 18), true)"#,
            &cols(),
            mysql(),
        );
        let sql = one_line(out.sql.as_deref().expect("renders"));
        assert_eq!(
            sql,
            "SELECT * FROM sys_user WHERE (status IS NULL AND age = 18)"
        );
        // Every entry is a literal, so nothing is left to the runtime.
        assert_eq!(out.confidence, Confidence::Exact, "{out:?}");
    }

    #[test]
    fn a_null_entry_without_null2isnull_stays_an_equality() {
        // The reference's rule: only `null2IsNull == true` turns a null entry
        // into `IS NULL`; otherwise it renders `= NULL` like any value.
        let out = render(
            r#"new LambdaQueryWrapper<User>().allEq(Map.of("status", null))"#,
            &cols(),
            mysql(),
        );
        let sql = one_line(out.sql.as_deref().expect("renders"));
        assert_eq!(sql, "SELECT * FROM sys_user WHERE (status = NULL)");
    }

    #[test]
    fn a_variable_map_renders_the_reference_placeholder() {
        // The reference's `parseAllEq`: a Map whose entries only exist at
        // runtime renders `<Map 等值条件: col = ? AND col = ? ...>` — the text is
        // its literal, Chinese brackets included, and it carries no `?`.
        let out = render(
            r#"new LambdaQueryWrapper<User>().allEq(paramMap)"#,
            &cols(),
            mysql(),
        );
        assert_eq!(out.confidence, Confidence::Partial, "{out:?}");
        assert_eq!(
            out.sql.as_deref().map(one_line).as_deref(),
            Some("SELECT * FROM sys_user WHERE <Map 等值条件: col = ? AND col = ? ...>")
        );
        assert!(out.params.is_empty(), "{:?}", out.params);
    }

    #[test]
    fn all_eq_stays_parenthesized_next_to_an_or() {
        // The reference's `parseAllEq` returns a `Condition.Group(AND, …)`, so
        // `.allEq(…).or().eq(…)` means `(a AND b) OR c`, not `a AND b OR c`.
        let out = render(
            r#"new LambdaQueryWrapper<User>().allEq(Map.of("status", "A", "age", 18)).or().eq(User::getId, 1)"#,
            &cols(),
            mysql(),
        );
        assert_eq!(
            out.sql.as_deref().map(one_line).as_deref(),
            Some("SELECT * FROM sys_user WHERE (status = 'A' AND age = 18) OR id = 1")
        );
    }

    #[test]
    fn all_eq_condition_prefix_false_drops_the_call() {
        for text in [
            r#"new LambdaQueryWrapper<User>().allEq(false, Map.of("status", "A"))"#,
            r#"new LambdaQueryWrapper<User>().allEq(Map.of("status", "A"), false)"#,
        ] {
            let out = render(text, &cols(), mysql());
            assert_eq!(out.sql.as_deref().map(one_line).as_deref(), {
                // The second form's trailing `false` is `null2IsNull`, not a
                // flag — it must still render the entry.
                if text.contains("allEq(false") {
                    Some("SELECT * FROM sys_user")
                } else {
                    Some("SELECT * FROM sys_user WHERE (status = 'A')")
                }
            });
        }
    }

    #[test]
    fn set_entity_expands_every_column_with_its_own_parameter_key() {
        let out = render(
            r#"new LambdaQueryWrapper<User>().setEntity(query)"#,
            &cols(),
            mysql(),
        );
        assert_eq!(out.confidence, Confidence::Partial, "{out:?}");
        let sql = one_line(out.sql.as_deref().expect("renders"));
        assert_eq!(
            sql,
            "SELECT * FROM sys_user WHERE id = ? AND name = ? AND status = ? AND age = ? AND created_at = ?"
        );
        // One key per column, prefixed by the argument's text (D255).
        assert_eq!(
            out.params,
            vec![
                "query.id",
                "query.name",
                "query.status",
                "query.age",
                "query.created_at"
            ]
        );
    }

    #[test]
    fn set_entity_without_a_projection_stays_unsupported_with_a_reason() {
        // No field-to-column projection: expanding would invent columns, so
        // the call is dropped with a note instead.
        let empty = EntityColumns::new("User", "sys_user");
        let out = render(
            r#"new LambdaQueryWrapper<User>().setEntity(query)"#,
            &empty,
            mysql(),
        );
        assert_eq!(out.confidence, Confidence::Partial, "{out:?}");
        assert!(
            out.chain.unsupported.contains(&"setEntity".to_string()),
            "{:?}",
            out.chain.unsupported
        );
        assert!(
            out.notes
                .iter()
                .any(|note| note.contains("no field-to-column projection")),
            "{:?}",
            out.notes
        );
    }

    /// The user's own chain from the T-D303 report: every column it names is
    /// declared by `BaseEntity`, and before the parent was read each one came
    /// back as `cannot map … (field not in EntityColumns)`.
    const INHERITED_CHAIN: &str = r#"new LambdaQueryWrapper<User>()
        .eq(StringUtils.hasText(query.getUsername()), User::getUsername, query.getUsername())
        .eq(query.getStatus() != null, User::getStatus, query.getStatus())
        .ne(query.getAge() != null, User::getAge, query.getAge())"#;

    const INHERITED_BASE: &str = r#"class BaseEntity {
        private String username;
        private Integer age;
    }"#;

    const INHERITED_USER: &str = r#"@TableName("sys_user")
    class User extends BaseEntity {
        private String status;
    }"#;

    #[test]
    fn a_parent_field_maps_to_its_column_instead_of_failing() {
        use crate::analyze::entity;
        let model = entity::parse_entity_chain("User", &[INHERITED_USER, INHERITED_BASE]);
        let columns = model.columns();
        assert!(columns.unread_parents.is_empty());
        let out = render(INHERITED_CHAIN, &columns, mysql());
        assert_eq!(out.confidence, Confidence::Partial, "{out:?}");
        assert!(
            out.notes.iter().all(|note| !note.contains("cannot map")),
            "{:?}",
            out.notes
        );
        assert!(
            !out.message_keys
                .iter()
                .any(|key| key.contains("column_unmapped")),
            "{:?}",
            out.message_keys
        );
        let sql = one_line(out.sql.as_deref().expect("a partial render carries SQL"));
        assert_eq!(
            sql,
            "SELECT * FROM sys_user WHERE username = ? AND status = ? AND age <> ?"
        );
    }

    #[test]
    fn an_unreadable_parent_changes_the_reason_not_the_verdict() {
        let mut columns =
            EntityColumns::new("User", "sys_user").with_column("status", "status", "varchar");
        columns.unread_parents = vec!["BaseEntity".to_string()];
        let out = render(
            r#"new LambdaQueryWrapper<User>().eq(User::getUsername, "x")"#,
            &columns,
            mysql(),
        );
        // The column still cannot be named, so still no SQL — only the reason
        // stops blaming the field.
        assert_eq!(out.confidence, Confidence::Unresolved, "{out:?}");
        assert!(out.sql.is_none());
        assert!(
            out.message_keys
                .iter()
                .any(|key| key == "wrapper.column_unmapped_parent"),
            "{:?}",
            out.message_keys
        );
        assert!(
            out.notes.iter().any(|note| note
                .contains("extends `BaseEntity` whose source is not in the project index")),
            "{:?}",
            out.notes
        );
        assert!(
            out.notes
                .iter()
                .all(|note| !note.contains("field not in EntityColumns")),
            "{:?}",
            out.notes
        );
    }

    // -----------------------------------------------------------------------
    // T-D304: `@Version` / `@TableLogic` injection
    // -----------------------------------------------------------------------

    /// Abridged from
    /// `mybatis-plus-demo/src/main/java/cn/song/mybatisplusdemo/repro/d254/`
    /// (`D254BaseEntity.java` / `D254UserEntity.java`): the parent declares
    /// `@Version` and `@TableLogic`, the child hides both fields with plain
    /// declarations. MyBatis-Plus reads the child's copy (Java field hiding), so
    /// the parent's annotations stop applying.
    const D254_BASE: &str = r#"
public class D254BaseEntity implements Serializable {
    @TableId
    private Long id;
    @TableField(fill = FieldFill.INSERT)
    private LocalDateTime createTime;
    @Version
    private Integer version;
    @TableLogic
    private Integer deleted;
}"#;

    const D254_USER: &str = r#"
@TableName("d254_user")
public class D254UserEntity extends D254BaseEntity {
    @TableId
    private Long id;
    @TableField("created_at")
    private LocalDateTime createTime;
    private Integer version;
    private Integer deleted;
    private String username;
}"#;

    /// The same child, but declaring the two annotations itself.
    ///
    /// `id` is repeated here only because this branch reads one class body at a
    /// time (parent-field merging lands with T-D303); the real fixture inherits
    /// it from `D254BaseEntity`.
    const D254_USER_ANNOTATED: &str = r#"
@TableName("d254_user")
public class D254UserEntity extends D254BaseEntity {
    @TableId
    private Long id;
    @Version
    private Integer version;
    @TableLogic
    private Integer deleted;
    private String username;
}"#;

    const D254_ADDRESS: &str = r#"
@TableName("d254_address")
public class D254AddressEntity {
    @TableId
    private Long id;
    private Long userId;
    @TableLogic
    private Integer deleted;
}"#;

    fn columns_of(class: &str, java: &str) -> EntityColumns {
        crate::analyze::entity::parse_entity(class, java).columns()
    }

    #[test]
    fn a_parent_annotation_hidden_by_the_subclass_is_not_injected() {
        // Control: the parent alone carries both annotations, so both
        // statements do get their injection.
        let parent = columns_of("D254BaseEntity", D254_BASE);
        let select = render(
            "new LambdaQueryWrapper<D254BaseEntity>().eq(D254BaseEntity::getId, 1)",
            &parent,
            mysql(),
        );
        assert!(
            one_line(select.sql.as_deref().expect("SQL")).contains("deleted = 0"),
            "{select:?}"
        );
        let update = render(
            "new LambdaUpdateWrapper<D254BaseEntity>().eq(D254BaseEntity::getId, 1)",
            &parent,
            mysql(),
        );
        assert_eq!(update.params, vec!["version".to_string()], "{update:?}");

        // The subclass hides both fields, so neither annotation applies.
        let child = columns_of("D254UserEntity", D254_USER);
        assert_eq!(child.intercepts.version, None);
        assert_eq!(child.intercepts.logic_delete, None);
        let select = render(
            r#"new LambdaQueryWrapper<D254UserEntity>().eq(D254UserEntity::getUsername, "a")"#,
            &child,
            mysql(),
        );
        let sql = one_line(select.sql.as_deref().expect("SQL"));
        assert!(!sql.contains("deleted"), "{sql}");
        let update = render(
            r#"new LambdaUpdateWrapper<D254UserEntity>().eq(D254UserEntity::getUsername, "a")"#,
            &child,
            mysql(),
        );
        let sql = one_line(update.sql.as_deref().expect("SQL"));
        assert!(!sql.contains("version"), "{sql}");
        assert!(update.params.is_empty(), "{update:?}");
    }

    #[test]
    fn a_subclass_that_declares_the_annotations_gets_them_injected() {
        let columns = columns_of("D254UserEntity", D254_USER_ANNOTATED);
        let select = render(
            r#"new LambdaQueryWrapper<D254UserEntity>().eq(D254UserEntity::getUsername, "a")"#,
            &columns,
            mysql(),
        );
        let sql = one_line(select.sql.as_deref().expect("SQL"));
        assert!(sql.ends_with("AND deleted = 0"), "{sql}");

        // A join-update is the one shape with a SET list, so both sides of the
        // optimistic lock are visible there.
        let update = render(
            r#"JoinWrappers.update(D254UserEntity.class)
                .set(D254UserEntity::getUsername, "b")
                .eq(D254UserEntity::getUsername, "a")"#,
            &columns,
            mysql(),
        );
        let sql = one_line(update.sql.as_deref().expect("SQL"));
        assert!(
            sql.contains("SET t.username = 'b', t.version = t.version + 1"),
            "{sql}"
        );
        assert!(
            sql.contains("WHERE t.username = 'a' AND t.version = ?"),
            "{sql}"
        );
        assert_eq!(update.params, vec!["version".to_string()], "{update:?}");
    }

    #[test]
    fn a_join_delete_stays_a_delete_and_gains_only_the_logic_delete_condition() {
        // The reference has no direct test for `delete(wrapper)` + `@TableLogic`
        // staying a DELETE (plan §2.2-7); this port's only DELETE shape is the
        // MPJ join delete, so it pins the same rule there.
        let columns = columns_of("D254UserEntity", D254_USER_ANNOTATED);
        let out = render(
            r#"JoinWrappers.delete(D254UserEntity.class)
                .eq(D254UserEntity::getUsername, "a")"#,
            &columns,
            mysql(),
        );
        let sql = one_line(out.sql.as_deref().expect("SQL"));
        assert!(sql.starts_with("DELETE t FROM d254_user t"), "{sql}");
        assert!(
            sql.ends_with("WHERE t.username = 'a' AND t.deleted = 0"),
            "{sql}"
        );
        assert!(!sql.contains("UPDATE"), "{sql}");
    }

    #[test]
    fn a_joined_entity_puts_its_logic_delete_on_the_join_on() {
        let columns = columns_of("D254UserEntity", D254_USER_ANNOTATED)
            .with_related(columns_of("D254AddressEntity", D254_ADDRESS));
        let out = render(
            r#"JoinWrappers.lambda(D254UserEntity.class)
                .selectAll(D254UserEntity.class)
                .leftJoin(D254AddressEntity.class, D254AddressEntity::getUserId, D254UserEntity::getId)
                .eq(D254UserEntity::getUsername, "a")"#,
            &columns,
            mysql(),
        );
        let sql = one_line(out.sql.as_deref().expect("SQL"));
        assert!(
            sql.contains(
                "LEFT JOIN d254_address t1 \
                 ON t1.user_id = t.id AND t1.deleted = 0"
            ),
            "{sql}"
        );
        assert!(
            sql.contains("WHERE t.username = 'a' AND t.deleted = 0"),
            "{sql}"
        );
    }

    #[test]
    fn an_unreadable_parent_leaves_a_mapped_field_alone() {
        let mut with_parent = cols();
        with_parent.unread_parents = vec!["BaseEntity".to_string()];
        let chain = r#"new LambdaQueryWrapper<User>().eq(User::getStatus, "A")"#;
        let out = render(chain, &with_parent, mysql());
        let baseline = render(chain, &cols(), mysql());
        assert_eq!(out.confidence, baseline.confidence, "{out:?}");
        assert_eq!(out.notes, baseline.notes);
        assert!(
            out.message_keys
                .iter()
                .all(|key| key != "wrapper.column_unmapped_parent"),
            "{:?}",
            out.message_keys
        );
    }

    #[test]
    fn a_nested_sub_select_is_not_injected() {
        // Hard rule (plan §4): the injection belongs to the statement the user
        // wrote. A sub-select — here the joined entity's `in(…, sub -> …)` —
        // keeps its own conditions, even though that entity declares
        // `@TableLogic` too.
        let columns = columns_of("D254UserEntity", D254_USER_ANNOTATED)
            .with_related(columns_of("D254AddressEntity", D254_ADDRESS));
        let out = render(
            r#"JoinWrappers.lambda(D254UserEntity.class)
                .in(D254UserEntity::getId, D254AddressEntity.class, sub -> sub
                    .eq(D254AddressEntity::getUserId, D254UserEntity::getId))
                .eq(D254UserEntity::getUsername, "a")"#,
            &columns,
            mysql(),
        );
        let sql = one_line(out.sql.as_deref().expect("SQL"));
        assert_eq!(sql.matches("deleted = 0").count(), 1, "{sql}");
        assert!(sql.ends_with("t.username = 'a' AND t.deleted = 0"), "{sql}");
    }

    #[test]
    fn the_injected_condition_lands_before_order_by_and_last() {
        // Hard rule (plan §1): the condition joins the top-level WHERE, so a
        // trailing `ORDER BY` / `last` stays last.
        let columns = columns_of("D254UserEntity", D254_USER_ANNOTATED);
        let out = render(
            r#"new LambdaQueryWrapper<D254UserEntity>()
                .eq(D254UserEntity::getId, 1)
                .orderByAsc(D254UserEntity::getId)
                .last("FOR UPDATE")"#,
            &columns,
            mysql(),
        );
        let sql = one_line(out.sql.as_deref().expect("SQL"));
        assert_eq!(
            sql,
            "SELECT * FROM d254_user WHERE id = 1 AND deleted = 0 ORDER BY id ASC FOR UPDATE"
        );
    }

    // W2-1 (C-42 / C-18): the IfExists family, `allEqStr`, marker methods ------

    /// The twelve `…IfExists` methods and the two `…IfNotEmpty` pairs all
    /// normalise to their base condition. A literal value renders the base
    /// condition verbatim and stays `Exact`.
    #[test]
    fn the_if_exists_family_renders_its_base_condition() {
        let cases: [(&str, &str); 12] = [
            (".eqIfExists(User::getStatus, \"A\")", "status = 'A'"),
            (".neIfExists(User::getStatus, \"A\")", "status <> 'A'"),
            (".gtIfExists(User::getAge, 18)", "age > 18"),
            (".geIfExists(User::getAge, 18)", "age >= 18"),
            (".ltIfExists(User::getAge, 18)", "age < 18"),
            (".leIfExists(User::getAge, 18)", "age <= 18"),
            (".likeIfExists(User::getName, \"ab\")", "name LIKE '%ab%'"),
            (
                ".notLikeIfExists(User::getName, \"ab\")",
                "name NOT LIKE '%ab%'",
            ),
            (
                ".likeLeftIfExists(User::getName, \"ab\")",
                "name LIKE '%ab'",
            ),
            (
                ".likeRightIfExists(User::getName, \"ab\")",
                "name LIKE 'ab%'",
            ),
            (
                ".notLikeLeftIfExists(User::getName, \"ab\")",
                "name NOT LIKE '%ab'",
            ),
            (
                ".notLikeRightIfExists(User::getName, \"ab\")",
                "name NOT LIKE 'ab%'",
            ),
        ];
        for (call, expected) in cases {
            let src = format!("new LambdaQueryWrapper<User>(){call}");
            let out = render(&src, &cols(), mysql());
            assert_eq!(out.confidence, Confidence::Exact, "src={src}\n{out:?}");
            let sql = one_line(&out.sql.expect("SQL"));
            assert!(sql.contains(expected), "src={src}\n{sql}");
            assert!(
                !out.message_keys
                    .contains(&"wrapper.unsupported_method".to_string()),
                "src={src}\n{:?}",
                out.message_keys
            );
            assert!(out.chain.unsupported.is_empty(), "src={src}");
        }
    }

    #[test]
    fn between_and_in_variants_render_their_base_condition() {
        for (call, expected) in [
            (
                ".betweenIfExists(User::getAge, 18, 30)",
                "age BETWEEN 18 AND 30",
            ),
            (
                ".notBetweenIfExists(User::getAge, 18, 30)",
                "age NOT BETWEEN 18 AND 30",
            ),
            (".inIfNotEmpty(User::getAge, 18, 30)", "age IN (18, 30)"),
            (
                ".notInIfNotEmpty(User::getAge, 18, 30)",
                "age NOT IN (18, 30)",
            ),
        ] {
            let src = format!("new LambdaQueryWrapper<User>(){call}");
            let out = render(&src, &cols(), mysql());
            assert_eq!(out.confidence, Confidence::Exact, "src={src}\n{out:?}");
            assert!(one_line(&out.sql.expect("SQL")).contains(expected), "{src}");
        }
    }

    /// A value the text proves absent: the runtime would skip the condition,
    /// so it is not rendered — and the result stays `Exact`, because nothing
    /// was guessed.
    #[test]
    fn an_if_exists_condition_with_a_proven_absent_value_is_skipped() {
        for call in [
            ".eqIfExists(User::getName, null)",
            ".eqIfExists(User::getName, \"\")",
            ".likeIfExists(User::getName, \"\")",
        ] {
            let src = format!("new LambdaQueryWrapper<User>(){call}");
            let out = render(&src, &cols(), mysql());
            assert_eq!(out.confidence, Confidence::Exact, "src={src}\n{out:?}");
            assert_eq!(
                out.sql.as_deref().map(one_line).as_deref(),
                Some("SELECT * FROM sys_user"),
                "src={src}"
            );
            assert!(out.chain.conditions.is_empty(), "src={src}");
        }
        // An empty collection literal is the `IfNotEmpty` family's absent value.
        let out = render(
            "new LambdaQueryWrapper<User>().inIfNotEmpty(User::getAge, List.of())",
            &cols(),
            mysql(),
        );
        assert_eq!(out.confidence, Confidence::Exact, "{out:?}");
        assert_eq!(
            out.sql.as_deref().map(one_line).as_deref(),
            Some("SELECT * FROM sys_user")
        );
    }

    /// A runtime value: the condition may or may not exist at run time. It
    /// renders as if it did, with the runtime key and a note naming the
    /// expression — never dropped on a guess that it was empty.
    #[test]
    fn an_if_exists_condition_with_a_runtime_value_renders_and_says_so() {
        let out = render(
            "new LambdaQueryWrapper<User>().eqIfExists(User::getStatus, dto.getStatus())",
            &cols(),
            mysql(),
        );
        assert_eq!(out.confidence, Confidence::Partial, "{out:?}");
        assert_eq!(
            out.sql.as_deref().map(one_line).as_deref(),
            Some("SELECT * FROM sys_user WHERE status = ?")
        );
        assert!(
            out.message_keys
                .contains(&KEY_IF_EXISTS_RUNTIME.to_string()),
            "{:?}",
            out.message_keys
        );
        assert!(
            out.notes.iter().any(|note| note.contains("eqIfExists")),
            "{:?}",
            out.notes
        );
        // The runtime collection of an `inIfNotEmpty` is the same case.
        let out = render(
            "new LambdaQueryWrapper<User>().inIfNotEmpty(User::getAge, ages)",
            &cols(),
            mysql(),
        );
        assert_eq!(out.confidence, Confidence::Partial, "{out:?}");
        assert_eq!(
            out.sql.as_deref().map(one_line).as_deref(),
            Some("SELECT * FROM sys_user WHERE age IN (?)")
        );
    }

    /// The variant keeps the base method's boolean prefix and arity rules.
    #[test]
    fn an_if_exists_condition_keeps_the_boolean_prefix() {
        let out = render(
            r#"new LambdaQueryWrapper<User>().eqIfExists(false, User::getStatus, "A")"#,
            &cols(),
            mysql(),
        );
        assert_eq!(out.confidence, Confidence::Exact, "{out:?}");
        assert_eq!(
            out.sql.as_deref().map(one_line).as_deref(),
            Some("SELECT * FROM sys_user")
        );
        assert_eq!(default_off_ids(&out.chain).len(), 1, "the row stays listed");
    }

    #[test]
    fn a_variant_of_an_unknown_method_is_still_unsupported() {
        // `fooIfExists` is not a variant of anything: stripping the suffix
        // must not turn an unknown method into a supported one by accident.
        let out = render(
            "new LambdaQueryWrapper<User>().statusEqIfExists(\"A\")",
            &cols(),
            mysql(),
        );
        assert_eq!(out.confidence, Confidence::Partial);
        assert!(
            out.chain
                .unsupported
                .contains(&"statusEqIfExists".to_string())
        );
    }

    #[test]
    fn the_mp_marker_methods_are_not_reported_unsupported() {
        let out = render(
            "new LambdaQueryWrapper<User>().checkSqlInjection().enableAutoMapping().disableAutoMapping().eq(User::getStatus, \"A\")",
            &cols(),
            mysql(),
        );
        assert_eq!(out.confidence, Confidence::Exact, "{out:?}");
        assert_eq!(
            out.sql.as_deref().map(one_line).as_deref(),
            Some("SELECT * FROM sys_user WHERE status = 'A'")
        );
        assert!(
            out.chain.unsupported.is_empty(),
            "{:?}",
            out.chain.unsupported
        );
        assert!(out.message_keys.is_empty(), "{:?}", out.message_keys);
    }

    /// `clear()` drops every condition before it and keeps the ones after; the
    /// statement family, the table and the MPJ switches survive.
    #[test]
    fn clear_drops_the_conditions_before_it() {
        let out = render(
            r#"new LambdaQueryWrapper<User>().eq(User::getStatus, "A").gt(User::getAge, 18).clear().eq(User::getName, "bob")"#,
            &cols(),
            mysql(),
        );
        assert_eq!(out.confidence, Confidence::Exact, "{out:?}");
        assert_eq!(
            out.sql.as_deref().map(one_line).as_deref(),
            Some("SELECT * FROM sys_user WHERE name = 'bob'")
        );
        assert!(out.chain.unsupported.is_empty());
        assert!(out.message_keys.is_empty(), "{:?}", out.message_keys);
    }

    #[test]
    fn clear_also_drops_the_order_by_and_limit_before_it() {
        // The reference truncates the *whole* collected call list at `clear()`,
        // not only the conditions — `orderBy` / `limit` are dropped with them.
        let out = render(
            "new LambdaQueryWrapper<User>().orderByAsc(User::getAge).limit(5).clear().eq(User::getId, 1).orderByDesc(User::getId)",
            &cols(),
            mysql(),
        );
        assert_eq!(
            out.sql.as_deref().map(one_line).as_deref(),
            Some("SELECT * FROM sys_user WHERE id = 1 ORDER BY id DESC")
        );
    }

    #[test]
    fn clear_keeps_the_mpj_logic_delete_switches() {
        let out = render(
            r#"new MPJLambdaWrapper<User>().disableLogicDel().selectAll(User.class).clear().eq(User::getStatus, "A")"#,
            &cols(),
            mysql(),
        );
        assert_eq!(out.confidence, Confidence::Exact, "{out:?}");
        // `selectAll` came before `clear()` and is dropped with it: the list
        // falls back to the main table's columns, still `Exact`.
        assert_eq!(
            out.sql.as_deref().map(one_line).as_deref(),
            Some(
                "SELECT t.id, t.name, t.status, t.age, t.created_at FROM sys_user t WHERE t.status = 'A'"
            )
        );
        assert!(
            !out.chain.logic_del.main_active,
            "the switch survives clear()"
        );
    }

    /// `allEqStr`: MPJ's string-column `allEq`, the same Map expansion.
    #[test]
    fn all_eq_str_expands_a_map_literal_like_all_eq() {
        let out = render(
            r#"new MPJLambdaWrapper<User>().selectAll(User.class).allEqStr(Map.of("status", "A", "age", 18))"#,
            &cols(),
            mysql(),
        );
        assert_eq!(out.confidence, Confidence::Exact, "{out:?}");
        let sql = one_line(&out.sql.expect("SQL"));
        assert!(
            sql.contains("WHERE (t.status = 'A' AND t.age = 18)"),
            "{sql}"
        );
        assert!(
            out.chain.unsupported.is_empty(),
            "{:?}",
            out.chain.unsupported
        );
    }

    #[test]
    fn all_eq_str_with_a_map_variable_is_the_readable_raw_condition() {
        let out = render(
            r#"new MPJLambdaWrapper<User>().selectAll(User.class).allEqStr(params)"#,
            &cols(),
            mysql(),
        );
        assert_eq!(out.confidence, Confidence::Partial, "{out:?}");
        let sql = one_line(&out.sql.expect("SQL"));
        assert!(
            sql.contains("<Map 等值条件: col = ? AND col = ? ...>"),
            "{sql}"
        );
    }

    // N-2: the nested-lambda recursion guard -------------------------------

    /// `.and(w -> …)` nested `levels` deep around one condition.
    fn nested_group(levels: usize, inner: &str) -> String {
        let mut text = String::from("new LambdaQueryWrapper<User>()");
        for _ in 0..levels {
            text.push_str(".and(w -> w");
        }
        text.push_str(inner);
        for _ in 0..levels {
            text.push(')');
        }
        text
    }

    #[test]
    fn a_chain_nested_at_the_limit_renders() {
        let src = nested_group(MAX_NEST_DEPTH, ".eq(User::getStatus, \"A\")");
        let out = render(&src, &cols(), mysql());
        assert_ne!(out.confidence, Confidence::Unresolved, "{out:?}");
        let sql = one_line(&out.sql.expect("SQL"));
        assert_eq!(sql.matches('(').count(), MAX_NEST_DEPTH, "{sql}");
        assert!(sql.contains("status = 'A'"), "{sql}");
        assert!(
            !out.message_keys.iter().any(|key| key == KEY_TOO_DEEP),
            "{:?}",
            out.message_keys
        );
    }

    #[test]
    fn a_chain_nested_one_past_the_limit_is_unresolved_with_a_stable_key() {
        let src = nested_group(MAX_NEST_DEPTH + 1, ".eq(User::getStatus, \"A\")");
        let out = render(&src, &cols(), mysql());
        assert_eq!(out.confidence, Confidence::Unresolved, "{out:?}");
        assert!(out.sql.is_none(), "unresolved ships no SQL: {:?}", out.sql);
        assert!(
            out.message_keys.contains(&KEY_TOO_DEEP.to_string()),
            "{:?}",
            out.message_keys
        );
        assert!(
            out.notes
                .iter()
                .any(|note| note.contains(&MAX_NEST_DEPTH.to_string())),
            "{:?}",
            out.notes
        );
    }

    /// The acceptance input: 10⁴ nested `and(w -> …)`. Refused, not crashed,
    /// and in linear time — the pre-scan reads the text once and never enters
    /// the recursion.
    #[test]
    fn ten_thousand_nested_groups_are_refused_not_crashed() {
        let src = nested_group(10_000, ".eq(User::getStatus, \"A\")");
        let started = std::time::Instant::now();
        let out = render(&src, &cols(), mysql());
        assert_eq!(out.confidence, Confidence::Unresolved);
        assert!(out.sql.is_none());
        assert_eq!(out.message_keys, vec![KEY_TOO_DEEP.to_string()]);
        assert!(
            started.elapsed().as_secs() < 5,
            "the refusal must be linear, took {:?}",
            started.elapsed()
        );
    }

    /// The limit counts nesting, not the number of groups: thirty sibling
    /// `and(w -> …)` groups are one level deep and all render.
    #[test]
    fn sibling_groups_do_not_add_up_to_the_limit() {
        let mut src = String::from("new LambdaQueryWrapper<User>()");
        for index in 0..30 {
            src.push_str(&format!(".and(w -> w.eq(User::getAge, {index}))"));
        }
        assert_eq!(lambda_nest_depth(&src), 1);
        let out = render(&src, &cols(), mysql());
        assert_eq!(out.confidence, Confidence::Exact, "{out:?}");
        assert_eq!(one_line(&out.sql.expect("SQL")).matches('(').count(), 30);
    }

    /// The non-recursive depth counter behind the pre-scan: siblings are not
    /// summed, nesting is, strings and comments are skipped.
    #[test]
    fn lambda_nest_depth_counts_nesting_not_occurrences() {
        assert_eq!(lambda_nest_depth("w.eq(User::getId, 1)"), 0);
        assert_eq!(lambda_nest_depth("w.and(a -> a.eq(User::getId, 1))"), 1);
        assert_eq!(
            lambda_nest_depth("w.and(a -> a.and(b -> b.eq(User::getId, 1)))"),
            2
        );
        assert_eq!(
            lambda_nest_depth("w.and(a -> a.eq(User::getId, 1)).and(a -> a.eq(User::getAge, 2))"),
            1,
            "two sibling lambdas are one level"
        );
        // A `->` inside a string or a comment is not a lambda.
        assert_eq!(lambda_nest_depth(r#"w.eq(User::getName, "a -> b")"#), 0);
        assert_eq!(lambda_nest_depth("w.eq(User::getName, \"x\") // a -> b"), 0);
        assert_eq!(lambda_nest_depth("w.eq(User::getName, \"x\") /* -> */"), 0);
        // An unbalanced text does not panic; the deepest closed frame wins.
        assert_eq!(lambda_nest_depth("w.and(a -> a.eq(User::getId, 1)"), 0);
    }

    /// A sub-select is a statement of its own: its depth adds to the enclosing
    /// statement's, so a union nested ten levels down that nests one more
    /// lambda is refused as a whole, with the same key.
    #[test]
    fn a_sub_select_nested_past_the_limit_bubbles_the_key_up() {
        let inner = nested_group(MAX_NEST_DEPTH, ".eq(User::getId, 1)")
            .replace("new LambdaQueryWrapper<User>()", "u");
        let src = format!(
            "new MPJLambdaWrapper<User>().selectAll(User.class).union(Address.class, u -> {inner})"
        );
        let out = render(&src, &user_cols(), mysql());
        assert_eq!(out.confidence, Confidence::Unresolved, "{out:?}");
        assert!(out.sql.is_none());
        assert!(
            out.message_keys.contains(&KEY_TOO_DEEP.to_string()),
            "{:?}",
            out.message_keys
        );
    }
}
