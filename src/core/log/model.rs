//! Serializable model for SQL log analysis (T1-11).
//!
//! Everything here is plain data: the panel and the MCP tools consume the same
//! `serde` shapes. No platform types, no `host::` calls.

use serde::{Deserialize, Serialize};

/// Log family a statement was recovered from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Family {
    /// MyBatis `Preparing:` / `Parameters:` / `Total:` triples.
    #[serde(rename = "mybatis")]
    MyBatis,
    /// iBatis 2.x `{pstm-N}` / `{stmt-N}` / `{conn-N}` rows.
    #[serde(rename = "ibatis")]
    Ibatis,
    /// p6spy `#epoch | elapsed | statement | sql` rows.
    #[serde(rename = "p6spy")]
    P6Spy,
    /// Hibernate `Hibernate:` rows and `binding parameter [n] as [TYPE] - [value]`.
    #[serde(rename = "hibernate")]
    Hibernate,
    /// Spring JdbcTemplate `Executing prepared SQL statement [...]` rows.
    #[serde(rename = "jdbc_template")]
    JdbcTemplate,
    /// ShardingSphere 5.x `sql-show` rows: a `Logic SQL:` statement plus the
    /// `Actual SQL:` routing copy printed under it (reference
    /// `ShardingSphereLogParser`, `R10 T-ShardingSphereCompat`).
    #[serde(rename = "shardingsphere")]
    ShardingSphere,
    /// Error rows and anything that could not be attributed to a parser.
    #[serde(rename = "unknown")]
    Unknown,
}

impl Family {
    /// Stable lower-case name used by diagnostics (not localised).
    pub fn as_str(self) -> &'static str {
        match self {
            Self::MyBatis => "mybatis",
            Self::Ibatis => "ibatis",
            Self::P6Spy => "p6spy",
            Self::Hibernate => "hibernate",
            Self::JdbcTemplate => "jdbc_template",
            Self::ShardingSphere => "shardingsphere",
            Self::Unknown => "unknown",
        }
    }
}

/// Statement class. SQL is classified by its first token, mirroring the
/// reference `LogStatementClassifier` (DDL is kept separate from INSERT/DELETE
/// so filters do not mix them).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum EntryClass {
    #[serde(rename = "select")]
    Select,
    #[serde(rename = "insert")]
    Insert,
    #[serde(rename = "update")]
    Update,
    #[serde(rename = "delete")]
    Delete,
    /// `CREATE` / `ALTER` / `RENAME` / `DROP` / `TRUNCATE`.
    #[serde(rename = "ddl")]
    Ddl,
    /// `MERGE`, `REPLACE`, stored-procedure calls, anything else.
    #[serde(rename = "other")]
    Other,
    /// A console error row (`SQLException`, MyBatis `### Error`, ...).
    #[serde(rename = "error")]
    Error,
}

impl EntryClass {
    /// Stable lower-case name used by the command-line summaries
    /// (`statements: 2 (delete 1, select 1)`).
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Select => "select",
            Self::Insert => "insert",
            Self::Update => "update",
            Self::Delete => "delete",
            Self::Ddl => "ddl",
            Self::Other => "other",
            Self::Error => "error",
        }
    }
}

/// Confidence in the produced SQL, per `docs/ARCHITECTURE.md` §4.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Confidence {
    /// Every placeholder got its parameter; the SQL is executable as-is.
    #[serde(rename = "exact")]
    Exact,
    /// SQL was recovered but something is missing (parameters, truncation,
    /// unclosed multi-line block); the raw line is preserved in `raw_line`.
    #[serde(rename = "partial")]
    Partial,
    /// No SQL at all (error rows); `sql` stays empty on purpose.
    #[serde(rename = "unresolved")]
    Unresolved,
}

/// One source-location candidate for a statement: a frame of the execution's
/// real call stack, as the capture agent reported it (`cands`, E-21).
///
/// The shape is the contract's `sourceCandidates` item
/// (`contracts/log-entry.schema.json#/$defs/candidate`): `file` + `line` are
/// required, `class` / `method` are `null` when the agent's row did not carry
/// the third / fourth column (an older agent). Nothing here is a guess, and
/// nothing is filled in from the SQL text.
///
/// Defined in `core` on purpose (the same discipline as
/// [`crate::core::log::contract`]): `core` never imports the capture layer, so
/// the wire type [`crate::capture::ws::SourceCandidate`] is converted at the
/// bridge.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SourceCandidate {
    /// Source file as the agent wrote it (relative to the project root).
    pub file: String,
    /// 1-based line; `0` = the agent did not know one.
    pub line: u64,
    /// Declaring class of the frame; `null` when the agent sent no such column.
    #[serde(rename = "class")]
    pub class_name: Option<String>,
    /// Method of the frame; `null` when the agent sent no such column.
    #[serde(rename = "method")]
    pub method: Option<String>,
}

/// One parsed log statement.
///
/// `sql` is the executable form (parameters substituted where possible; an
/// unrecoverable `?` is kept). `raw_sql` keeps the placeholder form so callers
/// can re-render or correlate. `params` holds the rendered SQL literals in
/// placeholder order, which makes duplicate groups self-describing.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LogEntry {
    pub family: Family,
    /// 1-based line number in the analysed text.
    pub line_no: usize,
    pub timestamp_ms: Option<i64>,
    pub duration_ms: Option<f64>,
    pub sql: String,
    pub params: Vec<String>,
    pub class: EntryClass,
    pub confidence: Confidence,
    /// Placeholder form (`?` intact), truncated to `ParseOptions::max_sql_len`.
    pub raw_sql: String,
    /// `<==    Updates:` count: rows changed by a DML statement.
    pub affected_rows: Option<u64>,
    /// `<==      Total:` count: result rows returned to the caller. Kept apart
    /// from [`Self::affected_rows`] because the two mybatis close rows report
    /// different things.
    pub result_rows: Option<u64>,
    /// Original line text, filled only when `confidence != Exact` so the panel
    /// can show what could not be parsed without keeping every log line.
    pub raw_line: Option<String>,
    /// Dotted lower-case message keys explaining `Partial` / diagnostics.
    pub message_keys: Vec<String>,
    /// Console thread that produced the statement, when the line carried a
    /// thread token. The N+1 judgement counts per thread (E-07), and the panel
    /// row falls back to the provenance pass when this is `None`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thread: Option<String>,
    /// Error text bound back from a subsequent error block on the same thread
    /// within the 5-minute binding window (E-04). Standalone `EntryClass::Error`
    /// entries keep their original text in `raw_line` and leave this `None`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error_text: Option<String>,
    /// ShardingSphere `Actual SQL:` routing copy, folded line by line (E-05).
    /// Read-only note: the physical SQL's parameters are pagination-rewritten
    /// and can never be mapped back onto the Logic SQL, so this text is never
    /// substituted into `sql`. `None` for every other family.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub actual_sql: Option<String>,
    /// Declared Java type of each parameter, parallel to [`Self::params`]
    /// (E-20): `Some("Long")` for `1(Long)`, `None` when the row stated no type
    /// or the family never carries one. The type is kept verbatim as the log
    /// printed it — it is never guessed.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub param_types: Vec<Option<String>>,
    /// Call-stack snapshot of the execution that ran the statement (E-08): at
    /// most 16 frames of `类#方法:行`, newest first, newline separated, exactly
    /// as the agent's `sd` wrote it. `None` for every row that did not come
    /// from the agent (a console log, a pasted statement, an older agent).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stack_digest: Option<String>,
    /// Source-location candidates the agent found for the statement (E-21),
    /// in the agent's own stack order. Empty for the console channel.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub source_candidates: Vec<SourceCandidate>,
    /// `{SimpleClass}#{method}` the agent attributed the statement to
    /// (`mk`, E-21). Kept as written — it is a display/focus key, not a
    /// resolved location. `None` when the frame carried none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub method_key: Option<String>,
}

impl LogEntry {
    /// True when the entry carries executable SQL (error rows do not).
    pub fn has_sql(&self) -> bool {
        !self.sql.is_empty() && self.class != EntryClass::Error
    }
}

/// A group of repeated statements (deduplication).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DuplicateGroup {
    /// Normalised SQL, or the parameterised template when
    /// `ParseOptions::ignore_params_in_dedupe` is set.
    pub key: String,
    /// SQL of the first occurrence (`sql`, i.e. already restored).
    pub sql: String,
    /// Rendered parameters of the first occurrence.
    pub params: Vec<String>,
    pub count: usize,
    pub first_line_no: usize,
    pub last_line_no: usize,
    pub line_nos: Vec<usize>,
}

/// A statement template executed at least `n_plus_one_threshold` times.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct NPlusOneGroup {
    /// Literal-parameterised SQL (strings and numbers folded to `?`).
    pub template: String,
    /// First occurrence, restored, for display.
    pub sample_sql: String,
    pub count: usize,
    pub first_line_no: usize,
    pub last_line_no: usize,
    pub line_nos: Vec<usize>,
}

/// A line that looked like SQL but no family could parse it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct UnparsedLine {
    pub line_no: usize,
    pub text: String,
    /// Dotted lower-case key, e.g. `log.unparsed.orphan_parameters`.
    pub message_key: String,
}

/// Result of one pass over the log text.
///
/// `slow` and `errors` hold copies of the matching entries so a consumer does
/// not have to re-filter; their `line_no` identifies the entry in `entries`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LogAnalysis {
    pub entries: Vec<LogEntry>,
    pub duplicates: Vec<DuplicateGroup>,
    pub n_plus_one: Vec<NPlusOneGroup>,
    pub slow: Vec<LogEntry>,
    pub errors: Vec<LogEntry>,
    pub unparsed_lines: Vec<UnparsedLine>,
}

/// Parser knobs. Every field has a `Default`, and the struct is
/// `#[serde(default)]` so the panel can send partial JSON.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ParseOptions {
    /// Statements with `duration_ms >= slow_threshold_ms` land in `slow`.
    pub slow_threshold_ms: f64,
    /// Minimum repeat count for an N+1 group (clamped to at least 2).
    pub n_plus_one_threshold: usize,
    /// When true, duplicates are grouped by literal-parameterised template
    /// instead of the exact restored SQL.
    pub ignore_params_in_dedupe: bool,
    /// Duplicate window in milliseconds. `None` = the whole text; `Some(w)`
    /// starts a new group once the gap between occurrences reaches `w`.
    pub dedupe_window_ms: Option<i64>,
    /// Cap for `raw_sql` / `sql` length, matching the reference 20 000.
    pub max_sql_len: usize,
    /// Offset applied to timestamps that carry no explicit zone (minutes east
    /// of UTC). Default 0 = UTC; the panel can pass the machine offset.
    pub timestamp_offset_minutes: i32,
    /// Recognise Hibernate bare SQL rows (no `Hibernate:` prefix).
    pub recognize_bare_sql: bool,
    /// MyBatis SQL-row prefix (`Preparing:`). Empty disables the family.
    pub sql_prefix: String,
    /// MyBatis parameter-row prefix (`Parameters:`). Empty disables parameter
    /// rows.
    pub param_prefix: String,
    /// When true a prefix may sit anywhere in the line (`==> Preparing:`).
    /// When false only a line that starts with the prefix is recognised.
    pub mixed_prefix: bool,
    /// Keywords (semicolon separated in the setting); a statement whose
    /// restored SQL contains any of them is dropped before it reaches the
    /// analysis.
    pub filter_keywords: Vec<String>,
    /// Custom duration label (`Time:`), parsed like the built-in shapes.
    pub time_prefix: String,
    /// Parse Hibernate / JPA rows.
    pub hibernate_enabled: bool,
    /// Hibernate SQL-row prefix (`Hibernate:`).
    pub hibernate_sql_prefix: String,
    /// Hibernate parameter-row prefix (`binding parameter`).
    pub hibernate_param_prefix: String,
    /// Parse Spring JdbcTemplate rows.
    pub jdbc_enabled: bool,
    /// Parse ShardingSphere 5.x `sql-show` rows (`Logic SQL:` / `Actual SQL:`).
    /// Default on, matching the reference `logShardingSphereEnabled` (D3=A).
    pub shardingsphere_enabled: bool,
}

impl Default for ParseOptions {
    fn default() -> Self {
        Self {
            slow_threshold_ms: 1000.0,
            n_plus_one_threshold: 5,
            ignore_params_in_dedupe: false,
            dedupe_window_ms: None,
            max_sql_len: 20_000,
            timestamp_offset_minutes: 0,
            recognize_bare_sql: true,
            sql_prefix: "Preparing:".to_string(),
            param_prefix: "Parameters:".to_string(),
            mixed_prefix: true,
            filter_keywords: Vec::new(),
            time_prefix: "Time:".to_string(),
            hibernate_enabled: true,
            hibernate_sql_prefix: "Hibernate:".to_string(),
            hibernate_param_prefix: "binding parameter".to_string(),
            jdbc_enabled: true,
            shardingsphere_enabled: true,
        }
    }
}

/// Dotted lower-case message keys. The i18n lane maps these to text; the core
/// never returns display strings.
pub mod message_keys {
    pub const ENTRY_PARAMS_MISSING: &str = "log.entry.params_missing";
    pub const ENTRY_PARAMS_UNUSED: &str = "log.entry.params_unused";
    pub const ENTRY_SQL_TRUNCATED: &str = "log.entry.sql_truncated";
    pub const ENTRY_MULTILINE_UNCLOSED: &str = "log.entry.multiline_unclosed";
    pub const ENTRY_RAW_PRESERVED: &str = "log.entry.raw_preserved";
    pub const ENTRY_SQL_MISSING: &str = "log.entry.sql_missing";

    pub const UNPARSED_ORPHAN_PARAMETERS: &str = "log.unparsed.orphan_parameters";
    pub const UNPARSED_ORPHAN_PREPARING: &str = "log.unparsed.orphan_preparing";
    pub const UNPARSED_UNRECOGNIZED_SQL: &str = "log.unparsed.unrecognized_sql";
    pub const UNPARSED_SQL_TOO_LONG: &str = "log.unparsed.sql_too_long";

    /// A value declared `Date` / `Timestamp` that is not in a date shape.
    /// Shared with `core::params` on purpose: the same value must not carry two
    /// different confidences depending on which path rendered it.
    pub const PARAMS_UNKNOWN_DATE: &str = "params.unknown_date";
}
