---
name: openidea-release-workflow
description: OpenIDEA 插件（plugin.toml + Rust/wasm）双通道发行作业法——本地自验不打包，tag 驱动 CI 成为唯一构建者，CI 出包后双端上传并做三方 sha256 回读，最后回填登记条目。当用户说「发版」「发行正式版」「打个版本」「更新发行说明」「回填登记 sha256」「Gitee 镜像失败」「发版前真机验收」时使用。覆盖版本号日期制、CHANGELOG 段名、tag 形态、单一构建者约束、Gitee token 权限、三方校验与回填、以及那条**默认跳过、只有用户点名才跑**的 CDP 真机验收 SOP（它要杀 IDE 重启，不能当默认步骤）。
---

# OpenIDEA 插件双通道发行

改编自原版 IntelliJ 仓的 `release-workflow` skill，按本仓事实重写：本仓没有 Gradle、没有 Marketplace、没有自更新通道，
发版链路是 **tag → GitHub Actions（`release.yml`）→ GitHub Release + Gitee 镜像**。

规则正本：`docs/规范/版本号规范-说明文档.md`。冲突时以它为准，本文是执行版。

## 0 一条铁律：只有一个构建者

**发布包由 CI 构建，本地绝不打包。**

2026-11-29 实测教训：本地 `release-smoke.sh` 在 Windows 上 build+pack 一个包，CI 的 `release.yml` 又在 Ubuntu 上
build+pack 另一个。同一份源码在两个平台上编出的 wasm **不逐字节相同**——同源下包体 1433699 vs 1433571 字节，
sha256 分别 `681a61ac…`（本地）与 `241b0a2b…`（CI）。登记表填本地哈希，与 GitHub 资产对不上；
`release.yml` 里那条 `Both mirrors must match the built sha256` 本来就是防这个的，却因为排在 Gitee 上传之后被连带跳过。

所以：

- `scripts/release-smoke.sh` 只跑 `fmt` / 版本号门禁 / 清单门禁 / `cargo test` / `build` / `check`，**不产出包**。
- 装机的包从 GitHub Release 或 Gitee 发行版的附件下，那就是登记表里的同一份字节。
- 想在本机试装，用 `dist/plugin.wasm` 走 link 模式，别自己打包。

**推论**：本地包哈希与 CI 包哈希必然不同，这不是 bug。任何「本地包和线上包哈希应该一致」的期望都是错的。

## 1 版本号与 tag 形态

| 项 | 规则 |
|---|---|
| 格式 | `YYYY.M.D`，月日**不补前导零**（`2026.11.29`，不是 `2026.11.09`） |
| 位置 | `plugin.toml` 的 `version`；`Cargo.toml` 的 `package.version` 必须**逐字一致** |
| tag | 即版本号原文，**不带 `v` 前缀** |
| 频率 | 一日一版；同日热修并入次日，禁四段（`2026.11.29.1`） |
| `-beta.N` | **已启用**（自 `2026.11.30-beta.1`）。同一基号同日多轮内测用它递增：`beta.1` → `beta.2` |

`-beta.N` 的两条边界：**上架市场（登记 PR）的版本必须去掉后缀**，所以 beta 不发登记、只发双通道；
semver 下同一基号的预发布小于正式版（`2026.11.30-beta.2 < 2026.11.30`），装了 beta 的用户在正式版
发布后照常收到升级，不会倒灌。

**版本号出现在五处，必须同步**：`plugin.toml`、`Cargo.toml`、`Cargo.lock`、`settings/about.json`、
`src/settings.rs` 的 `about.buildNumber` 前缀（`cargo test settings::` 有守卫，漏改会红）。
`Cargo.lock` 不用手改：改完 `Cargo.toml` 后跑一次 `cargo test` / `cargo metadata` 它就跟着变，
提交时带上即可。

门禁：`bash scripts/check-version-format.sh`（CI 的 static 作业也跑）。它校验两处逐字一致 + 日期制形态 + 月日范围，
15 条自测在 `scripts/check-version-format.test.sh`。

**为什么需要这道门禁**：宿主只读 `plugin.toml`，漏改 `Cargo.toml` 时 `openidea-plugin check` 仍绿，
而 wasm 里的 `CARGO_PKG_VERSION`（About 行、`build-info` 输出）会悄悄停在旧值，只在用户报障时才发现。

## 2 发版前置检查

**先跑 `bash scripts/release-preflight.sh`。** 它把三件「只有人记得才会做」的事变成机械判定：
`CHANGELOG.md` 的段名必须逐字等于版本号、`market/index.json` 里自己那一条的 `version`/`engine`/`digest`、
以及 tag 是否已被占用。有 FAIL 就先修——还没到发版状态时它本来就会 FAIL，这是设计意图。

> 这两条都是 2026-12-06 实际踩出来的：段名写成 `## [Unreleased — 2026.12.6]` 时 `release.yml`
> 匹配不到，**Release 正文是空的且 CI 不报错**；`engine` 是**逐条**字段，只改 version 不改它，
> 市场页会继续显示旧基线，用户装到低版本宿主上必失败。

> **索引 `engine` 的比对基准分两种态**（2026-12-25 订正）：当前版本号的 tag **已存在**（= 已发布、
> 发版后复查）时，索引条目描述的是那个已发布的包，`engine` 以**该 tag 上的 `plugin.toml`** 为准；
> tag **不存在**（正常发版前）时以工作树为准，判据不放宽。两者不同时脚本会打一行 `INFO` 说明。
> 所以基线抬升（engines 抬了、版本号不动）之后不带参数跑仍是全 PASS，这不是放水——索引只在发版时
> 由 `scripts/build-index.sh` 从签名包重写，**不手改**（`docs/能力档.md` R14）。

1. `git status --porcelain` 干净、在 master。**并行会话可能在这个工作树里切分支或留半截 merge**——先看
   `git branch --show-current` 与 `git status`，不在 master 或带 `UU` 冲突就换独立工作树，别在别人车道上提交。
2. 两处版本号一致：`bash scripts/check-version-format.sh` 退出 0。
3. 版本号 = 发布当天日期。跨午夜时问用户要哪个日期，别自己猜；**用户明确指定日期时按用户的**
   （2026-11-29 发 `2026.11.30-beta.1` 就是用户指定的，规范里的「当天」让位于用户决定）。
   同一天再发一轮内测就递增 `-beta.N`，不要新建日期段。
4. `git tag -l <版本>` 为空（已存在会被 `release.yml` 拒绝或需要强推）。
5. 本地自验全绿：`bash scripts/release-smoke.sh`（加 `--fast` 跳过全量测试）。它跑
   `fmt` → 版本号门禁 → 清单门禁 → 全量 `cargo test` → `build` → `check`，**不产出包**。
   > **本机 CLI 落后于 `engines.openidea` 下限时**（例：2026-12-23 本机 CLI 0.1.61 = API 1.24，
   > 清单已钉 `^1.25`），第 5/6 步 `openidea-plugin build` / `check .` 会报
   > `engines.openidea "^1.25" does not match this IDE's plugin API 1.24.0`。这是已知环境限制：
   > **不要在本机源码重装 CLI**（Windows 无预编译资产，约 27 分钟且占 1G+ 磁盘，用户明确要求
   > 用 CI 的 CLI、不占本地资源）；`build` / `check` / 签名 / 打包以 CI 为准（`release.yml` 与
   > `build.yml` 会下载 release 的 linux CLI 资产 `openidea-plugin-linux-x86_64.gz`）。本地照跑
   > `release-smoke.sh --fast`，把这几步的失败原因如实记进发行检查清单即可。
   > 本机 Windows 要跟上基线：跑 `.github/workflows/cli-windows.yml`（`workflow_dispatch`，按
   > `CLI_TAG` 检出 `l0ng-ai/openidea` 编译），`gh run download <run-id> -n openidea-plugin-windows-x86_64`
   > 后把 `openidea-plugin.exe` 放到 `~/.cargo/bin/`（首次 Windows 无 Rust 缓存约 40–50 分钟）。
   > artifact 下载走 `curl -x http://10.10.0.24:7890` 续传（17.8 MB，直连/无代理很慢）。
6. **真机验收（默认跳过，用户点名才跑）**：`node scripts/cdp-e2e.mjs --launch --prepare`，**退出码 0 才算过**。
   > **这一条不是默认步骤。** 它会**杀掉正在运行的 OpenIDEA 再重启**，用户此刻正在用 IDE 就等于被
   > 打断工作。只有用户明确说出「真机验收」「跑一下 cdp」「验一下面板」这类话时才执行；
   > 用户只说了「发版」时，把它跳过去，也不要追问要不要跑。

   它会带 `--remote-debugging-port=9222` 重启、补齐
   `%APPDATA%\ai.l0ng.openidea\plugins\` 的 `links.json` 与 `grants.json`（缺授权是**静默不加载**），
   然后断言七项：CDP 可达 → 主壳 → 包页 target → `window.openidea` 桥 → `#statusRight` + 5 个页签 →
   切一次页签 → 截图。证据落 `.local/acceptance/ci/<stamp>/`，失败时多一份宿主日志尾。
   它是唯一能看到「接缝」的一步：单测与 web 契约各测一侧，**能力没授权**和**包页收不到 state 推送**
   这两类事只有跑起来的 IDE 能暴露，而且表现为「静默」——页面空着、日志不报错。
   注意它验的是**本工作树**（`dist/plugin.wasm` + `web/`），不是已安装的包；跑完
   `links.json` 按需还原成 `{"paths": []}`，否则下次启动仍从工作树加载。
   托管 CI 跑不了这一步（原因与六轮排查见 `docs/验收文档/20261203-2300-CDP真机验收探针与CI结论.md`）。
7. `openidea-plugin check .` 回显的版本号正确。

## 3 CHANGELOG 与 change-notes

`release.yml` 按 `awk` 从 `CHANGELOG.md` 提取 `## [<版本>]` 段作为 Release 正文。**段名必须等于版本号原文。**

两条用户口径：

- 一条一行。条数**不设硬上限**（2026-12-06 用户定，此前写的「≤8 条」已作废）；
  但一条只说一件事，别把两处改动塞进一行。
- `plugin.toml` 的 `change-notes` 是**详情页「新功能」**的内容，与 CHANGELOG 各自维护；改版时两处都要看。

**拆段的坑**（2026-11-29 踩到）：首次发版时 `CHANGELOG.md` 只有一个 `[Unreleased]` 段，里面堆着已发布版本的功能清单。
若整段改名成新版本号，发行说明会把**旧功能说成新增**。正确做法是把历史清单归到它真正属于的那个版本段，新段只写本次真实变更。

**验证提取结果**（改完必跑，别只看文件）：
```sh
TAG=2026.11.29; awk -v ver="$TAG" '
  BEGIN { want = "## [" ver "]"; p = 0 }
  { if (p && substr($0, 1, 4) == "## [") exit
    if (index($0, want) == 1) { p = 1; next }
    if (p) print }' CHANGELOG.md
```

## 4 发行提交与 tag

```sh
git add <改动>
git commit -F .local/msg-<主题>.txt     # 禁 -m 带反引号，Git Bash 会吃掉
git push github master
git push origin master
git tag <版本>                          # 不带 v
git push github <版本>                  # 这一步触发 release.yml
git push origin <版本>                  # Gitee 也要有 tag，否则镜像那步 400
```

**tag 必须指向包含全部改动的那个提交。** 如果打了 tag 之后又改了要发的东西，`git tag -f <版本> <新提交>` + `git push -f github <版本>`（Gitee 那侧同样补推）。

**Gitee 必须先有这个 tag**（2026-12-03 踩到）：只推 GitHub 时 `release.yml` 前两个作业全绿，
`Gitee mirror` 在 `POST /releases` 上以 `curl: (22) … 400` 死掉，`Both mirrors` 那步连带 skipped。
本地用有效 token 复现 GET 正常、POST 才 400，说明不是 token 权限问题，而是 `tag_name` 指向的 tag
在 Gitee 侧不存在（前两版 beta 的 tag 都在 Gitee 上，所以此前没暴露）。
修法：`git push origin <版本>` 后 `gh workflow run release -f tag=<版本>` 重跑，别删 tag 重打。

推送凭据：GitHub 走 `gh`（本机已 `gh auth setup-git`），Gitee 走仓库级令牌。
推 Gitee 报 TLS 握手失败时用 `git -c http.proxy= -c https.proxy= push origin master` 直连。

## 5 CI 发行轮（唯一构建者）

tag 推送后 `release.yml` 自动跑，三个作业：

| 作业 | 做什么 |
|---|---|
| `build + sign + verify` | `cargo` 构建 wasm → `scripts/release.sh`（build + 签名 pack + sha256 + check）→ 上传 artifact |
| `GitHub Release` | 建 Release、挂包与 `.sha256`、**回读资产校 sha256** |
| `Gitee mirror` | 调 Gitee API 建发行版、传同样两个附件、**`Both mirrors must match the built sha256`** |

读数（结论只认 `conclusion`，不认 `gh run watch` 的退出码）：
```sh
gh run list --workflow=release.yml --limit 3
gh run view <run_id> --json conclusion,status,jobs
gh run view <run_id> --log-failed          # 红了先看这个
```

CI 一轮约 3~5 分钟，用后台任务跑 `gh run watch <run_id> --exit-status`，别前台干等。

### 内测标记怎么传到两端

`meta` 步骤按版本号里有没有 `-` 写出 `prerelease=true|false`，两端都用它：

- GitHub：`gh release create --prerelease`；重跑时对已存在的 Release 走 `gh release edit --prerelease`，
  所以「先发成正式、再补标记」也能纠正。
- Gitee：只在 `PRERELEASE` 非空时把 `prerelease` 塞进请求（空值会被拒，见 §9）。

**这个步骤输出必须在 `package` 作业的 `outputs:` 块里声明**，否则 `needs.package.outputs.prerelease`
读到空串——而空串在 `[ = "true" ]` 里静默等于「不是内测版」，GitHub 那边就打上 `prerelease: false`，
全程没有任何报错。2026-11-30 就是这样发的第一版 beta。

### 重跑已有的 tag（不重新打 tag）

```sh
gh workflow run release --repo <owner>/<repo> -f tag=<版本>
```

两点容易误解：

- **工作流文件取默认分支的**（`workflow_dispatch` 就是这么工作的），**代码取 `inputs.tag` 指向的提交**
  （`release.yml` 里 `ref: ${{ github.event.inputs.tag || github.ref }}`）。所以**只改 CI 逻辑不用重打 tag**：
  把工作流修到 master，再 dispatch 同一个 tag 即可，产物仍是那个 tag 的源码构建的。
- 重跑是幂等的：Release 已存在就 `--clobber` 换资产、附件同名先删后传。Gitee 侧同理，先查
  `tag_name` 是否已有发行版，有就走 PATCH（不是再 POST，POST 会报「该标签已经存在发行版」）。

## 6 三方 sha256 校验（不执行不算发布完成）

```sh
# CI 自己报的
gh run view <run_id> --log | grep -E "sha256 " | tail -1

# GitHub 资产
gh release view <版本> --json assets    # digest 字段即 sha256

# 两端下载物各算一遍（别复用本地文件）
W="$LOCALAPPDATA/Temp/vfy"; mkdir -p "$W"
# GitHub 直连在本机约 2 KB/s（1.9 MB 要 25 分钟，还会停滞）——必须走代理；Gitee 直连 ~700 KB/s
curl -fsSL --max-time 120 -x http://10.10.0.24:7890 -o "$W/gh.oiplugin" "https://github.com/<owner>/<repo>/releases/download/<版本>/<id>-<版本>.oiplugin"
curl -fsSL --max-time 60 -o "$W/ge.oiplugin" "https://gitee.com/<owner>/<repo>/releases/download/<版本>/<id>-<版本>.oiplugin"
sha256sum "$W/gh.oiplugin" "$W/ge.oiplugin"
```

**下载一定要带边界**：`--max-time` + 代理。2026-12-23 发行时子智能体照着旧版步骤直连 GitHub
下载 1.96 MB 资产，实测 ~2 KB/s、中途两次停滞，**光这一步花了约 25 分钟**（整个发行 48 分钟里
CI 只占 ~10 分钟）；同一文件走代理 `-x http://10.10.0.24:7890` 约 106 KB/s（~18 秒），Gitee 约
710 KB/s（2.8 秒）。两端下载可以并行跑。

**Git Bash 的路径坑**：`/tmp/...` 在 Git Bash 里是 MSYS 虚拟路径，Windows 版 python 打不开
（`FileNotFoundError`）。下载与校验统一放 `"$LOCALAPPDATA/Temp/<子目录>"`，两边都能用。

顺带一枪：`gh release view --json assets` 里的 `digest` 字段就是资产 sha256，不用另发请求；
但**最终结论仍以「下载物实算」为准**——只认元数据等于信了服务端自述。

**三处一致才算发布完成**：CI 自报 = GitHub 资产 = Gitee 资产。任一不等就是 blocker，先查是不是又出现了第二个构建者。

## 7 登记条目回填

`docs/registry/plugins.songrenshuo.mybatis-sql-visualizer.toml` 加一个 `[[versions]]`：

```toml
[[versions]]
version = "2026.11.29"
package = "https://github.com/<owner>/<repo>/releases/download/2026.11.29/<id>-2026.11.29.oiplugin"
sha256 = "<CI 那轮的实际值>"
```

三处要同步（哈希对不上注册仓 CI 直接拒收）：登记表、`market/official-pr/registry-entry.json`、
`market/official-pr/upstream/plugins/<id>.toml`。

**索引允许多版本混列**（`crates/ide-extension/src/package.rs` 的 `offered()` 按 id 分组用 semver 选最新），
所以旧条目不必删；但**删了 tag 就必须删条目**——指向已删包的条目会让下载 404。

**条目 id 必须等于包内 id**：宿主装包时比对「包内 manifest.id = 索引条目 id」
（`crates/ide-host/src/plugins/market.rs` 的 `verify_market_package`），不等就报
`the download does not match the marketplace's entry`；登记仓 CI 同样比对。改过插件
id 之后，旧包的条目不能留。

### 索引的另一半是自动的

`market/index.json` 不只有本插件：它是官方索引的合并快照（IDE 只有一个市场地址，
用户填自建地址就替换掉官方那份）。官方那一半由 `.github/workflows/market-refresh.yml`
**每日自动合并**（03:17 UTC + 手动触发），发版时**不用**手工同步官方插件列表。

发版时要手工做的只有自己那一条。**别指望 `scripts/build-index.sh`**——它要从 `dist/` 里的 `.oiplugin`
读 digest，而按 §0 本地根本不打这个包，目录里永远只有 `plugin.wasm`。实际做法是**手改那一条**，
改完再用脚本的守卫校验结构：

| 字段 | 改成什么 |
|---|---|
| `id` | 包内 `manifest.id`（**必须相等**，宿主按 `(id, version, digest)` 三元组比对） |
| `version` | 新版本号原文 |
| `download` | 指向**实测能下到字节**的那个发行版附件（本仓条目走 Gitee，避开国内直连 GitHub raw 不稳） |
| `digest` | §6 实测的三方一致哈希 |
| `capabilities` | 与包内清单一致。`java.agent` 由 `[[contributes.javaAgents]]` 声明，`check` 会列在能力清单里，索引漏了也算不符 |
| `notes` | 这一版的实际变更，一段一行，前缀写新版本号 |

改完三道自查：

```sh
python -c "import json;json.load(open('market/index.json',encoding='utf-8'))"   # 结构没坏
bash scripts/refresh-market.test.sh                                            # 13 条守卫星仍绿
curl -fsSL "https://gitee.com/songrenshuo/openidea-mybatis-sql-visualizer/raw/master/market/index.json"   # 推完看线上
```

最后一枪是**端到端**：从线上索引里取 `download` 拉包、算哈希、与条目 `digest` 比。索引条目写对但
`download` 指向不存在的附件时，前三道自查全绿，用户点下载却必然 404——只有这一枪能发现。

**提交节奏：回填与收尾合并成一次提交。** 每次 push master 都会触发 gate CI（约 3–4 分钟一轮）。
2026-12-23 发行时先推「回填 digest」、再推「清单收尾」，白多跑一轮（3m45s）。把 digest 回填、
清单最终读数、端到端一枪结果凑齐后一次提交推送，gate CI 只跑一轮。整轮发行的时间账：
CI 本身约 10 分钟（release 5m39s + gate 4m06s）、物料与本地门禁约 6 分钟；**大头是 §6 的下载
（直连 GitHub 25 分钟）**——走代理后全程可压到 15 分钟以内。

界线：**自己的条目 = 发版动作，官方那一半 = 每日自动**，两者由同一次 merge 落到同一个
文件，但只有前者需要人。守卫与本地自测见 `scripts/refresh-market.py` 的注释和
`scripts/refresh-market.test.sh`。

### beta 不进登记表

登记 PR 只收去掉后缀的版本（§1）。beta 发完，登记材料里的 `[[versions]]` 保持注释、
`download`/`digest` 保持 `null`，等正式版再填；那时候旧 beta 的哈希不搬用，一个版本对一条登记。

### 提 PR 被官方收录之后

`docs/registry/` 的 PR 合流后，官方索引里就有了 `songrenshuo` 与该插件，自建索引不再是
安装签名包的唯一途径：

- `market-refresh.yml` 仍能跑。两边同时列同一个发布者时 CLI 会拒绝
  （`may not list publisher "songrenshuo"`），`scripts/refresh-market.py` 会把官方那半里的
  我们剪掉再合并并打印提示，不会因此变红。
- 那时可以把市场地址改回官方默认（或清空用户填的值），这个 workflow 就成了无害的空转，
  可以删。
- 保留自建索引仍有一个理由：国内直连 GitHub raw 不稳，而自建条目的 `download` 指向
  Gitee 发行版。留不留是用户的选择，不是流程要求。


## 8 已踩过的坑

| 坑 | 事实 |
|---|---|
| **两个构建者** | 见 §0。本地包与 CI 包哈希必然不同 |
| **GitHub 资产直连下载极慢** | 本机直连 GitHub 实测 ~2 KB/s（1.96 MB 要 25 分钟，还停滞两次），把 2026-12-23 整轮发行从 ~15 分钟拖到 48 分钟。必须 `curl -x http://10.10.0.24:7890`（~106 KB/s）或直接下 Gitee（~710 KB/s），见 §6 |
| **本机 CLI 低于清单下限** | 清单钉 `^1.25` 而本机 CLI 0.1.61（API 1.24）时，`openidea-plugin build`/`check .` 与 `release-smoke.sh` 的第 5/6 步会报 `does not match this IDE's plugin API`。**不要本地源码重装 CLI**（约 27 分钟 + 1.2 GB，用户口径用 CI 的 CLI）；以 `release.yml` / `build.yml` 下载的 linux CLI 资产为准，清单里如实记原因 |
| **`download` 里带花括号** | 2026.12.23 之前本插件条目写成 `https://gitee.com/{SongRenShuo}/…`（占位花括号没替换），实测 `%7BSongRenShuo%7D` → 404。必须是小写用户名、无花括号：`https://gitee.com/songrenshuo/…` |
| **push 一次跑一轮 gate CI** | 每次 push master 触发 gate（~3–4 分钟）。回填 digest、清单收尾读数、端到端一枪结果凑齐后**一次提交推送**，别分两三次推（2026-12-23 多推一轮 gate 3m45s） |
| **Gitee 400** | CI 的 `GITEE_TOKEN` secret 必须能写**本仓**。原版仓的 token 若「选择仓库」范围不含本仓，建 release 报 `curl: (22) ... 400`；手动用有效 token 复现能成功即证明是 token 问题。换法：`echo "$TOKEN" \| gh secret set GITEE_TOKEN` |
| **Gitee 400 的第二种真因** | 同一个 `curl: (22) ... 400` 也可能是 **Gitee 侧没有这个 tag**。判据：本地 token 跑 GET `/releases` 正常、POST `/releases` 才 400，且 `git ls-remote --tags origin` 里查不到该 tag。修法见 §4：补推 tag 后 dispatch 重跑 |
| **`prerelease` 空值被拒** | `--data-urlencode "prerelease="` 返回 `{"messages":["prerelease is invalid"]}`。只在值非空时追加该参数 |
| **改标记必须 PATCH** | 对已有 tag 再 POST 报 `{"message":"验证错误，该标签已经存在发行版"}`。PATCH 是整条替换，`tag_name`/`name`/`body` 三必填，漏一个就 400 |
| **步骤输出漏声明** | `needs.<job>.outputs.<k>` 只有在作业 `outputs:` 块里声明过才有值。漏了是空串，`[ = "true" ]` 判假，静默发成正式版 |
| **删 tag 连带删发行版** | Gitee 的发行版挂在 tag 上，`git push origin :refs/tags/<tag>` 会一并清掉发行版，无需单独调 releases 接口（实测 404 确认已不存在） |
| **Gitee 没有删 tag 的 API** | 公开 v5 的 tags 只有 `GET` / `POST` 两个端点，调 `DELETE /repos/<o>/<r>/tags/<tag>` 返回的是**HTML 404 页**（形态本身就是「路由不存在」，别误判成权限）。企业版另有 `tags/destroy`。撤版要连 tag 一起撤就 `git push origin :refs/tags/<tag>`，或去网页「标签」页手删（2026-11-29 实测；原版仓 87 个 tag 一个没删，它的 `--delete-only` 也只删发行版） |
| **`Both mirrors` 被跳过** | 它排在 Gitee 上传之后，Gitee 一红这步就 skipped——三方校验形同虚设。所以 Gitee token 必须一次修对 |
| **tag glob** | `release.yml` 用 `tags: ['[0-9]*']` 匹配数字开头的版本 tag。字符类在此处可用（`v[0-9]*` 在生产验证过） |
| **`gh release create` 接受无 v tag** | 实测通过（2026-11-29 首轮） |
| **跨午夜 / 用户指定日期** | 版本号该填哪天是用户决定，别自己猜；用户说了日期就按用户的（§2） |
| **索引条目不会自动跟包** | 索引跟**已发布的包**走，不跟清单走。发了新 id 或新版本，`market/index.json` 不会自己变，必须按 §7 手改并做端到端验证 |
| **托管 CI 跑不了 CDP 验收** | GitHub `windows-latest` 上 IDE 与 WebView2 都起来了，但浏览器进程的命令行里**没有** `--remote-debugging-port`：9222 无监听、无 `DevToolsActivePort`。已逐条排除 App 构建（正式版/nightly）、运行时版本（157→158）、变量继承（pwsh/cmd/node 三层都读到值）、管理员权限（`runas /trustlevel:0x20000` 同样失败）。要 CI 化只能换自托管 runner；否则就是 §2 第 6 步在本地跑 |
| **节流类测试别用进程全局状态** | 命令的错误路径都会走 `common::fail` → 通知节流。节流槽若是全局的，并行测试会互相改写签名，gate 上表现为偶发 `left: 2 / right: 1`（2026-12-03 一次 664 通过 1 失败，本地不复现）。测试期按线程隔离，别靠加锁补救 |

## 9 Gitee API 速查

```sh
TOKEN=$(python -c "import json;print(json.load(open('.local/gitee-token.json'))['gitee_personal_access_token'])")
API="https://gitee.com/api/v5/repos/songrenshuo/openidea-mybatis-sql-visualizer"

# 列发行版
curl -s "$API/releases?access_token=${TOKEN}&per_page=100"
# 建发行版（target_commitish 必填，GitHub 不要）
curl -s -X POST "$API/releases" --data-urlencode "access_token=${TOKEN}" \
  --data-urlencode "tag_name=<版本>" --data-urlencode "target_commitish=master" \
  --data-urlencode "name=<版本>" --data-urlencode "body=<正文>"
# 改发行版（改 prerelease 只能走这条：POST 再说一次会 400「该标签已经存在发行版」）
# PATCH 是整条替换：tag_name / name / body 三项都必须非空，少一项就 400
# （只发 prerelease 会一次报 tag_name、name、body 三条 missing）
curl -s -X PATCH "$API/releases/<id>" --data-urlencode "access_token=${TOKEN}" \
  --data-urlencode "tag_name=<版本>" --data-urlencode "name=<版本>" \
  --data-urlencode "body=<正文>" --data-urlencode "prerelease=true"
# 传附件
curl -s -X POST "$API/releases/<id>/attach_files" -F "access_token=${TOKEN}" -F "file=@<包>"
# 删发行版
curl -s -X DELETE "$API/releases/<id>?access_token=${TOKEN}"
```

三个字段级坑（2026-11-30 逐个实测）：

| 现象 | 真因 |
| --- | --- |
| `{"messages":["prerelease is invalid"]}` 400 | `prerelease=` 空值也发。只在值非空时追加这个参数，不传等价于 false |
| `{"message":"验证错误，该标签已经存在发行版"}` 400 | 对已有 tag 再 POST。改 flag 要走 PATCH |
| `{"messages":["body is missing"]}` 400 | PATCH 漏 `body`。整条替换，三个必填字段都要带 |

令牌存 `.local/gitee-token.json`（`.local/*` 已被 gitignore，唯一放行 `README.md`）。**绝不入库、不写进日志。**

## 10 不做

- 不擅自 push tag / 发 Release / 提登记 PR——需用户明确授权。
- 不改已发布版本的 tag（下载地址依赖它）；只有**未发布**的试验版可撤。
- 不在本地打包（§0）。
- **不在本机源码重装 `openidea-plugin` CLI**（Windows 无预编译资产，约 27 分钟 + 1.2 GB 临时目录；
  用户明确要求用 CI 的 CLI、不占本地资源）。本机 CLI 落后于清单下限时按 §2 第 5 步说明处理。
- 不在托管 CI 里跑 CDP 验收（§8）：本地一条命令的事，别为它养一个永远红的工作流。
- 不默认跑真机验收（§2 第 6 步）：它会杀 IDE 重启，只在用户点名时做，别自作主张。
- 不把 `engine/ENGINE_VERSION` 绑到本仓版本号——那是引擎 jar 自己的版本，归 IntelliJ 仓管。
