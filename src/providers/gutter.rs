//! Gutter preview buttons (`gutter-actions`).
//!
//! The IntelliJ edition draws a preview icon next to every `<select|insert|
//! update|delete>` of a mapper and next to every wrapper chain (its
//! `SqlGutterLineMarkerProvider` + `WrapperAnchorDetector`) and opens
//! `SqlPreviewDialog` on click. OpenIDEA has no plugin modal dialog, so a button
//! runs `preview-sql` instead, which lands on the preview tab of the `sqlv-logs`
//! tool window — the same render, a different shell.
//!
//! The provider is a text scan, nothing else: the host hands over the current
//! document (with unsaved edits) and this module reads it once, in document
//! order. No file is opened, no index is built, so the call stays inside the
//! editor-provider budget even on a large file.
//!
//! Two languages, three anchor rules — the reference keeps them in three
//! providers as well:
//!
//! | document | anchor | argument |
//! | --- | --- | --- |
//! | mapper XML | every statement's start tag | `<path>#<id>` |
//! | iBatis `<sqlMap>` | the same rows (plus `<statement>`/`<procedure>`) | `<path>#<id>` |
//! | Java | `@Select` family annotation, and every wrapper chain root | `<path>@<offset>` |
//! | Java | a mapper interface's method row (A-01) | `<path>@<offset>`, `mapper-preview` |
//!
//! The method row carries **two** buttons: the preview (`mapper-preview`, which
//! renders the XML statement the method runs, else its annotation, else its
//! Wrapper chain) and the jump (`mapper-goto`). One gutter action can only run
//! one command, so the pair is two markers on one line — which the host already
//! draws for a mapper XML statement row (`iconArea.ts` sizes the column for the
//! most icons on a line). Preview comes first: the reference keeps "preview left,
//! jump right", and same-line actions are drawn in the order returned here.
//!
//! The Java argument carries a **byte offset**, not a line: the command resolves
//! the statement whose span contains it, which is the same rule the caret path
//! uses. A line would have to be re-read as UTF-16 columns and would break the
//! moment the file changed under an open editor.
//!
//! `gutter-actions` has to be declared for both languages in `plugin.toml` (see
//! `docs/registration/L35a.md`); without the declaration the host never calls
//! this function.

use std::collections::VecDeque;
use std::sync::{Arc, Mutex, OnceLock};

use openidea_plugin::language_features::{Document, GutterAction, LanguageFeatures};

/// The command a button runs (matches `[[contributes.commands]] id`).
pub const COMMAND: &str = "preview-sql";

/// The command a mapper interface method row's preview button runs (A-01).
///
/// It is a second command rather than an argument of [`COMMAND`] because the SQL
/// of a method is not a piece of text the generic preview can find: it is the
/// `<select>` the method's id names in the project's mapper XML, or its
/// annotation, or its Wrapper chain — a resolution that needs the project index.
pub const METHOD_COMMAND: &str = crate::commands::mapper_preview::ID;

/// The package icon the button draws. It is declared under
/// `[[contributes.markerIcons]]` so the host validates and ships it; gutter
/// icons accept declared marker SVG paths.
pub const ICON: &str = "icons/sqlGutter.svg";

/// The i18n key of the tooltip for a mapper statement.
pub const TOOLTIP_KEY: &str = "preview.gutter.tooltip";

/// The i18n key of the tooltip for a wrapper chain (the reference's
/// `gutter.tooltip`, which says "…of this Wrapper").
pub const WRAPPER_TOOLTIP_KEY: &str = "preview.gutter.wrapper.tooltip";

/// The i18n key of the tooltip for an annotated statement.
pub const ANNOTATION_TOOLTIP_KEY: &str = "preview.gutter.annotation.tooltip";

/// The two navigation icons (T-D308 §1.C): a mapper XML statement row
/// points into the interface, a mapper interface row points into the XML. Both
/// SVGs are already declared as `[[contributes.markerIcons]]` for the host's own
/// markers, which is the only form a gutter icon may name.
pub const NAV_XML_ICON: &str = "icons/toolbar/mapperStatement.svg";
pub const NAV_JAVA_ICON: &str = "icons/toolbar/mapperMethod.svg";

/// The navigation tooltips: one per direction. They are not the previews'
/// ("Preview SQL"): an icon that jumps somewhere must not claim to render.
pub const NAV_XML_TOOLTIP_KEY: &str = "nav.gutter.xml.tooltip";
pub const NAV_JAVA_TOOLTIP_KEY: &str = "nav.gutter.java.tooltip";

/// The group switch each source answers to (UI and Actions page).
pub const WRAPPER_SETTING: &str = "ui.gutter.wrapperChain";
/// The annotation family's switch.
pub const ANNOTATION_SETTING: &str = "ui.gutter.annotation";
/// The mapper XML statements' switch.
pub const MAPPER_XML_SETTING: &str = "ui.gutter.mapperXml";

impl LanguageFeatures for crate::Main {
    fn gutter_actions(&mut self, doc: &Document) -> Vec<GutterAction> {
        // The actionable hover cards are pushed from here because this is the
        // only hook that hands the plugin the visible document (see
        // `providers::decorations`). It is independent of the gutter icons: it
        // has its own memo and its own pushed-signature gate, so a request whose
        // cards did not move costs no host call. Called first so a document
        // without icons still gets its cards refreshed.
        crate::providers::decorations::publish(doc);

        // Debug timing (`debug.timing`, off by default). The switch is read
        // and the clock started **before** any other work; on the disabled
        // path the one settings lookup below is the whole cost — no string is
        // formatted and no log line is written. The plan that added this is
        // `docs/开发计划/20261203-1620-T-冷启动gutter图标延迟-开发计划.md`.
        let timing = crate::providers::debug::enabled();
        let start = if timing {
            Some(std::time::Instant::now())
        } else {
            None
        };

        // A complete scan is memoised: the host's `gutter-actions` budget is
        // 50 ms soft / 500 ms hard and a soft timeout **drops** the result
        // (T-D305 §3). With the scan already in the memo, the next request for
        // the same document version answers O(1) instead of scanning again.
        let key = MemoKey {
            path: doc.path.clone(),
            version: doc.version,
            len: doc.text.len(),
            annotations: super::setting_on(ANNOTATION_SETTING),
            wrappers: super::setting_on(WRAPPER_SETTING),
            mapper_xml: super::setting_on(MAPPER_XML_SETTING),
            local_markers: crate::providers::nav::local_markers(),
            chinese: crate::i18n::is_chinese(),
        };
        let (actions, hit) = match memo_get(&key) {
            Some(actions) => (actions, true),
            None => {
                let actions = Arc::new(self.scan(doc));
                memo_put(key, &actions);
                ((*actions).clone(), false)
            }
        };

        if let Some(start) = start {
            crate::providers::debug::log(&format!(
                "kind=gutter path={} ver={} len={} memo={} actions={} ms={:.2}",
                doc.path,
                doc.version,
                doc.text.len(),
                if hit { "hit" } else { "miss" },
                actions.len(),
                start.elapsed().as_secs_f64() * 1000.0,
            ));
        }

        actions
    }

    /// A-12: fold regions for the statement tags of a mapper XML.
    ///
    /// Declared as a second kind in the same `[[contributes.providers]]` block
    /// as `gutter-actions` — one block per language, one kind list. The
    /// `select#id` placeholder the reference puts on a collapsed statement is
    /// **not** expressible: the SDK's `FoldRange` has no placeholder field (see
    /// `providers::folding`).
    fn folding(&mut self, doc: &Document) -> Vec<openidea_plugin::language_features::FoldRange> {
        super::folding::folding_in(doc)
    }
}

impl crate::Main {
    /// The uncached scan (the memo's value side).
    fn scan(&self, doc: &Document) -> Vec<GutterAction> {
        if doc.language == "java" || super::is_java(&doc.path) {
            // Whole-document prefilter before any other work: an annotation, a
            // wrapper chain and a mapper interface declaration are the only
            // three Java sources, so a plain class must not even pay the tooltip
            // lookups or the parse (T-D305 §3).
            let nav = crate::providers::nav::local_markers();
            let annotations = super::setting_on(ANNOTATION_SETTING);
            let wrappers = super::setting_on(WRAPPER_SETTING);
            // The method row's preview button belongs to the mapper gutter
            // family (`ui.gutter.mapperXml`); its own switch would need a
            // settings-schema entry this lane does not own.
            let method_preview = super::setting_on(MAPPER_XML_SETTING);
            let interface_icons = nav || method_preview;
            if !interface_icons && !doc.text.contains('@') && !doc.text.contains("Wrapper") {
                return Vec::new();
            }
            if !interface_icons && !annotations && !wrappers {
                return Vec::new();
            }
            // A mapper interface is a declaration; typing the keyword once is
            // cheaper than the parse that would only answer "not an interface".
            if interface_icons && !annotations && !wrappers && !doc.text.contains("interface") {
                return Vec::new();
            }
            return java_actions(&doc.path, &doc.text, &super::gutter_tooltips());
        }
        // Cheap gates first: a non-mapper XML must not even cost the locale
        // lookup the tooltip needs.
        if !super::is_xml(&doc.path) || !has_statement_root(&doc.text) {
            return Vec::new();
        }
        if !crate::providers::nav::local_markers() && !super::setting_on(MAPPER_XML_SETTING) {
            return Vec::new();
        }
        xml_actions(&doc.path, &doc.text, &super::gutter_tooltips())
    }
}

/// The identity of one complete scan.
///
/// `version` is the host's document version, so an edit invalidates the entry;
/// the three booleans are the group switches and `chinese` keeps a UI-language
/// flip from returning tooltips in the old language. `len` is a cheap guard for
/// a host that hands over a new text without bumping the version: a different
/// length can never be the same document.
#[derive(Clone, PartialEq, Eq)]
struct MemoKey {
    path: String,
    version: u64,
    len: usize,
    annotations: bool,
    wrappers: bool,
    mapper_xml: bool,
    /// The navigation icons have their own switch; a flip changes the answer
    /// for the same text.
    local_markers: bool,
    chinese: bool,
}

/// How many scans are kept. Eight covers the editors a user has open at once
/// without letting the cache grow with the project.
const MEMO_CAPACITY: usize = 8;

/// One cached scan: the identity it was produced for, and the actions shared
/// with every caller that reads the same document version.
type MemoEntry = (MemoKey, Arc<Vec<GutterAction>>);

/// The scan cache itself, most-recent-first.
type MemoStore = Mutex<VecDeque<MemoEntry>>;

fn memo() -> &'static MemoStore {
    static MEMO: OnceLock<MemoStore> = OnceLock::new();
    MEMO.get_or_init(|| Mutex::new(VecDeque::new()))
}

/// The cached actions for `key`, moved to the front so the list stays
/// most-recent-first.
fn memo_get(key: &MemoKey) -> Option<Vec<GutterAction>> {
    let mut entries = memo().lock().ok()?;
    let index = entries.iter().position(|(known, _)| known == key)?;
    let (_, actions) = entries.remove(index)?;
    let out = (*actions).clone();
    entries.push_front((key.clone(), actions));
    Some(out)
}

/// Stores `actions` for `key`, evicting the oldest entry over capacity.
fn memo_put(key: MemoKey, actions: &Arc<Vec<GutterAction>>) {
    let Ok(mut entries) = memo().lock() else {
        return;
    };
    if let Some(index) = entries.iter().position(|(known, _)| *known == key) {
        entries.remove(index);
    }
    entries.push_front((key, Arc::clone(actions)));
    while entries.len() > MEMO_CAPACITY {
        entries.pop_back();
    }
}

/// The three tooltips a document may need, in one borrow.
pub struct Tooltips {
    pub mapper: String,
    pub wrapper: String,
    pub annotation: String,
    /// Navigation icons beside the preview ones (T-D308 §1.C). They say where the
    /// icon jumps, not what it renders.
    pub nav_xml: String,
    pub nav_java: String,
}

/// Every preview button for a Java document, in document order.
///
/// Three sources feed it: annotated statements (`@Select` family), wrapper chain
/// roots, and — beside the jump icons — a mapper interface's method rows (A-01).
/// A chain inside an annotated method would otherwise draw two icons on adjacent
/// lines for one statement; the reference suppresses the chain icon there (its
/// `WrapperAnchorDetector` yields to the annotation), and so does this function.
pub(crate) fn java_actions(path: &str, text: &str, tooltips: &Tooltips) -> Vec<GutterAction> {
    let annotations_on = super::setting_on(ANNOTATION_SETTING);
    let wrappers_on = super::setting_on(WRAPPER_SETTING);
    let nav_on = crate::providers::nav::local_markers();
    // The mapper interface's method-row preview (A-01) belongs to the mapper
    // gutter family (`ui.gutter.mapperXml`): it previews a mapper statement, and
    // a switch of its own would need a settings-schema entry this lane does not
    // own. The comment in `scan` says the same thing on the prefilter side.
    let method_preview_on = super::setting_on(MAPPER_XML_SETTING);
    if !annotations_on && !wrappers_on && !nav_on && !method_preview_on {
        return Vec::new();
    }

    // The chain roots are needed for the wrapper icons and for the suppression
    // check alike, so they come first. An empty list means no annotated method
    // span is ever consulted.
    let chain_starts = if wrappers_on {
        crate::analyze::sources::wrapper_chain_starts(text)
    } else {
        Vec::new()
    };

    let statements = if annotations_on || !chain_starts.is_empty() {
        crate::analyze::sources::annotation_statements(text)
    } else {
        Vec::new()
    };

    // `annotation_end` walks the method body per statement, which is only worth
    // it when there is a chain root to suppress (T-D305 §3).
    let annotated: Vec<(usize, usize)> = if chain_starts.is_empty() {
        Vec::new()
    } else {
        statements
            .iter()
            .map(|statement| {
                (
                    statement.annotation_start,
                    crate::analyze::sources::annotation_end(text, statement),
                )
            })
            .collect()
    };

    let mut positions = crate::indexer::scan::Positions::new(text);
    let mut out: Vec<(usize, GutterAction)> = Vec::new();
    if annotations_on {
        for statement in &statements {
            let argument = format!(
                "{path}@{}",
                // The annotation's own `@` is the anchor: it is the line the
                // reference draws the icon on, and the statement span starts
                // exactly there.
                statement.annotation_start
            );
            let line = positions.at(statement.annotation_start).line;
            out.push((
                statement.annotation_start,
                GutterAction {
                    line,
                    icon: Some(ICON.to_string()),
                    tooltip: tooltips.annotation.clone(),
                    command: COMMAND.to_string(),
                    argument: Some(argument),
                },
            ));
        }
    }
    if wrappers_on {
        // Both lists are in document order and method spans do not overlap, so
        // one cursor answers "is this root inside an annotated method" instead
        // of a scan per root (T-D305 §3).
        let mut span = 0usize;
        for offset in chain_starts {
            while span < annotated.len() && annotated[span].1 <= offset {
                span += 1;
            }
            // A chain root inside an annotated method is that method's SQL: the
            // annotation icon already opens it.
            if span < annotated.len() && offset >= annotated[span].0 {
                continue;
            }
            let line = positions.at(offset).line;
            out.push((
                offset,
                GutterAction {
                    line,
                    icon: Some(ICON.to_string()),
                    tooltip: tooltips.wrapper.clone(),
                    command: COMMAND.to_string(),
                    argument: Some(format!("{path}@{offset}")),
                },
            ));
        }
    }
    if nav_on || method_preview_on {
        // Beside, not instead of, the preview icons: the host's icon area is as
        // wide as the most icons on a line (`iconArea.ts`), so one line can hold
        // both a preview button and a jump button.
        out.extend(java_mapper_actions(
            path,
            text,
            tooltips,
            nav_on,
            method_preview_on,
        ));
    }
    out.sort_by_key(|(offset, _)| *offset);
    out.into_iter().map(|(_, action)| action).collect()
}

/// The icons of a mapper interface, as `(offset, action)` pairs: a preview button
/// on every method row (A-01) and the navigation pair beside it (T-D308 §1.C).
///
/// `nav.localMarkers` is on by default and the host then publishes no
/// `Edges.markers`: the class row jumps to the mapper XML, every method row to
/// the statement that implements it and, in front of that jump, previews it. The
/// class row has no preview: the counterpart of a type is a file, not a
/// statement.
///
/// `index_java` already reads the file for the graph, and the gutter memo keeps
/// the scan for one document version, so this costs one text pass — not the
/// host's project-wide indexing pass, which on a large project takes tens of
/// seconds.
fn java_mapper_actions(
    path: &str,
    text: &str,
    tooltips: &Tooltips,
    nav_on: bool,
    preview_on: bool,
) -> Vec<(usize, GutterAction)> {
    let facts = crate::indexer::index_java(path, text);
    if !(facts.is_mapper && facts.type_kind == Some(crate::indexer::TypeKind::Interface)) {
        // Only a mapper interface has a counterpart to jump to (and statements to
        // preview); a service class would draw an icon that answers "not indexed
        // yet" for ever.
        return Vec::new();
    }
    let Some(type_name) = &facts.type_name else {
        return Vec::new();
    };
    let offsets = LineOffsets::new(text);
    let mut out = Vec::new();
    let jump = |offset: usize, line: u32| {
        (
            offset,
            GutterAction {
                line,
                icon: Some(NAV_JAVA_ICON.to_string()),
                tooltip: tooltips.nav_java.clone(),
                command: crate::commands::mapper_goto::ID.to_string(),
                argument: Some(format!("{path}@{offset}")),
            },
        )
    };
    if nav_on && let Some(offset) = offsets.byte_offset(type_name.range.start) {
        out.push(jump(offset, type_name.range.start.line));
    }
    let namespace = facts.fqn.clone().unwrap_or_default();
    for method in &facts.methods {
        let Some(offset) = offsets.byte_offset(method.name.range.start) else {
            continue;
        };
        // A-33: a method with no same-named XML statement gets **no** button —
        // preview and jump share one answer and live or die together (the
        // reference's `locateOrUnknown` rule: "方法没有同名 XML 语句 → 零图标").
        // `selectById` and the rest of the MyBatis-Plus built-ins are overridden
        // in almost every mapper; before this they carried a preview button that
        // could only ever answer "not indexed". `Unknown` (nothing indexed the
        // namespace yet) keeps the icons, so a cold start does not blink them
        // out — see `providers::statement_state`.
        let absent =
            super::statement_state(&namespace, &method.name.name) == super::StatementState::Absent;
        // An annotated method's SQL already has a preview button on the
        // annotation line; a second one on the method row would be two buttons
        // for one statement, the same rule the wrapper chains follow above. With
        // the annotation group switched off the method row stays jump-only, which
        // is exactly what that switch asks for.
        if preview_on && method.sql.is_empty() && !absent {
            out.push((
                offset,
                GutterAction {
                    line: method.line,
                    icon: Some(ICON.to_string()),
                    tooltip: tooltips.mapper.clone(),
                    command: METHOD_COMMAND.to_string(),
                    argument: Some(format!("{path}@{offset}")),
                },
            ));
        }
        if nav_on && !absent {
            out.push(jump(offset, method.line));
        }
    }
    out
}

/// Line starts, for turning a UTF-16 `Position` back into the byte offset the
/// commands take.
struct LineOffsets<'a> {
    text: &'a str,
    starts: Vec<usize>,
}

impl<'a> LineOffsets<'a> {
    fn new(text: &'a str) -> Self {
        let mut starts = vec![0];
        starts.extend(text.match_indices('\n').map(|(at, _)| at + 1));
        Self { text, starts }
    }

    /// The byte offset of `at`, or `None` for a line past the end.
    fn byte_offset(&self, at: openidea_plugin::Position) -> Option<usize> {
        let start = *self.starts.get(at.line as usize)?;
        let mut utf16 = 0u32;
        for (index, ch) in self.text[start..].char_indices() {
            if utf16 >= at.character || ch == '\n' {
                return Some(start + index);
            }
            utf16 += ch.len_utf16() as u32;
        }
        // The column is at or past the line's last character.
        Some(self.text.len())
    }
}

/// One action per mapper (or iBatis `<sqlMap>`) statement, on the line of its
/// start tag.
///
/// `path` becomes the command argument's prefix (`<path>#<id>`); `tooltip` is
/// already localised. A document without a `<mapper` or `<sqlMap` root produces
/// nothing, so a random `.xml` file costs two substring searches.
pub fn actions_for(path: &str, text: &str, tooltip: &str) -> Vec<GutterAction> {
    xml_actions(
        path,
        text,
        &Tooltips {
            mapper: tooltip.to_string(),
            wrapper: tooltip.to_string(),
            annotation: tooltip.to_string(),
            nav_xml: tooltip.to_string(),
            nav_java: tooltip.to_string(),
        },
    )
}

/// The mapper XML statements' buttons, plus the navigation icons beside them.
///
/// A statement row carries the preview button and, when `nav.localMarkers` is
/// on, the jump button on the same line; the host draws both (`iconArea.ts`
/// sizes the column for the most icons on any line). The root `<mapper>` row
/// carries only the jump to the interface.
///
/// An iBatis 2 `<sqlMap>` gets the same statement-row preview button (A-05): it
/// is the same document shape with its own tag set, and the preview argument is
/// the same `<path>#<id>` — `preview-sql` picks the renderer by the root element,
/// not by the file name. The root row gets no icon: a `<sqlMap>` namespace is an
/// iBatis name, not a Java interface, so there is nothing to jump to.
pub(crate) fn xml_actions(path: &str, text: &str, tooltips: &Tooltips) -> Vec<GutterAction> {
    let preview_on = super::setting_on(MAPPER_XML_SETTING);
    let nav_on = crate::providers::nav::local_markers();
    if !has_statement_root(text) || (!preview_on && !nav_on) {
        return Vec::new();
    }
    // `actions_for` is a public entry that does not go through `gutter_actions`;
    // the substring check above is the one gate both need. A document with no
    // statement tag may still have the root icon, so the tag scan runs only for
    // the preview side (T-D305 §3).
    if !nav_on && !has_statement_tag(text) {
        return Vec::new();
    }
    let elements = crate::indexer::scan::elements(text);
    let root = elements
        .iter()
        .find(|element| element.parent.is_none())
        .map(|element| element.name);
    // The root decides both the tag set and whether a namespace can jump: only a
    // `<mapper>` namespace names a Java type.
    let (statement_tags, mapper_root): (&[&str], bool) = match root {
        Some("mapper") => (&crate::core::xml::STATEMENT_TAGS, true),
        Some("sqlMap") => (&IBATIS_STATEMENT_TAGS, false),
        _ => return Vec::new(),
    };
    let namespace = if mapper_root {
        elements
            .iter()
            .find(|element| element.name == "mapper" && element.parent.is_none())
            .and_then(|element| element.attr("namespace"))
            .map(|attr| (attr.value.trim(), attr.value_start))
            .filter(|(name, _)| !name.is_empty())
    } else {
        None
    };
    let mut positions = crate::indexer::scan::Positions::new(text);
    let mut out: Vec<(usize, GutterAction)> = Vec::new();
    if nav_on && let Some((namespace, at)) = namespace {
        out.push((
            at,
            GutterAction {
                line: positions.at(at).line,
                icon: Some(NAV_XML_ICON.to_string()),
                tooltip: tooltips.nav_xml.clone(),
                command: crate::commands::mapper_goto::ID.to_string(),
                argument: Some(format!("{path}#{namespace}")),
            },
        ));
    }
    for element in &elements {
        if !statement_tags.contains(&element.name) {
            continue;
        }
        let Some(attr) = element.attr("id") else {
            continue;
        };
        let id = attr.value.trim();
        if id.is_empty() {
            continue;
        }
        if preview_on {
            // `element.start` is the `<` of the start tag; `Positions` walks the
            // text forward, and elements arrive in document order.
            out.push((
                element.start,
                GutterAction {
                    line: positions.at(element.start).line,
                    icon: Some(ICON.to_string()),
                    tooltip: tooltips.mapper.clone(),
                    command: COMMAND.to_string(),
                    argument: Some(format!("{path}#{id}")),
                },
            ));
        }
        if nav_on && let Some((namespace, _)) = namespace {
            let at = attr.value_start;
            out.push((
                at,
                GutterAction {
                    line: positions.at(at).line,
                    icon: Some(NAV_XML_ICON.to_string()),
                    tooltip: tooltips.nav_xml.clone(),
                    command: crate::commands::mapper_goto::ID.to_string(),
                    // The qualified id: the command needs the namespace, and the
                    // document's own may differ from what a bare id suggests.
                    argument: Some(format!("{path}#{namespace}.{id}")),
                },
            ));
        }
    }
    out.sort_by_key(|(offset, _)| *offset);
    out.into_iter().map(|(_, action)| action).collect()
}

/// The iBatis 2 `<sqlMap>` statement tags (A-05): the four MyBatis spellings plus
/// the two iBatis-only ones.
///
/// `core::ibatis::StatementKind::by_tag` is the authority on this list, but it is
/// private to `core` (another lane's directory), so the tags are repeated here.
/// A tag added there and not here would only lose its gutter button — the
/// renderer never reads this list.
pub(crate) const IBATIS_STATEMENT_TAGS: [&str; 6] = [
    "select",
    "insert",
    "update",
    "delete",
    "statement",
    "procedure",
];

/// True when the document opens a `<mapper>` or an iBatis `<sqlMap>`: the two
/// roots whose statement rows carry a preview button. One substring each keeps a
/// random `.xml` file at two `contains` calls, the same budget the `<mapper`
/// check had.
pub(crate) fn has_statement_root(text: &str) -> bool {
    text.contains("<mapper") || text.contains("<sqlMap")
}

/// True when `text` opens at least one statement tag of either family. Every entry
/// of [`crate::core::xml::STATEMENT_TAGS`] and [`IBATIS_STATEMENT_TAGS`] is
/// checked, so the gate can only skip a document that would have produced no
/// action.
fn has_statement_tag(text: &str) -> bool {
    crate::core::xml::STATEMENT_TAGS
        .iter()
        .chain(IBATIS_STATEMENT_TAGS.iter())
        .any(|tag| text.contains(&format!("<{tag}")))
}

#[cfg(test)]
mod tests {
    use super::*;

    const MAPPER: &str = r#"<mapper namespace="com.example.UserMapper">
    <select id="findById">SELECT * FROM users WHERE id = #{id}</select>
    <update id="touch">UPDATE users SET name = #{name}</update>
</mapper>"#;

    fn doc(path: &str, text: &str) -> Document {
        Document {
            path: path.to_string(),
            language: "xml".to_string(),
            version: 1,
            text: text.to_string(),
        }
    }

    #[test]
    fn providers_gutter_mapper_statements_get_one_action_each() {
        let _host = openidea_plugin::mock::MockHost::install();
        let host = openidea_plugin::mock::MockHost::install();
        preview_only(&host);
        let actions = actions_for("/project/UserMapper.xml", MAPPER, "Preview SQL");
        assert_eq!(actions.len(), 2, "{actions:?}");
        assert_eq!(actions[0].line, 1, "the <select> start tag's line");
        assert_eq!(actions[0].command, COMMAND);
        assert_eq!(
            actions[0].argument.as_deref(),
            Some("/project/UserMapper.xml#findById")
        );
        assert_eq!(actions[0].icon.as_deref(), Some(ICON));
        assert_eq!(actions[0].tooltip, "Preview SQL");
        assert_eq!(actions[1].line, 2);
        assert_eq!(
            actions[1].argument.as_deref(),
            Some("/project/UserMapper.xml#touch")
        );
    }

    #[test]
    fn providers_gutter_ignores_non_mapper_xml() {
        let _host = openidea_plugin::mock::MockHost::install();
        let actions = actions_for(
            "/project/pom.xml",
            "<project><build><plugins/></build></project>",
            "Preview SQL",
        );
        assert!(actions.is_empty());
    }

    /// An iBatis 2 document (A-05): the same statement rows under a `<sqlMap>`
    /// root, plus one iBatis-only `<statement>` row.
    const SQLMAP: &str = r#"<?xml version="1.0" encoding="UTF-8"?>
<sqlMap namespace="User">
  <sql id="cols">id, name</sql>
  <select id="selectById">SELECT * FROM t_user WHERE id = #id#</select>
  <statement id="ping">SELECT 1</statement>
</sqlMap>"#;

    #[test]
    fn providers_gutter_puts_the_preview_button_on_sqlmap_statement_rows() {
        let host = openidea_plugin::mock::MockHost::install();
        preview_only(&host);
        let actions = actions_for("/project/User.xml", SQLMAP, "Preview SQL");
        // Three rows: the `<sql>` fragment is SQL text without a statement, so it
        // is the one element the mapper family also skips.
        assert_eq!(actions.len(), 2, "{actions:?}");
        assert_eq!(actions[0].line, 3, "the `<select>` row");
        assert_eq!(actions[0].command, COMMAND);
        assert_eq!(actions[0].icon.as_deref(), Some(ICON));
        assert_eq!(
            actions[0].argument.as_deref(),
            Some("/project/User.xml#selectById"),
            "the same `<path>#<id>` a mapper statement passes"
        );
        assert_eq!(actions[1].line, 4, "the iBatis-only `<statement>` row");
        assert_eq!(
            actions[1].argument.as_deref(),
            Some("/project/User.xml#ping")
        );
    }

    #[test]
    fn providers_gutter_draws_no_jump_icon_on_a_sqlmap_root() {
        let _host = openidea_plugin::mock::MockHost::install();
        // The `<sqlMap>` namespace is an iBatis name, not a Java interface: the
        // root row carries no jump, while the statement rows keep their preview.
        let mut main = crate::Main;
        let actions = main.gutter_actions(&doc("/project/sqlmap/User.xml", SQLMAP));
        assert!(
            actions
                .iter()
                .all(|action| action.command != crate::commands::mapper_goto::ID),
            "{actions:?}"
        );
        assert!(
            actions.iter().any(|action| action.command == COMMAND),
            "{actions:?}"
        );
    }

    #[test]
    fn providers_gutter_ignores_non_xml_documents() {
        // `t()` reads the host locale, which needs an installed mock host.
        let host = openidea_plugin::mock::MockHost::install();
        preview_only(&host);
        let mut main = crate::Main;
        assert!(
            main.gutter_actions(&doc("/project/UserMapper.java", MAPPER))
                .is_empty()
        );
        assert!(
            main.gutter_actions(&doc("/project/UserMapper.xml", MAPPER))
                .len()
                == 2
        );
    }

    #[test]
    fn providers_gutter_skips_statements_without_an_id() {
        let host = openidea_plugin::mock::MockHost::install();
        preview_only(&host);
        let actions = actions_for(
            "/project/a.xml",
            r#"<mapper namespace="a"><select>SELECT 1</select><select id="ok">SELECT 2</select></mapper>"#,
            "Preview SQL",
        );
        assert_eq!(actions.len(), 1, "{actions:?}");
        assert_eq!(actions[0].argument.as_deref(), Some("/project/a.xml#ok"));
    }

    #[test]
    fn providers_gutter_tooltip_is_localised() {
        let _host = openidea_plugin::mock::MockHost::install();
        let tooltip = crate::i18n::t_in("zh-CN", TOOLTIP_KEY);
        assert_eq!(tooltip, "预览 SQL");
        let actions = actions_for("/project/UserMapper.xml", MAPPER, &tooltip);
        assert_eq!(actions[0].tooltip, "预览 SQL");
    }

    #[test]
    fn providers_gutter_handles_a_large_document_without_panicking() {
        let host = openidea_plugin::mock::MockHost::install();
        preview_only(&host);
        let mut xml = String::from("<mapper namespace=\"a\">\n");
        for index in 0..2000 {
            xml.push_str(&format!(
                "<select id=\"s{index}\">SELECT {index}</select>\n"
            ));
        }
        xml.push_str("</mapper>");
        let actions = actions_for("/project/Big.xml", &xml, "Preview SQL");
        assert_eq!(actions.len(), 2000);
        assert_eq!(actions[0].line, 1);
        assert_eq!(actions[1999].line, 2000);
        assert_eq!(
            actions[1999].argument.as_deref(),
            Some("/project/Big.xml#s1999")
        );
    }

    // Java: wrapper chains and annotated statements ----------------------

    /// A wrapper built inline, a wrapper declared then continued, and a mapper
    /// interface method — the three shapes the reference's `WrapperAnchorDetector`
    /// and `AnnotationSqlGutterLineMarkerProvider` cover.
    const SERVICE: &str = r#"package a;

interface UserMapper {
    @Select("select * from sys_user where id = #{id}")
    User findById(Long id);
}

public class UserService {
    public List<User> list(String name) {
        LambdaQueryWrapper<User> wrapper = new LambdaQueryWrapper<>();
        wrapper.eq(User::getName, name);
        wrapper.orderByDesc(User::getId);
        return mapper.selectList(wrapper);
    }

    public List<User> inline(int status) {
        return mapper.selectList(new LambdaQueryWrapper<User>().eq(User::getStatus, status));
    }
}
"#;

    /// The tooltips, without a host: `gutter_actions` reads settings, and the
    /// pure functions take the strings.
    fn tips() -> Tooltips {
        Tooltips {
            mapper: "Preview SQL".to_string(),
            wrapper: "Preview the Wrapper".to_string(),
            annotation: "Preview the annotation".to_string(),
            nav_xml: "Go to the Mapper interface".to_string(),
            nav_java: "Go to the Mapper XML".to_string(),
        }
    }

    /// `nav.localMarkers` is on by default; the preview-only tests turn it off so
    /// their counts describe the preview icons alone (the navigation icons have
    /// their own tests below).
    fn preview_only(host: &openidea_plugin::mock::MockHost) {
        host.set_setting(crate::providers::nav::LOCAL_MARKERS_SETTING, "false");
    }

    fn java_doc(text: &str) -> Document {
        Document {
            path: "/project/UserService.java".to_string(),
            language: "java".to_string(),
            version: 1,
            text: text.to_string(),
        }
    }

    #[test]
    fn providers_gutter_paints_one_icon_per_wrapper_chain_root() {
        let host = openidea_plugin::mock::MockHost::install();
        preview_only(&host);
        let actions = java_actions("/project/UserService.java", SERVICE, &tips());
        let wrapper_lines: Vec<u32> = actions
            .iter()
            .filter(|action| action.tooltip == "Preview the Wrapper")
            .map(|action| action.line)
            .collect();
        // The declaration line and the inline `new` line — the two chain roots.
        // `wrapper.eq(...)` and `wrapper.orderByDesc(...)` continue a chain that
        // already speaks for them, so they draw nothing of their own.
        assert_eq!(wrapper_lines.len(), 2, "{actions:?}");
        assert_eq!(wrapper_lines[0], 9, "the declaration line");
        assert_eq!(wrapper_lines[1], 16, "the inline construction's line");
        for action in &actions {
            assert_eq!(action.command, COMMAND);
            assert_eq!(action.icon.as_deref(), Some(ICON));
        }
    }

    #[test]
    fn providers_gutter_paints_the_annotation_line_and_its_own_tooltip() {
        let _host = openidea_plugin::mock::MockHost::install();
        let actions = java_actions("/project/UserService.java", SERVICE, &tips());
        let annotated = actions
            .iter()
            .find(|action| action.tooltip == "Preview the annotation")
            .expect("the @Select line gets an icon");
        assert_eq!(annotated.line, 3);
        // The argument is the annotation's own `@` offset: it starts the span the
        // command resolves, so a stale offset never silently points elsewhere.
        let offset = SERVICE.find("@Select").expect("@Select is in the text");
        assert_eq!(
            annotated.argument.as_deref(),
            Some(format!("/project/UserService.java@{offset}").as_str())
        );
    }

    #[test]
    fn providers_gutter_actions_are_in_document_order() {
        let _host = openidea_plugin::mock::MockHost::install();
        let actions = java_actions("/project/UserService.java", SERVICE, &tips());
        let lines: Vec<u32> = actions.iter().map(|action| action.line).collect();
        let mut sorted = lines.clone();
        sorted.sort_unstable();
        assert_eq!(lines, sorted, "{actions:?}");
    }

    #[test]
    fn providers_gutter_skips_a_chain_inside_an_annotated_method() {
        let _host = openidea_plugin::mock::MockHost::install();
        // The chain is the annotated method's SQL: the annotation icon opens it,
        // so a second icon on the next line would be two icons for one statement.
        let text = r#"package a;
interface M {
    @Select("select * from t")
    List<T> find(String n);
    default List<T> find2(String n) {
        return mapper.selectList(new LambdaQueryWrapper<T>().eq(T::getN, n));
    }
}
"#;
        let actions = java_actions("/project/M.java", text, &tips());
        // The default method has a body, so it is not an annotated statement;
        // the interface method has none and is. One chain root, one annotation.
        let wrappers = actions
            .iter()
            .filter(|a| a.tooltip == "Preview the Wrapper")
            .count();
        assert_eq!(wrappers, 1, "{actions:?}");
    }

    #[test]
    fn providers_gutter_reads_a_java_document_through_the_trait() {
        let _host = openidea_plugin::mock::MockHost::install();
        let mut main = crate::Main;
        let actions = main.gutter_actions(&java_doc(SERVICE));
        assert!(!actions.is_empty(), "a Java document gets icons");
        // And it still says nothing about a Java file that has neither source.
        let plain = main.gutter_actions(&java_doc("package a;\nclass A {}\n"));
        assert!(plain.is_empty());
    }

    #[test]
    fn providers_gutter_reuses_a_scan_until_the_version_changes() {
        let _host = openidea_plugin::mock::MockHost::install();
        let mut main = crate::Main;
        // Same length on purpose: only the annotation's offset differs, so a
        // memo hit and a fresh scan are distinguishable by the argument.
        let first = "package a;\ninterface M {\n    @Select(\"select 1\")\n    Object a();\n}\n";
        let moved = "package a;\ninterface M {\n        @Select(\"select 1\")\nObject a();\n}\n";
        assert_eq!(
            first.len(),
            moved.len(),
            "the fixture relies on equal length"
        );
        let doc = |text: &str, version: u64| Document {
            path: "/project/MemoMapper.java".to_string(),
            language: "java".to_string(),
            version,
            text: text.to_string(),
        };
        let original = main.gutter_actions(&doc(first, 10));
        assert_eq!(original.len(), 1, "{original:?}");
        // Same path, version and length: the memo answers, so the stale text is
        // not scanned. (`version` is the host's invalidation signal.)
        assert_eq!(main.gutter_actions(&doc(moved, 10)), original);
        // A new version re-scans and the argument follows the new offset.
        let rescanned = main.gutter_actions(&doc(moved, 11));
        assert_ne!(rescanned[0].argument, original[0].argument);
    }

    #[test]
    fn providers_gutter_java_boolean_setting_off_removes_the_group() {
        let host = openidea_plugin::mock::MockHost::install();
        let mut main = crate::Main;
        let before = main.gutter_actions(&java_doc(SERVICE)).len();
        host.set_setting(WRAPPER_SETTING, "false");
        let after = main.gutter_actions(&java_doc(SERVICE)).len();
        assert!(after < before, "{before} -> {after}");
        // The annotation group is its own switch and stays on.
        assert!(
            main.gutter_actions(&java_doc(SERVICE))
                .iter()
                .any(|action| action.tooltip.contains("annotation")),
            "the annotation group is independent"
        );
    }

    // Navigation icons beside the preview ones (T-D308 §1.C) ------------

    #[test]
    fn providers_gutter_puts_the_jump_icon_beside_the_preview_on_each_xml_statement() {
        let _host = openidea_plugin::mock::MockHost::install();
        // `nav.localMarkers` defaults to on: the root row and every statement row
        // carry a jump icon, and every statement row keeps its preview icon.
        let actions = actions_for("/project/UserMapper.xml", MAPPER, "Preview SQL");
        assert_eq!(actions.len(), 5, "{actions:?}");
        // Root first: the document offset decides, and the namespace value comes
        // before the first statement.
        assert_eq!(actions[0].line, 0);
        assert_eq!(actions[0].icon.as_deref(), Some(NAV_XML_ICON));
        assert_eq!(
            actions[0].argument.as_deref(),
            Some("/project/UserMapper.xml#com.example.UserMapper")
        );
        assert_eq!(actions[0].command, crate::commands::mapper_goto::ID);
        // The statement line holds the preview button and, to its right, the
        // qualified jump.
        let find_by_id: Vec<&GutterAction> =
            actions.iter().filter(|action| action.line == 1).collect();
        assert_eq!(find_by_id.len(), 2, "{find_by_id:?}");
        assert_eq!(
            find_by_id[0].argument.as_deref(),
            Some("/project/UserMapper.xml#findById")
        );
        assert_eq!(
            find_by_id[1].argument.as_deref(),
            Some("/project/UserMapper.xml#com.example.UserMapper.findById")
        );
        assert_eq!(find_by_id[0].icon.as_deref(), Some(ICON));
        assert_eq!(find_by_id[1].icon.as_deref(), Some(NAV_XML_ICON));
    }

    #[test]
    fn providers_gutter_skips_the_jump_icons_when_the_switch_is_off() {
        let host = openidea_plugin::mock::MockHost::install();
        preview_only(&host);
        let actions = actions_for("/project/UserMapper.xml", MAPPER, "Preview SQL");
        assert_eq!(actions.len(), 2);
        assert!(actions.iter().all(|action| action.command == COMMAND));
    }

    #[test]
    fn providers_gutter_puts_the_jump_icon_on_a_mapper_interface_and_its_methods() {
        let _host = openidea_plugin::mock::MockHost::install();
        // `UserMapper` is the first type and a mapper interface: the class row
        // jumps to the XML file, the method row to its statement. The service
        // class below it gets nothing (it has no counterpart).
        let mut main = crate::Main;
        let actions = main.gutter_actions(&Document {
            path: "/project/UserMapper.java".to_string(),
            language: "java".to_string(),
            version: 1,
            text: SERVICE.to_string(),
        });
        let nav: Vec<&GutterAction> = actions
            .iter()
            .filter(|action| action.command == crate::commands::mapper_goto::ID)
            .collect();
        assert_eq!(nav.len(), 2, "{nav:?}");
        assert_eq!(nav[0].line, 2, "the interface declaration");
        assert_eq!(nav[1].line, 4, "findById");
        let type_offset = SERVICE.find("UserMapper").unwrap();
        let method_offset = SERVICE.find("findById").unwrap();
        assert_eq!(
            nav[0].argument.as_deref(),
            Some(format!("/project/UserMapper.java@{type_offset}").as_str())
        );
        assert_eq!(
            nav[1].argument.as_deref(),
            Some(format!("/project/UserMapper.java@{method_offset}").as_str())
        );
        assert_eq!(nav[0].icon.as_deref(), Some(NAV_JAVA_ICON));
        assert_eq!(nav[0].tooltip, "Go to the Mapper XML statement");
    }

    #[test]
    fn providers_gutter_draws_no_jump_icon_on_a_plain_service_class() {
        let _host = openidea_plugin::mock::MockHost::install();
        let mut main = crate::Main;
        let actions = main.gutter_actions(&java_doc(
            "package a;\npublic class UserService {\n  public User find() { return null; }\n}\n",
        ));
        assert!(
            actions
                .iter()
                .all(|action| action.command != crate::commands::mapper_goto::ID),
            "{actions:?}"
        );
    }

    // A mapper method row: preview beside jump (A-01) -------------------

    /// A mapper interface whose methods carry no annotation: the shape A-01 is
    /// about. `extends BaseMapper<User>` is what makes it a mapper.
    const INTERFACE: &str = "package com.acme;\n\npublic interface UserMapper extends BaseMapper<User> {\n    User findById(Long id);\n    int touch(Long id);\n}\n";

    #[test]
    fn providers_gutter_method_row_has_two_markers_preview_then_jump() {
        let _host = openidea_plugin::mock::MockHost::install();
        let actions = java_actions("/project/UserMapper.java", INTERFACE, &tips());
        // `findById` is on line 3: the preview button and, to its right, the
        // jump. One gutter action can only run one command, so it is two
        // markers — the same shape a mapper XML statement row already has.
        let row: Vec<&GutterAction> = actions.iter().filter(|action| action.line == 3).collect();
        assert_eq!(row.len(), 2, "{row:?}");
        // Preview first: the reference keeps "preview left, jump right".
        assert_eq!(row[0].command, METHOD_COMMAND);
        assert_eq!(row[0].icon.as_deref(), Some(ICON));
        assert_eq!(row[0].tooltip, "Preview SQL");
        assert_eq!(row[1].command, crate::commands::mapper_goto::ID);
        assert_eq!(row[1].icon.as_deref(), Some(NAV_JAVA_ICON));
        // Both name the method's own offset: the two commands resolve the same
        // method, one to render it and one to jump to its source.
        let offset = INTERFACE.find("findById").expect("findById is in the text");
        assert_eq!(
            row[0].argument.as_deref(),
            Some(format!("/project/UserMapper.java@{offset}").as_str())
        );
        assert_eq!(row[1].argument, row[0].argument);
        // The second method row is the same pair, and the class row is jump-only:
        // a type's counterpart is a file, not a statement.
        let touch: Vec<&GutterAction> = actions.iter().filter(|action| action.line == 4).collect();
        assert_eq!(touch.len(), 2, "{touch:?}");
        assert_eq!(touch[0].command, METHOD_COMMAND);
        let class_row: Vec<&GutterAction> =
            actions.iter().filter(|action| action.line == 2).collect();
        assert_eq!(class_row.len(), 1, "{class_row:?}");
        assert_eq!(class_row[0].command, crate::commands::mapper_goto::ID);
    }

    #[test]
    fn providers_gutter_leaves_an_annotated_method_row_to_its_annotation_icon() {
        let _host = openidea_plugin::mock::MockHost::install();
        // `UserMapper.findById` is annotated: the `@Select` line already carries
        // the preview button, so the method row keeps only the jump. Two preview
        // buttons for one statement is what the wrapper chains already avoid.
        let actions = java_actions("/project/UserService.java", SERVICE, &tips());
        assert!(
            actions
                .iter()
                .all(|action| action.command != METHOD_COMMAND),
            "{actions:?}"
        );
        let jumps = actions
            .iter()
            .filter(|action| action.command == crate::commands::mapper_goto::ID)
            .count();
        assert_eq!(jumps, 2, "the class row and the method row still jump");
    }

    #[test]
    fn providers_gutter_mapper_xml_switch_removes_the_method_preview_but_not_the_jump() {
        let host = openidea_plugin::mock::MockHost::install();
        let mut main = crate::Main;
        let doc = || Document {
            path: "/project/UserMapper.java".to_string(),
            language: "java".to_string(),
            version: 1,
            text: INTERFACE.to_string(),
        };
        let before = main.gutter_actions(&doc());
        assert!(
            before.iter().any(|action| action.command == METHOD_COMMAND),
            "{before:?}"
        );
        // The preview belongs to the mapper gutter family; the jump icons answer
        // to `nav.localMarkers` and stay.
        host.set_setting(MAPPER_XML_SETTING, "false");
        let after = main.gutter_actions(&doc());
        assert!(
            after.iter().all(|action| action.command != METHOD_COMMAND),
            "{after:?}"
        );
        assert!(
            after
                .iter()
                .any(|action| action.command == crate::commands::mapper_goto::ID),
            "{after:?}"
        );
    }

    // The wrapper icon on the demo's `listByLikeFamily` (W44) -----------

    /// The shape the bug report showed: a Javadoc whose text contains braces
    /// (`{@code #keyword}`), an `@Override` line, and a chain split across
    /// statements (`QueryWrapper<User> w = new QueryWrapper<>()` then
    /// `w.likeLeft(...)…` then `mapper.selectList(w)`).
    ///
    /// The chain root is the declaration line — the line the reader sees the
    /// `new QueryWrapper<>()` on — and it is the only line that carries a
    /// wrapper icon. `@Override` is not a statement annotation, so the
    /// suppression rule must not eat the chain icon that follows it.
    const LIKE_FAMILY: &str = r#"package a;

public class WrapperFullCoverageServiceImpl {

    /**
     * like family — the parameter row is {@code #keyword} (likeLeft fills {@code '%value'}).
     */
    @Override
    public List<User> listByLikeFamily(String keyword) {
        QueryWrapper<User> wrapper = new QueryWrapper<>();
        wrapper.likeLeft("username", keyword);
        wrapper.notLike("email", "test");
        wrapper.notLikeRight(true, "password", "123");
        wrapper.notLikeLeft("remark", "tmp");
        return userMapper.selectList(wrapper);
    }
}
"#;

    #[test]
    fn providers_gutter_paints_the_like_family_chain_root_and_nothing_on_override() {
        let host = openidea_plugin::mock::MockHost::install();
        preview_only(&host);
        let actions = java_actions(
            "/project/WrapperFullCoverageServiceImpl.java",
            LIKE_FAMILY,
            &tips(),
        );
        assert_eq!(actions.len(), 1, "one chain root, one icon: {actions:?}");
        let action = &actions[0];
        assert_eq!(action.tooltip, "Preview the Wrapper");
        assert_eq!(action.command, COMMAND);
        assert_eq!(action.icon.as_deref(), Some(ICON));
        // The declaration line: line 9 in the fixture above, 0-based, which is
        // the line the `new QueryWrapper<>()` sits on in the editor.
        assert_eq!(action.line, 9, "{actions:?}");
        let offset = LIKE_FAMILY
            .find("QueryWrapper<User> wrapper")
            .expect("the declaration is in the fixture");
        assert_eq!(LIKE_FAMILY[..offset].matches('\n').count(), 9);
        assert_eq!(
            action.argument.as_deref(),
            Some(format!("/project/WrapperFullCoverageServiceImpl.java@{offset}").as_str())
        );
        // And nothing lands on the `@Override` line: it is not a statement
        // annotation, and a second icon there would be a different statement.
        let override_line = LIKE_FAMILY
            .find("@Override")
            .map(|at| LIKE_FAMILY[..at].matches('\n').count())
            .expect("@Override is in the fixture");
        assert!(
            actions
                .iter()
                .all(|action| action.line != override_line as u32),
            "{actions:?}"
        );
    }
    // Debug timing (`debug.timing`) -------------------------------------

    /// A unique document so the process-wide memo cannot answer a call this
    /// test means to be a fresh scan (the memo is shared across test threads).
    fn timing_doc(version: u64) -> Document {
        Document {
            path: "/project/TimingProbe.java".to_string(),
            language: "java".to_string(),
            version,
            text: SERVICE.to_string(),
        }
    }

    #[test]
    fn providers_gutter_timing_writes_nothing_when_the_switch_is_off() {
        // The switch is off by default: the disabled path must not call
        // `host::log` at all, so no `[mpsv-timing]` line appears.
        //
        // Version 2, not 1: the memo key is `(path, version, len)` and the
        // "miss then hit" test below uses 1. Sharing the key made the two tests
        // race — whichever ran second saw `memo=hit` on its first call and the
        // lane's gate failed intermittently (also on the pre-lane tree).
        let host = openidea_plugin::mock::MockHost::install();
        let mut main = crate::Main;
        // A version of its own: the memo is process-wide and the sibling test
        // below uses version 1, so sharing it would make either test see the
        // other one's `memo=hit` (the key has no timing switch in it).
        let actions = main.gutter_actions(&timing_doc(2));
        assert!(!actions.is_empty(), "the fixture produces icons");
        assert!(
            host.logs()
                .iter()
                .all(|(_, message)| !message.contains("[mpsv-timing]")),
            "the switch defaults off, so no timing line is written"
        );
    }

    #[test]
    fn providers_gutter_timing_writes_a_miss_then_a_hit_when_the_switch_is_on() {
        let host = openidea_plugin::mock::MockHost::install();
        host.set_setting(crate::providers::debug::TIMING_SETTING, "true");
        let mut main = crate::Main;
        // First call scans (miss), second reads the memo (hit).
        let first = main.gutter_actions(&timing_doc(1));
        let second = main.gutter_actions(&timing_doc(1));
        assert_eq!(first.len(), second.len());
        let lines: Vec<String> = host
            .logs()
            .into_iter()
            .filter(|(level, message)| {
                *level == openidea_plugin::LogLevel::Warn
                    && message.starts_with("[mpsv-timing] kind=gutter")
            })
            .map(|(_, message)| message)
            .collect();
        assert_eq!(lines.len(), 2, "{lines:?}");
        assert!(lines[0].contains("memo=miss"), "{}", lines[0]);
        assert!(
            lines[0].contains("path=/project/TimingProbe.java"),
            "{}",
            lines[0]
        );
        assert!(lines[0].contains("ver=1"), "{}", lines[0]);
        assert!(lines[1].contains("memo=hit"), "{}", lines[1]);
        // One greppable row each, with the `ms` field a two-decimal number.
        for line in &lines {
            let ms = line
                .split(" ms=")
                .nth(1)
                .unwrap_or_else(|| panic!("no ms field in {line}"));
            assert!(ms.parse::<f64>().is_ok(), "ms is not a number: {line}");
        }
    }
}
