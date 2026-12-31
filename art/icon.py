"""Draws the app icon: a woven ball inside a ring of moving light. Usage: python icon.py BALL_DIR OUT.ico RAW_PREFIX PREVIEW.png"""
import sys, numpy as np
from PIL import Image
src, ico, tray, preview = sys.argv[1:5]
AMBER, CORAL, PINK, NIGHT = (np.array(c) / 255 for c in [(255, 178, 66), (255, 98, 72), (255, 62, 128), (17, 15, 24)])

def around(k):
    k = (k % 1) * 3; c = np.stack([AMBER, CORAL, PINK, AMBER]); i = k.astype(int); f = (k - i)[..., None]
    return c[i] * (1 - f) + c[i + 1] * f

def draw(size):
    small = size <= 48
    n = size * 4 if size > 100 else size * 8
    y, x = (np.mgrid[0:n, 0:n] + .5) / n * 2 - 1
    d, a = np.hypot(x, y), np.arctan2(y, x)
    # A rounded square of night
    box = np.maximum(np.abs(x), np.abs(y)); q = 5
    alpha = np.clip((.985 - (np.abs(x) ** q + np.abs(y) ** q) ** (1 / q)) * n / 2 + .5, 0, 1)
    rgb = NIGHT * (1 + .9 * np.clip(-y, 0, 1))[..., None]
    for i, (w, turn) in enumerate([(3, .4), (4, 1.9), (5, 3.1)]):
        wave = np.sin(a * w + turn + i * 2.1) * .6 + np.sin(a * (w - 1) - turn) * .4
        reach = (.68 if small else .66) + wave * (.035 if small else .062)
        t = d - reach
        thick = .13 if small else .055
        glow = np.exp(-(t / thick) ** 2) * (.50 if small else .40) + np.exp(-np.abs(t) / .13) * (.10 if small else .2)
        rgb = rgb + around(a / (2 * np.pi) + i / 6 + .58) * glow[..., None]
    rgb = np.clip(rgb, 0, 1)
    ball = .30 if small else .47
    if small:
        k = np.clip((ball - d) * n / 2 + .5, 0, 1)[..., None]
        rgb = rgb * (1 - k) + np.array([1, .97, .95]) * k
    else:
        m = int(n * ball * 1.105)  # the render leaves a margin around the ball
        load = lambda f: np.asarray(Image.open(f"{src}/ball-white-{f}.png").convert("RGBA").resize((m, m), Image.LANCZOS)) / 255
        b, l = load("base"), load("lit"); o = (n - m) // 2; s = np.s_[o:o + m, o:o + m]
        k = b[..., 3:]
        rgb[s] = rgb[s] * (1 - k) * (1 - .0) + np.clip(b[..., :3] * 1.05 + l[..., :3] * .9, 0, 1) * k
    im = Image.fromarray((np.dstack([rgb, alpha]) * 255).round().astype("u1"), "RGBA")
    return im.resize((size, size), Image.BOX)

sizes = [256, 128, 64, 48, 32, 24, 20, 16]
ims = [draw(s) for s in sizes]
ims[0].save(ico, append_images=ims[1:], sizes=[(s, s) for s in sizes], bitmap_format="bmp")
for i in (2, 4): open(f"{tray}-{sizes[i]}.rgba", "wb").write(ims[i].tobytes())
sheet = Image.new("RGBA", (620, 280), (38, 36, 44, 255)); x = 12
for i in ims: sheet.alpha_composite(i, (x, 12)); x += i.width + 10
sheet.save(preview)
