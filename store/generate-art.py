#!/usr/bin/env python3
"""Regenerate the CineBox Store icon. The cover is separate artwork."""

from pathlib import Path

from PIL import Image, ImageDraw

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


if __name__ == "__main__":
    build_icon().save(STORE / "icon.png", optimize=True)
