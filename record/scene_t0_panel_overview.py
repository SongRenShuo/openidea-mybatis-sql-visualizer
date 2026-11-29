# -*- coding: utf-8 -*-
"""panel-overview：工具窗五个页签依次切换（README 首图 / 结构总览）。

就位：先给第 2 页签做一次「日志 → SQL」、第 5 页签做一次解析，
让巡览经过的页面里都有内容，而不是五个空态。
循环：结尾点回第 1 个页签，首尾同态。
"""
import io
import time

import gifkit
from rec import REGION, TABS, TAB_Y, cap, click, focus, tab

OUT = "perf/t0.mp4"

BTN_CONVERT = (1246, 129)      # 页内工具栏第一个图标（转换 / 解析预览）
L2S_INPUT = (1500, 300)
L2S_CLEAR_RESULT = (1309, 579)
PREVIEW_INPUT = (1500, 300)
PREVIEW_PARSE = (1728, 129)


def prep():
    focus()
    # 第 2 页签：粘日志并转换
    tab("log2sql", settle=1.2)
    click(BTN_CONVERT[0], BTN_CONVERT[1], settle=0.2)   # 万一转换按钮语义不同也无害
    log = io.open("demo-log.txt", encoding="utf-8").read()
    click(L2S_INPUT[0], L2S_INPUT[1], settle=0.3)
    gifkit.paste(log)
    time.sleep(0.4)
    click(BTN_CONVERT[0], BTN_CONVERT[1], settle=1.6)

    # 第 5 页签：粘一条 SELECT 并解析
    tab("preview", settle=1.2)
    click(PREVIEW_INPUT[0], PREVIEW_INPUT[1], settle=0.3)
    gifkit.paste("SELECT id, username, email FROM user WHERE status = ? ORDER BY id DESC")
    time.sleep(0.4)
    click(PREVIEW_PARSE[0], PREVIEW_PARSE[1], settle=1.8)

    tab("logs", settle=1.0)
    gifkit.move(1500, 800, 0.3)
    time.sleep(0.6)


def main():
    prep()
    gifkit.wait_stable(REGION, max_wait=3.5)

    rec = gifkit.Recorder(REGION, OUT)
    rec.start()
    time.sleep(0.5)

    for name in ("log2sql", "sql2java", "history", "preview"):
        gifkit.click(TABS[name], TAB_Y, move_dur=0.55, pauses=(0.35, 0.8))

    gifkit.click(TABS["logs"], TAB_Y, move_dur=0.55, pauses=(0.35, 0.9))
    gifkit.move(1500, 800, 0.3)
    time.sleep(0.6)

    frames = rec.stop()
    print("frames", frames)


if __name__ == "__main__":
    main()