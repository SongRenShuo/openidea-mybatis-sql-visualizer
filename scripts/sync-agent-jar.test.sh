#!/usr/bin/env bash
# Self-test for scripts/sync-agent-jar.sh.
#
# Usage: bash scripts/sync-agent-jar.test.sh
#
# Builds a throwaway fixture repo in a temp directory (`scripts/` + `agent/` + two fake jars) and
# asserts the gate's exit codes. Nothing in the real repository is read or written beyond the
# script under test, and no network or IntelliJ repo is involved: `MPSV_AGENT_ROOT` points the
# script at the fixture.
#
# Exit: 0 when every assertion passes, 1 when any fails.
set -uo pipefail

root="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
gate="$root/scripts/sync-agent-jar.sh"

if [[ ! -f "$gate" ]]; then
  echo "fail: gate script missing: $gate" >&2
  exit 1
fi

work="$(mktemp -d "${TMPDIR:-/tmp}/mpsv-agent-pin.XXXXXX")"
trap 'rm -rf "$work"' EXIT

# A fixture repo: the pin lives in agent/AGENT_VERSION, the jar in agent/sqlv-agent.jar.
fixture="$work/repo"
mkdir -p "$fixture/agent" "$fixture/src"
printf 'jar-bytes-one\n' > "$fixture/agent/sqlv-agent.jar"
printf 'jar-bytes-two\n' > "$fixture/src/other.jar"

sha256_of() {
  if command -v sha256sum > /dev/null 2>&1; then
    sha256sum "$1" | awk '{print $1}'
  else
    shasum -a 256 "$1" | awk '{print $1}'
  fi
}
jar_sha="$(sha256_of "$fixture/agent/sqlv-agent.jar")"

pass=0
fail=0

# check <name> <expected-exit> [expected substring of output]
# Runs the gate in --check mode with MPSV_AGENT_ROOT pointed at the fixture.
check() {
  local name="$1" want="$2" needle="${3:-}" out rc
  out="$(MPSV_AGENT_ROOT="$fixture" bash "$gate" --check 2>&1)"
  rc=$?
  if [[ "$rc" -ne "$want" ]]; then
    echo "fail: $name — exit $rc, want $want"
    sed 's/^/      /' <<< "$out"
    fail=$((fail + 1))
    return
  fi
  if [[ -n "$needle" ]] && ! grep -qF -- "$needle" <<< "$out"; then
    echo "fail: $name — output does not contain: $needle"
    sed 's/^/      /' <<< "$out"
    fail=$((fail + 1))
    return
  fi
  echo "pass: $name (exit $rc)"
  pass=$((pass + 1))
}

pin="$fixture/agent/AGENT_VERSION"

# 1. A matching pin passes and reports both the version and the digest.
printf '%s\n%s\n' "2026.11.27" "$jar_sha" > "$pin"
check "matching pin" 0 "agent: pin ok (2026.11.27, $jar_sha)"

# 2. Comment and blank lines are documentation, not pin data — the file the repo actually ships
#    carries provenance comments, and they must not break parsing.
{
  printf '%s\n' "2026.11.27"
  printf '%s\n' "$jar_sha"
  printf '%s\n' "# provenance: copied from the IntelliJ repo" "" "# another comment"
} > "$pin"
check "comments and blank lines are ignored" 0 "agent: pin ok"

# 3. A jar that changed under a stale pin fails, and the message names both digests.
printf '%s\n%s\n' "2026.11.27" "0000000000000000000000000000000000000000000000000000000000000000" > "$pin"
check "stale pin fails" 1 "sha256 mismatch"

# 4. An uppercase digest in the pin still matches (normalised before comparing).
upper="$(tr 'a-f' 'A-F' <<< "$jar_sha")"
printf '%s\n%s\n' "2026.11.27" "$upper" > "$pin"
check "uppercase digest normalised" 0 "agent: pin ok"

# 5. A missing pin file is exit 2 — "cannot verify" must not read as "verified".
rm -f "$pin"
check "missing pin" 2 "pin file missing"

# 6. A pin with only one value line is malformed, not a pass.
printf '%s\n' "2026.11.27" > "$pin"
check "one value line" 1 "needs two value lines"

# 7. A third value line is malformed: two values, everything else must be a comment.
printf '%s\n%s\n%s\n' "2026.11.27" "$jar_sha" "extra" > "$pin"
check "three value lines" 1 "expected 2"

# 8. A non-date version line is rejected (the version is a YYYY.M.D provenance stamp).
printf '%s\n%s\n' "0.1.56" "$jar_sha" > "$pin"
check "version not a date" 1 "not a YYYY.M.D"

# 9. A short/garbled digest is rejected instead of being compared.
printf '%s\n%s\n' "2026.11.27" "deadbeef" > "$pin"
check "digest not 64 hex" 1 "not 64 hex chars"

# 10. --check against an explicit jar path verifies that jar, not the bundled one.
printf '%s\n%s\n' "2026.11.27" "$jar_sha" > "$pin"
out="$(MPSV_AGENT_ROOT="$fixture" bash "$gate" --check "$fixture/src/other.jar" 2>&1)"
rc=$?
if [[ "$rc" -eq 1 ]] && grep -qF "sha256 mismatch" <<< "$out"; then
  echo "pass: explicit jar path is the one verified (exit 1)"
  pass=$((pass + 1))
else
  echo "fail: explicit jar path — exit $rc, want 1 with a mismatch"
  sed 's/^/      /' <<< "$out"
  fail=$((fail + 1))
fi

# 11. A missing jar in --check is exit 4 (nothing to verify is not a pass).
rm -f "$fixture/agent/sqlv-agent.jar"
check "missing jar" 4 "jar not found"

# 12. Copy mode resolves the source from $SQLV_AGENT_JAR_SOURCE and re-pins; the pin then verifies.
printf 'jar-bytes-one\n' > "$fixture/agent/sqlv-agent.jar"
printf '%s\n%s\n' "2020.1.1" "1111111111111111111111111111111111111111111111111111111111111111" > "$pin"
out="$(MPSV_AGENT_ROOT="$fixture" SQLV_AGENT_JAR_SOURCE="$fixture/src/other.jar" \
  SQLV_AGENT_VERSION="2026.12.1" bash "$gate" 2>&1)"
rc=$?
new_sha="$(sha256_of "$fixture/src/other.jar")"
if [[ "$rc" -eq 0 ]] && grep -qF "sha256   ${jar_sha} → ${new_sha}" <<< "$out"; then
  echo "pass: copy mode re-pins (exit 0)"
  pass=$((pass + 1))
else
  echo "fail: copy mode — exit $rc"
  sed 's/^/      /' <<< "$out"
  fail=$((fail + 1))
fi
check "re-pinned file still verifies" 0 "agent: pin ok (2026.12.1, $new_sha)"

# 12b. SQLV_* wins when both the new and the old source override are set; the old
#      MPSV_AGENT_JAR_SOURCE / MPSV_AGENT_VERSION still work as a fallback.
printf 'jar-bytes-one\n' > "$fixture/agent/sqlv-agent.jar"
printf '%s\n%s\n' "2020.1.1" "1111111111111111111111111111111111111111111111111111111111111111" > "$pin"
out="$(MPSV_AGENT_ROOT="$fixture" \
  SQLV_AGENT_JAR_SOURCE="$fixture/agent/sqlv-agent.jar" \
  MPSV_AGENT_JAR_SOURCE="$fixture/src/other.jar" \
  SQLV_AGENT_VERSION="2026.12.2" bash "$gate" 2>&1)"
rc=$?
if [[ "$rc" -eq 0 ]] && grep -qF "agent: pin ok (2026.12.2, $jar_sha)" \
  <<< "$(MPSV_AGENT_ROOT="$fixture" bash "$gate" --check 2>&1)"; then
  echo "pass: SQLV_* overrides take precedence over MPSV_* (exit 0)"
  pass=$((pass + 1))
else
  echo "fail: SQLV_* precedence — exit $rc"
  sed 's/^/      /' <<< "$out"
  fail=$((fail + 1))
fi

# 13. Copy mode with an unset/absent source is exit 3, not a silent no-op
#     (also exercises the old MPSV_AGENT_JAR_SOURCE fallback).
out="$(MPSV_AGENT_ROOT="$fixture" MPSV_AGENT_JAR_SOURCE="$work/does-not-exist.jar" bash "$gate" 2>&1)"
rc=$?
if [[ "$rc" -eq 3 ]]; then
  echo "pass: absent source is exit 3"
  pass=$((pass + 1))
else
  echo "fail: absent source — exit $rc, want 3"
  sed 's/^/      /' <<< "$out"
  fail=$((fail + 1))
fi

# 14. The real pin in this repository must verify against the real jar: this is the assertion that
#     fails the day someone replaces the binary without re-pinning. It runs last because it is the
#     only case that touches the checkout.
out="$(bash "$gate" --check 2>&1)"
rc=$?
if [[ "$rc" -eq 0 ]]; then
  echo "pass: repository pin matches agent/sqlv-agent.jar (exit 0)"
  pass=$((pass + 1))
else
  echo "fail: repository pin does not match the bundled jar — run scripts/sync-agent-jar.sh"
  sed 's/^/      /' <<< "$out"
  fail=$((fail + 1))
fi

echo "---"
echo "pass $pass / fail $fail"
[[ "$fail" -eq 0 ]]
