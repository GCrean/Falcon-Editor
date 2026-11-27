"""Falcon Editor application icon: one drawing, written as SVG and as PNG / ICO / ICNS (needs Pillow; run: python generate_icon.py)."""
import os
from PIL import Image, ImageDraw, ImageFilter

OUT = os.path.dirname(os.path.abspath(__file__))
S = 1024


def chaikin(points, rounds=3, closed=True):
    pts = list(points)
    for _ in range(rounds):
        new = []
        n = len(pts)
        rng = range(n) if closed else range(n - 1)
        for i in rng:
            p, q = pts[i], pts[(i + 1) % n]
            new.append((0.75 * p[0] + 0.25 * q[0], 0.75 * p[1] + 0.25 * q[1]))
            new.append((0.25 * p[0] + 0.75 * q[0], 0.25 * p[1] + 0.75 * q[1]))
        pts = new
    return pts


def mirror(points):
    return [(S - x, y) for x, y in points]


# A falcon seen from the front with its wings swept back: wings, body, tail, head.
WING_L = [(496, 470), (400, 392), (290, 352), (170, 360), (92, 408), (176, 430), (128, 484), (238, 484), (200, 548),
          (318, 540), (296, 604), (410, 584), (470, 650)]
WING_R = mirror(WING_L)
TAIL = [(466, 640), (558, 640), (606, 812), (580, 880), (512, 846), (444, 880), (418, 812)]
BODY = [(512, 372), (580, 430), (594, 540), (568, 660), (512, 724), (456, 660), (430, 540), (444, 430)]
STRIPE_L = [(470, 450), (492, 450), (484, 520), (462, 540)]
STRIPE_R = mirror(STRIPE_L)
BEAK = [(494, 470), (530, 470), (512, 518)]
EYE_L = (478, 440, 11)
EYE_R = (546, 440, 11)
BELLY = [(512, 560), (552, 620), (512, 700), (472, 620)]
HEAD = BODY  # kept for the SVG writer below
FEATHERS = []
STRIPE = STRIPE_L
BROW = STRIPE_R
EYE = EYE_L

BG_TOP, BG_BOTTOM = (36, 56, 100), (10, 16, 32)
BODY_C = (234, 240, 252)
BODY_SHADE = (176, 192, 224)
STRIPE_C = (22, 32, 58)
BEAK_C = (244, 190, 78)


def svg_pts(points):
    return ' '.join(f'{x:.1f},{y:.1f}' for x, y in points)


SHAPES = [  # (points, colour, alpha)
    (WING_L, (200, 214, 242), 1.0), (WING_R, (200, 214, 242), 1.0),
    (TAIL, (176, 192, 224), 1.0),
    (BODY, (234, 240, 252), 1.0),
    (BELLY, (200, 214, 242), 0.9),
    (STRIPE_L, STRIPE_C, 1.0), (STRIPE_R, STRIPE_C, 1.0),
    (BEAK, BEAK_C, 1.0),
]


def write_svg(path):
    parts = [
        f'<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 {S} {S}" width="{S}" height="{S}">',
        '<defs><linearGradient id="bg" x1="0" y1="0" x2="0" y2="1">'
        f'<stop offset="0" stop-color="rgb{BG_TOP}"/><stop offset="1" stop-color="rgb{BG_BOTTOM}"/></linearGradient></defs>',
        f'<rect width="{S}" height="{S}" rx="230" fill="url(#bg)"/>',
    ]
    for pts, col, alpha in SHAPES:
        parts.append(f'<polygon points="{svg_pts(pts)}" fill="rgb{col}" fill-opacity="{alpha}"/>')
    for cx, cy, r in (EYE_L, EYE_R):
        parts.append(f'<circle cx="{cx}" cy="{cy}" r="{r}" fill="rgb(255,255,255)"/>')
    parts.append('</svg>')
    with open(path, 'w', encoding='utf-8', newline=chr(10)) as f:
        f.write(chr(10).join(parts) + chr(10))


def render(size=1024, scale=3):
    big = size * scale
    k = big / S
    img = Image.new('RGBA', (big, big), (0, 0, 0, 0))
    grad = Image.new('RGBA', (big, big))
    gd = ImageDraw.Draw(grad)
    for y in range(big):
        t = y / (big - 1)
        gd.line([(0, y), (big, y)], fill=tuple(int(a + (b - a) * t) for a, b in zip(BG_TOP, BG_BOTTOM)) + (255,))
    mask = Image.new('L', (big, big), 0)
    ImageDraw.Draw(mask).rounded_rectangle([0, 0, big - 1, big - 1], radius=int(230 * k), fill=255)
    img.paste(grad, (0, 0), mask)
    for pts, col, alpha in SHAPES:
        layer = Image.new('RGBA', (big, big), (0, 0, 0, 0))
        ImageDraw.Draw(layer).polygon([(x * k, y * k) for x, y in pts], fill=col + (int(255 * alpha),))
        img.alpha_composite(layer)
    d = ImageDraw.Draw(img)
    for cx, cy, r in (EYE_L, EYE_R):
        d.ellipse([(cx - r) * k, (cy - r) * k, (cx + r) * k, (cy + r) * k], fill=(255, 255, 255, 255))
    return img.resize((size, size), Image.LANCZOS)


if __name__ == '__main__':
    write_svg(os.path.join(OUT, 'icon.svg'))
    master = render(1024)
    master.save(os.path.join(OUT, 'icon-1024.png'))
    for n in (16, 24, 32, 48, 64, 128, 256, 512):
        master.resize((n, n), Image.LANCZOS).save(os.path.join(OUT, f'icon-{n}.png'))
    master.save(os.path.join(OUT, 'icon.ico'), format='ICO', sizes=[(16, 16), (24, 24), (32, 32), (48, 48), (64, 64), (128, 128), (256, 256)])
    master.save(os.path.join(OUT, 'icon.icns'), format='ICNS')
    print('written', sorted(os.listdir(OUT)))
