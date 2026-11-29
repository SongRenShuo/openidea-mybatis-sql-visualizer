# -*- coding: utf-8 -*-
"""OpenIDEA 录制标定常量与复用件（首次录制 2026-11-30 实测）。

所有屏幕坐标都是物理像素（mss/pyautogui 同坐标系）。
数值来源见 record/BASELINE.md，改构图（工具窗宽度 / IDE 缩放 / 字体 / 窗口布局）后整表作废。
"""
import time

import numpy as np
import PIL.Image
import pyautogui

from locate import ensure_foreground, windows
from shot import shot

# --- 构图 ---
REGION = (0, 0, 1920, 1032)   # 外框 (-8,-8,1928,1040) 四边内缩 8 → 宽高偶数
TW_LEFT = 1208                # 工具窗左边界

# --- 工具窗页签（点击 y=100；活动页签蓝线在 y=110）---
TAB_Y = 100
TABS = {"logs": 1262, "log2sql": 1342, "sql2java": 1435, "history": 1513, "preview": 1585}

# --- 编辑器 ---
EDITOR_X = 700                # 正文点击列（避开 gutter）
LINE_PITCH = 22.0             # 行距（Java 与 XML 一致，实测 22px）
GUTTER_X = 404                # 插件图标列（nav 红鸟 / 预览绿紫放大镜同列）

# --- 预览对话框（900×600，宿主画在主窗内，不是独立 OS 窗口）---
DLG_CHECKBOX_X = 525          # 动态条件复选框列
DLG_PARAM_X = 727             # 参数输入框列
DLG_PARAM_DY = 67             # 第 1 个参数行 = 最后一个复选框行 + 67
DLG_FOOTER_Y = 801            # 底部按钮行
DLG_BTN = {"execute": 1115, "copy": 1194, "copy_close": 1292, "cancel": 1376}

# --- Go to File ---
GOFILE_FIRST_ROW = 282        # 结果首行中心 y（弹窗固定在编辑区上方）


def find_ide():
    """返回当前 IDE 主窗 (hwnd, rect)；没有工程窗时回退到欢迎窗。"""
    fallback = None
    for hwnd, pid, title, rect in windows():
        if title.startswith("mybatis-plus-sql-visualizer-demo"):
            return hwnd, rect
        if title == "OpenIDEA" and fallback is None:
            fallback = (hwnd, rect)
    return fallback


def focus():
    hwnd, _ = find_ide()
    ensure_foreground(hwnd)
    return hwnd


def cap(name):
    p = "shots/_%s.png" % name
    shot(REGION, p)
    return p


def _arr(p):
    return np.asarray(PIL.Image.open(p).convert("RGB")).astype(int)


def find_icons(p=None, x0=392, x1=420, y0=100, y1=960, kinds=("nav", "preview")):
    """在截图中找 gutter 图标，返回 [{'y','x','kind'}] 按 y 排序。

    nav：黑色鸟 + 红色头（R 明显高于 G）；preview：绿 #4FB477 折角 + 紫 #B48EFF 放大镜。
    """
    if p is None:
        p = cap("_icons")
    a = _arr(p)
    sub = a[y0:y1, x0:x1]
    R, G, B = sub[:, :, 0], sub[:, :, 1], sub[:, :, 2]
    nav = (R - G > 25) & (R > 60) & (R > B + 10)   # 排除紫色放大镜（紫 B>R）
    prev = ((G - R > 25) & (G - B > 15) & (G > 90)) | ((B - G > 25) & (R > 90) & (B > 120))
    mask = np.zeros_like(nav)
    if "nav" in kinds:
        mask |= nav
    if "preview" in kinds:
        mask |= prev
    ys, xs = np.where(mask)
    if len(ys) == 0:
        return []
    out, cur = [], []
    for y in sorted(set(ys)):
        if cur and y - cur[-1] > 6:
            out.append(cur)
            cur = []
        cur.append(y)
    if cur:
        out.append(cur)
    res = []
    for grp in out:
        if len(grp) < 3:
            continue
        m = (ys >= grp[0]) & (ys <= grp[-1])
        if not m.any():
            continue
        kind = "preview" if prev[ys[m], xs[m]].sum() > nav[ys[m], xs[m]].sum() else "nav"
        res.append({"y": int(y0 + (grp[0] + grp[-1]) // 2),
                    "x": int(x0 + xs[m].mean()), "kind": kind})
    return res


def find_checkboxes(p=None, x0=515, x1=545, y0=280, y1=440):
    """预览对话框左栏的蓝色动态条件复选框 → [{'y','x'}]，按 y 排序。"""
    if p is None:
        p = cap("_cb")
    a = _arr(p)
    sub = a[y0:y1, x0:x1]
    R, G, B = sub[:, :, 0], sub[:, :, 1], sub[:, :, 2]
    mask = (B - R > 45) & (B > 110) & (G > 70) & (G < 160)
    ys, xs = np.where(mask)
    if len(ys) == 0:
        return []
    out, cur = [], []
    for y in sorted(set(ys)):
        if cur and y - cur[-1] > 3:
            out.append(cur)
            cur = []
        cur.append(y)
    if cur:
        out.append(cur)
    res = []
    for grp in out:
        if len(grp) < 6:
            continue
        m = (ys >= grp[0]) & (ys <= grp[-1])
        res.append({"y": int(y0 + (grp[0] + grp[-1]) // 2),
                    "x": int(x0 + xs[m].mean())})
    return res


def click(x, y, settle=1.2, twice=False):
    """点击并等待；twice=True 时同点连点两次（首次点击可能只用来取焦）。"""
    pyautogui.click(x, y)
    time.sleep(settle if not twice else 0.45)
    if twice:
        pyautogui.click(x, y)
        time.sleep(settle)


def tab(name, settle=1.2):
    click(TABS[name], TAB_Y, settle)


def open_file(query, settle=2.5):
    """Ctrl+Shift+N → 粘贴查询 → Enter 打开结果首行。

    `query` 用**带路径段**的写法（如 `mybatis-plus-demo/UserServiceImpl`）：
    只写简单类名时 demo 工程里同名类有五六份，索引顺序不保证命中目标模块。
    Enter 用 keyDown/keyUp（`pyautogui.press('enter')` 在 JBR 上会被吞）。
    """
    from gifkit import paste
    focus()
    pyautogui.hotkey("ctrl", "shift", "n")
    time.sleep(1.4)
    pyautogui.hotkey("ctrl", "a")
    time.sleep(0.15)
    paste(query)
    time.sleep(1.7)
    pyautogui.keyDown("return")
    time.sleep(0.08)
    pyautogui.keyUp("return")
    time.sleep(settle)
    return cap("_after_open")


def goto_line(n, settle=1.0):
    """Ctrl+G → 输入行号 → Enter（光带式「转到行列」小窗）。"""
    pyautogui.hotkey("ctrl", "g")
    time.sleep(0.8)
    pyautogui.hotkey("ctrl", "a")
    time.sleep(0.15)
    pyautogui.write(str(n), interval=0.05)
    time.sleep(0.4)
    pyautogui.keyDown("return")
    time.sleep(0.08)
    pyautogui.keyUp("return")
    time.sleep(settle)


def close_dialog(settle=1.0):
    """预览对话框（宿主 overlay）用 Esc 关；它的 × 用合成点击点不动。"""
    pyautogui.press("escape")
    time.sleep(settle)


def window_title():
    import ctypes
    hwnd, _ = find_ide()
    n = ctypes.windll.user32.GetWindowTextLengthW(hwnd)
    buf = ctypes.create_unicode_buffer(n + 1)
    ctypes.windll.user32.GetWindowTextW(hwnd, buf, n + 1)
    return buf.value


def band_diff(p1, p2, region=None):
    """两帧差异（16x16 分块均值最大值），用于验收「有没有变化」。"""
    a = np.asarray(PIL.Image.open(p1).convert("RGB")).astype(np.int16)
    b = np.asarray(PIL.Image.open(p2).convert("RGB")).astype(np.int16)
    if region:
        l, t, w, h = region
        a = a[t:t + h, l:l + w]
        b = b[t:t + h, l:l + w]
    d = np.abs(a - b)
    gh, gw = d.shape[0] // 16, d.shape[1] // 16
    blocks = d[:gh * 16, :gw * 16].reshape(gh, 16, gw, 16, 3)
    return float(blocks.mean(axis=(1, 3, 4)).max())