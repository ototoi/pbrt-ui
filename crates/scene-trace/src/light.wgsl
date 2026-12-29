// Light sampling: points on shapes, and the lights that are not shapes.

// `GpuLight` in lights.rs.
struct Light {
    // Rows; w is 0.
    light_from_world: array<vec4<f32>, 3>,
    // Relative to the eye; the direction towards a distant light.
    position: vec3<f32>,
    kind: u32,
    radiance: Spectrum,
    // Of a spot: where its falloff ends and starts.
    cosines: vec2<f32>,
    image: u32,
    // How likely light sampling picks it.
    choice: f32,
    // Columns and rows of a sky's table, and its first entry.
    cells: vec2<u32>,
    first_cell: u32,
    pad0: u32,
}
struct SkyCell {
    threshold: f32,
    alias_index: u32,
    share: f32,
}
// The infinite lights first.
@group(0) @binding(11) var<storage, read> lights: array<Light>;
@group(0) @binding(12) var<storage, read> sky_cells: array<SkyCell>;

override USES_LIGHTS: bool;
// How many lights to weigh against each other for one shadow ray. Of 1,
// 2, 4, 8 and 16, 4 was the best for the time over three scenes together;
// where the noise comes from later bounces, 1 was 10% better.
const CANDIDATES = 4u;

// In LightTriangle::draw: `primitive` is an index into `lights`.
const OTHER_LIGHT = 0xffffffffu;
const LIGHT_SPOT = 1u;
const LIGHT_DISTANT = 2u;
const LIGHT_EVEN_SKY = 3u;
const LIGHT_SKY_IMAGE = 4u;
const PI_4 = 0.78539816339;

struct Candidate {
    direction: vec3<f32>,
    // The point to reach, unless `far`.
    end: vec3<f32>,
    far: bool,
    radiance: vec4<f32>,
    // Over solid angle, with the choice of the light; 0 for no light.
    pdf: f32,
    // Rays that scatter cannot find it.
    only_here: bool,
}

// pbrt's EqualAreaSphereToSquare and its inverse.
fn sphere_to_square(d: vec3<f32>) -> vec2<f32> {
    let a = abs(d);
    let r = sqrt(max(1.0 - a.z, 0.0));
    var v = 0.0;
    if any(a.xy > vec2(0.0)) { v = atan2(a.y, a.x) * r / (2.0 * PI_4); }
    var uv = vec2(r - v, v);
    if d.z < 0.0 { uv = 1.0 - uv.yx; }
    return 0.5 + 0.5 * select(uv, -uv, d.xy < vec2(0.0));
}

fn square_to_sphere(square: vec2<f32>) -> vec3<f32> {
    let uv = 2.0 * square - 1.0;
    let p = abs(uv);
    let inside = 1.0 - (p.x + p.y);
    let r = 1.0 - abs(inside);
    var phi = PI_4;
    if r != 0.0 { phi = ((p.y - p.x) / r + 1.0) * PI_4; }
    let z = select(r * r - 1.0, 1.0 - r * r, inside >= 0.0);
    let xy = vec2(cos(phi), sin(phi)) * r * sqrt(max(2.0 - r * r, 0.0));
    return vec3(select(xy, -xy, uv < vec2(0.0)), z);
}

// The world's `direction` in the light's space, where it has the length 1.
fn towards_light(light: u32, direction: vec3<f32>) -> vec3<f32> {
    let m = lights[light].light_from_world;
    return normalize(vec3(dot(m[0].xyz, direction), dot(m[1].xyz, direction), dot(m[2].xyz, direction)));
}

fn sky_texel(light: u32, square: vec2<f32>, wavelengths: vec4<f32>) -> vec4<f32> {
    let image = lights[light].image;
    let size = textureDimensions(images[image]);
    let at = min(vec2<u32>(square * vec2<f32>(size)), size - 1u);
    path_wavelengths = wavelengths;
    return image_color(textureLoad(images[image], at, 0).rgb, UNBOUNDED)
        * evaluate(lights[light].radiance, wavelengths);
}

// All that a ray sees which leaves the scene. `bsdf_pdf` is 0 where light
// sampling cannot find it.
fn sky(direction: vec3<f32>, bsdf_pdf: f32, wavelengths: vec4<f32>) -> vec4<f32> {
    var sum = vec4(0.0);
    for (var i = 0u; i < params.skies; i += 1u) {
        if lights[i].kind == LIGHT_EVEN_SKY {
            sum += evaluate(lights[i].radiance, wavelengths);
            continue;
        }
        let square = sphere_to_square(towards_light(i, direction));
        var weight = 1.0;
        if bsdf_pdf > 0.0 && lights[i].choice > 0.0 {
            let size = lights[i].cells;
            let cell = min(vec2<u32>(square * vec2<f32>(size)), size - 1u);
            let share = sky_cells[lights[i].first_cell + cell.y * size.x + cell.x].share;
            let pdf = lights[i].choice * share / (16.0 * PI_4);
            weight = power_heuristic(f32(CANDIDATES) * pdf / bsdf_pdf);
        }
        sum += weight * sky_texel(i, square, wavelengths);
    }
    return sum;
}

fn sky_candidate(light: u32, u: vec2<f32>, wavelengths: vec4<f32>) -> Candidate {
    let size = lights[light].cells;
    let count = size.x * size.y;
    // `random` has 24 bits: enough for the cell, so take the place in it anew.
    let v = random();
    var cell = min(u32(u.x * f32(count)), count - 1u);
    let first = lights[light].first_cell;
    if u.y >= sky_cells[first + cell].threshold { cell = sky_cells[first + cell].alias_index; }
    let square = (vec2(f32(cell % size.x), f32(cell / size.x)) + v.xy) / vec2<f32>(size);
    let m = lights[light].light_from_world;
    let local = square_to_sphere(square);
    // Only turned, mirrored and evenly scaled skies are sampled: the
    // transpose is the inverse, but for the length.
    let direction = normalize(local.x * m[0].xyz + local.y * m[1].xyz + local.z * m[2].xyz);
    let pdf = lights[light].choice * sky_cells[first + cell].share / (16.0 * PI_4);
    return Candidate(direction, vec3(0.0), true, sky_texel(light, square, wavelengths), pdf, false);
}

fn other_candidate(light: u32, s: Surface, u: vec2<f32>, wavelengths: vec4<f32>) -> Candidate {
    let kind = lights[light].kind;
    if kind == LIGHT_SKY_IMAGE { return sky_candidate(light, u, wavelengths); }
    let choice = lights[light].choice;
    let strength = evaluate(lights[light].radiance, wavelengths);
    if kind == LIGHT_DISTANT {
        return Candidate(lights[light].position, vec3(0.0), true, strength, choice, true);
    }
    let end = lights[light].position;
    let to_light = end - s.position;
    let distance2 = dot(to_light, to_light);
    if !(distance2 > 0.0) { return Candidate(); }
    let direction = to_light / sqrt(distance2);
    var out = Candidate(direction, end, false, strength / distance2, choice, true);
    if kind == LIGHT_SPOT {
        let cosine = towards_light(light, -direction).z;
        let ends = lights[light].cosines;
        // pbrt's SmoothStep, which is a step when both ends are the same.
        var t = select(0.0, 1.0, cosine >= ends.x);
        if ends.x != ends.y { t = clamp((cosine - ends.x) / (ends.y - ends.x), 0.0, 1.0); }
        out.radiance *= t * t * (3.0 - 2.0 * t);
    }
    return out;
}

fn light_candidate(s: Surface, wavelengths: vec4<f32>) -> Candidate {
    let u = random();
    let at = min(u32(u.x * f32(params.lights)), params.lights - 1u);
    var light = light_triangles[at];
    if u.y >= light.threshold { light = light_triangles[light.alias_index]; }
    if USES_LIGHTS && light.draw == OTHER_LIGHT {
        return other_candidate(light.primitive, s, u.zw, wavelengths);
    }
    let root = sqrt(u.z);
    let point = surface(light.draw, light.primitive, vec3(1.0 - root, root * (1.0 - u.w), root * u.w));
    let to_light = point.position - s.position;
    let distance2 = dot(to_light, to_light);
    if !(distance2 > 0.0) { return Candidate(); }
    let direction = to_light / sqrt(distance2);
    let light_cosine = abs(dot(point.geometric, direction));
    if !(light_cosine > 0.0) { return Candidate(); }
    let light_out = emitted(light.draw, point, -direction, wavelengths);
    let hidden = (draws[light.draw].flags & FLAG_HIDDEN) != 0u;
    let pdf = light_out.area_pdf * distance2 / light_cosine;
    return Candidate(direction, leave(point, -direction), false, light_out.radiance, pdf, hidden);
}

// Light arriving at `s`, times f and the cosine: resampled importance
// sampling. Of all candidates one is kept, in proportion to what it would
// give unshadowed, and only that one needs a shadow ray.
fn sample_light(s: Surface, frame: mat3x3<f32>, bsdf: Bsdf, wo: vec3<f32>, wavelengths: vec4<f32>) -> vec4<f32> {
    if params.lights == 0u { return vec4(0.0); }
    var sum = 0.0;
    var kept: Candidate;
    // What the kept one gives, over its mean.
    var value = vec4(0.0);
    var kept_size = 1.0;
    for (var i = 0u; i < CANDIDATES; i += 1u) {
        let candidate = light_candidate(s, wavelengths);
        if !(candidate.pdf > 0.0) { continue; }
        let wi = candidate.direction * frame;
        var scattered: BsdfValue;
        if is_coated(bsdf) { scattered = coat_guess(bsdf, wo, wi); } else { scattered = bsdf_evaluate(bsdf, wo, wi); }
        if !(scattered.pdf > 0.0) { continue; }
        var arriving = scattered.f * abs(wi.z) * candidate.radiance;
        if !candidate.only_here {
            // The weight a ray that scatters there leaves over.
            arriving *= power_heuristic(scattered.pdf / (f32(CANDIDATES) * candidate.pdf));
        }
        let size = 0.25 * dot(arriving, vec4(1.0));
        let share = size / candidate.pdf;
        if !(share > 0.0) { continue; }
        sum += share;
        if random().x * sum < share {
            kept = candidate;
            value = arriving / size;
            kept_size = size;
        }
    }
    if !(sum > 0.0) { return vec4(0.0); }
    let origin = leave(s, kept.direction);
    if kept.far {
        if blocked(origin, kept.direction, 1e30) { return vec4(0.0); }
    } else if blocked(origin, kept.end - origin, 0.9999) {
        return vec4(0.0);
    }
    if is_coated(bsdf) {
        // The guess has chosen; the light it stands for is the walk's.
        let wi = kept.direction * frame;
        var weight = 1.0;
        if !kept.only_here {
            weight = power_heuristic(coat_pdf(bsdf, wo, wi) / (f32(CANDIDATES) * kept.pdf));
        }
        value = coat_value(bsdf, wo, wi) * abs(wi.z) * kept.radiance * weight / kept_size;
    }
    return value * sum / f32(CANDIDATES);
}
