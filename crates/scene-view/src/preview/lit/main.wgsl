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
    var color = surface(lobe, i, select(ao, ao * gltf_extra.occlusion, gltf));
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
    return TexturePoint(
        // The mesh's own normal: a normal map's tangent frame sits on it.
        i.uv, dpdx(i.uv), dpdy(i.uv), normalize(i.normal) * i.mesh_side,
        i.world, dpdx(i.world), dpdy(i.world),
    );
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
