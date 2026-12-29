# Reference pictures

Rendered with pbrt-r4 4.7.0 (commit `bf52ad12`) on the CPU: 64x64 pixels,
`zsobol` samples (4096, or 65536 where metal, glass or coats need more), linear
EXR. `tests/r4_reference.rs` compares `scene-trace` with them. Every scene must
stay within what `scene-trace` supports: a note fails the test. Curved metal and
glass are `loopsubdiv`, because pbrt's spheres are not triangles.

The images were drawn for these scenes with a short script. An image must not
look much smaller than it is where it changes a roughness: pbrt averages it
first, and `scene-trace` does not. Lights have an alpha of 0 or 1 only: in
between, pbrt's result depends on how it samples lights. `sky.exr` is a smooth
sky with one bright pixel for a sun, in pbrt's equal-area mapping.

To make them again, run in this directory:

```
for scene in *.pbrt; do pbrt-r4 "$scene"; done
```
