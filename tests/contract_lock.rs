//! Vendored contract snapshot (`contracts/`) ↔ `contract.lock` ↔ this repo.
//!
//! `contracts/` is a **vendored snapshot** of the IntelliJ-era contract home
//! (`mybatis-plus-sql-visualizer/contracts`, the single source of truth); see
//! `contracts/VENDORED.md`. `contract.lock` pins what was copied. This test is
//! the tripwire for the three ways a snapshot goes wrong:
//!
//! 1. **drift inside the snapshot** — someone edits a vendored schema in this
//!    repo instead of upstreaming it; the per-file and bundle sha256 stop
//!    matching (`bundle_fingerprint_matches_lock`, `per_file_sha256_matches_lock`);
//! 2. **silent reshuffling** — a file is added to or removed from `contracts/`
//!    without touching the lock (`snapshot_has_exactly_the_locked_files`), or the
//!    lock's own file list no longer matches `contract.json.files`;
//! 3. **wiring rot** — the runtime copies (`src/mcp/schemas/*.schema.json`,
//!    `plugin.toml`'s `[[contributes.mcpTools]]`) stop matching the snapshot, so
//!    the contract describes something the shipped plugin no longer is.
//!
//! Fingerprints are computed over **canonical LF** content on purpose: the
//! source repo checks `contracts/` out as CRLF (`* text=auto eol=crlf`) while
//! this repo checks out LF (`* text=auto eol=lf`). Hashing raw worktree bytes
//! would make the same snapshot fingerprint differently in the two repos, which
//! is exactly the false alarm a vendored-lock check must not produce. The
//! algorithm is spelled out in `contracts/VENDORED.md` §3.
//!
//! `sha256` is implemented here rather than pulled in as a dependency: the
//! test-only need does not justify a new crate in the plugin's build graph, and
//! the implementation is checked against the FIPS-180 test vectors in
//! `sha256_implementation_is_trustworthy` before anything else uses it.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use serde_json::Value;

const LOCK: &str = include_str!("../contract.lock");
const CONTRACT_JSON: &str = include_str!("../contracts/contract.json");
const PLUGIN_TOML: &str = include_str!("../plugin.toml");

/// Port-side files that live inside `contracts/` but are **not** part of the
/// upstream snapshot, so they are outside the fingerprint by construction.
const PORT_ONLY_FILES: [&str; 2] = [
    "contracts/VENDORED.md",
    "contracts/fixtures/parity.divergences.json",
];

fn repo_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
}

// ---------------------------------------------------------------------------
// SHA-256 (FIPS 180-4), test-local
// ---------------------------------------------------------------------------

const K: [u32; 64] = [
    0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4, 0xab1c5ed5,
    0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe, 0x9bdc06a7, 0xc19bf174,
    0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f, 0x4a7484aa, 0x5cb0a9dc, 0x76f988da,
    0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7, 0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967,
    0x27b70a85, 0x2e1b2138, 0x4d2c6dfc, 0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85,
    0xa2bfe8a1, 0xa81a664b, 0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070,
    0x19a4c116, 0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
    0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7, 0xc67178f2,
];

fn sha256(bytes: &[u8]) -> [u8; 32] {
    let mut state: [u32; 8] = [
        0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c, 0x1f83d9ab,
        0x5be0cd19,
    ];
    let bit_len = (bytes.len() as u64).wrapping_mul(8);
    let mut message = bytes.to_vec();
    message.push(0x80);
    while message.len() % 64 != 56 {
        message.push(0);
    }
    message.extend_from_slice(&bit_len.to_be_bytes());

    for chunk in message.chunks_exact(64) {
        let mut w = [0u32; 64];
        for (i, word) in chunk.chunks_exact(4).enumerate() {
            w[i] = u32::from_be_bytes([word[0], word[1], word[2], word[3]]);
        }
        for i in 16..64 {
            let s0 = w[i - 15].rotate_right(7) ^ w[i - 15].rotate_right(18) ^ (w[i - 15] >> 3);
            let s1 = w[i - 2].rotate_right(17) ^ w[i - 2].rotate_right(19) ^ (w[i - 2] >> 10);
            w[i] = w[i - 16]
                .wrapping_add(s0)
                .wrapping_add(w[i - 7])
                .wrapping_add(s1);
        }
        let mut x = state;
        for i in 0..64 {
            let s1 = x[4].rotate_right(6) ^ x[4].rotate_right(11) ^ x[4].rotate_right(25);
            let ch = (x[4] & x[5]) ^ (!x[4] & x[6]);
            let t1 = x[7]
                .wrapping_add(s1)
                .wrapping_add(ch)
                .wrapping_add(K[i])
                .wrapping_add(w[i]);
            let s0 = x[0].rotate_right(2) ^ x[0].rotate_right(13) ^ x[0].rotate_right(22);
            let maj = (x[0] & x[1]) ^ (x[0] & x[2]) ^ (x[1] & x[2]);
            let t2 = s0.wrapping_add(maj);
            x[7] = x[6];
            x[6] = x[5];
            x[5] = x[4];
            x[4] = x[3].wrapping_add(t1);
            x[3] = x[2];
            x[2] = x[1];
            x[1] = x[0];
            x[0] = t1.wrapping_add(t2);
        }
        for (slot, value) in state.iter_mut().zip(x) {
            *slot = slot.wrapping_add(value);
        }
    }

    let mut out = [0u8; 32];
    for (i, word) in state.iter().enumerate() {
        out[i * 4..i * 4 + 4].copy_from_slice(&word.to_be_bytes());
    }
    out
}

fn sha256_hex(bytes: &[u8]) -> String {
    sha256(bytes).iter().map(|b| format!("{b:02x}")).collect()
}

#[test]
fn sha256_implementation_is_trustworthy() {
    // FIPS-180-4 / NIST vectors: if these pass, every fingerprint below is
    // comparable with `sha256sum` on the command line.
    assert_eq!(
        sha256_hex(b""),
        "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
    );
    assert_eq!(
        sha256_hex(b"abc"),
        "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
    );
    assert_eq!(
        sha256_hex(b"abcdbcdecdefdefgefghfghighijhijkijkljklmklmnlmnomnopnopq"),
        "248d6a61d20638b8e5c026930c3e6039a33ce45964ff2167f6ecedd419db06c1"
    );
}

// ---------------------------------------------------------------------------
// Canonical content + fingerprint
// ---------------------------------------------------------------------------

/// Canonical form used by the fingerprint: CRLF → LF, nothing else touched.
fn canonical_lf(bytes: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'\r' && bytes.get(i + 1) == Some(&b'\n') {
            out.push(b'\n');
            i += 2;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    out
}

/// `<path bytes> 0x00 <canonical LF content>` per entry, concatenated in
/// ascending path order, hashed once.
fn bundle_sha256(entries: &BTreeMap<String, Vec<u8>>) -> String {
    let mut body = Vec::new();
    for (path, content) in entries {
        body.extend_from_slice(path.as_bytes());
        body.push(0);
        body.extend_from_slice(&canonical_lf(content));
    }
    sha256_hex(&body)
}

fn lock_json() -> Value {
    serde_json::from_str(LOCK).unwrap_or_else(|e| panic!("contract.lock is not valid JSON: {e}"))
}

fn lock_field<'a>(lock: &'a Value, name: &str) -> &'a Value {
    lock.get(name)
        .unwrap_or_else(|| panic!("contract.lock is missing `{name}`"))
}

fn lock_string(lock: &Value, name: &str) -> String {
    lock_field(lock, name)
        .as_str()
        .unwrap_or_else(|| panic!("contract.lock `{name}` must be a string"))
        .to_string()
}

fn lock_files(lock: &Value) -> BTreeMap<String, String> {
    let mut out = BTreeMap::new();
    let entries = lock_field(lock, "files")
        .as_array()
        .unwrap_or_else(|| panic!("contract.lock `files` must be an array"));
    for entry in entries {
        let path = entry
            .get("path")
            .and_then(Value::as_str)
            .unwrap_or_else(|| panic!("contract.lock files[] entry is missing `path`: {entry}"))
            .to_string();
        let sha = entry
            .get("sha256")
            .and_then(Value::as_str)
            .unwrap_or_else(|| panic!("contract.lock files[{path}] is missing `sha256`"))
            .to_string();
        if out.insert(path.clone(), sha).is_some() {
            panic!("contract.lock lists {path} twice");
        }
    }
    out
}

/// Every file under `contracts/` (recursive), POSIX-relative to the repo root.
fn snapshot_paths() -> Vec<String> {
    fn walk(root: &Path, dir: &Path, out: &mut Vec<String>) {
        let listing =
            std::fs::read_dir(dir).unwrap_or_else(|e| panic!("cannot list {}: {e}", dir.display()));
        for entry in listing {
            let path = entry.expect("directory entry").path();
            if path.is_dir() {
                walk(root, &path, out);
            } else {
                let relative = path
                    .strip_prefix(root)
                    .expect("path under repo root")
                    .to_string_lossy()
                    .replace('\\', "/");
                out.push(relative);
            }
        }
    }
    let mut out = Vec::new();
    walk(&repo_root(), &repo_root().join("contracts"), &mut out);
    out.sort();
    out
}

fn read_repo_file(relative: &str) -> Vec<u8> {
    let path = repo_root().join(relative);
    std::fs::read(&path).unwrap_or_else(|e| panic!("cannot read {}: {e}", path.display()))
}

/// The snapshot as the lock describes it: path → canonical content.
fn locked_snapshot(lock: &Value) -> BTreeMap<String, Vec<u8>> {
    lock_files(lock)
        .keys()
        .map(|path| (path.clone(), read_repo_file(path)))
        .collect()
}

// ---------------------------------------------------------------------------
// 1. The snapshot is exactly what the lock pinned
// ---------------------------------------------------------------------------

#[test]
fn bundle_fingerprint_matches_lock() {
    let lock = lock_json();
    let expected = lock_string(&lock, "bundleSha256");
    let actual = bundle_sha256(&locked_snapshot(&lock));
    assert_eq!(
        actual, expected,
        "contracts/ no longer matches contract.lock: bundle sha256 is {actual}, \
         the lock pins {expected}.\n\
         Either the snapshot was edited in this repo (forbidden — see contracts/VENDORED.md §2:\n\
         change the contract upstream, re-vendor, then refresh the lock) or the lock was not\n\
         refreshed after a deliberate re-vendor. Reproduce with the command in contracts/VENDORED.md §3."
    );
}

#[test]
fn per_file_sha256_matches_lock() {
    let lock = lock_json();
    let mut drift = Vec::new();
    for (path, expected) in lock_files(&lock) {
        let actual = sha256_hex(&canonical_lf(&read_repo_file(&path)));
        if actual != expected {
            drift.push(format!("  {path}: lock {expected}, actual {actual}"));
        }
    }
    assert!(
        drift.is_empty(),
        "vendored contract files drifted from contract.lock:\n{}",
        drift.join("\n")
    );
}

#[test]
fn snapshot_has_exactly_the_locked_files() {
    let lock = lock_json();
    let locked: BTreeSet<String> = lock_files(&lock).into_keys().collect();
    let port_only: BTreeSet<String> = PORT_ONLY_FILES.iter().map(|p| p.to_string()).collect();
    let on_disk: BTreeSet<String> = snapshot_paths().into_iter().collect();

    let unlocked: Vec<&String> = on_disk.difference(&locked).collect();
    let unlocked: Vec<&String> = unlocked
        .into_iter()
        .filter(|path| !port_only.contains(*path))
        .collect();
    assert!(
        unlocked.is_empty(),
        "contracts/ holds files the lock does not pin: {unlocked:?}.\n\
         A vendored contract file must be added to contracts/ **and** contract.lock in the same \
         commit; a port-only file must be listed in PORT_ONLY_FILES in this test and in \
         contracts/VENDORED.md."
    );

    let missing: Vec<&String> = locked.difference(&on_disk).collect();
    assert!(
        missing.is_empty(),
        "contract.lock pins files that are not on disk: {missing:?}"
    );

    for path in &on_disk {
        assert!(
            !path.ends_with(".tmp"),
            "{path}: a *.tmp left inside contracts/ would silently join the snapshot"
        );
    }
}

#[test]
fn lock_matches_contract_json() {
    let lock = lock_json();
    let contract: Value = serde_json::from_str(CONTRACT_JSON)
        .unwrap_or_else(|e| panic!("contracts/contract.json is not valid JSON: {e}"));

    let lock_version = lock_field(&lock, "contractVersion")
        .as_u64()
        .unwrap_or_else(|| panic!("contract.lock `contractVersion` must be an integer"));
    let contract_version = contract
        .get("contractVersion")
        .and_then(Value::as_u64)
        .unwrap_or_else(|| panic!("contracts/contract.json is missing integer `contractVersion`"));
    assert_eq!(
        lock_version, contract_version,
        "contract.lock says contractVersion {lock_version}, contracts/contract.json says \
         {contract_version}: a breaking contract change bumps the version in contract.json, so the \
         lock must be refreshed with it"
    );

    let supported = lock_field(&lock, "supportedContractVersions")
        .as_array()
        .unwrap_or_else(|| panic!("contract.lock `supportedContractVersions` must be an array"))
        .iter()
        .map(|v| {
            v.as_u64()
                .expect("supportedContractVersions entries are integers")
        })
        .collect::<Vec<u64>>();
    assert!(
        supported.contains(&contract_version),
        "contractVersion {contract_version} is not inside supportedContractVersions {supported:?}"
    );

    let declared = contract
        .get("files")
        .and_then(Value::as_array)
        .unwrap_or_else(|| panic!("contracts/contract.json is missing `files`"))
        .iter()
        .map(|v| {
            format!(
                "contracts/{}",
                v.as_str().unwrap_or_else(|| panic!(
                    "contracts/contract.json files[] entries must be strings"
                ))
            )
        })
        .collect::<BTreeSet<String>>();
    let locked: BTreeSet<String> = lock_files(&lock).into_keys().collect();
    assert_eq!(
        locked, declared,
        "contract.lock `files` and contracts/contract.json `files` disagree: the snapshot's own \
         manifest is how a re-vendor knows which files belong to the bundle"
    );
}

// ---------------------------------------------------------------------------
// 2. The port's runtime copies still describe the same contract
// ---------------------------------------------------------------------------

fn schema_names(dir: &str) -> BTreeSet<String> {
    let path = repo_root().join(dir);
    let mut out = BTreeSet::new();
    for entry in
        std::fs::read_dir(&path).unwrap_or_else(|e| panic!("cannot list {}: {e}", path.display()))
    {
        let name = entry.expect("directory entry").file_name();
        let name = name.to_string_lossy().to_string();
        if name.ends_with(".schema.json") {
            out.insert(name);
        }
    }
    out
}

#[test]
fn runtime_schemas_match_vendored_schemas() {
    const RUNTIME: &str = "src/mcp/schemas";
    const VENDORED: &str = "contracts/mcp/schemas";

    let runtime = schema_names(RUNTIME);
    let vendored = schema_names(VENDORED);
    assert_eq!(
        runtime,
        vendored,
        "the runtime MCP input schemas and the vendored contract disagree on which files exist.\n\
         runtime only: {:?}\n vendored only: {:?}",
        runtime.difference(&vendored).collect::<Vec<_>>(),
        vendored.difference(&runtime).collect::<Vec<_>>()
    );
    assert_eq!(
        runtime.len(),
        12,
        "expected 12 MCP input schemas, found {}: {runtime:?}",
        runtime.len()
    );

    let mut drift = Vec::new();
    for name in &runtime {
        let live = canonical_lf(&read_repo_file(&format!("{RUNTIME}/{name}")));
        let frozen = canonical_lf(&read_repo_file(&format!("{VENDORED}/{name}")));
        if live != frozen {
            let live_hash = sha256_hex(&live);
            let frozen_hash = sha256_hex(&frozen);
            drift.push(format!(
                "  {name}: runtime sha256 {live_hash}, vendored sha256 {frozen_hash} \
                 (runtime {} bytes, vendored {} bytes)",
                live.len(),
                frozen.len()
            ));
        }
    }
    assert!(
        drift.is_empty(),
        "src/mcp/schemas/ no longer matches the vendored contract (compared with CRLF→LF \
         normalisation, so line endings are not the cause):\n{}\n\
         The MCP argument shape changed in this repo while contracts/mcp/schemas/ still describes \
         the old one. Changing a tool's arguments is a contract change: upstream it, then re-vendor.",
        drift.join("\n")
    );
}

/// One `[[contributes.mcpTools]]` block as the test cares about it.
#[derive(Debug, Default)]
struct ManifestTool {
    name: String,
    read_only: Option<bool>,
    destructive: Option<bool>,
}

fn manifest_tools() -> Vec<ManifestTool> {
    let mut out: Vec<ManifestTool> = Vec::new();
    let mut in_block = false;
    for (index, raw) in PLUGIN_TOML.lines().enumerate() {
        let line = raw.trim();
        if line.starts_with("[[") {
            in_block = line == "[[contributes.mcpTools]]";
            if in_block {
                out.push(ManifestTool::default());
            }
            continue;
        }
        if line.starts_with('[') {
            in_block = false;
            continue;
        }
        if !in_block {
            continue;
        }
        let Some((key, value)) = line.split_once('=') else {
            continue;
        };
        let key = key.trim();
        let value = value.trim();
        let Some(tool) = out.last_mut() else { continue };
        match key {
            "name" => {
                let name = value.trim_matches('"');
                if name.is_empty() || name == value {
                    panic!(
                        "plugin.toml line {}: mcpTools `name` is not a quoted string",
                        index + 1
                    );
                }
                tool.name = name.to_string();
            }
            "readOnly" => tool.read_only = Some(parse_toml_bool(value, index + 1)),
            "destructive" => tool.destructive = Some(parse_toml_bool(value, index + 1)),
            _ => {}
        }
    }
    out
}

fn parse_toml_bool(value: &str, line: usize) -> bool {
    match value {
        "true" => true,
        "false" => false,
        other => panic!("plugin.toml line {line}: expected a boolean, got {other:?}"),
    }
}

#[test]
fn plugin_toml_mcp_tools_match_contract() {
    let contract: Value =
        serde_json::from_str(CONTRACT_JSON).expect("contracts/contract.json is valid JSON");
    assert_eq!(
        contract.get("contractVersion").and_then(Value::as_u64),
        Some(1),
        "contracts/contract.json must stay at contractVersion 1 for this vendored snapshot"
    );

    let tools_json: Value = serde_json::from_str(&String::from_utf8_lossy(&read_repo_file(
        "contracts/mcp/tools.json",
    )))
    .expect("contracts/mcp/tools.json is valid JSON");
    let mut declared: BTreeMap<String, (bool, bool)> = BTreeMap::new();
    for tool in tools_json
        .get("tools")
        .and_then(Value::as_array)
        .expect("contracts/mcp/tools.json is missing `tools`")
    {
        let name = tool
            .get("name")
            .and_then(Value::as_str)
            .unwrap_or_else(|| panic!("contracts/mcp/tools.json entry missing `name`: {tool}"))
            .to_string();
        let read_only = tool
            .get("readOnly")
            .and_then(Value::as_bool)
            .unwrap_or_else(|| panic!("contracts/mcp/tools.json [{name}] missing bool `readOnly`"));
        let destructive = tool
            .get("destructive")
            .and_then(Value::as_bool)
            .unwrap_or_else(|| {
                panic!("contracts/mcp/tools.json [{name}] missing bool `destructive`")
            });
        if declared
            .insert(name.clone(), (read_only, destructive))
            .is_some()
        {
            panic!("contracts/mcp/tools.json declares {name} twice");
        }
    }

    let manifest = manifest_tools();
    let mut seen: BTreeSet<String> = BTreeSet::new();
    let mut diffs: Vec<String> = Vec::new();
    for tool in &manifest {
        if tool.name.is_empty() {
            diffs.push("plugin.toml: a [[contributes.mcpTools]] block has no `name`".to_string());
            continue;
        }
        if !seen.insert(tool.name.clone()) {
            diffs.push(format!("plugin.toml: {} is declared twice", tool.name));
        }
        let Some((read_only, destructive)) = declared.get(&tool.name) else {
            diffs.push(format!(
                "plugin.toml: {} is not in contracts/mcp/tools.json",
                tool.name
            ));
            continue;
        };
        if tool.read_only != Some(*read_only) {
            diffs.push(format!(
                "plugin.toml: {} readOnly = {:?}, contract says {read_only}",
                tool.name, tool.read_only
            ));
        }
        if tool.destructive != Some(*destructive) {
            diffs.push(format!(
                "plugin.toml: {} destructive = {:?}, contract says {destructive}",
                tool.name, tool.destructive
            ));
        }
    }
    for name in declared.keys() {
        if !seen.contains(name) {
            diffs.push(format!(
                "contracts/mcp/tools.json: {name} is described but plugin.toml does not ship it"
            ));
        }
    }

    assert!(
        diffs.is_empty(),
        "plugin.toml [[contributes.mcpTools]] and contracts/mcp/tools.json disagree:\n  {}",
        diffs.join("\n  ")
    );
    assert_eq!(
        declared.len(),
        12,
        "the contract describes {} MCP tools, expected 12",
        declared.len()
    );
    assert_eq!(
        manifest.len(),
        12,
        "plugin.toml ships {} MCP tools, expected 12",
        manifest.len()
    );
}
