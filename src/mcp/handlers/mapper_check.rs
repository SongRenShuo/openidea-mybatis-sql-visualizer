//! `sqlv_mapper_check`: structural checks across mapper XML documents.
//!
//! [`MapperSet::load`] reports unparseable files, wrong roots and duplicate
//! statement ids. On top of that this handler walks the parsed documents for
//! the two reference problems the renderer would hit later:
//! - an `<include refid>` that resolves to no `<sql>` fragment (bare refids are
//!   file-local, qualified refids are namespace-qualified);
//! - a statement `resultMap` attribute that names no `<resultMap>`.
//!
//! No issue list means `exact`; any issue downgrades the envelope to `partial`.

use std::collections::HashSet;

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use openidea_plugin::Invocation;

use crate::core::xml::include::KEY_INCLUDE_NOT_FOUND;
use crate::core::xml::xmltree::{Element, parse_document};
use crate::core::xml::{MapperSet, STATEMENT_TAGS};
use crate::mcp::contract::{invalid, max_findings, parse_args, success, truncate_findings};

const KEY_RESULT_MAP_NOT_FOUND: &str = "mapper.result_map.not_found";

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct Document {
    path: String,
    text: String,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct Args {
    /// The mapper documents to check. Optional since D-13: a caller that names
    /// `file_path` sends none.
    #[serde(default)]
    documents: Vec<Document>,
    /// Check the mapper file at this project-relative path instead of pasting
    /// its text (D-13). Read leniently — the runtime schema does not declare it
    /// yet (`docs/registration/L-D-capture-mcp.md` §5.3).
    #[serde(default, alias = "filePath")]
    file_path: Option<String>,
    /// How many issues the answer may carry (D-15; default 30, clamped to
    /// `1..=200` — see `contract::max_findings`). Read leniently: the runtime
    /// schema does not declare it yet (`docs/registration/L-D-capture-mcp.md`
    /// §5.2).
    #[serde(default)]
    max_findings: Option<usize>,
}

#[derive(Debug, Serialize)]
struct Issue {
    path: String,
    message_key: String,
    detail: Value,
}

struct MapperDoc {
    path: String,
    root: Element,
}

/// [`run_in`] without a window: the entry point the unit tests drive.
#[cfg(test)]
pub fn run(arguments: &str) -> String {
    run_in(arguments, None)
}

/// [`run`] with the invoking window, which `file_path` needs (D-13).
pub fn run_in(arguments: &str, ctx: Option<&Invocation>) -> String {
    let mut args = match parse_args::<Args>(arguments) {
        Ok(args) => args,
        Err(failure) => return failure,
    };
    // D-13: a path reads the mapper out of the project instead of pasting it.
    // The two are one-or-the-other; both together is refused rather than
    // silently preferring one, because the caller would not know which text
    // was checked.
    if let Some(path) = args
        .file_path
        .as_deref()
        .map(str::trim)
        .filter(|path| !path.is_empty())
    {
        if !args.documents.is_empty() {
            return invalid("pass either documents or file_path, not both");
        }
        match crate::mcp::project_read::read_file(ctx, path) {
            Ok((path, text)) => args.documents.push(Document { path, text }),
            Err(failure) => return failure,
        }
    }
    if args.documents.is_empty() {
        return invalid("documents must contain at least one mapper file");
    }
    if args.documents.iter().any(|doc| doc.path.trim().is_empty()) {
        return invalid("every document needs a non-empty path");
    }

    let docs: Vec<(&str, &str)> = args
        .documents
        .iter()
        .map(|doc| (doc.path.as_str(), doc.text.as_str()))
        .collect();
    let (_set, load_issues) = MapperSet::load(&docs);
    let mut issues: Vec<Issue> = load_issues
        .into_iter()
        .map(|issue| Issue {
            path: issue.path,
            message_key: issue.message_key,
            detail: Value::String(issue.detail),
        })
        .collect();

    let mut parsed: Vec<MapperDoc> = Vec::new();
    let mut global_fragments: HashSet<String> = HashSet::new();
    let mut global_result_maps: HashSet<String> = HashSet::new();
    for doc in &args.documents {
        let Ok(root) = parse_document(&doc.text) else {
            // The load issues already contain `xml.file.unparseable`.
            continue;
        };
        if root.name != "mapper" {
            continue;
        }
        let namespace = root.attr("namespace").map(str::to_owned);
        if let Some(ns) = &namespace {
            for child in root.child_elements() {
                let id = child.attr_or_empty("id");
                if id.is_empty() {
                    continue;
                }
                match child.name.as_str() {
                    "sql" => {
                        global_fragments.insert(format!("{ns}.{id}"));
                    }
                    "resultMap" => {
                        global_result_maps.insert(format!("{ns}.{id}"));
                    }
                    _ => {}
                }
            }
        }
        parsed.push(MapperDoc {
            path: doc.path.clone(),
            root,
        });
    }

    let mut statement_count = 0usize;
    let mut result_map_count = 0usize;
    for doc in &parsed {
        let local_fragments: HashSet<&str> = doc
            .root
            .child_elements()
            .filter(|element| element.name == "sql")
            .filter_map(|element| element.attr("id"))
            .collect();
        let local_result_maps: HashSet<&str> = doc
            .root
            .child_elements()
            .filter(|element| element.name == "resultMap")
            .filter_map(|element| element.attr("id"))
            .collect();
        result_map_count += local_result_maps.len();

        for statement in doc
            .root
            .child_elements()
            .filter(|element| STATEMENT_TAGS.contains(&element.name.as_str()))
        {
            statement_count += 1;
            let statement_id = statement.attr_or_empty("id").to_owned();
            let mut includes: Vec<String> = Vec::new();
            collect_includes(statement, &mut includes);
            for refid in includes {
                if refid.is_empty() {
                    issues.push(Issue {
                        path: doc.path.clone(),
                        message_key: KEY_INCLUDE_NOT_FOUND.to_string(),
                        detail: json!({ "statement": statement_id, "refid": "" }),
                    });
                    continue;
                }
                let found = if refid.contains('.') {
                    global_fragments.contains(refid.as_str())
                } else {
                    local_fragments.contains(refid.as_str())
                };
                if !found {
                    issues.push(Issue {
                        path: doc.path.clone(),
                        message_key: KEY_INCLUDE_NOT_FOUND.to_string(),
                        detail: json!({ "statement": statement_id, "refid": refid }),
                    });
                }
            }
            if let Some(attr) = statement.attr("resultMap") {
                for name in attr.split(',').map(str::trim).filter(|s| !s.is_empty()) {
                    let found = if name.contains('.') {
                        global_result_maps.contains(name)
                    } else {
                        local_result_maps.contains(name)
                    };
                    if !found {
                        issues.push(Issue {
                            path: doc.path.clone(),
                            message_key: KEY_RESULT_MAP_NOT_FOUND.to_string(),
                            detail: json!({ "statement": statement_id, "resultMap": name }),
                        });
                    }
                }
            }
        }
    }

    let confidence = if issues.is_empty() {
        "exact"
    } else {
        "partial"
    };
    let total_issues = issues.len();
    // D-15: a mapper with hundreds of dangling `<include>`s is one answer, not
    // hundreds of rows. `total_issues` says how many there were, `truncated`
    // that the list the caller got is short.
    let truncated = truncate_findings(&mut issues, max_findings(args.max_findings));
    success(
        // Any issue already downgrades to `partial`, so a truncated list cannot
        // be reported as `exact` here either.
        confidence,
        json!({
            "documents": args.documents.len(),
            "statements": statement_count,
            "result_maps": result_map_count,
            "issues": issues,
            "total_issues": total_issues,
            "truncated": truncated,
        }),
    )
}

fn collect_includes(element: &Element, out: &mut Vec<String>) {
    for child in element.child_elements() {
        if child.name == "include" {
            out.push(child.attr_or_empty("refid").to_string());
        }
        collect_includes(child, out);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use openidea_plugin::mock::MockHost;

    const MAPPER_PATH: &str = "src/main/resources/UserMapper.xml";
    const MAPPER: &str = r#"<mapper namespace="a"><select id="s">SELECT <include refid="nope"/> FROM t</select></mapper>"#;

    /// D-13: the mapper is read out of the project instead of pasted in.
    #[test]
    fn a_file_path_reads_the_mapper_out_of_the_project() {
        let host = MockHost::install();
        host.set_project_root(Some("/project"));
        host.add_file(MAPPER_PATH, MAPPER);
        let ctx = host.invocation();
        let response: Value = serde_json::from_str(&run_in(
            r#"{"file_path":"src/main/resources/UserMapper.xml"}"#,
            Some(&ctx),
        ))
        .expect("valid JSON");
        assert_eq!(response["ok"], true, "{response}");
        assert_eq!(response["confidence"], "partial", "{response}");
        assert_eq!(
            response["data"]["issues"][0]["message_key"], KEY_INCLUDE_NOT_FOUND,
            "{response}"
        );
        assert_eq!(response["data"]["documents"], 1);
    }

    /// Both inputs at once is refused rather than silently preferring one: the
    /// caller would not know which text was checked.
    #[test]
    fn a_file_path_and_documents_together_are_refused() {
        let host = MockHost::install();
        host.set_project_root(Some("/project"));
        host.add_file(MAPPER_PATH, MAPPER);
        let ctx = host.invocation();
        let response: Value = serde_json::from_str(&run_in(
            r#"{"file_path":"src/main/resources/UserMapper.xml","documents":[{"path":"a.xml","text":"<mapper/>"}]}"#,
            Some(&ctx),
        ))
        .expect("valid JSON");
        assert_eq!(response["ok"], false, "{response}");
        assert_eq!(response["error"]["code"], "invalid_arguments");
    }

    /// A path outside the project (or a missing one) is the shared structured
    /// refusal, not a panic and not an empty success.
    #[test]
    fn a_refused_path_is_a_structured_failure() {
        let host = MockHost::install();
        host.set_project_root(Some("/project"));
        let ctx = host.invocation();
        for path in ["../outside.xml", "src/main/resources/Missing.xml"] {
            let response: Value =
                serde_json::from_str(&run_in(&format!(r#"{{"file_path":"{path}"}}"#), Some(&ctx)))
                    .expect("valid JSON");
            assert_eq!(response["ok"], false, "{path} -> {response}");
            assert_eq!(response["confidence"], "unresolved", "{path}");
        }
    }
}
