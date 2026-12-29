#!/usr/bin/env bash
# scripts/release-preflight.sh 的自测。
#
# 用法：bash scripts/release-preflight.test.sh
#
# 为什么有它：本脚本的用法注释曾写着 `[--self-test]`，而脚本只认 `--pre-tag`——
# 照着敲的人会拿到一次普通全 PASS（= 什么都没自证），误以为自证过了。没人跑过的
# 自证就是一句注释，所以这里改成真能跑的东西。
#
# 夹具方式：每个用例在临时目录里造一个最小仓库骨架（`plugin.toml`、`Cargo.toml`、
# `Cargo.lock`、`settings/about.json`、`src/settings.rs`、`scripts/acceptance/checks.json`、
# `CHANGELOG.md`、`market/index.json`），把**真脚本**（$gate 的副本，不是它的改写版）
# 放进 `<夹具>/scripts/release-preflight.sh`——脚本按 BASH_SOURCE 定位根目录——再
# `git init` 一下，第 4 段 tag 检查才测得到（没有 `.git` 它就只打一行 SKIP）。断言只看
# 退出码与文案，不碰仓库本体。
#
# 用例分布：a 全绿 / b CHANGELOG 段名·正文·占位 / c 索引 version·engine·digest·缺条目
# ·坏 JSON·文件缺 / d 版本号不一致 / e tag 祖先链 / g 已发布 tag 之后的索引比对基准
# （发版后复查态）/ f 防回转（本仓自己）。
# 每个负数用例都先被造坏、再断言它确实红——绿着回来的用例（a、e2、e3、g1、f）是正例，
# 用来钉住「改对了也不许误报」。
#
# 覆盖面的实话（别把这里的全绿读成「六处都守住了」）：六处版本号里 preflight 只读
# ①②（`plugin.toml`、`Cargo.toml`）；③ `Cargo.lock`、④ `settings/about.json`、
# ⑤ `src/settings.rs`、⑥ `scripts/acceptance/checks.json` 由别处守（`cargo metadata`
# 跟改、`cargo test settings::`、验收夹具）。所以 d 只有两条夹具会红；把 ③–⑥ 弄岔，
# **这道闸看不见**。哪天给 preflight 补上 ③–⑥，就把 d 扩成逐处一条。
#
# 退出：全部断言通过为 0，任一失败为 1。
set -uo pipefail

root="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
gate="$root/scripts/release-preflight.sh"

if [[ ! -f "$gate" ]]; then
  echo "fail: gate script missing: $gate" >&2
  exit 1
fi

work="$(mktemp -d "${TMPDIR:-/tmp}/mpsv-preflight.XXXXXX")"
trap 'rm -rf "$work"' EXIT

pass=0
fail=0

# 「将发的版本」与「上一版」：日期制，年月日不补前导零。
RUN=2026.12.7
PREV=2026.12.6
# 索引 digest 只要「非空」，但断言里会看 12 位前缀，所以用个形状真实的。
DIGEST=ca26e64d542a7b2176d9715d097f95da1bb7fa5b395fc176323ed06594b35281

die_fixture() {
  echo "fail: fixture setup: $*" >&2
  exit 1
}

# ---------- 夹具的零件 ----------

# write_versions <dir> <version>（六处一次写成同一个值）
write_versions() {
  local dir="$1" ver="$2"
  cat > "$dir/plugin.toml" <<EOF
id = "songrenshuo.mybatis-sql-visualizer"
name = "MyBatis SQL Visualizer"
version = "$ver"
engines.openidea = "^1.21"
EOF
  cat > "$dir/Cargo.toml" <<EOF
[package]
name = "openidea-plugin-mybatis-plus-sql-visualizer"
version = "$ver"
edition = "2024"
publish = false
EOF
  cat > "$dir/Cargo.lock" <<EOF
version = 4

[[package]]
name = "openidea-plugin-mybatis-plus-sql-visualizer"
version = "$ver"
EOF
  cat > "$dir/settings/about.json" <<EOF
{
  "properties": {
    "about.buildNumber": {
      "type": "string",
      "title": "内部构建号",
      "default": "$ver · engine 0.1.0 · sha256 $DIGEST"
    }
  }
}
EOF
  cat > "$dir/src/settings.rs" <<EOF
/// \`about.buildNumber\` 的默认值：插件版本 + 锁定的引擎摘要。
pub const ABOUT_BUILD_NUMBER: &str =
    "$ver · engine 0.1.0 · sha256 $DIGEST";
EOF
  cat > "$dir/scripts/acceptance/checks.json" <<EOF
{
  "version": "$ver"
}
EOF
}

# write_changelog <dir> <段名行> [正文；空 = 正文为空]
write_changelog() {
  local dir="$1" heading="$2" body="${3-}"
  {
    printf '# 变更日志\n\n'
    printf '%s\n\n' "$heading"
    if [[ -n "$body" ]]; then printf '%s\n\n' "$body"; fi
    printf '## [%s]\n\n- 上一版的正文\n' "$PREV"
  } > "$dir/CHANGELOG.md"
}

# write_index <dir> <version> <engine> [digest]
# 第一段故意放一个别的插件：脚本按 id 前缀找自己那条，找错了会在这里露馅。
write_index() {
  local dir="$1" ver="$2" engine="$3" digest="${4-$DIGEST}"
  mkdir -p "$dir/market"
  cat > "$dir/market/index.json" <<EOF
{
  "schema": 1,
  "plugins": [
    {
      "id": "openidea.other-plugin",
      "name": "Other Plugin",
      "version": "0.1.0",
      "engine": "^1.20",
      "digest": "ffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffff"
    },
    {
      "id": "songrenshuo.mybatis-sql-visualizer",
      "name": "MyBatis SQL Visualizer",
      "version": "$ver",
      "engine": "$engine",
      "digest": "$digest"
    }
  ]
}
EOF
}

# fixture <名字> [版本] —— 造一个全绿的夹具仓库，返回它的目录
fixture() {
  local name="$1" ver="${2:-$RUN}" dir="$work/$1"
  mkdir -p "$dir/scripts/acceptance" "$dir/settings" "$dir/src" "$dir/market"
  cp "$gate" "$dir/scripts/release-preflight.sh" || die_fixture "copy gate -> $dir"
  write_versions "$dir" "$ver"
  write_changelog "$dir" "## [$ver]" $'- fixture 段第一条\n- fixture 段第二条'
  write_index "$dir" "$ver" "^1.21"
  (
    cd "$dir" || exit 1
    git init -q -b main . &&
      git -c user.name=fixture -c user.email=fixture@example.invalid \
          -c commit.gpgsign=false commit -q --allow-empty -m fixture
  ) >/dev/null 2>&1 || die_fixture "$name: git init/commit failed"
  echo "$dir"
}

# 六处里「只改了一处」：把 ①plugin.toml 抬到新版本，其余五处留在旧值。
set_plugin_version() {
  sed -i "s/^version = \".*\"\$/version = \"$2\"/" "$1/plugin.toml"
}

# set_cargo_version <dir> <version>：把 ②Cargo.toml 单独改岔
set_cargo_version() {
  sed -i "s/^version = \".*\"\$/version = \"$2\"/" "$1/Cargo.toml"
}

# tag_on_side_branch <dir> <tag> —— 在旁支上打 tag 再回到 main：tag 存在但不在 HEAD 祖先链上
tag_on_side_branch() {
  local dir="$1" ver="$2"
  (
    cd "$dir" || exit 1
    git checkout -q -b side &&
      git -c user.name=fixture -c user.email=fixture@example.invalid \
          -c commit.gpgsign=false commit -q --allow-empty -m side &&
      git tag "$ver" &&
      git checkout -q main
  ) >/dev/null 2>&1 || die_fixture "$dir: side-branch tag setup failed"
}

# tag_on_head <dir> <tag> —— tag 就在 HEAD 的历史里（发版后复查的状态）
tag_on_head() {
  local dir="$1" ver="$2"
  ( cd "$dir" && git tag "$ver" ) >/dev/null 2>&1 ||
    die_fixture "$dir: git tag failed"
}

# commit_worktree <dir> <msg> —— 把夹具当前全部文件提交进去。
# fixture() 的首次提交是 `--allow-empty`（文件还没入库），而「已发布 tag」这一组用例要
# 让 tag 上真有 plugin.toml 可读，所以先把文件提交了再打 tag。
commit_worktree() {
  local dir="$1" msg="$2"
  (
    cd "$dir" || exit 1
    git add -A &&
      git -c user.name=fixture -c user.email=fixture@example.invalid \
          -c commit.gpgsign=false commit -q -m "$msg"
  ) >/dev/null 2>&1 || die_fixture "$dir: commit_worktree failed"
}

# set_plugin_engines <dir> <engine> —— 只改 ①plugin.toml 的 engines.openidea
# （基线抬升提交就长这样：engines 抬了、版本号不动）
set_plugin_engines() {
  sed -i "s/^engines\.openidea = \".*\"\$/engines.openidea = \"$2\"/" "$1/plugin.toml"
}

# ---------- 断言 ----------

last_out=""
last_rc=0

# check <用例名> <期望退出码> <仓库目录> [输出里应出现的子串] [脚本额外参数…]
check() {
  local name="$1" want="$2" dir="$3" needle="${4:-}"
  shift 4 2>/dev/null || shift $#
  last_out="$(bash "$dir/scripts/release-preflight.sh" "$@" 2>&1)"
  last_rc=$?
  if [[ "$last_rc" -ne "$want" ]]; then
    echo "fail: $name — exit $last_rc, want $want"
    sed 's/^/      /' <<< "$last_out"
    fail=$((fail + 1))
    return
  fi
  if [[ -n "$needle" ]] && ! grep -qF -- "$needle" <<< "$last_out"; then
    echo "fail: $name — output does not contain: $needle"
    sed 's/^/      /' <<< "$last_out"
    fail=$((fail + 1))
    return
  fi
  pass=$((pass + 1))
}

# incl <用例名> <应出现的子串> —— 用上一条 check 抓到的那次输出
incl() {
  local name="$1" needle="$2"
  if ! grep -qF -- "$needle" <<< "$last_out"; then
    echo "fail: $name — output does not contain: $needle"
    sed 's/^/      /' <<< "$last_out"
    fail=$((fail + 1))
    return
  fi
  pass=$((pass + 1))
}

# refute <用例名> <不该出现的子串> —— 「全绿」不能靠「跳过一半」换：光看 exit 0 分不出来
refute() {
  local name="$1" needle="$2"
  if grep -qF -- "$needle" <<< "$last_out"; then
    echo "fail: $name — output must not contain: $needle"
    sed 's/^/      /' <<< "$last_out"
    fail=$((fail + 1))
    return
  fi
  pass=$((pass + 1))
}

# --- a: 六处一致 + CHANGELOG 段名精确 + 索引对齐 + tag 未被占用 = 全绿 ---------
a="$(fixture a)"
check "a: a consistent repo exits 0" 0 "$a" "结论：可以打 tag"
incl "a: the two version numbers are reported as equal" \
  "PASS  Cargo.toml 版本与 plugin.toml 一致"
incl "a: the CHANGELOG section is found with a non-empty body" \
  "PASS  CHANGELOG 有 '## [$RUN]' 段，正文 2 行非空"
incl "a: no 「尚未发行」 placeholder" "PASS  CHANGELOG 段内没有「尚未发行」残留"
incl "a: the index entry is ours, with the bumped engine" \
  "PASS  market/index.json：songrenshuo.mybatis-sql-visualizer $RUN engine=^1.21 digest=ca26e64d542a"
incl "a: the tag is free" "PASS  tag '$RUN' 未被占用"
refute "a: no blocking line in an all-green run" "FAIL  "
refute "a: no warning in an all-green run" "WARN  "

# --- b: 段名写成 `## [Unreleased — X]` —— release.yml 的 awk 匹配不到 ---------
# 这是本脚本存在的第 1 个理由：正文**空**发出去，CI 不报错。
b="$(fixture b)"
write_changelog "$b" "## [Unreleased — $RUN]" $'- fixture 段第一条\n- fixture 段第二条'
check "b: an 'Unreleased' heading is refused" 1 "$b" "FAIL  CHANGELOG 找不到 '## [$RUN]' 或正文为空"
refute "b: it does not claim the section is fine" "PASS  CHANGELOG 有 '## [$RUN]' 段"
incl "b: the run is blocked" "结论：有阻塞项"

# --- b2: 段名对、正文只有空行 -------------------------------------------------
b2="$(fixture b2)"
write_changelog "$b2" "## [$RUN]" ""
check "b2: an empty section body is refused" 1 "$b2" "或正文为空"

# --- b3: 段里还留着「尚未发行」 ----------------------------------------------
b3="$(fixture b3)"
write_changelog "$b3" "## [$RUN]" $'- fixture 段第一条\n- 尚未发行，等正式版再补'
check "b3: a 「尚未发行」 leftover is refused" 1 "$b3" "仍写着「尚未发行」"
incl "b3: the heading itself is still accepted" "PASS  CHANGELOG 有 '## [$RUN]' 段"

# --- c1/c2: 索引 engine 没跟着版本抬 —— --pre-tag 只 WARN，不带参数硬失败 ----
# 这是本脚本存在的第 2 个理由：发 1.21 基线的新版时只改 version 不改 engine，
# 市场页继续显示 ^1.20，用户装到 1.20 宿主上必然失败。
c1="$(fixture c1)"
write_index "$c1" "$RUN" "^1.20"
check "c1: a stale engine is only a warning with --pre-tag" 0 "$c1" \
  "WARN  market/index.json" --pre-tag
incl "c1: the warning names both values" "engine 是 '^1.20'，应为 '^1.21'"
incl "c1: the warning says it is waiting for the backfill" "（--pre-tag：待发版后回填）"
refute "c1: --pre-tag does not turn it into a blocker" "FAIL  "

c2="$(fixture c2)"
write_index "$c2" "$RUN" "^1.20"
check "c2: the same stale engine blocks without --pre-tag" 1 "$c2" \
  "FAIL  market/index.json：engine 是 '^1.20'，应为 '^1.21'"
refute "c2: it is not merely a warning" "WARN  market/index.json"

# --- c3: 索引 version 没抬（只改了 engine 的反方向） -------------------------
c3="$(fixture c3)"
write_index "$c3" "$PREV" "^1.21"
check "c3: a stale index version blocks" 1 "$c3" \
  "version 是 '$PREV'，应为 '$RUN'"

# --- c4: digest 为空（回填漏了，市场页会挂个空哈希） -------------------------
c4="$(fixture c4)"
write_index "$c4" "$RUN" "^1.21" ""
check "c4: an empty digest blocks" 1 "$c4" "digest 为空"

# --- c5: 索引里没有本插件那条 -------------------------------------------------
c5="$(fixture c5)"
cat > "$c5/market/index.json" <<'EOF'
{
  "schema": 1,
  "plugins": [
    { "id": "openidea.other-plugin", "version": "0.1.0", "engine": "^1.20", "digest": "ffff" }
  ]
}
EOF
check "c5: a missing index entry blocks" 1 "$c5" "索引里找不到本插件的条目"

# --- c6: 索引是坏 JSON（手工改坏 / 冲突残留） ---------------------------------
c6="$(fixture c6)"
printf '{"schema": 1, "plugins": [\n' > "$c6/market/index.json"
check "c6: broken JSON is reported as unparsable" 1 "$c6" \
  "market/index.json：无法解析 market/index.json"

# --- c7: 索引文件整个不见了 ---------------------------------------------------
c7="$(fixture c7)"
rm -f "$c7/market/index.json"
check "c7: a missing index file blocks" 1 "$c7" "找不到 market/index.json"

# --- d1: ②Cargo.toml 单独落后（plugin.toml 抬了、它没抬） --------------------
d1="$(fixture d1)"
set_cargo_version "$d1" "$PREV"
check "d1: a stale Cargo.toml version blocks" 1 "$d1" \
  "Cargo.toml 版本是 '$PREV'，plugin.toml 是 '$RUN'"
refute "d1: the equality line is gone" "PASS  Cargo.toml 版本与 plugin.toml 一致"
incl "d1: the other checks still pass (one red dot only)" \
  "PASS  CHANGELOG 有 '## [$RUN]' 段"

# --- d2: 六处只改了 ①plugin.toml（现实里最常见的漏改方向） -------------------
# CHANGELOG 新段、索引 version/engine 会跟着红——这正是「一处改了、五处没改」的样子。
d2="$(fixture d2 "$PREV")"
set_plugin_version "$d2" "$RUN"
check "d2: bumping only plugin.toml blocks" 1 "$d2" \
  "Cargo.toml 版本是 '$PREV'，plugin.toml 是 '$RUN'"
incl "d2: the missing CHANGELOG section is caught" "找不到 '## [$RUN]' 或正文为空"
incl "d2: the stale index version is caught" "version 是 '$PREV'，应为 '$RUN'"
refute "d2: it is not allowed to look releasable" "结论：可以打 tag"

# --- e1: tag 已存在但不在 HEAD 祖先链上（旁支上打过的同名 tag） --------------
e1="$(fixture e1)"
tag_on_side_branch "$e1" "$RUN"
check "e1: a tag off the history blocks" 1 "$e1" \
  "FAIL  tag '$RUN' 已存在但不在当前 HEAD 的历史里"

# --- e2: tag 已存在且在当前历史里（发版后复查的正常状态） ---------------------
# 正例：回填索引之后 tag 必然存在，用祖先判定而不是相等判定，别误报。
e2="$(fixture e2)"
tag_on_head "$e2" "$RUN"
check "e2: a tag on the history is accepted" 0 "$e2" \
  "PASS  tag '$RUN' 已存在且在当前历史里（发版后复查）"
refute "e2: it is not reported as taken" "未被占用"

# --- e3: 夹具不是 git 仓库 —— 打 SKIP 且不算红，但必须**说出来** -------------
e3="$(fixture e3)"
rm -rf "$e3/.git"
check "e3: a non-git checkout skips the tag check out loud" 0 "$e3" \
  "SKIP  tag 检查（不在 git 仓库里）"
refute "e3: it does not pretend the tag was free" "PASS  tag '"

# --- g: 已发布 tag 之后又抬了基线（发版后复查态） -----------------------------
# 这一组的由来：索引条目描述的是**已发布的那个包**，而基线抬升提交（engines 抬了、
# 版本号不动）让工作树的 plugin.toml 与它必然不等。拿工作树去比索引，在两次发行之间
# 必然假红——2026-12-25 抬到 ^1.26 之后，本仓就是这么红的。
# 语义：tag 已存在且在当前历史里时，索引 engine 以 tag 上的 plugin.toml 为准；tag 不存在
# 时仍以工作树为准，判据一点不放宽（g3 钉这一条）。

# --- g1: tag 与索引一致（tag ^1.21 / 索引 ^1.21），工作树已抬到 ^1.26 → 绿 ------
g1="$(fixture g1)"
commit_worktree "$g1" "release $RUN"
tag_on_head "$g1" "$RUN"
set_plugin_engines "$g1" "^1.26"
commit_worktree "$g1" "抬基线到 ^1.26"
check "g1: the index is compared with the released tag, not the worktree" 0 "$g1" \
  "PASS  market/index.json：songrenshuo.mybatis-sql-visualizer $RUN engine=^1.21 digest=ca26e64d542a"
incl "g1: the post-release tag state is reported" \
  "PASS  tag '$RUN' 已存在且在当前历史里（发版后复查）"
incl "g1: the basis switch is said out loud, not silent" \
  "INFO  工作树 engines.openidea 是 '^1.26'，已发布 tag '$RUN' 上是 '^1.21'"
refute "g1: the raised worktree engines is not demanded of the index" "应为 '^1.26'"
refute "g1: nothing blocks in a post-release review state" "FAIL  "
refute "g1: it is not downgraded to a warning" "WARN  "

# --- g2: tag 与索引不一致（tag ^1.21 / 索引 ^1.20），工作树恰好等于索引 → 红 ---
# 工作树故意设成与索引相同：如果实现「读不到 tag 就退回工作树」，或者干脆还拿工作树
# 比对，这条会假绿。红文案里点名 '^1.21' 才证明基准确实换成了 tag 上的值。
g2="$(fixture g2)"
commit_worktree "$g2" "release $RUN"
tag_on_head "$g2" "$RUN"
write_index "$g2" "$RUN" "^1.20"
set_plugin_engines "$g2" "^1.20"
commit_worktree "$g2" "工作树改成与索引一致"
check "g2: a tag/index engine mismatch still blocks" 1 "$g2" \
  "FAIL  market/index.json：engine 是 '^1.20'，应为 '^1.21'"
incl "g2: the expected value comes from the tag" \
  "已发布 tag '$RUN' 上是 '^1.21'"
refute "g2: it is not passed off as releasable" "结论：可以打 tag"

# --- g3: 没有 tag（正常发版前）→ 原严格比对，拿工作树的 engines 当判据 ---------
# 防的是「为了让 g1 变绿而把判据放宽」：这里 tag 不存在，索引比工作树旧就必须红。
g3="$(fixture g3)"
set_plugin_engines "$g3" "^1.26"
commit_worktree "$g3" "抬基线到 ^1.26（还没打 tag）"
write_index "$g3" "$RUN" "^1.21"
check "g3: without a tag the worktree engines is still the yardstick" 1 "$g3" \
  "FAIL  market/index.json：engine 是 '^1.21'，应为 '^1.26'"
incl "g3: the tag is still reported as free" "PASS  tag '$RUN' 未被占用"
refute "g3: no tag means no tag-basis note" "已发布 tag"

# --- f: 防回转 —— 本仓自己跑得绿（有人把段名写岔、或索引没回填，这条就红） ---
# 用 --pre-tag：版本号抬起来到索引回填之间，索引差异本来就该只是 WARN。
check "f: the repository's own release state passes --pre-tag" 0 "$root" \
  "结论：可以打 tag" --pre-tag

printf '\n%d passed, %d failed\n' "$pass" "$fail"
(( fail == 0 ))