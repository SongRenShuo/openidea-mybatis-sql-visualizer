# 教训账本（LESSONS）

一条一句话的**规则**，有编号、可 grep、能被守卫脚本和代码注释引用。
来龙去脉写在 `docs/经验总结/` 里，这里只放结论，不重复叙述。

编号只在本仓内连续递增；`scripts/check-lessons-ids.py` 会校验「不重号、不跳号」。

---

## L1 跨文件 plan 里，同一个文件只能有一个 key

下发给宿主的编辑按路径聚合：同一个文件出现两种拼法（`/` 与 `\`、相对与绝对、大小写）
就会被拆成两个条目，宿主只应用其中一条，**不报错**。
任何按路径聚合的接口，路径进集合前先归一化。

> 现场：`rename` 的 id 改了、嵌套 `select=` 没改，命令还回成功。
> 见 `docs/经验总结/20261208-0015-跨文件重命名编辑被宿主静默丢弃-经验总结.md`

## L2 改「下发给宿主的编辑集合」，单测绿不算绿

单测里 plan 是自己拼的，没有宿主「按路径合并 / 落盘」那一层。这类改动必须真机操作一次
并核对磁盘上的文件，反向验证只能证明「代码走到了分支」，证明不了「编辑真的落地」。

## L3 真机验收先排除装置问题，再怀疑代码

两个固定坑：①编辑器里可能是**旧的内存副本**（改了磁盘要重载/重启）；
②页签可能被挤到可视区外（`x = -105`），先 `ShowWindow(SW_MAXIMIZE)`，页签条可用
`mouseWheel` + `deltaX` 横向滚。判据不成立时先修装置，别急着改代码。

## L4 XML 编辑器里的重命名不走我们的 provider

`<select id>` 在 XML 侧改名由 LemMinX 处理，插件的 `rename` provider 根本不会被调用
（诊断日志一条都没有）。跨语言那半边只有**从 Java 侧起手**才生效；
写文档和验收用例时别按「两边都行」假设。

## L5 菜单 `when` 允许、命令必拒，是最容易被漏掉的一类缺陷

`.xml` 上给「检查 SQL / 性能建议」，而命令对以 `<` 开头的文本一律拒 —— 菜单点下去 100% 报错。
`validate_when` 只校语法不校语义，测试又常把「拒绝」固定成正确行为，所以永远不红。
新增菜单项时，必须对着命令的**内容闸**核一遍它到底能不能成功。

## L6 会截断结果的收集，要么全做、要么明确拒绝

按上限取样 / 分页 / 采样，一旦截断会让结果不完整，就不能返回部分结果并声称成功。
跨 mapper 那次：编辑算出来了、被 256 的上限切掉，命令回成功，运行期才 `Invalid bound statement`。
上限要限**文件数**而不是墙钟——同一份输入每次都该命中同一批，否则忙机上不可复现。

> 见 `docs/经验总结/20261208-0800-官方市场PR三轮review与合并-经验总结.md`

## L7 market registry 的 `digest` 不是包的 sha256

官方索引里 `digest` 与托管文件的 sha256 不相等，官方插件同样如此
（`openidea.mybatis`：`digest=01ecf63c…`，实算 `c6f27dd9…`）。
核对「市场里的包是不是我们验过的那份」要**下载托管文件实算 sha256 再比我们的资产**；
我们自己的 `market/index.json` 里 `digest` 就是包 sha256，两套语义别混。

## L8 CDP 点宿主 webview 元素传 CSS 像素坐标，别换算屏幕坐标

`Input.dispatchMouseEvent` 的 `x/y` 是视口 CSS 像素，跟窗口客户区偏移、操作系统屏幕坐标都无关。
同一枚页签：按屏幕坐标算出的 `(378,129)` 怎么点都不中，直接传 `getBoundingClientRect()` 中心 `(359,62)` 一次就成。
点不中时先用 `document.elementFromPoint(x,y)` 自检命中；命中的不是目标元素就是坐标系错了，别怀疑实现。
另：工具窗 `hidden:true`（`display:none`）时所有点击都落空，先点右侧 stripe 按钮显示再点内容。

> 见 `docs/经验总结/20261210-0340-真机验收CDP坐标系与宿主交互边界-经验总结.md`

## L9 守卫用例守「活代码」，`contains` 会命中注释让反向验证假绿

断言「前端调用了 X」用 `page.contains("post({ op: 'history-preview', … })")`，会把注释里的同一行也算命中；
把调用改回守卫内，测试仍然绿——假绿等于没守。要么用 `live_line`（要求命中行非注释、针前无 `//`），
要么做结构断言（按函数切段后断言守卫分支不是活代码）。反向验证务必真的见红一次，改坏了还绿先怀疑断言本身。

> 见 `docs/经验总结/20261210-0340-真机验收CDP坐标系与宿主交互边界-经验总结.md`

## L10 测试夹具必须进 git 或在 CI 里显式准备，否则本地绿 CI 必红

`cargo test` 本地绿不代表 CI 绿：`demo_root()` 读仓外 demo 仓、`n17` 读被 demo 仓 `*.log` 忽略的文件，
本地都有所以绿，runner 上都没有所以红。判据：任何读仓外文件的测试，要么把夹具钉进本仓
（`tests/fixtures/` + `CARGO_MANIFEST_DIR`），要么在 CI 里 clone/准备并钉 revision；两者都没有就会红。

> 见 `docs/经验总结/20261210-0340-真机验收CDP坐标系与宿主交互边界-经验总结.md`

## L11 `io.open(..., "w")` 在 Windows 把 LF 写成 CRLF，`include_str!` 的 manifest 断言会假红

Python 脚本改版本号/文案时用 `io.open(path, "w", encoding="utf-8").write(...)`，Windows 上默认
`newline=None` 会把每个 `
` 转成 `
`；`.gitattributes` 的 `eol=lf` 只管 git 收付，
**工作区文件仍是 CRLF**。`include_str!("../../plugin.toml")` 原样读字节，测试里的
`contains("menu = …
command = …")` 因此全部失配，表现为「plugin.toml 里明明有这一条，测试说没有」，
`git diff` 还可能是空的（git 那边已按 LF 规范化），只有 `git status` 报 M。
用 Python 复核还会被二次骗到——`open(..., encoding="utf-8")` 默认 universal newlines 把 `
` 读成 `
`，
只有 `open(f, "rb")` 才看得见真字节。
判据：改完文本文件跑 `python -c "print(b'
' in open('plugin.toml','rb').read())"`；写文件一律
`newline="
"`（或 `"wb"` 写字节）。`cargo fmt` 不修这个，`release-smoke.sh --fast` 又跳过全量测试，
所以只在某条 manifest 断言上暴露。

> 见 `docs/验收文档/20261209-0115-2026.12.9-全功能验收记录.md` 的 exists 修复段

## L12 `badge.yml` 在 gate 结论变化时由 bot 自动推 master，push 前不 fetch 必被 non-fast-forward 挡

gate 失败/恢复后，`badge.yml`（github-actions[bot]）会自动提交一次
`chore(badge): 刷新 gate 徽章`（只改 `assets/badge/gate.svg`），直接落在 master 上。
本地若在此之后提交并 push，GitHub 会拒收，只打印
`! [rejected] master -> master (fetch first)` / `hint: See the 'Note about fast-forwards'`——
**这行不是「成功提示」，是拒绝**。本次 `git push github master 2>&1 | tail -1` 恰好只留下这行、
把成功行截掉，导致误判为「已推送」：实际 Gitee 同步了、GitHub 停在 bot 提交上。
判据：push 后必须核对 `git ls-remote <remote> master` 的短 hash 与本地 `git rev-parse HEAD` 相等，
不能只看 push 输出末尾。
修法：`git fetch github master && git rebase github/master`（不是 merge），
再把旧提交重放后的新 hash 双推；Gitee 侧因 hash 变化需 `--force-with-lease`（只替换自己那条）。

> 2026-12-10 `b4098e3`（rebase 前是 `d5c4174`，GitHub 停在 bot 的 `ebfe8b8`）

## L13 宿主 `grants.json` 的 binary hash 是 **blake3**，不是 sha256；且改它必须在 IDE 完全退出后

`java.agent` 的授权在 `%APPDATA%\ai.l0ng.openidea\plugins\grants.json` 里是
`binaries["java.agent"] = { path, hash }`，`hash` 是宿主用 **blake3** 算的
（`crates/ide-extension/src/ledger.rs:506-510`）。用 `sha256sum` 填进去不会报错，但
`ProgramPin::verify()` 会判定「jar 变了」，agent 被丢弃。

判据（一行证伪，不用猜算法）：拿同文件里宿主自己写的 `binaries["process:java"].hash`
与 `blake3(<那个 java.exe>)` 比——逐字节相同就是 blake3。
本次 `70973573395c548a…` 对上了 `D:/HuanJing/Java/jdk1.8.0_181/bin/java.exe` 的 blake3，
而它的 sha256 是 `2ad33a65ade9…`。

症状链（全部静默，最难查的一段）：
- 应用命令行没有 `-javaagent`（`Get-CimInstance Win32_Process` 看 CommandLine）
- 宿主日志**一条 agent 记录都没有**（`add_java_agents` 全程无 `tracing`）
- 「The Java agent of plugin … was not added: … changed since it was approved」只写进
  **Run 控制台**，且 `approved_for` 在 `approved_hash` 为 `None` 时是 `continue`（连 note 都没有）
- 面板只会说「端口 17890–17899 内没有服务在监听」，看起来像应用没带 agent

第二个坑：**IDE 开着的时候改 `grants.json` 会被覆盖**。宿主内存里的 ledger 在退出时写回磁盘，
我改完（`7947ccb7…`）重启 IDE 后又变回旧值（`76d57c16…`）。正确顺序是
**先 `taskkill` 并确认 `tasklist` 里 0 个 openidea → 再改文件 → 再启动**；
或者走 UI「设置 › 插件 › 权限」把 `java.agent` 关掉再打开，让宿主自己重算。

修好后的真机读数（2026-12-11）：应用命令行带
`-javaagent:…\agent\mps-sql-agent.jar=port=17890,stackFrames=24` +
`-Dmpsv.capture.transport=ws`；17890 被别的程序占用时 agent 顺延，面板显示
`agent 通道 · 已收事件 4 · 已顺延到端口 17891（17890 被占用） · pid 86940`。

> 2026-12-11 上午，`2026.12.10-beta.2` 装包验收后的 link 开发版环境

## L14 `if let X = mutex().field { … mutex() … }` 会自死锁，且是挂死不是报错

Rust 2021 下，`if let` 的 **scrutinee 临时值活到整个 `if let` 块结束**。所以

```rust
if let Marker::Unread = auto_start_slot().marker {   // guard 在这里拿到…
    let read = read_stop_marker();
    auto_start_slot().marker = read;                 // …到这里还没放，同一把锁再取 ⇒ 死锁
}
```

`auto_start_slot()` 返回 `MutexGuard`，非重入；第二次 `auto_start_slot()` 永远等不到。
症状是**测试挂死**（`cargo test` 超时被杀，`--nocapture` 也只打出 `running 1 test`），
不是 panic，所以按「卡死」去查会比按「断言失败」查慢很多。

判据：**单跑这一条也挂**（不是并发污染）⇒ 直接找同一函数里第二次取锁的地方。
修法：先把值 clone 出作用域再操作。

```rust
let current = auto_start_slot().marker.clone();   // guard 在这一行结束
if let Marker::Unread = current { … }
```

同类写法都要查：`if let` / `while let` / `match` 的 scrutinee 里带 `Mutex::lock`、
`RefCell::borrow_mut`、`RwLock::read`。

## L15 测试辅助里 `install()` 与 `reset()` 的顺序：reset 也会调宿主

面板 store 按窗口项目键化后（`WaitKey::here()` → `host::invoking_project()`），
`reset_for_tests()` 内部会走一次**宿主调用**。于是这种顺序在 mock 环境里必炸：

```rust
let guard = test_state_lock();
log_panel::reset_for_tests();          // ← store() → WaitKey::here() → 没装 host ⇒ panic
let host = MockHost::install();        //    "no mock host: call MockHost::install() first"
```

一个模块 13 条用例会**同时全红**，报错点在 SDK 的 `mock.rs`，看起来完全不像是顺序问题。
判据：**单跑任意一条也红**（排除并发污染）且 panic 在 `mock.rs` 的 `with()` ⇒ 查 install/reset 先后。
修法固定为 **先 `MockHost::install()`，再 `reset_for_tests()`**（`log_panel::test_host` 一直是这个顺序）。

推论：凡是「测试辅助里 reset/clear 面板状态」的，都不能排在 install 之前。

## L16 CDP 验收探针的三个自伤动作（读错字段 / 伪造 ready / reload 丢 hook）

多窗口隔离验收时，三次假信号全是探针自己的问题，不是产品缺陷：

1. **读错字段路径**：`state` 帧里 `projectRoot` / `rows` 是**顶层字段**，
   `status` 是并列的另一个对象。写成 `o.status.rows` 得到 `undefined`，
   `(o.status.rows || []).length` 就恒为 0 —— 看着像「面板有行但 state 恒 0」。
   先打 `Object.keys(o)` 再取值，别凭印象拼路径。
2. **手工伪造 `{op:'ready'}`**：真机上这会触发 `rearm_after_view_rebuild` 重置 store，
   于是你刚看到有行、发完 ready 再看就 0 行，自己把读数打乱了。
   要首帧就读「页面加载时序」，别在中途补发 ready。
3. **`Page.reload` 换掉 JS 上下文**：`Runtime.evaluate` 装的 `openidea.onMessage` hook
   随旧 document 一起没了，重载后 `window.__st` 必然 `undefined`。
   跨重载观测要用 `Page.addScriptToEvaluateOnNewDocument`（脚本在文档创建前注入）。

附带判据：**隔离是否成立看 DOM/行数与 `projectRoot` 归属**，不要用「谁收到了帧」来判——
`views.post-message` 是广播，未匹配的帧在页面侧被丢弃，收不到也可能是投递路径不同。
本次真机读数：`visualizer-demo` 面板 root 是自己的、0 行；`mybatis-plus-demo` root 是自己的、
1 行 / `已扫描 18 行`；只在后者触发运行，前者全程不动。

## L17 linked dev 真机验收：产物新鲜度与 1.26 宿主边界

`cargo build --release --target wasm32-wasip2` 只写 `target/wasm32-wasip2/release/`，**不更新 `dist/plugin.wasm`**；IDE 的 linked dev 读清单里的 `wasm = "dist/plugin.wasm"`，于是「新清单 + 旧 wasm」会让新命令可见却不执行，伪装成产品缺陷。
判据：`dist/plugin.wasm` 的 mtime 必须晚于最近一次 `src/` 改动（CI 走 `openidea-plugin build` 自动拷贝，不受影响）。

1.26 宿主每插件只有一个 settings 节点（声明 key 恒 `"settings"`、`open_settings` 只读首条声明），旧位置留不了迁移页，改用一次性通知 +「打开设置」按钮；`SettingsDecl` 无 `order`，`tools` 节点钉 `order: 610` 后按标题 `localeCompare` 排。截图声明是顶层 `[[screenshots]]`，linked dev 不渲染市场截图包。

CDP 验收还要注意：非前台窗口的 `Input.dispatchMouseEvent` 会静默失效（用宿主日志确认命令真执行）；通知进「通知」中心而非主 DOM（`onboarding.*.shown` 存储标记是更硬的判据）；设置勾选要点「应用」才落 `settings.toml`；多车道并行编译用 `CARGO_INCREMENTAL=0`，避免 `target/debug/incremental` 撑满磁盘。

详见 `docs/经验总结/20261225-1040-API126基线抬升与真机CDP验收-经验总结.md`。
