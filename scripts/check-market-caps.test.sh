#!/usr/bin/env bash
# Self-test for scripts/check-market-caps.sh.
#
# Usage: bash scripts/check-market-caps.test.sh
#
# 用临时目录里的假清单与假索引跑，不碰仓库里的任何文件。
# 七条断言对应该闸的全部判定分支：一致 / 少一条派生的 / 多一条 / 只靠 documentIndexers
# 派生 project.read / 索引里只有旧版本 / 清单缺失 / 索引缺失。
#
# Exit: 0 全部通过，1 有断言失败。
set -uo pipefail

root="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
gate="$root/scripts/check-market-caps.sh"

if [[ ! -f "$gate" ]]; then
    echo "fail: gate script missing: $gate" >&2
    exit 1
fi

work="$(mktemp -d "${TMPDIR:-/tmp}/mpsv-market-caps.XXXXXX")"
trap 'rm -rf "$work"' EXIT

pass=0
fail=0

# write_fixture <dir> <manifest-body> <index-body>
write_fixture() {
    local dir="$1" manifest="$2" index="$3"
    mkdir -p "$dir/market"
    printf '%s\n' "$manifest" > "$dir/plugin.toml"
    printf '%s\n' "$index" > "$dir/market/index.json"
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
    if [[ -n "$want_text" && "$out" != *"$want_text"* ]]; then
        echo "FAIL  $name：输出里没有「$want_text」" >&2
        echo "$out" | sed 's/^/      /' >&2
        fail=$((fail + 1))
        return
    fi
    echo "ok    $name"
    pass=$((pass + 1))
}

MANIFEST_PLAIN='id = "acme.hello"
name = "Hello"
version = "1.2.3"

[capabilities]
required = ["project.read", "events"]
optional = ["clipboard"]

[[contributes.editors]]
id = "hello"
languages = ["txt"]'

MANIFEST_JAVA_AGENT='id = "acme.hello"
name = "Hello"
version = "1.2.3"

[capabilities]
required = ["project.read", "events"]
optional = ["clipboard"]

[[contributes.javaAgents]]
id = "hello-agent"
args = "port=17890"'

MANIFEST_DOC_INDEXERS='id = "acme.hello"
name = "Hello"
version = "1.2.3"

[capabilities]
required = ["events"]
optional = ["clipboard"]

[[contributes.documentIndexers]]
id = "hello-index"
file-patterns = ["*.txt"]'

MANIFEST_NO_VERSION='id = "acme.hello"
name = "Hello"'

index_entry() {
    # index_entry <version> <capabilities-json-array>
    printf '{"format": 1, "plugins": [{"id": "acme.hello", "name": "Hello", "version": "%s", "capabilities": %s}]}' "$1" "$2"
}

# a) 一致
dir="$work/a"; write_fixture "$dir" "$MANIFEST_PLAIN" "$(index_entry 1.2.3 '["project.read","events","clipboard"]')"
expect "a 一致时通过" 0 "ok" "$dir"

# b) 少了 javaAgents 派生的 java.agent
dir="$work/b"; write_fixture "$dir" "$MANIFEST_JAVA_AGENT" "$(index_entry 1.2.3 '["project.read","events","clipboard"]')"
out="$(bash "$gate" "$dir" 2>&1)"
code=$?
if [[ "$code" -eq 1 && "$out" == *"java.agent"* && "$out" == *"#8720"* && "$out" == *"javaAgents"* ]]; then
    echo "ok    b 少一条派生能力时红，并点名来源与 #8720"
    pass=$((pass + 1))
else
    echo "FAIL  b 少了 java.agent 应当红并点名来源（退出码 $code）" >&2
    echo "$out" | sed 's/^/      /' >&2
    fail=$((fail + 1))
fi

# c) 多了一条清单没有的
dir="$work/c"; write_fixture "$dir" "$MANIFEST_PLAIN" "$(index_entry 1.2.3 '["project.read","events","clipboard","fs.write"]')"
expect "c 多一条时红" 1 "fs.write" "$dir"

# d) documentIndexers 派生的 project.read 也算数（清单里没在 required/optional 写它）
dir="$work/d"; write_fixture "$dir" "$MANIFEST_DOC_INDEXERS" "$(index_entry 1.2.3 '["project.read","events","clipboard"]')"
expect "d documentIndexers 派生 project.read 时通过" 0 "ok" "$dir"

# e) 索引里只有旧版本条目 → 通过（发版前）
dir="$work/e"; write_fixture "$dir" "$MANIFEST_PLAIN" "$(index_entry 1.2.2 '["project.read","events","clipboard"]')"
expect "e 只有旧版本条目时通过" 0 "还没有索引条目" "$dir"

# f) 清单缺失
dir="$work/f"; mkdir -p "$dir/market"; printf '%s\n' "$(index_entry 1.2.3 '[]')" > "$dir/market/index.json"
expect "f 清单缺失时判不了" 2 "清单不存在" "$dir"

# g) 索引缺失
dir="$work/g"; mkdir -p "$dir"; printf '%s\n' "$MANIFEST_NO_VERSION" > "$dir/plugin.toml"
expect "g 索引缺失时判不了" 2 "索引不存在" "$dir"

echo
if [[ "$fail" -eq 0 ]]; then
    echo "check-market-caps.test: ok（$pass 条断言）"
    exit 0
fi
echo "check-market-caps.test: $fail 条失败 / $pass 条通过" >&2
exit 1
