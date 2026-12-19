//! `definition` for mapper XML and Java (T3-2). The gutter icons are drawn by
//! the plugin itself (`providers::gutter`) while `nav.localMarkers` is on — the
//! default; with it off they are the document indexer's (`Edges.markers`),
//! which the host draws from its own graph once the counterpart file is indexed.
//!
//! A document answers inside the editing budget, so it never searches the
//! project. Two kinds of answer are on offer:
//!
//! * **same-document** — `include refid`, `resultMap=`/`extends=` and a Java
//!   `@ResultMap`, resolved against the document's own text;
//! * **cross-file** — the statement id of a `<select|insert|update|delete>`
//!   names the interface method that runs it, and a method name names the
//!   XML statement that implements it. Those are resolved through the two
//!   process indexes [`crate::indexer::java_methods`] and
//!   [`crate::indexer::xml_statements`], which the host fills from this plugin's
//!   `documentIndexers` feed (project open, then every change). The host keeps
//!   its own copy of the same graph for its indexed navigation; these
//!   providers use the in-process one so the answer is also available the
//!   instant a file is opened.
//!
//! On by default (`nav.enabled = true`, `nav.showLineMarkers = true`), like the
//! IntelliJ edition: the SQL in a mapper is only useful if you can jump between
//! its statement, its fragment and the Java method. Turning them off leaves
//! rendering untouched.
//!
//! ## The edit budget
//!
//! `definition` runs under 50 ms soft / 500 ms hard, and a hard timeout kills
//! the plugin instance (T-D308 §0.3). Two rules keep a large document inside
//! it:
//!
//! * **position prefilter** — when the caret is not in an attribute value that
//!   names a target (`id`, `namespace`, `refid`, `resultMap`, `extends`) or on a
//!   Java identifier, the answer is empty without parsing anything;
//! * **facts memo** — the parsed facts are kept for eight documents keyed by
//!   `(path, version, text.len())`, so a repeated request for the same version
//!   answers O(1) instead of re-reading the file.

use std::collections::VecDeque;
use std::sync::{Arc, Mutex, OnceLock};

use crate::indexer::scan::{self, Positions};
use crate::indexer::{JavaFacts, XmlFacts, index_java, index_xml};
use openidea_plugin::providers::{Document, Providers};
use openidea_plugin::{Location, Position, Range};

pub const SETTING: &str = "nav.enabled";
/// The gutter markers have their own switch, on by default like IntelliJ. The
/// host draws them from the document indexer's `Edges.markers`; this switch is
/// read while indexing (`indexer::DocumentIndexer`), so it takes effect on the
/// next index of a file.
pub const MARKERS_SETTING: &str = "nav.showLineMarkers";
/// Draw the navigation icons from the plugin's own scan instead of waiting for
/// the counterpart file to be indexed into the host's graph. On by default: the
/// host's indexing pass is bounded by a 31 s timer floor on a large project
/// (T-D308 §0.2), and an icon that appears with the editor costs one text scan.
pub const LOCAL_MARKERS_SETTING: &str = "nav.localMarkers";

/// True when the plugin draws the navigation icons itself. The indexer then
/// publishes no `Edges.markers` for the host to draw (see
/// [`crate::indexer::DocumentIndexer`]); turning the switch off restores the
/// host-drawn markers unchanged.
pub fn local_markers() -> bool {
    super::setting_on(LOCAL_MARKERS_SETTING)
}

/// Ask the host to ask again for line markers: one project-relative file, or
/// every declared language when `path` is `None` (API 1.24,
/// `editor.refresh-line-markers`, `Project::refresh_line_markers`).
///
/// Left **uncalled on purpose** — the marker chain in this module's doc is why,
/// not a missing hook:
///
/// * The host takes the request only from a plugin that declares a
///   `line-markers` provider: `crates/ide-host/src/plugins/api/mod.rs` answers
///   `Invalid("the plugin declares no line-markers provider")` when
///   `languages_for(ProviderKind::LineMarkers, Some(plugin))` is empty, and
///   `plugin.toml` declares `gutter-actions` (the preview and jump buttons) plus
///   `definition`, never `line-markers`. e4a8bf3 dropped that provider on
///   purpose: a marker computed inside the plugin on every editor render is what
///   ran past the 500 ms editor budget while a project was still indexing.
/// * Nothing the gutter shows can go stale because another file finished
///   indexing. With `nav.localMarkers` on (the default) every icon is a function
///   of this document's own text (`providers::gutter`), memoised per
///   `(path, version, len)`. With it off the host draws the document indexer's
///   `Edges.markers` from its own graph, which the host resolves itself — a
///   marker request never calls the plugin.
///
/// So a call from here would be a guaranteed `Invalid` in the host today. This
/// stays as the one place a future lane that declares a `line-markers` provider
/// again wires to the moment its cache changes; the guard test below fails as
/// soon as such a provider is declared. A caller's background path is never
/// failed by it: no invoking project, or a host that refuses the request,
/// answers `false`.
pub fn refresh_line_markers(path: Option<&str>) -> bool {
    let Some(project) = openidea_plugin::host::invoking_project() else {
        return false;
    };
    project.refresh_line_markers(path).is_ok()
}

/// True when mapper↔XML navigation is on at all (`nav.enabled`, default on).
///
/// The document indexer reads it while indexing: with navigation off there is
/// nothing for the host's graph to draw or to jump to, so it publishes no
/// markers and the indexer only does the work the host still needs
/// (`definition` answers nothing either, see [`Providers::definition`]).
pub fn enabled() -> bool {
    super::setting_on(SETTING)
}

/// The identity of one parse.
///
/// `version` is the host's document version, so an edit invalidates the entry;
/// `len` guards a host that hands over new text without bumping the version: a
/// different length can never be the same document. The language is part of the
/// key so an `.xml` and a `.java` of the same path length cannot collide.
#[derive(Clone, PartialEq, Eq)]
struct FactsKey {
    path: String,
    version: u64,
    len: usize,
    java: bool,
}

/// How many documents keep their facts. Eight covers the editors a user has open
/// at once without letting the cache grow with the project.
const FACTS_CAPACITY: usize = 8;

fn facts_key(doc: &Document, java: bool) -> FactsKey {
    FactsKey {
        path: doc.path.clone(),
        version: doc.version,
        len: doc.text.len(),
        java,
    }
}

/// Most-recent-first facts cache.
type FactsStore<T> = Mutex<VecDeque<(FactsKey, Arc<T>)>>;

static XML_FACTS: OnceLock<FactsStore<XmlFacts>> = OnceLock::new();
static JAVA_FACTS: OnceLock<FactsStore<JavaFacts>> = OnceLock::new();

fn xml_store() -> &'static FactsStore<XmlFacts> {
    XML_FACTS.get_or_init(|| Mutex::new(VecDeque::new()))
}

fn java_store() -> &'static FactsStore<JavaFacts> {
    JAVA_FACTS.get_or_init(|| Mutex::new(VecDeque::new()))
}

/// The facts parsed for `key`, reusing the entry already there or calling
/// `parse` once and storing the result.
fn memoized<T>(store: &'static FactsStore<T>, key: FactsKey, parse: impl FnOnce() -> T) -> Arc<T> {
    {
        let Ok(mut entries) = store.lock() else {
            return Arc::new(parse());
        };
        if let Some(index) = entries.iter().position(|(known, _)| *known == key) {
            let (_, facts) = entries.remove(index).expect("the index just matched");
            entries.push_front((key, Arc::clone(&facts)));
            return facts;
        }
    }
    let facts = Arc::new(parse());
    if let Ok(mut entries) = store.lock() {
        entries.retain(|(known, _)| *known != key);
        entries.push_front((key, Arc::clone(&facts)));
        while entries.len() > FACTS_CAPACITY {
            entries.pop_back();
        }
    }
    facts
}

fn xml_facts(doc: &Document) -> Arc<XmlFacts> {
    let key = facts_key(doc, false);
    memoized(xml_store(), key, || index_xml(&doc.path, &doc.text))
}

fn java_facts(doc: &Document) -> Arc<JavaFacts> {
    let key = facts_key(doc, true);
    memoized(java_store(), key, || index_java(&doc.path, &doc.text))
}

impl Providers for crate::Main {
    fn definition(&mut self, doc: &Document, at: Position) -> Vec<Location> {
        if !super::setting_on(SETTING) {
            return Vec::new();
        }
        definition_in(doc, at)
    }

    /// A-30: `#{}` parameter names, SQL keywords and entity columns inside
    /// mapper XML. No switch of its own — completion is an editor affordance
    /// like the gutter icon, and a settings key would have to live in
    /// `src/settings.rs`, which this lane does not own.
    fn completion(
        &mut self,
        doc: &Document,
        at: Position,
        _trigger: Option<&str>,
    ) -> Vec<openidea_plugin::providers::CompletionItem> {
        super::completion::completion_in(doc, at)
    }
}

/// Every target the document at `at` has: the same-document references first,
/// then whatever the in-process indexes know about the counterpart file.
pub fn definition_in(doc: &Document, at: Position) -> Vec<Location> {
    let Some(offset) = openidea_plugin::text::offset(&doc.text, at) else {
        return Vec::new();
    };
    if super::is_xml(&doc.path) {
        if !xml_position_matters(&doc.text, offset) {
            return Vec::new();
        }
        let facts = xml_facts(doc);
        xml_definition(doc, offset, &facts)
    } else if super::is_java(&doc.path) {
        if !java_position_matters(&doc.text, offset) {
            return Vec::new();
        }
        let facts = java_facts(doc);
        java_definition(doc, at, &facts)
    } else {
        Vec::new()
    }
}

/// The attributes whose value `definition` can turn into a target: the root
/// namespace, a statement `id`, an `include refid`, and the three `resultMap`
/// spellings (`resultMap=`, `extends=`).
const XML_TARGET_ATTRS: [&str; 5] = ["id", "namespace", "refid", "resultMap", "extends"];

/// True when `b` can be part of an XML attribute name.
fn name_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'.' | b':')
}

/// What the caret sits on inside a start tag: the tag's own name, or the name of
/// one of its attributes (A-02).
///
/// The reference's handler answers on three positions of the same line — the tag
/// name (`select` in `<select …>`), the `id=` attribute name, and the value — and
/// so does this module now. Values are found by [`quoted_value`]; the two name
/// positions are found here.
#[derive(Clone, Copy, PartialEq, Eq)]
enum TagToken<'a> {
    /// The `select` of `<select id="…">` (also of `</select>`).
    Name(&'a str),
    /// The `id` of `id="…"`.
    Attr(&'a str),
}

/// The name token under `offset`, when the caret is on one.
///
/// One forward pass over the start tag that encloses the caret: `<`, the name, then
/// `name [=] value` pairs. A caret inside a value, on `=`, or in text content is
/// `None` — the value branch of [`xml_definition`] owns those.
fn tag_token(text: &str, offset: usize) -> Option<TagToken<'_>> {
    let bytes = text.as_bytes();
    if offset == 0 || offset > bytes.len() {
        return None;
    }
    // The `<` that opens the tag the caret is in; a `>` on the way back means the
    // caret is in text content or past the tag.
    let mut lt = offset;
    while lt > 0 {
        match bytes[lt - 1] {
            b'<' => {
                lt -= 1;
                break;
            }
            b'>' => return None,
            _ => lt -= 1,
        }
    }
    if bytes.get(lt) != Some(&b'<') {
        return None;
    }
    let mut i = lt + 1;
    if bytes.get(i) == Some(&b'/') {
        // A closing tag holds only the name.
        i += 1;
    }
    let name_start = i;
    while i < bytes.len() && name_byte(bytes[i]) {
        i += 1;
    }
    if name_start == i {
        // `<!DOCTYPE` / `<!--` / `<?xml`: no name token to answer on.
        return None;
    }
    if offset < i {
        return Some(TagToken::Name(&text[name_start..i]));
    }
    loop {
        while i < bytes.len() && (bytes[i].is_ascii_whitespace() || bytes[i] == b'/') {
            i += 1;
        }
        if i >= bytes.len() || bytes[i] == b'>' {
            return None;
        }
        let attr_start = i;
        while i < bytes.len() && name_byte(bytes[i]) {
            i += 1;
        }
        if attr_start == i {
            // A stray quote: nothing addressable left in this tag.
            return None;
        }
        if offset < i {
            return Some(TagToken::Attr(&text[attr_start..i]));
        }
        // Past a whole value, so the loop can look for the next attribute.
        while i < bytes.len() && bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        if bytes.get(i) == Some(&b'=') {
            i += 1;
            while i < bytes.len() && bytes[i].is_ascii_whitespace() {
                i += 1;
            }
            match bytes.get(i) {
                Some(&quote) if quote == b'"' || quote == b'\'' => {
                    i += 1;
                    while i < bytes.len() && bytes[i] != quote {
                        i += 1;
                    }
                    i += 1;
                }
                _ => {
                    // An unquoted value runs to whitespace or `>`.
                    while i < bytes.len() && !bytes[i].is_ascii_whitespace() && bytes[i] != b'>' {
                        i += 1;
                    }
                }
            }
        }
        if offset < i {
            // Inside a value (or on its `=`): the value branch's business.
            return None;
        }
    }
}

/// True when the token under the caret names a target [`xml_definition`] answers.
///
/// A statement's tag name speaks for its `id`, and a target attribute's name for
/// its value: the reference offers Ctrl+B on all three positions of the line.
fn token_matters(token: TagToken<'_>) -> bool {
    match token {
        TagToken::Name(name) => crate::indexer::StatementKind::from_tag(name).is_some(),
        TagToken::Attr(name) => XML_TARGET_ATTRS.contains(&name),
    }
}

/// The attribute name written before `=` at `eq`, when it is one of
/// [`XML_TARGET_ATTRS`].
fn target_name_before_eq(bytes: &[u8], eq: usize) -> bool {
    let mut i = eq;
    while i > 0 && bytes[i - 1].is_ascii_whitespace() {
        i -= 1;
    }
    let end = i;
    while i > 0 && name_byte(bytes[i - 1]) {
        i -= 1;
    }
    let name = &bytes[i..end];
    XML_TARGET_ATTRS
        .iter()
        .any(|known| known.as_bytes() == name)
}

/// True when the quote at `open` opens the value of a target attribute.
fn target_name_before_quote(bytes: &[u8], open: usize) -> bool {
    let mut i = open;
    while i > 0 && bytes[i - 1].is_ascii_whitespace() {
        i -= 1;
    }
    if i == 0 || bytes[i - 1] != b'=' {
        // A closing quote from an earlier value: the caret sits between
        // attributes, not inside one.
        return false;
    }
    target_name_before_eq(bytes, i - 1)
}

/// The caret inside a quoted value that starts at `open`.
fn quoted_value(bytes: &[u8], open: usize, offset: usize) -> bool {
    let quote = bytes[open];
    let mut i = offset;
    while let Some(&byte) = bytes.get(i) {
        if byte == b'<' || byte == b'>' {
            return false;
        }
        if byte == quote {
            // `i == offset` is the closing quote itself: `scan` ends the value
            // before it, so the caret answers nothing.
            return i > offset && target_name_before_quote(bytes, open);
        }
        i += 1;
    }
    false
}

/// True when the caret at `offset` sits inside a value `definition` reads.
///
/// Pure and allocation-free: walking back to the opening delimiter costs one
/// attribute, and the forward check one value. A false positive only costs the
/// parse the memo would have paid anyway; a false negative would lose a jump, so
/// the walk is deliberately permissive about what it does not recognise (text
/// content that happens to spell `id='…'` still parses).
fn xml_position_matters(text: &str, offset: usize) -> bool {
    let bytes = text.as_bytes();
    if offset == 0 || offset > bytes.len() {
        return false;
    }
    // The tag's own name and a target attribute's name answer too (A-02), so the
    // parse is worth it there as well.
    if tag_token(text, offset).is_some_and(token_matters) {
        return true;
    }
    let mut i = offset;
    while i > 0 {
        match bytes[i - 1] {
            b'"' | b'\'' => return quoted_value(bytes, i - 1, offset),
            b'=' => return target_name_before_eq(bytes, i - 1),
            // The caret is in text content or before the tag: no attribute value
            // can reach it.
            b'<' | b'>' => return false,
            _ => i -= 1,
        }
    }
    false
}

/// True when the caret sits on a Java token.
///
/// `index_java` answers for a `@ResultMap("…")` string and for method names, so
/// whitespace, brackets and dots never carry a target. Stray quotes are left
/// alone (a result-map id can hold any character), because a false positive only
/// costs one parse.
fn java_position_matters(text: &str, offset: usize) -> bool {
    let Some(rest) = text.get(offset..) else {
        return false;
    };
    let Some(byte) = rest.chars().next() else {
        return false;
    };
    !byte.is_whitespace()
        && !matches!(
            byte,
            '<' | '>' | '=' | '"' | '\'' | '(' | ')' | '{' | '}' | '[' | ']' | ';' | ',' | '.'
        )
}

fn location(doc: &Document, range: Range) -> Location {
    Location {
        path: doc.path.clone(),
        range,
    }
}

/// A target inside another file: the index gives the symbol's own line and
/// UTF-16 column, so the caret lands on the name rather than the line start.
fn other_file(path: &str, line: u32, character: u32) -> Location {
    let position = Position::new(line, character);
    Location {
        path: path.into(),
        range: Range::new(position, position),
    }
}

/// The interface methods `namespace.statementId` names, across the project.
fn method_targets(namespace: Option<&crate::indexer::Named>, id: &str) -> Vec<Location> {
    let Some(namespace) = namespace else {
        return Vec::new();
    };
    crate::indexer::java_methods()
        .resolve_statement(&namespace.name, id)
        .into_iter()
        .map(|hit| other_file(&hit.file, hit.line, hit.character))
        .collect()
}

/// The type declarations `namespace` names, across the project.
fn class_targets(namespace: &str) -> Vec<Location> {
    crate::indexer::java_methods()
        .class_location(namespace)
        .into_iter()
        .map(|hit| other_file(&hit.file, hit.line, hit.character))
        .collect()
}

/// The statements `namespace.id` names, across the project.
fn statement_targets(namespace: &str, id: &str) -> Vec<Location> {
    crate::indexer::xml_statements()
        .lookup(namespace, id)
        .into_iter()
        .map(|hit| other_file(&hit.file, hit.line, hit.character))
        .collect()
}

fn inside(attr: &scan::Attr<'_>, offset: usize) -> bool {
    attr.value_start <= offset && offset < attr.value_end
}

fn xml_definition(doc: &Document, offset: usize, facts: &XmlFacts) -> Vec<Location> {
    let text = &doc.text;
    let elements = scan::elements(text);
    let mut out = Vec::new();
    // The tag name and the attribute *names* of a statement line answer as well
    // (A-02): the reference's handler resolves all three positions to the same
    // target, so a caret on `select` or on `id=` jumps exactly where a caret
    // inside `id="…"` does. The value branches below own everything else, and the
    // two sets of positions never overlap.
    if let Some(token) = tag_token(text, offset)
        && token_matters(token)
        && let Some(element) = elements
            .iter()
            .find(|element| element.start <= offset && offset < element.content_start)
    {
        name_token_target(doc, facts, element, token, &mut out);
    }
    for element in &elements {
        // The root `<mapper namespace="…">` names the interface: the jump the
        // reference's root marker offers, and the only one a method-less
        // mapper still has.
        if element.name == "mapper"
            && let Some(namespace) = value_at(element, "namespace", offset)
        {
            for target in class_targets(namespace) {
                push_target(&mut out, target);
            }
        }
        match element.name {
            "include" => {
                if let Some(referenced) = value_at(element, "refid", offset)
                    && let Some(fragment) = facts.local_fragment(referenced)
                {
                    out.push(location(doc, fragment.range));
                }
            }
            "resultMap" => {
                for name in ["extends", "resultMap"] {
                    if let Some(referenced) = value_at(element, name, offset)
                        && let Some(result_map) = facts.local_result_map(referenced)
                    {
                        out.push(location(doc, result_map.range));
                    }
                }
            }
            "association" | "collection" | "case" => {
                if let Some(referenced) = value_at(element, "resultMap", offset)
                    && let Some(result_map) = facts.local_result_map(referenced)
                {
                    out.push(location(doc, result_map.range));
                }
            }
            other => {
                let is_statement = crate::indexer::StatementKind::from_tag(other).is_some();
                if !is_statement {
                    continue;
                }
                if let Some(referenced) = value_at(element, "resultMap", offset)
                    && let Some(result_map) = facts.local_result_map(referenced)
                {
                    out.push(location(doc, result_map.range));
                }
                // `id` names the interface method that runs the statement. The
                // Java side may live in another module, so the index decides.
                if let Some(id) = value_at(element, "id", offset) {
                    for target in method_targets(facts.namespace.as_ref(), id) {
                        push_target(&mut out, target);
                    }
                }
            }
        }
    }
    out
}

/// What the tag name / attribute name under the caret names (A-02).
///
/// A statement's tag name stands for its own `id`; an attribute name stands for
/// that attribute's value. Both resolve through the same rules the value branch
/// uses, so the caret position never changes *where* the jump goes — only which
/// character the reader had to hit.
fn name_token_target(
    doc: &Document,
    facts: &XmlFacts,
    element: &scan::Element<'_>,
    token: TagToken<'_>,
    out: &mut Vec<Location>,
) {
    let (attr_name, value) = match token {
        // The tag name speaks for the statement's id (`<select id="findById">`).
        TagToken::Name(_) => ("id", element.attr("id").map(|attr| attr.value)),
        // The attribute name speaks for its own value.
        TagToken::Attr(name) => (name, element.attr(name).map(|attr| attr.value)),
    };
    let Some(value) = value.map(str::trim).filter(|value| !value.is_empty()) else {
        return;
    };
    match attr_name {
        // The root `<mapper namespace>` names the interface.
        "namespace" => {
            for target in class_targets(value) {
                push_target(out, target);
            }
        }
        // `include refid` names a fragment of this document.
        "refid" => {
            if let Some(fragment) = facts.local_fragment(value) {
                out.push(location(doc, fragment.range));
            }
        }
        "resultMap" | "extends" => {
            if let Some(result_map) = facts.local_result_map(value) {
                out.push(location(doc, result_map.range));
            }
        }
        // A statement's `id` names the interface method that runs it. Any other
        // element's `id` (`<sql>`, `<resultMap>`) has no cross-file counterpart.
        "id" if crate::indexer::StatementKind::from_tag(element.name).is_some() => {
            for target in method_targets(facts.namespace.as_ref(), value) {
                push_target(out, target);
            }
        }
        _ => {}
    }
}

/// The value of attribute `name` when the caret sits in it.
fn value_at<'a>(element: &scan::Element<'a>, name: &str, offset: usize) -> Option<&'a str> {
    let attr = element.attr(name)?;
    inside(attr, offset).then_some(attr.value)
}

fn java_definition(doc: &Document, at: Position, facts: &JavaFacts) -> Vec<Location> {
    let mut out = Vec::new();
    // The interface's own name is the mapper XML's namespace (A-02): the class
    // row jumps to the root `<mapper>` of the file that declares it, which is the
    // one target a mapper with no statement still has.
    if let Some(type_name) = &facts.type_name
        && contains(&type_name.range, at)
        && let Some(fqn) = facts.fqn.as_deref()
    {
        let xml = crate::indexer::xml_statements();
        for file in xml.files_for_namespace(fqn) {
            push_target(&mut out, other_file(file, 0, 0));
        }
        drop(xml);
    }
    for method in &facts.methods {
        for reference in &method.result_maps {
            if contains(&reference.range, at) {
                // `@ResultMap("x")` → the `@Results(id = "x")` in this file.
                for other in &facts.methods {
                    for id in &other.result_ids {
                        if id.name == reference.name {
                            out.push(location(doc, id.range));
                        }
                    }
                }
            }
        }
        if contains(&method.name.range, at) {
            // The method name names the statement it runs, in a mapper XML of
            // this project.
            if let Some(fqn) = facts.fqn.as_deref() {
                for target in statement_targets(fqn, &method.name.name) {
                    push_target(&mut out, target);
                }
            }
        }
    }
    out
}

/// Appends `target` unless the same path and range is already answered.
fn push_target(out: &mut Vec<Location>, target: Location) {
    let same = out
        .iter()
        .any(|known| known.path == target.path && known.range == target.range);
    if !same {
        out.push(target);
    }
}

fn contains(range: &Range, at: Position) -> bool {
    range.start <= at && at < range.end
}

/// UTF-16 range of a byte span, for callers that keep offsets.
pub fn range_of(text: &str, start: usize, end: usize) -> Range {
    let mut positions = Positions::new(text);
    positions.range(start, end)
}

#[cfg(test)]
mod tests {
    use super::*;
    use openidea_plugin::mock::MockHost;
    use openidea_plugin::providers::Document;

    const XML: &str = "<mapper namespace=\"com.acme.UserMapper\">\n  <sql id=\"cols\">id, name</sql>\n  <select id=\"findById\" resultMap=\"BaseMap\">\n    select <include refid=\"cols\"/> from t_user\n  </select>\n  <resultMap id=\"BaseMap\" type=\"com.acme.User\">\n    <id column=\"id\" property=\"id\"/>\n  </resultMap>\n</mapper>";

    /// The interface the XML namespace names, indexed so statement/root
    /// markers have a jump target.
    const JAVA: &str = "package com.acme;
public interface UserMapper {
  User findById(int id);
}
";

    fn index_java() {
        crate::indexer::clear_indexes();
        crate::indexer::index_source("/p/mapper/UserMapper.java", JAVA);
    }

    fn doc(text: &str) -> Document {
        Document {
            path: "/p/mapper/UserMapper.xml".into(),
            language: "xml".into(),
            version: 1,
            text: text.into(),
        }
    }

    fn at(text: &str, needle: &str) -> Position {
        let offset = text.find(needle).expect("needle in text") + 1;
        openidea_plugin::text::position(text, offset)
    }

    #[test]
    fn the_setting_defaults_to_on_and_an_explicit_false_turns_it_off() {
        // The global indexes are process-wide; other tests clear them.
        let _guard = crate::views::test_state_lock();
        // Nothing is stored: the schema default (`nav.enabled = true`) answers.
        let _host = MockHost::install();
        index_java();
        let mut plugin = crate::Main;
        let document = doc(XML);
        assert_eq!(
            Providers::definition(&mut plugin, &document, at(XML, "cols\"/>")).len(),
            1,
            "navigation is on by default"
        );

        // An explicit `false` in the settings store wins over the default.
        let host = MockHost::install();
        host.set_setting(SETTING, "false");
        let mut plugin = crate::Main;
        assert!(Providers::definition(&mut plugin, &document, at(XML, "cols\"/>")).is_empty());
    }

    #[test]
    fn definition_resolves_includes_and_result_maps() {
        let _guard = crate::views::test_state_lock();
        let host = MockHost::install();
        host.set_setting(SETTING, "true");
        let mut plugin = crate::Main;
        let document = doc(XML);

        let include = Providers::definition(&mut plugin, &document, at(XML, "cols\"/>"));
        assert_eq!(include.len(), 1);
        assert_eq!(
            &XML.lines().nth(1).unwrap()[include[0].range.start.character as usize..][..4],
            "cols"
        );

        let result_map = Providers::definition(&mut plugin, &document, at(XML, "BaseMap\">"));
        assert_eq!(result_map.len(), 1);
        assert_eq!(result_map[0].range.start.line, 5);

        // The root namespace jumps to the interface.
        index_java();
        let root = Providers::definition(&mut plugin, &document, at(XML, "com.acme.UserMapper"));
        assert_eq!(root.len(), 1);
        assert_eq!(root[0].path, "/p/mapper/UserMapper.java");

        // A position that names neither a reference nor a target answers nothing.
        // (The `resultMap` attribute's *name* now answers too — A-02 — so the
        // negative probe has to be text content.)
        let nowhere = Providers::definition(&mut plugin, &document, at(XML, "from t_user"));
        assert!(nowhere.is_empty());
    }

    #[test]
    fn a_sqlmap_fragment_reference_resolves_inside_the_document() {
        // A-05: an iBatis 2 `<sqlMap>` is the same document shape, so `include
        // refid` keeps its local jump. (The iBatis goto handlers and the XML
        // reference contributions are deliberately out of this lane.)
        let _guard = crate::views::test_state_lock();
        let host = MockHost::install();
        host.set_setting(SETTING, "true");
        let mut plugin = crate::Main;
        let text = "<sqlMap namespace=\"User\">\n  <sql id=\"cols\">id, name</sql>\n  <select id=\"one\">select <include refid=\"cols\"/> from t_user</select>\n</sqlMap>";
        let document = Document {
            path: "/p/sqlmap/User.xml".into(),
            language: "xml".into(),
            version: 1,
            text: text.into(),
        };
        let found = Providers::definition(&mut plugin, &document, at(text, "cols\"/>"));
        assert_eq!(found.len(), 1, "{found:?}");
        assert_eq!(found[0].range.start.line, 1, "the `<sql id=\"cols\">` row");
    }

    #[test]
    fn definition_answers_on_a_statement_tag_name_and_on_an_id_attribute_name() {
        // A-02: the reference offers Ctrl+B on three positions of one statement
        // line — the tag name, the `id=` name and the `id` value. All three jump
        // to the interface method the statement's id names.
        let _guard = crate::views::test_state_lock();
        let host = MockHost::install();
        host.set_setting(SETTING, "true");
        index_java();
        let mut plugin = crate::Main;
        let document = doc(XML);
        let method_line = 2;

        for (needle, what) in [
            ("<select", "the tag name"),
            ("id=\"findById\"", "the id attribute name"),
            ("findById\"", "the id value"),
        ] {
            let found = Providers::definition(&mut plugin, &document, at(XML, needle));
            assert_eq!(found.len(), 1, "{what}: {found:?}");
            assert_eq!(found[0].path, "/p/mapper/UserMapper.java", "{what}");
            assert_eq!(found[0].range.start.line, method_line, "{what}");
        }

        // A tag that is not a statement has no cross-file counterpart, so its name
        // answers nothing (its `namespace` attribute does, but that is the value
        // branch's rule, not this one).
        assert!(
            Providers::definition(&mut plugin, &document, at(XML, "<sql")).is_empty(),
            "a `<sql>` tag name names no interface method"
        );
    }

    #[test]
    fn definition_answers_on_the_interface_name_and_opens_the_xml_root() {
        // A-02: the class row jumps to the root `<mapper>` of the file whose
        // namespace is the interface's fully qualified name — the counterpart of
        // the XML root's jump into the interface.
        let _guard = crate::views::test_state_lock();
        let host = MockHost::install();
        host.set_setting(SETTING, "true");
        crate::indexer::clear_indexes();
        crate::indexer::index_source("/p/mapper/UserMapper.java", JAVA);
        crate::indexer::index_source("/p/mapper/UserMapper.xml", XML);
        let mut plugin = crate::Main;
        let document = Document {
            path: "/p/mapper/UserMapper.java".into(),
            language: "java".into(),
            version: 1,
            text: JAVA.into(),
        };

        let found = Providers::definition(&mut plugin, &document, at(JAVA, "UserMapper {"));
        assert_eq!(found.len(), 1, "{found:?}");
        assert_eq!(found[0].path, "/p/mapper/UserMapper.xml");
        assert_eq!(
            found[0].range.start,
            Position::new(0, 0),
            "the root `<mapper>`, not a statement"
        );

        // A method name still resolves to its statement, not to the file.
        let method = Providers::definition(&mut plugin, &document, at(JAVA, "findById"));
        assert_eq!(method.len(), 1, "{method:?}");
        assert_eq!(method[0].path, "/p/mapper/UserMapper.xml");
        assert_eq!(method[0].range.start.line, 2, "the `<select>` row");
        crate::indexer::clear_indexes();
    }

    #[test]
    fn marker_keys_pair_the_statement_and_the_root_with_the_interface() {
        let _guard = crate::views::test_state_lock();
        // The gutter markers are the indexer's (`Edges.markers`); the host
        // resolves their keys against its own graph. The source side says
        // `java:<namespace>#<id>` for a statement row and `type:<namespace>`
        // for the root, and `stmt:<namespace>.<id>` from the Java side.
        let edges = crate::indexer::build_edges(&crate::indexer::Facts::Xml(
            crate::indexer::index_xml("/p/mapper/UserMapper.xml", XML),
        ));
        let keys: Vec<(&str, u32)> = edges
            .markers
            .iter()
            .map(|anchor| (anchor.key.as_str(), anchor.range.start.line))
            .collect();
        assert_eq!(
            keys,
            vec![
                ("type:com.acme.UserMapper", 0),
                ("java:com.acme.UserMapper#findById", 2),
            ],
            "root + statement row"
        );

        let java = crate::indexer::build_edges(&crate::indexer::Facts::Java(
            crate::indexer::index_java("/p/mapper/UserMapper.java", JAVA),
        ));
        let keys: Vec<(&str, u32)> = java
            .markers
            .iter()
            .map(|anchor| (anchor.key.as_str(), anchor.range.start.line))
            .collect();
        assert_eq!(
            keys,
            vec![
                ("mapper:com.acme.UserMapper", 1),
                ("stmt:com.acme.UserMapper.findById", 2),
            ],
            "interface declaration → XML root, then every method → its statement"
        );

        // Ctrl+B still resolves the result map and the fragment locally.
        let host = MockHost::install();
        host.set_setting(SETTING, "true");
        index_java();
        let mut plugin = crate::Main;
        let result_map = Providers::definition(&mut plugin, &doc(XML), at(XML, "BaseMap\">"));
        assert_eq!(result_map.len(), 1);
        assert_eq!(result_map[0].range.start.line, 5);
    }

    #[test]
    fn the_xml_prefilter_opens_only_on_target_attribute_values() {
        // The caret must be inside a value `definition` reads; anything else
        // answers empty without parsing (T-D308 §1.A).
        let text = XML;
        let inside = |needle: &str, skip: usize| {
            let at = text.find(needle).expect("needle in text") + skip;
            xml_position_matters(text, at)
        };
        assert!(inside("com.acme.UserMapper", 1), "namespace value");
        assert!(inside("cols\"/>", 1), "include refid value");
        assert!(inside("BaseMap\"", 1), "resultMap value");
        // The names answer too (A-02): a statement's tag name and a target
        // attribute's name reach the same target as the value between the quotes.
        assert!(inside("<select", 1), "the tag name");
        assert!(inside("id=\"findById\"", 0), "the id attribute name");
        assert!(inside("resultMap", 0), "the attribute name itself");
        assert!(!inside("<mapper namespace", 1), "only a statement tag name");
        // Text content, and the space between attributes, are not names.
        assert!(!inside("select <include", 2), "text content");
        assert!(!inside("\"/>", 0), "the closing quote");
        assert!(!xml_position_matters(text, 0));
        assert!(!xml_position_matters(text, text.len()));

        // Single quotes and an unquoted value are the same attribute syntax
        // `scan` accepts, so the filter must recognise them too.
        let single = "<mapper namespace='n'><select id='find'>x</select></mapper>";
        let ns = single.find("'n'").unwrap() + 1;
        assert!(xml_position_matters(single, ns));
        let unquoted = "<mapper namespace=n><select id=find>x</select></mapper>";
        let id = unquoted.find("=find").unwrap() + 3;
        assert!(xml_position_matters(unquoted, id));
        // `resultType` is not a jump target.
        let other =
            "<mapper namespace=\"n\"><select id=\"s\" resultType=\"com.X\">x</select></mapper>";
        let value = other.find("com.X").unwrap() + 1;
        assert!(!xml_position_matters(other, value));
    }

    #[test]
    fn the_java_prefilter_ignores_non_tokens() {
        let text = "public interface M {\n  int findById(int id);\n}\n";
        assert!(java_position_matters(text, text.find("findById").unwrap()));
        // Whitespace, punctuation and the end of the text are not tokens.
        assert!(!java_position_matters(text, text.find(" int ").unwrap()));
        assert!(!java_position_matters(text, text.find('{').unwrap()));
        assert!(!java_position_matters(text, text.len()));
        assert!(!java_position_matters(
            text,
            text.find("findById").unwrap() + 8
        ));
    }

    #[test]
    fn a_repeat_request_for_the_same_version_reuses_the_facts() {
        // Same length on purpose: only the fragment's id differs, so a memo hit
        // and a fresh parse are distinguishable by whether the include resolves.
        const RESOLVED: &str = r#"<mapper namespace="n">
  <sql id="fragB">a</sql>
  <select id="s"><include refid="fragB"/></select>
</mapper>"#;
        const UNRESOLVED: &str = r#"<mapper namespace="n">
  <sql id="fragA">a</sql>
  <select id="s"><include refid="fragB"/></select>
</mapper>"#;
        assert_eq!(RESOLVED.len(), UNRESOLVED.len(), "the fixture relies on it");
        let document = |text: &str, version: u64| Document {
            path: "/p/td308/MemoMapper.xml".into(),
            language: "xml".into(),
            version,
            text: text.into(),
        };
        let at = |text: &str| at(text, "fragB\"/>");

        assert_eq!(
            definition_in(&document(RESOLVED, 901), at(RESOLVED)).len(),
            1
        );
        // A fresh parse of `UNRESOLVED` finds no `fragB` definition…
        assert!(
            definition_in(&document(UNRESOLVED, 902), at(UNRESOLVED)).is_empty(),
            "a different version is parsed again"
        );
        // …while the same (path, version, len) answers from the memo.
        assert_eq!(
            definition_in(&document(UNRESOLVED, 901), at(UNRESOLVED)).len(),
            1,
            "the cached facts answered"
        );
    }

    #[test]
    fn java_result_map_reference_finds_the_results_id() {
        let host = MockHost::install();
        host.set_setting(SETTING, "true");
        let mut plugin = crate::Main;
        let text = "package a;\npublic interface M {\n  @Results(id = \"m1\") @ResultMap(\"m1\")\n  java.util.List<X> all();\n}\n";
        let document = Document {
            path: "/p/M.java".into(),
            language: "java".into(),
            version: 1,
            text: text.into(),
        };
        let inside_result_map =
            openidea_plugin::text::position(text, text.rfind("m1").unwrap() + 1);
        let found = Providers::definition(&mut plugin, &document, inside_result_map);
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].range.start.line, 2);
    }

    #[test]
    fn a_non_mapper_document_answers_nothing_even_when_enabled() {
        let host = MockHost::install();
        host.set_setting(SETTING, "true");
        let mut plugin = crate::Main;
        let document = Document {
            path: "/p/pom.xml".into(),
            language: "xml".into(),
            version: 1,
            text: "<project><select id=\"x\"/></project>".into(),
        };
        assert!(Providers::definition(&mut plugin, &document, Position::new(0, 5)).is_empty());
        let edges = crate::indexer::build_edges(&crate::indexer::Facts::Xml(
            crate::indexer::index_xml(&document.path, &document.text),
        ));
        assert!(edges.markers.is_empty(), "非 mapper 文档不出标记");
    }

    #[test]
    fn the_line_marker_refresh_forwards_the_path_and_never_fails_a_caller() {
        let _guard = crate::views::test_state_lock();
        const XML_PATH: &str = "src/main/resources/mapper/UserMapper.xml";
        // No invoking project (a windowless call, a timer before a window):
        // answers false and asks the host nothing, instead of panicking.
        let host = MockHost::install();
        host.set_project_root(None);
        assert!(!refresh_line_markers(Some(XML_PATH)));
        assert!(host.line_marker_refreshes().is_empty());

        // With a project in hand the path is forwarded once, verbatim, and
        // `None` asks for every declared language (API 1.24).
        let host = MockHost::install();
        host.set_project_root(Some("/project"));
        assert!(refresh_line_markers(Some(XML_PATH)));
        assert!(refresh_line_markers(None));
        assert_eq!(
            host.line_marker_refreshes(),
            [
                ("/project".to_string(), Some(XML_PATH.to_string())),
                ("/project".to_string(), None),
            ]
        );
    }

    #[test]
    fn no_line_markers_provider_is_declared_so_the_refresh_has_no_trigger() {
        // The reason `refresh_line_markers` is left uncalled: the host refuses
        // the request from a plugin that declares no `line-markers` provider,
        // and this manifest declares `gutter-actions` instead. A lane that adds
        // the provider has to wire the refresh up and update `refresh_line_markers`'s
        // doc comment; this guard is what tells it so.
        let manifest = include_str!("../../plugin.toml");
        assert!(
            !manifest.contains("\"line-markers\""),
            "plugin.toml 现在声明了 line-markers provider：把 nav::refresh_line_markers \
             接到该 provider 缓存变化的时机（并更新它的注释），或者删掉这个薄封装"
        );
    }
}
