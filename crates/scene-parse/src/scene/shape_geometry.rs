use super::*;
use std::path::PathBuf;

/// Resolve the PLY asset a `plymesh` directive names, without reading it.
pub(super) fn resolve_ply_asset(directive: &crate::params::Directive, root_dir: &Path) -> PathBuf {
    let filename = directive.params().string("filename", "");
    let source_dir = Path::new(&directive.path)
        .parent()
        .unwrap_or(Path::new("."));
    let asset = Path::new(&filename);
    let candidates = if asset.is_absolute() {
        vec![asset.to_path_buf()]
    } else {
        vec![source_dir.join(asset), root_dir.join(asset)]
    };
    candidates
        .iter()
        .find(|candidate| candidate.is_file())
        .cloned()
        .unwrap_or_else(|| candidates[0].clone())
}

fn with_uvs(
    uvs: &mut Option<Vec<[f32; 2]>>,
    (points, indices, shape_uvs): tessellate::Tessellated,
) -> (Vec<[f64; 3]>, Vec<u32>) {
    *uvs = Some(shape_uvs);
    (points, indices)
}

/// Triangle positions and indices.
type Triangles = (Vec<[f64; 3]>, Vec<u32>);

/// Inputs shared by the tessellator and its cache key. Declaration placement,
/// material assignment, and source positions do not change the mesh.
pub(super) struct MeshInput<'a> {
    directive: &'a Directive,
    kind: &'a str,
    angular_segments: u32,
}

impl<'a> MeshInput<'a> {
    pub(super) fn new(directive: &'a Directive, kind: &'a str, angular_segments: u32) -> Self {
        Self {
            directive,
            kind,
            angular_segments,
        }
    }

    pub(super) fn key(&self, asset_digest: Option<&str>) -> [u8; 32] {
        let mut hash = sha2::Sha256::new();
        hash.update(b"geometry-5\0");
        hash.update(self.kind.as_bytes());
        hash.update([0]);
        if matches!(self.kind, "sphere" | "cylinder" | "disk" | "cone") {
            hash.update(self.angular_segments.to_le_bytes());
        }
        for positional in &self.directive.positional {
            hash.update(format!("{positional:?}").as_bytes());
            hash.update([0]);
        }
        for parameter in &self.directive.parameters {
            // Alpha is bound by the draw, and PLY generation uses verified bytes.
            if parameter.matches("alpha")
                || (self.kind == "plymesh"
                    && asset_digest.is_some()
                    && parameter.matches("filename"))
            {
                continue;
            }
            hash.update(parameter.value_type.as_bytes());
            hash.update([0]);
            hash.update(parameter.name.as_bytes());
            hash.update([0]);
            for token in &parameter.value_tokens {
                hash.update(token.as_bytes());
                hash.update([0x1f]);
            }
            hash.update([0x1e]);
        }
        if let Some(asset_digest) = asset_digest {
            hash.update(asset_digest.as_bytes());
        }
        hash.finalize().into()
    }
}

/// Whether pbrt shades the shape's triangles flat: a mesh that declares no
/// normals. Other shapes have a smooth surface of their own.
pub(super) fn is_flat(input: &MeshInput<'_>, ply_asset: Option<&[u8]>) -> bool {
    match input.kind {
        "trianglemesh" => input.directive.params().floats("N").is_empty(),
        "plymesh" => ply_asset
            .is_some_and(|bytes| crate::ply::ply_info("", bytes).is_ok_and(|info| !info.normals)),
        _ => false,
    }
}

pub(super) fn build(
    input: &MeshInput<'_>,
    ply_asset: Option<&[u8]>,
    uvs: &mut Option<Vec<[f32; 2]>>,
) -> Option<Result<Triangles, SceneParseError>> {
    let directive = input.directive;
    let kind = input.kind;
    Some(match kind {
        "trianglemesh" => match mesh_build::triangle_mesh(directive) {
            Ok(tessellated) => {
                *uvs = tessellated.2;
                Ok((tessellated.0, tessellated.1))
            }
            Err(error) => Err(error),
        },
        "bilinearmesh" => {
            mesh_build::bilinear_mesh(directive).map(|tessellated| with_uvs(uvs, tessellated))
        }
        "curve" | "curves" => {
            mesh_build::curve_mesh(directive).map(|tessellated| with_uvs(uvs, tessellated))
        }
        "loopsubdiv" => mesh_build::loop_subdiv(directive),
        "paraboloid" => {
            mesh_build::paraboloid_mesh(directive).map(|tessellated| with_uvs(uvs, tessellated))
        }
        "hyperboloid" => {
            mesh_build::hyperboloid_mesh(directive).map(|tessellated| with_uvs(uvs, tessellated))
        }
        "heightfield" => {
            mesh_build::heightfield_mesh(directive).map(|tessellated| with_uvs(uvs, tessellated))
        }
        "nurbs" => mesh_build::nurbs_mesh(directive).map(|tessellated| with_uvs(uvs, tessellated)),
        "plymesh" => crate::ply::read_ply(&directive.params().string("filename", ""), ply_asset?)
            .map(|(points, indices, ply_uvs)| {
                *uvs = ply_uvs;
                (points, indices)
            }),
        "sphere" => {
            let p = directive.params();
            let r = p.float("radius", 1.);
            let (z0, z1) = (p.float("zmin", -r), p.float("zmax", r));
            let phi = p.float("phimax", 360.);
            if !r.is_finite() || r <= 0. || z0 >= z1 {
                Err(SceneParseError::syntax(
                    &directive.path,
                    directive.line,
                    directive.column,
                    "invalid sphere bounds",
                ))
            } else {
                Ok(with_uvs(
                    uvs,
                    tessellate::sphere(r, z0, z1, phi, input.angular_segments),
                ))
            }
        }
        "cylinder" => {
            let p = directive.params();
            let (r, z0, z1, phi) = (
                p.float("radius", 1.),
                p.float("zmin", -1.),
                p.float("zmax", 1.),
                p.float("phimax", 360.),
            );
            if r <= 0. || z0 >= z1 || !r.is_finite() {
                Err(SceneParseError::syntax(
                    &directive.path,
                    directive.line,
                    directive.column,
                    "invalid cylinder bounds",
                ))
            } else {
                Ok(with_uvs(
                    uvs,
                    tessellate::cylinder(r, z0, z1, phi, input.angular_segments),
                ))
            }
        }
        "disk" => {
            let p = directive.params();
            let (r, h, phi) = (
                p.float("radius", 1.),
                p.float("height", 0.),
                p.float("phimax", 360.),
            );
            if r <= 0. || !r.is_finite() {
                Err(SceneParseError::syntax(
                    &directive.path,
                    directive.line,
                    directive.column,
                    "invalid disk radius",
                ))
            } else {
                Ok(with_uvs(
                    uvs,
                    tessellate::disk(r, h, phi, input.angular_segments),
                ))
            }
        }
        "cone" => {
            let p = directive.params();
            let (r, h, phi) = (
                p.float("radius", 1.),
                p.float("height", 1.),
                p.float("phimax", 360.),
            );
            if r <= 0. || h <= 0. || !r.is_finite() || !h.is_finite() {
                Err(SceneParseError::syntax(
                    &directive.path,
                    directive.line,
                    directive.column,
                    "invalid cone bounds",
                ))
            } else {
                Ok(with_uvs(
                    uvs,
                    tessellate::cone(r, h, phi, input.angular_segments),
                ))
            }
        }
        _ => return None,
    })
}
