# #7363 启动高峰复测（等含 #7401 的构建）

状态：**待构建**。维护者 2026-12-03 00:06 回复：不用本地构建，等含 #7401 的 nightly / 正式版出来后，用同一套脚本复测再贴读数。

- 基线：`v0.1.56`（不含 #7401）
- 上游修复：PR #7401 / `2b73ef73f`（索引快照按上次写入耗时节流，间隔 10 s–5 min）
- 复测版本：`________`（构建时间 `________`）

## 前置

- 只留与基线相同的两个工程（本仓 + `mybatis-plus-sql-visualizer-demo`），其它大工程关掉。
- 完全退出 OpenIDEA 再冷启动；脚本按 `openidea.exe` 的启动时间对齐 `t0`。
- 启动参数带 CDP：`WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS=--remote-debugging-port=9222`。
- 依赖：`pip install websockets`。

## 步骤

1. 冷启动后，立刻在仓库根目录采样 5 分钟：

   ```bash
   python record/measure_peak.py --duration 300 --interval 5 --label <版本>-peak --out .local/peak/<版本>-peak.jsonl
   ```

2. 采样结束后，在同一进程里点一次齿轮（必须是进程启动后第一次），测设置窗冷开：

   ```bash
   python record/measure_settings_open.py --label <版本>-cold
   ```

3. 数 `.local/peak/<版本>-peak.jsonl` 里 `marks` 中 `kind=snapshot` 的条数（5 分钟内的快照写入次数）。
4. 面板往返取 `a_ms`，MCP 取 `b_ms`；安静段与高峰段分开统计。

## 读数表

| # | 指标 | v0.1.56 基线 | 复测（build: ______） | 判读 |
| --- | --- | --- | --- | --- |
| 1 | 索引快照写入次数 | 17 次/320 s、13 次/372 s、30 次/900 s |  | 目标：高峰内降到约 1 次 |
| 2 | 面板命令往返 | 安静 46–50 ms；高峰最坏 4 539 / 5 510 ms |  | 高峰最坏应明显下降 |
| 3 | MCP `sqlv_check_sql` | 安静 47–62 ms；高峰 1 125 ms |  | 同上 |
| 4 | 设置窗首次打开 | 高峰 16 828 ms；安静 1 406 ms |  | 目标接近安静期；仍 >5 s 就回帖附读数 |

## 判读与回帖

- 若快照写入从十几次降到约 1 次、且面板/MCP 高峰往返明显下降：回帖确认 #7401 生效，并贴四项读数。
- 若快照降了但设置窗仍 >5 s：说明瓶颈还在「窗口创建 + 前端 boot」，按维护者建议再谈分阶段日志或全量导入。
- 若快照没降：先确认版本确实含 `2b73ef73f`，再检查这段时间是否有 mvn / 构建在写 `target/`。