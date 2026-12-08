//! `memory-stats`: the heap water-mark and what the three process-wide stores
//! hold against the budget they share.
//!
//! `index-stats` answers "how much did indexing read"; this answers "what is it
//! costing", which is the question the 256 MiB trap is about
//! (`docs/开发计划/20261208-1230-T-插件内存超限崩溃-开发计划.md`, P0 item 5).
//! The host turns a failed `memory.grow` into a trap that costs every index and
//! the panel buffer, and wasm linear memory never shrinks, so the reading that
//! matters is the peak, not the live set.
//!
//! **Read-only.** No indexing is triggered, no file is read, no store is
//! touched: it samples the heap and adds up what the stores already report. That
//! is what makes it safe to run at any moment, including right before a crash.
//!
//! Output is plain English like `index-stats` (no i18n key): it is a diagnostic
//! reading, grepped out of the Output tab, not a sentence the user is asked to
//! read.

use std::fmt::Write as _;

use openidea_plugin::{Error, Invocation};

use crate::commands::common;
use crate::indexer::{self, JavaIndexBudget};
use crate::mem;
use crate::views::log_panel;

/// Matches `[[contributes.commands]] id` in `plugin.toml`.
pub const ID: &str = "memory-stats";

/// Dispatch entry.
pub fn run(_ctx: &Invocation, _arg: Option<&str>) -> Result<Option<String>, Error> {
    common::emit_showing(&report())?;
    Ok(None)
}

fn report() -> String {
    let mut out = String::new();

    // `reading()` samples first, so the line carries this command's own heap and
    // lifts the peak if it is the highest yet.
    let (heap, peak) = mem::reading();
    let _ = writeln!(
        out,
        "-- memory: heap {:.1} MiB, peak {:.1} MiB, host limit {:.1} MiB, budget {:.1} MiB, headroom {:.1} MiB",
        mem::mib(heap),
        mem::mib(peak),
        mem::mib(mem::HOST_LIMIT),
        mem::mib(mem::BUDGET),
        mem::mib(mem::HEADROOM),
    );

    // Each store is read under its own guard and the guard is released before
    // the next one, the same order `indexer::index_stats` uses: the two indexes
    // are separate mutexes and holding both is never needed.
    let java_heap = indexer::java_methods().indexed_heap_bytes();
    // The ceiling comes from the budget the process-wide index is built with
    // (`JavaMethodIndex::new()` → `JavaIndexBudget::default()`), never from a
    // literal: moving the budget moves this line.
    let java_max = JavaIndexBudget::default().max_heap_bytes;
    let (xml_heap, xml_full) = {
        let xml = indexer::xml_statements();
        (xml.indexed_heap_bytes(), xml.at_capacity())
    };
    // The other two ceilings come from their stores' own readers, for the same
    // reason as `java_max`: a copy of the constant here would go stale the
    // moment the store moved it.
    let xml_max = indexer::XmlStatementIndex::max_bytes();
    let panel_text = log_panel::buffered_len();
    let panel_max = log_panel::text_limit_bytes();
    let panel_cut = log_panel::buffer_truncated();

    // Every ceiling above is the store's own reader — `max_heap_bytes`,
    // `XmlStatementIndex::max_bytes()`, `log_panel::text_limit_bytes()` — so the
    // numbers cannot drift from the limits the stores actually enforce, and no
    // ceiling is a literal in this file. `(at capacity: …)` and `(truncated: …)`
    // answer a different question: not "how big is the ceiling" but "has this
    // store reached it", which a fraction alone does not say.
    let _ = writeln!(
        out,
        "-- stores: java {:.1} MiB est / {:.1} MiB, xml {:.1} MiB est / {:.1} MiB (at capacity: {}), panel text {:.1} MiB / {:.1} MiB (truncated: {})",
        mem::mib(java_heap),
        mem::mib(java_max),
        mem::mib(xml_heap),
        mem::mib(xml_max),
        if xml_full { "yes" } else { "no" },
        mem::mib(panel_text),
        mem::mib(panel_max),
        if panel_cut { "yes" } else { "no" },
    );

    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use openidea_plugin::mock::MockHost;

    /// The reading itself: both lines, the platform ceiling, MiB everywhere, and
    /// no panic on an empty index (the state a freshly restarted instance is in,
    /// which is exactly when the user runs this).
    #[test]
    fn commands_memory_stats_reports_the_heap_and_the_stores() {
        let _guard = indexer::test_index_lock();
        let host = MockHost::install();
        indexer::clear_indexes();

        run(&host.invocation(), None).unwrap();
        let text = &host.output()[common::CHANNEL];
        let memory = text
            .lines()
            .find(|line| line.starts_with("-- memory:"))
            .unwrap_or_else(|| panic!("no `-- memory:` line in {text}"));
        let stores = text
            .lines()
            .find(|line| line.starts_with("-- stores:"))
            .unwrap_or_else(|| panic!("no `-- stores:` line in {text}"));

        // The ceiling is the platform's, read through `mem`, not a literal here.
        assert!(memory.contains("host limit 256.0 MiB"), "{memory}");
        assert!(memory.contains("budget 160.0 MiB"), "{memory}");
        assert!(memory.contains("headroom 96.0 MiB"), "{memory}");
        assert!(memory.contains("heap "), "{memory}");
        assert!(memory.contains("peak "), "{memory}");

        // An empty index is a reading of zero, not an omission.
        assert!(stores.contains("java 0.0 MiB est"), "{stores}");
        assert!(stores.contains("xml 0.0 MiB est"), "{stores}");
        assert!(stores.contains("panel text 0.0 MiB"), "{stores}");
        // Both "is it at the ceiling" markers survive the ceiling numbers: a
        // fraction says how close, not whether the store stopped taking input.
        assert!(stores.contains("(at capacity: no)"), "{stores}");
        assert!(stores.contains("(truncated: no)"), "{stores}");

        // The line as a whole, in order, with every ceiling read from its own
        // store: a dropped ceiling or a reordered field is one diff here instead
        // of a hole none of the `contains` checks above would notice.
        let expected = format!(
            "-- stores: java 0.0 MiB est / {:.1} MiB, xml 0.0 MiB est / {:.1} MiB (at capacity: no), panel text 0.0 MiB / {:.1} MiB (truncated: no)",
            mem::mib(JavaIndexBudget::default().max_heap_bytes),
            mem::mib(indexer::XmlStatementIndex::max_bytes()),
            mem::mib(log_panel::text_limit_bytes()),
        );
        assert_eq!(stores, &expected);

        // Every number on both lines carries the unit: a bare byte count is the
        // reading nobody can compare across runs.
        for line in [memory, stores] {
            for field in line.split(", ") {
                assert!(
                    field.contains("MiB"),
                    "`{field}` in `{line}` has no MiB suffix"
                );
            }
        }
        indexer::clear_indexes();
    }

    /// Every ceiling is its store's own reading, so the two move together: a
    /// store that raises its limit changes this line without this file moving,
    /// and a literal copied here would go stale instead.
    #[test]
    fn commands_memory_stats_reads_every_ceiling_from_its_store() {
        let _guard = indexer::test_index_lock();
        let host = MockHost::install();
        indexer::clear_indexes();

        run(&host.invocation(), None).unwrap();
        let text = &host.output()[common::CHANNEL];
        let java = format!(
            "java 0.0 MiB est / {:.1} MiB",
            mem::mib(JavaIndexBudget::default().max_heap_bytes)
        );
        assert!(text.contains(&java), "{text}");
        let xml = format!(
            "xml 0.0 MiB est / {:.1} MiB",
            mem::mib(indexer::XmlStatementIndex::max_bytes())
        );
        assert!(text.contains(&xml), "{text}");
        let panel = format!(
            "panel text 0.0 MiB / {:.1} MiB",
            mem::mib(log_panel::text_limit_bytes())
        );
        assert!(text.contains(&panel), "{text}");
        indexer::clear_indexes();
    }

    /// `plugin.toml` is the only place the id is declared; a rename on one side
    /// and not the other is silent at build time (`commands/mod.rs`).
    #[test]
    fn commands_memory_stats_id_matches_the_manifest() {
        let manifest = include_str!("../../plugin.toml");
        let entry = format!("[[contributes.commands]]\nid = \"{ID}\"");
        assert!(manifest.contains(&entry), "plugin.toml has no `{ID}` entry");
        let titled = format!("id = \"{ID}\"\ntitle = \"Memory Stats\"");
        assert!(
            manifest.contains(&titled),
            "the `{ID}` entry has no title the language packs carry"
        );
    }

    /// The title is the locale key the host translates; a command whose title is
    /// in neither pack shows up untranslated in the menus.
    #[test]
    fn commands_memory_stats_title_is_in_both_language_packs() {
        for (name, pack) in [
            ("en", include_str!("../../locales/en.json")),
            ("zh-CN", include_str!("../../locales/zh-CN.json")),
        ] {
            assert!(
                pack.contains("\"Memory Stats\": \""),
                "locales/{name}.json has no `Memory Stats` title"
            );
        }
    }
}
