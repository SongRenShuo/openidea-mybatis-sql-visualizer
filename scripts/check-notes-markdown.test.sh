#!/usr/bin/env bash
# Self-test for scripts/check-notes-markdown.sh.
#
# Usage: bash scripts/check-notes-markdown.test.sh
#
# 用临时目录里的假清单与假文案跑，不碰仓库里的任何文件。
# 七条断言对应该闸的全部判定分支：干净 / 内联 notes 里的裸标签 / description.md 里的裸标签 /
# 围栏代码块里的标签（不算）/ 行内代码跨度里的标签（不算）/ 单个裸 `<`（不算）/ 清单缺失 /
# change-notes-file 指向的文件缺失。
#
# Exit: 0 全部通过，1 有断言失败。
set -uo pipefail

root="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
gate="$root/scripts/check-notes-markdown.sh"

if [[ ! -f "$gate" ]]; then
    echo "fail: gate script missing: $gate" >&2
    exit 1
fi

work="$(mktemp -d "${TMPDIR:-/tmp}/mpsv-notes-md.XXXXXX")"
trap 'rm -rf "$work"' EXIT

pass=0
fail=0

# fixture <name> — 建一个空目录当仓库根，打印它的路径
fixture() {
    local dir="$work/$1"
    mkdir -p "$dir"
    printf '%s' "$dir"
}

# expect <name> <exit> <substring-or-empty> <dir>
expect() {
    local name="$1" want_code="$2" want_text="$3" dir="$4"
    local out code
    out="$(bash "$gate" "$dir" 2>&1)"
    code=$?
    if [[ "$code" -ne "$want_code" ]]; then
        echo "FAIL  $name：退出码 $code，期望 $want_code" >&2
        echo "$out" | sed 's/^/      /' >&2
        fail=$((fail + 1))
        return
    fi
    if [[ -n "$want_text" ]] && [[ "$out" != *"$want_text"* ]]; then
        echo "FAIL  $name：输出里没有「$want_text」" >&2
        echo "$out" | sed 's/^/      /' >&2
        fail=$((fail + 1))
        return
    fi
    printf 'PASS  %s\n' "$name"
    pass=$((pass + 1))
}

# ---------------------------------------------------------------- 1. 干净
dir="$(fixture clean)"
cat > "$dir/plugin.toml" <<'EOF'
[plugin]
id = "songrenshuo.demo"
description-file = "description.md"

change-notes = """
2026.12.8 — 索引 digest 改按清单声明文件集的内容摘要，从自建索引安装恢复。
2026.12.7 — 重命名现在会同步 &lt;resultMap&gt; 里的 &lt;select id&gt; 引用。
"""
EOF
cat > "$dir/description.md" <<'EOF'
- iBatis `<sqlMap>` 与 MyBatis-Plus Wrapper 链直接还原成 SQL
EOF
expect "clean" 0 "ok (" "$dir"

# ---------------------------------------------------------------- 2. 内联 notes 裸标签
dir="$(fixture notes-tag)"
cat > "$dir/plugin.toml" <<'EOF'
change-notes = """
2026.12.7 — 重命名会同步 <select id>，引用留在旧名而命令报成功。
"""
EOF
expect "notes-tag" 1 "裸 HTML 标签" "$dir"

# ---------------------------------------------------------------- 3. description.md 裸标签
dir="$(fixture desc-tag)"
cat > "$dir/plugin.toml" <<'EOF'
description-file = "description.md"
change-notes = """
2026.12.8 — 文案。
"""
EOF
cat > "$dir/description.md" <<'EOF'
- Mapper XML, iBatis <sqlMap> 直接还原
EOF
expect "desc-tag" 1 "<sqlMap>" "$dir"

# ---------------------------------------------------------------- 4. 围栏代码块里的标签不算
dir="$(fixture fenced)"
cat > "$dir/plugin.toml" <<'EOF'
change-notes = """
2026.12.8 — 示例：
```xml
<select id="findById">select 1</select>
```
"""
EOF
expect "fenced" 0 "ok (" "$dir"

# ---------------------------------------------------------------- 5. 行内代码跨度里的标签不算
dir="$(fixture inline)"
cat > "$dir/plugin.toml" <<'EOF'
change-notes = """
2026.12.8 — 现在同步 `<select id>` 与 `<resultMap>` 里的引用。
"""
EOF
expect "inline" 0 "ok (" "$dir"

# ---------------------------------------------------------------- 6. 单个裸 `<` 不算
dir="$(fixture bare-lt)"
cat > "$dir/plugin.toml" <<'EOF'
change-notes = """
2026.12.6 — 命令对以 < 开头的文本一律拒。
"""
EOF
expect "bare-lt" 0 "ok (" "$dir"

# ---------------------------------------------------------------- 7. 清单缺失
dir="$(fixture no-manifest)"
expect "no-manifest" 2 "清单不存在" "$dir"

# ---------------------------------------------------------------- 8. 声明的文案文件缺失
dir="$(fixture missing-file)"
cat > "$dir/plugin.toml" <<'EOF'
change-notes-file = "notes.md"
EOF
expect "missing-file" 2 "不存在" "$dir"

echo
if [[ "$fail" -ne 0 ]]; then
    echo "FAIL  $fail/$((pass + fail)) 条断言未过" >&2
    exit 1
fi
echo "PASS  $pass/$pass 条断言全过"
