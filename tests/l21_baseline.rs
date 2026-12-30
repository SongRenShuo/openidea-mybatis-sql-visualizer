//! Guards for the API 1.21 baseline (P29 L0): the four pins that name one
//! release, and the capability names `plugin.toml` declares.
//!
//! Why these live in `cargo test` rather than in `openidea-plugin check`:
//!
//! * A capability name the SDK's `Capability` enum does not know makes the
//!   whole manifest fail to parse — the host then loads nothing at all, and
//!   `check` only reports it when the CLI on the machine is the same release as
//!   the SDK. The enum is the authority, so this test reads it.
//! * The API 1.21 line ships in nightly releases only, and those attach no
//!   `openidea-plugin` CLI asset, so `check` cannot be the local gate right now
//!   (a 0.1.57 CLI refuses `^1.21` outright). These tests need nothing but the
//!   sources `cargo` already fetched.
//!
//! The SDK's own source is read from the cargo git checkout that `Cargo.lock`
//! names: no network, no assumption about which tag is checked out, and it is
//! the same tree the build compiles against. When that checkout cannot be found
//! (an unusual `CARGO_HOME`, a pruned cache) the capability test falls back to
//! the allow-list below and says so on stderr — it never passes silently.

use std::path::{Path, PathBuf};

fn repo_file(rel: &str) -> String {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join(rel);
    std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("read {}: {e}", path.display()))
}

/// Every plain capability name API 1.27 knows, plus the parameterised families
/// in their `Display` spelling. Kept as a fallback for the SDK-source read and
/// cross-checked against it when that read succeeds, so it cannot drift
/// unnoticed. (API 1.27 adds `fs.read:setting:{key}` and `plugin:{api}` — the
/// latter derived from `apis` in `[[depends]]`, never declared directly in
/// `[capabilities]`; API 1.26 added `url.handle:{h}`, derived from
/// `[[contributes.urlHandlers]]`. The list also keeps the 1.23/1.24 arrivals
/// `build.run`, `project.structure` and `agents.limits`.)
const KNOWN_CAPABILITIES: &[&str] = &[
    "project.read",
    "editor.read",
    "editor.write",
    "project.write",
    "ide.commands",
    "database.sources",
    "database.schema",
    "database.query",
    "vcs.read",
    "vcs.write",
    "build.read",
    "build.run",
    "project.structure",
    "storage",
    "secrets",
    "events",
    "events.input",
    "clipboard",
    "clipboard.read",
    "java.agent",
    "agents",
    "agents.limits",
    "run.output",
    "code.semantics",
    "net:{h}",
    "net:ask",
    "net:setting:{key}",
    "net.http:{h}",
    "net.http:setting:{key}",
    "ipc:{p}",
    "process:{b}",
    "url.handle:{h}",
    "lsp:{s}",
    "fs.read:{p}",
    "fs.read:setting:{key}",
    "fs.write:{p}",
    "plugin:{api}",
];

// --- tiny manifest readers ---------------------------------------------------

/// Drop a trailing `# …` comment. None of the manifest's quoted values contain
/// a `#`, so this is the whole job.
fn strip_comment(line: &str) -> &str {
    match line.find('#') {
        Some(at) => &line[..at],
        None => line,
    }
}

/// Every `"…"` on the line.
fn quoted(line: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut rest = line;
    while let Some(start) = rest.find('"') {
        let after = &rest[start + 1..];
        let Some(end) = after.find('"') else { break };
        out.push(after[..end].to_owned());
        rest = &after[end + 1..];
    }
    out
}

/// The `required` and `optional` names of `[capabilities]`.
fn declared_capabilities(manifest: &str) -> Vec<String> {
    let mut section = String::new();
    let mut collecting = false;
    let mut names = Vec::new();
    for raw in manifest.lines() {
        let line = strip_comment(raw).trim();
        if collecting {
            names.extend(quoted(line));
            if line.contains(']') {
                collecting = false;
            }
            continue;
        }
        if line.starts_with('[') {
            section = line.trim_matches(['[', ']']).trim().to_owned();
            continue;
        }
        if section != "capabilities" {
            continue;
        }
        for key in ["required", "optional"] {
            let Some(rest) = line.strip_prefix(key) else {
                continue;
            };
            let rest = rest.trim_start();
            let Some(rest) = rest.strip_prefix('=') else {
                continue;
            };
            names.extend(quoted(rest));
            collecting = !rest.contains(']');
        }
    }
    names
}

/// The keys of `[capabilities.reasons]`, unquoted.
fn reason_keys(manifest: &str) -> Vec<String> {
    let mut section = String::new();
    let mut keys = Vec::new();
    for raw in manifest.lines() {
        let line = strip_comment(raw).trim();
        if line.is_empty() {
            continue;
        }
        if line.starts_with('[') {
            section = line.trim_matches(['[', ']']).trim().to_owned();
            continue;
        }
        if section != "capabilities.reasons" {
            continue;
        }
        let Some((key, _)) = line.split_once('=') else {
            continue;
        };
        keys.push(key.trim().trim_matches('"').to_owned());
    }
    keys
}

/// `engines.openidea`'s minor number (`"^1.21"` → 21).
fn engines_minor(manifest: &str) -> Option<u32> {
    for raw in manifest.lines() {
        let line = strip_comment(raw).trim();
        let Some(rest) = line.strip_prefix("engines.openidea") else {
            continue;
        };
        let (_, value) = rest.split_once('=')?;
        let value = value.trim().trim_matches('"');
        let rest = value.trim_start_matches(['^', '~', '=']);
        let mut parts = rest.split('.');
        parts.next()?; // "1"
        return parts.next()?.parse().ok();
    }
    None
}

/// The tag `Cargo.toml` pins `openidea-plugin` to.
fn cargo_sdk_tag(cargo_toml: &str) -> Option<String> {
    for raw in cargo_toml.lines() {
        let line = strip_comment(raw).trim();
        if !line.starts_with("openidea-plugin") {
            continue;
        }
        let at = line.find("tag")?;
        let after = &line[at..];
        return quoted(after).into_iter().next();
    }
    None
}

// --- the SDK checkout `Cargo.lock` names ------------------------------------

fn cargo_home() -> Option<PathBuf> {
    if let Ok(value) = std::env::var("CARGO_HOME")
        && !value.trim().is_empty()
    {
        return Some(PathBuf::from(value));
    }
    let home = std::env::var("USERPROFILE")
        .or_else(|_| std::env::var("HOME"))
        .ok()?;
    Some(PathBuf::from(home).join(".cargo"))
}

/// The commit `Cargo.lock` pins for `openidea-plugin` (`git+…?tag=…#<rev>`).
fn sdk_rev(lock: &str) -> Option<String> {
    let mut in_package = false;
    let mut is_sdk = false;
    for line in lock.lines() {
        let line = line.trim();
        if line == "[[package]]" {
            in_package = true;
            is_sdk = false;
            continue;
        }
        if !in_package {
            continue;
        }
        if line.starts_with("name = ") {
            is_sdk = line.contains("\"openidea-plugin\"");
            continue;
        }
        if is_sdk && line.starts_with("source = ") {
            let (_, rev) = line.rsplit_once('#')?;
            return Some(rev.trim_end_matches('"').to_owned());
        }
    }
    None
}

/// The root of the checked-out SDK the build compiles against.
fn sdk_checkout() -> Option<PathBuf> {
    let rev = sdk_rev(&repo_file("Cargo.lock"))?;
    let short = rev.get(..7).unwrap_or(&rev).to_owned();
    let checkouts = cargo_home()?.join("git").join("checkouts");
    for entry in std::fs::read_dir(&checkouts).ok()? {
        let dir = entry.ok()?.path();
        let name = dir.file_name()?.to_string_lossy().to_string();
        if !name.starts_with("openidea-") {
            continue;
        }
        let candidate = dir.join(&short);
        if candidate
            .join("crates/ide-extension/src/capability.rs")
            .is_file()
        {
            return Some(candidate);
        }
    }
    None
}

/// The capability names the SDK's `Capability` `Display` impl writes out. Every
/// arm of that impl is one capability, so the literals between the impl header
/// and the `FromStr` impl are exactly the closed set the manifest parser accepts.
fn sdk_capability_names(checkout: &Path) -> Option<Vec<String>> {
    let source =
        std::fs::read_to_string(checkout.join("crates/ide-extension/src/capability.rs")).ok()?;
    let start = source.find("impl fmt::Display for Capability")?;
    let end = source[start..]
        .find("impl FromStr for Capability")
        .map(|at| start + at)?;
    let names: Vec<String> = quoted(&source[start..end])
        .into_iter()
        .filter(|name| !name.is_empty())
        .collect();
    (!names.is_empty()).then_some(names)
}

/// The `openidea:plugin@x.y.z` version in the SDK's WIT.
fn sdk_wit_api(checkout: &Path) -> Option<String> {
    let wit = checkout.join("wit");
    for entry in std::fs::read_dir(&wit).ok()? {
        let path = entry.ok()?.path();
        if path.extension().and_then(|e| e.to_str()) != Some("wit") {
            continue;
        }
        let text = std::fs::read_to_string(&path).ok()?;
        if let Some(at) = text.find("package openidea:plugin@") {
            let rest = &text[at + "package openidea:plugin@".len()..];
            let version: String = rest
                .chars()
                .take_while(|c| c.is_ascii_digit() || *c == '.')
                .collect();
            if !version.is_empty() {
                return Some(version);
            }
        }
    }
    None
}

// --- the guards -------------------------------------------------------------

/// A name the manifest declares must be one the SDK's `Capability` enum knows.
/// A typo here does not fail the build and does not fail `check` on an older
/// CLI — it makes the installed plugin refuse to load, with one line in the
/// host log. `views.set-badge` is the trap this catches: the API 1.21 docs list
/// it next to real grants, but `host::set_view_badge` needs no capability and
/// the enum has no such variant.
#[test]
fn every_declared_capability_is_a_name_the_sdk_knows() {
    let manifest = repo_file("plugin.toml");
    let declared = declared_capabilities(&manifest);
    assert!(
        declared.len() >= 9,
        "parsed only {} capabilities out of [capabilities]: {:?}",
        declared.len(),
        declared
    );

    let known = match sdk_checkout().as_deref().and_then(sdk_capability_names) {
        Some(names) => {
            // The fallback list must not go stale: every entry has to still be
            // a capability the SDK knows.
            for name in KNOWN_CAPABILITIES {
                assert!(
                    names.iter().any(|known| known == name),
                    "KNOWN_CAPABILITIES lists {name:?}, which the SDK's Capability enum does not have; update the list"
                );
            }
            names
        }
        None => {
            eprintln!(
                "note: the SDK checkout named by Cargo.lock was not found under CARGO_HOME/git/checkouts; \
                 checking capability names against the built-in allow-list only"
            );
            KNOWN_CAPABILITIES.iter().map(|s| (*s).to_owned()).collect()
        }
    };

    for name in &declared {
        // `net:127.0.0.1` / `process:java` are matched by family: the SDK spells
        // them `net:{h}` / `process:{b}` because the argument is free-form.
        let family = name.split_once(':').map(|(kind, _)| kind);
        let accepted = known.iter().any(|known| known == name)
            || family.is_some_and(|kind| {
                known
                    .iter()
                    .any(|known| known.starts_with(&format!("{kind}:")))
            });
        assert!(
            accepted,
            "[capabilities] declares {name:?}, which the SDK's Capability enum does not know; \
             the host would refuse to load the whole package"
        );
    }
}

/// Every `[capabilities.reasons]` key must be a declared capability or one the
/// manifest derives (`java.agent` ← `[[contributes.javaAgents]]`). The host
/// rejects the manifest otherwise, so a typo here is the same failure as above.
#[test]
fn every_reason_key_names_a_declared_or_derived_capability() {
    let manifest = repo_file("plugin.toml");
    let mut allowed = declared_capabilities(&manifest);
    if manifest.contains("[[contributes.javaAgents]]") {
        allowed.push("java.agent".to_owned());
    }
    let keys = reason_keys(&manifest);
    assert!(!keys.is_empty(), "no [capabilities.reasons] keys parsed");
    for key in keys {
        assert!(
            allowed.contains(&key),
            "[capabilities.reasons] has a row for {key:?}, which is neither under [capabilities] \
             nor derived from a contribution; allowed: {allowed:?}"
        );
    }
}

/// `Cargo.toml`'s SDK tag and every workflow's `CLI_TAG` must name one release,
/// and each workflow's `grep -F "<version>"` assertion must assert that same
/// release — otherwise the job installs one CLI and demands another.
#[test]
fn the_sdk_tag_and_every_cli_tag_name_one_release() {
    let tag =
        cargo_sdk_tag(&repo_file("Cargo.toml")).expect("Cargo.toml pins no openidea-plugin tag");
    assert!(
        tag.starts_with('v'),
        "Cargo.toml pins openidea-plugin to {tag:?}; a branch pin is not this repo's baseline"
    );
    let version = tag.trim_start_matches('v');

    let workflows = Path::new(env!("CARGO_MANIFEST_DIR")).join(".github/workflows");
    let mut seen = Vec::new();
    let mut entries: Vec<PathBuf> = std::fs::read_dir(&workflows)
        .expect(".github/workflows")
        .filter_map(|e| e.ok().map(|e| e.path()))
        .filter(|p| matches!(p.extension().and_then(|e| e.to_str()), Some("yml" | "yaml")))
        .collect();
    entries.sort();
    for path in &entries {
        let name = path.file_name().unwrap().to_string_lossy().to_string();
        let text = std::fs::read_to_string(path).expect("workflow");
        for raw in text.lines() {
            let line = strip_comment(raw).trim();
            if let Some(rest) = line.strip_prefix("CLI_TAG")
                && let Some((_, value)) = rest.split_once(':')
            {
                let value = value.trim();
                assert_eq!(
                    value, tag,
                    "{name}: CLI_TAG is {value:?} but Cargo.toml pins the SDK to {tag:?}"
                );
                seen.push(name.clone());
            }
            // `grep -F "0.1.58-nightly.20261205" /tmp/cli-version.txt`
            if line.starts_with("grep") && line.contains("/tmp/cli-version.txt") {
                let asserted = quoted(line);
                let asserted = asserted.first().cloned().unwrap_or_default();
                assert_eq!(
                    asserted, version,
                    "{name}: the CLI version assertion demands {asserted:?} but the tag is {tag:?}"
                );
            }
        }
    }
    // Only the workflows that actually run the CLI must keep the pin. A
    // workflow may drop `CLI_TAG` when it stops calling the tool, so the rule
    // is derived from what each file does rather than from a fixed list — but
    // `build.yml` and `release.yml` build and check the package, so if either
    // goes quiet the pin would silently stop moving. (`market-refresh.yml` used
    // to install the CLI and never call it; it merged with plain Python all
    // along, and on a nightly tag that unused download 404s.)
    for path in &entries {
        let name = path.file_name().unwrap().to_string_lossy().to_string();
        let text = std::fs::read_to_string(path).expect("workflow");
        let calls_the_cli = text.lines().any(|line| {
            let line = strip_comment(line).trim();
            line.starts_with("openidea-plugin ")
                || line.contains("openidea-plugin build")
                || line.contains("/usr/local/bin/openidea-plugin")
        });
        if calls_the_cli {
            assert!(
                seen.contains(&name),
                "{name} runs the openidea-plugin CLI but no longer declares CLI_TAG; \
                 it would install an unpinned tool"
            );
        }
    }
}

/// `engines.openidea` must name the API line of the SDK the build compiles
/// against. A floor below the SDK compiles happily and then fails at load time
/// on the host; a floor above it declares APIs that are not there.
#[test]
fn the_engines_floor_matches_the_sdk_the_build_uses() {
    let manifest = repo_file("plugin.toml");
    let floor = engines_minor(&manifest).expect("plugin.toml has no engines.openidea");
    let Some(checkout) = sdk_checkout() else {
        eprintln!(
            "note: the SDK checkout named by Cargo.lock was not found; engines floor not cross-checked"
        );
        return;
    };
    let Some(api) = sdk_wit_api(&checkout) else {
        eprintln!(
            "note: no `package openidea:plugin@…` found in {}/wit; engines floor not cross-checked",
            checkout.display()
        );
        return;
    };
    let minor: u32 = api
        .split('.')
        .nth(1)
        .and_then(|m| m.parse().ok())
        .unwrap_or_else(|| panic!("cannot read a minor out of the WIT package version {api:?}"));
    assert_eq!(
        floor, minor,
        "plugin.toml declares engines.openidea \"^1.{floor}\" but the pinned SDK ships openidea:plugin@{api}"
    );
}
