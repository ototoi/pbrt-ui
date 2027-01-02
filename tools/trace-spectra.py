#!/usr/bin/env python3
"""Copy the spectral data scene-trace needs from a built pbrt-r4 checkout.

Writes crates/scene-trace/assets/:
  srgb-coefficients.bin  pbrt's RGB-to-spectrum table for sRGB: 64 f32 z nodes,
                         then [largest channel][z][y][x][3 coefficients].
  curves.bin             471 f32 each, 360-830 nm at 1 nm: D65, then the CIE
                         1931 x, y and z matching functions.

Usage: trace-spectra.py --r4 <checkout> --table <rgb_to_spectrum_srgb.bin>
The table is an output of pbrt-r4's build script (target/*/build/*/out/).
"""

import argparse
import hashlib
import re
import struct
from pathlib import Path

TABLE_SHA256 = "28e7cb2100d4432cfb3f2a772d8f6a520db80f2ea53082a2a7b72a898bac617c"
CIE_Y_INTEGRAL = 106.856895
WAVELENGTHS = range(360, 831)


def rust_array(source, name):
    body = re.search(rf"const {name}: \[[^\]]*\] = \[(.*?)\];", source, re.S)
    body = re.sub(r"//[^\n]*", "", body.group(1))
    return [float(token) for token in body.replace("\n", " ").split(",") if token.strip()]


def interpolate(pairs, at):
    points = list(zip(pairs[::2], pairs[1::2]))
    for (x0, y0), (x1, y1) in zip(points, points[1:]):
        if x0 <= at <= x1:
            return y0 + (y1 - y0) * (at - x0) / (x1 - x0)
    return 0.0


def main():
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--r4", type=Path, required=True)
    parser.add_argument("--table", type=Path, required=True)
    arguments = parser.parse_args()

    table = arguments.table.read_bytes()
    if hashlib.sha256(table).hexdigest() != TABLE_SHA256:
        raise SystemExit("the table is not the one pbrt-r4 4.7.0 builds")

    cie = (arguments.r4 / "build/spectrum/cie_data.rs").read_text()
    matching = [rust_array(cie, f"CIE_{axis}") for axis in "XYZ"]
    assert all(len(curve) == len(WAVELENGTHS) for curve in matching)
    named = (arguments.r4 / "src/util/spectrum/named_arrays.rs").read_text()
    pairs = rust_array(named, "CIE_Illum_D6500")
    d65 = [interpolate(pairs, nm) for nm in WAVELENGTHS]
    scale = CIE_Y_INTEGRAL / sum(d * y for d, y in zip(d65, matching[1]))
    curves = [[d * scale for d in d65], *matching]

    assets = Path(__file__).resolve().parent.parent / "crates/scene-trace/assets"
    assets.mkdir(exist_ok=True)
    (assets / "srgb-coefficients.bin").write_bytes(table)
    values = [value for curve in curves for value in curve]
    (assets / "curves.bin").write_bytes(struct.pack(f"<{len(values)}f", *values))


if __name__ == "__main__":
    main()
