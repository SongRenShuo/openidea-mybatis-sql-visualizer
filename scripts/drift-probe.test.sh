#!/usr/bin/env bash
# scripts/drift-probe.mjs 的自测。
#
# 用法：bash scripts/drift-probe.test.sh
#
# 在临时目录里按需要复制真实钉值文件造夹具（不碰仓库本体），一处一处改坏，
# 断言探针的读数跟着变。这样钉的是「读数规则」本身，不是「今天的读数」——
# 后者会随上游到货而过期，前者不该过期。
#
# 覆盖：正常读数 / --strict / API 落后消失 / jar 与钉值不符 / engine 钉值不自洽 /
#       Cargo tag 与锁文件矛盾 / --today 推进基线年龄 / --json / 基线缺失 /
#       engine jar 存在时校 sha / contracts 落点存在时对拍转双向。
#
# 退出：全部断言通过为 0，任一失败为 1。
set -euo pipefail

root="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
probe="$root/scripts/drift-probe.mjs"

if [[ ! -f "$probe" ]]; then
  echo "fail: probe script missing: $probe" >&2
  exit 1
fi

work="$(mktemp -d "${TMPDIR:-/tmp}/mpsv-drift-probe.XXXXXX")"
trap 'rm -rf "$work"' EXIT

pass=0
fail=0

# fixture <名字>：复制探针要读的全部真实钉值文件，打印夹具目录。
fixture() {
  local dir="$work/$1"
  mkdir -p "$dir/scripts" "$dir/agent" "$dir/engine" "$dir/tests" "$dir/cases"
  cp "$root/plugin.toml" "$root/Cargo.toml" "$root/Cargo.lock" "$dir/"
  cp "$root/scripts/upstream-baseline.json" "$dir/scripts/"
  cp "$root/agent/AGENT_VERSION" "$root/agent/mps-sql-agent.jar" "$dir/agent/"
  cp "$root/engine/ENGINE_VERSION" "$root/engine/ENGINE_VERSION.sha256" "$dir/engine/"
  cp "$root/tests/cases_parity.rs" "$dir/tests/"
  cp "$root/cases/cases.jsonl" "$dir/cases/"
  printf '%s\n' "$dir"
}

out=""
rc=0

# run <夹具目录> [探针参数...]：跑探针，把输出与退出码留给后面的断言。
run() {
  local dir="$1"
  shift
  set +e
  out="$(node "$probe" --root "$dir" "$@" 2>&1)"
  rc=$?
  set -e
}

assert_rc() {
  local name="$1" want="$2"
  if [[ "$rc" -eq "$want" ]]; then
    pass=$((pass + 1))
    printf 'ok   %s (exit %s)\n' "$name" "$rc"
  else
    fail=$((fail + 1))
    printf 'FAIL %s — exit %s, want %s\n' "$name" "$rc" "$want"
    sed 's/^/      /' <<< "$out"
  fi
}

assert_has() {
  local name="$1" needle="$2"
  if grep -qF -- "$needle" <<< "$out"; then
    pass=$((pass + 1))
    printf 'ok   %s\n' "$name"
  else
    fail=$((fail + 1))
    printf 'FAIL %s — output does not contain: %s\n' "$name" "$needle"
    sed 's/^/      /' <<< "$out"
  fi
}

assert_lacks() {
  local name="$1" needle="$2"
  if grep -qF -- "$needle" <<< "$out"; then
    fail=$((fail + 1))
    printf 'FAIL %s — output unexpectedly contains: %s\n' "$name" "$needle"
    sed 's/^/      /' <<< "$out"
  else
    pass=$((pass + 1))
    printf 'ok   %s\n' "$name"
  fi
}

# ---------------------------------------------------------------------------
# a. 真实钉值的原样读数：四类读数都在、等级对、缺省退出 0
# ---------------------------------------------------------------------------
a="$(fixture clean)"
run "$a"
assert_rc "clean: exits 0 by default" 0
assert_has "clean: api pin read from plugin.toml" '[PASS] api.pinned: engines.openidea'
assert_has "clean: cargo tag matches lock" '[PASS] api.pin-tag-agreement:'
assert_has "clean: 2 released minors behind is RED" '[RED] api.release-gap:'
assert_has "clean: upstream main behind is WARN only" '[WARN] api.main-gap:'
assert_has "clean: agent jar matches the pin" '[PASS] agent.jar-sha:'
assert_has "clean: agent source commits behind is WARN" '[WARN] agent.source-behind:'
assert_has "clean: engine pin is self-consistent" '[PASS] engine.pin-self-consistent:'
assert_has "clean: engine jar absent is SKIP" '[SKIP] engine.jar-sha:'
assert_has "clean: engine frozen > 14 days is WARN" '[WARN] engine.frozen-days:'
assert_has "clean: rust side parity harness is PASS" '[PASS] cases.rust-side-runner:'
assert_has "clean: missing contracts parity land is WARN" '[WARN] cases.original-side-runner:'
assert_has "clean: summary line present" 'drift-probe: 7 pass, 4 warn, 1 red, 1 skip'

# ---------------------------------------------------------------------------
# b. --strict 有 RED 就红
# ---------------------------------------------------------------------------
run "$a" --strict
assert_rc "strict: exits 1 when a RED exists" 1

# ---------------------------------------------------------------------------
# c. 把 API 钉值抬到 ^1.23：release 落后消失、基线变陈旧（WARN）且不再有 RED
# ---------------------------------------------------------------------------
c="$(fixture api-pinned-1.23)"
sed -i 's/^engines\.openidea = "\^1\.21"/engines.openidea = "^1.23"/' "$c/plugin.toml"
run "$c" --strict
assert_rc "api bumped: strict exits 0 (no RED left)" 0
assert_has "api bumped: release gap is PASS" '[PASS] api.release-gap:'
assert_lacks "api bumped: no RED release gap" '[RED] api.release-gap:'
assert_has "api bumped: stale baseline is flagged" '[WARN] api.baseline-fresh:'
assert_has "api bumped: main gap narrows to WARN" '[WARN] api.main-gap:'

# ---------------------------------------------------------------------------
# d. agent jar 字节被换掉：钉值不符即 RED（这正是 AGENT_VERSION 存在的理由）
# ---------------------------------------------------------------------------
d="$(fixture agent-jar-tampered)"
printf 'x' >> "$d/agent/mps-sql-agent.jar"
run "$d" --strict
assert_rc "agent tampered: strict exits 1" 1
assert_has "agent tampered: jar sha mismatch is RED" '[RED] agent.jar-sha:'
assert_has "agent tampered: hint points at the re-pin script" 'scripts/sync-agent-jar.sh'

# ---------------------------------------------------------------------------
# e. ENGINE_VERSION.sha256 指向别的 jar 名：钉值不自洽即 RED
# ---------------------------------------------------------------------------
e="$(fixture engine-pin-broken)"
sed -i 's/mpsv-engine-0\.1\.0\.jar/mpsv-engine-0.2.0.jar/' "$e/engine/ENGINE_VERSION.sha256"
run "$e" --strict
assert_rc "engine pin broken: strict exits 1" 1
assert_has "engine pin broken: names a different jar → RED" '[RED] engine.pin-self-consistent:'

# ---------------------------------------------------------------------------
# f. Cargo.toml 的 tag 与 Cargo.lock 的 tag 矛盾
# ---------------------------------------------------------------------------
f="$(fixture cargo-tag-drift)"
sed -i 's/tag = "v0\.1\.58"/tag = "v0.1.60"/' "$f/Cargo.toml"
run "$f" --strict
assert_rc "cargo tag drift: strict exits 1" 1
assert_has "cargo tag drift: mismatch is RED" '[RED] api.pin-tag-agreement:'

# ---------------------------------------------------------------------------
# g. --today 推进：基线年龄进 engine 冻结天数与 agent 提示（且不读系统时钟）
# ---------------------------------------------------------------------------
run "$a" --today 2027-01-20
assert_rc "today moved: exits 0" 0
assert_has "today moved: agent age shows 34 days" '34 day(s) old as of 2027-01-20'
assert_has "today moved: engine frozen days grow with baseline age" '56 day(s) as of 2027-01-20'
run "$a" --today 2026-12-17
assert_has "today fixed default: engine frozen days stay at 22" '22 day(s) as of 2026-12-17'

# ---------------------------------------------------------------------------
# h. --json 是机器可读的：能 JSON.parse，且 red 计数与人类可读行一致
# ---------------------------------------------------------------------------
run "$a" --json
assert_rc "json: exits 0" 0
json_red="$(node -e 'const o = JSON.parse(require("node:fs").readFileSync(0, "utf8"));
  console.log([o.summary.red, o.summary.pass, o.today].join(" "));' <<< "$out")"
if [[ "$json_red" == "1 7 2026-12-17" ]]; then
  pass=$((pass + 1))
  printf 'ok   json: summary.red=1 pass=7 today fixed\n'
else
  fail=$((fail + 1))
  printf 'FAIL json: summary was %s, want "1 7 2026-12-17"\n' "$json_red"
  sed 's/^/      /' <<< "$out"
fi
assert_lacks "json: no human readable lines" '[PASS] api.pinned:'

# ---------------------------------------------------------------------------
# i. 基线缺失：不是「零读数」，而是明确的失败（否则探针会静默全绿）
# ---------------------------------------------------------------------------
i="$(fixture baseline-missing)"
rm "$i/scripts/upstream-baseline.json"
run "$i"
assert_rc "baseline missing: exits 1" 1
assert_has "baseline missing: says so" 'baseline not found:'

# ---------------------------------------------------------------------------
# j. engine jar 真在仓里：校 sha 通过就 PASS（jar 不在是 SKIP，不是红）
# ---------------------------------------------------------------------------
j="$(fixture engine-jar-present)"
printf 'fake engine jar\n' > "$j/engine/mpsv-engine-0.1.0.jar"
( cd "$j/engine" && sha256sum mpsv-engine-0.1.0.jar > ENGINE_VERSION.sha256 )
run "$j"
assert_rc "engine jar present: exits 0" 0
assert_has "engine jar present: sha verified" '[PASS] engine.jar-sha:'
assert_lacks "engine jar present: no longer SKIP" '[SKIP] engine.jar-sha:'

# ---------------------------------------------------------------------------
# k. contracts 落点真的出现 + 基线标双向：对拍从 WARN 转 PASS
# ---------------------------------------------------------------------------
k="$(fixture parity-two-way)"
mkdir -p "$k/contracts/fixtures"
printf '{"id":"xml-static-001"}\n' > "$k/contracts/fixtures/parity.jsonl"
sed -i 's/"originalSideRunner": false/"originalSideRunner": true/' "$k/scripts/upstream-baseline.json"
run "$k"
assert_rc "parity two-way: exits 0" 0
assert_has "parity two-way: PASS" '[PASS] cases.original-side-runner:'

# ---------------------------------------------------------------------------
# l. 参数校验
# ---------------------------------------------------------------------------
run "$a" --today 2026-13
assert_rc "bad --today: exits 2" 2

# ---------------------------------------------------------------------------
printf '\n%d passed, %d failed\n' "$pass" "$fail"
[[ "$fail" -eq 0 ]]
