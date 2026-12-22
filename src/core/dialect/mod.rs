//! Dialect table and capability matrix (T1-6).
//!
//! Ported (behaviourally) from the IntelliJ edition's `Dialect.kt` /
//! `DialectCapabilities.kt`: fifteen dialects, each described by a
//! [`Capabilities`] struct and a per-dialect reserved-word table. The Kotlin
//! interface is expressed here as data plus pure `&self` methods so the whole
//! table can live in a `static` slice (`all()`).
//!
//! Design notes:
//! - `name` matches the reference `Dialect.name` (and the Settings dropdown).
//! - Rendering methods (`render_limit`, `render_upsert`, …) switch on the
//!   capability fields rather than on the dialect identity, so the matrix is
//!   the single source of truth (a capability that is not in the struct cannot
//!   be claimed).
//! - Reserved-word tables live in [`keywords`] (lowercase), transcribed from
//!   the reference keyword data.

pub mod infer;
pub mod jdbc_url;
pub mod keywords;
pub mod oracle_limit;

/// How a dialect folds an unquoted identifier (O-51 family).
///
/// The catalog quoting rules depend on this: the same dictionary name is quoted
/// in opposite directions under `Upper` vs `Lower`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IdentifierFolding {
    /// Unquoted identifiers fold to upper case (Oracle / H2): a catalog name
    /// containing any lowercase letter must be quoted.
    Upper,
    /// Unquoted identifiers fold to lower case (PostgreSQL family): a catalog
    /// name containing any uppercase letter must be quoted.
    Lower,
    /// No folding (or case-insensitive match): name-based quoting is
    /// meaningless, fall back to `quote_if_keyword`.
    None,
}

/// Where an identifier came from — decides catalog-vs-entity quoting.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IdentifierCaseSource {
    /// Introspected dictionary name (not case-normalised).
    Catalog,
    /// Lowercase derived name from annotations / camel→snake (the default in
    /// the reference implementation).
    Entity,
}

/// Pagination clause shape.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PaginationStyle {
    /// `LIMIT [offset,] count` — MySQL / MariaDB / DM / OceanBase / GoldenDB.
    MySql,
    /// `LIMIT count OFFSET offset` — PostgreSQL family / H2 / SQLite.
    Pg,
    /// Oracle 12c+: `OFFSET n ROWS FETCH NEXT m ROWS ONLY` / `FETCH FIRST m ROWS ONLY`.
    ///
    /// This is Oracle's **static** capability and therefore its default shape.
    /// Its other pagination shape — the `ROWNUM` wrapper — is [`Self::OracleRownum`]
    /// (see there for why the two are distinct).
    OracleFetch,
    /// Oracle `ROWNUM` wrapper (C-63): `SELECT * FROM (<sql>) WHERE ROWNUM <= ?`,
    /// the shape Hibernate 5.x sends for **every** page and 6.x still sends on a
    /// server at 11g or older. Unlike the other arms this is **not** a tail
    /// clause appended after the statement — it wraps the whole statement — so it
    /// is never a dialect's static [`Capabilities::pagination`]; it is selected at
    /// render time by the [`oracle_limit::OracleLimitShape`] decision, and
    /// rendered by [`Dialect::render_limit_wrapped`].
    ///
    /// The earlier edition of this module avoided the variant because
    /// `pagination_clause` (`core/xml/intercept.rs`) matched `PaginationStyle`
    /// exhaustively and that file belonged to another lane. Both files are now in
    /// one lane, so the fifth variant is real: `pagination_clause` recognises it
    /// and `Dialect::render_limit`/`render_limit_params` express its **max-only**
    /// tail form, while the full wrapper (a page with an offset) goes through
    /// [`Dialect::render_limit_wrapped`].
    OracleRownum,
    /// SQL Server: `OFFSET n ROWS FETCH NEXT m ROWS ONLY` (offset defaults to 0).
    SqlServerOffsetFetch,
}

/// Native upsert statement shape.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UpsertStyle {
    /// No native "INSERT + suffix" upsert — renderer degrades to plain INSERT
    /// (Oracle / SQL Server / DM use complex MERGE, out of scope here).
    None,
    /// `ON DUPLICATE KEY UPDATE col = VALUES(col)` — MySQL family / openGauss /
    /// GaussDB / GoldenDB.
    OnDuplicateKey,
    /// `ON CONFLICT (k) DO UPDATE SET col = EXCLUDED.col` — PostgreSQL family /
    /// SQLite / KingBase / HighGo / Vastbase.
    OnConflict,
    /// Whole-statement `MERGE INTO t (cols) KEY (k) VALUES (...)` — H2.
    MergeKey,
}

/// Whether explicitly writing an auto-increment column needs a wrapper statement.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IdentityWrap {
    /// No wrapper needed.
    None,
    /// `SET IDENTITY_INSERT <t> ON; … SET IDENTITY_INSERT <t> OFF;`
    /// — SQL Server and DM8 (verified identical shape in the reference).
    IdentityInsert,
}

/// Keyword casing produced by the formatter for this dialect.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KeywordCase {
    Upper,
    Lower,
}

/// Capability matrix entry. Every field is a fact about the dialect and is
/// asserted individually in the tests.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Capabilities {
    pub pagination: PaginationStyle,
    /// `OFFSET … FETCH` must follow `ORDER BY` (SQL Server).
    pub limit_requires_order_by: bool,
    /// Open/close quote characters for `quote_identifier`.
    pub quote_open: char,
    pub quote_close: char,
    /// Acceptable identifier quote openers (for dialect-quote checks): backtick
    /// `` ` ``, double quote `"`, opening bracket `[`.
    pub identifier_quotes: &'static [char],
    pub identifier_folding: IdentifierFolding,
    /// `DELETE … LIMIT n` tail is supported.
    ///
    /// Reference: `Dialect.kt` `supportsDeleteLimit` (base `false`, overridden
    /// per dialect). The tail is only rendered where this bit is `true`; a
    /// dialect that cannot express it silently drops the limit, never renders
    /// SQL the server would reject.
    pub supports_delete_limit: bool,
    /// `UPDATE … LIMIT n` tail is supported.
    ///
    /// Reference `Dialect.kt:273` derives this from `supportsDeleteLimit` and
    /// `Dialect.kt:245-270` records the probe readings behind the override:
    /// MySQL 8.4.6 / MariaDB 10.11.11 / DM8 / OceanBase CE 4.3.5 accept the
    /// tail, openGauss 5.0.0 and GaussDB Kernel 503.1.0 accept it *and* change
    /// exactly one row, while HighGo 6.0.1 and KingBase V8 reject it
    /// (`syntax error at or near "LIMIT"`). GoldenDB has no instance to probe,
    /// so it follows its MySQL-compatible family, as the reference does.
    ///
    /// Boundary (the renderer's job, see [`append_row_limit`]): single-table
    /// MySQL accepts `UPDATE … LIMIT row_count` only — not `LIMIT offset,
    /// count` — and a multi-table `UPDATE … JOIN … LIMIT` is illegal there.
    pub supports_update_limit: bool,
    pub upsert: UpsertStyle,
    pub identity_wrap: IdentityWrap,
    /// The dialect has `TRUE`/`FALSE` literals (Oracle / DM do not).
    pub supports_boolean_literal: bool,
    /// The dialect parses ANSI `DATE '…'` / `TIMESTAMP '…'` typed literals
    /// (SQL Server / SQLite do not — they fall back to a quoted string).
    pub supports_ansi_date_literal: bool,
    /// Keyword casing for the formatter.
    pub keyword_case: KeywordCase,
}

/// One database dialect. Constructed in the `static` table below; exposed via
/// [`all`] / [`by_name`].
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Dialect {
    pub name: &'static str,
    pub capabilities: Capabilities,
    reserved_words: &'static [&'static str],
}

macro_rules! cap {
    ($pag:ident, $qo:expr, $qc:expr, $iq:expr, $fold:ident, $del:expr, $ord:expr,
     $ups:ident, $idw:ident, $bool:expr, $ansi:expr) => {
        Capabilities {
            pagination: PaginationStyle::$pag,
            limit_requires_order_by: $ord,
            quote_open: $qo,
            quote_close: $qc,
            identifier_quotes: $iq,
            identifier_folding: IdentifierFolding::$fold,
            supports_delete_limit: $del,
            // The reference derives the UPDATE bit from the DELETE bit
            // (`Dialect.kt:273`). A dialect that ever needs the two to differ
            // must stop using this macro and spell its `Capabilities` out, so
            // the divergence stays visible in the table below.
            supports_update_limit: $del,
            upsert: UpsertStyle::$ups,
            identity_wrap: IdentityWrap::$idw,
            supports_boolean_literal: $bool,
            supports_ansi_date_literal: $ansi,
            keyword_case: KeywordCase::Upper,
        }
    };
}

const BACKTICK_SET: &[char] = &['`'];
const DOUBLE_SET: &[char] = &['"'];
const BRACKET_DOUBLE_SET: &[char] = &['[', '"'];
const TRIPLE_SET: &[char] = &['"', '`', '['];

/// All fifteen dialects, in the reference registry order (which is also the
/// Settings dropdown order).
static ALL: [Dialect; 15] = [
    Dialect {
        name: "MySQL",
        capabilities: cap!(
            MySql,
            '`',
            '`',
            BACKTICK_SET,
            None,
            true,
            false,
            OnDuplicateKey,
            None,
            true,
            true
        ),
        reserved_words: keywords::MYSQL_RESERVED,
    },
    Dialect {
        name: "PostgreSQL",
        capabilities: cap!(
            Pg, '"', '"', DOUBLE_SET, Lower, false, false, OnConflict, None, true, true
        ),
        reserved_words: keywords::PG_RESERVED,
    },
    Dialect {
        name: "Oracle",
        capabilities: cap!(
            OracleFetch,
            '"',
            '"',
            DOUBLE_SET,
            Upper,
            false,
            false,
            None,
            None,
            false,
            true
        ),
        reserved_words: keywords::ORACLE_RESERVED,
    },
    Dialect {
        name: "SQL Server",
        capabilities: cap!(
            SqlServerOffsetFetch,
            '[',
            ']',
            BRACKET_DOUBLE_SET,
            None,
            false,
            true,
            None,
            IdentityInsert,
            true,
            false
        ),
        reserved_words: keywords::SQLSERVER_RESERVED,
    },
    Dialect {
        name: "H2",
        capabilities: cap!(
            Pg, '"', '"', TRIPLE_SET, Upper, false, false, MergeKey, None, true, true
        ),
        reserved_words: keywords::H2_RESERVED,
    },
    Dialect {
        name: "SQLite",
        capabilities: cap!(
            Pg, '"', '"', TRIPLE_SET, None, false, false, OnConflict, None, true, false
        ),
        reserved_words: keywords::SQLITE_RESERVED,
    },
    Dialect {
        name: "MariaDB",
        capabilities: cap!(
            MySql,
            '`',
            '`',
            BACKTICK_SET,
            None,
            true,
            false,
            OnDuplicateKey,
            None,
            true,
            true
        ),
        reserved_words: keywords::MARIA_RESERVED,
    },
    Dialect {
        name: "DM（达梦）",
        capabilities: cap!(
            MySql,
            '"',
            '"',
            DOUBLE_SET,
            None,
            true,
            false,
            None,
            IdentityInsert,
            false,
            true
        ),
        reserved_words: keywords::DM_RESERVED,
    },
    Dialect {
        name: "KingBase（人大金仓）",
        capabilities: cap!(
            Pg, '"', '"', DOUBLE_SET, Lower, false, false, OnConflict, None, true, true
        ),
        reserved_words: keywords::KINGBASE_RESERVED,
    },
    Dialect {
        name: "OceanBase",
        capabilities: cap!(
            MySql,
            '`',
            '`',
            BACKTICK_SET,
            None,
            true,
            false,
            OnDuplicateKey,
            None,
            true,
            true
        ),
        reserved_words: keywords::MYSQL_RESERVED,
    },
    // openGauss is *not* "PostgreSQL derived, therefore no row limit on DML":
    // reference `Dialect.kt:930-1050` records temporary-table probes on
    // openGauss 5.0.0 where `DELETE … LIMIT 1` deletes one row and
    // `UPDATE … LIMIT 1` changes one row. Both bits are `true`.
    Dialect {
        name: "openGauss",
        capabilities: cap!(
            Pg,
            '"',
            '"',
            DOUBLE_SET,
            Lower,
            true,
            false,
            OnDuplicateKey,
            None,
            true,
            true
        ),
        reserved_words: keywords::OPENGAUSS_RESERVED,
    },
    // Same probe family on GaussDB Kernel 503.1.0 (reference
    // `Dialect.kt:1027-1050`): both DELETE LIMIT and UPDATE LIMIT accepted and
    // verified at the row-count level.
    Dialect {
        name: "GaussDB",
        capabilities: cap!(
            Pg,
            '"',
            '"',
            DOUBLE_SET,
            Lower,
            true,
            false,
            OnDuplicateKey,
            None,
            true,
            true
        ),
        reserved_words: keywords::GAUSSDB_RESERVED,
    },
    Dialect {
        name: "HighGo",
        capabilities: cap!(
            Pg, '"', '"', DOUBLE_SET, Lower, false, false, OnConflict, None, true, true
        ),
        reserved_words: keywords::HIGHGO_RESERVED,
    },
    Dialect {
        name: "Vastbase",
        capabilities: cap!(
            Pg, '"', '"', DOUBLE_SET, Lower, true, false, OnConflict, None, true, true
        ),
        reserved_words: keywords::VASTBASE_RESERVED,
    },
    Dialect {
        name: "GoldenDB",
        capabilities: cap!(
            MySql,
            '`',
            '`',
            BACKTICK_SET,
            None,
            true,
            false,
            OnDuplicateKey,
            None,
            true,
            true
        ),
        reserved_words: keywords::GOLDENDB_RESERVED,
    },
];

/// All supported dialects, in Settings order.
pub fn all() -> &'static [Dialect] {
    &ALL
}

/// Look up a dialect by its exact `name`. Returns `None` for unknown names
/// (callers decide how to fall back).
pub fn by_name(name: &str) -> Option<&'static Dialect> {
    ALL.iter().find(|d| d.name == name)
}

impl Dialect {
    /// Reserved words for this dialect (lowercase).
    pub fn reserved_words(&self) -> &'static [&'static str] {
        self.reserved_words
    }

    /// Whether `ident` (case-insensitively) is a reserved word in this dialect.
    pub fn is_reserved(&self, ident: &str) -> bool {
        let lower = ident.to_lowercase();
        self.reserved_words.iter().any(|w| *w == lower)
    }

    /// Wrap `ident` with this dialect's identifier quotes.
    pub fn quote_identifier(&self, ident: &str) -> String {
        let c = &self.capabilities;
        format!("{}{}{}", c.quote_open, ident, c.quote_close)
    }

    /// Quote only if `ident` is a reserved word in this dialect.
    pub fn quote_if_keyword(&self, ident: &str) -> String {
        if self.is_reserved(ident) {
            self.quote_identifier(ident)
        } else {
            ident.to_string()
        }
    }

    /// Quote according to the case source: entity names behave like
    /// `quote_if_keyword`; catalog names additionally respect the folding
    /// family (see [`IdentifierFolding`]).
    pub fn quote_if_needed(&self, ident: &str, source: IdentifierCaseSource) -> String {
        match source {
            IdentifierCaseSource::Entity => self.quote_if_keyword(ident),
            IdentifierCaseSource::Catalog => match self.capabilities.identifier_folding {
                IdentifierFolding::Upper => {
                    if ident.chars().any(|c| c.is_lowercase()) {
                        self.quote_identifier(ident)
                    } else {
                        self.quote_if_keyword(ident)
                    }
                }
                IdentifierFolding::Lower => {
                    if ident.chars().any(|c| c.is_uppercase()) {
                        self.quote_identifier(ident)
                    } else {
                        self.quote_if_keyword(ident)
                    }
                }
                IdentifierFolding::None => self.quote_if_keyword(ident),
            },
        }
    }

    /// Render the pagination clause for `limit` rows starting at `offset`.
    ///
    /// Literal-only: see [`Dialect::render_limit_params`] when the count is a
    /// runtime value (the reference `Dialect.kt:406` `renderLimitValue` renders
    /// a placeholder as `?`).
    pub fn render_limit(&self, limit: u64, offset: Option<u64>) -> String {
        match self.capabilities.pagination {
            PaginationStyle::MySql => match offset {
                Some(o) => format!("LIMIT {o}, {limit}"),
                None => format!("LIMIT {limit}"),
            },
            PaginationStyle::Pg => match offset {
                Some(o) => format!("LIMIT {limit} OFFSET {o}"),
                None => format!("LIMIT {limit}"),
            },
            PaginationStyle::OracleFetch => match offset {
                Some(o) => format!("OFFSET {o} ROWS FETCH NEXT {limit} ROWS ONLY"),
                None => format!("FETCH FIRST {limit} ROWS ONLY"),
            },
            // Max-only: `ROWNUM` is a whole-statement wrapper, so a tail can only
            // express the offset-free page (`SELECT … WHERE ROWNUM <= n`). A page
            // with an offset must go through [`Dialect::render_limit_wrapped`].
            // No dialect declares `OracleRownum` as its static capability, so this
            // arm is reached only through the Oracle shape decision.
            PaginationStyle::OracleRownum => format!("WHERE ROWNUM <= {limit}"),
            PaginationStyle::SqlServerOffsetFetch => {
                let o = offset.unwrap_or(0);
                format!("OFFSET {o} ROWS FETCH NEXT {limit} ROWS ONLY")
            }
        }
    }

    /// Render the pagination clause with runtime (`?`) counts — C-20.
    ///
    /// A [`LimitValue::Placeholder`] renders as `?` and is counted in
    /// [`RenderedLimit::params`], so a caller building a statement knows how
    /// many bind parameters the clause contributes. Literal rendering is
    /// byte-identical to [`Dialect::render_limit`].
    pub fn render_limit_params(
        &self,
        limit: LimitValue,
        offset: Option<LimitValue>,
    ) -> RenderedLimit {
        let mut params = 0;
        let render = |value: LimitValue, params: &mut usize| match value {
            LimitValue::Rows(n) => n.to_string(),
            LimitValue::Placeholder => {
                *params += 1;
                "?".to_string()
            }
        };
        let limit_text = render(limit, &mut params);
        let sql = match self.capabilities.pagination {
            PaginationStyle::MySql => match offset {
                Some(o) => {
                    let offset_text = render(o, &mut params);
                    format!("LIMIT {offset_text}, {limit_text}")
                }
                None => format!("LIMIT {limit_text}"),
            },
            PaginationStyle::Pg => match offset {
                Some(o) => {
                    let offset_text = render(o, &mut params);
                    format!("LIMIT {limit_text} OFFSET {offset_text}")
                }
                None => format!("LIMIT {limit_text}"),
            },
            PaginationStyle::OracleFetch => match offset {
                Some(o) => {
                    let offset_text = render(o, &mut params);
                    format!("OFFSET {offset_text} ROWS FETCH NEXT {limit_text} ROWS ONLY")
                }
                None => format!("FETCH FIRST {limit_text} ROWS ONLY"),
            },
            // Max-only tail, mirroring [`Dialect::render_limit`]: the full
            // `ROWNUM` wrapper (a page with an offset) is
            // [`Dialect::render_limit_wrapped`]'s job.
            PaginationStyle::OracleRownum => format!("WHERE ROWNUM <= {limit_text}"),
            PaginationStyle::SqlServerOffsetFetch => {
                let offset_text = render(offset.unwrap_or(LimitValue::Rows(0)), &mut params);
                format!("OFFSET {offset_text} ROWS FETCH NEXT {limit_text} ROWS ONLY")
            }
        };
        RenderedLimit { sql, params }
    }

    /// Render a page as a whole-statement `ROWNUM` wrapper around `sql` — C-63.
    ///
    /// This is the wrapper-aware sibling of [`Dialect::render_limit`]: `ROWNUM`
    /// is not a tail clause but a `SELECT * FROM (<sql>) WHERE ROWNUM <= n`
    /// wrapper (two layers once there is an offset), so it cannot be expressed by
    /// the tail-only `render_limit`. The shape decision lives in
    /// [`oracle_limit::OracleLimitShape`]; this entry just routes it to
    /// [`oracle_limit::render`] so the Oracle wrapper is reachable from the
    /// render path (the reference's `renderWrappedLimit` beside `renderLimit`).
    ///
    /// `None` for every dialect but Oracle and whenever the shape says `FETCH`
    /// (including [`oracle_limit::OracleLimitShape::UNKNOWN`]) — the caller then
    /// keeps the `FETCH` tail it already renders, and never guesses a wrapper.
    pub fn render_limit_wrapped(
        &self,
        sql: &str,
        limit: LimitValue,
        offset: Option<LimitValue>,
        shape: oracle_limit::OracleLimitShape,
        separator: &str,
    ) -> Option<RenderedLimit> {
        oracle_limit::render(self, sql, limit, offset, shape, separator)
    }

    /// Render the upsert conflict suffix (entity case source). `None` when the
    /// dialect has no suffix-form upsert.
    pub fn render_upsert(&self, conflict_key: &str, update_columns: &[&str]) -> Option<String> {
        self.render_upsert_with(conflict_key, update_columns, IdentifierCaseSource::Entity)
    }

    /// `render_upsert` with an explicit case source.
    pub fn render_upsert_with(
        &self,
        conflict_key: &str,
        update_columns: &[&str],
        source: IdentifierCaseSource,
    ) -> Option<String> {
        match self.capabilities.upsert {
            UpsertStyle::None | UpsertStyle::MergeKey => None,
            UpsertStyle::OnDuplicateKey => {
                let cols = update_columns
                    .iter()
                    .map(|c| {
                        let q = self.quote_if_needed(c, source);
                        format!("{q} = VALUES({q})")
                    })
                    .collect::<Vec<_>>()
                    .join(", ");
                Some(format!("ON DUPLICATE KEY UPDATE {cols}"))
            }
            UpsertStyle::OnConflict => {
                let key = self.quote_if_needed(conflict_key, source);
                let cols = update_columns
                    .iter()
                    .map(|c| {
                        let q = self.quote_if_needed(c, source);
                        format!("{q} = EXCLUDED.{q}")
                    })
                    .collect::<Vec<_>>()
                    .join(", ");
                Some(format!("ON CONFLICT ({key}) DO UPDATE SET {cols}"))
            }
        }
    }

    /// Render a whole-statement upsert (H2 `MERGE INTO … KEY …`, entity case
    /// source). `None` when the dialect has no whole-statement form.
    pub fn render_upsert_statement(
        &self,
        table: &str,
        columns: &[&str],
        conflict_key: &str,
    ) -> Option<String> {
        self.render_upsert_statement_with(
            table,
            columns,
            conflict_key,
            IdentifierCaseSource::Entity,
        )
    }

    /// `render_upsert_statement` with an explicit case source.
    pub fn render_upsert_statement_with(
        &self,
        table: &str,
        columns: &[&str],
        conflict_key: &str,
        source: IdentifierCaseSource,
    ) -> Option<String> {
        match self.capabilities.upsert {
            UpsertStyle::MergeKey => {
                let t = self.quote_if_needed(table, source);
                let cols = columns
                    .iter()
                    .map(|c| self.quote_if_needed(c, source))
                    .collect::<Vec<_>>()
                    .join(", ");
                let k = self.quote_if_needed(conflict_key, source);
                let vals = columns.iter().map(|_| "?").collect::<Vec<_>>().join(", ");
                Some(format!("MERGE INTO {t} ({cols}) KEY ({k}) VALUES ({vals})"))
            }
            _ => None,
        }
    }

    /// Wrap an INSERT that writes explicit values into an identity column
    /// (entity case source). `None` when no wrapper is needed.
    pub fn render_identity_wrapper(&self, table: &str, sql: &str) -> Option<String> {
        self.render_identity_wrapper_with(table, sql, IdentifierCaseSource::Entity)
    }

    /// `render_identity_wrapper` with an explicit case source.
    pub fn render_identity_wrapper_with(
        &self,
        table: &str,
        sql: &str,
        source: IdentifierCaseSource,
    ) -> Option<String> {
        match self.capabilities.identity_wrap {
            IdentityWrap::IdentityInsert => {
                let t = self.quote_if_needed(table, source);
                Some(format!(
                    "SET IDENTITY_INSERT {t} ON;\n{sql}\nSET IDENTITY_INSERT {t} OFF;"
                ))
            }
            IdentityWrap::None => None,
        }
    }
}

// ---------------------------------------------------------------------------
// Row limits on UPDATE / DELETE (C-19, C-20)
// ---------------------------------------------------------------------------

/// A row-count value inside a rendered limit clause.
///
/// `Literal` is the generated-SQL case (`LIMIT 1000`); `Placeholder` is the
/// runtime case (`LIMIT ?` — MyBatis-Plus `page`/`last("LIMIT ?")` style), which
/// carries one bind parameter.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LimitValue {
    Rows(u64),
    Placeholder,
}

/// A rendered pagination clause plus the number of `?` it introduced.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RenderedLimit {
    pub sql: String,
    pub params: usize,
}

/// Where the offset position of a dialect's pagination clause sits relative to
/// the count.
///
/// [`AppendedLimit`] only ever appends the count, so its `params` is `0` or `1`
/// and the count is the last parameter it contributes. The order still matters
/// the moment a caller adds its own `OFFSET ?` (pagination) or renders both
/// placeholders: MySQL and Oracle read the offset first, PostgreSQL reads the
/// count first. It is derived from the dialect's pagination style, never from
/// the caller's argument order.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LimitParamOrder {
    /// No offset position in this clause: the count is the only parameter, and
    /// a literal count binds nothing at all.
    CountOnly,
    /// Bind the offset first, then the count — MySQL `LIMIT ?, ?`, Oracle and
    /// SQL Server `OFFSET ? ROWS FETCH NEXT ? ROWS ONLY`.
    OffsetThenCount,
    /// Bind the count first, then the offset — PostgreSQL `LIMIT ? OFFSET ?`.
    CountThenOffset,
}

/// A statement with a row-limit tail appended, plus the `?` count of the tail.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AppendedLimit {
    pub sql: String,
    pub params: usize,
    /// How the caller must order the tail's bind parameters.
    pub param_order: LimitParamOrder,
}

/// Resolve a dialect by name, alias or display name (case-insensitive).
///
/// `by_name` needs the exact display name (`"MySQL"`, `"DM（达梦）"`); callers
/// upstream pass whatever the user or the settings page produced (`mysql`,
/// `PostgreSQL`, `sqlserver`, …). Unknown names return `None` so a capability
/// question never silently answers "yes".
pub fn resolve(name: &str) -> Option<&'static Dialect> {
    if let Some(dialect) = by_name(name) {
        return Some(dialect);
    }
    let key = normalize_name(name);
    if key.is_empty() {
        return None;
    }
    if let Some(dialect) = ALL
        .iter()
        .find(|dialect| normalize_name(dialect.name) == key)
    {
        return Some(dialect);
    }
    // Short aliases used by the MCP tools and the settings dropdown.
    let canonical = match key.as_str() {
        "postgres" | "pg" => "postgresql",
        "mssql" | "sql" => "sqlserver",
        "sqlite3" => "sqlite",
        "dameng" => "dm",
        "kingbasees" => "kingbase",
        _ => return None,
    };
    ALL.iter()
        .find(|dialect| normalize_name(dialect.name) == canonical)
}

/// Lower-case, ASCII-alphanumeric-only form of a dialect name: `"DM（达梦）"`
/// normalises to `"dm"`, `"SQL Server"` to `"sqlserver"`.
fn normalize_name(name: &str) -> String {
    name.chars()
        .filter(|c| c.is_ascii_alphanumeric())
        .map(|c| c.to_ascii_lowercase())
        .collect()
}

/// Does `dialect` (name or alias) accept a `DELETE … LIMIT n` tail?
///
/// `false` for unknown dialects: an unknown name must never be read as
/// "supported".
pub fn supports_delete_limit(dialect: &str) -> bool {
    resolve(dialect).is_some_and(|d| d.capabilities.supports_delete_limit)
}

/// Does `dialect` (name or alias) accept an `UPDATE … LIMIT n` tail?
pub fn supports_update_limit(dialect: &str) -> bool {
    resolve(dialect).is_some_and(|d| d.capabilities.supports_update_limit)
}

/// Render a `LIMIT` clause for a named dialect, literal or `?` (C-20).
///
/// `None` for an unknown dialect. Equivalent to
/// [`Dialect::render_limit_params`] on the resolved entry.
pub fn render_limit_sql(
    dialect: &str,
    limit: LimitValue,
    offset: Option<LimitValue>,
) -> Option<RenderedLimit> {
    resolve(dialect).map(|d| d.render_limit_params(limit, offset))
}

/// Append a row-limit tail to an `UPDATE` / `DELETE` statement when the dialect
/// supports it (C-19). This is the consumer-facing entry point: L3's wrapper
/// skeleton calls it and renders nothing extra when it returns `None`.
///
/// Returns `None` — never a half-applied edit — when:
/// - the dialect is unknown or lacks the tail for that statement kind
///   (`UPDATE` needs [`Capabilities::supports_update_limit`], `DELETE` needs
///   [`Capabilities::supports_delete_limit`]);
/// - the statement is not an `UPDATE` / `DELETE` (a `SELECT` pagination clause
///   is [`render_limit_sql`]'s job);
/// - the statement already carries a top-level `LIMIT` (idempotent: the input
///   text is returned unchanged).
///
/// The tail is inserted before a trailing `;` so
/// `DELETE FROM t WHERE 1 = 1;` becomes `DELETE FROM t WHERE 1 = 1 LIMIT 10;`.
pub fn append_row_limit(sql: &str, limit: u64, dialect: &str) -> Option<String> {
    append_row_limit_params(sql, LimitValue::Rows(limit), dialect).map(|appended| appended.sql)
}

/// [`append_row_limit`] with a [`LimitValue`]: `LimitValue::Placeholder` renders
/// `LIMIT ?` and reports one bind parameter in [`AppendedLimit::params`], plus
/// the [`LimitParamOrder`] the dialect puts its offset and count in.
pub fn append_row_limit_params(
    sql: &str,
    limit: LimitValue,
    dialect: &str,
) -> Option<AppendedLimit> {
    let dialect = resolve(dialect)?;
    match statement_kind(sql)? {
        RowLimitTarget::Update if dialect.capabilities.supports_update_limit => {}
        RowLimitTarget::Delete if dialect.capabilities.supports_delete_limit => {}
        _ => return None,
    }
    let (body, tail) = split_trailing_semicolon(sql);
    if has_top_level_limit(body) {
        // Already bounded by the caller: hand the text back untouched.
        return Some(AppendedLimit {
            sql: sql.to_string(),
            params: 0,
            param_order: LimitParamOrder::CountOnly,
        });
    }
    let (limit_text, params) = match limit {
        LimitValue::Rows(n) => (n.to_string(), 0),
        LimitValue::Placeholder => ("?".to_string(), 1),
    };
    // Only the count is appended (an UPDATE/DELETE tail has no offset slot), so
    // a literal count binds nothing and a placeholder is the count itself; the
    // order still comes from the dialect, because that is what decides where a
    // caller's own offset parameter would go.
    let param_order = match limit {
        LimitValue::Rows(_) => LimitParamOrder::CountOnly,
        LimitValue::Placeholder => limit_param_order(dialect.capabilities.pagination),
    };
    Some(AppendedLimit {
        sql: format!("{} LIMIT {limit_text}{tail}", body.trim_end()),
        params,
        param_order,
    })
}

/// Bind order of a dialect's pagination clause.
fn limit_param_order(style: PaginationStyle) -> LimitParamOrder {
    match style {
        // `LIMIT ?, ?` reads offset then count.
        PaginationStyle::MySql => LimitParamOrder::OffsetThenCount,
        // `LIMIT ? OFFSET ?` reads count then offset.
        PaginationStyle::Pg => LimitParamOrder::CountThenOffset,
        // `OFFSET ? ROWS FETCH NEXT ? ROWS ONLY` reads offset then count.
        PaginationStyle::OracleFetch | PaginationStyle::SqlServerOffsetFetch => {
            LimitParamOrder::OffsetThenCount
        }
        // A max-only `ROWNUM <= ?` tail carries the count alone (the wrapper's
        // two-layer form has its own bind order, out of this tail-only enum).
        PaginationStyle::OracleRownum => LimitParamOrder::CountOnly,
    }
}

/// Statement kinds that accept a row-limit tail.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RowLimitTarget {
    Update,
    Delete,
}

/// The statement's DML keyword, read past comments and any `WITH` preamble
/// (`WITH x AS (…) DELETE …` is a DELETE).
fn statement_kind(sql: &str) -> Option<RowLimitTarget> {
    for word in top_level_words(sql) {
        match word.as_str() {
            "UPDATE" => return Some(RowLimitTarget::Update),
            "DELETE" => return Some(RowLimitTarget::Delete),
            // The `WITH` list holds CTE names and `AS`, plus the `RECURSIVE`
            // marker — none of them decide the statement kind.
            "WITH" | "RECURSIVE" | "AS" => continue,
            "INSERT" | "SELECT" | "MERGE" | "CREATE" | "TRUNCATE" | "DROP" | "ALTER" => {
                return None;
            }
            _ => continue,
        }
    }
    None
}

/// Every word at parenthesis depth 0, upper-cased, in order.
///
/// Comments, quoted regions (`'…'`, `"…"`, `` `…` ``, `[…]`) and parenthesis
/// groups are skipped, so a subquery's words never leak out and a
/// `limit_count` identifier stays one word (it is not the `LIMIT` keyword).
fn top_level_words(sql: &str) -> Vec<String> {
    let mut words = Vec::new();
    let mut depth = 0usize;
    let mut chars = sql.char_indices().peekable();
    while let Some((_, ch)) = chars.next() {
        match ch {
            '(' => depth += 1,
            ')' => depth = depth.saturating_sub(1),
            '-' | '/' if matches!(chars.peek(), Some((_, '-')) | Some((_, '*'))) => {
                // Line comment (`-- …`) or block comment (`/* … */`). The
                // scanner is byte-wise here, so `--` is followed to the next
                // newline and `/*` to the matching `*/`.
                let is_line = ch == '-' && matches!(chars.peek(), Some((_, '-')));
                chars.next();
                if is_line {
                    for (_, inner) in chars.by_ref() {
                        if inner == '\n' {
                            break;
                        }
                    }
                } else {
                    let mut previous = '\0';
                    for (_, inner) in chars.by_ref() {
                        if previous == '*' && inner == '/' {
                            break;
                        }
                        previous = inner;
                    }
                }
            }
            '\'' | '"' | '`' => {
                for (_, inner) in chars.by_ref() {
                    if inner == ch {
                        break;
                    }
                }
            }
            '[' => {
                for (_, inner) in chars.by_ref() {
                    if inner == ']' {
                        break;
                    }
                }
            }
            _ if depth == 0 && (ch.is_ascii_alphabetic() || ch == '_') => {
                let mut word = String::from(ch);
                while let Some((_, next)) = chars.peek() {
                    if next.is_ascii_alphanumeric() || *next == '_' {
                        word.push(*next);
                        chars.next();
                    } else {
                        break;
                    }
                }
                words.push(word.to_ascii_uppercase());
            }
            _ => {}
        }
    }
    words
}

/// Split `sql` into `(body, tail)`, where `tail` is a trailing `;` (kept).
fn split_trailing_semicolon(sql: &str) -> (&str, &str) {
    let trimmed = sql.trim_end();
    match trimmed.strip_suffix(';') {
        Some(body) => (body, ";"),
        None => (trimmed, ""),
    }
}

/// Does the statement body already carry a top-level `LIMIT`?
fn has_top_level_limit(sql: &str) -> bool {
    top_level_words(sql).iter().any(|word| word == "LIMIT")
}

#[cfg(test)]
mod tests;
