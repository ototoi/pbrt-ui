use super::*;
use project::{Edit, ProjectSession};
use serde_json::{Value, json};

const SCENE: &str = r#"
LookAt 0 0 5  0 0 0  0 1 0
Camera "perspective" "float fov" [45]
Film "rgb" "integer xresolution" [16] "integer yresolution" [16]
WorldBegin
Texture "checks" "spectrum" "checkerboard"
MakeNamedMaterial "matte" "string type" "diffuse" "texture reflectance" "checks"
MakeNamedMaterial "metal" "string type" "conductor"
MakeNamedMaterial "both" "string type" "mix" "string materials" ["matte" "metal"]
ObjectBegin "pair"
Shape "sphere" "float radius" [0.5]
ObjectEnd
LightSource "point" "rgb I" [10 10 10]
AttributeBegin
Translate 1 2 3
Rotate 30 0 1 0
NamedMaterial "matte"
ReverseOrientation
Shape "sphere"
AttributeBegin
Scale 2 1 3
NamedMaterial "both"
Shape "sphere" "float shadowalpha" [0.5]
AttributeEnd
AttributeBegin
Translate 0 7 0
AreaLightSource "diffuse" "rgb L" [3 3 3]
Shape "trianglemesh" "point3 P" [10 0 0 11 0 0 10 1 0] "integer indices" [0 1 2]
AttributeEnd
ObjectInstance "pair"
AttributeEnd
"#;

struct Fixture {
    _temp: tempfile::TempDir,
    store: ProjectStore,
    session: ProjectSession,
    cache: GeometryCache,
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
            cache: GeometryCache::default(),
        }
    }

    fn full(&self) -> ResolvedPreview {
        let snapshot = self.session.snapshot();
        let assets = pbrt_io::asset_store_paths(&snapshot, &self.store).unwrap();
        let program =
            pbrt_io::program_from_project(&snapshot, &self.store, &assets, || false).unwrap();
        let origins = program.origins.clone();
        scene_parse::resolve_preview(
            program,
            Some(&origins),
            self.store.directory(),
            ParseOptions::default(),
            &mut GeometryCache::default(),
        )
        .unwrap()
    }

    fn shown(&self, preview: ResolvedPreview) -> Shown {
        let snapshot = self.session.snapshot();
        let resources = Arc::new(PreviewResources {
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
        });
        Shown {
            snapshot: snapshot.clone(),
            resources: resources.clone(),
            base: Arc::new(PreviewBase {
                snapshot,
                resources,
                mesh_keys: preview.mesh_keys,
                appearance_key: String::new(),
                structure_key: String::new(),
                diagnostics: preview.diagnostics,
                normal_maps: false,
                deforms: false,
                placements: Default::default(),
            }),
        }
    }

    fn patch(&mut self, shown: &Shown) -> Option<ResolvedPreview> {
        let snapshot = self.session.snapshot();
        let assets = pbrt_io::asset_store_paths(&snapshot, &self.store).unwrap();
        shown.patch(
            &snapshot,
            &self.store,
            &assets,
            &ParseOptions::default(),
            &mut self.cache,
        )
    }

    fn apply(&mut self, edits: &[Edit]) {
        let revision = self.session.revision().clone();
        self.session.apply(&revision, edits).unwrap();
    }

    /// The group around the node `matches` accepts.
    fn group(&self, matches: impl Fn(&Node) -> bool) -> NodeId {
        let snapshot = self.session.snapshot();
        let nodes = &snapshot.scene_view().unwrap().scene.nodes;
        let child = nodes.values().find(|node| matches(node)).unwrap().id;
        nodes
            .values()
            .find(|node| {
                matches!(&node.data, NodeKind::Scope { children, .. } if children.contains(&child))
            })
            .unwrap()
            .id
    }

    fn create(&mut self, preset: &str) {
        let preset = project::presets::BUILTIN_PRESETS
            .iter()
            .find(|builtin| builtin.name == preset)
            .unwrap()
            .id;
        let snapshot = self.session.snapshot();
        self.apply(&[Edit::CreatePreset {
            preset,
            parent: snapshot.scene_view().unwrap().scene.world,
            after: None,
            definition: None,
            node_id: None,
            view: None,
        }]);
    }
}

fn is_area_light(node: &Node) -> bool {
    matches!(
        &node.data,
        NodeKind::Entity {
            entity: EntityKind::AreaLight,
            ..
        }
    )
}

fn rounded(values: impl IntoIterator<Item = f64>) -> Vec<i64> {
    let round = |value: f64| (value * 1e6).round() as i64;
    values.into_iter().map(round).collect()
}

/// What a preview shows, without the numbering that follows file order.
fn content(preview: &ResolvedPreview) -> Value {
    let manifest = &preview.manifest;
    let material = |id: u64| {
        let record = &manifest.materials[id as usize];
        // A mix finds its materials by name.
        let children = record
            .parameters
            .iter()
            .filter(|parameter| parameter.name == "materials")
            .flat_map(|parameter| &parameter.texts)
            .map(|name| {
                let child = manifest
                    .materials
                    .iter()
                    .find(|m| m.name.as_ref() == Some(name));
                let child = child.expect("a mix needs its materials");
                json!([child.implementation, child.parameters])
            })
            .collect::<Vec<_>>();
        json!([
            record.name,
            record.implementation,
            record.parameters,
            children
        ])
    };
    let mut draws = manifest
        .draws
        .iter()
        .map(|draw| {
            let mesh = manifest.meshes.iter().find(|m| m.mesh_id == draw.mesh_id);
            let mesh = mesh.expect("a draw needs its mesh");
            let bounds = draw.bounds.as_ref().unwrap();
            let local = &preview.object_bounds[&draw.mesh_id];
            json!([
                draw.entity_id,
                manifest.blobs[&mesh.blob].sha256,
                preview.mesh_keys[&draw.mesh_id],
                rounded(mesh.origin_f64),
                rounded(local.min.into_iter().chain(local.max)),
                rounded(draw.world_from_object[0]),
                rounded(bounds.min.into_iter().chain(bounds.max)),
                draw.reverse_orientation,
                draw.material_id.map(material),
                draw.interface,
                draw.area_light
                    .as_ref()
                    .map(|l| (&l.implementation, &l.parameters)),
                draw.emitter_shape,
                draw.alpha,
                draw.shape_type,
            ])
            .to_string()
        })
        .collect::<Vec<_>>();
    draws.sort();
    let mut diagnostics = preview
        .diagnostics
        .iter()
        .map(|d| format!("{}: {}", d.code, d.message))
        .collect::<Vec<_>>();
    diagnostics.sort();
    let bounds = manifest.bounds.as_ref().unwrap();
    json!({
        "draws": draws,
        "meshes": manifest.meshes.len(),
        "blobs": manifest.blobs.len(),
        "mesh_keys": preview.mesh_keys.len(),
        "lights": manifest.lights.iter().map(|l| (&l.entity_id, &l.parameters)).collect::<Vec<_>>(),
        "textures": manifest.textures.iter().map(|t| (&t.name, &t.parameters)).collect::<Vec<_>>(),
        "bounds": rounded(bounds.min.into_iter().chain(bounds.max)),
        "camera": rounded(manifest.camera.as_ref().unwrap().look_at.unwrap().concat()),
        "diagnostics": diagnostics,
    })
}

fn assert_same(patched: &ResolvedPreview, full: &ResolvedPreview) {
    let (patched_content, full_content) = (content(patched), content(full));
    for (key, value) in full_content.as_object().unwrap() {
        assert_eq!(&patched_content[key], value, "{key}");
    }
    let picks = patched.manifest.draws.iter().map(|draw| draw.pick_id);
    let picks = picks.collect::<BTreeSet<_>>();
    assert_eq!(picks.len(), patched.manifest.draws.len());
    assert!(!picks.contains(&0));
}

/// Apply each step to the preview the step before it left.
#[test]
fn added_and_removed_shapes_match_a_full_build() {
    let mut fixture = Fixture::new();
    let mut shown = fixture.shown(fixture.full());
    let mix = fixture.group(|node| {
        matches!(
            &node.data,
            NodeKind::State {
                operation: StateOperation::Transform(project::TransformOperation::Scale(_)),
            }
        )
    });
    let emitter = fixture.group(is_area_light);
    let duplicate = |node| Edit::DuplicateNode { node };
    let delete = |node| Edit::DeleteNode { node };
    let mut check = |fixture: &mut Fixture, step: &str| {
        let full = fixture.full();
        let patched = fixture
            .patch(&shown)
            .unwrap_or_else(|| panic!("{step} was built in full"));
        println!("{step}");
        assert_same(&patched, &full);
        shown = fixture.shown(patched);
    };
    for preset in ["shape.sphere", "shape.floor", "shape.cube"] {
        fixture.create(preset);
        check(&mut fixture, preset);
    }
    // The cube brings its mesh asset and takes it along.
    let revision = fixture.session.revision().clone();
    fixture.session.undo(&revision).unwrap();
    check(&mut fixture, "undo");
    let revision = fixture.session.revision().clone();
    fixture.session.redo(&revision).unwrap();
    check(&mut fixture, "redo");
    // Keeps a warning, a mix material and a parent's state.
    fixture.apply(&[duplicate(mix)]);
    check(&mut fixture, "duplicate");
    // The copy goes on using the mesh its original named.
    fixture.apply(&[delete(mix)]);
    check(&mut fixture, "delete the original");
    fixture.apply(&[duplicate(emitter)]);
    check(&mut fixture, "duplicate an area light");
    fixture.apply(&[delete(emitter)]);
    check(&mut fixture, "delete an area light");
}

#[test]
fn changes_beyond_shapes_need_a_full_build() {
    let is_full = |edit: &dyn Fn(&mut Fixture)| {
        let mut fixture = Fixture::new();
        let shown = fixture.shown(fixture.full());
        edit(&mut fixture);
        fixture.patch(&shown).is_none()
    };
    assert!(is_full(&|_| {}), "no change");
    assert!(is_full(&|f| f.create("light.point")), "a light");
    assert!(
        is_full(&|f| {
            let group = f.group(|node| matches!(&node.data, NodeKind::Instance { .. }));
            f.apply(&[Edit::DeleteNode { node: group }]);
        }),
        "a group holding an instance"
    );
    assert!(
        is_full(&|f| {
            f.create("shape.sphere");
            let group = f.group(is_area_light);
            f.apply(&[Edit::SetNodeActive {
                node: group,
                active: false,
            }]);
        }),
        "a shape and another change"
    );
    assert!(
        is_full(&|f| {
            let id = *f.session.document().resources.keys().next().unwrap();
            f.create("shape.sphere");
            f.apply(&[Edit::RenameResource {
                resource: id,
                label: "Renamed".into(),
            }]);
        }),
        "a shape and a resource"
    );
}
