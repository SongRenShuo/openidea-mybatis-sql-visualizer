# 录制构图基线（OpenIDEA）

> 同一构图下的坐标只标一次；新片先查这张表，缺的用 `locate.py` 现算，算完回填。
> **构图一改整表作废。** 状态：**未标定**（2026-11-29 建表，等首次录制时填）。

## 怎么填

```bash
# 列窗口，认准 openidea.exe 的主窗
python -c "from locate import windows; [print(w) for w in windows()]"
# 抓一张当前录制区，看有没有白边 / 是不是切掉了标题栏
python -c "from shot import shot; shot(REGION, 'record/shots/_cal.png')"
```

`REGION` 必须等于窗口外框**四边各内缩 8px**（圆角阴影），宽高为偶数。

## 待填

| 字段 | 值 | 怎么量 |
| --- | --- | --- |
| 主窗标题 | 待标定 | `locate.windows()` 里 `openidea.exe` 那条 |
| 主窗 pid | 待标定 | `Get-Process openidea` |
| 窗口外框 rect | 待标定 | `locate.window_rect(pid=…, pick="largest")` |
| **REGION**（录制区） | 待标定 | 外框内缩 8px，宽高偶数 |
| 主题 | 待标定 | 暗色基准，记下主题名 |
| IDE 缩放 / 编辑器字号 | 待标定 | 120% / 默认字号（原版基线） |
| 工具窗宽度 | 待标定 | 先定宽再标点，中途改宽整批坐标作废 |
| 五个页签的可见位置 | 待标定 | 窄窗下可能折叠进 More |
| gutter 图标 x 带 / y 范围 | 待标定 | `find_gutter_icons(strip_x=…, y_range=…)` 的入参 |
| 捕捉开关（悬停现形）位置 | 待标定 | 原版是工具栏悬停出的绿色三角，本仓待确认 |
| 预览面板矩形 | 待标定 | `locate.window_rect` 或像素带 |
| 弹窗按钮行 y | 待标定 | `locate.button_row_y`（底边 −39），**别目测** |
| Go to File 快捷键 + 结果首行坐标 | 待标定 | `gifkit.open_file` 写死 `Ctrl+Shift+N` 与 `(930,342)`，需实测替换 |
| 跳行快捷键 + 输入框条带 | 待标定 | `gifkit.goto_line` 写死条带，需实测替换 |

## 已确定（沿用原版规格，与宿主无关）

| 项 | 值 |
| --- | --- |
| 导出 | 15fps，宽 1280（共用位 1440） |
| 交付 | `<功能名>.gif` + `.mp4` + `.webp` 三件套同名 |
| 体积 | mp4 单件 ≤600KB；首屏 3~4 张合计 ≤2MB |
| 循环 | 首尾帧一致，接缝 diff ≤1 |
| 裁框 | `deliver.py` 逐张量 5~7px 浅灰窗框后裁掉，PSNR 校验 |
