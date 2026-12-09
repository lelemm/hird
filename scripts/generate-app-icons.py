#!/usr/bin/env python3
"""Render transparent app icons from the canonical HIRD monogram SVG.

Requires librsvg's rsvg-convert. The runtime and Windows installer
use the exact PNG sizes.
"""
import pathlib
import shutil
import subprocess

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
