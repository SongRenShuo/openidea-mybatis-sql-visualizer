#!/usr/bin/env bash
# scripts/verify-engine.sh 的自测。
#
# 用法：bash scripts/verify-engine.test.sh
#
# 在临时目录里造夹具仓库（每个夹具把自己的 scripts/verify-engine.sh 副本放进去，
# 脚本按 BASH_SOURCE 定位根目录，这样才测得到真脚本而不是它的改写版），断言退出码
# 与文案。
#
# 重点用例是「读不到 pin」那一族：`ENGINE_VERSION.sha256` 为空、缺失、多行、写成
# 目录、名字与版本不符时，脚本必须 exit 4 并说清原因，**不能**变成 `set -e` 抛出的
# 裸 exit 1（那读起来像崩溃，而且手里还攥着一个空摘要）。用例 d/e/f/g/h 就是钉这条。
#
# 退出：全部断言通过为 0，任一失败为 1。
set -uo pipefail

root="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
gate="$root/scripts/verify-engine.sh"

if [[ ! -f "$gate" ]]; then
  echo "fail: gate script missing: $gate" >&2
  exit 1
fi

work="$(mktemp -d "${TMPDIR:-/tmp}/sqlv-engine-pin.XXXXXX")"
trap 'rm -rf "$work"' EXIT

pass=0
fail=0

# check <用例名> <期望退出码> <仓库目录> [输出里应出现的子串] [额外参数…]
check() {
  local name="$1" want="$2" dir="$3" needle="${4:-}"
  shift 4 2>/dev/null || shift $#
  local out rc
  out="$(bash "$dir/scripts/verify-engine.sh" "$@" 2>&1)"
  rc=$?
  if [[ "$rc" -ne "$want" ]]; then
    echo "fail: $name — exit $rc, want $want"
    sed 's/^/      /' <<< "$out"
    fail=$((fail + 1))
    return
  fi
  if [[ -n "$needle" ]] && ! grep -qF -- "$needle" <<< "$out"; then
    echo "fail: $name — output does not contain: $needle"
    sed 's/^/      /' <<< "$out"
    fail=$((fail + 1))
    return
  fi
  pass=$((pass + 1))
}

sha_of() {
  sha256sum "$1" | awk '{print $1}'
}

# fixture <目录名> <版本> [pin 内容；缺省 = 用 jar 真摘要写一行]
# 造出 <dir>/engine/ENGINE_VERSION、<dir>/engine/sqlv-engine-<版本>.jar 与脚本副本。
fixture() {
  local name="$1" version="$2" pin="${3-}"
  local dir="$work/$name"
  mkdir -p "$dir/engine" "$dir/scripts"
  cp "$gate" "$dir/scripts/verify-engine.sh"
  printf '%s' "$version" > "$dir/engine/ENGINE_VERSION"
  printf 'engine-bytes-%s\n' "$name" > "$dir/engine/sqlv-engine-$version.jar"
  if [[ "$pin" == "-" ]]; then
    : # 不写 sha 文件（用例 e）
  elif [[ -n "$pin" ]]; then
    printf '%s' "$pin" > "$dir/engine/ENGINE_VERSION.sha256"
  else
    printf '%s  sqlv-engine-%s.jar\n' \
      "$(sha_of "$dir/engine/sqlv-engine-$version.jar")" "$version" \
      > "$dir/engine/ENGINE_VERSION.sha256"
  fi
  echo "$dir"
}

# --- a: 正常 pin，--pin-only -------------------------------------------------
a="$(fixture a 0.1.0)"
check "a: a well-formed pin passes --pin-only" 0 "$a" "pin ok (0.1.0," --pin-only

# --- b: 正常 pin + 摘要相符的 jar -------------------------------------------
b="$(fixture b 0.1.0)"
check "b: a matching jar verifies" 0 "$b" "engine: ok (0.1.0,"

# --- c: 摘要不符 -------------------------------------------------------------
c="$(fixture c 0.1.0)"
printf 'tampered\n' > "$c/engine/sqlv-engine-0.1.0.jar"
check "c: a wrong jar is refused" 5 "$c" "sha256 mismatch"

# --- d: pin 为空 -------------------------------------------------------------
# 空文件曾经是「读不到 → 裸 exit 1」的来源；必须是 4 且点明为空。
d="$(fixture d 0.1.0)"
: > "$d/engine/ENGINE_VERSION.sha256"
check "d: an empty pin fails loudly as 4" 4 "$d" "is empty" --pin-only

# --- e: pin 缺失 -------------------------------------------------------------
e="$(fixture e 0.1.0 -)"
check "e: a missing pin fails as 4" 4 "$e" "missing" --pin-only

# --- f: 只有换行 -------------------------------------------------------------
f="$(fixture f 0.1.0)"
printf '\n' > "$f/engine/ENGINE_VERSION.sha256"
check "f: a whitespace-only pin fails as 4" 4 "$f" "records no digest" --pin-only

# --- g: 多行（两个事实） -----------------------------------------------------
g="$(fixture g 0.1.0)"
{
  sha_of "$g/engine/sqlv-engine-0.1.0.jar"
  echo "  sqlv-engine-0.1.0.jar"
  echo "deadbeef"
} > "$g/engine/ENGINE_VERSION.sha256"
check "g: a second pin line is refused" 4 "$g" "more than one line" --pin-only

# --- h: pin 是目录（不可读） -------------------------------------------------
h="$(fixture h 0.1.0)"
rm -f "$h/engine/ENGINE_VERSION.sha256"
mkdir -p "$h/engine/ENGINE_VERSION.sha256"
check "h: an unreadable pin is 4, not a bare exit 1" 4 "$h" "not a regular file" --pin-only

# --- i: 摘要格式不对 ---------------------------------------------------------
i="$(fixture i 0.1.0 "deadbeef  sqlv-engine-0.1.0.jar")"
check "i: a short digest is malformed" 4 "$i" "malformed" --pin-only

# --- j: 文件名与版本不符（版本升了、pin 还是旧的） ---------------------------
j="$(fixture j 0.2.0)"
printf '%s  sqlv-engine-0.1.0.jar\n' "$(sha_of "$j/engine/sqlv-engine-0.2.0.jar")" \
  > "$j/engine/ENGINE_VERSION.sha256"
check "j: a stale jar name in the pin is refused" 4 "$j" "names 'sqlv-engine-0.1.0.jar'" --pin-only

# --- k: 版本不是 semver ------------------------------------------------------
k="$(fixture k 0.1.0)"
printf 'v0.1.0' > "$k/engine/ENGINE_VERSION"
check "k: a non-semver version is 2" 2 "$k" "not a semver" --pin-only

# --- l: ENGINE_VERSION 缺失 --------------------------------------------------
l="$(fixture l 0.1.0)"
rm -f "$l/engine/ENGINE_VERSION"
check "l: a missing version file is 2" 2 "$l" "ENGINE_VERSION missing" --pin-only

# --- m: jar 缺失（完整模式） -------------------------------------------------
m="$(fixture m 0.1.0)"
rm -f "$m/engine/sqlv-engine-0.1.0.jar"
check "m: a missing jar is 3" 3 "$m" "jar not found"

# --- n: 待定 pin（0.0.0-*）保持 0 -------------------------------------------
n="$(fixture n 0.0.0-pending)"
check "n: a pending pin passes" 0 "$n" "pin is pending" --pin-only

# --- n2: SQLV_ENGINE_JAR 优先，旧 MPSV_ENGINE_JAR 回落 -----------------------
n2="$(fixture n2 0.1.0)"
cp "$n2/engine/sqlv-engine-0.1.0.jar" "$work/n2-external.jar"
rm -f "$n2/engine/sqlv-engine-0.1.0.jar"
for pair in \
  "SQLV_ENGINE_JAR=$work/n2-external.jar MPSV_ENGINE_JAR=$work/absent.jar" \
  "MPSV_ENGINE_JAR=$work/n2-external.jar"; do
  out="$(env $pair bash "$n2/scripts/verify-engine.sh" 2>&1)"
  rc=$?
  if [[ "$rc" -eq 0 ]] && grep -qF "engine: ok (0.1.0," <<< "$out"; then
    pass=$((pass + 1))
  else
    echo "fail: engine jar env override ($pair) — exit $rc, want 0"
    sed 's/^/      /' <<< "$out"
    fail=$((fail + 1))
  fi
done

# --- o: 仓里真 pin（防回转：有人清空或改岔 sha 文件，这条就红） --------------
check "o: the repository's own pin passes" 0 "$root" "pin ok (" --pin-only

printf '\n%d passed, %d failed\n' "$pass" "$fail"
(( fail == 0 ))
