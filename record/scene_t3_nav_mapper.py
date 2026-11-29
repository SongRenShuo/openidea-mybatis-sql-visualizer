# -*- coding: utf-8 -*-
"""nav-mapper：Mapper 接口方法 ↔ XML 语句的双向跳转。

就位：打开 mybatis-plus-demo 的 RoleMapper.java，等图标渲染稳定后取中间那个跳转图标
（三个图标依次是：接口声明 14 行、selectByIncludeFragment 19 行、insertBatch 24 行）。
第一跳用 gutter 图标（Java → XML 语句），第二跳用光标处的 Ctrl+B（XML 语句 → 接口方法）。
门禁：两跳都以窗口标题里的文件名变化为准，不看光标位置。
循环：首尾都在 RoleMapper.java 同一方法上。
"""
import time

import pyautogui
import gifkit
from rec import REGION, cap, close_dialog, find_icons, focus, open_file, window_title

OUT = "perf/t3.mp4"


def prep():
    focus()
    close_dialog(0.8)
    open_file("mybatis-plus-demo/RoleMapper.java")
    time.sleep(1.2)          # 图标是异步渲染的：过早截图会拿到抖动中的位置
    p = cap("_t3_prep")
    icons = [i for i in find_icons(p, kinds=("nav",))]
    print("nav icons", icons)
    assert len(icons) == 3, "跳转图标数量不对：%r" % (icons,)
    return icons[1]


def main():
    icon = prep()
    gifkit.move(700, 620, 0.3)
    time.sleep(0.5)
    gifkit.wait_stable(REGION, max_wait=3.0)

    rec = gifkit.Recorder(REGION, OUT)
    rec.start()
    time.sleep(0.4)

    # ① gutter 跳转图标 → XML 语句
    before = window_title()
    gifkit.click(icon["x"], icon["y"], move_dur=0.5, pauses=(0.3, 1.6))
    after = window_title()
    print("hop1", before, "->", after)
    assert after.endswith(".xml"), "第一跳没有进 XML（%s）" % after

    # ② 光标已落在语句 id 上，Ctrl+B 回接口方法
    gifkit.pyautogui.hotkey("ctrl", "b")
    time.sleep(1.6)
    back = window_title()
    print("hop2 ->", back)
    assert back.endswith(".java"), "第二跳没有回到 Java（%s）" % back

    gifkit.move(700, 620, 0.4)
    time.sleep(0.7)

    frames = rec.stop()
    print("frames", frames)


if __name__ == "__main__":
    main()