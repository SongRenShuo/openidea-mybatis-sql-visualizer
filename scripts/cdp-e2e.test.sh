#!/usr/bin/env bash
# cdp-e2e.mjs 的自测：钉住 "setup 在 run() 之前抛错时，证据仍要落盘" 这条回归。
#
# 2026-12-09 的事故：outDir 只在 run() 里 mkdir；prepareLinked()/launchIde()
# 先行失败时，finally 之后的 host.log.tail.txt 写入抛 ENOENT，把
# probe.crashed 和原始错误整个盖掉。本夹具用 attach + --prepare + 缺 id 的
# plugin.toml 在 run() 之前制造失败，不碰 IDE（不需要 --launch）。
set -uo pipefail

here="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
script="$here/cdp-e2e.mjs"
pass=0
fail=0

report() { # report <name> <expected-exit> <actual-exit>
  if [ "$2" = "$3" ]; then
    pass=$((pass + 1))
    printf 'ok   %s\n' "$1"
  else
    fail=$((fail + 1))
    printf 'FAIL %s (expected exit %s, got %s)\n' "$1" "$2" "$3"
  fi
}

expect_file() { # expect_file <name> <path>
  if [ -f "$2" ]; then
    pass=$((pass + 1))
    printf 'ok   %s\n' "$1"
  else
    fail=$((fail + 1))
    printf 'FAIL %s (missing %s)\n' "$1" "$2"
  fi
}

expect_dir() { # expect_dir <name> <path>
  if [ -d "$2" ]; then
    pass=$((pass + 1))
    printf 'ok   %s\n' "$1"
  else
    fail=$((fail + 1))
    printf 'FAIL %s (missing %s)\n' "$1" "$2"
  fi
}

expect_grep() { # expect_grep <name> <pattern> <file> ; 0=match, 1=no-match
  if grep -q -- "$2" "$3"; then
    pass=$((pass + 1))
    printf 'ok   %s\n' "$1"
  else
    fail=$((fail + 1))
    printf 'FAIL %s (%s not found in %s)\n' "$1" "$2" "$3"
  fi
}

expect_no_grep() { # expect_no_grep <name> <pattern> <file>
  if grep -q -- "$2" "$3"; then
    fail=$((fail + 1))
    printf 'FAIL %s (%s unexpectedly found in %s)\n' "$1" "$2" "$3"
  else
    pass=$((pass + 1))
    printf 'ok   %s\n' "$1"
  fi
}

work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT

mkdir -p "$work/project"
printf 'name = "broken-fixture"\nversion = "0.0.0"\n' >"$work/project/plugin.toml"

node "$script" --prepare --project "$work/project" --out "$work/evidence" \
  >"$work/stdout" 2>"$work/stderr"
rc=$?

report "pre-run failure exits non-zero" 1 "$rc"
expect_dir "outDir created before run()" "$work/evidence"
expect_file "report.json lands" "$work/evidence/report.json"
expect_file "report.md lands" "$work/evidence/report.md"
expect_grep "report.json records probe.crashed" '"name": "probe.crashed"' "$work/evidence/report.json"
expect_grep "report.json keeps original error" 'has no id/version' "$work/evidence/report.json"
expect_grep "stdout reports probe.crashed" 'FAIL  probe.crashed' "$work/stdout"
expect_grep "stdout keeps original error" 'has no id/version' "$work/stdout"
expect_no_grep "no masking ENOENT in stderr" 'ENOENT' "$work/stderr"

printf '\n%s passed, %s failed\n' "$pass" "$fail"
[ "$fail" -eq 0 ]
