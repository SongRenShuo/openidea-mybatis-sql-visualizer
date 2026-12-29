#!/usr/bin/env bash
# 发版前置检查：把「只有人记得才会做」的几件事变成机械判定。
#
# 为什么需要它（2026-12-06 两次踩坑）：
#   1. `release.yml` 用 awk 精确匹配 `## [<版本号>]` 从 CHANGELOG.md 取 Release 正文。
#      段名写成 `## [Unreleased — 2026.12.6]` 时，awk 匹配不到，Release 正文**是空的**，
#      而且 CI 不报错——静默发出去。
#   2. `market/index.json` 里自己那一条的 `engine` 是**逐条**的。发 1.21 基线的新版本时
#      只改 version 不改 engine，市场页会继续显示 `^1.20`，用户装到 1.20 宿主上必然失败。
#
# 第 2 条在**两次发行之间**有一处必须分清的语义（2026-12-25 基线抬升后暴露的假红）：
#   索引条目描述的是**已发布的那个包**，工作树的 `plugin.toml` 在基线抬升提交里已经抬到
#   下一版基线（版本号不动，engines 抬了），于是拿工作树去比索引必然不等。索引本身不手改
#   （只在发版时由 `scripts/build-index.sh` 从签名包重写，见 docs/能力档.md R14）。
#   所以：**当前版本号的 tag 已存在**（= 已发布、处于「发版后复查」态）时，索引的 `engine`
#   以该 tag 上的 `plugin.toml` 为准比对；tag 不存在（正常发版前）时仍以工作树为准，判据
#   一点不放宽。工作树与 tag 的 engines 不同会打一行 INFO 说明，不静默换基准。
#
# 用法：
#   bash scripts/release-preflight.sh             # 发完包、回填索引之后再跑（索引差异必须为 0）
#   bash scripts/release-preflight.sh --pre-tag   # 打 tag 之前跑（索引差异降级为 WARN）
#   自测：bash scripts/release-preflight.test.sh  # 夹具仓库里逐条证明这些红/绿判得对
#
# （这里原本写着 `[--self-test]`，而脚本只认 `--pre-tag`——照着敲会拿到一次普通全
#    PASS，误以为自证过了。自证在兄弟脚本 release-preflight.test.sh 里，不在这里。）
#
# 退出码：0 = 可以打 tag；1 = 有阻塞项（逐条打印原因）。
#
# 注意：这个脚本**不检查包哈希**。按 .agents/skills/openidea-release-workflow §0 的
# 单一构建者铁律，包只能由 CI 构建，digest 在 release.yml 跑完之后才回填——那一步由
# 人在发版后完成，见 docs/发行说明 里的检查清单。

set -u

# `--pre-tag`：打 tag 之前跑。索引里的 version/engine/digest 此刻**必然**还是上一版
# （digest 只能等 CI 出包后才有），所以这组检查降级为 WARN，其余仍硬失败。
# 发完包、回填索引之后，再不带参数跑一次，那时索引差异才必须为 0。
PRE_TAG=0
[ "${1:-}" = "--pre-tag" ] && PRE_TAG=1

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
cd "$ROOT" || exit 1

fail=0
ok()   { printf 'PASS  %s\n' "$1"; }
bad()  { printf 'FAIL  %s\n' "$1"; fail=1; }
warn() { printf 'WARN  %s\n' "$1"; }
# INFO：不改判定，只把「这次是按什么基准判的」说出来——静默换基准等于偷偷放宽。
info() { printf 'INFO  %s\n' "$1"; }
# 索引检查：打 tag 前只告警，回填后必须硬过。
index_bad() { if [ "$PRE_TAG" -eq 1 ]; then warn "$1（--pre-tag：待发版后回填）"; else bad "$1"; fi; }

# ---------- 读取版本与清单 ----------
toml_version() {
  sed -n 's/^version = "\(.*\)"$/\1/p' "$1" | head -1
}

PLUGIN_TOML="plugin.toml"
CARGO_TOML="Cargo.toml"
CHANGELOG="CHANGELOG.md"
INDEX="market/index.json"

[ -f "$PLUGIN_TOML" ] || { echo "找不到 $PLUGIN_TOML"; exit 1; }

VERSION="$(toml_version "$PLUGIN_TOML")"
ENGINES="$(sed -n 's/^engines\.openidea = "\(.*\)"$/\1/p' "$PLUGIN_TOML" | head -1)"

if [ -z "${VERSION:-}" ]; then
  echo "无法从 $PLUGIN_TOML 读取 version"
  exit 1
fi

echo "版本 $VERSION，engines.openidea $ENGINES"
echo

# ---------- 0. 当前版本号的 tag 状态：决定索引 engine 以谁为准 ----------
# 三种状态：
#   ancestor    tag 已存在且在当前 HEAD 历史里 = 已发布、「发版后复查」态 → 索引按 tag 比对
#   off-history tag 已存在但不在历史里（旁支上打过的同名 tag） → 第 4 段硬失败，索引仍按工作树
#   none        tag 不存在 = 正常发版前 → 索引按工作树严格比对（判据不变）
#   no-git      不在 git 仓库里 → 第 4 段 SKIP，索引按工作树
TAG_STATE="none"
TAG_ENGINES=""
if git rev-parse --git-dir >/dev/null 2>&1; then
  if [ -n "$(git tag -l "$VERSION")" ]; then
    if git merge-base --is-ancestor "$VERSION" HEAD 2>/dev/null; then
      TAG_STATE="ancestor"
      # 已发布包里的 plugin.toml 才是索引条目该对齐的那一份。
      TAG_ENGINES="$(git show "$VERSION:$PLUGIN_TOML" 2>/dev/null \
        | sed -n 's/^engines\.openidea = "\(.*\)"$/\1/p' | head -1)"
    else
      TAG_STATE="off-history"
    fi
  fi
else
  TAG_STATE="no-git"
fi

# 索引 engine 的比对基准：发版后复查态取已发布 tag 上的值，其余取工作树。
INDEX_ENGINES="$ENGINES"
if [ "$TAG_STATE" = "ancestor" ]; then
  if [ -n "$TAG_ENGINES" ]; then
    INDEX_ENGINES="$TAG_ENGINES"
    if [ "$TAG_ENGINES" != "$ENGINES" ]; then
      info "工作树 engines.openidea 是 '$ENGINES'，已发布 tag '$VERSION' 上是 '$TAG_ENGINES'——索引条目按 tag 上的值比对（工作树已抬到下一版基线）"
    fi
  else
    info "读不到已发布 tag '$VERSION' 上 $PLUGIN_TOML 的 engines.openidea，索引条目仍按工作树比对"
  fi
fi

# ---------- 1. 两处版本号逐字一致 ----------
CARGO_VERSION="$(toml_version "$CARGO_TOML")"
if [ "$VERSION" = "$CARGO_VERSION" ]; then
  ok "Cargo.toml 版本与 plugin.toml 一致"
else
  bad "Cargo.toml 版本是 '$CARGO_VERSION'，plugin.toml 是 '$VERSION'"
fi

# ---------- 2. CHANGELOG 有精确段名，且正文非空 ----------
# 与 release.yml 用同一条 awk：段名必须逐字等于版本号。
BODY_LINES="$(awk -v ver="$VERSION" '
  BEGIN { want = "## [" ver "]"; p = 0 }
  { if (p && substr($0, 1, 4) == "## [") exit
    if (index($0, want) == 1) { p = 1; next }
    if (p) print }' "$CHANGELOG" | grep -c '[^[:space:]]')"

if [ "${BODY_LINES:-0}" -gt 0 ]; then
  ok "CHANGELOG 有 '## [$VERSION]' 段，正文 $BODY_LINES 行非空"
else
  bad "CHANGELOG 找不到 '## [$VERSION]' 或正文为空——release.yml 会发出空正文（且不报错）"
fi

# 段里不该再留着「尚未发行」这类占位说明
if awk -v ver="$VERSION" '
  BEGIN { want = "## [" ver "]"; p = 0 }
  { if (p && substr($0, 1, 4) == "## [") exit
    if (index($0, want) == 1) { p = 1; next }
    if (p) print }' "$CHANGELOG" | grep -q '尚未发行'; then
  bad "CHANGELOG 的 $VERSION 段里仍写着「尚未发行」，发版前要删掉"
else
  ok "CHANGELOG 段内没有「尚未发行」残留"
fi

# ---------- 3. market/index.json 自己那一条 ----------
# `engine` 比对基准是 $INDEX_ENGINES：发版后复查态取已发布 tag 上的值（索引描述的就是那个
# 包），正常发版前取工作树的值。`version` 两边同源（基线抬升不动版本号），照旧比 $VERSION。
if [ ! -f "$INDEX" ]; then
  bad "找不到 $INDEX"
else
  # 用 python 读 JSON：bash 里解析 JSON 只会出错。
  # 挑解释器：CI 上通常只有 python3，Windows 本机的 python3 可能是裁剪版，`py` 是
  # Windows 启动器。挑第一个真能 import json 的；一个都没有就判不了——判不了不能
  # 当已校验，所以走下面的 error 分支（口径与 scripts/check-agent-approval.sh 一致）。
  PY_JSON=""
  for cand in python3 python py; do
    if "$cand" -c 'import json' >/dev/null 2>&1; then PY_JSON="$cand"; break; fi
  done

  if [ -z "$PY_JSON" ]; then
    INDEX_REPORT="error	没有能读 JSON 的 python（试过 python3 / python / py）"
  else
  INDEX_REPORT="$("$PY_JSON" - "$INDEX" "$VERSION" "$INDEX_ENGINES" <<'PY'
import json, sys

# Windows 控制台默认 GBK，中文会被打成乱码；这里强制 UTF-8。
try:
    sys.stdout.reconfigure(encoding="utf-8", errors="replace")
except AttributeError:  # Python < 3.7
    pass

path, version, engines = sys.argv[1], sys.argv[2], sys.argv[3]
with open(path, encoding="utf-8") as fh:
    data = json.load(fh)

plugin_id = None
# 包内 id 以 plugin.toml 为准，这里从索引里按名字找我们那条。
entry = None
for p in data.get("plugins", []):
    if p.get("id", "").startswith("songrenshuo.mybatis"):
        entry = p
        plugin_id = p.get("id")
        break

if entry is None:
    print("missing\t索引里找不到本插件的条目")
    sys.exit(0)

problems = []
if entry.get("version") != version:
    problems.append("version 是 %r，应为 %r" % (entry.get("version"), version))
if (entry.get("engine") or "").strip() != engines:
    problems.append("engine 是 %r，应为 %r" % (entry.get("engine"), engines))
if not (entry.get("digest") or "").strip():
    problems.append("digest 为空")
if problems:
    print("bad\t" + "；".join(problems))
else:
    print("ok\t%s %s engine=%s digest=%s…" % (
        plugin_id, entry.get("version"), entry.get("engine"), (entry.get("digest") or "")[:12]))
PY
)" || INDEX_REPORT="error	无法解析 $INDEX"
  fi

  case "$INDEX_REPORT" in
    ok*)      ok "market/index.json：${INDEX_REPORT#ok	}" ;;
    bad*)     index_bad "market/index.json：${INDEX_REPORT#bad	}" ;;
    missing*) index_bad "market/index.json：${INDEX_REPORT#missing	}" ;;
    *)        index_bad "market/index.json：${INDEX_REPORT#error	}" ;;
  esac
fi

# ---------- 4. tag 未被占用 ----------
case "$TAG_STATE" in
  ancestor)
    # 发版后复查时 tag 必然存在；只要它在当前 HEAD 的历史里就是正常状态。
    # （发版后会再提交一次索引回填，HEAD 因此晚于 tag —— 用祖先判定，而不是相等。）
    ok "tag '$VERSION' 已存在且在当前历史里（发版后复查）" ;;
  off-history)
    bad "tag '$VERSION' 已存在但不在当前 HEAD 的历史里——别再打一次" ;;
  no-git)
    echo "SKIP  tag 检查（不在 git 仓库里）" ;;
  *)
    ok "tag '$VERSION' 未被占用" ;;
esac

echo
if [ "$fail" -ne 0 ]; then
  echo "结论：有阻塞项，先修再打 tag。"
  exit 1
fi

echo "结论：可以打 tag。发版后的 sha256 回填与索引 digest 更新见发行检查清单。"
exit 0
