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

// What light sampling picked: an entry of `light_triangles`, and where on it.
// The same numbers mean the same point for every surface.
struct LightSample {
    entry: u32,
    // Of an image, on its square.
    place: vec2<f32>,
}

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

// How likely light sampling picks this direction, over solid angle.
fn sky_pdf(light: u32, square: vec2<f32>) -> f32 {
    let size = lights[light].cells;
    let cell = min(vec2<u32>(square * vec2<f32>(size)), size - 1u);
    let share = sky_cells[lights[light].first_cell + cell.y * size.x + cell.x].share;
    return lights[light].choice * share / (16.0 * PI_4);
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
            weight = power_heuristic(f32(CANDIDATES) * sky_pdf(i, square) / bsdf_pdf);
        }
        sum += weight * sky_texel(i, square, wavelengths);
    }
    return sum;
}

// A place on the square of the sky `light`.
fn draw_sky(light: u32, u: vec2<f32>) -> vec2<f32> {
    let size = lights[light].cells;
    let count = size.x * size.y;
    // `random` has 24 bits: enough for the cell, so take the place in it anew.
    let v = random();
    var cell = min(u32(u.x * f32(count)), count - 1u);
    let first = lights[light].first_cell;
    if u.y >= sky_cells[first + cell].threshold { cell = sky_cells[first + cell].alias_index; }
    return (vec2(f32(cell % size.x), f32(cell / size.x)) + v.xy) / vec2<f32>(size);
}

fn draw_light() -> LightSample {
    let u = random();
    var at = min(u32(u.x * f32(params.lights)), params.lights - 1u);
    if u.y >= light_triangles[at].threshold { at = light_triangles[at].alias_index; }
    var place = u.zw;
    if USES_LIGHTS && light_triangles[at].draw == OTHER_LIGHT {
        let light = light_triangles[at].primitive;
        if lights[light].kind == LIGHT_SKY_IMAGE { place = draw_sky(light, place); }
    }
    return LightSample(at, place);
}

fn sky_candidate(light: u32, square: vec2<f32>, wavelengths: vec4<f32>) -> Candidate {
    let m = lights[light].light_from_world;
    let local = square_to_sphere(square);
    // Only turned, mirrored and evenly scaled skies are sampled: the
    // transpose is the inverse, but for the length.
    let direction = normalize(local.x * m[0].xyz + local.y * m[1].xyz + local.z * m[2].xyz);
    return Candidate(direction, vec3(0.0), true, sky_texel(light, square, wavelengths), sky_pdf(light, square), false);
}

fn other_candidate(light: u32, position: vec3<f32>, place: vec2<f32>, wavelengths: vec4<f32>) -> Candidate {
    let kind = lights[light].kind;
    if kind == LIGHT_SKY_IMAGE { return sky_candidate(light, place, wavelengths); }
    let choice = lights[light].choice;
    let strength = evaluate(lights[light].radiance, wavelengths);
    if kind == LIGHT_DISTANT {
        return Candidate(lights[light].position, vec3(0.0), true, strength, choice, true);
    }
    let end = lights[light].position;
    let to_light = end - position;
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

// The light of `sample` as it arrives at `position`.
fn light_candidate(sample: LightSample, position: vec3<f32>, wavelengths: vec4<f32>) -> Candidate {
    let light = light_triangles[sample.entry];
    if USES_LIGHTS && light.draw == OTHER_LIGHT {
        return other_candidate(light.primitive, position, sample.place, wavelengths);
    }
    let root = sqrt(sample.place.x);
    let weights = vec3(1.0 - root, root * (1.0 - sample.place.y), root * sample.place.y);
    let point = surface(light.draw, light.primitive, weights);
    let to_light = point.position - position;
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

// What `candidate` gives if nothing is in its way: f, the cosine and the
// light over its density, times the weight a ray that scatters there leaves
// over. A guess for coats and measured materials.
fn unshadowed(candidate: Candidate, frame: mat3x3<f32>, bsdf: Bsdf, wo: vec3<f32>) -> vec4<f32> {
    if !(candidate.pdf > 0.0) { return vec4(0.0); }
    let wi = candidate.direction * frame;
    var scattered: BsdfValue;
    if is_coated(bsdf) { scattered = coat_guess(bsdf, wo, wi); }
    else if USES_MEASURED && bsdf.kind == KIND_MEASURED { scattered = measured_guess(wo, wi); }
    else { scattered = bsdf_evaluate(bsdf, wo, wi); }
    if !(scattered.pdf > 0.0) { return vec4(0.0); }
    var weight = 1.0;
    if !candidate.only_here {
        weight = power_heuristic(scattered.pdf / (f32(CANDIDATES) * candidate.pdf));
    }
    return scattered.f * abs(wi.z) * candidate.radiance * (weight / candidate.pdf);
}

fn hidden(origin: vec3<f32>, candidate: Candidate) -> bool {
    if candidate.far { return blocked(origin, candidate.direction, 1e30); }
    return blocked(origin, candidate.end - origin, 0.9999);
}

// The one kept of several samples, in proportion to what each would give
// unshadowed.
struct Choice {
    sample: LightSample,
    candidate: Candidate,
    // What it gives unshadowed, and the mean of that.
    value: vec4<f32>,
    size: f32,
    // Of the sizes of all, over their number; 0 when none gives anything.
    sum: f32,
}

// Resampled importance sampling: only the kept one needs a shadow ray.
fn choose_light(s: Surface, frame: mat3x3<f32>, bsdf: Bsdf, wo: vec3<f32>, wavelengths: vec4<f32>) -> Choice {
    var out: Choice;
    for (var i = 0u; i < CANDIDATES; i += 1u) {
        let sample = draw_light();
        let candidate = light_candidate(sample, s.position, wavelengths);
        let value = unshadowed(candidate, frame, bsdf, wo);
        let size = 0.25 * dot(value, vec4(1.0));
        if !(size > 0.0) { continue; }
        out.sum += size;
        if random().x * out.sum < size {
            out.sample = sample;
            out.candidate = candidate;
            out.value = value;
            out.size = size;
        }
    }
    out.sum /= f32(CANDIDATES);
    return out;
}

// The light of the kept sample, which nothing is in the way of.
fn shaded(choice: Choice, frame: mat3x3<f32>, bsdf: Bsdf, wo: vec3<f32>) -> vec4<f32> {
    let is_measured = USES_MEASURED && bsdf.kind == KIND_MEASURED;
    if !is_coated(bsdf) && !is_measured { return choice.value; }
    // The guess has chosen; the light it stands for is the walk's or the tables'.
    let kept = choice.candidate;
    let wi = kept.direction * frame;
    var scattered: BsdfValue;
    if is_measured { scattered = measured_value(wo, wi); }
    else {
        scattered.f = coat_value(bsdf, wo, wi);
        if !kept.only_here { scattered.pdf = coat_pdf(bsdf, wo, wi); }
    }
    var weight = 1.0;
    if !kept.only_here { weight = power_heuristic(scattered.pdf / (f32(CANDIDATES) * kept.pdf)); }
    return scattered.f * abs(wi.z) * kept.radiance * (weight / kept.pdf);
}

// Light arriving at `s`, times f and the cosine. `reuses` for the first
// surface of a pixel, where the frame before may help.
fn sample_light(s: Surface, frame: mat3x3<f32>, bsdf: Bsdf, wo: vec3<f32>, wavelengths: vec4<f32>, reuses: bool) -> vec4<f32> {
    if params.lights == 0u { return vec4(0.0); }
    var choice = choose_light(s, frame, bsdf, wo, wavelengths);
    if REUSES && reuses { reuse(&choice, s, frame, bsdf, wo, wavelengths); }
    if !(choice.sum > 0.0) { return vec4(0.0); }
    let weight = choice.sum / choice.size;
    let is_hidden = hidden(leave(s, choice.candidate.direction), choice.candidate);
    if REUSES && reuses && (!is_hidden || (params.flags & KEEPS_HIDDEN) != 0u) {
        reservoirs[reservoir_index()].weight = weight;
    }
    if is_hidden { return vec4(0.0); }
    return shaded(choice, frame, bsdf, wo) * weight;
}
