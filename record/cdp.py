"""Drive OpenIDEA's WebView2 over the Chrome DevTools Protocol.

OpenIDEA is a Tauri app: every window and every plugin page is a WebView2, so a
DevTools endpoint gives what IntelliJ's robot-server gave — a live tree you can
query and click — without pixel anchors. It is off by default; relaunch with

    WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS=--remote-debugging-port=9222

and the endpoint appears at http://127.0.0.1:9222. Targets:

* `page`   -> http://tauri.localhost/          the IDE shell (menus, panels)
* `iframe` -> http://openidea-plugin.localhost/<id>/...  a plugin's own page

Usage:
    import cdp
    for t in cdp.targets(): print(t['type'], t['title'])
    page = cdp.attach('page')
    page.eval("document.title")
    page.click_text("Preview SQL")
    page.shot("preview")
"""

import json
import time
import urllib.request

PORT = 9222
BASE = "http://127.0.0.1:%d" % PORT


def _get(path):
    with urllib.request.urlopen(BASE + path, timeout=5) as resp:
        return json.loads(resp.read().decode("utf-8"))


def targets():
    """Every debuggable target, newest first."""
    return _get("/json/list")


def pick(kind):
    """The target whose `type` is `kind` (or whose url contains it)."""
    for t in targets():
        if t.get("type") == kind:
            return t
    for t in targets():
        if kind in (t.get("url") or ""):
            return t
    raise SystemExit("no %s target; open a window first" % kind)


class Client:
    def __init__(self, ws_url):
        from websockets.sync.client import connect

        self.ws = connect(ws_url, max_size=64 * 1024 * 1024)
        self.next_id = 0

    def send(self, method, **params):
        self.next_id += 1
        self.ws.send(json.dumps({"id": self.next_id, "method": method, "params": params}))
        while True:
            msg = json.loads(self.ws.recv())
            if msg.get("id") == self.next_id:
                if "error" in msg:
                    raise RuntimeError("%s: %s" % (method, msg["error"]))
                return msg.get("result", {})

    def eval(self, expression, await_promise=True):
        res = self.send(
            "Runtime.evaluate",
            expression=expression,
            returnByValue=True,
            awaitPromise=await_promise,
        )
        return res.get("result", {}).get("value")

    def shot(self, name, full=True):
        """Screenshot the target; returns the file path."""
        kwargs = {"format": "png"}
        if full:
            metrics = self.send("Page.getLayoutMetrics")
            size = metrics.get("cssContentSize") or metrics.get("contentSize") or {}
            kwargs.update(
                captureBeyondViewport=True,
                clip={
                    "x": 0,
                    "y": 0,
                    "width": size.get("width", 1280),
                    "height": size.get("height", 800),
                    "scale": 1,
                },
            )
        data = self.send("Page.captureScreenshot", **kwargs)["data"]
        import base64
        import os

        path = os.path.join("shots", "_%s.png" % name)
        os.makedirs("shots", exist_ok=True)
        with open(path, "wb") as fh:
            fh.write(base64.b64decode(data))
        return path

    def click_text(self, text, tag="*", nth=0, settle=0.8):
        """Click the nth element of `tag` whose trimmed text equals/contains `text`."""
        js = """
        (function(){
          const want = %s, tag = %s, nth = %d;
          const all = [...document.querySelectorAll(tag)].filter(function(el){
            const t = (el.innerText || el.textContent || '').trim();
            return t === want || t.indexOf(want) >= 0;
          }).filter(function(el){
            const r = el.getBoundingClientRect();
            return r.width > 0 && r.height > 0;
          });
          const el = all[nth];
          if (!el) return 'no-match:' + all.length;
          el.scrollIntoView({block:'center'});
          el.click();
          return 'clicked:' + (el.tagName || '');
        })()
        """ % (
            json.dumps(text),
            json.dumps(tag),
            nth,
        )
        out = self.eval(js)
        time.sleep(settle)
        return out

    def close(self):
        try:
            self.ws.close()
        except Exception:
            pass


def attach(kind="page"):
    return Client(pick(kind)["webSocketDebuggerUrl"])


if __name__ == "__main__":
    for t in targets():
        print(t.get("type"), "|", (t.get("title") or "")[:70], "|", (t.get("url") or "")[:90])
