//! Object-space GPU mesh cache entries and checked source conversion.
use super::reduced;
use protocol::geometry::{
    DrawRecord, MeshRecord, check_blob_header, read_f32x2_array, read_f32x3_array, read_indices,
};
use protocol::preview_update::DeformedMesh;
use std::collections::{BTreeMap, BTreeSet};
use wgpu::util::DeviceExt;

pub(super) const MAX_UPLOAD_BYTES: u64 = 512 * 1024 * 1024;
/// `PreparedMesh::read`'s error when the mesh does not fit the budget left;
/// the caller then shows the mesh as its bounding box.
pub(super) const OVER_BUDGET: &str = "preview mesh exceeds the GPU upload limit";

#[repr(C)]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
pub(super) struct Vertex {
    pub(super) position: [f32; 3],
    pub(super) normal: [f32; 3],
    /// Texture coordinates for the lit preview; (0, 0) when the mesh has none.
    pub(super) uv: [f32; 2],
}

#[derive(Clone)]
pub(super) struct Mesh {
    pub(super) edition: u64,
    pub(super) vertices: wgpu::Buffer,
    pub(super) triangles: wgpu::Buffer,
    /// Wireframe edges, built the first time Wireframe draws the mesh.
    pub(super) lines: Option<wgpu::Buffer>,
    /// The edge buffer could not be allocated; Wireframe skips the mesh.
    lines_failed: bool,
    pub(super) triangle_count: u32,
    pub(super) line_count: u32,
    pub(super) extent: [f64; 3],
    /// Center of the mesh-local bounding box, for sorting glass by depth.
    pub(super) center: [f64; 3],
    pub(super) bytes: u64,
    /// Drawn as its bounding box: the mesh did not fit the upload budget.
    pub(super) proxy: bool,
    /// Bind-pose vertices and bounds, kept so a frame can rewrite the
    /// existing buffer for skinning and restore it when the pose goes back.
    base_vertices: Vec<Vertex>,
    base_extent: [f64; 3],
    base_center: [f64; 3],
    triangle_indices: Vec<u32>,
    deformed: bool,
    /// Copies with fewer triangles, finest first; `None` until a scene heavy
    /// enough to need them draws the mesh.
    reduced: Option<Vec<Level>>,
    /// Longest side of the bind-pose bounding box.
    size: f32,
}

#[derive(Clone)]
struct Level {
    cells: u32,
    vertices: wgpu::Buffer,
    triangles: wgpu::Buffer,
    count: u32,
}

/// How one draw is drawn in a frame.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(super) enum Detail {
    #[default]
    Full,
    Level(usize),
    OffScreen,
}

impl Mesh {
    /// Whether `set_reduced` was never called.
    pub(super) fn needs_reduced(&self) -> bool {
        self.reduced.is_none()
    }

    pub(super) fn reduce(&self) -> Vec<reduced::Reduced> {
        reduced::levels(&self.base_vertices, &self.triangle_indices)
    }

    pub(super) fn set_reduced(&mut self, device: &wgpu::Device, levels: Vec<reduced::Reduced>) {
        let buffer = |contents: &[u8], usage| {
            device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
                label: Some("preview-mesh-reduced"),
                contents,
                usage,
            })
        };
        let levels = levels.into_iter().map(|level| Level {
            cells: level.cells,
            vertices: buffer(
                bytemuck::cast_slice(&level.vertices),
                wgpu::BufferUsages::VERTEX,
            ),
            triangles: buffer(
                bytemuck::cast_slice(&level.indices),
                wgpu::BufferUsages::INDEX,
            ),
            count: level.indices.len() as u32,
        });
        self.reduced = Some(levels.collect());
        self.size = reduced::bounds(&self.base_vertices).1;
    }

    /// The coarsest copy whose cells stay within a pixel. `rows` places the
    /// mesh relative to the eye; `view` holds the camera's right, up and
    /// forward vectors, the first two divided by the tangents of the half
    /// angles.
    pub(super) fn detail(&self, rows: &[[f32; 4]; 3], view: &[[f32; 3]; 3], height: u32) -> Detail {
        let Some(levels) = self.reduced.as_ref().filter(|_| !self.deformed) else {
            return Detail::Full;
        };
        let dot = |a: [f32; 3], b: [f32; 3]| (0..3).map(|i| a[i] * b[i]).sum::<f32>();
        let center: [f32; 3] = std::array::from_fn(|r| {
            (0..3)
                .map(|c| rows[r][c] * self.center[c] as f32)
                .sum::<f32>()
                + rows[r][3]
        });
        let column = |c: usize| (0..3).map(|r| rows[r][c] * rows[r][c]).sum::<f32>();
        let columns = [column(0), column(1), column(2)];
        // The largest stretch in any direction is at most this.
        let stretch = columns.iter().sum::<f32>().sqrt();
        let radius = stretch * self.size * 0.5 * 3f32.sqrt();
        let [right, up, forward] = *view;
        for side in [right, right.map(|v| -v), up, up.map(|v| -v)] {
            let plane: [f32; 3] = std::array::from_fn(|i| forward[i] + side[i]);
            if dot(plane, center) < -radius * dot(plane, plane).sqrt() {
                return Detail::OffScreen;
            }
        }
        let distance = dot(center, center).sqrt() - radius;
        if distance <= 0. {
            return Detail::Full;
        }
        let largest = columns.iter().copied().fold(0f32, f32::max).sqrt() * self.size;
        // `up` is one over the tangent of the half angle.
        let pixels = largest / distance * dot(up, up).sqrt() * height as f32 * 0.5;
        levels
            .iter()
            .rposition(|level| level.cells as f32 >= pixels)
            .map_or(Detail::Full, Detail::Level)
    }

    /// The buffers to draw, or `None` when there is nothing to draw.
    pub(super) fn geometry(&self, detail: Detail) -> Option<(&wgpu::Buffer, &wgpu::Buffer, u32)> {
        let drawn = match detail {
            Detail::Full => (&self.vertices, &self.triangles, self.triangle_count),
            Detail::Level(index) => {
                let level = &self.reduced.as_ref()?[index];
                (&level.vertices, &level.triangles, level.count)
            }
            Detail::OffScreen => return None,
        };
        (drawn.2 > 0).then_some(drawn)
    }

    /// Build the wireframe edge buffer once; `None` when it would not fit
    /// one GPU buffer.
    pub(super) fn ensure_lines(&mut self, device: &wgpu::Device) -> Option<&wgpu::Buffer> {
        if self.lines.is_none() && !self.lines_failed {
            let bytes = self.line_count as u64 * 4;
            if bytes > device.limits().max_buffer_size {
                self.lines_failed = true;
                return None;
            }
            let lines = self
                .triangle_indices
                .as_chunks::<3>()
                .0
                .iter()
                .flat_map(|t| [t[0], t[1], t[1], t[2], t[2], t[0]])
                .collect::<Vec<_>>();
            let scope = device.push_error_scope(wgpu::ErrorFilter::OutOfMemory);
            let buffer = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
                label: Some("preview-mesh-lines"),
                contents: if lines.is_empty() {
                    &[0; 4]
                } else {
                    bytemuck::cast_slice(&lines)
                },
                usage: wgpu::BufferUsages::INDEX,
            });
            if pollster::block_on(scope.pop()).is_some() {
                self.lines_failed = true;
            } else {
                self.lines = Some(buffer);
            }
        }
        self.lines.as_ref()
    }

    pub(super) fn validate_deformed(&self, data: &DeformedMesh) -> Result<(), String> {
        // A proxy box stays a box in every pose.
        if self.proxy {
            return Ok(());
        }
        if data.positions.len() != self.base_vertices.len() {
            return Err("deformed vertex count does not match the mesh".into());
        }
        if !data.normals.is_empty() && data.normals.len() != data.positions.len() {
            return Err("deformed normal count does not match the mesh".into());
        }
        if data
            .positions
            .iter()
            .chain(&data.normals)
            .flatten()
            .any(|value| !value.is_finite())
        {
            return Err("deformed mesh contains nonfinite values".into());
        }
        Ok(())
    }

    /// Rewrite the existing vertex buffer in place: positions and normals
    /// change, UVs, index buffers and pick ids stay exactly as they were.
    pub(super) fn apply_deformed(&mut self, queue: &wgpu::Queue, data: &DeformedMesh) {
        debug_assert!(self.validate_deformed(data).is_ok());
        if self.proxy {
            return;
        }
        let generated;
        let normals = if data.normals.is_empty() {
            // No normals: flat triangles, as in `read`.
            generated = vec![[0f32; 3]; data.positions.len()];
            &generated
        } else {
            &data.normals
        };
        let mut vertices = self.base_vertices.clone();
        for (index, vertex) in vertices.iter_mut().enumerate() {
            vertex.position = data.positions[index];
            vertex.normal = normals[index];
        }
        queue.write_buffer(&self.vertices, 0, bytemuck::cast_slice(&vertices));
        let (extent, center) = extent_center(&data.positions);
        self.extent = extent;
        self.center = center;
        self.deformed = true;
    }

    pub(super) fn restore_bind_pose(&mut self, queue: &wgpu::Queue) -> bool {
        if !self.deformed {
            return false;
        }
        queue.write_buffer(&self.vertices, 0, bytemuck::cast_slice(&self.base_vertices));
        self.extent = self.base_extent;
        self.center = self.base_center;
        self.deformed = false;
        true
    }

    pub(super) fn base_positions(&self) -> Vec<[f32; 3]> {
        self.base_vertices
            .iter()
            .map(|vertex| vertex.position)
            .collect()
    }

    pub(super) fn triangle_indices(&self) -> &[u32] {
        &self.triangle_indices
    }
}

fn extent_center(positions: &[[f32; 3]]) -> ([f64; 3], [f64; 3]) {
    let extent = std::array::from_fn(|axis| {
        positions
            .iter()
            .map(|p| f64::from(p[axis]).abs())
            .fold(0f64, f64::max)
    });
    let center = std::array::from_fn(|axis| {
        let (low, high) = positions
            .iter()
            .fold((f64::MAX, f64::MIN), |(low, high), p| {
                (low.min(f64::from(p[axis])), high.max(f64::from(p[axis])))
            });
        if low <= high { (low + high) * 0.5 } else { 0. }
    });
    (extent, center)
}

pub(super) fn validate_draws(
    draws: &[DrawRecord],
    ids: &BTreeSet<u64>,
    times: usize,
) -> Result<(), String> {
    let mut picks = BTreeSet::new();
    for draw in draws {
        if !ids.contains(&draw.mesh_id) {
            return Err(format!("draw references unknown mesh {}", draw.mesh_id));
        }
        if draw.pick_id == 0 || !picks.insert(draw.pick_id) {
            return Err("preview pick ids must be unique and nonzero".into());
        }
        if draw.world_from_object.len() != 1 && draw.world_from_object.len() != times {
            return Err("invalid preview transform sample count".into());
        }
        for m in &draw.world_from_object {
            if m.iter().any(|n| !n.is_finite()) || m[12..] != [0., 0., 0., 1.] {
                return Err("preview transform must be finite and affine".into());
            }
        }
    }
    Ok(())
}

pub(super) struct PreparedMesh {
    vertices: Vec<Vertex>,
    triangles: Vec<u32>,
    extent: [f64; 3],
    center: [f64; 3],
    pub(super) bytes: u64,
    proxy: bool,
}

impl PreparedMesh {
    pub(super) fn read(
        record: &MeshRecord,
        blobs: &BTreeMap<String, Vec<u8>>,
        limit: u64,
        budget: u64,
    ) -> Result<Self, String> {
        let vertex_bytes = record
            .positions
            .count
            .checked_mul(std::mem::size_of::<Vertex>() as u64)
            .ok_or("preview vertex size overflow")?;
        let index_bytes = record
            .indices
            .count
            .checked_mul(4)
            .ok_or("preview index size overflow")?;
        let bytes = vertex_bytes
            .max(4)
            .checked_add(index_bytes.max(4))
            .ok_or("preview mesh size overflow")?;
        if vertex_bytes > limit
            || index_bytes > limit
            || bytes > MAX_UPLOAD_BYTES
            || bytes > budget
            || record.positions.count > 12_000_000
            || record.indices.count > 60_000_000
        {
            return Err(OVER_BUDGET.into());
        }
        let blob = blobs
            .get(&record.blob)
            .ok_or_else(|| format!("missing geometry blob {}", record.blob))?;
        check_blob_header(blob)?;
        let positions = read_f32x3_array(blob, &record.positions)?;
        let triangles = read_indices(blob, &record.indices)?;
        if triangles.len() % 3 != 0 || triangles.iter().any(|i| *i as usize >= positions.len()) {
            return Err(format!(
                "mesh {} has invalid triangle indices",
                record.mesh_id
            ));
        }
        let uvs = if let Some(uvs) = &record.uv {
            if uvs.count != record.positions.count {
                return Err("preview uv count does not match positions".into());
            }
            let uvs = read_f32x2_array(blob, uvs)?;
            if uvs.len() != positions.len() {
                return Err("preview uv count does not match positions".into());
            }
            uvs
        } else {
            vec![[0f32; 2]; positions.len()]
        };
        let normals = if let Some(normals) = &record.normals {
            if normals.count != record.positions.count {
                return Err("preview normal count does not match positions".into());
            }
            let normals = read_f32x3_array(blob, normals)?;
            if normals.len() != positions.len() {
                return Err("preview normal count does not match positions".into());
            }
            normals
        } else {
            // Zero normals: the shader shades each triangle flat.
            vec![[0f32; 3]; positions.len()]
        };
        if positions
            .iter()
            .chain(&normals)
            .flatten()
            .any(|n| !n.is_finite())
        {
            return Err("preview mesh contains nonfinite values".into());
        }
        let extent = std::array::from_fn(|axis| {
            positions
                .iter()
                .map(|p| (p[axis] as f64).abs())
                .fold(0f64, f64::max)
        });
        let center = std::array::from_fn(|axis| {
            let (low, high) = positions
                .iter()
                .fold((f64::MAX, f64::MIN), |(low, high), p| {
                    (low.min(p[axis] as f64), high.max(p[axis] as f64))
                });
            if low <= high { (low + high) * 0.5 } else { 0. }
        });
        let vertices = positions
            .into_iter()
            .zip(normals)
            .zip(uvs)
            .map(|((position, normal), uv)| Vertex {
                position,
                normal,
                uv,
            })
            .collect();
        Ok(Self {
            vertices,
            triangles,
            extent,
            center,
            bytes,
            proxy: false,
        })
    }

    /// The mesh's bounding box as a closed box, drawn in its place when the
    /// mesh does not fit the upload budget.
    pub(super) fn bounding_box(
        record: &MeshRecord,
        blobs: &BTreeMap<String, Vec<u8>>,
    ) -> Result<Self, String> {
        let blob = blobs
            .get(&record.blob)
            .ok_or_else(|| format!("missing geometry blob {}", record.blob))?;
        check_blob_header(blob)?;
        let positions = read_f32x3_array(blob, &record.positions)?;
        // The same source checks as `read`, so a malformed mesh is refused
        // whether or not it fits.
        let triangles = read_indices(blob, &record.indices)?;
        if triangles.len() % 3 != 0 || triangles.iter().any(|i| *i as usize >= positions.len()) {
            return Err(format!(
                "mesh {} has invalid triangle indices",
                record.mesh_id
            ));
        }
        if let Some(uvs) = &record.uv
            && (uvs.count != record.positions.count
                || read_f32x2_array(blob, uvs)?.len() != positions.len())
        {
            return Err("preview uv count does not match positions".into());
        }
        if let Some(normals) = &record.normals {
            let normals = read_f32x3_array(blob, normals)?;
            if normals.len() != positions.len() {
                return Err("preview normal count does not match positions".into());
            }
            if normals.iter().flatten().any(|n| !n.is_finite()) {
                return Err("preview mesh contains nonfinite values".into());
            }
        }
        let (low, high) =
            positions
                .iter()
                .fold(([f32::MAX; 3], [f32::MIN; 3]), |(low, high), p| {
                    (
                        std::array::from_fn(|a| low[a].min(p[a])),
                        std::array::from_fn(|a| high[a].max(p[a])),
                    )
                });
        if positions.is_empty() || low.iter().chain(&high).any(|v| !v.is_finite()) {
            return Err("preview mesh contains nonfinite values".into());
        }
        let corner =
            |i: usize| std::array::from_fn(|a| if i >> a & 1 == 1 { high[a] } else { low[a] });
        let mut vertices = Vec::with_capacity(24);
        let mut triangles = Vec::with_capacity(36);
        // Per face: its axis, side, and the four corners in counter-clockwise
        // order seen from outside.
        for (axis, side, corners) in [
            (0, -1., [0, 4, 6, 2]),
            (0, 1., [1, 3, 7, 5]),
            (1, -1., [0, 1, 5, 4]),
            (1, 1., [2, 6, 7, 3]),
            (2, -1., [0, 2, 3, 1]),
            (2, 1., [4, 5, 7, 6]),
        ] {
            let base = vertices.len() as u32;
            let mut normal = [0f32; 3];
            normal[axis] = side;
            vertices.extend(corners.map(|i| Vertex {
                position: corner(i),
                normal,
                uv: [0.; 2],
            }));
            triangles.extend([base, base + 1, base + 2, base, base + 2, base + 3]);
        }
        let center = std::array::from_fn(|a| (low[a] as f64 + high[a] as f64) * 0.5);
        let extent = std::array::from_fn(|a| (low[a] as f64).abs().max((high[a] as f64).abs()));
        let bytes = (vertices.len() * std::mem::size_of::<Vertex>() + triangles.len() * 4) as u64;
        Ok(Self {
            vertices,
            triangles,
            extent,
            center,
            bytes,
            proxy: true,
        })
    }

    pub(super) fn upload(self, device: &wgpu::Device, edition: u64) -> Mesh {
        let buffer = |label, contents: &[u8], usage| {
            device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
                label: Some(label),
                contents: if contents.is_empty() {
                    &[0; 4]
                } else {
                    contents
                },
                usage,
            })
        };
        Mesh {
            edition,
            vertices: buffer(
                "preview-mesh-vertices",
                bytemuck::cast_slice(&self.vertices),
                wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
            ),
            triangles: buffer(
                "preview-mesh-triangles",
                bytemuck::cast_slice(&self.triangles),
                wgpu::BufferUsages::INDEX,
            ),
            lines: None,
            lines_failed: false,
            triangle_count: self.triangles.len() as u32,
            line_count: self.triangles.len() as u32 * 2,
            extent: self.extent,
            center: self.center,
            bytes: self.bytes,
            proxy: self.proxy,
            base_vertices: self.vertices,
            base_extent: self.extent,
            base_center: self.center,
            triangle_indices: self.triangles,
            deformed: false,
            reduced: None,
            size: 0.,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::{cross, sub};
    use super::*;
    use protocol::geometry::{
        ArrayRef, append_aligned_array, blob_header, indices_bytes, positions_bytes,
    };

    fn record() -> (MeshRecord, BTreeMap<String, Vec<u8>>) {
        let mut blob = blob_header().to_vec();
        let positions = [[-1., 2., 3.], [4., 2., 3.], [-1., 5., 6.]];
        let p = append_aligned_array(&mut blob, &positions_bytes(&positions));
        let i = append_aligned_array(&mut blob, &indices_bytes(&[0, 1, 2]));
        let array = |offset, count, stride| ArrayRef {
            offset,
            count,
            stride,
        };
        let record = MeshRecord {
            mesh_id: 7,
            blob: "b".into(),
            positions: array(p, 3, 12),
            normals: None,
            uv: None,
            indices: array(i, 3, 4),
            origin_f64: [0.; 3],
            bounds: protocol::Bounds {
                min: [-1., 2., 3.],
                max: [4., 5., 6.],
            },
            declares_normals: false,
        };
        (record, BTreeMap::from([("b".into(), blob)]))
    }

    #[test]
    fn a_mesh_over_the_budget_is_drawn_as_its_bounding_box() {
        let (record, blobs) = record();
        let over = PreparedMesh::read(&record, &blobs, u64::MAX, 8).err();
        assert_eq!(over.as_deref(), Some(OVER_BUDGET));
        let proxy = PreparedMesh::bounding_box(&record, &blobs).unwrap();
        assert!(proxy.proxy);
        assert_eq!((proxy.vertices.len(), proxy.triangles.len()), (24, 36));
        assert_eq!(proxy.center, [1.5, 3.5, 4.5]);
        for v in &proxy.vertices {
            for axis in 0..3 {
                assert!(
                    [[-1., 2., 3.], [4., 5., 6.]]
                        .iter()
                        .any(|corner| corner[axis] == v.position[axis])
                );
            }
        }
        // Every face winds counter-clockwise seen from outside.
        for t in proxy.triangles.as_chunks::<3>().0 {
            let [a, b, c] = t.map(|i| proxy.vertices[i as usize].position.map(f64::from));
            let n = cross(sub(b, a), sub(c, a));
            let face = proxy.vertices[t[0] as usize].normal.map(f64::from);
            assert!(n.iter().zip(face).map(|(x, y)| x * y).sum::<f64>() > 0.);
        }
    }

    #[test]
    fn a_malformed_mesh_is_refused_even_as_a_box() {
        let (mut record, blobs) = record();
        record.positions.count = 2;
        let error = PreparedMesh::bounding_box(&record, &blobs).err().unwrap();
        assert!(error.contains("invalid triangle indices"), "{error}");
    }

    #[test]
    fn the_budget_counts_no_wireframe_edges() {
        let (record, blobs) = record();
        let mesh = PreparedMesh::read(&record, &blobs, u64::MAX, u64::MAX).unwrap();
        assert_eq!(mesh.bytes, 3 * 32 + 3 * 4);
    }
}
