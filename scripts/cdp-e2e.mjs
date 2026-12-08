#!/usr/bin/env node
/**
 * cdp-e2e.mjs — one command that proves the packaged plugin actually works
 * inside a real OpenIDEA, using WebView2's DevTools protocol (port 9222).
 *
 * Why this exists: `cargo test` and the web contract checks are blind to the
 * seam between host and plugin — a protocol rename, a package page that never
 * re-renders, a capability that was never granted all pass CI and fail on a
 * user's machine. The seam is only observable in the running IDE, and the IDE
 * exposes its webviews over CDP.
 *
 * Two modes:
 *   node scripts/cdp-e2e.mjs                 attach to an IDE already listening on 9222
 *   node scripts/cdp-e2e.mjs --launch        kill + relaunch the IDE with 9222 enabled
 *   node scripts/cdp-e2e.mjs --launch --prepare
 *                                            CI: seed links.json/grants.json first
 *
 * Flags: --port <n> --exe <path> --project <dir> --out <dir> --keep
 *        --timeout <ms> --plugin-id <id> --page <file>
 *
 * Exit code 0 only when every check passed.
 *
 * Exit code is 0 only when every check passed. Evidence (screenshots, report,
 * host log tail) lands in `.local/acceptance/ci/<stamp>/`, so a CI job just
 * uploads that directory on failure.
 *
 * Requires Node 22+ (global fetch + WebSocket, no dependencies).
 */

import { spawn } from 'node:child_process';
import { access, mkdir, readFile, readdir, writeFile } from 'node:fs/promises';
import path from 'node:path';
import process from 'node:process';

const cwd = process.cwd();
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));

// ---------------------------------------------------------------- args

function parseArgs(argv) {
  const out = { _: [] };
  for (let i = 0; i < argv.length; i++) {
    const a = argv[i];
    if (!a.startsWith('--')) { out._.push(a); continue; }
    const key = a.slice(2);
    const next = argv[i + 1];
    if (next === undefined || next.startsWith('--')) out[key] = true;
    else { out[key] = next; i++; }
  }
  return out;
}

const args = parseArgs(process.argv.slice(2));
const port = Number(args.port || 9222);
const base = `http://127.0.0.1:${port}`;
const exe = args.exe || process.env.OPENIDEA_EXE || 'D:\\RuanJian\\OpenIDEA\\openidea.exe';
const projectDir = args.project ? path.resolve(args.project) : cwd;
const mode = args.launch ? 'launch' : 'attach';
const keep = Boolean(args.keep);
const stamp = new Date().toISOString().replace(/[-:]/g, '').replace(/\..+/, '').replace('T', '-');
const outDir = path.resolve(args.out || path.join(cwd, '.local', 'acceptance', 'ci', stamp));
const pluginId = args['plugin-id'] || 'songrenshuo.mybatis-sql-visualizer';
const panelPage = args.page || 'log-panel.html';
const bootTimeout = Number(args.timeout || (mode === 'launch' ? 180_000 : 20_000));
const prepare = Boolean(args.prepare);

// ---------------------------------------------------------------- prepare (CI bootstrap)

const appData = process.env.APPDATA || path.join(process.env.USERPROFILE || '', 'AppData', 'Roaming');
const pluginsDir = path.join(appData, 'ai.l0ng.openidea', 'plugins');
const samePath = (a, b) => path.win32.normalize(a).toLowerCase() === path.win32.normalize(b).toLowerCase();

function tomlString(text, key) {
  const m = text.match(new RegExp(`^${key}\\s*=\\s*"([^"]*)"`, 'm'));
  return m ? m[1] : null;
}

async function prepareLinked() {
  // A fresh CI profile has no plugin state at all. Both files are plain JSON
  // and were confirmed to be filesystem-only:
  //   links.json  {"paths":[...]}                     — which folders to load
  //   grants.json {"grants":[[key, grant], ...]}      — capability decisions
  // Missing grants is the nasty case: the plugin is skipped silently, the page
  // stays blank, and nothing in the log says "permission".
  const manifestPath = path.join(projectDir, 'plugin.toml');
  const manifest = await readFile(manifestPath, 'utf8');
  const id = tomlString(manifest, 'id');
  const version = tomlString(manifest, 'version');
  if (!id || !version) throw new Error(`plugin.toml at ${manifestPath} has no id/version`);

  const req = /\[capabilities\][\s\S]*?\nrequired\s*=\s*\[([^\]]*)\]/.exec(manifest);
  const required = req ? [...req[1].matchAll(/"([^"]+)"/g)].map((m) => m[1]) : [];

  await mkdir(pluginsDir, { recursive: true });
  const changes = [];

  const linksFile = path.join(pluginsDir, 'links.json');
  let links = { paths: [] };
  try { links = JSON.parse(await readFile(linksFile, 'utf8')); } catch { /* absent or empty: start fresh */ }
  if (!Array.isArray(links.paths)) links.paths = [];
  if (!links.paths.some((p) => samePath(p, projectDir))) {
    links.paths.push(projectDir);
    await writeFile(linksFile, JSON.stringify(links, null, 2) + '\n');
    changes.push('links.json:+1');
  }

  const grantsFile = path.join(pluginsDir, 'grants.json');
  let grants;
  try { grants = JSON.parse(await readFile(grantsFile, 'utf8')); } catch { grants = { format: 1, migrated: true, grants: [] }; }
  if (!Array.isArray(grants.grants)) grants.grants = [];

  const keyMatches = (e) => e?.[0]?.kind === 'path' && samePath(String(e[0].value), projectDir);
  const existing = grants.grants.find(keyMatches);
  const needed = [...new Set([...(existing?.[1]?.granted || []), ...required])];
  const missing = needed.filter((c) => !(existing?.[1]?.granted || []).includes(c));
  if (!existing || missing.length) {
    const grant = {
      pluginId: id,
      version,
      packageHash: '',
      confirmed: true,
      granted: needed,
      netHosts: [],
      settingHosts: {},
      declined: [],
      binaries: existing?.[1]?.binaries || {},
      projectBinaries: existing?.[1]?.projectBinaries || {},
      programChoices: existing?.[1]?.programChoices || {},
      askOnUse: false,
    };
    if (existing) existing[1] = grant;
    else grants.grants.push([{ kind: 'path', value: path.win32.normalize(projectDir) }, grant]);
    await writeFile(grantsFile, JSON.stringify(grants, null, 2) + '\n');
    changes.push(`grants.json:+${missing.length ? missing.join('+') : 'entry'}`);
  }

  return `${id}@${version} · ${changes.length ? changes.join(' ') : 'already prepared'}`;
}

// ---------------------------------------------------------------- cdp client

class Cdp {
  static async connect(wsUrl) {
    const ws = new WebSocket(wsUrl);
    const client = new Cdp(ws);
    await new Promise((resolve, reject) => {
      ws.addEventListener('open', resolve, { once: true });
      ws.addEventListener('error', () => reject(new Error(`websocket failed: ${wsUrl}`)), { once: true });
    });
    return client;
  }

  constructor(ws) {
    this.ws = ws;
    this.seq = 0;
    this.pending = new Map();
    ws.addEventListener('message', (ev) => {
      let msg;
      try { msg = JSON.parse(ev.data); } catch { return; }
      const p = this.pending.get(msg.id);
      if (!p) return;
      this.pending.delete(msg.id);
      msg.error ? p.reject(new Error(`${p.method}: ${JSON.stringify(msg.error)}`)) : p.resolve(msg.result);
    });
    ws.addEventListener('close', () => {
      for (const p of this.pending.values()) p.reject(new Error('cdp closed'));
      this.pending.clear();
    });
  }

  send(method, params = {}) {
    const id = ++this.seq;
    this.ws.send(JSON.stringify({ id, method, params }));
    return new Promise((resolve, reject) => this.pending.set(id, { resolve, reject, method }));
  }

  /** Evaluate in the page; verbatim values come back as JS values. */
  async eval(expression) {
    const r = await this.send('Runtime.evaluate', { expression, returnByValue: true, awaitPromise: true });
    if (r.exceptionDetails) {
      const d = r.exceptionDetails.exception?.description || r.exceptionDetails.text;
      throw new Error(`page threw: ${String(d).split('\n')[0]}`);
    }
    return r.result?.value;
  }

  /** PNG bytes, or null when the target refuses to be captured (OOPIF). */
  async screenshot() {
    try {
      const r = await this.send('Page.captureScreenshot', { format: 'png' });
      return r?.data ? Buffer.from(r.data, 'base64') : null;
    } catch {
      return null;
    }
  }

  close() {
    try { this.ws.close(); } catch { /* already gone */ }
  }
}

async function httpJson(p) {
  const res = await fetch(base + p, { signal: AbortSignal.timeout(4000) });
  if (!res.ok) throw new Error(`${p} -> HTTP ${res.status}`);
  return res.json();
}

const listTargets = () => httpJson('/json/list');

/** Poll `fn` until it returns truthy; throws a labelled timeout. */
async function until(fn, { timeout = 20_000, interval = 250, label = 'condition' } = {}) {
  const deadline = Date.now() + timeout;
  let lastErr;
  while (Date.now() < deadline) {
    try {
      const v = await fn();
      if (v) return v;
    } catch (e) { lastErr = e; }
    await sleep(interval);
  }
  throw new Error(`timeout after ${timeout}ms waiting for ${label}${lastErr ? ` (last: ${lastErr.message})` : ''}`);
}

// ---------------------------------------------------------------- target selection

const isShell = (t) => t.type === 'page' && (t.url || '').startsWith('http://tauri.localhost');
const isPanel = (t) => (t.type === 'iframe' || t.type === 'page')
  && (t.url || '').includes(`${pluginId}/`)
  && (t.url || '').includes(panelPage);

async function waitForCdp(timeout) {
  return until(async () => {
    const v = await fetch(base + '/json/version', { signal: AbortSignal.timeout(2000) }).then((r) => r.json());
    return v?.Browser ? v : false;
  }, { timeout, interval: 500, label: `CDP on ${base}` });
}

/**
 * There is more than one `tauri.localhost` page target once the IDE has been up
 * for a while (main window, settings, auxiliary surfaces), and only the
 * workbench has stripe buttons. Picking "the first page target" is a coin flip
 * on a cold start — pick by content instead.
 */
async function pickShell(timeout) {
  return until(async () => {
    const pages = (await listTargets()).filter(isShell);
    for (const t of pages) {
      let client;
      try {
        client = await Cdp.connect(t.webSocketDebuggerUrl);
        const n = await client.eval(`document.querySelectorAll('[data-stripe-button]').length`);
        if (n > 0) return { target: t, client, stripes: n };
      } catch { /* new window still loading, or gone */ }
      client?.close();
    }
    return false;
  }, { timeout, interval: 500, label: 'a workbench window with stripe buttons' });
}

/**
 * The panel target only exists while the panel is open, and a bare
 * `Target.createTarget` would load the page without the host bridge injected —
 * it renders an empty shell and lies. So drive the same button a human clicks.
 */
async function openPanel(shell) {
  const existing = (await listTargets()).find(isPanel);
  if (existing) return { target: existing, clicked: 'already-open' };

  // Cold start: the workspace paints before the plugin's views are registered,
  // so the button shows up a second or two after the shell does. Wait for it
  // instead of declaring the plugin missing.
  const clicked = await until(async () => {
    const r = await shell.eval(`(() => {
      const sel = '[data-stripe-button*=${JSON.stringify(pluginId)}]';
      let btn = document.querySelector(sel);
      if (!btn) btn = [...document.querySelectorAll('button')]
        .find(b => ((b.getAttribute('aria-label') || b.innerText || '').trim()) === 'SQL Visualizer');
      if (!btn) return '';
      btn.click();
      return 'clicked:' + (btn.getAttribute('data-stripe-button') || btn.getAttribute('aria-label') || btn.tagName);
    })()`);
    return r || false;
  }, { timeout: 40_000, interval: 500, label: `stripe button for ${pluginId}` });

  const target = await until(async () => (await listTargets()).find(isPanel), {
    timeout: 20_000, label: `${panelPage} target after clicking the stripe button`,
  });
  return { target, clicked };
}

// ---------------------------------------------------------------- checks

const checks = [];
function check(name, ok, detail) {
  checks.push({ name, ok: Boolean(ok), detail: detail === undefined ? '' : String(detail) });
  return ok;
}

async function run() {
  let browser = null;
  let shell = null;
  let panel = null;

  // 1. CDP reachable. In launch mode this can take a while: the app boots a
  //    webview before anything answers, and cold start on this codebase has
  //    been measured at ~16s.
  try {
    browser = await waitForCdp(bootTimeout);
    check('cdp.version', true, browser.Browser);
  } catch (e) {
    // The switch is an environment variable read by the WebView2 loader, so a
    // failure here is almost always "it never reached the child" — print it.
    const flag = process.env.WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS || '(unset)';
    check('cdp.version', false, `${e.message} · WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS=${flag}`);
    return;
  }

  // 2. Shell target — the workbench window, identified by its stripe buttons.
  try {
    const pick = await pickShell(bootTimeout);
    shell = pick.client;
    const title = await shell.eval('document.title');
    check('shell.target', true, `${title} · ${pick.stripes} stripe buttons @ ${pick.target.url}`);
  } catch (e) {
    check('shell.target', false, e.message);
    return;
  }

  // 3. Open the panel (idempotent: uses an existing target if the page is up).
  try {
    const opened = await openPanel(shell);
    panel = await Cdp.connect(opened.target.webSocketDebuggerUrl);
    check('panel.target', true, `${opened.clicked} -> ${opened.target.url}`);
  } catch (e) {
    check('panel.target', false, e.message);
    return;
  }

  // 4. Host bridge. Without it the page still paints, which is exactly the
  //    false green this probe exists to kill.
  try {
    // The page's own script installs the bridge; on a cold start the target is
    // attachable a beat before that runs, so poll instead of reading once (that
    // race read as "bridge missing" on the first linked-copy launch).
    const bridge = await until(async () => {
      const b = await panel.eval(`(() => ({
        postMessage: typeof window.openidea?.postMessage,
        onMessage: typeof window.openidea?.onMessage,
        keys: Object.keys(window.openidea || {}).join(','),
      }))()`);
      return b.postMessage === 'function' && b.onMessage === 'function' ? b : false;
    }, { timeout: 15_000, label: 'window.openidea bridge' });
    check('panel.bridge', true, bridge.keys);
  } catch (e) {
    check('panel.bridge', false, e.message);
  }

  // 5. Mounted: the status line and the five tabs are the page's own state,
  //    pushed by the host — not markup that exists before the handshake.
  let statusText = '';
  try {
    const mounted = await until(async () => {
      const s = await panel.eval(`(() => {
        const tabs = [...document.querySelectorAll('#tabStrip [aria-selected]')].map(t => t.id);
        return { status: document.querySelector('#statusRight')?.innerText ?? '', tabs };
      })()`);
      return s.status && s.tabs.length >= 5 ? s : false;
    }, { timeout: 15_000, label: 'panel state' });
    statusText = mounted.status;
    check('panel.mounted', true, `${mounted.tabs.length} tabs · ${statusText}`);
  } catch (e) {
    check('panel.mounted', false, e.message);
  }

  // 6. Interaction: switching a tab must move aria-selected and repaint. This
  //    is the cheapest real click that proves the page is alive, and it is
  //    restored so the screenshot still shows the user's view.
  try {
    const was = await panel.eval(`document.querySelector('#tabStrip [aria-selected="true"]')?.id || ''`);
    const targetTab = was === 'tab-preview' ? 'tab-logs' : 'tab-preview';
    await panel.eval(`document.querySelector('#${targetTab}')?.click()`);
    await until(async () => await panel.eval(`document.querySelector('#${targetTab}')?.getAttribute('aria-selected') === 'true'`), {
      timeout: 8_000, label: `${targetTab} selected`,
    });
    const tabText = await panel.eval(`document.body.innerText.replace(/\\s+/g, ' ').slice(0, 120)`);
    if (was) {

      await panel.eval(`document.querySelector('#${was}')?.click()`);
      await until(async () => await panel.eval(`document.querySelector('#${was}')?.getAttribute('aria-selected') === 'true'`), {
        timeout: 8_000, label: `${was} restored`,
      });
    }
    check('panel.switchTab', true, `${was || '(none)'} -> ${targetTab} -> back · ${tabText}`);
  } catch (e) {
    check('panel.switchTab', false, e.message);
  }

  // Evidence. Screenshots are best-effort: an OOPIF target may refuse capture,
  // and a missing PNG must not turn a passing run red.
  const shots = {};
  for (const [name, client] of [['shell', shell], ['panel', panel]]) {
    const png = await client?.screenshot();
    if (png) {
      const file = path.join(outDir, `${name}.png`);
      await writeFile(file, png);
      shots[name] = path.relative(cwd, file).replaceAll('\\', '/');
    }
  }
  check('evidence.screenshots', Boolean(shots.shell), Object.values(shots).join(' ') || 'none');
}

// ---------------------------------------------------------------- launch / teardown

async function processRunning() {
  return new Promise((resolve) => {
    const p = spawn('tasklist', ['/FI', 'IMAGENAME eq openidea.exe', '/NH'], { stdio: ['ignore', 'pipe', 'ignore'] });
    let out = '';
    p.stdout.on('data', (d) => { out += d; });
    p.on('close', () => resolve(/openidea\.exe/i.test(out)));
  });
}

async function killIde() {
  // WebView2 keeps one browser process per user-data-dir and hands it back to
  // every later environment: a browser started without
  // `--remote-debugging-port` makes the port unreachable for every subsequent
  // launch, which reads exactly like "the flag does not work". So the IDE's
  // browser processes die with the IDE. Scoped by user-data-dir, because
  // msedgewebview2.exe is also what Alma and other Tauri apps run on.
  spawn('powershell', ['-NoProfile', '-Command',
    "Get-CimInstance Win32_Process -Filter \"Name='msedgewebview2.exe'\" | " +
    "Where-Object { $_.CommandLine -like '*ai.l0ng.openidea*' } | " +
    'ForEach-Object { Stop-Process -Id $_.ProcessId -Force -ErrorAction SilentlyContinue }',
  ], { stdio: 'ignore' });

  if (!(await processRunning())) {
    await sleep(600);
    return;
  }
  spawn('taskkill', ['/F', '/IM', 'openidea.exe'], { stdio: 'ignore' });
  await until(async () => !(await processRunning()), { timeout: 20_000, interval: 500, label: 'openidea.exe to exit' });
  await sleep(800);
}

async function launchIde() {
  try {
    await access(exe);
  } catch {
    throw new Error(`IDE executable not found: ${exe} (pass --exe or set OPENIDEA_EXE)`);
  }
  const child = spawn(exe, [projectDir], {
    detached: true,
    stdio: 'ignore',
    env: { ...process.env, WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS: `--remote-debugging-port=${port}` },
  });
  child.unref();
}

/** Host log is the other half of every seam bug; keep its tail on failure. */
async function hostLogTail(lines = 80) {
  const dir = path.join(process.env.LOCALAPPDATA || '', 'ai.l0ng.openidea', 'logs');
  try {
    const files = (await readdir(dir)).filter((f) => f.endsWith('.log')).sort();
    if (!files.length) return null;
    const file = path.join(dir, files.at(-1));
    const text = await readFile(file, 'utf8');
    return { file, text: text.split('\n').slice(-lines).join('\n') };
  } catch {
    return null;
  }
}

// ---------------------------------------------------------------- main

// Evidence is written unconditionally after the try/finally — including when
// launch/prepare throws before run() ever starts. Create the directory here so
// a failing setup cannot be masked by a second ENOENT on host.log.tail.txt or
// report.json. run() must not be the only owner of this mkdir.
await mkdir(outDir, { recursive: true });

const started = Date.now();
let fatal = null;

try {
  if (mode === 'launch') {
    // Kill first: a running IDE rewrites both JSON files on its way out, so a
    // prepare done before it would be silently undone.
    await killIde();
    if (prepare) check('prepare.linked', true, await prepareLinked());
    await launchIde();
  } else if (prepare) {
    check('prepare.linked', true, await prepareLinked());
  }
  await run();
} catch (e) {
  fatal = e;
  check('probe.crashed', false, e.message);
} finally {
  if (mode === 'launch' && !keep) {
    try { await killIde(); } catch { /* best effort */ }
  }
}

const failed = checks.filter((c) => !c.ok);
const okAll = failed.length === 0 && !fatal;
const seconds = ((Date.now() - started) / 1000).toFixed(1);

// The host log is the other half of every seam bug, so a failing run keeps its
// tail. It is evidence, not a check: it must not inflate the pass count.
let hostLog = null;
if (failed.length) {
  const tail = await hostLogTail();
  if (tail) {
    await writeFile(path.join(outDir, 'host.log.tail.txt'), tail.text);
    hostLog = path.relative(cwd, tail.file).replaceAll('\\', '/');
  }
}

const report = {
  stamp, mode, port, pluginId, page: panelPage, projectDir,
  ok: okAll, seconds: Number(seconds),
  checks,
  evidence: outDir,
  hostLog,
};
await writeFile(path.join(outDir, 'report.json'), JSON.stringify(report, null, 2) + '\n');
await writeFile(path.join(outDir, 'report.md'), [
  `# CDP acceptance — ${okAll ? 'PASS' : 'FAIL'}`,
  '',
  `- ${new Date().toISOString()} · mode \`${mode}\` · ${seconds}s`,
  `- plugin \`${pluginId}\` · page \`${panelPage}\``,
  '',
  '| check | result | reading |',
  '| --- | --- | --- |',
  ...checks.map((c) => `| \`${c.name}\` | ${c.ok ? 'PASS' : 'FAIL'} | ${String(c.detail).replaceAll('|', '\\|').slice(0, 200)} |`),
  '',
].join('\n'));

for (const c of checks) {
  console.log(`${c.ok ? 'PASS' : 'FAIL'}  ${c.name.padEnd(20)} ${c.detail}`);
}
console.log(`\n${okAll ? 'PASS' : 'FAIL'}  ${checks.length - failed.length}/${checks.length} checks · ${seconds}s · ${path.relative(cwd, outDir) || outDir}`);
if (hostLog) console.log(`host log tail: ${hostLog}`);
process.exit(okAll ? 0 : 1);
