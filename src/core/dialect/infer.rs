//! Dialect auto-inference for the preview path (C-62).
//!
//! Ported from the IntelliJ edition's `sql/DialectInference.kt` and
//! `sql/PreviewDialectResolver.kt` in the one shape this edition can actually
//! observe: **evidence first, the setting second, and no guess in between**.
//!
//! Three evidence sources exist here, strongest first:
//!
//! 1. an already connected project data source — the SDK's
//!    `Project::connected_data_sources()` states its `driver` id (API 1.21);
//! 2. a mapper statement's `databaseId` attribute — the MyBatis
//!    `DatabaseIdProvider` name the file itself declares;
//! 3. the configured setting ([`crate::commands::common::configured_dialect`]),
//!    which is where an unknown answer lands.
//!
//! The captured-URL evidence the reference puts first is **not** reachable from
//! this layer: the capture path turns an event's JDBC URL into a per-row badge
//! (`core::dialect::jdbc_url` → `log_panel::row_db`), and that badge is applied
//! where the row is handed over (`views::workbench::send_to_preview`), not by
//! the command. Nothing here invents a "last URL" the plugin does not keep.
//!
//! Two rules keep this from guessing:
//!
//! * a name the dialect registry does not carry (a driver with no rendering
//!   dialect, e.g. `clickhouse`, or a `databaseId` like `DB2`) answers `None`
//!   rather than a near neighbour;
//! * several sources that disagree answer `None` — an ambiguous project is not
//!   evidence for either dialect.

use super::normalize_name;

/// The rendering dialect a connected data source's `driver` id names, or `None`.
///
/// Driver ids are the host's own (`mysql`, `postgres`, `sqlServer`, `oracle`,
/// `sqlite`, `mariadb`, … — see the SDK's `PluginDataSource` docs). A driver id
/// this edition has no rendering dialect for (`clickhouse`, `db2`, …) answers
/// `None`: the caller then keeps looking, and ends on the configured setting.
pub fn from_driver(driver: &str) -> Option<&'static str> {
    let key = normalize_name(driver);
    Some(match key.as_str() {
        "mysql" => "MySQL",
        "mariadb" => "MariaDB",
        "postgres" | "postgresql" | "pg" => "PostgreSQL",
        "oracle" => "Oracle",
        "sqlserver" | "mssql" | "sql" => "SQL Server",
        "sqlite" | "sqlite3" => "SQLite",
        "h2" => "H2",
        "dm" | "dameng" => "DM（达梦）",
        "kingbase" | "kingbasees" => "KingBase（人大金仓）",
        "opengauss" => "openGauss",
        "gaussdb" => "GaussDB",
        "oceanbase" => "OceanBase",
        "highgo" => "HighGo",
        "vastbase" => "Vastbase",
        "goldendb" => "GoldenDB",
        _ => return None,
    })
}

/// The rendering dialect a mapper statement's `databaseId` names, or `None`.
///
/// `databaseId` is a MyBatis `DatabaseIdProvider` product name (`mysql`,
/// `oracle`, `sqlserver`, `postgresql`, `SQLite`, …). It is matched the same way
/// a driver id is; a product this edition has no rendering dialect for (`DB2`,
/// `HSQL`, `DERBY`) answers `None` rather than being mapped onto a lookalike.
pub fn from_database_id(database_id: &str) -> Option<&'static str> {
    from_driver(database_id)
}

/// The one dialect a set of evidence names, or `None`.
///
/// `None` covers both "nothing to say" and "the sources disagree": two
/// connected sources on different databases are not evidence for either, and
/// picking the first would be the guess this module exists to avoid. Names the
/// registry does not know are dropped before the vote, so a `clickhouse` source
/// beside a `mysql` one still leaves MySQL.
pub fn consensus(names: impl IntoIterator<Item = Option<&'static str>>) -> Option<&'static str> {
    let mut found: Option<&'static str> = None;
    for name in names.into_iter().flatten() {
        match found {
            None => found = Some(name),
            Some(previous) if previous == name => {}
            Some(_) => return None,
        }
    }
    found
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn driver_ids_map_to_registered_dialect_names() {
        assert_eq!(from_driver("mysql"), Some("MySQL"));
        assert_eq!(from_driver("postgres"), Some("PostgreSQL"));
        // The host spells it in camelCase (`sqlServer`); `normalize_name` folds
        // case and separators, so both spellings land on the same entry.
        assert_eq!(from_driver("sqlServer"), Some("SQL Server"));
        assert_eq!(from_driver("oracle"), Some("Oracle"));
        assert_eq!(from_driver("sqlite"), Some("SQLite"));
        // Every name this module answers must resolve in the registry, or a
        // caller's `resolve` would fall back to MySQL and hide the bug.
        for driver in [
            "mysql",
            "mariadb",
            "postgres",
            "oracle",
            "sqlServer",
            "sqlite",
            "h2",
            "dm",
            "kingbase",
            "opengauss",
            "gaussdb",
            "oceanbase",
            "highgo",
            "vastbase",
            "goldendb",
        ] {
            let name = from_driver(driver).unwrap_or_else(|| panic!("{driver}"));
            assert!(
                super::super::by_name(name).is_some(),
                "{driver} -> {name} is not a registered dialect"
            );
        }
    }

    #[test]
    fn unknown_drivers_answer_none_rather_than_a_neighbour() {
        // A driver with no rendering dialect: not MySQL, not PostgreSQL.
        assert_eq!(from_driver("clickhouse"), None);
        assert_eq!(from_driver("db2"), None);
        assert_eq!(from_driver(""), None);
        assert_eq!(from_driver("  "), None);
    }

    #[test]
    fn database_ids_use_the_same_table() {
        assert_eq!(from_database_id("oracle"), Some("Oracle"));
        assert_eq!(from_database_id("SQLServer"), Some("SQL Server"));
        assert_eq!(from_database_id("postgresql"), Some("PostgreSQL"));
        assert_eq!(from_database_id("DB2"), None);
        assert_eq!(from_database_id("HSQL"), None);
    }

    #[test]
    fn consensus_is_silent_when_the_sources_disagree() {
        assert_eq!(consensus([]), None);
        assert_eq!(consensus([None, None]), None);
        assert_eq!(consensus([Some("Oracle")]), Some("Oracle"));
        assert_eq!(consensus([Some("Oracle"), Some("Oracle")]), Some("Oracle"));
        // Two connected sources on different databases: no evidence either way.
        assert_eq!(consensus([Some("MySQL"), Some("Oracle")]), None);
        // An unusable source beside a usable one leaves the usable one.
        assert_eq!(consensus([None, Some("MySQL")]), Some("MySQL"));
    }
}
