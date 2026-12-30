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
pub mod editor_notice;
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
// 三条一次性引导（R-C / G1）：`file-opened`、首次捕获、方言未配。
pub mod onboarding;
pub mod providers;
pub mod settings;
pub mod sidecar;
// The retry guard the two `host::subscribe` callers share (`run-output` and
// `project-tree-expanded`): how long a refusal buys, and when the same refusal
// stops being news. Reachable from `capture` and `indexer` alike, so neither
// owns the other's pacing.
pub mod subscription;
pub mod views;
pub mod window_focus;

use openidea_plugin::{Error, Invocation, Plugin, register_plugin};

/// Plugin state. Every command is stateless for now, so nothing is stored yet;
/// state that must survive idle collection will go through `host::storage`.
#[derive(Default)]
pub struct Main;

impl Plugin for Main {
    /// Writes the debug-timing boot line when `debug.timing` is on (S1 of the
    /// cold-start gutter plan).
    ///
    /// Also where `log.autoCaptureOnStart` gets its one-shot probe: the SQL Log
    /// row says "start listening when the project runs", and [`bootstrap`] asks
    /// the agent's port whether the application is *already* up (the reference's
    /// `hasMainConsole` branch). Nothing listening is the ordinary case — the
    /// project's run is what starts capture ([`Self::handle_events`]) — so this
    /// call neither dials, nor paints a waiting frame, nor writes the Output tab.
    ///
    /// [`bootstrap`]: commands::capture_start::bootstrap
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
        // 一次性引导（R-C / G1）：`file-opened` 不需要能力，订阅失败只失去引导。
        crate::onboarding::ensure_subscription_at_activate();
        // `on-event:window-focused` (API 1.26, 0.1.64 SDK): one WARN on refusal,
        // never breaks activation; each focused window refreshes its own status item.
        crate::window_focus::ensure_subscription_at_activate();
        // No probe here (lane capture-probe-budget): one `host::fetch` costs
        // 300–400 ms and this call is killed at 500 ms, so the port walk lives in
        // `capture_start::probe_if_due`, which runs from a command (5 s). The
        // console subscription above still comes first for the reason it always
        // did: a passive start that cannot fire has to be able to name
        // `run.output` as the missing piece.
        // `run-exited` (API 1.21): the end of a run is what puts an automatic
        // capture back to 「捕捉」 (lane capture-auto-on-run, the reference's
        // `onConsoleRemoved`). The kind needs no capability, so this is a
        // subscription a denial cannot take away; a refusal is one WARN and only
        // costs the automatic stop.
        if let Err(error) = openidea_plugin::host::subscribe(openidea_plugin::EventKind::RunExited)
        {
            openidea_plugin::host::log(
                openidea_plugin::LogLevel::Warn,
                &format!("capture: subscribing to run-exited failed: {error}"),
            );
        }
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
        // `capture-stop` is the user's "not now", and it has to be recorded before
        // the command touches the session: a stop that finds nothing open still
        // counts as the decision (lane capture-rearm), and since lane
        // capture-auto-on-run it also writes the persistent marker that keeps the
        // next IDE start quiet.
        if id == commands::capture_stop::ID {
            // Keyed by the window's project (lane multiwindow-isolation): the
            // click is this project's decision, not the process's.
            commands::capture_start::note_user_stop_in(&capture::bridge::WaitKey::of_ctx(ctx));
        } else if id != commands::capture_start::ID {
            // `log.autoCaptureOnStart` (lane capture-probe-budget): the one-shot
            // "is the application already running?" probe rides a command,
            // because activation and event batches are killed at 500 ms and a
            // single `host::fetch` costs 300–400 ms. A command runs under 5 s.
            // The two capture commands are the user's own answer, so they skip
            // it; everything else pays a settings read and a timestamp when the
            // probe is not due.
            commands::capture_start::probe_if_due(ctx);
        }
        // API 1.26 设置节点迁移的一次性通知：挂在命令入口而不是 `activate`
        // （激活只有 500 ms 预算，storage::keys 在 Windows 上要 300–400 ms），
        // 也不是每条命令都付一次——`SEEN` 是进程内快照，一个进程只读一次存储，
        // 弹过即记账；宿主拒绝时不记账，下次命令再试。到
        // `SETTINGS_MOVED_NOTICE_UNTIL` 发版后随 `note_settings_moved` 一起删。
        crate::onboarding::note_settings_moved();
        match id {
            commands::render_xml::ID => commands::render_xml::run_with_arg(ctx, arg),
            commands::check_sql::ID => commands::check_sql::run(ctx, arg),
            commands::explain::ID => commands::explain::run(ctx, arg),
            commands::perf_advice::ID => commands::perf_advice::run(ctx, arg),
            commands::generate_crud::ID => commands::generate_crud::run(ctx, arg),
            commands::generate_crud_files::ID => commands::generate_crud_files::run(ctx, arg),
            commands::describe_table::ID => commands::describe_table::run(ctx, arg),
            commands::open_query_console::ID => commands::open_query_console::run(ctx, arg),
            // Lane R-B (D-31): table-node EXPLAIN / COUNT prefill commands.
            commands::console_table::ID_EXPLAIN => commands::console_table::run_explain(ctx, arg),
            commands::console_table::ID_COUNT => commands::console_table::run_count(ctx, arg),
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
            commands::open_settings::ID => commands::open_settings::run(ctx, arg),
            // API 1.26: a window command may ask the host to confirm the `java`
            // executable on PATH for a `process:java` grant made before it was
            // installed. Never called from activation or a notification button.
            commands::engine_approve_program::ID => commands::engine_approve_program::run(ctx, arg),
            commands::console_sql::ID => commands::console_sql::run(ctx, arg),
            // Lane L-D (D-12 / D-21 / D-23b): MCP audit listing, capture pause /
            // resume, and "open the previewed SQL in the Query Console".
            commands::mcp_audit::ID => commands::mcp_audit::run(ctx, arg),
            commands::capture_pause::ID_PAUSE => commands::capture_pause::run_pause(ctx, arg),
            commands::capture_pause::ID_RESUME => commands::capture_pause::run_resume(ctx, arg),
            commands::open_preview_in_console::ID => {
                commands::open_preview_in_console::run(ctx, arg)
            }
            // Lane R-D (B-49): settings export / import.
            commands::settings_io::ID_EXPORT => commands::settings_io::run_export(ctx, arg),
            commands::settings_io::ID_IMPORT => commands::settings_io::run_import(ctx, arg),
            // Lane R-C (G1): 反馈入口（把诊断预填进 GitHub issue）。
            commands::feedback::ID => commands::feedback::run(ctx, arg),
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
    /// Every batch is also where `log.autoCaptureOnStart` gets its trigger (lane
    /// capture-auto-on-run): **a run starting is what starts capture**, not the
    /// plugin activating. The reference's `onProjectProcessStarted` has no direct
    /// equivalent here, but `run.output` delivers the run's first console chunk,
    /// which is the same fact one frame later — and `run-exited` is what puts an
    /// automatic capture back to 「捕捉」 when the run ends.
    ///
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
        // The project this batch serves, resolved once: a batch can carry
        // several console chunks, and the run trigger needs the root for each.
        let root = ctx.project().and_then(|project| project.root().ok());
        // The same project as a store key (lane multiwindow-isolation): the
        // console's rows are filed under the project the batch serves, not under
        // whichever window the host happened to pick for the next push.
        let key = crate::capture::bridge::WaitKey::of_ctx(ctx);
        for event in events {
            // API 1.26: the background engine download's completion timer and
            // detached task cancellation are handled on the same event batch as
            // capture's timers, so the pending response is polled/cancelled
            // promptly without blocking any command or view.
            crate::sidecar::lifecycle::on_event(event);
            match event {
                openidea_plugin::Event::WebSocketReady(_) => {
                    let _ = crate::capture::bridge::on_websocket_ready(ctx);
                }
                // API 1.21: our own `host::schedule` beats. The ladder owns the
                // dial and the re-arm (lane L1); the console's deferred refresh
                // owns the beat that flushes a merged batch (see
                // `run_output::on_timer`); the follow beat re-reads an opened
                // capture log (W2-14, `follow::on_timer`). Each answers whether
                // the id was its own, so an unhandled id still reaches the
                // ladder.
                openidea_plugin::Event::Timer(id) => {
                    if !crate::capture::follow::on_timer(ctx, id)
                        && !crate::capture::run_output::on_timer(id)
                    {
                        let _ = crate::capture::retry::on_timer(ctx, id);
                    }
                }
                // Lane waiting-per-project: a closed project's wait entry goes
                // with it. The event carries the root, so the table does not have
                // to keep an entry for a project the host has forgotten.
                openidea_plugin::Event::ProjectClosed(root) => {
                    crate::capture::bridge::on_project_closed(root);
                }
                _ => {}
            }
            // Trigger **before** the feed, on purpose: the chunk that starts
            // capture is the same chunk that carries the run's first statements,
            // and the console gate in `on_event` (lane capture-auto-on-run, T7)
            // reads the state this call just set — so the first chunk is captured
            // instead of being dropped by the switch it turned on. Swap the two
            // and the first console chunk of every run is lost.
            if let Some(root) = root.as_deref() {
                run_trigger(event, root);
            }
            crate::window_focus::on_event(event, ctx);
            crate::onboarding::on_event(event);
            crate::capture::run_output::on_event(event, &key);
        }
        let folders = crate::indexer::tree::collect(events);
        if !folders.is_empty() {
            crate::indexer::tree::warm(ctx, &folders);
        }
    }
}

/// Routes the two Run console events that steer the automatic capture.
///
/// Split out of [`Main::handle_events`] so the routing is readable on its own: the
/// loop above is a match over every event kind the plugin cares about, and these
/// two carry a `runId` that has to be parsed before `capture_start` can decide
/// anything.
fn run_trigger(event: &openidea_plugin::Event, root: &str) {
    let openidea_plugin::Event::Other { kind, data } = event else {
        return;
    };
    if kind == crate::capture::run_output::EVENT_KIND {
        let Some(parsed) = crate::capture::run_output::RunOutputEvent::parse(data) else {
            return;
        };
        crate::commands::capture_start::on_run_output(root, &parsed.run_id);
    } else if kind == crate::commands::capture_start::RUN_EXITED_KIND {
        // `{id, config, status, killed}`: `id` is `run-<n>`, the same shape
        // `run-output`'s `runId` has.
        let Ok(body) = serde_json::from_str::<serde_json::Value>(data) else {
            return;
        };
        if let Some(id) = body.get("id").and_then(serde_json::Value::as_str) {
            crate::commands::capture_start::on_run_exited(root, id);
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

    // -----------------------------------------------------------------
    // `log.autoCaptureOnStart` (lane capture-auto-on-run)
    // -----------------------------------------------------------------
    //
    // The row means "authorised", not "already listening": the reference's rule
    // is 开启设置 ≠ 监听已开启 (`SqlLogManager.kt:516-531`), and this lane moved
    // the trigger from activation to the run itself. The cases below are the
    // plan's M1-M12 matrix, driven through the plugin's real entry points
    // (`activate`, `handle_events`) rather than through the module.

    /// A host where the automatic start can reach the probe: the loopback grant
    /// is what separates "nothing listening" from "denied".
    fn auto_host() -> MockHost {
        MockHost::install().with_capabilities(&[
            "project.read",
            "events",
            "net:127.0.0.1",
            "run.output",
            "storage",
        ])
    }

    /// Runs one command, which is where the automatic probe now lives (lane
    /// capture-probe-budget): activation and event batches are killed at 500 ms
    /// and one `host::fetch` costs 300–400 ms, so the port walk rides a command
    /// (5 s). `build-info` is the cheapest command that is not one of the two
    /// capture ones.
    fn probe_via_command(plugin: &mut Main, host: &MockHost) {
        openidea_plugin::Plugin::run_command(
            plugin,
            commands::build_info::ID,
            &host.invocation(),
            None,
        )
        .unwrap();
    }

    /// Something answers the agent port, so the one-shot probe sees a running
    /// application.
    fn port_answers(host: &MockHost) {
        host.on_fetch(|_| {
            Ok(openidea_plugin::HttpResponse {
                status: 200,
                headers: Vec::new(),
                body: Vec::new(),
            })
        });
    }

    /// A `run-output` chunk, the shape the host posts (`runId`, `configId`,
    /// `stream`, `text`).
    fn run_output_event(run_id: &str, text: &str) -> openidea_plugin::Event {
        openidea_plugin::Event::Other {
            kind: "run-output".to_owned(),
            data: serde_json::json!({
                "runId": run_id,
                "configId": "spring-boot",
                "stream": "stdout",
                "text": text,
            })
            .to_string(),
        }
    }

    /// A `run-exited` event: `{id, config, status, killed}`.
    fn run_exited_event(id: &str) -> openidea_plugin::Event {
        openidea_plugin::Event::Other {
            kind: "run-exited".to_owned(),
            data: serde_json::json!({
                "id": id,
                "config": "spring-boot",
                "status": 0,
                "killed": false,
            })
            .to_string(),
        }
    }

    /// The MyBatis console lines the panel parser turns into one statement.
    const CONSOLE_LINES: &str = "2026-12-06 10:00:01.001 DEBUG 1 --- [main] c.e.Mapper.findById : ==>  Preparing: SELECT id FROM users WHERE id = ?\n2026-12-06 10:00:01.002 DEBUG 1 --- [main] c.e.Mapper.findById : ==> Parameters: 42(Long)\n";

    /// M1 + M3: the switch off is silent, and the switch on with nothing
    /// listening is **also** silent. That second half is the whole lane: the
    /// panel used to be in a capturing state before the project had ever run.
    #[test]
    fn a_command_never_dials_a_switch_that_only_authorises_capture() {
        let host = auto_host();
        let context = openidea_plugin::Context::default();
        let mut plugin = Main;
        let _guard = crate::capture::bridge::test_guard();

        // M1: off (the declared default). Nothing at all — on activation, which
        // no longer probes, and on a command, which does but is gated by the
        // switch.
        openidea_plugin::Plugin::activate(&mut plugin, &context).unwrap();
        probe_via_command(&mut plugin, &host);
        assert!(
            crate::capture::bridge::waiting().is_none(),
            "the switch is off: nothing may dial"
        );
        assert!(
            !channel_text(&host).contains("capture-start"),
            "off writes no capture line: {:?}",
            channel_text(&host)
        );

        // M3: on, a project, and no application running.
        host.set_setting("log.autoCaptureOnStart", "true");
        probe_via_command(&mut plugin, &host);
        assert!(
            crate::capture::bridge::waiting().is_none(),
            "no application is running, so there is nothing to wait for"
        );
        assert!(
            !channel_text(&host).contains("capture-start"),
            "passive mode writes no capture line: {:?}",
            channel_text(&host)
        );
        assert!(
            !crate::capture::bridge::Stats::current().connected,
            "no socket was dialled"
        );
        // The one line that exists is for the host log, and it says what happened.
        let passive = host
            .logs()
            .into_iter()
            .filter(|(_, line)| line.contains("capture-start (auto): passive"))
            .count();
        assert_eq!(passive, 1, "one passive line, no error: {:?}", host.logs());
    }

    /// M2: on, and no project at all. The Output tab stays empty - the old
    /// `no project` line fired on every IDE start, before any window had a
    /// project, and read as an error the user could not act on.
    #[test]
    fn an_activation_with_no_project_says_nothing() {
        let host = auto_host();
        host.set_project_root(None);
        host.set_setting("log.autoCaptureOnStart", "true");
        let _guard = crate::capture::bridge::test_guard();
        let mut plugin = Main;

        openidea_plugin::Plugin::activate(&mut plugin, &openidea_plugin::Context::default())
            .unwrap();
        assert!(
            channel_text(&host).is_empty(),
            "no project is not a failure, so no Output: {:?}",
            channel_text(&host)
        );
        assert!(crate::capture::bridge::waiting().is_none());
    }

    /// M4: on, a project, and the application **already running** (the reference's
    /// `hasMainConsole` branch). The probe finds it and the click's own chain
    /// runs. The probe rides a command now (lane capture-probe-budget), not
    /// activation — see [`probe_via_command`].
    #[test]
    fn a_command_connects_when_the_application_is_already_running() {
        let host = auto_host();
        host.set_setting("log.autoCaptureOnStart", "true");
        port_answers(&host);
        let _guard = crate::capture::bridge::test_guard();
        let mut plugin = Main;

        probe_via_command(&mut plugin, &host);
        assert!(
            crate::capture::bridge::waiting().is_some(),
            "something answered, so the chain dialled (the mock refuses ws://, which is the wait)"
        );
        assert!(
            host.logs().iter().any(|(_, line)| line
                .contains("capture.start (auto): probe found the application at t+")),
            "the auto clock names the chain that dialled: {:?}",
            host.logs()
        );
    }

    /// Activation no longer probes (lane capture-probe-budget): the probe moved
    /// to a command, because activation is killed at 500 ms and one
    /// `host::fetch` costs 300–400 ms. So activation must be **inert** here, and
    /// a command with no project has nothing to walk a port for either.
    #[test]
    fn activation_is_inert_and_a_projectless_command_probes_nothing() {
        let host = auto_host();
        host.set_project_root(None);
        host.set_setting("log.autoCaptureOnStart", "true");
        port_answers(&host);
        let _guard = crate::capture::bridge::test_guard();
        let mut plugin = Main;

        openidea_plugin::Plugin::activate(&mut plugin, &openidea_plugin::Context::default())
            .unwrap();
        assert!(
            host.requests().is_empty(),
            "activation must not probe: one fetch is 300–400 ms of a 500 ms call: {:?}",
            host.requests()
        );

        probe_via_command(&mut plugin, &host);
        assert!(
            host.requests().is_empty(),
            "there is no project to probe for: {:?}",
            host.requests()
        );
        assert!(
            crate::capture::bridge::waiting().is_none(),
            "and nothing is waiting on a port"
        );
    }

    /// M5 + M6: the first console chunk of a run starts capture, and the rest of
    /// that run's chunks do not start it again.
    ///
    /// This is the trigger that replaced the activation, so it is the case the
    /// lane turns on: before, the project appearing was enough; now the project
    /// **running** is.
    #[test]
    fn the_first_console_chunk_of_a_run_starts_capture_once() {
        let _lock = crate::views::test_state_lock();
        let host = auto_host();
        host.set_setting("log.autoCaptureOnStart", "true");
        crate::capture::bridge::reset_capture_for_tests();
        crate::capture::run_output::reset_for_tests();
        crate::views::log_panel::clear();
        let mut plugin = Main;

        // Nothing has happened yet: the switch alone starts nothing.
        assert!(crate::capture::bridge::waiting().is_none());

        openidea_plugin::Plugin::handle_events(
            &mut plugin,
            &[run_output_event("run-1", CONSOLE_LINES)],
            &host.invocation(),
        );
        let waiting = crate::capture::bridge::waiting().expect("the run started capture");
        assert_eq!(waiting.attempts, 1, "one dial, not a retry loop");

        // M6: the same run's next chunk is not a new start.
        openidea_plugin::Plugin::handle_events(
            &mut plugin,
            &[run_output_event("run-1", CONSOLE_LINES)],
            &host.invocation(),
        );
        assert_eq!(
            crate::capture::bridge::waiting().map(|waiting| waiting.attempts),
            Some(1),
            "the same run must not start capture twice"
        );
        // And the console text did arrive, because capture is on.
        assert_eq!(
            crate::views::log_panel::snapshot().entries.len(),
            2,
            "two statements from the two chunks"
        );
        crate::views::log_panel::clear();
        crate::capture::run_output::reset_for_tests();
    }

    /// M7 + M8: a stop survives a "restart" (the in-memory state is wiped, the
    /// persistent marker is not), and the next run is the user's confirmation -
    /// it clears the marker and starts capture.
    ///
    /// The reference's `onProjectProcessStarted`: 项目启动 = 用户对自动监听的再次
    /// 确认（设置优先）.
    #[test]
    fn a_stop_outlives_a_restart_and_the_next_run_clears_it() {
        let host = auto_host();
        host.set_setting("log.autoCaptureOnStart", "true");
        let _guard = crate::capture::bridge::test_guard();
        let mut plugin = Main;

        // The user stops capture: the marker is written.
        crate::commands::capture_start::note_user_stop();
        assert_eq!(
            host.storage()
                .get(crate::commands::capture_start::SUPPRESSED_KEY)
                .map(String::as_str),
            Some("/project"),
            "the stop has to survive the process, named by the project it was pressed in: {:?}",
            host.storage()
        );

        // A restart: every in-memory flag is gone, the storage is not.
        crate::commands::capture_start::reset_auto_start_state();
        host.set_setting("log.autoCaptureOnStart", "true");
        openidea_plugin::Plugin::activate(&mut plugin, &openidea_plugin::Context::default())
            .unwrap();
        assert!(
            crate::capture::bridge::waiting().is_none(),
            "a stopped session must not dial again after a restart"
        );

        // M8: running the project is the user saying "now".
        openidea_plugin::Plugin::handle_events(
            &mut plugin,
            &[run_output_event("run-7", CONSOLE_LINES)],
            &host.invocation(),
        );
        assert!(
            crate::capture::bridge::waiting().is_some(),
            "a run clears the stop and starts capture"
        );
        assert!(
            !host
                .storage()
                .contains_key(crate::commands::capture_start::SUPPRESSED_KEY),
            "the run withdrew the stop: {:?}",
            host.storage()
        );
    }

    /// M9: an explicit stop keeps the bootstrap quiet, and asking for capture
    /// withdraws it.
    ///
    /// Same rule as before this lane (stop is a decision about the session), now
    /// with the persistent half: `note_user_start` deletes the marker.
    #[test]
    fn a_stop_click_keeps_the_probe_from_dialling_again() {
        let host = auto_host();
        host.set_setting("log.autoCaptureOnStart", "true");
        let mut plugin = Main;
        let _guard = crate::capture::bridge::test_guard();
        // Something is answering, so an unbidden bootstrap would connect at once.
        port_answers(&host);

        probe_via_command(&mut plugin, &host);
        assert!(
            crate::capture::bridge::waiting().is_some(),
            "the project is open and the application answers: capture starts"
        );

        plugin
            .run_command(commands::capture_stop::ID, &host.invocation(), None)
            .unwrap();
        assert!(
            crate::capture::bridge::waiting().is_none(),
            "the stop click cleared the wait"
        );
        assert!(
            host.storage()
                .contains_key(crate::commands::capture_start::SUPPRESSED_KEY),
            "and recorded the decision: {:?}",
            host.storage()
        );

        probe_via_command(&mut plugin, &host);
        assert!(
            crate::capture::bridge::waiting().is_none(),
            "the project the user stopped stays stopped: no silent restart"
        );

        // An explicit start withdraws the stop, marker included.
        plugin
            .run_command(
                commands::capture_start::ID,
                &host.invocation(),
                Some("17890"),
            )
            .unwrap();
        assert!(
            !host
                .storage()
                .contains_key(crate::commands::capture_start::SUPPRESSED_KEY),
            "a click withdraws the stop"
        );
    }

    /// The probe is spent **once per project root**: a second activation or event
    /// batch must not walk the port window again (plan R6: the probe costs up to
    /// 300 ms of the host's budget).
    #[test]
    fn the_probe_runs_once_per_project_root_within_its_cooldown() {
        let host = auto_host();
        host.set_setting("log.autoCaptureOnStart", "true");
        let mut plugin = Main;
        let _guard = crate::capture::bridge::test_guard();
        let _context = openidea_plugin::Context::default();

        probe_via_command(&mut plugin, &host);
        let after_first = host.requests().len();
        assert!(after_first > 0, "the first command probed the window");

        probe_via_command(&mut plugin, &host);
        assert_eq!(
            host.requests().len(),
            after_first,
            "a second command inside the cooldown probed again: {:?}",
            host.requests()
        );
    }

    /// M10: the run this hook started ends -> capture stops, with no marker (the
    /// user did not stop anything) and nothing left to retry.
    #[test]
    fn an_automatic_capture_stops_when_its_run_exits() {
        let _lock = crate::views::test_state_lock();
        let host = auto_host();
        host.set_setting("log.autoCaptureOnStart", "true");
        crate::capture::bridge::reset_capture_for_tests();
        crate::capture::run_output::reset_for_tests();
        crate::views::log_panel::clear();
        let mut plugin = Main;

        openidea_plugin::Plugin::handle_events(
            &mut plugin,
            &[run_output_event("run-3", CONSOLE_LINES)],
            &host.invocation(),
        );
        assert!(
            crate::capture::bridge::waiting().is_some(),
            "the run started it"
        );
        assert!(
            crate::commands::capture_start::desired_running(),
            "an automatic start is a standing intent too"
        );

        openidea_plugin::Plugin::handle_events(
            &mut plugin,
            &[run_exited_event("run-3")],
            &host.invocation(),
        );
        assert!(
            crate::capture::bridge::waiting().is_none(),
            "the run ended, so there is nothing left to wait for"
        );
        assert!(
            !crate::commands::capture_start::desired_running(),
            "the button goes back to 捕捉"
        );
        assert!(
            !host
                .storage()
                .contains_key(crate::commands::capture_start::SUPPRESSED_KEY),
            "ending a run is not the user stopping capture"
        );
        assert!(
            host.logs()
                .iter()
                .any(|(_, line)| line.contains("capture-start (auto/run): stopping")),
            "the automatic stop is findable in the host log: {:?}",
            host.logs()
        );
        crate::views::log_panel::clear();
        crate::capture::run_output::reset_for_tests();
    }

    /// M11: a run the **user** started capture for ends -> nothing is stopped.
    ///
    /// The reference's `userArmed` branch: the user asked for capture, and it is
    /// theirs to end.
    #[test]
    fn a_hand_started_capture_survives_the_end_of_a_run() {
        let _lock = crate::views::test_state_lock();
        let host = auto_host();
        host.set_setting("log.autoCaptureOnStart", "true");
        crate::capture::bridge::reset_capture_for_tests();
        crate::capture::run_output::reset_for_tests();
        crate::views::log_panel::clear();
        let mut plugin = Main;

        plugin
            .run_command(
                commands::capture_start::ID,
                &host.invocation(),
                Some("17890"),
            )
            .unwrap();
        assert!(crate::capture::bridge::waiting().is_some());
        let before = crate::capture::bridge::waiting().unwrap().attempts;

        // A run happens and ends; this hook did not start that capture.
        openidea_plugin::Plugin::handle_events(
            &mut plugin,
            &[run_exited_event("run-9")],
            &host.invocation(),
        );
        assert_eq!(
            crate::capture::bridge::waiting().map(|waiting| waiting.attempts),
            Some(before),
            "a hand-started capture must keep waiting for its application"
        );
        assert!(crate::commands::capture_start::desired_running());
        crate::views::log_panel::clear();
        crate::capture::run_output::reset_for_tests();
    }

    /// M11 的另一半，也是 2026-12-10 报障的「没有数据」那一半。
    ///
    /// M11 只覆盖了「这个 run 没被本钩子认领」的路径。真实时序里同一个 run 的
    /// 第一块控制台输出一定先到：`on_run_output` 于是把 root 记进
    /// `started_by_auto`——**哪怕 `connect` 只走了「增强捕获关闭」那条直接返回
    /// `Ok` 的分支、什么都没启动**。接着这个 run 结束时 `on_run_exited` 判定
    /// 「我启动的」，把用户点击立下的 `desired_running` 一起清掉：控制台闸门
    /// （`console_capture_on`）关上，面板从此不再进数据，屏幕上却没有任何一句话
    /// 说明原因；再点「捕获」也只会重开同一个循环。
    ///
    /// 参考实现的条件是 `userArmed && !autoStart`：用户要的捕获由用户来停。
    #[test]
    fn a_user_armed_capture_outlives_the_run_it_was_watching() {
        let _lock = crate::views::test_state_lock();
        let host = auto_host();
        host.set_setting("log.autoCaptureOnStart", "true");
        host.set_setting("log.enhancedCapture", "false");
        crate::capture::bridge::reset_capture_for_tests();
        crate::capture::run_output::reset_for_tests();
        crate::views::log_panel::clear();
        let mut plugin = Main;

        // The user's own click, with the enhanced switch off.
        plugin
            .run_command(commands::capture_start::ID, &host.invocation(), None)
            .unwrap();
        assert!(
            crate::commands::capture_start::desired_running(),
            "the click records the intent"
        );
        assert!(
            crate::commands::capture_start::console_capture_on(),
            "and that intent is what opens the console gate"
        );

        // The run whose console the user is watching: its first chunk marks it as
        // this hook's, then the run ends.
        openidea_plugin::Plugin::handle_events(
            &mut plugin,
            &[run_output_event("run-4", CONSOLE_LINES)],
            &host.invocation(),
        );
        openidea_plugin::Plugin::handle_events(
            &mut plugin,
            &[run_exited_event("run-4")],
            &host.invocation(),
        );

        assert!(
            crate::commands::capture_start::desired_running(),
            "the run ending erased the user's intent: the console gate is now shut \
             and the panel will show no rows at all"
        );
        assert!(
            crate::commands::capture_start::console_capture_on(),
            "the console source stopped feeding the panel after the run ended"
        );
        crate::views::log_panel::clear();
        crate::capture::run_output::reset_for_tests();
    }

    /// The frame an automatic start leaves behind, with the enhanced switch off.
    ///
    /// `connect` pushes its frames from *inside* the chain — the switch-off
    /// branch, the first-frame wait, the refused dial — i.e. **before**
    /// `start_chain` records the intent, so every one of them still carries
    /// `run_console.gated: true` ("subscribed, rows dropped"). The panel would
    /// then show the console as gated for a start that just opened it, and with
    /// `log.enhancedCapture` off that gate is the only thing deciding whether
    /// rows arrive. `start_chain`'s one push after the intent is what this pins.
    #[test]
    fn an_automatic_start_with_the_switch_off_pushes_the_open_gate() {
        let _lock = crate::views::test_state_lock();
        let host = auto_host();
        host.set_setting("log.autoCaptureOnStart", "true");
        host.set_setting("log.enhancedCapture", "false");
        crate::capture::bridge::reset_capture_for_tests();
        crate::capture::run_output::reset_for_tests();
        crate::views::log_panel::clear();
        let mut plugin = Main;

        openidea_plugin::Plugin::handle_events(
            &mut plugin,
            &[run_output_event("run-5", CONSOLE_LINES)],
            &host.invocation(),
        );

        assert!(
            crate::commands::capture_start::desired_running(),
            "the run is the confirmation: the intent has to be set"
        );
        let messages = host.view_messages();
        let last = messages.last().expect("a state push").1.clone();
        let state: serde_json::Value = serde_json::from_str(&last).expect("state is JSON");
        assert_eq!(
            state["status"]["capture_channel"], "run_console",
            "the console is the channel this start runs on: {state}"
        );
        assert_eq!(
            state["status"]["run_console"]["gated"], false,
            "the frame the panel is left holding still says the console is gated: \
             {state}"
        );
        crate::views::log_panel::clear();
        crate::capture::run_output::reset_for_tests();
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
    ///
    /// Capture is on for this case (the user asked for it): since lane
    /// capture-auto-on-run the console feeds the panel only while capture is on,
    /// which is what makes the Stop button stop the rows too. The switch being
    /// off is the gate's own case, below.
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
        crate::commands::capture_start::note_user_start();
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
