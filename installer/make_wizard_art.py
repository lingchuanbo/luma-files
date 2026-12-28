"""Renders the LumaFiles installer artwork into installer/assets.

The palette follows the app's own theme (crates/nohrs-ui/src/theme.rs):
graphite surfaces with a warm amber accent in dark mode, a pale blue-grey
surface with deep amber in light mode. Run from anywhere:

    python installer/make_wizard_art.py

Requires Pillow and numpy, plus Segoe UI and Microsoft YaHei on Windows.
The Inno Setup script picks the PNGs up by name; nothing here is embedded in
the app itself.
"""
from __future__ import annotations

import math
from pathlib import Path

import numpy as np
from PIL import Image, ImageDraw, ImageFilter, ImageFont

HERE = Path(__file__).resolve().parent
ASSETS = HERE / "assets"
APP_ICON = HERE.parent / "assets" / "icon" / "prime-files.png"
FONTS = Path(r"C:\Windows\Fonts")

AMBER = (231, 180, 109)
AMBER_LIGHT = (240, 200, 141)
INK = (25, 29, 36)

# Logical wizard size at 100% DPI; the background is rendered at 2x.
W, H = 596, 432
SCALE = 2


def font(name: str, size: int) -> ImageFont.FreeTypeFont:
    return ImageFont.truetype(str(FONTS / name), size)


def hex_rgb(value: str) -> tuple[int, int, int]:
    value = value.lstrip("#")
    return tuple(int(value[i : i + 2], 16) for i in (0, 2, 4))  # type: ignore[return-value]


def smoothstep(edge0: float, edge1: float, x: np.ndarray) -> np.ndarray:
    t = np.clip((x - edge0) / (edge1 - edge0), 0.0, 1.0)
    return t * t * (3.0 - 2.0 * t)


def make_background(dark: bool) -> Image.Image:
    """A calm gradient with a soft amber glow behind the welcome hero."""
    w, h = W * SCALE, H * SCALE
    y, x = np.mgrid[0:h, 0:w].astype(np.float32)
    xn, yn = x / w, y / h

    if dark:
        top = np.array(hex_rgb("#10161F"), dtype=np.float32)
        bottom = np.array(hex_rgb("#0C1118"), dtype=np.float32)
        canvas = top * (1 - yn[..., None]) + bottom * yn[..., None]
    else:
        top = np.array(hex_rgb("#F4F7FA"), dtype=np.float32)
        bottom = np.array(hex_rgb("#E8EEF5"), dtype=np.float32)
        canvas = top * (1 - yn[..., None]) + bottom * yn[..., None]

    # Warm glow centred behind the logo on the welcome page.
    cx, cy = w * 0.5, h * (92 / H)
    dist = np.sqrt(((x - cx) / (w * 0.52)) ** 2 + ((y - cy) / (h * 0.62)) ** 2)
    glow = np.clip(1.0 - dist, 0.0, 1.0) ** 2.2
    amber_strength = 0.20 if dark else 0.34
    target = np.array(AMBER, dtype=np.float32)
    canvas = canvas * (1 - (glow * amber_strength)[..., None]) + target * (glow * amber_strength)[..., None]

    # A cooler counter-glow in the lower right keeps the canvas from feeling flat.
    cx2, cy2 = w * 0.94, h * 0.98
    dist2 = np.sqrt(((x - cx2) / (w * 0.62)) ** 2 + ((y - cy2) / (h * 0.55)) ** 2)
    glow2 = np.clip(1.0 - dist2, 0.0, 1.0) ** 2.0
    if dark:
        cool = np.array((62, 96, 130), dtype=np.float32)
        strength2 = 0.20
    else:
        cool = np.array((228, 236, 245), dtype=np.float32)
        strength2 = 0.85
    canvas = canvas * (1 - (glow2 * strength2)[..., None]) + cool * (glow2 * strength2)[..., None]

    image = Image.fromarray(np.clip(canvas, 0, 255).astype(np.uint8), "RGB").convert("RGBA")

    # A barely-there dot grid adds texture without competing with text.
    dots = Image.new("RGBA", (w, h), (0, 0, 0, 0))
    draw = ImageDraw.Draw(dots)
    alpha = 15 if dark else 14
    colour = (255, 255, 255, alpha) if dark else (34, 45, 61, alpha)
    step = 24 * SCALE
    for yy in range(0, h, step):
        for xx in range(0, w, step):
            draw.ellipse((xx - 1, yy - 1, xx + 1, yy + 1), fill=colour)
    image = Image.alpha_composite(image, dots)
    return image


def rounded_mask(size: int, radius: int) -> Image.Image:
    big = 4
    mask = Image.new("L", (size * big, size * big), 0)
    ImageDraw.Draw(mask).rounded_rectangle(
        (0, 0, size * big - 1, size * big - 1), radius=radius * big, fill=255
    )
    return mask.resize((size, size), Image.Resampling.LANCZOS)


def make_app_tile(size: int) -> Image.Image:
    """The folder mark on a warm graphite squircle: used as logo and small icon."""
    big = 4
    s = size * big
    radius = int(s * 0.26)

    # Vertical tile gradient.
    y = np.linspace(0, 1, s, dtype=np.float32)[:, None, None]
    top = np.array(hex_rgb("#2B3442"), dtype=np.float32)
    bottom = np.array(hex_rgb("#141A22"), dtype=np.float32)
    tile_rgb = np.broadcast_to(top * (1 - y) + bottom * y, (s, s, 3)).astype(np.uint8)
    tile = Image.fromarray(tile_rgb, "RGB").convert("RGBA")

    # Inner warm glow under the folder.
    yy, xx = np.mgrid[0:s, 0:s].astype(np.float32)
    dist = np.sqrt((xx - s * 0.5) ** 2 + (yy - s * 0.52) ** 2) / (s * 0.55)
    glow = np.clip(1.0 - dist, 0, 1) ** 2.2
    glow_rgba = np.zeros((s, s, 4), dtype=np.uint8)
    glow_rgba[..., :3] = AMBER
    glow_rgba[..., 3] = np.clip(glow * 0.34 * 255, 0, 255).astype(np.uint8)
    tile = Image.alpha_composite(tile, Image.fromarray(glow_rgba, "RGBA"))

    mask = rounded_mask(s, radius)
    tile.putalpha(mask)

    # Hairline inner highlight along the top edge.
    rim = Image.new("RGBA", (s, s), (0, 0, 0, 0))
    rim_draw = ImageDraw.Draw(rim)
    rim_draw.rounded_rectangle((2, 2, s - 3, s - 3), radius=radius - 2, outline=(255, 255, 255, 30), width=3)
    rim.putalpha(Image.composite(rim.getchannel("A"), Image.new("L", (s, s), 0), mask))
    tile = Image.alpha_composite(tile, rim)

    # The amber folder mark, with a soft shadow so it lifts off the tile.
    icon = Image.open(APP_ICON).convert("RGBA")
    bbox = icon.getbbox()
    if bbox:
        icon = icon.crop(bbox)
    target_w = int(s * 0.66)
    target_h = int(icon.height * target_w / icon.width)
    icon = icon.resize((target_w, target_h), Image.Resampling.LANCZOS)
    ix = (s - target_w) // 2
    iy = (s - target_h) // 2 + int(s * 0.015)

    shadow = Image.new("RGBA", (s, s), (0, 0, 0, 0))
    shadow_alpha = icon.getchannel("A").point(lambda a: int(a * 0.55))
    shadow.paste((5, 8, 12, 255), (ix, iy + int(s * 0.035)), shadow_alpha)
    shadow = shadow.filter(ImageFilter.GaussianBlur(s * 0.035))
    tile = Image.alpha_composite(tile, shadow)
    tile.alpha_composite(icon, (ix, iy))

    return tile.resize((size, size), Image.Resampling.LANCZOS)


def make_button(label: str, font_file: str, font_px: int) -> Image.Image:
    """A 3x amber pill call-to-action with its label and arrow baked in.

    The control is 240x60 logical pixels: a 228x46 pill sits 6px in from each
    side and 5px down, leaving room for the soft amber halo above and the drop
    shadow below. Depth comes from a vertical three-stop gradient, a glassy
    top highlight, an inner warm shade, a fine light rim and the two blurred
    layers underneath, so the button reads as raised against the graphite
    backdrop in both themes.
    """
    scale = 3
    cw, ch = 240 * scale, 60 * scale
    px0, py0, px1, py1 = 18, 15, 702, 153
    radius = (py1 - py0) // 2
    mask = Image.new("L", (cw, ch), 0)
    ImageDraw.Draw(mask).rounded_rectangle((px0, py0, px1, py1), radius=radius, fill=255)

    # Soft amber halo behind the button.
    image = Image.new("RGBA", (cw, ch), (0, 0, 0, 0))
    halo = Image.new("RGBA", (cw, ch), (0, 0, 0, 0))
    ImageDraw.Draw(halo).rounded_rectangle((px0, py0, px1, py1), radius=radius, fill=(255, 194, 116, 78))
    image = Image.alpha_composite(image, halo.filter(ImageFilter.GaussianBlur(23)))

    # Warm drop shadow falling below the pill.
    shadow = Image.new("RGBA", (cw, ch), (0, 0, 0, 0))
    ImageDraw.Draw(shadow).rounded_rectangle((px0 + 4, py0 + 12, px1 - 4, py1 + 12), radius=radius, fill=(4, 7, 11, 150))
    image = Image.alpha_composite(image, shadow.filter(ImageFilter.GaussianBlur(9)))

    # Vertical amber gradient masked to the pill.
    t = np.linspace(0.0, 1.0, ch, dtype=np.float32)
    stops = [(0.0, hex_rgb("#FFDCA4")), (0.48, hex_rgb("#F3C07A")), (1.0, hex_rgb("#DDA251"))]
    rows = np.zeros((ch, 3), dtype=np.float32)
    for (t0, c0), (t1, c1) in zip(stops, stops[1:]):
        sel = (t >= t0) & (t <= t1)
        u = ((t[sel] - t0) / (t1 - t0))[:, None]
        rows[sel] = np.array(c0, dtype=np.float32) * (1 - u) + np.array(c1, dtype=np.float32) * u
    grad = np.broadcast_to(rows[:, None, :], (ch, cw, 3)).astype(np.uint8)
    pill = Image.fromarray(grad, "RGB").convert("RGBA")
    pill.putalpha(mask)
    image.alpha_composite(pill)

    # Glassy highlight on the upper half, fading out toward the middle.
    sheen = np.zeros((ch, cw, 4), dtype=np.uint8)
    span = (py1 - py0)
    local_y = np.clip((np.arange(ch, dtype=np.float32) - py0) / span, 0, 1)
    a = np.clip(1.0 - local_y / 0.55, 0, 1) ** 1.5 * 66
    sheen[..., :3] = 255
    sheen[..., 3] = a[:, None]
    sheen_img = Image.fromarray(sheen, "RGBA")
    sheen_img.putalpha(Image.composite(sheen_img.getchannel("A"), Image.new("L", (cw, ch), 0), mask))
    image = Image.alpha_composite(image, sheen_img)

    # Warm inner shade at the bottom of the pill.
    shade = np.zeros((ch, cw, 4), dtype=np.uint8)
    bottom_a = np.clip((local_y - 0.66) / 0.34, 0, 1) ** 1.3 * 40
    shade[..., :3] = (104, 58, 12)
    shade[..., 3] = bottom_a[:, None]
    shade_img = Image.fromarray(shade, "RGBA")
    shade_img.putalpha(Image.composite(shade_img.getchannel("A"), Image.new("L", (cw, ch), 0), mask))
    image = Image.alpha_composite(image, shade_img)

    # Fine warm rim light just inside the edge for a crisp glass-like border.
    rim = Image.new("RGBA", (cw, ch), (0, 0, 0, 0))
    ImageDraw.Draw(rim).rounded_rectangle((px0 + 4, py0 + 4, px1 - 4, py1 - 4), radius=radius - 4, outline=(255, 244, 219, 130), width=3)
    rim.putalpha(Image.composite(rim.getchannel("A"), Image.new("L", (cw, ch), 0), mask))
    image = Image.alpha_composite(image, rim)

    # Label plus a hand-drawn arrow, optically centred on the pill.
    draw = ImageDraw.Draw(image)
    fnt = ImageFont.truetype(str(FONTS / font_file), font_px)
    bbox = draw.textbbox((0, 0), label, font=fnt)
    tw, th = bbox[2] - bbox[0], bbox[3] - bbox[1]
    gap, arrow_w, weight = 34, 46, 7
    total = tw + gap + arrow_w
    mid_y = (py0 + py1) // 2 + 2
    start_x = (cw - total) // 2
    tx = start_x - bbox[0]
    ty = mid_y - th // 2 - bbox[1]
    draw.text((tx, ty), label, font=fnt, fill=(38, 29, 17, 255))

    ink = (38, 29, 17, 245)
    ax = start_x + tw + gap
    draw.line((ax, mid_y, ax + arrow_w - 3, mid_y), fill=ink, width=weight)
    draw.line((ax + arrow_w - 20, mid_y - 16, ax + arrow_w - 3, mid_y), fill=ink, width=weight)
    draw.line((ax + arrow_w - 20, mid_y + 16, ax + arrow_w - 3, mid_y), fill=ink, width=weight)
    # Round off the line ends so the arrow reads as a vector glyph.
    for cx, cy in ((ax, mid_y), (ax + arrow_w - 20, mid_y - 16), (ax + arrow_w - 20, mid_y + 16), (ax + arrow_w - 4, mid_y)):
        r = weight // 2
        draw.ellipse((cx - r, cy - r, cx + r, cy + r), fill=ink)

    return image


def make_badge() -> Image.Image:
    """A translucent amber pill drawn behind the version text."""
    scale = 3
    bw, bh = 84 * scale, 24 * scale
    image = Image.new("RGBA", (bw, bh), (0, 0, 0, 0))
    draw = ImageDraw.Draw(image)
    radius = bh // 2
    draw.rounded_rectangle((2, 2, bw - 3, bh - 3), radius=radius - 2, fill=(231, 180, 109, 38), outline=(231, 180, 109, 120), width=3)
    return image


def make_side_panel(dark: bool) -> Image.Image:
    """Portrait card shown at the left of the Finished page (164:314 area)."""
    w, h = 404, 772
    image = Image.new("RGBA", (w, h), (0, 0, 0, 0))
    inset, radius = 10, 34
    y = np.linspace(0, 1, h, dtype=np.float32)[:, None, None]
    if dark:
        top = np.array(hex_rgb("#232D3D"), dtype=np.float32)
        bottom = np.array(hex_rgb("#121922"), dtype=np.float32)
    else:
        top = np.array(hex_rgb("#FFFFFF"), dtype=np.float32)
        bottom = np.array(hex_rgb("#EDF2F8"), dtype=np.float32)
    rgb = np.broadcast_to(top * (1 - y) + bottom * y, (h, w, 3)).astype(np.uint8)
    card = Image.fromarray(rgb, "RGB").convert("RGBA")

    # Warm glow rising behind the mark, and a cooler tint near the bottom.
    yy, xx = np.mgrid[0:h, 0:w].astype(np.float32)
    dist = np.sqrt(((xx - w * 0.5) / (w * 0.62)) ** 2 + ((yy - h * 0.26) / (h * 0.36)) ** 2)
    glow = np.clip(1.0 - dist, 0, 1) ** 2.0
    glow_rgba = np.zeros((h, w, 4), dtype=np.uint8)
    glow_rgba[..., :3] = AMBER
    glow_rgba[..., 3] = np.clip(glow * (0.24 if dark else 0.32) * 255, 0, 255).astype(np.uint8)
    card = Image.alpha_composite(card, Image.fromarray(glow_rgba, "RGBA"))

    mask = Image.new("L", (w, h), 0)
    ImageDraw.Draw(mask).rounded_rectangle((inset, inset, w - inset - 1, h - inset - 1), radius=radius, fill=255)
    card.putalpha(mask)

    border = Image.new("RGBA", (w, h), (0, 0, 0, 0))
    border_colour = (255, 255, 255, 26) if dark else (34, 45, 61, 26)
    ImageDraw.Draw(border).rounded_rectangle(
        (inset, inset, w - inset - 1, h - inset - 1), radius=radius, outline=border_colour, width=2
    )
    card = Image.alpha_composite(card, border)

    # App mark, wordmark and a short amber rule: the same lockup as the hero.
    tile = make_app_tile(112)
    image.alpha_composite(card)
    image.alpha_composite(tile, ((w - tile.width) // 2, 112))

    draw = ImageDraw.Draw(image)
    title = font("seguisb.ttf", 42)
    bbox = draw.textbbox((0, 0), "LumaFiles", font=title)
    tw, th = bbox[2] - bbox[0], bbox[3] - bbox[1]
    draw.text(((w - tw) // 2 - bbox[0], 262 - bbox[1]), "LumaFiles", font=title,
              fill=(*hex_rgb("#F5F7FA" if dark else "#1B2430"), 255))

    rule_w = 44
    rule_y = 336
    draw.rounded_rectangle(((w - rule_w) // 2, rule_y, (w + rule_w) // 2, rule_y + 4), radius=2, fill=AMBER + (230,))

    # Three quiet dots at the foot echo the palette swatches of the app.
    dots = [AMBER, AMBER_LIGHT, hex_rgb("#F5D9A8")]
    for i, colour in enumerate(dots):
        cx = w // 2 + (i - 1) * 26
        alpha = (215, 160, 100)[i]
        draw.ellipse((cx - 4, h - 86 - 4, cx + 4, h - 86 + 4), fill=colour + (alpha,))

    return image


def main() -> None:
    ASSETS.mkdir(parents=True, exist_ok=True)

    for dark, suffix in ((True, "dark"), (False, "light")):
        make_background(dark).save(ASSETS / f"wizard_back_{suffix}.png", optimize=True)
        make_side_panel(dark).save(ASSETS / f"wizard_side_{suffix}.png", optimize=True)

    make_app_tile(128).save(ASSETS / "wizard_logo.png", optimize=True)
    make_app_tile(116).save(ASSETS / "wizard_small.png", optimize=True)
    make_badge().save(ASSETS / "wizard_badge.png", optimize=True)

    make_button("开始安装", "msyhbd.ttc", 62).save(ASSETS / "wizard_button_zh.png", optimize=True)
    make_button("Install now", "seguisb.ttf", 60).save(ASSETS / "wizard_button_en.png", optimize=True)
    make_button("Instalar agora", "seguisb.ttf", 56).save(ASSETS / "wizard_button_pt.png", optimize=True)

    print("Wrote wizard artwork to", ASSETS)
    for path in sorted(ASSETS.glob("wizard_*.png")):
        print(f"  {path.name:26} {path.stat().st_size:>8} bytes")


if __name__ == "__main__":
    main()
