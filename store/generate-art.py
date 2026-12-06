#!/usr/bin/env python3
"""Generate full-bleed Store icon (512x512) and 16:9 key art cover (1920x1080)."""

from __future__ import annotations

import math
from pathlib import Path
from PIL import Image, ImageChops, ImageDraw, ImageFilter, ImageFont

STORE = Path(__file__).resolve().parent
APP = STORE.parent


def find_font(size: int) -> ImageFont.FreeTypeFont | ImageFont.ImageFont:
    candidates = [
        APP.parents[1] / "launcher/fonts/SpaceGrotesk-Bold.ttf",
        Path("/usr/share/fonts/truetype/dejavu/DejaVuSans-Bold.ttf"),
        Path("/usr/share/fonts/truetype/liberation/LiberationSans-Bold.ttf"),
    ]
    for path in candidates:
        if path.is_file():
            return ImageFont.truetype(str(path), size=size)
    return ImageFont.load_default()


def lerp(a: float, b: float, t: float) -> float:
    return a + (b - a) * t


def lerp_rgb(c1: tuple[int, int, int], c2: tuple[int, int, int], t: float) -> tuple[int, int, int]:
    t = max(0.0, min(1.0, t))
    return (
        int(round(lerp(c1[0], c2[0], t))),
        int(round(lerp(c1[1], c2[1], t))),
        int(round(lerp(c1[2], c2[2], t))),
    )


def radial_glow(
    size: tuple[int, int],
    center: tuple[float, float],
    radius: float,
    color: tuple[int, int, int],
    peak_alpha: int,
) -> Image.Image:
    w, h = size
    sw, sh = max(2, w // 4), max(2, h // 4)
    cx, cy = center[0] / 4.0, center[1] / 4.0
    rad = max(1.0, radius / 4.0)
    img = Image.new("RGBA", (sw, sh), (0, 0, 0, 0))
    px = img.load()
    r, g, b = color
    for y in range(sh):
        dy = (y - cy) / rad
        dy2 = dy * dy
        for x in range(sw):
            dx = (x - cx) / rad
            d = math.sqrt(dx * dx + dy2)
            if d < 1.0:
                falloff = (1.0 - d) ** 2.2
                px[x, y] = (r, g, b, int(peak_alpha * falloff))
    return img.resize((w, h), Image.Resampling.BICUBIC)


def linear_gradient_bg(
    size: tuple[int, int],
    top_left: tuple[int, int, int],
    mid: tuple[int, int, int],
    bottom_right: tuple[int, int, int],
) -> Image.Image:
    w, h = size
    sw, sh = max(2, w // 4), max(2, h // 4)
    img = Image.new("RGBA", (sw, sh))
    px = img.load()
    for y in range(sh):
        ny = y / max(1, sh - 1)
        for x in range(sw):
            nx = x / max(1, sw - 1)
            t = 0.48 * nx + 0.52 * ny
            if t < 0.5:
                c = lerp_rgb(top_left, mid, t * 2.0)
            else:
                c = lerp_rgb(mid, bottom_right, (t - 0.5) * 2.0)
            px[x, y] = (*c, 255)
    return img.resize((w, h), Image.Resampling.BICUBIC)


def draw_rounded_triangle(
    draw: ImageDraw.ImageDraw,
    cx: float,
    cy: float,
    radius: float,
    corner_r: float,
    fill: tuple[int, int, int, int],
) -> None:
    angles = [0.0, 2.0 * math.pi / 3.0, 4.0 * math.pi / 3.0]
    pts = [(cx + radius * math.cos(a), cy + radius * math.sin(a)) for a in angles]
    inset = []
    for i in range(3):
        p0 = pts[i]
        p_prev = pts[(i - 1) % 3]
        p_next = pts[(i + 1) % 3]
        v1 = (p_prev[0] - p0[0], p_prev[1] - p0[1])
        v2 = (p_next[0] - p0[0], p_next[1] - p0[1])
        l1 = math.hypot(*v1)
        l2 = math.hypot(*v2)
        u1 = (v1[0] / l1, v1[1] / l1)
        u2 = (v2[0] / l2, v2[1] / l2)
        bx = u1[0] + u2[0]
        by = u1[1] + u2[1]
        bl = math.hypot(bx, by)
        cc = (p0[0] + bx / bl * (2.0 * corner_r), p0[1] + by / bl * (2.0 * corner_r))
        d_tan = corner_r * math.sqrt(3.0)
        t1 = (p0[0] + u1[0] * d_tan, p0[1] + u1[1] * d_tan)
        t2 = (p0[0] + u2[0] * d_tan, p0[1] + u2[1] * d_tan)
        inset.append((cc, t1, t2))
    poly = []
    for cc, t1, t2 in inset:
        poly.extend([t1, t2])
    draw.polygon(poly, fill=fill)
    for cc, _, _ in inset:
        draw.ellipse(
            [cc[0] - corner_r, cc[1] - corner_r, cc[0] + corner_r, cc[1] + corner_r],
            fill=fill,
        )


def draw_emblem(
    canvas: Image.Image,
    cx: float,
    cy: float,
    scale: float,
    show_stand: bool = True,
) -> None:
    """Draw the signature LibreTV cinema-screen + cloud-arc + play-prism emblem."""
    w, h = canvas.size
    shadow = Image.new("RGBA", (w, h), (0, 0, 0, 0))
    sd = ImageDraw.Draw(shadow)
    sw = 250 * scale
    sh = 192 * scale
    sx0, sy0 = cx - sw / 2, cy - sh / 2 + 16 * scale
    sx1, sy1 = cx + sw / 2, cy + sh / 2 + 16 * scale
    sd.rounded_rectangle(
        [sx0, sy0 + 18 * scale, sx1, sy1 + 18 * scale],
        radius=44 * scale,
        fill=(4, 10, 26, 175),
    )
    shadow = shadow.filter(ImageFilter.GaussianBlur(radius=max(1.0, 24 * scale)))
    canvas.alpha_composite(shadow)

    cloud_layer = Image.new("RGBA", (w, h), (0, 0, 0, 0))
    cd = ImageDraw.Draw(cloud_layer)
    cloud_cy = sy0 + 8 * scale
    puffs = [
        (cx - 52 * scale, cloud_cy + 8 * scale, 40 * scale),
        (cx - 4 * scale, cloud_cy - 20 * scale, 58 * scale),
        (cx + 48 * scale, cloud_cy + 4 * scale, 44 * scale),
    ]
    for px, py, pr in puffs:
        cd.ellipse([px - pr, py - pr, px + pr, py + pr], fill=(92, 208, 255, 255))
    cd.rounded_rectangle(
        [cx - 92 * scale, cloud_cy - 4 * scale, cx + 92 * scale, cloud_cy + 48 * scale],
        radius=22 * scale,
        fill=(92, 208, 255, 255),
    )
    cloud_hi = Image.new("RGBA", (w, h), (0, 0, 0, 0))
    chd = ImageDraw.Draw(cloud_hi)
    for px, py, pr in puffs:
        chd.ellipse(
            [px - pr * 0.78, py - pr * 0.82, px + pr * 0.78, py + pr * 0.45],
            fill=(178, 236, 255, 85),
        )
    cloud_mask = cloud_layer.split()[3]
    cloud_layer.paste(Image.alpha_composite(cloud_layer, cloud_hi), (0, 0), cloud_mask)
    canvas.alpha_composite(cloud_layer)

    frame = Image.new("RGBA", (w, h), (0, 0, 0, 0))
    fd = ImageDraw.Draw(frame)
    border_w = max(2, int(round(14 * scale)))
    fd.rounded_rectangle(
        [sx0, sy0, sx1, sy1],
        radius=44 * scale,
        fill=(11, 24, 54, 255),
        outline=(78, 204, 255, 255),
        width=border_w,
    )
    inner_pad = 15 * scale
    ix0, iy0, ix1, iy1 = sx0 + inner_pad, sy0 + inner_pad, sx1 - inner_pad, sy1 - inner_pad
    fd.rounded_rectangle(
        [ix0, iy0, ix1, iy1],
        radius=31 * scale,
        fill=(16, 36, 78, 255),
    )
    sheen = Image.new("RGBA", (w, h), (0, 0, 0, 0))
    shd = ImageDraw.Draw(sheen)
    shd.polygon(
        [
            (ix0, iy0),
            (ix0 + (ix1 - ix0) * 0.72, iy0),
            (ix0 + (ix1 - ix0) * 0.34, iy1),
            (ix0, iy1),
        ],
        fill=(84, 198, 255, 42),
    )
    mask = Image.new("L", (w, h), 0)
    ImageDraw.Draw(mask).rounded_rectangle([ix0, iy0, ix1, iy1], radius=31 * scale, fill=255)
    frame.paste(Image.alpha_composite(frame, sheen), (0, 0), mask)
    canvas.alpha_composite(frame)

    play_cx = cx + 8 * scale
    play_cy = (sy0 + sy1) / 2.0
    glow = Image.new("RGBA", (w, h), (0, 0, 0, 0))
    draw_rounded_triangle(
        ImageDraw.Draw(glow),
        play_cx,
        play_cy,
        radius=66 * scale,
        corner_r=11 * scale,
        fill=(52, 182, 255, 190),
    )
    glow = glow.filter(ImageFilter.GaussianBlur(radius=max(1.0, 14 * scale)))
    canvas.alpha_composite(glow)

    play_layer = Image.new("RGBA", (w, h), (0, 0, 0, 0))
    draw_rounded_triangle(
        ImageDraw.Draw(play_layer),
        play_cx,
        play_cy,
        radius=58 * scale,
        corner_r=10 * scale,
        fill=(248, 252, 255, 255),
    )
    canvas.alpha_composite(play_layer)

    if show_stand:
        accent = Image.new("RGBA", (w, h), (0, 0, 0, 0))
        ad = ImageDraw.Draw(accent)
        bar_w = 88 * scale
        bar_h = 11 * scale
        bar_y = sy1 + 22 * scale
        ad.rounded_rectangle(
            [cx - bar_w / 2, bar_y, cx + bar_w / 2, bar_y + bar_h],
            radius=bar_h / 2,
            fill=(255, 186, 73, 245),
        )
        canvas.alpha_composite(accent)


def build_icon() -> Image.Image:
    size = (1024, 1024)
    bg = linear_gradient_bg(size, (16, 42, 96), (11, 24, 58), (8, 16, 38))
    bg.alpha_composite(radial_glow(size, (512, 430), 560, (52, 182, 255), 140))
    bg.alpha_composite(radial_glow(size, (180, 140), 420, (56, 150, 255), 85))
    bg.alpha_composite(radial_glow(size, (870, 880), 420, (255, 174, 66), 55))

    beams = Image.new("RGBA", size, (0, 0, 0, 0))
    bd = ImageDraw.Draw(beams)
    bd.polygon([(0, 0), (420, 0), (140, 1024), (0, 1024)], fill=(86, 196, 255, 20))
    bd.polygon([(680, 0), (1024, 0), (1024, 1024), (820, 1024)], fill=(255, 190, 90, 14))
    bd.ellipse([112, 112, 912, 912], outline=(110, 210, 255, 34), width=5)
    bg.alpha_composite(beams)

    draw_emblem(bg, cx=512.0, cy=516.0, scale=2.25)
    return bg.convert("RGB").resize((512, 512), Image.Resampling.LANCZOS)


def make_stylized_poster(
    width: int,
    height: int,
    palette: tuple[tuple[int, int, int], tuple[int, int, int], tuple[int, int, int]],
    motif: int,
) -> Image.Image:
    """Create a rich, text-free stylized movie poster card for the background wall."""
    c_top, c_bot, c_acc = palette
    card = linear_gradient_bg((width, height), c_top, lerp_rgb(c_top, c_bot, 0.5), c_bot)
    d = ImageDraw.Draw(card)
    if motif == 0:
        d.ellipse([width * 0.56, height * 0.14, width * 0.86, height * 0.14 + width * 0.30], fill=(*c_acc, 220))
        d.polygon([(0, height), (width * 0.38, height * 0.52), (width * 0.76, height)], fill=(12, 18, 36, 205))
        d.polygon([(width * 0.30, height), (width * 0.72, height * 0.44), (width, height)], fill=(8, 12, 24, 235))
    elif motif == 1:
        d.ellipse([width * 0.16, height * 0.22, width * 0.84, height * 0.22 + width * 0.68], fill=(*c_acc, 165))
        bars = [(0.06, 0.50, 0.20), (0.24, 0.38, 0.40), (0.44, 0.46, 0.58), (0.62, 0.34, 0.78), (0.81, 0.52, 0.95)]
        for x0, y0, x1 in bars:
            d.rectangle([width * x0, height * y0, width * x1, height], fill=(10, 14, 28, 225))
    elif motif == 2:
        d.polygon([(width * 0.1, 0), (width * 0.32, 0), (width * 0.78, height), (width * 0.38, height)], fill=(*c_acc, 95))
        d.polygon([(width * 0.75, 0), (width * 0.94, 0), (width * 0.55, height), (width * 0.18, height)], fill=(255, 255, 255, 55))
        d.ellipse([width * 0.34, height * 0.36, width * 0.66, height * 0.36 + width * 0.32], fill=(255, 245, 230, 210))
        d.rectangle([0, height * 0.76, width, height], fill=(9, 13, 26, 230))
    else:
        d.ellipse([width * 0.12, height * 0.18, width * 0.88, height * 0.18 + width * 0.76], outline=(*c_acc, 190), width=6)
        d.ellipse([width * 0.26, height * 0.32, width * 0.74, height * 0.32 + width * 0.48], fill=(*c_acc, 215))
        d.chord([0, height * 0.62, width, height * 1.25], 180, 360, fill=(10, 16, 32, 235))

    d.rounded_rectangle(
        [width * 0.68, height * 0.06, width * 0.92, height * 0.14],
        radius=height * 0.04,
        fill=(8, 14, 28, 180),
    )
    d.rounded_rectangle(
        [width * 0.72, height * 0.088, width * 0.88, height * 0.112],
        radius=4,
        fill=(255, 196, 76, 235),
    )
    mask = Image.new("L", (width, height), 0)
    ImageDraw.Draw(mask).rounded_rectangle([0, 0, width - 1, height - 1], radius=22, fill=255)
    rounded = Image.new("RGBA", (width, height), (0, 0, 0, 0))
    rounded.paste(card, (0, 0), mask)
    ImageDraw.Draw(rounded).rounded_rectangle(
        [1, 1, width - 2, height - 2],
        radius=22,
        outline=(255, 255, 255, 72),
        width=3,
    )
    return rounded


def build_cover() -> Image.Image:
    w, h = 1920, 1080
    bg = linear_gradient_bg((w, h), (10, 22, 52), (12, 30, 72), (7, 15, 36))
    bg.alpha_composite(radial_glow((w, h), (960, 480), 920, (44, 164, 255), 145))
    bg.alpha_composite(radial_glow((w, h), (310, 260), 620, (42, 130, 255), 80))
    bg.alpha_composite(radial_glow((w, h), (1640, 820), 660, (255, 166, 62), 68))

    palettes = [
        ((226, 78, 92), (82, 20, 56), (255, 198, 92)),
        ((34, 146, 214), (16, 42, 92), (124, 234, 255)),
        ((232, 128, 44), (92, 34, 28), (255, 224, 120)),
        ((54, 176, 138), (16, 56, 64), (146, 248, 214)),
        ((152, 82, 228), (44, 22, 88), (244, 150, 255)),
        ((64, 118, 236), (18, 34, 84), (118, 214, 255)),
        ((216, 64, 132), (68, 18, 62), (255, 178, 124)),
        ((40, 156, 174), (14, 46, 74), (168, 244, 255)),
    ]
    wall = Image.new("RGBA", (w, h), (0, 0, 0, 0))
    left_slots = [
        (-40, -50, 240, 330, -8, 0, 0),
        (220, 30, 240, 330, -8, 1, 1),
        (-20, 330, 240, 330, -8, 2, 2),
        (240, 410, 240, 330, -8, 3, 3),
        (10, 710, 240, 330, -8, 4, 0),
        (270, 790, 240, 330, -8, 5, 2),
    ]
    right_slots = [
        (1460, 30, 240, 330, 8, 5, 2),
        (1720, -50, 240, 330, 8, 6, 3),
        (1440, 410, 240, 330, 8, 7, 1),
        (1700, 330, 240, 330, 8, 2, 0),
        (1410, 790, 240, 330, 8, 0, 3),
        (1670, 710, 240, 330, 8, 4, 1),
    ]
    for x, y, pw, ph, angle, pal_idx, motif in left_slots + right_slots:
        card = make_stylized_poster(pw, ph, palettes[pal_idx], motif)
        rotated = card.rotate(angle, resample=Image.Resampling.BICUBIC, expand=True)
        wall.alpha_composite(rotated, (x, y))

    wall_soft = wall.filter(ImageFilter.GaussianBlur(radius=1.2))
    wall_alpha = wall_soft.split()[3]
    dimmed_alpha = wall_alpha.point(lambda a: int(a * 0.72))
    wall_soft.putalpha(dimmed_alpha)
    bg.alpha_composite(wall_soft)

    center_scrim = radial_glow((w, h), (960, 540), 760, (8, 18, 44), 230)
    bg.alpha_composite(center_scrim)
    bg.alpha_composite(radial_glow((w, h), (960, 420), 540, (52, 182, 255), 115))
    bg.alpha_composite(radial_glow((w, h), (960, 730), 420, (255, 182, 72), 42))

    lines = Image.new("RGBA", (w, h), (0, 0, 0, 0))
    ld = ImageDraw.Draw(lines)
    ld.line([(650, 822), (1270, 822)], fill=(84, 202, 255, 110), width=3)
    ld.rounded_rectangle([880, 816, 1040, 828], radius=6, fill=(255, 190, 78, 245))
    bg.alpha_composite(lines)

    draw_emblem(bg, cx=960.0, cy=408.0, scale=1.54, show_stand=False)

    title = "LibreTV"
    font = find_font(156)
    text_layer = Image.new("RGBA", (w, h), (0, 0, 0, 0))
    td = ImageDraw.Draw(text_layer)
    bbox = td.textbbox((0, 0), title, font=font)
    tw, th = bbox[2] - bbox[0], bbox[3] - bbox[1]
    tx = (w - tw) / 2.0 - bbox[0]
    ty = 626.0 - bbox[1]

    title_glow = Image.new("RGBA", (w, h), (0, 0, 0, 0))
    ImageDraw.Draw(title_glow).text((tx, ty + 4), title, font=font, fill=(52, 182, 255, 165))
    title_glow = title_glow.filter(ImageFilter.GaussianBlur(radius=18))
    bg.alpha_composite(title_glow)

    td.text((tx, ty + 6), title, font=font, fill=(5, 12, 28, 210))
    td.text((tx, ty), title, font=font, fill=(248, 252, 255, 255))
    bg.alpha_composite(text_layer)

    return bg.convert("RGB")


def main() -> None:
    STORE.mkdir(parents=True, exist_ok=True)
    icon = build_icon()
    icon_path = STORE / "icon.png"
    icon.save(icon_path, format="PNG", optimize=True)
    print(f"Wrote {icon_path} ({icon.size[0]}x{icon.size[1]}, mode={icon.mode})")

    cover = build_cover()
    cover_path = STORE / "cover.png"
    cover.save(cover_path, format="PNG", optimize=True)
    print(f"Wrote {cover_path} ({cover.size[0]}x{cover.size[1]}, mode={cover.mode})")


if __name__ == "__main__":
    main()
