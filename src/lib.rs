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
// default 128 once a view carries ~45 strings, and past 256 once the capture
// status line grew a shifted-port sentence and a retry-ladder tier.
#![recursion_limit = "512"]

mod commands;

// Module tree is declared once here so implementation lanes never touch this
// file: each lane owns one directory and fills the placeholders in place.
// Optional exports (`views`, `providers`, `indexing`, `mcp`, …) are added to
// `register_plugin!` by the controller once a lane's registration is merged.
pub mod analyze;
pub mod capture;
pub mod console;
pub mod core;
pub mod execute;
pub mod i18n;
pub mod indexer;
pub mod mcp;
// The heap water-mark and the one budget every store shares: the host traps
// the instance on a failed `memory.grow`, so the numbers live in one place.
pub mod mem;
// The "why is the capture empty" sentences (D1 of the 2026-12-05 acceptance):
// the log panel and both log commands show the same text, so it belongs to
// neither layer.
pub mod notice;
pub mod providers;
pub mod settings;
pub mod sidecar;
// The retry guard the two `host::subscribe` callers share (`run-output` and
// `project-tree-expanded`): how long a refusal buys, and when the same refusal
// stops being news. Reachable from `capture` and `indexer` alike, so neither
// owns the other's pacing.
pub mod subscription;
pub mod views;

use openidea_plugin::{Error, Invocation, Plugin, register_plugin};

/// Plugin state. Every command is stateless for now, so nothing is stored yet;
/// state that must survive idle collection will go through `host::storage`.
#[derive(Default)]
pub struct Main;

impl Plugin for Main {
    /// Writes the debug-timing boot line when `debug.timing` is on (S1 of the
    /// cold-start gutter plan).
    ///
    /// Also the first of the three chances `log.autoCaptureOnStart` gets: the SQL
    /// Log row says "start listening when the project starts", and the host's
    /// `activate` is *not* that moment — the manifest declares no
    /// `on-startup-finished`, so the host builds this runtime on the first code
    /// call and reuses it for the whole session, which is usually before a
    /// project is mounted. [`commands::capture_start::bootstrap`] therefore keeps
    /// re-checking (here, in [`Self::run_command`] and in
    /// [`Self::handle_events`]) and starts capture at most once per project root.
    ///
    /// Also the one place `project-tree-expanded` is subscribed
    /// ([`indexer::tree`]): the host pushes the folders the user already had
    /// expanded at subscribe time, so subscribing at activation — rather than
    /// waiting for the first expand — is what makes that first expand cheap.
    /// The activation context is handed in for the same reason as
    /// `run_output`'s below: a grant granted in Settings restarts the plugin, so
    /// this runs again and the tree guard drops a pending retry backoff
    /// ([`indexer::tree::ensure_subscription_at_activate`]).
    fn activate(&mut self, ctx: &openidea_plugin::Context) -> Result<(), Error> {
        if crate::providers::debug::enabled() {
            crate::providers::debug::log(&format!(
                "boot epoch_ms={}",
                crate::providers::debug::epoch_ms()
            ));
        }
        crate::indexer::tree::ensure_subscription_at_activate(ctx);
        // The waiting table is keyed by project root (lane waiting-per-project),
        // so it has to learn when a project goes away. The host reports exactly
        // that (`project-closed`, carrying the root), which is cheaper and more
        // honest than guessing from read patterns; a refusal is one WARN and the
        // table's own bound keeps it finite either way.
        crate::capture::bridge::ensure_project_closed_subscription();
        crate::commands::capture_start::bootstrap();
        // `run.output` (API 1.21): the Run console is the one capture source the
        // user does not have to set up, so it is subscribed as early as the
        // plugin exists. A refused grant or an older host is recorded for the
        // panel, never returned as an error — the other paths still work.
        //
        // The activation context is handed in because it is the only signal a
        // grant change produces: the host restarts the plugin when the user
        // ticks `run.output` in Settings, so this runs again with the new
        // grants and a pending retry backoff is dropped (see
        // [`run_output::ensure_subscription_at_activate`]).
        crate::capture::run_output::ensure_subscription_at_activate(ctx);
        // Console link rules (API 1.21): the host keeps them per plugin until it
        // stops, so one push here is enough. A refusal (an older host, or a rule
        // the host rejects) must not break activation — the console simply keeps
        // its plain text.
        if let Err(error) = crate::console::publish()
            && crate::providers::debug::enabled()
        {
            crate::providers::debug::log(&format!("console links refused: {error}"));
        }
        Ok(())
    }

    fn run_command(
        &mut self,
        id: &str,
        ctx: &Invocation,
        arg: Option<&str>,
    ) -> Result<Option<String>, Error> {
        // `log.autoCaptureOnStart` (see `capture_start::bootstrap`): activation is
        // once per session, so every command is another chance for the project to
        // have appeared. `capture-start` *is* the chain and `capture-stop` is the
        // user's "not now", so neither one asks for it.
        if id == commands::capture_stop::ID {
            commands::capture_start::note_user_stop();
        } else if id != commands::capture_start::ID {
            commands::capture_start::bootstrap();
        }
        match id {
            commands::render_xml::ID => commands::render_xml::run_with_arg(ctx, arg),
            commands::check_sql::ID => commands::check_sql::run(ctx, arg),
            commands::explain::ID => commands::explain::run(ctx, arg),
            commands::perf_advice::ID => commands::perf_advice::run(ctx, arg),
            commands::generate_crud::ID => commands::generate_crud::run(ctx, arg),
            commands::describe_table::ID => commands::describe_table::run(ctx, arg),
            commands::open_query_console::ID => commands::open_query_console::run(ctx, arg),
            commands::view_table_data::ID => commands::view_table_data::run(ctx, arg),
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
            commands::memory_stats::ID => commands::memory_stats::run(ctx, arg),
            commands::mapper_goto::ID => commands::mapper_goto::run(ctx, arg),
            commands::mapper_preview::ID => commands::mapper_preview::run(ctx, arg),
            commands::cache_clear::ID => commands::cache_clear::run(ctx, arg),
            commands::build_info::ID => commands::build_info::run(ctx, arg),
            commands::open_permissions::ID => commands::open_permissions::run(ctx, arg),
            commands::console_sql::ID => commands::console_sql::run(ctx, arg),
            _ => Err(Error::NotFound(format!("command {id}"))),
        }
    }

    /// `websocket-ready` wakes the capture consumer instead of polling: the
    /// bridge drains at most 256 frames, reports host failures as a log line
    /// and never panics, so an event batch cannot fail activation.
    ///
    /// `run-output` (API 1.21) is the zero-configuration source: the host hands
    /// each console chunk over as `Event::Other` with the kind `run-output`, and
    /// [`crate::capture::run_output`] puts the lines back together and appends
    /// them to the same panel buffer the agent path writes, so the panel's
    /// existing parser turns them into rows. Every other kind is left alone.
    ///
    /// Every batch is also a chance to notice a project that was not there at
    /// activation (the bootstrap subscribes to `file-opened` for exactly that):
    /// it is idempotent per project, so `websocket-ready` traffic costs a lookup.
    /// `project-tree-expanded` warms the indexes for the folders the user just
    /// opened ([`indexer::tree`]): the host's own document feed covers a
    /// fraction of a large project, so this is what makes the *next* jump a hit
    /// instead of a disk read. The folders of a whole batch are collected
    /// before any of them is warmed, so one batch is one pass.
    fn handle_events(&mut self, events: &[openidea_plugin::Event], ctx: &Invocation) {
        // Idempotent, and paced: a subscription that could not land at
        // activation gets another try here only once its backoff elapsed
        // (5 s → 30 s → 2 min), not once per batch — the grant arriving is
        // reported by a fresh activation instead, which drops the backoff.
        crate::capture::run_output::ensure_subscription();
        for event in events {
            match event {
                openidea_plugin::Event::WebSocketReady(_) => {
                    let _ = crate::capture::bridge::on_websocket_ready(ctx);
                }
                // API 1.21: our own `host::schedule` beat. The ladder owns the
                // dial and the re-arm (lane L1), so this only routes the event;
                // a `Timer` id we did not set is left alone.
                openidea_plugin::Event::Timer(id) => {
                    let _ = crate::capture::retry::on_timer(ctx, id);
                }
                // Lane waiting-per-project: a closed project's wait entry goes
                // with it. The event carries the root, so the table does not have
                // to keep an entry for a project the host has forgotten.
                openidea_plugin::Event::ProjectClosed(root) => {
                    crate::capture::bridge::on_project_closed(root);
                }
                _ => {}
            }
            crate::capture::run_output::on_event(event);
        }
        let folders = crate::indexer::tree::collect(events);
        if !folders.is_empty() {
            crate::indexer::tree::warm(ctx, &folders);
        }
        crate::commands::capture_start::bootstrap();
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
    project_view,
    rename,
    mcp
);

#[cfg(test)]
mod tests {
    use super::*;
    use openidea_plugin::mock::MockHost;

    /// The wiring, not the module: `handle_events` is what the host calls, and
    /// `project-tree-expanded` must reach the index warm-up through it.
    ///
    /// Two indexes and two store sets are process-wide, so this test takes the
    /// same lock every command-level index test takes.
    #[test]
    fn a_project_tree_expanded_event_warms_the_index() {
        let _guard = crate::indexer::test_index_lock();
        crate::indexer::clear_indexes();
        let host = MockHost::install().with_capabilities(&["project.read", "events"]);
        host.set_project_root(Some("/project"));
        host.add_file(
            "/project/src/main/java/com/acme/UserMapper.java",
            "package com.acme; public interface UserMapper { int findById(int id); }",
        );
        assert_eq!(crate::indexer::index_stats().java_files, 0);

        let mut plugin = Main;
        openidea_plugin::Plugin::handle_events(
            &mut plugin,
            &[openidea_plugin::Event::Other {
                kind: crate::indexer::tree::EVENT_KIND.into(),
                data: r#"["/project/src/main/java/com/acme"]"#.into(),
            }],
            &host.invocation(),
        );
        assert_eq!(
            crate::indexer::index_stats().java_files,
            1,
            "the mapper interface the host's feed never sent is in the index now"
        );
        assert!(
            host.logs()
                .iter()
                .any(|(level, line)| *level == openidea_plugin::LogLevel::Warn
                    && line.starts_with("indexwarm:")),
            "{:?}",
            host.logs()
        );
    }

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

    /// The bug the switch was reported for: the host activates this plugin once
    /// per session (`plugin.toml` declares no `on-startup-finished`, so the
    /// runtime is built on the first code call), and that moment is usually
    /// before a project is mounted. Binding the switch to `activate` therefore
    /// meant "one chance, probably with no project, never again" — the project
    /// appearing afterwards started nothing and, since off is silent, left no
    /// trace in the host log at all.
    ///
    /// This test walks that order: activation with no project, then the project
    /// appears (a file of it is opened, the event the bootstrap subscribes to),
    /// then a second chance that must **not** dial again.
    #[test]
    fn auto_capture_starts_when_the_project_shows_up_after_activation() {
        let host =
            MockHost::install().with_capabilities(&["project.read", "events", "net:127.0.0.1"]);
        host.set_project_root(None);
        host.set_setting("log.autoCaptureOnStart", "true");
        let context = openidea_plugin::Context::default();
        let mut plugin = Main;
        // `test_guard()` resets the capture session and the hook's per-project
        // state: both are process-wide, like the panel stores it guards.
        let _guard = crate::capture::bridge::test_guard();

        // 1. Activation, no project: the reason is written, nothing dials.
        openidea_plugin::Plugin::activate(&mut plugin, &context).unwrap();
        assert!(
            channel_text(&host).contains(commands::common::KEY_NO_PROJECT),
            "{}",
            channel_text(&host)
        );
        assert!(
            crate::capture::bridge::waiting().is_none(),
            "no project, so there is nothing to dial for"
        );

        // 2. The project appears. Opening one of its files is the workbench
        // event the hook asked for (`file-opened`); no second activation
        // happens on the real machine, which is the whole point.
        host.set_project_root(Some("/project"));
        openidea_plugin::Plugin::handle_events(
            &mut plugin,
            &[openidea_plugin::Event::FileOpened(
                "/project/src/App.java".into(),
            )],
            &host.invocation(),
        );
        let waiting = crate::capture::bridge::waiting().expect(
            "the project appearing must run the capture chain (a refused dial waits, it does not fail)",
        );
        assert_eq!(waiting.port, crate::capture::bridge::DEFAULT_PORT);
        assert_eq!(waiting.attempts, 1, "one dial, not a retry loop");
        let started_text = channel_text(&host);
        assert!(started_text.contains("-- capture-start"), "{started_text}");
        assert!(
            host.logs().iter().any(|(level, message)| {
                *level == openidea_plugin::LogLevel::Warn
                    && message.contains("-- capture-start (auto): starting for /project")
            }),
            "the auto start is findable in the host log: {:?}",
            host.logs()
        );

        // 3. A second chance is a no-op: no second dial, no rewritten Output.
        let before = waiting.attempts;
        openidea_plugin::Plugin::handle_events(
            &mut plugin,
            &[openidea_plugin::Event::FileOpened(
                "/project/src/Other.java".into(),
            )],
            &host.invocation(),
        );
        plugin
            .run_command(commands::capture_status::ID, &host.invocation(), None)
            .unwrap();
        assert_eq!(
            crate::capture::bridge::waiting().map(|waiting| waiting.attempts),
            Some(before),
            "a command must not dial the agent again for the same project"
        );
    }

    /// The switch keeps its promise per project, and a stop click is final for
    /// the project it stopped: the bootstrap must not fight the Stop button on
    /// the next event or command.
    #[test]
    fn a_stop_click_keeps_the_bootstrap_from_dialling_again() {
        let host =
            MockHost::install().with_capabilities(&["project.read", "events", "net:127.0.0.1"]);
        host.set_setting("log.autoCaptureOnStart", "true");
        let mut plugin = Main;
        let _guard = crate::capture::bridge::test_guard();

        openidea_plugin::Plugin::handle_events(
            &mut plugin,
            &[openidea_plugin::Event::FileOpened(
                "/project/pom.xml".into(),
            )],
            &host.invocation(),
        );
        assert!(
            crate::capture::bridge::waiting().is_some(),
            "the switch is on and a project is open: capture starts"
        );

        plugin
            .run_command(commands::capture_stop::ID, &host.invocation(), None)
            .unwrap();
        assert!(
            crate::capture::bridge::waiting().is_none(),
            "the stop click cleared the wait"
        );

        openidea_plugin::Plugin::handle_events(
            &mut plugin,
            &[openidea_plugin::Event::FileOpened(
                "/project/src/App.java".into(),
            )],
            &host.invocation(),
        );
        assert!(
            crate::capture::bridge::waiting().is_none(),
            "the project the user stopped is settled: no silent restart"
        );
    }

    /// Two windows open means two project roots, and the bootstrap is asked on
    /// every event: a single settled slot let them overwrite each other, so
    /// capture re-dialled forever (real machine: three `capture-start (auto)`
    /// lines minutes apart, with the user clicking Stop in between).
    #[test]
    fn two_open_projects_do_not_ping_pong_the_bootstrap() {
        let host =
            MockHost::install().with_capabilities(&["project.read", "events", "net:127.0.0.1"]);
        host.set_setting("log.autoCaptureOnStart", "true");
        let mut plugin = Main;
        let _guard = crate::capture::bridge::test_guard();
        crate::commands::capture_start::reset_auto_start_state();

        let open = |plugin: &mut Main, path: &str| {
            openidea_plugin::Plugin::handle_events(
                plugin,
                &[openidea_plugin::Event::FileOpened(path.into())],
                &host.invocation(),
            );
        };
        let starts = || {
            host.logs()
                .iter()
                .filter(|(_, line)| line.contains("capture-start (auto)"))
                .count()
        };

        host.set_project_root(Some("/first"));
        open(&mut plugin, "/first/pom.xml");
        assert_eq!(starts(), 1, "the first project starts once");
        host.set_project_root(Some("/second"));
        open(&mut plugin, "/second/pom.xml");
        assert_eq!(starts(), 2, "the second project gets its own attempt");
        host.set_project_root(Some("/first"));
        open(&mut plugin, "/first/pom.xml");
        assert_eq!(
            starts(),
            2,
            "the first project is settled: a second visit must not dial again"
        );
    }

    /// Stop is a decision about the session, not about one window: with two
    /// projects open, settling only the one that clicked lost to the other
    /// project's next event, so the button (and its shortcut) read as dead.
    #[test]
    fn a_stop_click_holds_even_when_another_project_opens_a_file() {
        let host =
            MockHost::install().with_capabilities(&["project.read", "events", "net:127.0.0.1"]);
        host.set_setting("log.autoCaptureOnStart", "true");
        let mut plugin = Main;
        let _guard = crate::capture::bridge::test_guard();
        crate::commands::capture_start::reset_auto_start_state();

        host.set_project_root(Some("/first"));
        openidea_plugin::Plugin::handle_events(
            &mut plugin,
            &[openidea_plugin::Event::FileOpened("/first/pom.xml".into())],
            &host.invocation(),
        );
        plugin
            .run_command(commands::capture_stop::ID, &host.invocation(), None)
            .unwrap();
        let starts = |host: &MockHost| {
            host.logs()
                .iter()
                .filter(|(_, line)| line.contains("capture-start (auto): starting for"))
                .count()
        };
        assert_eq!(starts(&host), 1);

        host.set_project_root(Some("/second"));
        openidea_plugin::Plugin::handle_events(
            &mut plugin,
            &[openidea_plugin::Event::FileOpened("/second/pom.xml".into())],
            &host.invocation(),
        );
        assert_eq!(
            starts(&host),
            1,
            "after Stop, another project must not start capture either"
        );

        // Asking for capture again withdraws the stop for the next project.
        plugin
            .run_command(
                commands::capture_start::ID,
                &host.invocation(),
                Some("17890"),
            )
            .unwrap();
        host.set_project_root(Some("/third"));
        openidea_plugin::Plugin::handle_events(
            &mut plugin,
            &[openidea_plugin::Event::FileOpened("/third/pom.xml".into())],
            &host.invocation(),
        );
        assert_eq!(
            starts(&host),
            2,
            "an explicit start puts the hook back to work"
        );
    }

    /// The plugin's Output channel text, or empty when nothing was written.
    fn channel_text(host: &MockHost) -> String {
        host.output()
            .get(commands::CHANNEL)
            .cloned()
            .unwrap_or_default()
    }

    /// API 1.21: a `run-output` event reaching `handle_events` lands in the
    /// panel buffer, so the panel's own parser (not a second one) turns it into
    /// a row that the panel shows. This is the wiring guard: take the
    /// `run_output::on_event` call out of `handle_events` and this goes red
    /// while the module's own tests stay green.
    #[test]
    fn a_run_output_event_reaches_the_panel_through_handle_events() {
        // The lock first, then the host, then the bridge reset. `test_guard()`
        // bundles the lock with a bridge reset, and that reset cancels a pending
        // retry beat — a host call. With no host installed yet it panicked
        // whenever an earlier test left a beat armed, which made the full
        // suite flake.
        let _lock = crate::views::test_state_lock();
        let host = MockHost::install().with_capabilities(&["project.read", "events", "run.output"]);
        crate::capture::bridge::reset_capture_for_tests();
        crate::capture::run_output::reset_for_tests();
        crate::views::log_panel::clear();
        let mut plugin = Main;
        let event = openidea_plugin::Event::Other {
            kind: "run-output".to_owned(),
            data: serde_json::json!({
                "runId": "run-1",
                "configId": "spring-boot",
                "stream": "stdout",
                "text": "2026-12-06 10:00:01.001 DEBUG 1 --- [main] c.e.Mapper.findById : ==>  Preparing: SELECT id FROM users WHERE id = ?\n2026-12-06 10:00:01.002 DEBUG 1 --- [main] c.e.Mapper.findById : ==> Parameters: 42(Long)\n",
            })
            .to_string(),
        };
        Plugin::handle_events(&mut plugin, &[event], &host.invocation());
        let analysis = crate::views::log_panel::snapshot();
        assert_eq!(
            analysis.entries.len(),
            1,
            "one statement, produced by the shared parser"
        );
        assert_eq!(
            analysis.entries[0].sql,
            "SELECT id FROM users WHERE id = 42"
        );
        assert!(
            crate::capture::run_output::subscribed(),
            "the batch subscribed to run-output"
        );
        crate::views::log_panel::clear();
        crate::capture::run_output::reset_for_tests();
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
