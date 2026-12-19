//! `mcp-audit`: the last MCP calls this plugin answered (D-12).
//!
//! Every MCP call is recorded into the plugin's own storage
//! ([`crate::mcp::audit`]) — including the refused ones, which is the half a
//! user most wants to find later. Until this command there was **no** way to
//! read that ring back: `audit::recent` had only its tests as a caller, so the
//! trail existed and nobody could see it.
//!
//! The command writes the newest 50 records to the Output channel, one per
//! line: when, which tool, how big the answer was, whether it was masked and
//! whether it came back `unresolved`, plus the (already masked, already
//! truncated) argument summary.

use std::fmt::Write as _;

use openidea_plugin::{Error, Invocation};

use crate::commands::common;
use crate::mcp::audit;

/// Matches `[[contributes.commands]] id` in `plugin.toml`.
pub const ID: &str = "mcp-audit";

/// How many records the command shows. The ring holds more; 50 is what a reader
/// can scan, and the Output channel caps the block anyway.
pub const LIMIT: usize = 50;

/// Dispatch entry.
pub fn run(_ctx: &Invocation, arg: Option<&str>) -> Result<Option<String>, Error> {
    // An optional numeric argument narrows or widens the list within the ring.
    let limit = arg
        .map(str::trim)
        .filter(|text| !text.is_empty())
        .and_then(|text| text.parse::<usize>().ok())
        .map(|limit| limit.clamp(1, 200))
        .unwrap_or(LIMIT);
    let records = audit::recent(limit);
    let mut text = String::new();
    let _ = writeln!(text, "-- mcp-audit: newest {limit} MCP calls");
    if records.is_empty() {
        let _ = writeln!(
            text,
            "-- no MCP call has been recorded yet (the ring is empty)"
        );
        common::emit(&text)?;
        return Ok(None);
    }
    for record in &records {
        let _ = writeln!(
            text,
            "-- at={} tool={} bytes={}{}{} args={}",
            record.at_ms,
            record.tool,
            record.result_bytes,
            if record.masked { " masked" } else { "" },
            if record.unresolved { " unresolved" } else { "" },
            record.arguments
        );
    }
    common::emit(&text)?;
    Ok(None)
}

#[cfg(test)]
mod tests {
    use super::*;
    use openidea_plugin::mock::MockHost;

    #[test]
    fn an_empty_ring_says_so_instead_of_printing_nothing() {
        let host = MockHost::install();
        run(&host.invocation(), None).expect("the command answers");
        let text = &host.output()[common::CHANNEL];
        assert!(text.contains("-- mcp-audit:"), "{text}");
        assert!(text.contains("ring is empty"), "{text}");
    }

    #[test]
    fn the_recorded_calls_are_listed_newest_first() {
        let host = MockHost::install();
        audit::record("sqlv_check_sql", r#"{"sql":"SELECT 1"}"#, "{}", false);
        audit::record("sqlv_perf_advice", r#"{"sql":"SELECT 2"}"#, "{}", true);
        run(&host.invocation(), None).expect("the command answers");
        let text = &host.output()[common::CHANNEL];
        assert!(text.contains("sqlv_check_sql"), "{text}");
        assert!(text.contains("sqlv_perf_advice"), "{text}");
        let advice = text.find("sqlv_perf_advice").expect("the second call");
        let check = text.find("sqlv_check_sql").expect("the first call");
        assert!(advice < check, "newest first: {text}");
        assert!(text.contains("masked"), "the masked flag is shown: {text}");
    }

    /// The argument is the limit, clamped: a huge number cannot ask for the
    /// whole ring, and 0 is one record rather than none.
    #[test]
    fn the_limit_argument_is_clamped() {
        let host = MockHost::install();
        run(&host.invocation(), Some("0")).expect("the command answers");
        assert!(
            host.output()[common::CHANNEL].contains("newest 1 MCP calls"),
            "{}",
            &host.output()[common::CHANNEL]
        );
        run(&host.invocation(), Some("9999")).expect("the command answers");
        assert!(
            host.output()[common::CHANNEL].contains("newest 200 MCP calls"),
            "{}",
            &host.output()[common::CHANNEL]
        );
    }
}
