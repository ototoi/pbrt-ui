//! The viewer camera as the ray uniform.
use protocol::view::{Camera, camera_is_valid};

const MAX_SIDE: u32 = 16_384;
const MAX_PIXELS: u64 = 12_000_000;

/// `View` in common.wgsl.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, bytemuck::Pod, bytemuck::Zeroable)]
pub(crate) struct Params {
    pub forward: [f32; 4],
    /// Scaled so `forward + x * right + y * up` reaches the image edges at ±1.
    pub right: [f32; 4],
    pub up: [f32; 4],
    pub size: [u32; 2],
    /// What the image shows: 0 = normals, 1 = albedo.
    pub kind: u32,
    /// 1 when the scene has interface shapes, which only picking sees.
    pub interfaces: u32,
}

pub(crate) fn params(camera: &Camera, size: [u32; 2]) -> Result<Params, String> {
    let [width, height] = size;
    if width == 0
        || height == 0
        || width.max(height) > MAX_SIDE
        || u64::from(width) * u64::from(height) > MAX_PIXELS
    {
        return Err(format!("cannot trace an image of {width}x{height} pixels"));
    }
    if !camera_is_valid(camera) {
        return Err("invalid viewer camera".into());
    }
    // pbrt's left-handed LookAt, as scene-view frames it.
    let forward = normalize(std::array::from_fn(|i| camera.target[i] - camera.eye[i]));
    let right = normalize(cross(camera.up, forward));
    let up = cross(forward, right);
    let ty = (camera.fov_y_degrees.to_radians() / 2.).tan();
    let tx = f64::from(width) / f64::from(height) * ty;
    let tx = if camera.mirror { -tx } else { tx };
    let row = |v: [f64; 3], scale: f64| {
        let [x, y, z] = v.map(|v| (v * scale) as f32);
        [x, y, z, 0.]
    };
    Ok(Params {
        forward: row(forward, 1.),
        right: row(right, tx),
        up: row(up, ty),
        size,
        kind: 0,
        interfaces: 0,
    })
}

/// `camera_is_valid` rules out a zero length.
fn normalize(v: [f64; 3]) -> [f64; 3] {
    let length = v.iter().map(|v| v * v).sum::<f64>().sqrt();
    v.map(|v| v / length)
}

pub(crate) fn cross(a: [f64; 3], b: [f64; 3]) -> [f64; 3] {
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
}
