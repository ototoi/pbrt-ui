//! One application contract for preview resource updates (shared, no wgpu).
//! `PreviewUpdate` is the only way accepted state changes reach the GPU
//! worker; it replaces per-command and per-light workarounds. Immutable
//! [`PreviewResources`] (shared by `Arc`) plus a [`PreviewFrame`] pose are
//! accepted together; applied `(base, appearance_gen, request_id)` is
//! confirmed and stale candidates rejected. Public wire, saves and package
//! formats are unchanged; package output is a separate adapter.

use crate::geometry::{Bounds, CameraRecord, DrawRecord, GeometryManifest, LightRecord};
use std::collections::BTreeMap;
use std::sync::Arc;
/// Stable identity of a prepared base (opaque; compared, never reused).
pub type BaseId = u64;
/// Stable per-draw geometry identity (existing mesh-keyed `mesh_id`/draw id).
pub type GeometryId = u64;
/// Stable per-appearance identity key.
pub type AppearanceId = String;
/// Appearance generation: bumped on any appearance resource change.
pub type AppearanceGen = u64;
/// Per-request identity; result echoes it; stale results are `OutOfDate`.
pub type RequestId = u64;

/// Immutable prepared resources for one base: meshes, appearance, lights,
/// base placement, shared by `Arc`. Built once per base revision; frame
/// evaluation never mutates it. Capture/pick hold a lease (`Arc` clone).
#[derive(Clone, Debug)]
pub struct PreviewResources {
    pub base: BaseId,
    /// Published geometry manifest form (existing; package adapter reads it).
    pub manifest: Arc<GeometryManifest>,
    /// Immutable content-addressed blobs (mesh + image), `Arc`-shared.
    pub blobs: Arc<BTreeMap<String, Arc<[u8]>>>,
    /// Mesh editions for incremental reuse (mesh-keyed).
    pub editions: BTreeMap<u64, u64>,
    /// Appearance generation.
    pub appearance_gen: AppearanceGen,
    /// Per-draw geometry keys (stable; pose-independent).
    pub geometry_ids: BTreeMap<u64, GeometryId>,
    /// Per-draw/light appearance keys (stable; mesh-independent).
    pub appearance_ids: BTreeMap<String, AppearanceId>,
    pub warning_count: usize,
    pub diagnostic_lines: Arc<[String]>,
    pub object_bounds: Arc<BTreeMap<u64, Bounds>>,
}

/// Deformed vertex data for one skinned mesh, in the same rebased
/// object-space layout as the mesh's vertex buffer. Only skinned meshes
/// whose pose can change carry an entry; static meshes send nothing.
#[derive(Clone, Debug, PartialEq)]
pub struct DeformedMesh {
    pub positions: Vec<[f32; 3]>,
    pub normals: Vec<[f32; 3]>,
    pub bounds: Bounds,
}

/// One bone gizmo line in world space, from a Bone node to a child Bone.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct BoneSegment {
    pub start: [f64; 3],
    pub end: [f64; 3],
}

/// Pose + projection output for one frame, bound to a base + appearance
/// generation + request. Absolute matrices; never previous-frame output.
#[derive(Clone, Debug)]
pub struct PreviewFrame {
    pub base: BaseId,
    pub appearance_gen: AppearanceGen,
    pub request_id: RequestId,
    /// Per-draw absolute world-from-object at `time_index`.
    pub draws: Vec<DrawRecord>,
    /// Per-light current placement.
    pub lights: Vec<LightRecord>,
    pub camera: Option<CameraRecord>,
    pub bounds: Option<Bounds>,
    pub supported_times: Vec<f64>,
    pub time_index: usize,
    /// Which draws changed since the previously applied frame (empty = none).
    pub changed_draws: Vec<u32>,
    /// Which lights changed since the previously applied frame.
    pub changed_lights: Vec<u32>,
    /// Deformed vertex data keyed by `mesh_id`. Empty for static meshes and
    /// for frames whose skinned meshes have not changed.
    pub deformed_meshes: BTreeMap<u64, DeformedMesh>,
    /// Bone gizmo lines for the current pose (scene Bone nodes only).
    pub bone_segments: Vec<BoneSegment>,
    /// Animation time of this frame (MToon UV animation).
    pub animation_seconds: f64,
}

impl PreviewFrame {
    /// Build the manifest view for this frame from the accepted resources.
    pub fn apply_to(&self, manifest: &mut GeometryManifest) {
        manifest.draws.clone_from(&self.draws);
        manifest.lights.clone_from(&self.lights);
        manifest.camera.clone_from(&self.camera);
        manifest.bounds.clone_from(&self.bounds);
        manifest.supported_times.clone_from(&self.supported_times);
        manifest.animation_seconds = self.animation_seconds;
    }
}

/// `(base, appearance_gen)` the GPU currently has confirmed applied.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct AppliedIds {
    pub base: BaseId,
    pub appearance_gen: AppearanceGen,
    pub request_id: RequestId,
}

/// The single update contract.
#[derive(Clone, Debug)]
pub enum PreviewUpdate {
    /// Nothing changed for this request; already applied.
    UpToDate { ids: AppliedIds },
    /// Awaiting base/appearance preparation; not yet applicable.
    Waiting {
        request_id: RequestId,
        base: Option<BaseId>,
    },
    /// Full base install + first frame together: resources + references +
    /// pose confirmed once. `expected` is what GPU should currently have.
    InstallBase {
        ids: AppliedIds,
        base_ids: AppliedIds,
        resources: Arc<PreviewResources>,
        frame: PreviewFrame,
    },
    /// Appearance-only change on an already-installed base + frame.
    /// Meshes, GPU buffers and pick ids retained; only changed
    /// appearance + draw/light references + new blob lease.
    UpdateAppearance {
        ids: AppliedIds,
        base_ids: AppliedIds,
        resources: Arc<PreviewResources>,
        frame: PreviewFrame,
    },
    /// Pose/projection-only frame on confirmed `(base, appearance_gen)`.
    ApplyFrame {
        ids: AppliedIds,
        frame: PreviewFrame,
    },
}

impl PreviewUpdate {
    pub fn request_id(&self) -> RequestId {
        match self {
            PreviewUpdate::UpToDate { ids }
            | PreviewUpdate::InstallBase { ids, .. }
            | PreviewUpdate::UpdateAppearance { ids, .. }
            | PreviewUpdate::ApplyFrame { ids, .. } => ids.request_id,
            PreviewUpdate::Waiting { request_id, .. } => *request_id,
        }
    }
}
