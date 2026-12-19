//! Which source a piece of text is, and the one function each source renders
//! through.
//!
//! Three statement sources live outside mapper XML: statement annotations
//! (`@Select("…")`), iBatis 2 `<sqlMap>` documents, and MyBatis-Plus wrapper
//! chains. Each already had a renderer and tests but no caller; this module is
//! the single place that answers "which of them is this text, and which
//! statement of it" so the `preview-sql` command and the `sqlv_render_sql` MCP
//! tool cannot drift apart.
//!
//! It stays pure: no `host::`, no project access. The command finds the entity
//! class and the file; this module only reads what it is handed.
//!
//! # Not guessing
//!
//! Every "which one" question has a defined answer or none:
//! - an annotated method is chosen by name, by the caret's method span, or
//!   because the file has exactly one — never "the first of several";
//! - a wrapper's entity comes from the generic argument in the source, never
//!   from the variable name;
//! - a wrapper render whose field→column projection was derived (no
//!   `@TableField`) is downgraded to `partial`, because the project's
//!   `mapUnderscoreToCamelCase` setting is not visible from text.

use serde_json::Value;

use super::wrapper::{self, EntityColumns, WrapperOutput};
use crate::core::annotation::AnnotatedStatement;
use crate::core::dialect::Dialect;
use crate::core::ibatis;
use crate::core::xml::{Confidence, Note, RenderOutput, xmltree};

/// The wrapper classes whose generic argument names the entity.
const WRAPPER_TOKENS: [&str; 7] = [
    "LambdaUpdateWrapper",
    "LambdaQueryWrapper",
    "MPJLambdaQueryWrapper",
    "MPJLambdaWrapper",
    "MPJQueryWrapper",
    "UpdateWrapper",
    "QueryWrapper",
];

/// The factory whose call names the entity in `Wrappers.<User>lambdaQuery()`.
const WRAPPERS_FACTORY: &str = "Wrappers";

/// `Wrappers.` as a literal: `looks_like_wrapper` runs per statement, so it
/// must not `format!` on every call (T-D305 §3).
const WRAPPERS_FACTORY_DOT: &str = "Wrappers.";

/// The constructor forms as literals, for the same reason.
const WRAPPER_NEW_TOKENS: [&str; 7] = [
    "new LambdaUpdateWrapper",
    "new LambdaQueryWrapper",
    "new MPJLambdaQueryWrapper",
    "new MPJLambdaWrapper",
    "new MPJQueryWrapper",
    "new UpdateWrapper",
    "new QueryWrapper",
];

/// The service-layer chain entries (A-32): MyBatis-Plus's `IService.lambdaQuery()`
/// / `lambdaUpdate()` return a chain wrapper, so a whole statement is written
/// with no wrapper class in it at all — `service.lambdaQuery().eq(User::getId,
/// 1).list()`. The leading `.` is part of the token so a *declaration*
/// (`LambdaQueryChainWrapper<User> lambdaQuery() {`) and a static import cannot
/// match; [`service_chain_start`] adds the receiver guard on top.
const SERVICE_CHAIN_TOKENS: [&str; 2] = [".lambdaQuery(", ".lambdaUpdate("];

/// The wrapper's entity class could not be found, so there is no column mapping.
pub const KEY_ENTITY_UNKNOWN: &str = "wrapper.entity.not_found";
/// Some field→column mappings (or the table) came from MyBatis-Plus defaults.
pub const KEY_COLUMN_DERIVED: &str = "wrapper.column.derived";
/// One free-text note from the wrapper renderer.
pub const KEY_WRAPPER_NOTE: &str = "wrapper.render.note";
/// A condition / group / SET prefix is a runtime expression, so the fragment
/// renders as if it held.
pub const KEY_WRAPPER_CONDITION_RUNTIME: &str = "wrapper.condition_runtime";
/// An update wrapper with no condition has nothing to render.
pub const KEY_EMPTY_FRAGMENT: &str = "wrapper.empty_fragment";
/// The text is a Java wrapper fragment, not a statement, and the render had no
/// project index to resolve the entity with — so no SQL, and the reader is told
/// where the chain *can* be rendered.
pub const KEY_FRAGMENT_INPUT: &str = "wrapper.fragment_input";

/// True when `key` explains a render that *did* happen instead of naming a
/// reason it could not.
///
/// The two are different claims and the preview shows them apart. A note says
/// "this is as final as the text allows" (a runtime condition rendered as if it
/// held, a free-text sentence from the wrapper renderer, a column name derived
/// from the field name); a reason says a piece was not rendered at all. The
/// preview filed both under its "why it could not be rendered" heading, so a
/// successful wrapper render — correct SQL, a runtime condition honestly
/// flagged, a projected column — looked like a failure.
///
/// [`KEY_COLUMN_DERIVED`] is a note: the SQL *is* fully rendered, only the
/// field→column projection leaned on MyBatis-Plus defaults (the render is
/// `partial`, not unresolved). A key that names a piece the renderer truly
/// could not produce — `wrapper.table_unknown`, `wrapper.unknown_field`, the
/// intercept keys, … — stays a reason.
pub fn is_explanation(key: &str) -> bool {
    key == KEY_WRAPPER_NOTE || key == KEY_WRAPPER_CONDITION_RUNTIME || key == KEY_COLUMN_DERIVED
}

/// A statement annotation is there, but its value is not a string literal
/// (`@Select(SQL_PROVIDER)`, `@Update(A_CONSTANT)`), so there is no SQL text to
/// render.
///
/// Narrow on purpose: it names a fault in a method that *uses* annotations.
/// A Java text with no statement annotation at all — the ordinary MyBatis-Plus
/// service — reports [`KEY_NO_SQL`] instead, even though `annotation_pick` is
/// what reaches both.
pub const KEY_ANNOTATION_NOT_FOUND: &str = "annotation.not_found";
/// No source at all: this Java text carries neither a wrapper chain nor a
/// statement annotation, so there is nothing to render.
pub const KEY_NO_SQL: &str = "preview.no_sql";
/// The named method carries no statement annotation.
pub const KEY_ANNOTATION_METHOD_NOT_FOUND: &str = "annotation.method.not_found";
/// Several statements and no method (or caret) to pick one with.
pub const KEY_ANNOTATION_METHOD_REQUIRED: &str = "annotation.method.required";
/// Overloads of the named method each carry a statement.
pub const KEY_ANNOTATION_METHOD_AMBIGUOUS: &str = "annotation.method.ambiguous";

/// A `<sqlMap>` with several statements and no `#id` to pick one.
pub const KEY_IBATIS_STATEMENT_REQUIRED: &str = "ibatis.statement.required";

// ---------------------------------------------------------------------------
// Source detection
// ---------------------------------------------------------------------------

/// True when `text` is a wrapper chain rather than plain SQL.
///
/// The class name alone is not enough: `import …QueryWrapper;` and a Javadoc
/// mention both contain it. A chain needs a construction (`new …Wrapper`,
/// `Wrappers.`) or at least one `.method(…)` call. A service-layer chain
/// (`service.lambdaQuery().eq(…)`, A-32) names no wrapper class at all, so its
/// call is the token.
pub fn looks_like_wrapper(text: &str) -> bool {
    // One sufficient gate first: every token below carries the class suffix, so
    // a text without it cannot be a chain (T-D305 §3 — the gutter calls this on
    // every statement of every document).
    let service = service_chain_start(text).is_some();
    if !text.contains("Wrapper") && !service {
        return false;
    }
    let has_token = WRAPPER_TOKENS.iter().any(|token| text.contains(token))
        || text.contains(WRAPPERS_FACTORY_DOT)
        || service;
    if !has_token {
        return false;
    }
    text.contains(WRAPPERS_FACTORY_DOT)
        || WRAPPER_NEW_TOKENS.iter().any(|token| text.contains(token))
        || has_call(text)
}

/// True when `text` is a Java wrapper fragment rather than a statement.
///
/// Two independent Java-only facts, either one sufficient:
///
/// 1. [`looks_like_wrapper`]: a MyBatis-Plus wrapper class *together with* a
///    construction (`new …Wrapper`, `Wrappers.`) or at least one `.method(…)`
///    call. The class name on its own is not enough, and that is what keeps a
///    statement out: `select QueryWrapper from t` names a column, and
///    `import …QueryWrapper;` is an import, so neither is a fragment.
/// 2. A bean accessor method reference (`User::getAge`, `user::isActive`). Java
///    has no other use for `::`; SQL's `::` is a cast whose right side is a
///    *type* name (`'1'::int`, `x::text`), never `get…` / `is…` + a capital.
///
/// Neither signal is a shape heuristic — "contains `(`" would swallow
/// `WHERE id IN (1, 2)`, "contains `::`" would swallow `SELECT '1'::int`; both
/// of those are statements and stay statements here.
///
/// Deliberately *not* caught: a chain written on a bare variable with no class
/// token and no accessor reference (`wrapper.eq("age", 30)`). Such a text names
/// no entity class either, so the wrapper analyser could only report that it
/// found nothing; it is recorded as a residual in the plan doc instead of being
/// guessed at here.
pub fn looks_like_java_fragment(text: &str) -> bool {
    looks_like_wrapper(text) || has_bean_accessor_reference(text)
}

/// True when `text` carries a Java bean accessor method reference.
fn has_bean_accessor_reference(text: &str) -> bool {
    let mut from = 0usize;
    while let Some(found) = text[from..].find("::") {
        let after = from + found + 2;
        from = after;
        // `User :: getAge` is legal Java, so the whitespace is not part of the
        // signal.
        let rest = text[after..].trim_start();
        for prefix in ["get", "is"] {
            if let Some(name) = rest.strip_prefix(prefix)
                && name.chars().next().is_some_and(|ch| ch.is_uppercase())
            {
                return true;
            }
        }
    }
    false
}

/// True when the document's root element is `<sqlMap>` (iBatis 2.x).
pub fn looks_like_ibatis(xml: &str) -> bool {
    match xmltree::parse_document(xml) {
        Ok(root) => root.name == "sqlMap",
        // An unparseable document still counts when it opens a `<sqlMap`, so the
        // iBatis parser reports its own, more specific failure.
        Err(_) => xml.contains("<sqlMap"),
    }
}

/// The entity class named by a wrapper construction, if the source says it.
///
/// `new LambdaQueryWrapper<User>()` → `User`; `Wrappers.<User>lambdaQuery()` →
/// `User`; `Wrappers.lambdaQuery(User.class)` → `User`; a diamond
/// (`new LambdaQueryWrapper<>()`) with no other mention → `None`.
pub fn wrapper_entity_class(text: &str) -> Option<String> {
    for token in WRAPPER_TOKENS
        .iter()
        .chain(std::iter::once(&WRAPPERS_FACTORY))
    {
        let mut from = 0usize;
        while let Some(found) = text[from..].find(token) {
            let after = from + found + token.len();
            from = after;
            if let Some(entity) = generic_argument(&text[after..]) {
                return Some(entity);
            }
        }
    }
    class_literal(text).or_else(|| accessor_class(text))
}

/// The class a bean accessor method reference names (`User::getName` → `User`).
///
/// A service-layer chain (A-32) writes no wrapper class at all — `service
/// .lambdaQuery().eq(User::getId, 1)` — so the lambda's receiver is the only
/// place the entity is named. Only a *type* counts: the receiver must start
/// uppercase, which is what keeps a variable's own reference (`wrapper::…`,
/// `this::…`) out.
fn accessor_class(text: &str) -> Option<String> {
    let mut from = 0usize;
    while let Some(found) = text[from..].find("::") {
        let at = from + found;
        from = at + 2;
        let receiver: String = text[..at]
            .chars()
            .rev()
            .take_while(|ch| ch.is_alphanumeric() || *ch == '_' || *ch == '$')
            .collect::<Vec<char>>()
            .into_iter()
            .rev()
            .collect();
        let first = receiver.chars().next();
        if first.is_some_and(|ch| ch.is_uppercase()) && !WRAPPER_TOKENS.contains(&receiver.as_str())
        {
            return Some(receiver);
        }
    }
    None
}

/// The `User` in `User.class`, when it is not one of the wrapper classes.
fn class_literal(text: &str) -> Option<String> {
    let mut from = 0usize;
    while let Some(found) = text[from..].find(".class") {
        let end = from + found;
        from = end + ".class".len();
        let ident: String = text[..end]
            .chars()
            .rev()
            .take_while(|ch| ch.is_alphanumeric() || *ch == '_' || *ch == '$')
            .collect::<Vec<char>>()
            .into_iter()
            .rev()
            .collect();
        if ident.is_empty()
            || !ident
                .chars()
                .next()
                .is_some_and(|first| first.is_uppercase())
        {
            continue;
        }
        if WRAPPER_TOKENS.contains(&ident.as_str()) {
            continue;
        }
        return Some(super::entity::simple_name(&ident));
    }
    None
}

/// Reads `<Type>` (or `.<Type>`) at the start of `text`, skipping whitespace.
fn generic_argument(text: &str) -> Option<String> {
    let bytes = text.as_bytes();
    let mut index = 0usize;
    while index < bytes.len() && (bytes[index].is_ascii_whitespace() || bytes[index] == b'.') {
        index += 1;
    }
    if index >= bytes.len() || bytes[index] != b'<' {
        return None;
    }
    let mut depth = 0i32;
    let mut end = index;
    while end < bytes.len() {
        match bytes[end] {
            b'<' => depth += 1,
            b'>' => {
                depth -= 1;
                if depth == 0 {
                    break;
                }
            }
            _ => {}
        }
        end += 1;
    }
    if end >= bytes.len() {
        return None;
    }
    let inner = &text[index + 1..end];
    // Nested generics: the outer type is what names the entity.
    let outer = inner.split('<').next().unwrap_or(inner).trim();
    if !is_type_token(outer) {
        return None;
    }
    Some(super::entity::simple_name(outer))
}

/// A bare or qualified Java type name (`User`, `com.example.User`).
fn is_type_token(text: &str) -> bool {
    !text.is_empty()
        && text.split('.').all(|segment| {
            let mut chars = segment.chars();
            match chars.next() {
                Some(first) if first.is_alphabetic() || first == '_' || first == '$' => {}
                _ => return false,
            }
            chars.all(|ch| ch.is_alphanumeric() || ch == '_' || ch == '$')
        })
}

/// Where a service-layer chain begins (byte offset inside `text`), or `None`.
///
/// A-32: `service.lambdaQuery().eq(User::getId, 1).list()` is how MyBatis-Plus
/// is written at the service layer, and it names no wrapper class — the chain
/// factory is the call. The receiver guard is what keeps the token honest:
/// `lambdaQuery()` is also what a chain-wrapper *declaration* in an interface
/// is called (`LambdaQueryChainWrapper<User> lambdaQuery();`), and a static
/// import writes it with no receiver at all. So a `.` must be preceded by an
/// identifier (`service`, `this`, `baseMapper`) before the token.
///
/// The offset returned is the *receiver's* start, not the token's, so the chain
/// text (`service.lambdaQuery()…`) is what the composer wrote and names its own
/// receiver — the wrapper renderer's no-op factory arm reads `.lambdaQuery(…)`
/// off it.
fn service_chain_start(text: &str) -> Option<usize> {
    SERVICE_CHAIN_TOKENS
        .iter()
        .filter_map(|token| text.find(token))
        .filter_map(|dot| receiver_start(text, dot))
        .min()
}

/// Start of the receiver the `.` at `dot` is called on, or `None` when there is
/// none (`dot == 0`, or only whitespace/an operator before it).
fn receiver_start(text: &str, dot: usize) -> Option<usize> {
    let head = text[..dot].trim_end();
    let start = head
        .char_indices()
        .rev()
        .take_while(|(_, ch)| ch.is_alphanumeric() || *ch == '_' || *ch == '$' || *ch == '.')
        .last()
        .map(|(at, _)| at)?;
    // A receiver is an identifier or a dotted path to one — a `.` left dangling
    // at the front (`..lambdaQuery()`) is not one.
    if head[start..].starts_with('.') {
        return None;
    }
    Some(start)
}

/// A `.method(…)` call anywhere in the text (string literals skipped).
fn has_call(text: &str) -> bool {
    let bytes = text.as_bytes();
    let mut index = 0usize;
    while index < bytes.len() {
        match bytes[index] {
            b'"' => index = skip_quoted(bytes, index, b'"'),
            b'\'' => index = skip_quoted(bytes, index, b'\''),
            b'.' => {
                let mut cursor = index + 1;
                while cursor < bytes.len() && bytes[cursor].is_ascii_whitespace() {
                    cursor += 1;
                }
                let start = cursor;
                while cursor < bytes.len()
                    && (bytes[cursor].is_ascii_alphanumeric()
                        || bytes[cursor] == b'_'
                        || bytes[cursor] == b'$')
                {
                    cursor += 1;
                }
                if cursor > start {
                    let mut probe = cursor;
                    while probe < bytes.len() && bytes[probe].is_ascii_whitespace() {
                        probe += 1;
                    }
                    if probe < bytes.len() && bytes[probe] == b'(' {
                        return true;
                    }
                }
                index = cursor.max(index + 1);
            }
            _ => index += 1,
        }
    }
    false
}

// ---------------------------------------------------------------------------
// Wrapper
// ---------------------------------------------------------------------------

/// Every entity class the chain names with `.class`, in first-appearance
/// order: the join targets and `selectAll(X.class)` tables an MPJ chain
/// references. The command layer resolves each one into a projection; the
/// renderer then maps a lambda column by the entity its receiver names.
///
/// A `.class` inside a string or comment does not count — the scan skips both,
/// the way `wrapper_chain_at` reads statements.
pub fn wrapper_join_classes(java: &str) -> Vec<String> {
    let bytes = java.as_bytes();
    let mut out: Vec<String> = Vec::new();
    let mut index = 0usize;
    while index < bytes.len() {
        match bytes[index] {
            b'"' | b'\'' => index = skip_quoted(bytes, index, bytes[index]),
            b'/' if bytes.get(index + 1) == Some(&b'/') => {
                while index < bytes.len() && bytes[index] != b'\n' {
                    index += 1;
                }
            }
            b'/' if bytes.get(index + 1) == Some(&b'*') => {
                index += 2;
                while index + 1 < bytes.len() && !(bytes[index] == b'*' && bytes[index + 1] == b'/')
                {
                    index += 1;
                }
                index = (index + 2).min(bytes.len());
            }
            _ => {
                // An identifier run followed by `.class`.
                if (bytes[index].is_ascii_alphabetic() || bytes[index] == b'_')
                    && (index == 0
                        || !(bytes[index - 1].is_ascii_alphanumeric()
                            || bytes[index - 1] == b'_'
                            || bytes[index - 1] == b'$'))
                {
                    let mut end = index;
                    while end < bytes.len()
                        && (bytes[end].is_ascii_alphanumeric()
                            || bytes[end] == b'_'
                            || bytes[end] == b'$')
                    {
                        end += 1;
                    }
                    if java[end..].starts_with(".class") {
                        let class = &java[index..end];
                        if !out.iter().any(|known| known == class) {
                            out.push(class.to_string());
                        }
                    }
                    index = end;
                    continue;
                }
                index += 1;
            }
        }
    }
    out
}

/// The wrapper chain that contains `caret` in a Java document.
///
/// The IntelliJ edition answers this with PSI (`WrapperLocator` walks the tree
/// from the caret). There is no PSI here, so the same question is answered over
/// the text: the *statement* around the caret, narrowed to the wrapper
/// construction it may wrap (`return …`, `mapper.selectList(…)`, an
/// assignment), and — when the statement only continues a variable — that
/// variable's declaration plus the statements before it that keep chaining.
///
/// Passing the whole document instead (what this replaces) made the renderer
/// collect every `.method(…)` call in the file: the preview showed a statement
/// no one wrote. A caret that is not in a chain yields `None`, which the caller
/// turns into "no source at the caret" rather than a guess.
pub fn wrapper_chain_at(java: &str, caret: usize) -> Option<String> {
    let statements = statements(java);
    let index = statements
        .iter()
        .position(|(start, end)| *start <= caret && caret <= *end)?;
    let statement = &java[statements[index].0..statements[index].1];

    // Where the chain starts: this statement when it is itself a root, else the
    // declaration of the variable this statement keeps calling on.
    let (root, declared) = if as_chain(statement).is_some() {
        (index, declared_name(statement))
    } else {
        let receiver = receiver_ident(statement)?;
        let assignment = format!("{receiver} =");
        let declaration = (0..index).rev().find(|&earlier| {
            let text = &java[statements[earlier].0..statements[earlier].1];
            text.contains(&assignment) && as_chain(text).is_some()
        })?;
        (declaration, Some(receiver))
    };

    let mut chain = as_chain(&java[statements[root].0..statements[root].1])?;
    let mut consumer: Option<String> = None;
    // A declaration's chain is what the statements after it keep adding to, and
    // that set does not depend on which of the icons the reader clicked: both
    // have to reach the same SQL. Stop at the first statement that no longer
    // calls on the declared variable — that is the consuming call
    // (`mapper.selectList(wrapper)`), not part of the chain.
    if let Some(receiver) = declared {
        let call_prefix = format!("{receiver}.");
        for (piece_start, piece_end) in statements.iter().skip(root + 1) {
            let piece = java[*piece_start..*piece_end].trim();
            if !piece.starts_with(&call_prefix) {
                // The consuming call (`mapper.selectList(buildQuery(w))`): its
                // arguments may hand the wrapper to a helper (C-44).
                consumer = Some(piece.to_string());
                break;
            }
            chain.push('\n');
            chain.push_str(piece);
        }
    }
    if looks_like_wrapper(&chain) {
        // C-44: the chain may hand the wrapper to a helper method (or the call
        // that consumes it may); that helper's own `w.…` statements are part of
        // the same SQL.
        let mut expanded = expand_helper_chains(java, &chain);
        if let Some(consumer) = consumer {
            expanded.push_str(&helper_conditions(java, &consumer));
        }
        Some(expanded)
    } else {
        None
    }
}

/// The variable a declaration statement binds (`LambdaQueryWrapper<User> w = …`
/// → `w`), when it declares one.
fn declared_name(statement: &str) -> Option<String> {
    let assignment = statement.find('=')?;
    let head = statement[..assignment].trim_end();
    let name: String = head
        .chars()
        .rev()
        .take_while(|ch| ch.is_alphanumeric() || *ch == '_' || *ch == '$')
        .collect::<Vec<char>>()
        .into_iter()
        .rev()
        .collect();
    // A chain root with no `=` (an inline `mapper.selectList(new …)`) binds
    // nothing, and a name-less head is not a declaration.
    (!name.is_empty()).then_some(name)
}

/// The wrapper chain for a whole document: the one at `caret`, else the
/// document's only chain.
///
/// A command that names a file has no caret, and the reader still means the
/// file's single chain. Several chains mean the text alone does not say which
/// one — `None` here, and the annotation model explains there is no
/// `@Select`/`#{…}` statement, instead of pasting the whole file as a chain.
pub fn wrapper_chain_near(java: &str, caret: Option<usize>) -> Option<String> {
    if let Some(chain) = caret.and_then(|caret| wrapper_chain_at(java, caret)) {
        return Some(chain);
    }
    let mut chains: Vec<String> = statements(java)
        .into_iter()
        .filter_map(|(start, end)| as_chain(&java[start..end]))
        .map(|chain| expand_helper_chains(java, &chain))
        .filter(|chain| looks_like_wrapper(chain))
        .collect();
    if chains.len() == 1 {
        chains.pop()
    } else {
        None
    }
}

// ---------------------------------------------------------------------------
// Helper methods that take the wrapper (C-44)
// ---------------------------------------------------------------------------

/// How many helper methods one chain may pull in. A helper that calls a helper
/// that calls a helper stops here; a cycle (`a` calls `b`, `b` calls `a`) stops
/// at the visited-method gate before this even matters.
const MAX_HELPER_DEPTH: usize = 5;

/// A chain's text plus the conditions its helper methods add to the wrapper.
///
/// `mapper.selectList(buildQuery(w))` is the one shape a statement split cannot
/// see: the conditions live in the body of `buildQuery`, not at the call site.
/// So every `helper(arg)` call in the chain whose single argument is a bare
/// identifier — and whose helper declares that identifier as a wrapper
/// parameter in **this same file** — is expanded to the `arg.…` statements of
/// that helper's body, then appended in call order.
///
/// The gates, in order: same file, wrapper-typed parameter with that exact
/// name, method not already expanded (the visited gate, which is what makes a
/// cycle terminate), at most [`MAX_HELPER_DEPTH`] rounds. Text the plugin cannot
/// tie to a wrapper parameter is left exactly as written — an expansion that
/// guesses is worse than no expansion.
pub fn expand_helper_chains(java: &str, chain: &str) -> String {
    let added = helper_conditions(java, chain);
    if added.is_empty() {
        chain.to_string()
    } else {
        format!("{chain}{added}")
    }
}

/// The `w.…` statements the helper methods named in `text` add to a chain.
fn helper_conditions(java: &str, text: &str) -> String {
    let mut out = text.to_string();
    let mut added_all = String::new();
    let mut visited: Vec<String> = Vec::new();
    for _ in 0..MAX_HELPER_DEPTH {
        let mut added = String::new();
        let mut expanded: Vec<String> = Vec::new();
        for (method, arg) in helper_calls(&out) {
            if visited.contains(&method) || expanded.contains(&method) {
                continue;
            }
            let Some((body, param)) = helper_body(java, &method) else {
                continue;
            };
            // The helper's body calls on its **own** parameter name, which need
            // not be the variable the call site passes (`buildQuery(w)` against
            // `void buildQuery(LambdaQueryWrapper<User> wrapper)`).
            let _ = &arg;
            let call_prefix = format!("{param}.");
            let mut piece = String::new();
            for (start, end) in statements(body) {
                let statement = body[start..end].trim();
                if !statement.starts_with(&call_prefix) {
                    // The first statement that is not a call on the parameter
                    // ends the helper's contribution; anything after it (a
                    // second wrapper, a return) belongs to the helper's own
                    // logic, not to this chain.
                    if !piece.is_empty() {
                        break;
                    }
                    continue;
                }
                piece.push('\n');
                piece.push_str(statement);
            }
            if !piece.is_empty() {
                added.push_str(&piece);
                expanded.push(method);
            }
        }
        if added.is_empty() {
            break;
        }
        out.push_str(&added);
        added_all.push_str(&added);
        visited.extend(expanded);
    }
    added_all
}

/// True when only whitespace sits between `start` and the closest statement
/// boundary: the start of the text, `;`, `{` or `}`.
fn is_statement_start(bytes: &[u8], start: usize) -> bool {
    let mut index = start;
    while index > 0 {
        let byte = bytes[index - 1];
        if byte.is_ascii_whitespace() {
            index -= 1;
            continue;
        }
        return matches!(byte, b';' | b'{' | b'}');
    }
    true
}

/// Every `method(arg)` in `text` whose single argument is a bare identifier.
fn helper_calls(text: &str) -> Vec<(String, String)> {
    let bytes = text.as_bytes();
    let mut out = Vec::new();
    let mut index = 0usize;
    while index < bytes.len() {
        let byte = bytes[index];
        if byte.is_ascii_alphanumeric() || byte == b'_' || byte == b'$' {
            let start = index;
            while index < bytes.len()
                && (bytes[index].is_ascii_alphanumeric()
                    || bytes[index] == b'_'
                    || bytes[index] == b'$')
            {
                index += 1;
            }
            // A method call, not a name: `.method(` or a statement-level
            // `method(arg)` — the character before it is neither a member dot
            // chain nor part of a longer expression, which keeps a constructor
            // (`new Query()`) and a declaration (`void f(x)`) out.
            // A call, not a declaration: it is written on a receiver (`.m(`), as
            // an argument (`f(m(w))`, `m(w)` in a list) or at a statement start.
            let callable = bytes.get(index) == Some(&b'(')
                && (start > 0 && matches!(bytes[start - 1], b'.' | b'(' | b',' | b'=')
                    || is_statement_start(bytes, start));
            if callable {
                if let Some(close) = skip_group(bytes, index, b'(', b')') {
                    let arg = text[index + 1..close - 1].trim();
                    if !arg.is_empty()
                        && arg
                            .chars()
                            .all(|ch| ch.is_alphanumeric() || ch == '_' || ch == '$')
                    {
                        out.push((text[start..index].to_string(), arg.to_string()));
                        index = close;
                        continue;
                    }
                    // Not a bare identifier: the call may still hand the wrapper
                    // to a helper inside its own arguments
                    // (`mapper.selectList(buildQuery(w))`), so keep scanning.
                }
            }
            continue;
        }
        index += 1;
    }
    out
}

/// The body of `method` in `java` and the name of its one wrapper-typed
/// parameter.
///
/// Two wrapper parameters (`void f(Wrapper<A> a, Wrapper<B> b)`) mean the call
/// alone does not say which one the chain reached, so nothing is expanded.
fn helper_body<'a>(java: &'a str, method: &str) -> Option<(&'a str, String)> {
    let bytes = java.as_bytes();
    let needle = format!("{method}(");
    let mut from = 0usize;
    while let Some(relative) = java[from..].find(&needle) {
        let name_start = from + relative;
        let open = name_start + method.len();
        from = open + 1;
        let previous = name_start.checked_sub(1).map(|at| bytes[at]);
        if previous.is_some_and(|byte| {
            byte.is_ascii_alphanumeric() || byte == b'_' || byte == b'$' || byte == b'.'
        }) {
            continue;
        }
        let Some(param_close) = skip_group(bytes, open, b'(', b')') else {
            continue;
        };
        let params = &java[open + 1..param_close - 1];
        let wrapper_params = wrapper_typed_params(params);
        if wrapper_params.len() != 1 {
            continue;
        }
        // The declaration either opens a body or ends in `;` (an interface
        // method, where there is nothing to expand).
        let rest = &java[param_close..];
        let at = rest.find(['{', ';'])?;
        if rest.as_bytes()[at] != b'{' {
            continue;
        }
        let body_start = param_close + at;
        let body_end = skip_group(bytes, body_start, b'{', b'}')?;
        return Some((
            &java[body_start + 1..body_end - 1],
            wrapper_params[0].clone(),
        ));
    }
    None
}

/// The parameter names of a declaration whose declared type names a wrapper.
fn wrapper_typed_params(params: &str) -> Vec<String> {
    let mut out = Vec::new();
    for piece in params.split(',') {
        let piece = piece.trim();
        let name: String = piece
            .chars()
            .rev()
            .take_while(|ch| ch.is_alphanumeric() || *ch == '_' || *ch == '$')
            .collect::<Vec<char>>()
            .into_iter()
            .rev()
            .collect();
        if name.is_empty() {
            continue;
        }
        let type_name = piece[..piece.len() - name.len()].trim();
        if type_name.contains("Wrapper") {
            out.push(name);
        }
    }
    out
}

// ---------------------------------------------------------------------------
// The method around the caret
// ---------------------------------------------------------------------------

/// Heads that are not a method declaration however much they look like one: an
/// anonymous class (`new Thread() {`) and a statement that opens a body inside
/// another expression (`return new Foo() {`). A record's header reaches the
/// name scan as the record's name, which is why it is listed too.
const NOT_A_METHOD_HEAD: [&str; 3] = ["new", "return", "record"];

/// Names the declaration scan reports for a block that merely has parentheses.
/// `if (cond) {` yields the name `if` and `synchronized (lock) {` yields
/// `synchronized`, while a `synchronized void f() {` yields `f` — so the name
/// is only decisive when it is one of these.
const BLOCK_HEAD_NAMES: [&str; 6] = ["if", "for", "while", "switch", "catch", "synchronized"];

/// Whether a statement (the text between two `;` / `{` / `}` delimiters) opens
/// a method body.
///
/// The name comes from [`crate::core::annotation::method_head_at`] — the same
/// scan that gives the annotated statements their `method_start` — so the two
/// lanes cannot disagree about what a method head is. What that scan cannot see
/// is the difference between a declaration and a block that merely has
/// parentheses, so those heads are filtered by name here.
fn is_method_head(head: &str) -> bool {
    let head = head.trim_start();
    let first = head
        .split(|ch: char| ch.is_whitespace() || ch == '(')
        .next()
        .unwrap_or_default();
    if NOT_A_METHOD_HEAD.contains(&first) {
        return false;
    }
    match crate::core::annotation::method_head_at(head, 0) {
        Some((name, _)) => !BLOCK_HEAD_NAMES.contains(&name.as_str()),
        None => false,
    }
}

/// The first non-trivia byte at or after `from`: whitespace, line comments and
/// block comments (Javadoc included) are skipped.
///
/// A statement range starts right after the previous delimiter, so it carries
/// the comment block that documents the declaration it introduces. Skipping it
/// is what keeps a Javadoc's own `(…)` and `{…}` out of the span calculation.
fn skip_trivia(text: &str, from: usize) -> usize {
    let bytes = text.as_bytes();
    let mut index = from;
    while index < bytes.len() {
        match bytes[index] {
            byte if byte.is_ascii_whitespace() => index += 1,
            b'/' if bytes.get(index + 1) == Some(&b'/') => {
                while index < bytes.len() && bytes[index] != b'\n' {
                    index += 1;
                }
            }
            b'/' if bytes.get(index + 1) == Some(&b'*') => index = skip_block_comment(bytes, index),
            _ => break,
        }
    }
    index
}

/// The span of the method whose declaration or body holds `caret`, or `None`
/// when the caret is outside every method body.
///
/// The span ends at [`span_end`] — the same end the annotated statements use —
/// so "the caret is inside this method" means one thing whether the method
/// carries a `@Select` or builds a wrapper chain. It starts at the first
/// character of the declaration's own line, because the reader puts the caret
/// on the indentation of a signature as often as on its name; a caret in the
/// Javadoc above the method is *not* inside it.
///
/// Nested blocks are not methods: `if` / `for` / lambda heads are filtered out,
/// so a caret inside one still reports the method around it.
pub fn method_span_at(java: &str, caret: usize) -> Option<(usize, usize)> {
    let bytes = java.as_bytes();
    let mut innermost: Option<(usize, usize)> = None;
    for (start, end) in statements(java) {
        // The statement ranges stop short of their delimiter: a `{` right after
        // one is what opens the body that follows it.
        if bytes.get(end) != Some(&b'{') {
            continue;
        }
        let head_start = skip_trivia(java, start);
        if head_start >= end || !is_method_head(&java[head_start..end]) {
            continue;
        }
        let span_end = span_end(java, Some(head_start), head_start);
        let span_start = java[..head_start]
            .rfind('\n')
            .map_or(0, |newline| newline + 1)
            .max(start);
        if caret >= span_start && caret < span_end {
            // Statement starts increase, so the last span that holds the caret
            // is the innermost one.
            innermost = Some((span_start, span_end));
        }
    }
    innermost
}

/// The wrapper chain of the method that holds `caret`.
///
/// This is the route for a caret that is *in* a method but not on its chain:
/// the signature line, the `return this.list(wrapper);` that consumes it. The
/// chain is the one the method's own gutter icon renders — the method's single
/// chain root, resolved by [`wrapper_chain_at`] at that root's offset — so the
/// two routes cannot disagree about the statement.
///
/// A method with no chain, or with several (the text does not say which one is
/// *the* statement), yields `None`: the caller then answers with the annotation
/// model, which is the truth for a method that carries no SQL at all.
pub fn method_chain_at(java: &str, caret: usize) -> Option<String> {
    let (start, end) = method_span_at(java, caret)?;
    let mut roots = wrapper_chain_starts(java)
        .into_iter()
        .filter(|root| *root >= start && *root < end);
    let root = roots.next()?;
    if roots.next().is_some() {
        return None;
    }
    wrapper_chain_at(java, root)
}

/// The wrapper constructions and factories a statement may hold. Longest-first
/// inside a family so `new LambdaQueryWrapper` is not cut down to a prefix.
const CHAIN_TOKENS: [&str; 11] = [
    "new LambdaUpdateWrapper",
    "new LambdaQueryWrapper",
    "new MPJLambdaQueryWrapper",
    "new MPJLambdaWrapper",
    "new MPJQueryWrapper",
    "new UpdateWrapper",
    "new QueryWrapper",
    "ChainWrappers.",
    "JoinWrappers.",
    "MPJWrappers.",
    "Wrappers.",
];

/// The declared generic forms: a variable declaration writes the entity in the
/// *type* (`LambdaQueryWrapper<User> wrapper = new LambdaQueryWrapper<>()`), and
/// the constructor is often a diamond. Starting the chain at the constructor
/// would drop the only mention of the entity class, so the type counts as an
/// entry point too.
const TYPE_TOKENS: [&str; 7] = [
    "LambdaUpdateWrapper<",
    "LambdaQueryWrapper<",
    "MPJLambdaQueryWrapper<",
    "MPJLambdaWrapper<",
    "MPJQueryWrapper<",
    "UpdateWrapper<",
    "QueryWrapper<",
];

/// Where a statement's wrapper chain begins (byte offset inside `statement`),
/// or `None` when the statement is not a chain root.
///
/// Three anchors are recognised (A-32): a wrapper class token (`new
/// LambdaQueryWrapper<User>()`, `Wrappers.<User>lambdaQuery()`), a declared
/// generic type (`LambdaQueryWrapper<User> q = …`), and the service-layer
/// call (`service.lambdaQuery()`). A wrapper-less empty-wrapper call
/// (`mapper.delete(null)`, `service.remove(null)`, `update(entity, null)`)
/// names no chain at all — there is no condition, so there is no SQL beyond
/// the method's own skeleton — and stays out on purpose.
fn chain_token_at(statement: &str) -> Option<usize> {
    // Every token below carries the class suffix and the service-layer call is
    // one `find`; the guard skips the twelve `find`s for the many statements
    // that cannot be a chain.
    if !statement.contains("Wrapper") && service_chain_start(statement).is_none() {
        return None;
    }
    let mut earliest: Option<usize> = service_chain_start(statement);
    for token in CHAIN_TOKENS.into_iter().chain(TYPE_TOKENS) {
        if let Some(found) = statement.find(token) {
            earliest = Some(earliest.map_or(found, |at: usize| at.min(found)));
        }
    }
    earliest
}

/// `statement` from its first wrapper construction on, when that is a chain.
fn as_chain(statement: &str) -> Option<String> {
    as_chain_at(statement, chain_token_at(statement))
}

/// [`as_chain`] with the chain offset already computed, so a caller that needs
/// the offset too does not scan the statement twice (T-D305 §3).
fn as_chain_at(statement: &str, at: Option<usize>) -> Option<String> {
    let text = match at {
        Some(at) => &statement[at..],
        None => statement,
    };
    let text = text.trim().trim_end_matches(';').trim();
    if looks_like_wrapper(text) {
        Some(text.to_string())
    } else {
        None
    }
}

/// The byte offset of every wrapper *chain root* in `java`, in document order.
///
/// This is the gutter's anchoring rule, and it is the reference's
/// `WrapperAnchorDetector` de-duplication restated over text: a chain root is a
/// declaration (`LambdaQueryWrapper<User> w = …`, whose type names the entity)
/// or an inline construction (`new …Wrapper<User>()…`, `Wrappers.…`). A
/// statement that only continues a variable (`w.eq(…)`) contributes nothing of
/// its own — the root already speaks for it, so one chain never draws two
/// icons. A bare parameter (`LambdaQueryWrapper<User> ew` in a mapper interface)
/// is not a chain either: it has neither a construction nor a call.
pub fn wrapper_chain_starts(java: &str) -> Vec<usize> {
    let mut out = Vec::new();
    // A document holding neither a wrapper class nor a service-layer chain
    // call cannot hold a chain; skip the statement split entirely (T-D305 §3).
    if !java.contains("Wrapper")
        && !SERVICE_CHAIN_TOKENS
            .iter()
            .any(|token| java.contains(token))
    {
        return out;
    }
    for (start, end) in statements(java) {
        let statement = &java[start..end];
        // `as_chain_at` is the single arbiter of "this is a chain": the offset
        // is only reported when the renderer would accept the same text. The
        // offset is computed once and handed over, not scanned twice.
        let Some(at) = chain_token_at(statement) else {
            continue;
        };
        if as_chain_at(statement, Some(at)).is_none() {
            continue;
        }
        out.push(start + at);
    }
    out
}

/// The annotated statement whose span contains `caret`, if any.
///
/// The span runs from the annotation's `@` to the end of the method it
/// annotates, which is what makes a gutter icon on the annotation line and a
/// caret anywhere in that method reach the same statement.
pub fn annotation_at(java: &str, caret: usize) -> Option<AnnotatedStatement> {
    annotation_statements(java).into_iter().find(|statement| {
        caret >= statement.annotation_start && caret < annotation_end(java, statement)
    })
}

/// End of the method an annotated statement covers (byte offset).
///
/// The gutter needs it to keep a wrapper chain inside an annotated method from
/// drawing a second icon: the span of "this method's SQL" is exactly this.
pub fn annotation_end(java: &str, statement: &AnnotatedStatement) -> usize {
    method_end(java, statement)
}

/// The identifier a statement is called on (`wrapper.eq(…)` → `wrapper`).
fn receiver_ident(statement: &str) -> Option<String> {
    let text = statement.trim_start();
    let mut end = 0usize;
    for (index, ch) in text.char_indices() {
        if ch.is_alphanumeric() || ch == '_' || ch == '$' {
            end = index + ch.len_utf8();
            continue;
        }
        break;
    }
    if end == 0 {
        return None;
    }
    let rest = text[end..].trim_start();
    if !rest.starts_with('.') {
        return None;
    }
    Some(text[..end].to_string())
}

/// Statement ranges of a Java source, split on `;`, `{` and `}` outside strings
/// and comments. Brace splitting is what keeps one method's chains out of the
/// next one's.
fn statements(text: &str) -> Vec<(usize, usize)> {
    let bytes = text.as_bytes();
    let mut out = Vec::new();
    let mut start = 0usize;
    let mut index = 0usize;
    while index < bytes.len() {
        match bytes[index] {
            b'"' => {
                index = skip_quoted(bytes, index, b'"');
                continue;
            }
            b'\'' => {
                index = skip_quoted(bytes, index, b'\'');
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
            b';' | b'{' | b'}' => {
                if start < index {
                    out.push((start, index));
                }
                index += 1;
                start = index;
                continue;
            }
            _ => index += 1,
        }
    }
    if start < bytes.len() {
        out.push((start, bytes.len()));
    }
    out
}

/// One wrapper render: the shared output plus the chain facts the preview
/// needs to build its left column (condition rows, parameter names, table).
#[derive(Debug, Clone)]
pub struct WrapperRender {
    pub output: RenderOutput,
    pub chain: wrapper::WrapperChain,
    /// The runtime expressions that became `?`, in SQL order.
    pub params: Vec<String>,
    /// The wildcard side of each `?`, parallel to [`Self::params`] — the
    /// reference's `ParamHint.likePosition`, so the preview can backfill a
    /// `LIKE` value as `'%v'` / `'v%'` / `'%v%'` instead of a bare `'v'`.
    pub param_hints: Vec<Option<wrapper::LikeSide>>,
}

/// [`wrapper_render`] keeping the chain and the parameter sources.
pub fn wrapper_render_detailed(
    text: &str,
    columns: &EntityColumns,
    derived: bool,
    dialect: &Dialect,
) -> WrapperRender {
    wrapper_render_detailed_with(text, columns, derived, dialect, &Default::default())
}

/// [`wrapper_render_detailed`] with the preview's switched-off branches.
///
/// `disabled` holds the condition ids (`c0`, `c0.1`, …) the reader turned off.
/// The chain in the result still lists every node — the page draws one row per
/// condition and has to keep showing the ones it switched off — while the SQL
/// and the parameters come from the filtered tree.
pub fn wrapper_render_detailed_with(
    text: &str,
    columns: &EntityColumns,
    derived: bool,
    dialect: &Dialect,
    disabled: &std::collections::BTreeSet<String>,
) -> WrapperRender {
    let out = wrapper::render_with(text, columns, dialect, disabled);
    let params = out.params.clone();
    let param_hints = out.param_hints.clone();
    let chain = out.chain.clone();
    WrapperRender {
        output: from_wrapper(out, derived, &columns.derived_fields),
        chain,
        params,
        param_hints,
    }
}

/// Renders a wrapper chain, mapping the wrapper module's result onto the shared
/// [`RenderOutput`].
///
/// `derived` says the field→column projection came from MyBatis-Plus defaults
/// rather than `@TableField`: an otherwise `exact` render is then `partial`,
/// with [`KEY_COLUMN_DERIVED`] explaining why.
pub fn wrapper_render(
    text: &str,
    columns: &EntityColumns,
    derived: bool,
    dialect: &Dialect,
) -> RenderOutput {
    wrapper_render_detailed(text, columns, derived, dialect).output
}

/// The `detail` of the [`KEY_COLUMN_DERIVED`] note.
///
/// Lists *which* fields fell back to MyBatis-Plus default naming, because "some
/// columns were derived" is not actionable without them. The first six names
/// show, then `and N more`; a whole list longer than six would wrap the banner.
///
/// Empty `fields` means only the table name was derived (every column had a
/// `@TableField`, but the class had no `@TableName`), so there is no field to
/// name. The sentence stays English on purpose: `Note.detail` is the stable
/// machine-readable context across every render, and `i18n::reason_body` puts
/// the localized `message_key` sentence in front of it (the repo's existing
/// convention for render details).
fn derived_detail(fields: &[String]) -> String {
    const SHOWN: usize = 6;
    if fields.is_empty() {
        return "the table name comes from MyBatis-Plus defaults (no @TableName)".to_string();
    }
    let shown: Vec<&str> = fields.iter().take(SHOWN).map(String::as_str).collect();
    let mut list = shown.join(", ");
    if fields.len() > SHOWN {
        list.push_str(&format!(" and {} more", fields.len() - SHOWN));
    }
    format!(
        "some fields have no @TableField; their column names follow MyBatis-Plus default naming: {list}"
    )
}

fn from_wrapper(out: WrapperOutput, derived: bool, derived_fields: &[String]) -> RenderOutput {
    let mut message_keys = out.message_keys.clone();
    let mut notes: Vec<Note> = out
        .notes
        .iter()
        .map(|detail| note(KEY_WRAPPER_NOTE, detail.clone()))
        .collect();
    let downgrade = derived && out.confidence == wrapper::Confidence::Exact;
    if downgrade {
        push_key(&mut message_keys, KEY_COLUMN_DERIVED);
        notes.push(note(KEY_COLUMN_DERIVED, derived_detail(derived_fields)));
    }
    let confidence = match out.confidence {
        wrapper::Confidence::Unresolved => Confidence::Unresolved,
        wrapper::Confidence::Partial => Confidence::Partial,
        wrapper::Confidence::Exact if downgrade => Confidence::Partial,
        wrapper::Confidence::Exact => Confidence::Exact,
    };
    // An update wrapper with no condition has nothing to emit; that is an
    // unresolved render, not an empty `partial` one.
    let sql = out.sql.unwrap_or_default();
    if confidence != Confidence::Unresolved && sql.trim().is_empty() {
        push_key(&mut message_keys, KEY_EMPTY_FRAGMENT);
        notes.push(note(KEY_EMPTY_FRAGMENT, "no condition to render"));
        return RenderOutput {
            sql: String::new(),
            params: Vec::new(),
            confidence: Confidence::Unresolved,
            notes,
            message_keys,
            // Wrapper chains spell parameters as `?` placeholders only; there
            // is no `${}` raw-substitution segment to gate.
            has_dollar_raw_segments: false,
            dollar_raw_count: 0,
        };
    }
    RenderOutput {
        sql,
        params: Vec::new(),
        confidence,
        notes,
        message_keys,
        // Wrapper chains spell parameters as `?` placeholders only; there is
        // no `${}` raw-substitution segment to gate.
        has_dollar_raw_segments: false,
        dollar_raw_count: 0,
    }
}

/// The unresolved render for a wrapper with no usable field/column projection.
///
/// `reason` says why there is none ("is not in the project index", "declares no
/// column this reader understands", "pass `entity`"), so the reader is not left
/// with a key and nothing else.
pub fn entity_unknown(source: &str, class: Option<&str>, reason: &str) -> RenderOutput {
    let detail = match class {
        Some(class) => format!("{source}: the entity class `{class}` {reason}"),
        None => format!(
            "{source}: the wrapper names no entity class; write `new LambdaQueryWrapper<Entity>(…)`"
        ),
    };
    RenderOutput::unresolved(KEY_ENTITY_UNKNOWN, detail)
}

// ---------------------------------------------------------------------------
// iBatis
// ---------------------------------------------------------------------------

/// Every statement id of a `<sqlMap>` document, or the parse failure.
pub fn ibatis_statement_ids(xml: &str) -> Result<Vec<String>, RenderOutput> {
    match ibatis::parse(xml) {
        Ok(model) => Ok(model.statements.keys().cloned().collect()),
        Err(error) => Err(RenderOutput::unresolved(error.message_key, error.detail)),
    }
}

/// The stored id for a requested one.
///
/// `core::ibatis` stores statements under their bare `id` attribute (the
/// namespace is only applied to `<sql>` refids), so a user typing
/// `User.selectById` is matched through its last segment. A suffix match is
/// accepted only when exactly one id fits; ambiguity is `None`, never a pick.
pub fn ibatis_resolve_id(ids: &[String], requested: &str) -> Option<String> {
    let requested = requested.trim();
    if requested.is_empty() {
        return None;
    }
    if let Some(exact) = ids.iter().find(|id| id.as_str() == requested) {
        return Some(exact.clone());
    }
    let suffix = format!(".{requested}");
    let matches: Vec<&String> = ids.iter().filter(|id| id.ends_with(&suffix)).collect();
    if let [only] = matches.as_slice() {
        return Some((*only).clone());
    }
    let segment = requested.rsplit('.').next().unwrap_or(requested);
    if segment != requested
        && let Some(exact) = ids.iter().find(|id| id.as_str() == segment)
    {
        return Some(exact.clone());
    }
    None
}

// ---------------------------------------------------------------------------
// Annotations
// ---------------------------------------------------------------------------

/// `Class#method` / `namespace.method` → the bare method name.
pub fn method_name(raw: &str) -> String {
    let after_hash = raw.rsplit('#').next().unwrap_or(raw);
    after_hash
        .rsplit('.')
        .next()
        .unwrap_or(after_hash)
        .trim()
        .to_string()
}

/// The method names a file offers, for an error the reader can act on.
pub fn annotation_methods(statements: &[AnnotatedStatement]) -> Vec<String> {
    statements
        .iter()
        .map(|statement| match &statement.method_name {
            Some(name) => name.clone(),
            None => format!("line {}", statement.line),
        })
        .collect()
}

/// Why a Java text holds no renderable statement annotation, said in the terms
/// the reader can act on.
///
/// Two situations look identical to [`annotation_pick`]'s caller and are not:
///
/// - the annotation *is* there (`@Select(SQL_PROVIDER)`, `@Update(A_CONSTANT)`)
///   and its value is not a string literal — [`KEY_ANNOTATION_NOT_FOUND`] says
///   exactly that, and points at the line;
/// - the text carries no statement annotation at all, which is the ordinary
///   shape of a MyBatis-Plus service whose methods build a wrapper chain. The
///   wrapper route runs first and only falls through when it found no chain for
///   this position, so answering "no @Select with a string value" claims a
///   fault in a file that never used annotations — on the demo's
///   `UserServiceImpl` (20 methods, not one annotation) that was the whole
///   message the preview showed. [`KEY_NO_SQL`] says what is actually true.
///
/// Which annotation counts as "there" depends on what was asked for: the named
/// method's own, the one whose method span holds the caret, or — with neither —
/// any in the text.
fn no_annotated_statement(
    java: &str,
    method: Option<&str>,
    caret: Option<usize>,
    source: &str,
) -> RenderOutput {
    let bare = crate::core::annotation::parse_bare_annotations(java);
    let wanted = method
        .map(str::trim)
        .filter(|name| !name.is_empty())
        .map(method_name);
    let hit = match (&wanted, caret) {
        (Some(wanted), _) => bare
            .iter()
            .find(|annotation| annotation.method_name.as_deref() == Some(wanted.as_str())),
        (None, Some(caret)) => bare.iter().find(|annotation| {
            caret >= annotation.annotation_start
                && caret < span_end(java, annotation.method_start, annotation.annotation_end)
        }),
        (None, None) => bare.first(),
    };
    if let Some(annotation) = hit {
        return RenderOutput::unresolved(
            KEY_ANNOTATION_NOT_FOUND,
            format!(
                "{source}: @{} at line {} has no string literal for its value (a provider class or a constant expression cannot be rendered)",
                annotation.kind.annotation_name(),
                annotation.line
            ),
        );
    }
    let detail = match (&wanted, caret) {
        (Some(wanted), _) => format!(
            "{source}: method `{wanted}` has neither a MyBatis-Plus wrapper chain nor a @Select / @Insert / @Update / @Delete annotation"
        ),
        (None, Some(_)) => format!(
            "{source}: nothing to render at this position; no MyBatis-Plus wrapper chain and no @Select / @Insert / @Update / @Delete annotation"
        ),
        (None, None) => format!(
            "{source}: no MyBatis-Plus wrapper chain and no @Select / @Insert / @Update / @Delete annotation"
        ),
    };
    RenderOutput::unresolved(KEY_NO_SQL, detail)
}

/// Picks the one annotated statement to render.
///
/// Order: the named method, else the statement whose method span holds the
/// caret, else the file's only statement. Anything else is `unresolved` with
/// the list to choose from — never "the first one".
pub fn annotation_pick<'a>(
    java: &str,
    statements: &'a [AnnotatedStatement],
    method: Option<&str>,
    caret: Option<usize>,
    source: &str,
) -> Result<&'a AnnotatedStatement, RenderOutput> {
    if statements.is_empty() {
        return Err(no_annotated_statement(java, method, caret, source));
    }
    let available = annotation_methods(statements).join(", ");
    if let Some(raw) = method.map(str::trim).filter(|name| !name.is_empty()) {
        let wanted = method_name(raw);
        let matches: Vec<&AnnotatedStatement> = statements
            .iter()
            .filter(|statement| statement.method_name.as_deref() == Some(wanted.as_str()))
            .collect();
        return match matches.as_slice() {
            [] => Err(RenderOutput::unresolved(
                KEY_ANNOTATION_METHOD_NOT_FOUND,
                format!("{source}: no annotated method `{wanted}`; available: {available}"),
            )),
            [only] => Ok(only),
            several => Err(RenderOutput::unresolved(
                KEY_ANNOTATION_METHOD_AMBIGUOUS,
                format!(
                    "{source}: `{wanted}` has {} annotated overloads (lines {})",
                    several.len(),
                    several
                        .iter()
                        .map(|statement| statement.line.to_string())
                        .collect::<Vec<_>>()
                        .join(", ")
                ),
            )),
        };
    }
    if let Some(caret) = caret
        && let Some(found) = statements.iter().find(|statement| {
            let start = statement.annotation_start;
            let end = method_end(java, statement);
            caret >= start && caret < end
        })
    {
        return Ok(found);
    }
    match statements {
        [only] => Ok(only),
        _ => Err(RenderOutput::unresolved(
            KEY_ANNOTATION_METHOD_REQUIRED,
            format!(
                "{source}: {} annotated statements and the caret is not inside one; available: {available}",
                statements.len()
            ),
        )),
    }
}

/// Parses a Java source text into its annotated statements.
pub fn annotation_statements(java: &str) -> Vec<AnnotatedStatement> {
    crate::core::annotation::parse_annotations(java)
}

/// End of the method a statement annotates: past its `{ … }` body, or past its
/// `;` in an interface. Falls back to the annotation's end.
fn method_end(text: &str, statement: &AnnotatedStatement) -> usize {
    span_end(text, statement.method_start, statement.annotation_end)
}

/// End of the declaration that starts at `method_start` (or of the annotation
/// itself when no method follows): past its `{ … }` body, or past its `;` in an
/// interface.
///
/// Shared by the annotated statements and by the annotations this reader cannot
/// render, so "the caret is inside this method" means the same span for both.
fn span_end(text: &str, method_start: Option<usize>, annotation_end: usize) -> usize {
    let bytes = text.as_bytes();
    let from = method_start.unwrap_or(annotation_end);
    let Some(open) = text
        .get(from..)
        .and_then(|rest| rest.find('('))
        .map(|found| from + found)
    else {
        return annotation_end;
    };
    let Some(after_params) = skip_group(bytes, open, b'(', b')') else {
        return annotation_end;
    };
    // `throws A, B {` sits between the parameter list and the body.
    let mut index = after_params;
    while index < bytes.len() {
        match bytes[index] {
            b'{' => return skip_group(bytes, index, b'{', b'}').unwrap_or(bytes.len()),
            b';' => return index + 1,
            b'"' => {
                index = skip_quoted(bytes, index, b'"');
                continue;
            }
            b'/' if bytes.get(index + 1) == Some(&b'*') => {
                index = skip_block_comment(bytes, index);
                continue;
            }
            _ => index += 1,
        }
    }
    annotation_end
}

/// One `[key]` note.
fn note(key: &str, detail: impl Into<String>) -> Note {
    Note {
        message_key: key.to_string(),
        detail: detail.into(),
    }
}

fn push_key(keys: &mut Vec<String>, key: &str) {
    if !keys.iter().any(|held| held == key) {
        keys.push(key.to_string());
    }
}

fn skip_group(bytes: &[u8], start: usize, open: u8, close: u8) -> Option<usize> {
    let mut depth = 0i32;
    let mut index = start;
    while index < bytes.len() {
        match bytes[index] {
            byte if byte == open => depth += 1,
            byte if byte == close => {
                depth -= 1;
                if depth == 0 {
                    return Some(index + 1);
                }
            }
            b'"' => {
                index = skip_quoted(bytes, index, b'"');
                continue;
            }
            b'\'' => {
                index = skip_quoted(bytes, index, b'\'');
                continue;
            }
            b'/' if bytes.get(index + 1) == Some(&b'/') => {
                while index < bytes.len() && bytes[index] != b'\n' {
                    index += 1;
                }
                continue;
            }
            b'/' if bytes.get(index + 1) == Some(&b'*') => {
                index = skip_block_comment(bytes, index);
                continue;
            }
            _ => {}
        }
        index += 1;
    }
    None
}

fn skip_block_comment(bytes: &[u8], start: usize) -> usize {
    let mut index = start + 2;
    while index + 1 < bytes.len() && !(bytes[index] == b'*' && bytes[index + 1] == b'/') {
        index += 1;
    }
    (index + 2).min(bytes.len())
}

fn skip_quoted(bytes: &[u8], start: usize, quote: u8) -> usize {
    let mut index = start + 1;
    while index < bytes.len() {
        if bytes[index] == b'\\' {
            index += 2;
            continue;
        }
        if bytes[index] == quote {
            return index + 1;
        }
        index += 1;
    }
    bytes.len()
}

/// Renders an annotation statement with the given parameter values.
pub fn render_annotation(statement: &AnnotatedStatement, params: &Value) -> RenderOutput {
    crate::core::annotation::render_annotated(statement, params)
}

/// [`render_annotation`] with the Java source at hand, so a Wrapper fragment
/// keyed by the method's own parameter name still reaches `${ew.…}` (C-41).
///
/// The binding name in the SQL is `ew` whatever the mapper wrote —
/// `@Param("ew")`, `@Param(Constants.WRAPPER)` or a qualified constant — so a
/// caller who keyed the fragment by the Java identifier would otherwise see the
/// placeholder resolve to nothing and lose the whole WHERE clause. Every other
/// parameter is passed through untouched.
pub fn render_annotation_in(
    java: &str,
    statement: &AnnotatedStatement,
    params: &Value,
) -> RenderOutput {
    let params = wrapper_params(java, statement, params);
    crate::core::annotation::render_annotated(statement, &params)
}

/// The name a method's Wrapper argument is written under, when it declares one
/// (C-41).
///
/// A mapper writes the Wrapper argument as `@Param(Constants.WRAPPER) Wrapper<T>
/// ew`, as `@Param("ew")`, or as a qualified constant — the fragment the call
/// site produces binds under `ew` inside the SQL whatever the spelling, and the
/// equivalence itself lives in `core::xml::render::wrapper_binding_name` (L-A),
/// so the two chains cannot drift apart.
///
/// `None` means the method declares no Wrapper argument, so `${ew.*}` has no
/// call-site fragment to be filled from at all.
pub fn wrapper_argument_name(java: &str, statement: &AnnotatedStatement) -> Option<String> {
    let params = method_param_text(java, statement)?;
    for part in split_top_level(params) {
        let Some(annotation) = param_annotation_arg(&part) else {
            continue;
        };
        if crate::core::xml::render::wrapper_binding_name(&annotation).is_none() {
            continue;
        }
        // The identifier after the type is the parameter's own name.
        let rest = part.split(')').next_back().unwrap_or(&part);
        let name = rest
            .chars()
            .rev()
            .take_while(|ch| ch.is_alphanumeric() || *ch == '_' || *ch == '$')
            .collect::<Vec<char>>()
            .into_iter()
            .rev()
            .collect::<String>();
        if !name.is_empty() {
            return Some(name);
        }
    }
    None
}

/// The text between the annotated method's parentheses.
fn method_param_text<'a>(java: &'a str, statement: &AnnotatedStatement) -> Option<&'a str> {
    let from = statement.method_start?;
    let open = java.get(from..)?.find('(')? + from;
    let after = skip_group(java.as_bytes(), open, b'(', b')')?;
    java.get(open + 1..after.checked_sub(1)?)
}

/// `params` with the Wrapper fragment also bound under the name the statement's
/// `${ew.…}` reads (C-41).
///
/// A caller that keyed the fragment by the method's own parameter name
/// (`wrapper`) would otherwise see `${ew.customSqlSegment}` resolve to nothing
/// and lose the whole WHERE clause. A fragment already under the binding name
/// is left untouched — the explicit spelling always wins.
pub fn wrapper_params(java: &str, statement: &AnnotatedStatement, params: &Value) -> Value {
    let Some(name) = wrapper_argument_name(java, statement) else {
        return params.clone();
    };
    let binding = crate::core::xml::render::WRAPPER_BINDING;
    if name == binding {
        return params.clone();
    }
    let Some(object) = params.as_object() else {
        return params.clone();
    };
    if object.contains_key(binding) {
        return params.clone();
    }
    let Some(fragment) = object.get(&name) else {
        return params.clone();
    };
    let mut out = object.clone();
    out.insert(binding.to_string(), fragment.clone());
    Value::Object(out)
}

/// The raw argument of a parameter's `@Param(...)`, if it has one.
///
/// The text is handed on as written — `"ew"`, `Constants.WRAPPER` or a qualified
/// constant — because normalising is the renderer's call, not this scan's.
fn param_annotation_arg(part: &str) -> Option<String> {
    let at = part.find("@Param")?;
    let bytes = part.as_bytes();
    let mut index = at + "@Param".len();
    while index < bytes.len() && bytes[index].is_ascii_whitespace() {
        index += 1;
    }
    if bytes.get(index) != Some(&b'(') {
        return None;
    }
    let end = skip_group(bytes, index, b'(', b')')?;
    Some(part[index + 1..end - 1].trim().to_string())
}

/// Split a parameter list at its top-level commas, respecting nested brackets
/// and string literals so a generic argument (`Map<String, Long>`) stays whole.
fn split_top_level(text: &str) -> Vec<String> {
    let bytes = text.as_bytes();
    let mut out = Vec::new();
    let mut start = 0usize;
    let mut depth = 0i32;
    let mut index = 0usize;
    while index < bytes.len() {
        match bytes[index] {
            b'"' => index = skip_quoted(bytes, index, b'"'),
            b'\'' => index = skip_quoted(bytes, index, b'\''),
            b'(' | b'<' | b'[' | b'{' => {
                depth += 1;
                index += 1;
            }
            b')' | b'>' | b']' | b'}' => {
                depth -= 1;
                index += 1;
            }
            b',' if depth <= 0 => {
                out.push(text[start..index].trim().to_string());
                index += 1;
                start = index;
            }
            _ => index += 1,
        }
    }
    if start < bytes.len() {
        let last = text[start..].trim();
        if !last.is_empty() {
            out.push(last.to_string());
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::dialect;
    use serde_json::json;

    fn mysql() -> &'static Dialect {
        dialect::by_name("MySQL").expect("MySQL dialect")
    }

    fn user_columns() -> EntityColumns {
        EntityColumns::new("User", "sys_user")
            .with_column("id", "id", "bigint")
            .with_column("name", "name", "varchar")
    }

    const JAVA: &str = r#"
public interface UserMapper {
    @Select("SELECT id, name FROM users WHERE id = #{id}")
    User findById(@Param("id") Long id);

    @Insert("INSERT INTO users (id, name) VALUES (#{id}, #{name})")
    int insert(User user);

    String notAStatement(Long id);
}
"#;

    // -----------------------------------------------------------------------
    // Detection
    // -----------------------------------------------------------------------

    #[test]
    fn wrapper_detection_needs_a_chain_not_only_a_class_name() {
        assert!(looks_like_wrapper(
            r#"new LambdaQueryWrapper<User>().eq(User::getId, 1)"#
        ));
        assert!(looks_like_wrapper("new QueryWrapper<>()"));
        assert!(looks_like_wrapper(
            "Wrapper<User> w = new QueryWrapper<>();"
        ));
        assert!(looks_like_wrapper(
            "Wrappers.<User>lambdaQuery().eq(User::getName, \"a\")"
        ));
        assert!(!looks_like_wrapper(
            "import com.baomidou.mybatisplus.core.conditions.query.QueryWrapper;"
        ));
        assert!(!looks_like_wrapper("SELECT * FROM users"));
        assert!(!looks_like_wrapper(
            "/** uses LambdaQueryWrapper for queries */"
        ));
    }

    #[test]
    fn java_fragment_detection_is_built_on_java_only_signals() {
        // Positive: a class token *with* a construction or call.
        assert!(looks_like_java_fragment(
            r#"new LambdaQueryWrapper<User>().eq(User::getAge, 30)"#
        ));
        assert!(looks_like_java_fragment(
            r#"Wrappers.<User>lambdaQuery().eq(User::getId, 1)"#
        ));
        // Positive: an accessor reference alone (a chain on a bare variable).
        assert!(looks_like_java_fragment("wrapper.eq(User::getAge, 30)"));
        assert!(looks_like_java_fragment("list.forEach(user::isActive)"));
    }

    #[test]
    fn java_fragment_detection_does_not_fire_on_a_statement() {
        // The weak features a shape rule would trip on: parentheses and `::`.
        assert!(
            !looks_like_java_fragment("SELECT * FROM t WHERE id IN (1, 2)"),
            "a parenthesised IN list is not Java"
        );
        assert!(
            !looks_like_java_fragment("SELECT '1'::int"),
            "a PostgreSQL cast target is a type name, not a bean accessor"
        );
        assert!(!looks_like_java_fragment("select x::text from t"));
        // The class name on its own is a column / an import, never a chain.
        assert!(!looks_like_java_fragment("select QueryWrapper from t"));
        assert!(!looks_like_java_fragment(
            "import com.baomidou.mybatisplus.core.conditions.query.QueryWrapper;"
        ));
        assert!(!looks_like_java_fragment("SELECT * FROM users"));
        assert!(!looks_like_java_fragment("select count(*) from t"));
    }

    #[test]
    fn wrapper_entity_comes_from_the_generic_argument_or_the_class_literal() {
        assert_eq!(
            wrapper_entity_class("new LambdaQueryWrapper<User>()").as_deref(),
            Some("User")
        );
        assert_eq!(
            wrapper_entity_class("new LambdaQueryWrapper<com.example.User>()").as_deref(),
            Some("User")
        );
        assert_eq!(
            wrapper_entity_class("Wrappers.<User>lambdaQuery()").as_deref(),
            Some("User")
        );
        assert_eq!(
            wrapper_entity_class("Wrappers.lambdaQuery(User.class)").as_deref(),
            Some("User")
        );
        assert_eq!(
            wrapper_entity_class("LambdaQueryWrapper<User> q = new LambdaQueryWrapper<>();")
                .as_deref(),
            Some("User")
        );
        assert_eq!(wrapper_entity_class("new LambdaQueryWrapper<>()"), None);
        assert_eq!(
            wrapper_entity_class("new QueryWrapper<User>(){}.eq(\"a\",1)").as_deref(),
            Some("User")
        );
    }

    #[test]
    fn ibatis_documents_are_recognized_by_their_root_element() {
        assert!(looks_like_ibatis(
            r#"<sqlMap namespace="User"><select id="a">SELECT 1</select></sqlMap>"#
        ));
        assert!(looks_like_ibatis("<sqlMap namespace=\"a\">"));
        assert!(!looks_like_ibatis(
            r#"<mapper namespace="a"><select id="b">SELECT 1</select></mapper>"#
        ));
        assert!(!looks_like_ibatis("SELECT 1"));
    }

    // -----------------------------------------------------------------------
    // Annotations
    // -----------------------------------------------------------------------

    #[test]
    fn pick_by_method_name_accepts_the_qualified_form() {
        let statements = annotation_statements(JAVA);
        let picked =
            annotation_pick(JAVA, &statements, Some("UserMapper#insert"), None, "<t>").unwrap();
        assert_eq!(picked.method_name.as_deref(), Some("insert"));
    }

    #[test]
    fn pick_by_caret_uses_the_method_span() {
        let statements = annotation_statements(JAVA);
        let insert = statements
            .iter()
            .position(|statement| statement.method_name.as_deref() == Some("insert"))
            .unwrap();
        let caret = statements[insert].annotation_start + 3;
        let picked = annotation_pick(JAVA, &statements, None, Some(caret), "<t>").unwrap();
        assert_eq!(picked.method_name.as_deref(), Some("insert"));
    }

    #[test]
    fn a_caret_in_a_plain_method_is_not_attributed_to_the_previous_statement() {
        let statements = annotation_statements(JAVA);
        let caret = JAVA.find("String notAStatement").unwrap() + 2;
        let error = annotation_pick(JAVA, &statements, None, Some(caret), "<t>").unwrap_err();
        assert_eq!(error.confidence, Confidence::Unresolved);
        assert!(
            error.notes[0]
                .detail
                .contains("available: findById, insert"),
            "{:?}",
            error.notes
        );
    }

    #[test]
    fn a_single_statement_file_needs_no_method() {
        let java = r#"interface M { @Select("SELECT 1") int one(); }"#;
        let statements = annotation_statements(java);
        let picked = annotation_pick(JAVA, &statements, None, None, "<t>").unwrap();
        assert_eq!(picked.sql, "SELECT 1");
    }

    #[test]
    fn several_statements_without_a_method_are_unresolved_not_first_wins() {
        let statements = annotation_statements(JAVA);
        let error = annotation_pick(JAVA, &statements, None, None, "<t>").unwrap_err();
        assert_eq!(error.confidence, Confidence::Unresolved);
        assert_eq!(error.message_keys, [KEY_ANNOTATION_METHOD_REQUIRED]);
        assert_eq!(error.sql, "");
    }

    #[test]
    fn an_unknown_method_lists_what_is_available() {
        let statements = annotation_statements(JAVA);
        let error = annotation_pick(JAVA, &statements, Some("missing"), None, "<t>").unwrap_err();
        assert_eq!(error.message_keys, [KEY_ANNOTATION_METHOD_NOT_FOUND]);
        assert!(error.notes[0].detail.contains("findById, insert"));
    }

    #[test]
    fn overloads_are_ambiguous_not_arbitrary() {
        let java = r#"interface M {
            @Select("SELECT 1") int find(Long id);
            @Select("SELECT 2") int find(String name);
        }"#;
        let statements = annotation_statements(java);
        let error = annotation_pick(java, &statements, Some("find"), None, "<t>").unwrap_err();
        assert_eq!(error.message_keys, [KEY_ANNOTATION_METHOD_AMBIGUOUS]);
    }

    /// The demo project's shape: a service whose methods build wrapper chains
    /// and whose file carries no statement annotation anywhere (not even in a
    /// Javadoc that names `@Select`). "No @Select with a string value" was the
    /// answer here, and it names a fault the file does not have.
    const SERVICE_WITHOUT_ANNOTATIONS: &str = r#"
public class UserServiceImpl extends ServiceImpl<UserMapper, User> {
    /**
     * 注解 SQL：@Select 纯文本（a Javadoc mention is not an annotation）
     */
    public List<User> listByLambdaQuery(User query) {
        LambdaQueryWrapper<User> queryWrapper = new LambdaQueryWrapper<>();
        queryWrapper.eq(User::getStatus, 1);
        return this.list(queryWrapper);
    }

    public boolean updateWithVersion(User user) {
        return this.updateById(user);
    }
}
"#;

    #[test]
    fn a_text_without_annotations_reports_no_sql_at_all() {
        // Nothing to render: no wrapper chain, no annotation.
        let java = SERVICE_WITHOUT_ANNOTATIONS;
        let error = annotation_pick(java, &[], Some("updateWithVersion"), None, "<t>").unwrap_err();
        assert_eq!(error.message_keys, [KEY_NO_SQL]);
        // The method is named, and the reason is the absence of both sources —
        // not a missing string value on an annotation this file never wrote.
        // (The Javadoc mention of `@Select` above another method does not count
        // as one: were it counted, the key would be `annotation.not_found`.)
        let detail = &error.notes[0].detail;
        assert!(
            detail.contains("`updateWithVersion` has neither"),
            "{detail}"
        );
        assert!(detail.contains("wrapper chain"), "{detail}");
        assert!(!detail.contains("no string literal"), "{detail}");
    }

    #[test]
    fn an_empty_text_without_annotations_reports_no_sql_at_all() {
        let error = annotation_pick("", &[], Some("find"), None, "<t>").unwrap_err();
        assert_eq!(error.message_keys, [KEY_NO_SQL]);
    }

    /// A provider annotation is the one case `annotation.not_found` describes:
    /// the annotation is there, its value is not a string this reader can use.
    const PROVIDER_MAPPER: &str = r#"
public interface UserMapper {
    @Select(SqlProvider.class)
    User findById(Long id);

    String notAStatement(Long id);
}
"#;

    #[test]
    fn a_provider_annotation_is_annotation_not_found_and_names_its_line() {
        let statements = annotation_statements(PROVIDER_MAPPER);
        assert!(statements.is_empty(), "no string value to render");
        let error = annotation_pick(PROVIDER_MAPPER, &statements, Some("findById"), None, "<t>")
            .unwrap_err();
        assert_eq!(error.message_keys, [KEY_ANNOTATION_NOT_FOUND]);
        assert!(
            error.notes[0].detail.contains("@Select at line 3"),
            "{}",
            error.notes[0].detail
        );
    }

    #[test]
    fn another_methods_provider_annotation_does_not_blame_this_one() {
        let statements = annotation_statements(PROVIDER_MAPPER);
        // `notAStatement` carries no annotation: the honest answer is that there
        // is nothing to render, not that its `@Select` lacks a value.
        let error = annotation_pick(
            PROVIDER_MAPPER,
            &statements,
            Some("notAStatement"),
            None,
            "<t>",
        )
        .unwrap_err();
        assert_eq!(error.message_keys, [KEY_NO_SQL]);
        // Without a method the whole text is the unit, and it does carry one.
        let error = annotation_pick(PROVIDER_MAPPER, &statements, None, None, "<t>").unwrap_err();
        assert_eq!(error.message_keys, [KEY_ANNOTATION_NOT_FOUND]);
    }

    #[test]
    fn the_caret_inside_an_annotated_method_blames_that_methods_annotation() {
        let statements = annotation_statements(PROVIDER_MAPPER);
        let inside = PROVIDER_MAPPER.find("findById").expect("method name");
        let error =
            annotation_pick(PROVIDER_MAPPER, &statements, None, Some(inside), "<t>").unwrap_err();
        assert_eq!(error.message_keys, [KEY_ANNOTATION_NOT_FOUND]);
        let inside = PROVIDER_MAPPER.find("notAStatement").expect("method name");
        let error =
            annotation_pick(PROVIDER_MAPPER, &statements, None, Some(inside), "<t>").unwrap_err();
        assert_eq!(error.message_keys, [KEY_NO_SQL]);
    }

    #[test]
    fn annotation_render_keeps_parameters_in_order() {
        let statements = annotation_statements(JAVA);
        let out = render_annotation(&statements[0], &json!({"id": 7}));
        assert_eq!(out.sql, "SELECT id, name FROM users WHERE id = ?");
        assert_eq!(out.params, vec![json!(7)]);
        assert_eq!(out.confidence, Confidence::Exact);
    }

    // -----------------------------------------------------------------------
    // Wrapper
    // -----------------------------------------------------------------------

    #[test]
    fn a_declared_projection_renders_exact() {
        let out = wrapper_render(
            r#"new LambdaQueryWrapper<User>().eq(User::getName, "Ada")"#,
            &user_columns(),
            false,
            mysql(),
        );
        assert_eq!(out.confidence, Confidence::Exact, "{:?}", out.notes);
        assert_eq!(
            out.sql.split_whitespace().collect::<Vec<_>>().join(" "),
            "SELECT * FROM sys_user WHERE name = 'Ada'"
        );
    }

    #[test]
    fn a_derived_projection_is_partial_with_the_reason() {
        // The projection carries the derived field names (from `EntityModel`),
        // so the note can name them instead of saying "some columns".
        let mut columns = user_columns();
        columns.derived_fields = vec!["name".to_string()];
        let out = wrapper_render(
            r#"new LambdaQueryWrapper<User>().eq(User::getName, "Ada")"#,
            &columns,
            true,
            mysql(),
        );
        assert_eq!(out.confidence, Confidence::Partial);
        assert!(out.message_keys.contains(&KEY_COLUMN_DERIVED.to_string()));
        assert!(out.sql.contains("FROM sys_user"));
        let detail = &out
            .notes
            .iter()
            .find(|note| note.message_key == KEY_COLUMN_DERIVED)
            .expect("the derived note is present")
            .detail;
        assert!(detail.contains("name"), "detail names the field: {detail}");
        assert!(
            detail.contains("@TableField"),
            "detail explains the cause: {detail}"
        );
    }

    #[test]
    fn a_derived_projection_is_an_explanation_not_a_reason() {
        // A render that produced its SQL is an "explanation" even when the
        // projection leaned on defaults; a truly unrendered piece stays a
        // "reason". The preview splits the two headings on this predicate.
        assert!(is_explanation(KEY_COLUMN_DERIVED));
        assert!(is_explanation(KEY_WRAPPER_NOTE));
        assert!(is_explanation(KEY_WRAPPER_CONDITION_RUNTIME));
        assert!(!is_explanation(KEY_ENTITY_UNKNOWN));
        assert!(!is_explanation("wrapper.table_unknown"));
        assert!(!is_explanation("wrapper.unknown_field"));
        assert!(!is_explanation(KEY_EMPTY_FRAGMENT));
    }

    #[test]
    fn the_derived_detail_lists_fields_capped_at_six() {
        let one = derived_detail(&["age".to_string()]);
        assert!(one.contains("age") && one.contains("@TableField"), "{one}");
        assert!(!one.contains("more"), "one field needs no suffix: {one}");

        let six = derived_detail(&["a", "b", "c", "d", "e", "f"].map(str::to_string));
        assert!(six.contains("a, b, c, d, e, f"), "{six}");
        assert!(!six.contains("more"), "six fields fit exactly: {six}");

        let nine =
            derived_detail(&["a", "b", "c", "d", "e", "f", "g", "h", "i"].map(str::to_string));
        assert!(nine.contains("a, b, c, d, e, f"), "first six shown: {nine}");
        assert!(!nine.contains(", g"), "the seventh field is elided: {nine}");
        assert!(nine.contains("and 3 more"), "counts the rest: {nine}");

        // Only the table name was derived (all columns declared): no field list.
        let table_only = derived_detail(&[]);
        assert!(
            table_only.contains("table name") && table_only.contains("@TableName"),
            "{table_only}"
        );
    }

    #[test]
    fn an_unknown_field_is_unresolved_and_carries_no_sql() {
        let out = wrapper_render(
            "new LambdaQueryWrapper<User>().eq(User::getMissing, 1)",
            &user_columns(),
            false,
            mysql(),
        );
        assert_eq!(out.confidence, Confidence::Unresolved);
        assert_eq!(out.sql, "");
    }

    #[test]
    fn an_update_wrapper_with_no_condition_is_unresolved() {
        let out = wrapper_render(
            "new LambdaUpdateWrapper<User>()",
            &user_columns(),
            false,
            mysql(),
        );
        assert_eq!(out.confidence, Confidence::Unresolved);
        assert_eq!(out.sql, "");
        assert!(out.message_keys.contains(&KEY_EMPTY_FRAGMENT.to_string()));
    }

    #[test]
    fn entity_unknown_names_the_class_and_the_reason() {
        let out = entity_unknown("<p>", Some("User"), "is not in the project index");
        assert_eq!(out.confidence, Confidence::Unresolved);
        assert!(out.notes[0].detail.contains("`User`"));
        assert!(out.notes[0].detail.contains("not in the project index"));
        assert!(
            entity_unknown("<p>", None, "unused").notes[0]
                .detail
                .contains("<Entity>")
        );
    }

    // -----------------------------------------------------------------------
    // iBatis
    // -----------------------------------------------------------------------

    const SQLMAP: &str = r#"<sqlMap namespace="User">
    <select id="selectAll">SELECT * FROM users</select>
    <select id="selectById">SELECT * FROM users WHERE id = #id#</select>
</sqlMap>"#;

    #[test]
    fn ibatis_ids_are_the_bare_id_attributes() {
        let ids = ibatis_statement_ids(SQLMAP).unwrap();
        assert_eq!(ids, ["selectAll", "selectById"]);
    }

    #[test]
    fn an_ibatis_id_resolves_from_the_qualified_form_or_its_suffix() {
        let ids = ibatis_statement_ids(SQLMAP).unwrap();
        assert_eq!(
            ibatis_resolve_id(&ids, "selectById").as_deref(),
            Some("selectById")
        );
        assert_eq!(
            ibatis_resolve_id(&ids, "User.selectAll").as_deref(),
            Some("selectAll")
        );
        assert_eq!(ibatis_resolve_id(&ids, "nope"), None);
    }

    #[test]
    fn a_shared_ibatis_suffix_is_not_picked() {
        let ids = vec!["A.find".to_string(), "B.find".to_string()];
        assert_eq!(ibatis_resolve_id(&ids, "find"), None);
    }

    #[test]
    fn a_broken_sqlmap_reports_the_parse_failure() {
        let error = ibatis_statement_ids("<mapper namespace=\"a\"/>").unwrap_err();
        assert_eq!(error.confidence, Confidence::Unresolved);
        assert_eq!(error.message_keys, ["ibatis.root_invalid"]);
    }

    // -----------------------------------------------------------------------
    // Wrapper chains at the caret
    // -----------------------------------------------------------------------

    /// A wrapper built in one statement, continued by two more, then handed to
    /// the mapper — the shape the IntelliJ edition's `WrapperLocator` walks.
    const WRAPPER_JAVA: &str = r#"public class UserService {
    public List<User> list(String name) {
        LambdaQueryWrapper<User> wrapper = new LambdaQueryWrapper<>();
        wrapper.eq(User::getName, name);
        wrapper.orderByDesc(User::getId);
        return mapper.selectList(wrapper);
    }
}"#;

    #[test]
    fn a_caret_in_a_wrapper_statement_returns_that_chain() {
        let caret = WRAPPER_JAVA.find("new LambdaQueryWrapper").unwrap() + 3;
        let chain = wrapper_chain_at(WRAPPER_JAVA, caret).expect("the statement is a chain");
        // The declaration writes the entity in the type; the constructor is a
        // diamond, so the chain has to start there to keep `<User>`.
        assert!(
            chain.starts_with("LambdaQueryWrapper<User> wrapper = new LambdaQueryWrapper<>()"),
            "{chain}"
        );
    }

    #[test]
    fn a_caret_in_a_chaining_statement_returns_the_declaration_and_its_calls() {
        let caret = WRAPPER_JAVA.find("wrapper.orderByDesc").unwrap() + 3;
        let chain = wrapper_chain_at(WRAPPER_JAVA, caret).expect("the variable's chain");
        // The declaration and every statement between it and the caret, and
        // nothing past it.
        assert!(
            chain.contains("LambdaQueryWrapper<User> wrapper = new LambdaQueryWrapper<>()"),
            "{chain}"
        );
        assert!(chain.contains("wrapper.eq(User::getName, name)"), "{chain}");
        assert!(chain.contains("wrapper.orderByDesc"), "{chain}");
        assert!(!chain.contains("selectList"), "{chain}");
    }

    #[test]
    fn a_caret_outside_every_statement_is_not_a_chain() {
        let caret = WRAPPER_JAVA.find("public List<User>").unwrap();
        assert_eq!(wrapper_chain_at(WRAPPER_JAVA, caret), None);
    }

    #[test]
    fn a_document_with_one_chain_answers_without_a_caret() {
        let chain = wrapper_chain_near(WRAPPER_JAVA, None).expect("one chain in the file");
        assert!(
            chain.contains("LambdaQueryWrapper<User> wrapper = new LambdaQueryWrapper<>()"),
            "{chain}"
        );
    }

    #[test]
    fn both_icons_of_one_chain_reach_the_same_text() {
        // The gutter draws one icon per chain root, but a command or a caret can
        // land on any statement of the chain: both have to render the same
        // statement. A chain that grew or shrank depending on where the reader
        // clicked would be the bug this pins.
        let at_declaration = WRAPPER_JAVA.find("LambdaQueryWrapper<User>").unwrap();
        let at_call = WRAPPER_JAVA.find("wrapper.orderByDesc").unwrap() + 3;
        let from_declaration = wrapper_chain_at(WRAPPER_JAVA, at_declaration).unwrap();
        let from_call = wrapper_chain_at(WRAPPER_JAVA, at_call).unwrap();
        assert_eq!(from_declaration, from_call);
        // And the consuming call is not part of it: it is the mapper's own
        // statement, not the wrapper's.
        assert!(
            !from_declaration.contains("selectList"),
            "{from_declaration}"
        );
    }

    #[test]
    fn a_chain_root_is_reported_once_per_declaration_or_inline_construction() {
        let starts = wrapper_chain_starts(WRAPPER_JAVA);
        // The declaration, and nothing for the two calls that continue it.
        assert_eq!(starts.len(), 1, "{starts:?}");
        assert!(
            WRAPPER_JAVA.as_bytes()[starts[0]..].starts_with(b"LambdaQueryWrapper<User>"),
            "the root is the declaration's type, which is where the entity is named"
        );

        let inline = "class A { void run() {\n  mapper.selectList(new LambdaQueryWrapper<User>().eq(User::getId, 1));\n} }";
        let starts = wrapper_chain_starts(inline);
        assert_eq!(starts.len(), 1, "the inline construction is the root");
    }

    #[test]
    fn the_mpj_constructors_are_chain_roots_c48() {
        // C-48: MPJ's own constructors are entry points too. A `new
        // MPJQueryWrapper<User>()` chain used to have no root at all, so the
        // gutter icon never appeared on it (the MCP path rendered it fine).
        for source in [
            "class A { void run() {\n  mapper.selectList(new MPJLambdaWrapper<User>().selectAll(User.class).eq(User::getId, 1));\n} }",
            "class A { void run() {\n  q(new MPJQueryWrapper<User>().selectAll().eq(\"id\", 1));\n} }",
            "class A { void run() {\n  q(new MPJLambdaQueryWrapper<User>().selectAll().eq(User::getId, 1));\n} }",
        ] {
            let starts = wrapper_chain_starts(source);
            assert_eq!(starts.len(), 1, "{source}\n{starts:?}");
        }
    }

    #[test]
    fn a_wrapper_parameter_is_not_a_chain_root() {
        // A mapper interface's `@Param("ew") Wrapper<T> ew` is a placeholder for
        // `${ew.customSqlSegment}`, not a chain: an icon there would sit on the
        // same line as the method's own preview icon.
        let text =
            "public interface M {\n  List<T> find(@Param(\"ew\") LambdaQueryWrapper<T> ew);\n}\n";
        assert!(wrapper_chain_starts(text).is_empty(), "{text}");
    }

    #[test]
    fn several_chains_need_the_caret_and_none_is_guessed() {
        let two = format!(
            "{WRAPPER_JAVA}\nclass Other {{\n    void run() {{\n        new QueryWrapper<User>().eq(\"id\", 1);\n    }}\n}}"
        );
        assert_eq!(wrapper_chain_near(&two, None), None);
        let caret = two.find("new QueryWrapper").unwrap() + 3;
        let chain = wrapper_chain_near(&two, Some(caret)).expect("the caret names one");
        assert!(chain.contains("new QueryWrapper<User>"), "{chain}");
    }

    // -----------------------------------------------------------------------
    // The method around the caret
    // -----------------------------------------------------------------------

    /// A service whose method is the demo's `listByLambdaQuery` in shape: a
    /// four-call chain, a Javadoc with parentheses in it, and a `return` that
    /// consumes the wrapper. The caret reaches it from three places that are
    /// not on the chain itself.
    const SERVICE_WITH_JAVADOC: &str = r#"package a;

public class UserServiceImpl {
    /**
     * 用户表(User)条件查询：and(w -> w.xxx.or().xxx)
     */
    public List<User> listByLambdaQuery(User query) {
        LambdaQueryWrapper<User> queryWrapper = new LambdaQueryWrapper<>();
        queryWrapper.eq(User::getStatus, query.getStatus());
        queryWrapper.orderByDesc(User::getId);
        return this.list(queryWrapper);
    }

    public boolean updateWithVersion(User user) {
        return this.updateById(user);
    }
}
"#;

    fn chain_at_root() -> String {
        let root = SERVICE_WITH_JAVADOC
            .find("LambdaQueryWrapper<User>")
            .expect("the declaration");
        wrapper_chain_at(SERVICE_WITH_JAVADOC, root).expect("the gutter route renders it")
    }

    #[test]
    fn a_caret_on_the_signature_finds_the_methods_chain() {
        let at_signature = SERVICE_WITH_JAVADOC
            .find("public List<User> listByLambdaQuery")
            .expect("the signature");
        assert_eq!(
            method_chain_at(SERVICE_WITH_JAVADOC, at_signature),
            Some(chain_at_root())
        );
    }

    #[test]
    fn a_caret_on_the_consuming_return_finds_the_same_chain() {
        let at_return = SERVICE_WITH_JAVADOC
            .find("return this.list(queryWrapper);")
            .expect("the consuming call");
        assert_eq!(
            method_chain_at(SERVICE_WITH_JAVADOC, at_return),
            Some(chain_at_root())
        );
        // The consuming call is not part of the chain: the wrapper's statement
        // is the wrapper's, not the mapper's.
        assert!(
            !chain_at_root().contains("this.list"),
            "{}",
            chain_at_root()
        );
    }

    #[test]
    fn a_caret_on_the_indentation_of_the_signature_is_inside_the_method() {
        // The reader puts the caret on the line, not on a token; the span has to
        // start at the line, not at the first non-blank character.
        let line_start = SERVICE_WITH_JAVADOC
            .find("    public List<User> listByLambdaQuery")
            .expect("the signature line");
        assert_eq!(
            method_chain_at(SERVICE_WITH_JAVADOC, line_start),
            Some(chain_at_root())
        );
    }

    #[test]
    fn a_caret_in_the_javadoc_above_a_method_is_not_inside_it() {
        let at_doc = SERVICE_WITH_JAVADOC
            .find("用户表(User)")
            .expect("the javadoc");
        assert_eq!(method_span_at(SERVICE_WITH_JAVADOC, at_doc), None);
        assert_eq!(method_chain_at(SERVICE_WITH_JAVADOC, at_doc), None);
    }

    #[test]
    fn a_method_with_no_chain_has_no_chain_to_fall_back_on() {
        let at_method = SERVICE_WITH_JAVADOC
            .find("public boolean updateWithVersion")
            .expect("the second method");
        assert!(method_span_at(SERVICE_WITH_JAVADOC, at_method).is_some());
        assert_eq!(method_chain_at(SERVICE_WITH_JAVADOC, at_method), None);
    }

    #[test]
    fn the_method_span_is_the_method_not_the_class_around_it() {
        let at_signature = SERVICE_WITH_JAVADOC
            .find("public List<User> listByLambdaQuery")
            .expect("the signature");
        let (start, end) = method_span_at(SERVICE_WITH_JAVADOC, at_signature).expect("the span");
        let span = &SERVICE_WITH_JAVADOC[start..end];
        // From the signature's own line (its indentation included) to the end of
        // the method's closing brace — not to the end of the class.
        assert!(
            span.trim_start()
                .starts_with("public List<User> listByLambdaQuery"),
            "{span}"
        );
        assert!(
            span.ends_with("return this.list(queryWrapper);\n    }"),
            "{span}"
        );
        assert!(!span.contains("updateWithVersion"), "{span}");
    }

    #[test]
    fn a_nested_block_is_not_a_method_and_does_not_hide_the_chain() {
        // A chain declared before an `if` is still the method's chain when the
        // caret sits inside that `if`: the block is not a method of its own.
        let text = r#"class S {
    void run(String name) {
        LambdaQueryWrapper<User> w = new LambdaQueryWrapper<>();
        if (name != null) {
            w.eq(User::getName, name);
        }
    }
}"#;
        let at_block = text.find("w.eq(User::getName").expect("the call");
        let root = text
            .find("LambdaQueryWrapper<User>")
            .expect("the declaration");
        assert_eq!(
            method_chain_at(text, at_block),
            wrapper_chain_at(text, root)
        );
    }

    #[test]
    fn a_method_with_two_chains_does_not_pick_one() {
        let text = r#"class S {
    void run() {
        LambdaQueryWrapper<User> a = new LambdaQueryWrapper<>();
        a.eq(User::getId, 1);
        QueryWrapper<User> b = new QueryWrapper<>();
        b.eq("id", 2);
    }
}"#;
        let at_signature = text.find("void run()").expect("the signature");
        assert!(method_span_at(text, at_signature).is_some());
        assert_eq!(method_chain_at(text, at_signature), None);
    }

    #[test]
    fn a_head_that_only_has_parentheses_is_not_a_method() {
        // `if` / `catch` / `synchronized (lock)` reach the name scan with a name
        // of their own; a `synchronized void f()` does not.
        assert!(method_span_at("class A { void f() {\n if (x) {\n y();\n }\n} }", 26).is_some());
        assert!(
            method_span_at(
                "class A { void f() {\n synchronized (o) {\n y();\n }\n} }",
                32
            )
            .is_some()
        );
        assert!(!is_method_head("if (x) "));
        assert!(!is_method_head("catch (IOException e) "));
        assert!(!is_method_head("synchronized (lock) "));
        assert!(!is_method_head("new Thread() "));
        assert!(!is_method_head("return new Foo() "));
        assert!(is_method_head("public void f() "));
        assert!(is_method_head("synchronized void f() "));
        assert!(is_method_head("@Override\npublic List<User> f() "));
        assert!(is_method_head("static void main(String[] args) "));
    }

    // -----------------------------------------------------------------------
    // A-32: the service-layer anchor
    // -----------------------------------------------------------------------

    /// The service-layer chain names no wrapper class, so the anchor has to
    /// come from the call itself — and the chain text must keep its receiver,
    /// which is what the renderer's no-op factory arm reads.
    #[test]
    fn a_service_layer_chain_is_a_chain_root_a32() {
        let text =
            "class A { void run() {\n  service.lambdaQuery().eq(User::getId, 1).list();\n} }";
        let starts = wrapper_chain_starts(text);
        assert_eq!(starts.len(), 1, "{starts:?}");
        assert!(
            text[starts[0]..].starts_with("service.lambdaQuery()"),
            "the root is the receiver the call is made on: {:?}",
            &text[starts[0]..]
        );
        assert!(looks_like_wrapper(
            "service.lambdaQuery().eq(User::getId, 1)"
        ));
        assert_eq!(
            wrapper_chain_near(text, None).as_deref(),
            Some("service.lambdaQuery().eq(User::getId, 1).list()")
        );
    }

    #[test]
    fn the_service_layer_lambda_update_is_a_chain_root_too() {
        let text = "class A { void run() {\n  this.lambdaUpdate().set(User::getName, \"x\").eq(User::getId, 1).update();\n} }";
        let starts = wrapper_chain_starts(text);
        assert_eq!(starts.len(), 1, "{starts:?}");
        assert!(
            text[starts[0]..].starts_with("this.lambdaUpdate()"),
            "{:?}",
            &text[starts[0]..]
        );
    }

    #[test]
    fn a_declaration_of_the_service_factory_is_not_a_chain_root() {
        // The chain-wrapper interface declares exactly these two names, so the
        // token alone would light up every interface in the project.
        let text = "public interface UserService {\n  LambdaQueryChainWrapper<User> lambdaQuery();\n  LambdaUpdateChainWrapper<User> lambdaUpdate();\n}\n";
        assert!(wrapper_chain_starts(text).is_empty(), "{text}");
        // A static import writes the same call with no receiver at all.
        assert!(!looks_like_wrapper(
            "import static x.UserService.lambdaQuery;"
        ));
    }

    #[test]
    fn a_service_layer_chain_names_its_entity_through_the_accessor() {
        // No wrapper class means no generic argument; the lambda's receiver is
        // the only place the entity is named (`User::getId`).
        assert_eq!(
            wrapper_entity_class("service.lambdaQuery().eq(User::getId, 1)").as_deref(),
            Some("User")
        );
        // A variable's own reference is not a type: the receiver has to start
        // uppercase, so `wrapper::…` / `this::…` name nothing.
        assert_eq!(
            wrapper_entity_class("service.lambdaQuery().eq(wrapper::getId, 1)"),
            None
        );
        assert_eq!(
            wrapper_entity_class("new LambdaQueryWrapper<User>()").as_deref(),
            Some("User"),
            "the generic argument still wins"
        );
    }

    // -----------------------------------------------------------------------
    // C-41: @Param(Constants.WRAPPER) and the binding name
    // -----------------------------------------------------------------------

    /// The three spellings of a Wrapper argument all bind under `ew` inside the
    /// SQL, so a fragment keyed by the Java identifier still reaches
    /// `${ew.customSqlSegment}`.
    #[test]
    fn the_wrapper_argument_is_named_whatever_the_mapper_wrote_c41() {
        let java = r#"interface M {
            @Select("SELECT * FROM user ${ew.customSqlSegment}")
            List<User> list(@Param(Constants.WRAPPER) Wrapper<User> ew);
        }"#;
        let statements = annotation_statements(java);
        assert_eq!(
            wrapper_argument_name(java, &statements[0]).as_deref(),
            Some("ew")
        );

        // A qualified constant and a bare one (static import) are the same thing.
        for spelling in ["com.baomidou.Constants.WRAPPER", "WRAPPER"] {
            let java = format!(
                r#"interface M {{
                    @Select("SELECT * FROM user ${{ew.customSqlSegment}}")
                    List<User> list(@Param({spelling}) Wrapper<User> w);
                }}"#
            );
            let statements = annotation_statements(&java);
            assert_eq!(
                wrapper_argument_name(&java, &statements[0]).as_deref(),
                Some("w"),
                "spelling={spelling}"
            );
        }
    }

    #[test]
    fn a_fragment_keyed_by_the_java_name_still_fills_the_ew_placeholder() {
        let java = r#"interface M {
            @Select("SELECT * FROM user ${ew.customSqlSegment}")
            List<User> list(@Param(Constants.WRAPPER) Wrapper<User> wrapper);
        }"#;
        let statements = annotation_statements(java);
        let params = json!({"wrapper": {"customSqlSegment": "WHERE (age > 3)"}});
        let out = render_annotation_in(java, &statements[0], &params);
        assert_eq!(out.sql, "SELECT * FROM user WHERE (age > 3)");
        assert_eq!(
            out.confidence,
            crate::core::xml::Confidence::Exact,
            "{:?}",
            out.message_keys
        );

        // An explicit `ew` key wins over the parameter's own name.
        let params = json!({
            "ew": {"customSqlSegment": "WHERE (age < 9)"},
            "wrapper": {"customSqlSegment": "WHERE (age > 3)"},
        });
        let out = render_annotation_in(java, &statements[0], &params);
        assert_eq!(out.sql, "SELECT * FROM user WHERE (age < 9)");
    }

    #[test]
    fn a_method_with_no_wrapper_argument_leaves_the_placeholder_alone() {
        // No `@Param` names a Wrapper, so there is no fragment to bind: the
        // render keeps reporting the missing segment instead of inventing one.
        let java = r#"interface M {
            @Select("SELECT * FROM user ${ew.customSqlSegment}")
            List<User> list(@Param("id") Long id);
        }"#;
        let statements = annotation_statements(java);
        assert_eq!(wrapper_argument_name(java, &statements[0]), None);
        let out = render_annotation_in(java, &statements[0], &json!({"id": 1}));
        assert_eq!(out.sql, "SELECT * FROM user");
        assert!(
            out.message_keys
                .iter()
                .any(|key| key == "xml.ew.missing_segment"),
            "{:?}",
            out.message_keys
        );
    }

    /// C-44: `mapper.selectList(buildQuery(w))` — the conditions live in the
    /// body of `buildQuery`, in the same file, so the chain read at the call
    /// site has to pull them in.
    const HELPER_JAVA: &str = r#"public class UserService {
        public void list() {
            LambdaQueryWrapper<User> w = Wrappers.lambdaQuery();
            w.eq(User::getName, "a");
            mapper.selectList(buildQuery(w));
        }

        private Wrapper<User> buildQuery(LambdaQueryWrapper<User> wrapper) {
            wrapper.gt(User::getAge, 18);
            return wrapper;
        }
    }"#;

    #[test]
    fn a_helper_method_that_takes_the_wrapper_adds_its_conditions() {
        let caret = HELPER_JAVA.find("w.eq").expect("the chain");
        let chain = wrapper_chain_at(HELPER_JAVA, caret).expect("a chain");
        assert!(chain.contains("w.eq(User::getName"), "{chain}");
        assert!(
            chain.contains("wrapper.gt(User::getAge, 18)"),
            "the helper's own condition is part of the chain: {chain}"
        );
    }

    #[test]
    fn a_helper_cycle_stops_at_the_visited_gate() {
        let java = r#"public class S {
            void list() {
                LambdaQueryWrapper<User> w = Wrappers.lambdaQuery();
                first(w);
            }
            void first(LambdaQueryWrapper<User> a) { second(a); }
            void second(LambdaQueryWrapper<User> b) { first(b); }
        }"#;
        let expanded =
            expand_helper_chains(java, "LambdaQueryWrapper<User> w = Wrappers.lambdaQuery();");
        assert_eq!(
            expanded, "LambdaQueryWrapper<User> w = Wrappers.lambdaQuery();",
            "no wrapper condition from either helper, and no runaway loop: {expanded}"
        );
    }

    #[test]
    fn a_helper_for_another_variable_contributes_nothing() {
        let java = r#"public class S {
            void list() {
                LambdaQueryWrapper<User> w = Wrappers.lambdaQuery();
                other(x);
            }
            void other(LambdaQueryWrapper<User> y) { y.eq(User::getAge, 1); }
        }"#;
        let expanded =
            expand_helper_chains(java, "LambdaQueryWrapper<User> w = Wrappers.lambdaQuery();");
        assert!(
            !expanded.contains("y.eq"),
            "the helper declares `y`, the call passes `x`: {expanded}"
        );
    }

    #[test]
    fn a_generic_parameter_does_not_split_the_parameter_list() {
        // `Map<String, Long>` carries a comma of its own; splitting on it would
        // read `Long> total` as a parameter and lose the `@Param` before it.
        let java = r#"interface M {
            @Select("SELECT * FROM user ${ew.customSqlSegment}")
            List<User> list(@Param(Constants.WRAPPER) Wrapper<User> ew, Map<String, Long> extra);
        }"#;
        let statements = annotation_statements(java);
        assert_eq!(
            wrapper_argument_name(java, &statements[0]).as_deref(),
            Some("ew")
        );
    }
}
