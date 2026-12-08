#!/usr/bin/env bash
# 发版前本地自验（release smoke）：把每一道本地门禁跑完。**不产出发布包。**
#
# 用法（仓库根）：
#   bash scripts/release-smoke.sh            # 全量：fmt / 门禁脚本 / 全量 test / build / check
#   bash scripts/release-smoke.sh --fast     # 跳过全量 cargo test
#
# 为什么不再在这里打签名包
# ------------------------
# 2026-11-29 之前，这个脚本用本机密钥打一个签名包，CI 的 release.yml 又在
# Ubuntu 上重新 build + pack 了**另一个**包——同一份源码在 Windows 与 Linux
# 上编出的 wasm 并不逐字节相同（实测差 128 字节，包 sha256 分别
# 681a61ac… 与 241b0a2b…）。登记表填的是本地那个哈希，于是与 GitHub 资产
# 对不上，`Both mirrors must match the built sha256` 那一步就失去了意义。
#
# 现在的分工：
#   - 本地：只验证源码是好的（fmt / 测试 / build / check）。跑完给你的是读数，
#     不是可发布的包。
#   - CI：release.yml 是**唯一**的构建者。它 build + 签名 + pack + 校验哈希 +
#     双端上传 + 回读。你要装的包，从那条 workflow 的 Release 附件下载。
#
# 想在本机试装，用 `dist/plugin.wasm` 走 link 模式，或直接下 CI 的附件。
set -euo pipefail

SKIP_TESTS=0
[ "${1:-}" = "--fast" ] && SKIP_TESTS=1

say() { printf '\n=== %s\n' "$*"; }

say "1/6 代码格式"
cargo fmt --all --check

say "2/6 版本号与清单门禁"
bash scripts/check-version-format.sh
bash scripts/check-manifest-api.sh
# 索引里的 `digest` 是内容摘要（宿主用 blake3 重算后比对），不是包的 sha256。
# 回填时把手里的 `sha256sum dist/*.oiplugin` 抄进去，形态完全合法、登记表也一致，
# 但所有人都装不上——2026.12.7 就是这么坏掉的。这道闸专抓这一种抄错。
bash scripts/check-market-digest.sh
# 条目里的 `capabilities` 必须等于清单实际要求的能力集（required ∪ optional ∪ 派生）。
# `openidea-plugin index` 只拼 required + optional，`[[contributes.javaAgents]]` 派生的
# `java.agent` 会漏（l0ng-ai/openidea#8720）——2026.12.7 的官方条目就少了这一条。
bash scripts/check-market-caps.sh
# 文案里的裸 HTML 标签同样会坏页面：宿主用 PluginMarkdown（marked + DOMPurify，
# `USE_PROFILES: { html: true }`）渲染 change-notes 与 description*.md，禁标签里没有
# select/option/input/details，所以「同步 <select id>」会变成一个真的空下拉框，
# 非 option 的文本不渲染，后面一整段正文被吞——2026.12.8 的「新功能」页就是这么散的。
bash scripts/check-notes-markdown.sh

say "3/6 agent jar：宿主审批 + 仓库 sha256 pin"
# 换掉 agent/mps-sql-agent.jar 之后，宿主会因为 blake3 pin 不符而**静默跳过**
# -javaagent：进程照常起来、17890 不监听、面板一直空着，Run 控制台只有一行
# `changed since it was approved`。这道闸提醒去 Permissions 里重批，并顺带跑一遍
# 仓库自己的 sha256 pin（D-16）。没有 grants.json 的机器（CI、干净机器）自动 skip。
bash scripts/check-agent-approval.sh --quiet

if [ "$SKIP_TESTS" -eq 0 ]; then
    say "4/6 全量 cargo test（与 CI 同一命令）"
    cargo test
else
    say "4/6 cargo test 跳过（--fast）"
fi

say "5/6 构建组件（只验能编过，不打包）"
openidea-plugin build

say "6/6 按 IDE 的安装语义读一遍清单"
openidea-plugin check .

cat <<'CHECKLIST'

=== 发版走查（人工） ===
本地这一轮只证明源码是好的。发布包由 CI 产出，流程是：

1. 改 plugin.toml 与 Cargo.toml 的 version（YYYY.M.D，两处必须一致）
2. CHANGELOG.md 的段名改成同一天，例如 `## [2026.11.29]`
3. 提交并推 master
4. git tag <版本号>（**不带 v 前缀**）→ git push github <版本号> **并且**
   git push origin <版本号>（Gitee 也要有同名 tag；只推 GitHub 时 release.yml 的
   Gitee 镜像作业会拿 tag 名当 target_commitish，Gitee 上没有这个 tag 就 400）
5. release.yml 自动 build + 签名 + 双端上传；等它绿
6. 从 GitHub Release 或 Gitee 发行版下载附件安装走查：
   - 五个页签各开一遍
   - 静态渲染：mapper XML / 注解 SQL / Wrapper 链 / MPJ 联表各一条
   - 增强捕获：授权 java.agent + net 后启动应用；拒绝档确认报「增强捕获不可用」
     —— 本轮换过 agent/mps-sql-agent.jar 的话，**必须先在宿主里重批**再启动：
     设置 › 插件 › 已安装 › MyBatis SQL Visualizer › Permissions › 批准新的 jar → 应用。
     宿主用 blake3 钉住你批准过的字节，换了字节之后每次 launch 都会静默跳过
     -javaagent（Run 控制台只有一行 changed since it was approved，17890 不监听，
     面板一直空着）。批准后立即生效，不用重启 IDE；手改 grants.json 无效。
   - 粘贴兜底：控制台日志粘进「日志转 SQL」还原成功
   - 设置页各子页打开、改值 Apply、Global/This project 切换
   - MCP：sqlv_render_sql 等只读工具调一次
7. 把 CI 那轮打印的 sha256 回填进 docs/registry/ 的 [[versions]]
   —— 它必须与 Release 附件、Gitee 附件的哈希相同，三方一致才算发布完成
CHECKLIST
