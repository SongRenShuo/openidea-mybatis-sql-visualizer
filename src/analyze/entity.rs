//! Entity class source → the field/column projection the wrapper renderer needs.
//!
//! `analyze::wrapper` renders a `LambdaQueryWrapper` chain only when it is told
//! which Java field is which column ([`EntityColumns`]). That mapping lives in
//! the entity class: `@TableName` names the table, `@TableField` renames a
//! column. This module reads it from **source text** — the plugin has no PSI —
//! so both the preview command (which finds the class in the project) and the
//! MCP tool (which is handed the text) can build the same projection.
//!
//! # What is declared and what is derived
//!
//! A column is *declared* when `@TableField("col")` / `@TableId("col")` says
//! so; a table is declared when `@TableName` says so. Everything else follows
//! MyBatis-Plus's own defaults (camelCase → snake_case for both), which is what
//! the library really does — but it also depends on the project's
//! `mapUnderscoreToCamelCase` setting, which this text-level reader cannot see.
//! The model therefore records [`EntityColumn::declared`] and
//! [`EntityModel::fully_declared`], and the wrapper render treats a derived
//! projection as `partial` instead of `exact` (see `analyze::sources`).
//!
//! Everything that is not a column is skipped and reported:
//! `static` / `transient` fields, collections and arrays, `@TableField(exist =
//! false)`, and method declarations. Skipping is a decision, not a guess: a
//! skipped field never reaches the SQL.

use super::inject::EntityIntercepts;
use super::wrapper::EntityColumns;

/// One Java field of an entity class.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EntityColumn {
    /// The Java field name (`userName`, not the getter).
    pub field: String,
    /// The column name those rows live in.
    pub column: String,
    /// Best-effort SQL type from the Java type; empty when it is not mapped.
    pub sql_type: String,
    /// True when `@TableField` / `@TableId` named the column.
    pub declared: bool,
}

/// The entity projection read from one class body.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EntityModel {
    /// Simple class name (`User`, never `com.example.User`).
    pub class_name: String,
    /// The table the wrapper's `SELECT` names.
    pub table: String,
    /// True when `@TableName` named the table.
    pub table_declared: bool,
    pub columns: Vec<EntityColumn>,
    /// Every field name this class declares, in declaration order, skipped ones
    /// included. The inheritance merge uses it as the placeholder set: a name a
    /// subclass declares is taken, so the parent's same-named field — column or
    /// not — never enters the projection (MyBatis-Plus keys the table on the
    /// subclass's declaration).
    pub declared_names: Vec<String>,
    /// Fields that were skipped, each with the reason (`static`, `collection`, …).
    pub skipped: Vec<String>,
    /// The column `@TableId` names, when any field declared it. The join-update
    /// renderer excludes it from `setUpdateEntity`'s column expansion, the way
    /// the reference filters `!it.isId`.
    pub primary_key: Option<String>,
    /// The `@Version` column (the field's `@TableField` name, else its
    /// snake_case field name). The wrapper renderer appends the optimistic-lock
    /// assignment and predicate for it.
    pub version_column: Option<String>,
    /// The `@TableLogic` column. Only the annotation's presence is read — the
    /// compared value is a setting, exactly like the reference.
    pub logic_delete_column: Option<String>,
}

impl EntityModel {
    /// The projection `analyze::wrapper` renders against.
    pub fn columns(&self) -> EntityColumns {
        let mut columns = EntityColumns::new(&self.class_name, &self.table);
        columns.primary_key = self.primary_key.clone();
        columns.intercepts = EntityIntercepts {
            version: self.version_column.clone(),
            logic_delete: self.logic_delete_column.clone(),
            ..EntityIntercepts::default()
        };
        // The projection carries the derived field names so the renderer's
        // `wrapper.column.derived` note can name them, not just say "some
        // columns". `EntityColumns.columns` holds no `declared` flag, so this
        // is the only place the information is still available.
        columns.derived_fields = self.derived_fields();
        for column in &self.columns {
            columns = columns.with_column(&column.field, &column.column, &column.sql_type);
        }
        columns
    }

    /// Merges the projection of the class this one extends.
    ///
    /// `self` is the subclass, so its declaration wins field by field and the
    /// parent's columns lead the result — the order the reference reader
    /// produces (`EntityFieldCollector.kt`, parents in front, subclass last).
    /// A name `self` declares blocks the parent's same-named field even when
    /// `self` does not turn it into a column: a subclass `static` field hides
    /// the parent's instance field instead of handing its column back.
    ///
    /// The table, `table_declared` and `class_name` stay the subclass's:
    /// `@TableName` is read from the entity the wrapper names, never a parent.
    pub fn absorb_parent(&mut self, parent: &EntityModel) {
        let blocked = |field: &str| self.declared_names.iter().any(|name| name == field);
        let absorbed: Vec<EntityColumn> = parent
            .columns
            .iter()
            .filter(|column| !blocked(&column.field))
            .cloned()
            .collect();
        // A parent's `@Version` / `@TableLogic` carries over only when its field
        // survived: a child that hides the field decides the annotations too
        // (the D254 fixture is exactly this shape).
        let version_from_parent = parent
            .version_column
            .as_ref()
            .filter(|column| absorbed.iter().any(|absorbed| &absorbed.column == *column))
            .cloned();
        let logic_from_parent = parent
            .logic_delete_column
            .as_ref()
            .filter(|column| absorbed.iter().any(|absorbed| &absorbed.column == *column))
            .cloned();
        let mut columns = absorbed;
        columns.extend(self.columns.iter().cloned());

        let mut declared_names: Vec<String> = parent
            .declared_names
            .iter()
            .filter(|name| !blocked(name))
            .cloned()
            .collect();
        declared_names.extend(self.declared_names.iter().cloned());

        let mut skipped: Vec<String> = parent
            .skipped
            .iter()
            .filter(|entry| {
                self.declared_names
                    .iter()
                    .all(|name| !mentions(entry, name))
            })
            .cloned()
            .collect();
        skipped.extend(self.skipped.iter().cloned());

        self.columns = columns;
        self.declared_names = declared_names;
        self.skipped = skipped;
        self.primary_key = self
            .primary_key
            .clone()
            .or_else(|| parent.primary_key.clone());
        if self.version_column.is_none() {
            self.version_column = version_from_parent;
        }
        if self.logic_delete_column.is_none() {
            self.logic_delete_column = logic_from_parent;
        }
    }

    /// True when every column and the table came from an annotation, so the
    /// render depends on no project setting.
    pub fn fully_declared(&self) -> bool {
        self.table_declared && self.columns.iter().all(|column| column.declared)
    }

    /// Field names in declaration order (for the `partial` note).
    pub fn derived_fields(&self) -> Vec<String> {
        self.columns
            .iter()
            .filter(|column| !column.declared)
            .map(|column| column.field.clone())
            .collect()
    }
}

/// Reads `class_name`'s projection from its source text.
///
/// `class_name` may be qualified; only its last segment is kept. Only this
/// class's body is read — a field it inherits is not in the result. Use
/// [`parse_entity_chain`] for the whole chain.
pub fn parse_entity(class_name: &str, java: &str) -> EntityModel {
    let simple = simple_name(class_name);
    let declared_table = annotation_value(java, "TableName");
    let table = match &declared_table {
        Some(table) => table.clone(),
        None => camel_to_snake(&simple),
    };
    let mut columns = Vec::new();
    let mut declared_names = Vec::new();
    let mut skipped = Vec::new();
    let mut primary_key = None;
    let mut version_column = None;
    let mut logic_delete_column = None;
    for raw in raw_fields(java) {
        if let Some(name) = &raw.name {
            // A name is claimed by its first declaration: a later statement with
            // the same name is not a second column.
            if declared_names.iter().any(|taken| taken == name) {
                continue;
            }
            declared_names.push(name.clone());
        }
        match raw.column {
            Some(column) => {
                if primary_key.is_none() && raw.table_id {
                    primary_key = Some(column.column.clone());
                }
                // First declaration wins: a subclass field hides the parent's
                // same-named field, and Java's field hiding means the subclass
                // copy is the one MyBatis-Plus reads. `parse_entity` sees one
                // class body, so "first" is also "the class itself".
                if version_column.is_none() && raw.version {
                    version_column = Some(column.column.clone());
                }
                if logic_delete_column.is_none() && raw.logic_delete {
                    logic_delete_column = Some(column.column.clone());
                }
                columns.push(column);
            }
            None => {
                if let Some(reason) = raw.skip {
                    skipped.push(reason);
                }
            }
        }
    }
    EntityModel {
        class_name: simple,
        table,
        table_declared: declared_table.is_some(),
        columns,
        declared_names,
        skipped,
        primary_key,
        version_column,
        logic_delete_column,
    }
}

/// Reads a whole inheritance chain in one model.
///
/// `texts` is ordered **subclass first**: `texts[0]` is the class the wrapper
/// names, each further item is the next ancestor up. The result carries
/// `class_name`'s name and table and the columns of every level, parents in
/// front (see [`EntityModel::absorb_parent`]). Levels the caller could not read
/// are simply absent, which is why the command layer also reports
/// `unread_parents` — an absent parent must never read as "no such field".
pub fn parse_entity_chain(class_name: &str, texts: &[&str]) -> EntityModel {
    let simple = simple_name(class_name);
    let mut levels: Vec<EntityModel> = Vec::with_capacity(texts.len());
    for (depth, text) in texts.iter().enumerate() {
        // Only the class the caller named keeps its own name: an ancestor's
        // name feeds nothing but its own table, which the merge drops.
        let name = if depth == 0 {
            simple.clone()
        } else {
            superclass_of(text).unwrap_or_else(|| simple.clone())
        };
        levels.push(parse_entity(&name, text));
    }
    let mut merged: Option<EntityModel> = None;
    // Root first: each step merges the level already accumulated (the parent)
    // into the next level down (the child), so the child's declarations win.
    for model in levels.into_iter().rev() {
        merged = Some(match merged {
            None => model,
            Some(parent) => {
                let mut child = model;
                child.absorb_parent(&parent);
                child
            }
        });
    }
    match merged {
        Some(model) => model,
        None => parse_entity(&simple, ""),
    }
}

/// The simple name of the direct superclass in a class header:
/// `class User extends BaseEntity` → `Some("BaseEntity")`.
///
/// Generic arguments are dropped (`BaseEntity<Long>` → `BaseEntity`) and a
/// qualified name keeps its last segment (`com.x.BaseEntity` → `BaseEntity`),
/// which is what the project lookup matches on. `implements` is not followed —
/// an interface declares no instance field — and a type that is not declared
/// with `class` (an `interface`, `enum` or `record`) yields `None`.
pub fn superclass_of(java: &str) -> Option<String> {
    let bytes = java.as_bytes();
    let mut paren = 0i32;
    let mut angle = 0i32;
    let mut declared_with_class = false;
    let mut extends_at: Option<usize> = None;
    let mut index = 0usize;
    while index < bytes.len() {
        match bytes[index] {
            b'"' => index = skip_quoted(bytes, index, b'"'),
            b'\'' => index = skip_quoted(bytes, index, b'\''),
            b'/' if bytes.get(index + 1) == Some(&b'/') => {
                while index < bytes.len() && bytes[index] != b'\n' {
                    index += 1;
                }
            }
            b'/' if bytes.get(index + 1) == Some(&b'*') => {
                index += 2;
                while index + 1 < bytes.len() && !(bytes[index] == b'*' && bytes[index + 1] == b'/')
                {
                    index += 1;
                }
                index = (index + 2).min(bytes.len());
            }
            // A `{` outside parentheses opens the class body: the header ended.
            b'{' if paren == 0 => break,
            b'(' => {
                paren += 1;
                index += 1;
            }
            b')' => {
                paren = (paren - 1).max(0);
                index += 1;
            }
            b'<' => {
                angle += 1;
                index += 1;
            }
            b'>' => {
                angle = (angle - 1).max(0);
                index += 1;
            }
            _ => match header_word(java, index) {
                // A type parameter's bound (`<T extends Comparable<T>>`) is
                // inside angle brackets and is not this class's superclass.
                Some("extends") if paren == 0 && angle == 0 => {
                    extends_at = Some(index + "extends".len());
                    index += "extends".len();
                }
                Some("class") if paren == 0 && angle == 0 => {
                    declared_with_class = true;
                    index += "class".len();
                }
                Some(word @ ("interface" | "enum" | "record")) if paren == 0 && angle == 0 => {
                    declared_with_class = false;
                    index += word.len();
                }
                Some(word) => index += word.len(),
                None => index += 1,
            },
        }
    }
    if !declared_with_class {
        return None;
    }
    let start = extends_at?;
    let mut cursor = start;
    // Whitespace and block comments may sit between `extends` and the name.
    loop {
        while cursor < bytes.len() && bytes[cursor].is_ascii_whitespace() {
            cursor += 1;
        }
        if bytes.get(cursor) == Some(&b'/') && bytes.get(cursor + 1) == Some(&b'*') {
            cursor += 2;
            while cursor + 1 < bytes.len() && !(bytes[cursor] == b'*' && bytes[cursor + 1] == b'/')
            {
                cursor += 1;
            }
            cursor = (cursor + 2).min(bytes.len());
            continue;
        }
        break;
    }
    let name_start = cursor;
    while cursor < bytes.len()
        && (bytes[cursor].is_ascii_alphanumeric() || matches!(bytes[cursor], b'_' | b'$' | b'.'))
    {
        cursor += 1;
    }
    let qualified = java.get(name_start..cursor)?.trim_end_matches('.');
    if qualified.is_empty() {
        return None;
    }
    Some(simple_name(qualified))
}

/// The name of the type this source declares: `public class User {` → `User`.
///
/// Same header scan as [`superclass_of`] (strings, comments, parentheses and
/// type parameters are skipped, and the first `{` outside parentheses ends the
/// header), so this reads exactly the declaration Java itself reads. Annotations
/// in front of the type — `@TableName("sys_user")` with its argument list — are
/// walked over rather than mistaken for the declaration.
///
/// The caller needs it to name the entity: `generate-crud` reads the class the
/// file declares instead of the file's name, so a `User.java` holding
/// `class SysUser` still derives `sys_user` the way MyBatis-Plus does.
pub fn declared_type_name(java: &str) -> Option<String> {
    let bytes = java.as_bytes();
    let mut paren = 0i32;
    let mut angle = 0i32;
    let mut index = 0usize;
    while index < bytes.len() {
        match bytes[index] {
            b'"' => index = skip_quoted(bytes, index, b'"'),
            b'\'' => index = skip_quoted(bytes, index, b'\''),
            b'/' if bytes.get(index + 1) == Some(&b'/') => {
                while index < bytes.len() && bytes[index] != b'\n' {
                    index += 1;
                }
            }
            b'/' if bytes.get(index + 1) == Some(&b'*') => {
                index += 2;
                while index + 1 < bytes.len() && !(bytes[index] == b'*' && bytes[index + 1] == b'/')
                {
                    index += 1;
                }
                index = (index + 2).min(bytes.len());
            }
            // The body opened: the declaration is behind us.
            b'{' if paren == 0 => break,
            b'(' => {
                paren += 1;
                index += 1;
            }
            b')' => {
                paren = (paren - 1).max(0);
                index += 1;
            }
            b'<' => {
                angle += 1;
                index += 1;
            }
            b'>' => {
                angle = (angle - 1).max(0);
                index += 1;
            }
            _ => match header_word(java, index) {
                Some(word @ ("class" | "interface" | "enum" | "record"))
                    if paren == 0 && angle == 0 =>
                {
                    let mut cursor = index + word.len();
                    while cursor < bytes.len() && bytes[cursor].is_ascii_whitespace() {
                        cursor += 1;
                    }
                    let start = cursor;
                    while cursor < bytes.len()
                        && (bytes[cursor].is_ascii_alphanumeric()
                            || matches!(bytes[cursor], b'_' | b'$'))
                    {
                        cursor += 1;
                    }
                    return java
                        .get(start..cursor)
                        .map(str::to_string)
                        .filter(|name| !name.is_empty());
                }
                Some(word) => index += word.len(),
                None => index += 1,
            },
        }
    }
    None
}

/// The identifier starting at `index`, when a word starts there.
fn header_word(java: &str, index: usize) -> Option<&str> {
    let bytes = java.as_bytes();
    let first = *bytes.get(index)?;
    if !(first.is_ascii_alphabetic() || first == b'_' || first == b'$') {
        return None;
    }
    if index > 0 {
        let previous = bytes[index - 1];
        if previous.is_ascii_alphanumeric() || matches!(previous, b'_' | b'$') {
            return None;
        }
    }
    let mut end = index;
    while end < bytes.len()
        && (bytes[end].is_ascii_alphanumeric() || matches!(bytes[end], b'_' | b'$'))
    {
        end += 1;
    }
    java.get(index..end)
}

/// Whether a skip entry names `field` (`collection field: roles` → `roles`).
/// Skip reasons embed the declaration, so the name is matched as a whole word.
fn mentions(entry: &str, field: &str) -> bool {
    entry
        .split(|ch: char| !(ch.is_alphanumeric() || ch == '_' || ch == '$'))
        .any(|word| word == field)
}

/// `com.example.user.User` → `User`; also strips a trailing `.class`.
pub fn simple_name(class_name: &str) -> String {
    let name = class_name.trim().trim_end_matches(".class");
    name.rsplit(['.', '$']).next().unwrap_or(name).to_string()
}

/// MyBatis-Plus's `StringUtils.camelToUnderline` (3.3.1 / 3.5.2 / 3.5.18 are
/// byte-for-byte the same): every upper-case letter after the first character
/// gets an underscore, then everything is lower-cased. It is the naive rule —
/// a run of capitals is *not* one word — so `URLPath` → `u_r_l_path`,
/// `userID` → `user_i_d`, `UserDO` → `user_d_o`, while `userName` →
/// `user_name`. Both the table and the column defaults come from it, so this
/// is what the library really queries for an entity with no `@TableName` /
/// `@TableField`.
pub fn camel_to_snake(name: &str) -> String {
    let mut out = String::with_capacity(name.len() + 4);
    for (index, ch) in name.chars().enumerate() {
        if index > 0 && ch.is_uppercase() {
            out.push('_');
        }
        out.extend(ch.to_lowercase());
    }
    out
}

/// Best-effort SQL type for a Java field type; empty when it is not a scalar.
fn sql_type_for(java_type: &str) -> String {
    let bare = java_type.trim();
    let name = simple_name(bare);
    match name.as_str() {
        "String" | "CharSequence" | "Character" | "char" => "varchar",
        "Integer" | "int" => "int",
        "Long" | "long" | "BigInteger" => "bigint",
        "Short" | "short" => "smallint",
        "Byte" | "byte" => "tinyint",
        "Boolean" | "boolean" => "tinyint",
        "Double" | "double" | "Float" | "float" | "BigDecimal" => "decimal",
        "LocalDate" | "Date" => "date",
        "LocalDateTime" => "datetime",
        "LocalTime" | "Time" => "time",
        "Timestamp" | "Instant" | "ZonedDateTime" | "OffsetDateTime" => "timestamp",
        _ if bare.ends_with("[]") && bare.starts_with("byte") => "varbinary",
        _ => "",
    }
    .to_string()
}

/// One `;`-terminated statement of the class body: its annotations and the
/// remaining declaration text. Statements that are not fields (methods, …) are
/// returned too; [`read_field`] rejects them.
fn field_declarations(java: &str) -> Vec<(Vec<String>, String)> {
    let bytes = java.as_bytes();
    let mut out = Vec::new();
    let mut depth = 0i32;
    let mut start = 0usize;
    let mut index = 0usize;
    while index < bytes.len() {
        match bytes[index] {
            b'"' => index = skip_quoted(bytes, index, b'"'),
            b'\'' => index = skip_quoted(bytes, index, b'\''),
            b'/' if bytes.get(index + 1) == Some(&b'/') => {
                while index < bytes.len() && bytes[index] != b'\n' {
                    index += 1;
                }
            }
            b'/' if bytes.get(index + 1) == Some(&b'*') => {
                index += 2;
                while index + 1 < bytes.len() && !(bytes[index] == b'*' && bytes[index + 1] == b'/')
                {
                    index += 1;
                }
                index = (index + 2).min(bytes.len());
            }
            b'{' => {
                depth += 1;
                if depth == 1 {
                    // The class body opens here; nothing before it is a field.
                    start = index + 1;
                }
                index += 1;
            }
            b'}' => {
                depth = (depth - 1).max(0);
                if depth == 0 {
                    start = index + 1;
                }
                index += 1;
            }
            b';' if depth == 1 => {
                let statement = &java[start..index];
                let trimmed = statement.trim();
                if !trimmed.is_empty() {
                    let (annotations, rest) = split_annotations(trimmed);
                    out.push((annotations, rest));
                }
                start = index + 1;
                index += 1;
            }
            _ => index += 1,
        }
    }
    out
}

/// Separates leading `@Name` / `@Name(...)` spans from a declaration.
fn split_annotations(text: &str) -> (Vec<String>, String) {
    let bytes = text.as_bytes();
    let mut annotations = Vec::new();
    let mut rest = String::new();
    let mut index = 0usize;
    while index < bytes.len() {
        if bytes[index] == b'"' || bytes[index] == b'\'' {
            // A literal is copied through: an `@` inside it is not an annotation.
            let quote = bytes[index];
            let end = skip_quoted(bytes, index, quote);
            rest.push_str(&text[index..end]);
            index = end;
            continue;
        }
        if bytes[index] == b'@' {
            let name_start = index + 1;
            let mut cursor = name_start;
            while cursor < bytes.len()
                && (bytes[cursor].is_ascii_alphanumeric() || bytes[cursor] == b'_')
            {
                cursor += 1;
            }
            let name = &text[name_start..cursor];
            if name.is_empty() {
                rest.push('@');
                index += 1;
                continue;
            }
            let mut probe = cursor;
            while probe < bytes.len() && bytes[probe].is_ascii_whitespace() {
                probe += 1;
            }
            let mut end = cursor;
            if probe < bytes.len() && bytes[probe] == b'(' {
                match skip_parens(bytes, probe) {
                    Some(after) => end = after,
                    None => {
                        rest.push_str(&text[index..]);
                        break;
                    }
                }
            }
            annotations.push(format!("@{}", &text[name_start..end]));
            index = end;
            continue;
        }
        let ch = text[index..].chars().next().unwrap_or('\0');
        rest.push(ch);
        index += ch.len_utf8();
    }
    (annotations, rest)
}

fn skip_parens(bytes: &[u8], start: usize) -> Option<usize> {
    let mut depth = 0i32;
    let mut index = start;
    while index < bytes.len() {
        match bytes[index] {
            b'(' => depth += 1,
            b')' => {
                depth -= 1;
                if depth == 0 {
                    return Some(index + 1);
                }
            }
            b'"' => {
                index = skip_quoted(bytes, index, b'"');
                continue;
            }
            b'\'' => {
                index = skip_quoted(bytes, index, b'\'');
                continue;
            }
            _ => {}
        }
        index += 1;
    }
    None
}

fn skip_quoted(bytes: &[u8], start: usize, quote: u8) -> usize {
    let mut index = start + 1;
    while index < bytes.len() {
        if bytes[index] == b'\\' {
            index += 2;
            continue;
        }
        if bytes[index] == quote {
            return index + 1;
        }
        index += 1;
    }
    bytes.len()
}

/// One class-body statement before the column decision is final.
///
/// The split matters for inheritance: the name is known even when the
/// statement never becomes a column, so a subclass `static` field can still
/// claim its name and keep the parent's same-named instance field out of the
/// projection (the reference collector's order — placeholder first, filter
/// second, `EntityFieldCollector.kt`).
struct RawField {
    /// The field name, when the statement declares one.
    name: Option<String>,
    /// The column, when the statement is a mapped field.
    column: Option<EntityColumn>,
    /// Why the statement is not a column (`static`, `collection`, …).
    skip: Option<String>,
    /// True when the statement carries `@TableId(…)`.
    table_id: bool,
    /// True when the statement carries `@Version`.
    version: bool,
    /// True when the statement carries `@TableLogic`.
    logic_delete: bool,
}

/// Every class-body statement of `java`, decided but not yet deduplicated.
fn raw_fields(java: &str) -> Vec<RawField> {
    field_declarations(java)
        .iter()
        .map(|(annotations, declaration)| read_raw_field(annotations, declaration))
        .collect()
}

/// Turns one class-body statement into a [`RawField`].
fn read_raw_field(annotations: &[String], declaration: &str) -> RawField {
    let skipped = |name: Option<String>, reason: String| RawField {
        name,
        column: None,
        skip: Some(reason),
        table_id: false,
        version: false,
        logic_delete: false,
    };
    // Drop the initializer; a field's name precedes `=`. A `(` before it means
    // this is a method declaration (an interface-style entity), not a field.
    let head = declaration.split('=').next().unwrap_or(declaration).trim();
    if head.contains('(') {
        return skipped(None, format!("method: {}", declaration.trim()));
    }
    let tokens: Vec<&str> = head.split_whitespace().collect();
    if tokens.len() < 2 {
        return skipped(None, format!("not a field: {}", declaration.trim()));
    }
    let field = tokens[tokens.len() - 1].trim_matches(|c: char| c == ';' || c == ',');
    if !is_identifier(field) {
        return skipped(None, format!("no field name: {}", declaration.trim()));
    }
    let name = Some(field.to_string());
    if tokens.iter().any(|token| {
        matches!(
            *token,
            "static" | "transient" | "class" | "interface" | "enum"
        )
    }) {
        return skipped(
            name,
            format!("static or nested type: {}", declaration.trim()),
        );
    }
    let java_type = tokens[tokens.len() - 2];
    if java_type.contains('<') || java_type.ends_with("[]") && !java_type.starts_with("byte") {
        return skipped(name, format!("collection field: {field}"));
    }

    // `@TableField(exist = false)` is not a column.
    if annotation_args(annotations, "TableField").is_some_and(|args| {
        args.contains("exist") && (args.contains("exist = false") || args.contains("exist=false"))
    }) {
        return skipped(name, format!("@TableField(exist = false): {field}"));
    }
    let declared = annotation_args(annotations, "TableField")
        .and_then(|args| first_string(&args))
        .or_else(|| annotation_args(annotations, "TableId").and_then(|args| first_string(&args)));
    let column = match &declared {
        Some(column) => column.clone(),
        None => camel_to_snake(field),
    };
    RawField {
        name,
        column: Some(EntityColumn {
            field: field.to_string(),
            column,
            sql_type: sql_type_for(java_type),
            declared: declared.is_some(),
        }),
        skip: None,
        table_id: annotation_args(annotations, "TableId").is_some(),
        version: has_annotation(annotations, "Version"),
        logic_delete: has_annotation(annotations, "TableLogic"),
    }
}

fn is_identifier(text: &str) -> bool {
    let mut chars = text.chars();
    match chars.next() {
        Some(first) if first.is_alphabetic() || first == '_' || first == '$' => {}
        _ => return false,
    }
    chars.all(|c| c.is_alphanumeric() || c == '_' || c == '$')
}

/// The argument list of `@<name>(…)` in a declaration's annotations.
fn annotation_args(annotations: &[String], name: &str) -> Option<String> {
    annotations.iter().find_map(|annotation| {
        let rest = annotation.strip_prefix('@')?;
        let rest = rest.strip_prefix(name)?;
        let inner = rest.trim().strip_prefix('(')?.strip_suffix(')')?;
        Some(inner.to_string())
    })
}

/// True when `@<name>` is present, with or without an argument list.
///
/// [`annotation_args`] needs the parentheses, so it cannot see the bare form
/// (`@Version`, `@TableLogic`) — which is the form these two annotations are
/// normally written in.
fn has_annotation(annotations: &[String], name: &str) -> bool {
    annotations.iter().any(|annotation| {
        annotation
            .strip_prefix('@')
            .and_then(|rest| rest.strip_prefix(name))
            .is_some_and(|rest| {
                let rest = rest.trim_start();
                rest.is_empty() || rest.starts_with('(')
            })
    })
}

/// Every argument list of `@<name>(…)` occurrences, in source order.
fn annotation_arg_lists(java: &str, name: &str) -> Vec<String> {
    let needle = format!("@{name}");
    let mut out = Vec::new();
    let mut from = 0usize;
    while let Some(found) = java[from..].find(&needle) {
        let start = from + found + needle.len();
        from = start;
        let bytes = java.as_bytes();
        let mut probe = start;
        while probe < bytes.len() && bytes[probe].is_ascii_whitespace() {
            probe += 1;
        }
        if probe >= bytes.len() || bytes[probe] != b'(' {
            continue;
        }
        let Some(end) = skip_parens(bytes, probe) else {
            continue;
        };
        out.push(java[probe + 1..end - 1].to_string());
        from = end;
    }
    out
}

/// The table of `@TableName("t")` / `@TableName(value = "t")`.
///
/// `@TableName(schema = "app")` names no table: the positional or `value`
/// literal is what the annotation means, and anything else leaves the table
/// derived (a decision, reported through [`EntityModel::table_declared`]).
fn annotation_value(java: &str, name: &str) -> Option<String> {
    for args in annotation_arg_lists(java, name) {
        let trimmed = args.trim();
        if trimmed.starts_with('"') {
            return first_string(trimmed);
        }
        if let Some(equals) = value_equals(&args) {
            return first_string(&args[equals..]);
        }
    }
    None
}

/// The offset of the `=` that assigns the `value` attribute, if it is named.
fn value_equals(args: &str) -> Option<usize> {
    let bytes = args.as_bytes();
    let mut index = 0usize;
    while index + 5 <= bytes.len() {
        if &args[index..index + 5] == "value" {
            let boundary_before = index == 0
                || bytes[index - 1].is_ascii_whitespace()
                || bytes[index - 1] == b','
                || bytes[index - 1] == b'(';
            if boundary_before {
                let mut probe = index + 5;
                while probe < bytes.len() && bytes[probe].is_ascii_whitespace() {
                    probe += 1;
                }
                if probe < bytes.len() && bytes[probe] == b'=' {
                    return Some(probe + 1);
                }
            }
        }
        index += 1;
    }
    None
}

/// The first `"…"` literal in `text`, with Java escapes decoded.
fn first_string(text: &str) -> Option<String> {
    let bytes = text.as_bytes();
    let start = bytes.iter().position(|b| *b == b'"')?;
    let end = skip_quoted(bytes, start, b'"');
    let raw = text.get(start + 1..end.checked_sub(1)?)?;
    Some(unescape(raw))
}

fn unescape(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let mut chars = raw.chars();
    while let Some(ch) = chars.next() {
        if ch != '\\' {
            out.push(ch);
            continue;
        }
        match chars.next() {
            Some('n') => out.push('\n'),
            Some('t') => out.push('\t'),
            Some('r') => out.push('\r'),
            Some(other) => out.push(other),
            None => break,
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    const ENTITY: &str = r#"
package com.example.entity;

import com.baomidou.mybatisplus.annotation.TableField;
import com.baomidou.mybatisplus.annotation.TableId;
import com.baomidou.mybatisplus.annotation.TableName;

@TableName("sys_user")
public class User extends BaseEntity {
    @TableId("id")
    private Long id;

    @TableField("user_name")
    private String userName;

    private Integer age;

    @TableField(exist = false)
    private String token;

    private static final long serialVersionUID = 1L;

    private transient String cache;

    private java.util.List<Role> roles;

    public String getUserName() {
        return userName;
    }

    public void setUserName(String userName) {
        this.userName = userName;
    }
}
"#;

    #[test]
    fn declared_table_and_columns_are_read() {
        let model = parse_entity("com.example.entity.User", ENTITY);
        assert_eq!(model.class_name, "User");
        assert_eq!(model.table, "sys_user");
        assert!(model.table_declared);
        let fields: Vec<&str> = model.columns.iter().map(|c| c.field.as_str()).collect();
        assert_eq!(fields, ["id", "userName", "age"]);
        assert_eq!(model.columns[0].column, "id");
        assert_eq!(model.columns[1].column, "user_name");
        assert_eq!(model.columns[2].column, "age");
        assert!(model.columns[0].declared);
        assert!(model.columns[1].declared);
        assert!(!model.columns[2].declared, "age has no @TableField");
        assert!(!model.fully_declared(), "age derives its column");
        assert_eq!(model.columns[1].sql_type, "varchar");
        assert_eq!(model.columns[2].sql_type, "int");
    }

    #[test]
    fn static_transient_collection_and_exist_false_are_skipped_not_rendered() {
        let model = parse_entity("User", ENTITY);
        let skipped = model.skipped.join("\n");
        assert!(skipped.contains("serialVersionUID"), "{skipped}");
        assert!(skipped.contains("cache"), "{skipped}");
        assert!(skipped.contains("roles"), "{skipped}");
        assert!(skipped.contains("token"), "{skipped}");
        assert!(model.columns.iter().all(|c| c.field != "token"));
        assert!(model.columns.iter().all(|c| c.field != "roles"));
        // Methods with a body never reach the field reader at all.
        assert!(model.columns.iter().all(|c| c.field != "getUserName"));
    }

    #[test]
    fn a_class_without_annotations_uses_mybatis_plus_defaults() {
        let java = "public class OrderItem {\n  private Long id;\n  private String productName;\n}";
        let model = parse_entity("OrderItem", java);
        assert_eq!(model.table, "order_item");
        assert!(!model.table_declared);
        assert_eq!(model.columns[1].column, "product_name");
        assert!(!model.fully_declared());
        assert_eq!(model.derived_fields(), ["id", "productName"]);
    }

    #[test]
    fn fully_declared_is_true_only_when_every_column_is_annotated() {
        let java = r#"
@TableName("t_user")
class U {
    @TableField("uid") private Long id;
}"#;
        let model = parse_entity("U", java);
        assert!(model.fully_declared(), "{model:?}");
    }

    #[test]
    fn table_name_value_form_and_schema_form() {
        let model = parse_entity("U", r#"@TableName(value = "t_user") class U { }"#);
        assert_eq!(model.table, "t_user");
        assert!(model.table_declared);

        let no_literal = parse_entity("UserProfile", r#"@TableName(schema = "app") class U { }"#);
        assert_eq!(no_literal.table, "user_profile");
        assert!(!no_literal.table_declared);
    }

    #[test]
    fn the_declared_type_name_is_the_one_java_reads() {
        assert_eq!(
            declared_type_name("public class User {\n}"),
            Some("User".to_string())
        );
        assert_eq!(
            declared_type_name(
                "package a.b;\n\nimport x.Y;\n\n@TableName(\"t\")\npublic final class SysUser extends Base<User> implements Z {\n}"
            ),
            Some("SysUser".to_string())
        );
        assert_eq!(
            declared_type_name("public record Point(int x, int y) { }"),
            Some("Point".to_string())
        );
        assert_eq!(
            declared_type_name("public enum Kind { A, B }"),
            Some("Kind".to_string())
        );
        assert_eq!(
            declared_type_name("@interface Marker { }"),
            Some("Marker".to_string())
        );
        // An annotation's argument list is walked over, not mistaken for the
        // declaration: `@TableName(value = "t_user")` has parentheses.
        assert_eq!(
            declared_type_name("@TableName(value = \"class Fake\") class Real { }"),
            Some("Real".to_string())
        );
        // Comments and string literals do not declare anything.
        assert_eq!(
            declared_type_name("// class Ghost\n/* class AlsoGhost */\nclass Real { }"),
            Some("Real".to_string())
        );
        assert_eq!(
            declared_type_name("class S { String s = \"class Nope\"; }"),
            Some("S".to_string())
        );
        // A type parameter bound is not a declaration.
        assert_eq!(
            declared_type_name("class Box<T extends Comparable<T>> { }"),
            Some("Box".to_string())
        );
        // A body-less fragment declares nothing.
        assert_eq!(declared_type_name(""), None);
        assert_eq!(declared_type_name("package a.b;"), None);
    }

    #[test]
    fn camel_to_snake_matches_the_library_rule() {
        // `camelToUnderline` puts an underscore before every capital after the
        // first character; a run of capitals is not collapsed into one word.
        assert_eq!(camel_to_snake("userName"), "user_name");
        assert_eq!(camel_to_snake("createdAt"), "created_at");
        assert_eq!(camel_to_snake("userID"), "user_i_d");
        assert_eq!(camel_to_snake("id"), "id");
        assert_eq!(camel_to_snake("URL"), "u_r_l");
        assert_eq!(camel_to_snake("URLPath"), "u_r_l_path");
        assert_eq!(camel_to_snake("UserDO"), "user_d_o");
        assert_eq!(camel_to_snake("a1B"), "a1_b");
    }

    #[test]
    fn simple_name_strips_package_and_class_suffix() {
        assert_eq!(simple_name("com.example.User"), "User");
        assert_eq!(simple_name("com.example.User.class"), "User");
        assert_eq!(simple_name("Outer$Inner"), "Inner");
    }

    #[test]
    fn the_projection_carries_every_kept_field() {
        let model = parse_entity("User", ENTITY);
        let columns = model.columns();
        assert_eq!(columns.table, "sys_user");
        assert_eq!(columns.column_for("userName"), Some("user_name"));
        assert_eq!(columns.column_for("token"), None);
    }

    #[test]
    fn version_and_table_logic_are_read_from_the_bare_annotations() {
        let java = r#"
@TableName("t_order")
class Order {
    @TableId("id") private Long id;
    @Version private Integer version;
    @TableLogic private Integer deleted;
}"#;
        let model = parse_entity("Order", java);
        assert_eq!(model.version_column.as_deref(), Some("version"));
        assert_eq!(model.logic_delete_column.as_deref(), Some("deleted"));
        let columns = model.columns();
        assert_eq!(columns.intercepts.version.as_deref(), Some("version"));
        assert_eq!(columns.intercepts.logic_delete.as_deref(), Some("deleted"));
        assert_eq!(columns.intercepts.logic_delete_value, "0");
    }

    #[test]
    fn version_and_table_logic_columns_follow_table_field_and_snake_case() {
        let java = r#"
class Order {
    @Version @TableField("ver") private Integer version;
    @TableLogic private Integer isDeleted;
}"#;
        let model = parse_entity("Order", java);
        // `@TableField` renames win, exactly like a plain column.
        assert_eq!(model.version_column.as_deref(), Some("ver"));
        // No `@TableField`: the field name's snake_case is the column.
        assert_eq!(model.logic_delete_column.as_deref(), Some("is_deleted"));

        let renamed = parse_entity(
            "Order",
            r#"class Order { @TableLogic @TableField("del_flag") private Integer flag; }"#,
        );
        assert_eq!(renamed.logic_delete_column.as_deref(), Some("del_flag"));
    }

    #[test]
    fn a_class_without_version_or_table_logic_has_no_intercepts() {
        let model = parse_entity("User", ENTITY);
        assert_eq!(model.version_column, None);
        assert_eq!(model.logic_delete_column, None);
        assert_eq!(model.columns().intercepts.version, None);
    }

    #[test]
    fn the_value_attributes_of_table_logic_are_ignored() {
        // The reference only tests for the annotation's presence; `value` /
        // `delval` never reach the rendered condition (the value is a setting).
        let java = r#"
class Order {
    @TableLogic(value = "N", delval = "Y") private String deleted;
}"#;
        let model = parse_entity("Order", java);
        assert_eq!(model.logic_delete_column.as_deref(), Some("deleted"));
        assert_eq!(model.columns().intercepts.logic_delete_value, "0");
    }

    #[test]
    fn a_bodyless_class_yields_no_columns_and_never_panics() {
        let model = parse_entity("Empty", "public class Empty { }");
        assert!(model.columns.is_empty());
        assert_eq!(model.table, "empty");
        assert!(parse_entity("Empty", "").columns.is_empty());
    }

    // -----------------------------------------------------------------
    // Inheritance (T-D303): `extends` is followed, `implements` is not.
    // -----------------------------------------------------------------

    const BASE: &str = r#"
package com.example.entity;

public class BaseEntity {
    private String username;

    private Integer age;
}
"#;

    const USER: &str = r#"
package com.example.entity;

import com.baomidou.mybatisplus.annotation.TableName;

@TableName("sys_user")
public class User extends BaseEntity {
    private String status;
}
"#;

    #[test]
    fn superclass_of_reads_every_class_header_shape() {
        // Plain.
        assert_eq!(
            superclass_of("public class User extends BaseEntity { }").as_deref(),
            Some("BaseEntity")
        );
        // Generic arguments are dropped from both sides.
        assert_eq!(
            superclass_of("class User<T> extends BaseEntity<Long> implements Serializable { }")
                .as_deref(),
            Some("BaseEntity")
        );
        // A qualified name keeps its last segment.
        assert_eq!(
            superclass_of("class User extends com.x.y.BaseEntity { }").as_deref(),
            Some("BaseEntity")
        );
        // The header may break across lines, annotations and all.
        assert_eq!(
            superclass_of("@TableName(\"t\")\npublic final class User\n    extends\n        BaseEntity\n    implements Serializable\n{ }")
                .as_deref(),
            Some("BaseEntity")
        );
        // No extends at all.
        assert_eq!(
            superclass_of("class User implements Serializable { }"),
            None
        );
        assert_eq!(superclass_of(""), None);
    }

    #[test]
    fn superclass_of_ignores_type_bounds_comments_and_non_class_types() {
        // `<T extends Comparable<T>>` is a type parameter's bound, not a parent.
        assert_eq!(
            superclass_of("class User<T extends Comparable<T>> extends BaseEntity { }").as_deref(),
            Some("BaseEntity")
        );
        assert_eq!(
            superclass_of("class User extends /* inline */ BaseEntity { }").as_deref(),
            Some("BaseEntity")
        );
        // An interface extends interfaces: no instance field to inherit.
        assert_eq!(
            superclass_of("public interface Node extends Base { }"),
            None
        );
        assert_eq!(superclass_of("public enum Kind implements Code { }"), None);
    }

    #[test]
    fn two_generation_chain_puts_the_parent_fields_first() {
        let model = parse_entity_chain("User", &[USER, BASE]);
        assert_eq!(model.class_name, "User");
        assert_eq!(model.table, "sys_user");
        let fields: Vec<&str> = model.columns.iter().map(|c| c.field.as_str()).collect();
        assert_eq!(fields, ["username", "age", "status"], "{model:?}");
        assert_eq!(model.columns[0].column, "username");
        assert_eq!(model.columns[1].column, "age");
        assert_eq!(model.columns[2].column, "status");
    }

    #[test]
    fn three_generation_chain_keeps_every_level() {
        let root = "class Root { private String tenant; }";
        let middle = "class Middle extends Root { private String code; }";
        let leaf = "class Leaf extends Middle { private String name; }";
        let model = parse_entity_chain("Leaf", &[leaf, middle, root]);
        let fields: Vec<&str> = model.columns.iter().map(|c| c.field.as_str()).collect();
        assert_eq!(fields, ["tenant", "code", "name"], "{model:?}");
    }

    #[test]
    fn a_subclass_declaration_wins_over_the_parent_namesake() {
        let parent = r#"class BaseEntity {
            @TableField("base_status")
            private String status;
            private String username;
        }"#;
        let child = r#"class User extends BaseEntity {
            @TableField("user_status")
            private String status;
        }"#;
        let model = parse_entity_chain("User", &[child, parent]);
        let statuses: Vec<&EntityColumn> = model
            .columns
            .iter()
            .filter(|column| column.field == "status")
            .collect();
        assert_eq!(statuses.len(), 1, "{model:?}");
        assert_eq!(statuses[0].column, "user_status");
        assert!(
            model
                .columns
                .iter()
                .any(|column| column.field == "username")
        );
    }

    #[test]
    fn parent_skip_rules_apply_to_the_parent_body_too() {
        let parent = r#"class BaseEntity {
            private static final long serialVersionUID = 1L;
            private transient String cache;
            private java.util.List<Role> roles;
            @TableField(exist = false)
            private String token;
            private String username;
        }"#;
        let child = "class User extends BaseEntity { private String status; }";
        let model = parse_entity_chain("User", &[child, parent]);
        let skipped = model.skipped.join("\n");
        assert!(skipped.contains("serialVersionUID"), "{skipped}");
        assert!(skipped.contains("cache"), "{skipped}");
        assert!(skipped.contains("roles"), "{skipped}");
        assert!(skipped.contains("token"), "{skipped}");
        let fields: Vec<&str> = model.columns.iter().map(|c| c.field.as_str()).collect();
        assert_eq!(fields, ["username", "status"], "{model:?}");
    }

    #[test]
    fn a_subclass_static_field_claims_its_name_before_the_filter() {
        // The reference collects names first and filters after
        // (`EntityFieldCollectorTest.kt`: the subclass `static` field hides the
        // parent's instance field; the column is not produced at all).
        let parent = r#"class BaseEntity {
            private String status;
            private String username;
        }"#;
        let child = r#"class User extends BaseEntity {
            private static String status;
            private String nickname;
        }"#;
        let model = parse_entity_chain("User", &[child, parent]);
        let fields: Vec<&str> = model.columns.iter().map(|c| c.field.as_str()).collect();
        assert_eq!(fields, ["username", "nickname"], "{model:?}");
        assert!(model.declared_names.iter().any(|name| name == "status"));
        assert!(model.skipped.iter().any(|reason| reason.contains("status")));
    }

    #[test]
    fn the_primary_key_is_inherited_when_the_subclass_declares_none() {
        let parent = r#"class BaseEntity {
            @TableId("id")
            private Long id;
        }"#;
        let child = "class User extends BaseEntity { private String status; }";
        let model = parse_entity_chain("User", &[child, parent]);
        assert_eq!(model.primary_key.as_deref(), Some("id"), "{model:?}");

        // The subclass's own `@TableId` stays authoritative.
        let own = r#"class User extends BaseEntity {
            @TableId("uid")
            private Long id;
        }"#;
        let model = parse_entity_chain("User", &[own, parent]);
        assert_eq!(model.primary_key.as_deref(), Some("uid"), "{model:?}");
    }

    #[test]
    fn a_parent_version_or_logic_delete_carries_over_unless_the_child_hides_it() {
        // The parent declares both annotations; a child that only adds fields of
        // its own keeps them.
        let parent = r#"class BaseEntity {
            @Version
            private Integer version;
            @TableLogic
            private Integer deleted;
        }"#;
        let open = r#"@TableName("sys_user")
        class User extends BaseEntity { private String username; }"#;
        let model = parse_entity_chain("User", &[open, parent]);
        assert_eq!(
            model.version_column.as_deref(),
            Some("version"),
            "{model:?}"
        );
        assert_eq!(
            model.logic_delete_column.as_deref(),
            Some("deleted"),
            "{model:?}"
        );

        // A child that hides a same-named field decides the annotations too: the
        // parent's copy is not the one MyBatis-Plus reads (the D254 fixture).
        let hidden = r#"@TableName("sys_user")
        class User extends BaseEntity {
            private Integer version;
            private Integer deleted;
        }"#;
        let model = parse_entity_chain("User", &[hidden, parent]);
        assert_eq!(model.version_column, None, "{model:?}");
        assert_eq!(model.logic_delete_column, None, "{model:?}");
    }

    #[test]
    fn fully_declared_follows_the_merged_projection() {
        let derived_parent = r#"class BaseEntity {
            private String username;
        }"#;
        let child = r#"@TableName("sys_user")
        class User extends BaseEntity { }"#;
        assert!(!parse_entity_chain("User", &[child, derived_parent]).fully_declared());

        let declared_parent = r#"class BaseEntity {
            @TableField("user_name")
            private String username;
        }"#;
        assert!(parse_entity_chain("User", &[child, declared_parent]).fully_declared());
    }

    // The demo project's T-D254 repro pair, fields and annotations only:
    // `mybatis-plus-demo/src/main/java/cn/song/mybatisplusdemo/repro/d254/`
    // `D254BaseEntity.java` and `D254UserEntity.java`.
    const D254_BASE: &str = r#"
package cn.song.mybatisplusdemo.repro.d254;

public class D254BaseEntity {
    private static final long serialVersionUID = 1L;
    public static final String TABLE_NAME = "d254_user";
    private static final String LOG_TAG = "d254";

    @TableId("id")
    private Long id;

    @TableField(fill = FieldFill.INSERT)
    private LocalDateTime createTime;

    @Version
    private Integer version;

    @TableLogic
    private Integer deleted;
}
"#;

    const D254_USER: &str = r#"
package cn.song.mybatisplusdemo.repro.d254;

@TableName("d254_user")
public class D254UserEntity extends D254BaseEntity {
    public static final String VERSION_TAG = "v1";

    @TableField("created_at")
    private LocalDateTime createTime;

    private Integer version;

    private Integer deleted;

    private String username;

    private String nickname;
}
"#;

    #[test]
    fn the_demo_parent_child_pair_pins_placeholders_override_and_the_id() {
        let model = parse_entity_chain("D254UserEntity", &[D254_USER, D254_BASE]);
        assert_eq!(model.table, "d254_user");
        // Parent fields first; the subclass's same-named fields replace the
        // parent's in place (its columns come after the remaining parent ones).
        let fields: Vec<&str> = model.columns.iter().map(|c| c.field.as_str()).collect();
        assert_eq!(
            fields,
            [
                "id",
                "createTime",
                "version",
                "deleted",
                "username",
                "nickname"
            ],
            "{model:?}"
        );
        // The subclass's `@TableField` names the column.
        assert_eq!(model.columns[1].column, "created_at");
        // The three parent constants are static, and the placeholder order is
        // what keeps them out instead of letting `LOG_TAG` shadow a field.
        let skipped = model.skipped.join("\n");
        for constant in ["serialVersionUID", "TABLE_NAME", "LOG_TAG", "VERSION_TAG"] {
            assert!(skipped.contains(constant), "{constant}: {skipped}");
            assert!(model.columns.iter().all(|c| c.field != constant));
        }
        // `@TableId` is inherited from the parent.
        assert_eq!(model.primary_key.as_deref(), Some("id"));
        assert!(
            !model.fully_declared(),
            "version/deleted derive their columns"
        );
    }
}
