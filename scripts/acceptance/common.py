# -*- coding: utf-8 -*-
"""真机验收夹具的共用件：CDP 目标选择 + 低层点击/求值。

**不重写 websocket 层**：所有连接、发送、截图都走仓内 `record/cdp.py` 的 `Client`。
本模块只负责三件事：

1. 把 `record/` 加进 `sys.path`，让 `import cdp` 直接可用（脚本可在任意 CWD 下跑）；
2. 按「窗口标题 / 插件 iframe / preview.html」三种目标挑对的 DevTools target；
3. 提供几件到处复用的动作：真实鼠标点击、Ctrl+Shift+N 组合键、用原生 value
   setter 写搜索框、按锚点文本找 gutter 图标。

坐标口径：`getBoundingClientRect()` 与 `Input.dispatchMouseEvent` 都是**该 target 视口
的 CSS 像素**，两者同源，所以「读 rect → 点 rect 中心」不用缩放换算（这与
`record/gifkit.py` 那套 pyautogui 物理像素是两回事，别混）。

用法：
    import common
    page = common.pick_page("mybatis-plus-demo")
    common.mouse_click(page, *common.icon_center(...))
"""

import json
import os
import sys
import time

# --- 让 record/cdp.py 可导入（脚本在 scripts/acceptance/，repo 根在 ../..）-------
_HERE = os.path.dirname(os.path.abspath(__file__))
REPO_ROOT = os.path.abspath(os.path.join(_HERE, "..", ".."))
RECORD_DIR = os.path.join(REPO_ROOT, "record")
if RECORD_DIR not in sys.path:
    sys.path.insert(0, RECORD_DIR)

import cdp  # noqa: E402  复用现成 CDP 客户端，不重写 websocket 层

# --- 常量 ---------------------------------------------------------------------
PLUGIN_ID = "songrenshuo.mybatis-sql-visualizer"
ACCEPTANCE_ROOT = os.path.join(REPO_ROOT, ".local", "acceptance")
CDP_PORT = getattr(cdp, "PORT", 9222)

# 面板五个主页签（B1 断言用；iframe 里还有 SQL/原料/错误信息 等子页签，需过滤掉）
PANEL_TABS = ["SQL 日志", "日志转 SQL", "SQL 转 Java", "历史", "SQL 预览"]

# 让中文输出在 Windows GBK 控制台也不炸
for _stream in (sys.stdout, sys.stderr):
    try:
        _stream.reconfigure(encoding="utf-8")
    except (AttributeError, ValueError):
        pass


# ---------------------------------------------------------------------------
# 目标选择
# ---------------------------------------------------------------------------

def pages():
    """所有 IDE 主窗（`type == page`）的 target 列表。"""
    return [t for t in cdp.targets() if t.get("type") == "page"]


def pick_page(title_needle=None):
    """按窗口标题子串挑一个 page；不指定则取第一个。

    多窗口场景（demo / join-demo 同时开着）必须给 needle，否则会验错窗口。
    """
    for t in pages():
        title = t.get("title") or ""
        if not title_needle or title_needle in title:
            return cdp.Client(t["webSocketDebuggerUrl"])
    raise SystemExit(
        "没有匹配的 IDE 窗口（title 含 %r）；现有窗口：%s"
        % (title_needle, [t.get("title") for t in pages()])
    )


def plugin_panels():
    """插件工具窗 iframe（`openidea-plugin.localhost`），返回 [(title, Client)]。

    这些是「SQL Visualizer」工具窗的页面本体；五个页签、SQL 预览兜底都在这里。
    """
    out = []
    for t in cdp.targets():
        if t.get("type") == "iframe" and "openidea-plugin.localhost" in (t.get("url") or ""):
            out.append((t.get("title") or t.get("url") or "", cdp.Client(t["webSocketDebuggerUrl"])))
    return out


def preview_dialog():
    """预览弹窗（`preview.html` 独立 iframe），没有则返回 None。

    注意：它是**独立 target**，不能从主窗 DOM 读；首次 `innerText` 是空，
    必须等 2~4 s（见 `preview.py`）。
    """
    for t in cdp.targets():
        if t.get("type") == "iframe" and "preview.html" in (t.get("url") or ""):
            return cdp.Client(t["webSocketDebuggerUrl"])
    return None


def wait_target(predicate, timeout=8.0, step=0.4):
    """轮询 `cdp.targets()` 直到 predicate(target) 为真，返回该 target（超时 None）。"""
    deadline = time.time() + timeout
    while time.time() < deadline:
        for t in cdp.targets():
            try:
                if predicate(t):
                    return t
            except Exception:
                continue
        time.sleep(step)
    return None


# ---------------------------------------------------------------------------
# 求值 / 低层输入
# ---------------------------------------------------------------------------

def eval_json(client, js, default=None):
    """执行 JS 表达式并把返回值当 JSON 解析（表达式里请 `JSON.stringify(...)`）。"""
    raw = client.eval(js)
    if not raw:
        return default
    try:
        return json.loads(raw)
    except (TypeError, ValueError):
        return default


def mouse_click(client, x, y, settle=0.7):
    """真实鼠标点击（pressed + released，同一坐标）。"""
    x, y = int(round(x)), int(round(y))
    client.send(
        "Input.dispatchMouseEvent", type="mousePressed",
        x=x, y=y, button="left", clickCount=1, buttons=1,
    )
    client.send(
        "Input.dispatchMouseEvent", type="mouseReleased",
        x=x, y=y, button="left", clickCount=1, buttons=0,
    )
    time.sleep(settle)


def mouse_double_click(client, x, y, settle=1.0):
    """真实双击（clickCount=2 的第二下才触发宿主 dblclick）。"""
    x, y = int(round(x)), int(round(y))
    client.send(
        "Input.dispatchMouseEvent", type="mousePressed",
        x=x, y=y, button="left", clickCount=1, buttons=1,
    )
    client.send(
        "Input.dispatchMouseEvent", type="mouseReleased",
        x=x, y=y, button="left", clickCount=1, buttons=0,
    )
    time.sleep(0.12)
    client.send(
        "Input.dispatchMouseEvent", type="mousePressed",
        x=x, y=y, button="left", clickCount=2, buttons=1,
    )
    client.send(
        "Input.dispatchMouseEvent", type="mouseReleased",
        x=x, y=y, button="left", clickCount=2, buttons=0,
    )
    time.sleep(settle)


def dispatch_key(client, code, key, vk, mods=0, kind="rawKeyDown"):
    """单个键盘事件（不组合）。"""
    client.send(
        "Input.dispatchKeyEvent", type=kind, code=code, key=key,
        windowsVirtualKeyCode=vk, nativeVirtualKeyCode=vk,
        modifiers=mods, text=key if kind == "char" else "",
    )


def press_combo(client, code, vk, key, mods=10):
    """按修饰键组合（默认 Ctrl+Shift = 2|8 = 10），逐键 down/up，模拟真实按键。

    用于 Ctrl+Shift+N 这类宿主快捷键——直接 `Input.dispatchKeyEvent` 单发一个
    带 modifiers 的 key 常常被 WebView2 忽略，必须补齐修饰键的按下/抬起。
    """
    client.send("Input.dispatchKeyEvent", type="rawKeyDown",
                code="ControlLeft", key="Control", windowsVirtualKeyCode=17, modifiers=2)
    if mods & 8:
        client.send("Input.dispatchKeyEvent", type="rawKeyDown",
                    code="ShiftLeft", key="Shift", windowsVirtualKeyCode=16, modifiers=2 | 8)
    client.send("Input.dispatchKeyEvent", type="rawKeyDown",
                code=code, key=key, windowsVirtualKeyCode=vk, modifiers=mods)
    client.send("Input.dispatchKeyEvent", type="keyUp",
                code=code, key=key, windowsVirtualKeyCode=vk, modifiers=mods)
    if mods & 8:
        client.send("Input.dispatchKeyEvent", type="keyUp",
                    code="ShiftLeft", key="Shift", windowsVirtualKeyCode=16, modifiers=2)
    client.send("Input.dispatchKeyEvent", type="keyUp",
                code="ControlLeft", key="Control", windowsVirtualKeyCode=17, modifiers=0)


def type_text(client, text):
    """逐字 `char` 事件（不经过剪贴板；注意它会**累加**到已有内容上）。"""
    for ch in text:
        client.send("Input.dispatchKeyEvent", type="char", text=ch, key=ch)


def set_input_value(client, selector, text):
    """用**原生 value setter + input 事件**一次写全输入框内容。

    `Input.insertText` 会把新内容**累加**到上一次没清掉的内容后面（经验
    L-2026.12.4-4 #4 实测出过 `MpjFullCoverageServiceImplMpjFullCoverage`）。
    原生 setter 直接覆盖，再派发 `input`/`change` 让宿主/框架的监听器收到。
    """
    js = """
    (function(){
      const el = document.querySelector(%s);
      if (!el) return 'no-input';
      const proto = Object.getPrototypeOf(el);
      const desc = Object.getOwnPropertyDescriptor(proto, 'value')
                || Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, 'value');
      if (desc && desc.set) desc.set.call(el, %s); else el.value = %s;
      el.dispatchEvent(new Event('input', { bubbles: true }));
      el.dispatchEvent(new Event('change', { bubbles: true }));
      return 'ok:' + (el.value || '').length;
    })()
    """ % (json.dumps(selector), json.dumps(text), json.dumps(text))
    return client.eval(js)


# ---------------------------------------------------------------------------
# gutter 图标 / 锚点
# ---------------------------------------------------------------------------

ICONS_JS = r"""
(() => {
  const out = [];
  for (const e of document.querySelectorAll('.cm-plugin-gutter-action')) {
    const r = e.getBoundingClientRect();
    if (r.width < 1 || r.height < 1) continue;
    out.push({
      index: out.length,
      title: (e.getAttribute('title') || '').trim(),
      x: Math.round(r.left + r.width / 2),
      y: Math.round(r.top + r.height / 2),
    });
  }
  return JSON.stringify(out);
})()
"""

LINES_JS = r"""
(() => {
  const out = [];
  for (const e of document.querySelectorAll('.cm-line')) {
    const r = e.getBoundingClientRect();
    if (r.height < 5) continue;
    out.push({
      t: (e.innerText || '').replace(/\u00a0/g, ' ').trim().slice(0, 160),
      y: Math.round(r.top + r.height / 2),
    });
  }
  return JSON.stringify(out);
})()
"""


def list_icons(client):
    """返回当前活动编辑器里的 gutter 图标：[{index,title,x,y}]。"""
    return eval_json(client, ICONS_JS, []) or []


def list_lines(client):
    """返回当前活动编辑器所有可见行：[{t,y}]（按 DOM 顺序）。"""
    return eval_json(client, LINES_JS, []) or []


def active_tab(client):
    """当前选中的编辑器页签文本（宿主 `aria-selected=true` 的 `[role=tab]`）。"""
    js = r"""
    (() => {
      const tabs = [...document.querySelectorAll('[role=tab]')];
      const hit = tabs.find((e) => e.getAttribute('aria-selected') === 'true' && e.getBoundingClientRect().width > 8);
      return hit ? (hit.innerText || '').trim() : '';
    })()
    """
    val = client.eval(js)
    return (val or "").strip()


def editor_tabs(client):
    """所有已打开编辑器页签的文本列表（只读）。"""
    js = r"""
    (() => JSON.stringify([...document.querySelectorAll('[role=tab]')]
      .filter((e) => e.getBoundingClientRect().width > 8)
      .map((e) => (e.innerText || '').trim()).filter(Boolean)))()
    """
    return eval_json(client, js, []) or []


def resolve_icon_by_anchor(client, tooltip_sub, anchor_sub, tolerance=40):
    """按「tooltip 子串 + 锚点文本」定位一枚 gutter 图标。

    锚点取包含 `anchor_sub` 的第一行；在同 tooltip 的图标里取 |icon.y - 行y| 最小者，
    并要求落在 `tolerance`（约 1~2 行行距）内，否则视为「锚点旁没有这枚图标」。
    返回 (icon, anchor_y) 或 (None, 原因字符串)。
    """
    icons = list_icons(client)
    if not icons:
        return None, "编辑器里 0 枚 gutter 图标"
    lines = list_lines(client)
    hits = [l for l in lines if anchor_sub in l["t"]]
    if not hits:
        return None, "锚点文本未找到：%r" % anchor_sub
    anchor_y = hits[0]["y"]
    cand = [i for i in icons if tooltip_sub in i["title"]]
    if not cand:
        return None, "没有 tooltip 含 %r 的图标；现有 tooltip：%s" % (
            tooltip_sub, sorted({i["title"] for i in icons}))
    pick = min(cand, key=lambda i: abs(i["y"] - anchor_y))
    if abs(pick["y"] - anchor_y) > tolerance:
        return None, "最近的 %r 图标离锚点 %dpx（>%d），可能定位错行" % (
            tooltip_sub, abs(pick["y"] - anchor_y), tolerance)
    return pick, anchor_y


# ---------------------------------------------------------------------------
# 落盘 / 时间戳
# ---------------------------------------------------------------------------

def timestamp():
    return time.strftime("%Y%m%d-%H%M%S")


def ensure_dir(path):
    os.makedirs(path, exist_ok=True)
    return path
