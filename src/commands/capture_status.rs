//! `capture-status`: report the live capture state without touching the socket.
//!
//! When no agent is attached the command names the file path alternative
//! (`capture-open-log`) instead of pretending a connection exists.

use std::fmt::Write as _;

use openidea_plugin::{Error, Invocation};

use crate::capture::bridge;
use crate::commands::common;

/// Matches `[[contributes.commands]] id` in `plugin.toml`.
pub const ID: &str = "capture-status";

/// Dispatch entry.
pub fn run(_ctx: &Invocation, _arg: Option<&str>) -> Result<Option<String>, Error> {
    common::emit_showing(&status_text(&bridge::Stats::current()))?;
    Ok(None)
}

fn status_text(stats: &bridge::Stats) -> String {
    let mut out = String::new();
    if stats.connected {
        let _ = writeln!(
            out,
            "-- capture-status: connected (port {}, socket {})",
            stats
                .port
                .map_or_else(|| "-".to_string(), |p| p.to_string()),
            stats
                .socket_id
                .map_or_else(|| "-".to_string(), |id| id.to_string())
        );
        let _ = writeln!(
            out,
            "-- url: {}",
            stats.url.as_deref().unwrap_or("(unknown)")
        );
        // P17: the process actually attached. An agent whose hello carries no
        // pid prints no line at all — never `-- pid: -`.
        if let Some(pid) = stats.agent_pid {
            let _ = writeln!(out, "-- pid: {pid}");
        }
        let _ = writeln!(
            out,
            "-- frames: {} (events {}), bad: {}, dropped: {}, queued: {}",
            stats.frames, stats.events, stats.bad_frames, stats.dropped, stats.queued
        );
        let _ = writeln!(
            out,
            "-- last error: {}",
            stats.last_error.as_deref().unwrap_or("none")
        );
        return out;
    }

    let _ = writeln!(
        out,
        "-- capture-status: not connected [{}]",
        bridge::KEY_NOT_CONNECTED
    );
    let _ = writeln!(
        out,
        "-- alternative: `capture-open-log <log path>` reads an exported console log [{}]",
        bridge::KEY_FILE_HINT
    );
    if stats.frames > 0 || stats.bad_frames > 0 {
        let _ = writeln!(
            out,
            "-- last session: frames={} events={} bad={} dropped={}",
            stats.frames, stats.events, stats.bad_frames, stats.dropped
        );
    }
    if let Some(error) = &stats.last_error {
        let _ = writeln!(out, "-- last error: {error}");
    }
    // The Run-console source is a separate subscription from the socket: when
    // neither is live this line is the only way to tell "subscribed but the
    // switch is off" (suppressed climbing) from "never subscribed" (skipped 0,
    // state none). T4-2: it reads the same slot the panel renders.
    let run = crate::capture::run_output::stats();
    let _ = writeln!(
        out,
        "-- run-console: state={:?} chunks={} lines={} skipped={} suppressed={} pending={}",
        run.state, run.chunks, run.lines, run.skipped, run.suppressed, run.pending
    );
    let (beat_armed, beat_pending) = crate::capture::run_output::refresh_state();
    let _ = writeln!(
        out,
        "-- run-console-refresh: armed={beat_armed} pending={beat_pending}"
    );
    // J2-1: the retry ladder's own state. `step` is the index into
    // `retry::BACKOFF_MS` the *pending* beat will use; a step that never grows
    // while `armed` stays true means the host never delivered `Event::Timer`
    // (the beat was armed and then lost), which reads on the status bar as a
    // tier that never advances.
    let _ = writeln!(
        out,
        "-- capture-retry: step={} armed={} waiting={}",
        crate::capture::retry::step(),
        crate::capture::retry::is_armed(),
        crate::capture::bridge::any_waiting()
    );
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::capture::bridge::test_guard;
    use openidea_plugin::mock::MockHost;

    #[test]
    fn commands_capture_status_without_a_session_points_at_the_log_path() {
        let host = MockHost::install();
        let _guard = test_guard();
        run(&host.invocation(), None).unwrap();
        let text = &host.output()[common::CHANNEL];
        assert!(text.contains(bridge::KEY_NOT_CONNECTED), "{text}");
        assert!(text.contains(bridge::KEY_FILE_HINT), "{text}");
        assert!(text.contains("capture-open-log"), "{text}");
    }

    #[test]
    fn commands_capture_status_reports_a_live_session() {
        let host =
            MockHost::install().with_capabilities(&["project.read", "events", "net:127.0.0.1"]);
        let _guard = test_guard();
        let project = host.invocation().project().expect("project");
        let socket = bridge::connect(&project, "wss://127.0.0.1:17890/mpsv").expect("connect");
        run(&host.invocation(), None).unwrap();
        let text = &host.output()[common::CHANNEL];
        assert!(text.contains("connected (port 17890"), "{text}");
        assert!(text.contains(&format!("socket {socket}")), "{text}");
        assert!(text.contains("frames: 0"), "{text}");
        assert!(text.contains("last error: none"), "{text}");
        // No hello yet: no pid line at all, not `-- pid: -`.
        assert!(!text.contains("-- pid:"), "{text}");
    }

    /// P17: the pid the agent announced in its hello is the one diagnostic the
    /// panel could not state — "connected" alone cannot tell which JVM is on the
    /// port.
    #[test]
    fn commands_capture_status_names_the_attached_agent_pid() {
        let host =
            MockHost::install().with_capabilities(&["project.read", "events", "net:127.0.0.1"]);
        let _guard = test_guard();
        let project = host.invocation().project().expect("project");
        let socket = bridge::connect(&project, "wss://127.0.0.1:17891/mpsv").expect("connect");
        let hello =
            crate::capture::ws::encode_envelope(crate::capture::ws::CMD_HELLO, "{\"pid\":4321}");
        host.push_websocket_message(socket, hello.as_bytes())
            .expect("push the hello frame");
        bridge::poll(1_000).expect("poll");

        run(&host.invocation(), None).unwrap();
        let text = &host.output()[common::CHANNEL];
        assert!(text.contains("-- pid: 4321"), "{text}");
    }
}
