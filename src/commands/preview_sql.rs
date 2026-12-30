//! `preview-sql`: send a statement to the SQL preview.
//!
//! The IntelliJ edition opens `SqlPreviewDialog`, a modal dialog, from the
//! mapper gutter icon and from `Alt+Shift+Q`. Since API 1.18 the platform has
//! the same shell (`[[contributes.dialogs]]`), so those entries now open
//! `sqlv-preview` — the dialog `preview.presentation` names by default. A user
//! who prefers the pre-dialog shell sets that key to `tab` and gets the fifth
//! tab of the `sqlv-logs` tool window. The render is the same either way —
//! `core::xml` for mapper statements, the workbench's own input path for SQL
//! text — only the shell differs.
//!
//! ## Argument matrix
//!
//! | argument | what is previewed |
//! | --- | --- |
//! | `<mapper.xml>#<statement>` | that statement (bare id or `namespace.id`) |
//! | `<sqlMap.xml>#<statement>` | the same shape for an iBatis 2 document (root `<sqlMap>`) |
//! | `<mapper.xml>` / `@<mapper.xml>` / `<sqlMap.xml>` | every statement; the first one in the tab (iBatis: only when the file holds one) |
//! | `<Mapper.java>#<method>` | the statement annotation on that method (`@Select` / `@Insert` / `@Update` / `@Delete`) |
//! | `<Mapper>#<method>` | the same, with the class looked up in the project index |
//! | `@<path>` / a readable bare path | the file, dispatched by type: mapper XML, iBatis `<sqlMap>`, Java annotations, otherwise SQL text |
//! | wrapper chain text | `render`ed through `analyze::wrapper` (the entity class is read from the project) |
//! | inline text | that text (XML is rendered, SQL is used verbatim) |
//! | none | the focused editor: the first non-empty selection, else the document |
//!
//! Lane F wired the three sources that had a renderer but no entry:
//! `core::annotation`, `core::ibatis` and `analyze::wrapper`. The "which source
//! is this" decision lives in `analyze::sources`, shared with the
//! `sqlv_render_sql` MCP tool; this module only adds the project lookups it
//! needs (an entity class, the file behind `Class#method`) and the preview
//! model shell.
//!
//! Every route ends in a model that carries `exact` / `partial` /
//! `unresolved`: an `unresolved` render fills `reason` and leaves `sql` empty.
//! Nothing here guesses — several annotated statements with no method and no
//! caret is an `unresolved` render listing what the file offers, not "the first
//! one".
//!
//! `editor.read` is optional. Without it the no-argument form reports
//! [`KEY_EDITOR_UNREADABLE`]; the argument forms keep working, which is the
//! documented degradation (a user who refuses the capability can still run the
//! command from the gutter or with a path).

use std::collections::BTreeSet;
use std::fmt::Write as _;

use openidea_plugin::{Document, Error, Invocation, Position, Range, host};
use serde_json::json;

use crate::analyze::sources::{self, KEY_IBATIS_STATEMENT_REQUIRED};
use crate::analyze::{EntityColumns, entity};
use crate::capture::bridge;
use crate::commands::class_lookup::{ClassHint, MAX_PARENT_LEVELS, resolve_class_path};
use crate::commands::common::{self, CliError};
use crate::core::dialect::infer;
use crate::core::xml::{Confidence, MapperSet, RenderOutput};
use crate::settings;
use crate::views::{log_panel, workbench};

/// Matches `[[contributes.commands]] id` in `plugin.toml`.
pub const ID: &str = "preview-sql";

/// What the command accepts as `arg` (also the text of a missing-argument error).
pub const USAGE: &str = "<mapper.xml|sqlMap.xml>#<statement> | <path> | <Class>#<method> | @<path> | <wrapper chain> | <SQL text> | (no argument: current editor)";

/// Same key `render-xml` reports, so the two commands describe an empty mapper
/// the same way.
pub const KEY_NO_STATEMENTS: &str = "render_xml.no_statements";

/// Nothing was handed over and no editor is focused (or the editor is empty).
pub const KEY_NO_INPUT: &str = "preview.error.no_input";

/// The focused editor exists but its text cannot be read (`editor.read` missing,
/// or the document changed between the two host calls).
pub const KEY_EDITOR_UNREADABLE: &str = "preview.error.editor_unreadable";

/// `Class#method` was given but no Java class of that name is in the project.
pub const KEY_ANNOTATION_CLASS_UNKNOWN: &str = "preview.error.annotation_class_unknown";

/// Used when the settings page has no dialect; the workbench does the same.
const FALLBACK_DIALECT: &str = "MySQL";

/// `MapperSet::load` reports malformed XML in `issues` and `mapper_model`
/// consequently returns `KEY_NO_STATEMENTS`; the file-level banner still needs
/// the real parse failure so a broken mapper shows the retry/settings notice.
fn xml_unparseable(ctx: &Invocation, path: &str) -> bool {
    if !path.to_ascii_lowercase().ends_with(".xml") {
        return false;
    }
    let Ok(text) = common::read_file(ctx, path) else {
        return false;
    };
    let (_, issues) = crate::core::xml::MapperSet::load(&[(path, &text)]);
    issues
        .iter()
        .any(|issue| issue.message_key == crate::core::xml::KEY_FILE_UNPARSEABLE)
}

/// Dispatch entry.
pub fn run(ctx: &Invocation, arg: Option<&str>) -> Result<Option<String>, Error> {
    // API 1.27 file-level banner for the two degraded states this command owns:
    // a parse failure and an unconfigured dialect. Same scope replaces; a
    // successful preview or a fixed setting clears the banner.
    let notice_path = crate::editor_notice::path_of(ctx, arg);
    let result = preview(ctx, arg);
    if let Some(path) = notice_path {
        match &result {
            Ok(_) => {
                // A malformed mapper is rendered as an `unresolved` model (the
                // diagnostics show in the preview), so `preview` returns Ok and
                // the file-level banner has to be raised on this path too.
                if crate::views::workbench::model().confidence == "unresolved"
                    && xml_unparseable(ctx, &path)
                {
                    if let Ok(notice) = crate::editor_notice::parse_failed(&path) {
                        let _ = crate::editor_notice::set(
                            &path,
                            crate::editor_notice::SCOPE_PARSE,
                            &notice,
                        );
                    }
                } else {
                    crate::editor_notice::clear(&path, crate::editor_notice::SCOPE_PARSE);
                }
                if common::configured_dialect().trim().is_empty() {
                    if let Ok(notice) = crate::editor_notice::dialect_missing() {
                        let _ = crate::editor_notice::set(
                            &path,
                            crate::editor_notice::SCOPE_DIALECT,
                            &notice,
                        );
                    }
                } else {
                    crate::editor_notice::clear(&path, crate::editor_notice::SCOPE_DIALECT);
                }
            }
            Err(err)
                if err.key == crate::core::xml::KEY_PARSE_FAILED
                    || err.key == crate::core::xml::KEY_FILE_UNPARSEABLE
                    || ((err.key == KEY_NO_STATEMENTS
                        || err.key == crate::core::xml::KEY_STATEMENT_NOT_FOUND)
                        && xml_unparseable(ctx, &path)) =>
            {
                crate::editor_notice::clear(&path, crate::editor_notice::SCOPE_DIALECT);
                if let Ok(notice) = crate::editor_notice::parse_failed(&path) {
                    let _ = crate::editor_notice::set(
                        &path,
                        crate::editor_notice::SCOPE_PARSE,
                        &notice,
                    );
                }
            }
            Err(_) => crate::editor_notice::clear(&path, crate::editor_notice::SCOPE_PARSE),
        }
    }
    match result {
        // The preview tab is the surface: success must not pop the Output tab
        // open on every gutter click or shortcut press. Failures still go to
        // Output (`common::fail`), because the reason is the content there.
        Ok(_) => Ok(None),
        Err(err) => common::fail(err),
    }
}

/// Resolve the input and render it into the workbench model.
///
/// Returns the model, a one-line description (kept for `preview-sql-diff`'s
/// diagnostics and tests), the raw input the diff view shows on its left side
/// (`preview-sql-diff`), and — for a wrapper chain — the projection the preview
/// keeps so the page can re-render without the host re-reading the entity.
pub fn model_for(ctx: &Invocation, arg: Option<&str>) -> Result<ModelFor, CliError> {
    let (mut model, detail, raw, context) = match resolve(ctx, arg)? {
        Input::Mapper {
            path,
            xml,
            statement,
        } => {
            let (model, rendered) = mapper_model(ctx, &path, &xml, statement.as_deref())?;
            let detail = format!(
                "{path}#{} (statements: {}, confidence: {}, sql: {} chars)",
                model.source,
                rendered.len(),
                model.confidence,
                model.sql.chars().count()
            );
            Ok((model, detail, xml, None))
        }
        Input::Ibatis {
            path,
            xml,
            statement,
        } => {
            let dialect = dialect_name(ctx, None);
            let (model, source) = ibatis_model(&path, &xml, statement.as_deref(), &dialect);
            let detail = format!(
                "{source} (kind: {}, confidence: {}, sql: {} chars)",
                non_empty(&model.kind),
                non_empty(&model.confidence),
                model.sql.chars().count()
            );
            Ok((model, detail, xml, None))
        }
        Input::Annotation {
            path,
            java,
            method,
            caret,
        } => {
            let dialect = dialect_name(ctx, None);
            let (model, source) =
                annotation_model(&path, &java, method.as_deref(), caret, &dialect);
            let detail = format!(
                "{source} (kind: {}, confidence: {}, sql: {} chars)",
                non_empty(&model.kind),
                non_empty(&model.confidence),
                model.sql.chars().count()
            );
            Ok((model, detail, java, None))
        }
        Input::Wrapper {
            text,
            source,
            class,
            projection,
        } => {
            let dialect = dialect_name(ctx, None);
            let (model, label, context) = wrapper_model(
                &text,
                source.as_deref(),
                class.as_deref(),
                &projection,
                &dialect,
            );
            let detail = format!(
                "{label} (kind: {}, confidence: {}, sql: {} chars)",
                non_empty(&model.kind),
                non_empty(&model.confidence),
                model.sql.chars().count()
            );
            Ok((model, detail, text, context))
        }
        Input::Text { text, source } => {
            let dialect = dialect_name(ctx, None);
            let mut model = workbench::render_input(&text, "", &dialect);
            if let Some(source) = &source {
                model.source = source.clone();
            }
            let detail = format!(
                "{} (kind: {}, confidence: {}, sql: {} chars)",
                source.as_deref().unwrap_or("<inline>"),
                non_empty(&model.kind),
                non_empty(&model.confidence),
                model.sql.chars().count()
            );
            Ok((model, detail, text, None))
        }
    }?;
    // C-63: an Oracle page has two shapes — the 12c+ `OFFSET…FETCH` this build
    // renders and the `ROWNUM` wrapper Hibernate 5.x sends — and nothing in this
    // edition probes which one runs (see `core::dialect::oracle_limit`). The
    // render therefore keeps the `FETCH` tail and says so, the way the
    // reference's `oracleLimitShapeWarning` does: the reader must not take the
    // preview for the only truth the runtime has.
    if let Some(note) = oracle_limit_note(&model.dialect, &model.sql) {
        if model.notes.is_empty() {
            model.notes = note;
        } else {
            model.notes.push('\n');
            model.notes.push_str(&note);
        }
    }
    Ok((model, detail, raw, context))
}

/// The C-63 note: an Oracle statement that carries a row-limit clause and says
/// nothing about which pagination shape the runtime uses.
///
/// `None` for every other dialect and for a statement with no limit — the note
/// is about the shape of a page, so it only appears where there is a page.
fn oracle_limit_note(dialect: &str, sql: &str) -> Option<String> {
    let entry = crate::core::dialect::resolve(dialect)?;
    if entry.capabilities.pagination != crate::core::dialect::PaginationStyle::OracleFetch {
        return None;
    }
    let key = crate::core::dialect::oracle_limit::hint_key(
        crate::core::dialect::oracle_limit::OracleLimitShape::UNKNOWN,
    )?;
    if !has_row_limit(sql) {
        return None;
    }
    Some(format!("[{key}] {}", crate::i18n::t(key)))
}

/// Does `sql` carry a top-level row limit — `LIMIT`, `OFFSET`, `FETCH` or
/// `ROWNUM` — at paren depth zero, outside string literals?
fn has_row_limit(sql: &str) -> bool {
    let mut depth = 0i32;
    let mut word = String::new();
    let mut quote: Option<char> = None;
    let mut out = false;
    let flush = |word: &mut String, depth: i32, out: &mut bool| {
        if depth == 0 {
            matches!(
                word.to_ascii_uppercase().as_str(),
                "LIMIT" | "OFFSET" | "FETCH" | "ROWNUM"
            )
            .then(|| *out = true);
        }
        word.clear();
    };
    for c in sql.chars() {
        if let Some(q) = quote {
            if c == q {
                quote = None;
            }
            continue;
        }
        match c {
            '\'' | '"' => {
                flush(&mut word, depth, &mut out);
                quote = Some(c);
            }
            '(' => {
                flush(&mut word, depth, &mut out);
                depth += 1;
            }
            ')' => {
                flush(&mut word, depth, &mut out);
                depth -= 1;
            }
            c if c.is_ascii_alphanumeric() || c == '_' => word.push(c),
            _ => flush(&mut word, depth, &mut out),
        }
        if out {
            return true;
        }
    }
    flush(&mut word, depth, &mut out);
    out
}

/// One resolved input: the model, its one-line summary, the raw text the diff
/// view shows, and the wrapper projection a re-render needs (if any).
pub type ModelFor = (
    workbench::WorkbenchModel,
    String,
    String,
    Option<workbench::WrapperContext>,
);

/// A model field that may legitimately be empty, for a one-line summary.
fn non_empty(value: &str) -> &str {
    if value.is_empty() { "none" } else { value }
}

/// Resolve the input, render it into the workbench model, push the log panel's
/// state with `selectTab = "preview"` and reveal the tool window.
fn preview(ctx: &Invocation, arg: Option<&str>) -> Result<String, CliError> {
    let (model, detail, raw, wrapper) = model_for(ctx, arg)?;

    // The same handshake as `open-workbench`: the page asks for the state again
    // once its script is ready (`preview-ready` in the dialog, `ready` in the
    // panel), so the plugin-side model has to be set as well as the push below.
    // Lane L45: the statement picker switches by id, so the host keeps the
    // mapper document when that is what was rendered. `model_for` returns the
    // raw input as the third value, which is the mapper XML for a mapper render
    // and the SQL text otherwise.
    let is_mapper = model.kind == workbench::KIND_XML;
    workbench::set_model(model);
    workbench::set_mapper_source(is_mapper.then_some(raw));
    // A wrapper render keeps its projection so the condition checkboxes can
    // re-render; `set_model` cleared it, so it goes in after.
    workbench::set_wrapper_context(wrapper);
    workbench::request_tab();
    workbench::request_input_replace();
    // Lane L48: the shell comes from `preview.presentation`; the dialog is a
    // view of its own, so it is revealed and posted to instead of the panel.
    let target = workbench::preview_target();
    // Best-effort (P22): the model is in the store and the page re-asks for it
    // on `preview-ready` / `ready`, so a refused push is a late page, not a
    // failed render. Only the reveal below can fail the command.
    let pushed = match target {
        workbench::PreviewTarget::Dialog => workbench::push_dialog(),
        workbench::PreviewTarget::Tab => log_panel::push_state(),
    };
    common::push_view_best_effort(target.view_id(), pushed);
    host::reveal_view(target.view_id())
        .map_err(|error| CliError::new(bridge::KEY_VIEW_UNAVAILABLE, error.to_string()))?;

    let mut out = String::new();
    let _ = writeln!(
        out,
        "-- preview-sql: {detail} -> {}#preview",
        target.view_id()
    );
    Ok(out)
}

/// The dialect the settings page declares, or [`FALLBACK_DIALECT`].
fn configured_dialect() -> String {
    let configured = common::configured_dialect();
    if configured.trim().is_empty() {
        // 方言没配 → 用兜底方言渲染，同时给一次「去设置里选方言」的提示（R-C / G1，
        // 只提示一次；用户关掉 `ui.dialectTip` 就不再提）。
        crate::onboarding::note_dialect_gap();
        FALLBACK_DIALECT.to_string()
    } else {
        configured
    }
}

/// The dialect a preview renders in: **evidence first, the setting last** (C-62).
///
/// Rungs, strongest first — each one answers `None` when it states nothing, and
/// the last rung is the configured setting *unchanged*, so a project with no
/// evidence behaves exactly as before:
///
/// 1. the driver of a **connected project data source**
///    (`Project::connected_data_sources`, API 1.21 — the host states the driver
///    id, never the URL, so no credential is ever read here). Several sources
///    that disagree are not evidence for either and fall through;
/// 2. the **`databaseId` attribute** of the statement being previewed, and only
///    when the statement leaves no choice (see [`statement_database_id`]);
/// 3. `dialect.default` (legacy `sql.dialect`), then [`FALLBACK_DIALECT`].
///
/// A host that denies `database.schema`, an untrusted project, a driver this
/// edition has no rendering dialect for (`clickhouse`, `db2`) and two sources
/// that disagree are all "no evidence", never an error and never a guess — the
/// setting decides, exactly as it did before this function grew evidence.
///
/// The captured-URL evidence the IntelliJ edition puts first
/// (`PreviewDialectResolver.kt`) is applied *before* this point: a captured row
/// carries its own dialect badge (`log_panel::row_dialect`) and the row
/// hand-off already renders with it.
fn dialect_name(ctx: &Invocation, statement_database_id: Option<&str>) -> String {
    project_dialect(ctx)
        .or_else(|| statement_database_id.and_then(infer::from_database_id))
        .map_or_else(configured_dialect, str::to_string)
}

/// The dialect the invoking window's connected data sources state, when they
/// state one ([`infer`] for the mapping and the disagreement rule).
fn project_dialect(ctx: &Invocation) -> Option<&'static str> {
    let sources = common::project(ctx)
        .ok()
        .and_then(|project| project.connected_data_sources().ok())
        .unwrap_or_default();
    infer::consensus(
        sources
            .iter()
            .map(|source| infer::from_driver(&source.driver)),
    )
}

/// The `databaseId` a mapper statement's variants agree on, when they leave no
/// choice.
///
/// A statement that exists only as `databaseId="oracle"` says the project runs
/// Oracle. One that exists both with and without a `databaseId` (or with two
/// different ones) says the file supports several databases — that is not
/// evidence for any of them, so it answers `None` and the setting decides.
fn statement_database_id(set: &MapperSet, id: &str) -> Option<String> {
    let variants = set.statement_variants(id);
    if variants.is_empty() || variants.iter().any(Option::is_none) {
        return None;
    }
    let names: Vec<Option<&'static str>> = variants
        .iter()
        .map(|variant| variant.as_deref().and_then(infer::from_database_id))
        .collect();
    // `consensus` is `Some` only when every variant named the same dialect, so
    // the first variant's raw attribute is the one to ask the render for.
    infer::consensus(names)?;
    variants.into_iter().next().flatten()
}

/// What the command resolved its input to.
enum Input {
    /// A mapper document (file or editor buffer) rendered through `core::xml`.
    Mapper {
        path: String,
        xml: String,
        /// `None` renders every statement (the first one in the tab).
        statement: Option<String>,
    },
    /// An iBatis 2 `<sqlMap>` document rendered through `core::ibatis`.
    Ibatis {
        path: String,
        xml: String,
        statement: Option<String>,
    },
    /// Java source whose `@Select` / `@Insert` / `@Update` / `@Delete` bodies are
    /// rendered through `core::annotation`. `method` and `caret` are the two
    /// ways to choose one; both `None` only works for a one-statement file.
    Annotation {
        path: String,
        java: String,
        method: Option<String>,
        caret: Option<usize>,
    },
    /// A `LambdaQueryWrapper` / `QueryWrapper` chain rendered through
    /// `analyze::wrapper`. The renderer needs a field→column projection;
    /// `projection` says whether the project could supply one.
    Wrapper {
        text: String,
        source: Option<String>,
        class: Option<String>,
        projection: Projection,
    },
    /// Free text: the workbench decides whether it is SQL or mapper XML.
    Text {
        text: String,
        source: Option<String>,
    },
}

fn resolve(ctx: &Invocation, arg: Option<&str>) -> Result<Input, CliError> {
    match arg.map(str::trim).filter(|text| !text.is_empty()) {
        Some(raw) => resolve_argument(ctx, raw),
        None => editor_input(ctx),
    }
}

fn resolve_argument(ctx: &Invocation, raw: &str) -> Result<Input, CliError> {
    // `<path>@<offset>`: what a Java gutter button passes. The offset is the
    // anchor's byte position, resolved here by the same span rule the caret
    // path uses, so an icon on an annotation and one on a wrapper chain share
    // one route.
    if let Some((path, offset)) = split_offset_arg(raw) {
        let java = common::read_file(ctx, &path)?;
        return Ok(java_at(ctx, &path, java, offset));
    }
    if let Some((path, statement)) = split_statement_arg(raw) {
        let xml = common::read_file(ctx, &path)?;
        // `<sqlMap>` and `<mapper>` both take `path#id`; the root element says
        // which renderer, not the file name.
        if sources::looks_like_ibatis(&xml) {
            return Ok(Input::Ibatis {
                path,
                xml,
                statement: Some(statement),
            });
        }
        return Ok(Input::Mapper {
            path,
            xml,
            statement: Some(statement),
        });
    }
    // `<Mapper.java>#<method>`: the path names the file, so no lookup is needed.
    if let Some((path, method)) = split_java_arg(raw) {
        let java = common::read_file(ctx, &path)?;
        return Ok(Input::Annotation {
            path,
            java,
            method: Some(method),
            caret: None,
        });
    }
    // `<Class>#<method>`: the class is looked up in the project index.
    if let Some((class, method)) = annotation_arg(raw) {
        return annotation_by_class(ctx, &class, Some(&method), None);
    }
    // A wrapper chain pasted inline or selected in an editor.
    if sources::looks_like_wrapper(raw) {
        return Ok(wrapper_input(ctx, raw, None));
    }
    // `@<path>` / bare path / inline text, with the same probe rules as
    // `open-workbench`: only an argument free of whitespace is tried as a file,
    // and a failed read falls back to literal text.
    let (text, source) = common::sql_arg(ctx, Some(raw))?;
    Ok(match source {
        // A whole file: its type decides before its content does.
        Some(path) => document_input(ctx, &path, text, None),
        None => text_input(ctx, text, None),
    })
}

/// `path#statement` for a mapper file. Inline SQL keeps its `#`: the prefix of
/// `… WHERE id = #{id}` contains whitespace, so it is never taken for a path.
fn split_statement_arg(arg: &str) -> Option<(String, String)> {
    let (path, statement) = arg.rsplit_once('#')?;
    let path = path.trim();
    let path = path.strip_prefix('@').unwrap_or(path);
    let statement = statement.trim();
    if path.is_empty() || statement.is_empty() {
        return None;
    }
    if path.chars().any(char::is_whitespace) {
        return None;
    }
    // Only an explicit mapper path is treated as `path#statement`; a bare
    // `/tmp/notes#1` stays literal text instead of becoming a read error.
    if !path.to_ascii_lowercase().ends_with(".xml") {
        return None;
    }
    Some((path.to_string(), statement.to_string()))
}

/// `path.java#method` → `(path, method)`.
fn split_java_arg(arg: &str) -> Option<(String, String)> {
    let (path, method) = arg.rsplit_once('#')?;
    let path = path.trim();
    let path = path.strip_prefix('@').unwrap_or(path);
    let method = method.trim();
    if path.is_empty() || path.chars().any(char::is_whitespace) {
        return None;
    }
    if !path.to_ascii_lowercase().ends_with(".java") || !is_identifier(method) {
        return None;
    }
    Some((path.to_string(), method.to_string()))
}

/// `path.java@<offset>` → `(path, offset)`: the argument a Java gutter button
/// passes.
///
/// Distinguishing it from `@<path>` (the "this is a path" prefix) is the `@`
/// position: a prefix form has no path before it, and the offset must be all
/// digits. A bare Java path with an `@` in its directory therefore still reads
/// as a path unless the tail after the last `@` is numeric.
fn split_offset_arg(arg: &str) -> Option<(String, usize)> {
    let (path, offset) = arg.rsplit_once('@')?;
    let path = path.trim();
    let offset = offset.trim();
    if path.is_empty() || path.chars().any(char::is_whitespace) {
        return None;
    }
    if !path.to_ascii_lowercase().ends_with(".java") {
        return None;
    }
    if offset.is_empty() || !offset.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    Some((path.to_string(), offset.parse().ok()?))
}

/// The input a Java document at a byte offset resolves to.
///
/// Three routes, narrowest first:
///
/// 1. an offset inside an annotated statement's method span is that statement,
///    whatever cursor position the icon was drawn from;
/// 2. an offset on a wrapper chain (or on a statement that continues one) is
///    that chain;
/// 3. an offset that is merely *inside a method* — the signature line, the
///    `return this.list(wrapper);` that consumes the chain — is the method's
///    own chain, the same text the method's gutter icon renders. Without this
///    step a caret in `listByLambdaQuery` answered "neither a wrapper chain nor
///    an annotation" about a method that has a four-call chain in it.
///
/// An offset that names none of the three is reported as "no input at this
/// position" instead of falling back to the whole file — the gutter only ever
/// points at something it found.
fn java_at(ctx: &Invocation, path: &str, java: String, offset: usize) -> Input {
    if let Some(statement) = sources::annotation_at(&java, offset) {
        return Input::Annotation {
            path: path.to_string(),
            java,
            method: statement.method_name.clone(),
            caret: Some(offset),
        };
    }
    if let Some(chain) = sources::wrapper_chain_at(&java, offset) {
        return wrapper_input(ctx, &chain, Some(path.to_string()));
    }
    if let Some(chain) = sources::method_chain_at(&java, offset) {
        return wrapper_input(ctx, &chain, Some(path.to_string()));
    }
    // The icon was drawn from a scan of the same text, so this only happens
    // when the file changed between the draw and the click. Rendering the whole
    // file as a chain would be the wrong statement; the annotation model
    // reports "no annotated statement" for it, which is the truth.
    Input::Annotation {
        path: path.to_string(),
        java,
        method: None,
        caret: Some(offset),
    }
}

/// `Class#method` (no path): the shape a user types to reach an annotated
/// mapper without opening the file.
///
/// The class part must contain a lower-case letter, so `SELECT#x` and other
/// upper-case SQL fragments keep being read as literal text.
fn annotation_arg(arg: &str) -> Option<(String, String)> {
    if arg.chars().any(char::is_whitespace) {
        return None;
    }
    let (class, method) = arg.rsplit_once('#')?;
    let class = class.trim();
    let method = method.trim();
    if class.is_empty() || !is_identifier(method) || !is_class_name(class) {
        return None;
    }
    Some((class.to_string(), method.to_string()))
}

fn is_class_name(text: &str) -> bool {
    text.chars().any(|ch| ch.is_lowercase()) && text.split('.').all(is_identifier)
}

fn is_identifier(text: &str) -> bool {
    let mut chars = text.chars();
    match chars.next() {
        Some(first) if first.is_alphabetic() || first == '_' || first == '$' => {}
        _ => return false,
    }
    chars.all(|ch| ch.is_alphanumeric() || ch == '_' || ch == '$')
}

/// The `Class#method` route: find the class file, then treat it like any other
/// annotated Java document.
fn annotation_by_class(
    ctx: &Invocation,
    class: &str,
    method: Option<&str>,
    caret: Option<usize>,
) -> Result<Input, CliError> {
    let path = resolve_class_path(ctx, class, None).ok_or_else(|| {
        CliError::new(
            KEY_ANNOTATION_CLASS_UNKNOWN,
            format!("{class}: no Java class of that name is in the project index"),
        )
    })?;
    let java = common::read_file(ctx, &path)?;
    Ok(Input::Annotation {
        path,
        java,
        method: method.map(str::to_string),
        caret,
    })
}

/// Text from a selection or inline argument: content decides.
fn text_input(ctx: &Invocation, text: String, source: Option<String>) -> Input {
    if looks_like_mapper(&text) {
        return Input::Mapper {
            path: source.unwrap_or_else(|| "<inline>".to_string()),
            xml: text,
            statement: None,
        };
    }
    if sources::looks_like_ibatis(&text) {
        return Input::Ibatis {
            path: source.unwrap_or_else(|| "<inline>".to_string()),
            xml: text,
            statement: None,
        };
    }
    if sources::looks_like_wrapper(&text) {
        return wrapper_input(ctx, &text, source);
    }
    Input::Text { text, source }
}

/// A whole file: its type decides first, its content second.
///
/// `caret` is the editor's cursor as a byte offset, when the caller has one
/// (`editor_input` does; a bare path argument does not). A-03: inside a mapper
/// XML the caret picks the statement — the reference's
/// `ConvertToSqlAction.kt:806-860` dispatches a document on "no statement / one
/// statement / several", and "the caret is in one" is the case that made
/// `Alt+Shift+Q` in a long mapper render the whole file instead of the statement
/// the user was looking at.
fn document_input(ctx: &Invocation, path: &str, text: String, caret: Option<usize>) -> Input {
    let lower = path.to_ascii_lowercase();
    if lower.ends_with(".java") {
        // Even a Java file with no annotation goes to the annotation model: it
        // renders `unresolved` with the reason there is no SQL (`preview.no_sql`
        // when the file carries no annotation at all), instead of pasting the
        // class into the preview as if it were SQL. A wrapper chain is the one
        // other source a Java file can be; the chain — never the whole file — is
        // what the renderer reads.
        if sources::annotation_statements(&text).is_empty()
            && let Some(chain) = sources::wrapper_chain_near(&text, None)
        {
            return wrapper_input(ctx, &chain, Some(path.to_string()));
        }
        return Input::Annotation {
            path: path.to_string(),
            java: text,
            method: None,
            caret,
        };
    }
    if lower.ends_with(".xml") && !looks_like_mapper(&text) && !sources::looks_like_ibatis(&text) {
        // A non-mapper XML file is not SQL; keep it as text so the workbench
        // reports an empty render instead of pasting markup as a statement.
        return Input::Text {
            text,
            source: Some(path.to_string()),
        };
    }
    // A-03: the caret's statement, when it is in one. `<mapper>` and `<sqlMap>`
    // both answer the same way — one statement element contains the caret.
    if let Some(id) = caret.and_then(|caret| statement_id_at(&text, caret)) {
        if sources::looks_like_ibatis(&text) {
            return Input::Ibatis {
                path: path.to_string(),
                xml: text,
                statement: Some(id),
            };
        }
        if looks_like_mapper(&text) {
            return Input::Mapper {
                path: path.to_string(),
                xml: text,
                statement: Some(id),
            };
        }
    }
    text_input(ctx, text, Some(path.to_string()))
}

/// The `id` of the statement whose element contains `offset` (A-03).
///
/// The innermost match wins: a `<select>` nested in nothing is the common case,
/// and a `<selectKey>` inside an `<insert>` must answer with its own id. Only
/// elements that carry an `id` count — a `<if>`/`<where>` has none, so the walk
/// lands on the statement that holds it.
fn statement_id_at(text: &str, offset: usize) -> Option<String> {
    let elements = crate::indexer::scan::elements(text);
    let root = elements
        .iter()
        .position(|element| element.parent.is_none())?;
    if !matches!(elements[root].name, "mapper" | "sqlMap") {
        return None;
    }
    let mut best: Option<(usize, String)> = None;
    for (index, element) in elements.iter().enumerate() {
        if index == root || !(element.start..element.end).contains(&offset) {
            continue;
        }
        let Some(id) = element
            .attr("id")
            .map(|attr| attr.value.trim())
            .filter(|id| !id.is_empty())
        else {
            continue;
        };
        let width = element.end - element.start;
        if best.as_ref().is_none_or(|(known, _)| width < *known) {
            best = Some((width, id.to_string()));
        }
    }
    best.map(|(_, id)| id)
}

/// What the project said about a wrapper's entity class.
///
/// The wrapper renderer cannot run without a field→column projection, and the
/// reason it has none is what the preview explains, so the four outcomes stay
/// apart instead of collapsing into "not found".
#[derive(Debug, Clone)]
enum Projection {
    /// The class was read; `fully_declared` is false when the table or a column
    /// came from MyBatis-Plus defaults, which makes the render `partial`.
    ///
    /// `columns` is boxed: the projection carries the entity's columns, the
    /// joined entities, the unread ancestors and the intercepts (about 320
    /// bytes), so inlining it would size this enum — and `Input` with it —
    /// after its rarest case.
    Read {
        columns: Box<EntityColumns>,
        fully_declared: bool,
        /// Ancestors the class extends but whose source the project index could
        /// not supply (a base class in a jar, a second-party package, a name the
        /// index does not know). The renderer uses this to explain an unmapped
        /// field instead of asserting the field does not exist.
        unread_parents: Vec<String>,
    },
    /// No indexed class of that name.
    Unknown,
    /// The class is indexed but its file could not be read.
    Unreadable,
    /// The class was read and declares no field this reader treats as a column.
    NoColumns,
}

/// The wrapper route: read the entity class, then let the renderer decide.
fn wrapper_input(ctx: &Invocation, text: &str, source: Option<String>) -> Input {
    let (class, projection) = wrapper_projection(ctx, text, source.as_deref());
    Input::Wrapper {
        text: text.to_string(),
        source,
        class,
        projection,
    }
}

/// Renders a wrapper fragment for a caller that is not the `preview-sql`
/// command: the preview panel's own input box, where the reader pasted a chain
/// instead of naming a file.
///
/// The analysis is the command's own — entity class from the text, projection
/// from the project index, then [`workbench::wrapper_model`] — so the panel and
/// the editor's gutter cannot disagree about the same chain. There is no source
/// file to hint with (`None`), so a project that holds two `User` classes
/// resolves by index order, exactly as `preview-sql` does for an inline chain.
///
/// Returns the model and, when a projection was read, the context the panel
/// keeps so a condition checkbox can re-render without re-reading the entity.
pub(crate) fn wrapper_model_from(
    ctx: &Invocation,
    text: &str,
) -> (workbench::WorkbenchModel, Option<workbench::WrapperContext>) {
    let dialect = dialect_name(ctx, None);
    let (class, projection) = wrapper_projection(ctx, text, None);
    let (model, _label, context) =
        wrapper_model(text, None, class.as_deref(), &projection, &dialect);
    (model, context)
}

/// The entity class a chain names and the field→column projection behind it.
fn wrapper_projection(
    ctx: &Invocation,
    text: &str,
    source: Option<&str>,
) -> (Option<String>, Projection) {
    let class = sources::wrapper_entity_class(text);
    // The file the chain was written in decides which `User` is meant; without
    // a readable file the lookup keeps the index order it always had.
    let hint = source.and_then(|path| ClassHint::read(ctx, path));
    let projection = match class.as_deref() {
        Some(class) => match read_class_chain(ctx, class, hint.as_ref()) {
            Projection::Read {
                columns,
                fully_declared,
                unread_parents,
            } => {
                // MPJ: every entity the chain joins needs its own projection —
                // the renderer maps `Car::getDeviceId` against it and takes its
                // table name for the join clause. A class the project cannot
                // resolve is simply absent from the list; the renderer then
                // refuses with the class named, rather than guessing a table.
                let mut columns = *columns;
                for joined in sources::wrapper_join_classes(text) {
                    if joined == class || columns.find(&joined).is_some() {
                        continue;
                    }
                    if let Projection::Read {
                        columns: joined_columns,
                        ..
                    } = read_class_chain(ctx, &joined, hint.as_ref())
                    {
                        columns = columns.with_related(*joined_columns);
                    }
                }
                // The switch and the logic-delete value are settings, not
                // annotations: apply them to every projection (the main table
                // and each joined entity) before the renderer sees it.
                apply_entity_intercepts(&mut columns);
                Projection::Read {
                    fully_declared,
                    columns: Box::new(columns),
                    unread_parents,
                }
            }
            other => other,
        },
        // No class in the source: the renderer reports that itself.
        None => Projection::Unknown,
    };
    (class, projection)
}

/// The field/column projection of `class`, with every ancestor the project
/// index can hand over.
///
/// The walk follows `extends` from the class up — subclasses first — reading
/// each body and merging as it goes ([`entity::parse_entity_chain`]). Two
/// cases end it early and are *not* the same as "no such field":
///
/// - an ancestor the index cannot resolve, or whose file cannot be read, is
///   recorded in `unread_parents`: a field may live there, so the renderer
///   must not blame the field;
/// - a name that appears twice (`A extends B extends A`) stops the walk instead
///   of looping.
///
/// This is also the per-entity projection MPJ joins need; it never recurses
/// into `leftJoin(Car.class, …)`, which is the caller's fan-out.
///
/// `hint` is the file the chain was written in: it decides which `User` is meant
/// when several modules declare one. Each level becomes the hint for its own
/// parent, so `BaseEntity` resolves inside the package that declares the class
/// extending it rather than the first one the index lists.
fn read_class_chain(ctx: &Invocation, class: &str, hint: Option<&ClassHint>) -> Projection {
    let mut texts: Vec<String> = Vec::new();
    let mut unread_parents: Vec<String> = Vec::new();
    let mut visited: BTreeSet<String> = BTreeSet::new();
    let mut current = Some(class.to_string());
    let mut level_hint: Option<ClassHint> = hint.map(|hint| ClassHint {
        path: hint.path.clone(),
        text: hint.text.clone(),
    });
    while let Some(name) = current {
        let simple = entity::simple_name(&name);
        if !visited.insert(simple.clone()) {
            // Already read: the chain loops back on itself.
            break;
        }
        if texts.len() == MAX_PARENT_LEVELS {
            unread_parents.push(simple);
            break;
        }
        let Some(path) = resolve_class_path(ctx, &name, level_hint.as_ref()) else {
            // The first class missing is the whole projection missing; an
            // ancestor missing leaves the rest of the chain readable.
            if texts.is_empty() {
                return Projection::Unknown;
            }
            unread_parents.push(simple);
            break;
        };
        let Ok(java) = common::read_file(ctx, &path) else {
            if texts.is_empty() {
                return Projection::Unreadable;
            }
            unread_parents.push(simple);
            break;
        };
        current = entity::superclass_of(&java);
        // The body just read is the hint for the class it extends.
        level_hint = Some(ClassHint {
            path: path.clone(),
            text: java.clone(),
        });
        texts.push(java);
    }

    let bodies: Vec<&str> = texts.iter().map(String::as_str).collect();
    let model = entity::parse_entity_chain(class, &bodies);
    // No column and no unread ancestor: the class really declares nothing this
    // reader maps. With an unread ancestor the renderer explains the gap.
    if model.columns.is_empty() && unread_parents.is_empty() {
        return Projection::NoColumns;
    }
    let mut columns = model.columns();
    columns.unread_parents = unread_parents.clone();
    Projection::Read {
        fully_declared: model.fully_declared(),
        columns: Box::new(columns),
        unread_parents,
    }
}

/// Applies the entity-interception settings to a wrapper projection.
///
/// `@Version` has no switch (the reference injects it whenever the entity
/// declares it). `@TableLogic` has one, and its value is the same setting the
/// XML path uses (`preview.logicDeleteValue`). The reference also injects into
/// joined entities, so every `related` projection is walked too.
fn apply_entity_intercepts(columns: &mut EntityColumns) {
    let enabled = settings::bool_setting("preview.injectEntityLogicDelete");
    let value = settings::string_setting("preview.logicDeleteValue");
    walk_intercepts(columns, enabled, &value);
}

fn walk_intercepts(columns: &mut EntityColumns, enabled: bool, value: &str) {
    columns.intercepts.logic_delete_value = value.to_string();
    if !enabled {
        columns.intercepts.logic_delete = None;
    }
    for related in &mut columns.related {
        walk_intercepts(related, enabled, value);
    }
}

/// True when the text is a mapper document (`<mapper …>` root).
fn looks_like_mapper(text: &str) -> bool {
    text.contains("<mapper")
}

/// The no-argument form: the focused editor's selection or whole document.
fn editor_input(ctx: &Invocation) -> Result<Input, CliError> {
    let editor = ctx.editor().ok_or_else(|| {
        CliError::new(
            KEY_NO_INPUT,
            format!("no editor is focused and no argument was given; usage: {USAGE}"),
        )
    })?;
    let path = editor.path();
    let document = editor
        .document()
        .map_err(|error| editor_error(&path, &error))?;
    let selections = editor
        .selections()
        .map_err(|error| editor_error(&path, &error))?;
    let selected = selections
        .iter()
        .filter_map(|range| document.text_in(*range))
        .find(|text| !text.trim().is_empty())
        .map(str::to_string);
    if let Some(text) = selected {
        // A selection is a fragment: its content decides, never the file name
        // (a SQL snippet selected inside a Java file is still SQL).
        return Ok(text_input(ctx, text, Some(path)));
    }
    if document.text.trim().is_empty() {
        return Err(CliError::new(
            KEY_NO_INPUT,
            format!("{path}: the editor is empty; usage: {USAGE}"),
        ));
    }
    // A whole Java document: render the annotation under the caret. With no
    // annotation in it, the annotation model reports `preview.no_sql` — no
    // wrapper chain and no statement annotation — rather than blaming a missing
    // `@Select` value the file never had.
    let caret = caret_offset(&document, &selections);
    if path.to_ascii_lowercase().ends_with(".java") {
        // A wrapper chain is read at the caret (or as the document's only
        // chain), never as the whole file: every `.method(…)` in the file is
        // not one statement.
        if sources::annotation_statements(&document.text).is_empty()
            && let Some(chain) = sources::wrapper_chain_near(&document.text, caret)
        {
            return Ok(wrapper_input(ctx, &chain, Some(path)));
        }
        return Ok(Input::Annotation {
            path,
            java: document.text,
            method: None,
            caret,
        });
    }
    // A-03: the caret is handed to the document route as well, so a mapper XML
    // opened in the editor renders the statement the caret is in.
    Ok(document_input(ctx, &path, document.text, caret))
}

/// The caret as a byte offset into `document`, when the selection is empty.
///
/// A cursor is an empty range (SDK `Range` docs); a real selection was already
/// handled as text, so its end is the closest thing to "where the user is".
fn caret_offset(document: &Document, selections: &[Range]) -> Option<usize> {
    let range = selections.first()?;
    let position = if range.is_empty() {
        range.start
    } else {
        range.end
    };
    document
        .text_in(Range::new(Position::new(0, 0), position))
        .map(str::len)
}

fn editor_error(path: &str, error: &Error) -> CliError {
    let err = CliError::new(
        KEY_EDITOR_UNREADABLE,
        format!("{path}: {error}; pass the SQL or a mapper path as the argument instead"),
    );
    // A refused `editor.read` is fixed in Settings, not by retyping the command:
    // mark it so the failure notification offers the permissions page.
    match error {
        Error::Denied(capability) => err.denied(capability.clone()),
        _ => err,
    }
}

/// One rendered statement: its id and the confidence word the summary prints.
type RenderedStatement = (String, &'static str);

/// The workbench model to show plus every rendered statement and its
/// confidence.
type MapperRender = (workbench::WorkbenchModel, Vec<RenderedStatement>);

/// Render one mapper statement (or every statement) into the workbench model.
///
/// The model carries the first statement; the returned list is every statement
/// with its confidence, so the summary line can say how many were rendered.
/// Lane L45: the model also carries every statement id (`statements`) and the
/// chosen one (`statement`), so the preview page can switch between them without
/// the host shipping the file again.
fn mapper_model(
    ctx: &Invocation,
    path: &str,
    xml: &str,
    statement: Option<&str>,
) -> Result<MapperRender, CliError> {
    let (set, issues) = MapperSet::load(&[(path, xml)]);
    let all_ids = unique_statement_ids(&set);
    let ids = match statement {
        Some(id) => vec![id.to_string()],
        None => all_ids.clone(),
    };
    if ids.is_empty() {
        return Err(CliError::new(
            KEY_NO_STATEMENTS,
            format!("{path}: no <select>/<insert>/<update>/<delete> statement found"),
        ));
    }
    // C-62: a statement whose variants all carry the same `databaseId` names the
    // database this file is for, so the render uses it as dialect evidence — and
    // asks for that variant, which is the one that runs there.
    let database_id = ids.iter().find_map(|id| statement_database_id(&set, id));
    let dialect = dialect_name(ctx, database_id.as_deref());

    let rendered: Vec<(String, crate::core::xml::DetailedRender)> = ids
        .into_iter()
        .map(|id| {
            // Lane G: the gutter / command entry carries the same parameter names
            // and condition switches the workbench page shows. `Defaults` is the
            // preview's own profile — commands and MCP keep `Evaluate`, so a
            // shared render never changes meaning under them.
            let detailed = set.render_detailed_for(
                &id,
                database_id.as_deref(),
                &json!({}),
                crate::core::xml::ConditionSwitches::Defaults,
            );
            (id, detailed)
        })
        .collect();
    let (first_id, detailed) = &rendered[0];
    let out = &detailed.output;
    let dialect = dialect.as_str();

    // Reuse the workbench's own plain-SQL path for the model shell (advice and
    // the formatted tab), then put the mapper fields back on top.
    let mut model = workbench::render_input(out.sql.trim_end(), workbench::KIND_SQL, dialect);
    model.kind = workbench::KIND_XML.to_string();
    model.source = first_id.clone();
    // W43: the statement was read out of a file the reader is standing in, so
    // the meta row shows no path cell; `source` keeps the statement id.
    model.origin = workbench::ORIGIN_EDITOR.to_string();
    model.statement = first_id.clone();
    // Lane L45: the picker's options, computed from the whole file even when
    // one statement was named explicitly. An explicit bare id (`path#findById`)
    // must still be the one the picker shows selected, so map it onto the
    // qualified entry the list carries when that is what the file has.
    model.statements = all_ids.clone();
    if let Some(current) = all_ids
        .iter()
        .find(|known| *known == first_id || known.ends_with(&format!(".{first_id}")))
    {
        model.statement = current.clone();
        model.source = current.clone();
    }
    model.confidence = confidence_str(out.confidence).to_string();
    // Parameter names + the condition switches (lane G): `apply_parameters`
    // fills `params` (values) and `parameters` (name/type/placeholder) together
    // so the two lists stay aligned.
    workbench::apply_parameters(&mut model, detailed);
    model.conditions = detailed
        .conditions
        .iter()
        .map(workbench::condition_view)
        .collect();
    // The whole file is the "原文" for a file-level preview; for one statement
    // the page falls back to the rendered SQL, so re-rendering the input does
    // not silently switch to a different statement.
    if statement.is_none() {
        model.raw = xml.to_string();
    }
    if out.confidence == Confidence::Unresolved {
        // `unresolved` never carries SQL: only the reason goes to the page, and
        // no parameter rows or condition switches either — there is nothing for
        // them to bind to.
        model.sql.clear();
        model.params.clear();
        model.parameters.clear();
        model.conditions.clear();
        model.advice.clear();
    }
    let mut reasons: Vec<String> = issues
        .iter()
        .map(|issue| format!("[{}] {}: {}", issue.message_key, issue.path, issue.detail))
        .collect();
    let (notes, diagnostics) = workbench::diagnostic_lines(out);
    model.notes = notes.join("\n");
    reasons.extend(diagnostics);
    model.reason = reasons.join("\n");

    let summary = rendered
        .iter()
        .map(|(id, detailed)| (id.clone(), confidence_str(detailed.output.confidence)))
        .collect();
    Ok((model, summary))
}

/// Same rule as `commands::render_xml::unique_statement_ids` (kept local
/// because this lane may only add files): keep the qualified form when a bare
/// id is shadowed by it, and never list one statement twice.
fn unique_statement_ids(set: &MapperSet) -> Vec<String> {
    let ids = set.statement_ids();
    let mut out: Vec<String> = Vec::new();
    for (index, id) in ids.iter().enumerate() {
        let shadowed = ids.iter().enumerate().any(|(other_index, other)| {
            other_index != index
                && other.len() > id.len() + 1
                && other.ends_with(id.as_str())
                && other.as_bytes()[other.len() - id.len() - 1] == b'.'
        });
        if !shadowed && !out.contains(id) {
            out.push(id.clone());
        }
    }
    out
}

fn confidence_str(confidence: Confidence) -> &'static str {
    match confidence {
        Confidence::Exact => "exact",
        Confidence::Partial => "partial",
        Confidence::Unresolved => "unresolved",
    }
}

// ---------------------------------------------------------------------------
// The three wired sources: one model builder each
// ---------------------------------------------------------------------------
//
// All three end in `output_model`, which keeps the same contract as the mapper
// path: `confidence` is always set, `reason` explains a `partial`/`unresolved`
// render, and `unresolved` never carries SQL.

/// Render one iBatis `<sqlMap>` statement into the workbench model.
///
/// A document with several statements needs `#id`: the preview page's statement
/// picker is a mapper-XML feature (`KIND_XML`), and offering "the first" of a
/// list the user cannot switch would be a silent pick.
fn ibatis_model(
    path: &str,
    xml: &str,
    statement: Option<&str>,
    dialect: &str,
) -> (workbench::WorkbenchModel, String) {
    let ids = match sources::ibatis_statement_ids(xml) {
        Ok(ids) => ids,
        Err(out) => return (output_model(&out, xml, path, dialect), path.to_string()),
    };
    if ids.is_empty() {
        let out = RenderOutput::unresolved(
            KEY_NO_STATEMENTS,
            format!(
                "{path}: no <select>/<insert>/<update>/<delete>/<statement>/<procedure> in the <sqlMap>"
            ),
        );
        return (output_model(&out, xml, path, dialect), path.to_string());
    }
    let chosen = match statement {
        Some(requested) => match sources::ibatis_resolve_id(&ids, requested) {
            Some(id) => Some(id),
            None => {
                let out = RenderOutput::unresolved(
                    crate::core::ibatis::KEY_STATEMENT_NOT_FOUND,
                    format!(
                        "{path}: no statement `{requested}`; the file has: {}",
                        ids.join(", ")
                    ),
                );
                return (output_model(&out, xml, path, dialect), path.to_string());
            }
        },
        None if ids.len() == 1 => ids.first().cloned(),
        None => {
            let out = RenderOutput::unresolved(
                KEY_IBATIS_STATEMENT_REQUIRED,
                format!(
                    "{path}: {} statements; pass `{path}#<id>`, one of: {}",
                    ids.len(),
                    ids.join(", ")
                ),
            );
            return (output_model(&out, xml, path, dialect), path.to_string());
        }
    };
    let id = chosen.expect("a single-statement document has an id");
    let out = crate::core::ibatis::render(xml, &id, &json!({}));
    let label = format!("{path}#{id}");
    (output_model(&out, &id, &label, dialect), label)
}

/// Render the statement annotation on one Java method into the model.
///
/// A-03: when the file has several annotated statements and neither the method
/// argument nor the caret picks one, the command asks instead of answering
/// `unresolved` with a list of ids. The reference's `ConvertToSqlAction` opens
/// a chooser for exactly this case (`:806-860`, the "several" arm); before this
/// the user had to read the list, find a method name and retype the command.
///
/// A dismissed chooser keeps the old answer — the `unresolved` render listing
/// what the file offers — so nothing is lost when the host refuses or the user
/// presses Escape.
fn annotation_model(
    path: &str,
    java: &str,
    method: Option<&str>,
    caret: Option<usize>,
    dialect: &str,
) -> (workbench::WorkbenchModel, String) {
    let statements = sources::annotation_statements(java);
    // A dismissed chooser keeps the old answer: the `Err` still carries the
    // `unresolved` render that lists what the file offers.
    let picked = match sources::annotation_pick(java, &statements, method, caret, path) {
        Ok(statement) => Ok(statement),
        Err(out) => match pick_annotation(&statements, method, &out) {
            Some(statement) => Ok(statement),
            None => Err(out),
        },
    };
    match picked {
        Ok(statement) => {
            let label = match &statement.method_name {
                Some(name) => format!("{path}#{name}"),
                None => format!("{path}#L{}", statement.line),
            };
            let out = sources::render_annotation_in(java, statement, &json!({}));
            (output_model(&out, java, &label, dialect), label)
        }
        Err(out) => (output_model(&out, java, path, dialect), path.to_string()),
    }
}

/// Asks which annotated statement to preview, when the answer is "several"
/// (A-03). `None` when the failure is a different one (no annotation at all, a
/// named method that does not exist) or the user dismissed the chooser.
fn pick_annotation<'a>(
    statements: &'a [crate::core::annotation::AnnotatedStatement],
    method: Option<&str>,
    out: &RenderOutput,
) -> Option<&'a crate::core::annotation::AnnotatedStatement> {
    let several = out.message_keys.iter().any(|key| {
        key == sources::KEY_ANNOTATION_METHOD_REQUIRED
            || key == sources::KEY_ANNOTATION_METHOD_AMBIGUOUS
    });
    if !several {
        return None;
    }
    // An ambiguous `path#method` only offers that method's overloads; the
    // "several statements" case offers every statement of the file.
    let wanted = method.map(str::trim).filter(|name| !name.is_empty());
    let candidates: Vec<(usize, &crate::core::annotation::AnnotatedStatement)> = statements
        .iter()
        .enumerate()
        .filter(|(_, statement)| match wanted {
            Some(name) => statement.method_name.as_deref() == Some(name),
            None => true,
        })
        .collect();
    if candidates.len() < 2 {
        return None;
    }
    let items: Vec<openidea_plugin::PickItem> = candidates
        .iter()
        .map(|(index, statement)| {
            let label = match &statement.method_name {
                Some(name) => format!("{name} (line {})", statement.line),
                None => format!("line {}", statement.line),
            };
            let mut item = openidea_plugin::PickItem::new(&index.to_string(), &label);
            item.description = statement
                .sql
                .lines()
                .map(str::trim)
                .find(|line| !line.is_empty())
                .map(|line| line.chars().take(80).collect());
            item
        })
        .collect();
    // The picker's title: the workbench's own "Statement" label. A dedicated
    // key (`preview.pick.title`) belongs in `src/i18n.rs`, which this lane does
    // not own — registered in docs/registration/L-G-trigger-nav-docs.md §D.
    let title = crate::i18n::t("view.workbench.statement");
    match host::pick(&title, &items) {
        Ok(Some(key)) => key
            .parse::<usize>()
            .ok()
            .and_then(|index| statements.get(index)),
        _ => None,
    }
}

/// Render a wrapper chain into the model.
///
/// Without a field/column projection there is no SQL to emit: the render is
/// `unresolved` and says which class could not be used, and why. A projection
/// that was read also yields the [`workbench::WrapperContext`] the preview
/// store keeps, so the page's condition switches re-render the chain without the
/// host reading the entity again.
fn wrapper_model(
    text: &str,
    source: Option<&str>,
    class: Option<&str>,
    projection: &Projection,
    dialect: &str,
) -> (
    workbench::WorkbenchModel,
    String,
    Option<workbench::WrapperContext>,
) {
    let label = source.unwrap_or("<wrapper>");
    match projection {
        Projection::Read {
            columns,
            fully_declared,
            ..
        } => {
            let derived = !fully_declared;
            let mut model = workbench::wrapper_model(
                text,
                columns,
                derived,
                dialect,
                &std::collections::BTreeSet::new(),
            );
            model.source = label.to_string();
            // W43: a wrapper chain lives in a file the reader has open, so the
            // provenance is `editor` and the meta row prints no path.
            model.origin = workbench::ORIGIN_EDITOR.to_string();
            let context = workbench::WrapperContext {
                text: text.to_string(),
                columns: columns.as_ref().clone(),
                derived,
            };
            (model, label.to_string(), Some(context))
        }
        Projection::Unknown => (
            wrapper_unresolved(
                text,
                label,
                class,
                dialect,
                "is not in the project index, so there is no field/column mapping",
            ),
            label.to_string(),
            None,
        ),
        Projection::Unreadable => (
            wrapper_unresolved(
                text,
                label,
                class,
                dialect,
                "is indexed but its file could not be read",
            ),
            label.to_string(),
            None,
        ),
        Projection::NoColumns => (
            wrapper_unresolved(
                text,
                label,
                class,
                dialect,
                "declares no column this reader understands (static and collection fields are skipped)",
            ),
            label.to_string(),
            None,
        ),
    }
}

/// A wrapper render that could not run for lack of a projection, still labelled
/// as a wrapper so the page does not present it as plain SQL.
fn wrapper_unresolved(
    text: &str,
    label: &str,
    class: Option<&str>,
    dialect: &str,
    detail: &str,
) -> workbench::WorkbenchModel {
    let out = sources::entity_unknown(label, class, detail);
    let mut model = output_model(&out, text, label, dialect);
    model.kind = workbench::KIND_WRAPPER.to_string();
    model
}

/// The workbench model for a render that is not a mapper document.
fn output_model(
    out: &RenderOutput,
    raw: &str,
    source: &str,
    dialect: &str,
) -> workbench::WorkbenchModel {
    let unresolved = out.confidence == Confidence::Unresolved;
    let sql = if unresolved { "" } else { out.sql.trim_end() };
    let mut model = workbench::render_input(sql, workbench::KIND_SQL, dialect);
    model.kind = workbench::KIND_SQL.to_string();
    model.source = source.to_string();
    // W43: every render that comes through here was opened from the reader's
    // own file (a mapper document, an annotation, a wrapper chain), so the meta
    // row shows no path cell — `source` stays for the export header, the share
    // dialog and the tooltip.
    model.origin = workbench::ORIGIN_EDITOR.to_string();
    model.raw = raw.to_string();
    model.confidence = confidence_str(out.confidence).to_string();
    if unresolved {
        // `unresolved` never carries SQL: only the reason goes to the page.
        model.sql.clear();
        model.params.clear();
        model.advice.clear();
    } else {
        model.params = out.params.iter().map(param_text).collect();
    }
    // Same split as the panel's own renders: the explanation lines (`notes`)
    // never appear under the page's "why it could not be rendered" heading.
    let (notes, reasons) = workbench::diagnostic_lines(out);
    model.notes = notes.join("\n");
    model.reason = reasons.join("\n");
    model
}

/// A parameter value as the page shows it: strings bare, everything else as JSON.
fn param_text(value: &serde_json::Value) -> String {
    match value {
        serde_json::Value::String(text) => text.clone(),
        other => other.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use openidea_plugin::mock::MockHost;
    use serde_json::{Value, json};

    const MAPPER: &str = r#"<mapper namespace="com.example.UserMapper">
    <sql id="cols">id, name</sql>
    <select id="findById">SELECT <include refid="cols"/> FROM users WHERE id = #{id}</select>
    <update id="touch">UPDATE users SET name = #{name} WHERE id = #{id}</update>
</mapper>"#;

    /// Restores the process-wide workbench store, which the view tests share.
    fn with_model_restore<T>(body: impl FnOnce() -> T) -> T {
        let _guard = workbench::test_store_lock();
        let previous = workbench::model();
        let out = body();
        workbench::set_model(previous);
        workbench::note_page_tab();
        out
    }

    /// The preview payload the command produced, whatever shell it went to.
    ///
    /// Lane L48: the dialog is the default shell and receives
    /// `{op:"preview-tab", tab}`, while the tab shell receives the panel's whole
    /// `state`. Both carry the same `tabs.preview` object, so the tests read it
    /// through this one helper and stay shell-independent; `selectTab` comes
    /// from the store, which is where the dialog shell keeps the request.
    fn preview_state(host: &MockHost) -> Value {
        let messages = host.view_messages();
        assert_eq!(messages.len(), 1, "{messages:?}");
        let value: Value = serde_json::from_str(&messages[0].1).expect("valid JSON");
        match workbench::preview_target() {
            workbench::PreviewTarget::Dialog => {
                assert_eq!(messages[0].0, workbench::DIALOG_VIEW_ID);
                assert_eq!(value["op"], "preview-tab");
                json!({
                    "selectTab": workbench::select_tab(),
                    "tabs": { "preview": value["tab"].clone() },
                })
            }
            workbench::PreviewTarget::Tab => {
                assert_eq!(messages[0].0, log_panel::VIEW_ID);
                value
            }
        }
    }

    fn model_of(state: &Value) -> Value {
        state["tabs"]["preview"]["model"].clone()
    }

    /// XML text nodes leave runs of whitespace in the rendered SQL; assertions
    /// compare the whitespace-normalised form (same rule as `render_xml`).
    fn compact(text: &str) -> String {
        text.split_whitespace().collect::<Vec<_>>().join(" ")
    }

    /// C-62: a connected project data source states the dialect the preview
    /// renders in, ahead of the configured setting.
    ///
    /// The setting says MySQL; one connected source says Oracle, so the render
    /// the command produces is Oracle's — the model's dialect field is what
    /// every downstream use of the dialect (advice, formatting, capabilities)
    /// reads.
    #[test]
    fn dialect_evidence_from_a_connected_data_source_wins_over_the_setting() {
        with_model_restore(|| {
            let host = MockHost::install();
            host.add_file("/project/UserMapper.xml", MAPPER);
            host.set_setting(common::DIALECT_SETTING, "\"MySQL\"");
            host.set_connected_data_sources("/project", vec![connected_source("db1", "oracle")]);

            let (model, _, _, _) = model_for(
                &host.invocation(),
                Some("/project/UserMapper.xml#com.example.UserMapper.touch"),
            )
            .unwrap();
            assert_eq!(model.dialect, "Oracle");
        });
    }

    /// …and with no evidence at all the configured setting is left exactly as it
    /// was: a project that connects nothing behaves as it did before C-62.
    #[test]
    fn dialect_evidence_absent_keeps_the_configured_setting() {
        with_model_restore(|| {
            let host = MockHost::install();
            host.add_file("/project/UserMapper.xml", MAPPER);
            host.set_setting(common::DIALECT_SETTING, "\"PostgreSQL\"");

            let (model, _, _, _) = model_for(
                &host.invocation(),
                Some("/project/UserMapper.xml#com.example.UserMapper.touch"),
            )
            .unwrap();
            assert_eq!(model.dialect, "PostgreSQL");
        });
    }

    /// A denied `database.schema` capability and a driver with no rendering
    /// dialect are both "no evidence" — the setting decides, the preview still
    /// renders.
    #[test]
    fn dialect_evidence_denied_or_unusable_falls_back_to_the_setting() {
        with_model_restore(|| {
            let host = MockHost::install();
            host.add_file("/project/UserMapper.xml", MAPPER);
            host.set_setting(common::DIALECT_SETTING, "\"MySQL\"");
            // A driver this edition has no rendering dialect for.
            host.set_connected_data_sources(
                "/project",
                vec![connected_source("db1", "clickhouse")],
            );
            let (model, _, _, _) = model_for(
                &host.invocation(),
                Some("/project/UserMapper.xml#com.example.UserMapper.touch"),
            )
            .unwrap();
            assert_eq!(model.dialect, "MySQL");
        });

        with_model_restore(|| {
            // `database.schema` is not among the granted capabilities: the host
            // refuses `connected_data_sources`, which must read as no evidence.
            let host = MockHost::install().with_capabilities(&["project.read", "editor.read"]);
            host.add_file("/project/UserMapper.xml", MAPPER);
            host.set_setting(common::DIALECT_SETTING, "\"PostgreSQL\"");
            host.set_connected_data_sources("/project", vec![connected_source("db1", "oracle")]);
            let (model, _, _, _) = model_for(
                &host.invocation(),
                Some("/project/UserMapper.xml#com.example.UserMapper.touch"),
            )
            .unwrap();
            assert_eq!(model.dialect, "PostgreSQL");
        });
    }

    /// Two connected sources on different databases are not evidence for either:
    /// the setting decides, rather than the first source in the list.
    #[test]
    fn dialect_evidence_disagreement_falls_back_to_the_setting() {
        with_model_restore(|| {
            let host = MockHost::install();
            host.add_file("/project/UserMapper.xml", MAPPER);
            host.set_setting(common::DIALECT_SETTING, "\"MySQL\"");
            host.set_connected_data_sources(
                "/project",
                vec![
                    connected_source("db1", "oracle"),
                    connected_source("db2", "postgres"),
                ],
            );
            let (model, _, _, _) = model_for(
                &host.invocation(),
                Some("/project/UserMapper.xml#com.example.UserMapper.touch"),
            )
            .unwrap();
            assert_eq!(model.dialect, "MySQL");
        });
    }

    /// A statement that exists only under one `databaseId` names the database the
    /// file is for, so the preview renders in that dialect and asks for that
    /// variant. A statement that exists both with and without one says the file
    /// supports several databases — no evidence, the setting decides.
    #[test]
    fn database_id_variant_is_evidence_and_routes_the_render_to_that_variant() {
        const VARIANT_MAPPER: &str = r#"<mapper namespace="com.example.UserMapper">
    <select id="all" databaseId="oracle">SELECT id FROM users WHERE ROWNUM &lt;= 10</select>
    <select id="mixed">SELECT id FROM users</select>
    <select id="mixed" databaseId="oracle">SELECT id FROM users WHERE ROWNUM &lt;= 10</select>
</mapper>"#;
        with_model_restore(|| {
            let host = MockHost::install();
            host.add_file("/project/UserMapper.xml", VARIANT_MAPPER);
            host.set_setting(common::DIALECT_SETTING, "\"MySQL\"");

            let (model, _, _, _) = model_for(
                &host.invocation(),
                Some("/project/UserMapper.xml#com.example.UserMapper.all"),
            )
            .unwrap();
            assert_eq!(model.dialect, "Oracle");
            assert!(compact(&model.sql).contains("ROWNUM"));
        });

        with_model_restore(|| {
            let host = MockHost::install();
            host.add_file("/project/UserMapper.xml", VARIANT_MAPPER);
            host.set_setting(common::DIALECT_SETTING, "\"MySQL\"");

            // `mixed` has both a plain and an `oracle` variant: the file supports
            // several databases, so the attribute is not evidence.
            let (model, _, _, _) = model_for(
                &host.invocation(),
                Some("/project/UserMapper.xml#com.example.UserMapper.mixed"),
            )
            .unwrap();
            assert_eq!(model.dialect, "MySQL");
        });
    }

    /// C-63: an Oracle page keeps the `FETCH` tail and says that the runtime may
    /// wrap it in `ROWNUM` instead — the note appears only on a statement that
    /// carries a row limit, and only on Oracle.
    #[test]
    fn an_oracle_page_carries_the_limit_shape_note() {
        with_model_restore(|| {
            let host = MockHost::install();
            host.set_setting(common::DIALECT_SETTING, "\"Oracle\"");

            let (model, _, _, _) =
                model_for(&host.invocation(), Some("SELECT id FROM t LIMIT 10")).unwrap();
            assert!(
                model.notes.contains("dialect.oracle_limit_rownum_unprobed"),
                "{}",
                model.notes
            );

            // A statement with no row limit has no page, so no note.
            let (model, _, _, _) = model_for(&host.invocation(), Some("SELECT id FROM t")).unwrap();
            assert!(model.notes.is_empty(), "{}", model.notes);
        });

        with_model_restore(|| {
            let host = MockHost::install();
            host.set_setting(common::DIALECT_SETTING, "\"MySQL\"");
            let (model, _, _, _) =
                model_for(&host.invocation(), Some("SELECT id FROM t LIMIT 10")).unwrap();
            assert!(model.notes.is_empty(), "{}", model.notes);
        });
    }

    fn connected_source(id: &str, driver: &str) -> openidea_plugin::ConnectedDataSource {
        openidea_plugin::ConnectedDataSource {
            source_id: id.to_string(),
            name: format!("DB {id}"),
            driver: driver.to_string(),
            database: None,
        }
    }

    #[test]
    fn commands_preview_sql_renders_the_requested_statement() {
        with_model_restore(|| {
            let host = MockHost::install();
            host.add_file("/project/UserMapper.xml", MAPPER);
            run(
                &host.invocation(),
                Some("/project/UserMapper.xml#com.example.UserMapper.touch"),
            )
            .unwrap();

            let state = preview_state(&host);
            assert_eq!(state["selectTab"], "preview");
            let model = model_of(&state);
            assert_eq!(model["source"], "com.example.UserMapper.touch");
            // W43: an editor render reports its origin but no provenance cell —
            // the reader has that file open, so the path is not shown on the
            // meta row (it stays in `source` for the export and the share path).
            assert_eq!(model["origin"], "editor");
            assert_eq!(model["location"], "");
            assert_eq!(model["confidence"], "exact");
            assert_eq!(model["kind"], "xml");
            assert!(model["sql"].as_str().is_some_and(|sql| {
                sql.split_whitespace()
                    .collect::<Vec<_>>()
                    .join(" ")
                    .contains("UPDATE users SET name = ?")
            }));
            // A successful preview leaves the Output tab alone; the shell is the
            // surface. (Errors still go there, tested below.)
            assert!(
                !host.output().contains_key(common::CHANNEL),
                "{:?}",
                host.output().get(common::CHANNEL)
            );
            assert_eq!(
                host.revealed_views(),
                [workbench::preview_target().view_id().to_string()]
            );
        });
    }

    #[test]
    fn commands_preview_sql_bare_mapper_path_renders_every_statement() {
        with_model_restore(|| {
            let host = MockHost::install();
            host.add_file("/project/UserMapper.xml", MAPPER);
            run(&host.invocation(), Some("/project/UserMapper.xml")).unwrap();

            let state = preview_state(&host);
            let model = model_of(&state);
            // The first statement is what the tab shows; the summary counts all.
            assert_eq!(model["source"], "com.example.UserMapper.findById");
            assert!(
                model["sql"]
                    .as_str()
                    .is_some_and(|sql| compact(sql).contains("SELECT id, name FROM users")),
                "{model}"
            );
            assert!(
                model["tabs"]["raw"]
                    .as_str()
                    .is_some_and(|raw| raw.contains("<mapper")),
                "the input box holds the whole mapper file"
            );
            assert!(!host.output().contains_key(common::CHANNEL));
        });
    }

    #[test]
    fn commands_preview_sql_accepts_an_at_path_to_sql() {
        with_model_restore(|| {
            let host = MockHost::install();
            host.add_file("/project/pick.sql", "SELECT id FROM users WHERE id = 1\n");
            run(&host.invocation(), Some("@/project/pick.sql")).unwrap();

            let model = model_of(&preview_state(&host));
            assert_eq!(model["sql"], "SELECT id FROM users WHERE id = 1");
            assert_eq!(model["source"], "/project/pick.sql");
            assert_eq!(model["kind"], "sql");
            assert_eq!(model["confidence"], "exact");
        });
    }

    #[test]
    fn commands_preview_sql_takes_inline_sql_verbatim() {
        with_model_restore(|| {
            let host = MockHost::install();
            run(&host.invocation(), Some("SELECT * FROM users WHERE id = 1")).unwrap();

            let model = model_of(&preview_state(&host));
            assert_eq!(model["sql"], "SELECT * FROM users WHERE id = 1");
            assert_eq!(model["kind"], "sql");
        });
    }

    #[test]
    fn commands_preview_sql_keeps_a_hash_in_inline_sql() {
        with_model_restore(|| {
            let host = MockHost::install();
            run(
                &host.invocation(),
                Some("SELECT * FROM users WHERE id = #{id}"),
            )
            .unwrap();

            let model = model_of(&preview_state(&host));
            assert_eq!(model["sql"], "SELECT * FROM users WHERE id = #{id}");
        });
    }

    #[test]
    fn commands_preview_sql_unresolved_prints_the_reason_and_no_sql() {
        with_model_restore(|| {
            let host = MockHost::install();
            host.add_file(
                "/project/Cycle.xml",
                r#"<mapper namespace="a">
                    <sql id="one"><include refid="two"/></sql>
                    <sql id="two"><include refid="one"/></sql>
                    <select id="s">SELECT <include refid="one"/> FROM t</select>
                </mapper>"#,
            );
            run(&host.invocation(), Some("/project/Cycle.xml#a.s")).unwrap();

            let model = model_of(&preview_state(&host));
            assert_eq!(model["confidence"], "unresolved");
            assert_eq!(model["sql"], "");
            assert!(
                model["reason"]
                    .as_str()
                    .is_some_and(|reason| reason.contains("xml.include.cycle"))
            );
        });
    }

    #[test]
    fn commands_preview_sql_without_an_argument_uses_the_editor_selection() {
        with_model_restore(|| {
            let host = MockHost::install();
            host.open_editor(
                "/project/notes.txt",
                "text",
                "hello\nSELECT 1\nworld",
                &[(1, 0, 1, 8)],
            );
            run(&host.invocation(), None).unwrap();

            let model = model_of(&preview_state(&host));
            assert_eq!(model["sql"], "SELECT 1");
            assert_eq!(model["source"], "/project/notes.txt");
        });
    }

    #[test]
    fn commands_preview_sql_without_an_argument_uses_the_whole_document() {
        with_model_restore(|| {
            let host = MockHost::install();
            host.open_editor(
                "/project/notes.sql",
                "sql",
                "SELECT * FROM users\n",
                &[(0, 0, 0, 0)],
            );
            run(&host.invocation(), None).unwrap();

            let model = model_of(&preview_state(&host));
            assert_eq!(model["sql"], "SELECT * FROM users");
        });
    }

    #[test]
    fn commands_preview_sql_without_an_argument_or_editor_is_an_error() {
        with_model_restore(|| {
            let host = MockHost::install();
            let err = run(&host.invocation(), None).unwrap_err();
            assert!(matches!(err, Error::Failed(ref text) if text.contains(KEY_NO_INPUT)));
            assert!(host.output()[common::CHANNEL].contains(KEY_NO_INPUT));
        });
    }

    #[test]
    fn commands_preview_sql_without_editor_read_reports_the_degradation() {
        with_model_restore(|| {
            let host = MockHost::install().with_capabilities(&["project.read"]);
            host.open_editor("/project/notes.sql", "sql", "SELECT 1", &[]);
            common::reset_notices();
            let err = run(&host.invocation(), None).unwrap_err();
            assert!(matches!(err, Error::Failed(ref text) if text.contains(KEY_EDITOR_UNREADABLE)));
            assert!(host.output()[common::CHANNEL].contains(KEY_EDITOR_UNREADABLE));
            // Refusing `editor.read` is fixed in Settings, not by retyping the
            // command: the box carries the button that opens the permissions page.
            let boxes = host.notifications_with_actions();
            assert_eq!(boxes.len(), 1, "{boxes:?}");
            assert_eq!(
                boxes[0].actions[0].command,
                common::OPEN_PERMISSIONS_COMMAND
            );
        });
    }

    #[test]
    fn commands_preview_sql_missing_mapper_file_is_an_error() {
        with_model_restore(|| {
            let host = MockHost::install();
            let err = run(&host.invocation(), Some("/project/missing.xml#a.b")).unwrap_err();
            assert!(
                matches!(err, Error::Failed(ref text) if text.contains(common::KEY_FILE_UNREADABLE))
            );
        });
    }

    #[test]
    fn commands_preview_sql_mapper_without_statements_is_an_error() {
        with_model_restore(|| {
            let host = MockHost::install();
            host.add_file("/project/Empty.xml", "<mapper namespace=\"a\"/>");
            let err = run(&host.invocation(), Some("/project/Empty.xml")).unwrap_err();
            assert!(matches!(err, Error::Failed(ref text) if text.contains(KEY_NO_STATEMENTS)));
        });
    }

    #[test]
    fn commands_preview_sql_broken_mapper_sets_parse_failed_editor_notice() {
        with_model_restore(|| {
            let host = MockHost::install().with_capabilities(&["project.read"]);
            host.set_declared_commands(crate::editor_notice::DECLARED_COMMANDS);
            host.add_file(
                "/project/Broken.xml",
                "<mapper namespace=\"a\">\n<select id=\"broken\">\nSELECT FROM\n",
            );
            let err = run(&host.invocation(), Some("/project/Broken.xml")).unwrap_err();
            assert!(matches!(err, Error::Failed(ref text) if text.contains(KEY_NO_STATEMENTS)));
            let notices = host.editor_notices();
            assert_eq!(notices.len(), 1, "{notices:?}");
            let key = (
                crate::editor_notice::SCOPE_PARSE.to_owned(),
                "/project/Broken.xml".to_owned(),
            );
            assert!(
                notices[&key].text.contains("[xml.parse.failed]"),
                "{notices:?}"
            );
        });
    }

    #[test]
    fn commands_preview_sql_broken_mapper_by_id_sets_parse_failed_editor_notice() {
        with_model_restore(|| {
            let host = MockHost::install().with_capabilities(&["project.read"]);
            host.set_declared_commands(crate::editor_notice::DECLARED_COMMANDS);
            host.add_file(
                "/project/Broken.xml",
                "<mapper namespace=\"a\">\n<select id=\"broken\">\nSELECT FROM\n",
            );
            let _ = run(&host.invocation(), Some("/project/Broken.xml#broken"));
            let notices = host.editor_notices();
            let key = (
                crate::editor_notice::SCOPE_PARSE.to_owned(),
                "/project/Broken.xml".to_owned(),
            );
            assert!(
                notices[&key].text.contains("[xml.parse.failed]"),
                "{notices:?}"
            );
        });
    }

    #[test]
    fn commands_preview_sql_keeps_the_tab_shell_when_the_setting_says_so() {
        // Lane L48: `preview.presentation = tab` is the pre-dialog shell, and it
        // must keep working exactly as before — the panel's `state` push with
        // `selectTab`, and the tool window brought forward.
        with_model_restore(|| {
            let host = MockHost::install();
            host.set_setting("preview.presentation", "\"tab\"");
            host.add_file("/project/UserMapper.xml", MAPPER);
            run(
                &host.invocation(),
                Some("/project/UserMapper.xml#com.example.UserMapper.findById"),
            )
            .unwrap();

            let state = preview_state(&host);
            assert_eq!(state["selectTab"], "preview");
            assert_eq!(state["tabs"]["preview"]["model"]["kind"], "xml");
            assert_eq!(host.revealed_views(), [log_panel::VIEW_ID.to_string()]);
            assert!(
                !host
                    .revealed_views()
                    .contains(&workbench::DIALOG_VIEW_ID.to_string()),
                "no dialog in the tab shell"
            );
        });
    }

    // -----------------------------------------------------------------------
    // Lane F: the three wired sources
    // -----------------------------------------------------------------------

    const ANNOTATED: &str = r#"package com.example;

public interface UserMapper {
    @Select("SELECT id, name FROM users WHERE id = #{id}")
    User findById(@Param("id") Long id);

    @Update("UPDATE users SET name = #{name} WHERE id = #{id}")
    int rename(@Param("name") String name, @Param("id") Long id);
}
"#;

    const ONE_ANNOTATION: &str = r#"public interface SimpleMapper {
    @Delete("DELETE FROM users WHERE id = #{id}")
    int deleteById(Long id);
}
"#;

    const SQLMAP: &str = r#"<?xml version="1.0"?>
<sqlMap namespace="User">
    <select id="selectAll">SELECT * FROM users</select>
    <select id="selectById">SELECT * FROM users WHERE id = #id#</select>
</sqlMap>"#;

    fn symbol_of(name: &str, path: &str) -> openidea_plugin::SymbolInfo {
        openidea_plugin::SymbolInfo {
            name: name.to_string(),
            kind: "class".to_string(),
            container: None,
            location: openidea_plugin::Location {
                path: path.to_string(),
                range: Range::default(),
            },
        }
    }

    #[test]
    fn commands_preview_sql_renders_an_annotation_from_a_java_path() {
        with_model_restore(|| {
            let host = MockHost::install();
            host.add_file("/project/UserMapper.java", ANNOTATED);
            run(&host.invocation(), Some("/project/UserMapper.java#rename")).unwrap();

            let state = preview_state(&host);
            assert_eq!(state["selectTab"], "preview");
            let model = model_of(&state);
            assert_eq!(model["source"], "/project/UserMapper.java#rename");
            assert_eq!(model["kind"], "sql");
            assert_eq!(model["confidence"], "exact");
            assert!(
                model["sql"].as_str().is_some_and(
                    |sql| compact(sql).contains("UPDATE users SET name = ? WHERE id = ?")
                ),
                "{model}"
            );
            // No mapper document, so the statement picker stays hidden.
            assert_eq!(model["statements"], json!([]));
            assert!(!host.output().contains_key(common::CHANNEL));
        });
    }

    #[test]
    fn commands_preview_sql_finds_the_class_behind_class_hash_method() {
        with_model_restore(|| {
            let host = MockHost::install();
            host.add_file("/project/UserMapper.java", ANNOTATED);
            host.set_symbols(
                "/project",
                vec![symbol_of("UserMapper", "/project/UserMapper.java")],
            );
            run(&host.invocation(), Some("UserMapper#findById")).unwrap();

            let model = model_of(&preview_state(&host));
            assert_eq!(model["confidence"], "exact");
            assert_eq!(model["source"], "/project/UserMapper.java#findById");
            assert!(
                model["sql"].as_str().is_some_and(
                    |sql| compact(sql).contains("SELECT id, name FROM users WHERE id = ?")
                ),
                "{model}"
            );
        });
    }

    #[test]
    fn commands_preview_sql_unknown_class_is_an_error_with_its_own_key() {
        with_model_restore(|| {
            let host = MockHost::install();
            let err = run(&host.invocation(), Some("GhostMapper#findById")).unwrap_err();
            assert!(
                matches!(err, Error::Failed(ref text) if text.contains(KEY_ANNOTATION_CLASS_UNKNOWN)),
                "{err:?}"
            );
            assert!(host.output()[common::CHANNEL].contains(KEY_ANNOTATION_CLASS_UNKNOWN));
        });
    }

    #[test]
    fn commands_preview_sql_renders_the_annotation_under_the_caret() {
        with_model_restore(|| {
            let host = MockHost::install();
            // Caret inside `rename` (0-based line 6, column 4).
            host.open_editor(
                "/project/UserMapper.java",
                "java",
                ANNOTATED,
                &[(6, 4, 6, 4)],
            );
            run(&host.invocation(), None).unwrap();

            let model = model_of(&preview_state(&host));
            assert_eq!(model["confidence"], "exact");
            assert_eq!(model["source"], "/project/UserMapper.java#rename");
            assert!(
                model["sql"].as_str().is_some_and(|sql| sql
                    .split_whitespace()
                    .collect::<Vec<_>>()
                    .join(" ")
                    .contains("UPDATE users")),
                "{model}"
            );
        });
    }

    #[test]
    fn commands_preview_sql_annotation_without_a_pick_is_unresolved_and_lists_methods() {
        with_model_restore(|| {
            let host = MockHost::install();
            // Caret on the interface declaration, inside no method.
            host.open_editor(
                "/project/UserMapper.java",
                "java",
                ANNOTATED,
                &[(1, 2, 1, 2)],
            );
            run(&host.invocation(), None).unwrap();

            let model = model_of(&preview_state(&host));
            assert_eq!(model["confidence"], "unresolved");
            assert_eq!(model["sql"], "");
            let reason = model["reason"].as_str().unwrap_or_default();
            assert!(reason.contains("annotation.method.required"), "{reason}");
            assert!(reason.contains("findById, rename"), "{reason}");
        });
    }

    #[test]
    fn commands_preview_sql_single_annotation_needs_no_method() {
        with_model_restore(|| {
            let host = MockHost::install();
            host.add_file("/project/SimpleMapper.java", ONE_ANNOTATION);
            run(&host.invocation(), Some("/project/SimpleMapper.java")).unwrap();

            let model = model_of(&preview_state(&host));
            assert_eq!(model["confidence"], "exact");
            assert_eq!(model["source"], "/project/SimpleMapper.java#deleteById");
            assert!(
                model["sql"].as_str().is_some_and(|sql| sql
                    .split_whitespace()
                    .collect::<Vec<_>>()
                    .join(" ")
                    .contains("DELETE FROM users WHERE id = ?")),
                "{model}"
            );
        });
    }

    #[test]
    fn commands_preview_sql_renders_an_ibatis_statement_by_id() {
        with_model_restore(|| {
            let host = MockHost::install();
            host.add_file("/project/UserSqlMap.xml", SQLMAP);
            run(
                &host.invocation(),
                Some("/project/UserSqlMap.xml#selectById"),
            )
            .unwrap();

            let state = preview_state(&host);
            let model = model_of(&state);
            assert_eq!(model["confidence"], "exact");
            assert_eq!(model["kind"], "sql");
            assert_eq!(model["source"], "/project/UserSqlMap.xml#selectById");
            assert!(
                model["sql"].as_str().is_some_and(|sql| sql
                    .split_whitespace()
                    .collect::<Vec<_>>()
                    .join(" ")
                    .contains("SELECT * FROM users WHERE id = ?")),
                "{model}"
            );
        });
    }

    #[test]
    fn commands_preview_sql_ibatis_with_several_statements_needs_an_id() {
        with_model_restore(|| {
            let host = MockHost::install();
            host.add_file("/project/UserSqlMap.xml", SQLMAP);
            run(&host.invocation(), Some("/project/UserSqlMap.xml")).unwrap();

            let model = model_of(&preview_state(&host));
            assert_eq!(model["confidence"], "unresolved");
            assert_eq!(model["sql"], "");
            let reason = model["reason"].as_str().unwrap_or_default();
            assert!(reason.contains(KEY_IBATIS_STATEMENT_REQUIRED), "{reason}");
            assert!(reason.contains("selectAll, selectById"), "{reason}");
        });
    }

    #[test]
    fn commands_preview_sql_ibatis_unknown_statement_is_unresolved() {
        with_model_restore(|| {
            let host = MockHost::install();
            host.add_file("/project/UserSqlMap.xml", SQLMAP);
            run(&host.invocation(), Some("/project/UserSqlMap.xml#nope")).unwrap();

            let model = model_of(&preview_state(&host));
            assert_eq!(model["confidence"], "unresolved");
            assert_eq!(model["sql"], "");
            assert!(
                model["reason"]
                    .as_str()
                    .is_some_and(|reason| reason.contains("ibatis.statement.not_found")),
                "{model}"
            );
        });
    }

    const DECLARED_ENTITY: &str = r#"
@TableName("sys_user")
public class User {
    @TableId("id")
    private Long id;

    @TableField("status")
    private String status;
}
"#;

    const DERIVED_ENTITY: &str = r#"
@TableName("sys_user")
public class User {
    @TableField("status")
    private String status;

    private Integer age;
}
"#;

    #[test]
    fn commands_preview_sql_renders_a_wrapper_chain_exact_when_every_column_is_declared() {
        with_model_restore(|| {
            let host = MockHost::install();
            host.add_file("/project/entity/User.java", DECLARED_ENTITY);
            host.set_symbols(
                "/project",
                vec![symbol_of("User", "/project/entity/User.java")],
            );
            run(
                &host.invocation(),
                Some(r#"new LambdaQueryWrapper<User>().eq(User::getStatus, "A")"#),
            )
            .unwrap();

            let model = model_of(&preview_state(&host));
            assert_eq!(model["confidence"], "exact", "{model}");
            assert_eq!(
                model["sql"],
                "SELECT * FROM sys_user
WHERE status = 'A'"
            );
        });
    }

    /// A service class in module `a` that imports module `b`'s entity, while the
    /// index lists module `c`'s same-named entity first — the shape that made the
    /// real demo project render `sys_user` for a chain written against `user`.
    const SERVICE_IMPORTING_USER: &str = r#"package a;

import b.entity.User;

public class UserServiceImpl {
    public java.util.List<User> listByUsername(String name) {
        return mapper.selectList(new LambdaQueryWrapper<User>().eq(User::getUsername, name));
    }
}
"#;

    const USER_OF_MODULE_B: &str = r#"package b.entity;

@TableName("user_b")
public class User {
    @TableField("username")
    private String username;
}
"#;

    const USER_OF_MODULE_C: &str = r#"package c.entity;

@TableName("user_c")
public class User {
    private Integer age;
}
"#;

    #[test]
    fn a_wrapper_chain_reads_the_entity_its_file_imports_not_the_first_namesake() {
        with_model_restore(|| {
            let host = MockHost::install();
            host.add_file("/project/a/UserServiceImpl.java", SERVICE_IMPORTING_USER);
            host.add_file("/project/b/entity/User.java", USER_OF_MODULE_B);
            host.add_file("/project/c/entity/User.java", USER_OF_MODULE_C);
            // The wrong one first: the index's own order must not decide.
            host.set_symbols(
                "/project",
                vec![
                    symbol_of("User", "/project/c/entity/User.java"),
                    symbol_of("User", "/project/b/entity/User.java"),
                ],
            );
            run(&host.invocation(), Some("/project/a/UserServiceImpl.java")).unwrap();

            let model = model_of(&preview_state(&host));
            assert_eq!(
                model["sql"],
                "SELECT * FROM user_b
WHERE username = ?",
                "{model}"
            );
        });
    }

    #[test]
    fn a_namesake_in_the_same_package_wins_without_an_import() {
        with_model_restore(|| {
            let host = MockHost::install();
            host.add_file("/project/b/entity/User.java", USER_OF_MODULE_B);
            host.add_file(
                "/project/b/entity/UserServiceImpl.java",
                &SERVICE_IMPORTING_USER.replace("import b.entity.User;\n\n", ""),
            );
            host.add_file("/project/c/entity/User.java", USER_OF_MODULE_C);
            host.set_symbols(
                "/project",
                vec![
                    symbol_of("User", "/project/c/entity/User.java"),
                    symbol_of("User", "/project/b/entity/User.java"),
                ],
            );
            run(
                &host.invocation(),
                Some("/project/b/entity/UserServiceImpl.java"),
            )
            .unwrap();

            let model = model_of(&preview_state(&host));
            assert_eq!(
                model["sql"],
                "SELECT * FROM user_b
WHERE username = ?",
                "{model}"
            );
        });
    }

    #[test]
    fn commands_preview_sql_wrapper_with_a_derived_column_is_partial() {
        with_model_restore(|| {
            let host = MockHost::install();
            host.add_file("/project/entity/User.java", DERIVED_ENTITY);
            host.set_symbols(
                "/project",
                vec![symbol_of("User", "/project/entity/User.java")],
            );
            run(
                &host.invocation(),
                Some("new LambdaQueryWrapper<User>().eq(User::getAge, 18)"),
            )
            .unwrap();

            let model = model_of(&preview_state(&host));
            assert_eq!(model["confidence"], "partial", "{model}");
            assert_eq!(
                model["sql"],
                "SELECT * FROM sys_user
WHERE age = 18"
            );
            // The SQL rendered in full, so the derived-projection note is an
            // explanation, not a "could not render" reason: it belongs under
            // `notes`, never `reason`.
            assert!(
                model["notes"]
                    .as_str()
                    .is_some_and(|notes| notes.contains("wrapper.column.derived")),
                "notes: {model}"
            );
            // It must name the field that fell back to default naming (`age`
            // has no @TableField in DERIVED_ENTITY), not just say "some columns".
            assert!(
                model["notes"]
                    .as_str()
                    .is_some_and(|notes| notes.contains("age") && notes.contains("@TableField")),
                "notes: {model}"
            );
            assert!(
                !model["reason"]
                    .as_str()
                    .is_some_and(|reason| reason.contains("wrapper.column.derived")),
                "reason must not carry the explanation key: {model}"
            );
        });
    }

    // The entity inheritance chain (T-D303) ------------------------------

    const PARENT_ENTITY: &str = r#"
public class BaseEntity {
    private String username;

    private Integer age;
}
"#;

    const CHILD_ENTITY: &str = r#"
@TableName("sys_user")
public class User extends BaseEntity {
    private String status;
}
"#;

    #[test]
    fn commands_preview_sql_reads_a_parent_entity_from_the_index() {
        with_model_restore(|| {
            let host = MockHost::install();
            host.add_file("/project/entity/User.java", CHILD_ENTITY);
            host.add_file("/project/entity/BaseEntity.java", PARENT_ENTITY);
            host.set_symbols(
                "/project",
                vec![
                    symbol_of("User", "/project/entity/User.java"),
                    symbol_of("BaseEntity", "/project/entity/BaseEntity.java"),
                ],
            );
            run(
                &host.invocation(),
                Some(
                    r#"new LambdaQueryWrapper<User>()
                        .eq(User::getUsername, "a")
                        .eq(User::getAge, 18)"#,
                ),
            )
            .unwrap();

            let model = model_of(&preview_state(&host));
            assert_eq!(model["confidence"], "partial", "{model}");
            let sql = model["sql"].as_str().unwrap_or_default();
            assert!(
                compact(sql).contains("SELECT * FROM sys_user WHERE username = 'a' AND age = 18"),
                "{model}"
            );
            let reason = model["reason"].as_str().unwrap_or_default();
            assert!(!reason.contains("cannot map"), "{reason}");
            assert!(!reason.contains("column_unmapped"), "{reason}");
        });
    }

    #[test]
    fn commands_preview_sql_reports_an_unreadable_parent_not_a_missing_field() {
        with_model_restore(|| {
            let host = MockHost::install();
            // Only the subclass is indexed: `BaseEntity` is what a jar-shipped
            // base class looks like to this reader.
            host.add_file("/project/entity/User.java", CHILD_ENTITY);
            host.set_symbols(
                "/project",
                vec![symbol_of("User", "/project/entity/User.java")],
            );
            run(
                &host.invocation(),
                Some(r#"new LambdaQueryWrapper<User>().eq(User::getUsername, "a")"#),
            )
            .unwrap();

            let model = model_of(&preview_state(&host));
            assert_eq!(model["confidence"], "unresolved", "{model}");
            assert_eq!(model["sql"], "", "{model}");
            let reason = model["reason"].as_str().unwrap_or_default();
            assert!(
                reason.contains("wrapper.column_unmapped_parent"),
                "{reason}"
            );
            // The wrapper renderer puts its sentences under the one explanation
            // key (`wrapper.render.note`), so the sentence lands in `notes`
            // while the failure keeps its own key in `reason`. The page prints
            // both blocks, in that order, so nothing is lost.
            let notes = model["notes"].as_str().unwrap_or_default();
            assert!(
                notes.contains("`BaseEntity` whose source is not in the project index"),
                "{notes}"
            );
            assert!(!reason.contains("field not in EntityColumns"), "{reason}");
        });
    }

    #[test]
    fn commands_preview_sql_merges_both_sides_of_an_mpj_join_chain() {
        with_model_restore(|| {
            let host = MockHost::install();
            host.add_file(
                "/project/entity/UserDO.java",
                r#"
@TableName("user")
public class UserDO extends BaseDO {
    private String name;
}
"#,
            );
            host.add_file(
                "/project/entity/BaseDO.java",
                "public class BaseDO { private Long id; }",
            );
            host.add_file(
                "/project/entity/Car.java",
                r#"
@TableName("car")
public class Car extends CarBase {
    private Long userId;
}
"#,
            );
            host.add_file(
                "/project/entity/CarBase.java",
                "public class CarBase { private Long deviceId; }",
            );
            host.set_symbols(
                "/project",
                vec![
                    symbol_of("UserDO", "/project/entity/UserDO.java"),
                    symbol_of("BaseDO", "/project/entity/BaseDO.java"),
                    symbol_of("Car", "/project/entity/Car.java"),
                    symbol_of("CarBase", "/project/entity/CarBase.java"),
                ],
            );
            run(
                &host.invocation(),
                Some(
                    r#"JoinWrappers.lambda(UserDO.class)
                        .selectAll(UserDO.class)
                        .leftJoin(Car.class, Car::getUserId, UserDO::getId)
                        .eq(Car::getDeviceId, 1)"#,
                ),
            )
            .unwrap();

            let model = model_of(&preview_state(&host));
            assert_eq!(model["confidence"], "partial", "{model}");
            let sql = compact(model["sql"].as_str().unwrap_or_default());
            // Both parents contributed: `id` from `BaseDO`, `device_id` from
            // `CarBase`.
            assert!(sql.contains("FROM `user` t"), "{model}");
            assert!(
                sql.contains("LEFT JOIN car t1 ON t1.user_id = t.id"),
                "{model}"
            );
            assert!(sql.contains("t.device_id = 1"), "{model}");
            assert!(
                !model["reason"]
                    .as_str()
                    .unwrap_or_default()
                    .contains("cannot map"),
                "{model}"
            );
        });
    }

    #[test]
    fn commands_preview_sql_wrapper_without_its_entity_is_unresolved() {
        with_model_restore(|| {
            let host = MockHost::install();
            run(
                &host.invocation(),
                Some(r#"new LambdaQueryWrapper<Ghost>().eq(Ghost::getStatus, "A")"#),
            )
            .unwrap();

            let model = model_of(&preview_state(&host));
            assert_eq!(model["confidence"], "unresolved");
            assert_eq!(model["sql"], "");
            let reason = model["reason"].as_str().unwrap_or_default();
            assert!(reason.contains("wrapper.entity.not_found"), "{reason}");
            assert!(reason.contains("Ghost"), "{reason}");
        });
    }

    // The gutter's Java argument (`<path>@<offset>`) ---------------------

    #[test]
    fn commands_preview_sql_accepts_the_gutter_offset_for_a_wrapper_chain() {
        with_model_restore(|| {
            let host = MockHost::install();
            host.add_file("/project/entity/User.java", DECLARED_ENTITY);
            host.set_symbols(
                "/project",
                vec![symbol_of("User", "/project/entity/User.java")],
            );
            let service = r#"package a;

public class UserService {
    java.util.List<User> list(String status) {
        LambdaQueryWrapper<User> wrapper = new LambdaQueryWrapper<>();
        wrapper.eq(User::getStatus, status);
        return mapper.selectList(wrapper);
    }
}
"#;
            host.add_file("/project/UserService.java", service);
            let offset = service
                .find("LambdaQueryWrapper<User>")
                .expect("declaration");
            run(
                &host.invocation(),
                Some(&format!("/project/UserService.java@{offset}")),
            )
            .unwrap();

            let model = model_of(&preview_state(&host));
            assert_eq!(model["kind"], "wrapper");
            assert_eq!(model["table"], "sys_user");
            assert!(
                model["sql"].as_str().is_some_and(|sql| sql
                    .split_whitespace()
                    .collect::<Vec<_>>()
                    .join(" ")
                    .contains("FROM sys_user WHERE status = ?")),
                "{model}"
            );
            // The chain, not the whole file: the declaration and the one call
            // that continues it before the caret.
            assert!(
                model["params"]
                    .as_array()
                    .is_some_and(|rows| rows.len() == 1),
                "{model}"
            );
        });
    }

    #[test]
    fn commands_preview_sql_resolves_the_gutter_offset_inside_a_continued_chain() {
        with_model_restore(|| {
            let host = MockHost::install();
            host.add_file("/project/entity/User.java", DECLARED_ENTITY);
            host.set_symbols(
                "/project",
                vec![symbol_of("User", "/project/entity/User.java")],
            );
            let service = r#"package a;

public class UserService {
    java.util.List<User> list(String status) {
        LambdaQueryWrapper<User> wrapper = new LambdaQueryWrapper<>();
        wrapper.eq(User::getStatus, status);
        return mapper.selectList(wrapper);
    }
}
"#;
            host.add_file("/project/UserService.java", service);
            // The icon on a chaining statement resolves the chain it belongs to,
            // so both icons of one chain reach the same render.
            let at_call = service.find("wrapper.eq").expect("the chaining call");
            run(
                &host.invocation(),
                Some(&format!("/project/UserService.java@{at_call}")),
            )
            .unwrap();

            let model = model_of(&preview_state(&host));
            assert_eq!(model["kind"], "wrapper");
            assert!(
                model["sql"].as_str().is_some_and(|sql| sql
                    .split_whitespace()
                    .collect::<Vec<_>>()
                    .join(" ")
                    .contains("status = ?")),
                "{model}"
            );
        });
    }

    #[test]
    fn commands_preview_sql_accepts_the_gutter_offset_for_an_annotation() {
        with_model_restore(|| {
            let host = MockHost::install();
            host.add_file("/project/ByIds.java", ONE_ANNOTATION);
            let offset = ONE_ANNOTATION.find("@Delete").expect("the annotation");
            run(
                &host.invocation(),
                Some(&format!("/project/ByIds.java@{offset}")),
            )
            .unwrap();

            let model = model_of(&preview_state(&host));
            assert_eq!(model["confidence"], "exact");
            assert!(
                model["sql"].as_str().is_some_and(|sql| sql
                    .split_whitespace()
                    .collect::<Vec<_>>()
                    .join(" ")
                    .contains("DELETE FROM users")),
                "{model}"
            );
        });
    }

    /// fail-2 的静态桥接：注解 gutter 生成的 `<path>@<offset>` 必须被命令消费
    /// 到预览弹窗，而不是只停在渲染层。
    #[test]
    fn commands_preview_sql_gutter_annotation_argument_opens_the_dialog() {
        with_model_restore(|| {
            let host = MockHost::install();
            host.set_setting(crate::providers::nav::LOCAL_MARKERS_SETTING, "false");
            let java = r#"package cn.song.mybatisplusdemo.mapper;

public interface UserMapper {
    @Select("SELECT * FROM user WHERE id = #{id}")
    User selectById(Long id);
}
"#;
            host.add_file("/project/UserMapper.java", java);
            let actions = crate::providers::gutter::java_actions(
                "/project/UserMapper.java",
                java,
                &crate::providers::gutter::Tooltips {
                    mapper: "Preview SQL".to_string(),
                    wrapper: "Preview the Wrapper".to_string(),
                    annotation: "预览该注解的 SQL".to_string(),
                    nav_xml: "Go to the Mapper interface".to_string(),
                    nav_java: "Go to the Mapper XML".to_string(),
                },
            );
            let icon = actions
                .iter()
                .find(|action| action.tooltip == "预览该注解的 SQL")
                .expect("the annotation gutter icon");
            assert_eq!(icon.command, "preview-sql");
            run(&host.invocation(), icon.argument.as_deref()).unwrap();
            assert_eq!(
                host.revealed_views(),
                [workbench::preview_target().view_id().to_string()]
            );
            let model = model_of(&preview_state(&host));
            assert!(
                compact(model["sql"].as_str().unwrap_or_default())
                    .contains("SELECT * FROM user WHERE id = ?"),
                "{model}"
            );
        });
    }

    #[test]
    fn commands_preview_sql_offset_form_is_not_mistaken_for_a_path_prefix() {
        // `@<path>` is the "this is a path" prefix; `path@123` is the gutter
        // form. The two must not be confused, and a non-numeric tail stays a path.
        assert_eq!(
            split_offset_arg("/project/A.java@42"),
            Some(("/project/A.java".to_string(), 42))
        );
        assert_eq!(split_offset_arg("@/project/A.java"), None);
        assert_eq!(split_offset_arg("/project/A.java#find"), None);
        assert_eq!(split_offset_arg("/project/A.xml@42"), None);
        assert_eq!(
            split_offset_arg("/a@b/UserService.java@7"),
            Some(("/a@b/UserService.java".to_string(), 7)),
            "a directory named with an @ still works: the tail must be numeric"
        );
    }

    #[test]
    fn commands_preview_sql_annotation_with_a_degraded_script_is_partial() {
        with_model_restore(|| {
            let host = MockHost::install();
            host.add_file(
                "/project/ByIds.java",
                r#"public interface ByIds {
    @Select("<script>SELECT * FROM users WHERE id IN <foreach collection='ids' item='i' open='(' separator=',' close=')'>#{i}</foreach></script>")
    java.util.List<User> byIds(@Param("ids") java.util.List<Long> ids);
}
"#,
            );
            run(&host.invocation(), Some("/project/ByIds.java#byIds")).unwrap();

            let model = model_of(&preview_state(&host));
            assert_eq!(model["confidence"], "partial", "{model}");
            assert!(
                model["sql"]
                    .as_str()
                    .is_some_and(|sql| sql.starts_with("SELECT * FROM users WHERE id IN")),
                "{model}"
            );
            assert!(
                model["reason"]
                    .as_str()
                    .is_some_and(|reason| reason.contains("xml.foreach.null_collection")),
                "{model}"
            );
        });
    }

    #[test]
    fn commands_preview_sql_ibatis_degradation_is_partial_with_its_reason() {
        with_model_restore(|| {
            let host = MockHost::install();
            host.add_file(
                "/project/Broken.xml",
                r#"<sqlMap namespace="User">
    <select id="selectGone">SELECT <include refid="gone"/> FROM users</select>
</sqlMap>"#,
            );
            run(&host.invocation(), Some("/project/Broken.xml#selectGone")).unwrap();

            let model = model_of(&preview_state(&host));
            assert_eq!(model["confidence"], "partial", "{model}");
            assert!(
                model["sql"].as_str().is_some_and(|sql| sql
                    .split_whitespace()
                    .collect::<Vec<_>>()
                    .join(" ")
                    .contains("FROM users")),
                "{model}"
            );
            assert!(
                model["reason"]
                    .as_str()
                    .is_some_and(|reason| reason.contains("ibatis.include.not_found")),
                "{model}"
            );
        });
    }

    // Which key says "there is no SQL here" (lane preview-fix) --------------

    /// A service shaped like the demo's `UserServiceImpl`: wrapper chains only,
    /// not one statement annotation in the file. Two chains on purpose — one
    /// chain is what the document-wide route still renders without a caret.
    const SERVICE_NO_ANNOTATIONS: &str = r#"package a;

import b.entity.User;

public class UserServiceImpl {
    public java.util.List<User> listByStatus(Integer status) {
        LambdaQueryWrapper<User> wrapper = new LambdaQueryWrapper<>();
        wrapper.eq(User::getStatus, status);
        return mapper.selectList(wrapper);
    }

    public java.util.List<User> listByAge(Integer age) {
        QueryWrapper<User> wrapper = new QueryWrapper<>();
        wrapper.eq("age", age);
        return mapper.selectList(wrapper);
    }

    public boolean updateWithVersion(User user) {
        return this.updateById(user);
    }
}
"#;

    const SERVICE_ENTITY: &str = r#"package b.entity;

@TableName("user_b")
public class User {
    @TableField("status")
    private String status;
}
"#;

    fn service_host() -> MockHost {
        let host = MockHost::install();
        host.add_file("/project/a/UserServiceImpl.java", SERVICE_NO_ANNOTATIONS);
        host.add_file("/project/b/entity/User.java", SERVICE_ENTITY);
        host.set_symbols(
            "/project",
            vec![symbol_of("User", "/project/b/entity/User.java")],
        );
        host
    }

    /// The 真机 report: a method of the demo service that builds no chain, with
    /// the caret in it. The answer used to be "no @Select / @Insert / @Update /
    /// @Delete with a string value" — a fault the file does not have, because it
    /// has no annotation at all.
    #[test]
    fn commands_preview_sql_method_without_wrapper_or_annotation_says_no_sql() {
        with_model_restore(|| {
            let host = service_host();
            let at = SERVICE_NO_ANNOTATIONS
                .find("updateWithVersion")
                .expect("the method");
            run(
                &host.invocation(),
                Some(&format!("/project/a/UserServiceImpl.java@{at}")),
            )
            .unwrap();

            let model = model_of(&preview_state(&host));
            assert_eq!(model["confidence"], "unresolved", "{model}");
            let reason = model["reason"].as_str().unwrap_or("");
            assert!(reason.contains("preview.no_sql"), "{reason}");
            assert!(!reason.contains("annotation.not_found"), "{reason}");
        });
    }

    /// The same file with no caret at all: several chains, so the document-wide
    /// route refuses to pick one, and there is no annotation to fall back on.
    #[test]
    fn commands_preview_sql_whole_java_document_without_annotation_says_no_sql() {
        with_model_restore(|| {
            let host = service_host();
            run(&host.invocation(), Some("/project/a/UserServiceImpl.java")).unwrap();

            let model = model_of(&preview_state(&host));
            assert_eq!(model["confidence"], "unresolved", "{model}");
            let reason = model["reason"].as_str().unwrap_or("");
            assert!(reason.contains("preview.no_sql"), "{reason}");
            assert!(!reason.contains("annotation.not_found"), "{reason}");
        });
    }

    /// The one case `annotation.not_found` describes: the annotation is there and
    /// its value is not a string literal this reader can render.
    #[test]
    fn commands_preview_sql_provider_annotation_keeps_annotation_not_found() {
        with_model_restore(|| {
            let host = MockHost::install();
            host.add_file(
                "/project/UserMapper.java",
                r#"public interface UserMapper {
    @Select(SqlProvider.class)
    User findById(Long id);
}
"#,
            );
            run(
                &host.invocation(),
                Some("/project/UserMapper.java#findById"),
            )
            .unwrap();

            let model = model_of(&preview_state(&host));
            let reason = model["reason"].as_str().unwrap_or("");
            assert!(reason.contains("annotation.not_found"), "{reason}");
            assert!(!reason.contains("preview.no_sql"), "{reason}");
        });
    }

    // A caret *in* the method, not on its chain ---------------------------

    /// The 真机 method, kept in its shape: `listByLambdaQuery` builds a
    /// four-call `LambdaQueryWrapper` chain and consumes it in a `return`, and
    /// nothing in the file carries a statement annotation. The report that
    /// opened this lane had the caret *in this method* and got "neither a
    /// wrapper chain nor a @Select" back, about a method with the chain in it.
    const DEMO_METHOD_SERVICE: &str = r#"package a;

import b.entity.User;

public class UserServiceImpl {
    public List<User> listByLambdaQuery(User query) {
        LambdaQueryWrapper<User> queryWrapper = new LambdaQueryWrapper<>();
        queryWrapper.eq(StringUtils.hasText(query.getUsername()), User::getUsername, query.getUsername());
        queryWrapper.eq(query.getStatus() != null, User::getStatus, query.getStatus());
        queryWrapper.ge(query.getAge() != null, User::getAge, query.getAge());
        queryWrapper.orderByDesc(User::getId);
        return this.list(queryWrapper);
    }

    public boolean touch(User user) {
        return this.updateById(user);
    }
}
"#;

    const DEMO_METHOD_ENTITY: &str = r#"package b.entity;

@TableName("user")
public class User {
    @TableId("id")
    private Long id;

    @TableField("username")
    private String username;

    @TableField("status")
    private String status;

    @TableField("age")
    private Integer age;
}
"#;

    const DEMO_METHOD_PATH: &str = "/project/a/UserServiceImpl.java";

    fn demo_method_host() -> MockHost {
        let host = MockHost::install();
        host.add_file(DEMO_METHOD_PATH, DEMO_METHOD_SERVICE);
        host.add_file("/project/b/entity/User.java", DEMO_METHOD_ENTITY);
        host.set_symbols(
            "/project",
            vec![symbol_of("User", "/project/b/entity/User.java")],
        );
        host
    }

    /// One preview of `path@offset`, in a mock host of its own.
    ///
    /// `preview_state` reads the view messages the command sent, and the harness
    /// asserts there is exactly one — so every render in a test needs a fresh
    /// host rather than a second `run` on the same one.
    fn demo_model_at(offset: usize) -> Value {
        let host = demo_method_host();
        run(
            &host.invocation(),
            Some(&format!("{DEMO_METHOD_PATH}@{offset}")),
        )
        .unwrap();
        model_of(&preview_state(&host))
    }

    /// The three carets the report used — the signature line, a chaining line,
    /// and the `return` that consumes the wrapper — all render the statement the
    /// gutter icon on the chain's declaration renders, byte for byte.
    #[test]
    fn commands_preview_sql_a_caret_anywhere_in_the_method_renders_its_chain() {
        with_model_restore(|| {
            let gutter = demo_model_at(
                DEMO_METHOD_SERVICE
                    .find("LambdaQueryWrapper<User>")
                    .expect("the chain root"),
            );
            assert_eq!(gutter["kind"], "wrapper", "{gutter}");
            let sql = gutter["sql"].as_str().unwrap_or_default().to_string();
            assert!(sql.contains("FROM `user`"), "{gutter}");
            assert!(
                gutter["params"]
                    .as_array()
                    .is_some_and(|rows| rows.len() == 3),
                "{gutter}"
            );

            let carets = [
                ("the signature line", "public List<User> listByLambdaQuery"),
                ("a chaining line", "queryWrapper.orderByDesc"),
                ("the consuming return", "return this.list(queryWrapper);"),
            ];
            for (where_, needle) in carets {
                let offset = DEMO_METHOD_SERVICE.find(needle).expect(needle);
                let model = demo_model_at(offset);
                assert_eq!(model["kind"], "wrapper", "{where_}: {model}");
                // Byte for byte the gutter's statement: the two routes resolve
                // the same chain, they do not render it twice.
                assert_eq!(
                    model["sql"].as_str().unwrap_or_default(),
                    sql,
                    "{where_}: {model}"
                );
                assert_eq!(model["table"], gutter["table"], "{where_}: {model}");
                assert_eq!(model["params"], gutter["params"], "{where_}: {model}");
            }
        });
    }

    /// The line's indentation is inside the method too: the reader parks the
    /// caret on the line, not on a token.
    #[test]
    fn commands_preview_sql_a_caret_on_the_indentation_of_the_signature_renders_it() {
        with_model_restore(|| {
            let offset = DEMO_METHOD_SERVICE
                .find("    public List<User> listByLambdaQuery")
                .expect("the signature line");
            let model = demo_model_at(offset);
            assert_eq!(model["kind"], "wrapper", "{model}");
            assert!(
                model["sql"]
                    .as_str()
                    .is_some_and(|sql| sql.contains("FROM `user`")),
                "{model}"
            );
        });
    }

    /// A method with no chain in it keeps answering "no SQL here": the fallback
    /// looks inside *this* method, not at the class around it.
    #[test]
    fn commands_preview_sql_a_method_without_a_chain_still_says_no_sql() {
        with_model_restore(|| {
            let offset = DEMO_METHOD_SERVICE
                .find("public boolean touch")
                .expect("the second method");
            let model = demo_model_at(offset);
            assert_eq!(model["confidence"], "unresolved", "{model}");
            let reason = model["reason"].as_str().unwrap_or("");
            assert!(reason.contains("preview.no_sql"), "{reason}");
            assert!(!reason.contains("annotation.not_found"), "{reason}");
        });
    }

    // The 真机 file itself --------------------------------------------------

    /// The demo project on this machine, when it is there.
    ///
    /// ```text
    /// MPSV_DEMO_ROOT=F:/code/Java/Gitee/SongRenShuo/mybatis-plus-sql-visualizer-demo \
    ///     cargo test --lib commands::preview_sql -- --ignored --nocapture
    /// ```
    ///
    /// Ignored by default: the fixture lives outside this repository, so a plain
    /// `cargo test` must not depend on it. When it *is* asked for, a missing file
    /// fails the test rather than skipping it — a fixture that silently vanished
    /// would leave a green test that proves nothing.
    #[test]
    #[ignore = "reads the demo project outside this repository: set MPSV_DEMO_ROOT"]
    fn commands_preview_sql_the_real_demo_service_from_a_caret_in_each_method() {
        with_model_restore(|| {
            let root = std::env::var("MPSV_DEMO_ROOT")
                .expect("set MPSV_DEMO_ROOT to the demo repository root");
            let root = std::path::PathBuf::from(root);
            let service = read_demo_file(&root, DEMO_SERVICE_REL);
            let entity = read_demo_file(&root, DEMO_ENTITY_REL);

            // 1. The three carets the report used, against the gutter's own.
            let signature = service
                .find("public List<User> listByLambdaQuery")
                .expect("listByLambdaQuery in the demo service");
            let (span_start, span_end) =
                sources::method_span_at(&service, signature).expect("the method's span");
            let gutter_offset = service[span_start..span_end]
                .find("LambdaQueryWrapper<User>")
                .map(|at| span_start + at)
                .expect("the method's chain root");
            let gutter = real_model(&service, &entity, gutter_offset);
            assert_eq!(gutter["kind"], "wrapper", "{gutter}");
            let sql = gutter["sql"].as_str().unwrap_or_default().to_string();
            assert!(sql.contains("FROM `user`"), "{gutter}");
            println!("\ngutter route (chain root) => {}", sql.replace('\n', " "));

            for (where_, needle) in [
                ("signature line", "public List<User> listByLambdaQuery"),
                ("chaining line", "queryWrapper.eq(query.getStatus()"),
                ("consuming return", "return this.list(queryWrapper);"),
            ] {
                let offset = service.find(needle).expect(needle);
                let model = real_model(&service, &entity, offset);
                assert_eq!(model["kind"], "wrapper", "{where_}: {model}");
                // Byte for byte the gutter's statement: the two routes resolve
                // one chain, they do not render it twice.
                assert_eq!(
                    model["sql"].as_str().unwrap_or_default(),
                    sql,
                    "{where_}: {model}"
                );
                assert_eq!(model["table"], gutter["table"], "{where_}: {model}");
                assert_eq!(model["params"], gutter["params"], "{where_}: {model}");
                println!("{where_:<18} => identical to the gutter route");
            }

            // 2. Every method of the file, caret on its signature line.
            println!("\n{:<30} {:<11} detail", "method", "result");
            let mut rows = Vec::new();
            for (name, offset) in method_lines(&service) {
                let model = real_model(&service, &entity, offset);
                let kind = model["kind"].as_str().unwrap_or("").to_string();
                let rendered = model["confidence"] != "unresolved" && !kind.is_empty();
                let detail = if rendered {
                    model["sql"]
                        .as_str()
                        .unwrap_or_default()
                        .lines()
                        .next()
                        .unwrap_or_default()
                        .to_string()
                } else {
                    model["reason"]
                        .as_str()
                        .unwrap_or_default()
                        .replace('\n', " ")
                };
                // What the method route resolved, so a failure can be read as
                // "no chain here" or "a chain this reader cannot render".
                let chain = sources::method_chain_at(&service, offset)
                    .map(|chain| chain.lines().next().unwrap_or_default().to_string())
                    .unwrap_or_else(|| "<no chain in the method>".to_string());
                let result = if rendered {
                    kind.as_str()
                } else {
                    "unresolved"
                };
                println!(
                    "{name:<30} {result:<11} {detail}\n{:<30} {:<11} {chain}",
                    "", ""
                );
                rows.push((name, rendered));
            }
            let rendered = rows.iter().filter(|(_, ok)| *ok).count();
            println!(
                "\n{rendered} of {} methods render from a caret inside them",
                rows.len()
            );
        });
    }

    const DEMO_SERVICE_REL: &str =
        "mybatis-plus-demo/src/main/java/cn/song/mybatisplusdemo/service/impl/UserServiceImpl.java";
    const DEMO_ENTITY_REL: &str =
        "mybatis-plus-demo/src/main/java/cn/song/mybatisplusdemo/entity/User.java";

    fn read_demo_file(root: &std::path::Path, relative: &str) -> String {
        let path = root.join(relative);
        std::fs::read_to_string(&path).unwrap_or_else(|error| panic!("{path:?}: {error}"))
    }

    /// One preview of the demo file at `offset`, in a mock host of its own.
    fn real_model(service: &str, entity: &str, offset: usize) -> Value {
        let host = MockHost::install();
        host.add_file("/project/demo/UserServiceImpl.java", service);
        host.add_file("/project/demo/entity/User.java", entity);
        host.set_symbols(
            "/project",
            vec![symbol_of("User", "/project/demo/entity/User.java")],
        );
        run(
            &host.invocation(),
            Some(&format!("/project/demo/UserServiceImpl.java@{offset}")),
        )
        .unwrap();
        model_of(&preview_state(&host))
    }

    /// Every method of a Java text, as `(name, byte offset of its line)`.
    ///
    /// A signature here is a line that opens a body and starts with an access
    /// modifier — how the demo writes them — so the harness does not need a
    /// parser of its own.
    fn method_lines(text: &str) -> Vec<(String, usize)> {
        let mut out = Vec::new();
        let mut offset = 0usize;
        for line in text.split_inclusive('\n') {
            let trimmed = line.trim();
            let opens = trimmed.ends_with('{')
                && ["public ", "private ", "protected "]
                    .iter()
                    .any(|prefix| trimmed.starts_with(prefix));
            if opens && let Some(open) = trimmed.find('(') {
                let name: String = trimmed[..open]
                    .chars()
                    .rev()
                    .take_while(|ch| ch.is_alphanumeric() || *ch == '_')
                    .collect::<Vec<char>>()
                    .into_iter()
                    .rev()
                    .collect();
                if !name.is_empty() {
                    out.push((name, offset));
                }
            }
            offset += line.len();
        }
        out
    }

    // --- A-03: the caret picks the statement --------------------------------

    /// The innermost `id`-carrying element around an offset.
    #[test]
    fn the_statement_at_an_offset_is_the_innermost_one_with_an_id() {
        let text = "<mapper namespace=\"n\">\n\
  <select id=\"outer\">select <include refid=\"cols\"/> from t\n\
    <selectKey id=\"inner\">select 1</selectKey>\n\
  </select>\n\
</mapper>";
        let outer = text.find("select <include").unwrap();
        assert_eq!(statement_id_at(text, outer).as_deref(), Some("outer"));
        let inner = text.find("select 1").unwrap();
        assert_eq!(
            statement_id_at(text, inner).as_deref(),
            Some("inner"),
            "the innermost element with an id wins"
        );
        // Between two statements there is no statement: the `<mapper>` root has
        // no id either.
        let between = text.find("</select>\n</mapper>").unwrap() + 10;
        assert_eq!(statement_id_at(text, between), None);
        assert_eq!(
            statement_id_at("<beans><select id=\"x\">1</select></beans>", 20),
            None
        );
    }

    #[test]
    fn commands_preview_sql_renders_only_the_statement_under_the_caret() {
        with_model_restore(|| {
            let host = MockHost::install();
            // The caret sits inside the `<update>`; before A-03 the whole file
            // was rendered and the tab showed the first statement instead.
            host.open_editor("/project/UserMapper.xml", "xml", MAPPER, &[(3, 40, 3, 40)]);
            run(&host.invocation(), None).unwrap();

            let model = model_of(&preview_state(&host));
            assert_eq!(model["source"], "com.example.UserMapper.touch");
            assert!(
                compact(model["sql"].as_str().unwrap_or("")).contains("UPDATE users SET name = ?"),
                "{model}"
            );
            assert!(
                !model["sql"]
                    .as_str()
                    .unwrap_or("")
                    .contains("FROM users WHERE id"),
                "only the statement under the caret is rendered: {model}"
            );
        });
    }

    #[test]
    fn commands_preview_sql_outside_a_statement_still_renders_the_document() {
        with_model_restore(|| {
            let host = MockHost::install();
            // The caret is on the `<mapper>` line, outside every statement: the
            // document route is what it was before A-03 — every statement is
            // rendered and the tab shows the document's first one.
            host.open_editor("/project/UserMapper.xml", "xml", MAPPER, &[(0, 3, 0, 3)]);
            run(&host.invocation(), None).unwrap();
            let model = model_of(&preview_state(&host));
            assert_eq!(model["source"], "com.example.UserMapper.findById");
            let statements = model["statements"].as_array().cloned().unwrap_or_default();
            assert!(
                statements.len() > 1,
                "the whole document is offered, not one statement: {model}"
            );
        });
    }

    /// A-03: several annotated statements and no caret → the command asks
    /// (`host::pick`) instead of answering with a list of ids.
    #[test]
    fn commands_preview_sql_asks_which_annotated_statement_to_render() {
        const JAVA: &str = "package com.example;\n\
public interface UserMapper {\n\
    @Select(\"SELECT id FROM users WHERE id = #{id}\")\n\
    User findById(Long id);\n\
    @Update(\"UPDATE users SET name = #{name}\")\n\
    int rename(String name);\n\
}\n";
        with_model_restore(|| {
            let host = MockHost::install();
            host.open_editor("/project/UserMapper.java", "java", JAVA, &[(0, 0, 0, 0)]);
            // Pick the second entry (`rename`, index 1).
            host.answer_next_prompt(Some(&["1"]));
            run(&host.invocation(), None).unwrap();

            let model = model_of(&preview_state(&host));
            assert_eq!(model["source"], "/project/UserMapper.java#rename");
            assert!(
                compact(model["sql"].as_str().unwrap_or("")).contains("UPDATE users SET name = ?"),
                "{model}"
            );
        });
    }

    /// A dismissed chooser keeps the previous answer: the `unresolved` render
    /// that lists what the file offers.
    #[test]
    fn a_dismissed_chooser_keeps_the_unresolved_listing() {
        const JAVA: &str = "package com.example;\n\
public interface UserMapper {\n\
    @Select(\"SELECT 1\")\n\
    int one();\n\
    @Select(\"SELECT 2\")\n\
    int two();\n\
}\n";
        with_model_restore(|| {
            let host = MockHost::install();
            host.open_editor("/project/UserMapper.java", "java", JAVA, &[(0, 0, 0, 0)]);
            // No scripted answer: the mock dismisses the prompt.
            run(&host.invocation(), None).unwrap();

            let model = model_of(&preview_state(&host));
            assert_eq!(model["confidence"], "unresolved");
            let reason = model["reason"].as_str().unwrap_or("").to_string();
            assert!(
                reason.contains("annotation.method.required"),
                "the listing that names the candidates: {model}"
            );
        });
    }
}
