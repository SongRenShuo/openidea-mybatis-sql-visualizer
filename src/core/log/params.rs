//! Parameter parsing and SQL literal rendering.
//!
//! Ported from the reference `MyBatisLogParser.parseParams`, `HibernateLogParser`
//! binding rows, `JdbcTemplateLogParser` parameter rows, `LogSqlRestorer` and
//! `SqlDateLiteral`.

use super::model::message_keys;
use super::text::{
    find_ci, is_date_shape, is_numeric, is_timestamp_shape, normalize_timestamp, quote_sql,
};

/// One log parameter: value text plus an optional type annotation.
///
/// `value: None` means SQL `NULL`. `ty: None` means "no type annotation"
/// (older/third-party logs) and enables the numeric/boolean heuristic.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Param {
    pub value: Option<String>,
    pub ty: Option<String>,
}

impl Param {
    pub(crate) fn null() -> Self {
        Self {
            value: None,
            ty: None,
        }
    }
}

/// Parse a MyBatis `Parameters:` payload: `1(Long), abc(String), null`.
///
/// Values may contain commas and parentheses (`a, b(String)`, `c(x)(String)`),
/// so the scanner takes the earliest `(TYPE)` that is followed by a comma or
/// the end of the text, mirroring the reference non-greedy regex.
///
/// Three inputs stay distinct:
/// - bare `null` → `Param { value: None, ty: None }` → `NULL`
/// - `null(TYPE)` → `Param { value: None, ty: Some(TYPE) }` → `NULL`
/// - `(TYPE)` (empty string, e.g. `(String)`) → `Param { value: Some(""), ty: Some(TYPE) }` → `''`
pub(crate) fn parse_mybatis(text: &str) -> Vec<Param> {
    let mut out = Vec::new();
    let mut rest = text.trim();
    loop {
        rest = rest.trim_start_matches([',', ' ', '\t']);
        if rest.is_empty() {
            break;
        }
        if is_null_literal(rest) {
            out.push(Param::null());
            rest = skip_null_literal(rest);
            continue;
        }
        match find_typed(rest) {
            Some((value, ty, consumed)) => {
                let ty_str = ty.to_string();
                if value.eq_ignore_ascii_case("null") {
                    out.push(Param {
                        value: None,
                        ty: Some(ty_str),
                    });
                } else if value.is_empty() && is_plain_type(&ty_str) {
                    out.push(Param {
                        value: None,
                        ty: Some(ty_str),
                    });
                } else {
                    out.push(Param {
                        value: Some(value.to_string()),
                        ty: Some(ty_str),
                    });
                }
                rest = &rest[consumed..];
            }
            None => break,
        }
    }
    if out.is_empty() && !text.trim().is_empty() {
        // No `(TYPE)` annotations at all (older or third-party logs): split on
        // commas, exactly like the reference fallback.
        for part in text.split(',') {
            let v = part.trim();
            if v.is_empty() {
                out.push(Param::null());
            } else {
                out.push(Param {
                    value: Some(v.to_string()),
                    ty: None,
                });
            }
        }
    }
    out
}

fn is_null_literal(rest: &str) -> bool {
    let b = rest.as_bytes();
    let Some(head) = rest.get(..4) else {
        return false;
    };
    if b.len() < 4 || !head.eq_ignore_ascii_case("null") {
        return false;
    }
    let mut i = 4;
    while i < b.len() && (b[i] == b' ' || b[i] == b'\t') {
        i += 1;
    }
    i == b.len() || b[i] == b','
}

fn skip_null_literal(rest: &str) -> &str {
    let b = rest.as_bytes();
    let mut i = 4;
    while i < b.len() && (b[i] == b' ' || b[i] == b'\t') {
        i += 1;
    }
    if i < b.len() && b[i] == b',' {
        i += 1;
    }
    &rest[i..]
}

/// Find the earliest `value(TYPE)` whose closing paren is followed by a comma
/// or end of text. Returns `(value, type, bytes_consumed)`.
fn find_typed(rest: &str) -> Option<(&str, &str, usize)> {
    let b = rest.as_bytes();
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'('
            && let Some(type_end) = read_type(rest, i + 1)
        {
            let mut j = type_end + 1;
            while j < b.len() && (b[j] == b' ' || b[j] == b'\t') {
                j += 1;
            }
            if j == b.len() || b[j] == b',' {
                let value = rest[..i].trim();
                let ty = &rest[i + 1..type_end];
                let consumed = if j < b.len() { j + 1 } else { b.len() };
                return Some((value, ty, consumed));
            }
        }
        i += 1;
    }
    None
}

/// Read a Java type token (`Long`, `java.lang.Long`, `byte[]`) and return the
/// index of its closing `)`.
fn read_type(text: &str, from: usize) -> Option<usize> {
    let b = text.as_bytes();
    let mut i = from;
    if i >= b.len() {
        return None;
    }
    let first = b[i];
    if !(first.is_ascii_alphabetic() || first == b'_' || first == b'$') {
        return None;
    }
    i += 1;
    while i < b.len()
        && (b[i].is_ascii_alphanumeric() || b[i] == b'_' || b[i] == b'$' || b[i] == b'.')
    {
        i += 1;
    }
    while i + 1 < b.len() && b[i] == b'[' && b[i + 1] == b']' {
        i += 2;
    }
    if i < b.len() && b[i] == b')' {
        Some(i)
    } else {
        None
    }
}

/// Parse a Hibernate binding row with the configured label — the only entry
/// point now that `log.hibernateParamPrefix` is a setting:
/// `binding parameter [1] as [BIGINT] - [1]` → `(1, Param)`.
pub(crate) fn parse_binding_with(line: &str, prefix_lower: &str) -> Option<(usize, Param)> {
    let start = find_ci(line, prefix_lower)?;
    let tail = &line[start..];
    let open = tail.find('[')?;
    let close = open + tail[open..].find(']')?;
    let index = tail[open + 1..close].trim().parse::<usize>().ok()?;

    let as_at = find_ci(&tail[close..], " as ")? + close;
    let type_open = as_at + tail[as_at..].find('[')?;
    let type_close = type_open + tail[type_open..].find(']')?;
    let ty = tail[type_open + 1..type_close].trim().to_string();

    let dash = tail[type_close..].find(" - [")? + type_close;
    let value_start = dash + 4;
    let value_end = tail.rfind(']')?;
    if value_end < value_start {
        return None;
    }
    let raw = &tail[value_start..value_end];
    let param = if raw.eq_ignore_ascii_case("null") {
        Param {
            value: None,
            ty: if ty.is_empty() { None } else { Some(ty) },
        }
    } else {
        Param {
            value: Some(raw.to_string()),
            ty: if ty.is_empty() { None } else { Some(ty) },
        }
    };
    Some((index, param))
}

/// Parse a JdbcTemplate parameter row:
/// `Setting SQL statement parameter value: column index 1, parameter value [0],
/// value class [java.lang.Integer], SQL type unknown` → `(1, Param)`.
pub(crate) fn parse_jdbc_setting(line: &str) -> Option<(usize, Param)> {
    let begin = find_ci(line, "setting sql statement parameter value:")?;
    let tail = &line[begin..];
    let idx_at = find_ci(tail, "column index ")?;
    let num_start = idx_at + "column index ".len();
    let num_end = tail[num_start..]
        .find(|c: char| !c.is_ascii_digit())
        .map(|n| num_start + n)
        .unwrap_or(tail.len());
    let index = tail[num_start..num_end].parse::<usize>().ok()?;

    let pv_at = find_ci(tail, "parameter value [")?;
    let pv_start = pv_at + "parameter value [".len();
    let class_at = tail.rfind("], value class [")?;
    if class_at < pv_start {
        return None;
    }
    let raw_value = &tail[pv_start..class_at];

    let class_start = class_at + "], value class [".len();
    let class_end = class_start + tail[class_start..].find(']')?;
    let class_name = tail[class_start..class_end].trim();

    if raw_value == "null" {
        return Some((index, Param::null()));
    }
    let ty = map_class_name(class_name);
    Some((
        index,
        Param {
            value: Some(raw_value.to_string()),
            ty,
        },
    ))
}

/// `java.lang.Integer` → `Integer`; `null` → no type.
pub(crate) fn map_class_name(class_name: &str) -> Option<String> {
    if class_name.is_empty() || class_name.eq_ignore_ascii_case("null") {
        return None;
    }
    let mut s = class_name;
    for prefix in [
        "java.lang.",
        "java.math.",
        "java.util.",
        "java.sql.",
        "java.time.",
    ] {
        if let Some(rest) = s.strip_prefix(prefix) {
            s = rest;
            break;
        }
    }
    Some(s.to_string())
}

/// Split an iBatis 2.x `List.toString()` payload (`[a, null, b]`) into trimmed
/// non-empty elements. Returns `None` when the text is not wrapped in `[...]`.
pub(crate) fn split_list_elements(text: &str) -> Option<Vec<String>> {
    let trimmed = text.trim();
    if trimmed.len() < 2 || !trimmed.starts_with('[') || !trimmed.ends_with(']') {
        return None;
    }
    let body = trimmed[1..trimmed.len() - 1].trim();
    if body.is_empty() {
        return Some(Vec::new());
    }
    Some(
        body.split(',')
            .map(str::trim)
            .filter(|part| !part.is_empty())
            .map(str::to_string)
            .collect(),
    )
}

/// Parse an iBatis 2.x `{pstm-N} Parameters: [v1, null, v2]` payload.
/// Bare `null` becomes SQL `NULL`; other elements stay untyped until `Types:`.
pub(crate) fn parse_ibatis_params(text: &str) -> Vec<Param> {
    let Some(elements) = split_list_elements(text) else {
        return Vec::new();
    };
    elements
        .into_iter()
        .map(|element| {
            if element == "null" {
                Param::null()
            } else {
                Param {
                    value: Some(element),
                    ty: None,
                }
            }
        })
        .collect()
}

/// Parse an iBatis 2.x `{pstm-N} Types: [java.lang.String, null, java.lang.Long]`
/// payload. Bare `null` maps to `None` (no type guessed).
pub(crate) fn parse_ibatis_types(text: &str) -> Vec<Option<String>> {
    let Some(elements) = split_list_elements(text) else {
        return Vec::new();
    };
    elements
        .into_iter()
        .map(|element| (element != "null").then_some(element))
        .collect()
}

/// Merge iBatis `Types:` into `Parameters:` by position; out-of-range entries
/// stay untyped and bare `null` values remain SQL `NULL`.
pub(crate) fn apply_ibatis_types(params: &[Param], types: &[Option<String>]) -> Vec<Param> {
    if types.is_empty() {
        return params.to_vec();
    }
    params
        .iter()
        .enumerate()
        .map(|(index, param)| {
            if param.value.is_none() {
                return param.clone();
            }
            match types.get(index).and_then(|ty| ty.as_deref()) {
                Some(ty) => Param {
                    value: param.value.clone(),
                    ty: Some(ty.to_string()),
                },
                None => param.clone(),
            }
        })
        .collect()
}

/// Split a NamedParameterJdbcTemplate map body (`a=1, b=x,y`) on `, key=`
/// boundaries; values may contain commas and `=`.
pub(crate) fn parse_named_map(body: &str) -> Vec<(String, String)> {
    let mut out = Vec::new();
    let mut start = 0usize;
    let bytes = body.as_bytes();
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i] == b',' && key_equals_follows(body, i + 1) {
            push_named_pair(&mut out, &body[start..i]);
            start = i + 1;
        }
        i += 1;
    }
    push_named_pair(&mut out, &body[start..]);
    out
}

fn key_equals_follows(body: &str, mut i: usize) -> bool {
    let b = body.as_bytes();
    while i < b.len() && (b[i] == b' ' || b[i] == b'\t') {
        i += 1;
    }
    let key_start = i;
    while i < b.len() && (b[i].is_ascii_alphanumeric() || b[i] == b'_') {
        i += 1;
    }
    if i == key_start {
        return false;
    }
    while i < b.len() && (b[i] == b' ' || b[i] == b'\t') {
        i += 1;
    }
    i < b.len() && b[i] == b'='
}

fn push_named_pair(out: &mut Vec<(String, String)>, chunk: &str) {
    let chunk = chunk.trim();
    if chunk.is_empty() {
        return;
    }
    if let Some(eq) = chunk.find('=') {
        let key = chunk[..eq].trim();
        let value = chunk[eq + 1..].trim();
        if !key.is_empty() {
            out.push((key.to_string(), value.to_string()));
        }
    }
}

/// Render one parameter as a SQL literal (reference `LogSqlRestorer.renderParam`).
pub(crate) fn render_param(param: &Param) -> String {
    render_param_with_note(param).0
}

/// Render one parameter, reporting the diagnostic message key when the value
/// could not be rendered as its declared type.
///
/// The only degradation the log families can see is a value declared `Date` /
/// `Timestamp` that is not in a date shape: it falls back to a quoted string
/// (the SQL still runs) but the declared type was lost, which is exactly the
/// `partial` case of `core::params` — same key, same confidence.
pub(crate) fn render_param_with_note(param: &Param) -> (String, Option<&'static str>) {
    let Some(value) = param.value.as_deref() else {
        return ("NULL".to_string(), None);
    };
    let Some(ty) = param.ty.as_deref() else {
        return (render_untyped(value), None);
    };
    match render_temporal(value, ty) {
        TemporalRender::Literal(lit) => (lit, None),
        TemporalRender::Unshaped => (quote_sql(value), Some(message_keys::PARAMS_UNKNOWN_DATE)),
        TemporalRender::NotDateFamily => (
            if is_plain_type(ty) {
                value.to_string()
            } else {
                quote_sql(value)
            },
            None,
        ),
    }
}

/// Declared Java types of `params`, in placeholder order (E-20).
///
/// `None` means the row stated no type (or the family never carries one);
/// nothing is guessed from the rendered literal. The contract's `param.type`
/// is `null` for those, which is "unknown", not "no such key".
pub(crate) fn param_types(params: &[Param]) -> Vec<Option<String>> {
    params.iter().map(|param| param.ty.clone()).collect()
}

/// Render every parameter, also reporting the first degradation key (if any).
pub(crate) fn render_params(params: &[Param]) -> (Vec<String>, Option<&'static str>) {
    let mut rendered = Vec::with_capacity(params.len());
    let mut note = None;
    for param in params {
        let (lit, key) = render_param_with_note(param);
        if note.is_none() {
            note = key;
        }
        rendered.push(lit);
    }
    (rendered, note)
}

/// Render an untyped value: numbers and booleans stay bare, `null` becomes
/// `NULL`, everything else is quoted.
pub(crate) fn render_untyped(value: &str) -> String {
    if value.eq_ignore_ascii_case("null") {
        return "NULL".to_string();
    }
    if is_numeric(value)
        || value.eq_ignore_ascii_case("true")
        || value.eq_ignore_ascii_case("false")
    {
        value.to_string()
    } else {
        quote_sql(value)
    }
}

fn simple_type(ty: &str) -> &str {
    match ty.rfind('.') {
        Some(i) => &ty[i + 1..],
        None => ty,
    }
}

/// Types rendered without quotes (reference `LogSqlRestorer.PLAIN_TYPES`).
fn is_plain_type(ty: &str) -> bool {
    matches!(
        simple_type(ty),
        "Long"
            | "Integer"
            | "Short"
            | "Byte"
            | "BigDecimal"
            | "BigInteger"
            | "Double"
            | "Float"
            | "Number"
            | "long"
            | "int"
            | "short"
            | "byte"
            | "double"
            | "float"
            | "Boolean"
            | "boolean"
            | "BIGINT"
            | "INTEGER"
            | "SMALLINT"
            | "TINYINT"
            | "FLOAT"
            | "DOUBLE"
            | "NUMERIC"
            | "DECIMAL"
            | "BIT"
            | "BOOLEAN"
            | "REAL"
    )
}

/// Outcome of the date-family branch of [`render_param_with_note`].
enum TemporalRender {
    /// The declared type is not in the date family — render by type category.
    NotDateFamily,
    /// Rendered as an ANSI typed literal (`DATE '…'` / `TIMESTAMP '…'`).
    Literal(String),
    /// Declared `Date` / `Timestamp` but the value has no date shape (empty
    /// included): no typed literal is possible, so the value degrades to a
    /// quoted string and the caller records `params.unknown_date`.
    Unshaped,
}

/// ANSI typed literal for the date family (reference `SqlDateLiteral.renderFor`).
///
/// `LocalTime` / `Time` / offset-aware values are deliberately not wrapped:
/// ANSI `TIME` is not portable and ANSI `TIMESTAMP` rejects zone suffixes.
fn render_temporal(value: &str, ty: &str) -> TemporalRender {
    let v = value.trim();
    match simple_type(ty) {
        "LocalDate" | "DATE" => {
            if !v.is_empty() && is_date_shape(v) {
                TemporalRender::Literal(format!("DATE '{v}'"))
            } else {
                TemporalRender::Unshaped
            }
        }
        "Date" => {
            if !v.is_empty() && is_date_shape(v) {
                TemporalRender::Literal(format!("DATE '{v}'"))
            } else if !v.is_empty() && is_timestamp_shape(v) {
                TemporalRender::Literal(format!("TIMESTAMP '{}'", normalize_timestamp(v)))
            } else {
                TemporalRender::Unshaped
            }
        }
        "Timestamp" | "LocalDateTime" | "TIMESTAMP" | "DATETIME" => {
            if !v.is_empty() && is_timestamp_shape(v) {
                TemporalRender::Literal(format!("TIMESTAMP '{}'", normalize_timestamp(v)))
            } else if !v.is_empty() && is_date_shape(v) {
                TemporalRender::Literal(format!("DATE '{v}'"))
            } else {
                TemporalRender::Unshaped
            }
        }
        _ => TemporalRender::NotDateFamily,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mybatis_params_with_commas_and_types() {
        let params = parse_mybatis("a, b(String), c(x)(String)");
        assert_eq!(params.len(), 2);
        assert_eq!(params[0].value.as_deref(), Some("a, b"));
        assert_eq!(params[0].ty.as_deref(), Some("String"));
        assert_eq!(params[1].value.as_deref(), Some("c(x)"));
    }

    #[test]
    fn mybatis_null_literal_in_the_middle() {
        let params = parse_mybatis("1(Long), null, abc(String)");
        assert_eq!(params.len(), 3);
        assert!(params[1].value.is_none());
        assert_eq!(render_param(&params[0]), "1");
        assert_eq!(render_param(&params[1]), "NULL");
        assert_eq!(render_param(&params[2]), "'abc'");
    }

    #[test]
    fn mybatis_fully_qualified_type_and_arrays() {
        let params = parse_mybatis("42(java.lang.Long), bytes(byte[])");
        assert_eq!(params.len(), 2);
        assert_eq!(render_param(&params[0]), "42");
        assert_eq!(render_param(&params[1]), "'bytes'");
    }

    /// E-01: the temporal shape checks must never slice a multi-byte character
    /// in half, and an ill-shaped value falls back to a quoted string.
    #[test]
    fn non_ascii_temporal_value_is_quoted_instead_of_panicking() {
        let params = parse_mybatis("中文中文中文中文(Timestamp)");
        assert_eq!(params.len(), 1);
        assert_eq!(params[0].ty.as_deref(), Some("Timestamp"));
        assert_eq!(render_param(&params[0]), "'中文中文中文中文'");

        // A `T` separator inside a non-ASCII value must not be rewritten either.
        let params = parse_mybatis("中文中文中文中T(Timestamp)");
        assert_eq!(render_param(&params[0]), "'中文中文中文中T'");
    }

    /// The declared type is lost when the value is not date-shaped: same key and
    /// same `partial` degradation as the `core::params` binding path.
    #[test]
    fn unshaped_temporal_value_reports_params_unknown_date() {
        for value in ["中文中文中文中文", "2026-11-07x", "", "not-a-date"] {
            for ty in ["Timestamp", "Date", "LocalDateTime", "java.sql.Timestamp"] {
                let param = Param {
                    value: Some(value.to_string()),
                    ty: Some(ty.to_string()),
                };
                let (lit, key) = render_param_with_note(&param);
                assert_eq!(lit, format!("'{value}'"), "{ty} / {value}");
                assert_eq!(
                    key,
                    Some(message_keys::PARAMS_UNKNOWN_DATE),
                    "{ty} / {value}"
                );
            }
        }

        // A well-shaped temporal value keeps `exact` (no key).
        let param = Param {
            value: Some("2026-11-07".to_string()),
            ty: Some("DATE".to_string()),
        };
        assert_eq!(
            render_param_with_note(&param),
            ("DATE '2026-11-07'".to_string(), None)
        );
        let param = Param {
            value: Some("2026-11-07T13:20:14".to_string()),
            ty: Some("Timestamp".to_string()),
        };
        assert_eq!(
            render_param_with_note(&param),
            ("TIMESTAMP '2026-11-07 13:20:14'".to_string(), None)
        );

        // Non-temporal declared types never produce the key.
        let param = Param {
            value: Some("42".to_string()),
            ty: Some("Long".to_string()),
        };
        assert_eq!(render_param_with_note(&param), ("42".to_string(), None));
    }

    #[test]
    fn fallback_without_type_annotations() {
        let params = parse_mybatis("1, abc");
        assert_eq!(render_param(&params[0]), "1");
        assert_eq!(render_param(&params[1]), "'abc'");
    }

    /// E-01: MyBatis prints an empty String as bare `(String)` — it must render
    /// as `''`, never `NULL`, while bare `null`, `null(String)` and primitive
    /// empty values still render as `NULL`.
    #[test]
    fn mybatis_empty_string_renders_as_empty_quotes_not_null() {
        let cases = [
            ("(String), 7(Integer)", vec!["''", "7"]),
            ("(String)", vec!["''"]),
            ("(String), null, 9(Long)", vec!["''", "NULL", "9"]),
            ("null, (String), 7(Integer)", vec!["NULL", "''", "7"]),
            ("(String), (String), 7(Integer)", vec!["''", "''", "7"]),
            ("null(String), 7(Integer)", vec!["NULL", "7"]),
            ("null(java.lang.String), null", vec!["NULL", "NULL"]),
            ("(Integer)", vec!["NULL"]),
            ("(java.lang.Long)", vec!["NULL"]),
        ];
        for (input, expected) in cases {
            let params = parse_mybatis(input);
            assert_eq!(params.len(), expected.len(), "input: {input:?}");
            let rendered: Vec<String> = params.iter().map(render_param).collect();
            assert_eq!(rendered, expected, "input: {input:?}");
        }

        // Distinguish the three representations on Param itself:
        let empty_str = &parse_mybatis("(String)")[0];
        assert_eq!(empty_str.value.as_deref(), Some(""));
        assert_eq!(empty_str.ty.as_deref(), Some("String"));

        let bare_null = &parse_mybatis("null")[0];
        assert_eq!(bare_null.value, None);
        assert_eq!(bare_null.ty, None);

        let typed_null = &parse_mybatis("null(String)")[0];
        assert_eq!(typed_null.value, None);
        assert_eq!(typed_null.ty.as_deref(), Some("String"));
    }
}
