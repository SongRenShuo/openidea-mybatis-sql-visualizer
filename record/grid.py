# -*- coding: utf-8 -*-
"""给截图裁剪区加坐标网格（每 25px 一条细线、每 100px 一条亮线并标数字），
用来看清「屏幕坐标而非缩放后坐标」——本类工作最大的点错来源就是按显示图估坐标。
"""
import sys

import PIL.Image
import PIL.ImageDraw


def gridify(src, out, box, scale=3, step=25, major=100):
    l, t, w, h = box
    im = PIL.Image.open(src).convert("RGB").crop((l, t, l + w, t + h))
    im = im.resize((w * scale, h * scale), PIL.Image.NEAREST)
    d = PIL.ImageDraw.Draw(im)
    for x in range(0, w + 1, step):
        major_line = (l + x) % major == 0
        col = (255, 80, 80) if major_line else (70, 70, 70)
        d.line([(x * scale, 0), (x * scale, h * scale)], fill=col, width=1)
        if major_line:
            d.text((x * scale + 2, 2), str(l + x), fill=(255, 160, 0))
    for y in range(0, h + 1, step):
        major_line = (t + y) % major == 0
        col = (255, 80, 80) if major_line else (70, 70, 70)
        d.line([(0, y * scale), (w * scale, y * scale)], fill=col, width=1)
        if major_line:
            d.text((2, y * scale + 1), str(t + y), fill=(255, 160, 0))
    im.save(out)
    return out


if __name__ == "__main__":
    src, out = sys.argv[1], sys.argv[2]
    box = tuple(int(v) for v in sys.argv[3:7])
    scale = int(sys.argv[7]) if len(sys.argv) > 7 else 3
    print(gridify(src, out, box, scale))
