# Reference pictures

Rendered with pbrt-r4 4.7.0 (commit `bf52ad12`) on the CPU: 64x64 pixels, 4096
`zsobol` samples, linear EXR. `tests/r4_reference.rs` compares `scene-trace`
with them. Every scene must stay within what `scene-trace` supports: a note
fails the test.

To make them again, run in this directory:

```
for scene in *.pbrt; do pbrt-r4 "$scene"; done
```
