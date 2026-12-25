#!/usr/bin/env node
// 漂移探针（P0-2）：把「谁和谁不一致」变成机器读数。
//
// 为什么存在：中间层调研（docs/调研报告/20261217-1638-…-调研报告.md §6.1 P0）
// 的结论是「先把漂移可见，再谈收口」。当前有四个不一致点，各自散落在
// Cargo.toml / Cargo.lock / plugin.toml / agent/AGENT_VERSION / engine/ENGINE_VERSION
// 里，没有任何门禁会察觉它们落后了：
//   1. API 档：plugin.toml 钉 ^1.21，上游 release 已到 1.23、main 1.24 → 能力边界悄悄落后；
//   2. agent jar：入库二进制，原版侧源码已前进若干提交 → 修好的 bug 没随包发出去；
//   3. engine jar：ENGINE_VERSION 冻结多日，downloadUrl 默认空 → 安装态等于无引擎；
//   4. cases parity：213 例只有 Rust 端在跑 → 「一致率」这个数根本没测过。
//
// 这份脚本只做静态比对：读仓库真实文件 + 读 scripts/upstream-baseline.json，
// 把上游读数（调研时抓的，带 recordedAt）与本地钉值放在一起判等级。
// 它不联网、不跑构建、不用 Date.now()：时间相关的判断（基线年龄、engine
// 冻结天数）只用 baseline 的 recordedAt 与 --today 之差，缺省 --today 固定为
// 2026-12-17（=基线录制日），所以同一份仓库 + 同一份基线永远给出同一串读数。
//
// 用法：
//   node scripts/drift-probe.mjs [--root <dir>] [--baseline <file>]
//                                [--today YYYY-MM-DD] [--strict] [--json]
//   --root      要探的仓库根（缺省：本脚本上一级目录），自测用它指到夹具目录。
//   --baseline  基线文件（缺省：<root>/scripts/upstream-baseline.json）。
//   --today     判断基线年龄与 engine 冻结天数的「今天」。缺省取环境变量
//               SQLV_DRIFT_TODAY（旧名 MPSV_DRIFT_TODAY 回落），再缺省就用固定值 2026-12-17。
//   --strict    有 RED 时退出码 1（缺省永远 0，只当读数看）。
//   --json      只输出一个机器可读的 JSON 对象（不给人类可读行）。
//
// 输出：每行 `[PASS|WARN|RED|SKIP] <名称>: <说明>`，最后一行
//       `drift-probe: N pass, N warn, N red, N skip`。
//
// 等级规则（改这里就得改自测 scripts/drift-probe.test.sh）：
//   api.pinned                  plugin.toml 的 engines.openidea 解析出 minor → PASS；
//                               解析不出来 → WARN（不能凭空判红）。
//   api.release-gap             落后最新 release 的 plugin API minor 数：
//                               ≤0 PASS、1 WARN、≥2 RED（已发布能力就摆在门口，
//                               落后 ≥2 个 minor 意味着至少一条正式版能力没接）。
//   api.main-gap                落后上游 main（未发布）的 minor 数：≤0 PASS、>0 WARN。
//                               main 没有发布日期承诺，不构成必做项，只当信号。
//   api.pin-tag-agreement       Cargo.toml 的 tag 与 Cargo.lock 的 tag 是否一致 → PASS/RED。
//   api.baseline-fresh          基线的 pluginApi.pinned 与本仓实际钉值是否还一致 →
//                               PASS/WARN（不一致说明基线该刷新了，读数的滞后风险）。
//   agent.pin-format            AGENT_VERSION 前两行值（YYYY.M.D + 64 位小写 hex）→ PASS/WARN。
//   agent.jar-sha               AGENT_VERSION 的 sha256 与 agent/sqlv-agent.jar 实际值 →
//                               PASS / RED（jar 缺则 SKIP）。
//   agent.source-behind         baseline.agent.sourceBehindCommits：0 PASS、>0 WARN（附基线
//                               录制日与年龄，年龄取自 --today）。
//   engine.pin-self-consistent  ENGINE_VERSION 是纯 semver（或 0.0.0-* 待定）且
//                               ENGINE_VERSION.sha256 的 64 hex 与文件名对得上 → PASS/RED。
//   engine.jar-sha              engine/sqlv-engine-<ver>.jar 存在则校 sha（PASS/RED），
//                               不存在则 SKIP——jar 不入库是正常形态。
//   engine.frozen-days          基线 frozenDays + (today - recordedAt) > 14 天 → WARN。
//   cases.rust-side-runner      tests/cases_parity.rs 存在（并带出 cases.jsonl 例数）→ PASS，
//                               缺则 RED（Rust 端的对拍装置是这套数的前提）。
//   cases.original-side-runner  contracts/fixtures/parity.jsonl 存在且基线标 originalSideRunner
//                               → PASS，否则 WARN（对拍是单向的）。
//
// 与报告 §6.2 的「4 项红」口径差异：报告把四项都记为 🔴（即「未解决的现状」），
// 探针按可操作性分档——只有「已发布能力落后 ≥2 minor」「钉值互相矛盾 / jar 与钉值
// 不符」这类必须立刻动手的才记 RED，其余（agent 提交差、engine 冻结、单向对拍）
// 记 WARN，因为它们是基线里已登记、需要排期而不是改一行就能消的欠账。
//
// 退出码：0 良心（缺省）；1 --strict 且存在 RED，或基线文件缺失/读不出。
import { readFileSync, existsSync, statSync } from 'node:fs';
import { createHash } from 'node:crypto';
import { join, dirname } from 'node:path';
import { fileURLToPath } from 'node:url';

const HERE = dirname(fileURLToPath(import.meta.url));

// ---------------------------------------------------------------------------
// 参数
// ---------------------------------------------------------------------------
function argValue(flag) {
  const i = process.argv.indexOf(flag);
  return i > -1 && process.argv[i + 1] ? process.argv[i + 1] : '';
}

const ROOT = argValue('--root') || join(HERE, '..');
const BASELINE_PATH = argValue('--baseline') || join(ROOT, 'scripts', 'upstream-baseline.json');
const TODAY = argValue('--today') || process.env.SQLV_DRIFT_TODAY || process.env.MPSV_DRIFT_TODAY || '2026-12-17';
const STRICT = process.argv.includes('--strict');
const JSON_OUT = process.argv.includes('--json');

// 固定缺省日期，不是笔误：探针要确定性，读数的「今天」由调用方显式给。
if (!/^\d{4}-\d{2}-\d{2}$/.test(TODAY)) {
  console.error(`drift-probe: --today must be YYYY-MM-DD, got '${TODAY}'`);
  process.exit(2);
}

// ---------------------------------------------------------------------------
// 读文件的小工具
// ---------------------------------------------------------------------------
function readText(path) {
  try {
    return readFileSync(path, 'utf8');
  } catch {
    return null;
  }
}

function sha256File(path) {
  return createHash('sha256').update(readFileSync(path)).digest('hex');
}

function isFile(path) {
  try {
    return statSync(path).isFile();
  } catch {
    return false;
  }
}

// 天差（只用字符串日期，不碰当前时钟）。返回 null 表示日期不可解析。
function daysBetween(from, to) {
  const p = (s) => {
    const m = /^(\d{4})-(\d{2})-(\d{2})$/.exec(s || '');
    return m ? Date.UTC(+m[1], +m[2] - 1, +m[3]) : NaN;
  };
  const a = p(from);
  const b = p(to);
  if (Number.isNaN(a) || Number.isNaN(b)) return null;
  return Math.round((b - a) / 86400000);
}

// 取前 n 行「非注释、非空」行（AGENT_VERSION / sha256 文件都是「值在前、注释在后」）。
function valueLines(text, n) {
  return text
    .split(/\r?\n/)
    .map((l) => l.trim())
    .filter((l) => l !== '' && !l.startsWith('#'))
    .slice(0, n);
}

// 把 `1.21` / `^1.21` / `~1.21` / `>=1.21` / `1.21.0` / `v1.21` 解析成 {major, minor}。
function parseApiVersion(raw) {
  const m = /^(?:\^|~|>=|>|=|v)?\s*(\d+)\.(\d+)(?:\.(\d+))?/.exec(String(raw || '').trim());
  return m ? { major: +m[1], minor: +m[2], patch: m[3] ? +m[3] : 0 } : null;
}

// ---------------------------------------------------------------------------
// 基线
// ---------------------------------------------------------------------------
const baselineText = readText(BASELINE_PATH);
if (baselineText === null) {
  console.error(`drift-probe: baseline not found: ${BASELINE_PATH}`);
  console.error('drift-probe: pass --baseline <file> or restore scripts/upstream-baseline.json');
  process.exit(1);
}
let baseline;
try {
  baseline = JSON.parse(baselineText);
} catch (e) {
  console.error(`drift-probe: baseline is not valid JSON: ${BASELINE_PATH} — ${e.message}`);
  process.exit(1);
}

// ---------------------------------------------------------------------------
// 从仓库真实文件读钉值
// ---------------------------------------------------------------------------
const readings = [];
const add = (level, name, detail) => readings.push({ level, name, detail });

// --- plugin.toml：engines.openidea ---
const manifestText = readText(join(ROOT, 'plugin.toml'));
let pinnedApiRaw = '';
if (manifestText === null) {
  add('RED', 'api.pinned', 'plugin.toml missing — cannot read engines.openidea');
} else {
  const m = /^[ \t]*engines\.openidea[ \t]*=[ \t]*"([^"]*)"/m.exec(manifestText);
  if (!m) {
    add('RED', 'api.pinned', 'plugin.toml has no engines.openidea line');
  } else {
    pinnedApiRaw = m[1].trim();
  }
}
const pinnedApi = parseApiVersion(pinnedApiRaw);

if (pinnedApiRaw) {
  if (!pinnedApi) {
    add('WARN', 'api.pinned', `engines.openidea = ${pinnedApiRaw} not parseable as 1.<minor> — gap not judged`);
  } else {
    add('PASS', 'api.pinned', `engines.openidea = "${pinnedApiRaw}" → plugin API 1.${pinnedApi.minor}`);
  }
}

// --- Cargo.toml：openidea-plugin tag ---
const cargoTomlText = readText(join(ROOT, 'Cargo.toml'));
let cargoTag = '';
if (cargoTomlText === null) {
  add('RED', 'api.pin-tag-agreement', 'Cargo.toml missing — cannot read the openidea-plugin pin');
} else {
  for (const line of cargoTomlText.split(/\r?\n/)) {
    if (line.trim().startsWith('#')) continue; // 注释里也写着 tag，别读错
    if (!line.includes('openidea-plugin')) continue;
    const m = /=\s*\{[^}]*\btag\s*=\s*"([^"]+)"/.exec(line);
    if (m) {
      cargoTag = m[1];
      break;
    }
  }
  if (!cargoTag) {
    add('RED', 'api.pin-tag-agreement', 'Cargo.toml has no openidea-plugin dependency with a tag pin');
  }
}

// --- Cargo.lock：同一个依赖的 tag / rev（锁文件才是真正编进去的）---
const cargoLockText = readText(join(ROOT, 'Cargo.lock'));
let lockTag = '';
let lockRev = '';
if (cargoLockText === null) {
  add('RED', 'api.pin-tag-agreement', 'Cargo.lock missing — cannot cross-check the pin');
} else if (cargoTag) {
  const lines = cargoLockText.split(/\r?\n/);
  for (let i = 0; i < lines.length; i++) {
    if (lines[i].trim() !== 'name = "openidea-plugin"') continue;
    for (let j = i + 1; j < Math.min(i + 8, lines.length); j++) {
      if (/^\[/.test(lines[j])) break;
      const m = /source\s*=\s*"git\+\S*?[?&]tag=([^#"]+)#([0-9a-f]+)"/.exec(lines[j]);
      if (m) {
        lockTag = m[1];
        lockRev = m[2];
      }
      if (lockTag) break;
    }
    break;
  }
  if (!lockTag) {
    add('RED', 'api.pin-tag-agreement', `Cargo.lock has no tag-qualified openidea-plugin source (Cargo.toml pins ${cargoTag})`);
  } else if (lockTag !== cargoTag) {
    add('RED', 'api.pin-tag-agreement', `Cargo.toml tag ${cargoTag} != Cargo.lock tag ${lockTag} (lock rev ${lockRev.slice(0, 12)})`);
  } else {
    add('PASS', 'api.pin-tag-agreement', `Cargo.toml tag ${cargoTag} == Cargo.lock tag ${lockTag} (rev ${lockRev.slice(0, 12)})`);
  }
}

// --- API 档位差 ---
const rel = baseline.pluginApi?.latestRelease || {};
const relApi = parseApiVersion(rel.api);
const mainApi = parseApiVersion(baseline.pluginApi?.main);
if (pinnedApi && relApi) {
  const gap = relApi.minor - pinnedApi.minor;
  const tail = `pinned 1.${pinnedApi.minor}, latest release ${rel.tag || '?'} = API 1.${relApi.minor}`;
  if (gap <= 0) {
    add('PASS', 'api.release-gap', `no released minor ahead (${tail})`);
  } else if (gap === 1) {
    add('WARN', 'api.release-gap', `1 released minor behind (${tail})`);
  } else {
    add('RED', 'api.release-gap', `${gap} released minors behind (${tail})`);
  }
} else if (!relApi && baseline.pluginApi) {
  add('WARN', 'api.release-gap', `baseline pluginApi.latestRelease.api unreadable: '${rel.api ?? ''}'`);
}

if (pinnedApi && mainApi) {
  const gap = mainApi.minor - pinnedApi.minor;
  const tail = `pinned 1.${pinnedApi.minor}, upstream main 1.${mainApi.minor}`;
  if (gap <= 0) add('PASS', 'api.main-gap', `upstream main is not ahead (${tail})`);
  else add('WARN', 'api.main-gap', `${gap} minors behind upstream main (${tail}); unreleased, no date promised`);
} else if (pinnedApi && baseline.pluginApi && !mainApi) {
  add('WARN', 'api.main-gap', `baseline pluginApi.main unreadable: '${baseline.pluginApi.main ?? ''}'`);
}

// --- 基线是否还新鲜（基线的 pinned 与本仓实际钉值）---
if (pinnedApi && baseline.pluginApi?.pinned !== undefined) {
  const baseApi = parseApiVersion(baseline.pluginApi.pinned);
  if (!baseApi) {
    add('WARN', 'api.baseline-fresh', `baseline pluginApi.pinned unreadable: '${baseline.pluginApi.pinned}'`);
  } else if (baseApi.minor !== pinnedApi.minor) {
    add(
      'WARN',
      'api.baseline-fresh',
      `baseline recorded pinned 1.${baseApi.minor} (${baseline.pluginApi.recordedAt || baseline.recordedAt}), repo now pins 1.${pinnedApi.minor} — refresh the baseline so the gap reading means something`,
    );
  } else {
    add(
      'PASS',
      'api.baseline-fresh',
      `baseline pinned 1.${baseApi.minor} matches the repo (recorded ${baseline.pluginApi.recordedAt || baseline.recordedAt})`,
    );
  }
}

// --- agent/AGENT_VERSION + jar ---
const agentPinText = readText(join(ROOT, 'agent', 'AGENT_VERSION'));
let agentSha = '';
if (agentPinText === null) {
  add('RED', 'agent.pin-format', 'agent/AGENT_VERSION missing');
} else {
  const vals = valueLines(agentPinText, 2);
  const [agentVer, sha] = [vals[0] || '', vals[1] || ''];
  const verOk = /^\d{4}\.\d{1,2}\.\d{1,2}$/.test(agentVer);
  const shaOk = /^[0-9a-f]{64}$/.test(sha);
  if (verOk && shaOk) {
    agentSha = sha;
    add('PASS', 'agent.pin-format', `AGENT_VERSION value lines ok: ${agentVer} + ${sha.slice(0, 12)}…`);
  } else {
    add('WARN', 'agent.pin-format', `AGENT_VERSION value lines malformed: version '${agentVer}', sha '${sha}'`);
    if (shaOk) agentSha = sha;
  }
}

const agentJar = join(ROOT, 'agent', 'sqlv-agent.jar');
if (!agentSha) {
  add('SKIP', 'agent.jar-sha', 'no usable sha256 in agent/AGENT_VERSION — jar not compared');
} else if (!isFile(agentJar)) {
  add('SKIP', 'agent.jar-sha', 'agent/sqlv-agent.jar not present — nothing to hash');
} else {
  const actual = sha256File(agentJar);
  if (actual === agentSha) {
    add('PASS', 'agent.jar-sha', `agent/sqlv-agent.jar matches the pin (${actual.slice(0, 12)}…)`);
  } else {
    add('RED', 'agent.jar-sha', `agent/sqlv-agent.jar is ${actual.slice(0, 12)}… but AGENT_VERSION pins ${agentSha.slice(0, 12)}… — re-pin with scripts/sync-agent-jar.sh`);
  }
}

{
  const behind = baseline.agent?.sourceBehindCommits;
  const rec = baseline.agent?.recordedAt || baseline.recordedAt;
  const age = daysBetween(rec, TODAY);
  const ageTxt = age === null ? 'baseline age unknown' : `baseline recorded ${rec}, ${age} day(s) old as of ${TODAY}`;
  if (typeof behind !== 'number') {
    add('WARN', 'agent.source-behind', `baseline agent.sourceBehindCommits unreadable: '${behind}'`);
  } else if (behind > 0) {
    add('WARN', 'agent.source-behind', `pinned jar is ${behind} source commit(s) behind the original repo (${ageTxt})`);
  } else {
    add('PASS', 'agent.source-behind', `no source commits behind the pinned jar (${ageTxt})`);
  }
}

// --- engine/ENGINE_VERSION + .sha256 + jar ---
const engineVerText = readText(join(ROOT, 'engine', 'ENGINE_VERSION'));
const engineShaText = readText(join(ROOT, 'engine', 'ENGINE_VERSION.sha256'));
let engineVer = '';
if (engineVerText === null) {
  add('RED', 'engine.pin-self-consistent', 'engine/ENGINE_VERSION missing');
} else {
  engineVer = engineVerText.trim();
  const pending = engineVer.startsWith('0.0.0-');
  const semverOk = pending || /^\d+\.\d+\.\d+([-+][0-9A-Za-z.-]+)?$/.test(engineVer);
  if (!semverOk) {
    add('RED', 'engine.pin-self-consistent', `engine/ENGINE_VERSION is not a semver: '${engineVer}'`);
  } else if (engineShaText === null) {
    add('RED', 'engine.pin-self-consistent', 'engine/ENGINE_VERSION.sha256 missing');
  } else {
    const [shaLine] = valueLines(engineShaText, 1);
    const m = /^([0-9a-f]{64})\s+(\S+)$/.exec(shaLine || '');
    const wantName = `sqlv-engine-${engineVer}.jar`;
    if (!m) {
      add('RED', 'engine.pin-self-consistent', `ENGINE_VERSION.sha256 is not '<64 hex>  <jar name>': '${shaLine ?? ''}'`);
    } else if (m[2] !== wantName) {
      add('RED', 'engine.pin-self-consistent', `ENGINE_VERSION.sha256 names ${m[2]} but ENGINE_VERSION says ${engineVer} (expected ${wantName})`);
    } else if (pending) {
      add('PASS', 'engine.pin-self-consistent', `pin is pending (${engineVer}) — sidecar disabled, gate vacuously ok`);
    } else {
      add('PASS', 'engine.pin-self-consistent', `ENGINE_VERSION ${engineVer} + ${wantName} @ ${m[1].slice(0, 12)}… agree`);
    }
  }
}

if (engineVer) {
  const enginePinSha = (() => {
    const [line] = valueLines(engineShaText || '', 1);
    const m = /^([0-9a-f]{64})\s+\S+$/.exec(line || '');
    return m ? m[1] : '';
  })();
  const engineJar = join(ROOT, 'engine', `sqlv-engine-${engineVer}.jar`);
  if (!isFile(engineJar)) {
    add('SKIP', 'engine.jar-sha', `engine/sqlv-engine-${engineVer}.jar not in repo (normal — the runtime downloads it)`);
  } else if (!enginePinSha) {
    add('SKIP', 'engine.jar-sha', 'no usable sha256 pin — jar not compared');
  } else {
    const actual = sha256File(engineJar);
    if (actual === enginePinSha) {
      add('PASS', 'engine.jar-sha', `engine/sqlv-engine-${engineVer}.jar matches the pin (${actual.slice(0, 12)}…)`);
    } else {
      add('RED', 'engine.jar-sha', `engine/sqlv-engine-${engineVer}.jar is ${actual.slice(0, 12)}… but ENGINE_VERSION.sha256 pins ${enginePinSha.slice(0, 12)}…`);
    }
  }
}

{
  const frozen = baseline.engine?.frozenDays;
  const rec = baseline.engine?.recordedAt || baseline.recordedAt;
  const age = daysBetween(rec, TODAY);
  if (typeof frozen !== 'number') {
    add('WARN', 'engine.frozen-days', `baseline engine.frozenDays unreadable: '${frozen}'`);
  } else {
    const effective = frozen + (age === null ? 0 : age);
    const detail = `frozen ${frozen} day(s) at baseline (${rec}) + ${age === null ? '?' : age} since → ${effective} day(s) as of ${TODAY}; threshold 14`;
    if (effective > 14) add('WARN', 'engine.frozen-days', `engine pin looks stale: ${detail}`);
    else add('PASS', 'engine.frozen-days', `engine pin is fresh: ${detail}`);
  }
}

// --- cases parity ---
const rustRunner = join(ROOT, 'tests', 'cases_parity.rs');
const casesJsonl = join(ROOT, 'cases', 'cases.jsonl');
if (!isFile(rustRunner)) {
  add('RED', 'cases.rust-side-runner', 'tests/cases_parity.rs missing — no parity harness at all');
} else if (!isFile(casesJsonl)) {
  add('WARN', 'cases.rust-side-runner', 'tests/cases_parity.rs present but cases/cases.jsonl missing — no cases to replay');
} else {
  const n = readText(casesJsonl).split(/\r?\n/).filter((l) => l.trim() !== '').length;
  add('PASS', 'cases.rust-side-runner', `tests/cases_parity.rs present; cases/cases.jsonl has ${n} case(s)`);
}

{
  const originalRunnerFile = join(ROOT, 'contracts', 'fixtures', 'parity.jsonl');
  const flagged = baseline.casesParity?.originalSideRunner === true;
  if (isFile(originalRunnerFile) && flagged) {
    add('PASS', 'cases.original-side-runner', `contracts/fixtures/parity.jsonl present — parity is two-way`);
  } else if (isFile(originalRunnerFile)) {
    add(
      'WARN',
      'cases.original-side-runner',
      `contracts/fixtures/parity.jsonl present but the baseline still records originalSideRunner=false — refresh the baseline`,
    );
  } else {
    add(
      'WARN',
      'cases.original-side-runner',
      `no contracts/fixtures/parity.jsonl — parity is one-way (Rust side only); original IntelliJ side has no runner yet`,
    );
  }
}

// ---------------------------------------------------------------------------
// 汇总与输出
// ---------------------------------------------------------------------------
const summary = { pass: 0, warn: 0, red: 0, skip: 0 };
for (const r of readings) summary[r.level.toLowerCase()] += 1;

if (JSON_OUT) {
  console.log(
    JSON.stringify(
      {
        root: ROOT,
        baseline: BASELINE_PATH,
        today: TODAY,
        pinned: {
          pluginApi: pinnedApiRaw,
          cargoTag,
          cargoLockTag: lockTag,
          cargoLockRev: lockRev,
          agentJarSha: agentSha,
          engineVersion: engineVer,
        },
        baselineRecordedAt: baseline.recordedAt,
        readings,
        summary,
      },
      null,
      2,
    ),
  );
} else {
  console.log(`drift-probe: root=${ROOT} today=${TODAY} baseline=${BASELINE_PATH} (recorded ${baseline.recordedAt})`);
  for (const r of readings) console.log(`[${r.level}] ${r.name}: ${r.detail}`);
  console.log(`drift-probe: ${summary.pass} pass, ${summary.warn} warn, ${summary.red} red, ${summary.skip} skip`);
}

process.exit(STRICT && summary.red > 0 ? 1 : 0);
