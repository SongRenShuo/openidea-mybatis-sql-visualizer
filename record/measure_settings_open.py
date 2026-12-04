"""Measure the cold-open cost of OpenIDEA's settings window (P16).

The gear in the SQL log panel posts one `settings` op, and the host answers it
with `host::open_settings("sql-log")`. Everything else in that path belongs to
the host, so the number the bug report was filed against is not a plugin
latency but a **window creation** latency: the first click in an IDE process
takes ~16 s until the settings window even exists, every later click is a
focus (14 ms). This script times the first one from the CDP side.

    python record/measure_settings_open.py --label A
    {"label": "A", "cold": true, "target_ms": 203, "nav_ms": 690,
     "readyState": "interactive", "rows": 0, "complete_ms": 2210,
     "total_ms": 3563, "plugin_pages": 8, "rows_final": 19, ...}

Four readings per run, matching the plan's table:

  * `target_ms`   how long until the settings window appears as a CDP target
  * `readyState`  what the window reports once it is navigated to the settings
                  page (`rows` is its `[role=treeitem]` count at that same
                  moment — a fresh target starts as `about:blank`, so its own
                  `complete` says nothing)
  * `total_ms`    until `readyState == complete`, the tree has stopped growing
                  and our pages are in it — the number a user feels

`nav_ms` / `complete_ms` split `total_ms` into "window created" and "page
painted", which is what tells a platform cost from a manifest cost.

`plugin_pages` is the count of this plugin's page nodes in the host's tree —
that is how a `plugin.toml` crop shows up in the reading, so a variant can be
proven to have taken effect instead of assumed.

Cold vs warm: the host builds the settings window once per process and a second
click only focuses it, so a cold reading needs a fresh IDE process. Launch it
with `WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS=--remote-debugging-port=9222`, then
run this once. `--warm` in the same process then gives the control reading
(`focus_ms`: click -> the existing window has the focus). **Never close the
window from here**: `Page.close` leaves the
host believing the window still exists and it stops re-opening (measured), so
the script refuses to run when the window is already there and says to restart
instead. `record/cdp.py` is the transport; this script never launches or kills
the IDE.
"""

from __future__ import annotations

import argparse
import json
import sys
import time

import cdp

POLL = 0.05  # 50 ms, the plan's sampling interval
# The host builds one tree node per declared page, keyed
# `plugins.<plugin-id>.settings:<page-id>` — so this prefix counts exactly the
# pages our `plugin.toml` contributed, which is how a crop proves it took.
PAGE_PREFIX = "plugins.songrenshuo-mybatis-sql-visualizer.settings:"


def _targets():
    """`/json/list`, tolerating a restart in progress (connection refused)."""
    try:
        return cdp.targets()
    except Exception:
        return []


def _pages():
    return [t for t in _targets() if t.get("type") == "page"]


def _attach(target):
    return cdp.Client(target["webSocketDebuggerUrl"])


def wait_for_panel(timeout):
    """The log panel's own webview: the plugin iframe that serves log-panel.html."""
    deadline = time.monotonic() + timeout
    while time.monotonic() < deadline:
        for t in _targets():
            if "log-panel.html" in (t.get("url") or ""):
                return t
        time.sleep(POLL)
    return None


def wait_panel_ready(client, timeout=60.0):
    """Wait until the panel's script has run (it posts `ready` at the end of it).

    `readyState == complete` is the observable proxy: the inline script that
    wires `#settingsBtn` and posts `ready` runs before the load event.
    """
    deadline = time.monotonic() + timeout
    while time.monotonic() < deadline:
        state = client.eval(
            "(function(){return {rs:document.readyState,"
            " btn:!!document.getElementById('settingsBtn')};})()"
        )
        if state and state.get("rs") == "complete" and state.get("btn"):
            return True
        time.sleep(POLL)
    return False


def settings_window():
    """The host's settings window if it already exists, else None.

    Its tree carries this plugin's page nodes (`data-tree-key` starts with
    `plugins.<id>.`), which the project tree in an editor window never does, so
    this distinguishes the settings window from a window titled "OpenIDEA".
    """
    for t in _pages():
        if not (t.get("url") or "").startswith("http://tauri.localhost"):
            continue
        try:
            client = _attach(t)
        except Exception:
            continue
        try:
            hit = client.eval(
                "(function(){return document.querySelectorAll("
                "'[data-tree-key^=\"plugins.\"]').length;})()"
            )
        except Exception:
            hit = 0
        finally:
            client.close()
        if hit:
            return t
    return None


def _window_facts(client):
    """What the settings window reports right now."""
    return client.eval(
        "(function(){return {rs:document.readyState, href:String(location.href),"
        " rows:document.querySelectorAll('[role=treeitem]').length,"
        " pages:document.querySelectorAll('[data-tree-key^=\"%s\"]').length};})()"
        % PAGE_PREFIX
    )


def measure(
    label, panel_timeout=180.0, cold_timeout=120.0, settle_timeout=60.0, settle=10.0
):
    panel = wait_for_panel(panel_timeout)
    if panel is None:
        return {
            "label": label,
            "error": "no log-panel.html target after %d s: open the SQL log tool "
            "window (the gear lives in it), then rerun" % panel_timeout,
        }
    panel_client = _attach(panel)
    if not wait_panel_ready(panel_client):
        panel_client.close()
        return {"label": label, "error": "the log panel never finished loading"}
    # The host is still opening project files right after a restart, so give it
    # the same quiet stretch on every variant before the click — otherwise the
    # readings measure how busy the machine was, not the settings window.
    if settle > 0:
        time.sleep(settle)

    open_window = settings_window()
    if open_window is not None:
        facts = None
        client = _attach(open_window)
        try:
            facts = _window_facts(client)
        finally:
            client.close()
        panel_client.close()
        return {
            "label": label,
            "cold": False,
            "already_open": True,
            "plugin_pages": (facts or {}).get("pages"),
            "rows": (facts or {}).get("rows"),
            "note": "the settings window already exists in this IDE process, so "
            "this click would only focus it; restart the IDE for a cold reading",
        }

    before = {t["id"] for t in _targets()}
    started = time.monotonic()
    clicked_at_unix_ms = int(time.time() * 1000)
    panel_client.eval("document.getElementById('settingsBtn').click()")

    appeared = None
    target_ms = None
    while time.monotonic() - started < cold_timeout:
        for t in _targets():
            if t.get("id") not in before and t.get("type") == "page":
                appeared = t
                target_ms = round((time.monotonic() - started) * 1000)
                break
        if appeared:
            break
        time.sleep(POLL)
    panel_client.close()
    if appeared is None:
        return {
            "label": label,
            "cold": True,
            "error": "no settings window within %d s of the click" % cold_timeout,
        }

    client = _attach(appeared)
    try:
        # A fresh window target shows up as `about:blank` first and is navigated
        # to the host's settings SPA afterwards, so "the window exists" and "the
        # settings page is on screen" are two different moments. Sample both,
        # then wait for the tree to stop growing: `complete` alone fires while
        # the tree is still empty, and a non-empty tree alone can be the host's
        # own rows before our pages are in it.
        nav_ms = None
        nav_facts = None
        complete_ms = None
        total_ms = None
        last_rows = -1
        while time.monotonic() - started < cold_timeout + settle_timeout:
            now = _window_facts(client) or {}
            elapsed = round((time.monotonic() - started) * 1000)
            if nav_ms is None and (now.get("href") or "").startswith("http"):
                nav_ms, nav_facts = elapsed, now
            if nav_ms is not None and complete_ms is None and now.get("rs") == "complete":
                complete_ms = elapsed
            rows = now.get("rows") or 0
            if now.get("rs") == "complete" and (now.get("pages") or 0) > 0 and rows > 0:
                if rows == last_rows:
                    total_ms = elapsed
                    break
                last_rows = rows
            time.sleep(POLL)
        final = _window_facts(client) or {}
    finally:
        client.close()

    first = nav_facts or {}
    return {
        "label": label,
        "cold": True,
        "target_ms": target_ms,
        "nav_ms": nav_ms,
        "readyState": first.get("rs"),
        "rows": first.get("rows"),
        "complete_ms": complete_ms,
        "total_ms": total_ms,
        "plugin_pages": final.get("pages"),
        "rows_final": final.get("rows"),
        "window_url_at_appearance": appeared.get("url"),
        "clicked_at_unix_ms": clicked_at_unix_ms,
        "settle_s": settle,
    }


def measure_warm(label, panel_timeout=180.0, warm_timeout=20.0):
    """The control reading: the window already exists, click the gear again.

    The host builds the settings window once per process, so a second click
    cannot produce a new target to time — it only focuses the window it already
    has. What is left to measure is that focus: `focus_ms` is click ->
    `document.hasFocus()` on the settings window, `ready_ms` is click -> the
    page is `complete` with a tree on screen (usually true before the click, so
    it reads ~0 — that is the point of the control, not a defect).

    To give the click something to do the panel first calls `window.focus()`
    on itself; `defocused` says whether that actually took the focus away. If
    it did not, `focus_ms` is meaningless and is reported as null.
    """
    panel = wait_for_panel(panel_timeout)
    if panel is None:
        return {
            "label": label,
            "warm": True,
            "error": "no log-panel.html target after %d s" % panel_timeout,
        }
    window = settings_window()
    if window is None:
        return {
            "label": label,
            "warm": True,
            "error": "no settings window in this IDE process: run the cold "
            "reading first, then this control in the same process",
        }
    panel_client = _attach(panel)
    client = _attach(window)
    try:
        if not wait_panel_ready(panel_client):
            return {"label": label, "warm": True, "error": "the log panel never finished loading"}
        try:
            panel_client.eval("window.focus()")
        except Exception:
            pass
        time.sleep(0.3)
        focused_before = bool(client.eval("document.hasFocus()"))
        before_facts = _window_facts(client) or {}
        started = time.monotonic()
        clicked_at_unix_ms = int(time.time() * 1000)
        panel_client.eval("document.getElementById('settingsBtn').click()")
        focus_ms = None
        ready_ms = None
        while time.monotonic() - started < warm_timeout:
            elapsed = round((time.monotonic() - started) * 1000)
            if focus_ms is None and client.eval("document.hasFocus()"):
                focus_ms = elapsed
            now = _window_facts(client) or {}
            if (
                ready_ms is None
                and now.get("rs") == "complete"
                and (now.get("rows") or 0) > 0
            ):
                ready_ms = elapsed
            if focus_ms is not None and ready_ms is not None:
                break
            time.sleep(POLL)
        final = _window_facts(client) or {}
    finally:
        client.close()
        panel_client.close()
    return {
        "label": label,
        "warm": True,
        "already_open": True,
        "focused_before_click": focused_before,
        "defocused": not focused_before,
        "focus_ms": focus_ms if not focused_before else None,
        "ready_ms": ready_ms,
        "readyState": final.get("rs"),
        "rows": final.get("rows"),
        "plugin_pages": final.get("pages"),
        "rows_before_click": before_facts.get("rows"),
        "clicked_at_unix_ms": clicked_at_unix_ms,
    }


def main(argv):
    parser = argparse.ArgumentParser(description="cold-open latency of the settings window")
    parser.add_argument("--label", default="A", help="variant name printed with the reading")
    parser.add_argument(
        "--panel-timeout", type=float, default=180.0, help="how long to wait for the log panel"
    )
    parser.add_argument(
        "--settle",
        type=float,
        default=10.0,
        help="quiet seconds between the panel being ready and the click (default 10)",
    )
    parser.add_argument(
        "--warm",
        action="store_true",
        help="control reading: the settings window already exists in this "
        "process, so time the focus instead of a cold creation",
    )
    args = parser.parse_args(argv)
    if args.warm:
        reading = measure_warm(args.label, panel_timeout=args.panel_timeout)
        print(json.dumps(reading, ensure_ascii=False))
        return 0 if "error" not in reading else 2
    reading = measure(args.label, panel_timeout=args.panel_timeout, settle=args.settle)
    print(json.dumps(reading, ensure_ascii=False))
    if "error" in reading:
        return 2
    if reading.get("already_open"):
        return 3
    if reading.get("total_ms") is None:
        return 4
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
