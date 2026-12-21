#!/usr/bin/env python3
"""Generate the Teachflow app icon set (rounded gradient square + white T)."""
from pathlib import Path
from PIL import Image, ImageDraw, ImageFont

ROOT = Path(__file__).resolve().parent.parent
OUT = ROOT / "crates" / "teachflow-desktop" / "icons"
OUT.mkdir(parents=True, exist_ok=True)

SIZES = [32, 64, 128, 256, 512]
FONT_CANDIDATES = [
    "/usr/share/fonts/truetype/dejavu/DejaVuSans-Bold.ttf",
    "/usr/share/fonts/truetype/liberation/LiberationSans-Bold.ttf",
]


def lerp(a, b, t):
    return int(round(a + (b - a) * t))


def render(size: int) -> Image.Image:
    scale = 4
    s = size * scale
    img = Image.new("RGBA", (s, s), (0, 0, 0, 0))
    # Diagonal gradient #5b8cff -> #7c5cff inside a rounded square.
    grad = Image.new("RGBA", (s, s))
    px = grad.load()
    for y in range(s):
        for x in range(s):
            t = (x + y) / max(1, 2 * (s - 1))
            px[x, y] = (lerp(0x5B, 0x7C, t), lerp(0x8C, 0x5C, t), lerp(0xFF, 0xFF, t), 255)
    mask = Image.new("L", (s, s), 0)
    md = ImageDraw.Draw(mask)
    md.rounded_rectangle([0, 0, s - 1, s - 1], radius=int(s * 0.24), fill=255)
    img.paste(grad, (0, 0), mask)

    # Soft highlight at the top-left.
    hl = Image.new("RGBA", (s, s), (0, 0, 0, 0))
    hd = ImageDraw.Draw(hl)
    hd.ellipse([-int(s * 0.35), -int(s * 0.45), int(s * 0.75), int(s * 0.55)], fill=(255, 255, 255, 28))
    hl.putalpha(Image.composite(hl.getchannel("A"), Image.new("L", (s, s), 0), mask))
    img = Image.alpha_composite(img, hl)

    # White "T".
    font = None
    for path in FONT_CANDIDATES:
        try:
            font = ImageFont.truetype(path, int(s * 0.66))
            break
        except OSError:
            continue
    draw = ImageDraw.Draw(img)
    if font is not None:
        bbox = draw.textbbox((0, 0), "T", font=font)
        tw, th = bbox[2] - bbox[0], bbox[3] - bbox[1]
        tx = (s - tw) / 2 - bbox[0]
        ty = (s - th) / 2 - bbox[1] - int(s * 0.01)
        draw.text((tx, ty), "T", font=font, fill=(255, 255, 255, 255))
    else:
        bar = int(s * 0.56)
        thick = int(s * 0.13)
        top = int(s * 0.23)
        draw.rounded_rectangle(
            [(s - bar) / 2, top, (s + bar) / 2, top + thick],
            radius=int(thick * 0.35), fill=(255, 255, 255, 255),
        )
        draw.rounded_rectangle(
            [s / 2 - thick / 2, top, s / 2 + thick / 2, int(s * 0.79)],
            radius=int(thick * 0.35), fill=(255, 255, 255, 255),
        )
    return img.resize((size, size), Image.LANCZOS)


def main():
    for size in SIZES:
        icon = render(size)
        icon.save(OUT / f"icon-{size}.png")
    print(f"wrote {len(SIZES)} icons to {OUT}")


if __name__ == "__main__":
    main()
