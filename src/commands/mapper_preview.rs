//! `mapper-preview`: the preview button on a mapper interface's method row (A-01).
//!
//! The IntelliJ edition draws one `MapperMethodPreviewLineMarkerProvider` icon per
//! mapper method and opens the SQL of that method on click, while the navigation
//! icon beside it jumps to the statement's source. This command is the preview
//! half of that pair: the gutter passes `<Mapper.java>@<byteOffset>` (the method
//! name's offset, the same anchor `mapper-goto` takes) and the command renders the
//! SQL the method runs instead of opening a second editor.
//!
//! ## Where the SQL comes from, in order
//!
//! | shape | source | rendered by |
//! | --- | --- | --- |
//! | the interface method has a `<select\|insert\|update\|delete id="…">` counterpart | the project's mapper XML statement | `preview-sql` with `<mapper.xml>#<namespace>.<id>` |
//! | `@Select` / `@Insert` / `@Update` / `@Delete` on the method | the annotation's string | `preview-sql` with `<Mapper.java>@<offset>` |
//! | a Wrapper chain in a `default` method | the chain | the same, which routes chains through `analyze::wrapper` |
//!
//! The XML statement wins: MyBatis resolves a statement id before an annotation,
//! so a method that has both is previewed from the XML — the file the user will
//! actually edit to change the SQL.
//!
//! Nothing is guessed. A method with neither a counterpart nor an annotation
//! reports that the mapper XML has not been indexed yet (the same
//! `nav.goto.not_indexed` box `mapper-goto` raises, with the same retry button),
//! never a silent no-op and never an empty preview.
//!
//! Rendering itself stays in [`crate::commands::preview_sql`]: this module only
//! decides *which* statement the method names and re-enters that command, so the
//! confidence model, the dialect and the preview shell are identical to every
//! other preview entry point.

use openidea_plugin::{Error, Invocation, NotificationAction, Position};

use crate::commands::common::{self, CliError};
use crate::commands::{mapper_goto, preview_sql};
use crate::i18n::t;
use crate::indexer::{self, JavaFacts};

/// Matches `[[contributes.commands]] id` in `plugin.toml`.
pub const ID: &str = "mapper-preview";

/// What the command accepts as `arg` (also the text of a missing-argument error).
pub const USAGE: &str = "<Mapper.java>@<byteOffset>";

/// Dispatch entry: a render says nothing on success (the preview surface is the
/// answer), a miss reports through the common failure path, and a counterpart
/// that is only still indexing also gets the retry button.
pub fn run(ctx: &Invocation, arg: Option<&str>) -> Result<Option<String>, Error> {
    match resolve(ctx, arg) {
        // Rendering stays `preview-sql`'s: this command only says which statement
        // the method names.
        Ok(target) => preview_sql::run(ctx, Some(&target)),
        Err(err) if err.key == mapper_goto::KEY_NOT_INDEXED => {
            let retry = NotificationAction::new(t("nav.goto.retry"), ID);
            let retry = match arg {
                Some(arg) => retry.argument(arg),
                None => retry,
            };
            common::report_with_actions(&err.key, &err.detail, std::slice::from_ref(&retry))
        }
        Err(err) => common::fail(err),
    }
}

/// Resolve the method the argument names into the `preview-sql` argument that
/// renders its SQL.
fn resolve(ctx: &Invocation, arg: Option<&str>) -> Result<String, CliError> {
    let raw = common::required_arg(arg).map_err(|error| {
        if error.key == common::KEY_MISSING_ARG {
            common::missing_arg(USAGE)
        } else {
            error
        }
    })?;
    let Some((path, offset)) = split_arg(raw) else {
        return Err(CliError::new(
            mapper_goto::KEY_UNRESOLVED,
            format!("`{raw}` is not `path.java@offset`; usage: {USAGE}"),
        ));
    };
    let java = common::read_file(ctx, &path)?;
    // The gutter scanned this same text to draw the icon, so the facts are cheap
    // and, like `mapper-goto`, the file itself is re-read: a preview never
    // renders from a position the document no longer has.
    let facts = indexer::index_java(&path, &java);
    let at = openidea_plugin::text::position(&java, offset);
    target_for(&path, &java, &facts, at, offset)
}

/// The `preview-sql` argument that renders this method's SQL.
///
/// `(path, offset)` come back from the same split the icon used, so the
/// annotation route names the exact anchor the annotation icon would have passed.
fn target_for(
    path: &str,
    java: &str,
    facts: &JavaFacts,
    at: Position,
    offset: usize,
) -> Result<String, CliError> {
    let Some(method) = facts
        .methods
        .iter()
        .find(|method| contains(&method.name.range, at))
    else {
        return Err(CliError::new(
            mapper_goto::KEY_UNRESOLVED,
            format!("{path}@{offset}: names neither the interface nor one of its methods"),
        ));
    };
    let Some(fqn) = facts.fqn.as_deref() else {
        return Err(CliError::new(
            mapper_goto::KEY_UNRESOLVED,
            format!("{path}@{offset}: the type is not recognised"),
        ));
    };
    // The statement the interface method runs, in the project's mapper XML. The
    // guard is dropped before `preview-sql` runs: that command indexes the
    // document it opens, and the two indexes share one process-wide lock.
    let statement = {
        let xml = indexer::xml_statements();
        xml.lookup(fqn, &method.name.name)
            .first()
            .map(|hit| (hit.file.clone(), hit.id.clone()))
    };
    if let Some((file, id)) = statement {
        return Ok(format!("{file}#{fqn}.{id}"));
    }
    // No XML counterpart: an annotation or a Wrapper chain is the method's own
    // SQL, and `preview-sql` resolves both from the same anchor offset.
    if !method.sql.is_empty() || java.contains("Wrapper") {
        return Ok(format!("{path}@{offset}"));
    }
    Err(CliError::new(
        mapper_goto::KEY_NOT_INDEXED,
        format!(
            "{path}@{offset}: no mapper XML declares `{fqn}.{}` and the method carries no annotation (the interface may still be indexing)",
            method.name.name
        ),
    ))
}

/// `path.java@<offset>`: the argument the method row's preview icon passes.
///
/// Mirrors `preview-sql`'s own split: the tail after the last `@` must be all
/// digits, so a path containing `@` still reads as a path.
fn split_arg(arg: &str) -> Option<(String, usize)> {
    let (path, offset) = arg.rsplit_once('@')?;
    let path = path.trim();
    let offset = offset.trim();
    if path.is_empty() || path.chars().any(char::is_whitespace) {
        return None;
    }
    if !path.to_ascii_lowercase().ends_with(".java") {
        return None;
    }
    if offset.is_empty() || !offset.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    Some((path.to_string(), offset.parse().ok()?))
}

fn contains(range: &openidea_plugin::Range, at: Position) -> bool {
    range.start <= at && at < range.end
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::commands::common;
    use crate::views::workbench;
    use openidea_plugin::mock::MockHost;

    const JAVA: &str = "package com.acme;\n\npublic interface UserMapper extends BaseMapper<User> {\n  User findById(Long id);\n\n  @Select(\"select * from t_user where id = #{id}\")\n  User annotated(Long id);\n}\n";
    const XML: &str = "<mapper namespace=\"com.acme.UserMapper\">\n  <select id=\"findById\">select * from t_user where id = #{id}</select>\n</mapper>\n";

    /// Indexes the pair and installs a host holding both files.
    fn setup() -> MockHost {
        let host = MockHost::install();
        indexer::clear_indexes();
        host.add_file("/project/UserMapper.java", JAVA);
        host.add_file("/project/UserMapper.xml", XML);
        indexer::index_source("/project/UserMapper.java", JAVA);
        indexer::index_source("/project/UserMapper.xml", XML);
        host
    }

    /// Runs the command and answers the preview model it produced, restoring the
    /// shared workbench store afterwards.
    fn render(host: &MockHost, arg: String) -> workbench::WorkbenchModel {
        let _store = workbench::test_store_lock();
        let previous = workbench::model();
        run(&host.invocation(), Some(&arg)).unwrap();
        let model = workbench::model();
        workbench::set_model(previous);
        workbench::note_page_tab();
        model
    }

    #[test]
    fn commands_mapper_preview_renders_the_xml_statement_of_a_method() {
        let _guard = crate::indexer::test_index_lock();
        let host = setup();
        let offset = JAVA.find("findById").unwrap();
        let model = render(&host, format!("/project/UserMapper.java@{offset}"));
        assert_eq!(model.source, "com.acme.UserMapper.findById");
        assert_eq!(model.confidence, "exact");
        assert!(model.sql.contains("from t_user"), "{:?}", model.sql);
        indexer::clear_indexes();
    }

    #[test]
    fn commands_mapper_preview_renders_an_annotated_method_without_xml() {
        let _guard = crate::indexer::test_index_lock();
        let host = setup();
        let offset = JAVA.find("annotated").unwrap();
        let model = render(&host, format!("/project/UserMapper.java@{offset}"));
        assert!(
            model.sql.contains("from t_user"),
            "the annotation's SQL: {:?}",
            model.sql
        );
        indexer::clear_indexes();
    }

    #[test]
    fn commands_mapper_preview_reports_a_method_with_no_sql_instead_of_rendering() {
        let _guard = crate::indexer::test_index_lock();
        let _notice = common::test_notice_lock();
        let host = MockHost::install();
        common::reset_notices();
        indexer::clear_indexes();
        host.add_file("/project/UserMapper.java", JAVA);
        let offset = JAVA.find("findById").unwrap();
        let err = run(
            &host.invocation(),
            Some(&format!("/project/UserMapper.java@{offset}")),
        )
        .unwrap_err();
        assert!(
            matches!(err, Error::Failed(ref text) if text.contains(mapper_goto::KEY_NOT_INDEXED)),
            "{err:?}"
        );
        assert!(
            host.output()[common::CHANNEL].contains("/project/UserMapper.java"),
            "the channel names the file and offset that failed"
        );
        let boxes = host.notifications_with_actions();
        assert_eq!(boxes.len(), 1, "a pending counterpart offers retry");
        assert_eq!(boxes[0].actions[0].command, ID);
        indexer::clear_indexes();
    }

    #[test]
    fn commands_mapper_preview_rejects_an_argument_it_cannot_read() {
        let _guard = common::test_notice_lock();
        let host = MockHost::install();
        common::reset_notices();
        let err = run(&host.invocation(), None).unwrap_err();
        assert!(matches!(err, Error::Failed(ref text) if text.contains(common::KEY_MISSING_ARG)));
        let err = run(&host.invocation(), Some("SELECT 1")).unwrap_err();
        assert!(
            matches!(err, Error::Failed(ref text) if text.contains(mapper_goto::KEY_UNRESOLVED))
        );
    }
}
