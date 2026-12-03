# -*- coding: utf-8 -*-
"""log-capture：点「捕捉」→ demo 应用产生 SQL → 列表出条目，状态行带 pid。

前置：demo 应用已带 agent 启动（17890 在听），日志面板第 1 页签打开。
就位：停掉捕捉、清空列表，回到「未开启 + 空列表」。
循环：结尾停捕捉、清空列表，首尾同态。
"""
import sys
import time
import urllib.request

import gifkit
from rec import REGION, band_diff, cap, focus, tab

sys.path.insert(0, ".")
import cdp  # noqa: E402

OUT = "perf/t5.mp4"
CAPTURE = (1241, 164)          # 页内工具栏第一个图标（捕捉）；iframe 1223,116 + 本地 6,36+12
ROW_PROBE = (1230, 150, 650, 470)
STATUS_PROBE = (1230, 660, 650, 34)
APP = "http://127.0.0.1:8082"


def panel():
    t = next(x for x in cdp.targets() if "log-panel.html" in (x.get("url") or ""))
    return cdp.Client(t["webSocketDebuggerUrl"])


def guard(probe, before, after, label, threshold=1.5):
    d = band_diff(before, after, probe)
    print("guard", label, round(d, 2))
    assert d > threshold, "%s 没有产生画面变化（%.2f）" % (label, d)


def state(c):
    return (
        c.eval("document.getElementById('captureBtn').getAttribute('aria-label')"),
        c.eval("document.getElementById('statusRight').textContent"),
    )


def prep(c):
    focus()
    tab("logs", settle=1.0)
    label, _ = state(c)
    if "停止" in (label or "") or "Stop" in (label or ""):
        c.eval("document.getElementById('captureBtn').click(); 'stop'")
        time.sleep(1.6)
    c.eval("document.getElementById('clearBtn').click(); 'clear'")
    time.sleep(0.8)
    gifkit.move(1500, 800, 0.3)
    time.sleep(0.4)


def main():
    c = panel()
    prep(c)
    print("prep:", state(c))
    gifkit.wait_stable(REGION, max_wait=3.0)

    rec = gifkit.Recorder(REGION, OUT)
    rec.start()
    time.sleep(0.5)

    before = cap("_t5_a")
    gifkit.move(CAPTURE[0], CAPTURE[1], 0.35)
    c.eval("document.getElementById('captureBtn').click(); 'start'")
    # 点完立刻离开，别让「停止捕捉」tooltip 入镜（skill 坑表第 1 条同类）。
    gifkit.move(1500, 800, 0.25)
    time.sleep(1.9)

    for path in ("/mpj/device/one/1", "/mpj/full/joinKinds"):
        try:
            urllib.request.urlopen(APP + path, timeout=10).read()
        except Exception as exc:
            print("http", path, "ERR", exc)
        time.sleep(0.7)

    for _ in range(4):
        c.eval("window.openidea.postMessage(JSON.stringify({op:'capture-poll'})); 'ok'")
        time.sleep(0.5)

    after = cap("_t5_b")
    guard(ROW_PROBE, before, after, "rows")
    print("during:", state(c))
    gifkit.move(1500, 800, 0.35)
    time.sleep(2.0)

    c.eval("document.getElementById('captureBtn').click(); 'stop'")
    time.sleep(1.2)
    c.eval("document.getElementById('clearBtn').click(); 'clear'")
    time.sleep(0.8)
    gifkit.move(1500, 800, 0.3)
    time.sleep(0.6)

    frames = rec.stop()
    print("frames", frames)
    print("final:", state(c))
    c.close()


if __name__ == "__main__":
    main()
