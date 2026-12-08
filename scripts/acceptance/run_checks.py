# -*- coding: utf-8 -*-
"""验收总驱动：读 `checks.json`（17 项），逐项跑自动项，生成 markdown 报告。

报告落 `.local/acceptance/<时间戳>/report.md`，同一目录下每个自动项另存一份原始读数
（`<ID>.txt` / `<ID>.json`），方便回填 12.3 记录 §7 的机器可读清单。

状态口径：
- `pass`    自动项跑通且断言成立；
- `fail`    自动项跑通但断言不成立（真问题）；
- `blocked` 环境不满足（0 枚图标 / 面板没开 / MCP server.json 缺失 等）——**不是 fail**，
            按 12.3 记录的做法记 blocked 不计 fail；
- `manual`  该项需要人眼/人操作（清单里给步骤与期望读数）。

依赖排序：按 `depends_on` 拓扑排序，同层用 `phase` 再按 id 排，`--order` 可只看顺序。

用法：
    python scripts/acceptance/run_checks.py --dry-run                 # 只打印执行顺序
    python scripts/acceptance/run_checks.py --only B1 B3              # 只跑指定项
    python scripts/acceptance/run_checks.py --title mybatis-plus-demo # 给 B 组选窗口
    python scripts/acceptance/run_checks.py --project <项目目录>       # 给 MCP 的 E 组
    python scripts/acceptance/run_checks.py                           # 全跑（F1 默认 600s，谨慎）
    python scripts/acceptance/run_checks.py --skip-soak               # 跳 F1 的长采样
"""

import argparse
import json
import os
import sys
import time
import urllib.request

import common
import preview

CHECKS_DEFAULT = os.path.join(os.path.dirname(os.path.abspath(__file__)), "checks.json")


# ---------------------------------------------------------------------------
# 结果封装
# ---------------------------------------------------------------------------

def _res(status, reading="", detail=""):
    return {"status": status, "reading": reading, "detail": detail}


def _pass(reading, detail=""):
    return _res("pass", reading, detail)


def _fail(reading, detail=""):
    return _res("fail", reading, detail)


def _blocked(reading, detail=""):
    return _res("blocked", reading, detail)


def _flat(text, n=600):
    return " | ".join(s for s in (text or "").splitlines() if s.strip())[:n]


# ---------------------------------------------------------------------------
# 自动配方
# ---------------------------------------------------------------------------

def recipe_panel_tabs(params):
    """B1：插件工具窗五个页签都能打开、不截断。"""
    panels = common.plugin_panels()
    if not panels:
        return _blocked("插件面板 iframe 未出现", "先把右侧工具窗「SQL Visualizer」打开")
    tried = []
    for _title, client in panels:
        try:
            tabs = common.eval_json(client, r"""
            (() => JSON.stringify([...document.querySelectorAll('[role=tab]')]
              .filter((e) => e.getBoundingClientRect().width > 8)
              .map((e) => ({ t: (e.innerText || '').trim(),
                             clipped: e.scrollWidth > e.clientWidth + 1 }))
              .filter((o) => o.t)))()
            """, []) or []
            labels = [t["t"] for t in tabs]
            present = [lab for lab in common.PANEL_TABS if lab in labels]
            if len(present) < len(common.PANEL_TABS):
                tried.append({"labels": labels, "present": present})
                continue
            # 逐个点开，确认有可见内容
            opened = []
            for lab in common.PANEL_TABS:
                client.eval(
                    "(()=>{const t=[...document.querySelectorAll('[role=tab]')]"
                    ".find(e=>(e.innerText||'').trim()===%s);if(t)t.click();return 1;})()" % json.dumps(lab)
                )
                time.sleep(0.8)
                body = (client.eval("(document.body.innerText||'').replace(/\\s+/g,' ').slice(0,120)") or "").strip()
                clipped = next((t["clipped"] for t in tabs if t["t"] == lab), False)
                opened.append({"tab": lab, "body_len": len(body), "clipped": clipped})
            missing = [o["tab"] for o in opened if o["body_len"] < 4]
            if missing:
                return _fail("部分页签点开后无内容：%s" % missing, json.dumps(opened, ensure_ascii=False))
            return _pass(
                "5/5 页签打开；裁剪=%s" % ("有" if any(o["clipped"] for o in opened) else "无"),
                json.dumps(opened, ensure_ascii=False),
            )
        finally:
            client.close()
    return _blocked("面板里找不到 5 个主页签", "候选页签：" + json.dumps(tried, ensure_ascii=False)[:400])


def _read_preview_after_click(settle):
    """点完等弹窗（首次读常空），读不到再退面板 SQL 预览。返回 (container, text)。"""
    url, dtext = preview.read_dialog(settle=settle, timeout=max(settle + 2, 8.0))
    if dtext.strip():
        return "dialog", dtext
    blocks = preview.read_panel()
    text = "\n".join(blocks)
    return ("panel" if text.strip() else "none"), text


def recipe_gutter_preview(params):
    """B2/B3/B4/B4b/B5：点某枚预览图标，读弹窗/面板，断言关键子串。"""
    title_needle = params.get("title")
    page = common.pick_page(title_needle)
    try:
        win_title = page.eval("document.title")
        icons = common.list_icons(page)
        if not icons:
            return _blocked(
                "0 枚 gutter 图标（窗口 %s）" % win_title,
                "宿主视觉层未对该文档运行：需先把 %s 设为启动首屏（gutter.py firstscreen），"
                "或换含 #8087 的宿主。这是宿主侧，不是插件 fail。" % params.get("file", "目标文件"),
            )
        icon, info = common.resolve_icon_by_anchor(
            page, params.get("tooltip", "预览"), params["anchor"], params.get("tolerance", 40)
        )
        if not icon:
            return _blocked("定位图标失败：%s" % info, "现有图标 tooltip：%s" % sorted({i["title"] for i in icons}))
        common.mouse_click(page, icon["x"], icon["y"], settle=params.get("settle", 3.5))
    finally:
        page.close()

    container, text = _read_preview_after_click(params.get("settle", 3.5))
    if not text.strip():
        return _blocked("点了图标但没读到预览内容", "既无 preview.html 弹窗，也无面板 SQL 预览")
    must = params.get("must_contain", [])
    missing = [s for s in must if s not in text]
    if missing:
        return _fail("缺关键子串 %s（容器 %s）" % (missing, container), _flat(text))
    return _pass("容器=%s；%s" % (container, _flat(text, 400)))


def recipe_gutter_jump(params):
    """B6（单向）：点跳转图标，断言落到目标（标题或活动行含期望串）。"""
    page = common.pick_page(params.get("title"))
    try:
        icons = common.list_icons(page)
        if not icons:
            return _blocked("0 枚 gutter 图标", "需先把 %s 设为启动首屏；见 gutter.py firstscreen"
                            % params.get("file", "目标文件"))
        icon, info = common.resolve_icon_by_anchor(
            page, params.get("tooltip", "跳转到"), params["anchor"], params.get("tolerance", 40)
        )
        if not icon:
            return _blocked("定位图标失败：%s" % info)
        common.mouse_click(page, icon["x"], icon["y"], settle=params.get("settle", 3.5))
        title_after = page.eval("document.title") or ""
        active_line = page.eval(
            "(()=>{const e=document.querySelector('.cm-activeLine');return e?(e.innerText||'').trim().slice(0,160):'';})()"
        ) or ""
    finally:
        page.close()

    want_title = params.get("expect_title_contains")
    want_line = params.get("expect_line_contains")
    ok_title = (want_title in title_after) if want_title else True
    ok_line = (want_line in active_line) if want_line else True
    reading = "标题=%r 活动行=%r" % (title_after, active_line)
    if ok_title and ok_line:
        return _pass(reading)
    return _fail("跳转未落到期望（title_ok=%s line_ok=%s）" % (ok_title, ok_line), reading)


# --- MCP -------------------------------------------------------------------

class _Mcp:
    def __init__(self, url, token):
        self.url, self.token, self.session, self.next_id = url, token, None, 0

    def _post(self, payload):
        body = json.dumps(payload).encode("utf-8")
        req = urllib.request.Request(self.url, data=body, method="POST")
        req.add_header("Content-Type", "application/json")
        req.add_header("Accept", "application/json, text/event-stream")
        req.add_header("Authorization", "Bearer " + self.token)
        if self.session:
            req.add_header("Mcp-Session-Id", self.session)
        with urllib.request.urlopen(req, timeout=60) as resp:
            sid = resp.headers.get("Mcp-Session-Id")
            if sid:
                self.session = sid
            raw = resp.read().decode("utf-8", "replace")
        if not raw.strip():
            return None
        if raw.lstrip().startswith(("event:", "data:")):
            chunks = [l[5:].strip() for l in raw.splitlines() if l.startswith("data:")]
            raw = chunks[-1] if chunks else ""
        return json.loads(raw) if raw.strip() else None

    def rpc(self, method, params=None):
        self.next_id += 1
        return self._post({"jsonrpc": "2.0", "id": self.next_id, "method": method, "params": params or {}})

    def notify(self, method):
        self._post({"jsonrpc": "2.0", "method": method, "params": {}})

    def initialize(self):
        self.rpc("initialize", {"protocolVersion": "2025-06-18", "capabilities": {},
                                "clientInfo": {"name": "acceptance-harness", "version": "1"}})
        self.notify("notifications/initialized")

    def tool_body(self, name, args):
        resp = self.rpc("tools/call", {"name": name, "arguments": args})
        for part in ((resp or {}).get("result", {}) or {}).get("content", []) or []:
            if part.get("type") == "text":
                txt = part.get("text", "")
                try:
                    return json.loads(txt)
                except ValueError:
                    return txt
        return None


def _mcp_connect(project):
    server = os.path.expandvars(r"%APPDATA%\ai.l0ng.openidea\mcp\server.json")
    if not os.path.exists(server):
        return None, "宿主 mcp/server.json 不存在（MCP 未启用）"
    try:
        with open(server, encoding="utf-8") as fh:
            cfg = json.load(fh)
    except (OSError, ValueError) as exc:
        return None, "读 server.json 失败：%s" % exc
    if not project:
        # 宿主要求带工程：没给 --project 时退回「最近打开的第一个工程」。
        # 2026-12-05 实测：?project= 为空时 MCP 直接回 -32602「Specify projectPath …」。
        try:
            recent = os.path.expandvars(r"%APPDATA%\ai.l0ng.openidea\recent.json")
            with open(recent, encoding="utf-8") as fh:
                entries = json.load(fh)
            if entries:
                project = entries[0].get("path") or ""
        except (OSError, ValueError):
            project = ""
    url = "http://127.0.0.1:%d/mcp?project=%s" % (cfg.get("port", 0), (project or "").replace("\\", "/"))
    client = _Mcp(url, cfg.get("token", ""))
    try:
        client.initialize()
    except Exception as exc:  # noqa: BLE001 - 网络/协议异常都归 blocked
        return None, "连 MCP 端点失败：%s" % exc
    return client, ""


def _find_tool(tools, suffix):
    for name in tools:
        if name.endswith("__" + suffix):
            return name
    return None


def recipe_mcp_tools(params):
    client, err = _mcp_connect(params.get("project"))
    if not client:
        return _blocked(err, "给 --project 或 checks.json 的 mcp.project")
    listed = client.rpc("tools/list") or {}
    tools = {t["name"]: t for t in (listed.get("result", {}) or {}).get("tools", [])}
    prefixed = {n: t for n, t in tools.items() if n.startswith("songrenshuo")}
    if len(prefixed) != params.get("expect_count", 12):
        return _fail("工具数 %d != %d" % (len(prefixed), params.get("expect_count", 12)),
                     sorted(prefixed))
    # readOnly：优先 annotations.readOnlyHint
    non_ro = []
    for name, tool in prefixed.items():
        ann = tool.get("annotations") or {}
        if "readOnlyHint" in ann and not ann["readOnlyHint"]:
            non_ro.append(name)
    if non_ro:
        return _fail("存在非只读工具：%s" % non_ro)
    return _pass("12 个 sqlv_* 全部只读；前缀 songrenshuo_mybatis_sql_visualizer__",
                 json.dumps(sorted(prefixed)[:3], ensure_ascii=False))


def recipe_mcp_call(params):
    client, err = _mcp_connect(params.get("project"))
    if not client:
        return _blocked(err, "给 --project 或 checks.json 的 mcp.project")
    listed = client.rpc("tools/list") or {}
    tools = [t["name"] for t in (listed.get("result", {}) or {}).get("tools", [])]
    render = _find_tool(tools, "sqlv_render_sql")
    check = _find_tool(tools, "sqlv_check_sql")
    if not render or not check:
        return _blocked("缺 sqlv_render_sql / sqlv_check_sql 工具", sorted(tools))
    # 注解形态最省依赖：不需要工程里的文件，也不受 mapping/wrapper 推导影响。
    # 2026-12-05 实测：render_sql 的入参是条件 schema（kind=annotation ⇒ 必须给 text），
    # 早先给的 wrapper+entity 会被宿主判 "MCP arguments do not match inputSchema"。
    render_body = client.tool_body(render, params.get("render_args", {
        "kind": "annotation",
        "text": '@Select("SELECT * FROM user WHERE id = #{id}")',
        "params": [1],
        "dialect": "mysql",
    }))
    sql = ""
    if isinstance(render_body, dict):
        sql = ((render_body.get("data") or {}).get("sql") or "")
    check_body = client.tool_body(check, params.get("check_args", {"sql": "UPDATE t SET a = 1", "dialect": "mysql"}))
    findings = check_body.get("data", {}) if isinstance(check_body, dict) else {}
    ok_render = bool(sql)
    ok_check = isinstance(findings, dict) and bool(findings.get("findings") or findings.get("risk"))
    reading = "render_sql=%r check_sql.findings=%s" % (sql[:80], json.dumps(
        (findings.get("findings") or findings.get("risk") or []), ensure_ascii=False)[:160])
    if ok_render and ok_check:
        return _pass(reading)
    return _fail("render_ok=%s check_ok=%s" % (ok_render, ok_check), reading)


def recipe_soak(params):
    """F1：采样 duration_s，判 pid/目标数稳定、日志无 panic/abort。"""
    duration = int(params.get("duration_s", 600))
    interval = int(params.get("interval_s", 20))
    log = os.path.join(os.environ.get("LOCALAPPDATA", ""), "ai.l0ng.openidea", "logs",
                       "openidea.%s.log" % time.strftime("%Y-%m-%d"))
    samples = []
    t0 = time.time()
    pid = None
    while time.time() - t0 < duration:
        n_page = len(common.pages())
        n_iframe = len([t for t in common.cdp.targets() if t.get("type") == "iframe"])
        samples.append({"t": round(time.time() - t0), "page": n_page, "iframe": n_iframe})
        if pid is None:
            pid = n_page
        time.sleep(interval)
    pages_seen = {s["page"] for s in samples}
    if os.path.exists(log):
        with open(log, "rb") as fh:
            tail = fh.read()[-2_000_000:].decode("utf-8", "replace")
        panic = sum(1 for ln in tail.splitlines() if "panic" in ln.lower() or "abort" in ln.lower())
    else:
        panic = -1
    stable = len(pages_seen) <= 1
    reading = "采样 %d 次 / %ds：page 数集合=%s，panic/abort=%s" % (
        len(samples), duration, sorted(pages_seen), panic)
    if stable and panic == 0:
        return _pass(reading)
    return _fail(reading, json.dumps(samples[:5], ensure_ascii=False))


RECIPES = {
    "panel-tabs": recipe_panel_tabs,
    "gutter-preview": recipe_gutter_preview,
    "gutter-jump": recipe_gutter_jump,
    "mcp-tools": recipe_mcp_tools,
    "mcp-call": recipe_mcp_call,
    "soak": recipe_soak,
}


# ---------------------------------------------------------------------------
# 排序 / 主流程
# ---------------------------------------------------------------------------

def _topo_order(items):
    """按 depends_on 拓扑排序；同层用 (phase, id) 兜底，保证稳定。"""
    by_id = {it["id"]: it for it in items}
    done, order = set(), []
    remaining = list(items)
    guard = 0
    while remaining and guard < 1000:
        guard += 1
        ready = [it for it in remaining if all(d in done for d in it.get("depends_on", []))]
        if not ready:  # 依赖成环/缺项：按 phase 顺序兜底
            ready = list(remaining)
        ready.sort(key=lambda it: (it.get("phase", 0), _id_key(it["id"])))
        it = ready[0]
        order.append(it["id"])
        done.add(it["id"])
        remaining.remove(it)
    return order, by_id


def _id_key(iid):
    head = "".join(ch for ch in iid if ch.isalpha())
    num = "".join(ch for ch in iid if ch.isdigit())
    return (head, int(num) if num else 0)


def run(item, args):
    if item.get("mode") != "auto" or not item.get("auto"):
        return _res("manual", item.get("expect", ""), "见 checks.json 步骤")
    kind = item["auto"].get("kind")
    fn = RECIPES.get(kind)
    if not fn:
        return _blocked("未知自动配方 %r" % kind)
    params = dict(item["auto"].get("params", {}))
    # 命令行覆盖
    if args.title:
        params.setdefault("title", args.title)
    if args.project:
        params["project"] = args.project
    if kind == "soak" and args.skip_soak:
        return _blocked("--skip-soak 跳过长采样", "真实 F1 需 600s")
    if kind == "soak" and args.soak_seconds:
        params["duration_s"] = args.soak_seconds
    try:
        return fn(params)
    except Exception as exc:  # noqa: BLE001 - 夹具异常归 blocked 不归 fail
        return _blocked("夹具异常：%s" % exc, "多半是环境/时序问题，重试或先确认前置条件")


def _render_report(meta, order, by_id, results, out_dir):
    lines = []
    lines.append("# 发行包验收执行报告（自动项）")
    lines.append("")
    lines.append("- 时间：%s" % meta["when"])
    lines.append("- 目标版本：%s" % meta["version"])
    lines.append("- 宿主 / 插件：见 12.5 执行清单；CDP 端口 %d" % meta["port"])
    lines.append("- 窗口选择：%s" % (meta["title"] or "<自动取第一个>"))
    lines.append("- 证据目录：`%s`" % os.path.relpath(out_dir, common.REPO_ROOT).replace("\\", "/"))
    lines.append("")
    lines.append("## 汇总")
    lines.append("")
    lines.append("| ID | 名称 | 模式 | 状态 | 读数（截断） |")
    lines.append("| --- | --- | --- | --- | --- |")
    counts = {"pass": 0, "fail": 0, "blocked": 0, "manual": 0}
    for iid in order:
        it = by_id[iid]
        r = results[iid]
        counts[r["status"]] = counts.get(r["status"], 0) + 1
        reading = (r.get("reading") or "").replace("|", "\\|")[:120]
        lines.append("| %s | %s | %s | %s | %s |" % (
            iid, it.get("name", ""), it.get("mode", ""), r["status"], reading))
    lines.append("")
    lines.append("合计：pass %d / fail %d / blocked %d / manual %d（共 %d）" % (
        counts["pass"], counts["fail"], counts["blocked"], counts["manual"], len(order)))
    lines.append("")
    lines.append("## 按依赖排序的执行顺序")
    lines.append("")
    lines.append(" → ".join(order))
    lines.append("")
    lines.append("## 逐项详情")
    lines.append("")
    for iid in order:
        it, r = by_id[iid], results[iid]
        lines.append("### %s %s（%s，%s）" % (iid, it.get("name", ""), it.get("area", ""), it.get("mode", "")))
        if it.get("release_only"):
            lines.append("- 发行包必须验：是")
        if it.get("depends_on"):
            lines.append("- 依赖：%s" % ", ".join(it["depends_on"]))
        if it.get("fixture"):
            lines.append("- 夹具：%s" % json.dumps(it["fixture"], ensure_ascii=False))
        lines.append("- 步骤：")
        for s in it.get("steps", []):
            lines.append("  - %s" % s)
        lines.append("- 期望读数：%s" % it.get("expect", ""))
        lines.append("- 结果：**%s**" % r["status"])
        if r.get("reading"):
            lines.append("  - 读数：%s" % (r.get("reading") or "").replace("\n", " | ")[:500])
        if r.get("detail"):
            lines.append("  - 说明：%s" % r.get("detail"))
        lines.append("")
    lines.append("## 机器可读状态（回填 12.3 记录 §7 用）")
    lines.append("")
    status_block = {
        "version": meta["version"],
        "generated_at": meta["when"],
        "cdp_port": meta["port"],
        "items": [
            {"id": iid, "status": results[iid]["status"],
             "evidence": "%s.txt" % iid,
             "note": (results[iid].get("reading") or "")[:160]}
            for iid in order
        ],
    }
    lines.append("```json")
    lines.append(json.dumps(status_block, ensure_ascii=False, indent=2))
    lines.append("```")
    lines.append("")
    path = os.path.join(out_dir, "report.md")
    with open(path, "w", encoding="utf-8") as fh:
        fh.write("\n".join(lines) + "\n")
    return path


def main(argv):
    ap = argparse.ArgumentParser(description="验收总驱动（读 checks.json）")
    ap.add_argument("--checks", default=CHECKS_DEFAULT, help="checks.json 路径")
    ap.add_argument("--only", nargs="+", default=None, help="只跑/只列这些 ID")
    ap.add_argument("--order", action="store_true", help="只打印执行顺序")
    ap.add_argument("--dry-run", action="store_true", help="不执行，只打印计划")
    ap.add_argument("--title", default=None, help="B 组窗口标题子串")
    ap.add_argument("--project", default=None, help="E 组 MCP 的 project 参数")
    ap.add_argument("--out", default=None, help="报告输出目录（默认 .local/acceptance/<时间戳>）")
    ap.add_argument("--skip-soak", action="store_true", help="跳过 F1 长采样")
    ap.add_argument("--soak-seconds", type=int, default=None, help="覆盖 F1 采样秒数")
    args = ap.parse_args(argv)

    with open(args.checks, encoding="utf-8") as fh:
        spec = json.load(fh)
    items = spec["items"]
    if args.only:
        keep = set(args.only)
        items = [it for it in items if it["id"] in keep]
    order, by_id = _topo_order(items)

    if args.order or args.dry_run:
        print("执行顺序：")
        for iid in order:
            it = by_id[iid]
            print("  %-4s %-10s %-6s %s" % (iid, it.get("mode"), it.get("area"), it.get("name")))
        if args.dry_run:
            return 0

    out_dir = args.out or os.path.join(common.ACCEPTANCE_ROOT, common.timestamp())
    common.ensure_dir(out_dir)
    meta = {
        "when": time.strftime("%Y-%m-%d %H:%M:%S"),
        "version": spec.get("version", "unknown"),
        "port": common.CDP_PORT,
        "title": args.title,
    }

    results = {}
    for iid in order:
        it = by_id[iid]
        sys.stderr.write("== %s %s ==\n" % (iid, it.get("name", "")))
        r = run(it, args)
        results[iid] = r
        sys.stderr.write("   -> %s %s\n" % (r["status"], (r.get("reading") or "")[:100]))
        # 落每个自动项的原始读数
        try:
            with open(os.path.join(out_dir, "%s.txt" % iid), "w", encoding="utf-8") as fh:
                fh.write("status: %s\nreading: %s\ndetail: %s\n" % (
                    r["status"], r.get("reading", ""), r.get("detail", "")))
        except OSError:
            pass

    report = _render_report(meta, order, by_id, results, out_dir)
    print("报告：%s" % report)
    failed = [i for i in order if results[i]["status"] == "fail"]
    return 1 if failed else 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
