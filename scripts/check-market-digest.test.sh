#!/usr/bin/env bash
# scripts/check-market-digest.sh 的自测。
#
# 用法：bash scripts/check-market-digest.test.sh
#
# 在临时目录里造一个假仓库（market/index.json + docs/registry/…toml），只读被测脚本
# 本身，不碰本仓真实索引：仓库根由第一个参数传入。
#
# 钉住的行为：
#   1. 索引里没有本插件                     → 0
#   2. digest 是内容摘要（≠ 登记表 sha256）  → 0
#   3. digest 等于登记表里的 sha256          → 1，并指向 build-index.sh
#   4. digest 不是 64 位小写十六进制         → 1
#   5. digest 大小写混写                     → 1（宿主按小写比）
#   6. 同一插件多版本里只有一条错            → 1，且指出是哪个版本
#   7. market/index.json 缺失                → 2
#   8. 登记表缺失                            → 2
#   9. 索引 JSON 坏了                        → 2
#
# 退出：全部通过为 0，任一断言失败为 1。
set -uo pipefail

root="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
gate="$root/scripts/check-market-digest.sh"
[[ -f "$gate" ]] || { echo "fail: gate script missing: $gate" >&2; exit 1; }

tmp="$(mktemp -d 2> /dev/null || mktemp -d -t mpsvdigest)"
trap 'rm -rf "$tmp"' EXIT

fails=0
pass() { printf 'ok   %s\n' "$*"; }
fail() {
  printf 'FAIL %s\n' "$*" >&2
  fails=$((fails + 1))
}

id="songrenshuo.mybatis-sql-visualizer"
# 一条内容摘要（blake3 形态）与一条文件 sha256，两者不能相等。
content="1111111111111111111111111111111111111111111111111111111111111111"
file_sha="2222222222222222222222222222222222222222222222222222222222222222"

# 造一个假仓库：$1 = digest 值，$2 = registry 里记的 sha256（缺省 $file_sha）
mk_repo() {
  local digest="$1" sha="${2:-$file_sha}" dir="$tmp/repo-$RANDOM$RANDOM"
  mkdir -p "$dir/market" "$dir/docs/registry"
  cat > "$dir/market/index.json" <<JSON
{
  "publishers": [{"id": "songrenshuo"}],
  "plugins": [
    {"id": "$id", "version": "2026.12.7", "digest": "$digest",
     "download": "https://example.invalid/x.oiplugin"}
  ]
}
JSON
  cat > "$dir/docs/registry/plugins.$id.toml" <<TOML
[[versions]]
version = "2026.12.7"
sha256 = "$sha"
TOML
  printf '%s' "$dir"
}

run() { bash "$gate" "$1" 2>&1; }

# --- 1. 索引里没有本插件 -----------------------------------------------------
d="$tmp/empty"
mkdir -p "$d/market" "$d/docs/registry"
printf '{"plugins": []}\n' > "$d/market/index.json"
printf '[[versions]]\nversion = "1"\nsha256 = "%s"\n' "$file_sha" > "$d/docs/registry/plugins.$id.toml"
out="$(run "$d")"
code=$?
if [ "$code" -eq 0 ] && printf '%s' "$out" | grep -q 'ok:'; then
  pass "索引里没有本插件 → 0"
else
  fail "空索引应当 0，实际 $code：$out"
fi

# --- 2. digest 是内容摘要 ----------------------------------------------------
out="$(run "$(mk_repo "$content")")"
code=$?
if [ "$code" -eq 0 ] && printf '%s' "$out" | grep -q 'ok: 1 条'; then
  pass "内容摘要 → 0"
else
  fail "内容摘要应当 0，实际 $code：$out"
fi

# --- 3. digest 等于文件 sha256 ----------------------------------------------
out="$(run "$(mk_repo "$file_sha")")"
code=$?
if [ "$code" -eq 1 ] &&
  printf '%s' "$out" | grep -q '2026.12.7' &&
  printf '%s' "$out" | grep -q 'sha256' &&
  printf '%s' "$out" | grep -q 'build-index.sh'; then
  pass "digest == 文件 sha256 → 1 并指向 build-index.sh"
else
  fail "digest 抄成 sha256 应当 1，实际 $code：$out"
fi

# --- 4. 形态不对 -------------------------------------------------------------
out="$(run "$(mk_repo "not-a-digest")")"
code=$?
if [ "$code" -eq 1 ] && printf '%s' "$out" | grep -q '64 位小写十六进制'; then
  pass "非十六进制 → 1"
else
  fail "形态不对应当 1，实际 $code：$out"
fi

# --- 5. 大写 -----------------------------------------------------------------
out="$(run "$(mk_repo "111111111111111111111111111111111111111111111111111111111111111A")")"
code=$?
if [ "$code" -eq 1 ]; then
  pass "大写十六进制 → 1"
else
  fail "大写应当 1，实际 $code：$out"
fi

# --- 6. 多版本里只有一条错 ---------------------------------------------------
d="$tmp/multi"
mkdir -p "$d/market" "$d/docs/registry"
cat > "$d/market/index.json" <<JSON
{"plugins": [
  {"id": "$id", "version": "2026.12.6", "digest": "$content", "download": "https://example.invalid/a"},
  {"id": "$id", "version": "2026.12.7", "digest": "$file_sha", "download": "https://example.invalid/b"}
]}
JSON
cat > "$d/docs/registry/plugins.$id.toml" <<TOML
[[versions]]
version = "2026.12.6"
sha256 = "3333333333333333333333333333333333333333333333333333333333333333"

[[versions]]
version = "2026.12.7"
sha256 = "$file_sha"
TOML
out="$(run "$d")"
code=$?
if [ "$code" -eq 1 ] && printf '%s' "$out" | grep -q '2026.12.7' && ! printf '%s' "$out" | grep -q 'FAIL 2026.12.6'; then
  pass "多版本里只报出错的那条"
else
  fail "应当只报 2026.12.7，实际 $code：$out"
fi

# --- 7. 索引缺失 -------------------------------------------------------------
d="$tmp/noindex"
mkdir -p "$d/docs/registry"
printf '[[versions]]\nversion = "1"\nsha256 = "%s"\n' "$file_sha" > "$d/docs/registry/plugins.$id.toml"
out="$(run "$d")"
code=$?
if [ "$code" -eq 2 ] && printf '%s' "$out" | grep -q '索引不存在'; then
  pass "索引缺失 → 2"
else
  fail "索引缺失应当 2，实际 $code：$out"
fi

# --- 8. 登记表缺失 -----------------------------------------------------------
d="$tmp/noreg"
mkdir -p "$d/market"
printf '{"plugins": []}\n' > "$d/market/index.json"
out="$(run "$d")"
code=$?
if [ "$code" -eq 2 ] && printf '%s' "$out" | grep -q '登记表不存在'; then
  pass "登记表缺失 → 2"
else
  fail "登记表缺失应当 2，实际 $code：$out"
fi

# --- 9. 索引 JSON 坏了 -------------------------------------------------------
d="$tmp/broken"
mkdir -p "$d/market" "$d/docs/registry"
printf '{ this is not json\n' > "$d/market/index.json"
printf '[[versions]]\nversion = "1"\nsha256 = "%s"\n' "$file_sha" > "$d/docs/registry/plugins.$id.toml"
out="$(run "$d")"
code=$?
if [ "$code" -eq 2 ] && printf '%s' "$out" | grep -q '索引读不了'; then
  pass "索引 JSON 坏了 → 2"
else
  fail "坏 JSON 应当 2，实际 $code：$out"
fi

if [ "$fails" -ne 0 ]; then
  printf '\n%d 条断言失败\n' "$fails" >&2
  exit 1
fi
printf '\n全部通过\n'
