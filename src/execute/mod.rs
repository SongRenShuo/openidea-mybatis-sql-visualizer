//! EXPLAIN execution and schema cache (T5-5~T5-6).
//!
//! Lane L8 owns this directory; see `docs/TASKS.md` T5-5~T5-6.

pub mod explain;
pub mod schema;

#[cfg(test)]
mod parity;

pub use explain::{
    ExplainError, ExplainErrorKind, ExplainFormat, ExplainNode, ExplainPlan, ExplainResult,
    ExplainRow, ExplainTransport, ExplainUnavailable, KEY_EXPLAIN_UNAVAILABLE, exchange,
    request_timeout_ms, run_explain, validate_live_sql,
};
pub use schema::{ColumnSchema, IndexSchema, SchemaCache, SchemaMiss, TableSchema};
