#!/usr/bin/env bash
# 门禁：发行文案里不得出现裸 HTML 标签（`<select id>` 这种）。
#
# 为什么需要
# ----------
# 宿主把 `change-notes` 与 `description*.md` 交给 `PluginMarkdown` 渲染
# （`src/features/plugins/PluginsPage.tsx:459`、`:994`、`:1341`），它是 marked → DOMPurify，
# 配置 `USE_PROFILES: { html: true }`，禁标签只有
# `style form img picture source video audio track iframe object embed link base meta`
# （`src/features/plugins/pluginMarkdownParser.ts:19-34`）——**`select` / `option` / `input` /
# `details` 都不在禁列**。
#
# 作者写「重命名 mapper 方法现在会同步 <select id>」这种句子，页面上就真的多出一个空
# `<select>`：非 `option` 的文本在 `<select>` 里不渲染，后面一整段正文被吞掉，剩下的排版
# 也散架——2026.12.8 的「新功能」页就是这么坏的（用户截图：一个点不动的空下拉框 + 挤成一坨）。
#
# 正确写法两种：转义 `&lt;select id&gt;`，或放进反引号 `` `<select id>` ``（代码跨度不进 HTML）。
#
# 判定
# ----
# 依次收集这些文案：`change-notes` 内联块、`change-notes-file`、`description-file`、
# 根目录的 `description*.md`。每份去掉围栏代码块（```/~~~）与行内代码跨度（`…`）之后，
# 仍匹配 `<[A-Za-z][^>]*>` 的一律算裸标签，逐行报出来并退出 1。
# 单个裸 `<`（「以 < 开头的文本」）不算——它成不了元素。
#
# Usage: scripts/check-notes-markdown.sh [仓库根]
# Exit: 0 干净 / 1 有裸标签 / 2 判不了（清单缺失、解析失败）
set -uo pipefail

root="${1:-$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)}"
manifest="$root/plugin.toml"

[[ -f "$manifest" ]] || { printf 'check-notes-markdown: error: 清单不存在：%s\n' "$manifest" >&2; exit 2; }

PY=""
for cand in "${PYTHON:-python3}" python3 python py; do
    if command -v "$cand" > /dev/null 2>&1 && "$cand" -I -c 'import re' > /dev/null 2>&1; then
        PY="$cand"
        break
    fi
done
[ -n "$PY" ] || { printf 'check-notes-markdown: error: 找不到能跑的 python\n' >&2; exit 2; }

"$PY" -I -X utf8 - "$root" <<'PY'
import io
import os
import re
import sys

root = sys.argv[1]
manifest_path = os.path.join(root, "plugin.toml")

with io.open(manifest_path, encoding="utf-8") as fh:
    manifest = fh.read()


def toml_string(key):
    """Read a single-line TOML string value (足够用于 file 指针这类字段)."""
    m = re.search(r'(?m)^\s*%s\s*=\s*"((?:[^"\\]|\\.)*)"' % re.escape(key), manifest)
    if not m:
        return None
    return m.group(1).replace('\\\\', '\\')


def toml_block(key):
    """Read a triple-quoted block value."""
    m = re.search(r'(?ms)^\s*%s\s*=\s*"""\n?(.*?)"""' % re.escape(key), manifest)
    return m.group(1) if m else None


sources = []

notes = toml_block("change-notes")
if notes and notes.strip():
    sources.append(("plugin.toml:change-notes", notes))

for key in ("change-notes-file", "description-file"):
    rel = toml_string(key)
    if not rel:
        continue
    path = os.path.join(root, rel)
    if not os.path.isfile(path):
        sys.stderr.write("check-notes-markdown: error: %s 指向的文件不存在：%s\n" % (key, rel))
        sys.exit(2)
    with io.open(path, encoding="utf-8") as fh:
        sources.append((rel, fh.read()))

for name in sorted(os.listdir(root)):
    if re.fullmatch(r"description[^/]*\.md", name):
        path = os.path.join(root, name)
        if os.path.isfile(path) and all(name != label for label, _ in sources):
            with io.open(path, encoding="utf-8") as fh:
                sources.append((name, fh.read()))

fence = re.compile(r"(?ms)^[ \t]*(```|~~~).*?^[ \t]*\1")
inline = re.compile(r"`[^`\n]*`")
tag = re.compile(r"<[A-Za-z][^>]*>")

problems = []
for label, text in sources:
    stripped = fence.sub("", text)
    stripped = inline.sub("", stripped)
    for lineno, line in enumerate(stripped.splitlines(), start=1):
        for hit in tag.findall(line):
            problems.append((label, lineno, hit, line.strip()))

if not problems:
    print("ok (%d 份文案：%s)" % (len(sources), "、".join(label for label, _ in sources)))
    sys.exit(0)

sys.stderr.write(
    "check-notes-markdown: %d 处裸 HTML 标签——宿主会把它当元素渲染，吞掉后面的正文\n"
    % len(problems)
)
seen = set()
for label, lineno, hit, line in problems:
    key = (label, lineno)
    if key in seen:
        continue
    seen.add(key)
    sys.stderr.write("  %s:%d  %s\n      %s\n" % (label, lineno, hit, line[:120]))
sys.stderr.write(
    "  改法：转义成 &lt;…&gt;，或放进反引号里（`<select id>`）。见 docs/开发计划/20261208-0940-T-新功能页渲染修复-开发计划.md\n"
)
sys.exit(1)
PY
