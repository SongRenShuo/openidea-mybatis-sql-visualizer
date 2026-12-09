#!/usr/bin/env node
// 门禁：web/ 页面与 Rust 视图模块之间的两份契约。
//
// 为什么需要这道闸：`web/` 里的页面只通过两条消息通道与宿主说话
// （`window.openidea.postMessage` / `onMessage`），页面发 `{op:'xxx'}`，
// Rust 侧在视图模块的 `match op { ... }` 里分派。两侧是两份互不相识的
// 字符串：页面把 op 拼错、或 Rust 侧删掉一个 match 臂，cargo 全绿、wasm
// 也打得出来，只有真机点那个按钮时什么都没发生——看起来像宿主桥断了。
// 同理，脚本里的 `$('id')` 指到一个 HTML 里不存在的 id，按钮就是个空指针
// 异常，面板还是「没反应」。这两类失败都不经过任何编译期检查。
//
// 这份脚本只做静态字符串比对，不执行页面、不读 Rust 语法树：
//   1. op 契约：页面发出的 op ⊆ 对应 Rust 视图模块里已出现的 `.xxx =>` 臂。
//   2. DOM id 契约：脚本引用的 id 必须在同一个文件里有定义（含 innerHTML
//      模板里 `id=\"x\"` 这种转义写法），动态创建的见 DYNAMIC_IDS。
//
// 用法：node scripts/check-web-contract.mjs [--root <dir>]
//   --root 指到别的目录，供夹具自测用（与 check-web-syntax.mjs 同形）。
// 退出码：0 全通过；1 有契约破了。

import { readFileSync, readdirSync, statSync, existsSync } from 'node:fs';
import { join, dirname, relative } from 'node:path';
import { fileURLToPath } from 'node:url';

const ROOT_DEFAULT = join(dirname(fileURLToPath(import.meta.url)), '..');
const rootArg = process.argv.indexOf('--root');
const ROOT = rootArg > -1 && process.argv[rootArg + 1] ? process.argv[rootArg + 1] : ROOT_DEFAULT;
const WEB = join(ROOT, 'web');

if (!existsSync(WEB)) {
  console.error(`error: no web/ directory under ${ROOT}`);
  process.exit(1);
}

// ---------------------------------------------------------------------------
// 页面 → Rust 视图模块
// ---------------------------------------------------------------------------
//
// 映射不是猜的，是照 dispatch 读出来的：
//   * `web/log-panel.html` 的行内 module 脚本发出的 op 全部进
//     `src/views/log_panel/mod.rs` 的 `handle_message`（该函数里的
//     `match op {` 在 mod.rs:842，具体工作分派给同目录的 logs/tabs/history/
//     rows/state 子模块），所以整个目录都算「已处理集合」。
//   * `web/preview.js` 是预览工作台的模块，它的 op 全部是 `preview-xxx`，
//     进 `src/views/workbench.rs` 的 `handle_preview_message_with`；那边先把
//     `preview` / `preview-` 前缀剥掉再 match（workbench.rs 里
//     `strip_prefix("preview")`），所以比对前也要剥，否则每个 op 都会假红。
//   * `web/preview.html` 是预览页的独立挂载（dialogs `sqlv-preview`），只发
//     一个 `preview-ready` 握手，同样落到 workbench.rs 的 `ready` 臂。
//   * `web/suppress.html` 是抑制规则对话框，op 进 `src/views/suppress.rs`
//     的 `handle_message`。
//   * `web/sql-highlight.js` 是纯词法/渲染模块，一条消息都不发——它没有登
//     记在这里：没登记的页面一旦开始发 op 就会被报出来。
const PAGES = [
  { page: 'web/log-panel.html', rust: ['src/views/log_panel'] },
  { page: 'web/preview.html', rust: ['src/views/workbench.rs'], normalize: stripPreviewPrefix },
  { page: 'web/preview.js', rust: ['src/views/workbench.rs'], normalize: stripPreviewPrefix },
  { page: 'web/suppress.html', rust: ['src/views/suppress.rs'] },
  { page: 'web/crud.html', rust: ['src/views/crud.rs'] },
  { page: 'web/crud.js', rust: ['src/views/crud.rs'], normalize: stripCrudPrefix },
];

/** 预览页的 op 带 `preview-` 前缀，workbench.rs 分派前会剥掉（见上面注释）。 */
function stripPreviewPrefix(op) {
  return op.replace(/^preview-?/, '');
}

/** CRUD chooser 的 op 带 `crud-` 前缀，crud.rs 分派前按裸名匹配。 */
function stripCrudPrefix(op) {
  return op.replace(/^crud-?/, '');
}

// ---------------------------------------------------------------------------
// 动态创建的 id 白名单
// ---------------------------------------------------------------------------
//
// 只收「脚本自己在运行时造出来、所以文件里永远不会出现 `id=\"x\"`」的 id。
// 每一条都必须写清为什么动态；成批塞进来就等于把这道闸关掉。
const DYNAMIC_IDS = [
  {
    file: 'web/sql-highlight.js',
    id: 'sqlv-highlight-styles',
    // 同文件 `installStyles()` 里 `doc.createElement('style')` 出来的样式表，
    // 紧接着 `style.id = 'sqlv-highlight-styles'`（不是标签属性），用来保证只
    // 注入一次。它从来不是 HTML 里写死的元素。
    why: 'installStyles() 里 createElement("style") 之后赋值 style.id，不是标签属性',
  },
];

// ---------------------------------------------------------------------------
// 源码扫描小工具
// ---------------------------------------------------------------------------

/**
 * 把 JS 注释换成同长度的空格（保留换行），这样偏移量和行号与原文一致。
 *
 * 必须做：`web/preview.html` 的注释里就写着宿主推下来的 `{ op: "state" }`
 * 和 `{ op: "preview-tab" }`，那是 host→page 方向，不是页面发出的指令；不
 * 剥注释就会把它们当成「没人接的 op」。字符串/模板字面量原样保留，因为
 * `id=\"pvInput\"` 这类定义就在模板字面量里。
 */
function stripComments(src) {
  const out = src.split('');
  let i = 0;
  let state = null;
  while (i < src.length) {
    const c = src[i];
    if (state) {
      if (c === '\\') {
        i += 2;
        continue;
      }
      if (c === state) state = null;
      i++;
      continue;
    }
    if (c === "'" || c === '"' || c === '`') {
      state = c;
      i++;
      continue;
    }
    if (c === '/' && src[i + 1] === '/') {
      while (i < src.length && src[i] !== '\n') out[i++] = ' ';
      continue;
    }
    if (c === '/' && src[i + 1] === '*') {
      out[i++] = ' ';
      out[i++] = ' ';
      while (i < src.length && !(src[i] === '*' && src[i + 1] === '/')) {
        if (src[i] !== '\n') out[i] = ' ';
        i++;
      }
      if (i < src.length) {
        out[i++] = ' ';
        if (i < src.length) out[i++] = ' ';
      }
      continue;
    }
    i++;
  }
  return out.join('');
}

/**
 * 一个文件里「可执行的那部分」：js 取全文，html 取内联脚本。
 *
 * 顺带记下每段脚本在原文里的起点（`segments`），否则报错给的就是脚本内的
 * 相对行号——`web/log-panel.html` 的行内脚本从 1100 行才开始，一个按钮的
 * id 报成第 341 行等于没报。
 */
function codeOf(file, text) {
  if (!file.endsWith('.html')) return { code: text, segments: [{ codeStart: 0, fileStart: 0 }] };
  const re = /<script([^>]*)>([\s\S]*?)<\/script>/gi;
  const picked = [];
  let m;
  while ((m = re.exec(text))) {
    if (/\bsrc\s*=/i.test(m[1])) continue;
    const type = /type\s*=\s*["']([^"']*)["']/i.exec(m[1]);
    const kind = type ? type[1].toLowerCase() : '';
    if (kind && !/^(module|text\/javascript|application\/javascript)$/.test(kind)) continue;
    // 正文结束在闭合标签之前，位置由此反推，不必在 attrs 里找。
    picked.push({ body: m[2], fileStart: m.index + m[0].length - m[2].length - '</script>'.length });
  }
  let code = '';
  const segments = [];
  picked.forEach((p, i) => {
    if (i) code += '\n;\n';
    segments.push({ codeStart: code.length, fileStart: p.fileStart });
    code += p.body;
  });
  return { code, segments };
}

/** 脚本内的偏移 → 原文偏移（html 的行内脚本是原文的子串，其余是恒等）。 */
function fileOffset(segments, codeIndex) {
  let hit = segments[0];
  for (const s of segments) if (codeIndex >= s.codeStart) hit = s;
  return hit.fileStart + (codeIndex - hit.codeStart);
}

/** 收集 web/ 下的 .html / .js，相对仓库根、正斜杠。 */
function walk(dir, out = []) {
  for (const name of readdirSync(dir).sort()) {
    const full = join(dir, name);
    if (statSync(full).isDirectory()) walk(full, out);
    else if (/\.(html|m?js)$/.test(name)) out.push(full);
  }
  return out;
}

/** 同上,但收 Rust 文件：目录展开成它下面的全部 .rs。 */
function rustFilesOf(entry) {
  const full = join(ROOT, entry);
  if (!existsSync(full)) return { files: [], missing: [entry] };
  if (!statSync(full).isDirectory()) return { files: [entry], missing: [] };
  const files = readdirSync(full)
    .filter((n) => n.endsWith('.rs'))
    .map((n) => `${entry}/${n}`);
  return { files, missing: [] };
}

/** 偏移量 → 行号（1 起）。 */
function lineAt(text, index) {
  let line = 1;
  for (let i = 0; i < index && i < text.length; i++) if (text[i] === '\n') line++;
  return line;
}

// ---------------------------------------------------------------------------
// op 扫描
// ---------------------------------------------------------------------------

/** 从 `op:` 之后读出整条表达式（停在深度 0 的 `,` `;` `)` `}`）。 */
function readOpExpression(code, start) {
  let i = start;
  let depth = 0;
  let state = null;
  while (i < code.length) {
    const c = code[i];
    if (state) {
      if (c === '\\') {
        i += 2;
        continue;
      }
      if (c === state) state = null;
      i++;
      continue;
    }
    if (c === "'" || c === '"' || c === '`') {
      state = c;
      i++;
      continue;
    }
    if (c === '(' || c === '[' || c === '{') {
      depth++;
      i++;
      continue;
    }
    if (c === ')' || c === ']' || c === '}') {
      if (depth === 0) break;
      depth--;
      i++;
      continue;
    }
    if (depth === 0 && (c === ',' || c === ';')) break;
    i++;
  }
  return code.slice(start, i);
}

/** 深度 0 上某个字符的位置，-1 表示没有。 */
function indexOfTopLevel(expr, needle) {
  let depth = 0;
  let state = null;
  for (let i = 0; i < expr.length; i++) {
    const c = expr[i];
    if (state) {
      if (c === '\\') {
        i++;
        continue;
      }
      if (c === state) state = null;
      continue;
    }
    if (c === "'" || c === '"' || c === '`') {
      state = c;
      continue;
    }
    if (c === '(' || c === '[' || c === '{') depth++;
    else if (c === ')' || c === ']' || c === '}') depth--;
    else if (depth === 0 && c === needle) return i;
  }
  return -1;
}

/** `?` 之后配对的那个 `:`（深度 0、跳过嵌套三元）。 */
function matchingColon(expr, question) {
  let depth = 0;
  let state = null;
  let nested = 0;
  for (let i = question + 1; i < expr.length; i++) {
    const c = expr[i];
    if (state) {
      if (c === '\\') {
        i++;
        continue;
      }
      if (c === state) state = null;
      continue;
    }
    if (c === "'" || c === '"' || c === '`') {
      state = c;
      continue;
    }
    if (c === '(' || c === '[' || c === '{') depth++;
    else if (c === ')' || c === ']' || c === '}') depth--;
    else if (depth === 0 && c === '?') nested++;
    else if (depth === 0 && c === ':') {
      if (nested === 0) return i;
      nested--;
    }
  }
  return -1;
}

/**
 * 一条 `op:` 表达式里真正会被发出去的值。
 *
 * `post({op: active ? 'capture-stop' : 'capture-start'})`（log-panel.html 的
 * 暂停按钮）两个分支都要算；条件里的字符串是拿来做比较的，不是 op，跳过。
 */
function opValues(expr) {
  const question = indexOfTopLevel(expr, '?');
  if (question > -1) {
    const colon = matchingColon(expr, question);
    if (colon > -1) {
      return [...opValues(expr.slice(question + 1, colon)), ...opValues(expr.slice(colon + 1))];
    }
  }
  return [...expr.matchAll(/(['"])([A-Za-z0-9_:-]+)\1/g)].map((m) => m[2]);
}

/** 页面发出的 op：`{ op: 'xxx' }` / `op:"xxx"` / `post({ op: "xxx" })` 都是这个形状。 */
function emittedOps(code) {
  const out = [];
  const re = /\bop\s*:\s*/g;
  let m;
  while ((m = re.exec(code))) {
    const start = m.index + m[0].length;
    const expr = readOpExpression(code, start);
    const at = start + expr.length - expr.trimStart().length;
    for (const op of opValues(expr)) out.push({ op, at });
  }
  return out;
}

/**
 * Rust 侧的「已处理集合」：文件里所有 `"xxx" =>` 形态的 match 臂。
 *
 * `"ready" | "page" =>` 这种或臂取到每一个；`id == "toggle-pause" =>` 这种
 * guard（ViewEvent 分支）也算已处理。扫整个模块而不只扫 `match op` 块是有意
 * 的：这条断言只要求「页面发的 ⊆ 模块里有人接」,宁可放过不可误报,真正漏接
 * 的 op 仍然会因为整个文件都没有那个字面量而被抓出来。
 */
function handledOps(rustText) {
  const out = new Set();
  const re = /"([A-Za-z0-9_:-]+)"(\s*\|\s*"[A-Za-z0-9_:-]+")*\s*=>/g;
  let m;
  while ((m = re.exec(rustText))) {
    for (const lit of m[0].matchAll(/"([A-Za-z0-9_:-]+)"/g)) out.add(lit[1]);
  }
  return out;
}

// ---------------------------------------------------------------------------
// DOM id 扫描
// ---------------------------------------------------------------------------

/** 脚本里引用 id 的四种写法（后两种是各页面自己的取元素小助手）。 */
const ID_REF_PATTERNS = [
  // document.getElementById('x') / doc.getElementById('x')
  /getElementById\(\s*(['"])([A-Za-z0-9_-]+)\1\s*\)/g,
  // root.querySelector('#x')
  /querySelector(?:All)?\(\s*(['"])#([A-Za-z0-9_-]+)\1\s*\)/g,
  // log-panel.html:1106 / suppress.html:219：`function $(id) { return document.getElementById(id); }`
  /\$\(\s*(['"])([A-Za-z0-9_-]+)\1\s*\)/g,
  // preview.js:706：`function node(id) { return root.querySelector('#' + id); }`
  /\bnode\(\s*(['"])([A-Za-z0-9_-]+)\1\s*\)/g,
];

/** 该文件有没有定义上面那两个小助手，没定义就不拿这种写法去要求它。 */
function helperDefined(code, name) {
  const escaped = name.replace(/\$/g, '\\$');
  return new RegExp(`function\\s+${escaped}\\s*\\(`).test(code);
}

/** 脚本引用的 id 列表。 */
function referencedIds(code) {
  const out = [];
  for (const [index, re] of ID_REF_PATTERNS.entries()) {
    const helper = index === 2 ? '$' : index === 3 ? 'node' : null;
    if (helper && !helperDefined(code, helper)) continue;
    re.lastIndex = 0;
    let m;
    while ((m = re.exec(code))) out.push({ id: m[2], at: m.index });
  }
  return out;
}

/**
 * 文件里定义过这个 id 吗。
 *
 * 原文里任意位置出现 `id="x"` / `id='x'` / `id=\"x\"` 就算定义过：第三种是
 * innerHTML 模板字面量里的转义写法，`web/preview.js` 整页控件都在那里。
 *
 * `id` 前面必须是空白或标签/属性分隔符，这样两点不算定义：
 *   * `data-id="x"` / `ruleId="x"` —— 那是别的属性的尾巴；
 *   * `style.id = 'x'` —— JS 里的属性赋值，不是声明。它在运行时确实会造出
 *     一个 id，但静态扫描认不出这个元素是从哪来的，所以这类 id 走白名单
 *     （见 DYNAMIC_IDS），由人来确认它真的是脚本自己造的元素。
 */
function definesId(rawText, id) {
  const escaped = id.replace(/[.*+?^${}()|[\]\\]/g, '\\$&');
  const re = new RegExp(`(?:^|[^\\w.-])id\\s*=\\s*\\\\?["']${escaped}\\\\?["']`);
  return re.test(rawText);
}

// ---------------------------------------------------------------------------
// 检查
// ---------------------------------------------------------------------------

const failures = [];
let opChecks = 0;
let idChecks = 0;

// 映射表里登记了但文件没了的（改名/搬迁后最容易留下的空档）：直接算破。
const byPage = new Map(PAGES.map((spec) => [spec.page, spec]));
for (const spec of PAGES) {
  if (!existsSync(join(ROOT, spec.page))) failures.push(`映射表里登记了 ${spec.page},但文件不存在`);
}

// Rust 侧的「已处理集合」按模块读一次，多个页面共用同一份。
const handledCache = new Map();
function handledOf(entry) {
  if (handledCache.has(entry)) return handledCache.get(entry);
  const { files, missing } = rustFilesOf(entry);
  const set = new Set();
  for (const rel of files) {
    for (const op of handledOps(readFileSync(join(ROOT, rel), 'utf8'))) set.add(op);
  }
  const result = { files, missing, set };
  handledCache.set(entry, result);
  return result;
}

const whitelist = new Map(DYNAMIC_IDS.map((e) => [`${e.file}\u0000${e.id}`, e.why]));
// 白名单命中过的键：一个都不命中的条目要么写错文件名要么早该删了。
const usedWhitelist = new Set();

for (const full of walk(WEB)) {
  const file = relative(ROOT, full).replace(/\\/g, '/');
  const raw = readFileSync(full, 'utf8');
  const { code: rawCode, segments } = codeOf(file, raw);
  const code = stripComments(rawCode);
  const line = (at) => lineAt(raw, fileOffset(segments, at));
  const spec = byPage.get(file);

  // 1. op 契约
  const seenOps = new Set();
  for (const { op, at } of emittedOps(code)) {
    opChecks++;
    if (seenOps.has(op)) continue;
    seenOps.add(op);
    if (!spec) {
      // 发消息的页面必须在顶上那张表里登记，否则没人知道该比对哪个 Rust 模块。
      failures.push(
        `${file}:${line(at)} 发了 op '${op}',但 ${file} 没登记在脚本顶部的 PAGES 映射表里` +
          `(它该由哪个 Rust 视图模块处理?登记之后才检查得了)`,
      );
      continue;
    }
    const { files: rustFiles, missing, set: handled } = handledOf(spec.rust[0]);
    if (missing.length) {
      failures.push(`${file}: 映射到的 Rust 模块 ${missing.join(' / ')} 不存在`);
      continue;
    }
    const want = spec.normalize ? spec.normalize(op) : op;
    if (handled.has(want)) continue;
    failures.push(
      `${file}:${line(at)} 发了 op '${op}',Rust 侧没有人接` +
        `(${rustFiles.join(' / ')} 里没有 "${want}" => 臂)`,
    );
  }

  // 2. DOM id 契约
  const seenIds = new Set();
  for (const { id, at } of referencedIds(code)) {
    idChecks++;
    if (seenIds.has(id)) continue;
    seenIds.add(id);
    if (definesId(raw, id)) continue;
    const key = `${file}\u0000${id}`;
    if (whitelist.has(key)) {
      usedWhitelist.add(key);
      continue;
    }
    failures.push(
      `${file}:${line(at)} 引用了 id '${id}',但 ${file} 里没有 id="${id}" 的定义` +
        `(运行时拼出来的 id 请登记到脚本顶部的 DYNAMIC_IDS,并写清为什么动态)`,
    );
  }
}

// 白名单里躺着的条目一旦不再被引用就该删掉，否则它只是把这道闸关掉了一半。
for (const key of whitelist.keys()) {
  if (usedWhitelist.has(key)) continue;
  failures.push(`DYNAMIC_IDS 里的 ${key.replace('\u0000', ' → ')} 已经没人引用了，删掉它`);
}

// ---------------------------------------------------------------------------
// 3. CRUD SQL 高亮接线契约
// ---------------------------------------------------------------------------
//
// cargo 完全看不到 web/，语法门禁也只证明「能解析」：删掉 import、把
// highlightInto 换回 textContent、或者把 HTML 的 type="module" 改成普通脚本，
// 前两道门依然全绿，弹框里的 SQL 却退回纯文本（用户截图里的缺陷）或直接抛
// ReferenceError。下面六条各自独立成例：改错一处恰好一条红，还原即复绿。
let highlightChecks = 0;
function checkHighlightWiring() {
  const jsPath = join(ROOT, 'web/crud.js');
  const htmlPath = join(ROOT, 'web/crud.html');
  const js = existsSync(jsPath) ? readFileSync(jsPath, 'utf8') : '';
  const html = existsSync(htmlPath) ? readFileSync(htmlPath, 'utf8') : '';
  const code = stripComments(js);
  const cases = [
    {
      name: 'web/crud.js imports { into as highlightInto, installStyles } from ./sql-highlight.js',
      ok: /import\s*\{[^}]*\binto\s+as\s+highlightInto\b[^}]*,\s*installStyles\b[^}]*\}\s*from\s*['"]\.\/sql-highlight\.js['"]/.test(code),
    },
    {
      name: 'web/crud.js installs the shared token styles',
      ok: /\binstallStyles\s*\(\s*[A-Za-z_$][\w$]*\s*\)/.test(code),
    },
    {
      name: 'web/crud.js paints #crudSql through highlightInto, not textContent',
      ok: /highlightInto\s*\(\s*\$\(\s*['"]crudSql['"]\s*\)\s*,/.test(code)
        && !/setText\(\s*['"]crudSql['"]\s*,\s*candidate\.sql/.test(code),
    },
    {
      name: 'web/crud.js paints .crud-first through highlightInto, not textContent',
      ok: /highlightInto\s*\(\s*first\s*,\s*firstLine\s*\(/.test(code)
        && !/first\.textContent\s*=/.test(code),
    },
    {
      name: 'web/crud.html loads crud.js as an ES module',
      ok: /<script\s+type\s*=\s*["']module["']\s+src\s*=\s*["']\.\/crud\.js["']\s*>\s*<\/script>/i.test(html),
    },
    {
      name: 'web/crud.html declares ./sql-highlight.js as a module dependency',
      ok: /<link\s+rel\s*=\s*["']modulepreload["']\s+href\s*=\s*["']\.\/sql-highlight\.js["']\s*>/i.test(html),
    },
  ];
  for (const c of cases) {
    highlightChecks++;
    if (!c.ok) failures.push(`${c.name}: CRUD SQL 高亮接线断了`);
  }
}
checkHighlightWiring();

if (failures.length) {
  for (const f of failures) console.error(`error: ${f}`);
  console.error(`check-web-contract: ${failures.length} 处契约破了（${opChecks} 个 op / ${idChecks} 个 id / ${highlightChecks} 条高亮接线）`);
  process.exit(1);
}

console.log(`check-web-contract: ok（${opChecks} 个 op / ${idChecks} 个 id / ${highlightChecks} 条高亮接线）`);
process.exit(0);
