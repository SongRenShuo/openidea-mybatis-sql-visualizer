# 真机验收夹具（scripts/acceptance/）

把「发行包真机验收」沉淀成可复用夹具：一组复用 `record/cdp.py` 的 Python 脚本（**不重写
websocket 层**）+ 一份 17 项 `checks.json` + 一个生成 markdown 报告的总驱动。

配套：
- 经验总结 `docs/经验总结/20261204-2355-gutter图标不渲染与真机验收坑-经验总结.md`
- 验收 skill `.agents/skills/ide-ui-acceptance/SKILL.md`
- 12.3 记录 `docs/验收文档/20261203-1030-2026.12.3-正式版-真机验收记录.md`
- 12.5 执行清单 `docs/验收文档/20261205-0920-2026.12.5-发行包验收-执行清单.md`

> **硬约束**：这些脚本**不杀、不重启 openidea.exe**，**不写 `%APPDATA%\ai.l0ng.openidea`**。
> 只读探测（数图标、列页签、读预览、读 MCP `tools/list`）随便跑；重启由人/主控执行。

## 前提：宿主已开 CDP

```bash
# 由人/主控在启动 IDE 前设一次（脚本不替你重启）
WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS=--remote-debugging-port=9222
```
端点出现在 `http://127.0.0.1:9222`。`record/cdp.py` 用 `websockets`（已装机）。

## 脚本清单与用法

所有脚本都在 `scripts/acceptance/`；`--title <子串>` 选窗口（多开时必给，否则可能验错窗口）。

| 脚本 | 作用 | 典型用法 |
| --- | --- | --- |
| `common.py` | 共用件：target 选择、真实鼠标点击、Ctrl+Shift+N、原生 value setter、按锚点找图标 | `import common` |
| `gutter.py` | 数 / 列 / 点 gutter 图标；`firstscreen` 打印「设为启动首屏」的**重启指令**（不重启）；`diagnose` 按日志判插件侧还是宿主侧 | `gutter.py count --title mybatis-plus-demo` |
| `preview.py` | 读 `preview.html` 弹窗（等 2~4s），读不到退面板「SQL 预览」页签 | `preview.py read` |
| `openfile.py` | 三种开文件：工程树双击标签 / 搜索面板（原生 setter）/ 切已开 tab；`tabs` 只读列页签 | `openfile.py tabs --title mybatis-plus-demo` |
| `run_checks.py` | 读 `checks.json`（17 项），逐项跑自动项，生成 `.local/acceptance/<时间戳>/report.md` | `run_checks.py --dry-run` |

示例：

```bash
# 只读自检（不动 GUI）
python scripts/acceptance/gutter.py count  --title mybatis-plus-demo
python scripts/acceptance/gutter.py list   --title mybatis-plus-demo --anchors
python scripts/acceptance/openfile.py tabs --title mybatis-plus-demo

# B 组（先把目标文件设为启动首屏并重启，一项一重启；见下）
python scripts/acceptance/gutter.py click --tooltip 预览 --anchor selectUserListByXml --title mybatis-plus-demo
python scripts/acceptance/preview.py read
python scripts/acceptance/preview.py close     # 别让弹窗残留吞掉后续点击

# 三种开文件
python scripts/acceptance/openfile.py tab    UserMapper.java --title mybatis-plus-demo
python scripts/acceptance/openfile.py search UserMapper.xml --suffix .xml --title mybatis-plus-demo
python scripts/acceptance/openfile.py tree   mybatis-plus-demo/src/main/resources/mapper/UserMapper.xml --title mybatis-plus-demo

# 改某文件为启动首屏（打印重启指令，不重启）
python scripts/acceptance/gutter.py firstscreen UserMapper.xml --title mybatis-plus-demo \
    --project "F:\code\Java\Gitee\SongRenShuo\mybatis-plus-sql-visualizer-demo\mybatis-plus-demo"

# 总驱动
python scripts/acceptance/run_checks.py --dry-run            # 只看执行顺序
python scripts/acceptance/run_checks.py --only B1 B3         # 只跑指定项
python scripts/acceptance/run_checks.py --project <项目目录>  # 让 E 组 MCP 有 project
python scripts/acceptance/run_checks.py --skip-soak          # 跳 F1 长采样
```

## 状态口径

- `pass` 自动项跑通且断言成立；`fail` 跑通但断言不成立（真问题）；
- `blocked` 环境不满足（0 枚图标 / 面板没开 / `mcp/server.json` 缺失）——**不是 fail**，与 12.3 记录口径一致；
- `manual` 需人眼/人操作，清单给步骤与期望读数。

退出码：`run_checks.py` 有 `fail` 才返回 1；`blocked/manual` 不算红。

## B 组铁律（宿主未含 #8087 时）

宿主前端插件视觉层只对**启动时活动的那个编辑器**跑一次；新开编辑器拿不到、失败不重试
（经验 `L-2026.12.4-2`，上游 #8056）。所以：**每个 B 夹具 = 打开它 → 完全重启 → 它成首屏 → 数图标**。
宿主含 #8087（CoalescedRefresh）后此约束作废，改为「连开 5 个文件各数一次」。先确认宿主版本。

`gutter.py diagnose` 用 `[mpsv-timing] kind=gutter` 那一行日志判「插件没被调用 / 调用了但没渲染」，
是 0 枚时**必须先跑**的零成本定性（开 `debug.timing` 后才有日志）。
