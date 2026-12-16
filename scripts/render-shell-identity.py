#!/usr/bin/env python3
"""Compile the vendored Fluent Desktop SVG into size-native Windows resources.

Run in the Shell source root with Inkscape and Pillow (no Python packages
are needed by the Windows build; this is a reproducible asset authoring step).
The Start glyph isn't an input. No coloured tile or backing plate is generated.
"""
from io import BytesIO
from pathlib import Path
import struct
import subprocess
from PIL import Image, ImageFilter

root = Path(__file__).resolve().parents[1]
svg = root / "vendor/native-ui/icons/desktop.svg"
out = root / "installer/shell-identity"
out.mkdir(exist_ok=True, parents=True)
source = svg.read_text().replace('fill="currentColor"', 'fill="#ffffff"')

def alpha_at(n):
    png = subprocess.check_output(
        ["inkscape", "--pipe", "--export-type=png", "--export-filename=-",
         f"--export-width={4*n}", f"--export-height={4*n}"],
        input=source.encode(), stderr=subprocess.DEVNULL,
    )
    return Image.open(BytesIO(png)).convert("RGBA").getchannel("A").resize((n,n), Image.Resampling.LANCZOS)

sizes = (16, 20, 24, 28, 32, 40, 48, 60, 64, 96, 128, 256)
images = []
for n in sizes:
    mask = alpha_at(n)
    # A thin, restrained outline, as in Design's Windows shell mark
    # treatment, keeps an unplated monochrome icon readable on dark taskbars.
    halo = mask.filter(ImageFilter.MaxFilter(3 if n < 64 else 5)).point(lambda a: round(a * .8))
    bg = Image.new("RGBA", (n,n), (242,242,242,0))
    bg.putalpha(halo)
    fg = Image.new("RGBA", (n,n), (26,26,26,0))
    fg.putalpha(mask)
    png = BytesIO()
    Image.alpha_composite(bg, fg).save(png, "PNG", optimize=True)
    images.append(png.getvalue())
offset = 6 + 16 * len(sizes)
ico = bytearray(struct.pack("<HHH", 0, 1, len(sizes)))
for n, image in zip(sizes, images):
    ico.extend(struct.pack("<BBBBHHII", n % 256, n % 256, 0, 0, 1, 32, len(image), offset))
    offset += len(image)
(out / "shell-component.ico").write_bytes(ico + b"".join(images))
for n in (52, 65, 78, 91, 104, 130, 208):
    mask = alpha_at(n)
    assert mask.getbbox() and mask.getextrema() == (0, 255)
    (out / f"shell-{n}.mask").write_bytes(mask.tobytes())
