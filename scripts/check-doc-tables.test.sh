#!/usr/bin/env bash
# Self-test for scripts/check-doc-tables.py（G6 文档表 ↔ 实现）。
#
# Usage: bash scripts/check-doc-tables.test.sh
#
# 两段：
#   a) `--self-test`（脚本内建，9 个夹具：三条检查各自的 0 / 1 / 2 退出码）必须 0；
#   b) 对**本仓库**跑一次，退出码只许是 0（全对得上）或 1（有对不上的读数，脚本
#      会逐条打印 `FAIL:`）——**ec 2 不算过**：2 是「环境读不到东西」，那是装置坏了，
#      不是文档漂移。
#
# 注意 (b) 故意不要求 ec 0：本车道不许改 `README.md` 的两条读数（D-01 / D-02，
# 见 docs/registration/L-G-trigger-nav-docs.md §A1），主控应用前它一定是 1。
# 主控合并后把这一条收紧成 `-eq 0` 即可。
#
# Exit: 0 全部断言通过，1 有断言失败。
set -uo pipefail

root="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
gate="$root/scripts/check-doc-tables.py"

if [[ ! -f "$gate" ]]; then
  echo "fail: gate script missing: $gate" >&2
  exit 1
fi

python="${PYTHON:-python}"

pass=0
fail=0

note_pass() {
  echo "pass: $1"
  pass=$((pass + 1))
}

note_fail() {
  echo "fail: $1" >&2
  fail=$((fail + 1))
}

# a) the built-in self-test
out="$("$python" -I "$gate" --self-test 2>&1)"
rc=$?
if [[ "$rc" -eq 0 ]] && grep -qF "self-test" <<< "$out"; then
  note_pass "--self-test (exit 0)"
else
  note_fail "--self-test — exit $rc"
  sed 's/^/      /' <<< "$out" >&2
fi

# b) the repository itself: 0 or 1, never 2
out="$("$python" -I "$gate" 2>&1)"
rc=$?
case "$rc" in
  0) note_pass "repo check clean (exit 0)" ;;
  1)
    if grep -qF "FAIL:" <<< "$out"; then
      note_pass "repo check reports doc drift (exit 1, each line starts with FAIL:)"
      sed 's/^/      /' <<< "$out"
    else
      note_fail "repo check exited 1 without naming a mismatch"
      sed 's/^/      /' <<< "$out" >&2
    fi
    ;;
  *)
    note_fail "repo check — exit $rc (2 means the fixture is broken, not the docs)"
    sed 's/^/      /' <<< "$out" >&2
    ;;
esac

# c) `--root` pointing at a non-repository must be 2, not 1
work="$(mktemp -d "${TMPDIR:-/tmp}/mpsv-doc-tables-sh.XXXXXX")"
trap 'rm -rf "$work"' EXIT
out="$("$python" -I "$gate" --root "$work" 2>&1)"
rc=$?
if [[ "$rc" -eq 2 ]]; then
  note_pass "--root on an empty directory (exit 2)"
else
  note_fail "--root on an empty directory — exit $rc, want 2"
  sed 's/^/      /' <<< "$out" >&2
fi

echo "check-doc-tables.test.sh: $pass passed, $fail failed"
[[ "$fail" -eq 0 ]]
