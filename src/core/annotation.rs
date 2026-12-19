//! Annotation SQL rendering (T1-4): `@Select`/`@Update`/`@Insert`/`@Delete`
//! and `<script>` bodies.
//!
//! Lane L1 owns this file; see `docs/TASKS.md` T1-4.
//!
//! Provider annotations (`@SelectProvider` / `@InsertProvider` / …) are out of
//! scope: they require evaluating user code, which a text-level extractor
//! cannot do. Occurrences inside comments or string literals are matched like
//! real annotations (the extractor has no PSI); the navigation lane can prefer
//! PSI results where it has them.
//!
//! Two layers, deliberately separate:
//!
//! 1. [`parse_annotations`] works on **Java source text** (no PSI): it extracts
//!    the SQL constant of each statement annotation together with the byte
//!    range of the annotation and the line / offset of the annotated method,
//!    which the navigation and diagnostics lanes need;
//! 2. [`render_annotated`] turns an extracted statement into SQL. Plain
//!    annotation SQL is handled as one text node (`${}` / `#{}` behave exactly
//!    like mapper text; `<` and `>` need no escaping), while a `<script>` body
//!    is parsed and rendered through the same node tree as mapper XML.
//!
//! MyBatis joins array values with a space (`String.join(" ", value)`) and
//! concatenates `+`-joined constants without a separator; both rules are
//! covered by tests.

use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::xml::RenderOutput;
use super::xml::render_nodes_detailed;
use super::xml::script::{SqlNode, build_script};
use super::xml::token::contains_token;
use super::xml::{ConditionSwitches, DetailedRender};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum AnnotationKind {
    Select,
    Insert,
    Update,
    Delete,
}

impl AnnotationKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Select => "select",
            Self::Insert => "insert",
            Self::Update => "update",
            Self::Delete => "delete",
        }
    }

    pub fn from_annotation_name(name: &str) -> Option<Self> {
        match name {
            "Select" => Some(Self::Select),
            "Insert" => Some(Self::Insert),
            "Update" => Some(Self::Update),
            "Delete" => Some(Self::Delete),
            _ => None,
        }
    }

    /// The annotation's simple name, capitalised as the source writes it
    /// (`Select`, not `select`), for a message that points the reader at it.
    pub fn annotation_name(self) -> &'static str {
        match self {
            Self::Select => "Select",
            Self::Insert => "Insert",
            Self::Update => "Update",
            Self::Delete => "Delete",
        }
    }
}

/// One statement found in Java source text.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AnnotatedStatement {
    pub kind: AnnotationKind,
    /// SQL constant, already joined per MyBatis rules.
    pub sql: String,
    /// 1-based line of the annotation itself.
    pub line: usize,
    /// Byte offset of the `@`.
    pub annotation_start: usize,
    /// Byte offset just past the annotation's closing `)`.
    pub annotation_end: usize,
    pub method_name: Option<String>,
    /// 1-based line of the annotated method declaration.
    pub method_line: Option<usize>,
    /// Byte offset of the method name.
    pub method_start: Option<usize>,
    /// True when the SQL constant starts with `<script>`.
    pub is_script: bool,
}

/// Extracts every `@Select` / `@Insert` / `@Update` / `@Delete` with a string
/// (or string-array) value. Malformed annotations are skipped, never panicked.
pub fn parse_annotations(java_text: &str) -> Vec<AnnotatedStatement> {
    let bytes = java_text.as_bytes();
    let mut out = Vec::new();
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i] != b'@' {
            i += 1;
            continue;
        }
        if i > 0 && is_identifier_byte(bytes[i - 1]) {
            i += 1;
            continue;
        }
        let Some((kind, name_end)) = annotation_name(java_text, i + 1) else {
            i += 1;
            continue;
        };
        let Some(pos) = skip_whitespace(java_text, name_end) else {
            i += 1;
            continue;
        };
        if pos >= bytes.len() || bytes[pos] != b'(' {
            i += 1;
            continue;
        }
        let Some((sql, after_args)) = parse_annotation_value(java_text, pos + 1) else {
            i += 1;
            continue;
        };
        let Some(after_close) = skip_whitespace(java_text, after_args) else {
            i += 1;
            continue;
        };
        if after_close >= bytes.len() || bytes[after_close] != b')' {
            i += 1;
            continue;
        }
        let annotation_end = after_close + 1;
        let (method_name, method_start) = find_method_after(java_text, annotation_end);
        out.push(AnnotatedStatement {
            kind,
            is_script: sql.trim_start().starts_with("<script>"),
            sql,
            // Filled by `fill_lines` once every statement is collected: counting
            // newlines from the file start per statement is quadratic on a file
            // with many annotations (T-D305 §3).
            line: 0,
            annotation_start: i,
            annotation_end,
            method_line: None,
            method_name,
            method_start,
        });
        i = annotation_end;
    }
    fill_lines(java_text, &mut out);
    out
}

/// A statement annotation that is there, but whose value this reader cannot
/// turn into SQL — `@Select(SQL_PROVIDER)`, `@Update(SOME_CONSTANT)`.
///
/// [`parse_annotations`] drops these (there is no SQL to return), which makes
/// "the file has no annotated statement" ambiguous: it is true both for a class
/// that carries no annotation at all and for one whose annotation holds a
/// provider class. The two deserve different answers — the first has nothing to
/// preview, the second has SQL this text-level reader will not guess — so the
/// dropped ones are reported here instead of vanishing.
#[derive(Debug, Clone, PartialEq)]
pub struct BareStatementAnnotation {
    pub kind: AnnotationKind,
    /// Byte offset of the `@`.
    pub annotation_start: usize,
    /// Byte offset just past the annotation's closing `)`, or past the name when
    /// the parentheses do not balance.
    pub annotation_end: usize,
    /// The method the annotation decorates, when one follows it.
    pub method_name: Option<String>,
    /// Byte offset of that method's name.
    pub method_start: Option<usize>,
    /// 1-based line of the annotation.
    pub line: usize,
}

/// Every `@Select` / `@Insert` / `@Update` / `@Delete` with an argument list
/// whose value is not a string (or string-array) literal.
///
/// Same scan as [`parse_annotations`], so the two never disagree about what an
/// annotation is: a name inside a comment or a longer identifier is not one, and
/// an annotation without `(` is not one either.
pub fn parse_bare_annotations(java_text: &str) -> Vec<BareStatementAnnotation> {
    let bytes = java_text.as_bytes();
    let mut out = Vec::new();
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i] != b'@' {
            i += 1;
            continue;
        }
        if i > 0 && is_identifier_byte(bytes[i - 1]) {
            i += 1;
            continue;
        }
        let Some((kind, name_end)) = annotation_name(java_text, i + 1) else {
            i += 1;
            continue;
        };
        let Some(pos) = skip_whitespace(java_text, name_end) else {
            i += 1;
            continue;
        };
        if pos >= bytes.len() || bytes[pos] != b'(' {
            i += 1;
            continue;
        }
        // The value is what decides: a literal one is a statement
        // (`parse_annotations` has it), anything else is this struct's subject.
        let rendered = parse_annotation_value(java_text, pos + 1)
            .and_then(|(sql, after_args)| Some((sql, skip_whitespace(java_text, after_args)?)))
            .filter(|(_, after_args)| bytes.get(*after_args) == Some(&b')'));
        let end = skip_balanced(java_text, pos).unwrap_or(pos + 1);
        if let Some((_, after_args)) = rendered {
            // A statement: `parse_annotations` owns it.
            i = after_args + 1;
            continue;
        }
        let (method_name, method_start) = find_method_after(java_text, end);
        out.push(BareStatementAnnotation {
            kind,
            annotation_start: i,
            annotation_end: end,
            method_name,
            method_start,
            line: line_of(java_text, i),
        });
        i = end;
    }
    out
}

/// Numbers `line` and `method_line` in one forward pass each.
///
/// The statements arrive in document order, so a cursor that only moves forward
/// costs one newline scan per file instead of one per statement. `line` stays
/// 1-based and `method_line` stays `None` when no method follows, so callers see
/// exactly the values [`line_of`] produced.
fn fill_lines(text: &str, statements: &mut [AnnotatedStatement]) {
    let mut cursor = 0usize;
    let mut line = 1usize;
    for statement in statements.iter_mut() {
        advance_line(text, &mut cursor, &mut line, statement.annotation_start);
        statement.line = line;
    }
    let mut cursor = 0usize;
    let mut line = 1usize;
    for statement in statements.iter_mut() {
        let Some(start) = statement.method_start else {
            continue;
        };
        advance_line(text, &mut cursor, &mut line, start);
        statement.method_line = Some(line);
    }
}

/// Moves `cursor`/`line` forward to `to`. A target behind the cursor (which the
/// document order rules out) falls back to the direct count, so a caller with a
/// surprising offset still gets the right line.
fn advance_line(text: &str, cursor: &mut usize, line: &mut usize, to: usize) {
    let to = to.min(text.len());
    if to < *cursor {
        *line = line_of(text, to);
    } else {
        *line += text[*cursor..to].matches('\n').count();
    }
    *cursor = to;
}

/// Renders an extracted annotation statement.
pub fn render_annotated(statement: &AnnotatedStatement, params: &Value) -> RenderOutput {
    render_annotated_with(statement, params).output
}

/// [`render_annotated`] with the placeholder and condition lists (C-40).
///
/// The annotation's SQL becomes the same node tree a mapper's text does and
/// goes through the same [`render_nodes_detailed`], so `${…}` (in particular
/// the `${ew.customSqlSegment}` a Wrapper argument fills in, C-41) resolves,
/// refuses and notes exactly as it does on the XML chain. A caller that has the
/// Wrapper fragment for this method — `params.ew = {"customSqlSegment": "WHERE
/// …"}` — hands it in here and gets the SQL the running application would build
/// instead of the raw placeholder.
pub fn render_annotated_with(
    statement: &AnnotatedStatement,
    params: &Value,
) -> DetailedRender {
    if statement.is_script {
        return match build_script(&statement.sql) {
            Ok(node) => render_nodes_detailed(
                &node,
                params,
                false,
                Vec::new(),
                ConditionSwitches::Evaluate,
            ),
            Err(e) => DetailedRender {
                output: RenderOutput::unresolved(e.message_key, e.detail),
                params: Vec::new(),
                conditions: Vec::new(),
            },
        };
    }
    let node = if contains_token(&statement.sql, "${", "}") {
        SqlNode::Mixed(vec![SqlNode::Text(statement.sql.clone())])
    } else {
        SqlNode::Mixed(vec![SqlNode::StaticText(statement.sql.clone())])
    };
    render_nodes_detailed(
        &node,
        params,
        false,
        Vec::new(),
        ConditionSwitches::Evaluate,
    )
}

fn is_identifier_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_' || b == b'$'
}

fn annotation_name(text: &str, start: usize) -> Option<(AnnotationKind, usize)> {
    let bytes = text.as_bytes();
    let mut end = start;
    while end < bytes.len() && is_identifier_byte(bytes[end]) {
        end += 1;
    }
    let name = &text[start..end];
    AnnotationKind::from_annotation_name(name).map(|kind| (kind, end))
}

fn skip_whitespace(text: &str, mut pos: usize) -> Option<usize> {
    let bytes = text.as_bytes();
    while pos < bytes.len() && bytes[pos].is_ascii_whitespace() {
        pos += 1;
    }
    Some(pos)
}

/// Parses the annotation value (single string, `+` concatenation, or `{...}`
/// array) starting right after the opening `(`. Returns the joined SQL and the
/// offset just past the value (before the closing `)`).
fn parse_annotation_value(text: &str, pos: usize) -> Option<(String, usize)> {
    let bytes = text.as_bytes();
    let mut pos = skip_whitespace(text, pos)?;
    if pos < bytes.len() && bytes[pos] == b'{' {
        pos += 1;
        let mut items = Vec::new();
        loop {
            pos = skip_whitespace(text, pos)?;
            if pos >= bytes.len() {
                return None;
            }
            if bytes[pos] == b'}' {
                pos += 1;
                break;
            }
            let (item, next) = parse_constant(text, pos)?;
            items.push(item);
            pos = skip_whitespace(text, next)?;
            if pos < bytes.len() && bytes[pos] == b',' {
                pos += 1;
                continue;
            }
            if pos < bytes.len() && bytes[pos] == b'}' {
                pos += 1;
                break;
            }
            return None;
        }
        return Some((items.join(" "), pos));
    }
    parse_constant(text, pos)
}

/// Parses `"a"`, `"a" + "b"` (no separator, as Java concatenates).
fn parse_constant(text: &str, pos: usize) -> Option<(String, usize)> {
    let (first, mut next) = parse_string_literal(text, pos)?;
    let mut joined = first;
    loop {
        let probe = skip_whitespace(text, next)?;
        if probe < text.len() && text.as_bytes()[probe] == b'+' {
            let after_plus = skip_whitespace(text, probe + 1)?;
            let (part, after) = parse_string_literal(text, after_plus)?;
            joined.push_str(&part);
            next = after;
        } else {
            return Some((joined, next));
        }
    }
}

fn parse_string_literal(text: &str, mut pos: usize) -> Option<(String, usize)> {
    let bytes = text.as_bytes();
    if pos >= bytes.len() || bytes[pos] != b'"' {
        return None;
    }
    pos += 1;
    let mut out = String::new();
    while pos < bytes.len() {
        let b = bytes[pos];
        if b == b'"' {
            return Some((out, pos + 1));
        }
        if b == b'\\' {
            pos += 1;
            if pos >= bytes.len() {
                return None;
            }
            let esc = bytes[pos];
            pos += 1;
            match esc {
                b'n' => out.push('\n'),
                b't' => out.push('\t'),
                b'r' => out.push('\r'),
                b'"' => out.push('"'),
                b'\'' => out.push('\''),
                b'\\' => out.push('\\'),
                b'b' => out.push('\u{8}'),
                b'f' => out.push('\u{c}'),
                b'u' => {
                    if pos + 4 > bytes.len() {
                        return None;
                    }
                    let hex = &text[pos..pos + 4];
                    let value = u32::from_str_radix(hex, 16).ok()?;
                    out.push(char::from_u32(value)?);
                    pos += 4;
                }
                other => out.push(other as char),
            }
            continue;
        }
        let ch = text[pos..].chars().next()?;
        out.push(ch);
        pos += ch.len_utf8();
    }
    None
}

/// The method a declaration head declares: its name and the offset of the `(`
/// that opens its parameter list.
///
/// This is [`find_method_after`] exposed without an annotation in front of it.
/// The wrapper lane asks the same question — "which method does this statement
/// declare?" — about a head that carries no annotation, and both lanes have to
/// answer it the same way for "the caret is inside this method" to mean one
/// thing across the reader.
///
/// The answer is textual: `if (cond) {` yields `if`, because this scan only
/// knows identifiers and parentheses. Callers that need a *method* filter the
/// block heads themselves.
pub fn method_head_at(text: &str, from: usize) -> Option<(String, usize)> {
    let (name, start) = find_method_after(text, from);
    Some((name?, start?))
}

/// Skips annotations and modifiers after an annotation, then reports the method
/// name and its offset. Stops at `;` / `{` / `}` without a parameter list.
fn find_method_after(text: &str, from: usize) -> (Option<String>, Option<usize>) {
    let bytes = text.as_bytes();
    let mut pos = from;
    let mut last_ident: Option<(String, usize)> = None;
    while pos < bytes.len() {
        let b = bytes[pos];
        if b.is_ascii_whitespace() {
            pos += 1;
            continue;
        }
        if b == b'@' {
            pos += 1;
            while pos < bytes.len() && is_identifier_byte(bytes[pos]) {
                pos += 1;
            }
            let probe = match skip_whitespace(text, pos) {
                Some(p) => p,
                None => break,
            };
            if probe < bytes.len() && bytes[probe] == b'(' {
                match skip_balanced(text, probe) {
                    Some(after) => pos = after,
                    None => break,
                }
            }
            continue;
        }
        if b == b'(' {
            return match last_ident {
                Some((name, start)) => (Some(name), Some(start)),
                None => (None, None),
            };
        }
        if b == b';' || b == b'{' || b == b'}' {
            return (None, None);
        }
        if is_identifier_byte(b) {
            let start = pos;
            while pos < bytes.len() && is_identifier_byte(bytes[pos]) {
                pos += 1;
            }
            last_ident = Some((text[start..pos].to_string(), start));
            continue;
        }
        if b == b'<'
            && let Some(after) = skip_angle(text, pos)
        {
            pos = after;
            continue;
        }
        pos += 1;
    }
    (None, None)
}

fn skip_balanced(text: &str, start: usize) -> Option<usize> {
    let bytes = text.as_bytes();
    let mut depth = 0i32;
    let mut pos = start;
    while pos < bytes.len() {
        match bytes[pos] {
            b'(' => depth += 1,
            b')' => {
                depth -= 1;
                if depth == 0 {
                    return Some(pos + 1);
                }
            }
            b'"' => {
                let (_, next) = parse_string_literal(text, pos)?;
                pos = next;
                continue;
            }
            _ => {}
        }
        pos += 1;
    }
    None
}

fn skip_angle(text: &str, start: usize) -> Option<usize> {
    let bytes = text.as_bytes();
    let mut pos = start;
    let mut depth = 0i32;
    while pos < bytes.len() {
        match bytes[pos] {
            b'<' => depth += 1,
            b'>' => {
                depth -= 1;
                if depth == 0 {
                    return Some(pos + 1);
                }
            }
            b'\n' => return None,
            _ => {}
        }
        pos += 1;
    }
    None
}

fn line_of(text: &str, offset: usize) -> usize {
    let end = offset.min(text.len());
    text[..end].matches('\n').count() + 1
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::xml::Confidence;
    use serde_json::json;

    const JAVA: &str = r#"
package com.example;

public interface UserMapper {
    @Select("SELECT id, name FROM users WHERE id = #{id}")
    User findById(@Param("id") Long id);

    @Insert({
        "INSERT INTO users (id, name)",
        "VALUES (#{id}, #{name})"
    })
    int insert(User user);

    @Update("UPDATE users SET name = #{name}" +
            " WHERE id = #{id}")
    int rename(@Param("name") String name, @Param("id") Long id);

    @Delete("DELETE FROM users WHERE id = #{id}")
    int deleteById(Long id);

    @Select("<script>SELECT * FROM users <where><if test='name != null'>name = #{name}</if></where></script>")
    java.util.List<User> search(@Param("name") String name);
}
"#;

    #[test]
    fn finds_all_four_annotation_kinds_in_order() {
        let statements = parse_annotations(JAVA);
        assert_eq!(statements.len(), 5);
        assert_eq!(statements[0].kind, AnnotationKind::Select);
        assert_eq!(statements[1].kind, AnnotationKind::Insert);
        assert_eq!(statements[2].kind, AnnotationKind::Update);
        assert_eq!(statements[3].kind, AnnotationKind::Delete);
        assert_eq!(statements[4].kind, AnnotationKind::Select);
    }

    #[test]
    fn single_string_value() {
        let statements = parse_annotations(JAVA);
        assert_eq!(
            statements[0].sql,
            "SELECT id, name FROM users WHERE id = #{id}"
        );
        assert!(!statements[0].is_script);
    }

    #[test]
    fn array_value_is_joined_with_a_space() {
        let statements = parse_annotations(JAVA);
        assert_eq!(
            statements[1].sql,
            "INSERT INTO users (id, name) VALUES (#{id}, #{name})"
        );
    }

    #[test]
    fn plus_concatenation_has_no_separator() {
        let statements = parse_annotations(JAVA);
        assert_eq!(
            statements[2].sql,
            "UPDATE users SET name = #{name} WHERE id = #{id}"
        );
    }

    #[test]
    fn method_name_and_lines_are_reported() {
        let statements = parse_annotations(JAVA);
        assert_eq!(statements[0].method_name.as_deref(), Some("findById"));
        assert_eq!(statements[0].method_line, Some(6));
        assert_eq!(statements[0].line, 5);
        assert_eq!(statements[1].method_name.as_deref(), Some("insert"));
        assert_eq!(statements[2].method_name.as_deref(), Some("rename"));
    }

    #[test]
    fn annotation_and_method_offsets_point_at_the_source() {
        let statements = parse_annotations(JAVA);
        let first = &statements[0];
        assert!(JAVA[first.annotation_start..].starts_with("@Select"));
        assert!(JAVA[..first.annotation_end].ends_with(")"));
        assert!(JAVA[first.method_start.unwrap()..].starts_with("findById"));
    }

    #[test]
    fn script_body_is_flagged_and_rendered_with_dynamic_tags() {
        let statements = parse_annotations(JAVA);
        let script = &statements[4];
        assert!(script.is_script);
        let out = render_annotated(script, &json!({"name": "Ada"}));
        assert_eq!(out.confidence, Confidence::Exact);
        assert_eq!(out.sql, "SELECT * FROM users  WHERE name = ?");
        assert_eq!(out.params, vec![json!("Ada")]);
    }

    #[test]
    fn script_without_matching_branch_renders_the_base_select() {
        let statements = parse_annotations(JAVA);
        let out = render_annotated(&statements[4], &json!({}));
        assert_eq!(out.sql, "SELECT * FROM users");
        assert_eq!(out.confidence, Confidence::Exact);
    }

    #[test]
    fn plain_annotation_renders_parameters_in_order() {
        let statements = parse_annotations(JAVA);
        let out = render_annotated(&statements[0], &json!({"id": 9}));
        assert_eq!(out.sql, "SELECT id, name FROM users WHERE id = ?");
        assert_eq!(out.params, vec![json!(9)]);
        assert_eq!(out.confidence, Confidence::Exact);
    }

    #[test]
    fn plain_annotation_dollar_substitution() {
        let java = r#"interface M { @Select("SELECT ${col} FROM t") java.util.List<X> all(); }"#;
        let statements = parse_annotations(java);
        assert_eq!(statements.len(), 1);
        let out = render_annotated(&statements[0], &json!({"col": "id"}));
        assert_eq!(out.sql, "SELECT id FROM t");
    }

    #[test]
    fn plain_annotation_keeps_unescaped_angle_brackets() {
        let java = r#"interface M { @Select("SELECT * FROM t WHERE a < #{b} AND c > 1") X f(); }"#;
        let statements = parse_annotations(java);
        let out = render_annotated(&statements[0], &json!({"b": 1}));
        assert_eq!(out.sql, "SELECT * FROM t WHERE a < ? AND c > 1");
    }

    #[test]
    fn escapes_inside_the_string_are_decoded() {
        let java = "interface M { @Select(\"SELECT \\\"x\\\" \\nFROM t\") X f(); }";
        let statements = parse_annotations(java);
        assert_eq!(statements[0].sql, "SELECT \"x\" \nFROM t");
    }

    #[test]
    fn unicode_escape_is_decoded() {
        let java = r#"interface M { @Select("SELECT \u0041") X f(); }"#;
        let statements = parse_annotations(java);
        assert_eq!(statements[0].sql, "SELECT A");
    }

    #[test]
    fn ignores_annotations_without_a_string_value() {
        let java = "class A { @Deprecated void x() {} @Select void y() {} }";
        assert!(parse_annotations(java).is_empty());
    }

    #[test]
    fn ignores_unterminated_annotations_without_panicking() {
        let java = "@Select(\"SELECT 1";
        assert!(parse_annotations(java).is_empty());
        let java = "@Select({ \"a\", 1 }) X f();";
        assert!(parse_annotations(java).is_empty());
    }

    #[test]
    fn skips_intervening_parameter_annotations_before_the_method() {
        let java = "interface M {\n  @Select(\"SELECT 1\")\n  @Override\n  java.util.List<X> find(\n    @Param(\"a\") int a\n  );\n}";
        let statements = parse_annotations(java);
        assert_eq!(statements[0].method_name.as_deref(), Some("find"));
        assert_eq!(statements[0].method_line, Some(4));
    }

    #[test]
    fn multiple_statements_keep_source_order() {
        let java = "interface M {\n@Select(\"a\") X a();\n@Delete(\"b\") X b();\n}";
        let statements = parse_annotations(java);
        assert_eq!(statements[0].sql, "a");
        assert_eq!(statements[1].sql, "b");
        assert!(statements[0].annotation_start < statements[1].annotation_start);
    }

    #[test]
    fn script_with_unknown_element_is_unresolved() {
        let java =
            r#"interface M { @Select("<script>SELECT <include refid='x'/></script>") X f(); }"#;
        let statements = parse_annotations(java);
        let out = render_annotated(&statements[0], &json!({}));
        assert_eq!(out.confidence, Confidence::Unresolved);
        assert_eq!(out.sql, "");
    }

    #[test]
    fn empty_array_value_yields_empty_sql() {
        let java = r#"interface M { @Select({}) X f(); }"#;
        let statements = parse_annotations(java);
        assert_eq!(statements[0].sql, "");
        assert_eq!(render_annotated(&statements[0], &json!({})).sql, "");
    }

    #[test]
    fn at_sign_inside_a_string_is_not_an_annotation() {
        let java = "class A { String email = \"a@b\"; @Select(\"ok\") X f(); }";
        let statements = parse_annotations(java);
        assert_eq!(statements.len(), 1);
        assert_eq!(statements[0].sql, "ok");
    }

    // C-40: the Wrapper fragment in an annotation template -------------------

    #[test]
    fn an_annotation_template_resolves_the_wrapper_fragment() {
        // The annotation chain runs the same node tree as a mapper's text, so
        // `${ew.customSqlSegment}` is filled from the call site's fragment
        // instead of showing the raw placeholder.
        let java = r#"interface M {
            @Select("SELECT * FROM user ${ew.customSqlSegment}")
            List<User> list(@Param(Constants.WRAPPER) Wrapper<User> ew);
        }"#;
        let statements = parse_annotations(java);
        let params = json!({"ew": {"customSqlSegment": "WHERE (age > 3)"}});
        let out = render_annotated(&statements[0], &params);
        assert_eq!(out.sql, "SELECT * FROM user WHERE (age > 3)");
        assert_eq!(out.confidence, Confidence::Exact);
        assert!(out.message_keys.is_empty(), "{:?}", out.message_keys);
    }

    #[test]
    fn an_annotation_template_without_the_fragment_says_so() {
        // Reverse: no fragment handed in, so the placeholder resolves to
        // nothing — and the note names the missing segment rather than leaving
        // a silently shorter WHERE clause.
        let java = r#"interface M {
            @Select("SELECT * FROM user ${ew.customSqlSegment}")
            List<User> list(@Param(Constants.WRAPPER) Wrapper<User> ew);
        }"#;
        let statements = parse_annotations(java);
        let out = render_annotated(&statements[0], &json!({}));
        assert_eq!(out.sql, "SELECT * FROM user");
        assert_eq!(out.confidence, Confidence::Partial);
        assert!(
            out.message_keys
                .iter()
                .any(|key| key == crate::core::xml::render::KEY_EW_MISSING),
            "{:?}",
            out.message_keys
        );
    }

    #[test]
    fn the_detailed_annotation_render_carries_the_placeholders_and_branches() {
        // `render_annotated_with` is the same render with the two lists the
        // preview pane draws (C06/C07) — a `<script>` annotation is a real
        // node tree, so it has both.
        let java = r#"interface M {
            @Select("<script>SELECT * FROM user <where><if test='id != null'>id = #{id}</if></where></script>")
            User find(@Param("id") Long id);
        }"#;
        let statements = parse_annotations(java);
        let detailed = render_annotated_with(&statements[0], &json!({"id": 7}));
        assert_eq!(
            detailed.output.sql,
            render_annotated(&statements[0], &json!({"id": 7})).sql
        );
        assert_eq!(detailed.params.len(), 1);
        assert_eq!(detailed.params[0].name, "id");
        assert_eq!(detailed.conditions.len(), 1);
    }
}
