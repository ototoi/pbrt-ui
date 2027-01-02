use crate::*;
use sha2::Digest;
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
};

/// of the transform parent: a run still carrying a re-parenting
/// reset (`Identity`, `Transform`, `CoordSysTransform`) — or a camera
/// without a pose — comes from an older import; its local transform is
/// refused until the scene is re-imported under the new rules.
pub(crate) const OLDER_IMPORT_RESET: &str =
    "the transform has a re-parenting reset (an older import)";

/// Immutable, Send snapshot used by saves and future render/import workers.
#[derive(Clone, Debug)]
pub struct ProjectSnapshot {
    pub(crate) document: Arc<ProjectDocument>,
    pub(crate) revision: Revision,
    /// Scene this snapshot renders/exports. Defaults to the session's active
    /// scene; `with_scene` pins another one explicitly.
    pub(crate) scene: Option<SceneId>,
    /// staged bytes this snapshot references —
    /// assets whose records an undo brought back while their file left
    /// the disk with a save. The store re-materializes them on the next
    /// save; render/export workers keep the leases alive by holding the
    /// snapshot.
    pub(crate) payloads: Vec<Arc<PayloadLease>>,
    /// The document's reference index, built on first use and shared by
    /// clones: a snapshot never changes.
    pub(crate) references: Arc<std::sync::OnceLock<Arc<ReferenceIndex>>>,
    /// The scene's evaluation, shared in the same way.
    pub(crate) evaluated: Arc<std::sync::OnceLock<Arc<EvaluatedScene>>>,
}
impl ProjectSnapshot {
    /// The document's reference index, built once per snapshot.
    pub fn reference_index(&self) -> Arc<ReferenceIndex> {
        self.references
            .get_or_init(|| Arc::new(self.document.reference_index()))
            .clone()
    }
    /// The scene's evaluation, built once per snapshot.
    pub fn evaluated(&self) -> Result<Arc<EvaluatedScene>> {
        if let Some(evaluated) = self.evaluated.get() {
            return Ok(evaluated.clone());
        }
        let evaluated = Arc::new(crate::evaluate(&self.scene_view()?)?);
        Ok(self.evaluated.get_or_init(|| evaluated).clone())
    }
    pub fn document(&self) -> &ProjectDocument {
        &self.document
    }
    pub fn revision(&self) -> &Revision {
        &self.revision
    }
    pub fn scene(&self) -> Option<SceneId> {
        self.scene
    }
    pub fn scene_view(&self) -> Result<SceneView<'_>> {
        self.document.scene_view(self.scene)
    }
    /// Same document and revision, evaluating another scene.
    pub fn with_scene(&self, scene: SceneId) -> Result<ProjectSnapshot> {
        self.document.scene_view(scene)?;
        Ok(ProjectSnapshot {
            document: self.document.clone(),
            revision: self.revision.clone(),
            scene: Some(scene),
            payloads: self.payloads.clone(),
            references: self.references.clone(),
            evaluated: if self.scene == Some(scene) {
                self.evaluated.clone()
            } else {
                Default::default()
            },
        })
    }

    /// Same revision and scene with only the resources that scene reaches: a
    /// render must not stop at a material or texture nothing uses. Not for
    /// saving, nor for an export that should carry the whole project.
    pub fn with_used_resources(&self) -> Result<ProjectSnapshot> {
        let index = self.reference_index();
        let used = index.used_resources(self.scene_view()?.scene.id);
        let document = &self.document;
        Ok(ProjectSnapshot {
            document: Arc::new(ProjectDocument {
                id: document.id,
                title: document.title.clone(),
                default_scene: document.default_scene,
                scenes: document.scenes.clone(),
                resources: document
                    .resources
                    .iter()
                    .filter(|(id, _)| used.contains(id))
                    .map(|(id, resource)| (*id, resource.clone()))
                    .collect(),
                definition_nodes: document
                    .definition_nodes
                    .iter()
                    .filter(|(id, _)| {
                        index
                            .definition_owner(**id)
                            .is_some_and(|owner| used.contains(&owner))
                    })
                    .map(|(id, node)| (*id, node.clone()))
                    .collect(),
                assets: document.assets.clone(),
                folders: document.folders.clone(),
                imports: document.imports.clone(),
            }),
            revision: self.revision.clone(),
            scene: self.scene,
            payloads: self.payloads.clone(),
            references: Default::default(),
            evaluated: Default::default(),
        })
    }

    /// Same revision, scene and retained bytes with another document: what an
    /// export leaves out. Not for saving.
    pub fn with_document(&self, document: ProjectDocument) -> ProjectSnapshot {
        ProjectSnapshot {
            document: Arc::new(document),
            revision: self.revision.clone(),
            scene: self.scene,
            payloads: self.payloads.clone(),
            references: Default::default(),
            evaluated: Default::default(),
        }
    }

    /// Resolve by identity, preferring the bytes retained by this snapshot.
    pub fn asset_path(&self, store: &ProjectStore, asset: AssetId) -> Result<std::path::PathBuf> {
        if !self.document.assets.contains_key(&asset) {
            return Err(invalid("asset is absent from snapshot"));
        }
        if let Some(lease) = self.payload_by(asset) {
            return Ok(lease.path().to_path_buf());
        }
        if let Some(builtin) = crate::builtin_assets::builtin_asset(asset) {
            return builtin.materialize();
        }
        store.asset_path(asset)
    }

    /// Folder counterpart used by queries that have a root but do not own
    /// the I/O worker's store handle. Model placement may be unsaved.
    pub fn folder_asset_path(
        &self,
        assets_root: &std::path::Path,
        asset: AssetId,
    ) -> Result<std::path::PathBuf> {
        if !self.document.assets.contains_key(&asset) {
            return Err(invalid("asset is absent from snapshot"));
        }
        if let Some(lease) = self.payload_by(asset) {
            return Ok(lease.path().to_path_buf());
        }
        if let Some(builtin) = crate::builtin_assets::builtin_asset(asset) {
            return builtin.materialize();
        }
        crate::store::asset_file_by_id(assets_root, asset)?
            .map(|(path, _)| path)
            .ok_or_else(|| invalid("asset bytes are missing"))
    }

    /// `folder_asset_path` for many assets with one scan of the folder. An
    /// asset without bytes is left out.
    pub fn folder_asset_paths(
        &self,
        assets_root: &std::path::Path,
        assets: impl IntoIterator<Item = AssetId>,
    ) -> Result<BTreeMap<AssetId, std::path::PathBuf>> {
        let mut files = crate::store::asset_files_by_id(assets_root)?;
        Ok(assets
            .into_iter()
            .filter(|asset| self.document.assets.contains_key(asset))
            .filter_map(|asset| {
                let path = if let Some(lease) = self.payload_by(asset) {
                    lease.path().to_path_buf()
                } else if let Some(builtin) = crate::builtin_assets::builtin_asset(asset) {
                    builtin.materialize().ok()?
                } else {
                    files.remove(&asset)?.0
                };
                Some((asset, path))
            })
            .collect())
    }

    /// The staged bytes for one asset, if this snapshot
    /// carries them — the store's save asks when a record's file is gone.
    pub fn payload_by(&self, asset: AssetId) -> Option<&Arc<PayloadLease>> {
        self.payloads
            .iter()
            .rev()
            .find(|lease| lease.asset() == asset)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ParameterTarget {
    Node(NodeId),
    Resource(ResourceId),
}

/// The content of an added area light component contains the
/// implementation plus the declared parameters. An empty implementation is
/// the explicit "no area light" that cancels a light shared from an outer
/// scope.
#[derive(Clone, Debug, PartialEq)]
pub struct AreaLightContent {
    pub implementation: String,
    pub parameters: Vec<Parameter>,
}

/// A node's new local transform (`set_local_matrix` / `set_local_trs`).
#[derive(Clone, Debug)]
pub enum LocalTransform {
    /// Row-major.
    Matrix([f64; 16]),
    Trs(crate::transform_trs::Trs),
}

#[derive(Clone, Debug)]
pub enum Edit {
    CreateCamera {
        scene: SceneId,
    },
    /// add one render configuration entity to the Scene's Options,
    /// in PBRT file order. `implementation` defaults per kind (rgb film,
    /// zsobol sampler, volpath integrator, gaussian filter, bvh
    /// accelerator); `parameters` declares what the creator chose — the
    /// rest follows r4's own defaults.
    CreateConfiguration {
        scene: SceneId,
        configuration: ConfigurationKind,
        implementation: Option<String>,
        parameters: Vec<Parameter>,
    },
    SetRenderCamera {
        scene: SceneId,
        camera: Option<NodeId>,
    },
    /// set a scene's up axis and handedness. Metadata only — node
    /// matrices never move, and exports write nothing.
    RenameScene {
        scene: SceneId,
        label: String,
    },
    SetSceneCoordinateSystem {
        scene: SceneId,
        up: Axis,
        handedness: Handedness,
    },
    ImportBatch {
        batch: PreparedImport,
    },
    CreateScene {
        location: String,
    },
    DuplicateScene {
        scene: SceneId,
        location: String,
    },
    DeleteScene {
        scene: SceneId,
    },
    MoveItem {
        item: ItemId,
        location: String,
    },
    CreateFolder {
        path: String,
    },
    MoveFolder {
        from: String,
        to: String,
    },
    DeleteFolder {
        path: String,
    },
    DeleteItem {
        item: ItemId,
    },
    CopyBuiltinAsset {
        asset: AssetId,
    },
    SetAssetReference {
        target: ParameterTarget,
        parameter: String,
        asset: AssetId,
    },
    /// Replace a timeline's immutable payload and referenced clips as one
    /// undoable revision. The replacement bytes are pinned by the history.
    SetAnimationTimeline {
        asset: AssetId,
        timeline: AnimationTimeline,
    },
    /// Apply one validated operation to a timeline payload (track, placement
    /// or timing edit). The old and new bytes are both pinned by history.
    EditAnimationTimeline {
        timeline: AssetId,
        operation: AnimationTimelineOperation,
    },
    /// Record, delete or move a node's keys in one clip, creating the clip
    /// and its placement on the first record. Cameras also key fov.
    EditCameraKeys {
        timeline: AssetId,
        binding: String,
        operation: CameraKeyOperation,
    },
    /// Solve the VRM group's node constraints and simulate its spring bones
    /// over the timeline, and put the result on its own track,
    /// `<group binding>.secondary`, bound to an Animator added on the
    /// armature root. Baking again replaces the clip.
    BakeSecondaryMotion {
        timeline: AssetId,
        group: NodeId,
    },
    SetAnimator {
        node: NodeId,
        animator: Option<Animator>,
        /// `None` leaves the override alone; `Some(None)` clears it.
        binding_override: Option<Option<String>>,
    },
    /// Create an empty, editable format-1 timeline asset at an explicit
    /// project-relative location (normally the user-selected Animations folder).
    CreateAnimationTimeline {
        /// The new timeline's id; None picks a fresh one. Callers that also
        /// edit the timeline in the same transaction pass one.
        id: Option<AssetId>,
        location: String,
    },
    CreatePreset {
        preset: ResourceId,
        parent: NodeId,
        after: Option<NodeId>,
        definition: Option<ResourceId>,
        node_id: Option<NodeId>,
        /// the viewport view the new object takes:
        /// `camera.perspective` poses with it, and a shape, light or area
        /// preset is placed at its look-at point (a shape also sized to a
        /// tenth of the eye's distance). The group and instance presets
        /// take no view.
        view: Option<crate::presets::PresetView>,
    },
    /// create one resource. The location comes
    /// from the shared rules; object definitions come with an empty
    /// ObjectDefinition scope in `definition_nodes`, everything else needs
    /// an implementation (textures additionally a value type).
    CreateResource {
        /// The new resource's id; None picks a fresh one. Core passes one
        /// when a later edit of the same transaction refers to it ('s
        /// create-and-connect), so validating and applying agree.
        id: Option<ResourceId>,
        resource_kind: ResourceKind,
        implementation: String,
        label: String,
        /// None lands in the kind's default folder when the document has it,
        /// otherwise the Assets root.
        folder: Option<String>,
        texture_value_type: Option<TextureValueType>,
        parameters: Vec<Parameter>,
    },
    /// Turn a scene Attribute/Transform group into an ObjectDefinition and
    /// leave an instance in its place, as one undoable edit.
    MakeObjectDefinition {
        node: NodeId,
        label: Option<String>,
    },
    CopyObjectDefinition {
        node: NodeId,
        folder: String,
        label: Option<String>,
    },
    UnpackObjectInstance {
        node: NodeId,
    },
    /// the area light component of one object — an entity at the head of
    /// the binding run in the object's dedicated group. `None` removes it;
    /// a light shared from an outer scope is cancelled with an explicit
    /// empty-implementation entity so siblings keep theirs.
    SetAreaLight {
        node: NodeId,
        light: Option<AreaLightContent>,
    },
    /// remove the object's local material and/or medium binding states
    ///; `set_local_binding`'s clearing values
    /// go through the same removal.
    ClearLocalBinding {
        node: NodeId,
        material: bool,
        medium: bool,
    },
    /// make reverse orientation take `enabled` effect for the object.
    /// The states toggle, so the dedicated group holds a cancelling toggle
    /// when the outer scope's parity asks for one.
    SetReverseOrientation {
        node: NodeId,
        enabled: bool,
    },
    /// Replace the transform states of a group's leading run or
    /// an object's dedicated group run (created on demand) with ones that
    /// make `value` the node's local transform. A run holding PBRT `Identity`
    /// or `Transform` has the root as its transform parent and keeps it.
    SetLocalTransform {
        node: NodeId,
        value: LocalTransform,
    },
    /// Object-local bindings. `None` leaves that
    /// binding unchanged; `MaterialBinding::Default` and an empty
    /// `MediumInterface` clear an existing local binding without adding one.
    SetLocalBinding {
        node: NodeId,
        material: Option<MaterialBinding>,
        medium: Option<MediumInterface>,
    },
    RenameNode {
        node: NodeId,
        label: String,
    },
    SetNodeActive {
        node: NodeId,
        active: bool,
    },
    SetVrmExpressionWeight {
        node: NodeId,
        expression: String,
        weight: f32,
    },
    SetMorphWeight {
        node: NodeId,
        index: usize,
        weight: f32,
    },
    RenameResource {
        resource: ResourceId,
        label: String,
    },
    SetTextureValueType {
        resource: ResourceId,
        value: TextureValueType,
    },
    SetTransform {
        node: NodeId,
        value: TransformOperation,
    },
    SetMaterialBinding {
        node: NodeId,
        value: MaterialBinding,
    },
    SetInstanceDefinition {
        node: NodeId,
        definition: ResourceId,
    },
    /// Remove an object (with its dedicated group, if it has one).
    DeleteNode {
        node: NodeId,
    },
    /// Copy an object (with its dedicated group) right after itself.
    DuplicateNode {
        node: NodeId,
    },
    /// Put an object (with its dedicated group) into another group, after
    /// `after` or at the end. It takes the new place's state.
    MoveNode {
        node: NodeId,
        parent: NodeId,
        after: Option<NodeId>,
    },
    /// None restores an omitted declaration, rather than a renderer default.
    SetParameter {
        target: ParameterTarget,
        name: String,
        value_type: String,
        value: Option<Parameter>,
    },
    SetParameterValues {
        target: ParameterTarget,
        name: String,
        offset: usize,
        values: ParameterValues,
    },
    /// rename an entity's, configuration's or
    /// resource's implementation, keeping every parameter. Core resolves
    /// the name through the parameter table and refuses what the new
    /// implementation could not export; the session refuses only the
    /// targets without a changeable implementation ('s cancelling area
    /// light, object definitions, other node kinds) and an empty name.
    SetImplementation {
        target: ParameterTarget,
        implementation: String,
    },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ChangeSet {
    pub revision: Revision,
    pub nodes: Vec<NodeId>,
    pub resources: Vec<ResourceId>,
    pub created: Vec<NodeId>,
    pub created_items: Vec<ItemId>,
    /// What an applied edit could not do in full (e.g. nodes a bake left out).
    pub warnings: Vec<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct MediumInterface {
    pub inside: Option<ResourceId>,
    pub outside: Option<ResourceId>,
}

/// Which node table owns an edited node. Crate-visible for the
/// import-time `from` fold, which shares the session's
/// dedicated-group machinery).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum NodeLocation {
    Scene(SceneId),
    Definition,
}
impl From<SceneId> for NodeLocation {
    fn from(scene: SceneId) -> Self {
        Self::Scene(scene)
    }
}
impl NodeLocation {
    /// The scene for `node_mut`; `None` looks in the definition nodes.
    fn scene(self) -> Option<SceneId> {
        match self {
            Self::Scene(scene) => Some(scene),
            Self::Definition => None,
        }
    }
}

type SharedScene = Arc<SceneDocument>;

#[derive(Clone, Debug, Default)]
pub(crate) struct Delta {
    nodes: Vec<(NodeLocation, NodeId, Node, Node)>,
    resources: Vec<(ResourceId, Option<Resource>, Option<Resource>)>,
    scenes: Vec<(SceneId, Option<SharedScene>, Option<SharedScene>)>,
    assets: Vec<(AssetId, Option<Asset>, Option<Asset>)>,
    folders: Option<(BTreeSet<String>, BTreeSet<String>)>,
    created_nodes: Vec<(NodeLocation, Node)>,
    deleted_nodes: Vec<(NodeLocation, Node)>,
    /// Import records: no edit moves them yet; future import
    /// transactions will — but restore already carries them so the
    /// history's entry type does not change shape again.
    imports: Vec<(ImportId, Option<ImportRecord>, Option<ImportRecord>)>,
}

/// Single editing owner. History stores only the touched records, not one
/// full scene per edit. Render/save snapshots remain immutable during edits.
pub struct ProjectSession {
    document: Arc<ProjectDocument>,
    /// Hashed at the first dirty check after the document changes, because it
    /// reads the whole project; then kept, so an idle dirty check stays O(1).
    current_content: std::cell::OnceCell<ContentId>,
    active_scene: Option<SceneId>,
    revision: u64,
    saved_revision: Option<u64>,
    /// the content the last accepted save
    /// published. Dirty compares content; `saved_revision` stays as the
    /// receipt-order guard and the wire-visible view of the same baseline.
    saved_content: Option<ContentId>,
    /// Where deleted assets stage their bytes. `None` until the
    /// store owner installs the grounds; deletions then simply pin nothing.
    payloads: Option<PayloadStaging>,
    /// Leases needed by assets currently in the document, independent of
    /// redo entries that may be discarded by a later edit.
    live_payloads: BTreeMap<AssetId, Arc<PayloadLease>>,
    /// Staged copies `snapshot_for_io` made of persisted assets. A copy never
    /// changes, so it is reused while its asset's hash and size still match.
    io_leases: std::cell::RefCell<BTreeMap<AssetId, StagedAsset>>,
    history: History,
    /// one reference index per revision, shared
    /// by the read-side queries (Contents counts, list_references). Edits
    /// check the working document through `ReferenceIndex::build` directly
    /// and never read this.
    reference_cache: std::cell::RefCell<Option<(u64, Arc<crate::ReferenceIndex>)>>,
    evaluated: std::cell::RefCell<EvaluatedCache>,
    parents: std::cell::RefCell<ParentCache>,
}

/// The last evaluated scene. The document is held weakly, so an edit frees
/// the old one and a reused address cannot match.
type EvaluatedCache = Option<(
    std::sync::Weak<ProjectDocument>,
    SceneId,
    Arc<EvaluatedScene>,
)>;

/// Parent links of one document, held like `EvaluatedCache`.
type ParentCache = Option<(
    std::sync::Weak<ProjectDocument>,
    SceneId,
    Arc<BTreeMap<NodeId, NodeId>>,
)>;

type StagedAsset = (Arc<PayloadLease>, Option<SourceStamp>);

/// The source file a staged copy came from, as last seen.
struct SourceStamp {
    path: std::path::PathBuf,
    len: u64,
    modified: Option<std::time::SystemTime>,
}
impl SourceStamp {
    fn of(path: &std::path::Path) -> Option<Self> {
        let metadata = std::fs::metadata(path).ok()?;
        Some(Self {
            path: path.to_owned(),
            len: metadata.len(),
            modified: metadata.modified().ok(),
        })
    }
    fn unchanged(&self) -> bool {
        Self::of(&self.path).is_some_and(|now| now.len == self.len && now.modified == self.modified)
    }
}

/// A payload stage in `<project>/Library/Staging`, beside the project's `Assets/`.
fn project_payload_stage(assets_root: &std::path::Path) -> std::io::Result<crate::Stage> {
    let project_root = assets_root.parent().ok_or_else(|| {
        std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "project Assets directory must have a project folder parent",
        )
    })?;
    crate::temp_stage::tempdir_in(
        &project_root.join("Library").join("Staging"),
        "pbrt-ui-payloads-",
    )
}

/// Retained payloads linked (or copied) into a new project's stage, made
/// on the Save As worker so the copy never blocks the session's thread.
pub struct RelocatedPayloads {
    owner: Arc<crate::Stage>,
    assets_root: std::path::PathBuf,
    /// Old staged file → its lease in the new stage.
    moved: BTreeMap<std::path::PathBuf, Arc<PayloadLease>>,
}
impl RelocatedPayloads {
    pub fn prepare(leases: &[Arc<PayloadLease>], assets_root: &std::path::Path) -> Result<Self> {
        let mut relocated = Self {
            owner: Arc::new(project_payload_stage(assets_root)?),
            assets_root: assets_root.to_path_buf(),
            moved: BTreeMap::new(),
        };
        for lease in leases {
            relocated.include(lease)?;
        }
        Ok(relocated)
    }

    fn include(&mut self, lease: &PayloadLease) -> Result<()> {
        if !self.moved.contains_key(lease.path()) {
            let new = lease.relink(self.owner.path(), Some(self.owner.clone()))?;
            self.moved.insert(lease.path().to_path_buf(), new);
        }
        Ok(())
    }
}

/// The grounds payload leases stage from: a session-private
/// staging area and the store's `Assets/` root on disk.
struct PayloadStaging {
    staging: std::path::PathBuf,
    assets_root: std::path::PathBuf,
    owner: Option<Arc<crate::Stage>>,
}
impl ProjectSession {
    pub fn new(document: ProjectDocument) -> Result<Self> {
        Self::from_document(document, 0, None)
    }
    /// Resume a snapshot verified by a project store; edit history starts empty.
    /// A copy without history to try edits on. The document is already valid
    /// and the copy is never saved, so neither is checked again.
    pub fn trial_copy(&self) -> Self {
        let snapshot = self.snapshot();
        Self {
            active_scene: snapshot.scene,
            document: snapshot.document,
            current_content: Default::default(),
            revision: self.revision,
            saved_revision: None,
            saved_content: None,
            payloads: None,
            live_payloads: snapshot
                .payloads
                .into_iter()
                .map(|lease| (lease.asset(), lease))
                .collect(),
            io_leases: Default::default(),
            history: History::default(),
            reference_cache: Default::default(),
            evaluated: self.evaluated.clone(),
            parents: Default::default(),
        }
    }
    pub fn from_saved_snapshot(snapshot: ProjectSnapshot) -> Result<Self> {
        let revision = crate::validation::revision(&snapshot.revision)?;
        snapshot.document.validate()?;
        if let Some(scene) = snapshot.scene {
            snapshot.document.scene_view(scene)?;
        }
        // a resumed snapshot is clean at exactly its read-back content.
        let current_content = ContentId::of(&snapshot.document);
        let saved_content = current_content.clone();
        Ok(Self {
            active_scene: snapshot.scene,
            document: snapshot.document,
            current_content: current_content.into(),
            revision,
            saved_revision: Some(revision),
            saved_content: Some(saved_content),
            payloads: None,
            live_payloads: snapshot
                .payloads
                .into_iter()
                .map(|lease| (lease.asset(), lease))
                .collect(),
            io_leases: Default::default(),
            history: History::default(),
            reference_cache: Default::default(),
            evaluated: Default::default(),
            parents: Default::default(),
        })
    }
    pub(crate) fn loaded(document: ProjectDocument, revision: u64) -> Result<Self> {
        Self::from_document(document, revision, Some(revision))
    }
    fn from_document(
        document: ProjectDocument,
        revision: u64,
        saved_revision: Option<u64>,
    ) -> Result<Self> {
        document.validate()?;
        // clean exactly where a baseline was anchored — a loaded store
        // is clean at its read-back content; a brand-new session is dirty
        // until its first save.
        let current_content = ContentId::of(&document);
        let saved_content = saved_revision.is_some().then(|| current_content.clone());
        Ok(Self {
            active_scene: document.default_scene,
            document: Arc::new(document),
            current_content: current_content.into(),
            revision,
            saved_revision,
            saved_content,
            payloads: None,
            live_payloads: BTreeMap::new(),
            io_leases: Default::default(),
            history: History::default(),
            reference_cache: Default::default(),
            evaluated: Default::default(),
            parents: Default::default(),
        })
    }
    /// install the grounds deleted assets stage
    /// their bytes from — a session-private staging area (its owner, who
    /// knows the store, provides it) and the store's `Assets/` root. Until
    /// installed, deletions pin nothing and keep today's behavior.
    pub fn enable_payload_staging(
        &mut self,
        staging: impl Into<std::path::PathBuf>,
        assets_root: impl Into<std::path::PathBuf>,
    ) {
        self.io_leases.get_mut().clear();
        self.payloads = Some(PayloadStaging {
            staging: staging.into(),
            assets_root: assets_root.into(),
            owner: None,
        });
    }

    /// Install a temporary, session-private payload stage for a live folder
    /// project. Leases retain the TempDir owner so snapshots remain readable
    /// after this session is closed.
    pub fn enable_temporary_payload_staging(
        &mut self,
        assets_root: &std::path::Path,
    ) -> Result<()> {
        let owner = Arc::new(project_payload_stage(assets_root)?);
        self.io_leases.get_mut().clear();
        self.payloads = Some(PayloadStaging {
            staging: owner.path().to_path_buf(),
            assets_root: assets_root.to_path_buf(),
            owner: Some(owner),
        });
        Ok(())
    }

    /// Allocate staging before accepting relocation; existing leases and
    /// their old root stay intact until the relocation is accepted.
    pub fn ensure_temporary_payload_staging(
        &mut self,
        assets_root: &std::path::Path,
    ) -> Result<()> {
        if self.payloads.is_none() {
            self.enable_temporary_payload_staging(assets_root)?;
        }
        Ok(())
    }

    /// Every payload the session keeps alive: live ones and the history's.
    /// Save As hands them to its worker (`RelocatedPayloads::prepare`).
    pub fn retained_payloads(&self) -> Vec<Arc<PayloadLease>> {
        self.live_payloads
            .values()
            .chain(self.history.entries().flat_map(|entry| &entry.payloads))
            .cloned()
            .collect()
    }

    /// Save As in one step: `RelocatedPayloads::prepare` then
    /// `adopt_relocated_payloads`, both on this thread.
    pub fn relocate_payload_staging(&mut self, assets_root: &std::path::Path) -> Result<()> {
        let relocated = RelocatedPayloads::prepare(&self.retained_payloads(), assets_root)?;
        self.adopt_relocated_payloads(relocated)
    }

    /// Save As: swap the retained payloads for their copies in the new
    /// project's stage, so deleting the old folder cannot take bytes an Undo
    /// still needs. A payload retained after `prepare` is relinked here. The
    /// asset root follows on acceptance (`set_payload_assets_root`). Nothing
    /// changes when a payload fails.
    pub fn adopt_relocated_payloads(&mut self, mut relocated: RelocatedPayloads) -> Result<()> {
        for lease in self.retained_payloads() {
            relocated.include(&lease)?;
        }
        let moved = &relocated.moved;
        let swap = |lease: &mut Arc<PayloadLease>| {
            if let Some(new) = moved.get(lease.path()) {
                *lease = new.clone();
            }
        };
        self.live_payloads.values_mut().for_each(swap);
        self.history
            .entries_mut()
            .flat_map(|entry| &mut entry.payloads)
            .for_each(swap);
        self.io_leases.get_mut().clear();
        let assets_root = match self.payloads.take() {
            Some(old) => old.assets_root,
            None => relocated.assets_root,
        };
        self.payloads = Some(PayloadStaging {
            staging: relocated.owner.path().to_path_buf(),
            assets_root,
            owner: Some(relocated.owner),
        });
        Ok(())
    }

    /// Update the disk root after Save As relocates the project.
    pub fn set_payload_assets_root(&mut self, assets_root: impl Into<std::path::PathBuf>) {
        // Copies staged from the old root must not stand in for the new one.
        self.io_leases.get_mut().clear();
        if let Some(payloads) = &mut self.payloads {
            payloads.assets_root = assets_root.into();
        }
    }

    /// Stage a deleted asset's bytes in history. Deletion pins the bytes
    /// when possible, but a later save cannot restore bytes that were not kept.
    /// `Ok(None)` when there is nothing to pin: no grounds installed, or
    /// the bytes already gone. A copy that exists but fails to stage is
    /// an error the edit refuses.
    fn stage_deleted_asset(&self, asset: &Asset) -> Result<Option<Arc<PayloadLease>>> {
        if let Some(lease) = self.live_payloads.get(&asset.id) {
            return Ok(Some(lease.clone()));
        }
        let Some(grounds) = &self.payloads else {
            return Ok(None);
        };
        let persisted = crate::store::asset_file_by_id(&grounds.assets_root, asset.id)?;
        // A copy: Undo must not see later in-place edits of the user's file.
        Ok(self
            .stage_asset_at(asset, persisted, false)?
            .map(|(lease, _)| lease))
    }

    fn stage_asset_at(
        &self,
        asset: &Asset,
        persisted: Option<(std::path::PathBuf, Option<crate::store::AssetMetaOrigin>)>,
        link: bool,
    ) -> Result<Option<StagedAsset>> {
        let Some(grounds) = &self.payloads else {
            return Ok(None);
        };
        let (source, origin) = if let Some((path, origin)) = persisted {
            (path, origin)
        } else {
            let candidate = grounds.assets_root.join(&asset.location);
            let mut sidecar = candidate.as_os_str().to_owned();
            sidecar.push(".meta");
            // Do not treat a different item's sidecar at the current location
            // as this asset's persisted bytes.
            if !candidate.is_file() || std::path::Path::new(&sidecar).exists() {
                return Ok(None);
            }
            (candidate, None)
        };
        if !source.is_file() {
            return Ok(None);
        }
        let stamp = SourceStamp::of(&source);
        let lease = PayloadLease::stage_cancellable(
            &grounds.staging,
            asset.id,
            &asset.sha256,
            asset.size,
            &source,
            origin,
            grounds.owner.clone(),
            link,
            || false,
        )
        // Bytes unlike the record changed outside the application.
        .map_err(|error| match error {
            ProjectError::Io(error) if error.kind() == std::io::ErrorKind::InvalidData => {
                ProjectError::SourceChanged(format!("Assets/{}", asset.location))
            }
            error => error,
        })?;
        Ok(Some((lease, stamp)))
    }

    fn reconcile_live_payloads(&mut self, leases: &[Arc<PayloadLease>]) {
        let assets = &self.document.assets;
        self.live_payloads.retain(|id, lease| {
            assets
                .get(id)
                .is_some_and(|asset| asset.sha256 == lease.sha256() && asset.size == lease.size())
        });
        for lease in leases {
            if assets
                .get(&lease.asset())
                .is_some_and(|asset| asset.sha256 == lease.sha256() && asset.size == lease.size())
            {
                self.live_payloads.insert(lease.asset(), lease.clone());
            }
        }
    }

    /// Pin existing folder bytes before handing a snapshot to an I/O job.
    /// This can fail, unlike the cheap model snapshot used by read queries.
    /// An asset file rewritten outside the application is adopted first: its
    /// record takes the bytes on disk (project folder §5), without an Undo
    /// step and without changing whether the session is dirty.
    pub fn snapshot_for_io(&mut self) -> Result<ProjectSnapshot> {
        // History bytes stand in only while they still match the record; an
        // adopted edit leaves the history's copy stale.
        let mut held = self
            .snapshot()
            .payloads
            .iter()
            .filter(|lease| {
                self.document
                    .assets
                    .get(&lease.asset())
                    .is_some_and(|asset| {
                        asset.sha256 == lease.sha256() && asset.size == lease.size()
                    })
            })
            .map(|lease| lease.asset())
            .collect::<BTreeSet<_>>();
        let edited_payloads = self
            .live_payloads
            .iter()
            .filter_map(|(id, lease)| {
                self.document
                    .assets
                    .get(id)
                    .is_some_and(|asset| {
                        session_edited(asset)
                            && asset.sha256 == lease.sha256()
                            && asset.size == lease.size()
                    })
                    .then_some(*id)
            })
            .collect::<BTreeSet<_>>();
        let mut adopted = Vec::new();
        {
            // Borrowed in place: an early error must keep the pins, which may hold
            // the only bytes of a file deleted outside.
            let mut cache = self.io_leases.borrow_mut();
            // A file rewritten outside is staged again, which reports the change.
            cache.retain(|id, (lease, stamp)| {
                self.document
                .assets
                .get(id)
                .is_some_and(|asset| asset.sha256 == lease.sha256() && asset.size == lease.size())
                // A pin outlives its file deleted outside: the save restores it.
                && stamp
                    .as_ref()
                    .is_none_or(|stamp| stamp.unchanged() || !stamp.path.exists())
            });
            let unpinned = self.document.assets.keys().any(|id| {
                crate::builtin_assets::builtin_asset(*id).is_none()
                    && !held.contains(id)
                    && !cache.contains_key(id)
            });
            // Scanning `Assets/` costs as much as the copies; skip it when warm.
            let mut files = match &self.payloads {
                Some(grounds) if unpinned || !held.is_empty() => {
                    crate::store::asset_files_by_id(&grounds.assets_root)?
                }
                _ => BTreeMap::new(),
            };
            // Unsaved timeline and clip edits are the current record even while
            // the old persisted body remains on disk. Other history leases stand in
            // only when their file is gone.
            held.retain(|id| edited_payloads.contains(id) || !files.contains_key(id));
            let missing = self
                .document
                .assets
                .keys()
                .filter(|id| {
                    crate::builtin_assets::builtin_asset(**id).is_none()
                        && !held.contains(id)
                        && !cache.contains_key(id)
                })
                .copied()
                .collect::<Vec<_>>();
            for id in missing {
                let mut asset = self.document.assets[&id].clone();
                let persisted = files.remove(&id);
                let staged = match self.stage_asset_at(&asset, persisted.clone(), true) {
                    Err(error @ ProjectError::SourceChanged(_))
                        if persisted.is_some() && session_edited(&asset) =>
                    {
                        return Err(error);
                    }
                    Err(ProjectError::SourceChanged(_)) if persisted.is_some() => {
                        let (path, _) = persisted.as_ref().unwrap();
                        (asset.sha256, asset.size) = crate::store::hash_file(path)?;
                        let staged = self.stage_asset_at(&asset, persisted, true)?;
                        adopted.push(asset);
                        staged
                    }
                    staged => staged?,
                };
                if let Some(staged) = staged {
                    cache.insert(id, staged);
                }
            }
        }
        if !adopted.is_empty() {
            let clean = self.saved_content.as_ref() == Some(self.current_content());
            let mut document = (*self.document).clone();
            for asset in adopted {
                self.live_payloads.remove(&asset.id);
                document.assets.insert(asset.id, asset);
            }
            self.document = Arc::new(document);
            self.current_content = Default::default();
            if clean {
                self.saved_content = Some(self.current_content().clone());
            }
        }
        let mut snapshot = self.snapshot();
        snapshot
            .payloads
            .retain(|lease| held.contains(&lease.asset()));
        let cache = self.io_leases.get_mut();
        for id in self.document.assets.keys() {
            if !held.contains(id)
                && let Some((lease, _)) = cache.get(id)
            {
                snapshot.payloads.push(lease.clone());
            }
        }
        Ok(snapshot)
    }

    pub fn snapshot(&self) -> ProjectSnapshot {
        // carry the history's staged bytes for assets the document
        // holds — a restored-by-undo record whose file a save removed.
        let mut payloads = self
            .live_payloads
            .iter()
            .filter(|(id, lease)| {
                self.document.assets.get(id).is_some_and(|asset| {
                    asset.sha256 == lease.sha256() && asset.size == lease.size()
                })
            })
            .map(|(id, lease)| (*id, lease.clone()))
            .collect::<BTreeMap<_, _>>();
        for entry in self.history.entries() {
            for lease in &entry.payloads {
                if self
                    .document
                    .assets
                    .get(&lease.asset())
                    .is_some_and(|asset| {
                        asset.sha256 == lease.sha256() && asset.size == lease.size()
                    })
                {
                    payloads
                        .entry(lease.asset())
                        .or_insert_with(|| lease.clone());
                }
            }
        }
        // Seed the snapshot with this revision's index when one is built.
        let references = self
            .reference_cache
            .try_borrow()
            .ok()
            .and_then(|cache| {
                cache
                    .as_ref()
                    .filter(|(revision, _)| *revision == self.revision)
                    .map(|(_, index)| std::sync::OnceLock::from(index.clone()))
            })
            .unwrap_or_default();
        ProjectSnapshot {
            document: self.document.clone(),
            revision: Revision::from_u64(self.revision),
            scene: self.active_scene,
            payloads: payloads.into_values().collect(),
            references: Arc::new(references),
            evaluated: Arc::new(
                self.cached_evaluation()
                    .map(std::sync::OnceLock::from)
                    .unwrap_or_default(),
            ),
        }
    }
    pub fn document(&self) -> &ProjectDocument {
        &self.document
    }
    /// The active scene's evaluation, kept until the document or the active
    /// scene changes. An edit leaves the one it was checked with.
    pub fn evaluated(&self) -> Result<Arc<EvaluatedScene>> {
        if let Some(evaluated) = self.cached_evaluation() {
            return Ok(evaluated);
        }
        let view = self.document.scene_view(self.active_scene)?;
        let evaluated = Arc::new(crate::evaluate(&view)?);
        *self.evaluated.borrow_mut() = Some((
            Arc::downgrade(&self.document),
            view.scene.id,
            evaluated.clone(),
        ));
        Ok(evaluated)
    }
    /// The scope holding each node of the active scene and of the definitions,
    /// built once per document.
    pub fn parents(&self) -> Arc<BTreeMap<NodeId, NodeId>> {
        let Some(active) = self.active_scene else {
            return Default::default();
        };
        let mut cache = self.parents.borrow_mut();
        if let Some((document, scene, parents)) = cache.as_ref()
            && std::ptr::eq(document.as_ptr(), Arc::as_ptr(&self.document))
            && *scene == active
        {
            return parents.clone();
        }
        let mut parents = BTreeMap::new();
        let nodes = self.document.scenes[&active].nodes.values();
        for node in nodes.chain(self.document.definition_nodes.values()) {
            if let NodeKind::Scope { children, .. } = &node.data {
                parents.extend(children.iter().map(|child| (*child, node.id)));
            }
        }
        let parents = Arc::new(parents);
        *cache = Some((Arc::downgrade(&self.document), active, parents.clone()));
        parents
    }
    fn cached_evaluation(&self) -> Option<Arc<EvaluatedScene>> {
        let cache = self.evaluated.borrow();
        let (document, scene, evaluated) = cache.as_ref()?;
        (std::ptr::eq(document.as_ptr(), Arc::as_ptr(&self.document))
            && Some(*scene) == self.active_scene)
            .then(|| evaluated.clone())
    }
    /// Validate a changed document and every scene's evaluation; answers the
    /// active scene's.
    fn check_document(&self, document: &ProjectDocument) -> Result<Option<EvaluatedScene>> {
        document.validate()?;
        let mut active = None;
        for scene in document.scenes.values() {
            let view = document.scene_view(scene.id)?;
            let evaluated = crate::evaluator::evaluate_validated(&view)?;
            if self.active_scene == Some(scene.id) {
                active = Some(evaluated);
            }
        }
        Ok(active)
    }
    /// Install a changed document that `check_document` accepted.
    fn install(&mut self, document: ProjectDocument, next: u64, active: Option<EvaluatedScene>) {
        self.document = Arc::new(document);
        self.repair_active_scene();
        self.revision = next;
        self.current_content = Default::default();
        *self.evaluated.get_mut() = self
            .active_scene
            .zip(active)
            .map(|(scene, active)| (Arc::downgrade(&self.document), scene, Arc::new(active)));
    }
    /// Commit the one edit transaction that `trial`, a `trial_copy` of this
    /// session, has applied, instead of applying it a second time. Answers
    /// false and changes nothing when it has to be applied here: it touched
    /// assets, whose bytes this session stages, or is not a single one.
    pub fn adopt_trial(&mut self, trial: &mut Self) -> bool {
        if Arc::ptr_eq(&self.document, &trial.document) {
            return true;
        }
        if Some(trial.revision) != self.revision.checked_add(1)
            || trial.document.id != self.document.id
            || !trial
                .history
                .undo_peek()
                .is_some_and(|entry| entry.payloads.is_empty() && entry.delta.assets.is_empty())
        {
            return false;
        }
        self.document = trial.document.clone();
        self.active_scene = trial.active_scene;
        self.revision = trial.revision;
        self.current_content = Default::default();
        *self.evaluated.get_mut() = trial.evaluated.take();
        self.reconcile_live_payloads(&[]);
        self.history.record(trial.history.shift_to_redo());
        true
    }
    /// The document's reference index, built once per revision. The
    /// cache keys on the revision counter: reference-relevant fields only
    /// change through applies, which all bump it.
    pub fn reference_index(&self) -> Arc<crate::ReferenceIndex> {
        let mut cache = match self.reference_cache.try_borrow_mut() {
            Ok(cache) => cache,
            // The index build reads the document only; a re-entrant call
            // can only come from within this very function's build, which
            // cannot happen.
            Err(_) => return Arc::new(self.document.reference_index()),
        };
        if let Some((at, index)) = &*cache
            && *at == self.revision
        {
            return index.clone();
        }
        let index = Arc::new(self.document.reference_index());
        *cache = Some((self.revision, index.clone()));
        index
    }
    pub fn active_scene(&self) -> Option<SceneId> {
        self.active_scene
    }
    /// Switch the display target without changing project edit history.
    pub fn open_scene(&mut self, scene: SceneId) -> Result<()> {
        self.document.scene_view(scene)?;
        if self.active_scene != Some(scene) {
            self.active_scene = Some(scene);
            Arc::make_mut(&mut self.document).default_scene = Some(scene);
        }
        Ok(())
    }
    pub fn close_scene(&mut self) {
        self.active_scene = None;
        Arc::make_mut(&mut self.document).default_scene = None;
    }
    fn repair_active_scene(&mut self) {
        self.active_scene = self
            .active_scene
            .filter(|id| self.document.scenes.contains_key(id));
    }
    pub fn revision(&self) -> Revision {
        Revision::from_u64(self.revision)
    }
    pub fn saved_revision(&self) -> Option<Revision> {
        self.saved_revision.map(Revision::from_u64)
    }
    fn current_content(&self) -> &ContentId {
        self.current_content
            .get_or_init(|| ContentId::of(&self.document))
    }
    pub fn is_dirty(&self) -> bool {
        // dirty compares the current content with
        // the content the last accepted save published — not the revision,
        // which moves on undo/redo too. Unsavable sessions (no receipt yet)
        // are dirty.
        match &self.saved_content {
            None => true,
            Some(saved) => self.current_content() != saved,
        }
    }
    pub fn can_undo(&self) -> bool {
        self.history.undo_peek().is_some()
    }
    pub fn can_redo(&self) -> bool {
        self.history.redo_peek().is_some()
    }

    /// Replace a read-only compatibility document after explicit migration.
    /// Editable sessions must use ordinary Save As so their history survives.
    pub fn accept_saved_migration(
        &mut self,
        document: ProjectDocument,
        receipt: &SaveReceipt,
    ) -> Result<()> {
        if self.can_undo()
            || self.can_redo()
            || receipt.revision() != &self.revision()
            || document.id != self.document.id
            || receipt.project_id() != document.id
        {
            return Err(invalid(
                "migration cannot replace an edited or unrelated session",
            ));
        }
        document.validate()?;
        if ContentId::of(&document) != *receipt.content_id() {
            return Err(invalid("migration content does not match save receipt"));
        }
        let active = self
            .active_scene
            .filter(|id| document.scenes.contains_key(id));
        self.document = Arc::new(document);
        self.active_scene = active;
        self.current_content = receipt.content_id().clone().into();
        self.reference_cache = Default::default();
        self.mark_saved(receipt)
    }

    pub fn mark_saved(&mut self, receipt: &SaveReceipt) -> Result<()> {
        if receipt.project_id() != self.document.id {
            return Err(invalid("save receipt belongs to a different project"));
        }
        let revision = crate::validation::revision(receipt.revision())?;
        if revision > self.revision {
            return Err(invalid("save receipt is newer than the session"));
        }
        // Accept receipts in save order only. An older in-flight
        // save finishing after a newer one must not re-anchor the baseline to
        // content the newer save already superseded.
        let accept = self.saved_revision.is_none_or(|saved| revision >= saved);
        self.saved_revision = Some(
            self.saved_revision
                .map_or(revision, |old| old.max(revision)),
        );
        if accept {
            self.saved_content = Some(receipt.content_id().clone());
            if self.current_content() == receipt.content_id() {
                self.live_payloads.clear();
            }
        }
        Ok(())
    }

    /// Merge store-registered items created while saving unregistered files.
    /// These records belong to the saved snapshot and do not advance its edit
    /// revision; edits made while the save was in flight remain in place.
    /// Returns whether anything was merged: nothing is without `unregistered`.
    pub fn merge_registered_items(
        &mut self,
        registered: &ProjectDocument,
        unregistered: &[String],
    ) -> bool {
        if unregistered.is_empty() || registered.id != self.document.id {
            return false;
        }
        let mut document = (*self.document).clone();
        for (id, scene) in &registered.scenes {
            if unregistered.contains(&scene.location) {
                document.scenes.entry(*id).or_insert_with(|| scene.clone());
            }
        }
        for (id, resource) in &registered.resources {
            if unregistered.contains(&resource.location) {
                document
                    .resources
                    .entry(*id)
                    .or_insert_with(|| resource.clone());
            }
        }
        let mut definitions = registered
            .resources
            .values()
            .filter(|resource| unregistered.contains(&resource.location))
            .filter_map(|resource| resource.definition_scope)
            .collect::<Vec<_>>();
        while let Some(id) = definitions.pop() {
            let Some(node) = registered.definition_nodes.get(&id) else {
                continue;
            };
            if let NodeKind::Scope { children, .. } = &node.data {
                definitions.extend(children.iter().copied());
            }
            document
                .definition_nodes
                .entry(id)
                .or_insert_with(|| node.clone());
        }
        for (id, asset) in &registered.assets {
            if unregistered.contains(&asset.location) {
                document.assets.entry(*id).or_insert_with(|| asset.clone());
            }
        }
        document.folders.extend(
            registered
                .folders
                .iter()
                .filter(|folder| {
                    unregistered
                        .iter()
                        .any(|path| path.starts_with(&format!("{folder}/")))
                })
                .cloned(),
        );
        if document.validate().is_err() {
            return false;
        }
        self.document = Arc::new(document);
        self.repair_active_scene();
        self.current_content = Default::default();
        self.reconcile_live_payloads(&[]);
        if self.saved_content.as_ref() == Some(self.current_content()) {
            self.live_payloads.clear();
        }
        true
    }

    fn check(&self, expected: &Revision) -> Result<()> {
        if expected.to_u64() != Some(self.revision) {
            return Err(ProjectError::RevisionConflict {
                expected: expected.as_str().into(),
                current: self.revision.to_string(),
            });
        }
        Ok(())
    }

    /// Read the current timeline bytes for an edit and pin them for history.
    /// An unsupported payload version is refused, like the old direct
    /// replacement path.
    fn timeline_for_edit(
        &self,
        current: &Asset,
        staged_payloads: &mut Vec<Arc<PayloadLease>>,
    ) -> Result<AnimationTimeline> {
        let staged_old = staged_payloads
            .iter()
            .rev()
            .find(|lease| {
                lease.asset() == current.id
                    && lease.sha256() == current.sha256
                    && lease.size() == current.size
            })
            .cloned();
        let live_old = self
            .live_payloads
            .get(&current.id)
            .filter(|lease| lease.sha256() == current.sha256 && lease.size() == current.size)
            .cloned();
        let old_path = staged_old
            .as_ref()
            .or(live_old.as_ref())
            .map(|lease| lease.path().to_path_buf())
            .or_else(|| {
                self.payloads.as_ref().and_then(|grounds| {
                    crate::store::asset_file_by_id(&grounds.assets_root, current.id)
                        .ok()
                        .flatten()
                        .map(|(path, _)| path)
                })
            })
            .ok_or_else(|| invalid("existing timeline bytes are unavailable"))?;
        let old_bytes = read_animation_payload(&old_path)?;
        if !payload_matches(current, &old_bytes) {
            return Err(ProjectError::SourceChanged(format!(
                "Assets/{}",
                current.location
            )));
        }
        let old_value: AnimationTimeline = serde_json::from_slice(&old_bytes)?;
        if old_value.format != 1 {
            return Err(invalid("cannot replace an unsupported timeline payload"));
        }
        let old_lease = match staged_old.or(live_old) {
            Some(lease) => lease,
            None => {
                let grounds = self
                    .payloads
                    .as_ref()
                    .ok_or_else(|| invalid("editing a timeline needs a project folder"))?;
                PayloadLease::stage_cancellable(
                    &grounds.staging,
                    current.id,
                    &current.sha256,
                    current.size,
                    &old_path,
                    None,
                    grounds.owner.clone(),
                    false,
                    || false,
                )?
            }
        };
        staged_payloads.push(old_lease);
        Ok(old_value)
    }

    fn animation_clips_for_edit(
        &self,
        document: &ProjectDocument,
        ids: BTreeSet<AssetId>,
        staged_payloads: &[Arc<PayloadLease>],
    ) -> Result<BTreeMap<AssetId, AnimationClip>> {
        let mut clips = BTreeMap::new();
        for id in ids {
            let clip_asset = document
                .assets
                .get(&id)
                .ok_or_else(|| invalid("timeline references a missing clip"))?;
            if clip_asset.media_type != CLIP_MEDIA_TYPE {
                return Err(invalid("timeline reference is not an animation clip"));
            }
            let path = staged_payloads
                .iter()
                .rev()
                .find(|lease| {
                    lease.asset() == id
                        && lease.sha256() == clip_asset.sha256
                        && lease.size() == clip_asset.size
                })
                .or_else(|| {
                    self.live_payloads.get(&id).filter(|lease| {
                        lease.sha256() == clip_asset.sha256 && lease.size() == clip_asset.size
                    })
                })
                .map(|lease| lease.path().to_path_buf())
                .or_else(|| {
                    self.payloads.as_ref().and_then(|grounds| {
                        crate::store::asset_file_by_id(&grounds.assets_root, id)
                            .ok()
                            .flatten()
                            .map(|(path, _)| path)
                    })
                })
                .ok_or_else(|| invalid("animation clip bytes are unavailable"))?;
            let bytes = read_animation_payload(&path)?;
            if !payload_matches(clip_asset, &bytes) {
                return Err(ProjectError::SourceChanged(format!(
                    "Assets/{}",
                    clip_asset.location
                )));
            }
            let clip: AnimationClip = serde_json::from_slice(&bytes)?;
            clip.validate()?;
            clips.insert(id, clip);
        }
        Ok(clips)
    }

    /// Validate and stage the replacement timeline bytes, returning the
    /// updated asset record. The caller inserts it into the transaction's
    /// document and records the asset as changed.
    fn stage_timeline_payload(
        &self,
        document: &ProjectDocument,
        current: &Asset,
        timeline: &AnimationTimeline,
        staged_payloads: &mut Vec<Arc<PayloadLease>>,
    ) -> Result<Asset> {
        let ids = timeline
            .tracks
            .iter()
            .flat_map(|track| track.placements.iter().map(|placement| placement.clip))
            .collect::<BTreeSet<_>>();
        let clips = self.animation_clips_for_edit(document, ids, staged_payloads)?;
        timeline.validate(&clips)?;
        let grounds = self
            .payloads
            .as_ref()
            .ok_or_else(|| invalid("editing a timeline needs a project folder"))?;
        let bytes = serde_json::to_vec_pretty(timeline)?;
        if bytes.len() as u64 > MAX_ANIMATION_ASSET_BYTES {
            return Err(ProjectError::ResourceLimit(
                "animation payload exceeds 16 MiB".into(),
            ));
        }
        let mut temp = tempfile::NamedTempFile::new_in(&grounds.staging)?;
        std::io::Write::write_all(&mut temp, &bytes)?;
        let sha256 = format!("{:x}", sha2::Sha256::digest(&bytes));
        let mut updated = current.clone();
        updated.sha256 = sha256.clone();
        updated.size = bytes.len() as u64;
        updated.references = clips.keys().copied().collect();
        let lease = PayloadLease::stage_cancellable(
            &grounds.staging,
            current.id,
            &sha256,
            bytes.len() as u64,
            temp.path(),
            None,
            grounds.owner.clone(),
            false,
            || false,
        )?;
        staged_payloads.push(lease);
        Ok(updated)
    }

    fn animation_clip_for_edit(
        &self,
        current: &Asset,
        staged_payloads: &mut Vec<Arc<PayloadLease>>,
    ) -> Result<AnimationClip> {
        let staged_old = staged_payloads
            .iter()
            .rev()
            .find(|lease| {
                lease.asset() == current.id
                    && lease.sha256() == current.sha256
                    && lease.size() == current.size
            })
            .cloned();
        let live_old = self
            .live_payloads
            .get(&current.id)
            .filter(|lease| lease.sha256() == current.sha256 && lease.size() == current.size)
            .cloned();
        let old_path = staged_old
            .as_ref()
            .or(live_old.as_ref())
            .map(|lease| lease.path().to_path_buf())
            .or_else(|| {
                self.payloads.as_ref().and_then(|grounds| {
                    crate::store::asset_file_by_id(&grounds.assets_root, current.id)
                        .ok()
                        .flatten()
                        .map(|(path, _)| path)
                })
            })
            .ok_or_else(|| invalid("existing animation clip bytes are unavailable"))?;
        let old_bytes = read_animation_payload(&old_path)?;
        if !payload_matches(current, &old_bytes) {
            return Err(ProjectError::SourceChanged(format!(
                "Assets/{}",
                current.location
            )));
        }
        let clip: AnimationClip = serde_json::from_slice(&old_bytes)?;
        clip.validate()?;
        let old_lease = match staged_old.or(live_old) {
            Some(lease) => lease,
            None => {
                let grounds = self
                    .payloads
                    .as_ref()
                    .ok_or_else(|| invalid("editing a clip needs a project folder"))?;
                PayloadLease::stage_cancellable(
                    &grounds.staging,
                    current.id,
                    &current.sha256,
                    current.size,
                    &old_path,
                    None,
                    grounds.owner.clone(),
                    false,
                    || false,
                )?
            }
        };
        staged_payloads.push(old_lease);
        Ok(clip)
    }

    fn stage_clip_payload(
        &self,
        current: &Asset,
        clip: &AnimationClip,
        staged_payloads: &mut Vec<Arc<PayloadLease>>,
    ) -> Result<Asset> {
        clip.validate()?;
        let grounds = self
            .payloads
            .as_ref()
            .ok_or_else(|| invalid("editing a clip needs a project folder"))?;
        let bytes = serde_json::to_vec_pretty(clip)?;
        if bytes.len() as u64 > MAX_ANIMATION_ASSET_BYTES {
            return Err(ProjectError::ResourceLimit(
                "animation payload exceeds 16 MiB".into(),
            ));
        }
        let mut temp = tempfile::NamedTempFile::new_in(&grounds.staging)?;
        std::io::Write::write_all(&mut temp, &bytes)?;
        let sha256 = format!("{:x}", sha2::Sha256::digest(&bytes));
        let mut updated = current.clone();
        updated.sha256 = sha256.clone();
        updated.size = bytes.len() as u64;
        let lease = PayloadLease::stage_cancellable(
            &grounds.staging,
            current.id,
            &sha256,
            bytes.len() as u64,
            temp.path(),
            None,
            grounds.owner.clone(),
            false,
            || false,
        )?;
        staged_payloads.push(lease);
        Ok(updated)
    }

    fn stage_new_clip(
        &self,
        location: String,
        clip: &AnimationClip,
        staged_payloads: &mut Vec<Arc<PayloadLease>>,
    ) -> Result<Asset> {
        clip.validate()?;
        let grounds = self
            .payloads
            .as_ref()
            .ok_or_else(|| invalid("creating a clip needs a project folder"))?;
        let bytes = serde_json::to_vec_pretty(clip)?;
        if bytes.len() as u64 > MAX_ANIMATION_ASSET_BYTES {
            return Err(ProjectError::ResourceLimit(
                "animation payload exceeds 16 MiB".into(),
            ));
        }
        let id = AssetId::new();
        let asset = Asset {
            id,
            location,
            media_type: CLIP_MEDIA_TYPE.into(),
            sha256: format!("{:x}", sha2::Sha256::digest(&bytes)),
            size: bytes.len() as u64,
            origin: None,
            references: Vec::new(),
        };
        let mut temp = tempfile::NamedTempFile::new_in(&grounds.staging)?;
        std::io::Write::write_all(&mut temp, &bytes)?;
        let lease = PayloadLease::stage_cancellable(
            &grounds.staging,
            id,
            &asset.sha256,
            asset.size,
            temp.path(),
            None,
            grounds.owner.clone(),
            false,
            || false,
        )?;
        staged_payloads.push(lease);
        Ok(asset)
    }

    fn clip_is_shared(
        document: &ProjectDocument,
        timeline_id: AssetId,
        timeline: &AnimationTimeline,
        clip: AssetId,
    ) -> bool {
        let uses = timeline
            .tracks
            .iter()
            .flat_map(|track| &track.placements)
            .filter(|placement| placement.clip == clip)
            .count();
        if uses > 1 {
            return true;
        }
        document.assets.iter().any(|(id, asset)| {
            *id != timeline_id
                && asset.media_type == TIMELINE_MEDIA_TYPE
                && asset.references.contains(&clip)
        })
    }

    fn duplicate_clip_location(document: &ProjectDocument, clip: AssetId) -> String {
        let location = document
            .assets
            .get(&clip)
            .map(|asset| asset.location.as_str())
            .unwrap_or("Camera.animclip");
        let (folder, file) = location.rsplit_once('/').unwrap_or(("", location));
        let stem = file.strip_suffix(".animclip").unwrap_or(file);
        let mut namer = crate::layout::LocationNamer::new();
        for scene in document.scenes.values() {
            namer.reserve(&scene.location);
        }
        for resource in document.resources.values() {
            namer.reserve(&resource.location);
        }
        for asset in document.assets.values() {
            namer.reserve(&asset.location);
        }
        namer.take(folder, stem, "animclip")
    }

    /// Load the clip a camera edit will change. A clip another placement
    /// uses is copied first, so the edit does not change the other users.
    #[allow(clippy::too_many_arguments)]
    fn clip_for_edit(
        &self,
        document: &mut ProjectDocument,
        timeline_id: AssetId,
        timeline: &mut AnimationTimeline,
        track_index: usize,
        placement_index: usize,
        staged_payloads: &mut Vec<Arc<PayloadLease>>,
        asset_records: &mut BTreeSet<AssetId>,
        created_items: &mut Vec<ItemId>,
    ) -> Result<(AssetId, AnimationClip, bool)> {
        let clip_id = timeline.tracks[track_index].placements[placement_index].clip;
        let asset = document
            .assets
            .get(&clip_id)
            .cloned()
            .ok_or_else(|| invalid("timeline references a missing clip"))?;
        if asset.media_type != CLIP_MEDIA_TYPE {
            return Err(invalid("timeline reference is not an animation clip"));
        }
        if !Self::clip_is_shared(document, timeline_id, timeline, clip_id) {
            let clip = self.animation_clip_for_edit(&asset, staged_payloads)?;
            return Ok((clip_id, clip, false));
        }
        let mut clips =
            self.animation_clips_for_edit(document, BTreeSet::from([clip_id]), staged_payloads)?;
        let clip = clips
            .remove(&clip_id)
            .ok_or_else(|| invalid("animation clip bytes are unavailable"))?;
        let location = Self::duplicate_clip_location(document, clip_id);
        let copy = self.stage_new_clip(location, &clip, staged_payloads)?;
        document.assets.insert(copy.id, copy.clone());
        asset_records.insert(copy.id);
        created_items.push(ItemId::Asset(copy.id));
        timeline.tracks[track_index].placements[placement_index].clip = copy.id;
        Ok((copy.id, clip, true))
    }

    /// [`Edit::BakeSecondaryMotion`]; returns the armature root it bound.
    #[allow(clippy::too_many_arguments)]
    fn apply_secondary_bake(
        &self,
        document: &mut ProjectDocument,
        timeline_id: AssetId,
        group: NodeId,
        scene_id: SceneId,
        staged_payloads: &mut Vec<Arc<PayloadLease>>,
        asset_records: &mut BTreeSet<AssetId>,
        created_items: &mut Vec<ItemId>,
        warnings: &mut Vec<String>,
    ) -> Result<NodeId> {
        let current_timeline = document
            .assets
            .get(&timeline_id)
            .cloned()
            .ok_or_else(|| invalid("missing timeline asset"))?;
        if current_timeline.media_type != TIMELINE_MEDIA_TYPE {
            return Err(invalid("asset is not an animation timeline"));
        }
        let mut timeline = self.timeline_for_edit(&current_timeline, staged_payloads)?;
        let group_binding = node(document, NodeLocation::Scene(scene_id), group)
            .and_then(|node| node.animator.as_ref())
            .map(|animator| animator.binding.clone())
            .ok_or_else(|| invalid("secondary motion needs a VRM group with an Animator"))?;
        let binding = format!("{group_binding}.secondary");
        // Simulate under every other track, so the old swing does not feed back.
        let mut others = timeline.clone();
        others.tracks.retain(|track| track.binding != binding);
        let ids = others
            .tracks
            .iter()
            .flat_map(|track| &track.placements)
            .map(|placement| placement.clip)
            .collect();
        let clips = self.animation_clips_for_edit(document, ids, staged_payloads)?;
        let baked = {
            let view = document.scene_view(Some(scene_id))?;
            crate::secondary_motion::bake(&view, &others, &clips, group, &binding)?
        };
        warnings.extend(
            baked
                .skipped
                .iter()
                .map(|skip| format!("left out of the bake: {skip}")),
        );
        let (root, _) = node_mut(document, Some(scene_id), baked.root)?;
        match &root.animator {
            Some(animator) if animator.binding != binding => {
                return Err(invalid(
                    "the armature root already has another Animator binding",
                ));
            }
            Some(_) => {}
            None => {
                root.animator = Some(Animator {
                    binding: binding.clone(),
                })
            }
        }
        let mut clip = baked.clip;
        clip.default_binding = Some(binding.clone());
        let track_index = match timeline.tracks.iter().position(|t| t.binding == binding) {
            Some(index) => index,
            None => {
                timeline.tracks.push(AnimationTrack {
                    binding: binding.clone(),
                    name: None,
                    placements: Vec::new(),
                });
                timeline.tracks.len() - 1
            }
        };
        // Overwrite the clip of an earlier bake when nothing else uses it.
        let reusable = match timeline.tracks[track_index].placements.as_slice() {
            [placement]
                if !Self::clip_is_shared(document, timeline_id, &timeline, placement.clip) =>
            {
                document
                    .assets
                    .get(&placement.clip)
                    .filter(|asset| asset.media_type == CLIP_MEDIA_TYPE)
                    .cloned()
            }
            _ => None,
        };
        let clip_id = if let Some(asset) = reusable {
            let updated = self.stage_clip_payload(&asset, &clip, staged_payloads)?;
            document.assets.insert(asset.id, updated);
            asset_records.insert(asset.id);
            asset.id
        } else {
            let folder = current_timeline
                .location
                .rsplit_once('/')
                .map(|(folder, _)| folder)
                .unwrap_or("");
            let mut namer = crate::layout::LocationNamer::new();
            for scene in document.scenes.values() {
                namer.reserve(&scene.location);
            }
            for resource in document.resources.values() {
                namer.reserve(&resource.location);
            }
            for asset in document.assets.values() {
                namer.reserve(&asset.location);
            }
            let location = namer.take(folder, &binding, "animclip");
            let asset = self.stage_new_clip(location, &clip, staged_payloads)?;
            document.assets.insert(asset.id, asset.clone());
            asset_records.insert(asset.id);
            created_items.push(ItemId::Asset(asset.id));
            asset.id
        };
        timeline.tracks[track_index].placements = vec![AnimationPlacement {
            id: uuid::Uuid::new_v4(),
            clip: clip_id,
            start_seconds: 0.0,
            source_start_seconds: 0.0,
            duration_seconds: clip.duration_seconds,
            hold: false,
        }];
        timeline.duration_seconds = timeline.duration_seconds.max(clip.duration_seconds);
        let updated =
            self.stage_timeline_payload(document, &current_timeline, &timeline, staged_payloads)?;
        document.assets.insert(timeline_id, updated);
        asset_records.insert(timeline_id);
        Ok(baked.root)
    }

    #[allow(clippy::too_many_arguments)]
    fn apply_key_edit(
        &self,
        document: &mut ProjectDocument,
        timeline_id: AssetId,
        binding: &str,
        operation: &CameraKeyOperation,
        scene_id: SceneId,
        staged_payloads: &mut Vec<Arc<PayloadLease>>,
        asset_records: &mut BTreeSet<AssetId>,
        created_items: &mut Vec<ItemId>,
    ) -> Result<()> {
        let current_timeline = document
            .assets
            .get(&timeline_id)
            .cloned()
            .ok_or_else(|| invalid("missing timeline asset"))?;
        if current_timeline.media_type != TIMELINE_MEDIA_TYPE {
            return Err(invalid("asset is not an animation timeline"));
        }
        let keyed_node = node_key_target(document, scene_id, binding)?;
        let mut timeline = self.timeline_for_edit(&current_timeline, staged_payloads)?;
        // Recording a key for a binding with no track yet adds one, in the
        // same edit; moving or deleting keys still needs the track.
        let track_index = match timeline
            .tracks
            .iter()
            .position(|track| track.binding == binding)
        {
            Some(index) => index,
            None if !matches!(
                operation,
                CameraKeyOperation::Record { .. }
                    | CameraKeyOperation::RecordExpression { .. }
                    | CameraKeyOperation::RecordActive { .. }
            ) =>
            {
                return Err(invalid("timeline track not found"));
            }
            None => {
                timeline.tracks.push(AnimationTrack {
                    binding: binding.to_owned(),
                    name: None,
                    placements: Vec::new(),
                });
                timeline.tracks.len() - 1
            }
        };
        let fps = timeline.fps.max(1);
        match operation {
            CameraKeyOperation::Record { time_seconds }
            | CameraKeyOperation::RecordExpression { time_seconds, .. }
            | CameraKeyOperation::RecordActive { time_seconds } => {
                // The active flag is keyed as is; it needs no TRS, so a
                // node whose transform cannot be decomposed still takes it.
                let active_value = match operation {
                    CameraKeyOperation::RecordActive { .. } => {
                        let keyed = node(document, NodeLocation::Scene(scene_id), keyed_node)
                            .ok_or_else(|| invalid("keyed node is missing"))?;
                        // The render camera is written whatever its flag.
                        if matches!(
                            keyed.data,
                            NodeKind::Entity {
                                entity: EntityKind::Camera,
                                ..
                            }
                        ) {
                            return Err(invalid("a camera cannot take active keys"));
                        }
                        Some(keyed.active)
                    }
                    _ => None,
                };
                let expression = match operation {
                    CameraKeyOperation::RecordExpression { expression, .. } => Some(expression),
                    _ => None,
                };
                let expression_value = if let Some(expression) = expression {
                    let vrm = node(document, NodeLocation::Scene(scene_id), keyed_node)
                        .and_then(|node| node.vrm.as_ref())
                        .ok_or_else(|| invalid("expression keys need a VRM group"))?;
                    if !vrm.expressions.contains_key(expression) {
                        return Err(invalid("unknown VRM expression"));
                    }
                    // An expression never set is at rest.
                    Some(
                        vrm.expression_weights
                            .get(expression)
                            .copied()
                            .unwrap_or(0.0),
                    )
                } else {
                    None
                };
                let time = snap_key_time(*time_seconds, fps)?;
                let placement_index = {
                    let track = &timeline.tracks[track_index];
                    if track.placements.is_empty() {
                        None
                    } else if track.placements.len() == 1 {
                        if time < track.placements[0].start_seconds {
                            return Err(invalid("key time is before the clip"));
                        }
                        Some(0)
                    } else {
                        Some(
                            track
                                .placements
                                .iter()
                                .position(|placement| {
                                    time >= placement.start_seconds
                                        && time
                                            < placement.start_seconds + placement.duration_seconds
                                })
                                // A held placement shows its last value up to the next
                                // placement, so a key there extends it.
                                .or_else(|| held_placement_at(&track.placements, time))
                                .ok_or_else(|| {
                                    invalid("no clip placement contains the key time")
                                })?,
                        )
                    }
                };
                let original_placement = placement_index
                    .map(|index| timeline.tracks[track_index].placements[index].clone());
                let original_duration = timeline.duration_seconds;
                let (clip_time, mut clip, clip_id, is_new, duplicated) = if let Some(index) =
                    placement_index
                {
                    let placement = &timeline.tracks[track_index].placements[index];
                    let clip_time = key_clip_time(placement, time);
                    if clip_time < 0.0 {
                        return Err(invalid("key time is before the clip"));
                    }
                    let (clip_id, mut clip, duplicated) = self.clip_for_edit(
                        document,
                        timeline_id,
                        &mut timeline,
                        track_index,
                        index,
                        staged_payloads,
                        asset_records,
                        created_items,
                    )?;
                    if let Some(active) = active_value {
                        set_active_key(&mut clip, clip_time, active);
                    } else if let (Some(name), Some(value)) = (expression, expression_value) {
                        set_expression_key(&mut clip, name, clip_time, value);
                    } else {
                        let values = node_key_values(document, scene_id, keyed_node, binding)?;
                        if clip.channels.iter().any(|channel| {
                            channel.target_path.is_empty()
                                && values.properties().contains(&channel.property)
                                && channel.interpolation != AnimationInterpolation::Linear
                        }) {
                            return Err(invalid("keys can only be recorded into linear channels"));
                        }
                        set_node_keys(&mut clip, clip_time, values);
                    }
                    (clip_time, clip, Some(clip_id), false, duplicated)
                } else {
                    let clip_time = time;
                    let mut clip = AnimationClip {
                        default_binding: Some(binding.to_owned()),
                        format: 1,
                        duration_seconds: 0.0,
                        channels: Vec::new(),
                    };
                    if let Some(active) = active_value {
                        set_active_key(&mut clip, clip_time, active);
                    } else if let (Some(name), Some(value)) = (expression, expression_value) {
                        set_expression_key(&mut clip, name, clip_time, value);
                    } else {
                        let values = node_key_values(document, scene_id, keyed_node, binding)?;
                        set_node_keys(&mut clip, clip_time, values);
                    }
                    (clip_time, clip, None, true, false)
                };
                let mut placement = match original_placement.clone() {
                    Some(placement) => placement,
                    // A key clip keeps its last key's value to the timeline's end.
                    None => AnimationPlacement {
                        id: uuid::Uuid::new_v4(),
                        clip: AssetId::new(),
                        start_seconds: 0.0,
                        source_start_seconds: 0.0,
                        duration_seconds: 0.0,
                        hold: true,
                    },
                };
                extend_key_clip(
                    &mut clip,
                    &mut placement,
                    &mut timeline.duration_seconds,
                    clip_time,
                    fps,
                );
                let clip_id = if is_new {
                    let folder = current_timeline
                        .location
                        .rsplit_once('/')
                        .map(|(folder, _)| folder)
                        .unwrap_or("");
                    let mut namer = crate::layout::LocationNamer::new();
                    for scene in document.scenes.values() {
                        namer.reserve(&scene.location);
                    }
                    for resource in document.resources.values() {
                        namer.reserve(&resource.location);
                    }
                    for asset in document.assets.values() {
                        namer.reserve(&asset.location);
                    }
                    let location = namer.take(folder, binding, "animclip");
                    let asset = self.stage_new_clip(location, &clip, staged_payloads)?;
                    document.assets.insert(asset.id, asset.clone());
                    asset_records.insert(asset.id);
                    created_items.push(ItemId::Asset(asset.id));
                    asset.id
                } else {
                    let id = clip_id.expect("existing clip id");
                    let asset = document
                        .assets
                        .get(&id)
                        .cloned()
                        .ok_or_else(|| invalid("timeline references a missing clip"))?;
                    let updated = self.stage_clip_payload(&asset, &clip, staged_payloads)?;
                    document.assets.insert(id, updated);
                    asset_records.insert(id);
                    id
                };
                placement.clip = clip_id;
                let timeline_dirty = duplicated
                    || original_placement.as_ref() != Some(&placement)
                    || timeline.duration_seconds != original_duration;
                match placement_index {
                    Some(index) => timeline.tracks[track_index].placements[index] = placement,
                    None => timeline.tracks[track_index].placements.push(placement),
                }
                if timeline_dirty {
                    let updated = self.stage_timeline_payload(
                        document,
                        &current_timeline,
                        &timeline,
                        staged_payloads,
                    )?;
                    document.assets.insert(timeline_id, updated);
                    asset_records.insert(timeline_id);
                }
            }
            CameraKeyOperation::Delete { time_seconds } => {
                let time = checked_key_time(*time_seconds)?;
                let placement_index = timeline.tracks[track_index]
                    .placements
                    .iter()
                    .position(|placement| {
                        time >= placement.start_seconds
                            && time < placement.start_seconds + placement.duration_seconds
                    })
                    .ok_or_else(|| invalid("no clip placement contains the key time"))?;
                let placement = timeline.tracks[track_index].placements[placement_index].clone();
                let clip_time = key_clip_time(&placement, time);
                let asset = document
                    .assets
                    .get(&placement.clip)
                    .cloned()
                    .ok_or_else(|| invalid("timeline references a missing clip"))?;
                if asset.media_type != CLIP_MEDIA_TYPE {
                    return Err(invalid("timeline reference is not an animation clip"));
                }
                let mut clips = self.animation_clips_for_edit(
                    document,
                    BTreeSet::from([placement.clip]),
                    staged_payloads,
                )?;
                let clip = clips
                    .remove(&placement.clip)
                    .ok_or_else(|| invalid("animation clip bytes are unavailable"))?;
                let clip_time = existing_key_time(&clip, clip_time, fps)
                    .ok_or_else(|| invalid("key not found"))?;
                let (clip_id, mut clip, duplicated) = self.clip_for_edit(
                    document,
                    timeline_id,
                    &mut timeline,
                    track_index,
                    placement_index,
                    staged_payloads,
                    asset_records,
                    created_items,
                )?;
                if remove_keys(&mut clip, clip_time) {
                    let asset = document
                        .assets
                        .get(&clip_id)
                        .cloned()
                        .ok_or_else(|| invalid("timeline references a missing clip"))?;
                    let updated = self.stage_clip_payload(&asset, &clip, staged_payloads)?;
                    document.assets.insert(clip_id, updated);
                    asset_records.insert(clip_id);
                }
                if duplicated {
                    let updated = self.stage_timeline_payload(
                        document,
                        &current_timeline,
                        &timeline,
                        staged_payloads,
                    )?;
                    document.assets.insert(timeline_id, updated);
                    asset_records.insert(timeline_id);
                }
            }
            CameraKeyOperation::Move {
                from_seconds,
                to_seconds,
            } => {
                let from = checked_key_time(*from_seconds)?;
                let to = snap_key_time(*to_seconds, fps)?;
                let track = &timeline.tracks[track_index];
                let placement_index = track
                    .placements
                    .iter()
                    .position(|placement| {
                        from >= placement.start_seconds
                            && from < placement.start_seconds + placement.duration_seconds
                    })
                    .ok_or_else(|| invalid("no clip placement contains the key time"))?;
                let placement = track.placements[placement_index].clone();
                if to < placement.start_seconds
                    || (track.placements.len() > 1
                        && to >= placement.start_seconds + placement.duration_seconds)
                {
                    return Err(invalid("destination key time is outside the clip"));
                }
                let to_clip_time = key_clip_time(&placement, to);
                let asset = document
                    .assets
                    .get(&placement.clip)
                    .cloned()
                    .ok_or_else(|| invalid("timeline references a missing clip"))?;
                if asset.media_type != CLIP_MEDIA_TYPE {
                    return Err(invalid("timeline reference is not an animation clip"));
                }
                let mut clips = self.animation_clips_for_edit(
                    document,
                    BTreeSet::from([placement.clip]),
                    staged_payloads,
                )?;
                let clip = clips
                    .remove(&placement.clip)
                    .ok_or_else(|| invalid("animation clip bytes are unavailable"))?;
                // Existing keys may sit off the grid (after an fps change): find
                // them by nearest frame; only the destination snaps.
                let from_clip_time = existing_key_time(&clip, key_clip_time(&placement, from), fps)
                    .ok_or_else(|| invalid("key not found"))?;
                if (from_clip_time - to_clip_time).abs() < 1e-9 {
                    return Ok(());
                }
                if has_key(&clip, to_clip_time) {
                    return Err(invalid("a key already exists at the destination"));
                }
                let (clip_id, mut clip, duplicated) = self.clip_for_edit(
                    document,
                    timeline_id,
                    &mut timeline,
                    track_index,
                    placement_index,
                    staged_payloads,
                    asset_records,
                    created_items,
                )?;
                move_keys(&mut clip, from_clip_time, to_clip_time);
                let mut moved_placement = placement.clone();
                moved_placement.clip = clip_id;
                let original_duration = timeline.duration_seconds;
                extend_key_clip(
                    &mut clip,
                    &mut moved_placement,
                    &mut timeline.duration_seconds,
                    to_clip_time,
                    fps,
                );
                let asset = document
                    .assets
                    .get(&clip_id)
                    .cloned()
                    .ok_or_else(|| invalid("timeline references a missing clip"))?;
                let updated = self.stage_clip_payload(&asset, &clip, staged_payloads)?;
                document.assets.insert(clip_id, updated);
                asset_records.insert(clip_id);
                let timeline_dirty = duplicated
                    || moved_placement != placement
                    || timeline.duration_seconds != original_duration;
                timeline.tracks[track_index].placements[placement_index] = moved_placement;
                if timeline_dirty {
                    let updated = self.stage_timeline_payload(
                        document,
                        &current_timeline,
                        &timeline,
                        staged_payloads,
                    )?;
                    document.assets.insert(timeline_id, updated);
                    asset_records.insert(timeline_id);
                }
            }
        }
        Ok(())
    }

    /// A cube whose vertices carry `size`, staged for the transaction's
    /// history. Returns the asset the new shape's `filename` names.
    fn stage_scaled_cube(
        &self,
        document: &mut ProjectDocument,
        size: f64,
        staged_payloads: &mut Vec<Arc<PayloadLease>>,
        folder_records: &mut bool,
        asset_records: &mut BTreeSet<AssetId>,
    ) -> Result<AssetId> {
        let bytes = crate::presets::scaled_cube_bytes(size);
        let id = AssetId::new();
        let mut namer = crate::layout::LocationNamer::new();
        for location in document
            .scenes
            .values()
            .map(|scene| scene.location.as_str())
            .chain(
                document
                    .resources
                    .values()
                    .map(|resource| resource.location.as_str()),
            )
            .chain(
                document
                    .assets
                    .values()
                    .map(|asset| asset.location.as_str()),
            )
            .chain(document.folders.iter().map(String::as_str))
        {
            namer.reserve(location);
        }
        if document.folders.insert("Meshes".to_owned()) {
            *folder_records = true;
        }
        let location = namer.take("Meshes", "Cube", "mesh");
        let asset = Asset {
            id,
            location,
            media_type: mesh::MEDIA_TYPE.into(),
            sha256: format!("{:x}", sha2::Sha256::digest(&bytes)),
            size: bytes.len() as u64,
            origin: None,
            references: Vec::new(),
        };
        if let Some(grounds) = &self.payloads {
            let mut temp = tempfile::NamedTempFile::new_in(&grounds.staging)?;
            std::io::Write::write_all(&mut temp, &bytes)?;
            let lease = PayloadLease::stage_cancellable(
                &grounds.staging,
                id,
                &asset.sha256,
                asset.size,
                temp.path(),
                None,
                grounds.owner.clone(),
                false,
                || false,
            )?;
            staged_payloads.push(lease);
        }
        document.assets.insert(id, asset);
        asset_records.insert(id);
        Ok(id)
    }

    pub fn apply(&mut self, expected: &Revision, edits: &[Edit]) -> Result<ChangeSet> {
        self.check(expected)?;
        let mut document = (*self.document).clone();
        let mut node_ids = BTreeMap::<NodeId, NodeLocation>::new();
        let mut resource_ids = BTreeSet::new();
        let mut created_nodes = Vec::<(NodeLocation, Node)>::new();
        let mut deleted_nodes = Vec::<(NodeLocation, Node)>::new();
        let mut created_items = Vec::<ItemId>::new();
        let mut warnings = Vec::<String>::new();
        let mut scene_records = BTreeSet::<SceneId>::new();
        let mut asset_records = BTreeSet::<AssetId>::new();
        let mut import_records = BTreeSet::<ImportId>::new();
        // leases the transaction's deletions staged for the history.
        let mut staged_payloads = Vec::<Arc<PayloadLease>>::new();
        let mut folder_records = false;
        let active = self.active_scene;
        for (edit_index, edit) in edits.iter().enumerate() {
            match edit {
                Edit::ImportBatch { batch } => {
                    let source = &batch.document;
                    for (id, scene) in &source.scenes {
                        if document.scenes.contains_key(id) {
                            return Err(invalid("import scene identity already exists"));
                        }
                        document.scenes.insert(*id, scene.clone());
                        scene_records.insert(*id);
                        created_items.push(ItemId::Scene(*id));
                    }
                    for (id, resource) in &source.resources {
                        if document.resources.contains_key(id) {
                            return Err(invalid("import resource identity already exists"));
                        }
                        document.resources.insert(*id, resource.clone());
                        resource_ids.insert(*id);
                        created_items.push(ItemId::Resource(*id));
                    }
                    for (id, asset) in &source.assets {
                        if document.assets.contains_key(id) {
                            return Err(invalid("import asset identity already exists"));
                        }
                        document.assets.insert(*id, asset.clone());
                        asset_records.insert(*id);
                        created_items.push(ItemId::Asset(*id));
                    }
                    for (id, node) in &source.definition_nodes {
                        if document.definition_nodes.contains_key(id) {
                            return Err(invalid("import definition node identity already exists"));
                        }
                        document.definition_nodes.insert(*id, node.clone());
                        created_nodes.push((NodeLocation::Definition, node.clone()));
                    }
                    for (id, record) in &source.imports {
                        if document.imports.contains_key(id) {
                            return Err(invalid("import record identity already exists"));
                        }
                        document.imports.insert(*id, record.clone());
                        import_records.insert(*id);
                    }
                    document.folders.extend(source.folders.iter().cloned());
                    folder_records = true;
                    staged_payloads.extend(batch.payloads.iter().cloned());
                }
                Edit::CreateScene { location } => {
                    validate_scene_location(location)?;
                    let label = scene_label(location)?;
                    let scene = empty_scene(label, location.clone());
                    let id = scene.id;
                    document.scenes.insert(id, Arc::new(scene));
                    scene_records.insert(id);
                    created_items.push(ItemId::Scene(id));
                }
                Edit::SetRenderCamera { scene, camera } => {
                    let current = document
                        .scenes
                        .get(scene)
                        .ok_or_else(|| invalid("missing scene for render camera"))?;
                    if let Some(camera) = camera
                        && (!matches!(
                            current.nodes.get(camera).map(|node| &node.data),
                            Some(NodeKind::Entity {
                                entity: EntityKind::Camera,
                                ..
                            })
                        ) || !current.options.contains(camera))
                    {
                        return Err(invalid("render camera must be a Camera in the same scene"));
                    }
                    if current.render_camera != *camera {
                        let mut updated = current.as_ref().clone();
                        updated.render_camera = *camera;
                        document.scenes.insert(*scene, Arc::new(updated));
                        scene_records.insert(*scene);
                    }
                }
                Edit::RenameScene { scene, label } => {
                    let current = document
                        .scenes
                        .get(scene)
                        .ok_or_else(|| invalid("missing scene to rename"))?;
                    if current.label != *label {
                        let mut updated = current.as_ref().clone();
                        updated.label = label.clone();
                        document.scenes.insert(*scene, Arc::new(updated));
                        scene_records.insert(*scene);
                    }
                }
                Edit::SetSceneCoordinateSystem {
                    scene,
                    up,
                    handedness,
                } => {
                    let current = document
                        .scenes
                        .get(scene)
                        .ok_or_else(|| invalid("missing scene for coordinate system"))?;
                    let requested = CoordinateSystem::new(*up, *handedness);
                    if current.coordinate_system != requested {
                        let mut updated = current.as_ref().clone();
                        updated.coordinate_system = requested;
                        document.scenes.insert(*scene, Arc::new(updated));
                        scene_records.insert(*scene);
                    }
                }
                Edit::CreateCamera { scene } => {
                    let target = document
                        .scenes
                        .get(scene)
                        .ok_or_else(|| invalid("missing scene for Camera creation"))?;
                    let mut updated = target.as_ref().clone();
                    let is_first_camera = !updated.options.iter().any(|id| {
                        matches!(
                            updated.nodes.get(id).map(|node| &node.data),
                            Some(NodeKind::Entity {
                                entity: EntityKind::Camera,
                                ..
                            })
                        )
                    });
                    let camera = Node::new(
                        "Camera",
                        NodeKind::Entity {
                            entity: EntityKind::Camera,
                            implementation: "perspective".into(),
                            parameters: Vec::new(),
                            // a created camera starts at the identity
                            // pose so its transform edits work immediately.
                            pose: Some(CameraPose {
                                start: crate::math::Mat4::identity().0,
                                end: crate::math::Mat4::identity().0,
                            }),
                        },
                    );
                    updated.options.push(camera.id);
                    updated.nodes.insert(camera.id, camera.clone());
                    if is_first_camera && updated.render_camera.is_none() {
                        updated.render_camera = Some(camera.id);
                    }
                    document.scenes.insert(*scene, Arc::new(updated));
                    scene_records.insert(*scene);
                    created_nodes.push((NodeLocation::Scene(*scene), camera));
                }
                Edit::CreateConfiguration {
                    scene,
                    configuration,
                    implementation,
                    parameters,
                } => {
                    let target = document
                        .scenes
                        .get(scene)
                        .ok_or_else(|| invalid("missing scene for render configuration"))?;
                    // One of each per scene, as Add Component offers them.
                    if target.nodes.values().any(|node| {
                        matches!(&node.data, NodeKind::Configuration { configuration: found, .. }
                            if found == configuration)
                    }) {
                        return Err(invalid("the scene already has this render configuration"));
                    }
                    let implementation = implementation.clone().unwrap_or_else(|| {
                        crate::presets::default_implementation(*configuration).to_owned()
                    });
                    if implementation.trim().is_empty() {
                        return Err(invalid("a render configuration needs an implementation"));
                    }
                    // The label matches what PBRT import names these nodes
                    // (the directive), so an added one and an imported one
                    // read the same.
                    let label = match configuration {
                        ConfigurationKind::Film => "Film",
                        ConfigurationKind::Sampler => "Sampler",
                        ConfigurationKind::Integrator => "Integrator",
                        ConfigurationKind::PixelFilter => "PixelFilter",
                        ConfigurationKind::Accelerator => "Accelerator",
                    };
                    let node = Node::new(
                        label,
                        NodeKind::Configuration {
                            configuration: *configuration,
                            implementation,
                            parameters: parameters.clone(),
                        },
                    );
                    let mut updated = target.as_ref().clone();
                    updated.options.push(node.id);
                    updated.nodes.insert(node.id, node.clone());
                    document.scenes.insert(*scene, Arc::new(updated));
                    scene_records.insert(*scene);
                    created_nodes.push((NodeLocation::Scene(*scene), node));
                }
                Edit::DuplicateScene { scene, location } => {
                    validate_scene_location(location)?;
                    let source = document
                        .scenes
                        .get(scene)
                        .ok_or_else(|| invalid("missing scene to duplicate"))?;
                    let mut copy = source.as_ref().clone();
                    let remap = copy
                        .nodes
                        .keys()
                        .map(|id| (*id, NodeId::new()))
                        .collect::<BTreeMap<_, _>>();
                    copy.id = SceneId::new();
                    copy.label = scene_label(location)?;
                    copy.location = location.clone();
                    copy.world = *remap
                        .get(&copy.world)
                        .ok_or_else(|| invalid("scene world node is missing"))?;
                    copy.options = copy
                        .options
                        .iter()
                        .map(|id| {
                            remap
                                .get(id)
                                .copied()
                                .ok_or_else(|| invalid("scene option node is missing"))
                        })
                        .collect::<Result<Vec<_>>>()?;
                    copy.render_camera = copy.render_camera.map(|id| remap[&id]);
                    copy.nodes = copy
                        .nodes
                        .into_values()
                        .map(|mut node| {
                            node.id = remap[&node.id];
                            remap_links(&mut node, &remap);
                            (node.id, node)
                        })
                        .collect();
                    let id = copy.id;
                    document.scenes.insert(id, Arc::new(copy));
                    scene_records.insert(id);
                    created_items.push(ItemId::Scene(id));
                }
                Edit::DeleteScene { scene } => {
                    document
                        .scenes
                        .remove(scene)
                        .ok_or_else(|| invalid("missing scene to delete"))?;
                    scene_records.insert(*scene);
                    if document.default_scene == Some(*scene) {
                        document.default_scene = None;
                    }
                }
                Edit::MoveItem { item, location } => match item {
                    ItemId::Scene(id) => {
                        validate_scene_location(location)?;
                        let current = document
                            .scenes
                            .get(id)
                            .cloned()
                            .ok_or_else(|| invalid("missing scene to move"))?;
                        let mut moved = current.as_ref().clone();
                        moved.location = location.clone();
                        document.scenes.insert(*id, Arc::new(moved));
                        scene_records.insert(*id);
                    }
                    ItemId::Resource(id) => {
                        let resource = document
                            .resources
                            .get_mut(id)
                            .ok_or_else(|| invalid("missing resource to move"))?;
                        resource.location = location.clone();
                        resource_ids.insert(*id);
                    }
                    ItemId::Asset(id) => {
                        if crate::builtin_assets::builtin_asset(*id).is_some() {
                            return Err(invalid("built-in assets are read-only"));
                        }
                        if crate::builtin_assets::is_builtin_location(location) {
                            return Err(invalid("built-in asset locations are reserved"));
                        }
                        let asset = document
                            .assets
                            .get_mut(id)
                            .ok_or_else(|| invalid("missing asset to move"))?;
                        asset.location = location.clone();
                        asset_records.insert(*id);
                    }
                },
                Edit::CreateFolder { path } => {
                    if crate::builtin_assets::is_builtin_location(path) {
                        return Err(invalid("built-in asset locations are reserved"));
                    }
                    if !document.folders.insert(path.clone()) {
                        return Err(invalid("folder already exists"));
                    }
                    folder_records = true;
                }
                Edit::MoveFolder { from, to } => {
                    if crate::builtin_assets::is_builtin_location(from)
                        || crate::builtin_assets::is_builtin_location(to)
                    {
                        return Err(invalid("built-in assets are read-only"));
                    }
                    move_folder(&mut document, from, to)?;
                    folder_records = true;
                    scene_records.extend(document.scenes.keys().copied());
                    asset_records.extend(document.assets.keys().copied());
                    resource_ids.extend(document.resources.keys().copied());
                }
                Edit::DeleteFolder { path } => {
                    delete_folder(&mut document, path)?;
                    folder_records = true;
                }
                Edit::DeleteItem { item } => {
                    if matches!(item, ItemId::Asset(id) if crate::builtin_assets::builtin_asset(*id).is_some())
                    {
                        return Err(invalid("built-in assets are read-only"));
                    }
                    if document.reference_index().count(*item) > 0 {
                        return Err(invalid("cannot delete a referenced project item"));
                    }
                    match item {
                        ItemId::Scene(id) => {
                            document
                                .scenes
                                .remove(id)
                                .ok_or_else(|| invalid("missing scene"))?;
                            scene_records.insert(*id);
                        }
                        ItemId::Resource(id) => {
                            let resource = document
                                .resources
                                .remove(id)
                                .ok_or_else(|| invalid("missing resource"))?;
                            if let Some(root) = resource.definition_scope {
                                record_deleted_subtree(
                                    &self.document,
                                    NodeLocation::Definition,
                                    remove_definition_subtree(&mut document, root),
                                    &mut deleted_nodes,
                                );
                            }
                            resource_ids.insert(*id);
                        }
                        ItemId::Asset(id) => {
                            let asset = document
                                .assets
                                .remove(id)
                                .ok_or_else(|| invalid("missing asset"))?;
                            // The deletion keeps referencing
                            // its bytes from the history, so a save that has
                            // already removed the disk file cannot starve a
                            // later undo of them.
                            if let Some(lease) = self.stage_deleted_asset(&asset)? {
                                staged_payloads.push(lease);
                            }
                            asset_records.insert(*id);
                        }
                    }
                }
                Edit::CopyBuiltinAsset { asset } => {
                    let builtin = crate::builtin_assets::builtin_asset(*asset)
                        .ok_or_else(|| invalid("asset is not built-in"))?;
                    let grounds = self.payloads.as_ref().ok_or_else(|| {
                        invalid("copying a built-in asset needs a project folder")
                    })?;
                    let mut namer = crate::layout::LocationNamer::new();
                    for scene in document.scenes.values() {
                        namer.reserve(&scene.location);
                    }
                    for resource in document.resources.values() {
                        namer.reserve(&resource.location);
                    }
                    for existing in document.assets.values() {
                        namer.reserve(&existing.location);
                    }
                    let location = namer.take("Meshes", builtin.label, "mesh");
                    let copied = Asset {
                        id: AssetId::new(),
                        location,
                        media_type: builtin.media_type.into(),
                        sha256: builtin.sha256.into(),
                        size: builtin.bytes.len() as u64,
                        origin: None,
                        references: Vec::new(),
                    };
                    let source = builtin.materialize()?;
                    let lease = PayloadLease::stage_cancellable(
                        &grounds.staging,
                        copied.id,
                        &copied.sha256,
                        copied.size,
                        &source,
                        None,
                        grounds.owner.clone(),
                        false,
                        || false,
                    )?;
                    // A new folder joins the history delta, so Undo removes it.
                    if document.folders.insert("Meshes".into()) {
                        folder_records = true;
                    }
                    asset_records.insert(copied.id);
                    created_items.push(ItemId::Asset(copied.id));
                    document.assets.insert(copied.id, copied);
                    staged_payloads.push(lease);
                }
                Edit::SetAssetReference {
                    target,
                    parameter,
                    asset,
                } => {
                    if !document.assets.contains_key(asset) {
                        return Err(invalid("missing replacement asset"));
                    }
                    match target {
                        ParameterTarget::Node(id) => {
                            let (node_value, location) = node_mut(&mut document, active, *id)?;
                            let params = node_parameters_mut(node_value)?;
                            set_asset_param(params, parameter, *asset)?;
                            node_ids.insert(*id, location);
                        }
                        ParameterTarget::Resource(id) => {
                            let resource = document
                                .resources
                                .get_mut(id)
                                .ok_or_else(|| invalid("missing parameter resource"))?;
                            set_asset_param(&mut resource.parameters, parameter, *asset)?;
                            resource_ids.insert(*id);
                        }
                    }
                }
                Edit::SetAnimationTimeline { asset, timeline } => {
                    let current = document
                        .assets
                        .get(asset)
                        .cloned()
                        .ok_or_else(|| invalid("missing timeline asset"))?;
                    if current.media_type != TIMELINE_MEDIA_TYPE {
                        return Err(invalid("asset is not an animation timeline"));
                    }
                    self.timeline_for_edit(&current, &mut staged_payloads)?;
                    let updated = self.stage_timeline_payload(
                        &document,
                        &current,
                        timeline,
                        &mut staged_payloads,
                    )?;
                    document.assets.insert(*asset, updated);
                    asset_records.insert(*asset);
                }
                Edit::EditAnimationTimeline {
                    timeline: asset,
                    operation,
                } => {
                    let current = document
                        .assets
                        .get(asset)
                        .cloned()
                        .ok_or_else(|| invalid("missing timeline asset"))?;
                    if current.media_type != TIMELINE_MEDIA_TYPE {
                        return Err(invalid("asset is not an animation timeline"));
                    }
                    let mut edited = self.timeline_for_edit(&current, &mut staged_payloads)?;
                    let mut clip_ids = edited
                        .tracks
                        .iter()
                        .flat_map(|track| track.placements.iter().map(|placement| placement.clip))
                        .collect::<BTreeSet<_>>();
                    if let AnimationTimelineOperation::PlaceClip { clip, .. } = operation {
                        clip_ids.insert(*clip);
                    }
                    let clips =
                        self.animation_clips_for_edit(&document, clip_ids, &staged_payloads)?;
                    match operation {
                        AnimationTimelineOperation::PlaceClip {
                            binding: None,
                            clip,
                            start_seconds,
                        } => {
                            let binding = default_clip_binding(&document, &clips, *clip)?;
                            if !edited.tracks.iter().any(|track| track.binding == binding) {
                                AnimationTimelineOperation::AddTrack {
                                    binding: binding.clone(),
                                    name: None,
                                }
                                .apply_to(&mut edited, &clips)?;
                            }
                            AnimationTimelineOperation::PlaceClip {
                                binding: Some(binding),
                                clip: *clip,
                                start_seconds: *start_seconds,
                            }
                            .apply_to(&mut edited, &clips)?;
                        }
                        _ => operation.apply_to(&mut edited, &clips)?,
                    }
                    let updated = self.stage_timeline_payload(
                        &document,
                        &current,
                        &edited,
                        &mut staged_payloads,
                    )?;
                    document.assets.insert(*asset, updated);
                    asset_records.insert(*asset);
                }
                Edit::EditCameraKeys {
                    timeline,
                    binding,
                    operation,
                } => {
                    let scene = active.ok_or_else(|| invalid("no active scene"))?;
                    self.apply_key_edit(
                        &mut document,
                        *timeline,
                        binding,
                        operation,
                        scene,
                        &mut staged_payloads,
                        &mut asset_records,
                        &mut created_items,
                    )?;
                }
                Edit::BakeSecondaryMotion { timeline, group } => {
                    let scene = active.ok_or_else(|| invalid("no active scene"))?;
                    let root = self.apply_secondary_bake(
                        &mut document,
                        *timeline,
                        *group,
                        scene,
                        &mut staged_payloads,
                        &mut asset_records,
                        &mut created_items,
                        &mut warnings,
                    )?;
                    node_ids.insert(root, NodeLocation::Scene(scene));
                }
                Edit::SetAnimator {
                    node,
                    animator,
                    binding_override,
                } => {
                    let (target, location) = node_mut(&mut document, active, *node)?;
                    target.animator = animator.clone();
                    if let Some(binding_override) = binding_override {
                        target.binding_override = binding_override.clone();
                    }
                    node_ids.insert(*node, location);
                }
                Edit::CreateAnimationTimeline {
                    id: requested_id,
                    location,
                } => {
                    if !location.ends_with(".timeline") {
                        return Err(invalid("animation timeline location must use .timeline"));
                    }
                    let id = (*requested_id).unwrap_or_else(AssetId::new);
                    if document.assets.contains_key(&id) {
                        return Err(invalid("timeline id already exists"));
                    }
                    let timeline = AnimationTimeline {
                        format: 1,
                        fps: 24,
                        duration_seconds: 0.0,
                        tracks: Vec::new(),
                    };
                    timeline.validate(&BTreeMap::new())?;
                    let grounds = self
                        .payloads
                        .as_ref()
                        .ok_or_else(|| invalid("creating a timeline needs a project folder"))?;
                    let bytes = serde_json::to_vec_pretty(&timeline)?;
                    let asset = Asset {
                        id,
                        location: location.clone(),
                        media_type: TIMELINE_MEDIA_TYPE.into(),
                        sha256: format!("{:x}", sha2::Sha256::digest(&bytes)),
                        size: bytes.len() as u64,
                        origin: None,
                        references: Vec::new(),
                    };
                    let mut temp = tempfile::NamedTempFile::new_in(&grounds.staging)?;
                    std::io::Write::write_all(&mut temp, &bytes)?;
                    let lease = PayloadLease::stage_cancellable(
                        &grounds.staging,
                        id,
                        &asset.sha256,
                        asset.size,
                        temp.path(),
                        None,
                        grounds.owner.clone(),
                        false,
                        || false,
                    )?;
                    document.assets.insert(id, asset);
                    asset_records.insert(id);
                    created_items.push(ItemId::Asset(id));
                    staged_payloads.push(lease);
                }
                Edit::CreatePreset {
                    preset,
                    parent,
                    after,
                    definition,
                    node_id,
                    view,
                } => {
                    let active = active.ok_or_else(|| invalid("no active scene"))?;
                    let preset = crate::presets::builtin(*preset)
                        .ok_or_else(|| invalid("unknown built-in preset"))?;
                    if document.definition_nodes.contains_key(parent)
                        && matches!(preset.category, "light" | "area" | "camera" | "instance")
                    {
                        return Err(invalid(
                            "light, camera and instance presets are not allowed in object definitions",
                        ));
                    }
                    // a Camera belongs to the Scene's Options, not to a
                    // group; `parent` and `after` are not its to give.
                    if preset.name == "camera.perspective" {
                        let target = document
                            .scenes
                            .get(&active)
                            .ok_or_else(|| invalid("missing scene for Camera creation"))?;
                        // The same refusal the pose computation gives: a
                        // degenerate view or up cannot place a camera.
                        crate::presets::camera_pose(target.coordinate_system, *view).ok_or_else(
                            || invalid("the requested camera placement is degenerate"),
                        )?;
                        let mut members =
                            crate::presets::make_body(preset, target.coordinate_system, *view);
                        let camera = members.pop().expect("the camera preset builds a camera");
                        let mut updated = target.as_ref().clone();
                        if updated.render_camera.is_none() {
                            updated.render_camera = Some(camera.id);
                        }
                        updated.options.push(camera.id);
                        updated.nodes.insert(camera.id, camera.clone());
                        document.scenes.insert(active, Arc::new(updated));
                        scene_records.insert(active);
                        created_nodes.push((NodeLocation::Scene(active), camera));
                        continue;
                    }
                    // a shape, light or area preset takes the view as a
                    // placement — its body opens with a Translate to the
                    // look-at point (a shape also scales to stay in frame).
                    // The group and instance presets create nothing placeable.
                    let view = match view {
                        None => None,
                        Some(view)
                            if matches!(
                                preset.category,
                                "shape" | "light" | "area" | "instance"
                            ) =>
                        {
                            if !crate::presets::placeable(*view) {
                                return Err(invalid("the requested placement is degenerate"));
                            }
                            Some(*view)
                        }
                        Some(_) => {
                            return Err(invalid(
                                "view is valid only for the camera, shape, light, area and object instance presets",
                            ));
                        }
                    };
                    // In the scene graph the Scene root is the virtual parent
                    // of World content; the PBRT model still inserts into the
                    // real World scope.
                    let parent = if *parent == NodeId(active.0) {
                        document.scene(active).unwrap().world
                    } else {
                        *parent
                    };
                    if preset.name == "instance.object" {
                        let definition = definition.ok_or_else(|| {
                            invalid("object instance preset requires a definition")
                        })?;
                        if document
                            .resources
                            .get(&definition)
                            .is_none_or(|resource| resource.kind != ResourceKind::ObjectDefinition)
                        {
                            return Err(invalid("missing object definition"));
                        }
                    } else if definition.is_some() {
                        return Err(invalid(
                            "definition is valid only for object instance preset",
                        ));
                    }
                    let parent_location = if document
                        .scene(active)
                        .is_some_and(|scene| scene.nodes.contains_key(&parent))
                    {
                        NodeLocation::Scene(active)
                    } else if document.definition_nodes.contains_key(&parent) {
                        NodeLocation::Definition
                    } else {
                        return Err(invalid("missing preset parent"));
                    };
                    let after = after
                        .map(|after| object_unit_at(&document, parent_location, after))
                        .transpose()?;
                    // preset bodies orient with the scene they land in.
                    let scene_coordinate_system = document
                        .scene(active)
                        .map(|scene| scene.coordinate_system)
                        .unwrap_or_default();
                    let label = unique_visible_child_label(
                        &document,
                        parent_location,
                        parent,
                        if preset.name == "instance.object" {
                            &document.resources[&definition.expect("instance definition checked")]
                                .label
                        } else {
                            preset.label
                        },
                    )?;
                    if matches!(
                        node(&document, parent_location, parent).map(|node| &node.data),
                        Some(NodeKind::Scope {
                            owned_object: Some(_),
                            ..
                        })
                    ) {
                        return Err(invalid("preset parent is an internal scope"));
                    }
                    // The view is in world space; the body inherits the CTM at
                    // its insertion point, so place it in that local space.
                    let mut inherited = crate::math::Mat4::identity();
                    let placement_state = |document: &ProjectDocument| {
                        // No edit has changed the document yet.
                        if edit_index == 0 {
                            return self.evaluated();
                        }
                        crate::evaluate(&document.scene_view(active)?).map(Arc::new)
                    };
                    let view = match view {
                        Some(view) if parent_location == NodeLocation::Scene(active) => {
                            let evaluated = placement_state(&document)?;
                            let NodeKind::Scope { children, .. } =
                                &node(&document, parent_location, parent)
                                    .ok_or_else(|| invalid("missing preset parent"))?
                                    .data
                            else {
                                return Err(invalid("preset parent is not a group"));
                            };
                            let at = after.or(children.last().copied()).unwrap_or(parent);
                            let parent_transform = evaluated
                                .nodes
                                .get(&at)
                                .map(|state| state.transform)
                                .ok_or_else(|| invalid("the preset parent cannot be placed in"))?;
                            let inverse = crate::math::inverse(parent_transform)
                                .ok_or_else(|| invalid("the preset parent cannot be placed in"))?;
                            inherited = parent_transform;
                            Some(crate::presets::PresetView {
                                position: inverse.transform_point(view.position),
                                look_at: inverse.transform_point(view.look_at),
                            })
                        }
                        Some(view) if parent_location == NodeLocation::Definition => {
                            let evaluated = placement_state(&document)?;
                            let NodeKind::Scope { children, .. } =
                                &node(&document, parent_location, parent)
                                    .ok_or_else(|| invalid("missing preset parent"))?
                                    .data
                            else {
                                return Err(invalid("preset parent is not a group"));
                            };
                            let at = after.or(children.last().copied()).unwrap_or(parent);
                            let parent_transform = evaluated
                                .nodes
                                .get(&at)
                                .ok_or_else(|| invalid("missing definition parent transform"))?
                                .transform;
                            let definition = document
                                .resources
                                .values()
                                .find(|resource| {
                                    resource.definition_scope.is_some_and(|root| {
                                        definition_root(&document, parent) == root
                                    })
                                })
                                .map(|resource| resource.id)
                                .ok_or_else(|| invalid("missing parent object definition"))?;
                            let instance_transform = document
                                .scene(active)
                                .and_then(|scene| first_instance_of_definition(scene, definition))
                                .and_then(|instance| evaluated.nodes.get(&instance))
                                .map(|state| state.transform)
                                .unwrap_or_else(crate::math::Mat4::identity);
                            let inherited_transform = instance_transform.compose(parent_transform);
                            let inverse =
                                crate::math::inverse(inherited_transform).ok_or_else(|| {
                                    invalid("the definition parent cannot be placed in")
                                })?;
                            inherited = inherited_transform;
                            Some(crate::presets::PresetView {
                                position: inverse.transform_point(view.position),
                                look_at: inverse.transform_point(view.look_at),
                            })
                        }
                        view => view,
                    };
                    let group = Node::new(
                        label.clone(),
                        NodeKind::Scope {
                            scope: ScopeKind::Attribute,
                            children: Vec::new(),
                            owned_object: None,
                            parent_camera: None,
                        },
                    );
                    let group_id = group.id;
                    // A view-sized cube carries its size in its vertices, so
                    // it needs its own mesh asset. Everything else keeps
                    // scale 1 and uses its shape parameters.
                    let cube_mesh = if preset.name == "shape.cube"
                        && let Some(view) = view
                    {
                        let size = crate::presets::view_scale(view);
                        Some(self.stage_scaled_cube(
                            &mut document,
                            size,
                            &mut staged_payloads,
                            &mut folder_records,
                            &mut asset_records,
                        )?)
                    } else {
                        None
                    };
                    // No `Identity`: the preset inherits its parent's transform.
                    let mut members = Vec::new();
                    if preset.name == "instance.object" {
                        members.extend(crate::presets::make_instance(
                            definition.unwrap(),
                            &label,
                            view,
                        ));
                    } else {
                        members.extend(crate::presets::make_body_with_cube_at(
                            preset,
                            scene_coordinate_system,
                            view,
                            cube_mesh,
                            inherited,
                        ));
                    }
                    if let Some(node_id) = node_id {
                        if preset.name != "instance.object" {
                            return Err(invalid(
                                "node_id is valid only for object instance presets",
                            ));
                        }
                        if !matches!(
                            edits.get(edit_index + 1),
                            Some(Edit::UnpackObjectInstance { node }) if node == node_id
                        ) {
                            return Err(invalid(
                                "a temporary instance node id requires an immediately following unpack edit",
                            ));
                        }
                        if document
                            .scenes
                            .values()
                            .any(|scene| scene.nodes.contains_key(node_id))
                            || document.definition_nodes.contains_key(node_id)
                        {
                            return Err(invalid(
                                "requested object instance node id already exists",
                            ));
                        }
                        let instance = members
                            .iter_mut()
                            .find(|node| matches!(node.data, NodeKind::Instance { .. }))
                            .ok_or_else(|| {
                                invalid("object instance preset produced no instance")
                            })?;
                        instance.id = *node_id;
                    }
                    if preset.name == "shape.cube" {
                        document
                            .assets
                            .entry(crate::builtin_assets::CUBE_MESH.id)
                            .or_insert_with(|| crate::builtin_assets::CUBE_MESH.record());
                        asset_records.insert(crate::builtin_assets::CUBE_MESH.id);
                    }
                    let (parent_node, location) = node_mut(&mut document, active, parent)?;
                    let NodeKind::Scope { children, .. } = &mut parent_node.data else {
                        return Err(invalid("preset parent is not a group"));
                    };
                    let insert_at = insertion_index(children, after)?;
                    let member_ids = members.iter().map(|node| node.id).collect::<Vec<_>>();
                    let object_children = members
                        .iter()
                        .filter(|node| is_object_node(node))
                        .map(|node| node.id)
                        .collect::<Vec<_>>();
                    let owned_object = match object_children.as_slice() {
                        [object] => Some(*object),
                        _ => None,
                    };
                    if let Some(owner) = owned_object
                        && let Some(object) = members.iter_mut().find(|node| node.id == owner)
                    {
                        object.label = label.clone();
                    }
                    let mut group = group;
                    if let NodeKind::Scope {
                        children,
                        owned_object: owner,
                        ..
                    } = &mut group.data
                    {
                        *children = member_ids;
                        *owner = owned_object;
                    }
                    children.insert(insert_at, group_id);
                    // The preset lands in the same table as its parent, so a
                    // group inside an object definition stays in that definition.
                    insert_node(&mut document, location, group.clone())?;
                    for member in &members {
                        insert_node(&mut document, location, member.clone())?;
                    }
                    node_ids.insert(parent, location);
                    created_nodes.push((location, group));
                    created_nodes.extend(members.into_iter().map(|node| (location, node)));
                }
                Edit::CreateResource {
                    id: requested_id,
                    resource_kind,
                    implementation,
                    label,
                    folder,
                    texture_value_type,
                    parameters,
                } => {
                    let new_id = requested_id.unwrap_or_else(ResourceId::new);
                    if document.resources.contains_key(&new_id) {
                        return Err(invalid("resource id already exists"));
                    }
                    if label.trim().is_empty() {
                        return Err(invalid("resource label is empty"));
                    }
                    // A value type belongs to textures only, whatever the kind.
                    if (*resource_kind == ResourceKind::Texture) != texture_value_type.is_some() {
                        return Err(invalid("texture value type is required only for textures"));
                    }
                    if *resource_kind == ResourceKind::ObjectDefinition
                        && (!implementation.is_empty() || !parameters.is_empty())
                    {
                        return Err(invalid(
                            "object definitions take no implementation or parameters",
                        ));
                    }
                    let folder = folder.clone().unwrap_or_else(|| {
                        crate::layout::kind_folder_or_root(&document.folders, *resource_kind)
                    });
                    if !folder.is_empty() && !document.folders.contains(&folder) {
                        return Err(invalid("resource folder does not exist"));
                    }
                    // Shared placement numbers around every existing
                    // item location, case-insensitively.
                    let mut namer = crate::layout::LocationNamer::new();
                    for location in document
                        .scenes
                        .values()
                        .map(|scene| scene.location.as_str())
                        .chain(
                            document
                                .resources
                                .values()
                                .map(|resource| resource.location.as_str()),
                        )
                        .chain(
                            document
                                .assets
                                .values()
                                .map(|asset| asset.location.as_str()),
                        )
                        .chain(document.folders.iter().map(String::as_str))
                    {
                        namer.reserve(location);
                    }
                    if *resource_kind == ResourceKind::ObjectDefinition {
                        let scope = Node::new(
                            "ObjectDefinition",
                            NodeKind::Scope {
                                scope: ScopeKind::ObjectDefinition,
                                children: Vec::new(),
                                owned_object: None,
                                parent_camera: None,
                            },
                        );
                        let scope_id = scope.id;
                        document.definition_nodes.insert(scope_id, scope.clone());
                        let resource = Resource {
                            id: new_id,
                            label: label.clone(),
                            location: namer.take(&folder, label, "object"),
                            edition: Revision::initial(),
                            kind: *resource_kind,
                            texture_value_type: None,
                            implementation: String::new(),
                            parameters: Vec::new(),
                            definition_scope: Some(scope_id),
                            declared_in: None,
                            origin: None,
                        };
                        let id = resource.id;
                        document.resources.insert(id, resource);
                        resource_ids.insert(id);
                        created_items.push(ItemId::Resource(id));
                        created_nodes.push((NodeLocation::Definition, scope));
                    } else {
                        if implementation.is_empty() {
                            return Err(invalid("resource implementation is empty"));
                        }
                        let resource = Resource {
                            id: new_id,
                            label: label.clone(),
                            location: namer.take(
                                &folder,
                                label,
                                crate::layout::kind_extension(*resource_kind),
                            ),
                            edition: Revision::initial(),
                            kind: *resource_kind,
                            texture_value_type: *texture_value_type,
                            implementation: implementation.clone(),
                            parameters: parameters.clone(),
                            definition_scope: None,
                            declared_in: None,
                            origin: None,
                        };
                        let id = resource.id;
                        document.resources.insert(id, resource);
                        resource_ids.insert(id);
                        created_items.push(ItemId::Resource(id));
                    }
                }
                Edit::MakeObjectDefinition {
                    node: target,
                    label,
                } => {
                    let active = active.ok_or_else(|| invalid("no active scene"))?;
                    let scene = document.scene(active).unwrap().clone();
                    let group = node_value(&document, active, *target)?.clone();
                    let (scope_kind, children) = match &group.data {
                        NodeKind::Scope {
                            scope: scope_kind @ (ScopeKind::Attribute | ScopeKind::Transform),
                            children,
                            owned_object: None,
                            parent_camera: None,
                        } => (*scope_kind, children.clone()),
                        _ => return Err(invalid("object definition requires an unattached group")),
                    };
                    let mut descendants = Vec::new();
                    let mut stack = children.clone();
                    while let Some(id) = stack.pop() {
                        let child = node_value(&document, active, id)?.clone();
                        match child.data {
                            NodeKind::Entity {
                                entity: EntityKind::Camera | EntityKind::Light,
                                ..
                            }
                            | NodeKind::Instance { .. } => {
                                return Err(invalid(
                                    "object definitions cannot contain lights, cameras, or object instances",
                                ));
                            }
                            NodeKind::Scope { ref children, .. } => {
                                stack.extend(children.iter().copied())
                            }
                            // TransformEnd restores only the CTM, so these
                            // changes reach later siblings; a definition would
                            // isolate them.
                            NodeKind::State {
                                operation:
                                    StateOperation::Material(_)
                                    | StateOperation::Medium { .. }
                                    | StateOperation::ReverseOrientation
                                    | StateOperation::ColorSpace(_)
                                    | StateOperation::DefineCoordinates(_),
                            } if scope_kind == ScopeKind::Transform => {
                                return Err(invalid(
                                    "this Transform group changes state used after it; only Attribute groups can become object definitions",
                                ));
                            }
                            _ => {}
                        }
                        descendants.push(child);
                    }
                    // The body inherits the group's material, medium,
                    // orientation and color space; the instance keeps placement.
                    let entry = crate::evaluate(&document.scene_view(active)?)?
                        .nodes
                        .remove(target)
                        .ok_or_else(|| invalid("missing group state"))?;
                    let declared_in = DeclarationState {
                        transform: None,
                        graphics: Some(CapturedGraphics {
                            material: entry.material,
                            inside_medium: entry.inside_medium,
                            outside_medium: entry.outside_medium,
                            reverse_orientation: entry.reverse_orientation,
                            color_space: entry.color_space,
                        }),
                    };
                    let label = label.as_deref().unwrap_or(&group.label).trim();
                    if label.is_empty() || label.len() > 256 {
                        return Err(invalid("object definition label must be 1 to 256 bytes"));
                    }
                    let mut namer = crate::layout::LocationNamer::new();
                    for location in document
                        .scenes
                        .values()
                        .map(|scene| scene.location.as_str())
                        .chain(
                            document
                                .resources
                                .values()
                                .map(|resource| resource.location.as_str()),
                        )
                        .chain(
                            document
                                .assets
                                .values()
                                .map(|asset| asset.location.as_str()),
                        )
                    {
                        namer.reserve(location);
                    }
                    let definition_id = ResourceId::new();
                    let definition_scope = Node::new(
                        "ObjectDefinition",
                        NodeKind::Scope {
                            scope: ScopeKind::ObjectDefinition,
                            children: Vec::new(),
                            owned_object: None,
                            parent_camera: None,
                        },
                    );
                    let scope_id = definition_scope.id;
                    document
                        .definition_nodes
                        .insert(scope_id, definition_scope.clone());
                    let definition = Resource {
                        id: definition_id,
                        label: label.to_owned(),
                        location: namer.take("Objects", label, "object"),
                        edition: Revision::initial(),
                        kind: ResourceKind::ObjectDefinition,
                        texture_value_type: None,
                        implementation: String::new(),
                        parameters: Vec::new(),
                        definition_scope: Some(scope_id),
                        declared_in: Some(declared_in),
                        origin: None,
                    };
                    document.resources.insert(definition_id, definition);
                    resource_ids.insert(definition_id);
                    created_items.push(ItemId::Resource(definition_id));

                    // Keep the group's leading transform run on the instance.
                    // The remaining scope stream becomes the definition body.
                    let transform_count = children
                        .iter()
                        .take_while(|id| {
                            matches!(
                                node_value(&document, active, **id).map(|n| &n.data),
                                Ok(NodeKind::State {
                                    operation: StateOperation::Transform(_)
                                })
                            )
                        })
                        .count();
                    let (transforms, body) = children.split_at(transform_count);
                    let mut instance = Node::new(
                        group.label.clone(),
                        NodeKind::Instance {
                            definition: definition_id,
                        },
                    );
                    instance.active = group.active;
                    // The instance takes the group's place, so its tracks follow it.
                    instance.animator = group.animator.clone();
                    instance.binding_override = group.binding_override.clone();
                    let wrapper = Node::new(
                        group.label.clone(),
                        NodeKind::Scope {
                            // Owned objects need an Attribute scope; nothing
                            // leaks from the body now, so this is equivalent.
                            scope: ScopeKind::Attribute,
                            children: transforms.iter().copied().chain([instance.id]).collect(),
                            owned_object: Some(instance.id),
                            parent_camera: None,
                        },
                    );
                    // Report the visible instance first (its wrapper is transparent
                    // in the hierarchy) so clients can select it after the edit.
                    created_nodes.push((NodeLocation::Scene(active), instance.clone()));
                    created_nodes.push((NodeLocation::Scene(active), wrapper.clone()));
                    let parent = find_parent(&document, active, *target)?.0;
                    let mut updated_scene = scene.clone();
                    let parent_node = updated_scene
                        .nodes
                        .get_mut(&parent)
                        .ok_or_else(|| invalid("missing group parent"))?;
                    let NodeKind::Scope { children, .. } = &mut parent_node.data else {
                        return Err(invalid("group parent is not a scope"));
                    };
                    let index = children
                        .iter()
                        .position(|id| *id == *target)
                        .ok_or_else(|| invalid("missing group parent slot"))?;
                    children[index] = wrapper.id;
                    updated_scene.nodes.remove(target);
                    updated_scene.nodes.insert(wrapper.id, wrapper.clone());
                    updated_scene.nodes.insert(instance.id, instance.clone());
                    for moved in transforms {
                        node_ids.insert(*moved, NodeLocation::Scene(active));
                    }
                    for moved in &descendants {
                        if transforms.contains(&moved.id) {
                            continue;
                        }
                        updated_scene.nodes.remove(&moved.id);
                        if body.contains(&moved.id) || descendants.iter().any(|ancestor| {
                            matches!(&ancestor.data, NodeKind::Scope { children, .. } if children.contains(&moved.id))
                        }) {
                            let moved = moved.clone();
                            if moved.id == scope_id { continue; }
                            let moved_id = moved.id;
                            document.definition_nodes.insert(moved.id, moved.clone());
                            created_nodes.push((NodeLocation::Definition, moved));
                            deleted_nodes.push((NodeLocation::Scene(active), descendants.iter().find(|old| old.id == moved_id).unwrap().clone()));
                        }
                    }
                    let def_root = document.definition_nodes.get_mut(&scope_id).unwrap();
                    let NodeKind::Scope { children, .. } = &mut def_root.data else {
                        unreachable!()
                    };
                    *children = body.to_vec();
                    document.scenes.insert(active, Arc::new(updated_scene));
                    scene_records.insert(active);
                    deleted_nodes.push((NodeLocation::Scene(active), group));
                    created_nodes.push((NodeLocation::Definition, definition_scope));
                }
                Edit::CopyObjectDefinition {
                    node: target,
                    folder,
                    label,
                } => {
                    let active = active.ok_or_else(|| invalid("no active scene"))?;
                    if !folder.is_empty() && !document.folders.contains(folder) {
                        return Err(invalid("object definition destination folder is missing"));
                    }
                    let visible = node_value(&document, active, *target)?.clone();
                    match visible.data {
                        NodeKind::Entity {
                            entity: EntityKind::Camera,
                            ..
                        } => {
                            return Err(invalid(
                                "cameras cannot be copied into object definitions",
                            ));
                        }
                        NodeKind::Entity {
                            entity: EntityKind::Light,
                            ..
                        }
                        | NodeKind::Instance { .. } => {
                            return Err(invalid(
                                "object definitions cannot contain lights or object instances",
                            ));
                        }
                        _ => {}
                    }
                    let copy_root = object_unit(&document, active, *target)?;
                    let source = node_value(&document, active, copy_root)?.clone();
                    let (scope_kind, children) = match &source.data {
                        NodeKind::Scope {
                            scope: scope_kind @ (ScopeKind::Attribute | ScopeKind::Transform),
                            children,
                            parent_camera: None,
                            ..
                        } => (*scope_kind, children.clone()),
                        NodeKind::Entity {
                            entity: EntityKind::Shape,
                            ..
                        } => (ScopeKind::Attribute, Vec::new()),
                        _ => return Err(invalid("object definition requires a group or shape")),
                    };
                    let mut stack = children.clone();
                    while let Some(id) = stack.pop() {
                        let child = node_value(&document, active, id)?;
                        match &child.data {
                            NodeKind::Entity {
                                entity: EntityKind::Camera | EntityKind::Light,
                                ..
                            }
                            | NodeKind::Instance { .. } => {
                                return Err(invalid(
                                    "object definitions cannot contain lights, cameras, or object instances",
                                ));
                            }
                            NodeKind::Scope { children, .. } => {
                                stack.extend(children.iter().copied())
                            }
                            NodeKind::State {
                                operation:
                                    StateOperation::Material(_)
                                    | StateOperation::Medium { .. }
                                    | StateOperation::ReverseOrientation
                                    | StateOperation::ColorSpace(_)
                                    | StateOperation::DefineCoordinates(_),
                            } if scope_kind == ScopeKind::Transform => {
                                return Err(invalid(
                                    "this Transform group changes state used after it; only Attribute groups can become object definitions",
                                ));
                            }
                            _ => {}
                        }
                    }
                    let evaluated = crate::evaluate(&document.scene_view(active)?)?;
                    let entry = evaluated
                        .nodes
                        .get(&copy_root)
                        .ok_or_else(|| invalid("missing group state"))?;
                    let declared_in = DeclarationState {
                        transform: None,
                        graphics: Some(CapturedGraphics {
                            material: entry.material.clone(),
                            inside_medium: entry.inside_medium,
                            outside_medium: entry.outside_medium,
                            reverse_orientation: entry.reverse_orientation,
                            color_space: entry.color_space.clone(),
                        }),
                    };
                    let label = label.as_deref().unwrap_or(&source.label).trim();
                    if label.is_empty() || label.len() > 256 {
                        return Err(invalid("object definition label must be 1 to 256 bytes"));
                    }
                    let mut namer = crate::layout::LocationNamer::new();
                    for location in document
                        .scenes
                        .values()
                        .map(|scene| scene.location.as_str())
                        .chain(
                            document
                                .resources
                                .values()
                                .map(|resource| resource.location.as_str()),
                        )
                        .chain(
                            document
                                .assets
                                .values()
                                .map(|asset| asset.location.as_str()),
                        )
                    {
                        namer.reserve(location);
                    }
                    let copies =
                        copy_subtree_at(&document, NodeLocation::Scene(active), copy_root)?;
                    let definition_scope = Node::new(
                        "ObjectDefinition",
                        NodeKind::Scope {
                            scope: ScopeKind::ObjectDefinition,
                            children: vec![copies[0].id],
                            owned_object: None,
                            parent_camera: None,
                        },
                    );
                    let definition_id = ResourceId::new();
                    let definition = Resource {
                        id: definition_id,
                        label: label.to_owned(),
                        location: namer.take(folder, label, "object"),
                        edition: Revision::initial(),
                        kind: ResourceKind::ObjectDefinition,
                        texture_value_type: None,
                        implementation: String::new(),
                        parameters: Vec::new(),
                        definition_scope: Some(definition_scope.id),
                        declared_in: Some(declared_in),
                        origin: None,
                    };
                    document.resources.insert(definition_id, definition);
                    resource_ids.insert(definition_id);
                    created_items.push(ItemId::Resource(definition_id));
                    document
                        .definition_nodes
                        .insert(definition_scope.id, definition_scope.clone());
                    created_nodes.push((NodeLocation::Definition, definition_scope));
                    for copy in copies {
                        document.definition_nodes.insert(copy.id, copy.clone());
                        created_nodes.push((NodeLocation::Definition, copy));
                    }
                }
                Edit::UnpackObjectInstance { node: target } => {
                    let active = active.ok_or_else(|| invalid("no active scene"))?;
                    let instance = node_value(&document, active, *target)?.clone();
                    let NodeKind::Instance { definition } = instance.data else {
                        return Err(invalid("unpack target is not an object instance"));
                    };
                    let resource = document
                        .resources
                        .get(&definition)
                        .filter(|resource| resource.kind == ResourceKind::ObjectDefinition)
                        .ok_or_else(|| invalid("instance definition is missing"))?
                        .clone();
                    let declared = resource.declared_in.clone().unwrap_or(DeclarationState {
                        transform: None,
                        graphics: None,
                    });
                    let root_id = resource
                        .definition_scope
                        .ok_or_else(|| invalid("instance definition has no body"))?;
                    let root = document
                        .definition_nodes
                        .get(&root_id)
                        .ok_or_else(|| invalid("instance definition body is missing"))?;
                    if instance.animator.is_some() && root.animator.is_some() {
                        return Err(invalid(
                            "cannot unpack an instance with independent instance and definition Animators",
                        ));
                    }
                    if instance
                        .binding_override
                        .as_ref()
                        .is_some_and(|binding| !binding.is_empty())
                        && root.animator.is_none()
                    {
                        return Err(invalid(
                            "cannot unpack an instance binding override without a definition Animator",
                        ));
                    }
                    let replacement_animator = if let Some(animator) = &root.animator {
                        let binding = match instance.binding_override.as_deref() {
                            Some(binding) if !binding.is_empty() => binding.to_owned(),
                            _ => animator.binding.clone(),
                        };
                        Some(Animator { binding })
                    } else {
                        instance.animator.clone()
                    };
                    let NodeKind::Scope { children: body, .. } = &root.data else {
                        return Err(invalid("instance definition body is not a scope"));
                    };
                    let body = body.clone();
                    let mut vrm = root.vrm.clone();
                    let evaluated = crate::evaluate(&document.scene_view(active)?)?;
                    let site = evaluated
                        .nodes
                        .get(target)
                        .ok_or_else(|| invalid("missing instance state"))?;
                    let mut prefix = Vec::new();
                    if let Some(transform) = &declared.transform {
                        prefix.push(Node::new(
                            "Transform",
                            NodeKind::State {
                                operation: StateOperation::Transform(TransformOperation::Concat(
                                    transform.start,
                                )),
                            },
                        ));
                    }
                    if let Some(graphics) = &declared.graphics {
                        if graphics.material != site.material {
                            if graphics.material == MaterialBinding::Default {
                                let default_material = document
                                    .resources
                                    .values()
                                    .find(|resource| {
                                        resource.kind == ResourceKind::Material
                                            && resource.label == "Default Material"
                                            && resource.implementation == "diffuse"
                                            && resource.parameters.is_empty()
                                    })
                                    .map(|resource| resource.id)
                                    .unwrap_or_else(|| {
                                        let id = ResourceId::new();
                                        let folder = crate::layout::kind_folder_or_root(
                                            &document.folders,
                                            ResourceKind::Material,
                                        );
                                        let mut namer = crate::layout::LocationNamer::new();
                                        for location in document
                                            .scenes
                                            .values()
                                            .map(|scene| scene.location.as_str())
                                            .chain(
                                                document
                                                    .resources
                                                    .values()
                                                    .map(|resource| resource.location.as_str()),
                                            )
                                            .chain(
                                                document
                                                    .assets
                                                    .values()
                                                    .map(|asset| asset.location.as_str()),
                                            )
                                            .chain(document.folders.iter().map(String::as_str))
                                        {
                                            namer.reserve(location);
                                        }
                                        let resource = Resource {
                                            id,
                                            label: "Default Material".into(),
                                            location: namer.take(
                                                &folder,
                                                "Default Material",
                                                crate::layout::kind_extension(
                                                    ResourceKind::Material,
                                                ),
                                            ),
                                            edition: Revision::initial(),
                                            kind: ResourceKind::Material,
                                            texture_value_type: None,
                                            implementation: "diffuse".into(),
                                            parameters: Vec::new(),
                                            definition_scope: None,
                                            declared_in: None,
                                            origin: None,
                                        };
                                        document.resources.insert(id, resource);
                                        resource_ids.insert(id);
                                        created_items.push(ItemId::Resource(id));
                                        id
                                    });
                                prefix.push(Node::new(
                                    "Material",
                                    NodeKind::State {
                                        operation: StateOperation::Material(
                                            MaterialBinding::Resource(default_material),
                                        ),
                                    },
                                ));
                            } else {
                                prefix.push(Node::new(
                                    "Material",
                                    NodeKind::State {
                                        operation: StateOperation::Material(
                                            graphics.material.clone(),
                                        ),
                                    },
                                ));
                            }
                        }
                        if graphics.inside_medium != site.inside_medium
                            || graphics.outside_medium != site.outside_medium
                        {
                            prefix.push(Node::new(
                                "MediumInterface",
                                NodeKind::State {
                                    operation: StateOperation::Medium {
                                        inside: graphics.inside_medium,
                                        outside: graphics.outside_medium,
                                    },
                                },
                            ));
                        }
                        if graphics.reverse_orientation != site.reverse_orientation {
                            prefix.push(Node::new(
                                "ReverseOrientation",
                                NodeKind::State {
                                    operation: StateOperation::ReverseOrientation,
                                },
                            ));
                        }
                        if graphics.color_space != site.color_space {
                            prefix.push(Node::new(
                                "ColorSpace",
                                NodeKind::State {
                                    operation: StateOperation::ColorSpace(
                                        graphics.color_space.clone(),
                                    ),
                                },
                            ));
                        }
                    }
                    let mut copies = Vec::new();
                    let mut copied_roots = Vec::new();
                    // One id map for the whole definition body: a Skin on a
                    // shape in one branch may name a joint in another.
                    let mut fresh = BTreeMap::new();
                    for child in &body {
                        for id in subtree_ids_at(&document, NodeLocation::Definition, *child)? {
                            fresh.entry(id).or_insert_with(NodeId::new);
                        }
                    }
                    for child in body {
                        // World cameras belong to Options: a definition camera stays behind.
                        if matches!(
                            node(&document, NodeLocation::Definition, child).map(|node| &node.data),
                            Some(NodeKind::Entity {
                                entity: EntityKind::Camera,
                                ..
                            })
                        ) {
                            continue;
                        }
                        let source_ids =
                            subtree_ids_at(&document, NodeLocation::Definition, child)?;
                        let mut subtree = copy_subtree_with_map_at(
                            &document,
                            NodeLocation::Definition,
                            child,
                            &fresh,
                        )?;
                        for (source_id, copy) in source_ids.iter().zip(&mut subtree) {
                            let operation = matches!(
                                node(&document, NodeLocation::Definition, *source_id)
                                    .map(|source| &source.data),
                                Some(NodeKind::State {
                                    operation: StateOperation::Transform(
                                        TransformOperation::Identity
                                            | TransformOperation::Replace(_),
                                    ) | StateOperation::UseCoordinates(_),
                                })
                            );
                            if !operation {
                                continue;
                            }
                            let before = evaluated
                                .transform_before
                                .get(source_id)
                                .ok_or_else(|| invalid("missing definition transform state"))?;
                            let inverse =
                                crate::math::inverse(before.transform).ok_or_else(|| {
                                    invalid("cannot unpack: singular definition transform")
                                })?;
                            let rebased =
                                match node(&document, NodeLocation::Definition, *source_id)
                                    .map(|source| &source.data)
                                {
                                    Some(NodeKind::State {
                                        operation:
                                            StateOperation::Transform(TransformOperation::Identity),
                                    }) => inverse,
                                    Some(NodeKind::State {
                                        operation:
                                            StateOperation::Transform(TransformOperation::Replace(
                                                matrix,
                                            )),
                                    }) => inverse.compose(crate::math::Mat4(*matrix)),
                                    Some(NodeKind::State {
                                        operation: StateOperation::UseCoordinates(_),
                                    }) => {
                                        let after = &evaluated.nodes[source_id];
                                        inverse.compose(after.transform)
                                    }
                                    _ => unreachable!(),
                                };
                            let NodeKind::State { operation } = &mut copy.data else {
                                unreachable!()
                            };
                            *operation =
                                StateOperation::Transform(TransformOperation::Concat(rebased.0));
                        }
                        let cameras = source_ids
                            .iter()
                            .zip(&subtree)
                            .filter(|(source_id, _)| {
                                matches!(
                                    node(&document, NodeLocation::Definition, **source_id)
                                        .map(|node| &node.data),
                                    Some(NodeKind::Entity {
                                        entity: EntityKind::Camera,
                                        ..
                                    })
                                )
                            })
                            .map(|(_, copy)| copy.id)
                            .collect::<BTreeSet<_>>();
                        subtree.retain(|copy| !cameras.contains(&copy.id));
                        for copy in &mut subtree {
                            if let NodeKind::Scope { children, .. } = &mut copy.data {
                                children.retain(|id| !cameras.contains(id));
                            }
                        }
                        copied_roots.push(subtree[0].id);
                        copies.extend(subtree);
                    }
                    let (parent, _) = find_parent(&document, active, *target)?;
                    let wrapper_id = match &node_value(&document, active, parent)?.data {
                        NodeKind::Scope {
                            children,
                            owned_object: Some(owner),
                            scope: ScopeKind::Attribute,
                            ..
                        } if *owner == *target && children.contains(target) => Some(parent),
                        _ => None,
                    };
                    // The instance's slot (inside its wrapper, if it has one)
                    // takes the state prefix and the copies; the wrapper's other
                    // children (placement, bindings) stay. A fresh group replaces
                    // the wrapper so it is the first created node a client selects.
                    let unpacked = prefix
                        .iter()
                        .map(|node| node.id)
                        .chain(copied_roots.iter().copied())
                        .collect::<Vec<_>>();
                    let (container, group_children, parent_camera) = match wrapper_id {
                        Some(wrapper_id) => {
                            let NodeKind::Scope {
                                children,
                                parent_camera,
                                ..
                            } = &node_value(&document, active, wrapper_id)?.data
                            else {
                                unreachable!()
                            };
                            let children = children
                                .iter()
                                .flat_map(|id| {
                                    if id == target {
                                        unpacked.clone()
                                    } else {
                                        vec![*id]
                                    }
                                })
                                .collect();
                            (wrapper_id, children, *parent_camera)
                        }
                        None => (*target, unpacked, None),
                    };
                    let (container_parent, _) = find_parent(&document, active, container)?;
                    let mut group = Node::new(
                        instance.label.clone(),
                        NodeKind::Scope {
                            scope: ScopeKind::Attribute,
                            children: group_children,
                            owned_object: None,
                            parent_camera,
                        },
                    );
                    group.active = instance.active;
                    group.animator = replacement_animator;
                    // The group stands in for the definition root, so it keeps the VRM humanoid.
                    if let Some(vrm) = &mut vrm {
                        vrm.remap_nodes(|id| fresh.get(id).copied());
                    }
                    group.vrm = vrm;
                    let mut updated = document.scene(active).unwrap().clone();
                    let NodeKind::Scope { children, .. } = &mut updated
                        .nodes
                        .get_mut(&container_parent)
                        .ok_or_else(|| invalid("missing instance parent"))?
                        .data
                    else {
                        unreachable!()
                    };
                    let index = children
                        .iter()
                        .position(|id| *id == container)
                        .ok_or_else(|| invalid("missing instance parent slot"))?;
                    children[index] = group.id;
                    updated.nodes.remove(target);
                    if let Some(wrapper_id) = wrapper_id {
                        let wrapper = updated.nodes.remove(&wrapper_id).unwrap();
                        deleted_nodes.push((NodeLocation::Scene(active), wrapper));
                    }
                    updated.nodes.insert(group.id, group.clone());
                    document.scenes.insert(active, Arc::new(updated));
                    node_ids.insert(container_parent, NodeLocation::Scene(active));
                    deleted_nodes.push((NodeLocation::Scene(active), instance));
                    created_nodes.push((NodeLocation::Scene(active), group));
                    let copied_nodes = copies;
                    for node in prefix {
                        insert_node(&mut document, NodeLocation::Scene(active), node.clone())?;
                        created_nodes.push((NodeLocation::Scene(active), node));
                    }
                    for node in copied_nodes {
                        insert_node(&mut document, NodeLocation::Scene(active), node.clone())?;
                        created_nodes.push((NodeLocation::Scene(active), node));
                    }
                    scene_records.insert(active);
                }
                Edit::SetLocalBinding {
                    node: object_id,
                    material,
                    medium,
                } => {
                    let active = active.ok_or_else(|| invalid("no active scene"))?;
                    if let Some(MaterialBinding::Resource(id)) = material
                        && document
                            .resources
                            .get(id)
                            .is_none_or(|resource| resource.kind != ResourceKind::Material)
                    {
                        return Err(invalid(
                            "local material binding has the wrong resource kind",
                        ));
                    }
                    for id in medium
                        .iter()
                        .flat_map(|medium| [medium.inside, medium.outside])
                        .flatten()
                    {
                        if document
                            .resources
                            .get(&id)
                            .is_none_or(|resource| resource.kind != ResourceKind::Medium)
                        {
                            return Err(invalid(
                                "local medium binding has the wrong resource kind",
                            ));
                        }
                    }
                    if !document
                        .scene(active)
                        .is_some_and(|scene| scene.nodes.contains_key(object_id))
                        || !matches!(
                            node(&document, NodeLocation::Scene(active), *object_id)
                                .map(is_object_node),
                            Some(true)
                        )
                    {
                        return Err(invalid("local binding target is not a scene object"));
                    }
                    if material.is_some()
                        && matches!(
                            node(&document, NodeLocation::Scene(active), *object_id)
                                .map(|node| &node.data),
                            Some(NodeKind::Entity {
                                entity: EntityKind::Light,
                                ..
                            })
                        )
                    {
                        return Err(invalid("lights take no material binding"));
                    }
                    let operations = material
                        .iter()
                        .map(|binding| StateOperation::Material(binding.clone()))
                        .chain(medium.iter().map(|medium| StateOperation::Medium {
                            inside: medium.inside,
                            outside: medium.outside,
                        }))
                        .collect::<Vec<_>>();
                    let clears = |operation: &StateOperation| {
                        matches!(
                            operation,
                            StateOperation::Material(MaterialBinding::Default)
                                | StateOperation::Medium {
                                    inside: None,
                                    outside: None,
                                }
                        )
                    };
                    // A group target keeps its components at the
                    // group's head — the same place the group's transform
                    // states sit. A camera takes its medium as a state in
                    // the options list, right before the camera.
                    let world = document.scene(active).unwrap().world;
                    if let Some(group) = attribute_group(&document, active, world, *object_id) {
                        for operation in operations {
                            if clears(&operation) {
                                remove_group_head_state(
                                    &mut document,
                                    active,
                                    group,
                                    &operation,
                                    &self.document,
                                    &mut node_ids,
                                    &mut deleted_nodes,
                                )?;
                            } else {
                                set_group_head_state(
                                    &mut document,
                                    active,
                                    group,
                                    operation,
                                    &mut created_nodes,
                                    &mut node_ids,
                                )?;
                            }
                        }
                        continue;
                    }
                    if matches!(
                        node(&document, NodeLocation::Scene(active), *object_id)
                            .map(|node| &node.data),
                        Some(NodeKind::Entity {
                            entity: EntityKind::Camera,
                            ..
                        })
                    ) {
                        if material.is_some() {
                            return Err(invalid("cameras take no material binding"));
                        }
                        // The options list is scene-level state; record the
                        // scene so the change commits and undoes as a unit.
                        scene_records.insert(active);
                        for operation in operations {
                            set_camera_medium(
                                &mut document,
                                active,
                                *object_id,
                                operation,
                                &self.document,
                                &mut created_nodes,
                                &mut node_ids,
                                &mut deleted_nodes,
                            )?;
                        }
                        continue;
                    }
                    let (parent, index) = find_parent(&document, active, *object_id)?;
                    let sole_child_group =
                        is_dedicated_group(&document, active, world, parent, *object_id);
                    if operations.iter().all(clears) {
                        // Clearing never creates a dedicated group or a
                        // binding; it deletes the states of the dedicated
                        // group and, once emptied, the group itself
                        //. Without a dedicated
                        // group there is nothing to clear.
                        if !sole_child_group {
                            continue;
                        }
                        for operation in operations {
                            remove_adjacent_binding(
                                &mut document,
                                active,
                                parent,
                                *object_id,
                                &operation,
                                &self.document,
                                &mut node_ids,
                                &mut deleted_nodes,
                            )?;
                        }
                        unwrap_emptied_group(
                            &mut document,
                            active,
                            parent,
                            *object_id,
                            &self.document,
                            &mut node_ids,
                            &mut deleted_nodes,
                        )?;
                        continue;
                    }
                    let binding_parent = if sole_child_group {
                        parent
                    } else {
                        let label = node(&document, NodeLocation::Scene(active), *object_id)
                            .map(|node| node.label.clone())
                            .unwrap_or_else(|| "Object".into());
                        let wrapper = Node::new(
                            label,
                            NodeKind::Scope {
                                scope: ScopeKind::Attribute,
                                children: vec![*object_id],
                                owned_object: Some(*object_id),
                                parent_camera: None,
                            },
                        );
                        let wrapper_id = wrapper.id;
                        let (parent_node, location) = node_mut(&mut document, active, parent)?;
                        let NodeKind::Scope { children, .. } = &mut parent_node.data else {
                            return Err(invalid("object parent is not a group"));
                        };
                        children[index] = wrapper_id;
                        node_ids.insert(parent, location);
                        insert_node(&mut document, location, wrapper.clone())?;
                        created_nodes.push((location, wrapper));
                        wrapper_id
                    };
                    for operation in operations {
                        let object_index =
                            child_index(&document, active, binding_parent, *object_id)?;
                        if clears(&operation) {
                            remove_adjacent_binding(
                                &mut document,
                                active,
                                binding_parent,
                                *object_id,
                                &operation,
                                &self.document,
                                &mut node_ids,
                                &mut deleted_nodes,
                            )?;
                        } else {
                            insert_binding(
                                &mut document,
                                active,
                                binding_parent,
                                object_index,
                                operation,
                                &mut created_nodes,
                                &mut node_ids,
                            )?;
                        }
                    }
                    node_ids.insert(binding_parent, NodeLocation::Scene(active));
                }
                Edit::SetAreaLight {
                    node: object_id,
                    light,
                } => {
                    let active = active.ok_or_else(|| invalid("no active scene"))?;
                    let world = document.scene(active).unwrap().world;
                    // A group target carries its area light at the
                    // group's head — the same place its transform states sit.
                    if let Some(group) = attribute_group(&document, active, world, *object_id) {
                        match light {
                            Some(content) => {
                                set_group_head_area_light(
                                    &mut document,
                                    active,
                                    group,
                                    content,
                                    &mut created_nodes,
                                    &mut node_ids,
                                )?;
                            }
                            None => {
                                remove_group_head_area_light(
                                    &mut document,
                                    active,
                                    group,
                                    &self.document,
                                    &mut node_ids,
                                    &mut deleted_nodes,
                                    &mut created_nodes,
                                )?;
                            }
                        }
                        continue;
                    }
                    require_shape(
                        &document,
                        active,
                        *object_id,
                        "area light target is not a shape",
                    )?;
                    // The pre-edit effective light decides which case this is.
                    let effective = {
                        let view = document.scene_view(active)?;
                        crate::evaluate(&view)?
                            .nodes
                            .get(object_id)
                            .and_then(|state| state.area_light)
                    };
                    // The light is local when it sits in the object's
                    // dedicated group; anything else is shared with
                    // siblings and can only be cancelled, not rewritten.
                    let is_local = match (effective, find_parent(&document, active, *object_id)) {
                        (Some(light), Ok((object_parent, _))) if matches!(find_parent(&document, active, light), Ok((light_parent, _)) if light_parent == object_parent) => {
                            is_dedicated_group(&document, active, world, object_parent, *object_id)
                        }
                        _ => false,
                    };
                    match light {
                        // Add or change: the dedicated group's run may hold
                        // an entity already — including an explicit
                        // cancellation, which the re-add rewrites in place
                        // instead of leaving a cancel that still wins in
                        // graphics-state order. Without a dedicated group
                        // (or with a run that holds no entity), create one
                        // at the head of the run.
                        Some(content) => {
                            let entity_kind = |content: &AreaLightContent| NodeKind::Entity {
                                entity: EntityKind::AreaLight,
                                implementation: content.implementation.clone(),
                                parameters: content.parameters.clone(),
                                pose: None,
                            };
                            // The dedicated group's run may hold an entity
                            // already — including an explicit cancellation,
                            // which the re-add rewrites in place so that no
                            // cancel stays between the light and the shape.
                            // Without one, wrap and lead the run.
                            let mut rewrite = None;
                            if let Ok((parent, _)) = find_parent(&document, active, *object_id)
                                && is_dedicated_group(&document, active, world, parent, *object_id)
                            {
                                let index = child_index(&document, active, parent, *object_id)?;
                                rewrite = run_area_lights(&document, active, parent, index).pop();
                            }
                            match rewrite {
                                Some(id) => {
                                    let (entity, _) = node_mut(&mut document, active, id)?;
                                    entity.data = entity_kind(content);
                                    node_ids.insert(id, NodeLocation::Scene(active));
                                }
                                None => {
                                    let group = ensure_dedicated_group(
                                        &mut document,
                                        active,
                                        world,
                                        *object_id,
                                        &mut node_ids,
                                        &mut created_nodes,
                                    )?;
                                    let index = child_index(&document, active, group, *object_id)?;
                                    let run_start =
                                        component_run_start(&document, active, group, index);
                                    let entity =
                                        Node::new("Local Area Light", entity_kind(content));
                                    insert_child_node(
                                        &mut document,
                                        active,
                                        group,
                                        run_start,
                                        entity,
                                        &mut created_nodes,
                                        &mut node_ids,
                                    )?;
                                }
                            }
                        }
                        // Remove: delete a local entity, or cancel a shared
                        // one without touching the siblings.
                        None => {
                            let Some(light) = effective else {
                                continue;
                            };
                            if is_local {
                                let (group, _) = find_parent(&document, active, light)?;
                                remove_child_node(
                                    &mut document,
                                    active,
                                    group,
                                    light,
                                    &self.document,
                                    &mut node_ids,
                                    &mut deleted_nodes,
                                )?;
                                unwrap_emptied_group(
                                    &mut document,
                                    active,
                                    group,
                                    *object_id,
                                    &self.document,
                                    &mut node_ids,
                                    &mut deleted_nodes,
                                )?;
                            } else {
                                let group = ensure_dedicated_group(
                                    &mut document,
                                    active,
                                    world,
                                    *object_id,
                                    &mut node_ids,
                                    &mut created_nodes,
                                )?;
                                let index = child_index(&document, active, group, *object_id)?;
                                let run_start =
                                    component_run_start(&document, active, group, index);
                                let cancel = Node::new(
                                    "No Area Light",
                                    NodeKind::Entity {
                                        entity: EntityKind::AreaLight,
                                        implementation: String::new(),
                                        parameters: Vec::new(),
                                        pose: None,
                                    },
                                );
                                insert_child_node(
                                    &mut document,
                                    active,
                                    group,
                                    run_start,
                                    cancel,
                                    &mut created_nodes,
                                    &mut node_ids,
                                )?;
                            }
                        }
                    }
                }
                Edit::ClearLocalBinding {
                    node: object_id,
                    material,
                    medium,
                } => {
                    let active = active.ok_or_else(|| invalid("no active scene"))?;
                    if !document
                        .scene(active)
                        .is_some_and(|scene| scene.nodes.contains_key(object_id))
                        || !matches!(
                            node(&document, NodeLocation::Scene(active), *object_id)
                                .map(is_object_node),
                            Some(true)
                        )
                    {
                        return Err(invalid("local binding target is not a scene object"));
                    }
                    let world = document.scene(active).unwrap().world;
                    // A group's head states and a camera's options-list state
                    // are cleared where they sit; shapes keep the
                    // dedicated-group procedure.
                    if let Some(group) = attribute_group(&document, active, world, *object_id) {
                        for (wanted, operation) in [
                            (
                                *material,
                                StateOperation::Material(MaterialBinding::Default),
                            ),
                            (
                                *medium,
                                StateOperation::Medium {
                                    inside: None,
                                    outside: None,
                                },
                            ),
                        ] {
                            if wanted {
                                remove_group_head_state(
                                    &mut document,
                                    active,
                                    group,
                                    &operation,
                                    &self.document,
                                    &mut node_ids,
                                    &mut deleted_nodes,
                                )?;
                            }
                        }
                        continue;
                    }
                    if matches!(
                        node(&document, NodeLocation::Scene(active), *object_id)
                            .map(|node| &node.data),
                        Some(NodeKind::Entity {
                            entity: EntityKind::Camera,
                            ..
                        })
                    ) {
                        if *medium {
                            // Options-list state: record the scene so the
                            // removal commits (and undoes) with the document.
                            scene_records.insert(active);
                            set_camera_medium(
                                &mut document,
                                active,
                                *object_id,
                                StateOperation::Medium {
                                    inside: None,
                                    outside: None,
                                },
                                &self.document,
                                &mut created_nodes,
                                &mut node_ids,
                                &mut deleted_nodes,
                            )?;
                        }
                        continue;
                    }
                    let (parent, _) = find_parent(&document, active, *object_id)?;
                    if !is_dedicated_group(&document, active, world, parent, *object_id) {
                        // Nothing is bound locally; clearing stays a no-op.
                        continue;
                    }
                    let mut cleared = false;
                    if *material {
                        remove_adjacent_binding(
                            &mut document,
                            active,
                            parent,
                            *object_id,
                            &StateOperation::Material(MaterialBinding::Default),
                            &self.document,
                            &mut node_ids,
                            &mut deleted_nodes,
                        )?;
                        cleared = true;
                    }
                    if *medium {
                        remove_adjacent_binding(
                            &mut document,
                            active,
                            parent,
                            *object_id,
                            &StateOperation::Medium {
                                inside: None,
                                outside: None,
                            },
                            &self.document,
                            &mut node_ids,
                            &mut deleted_nodes,
                        )?;
                        cleared = true;
                    }
                    let _ = cleared;
                    unwrap_emptied_group(
                        &mut document,
                        active,
                        parent,
                        *object_id,
                        &self.document,
                        &mut node_ids,
                        &mut deleted_nodes,
                    )?;
                }
                Edit::SetReverseOrientation {
                    node: object_id,
                    enabled,
                } => {
                    let active = active.ok_or_else(|| invalid("no active scene"))?;
                    require_shape(
                        &document,
                        active,
                        *object_id,
                        "reverse orientation target is not a shape",
                    )?;
                    let world = document.scene(active).unwrap().world;
                    let (parent, _) = find_parent(&document, active, *object_id)?;
                    let dedicated =
                        is_dedicated_group(&document, active, world, parent, *object_id);
                    // Toggles in the adjacent run count local only when the
                    // parent is the object's dedicated group; anything else
                    // belongs to the outer parity the group must cancel.
                    let index = child_index(&document, active, parent, *object_id)?;
                    let toggles = if dedicated {
                        run_toggles(&document, active, parent, index)
                    } else {
                        Vec::new()
                    };
                    let effective = {
                        let view = document.scene_view(active)?;
                        crate::evaluate(&view)?
                            .nodes
                            .get(object_id)
                            .map(|state| state.reverse_orientation)
                            .unwrap_or(false)
                    };
                    let outer = effective != (toggles.len() % 2 == 1);
                    let want_local = *enabled != outer;
                    if (toggles.len() % 2 == 1) == want_local {
                        continue; // already in the requested shape
                    }
                    for toggle in &toggles {
                        remove_child_node(
                            &mut document,
                            active,
                            parent,
                            *toggle,
                            &self.document,
                            &mut node_ids,
                            &mut deleted_nodes,
                        )?;
                    }
                    if !toggles.is_empty() {
                        unwrap_emptied_group(
                            &mut document,
                            active,
                            parent,
                            *object_id,
                            &self.document,
                            &mut node_ids,
                            &mut deleted_nodes,
                        )?;
                    }
                    if want_local {
                        let group = ensure_dedicated_group(
                            &mut document,
                            active,
                            world,
                            *object_id,
                            &mut node_ids,
                            &mut created_nodes,
                        )?;
                        let index = child_index(&document, active, group, *object_id)?;
                        let run_start = component_run_start(&document, active, group, index);
                        let toggle = Node::new(
                            "Local Reverse Orientation",
                            NodeKind::State {
                                operation: StateOperation::ReverseOrientation,
                            },
                        );
                        insert_child_node(
                            &mut document,
                            active,
                            group,
                            run_start,
                            toggle,
                            &mut created_nodes,
                            &mut node_ids,
                        )?;
                    }
                }
                Edit::SetLocalTransform {
                    node: target,
                    value,
                } => {
                    let active = active.ok_or_else(|| invalid("no active scene"))?;
                    // Scene nodes, or nodes inside an object definition.
                    let location = if node(&document, active.into(), *target).is_some() {
                        NodeLocation::Scene(active)
                    } else {
                        NodeLocation::Definition
                    };
                    let world = document.scene(active).unwrap().world;
                    let camera = matches!(
                        node(&document, location, *target).map(|node| &node.data),
                        Some(NodeKind::Entity {
                            entity: EntityKind::Camera,
                            ..
                        })
                    );
                    if camera {
                        // A camera's local transform is its pose: a
                        // static edit rewrites the pose value and nothing
                        // else. A pose-less camera still holds an older
                        // import's transform run and is refused with the
                        // same reason as a reset run.
                        if !matches!(
                            node(&document, location, *target).map(|node| &node.data),
                            Some(NodeKind::Entity { pose: Some(_), .. })
                        ) {
                            return Err(invalid(OLDER_IMPORT_RESET));
                        }
                        let matrix = match value {
                            LocalTransform::Matrix(matrix) => crate::math::Mat4(*matrix),
                            LocalTransform::Trs(trs) => crate::transform_trs::compose(trs),
                        };
                        if matrix.0.iter().any(|value| !value.is_finite()) {
                            return Err(invalid("local matrix is not finite"));
                        }
                        // Export writes inverse(pose) before the Camera.
                        if crate::math::inverse(matrix).is_none() {
                            return Err(invalid("camera pose is singular"));
                        }
                        let (node_value, node_location) = node_mut(&mut document, active, *target)?;
                        let NodeKind::Entity { pose, .. } = &mut node_value.data else {
                            return Err(invalid("the edited node is not a Camera"));
                        };
                        *pose = Some(CameraPose {
                            start: matrix.0,
                            end: matrix.0,
                        });
                        node_ids.insert(*target, node_location);
                        scene_records.insert(active);
                        continue;
                    }
                    let group = match node(&document, location, *target).map(|node| &node.data) {
                        _ if *target == world => {
                            return Err(invalid("the world has no local transform"));
                        }
                        Some(NodeKind::Scope {
                            scope: ScopeKind::Attribute | ScopeKind::Transform,
                            ..
                        }) => true,
                        Some(NodeKind::Entity {
                            entity: EntityKind::Shape | EntityKind::Light,
                            ..
                        })
                        | Some(NodeKind::Instance { .. }) => false,
                        _ => {
                            return Err(invalid(
                                "local transform target is not a group or an object",
                            ));
                        }
                    };
                    // The run: a group's own head, or the object's dedicated
                    // group up to the object.
                    let (scope, end) = if group {
                        let children = scope_children(&document, location, *target);
                        let end = children
                            .iter()
                            .position(|child| {
                                node(&document, location, *child).is_some_and(is_object_node)
                            })
                            .unwrap_or(children.len());
                        (Some(*target), end)
                    } else {
                        let (parent, index) = find_parent(&document, location, *target)?;
                        if is_dedicated_group(&document, location, world, parent, *target) {
                            (Some(parent), index)
                        } else {
                            (None, 0)
                        }
                    };
                    let run = scope.map_or_else(Vec::new, |scope| {
                        scope_children(&document, location, scope)[..end].to_vec()
                    });
                    let mut transforms = Vec::new();
                    for child in &run {
                        match node(&document, location, *child).map(|node| &node.data) {
                            Some(NodeKind::State {
                                operation: StateOperation::Transform(operation),
                            }) => {
                                // a reset operation re-parents its run —
                                // newer imports resolve that away, so a run
                                // still carrying one is an older import and
                                // keeps its local as it is.
                                if matches!(
                                    operation,
                                    TransformOperation::Identity | TransformOperation::Replace(_)
                                ) {
                                    return Err(invalid(OLDER_IMPORT_RESET));
                                }
                                transforms.push(*child);
                            }
                            Some(NodeKind::State {
                                operation: StateOperation::DefineCoordinates(_),
                            }) => {
                                return Err(invalid(
                                    "the local transform declares a named coordinate system",
                                ));
                            }
                            Some(NodeKind::State {
                                operation: StateOperation::UseCoordinates(_),
                            }) => {
                                return Err(invalid(OLDER_IMPORT_RESET));
                            }
                            _ => {}
                        }
                    }
                    let operations = local_operations(value)?;
                    let at = transforms
                        .first()
                        .map(|first| run.iter().position(|child| child == first).unwrap());
                    if let Some(scope) = scope {
                        for id in &transforms {
                            remove_child_node(
                                &mut document,
                                location,
                                scope,
                                *id,
                                &self.document,
                                &mut node_ids,
                                &mut deleted_nodes,
                            )?;
                        }
                        if !group && operations.is_empty() && !transforms.is_empty() {
                            unwrap_emptied_group(
                                &mut document,
                                location,
                                scope,
                                *target,
                                &self.document,
                                &mut node_ids,
                                &mut deleted_nodes,
                            )?;
                        }
                    }
                    if !operations.is_empty() {
                        let scope = match scope {
                            Some(scope) => scope,
                            None => ensure_dedicated_group(
                                &mut document,
                                location,
                                world,
                                *target,
                                &mut node_ids,
                                &mut created_nodes,
                            )?,
                        };
                        for (offset, (label, operation)) in operations.into_iter().enumerate() {
                            insert_child_node(
                                &mut document,
                                location,
                                scope,
                                at.unwrap_or(0) + offset,
                                Node::new(
                                    label,
                                    NodeKind::State {
                                        operation: StateOperation::Transform(operation),
                                    },
                                ),
                                &mut created_nodes,
                                &mut node_ids,
                            )?;
                        }
                    }
                }
                Edit::RenameNode {
                    node: target_node,
                    label,
                } => {
                    let active = active.ok_or_else(|| invalid("no active scene"))?;
                    let location = {
                        let (value, location) = node_mut(&mut document, active, *target_node)?;
                        value.label = label.clone();
                        location
                    };
                    if let Ok((parent, _)) = find_parent(&document, location, *target_node)
                        && let Some(parent_node) = node(&document, location, parent)
                        && matches!(
                            parent_node.data,
                            NodeKind::Scope {
                                owned_object: Some(owner),
                                ..
                            } if owner == *target_node
                        )
                    {
                        node_mut(&mut document, active, parent)?.0.label = label.clone();
                        node_ids.insert(parent, location);
                    }
                    node_ids.insert(*target_node, location);
                }
                Edit::SetNodeActive {
                    node: target_node,
                    active: value,
                } => {
                    let location = if let Some(scene) = active.filter(|scene| {
                        document
                            .scenes
                            .get(scene)
                            .is_some_and(|record| record.nodes.contains_key(target_node))
                    }) {
                        NodeLocation::Scene(scene)
                    } else if document.definition_nodes.contains_key(target_node) {
                        NodeLocation::Definition
                    } else {
                        return Err(invalid("missing edited node"));
                    };
                    let target = node(&document, location, *target_node)
                        .ok_or_else(|| invalid("missing edited node"))?;
                    let visible = matches!(
                        &target.data,
                        NodeKind::Entity {
                            entity: EntityKind::Shape | EntityKind::Light,
                            ..
                        } | NodeKind::Instance { .. }
                            | NodeKind::Scope {
                                scope: ScopeKind::Attribute | ScopeKind::Transform,
                                ..
                            }
                    );
                    if !visible {
                        return Err(invalid(
                            "only visible groups, shapes, lights and instances can be activated",
                        ));
                    }
                    let target = nodes_mut(&mut document, location)?
                        .get_mut(target_node)
                        .ok_or_else(|| invalid("missing edited node"))?;
                    if target.active != *value {
                        target.active = *value;
                        node_ids.insert(*target_node, location);
                    }
                }
                Edit::SetVrmExpressionWeight {
                    node: target_node,
                    expression,
                    weight,
                } => {
                    if !weight.is_finite() || !(0.0..=1.0).contains(weight) {
                        return Err(invalid(
                            "VRM expression weight must be finite and between 0 and 1",
                        ));
                    }
                    let location = {
                        let (target, location) = node_mut(&mut document, active, *target_node)?;
                        let vrm = target
                            .vrm
                            .as_mut()
                            .ok_or_else(|| invalid("node has no VRM expressions"))?;
                        if !vrm.expressions.contains_key(expression) {
                            return Err(invalid("unknown VRM expression"));
                        }
                        vrm.expression_weights.insert(expression.clone(), *weight);
                        location
                    };
                    node_ids.insert(*target_node, location);
                }
                Edit::SetMorphWeight {
                    node: target_node,
                    index,
                    weight,
                } => {
                    if !weight.is_finite() || !(0.0..=1.0).contains(weight) {
                        return Err(invalid("morph weight must be finite and between 0 and 1"));
                    }
                    let location = {
                        let (target, location) = node_mut(&mut document, active, *target_node)?;
                        if !matches!(
                            target.data,
                            NodeKind::Entity {
                                entity: EntityKind::Shape,
                                ..
                            }
                        ) {
                            return Err(invalid("morph weights can only be set on a shape"));
                        }
                        let values = target
                            .morph_weights
                            .as_mut()
                            .ok_or_else(|| invalid("shape has no morph weights"))?;
                        let value = values
                            .get_mut(*index)
                            .ok_or_else(|| invalid("morph weight index is out of range"))?;
                        *value = *weight;
                        location
                    };
                    node_ids.insert(*target_node, location);
                }
                Edit::RenameResource { resource, label } => {
                    document
                        .resources
                        .get_mut(resource)
                        .ok_or_else(|| invalid("missing edited resource"))?
                        .label = label.clone();
                    resource_ids.insert(*resource);
                }
                Edit::SetTextureValueType { resource, value } => {
                    let target = document
                        .resources
                        .get_mut(resource)
                        .ok_or_else(|| invalid("missing edited texture"))?;
                    if target.kind != ResourceKind::Texture {
                        return Err(invalid("value type can only change on textures"));
                    }
                    if target.texture_value_type != Some(*value) {
                        target.texture_value_type = Some(*value);
                        resource_ids.insert(*resource);
                    }
                }
                Edit::SetTransform { node, value } => {
                    let active = active.ok_or_else(|| invalid("no active scene"))?;
                    let (node_value, location) = node_mut(&mut document, active, *node)?;
                    let NodeKind::State {
                        operation: StateOperation::Transform(transform),
                    } = &mut node_value.data
                    else {
                        return Err(invalid("edited node is not a transform operation"));
                    };
                    *transform = value.clone();
                    node_ids.insert(*node, location);
                }
                Edit::SetMaterialBinding { node, value } => {
                    let active = active.ok_or_else(|| invalid("no active scene"))?;
                    if matches!(value, MaterialBinding::Default) {
                        return Err(invalid(
                            "default material binding is not exportable; remove the binding",
                        ));
                    }
                    let (node_value, location) = node_mut(&mut document, active, *node)?;
                    let NodeKind::State {
                        operation: StateOperation::Material(binding),
                    } = &mut node_value.data
                    else {
                        return Err(invalid("edited node is not a material binding"));
                    };
                    *binding = value.clone();
                    node_ids.insert(*node, location);
                }
                Edit::DeleteNode { node } => {
                    let active = active.ok_or_else(|| invalid("no active scene"))?;
                    if document.definition_nodes.contains_key(node) {
                        let location = NodeLocation::Definition;
                        let unit = object_unit_at(&document, location, *node)?;
                        let (parent, index) = find_parent(&document, location, unit)?;
                        let (parent_node, _) = node_mut(&mut document, active, parent)?;
                        if let NodeKind::Scope { children, .. } = &mut parent_node.data {
                            children.remove(index);
                        }
                        node_ids.insert(parent, location);
                        let removed = remove_definition_subtree(&mut document, unit);
                        record_deleted_subtree(
                            &self.document,
                            location,
                            removed,
                            &mut deleted_nodes,
                        );
                        continue;
                    }
                    if document.scenes.get(&active).is_some_and(|scene| {
                        matches!(
                            scene.nodes.get(node).map(|node| &node.data),
                            Some(NodeKind::Configuration { .. })
                        ) && scene.options.contains(node)
                    }) {
                        // a render configuration is Options-only; it
                        // has no world subtree, just its own node.
                        let location = NodeLocation::Scene(active);
                        let configuration_node =
                            document.scenes[&active].as_ref().nodes[node].clone();
                        let mut updated = document.scenes[&active].as_ref().clone();
                        updated.nodes.remove(node);
                        updated.options.retain(|id| id != node);
                        document.scenes.insert(active, Arc::new(updated));
                        scene_records.insert(active);
                        record_deleted_subtree(
                            &self.document,
                            location,
                            vec![configuration_node],
                            &mut deleted_nodes,
                        );
                        continue;
                    }
                    if document.scenes.get(&active).is_some_and(|scene| {
                        matches!(
                            scene.nodes.get(node).map(|node| &node.data),
                            Some(NodeKind::Entity {
                                entity: EntityKind::Camera,
                                ..
                            })
                        ) && scene.options.contains(node)
                    }) {
                        // deleting a camera deletes every group attached
                        // to it — with their descendants, like any other tree
                        // parent — inside the same single undo step.
                        let location = NodeLocation::Scene(active);
                        let world = document.scene(active).unwrap().world;
                        let camera_node = document.scenes[&active].as_ref().nodes[node].clone();
                        let mut updated = document.scenes[&active].as_ref().clone();
                        let mut attached = Vec::new();
                        let mut world_tail = match &updated.nodes[&world].data {
                            NodeKind::Scope { children, .. } => children.clone(),
                            _ => unreachable!("the world is a scope"),
                        };
                        world_tail.retain(|child| {
                            let mine = matches!(
                                updated.nodes.get(child).map(|node| &node.data),
                                Some(NodeKind::Scope {
                                    parent_camera: Some(camera),
                                    ..
                                }) if *camera == *node
                            );
                            if mine {
                                attached.push(*child);
                            }
                            !mine
                        });
                        if let NodeKind::Scope { children, .. } =
                            &mut updated.nodes.get_mut(&world).unwrap().data
                        {
                            *children = world_tail;
                        }
                        updated.nodes.remove(node);
                        updated.options.retain(|id| id != node);
                        if updated.render_camera == Some(*node) {
                            updated.render_camera = None;
                        }
                        document.scenes.insert(active, Arc::new(updated));
                        scene_records.insert(active);
                        record_deleted_subtree(
                            &self.document,
                            location,
                            vec![camera_node],
                            &mut deleted_nodes,
                        );
                        for group in attached {
                            let removed = remove_scene_subtree(&mut document, active, group)?;
                            record_deleted_subtree(
                                &self.document,
                                location,
                                removed,
                                &mut deleted_nodes,
                            );
                        }
                        continue;
                    }
                    let unit = object_unit(&document, active, *node)?;
                    if document
                        .scenes
                        .get(&active)
                        .is_some_and(|scene| scene.render_camera == Some(unit))
                    {
                        let mut updated = document.scenes[&active].as_ref().clone();
                        updated.render_camera = None;
                        document.scenes.insert(active, Arc::new(updated));
                        scene_records.insert(active);
                    }
                    let (parent, index) = find_parent(&document, active, unit)?;
                    let (parent_node, location) = node_mut(&mut document, active, parent)?;
                    if let NodeKind::Scope { children, .. } = &mut parent_node.data {
                        children.remove(index);
                    }
                    node_ids.insert(parent, location);
                    record_deleted_subtree(
                        &self.document,
                        location,
                        remove_scene_subtree(&mut document, active, unit)?,
                        &mut deleted_nodes,
                    );
                }
                Edit::DuplicateNode { node } => {
                    let active = active.ok_or_else(|| invalid("no active scene"))?;
                    if document.definition_nodes.contains_key(node) {
                        let location = NodeLocation::Definition;
                        let unit = object_unit_at(&document, location, *node)?;
                        let (parent, index) = find_parent(&document, location, unit)?;
                        let source = visible_unit_label(&document, location, unit)?;
                        let label =
                            unique_visible_child_label(&document, location, parent, &source)?;
                        let mut copies = copy_subtree_at(&document, location, unit)?;
                        copies[0].label = label.clone();
                        let copied_owner = match &copies[0].data {
                            NodeKind::Scope {
                                owned_object: Some(owner),
                                ..
                            } => Some(*owner),
                            _ => None,
                        };
                        if let Some(owner) = copied_owner
                            && let Some(copy_owner) =
                                copies.iter_mut().find(|copy| copy.id == owner)
                        {
                            copy_owner.label = label;
                        }
                        let copy_id = copies[0].id;
                        let (parent_node, _) = node_mut(&mut document, active, parent)?;
                        if let NodeKind::Scope { children, .. } = &mut parent_node.data {
                            children.insert(index + 1, copy_id);
                        }
                        node_ids.insert(parent, location);
                        for copy in copies {
                            insert_node(&mut document, location, copy.clone())?;
                            created_nodes.push((location, copy));
                        }
                        continue;
                    }
                    if document.scenes.get(&active).is_some_and(|scene| {
                        matches!(
                            scene.nodes.get(node).map(|node| &node.data),
                            Some(NodeKind::Entity {
                                entity: EntityKind::Camera,
                                ..
                            })
                        ) && scene.options.contains(node)
                    }) {
                        let location = NodeLocation::Scene(active);
                        let scene = document.scenes[&active].as_ref();
                        let index = scene
                            .options
                            .iter()
                            .position(|id| id == node)
                            .ok_or_else(|| invalid("Camera is not in Options"))?;
                        let mut copy = scene.nodes[node].clone();
                        copy.id = NodeId::new();
                        copy.label = format!("{} Copy", copy.label);
                        copy.edition = Revision::initial();
                        let copy_id = copy.id;
                        let mut updated = scene.clone();
                        updated.options.insert(index + 1, copy_id);
                        updated.nodes.insert(copy_id, copy.clone());
                        created_nodes.push((location, copy));
                        // the duplicated camera owns copies of every
                        // attached group, right after the originals in the
                        // world, like copy_scene_subtree's own duplicates.
                        let world = updated.world;
                        let world_children = match &updated.nodes[&world].data {
                            NodeKind::Scope { children, .. } => children.clone(),
                            _ => unreachable!("the world is a scope"),
                        };
                        let mut created_groups = Vec::new();
                        for attached in world_children.iter().copied() {
                            let group =
                                match &document.scenes[&active].as_ref().nodes[&attached].data {
                                    NodeKind::Scope {
                                        parent_camera: Some(camera),
                                        ..
                                    } if *camera == *node => attached,
                                    _ => continue,
                                };
                            let source_label = visible_unit_label(&document, location, group)?;
                            let label = unique_visible_child_label(
                                &document,
                                location,
                                world,
                                &source_label,
                            )?;
                            let mut copies = copy_scene_subtree(&document, active, group)?;
                            copies[0].label = label.clone();
                            let copied_owner = match &copies[0].data {
                                NodeKind::Scope {
                                    owned_object: Some(owner),
                                    ..
                                } => Some(*owner),
                                _ => None,
                            };
                            if let Some(owner) = copied_owner
                                && let Some(copy_owner) =
                                    copies.iter_mut().find(|copy| copy.id == owner)
                            {
                                copy_owner.label = label;
                            }
                            if let NodeKind::Scope { parent_camera, .. } = &mut copies[0].data {
                                *parent_camera = Some(copy_id);
                            }
                            created_groups.push((group, copies[0].id));
                            for copy_node in copies {
                                updated.nodes.insert(copy_node.id, copy_node.clone());
                                created_nodes.push((location, copy_node));
                            }
                        }
                        if let NodeKind::Scope { children, .. } =
                            &mut updated.nodes.get_mut(&world).unwrap().data
                        {
                            // Each copy lands right after its original: the
                            // live `position` already counts the copies
                            // inserted by earlier turns of this loop.
                            for (original, group_copy) in &created_groups {
                                let at = children
                                    .iter()
                                    .position(|id| id == original)
                                    .expect("the attached group is a world child")
                                    + 1;
                                children.insert(at, *group_copy);
                            }
                        }
                        document.scenes.insert(active, Arc::new(updated));
                        scene_records.insert(active);
                        continue;
                    }
                    let unit = object_unit(&document, active, *node)?;
                    let (parent, index) = find_parent(&document, active, unit)?;
                    let location = NodeLocation::Scene(active);
                    let source = visible_unit_label(&document, location, unit)?;
                    let label = unique_visible_child_label(&document, location, parent, &source)?;
                    let mut copies = copy_scene_subtree(&document, active, unit)?;
                    copies[0].label = label.clone();
                    let copied_owner = match &copies[0].data {
                        NodeKind::Scope {
                            owned_object: Some(owner),
                            ..
                        } => Some(*owner),
                        _ => None,
                    };
                    if let Some(owner) = copied_owner
                        && let Some(copy_owner) = copies.iter_mut().find(|copy| copy.id == owner)
                    {
                        copy_owner.label = label;
                    }
                    let copy_id = copies[0].id;
                    let (parent_node, _) = node_mut(&mut document, active, parent)?;
                    if let NodeKind::Scope { children, .. } = &mut parent_node.data {
                        children.insert(index + 1, copy_id);
                    }
                    node_ids.insert(parent, location);
                    for copy in copies {
                        insert_node(&mut document, location, copy.clone())?;
                        created_nodes.push((location, copy));
                    }
                }
                Edit::MoveNode {
                    node,
                    parent: target,
                    after,
                } => {
                    let active = active.ok_or_else(|| invalid("no active scene"))?;
                    if document.definition_nodes.contains_key(node) {
                        if !document.definition_nodes.contains_key(target)
                            || after.is_some_and(|after| {
                                !document.definition_nodes.contains_key(&after)
                            })
                        {
                            return Err(invalid(
                                "nodes cannot move between a definition and the scene or another definition",
                            ));
                        }
                        let location = NodeLocation::Definition;
                        let unit = object_unit_at(&document, location, *node)?;
                        let after = after
                            .map(|after| object_unit_at(&document, location, after))
                            .transpose()?;
                        let target = *target;
                        if definition_root(&document, unit) != definition_root(&document, target) {
                            return Err(invalid(
                                "nodes cannot move between a definition and the scene or another definition",
                            ));
                        }
                        if subtree_ids_at(&document, location, unit)?.contains(&target) {
                            return Err(invalid("cannot move a group into itself"));
                        }
                        if !matches!(
                            document
                                .definition_nodes
                                .get(&target)
                                .map(|value| &value.data),
                            Some(NodeKind::Scope {
                                scope: ScopeKind::ObjectDefinition
                                    | ScopeKind::Attribute
                                    | ScopeKind::Transform,
                                owned_object: None,
                                ..
                            })
                        ) {
                            return Err(invalid("move target is not a group"));
                        }
                        let (old_parent, old_index) = find_parent(&document, location, unit)?;
                        let (old_parent_node, _) = node_mut(&mut document, active, old_parent)?;
                        if let NodeKind::Scope { children, .. } = &mut old_parent_node.data {
                            children.remove(old_index);
                        }
                        node_ids.insert(old_parent, location);
                        let (target_node, _) = node_mut(&mut document, active, target)?;
                        let NodeKind::Scope { children, .. } = &mut target_node.data else {
                            unreachable!()
                        };
                        let at = insertion_index(children, after)?;
                        children.insert(at, unit);
                        node_ids.insert(target, location);
                        continue;
                    } else if document.definition_nodes.contains_key(target)
                        || after.is_some_and(|after| document.definition_nodes.contains_key(&after))
                    {
                        return Err(invalid(
                            "nodes cannot move between a definition and the scene or another definition",
                        ));
                    }
                    let world = document.scene(active).unwrap().world;
                    let target = if *target == NodeId(active.0) {
                        world
                    } else {
                        *target
                    };
                    let unit = object_unit(&document, active, *node)?;
                    let after = after
                        .map(|after| object_unit(&document, active, after))
                        .transpose()?;
                    if after == Some(unit) {
                        continue;
                    }
                    // dropping a unit on a Camera row attaches it: the
                    // unit moves to World level and references the camera.
                    let target_is_camera = target != world
                        && matches!(
                            node_value(&document, active, target)?.data,
                            NodeKind::Entity {
                                entity: EntityKind::Camera,
                                ..
                            }
                        )
                        && document.scene(active).unwrap().options.contains(&target);
                    if !target_is_camera {
                        if !matches!(
                            node_value(&document, active, target)?.data,
                            NodeKind::Scope {
                                scope: ScopeKind::World
                                    | ScopeKind::Attribute
                                    | ScopeKind::Transform,
                                ..
                            }
                        ) {
                            return Err(invalid("move target is not a group"));
                        }
                        if matches!(
                            node_value(&document, active, target)?.data,
                            NodeKind::Scope {
                                owned_object: Some(_),
                                ..
                            }
                        ) {
                            return Err(invalid("move target is an internal scope"));
                        }
                    }
                    if subtree_ids(&document, active, unit)?.contains(&target) {
                        return Err(invalid("cannot move a group into itself"));
                    }
                    let (parent, index) = find_parent(&document, active, unit)?;
                    let (parent_node, location) = node_mut(&mut document, active, parent)?;
                    if let NodeKind::Scope { children, .. } = &mut parent_node.data {
                        children.remove(index);
                    }
                    node_ids.insert(parent, location);
                    if target_is_camera {
                        // A non-Attribute unit wraps in a fresh Attribute
                        // scope first, so the camera references a scope. The
                        // unit is already detached; only the wrapper's node
                        // registers here.
                        let unit = if matches!(
                            node_value(&document, active, unit)?.data,
                            NodeKind::Scope {
                                scope: ScopeKind::Attribute,
                                ..
                            }
                        ) {
                            unit
                        } else {
                            let scope = Node::new(
                                node_value(&document, active, unit)?.label.clone(),
                                NodeKind::Scope {
                                    scope: ScopeKind::Attribute,
                                    children: vec![unit],
                                    owned_object: Some(unit),
                                    parent_camera: None,
                                },
                            );
                            let location = NodeLocation::Scene(active);
                            insert_node(&mut document, location, scope.clone())?;
                            created_nodes.push((location, scope.clone()));
                            node_ids.insert(unit, location);
                            scope.id
                        };
                        let (unit_node, unit_location) = node_mut(&mut document, active, unit)?;
                        let NodeKind::Scope { parent_camera, .. } = &mut unit_node.data else {
                            unreachable!("the moved unit is a scope");
                        };
                        *parent_camera = Some(target);
                        node_ids.insert(unit, unit_location);
                        let (world_node, location) = node_mut(&mut document, active, world)?;
                        let NodeKind::Scope { children, .. } = &mut world_node.data else {
                            unreachable!("the world is a scope");
                        };
                        let at = match after {
                            // After another attached group: slot in next to it.
                            Some(after) => children
                                .iter()
                                .position(|child| *child == after)
                                .map(|at| at + 1)
                                .unwrap_or(children.len()),
                            None => children.len(),
                        };
                        children.insert(at, unit);
                        node_ids.insert(unit, location);
                        node_ids.insert(world, location);
                        continue;
                    }
                    // Any camera attachment clears when the unit moves to a
                    // group or the World.
                    if let Ok((unit_node, location)) = node_mut(&mut document, active, unit)
                        && let NodeKind::Scope { parent_camera, .. } = &mut unit_node.data
                        && parent_camera.is_some()
                    {
                        *parent_camera = None;
                        node_ids.insert(unit, location);
                    }
                    let (target_node, _) = node_mut(&mut document, active, target)?;
                    let NodeKind::Scope { children, .. } = &mut target_node.data else {
                        return Err(invalid("move target is not a group"));
                    };
                    let at = insertion_index(children, after)?;
                    children.insert(at, unit);
                    node_ids.insert(target, location);
                }
                Edit::SetInstanceDefinition { node, definition } => {
                    let active = active.ok_or_else(|| invalid("no active scene"))?;
                    if document
                        .resources
                        .get(definition)
                        .is_none_or(|resource| resource.kind != ResourceKind::ObjectDefinition)
                    {
                        return Err(invalid("missing object definition"));
                    }
                    let (node_value, location) = node_mut(&mut document, active, *node)?;
                    let NodeKind::Instance {
                        definition: current,
                    } = &mut node_value.data
                    else {
                        return Err(invalid("edited node is not an object instance"));
                    };
                    *current = *definition;
                    node_ids.insert(*node, location);
                }
                Edit::SetParameter {
                    target,
                    name,
                    value_type,
                    value,
                } => {
                    if let Some(value) = value
                        && (value.name != *name || value.value_type != *value_type)
                    {
                        return Err(invalid("parameter key does not match replacement"));
                    }
                    if value.as_ref().is_some_and(|value| value.values.is_empty()) {
                        return Err(invalid("parameter values must not be empty"));
                    }
                    let parameters = match target {
                        ParameterTarget::Node(id) => {
                            let (node, location) = node_mut(&mut document, active, *id)?;
                            node_ids.insert(*id, location);
                            match &mut node.data {
                                NodeKind::Entity { parameters, .. }
                                | NodeKind::Configuration { parameters, .. } => parameters,
                                _ => return Err(invalid("node does not declare parameters")),
                            }
                        }
                        ParameterTarget::Resource(id) => {
                            resource_ids.insert(*id);
                            &mut document
                                .resources
                                .get_mut(id)
                                .ok_or_else(|| invalid("missing parameter resource"))?
                                .parameters
                        }
                    };
                    let matches = parameters
                        .iter()
                        .enumerate()
                        .filter(|(_, p)| p.name == *name)
                        .map(|(i, _)| i)
                        .collect::<Vec<_>>();
                    if matches.len() > 1 {
                        return Err(invalid("ambiguous duplicate parameter declaration"));
                    }
                    if let Some(&index) = matches.first() {
                        if parameters[index].value_type != *value_type {
                            return Err(invalid(
                                "cannot silently change a parameter declaration type",
                            ));
                        }
                        if let Some(value) = value {
                            parameters[index] = value.clone();
                        } else {
                            parameters.remove(index);
                        }
                    } else if let Some(value) = value {
                        parameters.push(value.clone());
                    }
                }
                Edit::SetParameterValues {
                    target,
                    name,
                    offset,
                    values,
                } => {
                    let parameters = match target {
                        ParameterTarget::Node(id) => {
                            let (node, location) = node_mut(&mut document, active, *id)?;
                            node_ids.insert(*id, location);
                            node_parameters_mut(node)?
                        }
                        ParameterTarget::Resource(id) => {
                            resource_ids.insert(*id);
                            &mut document
                                .resources
                                .get_mut(id)
                                .ok_or_else(|| invalid("missing parameter resource"))?
                                .parameters
                        }
                    };
                    let matches = parameters
                        .iter_mut()
                        .filter(|parameter| parameter.name == *name)
                        .collect::<Vec<_>>();
                    if matches.len() != 1 {
                        return Err(invalid("parameter is missing or ambiguous"));
                    }
                    patch_parameter_window(
                        &mut matches.into_iter().next().unwrap().values,
                        *offset,
                        values,
                    )?;
                }
                Edit::SetImplementation {
                    target,
                    implementation,
                } => {
                    if implementation.is_empty() {
                        return Err(invalid("implementation must not be empty"));
                    }
                    let current = match target {
                        ParameterTarget::Node(id) => {
                            let (node, location) = node_mut(&mut document, active, *id)?;
                            node_ids.insert(*id, location);
                            match &mut node.data {
                                NodeKind::Entity { implementation, .. }
                                | NodeKind::Configuration { implementation, .. } => implementation,
                                _ => return Err(invalid("node has no implementation")),
                            }
                        }
                        ParameterTarget::Resource(id) => {
                            resource_ids.insert(*id);
                            let resource = document
                                .resources
                                .get_mut(id)
                                .ok_or_else(|| invalid("missing resource"))?;
                            if resource.kind == ResourceKind::ObjectDefinition {
                                return Err(invalid("object definitions have no implementation"));
                            }
                            &mut resource.implementation
                        }
                    };
                    if current.is_empty() {
                        return Err(invalid(
                            "the cancelling area light has no implementation to change",
                        ));
                    }
                    current.clone_from(implementation);
                }
            }
        }
        document.default_scene = document
            .default_scene
            .filter(|id| document.scenes.contains_key(id));
        node_ids.retain(|id, location| {
            node(&document, *location, *id).is_some_and(|current| {
                node(&self.document, *location, *id).is_some_and(|old| current != old)
            })
        });
        resource_ids.retain(|id| document.resources.get(id) != self.document.resources.get(id));
        let changed_scenes = scene_records
            .into_iter()
            .filter(|id| document.scenes.get(id) != self.document.scenes.get(id))
            .collect::<Vec<_>>();
        let changed_assets = asset_records
            .into_iter()
            .filter(|id| document.assets.get(id) != self.document.assets.get(id))
            .collect::<Vec<_>>();
        folder_records &= document.folders != self.document.folders;
        let default_scene_changed = document.default_scene != self.document.default_scene;
        if node_ids.is_empty()
            && resource_ids.is_empty()
            && changed_scenes.is_empty()
            && changed_assets.is_empty()
            && !folder_records
            && !default_scene_changed
            && created_items.is_empty()
        {
            return Ok(ChangeSet {
                revision: self.revision(),
                nodes: Vec::new(),
                resources: Vec::new(),
                created: Vec::new(),
                created_items: Vec::new(),
                warnings,
            });
        }
        let next = self
            .revision
            .checked_add(1)
            .ok_or_else(|| invalid("project revision overflow"))?;
        for (id, location) in &node_ids {
            let (edited, _) = node_mut(&mut document, active, *id)?;
            edited.edition = bump(&node(&self.document, *location, *id).unwrap().edition)?;
        }
        for id in &resource_ids {
            if let (Some(current), Some(old)) = (
                document.resources.get_mut(id),
                self.document.resources.get(id),
            ) {
                current.edition = bump(&old.edition)?;
            }
        }
        document.default_scene = document
            .default_scene
            .filter(|id| document.scenes.contains_key(id));
        let evaluated = self.check_document(&document)?;
        let delta = Delta {
            nodes: node_ids
                .iter()
                .map(|(id, location)| {
                    (
                        *location,
                        *id,
                        node(&self.document, *location, *id).unwrap().clone(),
                        node(&document, *location, *id).unwrap().clone(),
                    )
                })
                .collect(),
            resources: resource_ids
                .iter()
                .map(|id| {
                    (
                        *id,
                        self.document.resources.get(id).cloned(),
                        document.resources.get(id).cloned(),
                    )
                })
                .collect(),
            scenes: changed_scenes
                .iter()
                .map(|id| {
                    (
                        *id,
                        self.document.scenes.get(id).cloned(),
                        document.scenes.get(id).cloned(),
                    )
                })
                .collect(),
            assets: changed_assets
                .iter()
                .map(|id| {
                    (
                        *id,
                        self.document.assets.get(id).cloned(),
                        document.assets.get(id).cloned(),
                    )
                })
                .collect(),
            folders: folder_records
                .then(|| (self.document.folders.clone(), document.folders.clone())),
            created_nodes: created_nodes
                .into_iter()
                .filter_map(|(location, new_node)| {
                    let updated = node(&document, location, new_node.id)?.clone();
                    Some((location, updated))
                })
                .collect(),
            deleted_nodes: deleted_nodes
                .into_iter()
                .filter(|(location, old_node)| {
                    node(&self.document, *location, old_node.id).is_some()
                })
                .collect(),
            imports: import_records
                .iter()
                .map(|id| {
                    (
                        *id,
                        self.document.imports.get(id).cloned(),
                        document.imports.get(id).cloned(),
                    )
                })
                .collect(),
        };
        let created = delta
            .created_nodes
            .iter()
            .map(|(_, node)| node.id)
            .collect::<Vec<_>>();
        let created_items = created_items.clone();
        self.install(document, next, evaluated);
        self.reconcile_live_payloads(&staged_payloads);
        self.history.record(HistoryEntry::new(
            OperationLabel::of_edits(edits),
            delta,
            staged_payloads,
        ));
        Ok(ChangeSet {
            revision: self.revision(),
            nodes: node_ids.keys().copied().collect(),
            resources: resource_ids.into_iter().collect(),
            created,
            created_items,
            warnings,
        })
    }

    fn restore(
        &self,
        delta: &Delta,
        forward: bool,
    ) -> Result<(ProjectDocument, u64, Option<EvaluatedScene>)> {
        let mut document = (*self.document).clone();
        for (location, id, before, after) in &delta.nodes {
            let owner = match location {
                NodeLocation::Scene(scene) => Some(*scene),
                NodeLocation::Definition => None,
            };
            let (node, _) = node_mut(&mut document, owner, *id)?;
            let source = if forward { after } else { before };
            let edition = bump(&node.edition)?;
            let mut replacement = source.clone();
            replacement.edition = edition;
            *node = replacement;
        }
        for (id, before, after) in &delta.resources {
            match if forward { after } else { before } {
                Some(resource) => {
                    let mut resource = resource.clone();
                    if let Some(current) = document.resources.get(id) {
                        resource.edition = bump(&current.edition)?;
                    }
                    document.resources.insert(*id, resource);
                }
                None => {
                    document.resources.remove(id);
                }
            }
        }
        for (id, before, after) in &delta.scenes {
            match if forward { after } else { before } {
                Some(scene) => {
                    document.scenes.insert(*id, scene.clone());
                }
                None => {
                    document.scenes.remove(id);
                }
            }
        }
        for (id, before, after) in &delta.assets {
            match if forward { after } else { before } {
                Some(asset) => {
                    document.assets.insert(*id, asset.clone());
                }
                None => {
                    document.assets.remove(id);
                }
            }
        }
        for (id, before, after) in &delta.imports {
            match if forward { after } else { before } {
                Some(record) => {
                    document.imports.insert(*id, record.clone());
                }
                None => {
                    document.imports.remove(id);
                }
            }
        }
        if let Some((before, after)) = &delta.folders {
            document.folders = if forward {
                after.clone()
            } else {
                before.clone()
            };
        }
        for (location, created) in &delta.created_nodes {
            match location {
                NodeLocation::Scene(scene) => {
                    let Some(scene) = document.scenes.get_mut(scene) else {
                        if forward {
                            // The same transaction may also remove this entire scene.
                            continue;
                        }
                        return Err(invalid("missing scene for created node"));
                    };
                    let nodes = &mut Arc::make_mut(scene).nodes;
                    if forward {
                        nodes.insert(created.id, created.clone());
                    } else {
                        nodes.remove(&created.id);
                    }
                }
                NodeLocation::Definition => {
                    if forward {
                        document
                            .definition_nodes
                            .insert(created.id, created.clone());
                    } else {
                        document.definition_nodes.remove(&created.id);
                    }
                }
            }
        }
        for (location, deleted) in &delta.deleted_nodes {
            match location {
                NodeLocation::Scene(scene) => {
                    let Some(scene) = document.scenes.get_mut(scene) else {
                        if forward {
                            // Deleting the scene already removes all of its node records.
                            continue;
                        }
                        return Err(invalid("missing scene for deleted node"));
                    };
                    let nodes = &mut Arc::make_mut(scene).nodes;
                    if forward {
                        nodes.remove(&deleted.id);
                    } else {
                        nodes.insert(deleted.id, deleted.clone());
                    }
                }
                NodeLocation::Definition => {
                    if forward {
                        document.definition_nodes.remove(&deleted.id);
                    } else {
                        document
                            .definition_nodes
                            .insert(deleted.id, deleted.clone());
                    }
                }
            }
        }
        document.default_scene = document
            .default_scene
            .filter(|id| document.scenes.contains_key(id));
        let evaluated = self.check_document(&document)?;
        Ok((
            document,
            self.revision
                .checked_add(1)
                .ok_or_else(|| invalid("project revision overflow"))?,
            evaluated,
        ))
    }
    pub fn undo(&mut self, expected: &Revision) -> Result<ChangeSet> {
        self.check(expected)?;
        let entry = self
            .history
            .undo_peek()
            .cloned()
            .ok_or_else(|| invalid("nothing to undo"))?;
        let (document, next, evaluated) = self.restore(&entry.delta, false)?;
        let result = changes(&entry.delta, next, false);
        self.history.shift_to_redo();
        self.install(document, next, evaluated);
        self.reconcile_live_payloads(&entry.payloads);
        Ok(result)
    }
    pub fn redo(&mut self, expected: &Revision) -> Result<ChangeSet> {
        self.check(expected)?;
        let entry = self
            .history
            .redo_peek()
            .cloned()
            .ok_or_else(|| invalid("nothing to redo"))?;
        let (document, next, evaluated) = self.restore(&entry.delta, true)?;
        let result = changes(&entry.delta, next, true);
        self.history.shift_to_undo();
        self.install(document, next, evaluated);
        self.reconcile_live_payloads(&entry.payloads);
        Ok(result)
    }
}
fn node(document: &ProjectDocument, location: NodeLocation, id: NodeId) -> Option<&Node> {
    match location {
        NodeLocation::Scene(scene) => document.scenes.get(&scene)?.nodes.get(&id),
        NodeLocation::Definition => document.definition_nodes.get(&id),
    }
}

fn read_animation_payload(path: &std::path::Path) -> Result<Vec<u8>> {
    use std::io::Read;
    let mut bytes = Vec::new();
    std::fs::File::open(path)?
        .take(MAX_ANIMATION_ASSET_BYTES + 1)
        .read_to_end(&mut bytes)?;
    if bytes.len() as u64 > MAX_ANIMATION_ASSET_BYTES {
        return Err(ProjectError::ResourceLimit(
            "animation payload exceeds 16 MiB".into(),
        ));
    }
    Ok(bytes)
}

fn payload_matches(asset: &Asset, bytes: &[u8]) -> bool {
    asset.size == bytes.len() as u64 && asset.sha256 == format!("{:x}", sha2::Sha256::digest(bytes))
}

fn scene_label(location: &str) -> Result<String> {
    let filename = location
        .rsplit('/')
        .next()
        .ok_or_else(|| invalid("scene location has no filename"))?;
    let label = filename.rsplit_once('.').map_or(filename, |(stem, _)| stem);
    if label.trim().is_empty() {
        return Err(invalid("scene location has an empty filename"));
    }
    Ok(label.to_owned())
}
fn validate_scene_location(location: &str) -> Result<()> {
    if !location.ends_with(".scene") {
        return Err(invalid("scene location must use the .scene extension"));
    }
    Ok(())
}
fn empty_scene(label: String, location: String) -> SceneDocument {
    let world = Node::new(
        "World",
        NodeKind::Scope {
            scope: ScopeKind::World,
            children: Vec::new(),
            owned_object: None,
            parent_camera: None,
        },
    );
    SceneDocument {
        id: SceneId::new(),
        label,
        location,
        options: Vec::new(),
        render_camera: None,
        coordinate_system: CoordinateSystem::default(),
        world: world.id,
        nodes: BTreeMap::from([(world.id, world)]),
    }
}
fn node_parameters_mut(node: &mut Node) -> Result<&mut Vec<Parameter>> {
    match &mut node.data {
        NodeKind::Entity { parameters, .. } | NodeKind::Configuration { parameters, .. } => {
            Ok(parameters)
        }
        _ => Err(invalid("node does not declare parameters")),
    }
}
fn set_asset_param(parameters: &mut [Parameter], name: &str, asset: AssetId) -> Result<()> {
    let matches = parameters
        .iter_mut()
        .filter(|parameter| parameter.name == name)
        .collect::<Vec<_>>();
    if matches.len() != 1 {
        return Err(invalid("asset parameter is missing or ambiguous"));
    }
    match &mut matches.into_iter().next().unwrap().values {
        ParameterValues::Assets(ids) if ids.len() == 1 => ids[0] = asset,
        ParameterValues::Array { asset: current, .. } => *current = asset,
        _ => return Err(invalid("parameter is not a replaceable asset reference")),
    }
    Ok(())
}

fn patch_parameter_window(
    current: &mut ParameterValues,
    offset: usize,
    replacement: &ParameterValues,
) -> Result<()> {
    fn patch<T: Clone>(current: &mut [T], offset: usize, replacement: &[T]) -> Result<()> {
        let end = offset
            .checked_add(replacement.len())
            .ok_or_else(|| invalid("parameter value window overflows"))?;
        if replacement.is_empty() || replacement.len() > 4096 || end > current.len() {
            return Err(invalid(
                "parameter value window is outside the existing array",
            ));
        }
        current[offset..end].clone_from_slice(replacement);
        Ok(())
    }
    match (current, replacement) {
        (ParameterValues::Floats(current), ParameterValues::Floats(replacement)) => {
            patch(current, offset, replacement)
        }
        (ParameterValues::Integers(current), ParameterValues::Integers(replacement)) => {
            patch(current, offset, replacement)
        }
        (ParameterValues::Booleans(current), ParameterValues::Booleans(replacement)) => {
            patch(current, offset, replacement)
        }
        (ParameterValues::Strings(current), ParameterValues::Strings(replacement)) => {
            patch(current, offset, replacement)
        }
        (
            ParameterValues::BuiltinSpectra(current),
            ParameterValues::BuiltinSpectra(replacement),
        ) => patch(current, offset, replacement),
        (ParameterValues::Assets(current), ParameterValues::Assets(replacement)) => {
            patch(current, offset, replacement)
        }
        (ParameterValues::Resources { .. }, _) => {
            Err(invalid("resource lists are not editable as array values"))
        }
        (ParameterValues::Array { .. }, _) => {
            Err(invalid("data asset values require a staged replacement"))
        }
        _ => Err(invalid(
            "replacement values do not match the parameter array type",
        )),
    }
}

fn move_folder(document: &mut ProjectDocument, from: &str, to: &str) -> Result<()> {
    if !document.folders.contains(from) {
        return Err(invalid("source folder does not exist"));
    }
    if to == from || to.starts_with(&format!("{from}/")) {
        return Err(invalid("cannot move a folder into itself"));
    }
    let replace = |path: &str| {
        if path == from {
            to.to_owned()
        } else {
            format!("{to}{}", &path[from.len()..])
        }
    };
    let moved_folders = document
        .folders
        .iter()
        .filter(|path| *path == from || path.starts_with(&format!("{from}/")))
        .cloned()
        .collect::<Vec<_>>();
    if moved_folders.is_empty() {
        return Err(invalid("source folder does not exist"));
    }
    for folder in &moved_folders {
        document.folders.remove(folder);
    }
    for folder in moved_folders {
        document.folders.insert(replace(&folder));
    }
    for scene in document.scenes.values_mut() {
        if scene.location == from || scene.location.starts_with(&format!("{from}/")) {
            let mut moved = scene.as_ref().clone();
            moved.location = replace(&moved.location);
            *scene = Arc::new(moved);
        }
    }
    for resource in document.resources.values_mut() {
        if resource.location == from || resource.location.starts_with(&format!("{from}/")) {
            resource.location = replace(&resource.location);
        }
    }
    for asset in document.assets.values_mut() {
        if asset.location == from || asset.location.starts_with(&format!("{from}/")) {
            asset.location = replace(&asset.location);
        }
    }
    Ok(())
}
fn delete_folder(document: &mut ProjectDocument, path: &str) -> Result<()> {
    if !document.folders.contains(path) {
        return Err(invalid("folder does not exist"));
    }
    let prefix = format!("{path}/");
    if document
        .folders
        .iter()
        .any(|folder| folder.starts_with(&prefix))
        || document
            .scenes
            .values()
            .any(|scene| scene.location.starts_with(&prefix))
        || document
            .resources
            .values()
            .any(|resource| resource.location.starts_with(&prefix))
        || document
            .assets
            .values()
            .any(|asset| asset.location.starts_with(&prefix))
    {
        return Err(invalid("folder is not empty"));
    }
    document.folders.remove(path);
    Ok(())
}
fn remove_definition_subtree(document: &mut ProjectDocument, root: NodeId) -> Vec<Node> {
    let mut stack = vec![root];
    let mut removed = Vec::new();
    while let Some(id) = stack.pop() {
        if let Some(node) = document.definition_nodes.remove(&id) {
            if let NodeKind::Scope { children, .. } = &node.data {
                stack.extend(children);
            }
            removed.push(node);
        }
    }
    removed
}
fn node_mut(
    document: &mut ProjectDocument,
    active: impl Into<Option<SceneId>>,
    id: NodeId,
) -> Result<(&mut Node, NodeLocation)> {
    if let Some(active) = active.into()
        && document
            .scenes
            .get(&active)
            .is_some_and(|scene| scene.nodes.contains_key(&id))
    {
        let scene = Arc::make_mut(
            document
                .scenes
                .get_mut(&active)
                .ok_or_else(|| invalid("missing active scene"))?,
        );
        let node = scene
            .nodes
            .get_mut(&id)
            .ok_or_else(|| invalid("missing edited node"))?;
        return Ok((node, NodeLocation::Scene(active)));
    }
    let node = document
        .definition_nodes
        .get_mut(&id)
        .ok_or_else(|| invalid("missing edited node"))?;
    Ok((node, NodeLocation::Definition))
}
fn nodes_mut(
    document: &mut ProjectDocument,
    location: NodeLocation,
) -> Result<&mut BTreeMap<NodeId, Node>> {
    Ok(match location {
        NodeLocation::Scene(scene) => {
            &mut Arc::make_mut(
                document
                    .scenes
                    .get_mut(&scene)
                    .ok_or_else(|| invalid("missing node scene"))?,
            )
            .nodes
        }
        NodeLocation::Definition => &mut document.definition_nodes,
    })
}
fn insert_node(document: &mut ProjectDocument, location: NodeLocation, node: Node) -> Result<()> {
    nodes_mut(document, location)?.insert(node.id, node);
    Ok(())
}
fn insertion_index(children: &[NodeId], after: Option<NodeId>) -> Result<usize> {
    match after {
        Some(after) => children
            .iter()
            .position(|id| *id == after)
            .map(|index| index + 1)
            .ok_or_else(|| invalid("after node is not a child of the parent")),
        None => Ok(children.len()),
    }
}

/// First scene-order instance of a definition. Instances can be nested in
/// attribute groups, so walk the ordered World tree rather than the node map.
fn first_instance_of_definition(scene: &SceneDocument, definition: ResourceId) -> Option<NodeId> {
    fn visit(scene: &SceneDocument, id: NodeId, definition: ResourceId) -> Option<NodeId> {
        let node = scene.nodes.get(&id)?;
        match &node.data {
            NodeKind::Instance { definition: target } if *target == definition => Some(id),
            NodeKind::Scope { children, .. } => children
                .iter()
                .find_map(|child| visit(scene, *child, definition)),
            _ => None,
        }
    }
    visit(scene, scene.world, definition)
}

fn unique_visible_child_label(
    document: &ProjectDocument,
    location: NodeLocation,
    parent: NodeId,
    label: &str,
) -> Result<String> {
    let parent =
        node(document, location, parent).ok_or_else(|| invalid("missing preset parent"))?;
    let NodeKind::Scope { children, .. } = &parent.data else {
        return Err(invalid("preset parent is not a group"));
    };
    let used = children
        .iter()
        .filter_map(|id| node(document, location, *id))
        .map(|child| match &child.data {
            NodeKind::Scope {
                owned_object: Some(owner),
                ..
            } => node(document, location, *owner).unwrap_or(child),
            _ => child,
        })
        .map(|node| node.label.as_str())
        .collect::<BTreeSet<_>>();
    if !used.contains(label) {
        return Ok(label.to_owned());
    }
    for suffix in 1..=u32::MAX {
        let candidate = format!("{label} ({suffix})");
        if !used.contains(candidate.as_str()) {
            return Ok(candidate);
        }
    }
    Err(invalid("could not allocate a unique node label"))
}

fn visible_unit_label(
    document: &ProjectDocument,
    location: NodeLocation,
    unit: NodeId,
) -> Result<String> {
    let root = node(document, location, unit).ok_or_else(|| invalid("missing edited node"))?;
    if let NodeKind::Scope {
        owned_object: Some(owner),
        ..
    } = &root.data
    {
        return node(document, location, *owner)
            .map(|node| node.label.clone())
            .ok_or_else(|| invalid("missing owned object"));
    }
    Ok(root.label.clone())
}
fn node_value(document: &ProjectDocument, scene: SceneId, id: NodeId) -> Result<&Node> {
    node(document, NodeLocation::Scene(scene), id).ok_or_else(|| invalid("missing edited node"))
}

/// What delete / duplicate / move act on for an object: its dedicated group
/// (an Attribute scope other than World whose only object child it is, the
/// shape a preset or `set_local_binding` makes) or the object itself. Only
/// scene-graph objects under World qualify: groups, shapes, lights and
/// instances, never World, the camera or the Scene root.
fn object_unit(document: &ProjectDocument, scene: SceneId, object: NodeId) -> Result<NodeId> {
    object_unit_at(document, NodeLocation::Scene(scene), object)
}

/// The model node a visible object owns when it has an explicit internal
/// Attribute wrapper. Ordinary one-child Attribute groups remain independent.
fn object_unit_at(
    document: &ProjectDocument,
    location: NodeLocation,
    object: NodeId,
) -> Result<NodeId> {
    let value = node(document, location, object).ok_or_else(|| invalid("missing edited node"))?;
    let movable = matches!(
        &value.data,
        NodeKind::Entity {
            entity: EntityKind::Shape | EntityKind::Light,
            ..
        } | NodeKind::Instance { .. }
            | NodeKind::Scope {
                scope: ScopeKind::Attribute | ScopeKind::Transform,
                ..
            }
    );
    if !movable {
        return Err(invalid(
            "only groups, shapes, lights and instances can be edited",
        ));
    }
    if matches!(
        &value.data,
        NodeKind::Scope {
            owned_object: Some(_),
            ..
        }
    ) {
        return Err(invalid(
            "internal scopes are not visible scene-graph objects",
        ));
    }
    let (parent, _) = find_parent(document, location, object)?;
    let parent_value =
        node(document, location, parent).ok_or_else(|| invalid("missing edited node parent"))?;
    if matches!(
        &parent_value.data,
        NodeKind::Scope {
            scope: ScopeKind::Attribute,
            owned_object: Some(owner),
            ..
        } if *owner == object
    ) {
        return Ok(parent);
    }
    Ok(object)
}

/// Points every link of a copied node at the copies in `ids`. A link to a node
/// that was not copied stays.
fn remap_links(node: &mut Node, ids: &BTreeMap<NodeId, NodeId>) {
    if let NodeKind::Scope {
        children,
        owned_object,
        parent_camera,
        ..
    } = &mut node.data
    {
        for id in children.iter_mut().chain(owned_object).chain(parent_camera) {
            *id = ids.get(id).copied().unwrap_or(*id);
        }
    }
    if let Some(skin) = &mut node.skin {
        for joint in &mut skin.joints {
            if let Some(mapped) = ids.get(joint) {
                *joint = *mapped;
            }
        }
    }
    if let Some(vrm) = &mut node.vrm {
        vrm.remap_nodes(|id| ids.get(id).copied());
    }
}

/// Ids in one scene subtree, root first.
fn subtree_ids(document: &ProjectDocument, scene: SceneId, root: NodeId) -> Result<Vec<NodeId>> {
    let mut ids = Vec::new();
    let mut stack = vec![root];
    while let Some(id) = stack.pop() {
        let value = node_value(document, scene, id)?;
        ids.push(id);
        if let NodeKind::Scope { children, .. } = &value.data {
            stack.extend(children.iter().rev());
        }
    }
    Ok(ids)
}

fn subtree_ids_at(
    document: &ProjectDocument,
    location: NodeLocation,
    root: NodeId,
) -> Result<Vec<NodeId>> {
    let mut ids = Vec::new();
    let mut stack = vec![root];
    while let Some(id) = stack.pop() {
        let value = node(document, location, id).ok_or_else(|| invalid("missing edited node"))?;
        ids.push(id);
        if let NodeKind::Scope { children, .. } = &value.data {
            stack.extend(children.iter().rev());
        }
    }
    Ok(ids)
}

fn copy_subtree_at(
    document: &ProjectDocument,
    location: NodeLocation,
    root: NodeId,
) -> Result<Vec<Node>> {
    let ids = subtree_ids_at(document, location, root)?;
    let fresh = ids
        .iter()
        .map(|id| (*id, NodeId::new()))
        .collect::<BTreeMap<_, _>>();
    copy_subtree_with_map_at(document, location, root, &fresh)
}

/// A copy of one subtree using the caller's id map. The map may cover more
/// than `root` (Unpack copies a whole definition body at once).
fn copy_subtree_with_map_at(
    document: &ProjectDocument,
    location: NodeLocation,
    root: NodeId,
    fresh: &BTreeMap<NodeId, NodeId>,
) -> Result<Vec<Node>> {
    let ids = subtree_ids_at(document, location, root)?;
    ids.iter()
        .map(|id| {
            let mut copy = node(document, location, *id)
                .ok_or_else(|| invalid("missing edited node"))?
                .clone();
            copy.id = *fresh
                .get(id)
                .ok_or_else(|| invalid("missing copied node id"))?;
            copy.edition = Revision::initial();
            remap_links(&mut copy, fresh);
            Ok(copy)
        })
        .collect()
}

fn remove_scene_subtree(
    document: &mut ProjectDocument,
    scene: SceneId,
    root: NodeId,
) -> Result<Vec<Node>> {
    let ids = subtree_ids(document, scene, root)?;
    let nodes = &mut Arc::make_mut(
        document
            .scenes
            .get_mut(&scene)
            .ok_or_else(|| invalid("missing active scene"))?,
    )
    .nodes;
    Ok(ids.iter().filter_map(|id| nodes.remove(id)).collect())
}

/// A copy of one subtree with fresh node ids, root first.
fn copy_scene_subtree(
    document: &ProjectDocument,
    scene: SceneId,
    root: NodeId,
) -> Result<Vec<Node>> {
    let ids = subtree_ids(document, scene, root)?;
    let fresh = ids
        .iter()
        .map(|id| (*id, NodeId::new()))
        .collect::<BTreeMap<_, _>>();
    ids.iter()
        .map(|id| {
            let mut copy = node_value(document, scene, *id)?.clone();
            copy.id = fresh[id];
            copy.edition = Revision::initial();
            remap_links(&mut copy, &fresh);
            Ok(copy)
        })
        .collect()
}

/// The ObjectDefinition scope that holds a definition node (itself for a root).
fn definition_root(document: &ProjectDocument, mut id: NodeId) -> NodeId {
    while let Ok((parent, _)) = find_parent(document, NodeLocation::Definition, id) {
        id = parent;
    }
    id
}
fn find_parent(
    document: &ProjectDocument,
    location: impl Into<NodeLocation>,
    target: NodeId,
) -> Result<(NodeId, usize)> {
    let nodes = match location.into() {
        NodeLocation::Scene(scene) => {
            &document
                .scene(scene)
                .ok_or_else(|| invalid("missing active scene"))?
                .nodes
        }
        NodeLocation::Definition => &document.definition_nodes,
    };
    for node in nodes.values() {
        if let NodeKind::Scope { children, .. } = &node.data
            && let Some(index) = children.iter().position(|id| *id == target)
        {
            return Ok((node.id, index));
        }
    }
    Err(invalid("node has no scene parent"))
}
/// Undo re-inserts a deleted subtree as it was at the start of this apply, so
/// edits earlier in the same transaction roll back with it (a rename, a
/// local binding, a parameter edit). Nodes created inside the transaction
/// never existed before it and are not recorded: their `created_nodes`
/// entries drop out at delta construction.
fn record_deleted_subtree(
    before: &ProjectDocument,
    location: NodeLocation,
    removed: Vec<Node>,
    deleted: &mut Vec<(NodeLocation, Node)>,
) {
    for removed in removed {
        if let Some(pre) = node(before, location, removed.id) {
            deleted.push((location, pre.clone()));
        }
    }
}

/// A scene-graph object: groups, shapes, lights, cameras and
/// instances. State nodes (bindings, transforms) are never objects. This is
/// the one predicate that counts object children.
fn is_object_node(node: &Node) -> bool {
    matches!(
        &node.data,
        NodeKind::Entity {
            entity: EntityKind::Shape | EntityKind::Light | EntityKind::Camera,
            ..
        } | NodeKind::Instance { .. }
            | NodeKind::Scope {
                scope: ScopeKind::Attribute | ScopeKind::Transform,
                ..
            }
    )
}
fn child_index(
    document: &ProjectDocument,
    scene: SceneId,
    parent: NodeId,
    target: NodeId,
) -> Result<usize> {
    let parent = node(document, NodeLocation::Scene(scene), parent)
        .ok_or_else(|| invalid("missing binding group"))?;
    let NodeKind::Scope { children, .. } = &parent.data else {
        return Err(invalid("binding parent is not a group"));
    };
    children
        .iter()
        .position(|id| *id == target)
        .ok_or_else(|| invalid("object is not in its binding group"))
}
fn insert_binding(
    document: &mut ProjectDocument,
    scene: SceneId,
    parent: NodeId,
    object_index: usize,
    operation: StateOperation,
    created: &mut Vec<(NodeLocation, Node)>,
    changed: &mut BTreeMap<NodeId, NodeLocation>,
) -> Result<()> {
    let location = NodeLocation::Scene(scene);
    let (run_start, run) = binding_run(document, scene, parent, object_index)?;
    let kind = operation_kind(&operation);
    let existing = run
        .iter()
        .find(|(_, current_kind)| *current_kind == kind)
        .map(|(id, _)| *id);
    if let Some(id) = existing {
        let (node_value, _) = node_mut(document, scene, id)?;
        let NodeKind::State { operation: current } = &mut node_value.data else {
            unreachable!();
        };
        *current = operation;
        changed.insert(id, location);
        return Ok(());
    }
    let insert_at = match kind {
        0 => run_start,
        1 => run
            .iter()
            .filter(|(_, current_kind)| *current_kind == 0)
            .map(|(id, _)| id)
            .filter_map(|id| {
                let parent_node = node(document, location, parent)?;
                let NodeKind::Scope { children, .. } = &parent_node.data else {
                    return None;
                };
                children
                    .iter()
                    .position(|child| child == id)
                    .map(|index| index + 1)
            })
            .max()
            .unwrap_or(object_index),
        _ => object_index,
    };
    let state = Node::new("Local Binding", NodeKind::State { operation });
    let id = state.id;
    let (group, _) = node_mut(document, scene, parent)?;
    let NodeKind::Scope { children, .. } = &mut group.data else {
        return Err(invalid("binding parent is not a group"));
    };
    children.insert(insert_at, id);
    Arc::make_mut(
        document
            .scenes
            .get_mut(&scene)
            .ok_or_else(|| invalid("missing active scene"))?,
    )
    .nodes
    .insert(id, state.clone());
    created.push((location, state));
    Ok(())
}
/// Delete the binding state of the cleared kind sitting directly before the
/// object in its dedicated group:
/// removing, not rewriting to `Material(Default)` / empty media, so the outer
/// binding applies again and export stays possible. A state of that kind that
/// is not there simply has nothing to do.
///
/// `before` is the document as it was at the start of this apply; Undo
/// re-inserts the state from it, so edits earlier in the same transaction
/// roll back with the removal. A state created earlier in the same apply
/// never existed before it and is not recorded (its `created_nodes` entry is
/// dropped at delta construction).
/// targets so far are shapes; groups take their
/// own "head of group" rules later.
fn require_shape(
    document: &ProjectDocument,
    scene: SceneId,
    object: NodeId,
    message: &'static str,
) -> Result<()> {
    let is_shape = node(document, NodeLocation::Scene(scene), object)
        .map(|node| {
            matches!(
                &node.data,
                NodeKind::Entity {
                    entity: EntityKind::Shape,
                    ..
                }
            )
        })
        .unwrap_or(false)
        && document
            .scene(scene)
            .is_some_and(|scene| scene.nodes.contains_key(&object));
    if !is_shape {
        return Err(invalid(message));
    }
    Ok(())
}

/// Whether `parent` is the object's dedicated group.
fn is_dedicated_group(
    document: &ProjectDocument,
    location: impl Into<NodeLocation>,
    world: NodeId,
    parent: NodeId,
    object: NodeId,
) -> bool {
    let location = location.into();
    parent != world
        && matches!(
                   node(document, location, parent).map(|node| &node.data),
        // The explicit owner relationship distinguishes an
        // internal wrapper from an ordinary one-child Attribute Group.
                   Some(NodeKind::Scope {
                       scope: ScopeKind::Attribute,
                       owned_object: Some(owner),
                       ..
                   }) if *owner == object
               )
}

/// A scope's children, empty for anything else.
fn scope_children(document: &ProjectDocument, location: NodeLocation, id: NodeId) -> &[NodeId] {
    match node(document, location, id).map(|node| &node.data) {
        Some(NodeKind::Scope { children, .. }) => children,
        _ => &[],
    }
}

/// The transform states that make `value` a local transform, labelled like
/// imported directives. An identity local writes nothing — never a reset
/// operation. Re-parenting belongs to import, and older imports are refused
/// before this function runs.
fn local_operations(value: &LocalTransform) -> Result<Vec<(&'static str, TransformOperation)>> {
    let mut operations = Vec::new();
    match value {
        LocalTransform::Matrix(m) => {
            if m.iter().any(|v| !v.is_finite()) {
                return Err(invalid("local matrix is not finite"));
            }
            if *m != crate::math::Mat4::identity().0 {
                operations.push(("ConcatTransform", TransformOperation::Concat(*m)));
            }
        }
        LocalTransform::Trs(trs) => {
            let [x, y, z] = trs.rotation_euler_degrees;
            if trs
                .translation
                .iter()
                .chain([x, y, z].iter())
                .chain(trs.scale.iter())
                .any(|v| !v.is_finite())
            {
                return Err(invalid("local TRS is not finite"));
            }
            if trs.translation != [0.; 3] {
                operations.push(("Translate", TransformOperation::Translate(trs.translation)));
            }
            // `T · Ry · Rx · Rz · S` (transform_trs::compose).
            for (degrees, axis) in [(y, [0., 1., 0.]), (x, [1., 0., 0.]), (z, [0., 0., 1.])] {
                if degrees != 0. {
                    operations.push(("Rotate", TransformOperation::Rotate { degrees, axis }));
                }
            }
            if trs.scale != [1.; 3] {
                operations.push(("Scale", TransformOperation::Scale(trs.scale)));
            }
        }
    }
    Ok(operations)
}

/// The dedicated group, wrapping a lone object on
/// demand. Shared with the import-time `from` fold.
pub(crate) fn ensure_dedicated_group(
    document: &mut ProjectDocument,
    location: impl Into<NodeLocation>,
    world: NodeId,
    object: NodeId,
    changed: &mut BTreeMap<NodeId, NodeLocation>,
    created: &mut Vec<(NodeLocation, Node)>,
) -> Result<NodeId> {
    let location = location.into();
    let (parent, index) = find_parent(document, location, object)?;
    if is_dedicated_group(document, location, world, parent, object) {
        return Ok(parent);
    }
    let label = node(document, location, object)
        .map(|node| node.label.clone())
        .unwrap_or_else(|| "Object".into());
    let wrapper = Node::new(
        label,
        NodeKind::Scope {
            scope: ScopeKind::Attribute,
            children: vec![object],
            owned_object: Some(object),
            parent_camera: None,
        },
    );
    let wrapper_id = wrapper.id;
    let (parent_node, location) = node_mut(document, location.scene(), parent)?;
    let NodeKind::Scope { children, .. } = &mut parent_node.data else {
        return Err(invalid("object parent is not a group"));
    };
    children[index] = wrapper_id;
    changed.insert(parent, location);
    insert_node(document, location, wrapper.clone())?;
    created.push((location, wrapper));
    Ok(wrapper_id)
}

/// Where a new component node goes: the head of the run of area light
/// entities and binding/toggle states immediately before the object.
fn component_run_start(
    document: &ProjectDocument,
    scene: SceneId,
    group: NodeId,
    object_index: usize,
) -> usize {
    let location = NodeLocation::Scene(scene);
    let mut start = object_index;
    while start > 0 {
        let keeps = node(document, location, group)
            .map(|group| &group.data)
            .and_then(|data| match data {
                NodeKind::Scope { children, .. } => Some(children[start - 1]),
                _ => None,
            })
            .and_then(|child| node(document, location, child))
            .map(|child| match &child.data {
                NodeKind::State { operation } => matches!(
                    operation,
                    StateOperation::Material(_)
                        | StateOperation::Medium { .. }
                        | StateOperation::ReverseOrientation
                ),
                NodeKind::Entity {
                    entity: EntityKind::AreaLight,
                    ..
                } => true,
                _ => false,
            })
            .unwrap_or(false);
        if keeps {
            start -= 1;
        } else {
            break;
        }
    }
    start
}

/// The reverse-orientation toggles in the run immediately before the
/// object: they belong to the object only via its dedicated group.
fn run_toggles(
    document: &ProjectDocument,
    scene: SceneId,
    group: NodeId,
    object_index: usize,
) -> Vec<NodeId> {
    let location = NodeLocation::Scene(scene);
    let Some(group) = node(document, location, group) else {
        return Vec::new();
    };
    let NodeKind::Scope { children, .. } = &group.data else {
        return Vec::new();
    };
    children[component_run_start(document, scene, group.id, object_index)..object_index]
        .iter()
        .filter(|child| {
            matches!(
                node(document, location, **child).map(|node| &node.data),
                Some(NodeKind::State {
                    operation: StateOperation::ReverseOrientation,
                    ..
                })
            )
        })
        .copied()
        .collect()
}

/// Put one freshly built node at `index` in a scene group's children,
/// recording it for undo and change reporting. Shared with the
/// import-time `from` fold.
pub(crate) fn insert_child_node(
    document: &mut ProjectDocument,
    location: impl Into<NodeLocation>,
    group: NodeId,
    index: usize,
    node: Node,
    created: &mut Vec<(NodeLocation, Node)>,
    changed: &mut BTreeMap<NodeId, NodeLocation>,
) -> Result<()> {
    let location = location.into();
    let id = node.id;
    let (group_node, _) = node_mut(document, location.scene(), group)?;
    let NodeKind::Scope { children, .. } = &mut group_node.data else {
        return Err(invalid("component parent is not a group"));
    };
    children.insert(index, id);
    insert_node(document, location, node.clone())?;
    created.push((location, node));
    changed.insert(group, location);
    Ok(())
}

/// Drop one node from a scene group's children and the node table,
/// recording the pre-edit content for undo.
fn remove_child_node(
    document: &mut ProjectDocument,
    location: impl Into<NodeLocation>,
    group: NodeId,
    id: NodeId,
    before: &ProjectDocument,
    changed: &mut BTreeMap<NodeId, NodeLocation>,
    deleted: &mut Vec<(NodeLocation, Node)>,
) -> Result<()> {
    let location = location.into();
    nodes_mut(document, location)?
        .remove(&id)
        .ok_or_else(|| invalid("missing removed component node"))?;
    let (group_node, _) = node_mut(document, location.scene(), group)?;
    let NodeKind::Scope { children, .. } = &mut group_node.data else {
        return Ok(());
    };
    children.retain(|child| *child != id);
    changed.insert(group, location);
    if let Some(removed) = node(before, location, id) {
        deleted.push((location, removed.clone()));
    }
    Ok(())
}

/// the node as a group component target — an Attribute scope except
/// the World. `None` for shapes, cameras, and everything else.
fn attribute_group(
    document: &ProjectDocument,
    scene: SceneId,
    world: NodeId,
    id: NodeId,
) -> Option<NodeId> {
    (id != world
        && matches!(
            node(document, NodeLocation::Scene(scene), id).map(|node| &node.data),
            Some(NodeKind::Scope {
                scope: ScopeKind::Attribute,
                ..
            })
        ))
    .then_some(id)
}

/// The component nodes leading a group's children: states and
/// area light entities before the group's first other content.
fn group_head_ids(
    document: &ProjectDocument,
    scene: SceneId,
    group: NodeId,
) -> (Vec<NodeId>, usize) {
    let location = NodeLocation::Scene(scene);
    let Some(group) = node(document, location, group) else {
        return (Vec::new(), 0);
    };
    let NodeKind::Scope { children, .. } = &group.data else {
        return (Vec::new(), 0);
    };
    let mut end = 0;
    while end < children.len() {
        let keeps = node(document, location, children[end])
            .map(|child| match &child.data {
                NodeKind::State { operation } => matches!(
                    operation,
                    StateOperation::Material(_)
                        | StateOperation::Medium { .. }
                        | StateOperation::ReverseOrientation
                ),
                NodeKind::Entity {
                    entity: EntityKind::AreaLight,
                    ..
                } => true,
                _ => false,
            })
            .unwrap_or(false);
        if keeps {
            end += 1;
        } else {
            break;
        }
    }
    (children[..end].to_vec(), end)
}

/// The area light entities in the leading run of a group's children.
fn group_head_area_lights(
    document: &ProjectDocument,
    scene: SceneId,
    group: NodeId,
) -> Vec<NodeId> {
    group_head_ids(document, scene, group)
        .0
        .iter()
        .filter(|child| {
            matches!(
                node(document, NodeLocation::Scene(scene), **child).map(|node| &node.data),
                Some(NodeKind::Entity {
                    entity: EntityKind::AreaLight,
                    ..
                })
            )
        })
        .copied()
        .collect()
}

/// Where in the leading run a binding state goes: after the area light
/// entity for materials, after it and any material state for media.
fn group_head_insert_at(
    document: &ProjectDocument,
    scene: SceneId,
    group: NodeId,
    kind: u8,
) -> usize {
    let (head, _) = group_head_ids(document, scene, group);
    let is_area_light = |id: &NodeId| {
        matches!(
            node(document, NodeLocation::Scene(scene), *id).map(|node| &node.data),
            Some(NodeKind::Entity {
                entity: EntityKind::AreaLight,
                ..
            })
        )
    };
    let is_material = |id: &NodeId| {
        matches!(
            node(document, NodeLocation::Scene(scene), *id).map(|node| &node.data),
            Some(NodeKind::State {
                operation: StateOperation::Material(_),
                ..
            })
        )
    };
    match kind {
        0 => head
            .iter()
            .rposition(&is_area_light)
            .map(|index| index + 1)
            .unwrap_or(0),
        1 => head
            .iter()
            .rposition(|id| is_area_light(id) || is_material(id))
            .map(|index| index + 1)
            .unwrap_or(0),
        _ => head.len(),
    }
}

/// A group's binding state: rewrite the existing one or insert one at the
/// group's head (never a wrapper for a group target).
fn set_group_head_state(
    document: &mut ProjectDocument,
    scene: SceneId,
    group: NodeId,
    operation: StateOperation,
    created: &mut Vec<(NodeLocation, Node)>,
    changed: &mut BTreeMap<NodeId, NodeLocation>,
) -> Result<()> {
    let location = NodeLocation::Scene(scene);
    let kind = operation_kind(&operation);
    if let Some(id) = group_head_ids(document, scene, group)
        .0
        .iter()
        .copied()
        .find(|child| {
            let _ = child;
            matches!(
                node(document, location, *child).map(|node| &node.data),
                Some(NodeKind::State { operation: current, .. }) if operation_kind(current) == kind
            )
        })
    {
        let (state, _) = node_mut(document, scene, id)?;
        state.data = NodeKind::State { operation };
        changed.insert(id, location);
        return Ok(());
    }
    let insert_at = group_head_insert_at(document, scene, group, kind);
    let state = Node::new("Group Binding", NodeKind::State { operation });
    insert_child_node(document, scene, group, insert_at, state, created, changed)
}

/// Drop a binding state from a group's leading run (if the head holds one).
fn remove_group_head_state(
    document: &mut ProjectDocument,
    scene: SceneId,
    group: NodeId,
    operation: &StateOperation,
    before: &ProjectDocument,
    changed: &mut BTreeMap<NodeId, NodeLocation>,
    deleted: &mut Vec<(NodeLocation, Node)>,
) -> Result<()> {
    let location = NodeLocation::Scene(scene);
    let kind = operation_kind(operation);
    let Some(id) = group_head_ids(document, scene, group)
        .0
        .iter()
        .copied()
        .find(|child| {
            matches!(
                node(document, location, *child).map(|node| &node.data),
                Some(NodeKind::State { operation: current, .. }) if operation_kind(current) == kind
            )
        })
    else {
        return Ok(());
    };
    remove_child_node(document, scene, group, id, before, changed, deleted)
}

/// A group's area light: rewrite the leading entity, or lead with a new one.
fn set_group_head_area_light(
    document: &mut ProjectDocument,
    scene: SceneId,
    group: NodeId,
    content: &AreaLightContent,
    created: &mut Vec<(NodeLocation, Node)>,
    changed: &mut BTreeMap<NodeId, NodeLocation>,
) -> Result<()> {
    if let Some(id) = group_head_area_lights(document, scene, group).pop() {
        let (entity, _) = node_mut(document, scene, id)?;
        entity.data = NodeKind::Entity {
            entity: EntityKind::AreaLight,
            implementation: content.implementation.clone(),
            parameters: content.parameters.clone(),
            pose: None,
        };
        changed.insert(id, NodeLocation::Scene(scene));
        return Ok(());
    }
    let entity = Node::new(
        "Group Area Light",
        NodeKind::Entity {
            entity: EntityKind::AreaLight,
            implementation: content.implementation.clone(),
            parameters: content.parameters.clone(),
            pose: None,
        },
    );
    insert_child_node(document, scene, group, 0, entity, created, changed)
}

/// Drop a group's leading area light; cancel an inherited one explicitly so
/// the group's descendants go light-less while the siblings outside keep
/// theirs.
fn remove_group_head_area_light(
    document: &mut ProjectDocument,
    scene: SceneId,
    group: NodeId,
    before: &ProjectDocument,
    changed: &mut BTreeMap<NodeId, NodeLocation>,
    deleted: &mut Vec<(NodeLocation, Node)>,
    created: &mut Vec<(NodeLocation, Node)>,
) -> Result<()> {
    if let Some(id) = group_head_area_lights(document, scene, group).pop() {
        return remove_child_node(document, scene, group, id, before, changed, deleted);
    }
    // Nothing of its own: an effective light from an outer scope takes an
    // explicit cancellation at the head.
    let effective = {
        let view = document.scene_view(scene)?;
        let evaluated = crate::evaluate(&view)?;
        let first =
            node(document, NodeLocation::Scene(scene), group).and_then(|group| match &group.data {
                NodeKind::Scope { children, .. } => children.first().copied(),
                _ => None,
            });
        first
            .and_then(|first| evaluated.nodes.get(&first))
            .and_then(|state| state.area_light)
    };
    if effective.is_none() {
        return Ok(()); // nothing to cancel either
    }
    let cancel = Node::new(
        "No Area Light",
        NodeKind::Entity {
            entity: EntityKind::AreaLight,
            implementation: String::new(),
            parameters: Vec::new(),
            pose: None,
        },
    );
    // The cancel node must land in the delta's created set, or undo leaves
    // it as an unreachable scene node and validation fails the session.
    insert_child_node(document, scene, group, 0, cancel, created, changed)
}

/// A camera's medium: the state sits in the options list right before the
/// camera. Clearing removes that state; setting rewrites it in place or
/// inserts it.
// The document edit names its scene, camera, binding and edition fields one by one.
#[allow(clippy::too_many_arguments)]
fn set_camera_medium(
    document: &mut ProjectDocument,
    scene: SceneId,
    camera: NodeId,
    operation: StateOperation,
    before: &ProjectDocument,
    created: &mut Vec<(NodeLocation, Node)>,
    changed: &mut BTreeMap<NodeId, NodeLocation>,
    deleted: &mut Vec<(NodeLocation, Node)>,
) -> Result<()> {
    let location = NodeLocation::Scene(scene);
    let is_clear = matches!(
        operation,
        StateOperation::Medium {
            inside: None,
            outside: None,
        }
    );
    let (existing, camera_index) = {
        let scene_document = document
            .scenes
            .get(&scene)
            .ok_or_else(|| invalid("missing active scene"))?;
        let options = &scene_document.options;
        let Some(index) = options.iter().position(|id| *id == camera) else {
            return Err(invalid("missing camera in the options list"));
        };
        let existing = index
            .checked_sub(1)
            .and_then(|previous| options.get(previous).copied())
            .filter(|id| {
                matches!(
                    node(document, location, *id).map(|node| &node.data),
                    Some(NodeKind::State {
                        operation: StateOperation::Medium { .. },
                    })
                )
            });
        (existing, index)
    };
    if let Some(id) = existing {
        if is_clear {
            let scene_document = Arc::make_mut(
                document
                    .scenes
                    .get_mut(&scene)
                    .ok_or_else(|| invalid("missing active scene"))?,
            );
            scene_document.options.remove(camera_index - 1);
            scene_document
                .nodes
                .remove(&id)
                .ok_or_else(|| invalid("missing cleared camera medium"))?;
            if let Some(state) = node(before, location, id) {
                deleted.push((location, state.clone()));
            }
            return Ok(());
        }
        let (state, _) = node_mut(document, scene, id)?;
        state.data = NodeKind::State { operation };
        changed.insert(id, location);
        return Ok(());
    }
    if is_clear {
        return Ok(()); // nothing bound to clear
    }
    let state = Node::new("Camera Medium", NodeKind::State { operation });
    let id = state.id;
    Arc::make_mut(
        document
            .scenes
            .get_mut(&scene)
            .ok_or_else(|| invalid("missing active scene"))?,
    )
    .options
    .insert(camera_index, id);
    created.push((location, state.clone()));
    insert_node(document, location, state)?;
    Ok(())
}

/// The area light entities in the run immediately before the object (the
/// slot list; the last one sits closest to the object).
fn run_area_lights(
    document: &ProjectDocument,
    scene: SceneId,
    parent: NodeId,
    object_index: usize,
) -> Vec<NodeId> {
    let location = NodeLocation::Scene(scene);
    let run_start = component_run_start(document, scene, parent, object_index);
    node(document, location, parent)
        .and_then(|parent| match &parent.data {
            NodeKind::Scope { children, .. } => Some(children[run_start..object_index].to_vec()),
            _ => None,
        })
        .unwrap_or_default()
        .iter()
        .copied()
        .filter(|child| {
            matches!(
                node(document, location, *child).map(|node| &node.data),
                Some(NodeKind::Entity {
                    entity: EntityKind::AreaLight,
                    ..
                })
            )
        })
        .collect()
}

// The document edit names its scene, parent, binding and edition fields one by one.
#[allow(clippy::too_many_arguments)]
fn remove_adjacent_binding(
    document: &mut ProjectDocument,
    scene: SceneId,
    parent: NodeId,
    object: NodeId,
    operation: &StateOperation,
    before: &ProjectDocument,
    changed: &mut BTreeMap<NodeId, NodeLocation>,
    deleted: &mut Vec<(NodeLocation, Node)>,
) -> Result<()> {
    let location = NodeLocation::Scene(scene);
    let object_index = child_index(document, scene, parent, object)?;
    let Some(id) = binding_run(document, scene, parent, object_index)
        .ok()
        .and_then(|(_, run)| {
            run.into_iter()
                .find(|(_, kind)| *kind == operation_kind(operation))
                .map(|(id, _)| id)
        })
    else {
        return Ok(());
    };
    Arc::make_mut(
        document
            .scenes
            .get_mut(&scene)
            .ok_or_else(|| invalid("missing active scene"))?,
    )
    .nodes
    .remove(&id)
    .ok_or_else(|| invalid("missing cleared binding state"))?;
    let (group, _) = node_mut(document, scene, parent)?;
    let NodeKind::Scope { children, .. } = &mut group.data else {
        return Ok(());
    };
    children.retain(|child| *child != id);
    changed.insert(parent, location);
    if let Some(state) = node(before, location, id) {
        deleted.push((location, state.clone()));
    }
    Ok(())
}

/// Move the object back where its dedicated group sits and delete the group
/// once clearing has left the group holding nothing but the object
///. Groups that keep transforms or other
/// content — transforms, an AreaLight entity, other states — still
/// hold more children and stay. The group is recorded as it was at the start
/// of this apply, so both the removals above and the unwrap restore together
/// as one undo step; a group created earlier in the same apply is not
/// recorded (undo reverts the whole transaction anyway).
fn unwrap_emptied_group(
    document: &mut ProjectDocument,
    location: impl Into<NodeLocation>,
    parent: NodeId,
    object: NodeId,
    before: &ProjectDocument,
    changed: &mut BTreeMap<NodeId, NodeLocation>,
    deleted: &mut Vec<(NodeLocation, Node)>,
) -> Result<()> {
    let location = location.into();
    let children_empty = node(document, location, parent).is_some_and(|group| {
        matches!(
                   &group.data,
                   NodeKind::Scope {
                       children,
                       owned_object: Some(owner),
        // The wrapper is the camera attachment; it stays.
                       parent_camera: None,
                       ..
                   } if children.len() == 1 && children[0] == object && *owner == object
               )
    });
    if !children_empty {
        return Ok(());
    }
    let (grandparent, index) = find_parent(document, location, parent)?;
    let (grandparent_node, _) = node_mut(document, location.scene(), grandparent)?;
    let NodeKind::Scope { children, .. } = &mut grandparent_node.data else {
        return Err(invalid("object parent is not a group"));
    };
    children[index] = object;
    changed.insert(grandparent, location);
    nodes_mut(document, location)?
        .remove(&parent)
        .ok_or_else(|| invalid("missing cleared binding group"))?;
    if let Some(group) = node(before, location, parent) {
        deleted.push((location, group.clone()));
    }
    Ok(())
}
fn binding_run(
    document: &ProjectDocument,
    scene: SceneId,
    parent: NodeId,
    object_index: usize,
) -> Result<(usize, Vec<(NodeId, u8)>)> {
    let location = NodeLocation::Scene(scene);
    let parent =
        node(document, location, parent).ok_or_else(|| invalid("missing binding group"))?;
    let NodeKind::Scope { children, .. } = &parent.data else {
        return Err(invalid("binding parent is not a group"));
    };
    let mut start = object_index;
    let mut run = Vec::new();
    while start > 0 {
        let id = children[start - 1];
        let kind = node(document, location, id).and_then(|node| match &node.data {
            NodeKind::State { operation } => Some(operation_kind(operation)),
            _ => None,
        });
        let Some(kind @ (0 | 1)) = kind else { break };
        start -= 1;
        run.push((id, kind));
    }
    Ok((start, run))
}
fn operation_kind(operation: &StateOperation) -> u8 {
    match operation {
        StateOperation::Material(_) => 0,
        StateOperation::Medium { .. } => 1,
        _ => 2,
    }
}
fn node_key_target(document: &ProjectDocument, scene_id: SceneId, binding: &str) -> Result<NodeId> {
    let view = document.scene_view(Some(scene_id))?;
    let matching =
        crate::animation_evaluation::matching_animators_from_scene(view.scene, document, binding);
    let [target] = matching.as_slice() else {
        return Err(invalid(if matching.is_empty() {
            "binding does not resolve to an Animator"
        } else {
            "binding resolves to more than one node"
        }));
    };
    let node = view
        .scene
        .nodes
        .get(target)
        .ok_or_else(|| invalid("keyed node is missing"))?;
    if node
        .animator
        .as_ref()
        .is_none_or(|animator| animator.binding != binding)
    {
        return Err(invalid(
            "binding does not resolve to a node with its own Animator",
        ));
    }
    Ok(*target)
}

#[derive(Clone, Copy)]
struct NodeKeyValues {
    translation: [f64; 3],
    rotation: [f64; 4],
    scale: [f64; 3],
    fov: Option<f64>,
}

impl NodeKeyValues {
    fn properties(self) -> &'static [AnimationProperty] {
        const TRS: &[AnimationProperty] = &[
            AnimationProperty::Translation,
            AnimationProperty::Rotation,
            AnimationProperty::Scale,
        ];
        const TRS_FOV: &[AnimationProperty] = &[
            AnimationProperty::Translation,
            AnimationProperty::Rotation,
            AnimationProperty::Scale,
            AnimationProperty::Fov,
        ];
        if self.fov.is_some() { TRS_FOV } else { TRS }
    }
}

fn node_key_values(
    document: &ProjectDocument,
    scene_id: SceneId,
    target: NodeId,
    binding: &str,
) -> Result<NodeKeyValues> {
    let view = document.scene_view(Some(scene_id))?;
    let node = view
        .scene
        .nodes
        .get(&target)
        .ok_or_else(|| invalid("keyed node is missing"))?;
    let fov = match &node.data {
        NodeKind::Entity {
            entity: EntityKind::Camera,
            implementation,
            parameters,
            ..
        } => {
            if implementation != "perspective" {
                return Err(invalid("camera fov keys need a perspective camera"));
            }
            let fov = crate::animation_evaluation::camera_fov(implementation, parameters, None);
            if !fov.is_finite() || fov <= 0.0 || fov >= 180.0 {
                return Err(invalid(
                    "camera fov must be finite and between 0 and 180 degrees",
                ));
            }
            Some(fov)
        }
        _ => None,
    };
    let evaluated = crate::evaluate(&view)?;
    let trs = crate::animation_evaluation::key_base_trs(&view, &evaluated, target, binding)
        .map_err(invalid)?;
    Ok(NodeKeyValues {
        translation: trs.translation,
        rotation: trs.rotation,
        scale: trs.scale,
        fov,
    })
}

fn checked_key_time(time: f64) -> Result<f64> {
    if !time.is_finite() || time < 0.0 {
        return Err(invalid("key time must be finite and nonnegative"));
    }
    Ok(time)
}

/// The track a clip dropped without a binding goes to: the binding it was
/// made for, else its file name.
fn default_clip_binding(
    document: &ProjectDocument,
    clips: &BTreeMap<AssetId, AnimationClip>,
    clip: AssetId,
) -> Result<String> {
    let value = clips
        .get(&clip)
        .ok_or_else(|| invalid("timeline references a missing clip"))?;
    if let Some(binding) = value
        .default_binding
        .as_deref()
        .map(str::trim)
        .filter(|binding| !binding.is_empty())
    {
        return Ok(binding.to_owned());
    }
    let location = &document
        .assets
        .get(&clip)
        .ok_or_else(|| invalid("timeline references a missing clip"))?
        .location;
    let file = location.rsplit('/').next().unwrap_or(location);
    let stem = file.rsplit_once('.').map_or(file, |(stem, _)| stem).trim();
    Ok(if stem.is_empty() { "Track" } else { stem }.to_owned())
}

fn snap_key_time(time: f64, fps: u32) -> Result<f64> {
    let time = checked_key_time(time)?;
    let fps = f64::from(fps.max(1));
    let snapped = (time * fps).round() / fps;
    if !snapped.is_finite() {
        return Err(invalid("key time must be finite"));
    }
    Ok(snapped)
}

fn key_clip_time(placement: &AnimationPlacement, timeline_time: f64) -> f64 {
    placement.source_start_seconds + (timeline_time - placement.start_seconds)
}

fn is_key_property(property: AnimationProperty) -> bool {
    matches!(
        property,
        AnimationProperty::Translation
            | AnimationProperty::Rotation
            | AnimationProperty::Scale
            | AnimationProperty::Fov
            | AnimationProperty::Expression
            | AnimationProperty::Active
    )
}

fn upsert_key(clip: &mut AnimationClip, property: AnimationProperty, time: f64, value: Vec<f64>) {
    let channel = match clip
        .channels
        .iter_mut()
        .find(|channel| channel.target_path.is_empty() && channel.property == property)
    {
        Some(channel) => channel,
        None => {
            clip.channels.push(AnimationChannel {
                target_path: Vec::new(),
                property,
                expression: None,
                interpolation: AnimationInterpolation::Linear,
                keys: Vec::new(),
            });
            clip.channels.last_mut().expect("just pushed")
        }
    };
    if let Some(existing) = channel
        .keys
        .iter_mut()
        .find(|key| (key.time_seconds - time).abs() < 1e-9)
    {
        existing.value = value;
        existing.in_tangent = None;
        existing.out_tangent = None;
        return;
    }
    let at = channel.keys.partition_point(|key| key.time_seconds < time);
    channel.keys.insert(
        at,
        AnimationKey {
            time_seconds: time,
            value,
            in_tangent: None,
            out_tangent: None,
        },
    );
}

fn set_node_keys(clip: &mut AnimationClip, time: f64, values: NodeKeyValues) {
    upsert_key(
        clip,
        AnimationProperty::Translation,
        time,
        values.translation.to_vec(),
    );
    upsert_key(
        clip,
        AnimationProperty::Rotation,
        time,
        values.rotation.to_vec(),
    );
    upsert_key(clip, AnimationProperty::Scale, time, values.scale.to_vec());
    if let Some(fov) = values.fov {
        upsert_key(clip, AnimationProperty::Fov, time, vec![fov]);
    }
}

fn set_active_key(clip: &mut AnimationClip, time: f64, active: bool) {
    let value = vec![if active { 1.0 } else { 0.0 }];
    let channel = match clip.channels.iter_mut().find(|channel| {
        channel.target_path.is_empty() && channel.property == AnimationProperty::Active
    }) {
        Some(channel) => channel,
        None => {
            clip.channels.push(AnimationChannel {
                target_path: Vec::new(),
                property: AnimationProperty::Active,
                expression: None,
                interpolation: AnimationInterpolation::Step,
                keys: Vec::new(),
            });
            clip.channels.last_mut().expect("just pushed")
        }
    };
    match channel
        .keys
        .iter_mut()
        .find(|key| (key.time_seconds - time).abs() < 1e-9)
    {
        Some(key) => key.value = value,
        None => {
            let index = channel.keys.partition_point(|key| key.time_seconds < time);
            channel.keys.insert(
                index,
                AnimationKey {
                    time_seconds: time,
                    value,
                    in_tangent: None,
                    out_tangent: None,
                },
            );
        }
    }
}

fn set_expression_key(clip: &mut AnimationClip, expression: &str, time: f64, value: f32) {
    let channel = match clip.channels.iter_mut().find(|channel| {
        channel.target_path.is_empty()
            && channel.property == AnimationProperty::Expression
            && channel.expression.as_deref() == Some(expression)
    }) {
        Some(channel) => channel,
        None => {
            clip.channels.push(AnimationChannel {
                target_path: Vec::new(),
                property: AnimationProperty::Expression,
                expression: Some(expression.to_owned()),
                interpolation: AnimationInterpolation::Linear,
                keys: Vec::new(),
            });
            clip.channels.last_mut().expect("just pushed")
        }
    };
    if let Some(key) = channel
        .keys
        .iter_mut()
        .find(|key| (key.time_seconds - time).abs() < 1e-9)
    {
        key.value = vec![f64::from(value)];
        key.in_tangent = None;
        key.out_tangent = None;
    } else {
        let index = channel.keys.partition_point(|key| key.time_seconds < time);
        channel.keys.insert(
            index,
            AnimationKey {
                time_seconds: time,
                value: vec![f64::from(value)],
                in_tangent: None,
                out_tangent: None,
            },
        );
    }
}

/// The key nearest `time`, if one lies within half a frame.
fn existing_key_time(clip: &AnimationClip, time: f64, fps: u32) -> Option<f64> {
    let tolerance = 0.5 / f64::from(fps.max(1)) + 1e-9;
    clip.channels
        .iter()
        .filter(|channel| channel.target_path.is_empty() && is_key_property(channel.property))
        .flat_map(|channel| channel.keys.iter().map(|key| key.time_seconds))
        .filter(|key| (key - time).abs() <= tolerance)
        .min_by(|a, b| (a - time).abs().total_cmp(&(b - time).abs()))
}

fn has_key(clip: &AnimationClip, time: f64) -> bool {
    clip.channels.iter().any(|channel| {
        channel.target_path.is_empty()
            && is_key_property(channel.property)
            && channel
                .keys
                .iter()
                .any(|key| (key.time_seconds - time).abs() < 1e-9)
    })
}

fn remove_keys(clip: &mut AnimationClip, time: f64) -> bool {
    let mut changed = false;
    for channel in &mut clip.channels {
        if channel.target_path.is_empty() && is_key_property(channel.property) {
            let before = channel.keys.len();
            channel
                .keys
                .retain(|key| (key.time_seconds - time).abs() >= 1e-9);
            changed |= channel.keys.len() != before;
        }
    }
    if changed {
        clip.channels.retain(|channel| !channel.keys.is_empty());
    }
    changed
}

fn move_keys(clip: &mut AnimationClip, from: f64, to: f64) {
    for channel in &mut clip.channels {
        if !channel.target_path.is_empty() || !is_key_property(channel.property) {
            continue;
        }
        let Some(index) = channel
            .keys
            .iter()
            .position(|key| (key.time_seconds - from).abs() < 1e-9)
        else {
            continue;
        };
        let mut key = channel.keys.remove(index);
        key.time_seconds = to;
        let at = channel
            .keys
            .partition_point(|candidate| candidate.time_seconds < to);
        channel.keys.insert(at, key);
    }
}

/// The held placement showing its last value at `time`: the latest one
/// started before it, past its end, with no other placement started since.
fn held_placement_at(placements: &[AnimationPlacement], time: f64) -> Option<usize> {
    let (index, latest) = placements
        .iter()
        .enumerate()
        .filter(|(_, placement)| placement.start_seconds <= time)
        .max_by(|a, b| a.1.start_seconds.total_cmp(&b.1.start_seconds))?;
    latest.hold.then_some(index)
}

fn extend_key_clip(
    clip: &mut AnimationClip,
    placement: &mut AnimationPlacement,
    timeline_duration: &mut f64,
    clip_time: f64,
    fps: u32,
) {
    let frame = 1.0 / f64::from(fps.max(1));
    if clip_time + frame > clip.duration_seconds {
        clip.duration_seconds = clip_time + frame;
    }
    let needed = clip_time + frame - placement.source_start_seconds;
    if needed > placement.duration_seconds {
        placement.duration_seconds = needed;
    }
    let end = placement.start_seconds + placement.duration_seconds;
    // An empty timeline gets room for more keys instead of a single frame.
    let floor = if *timeline_duration > 0.0 {
        *timeline_duration
    } else {
        EMPTY_TIMELINE_KEY_SECONDS
    };
    *timeline_duration = floor.max(end);
}

/// The length an empty timeline gets from its first key.
const EMPTY_TIMELINE_KEY_SECONDS: f64 = 5.0;

fn changes(delta: &Delta, revision: u64, forward: bool) -> ChangeSet {
    ChangeSet {
        revision: Revision::from_u64(revision),
        nodes: delta.nodes.iter().map(|(_, id, _, _)| *id).collect(),
        resources: delta.resources.iter().map(|(id, _, _)| *id).collect(),
        created: if forward {
            delta
                .created_nodes
                .iter()
                .map(|(_, node)| node.id)
                .collect()
        } else {
            delta
                .deleted_nodes
                .iter()
                .map(|(_, node)| node.id)
                .collect()
        },
        created_items: delta
            .scenes
            .iter()
            .filter_map(|(id, before, after)| {
                let (source, target) = if forward {
                    (before, after)
                } else {
                    (after, before)
                };
                (source.is_none() && target.is_some()).then_some(ItemId::Scene(*id))
            })
            .chain(delta.resources.iter().filter_map(|(id, before, after)| {
                let (source, target) = if forward {
                    (before, after)
                } else {
                    (after, before)
                };
                (source.is_none() && target.is_some()).then_some(ItemId::Resource(*id))
            }))
            .chain(delta.assets.iter().filter_map(|(id, before, after)| {
                let (source, target) = if forward {
                    (before, after)
                } else {
                    (after, before)
                };
                (source.is_none() && target.is_some()).then_some(ItemId::Asset(*id))
            }))
            .collect(),
        warnings: Vec::new(),
    }
}
fn bump(revision: &Revision) -> Result<Revision> {
    crate::validation::revision(revision)?
        .checked_add(1)
        .map(Revision::from_u64)
        .ok_or_else(|| invalid("record edition overflow"))
}

/// Payloads the session rewrites itself: their staged bytes win over the
/// saved file until the next save.
fn session_edited(asset: &Asset) -> bool {
    asset.media_type == TIMELINE_MEDIA_TYPE || asset.media_type == CLIP_MEDIA_TYPE
}
