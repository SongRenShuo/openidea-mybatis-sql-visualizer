# 提交稿：nightly release 不附 `openidea-plugin` CLI，钉到 nightly SDK 的插件跑不了 `build` / `check`

> 状态：**草稿 —— 待用户确认后才发**（对外发言规矩：先过目再 `gh issue create`）。
> 目标仓库：`l0ng-ai/openidea`。
> 证据基线：2026-12-06 实测，最近 12 个 release 的资产清单；上游 `v0.1.58-nightly.20261205`（提交 `593875be`）的 workflow 源码。
> 影响面：只影响**插件作者**的 CI，不影响宿主与已发布插件。新能力（如 API 1.21 的 `schedule`、`code.semantics`）
> 先落 nightly，作者要抢先适配就一定会撞上。
> 我们的绕法已落地（见「临时绕过」），所以这条不是阻塞我们，是把缺口报给上游。

## 标题

Nightly releases attach no `openidea-plugin` CLI, so a plugin pinned to a nightly SDK tag cannot run `build` / `check`

## Environment

- 上游 release：`v0.1.58-nightly.20261205`（2026-12-06 01:30:50Z 发布，41 个资产）
- 对照：`v0.1.57`（2026-12-03，64 个资产）、`v0.1.56` / `v0.1.55` / …（各 60–64 个）
- 插件：`songrenshuo.mybatis-sql-visualizer`，`engines.openidea = "^1.21"`，SDK 钉 `v0.1.58-nightly.20261205`
- CI：GitHub Actions，ubuntu-latest

## 现象

我们为了用 API 1.21 的 `host::schedule`（#8195 / #8239），把 SDK 钉到 nightly tag，CI 里
`Install openidea-plugin` 这一步直接 404：

```
curl -fsSL --retry 3 -o /tmp/openidea-plugin.gz \
  "https://github.com/l0ng-ai/openidea/releases/download/v0.1.58-nightly.20261205/openidea-plugin-linux-x86_64.gz"
# curl: (22) The requested URL returned error: 404
```

不是偶发。把最近 12 个 release 的资产拉出来数：

| release | 资产数 | 含 `openidea-plugin-*` |
| --- | --- | --- |
| `v0.1.58-nightly.20261205` | 41 | 无 |
| `v0.1.58-nightly.20261204` | 41 | 无 |
| `v0.1.57` | 64 | **有** |
| `v0.1.57-nightly.20261202.2` | 41 | 无 |
| `v0.1.57-nightly.20261202` | 41 | 无 |
| `v0.1.56` / `v0.1.55` / `v0.1.54` / `v0.1.53` / `v0.1.51` / `v0.1.50` / `v0.1.49` | 60–64 | **有** |

**正式版都带，nightly 一律不带。**

## 为什么绕不过去

CLI 把 `ENGINE_VERSION` 编译进二进制，`check` 时硬比：

```
# 用 v0.1.57 的 CLI 检查一个 ^1.21 的清单
error: plugin.toml: engines.openidea "^1.21" does not match this IDE's plugin API 1.20.0
error: plugin.toml: capabilities.reasons: unknown capability "code.semantics"
```

`check` 子命令只接受一个目录参数（`crates/ide-host/src/bin/openidea-plugin/main.rs` 的
`Some("check") => dir_arg(...)`），没有跳过 engines 校验的开关。所以两条路都死：

- 用上一个正式版的 CLI → 不认新的能力名，engines 也不匹配
- 用 nightly 的 CLI → 资产不存在

上游自己的 `plugins-index.yml` 对这件事是知情的——它下载失败时打一句
`::notice::<tag> has no plugin index or openidea-plugin tool yet` 然后 `exit 0`。
但对插件作者，这不是「跳过一个可选步骤」，是**整条打包流水线过不去**。

## 影响

任何想在 nightly 上抢先适配新 API 的插件作者，都没法在自己的 CI 里跑 `openidea-plugin build` / `check`。
结果是其中一部分会等到下一个正式版才适配，新 API 的早期反馈就来得更晚、更少。

## 建议

在 nightly 的 release workflow 里把 CLI 一起打进去。`release.yml` 已经有构建命令（第 149 行附近）：

```yaml
cargo build --release --locked -p ide-host --bin openidea-plugin
```

nightly 跑的是同一个 workflow（`prerelease: tag.includes("-")`），看起来只是打包/上传那一步被
`skip` 条件挡掉了。如果 nightly 产物是故意精简的，另一个选项是单独发一个只有 CLI 的
`openidea-plugin-<tag>` release / artifact，供 CI 拉取。

## Acceptance criteria

- `https://github.com/l0ng-ai/openidea/releases/download/<nightly-tag>/openidea-plugin-linux-x86_64.gz` 返回 200
- 该二进制 `--version` 输出含 nightly 的版本号，`check` 认得该 tag 引入的能力名
- macOS / Windows 的对应资产（如果正式版有）同样附带

## Alternatives

- **CLI 提供 `--api <version>` 覆盖开关**：让旧 CLI 按新 API 校验。不用等 nightly 发资产，
  但 `build` 还得有新 SDK 可编译，收益不如直接发 CLI。
- **文档写明「nightly 不支持打包，请等正式版」**：最省事，但等于宣布新 API 不能抢先适配。
- **接受现状**（我们目前就是这么过的，见下）：每次 nightly tag 变更首次构建多约 17 分钟。

## 临时绕过（我们已落地，可复用）

先试下载，404 就从同一个 tag 源码构建并按 tag 缓存二进制：

```yaml
- uses: actions/cache@v4
  with:
    path: /tmp/openidea-plugin-bin
    key: openidea-plugin-${{ runner.os }}-${{ env.CLI_TAG }}
- name: Install openidea-plugin ${{ env.CLI_TAG }}
  run: |
    set -euo pipefail
    mkdir -p /tmp/openidea-plugin-bin
    if [ -x /tmp/openidea-plugin-bin/openidea-plugin ]; then
      cp /tmp/openidea-plugin-bin/openidea-plugin /usr/local/bin/openidea-plugin
    elif curl -fsSL --retry 3 -o /tmp/openidea-plugin.gz \
        "https://github.com/l0ng-ai/openidea/releases/download/${CLI_TAG}/openidea-plugin-linux-x86_64.gz"; then
      gunzip -c /tmp/openidea-plugin.gz > /usr/local/bin/openidea-plugin
      cp /usr/local/bin/openidea-plugin /tmp/openidea-plugin-bin/openidea-plugin
    else
      git clone --depth 1 --branch "${CLI_TAG}" https://github.com/l0ng-ai/openidea /tmp/openidea-src
      cargo build --release --locked --manifest-path /tmp/openidea-src/Cargo.toml \
        -p ide-host --bin openidea-plugin
      cp /tmp/openidea-src/target/release/openidea-plugin /usr/local/bin/openidea-plugin
      cp /usr/local/bin/openidea-plugin /tmp/openidea-plugin-bin/openidea-plugin
    fi
```

实测：源码构建首次 **约 17 分钟**（GitHub Actions 标准 runner），之后命中缓存几秒钟。
`v0.1.58` 正式版发布后，同一段代码的 `curl` 分支直接命中，不用再改。
