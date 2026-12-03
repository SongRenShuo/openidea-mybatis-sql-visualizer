"""Sample OpenIDEA's responsiveness from process start (measurement only).

Two probes, one per "side" of the host:

  A  panel round trip -- inside `web/log-panel.html` we post `{op:"page"}` over
     `window.openidea.postMessage` and time the host's `{op:"state"}` push with
     the page's own `performance.now()`. That is one host command: IPC in, state
     built, IPC out. No product code is touched; the probe only adds an
     `onMessage` callback (the platform binding is frozen and single-slot, so
     the page's own callback is replaced -- harmless here, the panel is the
     probe's only job and every run starts from a fresh IDE process).

  B  MCP round trip -- an external MCP client calls `sqlv_check_sql` (pure
     classification, read-only, no file IO) over the host's MCP endpoint and
     times the HTTP round trip.

Every sample also reports what the host was doing: the log lines since the last
sample (`index snapshot: written`, `startup_to_initialize_ms`, mvn `build:`).

    python record/measure_peak.py --duration 300 --interval 5 --label run1

Writes one JSON object per line to `--out`, and prints a one-line summary per
sample so a long run can be watched live.
"""

from __future__ import annotations

import argparse
import json
import os
import re
import subprocess
import sys
import time
import urllib.request
from datetime import datetime, timezone

from websockets.sync.client import connect

CDP_BASE = "http://127.0.0.1:9222"
MCP_SERVER = os.path.expandvars(r"%APPDATA%\ai.l0ng.openidea\mcp\server.json")
LOG_DIR = os.path.expandvars(r"%LOCALAPPDATA%\ai.l0ng.openidea\logs")
PANEL_MARK = "log-panel.html"

# Probe A: one host round trip, timed in the page. The `page` op only asks for
# a state push, so the number is host latency with no plugin work behind it.
PROBE_A_JS = r"""
new Promise(function (resolve) {
  var done = false;
  var t0 = performance.now();
  function finish(value) { if (done) return; done = true; resolve(value); }
  try {
    window.openidea.onMessage(function (raw) {
      var op = '?';
      try { op = JSON.parse(raw).op; } catch (e) {}
      finish({ ms: Math.round(performance.now() - t0), op: op, len: String(raw).length });
    });
    window.openidea.postMessage(JSON.stringify({ op: 'page' }));
  } catch (e) {
    finish({ error: String(e) });
  }
  setTimeout(function () { finish({ ms: null, error: 'no-state-10s' }); }, 10000);
})
"""


# --------------------------------------------------------------------------- #
# transport
# --------------------------------------------------------------------------- #
def http_json(url, timeout=5.0):
    with urllib.request.urlopen(url, timeout=timeout) as resp:
        return json.loads(resp.read().decode("utf-8"))


def targets():
    try:
        return http_json(CDP_BASE + "/json/list")
    except Exception:
        return []


class Cdp:
    """One CDP socket with a per-receive timeout, so a wedged renderer is a
    reading ("no answer in N s") rather than a hang."""

    def __init__(self, ws_url):
        self.ws = connect(ws_url, max_size=64 * 1024 * 1024, open_timeout=5)
        self.next_id = 0

    def eval(self, expression, timeout=12.0):
        self.next_id += 1
        self.ws.send(
            json.dumps(
                {
                    "id": self.next_id,
                    "method": "Runtime.evaluate",
                    "params": {
                        "expression": expression,
                        "returnByValue": True,
                        "awaitPromise": True,
                    },
                }
            )
        )
        deadline = time.monotonic() + timeout
        while True:
            left = deadline - time.monotonic()
            if left <= 0:
                raise TimeoutError("cdp eval: no answer in %.1fs" % timeout)
            msg = json.loads(self.ws.recv(timeout=left))
            if msg.get("id") != self.next_id:
                continue
            if "error" in msg:
                raise RuntimeError(str(msg["error"])[:200])
            return msg.get("result", {}).get("result", {}).get("value")

    def close(self):
        try:
            self.ws.close()
        except Exception:
            pass


# --------------------------------------------------------------------------- #
# probe A -- panel round trip
# --------------------------------------------------------------------------- #
_panel = {"ws": None, "tried_open": 0}


def panel_target():
    for t in targets():
        if PANEL_MARK in (t.get("url") or ""):
            return t
    return None


def ensure_panel():
    """Open the SQL Visualizer tool window once if no panel page exists.

    The host restores windows, not necessarily the tool window, so a fresh
    process may start without one. One click on the right-rail stripe button is
    the smallest action that creates it; the moment it happens is reported with
    the sample so a reader can see it was a one-off, not part of the probe.
    """
    if panel_target() is not None:
        return "already-open"
    if _panel["tried_open"] >= 2:
        return "gave-up"
    _panel["tried_open"] += 1
    for t in targets():
        if t.get("type") != "page":
            continue
        try:
            c = Cdp(t["webSocketDebuggerUrl"])
        except Exception:
            continue
        try:
            out = c.eval(
                "(function(){var b=[...document.querySelectorAll('button')]"
                ".find(function(e){return (e.getAttribute('aria-label')||'')==='SQL Visualizer';});"
                "if(!b) return 'no-button'; b.click(); return 'clicked';})()",
                timeout=8.0,
            )
        except Exception as exc:
            out = "error:%s" % str(exc)[:60]
        finally:
            c.close()
        if out == "clicked":
            return "clicked"
    return "not-found"


def probe_a():
    t = panel_target()
    if t is None:
        return {"skipped": "no-panel"}
    try:
        if _panel["ws"] is None:
            _panel["ws"] = Cdp(t["webSocketDebuggerUrl"])
        out = _panel["ws"].eval(PROBE_A_JS, timeout=13.0)
        return out if isinstance(out, dict) else {"error": "unexpected:%r" % (out,)}
    except Exception as exc:
        # A dead socket is the common case after the host restarts; drop it so
        # the next sample reconnects.
        if _panel["ws"] is not None:
            _panel["ws"].close()
        _panel["ws"] = None
        return {"error": str(exc)[:120]}


# --------------------------------------------------------------------------- #
# probe B -- MCP round trip
# --------------------------------------------------------------------------- #
class Mcp:
    def __init__(self, project):
        with open(MCP_SERVER, encoding="utf-8") as fh:
            cfg = json.load(fh)
        self.url = "http://127.0.0.1:%d/mcp?project=%s" % (cfg["port"], project)
        self.token = cfg["token"]
        self.session = None
        self.next_id = 0

    def _post(self, payload, timeout=15.0):
        body = json.dumps(payload).encode("utf-8")
        req = urllib.request.Request(self.url, data=body, method="POST")
        req.add_header("Content-Type", "application/json")
        req.add_header("Accept", "application/json, text/event-stream")
        req.add_header("Authorization", "Bearer " + self.token)
        if self.session:
            req.add_header("Mcp-Session-Id", self.session)
        with urllib.request.urlopen(req, timeout=timeout) as resp:
            sid = resp.headers.get("Mcp-Session-Id")
            if sid:
                self.session = sid
            raw = resp.read().decode("utf-8", "replace")
        if not raw.strip():
            return None
        if raw.lstrip().startswith("event:") or raw.lstrip().startswith("data:"):
            chunks = [l[5:].strip() for l in raw.splitlines() if l.startswith("data:")]
            raw = chunks[-1] if chunks else ""
        return json.loads(raw) if raw.strip() else None

    def rpc(self, method, params=None, timeout=15.0):
        self.next_id += 1
        return self._post(
            {"jsonrpc": "2.0", "id": self.next_id, "method": method, "params": params or {}},
            timeout=timeout,
        )

    def initialize(self):
        self.rpc(
            "initialize",
            {
                "protocolVersion": "2025-06-18",
                "capabilities": {},
                "clientInfo": {"name": "startup-peak-probe", "version": "1"},
            },
        )
        self._post({"jsonrpc": "2.0", "method": "notifications/initialized", "params": {}})

    def call(self, name, arguments, timeout=15.0):
        return self.rpc("tools/call", {"name": name, "arguments": arguments}, timeout=timeout)


def probe_b(mcp):
    started = time.monotonic()
    try:
        if mcp.session is None:
            mcp.initialize()
        # The host namespaces plugin tools by plugin id, so the plugin's
        # `sqlv_check_sql` arrives as `<plugin-id>__sqlv_check_sql`.
        name = "songrenshuo_mybatis_sql_visualizer__sqlv_check_sql"
        resp = mcp.call(name, {"sql": "SELECT * FROM t WHERE id = 1"})
        ms = round((time.monotonic() - started) * 1000)
        result = (resp or {}).get("result") or {}
        ok = bool(result) and not result.get("isError")
        return {"ms": ms, "ok": ok, "error": None if ok else json.dumps(resp, ensure_ascii=False)[:120]}
    except Exception as exc:
        ms = round((time.monotonic() - started) * 1000)
        mcp.session = None
        return {"ms": ms, "ok": False, "error": str(exc)[:120]}


# --------------------------------------------------------------------------- #
# host activity -- the log tail
# --------------------------------------------------------------------------- #
SNAP = re.compile(r"index snapshot: written in ([\d.]+)s")
SCAN = re.compile(r"index scan completed scope=\"(\w+)\" files=(\d+)")
JDTLS = re.compile(r"language server initialized .*startup_to_initialize_ms=(\d+)")
BUILD = re.compile(r"build: .*mvn.*?\(in (.+?)\)$")
OPENED = re.compile(r"project: opened (.+?) in window (\S+) in (\d+) ms")
STARTUP = re.compile(r"index startup completed mode=\"(\w+)\".*elapsed_ms=(\d+)")


class LogTail:
    def __init__(self):
        self.offset = 0
        self.path = None

    def _today(self):
        return os.path.join(LOG_DIR, "openidea.%s.log" % time.strftime("%Y-%m-%d"))

    def drain(self):
        """Every marker line written since the previous call."""
        path = self._today()
        if self.path != path:
            self.path = path
            self.offset = 0
        if not os.path.exists(path):
            return []
        with open(path, "r", encoding="utf-8", errors="replace") as fh:
            fh.seek(self.offset)
            chunk = fh.read()
            self.offset = fh.tell()
        out = []
        for line in chunk.splitlines():
            stamp = line[:24]
            if m := SNAP.search(line):
                out.append({"kind": "snapshot", "ts": stamp, "sec": float(m.group(1))})
            elif m := SCAN.search(line):
                out.append({"kind": "scan", "ts": stamp, "scope": m.group(1), "files": int(m.group(2))})
            elif m := JDTLS.search(line):
                out.append({"kind": "jdtls", "ts": stamp, "init_ms": int(m.group(1))})
            elif m := BUILD.search(line):
                out.append({"kind": "build", "ts": stamp, "project": m.group(1)})
            elif m := OPENED.search(line):
                out.append({"kind": "project", "ts": stamp, "project": m.group(1), "ms": int(m.group(3))})
            elif m := STARTUP.search(line):
                out.append({"kind": "index-startup", "ts": stamp, "mode": m.group(1), "elapsed_ms": int(m.group(2))})
        return out


# --------------------------------------------------------------------------- #
# t0 -- the moment the process started
# --------------------------------------------------------------------------- #
def process_start_epoch():
    """`openidea.exe`'s own start time, from PowerShell (1 s resolution)."""
    ps = (
        "$p=Get-Process openidea -ErrorAction SilentlyContinue | Select-Object -First 1;"
        "if($p){[int64]([DateTimeOffset]$p.StartTime).ToUnixTimeMilliseconds()}else{''}"
    )
    out = subprocess.run(
        ["powershell", "-NoProfile", "-Command", ps],
        capture_output=True,
        text=True,
        timeout=30,
    ).stdout.strip()
    if not out:
        return None
    return int(out) / 1000.0


def main(argv):
    ap = argparse.ArgumentParser(description="sample host responsiveness from process start")
    ap.add_argument("--duration", type=float, default=300.0)
    ap.add_argument("--interval", type=float, default=5.0)
    ap.add_argument("--label", default="run")
    ap.add_argument("--out", default=None)
    ap.add_argument("--project", default=os.environ.get("OPENIDEA_PROJECT") or os.path.dirname(os.path.dirname(os.path.abspath(__file__))))
    # `--t0 now` measures "from here", which is what a smoke test wants; the
    # cold-start runs leave it at the default and align to the process start.
    ap.add_argument("--t0", default="process", help="'process' (default), 'now', or an epoch second")
    args = ap.parse_args(argv)

    out_path = args.out or os.path.abspath("%s.jsonl" % args.label)
    t0 = process_start_epoch() if args.t0 == "process" else (time.time() if args.t0 == "now" else float(args.t0))
    if t0 is None:
        print("no openidea.exe running", flush=True)
        return 2
    mcp = Mcp(args.project)
    tail = LogTail()
    tail.drain()  # discard whatever was there before this run

    print("t0=%s label=%s duration=%ss" % (datetime.fromtimestamp(t0), args.label, args.duration), flush=True)
    with open(out_path, "w", encoding="utf-8") as fh:
        deadline = t0 + args.duration
        while True:
            now = time.time()
            t = round(now - t0, 1)
            if t > args.duration:
                break
            panel_note = ensure_panel() if t >= 10 else "waiting"
            a = probe_a()
            b = probe_b(mcp)
            marks = tail.drain()
            rec = {
                "label": args.label,
                "t": t,
                "wall": datetime.fromtimestamp(now).strftime("%H:%M:%S"),
                "a_ms": a.get("ms"),
                "a_note": a.get("error") or a.get("skipped") or a.get("op"),
                "b_ms": b.get("ms"),
                "b_ok": b.get("ok"),
                "b_note": b.get("error"),
                "panel": panel_note,
                "marks": marks,
            }
            fh.write(json.dumps(rec, ensure_ascii=False) + "\n")
            fh.flush()
            print(
                "t=%6.1fs A=%s B=%s%s marks=%s"
                % (
                    t,
                    ("%dms" % a["ms"]) if a.get("ms") is not None else "-",
                    ("%dms" % b["ms"]) if b.get("ms") is not None else "-",
                    "" if b.get("ok") else "(!)",
                    ",".join(m["kind"] for m in marks) or "-",
                ),
                flush=True,
            )
            # Sleep until the next 5 s grid mark, so samples stay comparable
            # even when a probe took a while.
            nxt = t0 + (int(t / args.interval) + 1) * args.interval
            time.sleep(max(0.0, nxt - time.time()))
    if _panel["ws"] is not None:
        _panel["ws"].close()
    print("wrote %s" % out_path, flush=True)
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
