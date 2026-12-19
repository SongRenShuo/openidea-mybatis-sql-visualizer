//! `sqlv_crud_sql`: generate the standard CRUD statements for a table.
//!
//! Generation is deterministic over the supplied table description, so the
//! result is `exact`; structural problems (no primary key, no columns, unknown
//! dialect) come back as the shared failure envelope with the core message key.

use openidea_plugin::Invocation;
use serde::Deserialize;
use serde_json::json;

use crate::core::r#gen::crud;
use crate::mcp::contract::{TableArg, gen_failure, invalid, parse_args, success, validate_table};

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct Args {
    /// The table description. Optional since D-13: a caller that names
    /// `file_path` sends none.
    #[serde(default)]
    table: Option<TableArg>,
    #[serde(default = "default_dialect")]
    dialect: String,
    /// Read the table description from this project-relative JSON file instead
    /// of inlining it (D-13). Read leniently — the runtime schema does not
    /// declare it yet (`docs/registration/L-D-capture-mcp.md` §5.3).
    #[serde(default, alias = "filePath")]
    file_path: Option<String>,
}

fn default_dialect() -> String {
    "mysql".to_string()
}

/// [`run_in`] without a window: the entry point the unit tests drive.
#[cfg(test)]
pub fn run(arguments: &str) -> String {
    run_in(arguments, None)
}

/// [`run_in`] with the invoking window, which `file_path` needs (D-13).
pub fn run_in(arguments: &str, ctx: Option<&Invocation>) -> String {
    let args = match parse_args::<Args>(arguments) {
        Ok(args) => args,
        Err(failure) => return failure,
    };
    // D-13: the table description comes either inline or from a file. Both
    // together is refused rather than silently preferring one.
    let table = match (
        args.table,
        args.file_path
            .as_deref()
            .map(str::trim)
            .filter(|path| !path.is_empty()),
    ) {
        (Some(table), None) => table,
        (None, Some(path)) => {
            let (path, text) = match crate::mcp::project_read::read_file(ctx, path) {
                Ok(read) => read,
                Err(failure) => return failure,
            };
            match serde_json::from_str::<TableArg>(&text) {
                Ok(table) => table,
                Err(error) => {
                    return invalid(format!(
                        "{path} is not a table description (the `table` argument as JSON): {error}"
                    ));
                }
            }
        }
        (Some(_), Some(_)) => return invalid("pass either table or file_path, not both"),
        (None, None) => return invalid("pass table or file_path"),
    };
    if let Err(failure) = validate_table(&table) {
        return failure;
    }
    if args.dialect.trim().is_empty() {
        return invalid("dialect must not be empty");
    }
    match crud(&table.to_spec(), &args.dialect) {
        Ok(statements) => success("exact", json!(statements)),
        Err(error) => gen_failure(&error),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use openidea_plugin::mock::MockHost;

    const TABLE_JSON: &str =
        r#"{"name":"sys_user","columns":[{"name":"id","primary_key":true},{"name":"name"}]}"#;

    /// D-13: the table description comes from a project file instead of inline.
    #[test]
    fn a_file_path_reads_the_table_description_out_of_the_project() {
        let host = MockHost::install();
        host.set_project_root(Some("/project"));
        host.add_file("src/main/resources/table.json", TABLE_JSON);
        let ctx = host.invocation();
        let response: serde_json::Value = serde_json::from_str(&run_in(
            r#"{"file_path":"src/main/resources/table.json"}"#,
            Some(&ctx),
        ))
        .expect("valid JSON");
        assert_eq!(response["ok"], true, "{response}");
        assert_eq!(response["confidence"], "exact", "{response}");
        let statements = response["data"].to_string();
        assert!(statements.contains("sys_user"), "{statements}");
    }

    /// A file that is not a table description is a readable refusal, and so is
    /// passing both inputs.
    #[test]
    fn a_bad_file_or_both_inputs_are_readable_refusals() {
        let host = MockHost::install();
        host.set_project_root(Some("/project"));
        host.add_file("src/main/resources/table.json", "not json");
        let ctx = host.invocation();
        let response: serde_json::Value = serde_json::from_str(&run_in(
            r#"{"file_path":"src/main/resources/table.json"}"#,
            Some(&ctx),
        ))
        .expect("valid JSON");
        assert_eq!(response["ok"], false, "{response}");
        assert_eq!(response["error"]["code"], "invalid_arguments", "{response}");

        let response: serde_json::Value = serde_json::from_str(&run_in(
            r#"{"table":{"name":"t","columns":[{"name":"id"}]},"file_path":"src/main/resources/table.json"}"#,
            Some(&ctx),
        ))
        .expect("valid JSON");
        assert_eq!(response["ok"], false, "{response}");
        assert_eq!(response["error"]["code"], "invalid_arguments", "{response}");

        // Neither: still the shared refusal.
        let response: serde_json::Value =
            serde_json::from_str(&run_in("{}", Some(&ctx))).expect("valid JSON");
        assert_eq!(response["ok"], false, "{response}");
    }
}
