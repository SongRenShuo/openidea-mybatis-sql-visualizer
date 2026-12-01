#!/usr/bin/env bash
# 门禁：agent 端口只有一个值。
#
# 为什么需要这道闸：`capture.port` 这个数字在仓库里有三处独立写法，谁也管不
# 着谁——
#   1. `plugin.toml` 的 `[[contributes.javaAgents]].args` 里 `port=17890`，
#      是宿主动目标 JVM 时真的传给 agent 的；普通的 manifest 字符串，没法引用
#      设置项，只能手写；
#   2. `src/capture/bridge.rs` 的 `DEFAULT_PORT`，插件找不到设置时用它拨号；
#   3. `src/settings.rs` 里 `capture.port` 设置项的默认值，用户没改过时它生效。
# 三处只要有一处走岔，包打得出来、`cargo test` 也全绿，真机上却是「agent 起
# 了，插件连不上」，面板一直空着；或者反过来，端口对不上时 agent 直接拒绝启动。
# 这类失败没有任何编译期或运行时提示，只能靠静态比对。
#
# Usage: scripts/check-agent-port.sh [仓库根]
#        缺省为脚本所在仓库。
#
# 判定：把找到的每一处定义都列出来，要求全部相等（不是只有前两处）。
#
# 退出码：
#   0  一致
#   1  不一致
#   2  找不到定义（文件缺失、或某处定义被改名/搬走，脚本判不了）
set -uo pipefail

root="${1:-$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)}"
manifest="$root/plugin.toml"
src="$root/src"

die() {
  local code="$1"
  shift
  printf 'check-agent-port: error: %s\n' "$*" >&2
  exit "$code"
}

[[ -f "$manifest" ]] || die 2 "plugin.toml not found: $manifest"
[[ -d "$src" ]] || die 2 "src/ not found: $src"

# 定义清单：labels[i] 是人读的「文件:行 是什么」，values[i] 是它的数字。
labels=()
values=()
add() {
  labels[${#labels[@]}]="$1"
  values[${#values[@]}]="$2"
}

# --- 1. plugin.toml：javaAgents 的 args 里 port=NNNN -------------------------
# 只认 `port=` 这个写法，别的地方（注释、description）不参与。
while IFS= read -r hit; do
  lineno="${hit%%:*}"
  text="${hit#*:}"
  for value in $(printf '%s\n' "$text" | grep -o 'port=[0-9]\{1,\}' | sed 's/^port=//'); do
    add "plugin.toml:$lineno (contributes.javaAgents args port=)" "$value"
  done
done < <(grep -n 'port=[0-9]' "$manifest" || true)

# --- 2. Rust：DEFAULT_PORT 常量 ----------------------------------------------
# grep -r 的输出是 `路径:行号:内容`；路径里不会带冒号（仓库内都是相对路径）。
while IFS= read -r hit; do
  file="${hit%%:*}"
  rest="${hit#*:}"
  lineno="${rest%%:*}"
  value="$(printf '%s' "$rest" | sed -n 's/.*=[[:space:]]*\([0-9]\{1,\}\).*/\1/p')"
  [[ -n "$value" ]] && add "$file:$lineno (DEFAULT_PORT)" "$value"
done < <(grep -rn 'const[[:space:]]\{1,\}DEFAULT_PORT' --include='*.rs' "$src" || true)

# --- 3. Rust：capture.port 设置项的默认值 ------------------------------------
# 按块读：`key: "capture.port"` 之后、同一个 SettingDef 里的 DefaultValue::Int(N)。
# 不按块读会读错——`capture.port` 的下一个设置项也有自己的整数默认值。
while IFS= read -r hit; do
  file="${hit%%:*}"
  rest="${hit#*:}"
  lineno="${rest%%:*}"
  value="${rest#*:}"
  add "$file:$lineno (capture.port setting default)" "$(printf '%s' "$value" | tr -d '[:space:]')"
done < <(
  awk '
    /key:[[:space:]]*"capture\.port"/ { inside = 1; next }
    inside && /key:[[:space:]]*"/ { inside = 0; next }
    inside && /DefaultValue::Int\([0-9]+\)/ {
      v = $0
      sub(/.*DefaultValue::Int\(/, "", v)
      sub(/\).*/, "", v)
      printf "%s:%d: %s\n", FILENAME, FNR, v
      inside = 0
    }
  ' "$src"/settings.rs 2>/dev/null || true
)

if [[ "${#values[@]}" -eq 0 ]]; then
  die 2 "没找到任何一处端口定义（plugin.toml 的 port=NNNN、Rust 的 DEFAULT_PORT、capture.port 默认值都空）"
fi
if [[ "${#values[@]}" -lt 2 ]]; then
  die 2 "只找到 1 处端口定义（${labels[0]} = ${values[0]}），比不了——另一处是不是被改名或搬走了？"
fi

# --- 比对 -------------------------------------------------------------------
port="${values[0]}"
mismatch=0
for i in "${!values[@]}"; do
  [[ "${values[$i]}" == "$port" ]] || mismatch=1
done

if [[ "$mismatch" -ne 0 ]]; then
  {
    printf 'check-agent-port: error: agent 端口不一致——agent 起在一边的端口上，插件拨另一边，界面会一直是空的\n'
    for i in "${!values[@]}"; do
      printf '  %s = %s\n' "${labels[$i]}" "${values[$i]}"
    done
    printf '  全部改成同一个值：plugin.toml 的 args（宿主原样传给 agent）与 Rust 里的常量/默认值都要改。\n'
  } >&2
  exit 1
fi

printf 'check-agent-port: ok（port=%s，%d 处一致）\n' "$port" "${#values[@]}"
exit 0
