# -*- coding: utf-8 -*-
"""check-sql：无 WHERE 的 UPDATE 会被标成「性能建议 1 条（严重 1）」，补上条件后消失。

素材说明（与计划的偏差，已在计划变更记录里登记）：本构建里独立的 `check-sql` 命令
只挂在项目视图右键子菜单上，结果写进只读的「输出」页签且不自动弹出；预览面板底部
没有检查按钮。所以这条片子录的是**面板内的风险信号**：同一句 SQL 去掉/补上 WHERE，
严重级别在预览面板里出现与消失——同样是真实的渲染结果，且不用离开面板。
循环：结尾把 WHERE 删回去再解析一次，回到与开头一致的画面（A → B → A）。
"""
import time

import gifkit
from rec import REGION, band_diff, cap, click, focus, tab

OUT = "perf/t6.mp4"
BTN_PARSE = (1717, 129)
BTN_CLEAR = (1829, 129)
INPUT_AREA = (1500, 300)
ADVICE_PROBE = (1600, 500, 320, 22)

UNBOUNDED = "UPDATE user SET status = 0"
BOUNDED = "UPDATE user SET status = 0 WHERE id = 1"


def guard(before, after, label, threshold=1.5):
    d = band_diff(before, after, ADVICE_PROBE)
    print("guard", label, round(d, 2))
    assert d > threshold, "%s 没有产生画面变化（%.2f）" % (label, d)


def fill(sql):
    click(INPUT_AREA[0], INPUT_AREA[1], settle=0.25)
    import pyautogui
    pyautogui.hotkey("ctrl", "a")
    time.sleep(0.15)
    gifkit.paste(sql)
    time.sleep(0.4)


def prep():
    focus()
    tab("preview", settle=1.3)
    click(BTN_CLEAR[0], BTN_CLEAR[1], settle=0.4)
    fill(UNBOUNDED)
    click(BTN_PARSE[0], BTN_PARSE[1], settle=1.8)
    gifkit.move(1500, 800, 0.3)
    time.sleep(0.5)


def main():
    prep()
    gifkit.wait_stable(REGION, max_wait=3.0)

    rec = gifkit.Recorder(REGION, OUT)
    rec.start()
    time.sleep(0.4)

    # ① 补上 WHERE → 建议消失
    before = cap("_t6_a")
    fill(BOUNDED)
    click(BTN_PARSE[0], BTN_PARSE[1], settle=1.7)
    after = cap("_t6_b")
    guard(before, after, "bounded")

    # ② 删掉 WHERE → 建议回来（回到开头画面）
    fill(UNBOUNDED)
    click(BTN_PARSE[0], BTN_PARSE[1], settle=1.7)
    gifkit.move(1500, 800, 0.3)
    time.sleep(0.8)

    frames = rec.stop()
    print("frames", frames)


if __name__ == "__main__":
    main()