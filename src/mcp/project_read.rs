//! Reading a project file for an MCP call (`file_path` / history scope).
//!
//! Two tools need the invoking window's project: `sqlv_render_sql` reads the
//! statement a `file_path`+`line` points at (D-13), and `sqlv_history_search`
//! needs the project root to find the right history scope (裁决 9). Both get it
//! from the `Invocation` the platform hands `McpProvider::call`, and both report
//! the same structured failures — which live here so the paths cannot drift.
//!
//! ## Sandbox, not privileges
//!
//! The read goes through `Project::read_file`, i.e. the project-scoped read that
//! the plugin already holds (`project.read`, declared in `plugin.toml`). It is
//! **not** `host::fs::read_file`: that one is a machine-wide read behind
//! `fs.read:<dir>` grants this plugin does not declare, and an MCP argument is
//! not a good reason to start asking for one. The project-scoped read is also
//! exactly the boundary the reference's `McpFilePathResolver` enforces.
//!
//! The rules, matching that resolver:
//!
//! - any `..` component is refused outright (not "resolved and then checked");
//! - an absolute path must sit under the project root;
//! - everything else is taken as project-relative.

use openidea_plugin::{Error, Invocation};

use crate::mcp::contract;

/// The invoking window's project root.
pub(crate) fn project_root(ctx: Option<&Invocation>) -> Result<String, String> {
    let ctx = ctx.ok_or_else(|| no_project("this call has no window context"))?;
    let project = ctx
        .project()
        .ok_or_else(|| no_project("no project is open in this window"))?;
    project.root().map_err(|error| match error {
        Error::Denied(capability) => contract::failure(
            contract::CODE_NO_PROJECT,
            contract::KEY_DENIED,
            serde_json::json!({ "capability": capability }),
        ),
        other => no_project(&other.to_string()),
    })
}

/// Read project file `raw`; returns the project-relative path and its text.
///
/// `Err` carries a ready-made failure envelope for the handler to return.
pub(crate) fn read_file(ctx: Option<&Invocation>, raw: &str) -> Result<(String, String), String> {
    let ctx = ctx.ok_or_else(|| no_project("this call has no window context"))?;
    let project = ctx
        .project()
        .ok_or_else(|| no_project("no project is open in this window"))?;
    let root = project.root().map_err(|error| match error {
        Error::Denied(capability) => contract::failure(
            contract::CODE_FILE_UNREADABLE,
            contract::KEY_DENIED,
            serde_json::json!({ "path": raw, "capability": capability }),
        ),
        other => unreadable(raw, &other.to_string()),
    })?;
    let path = resolve_path(&root, raw).map_err(|reason| {
        contract::failure(
            contract::CODE_PATH_REJECTED,
            contract::KEY_PATH_REJECTED,
            serde_json::json!({ "path": raw, "root": root, "reason": reason }),
        )
    })?;
    match project.read_file(&path) {
        Ok(text) => Ok((path, text)),
        Err(Error::Denied(capability)) => Err(contract::failure(
            contract::CODE_FILE_UNREADABLE,
            contract::KEY_DENIED,
            serde_json::json!({ "path": path, "capability": capability }),
        )),
        Err(other) => Err(unreadable(&path, &other.to_string())),
    }
}

/// The project-relative path `Project::read_file` should receive.
///
/// Pure, so the security rules are unit-tested without a host: `..` anywhere is
/// refused, an absolute path outside `root` is refused, and a path that is
/// already relative is handed back unchanged (apart from `./` noise).
pub(crate) fn resolve_path(root: &str, raw: &str) -> Result<String, String> {
    let raw = raw.trim();
    if raw.is_empty() {
        return Err("file_path is empty".to_string());
    }
    let candidate = raw.replace('\\', "/");
    if candidate.split('/').any(|part| part == "..") {
        return Err("`..` is not allowed in file_path".to_string());
    }
    let root_relative = root.trim_end_matches(['/', '\\']).replace('\\', "/");
    if candidate.starts_with('/') || is_windows_absolute(&candidate) {
        if candidate == root_relative {
            return Err("file_path names the project root, not a file".to_string());
        }
        let prefix = format!("{root_relative}/");
        let Some(rest) = candidate.strip_prefix(&prefix) else {
            return Err(format!("outside the project root {root}"));
        };
        return Ok(rest.to_string());
    }
    Ok(candidate.trim_start_matches("./").to_string())
}

/// `C:/…` or `C:\…` — a drive-qualified path.
fn is_windows_absolute(path: &str) -> bool {
    let bytes = path.as_bytes();
    bytes.len() > 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' && bytes[2] == b'/'
}

fn no_project(detail: &str) -> String {
    contract::failure(
        contract::CODE_NO_PROJECT,
        contract::KEY_NO_PROJECT,
        serde_json::json!({ "reason": detail }),
    )
}

fn unreadable(path: &str, reason: &str) -> String {
    contract::failure(
        contract::CODE_FILE_UNREADABLE,
        contract::KEY_FILE_UNREADABLE,
        serde_json::json!({ "path": path, "reason": reason }),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use openidea_plugin::mock::MockHost;
    use serde_json::Value;

    #[test]
    fn a_project_relative_path_is_handed_back() {
        assert_eq!(
            resolve_path("/project", "src/main/resources/UserMapper.xml").unwrap(),
            "src/main/resources/UserMapper.xml"
        );
        assert_eq!(resolve_path("/project", "./a/b.sql").unwrap(), "a/b.sql");
        // Windows separators are normalized, never treated as escapes.
        assert_eq!(
            resolve_path(r"C:\work\project", r"src\main\a.xml").unwrap(),
            "src/main/a.xml"
        );
    }

    #[test]
    fn any_parent_segment_is_refused() {
        for raw in [
            "../etc/passwd",
            "src/../../a.xml",
            "a/../b.sql",
            r"..\win.ini",
            "src\\..\\..\\x",
        ] {
            assert!(
                resolve_path("/project", raw).is_err(),
                "{raw} must be refused"
            );
        }
    }

    #[test]
    fn an_absolute_path_inside_the_root_becomes_relative() {
        assert_eq!(
            resolve_path("/project", "/project/src/a.xml").unwrap(),
            "src/a.xml"
        );
        assert_eq!(
            resolve_path(r"C:\work\project", "C:/work/project/src/a.xml").unwrap(),
            "src/a.xml"
        );
    }

    #[test]
    fn an_absolute_path_outside_the_root_is_refused() {
        for raw in [
            "/etc/passwd",
            "/project-other/a.xml",
            "/projects/a.xml",
            "C:/Windows/win.ini",
            "/project",
        ] {
            assert!(
                resolve_path("/project", raw).is_err(),
                "{raw} must be refused"
            );
        }
    }

    #[test]
    fn reading_a_project_file_goes_through_the_project() {
        let host = MockHost::install();
        // The mock keys files by the path `read_file` receives; `resolve_path`
        // returns the project-relative form, so register that one.
        host.add_file("src/UserMapper.xml", "<mapper/>");
        let ctx = host.invocation();
        let (path, text) = read_file(Some(&ctx), "src/UserMapper.xml").expect("readable");
        assert_eq!(path, "src/UserMapper.xml");
        assert_eq!(text, "<mapper/>");
    }

    #[test]
    fn a_refused_path_or_a_missing_file_is_a_structured_failure() {
        let host = MockHost::install();
        host.add_file("/project/a.sql", "SELECT 1");
        let ctx = host.invocation();

        let outside: Value =
            serde_json::from_str(&read_file(Some(&ctx), "../secrets.env").expect_err("refused"))
                .expect("envelope");
        assert_eq!(outside["ok"], false);
        assert_eq!(outside["error"]["code"], contract::CODE_PATH_REJECTED);
        assert_eq!(outside["error"]["message_key"], contract::KEY_PATH_REJECTED);

        let missing: Value =
            serde_json::from_str(&read_file(Some(&ctx), "nope.sql").expect_err("missing"))
                .expect("envelope");
        assert_eq!(missing["error"]["code"], contract::CODE_FILE_UNREADABLE);
    }

    #[test]
    fn without_a_window_there_is_no_project() {
        let failure = project_root(None).expect_err("no context");
        let value: Value = serde_json::from_str(&failure).expect("envelope");
        assert_eq!(value["error"]["code"], contract::CODE_NO_PROJECT);
        assert_eq!(value["confidence"], "unresolved");
    }
}
