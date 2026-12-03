# Issue 草稿（合并版）：启动高峰 5 分钟起步，期间宿主命令往返慢 90–110 倍（可见症状：首次打开 Settings 16.8 s）

- 目标仓：`l0ng-ai/openidea`
- 状态：**已提交** —— https://github.com/l0ng-ai/openidea/issues/7363 （2026-12-02 11:20，账号 SongRenShuo）
- 本机：`0.1.56`（`tauri.conf.json` 版本号 `0.1.56`），Windows 11；启动时恢复两个工程，合计约 **26.4 万文件**
  （`mybatis-plus-sql-visualizer` 206 695 + `mybatis-plus-sql-visualizer-demo` 57 535）
- 关联：**#3942**（`perf(settings)`：entry code-split + warm WebView reuse + single-IPC bootstrap + batched registrations，2026-11-24 已关闭）
  —— 那条解决的是「第二次及以后」；本条只剩「**第一次，且正好落在启动高峰**」这一段
- 相关：**#6630**（burst 里重复开设置窗）已由 `016240ac1`（#6870）修

---

## 标题（建议）

`perf(settings): 首次打开 Settings 落在启动高峰时可达 16.8 s（安静期约 1.4 s）`

## 一、现象

同一个进程内：

| 场景 | target 出现 | 导航到设置页 | 完全可用 |
| --- | --- | --- | --- |
| 启动高峰（进程启动后前几分钟）第一次点齿轮 | 156 ms | — | **16 828 ms** |
| 安静期第一次点齿轮 | 312 ms | 1 141 ms | **1 406 ms** |
| 窗口已在，再点一次 | **14 ms** | — | 554 ms |

同一变体内方差 **17 倍**（984 ms ↔ 16 828 ms），远大于任何插件侧差异。

## 二、已排除：与本仓插件无关

设置页是本仓插件声明的 8 页 / 137 键。把这 8 页临时裁到 **1 页 / 3 键**（只改 manifest + schema，重启再测）后，高峰读数**没有改善**：

- 高峰：A 组（8 页）3 328 / 3 563 ms，B 组（1 页）13 468 / 14 718 ms —— B 反而更慢；
- 安静：A 984 / 1 938 ms，B 953 / 1 297 ms，差 ≤0.4 s 且区间重叠。

⇒ 设置页数量不是自变量，慢的是「窗口创建 + 前端 boot」排在了启动高峰后面。

## 三、启动高峰有多长、期间多慢

进程启动后每 5 s 采样，连续 5 分钟以上，共三个 run（`t0` = `openidea.exe` 的 `StartTime`）：

| 探针 | 安静期 | 高峰典型 | 高峰最坏 | 放大倍数 |
| --- | --- | --- | --- | --- |
| 日志面板命令往返（`{op:'page'}` → `{op:'state'}`） | 46–50 ms | 0.3–2.0 s | **4 539 / 5 510 ms** | **约 90–110 倍** |
| MCP `sqlv_check_sql` 往返 | 47–62 ms | — | **1 125 ms** | 约 24 倍 |

- 高峰起点约 **t=10 s**，到 **t=300 s 仍未结束**（第三个 mvn `test-compile` 在 t=290 s 才开跑；run3 的索引快照一直写到 **t=581 s**）⇒ **高峰 5 分钟起步**。
- 高峰期间单次往返 >300 ms 的采样占比：**22 % / 24 % / 10 %**（三个 run）。

## 四、高峰里宿主在做什么（日志原文）

- `index snapshot: written in 9.6s / 1.1s / 10.9s`；**工程内容未改动也反复写**：三次冷启分别 **17 次 / 320 s、13 次 / 372 s、30 次 / 900 s**（约 15–20 s 一轮），覆盖 `files=` 4 998 / 57 002 / 158 139 / 160 313 四个工程。
- 三份 `jdtls` 依次启动：`startup_to_initialize_ms` **6 299–39 511**。
- 三份 mvn 串行：t=40 s / 157 s / 290 s。
- 索引 fallback 重建：`elapsed_ms=16 646`。
- **停顿与快照强相关**：所有停顿点里，落在某次 `snapshot written` 之后 10 s 内的比例是 **10/12、10/13、4/6**。

## 五、代码线索（读 `0.1.56` 与 main `35a6bec1c`）

1. **没有预热**：`src-tauri/src/windows.rs:1793` `open_settings_window` → `:1627` `open_auxiliary_window`，按需创建（`config.visible = false` 后 `WebviewWindowBuilder::from_config(...).build()`）。全仓 `prewarm` 只有 `src-tauri/src/commands/plugin.rs:137 host.warm_component_cache()`（插件组件缓存，与窗口无关）。#3942 的 warm reuse 只在**第一次打开之后**才生效。
2. **设置窗启动全量静态导入**：`src/settingsWindowBoot.ts` 在模块顶层 `import` 了 agents / database / github / plugins / templates / todo / tools / vcs / vim 九个功能的设置页，交给 `activateList`（`src/windowBoot.tsx:21`）**同步**逐个 `activate()`；只有 terminal 是动态 `import()`。⇒ 冷开要一次性解析并执行全部功能页代码。
3. **快照写盘在索引 worker 线程**：`crates/ide-index/src/worker.rs:696`，持 `self.data.read()` 写盘，期间 CPU/IO 被占满。
4. **值得核实的一点**：`crates/ide-index/src/filter.rs:19` 的 `ALWAYS_SKIP` 只有 `[".git", ".hg", ".svn", ".jj"]`，`node_modules` / `target` 依赖 `.gitignore`；而同文件 `:259` 的注释写着「Git-ignore rules classify files as filename-only, not excluded」。本机两个工程里 `node_modules` + Rust `target` 占绝大多数文件，日志 `files=` 却报到 **16 万** —— 想确认这类被忽略目录是否仍被完整扫描/计数；若是，这本身就是启动高峰的主要来源。

## 六、建议（任选其一即可显著改善）

1. **预热**：项目索引空闲后（例如 `snapshot` 结束后 5 s）创建隐藏的 Settings 窗口保持暖态，用户第一次点齿轮直接复用；或至少在 `open_settings_window` 里把窗口创建丢到后台任务，主线程只回「已受理」。
2. **让路**：快照写盘期间给窗口创建 / 前端 boot 一个明确让路点，或把快照写盘降 IO 优先级、分块 yield，避免 4.5–5.5 s 的命令往返停顿。
3. **诊断**：给 aux 窗口创建加一条分阶段耗时日志（`create` / `navigate` / `first-paint`）。现在用户报「设置慢」只能靠 CDP 自己测，宿主侧一条日志都没有。
4. 可选：`settingsWindowBoot.ts` 的九个 `activateSettingsPages` 改成「先注册页面描述、选中时再 `import()` 页面体」，冷开只解析树。
5. 可选（若第五节第 4 条成立）：把 `node_modules` / `target` / `build` / `.gradle` 等加入 `ALWAYS_SKIP`，或让 gitignore 命中的目录整目录跳过而非仅降级为文件名索引。

## 七、复现材料（含仓库地址）

**关键前提**：复现**不依赖**我们的仓库——任何「三模块 + 大依赖树」的 Java 工程都能触发。给地址只是为了省事。

| 材料 | 地址 / 位置 |
| --- | --- |
| 被验插件（公开） | https://github.com/SongRenShuo/openidea-mybatis-sql-visualizer |
| 演示工程（公开，GitHub） | https://github.com/SongRenShuo/mybatis-plus-sql-visualizer-demo |
| 设置窗冷开脚本 | 插件仓 `record/measure_settings_open.py`（每 50 ms 轮询 target，拆 `target_ms / nav_ms / total_ms`） |
| 启动高峰采样脚本 + 原始读数 | 本机 `.local/peak/`（未入库）；报告中已附三个 run 的逐点表 |
| 完整测量报告 | 插件仓 `docs/调研报告/20261202-1030-OpenIDEA启动高峰测量-调研报告.md` |

**通用复现步骤（不需要我们的仓库）**

1. 准备一个 3 模块的 Spring/MyBatis 工程，跑过一次 `mvn test-compile`，并保留 `node_modules`/`target` 之类的大目录（合计 ≥10 万文件）；
2. 启动 OpenIDEA（`0.1.56`，Windows 11），让它在启动时自动恢复该工程；
3. 进程启动后 **10–300 s 内**点一次齿轮（`Settings…`）——首次打开耗时 3–17 s；
4. 同期在日志面板点任意一次操作，或调一次 MCP 工具，量往返：安静期 ~50 ms，高峰 0.3–5.5 s。

## 八、推荐结论（我方判断，供维护者取舍）

1. **只提一单，不要拆两条**：本单的「设置窗 16.8 s」「命令往返 5.5 s」都是同一根因（启动高峰）的可见症状；把 `ALWAYS_SKIP` 那条作为**待核实线索**写在同一单里，让维护者一次判断。若维护者确认索引行为是设计如此，再单开一条「预热设置窗」的 perf 单。
2. **首选修法排序**：① 让路/降 IO（快照写盘分块 yield 或降优先级）> ② 索引范围（若忽略目录仍被完整扫描，整目录跳过）> ③ 预热隐藏设置窗（改动最小但只是掩盖症状，且多一份常驻 WebView 内存）。
3. **不建议**把「预热」写成首选——它会让人以为根因解决了，而高峰期其它操作仍然慢 90–110 倍。

## 九、上游回应（2026-12-02 13:41，l0ng-ai）

原文要点：

1. **已合并 #7401**（`2b73ef73f`，`perf(index): space snapshot refreshes by how long the last one took`）：
   索引快照原来最多每 10 s 重写一次，子树扫描结束还会立即再写（工程里构建写 `target/` 时会持续重写）；
   现在**两次写入间隔 = 上一次写入耗时 × 30**，夹在 **10 s–5 min**；子树扫描在间隔内只排期不立即写，
   整项目扫描仍立即写。快照只用于加速下次启动，缺失时回退为扫描，**正确性不变**。
   维护者估计：16 万文件、单次 10 s 的写入，启动高峰内从十几次降到一次。
2. **`.gitignore` 命中的文件确实会被遍历**（`node_modules`、`target`），但**只按文件名入索引、不解析符号**
   （Go to File 要能找到它们），所以 `files=` 计数包含它们 —— **有意为之，不打算整目录跳过**；
   要完全排除可在 Project Structure 里标为 Excluded。
3. **预热隐藏设置窗：同意只是掩盖症状 + 多一份常驻 WebView 内存，暂不做**。
4. `settingsWindowBoot.ts` 全量导入 / 窗口创建分阶段日志：**先观察快照节流后的读数**，仍明显偏慢再做。
5. 请求：升级到含 #7401 的版本后，用同一脚本复测高峰期读数。

### 我方回复（2026-12-02 13:46，comment-7336291422）

- 确认节流口径与我们的观察吻合（15–20 s 一次、单次 1.1–10.9 s ⇒ 十几次降到一次）；
- 撤回「整目录跳过」主张，改为在复现文档里注明 `files=` 含被忽略文件属设计；
- 排期事实：最新构建 `v0.1.57-nightly.20261202`（02:40:41Z）**早于** #7401 合并（05:41:26Z），
  当前无可用构建；等下一个 nightly/正式版后用同一脚本复测（探针 A/B + 设置窗首次打开 + 快照写入次数）；
- 提出可选方案：若需当天出数，可从 main 本地构建 Windows 包（pnpm + tauri，约 0.5–1 h），等对方答复。

### 维护者回复（2026-12-03 00:06）

- **不用专门本地构建**；等包含 #7401 的构建出来后，用同一套脚本复测再贴读数；
- 状态栏「正在打开设置…」的提示也很实用（认可插件侧的点击即反馈）。

结论：当前无可用构建，等下一个 nightly / 正式版；复测脚本与读数表已备在 `record/RETEST-7363.md`。

### 复测结果（2026-12-03，`v0.1.57-nightly.20261202.2`）

| # | 指标 | v0.1.56 基线 | 复测 | 判读 |
| --- | --- | --- | --- | --- |
| 1 | 索引快照写入次数 | 17 次/320 s、13 次/372 s、30 次/900 s | **2 次/300 s** | 约 8 倍下降 |
| 2 | 面板命令往返 | 安静 46–50 ms；高峰最坏 4 539 / 5 510 ms | 中位 **47 ms**；最坏 **861 ms** | 最坏约 1/6 |
| 3 | MCP `sqlv_check_sql` | 安静 47–62 ms；高峰 1 125 ms | 中位 **78 ms**；首个样本 1 593 ms（t=3 s 握手） | 稳态改善 |
| 4 | 设置窗首次打开 | 高峰 16 828 ms；安静 1 406 ms | **1 156 ms** | 约 14.6 倍 |

结论：`#7401` 生效，启动高峰基本消失；首个 MCP 样本偏高是初始化握手，不是高峰退化。

### 复测待办（构建可用后）

| # | 项目 | 基线（v0.1.56） | 复测口径 |
| --- | --- | --- | --- |
| 1 | 索引快照写入次数 | 17 次/320 s、13 次/372 s、30 次/900 s | 同一工程同一时长计数 |
| 2 | 面板命令往返 | 安静 46–50 ms；高峰最坏 4 539/5 510 ms | 每 5 s 采样，5 min |
| 3 | MCP `sqlv_check_sql` | 安静 47–62 ms；高峰 1 125 ms | 同上 |
| 4 | 设置窗首次打开 | 高峰 16 828 ms；安静 1 406 ms | `record/measure_settings_open.py` |
