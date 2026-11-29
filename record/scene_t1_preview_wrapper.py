# -*- coding: utf-8 -*-
"""preview-wrapper：Wrapper 链根的 gutter 图标 → 预览出 SQL → 取消一个动态条件 → 填一个参数值。

就位：打开 mybatis-plus-demo 的 UserServiceImpl，Ctrl+G 跳到链根方法（35 行），
取露出预览图标的对里靠下那个（方法声明行）。
说明：条件与参数在预览期都按静态近似展开，取消勾选会让对应 AND 条件消失，
填参数会把 `?` 换成带引号的字面量——两处都是真实渲染变化，不是摆拍。
循环：结尾 Esc 关掉对话框，回到代码，与开头同态。
"""
import time

import gifkit
from rec import (DLG_CHECKBOX_X, DLG_PARAM_X, REGION, band_diff, cap, close_dialog,
                 find_icons, focus, goto_line, open_file)

OUT = "perf/t1.mp4"
SQL_PROBE = (820, 290, 600, 420)   # 对话框右侧 SQL 面板，用来验证「真的变了」


def guard(before, after, label, threshold=1.5):
    d = band_diff(before, after, SQL_PROBE)
    print("guard", label, round(d, 2))
    assert d > threshold, "%s 没有产生画面变化（%.2f）" % (label, d)


def prep():
    focus()
    close_dialog(0.8)
    open_file("mybatis-plus-demo/UserServiceImpl")
    goto_line(35)
    time.sleep(0.8)
    p = cap("_t1_prep")
    icons = [i for i in find_icons(p) if i["kind"] == "preview"]
    print("preview icons", icons)
    assert len(icons) >= 2, "链根没有预览图标"
    # 同一文件 52 行还有一条 setEntity 链：只取第一对（35 行链根）里的靠下那个
    return icons[1]


def main():
    icon = prep()
    gifkit.move(700, 400, 0.3)
    time.sleep(0.5)
    gifkit.wait_stable(REGION, max_wait=3.0)

    rec = gifkit.Recorder(REGION, OUT)
    rec.start()
    time.sleep(0.4)

    # ① 点预览图标 → 对话框出 SQL
    before = cap("_t1_a")
    gifkit.click(icon["x"], icon["y"], move_dur=0.5, pauses=(0.3, 2.2))
    after = cap("_t1_b")
    guard(before, after, "open dialog")

    # ② 取消「status = ?」这条动态条件 → WHERE 里少一行
    before = cap("_t1_c")
    gifkit.click(DLG_CHECKBOX_X, 360, move_dur=0.45, pauses=(0.3, 0.9))
    after = cap("_t1_d")
    guard(before, after, "uncheck status")

    # ③ 给第一个参数填值 → `?` 变成 'alice'
    gifkit.click(DLG_PARAM_X, 446, move_dur=0.4, pauses=(0.25, 0.3))
    before = cap("_t1_e")
    gifkit.paste("alice")
    time.sleep(1.0)
    after = cap("_t1_f")
    guard(before, after, "fill param")

    # ④ Esc 关对话框 → 回到代码（首尾同态）
    gifkit.pyautogui.press("escape")
    time.sleep(0.9)
    gifkit.move(700, 400, 0.35)
    time.sleep(0.6)

    frames = rec.stop()
    print("frames", frames)


if __name__ == "__main__":
    main()