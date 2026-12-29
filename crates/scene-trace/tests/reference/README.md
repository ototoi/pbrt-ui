# Reference pictures

Rendered with pbrt-r4 4.7.0 (commit `bf52ad12`) on the CPU: 64x64 pixels,
`zsobol` samples (4096, or 65536 where metal or glass focuses light), linear
EXR. `tests/r4_reference.rs` compares `scene-trace` with them. Every scene must
stay within what `scene-trace` supports: a note fails the test. Curved metal and
glass are `loopsubdiv`, because pbrt's spheres are not triangles.

To make them again, run in this directory:

```
for scene in *.pbrt; do pbrt-r4 "$scene"; done
```
