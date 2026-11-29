---
name: ide-demo-gif
description: "OpenIDEA 插件功能演示动图录制：脚本重放 + 帧稳定采样 + 无损中间产物转制，交付 GIF+MP4+WebP 三件套（MP4 为主用，体积约 GIF 的 1/3）。当用户要求录制、补拍或重录插件功能演示动图，把 IDE 内操作过程做成循环动画，给 README/文档站/发行说明配功能演示图时使用。Windows + pyautogui 桌面自动化；**同一时刻只允许一个 GUI 操作者**——主控或用户明确指派的子代理都可以做，但禁止两路并发操作桌面（合成输入会互相打死）。不适用于网页或移动端录屏。"
when_to_use: "用户说「录一张演示 GIF」「补拍/重录 demo 动图」「给功能页配演示图」且对象是 OpenIDEA 内的操作画面时。网页录屏用 browser-use，不要用本 skill。"
---

# OpenIDEA 演示 GIF 录制

本 skill 于 2026-11-29 从原版 IntelliJ 仓（`mybatis-plus-sql-visualizer/.agents/skills/ide-demo-gif/`）复制而来。
**`scripts/` 里的九个脚本原样搬运、未改一行**：它们只依赖 Windows 屏幕捕获、Win32 窗口枚举与 ffmpeg，与宿主无关。
真正换掉的是宿主：原版跑 `./gradlew runIde` 沙盒 + robot-server 组件树，这里跑本机装的 OpenIDEA（`openidea-plugin link` 开发链接态），没有沙盒、没有 robot-server、没有许可补丁。

**因此：脚本可复用，坐标与快捷键不可复用。** 下文凡是标「待标定」的，都是还没在 OpenIDEA 上量过的——第一次录制的前半程就是标定，别抄原版的数。

核心思想不变：动作序列由 Python 脚本一次性重放（贝塞尔轨迹 + 紧凑间隔），成片时间轴由「画面是否稳定」锚定（`wait_stable` 吸收 IDE 加载抖动），中间产物是无损 mp4，可反复调参重转制。

**工作目录＝本仓根**（`F:/code/Java/Gitee/SongRenShuo/openidea-mybatis-plus-sql-visualizer`），本文所有相对路径都相对它。

| 位置 | 内容 | 权威性 |
|---|---|---|
| `.agents/skills/ide-demo-gif/scripts/` | 通用基建：`gifkit` `shot` `assemble` `deliver` `scene_template` `locate` `verify` `black_underlay` `clipread` | **权威源**（改这里，再同步到 `record/` 工作副本） |
| `record/` | 场景脚本 `scene_*.py`、`BASELINE.md`、`anchor.py`、`lib/`、`_run_elev.bat` | 项目侧工作位置（场景动作、坐标、构图基线） |
| `record/perf/` `record/shots/` `record/templates/` `record/tmp/` | 转制产物、过程截图、图像模板、一次性探针 | 本地产物，不进仓 |

`record/` 下同名基建是 skill `scripts/` 的工作副本——改通用件改 skill 那份，再 `cp` 回 `record/`，别两边各改。

## 前置条件

- Windows；Python 3.10+ 装 `mss PIL pyautogui numpy`；PATH 里有 `ffmpeg`；图像锚点另需 `opencv-python`
- OpenIDEA 可启动：本机是 `D:\RuanJian\OpenIDEA\openidea.exe`（单文件安装，进程名 `openidea.exe`）
- 插件以 `openidea-plugin link` 开发链接态加载（同 id 再装 `.oiplugin` 会被 `AlreadyExists` 拒绝）；**改完 Rust 代码必须 `openidea-plugin build` 并重启 IDE**——wasm 是懒加载的，已在跑的进程不会重读 `dist/plugin.wasm`
- demo 工程：`F:/code/Java/Gitee/SongRenShuo/mybatis-plus-sql-visualizer-demo`（录制素材都在里面；`jdk16-demo` 的 `acceptance-fixtures/` 不是源集，别当演示入口）
- 主智能体执行：录制期独占键鼠，不委派子代理

## 与 IntelliJ 版的差异（照这张表改脚本，别照原版坑表照搬）

| 项 | 原版（IntelliJ） | 本仓（OpenIDEA） |
|---|---|---|
| 启动 | `./gradlew runIde -PgifRecord=true …` 起沙盒 | 直接开本机 IDE；无沙盒、无 gradle、无许可补丁 |
| 插件生效 | runIde 每次重建并安装 | `openidea-plugin build` 后**重启 IDE** |
| 组件定位 | robot-server（8580）查 Swing 组件树 | **没有**；只有图像锚点 + 几何/像素带 |
| 语义操作 | IDE 内置 MCP（64342）开文件、跑 SQL | 只有插件自己的 12 个只读 `sqlv_*` 工具（宿主 MCP，`127.0.0.1:26371`，Bearer + `?project=`），**不能开文件、不能点按钮** |
| 无障碍树 | UIA 只见 `SunAwtFrame`（已否决） | 同源（自绘 UI），UIA 一样不可用；**别再试 pywinauto/FlaUI/computer-use** |
| 沙盒身份 | 只认日志落点判「在不在沙盒」 | 不存在这个问题：只有一个实例，`Get-Process openidea` 即可 |
| 窗口标题 | 2026.2 新 UI 不带文件名 | **待标定**（首次录制前用 `locate.windows()` 列一遍） |
| 构图坐标 | `(277,25,1370,984)`、录制区内缩 8px | **待标定**，见下节 |

原版坑表里与沙盒/许可/gradle/ACP/Sticky Lines 相关的条目（约 30 条）在本仓**不适用**，不要照着排查；留下的是通用的一批：前台抢占、合成点击被吞、IME、裸屏不含光标、静段裁剪、裁窗框、体积预算。

## 首次标定（写完这一节才动 scene 脚本）

按顺序做，做完把数值写进 `record/BASELINE.md`，别只留在脚本里：

1. **列窗口**：`python -c "from locate import windows; [print(w) for w in windows()]"`，认准 OpenIDEA 主窗（进程 `openidea.exe`）的标题与 hwnd。
2. **定 REGION**：`locate.window_rect(pid=<pid>, pick="largest")` 取外框，再**四边各内缩 8px**（圆角阴影，否则成片一圈白边）；宽高必须偶数（`Recorder.start` 有断言）。用 `shot(REGION)` 抓一张，四边各 4px 带的平均亮度 >120 就是还有白边。
3. **主题与缩放**：暗色基准、IDE 缩放 120%、编辑器字号默认值。这三项决定所有像素阈值（暗色底均值只有 28 左右，别用「空白≈0」的直觉设阈值）。
4. **重标三个 IntelliJ 专用 helper**（它们写死了原版快捷键与行位）：
   - `gifkit.open_file()`：`Ctrl+Shift+N` + 首行坐标 `(930,342)`——OpenIDEA 的 Go to File 快捷键与结果行位都要实测；
   - `gifkit.goto_line()`：写死了跳行输入框的条带；
   - `gifkit.find_gutter_icons()` / `find_blue_checkboxes()`：`strip_x`、`y_range` 是原版构图值。
   没重标之前，改用「`paste` 粘贴路径到编辑器 / 键盘方向键 + Enter」，别硬套。
5. **定面板形态**：工具窗宽度、五个页签的可见顺序、空态文案、捕捉开关的悬停位置。宽度一改整批坐标作废，**先定宽再标点**。
6. **确认插件版本**：`python -c "print(open('dist/plugin.wasm','rb').read(4))"` 不如直接看 mtime——`dist/plugin.wasm` 必须晚于最后一次 `src/` 改动，否则录的是旧行为。

## 成品规格

沿用原版文档站验证过的基线；带「待复核」的两项等第一次成片再定：

| 项 | 值 |
|---|---|
| 构图 | **待标定**：窗口外框 + 内缩 8px 的录制区（原版是外框 1370×984 → 录制区 1354×974） |
| 主题 / 缩放 / 字号 | 暗色基准 / 120% / 默认字号 |
| 导出 | 15fps，宽 1280（多投放位共用的那张 1440） |
| 交付 | **三件套同名**：`<功能名>.gif`（源/兜底）+ `.mp4`（主用）+ `.webp`（poster） |
| 体积 | 按 **MP4** 验收：单个 ≤600KB，首屏 3~4 张合计 ≤2MB |
| 循环 | 首尾帧一致，接缝 diff ≤1 |

投放宽度决定导出宽度：导出宽 ≥ 显示宽 × 1.8 才锐利。

## 交付三件套（录完必做）

`assemble.py` 吐出的 GIF + PNG poster 只是**源**。进 README / 文档站前再过一道后处理：

| 产物 | 编码 | 用法 |
|---|---|---|
| `<功能名>.gif` | assemble.py 原生 | 源文件；视频加载失败时兜底 |
| `<功能名>.mp4` | H.264 `crf 24 -preset slow` | 默认加载的就是它 |
| `<功能名>.webp` | libwebp `q 82` | poster（视频未就绪/失败时显示） |

```bash
python .agents/skills/ide-demo-gif/scripts/deliver.py record/perf/tN.gif --out record/deliver
```

`deliver.py` 内部做三件事：逐张量并裁掉 5~7px 窗框（**不要套固定百分比**，浅灰框 `cropdetect` 认不出）、转 mp4、抽首帧转 webp，并跑 PSNR 零损失校验（PNG/poster 应为 `inf`；GIF 多数 `inf`，少数 78~89 dB 属单通道 ±1）。

交接出去的是 `record/deliver/` 下这三份，不是 `record/perf/` 里未裁框的原片。

## 工作流

### 1. 标定

见上节。取点顺序：**图像锚点 → 键盘 → 几何/像素带 → 硬编码坐标**。最后一种必须配 `verify.Guard.require()` 断言，否则布局一变就是白录。

- 图像锚点：`record/anchor.py capture <名称> L T W H` 存模板，`require_anchor(name, region=...)` 匹配。模板必须在 **120% 缩放**下标定（缩放偏离 1.0 时得分掉到 0.7 左右，表现为「明明在屏幕上却找不到」）；**纯色区做模板会被拒绝**（到处都 1.0）。
- 坐标系有三套，逐级换算：屏幕物理像素（点击用）＝ region 截图相对坐标 + origin ＝ 裁剪局部图坐标 + 裁剪偏移。**从裁剪图量坐标忘加偏移，是本类工作最大的点错来源。**
- 弹窗按钮行按窗口底边推算（`locate.button_row_y`，底边 −39），**目测必错**（实测偏低约 48px）。
- 对话框/浮窗不是进程主窗口：`MainWindowHandle` 看不到，必须 `EnumWindows` 按 PID 过滤。

### 2. 编写 scene 脚本

复制 `scripts/scene_template.py` 到 `record/scene_<编号>_<功能>.py`。硬规则：

- **自包含就位**：开文件、跳行、图标检测全在 `Recorder.start()` 之前；take 中途只留演示动作
- **先戳一遍**：每个分镜动作先手动验证真实存在，别照文档摆拍
- **take 内必须有真实 UI 变化**：裸屏捕获不含光标，纯 `moveTo` 的凝视段零像素变化，会被 `assemble` 当静止整段裁掉（实测成片只剩 3.6s）
- 打字场景优先 `paste` 剪贴板粘贴（完全不碰 IME）；`typewrite` 在中文态会走组合输入，候选框入镜且提交不稳
- `Enter` 用 `keyDown/keyUp('return')`，`pyautogui.press('enter')` 会被 JBR 吞
- 对未聚焦子窗口的第一次合成点击会被「点击聚焦」吞掉——同目标连点两次，或先点一次无害处激活
- 循环无缝：结尾回跳起始行或 undo 还原现场
- 收尾鼠标停「无浮层空白区」，别停在代码上（会粘住文档浮层），也别停在结果网格上

### 3. 录制与转制

```bash
python record/scene_tN.py                                              # 无损 mp4 + curlog
python .agents/skills/ide-demo-gif/scripts/assemble.py record/perf/tN.mp4 record/perf/tN.gif --width 1280 --poster record/perf/tN.png
python .agents/skills/ide-demo-gif/scripts/deliver.py record/perf/tN.gif --out record/deliver
```

转制后核对 `decoded 帧数 == Recorder 打印的 frames`。poster 要指定帧就从 mp4 抽：`ffmpeg -i mp4 -vf "select='eq(n\,N)',scale=1280:-2" poster.png`。

### 4. 验收

- 三件套齐全且同名；mp4 单件 ≤600KB
- 裁框后四边干净：抽首帧扫四边，连续浅色带厚度应为 0
- 抽帧看动作节点 / 定格 / poster 三处内容正确；循环接缝 ≤1（结构性跳变场景允许 >1 并登记）
- **动画是否在播只能以真实可见渲染为准**：canvas 采样对动画 GIF 只画首帧，`<video>` 的 `readyState` 全绿也不等于在播。自动侧只验资产多帧（`ffprobe` 帧数 >60）+ 组件结构就绪 + 断图回落
- 体积超预算的收缩顺序：先 `--fps 13` + `--hold 1.2 --tail 2.0`，再压滚动段 sleep，最后才考虑降静态保留；不降宽、不降帧率下限

## OpenIDEA 侧已知的坑（实测/预判分开标注）

1. **旧插件目录改名 `.moved-*` 仍会被加载**（2026-11-29 实测）：`plugins/` 下改名的目录宿主照旧扫描，同 id 两个包时旧包抢先响应，表现为「新 wasm 也还是旧行为」。要停用必须移出 `plugins/`。
2. **dev-link 态装不了同 id 的 `.oiplugin`**：报 `AlreadyExists`。交付＝`unlink` + `link`，或直接重启 IDE；`pack` 只用于发行。
3. **wasm 过期**：改完 `src/` 没跑 `openidea-plugin build`，或跑了但没重启 IDE，录出来全是旧行为。判据是 `dist/plugin.wasm` 的 mtime，不是 `cargo` 绿不绿。
4. **设置页在「插件」分组**，不是原版的「工具」：面包屑是 `插件 › MyBatis SQL Visualizer › <子页>`。设置页搜索框对插件自定义页无索引，要定位某页就手动展开左树。
5. **工具窗是 WebView**：面板里的一切（列表、按钮、空态）都是网页 DOM，没有任何组件树可查——这决定了 OpenIDEA 上只能走像素/锚点，别指望语义定位。
6. **预判（未实测）**：原版「工具窗工具栏按钮悬停才现形」的行为在本仓是否一致；捕捉开关的绿色三角位置；五个页签在窄窗下是否折叠。第一次录制时逐条确认并回填这里。

## 环境还原

```
□ 被录应用停掉（面板 ■ 或按端口杀进程，勿按进程名）
□ IDE 关窗
□ 编辑器/工程若被 take 污染，立即还原（先关页签 → git checkout → 重开；IDE 退出时会把脏文档写回盘）
□ IME 按需切回
□ record/tmp/ 里的一次性探针清掉
```

## 权威源与引用

- 本 skill：`.agents/skills/ide-demo-gif/`（从原版仓 2026-11-29 复制，`scripts/` 未改动）
- 原版作业法与坑表（458 行，含 89 条实测坑）：`F:/code/Java/Gitee/SongRenShuo/mybatis-plus-sql-visualizer/.agents/skills/ide-demo-gif/SKILL.md`；沙盒/许可/gradle 相关条目在本仓不适用
- 原版录制指南：主仓 `docs/录制/演示GIF录制指南-说明文档.md`
- 本仓录制计划：`docs/开发计划/20261129-1930-演示动图录制与上架素材-开发计划.md`
- 上架要求（官方）：`F:/code/Java/Github/other/openidea/docs/zh/plugins/publishing/{marketplace,policy,packaging}.mdx`；登记仓 `l0ng-ai/openidea-plugins` 的 README
