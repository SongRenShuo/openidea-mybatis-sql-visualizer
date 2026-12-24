//! Preview workbench (T2-2), now the fifth tab of the SQL log panel (L23).
//!
//! The workbench mirrors the IntelliJ edition's "SQL preview" panel
//! (`SqlStandalonePreviewPanel` + `SqlPreviewPanel`): an input pane on top, a
//! preview pane below, a parameter column beside the SQL column, and the tabs
//! SQL / 原文 / 列信息. In the IntelliJ edition that panel is the fifth
//! (closable) tab of the SQL Log tool window, not a tool window of its own, so
//! this build mounts it on that panel's fifth tab (lane L42: the page is the
//! module `web/preview.js`, injected into `#panelPreview`; the same module is
//! the whole page of `web/preview.html`, the shell the API 1.18 dialog will
//! load).
//!
//! This module therefore owns the model and the op handling only; it posts no
//! view message of its own. The log panel carries [`preview_tab`] in its state
//! (`tabs.preview`) and routes `preview-*` messages here, so both halves share
//! one push channel and one page — and [`preview_target`] names the channel
//! when a second mount point exists.
//!
//! Two facts of the OpenIDEA platform shape this panel:
//!
//! - the dialect comes from the settings page, so the panel shows a read-only
//!   label (the IntelliJ panel has no dialect picker either);
//! - the plugin never executes user SQL, so "Execute SQL" stays disabled with
//!   the reason in its tooltip.

use std::collections::BTreeMap;
use std::sync::{Mutex, MutexGuard, OnceLock};

use openidea_plugin::views::{Body, View, ViewEvent};
use openidea_plugin::{ContentDiff, Error, Invocation, PickItem, host};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::analyze::{sources, wrapper};
use crate::core::perf::{self, Severity};
use crate::core::xml::intercept::{self, InterceptConfig};
use crate::core::xml::param;
use crate::core::xml::{ConditionSwitches, Confidence, DetailedRender, MapperSet, RenderOutput};
use crate::core::{dialect, format};
use crate::i18n::t;
use crate::settings;

/// The input is SQL text, used verbatim.
pub const KIND_SQL: &str = "sql";
/// The input is a mapper XML fragment and is rendered into statements.
pub const KIND_XML: &str = "xml";
/// The input is a MyBatis-Plus wrapper chain and is rendered into SQL.
pub const KIND_WRAPPER: &str = "wrapper";

/// Where a render was opened from: a SQL-log row (`model.origin`). Only this
/// origin puts an identity in the meta row — the log row is the one place the
/// reader does not already stand in the file the statement came from.
pub const ORIGIN_LOG: &str = "log";
/// Where a render was opened from: the reader's own source file (a wrapper
/// chain, an annotation, a mapper document, a picked file). The meta row shows
/// no path for it: the dialog is opened on that very file, so its absolute path
/// carries no information (the IntelliJ edition hands `sourceLocation` to the
/// share dialog only).
pub const ORIGIN_EDITOR: &str = "editor";

/// The schema-declared setting the dialect comes from (`settings.schema.json`).
const DIALECT_SETTING: &str = "dialect.default";
/// The key `commands::common` still reads; kept as a second source so a value
/// stored under either name is honoured.
const DIALECT_SETTING_LEGACY: &str = "sql.dialect";
/// Used when neither setting holds a value.
const FALLBACK_DIALECT: &str = "MySQL";

/// Lane L34: format the statement a hand-off put in the preview.
const FORMAT_ON_PREVIEW_SETTING: &str = "render.formatOnPreview";

/// Lane L48: where the preview opens. `dialog` is the IntelliJ edition's modal
/// `SqlPreviewDialog` (API 1.18 `[[contributes.dialogs]]`); `tab` is the fifth
/// tab of the log panel, the shell this build shipped before dialogs existed.
/// Declared on the SQL Preview settings page.
const PRESENTATION_SETTING: &str = "preview.presentation";

/// The one dialog id (`plugin.toml`), used to post to and reveal the preview.
pub const DIALOG_VIEW_ID: &str = "sqlv-preview";

/// How many project files one "load from file" pick lists.
const PICK_LIMIT: u32 = 200;

/// The diff viewer's file name, so its right side gets SQL highlighting (same
/// choice `commands::preview_sql_diff` makes).
const DIFF_FILE_NAME: &str = "sql";

/// The document name a pasted fragment is rendered under; it only shows up in
/// load diagnostics.
const FRAGMENT_DOC: &str = "<workbench>";

/// What the workbench shows: one statement with its restored parameters.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct WorkbenchModel {
    /// The executable SQL; empty for `unresolved` renders.
    pub sql: String,
    #[serde(default)]
    pub params: Vec<String>,
    pub dialect: String,
    /// `exact` / `partial` / `unresolved`; empty when nothing was rendered.
    #[serde(default)]
    pub confidence: String,
    /// Where the statement came from (mapper path, statement id), for the header.
    ///
    /// Kept verbatim (MCP output and the cases assert this exact value). The
    /// meta row no longer prints it — see [`Self::location`].
    #[serde(default)]
    pub source: String,
    /// Where this render was opened from: `log` / `editor`, empty for a render
    /// the page itself asked for. Only `log` gets a provenance cell.
    #[serde(default)]
    pub origin: String,
    /// The provenance identity the meta row shows: `类名#方法` for a SQL-log
    /// row, empty for an editor render (the reader is already in that file, so
    /// its path is not an identity worth a cell).
    #[serde(default)]
    pub location: String,
    /// The text the user typed or loaded, verbatim (the "原文" tab).
    #[serde(default)]
    pub raw: String,
    /// Column names, when whatever produced the render supplied them; empty
    /// means "not available", never "no columns".
    #[serde(default)]
    pub columns: Vec<String>,
    /// `sql` or `xml`; empty before the first render.
    #[serde(default)]
    pub kind: String,
    /// What could not be rendered, one line per key/detail pair — the render's
    /// reasons, never its notes. Empty when nothing was left out.
    #[serde(default)]
    pub reason: String,
    /// How final the render is, one line per key/detail pair: the explanation
    /// keys of [`crate::analyze::sources::is_explanation`] (a runtime condition
    /// rendered as if it held, the wrapper renderer's own sentence). A render
    /// that *happened* keeps its SQL and says so here; mixing these into
    /// `reason` made a successful wrapper preview read as a failure. Empty when
    /// there is nothing to explain.
    #[serde(default)]
    pub notes: String,
    /// The reasons as a list, one entry per reason line of `reason` (B-55). The
    /// page shows "共 N 条" plus the first entry and keeps the whole list in the
    /// strip's tooltip; it is derived from `reason` on every push, so the two
    /// can never disagree. Empty when nothing was left out.
    #[serde(default)]
    pub warnings: Vec<String>,
    /// Localised performance-advice line for the rendered SQL.
    #[serde(default)]
    pub advice: String,
    /// Every statement id this render can switch between (lane L45). Empty for
    /// inline SQL, a log row, and a mapper that holds no statement: the page
    /// then hides the statement picker instead of showing a fake choice. A
    /// mapper with one statement also lists that one, so the picker can tell
    /// "no choice" (one entry) from "not a mapper" (none).
    #[serde(default)]
    pub statements: Vec<String>,
    /// The id of the statement `sql` was rendered from (lane L45); empty when
    /// the render is not a mapper statement.
    #[serde(default)]
    pub statement: String,
    /// One entry per `?` in `sql`, in the same order (C06): the `#{}` name, its
    /// type class, the placeholder the page shows and the value the render
    /// bound. Empty for inline SQL with no placeholders and for models built by
    /// callers that only have the statement text.
    #[serde(default)]
    pub parameters: Vec<ParamView>,
    /// The statement's `<if>` / `<when>` switches (C07), in document order.
    /// `sql` was rendered with exactly these switches, so the page can draw the
    /// list and re-render from it without a second lookup.
    #[serde(default)]
    pub conditions: Vec<ConditionView>,
    /// The table the render knows it touches (a wrapper's entity table). Empty
    /// means "not known", never "no table": the page hides the segment instead
    /// of guessing one out of the statement text.
    #[serde(default)]
    pub table: String,
    /// `sd` — the call-stack snapshot the log row carried (E-08), exactly as the
    /// agent wrote it (`类#方法:行` joined by `<-`). `None` for an editor render
    /// and for a row the agent did not cover.
    #[serde(default)]
    pub stack_digest: Option<String>,
    /// `th` — the thread that ran the statement (agent channel), shown in the
    /// stack card's title like the reference's `panel.stackPopup.titleWithThread`.
    #[serde(default)]
    pub thread_name: Option<String>,
    /// The SQL-log row this render came from, so a frame click in the preview's
    /// stack card can be routed back to the log panel's `jump-frame` (which
    /// reads the row's own digest — the page never sends a path).
    #[serde(default)]
    pub log_line: Option<usize>,
}

/// One named parameter of the current render (C06).
///
/// `kind` is the class the parameter pane shows (`text` / `number` /
/// `temporal` / `collection` / `object` / `unknown`), and `kind_source` says
/// where it came from: `declared` (the `#{}` token said `jdbcType` /
/// `javaType`), `inferred` (the reference's collection-name heuristic),
/// `value` (the bound value's JSON type) or `none`. Warnings are hints — the
/// value is rendered exactly as typed, never blocked.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ParamView {
    /// The `#{}` property (`id`, `user.name`); for a clause an interceptor
    /// appended, the column or `page.offset` / `page.size`.
    pub name: String,
    pub kind: String,
    #[serde(default)]
    pub kind_source: String,
    /// The text an empty box shows, already localised (empty = no hint).
    #[serde(default)]
    pub placeholder: String,
    /// The value the render bound; empty when the placeholder resolved to null.
    #[serde(default)]
    pub value: String,
    /// The localised mismatch hint, empty when the value fits.
    #[serde(default)]
    pub warning: String,
    /// True for a placeholder an interceptor appended (C14), so the page can
    /// mark it as simulated rather than written in the statement.
    #[serde(default)]
    pub injected: bool,
    /// The wildcard side a `LIKE` value is backfilled with (`left` / `right` /
    /// `anywhere`), the reference's `ParamHint.likePosition`. Empty for every
    /// parameter that is not a fuzzy comparison.
    #[serde(default)]
    pub like_position: String,
}

/// One dynamic-condition switch (C07).
///
/// `id` is the node's position in the statement tree (the reference uses the
/// raw `test` expression, which collides when one expression appears twice;
/// a path cannot), `label` is that expression — what the reference's
/// `XmlConditionView` shows — and `enabled` is the switch the SQL was rendered
/// with.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ConditionView {
    pub id: String,
    pub label: String,
    pub enabled: bool,
    /// `if` or `when`.
    #[serde(default)]
    pub kind: String,
    /// The `<choose>` this branch belongs to (empty for `<if>`): branches of
    /// one group exclude each other.
    #[serde(default)]
    pub group: String,
    /// A wrapper row's boolean prefix (W6): `always_true` / `always_false` /
    /// `default_true`, or empty when the row has no boolean prefix to report.
    /// Mapper `<if>` rows leave it empty — their switch is the expression
    /// itself, not a boolean argument.
    #[serde(default)]
    pub flag: String,
    /// The prefix argument verbatim, for the tooltip: `true`, `false` or the
    /// runtime expression the reader wrote. Empty when `flag` is.
    #[serde(default)]
    pub flag_source: String,
    /// A condition that always takes part, so the batch 全选 / 全不选 leaves it
    /// alone (B-57, the reference's `ConditionToggle.fixed` / FR-0049): a
    /// wrapper leaf written in its plain shape (`qw.eq("status", 1)` — no
    /// boolean prefix to switch). Turning it off would show a preview that
    /// differs from what the machine really runs.
    ///
    /// Decided exactly as the reference decides it: no boolean prefix ⇒ fixed.
    /// A leaf *with* a prefix (`eq(cond, …)`) is switchable, so not fixed. A
    /// mapper `<if>` row is never fixed — its switch is the `test` expression
    /// itself — and anything this build cannot classify is left `false`
    /// rather than guessed.
    #[serde(default)]
    pub fixed: bool,
}

/// What a wrapper render needs to run again: the chain text plus the
/// field→column projection the command read out of the project.
///
/// The model cannot carry this (the page has no use for the projection, and the
/// chain is the "原文" text anyway), so the preview store keeps it beside the
/// mapper document: both let the page re-render without the host shipping the
/// source again. `derived` is the `@TableField`-less projection flag, which
/// downgrades an otherwise `exact` render to `partial`.
#[derive(Debug, Clone)]
pub struct WrapperContext {
    pub text: String,
    pub columns: crate::analyze::wrapper::EntityColumns,
    pub derived: bool,
}

impl Default for WorkbenchModel {
    fn default() -> Self {
        Self {
            sql: String::new(),
            params: Vec::new(),
            dialect: FALLBACK_DIALECT.to_string(),
            confidence: String::new(),
            source: String::new(),
            origin: String::new(),
            location: String::new(),
            raw: String::new(),
            columns: Vec::new(),
            kind: String::new(),
            reason: String::new(),
            notes: String::new(),
            warnings: Vec::new(),
            advice: String::new(),
            statements: Vec::new(),
            statement: String::new(),
            parameters: Vec::new(),
            conditions: Vec::new(),
            table: String::new(),
            stack_digest: None,
            thread_name: None,
            log_line: None,
        }
    }
}

impl WorkbenchModel {
    pub fn new(sql: &str, params: Vec<String>, dialect: &str) -> Self {
        Self {
            sql: sql.to_string(),
            params,
            dialect: dialect.to_string(),
            ..Self::default()
        }
    }

    /// The parameter row's text: the values joined by
    /// `render.paramsSeparator` (the accessor falls back to `", "` for an empty
    /// row, so the row never glues two values together).
    pub fn params_text(&self) -> String {
        let separator = settings::params_separator();
        self.params.join(separator.as_str())
    }

    /// What the Copy button puts on the clipboard: the executable SQL with SQL
    /// comments stripped, matching the reference's `SqlCommentStripper`: a
    /// copied statement is what runs, so `--` notes never travel with it.
    pub fn copy_text(&self) -> String {
        strip_sql_comments(&self.sql)
    }

    /// What Export hands over: the statement formatted for the current dialect
    /// (a no-op for unknown dialects).
    pub fn export_text(&self) -> String {
        match dialect::by_name(&self.dialect) {
            Some(found) => format_with_settings(&self.sql, found),
            None => self.sql.clone(),
        }
    }

    /// The formatted form of the executable SQL for an explicit dialect name;
    /// empty when there is no SQL to format.
    pub fn formatted_sql(&self, dialect_name: &str) -> String {
        if !self.has_sql() {
            return String::new();
        }
        match dialect::by_name(dialect_name) {
            Some(found) => format_with_settings(&self.sql, found),
            None => self.sql.clone(),
        }
    }

    pub fn has_sql(&self) -> bool {
        !self.sql.trim().is_empty()
    }

    /// The parameter line a share carries: `name=value` pairs in row order, or
    /// `-` when the render has none (B-45).
    ///
    /// The reference's `MarkdownFormatter` builds the same string out of its
    /// `sources` + `paramValues`; here the rows already carry both, and a row
    /// with no name falls back to its ordinal so a bare `?` still shows a value.
    pub fn share_params_line(&self) -> String {
        let mut parts: Vec<String> = Vec::new();
        for (index, param) in self.parameters.iter().enumerate() {
            let name = if param.name.is_empty() {
                format!("#{}", index + 1)
            } else {
                param.name.clone()
            };
            let value = if param.value.is_empty() {
                self.params.get(index).cloned().unwrap_or_default()
            } else {
                param.value.clone()
            };
            parts.push(if value.is_empty() {
                format!("{name}=?")
            } else {
                format!("{name}={value}")
            });
        }
        if parts.is_empty() {
            for (index, value) in self.params.iter().enumerate() {
                if value.is_empty() {
                    continue;
                }
                parts.push(format!("#{}={}", index + 1, value));
            }
        }
        if parts.is_empty() {
            "-".to_string()
        } else {
            parts.join(", ")
        }
    }

    /// The shared text in one of the four formats (B-45).
    ///
    /// `format` is one of:
    /// - `markdown` — a fenced ```sql block, a `参数` line and a meta line (the
    ///   reference's `MarkdownFormatter.format`);
    /// - `table` — one row of the reference's `formatAsTable` table, escaped so
    ///   a newline cannot break the table;
    /// - `sql` — the executable statement on its own (`copy_text`, so what is
    ///   shared is what runs);
    /// - `html` — a self-contained page (the reference's `HtmlReportFormatter`),
    ///   which is the one format this platform can also save to a file.
    ///
    /// `diagnostics` appends what the preview knows about the render — the
    /// confidence, the dialect, the warnings and the reason — as a comment in
    /// `sql`, a list in `markdown`, an extra table row in `table` and a section
    /// in `html`. Nothing here invents a value the render did not produce.
    pub fn share_text(&self, format: &str, diagnostics: bool) -> String {
        let sql = self.copy_text();
        let params = self.share_params_line();
        let confidence = if self.confidence.is_empty() {
            "-".to_string()
        } else {
            self.confidence.clone()
        };
        let dialect = if self.dialect.is_empty() {
            "-".to_string()
        } else {
            self.dialect.clone()
        };
        let warnings = self.warning_lines();
        match format {
            "sql" => {
                if !diagnostics {
                    return sql;
                }
                let mut out = format!(
                    "-- mybatis-sql preview (dialect: {dialect}, confidence: {confidence})\n"
                );
                if !self.source.is_empty() {
                    out.push_str(&format!("-- source: {}\n", self.source));
                }
                for warning in &warnings {
                    out.push_str(&format!("-- warning: {warning}\n"));
                }
                if !self.advice.is_empty() {
                    out.push_str(&format!("-- advice: {}\n", self.advice));
                }
                out.push_str(&sql);
                out
            }
            "table" => {
                // 来源: the render's own source (the reference's `sourceText`),
                // the log row's provenance when that is all it has, `-` else.
                let origin = if !self.source.is_empty() {
                    self.source.clone()
                } else {
                    self.location.clone()
                };
                let mut cells = vec![
                    if origin.is_empty() {
                        "-".to_string()
                    } else {
                        origin
                    },
                    sql.trim().to_string(),
                    params,
                    if self.table.is_empty() {
                        "-".to_string()
                    } else {
                        self.table.clone()
                    },
                    dialect,
                ];
                if diagnostics {
                    cells.push(format!("置信度 {confidence}"));
                    cells.push(if warnings.is_empty() {
                        "无".to_string()
                    } else {
                        warnings.join("; ")
                    });
                }
                let header = if diagnostics {
                    "| 来源 | SQL | 参数 | 表 | 方言 | 置信度 | 警示 |\n| --- | --- | --- | --- | --- | --- | --- |"
                } else {
                    "| 来源 | SQL | 参数 | 表 | 方言 |\n| --- | --- | --- | --- | --- |"
                };
                let row: Vec<String> = cells.iter().map(|cell| share_escape_table(cell)).collect();
                format!("{header}\n| {} |", row.join(" | "))
            }
            "html" => {
                let mut out = String::new();
                out.push_str("<!doctype html>\n<html lang=\"zh\">\n<head>\n");
                out.push_str("<meta charset=\"utf-8\">\n");
                out.push_str(&format!(
                    "<title>{}</title>\n",
                    share_text_of("MyBatis SQL 预览", "MyBatis SQL preview")
                ));
                out.push_str(
                    "<style>body{font-family:system-ui,sans-serif;margin:24px;line-height:1.5}\
pre{background:#f5f5f5;padding:12px;border-radius:6px;overflow:auto}\
table{border-collapse:collapse}td,th{border:1px solid #ccc;padding:4px 8px}\
</style>\n</head>\n<body>\n",
                );
                out.push_str(&format!(
                    "<h1>{}</h1>\n",
                    share_text_of("MyBatis SQL 预览", "MyBatis SQL preview")
                ));
                out.push_str(&format!("<pre>{}</pre>\n", share_escape_html(&sql)));
                out.push_str(&format!(
                    "<p>{}: {} &middot; {}: {}</p>\n",
                    t("view.workbench.dialect"),
                    share_escape_html(&dialect),
                    t("view.workbench.confidence"),
                    share_escape_html(&confidence)
                ));
                if diagnostics {
                    out.push_str(&format!(
                        "<h2>{}</h2>\n<ul>\n",
                        share_text_of("诊断信息", "Diagnostics")
                    ));
                    out.push_str(&format!(
                        "<li>{}: {}</li>\n",
                        t("view.workbench.params"),
                        share_escape_html(&params)
                    ));
                    if !self.advice.is_empty() {
                        out.push_str(&format!(
                            "<li>{}: {}</li>\n",
                            share_text_of("性能建议", "Advice"),
                            share_escape_html(&self.advice)
                        ));
                    }
                    for warning in &warnings {
                        out.push_str(&format!("<li>{}</li>\n", share_escape_html(warning)));
                    }
                    out.push_str("</ul>\n");
                }
                out.push_str("</body>\n</html>\n");
                out
            }
            _ => {
                let mut out = format!("```sql\n{}\n```", sql.trim_end());
                if params != "-" {
                    out.push_str(&format!("\n> 参数：`[{params}]`"));
                }
                let meta = self.share_meta_parts();
                if !meta.is_empty() {
                    out.push_str(&format!("\n> {}", meta.join(" | ")));
                }
                if diagnostics {
                    out.push_str(&format!(
                        "\n\n**{}**\n- {}: {}\n- {}: {}\n- {}: {}\n",
                        share_text_of("诊断信息", "Diagnostics"),
                        t("view.workbench.confidence"),
                        confidence,
                        t("view.workbench.dialect"),
                        dialect,
                        t("view.workbench.params"),
                        params
                    ));
                    if !self.advice.is_empty() {
                        out.push_str(&format!(
                            "- {}: {}\n",
                            share_text_of("性能建议", "Advice"),
                            self.advice
                        ));
                    }
                    for warning in &warnings {
                        out.push_str(&format!("- {}\n", warning));
                    }
                }
                out
            }
        }
    }

    /// The meta fragments a share carries (the reference's `buildMeta`).
    fn share_meta_parts(&self) -> Vec<String> {
        let mut meta: Vec<String> = Vec::new();
        if !self.source.is_empty() {
            meta.push(format!(
                "{}：{}",
                share_text_of("来源", "Source"),
                self.source
            ));
        }
        if !self.table.is_empty() {
            meta.push(format!("{}：{}", share_text_of("表", "Table"), self.table));
        }
        if !self.dialect.is_empty() {
            meta.push(format!("{}：{}", t("view.workbench.dialect"), self.dialect));
        }
        meta
    }

    /// The reason text as the list the degradation strip counts (B-55).
    ///
    /// `reason` is already one `[key] detail` line per thing the render left
    /// out, so the list is those lines — never a second source that could
    /// drift from what the strip paints. Blank lines are dropped, so a reason
    /// that ends in a newline does not count as an extra warning.
    pub fn warning_lines(&self) -> Vec<String> {
        self.reason
            .lines()
            .map(str::trim_end)
            .filter(|line| !line.trim().is_empty())
            .map(str::to_string)
            .collect()
    }

    /// What the strip's Copy button copies, by what the render carries (B-56).
    ///
    /// This is the reference's `copyMessageKind` (D320): the button's label,
    /// its visibility and its payload all come from this one tier, so the label
    /// can never say one thing while the clipboard holds another.
    ///
    /// - [`CopyKind::Error`] — there are reasons. The payload is the reasons
    ///   **alone**: an error is copied to paste into an issue, and appending
    ///   unrelated performance advice to it is the defect the reference fixed.
    /// - [`CopyKind::Diagnostics`] — no reasons, but the performance line
    ///   carries real findings. The payload is that line, verbatim.
    /// - [`CopyKind::None`] — nothing to copy; the button hides and a click
    ///   from a stale page reports that nothing was copied.
    ///
    /// "Real findings" is decided on the analyser, not on the display string:
    /// `advice` is non-empty for every render (a clean statement reads
    /// "no performance advice"), and that sentence is not advice anyone wants
    /// on a clipboard.
    pub fn copy_kind(&self, dialect_name: &str) -> CopyKind {
        if !self.reason.trim().is_empty() {
            return CopyKind::Error;
        }
        if self.has_perf_findings(dialect_name) {
            return CopyKind::Diagnostics;
        }
        CopyKind::None
    }

    /// True when `core::perf` reports something for the statement — the tier
    /// behind [`Self::copy_kind`]'s diagnostics arm and nothing else.
    fn has_perf_findings(&self, dialect_name: &str) -> bool {
        !self.sql.trim().is_empty() && !perf::analyze(&self.sql, dialect_name).is_empty()
    }

    /// The clipboard text for a [`CopyKind`], or `None` when there is none.
    pub fn copy_payload(&self, kind: CopyKind, dialect_name: &str) -> Option<String> {
        match kind {
            CopyKind::Error => Some(self.reason.trim().to_string()).filter(|text| !text.is_empty()),
            CopyKind::Diagnostics => self
                .has_perf_findings(dialect_name)
                .then(|| self.advice.trim().to_string())
                .filter(|text| !text.is_empty()),
            CopyKind::None => None,
        }
    }

    /// The column tab's text; empty means the render carried no column info.
    pub fn columns_text(&self) -> String {
        self.columns.join("\n")
    }

    /// All fifteen dialect names, in the order `core::dialect` lists them.
    pub fn dialect_options() -> Vec<String> {
        dialect::all()
            .iter()
            .map(|item| item.name.to_string())
            .collect()
    }

    /// Switches the dialect; returns false (and keeps the old one) when the
    /// name is unknown. The page cannot call this: the dialect is read-only
    /// and comes from the settings page.
    pub fn with_dialect(&mut self, name: &str) -> bool {
        if dialect::by_name(name).is_none() {
            return false;
        }
        self.dialect = name.to_string();
        true
    }

    /// The display fields of the selected dialect (quote pair, pagination
    /// shape, keyword case). `None` when the name is not a known dialect.
    pub fn dialect_display(&self) -> Option<DialectDisplay> {
        let found = dialect::by_name(&self.dialect)?;
        let capabilities = &found.capabilities;
        Some(DialectDisplay {
            name: found.name.to_string(),
            quote_open: capabilities.quote_open.to_string(),
            quote_close: capabilities.quote_close.to_string(),
            pagination: format!("{:?}", capabilities.pagination),
            keyword_case: format!("{:?}", capabilities.keyword_case),
        })
    }

    /// Localised confidence badge, empty when the caller did not set one.
    pub fn confidence_label(&self) -> String {
        confidence_label(&self.confidence)
    }

    /// `(label, value)` rows for a declarative form rendering.
    pub fn display_fields(&self) -> Vec<(String, String)> {
        let mut fields = vec![
            (t("view.workbench.sql"), self.sql.clone()),
            (t("view.workbench.params"), self.params_text()),
            (t("view.workbench.dialect"), self.dialect.clone()),
        ];
        let confidence = self.confidence_label();
        if !confidence.is_empty() {
            fields.push((t("view.workbench.confidence"), confidence));
        }
        fields
    }
}

/// Formats `sql` for `dialect` the way the Rendering page asks:
/// `render.sqlCase` for the keyword case and `render.indentWidth` for the
/// indent step, both fed to [`format::format_with_indent`].
///
/// The dialect still decides everything language-specific (quoting, pagination,
/// clause layout); only those two rows override what it declares, because they
/// are the rows the settings page owns and `render.sqlCase` declares `upper`
/// for every dialect.
fn format_with_settings(sql: &str, dialect: &dialect::Dialect) -> String {
    let mut found = *dialect;
    found.capabilities.keyword_case = settings::keyword_case();
    format::format_with_indent(sql, &found, settings::indent_width())
}

/// Placeholder written over comment characters while scanning, so a line can
/// tell "only a comment" from "code" before the markers are dropped. Never
/// reaches the output (`filter_commented_lines` removes them).
const COMMENT_MARK: char = '\u{0}';

/// Strips `-- … EOL` and `/* … */` comments, leaving string literals and
/// quoted identifiers untouched.
///
/// This mirrors the IntelliJ edition's `SqlCommentStripper.strip`, whose
/// contract the reference's Copy button promises: comments are marked while
/// scanning, comment-only lines disappear instead of leaving blank lines, and
/// each kept line loses its trailing whitespace. `''` / `""` doubled quotes and
/// backslash escapes inside a quoted span are honoured, so `'-- not a comment'`
/// survives.
pub(crate) fn strip_sql_comments(sql: &str) -> String {
    if sql.is_empty() {
        return String::new();
    }
    let mut chars: Vec<char> = sql.chars().collect();
    let mut i = 0;
    while i < chars.len() {
        let ch = chars[i];
        if ch == '\'' || ch == '"' || ch == '`' {
            i = skip_quoted_span(&chars, i, ch);
            continue;
        }
        if ch == '-' && i + 1 < chars.len() && chars[i + 1] == '-' {
            while i < chars.len() && chars[i] != '\n' {
                chars[i] = COMMENT_MARK;
                i += 1;
            }
            continue;
        }
        if ch == '/' && i + 1 < chars.len() && chars[i + 1] == '*' {
            chars[i] = COMMENT_MARK;
            chars[i + 1] = COMMENT_MARK;
            i += 2;
            while i < chars.len() {
                if chars[i] == '*' && i + 1 < chars.len() && chars[i + 1] == '/' {
                    chars[i] = COMMENT_MARK;
                    chars[i + 1] = COMMENT_MARK;
                    i += 2;
                    break;
                }
                if chars[i] != '\n' {
                    chars[i] = COMMENT_MARK;
                }
                i += 1;
            }
            continue;
        }
        i += 1;
    }
    filter_commented_lines(&chars)
}

/// One quoted span (string literal or quoted identifier), starting at `start`.
/// Returns the index just past the closing quote (or the end of input).
fn skip_quoted_span(chars: &[char], start: usize, quote: char) -> usize {
    let mut i = start + 1;
    while i < chars.len() {
        if chars[i] == '\\' {
            i += 2;
            continue;
        }
        if chars[i] == quote {
            // A doubled quote is an escaped one, not the end of the span.
            if i + 1 < chars.len() && chars[i + 1] == quote {
                i += 2;
                continue;
            }
            return i + 1;
        }
        i += 1;
    }
    chars.len()
}

/// Drops marked (comment) characters, then removes lines that held only a
/// comment and trims trailing whitespace from the lines that remain.
fn filter_commented_lines(chars: &[char]) -> String {
    let mut out = String::with_capacity(chars.len());
    let mut i = 0;
    while i < chars.len() {
        let mut end = i;
        while end < chars.len() && chars[end] != '\n' {
            end += 1;
        }
        let has_code = (i..end).any(|k| chars[k] != COMMENT_MARK && !chars[k].is_whitespace());
        let has_mark = (i..end).any(|k| chars[k] == COMMENT_MARK);
        if has_code || !has_mark {
            let line: String = (i..end)
                .filter(|&k| chars[k] != COMMENT_MARK)
                .map(|k| chars[k])
                .collect();
            out.push_str(line.trim_end());
            if end < chars.len() {
                out.push('\n');
            }
        }
        i = if end < chars.len() { end + 1 } else { end };
    }
    out
}

/// The fields that change when the dialect switches.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct DialectDisplay {
    pub name: String,
    pub quote_open: String,
    pub quote_close: String,
    pub pagination: String,
    pub keyword_case: String,
}

// ---------------------------------------------------------------------------
// The dialect the settings page decides
// ---------------------------------------------------------------------------

/// The configured dialect and whether it is only the fallback.
///
/// `true` means the user never set a value, so the page shows `MySQL（默认）`
/// and the hint pointing at the settings page.
pub fn configured_dialect() -> (String, bool) {
    for key in [DIALECT_SETTING, DIALECT_SETTING_LEGACY] {
        if let Some(value) = host::setting_string(key) {
            let value = value.trim();
            if !value.is_empty() {
                return (value.to_string(), false);
            }
        }
    }
    (FALLBACK_DIALECT.to_string(), true)
}

/// The dialect's capability summary, for the meta line's tooltip.
pub fn capabilities_text(name: &str) -> String {
    let Some(found) = dialect::by_name(name) else {
        return t("view.workbench.no_dialect");
    };
    let capabilities = &found.capabilities;
    [
        t("view.workbench.cap.quote")
            .replace("{0}", &capabilities.quote_open.to_string())
            .replace("{1}", &capabilities.quote_close.to_string()),
        t("view.workbench.cap.pagination")
            .replace("{0}", &format!("{:?}", capabilities.pagination)),
        t("view.workbench.cap.keyword_case")
            .replace("{0}", &format!("{:?}", capabilities.keyword_case)),
    ]
    .join("\n")
}

// ---------------------------------------------------------------------------
// Rendering the input
// ---------------------------------------------------------------------------

/// Guesses the input kind the way the IntelliJ panel does: a mapper fragment
/// is anything that opens a `<mapper>` root or a statement tag.
///
/// Everything else is a statement, with one exception: Java wrapper code
/// ([`sources::looks_like_java_fragment`]). The panel's input box takes a pasted
/// chain as readily as a statement, and calling that a statement is how the
/// defect this lane fixes started — the Java was echoed back as `sql` and
/// labelled `exact`. The detection is content-based and never guesses from
/// shape: a wrapper class token needs a construction or a call beside it, and a
/// `::` needs a bean accessor on its right.
pub fn detect_kind(text: &str) -> &'static str {
    for needle in [
        "<mapper", "<select", "<insert", "<update", "<delete", "<sql ",
    ] {
        if text.contains(needle) {
            return KIND_XML;
        }
    }
    if sources::looks_like_java_fragment(text) {
        return KIND_WRAPPER;
    }
    KIND_SQL
}

/// Renders `text` (of `kind`, or auto-detected when `kind` is not one of the
/// three known values) into the workbench model. Pure: no `host::` calls.
///
/// A wrapper fragment that arrives here has no project index behind it — this
/// entry is what the commands and the tests call — so it renders
/// [`wrapper_unavailable`]: `unresolved`, with the reason and no SQL. The panel
/// has a window and does the real render ([`wrapper_panel_model`]).
pub fn render_input(text: &str, kind: &str, dialect_name: &str) -> WorkbenchModel {
    let kind = match kind {
        KIND_SQL | KIND_XML | KIND_WRAPPER => kind,
        _ => detect_kind(text),
    };
    let mut model = match kind {
        KIND_XML => render_mapper(text, dialect_name),
        KIND_WRAPPER => wrapper_unavailable(text, dialect_name),
        _ => plain_sql(text, dialect_name),
    };
    guard_confidence(&mut model);
    model
}

/// Plain SQL is used verbatim: nothing is inferred, so the render is `exact`.
fn plain_sql(text: &str, dialect_name: &str) -> WorkbenchModel {
    let sql = text.trim_end().to_string();
    let mut model = WorkbenchModel::new(&sql, Vec::new(), dialect_name);
    model.raw = text.to_string();
    model.kind = KIND_SQL.to_string();
    model.confidence = if sql.trim().is_empty() {
        String::new()
    } else {
        "exact".to_string()
    };
    model.advice = advice_text(&sql, dialect_name);
    model
}

/// A Java wrapper fragment in a render path with no project index.
///
/// `render_input` is pure by contract, so it cannot look the entity class up;
/// without a projection there is no field→column mapping and no SQL. The model
/// therefore says what the text *is* and where it can be rendered, and carries
/// no statement at all. What it must never do is what it used to: echo the Java
/// back as `sql` and call that `exact`.
fn wrapper_unavailable(text: &str, dialect_name: &str) -> WorkbenchModel {
    let mut model = WorkbenchModel::new("", Vec::new(), dialect_name);
    model.raw = text.to_string();
    model.kind = KIND_WRAPPER.to_string();
    model.confidence = "unresolved".to_string();
    model.reason = reason_line(sources::KEY_FRAGMENT_INPUT, "");
    model
}

/// One reason line in the form [`diagnostic_lines`] produces (`[key] text`), so
/// the degradation strip, the "copy reason" action and the rendered reasons read
/// the same. An empty `detail` shows the key's own text without the
/// `text（detail）` parentheses `reason_body` would add around nothing.
pub(crate) fn reason_line(key: &str, detail: &str) -> String {
    let body = if detail.trim().is_empty() {
        t(key)
    } else {
        crate::i18n::reason_body(key, detail)
    };
    format!("[{key}] {body}")
}

/// Downgrades a claim the model cannot back up.
///
/// `exact` means "this SQL is the statement the source describes". A render that
/// produced no SQL cannot make that claim, so it is `unresolved` instead —
/// whatever the branch that built it thought. The defect this closes was exactly
/// this pair of fields disagreeing: `sql` holding the input verbatim (Java) and
/// `confidence` saying `exact`.
fn guard_confidence(model: &mut WorkbenchModel) {
    if model.confidence == "exact" && model.sql.trim().is_empty() {
        model.confidence = "unresolved".to_string();
    }
}

/// A mapper fragment goes through [`MapperSet`]; only its first statement is
/// previewed until the page picks another one (lane L45 asks for a different id
/// through the `preview-statement` op, which re-enters this function with it).
fn render_mapper(text: &str, dialect_name: &str) -> WorkbenchModel {
    render_mapper_statement(text, None, dialect_name)
}

/// Renders one statement of a mapper document (`None` = the first one).
///
/// The model lists every statement id the picker may offer (lane L45), so the
/// page can switch without the host shipping the whole file again: the ids and
/// the chosen one travel in the model, and the mapper text itself stays in the
/// preview store ([`set_mapper_source`]).
pub(crate) fn render_mapper_statement(
    text: &str,
    statement: Option<&str>,
    dialect_name: &str,
) -> WorkbenchModel {
    render_mapper_statement_with(text, statement, dialect_name, ConditionSwitches::Defaults)
}

/// [`render_mapper_statement`] with an explicit branch policy (C07).
///
/// [`ConditionSwitches::Defaults`] renders the statement's shape (every
/// condition at its default truth, so the preview shows the branches a mapper
/// can produce); [`ConditionSwitches::Page`] applies the reader's switches on
/// top. The model carries the effective switches back, so the page and the SQL
/// always agree.
pub(crate) fn render_mapper_statement_with(
    text: &str,
    statement: Option<&str>,
    dialect_name: &str,
    switched: ConditionSwitches<'_>,
) -> WorkbenchModel {
    let mut model = WorkbenchModel::new("", Vec::new(), dialect_name);
    model.raw = text.to_string();
    model.kind = KIND_XML.to_string();

    let (set, issues) = MapperSet::load(&[(FRAGMENT_DOC, text)]);
    let mut reasons: Vec<String> = issues
        .iter()
        .map(|issue| format!("[{}] {}: {}", issue.message_key, issue.path, issue.detail))
        .collect();

    let ids = statement_ids(&set);
    model.statements = ids.clone();
    let chosen = match statement {
        Some(id) => Some(id.to_string()),
        None => ids.first().cloned(),
    };
    let Some(id) = chosen else {
        model.confidence = "unresolved".to_string();
        reasons.push(format!("[{}]", crate::core::xml::KEY_STATEMENT_NOT_FOUND));
        model.reason = reasons.join("\n");
        return model;
    };

    let detailed = set.render_detailed(&id, &json!({}), switched);
    model.confidence = confidence_str(detailed.output.confidence).to_string();
    model.source = id.clone();
    model.statement = id;
    model.conditions = detailed.conditions.iter().map(condition_view).collect();
    if detailed.output.confidence == Confidence::Unresolved {
        // `unresolved` never carries SQL: only the reason goes to the page.
        model.sql.clear();
        model.params.clear();
        model.parameters.clear();
    } else {
        model.sql = detailed.output.sql.trim_end().to_string();
        apply_parameters(&mut model, &detailed);
    }
    // The render's own diagnostics go to the two fields the page draws apart:
    // `notes` says how final the SQL is, `reason` what was left out.
    let (notes, diagnostics) = diagnostic_lines(&detailed.output);
    model.notes = notes.join("\n");
    reasons.extend(diagnostics);
    if detailed.output.confidence != Confidence::Unresolved {
        // C14: the MyBatis-Plus interceptors the settings page switched on.
        reasons.extend(apply_intercepts(&mut model, dialect_name));
    }
    model.reason = reasons.join("\n");
    model.advice = advice_text(&model.sql, dialect_name);
    model
}

/// One core condition view → the model's shape.
///
/// A mapper `<if>` / `<when>` branch has no boolean prefix argument: its switch
/// is the `test` expression itself, so the two flag fields stay empty (the page
/// then draws no flag span at all).
pub(crate) fn condition_view(view: &crate::core::xml::render::ConditionView) -> ConditionView {
    ConditionView {
        id: view.id.clone(),
        label: view.label.clone(),
        enabled: view.enabled,
        kind: view.kind.as_str().to_string(),
        group: view.group.clone(),
        flag: String::new(),
        flag_source: String::new(),
        // A mapper `<if>` / `<when>` is never fixed: its switch is the `test`
        // expression itself, which is exactly what the checkbox toggles.
        fixed: false,
    }
}

/// Fills `params` (the legacy, value-only list) and `parameters` (C06) from one
/// detailed render, keeping the two aligned: `parameters[i]` describes the
/// `?` that `params[i]` binds.
pub(crate) fn apply_parameters(model: &mut WorkbenchModel, detailed: &DetailedRender) {
    let values = &detailed.output.params;
    model.params = Vec::with_capacity(values.len());
    model.parameters = Vec::with_capacity(detailed.params.len());
    for (index, value) in values.iter().enumerate() {
        // A `?` written directly in the statement (not a `#{}`) has no metadata
        // entry; its row then shows the ordinal and an empty name. A `?` an
        // interceptor appended is not here at all — `apply_intercepts` adds its
        // rows after this list is complete.
        let text = if value.is_null() {
            String::new()
        } else {
            param_text(value)
        };
        model.params.push(text);
        let meta = detailed.params.get(index);
        let name = meta
            .map(|meta| readable_parameter_name(&meta.name))
            .unwrap_or_default();
        model.parameters.push(param_view(
            &name,
            meta.and_then(|meta| meta.jdbc_type.as_deref()),
            meta.and_then(|meta| meta.java_type.as_deref()),
            value,
            false,
        ));
    }
}

/// Renders a MyBatis-Plus wrapper chain into the model (the "Wrappers" source).
///
/// `columns` is the entity's field→column projection and `derived` says it came
/// from MyBatis-Plus defaults rather than `@TableField` (an otherwise `exact`
/// render is then `partial`). `disabled` holds the condition ids the reader
/// switched off, so the page's checkboxes and the SQL always agree.
///
/// The chain's parameter sources name the rows (`username`: the page prefixes
/// the `#` itself, like it does for a mapper's `#{}`), but their values are
/// runtime expressions this build cannot evaluate: the boxes start empty and
/// typing a value re-binds it into the `?`, exactly like a mapper render. A
/// fuzzy operator also hands the row its wildcard side, so a `likeLeft` value
/// renders as `'%v'` instead of `'v'`.
pub fn wrapper_model(
    text: &str,
    columns: &wrapper::EntityColumns,
    derived: bool,
    dialect_name: &str,
    disabled: &std::collections::BTreeSet<String>,
) -> WorkbenchModel {
    let dialect = dialect_by_setting(dialect_name);
    let render = sources::wrapper_render_detailed_with(text, columns, derived, dialect, disabled);
    let out = &render.output;

    let mut model = WorkbenchModel::new("", Vec::new(), dialect_name);
    model.kind = KIND_WRAPPER.to_string();
    model.raw = text.to_string();
    model.confidence = confidence_str(out.confidence).to_string();
    model.table = render.chain.table.clone().unwrap_or_default();
    // The explanation keys (a runtime condition rendered as if it held) are
    // notes, not reasons: this render produced its SQL, so the page shows them
    // under its note heading and leaves the "could not render" heading alone.
    //
    // A runtime value is a `?` waiting for the reader, not a failed
    // restoration either: the reference lists the row in its parameter column
    // and says nothing about it in the reason banner, so its key is dropped
    // here (the confidence stays `partial` — the SQL really is not final).
    // It is not an explanation key, so it never reaches `notes`.`
    let (notes, reasons) = diagnostic_lines(out);
    model.notes = notes.join("\n");
    model.reason = reasons
        .into_iter()
        .filter(|line| !line.starts_with("[wrapper.param_value]"))
        .collect::<Vec<String>>()
        .join("\n");
    model.conditions = wrapper_conditions(&render.chain, dialect, disabled);
    if out.confidence == Confidence::Unresolved {
        // `unresolved` never carries SQL, and no placeholder exists to name.
        model.sql.clear();
        model.params.clear();
        model.parameters.clear();
    } else {
        model.sql = out.sql.trim_end().to_string();
        model.params = vec![String::new(); render.params.len()];
        model.parameters = render
            .params
            .iter()
            .enumerate()
            .map(|(index, source)| ParamView {
                // `name` is the `#{}` property itself: the page draws `#name`,
                // so a `#` here would show up doubled (`##username`).
                name: source.clone(),
                // A wrapper value is a runtime expression: the type is unknown
                // until the reader types something, so no hint is shown.
                kind: "unknown".to_string(),
                kind_source: "none".to_string(),
                placeholder: String::new(),
                value: String::new(),
                warning: String::new(),
                injected: false,
                // The wildcard side this `?` needs, when the operator is fuzzy.
                // The hint list is parallel to `params` but may be shorter (a
                // build that does not analyse `likeLeft` yet), so a missing
                // entry is "not a fuzzy value", never a panic.
                like_position: render
                    .param_hints
                    .get(index)
                    .copied()
                    .flatten()
                    .map(|side| side.as_str().to_string())
                    .unwrap_or_default(),
            })
            .collect();
    }
    model
}

/// The dialect the settings named, accepting any case of a known name (a value
/// written by hand may differ); an unknown name falls back to MySQL, the same
/// rule [`configured_dialect`] applies.
fn dialect_by_setting(name: &str) -> &'static dialect::Dialect {
    dialect::by_name(name)
        .or_else(|| {
            dialect::all()
                .iter()
                .find(|known| known.name.eq_ignore_ascii_case(name))
        })
        .or_else(|| dialect::by_name(FALLBACK_DIALECT))
        .expect("the fallback dialect exists")
}

/// The boolean-prefix annotation of one wrapper row: the three-way flag
/// (`always_true` / `always_false` / `default_true`) and the prefix argument
/// verbatim, which the page puts in the tooltip.
type WrapperFlag = (String, String);

/// The wrapper tree's boolean prefixes, keyed by the same ids
/// [`wrapper::condition_labels`] hands out (`c0`, `c0.1`, …).
///
/// The walk mirrors `wrapper::labels_with`: every node takes its position in its
/// parent's list, and a group's children are prefixed with the group's id plus a
/// dot. `condition_labels` also skips a row whose label renders empty; that skip
/// cannot be repeated here (the label is rendered by a private function), so an
/// id the labels never produced simply goes unused.
fn wrapper_flags(chain: &wrapper::WrapperChain) -> std::collections::BTreeMap<String, WrapperFlag> {
    let mut out = std::collections::BTreeMap::new();
    collect_wrapper_flags(&chain.conditions, CONDITION_ID_PREFIX, &mut out);
    out
}

/// The prefix every wrapper condition id starts with — `wrapper.rs` keeps the
/// same constant for the ids it hands out (`CONDITION_ID_PREFIX`).
const CONDITION_ID_PREFIX: &str = "c";

fn collect_wrapper_flags(
    nodes: &[wrapper::CondNode],
    prefix: &str,
    out: &mut std::collections::BTreeMap<String, WrapperFlag>,
) {
    for (index, node) in nodes.iter().enumerate() {
        let id = format!("{prefix}{index}");
        match node {
            wrapper::CondNode::Leaf(leaf) => {
                // A leaf's prefix is what the page marks: `always_true` /
                // `always_false` are fixed, `default_true` is the runtime
                // expression MP defaults to true (the reference's
                // `WrapperFlagOutcome`). An `always_false` row is the one the
                // reference keeps but starts unchecked; the renderer leaves it
                // out of the SQL (`wrapper::default_off_ids`).
                //
                // B-57: a leaf with no prefix is recorded too, with both fields
                // empty — that is the reference's `fixed` condition, and the
                // caller tells it apart from "a prefix that happens to be
                // blank" by the empty `flag` (a real prefix always yields a
                // kind).
                let kind = match leaf.flag {
                    Some(crate::analyze::flag::FlagKind::AlwaysTrue) => "always_true",
                    Some(crate::analyze::flag::FlagKind::AlwaysFalse) => "always_false",
                    Some(crate::analyze::flag::FlagKind::Runtime) => "default_true",
                    None => {
                        out.insert(id, (String::new(), String::new()));
                        continue;
                    }
                };
                let source = leaf.flag_source.clone().unwrap_or_default();
                out.insert(id, (kind.to_string(), source));
            }
            wrapper::CondNode::Group { inner, .. } => {
                collect_wrapper_flags(inner, &format!("{id}."), out);
            }
        }
    }
}

/// The wrapper chain's condition rows, each `enabled` unless the reader turned
/// it off. Ids are tree paths (`c0`, `c0.1`), so a switch survives a re-render.
///
/// A `false`-prefixed condition is listed but starts disabled: the reference
/// keeps the row and starts it unchecked (`flagSource != "false"`), and the
/// renderer excludes it from the SQL for the same reason. Switching the row on
/// therefore cannot add it back — the box mirrors what the statement contains.
fn wrapper_conditions(
    chain: &wrapper::WrapperChain,
    dialect: &dialect::Dialect,
    disabled: &std::collections::BTreeSet<String>,
) -> Vec<ConditionView> {
    let flags = wrapper_flags(chain);
    let default_off = wrapper::default_off_ids(chain);
    wrapper::condition_labels(&chain.conditions, dialect)
        .into_iter()
        .map(|(id, label)| {
            let enabled = !disabled.contains(&id) && !default_off.contains(&id);
            // B-57: the reference's `fixed = flagSource == null`. A leaf the
            // walk recorded with no kind is a leaf written in its plain shape,
            // so it always takes part; a group row (never recorded) and a
            // leaf with a prefix are switchable.
            let fixed = flags.get(&id).is_some_and(|(flag, _)| flag.is_empty());
            let (flag, flag_source) = flags.get(&id).cloned().unwrap_or_default();
            ConditionView {
                id,
                label,
                enabled,
                kind: KIND_WRAPPER.to_string(),
                group: String::new(),
                flag,
                flag_source,
                fixed,
            }
        })
        .collect()
}

/// The name the pane shows for a `#{}` placeholder.
///
/// A `<foreach>` rewrites its item to `__frch_<item>_<n>` before the values are
/// collected, and that key is a per-iteration artefact, not what the statement
/// wrote. The prefix and the numeric suffix are dropped, so the reader sees the
/// `<item>` name; the rows stay one per iteration, each with its own value.
fn readable_parameter_name(name: &str) -> String {
    let Some(rest) = name.strip_prefix("__frch_") else {
        return name.to_string();
    };
    match rest.rfind('_') {
        Some(index) => rest[..index].to_string(),
        None => rest.to_string(),
    }
}

/// One parameter of the pane: its class, the placeholder text and any hint.
fn param_view(
    name: &str,
    jdbc_type: Option<&str>,
    java_type: Option<&str>,
    value: &Value,
    injected: bool,
) -> ParamView {
    let classified = param::refine_with_value(param::classify(name, jdbc_type, java_type), value);
    let text = if value.is_null() {
        String::new()
    } else {
        param_text(value)
    };
    let placeholder = param::placeholder_key(classified.kind);
    ParamView {
        name: name.to_string(),
        kind: classified.kind.as_str().to_string(),
        kind_source: classified.source.as_str().to_string(),
        placeholder: if placeholder.is_empty() {
            String::new()
        } else {
            t(placeholder)
        },
        warning: param::warning_key(classified.kind, &text)
            .map(t)
            .unwrap_or_default(),
        value: text,
        injected,
        // A mapper `#{}` carries no wildcard hint: only a wrapper's fuzzy
        // operator says the value still needs its `%` (`wrapper_model` fills
        // this in from the render's `param_hints`).
        like_position: String::new(),
    }
}

/// The interceptor simulation the settings page asks for (C14).
///
/// Every switch starts off (see `settings::DEFINITIONS`): the reference decides
/// "does this entity use logic delete / a tenant column" from the entity, and
/// this build has no entity at preview time, so guessing would rewrite SQL for
/// projects that do not use the interceptor at all.
fn intercept_config() -> InterceptConfig {
    let logic_delete =
        settings::bool_setting("preview.injectLogicDelete").then(|| intercept::ColumnValue {
            column: settings::string_setting("preview.logicDeleteColumn"),
            value: settings::string_setting("preview.logicDeleteValue"),
        });
    let tenant =
        settings::bool_setting("preview.injectTenantLine").then(|| intercept::ColumnValue {
            column: settings::string_setting("preview.tenantColumnName"),
            value: settings::string_setting("preview.tenantColumnDefault"),
        });
    let pagination = settings::bool_setting("preview.paginationSim").then(|| intercept::Page {
        current: settings::integer_setting("preview.paginationCurrent"),
        size: settings::integer_setting("preview.paginationSize"),
    });
    InterceptConfig {
        logic_delete,
        tenant,
        pagination,
        // `table.prefix` is the single source of truth (the old
        // `preview.tablePrefix` duplicate was removed in P13); the helper
        // already maps an empty prefix to "off".
        table_prefix: settings::table_prefix(),
        // The other three rows of the Table Mapping page. A blank value is
        // "off"; `removePrefix` / `removeSuffix` are `;`-separated lists the
        // interceptor reads, so they are passed through as stored (trimmed).
        table_suffix: table_rule("table.suffix"),
        remove_prefix: table_rule("table.removePrefix"),
        remove_suffix: table_rule("table.removeSuffix"),
        // C-63: nothing probes the Hibernate major or the Oracle version, so
        // the Oracle pagination shape is unprobed — the render keeps the `FETCH`
        // tail and hints rather than guessing a `ROWNUM` wrapper.
        oracle_shape: crate::core::dialect::oracle_limit::OracleLimitShape::UNKNOWN,
    }
}

/// One `table.*` mapping row: the stored text, or `None` when it is blank.
fn table_rule(key: &str) -> Option<String> {
    Some(settings::string_setting(key))
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty())
}

/// Applies the switched-on interceptors to an already-rendered mapper
/// statement and returns the reason lines the page shows for them.
///
/// The simulation only runs on a mapper render: an inline statement is what the
/// user is asking about verbatim, and the reference applies its interceptors on
/// the entity path only.
fn apply_intercepts(model: &mut WorkbenchModel, dialect_name: &str) -> Vec<String> {
    if model.kind != KIND_XML || !model.has_sql() {
        return Vec::new();
    }
    let config = intercept_config();
    if config.is_empty() {
        return Vec::new();
    }
    let outcome = intercept::apply(&model.sql, dialect::by_name(dialect_name), &config);
    if outcome.notes.is_empty() && outcome.sql == model.sql {
        return Vec::new();
    }
    model.sql = outcome.sql;
    for injected in &outcome.params {
        let value = Value::String(injected.value.clone());
        model.params.push(injected.value.clone());
        model
            .parameters
            .push(param_view(&injected.name, None, None, &value, true));
    }
    if outcome.partial && model.confidence == "exact" {
        // Product rule: a table name placed by a text heuristic is not `exact`.
        model.confidence = "partial".to_string();
    }
    outcome
        .notes
        .iter()
        .map(|note| {
            let text = t(note.message_key);
            let text = if note.detail.is_empty() {
                text
            } else {
                text.replace("{0}", &note.detail)
            };
            format!("[{}] {}", note.message_key, text)
        })
        .collect()
}

/// The statement ids a picker may offer (lane L45).
///
/// [`MapperSet::statement_ids`] lists each namespaced statement twice — bare
/// `findById` then qualified `ns.findById` — and the preview has always shown
/// the bare form. Keep that form (the id the model's `source` carries) and drop
/// the qualified twin, so the picker never offers the same statement twice.
pub(crate) fn statement_ids(set: &MapperSet) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for id in set.statement_ids() {
        // A qualified twin directly follows its bare id: `ns.` + an id already
        // kept. Same statement, one entry.
        let twin = out.last().is_some_and(|kept: &String| {
            id.len() > kept.len() + 1
                && id.ends_with(kept.as_str())
                && id.as_bytes()[id.len() - kept.len() - 1] == b'.'
        });
        if !twin && !out.contains(&id) {
            out.push(id);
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

fn confidence_label(confidence: &str) -> String {
    match confidence {
        "exact" => t("view.workbench.confidence.exact"),
        "partial" => t("view.workbench.confidence.partial"),
        "unresolved" => t("view.workbench.confidence.unresolved"),
        "" => String::new(),
        _ => t("view.workbench.confidence.unknown"),
    }
}

/// A parameter value as the page shows it: strings bare, everything else as
/// JSON.
fn param_text(value: &Value) -> String {
    match value {
        Value::String(text) => text.clone(),
        other => other.to_string(),
    }
}

/// A render's diagnostics, split into the two claims they make: `(notes,
/// reasons)`.
///
/// The first list explains a render that *did* happen — the keys
/// [`sources::is_explanation`] names — and the second is what could not be
/// rendered. A key with no note of its own is still a reason (the renderer
/// reported it and said nothing more), so nothing is silently dropped: the
/// split moves lines between the two lists, it never removes one.
///
/// Both lists are `[key] detail` lines, the text after the key following the
/// IDE language (`i18n::reason_body`).
pub(crate) fn diagnostic_lines(out: &RenderOutput) -> (Vec<String>, Vec<String>) {
    // One line per distinct `(message_key, detail)`: a render can attach the
    // same diagnostic once per condition, and three identical rows tell the
    // reader nothing the first one did not (the reference de-duplicates too).
    let mut seen: std::collections::BTreeSet<(&str, &str)> = std::collections::BTreeSet::new();
    let mut notes: Vec<String> = Vec::new();
    let mut reasons: Vec<String> = Vec::with_capacity(out.notes.len());
    for note in &out.notes {
        if !seen.insert((note.message_key.as_str(), note.detail.as_str())) {
            continue;
        }
        let line = format!(
            "[{}] {}",
            note.message_key,
            crate::i18n::reason_body(&note.message_key, &note.detail)
        );
        if sources::is_explanation(&note.message_key) {
            notes.push(line);
        } else {
            reasons.push(line);
        }
    }
    for key in &out.message_keys {
        if !out.notes.iter().any(|note| &note.message_key == key) {
            let line = format!("[{key}]");
            if sources::is_explanation(key) {
                notes.push(line);
            } else {
                reasons.push(line);
            }
        }
    }
    (notes, reasons)
}

/// The meta line's advice: counts only, because the individual rules return
/// message keys this build has no text for. Details come from the
/// `perf-advice` command.
fn advice_text(sql: &str, dialect_name: &str) -> String {
    if sql.trim().is_empty() {
        return String::new();
    }
    let findings = perf::analyze(sql, dialect_name);
    if findings.is_empty() {
        return t("view.workbench.advice.none");
    }
    let errors = findings
        .iter()
        .filter(|finding| finding.severity == Severity::Error)
        .count();
    let warns = findings
        .iter()
        .filter(|finding| finding.severity == Severity::Warn)
        .count();
    t("view.workbench.advice")
        .replace("{0}", &findings.len().to_string())
        .replace("{1}", &errors.to_string())
        .replace("{2}", &warns.to_string())
}

// ---------------------------------------------------------------------------
// Model store
// ---------------------------------------------------------------------------

/// Which message the degradation strip's Copy button offers (B-56).
///
/// The wire name travels in the push as `model.copyKind` (`none` / `error` /
/// `diagnostics`), so the page labels and shows the button from the same tier
/// the host copies from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CopyKind {
    /// Nothing to copy; the button hides.
    None,
    /// The render's reasons (the reference's 复制错误信息).
    Error,
    /// The performance advice line, when it carries real findings (the
    /// reference's 复制诊断信息).
    Diagnostics,
}

impl CopyKind {
    /// The wire name (`tabs.preview.model.copyKind`).
    pub fn as_str(self) -> &'static str {
        match self {
            Self::None => "none",
            Self::Error => "error",
            Self::Diagnostics => "diagnostics",
        }
    }

    /// Parses a wire name; anything unknown is `None`, so a page from another
    /// build never shows a button that copies nothing.
    pub fn parse(text: &str) -> Self {
        match text {
            "error" => Self::Error,
            "diagnostics" => Self::Diagnostics,
            _ => Self::None,
        }
    }
}

/// The four display modes the preview paints (the reference's Format /
/// keyword-wrap / vertical buttons and the raw text).
///
/// Pure presentation: the page shapes the text it paints; the model's SQL,
/// the Copy / Export paths and the input box are never rewritten.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum DisplayMode {
    /// The executable SQL, verbatim.
    #[default]
    Normal,
    /// The dialect formatter's output (`tabs.formatted`).
    Formatted,
    /// A line break before each top-level keyword.
    KeywordWrap,
    /// One top-level comma-separated item per line.
    Vertical,
}

impl DisplayMode {
    /// The wire name (`tabs.preview.display.mode`).
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Normal => "normal",
            Self::Formatted => "formatted",
            Self::KeywordWrap => "keyword_wrap",
            Self::Vertical => "vertical",
        }
    }

    /// Parses a wire name; anything unknown is `normal`, never an error (a
    /// page from another build must not leave the preview unpaintable).
    pub fn parse(text: &str) -> Self {
        match text {
            "formatted" => Self::Formatted,
            "keyword_wrap" => Self::KeywordWrap,
            "vertical" => Self::Vertical,
            _ => Self::Normal,
        }
    }
}

/// The preview's display state: the mode plus the compact (single-line)
/// switch. Page state that rides every push, so a remount restores what the
/// reader chose. Host memory only — no setting key.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct DisplayPrefs {
    pub mode: DisplayMode,
    /// Collapse whitespace runs to one space (the reference's 压缩).
    pub compact: bool,
}

/// What the preview tab keeps between state pushes.
#[derive(Default)]
struct PreviewStore {
    model: WorkbenchModel,
    /// Last status line (the panel keeps it across unrelated pushes).
    status: String,
    /// Set by an op that rewrote the input box (render / format / load-file /
    /// clear); one-shot, so a later unrelated push leaves what the user typed
    /// alone.
    replace_input: bool,
    /// Set by `open-workbench` and by the log panel's "open line": the page has
    /// to open and select the preview tab. Cleared once the page reports the
    /// tab it shows, because by then it has applied the selection.
    select_pending: bool,
    /// Set together with `replace_input` by a command that handed a statement
    /// over (lane L34). Consumed by [`format_handoff_sql`] when the page
    /// reports its tab, so only handed-over SQL — never what the user typed —
    /// goes through `render.formatOnPreview`.
    handoff: bool,
    /// The mapper document the current render came from (lane L45), kept so the
    /// page can switch statements by id without shipping the file back. `None`
    /// for inline SQL and log rows, which have nothing to switch.
    mapper_xml: Option<String>,
    /// The wrapper render's context (chain text + field→column projection).
    /// `None` unless the current model came from a wrapper chain; the condition
    /// switches and the parameter rows re-render through it.
    wrapper: Option<WrapperContext>,
    /// The display state (lane L45, four modes + compact): the page paints the
    /// shaped text, the host only remembers the choice so a remount (or the
    /// standalone page reloading) restores it. The SQL itself is never touched.
    display: DisplayPrefs,
    /// The condition switches the reader set (C07): condition id → truth. Empty
    /// means "the statement's defaults" (see `core::xml::render::
    /// collect_conditions`). Replaced on every render with the effective set,
    /// so a refresh or a statement switch keeps the reader's choices while a
    /// newly typed document starts from its own defaults.
    conditions: BTreeMap<String, bool>,
    /// The SQL as the render produced it, before any parameter value was
    /// written in. Parameter edits re-bind from this copy, because the model's
    /// `sql` no longer holds the `?` placeholders after the first one — the
    /// reference re-renders the statement instead, which the host cannot do
    /// without the whole render context.
    sql_base: String,
    /// The SQL the *previous* render showed (B-61). 「与上次对比」 compares it
    /// with the current statement: the reference caches the shown SQL after
    /// every render (`previousSql`) and diffs that against what is on screen
    /// now. Empty until a second render happened — the first diff then falls
    /// back to the source text, which is what this build always did.
    ///
    /// A parameter edit is not a render: it re-binds values into the same
    /// statement, so it must not push the un-bound SQL into this slot (the
    /// diff would then show every `?` turning into a literal as "the last
    /// render").
    previous_sql: String,
    /// The columns a batch INSERT writes (B-44), in the statement's order. Empty
    /// for every other statement, and then the page draws no column checkboxes:
    /// the shape is recognised from the rendered SQL, never guessed.
    batch_columns: Vec<String>,
    /// How many value tuples the batch INSERT carries.
    batch_row_count: usize,
    /// The columns the reader left ticked. Empty means "all of them"; the page
    /// still draws the whole list, so an unticked column can be ticked back.
    batch_kept: Vec<String>,
    /// The batch INSERT as it was rendered (or as the last parameter edit left
    /// it), before any column was unticked. Every column selection is rebuilt
    /// from this text, so ticking a column back restores it.
    batch_original: String,
    /// The share text the dialog asked for (B-45). It rides every push until
    /// the model is replaced, so Copy and Save keep working on the format the
    /// dialog shows; `None` before any share was asked for.
    share_preview: Option<SharePreview>,
    /// The EXPLAIN plan view (B-62): the tree when the host branch produced one,
    /// the unavailable key otherwise. `None` until 执行计划 was pressed.
    plan: Option<PlanView>,
    /// The rollback plan the dialog shows (B-60). `None` until it was asked for.
    rollback: Option<RollbackView>,
}

/// One generated share text (B-45): the format that produced it, whether the
/// diagnostics are in it, and the text itself.
#[derive(Debug, Clone, Default)]
struct SharePreview {
    format: String,
    diagnostics: bool,
    text: String,
}

static PREVIEW: OnceLock<Mutex<PreviewStore>> = OnceLock::new();

fn preview_store() -> MutexGuard<'static, PreviewStore> {
    let mutex = PREVIEW.get_or_init(|| Mutex::new(PreviewStore::default()));
    mutex
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// Replaces what the preview tab shows (called by the lanes that render).
///
/// The statement stash is cleared too: a model set by hand carries no document
/// for the picker to switch within. Callers that do hold the mapper text call
/// [`set_mapper_source`] right after, which is the only way the stash is set.
pub fn set_model(model: WorkbenchModel) {
    let base = model.sql.clone();
    set_model_with_base(model, &base);
}

/// Replaces the model and the SQL its parameter edits rebind from.
///
/// A log row is the one caller that needs the two apart: the model's `sql` is
/// the restored statement the reader sees (parameters already written in),
/// while `sql_base` keeps the `?` form so editing a parameter can still find
/// its placeholder. Every other caller passes the model's own SQL and gets the
/// behaviour of [`set_model`].
pub fn set_model_with_base(model: WorkbenchModel, base: &str) {
    // B-55: the list the strip counts is derived here, at the one boundary
    // every model crosses, so no builder has to remember to fill it and none
    // can let it disagree with `reason`.
    let mut model = model;
    model.warnings = model.warning_lines();
    let mut store = preview_store();
    // B-61: the statement that was on screen becomes "the last render" when a
    // different statement replaces it. The same SQL stored again (a refresh,
    // a condition toggle that changed nothing) keeps the slot, so the diff
    // still names the render before this one.
    if store.model.sql != model.sql {
        store.previous_sql = store.model.sql.clone();
    }
    store.sql_base = base.to_string();
    store.model = model;
    store.mapper_xml = None;
    // B-44: a batch INSERT's column list belongs to the statement that produced
    // it, and every column starts out ticked.
    store.batch_columns.clear();
    store.batch_row_count = 0;
    store.batch_kept.clear();
    store.batch_original = store.model.sql.clone();
    if let Some(view) = batch_insert_view(&store.model.sql) {
        store.batch_columns = view.columns;
        store.batch_row_count = view.rows;
    }
    // A hand-set model carries no wrapper projection either; the caller that
    // rendered one calls `set_wrapper_context` right after.
    store.wrapper = None;
    // C07: the switches belong to the document that produced them.
    store.conditions.clear();
    // B-45: a share text describes the render it was built from, so a new render
    // drops it. B-60 / B-62: so do the plan tree and the rollback plan.
    store.share_preview = None;
    store.plan = None;
    store.rollback = None;
}

/// Builds the preview model for one parsed log row.
///
/// The log's `sql` is the executable form (parameters restored where the
/// parser could), `raw_sql` keeps the placeholders and `params` holds the
/// rendered literals in placeholder order. The preview shows the executable
/// form, keeps the raw form as the rebind base, and turns each literal back
/// into the value a parameter box edits — feeding the rendered literal
/// (`'admin'`) straight into `rebind_params` would quote it a second time.
///
/// Returns the model and the base `sql_base` must hold. The caller stores both
/// through [`set_model_with_base`].
///
/// `source` is the row's logger-derived provenance, when the row stated one
/// (`views::log_panel::source_ref`): the meta row's 出处 cell shows
/// `类名#方法` and nothing more — the log entry carries no file and no line, so
/// neither is invented here.
pub fn log_model(
    entry: &crate::core::log::LogEntry,
    source: Option<&crate::core::log::SourceRef>,
) -> (WorkbenchModel, String) {
    log_model_with_dialect(entry, source, None)
}

/// [`log_model`] with the row's own URL-inferred dialect, when the captured
/// event named one (T-SqlLogDbTypeBadge).
///
/// The list header and the preview must agree: a row whose agent URL said
/// `jdbc:postgresql:` shows `[PostgreSQL]` in the list and opens the dialog as
/// `PostgreSQL`, not as whatever `dialect.default` happens to be. An empty or
/// unknown override falls back to the configured dialect, the same rule the
/// list formatter applies.
/// The parsed frames the preview's stack card lists, in the same order and
/// indexing the log panel's `stack_frames` / `jump-frame` use — the page posts
/// the index it was given, so the two parses can never drift apart.
fn stack_frames_payload(digest: Option<&str>) -> Vec<Value> {
    let Some(digest) = digest.map(str::trim).filter(|text| !text.is_empty()) else {
        return Vec::new();
    };
    crate::views::log_panel::stack_frames(digest)
        .into_iter()
        .map(|frame| {
            let text = if frame.line > 0 {
                format!("{}:{}", frame.class_method, frame.line)
            } else {
                frame.class_method.clone()
            };
            json!({
                "text": text,
                "agent": frame.class_name.starts_with("cn.song.mybatisplus.sqlvis."),
            })
        })
        .collect()
}

/// The inline excerpt of a call-stack snapshot for the preview meta row —
/// the reference's `buildStackDigestInlineLine` (`SqlPreviewPanelText.kt`):
/// skip leading known-internal frames (agent / driver / framework), then cut
/// to 120 characters with `…`.
///
/// Returns an empty string when the row carried no snapshot (an editor render,
/// a console row, an older agent) — the page hides the segment then.
fn stack_inline(digest: Option<&str>) -> String {
    const MAX_CHARS: usize = 120;
    let Some(digest) = digest.map(str::trim).filter(|text| !text.is_empty()) else {
        return String::new();
    };
    let segments: Vec<&str> = digest.split("<-").collect();
    let mut start = 0;
    for (index, segment) in segments.iter().enumerate() {
        let Some(frame) = crate::views::log_panel::stack_frames(segment)
            .into_iter()
            .next()
        else {
            continue;
        };
        if !is_known_internal_frame(&frame.class_name) {
            start = index;
            break;
        }
    }
    truncate_digest(&segments[start..].join("<-"), MAX_CHARS)
}

/// Cut `text` to `max` characters and append `…` when it was longer.
fn truncate_digest(text: &str, max: usize) -> String {
    if text.chars().count() <= max {
        return text.to_string();
    }
    let cut: String = text.chars().take(max).collect();
    format!("{cut}…")
}

/// The reference's `StackDigestFrames.isKnownInternal`: the packages that are
/// always on the top of a SQL call stack (agent, JDBC driver, connection pool,
/// MyBatis / Spring data layer). Only used to frame the inline excerpt.
fn is_known_internal_frame(class_name: &str) -> bool {
    const PREFIXES: &[&str] = &[
        "cn.song.mybatisplus.sqlvis.",
        "java.",
        "javax.",
        "jdk.",
        "sun.",
        "com.sun.",
        "com.zaxxer.hikari.pool.",
        "org.apache.ibatis.executor.",
        "org.apache.ibatis.session.",
        "org.apache.ibatis.plugin.",
        "org.apache.ibatis.logging.",
        "org.apache.ibatis.binding.",
        "org.apache.ibatis.reflection.",
        "org.apache.ibatis.type.",
        "org.apache.ibatis.datasource.",
        "org.apache.ibatis.transaction.",
        "org.apache.coyote.",
        "org.apache.tomcat.",
        "com.mysql.",
        "org.mariadb.",
        "org.postgresql.",
        "org.h2.",
        "org.hsqldb.",
        "org.sqlite.",
        "com.microsoft.sqlserver.",
        "oracle.jdbc.",
        "dm.jdbc.",
        "com.gbasedbt.",
        "com.kingbase8.",
        "com.alibaba.druid.",
        "com.mchange.",
        "com.huawei.",
        "org.opengauss.",
        "cn.com.vastbase.",
        "com.highgo.",
        "com.oceanbase.",
        "com.goldendb.",
        "org.apache.commons.dbcp2.",
        "org.hibernate.",
        "com.baomidou.",
        "org.springframework.transaction.",
        "org.springframework.jdbc.",
    ];
    const CLASSES: &[&str] = &[
        "org.apache.catalina.core.ApplicationFilterChain",
        "org.springframework.web.servlet.DispatcherServlet",
        "org.springframework.web.servlet.FrameworkServlet",
        "org.springframework.web.filter.OncePerRequestFilter",
        "org.springframework.web.filter.FormContentFilter",
        "org.springframework.web.filter.CharacterEncodingFilter",
        "org.springframework.web.filter.RequestContextFilter",
        "org.springframework.web.filter.DelegatingFilterProxy",
        "org.springframework.security.web.FilterChainProxy",
    ];
    PREFIXES.iter().any(|prefix| class_name.starts_with(prefix))
        || CLASSES
            .iter()
            .any(|known| class_name == *known || class_name.starts_with(&format!("{known}$")))
}

pub fn log_model_with_dialect(
    entry: &crate::core::log::LogEntry,
    source: Option<&crate::core::log::SourceRef>,
    dialect_override: Option<&str>,
) -> (WorkbenchModel, String) {
    let (configured, _) = configured_dialect();
    let dialect_name = dialect_override
        .map(str::trim)
        .filter(|name| !name.is_empty() && dialect::by_name(name).is_some())
        .map(str::to_string)
        .unwrap_or(configured);
    let raw = if entry.raw_sql.trim().is_empty() {
        entry.sql.clone()
    } else {
        entry.raw_sql.clone()
    };
    let mut model = WorkbenchModel::new(&entry.sql, Vec::new(), &dialect_name);
    model.raw = raw.clone();
    model.kind = KIND_SQL.to_string();
    // W43: a log row's identity is its logger, not a path.
    model.origin = ORIGIN_LOG.to_string();
    model.location = source.map(log_location).unwrap_or_default();
    // T-对齐原版（2026-12-24）：预览面板的调用栈信息——原版 `SqlPreviewPanel`
    // 的 meta 行内联摘要 + 悬停弹层。数据来自行自己的 `sd` / `th` / 行号。
    model.stack_digest = entry
        .stack_digest
        .clone()
        .filter(|digest| !digest.trim().is_empty());
    model.thread_name = entry
        .thread
        .clone()
        .filter(|thread| !thread.trim().is_empty());
    model.log_line = Some(entry.line_no);
    model.confidence = match entry.confidence {
        crate::core::log::Confidence::Exact => "exact",
        crate::core::log::Confidence::Partial => "partial",
        crate::core::log::Confidence::Unresolved => "unresolved",
    }
    .to_string();
    model.params = entry
        .params
        .iter()
        .map(|value| literal_value(value))
        .collect();
    model.parameters = model
        .params
        .iter()
        .enumerate()
        .map(|(index, value)| {
            param_view(
                &format!("param{}", index + 1),
                None,
                None,
                &Value::String(value.clone()),
                false,
            )
        })
        .collect();
    (model, raw)
}

/// The dialect a model is displayed and formatted with.
///
/// A SQL-log row carries the dialect inferred from its captured JDBC URL
/// (`log_model_with_dialect`, T-SqlLogDbTypeBadge); that is the same fact the
/// row header badge states, so it wins over the settings page. Every other
/// model follows the configured dialect (the settings page stays the single
/// source for renders, and a settings change lands on the next push).
fn effective_dialect(model: &WorkbenchModel, configured: &str) -> String {
    if model.origin == ORIGIN_LOG {
        let dialect = model.dialect.trim();
        if !dialect.is_empty() && dialect::by_name(dialect).is_some() {
            return dialect.to_string();
        }
    }
    configured.to_string()
}

/// `类名#方法` — the log row's provenance as the meta row shows it.
///
/// The short class name is the one the reference's log list prints
/// (`basename:line` there, because its rows carry `sourceFile` / `sourceLine`).
/// This build's rows carry only the logger, so the identity stops at the
/// method: a missing half is dropped rather than printed as `Foo#` or `#bar`,
/// and a row that stated no logger yields nothing at all.
fn log_location(source: &crate::core::log::SourceRef) -> String {
    match (source.class_simple.is_empty(), source.method.is_empty()) {
        (false, false) => format!("{}#{}", source.class_simple, source.method),
        (false, true) => source.class_simple.clone(),
        (true, false) => source.method.clone(),
        (true, true) => String::new(),
    }
}

/// Turns one rendered SQL literal back into the value a parameter box edits.
///
/// `LogEntry::params` holds SQL literals (`'admin'`, `1`, `NULL`,
/// `DATE '2026-12-03'`), not the raw values the original plugin keeps. The
/// parameter column and [`rebind_params`] both expect the raw value, so the
/// quotes and the SQL type prefix are removed here; a value with no quotes is
/// already raw.
fn literal_value(text: &str) -> String {
    let trimmed = text.trim();
    if trimmed.eq_ignore_ascii_case("NULL") {
        return String::new();
    }
    fn unquote(text: &str) -> Option<String> {
        text.strip_prefix('\'')
            .and_then(|text| text.strip_suffix('\''))
            .map(|inner| inner.replace("''", "'"))
    }
    if let Some(inner) = unquote(trimmed) {
        return inner;
    }
    for prefix in ["DATE ", "TIME ", "TIMESTAMP "] {
        if let Some(rest) = trimmed.strip_prefix(prefix)
            && let Some(inner) = unquote(rest.trim())
        {
            return inner;
        }
    }
    trimmed.to_string()
}

/// Hands a mapper document to the store as well as the model (lane L45).
///
/// The statement picker switches by id, so the host has to keep the document
/// the ids were read from: the page never holds the file, and a state push does
/// not carry it. Inline SQL and log rows clear the stash — they have no
/// statements to switch between.
pub fn set_mapper_source(xml: Option<String>) {
    preview_store().mapper_xml = xml;
}

/// The mapper document the current render came from, if any (lane L45).
pub fn mapper_source() -> Option<String> {
    preview_store().mapper_xml.clone()
}

/// Hands a wrapper render's context to the store (see [`WrapperContext`]).
///
/// Like [`set_mapper_source`], this is set right after [`set_model`] by the
/// caller that produced the render: the model carries what the page draws, the
/// context carries what a re-render needs.
pub fn set_wrapper_context(context: Option<WrapperContext>) {
    preview_store().wrapper = context;
}

/// The wrapper context of the current render, if it came from a wrapper chain.
pub fn wrapper_context() -> Option<WrapperContext> {
    preview_store().wrapper.clone()
}

/// The display state as the page last set it (lane L45): the four modes plus
/// the compact switch.
pub fn display_prefs() -> DisplayPrefs {
    preview_store().display
}

/// The current model.
pub fn model() -> WorkbenchModel {
    preview_store().model.clone()
}

/// The one-shot flags a test has to restore alongside the model.
///
/// `replace_input` and `handoff` are consumed by the next push
/// (`mem::take`), so they are invisible to [`model`] — a test that restores
/// only the model leaves them as its body left them, and the next test's
/// assertion on `replaceInput` then fails. CI found this; a local serial run
/// did not, because the order happened to be friendly.
#[cfg(test)]
pub(crate) fn take_oneshot_flags() -> (bool, bool) {
    let mut store = preview_store();
    (
        std::mem::replace(&mut store.replace_input, false),
        std::mem::replace(&mut store.handoff, false),
    )
}

/// Puts back what [`take_oneshot_flags`] took.
#[cfg(test)]
pub(crate) fn restore_oneshot_flags(flags: (bool, bool)) {
    let mut store = preview_store();
    store.replace_input = flags.0;
    store.handoff = flags.1;
}

/// Empties the preview tab.
pub fn clear() {
    let mut store = preview_store();
    store.model = WorkbenchModel::default();
    store.sql_base.clear();
    // B-61: no render is left, so there is no "last render" to compare with.
    store.previous_sql.clear();
    // Nothing is left to replace or format once the model is gone.
    store.replace_input = false;
    store.handoff = false;
    // No statements to switch between once the render is gone.
    store.mapper_xml = None;
    // Nor a wrapper to re-render.
    store.wrapper = None;
    // C07: and no condition switches either.
    store.conditions.clear();
    // B-45: no render left, so no share text either. B-60 / B-62: no plan either.
    store.share_preview = None;
    store.plan = None;
    store.rollback = None;
    // B-44: no statement, so no column list either.
    store.batch_columns.clear();
    store.batch_row_count = 0;
    store.batch_kept.clear();
    store.batch_original.clear();
}

/// Asks the page to open and select the "SQL 预览" tab on the next push.
pub fn request_tab() {
    preview_store().select_pending = true;
}

/// The page reported the tab it now shows, so a pending request is satisfied.
pub fn note_page_tab() {
    preview_store().select_pending = false;
}

/// Asks the next push to write the model's text into the input box: a command
/// that handed a statement over has to show it there, and no op of the page
/// ran to set the flag.
pub fn request_input_replace() {
    let mut store = preview_store();
    store.replace_input = true;
    // A command handing a statement over is a hand-off, the one case
    // `render.formatOnPreview` applies to (lane L34).
    store.handoff = true;
}

/// Formats the statement a hand-off put in the preview, when
/// `render.formatOnPreview` is on (lane L34).
///
/// The reference setting is "格式化还原 SQL" — restored SQL, i.e. what a
/// command or a log row handed over. It runs when the page reports the tab it
/// switched to, the point where the hand-off has landed, and it is a no-op for
/// what the user typed: a re-render of the input box stays byte-identical.
///
/// Returns `true` when the model was rewritten; the next push then also
/// replaces the input box, so the two panes agree.
pub fn format_handoff_sql() -> bool {
    let pending = std::mem::take(&mut preview_store().handoff);
    if !pending || !settings::get_bool(FORMAT_ON_PREVIEW_SETTING, true) {
        return false;
    }
    let mut store = preview_store();
    // A log row's URL-inferred dialect is part of the row's identity, so it
    // survives the hand-off; other models keep following the settings page.
    let (configured, _) = configured_dialect();
    let dialect_name = effective_dialect(&store.model, &configured);
    let Some(found) = dialect::by_name(&dialect_name) else {
        return false;
    };
    if store.model.sql.trim().is_empty() {
        return false;
    }
    let formatted = format_with_settings(&store.model.sql, found);
    // A log model keeps the placeholder form in `sql_base`; format it too, or
    // the first parameter edit would replace the formatted statement with the
    // raw one. Other models keep the two identical, so this is the same text
    // formatted twice and changes nothing extra.
    let formatted_base = if store.sql_base.trim().is_empty() {
        String::new()
    } else {
        format_with_settings(&store.sql_base, found)
    };
    if formatted == store.model.sql && formatted_base == store.sql_base {
        return false;
    }
    store.model.sql = formatted;
    if !store.sql_base.is_empty() {
        store.sql_base = formatted_base;
    }
    store.model.dialect = dialect_name;
    store.replace_input = true;
    true
}

fn set_status(status: String, replace_input: bool) {
    let mut store = preview_store();
    store.status = status;
    if replace_input {
        store.replace_input = true;
    }
}

// ---------------------------------------------------------------------------
// The payload the log panel carries
// ---------------------------------------------------------------------------

/// The `tabs.preview` object of the log panel's state: the model (with the
/// three tabs), the labels, the read-only dialect block, the status line and
/// whether this push rewrites the input box.
///
/// Taking `replace_input` here makes the flag one-shot: the log panel pushes
/// its state for other reasons too (filter, capture refresh), and those pushes
/// must not overwrite what the user typed.
pub fn preview_tab() -> Value {
    let mut store = preview_store();
    let replace_input = std::mem::take(&mut store.replace_input);
    let current = store.model.clone();
    let status = store.status.clone();
    let display = store.display;
    // B-45: the share dialog's text rides every push while it is set, so the
    // dialog keeps showing what Copy and Save would use. It is cleared when the
    // model is replaced (`set_model_with_base`) or the preview is cleared.
    let share = store.share_preview.clone();
    // B-60 / B-62: the plan tree and the rollback dialog's content ride every
    // push while they are set, like the share text.
    let plan = store.plan.clone();
    let rollback = store.rollback.clone();
    drop(store);

    let (configured_name, configured_is_default) = configured_dialect();
    // A log row's URL-inferred dialect (its header badge) is part of the row's
    // identity and must not be replaced by the settings page's dialect; other
    // models keep following the configured dialect.
    let dialect_name = effective_dialect(&current, &configured_name);
    let is_default = configured_is_default && dialect_name == configured_name;
    // Callers that only have the statement (`commands::open_workbench`) leave
    // `raw` empty; the input pane then starts from the statement itself
    // instead of an empty box.
    let raw = if current.raw.is_empty() && !current.sql.is_empty() {
        &current.sql
    } else {
        &current.raw
    };
    // `render.showConfidence`: with the row off the page draws no badge, so the
    // confidence field and its label travel empty. Only the push is blanked —
    // the model keeps the render's real confidence, and the degradation strip
    // (`degraded`) stays a separate statement about the render.
    let show_confidence = settings::show_confidence();
    let confidence = if show_confidence {
        current.confidence.clone()
    } else {
        String::new()
    };
    // B-41 / B-42: the scheme list and the parameter history, from the
    // in-process copy (the one storage read happened the first time either was
    // used, never on a push).
    let (presets, history) = param_payload();
    // B-44: the batch INSERT's column list (empty for every other statement).
    // `kept` is the effective selection: the store keeps "nothing unticked" as
    // an empty list, and the page should not have to know that.
    let (batch_columns, batch_kept, batch_rows) = {
        let store = preview_store();
        let kept = if store.batch_kept.is_empty() {
            store.batch_columns.clone()
        } else {
            store.batch_kept.clone()
        };
        (store.batch_columns.clone(), kept, store.batch_row_count)
    };
    json!({
        "replaceInput": replace_input,
        "model": {
            "sql": &current.sql,
            "params": &current.params,
            "dialect": &dialect_name,
            "confidence": &confidence,
            "source": &current.source,
            // W43: the meta row's provenance cell. `origin` says whether the
            // render came from a log row or from the reader's own file, and
            // `location` is what a log row's cell prints (`类名#方法`). The
            // page shows the cell only for `log`; `source` (the path or the
            // statement id) stays on the model for the export header, the
            // share dialog and the tooltip.
            "origin": &current.origin,
            "location": &current.location,
            "kind": &current.kind,
            // The table a wrapper render knows it touches; every other source
            // leaves this empty and the page hides the segment instead of
            // guessing one out of the statement text.
            "table": &current.table,
            "reason": &current.reason,
            // B-55: the same reasons as a list, so the strip can say 共 N 条 and
            // keep the whole text in its tooltip. Derived from `reason` when
            // the model was stored, never a second source.
            "warnings": &current.warnings,
            // B-56: which message the strip's Copy offers. The page labels and
            // shows the button from this, and the host copies from the same
            // tier, so the label and the clipboard cannot disagree.
            "copyKind": current.copy_kind(&dialect_name).as_str(),
            // The explanation lines, drawn under their own heading below the
            // SQL: a `partial` wrapper render says how final it is here, so the
            // "why it could not be rendered" strip stays about real failures.
            "notes": &current.notes,
            // The page wears a degradation strip whenever this is true: an
            // `unresolved` render carries no SQL, only reasons (lane L35b).
            "degraded": current.confidence == "unresolved",
            "advice": &current.advice,
            // T-对齐原版（2026-12-24）：调用栈信息随模型下发——内联摘要（取景到
            // 首个非内部帧后截 120 字符）、完整快照（悬停弹层/复制用）、线程名
            // （弹层标题）与行号（点帧跳转回日志面板的 `jump-frame`）。
            "stackDigest": &current.stack_digest,
            "stackInline": stack_inline(current.stack_digest.as_deref()),
            "stackFrames": stack_frames_payload(current.stack_digest.as_deref()),
            "threadName": &current.thread_name,
            "logLine": &current.log_line,
            // Lane L45: the statement picker's data. `statements` is empty for
            // inline SQL and log rows (the page hides the picker), and holds one
            // entry for a mapper with a single statement (the page disables it
            // instead of pretending there is a choice).
            "statements": &current.statements,
            "statement": &current.statement,
            // C06 / C07: one entry per `?` (name, class, placeholder, value)
            // and the statement's condition switches, in document order.
            "parameters": &current.parameters,
            "conditions": &current.conditions,
            "tabs": {
                "sql": &current.sql,
                "formatted": current.formatted_sql(&dialect_name),
                "raw": raw,
                "columns": current.columns_text(),
            },
            // B-44: 批量 INSERT 的列勾选。`columns` 是**渲染时**的整张列名表（不是
            // 被改写后的语句里的），所以取消勾选的列还能再勾回来；空表 = 这条语句
            // 不是可勾选列的批量 INSERT，页面就不画勾选框。
            "batchInsert": {
                "columns": &batch_columns,
                "kept": &batch_kept,
                "rows": batch_rows,
            },
        },
        "dialect": {
            "name": &dialect_name,
            "isDefault": is_default,
            "capabilities": capabilities_text(&dialect_name),
        },
        "labels": labels(&confidence, show_confidence),
        "status": { "text": status },
        // Lane L45: the display state rides every push, so a remount or the
        // standalone page restores it without a settings key. The two legacy
        // booleans stay derived from the mode for an older page.
        "display": {
            "mode": display.mode.as_str(),
            "compact": display.compact,
            "keywordWrap": display.mode == DisplayMode::KeywordWrap,
            "vertical": display.mode == DisplayMode::Vertical,
        },
        // B-41 / B-42: 参数命名方案与参数历史。内存缓存（第一次用时从 storage
        // 读一次），所以这次推送不碰 storage；`methodKey` 是当前渲染的方法键，
        // 页面按它决定「有没有方案绑到这一步」。
        // B-45: 分享对话框的文本（一次性，只有回答了分享请求的那次推送才有）。
        "share": share.map(|share| {
            json!({
                "format": share.format,
                "diagnostics": share.diagnostics,
                "text": share.text,
            })
        }),
        // B-62: 执行计划（树 / 不可用原因 + 下一步）。B-60: 回滚计划弹框的内容。
        "plan": plan,
        "rollback": rollback,
        "presets": {
            "items": presets,
            "methodKey": preset_method_key(&current),
            "history": history,
            "max": PRESET_MAX,
        },
    })
}

/// The `selectTab` value for the next push, while the page still has to open
/// the preview tab (`None` once it reported its tab).
pub fn select_tab() -> Option<&'static str> {
    preview_store().select_pending.then_some("preview")
}

// ---------------------------------------------------------------------------
// Where the preview is pushed
// ---------------------------------------------------------------------------

/// How the preview workbench is carried.
///
/// The workbench is one implementation (`web/preview.js`) with two mount
/// points, so the host has to name the live one before it pushes: the plugin's
/// modal dialog (`sqlv-preview`, API 1.18) or the fifth tab of the log panel
/// (`sqlv-logs`, part of that page's `state` push).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PreviewTarget {
    /// The modal dialog `[[contributes.dialogs]]` declares; the commands and
    /// the log list's hand-off open it with `views::reveal("sqlv-preview")`.
    Dialog,
    /// The fifth tab of the log panel: the preview is part of that page's state.
    Tab,
}

impl PreviewTarget {
    /// The view a preview message is addressed to.
    ///
    /// The tab target is the log panel, because the tab *is* part of that page:
    /// the panel carries `tabs.preview` in the same `state` push as everything
    /// else, so one channel serves both halves of the view. The dialog is a view
    /// of its own, so it only sees what is posted to its id.
    pub fn view_id(self) -> &'static str {
        match self {
            Self::Dialog => DIALOG_VIEW_ID,
            Self::Tab => crate::views::log_panel::VIEW_ID,
        }
    }
}

/// Which mount point carries the preview right now.
///
/// This is the one place that answers it (lane L42). Callers must not hard-code
/// a view id: they ask this function, or [`PreviewTarget::view_id`] on its
/// answer.
///
/// Lane L48 reads `preview.presentation`: `tab` keeps the pre-dialog shell, and
/// anything else — the declared default `dialog`, an unset key, a value written
/// by an older build — means the dialog. So a user who never touched the
/// setting gets the IntelliJ edition's modal window.
pub fn preview_target() -> PreviewTarget {
    match settings::get_string(PRESENTATION_SETTING, "dialog").as_str() {
        "tab" => PreviewTarget::Tab,
        _ => PreviewTarget::Dialog,
    }
}

/// The cross-view "send this statement to the preview" op (lane L42).
///
/// The log panel's quick-preview button posts `{op:"preview-send", line,
/// selectTab}`; the host resolves the line against the log it already holds,
/// renders it, retargets the input box, and lets [`preview_target`] decide where
/// the result goes.
///
/// The tab mount is answered by the panel's own `state` push (the caller emits
/// it right after this op). The dialog is a different view, so the payload is
/// posted to it here, and the panel's state is pushed again as well so the
/// fifth tab keeps showing the same statement.
pub fn send_to_preview(line: usize, select_tab: bool) {
    let entry = crate::views::log_panel::snapshot()
        .entries
        .into_iter()
        .find(|entry| entry.line_no == line)
        .filter(|entry| !entry.sql.trim().is_empty());
    if let Some(entry) = entry {
        // W43: the meta row's 出处 cell is the row's logger, so the panel's
        // provenance is read for this line; a row that stated none shows no
        // cell rather than a guessed one.
        let source = crate::views::log_panel::source_ref(line);
        let dialect = crate::views::log_panel::row_dialect(line);
        let (mut model, base) = log_model_with_dialect(&entry, source.as_ref(), dialect.as_deref());
        // T-对齐原版（2026-12-24）：实时行的调用栈 / 线程在捕获事实（row_db）上，
        // 解析出来的 entry 里没有——预览页的调用栈信息从这里补齐。
        let (stack, thread) = crate::views::log_panel::row_stack_for_preview(line);
        if model.stack_digest.is_none() {
            model.stack_digest = stack;
        }
        if model.thread_name.is_none() {
            model.thread_name = thread;
        }
        model.log_line = Some(line);
        set_model_with_base(model, &base);
        // A hand-off rewrites the input box, and it is what
        // `render.formatOnPreview` applies to (lane L34) — the same rule a
        // command handing a statement over gets.
        request_input_replace();
        format_handoff_sql();
    }
    let target = preview_target();
    if select_tab && target == PreviewTarget::Tab {
        request_tab();
    }
    // The target itself is asked, so the branch that names a channel lives
    // here in one place instead of at each call site. A dialog hand-off never
    // pushes the panel: that push would carry the same model into the
    // independent preview tab and select it.
    match target {
        PreviewTarget::Dialog => {
            // A dialog hand-off leaves no tab selection behind.
            note_page_tab();
            // Best effort: a dialog that is not open yet asks again with
            // `preview-ready` when its page loads, which is the same handshake
            // the standalone page has always used.
            let _ = push_dialog();
        }
        // The payload rides the panel's `state` push right after this op.
        PreviewTarget::Tab => {}
    }
}

/// Posts the preview payload to the modal dialog.
///
/// The dialog is a view of its own, so it only sees what is addressed to it:
/// `{op:"preview-tab", tab}` carries the same `tabs.preview` object the log
/// panel's `state` push carries, and `web/preview.html` renders both shapes.
/// The one-shot `replaceInput` flag is taken here, exactly as the panel's
/// `state` push takes it, so a dialog page that is already open rewrites its
/// input box for a hand-off but never for an unrelated push.
pub fn push_dialog() -> Result<(), Error> {
    let tab = preview_tab();
    let message = json!({ "op": "preview-tab", "tab": tab });
    host::post_view_message(DIALOG_VIEW_ID, &message.to_string())
}

/// The dialog view's empty chrome.
///
/// A dialog's page comes from `[[contributes.dialogs]]`, but the host still
/// asks the plugin for the view: `web/preview.html` builds every control, so
/// the body is empty and there is no toolbar (the platform draws the title bar
/// and the close button).
pub fn render_dialog() -> View {
    View::new(Body::Html(String::new()))
}

/// View events of the preview dialog (`sqlv-preview`).
///
/// Messages follow the page's own protocol (`preview-*` ops, the same ones the
/// fifth tab sends); every one of them is answered with a fresh payload, since
/// nothing else pushes to this view. `closed` forgets only the transient flags:
/// closing the dialog and opening it again shows the last statement, exactly as
/// the IntelliJ edition's `SqlPreviewDialog` does.
///
/// The close arrives as an `Other` event of kind `closed` (the SDK's
/// [`ViewEvent::closed`] is the predicate), because it is newer than the SDK's
/// enum variants.
pub fn handle_dialog_event(event: ViewEvent, ctx: &Invocation) -> Result<(), Error> {
    if let ViewEvent::Message(text) = &event {
        let message: Value =
            serde_json::from_str(text).map_err(|error| Error::Invalid(error.to_string()))?;
        let op = message
            .get("op")
            .and_then(Value::as_str)
            .unwrap_or_default();
        if op.starts_with("preview") {
            handle_preview_message_with(&message, Some(ctx))?;
        }
        return push_dialog();
    }
    if event.closed() {
        dialog_closed();
    }
    Ok(())
}

/// A closed preview dialog forgets its transient flags and nothing else.
///
/// `select_pending` (the next push should open the preview tab),
/// `replace_input` and `handoff` all describe one push that never reached a
/// page; the model, its mapper document, the status line and the display
/// switches survive, so reopening the dialog shows the last render.
pub fn dialog_closed() {
    let mut store = preview_store();
    store.select_pending = false;
    store.replace_input = false;
    store.handoff = false;
}

/// The label map the page binds. `show_confidence` is `render.showConfidence`:
/// with the row off `confidenceLabel` is empty, which is exactly what makes the
/// page hide the badge (`badge.hidden = !labels.confidenceLabel`).
fn labels(confidence: &str, show_confidence: bool) -> Value {
    json!({
        "title": t("view.workbench.title"),
        "hintInput": t("view.workbench.hint.input"),
        "empty": t("view.workbench.empty"),
        "resolve": t("view.workbench.action.resolve"),
        "format": t("view.workbench.action.format"),
        "loadFile": t("view.workbench.action.load_file"),
        "clear": t("view.workbench.action.clear"),
        "openDialog": t("view.workbench.action.open_dialog"),
        "openDialogNote": t("view.workbench.open_dialog.note"),
        // Lane L48: the dialog mount's own close entry and its tooltip.
        "close": t("view.workbench.action.close"),
        "dialogNote": t("view.workbench.dialog.note"),
        "copy": t("view.workbench.copy"),
        "copySql": t("view.workbench.action.copy_sql"),
        "export": t("view.workbench.export"),
        // Lane L35b: the preview toolbar follows the Reference order — Copy
        // SQL / Format / Display mode / Explain / Refresh, with Export and
        // Rollback folded into "More".
        "explain": t("view.workbench.action.explain"),
        "explainNote": t("view.workbench.explain.note"),
        // B-01: the "more" fold's AI-context pair and its blast-radius entry.
        "aiContext": t("view.workbench.action.ai_context"),
        "aiContextNote": t("view.workbench.ai_context.note"),
        "aiContextIds": t("view.workbench.action.ai_context_ids"),
        "aiContextIdsNote": t("view.workbench.ai_context.note_idents"),
        "dmlImpact": t("view.workbench.action.dml_impact"),
        "dmlImpactNote": t("view.workbench.dml_impact.note"),
        "refresh": t("view.workbench.action.refresh"),
        "more": t("view.workbench.action.more"),
        "moreNote": t("view.workbench.more.note"),
        "bannerDismiss": t("view.workbench.banner.dismiss"),
        "paramsName": t("view.workbench.params.name"),
        "execute": t("view.workbench.action.execute"),
        "executeNote": t("view.workbench.execute.note"),
        "mode": t("view.workbench.mode"),
        "modeNormal": t("view.workbench.mode.normal"),
        "modeFormatted": t("view.workbench.mode.formatted"),
        "params": t("view.workbench.params"),
        "sql": t("view.workbench.sql"),
        "tabSql": t("view.workbench.tab.sql"),
        "tabRaw": t("view.workbench.tab.raw"),
        "tabColumns": t("view.workbench.tab.columns"),
        "columnsEmpty": t("view.workbench.columns.empty"),
        "reasonTitle": t("view.workbench.reason.title"),
        // The heading above the explanation lines: a `partial` render's notes
        // are not failures, so they get their own title above the reasons.
        "noteTitle": t("view.workbench.note.title"),
        "dialect": t("view.workbench.dialect"),
        "dialectDefault": t("view.workbench.dialect.default_suffix"),
        "dialectHint": t("view.workbench.dialect.hint"),
        "confidence": t("view.workbench.confidence"),
        "confidenceLabel": if show_confidence {
            confidence_label(confidence)
        } else {
            String::new()
        },
        // Lane L27: editable parameters, clipboard import and the rollback
        // entry.
        "rebind": t("view.workbench.action.rebind"),
        "importClipboard": t("view.workbench.action.import_clipboard"),
        "rollback": t("view.workbench.action.rollback"),
        "rollbackNote": t("view.workbench.rollback.note"),
        "paramsHint": t("view.workbench.params.hint"),
        "clipboardMissing": t("view.workbench.status.clipboard_missing"),
        "imported": t("view.workbench.status.imported"),
        "importFailed": t("view.workbench.status.import_failed"),
        "paramsEmpty": t("view.workbench.status.params_empty"),
        "paramsNoPlaceholder": t("view.workbench.status.params_no_placeholder"),
        "rebound": t("view.workbench.status.rebound"),
        "rollbackRefused": t("view.workbench.status.rollback_refused"),
        // B-12: the page saves the export through the platform's dialog
        // (`window.openidea.saveFile`), so the status line names the chosen
        // path; the host's Output-channel export keeps its own two texts.
        "exportSaved": t("view.workbench.status.export_saved"),
        "exportCancelled": t("view.workbench.status.export_cancelled"),
        "exportEmpty": t("view.workbench.status.export_empty"),
        // Lane L44: "更多" gained diff / share / qualify. Diff and share work;
        // qualify cannot, because the renderer, not this page, would have to
        // resolve each column's table — the entry stays disabled and its
        // tooltip says so.
        "diff": t("view.workbench.action.diff"),
        "diffNote": t("view.workbench.diff.note"),
        "share": t("view.workbench.action.share"),
        "shareNote": t("view.workbench.share.note"),
        "qualify": t("view.workbench.action.qualify"),
        "qualifyNote": t("view.workbench.qualify.note"),
        // Lane L45: the statement picker and the two display switches. The
        // switches are page state (they never reach the host), but their text
        // is localised here like every other label.
        "statementLabel": t("view.workbench.statement"),
        "statementNote": t("view.workbench.statement.note"),
        "statementNone": t("view.workbench.statement.none"),
        "noStatements": t("view.workbench.status.no_statements"),
        "statementUnknown": t("view.workbench.status.statement_unknown"),
        "keywordWrap": t("view.workbench.display.keyword_wrap"),
        "keywordWrapNote": t("view.workbench.display.keyword_wrap.note"),
        "vertical": t("view.workbench.display.vertical"),
        "verticalNote": t("view.workbench.display.vertical.note"),
        // C07: the dynamic-condition list above the parameter rows.
        "conditions": t("view.workbench.conditions.title"),
        "conditionsHint": t("view.workbench.conditions.hint"),
        "conditionsAll": t("view.workbench.conditions.all"),
        "conditionsNone": t("view.workbench.conditions.none"),
        // W6: the wrapper row's boolean-prefix annotation. Three labels plus the
        // tooltip template (`{0}` prefix verbatim, `{1}` its label); the page
        // draws no span when a row carries no flag.
        "flagAlwaysTrue": t("view.workbench.flag.always_true"),
        "flagAlwaysFalse": t("view.workbench.flag.always_false"),
        "flagDefaultTrue": t("view.workbench.flag.default_true"),
        "flagTooltip": t("view.workbench.flag.tooltip"),
        // R-E: the panel text lane L-F registered (its registration §1). The
        // page keeps its own `PV_TEXT` as the fallback for an older host; once
        // the label is here, `L(key)` in `web/preview.js` reads this one, so a
        // sentence lives in exactly one place. The names are the page's keys.
        //
        // B-55 / B-56: the strip's count and its three copy tiers.
        "warningCount": t("view.workbench.banner.count"),
        "copyDiagnostics": t("view.workbench.copy.diagnostics"),
        "copyWarnings": t("view.workbench.copy.warnings"),
        "copyError": t("view.workbench.copy.error"),
        // B-57: the "incl. fixed" scope and the fixed-condition mark.
        "fixedScope": t("view.workbench.conditions.fixed_scope"),
        "fixedTag": t("view.workbench.conditions.fixed_tag"),
        "fixedConditionNote": t("view.workbench.conditions.fixed_note"),
        // B-43 / B-44: the multi-value dialog and the batch column ticks.
        "multiTitlePaste": t("view.workbench.multi.paste"),
        "multiTitleEdit": t("view.workbench.multi.edit"),
        "multiHint": t("view.workbench.multi.hint"),
        "multiDedup": t("view.workbench.multi.dedup"),
        "multiCount": t("view.workbench.multi.count"),
        // B-45: the share dialog's four formats and the diagnostics switch.
        "shareTitle": t("view.workbench.share.title"),
        "shareFmtMd": t("view.workbench.share.markdown"),
        "shareFmtTable": t("view.workbench.share.table"),
        "shareFmtSql": t("view.workbench.share.sql"),
        "shareFmtHtml": t("view.workbench.share.html"),
        "shareDiag": t("view.workbench.share.diagnostics"),
        "shareDiagNote": t("view.workbench.share.diagnostics.note"),
        // B-60 / B-62 / D-23b: the plan tab, its two fallback lines and the
        // Query Console entry.
        "tabPlan": t("view.workbench.tab.plan"),
        "planUnavailable": t("view.workbench.plan.unavailable"),
        "planNextConnect": t("view.workbench.plan.next_connect"),
        "openConsole": t("view.workbench.action.open_console"),
        "openConsoleNote": t("view.workbench.open_console.note"),
    })
}

// ---------------------------------------------------------------------------
// Messages from the page
// ---------------------------------------------------------------------------

/// Handles one `preview*` message the log panel routed here.
///
/// The log panel pushes its state right after, so this only updates the store:
/// the model, the status line and the input-replacement flag.
///
/// The one op that reaches a command (`explain`) needs the invocation the view
/// event carried; the panel's path passes it through
/// [`handle_preview_message_with`], and this entry is that path with none (the
/// page a caller mounts outside a view event, and the tests that drive one op
/// at a time).
pub fn handle_preview_message(message: &Value) -> Result<(), Error> {
    handle_preview_message_with(message, None)
}

/// [`handle_preview_message`] with the view event's invocation.
pub fn handle_preview_message_with(message: &Value, ctx: Option<&Invocation>) -> Result<(), Error> {
    let op = message.get("op").and_then(Value::as_str).unwrap_or("");
    // The page prefixes every op (`preview-render` …) so the log panel can
    // route it without colliding with its own `clear` / `export` / `copy`.
    let op = op.strip_prefix("preview").unwrap_or(op);
    let op = op.strip_prefix('-').unwrap_or(op);
    // B-42: a parameter edit only marks the history dirty; the one storage
    // write it needs happens here, on the next op that is not `params`, so a
    // burst of keystrokes costs one write instead of one per debounce.
    if op != "params" {
        flush_param_history();
    }
    match op {
        // The packaged page asks for the state once its script is ready. The
        // input pane starts from the model (nothing has been typed yet).
        "ready" => {
            let current = model();
            let has_content = !current.raw.trim().is_empty() || !current.sql.trim().is_empty();
            set_status(String::new(), has_content);
        }
        "render" => {
            let input = message.get("text").and_then(Value::as_str).unwrap_or("");
            let kind = message.get("kind").and_then(Value::as_str).unwrap_or("");
            // C07: the input box was rewritten, so the switches of the previous
            // document must not decide the new one's branches under the same
            // tree paths.
            forget_conditions();
            render_input_state(input, kind, ctx);
        }
        "format" => {
            let input = message.get("text").and_then(Value::as_str).unwrap_or("");
            format_input_state(input, ctx);
        }
        // Refresh (lane L35b): re-run the render on what the input box holds.
        // The box is not always the source of truth (a hand-off from a command
        // leaves it untouched), so an empty box falls back to the model's own
        // text instead of blanking the preview.
        "refresh" => {
            let input = message.get("text").and_then(Value::as_str).unwrap_or("");
            let text = if input.trim().is_empty() {
                model().raw
            } else {
                input.to_string()
            };
            render_input_state(&text, "", ctx);
        }
        "load-file" => load_file_state()?,
        // Statement switching (lane L45): the picker names an id from
        // `model.statements`, and the host re-renders that one out of the
        // mapper document it kept (`set_mapper_source`). Parameters, dialect
        // and display mode are the page's own state and are untouched; only the
        // model changes, so the push carries `replaceInput` for the input box
        // to follow the newly chosen statement.
        "statement" => {
            let id = message.get("id").and_then(Value::as_str).unwrap_or("");
            select_statement_state(id);
        }
        // T-对齐原版（2026-12-24）：预览页调用栈卡片的点帧跳转——与日志面板的
        // `jump-frame` 同一契约（行号 + 帧下标），转给日志面板按行事实解析。
        "jump-frame" => {
            if let Some(ctx) = ctx
                && let Some(line) = message.get("line").and_then(Value::as_u64)
            {
                let frame = message.get("frame").and_then(Value::as_u64).unwrap_or(0);
                crate::views::log_panel::jump_frame_at(line as usize, frame as usize, ctx)?;
            }
        }
        // Dynamic conditions (C07): the page reports `{conditions:{id:bool}}`
        // after a checkbox changed; the host re-renders the mapper document it
        // kept with those switches. The input box is not rewritten (a switch is
        // not an edit) and the parameter values the reader typed are re-derived
        // from the new render, exactly like the reference's panel.
        "conditions" => apply_conditions(message),
        // Display state (lane L45, four modes + compact): the page reports the
        // mode and the switch, the host only remembers them so the next `state`
        // push (and a page that remounts) carries them back. Pure presentation
        // — the model, its SQL and the input box are untouched. A message that
        // carries only the two legacy booleans (an older page) still maps onto
        // the mode.
        "display" => {
            let mut store = preview_store();
            let mut next = store.display;
            if let Some(mode) = message.get("mode").and_then(Value::as_str) {
                next.mode = DisplayMode::parse(mode);
            } else {
                if let Some(keyword) = message.get("keywordWrap").and_then(Value::as_bool) {
                    next.mode = if keyword {
                        DisplayMode::KeywordWrap
                    } else if next.mode == DisplayMode::KeywordWrap {
                        DisplayMode::Normal
                    } else {
                        next.mode
                    };
                }
                if let Some(vertical) = message.get("vertical").and_then(Value::as_bool) {
                    next.mode = if vertical {
                        DisplayMode::Vertical
                    } else if next.mode == DisplayMode::Vertical {
                        DisplayMode::Normal
                    } else {
                        next.mode
                    };
                }
            }
            if let Some(compact) = message.get("compact").and_then(Value::as_bool) {
                next.compact = compact;
            }
            store.display = next;
        }
        "clear" => {
            clear();
            set_status(t("view.workbench.status.cleared"), true);
        }
        "copy" => copy_sql()?,
        // The toolbar's "copy error" entry, shown only for a render that
        // carries reasons: the reason text is the whole payload.
        "copy-error" => copy_error_text()?,
        "export" => export_sql()?,
        // Lane L48: the tab mount's "Open in Dialog". It is an event context
        // (a page message), so `views::reveal` is allowed here; the dialog page
        // receives the current model from its own `preview-ready` handshake.
        // Asking for the dialog that is already open is a no-op in the host.
        "open-dialog" => host::reveal_view(DIALOG_VIEW_ID)?,
        // Lane L44: the reference's "差异对比" — the original on the left, the
        // rendered SQL on the right, opened in the platform diff viewer (the one
        // surface that can be popped out into a window). The payload is built
        // the same way `commands::preview_sql_diff` builds it.
        "diff" => open_diff_tab()?,
        // Lane L44: "分享" degrades to a local copy — this plugin never sends
        // anything over the network, and the clipboard is the whole share path.
        "share" => share_sql()?,
        // B-45: 分享对话框 —— 四档格式（Markdown 代码块 / Markdown 表格 / 可执行
        // SQL / HTML）与「附诊断信息」，文本一次性推给页面；复制走 `share-copy`。
        "share-format" => share_format_state(message),
        "share-copy" => share_copy()?,
        // B-02: "执行计划" — the same report the `explain` command gives,
        // produced by that command (read-only gate → engine probe → what a
        // plan still needs) and written to Output; the status line restates
        // which of the three happened, and never invents a plan.
        "explain" => explain_state(ctx)?,
        // B-01: "AI 上下文" / "AI 上下文（含 ID）" — a structured block of what
        // the page already knows, on the clipboard.
        "ai-context" => copy_ai_context(message)?,
        // B-01: "预估影响面" — the statement's class and its write-safety
        // findings from `core::perf`, never a row count (that needs a query,
        // and this plugin runs none).
        "dml-impact" => dml_impact_state()?,
        // Parameter rebinding (lane L27): the page sends the edited values; the
        // host renders each as a SQL literal and substitutes them into the
        // model's SQL through the core log placeholder scanner.
        "params" => rebind_params(values_of(message)),
        // B-41: 参数命名方案 —— 保存 / 套用 / 重命名 / 删除 / 按方法绑定。
        // 方案落在插件 storage（`PRESET_KEY`），进程内缓存一份，状态推送只读内存。
        "preset-save" => save_preset(message),
        "preset-apply" => apply_preset(message),
        "preset-rename" => rename_preset(message),
        "preset-delete" => delete_preset(message),
        "preset-bind" => bind_preset(message),
        // B-44: 批量 INSERT 的列勾选 —— 取消勾选的列从列名表与每一条 VALUES 里一起去掉。
        "batch-columns" => apply_batch_columns_state(message),
        // B-60: 回滚计划弹框。走 `core::gen::rollback_plan`（与 `rollback-plan`
        // 命令同一个函数），只出计划、不执行；缺表 / 主键信息时拒绝并说明。
        "rollback-plan" => rollback_plan_state(),
        // B-60: 复制回滚计划（只读；执行仍不可行）。
        "rollback-copy" => rollback_copy()?,
        // D-23b 的面板侧：把当前预览 SQL 预填进 Query Console（不执行）。
        "open-console" => open_console_state(ctx)?,
        // Rollback (lane L27): the workbench has no table/primary-key
        // metadata, so no plan can be built — the refusal is the designed
        // outcome, never a guessed table.
        "rollback" => set_status(t("view.workbench.status.rollback_refused"), false),
        // The dialect is read-only: it comes from the settings page. The op is
        // still answered so an older page does not wait for a reply.
        "dialect" => set_status(t("view.workbench.status.dialect_readonly"), false),
        // Lane L44: "含表列名" (qualify every column with its table). The switch
        // belongs to the renderer: it has to know which table each column came
        // from, which is exactly what this plugin does not have. There is no
        // such flag in `core::xml` or in the engine jar (`RenderRequest` carries
        // source / dialect / params / entity_tables only), so the entry is
        // disabled in the page and this branch — reached only by an old page —
        // says why instead of rewriting SQL here.
        "qualify" => set_status(t("view.workbench.status.qualify_refused"), false),
        // Lane L42: a row handed over from the log list. Resolving it here (not
        // in the page) keeps the log's parsed rows the single source, and the
        // destination is `preview_target`'s call, not this handler's.
        "send" => {
            let line = message
                .get("line")
                .and_then(Value::as_u64)
                .map(|v| v as usize);
            let select_tab = message
                .get("selectTab")
                .and_then(Value::as_bool)
                .unwrap_or(true);
            match line {
                // Whether the row is renderable and where the result goes are
                // `send_to_preview`'s business; the tab request it sets is
                // cleared when the page reports its tab.
                Some(line) => {
                    send_to_preview(line, select_tab);
                }
                // No row chosen: the page still asked for the preview, so the
                // tab comes forward over the same boundary.
                None => {
                    if select_tab {
                        request_tab();
                    }
                    set_status(t("view.workbench.status.params_empty"), false);
                }
            }
        }
        _ => {}
    }
    Ok(())
}

/// Renders the input box and pushes the new state.
///
/// `ctx` is the view event's invocation. A wrapper fragment needs it: the entity
/// class lives in the project index, so the panel routes the chain through the
/// same analysis `preview-sql` runs ([`crate::commands::preview_sql::wrapper_model_from`]).
/// Without a window (`handle_preview_message`, the dialog mount, tests) there is
/// no index, and the render is the honest [`wrapper_unavailable`].
fn render_input_state(input: &str, kind: &str, ctx: Option<&Invocation>) {
    let (dialect_name, _) = configured_dialect();
    let mut next = if input.trim().is_empty() {
        let mut empty = WorkbenchModel::new("", Vec::new(), &dialect_name);
        empty.raw = input.to_string();
        (empty, None)
    } else {
        render_with_store(input, kind, &dialect_name, ctx)
    };
    next.0.dialect = dialect_name.clone();
    let status = status_for(&next.0);
    // Lane L45: a mapper render keeps its document, so the picker can switch.
    // Inline SQL has no statements to switch between and clears the stash.
    let mapper = (next.0.kind == KIND_XML).then(|| input.to_string());
    let effective = condition_switches(&next.0);
    let wrapper = next.1.take();
    set_model(next.0);
    set_mapper_source(mapper);
    // A wrapper render keeps its projection so a condition checkbox can
    // re-render; `set_model` just cleared it, so it goes in after.
    set_wrapper_context(wrapper);
    // `set_model` drops the switches (they belong to the previous document);
    // the render just computed the effective set, so put it back. Inline SQL
    // has none, which is the "defaults" state.
    preview_store().conditions = effective;
    set_status(status, true);
}

/// Forgets the reader's switches: the next render is a new document.
fn forget_conditions() {
    preview_store().conditions.clear();
}

/// The effective switches of a render, as the store keys them.
fn condition_switches(model: &WorkbenchModel) -> BTreeMap<String, bool> {
    model
        .conditions
        .iter()
        .map(|condition| (condition.id.clone(), condition.enabled))
        .collect()
}

/// Renders through the store's condition switches (C07).
///
/// The public [`render_input`] is stateless (commands use it); the panel's own
/// renders keep whatever the reader switched, so a Refresh or a statement
/// switch does not silently turn a branch back on.
///
/// Returns the model and, for a wrapper render, the projection it used, so the
/// caller can stash it for the condition checkboxes.
fn render_with_store(
    text: &str,
    kind: &str,
    dialect_name: &str,
    ctx: Option<&Invocation>,
) -> (WorkbenchModel, Option<WrapperContext>) {
    let switched = preview_store().conditions.clone();
    let kind = match kind {
        KIND_SQL | KIND_XML | KIND_WRAPPER => kind,
        _ => detect_kind(text),
    };
    let (mut model, wrapper) = match kind {
        KIND_XML => {
            let policy = if switched.is_empty() {
                ConditionSwitches::Defaults
            } else {
                ConditionSwitches::Page(&switched)
            };
            (
                render_mapper_statement_with(text, None, dialect_name, policy),
                None,
            )
        }
        KIND_WRAPPER => wrapper_panel_model(text, dialect_name, ctx, &switched),
        _ => (plain_sql(text, dialect_name), None),
    };
    guard_confidence(&mut model);
    (model, wrapper)
}

/// The panel's wrapper render: the command's analysis when a window exists,
/// [`wrapper_unavailable`] when it does not.
///
/// A render that has to honour a switched-off condition of the *same* chain
/// reuses the projection the store kept, so a Refresh cannot silently turn a
/// branch back on. Any other render (the Parse button, a new chain, the first
/// render) asks the project index again, so an entity edited between two
/// renders is read fresh.
fn wrapper_panel_model(
    text: &str,
    dialect_name: &str,
    ctx: Option<&Invocation>,
    switched: &BTreeMap<String, bool>,
) -> (WorkbenchModel, Option<WrapperContext>) {
    // The label a wrapper render carries is the chain, not a file: the meta row
    // shows no path for an editor source, so the model keeps an empty `source`.
    let finish = |mut model: WorkbenchModel, context: Option<WrapperContext>| {
        model.source = String::new();
        (model, context)
    };
    let has_disabled = switched.values().any(|enabled| !*enabled);
    if has_disabled && let Some(context) = wrapper_context().filter(|context| context.text == text)
    {
        let disabled = switched
            .iter()
            .filter(|(_, enabled)| !**enabled)
            .map(|(id, _)| id.clone())
            .collect::<std::collections::BTreeSet<String>>();
        let model = wrapper_model(
            &context.text,
            &context.columns,
            context.derived,
            dialect_name,
            &disabled,
        );
        return finish(model, Some(context));
    }
    match ctx {
        Some(ctx) => {
            let (model, context) = crate::commands::preview_sql::wrapper_model_from(ctx, text);
            finish(model, context)
        }
        None => (wrapper_unavailable(text, dialect_name), None),
    }
}

/// Re-renders the current statement with the page's condition switches (C07).
///
/// The message carries `{op:"preview-conditions", conditions:{id: bool}}`.
/// The host applies it to the switches it knows (an unknown id is ignored, so
/// a stale page cannot invent a condition), re-renders the mapper document it
/// kept, and lets the next state push carry the new SQL and the new list. The
/// input box is left alone: a switch is not an edit of the source.
fn apply_conditions(message: &Value) {
    if let Some(context) = wrapper_context() {
        return apply_wrapper_conditions(message, context);
    }
    let Some(xml) = mapper_source() else {
        return;
    };
    let current = model();
    if current.conditions.is_empty() {
        return;
    }
    let mut switched = condition_switches(&current);
    if let Some(map) = message.get("conditions").and_then(Value::as_object) {
        for (id, value) in map {
            if switched.contains_key(id)
                && let Some(enabled) = value.as_bool()
            {
                switched.insert(id.clone(), enabled);
            }
        }
    }
    if switched == condition_switches(&current) {
        return;
    }
    let (dialect_name, _) = configured_dialect();
    let mut next = render_mapper_statement_with(
        &xml,
        Some(current.statement.as_str()),
        &dialect_name,
        ConditionSwitches::Page(&switched),
    );
    next.dialect = dialect_name;
    // The picker's list and the statement's own name survive a re-render: only
    // the switches changed.
    next.statements = current.statements;
    next.source = current.source;
    // W43: the provenance belongs to the statement, not to its switches.
    next.origin = current.origin;
    next.location = current.location;
    next.statement = current.statement;
    let status = status_for(&next);
    set_model(next);
    preview_store().conditions = switched;
    set_mapper_source(Some(xml));
    set_status(status, false);
}

/// Re-renders a wrapper chain with the page's condition switches.
///
/// A wrapper render has no document and no statement id, so this is the wrapper
/// counterpart of the mapper branch above: same message, same "unknown id is
/// ignored" rule, but the re-render goes through [`wrapper_model`] with the
/// store's projection.
fn apply_wrapper_conditions(message: &Value, context: WrapperContext) {
    let current = model();
    if current.conditions.is_empty() {
        return;
    }
    let mut switched = condition_switches(&current);
    if let Some(map) = message.get("conditions").and_then(Value::as_object) {
        for (id, value) in map {
            if switched.contains_key(id)
                && let Some(enabled) = value.as_bool()
            {
                switched.insert(id.clone(), enabled);
            }
        }
    }
    if switched == condition_switches(&current) {
        return;
    }
    // The renderer takes the branches to drop; the chain keeps every node so
    // the page can switch one back on.
    let disabled: std::collections::BTreeSet<String> = switched
        .iter()
        .filter(|(_, enabled)| !**enabled)
        .map(|(id, _)| id.clone())
        .collect();
    let (dialect_name, _) = configured_dialect();
    let mut next = wrapper_model(
        &context.text,
        &context.columns,
        context.derived,
        &dialect_name,
        &disabled,
    );
    next.dialect = dialect_name;
    // The source label describes the chain, not the switches.
    next.source = current.source;
    next.origin = current.origin;
    next.location = current.location;
    let status = status_for(&next);
    set_model(next);
    set_wrapper_context(Some(context));
    preview_store().conditions = switched;
    set_status(status, false);
}
///
/// The document comes from the store, not from the page: the page only knows
/// the ids. An id the current model does not list — or a render with no mapper
/// behind it — is refused with a status line instead of guessing a statement.
fn select_statement_state(id: &str) {
    let Some(xml) = mapper_source() else {
        return set_status(t("view.workbench.status.no_statements"), false);
    };
    let current = model();
    // Accept both spellings: the list may carry `ns.id` while a caller still
    // names the bare `id` (the two renderers label statements differently).
    let listed = current
        .statements
        .iter()
        .find(|known| known.as_str() == id || known.ends_with(&format!(".{id}")));
    let Some(id) = listed.map(|known| known.to_string()) else {
        return set_status(
            t("view.workbench.status.statement_unknown").replace("{0}", id),
            false,
        );
    };
    let id = id.as_str();
    if current.statement == id {
        // The picker re-selected the statement already shown: nothing to
        // re-render, and the parameters the reader typed stay as they are.
        return;
    }
    let (dialect_name, _) = configured_dialect();
    let mut next = render_mapper_statement(&xml, Some(id), &dialect_name);
    next.dialect = dialect_name;
    // The picker keeps its own list: `preview-sql` lists a statement by its
    // qualified id, the input box by its bare one, and re-deriving the list
    // here would change every option under the reader's cursor. `source` and
    // `statement` both follow the choice.
    next.statements = current.statements;
    next.source = id.to_string();
    // W43: a different statement of the same document keeps the document's
    // provenance; only the id the source label carries changes.
    next.origin = current.origin;
    next.location = current.location;
    next.statement = id.to_string();
    let status = status_for(&next);
    let effective = condition_switches(&next);
    set_model(next);
    set_mapper_source(Some(xml));
    // A different statement brings its own conditions: the previous statement's
    // switches must not decide which of this one's branches render.
    preview_store().conditions = effective;
    set_status(status, true);
}

fn format_input_state(input: &str, ctx: Option<&Invocation>) {
    let (dialect_name, _) = configured_dialect();
    if detect_kind(input) == KIND_WRAPPER {
        // Java is not SQL: the formatter would rewrite the chain. Re-render so
        // the panel shows what the wrapper analysis makes of it, and say why the
        // text was left alone.
        let (mut next, wrapper) = render_with_store(input, KIND_WRAPPER, &dialect_name, ctx);
        next.dialect = dialect_name;
        let effective = condition_switches(&next);
        set_model(next);
        set_mapper_source(None);
        set_wrapper_context(wrapper);
        preview_store().conditions = effective;
        return set_status(t("view.workbench.status.format_wrapper_skipped"), true);
    }
    if detect_kind(input) == KIND_XML {
        // A mapper document is not reformatted, but the re-render still has to
        // keep the reader's switches (C07).
        let (mut next, _wrapper) = render_with_store(input, KIND_XML, &dialect_name, ctx);
        next.dialect = dialect_name;
        let effective = condition_switches(&next);
        set_model(next);
        preview_store().conditions = effective;
        // The re-render is a fresh mapper document: the picker keeps working on
        // the statement the user is looking at (lane L45).
        set_mapper_source(Some(input.to_string()));
        return set_status(t("view.workbench.status.format_xml_skipped"), true);
    }
    let Some(found) = dialect::by_name(&dialect_name) else {
        let mut next = render_input(input, KIND_SQL, &dialect_name);
        next.dialect = dialect_name;
        set_model(next);
        return set_status(t("view.workbench.status.format_unknown_dialect"), true);
    };
    let formatted = format_with_settings(input, found);
    let unchanged = formatted == input;
    let mut next = render_input(&formatted, KIND_SQL, &dialect_name);
    next.dialect = dialect_name;
    set_model(next);
    let status = if unchanged {
        t("view.workbench.status.format_unchanged")
    } else {
        t("view.workbench.status.formatted")
    };
    set_status(status, true);
}

fn copy_sql() -> Result<(), Error> {
    let current = model();
    if !current.has_sql() {
        set_status(t("view.workbench.status.copy_empty"), false);
        return Ok(());
    }
    host::copy_to_clipboard(&current.copy_text())?;
    set_status(t("view.workbench.copied"), false);
    Ok(())
}

/// Copies what the degradation strip shows (the reference's `panel.copyError`).
///
/// The tier is [`WorkbenchModel::copy_kind`]'s, so the clipboard holds exactly
/// what the button promised: the reasons when there are any, the performance
/// advice when that is all the render carries. A render with neither is
/// reported and copies nothing — never a fabricated success.
fn copy_error_text() -> Result<(), Error> {
    let current = model();
    let (configured, _) = configured_dialect();
    let dialect_name = effective_dialect(&current, &configured);
    let kind = current.copy_kind(&dialect_name);
    let Some(text) = current.copy_payload(kind, &dialect_name) else {
        set_status(t("view.workbench.status.copy_empty"), false);
        return Ok(());
    };
    host::copy_to_clipboard(&text)?;
    set_status(t("view.workbench.copied"), false);
    Ok(())
}

fn export_sql() -> Result<(), Error> {
    let current = model();
    if !current.has_sql() {
        set_status(t("view.workbench.status.export_empty"), false);
        return Ok(());
    }
    let (dialect_name, _) = configured_dialect();
    let body = current.formatted_sql(&dialect_name);
    let confidence = if current.confidence.is_empty() {
        "n/a"
    } else {
        current.confidence.as_str()
    };
    let source = if current.source.is_empty() {
        "pasted"
    } else {
        current.source.as_str()
    };
    let text = format!(
        "-- mybatis-sql workbench export (dialect: {dialect_name}, confidence: {confidence})\n-- source: {source}\n{body}\n"
    );
    crate::commands::common::emit(&text)?;
    set_status(t("view.workbench.status.exported"), false);
    Ok(())
}

/// The diff sides' names for the "last render vs this render" comparison
/// (B-61). The existing `preview.diff.left` / `right` stay the names of the
/// first-render fallback.
fn diff_previous_label() -> String {
    t("view.workbench.diff.previous")
}

fn diff_current_label() -> String {
    t("view.workbench.diff.current")
}

/// Opens the rendered SQL in the platform diff viewer (lane L44).
///
/// B-61 — what the two sides are follows the reference's `showSqlDiff`, which
/// compares **the last render** with the one on screen now:
///
/// - a second render (the statement on screen was replaced by a different
///   one): left = the previous render's SQL, right = this one's. This is the
///   comparison the menu entry is named for — "what changed since last time";
/// - the first render: there is no previous render, so the sides fall back to
///   what this build always showed — the source text (`raw`: what the user
///   typed, the mapper fragment a command handed over, the log row a "quick
///   preview" resolved) against the executable SQL.
///
/// Names follow the case so the diff header says which comparison it is; a
/// statement-only model has no separate source text, so the fallback's left
/// side is the SQL itself, exactly as `preview_tab` does for the 原文 tab.
fn open_diff_tab() -> Result<(), Error> {
    let current = model();
    if !current.has_sql() {
        set_status(t("view.workbench.status.diff_empty"), false);
        return Ok(());
    }
    let previous = preview_store().previous_sql.clone();
    let (left, left_label, right_label, against_previous) = if !previous.trim().is_empty() {
        (previous, diff_previous_label(), diff_current_label(), true)
    } else {
        let left = if current.raw.is_empty() {
            current.sql.clone()
        } else {
            current.raw.clone()
        };
        (left, t("preview.diff.left"), t("preview.diff.right"), false)
    };
    let source = if current.source.is_empty() {
        t("view.workbench.diff.inline")
    } else {
        current.source.clone()
    };
    let diff = ContentDiff {
        left,
        right: current.sql.clone(),
        left_label: Some(left_label),
        right_label: Some(right_label),
        title: Some(format!("{}: {source}", t("view.workbench.diff.title"))),
    };
    host::open_diff(&diff, Some(DIFF_FILE_NAME))
        .map_err(|error| Error::Failed(error.to_string()))?;
    // The status line says which comparison opened, so a reader who expected
    // the source text is told why the sides are two renders instead.
    set_status(
        if against_previous {
            t("view.workbench.status.diff_vs_previous")
        } else {
            t("view.workbench.status.diff_opened")
        },
        false,
    );
    Ok(())
}

/// Copies the rendered SQL — the reference's "分享" path, reduced to what this
/// platform can do without leaving the machine: there is no share service, no
/// external clipboard target and no network capability in the manifest, so the
/// clipboard is the whole share.
fn share_sql() -> Result<(), Error> {
    let current = model();
    if !current.has_sql() {
        set_status(t("view.workbench.status.share_empty"), false);
        return Ok(());
    }
    host::copy_to_clipboard(&current.copy_text())?;
    set_status(t("view.workbench.status.shared"), false);
    Ok(())
}

/// `preview-share-format`: `{format, diagnostics}` — builds the shared text for
/// the dialog (B-45) and rides the next push.
///
/// The four formats are the reference's `share/format/*` formatters; the text is
/// built here rather than in the page because only the host has the model's
/// confidence, warnings and reason.
fn share_format_state(message: &Value) {
    let current = model();
    if !current.has_sql() {
        set_status(t("view.workbench.status.share_empty"), false);
        return;
    }
    let format = message
        .get("format")
        .and_then(Value::as_str)
        .unwrap_or("markdown")
        .to_string();
    let diagnostics = message
        .get("diagnostics")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let text = current.share_text(&format, diagnostics);
    preview_store().share_preview = Some(SharePreview {
        format,
        diagnostics,
        text,
    });
}

/// `preview-share-copy`: puts the generated share text on the clipboard. With
/// no share generated yet it falls back to the default Markdown form, so the op
/// never copies nothing.
fn share_copy() -> Result<(), Error> {
    let current = model();
    let generated = preview_store()
        .share_preview
        .as_ref()
        .map(|share| share.text.clone());
    let text = match generated {
        Some(text) if !text.trim().is_empty() => text,
        _ => {
            if !current.has_sql() {
                set_status(t("view.workbench.status.share_empty"), false);
                return Ok(());
            }
            current.share_text("markdown", false)
        }
    };
    host::copy_to_clipboard(&text)?;
    set_status(t("view.workbench.status.shared"), false);
    Ok(())
}

/// `explain` (B-02): the preview toolbar's 执行计划 entry.
///
/// The report is `commands::explain::run`'s and not a second implementation:
/// the same read-only gate, the same engine probe (which re-verifies the pinned
/// jar without spawning a JVM) and the same connection note Find Action gets,
/// written to the plugin's Output channel.
///
/// That channel is write-only for a plugin (`host::output_*` has no read), so
/// the status line cannot quote the report back. It therefore restates which of
/// the three outcomes the command reached — refused / engine unavailable /
/// report written — from the same building blocks the command uses
/// ([`crate::execute::explain::validate_live_sql`],
/// [`crate::sidecar::resolve_engine_path`]), so the two readings cannot
/// disagree. No plan text is ever synthesised here: this build has no
/// connection setting, so the command never fetches one either.
fn explain_state(ctx: Option<&Invocation>) -> Result<(), Error> {
    let current = model();
    let sql = if current.has_sql() {
        current.sql.clone()
    } else {
        current.raw.clone()
    };
    if sql.trim().is_empty() {
        set_status(t("view.workbench.status.explain_empty"), false);
        return Ok(());
    }
    let Some(ctx) = ctx else {
        set_status(t("view.workbench.status.explain_no_window"), false);
        return Ok(());
    };
    // The command is authoritative: it writes the full report (and its usage
    // error, if the statement could not be handed over) to Output.
    crate::commands::explain::run(ctx, Some(&sql))?;
    let status = explain_status(&sql);
    // B-62: the plan view for the preview's own tab. When the host branch
    // produced a plan the command recorded it for this thread (`take_last_plan`)
    // and the tab draws that tree; otherwise the three-way unavailable view
    // stands — the page shows 计划不可用 plus the key and the next step, never an
    // invented tree.
    let plan_view = match crate::commands::explain::take_last_plan() {
        Some(plan) => {
            let view = plan_view_of(&plan);
            if view.available {
                view
            } else {
                plan_unavailable(&sql)
            }
        }
        None => plan_unavailable(&sql),
    };
    preview_store().plan = Some(plan_view);
    set_status(status, false);
    Ok(())
}

// ---------------------------------------------------------------------------
// The EXPLAIN plan tree and the rollback plan dialog (B-60 / B-62)
// ---------------------------------------------------------------------------

/// One node of the plan tree the preview draws (B-62).
#[derive(Debug, Clone, Default, Serialize, PartialEq)]
pub struct PlanNodeView {
    pub depth: u32,
    pub label: String,
    pub detail: String,
    pub children: Vec<PlanNodeView>,
}

/// The plan the preview's own tab shows (B-62).
///
/// `available` is true only when a normalised tree exists. Otherwise
/// `message_key` says why (the same key the status line carries) and `next`
/// names the one step that would help — `connect` when the only thing missing
/// is a data source, which is the usual outcome here (this plugin configures no
/// connection, `docs/能力档.md` N19).
#[derive(Debug, Clone, Default, Serialize, PartialEq)]
pub struct PlanView {
    pub available: bool,
    pub dialect: String,
    pub tree: Vec<PlanNodeView>,
    pub message_key: String,
    pub next: String,
}

impl PlanNodeView {
    fn from_node(node: &crate::execute::explain::ExplainNode) -> Self {
        Self {
            depth: node.depth,
            label: node.label.clone(),
            detail: node.detail.clone(),
            children: node.children.iter().map(PlanNodeView::from_node).collect(),
        }
    }
}

/// Converts an engine plan into what the page draws (B-62).
///
/// The tree comes from `ExplainPlan.tree`, which lane L-D fills on the host
/// branch. An empty tree is not a plan: the view then says so with the
/// unavailable key rather than painting an empty box.
pub fn plan_view_of(plan: &crate::execute::explain::ExplainPlan) -> PlanView {
    let tree: Vec<PlanNodeView> = plan.tree.iter().map(PlanNodeView::from_node).collect();
    let available = !tree.is_empty();
    PlanView {
        available,
        dialect: plan.dialect.clone(),
        tree,
        message_key: if available {
            String::new()
        } else {
            crate::execute::explain::KEY_EXPLAIN_UNAVAILABLE.to_string()
        },
        next: String::new(),
    }
}

/// The "no plan" view, from the same three-way decision [`explain_status`]
/// takes: a refused statement, an engine that cannot run, or an engine that
/// could run but has no connection to run against.
fn plan_unavailable(sql: &str) -> PlanView {
    let mut view = PlanView::default();
    if let Err(refusal) = crate::execute::explain::validate_live_sql(sql) {
        view.message_key = refusal.message_key.to_string();
        return view;
    }
    match crate::sidecar::resolve_engine_path(crate::sidecar::pinned_version()) {
        Ok(_) => {
            view.message_key = crate::execute::explain::KEY_EXPLAIN_UNAVAILABLE.to_string();
            // The one step that would change this outcome.
            view.next = "connect".to_string();
        }
        Err(reason) => {
            view.message_key = reason.message_key().to_string();
        }
    }
    view
}

/// The rollback plan as the page's dialog shows it (B-60).
///
/// `available: false` carries the refusal's `message_key` and its localised
/// text: a statement without a primary key, or one whose WHERE does not pin it,
/// is refused by design and no reverse SQL is invented.
#[derive(Debug, Clone, Default, Serialize, PartialEq)]
pub struct RollbackView {
    pub available: bool,
    pub kind: String,
    pub table: String,
    pub statements: Vec<String>,
    pub snapshot_sql: String,
    pub before_image: Vec<String>,
    pub notes: Vec<String>,
    pub message_key: String,
    pub message: String,
}

/// The table description a wrapper render carries: its entity projection.
///
/// A mapper or log render names no entity, so it has no column list and no
/// primary key — and [`rollback_plan_state`] refuses instead of guessing a
/// table, exactly as the `rollback-plan` command does.
fn wrapper_table_spec(context: &WrapperContext, table: &str) -> crate::core::r#gen::TableSpec {
    let columns: Vec<crate::core::r#gen::ColumnSpec> = context
        .columns
        .columns
        .iter()
        .map(|(_, column, _)| {
            let mut spec = crate::core::r#gen::ColumnSpec::new(column);
            if context.columns.primary_key.as_deref() == Some(column.as_str()) {
                spec = spec.primary_key();
            }
            spec
        })
        .collect();
    let name = if table.is_empty() {
        context.columns.table.clone()
    } else {
        table.to_string()
    };
    crate::core::r#gen::TableSpec::new(name, columns)
}

/// `preview-rollback-copy`: puts the generated rollback statements on the
/// clipboard (B-60). With no plan yet it refuses with a status line rather than
/// copying nothing.
fn rollback_copy() -> Result<(), Error> {
    let statements = preview_store()
        .rollback
        .as_ref()
        .filter(|view| view.available)
        .map(|view| view.statements.clone())
        .unwrap_or_default();
    if statements.is_empty() {
        set_status(t("view.workbench.status.rollback_refused"), false);
        return Ok(());
    }
    host::copy_to_clipboard(&statements.join(
        "
",
    ))?;
    set_status(t("view.workbench.status.rollback_copied"), false);
    Ok(())
}

/// `preview-rollback-plan`: the reverse statement(s) for the statement on screen
/// (B-60), in a dialog the page draws.
///
/// The plan comes from [`crate::core::r#gen::rollback_plan`] — the same
/// function the `rollback-plan` command uses, so the two cannot disagree. It
/// needs the table's columns and its primary key: a wrapper render carries both
/// (its entity projection), every other render carries neither and is refused
/// with a status line. **Executing** a rollback stays impossible: this plugin
/// runs no user SQL (N19).
fn rollback_plan_state() {
    let current = model();
    if !current.has_sql() {
        set_status(t("view.workbench.status.rollback_refused"), false);
        return;
    }
    let Some(context) = wrapper_context() else {
        set_status(t("view.workbench.status.rollback_no_table"), false);
        return;
    };
    let spec = wrapper_table_spec(&context, &current.table);
    let dialect = if current.dialect.is_empty() {
        configured_dialect().0
    } else {
        current.dialect.clone()
    };
    match crate::core::r#gen::rollback_plan(&current.sql, &spec, &dialect) {
        Ok(plan) => {
            let view = RollbackView {
                available: true,
                kind: match plan.kind {
                    crate::core::r#gen::RollbackKind::Insert => "insert",
                    crate::core::r#gen::RollbackKind::Update => "update",
                    crate::core::r#gen::RollbackKind::Delete => "delete",
                }
                .to_string(),
                table: plan.table.clone(),
                statements: plan.statements.clone(),
                snapshot_sql: plan.snapshot_sql.clone().unwrap_or_default(),
                before_image: plan.before_image_columns.clone(),
                notes: plan
                    .notes
                    .iter()
                    .map(|note| format!("[{}] {}", note.message_key, note.detail))
                    .collect(),
                message_key: String::new(),
                message: String::new(),
            };
            preview_store().rollback = Some(view);
            set_status(t("view.workbench.status.rollback_planned"), false);
        }
        Err(error) => {
            let key = error
                .message_key()
                .map(str::to_string)
                .unwrap_or_else(|| error.to_string());
            let message = t(&key);
            preview_store().rollback = Some(RollbackView {
                available: false,
                message_key: key.clone(),
                message: message.clone(),
                ..RollbackView::default()
            });
            set_status(
                format!(
                    "{}: [{key}] {message}",
                    t("view.workbench.status.rollback_refused")
                ),
                false,
            );
        }
    }
}

/// `preview-open-console`（D-23b 的面板侧）：把当前预览 SQL 交给「在 Query Console
/// 打开」——**只预填、不执行**。
///
/// 为什么这条 op 现在只把 SQL 放进剪贴板：平台开 Query Console 要一个数据源的
/// `sourceId`（`commands::open_query_console`），而本构建**不持有数据源**（N19），
/// 页面上也没有数据源选择器；而且现有命令自己拼 `SELECT * FROM <表>`，**不会**用
/// 预览的 SQL —— 拿它顶替「把当前预览 SQL 预填进控制台」就等于在状态行撒谎。
/// 所以这里只做能诚实做到的那一步，并说清楚下一步。L-D 的「把当前预览 SQL 在
/// Query Console 打开」命令合并后，这里换成调用它（见 registration §4）。
fn open_console_state(ctx: Option<&Invocation>) -> Result<(), Error> {
    let current = model();
    let sql = if current.has_sql() {
        current.sql.clone()
    } else {
        current.raw.clone()
    };
    if sql.trim().is_empty() {
        set_status(
            preset_text(
                "当前没有 SQL 可送到 Query Console",
                "there is no SQL to hand to the Query Console",
            ),
            false,
        );
        return Ok(());
    }
    // With an invocation: the command L-D landed (D-23b). It picks the
    // connected source the same way EXPLAIN does, refuses several with the
    // list, and calls `database_open_console` — typed in, never run.
    if let Some(ctx) = ctx {
        match crate::commands::open_preview_in_console::open_with(ctx, &sql, None) {
            Ok(text) => {
                let _ = crate::commands::common::emit_showing(&text);
                set_status(
                    preset_text(
                        "已在 Query Console 预填当前 SQL（未执行）—— 到那里确认后自行按 Run",
                        "the SQL is typed into the Query Console (NOT run) — press Run there when you are ready",
                    ),
                    false,
                );
                return Ok(());
            }
            Err(err) => {
                // No usable connection (or the host refused): say why with the
                // command's own key, and still hand the SQL over the honest
                // way — the clipboard.
                host::copy_to_clipboard(&sql)?;
                let reason = if err.key.is_empty() {
                    String::new()
                } else {
                    format!("[{}] {} · ", err.key, t(&err.key))
                };
                set_status(
                    format!(
                        "{reason}{}",
                        preset_text(
                            "已把当前 SQL 复制到剪贴板，请粘贴到 Query Console（预填后由你按 Run，本插件不执行）",
                            "the SQL is on the clipboard — paste it into a Query Console (you press Run; this plugin runs nothing)"
                        )
                    ),
                    false,
                );
                return Ok(());
            }
        }
    }
    host::copy_to_clipboard(&sql)?;
    set_status(t("view.workbench.status.console_no_source"), false);
    Ok(())
}

/// What [`explain_state`] shows: the command's three outcomes in one line, each
/// with the key a reader can act on.
fn explain_status(sql: &str) -> String {
    // 1. The gate. A refused statement never starts an engine.
    if let Err(refusal) = crate::execute::explain::validate_live_sql(sql) {
        return format!(
            "{}: [{}] {}",
            t("view.workbench.status.explain_refused"),
            refusal.message_key,
            t(refusal.message_key)
        );
    }
    // 2. Can the engine run at all? Resolving verifies the pinned digest and
    //    spawns nothing — the same probe the report describes.
    match crate::sidecar::resolve_engine_path(crate::sidecar::pinned_version()) {
        // B-62: the status line names the one step that would change this
        // outcome — a light hint, not an error: the report itself was written.
        Ok(_) => format!(
            "{} {} · {}",
            t("view.workbench.status.explain_written"),
            t("view.workbench.status.explain_no_connection"),
            t("view.workbench.plan.next_connect")
        ),
        Err(reason) => format!(
            "[{}] {} · [{}] {} · {}",
            crate::execute::explain::KEY_EXPLAIN_UNAVAILABLE,
            t(crate::execute::explain::KEY_EXPLAIN_UNAVAILABLE),
            reason.message_key(),
            t(reason.message_key()),
            t("view.workbench.status.explain_written")
        ),
    }
}

/// `ai-context` (B-01): "复制为 AI 上下文" / "（含表列名）".
///
/// Nothing leaves the machine: the packaged page has no network and this build
/// declares no network capability, so the clipboard is the whole channel.
fn copy_ai_context(message: &Value) -> Result<(), Error> {
    let idents = message
        .get("idents")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let current = model();
    if !current.has_sql() {
        set_status(t("view.workbench.status.ai_context_empty"), false);
        return Ok(());
    }
    host::copy_to_clipboard(&ai_context_text(&current, idents))?;
    set_status(
        t(if idents {
            "view.workbench.status.ai_context_copied_idents"
        } else {
            "view.workbench.status.ai_context_copied"
        }),
        false,
    );
    Ok(())
}

/// The structured block "AI 上下文" puts on the clipboard.
///
/// The statement, its dialect, kind, confidence and bound parameters are always
/// there — that is what makes the text usable. `idents` adds the identifier
/// metadata (table, statement id, source, the column list and the `<if>` /
/// `<when>` expressions); without it those lines are left out, so the block can
/// be pasted where they should not be seen.
fn ai_context_text(current: &WorkbenchModel, idents: bool) -> String {
    let mut lines = vec![
        "-- mybatis-sql preview context".to_string(),
        format!("dialect: {}", current.dialect),
        format!(
            "kind: {}",
            if current.kind.is_empty() {
                "unknown"
            } else {
                current.kind.as_str()
            }
        ),
        format!(
            "confidence: {}",
            if current.confidence.is_empty() {
                "unknown"
            } else {
                current.confidence.as_str()
            }
        ),
    ];
    if idents {
        if !current.table.is_empty() {
            lines.push(format!("table: {}", current.table));
        }
        if !current.statement.is_empty() {
            lines.push(format!("statement: {}", current.statement));
        }
        if !current.source.is_empty() {
            lines.push(format!("source: {}", current.source));
        }
        if !current.columns.is_empty() {
            lines.push(format!("columns: {}", current.columns.join(", ")));
        }
        if !current.conditions.is_empty() {
            let switches: Vec<String> = current
                .conditions
                .iter()
                .map(|condition| {
                    format!(
                        "{}={}",
                        condition.label,
                        if condition.enabled { "on" } else { "off" }
                    )
                })
                .collect();
            lines.push(format!("conditions: {}", switches.join("; ")));
        }
    }
    if !current.params.is_empty() {
        lines.push(format!("params: {}", current.params_text()));
    }
    // Two blocks, never one: an explanation (`notes`) is how final the render
    // is, a reason is what it could not render. Both keep their `[key]` lines.
    let notes = current.notes.trim();
    if !notes.is_empty() {
        lines.push("notes:".to_string());
        lines.extend(notes.lines().map(|line| format!("  {line}")));
    }
    let reason = current.reason.trim();
    if !reason.is_empty() {
        lines.push("reason:".to_string());
        lines.extend(reason.lines().map(|line| format!("  {line}")));
    }
    lines.push("sql:".to_string());
    lines.push(current.sql.clone());
    lines.join("\n")
}

/// `dml-impact` (B-01): "预估影响面".
///
/// The reference estimates affected rows by asking the database. This plugin
/// runs no SQL, so the entry reports what the text alone decides — the leading
/// keyword, whether a write is unbounded (no `WHERE`) or destructive, and the
/// write-safety rules `core::perf` fires — and says in the same line that the
/// row count needs a query. It never names a row count it does not have.
fn dml_impact_state() -> Result<(), Error> {
    let current = model();
    if !current.has_sql() {
        set_status(t("view.workbench.status.dml_empty"), false);
        return Ok(());
    }
    let (dialect_name, _) = configured_dialect();
    let report = perf::check(&current.sql, &dialect_name);
    set_status(dml_impact_text(&report), false);
    Ok(())
}

fn dml_impact_text(report: &perf::SqlCheck) -> String {
    let mut parts = vec![format!(
        "{} {}",
        t("view.workbench.status.dml_class"),
        if report.keyword.is_empty() {
            "?"
        } else {
            report.keyword.as_str()
        }
    )];
    if report.unbounded_write {
        parts.push(t("view.workbench.status.dml_unbounded"));
    }
    if report.destructive {
        parts.push(t("view.workbench.status.dml_destructive"));
    }
    if report.findings.is_empty() {
        parts.push(t("view.workbench.status.dml_no_findings"));
    } else {
        let rules: Vec<String> = report
            .findings
            .iter()
            .map(|finding| format!("{}×{}", finding.rule_id, finding.count))
            .collect();
        parts.push(format!(
            "{} {}",
            t("view.workbench.status.dml_findings"),
            rules.join(", ")
        ));
    }
    parts.push(t("view.workbench.status.dml_needs_query"));
    format!(
        "{}: {}",
        t("view.workbench.status.dml_impact"),
        parts.join(" · ")
    )
}

/// The `values` array of a `preview-params` message, as strings.
fn values_of(message: &Value) -> Vec<String> {
    message
        .get("values")
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(Value::as_str)
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default()
}

// ---------------------------------------------------------------------------
// A batch INSERT's column list (B-44)
// ---------------------------------------------------------------------------
//
// The reference lists the columns of a `<foreach>` batch insert as checkboxes in
// the parameter panel and drops an unticked one from the statement
// (`ui/SqlPreviewPanelParamPanel.kt:735`). The engine has no such switch, so this
// build recognises the shape in the SQL it was handed — and only that shape: a
// statement whose value tuples do not line up with its column list is not a
// batch insert this build can edit, and the page then draws no checkboxes rather
// than a wrong list. The rewritten statement is rebuilt from the parsed shape,
// so the spacing inside its VALUES list is normalised; the preview, Copy and
// Export all carry that same text.

/// `insert into t (a, b) values (…), (…)` taken apart.
#[derive(Debug, Clone, PartialEq)]
struct BatchInsertShape {
    /// Everything before the column list (`insert into user `).
    prefix: String,
    columns: Vec<String>,
    rows: Vec<Vec<String>>,
    /// Whatever follows the last tuple (`;`, a trailing comment).
    suffix: String,
}

/// What the page needs to draw the column checkboxes.
struct BatchView {
    columns: Vec<String>,
    rows: usize,
}

fn batch_insert_view(sql: &str) -> Option<BatchView> {
    let shape = batch_insert_shape(sql)?;
    Some(BatchView {
        columns: shape.columns,
        rows: shape.rows.len(),
    })
}

/// The index just past the quoted run that starts at `start` (`'…'`, `"…"`,
/// `` `…` ``), with a doubled quote treated as an escaped one.
fn skip_quoted(text: &str, start: usize) -> usize {
    let bytes = text.as_bytes();
    let quote = bytes[start];
    let mut index = start + 1;
    while index < bytes.len() {
        if bytes[index] == quote {
            if index + 1 < bytes.len() && bytes[index + 1] == quote {
                index += 2;
                continue;
            }
            return index + 1;
        }
        index += 1;
    }
    bytes.len()
}

/// The index of the `)` that closes the `(` at `open`, skipping quoted text.
fn matching_paren(text: &str, open: usize) -> Option<usize> {
    let bytes = text.as_bytes();
    let mut depth = 0usize;
    let mut index = open;
    while index < bytes.len() {
        match bytes[index] {
            b'\'' | b'"' | b'`' => index = skip_quoted(text, index),
            b'(' => {
                depth += 1;
                index += 1;
            }
            b')' => {
                depth = depth.saturating_sub(1);
                if depth == 0 {
                    return Some(index);
                }
                index += 1;
            }
            _ => index += 1,
        }
    }
    None
}

/// Splits a comma-separated list at top level, quote- and parenthesis-aware.
fn split_top_level(text: &str) -> Vec<String> {
    let bytes = text.as_bytes();
    let mut out: Vec<String> = Vec::new();
    let mut start = 0usize;
    let mut depth = 0usize;
    let mut index = 0usize;
    while index < bytes.len() {
        match bytes[index] {
            b'\'' | b'"' | b'`' => index = skip_quoted(text, index),
            b'(' => {
                depth += 1;
                index += 1;
            }
            b')' => {
                depth = depth.saturating_sub(1);
                index += 1;
            }
            b',' if depth == 0 => {
                out.push(text[start..index].trim().to_string());
                index += 1;
                start = index;
            }
            _ => index += 1,
        }
    }
    let tail = text[start..].trim();
    if !tail.is_empty() || !out.is_empty() {
        out.push(tail.to_string());
    }
    out
}

/// Takes a batch INSERT apart, or answers `None` for every other statement.
fn batch_insert_shape(sql: &str) -> Option<BatchInsertShape> {
    let lower = sql.to_ascii_lowercase();
    let insert_at = lower.find("insert into")?;
    let open = sql[insert_at..].find('(')? + insert_at;
    let close = matching_paren(sql, open)?;
    let columns = split_top_level(&sql[open + 1..close]);
    if columns.is_empty() || columns.iter().any(|column| column.is_empty()) {
        return None;
    }
    // `values` follows the column list.
    let after = &sql[close + 1..];
    let trimmed = after.trim_start();
    let mut cursor = close + 1 + (after.len() - trimmed.len());
    if !trimmed.get(..6)?.eq_ignore_ascii_case("values") {
        return None;
    }
    cursor += 6;
    let mut rows: Vec<Vec<String>> = Vec::new();
    loop {
        let rest = &sql[cursor..];
        let trimmed = rest.trim_start();
        cursor += rest.len() - trimmed.len();
        if !trimmed.starts_with('(') {
            break;
        }
        let tuple_close = matching_paren(sql, cursor)?;
        let cells = split_top_level(&sql[cursor + 1..tuple_close]);
        if cells.len() != columns.len() {
            return None;
        }
        rows.push(cells);
        cursor = tuple_close + 1;
        let rest = &sql[cursor..];
        let trimmed = rest.trim_start();
        cursor += rest.len() - trimmed.len();
        if !trimmed.starts_with(',') {
            break;
        }
        cursor += 1;
    }
    if rows.is_empty() {
        return None;
    }
    Some(BatchInsertShape {
        prefix: sql[..open].to_string(),
        columns,
        rows,
        suffix: sql[cursor..].to_string(),
    })
}

/// The statement with the unticked columns removed from both the column list and
/// every value tuple (B-44). A statement this build cannot read, or a selection
/// that keeps every column (or none), keeps its text unchanged.
fn apply_batch_columns(sql: &str, kept: &[String]) -> String {
    let Some(shape) = batch_insert_shape(sql) else {
        return sql.to_string();
    };
    if kept.is_empty() {
        return sql.to_string();
    }
    let indices: Vec<usize> = shape
        .columns
        .iter()
        .enumerate()
        .filter(|(_, column)| kept.iter().any(|name| name == *column))
        .map(|(index, _)| index)
        .collect();
    if indices.is_empty() || indices.len() == shape.columns.len() {
        return sql.to_string();
    }
    let columns: Vec<&str> = indices
        .iter()
        .map(|index| shape.columns[*index].as_str())
        .collect();
    let rows: Vec<String> = shape
        .rows
        .iter()
        .map(|row| {
            let cells: Vec<&str> = indices.iter().map(|index| row[*index].as_str()).collect();
            format!("({})", cells.join(", "))
        })
        .collect();
    format!(
        "{}({}) values {}{}",
        shape.prefix,
        columns.join(", "),
        rows.join(", "),
        shape.suffix
    )
}

/// `preview-batch-columns`: `{columns: [names]}` — the batch INSERT's ticked
/// columns (B-44).
///
/// The whole column list stays on the page (the host sends `batchInsert.columns`
/// from the render, not from the rewritten statement), so a column the reader
/// unticked can be ticked back: the statement is always rebuilt from
/// `batch_original`, the render as it was. Ticking none is refused — a statement
/// with no columns is not one.
fn apply_batch_columns_state(message: &Value) {
    let current = model();
    let (all, original) = {
        let store = preview_store();
        (store.batch_columns.clone(), store.batch_original.clone())
    };
    if all.is_empty() {
        return set_status(t("view.workbench.status.not_batch_insert"), false);
    }
    let wanted: Vec<String> = message
        .get("columns")
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(Value::as_str)
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default();
    let kept: Vec<String> = all
        .iter()
        .filter(|name| wanted.contains(name))
        .cloned()
        .collect();
    if kept.is_empty() {
        return set_status(t("view.workbench.status.batch_keep_one"), false);
    }
    let sql = if kept.len() == all.len() {
        original.clone()
    } else {
        apply_batch_columns(&original, &kept)
    };
    let mut store = preview_store();
    store.batch_kept = if kept.len() == all.len() {
        Vec::new()
    } else {
        kept
    };
    store.model.sql = sql;
    drop(store);
    let _ = current;
}

/// Rebinds the user's edited parameter values into the model's SQL (lane L27).
///
/// `sql` keeps its `?` placeholders; each value becomes a SQL literal — a
/// number / boolean / `null` stays bare, everything else is single-quoted with
/// `'` doubled — and `core::log`'s placeholder scanner substitutes them in
/// order (the same scanner the log panel's restoration uses, so quoting is
/// never applied twice). A parameter whose row carries a wildcard side becomes
/// a `LIKE` pattern instead ([`param_literal_like`]). The raw values stay in
/// `params` for further edits.
fn rebind_params(values: Vec<String>) {
    let current = model();
    if values.is_empty() || current.sql.trim().is_empty() {
        set_status(t("view.workbench.status.params_empty"), false);
        return;
    }
    // Bind from the render's own SQL, not from what the last edit left: the
    // placeholders are gone after the first substitution, and the page now
    // re-binds on every (debounced) keystroke — the reference re-renders the
    // statement instead, which needs the whole render context.
    let base = preview_store().sql_base.clone();
    let base = if base.trim().is_empty() {
        current.sql.clone()
    } else {
        base
    };
    let had_placeholders = base.contains('?');
    // B-42: 记下这次的值（每个参数名留最近几个），落盘推到下一个非 `params` 的 op。
    record_param_history(&current, &values);
    // A row the wrapper render marked as a fuzzy comparison is backfilled as a
    // pattern (`abc` → `'%abc'`); every other row is a plain literal. A row
    // with no metadata (a bare `?`, or more values than rows) is plain too.
    // Only the literal changes: the box keeps what the reader typed (see the
    // `params` write below), so a second edit does not stack `%`.
    let literals: Vec<String> = values
        .iter()
        .enumerate()
        .map(|(index, value)| match current.parameters.get(index) {
            Some(param) if !param.like_position.is_empty() => {
                param_literal_like(value, &param.like_position)
            }
            _ => param_literal(value),
        })
        .collect();
    let rebound = crate::core::log::restore_rendered(&base, &literals);
    // B-44: a batch INSERT's column selection is applied on top of the freshly
    // bound statement, and the un-ticked form is what "the render as it was"
    // means for the next column toggle.
    let batch = {
        let store = preview_store();
        (
            store.batch_columns.clone(),
            store.batch_row_count,
            store.batch_kept.clone(),
        )
    };
    let bound = if batch.2.is_empty() {
        rebound.clone()
    } else {
        apply_batch_columns(&rebound, &batch.2)
    };
    let mut next = current;
    next.sql = bound;
    next.params = values;
    // C06: the structured rows follow the same edit, so the page keeps the
    // names and only the values change.
    for (index, param) in next.parameters.iter_mut().enumerate() {
        let Some(value) = next.params.get(index).cloned() else {
            break;
        };
        let key = param::warning_key(param::ParamKind::parse(&param.kind), &value);
        param.warning = key.map(t).unwrap_or_default();
        param.value = value;
    }
    // `set_model` drops the document / projection and the switches, because a
    // model set by hand may come from anywhere. This is the *same* render with
    // one value written in, so the statement picker, the wrapper projection and
    // the condition checkboxes have to survive the rebind.
    let mapper = mapper_source();
    let wrapper = wrapper_context();
    let switches = preview_store().conditions.clone();
    // B-61: a value edit is the same render, so "the last render" is whatever
    // it was before the edit — `set_model` would have pushed the un-bound
    // statement into the slot.
    let previous = preview_store().previous_sql.clone();
    set_model(next);
    preview_store().previous_sql = previous;
    // `set_model` keeps the SQL it was given as the new base; put the render's
    // own SQL back so the next edit still finds its placeholders.
    preview_store().sql_base = base;
    // B-44: `set_model` re-reads the column list from the SQL it was given —
    // which may already have a column dropped. Put the render's own list, the
    // reader's selection and the un-ticked text back.
    {
        let mut store = preview_store();
        store.batch_columns = batch.0;
        store.batch_row_count = batch.1;
        store.batch_kept = batch.2;
        store.batch_original = rebound;
    }
    set_mapper_source(mapper);
    set_wrapper_context(wrapper);
    preview_store().conditions = switches;
    let status = if had_placeholders {
        t("view.workbench.status.rebound")
    } else {
        t("view.workbench.status.params_no_placeholder")
    };
    set_status(status, false);
}

// ---------------------------------------------------------------------------
// Named parameter schemes and the parameter history (B-41 / B-42)
// ---------------------------------------------------------------------------
//
// The reference keeps named schemes in `PluginSettings`
// (`ui/ParamSchemeManagerDialog.kt`, `config/PluginSettings.kt:536-557`) and the
// recent values in a session-level `ParamHistoryCache`. This platform has no
// `PropertiesComponent`, only the plugin's `host::storage` (N11: 64 MiB per
// plugin, shared with this build's SQL history), so both live there — one key
// each, the whole list in one value. One `get` reads everything and one `set`
// writes it back, because a single `host::storage::get` costs 300–400 ms on
// Windows (docs/能力档.md R3) and a parameter box fires on every keystroke.
// The process keeps a copy, so a state push never touches storage.
//
// Quotas and counts (chosen here; the reason is N11's 64 MiB):
//   * at most 20 schemes, each ≤ 8 KB encoded — 20 × 8 KB = 160 KB, 0.25 % of
//     the budget and far below the history snapshots' own 10 × 512 KB;
//   * at most 8 recent values per parameter name, at most 100 names, the whole
//     history ≤ 64 KB — a value is a few dozen bytes, so a full history is
//     around 100 KB at worst.
// A full or refused store is never silent: hitting the scheme cap, an
// over-sized scheme and a `storage::set` the host refuses each say so on the
// status line, the one place this panel gives feedback.

/// Storage keys (one value holds the whole list, see the note above).
const PRESET_KEY: &str = "preview.presets.v1";
const PARAM_HISTORY_KEY: &str = "preview.param_history.v1";
/// Named schemes at most.
const PRESET_MAX: usize = 20;
/// One scheme's encoded size at most.
const PRESET_MAX_BYTES: usize = 8 * 1024;
/// Recent values kept per parameter name.
const PARAM_HISTORY_PER_NAME: usize = 8;
/// Parameter names the history keeps at most.
const PARAM_HISTORY_MAX_NAMES: usize = 100;
/// The whole history's encoded size at most.
const PARAM_HISTORY_MAX_BYTES: usize = 64 * 1024;

/// One named parameter scheme (B-41).
///
/// `method_key` is the statement the scheme is bound to (see
/// [`preset_method_key`]); empty means "not bound" and the scheme is then only
/// applied by hand.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ParamPreset {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub values: Vec<String>,
    #[serde(default)]
    pub method_key: String,
}

/// The stored shape of the scheme list.
#[derive(Debug, Default, Serialize, Deserialize)]
struct PresetFile {
    #[serde(default)]
    presets: Vec<ParamPreset>,
}

/// The stored shape of the parameter history: name → recent values, newest
/// first.
#[derive(Debug, Default, Serialize, Deserialize)]
struct HistoryFile {
    #[serde(default)]
    names: BTreeMap<String, Vec<String>>,
}

/// The in-process copy of both, plus what is still waiting to be written.
#[derive(Debug, Default)]
struct ParamMemo {
    presets: Vec<ParamPreset>,
    history: BTreeMap<String, Vec<String>>,
    /// Names recorded this session, newest first: the eviction order when the
    /// name cap is reached. A value read back from storage carries no order, so
    /// after a restart the names outside this list go first — they are the ones
    /// this session has not touched.
    recent_names: Vec<String>,
    /// `false` until storage was read once (the first use, never a state push
    /// that merely paints the panel).
    loaded: bool,
    /// A value was recorded and not yet written back.
    history_dirty: bool,
}

static PARAM_MEMO: OnceLock<Mutex<ParamMemo>> = OnceLock::new();

fn param_memo() -> MutexGuard<'static, ParamMemo> {
    PARAM_MEMO
        .get_or_init(|| Mutex::new(ParamMemo::default()))
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// Forgets the in-process copy (tests only): a `MockHost`'s storage is per
/// install, so a cached list would otherwise carry one test's schemes into the
/// next.
#[cfg(test)]
fn forget_param_memo() {
    let mut memo = param_memo();
    *memo = ParamMemo::default();
}

/// Reads both keys once. A storage the host refuses — or a value that is not
/// this shape — answers "nothing stored yet", never an error the panel would
/// have to draw: the reader has no way to act on it.
fn ensure_param_memo(memo: &mut ParamMemo) {
    if memo.loaded {
        return;
    }
    memo.loaded = true;
    memo.presets = host::storage::get(PRESET_KEY)
        .ok()
        .flatten()
        .and_then(|text| serde_json::from_str::<PresetFile>(&text).ok())
        .map(|file| file.presets)
        .unwrap_or_default();
    memo.history = host::storage::get(PARAM_HISTORY_KEY)
        .ok()
        .flatten()
        .and_then(|text| serde_json::from_str::<HistoryFile>(&text).ok())
        .map(|file| file.names)
        .unwrap_or_default();
}

/// The schemes and the history as the page draws them — from memory, so a
/// state push costs nothing.
fn param_payload() -> (Vec<ParamPreset>, BTreeMap<String, Vec<String>>) {
    let mut memo = param_memo();
    ensure_param_memo(&mut memo);
    (memo.presets.clone(), memo.history.clone())
}

/// The key a scheme binds to (B-41).
///
/// The reference binds a scheme to a method (`namespace + id`, or file + line).
/// A render here names the file only when it came from one — `render_input`
/// stores the statement id in `source`, `load_file_state` overwrites it with
/// the path — so the key is `path#statement` and nothing else: two unrelated
/// mappers whose statements share an id must not share a scheme. A wrapper
/// chain has no file at all; its entity table is the closest stable identity
/// the render carries, so that is the key. A render that names neither (typed
/// inline SQL, a log row) has no key, and a scheme saved there is never bound
/// — it is applied by hand.
fn preset_method_key(model: &WorkbenchModel) -> String {
    if !model.statement.is_empty() && !model.source.is_empty() && model.source != model.statement {
        return format!("{}#{}", model.source, model.statement);
    }
    if model.kind == KIND_WRAPPER && !model.table.is_empty() {
        return format!("wrapper:{}", model.table);
    }
    String::new()
}

/// A module-local status sentence: the panel still has to say something in the
/// host's language for the three `open_console_state` outcomes lane L-F did not
/// register a key for (no SQL to hand over, the typed-in success line, and the
/// clipboard fallback after a refused console). Everything lane R-E registered
/// goes through `t()`; this helper is the remainder, not the rule.
fn preset_text(chinese: &str, english: &str) -> String {
    if crate::i18n::is_chinese() {
        chinese.to_string()
    } else {
        english.to_string()
    }
}

/// The same for the share report's own section headings (B-45): the report
/// document is built here, and its remaining headings — the report title,
/// 「诊断信息」, 「性能建议」, 「来源」 and 「表」 — have no `i18n` key yet (lane
/// L-F registered the dialog's labels, not the document's). The three that do
/// have one (dialect / confidence / parameters) call `t()` directly.
fn share_text_of(chinese: &str, english: &str) -> String {
    preset_text(chinese, english)
}

/// HTML-escapes one text for the share report.
fn share_escape_html(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

/// Escapes one cell of the Markdown share table: a newline becomes `<br>`, a
/// pipe and a backtick are escaped, and a backslash goes first so the escapes
/// themselves are not doubled (the reference's `escapeForMdTable`).
fn share_escape_table(text: &str) -> String {
    text.replace('\\', "\\\\")
        .replace('`', "\\`")
        .replace('|', "\\|")
        .replace("\r\n", "<br>")
        .replace(['\n', '\r'], "<br>")
}

/// The id of a new scheme: the highest `p<n>` in use plus one, so ids stay
/// stable across a rename and a deletion never renumbers a neighbour.
fn next_preset_id(presets: &[ParamPreset]) -> String {
    let mut max = 0usize;
    for preset in presets {
        if let Some(rest) = preset.id.strip_prefix('p')
            && let Ok(number) = rest.parse::<usize>()
            && number > max
        {
            max = number;
        }
    }
    format!("p{}", max + 1)
}

/// Writes the scheme list back. A refused write is reported, never swallowed:
/// the reader has just named a scheme and would otherwise lose it silently.
fn store_presets(memo: &mut ParamMemo, presets: Vec<ParamPreset>) -> bool {
    let encoded = serde_json::to_string(&PresetFile { presets }).unwrap_or_default();
    match host::storage::set(PRESET_KEY, &encoded) {
        Ok(()) => {
            memo.presets = serde_json::from_str::<PresetFile>(&encoded)
                .map(|file| file.presets)
                .unwrap_or_default();
            true
        }
        Err(_) => {
            set_status(t("view.workbench.status.preset_storage_refused"), false);
            false
        }
    }
}

/// `preview-preset-save`: `{name, values, bind}` — stores the reader's current
/// values under `name`, replacing a scheme of the same name. `bind` also binds
/// it to the statement on screen (the reference's "绑定到当前方法").
fn save_preset(message: &Value) {
    let name = message
        .get("name")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim()
        .to_string();
    if name.is_empty() {
        return set_status(t("view.workbench.status.preset_name_required"), false);
    }
    let values = values_of(message);
    if values.iter().all(|value| value.trim().is_empty()) {
        return set_status(t("view.workbench.status.preset_no_values"), false);
    }
    // The key is read off the model before the memo lock: the store and the
    // memo are two locks, and one order keeps them from deadlocking.
    let bind = message
        .get("bind")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let key = if bind {
        preset_method_key(&model())
    } else {
        String::new()
    };
    let mut memo = param_memo();
    ensure_param_memo(&mut memo);
    let mut presets = memo.presets.clone();
    match presets.iter().position(|preset| preset.name == name) {
        Some(index) => {
            presets[index].values = values;
            if bind {
                presets[index].method_key = key;
            }
        }
        None => {
            if presets.len() >= PRESET_MAX {
                drop(memo);
                return set_status(
                    t("view.workbench.status.preset_full").replace("{0}", &PRESET_MAX.to_string()),
                    false,
                );
            }
            let preset = ParamPreset {
                id: next_preset_id(&presets),
                name: name.clone(),
                values,
                method_key: key,
            };
            let size = serde_json::to_string(&preset)
                .map(|text| text.len())
                .unwrap_or(0);
            if size > PRESET_MAX_BYTES {
                drop(memo);
                return set_status(
                    t("view.workbench.status.preset_too_large")
                        .replace("{0}", &PRESET_MAX_BYTES.to_string()),
                    false,
                );
            }
            presets.push(preset);
        }
    }
    if store_presets(&mut memo, presets) {
        drop(memo);
        set_status(
            t("view.workbench.status.preset_saved").replace("{0}", &name),
            false,
        );
    }
}

/// `preview-preset-apply`: `{id}` — writes the scheme's values into the
/// parameter boxes and re-binds the statement, exactly as if the reader had
/// typed them.
fn apply_preset(message: &Value) {
    let id = message.get("id").and_then(Value::as_str).unwrap_or("");
    let preset = {
        let mut memo = param_memo();
        ensure_param_memo(&mut memo);
        memo.presets.iter().find(|preset| preset.id == id).cloned()
    };
    let Some(preset) = preset else {
        return set_status(t("view.workbench.status.preset_missing"), false);
    };
    // Aligned to the rows on screen: a scheme with fewer values leaves the rest
    // empty rather than shifting them, one with more is cut.
    let current = model();
    let rows = current.parameters.len().max(current.params.len());
    let mut values = Vec::with_capacity(rows);
    for index in 0..rows {
        values.push(preset.values.get(index).cloned().unwrap_or_default());
    }
    if values.is_empty() {
        return set_status(t("view.workbench.status.preset_no_rows"), false);
    }
    rebind_params(values);
    set_status(
        t("view.workbench.status.preset_applied").replace("{0}", &preset.name),
        false,
    );
}

/// `preview-preset-rename`: `{id, name}`.
fn rename_preset(message: &Value) {
    let id = message.get("id").and_then(Value::as_str).unwrap_or("");
    let name = message
        .get("name")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim()
        .to_string();
    if name.is_empty() {
        return set_status(t("view.workbench.status.preset_name_required"), false);
    }
    let mut memo = param_memo();
    ensure_param_memo(&mut memo);
    let mut presets = memo.presets.clone();
    if presets
        .iter()
        .any(|preset| preset.id != id && preset.name == name)
    {
        drop(memo);
        return set_status(
            t("view.workbench.status.preset_duplicate").replace("{0}", &name),
            false,
        );
    }
    let Some(target) = presets.iter_mut().find(|preset| preset.id == id) else {
        drop(memo);
        return set_status(t("view.workbench.status.preset_missing"), false);
    };
    target.name = name.clone();
    if store_presets(&mut memo, presets) {
        drop(memo);
        set_status(
            t("view.workbench.status.preset_renamed").replace("{0}", &name),
            false,
        );
    }
}

/// `preview-preset-delete`: `{id}`.
fn delete_preset(message: &Value) {
    let id = message.get("id").and_then(Value::as_str).unwrap_or("");
    let mut memo = param_memo();
    ensure_param_memo(&mut memo);
    let mut presets = memo.presets.clone();
    let before = presets.len();
    presets.retain(|preset| preset.id != id);
    if presets.len() == before {
        drop(memo);
        return set_status(t("view.workbench.status.preset_missing"), false);
    }
    if store_presets(&mut memo, presets) {
        drop(memo);
        set_status(t("view.workbench.status.preset_deleted"), false);
    }
}

/// `preview-preset-bind`: `{id, bind}` — binds the scheme to the statement on
/// screen, or clears the binding.
fn bind_preset(message: &Value) {
    let id = message.get("id").and_then(Value::as_str).unwrap_or("");
    let bind = message.get("bind").and_then(Value::as_bool).unwrap_or(true);
    let key = if bind {
        preset_method_key(&model())
    } else {
        String::new()
    };
    if bind && key.is_empty() {
        return set_status(t("view.workbench.status.preset_no_method"), false);
    }
    let mut memo = param_memo();
    ensure_param_memo(&mut memo);
    let mut presets = memo.presets.clone();
    let Some(target) = presets.iter_mut().find(|preset| preset.id == id) else {
        drop(memo);
        return set_status(t("view.workbench.status.preset_missing"), false);
    };
    target.method_key = key;
    if store_presets(&mut memo, presets) {
        drop(memo);
        set_status(
            if bind {
                t("view.workbench.status.preset_bound")
            } else {
                t("view.workbench.status.preset_unbound")
            },
            false,
        );
    }
}

/// Records the values the reader typed (B-42): newest first, one entry per
/// distinct value, capped per name and in the number of names.
///
/// The write is deferred ([`flush_param_history`]): a parameter box fires on
/// every debounce, and one `host::storage::set` per keystroke burst would cost
/// more than the panel's whole render.
fn record_param_history(model: &WorkbenchModel, values: &[String]) {
    let mut memo = param_memo();
    ensure_param_memo(&mut memo);
    let mut changed = false;
    for (index, value) in values.iter().enumerate() {
        let trimmed = value.trim();
        if trimmed.is_empty() {
            continue;
        }
        // The row's own name when the render knows it (`#{}` property), the
        // ordinal otherwise — a bare `?` still gets a history.
        let name = model
            .parameters
            .get(index)
            .map(|param| param.name.clone())
            .filter(|name| !name.is_empty())
            .unwrap_or_else(|| format!("#{}", index + 1));
        let entry = memo.history.entry(name.clone()).or_default();
        let before = entry.clone();
        entry.retain(|known| known != trimmed);
        entry.insert(0, trimmed.to_string());
        entry.truncate(PARAM_HISTORY_PER_NAME);
        if *entry != before {
            changed = true;
        }
        memo.recent_names.retain(|known| known != &name);
        memo.recent_names.insert(0, name);
    }
    if memo.recent_names.len() > PARAM_HISTORY_MAX_NAMES {
        memo.recent_names.truncate(PARAM_HISTORY_MAX_NAMES);
    }
    // Names outside this session's list go first: nothing has touched them.
    while memo.history.len() > PARAM_HISTORY_MAX_NAMES {
        let victim = memo
            .history
            .keys()
            .find(|name| !memo.recent_names.contains(name))
            .cloned()
            .or_else(|| memo.recent_names.last().cloned());
        let Some(victim) = victim else { break };
        memo.history.remove(&victim);
        memo.recent_names.retain(|known| known != &victim);
    }
    if changed {
        memo.history_dirty = true;
    }
}

/// Writes the parameter history when a value changed since the last write.
///
/// Called at the head of every op that is not `params`, so a burst of edits
/// costs one write. Over the byte cap the oldest names are dropped until the
/// value fits — the cap is the quota, and dropping is how a quota is kept.
fn flush_param_history() {
    let mut memo = param_memo();
    if !memo.history_dirty {
        return;
    }
    memo.history_dirty = false;
    loop {
        let encoded = serde_json::to_string(&HistoryFile {
            names: memo.history.clone(),
        })
        .unwrap_or_default();
        if encoded.len() <= PARAM_HISTORY_MAX_BYTES || memo.history.is_empty() {
            let _ = host::storage::set(PARAM_HISTORY_KEY, &encoded);
            return;
        }
        let victim = memo
            .recent_names
            .last()
            .cloned()
            .or_else(|| memo.history.keys().next().cloned());
        let Some(victim) = victim else { return };
        memo.history.remove(&victim);
        memo.recent_names.retain(|known| known != &victim);
    }
}

/// One user-typed parameter value as a SQL literal.
fn param_literal(value: &str) -> String {
    let trimmed = value.trim();
    if trimmed.eq_ignore_ascii_case("null") {
        return "NULL".to_string();
    }
    if is_number(trimmed)
        || trimmed.eq_ignore_ascii_case("true")
        || trimmed.eq_ignore_ascii_case("false")
    {
        return trimmed.to_string();
    }
    let mut out = String::with_capacity(trimmed.len() + 2);
    out.push('\'');
    for ch in trimmed.chars() {
        if ch == '\'' {
            out.push_str("''");
        } else {
            out.push(ch);
        }
    }
    out.push('\'');
    out
}

/// One user-typed value as a `LIKE` pattern literal — the reference's
/// `renderParamValue` with a `ParamHint.likePosition` attached.
///
/// The reader types the bare value (`abc`) and the wildcard is added here, on
/// the side the chain's operator asked for: `left` → `'%abc'`, `right` →
/// `'abc%'`, `anywhere` → `'%abc%'`. The rules apply in this order:
///
/// 1. an empty (or blank) box keeps its `?`. A `'%%'` would be a different
///    query — it matches every row — while the placeholder is exactly what
///    "not typed yet" means;
/// 2. a value that is already wrapped in one matching pair of `'…'` / `"…"`
///    is unwrapped first (the reference's `PreQuotedLiteral`), so pasting
///    `'abc'` gives `'%abc'` and not `'%'''abc'''%'`;
/// 3. `'` is doubled like in every other literal (rule 3 runs on the
///    unwrapped text, so the outer quotes are not escaped as data);
/// 4. the pattern is always single-quoted.
///
/// An empty or unknown `side` means "not a fuzzy comparison" and falls back to
/// [`param_literal`]; the caller decides that case, this function never guesses
/// a side.
fn param_literal_like(value: &str, side: &str) -> String {
    let trimmed = value.trim();
    if trimmed.is_empty() {
        return "?".to_string();
    }
    let inner = strip_quote_pair(trimmed);
    if inner.trim().is_empty() {
        // A pre-quoted empty pair (`''`) is still "nothing typed": the same
        // `'%%'` that rule 1 refuses to produce.
        return "?".to_string();
    }
    let mut escaped = String::with_capacity(inner.len() + 2);
    for ch in inner.chars() {
        if ch == '\'' {
            escaped.push_str("''");
        } else {
            escaped.push(ch);
        }
    }
    let pattern = match side {
        "left" => format!("%{escaped}"),
        "right" => format!("{escaped}%"),
        "anywhere" => format!("%{escaped}%"),
        _ => return param_literal(trimmed),
    };
    format!("'{pattern}'")
}

/// The text inside one matching pair of `'…'` / `"…"` quotes, or `text`
/// unchanged.
///
/// Only a pair wrapping the whole string counts (`'abc'`); a quote that appears
/// on one side only (`'abc`) or in the middle (`a'b`) is data and stays.
fn strip_quote_pair(text: &str) -> &str {
    for quote in ['\'', '"'] {
        if text.len() >= 2 && text.starts_with(quote) && text.ends_with(quote) {
            // Both ends are one ASCII byte, so the slice is on char boundaries.
            return &text[1..text.len() - 1];
        }
    }
    text
}

/// `true` for a decimal number (optional sign, at most one dot, at least one
/// digit); anything else is a string literal.
fn is_number(text: &str) -> bool {
    let bytes = text.as_bytes();
    let mut index = 0;
    if bytes
        .first()
        .is_some_and(|byte| *byte == b'+' || *byte == b'-')
    {
        index = 1;
    }
    let rest = &bytes[index..];
    if rest.is_empty() {
        return false;
    }
    let mut dots = 0;
    let mut digits = 0;
    for byte in rest {
        match byte {
            b'0'..=b'9' => digits += 1,
            b'.' => {
                dots += 1;
                if dots > 1 {
                    return false;
                }
            }
            _ => return false,
        }
    }
    digits > 0
}

/// Lists the project's SQL and mapper XML files and lets the user pick one.
///
/// The SDK has no file-open dialog (only `pick` over a list and
/// `pick_directory`), and `host::open_editors` would need `editor.read`, which
/// this plugin does not declare — so "load from file" is a project-file picker.
fn load_file_state() -> Result<(), Error> {
    let projects = match host::projects() {
        Ok(projects) => projects,
        Err(error) => {
            set_status(
                t("view.workbench.status.load_no_project").replace("{0}", &error.to_string()),
                false,
            );
            return Ok(());
        }
    };
    let Some(project) = projects.first() else {
        set_status(
            t("view.workbench.status.load_no_project").replace("{0}", ""),
            false,
        );
        return Ok(());
    };

    let mut paths: Vec<String> = Vec::new();
    for glob in ["**/*.xml", "**/*.sql"] {
        match project.find_files(glob, PICK_LIMIT) {
            Ok(found) => paths.extend(found),
            Err(error) => {
                set_status(
                    t("view.workbench.status.load_failed")
                        .replace("{0}", glob)
                        .replace("{1}", &error.to_string()),
                    false,
                );
                return Ok(());
            }
        }
    }
    paths.sort();
    paths.dedup();
    if paths.is_empty() {
        set_status(t("view.workbench.status.load_no_files"), false);
        return Ok(());
    }

    let items: Vec<PickItem> = paths.iter().map(|path| PickItem::new(path, path)).collect();
    let chosen = match host::pick(&t("view.workbench.load_file.title"), &items) {
        Ok(chosen) => chosen,
        Err(error) => {
            set_status(error.to_string(), false);
            return Ok(());
        }
    };
    // Cancelled: the previous state stays as it was.
    let Some(path) = chosen else {
        return Ok(());
    };

    let text = match project.read_file(&path) {
        Ok(text) => text,
        Err(error) => {
            set_status(
                t("view.workbench.status.load_failed")
                    .replace("{0}", &path)
                    .replace("{1}", &error.to_string()),
                false,
            );
            return Ok(());
        }
    };
    let (dialect_name, _) = configured_dialect();
    // A loaded file is a new document: its conditions start at their defaults.
    forget_conditions();
    let mut next = render_input(&text, kind_from_path(&path), &dialect_name);
    next.dialect = dialect_name;
    next.source = path.clone();
    // W43: a picked project file is an editor source — the reader already has
    // the path in front of them, so the meta row shows no path cell.
    next.origin = ORIGIN_EDITOR.to_string();
    // Lane L45: a loaded mapper file keeps its document for the statement
    // picker; a loaded .sql file has nothing to switch between.
    let mapper = (next.kind == KIND_XML).then(|| text.clone());
    let effective = condition_switches(&next);
    set_model(next);
    set_mapper_source(mapper);
    preview_store().conditions = effective;
    set_status(
        t("view.workbench.status.loaded").replace("{0}", &path),
        true,
    );
    Ok(())
}

fn kind_from_path(path: &str) -> &'static str {
    if path.to_ascii_lowercase().ends_with(".xml") {
        KIND_XML
    } else {
        KIND_SQL
    }
}

fn status_for(current: &WorkbenchModel) -> String {
    if current.raw.trim().is_empty() && current.sql.trim().is_empty() {
        return t("view.workbench.status.empty");
    }
    match current.confidence.as_str() {
        "unresolved" => t("view.workbench.status.unresolved"),
        "partial" => t("view.workbench.status.partial"),
        _ => {
            let kind = if current.kind == KIND_XML {
                t("view.workbench.kind.xml")
            } else {
                t("view.workbench.kind.sql")
            };
            t("view.workbench.status.resolved")
                .replace("{0}", &kind)
                .replace("{1}", &current.params.len().to_string())
        }
    }
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

/// Serialises tests that read or write the process-wide model: the `commands`
/// tests load logs and open the workbench too, and one lock per panel keeps a
/// parallel test from observing the other's state.
#[cfg(test)]
pub(crate) fn test_store_lock() -> super::StateLockGuard {
    super::test_state_lock()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::commands::common;
    use openidea_plugin::mock::MockHost;

    fn test_host() -> (MockHost, super::super::StateLockGuard) {
        let guard = test_store_lock();
        let host = MockHost::install();
        clear();
        note_page_tab();
        // A fresh store: the status and the one-shot flag from another test
        // must not leak into this one.
        let mut store = preview_store();
        store.status.clear();
        store.replace_input = false;
        store.handoff = false;
        // Lane L45: the display switches are process-wide too, so a test that
        // toggled them must not decide the next test's starting state.
        store.display = DisplayPrefs::default();
        // A wrapper render keeps its projection beside the model; a leaked one
        // would make a later `preview-conditions` op take the wrapper branch.
        store.wrapper = None;
        drop(store);
        // B-41 / B-42: the scheme and history cache is process-wide, and this
        // test's storage is a fresh one — a cached list would be another test's.
        forget_param_memo();
        (host, guard)
    }

    fn sample() -> WorkbenchModel {
        WorkbenchModel {
            sql: "SELECT id, name FROM \"user\" WHERE id = 1".to_string(),
            params: vec!["1".to_string()],
            dialect: "MySQL".to_string(),
            confidence: "exact".to_string(),
            source: "UserMapper.xml#findById".to_string(),
            raw: "SELECT id, name FROM \"user\" WHERE id = 1".to_string(),
            ..WorkbenchModel::default()
        }
    }

    fn send(value: Value) {
        handle_preview_message(&value).expect("the op is answered");
    }

    /// The `tabs.preview` object the log panel would carry.
    fn tab() -> Value {
        preview_tab()
    }

    /// XML text nodes leave runs of whitespace in the rendered SQL.
    fn compact(text: &str) -> String {
        text.split_whitespace().collect::<Vec<_>>().join(" ")
    }

    #[test]
    fn model_round_trips_through_json() {
        let model = sample();
        let json = serde_json::to_string(&model).unwrap();
        let decoded: WorkbenchModel = serde_json::from_str(&json).unwrap();
        assert_eq!(decoded, model);
    }

    #[test]
    fn switching_dialects_changes_the_display_fields() {
        let mut model = sample();
        let mysql = model.dialect_display().expect("MySQL is a known dialect");
        assert_eq!(mysql.quote_open, "`");
        assert_eq!(mysql.keyword_case, "Upper");

        assert!(model.with_dialect("PostgreSQL"));
        let pg = model
            .dialect_display()
            .expect("PostgreSQL is a known dialect");
        assert_eq!(pg.quote_open, "\"");
        assert_eq!(pg.pagination, "Pg");
        assert_ne!(pg, mysql);

        assert!(
            !model.with_dialect("NoSuchDb"),
            "unknown dialects are rejected"
        );
        assert_eq!(model.dialect, "PostgreSQL");
    }

    #[test]
    fn copy_text_is_the_executable_sql() {
        // No comments in the sample: Copy hands the statement over verbatim.
        let model = sample();
        assert_eq!(model.copy_text(), model.sql);
    }

    #[test]
    fn copy_text_strips_comments_like_the_reference() {
        // The reference's Copy button runs `SqlCommentStripper`: line and block
        // comments go, comment-only lines disappear, trailing blanks are
        // trimmed. A copied statement must be the one that runs.
        let mut model = sample();
        model.sql = "SELECT id, -- the key\n       name /* display */\nFROM t\n-- trailing note\nWHERE id = 1".to_string();
        assert_eq!(
            model.copy_text(),
            "SELECT id,\n       name\nFROM t\nWHERE id = 1"
        );
    }

    #[test]
    fn copy_text_keeps_comment_markers_inside_quoted_spans() {
        let mut model = sample();
        model.sql =
            "SELECT '-- not a comment', \"/* nor this */\", `--x` FROM t -- real\n".to_string();
        assert_eq!(
            model.copy_text(),
            "SELECT '-- not a comment', \"/* nor this */\", `--x` FROM t\n"
        );
    }

    #[test]
    fn export_text_is_the_statement_formatted_for_the_dialect() {
        // Formatting now reads `render.sqlCase` / `render.indentWidth`, so the
        // host has to exist even though this test only formats one statement.
        let (_host, _guard) = test_host();
        let model = sample();
        let found = dialect::by_name("MySQL").expect("MySQL");
        assert_eq!(model.export_text(), format::format(&model.sql, found));
    }

    #[test]
    fn formatting_follows_the_sql_case_and_indent_width_settings() {
        let (host, _guard) = test_host();
        let sample_model = WorkbenchModel::new(
            "select id,name from t where a=1 and b=2",
            Vec::new(),
            "MySQL",
        );
        // The two rows start at the values the formatter's own layout declares:
        // upper-case keywords and a four-space step.
        assert_eq!(
            sample_model.export_text(),
            "SELECT\n    id,\n    name\nFROM t\nWHERE a = 1\n    AND b = 2"
        );
        host.set_setting("render.sqlCase", "\"lower\"");
        host.set_setting("render.indentWidth", "2");
        let expected = "select\n  id,\n  name\nfrom t\nwhere a = 1\n  and b = 2";
        assert_eq!(sample_model.export_text(), expected);
        // The preview's formatted tab and the page's Format button are the same
        // two settings: one formatter, one answer.
        set_model(sample_model);
        assert_eq!(tab()["model"]["tabs"]["formatted"], expected);
        send(json!({
            "op": "preview-format",
            "text": "select id,name from t where a=1 and b=2",
        }));
        assert_eq!(model().sql, expected);
    }

    #[test]
    fn the_preview_tab_carries_the_model_labels_and_read_only_dialect() {
        let (_host, _guard) = test_host();
        set_model(sample());
        let tab = tab();
        assert_eq!(tab["model"]["sql"], sample().sql);
        assert_eq!(tab["model"]["tabs"]["raw"], sample().raw);
        assert!(tab["model"]["tabs"]["formatted"].is_string());
        assert_eq!(tab["model"]["tabs"]["columns"], "");
        assert!(tab["labels"]["hintInput"].as_str().is_some());
        assert!(tab["labels"]["columnsEmpty"].as_str().is_some());
        assert!(tab["dialect"]["capabilities"].is_string());
        assert_eq!(tab["dialect"]["isDefault"], true);
        assert_eq!(tab["replaceInput"], false);
        assert_eq!(tab["status"]["text"], "");
    }

    #[test]
    fn a_ready_message_fills_the_input_from_a_statement_only_model() {
        let (_host, _guard) = test_host();
        // `commands::open_workbench` sets only `sql`; the input pane still has
        // to start from it instead of an empty box.
        let mut current = WorkbenchModel::new("select 1", Vec::new(), "MySQL");
        current.confidence = "exact".to_string();
        set_model(current);
        send(json!({ "op": "preview-ready" }));
        let state = tab();
        assert_eq!(state["replaceInput"], true);
        assert_eq!(state["model"]["tabs"]["raw"], "select 1");
        // The flag is one-shot: the next push (a filter, a capture refresh)
        // leaves what the user typed alone.
        assert_eq!(tab()["replaceInput"], false);
    }

    #[test]
    fn render_asks_the_page_to_replace_the_input() {
        let (_host, _guard) = test_host();
        send(json!({ "op": "preview-render", "text": "select 2" }));
        let tab = tab();
        assert_eq!(tab["replaceInput"], true);
        assert_eq!(tab["model"]["tabs"]["sql"], "select 2");
    }

    #[test]
    fn copy_and_export_leave_the_typed_input_alone() {
        let (_host, _guard) = test_host();
        set_model(sample());
        for op in ["preview-copy", "preview-export"] {
            send(json!({ "op": op }));
            assert_eq!(tab()["replaceInput"], false, "op {op}");
        }
    }

    #[test]
    fn rendering_plain_sql_is_exact_and_keeps_the_text_verbatim() {
        let (_host, _guard) = test_host();
        let text = "select id from user where id = ?\n";
        send(json!({ "op": "preview-render", "text": text, "kind": "sql" }));
        let current = model();
        assert_eq!(current.kind, KIND_SQL);
        assert_eq!(current.confidence, "exact");
        assert_eq!(current.raw, text, "the raw tab keeps the input verbatim");
        assert_eq!(current.sql, "select id from user where id = ?");
        assert!(current.reason.is_empty());
        let tab = tab();
        assert_eq!(
            tab["model"]["tabs"]["sql"],
            "select id from user where id = ?"
        );
        assert_eq!(tab["model"]["tabs"]["raw"], text);
    }

    /// The entity the wrapper tests index; every column is declared with
    /// `@TableField`, so a render of a mapped field can be `exact`.
    const PANEL_ENTITY: &str = r#"
@TableName("sys_user")
public class User {
    @TableId("id")
    private Long id;

    @TableField("status")
    private String status;
}
"#;

    fn panel_symbol(name: &str, path: &str) -> openidea_plugin::SymbolInfo {
        openidea_plugin::SymbolInfo {
            name: name.to_string(),
            kind: "class".to_string(),
            container: None,
            location: openidea_plugin::Location {
                path: path.to_string(),
                range: openidea_plugin::Range::default(),
            },
        }
    }

    #[test]
    fn detect_kind_separates_a_statement_a_mapper_and_java_wrapper_code() {
        assert_eq!(detect_kind("select 1"), KIND_SQL);
        assert_eq!(detect_kind("<mapper namespace=\"a\"/>"), KIND_XML);
        assert_eq!(
            detect_kind("new LambdaQueryWrapper<User>().eq(User::getAge, 30)"),
            KIND_WRAPPER
        );
        assert_eq!(detect_kind("wrapper.eq(User::getAge, 30)"), KIND_WRAPPER);
        // Shape is not a signal: both are statements.
        assert_eq!(detect_kind("SELECT * FROM t WHERE id IN (1, 2)"), KIND_SQL);
        assert_eq!(detect_kind("SELECT '1'::int"), KIND_SQL);
    }

    /// The defect this lane fixes, end to end through the panel's op:
    /// `new LambdaQueryWrapper<User>().eq(...)` pasted into the input box was
    /// echoed back as `sql` and stamped `confidence = 精确`.
    ///
    /// Without a window there is no project index, so the honest answer is
    /// `unresolved` with the "this is Java wrapper code" reason — never `exact`
    /// and never the Java text in the SQL tab.
    #[test]
    fn a_pasted_wrapper_chain_is_never_reported_as_exact_sql() {
        let (_host, _guard) = test_host();
        let chain =
            r#"new LambdaQueryWrapper<User>().eq(User::getAge, 30).like(User::getUsername, "ann")"#;
        send(json!({ "op": "preview-render", "text": chain, "kind": "" }));
        let current = model();
        assert_eq!(current.kind, KIND_WRAPPER);
        assert_eq!(current.confidence, "unresolved", "{}", current.reason);
        assert!(
            current.sql.trim().is_empty(),
            "no SQL is invented: {:?}",
            current.sql
        );
        assert_eq!(
            current.raw, chain,
            "the raw tab still shows what was pasted"
        );
        assert!(
            current.reason.contains(sources::KEY_FRAGMENT_INPUT),
            "the reason names the Java fragment: {}",
            current.reason
        );
        // The old defect, checked from the payload the page reads: the SQL tab
        // must not be the Java text and the badge must not be the exact one.
        let state = tab();
        assert_ne!(state["model"]["tabs"]["sql"], chain);
        assert_eq!(state["model"]["confidence"], "unresolved");
        assert_eq!(
            state["status"]["text"],
            t("view.workbench.status.unresolved")
        );
    }

    /// The A path: when the panel runs inside a window and the project index
    /// holds the entity, the chain is rendered by the same analysis
    /// `preview-sql` uses — not refused.
    #[test]
    fn a_pasted_wrapper_chain_renders_when_the_project_resolves_the_entity() {
        let (host, _guard) = test_host();
        host.add_file("/project/entity/User.java", PANEL_ENTITY);
        host.set_symbols(
            "/project",
            vec![panel_symbol("User", "/project/entity/User.java")],
        );
        let chain = r#"new LambdaQueryWrapper<User>().eq(User::getStatus, "A")"#;
        handle_preview_message_with(
            &json!({ "op": "preview-render", "text": chain, "kind": "" }),
            Some(&host.invocation()),
        )
        .expect("the op is answered");
        let current = model();
        assert_eq!(current.kind, KIND_WRAPPER);
        assert_eq!(current.confidence, "exact", "{}", current.reason);
        assert!(current.sql.contains("sys_user"), "{}", current.sql);
        assert!(current.sql.contains("status = 'A'"), "{}", current.sql);
        // The projection is kept so a condition checkbox can re-render.
        assert!(
            wrapper_context().is_some(),
            "the render keeps its projection for re-renders"
        );
    }

    #[test]
    fn a_render_with_no_sql_is_never_left_exact() {
        // The guard itself: an `exact` claim with no statement behind it is
        // downgraded, whatever branch produced the pair.
        let mut hollow = WorkbenchModel::new("", Vec::new(), "MySQL");
        hollow.kind = KIND_WRAPPER.to_string();
        hollow.confidence = "exact".to_string();
        hollow.sql.clear();
        super::guard_confidence(&mut hollow);
        assert_eq!(hollow.confidence, "unresolved");

        // A render that did produce its statement keeps its claim.
        let mut real = WorkbenchModel::new("select 1", Vec::new(), "MySQL");
        real.confidence = "exact".to_string();
        super::guard_confidence(&mut real);
        assert_eq!(real.confidence, "exact");
    }

    #[test]
    fn formatting_a_wrapper_chain_leaves_the_java_alone() {
        let (_host, _guard) = test_host();
        let chain = "new LambdaQueryWrapper<User>().eq(User::getAge, 30)";
        send(json!({ "op": "preview-format", "text": chain }));
        assert_eq!(model().raw, chain, "the chain is not reformatted as SQL");
        assert_eq!(
            tab()["status"]["text"],
            t("view.workbench.status.format_wrapper_skipped")
        );
    }

    #[test]
    fn rendering_a_mapper_fragment_goes_through_the_xml_renderer() {
        let (_host, _guard) = test_host();
        let text = r#"<mapper namespace="com.example.UserMapper">
            <select id="findById">SELECT id, name FROM users WHERE id = #{id}</select>
        </mapper>"#;
        send(json!({ "op": "preview-render", "text": text }));
        let current = model();
        assert_eq!(current.kind, KIND_XML);
        assert_eq!(current.confidence, "exact");
        assert_eq!(current.source, "findById");
        assert!(
            compact(&current.sql).contains("SELECT id, name FROM users WHERE id = ?"),
            "{}",
            current.sql
        );
    }

    #[test]
    fn an_unresolved_fragment_ships_no_sql_but_keeps_the_reason() {
        let (_host, _guard) = test_host();
        let text = r#"<mapper namespace="a">
            <sql id="one"><include refid="two"/></sql>
            <sql id="two"><include refid="one"/></sql>
            <select id="s">SELECT <include refid="one"/> FROM t</select>
        </mapper>"#;
        send(json!({ "op": "preview-render", "text": text, "kind": "xml" }));
        let current = model();
        assert_eq!(current.confidence, "unresolved");
        assert!(
            current.sql.trim().is_empty(),
            "unresolved never carries SQL"
        );
        assert!(
            current.reason.contains("xml.include.cycle"),
            "{}",
            current.reason
        );
        let tab = tab();
        assert_eq!(tab["model"]["tabs"]["sql"], "");
        assert!(
            tab["status"]["text"]
                .as_str()
                .is_some_and(|text| !text.is_empty())
        );
    }

    #[test]
    fn a_fragment_without_statements_is_unresolved() {
        let (_host, _guard) = test_host();
        send(json!({
            "op": "preview-render",
            "text": "<mapper namespace=\"a\"/>",
            "kind": "xml",
        }));
        let current = model();
        assert_eq!(current.confidence, "unresolved");
        assert!(current.sql.is_empty());
        assert!(
            current
                .reason
                .contains(crate::core::xml::KEY_STATEMENT_NOT_FOUND)
        );
    }

    #[test]
    fn the_state_marks_an_unresolved_render_degraded() {
        // Lane L35b: the page wears a degradation strip while the render is
        // `unresolved`. The state carries the flag and the reasons (every line
        // starts with its message key), so the strip needs no extra lookup.
        let (_host, _guard) = test_host();
        send(json!({
            "op": "preview-render",
            "text": "<mapper namespace=\"a\"/>",
            "kind": "xml",
        }));
        let state = tab();
        assert_eq!(state["model"]["degraded"], true);
        assert_eq!(state["model"]["confidence"], "unresolved");
        let reason = state["model"]["reason"].as_str().expect("the reasons");
        assert!(
            reason.contains(crate::core::xml::KEY_STATEMENT_NOT_FOUND),
            "{reason}"
        );
        assert!(
            reason.lines().all(|line| line.starts_with('[')),
            "each reason line carries its key: {reason}"
        );
        // A clean render clears the flag, so the strip hides itself again.
        send(json!({ "op": "preview-render", "text": "select 1" }));
        let state = tab();
        assert_eq!(state["model"]["degraded"], false);
        assert_eq!(state["model"]["confidence"], "exact");
    }

    #[test]
    fn a_refresh_message_re_renders_the_input() {
        // Lane L35b: the toolbar's Refresh re-runs the render. What the box
        // holds wins; an empty box falls back to the model's own text (a
        // hand-off from a command leaves the box untouched).
        let (_host, _guard) = test_host();
        send(json!({ "op": "preview-refresh", "text": "select 2" }));
        let state = tab();
        assert_eq!(state["model"]["sql"], "select 2");
        assert_eq!(state["replaceInput"], true);

        set_model(sample());
        send(json!({ "op": "preview-refresh", "text": "" }));
        let state = tab();
        assert_eq!(
            state["model"]["tabs"]["raw"],
            sample().raw,
            "the model text stands in for an empty box"
        );
        assert_eq!(state["replaceInput"], true);
    }

    #[test]
    fn a_log_rows_provenance_is_its_logger_and_a_hand_set_model_has_none() {
        // W43: the meta row's 出处 cell is an identity, not a path. A SQL-log
        // row states `类名#方法` (the reference's log list prints
        // `basename:line` because its rows carry a file and a line; these rows
        // carry neither, so neither is invented). `model.source` keeps its
        // original meaning for the MCP output and the export header.
        let (_host, _guard) = test_host();
        let parsed = crate::core::log::parse_with_sources(
            crate::views::log_panel::test_support::SOURCED_LOG,
            &crate::core::log::ParseOptions::default(),
        );
        let entry = parsed
            .analysis
            .entries
            .iter()
            .find(|entry| entry.has_sql())
            .expect("a statement");
        let source = parsed
            .sources
            .source(entry.line_no)
            .expect("the row states a logger");
        let (model, base) = log_model(entry, Some(source));
        assert_eq!(model.origin, ORIGIN_LOG);
        assert_eq!(model.location, "UserMapper#selectById");
        assert_eq!(model.source, "", "a log row never had a source label");
        set_model_with_base(model, &base);
        let state = tab();
        assert_eq!(state["model"]["origin"], "log");
        assert_eq!(state["model"]["location"], "UserMapper#selectById");
        // A row that stated no logger gets no cell: `location` stays empty,
        // which is the page's cue to hide the segment rather than print a
        // guessed name.
        let (bare, _) = log_model(entry, None);
        assert_eq!(bare.origin, ORIGIN_LOG);
        assert!(bare.location.is_empty());
        // An editor render keeps its label in `source` and reports no cell.
        set_model(sample());
        let state = tab();
        assert_eq!(state["model"]["source"], "UserMapper.xml#findById");
        assert_eq!(state["model"]["origin"], "");
        assert_eq!(state["model"]["location"], "");
    }

    /// T-对齐原版（2026-12-24）：预览页的调用栈信息——日志行带 `sd` / `th` 时模型
    /// 带 stackDigest / threadName / logLine，meta 行的内联摘要取景到首个非内部帧
    /// （agent / 驱动 / 框架帧被跳过）；编辑器渲染不带栈，该段隐藏。
    #[test]
    fn a_log_rows_stack_digest_reaches_the_preview_tab() {
        let (_host, _guard) = test_host();
        let mut entry = crate::core::log::parse_with_sources(
            crate::views::log_panel::test_support::SOURCED_LOG,
            &crate::core::log::ParseOptions::default(),
        )
        .analysis
        .entries
        .into_iter()
        .find(|entry| entry.has_sql())
        .expect("a statement");
        entry.stack_digest = Some(
            "cn.song.mybatisplus.sqlvis.agent.hook.WovenEvents#emit:74<-com.mysql.cj.jdbc.ClientPreparedStatement#execute:395<-com.example.service.UserService#load:17"
                .to_string(),
        );
        entry.thread = Some("scheduling-1".to_string());
        let line_no = entry.line_no;
        let (model, base) = log_model(&entry, None);
        assert_eq!(model.log_line, Some(line_no));
        assert_eq!(model.thread_name.as_deref(), Some("scheduling-1"));
        assert!(
            model
                .stack_digest
                .as_deref()
                .is_some_and(|digest| digest.contains("UserService#load"))
        );
        set_model_with_base(model, &base);
        let state = tab();
        assert_eq!(state["model"]["threadName"], "scheduling-1");
        assert_eq!(state["model"]["logLine"], line_no);
        assert!(
            state["model"]["stackDigest"]
                .as_str()
                .is_some_and(|digest| digest.contains("WovenEvents#emit"))
        );
        let inline = state["model"]["stackInline"].as_str().unwrap_or_default();
        assert!(
            inline.starts_with("com.example.service.UserService#load:17"),
            "取景到首个非内部帧: {inline}"
        );
        // 编辑器渲染：没有栈，该段隐藏（stackDigest null、内联摘要空）。
        set_model(sample());
        let state = tab();
        assert!(state["model"]["stackDigest"].is_null());
        assert_eq!(state["model"]["stackInline"], "");
        // 页面的调用栈卡片与点帧 op 都在。
        let module = include_str!("../../web/preview.js");
        assert!(module.contains("pvStackCard"), "the stack card exists");
        assert!(
            module.contains("post({ op: 'preview-jump-frame', line: stackLogLine, frame: index })"),
            "a frame click posts the preview jump op"
        );
        assert!(module.contains("stackTitleWithThread"));
        let css = include_str!("../../web/preview.css");
        assert!(css.contains(".pv-stackcard"));
    }

    #[test]
    fn the_preview_page_wears_the_reference_layout() {
        // The preview half follows the IntelliJ edition's `SqlPreviewPanel`:
        // the meta row (dialect / type / table / source) with the nine text
        // toolbar entries on its right, the performance-advice line under it,
        // the degradation strip, the two columns (parameters 30 %, SQL 70 %),
        // the status line, and — in the dialog mount only — the fixed action
        // row. The tab mount keeps the input half above the splitter.
        let page = include_str!("../../web/log-panel.html");
        let module = include_str!("../../web/preview.js");
        let css = include_str!("../../web/preview.css");
        // The input half exists (tab mount): statement box plus its actions.
        let _pane_start = module.find("id=\"pvPaneTop\"").expect("the input half");
        let _pane_end = module
            .find("id=\"pvParamsList\"")
            .expect("the parameter list");

        // Vertical order: meta + toolbar row, perf row, degradation strip,
        // columns. The input half above has a toolbar of its own, so the
        // preview toolbar is the first exact `class="pv-toolbar"` after the
        // meta row.
        let meta = module.find("class=\"pv-meta\"").expect("meta row");
        let toolbar = meta
            + module[meta..]
                .find("class=\"pv-toolbar\"")
                .expect("preview toolbar");
        let perf = module.find("id=\"pvPerfRow\"").expect("perf row");
        let banner = module.find("id=\"pvBanner\"").expect("degradation strip");
        let cols = module.find("class=\"pv-cols\"").expect("split columns");
        assert!(meta < toolbar, "the meta row shares the toolbar row");
        assert!(toolbar < perf, "the perf row follows the meta/toolbar row");
        assert!(perf < banner, "the perf row sits above the strip");
        assert!(banner < cols, "the strip keeps clear of the columns");

        // Toolbar order: the reference's nine entries, all text buttons.
        let order = [
            "id=\"pvStmtType\"",
            "id=\"pvMode\"",
            "id=\"pvFormatPreview\"",
            "id=\"pvKeywordWrap\"",
            "id=\"pvVertical\"",
            "id=\"pvExplain\"",
            "id=\"pvRefresh\"",
            "id=\"pvMore\"",
        ];
        let mut previous = 0;
        for id in order {
            let at = module
                .find(id)
                .unwrap_or_else(|| panic!("missing toolbar entry {id}"));
            assert!(at >= previous, "{id} is out of the reference order");
            previous = at;
        }
        // The compact toggle names the mode a click switches to; the three display
        // buttons select the reference's four modes.
        assert!(
            module.contains("id=\"pvMode\" class=\"btn pv-btn-icon\""),
            "the compact toggle is an icon button"
        );
        assert!(
            module.contains("id=\"pvKeywordWrap\" class=\"btn pv-btn-icon\""),
            "keyword wrap is in the toolbar"
        );
        assert!(
            module.contains("id=\"pvVertical\" class=\"btn pv-btn-icon\""),
            "vertical is in the toolbar"
        );
        assert!(
            module.contains("id=\"pvFormatPreview\" class=\"btn pv-btn-icon\""),
            "format is in the same switch group"
        );
        assert!(
            module.contains("class=\"pv-toolbar-sep\""),
            "the switch group is separated from the actions"
        );
        // Lane preview-fix: the switches draw their label, as the reference's
        // text toolbar does; the glyph is the extra cue, not the only cue.
        assert!(
            !css.contains("pv-btn-icon [data-btnlabel] { display: none; }"),
            "an icon switch no longer hides its label"
        );
        assert!(
            css.contains(".pv-root .pv-input-toolbar .btn [data-btnlabel] { display: inline; }"),
            "the input toolbar's five actions draw their text"
        );
        // W43: the error text's Copy sits on the warning strip, not in the
        // action row.
        assert!(
            !module.contains("id=\"pvCopyError\" class=\"btn\" type=\"button\""),
            "the copy-error entry left the action row"
        );
        assert!(
            module.contains("id=\"pvCopyError\" class=\"btn pv-btn-text\""),
            "it lives on the strip now"
        );
        // W43: below 640 px Explain folds into "More" instead of being cropped.
        assert!(
            module.contains("id=\"pvMoreExplain\" class=\"pv-more-item\""),
            "the folded Explain entry exists"
        );
        assert!(
            module.contains(
                "on('pvMoreExplain', function () { closeMore(); post({ op: 'preview-explain' }); });"
            ),
            "the folded entry posts the same op"
        );
        assert!(
            module.contains("on('pvMode', function () { toggleCompact(); });"),
            "the compact button toggles"
        );
        // Format in the result toolbar selects the formatted display mode,
        // not a rewrite of the source text on the input half.
        assert!(
            module.contains("setMode(preview.mode === 'formatted' ? 'normal' : 'formatted');"),
            "result Format switches the display mode"
        );
        // B-02: Explain is live — it posts the op the host answers with the
        // command's report — and its tooltip says what the click does.
        assert!(
            module.contains("id=\"pvExplain\" class=\"btn\" type=\"button\""),
            "Explain is a plain toolbar button"
        );
        assert!(
            module.contains("on('pvExplain', function () { post({ op: 'preview-explain' }); });"),
            "the entry asks the host for the report"
        );
        assert!(
            module.contains("explainButton.title = labels.explainNote"),
            "the reason"
        );
        // The "More" fold holds the reference's ten low-frequency entries in
        // order. B-01 removed every entry this build cannot honour (rollback
        // needs primary-key metadata the panel never sees, switch-data-source
        // and replay have no backend, Qualify lives in the renderer): a menu
        // without dead buttons, not a menu with greyed ones.
        for id in [
            "id=\"pvImportParams\"",
            "id=\"pvDiff\"",
            "id=\"pvShare\"",
            "id=\"pvExport\"",
            "id=\"pvAiContext\"",
            "id=\"pvAiContextIds\"",
            "id=\"pvDmlImpact\"",
            // B-60: 回滚计划入口回来了（只读弹框，走 core::gen::rollback_plan；
            // 执行仍不可行）。B-01 当年删它是因为「只有命令能出计划」，现在预览
            // 能给出计划弹框，所以它不再是死入口。
            "id=\"pvRollback\"",
        ] {
            assert!(module.contains(id), "{id} lives in More");
        }
        for gone in ["id=\"pvSwitchDataSource\"", "id=\"pvReplayExport\""] {
            assert!(!module.contains(gone), "{gone} must be gone, not disabled");
        }
        assert!(module.contains("role=\"menu\""), "the fold is a menu");
        // What the fold can honour is wired; what it cannot is disabled with
        // its reason spelled out (no entry fakes a success).
        for op in [
            "on('pvImportParams', function () { closeMore(); importFromClipboard(); });",
            "on('pvDiff', function () { closeMore(); post({ op: 'preview-diff' }); });",
            // B-45: 分享打开对话框（四档格式 + 附诊断信息），不再直接复制。
            "on('pvShare', function () { closeMore(); openShareDialog(); });",
            // Export goes through `openidea.saveFile` now and only falls back to
            // the `preview-export` op when the host has no such API.
            "on('pvExport', function () { closeMore(); exportSql(); });",
            "on('pvCopyError', function () { closeMore(); post({ op: 'preview-copy-error' }); });",
            "on('pvAiContext', function () { closeMore(); post({ op: 'ai-context', idents: false }); });",
            "on('pvAiContextIds', function () { closeMore(); post({ op: 'ai-context', idents: true }); });",
            "on('pvDmlImpact', function () { closeMore(); post({ op: 'dml-impact' }); });",
            "on('pvRollback', function () { closeMore(); post({ op: 'preview-rollback-plan' }); });",
        ] {
            assert!(module.contains(op), "missing wiring: {op}");
        }
        // Every remaining entry states what it does in its tooltip.
        for reason in ["L('aiContextNote')", "L('dmlImpactNote')"] {
            assert!(module.contains(reason), "missing note: {reason}");
        }

        // Two columns: parameters at 30%, result tabs beside them, in the
        // reference tab order SQL / Original / Columns.
        let params = module
            .find("class=\"pv-params\"")
            .expect("parameter column");
        let sqlside = module.find("class=\"pv-sqlside\"").expect("result column");
        assert!(params < sqlside, "parameters sit left of the result tabs");
        // Lane C: the two columns are separated by a draggable splitter (the
        // reference's horizontal OnePixelSplitter, default 0.3).
        let hsplit = module
            .find("id=\"pvHSplitter\"")
            .expect("the horizontal splitter");
        assert!(params < hsplit, "the splitter sits right of the parameters");
        assert!(
            hsplit < sqlside,
            "the splitter sits left of the result tabs"
        );
        assert!(
            module.contains("setParamsFraction((event.clientX - rect.left) / rect.width);"),
            "the horizontal splitter drags"
        );
        assert!(
            css.contains(".pv-root .pv-hsplitter"),
            "the splitter has its own rule"
        );
        // The meta row names the dialect, type, table slot and source; the SQL area
        // is a line-number gutter beside the code pane, whose conditional tabs
        // keep 原文 / 列信息 plain.
        assert!(
            module.contains("id=\"pvSource\""),
            "the meta row carries the source"
        );
        // W43: the cell is the render's provenance, painted by `paintSource`,
        // and the path is not what it prints.
        assert!(
            module.contains("function paintSource()"),
            "the provenance cell has one painter"
        );
        assert!(
            module.contains("id=\"pvKindWrap\""),
            "the meta row carries the type"
        );
        assert!(
            module.contains("id=\"pvTableWrap\""),
            "the meta row keeps the table slot"
        );
        // W43: the path is not what the cell prints, and the identity it does
        // print comes with the full string on the node for the share dialog.
        assert!(
            !module.contains("source.textContent = m.source || '';"),
            "the path is no longer painted into the meta row"
        );
        assert!(
            module.contains("const location = m.origin === 'log' ? (m.location || '') : '';"),
            "only a log row shows a cell"
        );
        assert!(
            module.contains("setText(node('pvSourceLabel'), L('origin'));"),
            "the cell is labelled 出处"
        );
        assert!(
            module.contains("wrap.dataset.full = source;"),
            "the path stays on the node for the share dialog"
        );
        // W43: every segment is a fixed label plus a value that owns the
        // ellipsis budget, so a label can never be cut.
        for value in [
            "class=\"pv-meta-value\" id=\"pvKindValue\"",
            "class=\"pv-meta-value\" id=\"pvTableValue\"",
            "class=\"pv-meta-value\" id=\"pvSourceValue\"",
        ] {
            assert!(module.contains(value), "missing the value box: {value}");
        }
        assert!(
            css.contains(".pv-root .pv-meta .pv-meta-label {"),
            "the label has its own rule"
        );
        assert!(
            css.contains(".pv-root .pv-meta .pv-meta-value {"),
            "the value owns the ellipsis"
        );
        assert!(
            css.contains(".pv-root .pv-toprow {") && css.contains("flex: 0 0 auto;"),
            "the toolbar keeps its width and the meta row gives way"
        );
        // W43: the narrow-width degradation. The type segment leaves the row
        // whole (an attribute, not a 0-width box), the provenance is the only
        // segment allowed a long value, and the action row folds instead of
        // cropping — one measuring function, four thresholds.
        assert!(
            module.contains("applyNarrowLayout"),
            "the row measures itself"
        );
        for threshold in [
            "const PV_NARROW_META_PX = 760;",
            "const PV_TINY_META_PX = 560;",
            "const PV_MINI_META_PX = 460;",
            "const PV_MICRO_META_PX = 380;",
            "const PV_COMPACT_BAR_PX = 640;",
            "const PV_WRAP_BAR_PX = 720;",
        ] {
            assert!(module.contains(threshold), "missing band: {threshold}");
        }
        assert!(
            module.contains("kindWrap.hidden = narrowMeta || !pvKindText;"),
            "the type segment leaves the row whole"
        );
        assert!(
            module.contains("if (topRow && typeof ResizeObserver === 'function')"),
            "a resized row degrades in place"
        );
        assert!(
            css.contains(".pv-root .pv-toprow.pv-compact-bar #pvExplain { display: none; }"),
            "Explain folds away below the narrow action row"
        );
        // The input hint is guidance for an empty box only, as in the
        // reference's standalone workbench.
        assert!(
            module.contains("hint.hidden = editor.value.trim() !== '';"),
            "the input hint hides once there is text"
        );
        assert!(
            module.contains("id=\"pvGutter\""),
            "the SQL area has a line-number gutter"
        );
        assert!(
            module.contains("paintGutter(placeholder ? '' : text);"),
            "the gutter follows the painted lines"
        );
        assert!(
            module.contains(
                "import { into as highlightInto, installStyles } from './sql-highlight.js'"
            ),
            "the SQL colouring is the shared lexer, not a second copy"
        );
        assert!(
            module.contains("installStyles(doc);"),
            "the token styles are injected once per document"
        );
        assert!(
            module.contains("highlightInto(body, text, PV_HIGHLIGHT_MAX_CHARS)"),
            "the SQL tab is painted from the shared tokens"
        );
        assert!(
            module.contains("PV_HIGHLIGHT_MAX_CHARS"),
            "very large statements stay plain to keep the panel responsive"
        );
        assert!(
            module.contains("id=\"pvTabBody\""),
            "the SQL body is the code pane"
        );
        assert!(
            css.contains(".pv-root .pv-gutter"),
            "the gutter has its own rule"
        );
        assert!(
            css.contains(".pv-root .pv-params {"),
            "the parameter column has its own rule"
        );
        let mut previous = 0;
        for tab in ["sql", "raw", "columns"] {
            let at = module
                .find(&format!("data-pvtab=\"{tab}\""))
                .unwrap_or_else(|| panic!("missing result tab {tab}"));
            assert!(at >= previous, "result tab {tab} is out of order");
            previous = at;
        }

        // Editable parameters in two columns (name, value) — the reference's
        // name-beside-input layout — plus the preset fold, the condition
        // section's batch actions and the empty state. The column itself ends
        // there: the reference has no buttons under the rows, and the tab's two
        // text actions live in the footer instead.
        assert!(
            !module.contains("class=\"pv-params-actions\""),
            "the parameter column must not grow buttons of its own"
        );
        assert!(
            module.contains("class=\"pv-tab-actions\"")
                && module.contains("id=\"pvTabExecute\"")
                && module.contains("id=\"pvCopy\""),
            "the tab's 执行 SQL / 复制 SQL row"
        );
        assert!(
            module.contains("id=\"pvParamsList\""),
            "the parameter list host"
        );
        assert!(css.contains(".pv-param-name"), "the name column");
        assert!(css.contains("pv-param-input"), "the value input");
        assert!(
            css.contains(
                "grid-template-columns: var(--pv-name-width, minmax(80px, auto)) minmax(0, 1fr)"
            ),
            "the name column adapts between 80 and 480 px"
        );
        assert!(
            module.contains("--pv-name-width"),
            "one label width budget for the column"
        );
        assert!(css.contains("max-width: 480px"), "the name column cap");
        assert!(css.contains("pv-params-empty"), "the no-parameter state");
        assert!(
            module.contains("middleEllipsis"),
            "a very long parameter name keeps both ends"
        );
        assert!(module.contains("id=\"pvPresetBlock\""), "the preset fold");
        assert!(
            module.contains("id=\"pvPresetManage\""),
            "the preset management entry"
        );
        // B-41: the fold has a real store behind it now (the plugin storage), so
        // the controls are live instead of disabled with a "no backend" note.
        assert!(
            !module.contains("presetManage.disabled = true"),
            "the scheme controls are no longer permanently disabled"
        );
        assert!(
            module.contains("id=\"pvPresetSave\"") && module.contains("id=\"pvPresetName\""),
            "saving the current values under a name is in the fold"
        );
        assert!(
            module.contains("id=\"pvConditionsClear\""),
            "the condition section's clear action"
        );
        assert!(
            module.contains("updateConditionsToggle"),
            "select all / none is one flipping toggle"
        );
        assert!(
            module.contains("labels.columnsEmpty"),
            "the columns tab keeps its empty state text"
        );

        // The footer is the status line plus the dialog's fixed action row. The
        // row exists in the markup but starts hidden, and the footer collapses
        // when neither has content.
        assert!(
            module.contains("id=\"pvFooter\" hidden"),
            "the footer starts collapsed"
        );
        assert!(module.contains("id=\"pvStatus\""), "the status line");
        for id in ["pvExecute", "pvCopySql", "pvCopyClose", "pvCancel"] {
            assert!(
                module.contains(&format!("id=\"{id}\"")),
                "the dialog action {id}"
            );
        }
        assert!(
            module.contains("id=\"pvDialogActions\" hidden"),
            "the dialog action row is hidden in the tab mount"
        );
        assert!(
            module.contains("root.classList.toggle('pv-dialog-mode', !!dialogBridge);"),
            "the dialog mount hides the input half and shows its action row"
        );
        assert!(
            css.contains(".pv-root.pv-dialog-mode .pv-pane.pv-top"),
            "the input half is display:none in the dialog"
        );
        assert!(
            module.contains("class=\"btn pv-primary\""),
            "copy-and-close is the primary action"
        );

        // The degradation strip is closable and driven by the state's flag.
        assert!(module.contains("class=\"pv-banner\""), "the strip");
        assert!(module.contains("id=\"pvBannerClose\""), "the strip closes");
        assert!(
            module.contains("if (!m.degraded) {"),
            "the strip follows the model's flag"
        );
        assert!(
            module.contains("pvBannerDismissed"),
            "a dismissed strip stays hidden until the next render"
        );
        // The panel page mounts the module on the fifth tab and carries no
        // workbench DOM of its own: one implementation, two mount points.
        assert!(
            page.contains("import { mountPreview } from './preview.js'"),
            "the panel imports the module"
        );
        assert!(
            page.contains("mountPreview($('panelPreview'), { post: post })"),
            "the module is mounted on the fifth tab"
        );
        assert!(
            !page.contains("id=\"pvDialectChip\""),
            "the workbench markup lives in the module now"
        );
        assert!(
            !page.contains("iframe"),
            "a packaged page cannot nest one: the bridge is not in this frame's children"
        );
    }

    #[test]
    fn the_preview_target_follows_the_presentation_setting() {
        // Lane L42: one function answers where the preview is pushed, so a shell
        // change is a return value, not a hunt. Lane L48 makes the answer the
        // setting `preview.presentation`: the dialog by default (the IntelliJ
        // edition's modal window), the fifth tab of the log panel on `tab`.
        let (host, _guard) = test_host();
        assert_eq!(preview_target(), PreviewTarget::Dialog);
        assert_eq!(preview_target().view_id(), DIALOG_VIEW_ID);

        host.set_setting("preview.presentation", "\"tab\"");
        assert_eq!(preview_target(), PreviewTarget::Tab);
        assert_eq!(preview_target().view_id(), crate::views::log_panel::VIEW_ID);

        // A value this build does not know (a hand-edited file, a build from
        // another branch) is the dialog, never an error and never a blank
        // preview.
        host.set_setting("preview.presentation", "\"side-panel\"");
        assert_eq!(preview_target(), PreviewTarget::Dialog);
        host.set_setting("preview.presentation", "42");
        assert_eq!(
            preview_target(),
            PreviewTarget::Dialog,
            "a wrong-typed value falls back like an unset key"
        );

        // No view id is hard-coded at a call site: the one address used is
        // `PreviewTarget::view_id()`.
        let source = include_str!("workbench.rs");
        assert!(
            !source.contains("post_view_message(\"sqlv-preview\""),
            "the dialog address goes through DIALOG_VIEW_ID"
        );
    }

    /// What the host delivers when a plugin dialog closes: the newer kind, which
    /// reaches the plugin as an `Other` event (`ViewEvent::closed`).
    fn closed_event() -> ViewEvent {
        ViewEvent::Other {
            kind: "closed".to_string(),
            data: "{}".to_string(),
        }
    }

    #[test]
    fn the_dialog_closes_without_losing_the_last_render() {
        // Lane L48: the IntelliJ edition's `SqlPreviewDialog` keeps what the
        // last render put in it, so closing and reopening shows the same
        // statement. Only the transient flags die with the dialog: the model,
        // its mapper document, the status line and the display switches stay.
        let (host, _guard) = test_host();
        set_model(sample());
        set_mapper_source(Some("<mapper namespace=\"x\"/>".to_string()));
        request_input_replace();
        request_tab();
        assert!(select_tab().is_some(), "a tab request is pending");

        handle_dialog_event(closed_event(), &host.invocation()).expect("closed is answered");

        assert!(select_tab().is_none(), "the open marker is cleared");
        assert!(
            !format_handoff_sql(),
            "a pending hand-off is dropped, not formatted later"
        );
        // Reopening: the page asks for the payload, and it carries the model
        // from before the close.
        let payload = tab();
        assert_eq!(payload["replaceInput"], false, "nothing rewrites the box");
        assert_eq!(payload["model"]["sql"], sample().sql);
        assert_eq!(
            payload["model"]["source"], "UserMapper.xml#findById",
            "the source line survives too"
        );
        assert_eq!(model().sql, sample().sql);
        assert_eq!(
            mapper_source().as_deref(),
            Some("<mapper namespace=\"x\"/>"),
            "the statement picker keeps its document"
        );
    }

    #[test]
    fn a_dialog_message_is_answered_on_the_dialog_view() {
        // Lane L48: the dialog is a view of its own, so nothing else pushes to
        // it. The page's `preview-ready` handshake is answered with the same
        // `tabs.preview` object the log panel would carry.
        let (host, _guard) = test_host();
        set_model(sample());
        handle_dialog_event(
            ViewEvent::Message(json!({ "op": "preview-ready" }).to_string()),
            &host.invocation(),
        )
        .expect("the handshake is answered");

        let messages = host.view_messages();
        assert_eq!(messages.len(), 1, "{messages:?}");
        assert_eq!(messages[0].0, DIALOG_VIEW_ID);
        let value: Value = serde_json::from_str(&messages[0].1).expect("valid JSON");
        assert_eq!(value["op"], "preview-tab");
        assert_eq!(value["tab"]["model"]["sql"], sample().sql);
        assert_eq!(
            value["tab"]["replaceInput"], true,
            "the first payload fills the input box"
        );
    }

    #[test]
    fn a_send_op_in_dialog_mode_posts_the_payload_to_the_dialog() {
        // Lane L42 + L48: the log list's hand-off resolves the row, and the
        // dialog target posts the payload to its own view only. The panel is
        // not pushed: its fifth tab stays independent of the dialog.
        let (host, _guard) = test_host();
        assert_eq!(preview_target(), PreviewTarget::Dialog);
        send_to_preview(999_999, true);

        let messages = host.view_messages();
        assert_eq!(messages.len(), 1, "{messages:?}");
        assert_eq!(messages[0].0, DIALOG_VIEW_ID);
        let value: Value = serde_json::from_str(&messages[0].1).expect("valid JSON");
        assert_eq!(value["op"], "preview-tab");
        assert!(
            value["tab"].is_object(),
            "the payload is the preview object"
        );
    }

    #[test]
    fn the_tab_opens_the_dialog_on_request() {
        // Lane L48: the tab mount's "Open in Dialog" is a page message, which
        // is an event context, so `views::reveal` is allowed there.
        let (host, _guard) = test_host();
        send(json!({ "op": "preview-open-dialog" }));
        assert_eq!(host.revealed_views(), [DIALOG_VIEW_ID.to_string()]);
    }

    #[test]
    fn the_page_touches_the_dialog_only_where_the_host_offers_one() {
        // Lane L48: `openidea.dialog` exists in a dialog page and nowhere else.
        // Both the Escape binding and the Close button hang off that one check;
        // the tab mount must bind neither, or a keypress would call a missing
        // host object and the page would fail in the tool window only.
        let module = include_str!("../../web/preview.js");
        assert!(
            module.contains("window.openidea && window.openidea.dialog"),
            "the module has to detect the dialog bridge"
        );
        assert!(
            module.contains("if (dialogBridge && !menuOpen)"),
            "Escape closes the dialog only when the bridge exists"
        );
        assert!(
            module.contains("on('pvClose', closeDialog)"),
            "the dialog's Close button is wired"
        );
        assert!(
            module.contains("post({ op: 'preview-open-dialog' })"),
            "the tab mount asks the host for the dialog"
        );
        // The dialog page keeps its handshake, which is how a reopened dialog
        // gets the last render back.
        let page = include_str!("../../web/preview.html");
        assert!(page.contains("op: 'preview-ready'"));
        assert!(page.contains("message.op === 'preview-tab'"));
    }

    #[test]
    fn a_send_op_renders_the_row_and_asks_for_the_tab() {
        // Lane L42: the log list hands a row over by line; the host resolves it
        // and renders it exactly as a typed statement would be. The panel's op
        // loop pushes the state right after, and the tab request rides it.
        let (host, _guard) = test_host();
        host.set_setting("preview.presentation", "\"tab\"");
        note_page_tab();
        handle_preview_message(&json!({
            "op": "preview-send",
            "selectTab": true,
        }))
        .expect("a hand-off without a line is answered");
        assert!(
            select_tab().is_some(),
            "the tab still comes forward with no row chosen"
        );

        // A row the log does not hold renders nothing but still opens the tab.
        note_page_tab();
        handle_preview_message(&json!({ "op": "preview-send", "line": 999_999 })).unwrap();
        assert!(model().sql.is_empty(), "no row, no statement");
        assert!(select_tab().is_some(), "the tab is still requested");

        // With a row present the statement lands in the model.
        crate::views::log_panel::set_log_text(
            "==>  Preparing: SELECT id FROM user WHERE id = ?\n\
             ==> Parameters: 7(Long)\n\
             <==      Total: 1",
        );
        note_page_tab();
        let line = crate::views::log_panel::snapshot()
            .entries
            .iter()
            .find(|entry| entry.has_sql())
            .expect("a parsed row")
            .line_no;
        handle_preview_message(&json!({ "op": "preview-send", "line": line })).unwrap();
        let current = model();
        let normalized = current
            .sql
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ")
            .to_uppercase();
        assert!(
            normalized.contains("SELECT ID FROM USER"),
            "the row's statement is rendered: {}",
            current.sql
        );
        // The log row carries the restored statement and the raw parameter
        // values side by side: the SQL shows the value inlined, and the
        // parameter column keeps it for a rebind.
        assert_eq!(current.params, vec!["7".to_string()]);
        assert!(
            current.sql.contains('7'),
            "the restored value is inlined: {}",
            current.sql
        );
        assert!(select_tab().is_some(), "the hand-off opens the preview tab");
    }

    #[test]
    fn preview_send_resolves_the_line_through_the_shared_log_snapshot() {
        // The op is the cross-view "send to preview": the panel names a line,
        // the host renders it. A line whose row carries no SQL (an error row)
        // leaves the model alone instead of blanking it.
        let (_host, _guard) = test_host();
        set_model(sample());
        crate::views::log_panel::set_log_text(
            "### Error updating database. Cause: java.sql.SQLException: boom",
        );
        let error_line = crate::views::log_panel::snapshot()
            .entries
            .first()
            .map(|entry| entry.line_no)
            .expect("the error row");
        handle_preview_message(&json!({ "op": "preview-send", "line": error_line })).unwrap();
        assert_eq!(model().sql, sample().sql, "a row without SQL never blanks");
    }

    #[test]
    fn explain_reports_the_degrade_reason_and_never_invents_a_plan() {
        // B-02: the toolbar's 执行计划 entry runs the `explain` command on the
        // rendered statement. A bare mock has no engine jar, so the honest
        // outcome is the degrade — the generic key plus the lifecycle's own —
        // both in the report the command wrote to Output and on the status line
        // the page shows. No plan text is ever assembled here: this build holds
        // no connection setting, so the command never fetches one either.
        let (host, _guard) = test_host();
        set_model(sample());
        handle_preview_message_with(
            &json!({ "op": "preview-explain" }),
            Some(&host.invocation()),
        )
        .expect("the op is answered");
        let status = tab()["status"]["text"]
            .as_str()
            .unwrap_or_default()
            .to_string();
        assert!(
            status.contains("[engine.explain.unavailable]"),
            "the generic key is named: {status}"
        );
        assert!(
            status.contains("[engine.download.disabled]"),
            "the lifecycle's own reason rides along: {status}"
        );
        assert!(
            status.contains(&t("view.workbench.status.explain_written")),
            "the status says where the report went: {status}"
        );
        for invented in ["plan:", "Seq Scan", "rows=", "-- plan"] {
            assert!(
                !status.contains(invented),
                "the status line carries no fabricated plan ({invented}): {status}"
            );
        }
        // The command's own report went to Output, read-only gate first.
        let output = host.output()[common::CHANNEL].clone();
        assert!(output.starts_with("-- explain"), "{output}");
        assert!(output.contains("verdict: read-only"), "{output}");
        assert!(output.contains("[engine.explain.unavailable]"), "{output}");
        assert!(
            output.contains("connection: 没有已连接数据源；请先在 Database 工具窗连接一个源"),
            "the degrade names the real reason: {output}"
        );
        assert!(
            !output.contains("connection: none configured"),
            "the stale 'no setting' claim must be gone: {output}"
        );
    }

    #[test]
    fn explain_refuses_a_write_before_any_engine_starts() {
        // The gate is the command's, not this panel's: a `DELETE` is refused
        // with its own key, in the report and on the status line, and the
        // engine is never contacted (so no plan can exist).
        let (host, _guard) = test_host();
        set_model(WorkbenchModel::new(
            "DELETE FROM \"user\"",
            Vec::new(),
            "MySQL",
        ));
        handle_preview_message_with(
            &json!({ "op": "preview-explain" }),
            Some(&host.invocation()),
        )
        .expect("the op is answered");
        let status = tab()["status"]["text"]
            .as_str()
            .unwrap_or_default()
            .to_string();
        assert!(
            status.contains(&t("view.workbench.status.explain_refused")),
            "{status}"
        );
        assert!(
            status.contains("[explain.reject.writeStatement]"),
            "{status}"
        );
        let output = host.output()[common::CHANNEL].clone();
        assert!(output.contains("verdict: refused"), "{output}");
        assert!(output.contains("engine: not started"), "{output}");
    }

    #[test]
    fn formatting_rewrites_the_input_and_re_renders_it() {
        let (_host, _guard) = test_host();
        send(json!({ "op": "preview-format", "text": "select id from user" }));
        let current = model();
        assert_eq!(current.kind, KIND_SQL);
        assert_eq!(current.confidence, "exact");
        assert_ne!(current.raw, "select id from user", "the input is rewritten");
        assert!(
            current.raw.to_uppercase().contains("SELECT"),
            "{}",
            current.raw
        );
    }

    #[test]
    fn formatting_leaves_a_mapper_fragment_alone() {
        let (_host, _guard) = test_host();
        let text = "<mapper namespace=\"a\"><select id=\"s\">select 1</select></mapper>";
        send(json!({ "op": "preview-format", "text": text }));
        assert_eq!(model().raw, text, "XML is not SQL-formatted");
        assert_eq!(
            tab()["status"]["text"],
            t("view.workbench.status.format_xml_skipped")
        );
    }

    #[test]
    fn an_unknown_dialect_setting_falls_back_to_mysql() {
        let (_host, _guard) = test_host();
        assert_eq!(configured_dialect(), ("MySQL".to_string(), true));
    }

    #[test]
    fn the_dialect_comes_from_the_settings_page_and_is_read_only() {
        let (host, _guard) = test_host();
        host.set_setting("dialect.default", "\"PostgreSQL\"");
        set_model(sample());
        let (name, is_default) = configured_dialect();
        assert_eq!(name, "PostgreSQL");
        assert!(!is_default);

        // A page that still sends the old op cannot change it.
        send(json!({ "op": "preview-dialect", "value": "Oracle" }));
        assert_eq!(model().dialect, "MySQL", "the op changes nothing");
        let tab = tab();
        assert_eq!(tab["dialect"]["name"], "PostgreSQL");
        assert_eq!(tab["dialect"]["isDefault"], false);
        assert_eq!(
            tab["status"]["text"],
            t("view.workbench.status.dialect_readonly")
        );
        assert_eq!(tab["model"]["dialect"], "PostgreSQL");
    }

    #[test]
    fn the_legacy_dialect_key_is_honoured_too() {
        let (host, _guard) = test_host();
        host.set_setting("sql.dialect", "\"Oracle\"");
        assert_eq!(configured_dialect(), ("Oracle".to_string(), false));
    }

    #[test]
    fn the_copy_message_reaches_the_clipboard() {
        let (host, _guard) = test_host();
        set_model(sample());
        send(json!({ "op": "preview-copy" }));
        assert_eq!(host.clipboard().as_deref(), Some(sample().sql.as_str()));
        assert_eq!(tab()["status"]["text"], t("view.workbench.copied"));
    }

    #[test]
    fn copying_without_sql_reports_the_status_and_leaves_the_clipboard_alone() {
        let (host, _guard) = test_host();
        send(json!({ "op": "preview-copy" }));
        assert!(host.clipboard().is_none());
        assert_eq!(
            tab()["status"]["text"],
            t("view.workbench.status.copy_empty")
        );
    }

    #[test]
    fn copying_the_error_text_puts_the_reasons_on_the_clipboard() {
        // The toolbar entry the reference shows only for an error render: the
        // payload is the reason text itself, never the statement.
        let (host, _guard) = test_host();
        let mut model = sample();
        model.confidence = "partial".to_string();
        model.reason = "xml.include.not_found: refid=missing".to_string();
        set_model(model);
        send(json!({ "op": "preview-copy-error" }));
        assert_eq!(
            host.clipboard().as_deref(),
            Some("xml.include.not_found: refid=missing")
        );
        assert_eq!(tab()["status"]["text"], t("view.workbench.copied"));
    }

    #[test]
    fn copying_the_error_text_without_reasons_reports_it_and_copies_nothing() {
        let (host, _guard) = test_host();
        set_model(sample());
        send(json!({ "op": "preview-copy-error" }));
        assert!(host.clipboard().is_none());
        assert_eq!(
            tab()["status"]["text"],
            t("view.workbench.status.copy_empty")
        );
    }

    // B-55 / B-56: the strip counts its warnings, and its Copy follows one
    // tier for label, visibility and payload (the reference's D320).

    #[test]
    fn the_strip_counts_one_warning_per_reason_line() {
        let (_host, _guard) = test_host();
        let mut current = sample();
        current.confidence = "partial".to_string();
        current.reason =
            "[xml.include.not_found] a\n[xml.bind.failed] b\n[ognl.eval_failed] c\n".to_string();
        set_model(current);
        let warnings = tab()["model"]["warnings"].clone();
        assert_eq!(
            warnings.as_array().map(|list| list
                .iter()
                .map(|w| w.as_str().unwrap_or_default().to_string())
                .collect::<Vec<_>>()),
            Some(vec![
                "[xml.include.not_found] a".to_string(),
                "[xml.bind.failed] b".to_string(),
                "[ognl.eval_failed] c".to_string(),
            ]),
            "three reason lines are three warnings"
        );
        // The list is derived from `reason`, never stored beside it: a blank
        // trailing line does not become a fourth warning.
        let mut trailing = sample();
        trailing.reason = "[a] one\n\n".to_string();
        set_model(trailing);
        assert_eq!(
            tab()["model"]["warnings"].as_array().map(Vec::len),
            Some(1),
            "a trailing blank line is not a warning"
        );
    }

    #[test]
    fn a_clean_render_offers_no_copy_and_an_advice_only_render_offers_diagnostics() {
        let (_host, _guard) = test_host();
        // A statement with a reason: the error tier.
        let mut warned = sample();
        warned.reason = "[xml.include.not_found] refid=missing".to_string();
        set_model(warned);
        assert_eq!(tab()["model"]["copyKind"], "error");
        // A statement the perf analyser has something to say about and no
        // reason: the diagnostics tier. `SELECT *` is a rule it fires on.
        let mut advised = WorkbenchModel::new("select * from user", Vec::new(), "MySQL");
        advised.confidence = "exact".to_string();
        advised.advice = "2 findings (1 error, 1 warning)".to_string();
        set_model(advised);
        assert_eq!(
            tab()["model"]["copyKind"],
            "diagnostics",
            "advice without a reason is the diagnostics tier"
        );
        // A statement with neither finding nor reason: nothing to copy.
        let clean = WorkbenchModel::new("select id from user where id = 1", Vec::new(), "MySQL");
        set_model(clean);
        assert_eq!(tab()["model"]["copyKind"], "none");
    }

    #[test]
    fn copying_diagnostics_puts_the_advice_line_on_the_clipboard() {
        let (host, _guard) = test_host();
        let mut advised = WorkbenchModel::new("select * from user", Vec::new(), "MySQL");
        advised.advice = "2 findings (1 error, 1 warning)".to_string();
        set_model(advised);
        send(json!({ "op": "preview-copy-error" }));
        assert_eq!(
            host.clipboard().as_deref(),
            Some("2 findings (1 error, 1 warning)"),
            "the advice line is the payload, verbatim"
        );
        assert_eq!(tab()["status"]["text"], t("view.workbench.copied"));
    }

    #[test]
    fn an_error_and_advice_together_copy_the_error_alone() {
        // D320: an error is copied to paste into an issue; unrelated advice
        // must not ride along with it.
        let (host, _guard) = test_host();
        let mut both = WorkbenchModel::new("select * from user where a = 1", Vec::new(), "MySQL");
        both.reason = "[xml.include.not_found] refid=missing".to_string();
        both.advice = "2 findings (1 error, 1 warning)".to_string();
        set_model(both);
        assert_eq!(tab()["model"]["copyKind"], "error", "error wins the tier");
        send(json!({ "op": "preview-copy-error" }));
        assert_eq!(
            host.clipboard().as_deref(),
            Some("[xml.include.not_found] refid=missing"),
            "the reasons alone, never with the advice appended"
        );
    }

    #[test]
    fn the_page_leads_the_strip_with_the_warning_count_and_keeps_the_full_text() {
        let module = include_str!("../../web/preview.js");
        assert!(
            module.contains("function applyCopyError()"),
            "the strip's Copy has one painter, driven by the host's tier"
        );
        assert!(
            module.contains("button.hidden = kind === 'none';"),
            "the button hides only when there is nothing to copy — not merely \
             because there is no reason (B-56)"
        );
        assert!(
            module.contains("(labels.warningCount || '').replace('{0}', String(count)) + ' '"),
            "more than one warning leads with 共 N 条 (B-55)"
        );
        assert!(
            module.contains("text.title = adviceOnly ? '' : reason;"),
            "the tooltip carries the full text, not the cut first line"
        );
        for text in ["copyDiagnostics", "warningCount"] {
            assert!(
                module.contains(&format!("{text}:")),
                "the page's own text table names {text}"
            );
        }
    }

    #[test]
    fn exporting_writes_the_sql_to_the_output_channel() {
        let (host, _guard) = test_host();
        set_model(sample());
        send(json!({ "op": "preview-export" }));
        let out = &host.output()[common::CHANNEL];
        assert!(out.contains("mybatis-sql workbench export"), "{out}");
        assert!(
            compact(out).contains(&compact(&sample().sql)),
            "the exported body is the formatted statement: {out}"
        );
        assert_eq!(tab()["status"]["text"], t("view.workbench.status.exported"));
    }

    #[test]
    fn exporting_without_sql_reports_the_status() {
        let (host, _guard) = test_host();
        send(json!({ "op": "preview-export" }));
        assert!(!host.output().contains_key(common::CHANNEL));
        assert_eq!(
            tab()["status"]["text"],
            t("view.workbench.status.export_empty")
        );
    }

    #[test]
    fn clearing_empties_the_model_and_tells_the_page() {
        let (_host, _guard) = test_host();
        set_model(sample());
        send(json!({ "op": "preview-clear" }));
        let current = model();
        assert!(current.sql.is_empty());
        assert!(current.raw.is_empty());
        assert_eq!(current.confidence, "");
        let tab = tab();
        assert_eq!(tab["model"]["tabs"]["sql"], "");
        assert_eq!(tab["model"]["tabs"]["raw"], "");
        assert_eq!(tab["replaceInput"], true);
        assert_eq!(tab["status"]["text"], t("view.workbench.status.cleared"));
    }

    #[test]
    fn loading_a_file_picks_it_from_the_project_and_sets_the_source() {
        let (host, _guard) = test_host();
        host.set_project_root(Some("/project"));
        host.add_file(
            "/project/UserMapper.xml",
            "<mapper namespace=\"a\"><select id=\"s\">select 1</select></mapper>",
        );
        host.answer_next_prompt(Some(&["/project/UserMapper.xml"]));
        send(json!({ "op": "preview-load-file" }));
        let current = model();
        assert_eq!(current.source, "/project/UserMapper.xml");
        assert_eq!(current.kind, KIND_XML);
        assert!(!current.sql.is_empty());
        assert_eq!(
            tab()["status"]["text"],
            t("view.workbench.status.loaded").replace("{0}", "/project/UserMapper.xml")
        );
    }

    #[test]
    fn a_cancelled_file_pick_changes_nothing() {
        let (host, _guard) = test_host();
        host.set_project_root(Some("/project"));
        host.add_file("/project/a.sql", "select 1");
        set_model(sample());
        host.answer_next_prompt(None);
        send(json!({ "op": "preview-load-file" }));
        assert_eq!(model(), sample());
    }

    #[test]
    fn loading_without_sql_or_xml_files_reports_it() {
        let (host, _guard) = test_host();
        host.set_project_root(Some("/project"));
        host.add_file("/project/readme.md", "# notes");
        send(json!({ "op": "preview-load-file" }));
        assert_eq!(
            tab()["status"]["text"],
            t("view.workbench.status.load_no_files")
        );
    }

    #[test]
    fn display_fields_are_localised_and_ordered() {
        let (_host, _guard) = test_host();
        let fields = sample().display_fields();
        assert_eq!(fields[0].0, t("view.workbench.sql"));
        assert_eq!(fields[0].1, sample().sql);
        assert_eq!(fields[2].0, t("view.workbench.dialect"));
        assert_eq!(fields[3].1, t("view.workbench.confidence.exact"));
    }

    #[test]
    fn params_separator_replaces_the_parameter_row_separator() {
        let (host, _guard) = test_host();
        let mut model = sample();
        model.params = vec!["1".to_string(), "'x'".to_string()];
        assert_eq!(model.params_text(), "1, 'x'", "the schema's default");
        host.set_setting("render.paramsSeparator", "\" | \"");
        assert_eq!(model.params_text(), "1 | 'x'");
        // The declarative form's parameter row shows the same text, so the
        // setting cannot mean one thing in the form and another in the page.
        let row = model
            .display_fields()
            .into_iter()
            .find(|(label, _)| label == &t("view.workbench.params"))
            .expect("the parameter row");
        assert_eq!(row.1, "1 | 'x'");
        // An emptied separator falls back instead of gluing the two values.
        host.set_setting("render.paramsSeparator", "\"\"");
        assert_eq!(model.params_text(), "1, 'x'");
    }

    #[test]
    fn show_confidence_off_blanks_the_badge_in_the_state() {
        let (host, _guard) = test_host();
        set_model(sample());
        assert_eq!(tab()["model"]["confidence"], "exact");
        assert_eq!(
            tab()["labels"]["confidenceLabel"],
            t("view.workbench.confidence.exact"),
            "the reference default shows the badge"
        );
        host.set_setting("render.showConfidence", "false");
        let pushed = tab();
        // The page hides the badge when the label is empty, and reads the level
        // off the confidence field: both have to travel blank.
        assert_eq!(pushed["model"]["confidence"], "");
        assert_eq!(pushed["labels"]["confidenceLabel"], "");
        // The model keeps the render's real confidence: turning the row back on
        // must not need a re-render.
        assert_eq!(model().confidence, "exact");
        host.set_setting("render.showConfidence", "true");
        assert_eq!(tab()["model"]["confidence"], "exact");
    }

    #[test]
    fn the_state_carries_the_three_tabs_and_the_advice_line() {
        let (_host, _guard) = test_host();
        send(json!({
            "op": "preview-render",
            "text": "select * from user where name like '%x%'",
            "kind": "sql",
        }));
        let tab = tab();
        let tabs = &tab["model"]["tabs"];
        for key in ["sql", "formatted", "raw", "columns"] {
            assert!(tabs.get(key).is_some(), "tabs.{key} is missing");
        }
        assert_eq!(tabs["columns"], "");
        assert!(
            tab["model"]["advice"]
                .as_str()
                .is_some_and(|advice| !advice.is_empty()),
            "the meta line carries an advice line"
        );
    }

    #[test]
    fn an_empty_input_reports_the_empty_status_and_keeps_what_was_typed() {
        let (_host, _guard) = test_host();
        send(json!({ "op": "preview-render", "text": "   " }));
        let current = model();
        assert!(current.sql.is_empty());
        assert_eq!(current.raw, "   ");
        assert_eq!(tab()["status"]["text"], t("view.workbench.status.empty"));
    }

    #[test]
    fn the_tab_request_is_carried_until_the_page_reports_its_tab() {
        let (_host, _guard) = test_host();
        assert_eq!(select_tab(), None, "nothing requested yet");
        request_tab();
        assert_eq!(select_tab(), Some("preview"));
        // Repeated pushes keep asking: a push sent before the page loaded must
        // not be the only chance the page has to see the request.
        assert_eq!(select_tab(), Some("preview"));
        note_page_tab();
        assert_eq!(select_tab(), None);
    }

    #[test]
    fn format_on_preview_formats_the_handed_off_statement() {
        // Lane L34: a command hands a statement over (`set_model` +
        // `request_input_replace`); once the page reports its tab,
        // `render.formatOnPreview` (default on) formats the model.
        let (_host, _guard) = test_host();
        let input = "select id from t where a = 1";
        set_model(WorkbenchModel::new(input, Vec::new(), "MySQL"));
        request_input_replace();
        assert!(
            format_handoff_sql(),
            "the handed-off statement is formatted"
        );
        let mysql = dialect::by_name("MySQL").expect("MySQL");
        assert_eq!(model().sql, format::format(input, mysql));
        assert_ne!(model().sql, input);
        assert_eq!(
            tab()["replaceInput"],
            true,
            "the input box follows the formatted statement"
        );
    }

    #[test]
    fn format_on_preview_off_keeps_the_handed_off_statement_byte_for_byte() {
        let (host, _guard) = test_host();
        host.set_setting("render.formatOnPreview", "false");
        let input = "  select id\nfrom t where a=1  ";
        set_model(WorkbenchModel::new(input, Vec::new(), "MySQL"));
        request_input_replace();
        assert!(!format_handoff_sql());
        assert_eq!(model().sql, input);
    }

    #[test]
    fn format_on_preview_leaves_typed_renders_and_plain_models_alone() {
        // The setting is about restored SQL, not about text the user typed: a
        // `preview-render` and a model set without a hand-off stay verbatim.
        let (_host, _guard) = test_host();
        send(json!({ "op": "preview-render", "text": "select 2" }));
        assert_eq!(model().sql, "select 2");
        assert!(!format_handoff_sql(), "nothing was handed off");
        set_model(WorkbenchModel::new("select 3", Vec::new(), "MySQL"));
        assert!(!format_handoff_sql(), "a bare set_model is not a hand-off");
        assert_eq!(model().sql, "select 3");
    }

    #[test]
    fn an_unknown_op_and_an_unprefixed_op_change_nothing() {
        let (_host, _guard) = test_host();
        set_model(sample());
        send(json!({ "op": "preview-nope" }));
        assert_eq!(model(), sample());
        // The bare `copy` op is the log panel's own and must not reach here.
        send(json!({ "op": "copy" }));
        assert_eq!(model(), sample());
    }

    // Statement switching and the display switches (lane L45) -------------

    const TWO_STATEMENTS: &str = r#"<mapper namespace="com.example.UserMapper">
        <select id="findById">SELECT id FROM users WHERE id = #{id}</select>
        <update id="touch">UPDATE users SET name = #{name} WHERE id = #{id}</update>
    </mapper>"#;

    #[test]
    fn a_mapper_render_lists_its_statements_and_marks_the_chosen_one() {
        let (_host, _guard) = test_host();
        send(json!({ "op": "preview-render", "text": TWO_STATEMENTS, "kind": "xml" }));
        let current = model();
        assert_eq!(current.statements, vec!["findById", "touch"]);
        assert_eq!(current.statement, "findById", "the first one is shown");
        let state = tab();
        assert_eq!(state["model"]["statements"], json!(["findById", "touch"]));
        assert_eq!(state["model"]["statement"], "findById");
        // The document is kept, so a later switch needs no file from the page.
        assert!(mapper_source().is_some());
    }

    #[test]
    fn inline_sql_offers_no_statements_and_keeps_no_document() {
        let (_host, _guard) = test_host();
        send(json!({ "op": "preview-render", "text": "select 1" }));
        let current = model();
        assert!(current.statements.is_empty(), "no fake options");
        assert!(current.statement.is_empty());
        assert!(mapper_source().is_none());
        let state = tab();
        assert_eq!(state["model"]["statements"], json!([]));
    }

    #[test]
    fn a_single_statement_mapper_lists_one_entry() {
        // One entry is how the page tells "a mapper with nothing to choose"
        // (disable the picker) from "not a mapper" (hide it).
        let (_host, _guard) = test_host();
        send(json!({
            "op": "preview-render",
            "text": "<mapper namespace=\"a\"><select id=\"one\">select 1</select></mapper>",
        }));
        assert_eq!(model().statements, vec!["one"]);
    }

    #[test]
    fn the_statement_op_re_renders_the_chosen_statement() {
        let (_host, _guard) = test_host();
        send(json!({ "op": "preview-render", "text": TWO_STATEMENTS, "kind": "xml" }));
        assert!(compact(&model().sql).contains("SELECT id FROM users"));
        send(json!({ "op": "preview-statement", "id": "touch" }));
        let current = model();
        assert_eq!(current.statement, "touch");
        assert_eq!(current.source, "touch");
        assert!(
            compact(&current.sql).contains("UPDATE users SET name = ?"),
            "{}",
            current.sql
        );
        // The picker's list survives the switch.
        assert_eq!(current.statements, vec!["findById", "touch"]);
        let state = tab();
        assert_eq!(
            state["replaceInput"], true,
            "the input box follows the chosen statement"
        );
        assert_eq!(state["model"]["statement"], "touch");
        // The document is still held: a second switch works too.
        send(json!({ "op": "preview-statement", "id": "findById" }));
        assert!(compact(&model().sql).contains("SELECT id FROM users"));
    }

    #[test]
    fn the_statement_op_refuses_an_unknown_id_and_a_non_mapper_render() {
        let (_host, _guard) = test_host();
        send(json!({ "op": "preview-render", "text": TWO_STATEMENTS, "kind": "xml" }));
        send(json!({ "op": "preview-statement", "id": "noSuchStatement" }));
        assert_eq!(model().statement, "findById", "the shown one stays");
        assert_eq!(
            tab()["status"]["text"],
            t("view.workbench.status.statement_unknown").replace("{0}", "noSuchStatement")
        );

        send(json!({ "op": "preview-render", "text": "select 1" }));
        set_status(String::new(), false);
        send(json!({ "op": "preview-statement", "id": "findById" }));
        assert_eq!(model().sql, "select 1", "nothing to switch to");
        assert_eq!(
            tab()["status"]["text"],
            t("view.workbench.status.no_statements")
        );
    }

    #[test]
    fn the_statement_op_keeps_the_display_state_alone() {
        // A statement switch must not touch the display state, and the state
        // must survive the push that follows it.
        let (_host, _guard) = test_host();
        send(json!({ "op": "preview-display", "mode": "keyword_wrap", "compact": true }));
        send(json!({ "op": "preview-render", "text": TWO_STATEMENTS, "kind": "xml" }));
        let before = display_prefs();
        send(json!({ "op": "preview-statement", "id": "touch" }));
        assert_eq!(display_prefs(), before);
        let state = tab();
        assert_eq!(state["display"]["mode"], "keyword_wrap");
        assert_eq!(state["display"]["compact"], true);
        assert_eq!(state["display"]["keywordWrap"], true);
    }

    #[test]
    fn the_display_op_remembers_the_four_modes_and_never_touches_the_sql() {
        let (_host, _guard) = test_host();
        set_model(WorkbenchModel::new(
            "select a, b from t",
            Vec::new(),
            "MySQL",
        ));
        let sql = model().sql;

        send(json!({ "op": "preview-display", "mode": "keyword_wrap" }));
        assert_eq!(
            display_prefs(),
            DisplayPrefs {
                mode: DisplayMode::KeywordWrap,
                compact: false,
            }
        );
        send(json!({ "op": "preview-display", "mode": "vertical", "compact": true }));
        assert_eq!(
            display_prefs(),
            DisplayPrefs {
                mode: DisplayMode::Vertical,
                compact: true,
            }
        );
        // A partial message keeps the field it does not carry.
        send(json!({ "op": "preview-display", "compact": false }));
        assert_eq!(
            display_prefs(),
            DisplayPrefs {
                mode: DisplayMode::Vertical,
                compact: false,
            }
        );
        // An unknown mode is normal, never an error.
        send(json!({ "op": "preview-display", "mode": "bogus" }));
        assert_eq!(display_prefs().mode, DisplayMode::Normal);
        // The pre-mode page's two booleans still map onto the mode.
        send(json!({ "op": "preview-display", "keywordWrap": true }));
        assert_eq!(display_prefs().mode, DisplayMode::KeywordWrap);
        send(json!({ "op": "preview-display", "keywordWrap": false }));
        assert_eq!(display_prefs().mode, DisplayMode::Normal);

        let state = tab();
        assert_eq!(state["display"]["mode"], "normal");
        assert_eq!(state["display"]["compact"], false);
        assert_eq!(state["display"]["keywordWrap"], false);
        assert_eq!(state["display"]["vertical"], false);
        // Presentation only: the model's SQL is byte-identical, and the push
        // does not ask for the input box to be rewritten.
        assert_eq!(model().sql, sql);
        assert_eq!(state["replaceInput"], false);
        assert_eq!(state["model"]["tabs"]["sql"], sql);
    }

    #[test]
    fn the_display_state_defaults_to_normal_and_not_compact() {
        let (_host, _guard) = test_host();
        set_model(sample());
        let state = tab();
        assert_eq!(state["display"]["mode"], "normal");
        assert_eq!(state["display"]["compact"], false);
        assert_eq!(state["display"]["keywordWrap"], false);
        assert_eq!(state["display"]["vertical"], false);
        assert_eq!(display_prefs(), DisplayPrefs::default());
    }

    #[test]
    fn the_new_model_fields_round_trip_and_default_when_absent() {
        // Backward compatibility: an older push (or a stored model) without
        // `statements` / `statement` decodes with empty values, never an error.
        let decoded: WorkbenchModel =
            serde_json::from_str(r#"{"sql":"select 1","dialect":"MySQL"}"#)
                .expect("the older shape still decodes");
        assert!(decoded.statements.is_empty());
        assert!(decoded.statement.is_empty());

        let mut model = sample();
        model.statements = vec!["one".to_string(), "two".to_string()];
        model.statement = "two".to_string();
        let json = serde_json::to_string(&model).unwrap();
        let back: WorkbenchModel = serde_json::from_str(&json).unwrap();
        assert_eq!(back, model);
    }

    #[test]
    fn the_statement_picker_control_is_in_the_module() {
        // Lane L45: the picker lives in the meta row of `web/preview.js`, and
        // the two display toggles live in the "More" menu (where L44 also
        // adds items, so this only asserts L45's own ids are present).
        let module = include_str!("../../web/preview.js");
        for id in [
            "pvStatement",
            "pvStatementWrap",
            "pvKeywordWrap",
            "pvVertical",
        ] {
            assert!(module.contains(&format!("id=\"{id}\"")), "missing {id}");
        }
        assert!(
            module.contains("preview-statement"),
            "the picker posts its own op"
        );
        assert!(
            module.contains("preview-display"),
            "the switches report their state"
        );
        // The shaping is display-side: the model's SQL is what Copy reads, not
        // the shaped text.
        assert!(
            module.contains("export function wrapKeywords"),
            "the wrap helper"
        );
        assert!(
            module.contains("export function verticalItems"),
            "the vertical helper"
        );
        assert!(
            module.contains("text = shapeForDisplay(text, preview.display);"),
            "only the painted text is shaped"
        );
    }

    #[test]
    fn the_preview_page_exposes_the_four_modes_and_the_dialog_row() {
        let module = include_str!("../../web/preview.js");
        for mode in ["'normal'", "'formatted'", "'keyword_wrap'", "'vertical'"] {
            assert!(module.contains(mode), "missing display mode {mode}");
        }
        assert!(
            module.contains("export function compactSql"),
            "the compact shaper exists"
        );
        assert!(
            module.contains("text = shapeForDisplay(text, preview.display);"),
            "the display state drives the painted text"
        );
        assert!(
            module.contains("preview.compact ? L('multiline') : L('compact')"),
            "the toggle names the mode a click switches to"
        );
        assert!(module.contains("function postDisplay"), "the state is sent");
        assert!(
            module.contains("op: 'preview-display'"),
            "the display op carries the state"
        );
        // The fixed action row is dialog-only: the tab shows its own Execute /
        // Copy row instead, and the footer never collapses.
        assert!(module.contains("actions.hidden = !dialogBridge;"));
        assert!(module.contains("tabActions.hidden = !!dialogBridge;"));
        assert!(module.contains("footer.hidden = false;"));
        assert!(module.contains("on('pvCopyClose', function () {"));
        assert!(
            module.contains("post({ op: 'preview-copy' });\n    closeDialog();"),
            "copy-and-close copies first, then closes"
        );
    }

    // Parameters, clipboard import and rollback (lane L27) ----------------

    #[test]
    fn rebinding_params_quotes_strings_and_leaves_numbers_bare() {
        let (_host, _guard) = test_host();
        set_model(WorkbenchModel::new(
            "select * from t where a = ? and b = ? and c = ? and d = ? and e = ?",
            Vec::new(),
            "MySQL",
        ));
        send(json!({
            "op": "preview-params",
            "values": ["1", "x'y", "true", "null", "-2.5"],
        }));
        let current = model();
        assert_eq!(
            current.sql,
            "select * from t where a = 1 and b = 'x''y' and c = true and d = NULL and e = -2.5"
        );
        assert_eq!(current.params.len(), 5, "the raw values stay editable");
        let tab = tab();
        assert_eq!(
            tab["replaceInput"], false,
            "a rebind leaves the input alone"
        );
        assert_eq!(tab["status"]["text"], t("view.workbench.status.rebound"));
    }

    /// A wrapper model the way `wrapper_model` builds one: the SQL keeps its
    /// `?`, the row names the runtime expression and carries the wildcard side.
    fn like_model(side: &str) -> WorkbenchModel {
        let mut model = WorkbenchModel::new(
            "SELECT * FROM `user` WHERE username LIKE ?",
            Vec::new(),
            "MySQL",
        );
        model.kind = KIND_WRAPPER.to_string();
        model.confidence = "partial".to_string();
        model.params = vec![String::new()];
        model.parameters = vec![ParamView {
            name: "keyword".to_string(),
            kind: "unknown".to_string(),
            kind_source: "none".to_string(),
            placeholder: String::new(),
            value: String::new(),
            warning: String::new(),
            injected: false,
            like_position: side.to_string(),
        }];
        model
    }

    #[test]
    fn a_like_row_backfills_its_wildcard_into_the_sql_only() {
        let (_host, _guard) = test_host();
        set_model(like_model("left"));
        send(json!({"op": "preview-params", "values": ["abc"]}));
        assert!(
            model().sql.contains("username LIKE '%abc'"),
            "{}",
            model().sql
        );
        // The box keeps what the reader typed: only the SQL wears the `%`.
        let after = model();
        assert_eq!(after.params, vec!["abc".to_string()]);
        assert_eq!(after.parameters[0].value, "abc");
        // The rebind still starts from the render's own `?` form, so a second
        // edit replaces the pattern instead of stacking `%` on it.
        send(json!({"op": "preview-params", "values": ["abcd"]}));
        assert!(
            model().sql.contains("username LIKE '%abcd'"),
            "{}",
            model().sql
        );
        assert!(!model().sql.contains("%%"), "{}", model().sql);
        assert!(!model().sql.contains('?'), "{}", model().sql);
        // An emptied box goes back to the placeholder, never to `'%%'`.
        send(json!({"op": "preview-params", "values": [""]}));
        assert!(model().sql.contains("username LIKE ?"), "{}", model().sql);
        assert!(!model().sql.contains("'%%'"), "{}", model().sql);
    }

    #[test]
    fn parameter_literals_quote_only_strings() {
        assert_eq!(param_literal("1"), "1");
        assert_eq!(param_literal("-2.5"), "-2.5");
        assert_eq!(param_literal("+7"), "+7");
        assert_eq!(param_literal("true"), "true");
        assert_eq!(param_literal("NULL"), "NULL");
        assert_eq!(param_literal("abc"), "'abc'");
        assert_eq!(param_literal("x'y"), "'x''y'");
        assert_eq!(param_literal("  padded  "), "'padded'");
        assert_eq!(param_literal("1.2.3"), "'1.2.3'");
        assert_eq!(param_literal(""), "''");
        assert!(!is_number("1.2.3"));
        assert!(!is_number("12a"));
        assert!(is_number("0"));
    }

    #[test]
    fn like_literals_put_the_wildcard_on_the_side_the_chain_asked_for() {
        // `likeLeft` / `likeRight` / `like`: the reader types the bare value and
        // the `%` is added on the side the operator names.
        assert_eq!(param_literal_like("abc", "left"), "'%abc'");
        assert_eq!(param_literal_like("abc", "right"), "'abc%'");
        assert_eq!(param_literal_like("abc", "anywhere"), "'%abc%'");
        // A quote inside the value is doubled, wildcard and all.
        assert_eq!(param_literal_like("abc'", "left"), "'%abc'''");
        // A pasted, already-quoted value loses its outer pair first, so the
        // quotes are not escaped as data (`'%'''abc'''%'`).
        assert_eq!(param_literal_like("'abc'", "left"), "'%abc'");
        assert_eq!(param_literal_like("\"abc\"", "anywhere"), "'%abc%'");
        // An empty box keeps its `?`: `'%%'` would match every row.
        assert_eq!(param_literal_like("", "left"), "?");
        assert_eq!(param_literal_like("   ", "anywhere"), "?");
        // A pre-quoted empty pair is still "nothing typed".
        assert_eq!(param_literal_like("''", "right"), "?");
        // No side, or one this build does not know, is a plain literal: the
        // caller decides when a row is fuzzy.
        assert_eq!(param_literal_like("abc", ""), "'abc'");
        assert_eq!(param_literal_like("abc", "diagonal"), "'abc'");
    }

    #[test]
    fn rebinding_without_placeholders_reports_it() {
        let (_host, _guard) = test_host();
        set_model(WorkbenchModel::new("select 1", Vec::new(), "MySQL"));
        send(json!({ "op": "preview-params", "values": ["1"] }));
        assert_eq!(model().sql, "select 1");
        assert_eq!(
            tab()["status"]["text"],
            t("view.workbench.status.params_no_placeholder")
        );
    }

    #[test]
    fn rebinding_with_no_values_reports_it() {
        let (_host, _guard) = test_host();
        set_model(WorkbenchModel::new(
            "select * from t where id = ?",
            Vec::new(),
            "MySQL",
        ));
        send(json!({ "op": "preview-params", "values": [] }));
        assert_eq!(
            tab()["status"]["text"],
            t("view.workbench.status.params_empty")
        );
    }

    #[test]
    fn exporting_after_a_rebind_carries_the_bound_values() {
        let (host, _guard) = test_host();
        set_model(WorkbenchModel::new(
            "select * from t where id = ?",
            Vec::new(),
            "MySQL",
        ));
        send(json!({ "op": "preview-params", "values": ["42"] }));
        send(json!({ "op": "preview-export" }));
        let out = &host.output()[common::CHANNEL];
        assert!(
            compact(out).to_lowercase().contains("id = 42"),
            "the export is the executable SQL: {out}"
        );
    }

    #[test]
    fn rollback_refuses_without_primary_key_metadata() {
        let (_host, _guard) = test_host();
        set_model(WorkbenchModel::new(
            "DELETE FROM user WHERE id = 1",
            Vec::new(),
            "MySQL",
        ));
        send(json!({ "op": "preview-rollback" }));
        assert_eq!(
            tab()["status"]["text"],
            t("view.workbench.status.rollback_refused")
        );
    }

    #[test]
    fn the_formatted_tab_carries_the_dialect_formatted_sql() {
        let (_host, _guard) = test_host();
        set_model(WorkbenchModel::new(
            "select id from t where a=1",
            Vec::new(),
            "MySQL",
        ));
        let tab = tab();
        let formatted = tab["model"]["tabs"]["formatted"].as_str().unwrap();
        assert_ne!(formatted, "select id from t where a=1");
        assert!(formatted.to_uppercase().contains("SELECT"), "{formatted}");
    }

    // Lane L44: the "更多" menu's diff and share paths, and the refusal of the
    // one entry the renderer would have to provide.

    #[test]
    fn the_diff_op_opens_the_source_against_the_rendered_sql() {
        let (host, _guard) = test_host();
        let mut current = WorkbenchModel::new(
            "select id from user where id = ?",
            vec!["1".to_string()],
            "MySQL",
        );
        current.raw =
            "<mapper namespace=\"com.acme\"><select id=\"find\">select id from user where id = #{id}</select></mapper>"
                .to_string();
        current.source = "UserMapper.xml#find".to_string();
        current.confidence = "exact".to_string();
        set_model(current);
        send(json!({ "op": "preview-diff" }));
        let diffs = host.opened_diffs();
        assert_eq!(diffs.len(), 1, "one diff tab");
        let (diff, file_name) = &diffs[0];
        assert_eq!(file_name.as_deref(), Some("sql"), "SQL highlighting");
        assert!(
            diff.left
                .as_deref()
                .is_some_and(|left| left.contains("<mapper")),
            "the left side is the original source: {:?}",
            diff.left
        );
        assert!(
            diff.right
                .as_deref()
                .is_some_and(|right| right.contains("select id from user")),
            "the right side is the rendered SQL: {:?}",
            diff.right
        );
        let title = diff.title.as_deref().unwrap_or_default();
        assert!(title.contains("UserMapper.xml#find"), "{title}");
        assert_eq!(
            tab()["status"]["text"],
            t("view.workbench.status.diff_opened")
        );
        assert!(
            !host.output().contains_key(common::CHANNEL),
            "the diff tab is the surface; Output stays closed"
        );
    }

    #[test]
    fn the_diff_op_without_sql_reports_it_and_opens_nothing() {
        let (host, _guard) = test_host();
        send(json!({ "op": "preview-diff" }));
        assert!(host.opened_diffs().is_empty(), "no diff for an empty model");
        assert_eq!(
            tab()["status"]["text"],
            t("view.workbench.status.diff_empty")
        );
    }

    #[test]
    fn a_statement_only_model_diffs_against_its_own_sql() {
        // A command hands the statement over with no separate source text; the
        // diff still opens, with the statement on both sides.
        let (host, _guard) = test_host();
        let mut current = WorkbenchModel::new("select 1", Vec::new(), "MySQL");
        current.confidence = "exact".to_string();
        set_model(current);
        send(json!({ "op": "preview-diff" }));
        let diffs = host.opened_diffs();
        assert_eq!(diffs.len(), 1);
        let (diff, _) = &diffs[0];
        assert_eq!(diff.left.as_deref(), Some("select 1"));
        assert_eq!(diff.right.as_deref(), Some("select 1"));
        assert!(
            diff.title
                .as_deref()
                .is_some_and(|title| title.contains(&t("view.workbench.diff.inline"))),
            "an inline statement names itself: {:?}",
            diff.title
        );
    }

    // B-61: 「与上次对比」 compares the last render with this one.

    #[test]
    fn the_second_render_diffs_against_the_previous_render() {
        let (host, _guard) = test_host();
        let first = WorkbenchModel::new("select id from user where id = 1", Vec::new(), "MySQL");
        set_model(first);
        send(json!({ "op": "preview-diff" }));
        // First render: no previous one, so the source text is the left side.
        let (first_diff, _) = host.opened_diffs()[0].clone();
        assert_eq!(
            first_diff.left_label.as_deref(),
            Some(t("preview.diff.left").as_str()),
            "the first diff names its sides the old way"
        );

        let second = WorkbenchModel::new(
            "select id, name from user where id = 1",
            Vec::new(),
            "MySQL",
        );
        set_model(second);
        send(json!({ "op": "preview-diff" }));
        let diffs = host.opened_diffs();
        assert_eq!(diffs.len(), 2);
        let (diff, _) = &diffs[1];
        assert_eq!(
            diff.left.as_deref(),
            Some("select id from user where id = 1"),
            "the left side is the previous render, not the source text"
        );
        assert_eq!(
            diff.right.as_deref(),
            Some("select id, name from user where id = 1"),
            "the right side is this render"
        );
        assert_eq!(
            diff.left_label.as_deref(),
            Some(diff_previous_label().as_str()),
            "the header says which comparison this is"
        );
        assert_eq!(
            tab()["status"]["text"],
            t("view.workbench.status.diff_vs_previous"),
            "the status line names the comparison that opened"
        );
    }

    #[test]
    fn a_parameter_edit_is_not_a_new_render_for_the_diff() {
        // Rebinding values is the same render: the "last render" slot must
        // keep the render before it, not the un-bound `?` statement.
        let (host, _guard) = test_host();
        set_model(WorkbenchModel::new(
            "select id from user where name = 'x'",
            Vec::new(),
            "MySQL",
        ));
        set_model(WorkbenchModel::new(
            "select id from user where id = ?",
            Vec::new(),
            "MySQL",
        ));
        send(json!({ "op": "preview-params", "values": ["42"] }));
        send(json!({ "op": "preview-diff" }));
        let (diff, _) = host.opened_diffs().last().expect("a diff").clone();
        assert_eq!(
            diff.left.as_deref(),
            Some("select id from user where name = 'x'"),
            "the previous render survives a value edit"
        );
        assert_eq!(
            diff.right.as_deref(),
            Some("select id from user where id = 42"),
            "and this render carries the bound value"
        );
    }

    #[test]
    fn storing_the_same_statement_again_keeps_the_previous_render() {
        // A refresh, or a condition toggle that changed nothing, re-stores the
        // same SQL: the render before it is still "the last render".
        let (host, _guard) = test_host();
        set_model(WorkbenchModel::new("select 1", Vec::new(), "MySQL"));
        set_model(WorkbenchModel::new("select 2", Vec::new(), "MySQL"));
        set_model(WorkbenchModel::new("select 2", Vec::new(), "MySQL"));
        send(json!({ "op": "preview-diff" }));
        let (diff, _) = host.opened_diffs()[0].clone();
        assert_eq!(diff.left.as_deref(), Some("select 1"));
        assert_eq!(diff.right.as_deref(), Some("select 2"));
    }

    #[test]
    fn clearing_forgets_the_previous_render() {
        let (host, _guard) = test_host();
        set_model(WorkbenchModel::new("select 1", Vec::new(), "MySQL"));
        set_model(WorkbenchModel::new("select 2", Vec::new(), "MySQL"));
        clear();
        let mut again = WorkbenchModel::new("select 3", Vec::new(), "MySQL");
        again.raw = "select 3 -- typed".to_string();
        set_model(again);
        send(json!({ "op": "preview-diff" }));
        let (diff, _) = host.opened_diffs()[0].clone();
        assert_eq!(
            diff.left.as_deref(),
            Some("select 3 -- typed"),
            "after a clear there is no last render: the source text is back"
        );
    }

    // B-57: a condition with no boolean prefix is fixed; the batch actions
    // skip it unless 含固定 is ticked.

    #[test]
    fn a_plain_wrapper_condition_is_fixed_and_a_prefixed_one_is_not() {
        let (_host, _guard) = test_host();
        // A two-leaf group: a single-leaf `.and(w -> …)` is flattened by the
        // parser into the leaf itself, so it would not exercise a group row.
        let chain = "new LambdaQueryWrapper<User>()\n\
                     .eq(User::getStatus, 1)\n\
                     .eq(hasName, User::getUsername, name)\n\
                     .and(w -> w.eq(User::getId, 1).or().eq(User::getId, 2))";
        let model = wrapper_model(chain, &entity(), false, "MySQL", &Default::default());
        let by_label = |needle: &str| {
            model
                .conditions
                .iter()
                .find(|c| c.label.contains(needle))
                .unwrap_or_else(|| {
                    panic!("no condition containing {needle}: {:?}", model.conditions)
                })
        };
        assert!(
            by_label("status").fixed,
            "eq(\"status\", 1) has no boolean prefix: fixed (the reference's flagSource == null)"
        );
        assert!(
            !by_label("username").fixed,
            "eq(hasName, …) carries a runtime prefix: switchable"
        );
        // A nested leaf written plain is fixed too (the reference's
        // `flagSource == null`). Looked up by id, because the group row's label
        // `(id = 1 OR id = 2)` contains the leaf's text as well.
        let nested = model
            .conditions
            .iter()
            .find(|c| c.id == "c2.0")
            .unwrap_or_else(|| panic!("no nested leaf c2.0: {:?}", model.conditions));
        assert!(
            nested.fixed,
            "a nested leaf written plain is fixed too: {:?}",
            nested
        );
        // The group row itself is a row the reader can switch as a whole.
        assert!(
            model
                .conditions
                .iter()
                .filter(|c| c.label.starts_with('('))
                .all(|c| !c.fixed),
            "a group row is never fixed"
        );
        // The flag round-trips through the push.
        set_model(model);
        let pushed = tab()["model"]["conditions"].clone();
        assert_eq!(pushed.as_array().map(Vec::len), Some(5));
        assert!(
            pushed
                .as_array()
                .unwrap()
                .iter()
                .any(|c| c["fixed"] == true),
            "the page receives the fixed mark"
        );
    }

    #[test]
    fn a_mapper_condition_is_never_fixed() {
        let (_host, _guard) = test_host();
        let model = render_input(
            "<mapper namespace=\"m\"><select id=\"s\">select 1 <if test=\"id != null\">where id = #{id}</if></select></mapper>",
            KIND_XML,
            "MySQL",
        );
        assert!(!model.conditions.is_empty());
        assert!(
            model.conditions.iter().all(|c| !c.fixed),
            "a `<if>` row's switch is the test expression itself: {:?}",
            model.conditions
        );
    }

    #[test]
    fn the_page_skips_fixed_rows_in_the_batch_actions_unless_asked() {
        let module = include_str!("../../web/preview.js");
        for wiring in [
            "const inScope = function (condition) { return pvIncludeFixed || !condition.fixed; };",
            "if (condition && !inScope(condition)) { continue; }",
            "if (!condition || (condition.fixed && !pvIncludeFixed)) { continue; }",
            "pvIncludeFixed = !!fixedScopeBox.checked;",
            "row.setAttribute('data-cond-fixed', '1');",
            "wrap.hidden = !relevant;",
        ] {
            assert!(module.contains(wiring), "missing wiring: {wiring}");
        }
        // The scope is page state, never persisted: no storage, no post of
        // the flag (the reference keeps it in memory for the same reason).
        assert!(
            !module.contains("preview-fixed-scope"),
            "含固定 must not become a message: it is page state only"
        );
        for text in ["fixedScope", "fixedTag", "fixedConditionNote"] {
            assert!(
                module.contains(&format!("{text}:")),
                "the page's own text table names {text}"
            );
        }
        let css = include_str!("../../web/preview.css");
        assert!(
            css.contains(".pv-root .pv-cond-scope {"),
            "the scope checkbox has a style"
        );
        assert!(
            css.contains(".pv-root #pvTabBody[data-pvpane=\"sql\"] {"),
            "the SQL tab soft-wraps (B-53), scoped to the SQL pane alone"
        );
        assert!(
            css.contains("white-space: pre-wrap; overflow-wrap: anywhere;"),
            "and the wrap is a real wrap, with a break-anywhere fallback for a \
             single over-long token"
        );
    }

    #[test]
    fn the_share_op_copies_the_sql_and_stays_offline() {
        let (host, _guard) = test_host();
        set_model(WorkbenchModel::new(
            "select 2 from dual",
            Vec::new(),
            "MySQL",
        ));
        send(json!({ "op": "preview-share" }));
        assert_eq!(host.clipboard().as_deref(), Some("select 2 from dual"));
        assert_eq!(tab()["status"]["text"], t("view.workbench.status.shared"));
        assert_eq!(
            tab()["replaceInput"],
            false,
            "sharing leaves the input box alone"
        );
    }

    #[test]
    fn sharing_without_sql_reports_it_and_leaves_the_clipboard_alone() {
        let (host, _guard) = test_host();
        send(json!({ "op": "preview-share" }));
        assert!(host.clipboard().is_none());
        assert_eq!(
            tab()["status"]["text"],
            t("view.workbench.status.share_empty")
        );
    }

    #[test]
    fn the_qualify_op_refuses_because_the_renderer_owns_the_flag() {
        let (host, _guard) = test_host();
        set_model(WorkbenchModel::new(
            "select id from user",
            Vec::new(),
            "MySQL",
        ));
        send(json!({ "op": "preview-qualify" }));
        assert_eq!(
            tab()["status"]["text"],
            t("view.workbench.status.qualify_refused")
        );
        // The refusal never rewrites the SQL: nothing here guesses table names.
        assert_eq!(model().sql, "select id from user");
        assert!(host.opened_diffs().is_empty());
    }

    // C06 / C07 / C14 (lane W2-2) -----------------------------------------

    /// A mapper with two plain conditions, a collection-named one and a null
    /// check: enough to exercise names, classes and the default-truth rule.
    const DYNAMIC_MAPPER: &str = r#"<mapper namespace="com.example.UserMapper">
        <select id="find">
            SELECT id, name FROM users
            <where>
                <if test="id != null">AND id = #{id,jdbcType=BIGINT}</if>
                <if test="name != null">AND name = #{name}</if>
                <if test="ids != null">AND id IN (#{ids})</if>
                <if test="nickname == null">AND nickname IS NULL</if>
            </where>
        </select>
        <delete id="remove">DELETE FROM users WHERE id = #{id}</delete>
    </mapper>"#;

    #[test]
    fn a_mapper_render_names_its_parameters_and_lists_its_conditions() {
        let (_host, _guard) = test_host();
        send(json!({ "op": "preview-render", "text": DYNAMIC_MAPPER }));
        let current = model();
        assert_eq!(current.kind, KIND_XML);
        assert_eq!(current.confidence, "exact");
        // The statement's shape is what the preview shows: the conditions that
        // add a clause are on by default, so the placeholders exist.
        assert_eq!(
            compact(&current.sql),
            "SELECT id, name FROM users WHERE id = ? AND name = ? AND id IN (?)"
        );
        assert_eq!(current.parameters.len(), current.params.len());
        let names: Vec<&str> = current
            .parameters
            .iter()
            .map(|param| param.name.as_str())
            .collect();
        assert_eq!(names, vec!["id", "name", "ids"], "the `#{{}}` names");
        // The declared class wins; a collection name is the reference's
        // heuristic; the rest stay unknown (there is no type information).
        let id = &current.parameters[0];
        assert_eq!(id.kind, "number");
        assert_eq!(id.kind_source, "declared");
        assert!(!id.placeholder.is_empty(), "a number hint");
        assert_eq!(id.value, "", "a null value is an empty box");
        let name = &current.parameters[1];
        assert_eq!(name.kind, "unknown");
        let ids = &current.parameters[2];
        assert_eq!(ids.kind, "collection");
        assert_eq!(ids.kind_source, "inferred");
        // Four conditions, the null check off by default (the reference's
        // defaultTruth), the rest on.
        assert_eq!(current.conditions.len(), 4);
        let labels: Vec<&str> = current
            .conditions
            .iter()
            .map(|condition| condition.label.as_str())
            .collect();
        assert_eq!(
            labels,
            vec![
                "id != null",
                "name != null",
                "ids != null",
                "nickname == null"
            ]
        );
        assert!(current.conditions[..3].iter().all(|c| c.enabled));
        assert!(!current.conditions[3].enabled, "a null check starts off");
        assert!(current.conditions.iter().all(|c| c.kind == "if"));

        let state = tab();
        assert_eq!(state["model"]["parameters"][0]["name"], "id");
        assert_eq!(state["model"]["conditions"][0]["enabled"], true);
    }

    #[test]
    fn a_condition_switch_re_renders_the_statement() {
        let (_host, _guard) = test_host();
        send(json!({ "op": "preview-render", "text": DYNAMIC_MAPPER }));
        let before = model();
        // Drain the one-shot flag the render set, so the assertion below is
        // about the switch op and nothing else.
        let _ = tab();
        let target = before.conditions[0].id.clone();

        let mut map = serde_json::Map::new();
        map.insert(target.clone(), Value::Bool(false));
        send(json!({ "op": "preview-conditions", "conditions": map }));
        let after = model();
        assert_eq!(
            compact(&after.sql),
            "SELECT id, name FROM users WHERE name = ? AND id IN (?)",
            "the unchecked branch is gone"
        );
        assert_eq!(after.parameters.len(), 2);
        assert!(
            after.parameters.iter().all(|param| param.name != "id"),
            "and so is its parameter"
        );
        let switched = after
            .conditions
            .iter()
            .find(|condition| condition.id == target)
            .expect("the condition stays listed");
        assert!(!switched.enabled);
        // The input box is not rewritten: a switch is not an edit.
        assert_eq!(tab()["replaceInput"], false);

        // Turning it back on restores the full shape (the host kept the
        // document it rendered from).
        let mut back = serde_json::Map::new();
        back.insert(target, Value::Bool(true));
        send(json!({ "op": "preview-conditions", "conditions": back }));
        assert_eq!(compact(&model().sql), compact(&before.sql));
    }

    #[test]
    fn an_unknown_condition_id_is_ignored() {
        let (host, _guard) = test_host();
        send(json!({ "op": "preview-render", "text": DYNAMIC_MAPPER }));
        let before = model();
        send(json!({ "op": "preview-conditions", "conditions": { "no.such.id": false } }));
        assert_eq!(model().sql, before.sql);
        // Nothing was re-rendered, so nothing was pushed through the outputs.
        assert!(!host.output().contains_key(common::CHANNEL));
    }

    #[test]
    fn a_new_render_starts_from_the_statement_defaults() {
        // The switches belong to the document: typing a new one must not apply
        // the old ids to it.
        let (_host, _guard) = test_host();
        send(json!({ "op": "preview-render", "text": DYNAMIC_MAPPER }));
        let target = model().conditions[0].id.clone();
        let mut off = serde_json::Map::new();
        off.insert(target, Value::Bool(false));
        send(json!({ "op": "preview-conditions", "conditions": off }));
        assert_eq!(model().parameters.len(), 2);
        send(json!({ "op": "preview-render", "text": DYNAMIC_MAPPER }));
        assert_eq!(
            model().parameters.len(),
            3,
            "a fresh render is back to the defaults"
        );
    }

    #[test]
    fn a_foreach_render_names_its_items() {
        // The values are only collectable when the collection has entries; with
        // the preview's empty parameter map a `<foreach>` expands to nothing,
        // so the item naming is asserted on a render that does bind a list.
        let _host = MockHost::install();
        let (set, _issues) = MapperSet::load(&[(
            "<t>",
            "<mapper namespace=\"a\"><select id=\"s\">SELECT * FROM t WHERE id IN <foreach collection=\"ids\" item=\"x\" open=\"(\" separator=\",\" close=\")\">#{x}</foreach></select></mapper>",
        )]);
        let detailed =
            set.render_detailed("s", &json!({"ids": [1, 2]}), ConditionSwitches::Defaults);
        assert_eq!(detailed.params.len(), 2);
        let mut model = WorkbenchModel::new("", Vec::new(), "MySQL");
        apply_parameters(&mut model, &detailed);
        let names: Vec<&str> = model
            .parameters
            .iter()
            .map(|param| param.name.as_str())
            .collect();
        assert_eq!(names, vec!["x", "x"]);
        assert_eq!(model.params, vec!["1", "2"]);
    }

    #[test]
    fn a_foreach_parameter_shows_the_item_name() {
        assert_eq!(readable_parameter_name("__frch_x_0"), "x");
        assert_eq!(readable_parameter_name("__frch_criterion_12"), "criterion");
        assert_eq!(readable_parameter_name("id"), "id");
        assert_eq!(readable_parameter_name("user.name"), "user.name");
        assert_eq!(readable_parameter_name("__frch_plain"), "plain");
    }

    #[test]
    fn the_interceptors_are_off_until_the_settings_page_turns_them_on() {
        let (_host, _guard) = test_host();
        send(json!({ "op": "preview-render", "text": DYNAMIC_MAPPER }));
        let current = model();
        assert_eq!(current.confidence, "exact");
        assert!(!current.sql.contains("deleted"));
        assert!(!current.sql.contains("LIMIT"));
        assert!(
            !current.reason.contains("preview.intercept"),
            "nothing was simulated: {}",
            current.reason
        );
    }

    #[test]
    fn the_switched_on_interceptors_rewrite_the_render() {
        let (host, _guard) = test_host();
        host.set_setting("preview.injectLogicDelete", "true");
        host.set_setting("preview.injectTenantLine", "true");
        host.set_setting("preview.paginationSim", "true");
        host.set_setting("preview.paginationCurrent", "2");
        host.set_setting("preview.paginationSize", "20");
        send(json!({
            "op": "preview-render",
            "text": "<mapper namespace=\"a\"><select id=\"s\">SELECT id FROM user WHERE name = #{name}</select></mapper>",
        }));
        let current = model();
        assert_eq!(
            compact(&current.sql),
            "SELECT id FROM user WHERE name = ? AND deleted = 0 AND tenant_id = ? LIMIT ?, ?"
        );
        // The statement's own placeholder first, then the injected ones, so
        // the values stay aligned with the SQL.
        assert_eq!(current.params, vec!["", "1", "20", "20"]);
        assert_eq!(current.parameters.len(), 4);
        assert!(current.parameters[1].injected);
        assert_eq!(current.parameters[1].name, "tenant_id");
        assert_eq!(current.parameters[2].name, "page.offset");
        assert_eq!(current.parameters[3].name, "page.size");
        assert!(
            current.reason.contains("preview.intercept.logicDelete"),
            "{}",
            current.reason
        );
        assert!(current.reason.contains("preview.intercept.tenant"));
        assert!(current.reason.contains("preview.intercept.pagination"));
    }

    #[test]
    fn the_table_prefix_rewrites_tables_and_marks_the_render_partial() {
        // Product rule: a table position found by a text heuristic is never
        // `exact`, so the render says `partial` and the reason says why.
        let (host, _guard) = test_host();
        host.set_setting("table.prefix", "\"sys_\"");
        send(json!({
            "op": "preview-render",
            "text": "<mapper namespace=\"a\"><select id=\"s\">SELECT u.id FROM user u JOIN dept d ON d.id = u.dept_id WHERE u.id = #{id}</select></mapper>",
        }));
        let current = model();
        assert_eq!(current.confidence, "partial");
        assert!(
            compact(&current.sql).contains("FROM sys_user u JOIN sys_dept d"),
            "{}",
            current.sql
        );
        assert!(current.reason.contains("preview.intercept.tablePrefix"));
        // The reason keeps its `[key]` shape, so the page's banner still shows
        // machine-readable keys.
        assert!(current.reason.lines().all(|line| line.starts_with('[')));
    }

    #[test]
    fn the_other_three_table_rows_reach_the_interceptor() {
        // `table.suffix` / `table.removePrefix` / `table.removeSuffix` are the
        // Table Mapping page's remaining rows: the render strips first, then
        // adds, exactly like `table.prefix`.
        let (host, _guard) = test_host();
        host.set_setting("table.prefix", "\"sys_\"");
        host.set_setting("table.suffix", "\"_bak\"");
        host.set_setting("table.removePrefix", "\"t_\"");
        host.set_setting("table.removeSuffix", "\"_t\"");
        send(json!({
            "op": "preview-render",
            "text": "<mapper namespace=\"a\"><select id=\"s\">SELECT id FROM t_user_t</select></mapper>",
        }));
        let current = model();
        assert_eq!(current.confidence, "partial");
        assert_eq!(current.sql.trim(), "SELECT id FROM sys_user_bak");
        for key in [
            "preview.intercept.tablePrefix",
            "preview.intercept.tableSuffix",
            "preview.intercept.removeTablePrefix",
            "preview.intercept.removeTableSuffix",
        ] {
            assert!(
                current.reason.contains(key),
                "missing {key}: {}",
                current.reason
            );
        }
    }

    #[test]
    fn the_parameter_and_condition_lists_round_trip_through_json() {
        let mut model = sample();
        model.parameters = vec![ParamView {
            name: "id".to_string(),
            kind: "number".to_string(),
            kind_source: "declared".to_string(),
            placeholder: "number".to_string(),
            value: "1".to_string(),
            warning: String::new(),
            injected: false,
            like_position: String::new(),
        }];
        model.conditions = vec![ConditionView {
            id: "0.1".to_string(),
            label: "id != null".to_string(),
            enabled: true,
            kind: "if".to_string(),
            group: String::new(),
            flag: String::new(),
            flag_source: String::new(),
            fixed: false,
        }];
        let text = serde_json::to_string(&model).unwrap();
        let back: WorkbenchModel = serde_json::from_str(&text).unwrap();
        assert_eq!(back, model);
        // An older push without the two fields decodes with empty lists.
        let decoded: WorkbenchModel =
            serde_json::from_str(r#"{"sql":"select 1","dialect":"MySQL"}"#).unwrap();
        assert!(decoded.parameters.is_empty());
        assert!(decoded.conditions.is_empty());
    }

    #[test]
    fn a_condition_row_carries_its_boolean_prefix_through_json() {
        let mut model = sample();
        model.conditions = vec![
            ConditionView {
                id: "c0".to_string(),
                label: "status = 'A'".to_string(),
                enabled: true,
                kind: KIND_WRAPPER.to_string(),
                group: String::new(),
                flag: "default_true".to_string(),
                flag_source: "StringUtils.hasText(query.getUsername())".to_string(),
                // A prefixed leaf is switchable: not fixed.
                fixed: false,
            },
            // A mapper `<if>` row has no boolean prefix argument at all.
            ConditionView {
                id: "0.1".to_string(),
                label: "id != null".to_string(),
                enabled: true,
                kind: "if".to_string(),
                group: String::new(),
                flag: String::new(),
                flag_source: String::new(),
                fixed: false,
            },
        ];
        let value = serde_json::to_value(&model).unwrap();
        let rows = value["conditions"]
            .as_array()
            .expect("conditions is an array");
        assert_eq!(rows[0]["flag"], "default_true");
        assert_eq!(
            rows[0]["flag_source"],
            "StringUtils.hasText(query.getUsername())"
        );
        assert_eq!(rows[1]["flag"], "");
        assert_eq!(rows[1]["flag_source"], "");
        // The two fields are `#[serde(default)]`, so a push from a build that
        // predates them still decodes into an empty flag rather than failing.
        let decoded: ConditionView =
            serde_json::from_str(r#"{"id":"c0","label":"x","enabled":true}"#)
                .expect("an older row decodes");
        assert_eq!(decoded.flag, "");
        assert_eq!(decoded.flag_source, "");
    }

    #[test]
    fn repeated_render_notes_collapse_to_one_line() {
        // The reader reported three identical `render.note` lines: a render can
        // attach the same diagnostic once per condition.
        //
        // `wrapper.render.note` is an explanation key, so the one surviving
        // line lands in the notes stream, not the reasons one.
        let (host, _guard) = test_host();
        let note = || crate::core::xml::Note {
            message_key: "wrapper.render.note".to_string(),
            detail: "the chain has two groups".to_string(),
        };
        let out = RenderOutput {
            sql: "select 1".to_string(),
            params: Vec::new(),
            confidence: Confidence::Exact,
            notes: vec![note(), note(), note()],
            message_keys: vec!["wrapper.render.note".to_string()],
            has_dollar_raw_segments: false,
            dollar_raw_count: 0,
        };
        host.set_locale("zh-CN");
        let (notes, reasons) = diagnostic_lines(&out);
        assert_eq!(notes.len(), 1, "{notes:?}");
        assert_eq!(
            notes[0],
            "[wrapper.render.note] 包装器渲染说明（the chain has two groups）"
        );
        assert!(
            reasons.is_empty(),
            "an explanation is not a reason: {reasons:?}"
        );
        host.set_locale("en");
    }

    #[test]
    fn the_page_draws_the_named_parameter_rows_and_the_condition_list() {
        let module = include_str!("../../web/preview.js");
        let css = include_str!("../../web/preview.css");
        for id in [
            "pvConditions",
            "pvConditionsList",
            "pvConditionsAll",
            "pvConditionsClear",
        ] {
            assert!(module.contains(&format!("id=\"{id}\"")), "missing {id}");
        }
        assert!(
            module.contains("op: 'preview-conditions'"),
            "a checkbox posts its own op"
        );
        assert!(module.contains("model.parameters"), "the rows are named");
        assert!(
            module.contains("updateConditionsToggle"),
            "all / none is one flipping toggle"
        );
        // The reference row is name + value + warning mark; the type is carried
        // by the placeholder, not a chip.
        assert!(css.contains(".pv-root .pv-param-warn"));
        assert!(!module.contains("pv-param-kind"));
        assert!(css.contains(".pv-root .pv-cond-row"));
        // W6: the wrapper row's boolean-prefix annotation.
        assert!(
            module.contains("pv-cond-flag"),
            "the flag span is drawn by the page"
        );
        assert!(
            css.contains(".pv-root .pv-cond-flag"),
            "the flag span has a style"
        );
    }

    // Wrapper preview (the "Wrappers" source) ---------------------------

    fn entity() -> wrapper::EntityColumns {
        wrapper::EntityColumns::new("User", "user")
            .with_column("id", "id", "bigint")
            .with_column("username", "username", "varchar")
            .with_column("status", "status", "int")
    }

    const WRAPPER_CHAIN: &str = "new LambdaQueryWrapper<User>()\n\
        .eq(User::getUsername, username)\n\
        .eq(User::getStatus, status)";

    #[test]
    fn a_wrapper_render_names_the_table_and_the_parameter_sources() {
        let model = wrapper_model(
            WRAPPER_CHAIN,
            &entity(),
            false,
            "MySQL",
            &Default::default(),
        );
        assert_eq!(model.kind, KIND_WRAPPER);
        assert_eq!(model.table, "user");
        // A value bound from a runtime expression is not something the text can
        // know: the render stays `partial`.
        assert_eq!(model.confidence, "partial");
        // But "the reader has not typed it yet" is not a failed restoration:
        // the row is in the parameter column, so the banner says nothing about
        // it (the reference's `renderParamValue` treats it the same way).
        assert!(
            !model.reason.contains("wrapper.param_value"),
            "{}",
            model.reason
        );
        // MySQL quotes identifiers; the table the chain names is the one the
        // statement touches.
        assert!(model.sql.contains("`user`"), "{}", model.sql);
        // One row per `?`, named after the runtime expression the chain binds.
        assert_eq!(model.params.len(), model.sql.matches('?').count());
        // The row carries the `#{}` property, not a rendered label: the page
        // prefixes the `#` itself, so a `#` here would show up doubled.
        assert!(
            model.parameters.iter().any(|row| row.name == "username"),
            "{:?}",
            model.parameters
        );
        assert!(
            model
                .parameters
                .iter()
                .all(|row| !row.name.contains('#') && row.like_position.is_empty()),
            "an `eq` row is neither a label nor a fuzzy value: {:?}",
            model.parameters
        );
        assert!(
            model.parameters.iter().all(|row| row.value.is_empty()),
            "a runtime expression has no value until the reader types one"
        );
        // One checkbox per condition, all on, labelled as a wrapper row.
        assert_eq!(model.conditions.len(), 2);
        assert!(
            model
                .conditions
                .iter()
                .all(|condition| condition.enabled && condition.kind == KIND_WRAPPER)
        );
        assert!(model.raw.contains("LambdaQueryWrapper"));
    }

    /// The lane seam: the analyzer decides which `?` is a fuzzy comparison and
    /// which side its `%` belongs to, the preview carries that side into the
    /// parameter row, and typing a value writes the pattern — the reference's
    /// `renderLike` + `renderParamValue` pair, end to end.
    #[test]
    fn a_like_parameter_backfills_on_the_side_the_chain_asked_for() {
        let (_host, _guard) = test_host();
        let columns = wrapper::EntityColumns::new("User", "user")
            .with_column("id", "id", "bigint")
            .with_column("username", "username", "varchar")
            .with_column("email", "email", "varchar")
            .with_column("password", "password", "varchar")
            .with_column("remark", "remark", "varchar");
        let chain = "new QueryWrapper<User>()\n\
            .likeLeft(\"username\", keyword)\n\
            .notLike(\"email\", \"test\")\n\
            .notLikeRight(true, \"password\", \"123\")\n\
            .notLikeLeft(\"remark\", \"tmp\")";
        let rendered = wrapper_model(chain, &columns, false, "MySQL", &Default::default());
        // The chain's own literals keep their `%` at render time; only `keyword`
        // is a `?`, and both its name and its wildcard side come from the chain.
        assert!(
            rendered.sql.contains("email NOT LIKE '%test%'"),
            "{}",
            rendered.sql
        );
        assert!(
            rendered.sql.contains("password NOT LIKE '123%'"),
            "{}",
            rendered.sql
        );
        assert!(
            rendered.sql.contains("remark NOT LIKE '%tmp'"),
            "{}",
            rendered.sql
        );
        assert_eq!(rendered.params.len(), 1);
        assert_eq!(rendered.parameters[0].name, "keyword");
        assert_eq!(rendered.parameters[0].like_position, "left");
        assert!(
            !rendered.reason.contains("wrapper.param_value"),
            "a fillable parameter is not a failed restoration: {}",
            rendered.reason
        );
        // The box keeps the raw text; only the SQL carries the wildcard, so the
        // next edit cannot accumulate `%` on top of `%`.
        set_model(rendered);
        send(json!({ "op": "preview-params", "values": ["abc"] }));
        assert!(
            model().sql.contains("username LIKE '%abc'"),
            "{}",
            model().sql
        );
        assert_eq!(model().params, vec!["abc".to_string()]);
    }

    #[test]
    fn a_switched_off_wrapper_branch_leaves_the_sql_and_the_rows_behind() {
        let mut disabled = std::collections::BTreeSet::new();
        disabled.insert("c1".to_string());
        let model = wrapper_model(WRAPPER_CHAIN, &entity(), false, "MySQL", &disabled);
        // The chain keeps both rows; only the second one is off.
        assert_eq!(model.conditions.len(), 2);
        assert!(model.conditions[0].enabled);
        assert!(!model.conditions[1].enabled);
        assert_eq!(model.params.len(), 1);
        assert!(!model.sql.contains("status"), "{}", model.sql);
    }

    #[test]
    fn an_unresolved_wrapper_keeps_the_kind_and_ships_no_sql() {
        // No table, no statement: the render is unresolved and says why.
        // The reason text now reads the IDE language, so the host must exist.
        let (host, _guard) = test_host();
        let columns = wrapper::EntityColumns::default();
        let model = wrapper_model(WRAPPER_CHAIN, &columns, false, "MySQL", &Default::default());
        assert_eq!(model.kind, KIND_WRAPPER);
        assert_eq!(model.confidence, "unresolved");
        assert!(model.sql.is_empty());
        assert!(model.parameters.is_empty());
        assert!(
            model.reason.contains("wrapper.table_unknown"),
            "{}",
            model.reason
        );
        // A Chinese IDE reads the key's translated text (the English context
        // sentence stays as a parenthetical; the `[key]` prefix is stable).
        host.set_locale("zh-CN");
        let model = wrapper_model(WRAPPER_CHAIN, &columns, false, "MySQL", &Default::default());
        // The renderer's own sentence is an explanation (`wrapper.render.note`),
        // so it goes to `notes`; `wrapper.table_unknown` is a real reason and
        // stays in `reason` even though the same render carries both.
        assert!(
            model
                .notes
                .contains("[wrapper.render.note] 包装器渲染说明（"),
            "{}",
            model.notes
        );
        assert!(
            model.reason.contains("[wrapper.table_unknown]"),
            "{}",
            model.reason
        );
        assert!(
            !model.reason.contains("wrapper.render.note"),
            "an explanation is not a reason: {}",
            model.reason
        );
        host.set_locale("en");
    }

    /// 真机回归（2026-12-04 截图）：预览渲染成功、SQL 也对，却在「未能还原的原因」
    /// 下多出四行说明（三条 `[wrapper.render.note]` + 一条
    /// `[wrapper.condition_runtime]`），整块看着像失败。
    ///
    /// 判定规则：`wrapper.render.note` / `wrapper.condition_runtime` 是**说明**，
    /// 进 `notes`；其余键（含没有 note 的键）是**原因**，进 `reason`。
    const RUNTIME_CONDITION_CHAIN: &str = "new LambdaQueryWrapper<User>()\n\
        .eq(StringUtils.hasText(query.getUsername()), User::getUsername, query.getUsername())\n\
        .eq(User::getStatus, status)";

    #[test]
    fn an_explained_wrapper_render_keeps_its_notes_out_of_the_reasons() {
        let (_host, _guard) = test_host();
        let model = wrapper_model(
            RUNTIME_CONDITION_CHAIN,
            &entity(),
            false,
            "MySQL",
            &Default::default(),
        );
        // The render happened: a runtime condition renders as if it held.
        assert_eq!(model.confidence, "partial");
        assert!(!model.sql.is_empty(), "the SQL is the point");
        assert!(
            model.notes.contains("[wrapper.render.note]"),
            "the renderer's sentence is a note: {}",
            model.notes
        );
        assert!(
            model.notes.contains(sources::KEY_WRAPPER_CONDITION_RUNTIME),
            "the runtime-condition key is a note too: {}",
            model.notes
        );
        // The reader's screenshot: neither line may reach the reasons, so the
        // page's "why it could not be rendered" block stays empty here.
        assert!(
            !model.reason.contains(sources::KEY_WRAPPER_NOTE),
            "{}",
            model.reason
        );
        assert!(
            model.reason.is_empty(),
            "no failure to report: {}",
            model.reason
        );
    }

    #[test]
    fn the_state_carries_the_notes_beside_the_reasons() {
        let (_host, _guard) = test_host();
        // The same wrapper render, pushed through the state the page reads.
        set_model(wrapper_model(
            RUNTIME_CONDITION_CHAIN,
            &entity(),
            false,
            "MySQL",
            &Default::default(),
        ));
        let state = tab();
        let notes = state["model"]["notes"].as_str().expect("the notes");
        assert!(
            notes.contains(sources::KEY_WRAPPER_CONDITION_RUNTIME),
            "{notes}"
        );
        assert_eq!(
            state["model"]["reason"].as_str().unwrap_or_default(),
            "",
            "a render that happened reports no reason"
        );
        // A clean render clears both, so a later push cannot show a stale block.
        send(json!({ "op": "preview-render", "text": "select 1" }));
        let state = tab();
        assert_eq!(state["model"]["notes"].as_str().unwrap_or_default(), "");
        assert_eq!(state["model"]["reason"].as_str().unwrap_or_default(), "");
    }

    #[test]
    fn the_condition_op_re_renders_a_wrapper_chain() {
        let (_host, _guard) = test_host();
        let rendered = wrapper_model(
            WRAPPER_CHAIN,
            &entity(),
            false,
            "MySQL",
            &Default::default(),
        );
        assert!(rendered.sql.contains("status"), "{}", rendered.sql);
        set_model(rendered);
        set_wrapper_context(Some(WrapperContext {
            text: WRAPPER_CHAIN.to_string(),
            columns: entity(),
            derived: false,
        }));

        send(json!({"op": "preview-conditions", "conditions": {"c1": false}}));

        let after = model();
        assert!(!after.sql.contains("status"), "{}", after.sql);
        assert_eq!(after.conditions.len(), 2);
        assert!(!after.conditions[1].enabled);
        // The projection survives the re-render, so the next switch still works.
        assert!(wrapper_context().is_some());
    }

    /// A `false`-prefixed condition is a row the page draws unchecked: the
    /// reference keeps it with `defaultEnabled = false` rather than dropping
    /// it, so the reader can see a condition was written and skipped. It is
    /// still absent from the SQL and from the parameter list.
    #[test]
    fn an_always_false_wrapper_row_is_listed_disabled() {
        let (_host, _guard) = test_host();
        let chain = "new LambdaQueryWrapper<User>()\n\
            .eq(false, User::getStatus, 1)\n\
            .eq(User::getUsername, username)";
        let model = wrapper_model(chain, &entity(), false, "MySQL", &Default::default());

        assert!(model.sql.contains("username = ?"), "{}", model.sql);
        assert!(!model.sql.contains("status"), "{}", model.sql);
        assert_eq!(model.parameters.len(), 1, "{:?}", model.parameters);

        assert_eq!(model.conditions.len(), 2, "{:?}", model.conditions);
        assert_eq!(model.conditions[0].label, "status = 1");
        assert!(!model.conditions[0].enabled, "{:?}", model.conditions[0]);
        assert_eq!(model.conditions[0].flag, "always_false");
        assert_eq!(model.conditions[0].flag_source, "false");
        // The unskipped row is unaffected.
        assert!(model.conditions[1].enabled, "{:?}", model.conditions[1]);
        assert_eq!(model.conditions[1].flag, "");
    }

    #[test]
    fn a_parameter_edit_keeps_the_wrapper_projection_and_its_conditions() {
        let (_host, _guard) = test_host();
        let rendered = wrapper_model(
            WRAPPER_CHAIN,
            &entity(),
            false,
            "MySQL",
            &Default::default(),
        );
        set_model(rendered);
        set_wrapper_context(Some(WrapperContext {
            text: WRAPPER_CHAIN.to_string(),
            columns: entity(),
            derived: false,
        }));
        preview_store().conditions = condition_switches(&model());

        send(json!({"op": "preview-params", "values": ["42", "1"]}));

        let after = model();
        assert!(after.sql.contains("username = 42"), "{}", after.sql);
        // The rebind is the same render with one value written in: the
        // projection has to survive, or a later checkbox switch would stop
        // working.
        assert!(wrapper_context().is_some());
        send(json!({"op": "preview-conditions", "conditions": {"c1": false}}));
        assert!(!model().sql.contains("status"), "{}", model().sql);
    }

    #[test]
    fn a_wrapper_condition_op_without_a_wrapper_context_changes_nothing() {
        let (_host, _guard) = test_host();
        let rendered = wrapper_model(
            WRAPPER_CHAIN,
            &entity(),
            false,
            "MySQL",
            &Default::default(),
        );
        set_model(rendered);
        // No context (the model was set by hand): the op is a no-op, not a panic
        // and not a mapper re-render of wrapper text.
        send(json!({"op": "preview-conditions", "conditions": {"c1": false}}));
        assert!(model().conditions[1].enabled);
    }

    #[test]
    fn the_wrapper_kind_has_its_own_label_and_the_footer_buttons_draw_text() {
        let module = include_str!("../../web/preview.js");
        let css = include_str!("../../web/preview.css");
        assert!(module.contains("kindWrapper"), "the page names the kind");
        assert!(module.contains("m.kind === 'wrapper'"), "the page maps it");
        // The tab's Execute / Copy are text buttons: without the whitelist they
        // collapse to 16 px squares with no label (found by the acceptance run).
        assert!(
            css.contains(".pv-tab-actions .btn [data-btnlabel]"),
            "the tab footer needs its own display rule"
        );
    }

    // B-41 / B-42: 参数命名方案与参数历史。

    /// A render with two named parameters, the shape a mapper statement has.
    fn two_param_model() -> WorkbenchModel {
        let mut model = WorkbenchModel::new(
            "select id from user where id = ? and status = ?",
            Vec::new(),
            "MySQL",
        );
        model.confidence = "exact".to_string();
        model.params = vec![String::new(), String::new()];
        model.parameters = vec![
            ParamView {
                name: "id".to_string(),
                kind: "number".to_string(),
                kind_source: "inferred".to_string(),
                placeholder: String::new(),
                value: String::new(),
                warning: String::new(),
                injected: false,
                like_position: String::new(),
            },
            ParamView {
                name: "status".to_string(),
                kind: "number".to_string(),
                kind_source: "inferred".to_string(),
                placeholder: String::new(),
                value: String::new(),
                warning: String::new(),
                injected: false,
                like_position: String::new(),
            },
        ];
        model
    }

    #[test]
    fn a_named_scheme_survives_a_reopen_and_fills_the_values_in() {
        let (_host, _guard) = test_host();
        set_model(two_param_model());
        send(json!({
            "op": "preview-preset-save",
            "name": "按 id 查",
            "values": ["42", "1"],
        }));
        // The scheme is in the storage, not only in the panel's memory.
        let stored = openidea_plugin::host::storage::get(PRESET_KEY)
            .expect("the mock grants storage")
            .expect("the scheme list is stored");
        assert!(stored.contains("按 id 查"), "{stored}");
        // A reopened IDE: the in-process copy is gone, storage is all there is.
        forget_param_memo();
        let items = tab()["presets"]["items"].clone();
        assert_eq!(
            items.as_array().map(Vec::len),
            Some(1),
            "the scheme comes back from storage: {items}"
        );
        assert_eq!(items[0]["name"], "按 id 查");
        // 一键套用: the values land in the boxes and in the SQL.
        let id = items[0]["id"].as_str().expect("an id").to_string();
        set_model(two_param_model());
        send(json!({ "op": "preview-preset-apply", "id": id }));
        assert_eq!(model().params, vec!["42".to_string(), "1".to_string()]);
        assert!(
            model().sql.contains("id = 42") && model().sql.contains("status = 1"),
            "{}",
            model().sql
        );
    }

    #[test]
    fn a_scheme_bound_to_a_method_carries_that_key_to_the_page() {
        let (_host, _guard) = test_host();
        let mut model = two_param_model();
        model.source = "/project/UserMapper.xml".to_string();
        model.statement = "findById".to_string();
        set_model(model);
        send(json!({
            "op": "preview-preset-save",
            "name": "默认值",
            "values": ["1", "0"],
            "bind": true,
        }));
        let pushed = tab();
        assert_eq!(
            pushed["presets"]["methodKey"],
            "/project/UserMapper.xml#findById"
        );
        assert_eq!(
            pushed["presets"]["items"][0]["method_key"], "/project/UserMapper.xml#findById",
            "the scheme names the method it is bound to"
        );
        // An unbound scheme carries no key, and a render that names no method
        // refuses the binding instead of guessing one.
        send(json!({ "op": "preview-preset-bind", "id": "p1", "bind": false }));
        assert_eq!(tab()["presets"]["items"][0]["method_key"], "");
        set_model(two_param_model());
        send(json!({ "op": "preview-preset-bind", "id": "p1", "bind": true }));
        assert_eq!(
            tab()["presets"]["items"][0]["method_key"],
            "",
            "a render that names no method is not bound to one"
        );
        let status = tab()["status"]["text"].as_str().unwrap_or("").to_string();
        assert!(
            !status.is_empty(),
            "a refused binding says why instead of doing nothing"
        );
    }

    #[test]
    fn the_scheme_list_stops_at_its_cap_and_says_so() {
        let (_host, _guard) = test_host();
        set_model(two_param_model());
        for index in 0..PRESET_MAX {
            send(json!({
                "op": "preview-preset-save",
                "name": format!("方案{index}"),
                "values": ["1", "0"],
            }));
        }
        send(json!({
            "op": "preview-preset-save",
            "name": "多出来的一个",
            "values": ["1", "0"],
        }));
        assert_eq!(
            tab()["presets"]["items"].as_array().map(Vec::len),
            Some(PRESET_MAX),
            "the list stays at the cap"
        );
        let status = tab()["status"]["text"].as_str().unwrap_or("").to_string();
        assert!(
            status.contains(&PRESET_MAX.to_string()),
            "a full list is reported, not silent: {status}"
        );
    }

    #[test]
    fn a_scheme_renames_and_deletes_through_the_storage() {
        let (_host, _guard) = test_host();
        set_model(two_param_model());
        send(json!({
            "op": "preview-preset-save",
            "name": "旧名",
            "values": ["7", "1"],
        }));
        send(json!({ "op": "preview-preset-rename", "id": "p1", "name": "新名" }));
        assert_eq!(tab()["presets"]["items"][0]["name"], "新名");
        // A name already in use is refused rather than silently doubled.
        send(json!({
            "op": "preview-preset-save",
            "name": "另一个",
            "values": ["8", "1"],
        }));
        send(json!({ "op": "preview-preset-rename", "id": "p2", "name": "新名" }));
        assert_eq!(tab()["presets"]["items"][1]["name"], "另一个");
        send(json!({ "op": "preview-preset-delete", "id": "p1" }));
        let items = tab()["presets"]["items"].clone();
        assert_eq!(items.as_array().map(Vec::len), Some(1), "{items}");
        assert_eq!(items[0]["name"], "另一个");
    }

    #[test]
    fn a_typed_value_goes_into_the_history_and_the_next_op_writes_it_out() {
        let (host, _guard) = test_host();
        set_model(two_param_model());
        send(json!({
            "op": "preview-params",
            "values": ["42", "1"],
        }));
        let history = tab()["presets"]["history"].clone();
        assert_eq!(history["id"][0], "42", "{history}");
        assert_eq!(history["status"][0], "1", "{history}");
        // Typing only marks it: one storage write happens on the next op that
        // is not `params`.
        assert!(
            openidea_plugin::host::storage::get(PARAM_HISTORY_KEY)
                .expect("the mock grants storage")
                .is_none(),
            "a keystroke does not write storage"
        );
        send(json!({ "op": "preview-copy" }));
        let stored = host
            .storage()
            .iter()
            .find(|(key, _)| key.as_str() == PARAM_HISTORY_KEY)
            .map(|(_, value)| value.clone())
            .expect("the history is written by the next op");
        assert!(stored.contains("42"), "{stored}");
        // A second value of the same parameter comes first, the older one stays.
        send(json!({ "op": "preview-params", "values": ["43", "1"] }));
        let history = tab()["presets"]["history"].clone();
        assert_eq!(history["id"][0], "43", "{history}");
        assert_eq!(history["id"][1], "42", "{history}");
        // An empty box records nothing: an untouched row is not a value.
        send(json!({ "op": "preview-params", "values": ["43", ""] }));
        let history = tab()["presets"]["history"].clone();
        assert_eq!(
            history["status"].as_array().map(Vec::len),
            Some(1),
            "{history}"
        );
    }

    // D-23b 的面板侧：把当前预览 SQL 交给 Query Console（只预填、不执行）。

    #[test]
    fn the_console_entry_hands_the_sql_over_and_never_claims_it_ran() {
        let (host, _guard) = test_host();
        set_model(WorkbenchModel::new(
            "select id from user where id = 1",
            Vec::new(),
            "MySQL",
        ));
        send(json!({ "op": "preview-open-console" }));
        assert_eq!(
            host.clipboard().as_deref(),
            Some("select id from user where id = 1"),
            "the statement is what the reader can paste into the console"
        );
        let status = tab()["status"]["text"].as_str().unwrap_or("").to_string();
        assert!(!status.is_empty(), "the outcome is stated, never silent");
        // The model is untouched: handing the SQL over is not an edit.
        assert_eq!(model().sql, "select id from user where id = 1");
        // No SQL, nothing to hand over.
        clear();
        send(json!({ "op": "preview-open-console" }));
        let status = tab()["status"]["text"].as_str().unwrap_or("").to_string();
        assert!(!status.is_empty());
    }

    #[test]
    fn the_page_offers_the_console_entry_and_points_the_execute_hint_at_it() {
        let module = include_str!("../../web/preview.js");
        for wiring in [
            "id=\"pvOpenConsole\"",
            "op: 'preview-open-console'",
            "on('pvOpenConsole', function () { closeMore(); post({ op: 'preview-open-console' }); });",
        ] {
            assert!(module.contains(wiring), "the page misses {wiring}");
        }
        // 「执行 SQL」恒不可行，它的提示现在指向真正的入口。
        assert!(
            module.contains("用「在 Query Console 打开」"),
            "the execute hint names the console entry"
        );
        assert!(
            module.contains("use Open in Query Console"),
            "and in English too"
        );
    }

    // B-60 / B-62: 回滚计划弹框与执行计划页签。

    /// A wrapper render over `entity()` whose entity names `id` as the key, so
    /// the rollback planner has a primary key to work with.
    fn keyed_wrapper_context() -> WrapperContext {
        WrapperContext {
            text: WRAPPER_CHAIN.to_string(),
            columns: entity().with_primary_key("id"),
            derived: false,
        }
    }

    #[test]
    fn the_rollback_dialog_plans_from_the_entity_projection() {
        let (host, _guard) = test_host();
        let mut model = WorkbenchModel::new("delete from user where id = 1", Vec::new(), "MySQL");
        model.kind = KIND_WRAPPER.to_string();
        model.table = "user".to_string();
        set_model(model);
        set_wrapper_context(Some(keyed_wrapper_context()));
        send(json!({ "op": "preview-rollback-plan" }));
        let rollback = tab()["rollback"].clone();
        assert_eq!(rollback["available"], true, "{rollback}");
        assert_eq!(rollback["kind"], "delete", "{rollback}");
        assert_eq!(rollback["table"], "user", "{rollback}");
        let statements = rollback["statements"]
            .as_array()
            .cloned()
            .unwrap_or_default();
        assert!(!statements.is_empty(), "{rollback}");
        assert!(
            statements[0]
                .as_str()
                .unwrap_or("")
                .to_lowercase()
                .contains("insert"),
            "a DELETE's reverse is an INSERT: {rollback}"
        );
        // 只读：执行仍然不可行，剪贴板是唯一的出口。
        send(json!({ "op": "preview-rollback-copy" }));
        let copied = host.clipboard().unwrap_or_default();
        assert!(copied.to_lowercase().contains("insert"), "{copied}");
    }

    #[test]
    fn the_rollback_dialog_refuses_without_a_table_description() {
        let (_host, _guard) = test_host();
        set_model(WorkbenchModel::new(
            "delete from user where id = 1",
            Vec::new(),
            "MySQL",
        ));
        send(json!({ "op": "preview-rollback-plan" }));
        assert!(
            tab()["rollback"].is_null(),
            "no table description, no plan dialog"
        );
        let status = tab()["status"]["text"].as_str().unwrap_or("").to_string();
        assert!(!status.is_empty(), "the refusal says why");
        // The old refusal op is unchanged: an older page still gets its line.
        send(json!({ "op": "preview-rollback" }));
        assert_eq!(
            tab()["status"]["text"],
            t("view.workbench.status.rollback_refused")
        );
    }

    #[test]
    fn a_rollback_plan_refuses_a_statement_that_does_not_pin_the_key() {
        let (_host, _guard) = test_host();
        let mut model =
            WorkbenchModel::new("delete from user where name = 'x'", Vec::new(), "MySQL");
        model.kind = KIND_WRAPPER.to_string();
        model.table = "user".to_string();
        set_model(model);
        set_wrapper_context(Some(keyed_wrapper_context()));
        send(json!({ "op": "preview-rollback-plan" }));
        let rollback = tab()["rollback"].clone();
        assert_eq!(rollback["available"], false, "{rollback}");
        assert!(
            !rollback["message_key"].as_str().unwrap_or("").is_empty(),
            "the refusal carries its key: {rollback}"
        );
        assert!(
            rollback["statements"].as_array().map(Vec::len).unwrap_or(0) == 0,
            "no reverse SQL is invented: {rollback}"
        );
    }

    #[test]
    fn the_plan_view_draws_a_tree_and_says_when_there_is_none() {
        use crate::execute::explain::{ExplainFormat, ExplainNode, ExplainPlan};
        // The no-plan outcome resolves the engine, which asks the host.
        let (_host, _guard) = test_host();
        let plan = ExplainPlan {
            dialect: "PostgreSQL".to_string(),
            tree: vec![ExplainNode {
                depth: 0,
                label: "Nested Loop".to_string(),
                detail: "cost=0.00..1.00".to_string(),
                children: vec![ExplainNode {
                    depth: 1,
                    label: "Seq Scan on user".to_string(),
                    detail: "rows=1".to_string(),
                    children: Vec::new(),
                }],
            }],
            table: Vec::new(),
            format: ExplainFormat::Json,
            plan: String::new(),
        };
        let view = plan_view_of(&plan);
        assert!(view.available, "a tree is a plan");
        assert_eq!(view.dialect, "PostgreSQL");
        assert_eq!(view.tree[0].label, "Nested Loop");
        assert_eq!(view.tree[0].children[0].label, "Seq Scan on user");
        assert_eq!(view.tree[0].children[0].depth, 1);
        assert!(view.message_key.is_empty());
        // An empty tree is not a plan: the view says so with the unavailable key.
        let empty = ExplainPlan {
            tree: Vec::new(),
            ..plan
        };
        let view = plan_view_of(&empty);
        assert!(!view.available);
        assert_eq!(
            view.message_key,
            crate::execute::explain::KEY_EXPLAIN_UNAVAILABLE
        );
        // The no-plan outcome this build reaches: a refused statement carries
        // the gate's own key, a live one the unavailable key.
        let refused = plan_unavailable("delete from user");
        assert!(!refused.available);
        assert!(!refused.message_key.is_empty(), "{refused:?}");
        let live = plan_unavailable("select id from user where id = 1");
        assert!(!live.available);
        assert!(!live.message_key.is_empty(), "{live:?}");
        // With an engine in place the one missing thing is a connection, and
        // the view names it as the next step.
        if live.next == "connect" {
            assert_eq!(
                live.message_key,
                crate::execute::explain::KEY_EXPLAIN_UNAVAILABLE
            );
        }
    }

    #[test]
    fn the_page_draws_the_plan_tab_and_the_rollback_dialog() {
        let module = include_str!("../../web/preview.js");
        let css = include_str!("../../web/preview.css");
        for wiring in [
            "data-pvtab=\"plan\"",
            "op: 'preview-rollback-plan'",
            "op: 'preview-rollback-copy'",
            "function planText()",
            "function planNodeLines(nodes, out)",
            "id=\"pvRollbackDlg\"",
            "function rollbackText(rollback)",
        ] {
            assert!(module.contains(wiring), "the page misses {wiring}");
        }
        // The unavailable branch is the one this build reaches, so its text has
        // to be on the page.
        assert!(module.contains("L('planUnavailable')"), "计划不可用");
        assert!(module.contains("plan.next === 'connect'"), "the next step");
        assert!(
            css.contains(".pv-root .pv-rollback-text"),
            "the dialog is styled"
        );
    }

    // B-45: 分享的四档格式与诊断信息。

    #[test]
    fn the_share_dialog_offers_four_formats() {
        let (_host, _guard) = test_host();
        let mut sample_model = two_param_model();
        sample_model.dialect = "MySQL".to_string();
        sample_model.confidence = "partial".to_string();
        sample_model.source = "UserMapper.xml".to_string();
        sample_model.reason = "[wrapper.param_value] name\n[render.advice] no index".to_string();
        sample_model.advice = "add an index on user(status)".to_string();
        // The local name must not shadow `model()`: the fourth format is
        // compared against the stored model's own Copy text.
        let expected_sql = sample_model.copy_text();
        set_model(sample_model);
        // 1) Markdown code block: a fenced block, a parameter line and a meta line.
        send(json!({ "op": "preview-share-format", "format": "markdown" }));
        let md = tab()["share"]["text"].as_str().unwrap_or("").to_string();
        assert!(md.starts_with("```sql\n"), "{md}");
        assert!(md.contains("```"), "{md}");
        assert!(md.contains("> 参数："), "the parameter line: {md}");
        assert!(md.contains("id=?"), "{md}");
        assert!(md.contains("UserMapper.xml"), "the meta line: {md}");
        assert!(
            !md.contains("诊断信息"),
            "no diagnostics unless asked: {md}"
        );
        // 2) Markdown table: header + one row, the pipe-escaped cells.
        send(json!({ "op": "preview-share-format", "format": "table" }));
        let table = tab()["share"]["text"].as_str().unwrap_or("").to_string();
        assert!(
            table.starts_with("| 来源 | SQL | 参数 | 表 | 方言 |"),
            "{table}"
        );
        assert!(table.contains("| --- |"), "{table}");
        assert!(table.contains("UserMapper.xml"), "{table}");
        // 3) Executable SQL: the statement itself, comments stripped.
        send(json!({ "op": "preview-share-format", "format": "sql" }));
        let sql = tab()["share"]["text"].as_str().unwrap_or("").to_string();
        assert_eq!(sql, expected_sql);
        // 4) HTML: a self-contained page with the statement escaped inside <pre>.
        send(json!({ "op": "preview-share-format", "format": "html" }));
        let html = tab()["share"]["text"].as_str().unwrap_or("").to_string();
        assert!(html.starts_with("<!doctype html>"), "{html}");
        assert!(html.contains("<pre>"), "{html}");
        assert!(html.contains("select id from user where id = ?"), "{html}");
        assert!(html.contains("</html>"), "{html}");
    }

    #[test]
    fn the_share_carries_the_diagnostics_only_when_asked() {
        let (_host, _guard) = test_host();
        let mut model = two_param_model();
        model.dialect = "MySQL".to_string();
        model.confidence = "partial".to_string();
        model.reason = "[wrapper.param_value] name".to_string();
        model.advice = "add an index on user(status)".to_string();
        set_model(model);
        send(json!({
            "op": "preview-share-format",
            "format": "markdown",
            "diagnostics": true,
        }));
        let pushed = tab();
        assert_eq!(pushed["share"]["diagnostics"], true);
        let md = pushed["share"]["text"].as_str().unwrap_or("").to_string();
        assert!(md.contains("partial"), "the confidence: {md}");
        assert!(md.contains("MySQL"), "the dialect: {md}");
        assert!(md.contains("wrapper.param_value"), "the warning: {md}");
        assert!(md.contains("add an index"), "the advice: {md}");
        // The HTML page gets the same section.
        send(json!({
            "op": "preview-share-format",
            "format": "html",
            "diagnostics": true,
        }));
        let html = tab()["share"]["text"].as_str().unwrap_or("").to_string();
        assert!(html.contains("wrapper.param_value"), "{html}");
        assert!(html.contains("add an index"), "{html}");
        // The executable SQL keeps the diagnostics as comments, so it still runs.
        send(json!({
            "op": "preview-share-format",
            "format": "sql",
            "diagnostics": true,
        }));
        let sql = tab()["share"]["text"].as_str().unwrap_or("").to_string();
        assert!(sql.starts_with("-- mybatis-sql preview"), "{sql}");
        assert!(
            sql.contains("-- warning: [wrapper.param_value] name"),
            "{sql}"
        );
        assert!(sql.contains("select id from user where id = ?"), "{sql}");
    }

    #[test]
    fn the_share_text_rides_every_push_and_copy_uses_it() {
        let (host, _guard) = test_host();
        let mut model = two_param_model();
        model.confidence = "exact".to_string();
        set_model(model);
        assert!(
            tab()["share"].is_null(),
            "no share text before one was asked for"
        );
        send(json!({ "op": "preview-share-format", "format": "table" }));
        let first = tab()["share"].clone();
        assert!(
            first["text"].as_str().unwrap_or("").starts_with('|'),
            "{first}"
        );
        // The text stays on the push, so the dialog keeps showing what Copy
        // would put on the clipboard.
        assert!(
            tab()["share"]["text"]
                .as_str()
                .unwrap_or("")
                .starts_with('|'),
            "the share text rides the next push too"
        );
        send(json!({ "op": "preview-share-copy" }));
        let copied = host.clipboard().unwrap_or_default();
        assert!(
            copied.starts_with('|'),
            "copy uses the shown format: {copied}"
        );
        assert_eq!(tab()["status"]["text"], t("view.workbench.status.shared"));
        // A new render drops the text: it described the render it came from.
        set_model(two_param_model());
        assert!(tab()["share"].is_null());
    }

    #[test]
    fn sharing_without_sql_reports_it_and_generates_nothing() {
        let (_host, _guard) = test_host();
        send(json!({ "op": "preview-share-format", "format": "html" }));
        assert!(tab()["share"].is_null(), "no render, no share text");
        assert_eq!(
            tab()["status"]["text"],
            t("view.workbench.status.share_empty")
        );
    }

    #[test]
    fn the_page_draws_the_share_dialog_with_its_four_formats() {
        let module = include_str!("../../web/preview.js");
        let css = include_str!("../../web/preview.css");
        for wiring in [
            "op: 'preview-share-format'",
            "op: 'preview-share-copy'",
            "id=\"pvShareDlg\"",
            "id=\"pvShareFormat\"",
            "value=\"markdown\"",
            "value=\"table\"",
            "value=\"sql\"",
            "value=\"html\"",
            "id=\"pvShareDiag\"",
            "function saveShareHtml()",
            "bridge.saveFile({",
        ] {
            assert!(module.contains(wiring), "the page misses {wiring}");
        }
        assert!(
            css.contains(".pv-root .pv-share-text"),
            "the share box is styled"
        );
    }

    // B-43 / B-44: 多值对话框与批量 INSERT 的列勾选。

    const BATCH_INSERT: &str =
        "insert into user (id, name, status) values (1, 'a', 1), (2, 'b', 1)";

    #[test]
    fn a_batch_insert_lists_its_columns_and_drops_an_unticked_one() {
        let (_host, _guard) = test_host();
        set_model(WorkbenchModel::new(BATCH_INSERT, Vec::new(), "MySQL"));
        let pushed = tab();
        assert_eq!(
            pushed["model"]["batchInsert"]["columns"],
            json!(["id", "name", "status"]),
            "the column list comes from the render"
        );
        assert_eq!(pushed["model"]["batchInsert"]["rows"], 2);
        assert_eq!(
            pushed["model"]["batchInsert"]["kept"],
            json!(["id", "name", "status"]),
            "every column starts ticked"
        );
        send(json!({
            "op": "preview-batch-columns",
            "columns": ["id", "status"],
        }));
        assert_eq!(
            model().sql,
            "insert into user (id, status) values (1, 1), (2, 1)",
            "the unticked column leaves the column list and every tuple"
        );
        let pushed = tab();
        assert_eq!(
            pushed["model"]["batchInsert"]["kept"],
            json!(["id", "status"])
        );
        assert_eq!(
            pushed["model"]["batchInsert"]["columns"],
            json!(["id", "name", "status"]),
            "the whole list stays on the page, so the column can be ticked back"
        );
        send(json!({
            "op": "preview-batch-columns",
            "columns": ["id", "name", "status"],
        }));
        assert_eq!(model().sql, BATCH_INSERT, "ticking it back restores it");
    }

    #[test]
    fn a_statement_that_is_not_a_batch_insert_shows_no_column_list() {
        let (_host, _guard) = test_host();
        set_model(WorkbenchModel::new(
            "select id from user",
            Vec::new(),
            "MySQL",
        ));
        assert_eq!(tab()["model"]["batchInsert"]["columns"], json!([]));
        send(json!({ "op": "preview-batch-columns", "columns": ["id"] }));
        assert_eq!(model().sql, "select id from user");
        let status = tab()["status"]["text"].as_str().unwrap_or("").to_string();
        assert!(!status.is_empty(), "the refusal says why");
        // A statement whose tuples do not line up with its columns is not one
        // this build can edit: no checkboxes rather than a wrong list.
        set_model(WorkbenchModel::new(
            "insert into user (id, name) values (1, 'a', 9)",
            Vec::new(),
            "MySQL",
        ));
        assert_eq!(tab()["model"]["batchInsert"]["columns"], json!([]));
    }

    #[test]
    fn an_empty_column_selection_is_refused() {
        let (_host, _guard) = test_host();
        set_model(WorkbenchModel::new(BATCH_INSERT, Vec::new(), "MySQL"));
        send(json!({ "op": "preview-batch-columns", "columns": [] }));
        assert_eq!(model().sql, BATCH_INSERT, "no columns is not a statement");
        let status = tab()["status"]["text"].as_str().unwrap_or("").to_string();
        assert!(!status.is_empty(), "the refusal says why");
    }

    #[test]
    fn a_parameter_edit_keeps_the_batch_column_selection() {
        let (_host, _guard) = test_host();
        set_model(WorkbenchModel::new(
            "insert into user (id, name) values (?, ?), (?, ?)",
            Vec::new(),
            "MySQL",
        ));
        send(json!({ "op": "preview-params", "values": ["1", "a", "2", "b"] }));
        send(json!({ "op": "preview-batch-columns", "columns": ["id"] }));
        assert_eq!(
            model().sql,
            "insert into user (id) values (1), (2)",
            "{}",
            model().sql
        );
        // A value edit rebinds from the render's `?` form and re-applies the
        // selection; the column list is still the render's own.
        send(json!({ "op": "preview-params", "values": ["7", "x", "8", "y"] }));
        assert_eq!(
            model().sql,
            "insert into user (id) values (7), (8)",
            "{}",
            model().sql
        );
        let pushed = tab();
        assert_eq!(
            pushed["model"]["batchInsert"]["columns"],
            json!(["id", "name"])
        );
        assert_eq!(pushed["model"]["batchInsert"]["kept"], json!(["id"]));
    }

    #[test]
    fn the_page_draws_the_multi_value_dialog_and_the_column_checkboxes() {
        let module = include_str!("../../web/preview.js");
        let css = include_str!("../../web/preview.css");
        for wiring in [
            "op: 'preview-batch-columns'",
            "id=\"pvMulti\"",
            "id=\"pvMultiText\"",
            "id=\"pvMultiDedup\"",
            "id=\"pvMultiCount\"",
            "function multiTokenize(text)",
            "function multiJoin(items)",
            "function openMultiDialog(index)",
            "data-pvmulti",
        ] {
            assert!(module.contains(wiring), "the page misses {wiring}");
        }
        // The dialog's echo of the item count and the de-dupe switch are the
        // two things the acceptance names.
        assert!(
            module.contains("L('multiCount').replace('{0}'"),
            "item count"
        );
        assert!(module.contains("multiDedup"), "de-dupe switch");
        for style in [
            ".pv-root .pv-multi",
            ".pv-root .pv-param-multi",
            ".pv-root .pv-batch-list",
        ] {
            assert!(css.contains(style), "the stylesheet misses {style}");
        }
    }

    #[test]
    fn the_page_draws_the_scheme_fold_and_the_history_drop_down() {
        let module = include_str!("../../web/preview.js");
        let css = include_str!("../../web/preview.css");
        for wiring in [
            "op: 'preview-preset-save'",
            "op: 'preview-preset-apply'",
            "op: 'preview-preset-rename'",
            "op: 'preview-preset-delete'",
            "op: 'preview-preset-bind'",
            "doc.createElement('datalist')",
            "input.setAttribute('list', listId);",
            "function autoApplyPreset()",
        ] {
            assert!(module.contains(wiring), "the page misses {wiring}");
        }
        // The fold is live: no "no preset store in this build" any more.
        assert!(
            !module.contains("presetSelect.disabled = true;"),
            "the scheme select is no longer permanently disabled"
        );
        assert!(
            module.contains("id=\"pvPresetBind\""),
            "the bind-to-this-method switch is in the fold"
        );
        assert!(
            css.contains(".pv-root .pv-preset-bind"),
            "the bind row is styled"
        );
    }

    #[test]
    fn the_parameter_rows_keep_the_caret_across_a_state_push() {
        let module = include_str!("../../web/preview.js");
        let signature = module
            .split("function paramSignature(parameters, params) {")
            .nth(1)
            .and_then(|rest| rest.split("\n  }").next())
            .expect("paramSignature is defined");
        // The bound value must not be part of the structural signature: every
        // `preview-params` pushes a value change back, and rebuilding on it
        // would drop focus out of the box the reader is typing in.
        assert!(!signature.contains("p.value"), "{signature}");
        assert!(
            module.contains("function syncParamValues(parameters, params)"),
            "values are written in place"
        );
        assert!(
            module.contains("if (box === doc.activeElement) { continue; }"),
            "the focused box is left alone"
        );
    }
}
