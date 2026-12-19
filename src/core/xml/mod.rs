//! Mapper XML rendering (T1-1~T1-3): dynamic tags, restricted OGNL, includes.
//!
//! Lane L1 owns this directory; see `docs/TASKS.md` T1-1~T1-3.
//!
//! # Public contract (other lanes build on this)
//!
//! - [`Confidence`] is serialised as `"exact" | "partial" | "unresolved"`
//!   (snake_case), matching the engine contract in `docs/ARCHITECTURE.md`;
//! - [`RenderOutput::sql`] uses `?` placeholders; [`RenderOutput::params`] holds
//!   the bound values in SQL order;
//! - `confidence == Unresolved` always comes with an empty `sql` — never a
//!   half-rendered statement;
//! - every message key is lowercase with dots (`xml.include.not_found`,
//!   `ognl.unsupported`, …); user-visible text is localised by `src/i18n.rs`.
//!
//! Entry points:
//! - [`render_statement`] — one mapper document, one statement id;
//! - [`MapperSet`] — several documents (cross-namespace includes);
//! - [`crate::core::annotation`] and [`crate::core::ibatis`] for the other two
//!   statement sources.

pub mod include;
pub mod intercept;
pub mod ognl;
pub mod param;
pub mod render;
pub mod result_map;
pub mod script;
pub mod token;
pub mod xmltree;

use std::collections::BTreeMap;
use std::collections::BTreeSet;

use serde::{Deserialize, Serialize};
use serde_json::Value;

use xmltree::Element;

/// Deepest element nesting a render will walk (see [`render::MAX_NEST_DEPTH`]).
/// Re-exported here because it is part of this module's contract: a caller that
/// hands arbitrary XML in (MCP `sqlv_render_sql`, the paste box) can quote the
/// limit, and `xml.too_deep` is what exceeding it produces.
pub use render::MAX_NEST_DEPTH;

pub const KEY_PARSE_FAILED: &str = "xml.parse.failed";
pub const KEY_ROOT_INVALID: &str = "xml.mapper.root_invalid";
pub const KEY_STATEMENT_NOT_FOUND: &str = "xml.statement.not_found";
pub const KEY_STATEMENT_AMBIGUOUS: &str = "xml.statement.ambiguous";
pub const KEY_STATEMENT_DUPLICATE: &str = "xml.statement.duplicate";
pub const KEY_FILE_UNPARSEABLE: &str = "xml.file.unparseable";
/// The requested `databaseId` variant does not exist and the default (no
/// `databaseId`) statement was rendered instead (C-54).
pub const KEY_DATABASE_ID_FALLBACK: &str = "xml.database_id.fallback";

/// The four statement tags of a MyBatis mapper.
pub const STATEMENT_TAGS: [&str; 4] = ["select", "insert", "update", "delete"];

/// A statement's key: MyBatis files statements by `(id, databaseId)`, not by
/// `id` alone — two statements may share an id as long as their `databaseId`
/// attributes differ (`XMLMapperBuilder.buildStatementFromContext`), and the
/// one that runs is picked by the `databaseId` the configured
/// `DatabaseIdProvider` answers for the live connection.
///
/// `database_id` is the attribute as written: `None` for no attribute, the
/// text otherwise. Comparison is by [`statement_matches_database_id`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StatementKey<'a> {
    pub id: &'a str,
    pub database_id: Option<&'a str>,
}

/// Whether a statement element is the variant a caller asking for `database_id`
/// gets to see.
///
/// `None` (the caller did not name a dialect, or named none) is the default
/// variant: the statement with no `databaseId` attribute. `Some(db)` matches a
/// statement whose attribute reads the same, **ignoring case**: the attribute
/// is habitually lower-case in mappers (`"oracle"`) while the callers hand in
/// `Dialect::name()` (`Oracle`). MyBatis itself compares the provider's answer
/// verbatim; to be byte-exact with it, make this function case-sensitive — it
/// is the one place the rule lives.
pub fn statement_matches_database_id(element: &Element, database_id: Option<&str>) -> bool {
    match (element.attr("databaseId"), database_id) {
        (None, None) => true,
        (Some(actual), Some(wanted)) => actual.eq_ignore_ascii_case(wanted),
        _ => false,
    }
}

/// The one statement element matching `(id, database_id)`; `None` when there
/// is no such statement *or* more than one. `statement_id` accepts the bare id
/// or the namespace-qualified form.
fn find_statement_for<'a>(
    root: &'a Element,
    namespace: Option<&str>,
    statement_id: &str,
    database_id: Option<&str>,
) -> Option<&'a Element> {
    let mut matches = root
        .child_elements()
        .filter(|e| STATEMENT_TAGS.contains(&e.name.as_str()))
        .filter(|e| {
            let id = e.attr_or_empty("id");
            if id == statement_id {
                return true;
            }
            namespace
                .map(|ns| format!("{ns}.{id}") == statement_id)
                .unwrap_or(false)
        })
        .filter(|e| statement_matches_database_id(e, database_id));
    let first = matches.next()?;
    if matches.next().is_some() {
        return None;
    }
    Some(first)
}

/// Which variant of `statement_id` exists, for a caller that named a dialect
/// but may be asking for one this mapper does not have.
///
/// Ordered as MyBatis resolves it (`XMLMapperBuilder.buildStatementFromContext`
/// tries `id + databaseId` first and `id` alone second): the exact variant,
/// then the default one — and the default one carries
/// [`KEY_DATABASE_ID_FALLBACK`] so the reader knows the SQL shown is not the
/// SQL their database would run.
fn locate_statement<'a>(
    root: &'a Element,
    namespace: Option<&str>,
    statement_id: &str,
    database_id: Option<&str>,
) -> (Option<&'a Element>, Option<&'static str>) {
    match database_id {
        None => (
            find_statement_for(root, namespace, statement_id, None),
            None,
        ),
        Some(db) => {
            if let Some(found) = find_statement_for(root, namespace, statement_id, Some(db)) {
                return (Some(found), None);
            }
            (
                find_statement_for(root, namespace, statement_id, None),
                Some(KEY_DATABASE_ID_FALLBACK),
            )
        }
    }
}

/// Result confidence. `Unresolved` means "could not render"; it never carries
/// SQL, only the reason (`notes` / `message_keys`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Confidence {
    Exact,
    Partial,
    Unresolved,
}

/// One diagnostic attached to a render. `message_key` is stable and localised
/// elsewhere; `detail` is the machine-readable context (id, expression, …).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Note {
    pub message_key: String,
    pub detail: String,
}

/// A rendered statement.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RenderOutput {
    pub sql: String,
    pub params: Vec<Value>,
    pub confidence: Confidence,
    pub notes: Vec<Note>,
    pub message_keys: Vec<String>,
    /// Whether the statement source carries a `${…}` raw-substitution segment
    /// — the fact the pre-execution gate needs (U1 `hasDollarRawSegments`).
    ///
    /// Scope, per chain: the XML / annotation chains fill it from the
    /// **parse-phase** node tree ([`render::has_dollar_token`] — true when the
    /// built `SqlNode` tree has a text node with a live `${}` token, whatever
    /// branch truth or substitution success later is, and including `${}`
    /// inside SQL string literals); iBatis fills it from rendered `$x$` values
    /// (a `$x$` whose value is null renders nothing, so it does not set this);
    /// the wrapper chain and renders refused before the tree exists leave it
    /// `false`.
    ///
    /// Deliberately **not** derived from [`Self::dollar_raw_count`] (the two
    /// are different facts, see that field's note). Omitted from JSON when
    /// false so the existing wire shape is unchanged for renders without raw
    /// segments.
    #[serde(default, skip_serializing_if = "is_false")]
    pub has_dollar_raw_segments: bool,
    /// `${}` raw-segment **site count**, from a different source than
    /// [`Self::has_dollar_raw_segments`] (the contract forbids deriving one
    /// from the other): iBatis fills `$x$` sites (`ibatis::token::DollarOutcome
    /// ::site_count`, including sites whose value is null); a bare-SQL caller
    /// fills it with [`crate::core::contract::count_dollar_raw_sites`] (the
    /// string-aware scan: single-quoted literals, `--` / `/* */` comments and
    /// `\${` escapes are not sites); the XML / annotation chains leave it `0`
    /// (they only fill the boolean above).
    #[serde(default, skip_serializing_if = "is_zero")]
    pub dollar_raw_count: usize,
}

fn is_false(value: &bool) -> bool {
    !*value
}

fn is_zero(value: &usize) -> bool {
    *value == 0
}

impl RenderOutput {
    /// One `[key] detail` line per note, plus a bare `[key]` for a key with no
    /// note — the raw, unlocalised shape. Lives here so every caller words the
    /// *structure* the same way; the UI copies (workbench, hover, preview)
    /// localise the text through `i18n::reason_body`, which this core module
    /// cannot reach (integration tests compile it standalone via `#[path]`).
    pub fn reason_lines(&self) -> Vec<String> {
        let mut lines: Vec<String> = self
            .notes
            .iter()
            .map(|note| format!("[{}] {}", note.message_key, note.detail))
            .collect();
        for key in &self.message_keys {
            if !self.notes.iter().any(|note| &note.message_key == key) {
                lines.push(format!("[{key}]"));
            }
        }
        lines
    }

    pub(crate) fn unresolved(key: &str, detail: impl Into<String>) -> Self {
        Self {
            sql: String::new(),
            params: Vec::new(),
            confidence: Confidence::Unresolved,
            notes: vec![Note {
                message_key: key.to_string(),
                detail: detail.into(),
            }],
            message_keys: vec![key.to_string()],
            has_dollar_raw_segments: false,
            dollar_raw_count: 0,
        }
    }

    /// Assembles a render plus the `#{}` placeholder metadata (C06).
    ///
    /// The names come from the un-tokenised SQL, which is why assembly has to
    /// run here: once `parse_parameters` turned a placeholder into `?`, the
    /// name is gone. `RenderOutput` keeps its public shape — the extra list is
    /// the caller's, so no other render path has to know about it.
    pub(crate) fn assemble_detailed(
        ctx: render::RenderCtx,
        raw_sql: &str,
    ) -> (Self, Vec<render::ParameterMeta>) {
        let mut notes = ctx.notes;
        let mut message_keys: Vec<String> = Vec::new();
        fn push_key(key: &str, keys: &mut Vec<String>) {
            if !keys.iter().any(|k| k == key) {
                keys.push(key.to_string());
            }
        }
        if let Some((key, detail)) = ctx.unresolved {
            notes.push(Note {
                message_key: key.clone(),
                detail,
            });
            push_key(&key, &mut message_keys);
            return (
                Self {
                    sql: String::new(),
                    params: Vec::new(),
                    confidence: Confidence::Unresolved,
                    notes: finalize_notes(notes),
                    message_keys,
                    has_dollar_raw_segments: false,
                    dollar_raw_count: 0,
                },
                Vec::new(),
            );
        }
        for note in &notes {
            push_key(&note.message_key, &mut message_keys);
        }
        let (sql, params, metas) = render::parse_parameters_meta(raw_sql, &ctx.bindings);
        let confidence = if ctx.partial {
            Confidence::Partial
        } else {
            Confidence::Exact
        };
        (
            Self {
                sql,
                params,
                confidence,
                notes: finalize_notes(notes),
                message_keys,
                has_dollar_raw_segments: false,
                dollar_raw_count: 0,
            },
            metas,
        )
    }
}

fn finalize_notes(notes: Vec<Note>) -> Vec<Note> {
    let mut seen = BTreeSet::new();
    let mut out = Vec::new();
    for note in notes {
        let key = format!("{}\u{0}{}", note.message_key, note.detail);
        if seen.insert(key) {
            out.push(note);
        }
    }
    out
}

/// What decides a statement's `<if>` / `<when>` branches during a render
/// (C07).
///
/// The preview page can switch a branch on or off, and its default is the
/// statement's *shape* (every branch that adds a clause on). Every other
/// caller — commands, MCP, providers — must keep evaluating the expressions,
/// because it renders the SQL a real call would produce. Three states keep the
/// two apart instead of silently changing what the shared render means.
#[derive(Debug, Clone, Copy)]
pub enum ConditionSwitches<'a> {
    /// Evaluate the `test` expressions (the historical behaviour).
    Evaluate,
    /// The preview's default truth (see `render::collect_conditions`).
    Defaults,
    /// The page's own switches: ids absent from the map keep their default.
    Page(&'a BTreeMap<String, bool>),
}

/// A rendered statement with the two lists the preview pane draws: the
/// `#{}` placeholders in SQL order (C06) and the condition switches of the
/// statement's tree (C07).
///
/// [`RenderOutput`] keeps its public shape for every other caller; this type is
/// what the workbench asks for.
#[derive(Debug, Clone, PartialEq)]
pub struct DetailedRender {
    pub output: RenderOutput,
    pub params: Vec<render::ParameterMeta>,
    pub conditions: Vec<render::ConditionView>,
}

impl DetailedRender {
    fn plain(output: RenderOutput) -> Self {
        Self {
            output,
            params: Vec::new(),
            conditions: Vec::new(),
        }
    }
}

/// Renders one statement of one mapper document.
///
/// `statement_id` accepts the bare id (`findById`) or the namespace-qualified
/// form (`com.example.UserMapper.findById`). Cross-namespace includes are not
/// resolvable here and degrade to the missing-include placeholder; use
/// [`MapperSet`] for that.
pub fn render_statement(xml: &str, statement_id: &str, params: &Value) -> RenderOutput {
    render_statement_detailed(xml, statement_id, params).output
}

/// [`render_statement`] with the placeholder and condition lists (C06/C07).
pub fn render_statement_detailed(xml: &str, statement_id: &str, params: &Value) -> DetailedRender {
    render_statement_detailed_with(xml, statement_id, params, ConditionSwitches::Evaluate)
}

/// [`render_statement_detailed`] with an explicit switch policy.
pub fn render_statement_detailed_with(
    xml: &str,
    statement_id: &str,
    params: &Value,
    switched: ConditionSwitches<'_>,
) -> DetailedRender {
    render_statement_for_detailed(xml, statement_id, None, params, switched)
}

/// [`render_statement_detailed`] for one `databaseId` variant (C-54).
///
/// `database_id` is the dialect the caller wants the SQL for (`Some("oracle")`),
/// or `None` for the statement without a `databaseId`. When the exact variant
/// is missing the default statement is rendered with a
/// [`KEY_DATABASE_ID_FALLBACK`] note; when there is no default either, the
/// result is the ordinary `xml.statement.not_found`.
pub fn render_statement_for_detailed(
    xml: &str,
    statement_id: &str,
    database_id: Option<&str>,
    params: &Value,
    switched: ConditionSwitches<'_>,
) -> DetailedRender {
    let root = match xmltree::parse_document(xml) {
        Ok(root) => root,
        Err(e) => {
            // A document refused for nesting depth is still an unrenderable
            // input, but the reason is the depth limit, not bad syntax.
            let key = if e.too_deep {
                render::KEY_TOO_DEEP
            } else {
                KEY_PARSE_FAILED
            };
            return DetailedRender::plain(RenderOutput::unresolved(key, e.message));
        }
    };
    if root.name != "mapper" {
        return DetailedRender::plain(RenderOutput::unresolved(
            KEY_ROOT_INVALID,
            format!("root element is <{}>, expected <mapper>", root.name),
        ));
    }
    let namespace = root.attr("namespace");
    let (element, fallback) = locate_statement(&root, namespace, statement_id, database_id);
    let Some(element) = element else {
        return DetailedRender::plain(RenderOutput::unresolved(
            KEY_STATEMENT_NOT_FOUND,
            statement_id.to_string(),
        ));
    };
    let fragments = include::collect_fragments(&root);
    let mut detailed = render_element(
        element,
        &fragments,
        &BTreeMap::new(),
        namespace,
        params,
        switched,
    );
    if let Some(key) = fallback {
        mark_fallback(&mut detailed, key, statement_id, database_id);
    }
    detailed
}

/// Attach the "this is the default statement, not the variant you asked for"
/// note to a rendered fallback (C-54). The render keeps its SQL and its
/// confidence class, and becomes `partial`.
fn mark_fallback(
    detailed: &mut DetailedRender,
    key: &'static str,
    statement_id: &str,
    database_id: Option<&str>,
) {
    let output = &mut detailed.output;
    if output.confidence == Confidence::Unresolved {
        // Nothing was rendered; the unresolved reason is the whole story.
        return;
    }
    let note = Note {
        message_key: key.to_string(),
        detail: format!(
            "{}{}",
            statement_id,
            database_id
                .map(|db| format!(" (databaseId=\"{db}\")"))
                .unwrap_or_default()
        ),
    };
    if !output.notes.contains(&note) {
        output.notes.push(note);
    }
    if !output.message_keys.iter().any(|k| k == key) {
        output.message_keys.push(key.to_string());
    }
    output.confidence = Confidence::Partial;
}

/// [`render_statement`] for one `databaseId` variant (C-54); see
/// [`render_statement_for_detailed`].
pub fn render_statement_for(
    xml: &str,
    statement_id: &str,
    database_id: Option<&str>,
    params: &Value,
) -> RenderOutput {
    render_statement_for_detailed(
        xml,
        statement_id,
        database_id,
        params,
        ConditionSwitches::Evaluate,
    )
    .output
}

fn render_element(
    element: &Element,
    local: &BTreeMap<String, Element>,
    cross: &BTreeMap<String, Element>,
    namespace: Option<&str>,
    params: &Value,
    switched: ConditionSwitches<'_>,
) -> DetailedRender {
    let mut statement = element.clone();
    let expansion = include::expand_includes(&mut statement, local, cross, namespace);
    if let Some((key, detail)) = expansion.fatal {
        let mut notes = expansion.notes;
        notes.push(Note {
            message_key: key.clone(),
            detail,
        });
        let mut keys = vec![key];
        for note in &notes {
            if !keys.iter().any(|k| k == &note.message_key) {
                keys.push(note.message_key.clone());
            }
        }
        return DetailedRender::plain(RenderOutput {
            sql: String::new(),
            params: Vec::new(),
            confidence: Confidence::Unresolved,
            notes: finalize_notes(notes),
            message_keys: keys,
            has_dollar_raw_segments: false,
            dollar_raw_count: 0,
        });
    }
    let node = match script::build(&statement) {
        Ok(node) => node,
        Err(e) => {
            return DetailedRender::plain(RenderOutput::unresolved(e.message_key, e.detail));
        }
    };
    render_nodes_detailed(&node, params, expansion.partial, expansion.notes, switched)
}

/// Renders an already-built node tree (used by annotations).
pub fn render_nodes(
    node: &script::SqlNode,
    params: &Value,
    partial: bool,
    notes: Vec<Note>,
) -> RenderOutput {
    render_nodes_detailed(node, params, partial, notes, ConditionSwitches::Evaluate).output
}

/// [`render_nodes`] with the condition switches and the detail lists (C06/C07).
///
/// `switched` decides the branches: [`ConditionSwitches::Evaluate`] keeps the
/// historical behaviour (the `test` expressions decide), `Defaults` renders the
/// statement's shape for the preview, and `Page` layers the reader's switches
/// on top of those defaults. Whichever way it is called, the render runs on the
/// *effective* switches, so the SQL and the `conditions` list never disagree.
pub fn render_nodes_detailed(
    node: &script::SqlNode,
    params: &Value,
    partial: bool,
    notes: Vec<Note>,
    switched: ConditionSwitches<'_>,
) -> DetailedRender {
    // Checked before anything walks the tree: the depth guard inside
    // `render_node` would fire too late, because the condition collection pass
    // recurses over the same tree first — and a native stack overflow cannot
    // be caught (E-03). Measuring is iterative, so the check itself is safe.
    let depth = render::nest_depth(node);
    // Parse-phase `${}` fact: the tree exists before any branch is evaluated,
    // so this is independent of branch truth and of substitution success.
    let has_dollar_raw_segments = render::has_dollar_token(node);
    if depth > MAX_NEST_DEPTH {
        let mut found = notes;
        found.push(Note {
            message_key: render::KEY_TOO_DEEP.to_string(),
            detail: format!("element nesting is {depth} deep, the limit is {MAX_NEST_DEPTH}"),
        });
        return DetailedRender::plain(RenderOutput {
            sql: String::new(),
            params: Vec::new(),
            confidence: Confidence::Unresolved,
            notes: finalize_notes(found),
            message_keys: vec![render::KEY_TOO_DEEP.to_string()],
            has_dollar_raw_segments,
            dollar_raw_count: 0,
        });
    }
    // Collected before the render: the collection pass walks the whole tree,
    // while the render pass skips false branches. Both number the nodes by
    // position, so the two agree on every id.
    let defaults = render::collect_conditions(node);
    let mut effective: BTreeMap<String, bool> = BTreeMap::new();
    match switched {
        ConditionSwitches::Evaluate => {}
        ConditionSwitches::Defaults => {
            for view in &defaults {
                effective.insert(view.id.clone(), view.enabled);
            }
        }
        ConditionSwitches::Page(page) => {
            for view in &defaults {
                let enabled = page.get(&view.id).copied().unwrap_or(view.enabled);
                effective.insert(view.id.clone(), enabled);
            }
        }
    }
    let conditions = render::collect_conditions_with(node, &effective);
    let mut ctx = render::RenderCtx::new(params);
    ctx.partial = partial;
    ctx.notes = notes;
    ctx.conditions = effective;
    let raw = render::render_tree(node, &mut ctx);
    let (mut output, params) = RenderOutput::assemble_detailed(ctx, &raw);
    // The XML / annotation chains fill only the boolean fact (parse-phase
    // token presence); `dollar_raw_count` stays 0 — the contract states the
    // count comes from a different chain and must not be derived from this
    // boolean.
    output.has_dollar_raw_segments = has_dollar_raw_segments;
    DetailedRender {
        output,
        params,
        conditions,
    }
}

/// One loaded mapper document inside a [`MapperSet`].
struct MapperFile {
    namespace: Option<String>,
    fragments: BTreeMap<String, Element>,
    root: Element,
}

/// A statement located in a file (index into `MapperSet::files`).
struct StatementEntry {
    id: String,
    qualified: String,
    /// The `databaseId` attribute as written; `None` for the default variant.
    database_id: Option<String>,
    file: usize,
}

/// A load-time problem (file that cannot be parsed, duplicate id, …).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LoadIssue {
    pub path: String,
    pub message_key: String,
    pub detail: String,
}

/// Several mapper documents, so `namespace.id` includes resolve across files.
pub struct MapperSet {
    files: Vec<MapperFile>,
    fragments: BTreeMap<String, Element>,
    statements: Vec<StatementEntry>,
}

impl MapperSet {
    /// Parses every `(path, text)` pair. Files that fail to parse are reported
    /// in the returned issues and skipped; loading never panics.
    pub fn load(docs: &[(&str, &str)]) -> (Self, Vec<LoadIssue>) {
        let mut issues = Vec::new();
        let mut files: Vec<MapperFile> = Vec::new();
        let mut fragments: BTreeMap<String, Element> = BTreeMap::new();
        let mut statements: Vec<StatementEntry> = Vec::new();
        for (path, text) in docs {
            let root = match xmltree::parse_document(text) {
                Ok(root) => root,
                Err(e) => {
                    issues.push(LoadIssue {
                        path: (*path).to_string(),
                        message_key: if e.too_deep {
                            render::KEY_TOO_DEEP.to_string()
                        } else {
                            KEY_FILE_UNPARSEABLE.to_string()
                        },
                        detail: e.message,
                    });
                    continue;
                }
            };
            if root.name != "mapper" {
                issues.push(LoadIssue {
                    path: (*path).to_string(),
                    message_key: KEY_ROOT_INVALID.to_string(),
                    detail: format!("root element is <{}>", root.name),
                });
                continue;
            }
            let namespace = root.attr("namespace").map(|s| s.to_string());
            let local = include::collect_fragments(&root);
            let file_index = files.len();
            // Only qualified keys are shared across files: a bare refid means
            // "current namespace" in MyBatis, so registering `id` globally
            // could silently bind a fragment from an unrelated mapper.
            if let Some(ns) = &namespace {
                for (id, element) in &local {
                    let qualified = format!("{ns}.{id}");
                    match fragments.entry(qualified) {
                        std::collections::btree_map::Entry::Occupied(entry) => {
                            issues.push(LoadIssue {
                                path: (*path).to_string(),
                                message_key: KEY_STATEMENT_DUPLICATE.to_string(),
                                detail: entry.key().clone(),
                            });
                        }
                        std::collections::btree_map::Entry::Vacant(slot) => {
                            slot.insert(element.clone());
                        }
                    }
                }
            }
            for element in root.child_elements() {
                if !STATEMENT_TAGS.contains(&element.name.as_str()) {
                    continue;
                }
                let id = element.attr_or_empty("id").to_string();
                if id.is_empty() {
                    continue;
                }
                let qualified = match &namespace {
                    Some(ns) => format!("{ns}.{id}"),
                    None => id.clone(),
                };
                // MyBatis files statements by `(id, databaseId)`: the same id
                // twice with *different* `databaseId` attributes is the
                // ordinary way to write per-dialect variants, not a duplicate.
                let database_id = element.attr("databaseId").map(|s| s.to_string());
                let same_variant = |entry: &StatementEntry| {
                    entry.qualified == qualified
                        && entry.database_id.as_deref().map(|d| d.to_ascii_lowercase())
                            == database_id.as_deref().map(|d| d.to_ascii_lowercase())
                };
                if statements.iter().any(same_variant) {
                    issues.push(LoadIssue {
                        path: (*path).to_string(),
                        message_key: KEY_STATEMENT_DUPLICATE.to_string(),
                        detail: match &database_id {
                            Some(db) => format!("{qualified} (databaseId=\"{db}\")"),
                            None => qualified.clone(),
                        },
                    });
                    continue;
                }
                statements.push(StatementEntry {
                    id,
                    qualified,
                    database_id,
                    file: file_index,
                });
            }
            files.push(MapperFile {
                namespace,
                fragments: local,
                root,
            });
        }
        (
            Self {
                files,
                fragments,
                statements,
            },
            issues,
        )
    }

    /// All statement ids in both bare and qualified form (for tests and UI).
    pub fn statement_ids(&self) -> Vec<String> {
        self.statements
            .iter()
            .flat_map(|e| {
                if e.id == e.qualified {
                    vec![e.id.clone()]
                } else {
                    vec![e.id.clone(), e.qualified.clone()]
                }
            })
            .collect()
    }

    /// Renders `qualified_id` (`namespace.id`) or a bare id unique in the set.
    pub fn render(&self, qualified_id: &str, params: &Value) -> RenderOutput {
        self.render_detailed(qualified_id, params, ConditionSwitches::Evaluate)
            .output
    }

    /// [`MapperSet::render`] with the parameter and condition lists, and an
    /// explicit branch policy (C06/C07).
    pub fn render_detailed(
        &self,
        qualified_id: &str,
        params: &Value,
        switched: ConditionSwitches<'_>,
    ) -> DetailedRender {
        self.render_detailed_for(qualified_id, None, params, switched)
    }

    /// [`MapperSet::render_detailed`] for one `databaseId` variant (C-54);
    /// the lookup order is that of [`render_statement_for_detailed`].
    pub fn render_detailed_for(
        &self,
        qualified_id: &str,
        database_id: Option<&str>,
        params: &Value,
        switched: ConditionSwitches<'_>,
    ) -> DetailedRender {
        // Two variants of one id (a default and an `oracle` one) are two
        // entries, so the id alone would read as "ambiguous". A caller that
        // named no dialect gets the default variant; the same-key rule that
        // decides a duplicate at load time decides the match here.
        let wanted = database_id.map(|db| db.to_ascii_lowercase());
        let exact: Vec<&StatementEntry> = self
            .statements
            .iter()
            .filter(|e| e.qualified == qualified_id)
            .collect();
        let by_id: Vec<&StatementEntry> = if exact.is_empty() {
            self.statements
                .iter()
                .filter(|e| e.id == qualified_id)
                .collect()
        } else {
            exact
        };
        let mut matches: Vec<&StatementEntry> = by_id
            .iter()
            .copied()
            .filter(|e| e.database_id.as_deref().map(|d| d.to_ascii_lowercase()) == wanted)
            .collect();
        let fallback = if matches.is_empty() && wanted.is_some() && !by_id.is_empty() {
            // No variant for the dialect asked for: the default statement is
            // what MyBatis would run, and what this renders — with a note.
            matches = by_id
                .iter()
                .copied()
                .filter(|e| e.database_id.is_none())
                .collect();
            matches.len() == 1
        } else {
            false
        };
        let render = |entry: &StatementEntry| -> Option<DetailedRender> {
            let file = &self.files[entry.file];
            let element = file
                .root
                .child_elements()
                .find(|e| {
                    STATEMENT_TAGS.contains(&e.name.as_str())
                        && e.attr_or_empty("id") == entry.id
                        && e.attr("databaseId") == entry.database_id.as_deref()
                })
                .cloned();
            let Some(element) = element else {
                return None;
            };
            Some(render_element(
                &element,
                &file.fragments,
                &self.fragments,
                file.namespace.as_deref(),
                params,
                switched,
            ))
        };
        match matches.len() {
            0 => DetailedRender::plain(RenderOutput::unresolved(
                KEY_STATEMENT_NOT_FOUND,
                qualified_id.to_string(),
            )),
            1 => match render(matches[0]) {
                Some(mut detailed) => {
                    if fallback {
                        mark_fallback(
                            &mut detailed,
                            KEY_DATABASE_ID_FALLBACK,
                            qualified_id,
                            database_id,
                        );
                    }
                    detailed
                }
                None => DetailedRender::plain(RenderOutput::unresolved(
                    KEY_STATEMENT_NOT_FOUND,
                    qualified_id.to_string(),
                )),
            },
            _ => DetailedRender::plain(RenderOutput::unresolved(
                KEY_STATEMENT_AMBIGUOUS,
                qualified_id.to_string(),
            )),
        }
    }

    /// [`MapperSet::render`] for one `databaseId` variant (C-54).
    pub fn render_for(
        &self,
        qualified_id: &str,
        database_id: Option<&str>,
        params: &Value,
    ) -> RenderOutput {
        self.render_detailed_for(
            qualified_id,
            database_id,
            params,
            ConditionSwitches::Evaluate,
        )
        .output
    }

    /// Which `databaseId` variants exist for `qualified_id`: `None` once if
    /// the default statement is there, `Some(db)` for each declared variant,
    /// in document order. Empty when the id has no statement. Lets a caller
    /// list and dispatch every variant of a doubly written id instead of
    /// seeing it as ambiguous (C-54 / A-31).
    pub fn statement_variants(&self, qualified_id: &str) -> Vec<Option<String>> {
        let exact: Vec<&StatementEntry> = self
            .statements
            .iter()
            .filter(|e| e.qualified == qualified_id)
            .collect();
        let by_id: Vec<&StatementEntry> = if exact.is_empty() {
            self.statements
                .iter()
                .filter(|e| e.id == qualified_id)
                .collect()
        } else {
            exact
        };
        by_id.into_iter().map(|e| e.database_id.clone()).collect()
    }

    /// Every `<resultMap>` of every loaded document, in load order (C-58).
    ///
    /// The column ↔ property knowledge a mapper file carries, for a caller
    /// that has to answer "which column is `createdAt`" — see
    /// [`result_map`]. Computed on demand: nothing in the render needs it, so
    /// loading does not pay for it.
    pub fn result_maps(&self) -> Vec<result_map::ResultMap> {
        self.files
            .iter()
            .flat_map(|file| result_map::collect_result_maps(&file.root))
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    /// Collapses runs of whitespace. XML text nodes keep the source indentation
    /// and sibling segments are joined with one space, exactly like the
    /// reference engine; assertions on multi-line fixtures compare the
    /// whitespace-normalised form.
    fn compact(sql: &str) -> String {
        sql.split_whitespace().collect::<Vec<_>>().join(" ")
    }

    const MAPPER: &str = r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE mapper PUBLIC "-//mybatis.org//DTD Mapper 3.0//EN" "http://mybatis.org/dtd/mybatis-3-mapper.dtd">
<mapper namespace="com.example.UserMapper">
    <sql id="cols">id, name</sql>
    <select id="findById" resultType="User">
        SELECT <include refid="cols"/> FROM users WHERE id = #{id}
    </select>
    <update id="update">
        <set>
            <if test="name != null">name = #{name},</if>
            <if test="age != null">age = #{age},</if>
        </set>
        WHERE id = #{id}
    </update>
    <insert id="insert">
        INSERT INTO users (id, name) VALUES (#{id}, #{name})
    </insert>
    <delete id="deleteById">DELETE FROM users WHERE id = #{id}</delete>
</mapper>"#;

    #[test]
    fn renders_a_statement_by_bare_id() {
        let out = render_statement(MAPPER, "findById", &json!({"id": 3}));
        assert_eq!(out.confidence, Confidence::Exact);
        assert_eq!(compact(&out.sql), "SELECT id, name FROM users WHERE id = ?");
        assert_eq!(out.params, vec![json!(3)]);
        assert!(out.notes.is_empty());
    }

    #[test]
    fn renders_a_statement_by_qualified_id() {
        let out = render_statement(MAPPER, "com.example.UserMapper.findById", &json!({"id": 3}));
        assert_eq!(out.confidence, Confidence::Exact);
        assert!(out.sql.contains("FROM users"));
    }

    #[test]
    fn update_uses_set_and_drops_the_last_comma() {
        let out = render_statement(
            MAPPER,
            "update",
            &json!({"name": "Ada", "age": 36, "id": 3}),
        );
        assert_eq!(out.confidence, Confidence::Exact);
        assert_eq!(compact(&out.sql), "SET name = ?, age = ? WHERE id = ?");
        assert_eq!(out.params, vec![json!("Ada"), json!(36), json!(3)]);
    }

    #[test]
    fn update_with_one_branch_still_drops_the_comma() {
        let out = render_statement(MAPPER, "update", &json!({"name": "Ada", "id": 3}));
        assert_eq!(compact(&out.sql), "SET name = ? WHERE id = ?");
    }

    #[test]
    fn missing_statement_is_unresolved_with_empty_sql() {
        let out = render_statement(MAPPER, "nope", &json!({}));
        assert_eq!(out.confidence, Confidence::Unresolved);
        assert_eq!(out.sql, "");
        assert_eq!(out.message_keys, vec![KEY_STATEMENT_NOT_FOUND]);
    }

    #[test]
    fn malformed_xml_is_unresolved() {
        let out = render_statement("<mapper><select id='a'>", "a", &json!({}));
        assert_eq!(out.confidence, Confidence::Unresolved);
        assert_eq!(out.message_keys, vec![KEY_PARSE_FAILED]);
    }

    #[test]
    fn wrong_root_is_unresolved() {
        let out = render_statement("<configuration/>", "a", &json!({}));
        assert_eq!(out.confidence, Confidence::Unresolved);
        assert_eq!(out.message_keys, vec![KEY_ROOT_INVALID]);
    }

    #[test]
    fn confidence_serialises_snake_case() {
        assert_eq!(
            serde_json::to_string(&Confidence::Unresolved).unwrap(),
            "\"unresolved\""
        );
        assert_eq!(
            serde_json::to_string(&Confidence::Partial).unwrap(),
            "\"partial\""
        );
    }

    const CROSS_A: &str = r#"<mapper namespace="a">
        <sql id="shared">id, name</sql>
        <select id="one"><include refid="shared"/> FROM t</select>
    </mapper>"#;

    const CROSS_B: &str = r#"<mapper namespace="b">
        <select id="two">SELECT <include refid="a.shared"/> FROM t</select>
        <select id="three">SELECT <include refid="missing.frag"/> FROM t</select>
    </mapper>"#;

    #[test]
    fn mapper_set_resolves_cross_namespace_include() {
        let (set, issues) = MapperSet::load(&[("a.xml", CROSS_A), ("b.xml", CROSS_B)]);
        assert!(issues.is_empty(), "{issues:?}");
        let out = set.render("b.two", &json!({}));
        assert_eq!(out.confidence, Confidence::Exact);
        assert_eq!(compact(&out.sql), "SELECT id, name FROM t");
    }

    #[test]
    fn mapper_set_missing_cross_include_is_partial_with_placeholder() {
        let (set, _) = MapperSet::load(&[("a.xml", CROSS_A), ("b.xml", CROSS_B)]);
        let out = set.render("b.three", &json!({}));
        assert_eq!(out.confidence, Confidence::Partial);
        assert_eq!(
            compact(&out.sql),
            "SELECT -- [mpsv] include not found: missing.frag FROM t"
        );
        assert!(
            out.message_keys
                .contains(&include::KEY_INCLUDE_NOT_FOUND.to_string())
        );
    }

    #[test]
    fn mapper_set_cycle_is_unresolved() {
        let xml = r#"<mapper namespace="a">
            <sql id="one"><include refid="two"/></sql>
            <sql id="two"><include refid="one"/></sql>
            <select id="s">SELECT <include refid="one"/></select>
        </mapper>"#;
        let (set, _) = MapperSet::load(&[("a.xml", xml)]);
        let out = set.render("a.s", &json!({}));
        assert_eq!(out.confidence, Confidence::Unresolved);
        assert_eq!(out.sql, "");
        assert_eq!(out.message_keys, vec![include::KEY_INCLUDE_CYCLE]);
    }

    #[test]
    fn mapper_set_reports_unparseable_files_and_duplicates() {
        let (set, issues) = MapperSet::load(&[
            ("bad.xml", "<mapper>"),
            (
                "a.xml",
                "<mapper namespace=\"a\"><select id=\"s\">1</select></mapper>",
            ),
            (
                "a2.xml",
                "<mapper namespace=\"a\"><select id=\"s\">2</select></mapper>",
            ),
        ]);
        assert_eq!(issues.len(), 2);
        assert_eq!(issues[0].message_key, KEY_FILE_UNPARSEABLE);
        assert_eq!(issues[1].message_key, KEY_STATEMENT_DUPLICATE);
        assert_eq!(set.render("a.s", &json!({})).sql, "1");
    }

    #[test]
    fn bare_refid_does_not_resolve_into_another_namespace() {
        let no_namespace = r#"<mapper><sql id="cols">x</sql><select id="s">SELECT <include refid="cols"/> FROM t</select></mapper>"#;
        let other = r#"<mapper namespace="b"><select id="t">SELECT <include refid="cols"/> FROM t</select></mapper>"#;
        let (set, _) = MapperSet::load(&[("a.xml", no_namespace), ("b.xml", other)]);
        // Same-file fragment still resolves.
        assert_eq!(compact(&set.render("s", &json!({})).sql), "SELECT x FROM t");
        // A bare refid in namespace `b` must not pick up the unrelated file's
        // fragment, even though it is the only `cols` in the set.
        let out = set.render("b.t", &json!({}));
        assert_eq!(out.confidence, Confidence::Partial);
        assert!(out.sql.contains("include not found: cols"));
    }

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
        format!("<mapper namespace=\"n\"><select id=\"s\">{body}</select></mapper>")
    }

    #[test]
    fn nesting_at_the_limit_renders_and_one_past_it_is_unresolved() {
        let ok = render_statement(&nested_ifs(MAX_NEST_DEPTH), "s", &json!({"a": 1}));
        assert_eq!(ok.confidence, Confidence::Exact);
        assert_eq!(ok.sql, "SELECT 1");

        let deep = render_statement(&nested_ifs(MAX_NEST_DEPTH + 1), "s", &json!({"a": 1}));
        assert_eq!(deep.confidence, Confidence::Unresolved);
        assert_eq!(deep.sql, "");
        assert_eq!(deep.message_keys, vec![render::KEY_TOO_DEEP.to_string()]);
    }

    #[test]
    fn a_document_deeper_than_the_parser_walks_is_refused_not_crashed() {
        // E-03: 400 nested `<if>`s overflowed the native stack in debug builds
        // (`0xc00000fd`, not a catchable panic). The parser refuses before the
        // tree exists, so every later recursion (build, include expansion,
        // clone, drop, render) is bounded.
        let out = render_statement(&nested_ifs(400), "s", &json!({"a": 1}));
        assert_eq!(out.confidence, Confidence::Unresolved);
        assert_eq!(out.sql, "");
        assert_eq!(out.message_keys, vec![render::KEY_TOO_DEEP.to_string()]);
        assert!(
            out.notes[0].detail.contains("nesting"),
            "{}",
            out.notes[0].detail
        );
    }

    #[test]
    fn mapper_set_unknown_id_is_unresolved() {
        let (set, _) = MapperSet::load(&[("a.xml", CROSS_A)]);
        let out = set.render("a.nope", &json!({}));
        assert_eq!(out.confidence, Confidence::Unresolved);
        assert_eq!(out.sql, "");
    }

    #[test]
    fn includes_nested_properties_and_dynamic_tags_are_expanded() {
        let xml = r#"<mapper namespace="n">
            <sql id="body"><if test="flag">${col} = #{v}</if></sql>
            <select id="s">SELECT <include refid="body"><property name="col" value="status"/></include> FROM t</select>
        </mapper>"#;
        let out = render_statement(xml, "s", &json!({"flag": true, "v": "A"}));
        assert_eq!(out.confidence, Confidence::Exact);
        assert_eq!(compact(&out.sql), "SELECT status = ? FROM t");
        assert_eq!(out.params, vec![json!("A")]);
    }

    #[test]
    fn where_foreach_statement_matches_reference_spacing() {
        let xml = r#"<mapper namespace="n"><select id="s">
            SELECT * FROM t
            <where><foreach collection="ids" item="id" open="id IN (" separator="," close=")">#{id}</foreach></where>
        </select></mapper>"#;
        let out = render_statement(xml, "s", &json!({"ids": [1, 2, 3]}));
        assert_eq!(out.confidence, Confidence::Exact);
        assert_eq!(compact(&out.sql), "SELECT * FROM t WHERE id IN (?,?,?)");
        assert_eq!(out.params, vec![json!(1), json!(2), json!(3)]);
    }

    // C-54: a statement doubly written with different `databaseId` ---------

    /// One id, three variants: a default and two dialect ones.
    const VARIANTS: &str = r#"<mapper namespace="n">
        <select id="page">SELECT * FROM t LIMIT #{n}</select>
        <select id="page" databaseId="oracle">SELECT * FROM t FETCH FIRST #{n} ROWS ONLY</select>
        <select id="page" databaseId="sqlserver">SELECT TOP #{n} * FROM t</select>
        <select id="onlyOracle" databaseId="oracle">SELECT 1 FROM dual</select>
    </mapper>"#;

    #[test]
    fn without_a_dialect_the_default_variant_is_what_renders() {
        // The historical meaning of `render_statement(xml, id, params)`: the
        // statement with no `databaseId`. It must still be the one that
        // renders now that the other variants are allowed to exist.
        let out = render_statement(VARIANTS, "page", &json!({"n": 5}));
        assert_eq!(out.confidence, Confidence::Exact);
        assert_eq!(compact(&out.sql), "SELECT * FROM t LIMIT ?");
        assert!(out.notes.is_empty(), "{:?}", out.notes);
    }

    #[test]
    fn a_dialect_picks_its_own_variant() {
        for (db, sql) in [
            ("oracle", "SELECT * FROM t FETCH FIRST ? ROWS ONLY"),
            ("sqlserver", "SELECT TOP ? * FROM t"),
        ] {
            let out = render_statement_for(VARIANTS, "page", Some(db), &json!({"n": 5}));
            assert_eq!(compact(&out.sql), sql, "databaseId={db}");
            assert_eq!(out.confidence, Confidence::Exact, "databaseId={db}");
            assert!(out.notes.is_empty(), "databaseId={db}: {:?}", out.notes);
        }
    }

    #[test]
    fn the_dialect_name_matches_case_insensitively() {
        // Callers hand in `Dialect::name()` (`Oracle`); the attribute is
        // habitually lower-case.
        let out = render_statement_for(VARIANTS, "page", Some("Oracle"), &json!({"n": 5}));
        assert_eq!(compact(&out.sql), "SELECT * FROM t FETCH FIRST ? ROWS ONLY");
    }

    #[test]
    fn a_missing_variant_falls_back_to_the_default_and_says_so() {
        // Asking for `postgres` on an id that has no such variant: the default
        // statement is what MyBatis would run. The SQL is rendered and the
        // note names the dialect that was wanted.
        let out = render_statement_for(VARIANTS, "page", Some("postgres"), &json!({"n": 5}));
        assert_eq!(compact(&out.sql), "SELECT * FROM t LIMIT ?");
        assert_eq!(out.confidence, Confidence::Partial);
        assert_eq!(out.message_keys, vec![KEY_DATABASE_ID_FALLBACK]);
        assert!(
            out.notes[0].detail.contains("postgres"),
            "{}",
            out.notes[0].detail
        );
    }

    #[test]
    fn a_dialect_only_statement_without_that_dialect_is_not_found() {
        // `onlyOracle` has no default: a caller on MySQL gets nothing to
        // render, and the reason is `not_found` — not a fallback note, and
        // not somebody else's variant.
        let out = render_statement_for(VARIANTS, "onlyOracle", Some("mysql"), &json!({}));
        assert_eq!(out.confidence, Confidence::Unresolved);
        assert_eq!(out.sql, "");
        assert_eq!(out.message_keys, vec![KEY_STATEMENT_NOT_FOUND]);
        // The default lookup (no dialect named) finds nothing either.
        let out = render_statement(VARIANTS, "onlyOracle", &json!({}));
        assert_eq!(out.confidence, Confidence::Unresolved);
        assert_eq!(out.message_keys, vec![KEY_STATEMENT_NOT_FOUND]);
        // ... and Oracle finds it.
        let out = render_statement_for(VARIANTS, "onlyOracle", Some("oracle"), &json!({}));
        assert_eq!(compact(&out.sql), "SELECT 1 FROM dual");
        assert_eq!(out.confidence, Confidence::Exact);
    }

    #[test]
    fn the_same_id_and_no_database_id_twice_is_still_not_found() {
        // The duplicate rule is unchanged for a real duplicate: two default
        // statements with one id are not variants.
        let xml =
            r#"<mapper><select id="s">SELECT 1</select><select id="s">SELECT 2</select></mapper>"#;
        let out = render_statement(xml, "s", &json!({}));
        assert_eq!(out.confidence, Confidence::Unresolved);
        assert_eq!(out.message_keys, vec![KEY_STATEMENT_NOT_FOUND]);
        let out = render_statement_for(xml, "s", Some("oracle"), &json!({}));
        assert_eq!(out.confidence, Confidence::Unresolved);
        assert_eq!(out.message_keys, vec![KEY_STATEMENT_NOT_FOUND]);
    }

    #[test]
    fn a_fallback_note_is_not_added_when_nothing_rendered() {
        // The fallback statement exists but is itself unrenderable (its
        // `<include>` is a cycle): the reason is the unresolved one alone.
        let xml = r#"<mapper namespace="n">
            <select id="s" databaseId="oracle">SELECT 1 FROM dual</select>
            <sql id="a"><include refid="b"/></sql>
            <sql id="b"><include refid="a"/></sql>
            <select id="s">SELECT <include refid="a"/></select>
        </mapper>"#;
        let out = render_statement_for(xml, "s", Some("mysql"), &json!({}));
        assert_eq!(out.confidence, Confidence::Unresolved);
        assert_eq!(
            out.message_keys,
            vec![include::KEY_INCLUDE_CYCLE.to_string()]
        );
    }

    #[test]
    fn a_variant_is_found_by_its_qualified_id_too() {
        let out = render_statement_for(VARIANTS, "n.page", Some("oracle"), &json!({"n": 5}));
        assert_eq!(compact(&out.sql), "SELECT * FROM t FETCH FIRST ? ROWS ONLY");
    }

    #[test]
    fn mapper_set_keeps_variants_and_reports_only_true_duplicates() {
        let (set, issues) = MapperSet::load(&[("v.xml", VARIANTS)]);
        assert!(
            issues.is_empty(),
            "three variants of one id are not duplicates: {issues:?}"
        );
        assert_eq!(
            compact(&set.render("n.page", &json!({"n": 5})).sql),
            "SELECT * FROM t LIMIT ?"
        );
        assert_eq!(
            compact(
                &set.render_for("n.page", Some("oracle"), &json!({"n": 5}))
                    .sql
            ),
            "SELECT * FROM t FETCH FIRST ? ROWS ONLY"
        );
        let fallback = set.render_for("n.page", Some("db2"), &json!({"n": 5}));
        assert_eq!(fallback.confidence, Confidence::Partial);
        assert_eq!(fallback.message_keys, vec![KEY_DATABASE_ID_FALLBACK]);
        // A bare id resolves to its variant too.
        assert_eq!(
            compact(
                &set.render_for("page", Some("sqlserver"), &json!({"n": 5}))
                    .sql
            ),
            "SELECT TOP ? * FROM t"
        );
    }

    #[test]
    fn mapper_set_lists_the_variants_of_one_id() {
        let (set, _) = MapperSet::load(&[("v.xml", VARIANTS)]);
        assert_eq!(
            set.statement_variants("n.page"),
            vec![
                None,
                Some("oracle".to_string()),
                Some("sqlserver".to_string())
            ]
        );
        assert_eq!(
            set.statement_variants("n.onlyOracle"),
            vec![Some("oracle".to_string())]
        );
        assert!(set.statement_variants("n.nope").is_empty());
    }

    #[test]
    fn mapper_set_reports_a_true_duplicate_by_id_and_database_id() {
        let a = r#"<mapper namespace="a"><select id="s" databaseId="oracle">1</select><select id="s" databaseId="mysql">2</select></mapper>"#;
        let (set, issues) = MapperSet::load(&[("a.xml", a)]);
        assert!(issues.is_empty(), "{issues:?}");
        assert_eq!(set.render_for("a.s", Some("mysql"), &json!({})).sql, "2");
        // The same `oracle` variant again in a second file is the duplicate.
        let b = r#"<mapper namespace="a"><select id="s" databaseId="oracle">3</select></mapper>"#;
        let (set2, issues2) = MapperSet::load(&[("a.xml", a), ("b.xml", b)]);
        assert_eq!(issues2.len(), 1, "{issues2:?}");
        assert_eq!(issues2[0].message_key, KEY_STATEMENT_DUPLICATE);
        assert!(
            issues2[0].detail.contains("databaseId"),
            "{}",
            issues2[0].detail
        );
        // The first `oracle` variant stays the one that renders.
        assert_eq!(set2.render_for("a.s", Some("oracle"), &json!({})).sql, "1");
    }

    // C-58: the `<resultMap>` index -----------------------------------------

    #[test]
    fn a_mapper_set_exposes_the_result_maps_of_every_loaded_file() {
        let a = r#"<mapper namespace="a">
            <resultMap id="Base" type="com.x.Base"><id column="id" property="id"/></resultMap>
            <select id="s">SELECT 1</select>
        </mapper>"#;
        let b = r#"<mapper namespace="b">
            <resultMap id="UserMap" type="com.x.User" extends="Base">
                <result column="created_at" property="createdAt"/>
            </resultMap>
        </mapper>"#;
        let (set, issues) = MapperSet::load(&[("a.xml", a), ("b.xml", b)]);
        assert!(issues.is_empty(), "{issues:?}");
        let maps = set.result_maps();
        assert_eq!(maps.len(), 2);
        let user = result_map::find_result_map(&maps, "b.UserMap").expect("b.UserMap");
        assert_eq!(user.column_for_property("createdAt"), Some("created_at"));
        assert_eq!(user.namespace.as_deref(), Some("b"));
        // A bare id still resolves; another namespace's map does not.
        assert!(result_map::find_result_map(&maps, "Base").is_some());
        assert!(result_map::find_result_map(&maps, "a.UserMap").is_none());
    }
}
