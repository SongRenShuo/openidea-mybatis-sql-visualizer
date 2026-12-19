//! MCP tool implementations (T6-1~T6-3).
//!
//! Lane L9 owns this directory; see `docs/TASKS.md` P6 and
//! `docs/registration/L9.md` for the manifest entries.
//!
//! The surface is deliberately thin: [`TOOLS`] declares the twelve tools,
//! [`call_tool`] dispatches by local name, and each handler lives in
//! [`handlers`] as a plain function over the raw argument JSON. Every handler
//! that needs the project (a file path, the history snapshots) takes the
//! `Invocation` explicitly instead of reaching for state of its own, which is
//! what keeps the whole surface unit-testable; the `McpProvider` implementation
//! below is only the shell the platform calls.
//!
//! Every result carries `confidence`. `partial` is never reported as `exact`,
//! and an `unresolved` result never carries SQL (the core guarantees it and the
//! render handlers re-check it). Nothing in this lane writes a database:
//! `read_only` is true for every tool and `destructive` is false for every
//! tool, including the generators, which only produce text.
//!
//! ## The three safety settings (裁决 3)
//!
//! [`call_tool`] is the single choke point, in this order:
//!
//! 1. `mcp.enabled` false → every call is refused with `mcp.error.disabled`;
//! 2. `mcp.disabledTools` → a named tool is refused with
//!    `mcp.error.tool_disabled`;
//! 3. `mcp.mask` (or `log.desensitize` / `log.displayMask`) → every string in
//!    the outgoing JSON has its sensitive shapes masked before it leaves the
//!    process.
//!
//! **What this build cannot do**: hide a tool from the agent's `tools/list`.
//! At plugin API 1.19 the host builds that list from `[[contributes.mcpTools]]`
//! in `plugin.toml` — the provider exports `call` and nothing else
//! (`wit/mcp.wit`, `interface mcp-provider`, line 15) — so **this version can
//! only refuse a call, never hide a tool**: with `mcp.enabled` off every tool
//! still appears in the list and every call to it comes back refused, and a
//! name in `mcp.disabledTools` stays visible while being uncallable. That is
//! the real behaviour, and the settings page's wording has to match it;
//! `docs/upstream/T8-4-mcp-tool-visibility.md` is the proposal that would let a
//! future API move the list itself. [`exposed_tools`] is the list this process
//! *would* expose: it answers the refusals and keeps the gate testable.
//!
//! ## Reading Settings without a host
//!
//! The three readers below go through [`with_host`], so a `cargo test` call to
//! [`call_tool`] still works when no `MockHost` is installed: the switch reads
//! as "enabled", the disabled list as empty and the masker as off — the same
//! defaults the settings schema declares. Installing a mock in every test would
//! hide the question that matters (does a call behave when Settings cannot be
//! read?) instead of answering it.
//!
//! ## Audit trail (D-12)
//!
//! Every call appends one record to the plugin's own storage under
//! `mcp.audit.` (ring of the last [`audit::MAX_RECORDS`]). It never touches the
//! filesystem, so an agent cannot use it to write into the user's tree.

/// Public since D-12: the `mcp-audit` command reads the ring back, which is the
/// caller the trail was kept for.
pub mod audit;
mod contract;
#[cfg(test)]
mod envelope_tests;
pub mod handlers;
mod history_store;
mod project_read;
#[cfg(test)]
mod tests;

use openidea_plugin::{Error, Invocation, host};
use serde_json::Value;

pub use contract::ToolSpec;

/// The twelve declared tools, in registration order.
///
/// Local names are `sqlv_`-prefixed because the registered name is
/// `songrenshuo_mybatis_plus_sql_visualizer__<name>` and the whole thing must
/// fit 64 bytes. The longest local name here is 19 bytes.
pub const TOOLS: &[ToolSpec] = &[
    ToolSpec {
        name: "sqlv_render_sql",
        description: "Render one statement to SQL with ? placeholders and bound parameters; kind selects mapper XML (default), a statement annotation, an iBatis 2 sqlMap or a wrapper chain. file_path+line reads the statement from a project file instead and cannot be combined with kind, xml or documents.",
        schema_path: "src/mcp/schemas/sqlv_render_sql.schema.json",
        read_only: true,
        destructive: false,
    },
    ToolSpec {
        name: "sqlv_render_logs",
        description: "Parse MyBatis, p6spy, Hibernate or JdbcTemplate log text into statements, duplicates and N+1 groups.",
        schema_path: "src/mcp/schemas/sqlv_render_logs.schema.json",
        read_only: true,
        destructive: false,
    },
    ToolSpec {
        name: "sqlv_check_sql",
        description: "Classify each SQL statement in the text, flag unbounded UPDATE/DELETE and destructive DDL across all of them, and list performance findings.",
        schema_path: "src/mcp/schemas/sqlv_check_sql.schema.json",
        read_only: true,
        destructive: false,
    },
    ToolSpec {
        name: "sqlv_perf_advice",
        description: "Run performance rules, a 0-100 complexity score and index advice on each SQL statement of the text.",
        schema_path: "src/mcp/schemas/sqlv_perf_advice.schema.json",
        read_only: true,
        destructive: false,
    },
    ToolSpec {
        name: "sqlv_crud_sql",
        description: "Generate select/insert/update/delete/batch-insert SQL for a table description.",
        schema_path: "src/mcp/schemas/sqlv_crud_sql.schema.json",
        read_only: true,
        destructive: false,
    },
    ToolSpec {
        name: "sqlv_rollback_plan",
        description: "Build a rollback plan (snapshot plus reverse statements) for an UPDATE or DELETE; refused without a primary key.",
        schema_path: "src/mcp/schemas/sqlv_rollback_plan.schema.json",
        read_only: true,
        destructive: false,
    },
    ToolSpec {
        name: "sqlv_reverse_sql",
        description: "Translate a single-table SELECT into a MyBatis-Plus LambdaQueryWrapper chain; unsupported shapes are reported as unresolved, never guessed.",
        schema_path: "src/mcp/schemas/sqlv_reverse_sql.schema.json",
        read_only: true,
        destructive: false,
    },
    ToolSpec {
        name: "sqlv_mapper_check",
        description: "Load mapper XML documents and report duplicate ids, dangling includes, missing resultMaps and unparseable files.",
        schema_path: "src/mcp/schemas/sqlv_mapper_check.schema.json",
        read_only: true,
        destructive: false,
    },
    ToolSpec {
        name: "sqlv_history_search",
        description: "Search SQL history for a query: source=text (default) searches the log text supplied in this call and needs text, source=storage searches this plugin's saved history snapshots for the invoking project and needs a window with an open project instead.",
        schema_path: "src/mcp/schemas/sqlv_history_search.schema.json",
        read_only: true,
        destructive: false,
    },
    ToolSpec {
        name: "sqlv_schema_context",
        description: "Format a caller-supplied schema (tables, columns, indexes) as compact DDL-like text for an agent prompt.",
        schema_path: "src/mcp/schemas/sqlv_schema_context.schema.json",
        read_only: true,
        destructive: false,
    },
    ToolSpec {
        name: "sqlv_explain",
        description: "Format an EXPLAIN result supplied by the caller as a tree or table, or produce one: execute=true sends the statement to the connection named in connection and runs a read-only EXPLAIN through the bundled engine (SELECT/WITH/VALUES/TABLE only; no process is started for anything else). Without result and without execute it returns unresolved.",
        schema_path: "src/mcp/schemas/sqlv_explain.schema.json",
        read_only: true,
        destructive: false,
    },
    ToolSpec {
        name: "sqlv_index_stats",
        description: "Report what the plugin's own Java/XML indexes hold and what indexing them cost (documents, bytes, total and slowest document).",
        schema_path: "src/mcp/schemas/sqlv_index_stats.schema.json",
        read_only: true,
        destructive: false,
    },
];

// ---------------------------------------------------------------------------
// Settings gate (裁决 3)
// ---------------------------------------------------------------------------
//
// MERGE NOTE (lane contract, plan §11.2): the settings lane (L5) provides
// `settings::mcp_enabled()`, `settings::mcp_disabled_tools()`,
// `settings::mask_enabled()` and `settings::mask_text()` — **L5 has already
// shipped them on its branch with the same names and the same signatures**, so
// the merge is a rename, not a rewrite. They do not exist *on this branch*, so
// the three readers and the masker below are local copies of the same keys and
// the same semantics. **When merging, delete this block and call `settings::*`
// instead** — no call site below has to change beyond the names. The one thing
// to carry over is [`with_host`]: the copy here keeps a call working when the
// host cannot be read at all, which is what `mcp::tests` relies on.

/// Runs one host read, or answers `None` when this process has no host at all.
///
/// On `wasm32-wasip2` (the shipped build) a host always exists and the closure
/// simply runs. In a `cargo test` build the SDK's mock host *is* the host, and
/// it panics on every call until `MockHost::install()` has run — so "the host
/// is not there" and "the host refused" are indistinguishable from the return
/// value alone. The MCP surface is unit-tested without a mock on purpose (see
/// the module docs), which makes an absent host a supported condition: the
/// readers fall back to the settings schema's defaults, and the audit trail has
/// nowhere to write.
#[cfg(target_arch = "wasm32")]
pub(crate) fn with_host<T>(read: impl FnOnce() -> T) -> Option<T> {
    Some(read())
}

/// [`with_host`] for the test build: the panic *is* the signal.
///
/// The probe installs a panic hook once that stays silent only while a probe is
/// running on that thread; every other panic still reaches the hook that was
/// installed before, so nothing real is swallowed. Without it the expected
/// "no mock host" panics would fill the test log and look like failures.
#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn with_host<T>(read: impl FnOnce() -> T) -> Option<T> {
    use std::cell::Cell;
    use std::panic::{AssertUnwindSafe, catch_unwind};
    use std::sync::Once;

    thread_local! {
        /// True only while this thread is inside a probe.
        static PROBING: Cell<bool> = const { Cell::new(false) };
    }

    static HOOK: Once = Once::new();
    HOOK.call_once(|| {
        let previous = std::panic::take_hook();
        std::panic::set_hook(Box::new(move |info| {
            if PROBING.try_with(Cell::get).unwrap_or(false) {
                return;
            }
            previous(info);
        }));
    });

    PROBING.with(|flag| flag.set(true));
    let outcome = catch_unwind(AssertUnwindSafe(read)).ok();
    PROBING.with(|flag| flag.set(false));
    outcome
}

/// `mcp.enabled`: may the plugin answer an agent at all? Default true.
fn mcp_enabled() -> bool {
    with_host(|| host::setting_bool("mcp.enabled"))
        .flatten()
        .unwrap_or(true)
}

/// `mcp.disabledTools`: the comma-separated names to refuse. Whitespace is
/// dropped and empty entries skipped; an unknown name is kept (it may name a
/// tool a newer build adds).
fn disabled_tools() -> Vec<String> {
    with_host(|| host::setting_string("mcp.disabledTools"))
        .flatten()
        .unwrap_or_default()
        .split(',')
        .map(str::trim)
        .filter(|name| !name.is_empty())
        .map(str::to_string)
        .collect()
}

/// `mcp.mask`, `log.desensitize` or `log.displayMask`: one intent, three rows.
fn mask_enabled() -> bool {
    let on = |key: &str| {
        with_host(|| host::setting_bool(key))
            .flatten()
            .unwrap_or(false)
    };
    on("mcp.mask") || on("log.desensitize") || on("log.displayMask")
}

/// Mask the sensitive shapes in `input` as `***`: an e-mail address, a run of
/// 11+ digits (mobile, ID, bank card, `-`/space grouped), and the `x` check
/// digit of an 18-digit ID.
///
/// Deliberately conservative: a false positive costs a debugging detail, a
/// false negative leaks a real value.
fn mask_text(input: &str) -> String {
    const MASK: &str = "***";
    const MIN_DIGITS: usize = 11;
    let chars: Vec<char> = input.chars().collect();
    let mut out = String::with_capacity(input.len());
    let mut index = 0usize;
    while index < chars.len() {
        if is_mail_char(chars[index]) {
            let start = index;
            while index < chars.len() && is_mail_char(chars[index]) {
                index += 1;
            }
            let token: String = chars[start..index].iter().collect();
            out.push_str(if looks_like_mail(&token) {
                MASK
            } else {
                &token
            });
            continue;
        }
        if chars[index].is_ascii_digit() {
            let start = index;
            let mut digits = 0usize;
            while index < chars.len() {
                if chars[index].is_ascii_digit() {
                    digits += 1;
                    index += 1;
                } else if matches!(chars[index], ' ' | '-')
                    && chars.get(index + 1).is_some_and(char::is_ascii_digit)
                {
                    index += 1;
                } else {
                    break;
                }
            }
            let mut end = index;
            if (18..=19).contains(&digits) && chars.get(end).is_some_and(|c| matches!(c, 'x' | 'X'))
            {
                end += 1;
            }
            if digits >= MIN_DIGITS {
                out.push_str(MASK);
            } else {
                out.extend(&chars[start..end]);
            }
            index = end;
            continue;
        }
        out.push(chars[index]);
        index += 1;
    }
    out
}

fn is_mail_char(c: char) -> bool {
    c.is_ascii_alphanumeric() || matches!(c, '@' | '.' | '_' | '-' | '+')
}

fn looks_like_mail(token: &str) -> bool {
    let Some((local, domain)) = token.split_once('@') else {
        return false;
    };
    !local.is_empty()
        && !domain.is_empty()
        && !local.ends_with('.')
        && domain.contains('.')
        && !domain.starts_with('.')
        && !domain.ends_with('.')
        && !domain.contains('@')
}

/// The tools this process would expose right now: none while `mcp.enabled` is
/// off, and never a name in `mcp.disabledTools`.
///
/// The host's `tools/list` cannot consult this at plugin API 1.19 (see the
/// module docs); it is what the refusals are built from, and what a future
/// discovery hook would return.
pub fn exposed_tools() -> Vec<&'static ToolSpec> {
    if !mcp_enabled() {
        return Vec::new();
    }
    let disabled = disabled_tools();
    TOOLS
        .iter()
        .filter(|spec| !disabled.iter().any(|name| name == spec.name))
        .collect()
}

// ---------------------------------------------------------------------------
// Entry points
// ---------------------------------------------------------------------------

/// Calls one tool by local name, without a window context.
///
/// Argument and domain errors are returned as the shared failure envelope
/// (`{"ok":false,…}`) so the agent always gets a readable body; the `Result`
/// only exists to match the `McpProvider` signature. A tool that needs the
/// project (`file_path`, `source:"storage"`) reports `mcp.error.no_project`
/// here — the platform path goes through [`call_in`], which has the window.
pub fn call_tool(tool: &str, arguments: &str) -> Result<String, Error> {
    Ok(call_in(tool, arguments, None))
}

/// [`call_tool`] with the invoking window's context.
///
/// This is the one place the gate, the mask and the audit record happen, so no
/// tool can be added without them.
pub fn call_in(tool: &str, arguments: &str, ctx: Option<&Invocation>) -> String {
    let body = gate(tool, || dispatch(tool, arguments, ctx));
    let masked = mask_enabled();
    let body = if masked { mask_body(&body) } else { body };
    audit::record(tool, arguments, &body, masked);
    body
}

/// Refuse a call the settings switch out, or run `run` (裁决 3).
fn gate(tool: &str, run: impl FnOnce() -> String) -> String {
    if !mcp_enabled() {
        return contract::failure(
            contract::CODE_DISABLED,
            contract::KEY_DISABLED,
            serde_json::json!({ "tool": tool, "setting": "mcp.enabled" }),
        );
    }
    if disabled_tools().iter().any(|name| name == tool) {
        return contract::failure(
            contract::CODE_TOOL_DISABLED,
            contract::KEY_TOOL_DISABLED,
            serde_json::json!({ "tool": tool, "setting": "mcp.disabledTools" }),
        );
    }
    run()
}

fn dispatch(tool: &str, arguments: &str, ctx: Option<&Invocation>) -> String {
    match tool {
        "sqlv_render_sql" => handlers::render_sql::run_in(arguments, ctx),
        "sqlv_render_logs" => handlers::render_logs::run(arguments),
        "sqlv_check_sql" => handlers::check_sql::run(arguments),
        "sqlv_perf_advice" => handlers::perf_advice::run(arguments),
        "sqlv_crud_sql" => handlers::crud_sql::run_in(arguments, ctx),
        "sqlv_rollback_plan" => handlers::rollback_plan::run(arguments),
        "sqlv_reverse_sql" => handlers::reverse_sql::run(arguments),
        "sqlv_mapper_check" => handlers::mapper_check::run_in(arguments, ctx),
        "sqlv_history_search" => handlers::history_search::run_in(arguments, ctx),
        "sqlv_schema_context" => handlers::schema_context::run(arguments),
        "sqlv_explain" => handlers::explain::run(arguments),
        "sqlv_index_stats" => handlers::index_stats::run(arguments),
        other => contract::failure(
            contract::CODE_UNKNOWN_TOOL,
            contract::KEY_UNKNOWN_TOOL,
            serde_json::json!({
                "tool": other,
                "available": exposed_tools().iter().map(|spec| spec.name).collect::<Vec<_>>(),
            }),
        ),
    }
}

/// Mask every string in the outgoing JSON, keeping the envelope valid.
///
/// Masking the serialized text instead would turn a long number
/// (`"total":123456789012`) into `"total":***`, which is not JSON; a body that
/// is not an object at all (never the case here) falls back to text masking.
fn mask_body(body: &str) -> String {
    match serde_json::from_str::<Value>(body) {
        Ok(mut value) => {
            mask_value(&mut value);
            value.to_string()
        }
        Err(_) => mask_text(body),
    }
}

fn mask_value(value: &mut Value) {
    match value {
        Value::String(text) => *text = mask_text(text),
        Value::Array(items) => items.iter_mut().for_each(mask_value),
        Value::Object(map) => map.values_mut().for_each(mask_value),
        Value::Null | Value::Bool(_) | Value::Number(_) => {}
    }
}

/// The platform-facing shell: everything through [`call_in`], with the window.
impl openidea_plugin::McpProvider for crate::Main {
    fn call(&mut self, tool: &str, arguments: &str, ctx: &Invocation) -> Result<String, Error> {
        Ok(call_in(tool, arguments, Some(ctx)))
    }
}
