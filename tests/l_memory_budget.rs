//! The three process-wide stores answer to one budget, checked from outside the
//! crate.
//!
//! ## Why the guard lives here and not in `src/mem.rs`
//!
//! `mem` owns the budget, so that is where the relation belongs — but `mem.rs`
//! is compiled into two `#[path]` test binaries (`tests/l11_commands.rs`,
//! `tests/l16_arg_entry.rs`) whose crate root carries only `core`, `commands`,
//! `analyze`, `settings`, `i18n`, `notice` and `mem`. Neither has
//! `crate::indexer` or `crate::views`, so a unit test there that names the three
//! ceilings fails to compile in those binaries (`E0433`, three times) no matter
//! what it asserts.
//!
//! This file is the way in from outside: `[lib] crate-type` includes `rlib`
//! (the parity harness links it too) and `indexer`, `views::log_panel` and `mem`
//! are all `pub` in `src/lib.rs`, so the ceilings are reachable through their
//! public readers — no `#[path]` include, and no access to the private
//! `commands` tree. That is the same surface `memory-stats` reports through.
//!
//! The point is the relation, not the numbers: raise any store's ceiling far
//! enough that the three no longer fit `mem::BUDGET` and this goes red at
//! `cargo test`, before the host turns an over-budget instance into an
//! uncatchable trap
//! (`docs/开发计划/20261208-1230-T-插件内存超限崩溃-开发计划.md`).

use openidea_plugin_mybatis_plus_sql_visualizer::indexer::{JavaIndexBudget, XmlStatementIndex};
use openidea_plugin_mybatis_plus_sql_visualizer::mem::BUDGET;
use openidea_plugin_mybatis_plus_sql_visualizer::views::log_panel;

/// Java index, XML statement index and panel text buffer, summed, have to stay
/// inside the budget they share.
///
/// Each ceiling comes from the store's own reader, so a store that moves its
/// limit moves this test with it; a literal here would go stale instead.
#[test]
fn the_stores_share_one_budget() {
    let java = JavaIndexBudget::default().max_heap_bytes;
    let xml = XmlStatementIndex::max_bytes();
    let panel = log_panel::text_limit_bytes();
    // A reader answering zero would make the sum pass for the wrong reason.
    assert!(
        java > 0 && xml > 0 && panel > 0,
        "a store with no ceiling is not a store this guard can check: {java} / {xml} / {panel}"
    );
    let stores = java + xml + panel;
    assert!(
        stores <= BUDGET,
        "the stores' ceilings sum to {stores} bytes, over the {BUDGET} byte budget"
    );
}
