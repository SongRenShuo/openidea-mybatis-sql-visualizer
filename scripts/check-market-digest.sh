#!/usr/bin/env bash
# 门禁：market/index.json 的 `digest` 是**内容摘要**，不是包的 sha256。
#
# 为什么需要这道闸
# ----------------
# 宿主安装市场包时会重算一遍摘要再比对（`crates/ide-host/src/plugins/market.rs` 的
# `verify_market_package`：`package::package_digest(dir, &files)` →
# `ledger::package_hash`，blake3 按「相对路径 + \0 + 内容 + \0」累加），
# 和索引里的 `digest` 不一致就整包拒收，界面上只有一句
# `the download does not match the marketplace's entry`。
#
# 而这个 `digest` 太容易被当成「包的 sha256」——发版回填时手里正好有
# `sha256sum dist/*.oiplugin` 的读数，抄过去看起来完全正常：64 位十六进制、
# 与登记表的 sha256 一致、`openidea-plugin check` 也不管索引。可它错了，
# 结果就是**所有人都装不上**：2026-12-08 实测宿主日志连续 6 次
# `failed: the download does not match the marketplace's entry`，
# 追下去是 2026.12.7 的三次「回填实包 sha256」把 `digest` 换成了文件哈希。
# `market/PUBLISHING.md` 第 31 行早就写了「它是内容摘要，不是文件 sha256」。
#
# 判定（对 market/index.json 里属于本插件的每一条）：
#   1. `digest` 必须是 64 位小写十六进制（blake3 的输出形态）；
#   2. `digest` **不得**等于 `docs/registry/` 里同一版本记的 `sha256`——
#      相等只有一种解释：有人把文件哈希抄进了内容摘要字段。
# 索引条目由 `scripts/build-index.sh`（`openidea-plugin index`）产出，别手改。
#
# Usage: scripts/check-market-digest.sh [仓库根]
#
# 退出码：
#   0  通过（或索引里没有本插件的条目——还没发过版）
#   1  有一处不对
#   2  判不了（索引或登记表缺失、解析失败）
set -uo pipefail

root="${1:-$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)}"
index="$root/market/index.json"
registry="$root/docs/registry/plugins.songrenshuo.mybatis-sql-visualizer.toml"
plugin_id="songrenshuo.mybatis-sql-visualizer"

[[ -f "$index" ]] || { printf 'check-market-digest: error: 索引不存在：%s\n' "$index" >&2; exit 2; }
[[ -f "$registry" ]] || { printf 'check-market-digest: error: 登记表不存在：%s\n' "$registry" >&2; exit 2; }

PY=""
for cand in "${PYTHON:-python3}" python3 python py; do
  if command -v "$cand" > /dev/null 2>&1 && "$cand" -I -c 'import json' > /dev/null 2>&1; then
    PY="$cand"
    break
  fi
done
[ -n "$PY" ] || { printf 'check-market-digest: error: 找不到能跑的 python\n' >&2; exit 2; }

"$PY" -I - "$index" "$registry" "$plugin_id" <<'PY'
import io, json, re, sys

# Windows 上 python 的默认输出编码是 cp936，中文会变成乱码；这道闸的报错正是要
# 给人看的，统一成 UTF-8。
for stream in (sys.stdout, sys.stderr):
    try:
        stream.reconfigure(encoding='utf-8')
    except Exception:
        pass

index_path, registry_path, plugin_id = sys.argv[1:4]

try:
    data = json.load(io.open(index_path, encoding='utf-8'))
except Exception as e:
    print(f'check-market-digest: error: 索引读不了：{e}', file=sys.stderr)
    raise SystemExit(2)

# 登记表只认 `version = "…"` 后面紧跟的 `sha256 = "…"`，不引第三方 toml 依赖。
sha256 = {}
current = None
for line in io.open(registry_path, encoding='utf-8'):
    m = re.match(r'\s*version\s*=\s*"([^"]+)"', line)
    if m:
        current = m.group(1)
        continue
    m = re.match(r'\s*sha256\s*=\s*"([^"]+)"', line)
    if m and current:
        sha256[current] = m.group(1)

entries = []
def walk(node):
    if isinstance(node, dict):
        if node.get('id') == plugin_id and node.get('version'):
            entries.append((node['version'], node.get('digest') or ''))
        for v in node.values():
            walk(v)
    elif isinstance(node, list):
        for v in node:
            walk(v)
walk(data)

if not entries:
    print(f'ok: 索引里还没有 {plugin_id} 的条目')
    raise SystemExit(0)

bad = 0
for version, digest in entries:
    if not re.fullmatch(r'[0-9a-f]{64}', digest):
        print(f'FAIL {version}: digest 不是 64 位小写十六进制：{digest!r}', file=sys.stderr)
        bad += 1
        continue
    file_sha = sha256.get(version)
    if file_sha and digest == file_sha:
        print(
            f'FAIL {version}: digest 等于登记表里的包 sha256 —— 这是文件哈希，不是内容摘要。'
            f'\n     宿主重算的是 blake3 内容摘要，抄 sha256 进去所有人都装不上。'
            f'\n     用 scripts/build-index.sh（openidea-plugin index）重出索引，别手改。',
            file=sys.stderr,
        )
        bad += 1

if bad:
    raise SystemExit(1)
print(f'ok: {len(entries)} 条索引条目，digest 都不是文件 sha256')
PY
