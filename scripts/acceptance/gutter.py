# -*- coding: utf-8 -*-
"""gutter 图标夹具：数、列、按 tooltip+锚点点击，以及「设为启动首屏文档」的说明。

B 组验收（B2–B6）的全部读数都建立在一个前提上：**目标文件必须是重启后的首屏文档**
（宿主前端插件视觉层只对启动时活动的编辑器跑一次；新开编辑器拿不到且不重试，
见经验 L-2026.12.4-2 与上游 #8056）。所以本脚本只做三件事，**绝不杀进程、绝不重启**：

- `count`  数 `.cm-plugin-gutter-action`（纯读）；
- `list`   列出图标 tooltip + 坐标，并列出可作锚点的行（纯读）；
- `click`  按 tooltip 子串 + 锚点文本定位一枚图标并点击（真实鼠标）；
- `lines`  列出当前编辑器的行文本 + y（排查锚点用，纯读）；
- `firstscreen`  打印把某个文件变成「启动首屏文档」的**操作说明**与重启命令，
  重启动作由人/主控执行，脚本只给指令。

每个子命令都支持 `--title <子串>` 选窗口（多开时必给，否则可能验错窗口）。

用法：
    python scripts/acceptance/gutter.py count --title mybatis-plus-demo
    python scripts/acceptance/gutter.py list  --title mybatis-plus-demo --json
    python scripts/acceptance/gutter.py click --tooltip 预览 --anchor "selectUserListByXml" \
        --title mybatis-plus-demo
    python scripts/acceptance/gutter.py firstscreen UserMapper.java --title mybatis-plus-demo

退出码：count/list/lines 正常 0；click 成功 0、定位失败 2；firstscreen 恒 0。
"""

import argparse
import json
import sys
import time

import common


def _page(args):
    return common.pick_page(args.title)


# ---------------------------------------------------------------------------
# 子命令
# ---------------------------------------------------------------------------

def cmd_count(args):
    page = _page(args)
    title = page.eval("document.title")
    n = page.eval("document.querySelectorAll('.cm-plugin-gutter-action').length")
    n = int(n or 0)
    if args.json:
        print(json.dumps({"title": title, "icons": n}, ensure_ascii=False))
    else:
        print("窗口 : %s" % title)
        print("图标 : %d 枚 .cm-plugin-gutter-action" % n)
        if n == 0:
            print("提示 : 0 枚时先别判插件坏——按经验 L-2026.12.4-1 分两侧，详见 firstscreen/_diagnose。")
    page.close()
    return 0


def cmd_list(args):
    page = _page(args)
    title = page.eval("document.title")
    icons = common.list_icons(page)
    lines = common.list_lines(page)
    page.close()
    if args.json:
        print(json.dumps({"title": title, "icons": icons, "lines": len(lines)}, ensure_ascii=False, indent=2))
        return 0
    print("窗口 : %s" % title)
    print("线数 : %d 行可见，图标 %d 枚" % (len(lines), len(icons)))
    if not icons:
        print("（0 枚：见下方 _diagnose 提示，或先 firstscreen 把目标文件设为首屏）")
        return 0
    by_title = {}
    for i in icons:
        by_title.setdefault(i["title"] or "<无 tooltip>", []).append(i)
    for tooltip, group in sorted(by_title.items()):
        print("- %-24s x%d" % (tooltip, len(group)))
        for i in group:
            print("    y=%4d x=%4d" % (i["y"], i["x"]))
    if args.anchors:
        print("\n锚点候选（含 --anchor 子串的行）:")
        for l in lines:
            print("  y=%4d  %s" % (l["y"], l["t"][:90]))
    return 0


def cmd_lines(args):
    page = _page(args)
    lines = common.list_lines(page)
    page.close()
    for l in lines:
        print("y=%4d  %s" % (l["y"], l["t"]))
    return 0


def cmd_click(args):
    page = _page(args)
    icon, info = common.resolve_icon_by_anchor(page, args.tooltip, args.anchor, args.tolerance)
    if not icon:
        page.close()
        sys.stderr.write("定位失败：%s\n" % info)
        return 2
    print("命中图标：tooltip=%r  y=%d  x=%d（锚点行 y=%d）" % (icon["title"], icon["y"], icon["x"], info))
    if args.dry_run:
        page.close()
        return 0

    before_title = page.eval("document.title")
    common.mouse_click(page, icon["x"], icon["y"], settle=args.settle)

    # 点完给两条旁证：是否冒出预览弹窗 / 标题或活动行是否变化（跳转类会变）
    dialog = common.wait_target(
        lambda t: t.get("type") == "iframe" and "preview.html" in (t.get("url") or ""),
        timeout=args.settle,
    )
    after_title = page.eval("document.title")
    active_line = page.eval(
        "(()=>{const e=document.querySelector('.cm-activeLine');return e?(e.innerText||'').trim().slice(0,120):'';})()"
    )
    print("点击后：弹窗=%s  标题变化=%s  活动行=%r" % (
        "出现" if dialog else "无",
        "是" if after_title != before_title else "否",
        active_line,
    ))
    page.close()
    return 0


def cmd_diagnose(args):
    """零成本判断：DOM 0 枚时，插件侧到底跑没跑（经验 L-2026.12.4-1 的那一行日志）。"""
    page = _page(args)
    n = int(page.eval("document.querySelectorAll('.cm-plugin-gutter-action').length") or 0)
    page.close()
    log = common.os.path.join(
        common.os.environ.get("LOCALAPPDATA", ""),
        "ai.l0ng.openidea", "logs",
        "openidea.%s.log" % time.strftime("%Y-%m-%d"),
    )
    print("DOM 图标：%d 枚" % n)
    print("宿主日志：%s（%s）" % (log, "存在" if common.os.path.exists(log) else "不存在"))
    gutter = _grep(log, "mpsv-timing] kind=gutter")
    index = _grep(log, "mpsv-timing] kind=index")
    print("kind=gutter 行：%d 条；kind=index 行：%d 条" % (len(gutter), len(index)))
    if n > 0:
        print("判定：DOM 有图标，视觉层正常。")
    elif n == 0 and gutter:
        print("判定：有 kind=gutter 但 DOM 0 ⇒ **宿主渲染丢弃**（软超时 / 结果被当过期）。插件侧正常。")
    elif n == 0 and not gutter and index:
        print("判定：DOM 0、无 kind=gutter、但 kind=index 有 ⇒ **宿主没发起视觉层请求**")
        print("      （首屏/索引未就绪，或防抖被重置）；插件侧没被调用。属宿主侧，见 #8056/#8087。")
    else:
        print("判定：DOM 0，且 kind=gutter / kind=index 都 0 ⇒ **debug.timing 多半没开**，日志无法判定插件侧是否被调用。")
        print("      先开 debug.timing（settings.toml: plugins.\"%s\".\"debug.timing\"=true），重启后再数。" % common.PLUGIN_ID)
        print("      若图标本来就在新开会话里丢（L-2026.12.4-2），本机 0 枚属已知宿主行为，用 firstscreen 绕行。")
    if gutter:
        print("最近 kind=gutter：")
        for line in gutter[-3:]:
            print("  " + line[:160])
    return 0


def _grep(path, needle):
    if not common.os.path.exists(path):
        return []
    try:
        with open(path, "rb") as fh:
            raw = fh.read()
    except OSError:
        return []
    text = raw.decode("utf-8", "replace")
    return [ln for ln in text.splitlines() if needle in ln]


def cmd_firstscreen(args):
    """打印把某文件变成启动首屏文档的操作说明 + 重启命令（脚本不执行重启）。"""
    page = _page(args)
    active = common.active_tab(page)
    tabs = common.editor_tabs(page)
    title = page.eval("document.title")
    page.close()

    print("=" * 72)
    print("把 %r 设为「启动首屏文档」——重启动作由人/主控执行，脚本只给指令" % args.file)
    print("=" * 72)
    print("当前窗口 : %s" % title)
    print("当前活动页签 : %r" % active)
    print("已开页签 : %s" % (tabs or "<无>"))
    print()
    print("前置铁律（经验 L-2026.12.4-2 / 上游 #8056）：")
    print("  · 宿主前端插件视觉层只对**启动时活动的那个编辑器**跑一次；新开的编辑器拿不到、失败不重试。")
    print("  · 所以每个 B 组夹具都要「先打开它 → 完全重启 IDE → 它成为首屏 → 再数图标」。一项一重启。")
    print("  · 宿主含 #8087（CoalescedRefresh）后此约束作废，改为「连开 5 个文件各数一次」。先确认宿主版本。")
    print()
    print("步骤：")
    print("  1) 打开目标文件（三种方式任选，见 openfile.py）：")
    print("       python scripts/acceptance/openfile.py tab    %s --title %s   # 若已开" % (args.file, args.title or "<title>"))
    print("       python scripts/acceptance/openfile.py search %s --title %s   # 搜索面板" % (args.file, args.title or "<title>"))
    print("       python scripts/acceptance/openfile.py tree   <path/到/%s> --title %s   # 工程树双击" % (args.file, args.title or "<title>"))
    print("  2) 确认它已是**活动页签**（再跑一次 `openfile.py tabs`，看 selected 项）。")
    print("  3) 请人/主控**完全重启** IDE（下面这条命令脚本不会替你跑）：")
    print()
    proj = args.project or "<项目目录>"
    print('       taskkill //F //IM openidea.exe && sleep 3 && \\')
    print("       powershell -NoProfile -Command \"\\$env:WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS='--remote-debugging-port=%d'; "
          "Start-Process 'D:\\\\RuanJian\\\\OpenIDEA\\\\openidea.exe' -ArgumentList '%s'\"" % (common.CDP_PORT, proj))
    print()
    print("  4) 等首屏出现（冷启动 40~90s），再数：")
    print("       python scripts/acceptance/gutter.py count --title %s   # 期望 >0" % (args.title or "<title>"))
    print()
    print("注：本脚本**不做** kill/restart，也不写 %%APPDATA%%\\ai.l0ng.openidea；只读探测与打印指令。")
    return 0


# ---------------------------------------------------------------------------
# 入口
# ---------------------------------------------------------------------------

def main(argv):
    # --title 挂到每个子命令上（argparse 里全局选项不能放在子命令之后）
    base = argparse.ArgumentParser(add_help=False)
    base.add_argument("--title", default=None, help="窗口标题子串（多开时必给）")

    ap = argparse.ArgumentParser(description="gutter 图标夹具（数/列/点/首屏说明）")
    sub = ap.add_subparsers(dest="cmd", required=True)

    p = sub.add_parser("count", parents=[base], help="数 .cm-plugin-gutter-action")
    p.add_argument("--json", action="store_true")
    p.set_defaults(func=cmd_count)

    p = sub.add_parser("list", parents=[base], help="列图标 tooltip+坐标")
    p.add_argument("--json", action="store_true")
    p.add_argument("--anchors", action="store_true", help="同时列出行文本（找锚点用）")
    p.set_defaults(func=cmd_list)

    p = sub.add_parser("lines", parents=[base], help="列当前编辑器行文本 + y")
    p.set_defaults(func=cmd_lines)

    p = sub.add_parser("click", parents=[base], help="按 tooltip+锚点点击一枚图标")
    p.add_argument("--tooltip", required=True, help="图标 tooltip 子串，如 预览 / 跳转到")
    p.add_argument("--anchor", required=True, help="锚点行文本子串（别用注释里也出现的串）")
    p.add_argument("--tolerance", type=int, default=40, help="图标与锚点行的最大允许 y 差（px）")
    p.add_argument("--settle", type=float, default=3.5, help="点击后等待/轮询秒数")
    p.add_argument("--dry-run", action="store_true", help="只定位不点击")
    p.set_defaults(func=cmd_click)

    p = sub.add_parser("diagnose", parents=[base], help="DOM 0 枚时按日志判定插件侧/宿主侧")
    p.set_defaults(func=cmd_diagnose)

    p = sub.add_parser("firstscreen", parents=[base], help="打印设为启动首屏文档的操作说明（不重启）")
    p.add_argument("file", help="目标文件名，如 UserMapper.java")
    p.add_argument("--project", default=None, help="重启时传入的项目目录")
    p.set_defaults(func=cmd_firstscreen)

    args = ap.parse_args(argv)
    return args.func(args)


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
