//! SQL log parsing (T1-11).
//!
//! Five console families are recognised in one pass:
//!
//! | Family | Reference source | Shapes |
//! | --- | --- | --- |
//! | MyBatis | `MyBatisLogParser` | `Preparing:` / `Parameters:` / `Total:` |
//! | p6spy | `LogDurationParser` + `ExecutionTimeParser` | `ts\|ms\|statement\|sql`, `elapsed N ms \| exec` |
//! | Hibernate | `HibernateLogParser` | `Hibernate:`, `/* ... */`, `binding parameter [...]` |
//! | JdbcTemplate | `JdbcTemplateLogParser` | `Executing prepared SQL statement [...]`, `... column index N ...` |
//! | ShardingSphere | `ShardingSphereLogParser` | `Logic SQL:` (+ `Actual SQL:` routing copy) |
//!
//! The first four are the families T1-11 required; the fifth is the reference's
//! fourth standalone parser (`Logic SQL:` / `Actual SQL:`, R10
//! `T-ShardingSphereCompat`), added so the vendored contract fixture
//! `logs-shardingsphere-logic` parses here exactly as it does upstream. The
//! reference has no standalone p6spy SQL parser — its p6spy knowledge lives in
//! the two duration modules above.
//!
//! Entry points:
//! - [`parse`] — single pass over a whole text, returns [`LogAnalysis`].
//! - [`parse_with_sources`] — the same pass plus per-entry provenance
//!   (logger-derived class/method, thread, correlation id) in [`ParsedLog`].
//! - [`Parser`] — streaming variant for the capture bridge.
//! - [`prefix::detect`] — the "parsed nothing, but the text is MyBatis" probe a
//!   caller runs **only** when a pass produced no entries (a mis-set
//!   `log.prefix` used to be silent).
//! - [`source_file::looks_like_source_text`] — "this text is a source file, not
//!   a log": what the command, the history listing and the MCP history search
//!   ask **before** parsing, so a `.java` never becomes SQL.
//!
//! No platform types, no `host::` calls; every shape is `serde`-serialisable so
//! the panel and the MCP tools consume the same contract.

pub mod contract;
mod duration;
mod hibernate;
mod jdbc;
mod model;
mod mybatis;
mod p6spy;
mod params;
mod parser;
pub mod prefix;
mod restore;
mod router;
mod shardingsphere;
mod source;
pub mod source_file;
pub(crate) mod text;
mod timestamp;

#[cfg(test)]
mod tests;

pub use model::{
    Confidence, DuplicateGroup, EntryClass, Family, LogAnalysis, LogEntry, NPlusOneGroup,
    ParseOptions, SourceCandidate, UnparsedLine, message_keys,
};
pub use parser::{
    DEFAULT_SETTLE_MS, ERROR_BIND_WINDOW_MS, N_PLUS_ONE_WINDOW_MS, Parser, classify_sql, parse,
    parse_with_sources, structure_template,
};
pub use source::{
    LineSource, LogSources, ParsedLog, SourceRef, by_line, source_of_line, sources_for,
};

/// Executable form of a statement whose parameters were already rendered
/// ([`LogEntry::params`]): the rendered literals replace the first `?`
/// placeholders, in order. Shares the placeholder scanner with the parser's own
/// restoration, so quotes are never applied twice.
pub fn restore_rendered(sql: &str, rendered_params: &[String]) -> String {
    restore::restore_literals(sql, rendered_params).sql
}
