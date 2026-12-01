---
name: ide-demo-gif
description: "OpenIDEA 插件功能演示动图录制：脚本重放 + 帧稳定采样 + 无损中间产物转制，交付 GIF+MP4+WebP 三件套（MP4 为主用，体积约 GIF 的 1/3）。当用户要求录制、补拍或重录插件功能演示动图，把 IDE 内操作过程做成循环动画，给 README/文档站/发行说明配功能演示图时使用。Windows + pyautogui 桌面自动化；**同一时刻只允许一个 GUI 操作者**——主控或用户明确指派的子代理都可以做，但禁止两路并发操作桌面（合成输入会互相打死）。不适用于网页或移动端录屏。"
when_to_use: "用户说「录一张演示 GIF」「补拍/重录 demo 动图」「给功能页配演示图」且对象是 OpenIDEA 内的操作画面时。网页录屏用 browser-use，不要用本 skill。"
---

# OpenIDEA 演示 GIF 录制

本 skill 2026-11-29 从原版 IntelliJ 仓复制、2026-11-30 首次实录后**把全部「待标定」换成了实测值**。
`scripts/` 里九个通用脚本仍与原版同源（只依赖屏幕捕获、Win32 窗口枚举与 ffmpeg，与宿主无关）；
真正换掉的是宿主：原版跑 `./gradlew runIde` 沙盒 + robot-server 组件树，这里跑本机装的 OpenIDEA
（`openidea-plugin link` 开发链接态），没有沙盒、没有 robot-server、没有许可补丁、**没有组件树**。

核心思想不变：动作序列由 Python 脚本一次性重放（贝塞尔轨迹 + 紧凑间隔），成片时间轴由「画面是否稳定」锚定
（`wait_stable` 吸收 IDE 加载抖动），中间产物是无损 mp4，可反复调参重转制。

**工作目录＝本仓根**（`F:/code/Java/Gitee/SongRenShuo/openidea-mybatis-plus-sql-visualizer`），本文所有相对路径都相对它。

| 位置 | 内容 | 权威性 |
|---|---|---|
| `.agents/skills/ide-demo-gif/scripts/` | 通用基建：`gifkit` `shot` `assemble` `deliver` `scene_template` `locate` `verify` `black_underlay` `clipread` | **权威源**（改这里，再同步到 `record/`） |
| `record/rec.py` | **本项目新增**：构图常量 + `find_ide/focus/cap/find_icons/find_checkboxes/open_file/goto_line/band_diff` | 项目侧复用件，改构图时先改它 |
| `record/` | 场景脚本 `scene_*.py`、`BASELINE.md`、`demo-log.txt`、`anchor.py`、`lib/` | 项目侧工作位置 |
| `record/perf/` `record/shots/` `record/deliver/` `record/templates/` `record/tmp/` | 中间产物、过程截图、交付三件套、图像模板、一次性探针 | 本地产物，不进仓（`.gitignore` 已排） |

`record/` 下同名基建是 skill `scripts/` 的工作副本——改通用件改 skill 那份，再 `cp` 回 `record/`，别两边各改。

## 前置条件

- Windows；Python 3.10+ 装 `mss PIL pyautogui numpy`；PATH 里有 `ffmpeg`/`ffprobe`；图像锚点另需 `opencv-python`
- OpenIDEA 可启动：本机 `D:\RuanJian\OpenIDEA\openidea.exe`（单文件安装，进程名 `openidea.exe`）
- 插件以 `openidea-plugin link` 开发链接态加载（同 id 再装 `.oiplugin` 会被 `AlreadyExists` 拒绝）；
  **改完 Rust 代码必须 `openidea-plugin build` 并重启 IDE**——wasm 懒加载，已在跑的进程不重读 `dist/plugin.wasm`
- demo 工程：`F:/code/Java/Gitee/SongRenShuo/mybatis-plus-sql-visualizer-demo`（多模块；录制素材都在 `mybatis-plus-demo` 模块）
- 主智能体执行：录制期独占键鼠，不委派子代理

## 与 IntelliJ 版的差异（照这张表改脚本，别照原版坑表照搬）

| 项 | 原版（IntelliJ） | 本仓（OpenIDEA，2026-11-30 实测） |
|---|---|---|
| 启动 | `./gradlew runIde -PgifRecord=true …` 起沙盒 | 直接开本机 IDE；无沙盒、无 gradle、无许可补丁 |
| 插件生效 | runIde 每次重建并安装 | `openidea-plugin build` 后**重启 IDE**；判据是 `dist/plugin.wasm` 的 mtime **晚于进程启动时间** |
| 组件定位 | robot-server（8580）查 Swing 组件树 | 没有 Swing 树；用 WebView2 CDP（`--remote-debugging-port=9222`）查 DOM，见 `record/cdp.py`；像素锚点仅作兜底 |
| 语义操作 | IDE 内置 MCP（64342）开文件、跑 SQL | 只有插件自己的 12 个只读 `sqlv_*` 工具（宿主 MCP，`127.0.0.1:26371`，Bearer + `?project=`），**不能开文件、不能点按钮** |
| 无障碍树 | UIA 只见 `SunAwtFrame`（已否决） | 同源（自绘 UI），UIA 一样不可用；**别再试 pywinauto/FlaUI/computer-use** |
| 沙盒身份 | 只认日志落点判「在不在沙盒」 | 不存在这个问题：只有一个实例，`Get-Process openidea` 即可 |
| 窗口标题 | 2022.2 新 UI 不带文件名 | **带文件名**：`mybatis-plus-sql-visualizer-demo – <文件名>`，可直接当跳转门禁用 |
| 预览对话框 | Swing `SqlPreviewDialog`（独立窗口） | **宿主在主窗内画的 overlay**：`locate.windows()` 看不到它，截图能截到，`×` 用合成点击点不动（见坑表） |
| 关闭 IDE | 关沙盒进程 | `PostMessage WM_CLOSE` 只关**当前窗口**；多窗口时逐个关，最后仍不退才 `Stop-Process`（会丢窗口布局） |

原版坑表里与沙盒/许可/gradle/ACP/Sticky Lines 相关的条目（约 30 条）在本仓**不适用**；
留下的是通用的一批：前台抢占、合成点击被吞、IME、裸屏不含光标、静段裁剪、裁窗框、体积预算。

## 构图基线（2026-11-30 实测，全部物理像素）

屏幕 1920×1080、任务栏 48px、IDE 最大化。**构图一改整表作废**（改工具窗宽度、IDE 缩放、字体、窗口布局都算）。
数值同步写在 `record/BASELINE.md`，脚本里从 `record/rec.py` 取常量。

| 项 | 值 |
|---|---|
| 主窗 | `(-8,-8,1928,1040)`，标题前缀 `mybatis-plus-sql-visualizer-demo` |
| **REGION** | **`(0,0,1920,1032)`** —— 外框四边内缩 8px；四边 4px 带均值 40~45，无浅色带 |
| 主题 / locale | `dark` / `zh`（`%APPDATA%/ai.l0ng.openidea/settings.toml` 的 `[appearance]`） |
| 编辑器行距 | **22px**（Java 与 XML 一致）。标定法：数行号列字形的行间距（33 行全 22.0） |
| 工具窗 | 左边界 **x=1208**，右到 ~1876（1891 起是右侧 stripe）；标题行 y≈63 |
| 页签行 | **y=100**（文字带 88~112，活动页签蓝线 y=110）；五个页签 x = 1262 / 1342 / 1435 / 1513 / 1585 |
| 页内工具栏 | 页签下方 **y≈129**；第 2/3 页签左对齐（1246 转换 / 1277 / 1309 清空），第 5 页签右对齐（1728 解析预览 / 1761 / 1795 / 1829 清空 / 1863 粘贴） |
| gutter 行号列 | x 365~390 |
| **插件图标列** | **x≈404**（398~414）；行号与图标之间没有第二列图标，本构建一行只画一个 |
| 预览对话框 | 声明 900×600；实测 x 530~1409、y 184~854；底部按钮行 **y≈801**：执行 SQL 1115 / 复制 SQL 1194 / 复制 SQL 并关闭 1292 / 取消 1376 |
| 对话框动态条件 | 复选框列 **x=530**，首行 y 随条件条数变，行距 **19px** |
| 对话框参数输入 | **x=727**；第 1 个参数行 = 最后一个复选框行 + **67** |
| 「性能建议」行 | **y≈510**（不是工具栏那一行），x 1600~1900 |
| Go to File | `Ctrl+Shift+N`，结果首行中心 **y≈282**，行 x 600~1600 |

## 成品规格

| 项 | 值 |
|---|---|
| 构图 | 窗口外框 + 内缩 8px 的录制区：1920×1032 → 导出 1280×688 |
| 主题 / 缩放 / 字号 | 暗色 / 默认缩放 / 默认字号（行距 22px 即基线） |
| 导出 | 15fps，宽 1280 |
| 交付 | **三件套同名**：`<功能名>.gif`（源/兜底）+ `.mp4`（主用）+ `.webp`（poster） |
| 体积 | 按 **MP4** 验收：单个 ≤600KB，首屏 3~4 张合计 ≤2MB（2026-11-30 七条合计 889KB） |
| 循环 | 首尾帧一致，接缝 diff ≤1（实测 0.00~0.02；结构性跳变场景允许 >1 并登记） |

投放宽度决定导出宽度：导出宽 ≥ 显示宽 × 1.8 才锐利。

## 交付三件套（录完必做）

`assemble.py` 吐出的 GIF + PNG poster 只是**源**。进 README / 文档站前再过一道后处理：

| 产物 | 编码 | 用法 |
|---|---|---|
| `<功能名>.gif` | assemble.py 原生 | README 首选（GitHub 与 Gitee 都能直接渲染 `![]()`） |
| `<功能名>.mp4` | H.264 `crf 24 -preset slow` | 文档站/网页主用（体积约 GIF 的 1/3） |
| `<功能名>.webp` | libwebp `q 82` | poster（视频未就绪/失败时显示） |

```bash
python .agents/skills/ide-demo-gif/scripts/deliver.py record/perf/tN.gif --out record/deliver
```

`deliver.py` 内部做三件事：逐张量并裁掉 5~7px 窗框（**不要套固定百分比**，浅灰框 `cropdetect` 认不出）、
转 mp4、抽首帧转 webp，并跑 PSNR 零损失校验（PNG/poster 应为 `inf`；GIF 多数 `inf`，少数 78~89 dB 属单通道 ±1）。

交接出去的是 `record/deliver/` 下这三份，不是 `record/perf/` 里未裁框的原片。
投放时把三件套**改功能名**拷进 `assets/demo/`（与仓里 `assets/wechat-qr.png` 同一棵树，README 用相对路径）。

## 工作流

### 1. 标定（换构图才重做）

1. `rec.find_ide()` 认主窗；`locate.window_rect` 取外框，四边内缩 8 得 REGION（宽高须偶数，`Recorder.start` 有断言）。
2. `shot(REGION)` 抓一张，四边 4px 带均值 >120 说明还有白边。
3. 行距：抓一张编辑器，取行号列（x 366~392）的字形行中心，求相邻间距的中位数——33 行全 22.0 才算量准。
   **别用「点两处正文读状态栏行号」求 pitch**：点击会落在两行之间、文档末尾还会钳制到末行，
   本轮据此得出过 23.5 / 25 两个假值；点击法只用来定锚点，不用来定间距。
4. 页签/工具栏：`find_icons` 与像素聚类量，别目测；页签行的位置用活动页签蓝线（y=110）复核。
5. 图标列：`rec.find_icons` 的 x 窗口固定 392~420；放宽到 340 会把彩色代码文字当图标。
6. 插件版本：`dist/plugin.wasm` 的 mtime 必须**晚于 IDE 进程启动时间**（`Get-Process -Id <pid>).StartTime`），
   否则录的是旧 wasm——`cargo` 绿、`openidea-plugin build` 跑过都不算数。

### 2. 编写 scene 脚本

复制 `record/scene_t*_*.py` 里最接近的一条改。硬规则（都是本轮实测踩出来的）：

- **自包含就位**：开文件、跳行、清空上次输入都在 `Recorder.start()` 之前；take 中途只留演示动作
- **先戳一遍**：每个分镜动作先手动验证真实存在，别照文档摆拍（本轮「预览面板底部有检查按钮」就是文档写错、代码里没有）
- **take 内必须有真实 UI 变化**：裸屏捕获不含光标，纯 `moveTo` 的凝视段零像素变化，会被 `assemble` 当静止裁掉
- **每步加 guard**：动作前后各抓一帧，`band_diff(probe)` 必须 >1.5，探针框选**变化发生的那块面板**
  （本轮把探针框在工具栏上，advice 行实际在 y≈510，guard 读出 0.00 才发现框错了）
- 打字场景优先 `paste` 剪贴板粘贴（完全不碰 IME）；`typewrite` 在中文态会走组合输入
- `Enter` 用 `keyDown/keyUp('return')`，`pyautogui.press('enter')` 会被 JBR 吞
- 点完页签/按钮把鼠标移到空白处：停在原处会弹 tooltip 入镜
- 循环无缝：结尾清空输入/关掉对话框/把改动改回去，回到开头画面
- 收尾鼠标停「无浮层空白区」，别停在代码上（粘文档浮层），也别停在结果网格上

### 3. 录制与转制

```bash
python record/scene_tN_xxx.py                                          # 无损 mp4 + curlog
python .agents/skills/ide-demo-gif/scripts/assemble.py record/perf/tN.mp4 record/perf/tN.gif --width 1280 --poster record/perf/tN.png
python .agents/skills/ide-demo-gif/scripts/deliver.py record/perf/tN.gif --out record/deliver
```

转制后核对 `decoded 帧数 == assemble 打印的 kept 帧数`（不是 Recorder 的 frames——assemble 会裁静段）。

### 4. 验收

- 三件套齐全且同名；mp4 单件 ≤600KB
- 裁框后四边干净：抽首帧扫四边，连续浅色带厚度应为 0（本轮七条全是 crop 0px）
- 抽帧看动作节点 / 定格 / poster 三处内容正确；循环接缝 ≤1
- **动画是否在播只能以真实可见渲染为准**：canvas 采样对动画 GIF 只画首帧，`<video>` 的 `readyState` 全绿也不等于在播
- 体积超预算的收缩顺序：先 `--fps 13` + `--hold 1.2 --tail 2.0`，再压滚动段 sleep，最后才考虑降静态保留；不降宽、不降帧率下限

## OpenIDEA 侧已知的坑（全部实测）

1. **预览对话框是宿主 overlay**：`locate.windows()` 看不到独立窗口；用 `Esc` 或点「取消」关，
   **点右上角 `×` 的合成点击不会关**（点得中、hover 变色、就是不关）。
2. **设置窗（Settings）会挂成空白 WebView**：主体不渲染、`×` 与 `Esc` 都无效，
   用 `PostMessage(hwnd, WM_CLOSE)` 关；不要等它自己好。
3. **第一次合成点击常被吞**（取焦）：对未聚焦目标要么同点连点两次，要么先 `focus()`（点标题栏取焦）再点。
4. **图标是异步渲染的**：`open_file` 之后立刻截图，`find_icons` 会拿到抖动中的位置（本轮因此点空过一次）；
   开文件后至少等 **1.0~1.2s** 再检测。
5. **紫色会被「红鸟」掩码误判**：预览图标的放大镜是 `#B48EFF`（B>R），nav 掩码必须加 `R>B+10`，
   否则 XML 语句行的预览图标会被当成跳转图标。
6. **本构建一行只画一个图标**：XML 语句行是预览图标、Java 方法行是跳转图标，没有并排的两个；
   记忆里「图标区会加宽并排」在 0.1.55 上没看到，别按并排去点。
7. **Go to File 查询要带路径段**：只写 `UserServiceImpl` 时 demo 工程里有五六个同名类，索引顺序不保证命中目标模块；
   写 `mybatis-plus-demo/UserServiceImpl` 能把目标排到第一。**用 `Enter` 打开首行**（双击在弹窗里不稳定）。
8. **同名实体解析**（本轮修掉的插件缺陷）：多模块工程每个模块各有一个 `User`，原实现取索引首命中，
   预览会渲染出别的模块的表名与字段。修法见 `src/commands/preview_sql.rs` 的 `ClassHint`/`prefer_candidate`。
   **录之前先确认 `dist/plugin.wasm` 是修复后的构建**，否则片子里是错的表名。
9. **项目树会被「折叠全部 + speed search」搞成残影**：树内容错位、只剩碎片文字；
   只能重启 IDE 恢复（重启后窗口布局可能变，需要重标页签行）。
10. **关 IDE 不等于杀进程**：`WM_CLOSE` 只关当前窗口，多窗口时进程还在；最后仍不退再 `Stop-Process`
    （强杀会丢窗口布局，下次开要重新展开工程树、重开工具窗）。
11. **`check-sql` / `rollback-plan` 没有面板入口**：只挂在项目视图右键子菜单，结果写进只读的
    「输出: MyBatis SQL Visualizer」编辑器页签，且**成功时不自动弹出**（只有失败才 reveal）。
    想录命令输出，得先手动把那个页签点出来。
12. **预览页签的「性能建议」只是一行文本**，点不开；明细要走 `perf-advice` 命令。
13. **`preview.presentation` 默认 `dialog`**（宿主在主窗内画的弹窗，不是页签）；弹窗里「执行 SQL」恒禁用。
    想让片子走页签形态，改设置到 `tab` 再重启 IDE。
14. **录制期别动工具窗宽度**：宽度一改，页签 x、页内工具栏 x、对话框居中位置全部作废。

## 素材清单实况（2026-11-30 首次录制）

| 文件（`assets/demo/`） | 内容 | 时长 | mp4 |
|---|---|---|---|
| `panel-overview` | 五个页签依次切换（README 首图） | 8.1s | 137K |
| `preview-wrapper` | Wrapper 链根图标 → 弹窗出 SQL → 取消条件 → 填参数 | 8.5s | 195K |
| `preview-xml` | XML 语句图标 → 取消/勾选 `if`，WHERE 增减 | 6.9s | 142K |
| `nav-mapper` | 接口方法 gutter 图标 → XML 语句 → `Ctrl+B` 回方法 | 4.9s | 132K |
| `log-to-sql` | 粘 8 条日志 → 转换 → 带真实参数的多语句分组 | 8.4s | 97K |
| `check-sql` | 无 WHERE 的 UPDATE 标「严重 1」→ 补条件后消失（A→B→A） | 5.4s | 94K |
| `sql-to-java` | 单表 SELECT + 实体名 → 生成 Lambda 链 | 9.8s | 89K |

**未录：`log-capture`**。原因两条：① 计划里期待的「诊断行显示已挂载 pid」在本构建不存在
（插件从不解析 hello 帧的 pid，状态行只有「增强：已收事件 N」）；② 需要在 IDE 内起 Spring Boot 应用
（MySQL `localhost:3306/mp_demo` 可用）+ 跑一次 HTTP 才能产生 SQL，GUI 序列长、启动抖动大。
下次要补：运行配置下拉（右上角 1330,18）→ 选 `MybatisPlusDemoApplication` → ▶ → 等 `Started` →
面板「SQL 日志」页签第一个图标（捕捉）→ `curl` 一次接口 → 等条目进列表。

## 环境还原

```
□ 被录应用停掉（面板 ■ 或按端口杀进程，勿按进程名）
□ 清空面板里录片时粘进去的日志/SQL（第 2/3/5 页签各有自己的清空按钮）
□ 编辑器/工程若被 take 污染，立即还原（先关页签 → git checkout → 重开；IDE 退出时会把脏文档写回盘）
□ IME 按需切回
□ record/tmp/ 里的一次性探针清掉
```

## 权威源与引用

- 本 skill：`.agents/skills/ide-demo-gif/`（`scripts/` 与原版同源，`rec.py` 与本文是本仓新增）
- 原版作业法与坑表（458 行，含 89 条实测坑）：`F:/code/Java/Gitee/SongRenShuo/mybatis-plus-sql-visualizer/.agents/skills/ide-demo-gif/SKILL.md`；沙盒/许可/gradle 相关条目在本仓不适用
- 原版录制指南：主仓 `docs/录制/演示GIF录制指南-说明文档.md`
- 本仓录制计划与变更记录：`docs/开发计划/20261129-1930-演示动图录制与上架素材-开发计划.md`
- 构图基线：`record/BASELINE.md`；复用件：`record/rec.py`
- 上架要求（官方）：`F:/code/Java/Github/other/openidea/docs/zh/plugins/publishing/{marketplace,policy,packaging}.mdx`；登记仓 `l0ng-ai/openidea-plugins` 的 README
