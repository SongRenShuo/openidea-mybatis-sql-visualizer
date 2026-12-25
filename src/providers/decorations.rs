//! Actionable hover cards on SQL symbols (API 1.21 `decorations.set-actionable`,
//! up to eight actions in API 1.26).
//!
//! ## What this is, and what it is not
//!
//! A *decoration* is an **editor annotation**: a range of text with a style and,
//! in this form, a Markdown hover card carrying up to eight actions (API 1.26;
//! the first three render as buttons and the rest go under "More Actions", each
//! running one of the plugin's declared commands). It is drawn **in the text**,
//! not in the gutter — `decorations.wit` styles are `highlight` / `info` / `warn` / `error`
//! / `underline` / … and the host renders the card with `hoverTooltip`
//! (`src/features/plugins/decorations.ts`). It therefore does **not** replace the
//! gutter icons, and it has nothing to do with `nav.localMarkers`.
//!
//! The gutter icons stay exactly as they are: `providers::gutter` draws them from
//! the plugin's own scan (`nav.localMarkers` on, the default), and
//! `host::set_actionable_decorations` never publishes a host marker. Switching
//! `nav.localMarkers` off would hand the gutter to the host's `Edges.markers`
//! graph, which can only **navigate** (`indexedMarkers.ts` builds a
//! `navigationButton(targets)`); it cannot run a command, so the "preview SQL"
//! button would be lost. The lane's forensic note in the plan spells this out.
//!
//! So the two surfaces are complementary and both survive:
//!
//! | surface | where | visible | click |
//! | --- | --- | --- | --- |
//! | `gutter-actions` (already shipped) | gutter column | always | runs a command |
//! | this module | in the text, on the statement `id` / method name | always (dotted underline); card on hover | up to 8 actions (first 3 buttons, rest in More Actions), each a command |
//!
//! ## Where it is pushed from
//!
//! The host never asks "give me your decorations": the plugin pushes a set per
//! file with `host::set_actionable_decorations(path, set, items)`. The natural
//! moment is the document the editor provider already hands over — the visible
//! document — so [`publish`] is called at the top of `gutter_actions`. Two guards
//! keep that cheap:
//!
//! * a per-document-version memo (same shape as the gutter memo), so an edit
//!   rescans once and every later gutter request answers in O(1);
//! * a pushed-signature memo, so a host call happens only when the item list for
//!   a path actually changed. A keystroke that adds no statement, or a request
//!   for a document whose cards did not move, costs no host call.
//!
//! ## Why the markdown repeats the SQL
//!
//! The `hover` provider already answers on the statement tag with the rendered
//! SQL. A decoration on the same range is a second `hoverTooltip` source, and the
//! host shows whichever source answers first — an ordering this plugin does not
//! control. Rather than risk silently losing the preview, the card's Markdown
//! carries the same statement identity (namespace + id + kind + the first line of
//! SQL), so either card tells the user what they are looking at, and only this
//! one also offers the buttons. The full render is one click away ("Preview SQL").
//!
//! ## Switches
//!
//! This surface hangs off the switches that already describe the same rows:
//! `nav.showLineMarkers` (the gutter master switch) and `ui.gutter.mapperXml`
//! (the mapper-statement family). A separate key would need a settings-schema row
//! of its own; this lane reuses the two the reference already has.

use std::collections::VecDeque;
use std::sync::{Arc, Mutex, OnceLock};

use openidea_plugin::language_features::Document;
use openidea_plugin::{ActionableDecoration, CardAction, Position, Range};

use crate::i18n::t;

/// The decoration set id. One set per file; replacing it with an empty list
/// clears the file.
pub const SET_ID: &str = "sqlv-statement-actions";

/// The SQL-text argument limit for `check-sql`, `perf-advice` and `explain`:
/// a card action's argument is at most 4 KiB, and the SQL is passed as the
/// argument, so it is cut well inside that.
const MAX_SQL_ARG: usize = 4000;

/// API 1.26 allows up to eight actions per card: the first three render as
/// buttons, the rest go under "More Actions".
const MAX_ACTIONS_PER_CARD: usize = 8;

/// How many scans are kept. Mirrors the gutter memo: the editors a user has open
/// at once, without letting the cache follow the project.
const MEMO_CAPACITY: usize = 8;
/// How many paths keep a pushed signature. A couple of open editors plus a
/// document or two opened and closed.
const PUSHED_CAPACITY: usize = 16;

/// The switches, read fresh each scan.
fn enabled() -> bool {
    crate::providers::setting_on(crate::providers::nav::MARKERS_SETTING)
        && crate::providers::setting_on(super::gutter::MAPPER_XML_SETTING)
}

/// Push the actionable decorations for `doc`, if they changed since the last
/// push for its path.
///
/// Errors are swallowed on purpose: a decoration is a nicety, and a host that
/// refuses one (an older host, a file outside the project) must never break the
/// gutter, which is the surface that matters. The failure is visible under
/// `debug.timing` instead.
pub fn publish(doc: &Document) {
    let items = match items(doc) {
        Some(items) => items,
        None => return,
    };
    let signature = signature(&items);
    if !signature_changed(&doc.path, &signature) {
        return;
    }
    let started = std::time::Instant::now();
    let result = openidea_plugin::host::set_actionable_decorations(&doc.path, SET_ID, &items);
    if crate::providers::debug::enabled() {
        crate::providers::debug::log(&format!(
            "kind=card path={} items={} ok={} ms={:.2}",
            doc.path,
            items.len(),
            result.is_ok(),
            started.elapsed().as_secs_f64() * 1000.0,
        ));
    }
    if result.is_err() {
        // Do not remember a signature the host did not take, so the next request
        // tries again instead of believing the file is already decorated.
        forget_signature(&doc.path);
    } else {
        remember_signature(&doc.path, &signature);
    }
}

/// The items for `doc`, memoised per document version. `None` when the surfaces
/// are switched off (nothing is pushed, and a previously pushed set is left for
/// the host to drop when the document closes).
fn items(doc: &Document) -> Option<Vec<ActionableDecoration>> {
    if !enabled() {
        return None;
    }
    let key = MemoKey {
        path: doc.path.clone(),
        version: doc.version,
        len: doc.text.len(),
        chinese: crate::i18n::is_chinese(),
    };
    let mut guard = memo().lock().ok()?;
    if let Some(index) = guard.iter().position(|(known, _)| *known == key) {
        let (_, items) = guard.remove(index)?;
        let out = (*items).clone();
        guard.push_front((key, items));
        return Some(out);
    }
    drop(guard);
    let built = Arc::new(build(&doc.path, &doc.text));
    if let Ok(mut memo) = memo().lock() {
        if let Some(index) = memo.iter().position(|(known, _)| *known == key) {
            memo.remove(index);
        }
        memo.push_front((key, Arc::clone(&built)));
        while memo.len() > MEMO_CAPACITY {
            memo.pop_back();
        }
    }
    Some((*built).clone())
}

#[derive(Clone, PartialEq, Eq)]
struct MemoKey {
    path: String,
    version: u64,
    len: usize,
    chinese: bool,
}

/// One cached scan: the identity it was produced for, and the items shared with
/// every caller that reads the same document version.
type MemoEntry = (MemoKey, Arc<Vec<ActionableDecoration>>);
type MemoStore = Mutex<VecDeque<MemoEntry>>;

fn memo() -> &'static MemoStore {
    static MEMO: OnceLock<MemoStore> = OnceLock::new();
    MEMO.get_or_init(|| Mutex::new(VecDeque::new()))
}

fn pushed() -> &'static Mutex<Vec<(String, String)>> {
    static PUSHED: OnceLock<Mutex<Vec<(String, String)>>> = OnceLock::new();
    PUSHED.get_or_init(|| Mutex::new(Vec::new()))
}

/// A stable identity for one file's item list: the path plus, per item, its
/// range, its Markdown and every button. Comparing this is why an unchanged
/// document never re-pushes.
fn signature(items: &[ActionableDecoration]) -> String {
    let mut out = String::with_capacity(items.len() * 48);
    for item in items {
        out.push_str(&format!(
            "{}:{}-{}:{}:{};",
            item.range.start.line,
            item.range.start.character,
            item.range.end.character,
            item.style,
            item.markdown_hover.clone().unwrap_or_default()
        ));
        for action in &item.actions {
            out.push_str(&action.command);
            out.push('|');
            out.push_str(&action.label);
            out.push('|');
            out.push_str(action.argument.as_deref().unwrap_or(""));
            out.push(';');
        }
    }
    out
}

fn signature_changed(path: &str, signature: &str) -> bool {
    let Ok(list) = pushed().lock() else {
        return true;
    };
    !list
        .iter()
        .any(|(known, sig)| known == path && sig == signature)
}

fn remember_signature(path: &str, signature: &str) {
    let Ok(mut list) = pushed().lock() else {
        return;
    };
    list.retain(|(known, _)| known != path);
    list.push((path.to_owned(), signature.to_owned()));
    while list.len() > PUSHED_CAPACITY {
        list.remove(0);
    }
}

fn forget_signature(path: &str) {
    if let Ok(mut list) = pushed().lock() {
        list.retain(|(known, _)| known != path);
    }
}

/// The uncached build over one document.
fn build(path: &str, text: &str) -> Vec<ActionableDecoration> {
    let mut items = if crate::providers::is_java(path) {
        java_items(path, text)
    } else if crate::providers::is_xml(path) {
        xml_items(path, text)
    } else {
        Vec::new()
    };
    // API 1.26 rejects a card with more than eight actions; keep the first three
    // (the buttons) and as many More Actions entries as fit.
    for item in &mut items {
        item.actions.truncate(MAX_ACTIONS_PER_CARD);
    }
    items
}

// --- mapper XML -----------------------------------------------------------

/// One card per statement, on the `id` attribute's value.
fn xml_items(path: &str, text: &str) -> Vec<ActionableDecoration> {
    if !crate::providers::gutter::has_statement_root(text) {
        return Vec::new();
    }
    let elements = crate::indexer::scan::elements(text);
    let root = elements
        .iter()
        .find(|element| element.parent.is_none())
        .map(|element| element.name);
    let (statement_tags, mapper_root): (&[&str], bool) = match root {
        Some("mapper") => (&crate::core::xml::STATEMENT_TAGS, true),
        Some("sqlMap") => (&crate::providers::gutter::IBATIS_STATEMENT_TAGS, false),
        _ => return Vec::new(),
    };
    let namespace = if mapper_root {
        elements
            .iter()
            .find(|element| element.name == "mapper" && element.parent.is_none())
            .and_then(|element| element.attr("namespace"))
            .map(|attribute| attribute.value.trim())
            .filter(|name| !name.is_empty())
    } else {
        None
    };
    let labels = Labels::new();
    let mut positions = crate::indexer::scan::Positions::new(text);
    let mut out = Vec::new();
    for element in &elements {
        if !statement_tags.contains(&element.name) {
            continue;
        }
        let Some(id_attr) = element.attr("id") else {
            continue;
        };
        let id = id_attr.value.trim();
        if id.is_empty() {
            continue;
        }
        let start = positions.at(id_attr.value_start);
        let end = positions.at(id_attr.value_end);
        let body = text
            .get(element.content_start..element.content_end)
            .unwrap_or("");
        let mut actions = Vec::new();
        actions.push(CardAction {
            icon: None,
            label: labels.preview.clone(),
            tooltip: Some(format!("{} ({})", labels.preview, element.name)),
            command: crate::commands::preview_sql::ID.to_string(),
            argument: Some(format!("{path}#{id}")),
        });
        if let Some(namespace) = namespace {
            actions.push(CardAction {
                icon: None,
                label: labels.goto.clone(),
                tooltip: Some(format!("{namespace}.{id}")),
                command: crate::commands::mapper_goto::ID.to_string(),
                argument: Some(format!("{path}#{namespace}.{id}")),
            });
        }
        sql_actions(&labels, body, &mut actions);
        out.push(ActionableDecoration {
            range: Range::new(start, end),
            style: "info".to_string(),
            hover: None,
            after: None,
            markdown_hover: Some(summary(&labels, element.name, namespace, id, body)),
            colors: None,
            actions,
        });
    }
    out
}

// --- mapper interface -----------------------------------------------------

/// One card per method (and the type row), on the method name / type name.
fn java_items(path: &str, text: &str) -> Vec<ActionableDecoration> {
    let facts = crate::indexer::index_java(path, text);
    if !(facts.is_mapper && facts.type_kind == Some(crate::indexer::TypeKind::Interface)) {
        return Vec::new();
    }
    let labels = Labels::new();
    let type_name = facts
        .type_name
        .as_ref()
        .map(|named| named.name.as_str())
        .unwrap_or("");
    let mut offsets = LineOffsets::new(text);
    let mut out = Vec::new();
    if let Some(row) = &facts.type_name
        && let Some(offset) = offsets.byte_offset(row.range.start)
    {
        out.push(ActionableDecoration {
            range: row.range,
            style: "info".to_string(),
            hover: None,
            after: None,
            markdown_hover: Some(format!("**{}** · `{}`", labels.title, row.name)),
            colors: None,
            actions: vec![CardAction {
                icon: None,
                label: labels.goto.clone(),
                tooltip: Some(row.name.clone()),
                command: crate::commands::mapper_goto::ID.to_string(),
                argument: Some(format!("{path}@{offset}")),
            }],
        });
    }
    let namespace = facts.fqn.clone().unwrap_or_default();
    for method in &facts.methods {
        let Some(offset) = offsets.byte_offset(method.name.range.start) else {
            continue;
        };
        // Every annotation's string values, joined the way MyBatis builds them.
        let sql = method
            .sql
            .iter()
            .map(|annotation| annotation.sql.as_str())
            .collect::<Vec<_>>()
            .join(" ");
        // A-33: the card answers the same question the gutter icon does — "is
        // there a statement behind this method?" — through the same helper
        // (`providers::statement_state`), so the two surfaces can never disagree.
        // A method whose namespace is indexed and which has neither an annotation
        // nor an XML statement (`selectById` overridden from BaseMapper, an empty
        // shell, a statement renamed in the XML) gets no card: the reference's
        // rule is "方法没有同名 XML 语句 → 零图标", not a button that answers
        // "not indexed" after the click.
        let absent = crate::providers::statement_state(&namespace, &method.name.name)
            == crate::providers::StatementState::Absent;
        let mut actions = Vec::new();
        // The preview stays for an annotated method even when the XML has no
        // such statement: the annotation *is* the SQL, and this card is the only
        // place its preview button lives (the gutter draws its own on the
        // annotation line).
        if !sql.is_empty() || !absent {
            actions.push(CardAction {
                icon: None,
                label: labels.preview.clone(),
                tooltip: Some(format!("{type_name}.{}", method.name.name)),
                command: crate::commands::mapper_preview::ID.to_string(),
                argument: Some(format!("{path}@{offset}")),
            });
        }
        if !absent {
            actions.push(CardAction {
                icon: None,
                label: labels.goto.clone(),
                tooltip: Some(method.name.name.clone()),
                command: crate::commands::mapper_goto::ID.to_string(),
                argument: Some(format!("{path}@{offset}")),
            });
        }
        if !sql.is_empty() {
            sql_actions(&labels, &sql, &mut actions);
        }
        if actions.is_empty() {
            continue;
        }
        out.push(ActionableDecoration {
            range: method.name.range,
            style: "info".to_string(),
            hover: None,
            after: None,
            markdown_hover: Some(if sql.is_empty() {
                format!("**{}** · `{type_name}.{}`", labels.title, method.name.name)
            } else {
                format!(
                    "**{}** · `{type_name}.{}`\n\n```sql\n{}\n```",
                    labels.title,
                    method.name.name,
                    first_line(&sql)
                )
            }),
            colors: None,
            actions,
        });
    }
    out
}

// --- shared ---------------------------------------------------------------

/// The card labels, resolved once per scan.
struct Labels {
    title: String,
    preview: String,
    goto: String,
    check: String,
    perf_advice: String,
    explain: String,
}

impl Labels {
    fn new() -> Self {
        Self {
            title: t("cards.hover.title"),
            preview: t("cards.action.preview"),
            goto: t("cards.action.goto"),
            check: t("cards.action.check"),
            perf_advice: t("cards.action.perf_advice"),
            explain: t("cards.action.explain"),
        }
    }
}

/// The three SQL-text actions, in order: Check SQL, Performance Advice, Explain.
/// Each carries the statement text cut to [`MAX_SQL_ARG`].
///
/// `perf-advice` and `explain` refuse an empty SQL argument, so they are only
/// offered when there is SQL to analyse; `check-sql` keeps its existing behaviour
/// on an empty statement body.
fn sql_actions(labels: &Labels, sql: &str, actions: &mut Vec<CardAction>) {
    actions.push(CardAction {
        icon: None,
        label: labels.check.clone(),
        tooltip: Some(labels.check.clone()),
        command: crate::commands::check_sql::ID.to_string(),
        argument: Some(cap(sql)),
    });
    if sql.trim().is_empty() {
        return;
    }
    let argument = Some(cap(sql));
    actions.push(CardAction {
        icon: None,
        label: labels.perf_advice.clone(),
        tooltip: Some(labels.perf_advice.clone()),
        command: crate::commands::perf_advice::ID.to_string(),
        argument: argument.clone(),
    });
    actions.push(CardAction {
        icon: None,
        label: labels.explain.clone(),
        tooltip: Some(labels.explain.clone()),
        command: crate::commands::explain::ID.to_string(),
        argument,
    });
}

/// The card's Markdown: identity plus the first SQL line, so the card still says
/// what it is even if the hover provider's card is the one that shows.
fn summary(labels: &Labels, kind: &str, namespace: Option<&str>, id: &str, body: &str) -> String {
    let name = match namespace {
        Some(namespace) => format!("{kind} · `{namespace}.{id}`"),
        None => format!("{kind} · `{id}`"),
    };
    let sql = first_line(body);
    if sql.is_empty() {
        format!("**{}** · {name}", labels.title)
    } else {
        format!("**{}** · {name}\n\n```sql\n{sql}\n```", labels.title)
    }
}

/// The first non-empty line of `sql`, trimmed and length-capped.
fn first_line(sql: &str) -> String {
    let line = sql
        .lines()
        .map(str::trim)
        .find(|line| !line.is_empty())
        .unwrap_or("");
    cap(line)
}

/// `text` cut to [`MAX_SQL_ARG`] bytes on a character boundary.
fn cap(text: &str) -> String {
    if text.len() <= MAX_SQL_ARG {
        return text.to_string();
    }
    let mut end = MAX_SQL_ARG;
    while end > 0 && !text.is_char_boundary(end) {
        end -= 1;
    }
    text[..end].to_string()
}

/// Line starts, for turning a UTF-16 `Position` back into the byte offset the
/// commands take (the gutter module keeps a copy for the same reason).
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

    fn byte_offset(&mut self, at: Position) -> Option<usize> {
        let start = *self.starts.get(at.line as usize)?;
        let mut utf16 = 0u32;
        for (index, ch) in self.text[start..].char_indices() {
            if utf16 >= at.character || ch == '\n' {
                return Some(start + index);
            }
            utf16 += ch.len_utf16() as u32;
        }
        Some(self.text.len())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const MAPPER: &str = r#"<?xml version="1.0" encoding="UTF-8"?>
<mapper namespace="com.acme.UserMapper">
    <select id="findById" resultType="com.acme.User">
        SELECT id, name FROM t_user WHERE id = #{id}
    </select>
    <update id="rename">
        UPDATE t_user SET name = #{name} WHERE id = #{id}
    </update>
</mapper>
"#;

    const INTERFACE: &str = r#"package com.acme;
public interface UserMapper {
    User findById(Long id);
    int rename(String name, Long id);
}
"#;

    fn host() -> openidea_plugin::mock::MockHost {
        // The card labels come from i18n, which asks the host for the locale.
        openidea_plugin::mock::MockHost::install()
    }

    #[test]
    fn every_statement_gets_a_card_with_all_sql_actions() {
        let _host = host();
        let items = xml_items("/p/UserMapper.xml", MAPPER);
        assert_eq!(items.len(), 2, "one card per statement");
        let first = &items[0];
        assert_eq!(first.style, "info");
        assert_eq!(
            first.range.start.line, 2,
            "the card sits on the id value's line"
        );
        let commands: Vec<&str> = first.actions.iter().map(|a| a.command.as_str()).collect();
        assert_eq!(
            commands,
            vec![
                "preview-sql",
                "mapper-goto",
                "check-sql",
                "perf-advice",
                "explain"
            ],
            "preview, jump, check, performance advice, then explain"
        );
        assert_eq!(
            first.actions[0].argument.as_deref(),
            Some("/p/UserMapper.xml#findById")
        );
        assert_eq!(
            first.actions[1].argument.as_deref(),
            Some("/p/UserMapper.xml#com.acme.UserMapper.findById")
        );
        let sql = first.actions[2].argument.as_deref().unwrap_or("");
        assert!(
            sql.contains("SELECT id, name"),
            "check-sql carries the statement body"
        );
        assert_eq!(first.actions[2].label, t("cards.action.check"));
        assert_eq!(first.actions[3].label, t("cards.action.perf_advice"));
        assert_eq!(first.actions[4].label, t("cards.action.explain"));
        for action in &first.actions[3..] {
            assert_eq!(
                action.argument.as_deref(),
                Some(sql),
                "{} carries the same SQL text as check-sql",
                action.command
            );
        }
        assert!(
            first
                .markdown_hover
                .as_deref()
                .unwrap_or("")
                .contains("com.acme.UserMapper.findById"),
            "the card names the statement even when it is the one that shows"
        );
    }

    #[test]
    fn a_mapper_interface_method_gets_a_card() {
        let _host = host();
        // A-33 made the card depend on the process-wide XML index, so this test
        // owns it: the lock keeps the other index tests out, and an empty index
        // is the `Unknown` state — the icons stay (see
        // `a_method_with_no_xml_statement_gets_no_button` for the `Absent` one).
        let _guard = crate::indexer::test_index_lock();
        crate::indexer::clear_indexes();
        let items = java_items("/p/UserMapper.java", INTERFACE);
        assert_eq!(items.len(), 3, "the type row plus two methods");
        let method = &items[1];
        assert_eq!(method.range.start.line, 2);
        let commands: Vec<&str> = method.actions.iter().map(|a| a.command.as_str()).collect();
        assert_eq!(commands, vec!["mapper-preview", "mapper-goto"]);
        let argument = method.actions[0].argument.clone().unwrap_or_default();
        assert!(argument.starts_with("/p/UserMapper.java@"), "{argument}");
    }

    /// A-33: a method whose namespace is indexed but which has no same-named
    /// statement gets **no** card — the reference's "方法没有同名 XML 语句 → 零图标".
    /// `findById` is declared in the XML, `rename` is not: one card, two buttons.
    #[test]
    fn a_method_with_no_xml_statement_gets_no_button() {
        let _host = host();
        let _guard = crate::indexer::test_index_lock();
        crate::indexer::clear_indexes();
        let xml = "<mapper namespace=\"com.acme.UserMapper\">\n\
  <select id=\"findById\">select id from t_user</select>\n\
</mapper>";
        crate::indexer::index_source("/p/UserMapper.xml", xml);

        let items = java_items("/p/UserMapper.java", INTERFACE);
        // The type row plus `findById`; `rename` has nothing behind it.
        assert_eq!(items.len(), 2, "{items:?}");
        let commands: Vec<&str> = items[1]
            .actions
            .iter()
            .map(|a| a.command.as_str())
            .collect();
        assert_eq!(commands, vec!["mapper-preview", "mapper-goto"]);
        assert!(
            items.iter().all(|item| item.range.start.line != 3),
            "the method with no XML statement has no card: {:?}",
            items
                .iter()
                .map(|item| item.range.start.line)
                .collect::<Vec<_>>()
        );
        crate::indexer::clear_indexes();
    }

    /// The other half of A-33: an annotated method keeps its preview button even
    /// when the XML has no such statement — the annotation *is* the SQL, and this
    /// card is where its preview button lives.
    #[test]
    fn an_annotated_method_keeps_its_preview_without_an_xml_statement() {
        let _host = host();
        let _guard = crate::indexer::test_index_lock();
        crate::indexer::clear_indexes();
        crate::indexer::index_source(
            "/p/UserMapper.xml",
            "<mapper namespace=\"com.acme.UserMapper\"><select id=\"other\">select 1</select></mapper>",
        );
        let source = "package com.acme;\n\
public interface UserMapper {\n\
    @Select(\"select id from t_user where id = #{id}\")\n\
    User findById(Long id);\n\
}\n";
        let items = java_items("/p/UserMapper.java", source);
        let method = items
            .iter()
            .find(|item| item.range.start.line == 3)
            .expect("the annotated method still has a card");
        let commands: Vec<&str> = method.actions.iter().map(|a| a.command.as_str()).collect();
        assert_eq!(
            commands,
            vec!["mapper-preview", "check-sql", "perf-advice", "explain"],
            "{commands:?}"
        );
        let sql = "select id from t_user where id = #{id}";
        for action in &method.actions[1..] {
            assert_eq!(
                action.argument.as_deref(),
                Some(sql),
                "{} carries the annotation SQL",
                action.command
            );
        }
        crate::indexer::clear_indexes();
    }

    /// A Java method with both an XML statement and annotation SQL reaches all
    /// five actions (preview, jump, check, perf-advice, explain); still well
    /// inside the API 1.26 cap of eight, with the first three as buttons.
    #[test]
    fn an_annotated_method_with_an_xml_statement_gets_all_five_actions() {
        let _host = host();
        let _guard = crate::indexer::test_index_lock();
        crate::indexer::clear_indexes();
        crate::indexer::index_source(
            "/p/UserMapper.xml",
            "<mapper namespace=\"com.acme.UserMapper\"><select id=\"findById\">select id from t_user</select></mapper>",
        );
        let source = "package com.acme;\n\
public interface UserMapper {\n\
    @Select(\"select id from t_user where id = #{id}\")\n\
    User findById(Long id);\n\
}\n";
        let items = java_items("/p/UserMapper.java", source);
        let method = items
            .iter()
            .find(|item| item.range.start.line == 3)
            .expect("the annotated method has a card");
        let commands: Vec<&str> = method.actions.iter().map(|a| a.command.as_str()).collect();
        assert_eq!(
            commands,
            vec![
                "mapper-preview",
                "mapper-goto",
                "check-sql",
                "perf-advice",
                "explain"
            ],
            "{commands:?}"
        );
        let sql = "select id from t_user where id = #{id}";
        for action in &method.actions[2..] {
            assert_eq!(action.argument.as_deref(), Some(sql), "{commands:?}");
        }
        crate::indexer::clear_indexes();
    }

    #[test]
    fn a_non_mapper_type_gets_no_card() {
        let _host = host();
        let service = "package com.acme;\npublic class UserService {\n  void run() {}\n}\n";
        assert!(java_items("/p/UserService.java", service).is_empty());
    }

    #[test]
    fn a_plain_xml_file_gets_no_card() {
        let _host = host();
        assert!(xml_items("/p/pom.xml", "<project><a/></project>").is_empty());
    }

    #[test]
    fn no_more_than_eight_actions_per_card() {
        assert_eq!(
            MAX_ACTIONS_PER_CARD, 8,
            "API 1.26 raises the cap from 4 to 8"
        );
        let _host = host();
        let items = xml_items("/p/UserMapper.xml", MAPPER);
        assert!(
            items
                .iter()
                .all(|item| item.actions.len() <= MAX_ACTIONS_PER_CARD)
        );
        let java = java_items("/p/UserMapper.java", INTERFACE);
        assert!(
            java.iter()
                .all(|item| item.actions.len() <= MAX_ACTIONS_PER_CARD)
        );
        let built = build("/p/UserMapper.xml", MAPPER);
        assert!(
            built
                .iter()
                .all(|item| item.actions.len() <= MAX_ACTIONS_PER_CARD),
            "the published list respects the host cap"
        );
    }

    /// `perf-advice` and `explain` refuse an empty SQL argument, so neither is
    /// offered on an empty statement body or a method with no annotation SQL.
    #[test]
    fn empty_sql_gets_no_perf_advice_or_explain_action() {
        let _host = host();
        let _guard = crate::indexer::test_index_lock();
        crate::indexer::clear_indexes();
        let xml = "<mapper namespace=\"com.acme.UserMapper\">\n  <select id=\"empty\"></select>\n</mapper>";
        let items = xml_items("/p/UserMapper.xml", xml);
        assert_eq!(items.len(), 1);
        let commands: Vec<&str> = items[0]
            .actions
            .iter()
            .map(|a| a.command.as_str())
            .collect();
        assert_eq!(
            commands,
            vec!["preview-sql", "mapper-goto", "check-sql"],
            "{commands:?}"
        );
        assert_eq!(items[0].actions[2].argument.as_deref(), Some(""));

        let java = java_items("/p/UserMapper.java", INTERFACE);
        for item in &java {
            assert!(
                !item
                    .actions
                    .iter()
                    .any(|a| a.command == "perf-advice" || a.command == "explain"),
                "a method without annotation SQL has no SQL-text actions: {item:?}"
            );
        }
        crate::indexer::clear_indexes();
    }

    /// Long SQL is cut to `MAX_SQL_ARG` on a UTF-8 character boundary for all
    /// three SQL-text actions, so none of them overflows the action argument.
    #[test]
    fn sql_actions_are_capped_at_max_sql_arg() {
        let _host = host();
        let sql = format!("SELECT '{}' FROM t_user", "中".repeat(MAX_SQL_ARG));
        let mut actions = Vec::new();
        sql_actions(&Labels::new(), &sql, &mut actions);
        assert_eq!(actions.len(), 3);
        let expected = cap(&sql);
        assert!(expected.len() <= MAX_SQL_ARG);
        assert!(expected.is_char_boundary(expected.len()));
        for action in &actions {
            assert_eq!(action.argument.as_deref(), Some(expected.as_str()));
        }
        assert_eq!(
            crate::i18n::t_in("en", "cards.action.perf_advice"),
            "Performance Advice"
        );
        assert_eq!(
            crate::i18n::t_in("zh-CN", "cards.action.perf_advice"),
            "性能建议"
        );
        assert_eq!(crate::i18n::t_in("en", "cards.action.explain"), "Explain");
        assert_eq!(
            crate::i18n::t_in("zh-CN", "cards.action.explain"),
            "执行计划"
        );
    }

    /// The lane's 4.2 decision, kept as a guard: the `hover-actions` export would
    /// put a second button on the same line, for the same command the gutter icon
    /// already runs, and only while the pointer is in the left strip. It is
    /// strictly less discoverable than the icon we ship, so it stays off (see the
    /// plan's §七). A lane that changes its mind deletes this test with it.
    #[test]
    fn the_duplicate_hover_actions_export_stays_off() {
        let lib = include_str!("../lib.rs");
        assert!(
            !lib.contains("hover_actions"),
            "hover-actions would duplicate the gutter icon on the same line"
        );
    }

    #[test]
    fn the_signature_changes_when_a_statement_appears() {
        let _host = host();
        let one = signature(&xml_items("/p/UserMapper.xml", MAPPER));
        let two = signature(&xml_items(
            "/p/UserMapper.xml",
            &MAPPER.replace("<update", "<select id=\"extra\" /><update"),
        ));
        assert_ne!(one, two);
        let again = signature(&xml_items("/p/UserMapper.xml", MAPPER));
        assert_eq!(one, again, "the same document hashes the same");
    }
}
