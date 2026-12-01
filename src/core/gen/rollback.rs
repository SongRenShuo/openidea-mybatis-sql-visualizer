//! Rollback plan generation for `INSERT` / `UPDATE` / `DELETE`.
//!
//! The plan re-creates or restores rows located by the statement's primary key
//! predicate. Old column values do not exist in SQL text, so the reverse
//! statements use `?` placeholders and the plan lists, in order, which columns
//! those placeholders come from (`before_image_columns`). A snapshot query that
//! must run *before* the forward statement accompanies the plan.
//!
//! `INSERT` is the exception that needs no before-image: the rows did not exist
//! before, so the reverse is a `DELETE` whose predicate is built from the
//! inserted values themselves (all columns, or the primary key when the INSERT
//! names every key column with a non-`NULL` value). `NULL` values become
//! `IS NULL`, because `= NULL` never matches (reference
//! `RollbackSqlGenerator.kt:180-253`).
//!
//! Hard rule: without a primary key there is no way to locate the affected
//! rows of an `UPDATE`/`DELETE`, so those are refused with
//! [`GenError::NoPrimaryKey`]. An `INSERT` does not need one — it can always be
//! reversed by the values it wrote.

use serde::{Deserialize, Serialize};
use serde_json::json;

use super::{ColumnSpec, Confidence, GenError, TableSpec, Unresolved, prepare};
use crate::core::perf::dialect::DialectProfile;
use crate::core::perf::sql::{Analysis, StmtKind, Token, TokenKind};

/// Which statement the plan reverses.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum RollbackKind {
    Insert,
    Update,
    Delete,
}

/// The kinds whose reverse statement restores a before-image.
///
/// `INSERT` is not one of them: its reverse is a `DELETE` built from the values
/// the statement wrote, and it is planned before the before-image path starts.
/// Splitting it out keeps the two matches in [`rollback_plan`] exhaustive
/// without an unreachable arm.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RestoreKind {
    Update,
    Delete,
}

/// A reverse plan plus the metadata needed to fill its placeholders.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RollbackPlan {
    pub kind: RollbackKind,
    pub table: String,
    /// Primary-key columns of the table. Empty is possible for an `INSERT`
    /// plan on a keyless table (the values themselves locate the rows).
    pub primary_key: Vec<String>,
    /// Reverse statement(s). `UPDATE`/`DELETE` plans use `?` for the values
    /// that are not in the SQL text; an `INSERT` plan inlines the literals it
    /// was given and keeps `?` only for the statement's own bind parameters.
    pub statements: Vec<String>,
    /// Columns whose values fill the `?` placeholders, in order.
    ///
    /// For `UPDATE`/`DELETE` these are the *old* values (before-image). For
    /// `INSERT` they are the newly written values of the columns whose INSERT
    /// value was a bind parameter, in statement order.
    pub before_image_columns: Vec<String>,
    /// Run this before the forward statement to capture the before-image.
    /// `None` for an `INSERT`: those rows did not exist before, so there is
    /// nothing to capture.
    pub snapshot_sql: Option<String>,
    /// WHERE clause of the forward statement, reused verbatim. Empty for an
    /// `INSERT`, which has no WHERE clause.
    pub forward_where: String,
    pub confidence: Confidence,
    pub notes: Vec<Unresolved>,
}

/// Build a rollback plan for `sql` against `table`.
pub fn rollback_plan(
    sql: &str,
    table: &TableSpec,
    dialect: &str,
) -> Result<RollbackPlan, GenError> {
    if sql.trim().is_empty() {
        return Err(GenError::EmptySql);
    }
    let profile = prepare(table, dialect)?;
    let sa = Analysis::parse(sql);
    if has_extra_statement(&sa) {
        return Err(GenError::unresolved(
            "gen.rollback.multi_statement",
            json!({}),
        ));
    }
    let kind = match sa.stmt {
        StmtKind::Insert => RollbackKind::Insert,
        StmtKind::Update => RollbackKind::Update,
        StmtKind::Delete => RollbackKind::Delete,
        other => {
            return Err(GenError::unresolved(
                "gen.rollback.not_dml",
                json!({ "statement": format!("{other:?}") }),
            ));
        }
    };

    let (target_name, target_alias) = target_of(&sa, kind)
        .ok_or_else(|| GenError::unresolved("gen.rollback.table_required", json!({})))?;
    if !last_segment(&target_name).eq_ignore_ascii_case(last_segment(&table.name)) {
        return Err(GenError::unresolved(
            "gen.rollback.table_mismatch",
            json!({ "sql_table": target_name, "spec_table": table.name }),
        ));
    }

    // An INSERT carries its own before-image (the values it wrote), so it needs
    // no primary key and no snapshot — and it is rejected on different grounds
    // (unknown column list, INSERT … SELECT, upsert). Narrowing the kind here
    // is what tells the compiler the two matches below cannot see an INSERT.
    let restore = match kind {
        RollbackKind::Insert => return insert_plan(&sa, table, &profile),
        RollbackKind::Update => RestoreKind::Update,
        RollbackKind::Delete => RestoreKind::Delete,
    };

    let pks = table.primary_keys();
    if pks.is_empty() {
        return Err(GenError::NoPrimaryKey);
    }

    let where_idx = sa.find_top("WHERE").ok_or_else(|| {
        GenError::unresolved(
            "gen.rollback.where_required",
            json!({ "table": table.name }),
        )
    })?;
    let where_end = sa.clause_end(where_idx + 1);
    let forward_where = where_text(&sa, where_idx);
    if forward_where.is_empty() {
        return Err(GenError::unresolved(
            "gen.rollback.where_required",
            json!({ "table": table.name }),
        ));
    }

    let pk_names: Vec<String> = pks.iter().map(|c| c.name.clone()).collect();
    let missing: Vec<String> = pk_names
        .iter()
        .filter(|pk| {
            !has_equality_on(
                &sa,
                where_idx + 1,
                where_end,
                pk,
                target_alias.as_deref(),
                &target_name,
            )
        })
        .cloned()
        .collect();
    if !missing.is_empty() {
        return Err(GenError::unresolved(
            "gen.rollback.where_without_primary_key",
            json!({ "table": table.name, "missing_primary_key": missing }),
        ));
    }

    let table_sql = profile.quote_table(table.schema.as_deref(), &table.name);
    let all_columns = table
        .columns
        .iter()
        .map(|c| profile.quote(&c.name))
        .collect::<Vec<_>>();
    let all_column_list = all_columns.join(", ");
    let snapshot_sql = Some(format!(
        "SELECT {all_column_list} FROM {table_sql} WHERE {forward_where}"
    ));

    let (statements, before_image_columns) = match restore {
        RestoreKind::Delete => {
            let placeholders = vec!["?"; table.columns.len()].join(", ");
            (
                vec![format!(
                    "INSERT INTO {table_sql} ({all_column_list}) VALUES ({placeholders})"
                )],
                table.columns.iter().map(|c| c.name.clone()).collect(),
            )
        }
        RestoreKind::Update => {
            let set_idx = sa
                .find_top("SET")
                .ok_or_else(|| GenError::unresolved("gen.rollback.no_set_columns", json!({})))?;
            let set_end = sa.find_top_after("WHERE", set_idx + 1).unwrap_or(where_idx);
            let set_columns = set_columns(&sa, set_idx + 1, set_end);
            if set_columns.is_empty() {
                return Err(GenError::unresolved(
                    "gen.rollback.no_set_columns",
                    json!({ "table": table.name }),
                ));
            }
            if let Some(updated_pk) = set_columns
                .iter()
                .find(|c| pk_names.iter().any(|p| p.eq_ignore_ascii_case(c)))
            {
                return Err(GenError::unresolved(
                    "gen.rollback.primary_key_update",
                    json!({ "column": updated_pk }),
                ));
            }
            let set_sql = set_columns
                .iter()
                .map(|c| format!("{} = ?", profile.quote(c)))
                .collect::<Vec<_>>()
                .join(", ");
            (
                vec![format!(
                    "UPDATE {table_sql} SET {set_sql} WHERE {forward_where}"
                )],
                set_columns,
            )
        }
    };

    let notes = vec![Unresolved::new(
        "gen.rollback.before_image_required",
        json!({
            "columns": before_image_columns.clone(),
            "placeholder_order": "before_image_columns, then the forward WHERE placeholders",
            "kind": match restore {
                RestoreKind::Update => "update",
                RestoreKind::Delete => "delete",
            },
        }),
    )];

    Ok(RollbackPlan {
        kind,
        table: table.name.clone(),
        primary_key: pk_names,
        statements,
        before_image_columns,
        snapshot_sql,
        forward_where,
        confidence: Confidence::Partial,
        notes,
    })
}

// ---------------------------------------------------------------------------
// INSERT → DELETE (C-24)
// ---------------------------------------------------------------------------

/// One value in an INSERT row, as far as the reverse statement needs it.
#[derive(Debug, Clone, PartialEq, Eq)]
enum InsertValue {
    /// A literal that can be inlined verbatim (number, string, boolean).
    Literal(String),
    /// SQL `NULL` — the predicate must be `IS NULL`.
    Null,
    /// A bind parameter: the plan keeps a `?` and names the column.
    Param,
    /// Anything else (an expression, a function call, `DEFAULT`, a column
    /// reference): the predicate cannot be rebuilt honestly.
    Unsupported(String),
}

/// `INSERT INTO <t> [(col, …)] VALUES (…)[, (…)]*` — the reverse is one
/// `DELETE` per row, located by the values that were written.
fn insert_plan(
    sa: &Analysis,
    table: &TableSpec,
    profile: &DialectProfile,
) -> Result<RollbackPlan, GenError> {
    let insert_idx = sa
        .find_top("INSERT")
        .ok_or_else(|| GenError::unresolved("gen.rollback.table_required", json!({})))?;
    let mut i = insert_idx + 1;
    if sa.is_word_at(i, "INTO") {
        i += 1;
    }
    // Table name (optionally schema-qualified), then the optional column list.
    if sa.tokens.get(i).and_then(|t| t.ident_name()).is_none() {
        return Err(GenError::unresolved(
            "gen.rollback.table_required",
            json!({ "table": table.name }),
        ));
    }
    i += 1;
    while i + 1 < sa.len() && sa.tokens[i].is_punct('.') && sa.tokens[i + 1].ident_name().is_some()
    {
        i += 2;
    }

    if !sa.tokens.get(i).is_some_and(|t| t.is_punct('(')) {
        // MySQL's `INSERT t VALUES …` has no column list → the column order is
        // the table's, which the SQL text does not state.
        return Err(GenError::unresolved(
            "gen.rollback.insert_columns_required",
            json!({ "table": table.name }),
        ));
    }
    let columns_close = matching_paren(sa, i).ok_or_else(|| {
        GenError::unresolved(
            "gen.rollback.insert_columns_required",
            json!({ "table": table.name }),
        )
    })?;
    let columns = insert_columns(sa, i + 1, columns_close)?;
    i = columns_close + 1;

    if sa.tokens.get(i).is_some_and(|t| t.is_word("SELECT")) {
        // `INSERT INTO t (…) SELECT …`: the written values are not in the text.
        return Err(GenError::unresolved(
            "gen.rollback.insert_values_required",
            json!({ "table": table.name }),
        ));
    }
    if sa.is_word_at(i, "VALUES") || sa.is_word_at(i, "VALUE") {
        i += 1;
    }

    let mut rows: Vec<Vec<InsertValue>> = Vec::new();
    loop {
        if !sa.tokens.get(i).is_some_and(|t| t.is_punct('(')) {
            break;
        }
        let close = matching_paren(sa, i).ok_or_else(|| {
            GenError::unresolved(
                "gen.rollback.insert_values_required",
                json!({ "table": table.name }),
            )
        })?;
        rows.push(insert_row(sa, i, close));
        i = close + 1;
        if sa.tokens.get(i).is_some_and(|t| t.is_punct(',')) {
            i += 1;
            continue;
        }
        break;
    }
    if rows.is_empty() {
        return Err(GenError::unresolved(
            "gen.rollback.insert_values_required",
            json!({ "table": table.name }),
        ));
    }

    // Trailing clauses: `ON DUPLICATE KEY UPDATE` / `ON CONFLICT … DO UPDATE`
    // rewrite rows whose effect the INSERT text no longer describes, and any
    // other tail is unknown to this generator.
    while i < sa.len() && sa.tokens[i].is_punct(';') {
        i += 1;
    }
    if let Some(word) = sa.tokens.get(i).and_then(|t| t.ident_name()) {
        let upper = word.to_ascii_uppercase();
        if matches!(upper.as_str(), "ON" | "DUPLICATE" | "CONFLICT") {
            return Err(GenError::unresolved(
                "gen.rollback.insert_upsert_unsupported",
                json!({ "table": table.name }),
            ));
        }
        return Err(GenError::unresolved(
            "gen.rollback.insert_trailing_clause",
            json!({ "table": table.name, "clause": upper }),
        ));
    }

    // Column names come from the statement but the table description is the
    // authority: an unknown column means the two disagree.
    let mut resolved: Vec<&ColumnSpec> = Vec::with_capacity(columns.len());
    for column in &columns {
        let found = table
            .columns
            .iter()
            .find(|candidate| candidate.name.eq_ignore_ascii_case(column));
        match found {
            Some(spec) => resolved.push(spec),
            None => {
                return Err(GenError::unresolved(
                    "gen.rollback.insert_column_unknown",
                    json!({ "table": table.name, "column": column }),
                ));
            }
        }
    }

    let pk_names: Vec<String> = table
        .columns
        .iter()
        .filter(|c| c.primary_key)
        .map(|c| c.name.clone())
        .collect();
    let table_sql = profile.quote_table(table.schema.as_deref(), &table.name);

    // Primary-key predicate when every key column is written with a non-NULL
    // value; otherwise the whole row (the reference's `Complete` / `Partial`
    // split, `RollbackSqlGenerator.kt:180-253`).
    let pk_positions: Option<Vec<usize>> = if pk_names.is_empty() {
        None
    } else {
        let mut positions = Vec::with_capacity(pk_names.len());
        let mut complete = true;
        for pk in &pk_names {
            match resolved
                .iter()
                .position(|c| c.name.eq_ignore_ascii_case(pk))
            {
                Some(position) => positions.push(position),
                None => {
                    complete = false;
                    break;
                }
            }
        }
        complete.then_some(positions)
    };
    // A `NULL` in a key column cannot locate the row (`= NULL` never matches),
    // so those rows fall back to the whole-row predicate.
    let pk_predicate = pk_positions.filter(|positions| {
        rows.iter().all(|row| {
            positions
                .iter()
                .all(|p| !matches!(row.get(*p), Some(InsertValue::Null)))
        })
    });
    let by_primary_key = pk_predicate.is_some();
    let predicate_positions: Vec<usize> =
        pk_predicate.unwrap_or_else(|| (0..resolved.len()).collect());

    let mut statements = Vec::with_capacity(rows.len());
    let mut before_image_columns: Vec<String> = Vec::new();
    for (row_index, row) in rows.iter().enumerate() {
        if row.len() != resolved.len() {
            return Err(GenError::unresolved(
                "gen.rollback.insert_value_count",
                json!({
                    "table": table.name,
                    "row": row_index + 1,
                    "columns": resolved.len(),
                    "values": row.len(),
                }),
            ));
        }
        let mut predicates: Vec<String> = Vec::with_capacity(predicate_positions.len());
        for position in &predicate_positions {
            let column = resolved[*position];
            let quoted = profile.quote(&column.name);
            match &row[*position] {
                InsertValue::Literal(text) => predicates.push(format!("{quoted} = {text}")),
                InsertValue::Null => predicates.push(format!("{quoted} IS NULL")),
                InsertValue::Param => {
                    predicates.push(format!("{quoted} = ?"));
                    before_image_columns.push(column.name.clone());
                }
                InsertValue::Unsupported(text) => {
                    return Err(GenError::unresolved(
                        "gen.rollback.insert_value_expression",
                        json!({
                            "table": table.name,
                            "column": column.name,
                            "row": row_index + 1,
                            "value": text,
                        }),
                    ));
                }
            }
        }
        statements.push(format!(
            "DELETE FROM {table_sql} WHERE {}",
            predicates.join(" AND ")
        ));
    }

    let mut notes = vec![Unresolved::new(
        "gen.rollback.insert_revert",
        json!({
            "rows": statements.len(),
            "predicate": if by_primary_key { "primary_key" } else { "all_columns" },
            "null_handling": "IS NULL",
        }),
    )];
    if !by_primary_key {
        notes.push(Unresolved::new(
            "gen.rollback.full_row_predicate",
            json!({
                "table": table.name,
                "primary_key": pk_names.clone(),
                "advice": "count the affected rows before running the reverse DELETE; a duplicate row with identical values would also be deleted",
            }),
        ));
    }

    Ok(RollbackPlan {
        kind: RollbackKind::Insert,
        table: table.name.clone(),
        primary_key: pk_names,
        statements,
        before_image_columns,
        snapshot_sql: None,
        forward_where: String::new(),
        confidence: if by_primary_key {
            Confidence::Exact
        } else {
            Confidence::Partial
        },
        notes,
    })
}

/// Column names of the INSERT column list, in statement order.
fn insert_columns(sa: &Analysis, start: usize, end: usize) -> Result<Vec<String>, GenError> {
    let mut columns = Vec::new();
    let mut expect_name = true;
    for i in start..end {
        let token = &sa.tokens[i];
        if token.is_punct(',') {
            if expect_name {
                return Err(GenError::unresolved(
                    "gen.rollback.insert_columns_required",
                    json!({ "at": token.start }),
                ));
            }
            expect_name = true;
            continue;
        }
        if !expect_name {
            return Err(GenError::unresolved(
                "gen.rollback.insert_columns_required",
                json!({ "at": token.start }),
            ));
        }
        match token.ident_name() {
            Some(name) => columns.push(name.to_string()),
            None => {
                return Err(GenError::unresolved(
                    "gen.rollback.insert_columns_required",
                    json!({ "at": token.start }),
                ));
            }
        }
        expect_name = false;
    }
    if columns.is_empty() || expect_name {
        return Err(GenError::unresolved(
            "gen.rollback.insert_columns_required",
            json!({}),
        ));
    }
    Ok(columns)
}

/// One `( … )` value list, given its opening and closing parenthesis indices.
fn insert_row(sa: &Analysis, open: usize, close: usize) -> Vec<InsertValue> {
    let inner_depth = sa.depth[open] + 1;
    let mut values = Vec::new();
    let mut item_start = open + 1;
    for i in open + 1..close {
        if sa.tokens[i].is_punct(',') && sa.depth[i] == inner_depth {
            values.push(insert_value(sa, item_start, i));
            item_start = i + 1;
        }
    }
    values.push(insert_value(sa, item_start, close));
    values
}

/// Classify one value slot between token indices `[start, end)`.
fn insert_value(sa: &Analysis, start: usize, end: usize) -> InsertValue {
    let tokens: Vec<&Token> = (start..end).map(|i| &sa.tokens[i]).collect();
    match tokens.as_slice() {
        [] => InsertValue::Unsupported(String::new()),
        [single] => match single.kind {
            TokenKind::Str | TokenKind::Number => InsertValue::Literal(single.text.clone()),
            TokenKind::Param => InsertValue::Param,
            TokenKind::Word => match single.upper.as_str() {
                "NULL" => InsertValue::Null,
                "TRUE" | "FALSE" => InsertValue::Literal(single.upper.clone()),
                _ => InsertValue::Unsupported(single.text.clone()),
            },
            _ => InsertValue::Unsupported(single.text.clone()),
        },
        // A signed number stays a literal.
        [sign, number]
            if matches!(sign.text.as_str(), "-" | "+") && number.kind == TokenKind::Number =>
        {
            InsertValue::Literal(format!("{}{}", sign.text, number.text))
        }
        _ => InsertValue::Unsupported(
            tokens
                .iter()
                .map(|token| token.text.as_str())
                .collect::<Vec<_>>()
                .join(" "),
        ),
    }
}

/// Index of the `)` matching the `(` at `open`.
fn matching_paren(sa: &Analysis, open: usize) -> Option<usize> {
    let mut depth = 0i32;
    for i in open..sa.len() {
        if sa.tokens[i].is_punct('(') {
            depth += 1;
        } else if sa.tokens[i].is_punct(')') {
            depth -= 1;
            if depth == 0 {
                return Some(i);
            }
        }
    }
    None
}

/// Reject multi-statement input: a plan must map one forward statement to one
/// reverse intent. Trailing `;` is allowed.
fn has_extra_statement(sa: &Analysis) -> bool {
    let last_code = sa
        .tokens
        .iter()
        .rposition(|t| !t.is_punct(';'))
        .map(|i| i + 1)
        .unwrap_or(0);
    (0..last_code).any(|i| sa.is_top(i) && sa.tokens[i].is_punct(';'))
}

fn last_segment(name: &str) -> &str {
    name.rsplit('.').next().unwrap_or(name)
}

/// Extract the DML target table and optional alias.
fn target_of(sa: &Analysis, kind: RollbackKind) -> Option<(String, Option<String>)> {
    let kw = match kind {
        RollbackKind::Delete => sa.find_top("FROM")?,
        RollbackKind::Update => sa.find_top("UPDATE")?,
        RollbackKind::Insert => sa.find_top("INSERT")?,
    };
    let mut i = kw + 1;
    // `INSERT INTO t` and MySQL's optional `INSERT t` are both accepted.
    if kind == RollbackKind::Insert && sa.is_word_at(i, "INTO") {
        i += 1;
    }
    let name = sa.tokens.get(i)?.ident_name()?.to_string();
    let mut qualified = name;
    i += 1;
    while i + 1 < sa.len() && sa.tokens[i].is_punct('.') && sa.tokens[i + 1].ident_name().is_some()
    {
        qualified.push('.');
        qualified.push_str(sa.tokens[i + 1].ident_name().unwrap_or_default());
        i += 2;
    }
    let mut alias = None;
    if i < sa.len() {
        if sa.is_word_at(i, "AS") {
            alias = sa
                .tokens
                .get(i + 1)
                .and_then(|t| t.ident_name())
                .map(str::to_string);
        } else if let Some(a) = sa.tokens.get(i).and_then(|t| t.ident_name())
            && !crate::core::perf::sql::is_keyword(a)
        {
            alias = Some(a.to_string());
        }
    }
    Some((qualified, alias))
}

/// Raw text of the forward `WHERE` clause (keyword dropped, trailing `;`
/// dropped, leading/trailing whitespace trimmed).
fn where_text(sa: &Analysis, where_idx: usize) -> String {
    let start = sa.tokens[where_idx].end;
    let end = sa
        .tokens
        .iter()
        .rev()
        .find(|t| !t.is_punct(';'))
        .map(|t| t.end)
        .unwrap_or(start);
    if end <= start {
        return String::new();
    }
    sa.sql[start..end].trim().to_string()
}

/// Does `[start, end)` contain `pk = <value>` (optionally qualified)?
fn has_equality_on(
    sa: &Analysis,
    start: usize,
    end: usize,
    pk: &str,
    alias: Option<&str>,
    table: &str,
) -> bool {
    let mut i = start;
    while i < end {
        let Some(col) = sa.read_column_ref(i) else {
            i += 1;
            continue;
        };
        if !col.column.eq_ignore_ascii_case(pk) {
            i += 1;
            continue;
        }
        if let Some(q) = col.alias.as_deref() {
            let matches = alias.is_some_and(|a| a.eq_ignore_ascii_case(q))
                || last_segment(table).eq_ignore_ascii_case(q)
                || table.eq_ignore_ascii_case(q);
            if !matches {
                i += 1;
                continue;
            }
        }
        let after = ref_end(sa, i);
        if sa
            .tokens
            .get(after)
            .is_some_and(|t| t.text == "=" || t.text == "==")
        {
            return true;
        }
        i = after;
    }
    false
}

fn set_columns(sa: &Analysis, start: usize, end: usize) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    let mut i = start;
    while i < end {
        let Some(col) = sa.read_column_ref(i) else {
            i += 1;
            continue;
        };
        let after = ref_end(sa, i);
        if sa
            .tokens
            .get(after)
            .is_some_and(|t| t.text == "=" || t.text == "==")
            && !out.iter().any(|c| c.eq_ignore_ascii_case(&col.column))
        {
            out.push(col.column.clone());
        }
        i = after;
    }
    out
}

fn ref_end(sa: &Analysis, i: usize) -> usize {
    if i + 2 < sa.len() && sa.tokens[i + 1].is_punct('.') && sa.tokens[i + 2].ident_name().is_some()
    {
        i + 3
    } else {
        i + 1
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::r#gen::ColumnSpec;

    fn user_table() -> TableSpec {
        TableSpec::new(
            "user",
            vec![
                ColumnSpec::new("id").primary_key().auto_increment(),
                ColumnSpec::new("name"),
                ColumnSpec::new("status"),
            ],
        )
    }

    #[test]
    fn insert_becomes_a_delete_located_by_the_primary_key() {
        let plan = rollback_plan(
            "INSERT INTO user (id, name, status) VALUES (7, 'bob', 'A')",
            &user_table(),
            "mysql",
        )
        .unwrap();
        assert_eq!(plan.kind, RollbackKind::Insert);
        assert_eq!(plan.statements, vec!["DELETE FROM `user` WHERE `id` = 7"]);
        assert!(plan.before_image_columns.is_empty());
        assert_eq!(plan.primary_key, vec!["id"]);
        assert_eq!(plan.confidence, Confidence::Exact);
        assert!(plan.snapshot_sql.is_none(), "an INSERT has no before-image");
        assert_eq!(plan.forward_where, "");
        assert!(
            plan.notes
                .iter()
                .any(|n| n.message_key == "gen.rollback.insert_revert")
        );
    }

    #[test]
    fn insert_with_a_bind_parameter_keeps_the_placeholder() {
        let plan = rollback_plan(
            "INSERT INTO user (id, name) VALUES (?, ?)",
            &user_table(),
            "mysql",
        )
        .unwrap();
        assert_eq!(plan.statements, vec!["DELETE FROM `user` WHERE `id` = ?"]);
        assert_eq!(plan.before_image_columns, vec!["id"]);
        assert_eq!(plan.confidence, Confidence::Exact);
    }

    #[test]
    fn insert_without_the_key_falls_back_to_the_whole_row() {
        let plan = rollback_plan(
            "INSERT INTO user (name, status) VALUES ('bob', 'A')",
            &user_table(),
            "mysql",
        )
        .unwrap();
        assert_eq!(
            plan.statements,
            vec!["DELETE FROM `user` WHERE `name` = 'bob' AND `status` = 'A'"]
        );
        assert_eq!(plan.confidence, Confidence::Partial);
        assert!(
            plan.notes
                .iter()
                .any(|n| n.message_key == "gen.rollback.full_row_predicate")
        );
    }

    #[test]
    fn insert_null_column_uses_is_null() {
        let plan = rollback_plan(
            "INSERT INTO user (id, name, status) VALUES (9, NULL, 'A')",
            &user_table(),
            "mysql",
        )
        .unwrap();
        // The key locates the row, so the NULL column is not part of the predicate.
        assert_eq!(plan.statements, vec!["DELETE FROM `user` WHERE `id` = 9"]);

        // Without the key the NULL column must be `IS NULL`, never `= NULL`.
        let plan = rollback_plan(
            "INSERT INTO user (name, status) VALUES (NULL, 'A')",
            &user_table(),
            "mysql",
        )
        .unwrap();
        assert_eq!(
            plan.statements,
            vec!["DELETE FROM `user` WHERE `name` IS NULL AND `status` = 'A'"]
        );
        assert_eq!(plan.confidence, Confidence::Partial);
    }

    #[test]
    fn insert_of_several_rows_yields_one_delete_each() {
        let plan = rollback_plan(
            "INSERT INTO user (id, name) VALUES (1, 'a'), (2, 'b')",
            &user_table(),
            "mysql",
        )
        .unwrap();
        assert_eq!(
            plan.statements,
            vec![
                "DELETE FROM `user` WHERE `id` = 1",
                "DELETE FROM `user` WHERE `id` = 2",
            ]
        );
        assert_eq!(plan.before_image_columns, Vec::<String>::new());
    }

    #[test]
    fn insert_plan_needs_no_primary_key() {
        let table = TableSpec::new(
            "log",
            vec![ColumnSpec::new("message"), ColumnSpec::new("level")],
        );
        let plan = rollback_plan(
            "INSERT INTO log (message, level) VALUES ('x', 'WARN')",
            &table,
            "mysql",
        )
        .unwrap();
        assert_eq!(plan.kind, RollbackKind::Insert);
        assert!(plan.primary_key.is_empty());
        assert_eq!(
            plan.statements,
            vec!["DELETE FROM `log` WHERE `message` = 'x' AND `level` = 'WARN'"]
        );
        assert_eq!(plan.confidence, Confidence::Partial);
    }

    #[test]
    fn insert_rejects_shapes_whose_reverse_would_be_a_guess() {
        // No column list: the column order is the table's and the text is silent.
        assert_eq!(
            rollback_plan("INSERT INTO user VALUES (1, 'a')", &user_table(), "mysql")
                .unwrap_err()
                .message_key(),
            Some("gen.rollback.insert_columns_required")
        );
        // INSERT … SELECT: the written values are not in the text.
        assert_eq!(
            rollback_plan(
                "INSERT INTO user (id, name) SELECT id, name FROM other",
                &user_table(),
                "mysql"
            )
            .unwrap_err()
            .message_key(),
            Some("gen.rollback.insert_values_required")
        );
        // Upsert rewrites rows the INSERT text no longer describes.
        assert_eq!(
            rollback_plan(
                "INSERT INTO user (id, name) VALUES (1, 'a') ON DUPLICATE KEY UPDATE name = 'b'",
                &user_table(),
                "mysql"
            )
            .unwrap_err()
            .message_key(),
            Some("gen.rollback.insert_upsert_unsupported")
        );
        // An expression value cannot be rebuilt as a predicate. This only bites
        // when the value actually lands in the predicate — with a primary key
        // the reverse only needs the key, so the expression is harmless there
        // (see `insert_with_a_primary_key_ignores_expression_values`). Use a
        // table without one so every column ends up in the WHERE clause.
        let no_key = TableSpec::new(
            "audit_log",
            vec![ColumnSpec::new("message"), ColumnSpec::new("level")],
        );
        assert_eq!(
            rollback_plan(
                "INSERT INTO audit_log (message, level) VALUES (UPPER('a'), 'WARN')",
                &no_key,
                "mysql"
            )
            .unwrap_err()
            .message_key(),
            Some("gen.rollback.insert_value_expression")
        );
        // A column the table description does not know about.
        assert_eq!(
            rollback_plan(
                "INSERT INTO user (id, nickname) VALUES (1, 'a')",
                &user_table(),
                "mysql"
            )
            .unwrap_err()
            .message_key(),
            Some("gen.rollback.insert_column_unknown")
        );
        // Value count mismatch.
        assert_eq!(
            rollback_plan(
                "INSERT INTO user (id, name) VALUES (1)",
                &user_table(),
                "mysql"
            )
            .unwrap_err()
            .message_key(),
            Some("gen.rollback.insert_value_count")
        );
    }

    #[test]
    fn insert_with_a_primary_key_ignores_expression_values() {
        // The reverse of a keyed row is `DELETE … WHERE <pk>`, so a value this
        // module cannot rebuild (an expression) never reaches the predicate and
        // must not block the plan.
        let plan = rollback_plan(
            "INSERT INTO user (id, name) VALUES (1, UPPER('a'))",
            &user_table(),
            "mysql",
        )
        .unwrap();
        assert_eq!(plan.kind, RollbackKind::Insert);
        assert_eq!(plan.statements, vec!["DELETE FROM `user` WHERE `id` = 1"]);
        assert_eq!(plan.confidence, Confidence::Exact);
    }

    #[test]
    fn insert_plan_quotes_with_the_dialect_style() {
        let plan = rollback_plan(
            "INSERT INTO user (id, name) VALUES (1, 'a')",
            &user_table(),
            "postgresql",
        )
        .unwrap();
        assert_eq!(
            plan.statements,
            vec!["DELETE FROM \"user\" WHERE \"id\" = 1"]
        );
        let plan = rollback_plan(
            "INSERT INTO user (id, name) VALUES (1, 'a')",
            &user_table(),
            "sqlserver",
        )
        .unwrap();
        assert_eq!(plan.statements, vec!["DELETE FROM [user] WHERE [id] = 1"]);
    }

    #[test]
    fn insert_plan_is_serde_roundtrippable() {
        let plan = rollback_plan(
            "INSERT INTO user (id, name) VALUES (1, 'a')",
            &user_table(),
            "mysql",
        )
        .unwrap();
        let json = serde_json::to_string(&plan).unwrap();
        let back: RollbackPlan = serde_json::from_str(&json).unwrap();
        assert_eq!(back, plan);
        // The new kind serialises as `insert`.
        assert!(json.contains("\"kind\":\"insert\""));
    }

    #[test]
    fn delete_becomes_insert_of_all_columns() {
        let plan = rollback_plan("DELETE FROM user WHERE id = ?", &user_table(), "mysql").unwrap();
        assert_eq!(plan.kind, RollbackKind::Delete);
        assert_eq!(
            plan.statements,
            vec!["INSERT INTO `user` (`id`, `name`, `status`) VALUES (?, ?, ?)"]
        );
        assert_eq!(plan.before_image_columns, vec!["id", "name", "status"]);
        assert_eq!(plan.confidence, Confidence::Partial);
        assert!(
            plan.notes
                .iter()
                .any(|n| n.message_key == "gen.rollback.before_image_required")
        );
        assert_eq!(
            plan.snapshot_sql.as_deref(),
            Some("SELECT `id`, `name`, `status` FROM `user` WHERE id = ?")
        );
    }

    #[test]
    fn update_restores_set_columns_and_reuses_the_primary_key_where() {
        let plan = rollback_plan(
            "UPDATE user SET name = ?, status = 'A' WHERE id = ?",
            &user_table(),
            "mysql",
        )
        .unwrap();
        assert_eq!(plan.kind, RollbackKind::Update);
        assert_eq!(
            plan.statements,
            vec!["UPDATE `user` SET `name` = ?, `status` = ? WHERE id = ?"]
        );
        assert_eq!(plan.before_image_columns, vec!["name", "status"]);
        assert_eq!(plan.primary_key, vec!["id"]);
        assert_eq!(plan.forward_where, "id = ?");
    }

    #[test]
    fn composite_primary_key_must_all_be_constrained() {
        let table = TableSpec::new(
            "order_item",
            vec![
                ColumnSpec::new("order_id").primary_key(),
                ColumnSpec::new("line_no").primary_key(),
                ColumnSpec::new("qty"),
            ],
        );
        assert!(
            rollback_plan(
                "DELETE FROM order_item WHERE order_id = 1 AND line_no = 2",
                &table,
                "mysql"
            )
            .is_ok()
        );
        let err = rollback_plan("DELETE FROM order_item WHERE order_id = 1", &table, "mysql")
            .unwrap_err();
        assert_eq!(
            err.message_key(),
            Some("gen.rollback.where_without_primary_key")
        );
    }

    #[test]
    fn no_primary_key_is_rejected() {
        let table = TableSpec::new(
            "log",
            vec![ColumnSpec::new("message"), ColumnSpec::new("level")],
        );
        assert_eq!(
            rollback_plan("DELETE FROM log WHERE message = 'x'", &table, "mysql"),
            Err(GenError::NoPrimaryKey)
        );
    }

    #[test]
    fn where_without_primary_key_is_rejected_even_if_a_key_exists() {
        let err = rollback_plan(
            "DELETE FROM user WHERE status = 'A'",
            &user_table(),
            "mysql",
        )
        .unwrap_err();
        assert_eq!(
            err.message_key(),
            Some("gen.rollback.where_without_primary_key")
        );
    }

    #[test]
    fn missing_where_is_rejected() {
        let err = rollback_plan("DELETE FROM user", &user_table(), "mysql").unwrap_err();
        assert_eq!(err.message_key(), Some("gen.rollback.where_required"));
    }

    #[test]
    fn non_dml_is_rejected() {
        let err =
            rollback_plan("SELECT * FROM user WHERE id = 1", &user_table(), "mysql").unwrap_err();
        assert_eq!(err.message_key(), Some("gen.rollback.not_dml"));
    }

    #[test]
    fn multi_statement_is_rejected() {
        let err = rollback_plan(
            "DELETE FROM user WHERE id = 1; DELETE FROM user WHERE id = 2",
            &user_table(),
            "mysql",
        )
        .unwrap_err();
        assert_eq!(err.message_key(), Some("gen.rollback.multi_statement"));
    }

    #[test]
    fn trailing_semicolon_is_allowed() {
        assert!(rollback_plan("DELETE FROM user WHERE id = 1;", &user_table(), "mysql").is_ok());
    }

    #[test]
    fn postgresql_quotes_with_double_quotes() {
        let plan =
            rollback_plan("DELETE FROM user WHERE id = ?", &user_table(), "postgresql").unwrap();
        assert!(plan.statements[0].starts_with("INSERT INTO \"user\" ("));
    }

    #[test]
    fn schema_is_qualified() {
        let plan = rollback_plan(
            "DELETE FROM user WHERE id = ?",
            &user_table().with_schema("app"),
            "mysql",
        )
        .unwrap();
        assert!(plan.statements[0].contains("INSERT INTO `app`.`user`"));
    }

    #[test]
    fn table_mismatch_is_rejected() {
        let err =
            rollback_plan("DELETE FROM account WHERE id = 1", &user_table(), "mysql").unwrap_err();
        assert_eq!(err.message_key(), Some("gen.rollback.table_mismatch"));
    }

    #[test]
    fn table_alias_is_accepted_in_the_where_clause() {
        let plan = rollback_plan(
            "UPDATE user u SET name = ? WHERE u.id = ?",
            &user_table(),
            "mysql",
        )
        .unwrap();
        assert_eq!(plan.forward_where, "u.id = ?");
    }

    #[test]
    fn updating_the_primary_key_is_rejected() {
        let err = rollback_plan(
            "UPDATE user SET id = 2 WHERE id = 1",
            &user_table(),
            "mysql",
        )
        .unwrap_err();
        assert_eq!(err.message_key(), Some("gen.rollback.primary_key_update"));
    }

    #[test]
    fn unknown_dialect_is_rejected() {
        assert_eq!(
            rollback_plan("DELETE FROM user WHERE id = 1", &user_table(), "nope"),
            Err(GenError::UnknownDialect("nope".to_string()))
        );
    }

    #[test]
    fn plan_is_serde_roundtrippable() {
        let plan = rollback_plan("DELETE FROM user WHERE id = 1", &user_table(), "mysql").unwrap();
        let json = serde_json::to_string(&plan).unwrap();
        let back: RollbackPlan = serde_json::from_str(&json).unwrap();
        assert_eq!(back, plan);
    }
}
