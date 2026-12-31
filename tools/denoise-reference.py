#!/usr/bin/env python3
"""Make crates/scene-trace/assets/tests/denoised.bin, what the denoiser's test
compares with: a noisy picture, and what Intel's Open Image Denoise makes of it
with the same weights.

usage: denoise-reference.py path/to/libOpenImageDenoise.so

Needs numpy and a release from https://github.com/RenderKit/oidn/releases
(made with 2.5.1). The file holds little-endian half floats: color, albedo and
normal, then the results of the small and the standard model, each
HEIGHT x WIDTH x 3.
"""
import ctypes
import pathlib
import sys

import numpy

WIDTH, HEIGHT = 53, 38
ASSETS = pathlib.Path(__file__).parent.parent / "crates/scene-trace/assets"
CPU, FLOAT3 = 1, 3


def picture():
    """A lit floor and wall with a textured ball, a lamp, and noise."""
    random = numpy.random.default_rng(7)
    y, x = numpy.mgrid[0:HEIGHT, 0:WIDTH].astype(numpy.float32)
    albedo = numpy.zeros((HEIGHT, WIDTH, 3), numpy.float32)
    normal = numpy.zeros_like(albedo)
    wall = y < 24
    albedo[wall], normal[wall] = (0.7, 0.3, 0.2), (0, 0, -1)
    albedo[~wall], normal[~wall] = (0.5, 0.5, 0.6), (0, 1, 0)
    dx, dy = (x - 20) / 11, (y - 21) / 11
    ball = dx * dx + dy * dy < 1
    z = numpy.sqrt(numpy.maximum(1 - dx * dx - dy * dy, 0))
    normal[ball] = numpy.stack([dx, -dy, -z], -1)[ball]
    checks = ((x // 3 + y // 3) % 2)[..., None]
    albedo[ball] = (checks * (0.1, 0.8, 0.3) + 0.05)[ball]
    light = numpy.maximum(normal @ numpy.array([0.5, 0.7, -0.5]), 0) + 0.05
    # Darker to the right, for the first piece of the transfer function too.
    light *= 10 ** (-4 * (x / WIDTH) ** 4)
    color = albedo * light[..., None] * random.exponential(1, (HEIGHT, WIDTH, 1))
    lamp = (abs(x - 42) < 5) & (y < 5)
    color[lamp], albedo[lamp], normal[lamp] = 12, 0, (0, -1, 0)
    # The sky, where nothing is hit.
    sky = (x > 48) & (y < 16)
    color[sky], albedo[sky], normal[sky] = (0.2, 0.4, 1), 0, 0
    # Fireflies.
    color[random.random((HEIGHT, WIDTH)) < 0.004] = 5
    return [image.astype("<f2") for image in (color, albedo, normal)]


def denoise(library, images, weights):
    arrays = [numpy.ascontiguousarray(image, numpy.float32) for image in images]
    out = numpy.zeros_like(arrays[0])
    device = ctypes.c_void_p(library.oidnNewDevice(CPU))
    library.oidnCommitDevice(device)
    kernel = ctypes.c_void_p(library.oidnNewFilter(device, b"RT"))
    size = ctypes.c_size_t
    for name, array in zip((b"color", b"albedo", b"normal", b"output"), [*arrays, out]):
        library.oidnSetSharedFilterImage(
            kernel, name, array.ctypes.data_as(ctypes.c_void_p), FLOAT3,
            size(WIDTH), size(HEIGHT), size(0), size(0), size(0))
    library.oidnSetSharedFilterData(kernel, b"weights", weights, size(len(weights)))
    library.oidnSetFilterBool(kernel, b"hdr", True)
    library.oidnCommitFilter(kernel)
    library.oidnExecuteFilter(kernel)
    message = ctypes.c_char_p()
    if library.oidnGetDeviceError(device, ctypes.byref(message)):
        sys.exit(message.value.decode())
    return out


def main():
    library = ctypes.CDLL(sys.argv[1])
    library.oidnNewDevice.restype = library.oidnNewFilter.restype = ctypes.c_void_p
    images = picture()
    for name in ("rt_hdr_alb_nrm_small.tza", "rt_hdr_alb_nrm.tza"):
        images.append(denoise(library, images[:3], (ASSETS / name).read_bytes()))
    target = ASSETS / "tests/denoised.bin"
    target.parent.mkdir(exist_ok=True)
    target.write_bytes(b"".join(image.astype("<f2").tobytes() for image in images))


if __name__ == "__main__":
    main()
