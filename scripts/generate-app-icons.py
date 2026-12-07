#!/usr/bin/env python3
"""Render transparent app icons from the canonical HIRD monogram SVG.

Requires librsvg's rsvg-convert and Pillow. The runtime and Windows installer
use the exact PNG sizes; the WPF preview bundles a multi-resolution ICO.
"""
import pathlib
import shutil
import struct
import subprocess

from PIL import Image

ROOT = pathlib.Path(__file__).resolve().parents[1]
SIZES = (16, 24, 32, 48, 64, 256)
SOURCE = ROOT / "installer/linux/hird.svg"
ASSETS = ROOT / "crates/hird-app/assets/icon"

for size in SIZES:
    path = ASSETS / f"{size}.png"
    subprocess.run(
        ["rsvg-convert", "-w", str(size), "-h", str(size), "-o", str(path), str(SOURCE)],
        check=True,
    )

shutil.copyfile(ASSETS / "64.png", ROOT / "android/app/src/main/res/drawable-nodpi/hird_monogram.png")

# Match build.rs: 32-bit BMP entries at small sizes (including the AND mask
# for legacy consumers), and a PNG entry at 256px.
images = []
for size in SIZES:
    path = ASSETS / f"{size}.png"
    if size == 256:
        images.append(path.read_bytes())
        continue
    with Image.open(path) as im:
        pixels = im.convert("RGBA").transpose(Image.Transpose.FLIP_TOP_BOTTOM)
        mask_stride = ((size + 31) // 32) * 4
        alpha = pixels.getchannel("A").tobytes()
        mask = bytearray(mask_stride * size)
        for y in range(size):
            for x in range(size):
                if alpha[y * size + x] == 0:
                    mask[y * mask_stride + x // 8] |= 0x80 >> (x % 8)
        bgra = pixels.tobytes("raw", "BGRA")
        dib = struct.pack("<IIIHHIIIIII", 40, size, size * 2, 1, 32, 0,
                          len(bgra) + len(mask), 0, 0, 0, 0)
        images.append(dib + bgra + mask)

ico = bytearray(struct.pack("<HHH", 0, 1, len(SIZES)))
offset = 6 + 16 * len(SIZES)
for size, image in zip(SIZES, images):
    ico.extend(struct.pack("<BBBBHHII", size % 256, size % 256, 0, 0, 1, 32, len(image), offset))
    offset += len(image)
for image in images:
    ico.extend(image)
(ROOT / "tools/wpf-preview/Assets/hird.ico").write_bytes(ico)
