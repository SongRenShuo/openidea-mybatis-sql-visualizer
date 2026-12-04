//! The plugin's commands, one module per `[[contributes.commands]]` entry.
//!
//! Keep the id constant next to its implementation: `plugin.toml` and the
//! dispatch in `lib.rs` both name it, and a typo in either is silent at build
//! time.
//!
//! Every command is a thin shell: parse the argument, read a project file, call
//! one pure entry point in [`crate::core`], format the result into the shared
//! Output channel. The channel lives here so all commands write to the same tab.

pub mod build_info;
pub mod cache_clear;
pub mod capture_open_log;
pub mod capture_poll;
pub mod capture_start;
pub mod capture_status;
pub mod capture_stop;
pub mod check_sql;
pub mod common;
// Dispatch is added by the controller with the registration merge
// (`docs/registration/f26-table-menu.md`); until `src/lib.rs` names `ID`,
// nothing in this module is reachable from the crate root, which is private
// (`mod commands;`), so every item would warn as dead code.
#[allow(dead_code)]
pub mod describe_table;
pub mod explain;
pub mod generate_crud;
pub mod index_stats;
pub mod mapper_goto;
pub mod mapper_preview;
pub mod open_logs;
pub mod open_permissions;
pub mod open_workbench;
pub mod perf_advice;
pub mod preview_sql;
pub mod preview_sql_diff;
pub mod render_log;
pub mod render_xml;
pub mod rollback_plan;
pub mod sql_to_java;

/// The Output tab every command writes to.
///
/// Command shells write through [`common::CHANNEL`]; this alias stays for the
/// crate tests and sibling lanes (capture, views) that name the tab.
#[allow(dead_code)]
pub const CHANNEL: &str = common::CHANNEL;
