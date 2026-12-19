//! Rendering: SqlNode tree → SQL text + ordered parameter values (T1-1).
//!
//! Whitespace follows the reference engine exactly: sibling segments are joined
//! with a single space (`StringJoiner(" ")`), the final SQL is trimmed at both
//! ends, and a `<trim>` body keeps its own literal whitespace (only the
//! `prefix`/`suffix` step removes the overridden prefix/suffix). Nothing is
//! re-formatted or squeezed beyond that, except that whitespace-only lines the
//! template left behind (a skipped `<if>` and the like) are dropped at the
//! exit — see [`strip_blank_lines`].
//!
//! `${...}` tokens are substituted during the walk (`ew.*` fragments are
//! spliced verbatim; every other expression goes through the restricted OGNL
//! subset). `#{...}` tokens are converted to `?` in a final pass and their
//! values are collected in SQL order.

use std::collections::BTreeMap;

use serde_json::Value;

use super::Note;
use super::ognl;
use super::script::{ForeachNode, SqlNode, TrimNode};
use super::token::{ParameterToken, parse_tokens};

pub const KEY_EW_MISSING: &str = "xml.ew.missing_segment";
pub const KEY_FOREACH_NULL: &str = "xml.foreach.null_collection";
pub const KEY_FOREACH_NOT_ITERABLE: &str = "xml.foreach.not_iterable";
pub const KEY_FOREACH_EMPTY: &str = "xml.foreach.empty";
pub const KEY_BIND_FAILED: &str = "xml.bind.failed";
/// A `<bind>` (or any expression) written as `||expr||` — accepted, but the
/// running application rejects it (C-56).
pub const KEY_BIND_OR_BAR_WRAP: &str = "ognl.or_bar_wrap";
pub const KEY_SELECT_KEY_SKIPPED: &str = "xml.select_key.skipped";
/// `<selectKey>` written where the mapper DTD does not allow it (C-57): the
/// preview leaves it out, and MyBatis refuses to load the whole mapper file.
pub const KEY_SELECT_KEY_ILLEGAL_POSITION: &str = "xml.select_key.illegal_position";
pub const KEY_TOO_DEEP: &str = "xml.too_deep";
pub const KEY_OGNL_TEST_FAILED: &str = "ognl.test.unresolved";

/// How deeply one element may nest inside another (`<if>` in `<if>` in …)
/// before the render refuses to go on.
///
/// The walk in [`render_node`] is recursive, so hand-written or machine-
/// generated XML can exhaust the stack; a native stack overflow is not a panic
/// and cannot be caught (`panic = "abort"` in release), which is why the guard
/// has to stop *before* recursing instead of recovering afterwards (E-03).
/// 64 is far above anything a mapper writes — MyBatis' own templates stay in
/// single digits — and independent of [`super::include::MAX_DEPTH`], which
/// guards a different axis (the `<include>` expansion chain).
pub const MAX_NEST_DEPTH: usize = 64;

pub struct RenderCtx {
    pub bindings: BTreeMap<String, Value>,
    pub unique: usize,
    pub partial: bool,
    pub unresolved: Option<(String, String)>,
    pub notes: Vec<Note>,
    pub dollar_substitutions: usize,
    /// Condition switches the page set (C07): condition id → truth. An id in
    /// this map decides its `<if>` / `<when>`; an id absent from it falls back
    /// to the OGNL evaluation, exactly as the reference's
    /// `DynamicContext.conditionResult(test)` does (its `n` map).
    pub conditions: BTreeMap<String, bool>,
}

impl RenderCtx {
    pub fn new(params: &Value) -> Self {
        let mut bindings = BTreeMap::new();
        match params {
            Value::Object(map) => {
                for (k, v) in map {
                    bindings.insert(k.clone(), v.clone());
                }
            }
            Value::Null => {}
            other => {
                bindings.insert("value".to_string(), other.clone());
            }
        }
        bindings.insert("_parameter".to_string(), params.clone());
        Self {
            bindings,
            unique: 0,
            partial: false,
            unresolved: None,
            notes: Vec::new(),
            dollar_substitutions: 0,
            conditions: BTreeMap::new(),
        }
    }

    fn note(&mut self, key: &str, detail: impl Into<String>) {
        self.notes.push(Note {
            message_key: key.to_string(),
            detail: detail.into(),
        });
    }

    fn fail(&mut self, key: &str, detail: impl Into<String>) {
        if self.unresolved.is_none() {
            self.unresolved = Some((key.to_string(), detail.into()));
        }
    }
}

/// Output segments are appended here.
pub trait Sink {
    fn append(&mut self, sql: &str);
}

pub struct RootSink {
    pub buf: String,
}

impl Sink for RootSink {
    fn append(&mut self, sql: &str) {
        if sql.is_empty() {
            return;
        }
        if !self.buf.is_empty() {
            self.buf.push(' ');
        }
        self.buf.push_str(sql);
    }
}

struct TrimSink<'a> {
    buf: String,
    delegate: &'a mut dyn Sink,
}

impl Sink for TrimSink<'_> {
    fn append(&mut self, sql: &str) {
        if sql.is_empty() {
            return;
        }
        if let Some(last) = self.buf.chars().last() {
            let first = sql.chars().next().unwrap_or(' ');
            if needs_separator(last, first) {
                self.buf.push(' ');
            }
        }
        self.buf.push_str(sql);
    }
}

fn needs_separator(last: char, first: char) -> bool {
    (ends_operand(last) && starts_identifier(first)) || (is_operator(last) && first == '(')
}

fn is_operator(c: char) -> bool {
    "=<>!+-*/%|&^".contains(c)
}

fn starts_identifier(c: char) -> bool {
    c.is_alphanumeric() || c == '_' || c == '$'
}

fn ends_operand(c: char) -> bool {
    starts_identifier(c) || matches!(c, ')' | ']' | '}' | '?' | '\'' | '"' | '`')
}

struct PrefixedSink<'a> {
    delegate: &'a mut dyn Sink,
    prefix: String,
    applied: bool,
}

impl Sink for PrefixedSink<'_> {
    fn append(&mut self, sql: &str) {
        if !self.applied && !sql.trim().is_empty() {
            let sep = if self
                .prefix
                .chars()
                .last()
                .map(|c| c.is_alphanumeric())
                .unwrap_or(false)
            {
                format!("{} ", self.prefix)
            } else {
                self.prefix.clone()
            };
            self.delegate.append(&sep);
            self.applied = true;
        }
        self.delegate.append(sql);
    }
}

struct FilteredSink<'a> {
    delegate: &'a mut dyn Sink,
    item: Option<String>,
    index: Option<String>,
    unique: usize,
}

impl Sink for FilteredSink<'_> {
    fn append(&mut self, sql: &str) {
        let rewritten = parse_tokens(sql, "#{", "}", &mut |content| {
            let mut new_content = content.to_string();
            if let Some(item) = &self.item
                && let Some(rewritten) =
                    rewrite_name(content, item, &format!("__frch_{item}_{}", self.unique))
            {
                new_content = rewritten;
            }
            if new_content == content
                && let Some(index) = &self.index
                && let Some(rewritten) =
                    rewrite_name(content, index, &format!("__frch_{index}_{}", self.unique))
            {
                new_content = rewritten;
            }
            format!("#{{{new_content}}}")
        });
        self.delegate.append(rewritten.trim());
    }
}

/// Rewrites `item` / `item.x` to `__frch_item_N` at the start of a `#{}` body.
/// The name must be followed by `.`, `,`, `:`, whitespace or end-of-string
/// (so `itemName` is not touched).
fn rewrite_name(content: &str, name: &str, replacement: &str) -> Option<String> {
    let start = content
        .char_indices()
        .find(|(_, c)| !c.is_whitespace())
        .map(|(i, _)| i)?;
    let rest = &content[start..];
    if !rest.starts_with(name) {
        return None;
    }
    let after = start + name.len();
    let ok = match content[after..].chars().next() {
        None => true,
        Some(c) => matches!(c, '.' | ',' | ':') || c.is_whitespace(),
    };
    if !ok {
        return None;
    }
    Some(format!("{replacement}{}", &content[after..]))
}

/// Applies the tree and returns the un-tokenised SQL.
pub fn render_tree(node: &SqlNode, ctx: &mut RenderCtx) -> String {
    let mut root = RootSink { buf: String::new() };
    render_node(node, ctx, &mut root, "", 0);
    strip_blank_lines(root.buf.trim())
}

/// How deep the elements of `node` nest, measured with an explicit stack so
/// the measurement itself cannot overflow.
///
/// [`collect_conditions`] and [`render_tree`] both recurse over the same tree,
/// and they run before [`render_node`]'s own guard could fire, so the caller
/// checks the tree once with this instead of relying on a single recursive
/// site (E-03). Element nesting — the body of an `<if>`/`<trim>`/`<foreach>`/
/// `<choose>` branch — is what counts; siblings are all at their parent's
/// depth.
pub fn nest_depth(node: &SqlNode) -> usize {
    let mut deepest = 0usize;
    let mut stack: Vec<(&SqlNode, usize)> = vec![(node, 0)];
    while let Some((current, depth)) = stack.pop() {
        deepest = deepest.max(depth);
        match current {
            SqlNode::Mixed(children) => {
                for child in children {
                    stack.push((child, depth));
                }
            }
            SqlNode::If { contents, .. } => stack.push((contents, depth + 1)),
            SqlNode::Trim(trim) => stack.push((&trim.contents, depth + 1)),
            SqlNode::Foreach(foreach) => stack.push((&foreach.contents, depth + 1)),
            SqlNode::Choose { whens, otherwise } => {
                for (_, contents) in whens {
                    stack.push((contents, depth + 1));
                }
                if let Some(default) = otherwise {
                    stack.push((default, depth + 1));
                }
            }
            SqlNode::StaticText(_)
            | SqlNode::Text(_)
            | SqlNode::Bind { .. }
            | SqlNode::SelectKey { .. } => {}
        }
    }
    deepest
}

/// Parse-phase `${…}` fact: true when the built node tree carries any
/// [`SqlNode::Text`] node.
///
/// [`super::script::build`] tags a text node [`SqlNode::Text`] exactly when
/// `contains_token(text, "${", "}")` holds, so this is the parse-time `${`
/// token presence the U1 contract's `hasDollarRawSegments` names:
///
/// - independent of which `<if>`/`<when>` branches actually render and of
///   whether the substitution succeeds later;
/// - `${}` inside SQL string literals is **included** (the token scan is not
///   string-aware);
/// - `\${` escapes are not tokens (`contains_token` honours the backslash
///   escape).
///
/// Deliberately **not** [`RenderCtx::dollar_substitutions`]: that counter only
/// counts substitutions the render walk actually performed (visited branches
/// only), which is a different fact — the contract forbids conflating them.
pub fn has_dollar_token(node: &SqlNode) -> bool {
    let mut stack: Vec<&SqlNode> = vec![node];
    while let Some(current) = stack.pop() {
        match current {
            SqlNode::Mixed(children) => stack.extend(children.iter()),
            SqlNode::Text(_) => return true,
            SqlNode::If { contents, .. } => stack.push(contents),
            SqlNode::Trim(trim) => stack.push(&trim.contents),
            SqlNode::Foreach(foreach) => stack.push(&foreach.contents),
            SqlNode::Choose { whens, otherwise } => {
                for (_, contents) in whens {
                    stack.push(contents);
                }
                if let Some(default) = otherwise {
                    stack.push(default);
                }
            }
            SqlNode::StaticText(_) | SqlNode::Bind { .. } | SqlNode::SelectKey { .. } => {}
        }
    }
    false
}

/// Where the line scanner is when it reaches a newline.
#[derive(Clone, Copy, PartialEq, Eq)]
enum LexState {
    Normal,
    SingleQuote,
    DoubleQuote,
    Backtick,
    LineComment,
    BlockComment,
}

/// Drops lines that carry nothing but whitespace, unless they sit inside a
/// string literal or a comment (T-D305 §1).
///
/// MBG-style templates put every `<if>` / `<where>` / `<foreach>` on its own
/// line, so a branch that renders nothing leaves its indentation behind and the
/// rendered SQL grows blank lines between the real clauses. The cleanup is
/// line-based but literal-aware: a blank line inside `'…'`, `"…"`, `` `…` ``,
/// a `--` / `#` comment or a `/* … */` block is kept, because removing it would
/// change the SQL (a string value) or the comment block. Only whitespace is
/// removed; no other character is moved or rewritten.
fn strip_blank_lines(sql: &str) -> String {
    let mut out = String::with_capacity(sql.len());
    let mut line = String::new();
    let mut state = LexState::Normal;
    let mut chars = sql.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '\n' {
            let keep = state != LexState::Normal || !line.trim().is_empty();
            if keep {
                out.push_str(&line);
                out.push('\n');
            }
            line.clear();
            if state == LexState::LineComment {
                state = LexState::Normal;
            }
            continue;
        }
        match state {
            LexState::Normal => match c {
                '\'' => {
                    state = LexState::SingleQuote;
                    line.push(c);
                }
                '"' => {
                    state = LexState::DoubleQuote;
                    line.push(c);
                }
                '`' => {
                    state = LexState::Backtick;
                    line.push(c);
                }
                // `#{…}` is a MyBatis placeholder, not a comment.
                '#' if chars.peek() != Some(&'{') => {
                    state = LexState::LineComment;
                    line.push(c);
                }
                '-' if chars.peek() == Some(&'-') => {
                    line.push(c);
                    line.push(chars.next().unwrap_or('-'));
                    state = LexState::LineComment;
                }
                '/' if chars.peek() == Some(&'*') => {
                    line.push(c);
                    line.push(chars.next().unwrap_or('*'));
                    state = LexState::BlockComment;
                }
                _ => line.push(c),
            },
            LexState::SingleQuote | LexState::DoubleQuote => {
                line.push(c);
                let quote = if state == LexState::SingleQuote {
                    '\''
                } else {
                    '"'
                };
                if c == '\\' {
                    if let Some(escaped) = chars.next() {
                        line.push(escaped);
                    }
                } else if c == quote {
                    if chars.peek() == Some(&quote) {
                        line.push(chars.next().unwrap_or(quote));
                    } else {
                        state = LexState::Normal;
                    }
                }
            }
            LexState::Backtick => {
                line.push(c);
                if c == '`' {
                    if chars.peek() == Some(&'`') {
                        line.push(chars.next().unwrap_or('`'));
                    } else {
                        state = LexState::Normal;
                    }
                }
            }
            LexState::LineComment => line.push(c),
            LexState::BlockComment => {
                line.push(c);
                if c == '*' && chars.peek() == Some(&'/') {
                    line.push(chars.next().unwrap_or('/'));
                    state = LexState::Normal;
                }
            }
        }
    }
    if !line.trim().is_empty() || state != LexState::Normal {
        out.push_str(&line);
    }
    out
}

/// The id of a condition node: its position in the tree, dotted.
///
/// A path (not a running counter) is what makes the id stable: the collection
/// pass and the render pass walk the same tree, but the render pass skips the
/// contents of a false `<if>`, so a counter would drift apart between the two.
/// See [`collect_conditions`] for the segment scheme.
fn child_path(path: &str, segment: &str) -> String {
    if path.is_empty() {
        segment.to_string()
    } else {
        format!("{path}.{segment}")
    }
}

fn render_node(node: &SqlNode, ctx: &mut RenderCtx, sink: &mut dyn Sink, path: &str, depth: usize) {
    // Refuse *before* recursing: a native stack overflow cannot be caught
    // (`panic = "abort"` in release), so running out of depth has to be a
    // rendered reason, not a crashed process (E-03).
    if depth > MAX_NEST_DEPTH {
        ctx.fail(
            KEY_TOO_DEEP,
            format!("element nesting deeper than {MAX_NEST_DEPTH}"),
        );
        return;
    }
    match node {
        SqlNode::Mixed(children) => {
            for (index, child) in children.iter().enumerate() {
                render_node(
                    child,
                    ctx,
                    sink,
                    &child_path(path, &index.to_string()),
                    depth,
                );
            }
        }
        SqlNode::StaticText(text) => sink.append(text),
        SqlNode::Text(text) => render_text(text, ctx, sink),
        SqlNode::If { test, contents } => {
            if condition_truth(path, test, ctx) {
                render_node(contents, ctx, sink, &child_path(path, "c"), depth + 1);
            }
        }
        SqlNode::Choose { whens, otherwise } => {
            for (index, (test, contents)) in whens.iter().enumerate() {
                let branch = child_path(path, &format!("w{index}"));
                if condition_truth(&branch, test, ctx) {
                    render_node(contents, ctx, sink, &child_path(&branch, "c"), depth + 1);
                    return;
                }
            }
            if let Some(default) = otherwise {
                render_node(default, ctx, sink, &child_path(path, "o"), depth + 1);
            }
        }
        SqlNode::Bind { name, value } => bind(name, value, ctx),
        SqlNode::SelectKey { illegal_in } => {
            // MyBatis 3.5.19 drops `<selectKey>` while building the statement
            // (`XMLStatementBuilder.removeSelectKeyNodes`): it is a second
            // statement, so it never reaches the database as part of this one.
            // Skipping it silently would hide the loss, hence the note.
            ctx.partial = true;
            match illegal_in {
                // Written where the DTD allows it: the skip is all there is to
                // say.
                None => ctx.note(KEY_SELECT_KEY_SKIPPED, path.to_string()),
                // Written anywhere else, the mapper file will not load at all —
                // a much bigger fact than "left out of this statement".
                Some(parent) => {
                    ctx.note(KEY_SELECT_KEY_ILLEGAL_POSITION, format!("<{parent}>"));
                }
            }
        }
        SqlNode::Trim(trim) => {
            let mut buffer = TrimSink {
                buf: String::new(),
                delegate: &mut *sink,
            };
            render_node(
                &trim.contents,
                ctx,
                &mut buffer,
                &child_path(path, "c"),
                depth + 1,
            );
            let result = apply_trim(&buffer.buf, trim);
            buffer.delegate.append(&result);
        }
        SqlNode::Foreach(foreach) => {
            render_foreach(foreach, ctx, sink, &child_path(path, "c"), depth + 1)
        }
    }
}

/// The truth of one condition node: the page's switch when it set one, the
/// expression otherwise.
fn condition_truth(id: &str, test: &str, ctx: &mut RenderCtx) -> bool {
    if let Some(switched) = ctx.conditions.get(id) {
        return *switched;
    }
    evaluate_test(test, ctx)
}

/// A `<bind name="x" value="…"/>`: evaluate and bind, or — when the
/// expression cannot be evaluated — bind `null` and go on (C-55).
///
/// MyBatis's `VarDeclSqlNode` throws on a failing `value`, but the reference
/// implementation (and this renderer, from C-55) binds `null` instead: a bind
/// is a *named* value, and the statement that follows is still the statement
/// the user wrote. Refusing the whole statement threw away every clause that
/// had nothing to do with the one variable, for a reason a reader could not
/// act on in the preview. So the variable is bound to `null`, the render is
/// marked `partial`, and the note names the variable and the expression.
///
/// What that `null` then does is not a guess, which is why this is not the
/// `${…}` fail-closed case: `#{x}` binds a null parameter (what a running
/// application with an unresolvable bind would also send), `<if test="x != null">`
/// is false, and `${x}` is the empty string — every one of them is the
/// determined value of `null`, not a stand-in for something unknown. The
/// note is what keeps it honest: the SQL below may lack a clause the
/// application would have had. A `${…}` whose *own* expression fails is still
/// refused by [`render_dollar`]; this function does not touch that door.
fn bind(name: &str, value: &str, ctx: &mut RenderCtx) {
    // The wrapper is accepted (the reference does too) but never silent: the
    // note is what tells the reader their mapper fails outside the preview.
    if ognl::or_bar_wrap(value).0 {
        ctx.partial = true;
        ctx.note(KEY_BIND_OR_BAR_WRAP, name);
    }
    let (bound, failure) = match ognl::evaluate(value, &ctx.bindings) {
        Ok(v) => (v, None),
        Err(e) => (Value::Null, Some(e)),
    };
    ctx.bindings.insert(name.to_string(), bound);
    if let Some(e) = failure {
        ctx.partial = true;
        ctx.note(
            KEY_BIND_FAILED,
            format!("{name} = {}: {}", excerpt(value), e.detail),
        );
    }
}

/// A `test` expression, **fail-open** (decision 1, 2026-12-01).
///
/// An expression the subset cannot evaluate expands as `true` and marks the
/// render `partial` with a note. `test` only decides whether a clause is
/// spliced in: guessing wrong adds one condition that the note names. Failing
/// the whole statement instead (`unresolved`, no SQL) would hide the SQL the
/// user asked for. `${…}` stays fail-closed — see [`render_dollar`] — because
/// it rewrites the SQL text itself, where a guess produces SQL that was never
/// written. `<bind>` binds `null` and goes on (see [`bind`]): the variable has
/// a determined value, and the note says which clause may be missing.
fn evaluate_test(test: &str, ctx: &mut RenderCtx) -> bool {
    if ognl::or_bar_wrap(test).0 {
        ctx.partial = true;
        ctx.note(KEY_BIND_OR_BAR_WRAP, excerpt(test));
    }
    match ognl::evaluate(test, &ctx.bindings) {
        Ok(value) => ognl::is_true(&value),
        Err(e) => {
            ctx.partial = true;
            ctx.note(
                KEY_OGNL_TEST_FAILED,
                format!("{}: {}", excerpt(test), e.detail),
            );
            true
        }
    }
}

/// The leading characters of an expression, for a note.
///
/// A `test` attribute can be as long as the document (MCP `sqlv_render_sql`
/// accepts 1 MiB; the N-1 input is 100 000 `!`), and notes travel: into the
/// preview payload, the hover card and the MCP envelope. The reader needs
/// enough to recognise the expression in their file, not all of it, so the note
/// carries the head plus how much was left out.
const NOTE_EXCERPT_CHARS: usize = 200;

fn excerpt(expression: &str) -> String {
    let mut chars = expression.trim().chars();
    let head: String = chars.by_ref().take(NOTE_EXCERPT_CHARS).collect();
    let skipped = chars.count();
    if skipped == 0 {
        head
    } else {
        format!("{head}… (+{skipped} chars)")
    }
}

fn render_text(text: &str, ctx: &mut RenderCtx, sink: &mut dyn Sink) {
    let rendered = parse_tokens(text, "${", "}", &mut |content| {
        ctx.dollar_substitutions += 1;
        render_dollar(content, ctx)
    });
    sink.append(&rendered);
}

fn render_dollar(content: &str, ctx: &mut RenderCtx) -> String {
    let is_ew = is_ew_placeholder(content);
    if ognl::or_bar_wrap(content).0 {
        ctx.partial = true;
        ctx.note(KEY_BIND_OR_BAR_WRAP, excerpt(content));
    }
    match ognl::evaluate(content, &ctx.bindings) {
        Ok(Value::Null) => {
            if is_ew {
                ctx.partial = true;
                ctx.note(KEY_EW_MISSING, content);
            }
            String::new()
        }
        Ok(value) => value_to_sql(&value),
        Err(e) => {
            ctx.fail(e.message_key, format!("${{{content}}}: {}", e.detail));
            String::new()
        }
    }
}

/// `${ew.customSqlSegment}` / `${ew.sqlSelect}` / `${ew.sqlSet}`: a fragment
/// rendered elsewhere and spliced verbatim.
pub fn is_ew_placeholder(content: &str) -> bool {
    let trimmed = content.trim();
    let Some((var, kind)) = trimmed.split_once('.') else {
        return false;
    };
    if var.is_empty()
        || !var
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '$')
    {
        return false;
    }
    matches!(kind, "customSqlSegment" | "sqlSelect" | "sqlSet")
}

/// The binding name a Wrapper argument is visible under inside `${…}`.
pub const WRAPPER_BINDING: &str = "ew";

/// The `@Param` value that marks a Wrapper argument, normalised to the binding
/// name the fragment is looked up under (C-41).
///
/// Mappers usually write the argument as `@Param(Constants.WRAPPER)`, and as
/// the literal `"ew"` where the constant was inlined by hand. Both spellings —
/// and any qualified `…Constants.WRAPPER` — name the same binding, so
/// `${ew.customSqlSegment}` finds the fragment the call site produced instead
/// of resolving to nothing and losing the whole WHERE clause. `None` means "not
/// a Wrapper argument": any other name binds under itself.
///
/// The caller that reads `@Param` hands the raw source text in; this is the one
/// place the equivalence lives.
pub fn wrapper_binding_name(param: &str) -> Option<&'static str> {
    let trimmed = param.trim();
    let bare = trimmed
        .strip_prefix('"')
        .and_then(|rest| rest.strip_suffix('"'))
        .unwrap_or(trimmed);
    if bare == WRAPPER_BINDING {
        return Some(WRAPPER_BINDING);
    }
    // `Constants.WRAPPER`, `com.baomidou.…Constants.WRAPPER`, or a bare
    // `WRAPPER` after a static import.
    if bare.rsplit('.').next() == Some("WRAPPER") {
        return Some(WRAPPER_BINDING);
    }
    None
}

pub fn value_to_sql(value: &Value) -> String {
    match value {
        Value::Null => String::new(),
        Value::String(s) => s.clone(),
        Value::Bool(b) => b.to_string(),
        Value::Number(n) => n.to_string(),
        other => serde_json::to_string(other).unwrap_or_default(),
    }
}

fn render_foreach(
    foreach: &ForeachNode,
    ctx: &mut RenderCtx,
    sink: &mut dyn Sink,
    path: &str,
    depth: usize,
) {
    let collection = match ctx.bindings.get(&foreach.collection_expression).cloned() {
        Some(v) => v,
        None => match ognl::evaluate(&foreach.collection_expression, &ctx.bindings) {
            Ok(v) => v,
            Err(e) => {
                ctx.partial = true;
                ctx.note(
                    KEY_FOREACH_NOT_ITERABLE,
                    format!("{}: {}", foreach.collection_expression, e.detail),
                );
                ctx.fail(e.message_key, e.detail);
                return;
            }
        },
    };
    let items: Vec<(Value, Value)> = match collection {
        Value::Null => {
            if !foreach.nullable {
                ctx.partial = true;
                ctx.note(KEY_FOREACH_NULL, foreach.collection_expression.clone());
            }
            return;
        }
        Value::Array(values) => values
            .into_iter()
            .enumerate()
            .map(|(i, v)| (Value::Number((i as i64).into()), v))
            .collect(),
        Value::Object(map) => map
            .into_iter()
            .map(|(k, v)| (Value::String(k), v))
            .collect(),
        other => {
            ctx.partial = true;
            ctx.note(
                KEY_FOREACH_NOT_ITERABLE,
                format!("{}: {}", foreach.collection_expression, type_label(&other)),
            );
            return;
        }
    };
    if items.is_empty() {
        // An empty (non-null) collection contributes nothing — no `open`, no
        // `close`, no separator — exactly like MyBatis, so `IN` is left with
        // no values and the statement is not runnable. That is the reference
        // behaviour; reporting it as `exact` is not (M-2). The note names the
        // collection that came back empty.
        ctx.partial = true;
        ctx.note(KEY_FOREACH_EMPTY, foreach.collection_expression.clone());
        return;
    }
    if let Some(open) = &foreach.open {
        sink.append(open);
    }
    let mut first = true;
    for (index, item) in items {
        let unique = ctx.unique;
        ctx.unique += 1;
        if let Some(name) = &foreach.index {
            ctx.bindings.insert(name.clone(), index.clone());
            ctx.bindings
                .insert(format!("__frch_{name}_{unique}"), index.clone());
        }
        if let Some(name) = &foreach.item {
            ctx.bindings.insert(name.clone(), item.clone());
            ctx.bindings
                .insert(format!("__frch_{name}_{unique}"), item.clone());
        }
        let separator = if first {
            None
        } else {
            foreach.separator.clone()
        };
        let mut prefixed = PrefixedSink {
            delegate: &mut *sink,
            prefix: separator.unwrap_or_default(),
            applied: false,
        };
        {
            let mut filtered = FilteredSink {
                delegate: &mut prefixed,
                item: foreach.item.clone(),
                index: foreach.index.clone(),
                unique,
            };
            render_node(&foreach.contents, ctx, &mut filtered, path, depth);
        }
        if first {
            first = !prefixed.applied;
        }
    }
    if let Some(close) = &foreach.close {
        sink.append(close);
    }
    if let Some(name) = &foreach.item {
        ctx.bindings.remove(name);
    }
    if let Some(name) = &foreach.index {
        ctx.bindings.remove(name);
    }
}

fn type_label(value: &Value) -> &'static str {
    match value {
        Value::Null => "null",
        Value::Bool(_) => "boolean",
        Value::Number(_) => "number",
        Value::String(_) => "string",
        Value::Array(_) => "array",
        Value::Object(_) => "object",
    }
}

fn apply_trim(buffer: &str, trim: &TrimNode) -> String {
    let mut sql = buffer.trim().to_string();
    let upper = sql.to_uppercase();
    if !upper.is_empty() {
        sql = apply_prefix(&sql, &upper, trim);
        sql = apply_suffix(&sql, &upper, trim);
    }
    sql
}

fn apply_prefix(sql: &str, upper: &str, trim: &TrimNode) -> String {
    let mut result = sql.to_string();
    for to_remove in &trim.prefix_overrides {
        let probe = to_remove.to_uppercase();
        if upper.starts_with(&probe) {
            let cut = to_remove.trim().chars().count();
            result = result.chars().skip(cut).collect();
            break;
        }
    }
    match &trim.prefix {
        Some(prefix) => format!("{prefix} {result}"),
        None => result,
    }
}

fn apply_suffix(sql: &str, upper: &str, trim: &TrimNode) -> String {
    let mut result = sql.to_string();
    for to_remove in &trim.suffix_overrides {
        let probe = to_remove.to_uppercase();
        let trimmed = to_remove.trim().to_uppercase();
        if upper.ends_with(&probe) || upper.ends_with(&trimmed) {
            let cut = to_remove.trim().chars().count();
            let keep = result.chars().count().saturating_sub(cut);
            result = result.chars().take(keep).collect();
            break;
        }
    }
    match &trim.suffix {
        Some(suffix) => format!("{result} {suffix}"),
        None => result,
    }
}

/// Converts `#{...}` to `?` and collects the bound values in SQL order.
pub fn parse_parameters(sql: &str, bindings: &BTreeMap<String, Value>) -> (String, Vec<Value>) {
    let (rendered, values, _) = parse_parameters_meta(sql, bindings);
    (rendered, values)
}

/// One `#{}` placeholder the render consumed, in SQL order (C06).
///
/// The name is the property as written (`id`, `user.name`) and the two types
/// are whatever the token declared (`#{id,jdbcType=BIGINT}`); `None` means the
/// statement did not say. The values themselves come back from the same call,
/// so `metas[i]` belongs to `values[i]`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParameterMeta {
    pub name: String,
    pub jdbc_type: Option<String>,
    pub java_type: Option<String>,
}

/// [`parse_parameters`] plus the placeholder metadata the preview pane shows.
pub fn parse_parameters_meta(
    sql: &str,
    bindings: &BTreeMap<String, Value>,
) -> (String, Vec<Value>, Vec<ParameterMeta>) {
    let mut values = Vec::new();
    let mut metas = Vec::new();
    let rendered = parse_tokens(sql, "#{", "}", &mut |content| {
        let token = ParameterToken::parse(content);
        values.push(resolve_path(bindings, &token.property));
        let attribute = |name: &str| {
            token
                .attributes
                .iter()
                .find(|(key, _)| key.eq_ignore_ascii_case(name))
                .map(|(_, value)| value.clone())
        };
        metas.push(ParameterMeta {
            name: token.property.clone(),
            jdbc_type: attribute("jdbcType"),
            java_type: attribute("javaType"),
        });
        "?".to_string()
    });
    (rendered, values, metas)
}

/// How a toggleable node is tagged in the model (C07).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConditionKind {
    /// A standalone `<if>`.
    If,
    /// One `<when>` of a `<choose>`.
    When,
}

impl ConditionKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::If => "if",
            Self::When => "when",
        }
    }
}

/// One condition switch the preview page draws (C07).
///
/// `id` is the node's position in the tree (dotted path: a `Mixed` child by
/// index, `c` for a node's contents, `wN` for the Nth `<when>`, `o` for an
/// `<otherwise>`). A path — not a counter — is what keeps the id stable between
/// the collection pass and a render pass that skips false branches. `label` is
/// the `test` expression, exactly what the reference's `XmlConditionView` shows.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConditionView {
    pub id: String,
    pub label: String,
    pub enabled: bool,
    pub kind: ConditionKind,
    /// The `<choose>` this branch belongs to (its own path), empty for `<if>`.
    /// The page can then say whose branches exclude each other.
    pub group: String,
}

/// The default truth of a `test` expression before anything is evaluated, the
/// reference's `defaultTruth`: a null check starts off, everything else starts
/// on. The preview's whole point is showing the statement's shape, so the
/// branches that add clauses are on until the reader says otherwise.
fn default_truth(test: &str) -> bool {
    !test.contains("== null")
}

/// Collects every condition switch of `node`, in document order (C07).
///
/// Defaults follow the reference: each `<if>` / `<when>` starts on unless its
/// test is a null check, and a `<choose>` with more than one branch on keeps
/// the first branch that carries a `#{}` parameter (otherwise the first) —
/// mutually exclusive branches must not all render at once.
pub fn collect_conditions(node: &SqlNode) -> Vec<ConditionView> {
    collect_conditions_with(node, &BTreeMap::new())
}

/// [`collect_conditions`] with the page's switches applied over the defaults.
pub fn collect_conditions_with(
    node: &SqlNode,
    switched: &BTreeMap<String, bool>,
) -> Vec<ConditionView> {
    let mut collector = Collector::default();
    collector.walk(node, "");
    collector.settle();
    for view in &mut collector.views {
        if let Some(enabled) = switched.get(&view.id) {
            view.enabled = *enabled;
        }
    }
    collector.views
}

#[derive(Default)]
struct Collector {
    views: Vec<ConditionView>,
    /// Per `<choose>`: `(view index, #{} count)` for each `<when>`, in branch
    /// order. Only groups with more than one branch are recorded.
    groups: Vec<Vec<(usize, usize)>>,
}

impl Collector {
    fn walk(&mut self, node: &SqlNode, path: &str) {
        match node {
            SqlNode::Mixed(children) => {
                for (index, child) in children.iter().enumerate() {
                    self.walk(child, &child_path(path, &index.to_string()));
                }
            }
            SqlNode::If { test, contents } => {
                self.push(path, test, ConditionKind::If, "");
                self.walk(contents, &child_path(path, "c"));
            }
            SqlNode::Choose { whens, otherwise } => {
                let group_id = path.to_string();
                let group = if whens.len() > 1 {
                    self.groups.push(Vec::new());
                    Some(self.groups.len() - 1)
                } else {
                    None
                };
                for (index, (test, contents)) in whens.iter().enumerate() {
                    let branch = child_path(path, &format!("w{index}"));
                    let view = self.push(&branch, test, ConditionKind::When, &group_id);
                    if let Some(group) = group {
                        self.groups[group].push((view, count_parameters(contents)));
                    }
                    self.walk(contents, &child_path(&branch, "c"));
                }
                if let Some(default) = otherwise {
                    self.walk(default, &child_path(path, "o"));
                }
            }
            SqlNode::Trim(trim) => self.walk(&trim.contents, &child_path(path, "c")),
            SqlNode::Foreach(foreach) => self.walk(&foreach.contents, &child_path(path, "c")),
            SqlNode::StaticText(_)
            | SqlNode::Text(_)
            | SqlNode::Bind { .. }
            | SqlNode::SelectKey { .. } => {}
        }
    }

    fn push(&mut self, path: &str, test: &str, kind: ConditionKind, group: &str) -> usize {
        self.views.push(ConditionView {
            id: path.to_string(),
            label: test.to_string(),
            enabled: default_truth(test),
            kind,
            group: group.to_string(),
        });
        self.views.len() - 1
    }

    /// Keeps one default branch per `<choose>`: the first that carries a
    /// `#{}` parameter, else the first. Switches the page sends are applied on
    /// top, so this only decides where the page starts.
    fn settle(&mut self) {
        for members in &self.groups {
            let on: Vec<usize> = members
                .iter()
                .map(|(index, _)| *index)
                .filter(|index| self.views[*index].enabled)
                .collect();
            if on.len() < 2 {
                continue;
            }
            let keep = members
                .iter()
                .find(|(index, count)| self.views[*index].enabled && *count > 0)
                .map(|(index, _)| *index)
                .unwrap_or(on[0]);
            for index in on {
                if index != keep {
                    self.views[index].enabled = false;
                }
            }
        }
    }
}

/// How many `#{}` placeholders a node subtree carries (used to pick a
/// `<choose>` default branch).
///
/// A `#{…}` does not make a text node dynamic (only `${…}` does), so the token
/// can sit in a `StaticText` node as well; both are scanned.
fn count_parameters(node: &SqlNode) -> usize {
    fn count_placeholders(text: &str) -> usize {
        let mut count = 0;
        let _ = parse_tokens(text, "#{", "}", &mut |_| {
            count += 1;
            String::new()
        });
        count
    }
    match node {
        SqlNode::Mixed(children) => children.iter().map(count_parameters).sum(),
        SqlNode::Text(text) | SqlNode::StaticText(text) => count_placeholders(text),
        SqlNode::If { contents, .. } => count_parameters(contents),
        SqlNode::Trim(trim) => count_parameters(&trim.contents),
        SqlNode::Foreach(foreach) => count_parameters(&foreach.contents),
        SqlNode::Choose { whens, otherwise } => {
            whens
                .iter()
                .map(|(_, contents)| count_parameters(contents))
                .sum::<usize>()
                + otherwise.as_deref().map(count_parameters).unwrap_or(0)
        }
        SqlNode::Bind { .. } | SqlNode::SelectKey { .. } => 0,
    }
}

/// Resolves `a.b`, `a[0].b`, `a['k']` against the binding map.
/// Missing links resolve to `null` (Map semantics), never to an error.
pub fn resolve_path(bindings: &BTreeMap<String, Value>, path: &str) -> Value {
    let path = path.trim();
    if path.is_empty() {
        return Value::Null;
    }
    let mut root_end = path.len();
    for (i, c) in path.char_indices() {
        if c == '.' || c == '[' {
            root_end = i;
            break;
        }
    }
    let root = &path[..root_end];
    let mut current = bindings.get(root).cloned().unwrap_or(Value::Null);
    let mut pos = root_end;
    while pos < path.len() {
        let rest = &path[pos..];
        if let Some(after_dot) = rest.strip_prefix('.') {
            let end = after_dot.find(['.', '[']).unwrap_or(after_dot.len());
            let name = &after_dot[..end];
            current = match &current {
                Value::Object(map) => map.get(name).cloned().unwrap_or(Value::Null),
                Value::Null => Value::Null,
                _ => Value::Null,
            };
            pos += 1 + end;
        } else if let Some(after_open) = rest.strip_prefix('[') {
            let Some(close) = after_open.find(']') else {
                return Value::Null;
            };
            let key = after_open[..close].trim();
            let key = key.trim_matches('\'').trim_matches('"');
            current = match &current {
                Value::Object(map) => map.get(key).cloned().unwrap_or(Value::Null),
                Value::Array(items) => match key.parse::<usize>() {
                    Ok(i) => items.get(i).cloned().unwrap_or(Value::Null),
                    Err(_) => Value::Null,
                },
                _ => Value::Null,
            };
            pos += 1 + close + 1;
        } else {
            break;
        }
    }
    current
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::xml::script::{SqlNode, build};
    use crate::core::xml::xmltree::parse_document;
    use serde_json::json;
    use std::collections::BTreeMap;

    fn render(body: &str, params: Value) -> (String, Vec<Value>, RenderCtx) {
        render_in("select", body, params)
    }

    /// The same, with the statement element named by the caller: some rules
    /// depend on it (`<selectKey>` is legal only under `<insert>` / `<update>`,
    /// C-57).
    fn render_in(tag: &str, body: &str, params: Value) -> (String, Vec<Value>, RenderCtx) {
        let text = format!("<{tag} id=\"s\">{body}</{tag}>");
        let node = build(&parse_document(&text).unwrap()).unwrap();
        let mut ctx = RenderCtx::new(&params);
        let raw = render_tree(&node, &mut ctx);
        let (sql, values) = parse_parameters(&raw, &ctx.bindings);
        (sql, values, ctx)
    }

    #[test]
    fn plain_statement_keeps_parameter_order() {
        let (sql, values, _) = render(
            "SELECT * FROM t WHERE a = #{a} AND b = #{b}",
            json!({"a": 1, "b": "x"}),
        );
        assert_eq!(sql, "SELECT * FROM t WHERE a = ? AND b = ?");
        assert_eq!(values, vec![json!(1), json!("x")]);
    }

    #[test]
    fn if_expands_only_when_true() {
        let (sql, _, _) = render(
            "<if test=\"id != null\">WHERE id = #{id}</if>",
            json!({"id": 1}),
        );
        assert_eq!(sql, "WHERE id = ?");
        let (sql, _, _) = render("<if test=\"id != null\">WHERE id = #{id}</if>", json!({}));
        assert_eq!(sql, "");
    }

    #[test]
    fn where_strips_the_leading_and_with_mysql_like_spacing() {
        // The reference removes `AND` (trimmed length 3) and keeps the space
        // that followed it, so `WHERE` + one space + remainder has two spaces.
        let (sql, _, _) = render("<where> AND id = #{id} </where>", json!({"id": 1}));
        assert_eq!(sql, "WHERE  id = ?");
    }

    #[test]
    fn where_with_or_and_lowercase() {
        let (sql, _, _) = render("<where>or a = 1</where>", json!({}));
        assert_eq!(sql, "WHERE  a = 1");
    }

    #[test]
    fn where_empty_body_emits_nothing() {
        let (sql, _, _) = render("<where>  </where>", json!({}));
        assert_eq!(sql, "");
    }

    #[test]
    fn set_strips_trailing_comma() {
        let (sql, _, _) = render("<set>a = #{a}, b = #{b},</set>", json!({"a": 1, "b": 2}));
        assert_eq!(sql, "SET a = ?, b = ?");
    }

    #[test]
    fn set_empty_body_emits_nothing() {
        let (sql, _, _) = render("<set> </set>", json!({}));
        assert_eq!(sql, "");
    }

    #[test]
    fn custom_trim_prefix_and_suffix_overrides() {
        // `B x,` with prefixOverrides `A |B ` removes `B` (trimmed length 1),
        // leaving " x," and then drops the trailing comma.
        let (sql, _, _) = render(
            "<trim prefix=\"PREFIX\" prefixOverrides=\"A |B \" suffix=\"END\" suffixOverrides=\",\">B x,</trim>",
            json!({}),
        );
        assert_eq!(sql, "PREFIX  x END");
    }

    #[test]
    fn foreach_basic_expansion_and_frch_rewrite() {
        let (sql, values, _) = render(
            "<foreach collection=\"list\" item=\"x\" open=\"(\" separator=\",\" close=\")\">#{x}</foreach>",
            json!({"list": ["a", "b"]}),
        );
        assert_eq!(sql, "( ? , ? )");
        assert_eq!(values, vec![json!("a"), json!("b")]);
    }

    #[test]
    fn foreach_nested_property_and_name_prefix_guard() {
        let (_, values, _) = render(
            "<foreach collection=\"list\" item=\"x\" open=\"(\" separator=\",\" close=\")\">#{x.id}</foreach>",
            json!({"list": [{"id": 1}]}),
        );
        assert_eq!(values, vec![json!(1)]);
        let (sql, _, ctx) = render(
            "<foreach collection=\"list\" item=\"x\" open=\"(\" separator=\",\" close=\")\">#{xname}</foreach>",
            json!({"list": ["a"]}),
        );
        assert_eq!(sql, "( ? )");
        // `xname` was not rewritten: no binding exists, so the value is null.
        assert_eq!(ctx.bindings.get("xname"), None);
    }

    #[test]
    fn foreach_index_binding() {
        let (sql, values, _) = render(
            "<foreach collection=\"list\" item=\"x\" index=\"i\" separator=\",\">#{i}:#{x}</foreach>",
            json!({"list": ["a", "b"]}),
        );
        assert_eq!(sql, "?:? , ?:?");
        assert_eq!(values, vec![json!(0), json!("a"), json!(1), json!("b")]);
    }

    #[test]
    fn foreach_map_iterates_entries() {
        let (_, values, _) = render(
            "<foreach collection=\"m\" item=\"v\" index=\"k\" separator=\",\">#{k}=#{v}</foreach>",
            json!({"m": {"a": 1, "b": 2}}),
        );
        assert_eq!(values, vec![json!("a"), json!(1), json!("b"), json!(2)]);
    }

    #[test]
    fn foreach_empty_or_null_collection_emits_nothing() {
        // M-2: an empty collection still contributes no `open`/`close`, but the
        // render is no longer reported as `exact` — the statement lost its `IN`
        // list and the note names the collection.
        let (sql, _, ctx) = render(
            "<foreach collection=\"list\" open=\"(\" close=\")\">#{x}</foreach>",
            json!({"list": []}),
        );
        assert_eq!(sql, "");
        assert!(ctx.partial);
        assert_eq!(ctx.notes[0].message_key, KEY_FOREACH_EMPTY);
        assert_eq!(ctx.notes[0].detail, "list");
        let (sql, _, ctx) = render(
            "<foreach collection=\"list\" open=\"(\" close=\")\" item=\"x\">#{x}</foreach>",
            json!({}),
        );
        assert_eq!(sql, "");
        assert!(ctx.partial);
        assert_eq!(ctx.notes[0].message_key, KEY_FOREACH_NULL);
    }

    #[test]
    fn foreach_separator_is_lazy_when_first_item_renders_nothing() {
        // Only the second item passes the condition, so no separator is
        // emitted (the reference's `first` flag stays true until content).
        let (sql, values, _) = render(
            "<foreach collection=\"list\" item=\"x\" separator=\"or\" open=\"(\" close=\")\">\
             <if test=\"x &gt; 1\">#{x}</if></foreach>",
            json!({"list": [1, 2]}),
        );
        assert_eq!(sql, "( ? )");
        assert_eq!(values, vec![json!(2)]);
    }

    #[test]
    fn choose_picks_first_matching_branch_or_otherwise() {
        let body = "<choose><when test=\"a == 1\">A</when><when test=\"a == 2\">B</when><otherwise>C</otherwise></choose>";
        assert_eq!(render(body, json!({"a": 1})).0, "A");
        assert_eq!(render(body, json!({"a": 2})).0, "B");
        assert_eq!(render(body, json!({"a": 3})).0, "C");
    }

    #[test]
    fn bind_is_visible_to_later_tests_and_parameters() {
        let (sql, values, _) = render(
            "<bind name=\"pattern\" value=\"name\"/><if test=\"pattern != null\">#{pattern}</if>",
            json!({"name": "Ada"}),
        );
        assert_eq!(sql, "?");
        assert_eq!(values, vec![json!("Ada")]);
    }

    #[test]
    fn dollar_substitution_is_verbatim_and_null_is_empty() {
        let (sql, _, ctx) = render("SELECT ${col} FROM ${absent}", json!({"col": "id"}));
        assert_eq!(sql, "SELECT id FROM");
        assert_eq!(ctx.dollar_substitutions, 2);
        assert!(!ctx.partial);
    }

    #[test]
    fn escaped_dollar_is_left_alone() {
        let (sql, _, _) = render("SELECT \\${col} FROM t", json!({"col": "id"}));
        assert_eq!(sql, "SELECT \\${col} FROM t");
    }

    #[test]
    fn ew_segment_is_spliced_verbatim() {
        let (sql, _, ctx) = render(
            "SELECT * FROM t ${ew.customSqlSegment}",
            json!({"ew": {"customSqlSegment": "WHERE (status = 'A')"}}),
        );
        assert_eq!(sql, "SELECT * FROM t WHERE (status = 'A')");
        assert!(!ctx.partial);
    }

    #[test]
    fn missing_ew_segment_marks_partial_and_emits_nothing() {
        let (sql, _, ctx) = render("SELECT * FROM t ${ew.customSqlSegment}", json!({}));
        assert_eq!(sql, "SELECT * FROM t");
        assert!(ctx.partial);
        assert_eq!(ctx.notes[0].message_key, KEY_EW_MISSING);
    }

    #[test]
    fn an_unevaluable_test_expands_as_true_and_marks_partial() {
        // Decision 1: `test` is fail-open. The statement still renders, the
        // render is `partial`, and the note carries the expression.
        let (sql, _, ctx) = render(
            "<if test=\"@java.lang.Math@max(1,2) &gt; 0\">WHERE 1 = 1</if>",
            json!({}),
        );
        assert_eq!(sql, "WHERE 1 = 1");
        assert!(ctx.unresolved.is_none(), "test must not fail the statement");
        assert!(ctx.partial);
        assert_eq!(ctx.notes[0].message_key, KEY_OGNL_TEST_FAILED);
        assert!(
            ctx.notes[0].detail.contains("@java.lang.Math@max"),
            "{}",
            ctx.notes[0].detail
        );
    }

    #[test]
    fn an_unevaluable_test_inside_choose_expands_the_branch() {
        let (sql, _, ctx) = render(
            "<choose><when test=\"@c.X@V == 1\">A</when><otherwise>B</otherwise></choose>",
            json!({}),
        );
        assert_eq!(sql, "A");
        assert!(ctx.partial);
        assert_eq!(ctx.notes[0].message_key, KEY_OGNL_TEST_FAILED);
    }

    #[test]
    fn an_unevaluable_dollar_expression_stays_fail_closed() {
        // `${}` rewrites the SQL text itself, so a guess would produce SQL
        // nobody wrote: still `unresolved`, still no SQL.
        let (sql, _, ctx) = render("SELECT ${name.trim()} FROM t", json!({"name": "Ada"}));
        assert_eq!(
            sql, "SELECT  FROM t",
            "the token is emptied, the rest is not"
        );
        let (key, _) = ctx.unresolved.expect("must be unresolved");
        assert_eq!(key, ognl::KEY_UNSUPPORTED);
        assert!(
            !ctx.partial,
            "the fail-closed path does not degrade to partial"
        );
    }

    // C-55: a failing `<bind>` binds null and the statement goes on ---------

    #[test]
    fn a_failing_bind_binds_null_and_the_statement_still_renders() {
        // Used to be `unresolved` with no SQL: one unresolvable variable threw
        // away the whole statement. The reference (`VarDeclSqlNode`) binds
        // `null` and continues, and so does this (C-55).
        let (sql, values, ctx) = render(
            "<bind name=\"p\" value=\"@c.X@V\"/>SELECT * FROM t WHERE id = #{id} AND p = #{p}",
            json!({"id": 7}),
        );
        assert_eq!(sql, "SELECT * FROM t WHERE id = ? AND p = ?");
        assert_eq!(values, vec![json!(7), Value::Null]);
        assert!(
            ctx.unresolved.is_none(),
            "the statement must not be refused"
        );
        assert!(ctx.partial);
        assert_eq!(ctx.notes[0].message_key, KEY_BIND_FAILED);
        assert_eq!(
            ctx.notes[0].detail,
            "p = @c.X@V: static references (@Class@field / @Class@method) are not supported"
        );
    }

    #[test]
    fn a_failing_bind_variable_is_null_for_every_later_use() {
        // What the bound `null` does downstream is the determined value of
        // null, not a guess: a null check is false, `#{}` binds null, `${}` is
        // the empty string.
        let (sql, values, ctx) = render(
            "<bind name=\"p\" value=\"name.trim()}\"/>\
             SELECT * FROM t\
             <if test=\"p != null\">WHERE p = #{p}</if>\
             <if test=\"p == null\">WHERE 1 = 1</if>\
             ORDER BY ${p}id",
            json!({"name": "Ada"}),
        );
        assert_eq!(sql, "SELECT * FROM t WHERE 1 = 1 ORDER BY id");
        assert_eq!(values, Vec::<Value>::new());
        assert!(ctx.partial);
        assert!(
            ctx.notes
                .iter()
                .any(|note| note.message_key == KEY_BIND_FAILED)
        );
    }

    #[test]
    fn the_bind_failure_note_carries_the_parse_reason() {
        // Both a parse failure and an evaluation failure take the same path,
        // and the note says which — the reader can tell "typo" from "divide by
        // zero".
        let (_, _, ctx) = render("<bind name=\"p\" value=\"1 / 0\"/>SELECT #{p}", json!({}));
        assert!(ctx.unresolved.is_none());
        assert!(ctx.notes.iter().any(|note| {
            note.message_key == KEY_BIND_FAILED && note.detail.contains("division by zero")
        }));
    }

    #[test]
    fn a_failing_bind_inside_a_false_branch_is_never_evaluated() {
        // The bind is only reached when its branch renders; a false `<if>`
        // around it leaves the render `exact`.
        let (sql, _, ctx) = render(
            "<if test=\"id != null\"><bind name=\"p\" value=\"name.trim()\"/>AND p = #{p}</if>SELECT 1",
            json!({}),
        );
        assert_eq!(sql, "SELECT 1");
        assert!(!ctx.partial, "{:?}", ctx.notes);
    }

    #[test]
    fn a_dollar_whose_own_expression_fails_is_still_refused_after_the_bind_change() {
        // The door C-55 did not open: a `${…}` that cannot be evaluated still
        // refuses the statement, whether or not a bind came before it.
        let (_, _, ctx) = render(
            "<bind name=\"p\" value=\"1\"/>SELECT ${name.trim()} FROM t",
            json!({"name": "Ada"}),
        );
        let (key, _) = ctx.unresolved.expect("${} keeps fail-closed");
        assert_eq!(key, ognl::KEY_UNSUPPORTED);
    }

    #[test]
    fn a_bind_past_the_depth_limit_is_a_bind_failure_too() {
        // The depth refusal arrives as an `Err` like any other, so it takes the
        // same door: bound null, `partial`, no crash.
        let (sql, values, ctx) = render(
            &format!(
                "<bind name=\"p\" value=\"{}1\"/>SELECT x #{{p}}",
                "-".repeat(100_000)
            ),
            json!({}),
        );
        assert_eq!(sql, "SELECT x ?");
        assert_eq!(values, vec![Value::Null]);
        assert!(ctx.unresolved.is_none());
        assert!(ctx.partial);
        assert_eq!(ctx.notes[0].message_key, KEY_BIND_FAILED);
    }

    // C-56: the `||expr||` wrapper -----------------------------------------

    #[test]
    fn a_double_bar_wrapped_bind_is_parsed_and_flagged() {
        // The historical spelling: real OGNL starts on an operator with no
        // left operand and fails. The reference strips the wrapper and parses
        // the inside; the note says the running application will not.
        let (sql, values, ctx) = render(
            "<bind name=\"p\" value=\"||'%' + name + '%'||\"/>SELECT * FROM t WHERE name LIKE #{p}",
            json!({"name": "Ada"}),
        );
        assert_eq!(sql, "SELECT * FROM t WHERE name LIKE ?");
        assert_eq!(values, vec![json!("%Ada%")]);
        assert!(ctx.unresolved.is_none());
        assert!(ctx.partial);
        assert!(
            ctx.notes
                .iter()
                .any(|note| note.message_key == KEY_BIND_OR_BAR_WRAP),
            "{:?}",
            ctx.notes
        );
        assert!(
            !ctx.notes
                .iter()
                .any(|note| note.message_key == KEY_BIND_FAILED)
        );
    }

    #[test]
    fn a_double_bar_wrapped_test_and_dollar_are_parsed_and_flagged() {
        let (sql, _, ctx) = render(
            "<if test=\"||name != null||\">WHERE a = 1</if>",
            json!({"name": "Ada"}),
        );
        assert_eq!(sql, "WHERE a = 1");
        assert!(ctx.partial);
        assert!(
            ctx.notes
                .iter()
                .any(|note| note.message_key == KEY_BIND_OR_BAR_WRAP)
        );

        let (sql, _, ctx) = render("SELECT * FROM t ORDER BY ${||col||}", json!({"col": "id"}));
        assert_eq!(sql, "SELECT * FROM t ORDER BY id");
        assert!(ctx.partial);
        assert!(
            ctx.notes
                .iter()
                .any(|note| note.message_key == KEY_BIND_OR_BAR_WRAP),
            "{:?}",
            ctx.notes
        );
    }

    // N-1: an expression past the OGNL nesting limit -----------------------

    /// The input N-1 names: one `<if>` whose `test` carries 100 000 `!`. A
    /// single element, so [`MAX_NEST_DEPTH`] never sees it; only the
    /// expression guard can.
    fn over_deep_test(count: usize) -> String {
        format!("<if test=\"{}a\">AND 1 = 1</if>", "!".repeat(count))
    }

    #[test]
    fn an_over_deep_test_takes_the_fail_open_path() {
        // The same door every unevaluable `test` takes (decision 1): the
        // branch expands, the render is `partial`, the note carries the
        // expression. It must not be `unresolved` — the SQL is all there —
        // and above all it must not overflow the stack.
        let (sql, _, ctx) = render(
            &format!("SELECT 1{}", over_deep_test(100_000)),
            json!({"a": true}),
        );
        assert_eq!(sql, "SELECT 1 AND 1 = 1");
        assert!(ctx.unresolved.is_none(), "test stays fail-open");
        assert!(ctx.partial);
        assert_eq!(ctx.notes[0].message_key, KEY_OGNL_TEST_FAILED);
        assert!(
            ctx.notes[0].detail.starts_with(&"!".repeat(40)),
            "the note carries the expression: {}",
            &ctx.notes[0].detail[..80.min(ctx.notes[0].detail.len())]
        );
    }

    #[test]
    fn an_over_deep_dollar_stays_fail_closed() {
        // `${…}` rewrites the SQL text, so a refused expression there is still
        // `unresolved`, never a guess. (An over-deep `<bind>` takes the C-55
        // door instead — bound null, `partial` — see
        // `a_bind_past_the_depth_limit_is_a_bind_failure_too`.)
        let (_, _, ctx) = render(
            &format!(
                "SELECT ${{{}0{}}} FROM t",
                "(".repeat(100_000),
                ")".repeat(100_000)
            ),
            json!({}),
        );
        let (key, _) = ctx.unresolved.expect("${} keeps fail-closed");
        assert_eq!(key, ognl::KEY_TOO_DEEP);
    }

    #[test]
    fn a_test_at_the_expression_limit_is_still_evaluated() {
        // 64 `!` is legal; an even number negates twice, so with `a` set the
        // branch renders and the render stays `exact` — the limit does not
        // degrade anything inside it.
        let (sql, _, ctx) = render(
            &format!("SELECT 1{}", over_deep_test(ognl::MAX_EXPR_DEPTH)),
            json!({"a": true}),
        );
        assert_eq!(sql, "SELECT 1 AND 1 = 1");
        assert!(!ctx.partial, "{:?}", ctx.notes);
        assert!(ctx.unresolved.is_none());
    }

    // E-03: nesting guard --------------------------------------------------

    /// `count` `<if>`s, one inside the next, around `SELECT 1`.
    fn nested_ifs(count: usize) -> String {
        let mut body = String::new();
        for _ in 0..count {
            body.push_str("<if test=\"a != null\">");
        }
        body.push_str("SELECT 1");
        for _ in 0..count {
            body.push_str("</if>");
        }
        body
    }

    #[test]
    fn nesting_at_the_limit_still_renders() {
        let body = nested_ifs(MAX_NEST_DEPTH);
        let node = tree(&body);
        assert_eq!(nest_depth(&node), MAX_NEST_DEPTH);
        let mut ctx = RenderCtx::new(&json!({"a": 1}));
        let sql = render_tree(&node, &mut ctx);
        assert_eq!(sql, "SELECT 1");
        assert!(ctx.unresolved.is_none());
        assert!(!ctx.partial);
    }

    #[test]
    fn nesting_one_past_the_limit_is_unresolved_without_recursing() {
        let body = nested_ifs(MAX_NEST_DEPTH + 1);
        let node = tree(&body);
        assert_eq!(nest_depth(&node), MAX_NEST_DEPTH + 1);
        let mut ctx = RenderCtx::new(&json!({"a": 1}));
        let sql = render_tree(&node, &mut ctx);
        assert_eq!(sql, "");
        let (key, detail) = ctx.unresolved.expect("must be unresolved");
        assert_eq!(key, KEY_TOO_DEEP);
        assert!(detail.contains(&MAX_NEST_DEPTH.to_string()), "{detail}");
    }

    #[test]
    fn the_whole_render_refuses_a_tree_past_the_limit() {
        // The entry point a caller with arbitrary XML reaches (MCP
        // `sqlv_render_sql`, the paste box): the guard has to fire before the
        // condition collection pass recurses.
        let xml = format!(
            "<mapper namespace=\"n\"><select id=\"s\">{}</select></mapper>",
            nested_ifs(MAX_NEST_DEPTH + 1)
        );
        let out = crate::core::xml::render_statement(&xml, "s", &json!({"a": 1}));
        assert_eq!(out.confidence, crate::core::xml::Confidence::Unresolved);
        assert_eq!(out.sql, "");
        assert!(out.message_keys.iter().any(|k| k == KEY_TOO_DEEP));
    }

    // C-08: `<selectKey>` ---------------------------------------------------

    #[test]
    fn select_key_is_skipped_with_a_note() {
        // Inside `<insert>` — the position the mapper DTD allows — the only
        // thing to say is that the element is not part of this SQL.
        let (sql, values, ctx) = render_in(
            "insert",
            "<selectKey order=\"BEFORE\" keyProperty=\"id\" resultType=\"long\">SELECT seq.nextval FROM dual</selectKey>\
             INSERT INTO t (name) VALUES (#{name})",
            json!({"name": "Ada"}),
        );
        assert_eq!(sql, "INSERT INTO t (name) VALUES (?)");
        assert_eq!(values, vec![json!("Ada")]);
        assert!(ctx.unresolved.is_none(), "must stay renderable");
        assert!(ctx.partial);
        assert_eq!(ctx.notes[0].message_key, KEY_SELECT_KEY_SKIPPED);
    }

    #[test]
    fn a_select_key_outside_insert_or_update_is_reported_as_illegal() {
        // C-57: the DTD admits `<selectKey>` only directly under `<insert>` /
        // `<update>`. Anywhere else the file fails to load at runtime, which is
        // a bigger thing to tell the reader than "left out".
        for tag in ["select", "delete"] {
            let (sql, _, ctx) = render_in(
                tag,
                "<selectKey keyProperty=\"id\">SELECT seq.nextval FROM dual</selectKey>SELECT 1",
                json!({}),
            );
            assert_eq!(sql, "SELECT 1", "{tag}");
            assert!(ctx.partial, "{tag}");
            assert_eq!(
                ctx.notes[0].message_key,
                KEY_SELECT_KEY_ILLEGAL_POSITION,
                "{tag}: {:?}",
                ctx.notes
            );
            assert_eq!(ctx.notes[0].detail, format!("<{tag}>"));
        }
        // Nested inside another dynamic tag it is illegal too — the DTD gives
        // `<if>` no `selectKey` either.
        let (_, _, ctx) = render_in(
            "insert",
            "<if test=\"id != null\"><selectKey keyProperty=\"id\">SELECT 1</selectKey></if>INSERT INTO t (id) VALUES (1)",
            json!({"id": 1}),
        );
        assert_eq!(ctx.notes[0].message_key, KEY_SELECT_KEY_ILLEGAL_POSITION);
        assert_eq!(ctx.notes[0].detail, "<if>");
    }

    #[test]
    fn interior_whitespace_of_a_text_node_is_preserved() {
        let (sql, _, _) = render("SELECT a,b\nFROM t", json!({}));
        assert_eq!(sql, "SELECT a,b\nFROM t");
    }

    #[test]
    fn cdata_and_entities_reach_the_sql() {
        // CDATA is literal text (its `<` must not be parsed as markup), while
        // `&lt;` in plain text is decoded to `<`.
        let (sql, _, _) = render("<![CDATA[a < b]]> AND x &lt; 3", json!({}));
        assert_eq!(sql, "a < b  AND x < 3");
    }

    // C07: condition views and the switches the preview page sets ----------

    fn tree(body: &str) -> SqlNode {
        let text = format!("<select id=\"s\">{body}</select>");
        build(&parse_document(&text).unwrap()).unwrap()
    }

    /// Renders `body` with the page's switches, keyed by the `test` label.
    fn render_switched(body: &str, params: Value, switches: &[(&str, bool)]) -> String {
        let node = tree(body);
        let views = collect_conditions(&node);
        let mut map: BTreeMap<String, bool> = views
            .iter()
            .map(|view| (view.id.clone(), view.enabled))
            .collect();
        for (label, value) in switches {
            let view = views
                .iter()
                .find(|view| view.label == *label)
                .unwrap_or_else(|| panic!("no condition labelled {label}"));
            map.insert(view.id.clone(), *value);
        }
        let mut ctx = RenderCtx::new(&params);
        ctx.conditions = map;
        let raw = render_tree(&node, &mut ctx);
        parse_parameters(&raw, &ctx.bindings).0
    }

    #[test]
    fn conditions_are_numbered_by_position_and_labelled_by_test() {
        let node = tree(
            "WHERE 1=1 <if test=\"a != null\">AND a=1</if><choose><when test=\"b != null\">AND b=1</when><when test=\"c != null\">AND c=1</when><otherwise>AND d=1</otherwise></choose>",
        );
        let views = collect_conditions(&node);
        assert_eq!(views.len(), 3);
        assert_eq!(views[0].label, "a != null");
        assert_eq!(views[0].kind, ConditionKind::If);
        assert_eq!(views[0].group, "");
        // The path scheme: `<select>` is a Mixed, so its children are numbered
        // by index; the `<choose>` branches are `wN` under the choose's path.
        assert_eq!(views[0].id, "1");
        assert_eq!(views[1].id, "2.w0");
        assert_eq!(views[2].id, "2.w1");
        assert_eq!(views[1].kind, ConditionKind::When);
        assert_eq!(views[1].group, "2");
        assert_eq!(views[2].group, "2");
        // Ids are unique, which the reference's test-expression ids are not.
        let ids: std::collections::BTreeSet<&str> =
            views.iter().map(|view| view.id.as_str()).collect();
        assert_eq!(ids.len(), views.len());
    }

    #[test]
    fn a_null_check_starts_off_and_everything_else_starts_on() {
        let node = tree(
            "<if test=\"id != null\">A</if><if test=\"nickname == null\">B</if><if test=\"name\">C</if>",
        );
        let views = collect_conditions(&node);
        assert!(views[0].enabled);
        assert!(!views[1].enabled, "the reference's defaultTruth");
        assert!(views[2].enabled);
    }

    #[test]
    fn a_choose_keeps_one_default_branch_and_prefers_the_one_with_parameters() {
        let node = tree(
            "<choose><when test=\"kind != null\">AND kind = 1</when><when test=\"value != null\">AND value = #{value}</when><otherwise>AND 1 = 1</otherwise></choose>",
        );
        let views = collect_conditions(&node);
        assert_eq!(views.len(), 2, "an `<otherwise>` is not a condition");
        assert!(!views[0].enabled, "the branch without parameters loses");
        assert!(views[1].enabled);
    }

    #[test]
    fn a_switch_decides_its_branch_whatever_the_expression_says() {
        let body = "<if test=\"id != null\">WHERE id = #{id}</if>";
        // With an empty parameter map the expression is false, but the default
        // truth (the statement's shape) has the branch on.
        assert_eq!(render_switched(body, json!({}), &[]), "WHERE id = ?");
        // The page turns it off, and the branch disappears even though the
        // parameters would now satisfy it.
        assert_eq!(
            render_switched(body, json!({"id": 1}), &[("id != null", false)]),
            ""
        );
        // And a null check can be turned on against its expression.
        let body = "<if test=\"nickname == null\">WHERE nickname IS NULL</if>";
        assert_eq!(render_switched(body, json!({}), &[]), "");
        assert_eq!(
            render_switched(body, json!({}), &[("nickname == null", true)]),
            "WHERE nickname IS NULL"
        );
    }

    #[test]
    fn a_false_branch_does_not_desynchronise_the_ids_of_its_siblings() {
        // The render pass skips a false branch's contents, but the collection
        // pass walks them: a counter would drift, a path cannot. The sibling's
        // switch must keep matching its own node.
        let body = "<if test=\"a != null\"><if test=\"b != null\">A</if></if><if test=\"c != null\">C</if>";
        let node = tree(body);
        let views = collect_conditions(&node);
        let c = views
            .iter()
            .find(|view| view.label == "c != null")
            .expect("the sibling condition");
        let mut map: BTreeMap<String, bool> =
            views.iter().map(|v| (v.id.clone(), v.enabled)).collect();
        map.insert(c.id.clone(), false);
        let mut ctx = RenderCtx::new(&json!({}));
        ctx.conditions = map;
        assert_eq!(render_tree(&node, &mut ctx), "A");
    }

    // Blank-line cleanup (T-D305 §1) ---------------------------------------

    #[test]
    fn blank_lines_left_by_unexpanded_branches_are_dropped() {
        // MBG puts every element on its own line, so a branch that renders
        // nothing leaves its indentation behind: the render used to keep
        // `\n     \n` between `FROM user` and `order by id`.
        let body = "\n    SELECT * FROM user\n    <where>\n      <if test=\"id != null\">\n        AND id = #{id}\n      </if>\n      <if test=\"name != null\">\n        AND name = #{name}\n      </if>\n    </where>\n    order by id\n  ";
        let (sql, _, _) = render(body, json!({}));
        assert_eq!(sql, "SELECT * FROM user\n    order by id");
        assert!(!sql.lines().any(|line| line.trim().is_empty()));
    }

    #[test]
    fn an_empty_foreach_leaves_no_blank_line() {
        let body = "\n    SELECT * FROM t WHERE 1 = 1\n    <if test=\"ids != null\">\n      AND id IN\n      <foreach collection=\"ids\" item=\"id\" open=\"(\" separator=\",\" close=\")\">\n        #{id}\n      </foreach>\n    </if>\n    order by id\n  ";
        let (sql, _, ctx) = render(body, json!({"ids": []}));
        assert!(
            ctx.partial,
            "an empty collection drops the IN list, so the render is partial (M-2)"
        );
        assert_eq!(ctx.notes[0].message_key, KEY_FOREACH_EMPTY);
        let lines: Vec<&str> = sql.lines().collect();
        assert_eq!(lines.len(), 3, "no blank line survives: {sql:?}");
        assert_eq!(lines[1].trim(), "AND id IN");
        assert_eq!(lines[2], "    order by id");
    }

    #[test]
    fn a_blank_line_inside_a_multiline_string_literal_survives() {
        // The empty line between the two newlines sits inside `'…'`; dropping
        // it would change the bound value.
        let (sql, _, _) = render("SELECT 'a\n\nb' AS s\n\nFROM t", json!({}));
        assert_eq!(sql, "SELECT 'a\n\nb' AS s\nFROM t");
    }

    #[test]
    fn blank_lines_inside_comments_survive_while_outer_ones_go() {
        let (sql, _, _) = render("SELECT 1 /* first\n\nsecond */\n\nFROM t", json!({}));
        assert_eq!(sql, "SELECT 1 /* first\n\nsecond */\nFROM t");
        // A `--` block keeps its lines verbatim; only the blank line after it
        // is dropped.
        let (sql, _, _) = render("-- reason: unsupported\nSELECT 1\n\nFROM t", json!({}));
        assert_eq!(sql, "-- reason: unsupported\nSELECT 1\nFROM t");
    }

    #[test]
    fn parameter_metas_follow_the_sql_order_and_keep_their_declared_types() {
        let node = tree("WHERE a = #{a} AND b = #{b,jdbcType=VARCHAR,javaType=java.lang.String}");
        let mut ctx = RenderCtx::new(&json!({"a": 1, "b": "x"}));
        let raw = render_tree(&node, &mut ctx);
        let (sql, values, metas) = parse_parameters_meta(&raw, &ctx.bindings);
        assert_eq!(sql, "WHERE a = ? AND b = ?");
        assert_eq!(values, vec![json!(1), json!("x")]);
        assert_eq!(metas.len(), 2);
        assert_eq!(metas[0].name, "a");
        assert_eq!(metas[0].jdbc_type, None);
        assert_eq!(metas[1].name, "b");
        assert_eq!(metas[1].jdbc_type.as_deref(), Some("VARCHAR"));
        assert_eq!(metas[1].java_type.as_deref(), Some("java.lang.String"));
    }

    // C-41: the Wrapper argument's binding name ------------------------------

    #[test]
    fn every_spelling_of_the_wrapper_constant_binds_as_ew() {
        // The three ways a mapper names the Wrapper argument all reach the
        // same binding, so `${ew.customSqlSegment}` finds the fragment.
        for param in [
            "Constants.WRAPPER",
            "com.baomidou.mybatisplus.core.toolkit.Constants.WRAPPER",
            "\"ew\"",
            "ew",
            " WRAPPER ",
        ] {
            assert_eq!(
                wrapper_binding_name(param),
                Some(WRAPPER_BINDING),
                "param {param:?}"
            );
        }
        // Anything else is a name of its own: `@Param("ew2")` must not be
        // silently rewritten into the Wrapper's binding.
        for param in ["ew2", "wrapper", "Constants.OTHER", "\"\"", "myEw"] {
            assert_eq!(wrapper_binding_name(param), None, "param {param:?}");
        }
    }

    #[test]
    fn the_wrapper_fragment_reaches_the_sql_through_the_binding_name() {
        // End to end: the caller normalises the `@Param` value, injects the
        // fragment under that name, and the placeholder resolves.
        let name = wrapper_binding_name("Constants.WRAPPER").expect("a Wrapper argument");
        let params = json!({ name: { "customSqlSegment": "WHERE (age > 3)" } });
        let (sql, _, ctx) = render("SELECT * FROM t ${ew.customSqlSegment}", params);
        assert_eq!(sql, "SELECT * FROM t WHERE (age > 3)");
        assert!(!ctx.partial, "{:?}", ctx.notes);
    }
}
