---
name: openidea-ide-acceptance
description: OpenIDEA 插件（plugin.toml + Rust/wasm 或纯声明）的真机验收作业法：构建产物与重启的生效判定、面板（包页 vs 代码绘制）走查、命令/菜单/面板/设置/MCP 分组验收、读数与缺陷登记、缺陷并行修复后复验。当用户要求「验收这个 OpenIDEA 插件」「真机走一遍功能」「点一下面板看看」或排查「改了没生效/面板是空的」时使用。
---

# OpenIDEA 插件真机验收

面向在真实 OpenIDEA（Tauri 桌面应用）里逐个功能点验，产出可复核的读数与缺陷表。单元测试绿不等于功能对：
本流程的价值在于抓「两侧各自自洽、接缝处不通」的缺陷（协议改版、包页不重渲染、设置键漂移）。

## 1 先确认三件事，否则后面全是假读数

1. **产物新鲜度**：`dist/plugin.wasm` 的 mtime 必须晚于最近一次 `src/` 改动。
   ```bash
   ls -la dist/plugin.wasm && git log -1 --format=%ci
   ```
   改了代码没 `openidea-plugin build`，IDE 跑的还是旧 wasm；**清单（plugin.toml）变更是重启生效，代码变更是 build + 重启**，两条路独立，
   别用「新菜单出现了」推断代码也是新的。
2. **清单自洽**：`openidea-plugin check .` 必须 `ok`（它只校验清单引用到的文件：图标/页面/schema；没被声明的资产不读也不进包）。
3. **能力与授权**：新增 `required` 能力会让已 link 的插件**静默不加载**。备份并检查
   `%APPDATA%\ai.l0ng.openidea\plugins\grants.json`，缺批准就补，再强杀进程重启（`Stop-Process -Force`，别只关窗口）。

CLI 常不在 Git Bash 的 PATH 上，一律用绝对路径：`C:\Users\USER\.cargo\bin\openidea-plugin.exe`。

## 1.5 用 WebView2 CDP 代替 robot-server（2026-12-02 实测）

robot-server（`:8580`）是 IntelliJ 的 Swing 组件树，**OpenIDEA 没有**（Tauri + WebView2，自绘 UI）。
但 WebView2 自带 DevTools 协议，拿到它就有了「可查询、可点击的活树」：

```powershell
Stop-Process -Name openidea -Force
$env:WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS='--remote-debugging-port=9222'
Start-Process 'D:\RuanJian\OpenIDEA\openidea.exe'
curl http://127.0.0.1:9222/json/list
```

`/json/list` 会列出：IDE 主界面（`http://tauri.localhost/`）+ 每个插件页面
（`http://openidea-plugin.localhost/<plugin-id>/<version>/web/<page>.html`）+ 预览页
（`…/web/preview.html?openid…`，**它是独立 webview，不是主窗 overlay**）。

封装好的客户端：`record/cdp.py`（`targets()` / `attach('page'|'iframe')` / `eval(js)` / `shot(name)` /
`click_text(text)`）。要点：

- **编辑器是 CodeMirror 的 DOM**：`.cm-plugin-gutter-action` 就是插件的 gutter 图标，
  按 `getBoundingClientRect().top` 分组即可数「一行几枚」，`aria-label` 直接给出动作名——
  比 `rec.find_icons()` 的像素判色可靠得多（后者会把同行的两枚图标平均成一个 x）。
- **插件页面状态可直接读**：`#pvExplain.disabled`、`#pvMoreMenu .pv-more-item` 的 id 与 disabled、
  `#pvStatus.innerText`（降级原因就在这），改 `#pvInput.value` + `dispatchEvent('input')` 再点按钮，
  就能在真实页面上把一条链路走完。
- 页面是「推 state」模型：点完按钮等 2–3 秒再读，别在同一帧里断言。
- 中文 Windows 控制台是 GBK：脚本输出中文一律 `PYTHONIOENCODING=utf-8`，否则 `UnicodeEncodeError` 打断整段。
- 端口 9222 只在带环境变量启动的那一次存在；IDE 重启后要重新带变量启动。

## 1.6 一条命令的冒烟（发版前必跑）

上面的手工步骤已经脚本化：`scripts/cdp-e2e.mjs`（零依赖，Node 22 内置 fetch/WebSocket）。

```bash
node scripts/cdp-e2e.mjs --launch --prepare   # 杀 IDE、带 9222 重启、补 links/grants、跑断言
node scripts/cdp-e2e.mjs                       # 已开着 9222 时直接连
```

- 退出码即结论；证据在 `.local/acceptance/ci/<stamp>/`（`report.md` / `report.json` / `shell.png`，失败多一份宿主日志尾）。
- 七项：CDP 可达 → 主壳 → 包页 target → **host bridge**（`window.openidea.postMessage`，没有它的页面会画出来但是死的）→ 挂载态（`#statusRight` + 5 个页签）→ 切页签 → 截图。
- 两个坑写在脚本注释里：别用 `Target.createTarget` 开包页（不注入桥）；页面是推 state，点完要轮询。
- 托管 CI（GitHub `windows-latest`）跑不通：WebView2 不接受 `--remote-debugging-port`，浏览器进程命令行里看不到这条参数。已排除 App 构建、运行时版本、变量继承、权限令牌；要 CI 化只能上自托管 runner。详见 `docs/验收文档/20261203-2300-CDP真机验收探针与CI结论.md`。

### 1.6.1 CDP 够不到的三件事（2026-12-04 实测，别再浪费时间）

| 想验的 | CDP 能不能 | 原因 / 替代 |
| --- | --- | --- |
| 键盘映射（如 `Alt+Shift+Q` / `Alt+Shift+J`） | **不能** | 键位在宿主 Rust 侧处理。`Input.dispatchKeyEvent`（rawKeyDown/keyUp）与页面里 `dispatchEvent(new KeyboardEvent('keydown',{altKey,shiftKey}))` 都到不了；对照实验：已知好用的 `Alt+Shift+Q` 同样无反应。要么人按一次，要么改成调用命令本身 |
| 设置窗口 | **能**（2026-12-04 实测纠错） | 它就是一个 `page` target（标题 `OpenIDEA`）。关键是**先真的把它打开**：工具栏「IDE 和项目设置」按钮只弹菜单，要再点菜单里的「设置…」（`Ctrl+Alt+S`）。点完 `/json/list` 立刻多一个 target，之后照常驱动 DOM |
| 预览弹框（`preview.html?openid…`） | **待查** | 点「在弹框中打开」后既没有新 target 也没有新窗口（2026-12-04 试了两次）。可能是同页内嵌而非独立 webview；下次在「预览已渲染」的状态下再测一次 |

能验的：主壳 DOM、面板页（bridge/状态行/页签）、靠右键菜单驱动的命令（`Input.dispatchMouseEvent` 右键 + JS `it.click()` 点菜单项是好用的，实测能跑 `preview-sql`）。

> 顺带一条判据：宿主会在设置窗弹「某些快捷键已被其他应用占用」的 toast，列出真正到不了 IDE 的键。排查「按了没反应」先看这张单子——2026-12-04 本机列的是 `Ctrl+Alt+P, Alt+Tab, Alt+Shift+Tab, Alt+Shift+E`，`Alt+Shift+Q` / `Alt+Shift+J` 不在其中。

## 2 夹具先行

在测试项目里准备**能判定**的输入，每条对应一个可写进文档的预期：

| 类型 | 建议夹具 | 判据 |
| --- | --- | --- |
| XML | 一个 namespace + `<if>`（含方法调用）+ `<foreach>` | exact / unresolved（方法调用必须 unresolved 且不出 SQL） |
| SQL | 一个无 WHERE 的 DELETE + 一条带前导通配符的 SELECT | `unbounded-write: yes`、`leading_wildcard_like` |
| 日志 | 每组 `Preparing/Parameters/Total`（带毫秒时间戳）+ 一条 `Updates` | 耗时为时间戳差、`Total` 记结果行数、`Updates` 记影响行数 |
| JSON | 表结构（含主键）与回滚输入 | CRUD 五段、回滚 snapshot+reverse |
| 运行 | Application / Spring Boot / JAR 运行配置 | 捕获链（agent 通道）才可能验证 |

## 3 走查顺序

1. **命令/菜单**：先看右键菜单条数与分组（`projectView.context` 会把选中文件**绝对路径**当参数传进命令），
   再逐个跑，把 Output 原文里的关键字段抄进文档（`source:`、`class:`、`confidence`、`entries:`）。
2. **面板**：先空态，再灌数据，再交互（筛选/搜索/暂停/清空/复制/页签）。
   - 判「复制」必须**读回剪贴板**（`Get-Clipboard`），不看按钮有没有反应。
   - 判「筛选」必须让**行数变化**（`共 2 条`），只看输入框里有没有字是假验。
3. **设置与依赖设置的功能**（导航/注入/inlay/诊断）：设置页若无法自动化操作，直接标「阻塞（原因）」，
   **不要**因为「命令都跑了」写成通过。
4. **MCP**：`tools/list` 数一遍（自带 + 插件工具），再抽 1–2 个端到端调用；确认 `readOnly` 工具不写库。
5. **安装态/降级**：无引擎 jar、未授权能力、无运行配置时，必须给出可读原因而不是崩或空转。

## 4 桌面自动化（Computer Use）要点

- 元素索引（AX）优先；web 内容里的输入框经常「接受点击但不聚焦」，**输入后必须回读**（`textfield = orders` 才算成功），
  不行就用**最新截图**上的坐标点击 + `typeText`，再回读。
- 坐标只能取自当前帧截图；虚拟化列表的 AX 坐标可能是 `y=9384` 这种，不能当屏幕坐标用。
- 独立子窗口（Settings）常是独立 Tauri 表面：坐标输入会被拒（`independent_surface_requires_association`），
  只能靠元素索引；AX 往往不暴露左侧导航——这正是设置页验收常年阻塞的原因。
- 切窗口后重新 `list_windows` 取 `window_id` 再绑定；判「按了没反应」先怀疑绑错窗口。

## 5 读数与缺陷登记

- 每条验收写成「操作 + **实际读数** + 判定」，例如
  `筛选：输入 orders → 共 2 条（只剩两条含 orders 的语句）→ 通过`。
- 缺陷表字段固定：`编号 | 现象（真机读数） | 定位（文件:行/根因） | 状态（已修+提交/待修/阻塞）`。
- **不把未验写成已验**；阻塞项写清阻塞原因与解阻条件。

## 5.1 验收矩阵必须带「窗口数」这一维（2026-12-05 实测）

单窗口全绿不代表好。两个工程窗口同开时，**两个面板都在跑自己的重试/刷新循环**，
它们互相的推送会串味：

- 实测：重试退避的档位在 `2 秒 ↔ 4 秒` 之间来回跳，40 s 内 21 次，永远上不到 8/10
  （另一窗口的 tick 被本窗口当成「外来消息」，把档位归零）
- 做法：每个「周期性 / 有状态机」的面板行为，至少跑一次 **1 窗口** 与 **2 窗口** 两组读数
- 双窗口下的读数判据：`/json/list` 里会有 2 个 `log-panel` iframe，**要分别 attach**，
  不要只读第一个就当结论

## 5.2 断言型文案必须能被机器事实证实

状态行写「全被占用」「全部失败」「没有数据」这类**事实断言**时，必须拿外部命令对一遍
（端口 `netstat -ano | grep :1789`、文件 `ls`、DB `SELECT count(*)`）。
本轮反例：`netstat` 显示 `17891–17900` 全空，状态行却写「端口 17891–17900 全被占用」——
因为「走完窗口」被一律读成「被占用」，而十个端口全拒绝连接其实是「目标应用还没启动」。
对不上时，要么改判定逻辑，要么把文案降级成中性描述（「内没有服务在监听」）。

## 6 缺陷并行修复 → 复验

- 一个缺陷一个车道（worktree + 分支），派活时写死「每完成一件可提交的就提交」「只跑本模块测试」。
- 复验只认**真机读数变化**（行数、耗时、剪贴板、页签内容），不接受「单测绿所以好了」。
- 修完跑一次合并门禁：`cargo fmt --all --check` + `cargo test` + `build` + `check`；构建并发 ≤2，长命令后台跑，禁 sleep 轮询。
- **clippy 是最后一道**：改完代码再跑 `cargo clippy --all-targets -- -D warnings`。本轮先跑 clippy
  后改代码，CI 连红两次（`collapsible_if`、`unused_must_use`），本地却是绿的。
- 多车道合流必看 `ROADMAP.md`：各车道都加 P 行，冲突解决是「取 ours + 把车道那行改成下一个空号」。
- 合流后先 `cargo check --all-targets` 再 `cargo test`；`json!` 字段变多会撞
  `#![recursion_limit]`（本轮 256 → 512）。
- 双推时 GitHub 的 badge 工作流会先自动提交一次；用 `git merge github/master`，别 rebase 后强推 Gitee。

## 7 这个平台的专属陷阱

| 陷阱 | 事实 |
| --- | --- |
| 包页（`web =`）没有宿主工具栏 | 页面自带顶栏，`View.toolbar` 不参与渲染；按钮要画进页面 |
| `host::refresh_view` 对包页不重渲染 | 页面只认 `post_view_message` 推的 `state`；命令改了状态要显式推 |
| 代码绘制的 `Body::Html` 与包页是两条通道 | 0.1.51 实测 `Html` body 的「页面 → 宿主」消息不到达；要交互就用包页 |
| 协议改版漏改生产者 | 页面只认 `state` 而命令仍发 `load`：命令输出正常、页面空态。改协议先 `grep` 全部生产者 |
| 视图位置 | 原版式侧边栏是 `location = "right"`；底部能开不代表右侧也在，图标/位置要单独复验 |
| 菜单 `when` | 没有按扩展名的现成上下文键；要过滤得自己 `host::set_context` |
| 设置键漂移 | 清单 schema 的键和代码里 `host::setting_string` 的键必须同名；写探针（改一个值看命令输出里的 `dialect:`）才能证伪 |
| MCP stdio 钉定 | `openidea --mcp-stdio --project <path>` 是**连接级**钉定；去掉 `--project` 就按客户端 cwd 解析，cwd 必须在受信任位置/后台服务的项目里 |
| 桌面输入 | 中文路径/命令行会乱码；PowerShell 5.1 读无 BOM UTF-8 脚本会炸，含中文一律 `pwsh` |