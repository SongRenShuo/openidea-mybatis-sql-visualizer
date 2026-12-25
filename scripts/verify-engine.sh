#!/usr/bin/env bash
# Verify the pinned engine jar before the plugin is allowed to start it.
#
# Usage: scripts/verify-engine.sh [--pin-only] [path-to-jar]
#
# --pin-only checks the pin (version + sha256 format) without a jar. CI uses it
# because the jar is never committed: only engine/ENGINE_VERSION and its
# sha256 are in the repository, and the runtime downloads the jar once.
#
# Resolution order (matches src/sidecar::resolve_engine_path):
#   1) the jar passed as $1, else $SQLV_ENGINE_JAR (old $MPSV_ENGINE_JAR falls back),
#      else engine/sqlv-engine-<version>.jar in this repo (developer / link runs);
#   2) the runtime additionally tries <fs.plugin_dir()>/sqlv-engine-<version>.jar
#      and the configured `engine.downloadUrl` — those are not checked here.
#
# Exit codes (stable — referenced by tests and CI):
#   0  ok, or the pin is still pending (0.0.0-*: sidecar disabled, text mode only)
#   2  engine/ENGINE_VERSION missing or not a plain semver
#   3  jar not found
#   4  the pin cannot be trusted: ENGINE_VERSION.sha256 missing, empty,
#      unreadable, multi-line, not 64 hex characters, or naming a jar other than
#      sqlv-engine-<version>.jar
#   5  sha256 mismatch (a corrupt or wrong-version jar)
#
# Exit 4 is deliberate over "let it slide": an unreadable pin used to end the
# script as a bare `exit 1` from `set -e` with an empty digest in hand, which
# reads exactly like a crash and says nothing about what is wrong.
set -euo pipefail

pin_only=0
if [[ "${1:-}" == "--pin-only" ]]; then
  pin_only=1
  shift
fi

root="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
ver_file="$root/engine/ENGINE_VERSION"
sha_file="$root/engine/ENGINE_VERSION.sha256"

if [[ ! -f "$ver_file" ]]; then
  echo "engine: ENGINE_VERSION missing: $ver_file" >&2
  exit 2
fi

version="$(tr -d '[:space:]' < "$ver_file")"

if [[ "$version" == 0.0.0-* ]]; then
  echo "engine: pin is pending ($version) — sidecar stays disabled, text mode only."
  exit 0
fi

# A real pin is a dotted numeric version; anything else means the file drifted.
if [[ ! "$version" =~ ^[0-9]+\.[0-9]+\.[0-9]+([-+][0-9A-Za-z.-]+)?$ ]]; then
  echo "engine: ENGINE_VERSION is not a semver: '$version'" >&2
  exit 2
fi

# Jar selection: explicit argument, then $SQLV_ENGINE_JAR (old $MPSV_ENGINE_JAR
# falls back), then the repo-local jar.
jar="${1:-${SQLV_ENGINE_JAR:-${MPSV_ENGINE_JAR:-$root/engine/sqlv-engine-$version.jar}}}"

# The pin, read once, loudly.
#
# `<hex>  <file name>` is the only accepted shape (`sha256sum` output). Every way
# the read can go wrong ends as exit 4 with the reason on stderr — never as the
# bare `exit 1` that `set -e` produces when `awk` or `tr` fails inside a command
# substitution, which left the script holding an empty digest and saying nothing.
read_pin() {
  if [[ ! -e "$sha_file" ]]; then
    echo "engine: ENGINE_VERSION.sha256 missing (pin=$version): $sha_file" >&2
    exit 4
  fi
  if [[ ! -f "$sha_file" ]]; then
    echo "engine: ENGINE_VERSION.sha256 is not a regular file (pin=$version): $sha_file" >&2
    exit 4
  fi
  if [[ ! -s "$sha_file" ]]; then
    echo "engine: ENGINE_VERSION.sha256 is empty (pin=$version): $sha_file" >&2
    echo "  (record '<sha256>  sqlv-engine-$version.jar'; an empty pin trusts nothing)" >&2
    exit 4
  fi

  local first rest
  if ! first="$(head -n 1 "$sha_file" 2>/dev/null)"; then
    echo "engine: ENGINE_VERSION.sha256 could not be read (pin=$version): $sha_file" >&2
    exit 4
  fi
  if ! rest="$(tail -n +2 "$sha_file" 2>/dev/null)"; then
    echo "engine: ENGINE_VERSION.sha256 could not be read (pin=$version): $sha_file" >&2
    exit 4
  fi
  rest="${rest//[[:space:]]/}"
  if [[ -n "$rest" ]]; then
    echo "engine: ENGINE_VERSION.sha256 records more than one line (pin=$version)" >&2
    echo "  (one pin, one digest: a second line is a second fact that can drift)" >&2
    exit 4
  fi

  pin_digest="${first%%[[:space:]]*}"
  pin_name=""
  if [[ "$first" == *[[:space:]]* ]]; then
    pin_name="${first#"$pin_digest"}"
    pin_name="${pin_name#"${pin_name%%[![:space:]]*}"}"
  fi
  if [[ -z "${pin_digest//[[:space:]]/}" ]]; then
    echo "engine: ENGINE_VERSION.sha256 records no digest (pin=$version): $sha_file" >&2
    echo "  (record '<sha256>  sqlv-engine-$version.jar'; a blank pin trusts nothing)" >&2
    exit 4
  fi
}

# Pin-only: validate the sha256 file itself and stop before any jar lookup.
if [[ "$pin_only" == 1 ]]; then
  read_pin
  expected="${pin_digest,,}"
  if [[ ! "$expected" =~ ^[0-9a-f]{64}$ ]]; then
    echo "engine: ENGINE_VERSION.sha256 is malformed (want 64 hex chars, got '$pin_digest')" >&2
    exit 4
  fi
  # The recorded file name is half the pin: a version bump that leaves the old
  # name behind is the drift this catches (the digest alone cannot say which jar
  # it describes).
  want_name="sqlv-engine-$version.jar"
  if [[ -n "$pin_name" && "$pin_name" != "$want_name" ]]; then
    echo "engine: ENGINE_VERSION.sha256 names '$pin_name' but ENGINE_VERSION is $version" >&2
    echo "  (want $want_name)" >&2
    exit 4
  fi
  echo "engine: pin ok ($version, $expected) — jar not checked (--pin-only)"
  exit 0
fi

if [[ ! -f "$jar" ]]; then
  echo "engine: jar not found: $jar" >&2
  echo "  (build it in the IntelliJ repo, or pass a path / set SQLV_ENGINE_JAR)" >&2
  exit 3
fi

read_pin
expected="${pin_digest,,}"
if [[ ! "$expected" =~ ^[0-9a-f]{64}$ ]]; then
  echo "engine: ENGINE_VERSION.sha256 is malformed (want 64 hex chars, got '$pin_digest')" >&2
  exit 4
fi

if ! actual="$(sha256sum "$jar" | awk '{print $1}')"; then
  echo "engine: could not hash the jar (sha256sum failed): $jar" >&2
  exit 5
fi
if [[ ! "$actual" =~ ^[0-9a-fA-F]{64}$ ]]; then
  echo "engine: sha256sum returned no digest for $jar (got '$actual')" >&2
  exit 5
fi
actual="${actual,,}"

if [[ "$expected" != "$actual" ]]; then
  echo "engine: sha256 mismatch — refusing to start a wrong/corrupt jar" >&2
  echo "  jar      $jar" >&2
  echo "  expected $expected" >&2
  echo "  actual   $actual" >&2
  exit 5
fi

echo "engine: ok ($version, $actual)"