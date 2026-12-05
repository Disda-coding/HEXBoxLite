# 生成 HexLite 应用图标：六边形 + 三色品质条，纸与墨配色
# 用法: python tools/make_icon.py
# 产出: src-tauri/icons/icon.png / icon-16..256.png / icon.ico
import math
import os
from PIL import Image, ImageDraw, ImageFilter

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
OUT = os.path.join(ROOT, "src-tauri", "icons")

# 纸与墨（与 ui/index.html 的 :root 一致）
PAPER      = (231, 222, 202)   # --paper
PAPER_HI   = (243, 236, 220)   # --card
PAPER_LO   = (211, 198, 171)   # --paper-3
INK        = (23, 19, 14)      # --ink
INK_2      = (75, 65, 55)      # --ink-2
RUST       = (180, 56, 26)     # --rust
RUST_DEEP  = (141, 42, 16)     # --rust-deep
MUSTARD    = (189, 138, 21)    # --mustard
PINE       = (59, 90, 56)      # --pine

S = 1024  # 画布边长（超采样基准）


def hexagon(cx, cy, r, flat_top=False):
    """正六边形顶点"""
    pts = []
    for i in range(6):
        a = math.radians(60 * i + (0 if flat_top else 30))
        pts.append((cx + r * math.cos(a), cy + r * math.sin(a)))
    return pts


def lerp(c1, c2, t):
    return tuple(round(a + (b - a) * t) for a, b in zip(c1, c2))


def draw_base():
    """底：暖纸渐变 + 极轻纸纹，不用纯平色"""
    img = Image.new("RGB", (S, S), PAPER)
    d = ImageDraw.Draw(img)
    # 竖向纸色渐变
    for y in range(S):
        t = y / (S - 1)
        d.line([(0, y), (S, y)], fill=lerp(PAPER_HI, PAPER_LO, t))

    # 纸纹：只做 ±5 的逐像素微调，缩到 16px 也不会糊成斑点
    import random
    rnd = random.Random(7)
    px = img.load()
    for y in range(S):
        for x in range(S):
            n = rnd.randint(-5, 5)
            r, g, b = px[x, y]
            px[x, y] = (max(0, min(255, r + n)),
                        max(0, min(255, g + n)),
                        max(0, min(255, b + n)))
    return img


def rounded_mask(size, radius):
    m = Image.new("L", (size, size), 0)
    ImageDraw.Draw(m).rounded_rectangle([0, 0, size - 1, size - 1], radius=radius, fill=255)
    return m


def draw_icon():
    img = draw_base()
    d = ImageDraw.Draw(img, "RGBA")

    cx = cy = S / 2
    R = S * 0.375            # 六边形外接圆半径

    # ---- 六边形：墨色粗边 + 铁锈红填充 ----
    outer = hexagon(cx, cy, R)
    # 投影（硬投影，不用模糊，和控制台的硬投影一致）
    d.polygon([(x + S * 0.012, y + S * 0.016) for x, y in outer], fill=(23, 19, 14, 70))
    d.polygon(outer, fill=RUST)
    # 六边形内渐变：上亮下深
    grad = Image.new("RGBA", (S, S), (0, 0, 0, 0))
    gd = ImageDraw.Draw(grad)
    for y in range(int(cy - R), int(cy + R)):
        t = (y - (cy - R)) / (2 * R)
        a = int(120 * t)
        gd.line([(0, y), (S, y)], fill=(RUST_DEEP[0], RUST_DEEP[1], RUST_DEEP[2], a))
    mask = Image.new("L", (S, S), 0)
    ImageDraw.Draw(mask).polygon(outer, fill=255)
    img.paste(Image.alpha_composite(img.convert("RGBA"), grad).convert("RGB"), (0, 0), mask)
    d = ImageDraw.Draw(img, "RGBA")

    # 墨色描边（粗细不均：靠线立住）
    d.line(outer + [outer[0]], fill=INK, width=int(S * 0.052), joint="curve")
    # 内侧细线，制造「压印」感
    inner = hexagon(cx, cy, R * 0.80)
    d.line(inner + [inner[0]], fill=(23, 19, 14, 90), width=int(S * 0.008))

    # ---- 三色品质条：竖排三段，居中 ----
    bar_w = R * 0.52
    bar_h = R * 0.155
    gap = R * 0.085
    total = bar_h * 3 + gap * 2
    x0 = cx - bar_w / 2
    y0 = cy - total / 2
    for i, col in enumerate((PINE, MUSTARD, PAPER_HI)):
        y = y0 + i * (bar_h + gap)
        d.rounded_rectangle([x0, y, x0 + bar_w, y + bar_h],
                            radius=bar_h * 0.22, fill=col,
                            outline=INK, width=int(S * 0.012))

    # ---- 圆角裁切 ----
    img = img.convert("RGBA")
    img.putalpha(rounded_mask(S, int(S * 0.21)))
    return img


def main():
    os.makedirs(OUT, exist_ok=True)
    big = draw_icon()

    for size in (16, 32, 48, 64, 128, 256):
        im = big.resize((size, size), Image.LANCZOS)
        im.save(os.path.join(OUT, f"icon-{size}.png"))
        print(f"  icon-{size}.png")

    big.resize((512, 512), Image.LANCZOS).save(os.path.join(OUT, "icon.png"))
    print("  icon.png (512)")

    # .ico 多尺寸
    ico_sizes = [(16, 16), (32, 32), (48, 48), (64, 64), (128, 128), (256, 256)]
    big.save(os.path.join(OUT, "icon.ico"), format="ICO", sizes=ico_sizes)
    print("  icon.ico")


if __name__ == "__main__":
    main()
