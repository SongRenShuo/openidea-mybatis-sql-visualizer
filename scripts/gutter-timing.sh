#!/usr/bin/env bash
# gutter-timing.sh — 把插件 debug.timing 打出的 [mpsv-timing] 日志整理成一张表。
#
# 用途：冷启动 gutter 预览图标「一开始不出现、过一会儿自己出现」的取证。开
# 关是 `设置 › 高级 › 调试：provider 计时日志`（key `debug.timing`，默认关闭）。
# 打开后插件在 gutter 提供器、文档索引与启动时各写一行 `[mpsv-timing]` 日志，
# 本脚本把这些行排成表，并把 `kind=index` 行的索引窗口标在旁边，用来判断
# provider 是「进入被推迟」还是「执行完但结果被丢」。
#
# 用法：
#   scripts/gutter-timing.sh                 # 读今天的宿主日志
#   scripts/gutter-timing.sh --log <path>    # 读指定日志文件
#   scripts/gutter-timing.sh --help
#
# 默认日志：~/AppData/Local/ai.l0ng.openidea/logs/openidea.$(date +%F).log
#
# 退出码：
#   0  打印了表（至少有数据）
#   1  日志里没有 [mpsv-timing] 行（debug.timing 未开启或插件未加载）
#   2  日志文件不存在 / 参数错误
set -euo pipefail

PROG="$(basename "$0")"

usage() {
  cat <<EOF
用法: $PROG [--log <路径>] [--help]

汇总 OpenIDEA 宿主日志里插件写出的 [mpsv-timing] 计时行。

选项:
  --log <路径>   指定日志文件（默认:
                 ~/AppData/Local/ai.l0ng.openidea/logs/openidea.\$(date +%F).log）
  --help, -h     显示本帮助

前提:
  「设置 › 高级 › 调试：provider 计时日志」(debug.timing) 已打开，并已重启/重载插件、
  复现一次冷启动；否则日志里不会有 [mpsv-timing] 行。

输出列:
  序号 | 时间 | kind | path | memo | ms
  · kind=gutter 行给出 path/ver/len/memo(hit|miss)/actions/ms
  · kind=index 行下方标出「索引窗口 files=N ms=X」
  · kind=boot 行给出进程启动的 epoch_ms，作为「请求相对启动偏移」的基准
EOF
}

log_file=""
while [[ $# -gt 0 ]]; do
  case "$1" in
    --log)
      [[ $# -ge 2 ]] || { printf '%s: --log 需要一个路径参数\n' "$PROG" >&2; exit 2; }
      log_file="$2"; shift 2 ;;
    --log=*)
      log_file="${1#--log=}"; shift ;;
    -h|--help)
      usage; exit 0 ;;
    *)
      printf '%s: 未知参数 %s（用 --help 查看用法）\n' "$PROG" "$1" >&2; exit 2 ;;
  esac
done

default_log="$HOME/AppData/Local/ai.l0ng.openidea/logs/openidea.$(date +%F).log"
[[ -n "$log_file" ]] || log_file="$default_log"

if [[ ! -e "$log_file" ]]; then
  printf '%s: 日志不存在: %s\n' "$PROG" "$log_file" >&2
  printf '  可能原因：日期不是今天、宿主日志目录不同，或插件从未加载。\n' >&2
  printf '  用 --log <路径> 指定实际日志文件（默认路径会随日期变化）。\n' >&2
  exit 2
fi
if [[ ! -r "$log_file" ]]; then
  printf '%s: 日志不可读: %s\n' "$PROG" "$log_file" >&2
  exit 2
fi

# 取一条键值对的值（值里不含空格；path 特殊处理，见下）。
kv() {
  # $1=payload  $2=key
  printf '%s' "$1" | tr ' ' '\n' | grep -m1 "^$2=" | cut -d= -f2- || true
}

# 时间戳：优先 HH:MM:SS，退而取完整日期时间；都没有就用 "-"。
extract_time() {
  local prefix="$1" ts=""
  ts="$(printf '%s' "$prefix" | grep -oE '[0-9]{2}:[0-9]{2}:[0-9]{2}' | tail -n1 || true)"
  if [[ -z "$ts" ]]; then
    ts="$(printf '%s' "$prefix" | grep -oE '[0-9]{4}-[0-9]{2}-[0-9]{2}[ T][0-9:.]+' | tail -n1 || true)"
  fi
  printf '%s' "${ts:--}"
}

# 抓取行（-F 固定串，[ 不作正则）。
mapfile -t matches < <(grep -F '[mpsv-timing]' "$log_file" || true)

if [[ ${#matches[@]} -eq 0 ]]; then
  printf '%s: 日志里没有 [mpsv-timing] 行。\n' "$PROG"
  printf 'debug.timing 未开启或插件未加载\n'
  printf '  · 打开「设置 › 高级 › 调试：provider 计时日志」后重启/重载插件、复现一次冷启动。\n' >&2
  printf '  · 若刚开开关而未重载，插件实例仍按旧设置运行。\n' >&2
  exit 1
fi

printf '# 日志: %s\n' "$log_file"
printf '# 命中 [mpsv-timing] 行: %d\n\n' "${#matches[@]}"

printf '%-4s | %-8s | %-6s | %-40s | %-4s | %s\n' '序号' '时间' 'kind' 'path' 'memo' 'ms'
printf -- '-----+----------+--------+------------------------------------------+------+--------\n'

seq=0
for raw in "${matches[@]}"; do
  line="${raw%$'\r'}"
  # 只截 [mpsv-timing] 之后的部分作为 payload；之前作为时间戳前缀。
  prefix="${line%%\[mpsv-timing\]*}"
  payload="${line#*\[mpsv-timing\]}"
  payload="${payload# }"

  ts="$(extract_time "$prefix")"
  kind="$(kv "$payload" kind)"
  [[ -n "$kind" ]] || kind="-"

  case "$kind" in
    gutter)
      # path 可能含空格：取 path= 到 " ver=" 之间。
      path="$(printf '%s' "$payload" | sed -nE 's/.*path=(.*) ver=.*/\1/p')"
      [[ -n "$path" ]] || path="-"
      memo="$(kv "$payload" memo)"; [[ -n "$memo" ]] || memo="-"
      ms="$(kv "$payload" ms)";     [[ -n "$ms" ]]   || ms="-"
      seq=$((seq + 1))
      printf '%-4d | %-8s | %-6s | %-40s | %-4s | %s\n' "$seq" "$ts" "$kind" "$path" "$memo" "$ms"
      ;;
    index)
      files="$(kv "$payload" files)"; [[ -n "$files" ]] || files="?"
      ms="$(kv "$payload" ms)";       [[ -n "$ms" ]]    || ms="-"
      seq=$((seq + 1))
      printf '%-4d | %-8s | %-6s | %-40s | %-4s | %s\n' "$seq" "$ts" "$kind" "-" "-" "$ms"
      # 索引窗口：该行时间即为结束时刻，时长 ms 给出起点；标在索引行旁。
      printf '     └ 索引窗口: files=%s · 时长 %s ms（约 %s 前 %s ms 起，至 %s）\n' \
        "$files" "$ms" "$ts" "$ms" "$ts"
      ;;
    boot)
      epoch="$(kv "$payload" epoch_ms)"; [[ -n "$epoch" ]] || epoch="?"
      seq=$((seq + 1))
      printf '%-4d | %-8s | %-6s | %-40s | %-4s | %s\n' "$seq" "$ts" "$kind" "-" "-" "-"
      printf '     └ boot epoch_ms=%s（「请求相对进程启动的偏移」基准）\n' "$epoch"
      ;;
    *)
      seq=$((seq + 1))
      printf '%-4d | %-8s | %-6s | %-40s | %-4s | %s\n' "$seq" "$ts" "$kind" "-" "-" "-"
      ;;
  esac
done

exit 0
