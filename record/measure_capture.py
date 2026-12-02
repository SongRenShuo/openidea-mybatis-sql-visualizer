"""Measure the click-to-feedback latency of the SQL log panel's capture button.

Run this against a live IDE whose plugin view is open (it is the panel owner,
not a recorder: it drives no other window and takes no screenshots).

    python record/measure_capture.py            # one reading, then exit
    python record/measure_capture.py --repeat 5 # five readings, print each

What it measures is the number the bug report was filed against: the panel's
own `performance.now()` at `click()` on `#captureBtn`, and the same clock at the
first frame in which the button's `aria-label` changed (the optimizer's pending
label, "Connecting…", or the state's own label, whichever lands first). Both
readings come from one `requestAnimationFrame` loop inside the page, so no
harness overhead is included.

The lane W17 acceptance targets are:

  * visual feedback     <= 100 ms  (the page's optimistic pending label)
  * waiting, no agent   <= 400 ms  (the dial is gated by a 300 ms port probe)
  * connected, agent up <= 400 ms

`record/cdp.py` is the transport: it attaches to a running Chromium DevTools
endpoint. This script never launches the IDE.
"""

from __future__ import annotations

import argparse
import json
import sys
import time

import cdp

# One evaluation: click, then poll the DOM until the label changes. The whole
# measurement happens inside the page so that a round-trip on the CDP socket
# cannot be mistaken for the panel's own latency.
MEASURE_JS = r"""
(() => {
  const btn = document.getElementById('captureBtn');
  if (!btn) { return { error: 'no #captureBtn: the SQL log panel is not open' }; }
  const before = btn.getAttribute('aria-label') || '';
  const started = performance.now();
  btn.click();
  const pending = btn.getAttribute('aria-label') || '';
  const pendingAt = performance.now() - started;
  return new Promise((resolve) => {
    const tick = () => {
      const now = btn.getAttribute('aria-label') || '';
      if (now !== before) { resolve({ before, pending, pendingMs: Math.round(pendingAt), firstChangeMs: Math.round(performance.now() - started), label: now }); return; }
      if (performance.now() - started > 10000) { resolve({ before, pending, pendingMs: Math.round(pendingAt), firstChangeMs: null, label: now, error: 'no label change within 10 s' }); return; }
      requestAnimationFrame(tick);
    };
    requestAnimationFrame(tick);
  });
})()
"""


def _evaluator(client):
    """`record/cdp.py`'s Client exposes one eval entry point; find it."""
    for name in ("evaluate", "eval", "call", "send", "command"):
        fn = getattr(client, name, None)
        if callable(fn):
            return fn
    raise SystemExit("record/cdp.py: no evaluation entry point on Client (see fix below)")


def measure() -> dict:
    client = cdp.attach("page")
    # `awaitPromise`: the snippet resolves a Promise; CDP needs to be told.
    evaluate = _evaluator(client)
    try:
        raw = evaluate(MEASURE_JS, awaitPromise=True)
    except TypeError:
        raw = evaluate(MEASURE_JS)
    if isinstance(raw, dict) and "result" in raw:
        value = raw["result"].get("result", raw["result"])
        raw = value.get("value", value)
    if isinstance(raw, str):
        raw = json.loads(raw)
    if not isinstance(raw, dict):
        raise SystemExit(f"unexpected CDP answer: {raw!r}")
    return raw


def main(argv: list[str]) -> int:
    parser = argparse.ArgumentParser(description="click-to-feedback latency of the capture button")
    parser.add_argument("--repeat", type=int, default=1, help="how many readings (default 1)")
    args = parser.parse_args(argv)
    for attempt in range(1, args.repeat + 1):
        reading = measure()
        if "error" in reading:
            print(f"#{attempt}: {reading['error']}")
            return 2
        print(
            f"#{attempt}: pending {reading['pendingMs']} ms ({reading['pending']!r})"
            f" | first label change {reading['firstChangeMs']} ms ({reading['label']!r})"
        )
        # Let the panel settle before the next click (the button flips to Stop).
        if attempt < args.repeat:
            time.sleep(3)
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
