#!/usr/bin/env python3
"""Generate the PalmReel Store icon and cover with Pillow."""

import argparse
import os
from pathlib import Path

from PIL import Image, ImageDraw, ImageFont

STORE = Path(__file__).resolve().parent
MIDNIGHT = "#17132B"
PLUM = "#282040"
VIOLET = "#B4A3F6"
PEACH = "#FF9F7C"
CREAM = "#FFE5D3"


def film_mark(side):
    mark = Image.new("RGBA", (side, side))
    scale = side / 256

    def pixels(values):
        return tuple(round(value * scale) for value in values)

    first_frame = Image.new("RGBA", mark.size)
    draw = ImageDraw.Draw(first_frame)
    draw.rounded_rectangle(pixels((39, 50, 196, 185)), radius=round(23 * scale), fill=VIOLET)
    first_frame = first_frame.rotate(17, resample=Image.Resampling.BICUBIC)
    mark.alpha_composite(first_frame)

    front = Image.new("RGBA", mark.size)
    draw = ImageDraw.Draw(front)
    draw.rounded_rectangle(pixels((59, 57, 216, 199)), radius=round(23 * scale), fill=PEACH)
    draw.rounded_rectangle(pixels((91, 77, 196, 179)), radius=round(13 * scale), fill=MIDNIGHT)
    for offset in (85, 120, 155):
        draw.rounded_rectangle(
            pixels((70, offset, 81, offset + 16)), radius=round(3 * scale), fill=MIDNIGHT
        )
    draw.polygon([pixels(point) for point in [(130, 104), (130, 152), (168, 128)]], fill=CREAM)
    mark.alpha_composite(front.rotate(-11, resample=Image.Resampling.BICUBIC))
    return mark


def build_icon():
    icon = Image.new("RGBA", (1024, 1024), MIDNIGHT)
    ImageDraw.Draw(icon).ellipse((80, 80, 944, 944), fill=PLUM)
    icon.alpha_composite(film_mark(936), (44, 44))
    return icon.convert("RGB").resize((512, 512), Image.Resampling.LANCZOS)


def build_cover(font_path):
    cover = Image.new("RGBA", (1920, 1080), MIDNIGHT)
    draw = ImageDraw.Draw(cover)
    draw.polygon([(1260, 0), (1920, 0), (1920, 1080), (871, 1080)], fill=PLUM)
    draw.line([(1105, 1015), (1450, 60)], fill="#42345D", width=3)
    draw.line([(1580, 1050), (1924, 95)], fill="#42345D", width=3)
    draw.ellipse((1010, 170, 1760, 920), fill="#362950")
    cover.alpha_composite(film_mark(942), (920, 68))
    title_font = ImageFont.truetype(str(font_path), 168)
    latin_font = ImageFont.truetype(str(font_path), 65)
    draw.text((190, 473), "掌帧", font=title_font, fill=CREAM, anchor="lm")
    draw.text((196, 647), "PalmReel", font=latin_font, fill=VIOLET, anchor="lm")
    return cover.convert("RGB")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    runtime = os.getenv("GIZLET_RUNTIME_DIR")
    default_font = Path(runtime) / "share/fonts/GizletSans-Bold.ttf" if runtime else None
    parser.add_argument("--font", type=Path, default=default_font, help="GizletSans-Bold.ttf")
    args = parser.parse_args()
    if args.font is None or not args.font.is_file():
        parser.error("set GIZLET_RUNTIME_DIR or pass --font with GizletSans-Bold.ttf")
    build_icon().save(STORE / "icon.png", optimize=True)
    build_cover(args.font).save(STORE / "cover.png", optimize=True)


if __name__ == "__main__":
    main()
