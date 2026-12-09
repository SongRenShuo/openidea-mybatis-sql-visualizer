---
name: ide-ui-acceptance
description: OpenIDEA 插件 UI 真机验收（CDP）+ 从 IntelliJ 原版仓移植的通用验收法。当用户说「真机验收」「验一下 gutter 图标」「跑 B 组验收」「图标没出来」「预览点不出来」「点不动/点不中」「CDP 验收」「先跑静态门禁再验」时使用。要点：①先跑零成本静态门禁再动 GUI；②只有「启动首屏文档」有插件视觉层，所以一个夹具一次重启；③渲染 ≠ 接线 ≠ 生效 三层判据，改代码再加第四层反向验证（守活代码，防注释假绿）；④一整棵「同名文件/锚点命中注释/Ctrl+G 模态/预览落在哪」的误判清单；⑤点宿主 UI 的三个前提——视口 CSS 像素坐标、工具窗 hidden 要先点 stripe 显示、宿主快捷键脚本发键到不了只能真人按。
---

# OpenIDEA 插件 UI 真机验收

本仓是 **Rust/wasm 插件 + WebView2 前端**，验收靠 **CDP（`--remote-debugging-port=9222`）**。
配套经验：`docs/经验总结/20261204-2355-gutter图标不渲染与真机验收坑-经验总结.md`。

> ⚠️ 原版 IntelliJ 仓（`mybatis-plus-sql-visualizer`，Kotlin/Swing）的验收 skill **明确否决 CDP**，因为 Swing 没有 DOM。
> 那条否决**不适用于本仓**——本仓是 WebView2，CDP 才是正解。但原版的方法论（静态门禁、三层判据、误判清单）**高度可复用**，见 §1/§2/§6。

## 0 铁律：只有「启动首屏文档」有插件视觉层

宿主前端 `pluginVisuals` 按文档 `Text` 缓存请求 promise，只在 `docChanged / 导航变化 / marker 图标变化` 时重跑；**新开的编辑器拿不到视觉层，且失败不重试**（一次丢弃 = 该文档永久 0 图标，实测连续 56 分钟不恢复）。上游 [#8056](https://github.com/l0ng-ai/openidea/issues/8056)。

所以 SOP 是：**一个夹具文件 → 打开它 → 完整重启 IDE → 它成为首屏 → 验 → 下一个**。
不要在一个会话里连续切文件，否则后面全是 0，白验。

> 上游已修：[#8087](https://github.com/l0ng-ai/openidea/pull/8087)（merge `494d1a9b`）——真因是视觉层 300 ms 防抖被导航索引的 **250 ms 通知无限重置**，且新触发会丢掉在飞请求；改成 `CoalescedRefresh`（最后一次触发后 delay，但不晚于第一次触发后 1.2 s）。**先确认手上的版本是否含它**（`gh pr view 8087` / 发布说明）；含它之后本节这条铁律应作废，验收改为「连开 5 个文件，每开一个数一次图标」。

判「插件侧还是宿主侧」只看一行日志：

```bash
grep -a 'mpsv-timing] kind=gutter' "$LOCALAPPDATA/ai.l0ng.openidea/logs/openidea.$(date +%F).log" | tail
```
- 有 `kind=gutter … actions=N ms=M` 但 DOM 0 枚 ⇒ 插件好、**宿主渲染丢**；
- 一条都没有（`kind=index` 却有）⇒ **宿主没请求**（`whenSynced` 不 resolve / 新编辑器不挂载）。

开关：`settings.toml` 里 `plugins."songrenshuo.mybatis-sql-visualizer"."debug.timing" = true`（只写 WARN，不改行为；验完删掉）。

## 1 动手前先跑零成本静态门禁（编译过、测试绿 ≠ 运行期接通）

原版仓总结的最大一类缺陷是**静默漂移**：两侧各自编译通过、测试全绿，运行时某条链悄悄不通——无异常、无日志、只是没反应。本仓同型的三条（都已有守卫，直接跑，别重造）：

| # | 漂移面 | 本仓落点 | 既有守卫 |
| --- | --- | --- | --- |
| 1 | `web/` 页面发的 `{op:'xxx'}` ↔ Rust 视图 `match op` 臂 | `web/*.js` ↔ `src/views/**` | `node scripts/check-web-contract.mjs`（当前 96 op · 429 id 全绿） |
| 2 | 脚本里 `$('id')` ↔ HTML 里真实 id | `web/*.js` ↔ `web/*.html` | 同一个 `check-web-contract.mjs` |
| 3 | `plugin.toml` 的 `[[contributes.commands]] / [[contributes.providers]]` id ↔ 代码里的命令/能力常量 | `plugin.toml` ↔ `src/**`、`crates` | `openidea-plugin check`；gutter 若没在 `plugin.toml` 声明 `gutter-actions`，宿主**永不调用**该函数 |

外加 `node scripts/check-web-syntax.mjs`（页面语法）。**红则连 IDE 都不用起。**

两条口径纪律（原版血泪）：

- **口径本身写进账面**：同一轮里扫不扫某类文件、剥不剥注释、算不算模板键，结论会从「一致」翻成「已漂移」。记录时要写口径，不只写读数。
- **守卫必须自带反向注入自证**：改一处 → 必须红 → 还原 → 回绿。只跑一次绿不算生效（判据写歪时对坏形态同样绿）。

## 2 三层判据：渲染 ≠ 接线 ≠ 生效

| 层 | 证什么 | 怎么证 |
| --- | --- | --- |
| ① 渲染 | 控件/图标「摆出来了」 | 只能真机看。**绝不能当「能用」**——摆设件就是渲染得出、读写链不存在 |
| ② 接线 | 键 → 访问器 → 生产调用方 | 静态图（本仓 `settings/*.json` 八个页 ↔ `src/settings.rs` 的 key ↔ 面板控件字段）；门禁/守卫覆盖 |
| ③ 生效 | 跑起来真的读到新值 | **只能真机**：改值 → 切到别的页/关对话框 → 回来仍是新值 → 还原。抽查取「跨分区 + 一个下拉 + 一个数字/文本框」 |

### 2.5 改代码时的第四层：反向验证（守卫正在守吗）

修完缺口后「测试绿」只说明用例没红，不说明它守住了东西。必做一次反向验证：把实现改坏（退回缺陷态）→
**用例必须恰好红、且红在预期断言上** → 还原 → 复绿。

红色没出现时，先怀疑断言而不是「实现有冗余」：

- `page.contains("post({ op: '…' })")` 会命中**注释里**的同一行 → 用 `live_line`（命中行非注释、针前无 `//`）
  或结构断言（按函数切段，断言守卫分支不是活代码）。
- 断言了「字符串存在」但改坏后字符串仍在、只是被包进守卫里 → 改成断言**结构**
  （如 `!live_line(page, "if (historyTab.preview) {")`）。
- i18n 新 key：`TABLE`（`src/i18n.rs`，`known_keys()` 的真源）与 `locales/*.json` 是两份，只改一处
  `every_key_literal_that_reaches_a_reader_has_text` 就红。

> 判据（本仓 `LESSONS.md` L9/L10）：反向验证必须真的见过红一次；本地绿 ≠ CI 绿——
> 读仓外夹具的测试要么钉进 `tests/fixtures/`，要么 CI 里显式 clone 并钉 revision。

## 3 起一个可 CDP 的实例 + 基础探针

```bash
taskkill //F //IM openidea.exe; sleep 3
powershell -NoProfile -Command "\$env:WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS='--remote-debugging-port=9222'; Start-Process 'D:\RuanJian\OpenIDEA\openidea.exe' -ArgumentList '<项目目录>'"
```
- 冷启动到首屏图标出现 **40~90 秒**（jdtls + 索引），用轮询等。
- 项目选**单模块目录**；多模块整仓根可能整段不渲染（经验 L-2026.12.4-3）。
- 换首屏：打开目标文件 → 强杀 → 重启（`taskkill //F` 不保存会话，但 IDE 记住 last-active 文档）。

```python
import sys; sys.path.insert(0, "record"); import cdp
c = cdp.Client([t for t in cdp.targets() if t.get("type") == "page"][0]["webSocketDebuggerUrl"])
c.eval("document.querySelectorAll('.cm-plugin-gutter-action').length")
c.eval("document.title")
```
图标清单（tooltip + y）：`[...document.querySelectorAll('.cm-plugin-gutter-action')]` 取 `title` / `getBoundingClientRect()`。
tooltip：`预览 SQL` / `预览该注解的 SQL` / `预览该 Wrapper 转换的 SQL` / `跳转到 Mapper XML 语句` / `跳转到 Mapper 接口 / 对应方法`。

**按锚点定位图标**：找 `.cm-line` 里含锚点的 y，取 `|icon.y - y|` 最小；同行常见两枚（预览在左、跳转在右），按 tooltip 区分。

## 3.5 点宿主 UI 的三个前提（不满足就会「点哪都不中」）

每次点击前按顺序过这三条，能省掉一整轮瞎猜：

1. **元素在可见容器里。** `[data-toolwindow=...]` 有 DOM ≠ 可见：查 `w.hidden` 与
   `getComputedStyle(w).display`。隐藏时先点右侧 stripe 按钮显示：

   ```js
   [...document.querySelectorAll('[class*=_stripeButton_]')]
     .find(x => x.getAttribute('aria-label') === '数据库').click()
   ```

   显示后 `hidden=false, display:flex`，工具窗内的 chevron / 右键才有意义。工具窗开合是会话级状态，
   重启后可能变，**每次重新确认**。

2. **用视口 CSS 像素坐标。** 取 `getBoundingClientRect()` 中心直接传给 `Input.dispatchMouseEvent`；
   不要用 `GetWindowRect` / `ClientToScreen` 换算屏幕坐标——那套结果是给 `pyautogui` 用的，混用必偏。
   点完先 `document.elementFromPoint(x,y)?.outerHTML` 自检命中；不是目标元素就重取 rect。

3. **接受「脚本发键到不了宿主命令层」这个边界。** 快捷键（`Alt+Shift+Q` / `Alt+Shift+J` / 打开设置窗）
   的映射在宿主 Rust 侧；`pyautogui.hotkey`、分步 keyDown、`SendKeys` 三路实测都 0 命中（DPI 96、窗口已前台、
   编辑器已聚焦都排除过）。这类项**交真人按一次**，或用 Keymap 设置页 / `plugin.toml` 静态核对绑定归属，
   不要用脚本反复重试烧时间。

## 4 读预览（两种容器，先确认在哪）

1. **弹窗**：独立 iframe target，url 含 `preview.html?openidea=dialog`。
   ```python
   d = cdp.Client([t for t in cdp.targets() if t.get("type")=="iframe" and "preview.html" in (t.get("url") or "")][0]["webSocketDebuggerUrl"])
   import time; time.sleep(2.5)   # 首次读 innerText 是空，等 2~4s
   print(d.eval("(document.body.innerText||'')").replace("\n"," | "))
   ```
2. **面板页签**：落在 `log-panel.html` 的「SQL 预览」页签（部分注解预览走这条）；先点该 tab 再读 `pre/textarea`。

关键字段：`方言` / `类型`（Mapper XML / 注解 SQL / Wrapper）/ `表` / `参数` / `SQL` / `部分` / `-- 说明` / `-- 未能还原的原因`。
改参数验「值写入 SQL」：取 `input[type=text]` 的 rect，**真实鼠标点 + `Input.insertText`**；数字裸写、字符串加引号。

## 5 打开指定文件（三法，优先级从高到低）

1. **工程树双击标签文字**（不是行左端、不是展开箭头）；展开文件夹要双击展开箭头。
2. **搜索面板** `Ctrl+Shift+N`：取 `input[class*=query]`，用**原生 `value` setter + `input` 事件**一次写全（`Input.insertText` 会累加旧内容），再点结果行。
3. 已是 tab：`[...document.querySelectorAll('[role=tab]')].find(e=>e.innerText.trim()===名字).click()`。

## 6 误判清单（左列来自 IntelliJ 原版实测，右列是本仓对应形态）

| 原版坑（IntelliJ） | 本仓（OpenIDEA）对应 |
| --- | --- |
| `Ctrl+Shift+N` 同名文件开**首个**，仓内多份 `UserMapper.xml` 打开错模块 | 同病。demo 仓 `UserMapper.xml` 有 3+ 份；开完**必须核对窗口标题/面包屑的模块名** |
| `nav.goto_text` 命中 KDoc/注释里的同串，把光标落到错方法 | 锚点别用注释里也会出现的串（KDoc 常逐字引用期望 SQL）；用**方法签名或方法体独有片段**，定位后核对行号/面包屑 |
| `Ctrl+G` 是模态，Enter 未必提交；且**先点编辑器取焦再 Ctrl+G**（反了会把光标挪走，预览读成旧结果） | 同。本仓 `Ctrl+G` 弹「转到行列」，**用完必须回车/点取消**，否则吞掉之后所有点击（今天就栽在这） |
| 预览面板可能**停靠底部**而不是浮窗，按浮窗找会判「没出来」 | 本仓两种容器（弹窗 / 面板页签），见 §4；先确认容器再读数 |
| 读预览别用 `clipboard_get_text`；先确认点的是预览正文，点偏到编辑器就拿到源码原文 | 本仓直接读 iframe DOM，别经剪贴板；读数前确认读的是 `preview.html` 或预览页签 |
| 预览浮窗 `Esc` 关不掉，要点面板右上 × | 本仓 `preview.html` 里点「取消」/「关闭」 |
| 验收用**最大化**，别 F11 无边框全屏（工具栏/状态栏判据会消失；`SW_RESTORE` 会把最大化还原） | 同精神：判据（状态栏 `行:列`、面包屑）不能丢；窗口缩放会让硬编码坐标全偏，坐标一律现取 |
| 数清单类断言的**文案要逐项数**（注释写 9 实为 10） | 同。`assertEquals` 元素对得上就不红、只有 message 错，最容易漏 |
| 改项目级配置（`.idea/*.xml`）必须**正常退出 IDE 再写**，运行中写入会被内存态回写覆盖 | 同。`settings.toml` / `window-groups.json` 这类也会被回写——要改就关 IDE 再改再起 |
| （原版）否决 CDP/UIA：Swing 无 DOM | **不适用**。本仓 WebView2，CDP 是正解 |
| （原版）数标记要**先滚动到对应行**，视口外的元素不存在 | 本仓同理且更狠：编辑器虚拟滚动，`querySelectorAll('.cm-plugin-gutter-action').length` 只数得到**当前屏幕**。判据要用「日志 `kind=gutter … actions=N`」对「滚动取样得到的最大 DOM 数」，两者混用会得出「插件算出 11 个、屏幕 0 个」的假结论 |
| （原版）多模块工程里同名文件可能落在**另一个 module**，它的 PSI/索引不是当前工程 | 本仓：`mybatis-plus-sql-visualizer-demo` 下 `mybatis-plus-join-demo` 模块的文件，插件算得出 `actions=10` 但宿主一个都不画（疑似 20,000 图上限把它排在图外）。先确认文件属于哪个工程根，再判渲染 |
| 视口外的元素不存在，先滚动 | 本仓工程树**虚拟化**：`getBoundingClientRect()` 可能给出视口外坐标（实测 `y=580` 而树容器 ~500 结束），右键落到别的节点。见 §7.6：`scrollIntoView` → 量 → `elementFromPoint` 校验 |
| （原版）Swing 菜单要真实鼠标 | **同精神**：`el.click()` 能弹菜单但**不执行命令**；菜单项必须用 `Input.dispatchMouseEvent` 点，且用「状态是否变化」判命令跑没跑 |
| 树节点单击只选中、双击才展开 | 本仓同理，且**双击是切换**：对已展开的节点再双击会收起，后续按 `data-tree-key` 找下一级全部落空 |
| 命令产物可能不在当前视图 | 本仓 `host.output()` 落在编辑器区页签（`输出：…`），`emit` 不自动弹；点完没有任何变化 ≠ 命令失败，先看 §7.6 的页签比对 |
| 坐标要对**当前视口**算，窗口一动就全偏 | 本仓更明确：`Input.dispatchMouseEvent` 的 `x/y` 是**视口 CSS 像素**，别掺 `GetWindowRect`/`ClientToScreen`。同一枚页签按屏幕坐标 `(378,129)` 点不中、传 `getBoundingClientRect()` 中心 `(359,62)` 一次成。点不中先 `elementFromPoint` 自检（见 §3.5） |
| 工具窗可能是隐藏态 | 本仓 `[data-toolwindow=...]` 能查到 DOM 却 `hidden:true / display:none`，此时所有点击都落空（`elementFromPoint` 命中别层）。先点右侧 `[class*=_stripeButton_]`（按 `aria-label` 选）显示，再展开/右键（见 §3.5） |
| Swing 全局快捷键只能真键盘 | **同病且更绝**：本仓快捷键映射在宿主 Rust 侧，`pyautogui.hotkey`、分步 keyDown、`SendKeys` 三路都到不了命令层（宿主日志 0 命中）。快捷键项交真人按，或静态核对 `plugin.toml` 的 `[[contributes.keybindings]]` + Keymap 设置页 |
| 前一个窗口的读数会串 | 本仓面板 iframe 可能有**多个实例**（主窗/弹窗各一），空实例 `#list .row` 为 0、状态栏显示「增强：未开启」。先按 `rows > 0` 或 `#statusRight` 含「agent 通道」过滤，否则会把空壳判成「功能没生效」 |

其余本仓专属坑：切 tab 用 JS `.click()`（`aria-selected` 恒 false）；多窗口时 `cdp.targets()` 有多个 page，先按 `title` 选对窗口；`Page.captureScreenshot` 只能对 page 用。

## 7 B 组基线（2026.12.3 实测，回归照比）

| 项 | 夹具 | 期望读数 |
| --- | --- | --- |
| B2 XML 动态条件 | `UserMapper.xml` `selectUserListByXml` | 3 勾选框；勾选后 SQL 只含对应条件 |
| B3 注解 SQL | `UserMapper.java` `@Select("… id = #{id}")` | `SELECT * FROM user WHERE id = ?`，参数 1 |
| B4 Wrapper | `UserServiceImpl.listByLambdaQuery:65` | `… WHERE username = ? AND status = ? AND age >= ? ORDER BY id DESC`；填值后 `username = 'admin' AND status = 1 AND age >= 20` |
| B4b update/`@Version` | `WrapperFullCoverageServiceImpl:86` | 只出 `WHERE dept_id = ? AND version = ?` + `[wrapper.update_fragment_only]` |
| B5 MPJ 三表 | `MpjFullCoverageServiceImpl.joinKindsAndOverloads:39` | `INNER JOIN user_address … RIGHT JOIN area …`，别名 t/addressDO/areaDO |
| B6 双向跳转 | `selectUserListByXml` ↔ XML | 两向都落到 `<select id="selectUserListByXml">` / 方法签名行 |

## 7.5 验增强捕获（C1）——先查端口，别改 agent

面板底栏是唯一判据：`增强捕获：agent 通道 · 已收事件 N · pid <pid>` 才算通；显示
`未连接，走日志回落 · 等待目标应用启动（端口 17890）` 就是没接上。

顺序（2026-12-05 实测）：

1. `netstat -ano | grep <port>`：**端口常被别的程序占**（本机是 `motty.exe` 占 17890），
   agent 侧会报 `java.net.BindException: Address already in use: bind`，而面板只会安静地「未连接」。
2. 被占就改 `settings.toml` 里 `plugins."songrenshuo.mybatis-sql-visualizer"."capture.port"`，
   改完**重启 IDE**（运行中写入会被回写覆盖）。
3. 目标应用必须带 agent 起来，两个参数都要：
   `-Dmpsv.capture.transport=ws -javaagent:<plugins>/songrenshuo.mybatis-sql-visualizer/<ver>/agent/mps-sql-agent.jar=port=<port>,stackFrames=24`
4. 从运行中的 JVM 里抠 `-cp` 直接复用最省事：
   `Get-CimInstance Win32_Process -Filter "Name='java.exe'" | ? {$_.CommandLine -match '<main class 关键字>'}`。
5. 通过读数：面板出现 SQL 行（带 `[MySQL]`、真实 ms），底栏 `已收事件 N · pid <pid>`。

## 7.6 工程树右键菜单（API 1.21 起可按文件类型收口）

**判据不是「菜单项在不在」，而是「对这类文件，该出现的出现、不该出现的消失」。**

### 前置

工程树是**虚拟化**的（`transform: translateY`，只渲染约 50 行）。只调 `getBoundingClientRect()` 会拿到视口外坐标——2026-12-07 实测拿到 `y=580`，而树容器 ~500 就结束了，右键落到别的节点，读到的菜单自然「没有 SQL Visualizer」。

### 标准动作

```py
# 1) 展开：双击是「切换」，先读 aria-expanded，false 才双击
r = eval(fn('''(()=>{var e=[...document.querySelectorAll('[data-tree-key]')].find(x=>x.getAttribute('data-tree-key').endsWith('{suffix}'));e.scrollIntoView({{block:'center'}});var b=e.getBoundingClientRect();return JSON.stringify({{x:b.left+40,y:b.top+b.height/2,exp:e.getAttribute('aria-expanded')}})})()'''))
if r['exp'] == 'false': dblclick(r)      # 已展开就不要再点，会收起
time.sleep(1.1)

# 2) 右键前：滚动 + 量 + elementFromPoint 校验命中同一个 data-tree-key
# 3) 右键：Input.dispatchMouseEvent(button='right', buttons=2)
# 4) 子菜单：先 mouseMoved 到 'SQL Visualizer' 项，再读最后一个 [role=menu] 的 [role=menuitem]
```

**必须用 `Input.dispatchMouseEvent`**：纯 JS 的 `click()/contextmenu/dispatchEvent` 能把菜单渲染出来、也能展开子菜单，但点菜单项**不会执行命令**（React 只认真实输入）。同理，命令有没有跑，要看「有没有出现预期的状态变化」（Output 页签弹出 / 通知 / 面板重绘），不能看「菜单关掉了」。

### 期望值（2026.12.7 基线）

| 右键对象 | 子菜单项 |
|---|---|
| `*.java` | 生成 CRUD、打开工作台（2） |
| `*.xml` | 渲染 Mapper XML、检查 SQL、性能建议、打开工作台（4） |
| `*.log` / `.txt` / `.out` | 打开捕获日志、还原 SQL 日志、打开工作台（3） |

菜单项由 `plugin.toml` 的 `[[contributes.menus]]` + `when = "resourceExtname == .java"` 决定；键是**带点**的扩展名，客户端还注入 `resourceFilename` / `resourceIsDir` / `resourceSelectionCount`（宿主 `src/features/plugins/uiPoints.tsx`）。写错（如漏点）包加载时**语法校验会过、运行期恒假**，菜单静默消失——所以 `when` 的语义要靠求值矩阵用例钉住，不能靠字面量比对。

### 命令结果可见性

插件命令的产物常写 `host.output()`，落在**编辑器区的页签**（如 `输出：MyBatis SQL Visualizer`）。`emit` 只写不弹，用户点完毫无反应；要 `emit_showing` 才会切过去。验收时比对点击前后 `[role=tab]` 列表的差异，正文可在 `document.body.innerText` 里搜 `INSERT INTO`。

## 8 收尾

- 读数写进 `docs/验收文档/<日期>-<版本>-真机验收记录.md`，注明「dev/link 构建」还是「发行包」——两者读数不能混。
- 宿主侧问题先按 §0 定性，再提上游 issue（草稿放 `docs/upstream/submissions/`）。
- 恢复现场：关掉带调试端口的实例，正常方式重启 IDE；删 `shots/_*.png` 临时截图；关掉 `debug.timing`。
