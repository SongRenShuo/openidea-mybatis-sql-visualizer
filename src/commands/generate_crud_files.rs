//! `generate-crud-files`: MyBatis-Plus source files for the tables the user
//! right-clicked in the Database tool window (F26, API 1.20 + `project.write`).
//!
//! `describe-table` reads one table's structure and prints it; this command
//! takes the same selection one step further and writes the three files a
//! MyBatis-Plus project needs for it: the entity (`@TableName` / `@TableId` /
//! `@TableField`), the `BaseMapper` interface and the mapper XML (`namespace`,
//! `resultMap`, `Base_Column_List`). It sits on the same
//! `database.table.context` menu point, so its argument is the host's
//! `{"tables": […]}` JSON — parsed by [`describe_table::parse_selection`], the
//! one parser both commands share.
//!
//! ## The five rules this command is built around
//!
//! 1. **Nothing is overwritten.** `Project::write_file` *replaces* a file, so
//!    every path is asked about with `Project::exists` first; an existing file
//!    is reported as `skipped-existing` and left exactly as it was. There is no
//!    `--force` in this build.
//! 2. **Nothing is guessed.** A column type with no Java mapping becomes
//!    `String` and says `unmapped: <type>` in the field's javadoc; a table with
//!    no primary key (or with several) gets no `@TableId` and a note; an empty
//!    `gen.java.package` refuses the whole run instead of inventing a package.
//! 3. **A refused grant degrades, it does not half-write.** `project.write` is a
//!    high-risk optional capability, so a refusal is likely. The first write
//!    attempt is the first file of the run, which is why a refusal means *no*
//!    file was written: the loop stops writing and prints every file's content
//!    to the Output tab instead, with the notification button that opens the
//!    permissions page.
//! 4. **Other people's files are not touched.** Paths are built only from the
//!    three configured roots plus the package path; nothing is deleted and
//!    nothing outside those roots is written.
//! 5. **A path cannot leave the project.** A root that is absolute or climbs out
//!    (`..`) is refused before the first host call, and every composed path is
//!    resolved against `Project::root` and refused if it would land outside it.
//!
//! ## Path semantics (`Project::write_file`)
//!
//! The SDK documents the argument as "absolute or root-relative", creates the
//! missing parent directories, keeps the file's encoding and BOM (a new file is
//! UTF-8), refuses paths that leave the root, and fails with
//! [`Error::Invalid`] when an editor holds unsaved changes for the file
//! (`sdk/rust/openidea-plugin/src/host.rs`, `Project::write_file`; the WIT side
//! is `workspace.write-file`). This command passes the **absolute** path it
//! resolved itself, so the file named in the summary is the file that was
//! written, and relies on the host only for creating the directories.
//!
//! ## What it does not generate
//!
//! No `Service`, no `Controller`, no DTO, no Wrapper code, no `<select>`
//! statements: the primary-key strategy is not something this command knows, so
//! a `selectById` would be a guess. The mapper XML carries the result map and
//! the column list only.

use std::fmt::Write as _;

use openidea_plugin::{DatabaseColumn, DatabaseTableSchema, Error, Invocation, Project};

use crate::commands::common::{self, CliError};
use crate::commands::describe_table::{self, TableSelection};
use crate::i18n::t;
use crate::settings;

/// Matches `[[contributes.commands]] id` in `plugin.toml`.
pub const ID: &str = "generate-crud-files";

/// What the command accepts as `arg`: the same selection `describe-table` gets.
pub const USAGE: &str =
    r#"{"tables":[{"sourceId":"pg:inventory","schema":"public","table":"users"}]}"#;

/// The package name is empty, so the run is refused before any host call.
pub const KEY_PACKAGE_EMPTY: &str = "crud.file.error.package_empty";
/// The package name is not a Java package name.
pub const KEY_PACKAGE_INVALID: &str = "crud.file.error.package_invalid";
/// One of the three configured roots is empty.
pub const KEY_DIR_EMPTY: &str = "crud.file.error.dir_empty";
/// One of the three configured roots is absolute or climbs out of the project.
pub const KEY_DIR_OUTSIDE: &str = "crud.file.error.dir_outside";
/// The composed path would land outside the project root.
pub const KEY_PATH_OUTSIDE: &str = "crud.file.error.path_outside";
/// The table name yields no Java class name.
pub const KEY_NAME_INVALID: &str = "crud.file.error.name_invalid";
/// `Project::write_file` failed for a reason other than a refused grant.
pub const KEY_WRITE_FAILED: &str = "crud.file.error.write_failed";
/// `Project::exists` failed, so "does this file exist" could not be answered.
pub const KEY_EXISTS_FAILED: &str = "crud.file.error.exists_failed";
/// The host refused `project.write`: nothing was written, the content is printed.
pub const KEY_REFUSED: &str = "crud.file.refused";
/// The table reports no primary-key column, so no `@TableId` is generated.
pub const KEY_NO_PRIMARY_KEY: &str = "crud.file.note.no_primary_key";
/// Several primary-key columns: MyBatis-Plus has one `@TableId`, so none is written.
pub const KEY_COMPOSITE_PRIMARY_KEY: &str = "crud.file.note.composite_primary_key";
/// A column type with no Java mapping; the field is `String` and says so.
pub const KEY_UNMAPPED: &str = "crud.file.note.unmapped";
/// A column name with no Java identifier characters, so the field is renamed.
pub const KEY_COLUMN_RENAMED: &str = "crud.file.note.column_renamed";
/// The source reported no columns, so there is nothing to generate.
pub const KEY_NO_COLUMNS: &str = "crud.file.note.no_columns";
/// Some of the selected tables failed; the rest still produced their files.
pub const KEY_PARTIAL: &str = "crud.file.note.partial";
/// The selection was longer than one command can read.
pub const KEY_CAPPED: &str = "crud.file.note.capped";
/// The one sentence about not overwriting that heads every run.
pub const KEY_NEVER_OVERWRITES: &str = "crud.file.header.never_overwrites";

/// The three files one table turns into, in the order they are reported.
const ENTITY: &str = ".java";
const MAPPER: &str = "Mapper.java";
const MAPPER_XML: &str = "Mapper.xml";

/// The status tokens of the per-file summary lines. They are the command's
/// machine-readable vocabulary, deliberately not localised: the summary is what
/// a user diffs against their working tree.
const CREATED: &str = "created";
const SKIPPED: &str = "skipped-existing";
const REFUSED: &str = "refused";
const FAILED: &str = "failed";

/// Width of the status column, so the paths line up under each other.
const STATUS_WIDTH: usize = 16;

/// Dispatch entry.
pub fn run(ctx: &Invocation, arg: Option<&str>) -> Result<Option<String>, Error> {
    match generate(ctx, arg) {
        Ok(report) => {
            common::emit_showing(&report.text)?;
            if let Some(capability) = report.refused {
                // Rule 3: the content is already in the tab, so the box only
                // has to say where the grant is changed.
                common::notify_denied(&format!("{} ({capability})", t(KEY_REFUSED)));
            }
            Ok(None)
        }
        Err(err) => common::fail(err),
    }
}

/// What one run produced.
struct Report {
    /// The text for the Output tab: the summary plus, on a refused grant, the
    /// content of every file that was not written.
    text: String,
    /// The capability the host refused, when a write was refused.
    refused: Option<String>,
}

fn generate(ctx: &Invocation, arg: Option<&str>) -> Result<Report, CliError> {
    let tables = describe_table::parse_selection(ctx, arg)?;
    // Settings and paths are settled before the first host call: a refusal here
    // must not leave a half-generated selection behind.
    let layout = Layout::read()?;
    let project = common::project(ctx)?;
    let root = project
        .root()
        .map_err(|error| CliError::new(common::KEY_NO_PROJECT, error.to_string()))?;
    let root = root.trim_end_matches(['/', '\\']).replace('\\', "/");

    let total = tables.len();
    let (tables, dropped) = describe_table::within_cap(&tables);
    let mut text = String::new();
    header(&mut text, tables.len(), total, dropped, &layout, &root);

    let mut refused: Option<String> = None;
    let mut handled = 0usize;
    let mut failures = 0usize;
    let mut first_failure: Option<CliError> = None;

    for (index, table) in tables.iter().enumerate() {
        text.push('\n');
        let class = class_name(&table.table, &layout.table_prefix);
        let _ = writeln!(
            text,
            "-- [{}/{}] {} → {}",
            index + 1,
            tables.len(),
            table.label(),
            if class.is_empty() { "?" } else { &class }
        );
        let schema = match project.database_table_schema(&table.reference()) {
            Ok(schema) => schema,
            Err(error) => {
                failures += 1;
                let _ = writeln!(
                    text,
                    "{FAILED:<STATUS_WIDTH$}  -- [{}]: {error}",
                    describe_table::UNAVAILABLE_KEY
                );
                first_failure
                    .get_or_insert_with(|| describe_table::unavailable(&table.label(), &error));
                continue;
            }
        };
        let (files, notes) = match files_for(&layout, &root, &class, table, &schema) {
            Ok(pair) => pair,
            Err(err) => {
                failures += 1;
                let _ = writeln!(
                    text,
                    "{FAILED:<STATUS_WIDTH$}  -- [{}]: {}",
                    err.key, err.detail
                );
                first_failure.get_or_insert(err);
                continue;
            }
        };
        for (key, detail) in notes {
            let sentence = t(key);
            if detail.is_empty() {
                let _ = writeln!(text, "-- note [{key}] {sentence}");
            } else {
                let _ = writeln!(text, "-- note [{key}] {sentence}: {detail}");
            }
        }
        for file in files {
            match write(&project, &file, &mut refused) {
                Ok(()) => {
                    handled += 1;
                    let _ = writeln!(text, "{CREATED:<STATUS_WIDTH$}  {}", file.path);
                }
                Err(Status::Skipped) => {
                    handled += 1;
                    let _ = writeln!(text, "{SKIPPED:<STATUS_WIDTH$}  {}", file.path);
                }
                Err(Status::Refused) => {
                    // Rule 3: print the content the user would have got.
                    let _ = writeln!(text, "{REFUSED:<STATUS_WIDTH$}  {}", file.path);
                    append_content(&mut text, &file);
                }
                Err(Status::Failed(key, detail)) => {
                    failures += 1;
                    let _ = writeln!(
                        text,
                        "{FAILED:<STATUS_WIDTH$}  {} -- [{key}]: {detail}",
                        file.path
                    );
                    first_failure.get_or_insert(CliError::new(key, detail));
                }
            }
        }
    }

    // Nothing at all was produced: the run is a failure, and the first failure
    // carries the reason (with the grant button when a capability was refused).
    if handled == 0
        && let Some(err) = first_failure
    {
        return Err(err);
    }
    if failures > 0 {
        let _ = writeln!(
            text,
            "\n-- note [{KEY_PARTIAL}] {} ({failures}/{} tables)",
            t(KEY_PARTIAL),
            tables.len()
        );
    }
    Ok(Report { text, refused })
}

/// Why a file was not created. `Ok(())` is [`CREATED`].
enum Status {
    /// The path already exists and was left alone (rule 1).
    Skipped,
    /// The host refused the write (rule 3).
    Refused,
    /// The host failed the call: a message key and its detail.
    Failed(&'static str, String),
}

/// Create one file, or say why not. `refused` carries a refusal across files
/// and tables, so nothing is written once the grant is known to be missing.
fn write(
    project: &Project,
    file: &GeneratedFile,
    refused: &mut Option<String>,
) -> Result<(), Status> {
    if refused.is_some() {
        return Err(Status::Refused);
    }
    match project.exists(&file.path) {
        Ok(true) => return Err(Status::Skipped),
        Ok(false) => {}
        Err(Error::Denied(capability)) => {
            *refused = Some(capability);
            return Err(Status::Refused);
        }
        Err(error) => {
            return Err(Status::Failed(
                KEY_EXISTS_FAILED,
                format!("{}: {error}", file.path),
            ));
        }
    }
    match project.write_file(&file.path, &file.content) {
        Ok(()) => Ok(()),
        Err(Error::Denied(capability)) => {
            *refused = Some(capability);
            Err(Status::Refused)
        }
        Err(error) => Err(Status::Failed(
            KEY_WRITE_FAILED,
            format!("{}: {error}", file.path),
        )),
    }
}

/// The run's heading: what is being generated, where, and the one rule that
/// decides whether a path is touched at all.
fn header(
    text: &mut String,
    shown: usize,
    total: usize,
    dropped: usize,
    layout: &Layout,
    root: &str,
) {
    let _ = writeln!(
        text,
        "-- generate-crud-files: {shown} {}",
        if shown == 1 { "table" } else { "tables" }
    );
    let _ = writeln!(
        text,
        "-- package {} | entity {} | mapper {} | xml {} | table prefix {}",
        layout.package,
        layout.entity_dir,
        layout.mapper_dir,
        layout.xml_dir,
        if layout.table_prefix.is_empty() {
            "(none)"
        } else {
            &layout.table_prefix
        }
    );
    let _ = writeln!(text, "-- project {root}");
    let _ = writeln!(
        text,
        "-- [{KEY_NEVER_OVERWRITES}] {}",
        t(KEY_NEVER_OVERWRITES)
    );
    if dropped > 0 {
        let _ = writeln!(
            text,
            "-- note [{KEY_CAPPED}]: {total} tables selected, {dropped} not attempted \
             ({} per run)",
            describe_table::MAX_ENTRIES
        );
    }
}

/// The content of a file that was not written, in a copy-pasteable block.
fn append_content(text: &mut String, file: &GeneratedFile) {
    let _ = writeln!(text, "-- 8< -- {}", file.path);
    text.push_str(&file.content);
    if !file.content.ends_with('\n') {
        text.push('\n');
    }
    let _ = writeln!(text, "-- >8 --");
}

/// One file the command is about to create.
struct GeneratedFile {
    /// Absolute path, resolved against the project root and checked to stay
    /// inside it.
    path: String,
    content: String,
}

// ---------------------------------------------------------------------------
// Settings and paths
// ---------------------------------------------------------------------------

/// The five `gen.java.*` settings, validated and normalised once per run.
struct Layout {
    package: String,
    /// `package` with `.` → `/`: the path segment below each root.
    package_path: String,
    entity_dir: String,
    mapper_dir: String,
    xml_dir: String,
    table_prefix: String,
}

impl Layout {
    /// Read the five keys and refuse the run when one of them cannot be used.
    ///
    /// This happens before the first host call on purpose: rule 2 ("an empty
    /// package refuses the whole batch") is only honest if no file was written
    /// by the time the user is told about it.
    fn read() -> Result<Self, CliError> {
        let java_gen = settings::java_gen();
        let package = java_gen.package.trim().to_string();
        if package.is_empty() {
            return Err(CliError::new(
                KEY_PACKAGE_EMPTY,
                "gen.java.package is empty; set it in Settings › Tools › MyBatis SQL Visualizer",
            ));
        }
        if !is_package(&package) {
            return Err(CliError::new(
                KEY_PACKAGE_INVALID,
                format!("`{package}` is not a Java package name (gen.java.package)"),
            ));
        }
        let mut layout = Self {
            package_path: package.replace('.', "/"),
            package,
            entity_dir: String::new(),
            mapper_dir: String::new(),
            xml_dir: String::new(),
            table_prefix: java_gen.table_prefix.trim().to_string(),
        };
        for (key, dir) in [
            ("gen.java.entityDir", java_gen.entity_dir),
            ("gen.java.mapperDir", java_gen.mapper_dir),
            ("gen.java.mapperXmlDir", java_gen.mapper_xml_dir),
        ] {
            let normalised = project_dir(&dir).ok_or_else(|| {
                let detail = format!("`{dir}` ({key})");
                if dir.trim().is_empty() {
                    CliError::new(KEY_DIR_EMPTY, detail)
                } else {
                    CliError::new(KEY_DIR_OUTSIDE, detail)
                }
            })?;
            match key {
                "gen.java.entityDir" => layout.entity_dir = normalised,
                "gen.java.mapperDir" => layout.mapper_dir = normalised,
                _ => layout.xml_dir = normalised,
            }
        }
        Ok(layout)
    }

    /// The absolute path of one entity/mapper file, or the refusal when it
    /// would land outside the project root (rule 5).
    fn path(&self, root: &str, dir: &str, file: &str) -> Result<String, CliError> {
        self.compose(root, dir, &format!("{}/{file}", self.package_path))
    }

    /// The absolute path of the mapper XML: the resources root plus the file
    /// name, **without** the package path.
    ///
    /// A mapper XML is not found by its location but by the `namespace` inside
    /// it, and a resources directory is not a Java package tree — putting
    /// `com/example` under `src/main/resources/mapper` would be a layout guess,
    /// not a fact of the tool.
    fn xml_path(&self, root: &str, file: &str) -> Result<String, CliError> {
        self.compose(root, &self.xml_dir, file)
    }

    /// `dir` + `child` under `root`, refused when the result leaves the root.
    fn compose(&self, root: &str, dir: &str, child: &str) -> Result<String, CliError> {
        let relative = format!("{dir}/{child}");
        resolve(root, &relative).ok_or_else(|| {
            CliError::new(
                KEY_PATH_OUTSIDE,
                format!("{relative}: the path leaves the project root {root}"),
            )
        })
    }
}

/// True when `name` is a dotted Java package name: at least one segment, each
/// one a valid Java identifier.
fn is_package(name: &str) -> bool {
    !name.is_empty()
        && name.split('.').all(|segment| {
            let mut chars = segment.chars();
            chars
                .next()
                .is_some_and(|first| first.is_ascii_alphabetic() || first == '_' || first == '$')
                && chars.all(|rest| rest.is_ascii_alphanumeric() || rest == '_' || rest == '$')
        })
}

/// `dir` as a project-relative directory, or `None` when it is absolute, empty
/// or climbs out of the project with `..`.
fn project_dir(dir: &str) -> Option<String> {
    let trimmed = dir.trim().replace('\\', "/");
    if trimmed.is_empty() || trimmed.starts_with('/') {
        return None;
    }
    let mut segments: Vec<&str> = Vec::new();
    for segment in trimmed.split('/') {
        match segment {
            "" | "." => continue,
            // A drive prefix (`C:`) is absolute on Windows even without a slash.
            _ if segment.ends_with(':') => return None,
            ".." => return None,
            other => segments.push(other),
        }
    }
    if segments.is_empty() {
        None
    } else {
        Some(segments.join("/"))
    }
}

/// `root` joined with `relative`, or `None` when the walk leaves `root`.
///
/// `root` is already normalised (no trailing separator, forward slashes). The
/// walk keeps the root's own shape: `/project` stays absolute, `F:/project`
/// keeps its drive prefix.
fn resolve(root: &str, relative: &str) -> Option<String> {
    let absolute = root.starts_with('/');
    let mut parts: Vec<&str> = root.split('/').filter(|part| !part.is_empty()).collect();
    let floor = parts.len();
    for segment in relative.split('/') {
        match segment {
            "" | "." => {}
            ".." => {
                if parts.len() <= floor {
                    return None;
                }
                parts.pop();
            }
            other => parts.push(other),
        }
    }
    let joined = parts.join("/");
    Some(if absolute {
        format!("/{joined}")
    } else {
        joined
    })
}

// ---------------------------------------------------------------------------
// The three files
// ---------------------------------------------------------------------------

/// A note about what had to be decided for a table: a message key and the
/// detail the key cannot carry.
type Note = (&'static str, String);

/// The three files for one table, or the reason this table produces none.
fn files_for(
    layout: &Layout,
    root: &str,
    class: &str,
    table: &TableSelection,
    schema: &DatabaseTableSchema,
) -> Result<(Vec<GeneratedFile>, Vec<Note>), CliError> {
    if class.is_empty() {
        return Err(CliError::new(
            KEY_NAME_INVALID,
            format!("`{}` yields no Java class name", table.table),
        ));
    }
    if schema.columns.is_empty() {
        return Err(CliError::new(
            KEY_NO_COLUMNS,
            format!("`{}`: the source reported no columns", table.label()),
        ));
    }
    let mut notes = Vec::new();
    let entity = entity_source(layout, class, &table.table, schema, &mut notes);
    let mapper = mapper_source(layout, class, &table.table);
    let xml = xml_source(layout, class, schema);
    let files = vec![
        GeneratedFile {
            path: layout.path(root, &layout.entity_dir, &format!("{class}{ENTITY}"))?,
            content: entity,
        },
        GeneratedFile {
            path: layout.path(root, &layout.mapper_dir, &format!("{class}{MAPPER}"))?,
            content: mapper,
        },
        GeneratedFile {
            path: layout.xml_path(root, &format!("{class}{MAPPER_XML}"))?,
            content: xml,
        },
    ];
    Ok((files, notes))
}

/// One column as a Java field.
struct Field {
    name: String,
    column: String,
    java: &'static str,
    import: Option<&'static str>,
    /// `@TableField("<column>")` is needed because the field name does not map
    /// back to the column under MyBatis-Plus's own camel → underscore rule.
    annotated: bool,
    primary_key: bool,
    comment: Option<String>,
    unmapped: Option<String>,
}

fn entity_source(
    layout: &Layout,
    class: &str,
    table: &str,
    schema: &DatabaseTableSchema,
    notes: &mut Vec<Note>,
) -> String {
    let primary_keys = schema.columns.iter().filter(|c| c.primary_key).count();
    if primary_keys == 0 {
        notes.push((KEY_NO_PRIMARY_KEY, String::new()));
    } else if primary_keys > 1 {
        notes.push((KEY_COMPOSITE_PRIMARY_KEY, String::new()));
    }
    // Only a single-column key can carry `@TableId`: MyBatis-Plus has one, and
    // writing two would not compile against its annotation contract.
    let keyed = primary_keys == 1;

    let fields = schema
        .columns
        .iter()
        .enumerate()
        .map(|(index, column)| field(index, column, notes))
        .collect::<Vec<_>>();

    let mut imports: Vec<&str> = vec!["com.baomidou.mybatisplus.annotation.TableName"];
    if keyed {
        imports.push("com.baomidou.mybatisplus.annotation.TableId");
    }
    if fields.iter().any(|field| field.annotated) {
        imports.push("com.baomidou.mybatisplus.annotation.TableField");
    }
    for field in &fields {
        if let Some(import) = field.import
            && !imports.contains(&import)
        {
            imports.push(import);
        }
    }
    imports.sort_unstable();

    let mut text = String::new();
    let _ = writeln!(text, "package {};\n", layout.package);
    for import in imports {
        let _ = writeln!(text, "import {import};");
    }
    text.push('\n');
    text.push_str("/**\n");
    if let Some(comment) = schema.comment.as_deref().and_then(javadoc) {
        text.push_str(&comment);
        text.push_str(" *\n");
    }
    let _ = writeln!(
        text,
        " * Generated from `{}` by MyBatis SQL Visualizer.",
        javadoc_inline(table)
    );
    text.push_str(" */\n");
    let _ = writeln!(text, "@TableName({})", java_string(table));
    let _ = writeln!(text, "public class {class} {{\n");
    for (index, field) in fields.iter().enumerate() {
        if index > 0 {
            text.push('\n');
        }
        let mut doc: Vec<String> = Vec::new();
        if let Some(comment) = &field.comment {
            doc.push(comment.clone());
        }
        if let Some(unmapped) = &field.unmapped {
            if !doc.is_empty() {
                doc.push(String::new());
            }
            doc.push(format!("unmapped: {unmapped}"));
        }
        if !doc.is_empty() {
            text.push_str("    /**\n");
            for line in doc {
                if line.is_empty() {
                    text.push_str("     *\n");
                } else {
                    let _ = writeln!(text, "     * {line}");
                }
            }
            text.push_str("     */\n");
        }
        if field.primary_key && keyed {
            text.push_str("    @TableId\n");
        }
        if field.annotated {
            let _ = writeln!(text, "    @TableField({})", java_string(&field.column));
        }
        let _ = writeln!(text, "    private {} {};\n", field.java, field.name);
    }
    text.push_str("}\n");
    text
}

/// One column as a field, recording what had to be decided for it.
fn field(index: usize, column: &DatabaseColumn, notes: &mut Vec<Note>) -> Field {
    let (name, renamed) = java_field(index, &column.name);
    if renamed {
        notes.push((KEY_COLUMN_RENAMED, column.name.clone()));
    }
    let (java, import, unmapped) = match java_type(&column.data_type) {
        Some(kind) => (kind.name, kind.import, None),
        None => {
            notes.push((KEY_UNMAPPED, column.data_type.clone()));
            ("String", None, Some(column.data_type.clone()))
        }
    };
    Field {
        // `snake(name) == column` is MyBatis-Plus's own default mapping, so only
        // a column it cannot reach that way needs the annotation.
        annotated: snake(&name) != column.name,
        name,
        column: column.name.clone(),
        java,
        import,
        primary_key: column.primary_key,
        comment: column
            .comment
            .as_deref()
            .map(javadoc_inline)
            .filter(|c| !c.is_empty()),
        unmapped,
    }
}

fn mapper_source(layout: &Layout, class: &str, table: &str) -> String {
    let mut text = String::new();
    let _ = writeln!(text, "package {};\n", layout.package);
    text.push_str("import com.baomidou.mybatisplus.core.mapper.BaseMapper;\n\n");
    text.push_str("/**\n");
    let _ = writeln!(
        text,
        " * MyBatis-Plus mapper for `{}`.",
        javadoc_inline(table)
    );
    text.push_str(" */\n");
    let _ = writeln!(
        text,
        "public interface {class}Mapper extends BaseMapper<{class}> {{"
    );
    text.push_str("}\n");
    text
}

fn xml_source(layout: &Layout, class: &str, schema: &DatabaseTableSchema) -> String {
    let qualified = format!("{}.{class}", layout.package);
    let mut text = String::new();
    text.push_str("<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n");
    text.push_str(
        "<!DOCTYPE mapper PUBLIC \"-//mybatis.org//DTD Mapper 3.0//EN\" \
         \"http://mybatis.org/dtd/mybatis-3-mapper.dtd\">\n",
    );
    let _ = writeln!(text, "<mapper namespace=\"{qualified}Mapper\">\n");
    let _ = writeln!(
        text,
        "    <resultMap id=\"BaseResultMap\" type=\"{qualified}\">"
    );
    for (index, column) in schema.columns.iter().enumerate() {
        let tag = if column.primary_key { "id" } else { "result" };
        let (property, _) = java_field(index, &column.name);
        let _ = writeln!(
            text,
            "        <{tag} column=\"{}\" property=\"{}\"/>",
            xml_attribute(&column.name),
            xml_attribute(&property)
        );
    }
    text.push_str("    </resultMap>\n\n");
    text.push_str("    <sql id=\"Base_Column_List\">\n");
    let columns = schema
        .columns
        .iter()
        .map(|column| column.name.as_str())
        .collect::<Vec<_>>()
        .join(", ");
    let _ = writeln!(text, "        {columns}");
    text.push_str("    </sql>\n\n");
    text.push_str("</mapper>\n");
    text
}

// ---------------------------------------------------------------------------
// Names and types
// ---------------------------------------------------------------------------

/// `t_user` (prefix `t_`) → `User`; `order_item` → `OrderItem`.
fn class_name(table: &str, prefix: &str) -> String {
    let name = if prefix.is_empty() {
        table
    } else {
        match table
            .get(..prefix.len())
            .filter(|head| head.eq_ignore_ascii_case(prefix))
        {
            Some(_) => &table[prefix.len()..],
            None => table,
        }
    };
    let stripped = pascal(name);
    if stripped.is_empty() {
        // The prefix may have eaten the whole name (`t_` for the table `t_`),
        // which is a real table name and still needs a class.
        pascal(table)
    } else {
        stripped
    }
}

/// The Java field name a column gets, and whether it had to be invented.
///
/// A column name with no Java identifier characters at all (a non-ASCII name)
/// gets `column<n>`: the `@TableField` on the field keeps the real column, and
/// the note says what happened, so nothing is silently lost.
fn java_field(index: usize, column: &str) -> (String, bool) {
    let camel = camel(column);
    if camel.is_empty() {
        (format!("column{}", index + 1), true)
    } else {
        (java_identifier(&camel), false)
    }
}

/// `user_name` → `userName`; identifiers are lower-cased first, so the mapping
/// is deterministic. The same rule as `core::gen::java::field_name`, repeated
/// here because that module is private to the generator.
fn camel(name: &str) -> String {
    let lower = name.to_ascii_lowercase();
    let mut out = String::new();
    let mut upper = false;
    for ch in lower.chars() {
        if ch == '_' || !ch.is_ascii_alphanumeric() {
            upper = true;
            continue;
        }
        if out.is_empty() {
            out.push(ch);
        } else if upper {
            out.push(ch.to_ascii_uppercase());
            upper = false;
        } else {
            out.push(ch);
        }
    }
    out
}

/// [`camel`] with its first letter upper-cased.
fn pascal(name: &str) -> String {
    let camel = camel(name);
    let mut chars = camel.chars();
    match chars.next() {
        Some(first) => format!("{}{}", first.to_ascii_uppercase(), chars.as_str()),
        None => String::new(),
    }
}

/// `userName` → `user_name`: MyBatis-Plus's default field → column mapping.
fn snake(field: &str) -> String {
    let mut out = String::with_capacity(field.len() + 4);
    for (index, ch) in field.chars().enumerate() {
        if ch.is_ascii_uppercase() {
            if index > 0 {
                out.push('_');
            }
            out.push(ch.to_ascii_lowercase());
        } else {
            out.push(ch);
        }
    }
    out
}

/// `name` as a legal Java identifier: a leading digit gets an `_`, and a
/// reserved word gets a trailing one (the `@TableField` keeps the real column).
fn java_identifier(name: &str) -> String {
    let mut out: String = name
        .chars()
        .filter(|ch| ch.is_ascii_alphanumeric() || *ch == '_' || *ch == '$')
        .collect();
    if out.is_empty() {
        return out;
    }
    if out.starts_with(|ch: char| ch.is_ascii_digit()) {
        out.insert(0, '_');
    }
    if JAVA_KEYWORDS.contains(&out.as_str()) {
        out.push('_');
    }
    out
}

/// Java's reserved words and literals: a field may not carry one as its name.
const JAVA_KEYWORDS: &[&str] = &[
    "abstract",
    "assert",
    "boolean",
    "break",
    "byte",
    "case",
    "catch",
    "char",
    "class",
    "const",
    "continue",
    "default",
    "do",
    "double",
    "else",
    "enum",
    "extends",
    "false",
    "final",
    "finally",
    "float",
    "for",
    "goto",
    "if",
    "implements",
    "import",
    "instanceof",
    "int",
    "interface",
    "long",
    "native",
    "new",
    "null",
    "package",
    "private",
    "protected",
    "public",
    "return",
    "short",
    "static",
    "strictfp",
    "super",
    "switch",
    "synchronized",
    "this",
    "throw",
    "throws",
    "transient",
    "true",
    "try",
    "void",
    "volatile",
    "while",
];

/// A column's Java type: the simple name and the import it needs.
struct JavaType {
    name: &'static str,
    import: Option<&'static str>,
}

/// The Java type for a SQL column type, or `None` when there is no mapping —
/// the caller then uses `String` and says `unmapped:` in the javadoc (rule 2).
fn java_type(data_type: &str) -> Option<JavaType> {
    const BIG_DECIMAL: &str = "java.math.BigDecimal";
    const LOCAL_DATE: &str = "java.time.LocalDate";
    const LOCAL_TIME: &str = "java.time.LocalTime";
    const LOCAL_DATE_TIME: &str = "java.time.LocalDateTime";
    let base = base_type(data_type);
    let (name, import) = match base.as_str() {
        "TINYINT" | "SMALLINT" | "MEDIUMINT" | "INT" | "INTEGER" | "INT2" | "INT4" | "SERIAL"
        | "SMALLSERIAL" | "YEAR" => ("Integer", None),
        "BIGINT" | "INT8" | "BIGSERIAL" => ("Long", None),
        "DECIMAL" | "NUMERIC" | "NUMBER" | "MONEY" => ("BigDecimal", Some(BIG_DECIMAL)),
        "REAL" | "FLOAT" | "FLOAT4" => ("Float", None),
        "DOUBLE" | "FLOAT8" => ("Double", None),
        "BOOLEAN" | "BOOL" | "BIT" => ("Boolean", None),
        "DATE" => ("LocalDate", Some(LOCAL_DATE)),
        "TIME" | "TIMETZ" => ("LocalTime", Some(LOCAL_TIME)),
        "DATETIME" | "TIMESTAMP" | "TIMESTAMPTZ" | "DATETIME2" | "SMALLDATETIME" => {
            ("LocalDateTime", Some(LOCAL_DATE_TIME))
        }
        "BLOB" | "TINYBLOB" | "MEDIUMBLOB" | "LONGBLOB" | "BYTEA" | "BINARY" | "VARBINARY"
        | "LONGVARBINARY" | "IMAGE" | "RAW" => ("byte[]", None),
        "CHAR" | "NCHAR" | "CHARACTER" | "VARCHAR" | "VARCHAR2" | "NVARCHAR" | "NVARCHAR2"
        | "TEXT" | "TINYTEXT" | "MEDIUMTEXT" | "LONGTEXT" | "NTEXT" | "CLOB" | "NCLOB"
        | "LONGVARCHAR" | "JSON" | "JSONB" | "XML" | "UUID" | "ENUM" | "SET" | "INET" | "ROWID" => {
            ("String", None)
        }
        _ => return None,
    };
    Some(JavaType { name, import })
}

/// `VARCHAR(64)` → `VARCHAR`; `INT UNSIGNED` → `INT`; `double precision` →
/// `DOUBLE`. Only the first word is read, which is where every dialect puts the
/// base type in a parameterised spelling.
fn base_type(data_type: &str) -> String {
    data_type
        .trim()
        .trim_matches(|ch| ch == '"' || ch == '`' || ch == '\'')
        .split(['(', ' ', '\t'])
        .next()
        .unwrap_or("")
        .trim_end_matches(';')
        .to_ascii_uppercase()
}

// ---------------------------------------------------------------------------
// Literals
// ---------------------------------------------------------------------------

/// A Java string literal.
fn java_string(value: &str) -> String {
    let escaped = value
        .replace('\\', "\\\\")
        .replace('"', "\\\"")
        .replace('\n', "\\n")
        .replace('\r', "\\r")
        .replace('\t', "\\t");
    format!("\"{escaped}\"")
}

/// A javadoc block body: one ` * …` line per line of `text`, or `None` when
/// there is nothing to say.
fn javadoc(text: &str) -> Option<String> {
    let mut lines: Vec<String> = Vec::new();
    for line in text.lines() {
        let line = javadoc_inline(line);
        if !line.is_empty() {
            lines.push(format!(" * {line}"));
        }
    }
    if lines.is_empty() {
        None
    } else {
        Some(format!("{}\n", lines.join("\n")))
    }
}

/// `text` on one line, without control characters or a javadoc terminator.
///
/// `*/` is defused: a comment carrying it would close the block and break the
/// file. The replacement reads the same.
fn javadoc_inline(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for ch in text.chars() {
        if ch.is_control() {
            out.push(' ');
        } else {
            out.push(ch);
        }
    }
    out.trim().replace("*/", "*&#47;")
}

/// An XML attribute value.
fn xml_attribute(value: &str) -> String {
    value
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

#[cfg(test)]
mod tests {
    use super::*;
    use openidea_plugin::DatabaseTableRef;
    use openidea_plugin::mock::MockHost;

    fn reference(name: &str) -> DatabaseTableRef {
        DatabaseTableRef {
            source_id: "pg:inventory".into(),
            catalog: None,
            schema: "public".into(),
            table: name.into(),
        }
    }

    fn selection_json(tables: &[&str]) -> String {
        let entries = tables
            .iter()
            .map(|name| {
                format!(r#"{{"sourceId":"pg:inventory","schema":"public","table":"{name}"}}"#)
            })
            .collect::<Vec<_>>()
            .join(",");
        format!(r#"{{"tables":[{entries}]}}"#)
    }

    fn column(name: &str, data_type: &str, primary_key: bool) -> DatabaseColumn {
        DatabaseColumn {
            name: name.into(),
            data_type: data_type.into(),
            nullable: !primary_key,
            default_value: None,
            primary_key,
            comment: None,
        }
    }

    fn sample_schema() -> DatabaseTableSchema {
        DatabaseTableSchema {
            comment: Some("accounts".into()),
            columns: vec![
                column("id", "BIGINT", true),
                DatabaseColumn {
                    comment: Some("login name".into()),
                    ..column("user_name", "VARCHAR(64)", false)
                },
            ],
            indexes: Vec::new(),
            foreign_keys: Vec::new(),
        }
    }

    /// A host with every grant this command needs, a project, and the settings
    /// that make it generate.
    fn host() -> MockHost {
        let host = MockHost::install().with_capabilities(&[
            "project.read",
            "project.write",
            "database.schema",
        ]);
        host.set_project_root(Some("/project"));
        host.set_setting("gen.java.package", r#""com.example""#);
        // The fixtures are `t_user` / `t_role` …, so the class names are `User`
        // / `Role` only when the prefix is set: it is the one setting the class
        // name depends on.
        host.set_setting("gen.java.tablePrefix", r#""t_""#);
        host
    }

    fn with_schema(host: &MockHost, name: &str, schema: DatabaseTableSchema) {
        host.set_database_table_schema("/project", &reference(name), schema);
    }

    fn output(host: &MockHost) -> String {
        host.output()[common::CHANNEL].clone()
    }

    fn read(host: &MockHost, path: &str) -> Option<String> {
        host.invocation()
            .project()
            .expect("the mock has a project")
            .read_file(path)
            .ok()
    }

    #[test]
    fn a_table_becomes_three_files_under_the_configured_roots() {
        let host = host();
        with_schema(&host, "t_user", sample_schema());
        run(&host.invocation(), Some(&selection_json(&["t_user"]))).unwrap();

        let text = output(&host);
        assert!(text.contains("-- generate-crud-files: 1 table"), "{text}");
        assert!(text.contains("-- [1/1] public.t_user → User"), "{text}");
        assert_eq!(text.matches(CREATED).count(), 3, "{text}");

        let entity =
            read(&host, "/project/src/main/java/com/example/User.java").expect("the entity");
        assert!(entity.contains("package com.example;"), "{entity}");
        assert!(entity.contains("@TableName(\"t_user\")"), "{entity}");
        assert!(entity.contains("@TableId"), "{entity}");
        assert!(
            entity.contains("private Long id;"),
            "BIGINT maps to Long: {entity}"
        );
        assert!(entity.contains("private String userName;"), "{entity}");
        assert!(
            !entity.contains("@TableField"),
            "`user_name` is the column MyBatis-Plus derives from `userName`: {entity}"
        );
        assert!(
            entity.contains("login name"),
            "the column comment: {entity}"
        );
        assert!(entity.contains("accounts"), "the table comment: {entity}");

        let mapper =
            read(&host, "/project/src/main/java/com/example/UserMapper.java").expect("the mapper");
        assert!(
            mapper.contains("public interface UserMapper extends BaseMapper<User> {"),
            "{mapper}"
        );

        let xml =
            read(&host, "/project/src/main/resources/mapper/UserMapper.xml").expect("the XML");
        assert!(
            xml.contains("<mapper namespace=\"com.example.UserMapper\">"),
            "{xml}"
        );
        assert!(xml.contains("<id column=\"id\" property=\"id\"/>"), "{xml}");
        assert!(
            xml.contains("<result column=\"user_name\" property=\"userName\"/>"),
            "{xml}"
        );
        assert!(xml.contains("<sql id=\"Base_Column_List\">"), "{xml}");
        assert!(xml.contains("id, user_name"), "{xml}");
        assert!(
            !xml.contains("<select"),
            "the primary-key strategy is not guessed: {xml}"
        );
    }

    #[test]
    fn a_column_that_does_not_map_back_needs_the_table_field_annotation() {
        let host = host();
        with_schema(
            &host,
            "t_user",
            DatabaseTableSchema {
                comment: None,
                columns: vec![
                    column("id", "BIGINT", true),
                    column("URLPath", "VARCHAR(64)", false),
                ],
                indexes: Vec::new(),
                foreign_keys: Vec::new(),
            },
        );
        run(&host.invocation(), Some(&selection_json(&["t_user"]))).unwrap();
        let entity = read(&host, "/project/src/main/java/com/example/User.java").unwrap();
        assert!(entity.contains("private String urlpath;"), "{entity}");
        assert!(
            entity.contains("@TableField(\"URLPath\")"),
            "MyBatis-Plus would look for `urlpath`: {entity}"
        );
    }

    #[test]
    fn an_empty_package_refuses_the_whole_batch_before_any_host_call() {
        let host = host();
        host.set_setting("gen.java.package", r#""""#);
        with_schema(&host, "t_user", sample_schema());
        let err = run(&host.invocation(), Some(&selection_json(&["t_user"]))).unwrap_err();
        assert!(
            matches!(err, Error::Failed(ref text) if text.contains(KEY_PACKAGE_EMPTY)),
            "{err:?}"
        );
        assert!(read(&host, "/project/src/main/java/com/example/User.java").is_none());
        assert!(output(&host).contains(KEY_PACKAGE_EMPTY));
    }

    #[test]
    fn a_package_name_that_is_not_a_java_package_is_refused() {
        let host = host();
        host.set_setting("gen.java.package", r#""com.1example""#);
        with_schema(&host, "t_user", sample_schema());
        let err = run(&host.invocation(), Some(&selection_json(&["t_user"]))).unwrap_err();
        assert!(
            matches!(err, Error::Failed(ref text) if text.contains(KEY_PACKAGE_INVALID)),
            "{err:?}"
        );
    }

    #[test]
    fn a_directory_that_climbs_out_of_the_project_is_refused() {
        let host = host();
        host.set_setting("gen.java.entityDir", r#""../elsewhere""#);
        with_schema(&host, "t_user", sample_schema());
        let err = run(&host.invocation(), Some(&selection_json(&["t_user"]))).unwrap_err();
        assert!(
            matches!(err, Error::Failed(ref text) if text.contains(KEY_DIR_OUTSIDE)),
            "{err:?}"
        );
        assert!(read(&host, "/project/src/main/java/com/example/User.java").is_none());
    }

    #[test]
    fn an_empty_directory_is_refused_with_its_own_key() {
        let host = host();
        host.set_setting("gen.java.mapperXmlDir", r#""  ""#);
        with_schema(&host, "t_user", sample_schema());
        let err = run(&host.invocation(), Some(&selection_json(&["t_user"]))).unwrap_err();
        assert!(
            matches!(err, Error::Failed(ref text) if text.contains(KEY_DIR_EMPTY)),
            "{err:?}"
        );
    }

    #[test]
    fn a_table_without_a_primary_key_gets_no_table_id() {
        let host = host();
        with_schema(
            &host,
            "t_log",
            DatabaseTableSchema {
                comment: None,
                columns: vec![column("message", "TEXT", false)],
                indexes: Vec::new(),
                foreign_keys: Vec::new(),
            },
        );
        run(&host.invocation(), Some(&selection_json(&["t_log"]))).unwrap();
        let entity = read(&host, "/project/src/main/java/com/example/Log.java").unwrap();
        assert!(!entity.contains("@TableId"), "{entity}");
        assert!(output(&host).contains(KEY_NO_PRIMARY_KEY));
        let xml = read(&host, "/project/src/main/resources/mapper/LogMapper.xml").unwrap();
        assert!(
            !xml.contains("<id column="),
            "no primary key means no `<id>` element: {xml}"
        );
    }

    #[test]
    fn several_primary_key_columns_are_reported_and_get_no_table_id() {
        let host = host();
        with_schema(
            &host,
            "t_link",
            DatabaseTableSchema {
                comment: None,
                columns: vec![
                    column("left_id", "BIGINT", true),
                    column("right_id", "BIGINT", true),
                ],
                indexes: Vec::new(),
                foreign_keys: Vec::new(),
            },
        );
        run(&host.invocation(), Some(&selection_json(&["t_link"]))).unwrap();
        let entity = read(&host, "/project/src/main/java/com/example/Link.java").unwrap();
        assert!(!entity.contains("@TableId"), "{entity}");
        assert!(output(&host).contains(KEY_COMPOSITE_PRIMARY_KEY));
    }

    #[test]
    fn a_column_type_with_no_mapping_is_string_and_marked_in_the_javadoc() {
        let host = host();
        with_schema(
            &host,
            "t_place",
            DatabaseTableSchema {
                comment: None,
                columns: vec![
                    column("id", "BIGINT", true),
                    column("shape", "GEOMETRY", false),
                ],
                indexes: Vec::new(),
                foreign_keys: Vec::new(),
            },
        );
        run(&host.invocation(), Some(&selection_json(&["t_place"]))).unwrap();
        let entity = read(&host, "/project/src/main/java/com/example/Place.java").unwrap();
        assert!(entity.contains("private String shape;"), "{entity}");
        assert!(entity.contains("unmapped: GEOMETRY"), "{entity}");
        assert!(output(&host).contains(KEY_UNMAPPED));
    }

    #[test]
    fn a_mapped_type_carries_its_import() {
        let host = host();
        with_schema(
            &host,
            "t_order",
            DatabaseTableSchema {
                comment: None,
                columns: vec![
                    column("id", "BIGINT", true),
                    column("total", "DECIMAL(12,2)", false),
                    column("created_at", "TIMESTAMP", false),
                ],
                indexes: Vec::new(),
                foreign_keys: Vec::new(),
            },
        );
        run(&host.invocation(), Some(&selection_json(&["t_order"]))).unwrap();
        let entity = read(&host, "/project/src/main/java/com/example/Order.java").unwrap();
        assert!(entity.contains("import java.math.BigDecimal;"), "{entity}");
        assert!(
            entity.contains("import java.time.LocalDateTime;"),
            "{entity}"
        );
        assert!(entity.contains("private BigDecimal total;"), "{entity}");
        assert!(
            entity.contains("private LocalDateTime createdAt;"),
            "{entity}"
        );
    }

    #[test]
    fn an_existing_file_is_skipped_and_never_overwritten() {
        let host = host();
        with_schema(&host, "t_user", sample_schema());
        let path = "/project/src/main/java/com/example/User.java";
        host.add_file(path, "// the user's own file\n");
        run(&host.invocation(), Some(&selection_json(&["t_user"]))).unwrap();
        assert_eq!(
            read(&host, path).as_deref(),
            Some("// the user's own file\n"),
            "the file was not touched"
        );
        let text = output(&host);
        assert!(text.contains(SKIPPED), "{text}");
        assert!(
            text.contains(path),
            "the summary names the full path: {text}"
        );
        assert_eq!(text.matches(CREATED).count(), 2, "the other two: {text}");
    }

    #[test]
    fn a_refused_write_permission_writes_nothing_and_prints_every_file() {
        let host = MockHost::install().with_capabilities(&["project.read", "database.schema"]);
        host.set_project_root(Some("/project"));
        host.set_setting("gen.java.package", r#""com.example""#);
        host.set_setting("gen.java.tablePrefix", r#""t_""#);
        with_schema(&host, "t_user", sample_schema());
        common::reset_notices();
        run(&host.invocation(), Some(&selection_json(&["t_user"]))).unwrap();

        // No file at all: the first write attempt was the first file.
        assert!(read(&host, "/project/src/main/java/com/example/User.java").is_none());
        assert!(read(&host, "/project/src/main/java/com/example/UserMapper.java").is_none());
        assert!(read(&host, "/project/src/main/resources/mapper/UserMapper.xml").is_none());
        let text = output(&host);
        assert_eq!(text.matches(REFUSED).count(), 3, "{text}");
        assert!(
            text.contains("@TableName(\"t_user\")"),
            "the entity's content is in the tab: {text}"
        );
        assert!(
            text.contains("BaseMapper<User>"),
            "the mapper's content is in the tab: {text}"
        );
        assert!(
            text.contains("<mapper namespace=\"com.example.UserMapper\">"),
            "the XML is in the tab: {text}"
        );
        let boxes = host.notifications_with_actions();
        assert_eq!(boxes.len(), 1, "one box, with the grant button: {boxes:?}");
        assert_eq!(
            boxes[0].actions[0].command,
            common::OPEN_PERMISSIONS_COMMAND
        );
    }

    #[test]
    fn a_batch_reports_each_table_on_its_own_line() {
        let host = host();
        with_schema(&host, "t_user", sample_schema());
        with_schema(&host, "t_role", sample_schema());
        run(
            &host.invocation(),
            Some(&selection_json(&["t_user", "t_role"])),
        )
        .unwrap();
        let text = output(&host);
        assert!(text.contains("-- [1/2] public.t_user → User"), "{text}");
        assert!(text.contains("-- [2/2] public.t_role → Role"), "{text}");
        assert_eq!(text.matches(CREATED).count(), 6, "{text}");
        assert!(
            read(&host, "/project/src/main/java/com/example/Role.java").is_some(),
            "the second table is generated too"
        );
    }

    #[test]
    fn one_unreadable_table_does_not_hide_the_others() {
        let host = host();
        with_schema(&host, "t_user", sample_schema());
        run(
            &host.invocation(),
            Some(&selection_json(&["t_user", "t_missing"])),
        )
        .unwrap();
        let text = output(&host);
        assert!(text.contains(CREATED), "{text}");
        assert!(text.contains(describe_table::UNAVAILABLE_KEY), "{text}");
        assert!(text.contains(KEY_PARTIAL), "{text}");
        assert!(
            host.notifications().is_empty(),
            "a partial run is not a command failure"
        );
    }

    #[test]
    fn a_table_the_source_reported_no_columns_for_is_skipped() {
        let host = host();
        with_schema(
            &host,
            "t_empty",
            DatabaseTableSchema {
                comment: None,
                columns: Vec::new(),
                indexes: Vec::new(),
                foreign_keys: Vec::new(),
            },
        );
        let err = run(&host.invocation(), Some(&selection_json(&["t_empty"]))).unwrap_err();
        assert!(
            matches!(err, Error::Failed(ref text) if text.contains(KEY_NO_COLUMNS)),
            "{err:?}"
        );
    }

    #[test]
    fn the_table_prefix_is_dropped_from_the_class_name() {
        assert_eq!(class_name("t_user", "t_"), "User");
        assert_eq!(class_name("T_USER", "t_"), "User");
        assert_eq!(class_name("sys_role", ""), "SysRole");
        assert_eq!(class_name("sys_role", "t_"), "SysRole");
        assert_eq!(class_name("order_item", "t_"), "OrderItem");
        // The prefix ate the whole name: the table still needs a class.
        assert_eq!(class_name("t_", "t_"), "T");
    }

    #[test]
    fn names_and_types_are_mapped_without_guessing() {
        assert_eq!(camel("user_name"), "userName");
        assert_eq!(pascal("user_name"), "UserName");
        assert_eq!(snake("userName"), "user_name");
        assert_eq!(java_identifier("class"), "class_");
        assert_eq!(java_identifier("2fa"), "_2fa");
        assert_eq!(java_identifier("id"), "id");
        assert_eq!(base_type("VARCHAR(64)"), "VARCHAR");
        assert_eq!(base_type("int unsigned"), "INT");
        assert_eq!(base_type("double precision"), "DOUBLE");
        assert_eq!(
            java_type("TIMESTAMP").map(|kind| kind.name),
            Some("LocalDateTime")
        );
        assert_eq!(
            java_type("MEDIUMINT").map(|kind| kind.name),
            Some("Integer")
        );
        assert!(java_type("GEOMETRY").is_none());
        assert!(java_type("").is_none());
    }

    #[test]
    fn a_column_name_with_no_identifier_characters_is_renamed_and_still_mapped() {
        let host = host();
        with_schema(
            &host,
            "t_note",
            DatabaseTableSchema {
                comment: None,
                columns: vec![
                    column("id", "BIGINT", true),
                    column("备注", "VARCHAR(200)", false),
                ],
                indexes: Vec::new(),
                foreign_keys: Vec::new(),
            },
        );
        run(&host.invocation(), Some(&selection_json(&["t_note"]))).unwrap();
        let entity = read(&host, "/project/src/main/java/com/example/Note.java").unwrap();
        assert!(entity.contains("private String column2;"), "{entity}");
        assert!(
            entity.contains("@TableField(\"备注\")"),
            "the column name is preserved: {entity}"
        );
        assert!(output(&host).contains(KEY_COLUMN_RENAMED));
        let xml = read(&host, "/project/src/main/resources/mapper/NoteMapper.xml").unwrap();
        assert!(
            xml.contains("property=\"column2\""),
            "the result map names the same field: {xml}"
        );
    }

    #[test]
    fn a_javadoc_comment_cannot_close_its_own_block() {
        let host = host();
        with_schema(
            &host,
            "t_user",
            DatabaseTableSchema {
                comment: Some("a */ b".into()),
                columns: vec![column("id", "BIGINT", true)],
                indexes: Vec::new(),
                foreign_keys: Vec::new(),
            },
        );
        run(&host.invocation(), Some(&selection_json(&["t_user"]))).unwrap();
        let entity = read(&host, "/project/src/main/java/com/example/User.java").unwrap();
        assert!(!entity.contains("a */ b"), "{entity}");
        assert!(entity.contains("a *&#47; b"), "{entity}");
    }

    #[test]
    fn resolve_keeps_the_root_and_refuses_to_leave_it() {
        assert_eq!(
            resolve("/project", "src/main/java/X.java").as_deref(),
            Some("/project/src/main/java/X.java")
        );
        assert_eq!(
            resolve("F:/code/proj", "src/X.java").as_deref(),
            Some("F:/code/proj/src/X.java")
        );
        assert_eq!(resolve("/project", "../X.java"), None);
        assert_eq!(resolve("/project", "a/../../X.java"), None);
    }

    #[test]
    fn project_dir_accepts_relative_roots_and_refuses_the_rest() {
        assert_eq!(
            project_dir("src/main/java").as_deref(),
            Some("src/main/java")
        );
        assert_eq!(
            project_dir(" src/main/java/ ").as_deref(),
            Some("src/main/java")
        );
        assert_eq!(
            project_dir(" /src/main/java"),
            None,
            "a leading slash makes it absolute"
        );
        assert_eq!(project_dir("./src/./main").as_deref(), Some("src/main"));
        assert_eq!(project_dir("../outside"), None);
        assert_eq!(project_dir("/etc"), None);
        assert_eq!(project_dir("C:/src"), None);
        assert_eq!(project_dir("   "), None);
    }

    #[test]
    fn a_hand_typed_single_table_is_accepted() {
        let host = host();
        with_schema(&host, "t_user", sample_schema());
        run(
            &host.invocation(),
            Some(r#"{"sourceId":"pg:inventory","schema":"public","table":"t_user"}"#),
        )
        .unwrap();
        assert!(output(&host).contains("-- [1/1] public.t_user → User"));
    }

    #[test]
    fn an_empty_selection_is_an_argument_error() {
        let host = host();
        let err = run(&host.invocation(), Some(r#"{"tables":[]}"#)).unwrap_err();
        assert!(
            matches!(err, Error::Failed(ref text) if text.contains(common::KEY_EMPTY_ARG)),
            "{err:?}"
        );
    }

    #[test]
    fn without_a_project_the_command_says_so() {
        let host = host();
        host.set_project_root(None);
        let err = run(&host.invocation(), Some(&selection_json(&["t_user"]))).unwrap_err();
        assert!(
            matches!(err, Error::Failed(ref text) if text.contains(common::KEY_NO_PROJECT)),
            "{err:?}"
        );
    }
}
