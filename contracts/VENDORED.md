# 本目录是 **vendored 快照**，不是契约的真相

`contracts/` 整体复制自原版 IntelliJ 插件仓（`mybatis-plus-sql-visualizer`）的 `contracts/`，
**唯一真相在原版仓**。本仓（OpenIDEA 移植仓）只保存一份冻结快照 + `contract.lock` 指纹，
用于两件事：

1. 让移植仓的 runtime 产物（`src/mcp/schemas/*.schema.json`、`plugin.toml` 的
   `[[contributes.mcpTools]]`）随时能和契约对账（`tests/contract_lock.rs`）；
2. 让移植仓的 Rust core 有语言中立的对拍夹具可跑（`tests/parity_contract.rs`）。

契约自带的 `README.md`（原版仓原文，未改一个字）是规则本体：契约形状、版本规则、
`fixtures/parity.jsonl` 的 `expect` 词汇表、以及已知分歧表都在那份文件里。

## 1 快照来源

| 项 | 值 |
| --- | --- |
| 源仓 | `mybatis-plus-sql-visualizer`（原版仓，契约唯一真相） |
| 源分支 | `integration/T-PluginMiddleware` |
| 源提交 | `511331846657abf2fde9a0ef08016840ea210a37`（`Merge branch 'lane/mw-u1-contract' into integration/T-PluginMiddleware`） |
| 源路径 | `contracts/` |
| 契约版本 | `contractVersion = 1`（见 `contracts/contract.json`） |
| 落地时间 | 2026-12-18 |
| 指纹登记 | 本仓根 `contract.lock` |

快照内容取自原版仓工作树逐字节复制，**不做本地修改**；唯一改动是行尾：原版仓
`.gitattributes` 是 `* text=auto eol=crlf`（检出为 CRLF），本仓是 `* text=auto eol=lf`
（检出为 LF），故本仓工作树里这 21 个文件统一为 LF。指纹算法对行尾稳健（见 §3），
所以「CRLF 源 → LF 快照」不会让 `bundleSha256` 变成一个新值。

本次快照相对上一次（源提交 `a666a220`）的变化：新增 U1/U2 契约 4 份
（`render-result.schema.json`、`vocabulary.json`、`log-event.schema.json`、
`log-entry.schema.json`），更新 `README.md`、`contract.json`；
`fixtures/parity.jsonl` 与 12 份 `mcp/schemas/*` 未变。`contractVersion` 仍为 `1`。

## 2 禁止在本仓直接改契约

**不许在移植仓编辑 `contracts/` 下的任何快照文件。** 在移植仓改契约 = 自造第二份真相，
表现为 `bundleSha256` 与 `contract.lock` 不符（`tests/contract_lock.rs` 会红）。

正确流程：

1. 回原版仓改 `contracts/`（与改它的实现同一提交；破坏性变更 `contractVersion + 1`，
   规则见 `contracts/README.md` §3 与 §6）；
2. 原版仓出提交，记下提交号；
3. 本仓重新 vendor（§4 的步骤），更新 `contract.lock` 的 `sourceCommit` /
   `bundleSha256` / `files[]`（必要时 `contractVersion`）。

如果发现契约描述与移植仓实现矛盾，正确动作是**先判「谁错」**：契约描述的是原版现状，
移植仓若有意不同，就把差异写进 `contracts/fixtures/parity.divergences.json`（§5）并
回原版仓登记，**不许**把断言放宽、也不许把 `expect` 改成本仓的实际读数来「洗绿」。

## 3 指纹算法（`bundleSha256`）

定义（`tests/contract_lock.rs` 逐字实现）：

1. 取 `contract.lock` 的 `files[]` 列出的全部文件（= 上游快照的全体，21 个；与
   `contracts/contract.json` 的 `files` 一一对应，测试已互校）；
2. 按**相对仓库根的 POSIX 路径**（`contracts/…`，`/` 分隔）**字节序升序**排序；
3. 每个文件先做行尾规范化：**CRLF → LF**（`\r\n` → `\n`；孤立的 `\r` 不处理，
   因为那种文件本身可疑，宁可让它指纹不匹配也不静默改写）；
4. 拼接 `路径字节 ++ 0x00 ++ 规范化后的文件字节`，按第 2 步的顺序首尾相接；
5. 对整段字节做 sha256，取小写十六进制 → `bundleSha256`。
6. `files[].sha256` 是**单个文件**同一规范化后的 sha256（十六进制小写），
   用于把漂移定位到具体文件，不必靠 bundle 值猜。

当前值：

```
bundleSha256 = 5ce4e8fb2040e239377b2b041595ba5d85383dd6343f2b519e30030984dea164
```

复算（在仓库根，Git Bash / POSIX shell）：

```bash
# bundleSha256 —— 与 tests/contract_lock.rs 同一算法（先 CRLF→LF 再拼）
python - <<'PY'
import hashlib, pathlib
root = pathlib.Path(".")
paths = sorted(p.as_posix() for p in root.glob("contracts/**/*") if p.is_file())
paths = [p for p in paths if p not in {
    "contracts/VENDORED.md",
    "contracts/fixtures/parity.divergences.json",
}]
body = b""
for p in paths:
    body += p.encode() + b"\x00" + root.joinpath(p).read_bytes().replace(b"\r\n", b"\n")
print(hashlib.sha256(body).hexdigest())
PY

# 逐文件 sha256（把漂移指到具体文件）
find contracts -type f ! -name '*.tmp' \
  ! -name VENDORED.md ! -name parity.divergences.json \
  -print0 | LC_ALL=C sort -z | xargs -0 -I{} sh -c 'printf "%s  %s\n" "$(tr -d "\r" < "{}" | sha256sum | cut -d" " -f1)" "{}"'
```

原版仓侧等价复算（在 `mybatis-plus-sql-visualizer` 根，工作树为 CRLF）——同样先把
`\r\n` 去掉再算，应当得到同一个 64 位值；这是「快照没有自造真相」的唯一硬证据。

### 与 `contracts/README.md` §4 的字面算法为何不同

原版仓 `README.md` §4 把指纹写成「`sha256sum` 逐文件输出行（`<hex><两个空格><path>\n`）
再 sha256」。那个形态**对行尾敏感**：同一份契约在原版仓检出 CRLF、在移植仓检出 LF，
`sha256sum` 会给出两串不同的逐文件值，于是两边永远对不上——这正是「锁」要防的假警报。
本仓因此固定用上面第 3 步的「统一 LF 后」形态：**语义完全相同的文件在任何检出下都得到
同一个 `bundleSha256`**。差别的实质只有两处（均已在本文件写明，且 `contract.lock` 的
`fingerprint` 字段同样登记）：行尾规范化、以及把「逐文件 sha 文本」换成「路径 + 0x00 + 内容」。
想把 §4 的字面形态也对齐时，对本仓快照跑 README §4 的命令即可（本仓文件已是 LF，
无歧义），值不同属于预期，**以本文件定义的算法为准**。

## 4 刷新（re-vendor）步骤

```bash
# 1. 在原版仓集成分支上拿到新提交号
cd <原版仓>/.worktrees/integration-plugin-middleware
git log --oneline -1 -- contracts/

# 2. 整体替换快照（先删旧目录，避免残留文件混进指纹）
cd <移植仓>/.worktrees/<lane>
rm -rf contracts
cp -r <原版仓>/.worktrees/integration-plugin-middleware/contracts ./contracts
find contracts -type f -exec sed -i 's/\r$//' {} \;   # 原版 CRLF → 本仓 LF

# 3. 重新计算并更新 contract.lock（sourceCommit / bundleSha256 / files[] / contractVersion）
#    用 §3 的两条命令取新值；files[] 必须与 contracts/contract.json 的 files 一一对应

# 4. 跑门禁
cargo test --test contract_lock --test parity_contract
```

刷新时**不要**覆盖本目录的两个移植仓侧文件（它们不属于快照）：
`contracts/VENDORED.md`（本文件）与 `contracts/fixtures/parity.divergences.json`。
`rm -rf contracts` 之后请把这两个文件恢复回来。

## 5 不属于契约快照的两个文件

| 文件 | 归属 | 说明 |
| --- | --- | --- |
| `contracts/VENDORED.md` | 移植仓 | 本文件：快照来源、禁改规则、指纹算法、刷新步骤 |
| `contracts/fixtures/parity.divergences.json` | 移植仓 | 移植仓侧登记的**真实语义分歧**清单。`tests/parity_contract.rs` 对列入其中的 `(id, field)` **仍然打印 WARN**、计入 divergences 计数，只是不把该字段算成意外失败；夹具本身一个字不改。每条记 `{id, field, expected, actual, reason, evidence}`；一旦该字段不再分歧，测试判为「过期豁免」并失败，防止分歧清单变成永久借口 |

两者都被 `tests/contract_lock.rs` 的 `PORT_ONLY_FILES` 白名单显式排除在指纹之外
（列入指纹会让 `bundleSha256` 无法从原版仓复算）。除此之外 `contracts/` 下不许有任何
未被 `contract.lock` 钉住的文件——测试会红。

## 6 移植仓侧的对拍 runner

`tests/parity_contract.rs` 读 `contracts/fixtures/parity.jsonl`（12 条，
`kind ∈ logs/perf/check`），按 `kind` 分派到本仓 Rust core：

| kind | 移植仓入口 | 对应原版 |
| --- | --- | --- |
| `logs` | `core::log::parse_with_sources` | `EngineApi.renderLogs` |
| `perf` | `core::perf::analyze` | `EngineApi.perfAdvice` |
| `check` | `core::perf::check` | `EngineApi.checkSql` |

断言词汇完全按 `contracts/README.md` §7 实现（未知 `expect` 键 = 失败），
SQL 比较用与 `tests/cases_parity.rs` 相同的空白归一（`split_whitespace` + join）。
本仓当前的分歧登记在 `contracts/fixtures/parity.divergences.json`。
