# Reference pictures

Rendered with pbrt-r4 4.7.0 (commit `bf52ad12`), and `subsurface-*` with 4.7.1,
on the CPU: 64x64 pixels, `zsobol` samples (4096, or 65536 where metal, glass or
coats need more), linear EXR. `tests/r4_reference.rs` compares `scene-trace` with them. Every scene must
stay within what `scene-trace` supports: a note fails the test. Curved metal and
glass are `loopsubdiv`, because pbrt's spheres are not triangles.

The images were drawn for these scenes with a short script. An image must not
look much smaller than it is where it changes a roughness or what a subsurface
material is like: pbrt averages it first, and `scene-trace` does not. Lights have an alpha of 0 or 1 only: in
between, pbrt's result depends on how it samples lights. `sky.exr` is a smooth
sky with one bright pixel for a sun, in pbrt's equal-area mapping.

`brushed.bsdf` and `satin.bsdf` are made up, not measured: small tables of a
microfacet surface in the format of the RGL database, one with a grain and one
without.

`coatedconductor` with a rough interface over a perfectly smooth metal is left
out: pbrt-r4 4.7.0 weighs the light that leaves it as if the metal were rough and
comes out darker, unlike pbrt-v4, which `scene-trace` follows.

`subsurface-*.pbrt` have nothing bright behind their rough open sheets, and no
surfaces that are inside out: pbrt counts some of the light behind those as if
they were clear glass, and pbrt-r4's CPU and GPU disagree on how much.
`scene-trace` leaves it out.

The materials of `gltf-*.pbrt` get their glTF parameters from
`tests/r4_reference.rs`. For their pictures, export them, render each
`scene.pbrt` and keep its `render.exr` under the scene's name here:

```
SCENE_TRACE_OUT=/some/directory cargo test --release -p scene-trace --test r4_reference -- --ignored export_for_r4
```

To make the others again, run in this directory:

```
for scene in [!g]*.pbrt ground-1.pbrt; do pbrt-r4 "$scene"; done
```
