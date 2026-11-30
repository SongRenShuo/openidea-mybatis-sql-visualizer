#!/usr/bin/env python3
"""把 gate 的结论画成 README 里的徽章 SVG。

为什么要自己画
--------------
README 原来用的是 shields.io 的远程徽章。GitHub（经 camo 代理）和 Gitee 的网页都
能显示它，但 IDE 的 Markdown 预览不拉远程图片——只给一个虚线占位框加 alt 文字，
看着像坏图。仓内相对路径的图片在三处都能显示，所以徽章改成仓里一份 SVG，由
`.github/workflows/badge.yml` 在每次 gate 跑完后刷新它。

形状故意做得极简：两个圆角矩形加两段文字，没有滤镜、渐变、外链字体。远程 SVG
解析器之间的差异大多出在这些特性上，徽章不值得为它们冒险。

用法
----
    python3 scripts/render-badge.py <conclusion> <out.svg>

`conclusion` 既可以是 gate 运行的结论（GitHub 传给 workflow 的那套字符串），也可
以直接是状态名。未知结论一律画成 unknown，不猜成功。

退出码：写成功为 0；参数缺失或输出目录不存在为 2。
"""

import pathlib
import sys
import xml.etree.ElementTree as ET

# 结论 → (文案, 底色)。颜色沿用 shields 的取值，免得仓内徽章与别处风格打架。
STATUS = {
    "success": ("passing", "#4b0"),
    "failure": ("failing", "#e05d44"),
    "timed_out": ("failing", "#e05d44"),
    "cancelled": ("cancelled", "#9f9f9f"),
    "action_required": ("unknown", "#9f9f9f"),
    "neutral": ("unknown", "#9f9f9f"),
    "skipped": ("unknown", "#9f9f9f"),
    "stale": ("unknown", "#9f9f9f"),
}

LABEL = "gate"
LABEL_WIDTH = 35
HEIGHT = 20
FONT = "Verdana,Geneva,DejaVu Sans,sans-serif"


def render(conclusion: str) -> str:
    text, color = STATUS.get(conclusion.strip().lower(), ("unknown", "#9f9f9f"))
    # 值区宽度按字数推，至少 51（"passing"/"failing" 正好是 shields 实测的宽度）。
    value_width = max(51, round(len(text) * 5.9 + 10))
    total = LABEL_WIDTH + value_width
    label_mid = LABEL_WIDTH / 2
    value_mid = LABEL_WIDTH + value_width / 2
    alt = f"{LABEL}: {text}"
    return (
        f'<svg xmlns="http://www.w3.org/2000/svg" width="{total}" height="{HEIGHT}" '
        f'role="img" aria-label="{alt}">\n'
        f"  <title>{alt}</title>\n"
        f'  <clipPath id="r"><rect width="{total}" height="{HEIGHT}" rx="3"/></clipPath>\n'
        '  <g clip-path="url(#r)">\n'
        f'    <rect width="{LABEL_WIDTH}" height="{HEIGHT}" fill="#555"/>\n'
        f'    <rect x="{LABEL_WIDTH}" width="{value_width}" height="{HEIGHT}" fill="{color}"/>\n'
        "  </g>\n"
        f'  <g fill="#fff" text-anchor="middle" font-family="{FONT}" font-size="11">\n'
        f'    <text x="{label_mid:g}" y="14">{LABEL}</text>\n'
        f'    <text x="{value_mid:g}" y="14">{text}</text>\n'
        "  </g>\n"
        "</svg>\n"
    )


def main(argv: list[str]) -> int:
    if len(argv) != 3:
        print("usage: render-badge.py <conclusion> <out.svg>", file=sys.stderr)
        return 2
    out = pathlib.Path(argv[2])
    if not out.parent.is_dir():
        print(f"fail: output directory missing: {out.parent}", file=sys.stderr)
        return 2
    svg = render(argv[1])
    # 写之前先证明它是能解析的 XML：坏掉的徽章只会显示成占位框，静默、难查。
    # 裁剪过的 python（本机有这种）能 import 模块却在解析时缺 pyexpat；缺能力时
    # 只告警不拦写，否则这个脚本在那种解释器上根本用不了。CI 的 python3 有 expat。
    try:
        ET.fromstring(svg)
    except ImportError as exc:
        print(f"warn: 跳过 XML 校验（解释器缺 expat）：{exc}", file=sys.stderr)
    out.write_text(svg, encoding="utf-8")
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv))