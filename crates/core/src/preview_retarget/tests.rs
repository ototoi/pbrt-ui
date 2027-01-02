use super::*;
use project::{Edit, ProjectSession, ProjectStore, StateOperation, TransformOperation};
use scene_parse::{GeometryCache, ParseOptions, ResolvedPreview, resolve_preview};

const SCENE: &str = r#"
LookAt 0 0 5  0 0 0  0 1 0
Camera "perspective" "float fov" [45]
Film "rgb" "integer xresolution" [16] "integer yresolution" [16]
WorldBegin
AttributeBegin
Rotate 90 0 0 1
Texture "checks" "spectrum" "checkerboard" "string mapping" "planar"
AttributeEnd
ObjectBegin "pair"
Translate 0 1 0
Shape "sphere" "float radius" [0.5]
Translate 0 2 0
Shape "disk"
ObjectEnd
AttributeBegin
Translate 1 2 3
Rotate 30 0 1 0
LightSource "point" "rgb I" [10 10 10]
Shape "sphere"
AttributeBegin
AreaLightSource "diffuse" "rgb L" [3 3 3]
Scale 2 1 3
Shape "trianglemesh" "point3 P" [10 0 0 11 0 0 10 1 0] "integer indices" [0 1 2]
AttributeEnd
ObjectInstance "pair"
AttributeEnd
Translate -4 0 0
Shape "sphere" "float radius" [2]
"#;

struct Fixture {
    _temp: tempfile::TempDir,
    store: ProjectStore,
    session: ProjectSession,
}

impl Fixture {
    fn new() -> Self {
        let temp = tempfile::tempdir().unwrap();
        let source = temp.path().join("scene.pbrt");
        std::fs::write(&source, SCENE).unwrap();
        let (store, session) = pbrt_io::import_project(
            &source,
            &temp.path().join("project"),
            &Default::default(),
            || false,
        )
        .unwrap();
        Self {
            _temp: temp,
            store,
            session,
        }
    }

    /// The preview built from the whole scene, as the I/O worker does.
    fn full(&self) -> ResolvedPreview {
        let snapshot = self.session.snapshot();
        let assets = pbrt_io::asset_store_paths(&snapshot, &self.store).unwrap();
        let program =
            pbrt_io::program_from_project(&snapshot, &self.store, &assets, || false).unwrap();
        let origins = program.origins.clone();
        resolve_preview(
            program,
            Some(&origins),
            self.store.directory(),
            ParseOptions::default(),
            &mut GeometryCache::default(),
        )
        .unwrap()
    }

    fn base(&self) -> PreviewBase {
        let preview = self.full();
        PreviewBase {
            snapshot: self.session.snapshot(),
            resources: Arc::new(PreviewResources {
                base: 1,
                manifest: Arc::new(preview.manifest),
                blobs: Default::default(),
                editions: Default::default(),
                appearance_gen: 1,
                geometry_ids: Default::default(),
                appearance_ids: Default::default(),
                warning_count: 0,
                diagnostic_lines: Arc::from([]),
                object_bounds: Arc::new(preview.object_bounds),
            }),
            mesh_keys: Default::default(),
            appearance_key: String::new(),
            structure_key: String::new(),
            normal_maps: false,
            diagnostics: Vec::new(),
            deforms: false,
            placements: Default::default(),
        }
    }

    /// Replace the first scene transform that `matches`.
    fn set(&mut self, matches: impl Fn(&TransformOperation) -> bool, value: TransformOperation) {
        let snapshot = self.session.snapshot();
        let view = snapshot.scene_view().unwrap();
        let node = view
            .scene
            .nodes
            .values()
            .find_map(|node| match &node.data {
                NodeKind::State {
                    operation: StateOperation::Transform(operation),
                } if matches(operation) => Some(node.id),
                _ => None,
            })
            .expect("the scene has that transform");
        self.apply(Edit::SetTransform { node, value });
    }

    fn node(&self, kind: EntityKind) -> NodeId {
        let snapshot = self.session.snapshot();
        let view = snapshot.scene_view().unwrap();
        view.scene
            .nodes
            .values()
            .find(|node| matches!(&node.data, NodeKind::Entity { entity, .. } if *entity == kind))
            .unwrap()
            .id
    }

    fn apply(&mut self, edit: Edit) {
        let revision = self.session.revision().clone();
        self.session.apply(&revision, &[edit]).unwrap();
    }
}

fn close(a: &[f64], b: &[f64]) -> bool {
    a.len() == b.len() && a.iter().zip(b).all(|(a, b)| (a - b).abs() < 1e-5)
}

/// Same placements as a full build; everything else is byte-identical.
fn assert_same(mut moved: GeometryManifest, mut full: GeometryManifest) {
    assert_eq!(moved.draws.len(), full.draws.len());
    let bounds = |a: &Option<protocol::Bounds>, b: &Option<protocol::Bounds>| {
        let (a, b) = (a.as_ref().unwrap(), b.as_ref().unwrap());
        assert!(
            close(&a.min, &b.min) && close(&a.max, &b.max),
            "{a:?} {b:?}"
        );
    };
    bounds(&moved.bounds, &full.bounds);
    for (a, b) in moved.draws.iter_mut().zip(&mut full.draws) {
        assert!(close(&a.world_from_object[0], &b.world_from_object[0]));
        bounds(&a.bounds, &b.bounds);
        a.world_from_object.clone_from(&b.world_from_object);
        a.bounds.clone_from(&b.bounds);
    }
    for (a, b) in moved.lights.iter_mut().zip(&full.lights) {
        assert!(close(&a.world_from_light, &b.world_from_light));
        a.world_from_light = b.world_from_light;
    }
    moved.bounds = full.bounds.clone();
    // The camera's target follows the scene's depth.
    let (a, b) = (
        moved.camera.as_mut().unwrap(),
        full.camera.as_ref().unwrap(),
    );
    for (a, b) in a.look_at.unwrap().iter().zip(&b.look_at.unwrap()) {
        assert!(close(a, b), "{a:?} {b:?}");
    }
    a.look_at = b.look_at;
    // Mesh bounds are a placement summary nothing reads once a draw has its own.
    for (a, b) in moved.meshes.iter_mut().zip(&full.meshes) {
        a.bounds.clone_from(&b.bounds);
    }
    assert!(
        serde_json::to_value(&moved).unwrap() == serde_json::to_value(&full).unwrap(),
        "the manifests differ outside the placements"
    );
}

fn is_translate(x: f64) -> impl Fn(&TransformOperation) -> bool {
    move |operation| matches!(operation, TransformOperation::Translate(v) if v[0] == x)
}

#[test]
fn moved_nodes_match_a_full_build() {
    let mut fixture = Fixture::new();
    let base = fixture.base();
    let unmoved = base.retarget(&fixture.session.snapshot()).unwrap();
    assert_same(unmoved, fixture.full().manifest);
    // Two edits in a row are both computed from the same base.
    for value in [
        TransformOperation::Translate([-3., 5., 0.5]),
        TransformOperation::Translate([7., -1., 2.]),
    ] {
        fixture.set(
            |operation| matches!(operation, TransformOperation::Translate(v) if v[2] != 0.),
            value,
        );
        let moved = base.retarget(&fixture.session.snapshot()).unwrap();
        assert_ne!(
            moved
                .draws
                .iter()
                .map(|d| &d.world_from_object)
                .collect::<Vec<_>>(),
            base.resources
                .manifest
                .draws
                .iter()
                .map(|d| &d.world_from_object)
                .collect::<Vec<_>>(),
        );
        assert_same(moved, fixture.full().manifest);
    }
    fixture.set(
        |operation| matches!(operation, TransformOperation::Scale(_)),
        TransformOperation::Scale([-1., 4., 0.25]),
    );
    let mirrored = base.retarget(&fixture.session.snapshot()).unwrap();
    assert_same(mirrored, fixture.full().manifest);
}

#[test]
fn changes_that_are_not_only_placements_need_a_full_build() {
    // The camera.
    let mut fixture = Fixture::new();
    let base = fixture.base();
    let camera = fixture.node(EntityKind::Camera);
    let mut matrix = Mat4::identity().0;
    matrix[11] = 9.;
    fixture.apply(Edit::SetLocalTransform {
        node: camera,
        value: project::LocalTransform::Matrix(matrix),
    });
    assert!(base.retarget(&fixture.session.snapshot()).is_none());

    // A deforming preview.
    let mut fixture = Fixture::new();
    let mut base = fixture.base();
    base.deforms = true;
    fixture.set(
        is_translate(-4.),
        TransformOperation::Translate([1., 1., 1.]),
    );
    assert!(base.retarget(&fixture.session.snapshot()).is_none());

    // A new shape parameter.
    let mut fixture = Fixture::new();
    let base = fixture.base();
    let node = fixture.node(EntityKind::Shape);
    fixture.apply(Edit::SetParameter {
        target: project::ParameterTarget::Node(node),
        name: "radius".into(),
        value_type: "float".into(),
        value: Some(project::Parameter::floats("radius", [3.])),
    });
    assert!(base.retarget(&fixture.session.snapshot()).is_none());

    // A shape switched off.
    let mut fixture = Fixture::new();
    let base = fixture.base();
    let node = fixture.node(EntityKind::Shape);
    fixture.apply(Edit::SetNodeActive {
        node,
        active: false,
    });
    assert!(base.retarget(&fixture.session.snapshot()).is_none());
}

#[test]
fn a_singular_base_matrix_needs_a_full_build() {
    let mut fixture = Fixture::new();
    fixture.set(
        |operation| matches!(operation, TransformOperation::Scale(_)),
        TransformOperation::Scale([0., 1., 1.]),
    );
    let base = fixture.base();
    fixture.set(
        |operation| matches!(operation, TransformOperation::Scale(_)),
        TransformOperation::Scale([1., 1., 1.]),
    );
    assert!(base.retarget(&fixture.session.snapshot()).is_none());
}
