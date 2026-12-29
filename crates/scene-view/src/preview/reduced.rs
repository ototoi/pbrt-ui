//! Reduced copies of a mesh for draws that cover few pixels.
use super::mesh::Vertex;
use std::collections::{HashMap, HashSet};

/// Scenes that draw more triangles than this get reduced meshes. Below it a
/// frame is fast enough, and every mesh is drawn as it is.
pub(super) const HEAVY_SCENE_TRIANGLES: u64 = 50_000_000;
/// Meshes with fewer triangles are not worth a copy.
const MIN_TRIANGLES: usize = 500;
/// Cells along the longest side of the mesh, finest first. A level is drawn
/// when its cells are no larger than a pixel.
const LEVELS: [u32; 7] = [256, 128, 64, 32, 16, 8, 4];

pub(super) struct Reduced {
    pub(super) cells: u32,
    pub(super) vertices: Vec<Vertex>,
    pub(super) indices: Vec<u32>,
}

/// The useful levels of one mesh, finest first, each made from the one before.
pub(super) fn levels(vertices: &[Vertex], indices: &[u32]) -> Vec<Reduced> {
    let mut levels: Vec<Reduced> = Vec::new();
    if indices.len() / 3 < MIN_TRIANGLES {
        return levels;
    }
    let (low, size) = bounds(vertices);
    if size <= 0. {
        return levels;
    }
    for cells in LEVELS {
        let (from, triangles) = levels
            .last()
            .map_or((vertices, indices), |last| (&last.vertices, &last.indices));
        let (reduced, reduced_indices) = reduce(from, triangles, low, size / cells as f32);
        // Keep a level only when it saves a good part of the work.
        if reduced_indices.len() * 5 < triangles.len() * 3 {
            levels.push(Reduced {
                cells,
                vertices: reduced,
                indices: reduced_indices,
            });
        }
    }
    levels
}

/// The low corner and the longest side of the bounding box.
pub(super) fn bounds(vertices: &[Vertex]) -> ([f32; 3], f32) {
    let (low, high) = vertices.iter().fold(
        ([f32::MAX; 3], [f32::MIN; 3]),
        |(low, high): ([f32; 3], [f32; 3]), v| {
            (
                std::array::from_fn(|a| low[a].min(v.position[a])),
                std::array::from_fn(|a| high[a].max(v.position[a])),
            )
        },
    );
    let size = (0..3).map(|a| high[a] - low[a]).fold(0f32, f32::max);
    (low, size)
}

/// The triangles that vanish inside one cell.
struct Crumbs {
    cell: [u32; 3],
    area: f32,
    largest: f32,
    triangle: [u32; 3],
}

/// Merge the vertices of each cell. Triangles that shrink to nothing are
/// dropped where the merged surface still covers their cell; elsewhere (leaves,
/// thin twigs) one of them grows to their total area, so foliage does not thin
/// out with distance.
fn reduce(
    vertices: &[Vertex],
    indices: &[u32],
    low: [f32; 3],
    cell_size: f32,
) -> (Vec<Vertex>, Vec<u32>) {
    let cell_of = |p: [f32; 3]| -> [u32; 3] {
        std::array::from_fn(|a| ((p[a] - low[a]) / cell_size).max(0.) as u32)
    };
    let mut out = Vec::new();
    let mut triangles = Vec::new();
    // The first vertex met in a cell stands for all of them.
    let mut cell_vertex: HashMap<[u32; 3], u32> = HashMap::new();
    let merged: Vec<u32> = vertices
        .iter()
        .map(|vertex| {
            *cell_vertex
                .entry(cell_of(vertex.position))
                .or_insert_with(|| {
                    out.push(*vertex);
                    out.len() as u32 - 1
                })
        })
        .collect();
    let mut kept = HashSet::new();
    let mut covered = vec![false; out.len()];
    let mut crumbs: Vec<Crumbs> = Vec::new();
    let mut crumb_of: HashMap<[u32; 3], usize> = HashMap::new();
    for triangle in indices.as_chunks::<3>().0 {
        let [a, b, c] = triangle.map(|i| merged[i as usize]);
        if a != b && b != c && a != c {
            // The same corners in the same winding, whichever comes first.
            let first = a.min(b).min(c);
            let key = if a == first {
                [a, b, c]
            } else if b == first {
                [b, c, a]
            } else {
                [c, a, b]
            };
            if kept.insert(key) {
                triangles.extend([a, b, c]);
                for corner in key {
                    covered[corner as usize] = true;
                }
            }
            continue;
        }
        let corners = triangle.map(|i| vertices[i as usize].position);
        let edge = |from: usize, to: usize| -> [f32; 3] {
            std::array::from_fn(|a| corners[to][a] - corners[from][a])
        };
        let square = |v: [f32; 3]| v.iter().map(|x| x * x).sum::<f32>();
        let longest = square(edge(0, 1))
            .max(square(edge(1, 2)))
            .max(square(edge(2, 0)));
        if longest > 4. * cell_size * cell_size {
            // Long and thin, like a blade of grass: it stays as it is.
            let base = out.len() as u32;
            out.extend(triangle.map(|i| vertices[i as usize]));
            triangles.extend([base, base + 1, base + 2]);
            continue;
        }
        let (u, v) = (edge(0, 1), edge(0, 2));
        let area = square([
            u[1] * v[2] - u[2] * v[1],
            u[2] * v[0] - u[0] * v[2],
            u[0] * v[1] - u[1] * v[0],
        ])
        .sqrt()
            * 0.5;
        let cell = cell_of(corners[0]);
        let index = *crumb_of.entry(cell).or_insert_with(|| {
            crumbs.push(Crumbs {
                cell,
                area: 0.,
                largest: 0.,
                triangle: *triangle,
            });
            crumbs.len() - 1
        });
        let crumb = &mut crumbs[index];
        crumb.area += area;
        if area > crumb.largest {
            crumb.largest = area;
            crumb.triangle = *triangle;
        }
    }
    for crumb in crumbs {
        let on_surface = cell_vertex
            .get(&crumb.cell)
            .is_some_and(|vertex| covered[*vertex as usize]);
        if on_surface || crumb.largest <= 0. {
            continue;
        }
        // One triangle covers at most its cell.
        let scale = (crumb.area.min(cell_size * cell_size) / crumb.largest)
            .sqrt()
            .max(1.);
        let corners = crumb.triangle.map(|i| vertices[i as usize]);
        let center: [f32; 3] =
            std::array::from_fn(|a| corners.iter().map(|v| v.position[a]).sum::<f32>() / 3.);
        let base = out.len() as u32;
        out.extend(corners.map(|mut vertex| {
            vertex.position =
                std::array::from_fn(|a| center[a] + (vertex.position[a] - center[a]) * scale);
            vertex
        }));
        triangles.extend([base, base + 1, base + 2]);
    }
    compact(out, triangles)
}

/// Drop the vertices no triangle uses.
fn compact(vertices: Vec<Vertex>, mut triangles: Vec<u32>) -> (Vec<Vertex>, Vec<u32>) {
    let mut place = vec![u32::MAX; vertices.len()];
    let mut used = Vec::new();
    for index in &mut triangles {
        let slot = &mut place[*index as usize];
        if *slot == u32::MAX {
            *slot = used.len() as u32;
            used.push(vertices[*index as usize]);
        }
        *index = *slot;
    }
    (used, triangles)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn vertex(position: [f32; 3]) -> Vertex {
        Vertex {
            position,
            normal: [0.; 3],
            uv: [0.; 2],
        }
    }

    fn area(vertices: &[Vertex], indices: &[u32]) -> f32 {
        let corner = |i: u32| vertices[i as usize].position.map(f64::from);
        let triangles = indices.as_chunks::<3>().0;
        let area = |t: &[u32; 3]| {
            let [a, b, c] = t.map(corner);
            let n = super::super::cross(super::super::sub(b, a), super::super::sub(c, a));
            n.iter().map(|x| x * x).sum::<f64>().sqrt() * 0.5
        };
        triangles.iter().map(area).sum::<f64>() as f32
    }

    #[test]
    fn a_dense_sheet_loses_triangles_but_not_area() {
        let n = 100u32;
        let vertices = (0..=n)
            .flat_map(|y| (0..=n).map(move |x| vertex([x as f32, y as f32, 0.])))
            .collect::<Vec<_>>();
        let at = |x: u32, y: u32| y * (n + 1) + x;
        let indices = (0..n)
            .flat_map(|y| (0..n).map(move |x| (x, y)))
            .flat_map(|(x, y)| {
                let (a, b, c, d) = (at(x, y), at(x + 1, y), at(x + 1, y + 1), at(x, y + 1));
                [a, b, c, a, c, d]
            })
            .collect::<Vec<_>>();
        let levels = levels(&vertices, &indices);
        assert!(levels.len() >= 4);
        for pair in levels.windows(2) {
            assert!(pair[1].cells < pair[0].cells);
            assert!(pair[1].indices.len() < pair[0].indices.len());
        }
        let level = levels.iter().find(|level| level.cells == 16).unwrap();
        assert!(level.indices.len() / 3 < 1000);
        let kept = area(&level.vertices, &level.indices) / area(&vertices, &indices);
        assert!((0.85..1.15).contains(&kept), "{kept}");
    }

    #[test]
    fn scattered_leaves_keep_their_area() {
        // Tiny separate triangles spread through a cube, as in a tree crown.
        let mut vertices = Vec::new();
        for i in 0..20_000u32 {
            let at = |k: u32| (i.wrapping_mul(k) % 1009) as f32 / 1009. * 100.;
            let p = [at(7919), at(104_729), at(1_299_709)];
            vertices.push(vertex(p));
            vertices.push(vertex([p[0] + 0.3, p[1], p[2]]));
            vertices.push(vertex([p[0], p[1] + 0.3, p[2]]));
        }
        let indices = (0..vertices.len() as u32).collect::<Vec<_>>();
        let levels = levels(&vertices, &indices);
        let level = levels.iter().find(|level| level.cells == 16).unwrap();
        assert!(level.indices.len() * 4 < indices.len());
        let kept = area(&level.vertices, &level.indices) / area(&vertices, &indices);
        assert!((0.8..1.2).contains(&kept), "{kept}");
    }

    #[test]
    fn small_meshes_have_no_levels() {
        let vertices = [[0., 0., 0.], [1., 0., 0.], [0., 1., 0.]].map(vertex);
        assert!(levels(&vertices, &[0, 1, 2]).is_empty());
    }
}
