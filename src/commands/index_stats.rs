//! `index-stats`: report what the process-wide Java/XML indexes hold, and what
//! building them cost.
//!
//! The indexes are fed by the document indexer on project open and on every
//! change; this command is the reading a big project needs before anyone can
//! claim the plugin is cheap there. It never triggers indexing itself.

use std::fmt::Write as _;

use openidea_plugin::{Error, Invocation};

use crate::commands::common;
use crate::indexer;

/// Matches `[[contributes.commands]] id` in `plugin.toml`.
pub const ID: &str = "index-stats";

/// Dispatch entry.
pub fn run(_ctx: &Invocation, _arg: Option<&str>) -> Result<Option<String>, Error> {
    common::emit_showing(&report(&indexer::index_stats()))?;
    Ok(None)
}

fn report(stats: &indexer::IndexStats) -> String {
    let mut out = String::new();
    let _ = writeln!(
        out,
        "-- index-stats: java {} files / {} methods (skipped {}), xml {} files / {} statements (skipped {})",
        stats.java_files,
        stats.java_methods,
        stats.java_skipped,
        stats.xml_files,
        stats.xml_statements,
        stats.xml_skipped
    );
    // The IDE's navigation graph is capped on its side (20,000 files) and it
    // stops sending documents past the cap without saying so. Print both numbers
    // so "why is this file not navigable" is answered by the same reading that
    // answers "how big is the index".
    let seen = stats.java_files + stats.xml_files;
    let _ = writeln!(
        out,
        "-- navigation: IDE cap {} files, this project reached {}{}",
        common::HOST_NAV_MAX_FILES,
        seen,
        if seen >= common::HOST_NAV_MAX_FILES {
            " — files past the cap never reach the plugin"
        } else {
            ""
        }
    );
    let _ = writeln!(
        out,
        "-- cost: {} documents, {:.1} MiB read, {:.0} ms total, {:.1} ms slowest document, {:.1} ms average",
        stats.documents,
        stats.bytes as f64 / (1024.0 * 1024.0),
        stats.micros as f64 / 1000.0,
        stats.slowest_micros as f64 / 1000.0,
        if stats.documents == 0 {
            0.0
        } else {
            stats.micros as f64 / 1000.0 / stats.documents as f64
        }
    );
    if stats.deferred_documents > 0 {
        // S3 of the cold-start plan: the indexer gives way to the editor's
        // providers, so a document's locations can arrive in pieces across
        // several host calls. `pending` is what is still waiting.
        let _ = writeln!(
            out,
            "-- pacing: {} documents sliced across calls, {} completed, {} waiting",
            stats.deferred_documents, stats.resumed_documents, stats.pending_documents
        );
    }
    if stats.java_skipped + stats.xml_skipped > 0 {
        let _ = writeln!(
            out,
            "-- note: files beyond the index budget are skipped; rows from them have no jump target"
        );
    }
    // The last line is always the heap reading: a big project's cost question
    // ("cheap enough?") is answered by the water-mark, not by the counts above,
    // and it belongs in the same reading as them so one Output tab shows both.
    // `memory-stats` is the fuller version (per-store budgets).
    let (heap, peak) = crate::mem::reading();
    let _ = writeln!(
        out,
        "-- memory: heap {:.1} MiB, peak {:.1} MiB",
        crate::mem::mib(heap),
        crate::mem::mib(peak)
    );
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use openidea_plugin::mock::MockHost;

    #[test]
    fn commands_index_stats_reports_counts_and_cost() {
        let _guard = indexer::test_index_lock();
        let host = MockHost::install();
        indexer::clear_indexes();
        indexer::index_source(
            "/project/src/main/java/com/acme/UserMapper.java",
            "package com.acme;\npublic interface UserMapper {\n  int findById(long id);\n}\n",
        );
        indexer::index_source(
            "/project/src/main/resources/mapper/UserMapper.xml",
            "<mapper namespace=\"com.acme.UserMapper\"><select id=\"findById\">select 1</select></mapper>",
        );

        run(&host.invocation(), None).unwrap();
        let text = &host.output()[common::CHANNEL];
        assert!(text.contains("java 1 files / 1 methods"), "{text}");
        assert!(text.contains("xml 1 files / 1 statements"), "{text}");
        assert!(text.contains("2 documents"), "{text}");
        assert!(text.contains("MiB read"), "{text}");
        assert!(text.contains("slowest document"), "{text}");
        // The IDE's navigation cap is named in the same reading: a project over
        // it loses navigation for its newest files and this is where that shows.
        assert!(
            text.contains("-- navigation: IDE cap 20000 files, this project reached 2"),
            "{text}"
        );
        assert!(!text.contains("beyond the index budget"), "{text}");
        // The heap reading closes every report: it is the line the memory plan's
        // P0 item 4 added, and it must stay last so `tail -1` reads it.
        assert!(
            text.lines()
                .last()
                .is_some_and(|line| line.starts_with("-- memory:")),
            "{text}"
        );
        indexer::clear_indexes();
    }
}
