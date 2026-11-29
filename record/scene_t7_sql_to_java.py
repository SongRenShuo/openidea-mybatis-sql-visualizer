# -*- coding: utf-8 -*-
"""sql-to-java：一条单表 SELECT → 生成 MyBatis-Plus Wrapper 链。

就位：切到第 3 页签（SQL → Java），清空上次的输入与结果。
流程：粘贴 SELECT → 填实体类名（必填 User）→ 点「转换」→ 右侧出 Lambda 链 →
依次清空结果与输入，回到开头状态（首尾同态）。
说明：本版固定生成 Lambda 链，形态下拉与调用类/返回类型只作提示，所以不摆弄下拉。
"""
import time

import gifkit
from rec import REGION, band_diff, cap, click, focus, tab

OUT = "perf/t7.mp4"
SQL = "SELECT id, username, email FROM user WHERE status = 1 AND age >= 18"

BTN_CONVERT = (1246, 129)
BTN_CLEAR_INPUT = (1309, 129)
BTN_CLEAR_RESULT = (1277, 579)
FIELD_ENTITY = (1500, 181)
INPUT_AREA = (1500, 300)
RESULT_PROBE = (1240, 590, 620, 300)


def guard(before, after, label, threshold=1.5):
    d = band_diff(before, after, RESULT_PROBE)
    print("guard", label, round(d, 2))
    assert d > threshold, "%s 没有产生画面变化（%.2f）" % (label, d)


def prep():
    focus()
    tab("sql2java", settle=1.4)
    click(BTN_CLEAR_RESULT[0], BTN_CLEAR_RESULT[1], settle=0.4)
    click(BTN_CLEAR_INPUT[0], BTN_CLEAR_INPUT[1], settle=0.6)
    gifkit.move(700, 620, 0.3)
    time.sleep(0.5)


def main():
    prep()
    gifkit.wait_stable(REGION, max_wait=3.0)

    rec = gifkit.Recorder(REGION, OUT)
    rec.start()
    time.sleep(0.4)

    gifkit.click(INPUT_AREA[0], INPUT_AREA[1], move_dur=0.35, pauses=(0.3, 0.25))
    gifkit.paste(SQL)
    time.sleep(0.7)

    gifkit.click(FIELD_ENTITY[0], FIELD_ENTITY[1], move_dur=0.35, pauses=(0.25, 0.25))
    gifkit.paste("User")
    time.sleep(0.6)

    before = cap("_t7_a")
    gifkit.click(BTN_CONVERT[0], BTN_CONVERT[1], move_dur=0.4, pauses=(0.25, 1.8))
    after = cap("_t7_b")
    guard(before, after, "convert")
    gifkit.move(1500, 800, 0.35)      # 别停在按钮上（会出 tooltip 入镜）
    time.sleep(0.9)

    gifkit.click(BTN_CLEAR_RESULT[0], BTN_CLEAR_RESULT[1], move_dur=0.35, pauses=(0.25, 0.6))
    gifkit.click(BTN_CLEAR_INPUT[0], BTN_CLEAR_INPUT[1], move_dur=0.35, pauses=(0.25, 0.5))
    gifkit.move(700, 620, 0.3)
    time.sleep(0.6)

    frames = rec.stop()
    print("frames", frames)


if __name__ == "__main__":
    main()