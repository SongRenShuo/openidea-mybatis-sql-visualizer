# Release scripts

Two release scripts, used in this order:

| Script | Output |
| --- | --- |
| `scripts/release.sh` | `dist/<id>-<version>.oiplugin` + `.sha256` |
| `scripts/build-index.sh` | `market/index.json` (the marketplace index the IDE reads) |

`scripts/verify-engine.sh` is unrelated to packaging: it checks the pinned
engine jar against `engine/ENGINE_VERSION.sha256` and runs in CI's `package`
job. `release.sh` deliberately does not call it, so a change to the pin check
cannot break an unrelated release run.

```sh
scripts/verify-engine.sh --pin-only   # pin shape only (CI: no jar there)
scripts/verify-engine.sh <jar>        # pin + digest against a real jar
bash scripts/verify-engine.test.sh    # self-test, temp fixtures only
```

The pin is **one line, one fact**: `<sha256>  sqlv-engine-<ENGINE_VERSION>.jar`
in `engine/ENGINE_VERSION.sha256`, written by the engine repo's Gradle `sha256`
task next to the jar it hashed. Every way it can be unreadable ends as exit `4`
with a reason on stderr — empty, missing, not a regular file, blank first line, a
second line, a digest that is not 64 hex characters, or a file name that does not
match `ENGINE_VERSION`. Before that it could end as a bare `exit 1` from `set -e`
(`awk`/`tr` failing inside the command substitution) with an empty digest in
hand, which reads like a crash and says nothing about the pin; the self-test
pins that.

A locally rebuilt jar never matches the pin: Gradle jars are not
byte-reproducible, so every rebuild has a new digest. Re-pin only from the build
you actually publish, and never "fix" a mismatch by re-pinning to whatever jar
happens to be on disk — the digest is the only statement that the jar users
download is the one this plugin was tested against.

`scripts/check-manifest-api.sh` is a manifest gate, not a packaging step: it
fails when `plugin.toml` declares a contributes key newer than its own
`engines.openidea` floor allows.

`scripts/sync-agent-jar.sh` is the java-agent pin: it copies the capture agent
jar out of the IntelliJ repo and re-writes `agent/AGENT_VERSION`, and its
`--check` mode verifies the bundled jar against that pin in CI. See
[The agent jar pin](#the-agent-jar-pin).

`scripts/check-agent-approval.sh` is the host-side complement: the pin above
says which bytes we *intend* to ship, this one says whether the host actually
*approved* the bytes sitting in your checkout. See
[Host approval vs the repo pin](#host-approval-vs-the-repo-pin).

## The manifest API gate

```sh
scripts/check-manifest-api.sh              # defaults to ./plugin.toml
scripts/check-manifest-api.sh path/to/plugin.toml
bash scripts/check-manifest-api.test.sh    # self-test, temp fixtures only
```

It reads the lower bound of `engines.openidea` (the minor of `^1.19` → 19) and
each contributes key present, then compares against:

| Key | Needs |
| --- | --- |
| `frames`, `markdownHover` / `markdown_hover`, `customEditors` … `binary` | API 1.16 |
| `dialogs`, `overlays` | API 1.18 |

Everything else this repo ships today (commands, keymaps, menus, views,
settings, providers, markerIcons, fileIcons, documentIndexers, mcpTools,
javaAgents, skills) needs no newer API and is not judged. A key above the floor
prints `error: <key> needs plugin API 1.20, but engines.openidea is "^1.19"` and
exits 1; a clean manifest prints `ok` and exits 0. A missing `engines.openidea` is
exit 2 (not a pass). An `engines.openidea` form the script cannot parse (e.g.
`*`) yields a warning and exit 0 — the floor is unknown, so nothing is claimed
in either direction.

### Why the CLI's check cannot replace it

`openidea-plugin check` only knows the extension points of the release it was
built from. A key it does not recognise is downgraded to

```
warning: contributes.dialogs: not supported by this version of the IDE; skipped
```

which reads as harmless and exits 0. But once the host release *does* know the
point, its own validator calls `needs_api("contributes.dialogs", 18)`, and a
floor below 1.18 is a hard error: the extension point fails to prepare and the
whole package does not activate. The CLI is silent in exactly the case this gate
has to catch — and a package that silently skips a dialog shows up in manual
acceptance as "nothing happened", easily logged as our bug.

So the two checks are complementary, not redundant: the CLI catches what its own
release knows, this script catches the version-versus-manifest mismatch the CLI
structurally cannot see. Wire it next to `openidea-plugin check` in CI, and run
it locally before pushing any manifest change.

Maintenance: when upstream ships a point we intend to use, add it to the mapping
inside the script and to the self-test in the same change. The self-test copies
the real `plugin.toml` for its "all current keys" case, so it also breaks if
someone lands an API 1.16+/1.18 key without raising `engines.openidea`.

## The agent jar pin

`agent/sqlv-agent.jar` is the one **committed binary** in this repository
(`plugin.toml`'s `javaAgents[].path` points at it), so the bytes in git are what
every user's capture agent becomes. Nothing else watches it: cargo never reads
it, `openidea-plugin check` validates the manifest rather than the jar, and a
wrong agent only shows up at runtime as "connected but no data" — which is
exactly the bug the 2026-11-27 rebuild fixed by hand.

```sh
scripts/sync-agent-jar.sh --check     # verify the bundled jar against the pin
scripts/sync-agent-jar.sh             # copy from the IntelliJ repo + re-pin
bash scripts/sync-agent-jar.test.sh   # self-test, temp fixtures only
```

`agent/AGENT_VERSION` carries two value lines — version (`YYYY.M.D`, the day the
jar was synced; the jar has no `Implementation-Version`) then sha256 — followed
by `#` comment lines that record where the jar came from. `--check` skips
comments and blank lines, so the provenance can grow without breaking the gate.
Exit codes: `0` match, `1` mismatch or malformed pin, `2` pin missing, `3`
source jar missing (copy mode), `4` jar missing, `64` bad arguments.

The source path is per-machine and therefore overridable:
`SQLV_AGENT_JAR_SOURCE` (old `MPSV_AGENT_JAR_SOURCE` falls back) names the jar
outright; otherwise the script tries `<IntelliJ repo>/build/dist/sqlv-agent.jar`
and then the Gradle sub-project's real output
(`sub-projects/sql-visualizer-agent/build/dist/`, which is where it actually
lands), with `SQLV_INTELLIJ_REPO` (old `MPSV_INTELLIJ_REPO` falls back)
overriding the repo root.

CI runs `--check` in the `static` job: replacing the jar without re-pinning turns
the gate red. Copy mode is never run in CI (the IntelliJ repo is not checked
out there) and the jar itself is never re-committed by CI.

## Host approval vs the repo pin

Two digests guard the same jar, and **they are not interchangeable**:

| | Owner | Algorithm | Where | Answers |
| --- | --- | --- | --- | --- |
| Repo pin (D-16) | this repo | **sha256** | `agent/AGENT_VERSION`, checked by `sync-agent-jar.sh --check` | "are the bytes in git the ones we meant to ship?" |
| Host approval | the IDE | **blake3** | `%APPDATA%/ai.l0ng.openidea/plugins/grants.json`, `binaries["java.agent"].hash` | "did the user approve *these* bytes?" |

Neither value can stand in for the other: same file, different hash, different
question. Filling the host's `hash` with the sha256 from `AGENT_VERSION` (or
hand-editing `grants.json` at all) just keeps failing to match.

**After swapping `agent/sqlv-agent.jar`, re-approve it in the host before
running anything that needs the agent:** 设置 › 插件 › 已安装 › MyBatis SQL
Visualizer › Permissions › **批准新的 jar** → 应用. It takes effect immediately,
no IDE restart. Skip that step and the host silently drops `-javaagent` on
every launch: the process starts, 17890 never listens, the panel stays empty,
and the only trace is one line in the Run console —
`The Java agent of plugin … was not added: … changed since it was approved; review`.
It is a `System` output chunk, so it never reaches the host log either.

```sh
scripts/check-agent-approval.sh            # 已批准 / skip / 未重批
scripts/check-agent-approval.sh --quiet    # only errors, or the ok line
bash scripts/check-agent-approval.test.sh  # self-test, temp fixtures only
```

It reads `${OPENIDEA_GRANTS:-%APPDATA%/ai.l0ng.openidea/plugins/grants.json}`
and looks for the `kind: "path"` grant whose `value` is this repo's root
(backslashes, case and trailing slashes are normalised, so `F:\…` and `/f/…`
compare equal). If that grant records no `java.agent`, or no grant matches at
all — a marketplace install, a clean machine, CI — it skips with exit 0 instead
of inventing a verdict.

The verdict itself is a **mtime heuristic**, not a blake3 recomputation: a jar
newer than `grants.json` means "swapped but not re-approved". The repo has no
blake3 tool and does not grow one for this (see the plan's §四), so two known
deviations are accepted — a swap and an approval inside the same second slips
through, and a fresh `git clone`/`checkout` makes the jar look newer than an old
`grants.json` and asks for one harmless, idempotent re-approval. Missing the
problem is the failure mode that hurts: "starts up but captures nothing" is the
hardest kind to diagnose.

Exit codes: `0` approved or not applicable, `1` swapped-but-not-reapproved or a
sha256 pin mismatch, `2` could not tell (no JSON-capable python, unreadable
`grants.json`, jar recorded but absent), `64` bad arguments. It runs
`sync-agent-jar.sh --check` last and fails with it, so one run reports both the
host approval and the repo pin. `release-smoke.sh` calls it with `--quiet`.

## Two gates this repo does not own

Two checks are produced by other lanes and wired into `build.yml` behind a
file-existence guard, so a lane that has not landed yet cannot turn the gate red:

| Script | Owner | What it guards |
| --- | --- | --- |
| `scripts/check-web-contract.mjs` | L6 (UI) | `web/**` behaviour: every `post({op})`, settings key and DOM id resolves to something on the Rust side — "parses fine, silently does nothing" is what `check-web-syntax.mjs` cannot see |
| `scripts/check-agent-port.sh` | L5 (settings) | `capture.port` single source of truth: the `capture-start` constant and the agent's `args = "port=…"` in `plugin.toml` must agree |

Both steps print a loud "not present yet — skipped" line when the file is
missing, rather than passing silently.

## Prerequisites

```sh
export PATH="/c/Users/USER/.cargo/bin:$PATH"   # Windows Git Bash
openidea-plugin --version                      # must report 0.1.56
```

Exactly 0.1.56: the CLI pins the SDK tag (`v0.1.56` → plugin API 1.19) that
`build` writes into `Cargo.toml`, and that is what `plugin.toml`'s
`engines.openidea = "^1.19"` claims. A CLI built from `main` targets a newer API
line, and no released IDE loads such a component.

## One-time: the publisher key

```sh
openidea-plugin keygen "$HOME/mpsv-publisher.key"
# public key: <base64>   <- register this under your publisher id in the index
```

Rules that are not negotiable:

- The key file never enters the repository, a CI log, an issue or a screenshot.
  `MPSV_KEY_FILE` is read from the environment only; there is no default path.
- Keep two offline backups. Losing the key means a new key, an endorsement by
  the old one (which you no longer have, so users see a key change) and a
  re-registration in every index that lists you.
- `release.sh` refuses to run without it instead of quietly writing an unsigned
  package the IDE would then refuse to install.

`MPSV_PUBLISHER` is the publisher id the key is registered under — the prefix of
the plugin id (`songrenshuo` for `songrenshuo.mybatis-sql-visualizer`). It
defaults to `authors[0]` in `plugin.toml`, and the script prints which one it
used.

## Cutting a release

1. Bump `version` in `plugin.toml` **and** `Cargo.toml` — both must match exactly
   and follow the `YYYY.M.D` date scheme (`docs/规范/版本号规范-说明文档.md`);
   `scripts/check-version-format.sh` is the gate, and the release tag is that
   same string with no `v` prefix. Add the entry to `CHANGELOG.md` — the
   `.oiplugin` change notes are generated from it. All go through the normal
   review and CI gate first.
2. Run:

```sh
export MPSV_KEY_FILE="$HOME/mpsv-publisher.key"
export MPSV_PUBLISHER=songrenshuo     # optional, defaults to authors[0]
export MPSV_OUT_DIR=dist              # optional

scripts/release.sh
```

3. The script does four things, in this order:

   - `openidea-plugin build .` — `pack` copies whatever `dist/plugin.wasm` is
     lying around and does not check whether the component is stale, so the
     build is not optional and not skippable.
   - `openidea-plugin pack . --key … --publisher …` — signed package.
   - `sha256sum` → `<artifact>.sha256` next to the artifact.
   - `openidea-plugin check <artifact>` — re-reads the package as the IDE would
     install it. Its `ok` line is the gate; a non-zero exit fails the script.

   It ends by printing the three readings a release log should carry: wasm size,
   package size, sha256.

4. Verify the checksum independently before uploading:

```sh
cd dist && sha256sum -c ./*.sha256
```

5. Publish both assets (see `docs/registration/L10.md` for the `release.yml`
   this repo applies): GitHub Release and the Gitee mirror must carry the *same*
   bytes, so their sha256 matches. Compare with:

```sh
sha256sum <github-asset> <gitee-asset>
```

6. Rebuild the index: `scripts/build-index.sh` (below).

## Rebuilding the marketplace index

```sh
export MPSV_KEY_FILE="$HOME/mpsv-publisher.key"
export MPSV_PUBLISHER=songrenshuo
export MPSV_DOWNLOAD_BASE="https://github.com/<owner>/<repo>/releases/download/<version>"
scripts/build-index.sh
```

The index lists **every** `.oiplugin` in `MPSV_DIST_DIR` (default `dist`), so
keep older versions there while older IDE lines still need them. Hosting,
the IDE-side URL, update semantics and failure diagnosis are in
`market/README.md`.

### Key rotation

`--previous-key` (env `MPSV_PREVIOUS_KEY`) must name a key that is **already
registered in the index being rewritten**. The CLI checks this and fails with
`--previous-key is not one of <publisher>'s valid keys in the index` if you
point it at a fresh output path. Sequence that works:

```sh
# old key already in market/index.json
MPSV_KEY_FILE=new.key MPSV_PREVIOUS_KEY=old.key scripts/build-index.sh
```

## Rollback

There is no `revoke` subcommand in 0.1.56 (see `market/PUBLISHING.md` §1 for the
full subcommand list). What actually works:

- **Stop offering a bad version**: remove that `.oiplugin` from `MPSV_DIST_DIR`
  and rebuild the index. The version disappears from the index; already
  installed copies keep working (the IDE does not uninstall backwards).
- **Fix it for installed users**: publish a higher version with the fix. Users
  do not auto-downgrade, so a version number cannot be reused — the fixed build
  must be `0.1.x+1`.
- **Do not delete release assets** that published index entries point at; a
  deleted asset turns into a 404 in the IDE. Delete the index entry first, then
  keep the asset around for anyone who installed it directly.

## Gitee mirror notes

- Gitee asset names must match the GitHub ones exactly; the checksum file
  references the artifact by name (`sha256sum -c` reads that name).
- `403 · 无权限` on upload almost always means the repository is not inside the
  Gitee token's "选择仓库" scope, not a real permission error.
- Gitee release assets are uploaded as a separate step from the release record;
  a failed asset upload leaves an empty release behind. Check the asset list
  before announcing.
- Gitee Pages requires real-name verification and serves the repository root,
  so `market/index.json` lands at `https://<user>.gitee.io/<repo>/market/index.json`
  only after the Pages service is enabled for the branch that holds the file.