#!/usr/bin/env bash
# 门禁：换掉 agent jar 之后，宿主有没有**重新批准**（java.agent 的 blake3 pin）。
#
# Usage:
#   scripts/check-agent-approval.sh            # 校验本仓的 agent jar 是否仍是被批准的那份
#   scripts/check-agent-approval.sh --quiet    # 只输出错误，或成功那一行
#
# 为什么需要这道闸
# ----------------
# 宿主把用户批准过的 agent jar 用 **blake3** 钉在
# `%APPDATA%/ai.l0ng.openidea/plugins/grants.json` 的 `binaries["java.agent"].hash` 里。
# 换掉 `agent/mps-sql-agent.jar` 的字节之后，每次 launch 都会在注入前校验失败，于是
# **静默跳过** `-javaagent`：进程照常起来、17890 不监听、面板一直空着，Run 控制台只有一行
#   The Java agent of plugin … was not added: … changed since it was approved; review
# 这行是 `OutputChunk::System`，不进宿主日志，也不报错。补救动作是「在 Permissions 里
# 批准新的 jar」，而没有任何东西提醒这件事——所以由这道闸提醒。
# 证据链与上游位置见 docs/开发计划/20261203-1200-T-agent-jar换包后的宿主重批与注入守卫-开发计划.md。
#
# 判定是**启发式**（mtime），不是复算 blake3
# -----------------------------------------
# 仓库里没有 blake3 工具，也不为这一条校验引入依赖（计划 §四）。所以：
#   jar 的 mtime **晚于** grants.json 的 mtime → 判「换过 jar 但没重批」，退出 1。
# 已知两个偏差，都写在这里，别当成 bug 报：
#   - 漏判：同一秒内换 jar 又批准（mtime 相等）会放过；
#   - 误报：`git clone` / `git checkout` 出来的 jar 的 mtime 是检出时刻，比旧 grants.json
#     新，于是即使字节没变也会被要求重批一次。批准是幂等的（重算同一份 blake3），代价可接受；
#     宁可误报也不能漏判——漏判的后果是「跑起来没有数据」这种最难查的失败。
#
# 末尾还会跑一遍 `scripts/sync-agent-jar.sh --check`（仓库 D-16 的 **sha256** pin）。
# 两套哈希不可互换：宿主用 blake3 判「这份字节是不是你批准过的」，仓库用 sha256 判
# 「入库的字节是不是预期的那份」。见 scripts/README.md 的「宿主审批 vs 仓库 pin」。
#
# Env:
#   OPENIDEA_GRANTS    grants.json 路径（默认 Windows 的 %APPDATA% 下那一份）
#   MPSV_AGENT_ROOT    仓库根（默认本脚本的上一级；与 sync-agent-jar.sh 用同一个变量，
#                      两边必须指向同一个仓库，否则一个查 A 的 jar、一个查 B 的 pin）
#   PYTHON             读 JSON 用的解释器（默认 python3，回退 python / py）
#
# 退出码：
#   0  已批准 / 与本次仓库无关（没有 grants.json、本仓不在 grants 里、没批准过 java.agent）
#   1  判定为「换 jar 后未重批」，或 sha256 pin 不符
#   2  判不了：没有能读 JSON 的 python、grants.json 读不出来、grant 里记的 jar 不存在
#      （「无法校验」不能当「已校验」）
#  64  参数不认识
set -uo pipefail

quiet=0
case "${1:-}" in
  --quiet) quiet=1 ;;
  "") ;;
  -h | --help)
    awk 'NR > 1 && /^#/ { sub(/^# ?/, ""); print; next } NR > 1 { exit }' "${BASH_SOURCE[0]}"
    exit 0
    ;;
  *)
    echo "usage: scripts/check-agent-approval.sh [--quiet]" >&2
    exit 64
    ;;
esac

here="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
root="${MPSV_AGENT_ROOT:-$(cd "$here/.." && pwd)}"

# 只输出错误，或成功那一行：skip 类的说明在 --quiet 下闭嘴（CI 与干净机器每跑一次都会走到）。
say() { [[ "$quiet" -eq 1 ]] || printf '%s\n' "$*"; }
err() { printf '%s\n' "$*" >&2; }

# verdict: 0 放行 / 1 未重批 / 2 判不了。pin_rc 是末尾 sha256 检查的结果，两者最后合并。
verdict=0
# 「与本次仓库无关」不是失败：保留 verdict 原值，别在这里把它抹回 0。
skip() { say "agent approval: skip ($*)"; }

# --- 路径归一化 -------------------------------------------------------------
# grants.json 里的 `value` 是宿主写下的原样路径，和 `pwd` 的形状不一定一样：
#   F:\code\Java\...      （Windows 反斜杠）
#   F:/code/Java/...      （正斜杠）
#   /f/code/Java/...      （Git Bash 的 MSYS 挂载写法）
#   f:\code\java\...      （大小写）
# 尾部斜杠也时有时无。全折叠成 `f:/code/java/...` 再比，Windows 下大小写不敏感。
is_windows=0
case "$(uname -s 2>/dev/null)" in
  MINGW* | MSYS* | CYGWIN*) is_windows=1 ;;
esac

canon() {
  local p="$1"
  p="${p//\\//}"
  while [[ "$p" == *//* ]]; do p="${p//\/\//\/}"; done
  if [[ "$p" != "/" ]]; then p="${p%/}"; fi
  if [[ "$is_windows" -eq 1 ]]; then
    p="$(printf '%s' "$p" | tr 'A-Z' 'a-z')"
    if [[ "$p" =~ ^/([a-z])/(.*)$ ]]; then
      p="${BASH_REMATCH[1]}:/${BASH_REMATCH[2]}"
    elif [[ "$p" =~ ^/([a-z])$ ]]; then
      p="${BASH_REMATCH[1]}:/"
    fi
  fi
  printf '%s\n' "$p"
}

file_mtime() { # 秒；GNU stat 优先，BSD/macOS 的 -f %m 兜底
  local out
  out="$(stat -c %Y "$1" 2>/dev/null)" && [[ -n "$out" ]] && { printf '%s\n' "$out"; return 0; }
  out="$(stat -f %m "$1" 2>/dev/null)" && [[ -n "$out" ]] && { printf '%s\n' "$out"; return 0; }
  return 1
}

fmt_time() { # 人读时间；拿不到就退回 epoch
  date -d "@$1" '+%Y-%m-%d %H:%M:%S' 2>/dev/null || printf '%s' "$1"
}

# --- grants.json ------------------------------------------------------------
grants="${OPENIDEA_GRANTS:-}"
if [[ -z "$grants" ]]; then
  if [[ -n "${APPDATA:-}" ]]; then
    grants="$APPDATA/ai.l0ng.openidea/plugins/grants.json"
  else
    # 非 Windows 或 %APPDATA% 没导出：不猜宿主的数据目录，交给 OPENIDEA_GRANTS。
    skip "APPDATA 未设置，用 \$OPENIDEA_GRANTS 指定 grants.json 才能校验"
    grants=""
  fi
fi

if [[ -n "$grants" && ! -f "$grants" ]]; then
  skip "没有 grants.json: $grants"
  grants=""
fi

# 读 grants 的 python：CI 上只有 python3，本机 python3 可能是裁剪版，py 是 Windows 的启动器。
py=""
if [[ -n "$grants" ]]; then
  for cand in "${PYTHON:-python3}" python3 python py; do
    if command -v "$cand" > /dev/null 2>&1 && "$cand" -I -c 'import json' > /dev/null 2>&1; then
      py="$cand"
      break
    fi
  done
  if [[ -z "$py" ]]; then
    err "agent approval: error: 没有能读 JSON 的 python（试过 \$PYTHON / python3 / python / py）"
    err "  这道闸要读 grants.json，判不了就不能当已校验；装个 python3 或用 PYTHON=… 指定"
    verdict=2
    grants=""
  fi
fi

# 把每一条 kind=path 的 grant 打成 `value<TAB>hash<TAB>path`。归一化留在 bash（canon），
# 这样「Windows 反斜杠/大小写/尾斜杠」只有一处实现。
# 走 stdin 而不是把路径交给 python：原生 Windows 的 python 不认 Git Bash 的 /c/... 路径。
read_grants() {
  "$py" -I -c '
import json, sys

raw = sys.stdin.buffer.read().decode("utf-8", "replace")
try:
    doc = json.loads(raw)
except ValueError:
    sys.exit(3)
grants = doc.get("grants") if isinstance(doc, dict) else None
if not isinstance(grants, list):
    sys.exit(4)

lines = []
for entry in grants:
    # 现在的格式是 [subject, record] 对；也容忍把两者拍平在一个对象里的写法。
    if isinstance(entry, list) and len(entry) == 2:
        subject, record = entry
    elif isinstance(entry, dict):
        subject, record = entry, entry
    else:
        continue
    if not isinstance(subject, dict) or subject.get("kind") != "path":
        continue
    value = subject.get("value")
    if not isinstance(value, str):
        continue
    binaries = record.get("binaries") if isinstance(record, dict) else None
    agent = binaries.get("java.agent") if isinstance(binaries, dict) else None
    if not isinstance(agent, dict):
        agent = {}
    hash_ = agent.get("hash") if isinstance(agent.get("hash"), str) else ""
    path_ = agent.get("path") if isinstance(agent.get("path"), str) else ""
    lines.append("%s\t%s\t%s" % (value, hash_, path_))

sys.stdout.buffer.write("".join(line + "\n" for line in lines).encode("utf-8"))
' < "$grants"
}

matched=0
matched_hash=""
matched_path=""
if [[ -n "$grants" ]]; then
  if ! table="$(read_grants)"; then
    err "agent approval: error: 读不出 grants.json: $grants"
    err "  文件不是合法 JSON（宿主会在下次启动时重写它），或结构变了；判不了，不能当已校验"
    verdict=2
  else
    root_canon="$(canon "$root")"
    while IFS=$'\t' read -r value hash path; do
      # python 写的是裸 UTF-8 字节，理论上不会有 \r；留着剥一下，免得 Windows 上路径带尾 \r。
      value="${value%$'\r'}"
      hash="${hash%$'\r'}"
      path="${path%$'\r'}"
      [[ -n "$value" ]] || continue
      if [[ "$(canon "$value")" == "$root_canon" ]]; then
        matched=1
        matched_hash="$hash"
        matched_path="$path"
        break
      fi
    done <<< "$table"
  fi
fi

# --- 判定 -------------------------------------------------------------------
if [[ "$verdict" -eq 0 && -n "$grants" ]]; then
  if [[ "$matched" -eq 0 ]]; then
    # 两种正常情况都会走到这里：这台机器装的是市场包（grant 的 subject 是 kind=installed），
    # 或者本仓不在 grants 里。此时仓库里的 jar 和宿主批准的那份没有关系，不该拦。
    skip "grants.json 里没有指向本仓的 path 条目（$root）"
  elif [[ -z "$matched_hash" ]]; then
    # 有本仓的条目，但里面没有 java.agent 记录：这个项目上从没批准过增强捕获。
    # 那不是「换 jar 忘了重批」，是「没开过」，也不该拦。
    skip "本仓的 grant 里没有 java.agent（这个项目上没批准过增强捕获）"
  else
    jar="${matched_path:-$root/agent/mps-sql-agent.jar}"
    if [[ ! -f "$jar" ]]; then
      err "agent approval: error: grant 里记的 agent jar 不存在: $jar"
      err "  grant 的 path 非空时只认它（path 为空才退回 $root/agent/mps-sql-agent.jar）"
      err "  宿主的 java.agent 指向不存在的文件时同样不会注入；判不了，不能当已校验"
      verdict=2
    else
      jar_mtime="$(file_mtime "$jar")"
      grants_mtime="$(file_mtime "$grants")"
      if [[ -z "$jar_mtime" || -z "$grants_mtime" ]]; then
        err "agent approval: error: 取不到 mtime（stat 不可用？）——判不了，不能当已校验"
        verdict=2
      elif [[ "$jar_mtime" -gt "$grants_mtime" ]]; then
        {
          printf 'agent approval: error: agent jar 换过了，但宿主还没重新批准 —— 这次启动会被静默跳过 -javaagent\n'
          printf '  jar      %s  (%s)\n' "$jar" "$(fmt_time "$jar_mtime")"
          printf '  grants   %s  (%s)\n' "$grants" "$(fmt_time "$grants_mtime")"
          printf '  宿主用 blake3 钉住你批准过的字节；换了字节之后每次 launch 都在注入前校验失败，\n'
          printf '  只往 Run 控制台打一行 `changed since it was approved`，17890 不监听，面板一直空着。\n'
          printf '  修：设置 › 插件 › 已安装 › MyBatis SQL Visualizer › Permissions › 批准新的 jar → 应用\n'
          printf '      （立即生效，不用重启 IDE；别手改 grants.json，blake3 手填只会继续不匹配）\n'
        } >&2
        verdict=1
      else
        printf 'agent approval: ok (hash %s…)\n' "${matched_hash:0:8}"
      fi
    fi
  fi
fi

# --- 末尾：仓库自己的 sha256 pin（D-16）-------------------------------------
# 与上面的宿主审批互补：这里管「入库的字节是不是预期的那份」，上面管「宿主认不认这份字节」。
# 它跑在最后，且总是跑——一次运行把两个问题都报出来。
pin_out="$(bash "$here/sync-agent-jar.sh" --check 2>&1)"
pin_rc=$?
if [[ "$pin_rc" -ne 0 ]]; then
  printf '%s\n' "$pin_out" >&2
  err "  上面这条是仓库 D-16 的 sha256 pin，与宿主的 blake3 是两套值，不能互换比较"
else
  [[ "$quiet" -eq 1 ]] || printf '%s\n' "$pin_out"
fi

# 合并：明确的失败（1）优先于「判不了」（2），两者都优先于放行。
if [[ "$verdict" -eq 1 || "$pin_rc" -ne 0 ]]; then
  exit 1
fi
if [[ "$verdict" -eq 2 ]]; then
  exit 2
fi
exit 0
