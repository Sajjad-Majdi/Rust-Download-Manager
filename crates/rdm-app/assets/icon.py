"""Draws the RDM icon: an R whose leg is an arrow. `python icon.py` writes the PNGs and rdm.ico here and the PNGs of the extension."""
import math
from pathlib import Path
from PIL import Image, ImageChops, ImageDraw

def hx(s): return tuple(int(s[i:i+2], 16) for i in (1, 3, 5))

def grad(n, a, b, stops):
    """Linear gradient from a to b (256 units), n pixels."""
    m = 128
    im = Image.new("RGB", (m, m)); px = im.load(); k = 256 / m
    dx, dy = b[0]-a[0], b[1]-a[1]; q = dx*dx+dy*dy
    for y in range(m):
        for x in range(m):
            t = min(1, max(0, ((x*k-a[0])*dx+(y*k-a[1])*dy)/q))
            for (o0, c0), (o1, c1) in zip(stops, stops[1:]):
                if t <= o1:
                    f = (t-o0)/(o1-o0); px[x, y] = tuple(round(u+(v-u)*f) for u, v in zip(hx(c0), hx(c1))); break
    return im.resize((n, n), Image.BICUBIC)

def stroke(n, pts, w):
    m = Image.new("L", (n, n)); d = ImageDraw.Draw(m); k = n/256
    p = [(x*k, y*k) for x, y in pts]; r = w*k/2
    for a, b in zip(p, p[1:]):
        l = math.hypot(b[0]-a[0], b[1]-a[1]) or 1; nx, ny = (b[1]-a[1])/l*r, -(b[0]-a[0])/l*r
        d.polygon([(a[0]+nx, a[1]+ny), (b[0]+nx, b[1]+ny), (b[0]-nx, b[1]-ny), (a[0]-nx, a[1]-ny)], fill=255)
    for x, y in p: d.ellipse([x-r, y-r, x+r, y+r], fill=255)
    return m

def join(*m):
    o = m[0]
    for x in m[1:]: o = ImageChops.lighter(o, x)
    return o

def icon(size, st):
    n = max(1024, size*4)//size*size
    small = size <= 24
    pad, rad = (4, 52) if small else (10, 58)
    k = n/256
    tile = Image.new("L", (n, n)); ImageDraw.Draw(tile).rounded_rectangle([pad*k, pad*k, n-pad*k, n-pad*k], rad*k, fill=255)
    # stem and bowl, then the leg that ends in an arrow head
    w = 32 if small else 27
    x, top, bot, r = (72, 58, 198, 40) if small else (78, 62, 196, 39)
    cx, tip, wing = x + 52, (196, bot) if small else (192, bot), 50 if small else 47
    arc = [(cx+r*math.sin(i/40*math.pi), top+r-r*math.cos(i/40*math.pi)) for i in range(41)]
    mark = join(
        stroke(n, [(x, bot), (x, top)]+arc+[(x, top+2*r)], w),
        stroke(n, [(cx, top+2*r), tip], w),
        stroke(n, [(tip[0], tip[1]-wing), tip, (tip[0]-wing, tip[1])], w))
    im = Image.new("RGBA", (n, n)); im.paste(grad(n, (30, 10), (220, 246), st["bg"]), (0, 0), tile)
    im.paste(grad(n, (128, 50), (128, 205), st["fg"]), (0, 0), mark)
    return im.resize((size, size), Image.LANCZOS)

STYLE = dict(bg=[(0, "#1FB3B8"), (1, "#0A5470")], fg=[(0, "#FFFFFF"), (1, "#E3FBF8")])

if __name__ == "__main__":
    here = Path(__file__).resolve().parent
    pics = {s: icon(s, STYLE) for s in (16, 20, 24, 32, 40, 48, 64, 128, 256)}
    for s in (16, 32, 48, 64, 128, 256):
        pics[s].save(here / f"icon-{s}.png", optimize=True)
    for s in (16, 32, 48, 128):
        pics[s].save(here.parents[2] / "extension" / "icons" / f"icon-{s}.png", optimize=True)
    pics[256].save(here / "rdm.ico", sizes=[(s, s) for s in pics], append_images=[p for s, p in pics.items() if s != 256])
