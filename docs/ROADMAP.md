# Roadmap

> 本文件是新仓的**执行计划**（唯一权威）。证据与调研过程在主仓：
> `docs/调研报告/20261125-1336-OpenIDEA全面支持-调研报告.md` + `docs/调研报告/20261125-openidea-support/`（主仓提交 `816e8c0a0`）。
> 两处冲突时：**能力边界以主仓报告为准，排期与验收以本文件为准。**
> 任务拆分（34 个任务卡、依赖图、建议批次）见 `docs/TASKS.md`。

## 现状

| 阶段 | 状态 | 产物 |
| --- | --- | --- |
| P0 骨架 | 完成 | 本仓首提交 `e2e6e38`：`plugin.toml`（API 1.15）、`render-xml` 命令、`openidea-plugin check` ok、wasm 110.6 KiB |
| P0 引擎导出 | 完成（主仓） | 主仓 `sub-projects/engine-jar`，`b3a8aeb9a`；jar 4.5 MB、零 IntelliJ 引用、15 方言 |
| P1 纯逻辑引擎 | 完成 | Rust 侧 XML/OGNL/include/注解/iBatis、15 方言、参数、格式化、21 条规则、生成/回滚、日志四族；`cases/cases.jsonl` 150 例对拍（144 绿 + 6 条有据白名单） |
| P2 界面面 | 完成 | 日志面板、预览工作台、设置页（46 项、四页）、双语表、标记/文件图标；GUI 走查待 IDE 重载 |
| P3 导航与注解 | 完成（默认关） | `documentIndexers` 图、definition/line-markers、injections、inlay、diagnostics；Ctrl+B 真机未验 |
| P4 捕获链 | 完成（固定端口） | agent ws 旁路（默认 TCP）、`websocket-ready` 消费、事件唤醒、日志文件路径 |
| P5 sidecar 与执行 | 完成 | 引擎钉值 + sha256、stdio 真往返（204 ms）、Wrapper 文本解析、EXPLAIN 包装与结果模型、schema 缓存；**T5-5 已达成**：引擎自带 PostgreSQL（BSD-2）/ mssql-jdbc（MIT），在 PG16、PG17、SQL Server 2022 三库真跑只读 EXPLAIN（JSON/XML 计划），写语句结构化拒绝 |
| P6 MCP | 完成 | 11 个 `sqlv_*` 工具 + 11 份 schema，全部 readOnly，`partial` 不冒充 `exact` |
| P7 发行 | 完成（2026-12-03 `2026.12.3`、2026-12-05 `2026.12.5` 均已双端发布；官方 PR 待提） | 2026.12.5：`release.yml` 47462033262 成功、sha256 三方一致（`62dbaaf6…`）、索引 digest `679e8d38…` 由 CI 包重算；发行包真机验收见 `docs/验收文档/20261205-1010-2026.12.5-发行包-真机验收记录.md`；`docs/registry/` 与 `market/official-pr/` 已回填到 2026.12.5，PR 等拍板 |
| P8 上游提案 | 完成（2026-12-03 已提交并全部 `planned`） | `docs/upstream/T8-1~T8-4` 四份提案 + 索引；issue #7574（T8-4）/ #7575（T8-2，归 API 2.0）/ #7576（T8-3）/ #7577（T8-1，能力名改为 `database.query`）；待确认项见 `docs/upstream/submissions/20261203-replies.md` |
| P9 等 1.18 的提前开发 | 完成 | 计划：`docs/开发计划/20261127-0010-等1.18期间的提前开发与升级切换-开发计划.md`；L41–L47 与版本无关，已落地；L48（弹窗切换）随上游 0.1.54 的 API 1.18 落地，见下 |
| P11 平台跟进（1.19 / #6776 / #6828） | 完成（2026-11-30，随 OpenIDEA 0.1.56） | 计划：`docs/开发计划/20261129-1925-平台跟进与发版收口-开发计划.md`。A 批（SDK/floor 抬 1.19、`[capabilities.reasons]` 8 条、齿轮改 `open_settings`、权限被拒通知的「打开权限面板」按钮）与 B 批（`description.md` + `description.zh-CN.md`）、C 批（子页数组序）均已落地；宿主 0.1.56 实测含三个提交，`openidea.exe` 里 `description-file` / `capabilities.reasons` 均可见 |
| P14 侧栏页签压缩 / 增强捕获接线 / 启动延迟 | 实施完成、真机验收通过（2026-12-02：三车道合入 `2ed8b6c`/`63c765c`；真机读数 页签 649px 无溢出、启动延迟 2064ms→428ms、视觉反馈 20ms；验收中另抓两个缺陷已修 `78b38fe`） | 计划：`docs/开发计划/20261202-0825-T-侧栏页签压缩增强捕获接线与启动延迟-开发计划.md`。三条真机报障取证完成：① 窄侧栏 5 页签被 `min-width:60px`+省略号截断，原版是 `JBTabs` 单行+压缩+「显示全部页签」下拉（`SqlLogPanel.kt:222-240`）；② `log.enhancedCapture` 是**假设置**——`src/settings.rs` 之外零消费、默认 `false`（原版 `PluginSettings.kt:689` 为 `true`），空态按钮却用「启用增强捕获」文案调 `capture-start`；③ 开始捕获实测 **2064ms** vs 停止 **21ms**，增量在 `capture_start::start()` 的订阅/拨号两段，先打点再定修法。附带更正：严格口径复算 **66/137 设置键生产代码零引用**（上一轮「137/137 有消费方」的口径有误），建议单独立册清账 |
| P12 演示动图与上架素材 | 完成（8/8） | 计划：`docs/开发计划/20261129-1930-演示动图录制与上架素材-开发计划.md`；`assets/demo/` 八套三件套已进 README，素材清单见 `docs/registry/素材清单.md`；2026-12-03 补录 `log-capture`（8.1s，mp4 142K，接缝 0.00） |
| P17 捕获状态显示 agent pid | 已完成（CDP 验收 pid 段通过） | 计划：`docs/开发计划/20261203-1030-T-捕获状态显示agent-pid-开发计划.md`；实现 `48cacba`；CDP 读数 `增强捕获：agent 通道 · 增强：已收事件 0 · pid 4242`，证据见 `docs/验收文档/20261203-1100-P17-捕获pid-CDP验收.md`；真实 Java 应用的列表行/事件增长待补 |
| P18 agent jar 换包后的重批与注入守卫 | 完成（守卫 `3c362b3`，18/18） | 计划：`docs/开发计划/20261203-1200-T-agent-jar换包后的宿主重批与注入守卫-开发计划.md`；`scripts/check-agent-approval.sh` 接进 `release-smoke`；宿主用 blake3 钉 agent jar，换 jar 后必须在 Permissions 里「批准新的 jar」 |
| P10 UI 与设置对齐原版 | 进行中（三车道） | 计划：`docs/开发计划/20261127-2130-UI与设置对齐原版-三车道复刻计划.md`；前置已落：`web/sql-highlight.js`（两页共用词法高亮）、设置树 8 页骨架与中文化基线 |
| P13 原版对齐与隐藏缺陷清账 | 实施完成、真机验收通过（2026-12-02：八车道合入，MCP 直连 10/10；GUI 走查经 CDP+ai-hands 验过 方法行双图标 / 更多菜单 7 项 / Explain 降级 / 日志面板 3 行与 N+1 摘要 / 设置页 137 键 0 缺失；B-17/B-19 与两份门禁脚本仍缺） | 计划：`docs/开发计划/20261201-2207-T-原版功能对齐与隐藏缺陷清账-开发计划.md`。六路并查 + MCP 真机直连：确认 3 处缺陷（`src/core/log/params.rs:427` 中文参数字节切片 panic 会 abort 整实例）、126 条开着的差距（A 17 / B 30 / C 27 / D 19 / S 28 / M 5）、145 个设置项里 96 个无消费者、OGNL `test` 失败策略与原版相反（fail-closed）。六个波次 W1–W6 已排，先做 W1-1 止血 |
| P16 设置窗冷开 16 秒 | 完成（2026-12-02，平台侧） | 计划：`docs/开发计划/20261202-0920-T-设置窗冷开16秒-开发计划.md`。真机实测：**进程启动后首次**点齿轮，设置窗 target 出现需 **16 309 ms**（出现时 readyState=interactive、树项 0），窗口已在时再点只要 **14 ms**（554 ms 到 complete/19 树项）⇒ 慢在「设置窗冷创建」，不在跳转逻辑；插件侧 `logs::settings()` 只有一句 `host::open_settings("sql-log")`。三变体冷开实验（A 现状 / B 1 页 3 行 / C 8 页各 3 行）判定成本归属：我们这侧就裁剪合并设置页（目标 ≤3 s），平台侧就只做「点击即反馈」并登记 LIMITS |
| P15 设置键接线清账 | 计划 | 计划：`docs/开发计划/20261202-0840-T-设置键接线清账-开发计划.md`。严格口径复算 **66/137 键生产代码零引用**（第一遍字面量口径 64，差的 `dialect.mode`／`preview.embeddedColumnNaming` 只在注释里出现）；逐键对原版核实后 **A 0（四条漏判通道全排除）/ B 42 / C 18 / D 4 / 另一车道 2**。C 类 18 条删完设置页 137→**119** 键（`about.buildNumber`、`engine.degradePolicy`、`shortcuts.*` 5 条、`dialect.mode`、`dialect.quoteIdentifiers`、`render.dateFormat`、`render.exportFormat`、`ui.consolePrepMode`、`ui.joinDiagramNative`、`log.autoOpenYield`、`log.stopOnWindowClose`、`log.autoSave*` 3 条）；四批 W1 ui-actions / W2 sql-preview / W3 sql-log / W4 其它，合计约 32–41 人日，每批带键数对账与「默认值不改行为 + 翻转后行为变」成对断言。`log.enhancedCapture`／`log.autoInjectInterceptor` 留在 P14 车道不重复排期 |

| P19 平台基线 0.1.57 / 插件 API 1.20 | 完成（2026-12-04；CI `ci/gate-120` success） | 计划：`docs/开发计划/20261204-1015-T-平台基线抬到0.1.57与1.20到货收口-开发计划.md`。`v0.1.57` 正式版（2026-12-03 05:59Z）带 `openidea:plugin@1.20.0`；我们等正式版的三条修复（`ac88059` 导航截断、`8ac194c` 派生能力 reasons、`2b73ef73f` 设置窗快照节流）`compare` 均 behind_by=0，且该 tag 源码里 `supports up to 20,000` 已消失。三处 pin 同抬（SDK tag `v0.1.57`、`CLI_TAG` `v0.1.57`、`engines.openidea` `^1.20`），并补 `java.agent` 的能力说明。代价：安装方必须 ≥ 0.1.57。F26 表节点右键（1.20 的 `database.table.context`）另立车道 |
| P21 F26 数据库表节点右键（Describe Table） | 实施完成（2026-12-04），真机走查待做 | 计划：`docs/开发计划/20261204-1015-T-数据库表节点右键与表结构-开发计划.md`。车道 `lane/f26-table-menu`（`c0519ef`，20 条单测）+ 主控注册汇总（`f01c814`）：命令 `describe-table`、菜单 `database.table.context`、能力 `database.schema`（中风险可选，拒绝时只有该命令不可用）、i18n 键 `db.schema.unavailable`。走 Output 通道而不是预览弹窗：表结构没有 SQL 也没有置信度，塞进 `sqlv-preview` 会拖累既有调用方。**待做**：在 0.1.57+ 真机右键表节点验收（命令注册后本地 `link` 才能看到） |
| P22 工程树右键缺参（`cmd.arg.missing`）与视图推送冒泡 | 实施完成（2026-12-05，车道 `lane/cmd-arg-and-push` = `883e9c5`；五道门禁全绿、反向验证双向读数已贴），真机走查待做 | 计划：`docs/开发计划/20261205-1647-T-树右键缺参与视图推送冒泡-开发计划.md`。两条真机报障：① `projectView.context` 那组 8 条命令里有 7 条只读 `arg`（`capture_open_log.rs:28,41` 等），全仓零处 `Invocation::selected_paths()` 兜底 ⇒ 左键选中后右键打 `cmd.arg.missing`、面板 0 行；② `log_panel::push_state()`（`src/views/log_panel/mod.rs:491`）在视图连接失效时返回 `Err`，被 6 处命令 `.map_err(…)?` 冒泡成「命令执行失败 / unknown WebSocket connection」，而命令本身是成功的。修法：`common::arg_or_selected()`（arg → 选中项 → 中英文可读错误）+ `common::push_view_best_effort()`（失败只写一行可 grep 的 `view.push.degraded` 宿主日志，靠 `ready`/`preview-ready` 重取）。`open-workbench` 空参是设计内行为，不在本轮；真机复验需先重启 IDE 清掉别的车道残留在面板 iframe 里的探针包装 |
| P20 等 1.21 正式版（控件族 / 状态栏 / run / build） | 已立项、不实施 | 计划：`docs/开发计划/20261204-1015-T-等1.21正式版-设置控件族与状态栏-开发计划.md`。nightly `0.1.58-nightly.20261203` 带 API 1.21；到货判据是 `v0.1.58` 正式版 tag 且其 `plugins/README.md` 声明 `1.21.0`。可解 LIMITS 第 19 条「颜色项是文本，不是取色器」 |
| P23 捕获重试指数退避（2→4→8→10 s） | 实施完成（2026-12-05，车道 `lane/capture-retry-backoff`，基线 `lane/capture-button` @ `e32b0c6`）；**合流顺序：先合 `lane/capture-button`，再合本车道** | 计划：`docs/开发计划/20261205-1655-T-捕获重试指数退避-开发计划.md`。等待态的 `capture-retry` 由「固定 2 s 无条件投递」改成页面侧指数退避（档位表 `[2000,4000,8000,10000]`，封顶 10 s），与上一车道的在飞闸共存；任一**外部**推送把档位归 0（答我们自己 tick 的那一帧不清档位，否则宿主每答一次 retry 都推帧，退避恒等于 2 s、等于没做，见计划 §三）；状态栏在「等待目标应用启动（端口 {port}）」后附「{secs} 秒后重试」。宿主侧调度不可行：API 1.20 无定时器能力，`on-schedule` 最短 60 s |
| P24 增强捕获端口动态顺延 | **两端完成**（2026-12-05）：插件侧窗口扫描（车道 `lane/capture-port-range`，合流 `3af3f4a`）；agent 侧 `lane/agent-port-window` 已合入原版仓 master `a37c49d0a`，jar 经 `scripts/sync-agent-jar.sh` 重钉（`2026.12.5` / `76d57c16…`） | 计划：`docs/开发计划/20261205-1610-T-增强捕获端口动态顺延-开发计划.md`。报障：本机 `17890` 被 `motty.exe` 占用，agent `BindException` 后永久放弃，面板只剩「未连接，走日志回落 · 等待目标应用启动（端口 17890）」。方案：agent 在 `port=` 起的 **10 个端口**里绑第一个空闲的，插件在 `capture-start`/`capture-retry` 按同一窗口「探针 → 拨号」逐端口找（`Scan::Connected/Paused/Exhausted/Denied`），命中即缓存，`capture-poll` 一次探针都不做；状态行中英各一整句（`已顺延到端口 1789x（17890 被占用）` / `端口 17890–17899 全被占用`）。**零协议/零清单/零能力改动**，老 agent 仍首选端口命中。agent 侧补丁说明：`docs/开发计划/20261205-1610-agent端口顺延-补丁说明.md` |
| P25 日志前缀静默与设置作用域（D1 / D3） | 实施完成（2026-12-05），真机复核待做 | 计划：`docs/开发计划/20261205-1650-T-日志前缀静默与设置作用域-开发计划.md`。两条 12-05 真机报障：① `log.prefix` 配成 `Preparing2:` 时标准 logback MyBatis 日志解析成 0 条，面板/Output/设置页三处无提示（`capture-open-log: … entries: 0, unparsed: 9`；粘 `Hibernate: zzz` 仍「已转换 1 条」⇒ 只有 MyBatis 族失配）；② 设置窗重开停在 `Global`，页面显示 `Preparing:` 而插件跑项目级 `Preparing2:`（1630 已把 1130 的「写入不生效」改判为作用域问题，`logs.pageSize` 的「整数键落盘偶发失败」同根因）。修法：`core::log::prefix::detect`（纯函数，只在 0 条时探测）+ 面板空态 `prefixNotice` + 两条命令 Output 各一句（同一 `log_panel::prefix_notice`，中英完整句）；`settings::scope_of` 读 `<工程>/.openidea/settings.toml` 判「项目/全局/默认」并用一致性闸防错标，截断状态段据此显示「项目覆盖」。**做不到**：插件 API 1.20 无 `settings.set`、`project.write` 未声明，写作用域只能由宿主做；设置窗记住上次作用域是宿主侧（需提上游） |\n| P20 等 1.21 正式版（控件族 / 状态栏 / run / build） | 已立项、不实施 | 计划：`docs/开发计划/20261204-1015-T-等1.21正式版-设置控件族与状态栏-开发计划.md`。nightly `0.1.58-nightly.20261203` 带 API 1.21；到货判据是 `v0.1.58` 正式版 tag 且其 `plugins/README.md` 声明 `1.21.0`。可解 LIMITS 第 19 条「颜色项是文本，不是取色器」 |
| P26 合流后真机验收（含两处新缺陷） | 完成（2026-12-05 19:20）：五车道合流 `494ce9f`，验收中修掉「空闲端口窗口谎报全被占用」`0cdad75` 与「退避阶梯被别的推送重置」`fa1cd8f`；停止乐观帧 49 ms（修复前 22–32 s）、阶梯 2→4→8→10 封顶、窗口文案 `17891–17900 内没有服务在监听` | 记录：`docs/验收文档/20261205-1920-五车道合流后-真机验收记录.md` |
| P27 三项 blocked 攻坚（agent 端口顺延 / mapper-goto 索引 / explain） | agent 侧**端到端通**（原版仓 `sub-projects/sql-visualizer-agent`，合流 `a37c49d0a`；OpenIDEA 仓已重钉 `2026.12.5` / `76d57c16…`；占住 17891 → 顺延 17892，面板 `已收事件 29 · 已顺延到端口 17892（17891 被占用） · pid 10024`）；mapper-goto **代码修复完成**（`55ce1ff`，索引 138 文档/738 方法，按需回源 `src/indexer/locate.rs`）；explain **仍 blocked**（换成「命令不接受连接」+「宿主 5 s 看门狗」，`b82dbeb` 已落 java 解析收敛与 JDK 太老诊断） | 记录：`docs/验收文档/20261205-1945-三项blocked攻坚-真机验收记录.md` |
| P28 回源只接了命令入口：面板四个跳转仍会未索引或静默 | **代码完成**（2026-12-06，车道 `lane/locate-reach` @ `241b95b`，合流 `ac3dab4`）；真机读数待发版包整体验收 | 计划：`docs/开发计划/20261206-1140-T-回源只接了命令入口-面板四个跳转仍会未索引或静默-开发计划.md`。发版补验脚本发现：`locate.rs` 的 `ensure_java`/`ensure_xml` 全仓只有 `mapper_goto.rs` 四处调用；面板「SQL 历史 → 跳转」两处报 `view.logs.history.jump.not_indexed`，日志行右键「跳转到 Java / Mapper XML」两处查不到直接 `Ok(())`、**什么都不发生**。修法：四个入口收敛成 `rows::locate_*_source` 两处共用（查→回源→再查），未命中改走 Output 提示；**前端也在吞**——按钮按 `row.jump_file` 启用，索引没回灌时置灰，后端收不到消息，改用 `focus_key`。反向验证：短路回源 → 4 红 1 绿。渲染路径 / hover / nav provider 那 8 处装饰性读取按设计不读盘，不在范围 |
| P29 插件 API 1.21 全量落地（13 项新能力） | **代码合流完成**（2026-12-06），七条车道 L0–L6 全部并入 master；门禁 3176 测试 / clippy / web / manifest 全绿；`openidea-plugin build/check` 因上游 nightly 不发 CLI 暂缺（见下）；真机验收待装 0.1.58-nightly 后做；`2026.12.6` 等 `v0.1.58` 正式版再发行 | 母计划：`docs/开发计划/20261206-1255-T-插件API121全量落地-开发计划.md`。上游 `v0.1.58-nightly.20261205`（2026-12-06 01:30:50Z），`openidea:plugin@1.21.0`。13 项：`schedule`/`cancel_schedule`（#8195 本体）、`code.semantics` 六查询（治 `mapper-goto` 病根，含 `jdt://`）、`run.output`（零配置捕获）、`project-tree-expanded`（索引预热）、`set_console_links`、`set_actionable_decorations`、hover-actions、`set_view_badge`、`database_open_console`/`open_table_data`、三级数据库菜单、`projectViewPanes`、`rename-provider`、`completion-resolve-provider`。**代价**：`^1.21` 后插件在 0.1.57 正式版上加载不了，`2026.12.6` 暂不发行，等 `v0.1.58` 正式版 |
| P30 自动捕获触发点对齐原版（激活即监听 → 运行才监听） | **代码完成**（2026-12-08，车道 `lane/capture-auto-on-run`）；真机验收待装包 | 计划：`docs/开发计划/20261208-1245-T-自动捕获触发点对齐原版-开发计划.md`。用户真机反馈「打开 OpenIDEA 就自动开了 SQL 捕获」：`log.autoCaptureOnStart` 在 `Plugin::activate` 与每条命令里拨号，工程挂载后 570 ms 就进等待并启动 2 s→10 s 重试阶梯，而目标应用一个都没起（原版 `SqlLogManager.kt:516-531` 已因同一条反馈改成被动模式：生产环境开启设置 ≠ 监听已开启）。对齐 6 条差异：① 激活期改为一次性端口探针（没人应答即静默，只留宿主日志一行）；② 运行触发 —— `run-output` 首帧按 `(root, runId)` 去重后起捕获（原版 `onProjectProcessStarted`）；③ 停止写持久键 `capture.auto.suppressed`，重启不再自动起；④ 运行 = 再次确认，先清抑制再起；⑤ 自动起的那轮 `run-exited` 回落「捕捉」，手动那轮保持；⑥ 控制台文本跟随捕获态（停止后不再进列表）。降级：无 `run.output` 时明示「拿不到运行信号」 |
| P31 插件被 256 MiB 判崩溃（wasm 堆超限） | **已实施并推送**（2026-12-08，八条车道合入 master `044cc69`，Gitee + GitHub 双端，CI `48005010500` / `48011270466` 两次全绿）；**真机 `memory-stats` 峰值读数待做** | 计划：`docs/开发计划/20261208-1230-T-插件内存超限崩溃-开发计划.md`（§八 已回填车道、门禁与估算读数）。根因：Java 方法索引按「源文本字节」记账、上限 `256 MiB` 正好等于整个堆，实测估算每方法 **~300 B** 堆；demo（24 743 个 `.java` / 103.4 MiB 文本 / 约 50 万方法声明）索引完约 **125 MB**，再叠 XML 索引与日志面板即触发宿主的 `trap_on_grow_failure`（`268500992 − 268435456 = 65536`，只差一页 ⇒ 是「吃满」不是「一次大分配」）。修法：预算改按**堆字节**（Java 64 / XML 24 / 面板 8 MiB，三家之和由 `tests/l_memory_budget.rs` 守卫 ≤ `mem::BUDGET` 160 MiB）、方法条目改 **24 B 紧凑行**并把路径/类名/方法名进四张去重表（**302 → 96 B/方法，3.15×**）、XML 侧 file/namespace 去重（**229 → 114 B/语句，2.0×**）、面板缓冲 8 MiB 封顶且从头部整行丢弃并标 `truncated`、`read_file` 加 **32 MiB** 前置门（诚实边界：宿主无 `stat`，拦的是读入之后的第二三份副本）、新增 `memory-stats` 诊断命令。合并点另修：面板截断的 **UTF-8 字符边界 panic**（8 MiB 不是 3 的倍数，中文日志必踩）、六处常量断言改 `const { assert!(..) }` 过 `clippy -D warnings`。**遗留**：真机读数（判读表见计划 §三）、P4 崩后恢复（峰值 ≤180 MiB 则不做）、`lookup` 返回 owned 的热路径代价 |
| P32 宿主 16 MiB 单次读取上限被说成「文件读不出来」 | **代码完成**（2026-12-08，本仓直改，未走车道）；真机待复验 | 计划：`docs/开发计划/20261208-1630-T-宿主单次读取上限与大文件文案-开发计划.md`。真机报障：35 MiB 日志右键「打开捕获日志」，toast 是「文件读不出来，请确认路径在工程内，且是文本文件（… file is larger than 16 MiB）」——路径在工程内、文件也是文本，真实原因是**宿主自己的 16 MiB 读文件上限**，而 `common::read_file` 把所有宿主错误都归到 `cmd.file.unreadable`。修法：`host_size_refusal()` 认出宿主那句 `larger than <n> MiB` → 新 key `cmd.file.host_limit`，文案说明「上限是 IDE 的、插件改不了」并给替代做法；`docs/LIMITS.md` §37 改成三道上限的真实关系（IDE 16 / 单次解析 4 / 整份读 32） |
| P33 单次命令解析大日志撞穿宿主 CPU 预算（5e9 fuel） | **代码完成**（2026-12-08，本仓直改）；**真实边界待实测** | 计划：`docs/开发计划/20261208-1630-T-单次命令解析大日志撞CPU预算-开发计划.md`。真机：28,678 文件工程里右键 12.1 MiB 日志 → 宿主日志 `crashed (1), restarting in 1s: exceeded its CPU budget (5000000000 fuel per call)`，实体被回收、索引与面板清空（宿主随后重放文档才恢复）。根因：`capture-open-log` 在一次调用里「读 + parse 27.5 万行 + 建 analysis + 面板副本 + 写 history + 序列化推送」，内存闸（32 MiB）看不见 CPU。修法：先按实测把单次解析压到 1 MiB（1.0 MiB 过、1.5/2.1/4.2/12.1 MiB 全崩）。**当天下午 P35 的 A 实验推翻了这个结论**：把整条链放进 `begin_task` 后 2/12/30/50 MiB 全过，1 MiB 那道门随即撤掉——见 P35 |
| P35 大日志分段解析 | **A 已完成并落地**（2026-12-08 17:40）：`begin_task` 让 2/12/30/50 MiB 全通，1 MiB 止血门撤除；**C（分片）暂不做**；全天读数见 `docs/验收文档/20261208-1745-内存与崩溃修复-全天真机验收记录.md` | 计划：`docs/开发计划/20261208-1730-T-大日志分段解析-开发计划.md`。P33 把单次解析压到 1 MiB 只是止血，真实日志 5–50 MiB 才是常态。三条路按性价比排：**A** 先验 `host::begin_task` 是否放宽单次 fuel（半小时，成立就基本解决）；**B** 加 dev-only 分段探针，把「读 / parse / 面板 / 推送」四段各自二分，定位那 5e9 花在哪（现在只有整命令读数）；**C** 结构性分片 + 持久游标（必做，不依赖宿主施舍预算），要处理语句对对齐（`Preparing`/`Parameters` 不能切开）与跨调用的去重表状态 |
| P34 宿主导航索引上限 20,000 落到产品限制与读数 | **完成**（2026-12-08，本仓直改） | 调研定位：`crates/ide-host/src/plugins/navigation.rs:15 const MAX_FILES: usize = 20_000`，`:317` 对第 20,001 个不重复路径静默返回 `navigation file limit reached`（无日志，只给用户一句「插件导航索引未完成」）。后果：java/xml 文件数超 2 万的工程，新文件的「跳转 Java / Mapper XML」不可用——**与本仓 `JavaIndexBudget.max_files` 无关**（那条只管自己的位置索引）。落地：`docs/LIMITS.md` §39 写明这条宿主上限与排查入口；`index-stats` 新增一行 `-- navigation: IDE cap 20000 files, this project reached N`，到顶再补「files past the cap never reach the plugin」 |

## 阶段验收（摘要）

| 阶段 | 退出门禁 |
| --- | --- |
| P0 | `openidea-plugin check` 通过；`link` 后命令可见；CI 三件套绿 |
| P1 | 每类能力 ≥20 例与主仓输出逐字对拍（或差异入白名单） |
| P2 | 8 条主流程真机走查无阻塞；双语覆盖 100% 声明文本 |
| P3 | Ctrl+B 双向跳转在单模块/多模块/MPJ 三仓可用；导航默认关 |
| P4 | Spring Boot 示例启动后 3 秒内面板出 SQL；无 agent 时给替代指引 |
| P5 | Wrapper 语料 30 例 `exact` ≥90%，其余标 `partial`；EXPLAIN 在 3 个真实库出结果 |
| P6 | 外部 agent `tools/list` 见 11 个工具，`render_logs`/`check_sql` 端到端通 |
| P7 | 干净机器从索引安装成功；升级走通；三处回读一致 |
| P10 | 预览窗口与日志列表真机截图对照原版演示帧；日志 SQL 8 类着色；设置树 8 页且关键项切换后行为变化；`ci/gate-46` 绿 |

## 待证伪前提（动手前先验）

| # | 前提 | 怎么验 | 不成立的后果 |
| --- | --- | --- | --- |
| P-1 | `symbols("User.")` 能列实体字段 | **成立（2026-11-25 用户真机确认）**：容器限定查询返回字段名 | 实体→列映射退化为文件名启发 |
| P-2 | 50 ms 预算内能增量解析单文档 | 2,000 行 XML + 800 行 Java 实测 p95 | gutter 触发面缩到仅 XML 或改命令式 |
| P-3 | `process:java` 能跑引擎 jar | **部分成立（2026-11-25 探针实测）**：`process:java` 可跑；但安装态**读不到包内 jar**（安装只复制 manifest 引用文件 + wasm，无安装目录路径），只有 `fs.plugin_dir()` | sidecar 改为「首次 `net:` 下载 jar 到 `plugin_dir` + sha256 校验」，或要求用户指定外部 jar |
| P-4 | `websocket-ready` 在 1.15 真机可用 | **成立（2026-11-25 用户真机确认）**：连本地 ws 收到帧 | 捕获链退化 HTTP 轮询 |
| P-5 | `injections` 与宿主 PR #3641 不打架 | mapper XML 上同时开两者 | 放弃 injections |
| P-6 | 自建索引在中国网络可用 | Gitee Pages 托管 index.json 实测 | 只走官方注册表（要求开源） |
| P-7 | `documentIndexer` 图能驱动 Ctrl+B | 最小插件建假 Mapper 图 | 导航退回 provider 现算 |
| P-8 | 插件模态弹窗可用（升 SDK 到 API 1.18 后） | **已落地（2026-11-27，SDK/CLI v0.1.54，插件 API 1.18）**：`[[contributes.dialogs]] id = "sqlv-preview"` 已进 `plugin.toml`，`views::reveal` 在命令/事件上下文调用，`closed` 事件清瞬态不清模型，页面按 `openidea.dialog` 是否存在决定是否接 Esc 与关闭按钮；契约、清单闸、单测齐。**真机弹出／Esc／尺寸记忆仍待在 IDE 里逐项走查**（本车道未跑 runIde）。证据见 `docs/调研报告/20261126-2330-OpenIDEA插件弹窗能力到货验证-调研报告.md` | 预览默认回页签（`preview.presentation = tab`），不改外壳——该设置已作为用户可选项保留 |

本版落地后的前提状态（2026-11-25 收口）：

- **P-2 未实测**：没有做 2,000 行 XML / 800 行 Java 的 p95 读数；为了不赌预算，导航与注入默认关闭
  （`nav.enabled=false`、`injections.enabled=false`），provider 只读当前文档文本、单遍、无 IO。
- **P-3 已落地为降级路径**：引擎 jar 不入库，只钉 `engine/ENGINE_VERSION` + sha256；安装态需要
  `engine.downloadUrl`（默认空）才下载，留空即降级纯文本。补了 `--stdio` 入口并实测真进程往返
  （冷启 204 ms），但「安装态从网络下载」这一步没有真机验证。
- **P-5 未实测**：injections 默认关，避免与宿主 PR #3641 重复高亮；打开后是否冲突仍需真机确认。
- **P-6 未实测**：`scripts/build-index.sh` 与 `market/README.md` 已备，Gitee Pages 托管未跑。
- **P-7 部分验证**：L6 在临时目录用真实 manifest + 导出跑过 `build/check`，键图有单测；
  Ctrl+B 跨文件跳转未在真机验收。
- **P-8 已落地，真机待验收（2026-11-27）**：清单声明、`views::reveal` 调用点、`closed` 路由、
  页面 `openidea.dialog` 门控都在代码与单测里钉住；「弹窗真的弹出、Esc 真的关闭、尺寸真的被记住」
  只有真机看得到，本车道未跑 runIde，交给 UI 验收。

## 三条工程纪律

1. **不猜**：每条结果带 `exact/partial/unresolved`；`unresolved` 不出 SQL，只给「为什么 + 去哪补」。
2. **不复制主仓源码**：引擎只认 `engine/ENGINE_VERSION` + sha256；语料走 `cases.jsonl` 对拍。
3. **基线 1.20**：`engines.openidea = "^1.20"`（随上游 OpenIDEA `v0.1.57` 升上来，2026-12-04）；1.16 的
   `frames` / `markdown_hover` / `customEditors.binary` 仍不进代码，1.18 的 `dialogs` 与 1.20 的
   `database.table.context` / `database.schema` 可用。新键进门禁必须同步加进
   `scripts/check-manifest-api.sh` 的映射表，否则宿主装包时整包不激活。
