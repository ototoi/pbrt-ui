// ReSTIR DI (Bitterli et al. 2020), over time only: while the view moves, the
// light sample that the frame before kept for the same place takes part in the
// choice again. Samples of the pixels around it were not worth their time.
//
// A sample is kept as the numbers it was made from (`LightSample`), whose
// density is the same for every surface: reusing one needs no Jacobian.

// The pipelines of still pictures leave all of this out.
override REUSES: bool;

struct Reservoir {
    // The surface, relative to that frame's eye.
    position: vec3<f32>,
    // Its shading normal, on the side it was seen from.
    normal: u32,
    place: vec2<f32>,
    entry: u32,
    // An estimate of one over the density of the sample. 0 where the light
    // turned out to be hidden, which has less noise, but not while shapes move
    // (`KEEPS_HIDDEN`): their old shadows would stay.
    weight: f32,
    // How many frames it stands for; 0 for no surface.
    confidence: f32,
    pad0: u32,
    pad1: u32,
    pad2: u32,
}
@group(0) @binding(13) var<storage, read> history: array<Reservoir>;
@group(0) @binding(14) var<storage, read_write> reservoirs: array<Reservoir>;

fn reservoir_index() -> u32 {
    return pixel.y * params.view.size.x + pixel.x;
}

fn pack_direction(d: vec3<f32>) -> u32 {
    let p = d.xy / (abs(d.x) + abs(d.y) + abs(d.z));
    let folded = (1.0 - abs(p.yx)) * select(vec2(-1.0), vec2(1.0), p >= vec2(0.0));
    return pack2x16snorm(select(folded, p, d.z >= 0.0));
}

fn unpack_direction(packed: u32) -> vec3<f32> {
    let p = unpack2x16snorm(packed);
    let z = 1.0 - abs(p.x) - abs(p.y);
    let fold = max(-z, 0.0);
    return normalize(vec3(p - select(vec2(-fold), vec2(fold), p >= vec2(0.0)), z));
}

// What the frame before kept at `position`, which is relative to its eye.
fn kept_before(position: vec3<f32>, normal: vec3<f32>) -> Reservoir {
    let view = params.previous;
    let depth = dot(position, view.forward.xyz);
    if !(depth > 0.0) { return Reservoir(); }
    let x = dot(position, view.right.xyz) / (dot(view.right.xyz, view.right.xyz) * depth);
    let y = dot(position, view.up.xyz) / (dot(view.up.xyz, view.up.xyz) * depth);
    let at = (vec2(x, -y) * 0.5 + 0.5) * vec2<f32>(view.size);
    if !all(at >= vec2(0.0)) || !all(at < vec2<f32>(view.size)) { return Reservoir(); }
    let old = history[u32(at.y) * view.size.x + u32(at.x)];
    if dot(unpack_direction(old.normal), normal) < 0.9
        || abs(dot(old.position - position, normal)) > 0.01 * length(position) { return Reservoir(); }
    return old;
}

// Let the frame before take part in `choice`, and keep the result but for its
// weight, which needs the shadow ray.
fn reuse(choice: ptr<function, Choice>, s: Surface, frame: mat3x3<f32>, bsdf: Bsdf, wo: vec3<f32>, wavelengths: vec4<f32>) {
    let normal = select(frame[2], -frame[2], wo.z < 0.0);
    var confidence = 0.0;
    if params.history_cap > 0.0 {
        let old = kept_before(s.position + params.eye_moved.xyz, normal);
        // shortcut: a place that was in the shadow of a light counts in full
        // even where this pixel is not: shadow edges are a little too dark
        // while the view moves. A shadow ray from the old place tells, but
        // took more time than it saved.
        confidence = min(old.confidence, params.history_cap);
        if confidence > 0.0 && old.weight > 0.0 {
            let sample = LightSample(old.entry, old.place);
            let candidate = light_candidate(sample, s.position, wavelengths);
            let value = unshadowed(candidate, frame, bsdf, wo);
            let size = 0.25 * dot(value, vec4(1.0));
            let share = confidence * size * old.weight;
            if share > 0.0 {
                (*choice).sum += share;
                if random().x * (*choice).sum < share {
                    (*choice).sample = sample;
                    (*choice).candidate = candidate;
                    (*choice).value = value;
                    (*choice).size = size;
                }
            }
        }
    }
    confidence += 1.0;
    (*choice).sum /= confidence;
    let sample = (*choice).sample;
    reservoirs[reservoir_index()] = Reservoir(
        s.position, pack_direction(normal), sample.place, sample.entry, 0.0, confidence, 0u, 0u, 0u,
    );
}
