#!/usr/bin/env python3
# -*- coding: utf-8 -*-
"""G6（计划 §4.6.2 守卫差集）：文档里写死的读数与实现对不上时变红。

三处、只读、可自测：

1. `docs/能力档.md` §3 的「能力缺口矩阵」——每个 `src/…/` 目录旁边写的
   「N 文件 / N 行 / N 个 .rs / N 个 JSON」都拿仓库今天的真实读数对一遍；
2. `README.md` 的「设置页 … 项」（D-01）——对 `src/settings.rs` 的 `DEFINITIONS`
   条数与 `settings/*.json` 的 `key` 数；
3. `README.md` 的 API 线（D-02）——对 `plugin.toml` 的 `engines.openidea`。

## 用法

```text
python -I scripts/check-doc-tables.py [--root <repo>]
python -I scripts/check-doc-tables.py --self-test
```

## 退出码（稳定，自测按它断言）

* `0` 全部对得上
* `1` 至少一处对不上（每一处都打印「文档说 X / 实际 Y」，改文档即可）
* `2` 环境错误：文件读不到、`engines.openidea` 解析不出来、`--root` 不是仓库

## 为什么数行数用 `wc -l` 的口径

行数按 `\\n` 计（与 `wc -l` 一致），不是 Python 的 `splitlines()`：文档里的数字
是有人用 `wc -l` 量出来的，两种口径在有无尾换行的文件上差 1。
"""

from __future__ import annotations

import argparse
import json
import os
import re
import sys
import tempfile

# 文档侧认的四种读数：`N 文件` / `N 个文件` / `N 个 .rs` / `N 个 JSON` / `N 行`。
_FILE_CLAIM = re.compile(r"(\d[\d,]*)\s*(?:个\s*)?文件")
_RS_CLAIM = re.compile(r"(\d[\d,]*)\s*个\s*`?\.rs`?")
_JSON_CLAIM = re.compile(r"(\d[\d,]*)\s*个\s*JSON", re.I)
_LINE_CLAIM = re.compile(r"(\d[\d,]*)\s*行")
# 一个目录引用：反引号里的 `src/…`（末尾斜杠可有可无）。
_DIR_REF = re.compile(r"`(src/[A-Za-z0-9_./]+?)/?`")
# README 的设置页条数（D-01）：`| 设置页 | … 8 页（…）、144 项 …`，整行内取
# 「设置页」之后第一个 `N 项`。
_SETTINGS_CLAIM = re.compile(r"设置页[^\n]*?(\d[\d,]*)\s*项")
# README 的 API 线（D-02）。
_API_CLAIM = re.compile(r"engines\.openidea\s*=\s*\\?\"\^?([0-9]+\.[0-9]+)")


def number(text: str) -> int:
    return int(text.replace(",", ""))


def read(path: str) -> str:
    with open(path, "r", encoding="utf-8") as handle:
        return handle.read()


def walk(dir_path: str, suffix: str) -> list[str]:
    out: list[str] = []
    for root, _dirs, files in os.walk(dir_path):
        for name in sorted(files):
            if name.endswith(suffix):
                out.append(os.path.join(root, name))
    out.sort()
    return out


def count_lines(files: list[str]) -> int:
    total = 0
    for name in files:
        with open(name, "rb") as handle:
            total += handle.read().count(b"\n")
    return total


# ---------------------------------------------------------------------------
# 每条检查：(名字, 说明, 实际读数, 文档读数, 是否一致)
# ---------------------------------------------------------------------------

def check_capability_matrix(root: str) -> tuple[list[str], list[str]]:
    """`docs/能力档.md` 里每个 `src/…/` 旁边的文件数 / 行数。"""
    doc = os.path.join(root, "docs", "能力档.md")
    text = read(doc)
    problems: list[str] = []
    seen: list[str] = []
    for line in text.splitlines():
        if "|" not in line:
            continue
        dirs = _DIR_REF.findall(line)
        if not dirs:
            continue
        for rel in dirs:
            path = os.path.join(root, rel)
            if not os.path.isdir(path):
                continue
            rs = walk(path, ".rs")
            js = walk(path, ".json")
            # Only the part of the row that follows this directory reference
            # talks about it: the matrix lists one directory per cell.
            at = line.find("`" + rel)
            cell = line[at:]
            for pattern, actual, label in (
                (_RS_CLAIM, len(rs), "个 .rs"),
                (_JSON_CLAIM, len(js), "个 JSON"),
                (_LINE_CLAIM, count_lines(rs), "行"),
                (_FILE_CLAIM, len(rs), "文件"),
            ):
                match = pattern.search(cell)
                if not match:
                    continue
                claimed = number(match.group(1))
                seen.append(f"{rel}: {claimed} {label}")
                if claimed != actual:
                    problems.append(
                        f"docs/能力档.md: `{rel}` 说 {claimed} {label}，实际 {actual}"
                    )
    if not seen:
        problems.append(
            "docs/能力档.md: 一个「N 文件 / N 行」读数都没读到——矩阵的写法变了，"
            "这条守卫现在是空转"
        )
    return problems, seen


def check_settings_count(root: str) -> tuple[list[str], list[str]]:
    """`README.md` 的设置页条数 ↔ `DEFINITIONS` 与 `settings/*.json`。"""
    problems: list[str] = []
    readme = read(os.path.join(root, "README.md"))
    match = _SETTINGS_CLAIM.search(readme)
    definitions = count_definitions(root)
    schema_keys = count_schema_keys(root)
    if definitions != schema_keys:
        problems.append(
            f"src/settings.rs 的 DEFINITIONS {definitions} 条，settings/*.json 共 "
            f"{schema_keys} 个 key —— 两边对不上，先修实现"
        )
    if not match:
        problems.append("README.md: 读不到「设置页 N 项」（D-01 的那句），守卫空转")
        return problems, []
    claimed = number(match.group(1))
    if claimed != definitions:
        problems.append(
            f"README.md: 设置页说 {claimed} 项，实际 {definitions}（D-01，"
            "见 docs/registration/L-G-trigger-nav-docs.md §A1）"
        )
    return problems, [f"README.md 设置项 {claimed} / 实现 {definitions}"]


def count_definitions(root: str) -> int:
    text = read(os.path.join(root, "src", "settings.rs"))
    start = text.find("pub static DEFINITIONS")
    if start < 0:
        raise SystemExit(2)
    body = text[start:]
    end = body.find("\n];")
    body = body if end < 0 else body[:end]
    return len(re.findall(r'key:\s*"', body))


def count_schema_keys(root: str) -> int:
    total = 0
    for name in walk(os.path.join(root, "settings"), ".json"):
        data = json.loads(read(name))
        total += len(data.get("properties", {})) if isinstance(data, dict) else 0
    return total


def check_api_line(root: str) -> tuple[list[str], list[str]]:
    """`README.md` 的 API 线 ↔ `plugin.toml` 的 `engines.openidea`。"""
    problems: list[str] = []
    manifest = read(os.path.join(root, "plugin.toml"))
    engine = re.search(r'engines\.openidea\s*=\s*"([^"]+)"', manifest)
    if not engine:
        raise SystemExit(2)
    engine = engine.group(1).strip()
    readme = read(os.path.join(root, "README.md"))
    match = _API_CLAIM.search(readme)
    if not match:
        problems.append("README.md: 读不到 API 线（D-02 的那句），守卫空转")
        return problems, []
    claimed = "1." + match.group(1).split(".")[1]
    actual = "1." + engine.lstrip("^~>=").split(".")[1]
    if claimed != actual:
        problems.append(
            f"README.md: API 线写 {claimed}，plugin.toml engines.openidea 是 {engine}"
            "（D-02，见 docs/registration/L-G-trigger-nav-docs.md §A1）"
        )
    if not engine.startswith("^"):
        problems.append(f"plugin.toml: engines.openidea 不是 `^` 线（{engine}）")
    return problems, [f"README.md API {claimed} / 清单 {engine}"]


CHECKS = (check_capability_matrix, check_settings_count, check_api_line)


def run(root: str, quiet: bool = False) -> int:
    for name in ("README.md", "plugin.toml", "docs/能力档.md", "src/settings.rs"):
        if not os.path.isfile(os.path.join(root, name)):
            if not quiet:
                print(f"error: not a repository root: {root} (no {name})", file=sys.stderr)
            return 2
    problems: list[str] = []
    notes: list[str] = []
    for check in CHECKS:
        try:
            found, said = check(root)
        except SystemExit as error:
            # The checks raise SystemExit(2) for "cannot read what I need".
            if not quiet:
                print(f"error: {check.__name__}: {error}", file=sys.stderr)
            return 2
        except Exception as error:  # noqa: BLE001 - 环境错误一律 2
            if not quiet:
                print(f"error: {check.__name__}: {error}", file=sys.stderr)
            return 2
        problems.extend(found)
        notes.extend(said)
    if not quiet:
        for note in notes:
            print(f"read: {note}")
    if not quiet:
        for problem in problems:
            print(f"FAIL: {problem}", file=sys.stderr)
    if problems:
        if not quiet:
            print(f"check-doc-tables: {len(problems)} mismatch(es)", file=sys.stderr)
        return 1
    if not quiet:
        print("check-doc-tables: ok")
    return 0


# ---------------------------------------------------------------------------
# 自测：在临时目录里造一个迷你仓库，逐条验证 0 / 1 / 2 三种退出码
# ---------------------------------------------------------------------------

def write(path: str, text: str) -> None:
    os.makedirs(os.path.dirname(path), exist_ok=True)
    with open(path, "w", encoding="utf-8", newline="\n") as handle:
        handle.write(text)


def fixture(root: str, rows: str, readme_items: str, readme_api: str, definitions: int) -> None:
    write(
        os.path.join(root, "plugin.toml"),
        'engines.openidea = "^1.24"\n',
    )
    write(
        os.path.join(root, "README.md"),
        "| 设置页 | 8 页，%s 项 |\n\n本仓需要插件 API %s（`engines.openidea = \"^%s\"`）。\n"
        % (readme_items, readme_api, readme_api),
    )
    write(
        os.path.join(root, "docs", "能力档.md"),
        "# 能力档\n\n| 能力域 | 现状 |\n| --- | --- |\n" + rows + "\n",
    )
    keys = "".join(
        '    SettingDef {\n        key: "k%d",\n    },\n' % index for index in range(definitions)
    )
    write(
        os.path.join(root, "src", "settings.rs"),
        "pub static DEFINITIONS: [SettingDef; %d] = [\n%s];\n" % (definitions, keys),
    )
    props = ", ".join('"k%d": {}' % index for index in range(definitions))
    write(
        os.path.join(root, "settings", "pages.json"),
        '{"properties": {%s}}\n' % props,
    )


def self_test() -> int:
    failures: list[str] = []
    with tempfile.TemporaryDirectory(prefix="mpsv-doc-tables.") as work:
        # a) 全都对得上 → 0
        a = os.path.join(work, "a")
        fixture(a, "| 日志 | `src/log/` 2 文件 4 行 |", "3", "1.24", 3)
        write(os.path.join(a, "src", "log", "one.rs"), "// a\n// b\n")
        write(os.path.join(a, "src", "log", "two.rs"), "// c\n// d\n")
        rc = run(a, quiet=True)
        if rc != 0:
            failures.append(f"a) a matching fixture must exit 0, got {rc}")

        # b) 行数对不上 → 1
        b = os.path.join(work, "b")
        fixture(b, "| 日志 | `src/log/` 2 文件 99 行 |", "3", "1.24", 3)
        write(os.path.join(b, "src", "log", "one.rs"), "// a\n")
        write(os.path.join(b, "src", "log", "two.rs"), "// b\n")
        rc = run(b, quiet=True)
        if rc != 1:
            failures.append(f"b) a wrong line count must exit 1, got {rc}")

        # c) 文件数对不上 → 1
        c = os.path.join(work, "c")
        fixture(c, "| 日志 | `src/log/` 5 文件 |", "3", "1.24", 3)
        write(os.path.join(c, "src", "log", "one.rs"), "// a\n")
        rc = run(c, quiet=True)
        if rc != 1:
            failures.append(f"c) a wrong file count must exit 1, got {rc}")

        # d) 设置项条数对不上 → 1
        d = os.path.join(work, "d")
        fixture(d, "| 日志 | `src/log/` 1 文件 1 行 |", "144", "1.24", 3)
        write(os.path.join(d, "src", "log", "one.rs"), "// a\n")
        rc = run(d, quiet=True)
        if rc != 1:
            failures.append(f"d) a wrong settings count must exit 1, got {rc}")

        # e) API 线对不上 → 1
        e = os.path.join(work, "e")
        fixture(e, "| 日志 | `src/log/` 1 文件 1 行 |", "3", "1.19", 3)
        write(os.path.join(e, "src", "log", "one.rs"), "// a\n")
        rc = run(e, quiet=True)
        if rc != 1:
            failures.append(f"e) a wrong API line must exit 1, got {rc}")

        # f) 文档里一个目录读数都没有 → 1（守卫不许空转）
        f = os.path.join(work, "f")
        fixture(f, "| 日志 | 没有目录引用 |", "3", "1.24", 3)
        write(os.path.join(f, "src", "log", "one.rs"), "// a\n")
        rc = run(f, quiet=True)
        if rc != 1:
            failures.append(f"f) an empty matrix must exit 1, got {rc}")

        # g) 不是仓库 → 2
        g = os.path.join(work, "g")
        os.makedirs(g)
        rc = run(g, quiet=True)
        if rc != 2:
            failures.append(f"g) a non-repository must exit 2, got {rc}")

        # h) 清单里读不到 engines.openidea → 2
        h = os.path.join(work, "h")
        fixture(h, "| 日志 | `src/log/` 1 文件 1 行 |", "3", "1.24", 3)
        write(os.path.join(h, "src", "log", "one.rs"), "// a\n")
        write(os.path.join(h, "plugin.toml"), "# no engines line\n")
        rc = run(h, quiet=True)
        if rc != 2:
            failures.append(f"h) an unparseable engines line must exit 2, got {rc}")

        # i) DEFINITIONS 与 settings/*.json 互相矛盾 → 1
        i = os.path.join(work, "i")
        fixture(i, "| 日志 | `src/log/` 1 文件 1 行 |", "3", "1.24", 3)
        write(os.path.join(i, "src", "log", "one.rs"), "// a\n")
        write(os.path.join(i, "settings", "pages.json"), '{"properties": {"k0": {}}}\n')
        rc = run(i, quiet=True)
        if rc != 1:
            failures.append(f"i) DEFINITIONS vs settings/*.json drift must exit 1, got {rc}")

    if failures:
        for failure in failures:
            print(f"fail: {failure}", file=sys.stderr)
        print(f"check-doc-tables self-test: {len(failures)} failure(s)", file=sys.stderr)
        return 1
    print("check-doc-tables self-test: 9 cases ok")
    return 0


def main(argv: list[str]) -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--root", default=None, help="repository root (default: this script's parent)")
    parser.add_argument("--self-test", action="store_true")
    args = parser.parse_args(argv)
    if args.self_test:
        return self_test()
    root = args.root or os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
    return run(root)


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
