#!/usr/bin/env bash
# scripts/package-digest 的自测：声明集是不是按清单推出来的。
#
# 用法：bash scripts/package-digest/test.sh
#
# 钉住的行为（都不依赖真实发行包的具体哈希，换成任意包都该成立）：
#   1. 包里多出清单没声明的文件（README.md / LICENSE / notes.txt） → 摘要不变
#   2. 声明的文件内容变了（dist/plugin.wasm）                      → 摘要变
#   3. description-file 的多语言兄弟（description.zh-CN.md）        → 参与，摘要变
#   4. locales/<tag>.json 语言包                                   → 参与，摘要变
#   5. 目录里没有 plugin.toml                                      → 退出码 2
#
# 退出：全部通过为 0，任一断言失败为 1。
set -uo pipefail

root="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
man="$root/scripts/package-digest/Cargo.toml"
[[ -f "$man" ]] || { echo "fail: missing $man" >&2; exit 1; }

cargo build --release --offline --manifest-path "$man" > /dev/null 2>&1 || {
  echo "fail: cargo build 失败（试过 --offline）" >&2
  exit 1
}
bin="$root/scripts/package-digest/target/release/package-digest"

tmp="$(mktemp -d 2> /dev/null || mktemp -d -t mpsvpkgdigest)"
trap 'rm -rf "$tmp"' EXIT

fails=0
pass() { printf 'ok   %s\n' "$*"; }
fail() {
  printf 'FAIL %s\n' "$*" >&2
  fails=$((fails + 1))
}

digest_of() { "$bin" "$1" 2> /dev/null; }

# 造一个最小包：清单 + 一个 wasm + 一个 description 文件。
mk() {
  local dir="$tmp/$1"
  mkdir -p "$dir/dist"
  cat > "$dir/plugin.toml" <<'TOML'
id = "acme.demo"
version = "1.0.0"
description-file = "description.md"
wasm = "dist/plugin.wasm"
TOML
  printf 'wasm-bytes' > "$dir/dist/plugin.wasm"
  printf 'long description' > "$dir/description.md"
  printf '%s' "$dir"
}

base="$(mk base)"
base_digest="$(digest_of "$base")"
[[ -n "$base_digest" ]] || fail "基线包算不出摘要"

# --- 1. 未声明的文件不影响 ---------------------------------------------------
d="$tmp/extra"
cp -r "$base" "$d"
printf 'readme' > "$d/README.md"
printf 'license' > "$d/LICENSE"
printf 'notes' > "$d/notes.txt"
out="$(digest_of "$d")"
if [ "$out" = "$base_digest" ]; then
  pass "README/LICENSE/notes 未声明 → 摘要不变"
else
  fail "未声明文件不该改变摘要：$base_digest vs $out"
fi

# --- 2. 声明的文件参与 -------------------------------------------------------
d="$tmp/changed"
cp -r "$base" "$d"
printf 'wasm-bytes-2' > "$d/dist/plugin.wasm"
out="$(digest_of "$d")"
if [ "$out" != "$base_digest" ]; then
  pass "声明的 wasm 变了 → 摘要变"
else
  fail "声明的文件改了，摘要不该相同"
fi

# --- 3. description 的多语言兄弟 --------------------------------------------
d="$tmp/zh"
cp -r "$base" "$d"
printf '中文描述' > "$d/description.zh-CN.md"
out="$(digest_of "$d")"
if [ "$out" != "$base_digest" ]; then
  pass "description.zh-CN.md → 参与"
else
  fail "description 的多语言兄弟应当参与"
fi

# --- 4. locales/ 语言包 ------------------------------------------------------
d="$tmp/locales"
cp -r "$base" "$d"
mkdir -p "$d/locales"
printf '{"hello":"你好"}' > "$d/locales/zh-CN.json"
out="$(digest_of "$d")"
if [ "$out" != "$base_digest" ]; then
  pass "locales/zh-CN.json → 参与"
else
  fail "locales 语言包应当参与"
fi

# --- 5. 没有 plugin.toml ----------------------------------------------------
d="$tmp/nomanifest"
mkdir -p "$d"
printf 'x' > "$d/whatever.txt"
"$bin" "$d" > /dev/null 2>&1
code=$?
if [ "$code" -eq 2 ]; then
  pass "没有 plugin.toml → 2"
else
  fail "没有清单应当 2，实际 $code"
fi

if [ "$fails" -ne 0 ]; then
  printf '\n%d 条断言失败\n' "$fails" >&2
  exit 1
fi
printf '\n全部通过\n'
