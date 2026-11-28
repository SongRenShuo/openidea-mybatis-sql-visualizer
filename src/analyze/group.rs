//! 分组族方法 `nested` / `not` / `func` 的解析（W3）。
//!
//! 语义逐条对齐原版 `converter/QueryWrapperParser.kt`：
//!
//! - `nested(consumer)`：`parseGroupFlagged`（:601）→ `parseGroup`（:580）。独立括号块，
//!   语义与 `and(consumer)` 等价（隐式 AND 连接）；组与前条件的连接词由调用方的
//!   pending 决定，`nested` 自身不改连接词。
//! - `not(consumer)`：`parseNotFlagged`（:609）→ `parseNot`（:566）。
//!   `Condition.Group(Connector.AND, children, negated = true)` → `NOT (条件)`。
//! - `func(consumer)`：:291-309。consumer 内条件按 AND **直接展开、不产生括号组**；
//!   `func(condition, consumer)` 布尔重载 → 子条件包成 AND 组挂开关（默认勾选按标志）。
//!
//! 三者都支持布尔首参重载（`nested(cond, w -> …)`），剥离规则即原版
//! `stripGroupFlag`（:624）：首参是 lambda（`NestedArg`）→ 无标志；列引用 / 类字面量
//! （`asValue()` 取不到）→ 无标志；字符串字面量内容非 `true`/`false` → 无标志；
//! 其余是标志，字面量 `false` 不勾选。
//!
//! 本模块只做「文本形态 → 解析计划」的判定，不碰条件树：树的组装留在
//! `wrapper::parse_calls`（那里才有 `Ctx` 与列投影）。

/// 分组族的一个方法。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GroupMethod {
    Nested,
    Not,
    Func,
}

impl GroupMethod {
    pub fn name(self) -> &'static str {
        match self {
            GroupMethod::Nested => "nested",
            GroupMethod::Not => "not",
            GroupMethod::Func => "func",
        }
    }
}

/// 布尔首参的判定结果，对齐原版 `FlagAnalysis` 的两档取值再加上「字面量」细分。
///
/// 与计划 §1.2 B 一一对应：`defaultEnabled = 非字面量 "false"`，所以 `AlwaysTrue`
/// 与 `Runtime` 都按「成立」渲染，只有 `AlwaysFalse` 整组不出现。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Flag {
    /// 字面量 `true`。
    AlwaysTrue,
    /// 字面量 `false`。
    AlwaysFalse,
    /// 运行时表达式（`q.getA() != null`、`StringUtils.hasText(x)`、占位变量）：
    /// 文本侧求不出值，按「成立」渲染并降 `partial`——产品纪律「不猜」的落地。
    Runtime,
}

/// consumer 内条件怎么进条件树。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Shape {
    /// 包进一个括号组（`nested` / `not` / `func(cond, …)`）。
    Group { negated: bool },
    /// 直接展开、不产生括号组（`func(consumer)`，原版 `conditions += children`）。
    Expand,
}

/// 一次分组调用的解析计划。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Parsed<'a> {
    /// 剥掉布尔首参后的实参（第一个仍是 consumer / lambda）。
    pub args: &'a [String],
    pub flag: Option<Flag>,
    pub shape: Shape,
}

impl Parsed<'_> {
    /// 字面量 `false`：原版是「默认不勾选」的开关，本仓没有开关模型，整组不出现。
    pub fn is_switched_off(&self) -> bool {
        self.flag == Some(Flag::AlwaysFalse)
    }
}

/// 解析一个分组方法调用；形态不成立（剥完首参后没有 lambda 实参）时返回 `None`。
pub fn parse(method: GroupMethod, args: &[String]) -> Option<Parsed<'_>> {
    let (rest, flag) = strip_flag(args);
    // 剥完首参必须还剩一个 lambda 实参：`nested(cond, w -> …)` 剥掉 cond 后是
    // `w -> …`；`nested("x")` 这类没有 consumer 的调用不是分组形态（原版取
    // `NestedArg` 失败 → 返回 null）。
    if !rest.first().is_some_and(|a| a.contains("->")) {
        return None;
    }
    let shape = match method {
        GroupMethod::Nested => Shape::Group { negated: false },
        GroupMethod::Not => Shape::Group { negated: true },
        // func(consumer)：不产生括号组；func(cond, consumer)：带标志时包成 AND 组。
        GroupMethod::Func if flag.is_none() => Shape::Expand,
        GroupMethod::Func => Shape::Group { negated: false },
    };
    Some(Parsed {
        args: rest,
        flag,
        shape,
    })
}

/// 剥离布尔条件首参，对齐原版 `stripGroupFlag`（`QueryWrapperParser.kt:624`）。
///
/// 只有 `GROUP_FLAG_METHODS = {and, or, nested, not, func}` 走这条路；调用方已按
/// 方法名分流，这里不再重复判方法名。
///
/// TODO(W1): 合流后改用 `analyze::flag::condition_flag`（`FlagOwner::Group`）。
pub fn strip_flag(args: &[String]) -> (&[String], Option<Flag>) {
    let Some(first) = args.first() else {
        return (args, None);
    };
    let raw = first.trim();
    // 原版：首参是 `NestedArg` → 无标志（无布尔重载的常规形态）。
    if raw.contains("->") {
        return (args, None);
    }
    // 原版：`asValue()` 取不到（列引用 / 类字面量）→ 无标志。
    if raw.contains("::") || raw.ends_with(".class") {
        return (args, None);
    }
    // 原版第 5 条：字符串字面量且内容非 true/false → 无标志
    // （防 `nested("true")` 之外的字符串实参被当布尔）。
    if let Some(text) = quoted_content(raw) {
        return match text {
            "true" => (&args[1..], Some(Flag::AlwaysTrue)),
            "false" => (&args[1..], Some(Flag::AlwaysFalse)),
            _ => (args, None),
        };
    }
    // 其余字面量（数字、char）不是布尔标志：原版 `Literal` 只认 true/false。
    if is_number_literal(raw) {
        return (args, None);
    }
    match raw {
        "true" => (&args[1..], Some(Flag::AlwaysTrue)),
        "false" => (&args[1..], Some(Flag::AlwaysFalse)),
        // 运行时表达式（方法调用、字段读取、`a != null`、占位变量）→ 标志成立。
        _ => (&args[1..], Some(Flag::Runtime)),
    }
}

/// `"…"` / `'…'` 的内容（不反转义，调用方只比较 true/false）。
fn quoted_content(raw: &str) -> Option<&str> {
    let bytes = raw.as_bytes();
    if bytes.len() < 2 {
        return None;
    }
    let quote = bytes[0];
    if (quote == b'"' || quote == b'\'') && bytes[bytes.len() - 1] == quote {
        return Some(&raw[1..raw.len() - 1]);
    }
    None
}

/// 数字字面量（含 `1L` / `1.5f` 这类 Java 后缀）。
fn is_number_literal(raw: &str) -> bool {
    let trimmed = raw.trim_end_matches(['L', 'l', 'f', 'F', 'd', 'D']);
    !trimmed.is_empty() && trimmed.parse::<f64>().is_ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(items: &[&str]) -> Vec<String> {
        items.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn a_bare_lambda_is_not_a_flag() {
        let call = args(&["w -> w.eq(User::getStatus, \"A\")"]);
        let (rest, flag) = strip_flag(&call);
        assert_eq!(flag, None);
        assert_eq!(rest.len(), 1);
    }

    #[test]
    fn literal_true_and_false_are_flags() {
        let call = args(&["true", "w -> w.eq(User::getAge, 18)"]);
        let (rest, flag) = strip_flag(&call);
        assert_eq!(flag, Some(Flag::AlwaysTrue));
        assert_eq!(rest, ["w -> w.eq(User::getAge, 18)"]);

        let call = args(&["false", "w -> w.eq(User::getAge, 18)"]);
        assert_eq!(strip_flag(&call).1, Some(Flag::AlwaysFalse));
    }

    #[test]
    fn runtime_expressions_are_flags() {
        for expr in ["q.getStatus() != null", "StringUtils.hasText(x)", "flag"] {
            let call = args(&[expr, "w -> w.eq(User::getStatus, \"A\")"]);
            assert_eq!(strip_flag(&call).1, Some(Flag::Runtime), "expr={expr}");
        }
    }

    #[test]
    fn columns_and_non_boolean_strings_are_never_flags() {
        // `asValue()` 取不到：列引用 / 类字面量。
        let call = args(&["User::getStatus", "w -> w.eq(User::getStatus, \"A\")"]);
        assert_eq!(strip_flag(&call).1, None);
        // 字符串字面量内容非 true/false。
        let call = args(&["\"create_time\"", "w -> w.eq(User::getStatus, \"A\")"]);
        assert_eq!(strip_flag(&call).1, None);
        // 数字字面量同理。
        let call = args(&["1", "w -> w.eq(User::getStatus, \"A\")"]);
        assert_eq!(strip_flag(&call).1, None);
    }

    #[test]
    fn func_consumer_expands_but_func_with_a_flag_groups() {
        let plain = args(&["w -> w.eq(User::getStatus, \"A\")"]);
        let parsed = parse(GroupMethod::Func, &plain).expect("plain func parses");
        assert_eq!(parsed.shape, Shape::Expand);
        assert_eq!(parsed.flag, None);

        let flagged = args(&["true", "w -> w.eq(User::getStatus, \"A\")"]);
        let parsed = parse(GroupMethod::Func, &flagged).expect("flagged func parses");
        assert_eq!(parsed.shape, Shape::Group { negated: false });
        assert_eq!(parsed.flag, Some(Flag::AlwaysTrue));
    }

    #[test]
    fn not_carries_the_negation_and_nested_does_not() {
        let call = args(&["w -> w.eq(User::getStatus, \"A\")"]);
        assert_eq!(
            parse(GroupMethod::Not, &call).expect("not parses").shape,
            Shape::Group { negated: true }
        );
        assert_eq!(
            parse(GroupMethod::Nested, &call)
                .expect("nested parses")
                .shape,
            Shape::Group { negated: false }
        );
    }

    #[test]
    fn a_call_without_a_consumer_is_not_a_group() {
        assert_eq!(parse(GroupMethod::Nested, &args(&["\"x\""])), None);
        assert_eq!(parse(GroupMethod::Nested, &args(&[])), None);
    }
}
