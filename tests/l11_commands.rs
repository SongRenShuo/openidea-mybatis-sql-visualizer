//! End-to-end checks for the command shells against the mock IDE.
//!
//! `src/lib.rs` keeps `mod commands;` private (the controller owns dispatch), so
//! an integration test cannot `use` the crate's command modules. The `#[path]`
//! declarations compile the same sources into this test binary; the shells
//! exercised here depend only on `crate::core` and `crate::commands`.
//!
//! Test names carry `commands` so the lane gate `cargo test commands` runs them.

// The same sources are compiled a second time here; items the real crate root
// reaches through `lib.rs` look unused from this crate's point of view.
#![allow(dead_code, unused_imports, unused_variables)]

// Only the shells this file exercises. `src/commands/mod.rs` additionally
// declares the capture/workbench shells (lane L12), which reach into
// `crate::capture` and `crate::views`; including the whole tree here would drag
// the view layer and a `Main` plugin instance into this binary.
//
// The `#[path]` modules are declared at the top level (base directory `tests/`)
// and re-exported under `commands`, which is what the shells import as
// `crate::commands::…`. Keeping the attributes out of an inline module matters:
// there the base directory would be the nonexistent `tests/commands/`, which
// Linux refuses to normalise.
#[path = "../src/commands/check_sql.rs"]
pub mod check_sql;
// `generate-crud` also takes a Java entity class, so this binary needs the
// entity reader (`analyze::entity`) and the class lookup that finds an entity's
// parent class. Both reach only `core` and `commands::common`, which are already
// here; neither touches the view layer.
#[path = "../src/commands/class_lookup.rs"]
pub mod class_lookup;
#[path = "../src/commands/common.rs"]
pub mod common;
#[path = "../src/commands/generate_crud.rs"]
pub mod generate_crud;
#[path = "../src/commands/perf_advice.rs"]
pub mod perf_advice;
#[path = "../src/commands/render_log.rs"]
pub mod render_log;
#[path = "../src/commands/render_xml.rs"]
pub mod render_xml;
#[path = "../src/commands/rollback_plan.rs"]
pub mod rollback_plan;

mod commands {
    #![allow(dead_code, unused_imports)]

    pub use super::{
        check_sql, class_lookup, common, generate_crud, perf_advice, render_log, render_xml,
        rollback_plan,
    };

    pub const CHANNEL: &str = common::CHANNEL;
}
#[path = "../src/core/mod.rs"]
mod core;
// The entity reader `generate-crud` uses: `analyze::entity` reads
// `@TableName`/`@TableId`/`@TableField`/`@TableLogic`/`@Version` and the
// inheritance chain, and `analyze` as a whole reaches only `core`.
#[path = "../src/analyze/mod.rs"]
mod analyze;
// The log parser options come from `settings::log_parse_options`, which
// `render_log` now shares with the panel and the bridge; the settings module
// only reaches `host::setting_*`, so it compiles into this binary without
// dragging the view layer in.
#[path = "../src/settings.rs"]
mod settings;
// `common` translates failure headlines now, and this binary compiles those
// sources through `#[path]`: it needs the message table as well.
#[path = "../src/i18n.rs"]
mod i18n;
// `generate-crud` now posts to a declared dialog as well as writing Output.
// Compile that view's source here and expose it under `crate::views` so the
// command shell resolves its `crate::views::crud` import; no other view is
// needed by this harness.
#[path = "../src/views/crud.rs"]
pub mod views_crud;
mod views {
    pub use crate::views_crud as crud;
}
// `render-log` prints the shared "your prefix did not match" sentence, which
// lives at the crate root (`src/notice.rs`) because the panel shows it too. It
// reaches only `core`, `i18n` and `settings`, all of which are in this binary.
#[path = "../src/notice.rs"]
mod notice;
// `common::read_file` asks the heap water-mark whether a whole file may be
// taken (`mem::admit`), and this binary compiles that source through `#[path]`
// too: the module it calls has to be here or the read gate does not build.
#[path = "../src/mem.rs"]
mod mem;

use openidea_plugin::mock::MockHost;

fn compact(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

#[test]
fn commands_render_xml_end_to_end() {
    let host = MockHost::install();
    host.add_file(
        "/project/UserMapper.xml",
        r#"<mapper namespace="com.example.UserMapper">
            <select id="findById">SELECT id, name FROM users WHERE id = #{id}</select>
        </mapper>"#,
    );
    commands::render_xml::run_with_arg(
        &host.invocation(),
        Some("/project/UserMapper.xml#com.example.UserMapper.findById"),
    )
    .unwrap();
    let text = &host.output()[commands::CHANNEL];
    assert!(text.contains("-- com.example.UserMapper.findById (exact)"));
    assert!(compact(text).contains("SELECT id, name FROM users WHERE id = ?"));
}

#[test]
fn commands_render_xml_reports_a_missing_file() {
    let host = MockHost::install();
    let err = commands::render_xml::run_with_arg(&host.invocation(), Some("/project/none.xml"))
        .unwrap_err();
    assert!(
        err.to_string()
            .contains(commands::common::KEY_FILE_UNREADABLE)
    );
}

#[test]
fn commands_check_sql_end_to_end() {
    let host = MockHost::install();
    host.add_file("/project/check.sql", "DROP TABLE user");
    commands::check_sql::run(&host.invocation(), Some("@/project/check.sql")).unwrap();
    let text = &host.output()[commands::CHANNEL];
    assert!(text.contains("source: /project/check.sql"));
    assert!(text.contains("class: DDL"));
    assert!(text.contains("destructive: YES (DROP)"));
}

#[test]
fn commands_perf_advice_end_to_end() {
    let host = MockHost::install();
    commands::perf_advice::run(
        &host.invocation(),
        Some("SELECT id FROM user ORDER BY RAND()"),
    )
    .unwrap();
    let text = &host.output()[commands::CHANNEL];
    assert!(text.contains("score: "));
    assert!(text.contains("order_by_rand perf.order_by_rand"));
}

#[test]
fn commands_generate_crud_end_to_end() {
    let host = MockHost::install();
    commands::generate_crud::run(
        &host.invocation(),
        Some(r#"{"table":"user","columns":["id","name"],"pk":["id"],"dialect":"mysql"}"#),
    )
    .unwrap();
    let text = &host.output()[commands::CHANNEL];
    assert!(text.contains("-- select_by_id"));
    assert!(text.contains("SELECT `id`, `name` FROM `user` WHERE `id` = ?"));
}

#[test]
fn commands_rollback_plan_refuses_without_a_primary_key() {
    let host = MockHost::install();
    commands::rollback_plan::run(
        &host.invocation(),
        Some(r#"{"sql":"DELETE FROM log WHERE message = 'x'","table":"log","columns":["message"],"dialect":"mysql"}"#),
    )
    .unwrap();
    let text = &host.output()[commands::CHANNEL];
    assert!(text.contains("-- refused: gen.error.no_primary_key"));
    assert!(!text.contains("INSERT INTO"));
}

#[test]
fn commands_render_log_end_to_end() {
    let host = MockHost::install();
    host.add_file(
        "/project/app.log",
        "==>  Preparing: SELECT id FROM user WHERE id = ?\n==> Parameters: 7(Long)\n",
    );
    commands::render_log::run(&host.invocation(), Some("/project/app.log")).unwrap();
    let text = &host.output()[commands::CHANNEL];
    assert!(text.contains("category=mybatis/select"));
    assert!(text.contains("SELECT id FROM user WHERE id = 7"));
}
