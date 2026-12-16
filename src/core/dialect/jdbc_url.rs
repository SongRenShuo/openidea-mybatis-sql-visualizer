//! JDBC URL → target-database badge (T-SqlLogDbTypeBadge).
//!
//! Ported from the IntelliJ edition's `log/agent/JdbcUrlDialects.kt` and
//! `sql/DialectInference.kt` (`UrlSubprotocolDialects`). The agent sends the
//! `connect` URL on every event; the panel's row badge states **that** fact and
//! nothing else. The mapping is deliberately independent of the dialect
//! registry: a badge is a fact, not a rendering setting, so it must never fall
//! back to MySQL for an unknown subprotocol the way `by_name` does.
//!
//! Two namespaces, exactly as in the reference:
//!
//! - [`display_name`] / [`badge_name`] — the **badge** namespace (what the row
//!   header shows: `MySQL`, `DM（达梦）`, `Vastbase`, …);
//! - [`dialect_name`] — the **rendering dialect** namespace (what the formatter
//!   and the preview tab consume: the names `core::dialect::all()` declares).
//!
//! They agree on most subprotocols and differ on a few on purpose: `panwei` /
//! `panweidb` show `Panwei（磐维）` but render as Oracle, and `hsql` /
//! `hsqldb` / `gbasedbt*` / `gbase` have a badge and no rendering dialect.
//!
//! Everything here is a pure function of the URL. Unknown, blank or non-`jdbc:`
//! URLs answer `None` — never a guess, never the configured dialect.
//!
//! **Credentials never leave this module.** `user:password@`, the Oracle thin
//! login prefix and the whole query string are dropped while parsing, so a
//! value returned here is safe to store, push to the page and export.

/// The connection facts parsed out of a URL. Every field is display-safe.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct JdbcTarget {
    /// Database name: the URL path segment, SQL Server's `databaseName=`
    /// parameter, or Oracle's service name / SID.
    pub db_name: Option<String>,
    /// Host, with any inline credentials already stripped.
    pub host: Option<String>,
    /// Port, only when it is all digits (a malformed port is dropped).
    pub port: Option<String>,
}

/// Subprotocol → badge display name. Keys are lowercase; the reference's
/// `JdbcUrlDialects.SUBPROTOCOL_NAMES` (`JdbcUrlDialects.kt:15-51`), one row per
/// entry, in the same order.
const SUBPROTOCOL_NAMES: &[(&str, &str)] = &[
    ("mysql", "MySQL"),
    ("mariadb", "MariaDB"),
    ("postgresql", "PostgreSQL"),
    ("opengauss", "openGauss"),
    ("oracle", "Oracle"),
    ("sqlserver", "SQL Server"),
    ("h2", "H2"),
    ("sqlite", "SQLite"),
    ("hsqldb", "HSQL"),
    ("hsql", "HSQL"),
    ("dm", "DM（达梦）"),
    ("kingbase8", "KingBase（人大金仓）"),
    ("kingbase", "KingBase（人大金仓）"),
    ("oceanbase", "OceanBase"),
    ("gaussdb", "GaussDB"),
    // 瀚高 `jdbc:highgo:` 与海量 `jdbc:vastbase:` / `jdbc:dws:iam:` (the
    // `cn.com.vastbase.Driver` prefixes). Note that `com.highgo:hgdb-pgjdbc` and
    // `vastbase-jdbc` both speak plain `jdbc:postgresql:` — that is the original
    // pgjdbc, and the reference shows `PostgreSQL` for it rather than guessing
    // the product (registered as a known boundary).
    ("highgo", "HighGo"),
    ("vastbase", "Vastbase"),
    ("dws", "Vastbase"),
    ("gbasedbt-sqli", "GBASE"),
    ("gbasedbt", "GBASE"),
    ("gbase", "GBASE"),
    ("panwei", "Panwei（磐维）"),
    ("panweidb", "Panwei（磐维）"),
    ("goldendb", "GoldenDB"),
];

/// Subprotocol → rendering dialect name (`UrlSubprotocolDialects`,
/// `DialectInference.kt:13-77`).
///
/// Values must be spelled exactly as `core::dialect::all()` declares them, or
/// `dialect::by_name` would silently fall back to MySQL. A subprotocol that is
/// absent here has a badge but no rendering dialect (`hsql`, `gbasedbt*`), and
/// the caller keeps the configured dialect.
const SUBPROTOCOL_DIALECTS: &[(&str, &str)] = &[
    ("mysql", "MySQL"),
    ("mariadb", "MariaDB"),
    ("postgresql", "PostgreSQL"),
    ("oracle", "Oracle"),
    ("sqlserver", "SQL Server"),
    ("h2", "H2"),
    ("sqlite", "SQLite"),
    ("dm", "DM（达梦）"),
    ("kingbase8", "KingBase（人大金仓）"),
    ("kingbase", "KingBase（人大金仓）"),
    ("oceanbase", "OceanBase"),
    ("opengauss", "openGauss"),
    ("gaussdb", "GaussDB"),
    ("highgo", "HighGo"),
    ("vastbase", "Vastbase"),
    ("dws", "Vastbase"),
    // 磐维（中国移动）: the SQL compatibility mode is a database-creation
    // parameter (`DBCOMPATIBILITY`, default A = Oracle), not the JDBC
    // `db_compatibility` parameter, so the reference maps it to Oracle and lets
    // the user pick the PG/MySQL modes by hand. The badge above still states the
    // product name — the two namespaces differ on purpose.
    ("panwei", "Oracle"),
    ("panweidb", "Oracle"),
    ("goldendb", "GoldenDB"),
];

/// The ` · ` separator `badge_name` puts between the dialect and the connection
/// facts. It is the single source of the separator: the page splits on it when
/// `log.dataSourceBadgeDetail` is off (`LogEntryRendering.kt:325-330`).
pub const BADGE_DETAIL_SEPARATOR: &str = " \u{00B7} ";

/// The badge display name for `url`, or `None` when there is nothing to state.
///
/// Shape `jdbc:<subprotocol>:…`, subprotocol case-insensitive; a blank URL, a
/// non-`jdbc:` URL or an unknown subprotocol yields `None`.
pub fn display_name(url: Option<&str>) -> Option<&'static str> {
    let subprotocol = subprotocol_of(url)?;
    SUBPROTOCOL_NAMES
        .iter()
        .find(|(key, _)| *key == subprotocol)
        .map(|(_, name)| *name)
}

/// The rendering dialect name for `url`, or `None` when the subprotocol does
/// not identify one (the caller then keeps the configured dialect).
pub fn dialect_name(url: Option<&str>) -> Option<&'static str> {
    let subprotocol = subprotocol_of(url)?;
    SUBPROTOCOL_DIALECTS
        .iter()
        .find(|(key, _)| *key == subprotocol)
        .map(|(_, name)| *name)
}

/// The badge for `url`: `方言` when only the dialect is known, `方言 · 库名@host:port`
/// when connection facts are too, and `None` when neither is.
///
/// The connection facts alone are a badge too (an unknown subprotocol whose
/// authority still parses); a malformed URL yields `None`, which is what makes
/// the row show no badge at all.
pub fn badge_name(url: Option<&str>) -> Option<String> {
    let dialect = display_name(url);
    let Some(target) = target_of(url) else {
        return dialect.map(str::to_string);
    };
    let mut fact = String::new();
    if let Some(db_name) = &target.db_name {
        fact.push_str(db_name);
    }
    if let Some(host) = &target.host {
        if !fact.is_empty() {
            fact.push('@');
        }
        fact.push_str(host);
        if let Some(port) = &target.port {
            fact.push(':');
            fact.push_str(port);
        }
    }
    if fact.is_empty() {
        return dialect.map(str::to_string);
    }
    match dialect {
        Some(dialect) => Some(format!("{dialect}{BADGE_DETAIL_SEPARATOR}{fact}")),
        None => Some(fact),
    }
}

/// The connection facts `url` states, or `None` when it states none.
///
/// Shapes covered (the reference's `targetOf`, `JdbcUrlDialects.kt:110-197`):
///
/// - the common authority form `jdbc:<subprotocol>://host[:port]/db[?query]`;
/// - the semicolon-parameter form `jdbc:sqlserver://host[:port];databaseName=db;…`,
///   where the database is **only** read from `databaseName=` — every other
///   parameter (including `user`/`password`) is ignored;
/// - Oracle thin in both shapes: service name `…thin:[u/p]@//host:port/service`
///   and SID `…thin:[u/p]@host:port:SID`. A TNS long description is not guessed.
///
/// Credentials are dropped by parsing only what follows the **last** `@`, and
/// the query string never reaches the result.
pub fn target_of(url: Option<&str>) -> Option<JdbcTarget> {
    let trimmed = url?.trim();
    if trimmed.is_empty() || !starts_with_jdbc(trimmed) {
        return None;
    }
    let rest = &trimmed["jdbc:".len()..];
    let subprotocol = subprotocol_in(rest)?;
    let data = match rest.split_once(':') {
        Some((_, data)) => data,
        // No `:` after the subprotocol: the reference's `substringAfter(':')`
        // answers the whole string, which then has no `//` authority to parse.
        None => rest,
    };
    match subprotocol.as_str() {
        "oracle" => oracle_target(data),
        _ => authority_target(data),
    }
}

/// `//[u[:p]@]host[:port]/db[?query]`, plus the semicolon-parameter form.
fn authority_target(data: &str) -> Option<JdbcTarget> {
    let mut body = data;
    let mut semi_db: Option<String> = None;
    if let Some((head, params)) = data.split_once(';') {
        body = head;
        for pair in params.split(';') {
            let Some((key, value)) = pair.split_once('=') else {
                continue;
            };
            if !key.is_empty() && key.trim().eq_ignore_ascii_case("databaseName") {
                let value = value.trim();
                if !value.is_empty() {
                    semi_db = Some(value.to_string());
                }
            }
        }
    }
    // An embedded form (`jdbc:h2:mem:…`, `jdbc:sqlite:file`) has no host to
    // state, so the badge stays the plain dialect name.
    let after = body.strip_prefix("//")?;
    let authority_end = after.find(['/', '?']);
    let raw_authority = match authority_end {
        Some(at) => &after[..at],
        None => after,
    };
    // Credentials: only what follows the last `@` inside the authority takes
    // part in the parse, so an inline `user[:password]@` never survives.
    let authority = match raw_authority.rfind('@') {
        Some(at) => &raw_authority[at + 1..],
        None => raw_authority,
    };
    let mut db_name = semi_db;
    if let Some(at) = authority_end
        && after.as_bytes()[at] == b'/'
    {
        let segment = after[at + 1..]
            .split('?')
            .next()
            .unwrap_or("")
            .split('/')
            .next()
            .unwrap_or("")
            .trim();
        if db_name.is_none() && !segment.is_empty() {
            db_name = Some(segment.to_string());
        }
    }
    let (host, port) = parse_authority(authority);
    if db_name.is_none() && host.is_none() {
        return None;
    }
    Some(JdbcTarget {
        db_name,
        host,
        port,
    })
}

/// Oracle thin: `//host:port/service` (service name) or `host:port:SID`.
/// A TNS long description is not guessed (the reference's registered limit).
fn oracle_target(data: &str) -> Option<JdbcTarget> {
    if data.contains('(') {
        return None;
    }
    // The thin login prefix `thin:[user[/password]]@` is dropped the same way.
    let credential_free = match data.rfind('@') {
        Some(at) => &data[at + 1..],
        None => data,
    };
    if credential_free.starts_with("//") {
        return authority_target(credential_free);
    }
    let parts: Vec<&str> = credential_free.split(':').collect();
    match parts.len() {
        // host:port:SID
        3 => Some(JdbcTarget {
            db_name: non_empty(parts[2]),
            host: non_empty(parts[0]),
            port: non_empty(parts[1]).filter(|port| is_port(port)),
        }),
        // host:port, no SID segment
        2 => Some(JdbcTarget {
            db_name: None,
            host: non_empty(parts[0]),
            port: non_empty(parts[1]).filter(|port| is_port(port)),
        }),
        // A TNS alias, a bare name: no fact to state.
        _ => None,
    }
}

/// `host[:port]` → `(host, port)`. The port counts only when it is all digits
/// (a malformed port is dropped rather than half-parsed); a bare IPv6 authority
/// with several colons is not guessed.
fn parse_authority(authority: &str) -> (Option<String>, Option<String>) {
    if authority.is_empty() {
        return (None, None);
    }
    let Some(colon) = authority.rfind(':') else {
        return (Some(authority.to_string()), None);
    };
    let port = &authority[colon + 1..];
    let host = &authority[..colon];
    if is_port(port) {
        let host = (!host.is_empty() && !host.contains(':')).then(|| host.to_string());
        (host, Some(port.to_string()))
    } else {
        // The reference's `authority.takeIf { !it.contains(':') }` cannot hold
        // here: a `:` was just found, so the whole authority is dropped.
        (None, None)
    }
}

fn is_port(port: &str) -> bool {
    !port.is_empty() && port.chars().all(|ch| ch.is_ascii_digit())
}

fn non_empty(value: &str) -> Option<String> {
    (!value.is_empty()).then(|| value.to_string())
}

fn starts_with_jdbc(url: &str) -> bool {
    url.len() >= "jdbc:".len() && url[.."jdbc:".len()].eq_ignore_ascii_case("jdbc:")
}

/// The lowercase subprotocol of a whole URL, when it has one.
fn subprotocol_of(url: Option<&str>) -> Option<String> {
    let trimmed = url?.trim();
    if trimmed.is_empty() || !starts_with_jdbc(trimmed) {
        return None;
    }
    subprotocol_in(&trimmed["jdbc:".len()..])
}

/// The lowercase subprotocol of the part after `jdbc:`.
fn subprotocol_in(rest: &str) -> Option<String> {
    let subprotocol = rest.split(':').next().unwrap_or("").to_lowercase();
    (!subprotocol.is_empty()).then_some(subprotocol)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_subprotocol_maps_to_the_reference_display_name() {
        for (url, expected) in [
            ("jdbc:mysql://h:3306/db", "MySQL"),
            ("jdbc:mariadb://h:3306/db", "MariaDB"),
            ("jdbc:postgresql://h:5432/db", "PostgreSQL"),
            ("jdbc:opengauss://h:5432/db", "openGauss"),
            ("jdbc:oracle:thin:@//h:1521/svc", "Oracle"),
            ("jdbc:sqlserver://h:1433;databaseName=db", "SQL Server"),
            ("jdbc:h2:mem:test", "H2"),
            ("jdbc:sqlite:file.db", "SQLite"),
            ("jdbc:hsqldb:mem:test", "HSQL"),
            ("jdbc:hsql://h:9001/db", "HSQL"),
            ("jdbc:dm://h:5236/db", "DM（达梦）"),
            ("jdbc:kingbase8://h:54321/db", "KingBase（人大金仓）"),
            ("jdbc:kingbase://h:54321/db", "KingBase（人大金仓）"),
            ("jdbc:oceanbase://h:2883/db", "OceanBase"),
            ("jdbc:gaussdb://h:8000/db", "GaussDB"),
            ("jdbc:highgo://h:5866/db", "HighGo"),
            ("jdbc:vastbase://h:5432/db", "Vastbase"),
            ("jdbc:dws:iam://h:5432/db", "Vastbase"),
            ("jdbc:gbasedbt-sqli://h:9088/db", "GBASE"),
            ("jdbc:gbasedbt://h:9088/db", "GBASE"),
            ("jdbc:gbase://h:5258/db", "GBASE"),
            ("jdbc:panwei://h:5432/db", "Panwei（磐维）"),
            ("jdbc:panweidb://h:5432/db", "Panwei（磐维）"),
            ("jdbc:goldendb://h:3306/db", "GoldenDB"),
            // The subprotocol is case-insensitive.
            ("JDBC:MySQL://h:3306/db", "MySQL"),
            ("  jdbc:postgresql://h:5432/db  ", "PostgreSQL"),
        ] {
            assert_eq!(display_name(Some(url)), Some(expected), "{url}");
        }
    }

    #[test]
    fn an_unusable_url_states_no_dialect() {
        for url in [
            None,
            Some(""),
            Some("   "),
            Some("mysql://h:3306/db"),
            Some("jdbc:"),
            Some("jdbc::"),
            Some("jdbc:derby://h:1527/db"),
            Some("http://h:8080/db"),
        ] {
            assert_eq!(display_name(url), None, "{url:?}");
            assert_eq!(dialect_name(url), None, "{url:?}");
        }
    }

    #[test]
    fn the_rendering_dialect_names_the_registry_knows() {
        // The two namespaces differ on purpose: 磐维 renders as Oracle, and the
        // GBASE/HSQL subprotocols have no rendering dialect at all.
        assert_eq!(
            dialect_name(Some("jdbc:panwei://h:5432/db")),
            Some("Oracle")
        );
        assert_eq!(
            dialect_name(Some("jdbc:panweidb://h:5432/db")),
            Some("Oracle")
        );
        assert_eq!(dialect_name(Some("jdbc:hsql://h:9001/db")), None);
        assert_eq!(dialect_name(Some("jdbc:gbasedbt://h:9088/db")), None);
        // Every name it does return is a dialect the formatter can find: a typo
        // would silently fall back to MySQL, exactly like the reference warns.
        for (subprotocol, _) in SUBPROTOCOL_DIALECTS {
            let url = format!("jdbc:{subprotocol}://h:1/db");
            let name = dialect_name(Some(&url)).expect("a mapped subprotocol");
            assert!(
                crate::core::dialect::by_name(name).is_some(),
                "{subprotocol} maps to {name}, which is not a registered dialect"
            );
        }
    }

    #[test]
    fn the_badge_carries_the_dialect_and_the_connection_facts() {
        assert_eq!(
            badge_name(Some("jdbc:postgresql://10.0.0.5:5432/orders")).as_deref(),
            Some("PostgreSQL \u{00B7} orders@10.0.0.5:5432")
        );
        // A URL with no authority keeps the dialect only.
        assert_eq!(badge_name(Some("jdbc:h2:mem:test")).as_deref(), Some("H2"));
        assert_eq!(
            badge_name(Some("jdbc:sqlite:file.db")).as_deref(),
            Some("SQLite")
        );
        // Unknown subprotocol, but the authority still parses: the facts alone.
        assert_eq!(
            badge_name(Some("jdbc:derby://h:1527/db")).as_deref(),
            Some("db@h:1527")
        );
        // Neither dialect nor facts.
        assert_eq!(badge_name(Some("jdbc:derby:mem:db")), None);
        assert_eq!(badge_name(None), None);
    }

    #[test]
    fn credentials_never_reach_the_badge() {
        // The whole point of the parse: `user`, `secret` and the query string
        // are dropped, and only `db@host:port` survives.
        let badge = badge_name(Some(
            "jdbc:mysql://user:secret@host:3306/db?password=secret",
        ))
        .expect("a badge");
        assert_eq!(badge, "MySQL \u{00B7} db@host:3306");
        for leak in ["user", "secret", "password"] {
            assert!(!badge.contains(leak), "{leak} leaked into {badge}");
        }
        // The last `@` wins: a password containing `@` still cannot survive.
        let badge = badge_name(Some("jdbc:mysql://user:p@ss@host:3306/db")).expect("a badge");
        assert_eq!(badge, "MySQL \u{00B7} db@host:3306");
        // Oracle thin login prefixes are stripped the same way.
        let badge =
            badge_name(Some("jdbc:oracle:thin:scott/tiger@//h:1521/orcl")).expect("a badge");
        assert_eq!(badge, "Oracle \u{00B7} orcl@h:1521");
        assert!(
            !badge.contains("scott") && !badge.contains("tiger"),
            "{badge}"
        );
        let badge = badge_name(Some("jdbc:oracle:thin:scott/tiger@h:1521:ORCL")).expect("a badge");
        assert_eq!(badge, "Oracle \u{00B7} ORCL@h:1521");
        // SQL Server: only `databaseName=` is read, the other parameters are not.
        let badge = badge_name(Some(
            "jdbc:sqlserver://h:1433;databaseName=appdb;user=sa;password=hunter2",
        ))
        .expect("a badge");
        assert_eq!(badge, "SQL Server \u{00B7} appdb@h:1433");
        assert!(
            !badge.contains("sa") && !badge.contains("hunter2"),
            "{badge}"
        );
    }

    #[test]
    fn the_connection_facts_follow_the_reference_parse() {
        let target = target_of(Some("jdbc:mysql://h:3306/db?useSSL=false")).expect("target");
        assert_eq!(target.db_name.as_deref(), Some("db"));
        assert_eq!(target.host.as_deref(), Some("h"));
        assert_eq!(target.port.as_deref(), Some("3306"));
        // A malformed port is dropped, the host stays.
        let target = target_of(Some("jdbc:mysql://h:abc/db")).expect("target");
        assert_eq!(target.host, None, "a non-numeric port drops the authority");
        assert_eq!(target.db_name.as_deref(), Some("db"));
        // A path segment deeper than one level states the first one.
        let target = target_of(Some("jdbc:postgresql://h:5432/db/extra")).expect("target");
        assert_eq!(target.db_name.as_deref(), Some("db"));
        // Oracle SID form.
        let target = target_of(Some("jdbc:oracle:thin:@h:1521:ORCL")).expect("target");
        assert_eq!(target.db_name.as_deref(), Some("ORCL"));
        assert_eq!(target.host.as_deref(), Some("h"));
        assert_eq!(target.port.as_deref(), Some("1521"));
        // A TNS long description is not guessed.
        assert_eq!(
            target_of(Some(
                "jdbc:oracle:thin:@(DESCRIPTION=(ADDRESS=(PROTOCOL=TCP)(HOST=h)(PORT=1521)))"
            )),
            None
        );
        // Nothing to state.
        assert_eq!(target_of(None), None);
        assert_eq!(target_of(Some("jdbc:h2:mem:test")), None);
    }
}
