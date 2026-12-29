//! Single-source emission: the ONE node traversal that decides what a project
//! snapshot exports. Both consumers — the scene.pbrt text writer and the
//! direct-preview program —
//! subscribe to the same event stream (P1/P5 parity by construction).
use crate::{Error, check, invalid, unsupported};
use project::{
    AssetId, ConfigurationKind, EntityKind, EvaluatedScene, FloatValue, MaterialBinding, NodeId,
    NodeKind, OptionValue, ParameterValues, ProjectDocument, ProjectStore, Resource, ResourceId,
    ResourceKind, SceneView, ScopeKind, StateOperation, TextureValueType, TransformOperation,
};
use protocol::EntityId;
use std::{
    collections::{BTreeMap, BTreeSet},
    io::{Read, Write},
};

/// PBRT's ActiveTransform selector. Only the sequence writer emits these;
/// the static project model has no such concept.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ActiveSamples {
    All,
    Start,
    End,
}

/// One emitted token in its scene.pbrt spelling. `Quoted` holds the unescaped
/// text; the lexeme re-quotes it.
pub(crate) enum Token {
    Word(String),
    Quoted(String),
    Number(String),
}
impl Token {
    /// The exact bytes this token takes in scene.pbrt (also the input the
    /// program sink re-lexes).
    pub(crate) fn lexeme(&self) -> String {
        match self {
            Token::Word(text) | Token::Number(text) => text.clone(),
            Token::Quoted(text) => quoted(text),
        }
    }
}

pub(crate) fn name(id: project::ResourceId) -> String {
    format!("resource_{id}")
}

pub(crate) fn quoted(s: &str) -> String {
    let mut out = String::from("\"");
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            _ => out.push(c),
        }
    }
    out.push('"');
    out
}

pub(crate) fn determinant(matrix: &project::math::Mat4) -> f64 {
    let m = &matrix.0;
    m[0] * (m[5] * m[10] - m[6] * m[9]) - m[1] * (m[4] * m[10] - m[6] * m[8])
        + m[2] * (m[4] * m[9] - m[5] * m[8])
}

/// Replace a mesh asset reference with the export-local deformed PLY path.
fn ply_parameters(parameters: &[project::Parameter], path: &str) -> Vec<project::Parameter> {
    let mut result = Vec::with_capacity(parameters.len() + 1);
    let mut wrote_filename = false;
    for parameter in parameters {
        if parameter.name == "filename" {
            if !wrote_filename {
                result.push(project::Parameter {
                    value_type: "string".into(),
                    name: "filename".into(),
                    color_space: Default::default(),
                    values: ParameterValues::Strings(vec![path.to_owned()]),
                });
                wrote_filename = true;
            }
        } else {
            result.push(parameter.clone());
        }
    }
    if !wrote_filename {
        result.push(project::Parameter {
            value_type: "string".into(),
            name: "filename".into(),
            color_space: Default::default(),
            values: ParameterValues::Strings(vec![path.to_owned()]),
        });
    }
    result
}

fn mesh_parameters(mesh: &mesh::Mesh) -> Vec<project::Parameter> {
    let mut out = Vec::new();
    let positions = match &mesh.positions {
        mesh::Positions::F32(v) => v.iter().flatten().map(|n| *n as f64).collect::<Vec<_>>(),
        mesh::Positions::F64(v) => v.iter().flatten().copied().collect(),
    };
    out.push(project::Parameter::floats("P", positions));
    out.last_mut().unwrap().value_type = "point3".into();
    out.push(project::Parameter {
        name: "indices".into(),
        value_type: "integer".into(),
        color_space: Default::default(),
        values: ParameterValues::Integers(
            crate::mesh_uv::triangles(mesh)
                .flat_map(|(_, triangle)| triangle.map(i64::from))
                .collect(),
        ),
    });
    if let Some(values) = &mesh.normals {
        out.push(project::Parameter::floats(
            "N",
            values.iter().flatten().map(|n| f64::from(*n)),
        ));
        out.last_mut().unwrap().value_type = "normal3".into();
    }
    if let Some(values) = &mesh.tangents {
        out.push(project::Parameter::floats(
            "S",
            values.iter().flatten().map(|n| f64::from(*n)),
        ));
        out.last_mut().unwrap().value_type = "vector3".into();
    }
    if let Some(values) = &mesh.uvs {
        out.push(project::Parameter::floats(
            "uv",
            values.iter().flatten().map(|n| f64::from(*n)),
        ));
        out.last_mut().unwrap().value_type = "point2".into();
    }
    if let Some(values) = &mesh.face_indices {
        out.push(project::Parameter {
            name: "faceIndices".into(),
            value_type: "integer".into(),
            color_space: Default::default(),
            values: ParameterValues::Integers(
                crate::mesh_uv::triangles(mesh)
                    .map(|(face, _)| i64::from(values[face]))
                    .collect(),
            ),
        });
    }
    out
}

pub(crate) fn scalar(value: &FloatValue) -> String {
    match value {
        FloatValue::Finite(v) => v.to_string(),
        FloatValue::PositiveInfinity => "inf".into(),
        FloatValue::NegativeInfinity => "-inf".into(),
        FloatValue::Nan => "nan".into(),
    }
}

/// A SpectrumData resource's samples: inline float tables read directly,
/// `.array` tables read from the asset the caller resolves (`store` or
/// snapshot-aware `asset_path`). Equal counts are a validation invariant;
/// a project that lost it is refused here instead of exporting halves.
/// The swatch colour calculation (`project.spectrum_color`) also reads through
/// this function, so both paths use the same implementation.
pub fn spectrum_samples(
    resource: &Resource,
    open: impl Fn(AssetId) -> crate::Result<std::path::PathBuf>,
) -> crate::Result<(Vec<f64>, Vec<f64>)> {
    let read = |name: &str| -> crate::Result<Vec<f64>> {
        let parameter = resource
            .parameters
            .iter()
            .find(|parameter| parameter.name == name)
            .ok_or_else(|| invalid(format!("spectrum data resource has no {name} sample table")))?;
        match &parameter.values {
            ParameterValues::Floats(values) => values
                .iter()
                .map(|value| match value {
                    FloatValue::Finite(n) if n.is_finite() => Ok(*n),
                    _ => Err(invalid("spectrum samples must be finite")),
                })
                .collect(),
            ParameterValues::Array {
                asset,
                encoding,
                count,
            } => {
                if *encoding != project::ArrayEncoding::F64Le {
                    return Err(invalid("spectrum data tables must hold f64"));
                }
                let path = open(*asset)?;
                let mut file = std::io::BufReader::new(std::fs::File::open(path)?);
                let mut out = Vec::with_capacity(*count as usize);
                for _ in 0..*count {
                    let mut bytes = [0; 8];
                    file.read_exact(&mut bytes)?;
                    out.push(f64::from_le_bytes(bytes));
                }
                Ok(out)
            }
            _ => Err(invalid("spectrum data tables must be floats")),
        }
    };
    let wavelengths = read("wavelengths")?;
    let values = read("values")?;
    if wavelengths.len() != values.len() {
        return Err(invalid("spectrum data sample counts differ"));
    }
    Ok((wavelengths, values))
}

/// A SpectrumData curve longer than the preview transfer's pair budget
/// resamples onto the 380–780 nm decade grid (20 nm, 21 samples). Each
/// sample is the mean of r4's piecewise-linear read over its 20 nm bin
/// (outside the curve's span reads 0, as r4's `PiecewiseLinearSpectrum`
/// does), so a peak narrower than the grid keeps its energy instead of
/// falling between two samples. The swatches then see the whole visible
/// band, and the curve sits well under `MAX_PREVIEW_PARAMETER_VALUES` —
/// the standard truncation never fires. The text export keeps every
/// sample: only the preview program sinks here, which expands into the
/// program, the export writes its spds file).
fn decimated_preview_curve(curve: Vec<(f64, f64)>) -> Vec<(f64, f64)> {
    const MAX_CURVE_PAIRS: usize = protocol::MAX_PREVIEW_PARAMETER_VALUES / 2;
    if curve.len() <= MAX_CURVE_PAIRS {
        return curve;
    }
    let bin_mean = |from: f64, to: f64| {
        let mut integral = 0.;
        for pair in curve.windows(2) {
            let ((l0, v0), (l1, v1)) = (pair[0], pair[1]);
            let (a, b) = (l0.max(from), l1.min(to));
            if b <= a {
                continue;
            }
            let at = |lambda: f64| v0 + (lambda - l0) / (l1 - l0) * (v1 - v0);
            integral += 0.5 * (at(a) + at(b)) * (b - a);
        }
        integral / (to - from)
    };
    (0..=20)
        .map(|index| {
            let lambda = 380. + 20. * index as f64;
            (lambda, bin_mean(lambda - 10., lambda + 10.))
        })
        .collect()
}

/// Emission events. The traversal calls exactly these; sinks translate.
/// `checkpoint` runs at every node entry and pins the node as the owner of
/// the next emitted directive (the origin used for picks and stable ids).
pub(crate) trait Emission {
    fn checkpoint(&mut self, node: NodeId) -> Result<(), Error>;
    /// Begin a directive. `bracket` mirrors the matrix transforms' `[ … ]`
    /// positional wrapper.
    fn begin(&mut self, name: &str, bracket: bool) -> Result<(), Error>;
    fn positional(&mut self, token: &Token) -> Result<(), Error>;
    /// The packed `"string type" ["…"]` header of Make* directives.
    fn builtin_type(&mut self, implementation: &str) -> Result<(), Error>;
    fn begin_parameter(&mut self, value_type: &str, name: &str) -> Result<(), Error>;
    fn parameter_value(&mut self, token: &Token) -> Result<(), Error>;
    fn end_parameter(&mut self) -> Result<(), Error>;
    /// The packed trailing `"string filename" ["render.exr"]` Film default.
    fn film_filename(&mut self) -> Result<(), Error>;
    fn end_directive(&mut self) -> Result<(), Error>;
    /// Whether a `spectrum` parameter written from a SpectrumData resource
    /// reference expands into interleaved λ/value values instead of
    /// quoting a written spd file: the direct-preview program, so
    /// the Lit resolver reads the pairs without resolving any file. The
    /// text export writes `spds/<name>.spd` and quotes its path.
    fn expand_spectrum_samples(&self) -> bool {
        false
    }
    /// Whether a MakeNamedMedium keeps its parameters, like the text
    /// export. The direct-preview program answers false: the preview
    /// never draws media, and a grid medium's bulk arrays can hold
    /// millions of values, so the program keeps the name and type only.
    fn medium_parameters(&self) -> bool {
        true
    }
}

/// One transform run's replacement in a sequence frame. `end` is absent for
/// start-only output (GPU policy, area-light scopes, or the last sample).
#[derive(Clone, Debug)]
pub(crate) struct SequenceTransform {
    pub start: project::math::Mat4,
    pub end: Option<project::math::Mat4>,
}

/// The render camera's sequence pose. `end` is absent for start-only output.
#[derive(Clone, Debug)]
pub(crate) struct SequenceCamera {
    pub node: NodeId,
    pub start: project::math::Mat4,
    pub end: Option<project::math::Mat4>,
    pub fov_degrees: f64,
}

fn float_parameter(parameters: &[project::Parameter], name: &str, default: f64) -> f64 {
    let values = parameters
        .iter()
        .find(|p| p.name == name)
        .map(|p| &p.values);
    match values {
        Some(project::ParameterValues::Floats(values)) => match values.first() {
            Some(project::FloatValue::Finite(value)) => *value,
            _ => default,
        },
        _ => default,
    }
}

/// Deformed PLY export product for one skinned shape: one file for the
/// whole mesh, or one file per UV handedness group.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum DeformedMesh {
    Whole(String),
    Split { standard: String, mirrored: String },
}

/// Per-frame overrides applied on top of the snapshot's static emission.
#[derive(Clone, Debug, Default)]
pub(crate) struct SequenceOverrides {
    /// Transform-run replacements keyed by the first replaced transform node.
    pub transforms: BTreeMap<NodeId, Vec<SequenceTransform>>,
    /// Replacements for targets with no transform run, keyed by target node.
    pub injections: BTreeMap<NodeId, Vec<SequenceTransform>>,
    /// Object-local replacements that must be scoped so they do not leak
    /// into following siblings.
    pub scoped_injections: BTreeMap<NodeId, Vec<SequenceTransform>>,
    pub skip_transforms: BTreeSet<NodeId>,
    pub camera: Option<SequenceCamera>,
    /// Keyed active flags at the frame start; others keep the node's own.
    pub active: BTreeMap<NodeId, bool>,
}

/// The node traversal. `document`, `evaluated`, `store` and `assets` are the
/// same inputs `export_project` prepared for the old Writer.
pub(crate) struct Emitter<'a, F: Fn() -> bool> {
    pub preview: bool,
    /// Of a preview: glTF materials also carry what render writes for them.
    pub traced: bool,
    pub dialect: crate::Dialect,
    pub snapshot: Option<&'a project::ProjectSnapshot>,
    pub view: SceneView<'a>,
    pub evaluated: &'a EvaluatedScene,
    pub store: Option<&'a ProjectStore>,
    pub assets: &'a BTreeMap<AssetId, String>,
    pub channels: &'a BTreeMap<(AssetId, String), String>,
    pub mesh_uv: &'a BTreeMap<AssetId, crate::mesh_uv::Orientation>,
    pub mirrored_materials: &'a std::collections::BTreeSet<ResourceId>,
    pub names: &'a BTreeMap<ResourceId, String>,
    /// Exported spd paths for SpectrumData resources, as a `spectrum`
    /// parameter references them. The text export stages the files; the
    /// program callers pass an empty map and keep the resource-name
    /// fallback until the direct-preview expansion lands.
    pub spectra: &'a BTreeMap<ResourceId, String>,
    pub cancelled: &'a F,
    /// Sequence-frame replacements. `None` keeps ordinary export unchanged.
    pub sequence: Option<&'a SequenceOverrides>,
    /// Source asset paths for a sequence writer that no longer has the
    /// project store. Ordinary export resolves through `store` instead.
    pub asset_paths: Option<&'a BTreeMap<AssetId, std::path::PathBuf>>,
    /// Deformed PLY paths for skinned shapes, keyed by shape node. These are
    /// export products, not project assets.
    pub deformed_meshes: &'a BTreeMap<NodeId, DeformedMesh>,
    /// Shapes written as an ObjectInstance of a shared definition, keyed by
    /// node; filled by `whole_scene` for text export.
    pub shared: std::cell::OnceCell<BTreeMap<NodeId, String>>,
    /// Set while a shared definition writes its shape in place.
    pub defining: std::cell::Cell<bool>,
}

/// Derive export names from labels separately for each export.
pub(crate) fn resource_names(document: &ProjectDocument) -> BTreeMap<ResourceId, String> {
    let mut used = BTreeMap::<u8, std::collections::BTreeSet<String>>::new();
    let mut names = BTreeMap::new();
    let mut resources = document.resources.values().collect::<Vec<_>>();
    resources.sort_by(|a, b| {
        kind_key(a.kind)
            .cmp(&kind_key(b.kind))
            .then(a.location.cmp(&b.location))
            .then(a.id.cmp(&b.id))
    });
    for resource in resources {
        let kind = kind_key(resource.kind);
        let base = sanitize_name(&resource.label);
        let base = if base.is_empty() {
            format!("{}_{}", kind_name(resource.kind), names.len() + 1)
        } else {
            base
        };
        let mut candidate = base.clone();
        let mut number = 1;
        while !used.entry(kind).or_default().insert(candidate.clone()) {
            candidate = format!("{base}_{number}");
            number += 1;
        }
        names.insert(resource.id, candidate);
    }
    names
}
/// A resource naming others of its kind, such as a mix and its materials, comes
/// after them: pbrt resolves those names as it reads. Otherwise keeps `sorted`.
fn in_dependency_order<'a>(
    sorted: Vec<&'a Resource>,
    document: &'a ProjectDocument,
) -> Vec<&'a Resource> {
    fn visit<'a>(
        resource: &'a Resource,
        document: &'a ProjectDocument,
        seen: &mut std::collections::BTreeSet<ResourceId>,
        out: &mut Vec<&'a Resource>,
    ) {
        if !seen.insert(resource.id) {
            return;
        }
        for parameter in &resource.parameters {
            if let ParameterValues::Resources { kind, ids } = &parameter.values
                && *kind == resource.kind
            {
                for id in ids {
                    if let Some(child) = document.resources.get(id) {
                        visit(child, document, seen, out);
                    }
                }
            }
        }
        out.push(resource);
    }
    let mut seen = std::collections::BTreeSet::new();
    let mut out = Vec::with_capacity(sorted.len());
    for resource in sorted {
        visit(resource, document, &mut seen, &mut out);
    }
    out
}
fn kind_key(kind: ResourceKind) -> u8 {
    match kind {
        ResourceKind::Texture => 0,
        ResourceKind::Material => 1,
        ResourceKind::Medium => 2,
        ResourceKind::ObjectDefinition => 3,
        ResourceKind::SpectrumData => 4,
    }
}
fn kind_name(kind: ResourceKind) -> &'static str {
    match kind {
        ResourceKind::Texture => "texture",
        ResourceKind::Material => "material",
        ResourceKind::Medium => "medium",
        ResourceKind::ObjectDefinition => "object",
        ResourceKind::SpectrumData => "spectrum",
    }
}
fn sanitize_name(label: &str) -> String {
    label
        .chars()
        .map(|c| {
            if c == '"' || c == '\\' || c.is_control() {
                '_'
            } else {
                c
            }
        })
        .collect::<String>()
        .trim()
        .to_owned()
}

/// The object definitions an ObjectInstance of this scene reaches, directly
/// or through instances inside other reached definitions.
fn used_definitions(view: &SceneView<'_>) -> std::collections::BTreeSet<project::ResourceId> {
    let mut used = std::collections::BTreeSet::new();
    let mut pending: Vec<project::ResourceId> = view
        .scene
        .nodes
        .values()
        .filter_map(|node| match node.data {
            NodeKind::Instance { definition } => Some(definition),
            _ => None,
        })
        .collect();
    while let Some(definition) = pending.pop() {
        if !used.insert(definition) {
            continue;
        }
        let Some(root) = view
            .document
            .resources
            .get(&definition)
            .and_then(|resource| resource.definition_scope)
        else {
            continue;
        };
        let mut nodes = vec![root];
        while let Some(id) = nodes.pop() {
            match view
                .document
                .definition_nodes
                .get(&id)
                .map(|node| &node.data)
            {
                Some(NodeKind::Scope { children, .. }) => nodes.extend(children),
                Some(NodeKind::Instance { definition }) => pending.push(*definition),
                _ => {}
            }
        }
    }
    used
}

/// The imagemaps without an image (New-menu ones before an image is chosen)
/// that `view`'s export leaves out, so the scene still renders. Every
/// resource is written, and every node of this scene and of the object
/// definitions; a reference from any of them is an error naming the
/// texture, rather than a Texture pbrt would reject. Another scene's node
/// is not written, so its reference does not count.
pub(crate) fn unset_imagemaps<'a>(
    view: &SceneView<'a>,
    references: &project::ReferenceIndex,
) -> Result<Vec<&'a Resource>, Error> {
    let mut skipped = Vec::new();
    for resource in view.document.resources.values() {
        if resource.implementation != "imagemap"
            || resource.parameters.iter().any(|p| p.name == "filename")
        {
            continue;
        }
        let written = references
            .references(project::ItemId::Resource(resource.id))
            .iter()
            .any(|at| at.scene.is_none() || at.scene == Some(view.scene.id));
        if written {
            return Err(Error::ImagemapWithoutImage {
                resource: resource.id,
                label: resource.label.clone(),
            });
        }
        skipped.push(resource);
    }
    Ok(skipped)
}

impl<'a, F: Fn() -> bool> Emitter<'a, F> {
    fn asset_path(&self, id: AssetId) -> Result<std::path::PathBuf, Error> {
        if let Some(paths) = self.asset_paths {
            return paths
                .get(&id)
                .cloned()
                .ok_or_else(|| invalid("missing sequence asset path"));
        }
        match (self.snapshot, self.store) {
            (Some(snapshot), Some(store)) => Ok(snapshot.asset_path(store, id)?),
            (None, Some(store)) => Ok(store.asset_path(id)?),
            _ => Err(invalid("no project store for asset resolution")),
        }
    }

    fn inline_mesh(
        &self,
        parameters: &[project::Parameter],
        split_uv: bool,
    ) -> Result<Option<mesh::Mesh>, Error> {
        let Some(asset) = crate::mesh_uv::filename_asset(parameters) else {
            return Ok(None);
        };
        let record = self
            .view
            .document
            .assets
            .get(&asset)
            .ok_or_else(|| invalid("missing mesh asset"))?;
        if record.media_type != mesh::MEDIA_TYPE {
            return Ok(None);
        }
        let path = self.asset_path(asset)?;
        // Ordinary meshes stay in their derived PLY. PBRT needs an inline
        // trianglemesh to preserve S or bind the two UV groups separately.
        if !split_uv
            && !mesh::info(std::fs::File::open(&path)?)
                .map_err(|error| invalid(error.to_string()))?
                .tangents
        {
            return Ok(None);
        }
        Ok(Some(crate::mesh_uv::read_verified(record, &path)?))
    }

    /// Binds, inside a new attribute block, the normal-map variant and/or
    /// the material without its r4 emission (`surface`: the node's own
    /// AreaLightSource replaces it).
    fn bind_material_variant(
        &self,
        sink: &mut dyn Emission,
        material: &project::Resource,
        mirrored: bool,
        surface: bool,
    ) -> Result<(), Error> {
        sink.begin("AttributeBegin", false)?;
        sink.end_directive()?;
        let occupied = self
            .names
            .values()
            .map(|name| name.to_ascii_lowercase())
            .collect();
        let base = self.resource_name(material.id);
        let mut variant = if surface {
            crate::gltf_export::declarations(
                material,
                &base,
                &occupied,
                Some(self.channels),
                self.dialect,
            )
            .3
            .unwrap_or_else(|| base.clone())
        } else {
            base.clone()
        };
        if mirrored {
            let (_, names) = crate::gltf_export::mirrored_declarations(
                material,
                &base,
                &occupied,
                self.channels,
                self.dialect,
            );
            variant = names[&variant].clone();
        }
        sink.begin("NamedMaterial", false)?;
        sink.positional(&Token::Quoted(variant))?;
        sink.end_directive()
    }

    fn resource_name(&self, id: ResourceId) -> String {
        self.names.get(&id).cloned().unwrap_or_else(|| name(id))
    }

    fn sequence_transform_times(&self, sink: &mut dyn Emission) -> Result<(), Error> {
        sink.begin("TransformTimes", false)?;
        sink.positional(&Token::Number("0".into()))?;
        sink.positional(&Token::Number("1".into()))?;
        sink.end_directive()
    }

    fn sequence_transform(
        &self,
        sink: &mut dyn Emission,
        replacement: &SequenceTransform,
    ) -> Result<(), Error> {
        match replacement.end {
            Some(end) if end != replacement.start => {
                self.active_transform(sink, ActiveSamples::Start)?;
                self.matrix(sink, "ConcatTransform", &replacement.start.0)?;
                self.active_transform(sink, ActiveSamples::End)?;
                self.matrix(sink, "ConcatTransform", &end.0)?;
                self.active_transform(sink, ActiveSamples::All)?;
            }
            Some(_) => self.matrix(sink, "ConcatTransform", &replacement.start.0)?,
            None => {
                // Start-only output (GPU policy) must be a static transform:
                // explicitly select both samples, whatever the ambient state.
                self.active_transform(sink, ActiveSamples::All)?;
                self.matrix(sink, "ConcatTransform", &replacement.start.0)?;
            }
        }
        Ok(())
    }

    fn sequence_camera(
        &self,
        sink: &mut dyn Emission,
        camera: &SequenceCamera,
    ) -> Result<(), Error> {
        let inverse_of = |sample: &project::math::Mat4| -> Result<[f64; 16], Error> {
            project::math::inverse(*sample)
                .map(|matrix| matrix.0)
                .ok_or_else(|| invalid("a camera pose is not invertible"))
        };
        match camera.end {
            Some(end) if end != camera.start => {
                self.active_transform(sink, ActiveSamples::Start)?;
                self.matrix(sink, "Transform", &inverse_of(&camera.start)?)?;
                self.active_transform(sink, ActiveSamples::End)?;
                self.matrix(sink, "Transform", &inverse_of(&end)?)?;
                self.active_transform(sink, ActiveSamples::All)?;
            }
            Some(_) => self.matrix(sink, "Transform", &inverse_of(&camera.start)?)?,
            None => {
                self.active_transform(sink, ActiveSamples::All)?;
                self.matrix(sink, "Transform", &inverse_of(&camera.start)?)?;
            }
        }
        Ok(())
    }

    /// Emit the selected camera after restoring state captured at its source
    /// declaration. PBRT consumes Options sequentially, so it must be last.
    fn selected_camera(&self, sink: &mut dyn Emission, id: NodeId) -> Result<(), Error> {
        let node = self
            .view
            .node(id)
            .ok_or_else(|| invalid("selected Camera is missing"))?;
        let NodeKind::Entity {
            entity: EntityKind::Camera,
            implementation,
            parameters,
            pose,
            ..
        } = &node.data
        else {
            return Err(invalid("selected render node is not a Camera"));
        };
        let state = self
            .evaluated
            .nodes
            .get(&id)
            .ok_or_else(|| invalid("selected Camera state is unavailable"))?;
        let final_state = self
            .view
            .scene
            .options
            .last()
            .and_then(|option| self.evaluated.nodes.get(option))
            .cloned()
            .unwrap_or_default();
        let sequence_camera = self.sequence.and_then(|sequence| sequence.camera.as_ref());
        if let Some(camera) = sequence_camera {
            self.sequence_camera(sink, camera)?;
        } else {
            // A posed camera writes its own inverse pose. No pose (an older
            // saved project) reproduces the evaluated declaration state.
            match pose.as_ref() {
                Some(pose) => self.emit_pose(sink, pose)?,
                None => self.declaration_transform(sink, state)?,
            }
        }
        if (state.inside_medium, state.outside_medium)
            != (final_state.inside_medium, final_state.outside_medium)
        {
            self.medium_interface(sink, state.inside_medium, state.outside_medium)?;
        }
        if state.color_space != final_state.color_space {
            self.color_space(sink, &state.color_space)?;
        }
        sink.checkpoint(id)?;
        sink.begin("Camera", false)?;
        sink.positional(&Token::Quoted(implementation.clone()))?;
        if let Some(camera) = sequence_camera {
            let mut overridden = parameters.clone();
            overridden.retain(|parameter| {
                !matches!(
                    parameter.name.as_str(),
                    "fov" | "halffov" | "shutteropen" | "shutterclose"
                )
            });
            if implementation == "perspective" {
                overridden.push(project::Parameter::floats("fov", [camera.fov_degrees]));
            }
            overridden.push(project::Parameter::floats("shutteropen", [0.0]));
            overridden.push(project::Parameter::floats("shutterclose", [1.0]));
            self.parameters(sink, &overridden, &state.color_space)?;
        } else {
            self.parameters(sink, parameters, &state.color_space)?;
        }
        sink.end_directive()?;
        // Camera is moved to the end of Options, so put the sequential state
        // back exactly as it was for the WorldBegin and following world.
        if (state.inside_medium, state.outside_medium)
            != (final_state.inside_medium, final_state.outside_medium)
        {
            self.medium_interface(sink, final_state.inside_medium, final_state.outside_medium)?;
        }
        if state.color_space != final_state.color_space {
            self.color_space(sink, &final_state.color_space)?;
        }
        Ok(())
    }

    fn medium_interface(
        &self,
        sink: &mut dyn Emission,
        inside: Option<ResourceId>,
        outside: Option<ResourceId>,
    ) -> Result<(), Error> {
        sink.begin("MediumInterface", false)?;
        sink.positional(&Token::Quoted(
            inside.map(|id| self.resource_name(id)).unwrap_or_default(),
        ))?;
        sink.positional(&Token::Quoted(
            outside.map(|id| self.resource_name(id)).unwrap_or_default(),
        ))?;
        sink.end_directive()
    }

    fn color_space(&self, sink: &mut dyn Emission, color_space: &str) -> Result<(), Error> {
        sink.begin("ColorSpace", false)?;
        sink.positional(&Token::Quoted(color_space.into()))?;
        sink.end_directive()
    }

    /// Emit the options block (including the default Film injection), then
    /// WorldBegin, canonical resource declarations, and the world tree.
    pub fn whole_scene(&self, sink: &mut dyn Emission) -> Result<(), Error> {
        let scene = self.view.scene;
        if self.sequence.is_some() {
            self.sequence_transform_times(sink)?;
        }
        // The selected camera is emitted last by `selected_camera` (last
        // Camera wins in PBRT). Emitting its node here as well would put two
        // `Camera` directives for one node in the text, so every
        // export/import round trip would add another camera node.
        for id in &scene.options {
            if scene.render_camera == Some(*id) {
                continue;
            }
            self.node(sink, *id)?;
        }
        if let Some(camera) = scene.render_camera {
            self.selected_camera(sink, camera)?;
        }
        let has_film = scene.options.iter().any(|id| {
            matches!(
                self.view.node(*id).map(|n| &n.data),
                Some(NodeKind::Configuration {
                    configuration: ConfigurationKind::Film,
                    ..
                })
            )
        });
        if !has_film {
            sink.begin("Film", false)?;
            sink.positional(&Token::Quoted("rgb".into()))?;
            if let Some(time) = self.replaced_shutter_time() {
                let iso = project::Parameter::floats("iso", [100.0 * time]);
                self.parameters(sink, &[iso], "srgb")?;
            }
            sink.film_filename()?;
            sink.end_directive()?;
        }
        sink.checkpoint(scene.world)?;
        sink.begin("WorldBegin", false)?;
        sink.end_directive()?;
        self.resources(sink)?;
        if !self.preview {
            self.shared_shapes(sink)?;
        }
        self.children(sink, scene.world)
    }

    /// The materials and only these world scopes, each in the graphics state
    /// it is entered with.
    pub fn scopes_only(&self, sink: &mut dyn Emission, roots: &[NodeId]) -> Result<(), Error> {
        sink.begin("WorldBegin", false)?;
        sink.end_directive()?;
        for resource in self.view.document.resources.values() {
            if resource.kind == ResourceKind::Material {
                self.resource(sink, resource)?;
            }
        }
        for id in roots {
            let state = self
                .evaluated
                .nodes
                .get(id)
                .filter(|state| state.area_light.is_none())
                .ok_or_else(|| invalid("the scope cannot be written on its own"))?;
            sink.begin("AttributeBegin", false)?;
            sink.end_directive()?;
            self.matrix(sink, "Transform", &state.transform.0)?;
            self.graphics_state(
                sink,
                &project::CapturedGraphics {
                    material: state.material.clone(),
                    inside_medium: state.inside_medium,
                    outside_medium: state.outside_medium,
                    reverse_orientation: state.reverse_orientation,
                    color_space: state.color_space.clone(),
                },
            )?;
            self.node(sink, *id)?;
            sink.begin("AttributeEnd", false)?;
            sink.end_directive()?;
        }
        Ok(())
    }

    /// How long the camera's own shutter stays open when a sequence replaces it
    /// with one that opens for a time of 1. The exposure depends on this time, so
    /// the film has to make up for it.
    fn replaced_shutter_time(&self) -> Option<f64> {
        self.sequence?.camera.as_ref()?;
        let camera = self.view.node(self.view.scene.render_camera?)?;
        let NodeKind::Entity { parameters, .. } = &camera.data else {
            return None;
        };
        let time = float_parameter(parameters, "shutterclose", 1.0)
            - float_parameter(parameters, "shutteropen", 0.0);
        (time > 0.0 && time != 1.0).then_some(time)
    }

    /// What makes two shapes the same instanced object, or `None` when the
    /// shape must be written in place: only plain PLY meshes without lights,
    /// media or per-frame changes are shared.
    fn shape_key(&self, id: NodeId) -> Option<String> {
        let node = self.view.node(id)?;
        let NodeKind::Entity {
            entity: EntityKind::Shape,
            implementation,
            parameters,
            ..
        } = &node.data
        else {
            return None;
        };
        if implementation != "plymesh"
            || self.view.document.definition_nodes.contains_key(&id)
            || self.deformed_meshes.contains_key(&id)
            || !self.is_active(id)
            || self.sequence.is_some_and(|sequence| {
                sequence.injections.contains_key(&id)
                    || sequence.scoped_injections.contains_key(&id)
                    || sequence.transforms.contains_key(&id)
                    || sequence.skip_transforms.contains(&id)
            })
        {
            return None;
        }
        let state = self.evaluated.nodes.get(&id)?;
        if state.area_light.is_some()
            || state.inside_medium.is_some()
            || state.outside_medium.is_some()
            || state.color_space != "srgb"
        {
            return None;
        }
        let material = match state.material {
            MaterialBinding::Default => None,
            MaterialBinding::Resource(resource) => Some(resource),
            MaterialBinding::None => return None,
        };
        // glTF emission is written as a light, which an instance cannot hold.
        if let Some(resource) = material.and_then(|resource| self.view.resource(resource))
            && project::gltf_material::is_gltf_like(&resource.implementation)
            && crate::gltf_export::emissive(resource).is_some()
        {
            return None;
        }
        let mirrored = determinant(&state.transform) < 0.;
        Some(format!(
            "{material:?}|{}|{mirrored}|{parameters:?}",
            state.reverse_orientation
        ))
    }

    /// Write each shape used more than once as one ObjectBegin block, so
    /// the renderer keeps one copy of the mesh for all its placements.
    fn shared_shapes(&self, sink: &mut dyn Emission) -> Result<(), Error> {
        let mut groups = BTreeMap::<String, Vec<NodeId>>::new();
        for id in self.evaluated.nodes.keys() {
            check(self.cancelled)?;
            if let Some(key) = self.shape_key(*id) {
                groups.entry(key).or_default().push(*id);
            }
        }
        let taken = self
            .names
            .values()
            .map(|name| name.to_ascii_lowercase())
            .collect::<std::collections::BTreeSet<_>>();
        let mut shared = BTreeMap::new();
        let mut next = 0;
        for ids in groups.values().filter(|ids| ids.len() > 1) {
            let name = loop {
                next += 1;
                let candidate = format!("shared-shape-{next}");
                if !taken.contains(&candidate) {
                    break candidate;
                }
            };
            let state = &self.evaluated.nodes[&ids[0]];
            sink.begin("AttributeBegin", false)?;
            sink.end_directive()?;
            sink.begin("ObjectBegin", false)?;
            sink.positional(&Token::Quoted(name.clone()))?;
            sink.end_directive()?;
            if let MaterialBinding::Resource(material) = state.material {
                sink.begin("NamedMaterial", false)?;
                sink.positional(&Token::Quoted(self.resource_name(material)))?;
                sink.end_directive()?;
            }
            if state.reverse_orientation {
                sink.begin("ReverseOrientation", false)?;
                sink.end_directive()?;
            }
            self.defining.set(true);
            let written = self.node(sink, ids[0]);
            self.defining.set(false);
            written?;
            sink.begin("ObjectEnd", false)?;
            sink.end_directive()?;
            sink.begin("AttributeEnd", false)?;
            sink.end_directive()?;
            for id in ids {
                shared.insert(*id, name.clone());
            }
        }
        let _ = self.shared.set(shared);
        Ok(())
    }

    fn resources(&self, sink: &mut dyn Emission) -> Result<(), Error> {
        let mut resources = self.view.document.resources.values().collect::<Vec<_>>();
        resources.sort_by(|a, b| {
            kind_key(a.kind)
                .cmp(&kind_key(b.kind))
                .then(a.location.cmp(&b.location))
                .then(a.id.cmp(&b.id))
        });
        // A snapshot's index is built once and shared with the export's
        // warnings; a bare document (tests, fixtures) builds its own.
        let references = match self.snapshot {
            Some(snapshot) => snapshot.reference_index(),
            None => std::sync::Arc::new(self.view.document.reference_index()),
        };
        let skipped = unset_imagemaps(&self.view, &references)?
            .iter()
            .map(|resource| resource.id)
            .collect::<std::collections::BTreeSet<_>>();
        let used = used_definitions(&self.view);
        for resource in in_dependency_order(resources, self.view.document) {
            check(self.cancelled)?;
            if skipped.contains(&resource.id) {
                continue;
            }
            // A definition no ObjectInstance reaches (one unpacked into the
            // scene, say) adds nothing; r4 would still build it.
            if resource.kind == ResourceKind::ObjectDefinition && !used.contains(&resource.id) {
                continue;
            }
            self.resource(sink, resource)?;
        }
        Ok(())
    }

    fn resource(&self, sink: &mut dyn Emission, r: &Resource) -> Result<(), Error> {
        match r.kind {
            ResourceKind::ObjectDefinition => self.object_definition(sink, r),
            ResourceKind::Material => {
                if project::gltf_material::is_gltf_like(&r.implementation) {
                    let occupied = self
                        .names
                        .values()
                        .map(|name| name.to_ascii_lowercase())
                        .collect();
                    let declarations = if self.preview {
                        let mut declarations = crate::gltf_export::preview_declarations(
                            r,
                            &self.resource_name(r.id),
                            &occupied,
                        )
                        .0;
                        if self.traced {
                            crate::gltf_export::add_traced(r, &occupied, &mut declarations);
                        }
                        declarations
                    } else {
                        crate::gltf_export::declarations(
                            r,
                            &self.resource_name(r.id),
                            &occupied,
                            Some(self.channels),
                            self.dialect,
                        )
                        .0
                    };
                    for declaration in declarations {
                        match declaration.kind {
                            kind @ (crate::gltf_export::DeclarationKind::Texture
                            | crate::gltf_export::DeclarationKind::FloatTexture) => {
                                sink.begin("Texture", false)?;
                                sink.positional(&Token::Quoted(declaration.name))?;
                                sink.positional(&Token::Quoted(
                                    if kind == crate::gltf_export::DeclarationKind::FloatTexture {
                                        "float"
                                    } else {
                                        "spectrum"
                                    }
                                    .into(),
                                ))?;
                                sink.positional(&Token::Quoted(declaration.implementation))?;
                            }
                            crate::gltf_export::DeclarationKind::Material => {
                                sink.begin("MakeNamedMaterial", false)?;
                                sink.positional(&Token::Quoted(declaration.name))?;
                                sink.builtin_type(&declaration.implementation)?;
                            }
                        }
                        self.parameters(
                            sink,
                            &declaration.parameters,
                            &self.evaluated.resources[&r.id].color_space,
                        )?;
                        sink.end_directive()?;
                    }
                    if !self.preview && self.mirrored_materials.contains(&r.id) {
                        for declaration in crate::gltf_export::mirrored_declarations(
                            r,
                            &self.resource_name(r.id),
                            &occupied,
                            self.channels,
                            self.dialect,
                        )
                        .0
                        {
                            match declaration.kind {
                                kind @ (crate::gltf_export::DeclarationKind::Texture
                                | crate::gltf_export::DeclarationKind::FloatTexture) => {
                                    sink.begin("Texture", false)?;
                                    sink.positional(&Token::Quoted(declaration.name))?;
                                    sink.positional(
                                        &Token::Quoted(
                                            if kind
                                                == crate::gltf_export::DeclarationKind::FloatTexture
                                            {
                                                "float"
                                            } else {
                                                "spectrum"
                                            }
                                            .into(),
                                        ),
                                    )?;
                                    sink.positional(&Token::Quoted(declaration.implementation))?;
                                }
                                crate::gltf_export::DeclarationKind::Material => {
                                    sink.begin("MakeNamedMaterial", false)?;
                                    sink.positional(&Token::Quoted(declaration.name))?;
                                    sink.builtin_type(&declaration.implementation)?;
                                }
                            }
                            self.parameters(
                                sink,
                                &declaration.parameters,
                                &self.evaluated.resources[&r.id].color_space,
                            )?;
                            sink.end_directive()?;
                        }
                    }
                    return Ok(());
                }
                let declared = r.declared_in.as_ref();
                if declared.is_some_and(|d| d.transform.is_some()) {
                    return Err(invalid("material captures transform state"));
                }
                let graphics = declared.and_then(|d| d.graphics.as_ref());
                if let Some(graphics) = graphics {
                    sink.begin("AttributeBegin", false)?;
                    sink.end_directive()?;
                    self.graphics_state(sink, graphics)?;
                }
                sink.begin("MakeNamedMaterial", false)?;
                sink.positional(&Token::Quoted(self.resource_name(r.id)))?;
                sink.builtin_type(&r.implementation)?;
                self.parameters(
                    sink,
                    &r.parameters,
                    &self.evaluated.resources[&r.id].color_space,
                )?;
                sink.end_directive()?;
                if graphics.is_some() {
                    sink.begin("AttributeEnd", false)?;
                    sink.end_directive()?;
                }
                Ok(())
            }
            ResourceKind::Texture | ResourceKind::Medium => {
                let wrap = r
                    .declared_in
                    .as_ref()
                    .is_some_and(|d| d.transform.is_some());
                if wrap {
                    sink.begin("AttributeBegin", false)?;
                    sink.end_directive()?;
                    self.declared_transform(sink, r)?;
                }
                if r.kind == ResourceKind::Texture {
                    sink.begin("Texture", false)?;
                    sink.positional(&Token::Quoted(self.resource_name(r.id)))?;
                    sink.positional(&Token::Quoted(match r.texture_value_type.unwrap() {
                        TextureValueType::Float => "float".into(),
                        TextureValueType::Spectrum => "spectrum".into(),
                    }))?;
                    sink.positional(&Token::Quoted(r.implementation.clone()))?;
                } else {
                    sink.begin("MakeNamedMedium", false)?;
                    sink.positional(&Token::Quoted(self.resource_name(r.id)))?;
                    sink.builtin_type(&r.implementation)?;
                }
                if r.kind == ResourceKind::Texture || sink.medium_parameters() {
                    self.parameters(
                        sink,
                        &r.parameters,
                        &self.evaluated.resources[&r.id].color_space,
                    )?;
                }
                sink.end_directive()?;
                if wrap {
                    sink.begin("AttributeEnd", false)?;
                    sink.end_directive()?;
                }
                Ok(())
            }
            // Spectrum data is emitted where it is referenced: the text
            // export writes an spd file per reference, the program
            // expands the samples. The resource itself declares nothing.
            ResourceKind::SpectrumData => Ok(()),
        }
    }

    fn object_definition(&self, sink: &mut dyn Emission, r: &Resource) -> Result<(), Error> {
        let root = r
            .definition_scope
            .ok_or_else(|| invalid("object definition has no scope"))?;
        sink.begin("AttributeBegin", false)?;
        sink.end_directive()?;
        self.declared_transform(sink, r)?;
        if let Some(graphics) = r.declared_in.as_ref().and_then(|d| d.graphics.as_ref()) {
            self.graphics_state(sink, graphics)?;
        }
        sink.checkpoint(root)?;
        sink.begin("ObjectBegin", false)?;
        sink.positional(&Token::Quoted(self.resource_name(r.id)))?;
        sink.end_directive()?;
        self.children(sink, root)?;
        sink.begin("ObjectEnd", false)?;
        sink.end_directive()?;
        sink.begin("AttributeEnd", false)?;
        sink.end_directive()?;
        Ok(())
    }

    fn declared_transform(&self, sink: &mut dyn Emission, r: &Resource) -> Result<(), Error> {
        let Some(transform) = r.declared_in.as_ref().and_then(|d| d.transform.as_ref()) else {
            return Ok(());
        };
        self.matrix(sink, "Transform", &transform.start)?;
        Ok(())
    }

    /// A posed camera's world-to-camera transform block:
    /// `Transform [inverse(pose)]` before the `Camera` directive.
    fn emit_pose(&self, sink: &mut dyn Emission, pose: &project::CameraPose) -> Result<(), Error> {
        let inverse = project::math::inverse(project::math::Mat4(pose.start))
            .map(|matrix| matrix.0)
            .ok_or_else(|| invalid("a camera pose is not invertible"))?;
        self.matrix(sink, "Transform", &inverse)
    }

    /// The camera declaration's own transform reproduction, for cameras that
    /// carry no pose (older saved projects).
    fn declaration_transform(
        &self,
        sink: &mut dyn Emission,
        state: &project::GraphicsState,
    ) -> Result<(), Error> {
        self.matrix(sink, "Transform", &state.transform.0)
    }

    /// The camera-to-world matrices of a referenced camera: its `pose` when
    /// it carries one, else the inverse of the transform current at its
    /// declaration — the same two cases the evaluator applies.
    fn referenced_camera_to_world(&self, camera: NodeId) -> Result<[f64; 16], Error> {
        if let Some(project::CameraPose { ref start, .. }) = self
            .view
            .node(camera)
            .map(|node| &node.data)
            .and_then(|data| match data {
                NodeKind::Entity { pose, .. } => *pose,
                _ => None,
            })
        {
            return Ok(*start);
        }
        let state = self
            .evaluated
            .nodes
            .get(&camera)
            .ok_or_else(|| invalid("camera is missing from scene options"))?;
        project::math::inverse(state.transform)
            .map(|matrix| matrix.0)
            .ok_or_else(|| invalid("singular camera transform"))
    }

    fn active_transform(
        &self,
        sink: &mut dyn Emission,
        active: ActiveSamples,
    ) -> Result<(), Error> {
        sink.begin("ActiveTransform", false)?;
        sink.positional(&Token::Word(
            match active {
                ActiveSamples::All => "All",
                ActiveSamples::Start => "StartTime",
                ActiveSamples::End => "EndTime",
            }
            .into(),
        ))?;
        sink.end_directive()
    }

    fn matrix(&self, sink: &mut dyn Emission, name: &str, m: &[f64; 16]) -> Result<(), Error> {
        sink.begin(name, true)?;
        for i in 0..16 {
            sink.positional(&Token::Number(format!("{}", m[(i % 4) * 4 + i / 4])))?;
        }
        sink.end_directive()
    }

    fn graphics_state(
        &self,
        sink: &mut dyn Emission,
        graphics: &project::CapturedGraphics,
    ) -> Result<(), Error> {
        if graphics.color_space != "srgb" {
            sink.begin("ColorSpace", false)?;
            sink.positional(&Token::Quoted(graphics.color_space.clone()))?;
            sink.end_directive()?;
        }
        match &graphics.material {
            MaterialBinding::Default => {}
            MaterialBinding::None => {
                sink.begin("Material", false)?;
                sink.positional(&Token::Quoted("interface".into()))?;
                sink.end_directive()?;
            }
            MaterialBinding::Resource(id) => {
                sink.begin("NamedMaterial", false)?;
                sink.positional(&Token::Quoted(self.resource_name(*id)))?;
                sink.end_directive()?;
            }
        }
        if graphics.inside_medium.is_some() || graphics.outside_medium.is_some() {
            sink.begin("MediumInterface", false)?;
            sink.positional(&Token::Quoted(
                graphics
                    .inside_medium
                    .map(|id| self.resource_name(id))
                    .unwrap_or_default(),
            ))?;
            sink.positional(&Token::Quoted(
                graphics
                    .outside_medium
                    .map(|id| self.resource_name(id))
                    .unwrap_or_default(),
            ))?;
            sink.end_directive()?;
        }
        if graphics.reverse_orientation {
            sink.begin("ReverseOrientation", false)?;
            sink.end_directive()?;
        }
        Ok(())
    }

    fn children(&self, sink: &mut dyn Emission, id: NodeId) -> Result<(), Error> {
        let node = self.view.node(id).ok_or_else(|| invalid("missing node"))?;
        let NodeKind::Scope { children, .. } = &node.data else {
            return Err(invalid("expected a scope"));
        };
        for child in children {
            self.node(sink, *child)?;
        }
        Ok(())
    }

    /// Whether the node is written: its keyed flag for this frame, else its
    /// own. The preview also keeps an inactive node with an Animator, since
    /// an active key may turn it on; the preview hides it while it is off.
    fn is_active(&self, id: NodeId) -> bool {
        self.sequence
            .and_then(|sequence| sequence.active.get(&id).copied())
            .unwrap_or_else(|| {
                self.view.node(id).is_some_and(|node| {
                    node.active
                        || (self.preview
                            && node.animator.is_some()
                            && self.view.scene.nodes.contains_key(&id))
                })
            })
    }

    pub fn node(&self, sink: &mut dyn Emission, id: NodeId) -> Result<(), Error> {
        check(self.cancelled)?;
        sink.checkpoint(id)?;
        let source = self.view.node(id).ok_or_else(|| invalid("missing node"))?;
        if let Some(sequence) = self.sequence {
            if let Some(replacements) = sequence.transforms.get(&id) {
                for replacement in replacements {
                    self.sequence_transform(sink, replacement)?;
                }
                return Ok(());
            }
            if sequence.skip_transforms.contains(&id) {
                return Ok(());
            }
        }
        if !self.is_active(id) {
            return Ok(());
        }
        if self.view.document.definition_nodes.contains_key(&id)
            && matches!(
                source.data,
                NodeKind::Entity {
                    entity: EntityKind::Light | EntityKind::AreaLight | EntityKind::Camera,
                    ..
                }
            )
        {
            return Ok(());
        }
        if let NodeKind::Scope {
            owned_object: Some(owner),
            ..
        } = &source.data
            && !self.is_active(*owner)
        {
            return Ok(());
        }
        if !self.defining.get()
            && let Some(name) = self.shared.get().and_then(|shared| shared.get(&id))
        {
            sink.begin("ObjectInstance", false)?;
            sink.positional(&Token::Quoted(name.clone()))?;
            return sink.end_directive();
        }
        let isolated = !matches!(source.data, NodeKind::Scope { .. })
            && self
                .sequence
                .is_some_and(|sequence| sequence.scoped_injections.contains_key(&id));
        if isolated {
            sink.begin("AttributeBegin", false)?;
            sink.end_directive()?;
            if let Some(sequence) = self.sequence
                && let Some(injections) = sequence.scoped_injections.get(&id)
            {
                for injection in injections {
                    self.sequence_transform(sink, injection)?;
                }
            }
        }
        if !matches!(source.data, NodeKind::Scope { .. })
            && let Some(sequence) = self.sequence
            && let Some(injections) = sequence.injections.get(&id)
        {
            for injection in injections {
                self.sequence_transform(sink, injection)?;
            }
        }
        match &self
            .view
            .node(id)
            .ok_or_else(|| invalid("missing node"))?
            .data
        {
            NodeKind::Scope {
                scope,
                children,
                parent_camera,
                ..
            } => {
                let (start, end) = match scope {
                    // WorldBegin is emitted by `whole_scene` before resources.
                    ScopeKind::World => ("", ""),
                    ScopeKind::Attribute => ("AttributeBegin", "AttributeEnd"),
                    ScopeKind::Transform => ("TransformBegin", "TransformEnd"),
                    // Object scopes are emitted from their resource, not the tree.
                    ScopeKind::ObjectDefinition => ("", ""),
                };
                if !start.is_empty() {
                    sink.begin(start, false)?;
                    sink.end_directive()?;
                }
                // A camera-attached group enters with the camera's
                // camera-to-world transform, so the exported group renders
                // where the camera is without referencing it.
                if let Some(camera) = parent_camera {
                    // A sequence frame moves the render camera; attached
                    // groups follow its sampled pose. Static export writes
                    // one matrix.
                    if let Some(sampled) = self
                        .sequence
                        .and_then(|sequence| sequence.camera.as_ref())
                        .filter(|sampled| sampled.node == *camera)
                    {
                        match sampled.end {
                            Some(end) if end != sampled.start => {
                                self.active_transform(sink, ActiveSamples::Start)?;
                                self.matrix(sink, "Transform", &sampled.start.0)?;
                                self.active_transform(sink, ActiveSamples::End)?;
                                self.matrix(sink, "Transform", &end.0)?;
                                self.active_transform(sink, ActiveSamples::All)?;
                            }
                            _ => {
                                self.active_transform(sink, ActiveSamples::All)?;
                                self.matrix(sink, "Transform", &sampled.start.0)?;
                            }
                        }
                    } else {
                        let transform = self.referenced_camera_to_world(*camera)?;
                        self.matrix(sink, "Transform", &transform)?;
                    }
                }
                if let Some(sequence) = self.sequence
                    && let Some(injections) = sequence.injections.get(&id)
                {
                    for injection in injections {
                        self.sequence_transform(sink, injection)?;
                    }
                }
                for child in children {
                    self.node(sink, *child)?;
                }
                if !end.is_empty() {
                    sink.begin(end, false)?;
                    sink.end_directive()?;
                }
            }
            NodeKind::State { operation } => match operation {
                StateOperation::Transform(t) => match t {
                    TransformOperation::Identity => {
                        sink.begin("Identity", false)?;
                        sink.end_directive()?;
                    }
                    TransformOperation::Translate(v) | TransformOperation::Scale(v) => {
                        sink.begin(
                            if matches!(t, TransformOperation::Translate(_)) {
                                "Translate"
                            } else {
                                "Scale"
                            },
                            false,
                        )?;
                        for n in v {
                            sink.positional(&Token::Number(format!("{n}")))?;
                        }
                        sink.end_directive()?;
                    }
                    TransformOperation::LookAt(v) => {
                        sink.begin("LookAt", false)?;
                        for n in v {
                            sink.positional(&Token::Number(format!("{n}")))?;
                        }
                        sink.end_directive()?;
                    }
                    TransformOperation::Rotate { degrees, axis } => {
                        sink.begin("Rotate", false)?;
                        sink.positional(&Token::Number(format!("{degrees}")))?;
                        for n in axis {
                            sink.positional(&Token::Number(format!("{n}")))?;
                        }
                        sink.end_directive()?;
                    }
                    TransformOperation::Replace(m) | TransformOperation::Concat(m) => {
                        sink.begin(
                            if matches!(t, TransformOperation::Replace(_)) {
                                "Transform"
                            } else {
                                "ConcatTransform"
                            },
                            true,
                        )?;
                        for i in 0..16 {
                            sink.positional(&Token::Number(format!("{}", m[(i % 4) * 4 + i / 4])))?;
                        }
                        sink.end_directive()?;
                    }
                },
                StateOperation::Material(binding) => match binding {
                    MaterialBinding::Resource(id) => {
                        sink.begin("NamedMaterial", false)?;
                        sink.positional(&Token::Quoted(self.resource_name(*id)))?;
                        sink.end_directive()?;
                    }
                    MaterialBinding::None => {
                        sink.begin("Material", false)?;
                        sink.positional(&Token::Quoted("interface".into()))?;
                        sink.end_directive()?;
                    }
                    MaterialBinding::Default => {
                        return Err(unsupported("explicit reset to implicit default material"));
                    }
                },
                StateOperation::Medium { inside, outside } => {
                    sink.begin("MediumInterface", false)?;
                    sink.positional(&Token::Quoted(
                        inside.map(|id| self.resource_name(id)).unwrap_or_default(),
                    ))?;
                    sink.positional(&Token::Quoted(
                        outside.map(|id| self.resource_name(id)).unwrap_or_default(),
                    ))?;
                    sink.end_directive()?;
                }
                StateOperation::ReverseOrientation => {
                    sink.begin("ReverseOrientation", false)?;
                    sink.end_directive()?;
                }
                StateOperation::ColorSpace(s) => {
                    sink.begin("ColorSpace", false)?;
                    sink.positional(&Token::Quoted(s.clone()))?;
                    sink.end_directive()?;
                }
                StateOperation::DefineCoordinates(s) => {
                    sink.begin("CoordinateSystem", false)?;
                    sink.positional(&Token::Quoted(s.clone()))?;
                    sink.end_directive()?;
                }
                StateOperation::UseCoordinates(s) => {
                    sink.begin("CoordSysTransform", false)?;
                    sink.positional(&Token::Quoted(s.clone()))?;
                    sink.end_directive()?;
                }
            },
            NodeKind::Instance { definition } => {
                sink.begin("ObjectInstance", false)?;
                sink.positional(&Token::Quoted(self.resource_name(*definition)))?;
                sink.end_directive()?;
            }
            NodeKind::Entity {
                entity,
                implementation,
                parameters,
                pose,
                ..
            } => {
                let gltf_material = if *entity == EntityKind::Shape {
                    match &self.evaluated.nodes[&id].material {
                        MaterialBinding::Resource(resource) => {
                            self.view.resource(*resource).filter(|r| {
                                r.kind == ResourceKind::Material
                                    && project::gltf_material::is_gltf_like(&r.implementation)
                            })
                        }
                        _ => None,
                    }
                } else {
                    None
                };
                use crate::mesh_uv::Orientation;
                let normal_mapped = gltf_material.is_some_and(|material| {
                    material.parameters.iter().any(|parameter| {
                        parameter.name == project::gltf_material::NORMAL_MAP
                            && matches!(&parameter.values, ParameterValues::Assets(ids) if !ids.is_empty())
                    })
                });
                let orientation = if !self.preview && normal_mapped && implementation == "plymesh" {
                    crate::mesh_uv::filename_asset(parameters)
                        .and_then(|asset| self.mesh_uv.get(&asset).copied())
                        .unwrap_or_default()
                } else {
                    Orientation::Standard
                };
                let deformed = self.deformed_meshes.get(&id);
                // A mixed-UV normal-mapped deformed mesh is written as one
                // PLY per handedness group; every other deformed mesh is
                // written whole.
                let split_uv = match deformed {
                    Some(DeformedMesh::Split { .. }) => true,
                    Some(DeformedMesh::Whole(_)) => false,
                    None => {
                        matches!(orientation, Orientation::Mixed)
                            && !crate::mesh_uv::needs_ply_displacement(parameters)
                    }
                };
                let mirrored_transform = determinant(&self.evaluated.nodes[&id].transform) < 0.;
                // pbrt-v4 has no emissive material, so every emission becomes
                // a light; r4 lights only one-color emission, whose material
                // then binds its surface. Instanced shapes cannot hold lights.
                let area_light = gltf_material
                    .filter(|_| !self.preview)
                    .filter(|_| {
                        self.evaluated.nodes[&id].area_light.is_none()
                            && !self.view.document.definition_nodes.contains_key(&id)
                    })
                    .and_then(|material| match self.dialect {
                        crate::Dialect::PbrtV4 => crate::gltf_export::emissive(material),
                        crate::Dialect::PbrtR4 => crate::gltf_export::constant_emissive(material),
                    });
                let wrapped_emission = area_light.is_some();
                if wrapped_emission {
                    sink.begin("AttributeBegin", false)?;
                    sink.end_directive()?;
                    sink.begin("AreaLightSource", false)?;
                    sink.positional(&Token::Quoted("diffuse".into()))?;
                    sink.begin_parameter("rgb", "L")?;
                    for value in area_light.unwrap() {
                        sink.parameter_value(&Token::Number(value.to_string()))?;
                    }
                    sink.end_parameter()?;
                    sink.end_directive()?;
                }
                let inline_mesh = if deformed.is_some() {
                    None
                } else if matches!(entity, EntityKind::Shape) && implementation == "plymesh" {
                    self.inline_mesh(parameters, split_uv)?
                } else {
                    None
                };
                let whole_deformed_parameters = match deformed {
                    Some(DeformedMesh::Whole(path)) => Some(ply_parameters(parameters, path)),
                    _ => None,
                };
                // A posed camera writes its inverse pose ahead of its
                // directive wherever it sits in Options.
                if matches!(entity, EntityKind::Camera)
                    && let Some(pose) = pose.as_ref()
                {
                    self.emit_pose(sink, pose)?;
                }
                // Export folds the approximated coverage in; the preview
                // cuts a mask with the material's own alpha (Lit reads blend
                // from the material).
                let coverage = match gltf_material {
                    Some(r) if self.preview => {
                        let occupied = self
                            .names
                            .values()
                            .map(|name| name.to_ascii_lowercase())
                            .collect();
                        crate::gltf_export::preview_declarations(
                            r,
                            &self.resource_name(r.id),
                            &occupied,
                        )
                        .1
                    }
                    Some(r) => {
                        // The same call as the material's declarations, so
                        // the shape names the texture it actually declared.
                        let occupied = self
                            .names
                            .values()
                            .map(|name| name.to_ascii_lowercase())
                            .collect();
                        crate::gltf_export::declarations(
                            r,
                            &self.resource_name(r.id),
                            &occupied,
                            Some(self.channels),
                            self.dialect,
                        )
                        .2
                    }
                    None => None,
                };
                let groups: &[Option<bool>] = if split_uv {
                    &[Some(false), Some(true)]
                } else {
                    &[None]
                };
                for &group in groups {
                    let mirrored_uv = group.unwrap_or(matches!(orientation, Orientation::Mirrored));
                    let variant = gltf_material.filter(|material| {
                        (mirrored_transform ^ mirrored_uv)
                            && self.mirrored_materials.contains(&material.id)
                    });
                    // r4 carries glTF emission in the material; a node with its
                    // own AreaLightSource keeps only that light, as pbrt-v4 does.
                    let surface = !self.preview
                        && self.dialect == crate::Dialect::PbrtR4
                        && (wrapped_emission
                            || self.evaluated.nodes[&id].area_light.is_some()
                                && gltf_material
                                    .and_then(crate::gltf_export::emissive)
                                    .is_some());
                    let bound = gltf_material.filter(|_| variant.is_some() || surface);
                    if let Some(material) = bound {
                        self.bind_material_variant(sink, material, variant.is_some(), surface)?;
                    }
                    sink.begin(
                        match entity {
                            EntityKind::Shape => "Shape",
                            EntityKind::Camera => "Camera",
                            EntityKind::Light => "LightSource",
                            EntityKind::AreaLight => "AreaLightSource",
                        },
                        false,
                    )?;
                    sink.positional(&Token::Quoted(
                        if inline_mesh.is_some() {
                            "trianglemesh"
                        } else if deformed.is_some() {
                            "plymesh"
                        } else {
                            implementation
                        }
                        .to_owned(),
                    ))?;
                    let group_parameters;
                    let source_parameters = match deformed {
                        Some(DeformedMesh::Split { standard, mirrored }) => {
                            group_parameters = ply_parameters(
                                parameters,
                                if group == Some(true) {
                                    mirrored
                                } else {
                                    standard
                                },
                            );
                            &group_parameters
                        }
                        Some(DeformedMesh::Whole(_)) => whole_deformed_parameters
                            .as_deref()
                            .expect("whole deformed parameters built above"),
                        None => parameters,
                    };
                    if let Some(mesh) = &inline_mesh {
                        let partition =
                            group.map(|mirrored| crate::mesh_uv::partition(mesh, mirrored));
                        let mut values = mesh_parameters(partition.as_ref().unwrap_or(mesh));
                        values.extend(
                            source_parameters
                                .iter()
                                .filter(|p| {
                                    !matches!(
                                        p.name.as_str(),
                                        "filename" | "displacement" | "edgelength"
                                    )
                                })
                                .cloned(),
                        );
                        if let Some(coverage) = coverage.clone() {
                            apply_coverage(&mut values, coverage);
                        }
                        self.parameters(sink, &values, &self.evaluated.nodes[&id].color_space)?;
                    } else if let Some(coverage) = coverage.clone() {
                        let mut values = source_parameters.to_vec();
                        apply_coverage(&mut values, coverage);
                        self.parameters(sink, &values, &self.evaluated.nodes[&id].color_space)?;
                    } else {
                        self.parameters(
                            sink,
                            source_parameters,
                            &self.evaluated.nodes[&id].color_space,
                        )?;
                    }
                    sink.end_directive()?;
                    if bound.is_some() {
                        sink.begin("AttributeEnd", false)?;
                        sink.end_directive()?;
                    }
                }
                if wrapped_emission {
                    sink.begin("AttributeEnd", false)?;
                    sink.end_directive()?;
                }
            }
            NodeKind::Configuration {
                configuration,
                implementation,
                parameters,
            } => {
                sink.begin(
                    match configuration {
                        ConfigurationKind::Film => "Film",
                        ConfigurationKind::Sampler => "Sampler",
                        ConfigurationKind::Integrator => "Integrator",
                        ConfigurationKind::PixelFilter => "PixelFilter",
                        ConfigurationKind::Accelerator => "Accelerator",
                    },
                    false,
                )?;
                sink.positional(&Token::Quoted(implementation.clone()))?;
                if *configuration == ConfigurationKind::Film {
                    let mut params = parameters
                        .iter()
                        .filter(|p| p.name != "filename")
                        .cloned()
                        .collect::<Vec<_>>();
                    if let Some(time) = self.replaced_shutter_time() {
                        let iso = float_parameter(&params, "iso", 100.0);
                        params.retain(|p| p.name != "iso");
                        params.push(project::Parameter::floats("iso", [iso * time]));
                    }
                    self.parameters(sink, &params, &self.evaluated.nodes[&id].color_space)?;
                    sink.film_filename()?;
                } else {
                    self.parameters(sink, parameters, &self.evaluated.nodes[&id].color_space)?;
                }
                sink.end_directive()?;
            }
            NodeKind::Option { name, value } => {
                sink.begin("Option", false)?;
                sink.positional(&Token::Quoted(name.clone()))?;
                sink.positional(&match value {
                    OptionValue::Bool(value) => Token::Word(value.to_string()),
                    OptionValue::Integer(value) => Token::Number(value.to_string()),
                    OptionValue::Float(value) => Token::Number(scalar(value)),
                    OptionValue::String(value) => Token::Quoted(value.clone()),
                })?;
                sink.end_directive()?;
            }
        }
        if isolated {
            sink.begin("AttributeEnd", false)?;
            sink.end_directive()?;
        }
        Ok(())
    }

    fn parameters(
        &self,
        sink: &mut dyn Emission,
        parameters: &[project::Parameter],
        color_space: &str,
    ) -> Result<(), Error> {
        for p in parameters {
            check(self.cancelled)?;
            if matches!(&p.color_space, project::ColorSpaceBinding::Explicit(s) if s != color_space)
            {
                return Err(unsupported("per-parameter color space override"));
            }
            sink.begin_parameter(&p.value_type, &p.name)?;
            match &p.values {
                ParameterValues::Floats(v) => {
                    for n in v {
                        sink.parameter_value(&Token::Number(scalar(n)))?;
                    }
                }
                ParameterValues::Integers(v) => {
                    for n in v {
                        sink.parameter_value(&Token::Number(format!("{n}")))?;
                    }
                }
                ParameterValues::Booleans(v) => {
                    for n in v {
                        sink.parameter_value(&Token::Word(format!("{n}")))?;
                    }
                }
                ParameterValues::Strings(v) | ParameterValues::BuiltinSpectra(v) => {
                    for s in v {
                        sink.parameter_value(&Token::Quoted(s.clone()))?;
                    }
                }
                ParameterValues::Resources {
                    kind: ResourceKind::SpectrumData,
                    ids,
                } => {
                    for id in ids {
                        if sink.expand_spectrum_samples() {
                            let resource = self
                                .view
                                .resource(*id)
                                .ok_or_else(|| invalid("missing spectrum data resource"))?;
                            let (wavelengths, values) =
                                spectrum_samples(resource, |asset| self.asset_path(asset))?;
                            // The preview transfer decimates long curves. The text
                            // export's sink never reaches this code.
                            let curve = decimated_preview_curve(
                                wavelengths.into_iter().zip(values).collect(),
                            );
                            for (wavelength, value) in curve {
                                sink.parameter_value(&Token::Number(wavelength.to_string()))?;
                                sink.parameter_value(&Token::Number(value.to_string()))?;
                            }
                        } else {
                            let path = self
                                .spectra
                                .get(id)
                                .cloned()
                                .unwrap_or_else(|| self.resource_name(*id));
                            sink.parameter_value(&Token::Quoted(path))?;
                        }
                    }
                }
                ParameterValues::Resources { ids, .. } => {
                    for id in ids {
                        sink.parameter_value(&Token::Quoted(self.resource_name(*id)))?;
                    }
                }
                ParameterValues::Assets(ids) => {
                    for id in ids {
                        sink.parameter_value(&Token::Quoted(self.assets[id].clone()))?;
                    }
                }
                ParameterValues::Array {
                    asset,
                    encoding,
                    count,
                } => {
                    if !self.view.document.assets.contains_key(asset) {
                        return Err(invalid("missing array asset"));
                    }
                    let mut input =
                        std::io::BufReader::new(std::fs::File::open(self.asset_path(*asset)?)?);
                    for index in 0..*count {
                        if index % 4096 == 0 {
                            check(self.cancelled)?;
                        }
                        let mut bytes = [0; 8];
                        match encoding {
                            project::ArrayEncoding::F64Le => {
                                input.read_exact(&mut bytes)?;
                                let n = f64::from_le_bytes(bytes);
                                sink.parameter_value(&Token::Number(if n.is_nan() {
                                    "nan".into()
                                } else {
                                    n.to_string()
                                }))?;
                            }
                            project::ArrayEncoding::I64Le => {
                                input.read_exact(&mut bytes)?;
                                sink.parameter_value(&Token::Number(
                                    i64::from_le_bytes(bytes).to_string(),
                                ))?;
                            }
                            project::ArrayEncoding::BoolU8 => {
                                input.read_exact(&mut bytes[..1])?;
                                if bytes[0] > 1 {
                                    return Err(invalid("invalid bool array byte"));
                                }
                                sink.parameter_value(&Token::Word((bytes[0] == 1).to_string()))?;
                            }
                        }
                    }
                }
            }
            sink.end_parameter()?;
        }
        Ok(())
    }
}

/// The scene.pbrt text consumer. Byte-for-byte the previous Writer:
/// whitespace quirks live HERE and nowhere else.
pub(crate) struct TextSink<'a, W: Write> {
    pub(crate) file: crate::export::LineWriter<W>,
    pub(crate) node_sources: &'a mut BTreeMap<u64, NodeId>,
    bracket: bool,
}

impl<'a, W: Write> TextSink<'a, W> {
    pub(crate) fn new(
        file: crate::export::LineWriter<W>,
        node_sources: &'a mut BTreeMap<u64, NodeId>,
    ) -> Self {
        Self {
            file,
            node_sources,
            bracket: false,
        }
    }
}

impl<W: Write> Emission for TextSink<'_, W> {
    fn checkpoint(&mut self, node: NodeId) -> Result<(), Error> {
        self.node_sources.insert(self.file.line, node);
        Ok(())
    }
    fn begin(&mut self, name: &str, bracket: bool) -> Result<(), Error> {
        self.bracket = bracket;
        if bracket {
            write!(self.file, "{name} [")?;
        } else {
            write!(self.file, "{name}")?;
        }
        Ok(())
    }
    fn positional(&mut self, token: &Token) -> Result<(), Error> {
        write!(self.file, " {}", token.lexeme())?;
        Ok(())
    }
    fn builtin_type(&mut self, implementation: &str) -> Result<(), Error> {
        write!(self.file, " \"string type\" [{}]", quoted(implementation))?;
        Ok(())
    }
    fn begin_parameter(&mut self, value_type: &str, name: &str) -> Result<(), Error> {
        write!(self.file, " {} [", quoted(&format!("{value_type} {name}")))?;
        Ok(())
    }
    fn parameter_value(&mut self, token: &Token) -> Result<(), Error> {
        write!(self.file, " {}", token.lexeme())?;
        Ok(())
    }
    fn end_parameter(&mut self) -> Result<(), Error> {
        write!(self.file, " ]")?;
        Ok(())
    }
    fn film_filename(&mut self) -> Result<(), Error> {
        write!(self.file, " \"string filename\" [\"render.exr\"]")?;
        Ok(())
    }
    fn end_directive(&mut self) -> Result<(), Error> {
        if self.bracket {
            write!(self.file, " ]")?;
        }
        writeln!(self.file)?;
        self.bracket = false;
        Ok(())
    }
}

/// The program consumer: shares the emitter with the text path so the two
/// outputs cannot drift. One `Emission` event = one scene.pbrt token
/// sequence; every value is classified by the real lexer.
pub(crate) struct ProgramSink {
    staged: Option<StagedDirective>,
    pending_origin: Option<NodeId>,
    program: scene_parse::PreviewProgram,
    origins: BTreeMap<u32, protocol::EntityId>,
}

/// Directive under construction. `in_parameter` is the open parameter, if
/// any; positional and parameter values accumulate until `end_directive`.
struct StagedDirective {
    name: String,
    bracket: bool,
    positional: Vec<scene_parse::Value>,
    positional_tokens: Vec<String>,
    parameters: Vec<scene_parse::Parameter>,
    in_parameter: Option<scene_parse::Parameter>,
}

impl ProgramSink {
    pub(crate) fn new() -> Self {
        Self {
            staged: None,
            pending_origin: None,
            program: scene_parse::PreviewProgram::default(),
            origins: BTreeMap::new(),
        }
    }

    pub(crate) fn finish(mut self) -> scene_parse::PreviewProgram {
        assert!(self.staged.is_none(), "program sink ended mid-directive");
        self.program.directives.shrink_to_fit();
        self.program.origins = self.origins;
        self.program
    }

    fn staged_mut(&mut self) -> Result<&mut StagedDirective, Error> {
        self.staged
            .as_mut()
            .ok_or_else(|| invalid("emitter produced a token outside a directive".to_string()))
    }
}

impl Default for ProgramSink {
    fn default() -> Self {
        Self::new()
    }
}

impl Emission for ProgramSink {
    fn checkpoint(&mut self, node: NodeId) -> Result<(), Error> {
        // The node that most recently started owns every directive emitted
        // until the next checkpoint (mirrors TextSink's line table).
        self.pending_origin = Some(node);
        Ok(())
    }
    fn begin(&mut self, name: &str, bracket: bool) -> Result<(), Error> {
        let origin = self.pending_origin.take();
        self.staged = Some(StagedDirective {
            name: name.to_string(),
            bracket,
            positional: Vec::new(),
            positional_tokens: Vec::new(),
            parameters: Vec::new(),
            in_parameter: None,
        });
        if let Some(node) = origin {
            self.origins
                .insert(self.next_line(), EntityId::new(node.to_string()));
        }
        Ok(())
    }
    fn positional(&mut self, token: &Token) -> Result<(), Error> {
        let lexeme = token.lexeme();
        let staged = self.staged_mut()?;
        staged
            .positional
            .push(scene_parse::Value::classify(&lexeme));
        staged.positional_tokens.push(lexeme);
        Ok(())
    }
    fn builtin_type(&mut self, implementation: &str) -> Result<(), Error> {
        // Same semantics the text path prints: a leading `string type`
        // parameter (packed there, plain here).
        self.begin_parameter("string", "type")?;
        self.parameter_value(&Token::Quoted(implementation.to_string()))?;
        self.end_parameter()
    }
    fn begin_parameter(&mut self, value_type: &str, name: &str) -> Result<(), Error> {
        let staged = self.staged_mut()?;
        staged.in_parameter = Some(scene_parse::Parameter {
            value_type: value_type.to_string(),
            name: name.to_string(),
            values: Vec::new(),
            value_tokens: Vec::new(),
            line: 0,
            column: 0,
        });
        Ok(())
    }
    fn parameter_value(&mut self, token: &Token) -> Result<(), Error> {
        let lexeme = token.lexeme();
        let staged = self.staged_mut()?;
        let parameter = staged
            .in_parameter
            .as_mut()
            .ok_or_else(|| invalid("emitter produced a value outside a parameter".to_string()))?;
        parameter.values.push(scene_parse::Value::classify(&lexeme));
        parameter.value_tokens.push(lexeme);
        Ok(())
    }
    fn end_parameter(&mut self) -> Result<(), Error> {
        let staged = self.staged_mut()?;
        if let Some(parameter) = staged.in_parameter.take() {
            staged.parameters.push(parameter);
        }
        Ok(())
    }
    fn film_filename(&mut self) -> Result<(), Error> {
        self.begin_parameter("string", "filename")?;
        self.parameter_value(&Token::Quoted("render.exr".to_string()))?;
        self.end_parameter()
    }
    /// The program resolves SpectrumData references itself.
    fn expand_spectrum_samples(&self) -> bool {
        true
    }
    /// The preview never draws media; the program keeps the medium's
    /// name and type without expanding its bulk arrays.
    fn medium_parameters(&self) -> bool {
        false
    }
    fn end_directive(&mut self) -> Result<(), Error> {
        let staged = self
            .staged
            .take()
            .ok_or_else(|| invalid("emitter ended a directive it never began".to_string()))?;
        if staged.in_parameter.is_some() {
            return Err(invalid(
                "emitter ended a directive inside an open parameter".to_string(),
            ));
        }
        // `bracket` is text syntax for matrix transforms; the positional
        // values are already complete, so the program keeps the directive.
        let _ = staged.bracket;
        // The 1-based ordinal doubles as the directive's `line`, matching
        // the origin table keys checked out at checkpoints.
        let line = self.next_line();
        self.program.directives.push(scene_parse::Directive {
            offset: 0,
            length: 0,
            positional_tokens: staged.positional_tokens,
            name: staged.name,
            path: scene_parse::PREVIEW_PATH.to_string(),
            line,
            column: 0,
            positional: staged.positional,
            parameters: staged.parameters,
        });
        Ok(())
    }
}

impl ProgramSink {
    fn next_line(&self) -> u32 {
        self.program.directives.len() as u32 + 1
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `Option` stores a typed value and the emitter prints its
    /// canonical lexical form.
    #[test]
    fn option_values_are_emitted_from_their_typed_value() {
        let temp = tempfile::tempdir().unwrap();
        let next_project = std::cell::Cell::new(0);
        let emit = |value: OptionValue| -> Result<scene_parse::PreviewProgram, Error> {
            let mut document = project::ProjectDocument::new("Option");
            let node = project::Node::new(
                "Option",
                NodeKind::Option {
                    name: "seed".into(),
                    value,
                },
            );
            let id = node.id;
            let scene_id = document.default_scene.unwrap();
            let scene = std::sync::Arc::make_mut(document.scenes.get_mut(&scene_id).unwrap());
            scene.options.push(id);
            scene.nodes.insert(id, node);
            let view = document.default_scene_view().unwrap();
            let evaluated = project::evaluate(&view).unwrap();
            let names = resource_names(&document);
            let assets = BTreeMap::new();
            let spectra = BTreeMap::new();
            let channels = BTreeMap::new();
            let project_path = temp.path().join(format!("project-{}", next_project.get()));
            next_project.set(next_project.get() + 1);
            let store = project::ProjectStore::Folder(
                project::FolderStore::create(
                    &project_path,
                    document.id,
                    &document.title,
                    project::Revision::initial(),
                )
                .unwrap(),
            );
            let emitter = Emitter {
                preview: false,
                traced: false,
                dialect: crate::Dialect::PbrtR4,
                snapshot: None,
                view,
                evaluated: &evaluated,
                store: Some(&store),
                assets: &assets,
                channels: &channels,
                mirrored_materials: &std::collections::BTreeSet::new(),
                mesh_uv: &BTreeMap::new(),
                names: &names,
                spectra: &spectra,
                cancelled: &|| false,
                sequence: None,
                asset_paths: None,
                deformed_meshes: &BTreeMap::new(),
                shared: Default::default(),
                defining: Default::default(),
            };
            let mut sink = ProgramSink::new();
            emitter.whole_scene(&mut sink)?;
            Ok(sink.finish())
        };

        for (value, expected) in [
            (OptionValue::Integer(42), "42"),
            (OptionValue::Bool(true), "true"),
            (OptionValue::String("camera".into()), "\"camera\""),
        ] {
            let program = emit(value).expect("typed Option");
            let option = program
                .directives
                .iter()
                .find(|directive| directive.name == "Option")
                .expect("Option directive");
            assert_eq!(option.positional_tokens, vec!["\"seed\"", expected]);
        }
    }
}

#[cfg(test)]
mod tangent_mesh_tests {
    use super::mesh_parameters;
    use project::ParameterValues;

    #[test]
    fn quads_split_into_two_triangles_sharing_the_face_index() {
        let mesh = mesh::Mesh {
            positions: mesh::Positions::F32(vec![[0., 0., 0.]; 5]),
            triangles: vec![[0, 1, 4]],
            quads: vec![[0, 1, 2, 3]],
            tangents: Some(vec![[1., 0., 0.]; 5]),
            face_indices: Some(vec![7, 9]),
            ..mesh::Mesh::default()
        };
        let parameters = mesh_parameters(&mesh);
        let values = |name: &str| {
            parameters
                .iter()
                .find(|p| p.name == name)
                .map(|p| p.values.clone())
                .unwrap()
        };
        assert_eq!(
            values("indices"),
            ParameterValues::Integers(vec![0, 1, 4, 0, 1, 2, 0, 2, 3])
        );
        assert_eq!(
            values("faceIndices"),
            ParameterValues::Integers(vec![7, 9, 9])
        );
    }
}

/// Folds a glTF material's coverage into the shape's `alpha`, so only one is
/// written: two float alphas multiply, a texture coverage replaces it.
// shortcut: a texture-valued shape alpha is replaced by the coverage, upgrade if someone combines the two.
fn apply_coverage(values: &mut Vec<project::Parameter>, coverage: project::Parameter) {
    let own = values
        .iter()
        .position(|p| p.name == "alpha")
        .map(|index| values.remove(index));
    let alpha = match (&coverage.values, own.map(|p| p.values)) {
        (project::ParameterValues::Floats(c), Some(project::ParameterValues::Floats(v))) => {
            match (c.first(), v.first()) {
                (Some(project::FloatValue::Finite(c)), Some(project::FloatValue::Finite(a))) => {
                    project::Parameter::floats("alpha", [a * c])
                }
                _ => coverage,
            }
        }
        _ => coverage,
    };
    values.push(alpha);
}
