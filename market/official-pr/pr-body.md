# Add MyBatis SQL Visualizer to the plugin marketplace

**Plugin id:** `songrenshuo.mybatis-sql-visualizer`
**Version:** 2026.12.3
**Repository:** https://github.com/SongRenShuo/openidea-mybatis-sql-visualizer
**Mirror:** https://gitee.com/songrenshuo/openidea-mybatis-sql-visualizer
**License:** Apache-2.0 (see `LICENSE` and `NOTICE`)

## What it does

Renders MyBatis mapper XML, annotation SQL, iBatis 2.x, MyBatis-Plus wrappers and
SQL logs into executable SQL, checks a statement before it reaches a database,
and exposes the same engine to agents through 12 read-only MCP tools. Every result
carries an explicit `exact` / `partial` / `unresolved` confidence; `unresolved`
never produces SQL.

## Demo

Short clips from the actual IDE (GIF; mp4/webp next to them in `assets/demo/`):

| What | Clip |
| --- | --- |
| Five tool-window tabs | [panel-overview](https://raw.githubusercontent.com/SongRenShuo/openidea-mybatis-sql-visualizer/2026.12.3/assets/demo/panel-overview.gif) |
| Wrapper chain → live SQL | [preview-wrapper](https://raw.githubusercontent.com/SongRenShuo/openidea-mybatis-sql-visualizer/2026.12.3/assets/demo/preview-wrapper.gif) |
| Mapper XML → SQL, toggle `if` | [preview-xml](https://raw.githubusercontent.com/SongRenShuo/openidea-mybatis-sql-visualizer/2026.12.3/assets/demo/preview-xml.gif) |
| Mapper ↔ XML jump | [nav-mapper](https://raw.githubusercontent.com/SongRenShuo/openidea-mybatis-sql-visualizer/2026.12.3/assets/demo/nav-mapper.gif) |
| Log → SQL with parameters | [log-to-sql](https://raw.githubusercontent.com/SongRenShuo/openidea-mybatis-sql-visualizer/2026.12.3/assets/demo/log-to-sql.gif) |
| Unbounded UPDATE check | [check-sql](https://raw.githubusercontent.com/SongRenShuo/openidea-mybatis-sql-visualizer/2026.12.3/assets/demo/check-sql.gif) |
| SQL → Wrapper chain | [sql-to-java](https://raw.githubusercontent.com/SongRenShuo/openidea-mybatis-sql-visualizer/2026.12.3/assets/demo/sql-to-java.gif) |

## Package

- `songrenshuo.mybatis-sql-visualizer-2026.12.3.oiplugin`（包内 id 与登记 id 一致）
- sha256: `e146b58140cc5dce249529bc0d8135c8223e20a2ed878f2aa7253ac42dc60bad`（CI、GitHub 资产、Gitee 资产三方一致）
- Built with `openidea-plugin` 0.1.56, plugin API 1.19, Rust 1.98.1 (wasm32-wasip2).
- 22 commands, 12 read-only MCP tools, 8 settings pages.

## Capabilities, and why each is needed

| Capability | Risk | Why |
| --- | --- | --- |
| `project.read` | low | Reads mapper XML, Java sources and exported logs — the whole point. Never writes. |
| `events` | low | Wakes the capture consumer on `websocket-ready` instead of polling. |
| `storage` | low | Keeps the SQL history tab's snapshots in the plugin's own store (max 10 files / 512 KB each); never in the source tree. |
| `clipboard` (optional) | medium | Log panel / workbench copy SQL. Refusal only disables those buttons. |
| `clipboard.read` (optional) | medium | Pulls log text from the clipboard into the log-to-SQL tab. Refusal leaves the paste-into-the-box path. |
| `process:java` (optional) | high | Starts the pinned, self-contained engine jar (version + sha256 checked) for wrapper rendering and EXPLAIN statement wrapping. Refusal degrades to text mode. |
| `net:127.0.0.1` (optional) | medium | Connects to the Java agent's loopback capture socket. Refusal leaves the log-file path. |
| `editor.read` (optional) | low | Reads the current editor's selection when `preview-sql` runs without arguments. Refusal keeps every argument form working. |
| `java.agent` (derived) | high | Declared through `[[contributes.javaAgents]]`; attaches to Application / Spring Boot / JAR run configurations. Not listed in `[capabilities]`. |

The plugin never writes project files, never connects to a database on its own,
and never opens a network connection except to the agent's loopback socket.

## Verification

- Local: `cargo test` — **2803 passed, 4 ignored** (3 lib ignores + the jar e2e that needs `MPSV_ENGINE_JAR`); `cargo fmt --all --check` clean;
  `openidea-plugin build` and `openidea-plugin check` both `ok` at plugin API 1.19.
- CI: `release.yml` on tag `2026.12.3` — build + sign + pack + sha256 check + both mirrors; all jobs green, digest `e146b581…`.
- Real IDE: pending the package-level real-device walkthrough on 2026.12.3 (install, five tabs, static renders, capture, settings, MCP); result will be added before this PR is opened.

## Third-party notices

JSqlParser 5.3 is used through its Apache-2.0 branch (not LGPL). ASM is
relocated inside the bundled agent jar (BSD-3-Clause). Details in `NOTICE`.
