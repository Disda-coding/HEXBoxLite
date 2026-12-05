# 生成 HexLite 应用图标：墨底 + 铜金六边形线框 + 中心符文晶体
# 用法: python tools/make_icon.py
# 产出: src-tauri/icons/icon.png / icon-16..256.png / icon.ico
import math
import os
import random
from PIL import Image, ImageDraw

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
OUT = os.path.join(ROOT, "src-tauri", "icons")

# 墨与铜（深底，控制台「纸与墨」的暗面版本）
INK_BG    = (14, 12, 10)
INK_2     = (34, 29, 24)
COPPER_HI = (232, 178, 106)   # 高光
COPPER    = (196, 132, 62)
COPPER_LO = (122, 76, 32)
RUST      = (180, 56, 26)
PINE      = (78, 128, 88)
MUSTARD   = (206, 158, 46)
CREAM     = (243, 236, 220)

S = 1024


def hexagon(cx, cy, r, rot=30):
    return [(cx + r * math.cos(math.radians(60 * i + rot)),
             cy + r * math.sin(math.radians(60 * i + rot))) for i in range(6)]


def lerp(c1, c2, t):
    return tuple(round(a + (b - a) * t) for a, b in zip(c1, c2))


def draw_base():
    """墨底：中心微亮 + 细噪点"""
    img = Image.new("RGB", (S, S), INK_BG)
    px = img.load()
    rnd = random.Random(11)
    c = S / 2
    for y in range(S):
        for x in range(S):
            # 径向：中心 INK_2 → 边缘 INK_BG
            dist = math.hypot(x - c, y - c) / (S * 0.72)
            t = min(1.0, dist)
            col = lerp(INK_2, INK_BG, t)
            n = rnd.randint(-4, 4)
            px[x, y] = (max(0, col[0] + n), max(0, col[1] + n), max(0, col[2] + n))
    return img


def stroke_poly(d, pts, width, fill):
    """闭合折线描边"""
    d.line(pts + [pts[0]], fill=fill, width=width, joint="curve")


def draw_icon():
    img = draw_base()
    d = ImageDraw.Draw(img, "RGBA")
    cx = cy = S / 2
    R = S * 0.36

    # ---- 六边形：铜金渐变粗线框 ----
    outer = hexagon(cx, cy, R)
    # 外发光（铜色，模拟金属反光）
    for i in range(10, 0, -1):
        a = int(10 * (11 - i) / 10)
        stroke_poly(d, hexagon(cx, cy, R + i * 2.2), int(S * 0.05), (*COPPER_LO, a))

    # 线框：上亮下暗的铜金。整圈连续画，避免顶点处断口
    seg = outer + [outer[0]]
    steps = 60
    for k in range(steps):
        t0, t1 = k / steps, (k + 1) / steps
        # 沿周长取点（0..6 段）
        def at(t):
            f = t * 6
            i = int(f) % 6
            u = f - int(f)
            (x1, y1), (x2, y2) = seg[i], seg[i + 1]
            return (x1 + (x2 - x1) * u, y1 + (y2 - y1) * u)
        (ax, ay), (bx, by) = at(t0), at(t1)
        tt = ((ay + by) / 2 - (cy - R)) / (2 * R)
        col = lerp(COPPER_HI, COPPER_LO, min(1, max(0, tt)))
        d.line([(ax, ay), (bx, by)], fill=col, width=int(S * 0.058))
    # 顶点补圆：分段线的平头端点在转角会露楔形缺口，用同色圆点填掉
    hw = S * 0.058 / 2
    for vx, vy in outer:
        tt = (vy - (cy - R)) / (2 * R)
        col = lerp(COPPER_HI, COPPER_LO, min(1, max(0, tt)))
        d.ellipse([vx - hw, vy - hw, vx + hw, vy + hw], fill=col)
    # 线框内侧暗线，制造厚度
    stroke_poly(d, hexagon(cx, cy, R - S * 0.030), int(S * 0.010), (10, 8, 6, 200))

    # ---- 中心：符文晶体（竖长六边形，内部分三色面）----
    rc = R * 0.50
    gem = hexagon(cx, cy, rc, rot=90)   # 尖朝上
    # 晶体底：铜金竖向渐变
    gem_mask = Image.new("L", (S, S), 0)
    ImageDraw.Draw(gem_mask).polygon(gem, fill=255)
    gem_img = Image.new("RGB", (S, S), COPPER)
    gd = ImageDraw.Draw(gem_img)
    top, bot = cy - rc, cy + rc
    for y in range(int(top), int(bot) + 1):
        t = (y - top) / (bot - top)
        gd.line([(0, y), (S, y)], fill=lerp(COPPER_HI, COPPER_LO, t))
    img.paste(gem_img, (0, 0), gem_mask)
    d = ImageDraw.Draw(img, "RGBA")

    # 晶体切面：上半亮、下半暗的一道斜切
    d.polygon([gem[5], gem[0], gem[1], (cx, cy)], fill=(255, 236, 200, 70))
    d.polygon([gem[2], gem[3], gem[4], (cx, cy)], fill=(40, 22, 8, 90))
    # 三条品质刻线（绿/黄/米），压在晶体腰部
    lw = rc * 0.50
    for i, col in enumerate((PINE, MUSTARD, CREAM)):
        y = cy - rc * 0.26 + i * rc * 0.26
        d.rounded_rectangle([cx - lw / 2, y - rc * 0.07, cx + lw / 2, y + rc * 0.07],
                            radius=rc * 0.07, fill=col,
                            outline=(20, 16, 12, 255), width=int(S * 0.010))
    # 晶体墨色描边
    stroke_poly(d, gem, int(S * 0.030), (16, 13, 10))

    # ---- 圆角 ----
    img = img.convert("RGBA")
    m = Image.new("L", (S, S), 0)
    ImageDraw.Draw(m).rounded_rectangle([0, 0, S - 1, S - 1], radius=int(S * 0.215), fill=255)
    img.putalpha(m)
    return img


def main():
    os.makedirs(OUT, exist_ok=True)
    big = draw_icon()
    for size in (16, 32, 48, 64, 128, 256):
        big.resize((size, size), Image.LANCZOS).save(os.path.join(OUT, f"icon-{size}.png"))
        print(f"  icon-{size}.png")
    big.resize((512, 512), Image.LANCZOS).save(os.path.join(OUT, "icon.png"))
    print("  icon.png (512)")
    big.save(os.path.join(OUT, "icon.ico"), format="ICO",
             sizes=[(16, 16), (32, 32), (48, 48), (64, 64), (128, 128), (256, 256)])
    print("  icon.ico")


if __name__ == "__main__":
    main()
