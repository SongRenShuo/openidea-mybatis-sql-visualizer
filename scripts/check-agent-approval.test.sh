#!/usr/bin/env bash
# scripts/check-agent-approval.sh 的自测。
#
# 用法：bash scripts/check-agent-approval.test.sh
#
# 全程在临时目录里造夹具（一个假仓库 + 几份 grants.json），只读被测脚本本身，不碰
# 真实的 %APPDATA%，也不碰本仓的 agent jar：`OPENIDEA_GRANTS` 指夹具的 grants.json，
# `MPSV_AGENT_ROOT` 指夹具仓库根（sync-agent-jar.sh 也用同一个变量，所以夹具里还要
# 一份能过 sha256 pin 的 agent/AGENT_VERSION）。
#
# 钉住的行为：
#   1. 没有 grants.json                     → 0（CI / 干净机器不误伤）
#   2. grants 里没有指向本仓的 path 条目     → 0（装市场包的人不该被拦）
#   3. 本仓条目里没有 java.agent             → 0（这个项目没批准过增强捕获）
#   4. jar 比 grants.json 新                 → 1（换 jar 后没重批），并给出批准步骤
#   5. jar 比 grants.json 旧                 → 0，ok 行带 hash 前 8 位
#   6. 路径写法不同（反斜杠/大小写/尾斜杠）  → 仍能匹配上
#   7. grant 里 path 为空                    → 退回 <repo>/agent/mps-sql-agent.jar
#   8. --quiet                               → skip 不输出、ok 一行、错误照旧
#   9. sha256 pin 不符                       → 1（末尾那道 D-16 检查真的接上了）
#  10. 读不出 grants.json                    → 2（判不了不等于已校验）
#
# 退出：全部通过为 0，任一断言失败为 1，找不到能跑的 python 为 2。
set -uo pipefail

root="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
gate="$root/scripts/check-agent-approval.sh"

if [[ ! -f "$gate" ]]; then
  echo "fail: gate script missing: $gate" >&2
  exit 1
fi

PY=""
for cand in "${PYTHON:-python3}" python3 python py; do
  if command -v "$cand" > /dev/null 2>&1 && "$cand" -I -c 'import json' > /dev/null 2>&1; then
    PY="$cand"
    break
  fi
done
[[ -n "$PY" ]] || { echo "fail: no working python on PATH" >&2; exit 2; }

work="$(mktemp -d "${TMPDIR:-/tmp}/mpsv-agent-approval.XXXXXX")"
trap 'rm -rf "$work"' EXIT

fixture="$work/repo"
mkdir -p "$fixture/agent"
printf 'jar-bytes-one\n' > "$fixture/agent/mps-sql-agent.jar"

sha256_of() {
  if command -v sha256sum > /dev/null 2>&1; then
    sha256sum "$1" | awk '{print $1}'
  else
    shasum -a 256 "$1" | awk '{print $1}'
  fi
}
jar_sha="$(sha256_of "$fixture/agent/mps-sql-agent.jar")"
# 仓库的 sha256 pin：让末尾的 sync-agent-jar.sh --check 通过，好让每条断言只测一件事。
printf '%s\n%s\n' "2026.12.3" "$jar_sha" > "$fixture/agent/AGENT_VERSION"

grants="$work/grants.json"
grant_hash="4e9a78c6477a08f0bf0de418c93f28d2d626b92d5d945a0fb3a058cfdf124190"

# 时间戳用 touch -t（GNU 与 BSD 都认），不依赖 mktemp 出来的 mtime 具体是多少。
old_stamp="202001010000"
new_stamp="202001020000"

pass=0
fail=0
ok() { pass=$((pass + 1)); printf 'pass: %s\n' "$1"; }
no() {
  fail=$((fail + 1))
  printf 'fail: %s\n' "$1"
  [[ -n "${2:-}" ]] && sed 's/^/      /' <<< "$2"
}

# JSON 字符串里的反斜杠要写成 \\，夹具里的路径可能两种写法都有。
jesc() { printf '%s' "$1" | sed 's/\\/\\\\/g'; }

# make_grants <value> <hash> <jar-path>  —— hash 为空表示这个条目里没有 java.agent。
make_grants() {
  local value hash jarpath
  value="$(jesc "$1")"
  hash="$2"
  jarpath="$(jesc "$3")"
  {
    printf '{\n  "format": 1,\n  "migrated": true,\n  "grants": [\n    [\n'
    printf '      { "kind": "path", "value": "%s" },\n' "$value"
    printf '      {\n'
    printf '        "pluginId": "songrenshuo.mybatis-plus-sql-visualizer",\n'
    printf '        "confirmed": true,\n'
    if [[ -n "$hash" ]]; then
      printf '        "granted": ["java.agent"],\n'
      printf '        "binaries": {\n'
      printf '          "java.agent": { "path": "%s", "hash": "%s" }\n' "$jarpath" "$hash"
      printf '        },\n'
    else
      printf '        "granted": [],\n'
      printf '        "binaries": {},\n'
    fi
    printf '        "askOnUse": false\n'
    printf '      }\n    ]\n  ]\n}\n'
  } > "$grants"
}

# run <args...>  —— 用夹具环境跑一次被测脚本，输出与退出码落在 $out / $rc。
run() {
  out="$(OPENIDEA_GRANTS="${grants_override:-$grants}" MPSV_AGENT_ROOT="$fixture" \
    bash "$gate" "$@" 2>&1)"
  rc=$?
}

# expect <name> <want-exit> [needle]  —— 断言退出码，且（给了 needle 时）输出里含它。
expect() {
  local name="$1" want="$2" needle="${3:-}"
  if [[ "$rc" -ne "$want" ]]; then
    no "$name — exit $rc, want $want" "$out"
    return
  fi
  if [[ -n "$needle" ]] && ! grep -qF -- "$needle" <<< "$out"; then
    no "$name — output does not contain: $needle" "$out"
    return
  fi
  ok "$name (exit $rc)"
}

jar="$fixture/agent/mps-sql-agent.jar"
grants_override=""

# 1. 没有 grants.json：跳过，退出 0。CI 与干净机器每跑一次都会走到这条。
grants_override="$work/absent/grants.json"
run
expect "no grants.json skips" 0 "agent approval: skip"

# 2. grants 里只有别的仓库的 path 条目（本机装市场包的情形）：不该拦。
grants_override=""
make_grants "F:\\code\\elsewhere\\other-repo" "$grant_hash" "$jar"
touch -t "$old_stamp" "$grants"
touch -t "$new_stamp" "$jar"
run
expect "unrelated path grant skips" 0 "agent approval: skip"

# 3. 本仓的条目在，但没有 java.agent：这个项目没批准过增强捕获，不是「忘了重批」。
make_grants "$fixture" "" ""
touch -t "$old_stamp" "$grants"
touch -t "$new_stamp" "$jar"
run
expect "grant without java.agent skips" 0 "没有 java.agent"

# 4. jar 比 grants.json 新 → 换过 jar 没重批。这是这道闸存在的唯一理由。
make_grants "$fixture" "$grant_hash" "$jar"
touch -t "$old_stamp" "$grants"
touch -t "$new_stamp" "$jar"
run
expect "jar newer than grants fails" 1 "批准新的 jar"
# 报错里要写清两边的时间和路径，否则用户不知道自己在看哪份文件。
expect "failure names the fix path" 1 "设置 › 插件 › 已安装 › MyBatis SQL Visualizer › Permissions"

# 5. jar 比 grants.json 旧（=批准之后没再换过）→ 放行，ok 行带 hash 前 8 位。
touch -t "$new_stamp" "$grants"
touch -t "$old_stamp" "$jar"
run
expect "jar older than grants passes" 0 "agent approval: ok (hash ${grant_hash:0:8}…)"

# 6. 路径写法归一化：反斜杠、大写、尾斜杠、正斜杠都要认成同一个仓库。
win_style="$(printf '%s' "$fixture" | sed 's|/|\\\\|g')"   # /tmp/x/repo → \tmp\x\repo
for value in "${win_style}\\" "${win_style^^}" "$fixture/" "$fixture//"; do
  make_grants "$value" "$grant_hash" "$jar"
  touch -t "$new_stamp" "$grants"
  touch -t "$old_stamp" "$jar"
  run
  expect "normalised path matches: $value" 0 "agent approval: ok"
done

# 7. grant 里没记 jar 路径时退回 <repo>/agent/mps-sql-agent.jar。
make_grants "$fixture" "$grant_hash" ""
touch -t "$new_stamp" "$grants"
touch -t "$old_stamp" "$jar"
run
expect "empty jar path falls back to the bundled jar" 0 "agent approval: ok"
touch -t "$old_stamp" "$grants"
touch -t "$new_stamp" "$jar"
run
expect "empty jar path still compares mtimes" 1 "批准新的 jar"

# 8. --quiet：skip 不输出、ok 只剩一行、错误照旧（错误不能因为 quiet 就被吞掉）。
grants_override="$work/absent/grants.json"
run --quiet
if [[ "$rc" -eq 0 && -z "$out" ]]; then
  ok "--quiet is silent when skipping (exit 0)"
else
  no "--quiet skip — exit $rc, output: $out"
fi

grants_override=""
make_grants "$fixture" "$grant_hash" "$jar"
touch -t "$new_stamp" "$grants"
touch -t "$old_stamp" "$jar"
run --quiet
lines="$(grep -c . <<< "$out")"
if [[ "$rc" -eq 0 && "$lines" -eq 1 ]] && grep -qF "agent approval: ok" <<< "$out"; then
  ok "--quiet prints exactly the ok line (exit 0)"
else
  no "--quiet ok — exit $rc, $lines line(s)" "$out"
fi

touch -t "$old_stamp" "$grants"
touch -t "$new_stamp" "$jar"
run --quiet
expect "--quiet still reports failures" 1 "批准新的 jar"

# 9. 末尾的 sha256 pin 检查真的接上了：jar 换了字节但没重钉 → 整体失败，
#    即使宿主那边的 mtime 看着没问题（grants 比 jar 新）。
touch -t "$new_stamp" "$grants"
touch -t "$old_stamp" "$jar"
printf 'jar-bytes-swapped\n' > "$jar"
touch -t "$old_stamp" "$jar"
run
expect "sha256 pin mismatch fails the whole gate" 1 "sha256 mismatch"

# 10. grants.json 读不出来（半截 JSON）：判不了 → 2，不许当已校验。
#     先把 jar 恢复成钉住的那份，否则末尾的 sha256 检查会先报 1，测不到 2。
printf 'jar-bytes-one\n' > "$jar"
touch -t "$old_stamp" "$jar"
printf '{ "format": 1, "grants": [ [' > "$grants"
touch -t "$new_stamp" "$grants"
run
expect "unreadable grants.json is exit 2" 2 "读不出 grants.json"

# 恢复成能过 pin 的夹具，收尾时确认夹具本身没被前面的用例弄脏。
printf 'jar-bytes-one\n' > "$jar"
touch -t "$old_stamp" "$jar"
touch -t "$new_stamp" "$grants"
make_grants "$fixture" "$grant_hash" "$jar"
touch -t "$new_stamp" "$grants"
touch -t "$old_stamp" "$jar"
run
expect "fixture restored: approved again" 0 "agent approval: ok"

echo "---"
echo "pass $pass / fail $fail"
[[ "$fail" -eq 0 ]]
