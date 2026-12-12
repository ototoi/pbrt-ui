// Lit fragment: emitters show their radiance, everything else is shaded
// by its lobe over the light list. Output is linear HDR; `output.wgsl` exposes it.
struct Fragment {
    @location(0) color: vec4<f32>,
    @location(1) pick: u32,
};
struct GltfExtra { emission: vec3<f32>, occlusion: f32, coverage: f32, normal: vec4<f32> };
var<private> gltf_extra: GltfExtra;

fn emitted(appearance: Lobe, i: Out) -> vec3<f32> {
    let two_sided = appearance.texture.y > 0.5;
    let facing = dot(normalize(i.normal), -normalize(i.world)) > 0.0;
    if two_sided || facing {
        return appearance.diffuse;
    }
    return vec3<f32>(0.0);
}

// Fraction of a light's energy that crosses a smooth coat on its way in:
// 1 − Schlick Fresnel along the light for point, spot and distant lights,
// 1 − the hemispherical reflectance r_e for area and environment lights.
// `coat`: [F0, alpha, eta, internal reflectance].
fn coat_entry(light: Light, coat: vec4<f32>, p: vec3<f32>, n: vec3<f32>) -> f32 {
    var l = vec3<f32>(0.0);
    switch light.kind.x {
        case LIGHT_POINT, LIGHT_SPOT, LIGHT_GONIOMETRIC, LIGHT_PROJECTION: { l = normalize(light.position.xyz - p); }
        case LIGHT_DISTANT: { l = light.direction.xyz; }
        default: {
            // r_i = 1 − (1 − r_e)/η²  ⇒  r_e = 1 − η²(1 − r_i).
            let outside = 1.0 - coat.z * coat.z * (1.0 - coat.w);
            return 1.0 - outside;
        }
    }
    let cos_l = clamp(dot(n, l), 0.0, 1.0);
    return 1.0 - (coat.x + (1.0 - coat.x) * pow(1.0 - cos_l, 5.0));
}

// Lobe shading: Lambert diffuse plus a GGX specular layer, under an
// optional dielectric coat. Light under the coat crosses it twice (in and
// out); the diffuse layer also bounces inside it, which gives the smooth
// coated-Lambertian form ρ·T_in·T_out / (η²(1 − ρ·r_i)).
// `ao`: the environment light's screen-space AO at this pixel (1 for glass
// and anything else outside PreZ). It scales the environment's diffuse,
// specular and coat alike: against r4, Lagarde's specular occlusion came
// out within 0.001 of plain AO (`tests/lit_ao_reference/README.md`). Other
// lights keep their shadow maps.
fn surface(lobe: Lobe, i: Out, ao: f32) -> vec3<f32> {
    let albedo = lobe.diffuse;
    // pbrt's diffuse reflection works on whichever side is seen: face the
    // shading normal toward the eye (points are eye-relative).
    var n = normalize(i.normal);
    // A glTF normal map's normal, resolved by `resolved_lobe` (w = 1).
    if lobe.kind == KIND_GLTF {
        if gltf_extra.normal.w > 0.5 { n = gltf_extra.normal.xyz; }
    }
    let v = normalize(-i.world);
    if dot(n, v) < 0.0 {
        n = -n;
    }
    let has_specular = lobe.spec_alpha > 0.0 && any(lobe.spec_f0 > vec3<f32>(0.0));
    let has_coat = lobe.coat.x > 0.0;
    let base_alpha = max(lobe.spec_alpha, 1e-4);
    // glTF's clearcoat has its own factor-scaled lobe model; keep it on the
    // previous path. PBRT's coatedconductor gets the smooth-base blend.
    let smooth_coat = has_specular && has_coat && lobe.kind != KIND_GLTF;
    let coat_alpha = select(0.0, max(lobe.coat.y, 1e-4), smooth_coat);
    let specular_lobe = ltc_lobe(base_alpha, n, v);
    let coat_lobe = ltc_lobe(max(lobe.coat.y, 1e-4), n, v);
    // A smooth base under a rough coat loses most of its direct light to the
    // old critical-cone factor. Blend in the lobe the base sees through the
    // coat; rough bases keep the previous approximation. With the usual
    // sqrt roughness remap, the 0.10..0.30 alpha range is roughness
    // 0.01..0.09.
    let coat_weight = select(
        0.0,
        1.0 - smoothstep(0.10, 0.30, base_alpha),
        smooth_coat,
    );
    // Extended lights (area and environment) integrate over the lobe, which
    // crosses the rough coat twice (in and out). A delta light evaluates one
    // direction; the smaller broadening is fitted to the point-light
    // reference. Keep the old single lobe when the blend is off.
    var delta_lobe = specular_lobe;
    var extended_lobe = specular_lobe;
    if (coat_weight > 0.0) {
        delta_lobe = ltc_lobe(
            sqrt(base_alpha * base_alpha + 0.5 * coat_weight * coat_alpha * coat_alpha),
            n, v);
        extended_lobe = ltc_lobe(
            sqrt(base_alpha * base_alpha + 2.0 * coat_weight * coat_alpha * coat_alpha),
            n, v);
    }
    let coat_f0 = vec3<f32>(lobe.coat.x);
    var irradiance = vec3<f32>(0.0);
    var specular = vec3<f32>(0.0);
    var coat = vec3<f32>(0.0);
    for (var index = 0u; index < view.mode.y; index = index + 1u) {
        let visibility = shadow_visibility(index, i.world, n);
        if visibility <= 0.0 {
            continue;
        }
        let light = lights[index];
        let environment = light.kind.x == LIGHT_INFINITE || light.kind.x == LIGHT_ENVIRONMENT;
        let occluded = visibility * select(1.0, ao, environment);
        var entry = 1.0;
        if has_coat {
            entry = coat_entry(light, lobe.coat, i.world, n);
            coat += light_specular(light, coat_lobe, coat_f0, i.world, n, v) * occluded;
        }
        irradiance += light_irradiance(light, i.world, n) * (occluded * entry);
        if has_specular {
            let extended = environment || light.kind.x == LIGHT_POLYGON || light.kind.x == LIGHT_SPHERE;
            var lobe_for_light = delta_lobe;
            if extended {
                lobe_for_light = extended_lobe;
            }
            specular += light_specular(light, lobe_for_light, lobe.spec_f0, i.world, n, v) * (occluded * entry);
        }
    }
    var diffuse = albedo / PI * irradiance;
    if has_coat {
        let exit = vec3<f32>(1.0) - ltc_albedo(coat_lobe, coat_f0);
        let eta2 = lobe.coat.z * lobe.coat.z;
        diffuse = diffuse * exit / (eta2 * (vec3<f32>(1.0) - albedo * lobe.coat.w));
        // The rough-base approximation: of the light the layer reflects, the
        // share e inside the critical cone gets out; the rest returns to the
        // layer and the series is e / (1 − A(1 − e)). A smooth base instead
        // uses the effective lobe above and takes the direct path out.
        let cos_critical = sqrt(max(1.0 - 1.0 / eta2, 0.0));
        let escape = ltc_cone_fraction(specular_lobe, n, cos_critical);
        let layer_albedo = ltc_albedo(specular_lobe, lobe.spec_f0);
        let current_factor =
            escape / max(vec3<f32>(1.0) - layer_albedo * (1.0 - escape), vec3<f32>(1e-3));
        let factor = mix(current_factor, vec3<f32>(1.0), coat_weight);
        specular = specular * exit * factor;
    }
    return diffuse + specular + coat;
}

// F0 of a metal given as `reflectance` r: pbrt turns it into eta 1 and
// k = 2·sqrt(r)/sqrt(1 − r), divided by the index of the medium around it.
fn reflectance_f0(r: vec3<f32>, medium: f32) -> vec3<f32> {
    let clamped = clamp(r, vec3<f32>(0.0), vec3<f32>(1.0));
    let k = 2.0 * sqrt(clamped) / sqrt(max(vec3<f32>(1.0) - clamped, vec3<f32>(1e-6))) / medium;
    let eta = 1.0 / medium;
    return ((eta - 1.0) * (eta - 1.0) + k * k) / ((eta + 1.0) * (eta + 1.0) + k * k);
}

// GGX alpha from evaluated u and v roughness, as `alpha_of` does on the CPU.
fn program_alpha(u: vec3<f32>, v: vec3<f32>, remap: bool) -> f32 {
    var rough = max(vec2<f32>(u.x, v.x), vec2<f32>(0.0));
    if remap {
        rough = sqrt(rough);
    }
    return max((rough.x + rough.y) * 0.5, 1e-5);
}

// The glTF metallic-roughness model at this pixel. Factors ride in the lobe
// (diffuse = base color, spec_alpha = roughness, spec_f0 = dielectric F0,
// coat = metallic, occlusion strength, normal scale, base alpha); the
// programs are base color, roughness (G), metallic (B), occlusion (R),
// emissive, normal map and blend coverage (A). The result is a plain
// diffuse + GGX lobe; auxiliary values ride in gltf_extra.
fn gltf_lobe(base: Lobe, point: TexturePoint, programs: array<u32, 7>, values: array<vec3<f32>, 7>) -> Lobe {
    var lobe = base;
    let base_color = base.diffuse * select(vec3<f32>(1.0), values[0], programs[0] != 0u);
    let roughness = clamp(base.spec_alpha * select(1.0, values[1].x, programs[1] != 0u), 0.0, 1.0);
    let metallic = clamp(base.coat.x * select(1.0, values[2].x, programs[2] != 0u), 0.0, 1.0);
    let coverage = clamp(base.coat.w * select(1.0, values[6].x, programs[6] != 0u), 0.0, 1.0);
    let transmission = clamp(base.texture.x, 0.0, 1.0) * (1.0 - metallic);
    gltf_extra.emission = base.spec_f0 * select(vec3<f32>(1.0), values[4], programs[4] != 0u);
    gltf_extra.occlusion = 1.0 + base.coat.y * (select(1.0, values[3].x, programs[3] != 0u) - 1.0);
    gltf_extra.coverage = select(1.0, coverage, (base.flags.x & LOBE_GLTF_BLEND) != 0u);
    gltf_extra.normal = vec4<f32>(0.0);
    lobe.diffuse = clamp(base_color * (1.0 - metallic) * (1.0 - transmission), vec3<f32>(0.0), vec3<f32>(1.0));
    lobe.spec_f0 = mix(base.spec_f90, base_color, metallic);
    lobe.spec_alpha = max(roughness * roughness, 1e-4);
    // Clearcoat through `surface`'s coat: its index grows with the factor
    // (1 → 1.5), so a faint coat neither reflects nor dims the layer below
    // much; at 1 it is glTF's 1.5 coat (F0 0.04).
    let coat_eta = 1.0 + 0.5 * clamp(base.texture.y, 0.0, 1.0);
    let coat_f0 = ((coat_eta - 1.0) / (coat_eta + 1.0)) * ((coat_eta - 1.0) / (coat_eta + 1.0));
    lobe.coat = vec4<f32>(coat_f0, max(base.texture.z * base.texture.z, 1e-4), coat_eta, 1.0 - 1.0 / (coat_eta * coat_eta));
    lobe.transmission = transmission;
    lobe.texture = vec4<f32>(0.0);
    if programs[5] != 0u {
        // Tangent frame from the screen derivatives: solve for ∂p/∂u and
        // ∂p/∂v. Stored v is pbrt's (1 − glTF v), so glTF's green (+Y, up
        // the image) runs along ∂p/∂v. `point.normal` is the mesh's own
        // normal; `surface` then faces the result toward the eye.
        let det = point.uv_dx.x * point.uv_dy.y - point.uv_dx.y * point.uv_dy.x;
        let n = normalize(point.normal);
        if abs(det) > 1e-12 {
            let dpdu = (point.position_dx * point.uv_dy.y - point.position_dy * point.uv_dx.y) / det;
            let dpdv = (point.position_dy * point.uv_dx.x - point.position_dx * point.uv_dy.x) / det;
            let t = dpdu - n * dot(n, dpdu);
            let b = dpdv - n * dot(n, dpdv);
            if dot(t, t) > 1e-20 && dot(b, b) > 1e-20 {
                let m = (values[5] * 2.0 - vec3<f32>(1.0)) * vec3<f32>(base.coat.z, base.coat.z, 1.0);
                let mapped = normalize(normalize(t) * m.x + normalize(b) * m.y + n * m.z);
                lobe.texture = vec4<f32>(mapped, 1.0);
                gltf_extra.normal = lobe.texture;
            }
        }
    }
    return lobe;
}

// The lobe with its texture inputs evaluated at this pixel. One program call
// site: drivers inline every call, and each one multiplies the compile time.
fn resolved_lobe(base: Lobe, point: TexturePoint) -> Lobe {
    // Slots 5 and 6 are glTF's normal map and blend coverage; other leaves
    // leave them 0 (a mix's own `programs_b` never reaches here).
    var programs = array<u32, 7>(
        base.programs_a.x, base.programs_a.y, base.programs_a.z, base.programs_a.w,
        base.programs_b.x, base.programs_b.y, base.programs_b.z,
    );
    var values: array<vec3<f32>, 7>;
    for (var k = 0u; k < 7u; k = k + 1u) {
        if programs[k] != 0u {
            values[k] = program_value(programs[k], point);
        }
    }
    var lobe = base;
    let remap = (base.flags.x & LOBE_REMAP_ROUGHNESS) != 0u;
    if programs[0] != 0u {
        if (base.flags.x & LOBE_REFLECTANCE_IS_F0) != 0u {
            let medium = select(1.0, base.coat.z, base.coat.x > 0.0);
            lobe.spec_f0 = reflectance_f0(values[0], medium);
        } else {
            lobe.diffuse = values[0];
        }
    }
    // r4 clamps a diffuse reflectance; marble's spline and noise overshoot it.
    lobe.diffuse = clamp(lobe.diffuse, vec3<f32>(0.0), vec3<f32>(1.0));
    if programs[1] != 0u {
        lobe.spec_alpha = program_alpha(values[1], values[2], remap);
    }
    if programs[3] != 0u {
        lobe.coat.y = program_alpha(values[3], values[4], remap);
    }
    if base.kind == KIND_GLTF {
        lobe = gltf_lobe(base, point, programs, values);
    }
    return lobe;
}

// MToon 1.0's direction to a light, w = 1; w = 0 for the image-based and
// uniform lights, which MToon takes as global illumination.
fn mtoon_light_direction(light: Light, p: vec3<f32>) -> vec4<f32> {
    switch light.kind.x {
        case LIGHT_DISTANT: { return vec4<f32>(light.direction.xyz, 1.0); }
        case LIGHT_INFINITE, LIGHT_ENVIRONMENT: { return vec4<f32>(0.0); }
        case LIGHT_POLYGON: {
            // Toward the emitter's vertex average.
            var center = vec3<f32>(0.0);
            for (var t = 0u; t < light.kind.w; t += 1u) {
                center += emitter_vertices[light.kind.z + t].xyz;
            }
            return vec4<f32>(safe_normalize(center / f32(max(light.kind.w, 1u)) - p), 1.0);
        }
        default: { return vec4<f32>(safe_normalize(light.position.xyz - p), 1.0); }
    }
}

// VRM MToon 1.0: a toon step between the shade and lit colors per light, GI
// evened toward its average by the equalization, then the rim (matcap and
// parametric). `lobe` is `base` resolved by `gltf_lobe`: its diffuse is the
// lit color. A light's color is its irradiance toward it over pi, so a lit
// face reads like Lambert at normal incidence.
fn mtoon_surface(base: Lobe, lobe: Lobe, i: Out, point: TexturePoint, ao: f32) -> vec3<f32> {
    var n = normalize(i.normal);
    if gltf_extra.normal.w > 0.5 { n = gltf_extra.normal.xyz; }
    let v = normalize(-i.world);
    if dot(n, v) < 0.0 {
        n = -n;
    }
    // The matcap's view-space normal: up in the image is the camera's up,
    // right is the screen's right (a mirrored camera mirrors it too).
    let y = safe_normalize(view.ray_up.xyz - v * dot(v, view.ray_up.xyz));
    let x = safe_normalize(view.ray_right.xyz - v * dot(v, view.ray_right.xyz) - y * dot(y, view.ray_right.xyz));
    let matcap_uv = vec2<f32>(dot(x, n), dot(y, n)) * 0.495 + 0.5;
    // Shade multiply, shading shift, matcap, rim multiply: one call site.
    var maps = array<vec3<f32>, 4>(vec3<f32>(1.0), vec3<f32>(0.0), vec3<f32>(0.0), vec3<f32>(1.0));
    let programs = array<u32, 4>(base.programs_c.x, base.programs_c.y, base.programs_c.z, base.programs_c.w);
    for (var k = 0u; k < 4u; k += 1u) {
        if programs[k] != 0u {
            var at = point;
            if k == 2u {
                // No screen derivatives here (non-uniform flow): level 0.
                at.uv = matcap_uv;
                at.uv_dx = vec2<f32>(0.0);
                at.uv_dy = vec2<f32>(0.0);
            }
            maps[k] = program_value(programs[k], at);
        }
    }
    let shade = base.mtoon_shade.rgb * maps[0];
    let shift = base.mtoon_shade.w + maps[1].x * base.mtoon_params.z;
    let toony = base.mtoon_params.x;
    var direct = vec3<f32>(0.0);
    var light_color = vec3<f32>(0.0);
    var gi = vec3<f32>(0.0);
    for (var index = 0u; index < view.mode.y; index = index + 1u) {
        let visibility = shadow_visibility(index, i.world, n);
        let light = lights[index];
        let direction = mtoon_light_direction(light, i.world);
        if direction.w == 0.0 {
            let front = light_irradiance(light, i.world, n);
            let back = light_irradiance(light, i.world, -n);
            gi += mix(front, 0.5 * (front + back), base.mtoon_params.y) * (visibility * ao / PI);
            continue;
        }
        let color = light_irradiance(light, i.world, direction.xyz) / PI;
        let edge = -1.0 + toony;
        let shading = clamp((dot(n, direction.xyz) + shift - edge) / max(-2.0 * edge, 1e-4), 0.0, 1.0)
            * visibility;
        direct += mix(shade, lobe.diffuse, shading) * color;
        light_color += color;
    }
    var rim = vec3<f32>(0.0);
    if programs[2] != 0u {
        rim = base.mtoon_matcap.rgb * maps[2];
    }
    let fresnel = pow(clamp(1.0 - dot(n, v) + base.mtoon_rim.w, 0.0, 1.0), max(base.mtoon_params.w, 1e-5));
    rim = (rim + fresnel * base.mtoon_rim.rgb) * maps[3]
        * mix(vec3<f32>(1.0), light_color + gi, base.mtoon_matcap.w);
    return direct + gi * lobe.diffuse + rim;
}

// One non-mix material: radiance, and how opaque it is at this pixel.
fn shade_leaf(base: Lobe, i: Out, point: TexturePoint, ao: f32) -> vec4<f32> {
    if base.kind == KIND_INVISIBLE {
        return vec4<f32>(0.0);
    }
    if base.kind == KIND_EMISSIVE && view.mode.w != 1u {
        return vec4<f32>(emitted(base, i), 1.0);
    }
    let lobe = resolved_lobe(base, point);
    if view.mode.w == 1u {
        let coverage = select(1.0, gltf_extra.coverage, base.kind == KIND_GLTF);
        return vec4<f32>(lobe.diffuse * coverage, coverage * (1.0 - lobe.transmission));
    }
    // glTF: occlusion darkens indirect light only (the environment's AO),
    // emission adds, and blend coverage comes out premultiplied. One
    // `surface` call site for every leaf.
    let gltf = base.kind == KIND_GLTF;
    let coverage = select(1.0, gltf_extra.coverage, gltf);
    let occlusion = select(ao, ao * gltf_extra.occlusion, gltf);
    var color: vec3<f32>;
    if gltf && (base.flags.x & LOBE_MTOON) != 0u {
        color = mtoon_surface(base, lobe, i, point, occlusion);
    } else {
        color = surface(lobe, i, occlusion);
    }
    if gltf {
        color = (color + gltf_extra.emission) * coverage;
    }
    return vec4<f32>(color, coverage * (1.0 - lobe.transmission));
}

// pbrt's mix picks a child with probability `amount` per ray, so its expected
// radiance is the amount-weighted sum of the children's. Mixes nest, and WGSL
// has no recursion: walk them with a stack. lit::evaluate bounds the leaves
// and rejects cycles.
fn shade_material(root: u32, i: Out, point: TexturePoint, ao: f32) -> vec4<f32> {
    var nodes: array<u32, 16>;
    var weights: array<f32, 16>;
    nodes[0] = root;
    weights[0] = 1.0;
    var depth = 1u;
    var total = vec4<f32>(0.0);
    for (var steps = 0u; depth > 0u && steps < 32u; steps += 1u) {
        depth -= 1u;
        let weight = weights[depth];
        // A draw without a GPU-resident lobe shades as pbrt's default material.
        var lobe: Lobe;
        lobe.diffuse = DEFAULT_ALBEDO;
        if nodes[depth] < view.mode.z {
            lobe = appearances[nodes[depth]];
        }
        if lobe.kind != KIND_MIX {
            total += weight * shade_leaf(lobe, i, point, ao);
            continue;
        }
        let amount = clamp(program_value(lobe.programs_b.y, point).x, 0.0, 1.0);
        if amount < 1.0 {
            nodes[depth] = lobe.programs_b.z;
            weights[depth] = weight * (1.0 - amount);
            depth += 1u;
        }
        if amount > 0.0 {
            nodes[depth] = lobe.programs_b.w;
            weights[depth] = weight * amount;
            depth += 1u;
        }
    }
    return total;
}

fn shade_draw(i: Out, point: TexturePoint, ao: f32) -> vec4<f32> {
    // Cutout at the coverage's majority: pbrt decides partial alpha per ray, and
    // filtered edges of a binary mask are partial too. lit::evaluate notes it.
    if i.alpha != 0u && program_value(i.alpha, point).x < 0.5 {
        discard;
    }
    if i.appearance < view.mode.z && appearances[i.appearance].kind == KIND_INVISIBLE {
        discard;
    }
    return shade_material(i.appearance, i, point, ao);
}

fn texture_point(i: Out) -> TexturePoint {
    var point = TexturePoint(
        // The mesh's own normal: a normal map's tangent frame sits on it.
        i.uv, dpdx(i.uv), dpdy(i.uv), normalize(i.normal) * i.mesh_side,
        i.world, dpdx(i.world), dpdy(i.world),
    );
    if i.appearance < view.mode.z {
        let lobe = appearances[i.appearance];
        if (lobe.flags.x & LOBE_MTOON) != 0u && any(lobe.mtoon_uv.xyz != vec3<f32>(0.0)) {
            point = mtoon_uv_animation(lobe, point);
        }
    }
    return point;
}

// VRM MToon 1.0 UV animation, as three-vrm draws it: the mask's blue scales
// both; rotate about the UV center, then scroll. Every map but the matcap
// samples the moved UV.
fn mtoon_uv_animation(lobe: Lobe, point: TexturePoint) -> TexturePoint {
    var mask = 1.0;
    if lobe.programs_d.y != 0u {
        // Export reads the mask image's blue as a float texture.
        mask = program_value(lobe.programs_d.y, point).x;
    }
    let t = view.ao.y * mask;
    let phase = lobe.mtoon_uv.z * t;
    let c = cos(phase);
    let s = sin(phase);
    // GLSL's mat2(c, -s, s, c) is column-major: this is the same matrix.
    let rotate = mat2x2<f32>(c, -s, s, c);
    // Import stores v as 1 - v; move in glTF's UV space and flip back.
    let flip = vec2<f32>(1.0, -1.0);
    let gltf_uv = vec2<f32>(point.uv.x, 1.0 - point.uv.y);
    let moved = rotate * (gltf_uv - 0.5) + 0.5 + lobe.mtoon_uv.xy * t;
    var out = point;
    out.uv = vec2<f32>(moved.x, 1.0 - moved.y);
    out.uv_dx = flip * (rotate * (flip * point.uv_dx));
    out.uv_dy = flip * (rotate * (flip * point.uv_dy));
    return out;
}

@fragment fn fs_lit(i: Out) -> Fragment {
    let point = texture_point(i);
    var out: Fragment;
    let ao = textureLoad(ao_map, vec2<i32>(i.clip.xy), 0).x;
    out.color = vec4<f32>(shade_draw(i, point, ao).rgb, 1.0);
    out.pick = i.pick;
    return out;
}

// Glass: its reflection, premultiplied, with alpha = 1 − transmission so
// the blend lets the transmitted share of what is behind through (no
// refraction).
@fragment fn fs_lit_transparent(i: Out) -> Fragment {
    let point = texture_point(i);
    var out: Fragment;
    // Glass and transmitting mixes are outside PreZ: no AO.
    out.color = shade_draw(i, point, 1.0);
    // Nothing here at all, as where a mix selects an invisible material: leave
    // the pick and depth to what is behind. Fully clear glass still adds its
    // reflection (alpha 0, color not), so it stays.
    if out.color.a <= 0.0 && all(out.color.rgb <= vec3<f32>(0.0)) {
        discard;
    }
    out.pick = i.pick;
    return out;
}

// PreZ: the depth the opaque Lit draw then tests `Equal`, and the eye-facing
// interpolated normal (world axes, Rgb10a2Unorm) for screen-space AO. Draws
// without alpha use `fs_prez` and skip the texture VM.
// The facet decides which side faces the eye, not the interpolated normal,
// which leans away at a tessellated silhouette.
fn prez_normal(i: Out, facet: vec3<f32>) -> vec4<f32> {
    var n = normalize(i.normal);
    if dot(n, facet) * dot(facet, -i.world) < 0.0 {
        n = -n;
    }
    return vec4<f32>(n * 0.5 + 0.5, 1.0);
}

fn prez_facet(i: Out) -> vec3<f32> {
    return cross(dpdx(i.world), dpdy(i.world));
}

@fragment fn fs_prez(i: Out) -> @location(0) vec4<f32> {
    return prez_normal(i, prez_facet(i));
}

@fragment fn fs_prez_alpha(i: Out) -> @location(0) vec4<f32> {
    let facet = prez_facet(i);
    if program_value(i.alpha, texture_point(i)).x < 0.5 {
        discard;
    }
    return prez_normal(i, facet);
}

// MToon outline: the inverted hull. The mesh is pushed out along its own
// normal by the outline width (world: scene units; screen: a share of the
// view's height at that depth) and only its faces turned away from the eye
// are kept, which leaves a rim outside the silhouette whatever the winding.
@vertex fn vs_outline(
    @location(0) position: vec3<f32>, @location(1) nominal: vec3<f32>, @location(2) texel: vec2<f32>,
    @location(3) w0: vec4<f32>, @location(4) w1: vec4<f32>, @location(5) w2: vec4<f32>,
    @location(6) n0: vec4<f32>, @location(7) n1: vec4<f32>, @location(8) n2: vec4<f32>,
    @location(9) info: vec4<u32>,
) -> Out {
    var out = vertex_out(position, nominal, texel, w0, w1, w2, n0, n1, n2, info);
    var lobe: Lobe;
    if out.appearance < view.mode.z {
        lobe = appearances[out.appearance];
    }
    let mode = lobe.mtoon_outline_width.y;
    var width = lobe.mtoon_outline_width.x;
    if lobe.programs_d.x != 0u {
        let at = TexturePoint(texel, vec2<f32>(0.0), vec2<f32>(0.0), out.normal, out.world, vec3<f32>(0.0), vec3<f32>(0.0));
        width *= program_value(lobe.programs_d.x, at).x;
    }
    if mode > 1.5 {
        // The view's height at this depth: 2 · depth · tan(fov/2), the
        // length of `ray_up`.
        width *= 2.0 * max(dot(out.world, view.ray_forward.xyz), 0.0) * length(view.ray_up.xyz);
    }
    if mode < 0.5 {
        width = 0.0;
    }
    out.world = out.world + out.normal * out.mesh_side * width;
    out.clip = view.projection * vec4<f32>(out.world, 1.0);
    return out;
}

@fragment fn fs_outline(i: Out) -> Fragment {
    // The hull's near side would cover the model: keep the far side only.
    if dot(i.normal * i.mesh_side, -i.world) > 0.0 {
        discard;
    }
    let point = texture_point(i);
    if i.alpha != 0u && program_value(i.alpha, point).x < 0.5 {
        discard;
    }
    var lobe: Lobe;
    if i.appearance < view.mode.z {
        lobe = appearances[i.appearance];
    }
    // Lit color for the lighting mix: the base color factor under the
    // lights' irradiance (no maps, no toon step).
    var irradiance = vec3<f32>(0.0);
    let n = normalize(i.normal * i.mesh_side);
    for (var index = 0u; index < view.mode.y; index = index + 1u) {
        irradiance += light_irradiance(lights[index], i.world, n);
    }
    let lit = lobe.diffuse * irradiance / PI;
    var out: Fragment;
    out.color = vec4<f32>(lobe.mtoon_outline.rgb * mix(vec3<f32>(1.0), lit, lobe.mtoon_outline.w), 1.0);
    out.pick = i.pick;
    return out;
}
