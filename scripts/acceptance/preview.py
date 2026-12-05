# -*- coding: utf-8 -*-
"""预览读数夹具：读 `preview.html` 弹窗，以及面板「SQL 预览」页签的兜底。

两个容器（见 skill §4）：

1. **弹窗**：独立 iframe target，url 含 `preview.html?openidea=dialog`。
   **首次 `innerText` 是空的**——必须点开后再等 2~4 s 才读得到（经验 L-2026.12.4-4 #5）。
2. **面板页签**：落在 `log-panel.html` 的「SQL 预览」页签（部分注解预览走这条）。
   先点该 tab 再读 `pre`/`textarea`。

`read` 自动二分：先等弹窗（`--container dialog` 可强制），等不到再退面板页签；
`--container panel` 强制只读面板。读数前先确认落在哪个容器，别把源码原文当 SQL。

用法：
    python scripts/acceptance/preview.py read               # 自动：先弹窗后面板
    python scripts/acceptance/preview.py read --json         # {container, text}
    python scripts/acceptance/preview.py read --container panel
    python scripts/acceptance/preview.py wait --timeout 6    # 只等弹窗出现
    python scripts/acceptance/preview.py close               # 关弹窗（点取消/关闭，否则吞后续点击）
"""

import argparse
import json
import sys
import time

import common


# ---------------------------------------------------------------------------
# 读数
# ---------------------------------------------------------------------------

def _dialog_text(client, settle, timeout):
    """等弹窗内容变非空再读；首次读常空，所以轮询到 timeout。"""
    deadline = time.time() + timeout
    text = ""
    while time.time() < deadline:
        try:
            text = client.eval("(document.body.innerText||'')") or ""
        except Exception:
            text = ""
        if text.strip():
            break
        time.sleep(0.6)
    if not text.strip():
        # 兜底再等一轮 settle（有些方言/参数懒加载更慢）
        time.sleep(max(0.0, settle))
        try:
            text = client.eval("(document.body.innerText||'')") or ""
        except Exception:
            text = ""
    return text


def read_dialog(settle=3.0, timeout=8.0):
    """等预览弹窗出现并读出 body 文本；无弹窗返回 (None, "")。"""
    target = common.wait_target(
        lambda t: t.get("type") == "iframe" and "preview.html" in (t.get("url") or ""),
        timeout=timeout,
    )
    if not target:
        return None, ""
    client = common.cdp.Client(target["webSocketDebuggerUrl"])
    try:
        text = _dialog_text(client, settle, timeout)
    finally:
        client.close()
    return target.get("url"), text


def read_panel():
    """读面板「SQL 预览」页签：先 JS 点页签，再取 pre/textarea 非空文本。"""
    results = []
    for _title, client in common.plugin_panels():
        try:
            client.eval(
                "(()=>{const t=[...document.querySelectorAll('[role=tab],button,a')]"
                ".find(e=>/^SQL\\s*预览$/.test((e.innerText||'').trim()));if(t)t.click();return 1;})()"
            )
            time.sleep(1.2)
            out = client.eval(
                "(()=>{const ps=[...document.querySelectorAll('pre,textarea')]"
                ".map(e=>((e.value!==undefined?e.value:e.innerText)||'').trim())"
                ".filter(s=>s&&s.length>5);return JSON.stringify(ps.slice(0,3));})()"
            )
            parsed = common.json.loads(out) if out else []
            if parsed:
                results.append(parsed)
        finally:
            client.close()
    # 优先返回内容最长的那个面板块
    if not results:
        return []
    return max(results, key=lambda ps: sum(len(s) for s in ps))


def close_dialog():
    """点弹窗里的「取消/关闭」（比路径点 × 稳）；返回是否找到弹窗。"""
    target = common.wait_target(
        lambda t: t.get("type") == "iframe" and "preview.html" in (t.get("url") or ""),
        timeout=3.0,
    )
    if not target:
        return False
    client = common.cdp.Client(target["webSocketDebuggerUrl"])
    try:
        client.eval(
            "(()=>{const b=[...document.querySelectorAll('button')]"
            ".find(e=>/取消|关闭|Close|Cancel/.test((e.innerText||'').trim()));if(b){b.click();return 'ok';}return 'none';})()"
        )
    finally:
        client.close()
    time.sleep(1.2)
    return True


# ---------------------------------------------------------------------------
# 子命令
# ---------------------------------------------------------------------------

def _flat(text):
    return " | ".join(ln.strip() for ln in (text or "").splitlines() if ln.strip())


def cmd_read(args):
    url, dtext = (None, "")
    ptext = []
    container = args.container

    if container in ("auto", "dialog"):
        url, dtext = read_dialog(settle=args.settle, timeout=args.timeout)
    if dtext.strip():
        payload = {"container": "dialog", "url": url, "text": dtext}
    elif container in ("auto", "panel"):
        ptext = read_panel()
        payload = {"container": "panel" if ptext else "none", "blocks": ptext}
    else:
        payload = {"container": "none"}

    if args.json:
        print(json.dumps(payload, ensure_ascii=False, indent=2))
    else:
        if payload["container"] == "dialog":
            print("容器 : preview.html 弹窗（%s）" % (url or ""))
            print("读数 : %s" % _flat(dtext)[:2000])
        elif payload["container"] == "panel":
            print("容器 : 面板「SQL 预览」页签")
            for i, block in enumerate(ptext):
                print("读数[%d] : %s" % (i, _flat(block)[:2000]))
        else:
            print("容器 : 无——既没有预览弹窗，也没有面板 SQL 预览内容。")
            print("提示 : 预览可能落在别的容器，或图标没点开；先 gutter.py count 确认图标存在。")
            return 3
    return 0


def cmd_wait(args):
    target = common.wait_target(
        lambda t: t.get("type") == "iframe" and "preview.html" in (t.get("url") or ""),
        timeout=args.timeout,
    )
    print("弹窗 : %s" % ("出现 %s" % target.get("url") if target else "未出现"))
    return 0 if target else 3


def cmd_panel(args):
    blocks = read_panel()
    if not blocks:
        print("面板 : 无 SQL 预览内容")
        return 3
    for i, block in enumerate(blocks):
        print("读数[%d] : %s" % (i, _flat(block)[:2000]))
    return 0


def cmd_close(args):
    ok = close_dialog()
    print("弹窗 : %s" % ("已关" if ok else "本来就没开"))
    return 0


def main(argv):
    ap = argparse.ArgumentParser(description="预览读数夹具（弹窗 + 面板兜底）")
    sub = ap.add_subparsers(dest="cmd", required=True)

    p = sub.add_parser("read", help="读预览：先弹窗后面板")
    p.add_argument("--container", choices=["auto", "dialog", "panel"], default="auto")
    p.add_argument("--settle", type=float, default=3.0, help="点开后等待秒数（首次读常空，2~4s）")
    p.add_argument("--timeout", type=float, default=8.0, help="等弹窗出现/内容变非空的总超时")
    p.add_argument("--json", action="store_true")
    p.set_defaults(func=cmd_read)

    p = sub.add_parser("wait", help="只等弹窗出现")
    p.add_argument("--timeout", type=float, default=8.0)
    p.set_defaults(func=cmd_wait)

    p = sub.add_parser("panel", help="只读面板 SQL 预览页签")
    p.set_defaults(func=cmd_panel)

    p = sub.add_parser("close", help="关预览弹窗")
    p.set_defaults(func=cmd_close)

    args = ap.parse_args(argv)
    return args.func(args)


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
