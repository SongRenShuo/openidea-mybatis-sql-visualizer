//! MyBatis SQL Visualizer for OpenIDEA.
//!
//! The port keeps the same split as the IntelliJ edition: platform-facing
//! surfaces (commands, views, providers, MCP tools) live in this crate, while
//! the pure rendering logic lives in [`core`] and — for capabilities that need
//! a JVM — in the engine jar exported by the IntelliJ repository (`engine/`).
//!
//! Every command is a thin shell: read a project file, call one [`core`] entry
//! point, format the result into the shared Output channel. Nothing here
//! guesses: rendered results carry `exact` / `partial` / `unresolved`, and
//! `unresolved` never produces SQL.

// `serde_json::json!` expands recursively; the panels' label maps are past the
// default 128 once a view carries ~45 strings.
#![recursion_limit = "256"]

mod commands;

// Module tree is declared once here so implementation lanes never touch this
// file: each lane owns one directory and fills the placeholders in place.
// Optional exports (`views`, `providers`, `indexing`, `mcp`, …) are added to
// `register_plugin!` by the controller once a lane's registration is merged.
pub mod analyze;
pub mod capture;
pub mod core;
pub mod execute;
pub mod i18n;
pub mod indexer;
pub mod mcp;
pub mod providers;
pub mod settings;
pub mod sidecar;
pub mod views;

use openidea_plugin::{Error, Invocation, Plugin, register_plugin};

/// Plugin state. Every command is stateless for now, so nothing is stored yet;
/// state that must survive idle collection will go through `host::storage`.
#[derive(Default)]
pub struct Main;

impl Plugin for Main {
    /// Writes the debug-timing boot line when `debug.timing` is on (S1 of the
    /// cold-start gutter plan): the process's unix epoch in ms, the reference
    /// point for "how long after startup did a provider request enter". Off (the
    /// default) it writes nothing and formats nothing.
    ///
    /// Also the one place `log.autoCaptureOnStart` is honoured (lane W47): the
    /// SQL Log row says "start listening when the project starts", and activation
    /// is that moment. The hook runs the same chain the `capture-start` click
    /// runs and reports its outcome in the Output tab and at WARN, so an
    /// auto-start that cannot dial says why instead of looking idle.
    fn activate(&mut self, _ctx: &openidea_plugin::Context) -> Result<(), Error> {
        if crate::providers::debug::enabled() {
            crate::providers::debug::log(&format!(
                "boot epoch_ms={}",
                crate::providers::debug::epoch_ms()
            ));
        }
        crate::commands::capture_start::auto_start_on_activate();
        Ok(())
    }

    fn run_command(
        &mut self,
        id: &str,
        ctx: &Invocation,
        arg: Option<&str>,
    ) -> Result<Option<String>, Error> {
        match id {
            commands::render_xml::ID => commands::render_xml::run_with_arg(ctx, arg),
            commands::check_sql::ID => commands::check_sql::run(ctx, arg),
            commands::explain::ID => commands::explain::run(ctx, arg),
            commands::perf_advice::ID => commands::perf_advice::run(ctx, arg),
            commands::generate_crud::ID => commands::generate_crud::run(ctx, arg),
            commands::rollback_plan::ID => commands::rollback_plan::run(ctx, arg),
            commands::render_log::ID => commands::render_log::run(ctx, arg),
            commands::capture_start::ID => commands::capture_start::run(ctx, arg),
            commands::capture_stop::ID => commands::capture_stop::run(ctx, arg),
            commands::capture_status::ID => commands::capture_status::run(ctx, arg),
            commands::capture_poll::ID => commands::capture_poll::run(ctx, arg),
            commands::capture_open_log::ID => commands::capture_open_log::run(ctx, arg),
            commands::open_logs::ID => commands::open_logs::run(ctx, arg),
            commands::open_workbench::ID => commands::open_workbench::run(ctx, arg),
            commands::sql_to_java::ID => commands::sql_to_java::run(ctx, arg),
            commands::preview_sql::ID => commands::preview_sql::run(ctx, arg),
            commands::preview_sql_diff::ID => commands::preview_sql_diff::run(ctx, arg),
            commands::index_stats::ID => commands::index_stats::run(ctx, arg),
            commands::mapper_goto::ID => commands::mapper_goto::run(ctx, arg),
            commands::mapper_preview::ID => commands::mapper_preview::run(ctx, arg),
            commands::cache_clear::ID => commands::cache_clear::run(ctx, arg),
            commands::build_info::ID => commands::build_info::run(ctx, arg),
            commands::open_permissions::ID => commands::open_permissions::run(ctx, arg),
            _ => Err(Error::NotFound(format!("command {id}"))),
        }
    }

    /// `websocket-ready` wakes the capture consumer instead of polling: the
    /// bridge drains at most 256 frames, reports host failures as a log line
    /// and never panics, so an event batch cannot fail activation.
    fn handle_events(&mut self, events: &[openidea_plugin::Event], ctx: &Invocation) {
        for event in events {
            if matches!(event, openidea_plugin::Event::WebSocketReady(_)) {
                let _ = crate::capture::bridge::on_websocket_ready(ctx);
            }
        }
    }
}

register_plugin!(
    Main,
    views,
    indexing,
    providers,
    injections,
    inlay_hints,
    diagnostics,
    language_features,
    hover,
    mcp
);

#[cfg(test)]
mod tests {
    use super::*;
    use openidea_plugin::mock::MockHost;

    #[test]
    fn routes_render_xml_to_its_command() {
        let host = MockHost::install();
        host.add_file(
            "/project/UserMapper.xml",
            r#"<mapper namespace="com.example.UserMapper">
                <select id="findById">SELECT id, name FROM users WHERE id = #{id}</select>
            </mapper>"#,
        );
        let mut plugin = Main;
        let out = plugin
            .run_command(
                commands::render_xml::ID,
                &host.invocation(),
                Some("/project/UserMapper.xml#com.example.UserMapper.findById"),
            )
            .unwrap();
        assert_eq!(out, None);
        let text = &host.output()[commands::CHANNEL];
        assert!(text.contains("-- com.example.UserMapper.findById (exact)"));
        assert!(text.contains("WHERE id = ?"));
    }

    #[test]
    fn check_sql_is_routed_too() {
        let host = MockHost::install();
        let mut plugin = Main;
        plugin
            .run_command(
                commands::check_sql::ID,
                &host.invocation(),
                Some("DELETE FROM users"),
            )
            .unwrap();
        let text = &host.output()[commands::CHANNEL];
        assert!(text.contains("DELETE"));
    }

    #[test]
    fn unknown_command_is_an_error() {
        let host = MockHost::install();
        let mut plugin = Main;
        let err = plugin
            .run_command("no-such-command", &host.invocation(), None)
            .unwrap_err();
        assert_eq!(err, Error::NotFound("command no-such-command".into()));
    }

    #[test]
    fn auto_capture_starts_at_activation_only_when_the_switch_is_on() {
        // `log.autoCaptureOnStart` (lane W47): the SQL Log row that says "start
        // listening when the project starts". Off is the declared default and
        // must stay completely quiet; on must reach the same chain the
        // capture-start click reaches — here that chain is observable as the
        // waiting state a refused dial records, plus its Output line.
        // The probe needs the loopback grant: without it the chain takes the
        // `denied` branch, which is a different outcome from "nothing listening".
        let host =
            MockHost::install().with_capabilities(&["project.read", "events", "net:127.0.0.1"]);
        let context = openidea_plugin::Context::default();
        let mut plugin = Main;

        // Off (the default): no dial, no Output line, no waiting state.
        {
            let _guard = crate::capture::bridge::test_guard();
            openidea_plugin::Plugin::activate(&mut plugin, &context).unwrap();
            assert!(
                crate::capture::bridge::waiting().is_none(),
                "the switch is off: nothing may dial"
            );
            let text = channel_text(&host);
            assert!(text.is_empty(), "off writes nothing, got {text:?}");
        }

        // On: activation starts the capture chain. The sandbox has no listening
        // socket, so the chain's own "waiting for the application" state is what
        // proves it ran — the same state a click would leave behind.
        {
            host.set_setting("log.autoCaptureOnStart", "true");
            let _guard = crate::capture::bridge::test_guard();
            openidea_plugin::Plugin::activate(&mut plugin, &context).unwrap();
            let waiting = crate::capture::bridge::waiting().expect("the refused dial waits");
            assert_eq!(waiting.port, crate::capture::bridge::DEFAULT_PORT);
            let text = channel_text(&host);
            assert!(
                text.contains(crate::capture::bridge::KEY_WAITING),
                "the reason is in the Output tab: {text}"
            );
            assert!(text.contains("-- capture-start"), "{text}");
        }

        // On, but with no project open: the hook has no handle to dial for, and
        // lane W47's rule is that this is never silent — the reason lands in the
        // Output tab and in the host log (WARN, which is what the host keeps).
        {
            let host = MockHost::install();
            host.set_project_root(None);
            host.set_setting("log.autoCaptureOnStart", "true");
            let _guard = crate::capture::bridge::test_guard();
            openidea_plugin::Plugin::activate(&mut plugin, &context).unwrap();
            let text = channel_text(&host);
            assert!(text.contains("-- capture-start (auto)"), "{text}");
            assert!(text.contains(commands::common::KEY_NO_PROJECT), "{text}");
            assert!(
                host.logs().iter().any(|(level, message)| {
                    *level == openidea_plugin::LogLevel::Warn
                        && message.contains("-- capture-start (auto)")
                }),
                "the host log carries the same reason: {:?}",
                host.logs()
            );
            assert!(crate::capture::bridge::waiting().is_none());
        }
    }

    /// The plugin's Output channel text, or empty when nothing was written.
    fn channel_text(host: &MockHost) -> String {
        host.output()
            .get(commands::CHANNEL)
            .cloned()
            .unwrap_or_default()
    }

    #[test]
    fn boot_timing_line_is_written_only_when_the_switch_is_on() {
        let host = MockHost::install();
        // Activation reaches the log panel through `auto_start_on_activate`
        // (lane W47): with `log.autoCaptureOnStart` on it pushes the panel state,
        // which touches the process-wide row store. The timing switch is off
        // here, so nothing is pushed today — but the lock is what keeps this
        // test correct if that ever changes, and it is what makes "摘掉自动监听的
        // 接线" show up as exactly one red (the switch's own case) instead of two.
        let _guard = crate::capture::bridge::test_guard();
        let context = openidea_plugin::Context::default();
        let mut plugin = Main;
        // Off (the default): activating writes no timing line.
        openidea_plugin::Plugin::activate(&mut plugin, &context).unwrap();
        assert!(
            host.logs()
                .iter()
                .all(|(_, message)| !message.contains("[mpsv-timing]")),
            "off by default, so no boot line"
        );
        // On: exactly one boot line carrying the unix epoch in ms.
        host.set_setting(crate::providers::debug::TIMING_SETTING, "true");
        openidea_plugin::Plugin::activate(&mut plugin, &context).unwrap();
        let boots: Vec<String> = host
            .logs()
            .into_iter()
            .filter(|(level, message)| {
                *level == openidea_plugin::LogLevel::Warn
                    && message.starts_with("[mpsv-timing] boot")
            })
            .map(|(_, message)| message)
            .collect();
        assert_eq!(boots.len(), 1, "{boots:?}");
        assert!(boots[0].contains("epoch_ms="), "{}", boots[0]);
    }
}
