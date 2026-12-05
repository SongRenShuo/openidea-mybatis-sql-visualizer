# -*- coding: utf-8 -*-
"""打开文件夹具：工程树双击 / 搜索面板 / 切已开 tab，三种方式任选。

经验 L-2026.12.4-4 的三条硬约束都体现在这里：

- **搜索面板**里打字必须用 `input[class*=query]` + 原生 `value` setter + `input` 事件
  一次写全（`Input.insertText` 会累加旧内容，出过 `MpjFullCoverageServiceImplMpjFullCoverage`）；
- **工程树双击要落在「标签文字」上**（落在行左端图标/缩进只会选中不打开），
  展开文件夹要双击**展开箭头**；
- **切已开 tab** 用 JS `element.click()`（tab 的 `aria-selected` 恒 false，别按坐标点）。

多开窗口时一律要给 `--title`；同名文件（demo 仓 `UserMapper.xml` 有 3+ 份）
用 `--suffix` / 路径段消歧，开完核对窗口标题。

用法：
    python scripts/acceptance/openfile.py tabs  --title mybatis-plus-demo      # 只读：列页签
    python scripts/acceptance/openfile.py tab   UserMapper.java --title mybatis-plus-demo
    python scripts/acceptance/openfile.py search UserMapper.xml --suffix .xml --title mybatis-plus-demo
    python scripts/acceptance/openfile.py tree  mybatis-plus-demo/src/main/resources/mapper/UserMapper.xml \
        --title mybatis-plus-demo
"""

import argparse
import json
import os
import sys
import time

import common


# ---------------------------------------------------------------------------
# JS 片段
# ---------------------------------------------------------------------------

HAS_QUERY_JS = r"""
(() => {
  const e = document.querySelector('[class*=query]');
  if (!e) return '';
  const r = e.getBoundingClientRect();
  return (r.width > 10 && r.height > 5) ? '1' : '';
})()
"""

# 顶部「搜索/随处搜索」按钮（opener.py 的定位思路）
FIND_SEARCH_JS = r"""
(() => {
  const cand = [...document.querySelectorAll('[title],[aria-label],button,div,span')];
  for (const e of cand) {
    const s = ((e.getAttribute('title') || '') + ' ' + (e.getAttribute('aria-label') || '')).trim();
    if (s === '搜索' || s === '全局搜索' || s === '随处搜索' || /^搜索/.test(s)) {
      const r = e.getBoundingClientRect();
      if (r.top < 70 && r.width > 10 && r.width < 140) {
        return JSON.stringify({ x: Math.round(r.left + r.width / 2), y: Math.round(r.top + r.height / 2), s: s });
      }
    }
  }
  return 'null';
})()
"""

ROWS_JS = r"""
(() => {
  const out = [];
  const seen = new Set();
  for (const e of document.querySelectorAll('*')) {
    const r = e.getBoundingClientRect();
    if (r.top < 60 || r.top > 720) continue;
    if (r.height < 14 || r.height > 52 || r.width < 120) continue;
    const t = (e.innerText || '').trim();
    if (!t || t.indexOf('\n') >= 0 || t.length > 130) continue;
    const head = t.split(/\s+/)[0];
    if (!/\.(java|xml|kt|kts|json|yml|yaml|properties)$/.test(head)) continue;
    const key = Math.round(r.top) + ':' + head;
    if (seen.has(key)) continue;
    seen.add(key);
    out.push({ t: t.slice(0, 110), head: head,
               x: Math.round(r.left + 40), y: Math.round(r.top + r.height / 2) });
  }
  return JSON.stringify(out.slice(0, 20));
})()
"""

# 工程树节点：左栏（x<560）里首行文本等于 label 的元素
TREE_NODE_JS = r"""
((label) => {
  const want = label.trim();
  const cand = [...document.querySelectorAll('[role=treeitem],[role=row],li,div,span,button')];
  let best = null;
  for (const e of cand) {
    const r = e.getBoundingClientRect();
    if (r.width < 30 || r.height < 8 || r.left > 560 || r.left < 0) continue;
    const t = (e.innerText || '').trim();
    if (!t) continue;
    const first = t.split('\n')[0].trim();
    if (first !== want && !(t === want)) continue;
    // 取面积最小的匹配（最贴近标签本体，而不是包住它的容器）
    if (!best || r.width * r.height < best.w * best.h) {
      best = { x: Math.round(r.left), y: Math.round(r.top + r.height / 2),
               w: Math.round(r.width), h: Math.round(r.height),
               expanded: e.getAttribute('aria-expanded') };
    }
  }
  // 直接返回对象或 null（cdp.eval 用 returnByValue，对象会原样回来，不用再 JSON 编码）
  return best;
})
"""


def _page(args):
    return common.pick_page(args.title)


def _title(page):
    return page.eval("document.title")


# ---------------------------------------------------------------------------
# 搜索面板
# ---------------------------------------------------------------------------

def _has_query(page):
    return page.eval(HAS_QUERY_JS) == "1"


def _open_palette(page):
    """打开文件搜索面板：先试 Ctrl+Shift+N，再试点搜索图标，最后试右上角工具栏。"""
    common.press_combo(page, "KeyN", 78, "n", mods=2 | 8)
    for _ in range(8):
        if _has_query(page):
            return "Ctrl+Shift+N"
        time.sleep(0.35)

    pos = page.eval(FIND_SEARCH_JS)
    if pos and pos != "null":
        b = json.loads(pos)
        common.mouse_click(page, b["x"], b["y"], settle=1.0)
        for _ in range(8):
            if _has_query(page):
                return "搜索图标(%s)" % b["s"]
            time.sleep(0.35)

    for x, y in [(1709, 21), (1352, 21), (1300, 21), (1229, 21)]:
        common.mouse_click(page, x, y, settle=0.8)
        if _has_query(page):
            return "工具栏(%d,%d)" % (x, y)
    return ""


def _pick_row(rows, name, suffix):
    """从结果行里挑目标：精确 head 匹配 → endswith → 包含 → 首个。"""
    if not rows:
        return None
    if suffix:
        exact = [r for r in rows if r["head"] == name]
        ends = [r for r in rows if r["head"].endswith(name) and (not suffix or r["head"].endswith(suffix))]
        head_ends = [r for r in rows if r["head"].endswith(suffix)]
        for group in (exact, ends, head_ends):
            if group:
                return sorted(group, key=lambda r: r["y"])[0]
    contains = [r for r in rows if name in r["head"] or name in r["t"]]
    if contains:
        return sorted(contains, key=lambda r: r["y"])[0]
    return rows[0]


def cmd_search(args):
    page = _page(args)
    print("窗口 : %s" % _title(page))
    how = _open_palette(page)
    if not how:
        page.close()
        sys.stderr.write("打不开搜索面板（Ctrl+Shift+N / 搜索图标 / 工具栏 都不出 query 输入框）\n")
        return 2
    print("面板 : 经由 %s 打开" % how)
    res = common.set_input_value(page, "[class*=query]", args.name)
    print("输入 : %s（%s）" % (args.name, res))
    time.sleep(args.wait)
    rows = common.eval_json(page, ROWS_JS, []) or []
    print("候选 : %s" % [r["head"] for r in rows])
    pick = _pick_row(rows, os.path.basename(args.name), args.suffix)
    if not pick:
        page.close()
        sys.stderr.write("没有匹配结果行；请核对文件名/是否已建索引\n")
        return 2
    print("选取 : %s @ (%d,%d)" % (pick["head"], pick["x"], pick["y"]))
    common.mouse_click(page, pick["x"], pick["y"], settle=args.settle)
    title = _title(page)
    print("标题 : %s" % title)
    page.close()
    base = os.path.basename(args.name)
    if base and base.split(".")[0] not in title and base not in title:
        sys.stderr.write("注意：标题里没看到 %r，可能开错文件/模块，请核对面包屑\n" % base)
    return 0


# ---------------------------------------------------------------------------
# 工程树
# ---------------------------------------------------------------------------

def _wrap_tree(label):
    # TREE_NODE_JS 是接受 label 的箭头函数；这里直接调用它并传参（返回对象/null）
    return "(%s)(%s)" % (TREE_NODE_JS.strip(), json.dumps(label))


def cmd_tree(args):
    page = _page(args)
    print("窗口 : %s" % _title(page))
    segments = [s for s in args.path.replace("\\", "/").split("/") if s]
    if not segments:
        page.close()
        sys.stderr.write("空路径\n")
        return 2

    for idx, seg in enumerate(segments):
        is_last = idx == len(segments) - 1
        node = page.eval(_wrap_tree(seg))  # 返回 dict 或 None（returnByValue）
        if not node:
            page.close()
            sys.stderr.write(
                "工程树里没找到 %r（层级 %d）。请先手动展开到该节点，或改用 openfile.py search。\n"
                % (seg, idx + 1)
            )
            return 2
        if not is_last:
            expanded = node.get("expanded")
            if expanded == "true":
                print("展开 : %s（已展开）" % seg)
                continue
            if expanded == "false":
                common.mouse_double_click(page, node["x"] + 12, node["y"], settle=0.9)
                print("展开 : %s @ y=%d" % (seg, node["y"]))
                time.sleep(0.4)
                continue
            # aria-expanded 缺失：先看下一层是否已在 DOM 里，已在就别双击（否则会把已展开的收起）
            nxt = segments[idx + 1]
            if page.eval(_wrap_tree(nxt)):
                print("展开 : %s（下一层已可见，跳过）" % seg)
                continue
            common.mouse_double_click(page, node["x"] + 12, node["y"], settle=0.9)
            print("展开 : %s @ y=%d" % (seg, node["y"]))
            time.sleep(0.4)
            if not page.eval(_wrap_tree(nxt)):
                sys.stderr.write("展开 %r 后仍看不到 %r，可能需要手动展开或该树是虚拟化的\n" % (seg, nxt))
        else:
            # 文件：双击**标签文字**（x≈left+30），不是行左端
            common.mouse_double_click(page, node["x"] + 30, node["y"], settle=args.settle)
            print("打开 : %s @ y=%d（双击标签文字）" % (seg, node["y"]))

    title = _title(page)
    print("标题 : %s" % title)
    page.close()
    base = segments[-1]
    if base.split(".")[0] not in title and base not in title:
        sys.stderr.write("注意：标题里没看到 %r，可能落在错模块\n" % base)
    return 0


# ---------------------------------------------------------------------------
# 页签
# ---------------------------------------------------------------------------

def cmd_tabs(args):
    page = _page(args)
    title = _title(page)
    js = r"""
    (() => JSON.stringify([...document.querySelectorAll('[role=tab]')]
      .filter((e) => e.getBoundingClientRect().width > 8)
      .map((e) => ({ t: (e.innerText || '').trim(),
                     sel: e.getAttribute('aria-selected') === 'true' }))
      .filter((o) => o.t)))()
    """
    tabs = common.eval_json(page, js, []) or []
    page.close()
    if args.json:
        print(json.dumps({"title": title, "tabs": tabs}, ensure_ascii=False, indent=2))
        return 0
    print("窗口 : %s" % title)
    print("页签 : %d 个" % len(tabs))
    for t in tabs:
        print("  %s %s" % ("*" if t["sel"] else " ", t["t"]))
    return 0


def cmd_tab(args):
    page = _page(args)
    js = r"""
    ((name) => {
      const e = [...document.querySelectorAll('[role=tab]')]
        .find((x) => (x.innerText || '').trim() === name);
      if (!e) return 'no-tab';
      e.click();
      return 'clicked';
    })(%s)
    """ % json.dumps(args.name)
    out = page.eval(js)
    if out != "clicked":
        tabs = common.editor_tabs(page)
        page.close()
        sys.stderr.write("没有页签 %r；现有：%s\n" % (args.name, tabs))
        return 2
    time.sleep(1.2)
    print("切到 : %s  ->  标题 %s" % (args.name, _title(page)))
    page.close()
    return 0


# ---------------------------------------------------------------------------
# 入口
# ---------------------------------------------------------------------------

def main(argv):
    base = argparse.ArgumentParser(add_help=False)
    base.add_argument("--title", default=None, help="窗口标题子串（多开时必给）")

    ap = argparse.ArgumentParser(description="打开文件夹具（树/搜索/tab）")
    sub = ap.add_subparsers(dest="cmd", required=True)

    p = sub.add_parser("tabs", parents=[base], help="列出已打开编辑器页签（只读）")
    p.add_argument("--json", action="store_true")
    p.set_defaults(func=cmd_tabs)

    p = sub.add_parser("tab", parents=[base], help="切到已开页签")
    p.add_argument("name")
    p.set_defaults(func=cmd_tab)

    p = sub.add_parser("search", parents=[base], help="搜索面板打开文件")
    p.add_argument("name", help="文件名（可含路径段，如 mybatis-plus-demo/UserMapper.xml）")
    p.add_argument("--suffix", default=None, help="消歧后缀，如 .xml / .java")
    p.add_argument("--wait", type=float, default=2.0, help="输入后等结果刷新的秒数")
    p.add_argument("--settle", type=float, default=3.0, help="点击结果行后等打开的秒数")
    p.set_defaults(func=cmd_search)

    p = sub.add_parser("tree", parents=[base], help="工程树双击标签打开")
    p.add_argument("path", help="相对工程根的路径，如 mybatis-plus-demo/src/main/resources/mapper/UserMapper.xml")
    p.add_argument("--settle", type=float, default=2.5)
    p.set_defaults(func=cmd_tree)

    args = ap.parse_args(argv)
    return args.func(args)


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
