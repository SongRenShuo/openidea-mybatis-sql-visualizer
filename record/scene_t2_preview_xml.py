# -*- coding: utf-8 -*-
"""preview-xml：mapper XML 语句行的预览图标 → 弹出 SQL → 取消/勾选 if 条件，SQL 随之增减。

就位：打开 mybatis-plus-demo 的 RoleMapper.xml（`selectByIncludeFragment` 在 16 行，
`insertBatch` 在 27 行，两处都有预览图标），取靠上那个。
说明：`<if test="keyword != null ...">` 在预览里是可勾选的动态条件，取消勾选后
WHERE 整段消失，重新勾选又回来——真实的渲染变化，不是摆拍。
循环：结尾 Esc 关掉对话框，回到 XML，与开头同态。
"""
import time

import gifkit
from rec import REGION, band_diff, cap, close_dialog, find_icons, focus, open_file

OUT = "perf/t2.mp4"
SQL_PROBE = (820, 290, 600, 420)
CB_X, CB_Y = 525, 356          # 第一条动态条件复选框（XML 语句只有一条）


def guard(before, after, label, threshold=1.5):
    d = band_diff(before, after, SQL_PROBE)
    print("guard", label, round(d, 2))
    assert d > threshold, "%s 没有产生画面变化（%.2f）" % (label, d)


def prep():
    focus()
    close_dialog(0.8)
    open_file("mybatis-plus-demo/RoleMapper.xml")
    time.sleep(0.9)
    p = cap("_t2_prep")
    icons = [i for i in find_icons(p) if i["kind"] == "preview"]
    print("preview icons", icons)
    assert icons, "语句行没有预览图标"
    return icons[0]


def main():
    icon = prep()
    gifkit.move(700, 620, 0.3)
    time.sleep(0.5)
    gifkit.wait_stable(REGION, max_wait=3.0)

    rec = gifkit.Recorder(REGION, OUT)
    rec.start()
    time.sleep(0.4)

    before = cap("_t2_a")
    gifkit.click(icon["x"], icon["y"], move_dur=0.5, pauses=(0.3, 2.2))
    after = cap("_t2_b")
    guard(before, after, "open dialog")

    # 取消 if 条件 → WHERE 消失
    before = cap("_t2_c")
    gifkit.click(CB_X, CB_Y, move_dur=0.45, pauses=(0.3, 1.1))
    after = cap("_t2_d")
    guard(before, after, "uncheck if")

    # 重新勾选 → WHERE 回来
    before = cap("_t2_e")
    gifkit.click(CB_X, CB_Y, move_dur=0.45, pauses=(0.3, 1.1))
    after = cap("_t2_f")
    guard(before, after, "recheck if")

    import pyautogui
    pyautogui.press("escape")
    time.sleep(0.9)
    gifkit.move(700, 620, 0.35)
    time.sleep(0.5)

    frames = rec.stop()
    print("frames", frames)


if __name__ == "__main__":
    main()