# Lit preview

Lit draws the scene in pbrt-v4 units and then applies the film exposure.

There is one shader, `pipeline::LIT_WGSL`, built by concatenating these files
in a fixed order:

1. `../vertex.wgsl`
2. `common.wgsl`
3. `lights.wgsl`
4. `main.wgsl`

Nothing is generated or selected per material or per light. Differences
between materials and lights are values in storage buffers, and the shader
branches on them.

## Passes

1. **PreZ** (`fs_prez`, `fs_prez_alpha`): the opaque draws write depth and
   their eye-facing interpolated normal (world axes, `n * 0.5 + 0.5` in
   `Rgb10a2Unorm`, about 0.1° of quantization). Draws with a shape alpha use
   `fs_prez_alpha`, which cuts the holes; the others skip the texture VM.
   Glass, mixes with a transmitting leaf and invisible draws stay out. The
   background keeps depth 0. The facet's screen derivatives, not the
   interpolated normal, decide which side faces the eye, so tessellated
   silhouettes keep their outward normal.
2. **AO** (`ao.wgsl`): GTAO from the PreZ depth and normals, 8 slices of 8
   steps each side, radius a fifth of the scene's diagonal, then a 4×4
   denoise over neighbors on the same surface (`R8Unorm`). Slices rotate by
   a 4×4 Bayer pattern, so each denoise window holds every rotation once;
   4 slices left streaks on grazing floors. Samples within 6°
   of the tangent plane do not occlude. A capture with `debug_ao` shows it.
   `tests/lit_ao_reference/` compares it with r4's visibility.
3. **Lit**: the environment background, then the opaque draws with depth
   `Equal` and no depth write, so each pixel is shaded once. They go in
   reverse order: of coincident surfaces, `Equal` keeps the last drawn and
   PreZ's `Greater` the first, so the first draw wins color, pick and
   normal, as before PreZ. The environment light's diffuse, specular and
   coat are scaled by the AO at the pixel; other lights keep their shadow
   maps. Glass follows, tested `Greater`, with AO 1: glass and transmitting
   mixes neither cast nor receive AO, and a note says so.
4. **MToon outline**: after the opaque draws, draws whose material is VRM
   MToon with an outline width go again through `vs_outline`/`fs_outline`:
   the inverted hull, pushed out along the mesh normal (world: scene units;
   screen: a share of the view height at that depth, times the width
   multiply map's G), tested and written `Greater`. The fragment drops the
   hull's eye-facing side instead of culling by winding, so a flipped mesh
   still gets a rim. Its color is the outline color mixed with the base
   color under the lights' irradiance.
5. **Output**: film exposure, or the debug albedo or AO image.

MToon itself shades inside the Lit pass (`mtoon_surface`, a glTF lobe
flagged `LOBE_MTOON`): per light, a toon step between the shade and lit
colors on `N·L` plus the shading shift; the image-based and uniform lights
are its GI, evened by the GI equalization; then the matcap (sampled from the
view-space normal) and parametric rim. UV animation moves every map but the
matcap, as three-vrm does: the mask's blue scales it, the UV turns about its
center by rotation × time, then scrolls by scroll × time, in glTF's UV space
(import stores v as 1 − v). The time is the manifest's or frame's
`animation_seconds`, the timeline's position (0 without a timeline). Texture
lookups take their filter footprint from the moved UV, mask included. The
alpha cutout moves too, in the shadow maps as well. The outline width map does
not move, nor does a MToon leaf inside a mix. Render queue is not drawn.

The vertex position is `@invariant`, so both passes produce the same depth.
Solid, Normal and Wireframe skip PreZ. With PreZ, the reference scenes
render as before except one sphere-edge pixel off by 1/255. It cost about 0.2 s of cold pipeline build,
and cut a 1080p killeroo-simple frame from 95 ms to 61 ms.

## Light kinds

| kind | source | diffuse |
|---|---|---|
| point, spot | `LightSource "point"`, `"spot"` | `I·cosθ/d²` (spot: pbrt-v4 smoothstep cone) |
| distant | `LightSource "distant"` | `E·cosθ` |
| infinite | `LightSource "infinite"` without a map | `π·L` |
| polygon | area lights on triangle meshes, and disks as area-preserving 16-gons | each triangle is clipped to the horizon, then Lambert's edge integral (LTC with the identity matrix); one-sided per triangle |
| sphere | area lights on full spheres under a similarity transform | closed form with the horizon (Snyder) |
| goniometric | `LightSource "goniometric"` with a square map | pbrt-v4's direction map through the equal-area sphere-to-square; a point light with `I·Y(w)` |
| projection | `LightSource "projection"` | pbrt-v4's projected image through the pinhole; a point light with `scale·rgb(ps)` |

Both map-carrying kinds are point lights with a direction-varying
intensity ("gonio.rs" builds them from the r4 formulas):
- goniometric maps must be square (r4 errors otherwise; Lit notes and
  shades uniform). Their image rides a texture-VM image slot; the frame —
  light_from_world (with v4's swapYZ), slot, resolution, mean Y — appends
  to the emitter vertex buffer and `kind.z` indexes it like a polygon's.
- projection mirrors light space with `Scale(1, -1, 1)`, clips to the
  screen extent from the image aspect and fov, and modulates by the
  projected texel. Without a readable map Lit notes and skips the light,
  as r4 errors.
- Both count toward the 64-light limit, shade diffuse through
  `positional()` and specular through the point-light GGX path, and take
  positional cube shadows with a flux estimate from their means
  (`choose_shadowed` reads them off `direction.w`).
- A light map that misses the device's image budget, or whose slot the
  renderer cannot allocate, folds its uniform average into the intensity
  and notes it — the same treatment material textures get.

`emitters.rs` turns area lights into polygon or sphere entries within
`MAX_EMITTER_TRIANGLES`. A mesh that would exceed the budget becomes a
sphere that radiates the same power. The side that does not emit shows the
shape's own material.

Analytic shapes are defined in shape space. Mesh positions are stored
relative to `MeshRecord::origin_f64`, so subtract that origin before you
apply a draw matrix.

## Shadows

`shadow.rs` picks the four lights with the largest estimated flux and gives
them maps in one `Depth32Float` array. Positional lights get six cube-face
layers each, and distant lights get one orthographic layer. Depth is linear.

The maps live in a frame centered on the scene bounds, never the eye. A
camera move therefore reuses them.

They are re-rendered when any of these change:
- the scene (`set_scene`);
- the placements (`update_draws`);
- the time sample;
- the shadowed lights' passes.

`PreviewRendererStats::shadow_renders` counts the re-renders. Each pass
reads its own uniform at a dynamic offset. A light's own emitter draw stays
out of its map.

`shadow.wgsl` looks the maps up as follows:
1. It moves the eye-relative point into the shadow frame, using
   `View::shadow_origin`.
2. It offsets the point by 1.5 texels along the normal.
3. It filters with 16 Poisson taps spread on the receiving surface. Each tap
   is projected on its own, so slanted receivers do not self-shadow.
4. For polygon and sphere lights, PCSS widens the taps with the light's
   radius.

## Materials

`lobe.rs` turns each pbrt material into one `GpuLobe`. A lobe has these
parts:
- Lambert diffuse;
- a GGX specular layer (F0, F90 = 1, α);
- an optional dielectric coat (F0, α, η, internal reflectance);
- a transmission share.

The shader branches only on these values.

- **pbrt-v3 names** are rewritten the way r4's `--upgrade` rewrites them,
  because r4 refuses them otherwise. A note says so.
- **Named metals** use F0 tables generated from r4's spectra by
  `tools/named-metal-f0.py`, one in vacuum and one under a 1.5 coat.

### Specular

- **Area lights** use LTC. The table is made by `tools/fit-ltc` and checked
  against the published fit.
  - Polygons are transformed, clipped and edge-integrated.
  - A sphere is the disk facing the point that subtends the same solid
    angle.
- **Point, spot and distant lights** evaluate pbrt-v4's Trowbridge-Reitz
  BRDF.
- **A uniform environment** reflects the lobe's directional albedo.

### Coats

The coat equations are closed forms of pbrt's stochastic layered BxDF:
- Light under the coat crosses it twice.
- A diffuse layer bounces inside the coat:
  `ρ·T_in·T_out / (η²(1 − ρ·r_i))`.
- A coated metal's eta and k are divided by the coat's eta.
- Of what the metal reflects, only the share inside the critical cone
  escapes. The totally reflected rest returns to the metal:
  `e / (1 − A(1 − e))`.

These forms are within 25% of r4. The diffuse layer comes out a little
high, and coated materials carry a note.

### Glass

Draws whose lobe transmits light are drawn in a second, blended pipeline:
- They are sorted far to near by bounds center. This is object-level
  ordering, not OIT.
- The blend is premultiplied: the reflection is added, and
  `alpha = 1 − transmission`.
- There is no refraction, so glass looks nearly clear apart from its
  highlights. r4 shows the lens, the caustics and the shadow.
- Glass stays out of the shadow maps.
- Glass is still pickable.

### glTF materials

The `gltf` lobe shades the metallic-roughness values directly. Its base color
and alpha are the factors multiplied by the base-color map; roughness and
metallic are their factors multiplied by the map's G and B channels. Diffuse
is `base × (1 − metallic)`, specular F0 is `mix(0.04, base, metallic)`, and
GGX alpha is `max(roughness², 1e-4)`. The normal-map tangent frame comes from
screen-space derivatives of position and UV, so it does not require mesh
tangents. The sampled normal is remapped from `[0, 1]` to `[-1, 1]`; its X and
Y are scaled by `normal_scale` before transforming through that frame.

Occlusion affects only infinite and image-based environment lighting, in
addition to screen-space AO. Emissive (`emissive × emissive_strength ×
emissive_map.rgb`) is added to the shaded color as the material's own color;
it does not illuminate other surfaces. Mask materials discard fragments below
the alpha cutoff. Blend materials use the transparent pipeline and do not cast
shadows. Lit supports the transmission, IOR, volume thickness, clearcoat and
specular factors. Transmission blends the shaded surface with its transmission;
IOR and specular color set dielectric F0; clearcoat uses the dielectric coat
lobe. Lit does not refract glass, apply volume attenuation, or use extension
textures. It also does not implement other `KHR_materials_*` extensions or
texture-transform rotation. Render and Export approximate these factors with
pbrt-v4 materials, so their results can differ from Lit.

## Notes (`lit_notes`)

`lit::evaluate` collects each approximation as a `LitNote`. Notes are
grouped by reason and material, with the number of draws they affect.

| where | what you get |
|---|---|
| desktop | each note in the Console, once per change |
| capture daemon | `lit_notes` in its reply |
| core capture job | `lit_notes` copied into the job result |

One-shot captures that run without the daemon report no notes.

## Adding a light kind

1. In `mod.rs`, add a `LIGHT_*` constant.
2. In `common.wgsl`, add the same constant. `wgsl_constants_match_rust`
   checks that the two agree.
3. In `lights.rs`, convert the `LightRecord` into a `GpuLight` in pbrt-v4
   units, and give it a unit test.
4. In `lights.wgsl`, add one function and one `case` in `light_irradiance`.

## Adding a material

1. In `materials.rs`, map the pbrt material to its appearance.
2. Do not change the shader.

## Texture VM

Material reflectance, roughness, mix amount and shape alpha compile to bounded
postfix programs that run in WGSL. The supported nodes are constant, imagemap,
scale, mix, directionmix, checkerboard (2D and 3D), bilerp, dots, uv, fbm,
wrinkled, windy and marble, under uv, planar, spherical, cylindrical and point
mappings. Non-UV mappings keep their world-to-texture rows in f64 and convert
them per frame relative to the eye (Lit) or the shadow origin (shadow pass).
Missing references, cycles, singular transforms, invalid images, and instruction
or stack budget overflow produce a diagnostic and a constant fallback. Alpha is
a cutout at 0.5.

Image programs can select a single `r`, `g`, `b`, or `a` channel; glTF uses
this for metallic-roughness (B for metallic, G for roughness), occlusion (R),
and base-color alpha (A).

Only the preview program carries the material this way (`"gltf"`, from
`pbrt-io`'s preview emitter): each single-channel read is a float imagemap
naming its `channel`, and reads of one file and encoding share an image slot.
A mask reaches Lit as the shape's `alpha`, scaled by `0.5 / cutoff` so the
usual 0.5 cutout falls at the cutoff. Stored UVs are pbrt's (`v = 1 − v_glTF`),
so a normal map's green (+Y) runs along ∂p/∂v.

Keep one call site each for `surface`, `noise_sum`, `perlin_noise` and the
reflectance programs. Drivers inline every call, and extra sites multiplied the
cold pipeline build from seconds to minutes.

On adapters supporting texture binding arrays and nonuniform sampled-image
indices, the renderer keeps each image's native dimensions and mip chain.
Other adapters use a 1024×1024 mipmapped 2D array of linear RGBA16F. The
native path stores 8-bit images as RGBA8 (R8 for float uses), capped at a
2048 edge, and everything else as 16-bit float. Both paths hold images within
a 1 GiB budget (`TEXTURE_MEMORY_BUDGET`), allocated only for the images in
use. The binding-array path supports up to 1024 images, limited by the
adapter. The fallback array reaches the memory limit first (96 fixed-size
layers with the current format). Later images are replaced by their scaled
linear average and reported in `lit_notes`. sRGB, linear, and `gamma N` encodings
are decoded on the CPU. Float RGBA images use alpha for every pixel when
any pixel has nonopaque alpha, matching r4.

The v4 scale node takes `tex` and a float `scale`; legacy `tex1`/`tex2`
forms are handled explicitly.

Image-based `infinite` lights arrive as `light/{index}` blobs. They bake into
one world-space cube map (faces of 512², `Rgba16Float`) for the background, and
one set of l = 2 spherical harmonics for diffuse irradiance, with a single
`LIGHT_ENVIRONMENT` entry in the light list. Specular is a split sum: the cube
prefiltered for GGX times the LTC table's directional albedo, with
`level = sqrt(alpha) * 5`. They cast no shadows apart from the screen-space
AO, and a `portal` is ignored, both
with a note.

`debug_ao` (capture requests, the capture daemon, `pbrt-ui-capture ... debug_ao`,
`pbrt-ui-ctl project capture --debug-ao`) returns the AO buffer as gray,
encoded like any color with the sRGB transfer function. It excludes
`debug_albedo`.

`debug_albedo` is available through capture requests, the resident capture
daemon, `pbrt-ui-capture`, and `pbrt-ui-ctl project capture --debug-albedo`.
It returns diffuse reflectance without lighting or film exposure, encoded
with the sRGB display transfer function. The ignored Vulkan tests cover
VM execution, image layers beyond eight, both image resource paths, capacity
overflow and exact capacity, and wrapping. `tests/lit_texture_reference/` holds pinned r4 imagemap/scale/mix
references compared per pixel in linear space with fixed geometric masks.
See its README for commands, tolerances, and sampling error.

## Checking against r4

`tests/lit_reference/` holds scenes and the PNGs r4 rendered from them. The
README there says how the PNGs were made.

`tests/lit_reference.rs` compares Lit with those PNGs, region by region. Run
it with:

`cargo test -p scene-view -- --ignored --test-threads=1`

The references are direct lighting only (`--maxdepth 1`), and each region
must match to 15%.

Never widen the tolerances to make a failing region pass. Fix the
implementation or the scene instead.
