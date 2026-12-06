//! `mapper-goto`: the command behind the local navigation icons (T-D308 §1.C).
//!
//! The host draws the line markers it resolves from its own graph, and that
//! graph is only filled once the counterpart file has been indexed — tens of
//! seconds on a large project (`nav.localMarkers` clears those markers and draws
//! the icons from the plugin's own scan instead). This command is what the icon
//! does when clicked: resolve the pair through the in-process indexes and call
//! `host::open_location`.
//!
//! ## Argument matrix
//!
//! | argument | what it means |
//! | --- | --- |
//! | `<mapper.xml>#<namespace>` | the root `<mapper>` row → the interface type |
//! | `<mapper.xml>#<namespace>.<id>` | an `<select\|insert\|update\|delete>` row → the interface method |
//! | `<mapper.xml>#<id>` | the same, with the namespace read from the file |
//! | `<Mapper.java>@<offset>` | the interface type row or a method row → the XML file / statement |
//!
//! Nothing is guessed: an absent target reports that the counterpart is not
//! indexed yet (or that the position names nothing), never a silent no-op.

use openidea_plugin::{Error, Invocation, NotificationAction, Position, host};

use crate::commands::common::{self, CliError};
use crate::i18n::t;
use crate::indexer;

/// Matches `[[contributes.commands]] id` in `plugin.toml`.
pub const ID: &str = "mapper-goto";

/// What the command accepts as `arg` (also the text of a missing-argument error).
pub const USAGE: &str = "<mapper.xml>#<namespace>[.<statement>] | <Mapper.java>@<byteOffset>";

/// The counterpart file is not in the project index (yet). The indexer feeds it
/// on project open and on every change, so "later" is a real answer.
pub const KEY_NOT_INDEXED: &str = "nav.goto.not_indexed";

/// The position resolved to a document, but names neither the interface nor a
/// statement.
pub const KEY_UNRESOLVED: &str = "nav.goto.unresolved";

/// Dispatch entry: a hit jumps and says nothing (the editor is the surface); a
/// miss raises the common failure notification, and a counterpart that is only
/// still indexing also gets a retry button (clicking again is what the user
/// would do anyway).
pub fn run(ctx: &Invocation, arg: Option<&str>) -> Result<Option<String>, Error> {
    match go_to(ctx, arg) {
        Ok(()) => Ok(None),
        Err(err) if err.key == KEY_NOT_INDEXED => {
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

fn go_to(ctx: &Invocation, arg: Option<&str>) -> Result<(), CliError> {
    let raw = common::required_arg(arg).map_err(|error| {
        if error.key == common::KEY_MISSING_ARG {
            common::missing_arg(USAGE)
        } else {
            error
        }
    })?;
    if let Some((path, offset)) = split_java_arg(raw) {
        return from_java(ctx, &path, offset);
    }
    if let Some((path, reference)) = split_xml_arg(raw) {
        return from_xml(ctx, &path, &reference);
    }
    Err(CliError::new(
        KEY_UNRESOLVED,
        format!("`{raw}` is not `path#statement` or `path@offset`; usage: {USAGE}"),
    ))
}

/// `path.java@<offset>`: the argument a Java navigation icon passes.
fn split_java_arg(arg: &str) -> Option<(String, usize)> {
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

/// `path.xml#<reference>`: the argument an XML navigation icon passes.
fn split_xml_arg(arg: &str) -> Option<(String, String)> {
    let (path, reference) = arg.rsplit_once('#')?;
    let path = path.trim().strip_prefix('@').unwrap_or(path.trim());
    let reference = reference.trim();
    if path.is_empty() || reference.is_empty() || path.chars().any(char::is_whitespace) {
        return None;
    }
    if !path.to_ascii_lowercase().ends_with(".xml") {
        return None;
    }
    Some((path.to_string(), reference.to_string()))
}

/// The XML side: a statement id (bare or qualified) jumps to the interface
/// method, the root namespace to the interface type.
fn from_xml(ctx: &Invocation, path: &str, reference: &str) -> Result<(), CliError> {
    let text = common::read_file(ctx, path)?;
    let facts = indexer::index_xml(path, &text);
    let namespace = facts.namespace.as_ref().map(|named| named.name.as_str());

    // The root row: the icon on `<mapper namespace>`.
    if namespace == Some(reference) {
        return jump_to_class(ctx, reference, path);
    }
    // `namespace.id`, with the namespace the file declares: stripping the known
    // prefix keeps an id that itself contains a dot intact.
    if let Some(namespace) = namespace
        && let Some(id) = reference.strip_prefix(&format!("{namespace}."))
        && !id.is_empty()
    {
        return jump_to_method(ctx, namespace, id, path);
    }
    // A bare id that the file declares: the file's namespace decides.
    if let Some(namespace) = namespace
        && facts
            .statements
            .iter()
            .any(|statement| statement.id.as_ref().is_some_and(|id| id.name == reference))
    {
        return jump_to_method(ctx, namespace, reference, path);
    }
    // `namespace.id` from anywhere (a qualified id may name another mapper's
    // statement).
    if let Some((qualified, id)) = reference.rsplit_once('.')
        && !qualified.is_empty()
        && !id.is_empty()
    {
        return jump_to_method(ctx, qualified, id, path);
    }
    // A bare id the document does not declare: its own namespace is the only
    // reading left, and an empty answer is honest.
    match namespace {
        Some(namespace) => jump_to_method(ctx, namespace, reference, path),
        None => Err(CliError::new(KEY_UNRESOLVED, not_indexed(path, reference))),
    }
}

fn not_indexed(path: &str, reference: &str) -> String {
    format!("{path}: no interface method for `{reference}` is indexed yet")
}

/// Jump to the type `namespace` names.
///
/// A miss in the process index is retried once from disk: the host's document
/// feed is bounded (20,000 files) and can arrive incomplete after a restart, so
/// "the index has no such type" is not the same as "the project has no such
/// type" (see [`indexer::locate`]).
fn jump_to_class(ctx: &Invocation, namespace: &str, source: &str) -> Result<(), CliError> {
    if let Some((file, line, character)) = class_location(namespace) {
        return open(&file, line, character);
    }
    if indexer::locate::ensure_java(ctx, namespace, source)
        && let Some((file, line, character)) = class_location(namespace)
    {
        return open(&file, line, character);
    }
    Err(CliError::new(
        KEY_NOT_INDEXED,
        format!("{source}: the interface `{namespace}` is not indexed yet"),
    ))
}

/// Where the type `namespace` is declared, if the index answers.
fn class_location(namespace: &str) -> Option<(String, u32, u32)> {
    let java = indexer::java_methods();
    let hit = java
        .class_location(namespace)
        .first()
        .map(|location| (location.file.clone(), location.line, location.character));
    drop(java);
    hit
}

/// Jump to the interface method `namespace#id` names.
///
/// Same one-shot retry as [`jump_to_class`]: the interface is read from disk when
/// the host's feed left it out.
fn jump_to_method(
    ctx: &Invocation,
    namespace: &str,
    id: &str,
    source: &str,
) -> Result<(), CliError> {
    if let Some((file, line, character)) = method_location(namespace, id) {
        return open(&file, line, character);
    }
    if indexer::locate::ensure_java(ctx, namespace, source)
        && let Some((file, line, character)) = method_location(namespace, id)
    {
        return open(&file, line, character);
    }
    Err(CliError::new(
        KEY_NOT_INDEXED,
        format!(
            "{source}: `{namespace}#{id}` has no indexed method yet (the interface may still be indexing)"
        ),
    ))
}

/// Where the method `namespace#id` is declared, if the index answers.
fn method_location(namespace: &str, id: &str) -> Option<(String, u32, u32)> {
    let java = indexer::java_methods();
    let hit = java
        .resolve_statement(namespace, id)
        .first()
        .map(|location| (location.file.clone(), location.line, location.character));
    drop(java);
    hit
}

/// The Java side: the interface type row jumps to the mapper XML file, a method
/// row to the statement that implements it.
fn from_java(ctx: &Invocation, path: &str, offset: usize) -> Result<(), CliError> {
    let text = common::read_file(ctx, path)?;
    let facts = indexer::index_java(path, &text);
    let at = openidea_plugin::text::position(&text, offset);
    if let Some(type_name) = &facts.type_name
        && contains(&type_name.range, at)
        && let Some(fqn) = facts.fqn.as_deref()
    {
        return open(&mapper_xml(ctx, fqn, path)?, 0, 0);
    }
    let Some(fqn) = facts.fqn.as_deref() else {
        return Err(CliError::new(
            KEY_UNRESOLVED,
            format!("{path}@{offset}: the type is not recognised"),
        ));
    };
    let method = facts
        .methods
        .iter()
        .find(|method| contains(&method.name.range, at));
    let Some(method) = method else {
        return Err(CliError::new(
            KEY_UNRESOLVED,
            format!("{path}@{offset}: names neither the interface nor one of its methods"),
        ));
    };
    if let Some((file, line, character)) = statement_location(fqn, &method.name.name) {
        return open(&file, line, character);
    }
    if indexer::locate::ensure_xml(ctx, fqn, path)
        && let Some((file, line, character)) = statement_location(fqn, &method.name.name)
    {
        return open(&file, line, character);
    }
    Err(CliError::new(
        KEY_NOT_INDEXED,
        format!(
            "{path}@{offset}: no mapper XML declares `{fqn}.{}` yet",
            method.name.name
        ),
    ))
}

/// The mapper XML file that declares `fqn`, read from disk when the host's feed
/// left it out (the same one-shot retry [`jump_to_class`] does for the other
/// direction).
fn mapper_xml(ctx: &Invocation, fqn: &str, source: &str) -> Result<String, CliError> {
    if let Some(file) = declaring_xml(fqn) {
        return Ok(file);
    }
    if indexer::locate::ensure_xml(ctx, fqn, source)
        && let Some(file) = declaring_xml(fqn)
    {
        return Ok(file);
    }
    Err(CliError::new(
        KEY_NOT_INDEXED,
        format!("{source}: no mapper XML declares `{fqn}` yet"),
    ))
}

/// The first indexed mapper XML declaring `fqn`, if any.
fn declaring_xml(fqn: &str) -> Option<String> {
    let xml = indexer::xml_statements();
    let hit = xml
        .files_for_namespace(fqn)
        .first()
        .map(|file| file.to_string());
    drop(xml);
    hit
}

/// Where the statement `fqn#id` is declared, if the index answers.
fn statement_location(fqn: &str, id: &str) -> Option<(String, u32, u32)> {
    let xml = indexer::xml_statements();
    let hit = xml
        .lookup(fqn, id)
        .first()
        .map(|location| (location.file.clone(), location.line, location.character));
    drop(xml);
    hit
}

fn contains(range: &openidea_plugin::Range, at: Position) -> bool {
    range.start <= at && at < range.end
}

/// Opens `path` at a 0-based line and UTF-16 column.
fn open(path: &str, line: u32, character: u32) -> Result<(), CliError> {
    host::open_location(path, line, character).map_err(|error| {
        CliError::new(
            common::KEY_FILE_UNREADABLE,
            format!("{path}:{line}:{character}: {error}"),
        )
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use openidea_plugin::mock::MockHost;
    use openidea_plugin::{Location, NotificationLevel, Range, SymbolInfo};

    const JAVA: &str = "package com.acme;\n\npublic interface UserMapper {\n  User findById(Long id);\n  int ping();\n}\n";
    const XML: &str = "<mapper namespace=\"com.acme.UserMapper\">\n  <select id=\"findById\">select 1</select>\n</mapper>\n";

    fn index_pair() {
        indexer::clear_indexes();
        indexer::index_source("/project/mapper/UserMapper.java", JAVA);
        indexer::index_source("/project/mapper/UserMapper.xml", XML);
    }

    #[test]
    fn commands_mapper_goto_xml_statement_opens_the_interface_method() {
        let _guard = crate::views::test_state_lock();
        let host = MockHost::install();
        index_pair();
        host.add_file("/project/mapper/UserMapper.xml", XML);

        run(
            &host.invocation(),
            Some("/project/mapper/UserMapper.xml#com.acme.UserMapper.findById"),
        )
        .unwrap();
        assert_eq!(
            host.opened_locations(),
            [("/project/mapper/UserMapper.java".to_string(), 3, 7)],
            "the method row, and the caret on the name (not the line start)"
        );
        assert!(
            !host.output().contains_key(common::CHANNEL),
            "a hit says nothing"
        );
        indexer::clear_indexes();
    }

    #[test]
    fn commands_mapper_goto_xml_root_opens_the_interface_type() {
        let _guard = crate::views::test_state_lock();
        let host = MockHost::install();
        index_pair();
        host.add_file("/project/mapper/UserMapper.xml", XML);
        run(
            &host.invocation(),
            Some("/project/mapper/UserMapper.xml#com.acme.UserMapper"),
        )
        .unwrap();
        assert_eq!(
            host.opened_locations(),
            [("/project/mapper/UserMapper.java".to_string(), 2, 17)]
        );
        indexer::clear_indexes();
    }

    #[test]
    fn commands_mapper_goto_java_method_opens_the_xml_statement() {
        let _guard = crate::views::test_state_lock();
        let host = MockHost::install();
        index_pair();
        host.add_file("/project/mapper/UserMapper.java", JAVA);
        let offset = JAVA.find("findById").unwrap();
        run(
            &host.invocation(),
            Some(&format!("/project/mapper/UserMapper.java@{offset}")),
        )
        .unwrap();
        assert_eq!(
            host.opened_locations(),
            [("/project/mapper/UserMapper.xml".to_string(), 1, 14)]
        );
        indexer::clear_indexes();
    }

    #[test]
    fn commands_mapper_goto_java_type_opens_the_mapper_file() {
        let _guard = crate::views::test_state_lock();
        let host = MockHost::install();
        index_pair();
        host.add_file("/project/mapper/UserMapper.java", JAVA);
        let offset = JAVA.find("UserMapper {").unwrap();
        run(
            &host.invocation(),
            Some(&format!("/project/mapper/UserMapper.java@{offset}")),
        )
        .unwrap();
        assert_eq!(
            host.opened_locations(),
            [("/project/mapper/UserMapper.xml".to_string(), 0, 0)]
        );
        indexer::clear_indexes();
    }

    #[test]
    fn commands_mapper_goto_reports_an_unindexed_counterpart_instead_of_silence() {
        let _guard = crate::views::test_state_lock();
        let host = MockHost::install();
        common::reset_notices();
        indexer::clear_indexes();
        host.add_file("/project/mapper/UserMapper.xml", XML);
        let arg = "/project/mapper/UserMapper.xml#com.acme.UserMapper.findById";
        let err = run(&host.invocation(), Some(arg)).unwrap_err();
        assert!(
            matches!(err, Error::Failed(ref text) if text.contains(KEY_NOT_INDEXED)),
            "{err:?}"
        );

        let output = &host.output()[common::CHANNEL];
        assert!(
            output.contains(KEY_NOT_INDEXED),
            "the channel keeps the stable key for whoever reads it later: {output}"
        );
        assert!(
            output.contains("/project/mapper/UserMapper.xml"),
            "and the path and target that failed: {output}"
        );

        let boxes = host.notifications_with_actions();
        assert_eq!(boxes.len(), 1, "one box answers the click");
        assert_eq!(boxes[0].notification.level, NotificationLevel::Warning);
        assert_eq!(boxes[0].notification.title, t("nav.goto.pending.title"));
        assert_eq!(
            boxes[0].actions.len(),
            1,
            "a pending counterpart offers retry"
        );
        assert_eq!(boxes[0].actions[0].label, t("nav.goto.retry"));
        assert_eq!(boxes[0].actions[0].command, ID);
        assert_eq!(boxes[0].actions[0].argument.as_deref(), Some(arg));
        assert_eq!(
            host.notifications().len(),
            1,
            "the box is raised once, through the action form"
        );
        indexer::clear_indexes();
    }

    #[test]
    fn commands_mapper_goto_repeats_the_box_only_once_within_the_throttle() {
        let _guard = crate::views::test_state_lock();
        let host = MockHost::install();
        common::reset_notices();
        indexer::clear_indexes();
        host.add_file("/project/mapper/UserMapper.xml", XML);
        let arg = "/project/mapper/UserMapper.xml#com.acme.UserMapper.findById";
        for _ in 0..3 {
            run(&host.invocation(), Some(arg)).unwrap_err();
        }
        assert_eq!(
            host.notifications_with_actions().len(),
            1,
            "holding the icon does not stack the same box"
        );
        assert_eq!(
            host.notifications().len(),
            1,
            "and the box itself is single"
        );
        assert!(
            host.output()[common::CHANNEL].contains("/project/mapper/UserMapper.xml"),
            "the channel is still written on every attempt"
        );
        indexer::clear_indexes();
    }

    /// The layout a Maven module uses, so the derived-path tier answers without
    /// the glob or search tiers.
    const MODULE_JAVA: &str = "/project/demo/src/main/java/com/acme/UserMapper.java";
    const MODULE_XML: &str = "/project/demo/src/main/resources/mapper/UserMapper.xml";

    /// A restarted IDE: the host has not fed the project to the indexer, so both
    /// location indexes are empty while the files are on disk.
    fn restarted(host: &MockHost) {
        indexer::clear_indexes();
        host.add_file(MODULE_JAVA, JAVA);
        host.add_file(MODULE_XML, XML);
    }

    #[test]
    fn commands_mapper_goto_reads_an_unfed_interface_from_disk_on_the_xml_side() {
        let _guard = crate::views::test_state_lock();
        let host = MockHost::install();
        restarted(&host);
        assert_eq!(
            indexer::index_stats().java_files,
            0,
            "the premise: nothing is indexed before the click"
        );

        run(
            &host.invocation(),
            Some(&format!("{MODULE_XML}#com.acme.UserMapper.findById")),
        )
        .unwrap();
        assert_eq!(
            host.opened_locations(),
            [(MODULE_JAVA.to_string(), 3, 7)],
            "the counterpart was read from disk and the jump landed on the method"
        );
        assert_eq!(
            indexer::index_stats().java_files,
            1,
            "and it stays indexed, so the next click is a plain lookup"
        );
        indexer::clear_indexes();
    }

    /// What a JDT outline of [`JAVA`] answers, flattened the way the host
    /// flattens it: the interface first, then its members with `container`.
    fn mapper_outline() -> Vec<SymbolInfo> {
        let at = |line: u32, ch: u32, len: usize| {
            let start = Position::new(line, ch);
            Location {
                path: MODULE_JAVA.to_string(),
                range: Range::new(start, Position::new(line, ch + len as u32)),
            }
        };
        vec![
            SymbolInfo {
                name: "UserMapper".into(),
                kind: "interface".into(),
                container: None,
                location: at(2, 17, "UserMapper".len()),
            },
            SymbolInfo {
                name: "findById".into(),
                kind: "method".into(),
                container: Some("UserMapper".into()),
                location: at(3, 7, "findById".len()),
            },
            SymbolInfo {
                name: "ping".into(),
                kind: "method".into(),
                container: Some("UserMapper".into()),
                location: at(4, 6, "ping".len()),
            },
        ]
    }

    /// Lane L2 (`code.semantics`, plugin API 1.21): the interface's own symbols
    /// answer the XML→Java jump, so the file is never read from disk.
    ///
    /// The interface is deliberately **not** on the mock's disk: the disk pass
    /// has nothing to read here, so a green jump can only have come from
    /// `lsp_document_symbols`. `documents` is the same counter `sqlv_index_stats`
    /// reports — it stays at 0 because no document was fed into the index from
    /// disk.
    #[test]
    fn commands_mapper_goto_asks_the_language_server_before_reading_disk() {
        let _guard = crate::views::test_state_lock();
        let host = MockHost::install();
        indexer::clear_indexes();
        host.add_file(MODULE_XML, XML);
        host.set_lsp_document_symbols("/project", MODULE_JAVA, mapper_outline());
        assert_eq!(
            indexer::index_stats().java_files,
            0,
            "the premise: the host never fed the interface, so the index is empty"
        );

        run(
            &host.invocation(),
            Some(&format!("{MODULE_XML}#com.acme.UserMapper.findById")),
        )
        .unwrap();
        assert_eq!(
            host.opened_locations(),
            [(MODULE_JAVA.to_string(), 3, 7)],
            "the language server's outline answered, and the caret is on the name"
        );
        assert_eq!(
            indexer::index_stats().documents,
            0,
            "no document was read from disk into the index (sqlv_index_stats documents)"
        );
        assert_eq!(
            indexer::index_stats().java_files,
            1,
            "the answer is entered in the index, so the next click is a plain lookup"
        );
        indexer::clear_indexes();
    }

    /// The same jump with `code.semantics` refused: the tier is unavailable and
    /// the disk pass answers exactly as it did before API 1.21.
    #[test]
    fn commands_mapper_goto_still_reads_disk_when_code_semantics_is_refused() {
        let _guard = crate::views::test_state_lock();
        let host = MockHost::install().with_capabilities(&["project.read", "events", "storage"]);
        restarted(&host);
        host.set_lsp_document_symbols("/project", MODULE_JAVA, mapper_outline());

        run(
            &host.invocation(),
            Some(&format!("{MODULE_XML}#com.acme.UserMapper.findById")),
        )
        .unwrap();
        assert_eq!(
            host.opened_locations(),
            [(MODULE_JAVA.to_string(), 3, 7)],
            "a refused grant must not change where the jump lands"
        );
        assert_eq!(
            indexer::index_stats().documents,
            1,
            "the disk pass read the interface, as before"
        );
        indexer::clear_indexes();
    }

    /// The same jump on an untrusted project: `code.semantics` only answers a
    /// trusted one, so the disk pass takes over — unchanged.
    #[test]
    fn commands_mapper_goto_still_reads_disk_when_the_project_is_not_trusted() {
        let _guard = crate::views::test_state_lock();
        let host = MockHost::install();
        restarted(&host);
        host.set_lsp_document_symbols("/project", MODULE_JAVA, mapper_outline());
        host.set_restricted(true);

        run(
            &host.invocation(),
            Some(&format!("{MODULE_XML}#com.acme.UserMapper.findById")),
        )
        .unwrap();
        assert_eq!(
            host.opened_locations(),
            [(MODULE_JAVA.to_string(), 3, 7)],
            "an untrusted project still navigates, through the disk pass"
        );
        assert_eq!(indexer::index_stats().documents, 1);
        indexer::clear_indexes();
    }

    #[test]
    fn commands_mapper_goto_reads_an_unfed_mapper_xml_from_disk_on_the_java_side() {
        let _guard = crate::views::test_state_lock();
        let host = MockHost::install();
        restarted(&host);
        assert_eq!(indexer::index_stats().xml_files, 0, "the premise");

        let offset = JAVA.find("findById").unwrap();
        run(&host.invocation(), Some(&format!("{MODULE_JAVA}@{offset}"))).unwrap();
        assert_eq!(
            host.opened_locations(),
            [(MODULE_XML.to_string(), 1, 14)],
            "the mapper XML was read from disk and the jump landed on the statement"
        );
        indexer::clear_indexes();
    }

    #[test]
    fn commands_mapper_goto_still_reports_a_counterpart_the_project_does_not_hold() {
        let _guard = crate::views::test_state_lock();
        let host = MockHost::install();
        common::reset_notices();
        // The XML is on disk, the interface is not: reading from disk cannot
        // invent it, so the honest answer is still "not indexed".
        indexer::clear_indexes();
        host.add_file(MODULE_XML, XML);
        let arg = format!("{MODULE_XML}#com.acme.UserMapper.findById");
        let err = run(&host.invocation(), Some(&arg)).unwrap_err();
        assert!(
            matches!(err, Error::Failed(ref text) if text.contains(KEY_NOT_INDEXED)),
            "{err:?}"
        );
        assert_eq!(
            host.opened_locations(),
            Vec::<(String, u32, u32)>::new(),
            "a miss opens nothing"
        );
        indexer::clear_indexes();
    }

    #[test]
    fn commands_mapper_goto_rejects_an_argument_it_cannot_read() {
        let _guard = crate::views::test_state_lock();
        let host = MockHost::install();
        common::reset_notices();
        let err = run(&host.invocation(), None).unwrap_err();
        assert!(matches!(err, Error::Failed(ref text) if text.contains(common::KEY_MISSING_ARG)));
        let err = run(&host.invocation(), Some("SELECT 1")).unwrap_err();
        assert!(matches!(err, Error::Failed(ref text) if text.contains(KEY_UNRESOLVED)));
        assert_eq!(
            host.notifications().len(),
            2,
            "each miss raises its own box"
        );
        assert_eq!(host.notifications()[1].level, NotificationLevel::Error);
        assert!(
            host.notifications_with_actions().is_empty(),
            "an argument that names nothing has nothing to retry"
        );
    }
}
