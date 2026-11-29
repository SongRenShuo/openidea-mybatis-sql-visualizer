# -*- coding: utf-8 -*-
"""log-to-sql：把一段 MyBatis 日志粘进「日志 → SQL」→ 还原出带真实参数的语句。

就位：切到第 2 页签，清空输入与结果。日志文本取 record/demo-log.txt（8 条语句，
含一条 COUNT 与 5 条同模板的按 id 查询，正好演示多语句分组）。
说明：该页签只还原 SQL 文本，耗时/慢查询/N+1 标记在第 1 页签列表（本构建如此），
所以片子里不出现慢查询角标，别在剪辑时硬贴。
循环：结尾依次清空结果与输入，回到开头空态。
"""
import io
import time

import gifkit
from rec import REGION, band_diff, cap, click, focus, tab

OUT = "perf/t4.mp4"
BTN_CONVERT = (1246, 129)
BTN_CLEAR_INPUT = (1309, 129)
BTN_CLEAR_RESULT = (1309, 579)
INPUT_AREA = (1500, 300)
INPUT_PROBE = (1240, 165, 660, 400)
RESULT_PROBE = (1240, 610, 660, 340)


def guard(probe, before, after, label, threshold=1.5):
    d = band_diff(before, after, probe)
    print("guard", label, round(d, 2))
    assert d > threshold, "%s 没有产生画面变化（%.2f）" % (label, d)


def prep():
    focus()
    tab("log2sql", settle=1.4)
    click(BTN_CLEAR_RESULT[0], BTN_CLEAR_RESULT[1], settle=0.4)
    click(BTN_CLEAR_INPUT[0], BTN_CLEAR_INPUT[1], settle=0.6)
    gifkit.move(700, 620, 0.3)
    time.sleep(0.5)


def main():
    log = io.open("demo-log.txt", encoding="utf-8").read()
    prep()
    gifkit.wait_stable(REGION, max_wait=3.0)

    rec = gifkit.Recorder(REGION, OUT)
    rec.start()
    time.sleep(0.4)

    before = cap("_t4_a")
    gifkit.click(INPUT_AREA[0], INPUT_AREA[1], move_dur=0.35, pauses=(0.3, 0.25))
    gifkit.paste(log)
    after = cap("_t4_b")
    guard(INPUT_PROBE, before, after, "paste log")
    time.sleep(0.7)

    before = cap("_t4_c")
    gifkit.click(BTN_CONVERT[0], BTN_CONVERT[1], move_dur=0.4, pauses=(0.25, 2.0))
    after = cap("_t4_d")
    guard(RESULT_PROBE, before, after, "convert")
    gifkit.move(1500, 800, 0.35)
    time.sleep(1.0)

    gifkit.click(BTN_CLEAR_RESULT[0], BTN_CLEAR_RESULT[1], move_dur=0.35, pauses=(0.25, 0.6))
    gifkit.click(BTN_CLEAR_INPUT[0], BTN_CLEAR_INPUT[1], move_dur=0.35, pauses=(0.25, 0.5))
    gifkit.move(700, 620, 0.3)
    time.sleep(0.6)

    frames = rec.stop()
    print("frames", frames)


if __name__ == "__main__":
    main()