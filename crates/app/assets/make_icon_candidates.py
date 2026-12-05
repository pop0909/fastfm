# FastFM 圖示候選：深色圓角底＋亮色「隨手一撇」的 F
# 用法：python3 make_icon_candidates.py [輸出對照圖]
# 字型：Kaushan Script、Sedgwick Ave Display（SIL OFL 1.1，見 fonts/），候選 2 是自己用貝茲曲線模擬的筆刷
import math, random, sys, os
from PIL import Image, ImageDraw, ImageFont, ImageFilter, ImageChops

HERE = os.path.dirname(os.path.abspath(__file__))
SS = 4  # 超取樣

def lerp(a, b, t): return tuple(int(a[i] + (b[i] - a[i]) * t) for i in range(len(a)))

def base(S, top, bot, rim=None):
    """深色圓角方底（Win11 比例：圓角約 22%），上淺下深＋上緣細亮邊"""
    g = Image.new("RGBA", (S, S))
    gd = ImageDraw.Draw(g)
    for y in range(S):
        gd.line([(0, y), (S, y)], fill=lerp(top, bot, y / S) + (255,))
    m = Image.new("L", (S, S), 0)
    ImageDraw.Draw(m).rounded_rectangle([0, 0, S - 1, S - 1], int(S * 0.22), fill=255)
    out = Image.new("RGBA", (S, S), (0, 0, 0, 0))
    out.paste(g, (0, 0), m)
    if rim:
        r = Image.new("L", (S, S), 0)
        ImageDraw.Draw(r).rounded_rectangle([0, 0, S - 1, S - 1], int(S * 0.22), outline=255, width=max(1, S // 128))
        r = ImageChops.multiply(r, Image.linear_gradient("L").rotate(180).resize((S, S)).point(lambda v: max(0, v * 2 - 255)))
        out.paste(Image.new("RGBA", (S, S), rim + (255,)), (0, 0), ImageChops.multiply(r, m).point(lambda v: v // 7))
    return out, m

def gradient_fill(mask, c1, c2, angle=0):
    S = mask.size[0]
    g = Image.linear_gradient("L").resize((S, S)).rotate(angle)
    a = Image.new("RGBA", (S, S), c1 + (255,)); b = Image.new("RGBA", (S, S), c2 + (255,))
    fill = Image.composite(b, a, g)
    out = Image.new("RGBA", (S, S), (0, 0, 0, 0)); out.paste(fill, (0, 0), mask)
    return out

def glyph_mask(font, ch, S, box, bold=0, shift=(0, 0)):
    """把字形裁到外框後縮放進 box 比例（佔畫布的比例），回傳遮罩"""
    big = 1200
    ft = ImageFont.truetype(os.path.join(HERE, "fonts", font), big)
    c = Image.new("L", (big * 2, big * 2), 0)
    ImageDraw.Draw(c).text((big // 2, big // 3), ch, font=ft, fill=255, stroke_width=bold, stroke_fill=255)
    c = c.crop(c.getbbox())
    w, h = c.size
    k = min(S * box / w, S * box / h)
    c = c.resize((max(1, int(w * k)), max(1, int(h * k))), Image.LANCZOS)
    m = Image.new("L", (S, S), 0)
    m.paste(c, ((S - c.size[0]) // 2 + int(shift[0] * S), (S - c.size[1]) // 2 + int(shift[1] * S)))
    return m

def bez(p, n=200):
    """三次貝茲：p=[p0,p1,p2,p3]"""
    pts = []
    for i in range(n + 1):
        t = i / n; u = 1 - t
        pts.append((u**3*p[0][0]+3*u*u*t*p[1][0]+3*u*t*t*p[2][0]+t**3*p[3][0],
                    u**3*p[0][1]+3*u*u*t*p[1][1]+3*u*t*t*p[2][1]+t**3*p[3][1]))
    return pts

def brush(mask, pts, w0, w1, wpeak, S, dry=0.0, seed=1, nib=0.45, ang=-35):
    """沿路徑蓋斜握的扁筆：起筆壓下、收筆提起；dry＞0 尾端出現飛白"""
    rnd = random.Random(seed)
    d = ImageDraw.Draw(mask)
    n = len(pts)
    # 飛白：一組平行的細縫，尾段才露出
    gaps = [rnd.uniform(-0.42, 0.42) for _ in range(5)]
    ca, sa = math.cos(math.radians(ang)), math.sin(math.radians(ang))
    for i, (x, y) in enumerate(pts):
        t = i / (n - 1)
        w = (w0 + (wpeak - w0) * math.sin(min(t / 0.25, 1) * math.pi / 2)) if t < 0.25 else (wpeak + (w1 - wpeak) * ((t - 0.25) / 0.75) ** 1.4)
        w *= S
        # 扁筆：沿 ang 方向的長軸
        rx, ry = w, w * nib
        poly = []
        for k in range(16):
            a = k / 16 * 2 * math.pi
            px, py = rx * math.cos(a), ry * math.sin(a)
            poly.append((x * S + px * ca - py * sa, y * S + px * sa + py * ca))
        d.polygon(poly, fill=255)
    if dry > 0:
        # 尾端：沿筆刷方向擦出細縫
        er = ImageDraw.Draw(mask)
        for gi, g in enumerate(gaps):
            start = int(n * (1 - dry * rnd.uniform(0.35, 0.8)))
            for i in range(start, n - 1):
                x, y = pts[i]; x2, y2 = pts[i + 1]
                t = i / (n - 1)
                w = (wpeak + (w1 - wpeak) * ((t - 0.25) / 0.75) ** 1.4) * S
                off = g * w * 1.6
                ox, oy = -sa * off, ca * off
                er.line([(x * S + ox, y * S + oy), (x2 * S + ox, y2 * S + oy)], fill=0, width=max(1, int(S * 0.0045 * (0.3 + t))))
    return mask

def soft_shadow(mask, S, alpha=110, dy=0.02, blur=0.025):
    sh = Image.new("RGBA", (S, S), (0, 0, 0, 0))
    m = mask.point(lambda v: v * alpha // 255).filter(ImageFilter.GaussianBlur(S * blur))
    sh.paste(Image.new("RGBA", (S, S), (0, 0, 0, 255)), (0, int(S * dy)), m)
    return sh

# ───── 候選 1：Kaushan Script 的 F，青綠→天藍漸層，炭黑底，微光暈 ─────
def cand1(n):
    S = n * SS
    small = n <= 32
    img, clip = base(S, (40, 44, 54), (18, 20, 26), rim=(255, 255, 255))
    m = glyph_mask("KaushanScript-Regular.ttf", "F", S, (0.90 if n <= 16 else 0.82) if small else 0.70, bold=46 if n <= 16 else (26 if small else 0), shift=(0.01, 0.0))
    glow = Image.new("RGBA", (S, S), (0, 0, 0, 0))
    glow.paste(Image.new("RGBA", (S, S), (40, 230, 200, 255)), (0, 0), m.filter(ImageFilter.GaussianBlur(S * 0.05)).point(lambda v: v * 0.45))
    img = Image.alpha_composite(img, Image.composite(glow, Image.new("RGBA", (S, S), (0, 0, 0, 0)), clip))
    img = Image.alpha_composite(img, soft_shadow(m, S))
    img = Image.alpha_composite(img, gradient_fill(m, (90, 255, 200), (40, 170, 255), angle=45))
    return img.resize((n, n), Image.LANCZOS)

# ───── 候選 2：自己畫的扁筆一撇，橘→琥珀，尾端飛白，深藍黑底 ─────
F2_STEM = [(0.47, 0.20), (0.44, 0.42), (0.38, 0.62), (0.29, 0.83)]   # 由上往左下甩
F2_TOP = [(0.25, 0.30), (0.42, 0.20), (0.62, 0.16), (0.80, 0.19)]    # 頂橫：左低右高再收
F2_MID = [(0.36, 0.53), (0.46, 0.49), (0.56, 0.47), (0.66, 0.48)]    # 中橫：短促
def cand2(n):
    S = n * SS
    small = n <= 32
    img, clip = base(S, (30, 34, 52), (12, 14, 24), rim=(255, 255, 255))
    m = Image.new("L", (S, S), 0)
    k = 1.6 if n <= 16 else (1.3 if small else 1.12)  # 小尺寸加粗
    dry = 0 if small else 0.55
    brush(m, bez(F2_TOP), 0.024 * k, 0.016 * k, 0.052 * k, S, dry=dry, seed=3)
    brush(m, bez(F2_STEM), 0.034 * k, 0.018 * k, 0.066 * k, S, dry=dry, seed=7)
    brush(m, bez(F2_MID), 0.026 * k, 0.016 * k, 0.046 * k, S, dry=dry * 0.5, seed=11)
    # 起筆的墨點（手感）
    if not small:
        dd = ImageDraw.Draw(m); r = 0.012 * S
        dd.ellipse([0.83 * S - r, 0.17 * S - r, 0.83 * S + r, 0.17 * S + r], fill=255)
    m = ImageChops.multiply(m, clip)
    img = Image.alpha_composite(img, soft_shadow(m, S, alpha=140))
    img = Image.alpha_composite(img, gradient_fill(m, (255, 196, 70), (255, 104, 52), angle=-30))
    return img.resize((n, n), Image.LANCZOS)

# ───── 候選 3：Sedgwick Ave（麥克筆塗鴉）的 F，暖白，紫黑底＋桃紅一抹底線 ─────
def cand3(n):
    S = n * SS
    small = n <= 32
    img, clip = base(S, (46, 34, 64), (20, 14, 30), rim=(255, 255, 255))
    if not small:
        sw = Image.new("L", (S, S), 0)
        brush(sw, bez([(0.18, 0.84), (0.38, 0.80), (0.60, 0.75), (0.84, 0.69)]), 0.026, 0.010, 0.044, S, dry=0.45, seed=5, ang=-12)
        img = Image.alpha_composite(img, gradient_fill(ImageChops.multiply(sw, clip), (255, 70, 150), (170, 90, 255)))
    m = glyph_mask("SedgwickAveDisplay-Regular.ttf", "F", S, 0.78 if small else 0.62, bold=36 if n <= 16 else (18 if small else 0), shift=(0.02, -0.04 if not small else 0))
    img = Image.alpha_composite(img, soft_shadow(m, S, alpha=150))
    img = Image.alpha_composite(img, gradient_fill(m, (255, 252, 244), (232, 222, 255), angle=90))
    return img.resize((n, n), Image.LANCZOS)

CANDS = [("1", cand1), ("2", cand2), ("3", cand3)]
SIZES = [256, 48, 32, 16]

def sheet(path):
    pad = 24
    row_h = 256 + 2 * pad
    W = 120 + len(SIZES) * 0 + 256 + 48 + 32 + 16 + pad * 6
    W = 90 + 2 * (256 + 48 + 32 + 16 + pad * 5)
    H = 60 + len(CANDS) * row_h
    out = Image.new("RGBA", (W, H), (250, 250, 250, 255))
    d = ImageDraw.Draw(out)
    lab = ImageFont.truetype("/usr/share/fonts/opentype/noto/NotoSansCJK-Bold.ttc", 36) if os.path.exists("/usr/share/fonts/opentype/noto/NotoSansCJK-Bold.ttc") else ImageFont.load_default()
    small = ImageFont.truetype("/usr/share/fonts/opentype/noto/NotoSansCJK-Regular.ttc", 18) if os.path.exists("/usr/share/fonts/opentype/noto/NotoSansCJK-Regular.ttc") else ImageFont.load_default()
    half = (W - 90) // 2
    d.rectangle([90, 0, 90 + half, H], fill=(32, 32, 36, 255))   # 深色背景
    d.rectangle([90 + half, 0, W, H], fill=(243, 243, 243, 255))  # 淺色背景（Win11 淺色）
    d.text((90 + 16, 18), "深色背景", font=small, fill=(220, 220, 220))
    d.text((90 + half + 16, 18), "淺色背景", font=small, fill=(60, 60, 60))
    for r, (name, fn) in enumerate(CANDS):
        y0 = 60 + r * row_h
        d.text((30, y0 + row_h // 2 - 24), name, font=lab, fill=(30, 30, 30))
        imgs = {s: fn(s) for s in SIZES}
        for side in range(2):
            x = 90 + side * half + pad
            for s in SIZES:
                out.alpha_composite(imgs[s], (x, y0 + pad + (256 - s) // 2))
                x += s + pad
    out.save(path)

if __name__ == "__main__":
    sheet(sys.argv[1] if len(sys.argv) > 1 else "icon-candidates.png")
