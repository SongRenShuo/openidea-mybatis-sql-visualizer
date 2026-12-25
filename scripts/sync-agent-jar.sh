#!/usr/bin/env bash
# Pin and verify the capture agent jar (plan D-16).
#
# Usage:
#   scripts/sync-agent-jar.sh                  # copy the IntelliJ repo's build output into
#                                              # agent/ and rewrite agent/AGENT_VERSION
#   scripts/sync-agent-jar.sh --check          # verify agent/sqlv-agent.jar against the pin
#   scripts/sync-agent-jar.sh --check <jar>    # verify another jar against the pin
#
# Why this exists: `agent/sqlv-agent.jar` is a **committed binary** — `plugin.toml` points at
# it (`javaAgents[].path`), so whatever bytes are in the repo are what every user's capture agent
# becomes. Nothing else notices when it is replaced without re-pinning: cargo never reads the jar,
# `openidea-plugin check` validates the manifest rather than the jar, and the agent's behaviour is
# only visible at runtime (the 2026-11-27 binary-frame fix is exactly the kind of change that
# shipped with no gate at all). The pin is the only thing that says which bytes are intended.
#
# Pin format — `agent/AGENT_VERSION`, values first so a naive `sed -n 1p` / `sed -n 2p` also works:
#   line 1 (first non-comment line)  version, YYYY.M.D (the day the jar was synced; the jar has no
#                                    Implementation-Version, see its MANIFEST)
#   line 2 (second non-comment line) sha256 of the jar, 64 lowercase hex chars
#   anything after that              `#` comments (provenance); blank lines are ignored too
# `engine/ENGINE_VERSION` splits version and digest into two files; the agent keeps both in one
# because its version is not a semver the runtime compares — it is provenance for humans.
#
# Env overrides (the source path differs per machine, so nothing about it is hardcoded-only):
#   SQLV_AGENT_JAR_SOURCE   source jar to copy (old MPSV_AGENT_JAR_SOURCE falls back)
#   SQLV_AGENT_JAR          jar to verify in --check (default: <repo>/agent/sqlv-agent.jar;
#                           old MPSV_AGENT_JAR falls back)
#   SQLV_AGENT_VERSION      version line to write (default: today as YYYY.M.D;
#                           old MPSV_AGENT_VERSION falls back)
#   SQLV_INTELLIJ_REPO      the IntelliJ repo root used to resolve the default source
#                           (old MPSV_INTELLIJ_REPO falls back)
#   MPSV_AGENT_ROOT         repo root (default: this script's parent directory's parent)
#
# Exit codes (stable — scripts/sync-agent-jar.test.sh asserts them):
#   0  ok / pin matches
#   1  sha256 mismatch, or the pin's value lines are malformed
#   2  agent/AGENT_VERSION missing or unreadable
#   3  source jar not found (copy mode)
#   4  jar missing (copy mode has nothing to copy over; --check has nothing to verify)
#  64  bad arguments
set -uo pipefail

mode="copy"
jar_arg=""
case "${1:-}" in
  --check) mode="check"; jar_arg="${2:-}" ;;
  "") ;;
  -h | --help)
    awk 'NR > 1 && /^#/ { sub(/^# ?/, ""); print; next } NR > 1 { exit }' "${BASH_SOURCE[0]}"
    exit 0
    ;;
  *)
    echo "usage: scripts/sync-agent-jar.sh [--check [jar]]" >&2
    exit 64
    ;;
esac

root="${MPSV_AGENT_ROOT:-$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)}"
pin="$root/agent/AGENT_VERSION"
dest="$root/agent/sqlv-agent.jar"

sha256_of() {
  if command -v sha256sum > /dev/null 2>&1; then
    sha256sum "$1" | awk '{print $1}'
  else
    shasum -a 256 "$1" | awk '{print $1}'
  fi
}

# Values only: `#` comments and blank lines are documentation, not pin data.
#
# Deliberately not `grep -v` in a pipeline: a file of only comments makes grep exit 1 and, under
# `set -o pipefail`, would abort with grep's status instead of ours.
pin_values() {
  local file="$1"
  awk '!/^[[:space:]]*#/ && !/^[[:space:]]*$/' "$file"
}

# read_pin <file> — sets PIN_VERSION / PIN_SHA256, returns 1 on a malformed pin, 2 when unreadable.
read_pin() {
  local file="$1" count
  if [[ ! -f "$file" ]]; then
    echo "agent: pin file missing: $file" >&2
    return 2
  fi
  PIN_VERSION="$(pin_values "$file" | sed -n '1p')"
  PIN_SHA256="$(pin_values "$file" | sed -n '2p' | tr 'A-F' 'a-f')"
  count="$(pin_values "$file" | grep -c . || true)"
  if [[ -z "$PIN_VERSION" || -z "$PIN_SHA256" ]]; then
    echo "agent: $file needs two value lines (version, sha256); got $count" >&2
    echo "  format: <YYYY.M.D> then <64 hex>; '#' lines are comments" >&2
    return 1
  fi
  if ((count > 2)); then
    echo "agent: $file has $count value lines, expected 2 (version, sha256)" >&2
    return 1
  fi
  if [[ ! "$PIN_VERSION" =~ ^[0-9]{4}\.([0-9]|[1-9][0-9])\.([0-9]|[1-9][0-9])(-beta\.[0-9]+)?$ ]]; then
    echo "agent: $file version is not a YYYY.M.D date version: '$PIN_VERSION'" >&2
    return 1
  fi
  if [[ ! "$PIN_SHA256" =~ ^[0-9a-f]{64}$ ]]; then
    echo "agent: $file sha256 is not 64 hex chars: '$PIN_SHA256'" >&2
    return 1
  fi
  return 0
}

# The plan names `<IntelliJ repo>/build/dist/sqlv-agent.jar`; the Gradle build actually writes
# the fat jar under the sub-project. Try the documented path first so the plan stays executable,
# then the real one, so this works on a machine where only the sub-project output exists.
resolve_source() {
  if [[ -n "${SQLV_AGENT_JAR_SOURCE:-${MPSV_AGENT_JAR_SOURCE:-}}" ]]; then
    printf '%s\n' "${SQLV_AGENT_JAR_SOURCE:-$MPSV_AGENT_JAR_SOURCE}"
    return 0
  fi
  local intellij="${SQLV_INTELLIJ_REPO:-${MPSV_INTELLIJ_REPO:-F:/code/Java/Gitee/SongRenShuo/mybatis-plus-sql-visualizer}}"
  local candidate
  for candidate in \
    "$intellij/build/dist/sqlv-agent.jar" \
    "$intellij/sub-projects/sql-visualizer-agent/build/dist/sqlv-agent.jar"; do
    if [[ -f "$candidate" ]]; then
      printf '%s\n' "$candidate"
      return 0
    fi
  done
  return 1
}

write_pin() {
  local version="$1" sha="$2" source="$3" bytes="$4"
  {
    printf '%s\n' "$version"
    printf '%s\n' "$sha"
    printf '%s\n' \
      "# agent/sqlv-agent.jar 的钉值（D-16），由 scripts/sync-agent-jar.sh 写入，别手改。" \
      "# 第 1 行起是值：第 1 行版本（入包日，YYYY.M.D）、第 2 行 sha256；其余 \`#\` 行是说明。" \
      "# 校验：scripts/sync-agent-jar.sh --check（CI 的 static job 同跑），不符即红。" \
      "#" \
      "# 为什么钉：agent jar 是入库的二进制（plugin.toml 的 javaAgents 指向它），cargo 从不读它、" \
      "# openidea-plugin check 只校清单，换掉字节而不重钉时没有任何门禁会察觉。" \
      "#" \
      "# agent jar 自身没有 Implementation-Version（MANIFEST 只有 Premain-Class / Agent-Class /" \
      "# Can-Redefine-Classes / Can-Retransform-Classes），所以版本行只能按同步日打；要追来源，看" \
      "# 下面这行的源路径与 IntelliJ 仓的构建提交。" \
      "#" \
      "# 本次同步：$source" \
      "#             $bytes 字节，$(date -u +%Y-%m-%dT%H:%M:%SZ)"
  } > "$pin"
}

if [[ "$mode" == "check" ]]; then
  jar="${jar_arg:-${SQLV_AGENT_JAR:-${MPSV_AGENT_JAR:-$dest}}}"
  read_pin "$pin"
  case $? in
    0) ;;
    1) exit 1 ;;
    *) exit 2 ;;
  esac
  if [[ ! -f "$jar" ]]; then
    echo "agent: jar not found: $jar" >&2
    exit 4
  fi
  actual="$(sha256_of "$jar")"
  if [[ "$actual" != "$PIN_SHA256" ]]; then
    echo "agent: sha256 mismatch — the bundled jar is not the pinned one" >&2
    echo "  jar      $jar" >&2
    echo "  pinned   $PIN_SHA256  ($pin)" >&2
    echo "  actual   $actual" >&2
    echo "  fix: run scripts/sync-agent-jar.sh after copying the intended jar, then commit both" >&2
    exit 1
  fi
  echo "agent: pin ok (${PIN_VERSION}, ${actual})"
  exit 0
fi

# Copy mode.
source_jar="$(resolve_source)" || {
  echo "agent: source jar not found" >&2
  echo "  tried \$SQLV_AGENT_JAR_SOURCE (or \$MPSV_AGENT_JAR_SOURCE) and the default IntelliJ repo" \
    "(build/dist, then sub-projects/sql-visualizer-agent/build/dist)" >&2
  echo "  set SQLV_AGENT_JAR_SOURCE=<path to sqlv-agent.jar> (or SQLV_INTELLIJ_REPO=<repo root>)" >&2
  exit 3
}

if [[ ! -f "$source_jar" ]]; then
  echo "agent: source jar not found: $source_jar" >&2
  exit 3
fi

if [[ ! -f "$dest" ]]; then
  echo "agent: target missing: $dest (it is committed; check the checkout)" >&2
  exit 4
fi

version="${SQLV_AGENT_VERSION:-${MPSV_AGENT_VERSION:-$(date +%Y).$((10#$(date +%m))).$((10#$(date +%d)))}}"
old_sha="$(sha256_of "$dest")"
cp -f "$source_jar" "$dest"
new_sha="$(sha256_of "$dest")"
bytes="$(stat -c '%s' "$dest" 2>/dev/null || wc -c < "$dest" | tr -d ' ')"

write_pin "$version" "$new_sha" "$source_jar" "$bytes"

echo "agent: synced $source_jar → $dest"
echo "  version  $version"
echo "  sha256   $old_sha → $new_sha"
echo "  bytes    $bytes"
echo "  pinned   $pin"
echo "  next     git add agent/sqlv-agent.jar agent/AGENT_VERSION && git commit -F <msg>"
exit 0
