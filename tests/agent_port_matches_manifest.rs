//! The host injects the capture agent with the arguments written in
//! `[[contributes.javaAgents]] args`, and those bind the agent to a **fixed**
//! port (`port=<n>`). The plugin's scan falls back to
//! `capture::bridge::DEFAULT_PORT` after the user's `capture.port` window, so the
//! two must be the same number.
//!
//! They drifted on 2026-12-07: the manifest said `port=17890`, the user's
//! `capture.port` was 17891, the agent listened on 17890 and the panel said
//! "nothing is listening in 17891-17900" — forever, with no hint at the cause.
//! This guard is what keeps the next edit of either side from re-opening it.

use openidea_plugin_mybatis_plus_sql_visualizer::capture::bridge::DEFAULT_PORT;

const MANIFEST: &str = include_str!("../plugin.toml");

/// The `[[contributes.javaAgents]]` table itself — the manifest also mentions
/// that header inside comments, so match the line, not the substring.
fn agent_block() -> String {
    let lines: Vec<&str> = MANIFEST.lines().collect();
    let start = lines
        .iter()
        .position(|line| line.trim() == "[[contributes.javaAgents]]")
        .expect("the package declares one java agent");
    let rest = &lines[start + 1..];
    let end = rest
        .iter()
        .position(|line| line.trim_start().starts_with("[["))
        .unwrap_or(rest.len());
    rest[..end].join("\n")
}

/// The `args = "…"` of the declaration.
fn declared_agent_args() -> String {
    let line = agent_block()
        .lines()
        .find(|line| line.trim_start().starts_with("args"))
        .expect("the declaration names its agent arguments")
        .to_string();
    let (_, value) = line.split_once('=').expect("args = \"…\"");
    value.trim().trim_matches('"').to_string()
}

/// `port=<n>` out of `"port=17890,stackFrames=24"`.
fn declared_port() -> u16 {
    declared_agent_args()
        .split(',')
        .filter_map(|part| part.trim().strip_prefix("port="))
        .next()
        .and_then(|raw| raw.trim().parse().ok())
        .expect("the agent arguments pin a port")
}

#[test]
fn the_declared_agent_port_is_the_one_the_scan_falls_back_to() {
    assert_eq!(
        declared_port(),
        DEFAULT_PORT,
        "`[[contributes.javaAgents]] args` 的 port 必须等于 capture::bridge::DEFAULT_PORT：\
         宿主按清单钉死这个端口，插件按 DEFAULT_PORT 兜底，两边漂了就永远连不上"
    );
}

#[test]
fn the_declaration_keeps_the_websocket_transport_flag() {
    let block = agent_block();
    assert!(
        block.contains("mpsv.capture.transport=ws"),
        "没有 -Dmpsv.capture.transport=ws 时 agent 会主动往外拨，而插件只会 connect —— 增强捕获永远连不上"
    );
}
