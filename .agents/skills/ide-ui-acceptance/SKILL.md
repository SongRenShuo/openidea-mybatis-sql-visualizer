---
name: ide-ui-acceptance
description: 用 CDP 驱动 OpenIDEA 做插件 UI 真机验收（gutter 图标、预览弹窗、跳转、面板页签）。当用户说「真机验收」「验一下 gutter 图标」「跑 B 组验收」「图标没出来」「预览点不出来」「CDP 验收」时使用。包含：冷启动带调试端口、数 `.cm-plugin-gutter-action`、按 tooltip 点图标、读 `preview.html` 弹窗、以及**关键绕行**——只有「启动首屏文档」才有图标，所以要一个文件一次重启；还有一棵完整的选择器/交互坑清单。
---

# OpenIDEA 插件 UI 真机验收（CDP）

配套经验：`docs/经验总结/20261204-2355-gutter图标不渲染与真机验收坑-经验总结.md`（判定「插件侧 vs 宿主侧」的判据、上游 #8056）。

## 0 先读这一条：只有「启动首屏文档」有插件视觉层

宿主前端 `pluginVisuals` 按文档 `Text` 缓存请求 promise，只有 `docChanged / 导航变化 / marker 图标变化` 才重跑；**新开的编辑器拿不到视觉层，且失败不重试**（一次丢弃 = 该文档永久 0 图标）。

所以验收 SOP 是：**一个夹具文件 → 打开它 → 完整重启 IDE → 它成为首屏 → 验 → 下一个**。不要在一个会话里连续切文件，否则后面全是 0，白验。

判定插件还是宿主（唯一可靠）：
```bash
grep -a 'mpsv-timing] kind=gutter' "$LOCALAPPDATA/ai.l0ng.openidea/logs/openidea.$(date +%F).log" | tail
```
- 有 `kind=gutter … actions=N ms=M` 但 DOM 0 枚 ⇒ 插件好、宿主渲染丢；
- 一条都没有（`kind=index` 却有）⇒ 宿主没请求（`whenSynced` / 新编辑器不挂载）。

## 1 起一个可 CDP 的实例

```bash
taskkill //F //IM openidea.exe; sleep 3
powershell -NoProfile -Command "\$env:WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS='--remote-debugging-port=9222'; Start-Process 'D:\RuanJian\OpenIDEA\openidea.exe' -ArgumentList '<项目目录>'"
```
- 冷启动到首屏图标出现要 **40~90 秒**（jdtls 起 + 索引）；用轮询等，不要一次就读。
- 项目最好选**单模块目录**（多模块整仓根可能整段不渲染，见经验 L-2026.12.4-3）。
- `taskkill //F` 不保存会话，但 IDE 记住 last-active 文档：想换首屏就「打开目标文件 → 强杀 → 重启」。

## 2 基础探针（`record/cdp.py`）

```python
import sys; sys.path.insert(0, "record"); import cdp
c = cdp.Client([t for t in cdp.targets() if t.get("type") == "page"][0]["webSocketDebuggerUrl"])
c.eval("document.querySelectorAll('.cm-plugin-gutter-action').length")   # 图标数
c.eval("document.title")                                                # 当前文件
c.shot("name", full=False)                                              # 截图（shots/name.png）
```

图标清单（tooltip + 坐标，点第 i 个就 `es[i].click()`）：
```js
(()=>{const o=[];for(const e of document.querySelectorAll('.cm-plugin-gutter-action')){
  const r=e.getBoundingClientRect();o.push({i:o.length,t:e.getAttribute('title')||'',y:Math.round(r.top+r.height/2)});}
  return JSON.stringify(o);})()
```
tooltip 取值：`预览 SQL` / `预览该注解的 SQL` / `预览该 Wrapper 转换的 SQL` / `跳转到 Mapper XML 语句` / `跳转到 Mapper 接口 / 对应方法`。

**按锚点定位图标**：先找 `.cm-line` 里含锚点文本的 y，再取 `|icon.y - y|` 最小的那枚（同一行常有两枚：预览在左、跳转在右）。

## 3 读预览弹窗

```python
d = cdp.Client([t for t in cdp.targets() if t.get("type")=="iframe" and "preview.html" in (t.get("url") or "")][0]["webSocketDebuggerUrl"])
import time; time.sleep(2.5)                  # 首次读 innerText 会是空，等 2~4s
print((d.eval("(document.body.innerText||'')")).replace("\n"," | "))
```
- 弹窗里关键字段：`方言` / `类型`（Mapper XML / 注解 SQL / Wrapper）/ `表` / `参数` / `SQL` / `部分` / `-- 说明` 与 `-- 未能还原的原因`。
- 改参数验「值写入 SQL」：取 `input[type=text]` 的 rect，**真实鼠标点 + `Input.insertText`**（原生 setter+input 事件对复选框有效、对文本框有时不生效）；数字裸写、字符串加引号。
- 个别注解预览会落进面板「SQL 预览」页签而不是弹窗：读面板 iframe 的 `pre/textarea` 内容。

## 4 打开指定文件（不打字也能开）

优先级从高到低（都实测过）：
1. **工程树双击标签文字**（不是行左端、不是展开箭头）；文件夹先双击展开箭头。
2. **搜索面板**：`Ctrl+Shift+N`（或「随处搜索」Shift Shift）→ 取 `input[class*=query]` → **原生 `value` setter + `input` 事件**写全文件名（`Input.insertText` 会累加旧内容）→ 点结果行。
3. 已经有该文件的 tab：`[...document.querySelectorAll('[role=tab]')].find(e=>e.innerText.trim()===名字).click()`。

## 5 交互坑清单（照抄避坑）

- `Ctrl+G`「转到行列」弹框**必须关掉**（回车/取消），否则吞掉之后所有点击。
- 切 tab 用 JS `.click()`；`aria-selected` 恒为 false，别当判据。
- 窗口缩放后坐标会变：所有坐标从 `getBoundingClientRect()` 现取，不要硬编码（同一窗口 1920 与 1440 宽都见过）。
- 多窗口时 `cdp.targets()` 会给出多个 page：先按 `title` 选对窗口，别默认第一个。
- 弹窗是独立 iframe target，`Page.captureScreenshot` 只能对 page 用；弹窗内容用它的 ws 直接读 DOM。
- 打开 debug.timing 后记得关掉（`settings.toml` 里删掉键），否则每次 provider 调用都写一行 WARN。

## 6 B 组基线（2026.12.3 实测，回归照比）

| 项 | 夹具 | 期望读数 |
| --- | --- | --- |
| B2 XML 动态条件 | `UserMapper.xml` `selectUserListByXml` | 3 勾选框；勾选后 SQL 只含对应条件 |
| B3 注解 SQL | `UserMapper.java` `@Select("… id = #{id}")` | `SELECT * FROM user WHERE id = ?`，参数 1 |
| B4 Wrapper | `UserServiceImpl.listByLambdaQuery:65` | `… WHERE username = ? AND status = ? AND age >= ? ORDER BY id DESC`；填值后 `username = 'admin' AND status = 1 AND age >= 20` |
| B4b update/`@Version` | `WrapperFullCoverageServiceImpl:86` | 只出 `WHERE dept_id = ? AND version = ?` + `[wrapper.update_fragment_only]` |
| B5 MPJ 三表 | `MpjFullCoverageServiceImpl.joinKindsAndOverloads:39` | `INNER JOIN user_address … RIGHT JOIN area …`，别名 t/addressDO/areaDO |
| B6 双向跳转 | `selectUserListByXml` ↔ XML | 两向都落到 `<select id="selectUserListByXml">` / 方法签名行 |

## 7 收尾

- 读数写进 `docs/验收文档/<日期>-<版本>-真机验收记录.md` 的对应项，注明「dev/link 构建」还是「发行包」。
- 发现宿主侧问题：先按 §0 判据定性，再提上游 issue（草稿放 `docs/upstream/submissions/`）。
- 恢复现场：关掉调试端口实例，用正常方式重启 IDE；删掉 `shots/_*.png` 这类临时截图。
