#!/usr/bin/env bash
# check-web-contract.mjs 里「CRUD SQL 高亮接线」六条守卫的自测。
#
# 为什么必须有：静态守卫自己也可能瞎——正则写错、文件读错路径时它照样退 0。
# 这里在临时夹具上逐点改坏一处，要求恰好一条红且指向对应断言，再还原复绿；
# 每一条红都对应 crud.js / crud.html 的那一处改动，绝不动工作区文件。
set -uo pipefail

here="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
repo="$(cd "$here/.." && pwd)"
check="$here/check-web-contract.mjs"
work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT

# 夹具必须让 PAGES 映射表里的文件都存在，否则会混进「文件不存在」的假红。
mkdir -p "$work/root/src"
cp -R "$repo/web" "$work/root/web"
cp -R "$repo/src/views" "$work/root/src/views"
js="$work/root/web/crud.js"
html="$work/root/web/crud.html"
cp "$js" "$work/crud.js.orig"
cp "$html" "$work/crud.html.orig"

cat > "$work/mutate.mjs" <<'NODE'
import { readFileSync, writeFileSync } from 'node:fs';
const [file, from, to] = process.argv.slice(2);
const src = readFileSync(file, 'utf8');
if (!src.includes(from)) {
  console.error(`mutation target not found in ${file}: ${from}`);
  process.exit(2);
}
writeFileSync(file, src.replace(from, to));
NODE

pass=0
fail=0
restore() {
  cp "$work/crud.js.orig" "$js"
  cp "$work/crud.html.orig" "$html"
}

expect_green() {
  local name="$1" out rc
  out="$(node "$check" --root "$work/root" 2>&1)"; rc=$?
  if [ "$rc" -eq 0 ] && printf '%s\n' "$out" | grep -Fq '6 条高亮接线'; then
    pass=$((pass + 1)); printf 'ok   %s\n' "$name"
  else
    fail=$((fail + 1)); printf 'FAIL %s (exit %s)\n%s\n' "$name" "$rc" "$out"
  fi
}

expect_one_red() {
  local name="$1" file="$2" from="$3" to="$4" expect="$5" out rc lines
  restore
  if ! node "$work/mutate.mjs" "$file" "$from" "$to"; then
    fail=$((fail + 1)); printf 'FAIL %s (mutation target missing)\n' "$name"
    return
  fi
  out="$(node "$check" --root "$work/root" 2>&1)"; rc=$?
  lines="$(printf '%s\n' "$out" | grep -c '^error: ' || true)"
  if [ "$rc" -eq 1 ] && [ "$lines" -eq 1 ] && printf '%s\n' "$out" | grep -Fq "$expect"; then
    pass=$((pass + 1)); printf 'ok   %s (exactly 1 red)\n' "$name"
  else
    fail=$((fail + 1)); printf 'FAIL %s (exit %s, %s red lines)\n%s\n' "$name" "$rc" "$lines" "$out"
  fi
}

expect_green 'baseline is green and registers 6 wiring checks'

expect_one_red 'remove shared-module import' "$js" \
  'into as highlightInto, ' '' \
  'imports { into as highlightInto, installStyles }'

expect_one_red 'remove installStyles call' "$js" \
  'installStyles(doc);' 'void doc;' \
  'installs the shared token styles'

expect_one_red 'crudSql falls back to setText' "$js" \
  "highlightInto(\$('crudSql'), candidate.sql)" "setText('crudSql', candidate.sql)" \
  'paints #crudSql through highlightInto'

expect_one_red 'crud-first falls back to textContent' "$js" \
  'highlightInto(first, firstLine(candidate.sql));' 'first.textContent = firstLine(candidate.sql);' \
  'paints .crud-first through highlightInto'

expect_one_red 'crud.html loads crud.js as a classic script' "$html" \
  'type="module" src="./crud.js"' 'src="./crud.js"' \
  'loads crud.js as an ES module'

expect_one_red 'crud.html drops the module dependency' "$html" \
  '<link rel="modulepreload" href="./sql-highlight.js">' '' \
  'declares ./sql-highlight.js as a module dependency'

restore
expect_green 'all mutations restored, green again'

printf '\n%s passed, %s failed\n' "$pass" "$fail"
[ "$fail" -eq 0 ]
