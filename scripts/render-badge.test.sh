#!/usr/bin/env bash
# scripts/render-badge.py 的自测。
#
# 用法：bash scripts/render-badge.test.sh
#
# README 首屏只有这一个图。它坏掉不会有人报错，只会显示成虚线占位框（IDE 预览）、
# 或者一个说「passing」的红徽章（底色与文案对不上）。所以这里钉住三件事：
#   正向——每个结论都映射到预期的文案与底色，输出能当 XML 解析；
#   反向——未知结论不许冒充成功；参数不全、输出目录不存在必须非零退出；
#   确定性——同一结论重复跑逐字节相同，否则 CI 会每次都在改徽章。
#
# 退出：全部通过为 0，任一断言失败为 1，找不到带 expat 的 python 为 2。
set -uo pipefail

root="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
script="$root/scripts/render-badge.py"

# 本机有的 python3 是裁剪构建（无 pyexpat）：它能 import 模块，一解析就炸，所以
# 探针必须真的解析一段 XML，不能只 import。两者都不行才认输。
# shellcheck disable=SC2016  # 探针里的引号是给 python 的，不是给本脚本的
probe='import xml.etree.ElementTree as ET; ET.fromstring("<a/>")'
py="${PYTHON:-python3}"
if ! "$py" -c "$probe" >/dev/null 2>&1; then
  if python -c "$probe" >/dev/null 2>&1; then
    py=python
  else
    echo "fail: no python interpreter can parse XML (expat missing)" >&2
    exit 2
  fi
fi

tmp="$(mktemp -d)"
trap 'rm -rf "$tmp"' EXIT

fails=0
ok() { printf 'ok   %s\n' "$*"; }
bad() { printf 'fail %s\n' "$*" >&2; fails=$((fails + 1)); }

# expect <conclusion> <needle>...
expect() {
  local conclusion="$1"
  shift
  local out="$tmp/$conclusion.svg"
  if ! "$py" "$script" "$conclusion" "$out"; then
    bad "render $conclusion: 非零退出"
    return
  fi
  if ! "$py" -c 'import sys, xml.etree.ElementTree as ET; ET.parse(sys.argv[1])' "$out" 2>/dev/null; then
    bad "render $conclusion: 输出不是合法 XML"
  fi
  if grep -F -q -- '<script' "$out"; then
    bad "render $conclusion: 输出里有 <script>"
  fi
  local needle
  for needle in "$@"; do
    if grep -F -q -- "$needle" "$out"; then
      ok "$conclusion 含 $needle"
    else
      bad "$conclusion 缺 $needle"
    fi
  done
}

# ---- 正向：结论 → 文案 + 底色 ----
expect success 'gate: passing' 'fill="#4b0"' 'width="86"'
expect SUCCESS 'gate: passing' 'fill="#4b0"'
expect failure 'gate: failing' 'fill="#e05d44"'
expect timed_out 'gate: failing' 'fill="#e05d44"'
expect cancelled 'gate: cancelled' 'fill="#9f9f9f"'
# ---- 反向：不认识的一律 unknown，不许画成绿 ----
expect neutral 'gate: unknown' 'fill="#9f9f9f"'
expect whatever-is-new 'gate: unknown' 'fill="#9f9f9f"'
if grep -F -q -- '#4b0' "$tmp/whatever-is-new.svg"; then
  bad "未知结论用了成功底色"
fi

# ---- 确定性：重复跑必须逐字节相同 ----
"$py" "$script" success "$tmp/again.svg" >/dev/null 2>&1
if cmp -s "$tmp/success.svg" "$tmp/again.svg"; then
  ok "同一结论两次输出逐字节相同"
else
  bad "同一结论两次输出不同"
fi

# ---- 参数与路径 ----
if "$py" "$script" >/dev/null 2>&1; then
  bad "缺参数时退出码为 0"
else
  ok "缺参数时非零退出"
fi
if "$py" "$script" success "$tmp/no-such-dir/gate.svg" >/dev/null 2>&1; then
  bad "输出目录不存在时退出码为 0"
else
  ok "输出目录不存在时非零退出"
fi

if [[ "$fails" -ne 0 ]]; then
  printf '\n%d 处断言失败\n' "$fails" >&2
  exit 1
fi
echo "全部通过"