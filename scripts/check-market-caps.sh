#!/usr/bin/env bash
# 门禁：market/index.json 那条的 `capabilities` 必须等于清单实际要求的能力集。
#
# 为什么需要这道闸
# ----------------
# `openidea-plugin index` 生成条目时只拼了 `Capabilities::all()`（required + optional），
# 没问 `Manifest::derived_capabilities()`（`crates/ide-extension/src/manifest.rs:547`，
# CLI 侧是 `crates/ide-host/src/bin/openidea-plugin/main.rs:659`）。所以由贡献点派生的能力
# ——`[[contributes.javaAgents]]` → `java.agent`、`[[contributes.documentIndexers]]` → `project.read`
# ——永远进不了索引条目。`openidea-plugin check` 只校验包本身，不管条目，于是
# 「check 绿、索引少一条」静默分叉：2026.12.7 的条目就少了 `java.agent`，
# 详情页与安装前的授权说明因此少显示一项，恰好是增强捕获要的那一项。
# 上游：l0ng-ai/openidea#8720。
#
# 判定（只看与 plugin.toml **同版本**的那一条）：
#   1. 索引里没有当前版本的条目 → 通过（发版前正常状态）；
#   2. 有 → 条目的 capabilities 必须与 required ∪ optional ∪ 派生 逐项相等，
#      少了或多了都红，报错写明是谁派生来的。
#
# Usage: scripts/check-market-caps.sh [仓库根]
#
# 退出码：0 通过 / 1 不一致 / 2 判不了（文件缺失、解析失败）

set -uo pipefail

root="${1:-$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)}"
index="$root/market/index.json"
manifest="$root/plugin.toml"

[[ -f "$manifest" ]] || { printf 'check-market-caps: error: 清单不存在：%s\n' "$manifest" >&2; exit 2; }
[[ -f "$index" ]] || { printf 'check-market-caps: error: 索引不存在：%s\n' "$index" >&2; exit 2; }

PY=""
for cand in "${PYTHON:-python3}" python3 python py; do
    if command -v "$cand" > /dev/null 2>&1 && "$cand" -I -c 'import json' > /dev/null 2>&1; then
        PY="$cand"
        break
    fi
done
[ -n "$PY" ] || { printf 'check-market-caps: error: 找不到能跑的 python\n' >&2; exit 2; }

"$PY" -I - "$index" "$manifest" <<'PY'
import io, json, re, sys

for stream in (sys.stdout, sys.stderr):
    try:
        stream.reconfigure(encoding="utf-8")
    except Exception:
        pass

index_path, manifest_path = sys.argv[1], sys.argv[2]


def fail(msg):
    print("check-market-caps: " + msg, file=sys.stderr)
    raise SystemExit(1)


def cannot(msg):
    print("check-market-caps: error: " + msg, file=sys.stderr)
    raise SystemExit(2)


manifest = io.open(manifest_path, encoding="utf-8").read()

m = re.search(r'^\s*version\s*=\s*"([^"]+)"', manifest, re.M)
if not m:
    cannot("plugin.toml 里找不到 version")
version = m.group(1)

m = re.search(r'^\s*id\s*=\s*"([^"]+)"', manifest, re.M)
if not m:
    cannot("plugin.toml 里找不到 id")
plugin_id = m.group(1)


def array_of(key):
    """`[capabilities]` 段里的 `key = [ ... ]`，允许跨行、允许注释。"""
    m = re.search(r'^\[capabilities\]\s*$', manifest, re.M)
    if not m:
        return []
    rest = manifest[m.end():]
    nxt = re.search(r'^\[', rest, re.M)
    section = rest[: nxt.start()] if nxt else rest
    m = re.search(r'^\s*' + key + r'\s*=\s*\[(.*?)\]', section, re.M | re.S)
    if not m:
        return []
    body = re.sub(r'#[^\n]*', '', m.group(1))
    return re.findall(r'"([^"]+)"', body)


declared = array_of("required") + array_of("optional")

# 派生能力：manifest.rs:547-553 只认这两个贡献点。
derived = []
for point, cap in (("javaAgents", "java.agent"), ("documentIndexers", "project.read")):
    if re.search(r'^\s*\[\[contributes\.' + point + r'\]\]', manifest, re.M):
        derived.append((cap, "[[contributes.%s]]" % point))

expected = {}
for cap in declared:
    expected[cap] = "required/optional"
for cap, source in derived:
    expected.setdefault(cap, source)

try:
    index = json.load(io.open(index_path, encoding="utf-8"))
except Exception as e:
    cannot("索引不是合法 JSON：%s" % e)

entries = []


def walk(node):
    if isinstance(node, dict):
        if node.get("id") == plugin_id and node.get("version") == version:
            entries.append(node)
        for v in node.values():
            walk(v)
    elif isinstance(node, list):
        for v in node:
            walk(v)


walk(index)

if not entries:
    print("ok\t%s %s 还没有索引条目（发版前）" % (plugin_id, version))
    raise SystemExit(0)
if len(entries) > 1:
    cannot("索引里有 %d 条 %s %s 的条目，不知道比哪一条" % (len(entries), plugin_id, version))

actual_list = entries[0].get("capabilities") or []
actual = set(actual_list)
want = set(expected)

missing = sorted(want - actual)
extra = sorted(actual - want)

if not missing and not extra:
    print("ok\t%s %s · %d 项能力与清单一致" % (plugin_id, version, len(want)))
    raise SystemExit(0)

lines = []
for cap in missing:
    source = expected[cap]
    if source == "required/optional":
        lines.append("  少 %s（清单 required/optional 里声明了）" % cap)
    else:
        lines.append(
            "  少 %s（由 %s 派生，`openidea-plugin index` 不会写进去——l0ng-ai/openidea#8720）"
            % (cap, source)
        )
for cap in extra:
    lines.append("  多 %s（清单里没有：required/optional 与派生都没有它）" % cap)

fail(
    "market/index.json 的 %s %s 条目与清单不一致：\n%s\n"
    "  清单这一版：%s\n  索引这一条：%s"
    % (
        plugin_id,
        version,
        "\n".join(lines),
        " ".join(sorted(want)),
        " ".join(sorted(actual)),
    )
)
PY
