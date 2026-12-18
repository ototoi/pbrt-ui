use pbrt_io::{FramePoses, SequenceExport, export_project};
use project::*;
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::io::Cursor;
use std::path::Path;

const IDENTITY: [f64; 16] = [
    1., 0., 0., 0., 0., 1., 0., 0., 0., 0., 1., 0., 0., 0., 0., 1.,
];

fn asset_record(id: AssetId, location: &str, media_type: &str, bytes: &[u8]) -> Asset {
    Asset {
        id,
        location: location.into(),
        media_type: media_type.into(),
        sha256: format!("{:x}", Sha256::digest(bytes)),
        size: bytes.len() as u64,
        origin: None,
        references: Vec::new(),
    }
}

fn skinned_mesh() -> mesh::Mesh {
    mesh::Mesh {
        positions: mesh::Positions::F32(vec![[1., 0., 0.], [0., 1., 0.], [1., 0., 0.]]),
        triangles: vec![[0, 1, 2]],
        normals: Some(vec![[1., 0., 0.], [0., 1., 0.], [1., 0., 0.]]),
        joints: Some(vec![[0, 0, 0, 0], [0, 0, 0, 0], [0, 1, 0, 0]]),
        weights: Some(vec![[1., 0., 0., 0.], [1., 0., 0., 0.], [0.5, 0.5, 0., 0.]]),
        ..Default::default()
    }
}

/// One standard and one mirrored UV triangle, both skinned to joint 0.
fn mixed_uv_skinned_mesh() -> mesh::Mesh {
    mesh::Mesh {
        positions: mesh::Positions::F32(vec![
            [0., 0., 0.],
            [1., 0., 0.],
            [0., 1., 0.],
            [2., 0., 0.],
            [3., 0., 0.],
            [2., 1., 0.],
        ]),
        triangles: vec![[0, 1, 2], [3, 4, 5]],
        normals: Some(vec![[0., 0., 1.]; 6]),
        uvs: Some(vec![
            [0., 0.],
            [1., 0.],
            [0., 1.],
            [0., 1.],
            [1., 1.],
            [0., 0.],
        ]),
        joints: Some(vec![[0, 0, 0, 0]; 6]),
        weights: Some(vec![[1., 0., 0., 0.]; 6]),
        ..Default::default()
    }
}

/// One standard UV triangle, skinned to joint 0.
fn standard_uv_skinned_mesh() -> mesh::Mesh {
    mesh::Mesh {
        positions: mesh::Positions::F32(vec![[1., 0., 0.], [0., 1., 0.], [0., 0., 0.]]),
        triangles: vec![[0, 1, 2]],
        normals: Some(vec![[0., 0., 1.]; 3]),
        uvs: Some(vec![[0., 0.], [1., 0.], [0., 1.]]),
        joints: Some(vec![[0, 0, 0, 0]; 3]),
        weights: Some(vec![[1., 0., 0., 0.]; 3]),
        ..Default::default()
    }
}

fn normal_map_png() -> Vec<u8> {
    let image = image::RgbaImage::from_raw(2, 1, vec![10, 20, 30, 255, 40, 50, 60, 255]).unwrap();
    let mut bytes = std::io::Cursor::new(Vec::new());
    image::DynamicImage::ImageRgba8(image)
        .write_to(&mut bytes, image::ImageFormat::Png)
        .unwrap();
    bytes.into_inner()
}

fn gltf_material(label: &str, normal_map: AssetId) -> Resource {
    Resource {
        id: ResourceId::new(),
        label: label.into(),
        location: format!("Materials/{label}.material"),
        edition: Revision::initial(),
        kind: ResourceKind::Material,
        texture_value_type: None,
        implementation: project::gltf_material::IMPLEMENTATION.into(),
        parameters: vec![
            Parameter {
                value_type: "rgb".into(),
                name: "base_color".into(),
                color_space: ColorSpaceBinding::Inherit,
                values: ParameterValues::Floats([0.8, 0.2, 0.1].map(FloatValue::Finite).into()),
            },
            Parameter::floats("metallic", [0.]),
            Parameter::floats("roughness", [0.5]),
            Parameter {
                value_type: "string".into(),
                name: project::gltf_material::NORMAL_MAP.into(),
                color_space: ColorSpaceBinding::Inherit,
                values: ParameterValues::Assets(vec![normal_map]),
            },
        ],
        definition_scope: None,
        declared_in: None,
        origin: None,
    }
}

fn key(time_seconds: f64, value: Vec<f64>) -> AnimationKey {
    AnimationKey {
        time_seconds,
        value,
        in_tangent: None,
        out_tangent: None,
    }
}

struct Fixture {
    _temp: tempfile::TempDir,
    snapshot: ProjectSnapshot,
    store: ProjectStore,
    shape: NodeId,
    prepared: Option<PreparedAnimation>,
}

fn fixture(timeline: bool, base_rotation_degrees: f64) -> Fixture {
    fixture_with_mesh(skinned_mesh(), timeline, base_rotation_degrees, false)
}

fn normal_mapped_fixture(source: mesh::Mesh, base_rotation_degrees: f64) -> Fixture {
    fixture_with_mesh(source, false, base_rotation_degrees, true)
}

fn fixture_with_mesh(
    source: mesh::Mesh,
    timeline: bool,
    base_rotation_degrees: f64,
    normal_mapped: bool,
) -> Fixture {
    fixture_with_options(
        source,
        timeline,
        base_rotation_degrees,
        normal_mapped,
        true,
        None,
    )
}

fn morph_fixture(expression_weight: f32) -> Fixture {
    let source = mesh::Mesh {
        positions: mesh::Positions::F32(vec![[0., 0., 0.], [1., 0., 0.], [0., 1., 0.]]),
        triangles: vec![[0, 1, 2]],
        morph_targets: vec![mesh::MorphTarget {
            name: "raise".into(),
            positions: vec![[0., 0., 1.]; 3],
            normals: None,
        }],
        ..Default::default()
    };
    fixture_with_options(source, false, 0.0, false, false, Some(expression_weight))
}

fn fixture_with_options(
    source: mesh::Mesh,
    timeline: bool,
    base_rotation_degrees: f64,
    normal_mapped: bool,
    with_skin: bool,
    expression_weight: Option<f32>,
) -> Fixture {
    let temp = tempfile::tempdir().unwrap();
    let mut document = ProjectDocument::new("Skinned export");
    let scene_id = document.default_scene.unwrap();
    let mut scene = document.scenes[&scene_id].as_ref().clone();
    document.folders.insert("Meshes".into());
    document.folders.insert("Animation".into());

    let mesh_asset = AssetId::new();
    let mut mesh_bytes = Vec::new();
    mesh::encode(&source, &mut mesh_bytes).unwrap();
    document.assets.insert(
        mesh_asset,
        asset_record(
            mesh_asset,
            "Meshes/Skinned.mesh",
            mesh::MEDIA_TYPE,
            &mesh_bytes,
        ),
    );
    let mut payloads = BTreeMap::from([(mesh_asset, mesh_bytes)]);
    let material = normal_mapped.then(|| {
        let normal_bytes = normal_map_png();
        let normal_asset = AssetId::new();
        document.assets.insert(
            normal_asset,
            asset_record(
                normal_asset,
                "Textures/Normal.png",
                "image/png",
                &normal_bytes,
            ),
        );
        payloads.insert(normal_asset, normal_bytes);
        let material = gltf_material("Skin", normal_asset);
        let id = material.id;
        document.resources.insert(id, material);
        id
    });
    let material_node = material.map(|material| {
        Node::new(
            "Material",
            NodeKind::State {
                operation: StateOperation::Material(MaterialBinding::Resource(material)),
            },
        )
    });

    let rig_transform = Node::new(
        "Rig placement",
        NodeKind::State {
            operation: StateOperation::Transform(TransformOperation::Translate([10., 0., 0.])),
        },
    );
    let joint0_transform = Node::new(
        "Joint0 rotation",
        NodeKind::State {
            operation: StateOperation::Transform(TransformOperation::Rotate {
                degrees: base_rotation_degrees,
                axis: [0., 0., 1.],
            }),
        },
    );
    let mut joint0 = Node::new(
        "Joint0",
        NodeKind::Scope {
            scope: ScopeKind::Attribute,
            children: vec![joint0_transform.id],
            owned_object: None,
            parent_camera: None,
        },
    );
    joint0.bone = Some(Bone {});
    if timeline {
        joint0.animator = Some(Animator {
            binding: "Joint0".into(),
        });
    }
    let mut joint1 = Node::new(
        "Joint1",
        NodeKind::Scope {
            scope: ScopeKind::Attribute,
            children: Vec::new(),
            owned_object: None,
            parent_camera: None,
        },
    );
    joint1.bone = Some(Bone {});

    let mut shape = Node::new(
        "Skinned shape",
        NodeKind::Entity {
            entity: EntityKind::Shape,
            implementation: "plymesh".into(),
            parameters: vec![Parameter {
                value_type: "string".into(),
                name: "filename".into(),
                color_space: ColorSpaceBinding::Inherit,
                values: ParameterValues::Assets(vec![mesh_asset]),
            }],
            pose: None,
        },
    );
    if with_skin {
        shape.skin = Some(Skin {
            joints: vec![joint0.id, joint1.id],
            inverse_bind: vec![IDENTITY, IDENTITY],
        });
    }
    let shape_id = shape.id;

    let mut rig_children = vec![rig_transform.id, joint0.id, joint1.id];
    if let Some(material_node) = &material_node {
        rig_children.push(material_node.id);
    }
    rig_children.push(shape.id);
    let mut rig = Node::new(
        "Rig",
        NodeKind::Scope {
            scope: ScopeKind::Attribute,
            children: rig_children,
            owned_object: None,
            parent_camera: None,
        },
    );
    rig.bone = None;
    if let Some(weight) = expression_weight {
        rig.vrm = Some(Vrm {
            spec_version: "1.0".into(),
            humanoid: BTreeMap::from([("hips".into(), joint0.id)]),
            meta: Default::default(),
            expressions: BTreeMap::from([(
                "happy".into(),
                VrmExpression {
                    binds: vec![MorphBind {
                        node: shape_id,
                        index: 0,
                        weight: 1.0,
                    }],
                    is_binary: false,
                    override_blink: "none".into(),
                    override_look_at: "none".into(),
                    override_mouth: "none".into(),
                },
            )]),
            expression_weights: BTreeMap::from([("happy".into(), weight)]),
            spring_bone: None,
            node_constraints: Vec::new(),
        });
    }
    let world = scene.world;
    let NodeKind::Scope { children, .. } = &mut scene.nodes.get_mut(&world).unwrap().data else {
        unreachable!()
    };
    children.push(rig.id);
    scene.nodes.insert(rig_transform.id, rig_transform);
    scene.nodes.insert(joint0_transform.id, joint0_transform);
    scene.nodes.insert(joint0.id, joint0);
    scene.nodes.insert(joint1.id, joint1);
    if let Some(material_node) = material_node {
        scene.nodes.insert(material_node.id, material_node);
    }
    scene.nodes.insert(shape.id, shape);
    scene.nodes.insert(rig.id, rig);
    document.scenes.insert(scene_id, std::sync::Arc::new(scene));

    let mut timeline_id = None;
    let mut clips = BTreeMap::new();
    if timeline {
        let clip = AnimationClip {
            default_binding: Some("Joint0".into()),
            format: 1,
            duration_seconds: 1.0,
            channels: vec![AnimationChannel {
                target_path: Vec::new(),
                property: AnimationProperty::Rotation,
                expression: None,
                interpolation: AnimationInterpolation::Linear,
                keys: vec![
                    key(0.0, vec![0., 0., 0., 1.]),
                    key(
                        1.0,
                        vec![
                            0.,
                            0.,
                            std::f64::consts::FRAC_1_SQRT_2,
                            std::f64::consts::FRAC_1_SQRT_2,
                        ],
                    ),
                ],
            }],
        };
        let clip_id = AssetId::new();
        let clip_bytes = serde_json::to_vec(&clip).unwrap();
        document.assets.insert(
            clip_id,
            asset_record(
                clip_id,
                "Animation/Joint0.animclip",
                CLIP_MEDIA_TYPE,
                &clip_bytes,
            ),
        );
        payloads.insert(clip_id, clip_bytes);
        clips.insert(clip_id, clip);

        let timeline = AnimationTimeline {
            format: 1,
            fps: 1,
            duration_seconds: 1.0,
            tracks: vec![AnimationTrack {
                name: None,
                binding: "Joint0".into(),
                placements: vec![AnimationPlacement {
                    id: Default::default(),
                    clip: clip_id,
                    start_seconds: 0.0,
                    source_start_seconds: 0.0,
                    duration_seconds: 1.0,
                    hold: false,
                }],
            }],
        };
        let timeline_bytes = serde_json::to_vec(&timeline).unwrap();
        let id = AssetId::new();
        let mut record = asset_record(
            id,
            "Animation/Shot.timeline",
            TIMELINE_MEDIA_TYPE,
            &timeline_bytes,
        );
        record.references = vec![clip_id];
        document.assets.insert(id, record);
        payloads.insert(id, timeline_bytes);
        timeline_id = Some(id);
    }

    document.validate().unwrap();
    let mut session = ProjectSession::new(document).unwrap();
    let mut folder = FolderStore::create_v4(
        &temp.path().join("project"),
        session.document().id,
        "Skinned export",
        session.revision(),
    )
    .unwrap();
    for asset in session.document().assets.values() {
        folder
            .import_asset(
                asset,
                Cursor::new(payloads.get(&asset.id).unwrap().clone()),
                || false,
            )
            .unwrap();
    }
    let receipt = folder.save(&session.snapshot()).unwrap();
    session.mark_saved(&receipt).unwrap();
    let snapshot = session.snapshot();
    let prepared = timeline_id.map(|id| {
        let timeline_asset = &snapshot.document().assets[&id];
        let bytes = payloads.get(&id).unwrap();
        assert_eq!(timeline_asset.media_type, TIMELINE_MEDIA_TYPE);
        let timeline: AnimationTimeline = serde_json::from_slice(bytes).unwrap();
        PreparedAnimation::prepare(&snapshot.scene_view().unwrap(), &timeline, &clips)
    });
    if let Some(prepared) = &prepared {
        assert!(
            prepared.diagnostics().is_empty(),
            "{:?}",
            prepared.diagnostics()
        );
    }
    Fixture {
        _temp: temp,
        snapshot,
        store: ProjectStore::Folder(folder),
        shape: shape_id,
        prepared,
    }
}

fn read_ply(path: &Path) -> mesh::Mesh {
    mesh::from_ply(
        &path.to_string_lossy(),
        &std::fs::read(path).expect("deformed PLY exists"),
    )
    .expect("deformed PLY parses")
    .mesh
}

fn positions(mesh: &mesh::Mesh) -> Vec<[f64; 3]> {
    match &mesh.positions {
        mesh::Positions::F32(values) => values.iter().map(|p| p.map(f64::from)).collect(),
        mesh::Positions::F64(values) => values.clone(),
    }
}

fn assert_position(actual: [f64; 3], expected: [f64; 3]) {
    for axis in 0..3 {
        assert!(
            (actual[axis] - expected[axis]).abs() < 1e-5,
            "{actual:?} != {expected:?}"
        );
    }
}

fn deformed_name(shape: NodeId) -> String {
    format!("skin_{shape}.ply")
}

fn frame_deformed_name(index: u64, shape: NodeId) -> String {
    format!("frame_{index:06}_skin_{shape}.ply")
}

fn frame_poses(prepared: &PreparedAnimation, start_time: f64, end_time: Option<f64>) -> FramePoses {
    let start = prepared.sample_export(start_time);
    let end = end_time.map(|time| prepared.sample_export(time));
    let world_from_node = prepared.sample(start_time).world_from_node;
    FramePoses {
        start,
        end,
        world_from_node,
        morph_weights: BTreeMap::new(),
        expression_weights: BTreeMap::new(),
    }
}

#[test]
fn static_export_writes_a_deformed_ply_outside_the_asset_folder() {
    let fixture = fixture(false, 90.);
    let destination = fixture._temp.path().join("export");
    let scene = export_project(
        &fixture.snapshot,
        &fixture.store,
        &destination,
        None,
        || false,
    )
    .unwrap();
    let text = std::fs::read_to_string(scene).unwrap();
    let name = deformed_name(fixture.shape);

    assert!(text.contains(&format!("\"{name}\"")), "{text}");
    assert!(destination.join(&name).is_file(), "{name}");
    assert!(!destination.join("assets").join(&name).exists());
    let deformed = read_ply(&destination.join(&name));
    let positions = positions(&deformed);
    assert_position(positions[0], [0., 1., 0.]);
    assert_position(positions[1], [-1., 0., 0.]);
    assert_position(positions[2], [0.5, 0.5, 0.]);
}

#[test]
fn expression_exports_a_morphed_ply_for_an_unskinned_shape_only_when_active() {
    let fixture = morph_fixture(0.5);
    let destination = fixture._temp.path().join("morph-export");
    let scene = export_project(
        &fixture.snapshot,
        &fixture.store,
        &destination,
        None,
        || false,
    )
    .unwrap();
    let name = deformed_name(fixture.shape);
    assert!(
        std::fs::read_to_string(scene)
            .unwrap()
            .contains(&format!("\"{name}\""))
    );
    let positions = positions(&read_ply(&destination.join(name)));
    assert_position(positions[0], [0.0, 0.0, 0.5]);

    let fixture = morph_fixture(0.0);
    let destination = fixture._temp.path().join("zero-morph-export");
    let scene = export_project(
        &fixture.snapshot,
        &fixture.store,
        &destination,
        None,
        || false,
    )
    .unwrap();
    assert!(
        !std::fs::read_to_string(scene)
            .unwrap()
            .contains(&format!("\"{}\"", deformed_name(fixture.shape)))
    );
    assert!(!destination.join(deformed_name(fixture.shape)).exists());
}

#[test]
fn timeline_export_deforms_with_the_start_pose() {
    let fixture = fixture(true, 0.);
    let prepared = fixture.prepared.as_ref().unwrap();
    let destination = fixture._temp.path().join("timeline-export");
    let poses = frame_poses(prepared, 0.5, Some(0.75));
    let scene = export_project(
        &fixture.snapshot,
        &fixture.store,
        &destination,
        Some(&poses),
        || false,
    )
    .unwrap();
    let text = std::fs::read_to_string(scene).unwrap();
    let name = deformed_name(fixture.shape);

    assert!(text.contains(&format!("\"{name}\"")), "{text}");
    let deformed = read_ply(&destination.join(&name));
    let positions = positions(&deformed);
    let half = std::f64::consts::FRAC_1_SQRT_2;
    assert_position(positions[0], [half, half, 0.]);
    assert_position(positions[1], [-half, half, 0.]);
    assert_position(positions[2], [0.5 * (half + 1.), 0.5 * half, 0.]);
}

#[test]
fn sequence_frames_write_distinct_deformed_plys() {
    let fixture = fixture(true, 0.);
    let prepared = fixture.prepared.as_ref().unwrap();
    let job = fixture._temp.path().join("sequence");
    let sequence = SequenceExport::prepare(&fixture.snapshot, &fixture.store, &job, || false)
        .expect("sequence prepares");

    let first = sequence
        .write_frame(0, &frame_poses(prepared, 0.0, None))
        .unwrap();
    let second = sequence
        .write_frame(1, &frame_poses(prepared, 0.5, None))
        .unwrap();

    let first_name = frame_deformed_name(0, fixture.shape);
    let second_name = frame_deformed_name(1, fixture.shape);
    assert!(job.join(&first_name).is_file(), "{first_name}");
    assert!(job.join(&second_name).is_file(), "{second_name}");
    assert_ne!(
        std::fs::read(job.join(&first_name)).unwrap(),
        std::fs::read(job.join(&second_name)).unwrap()
    );
    let first_text = std::fs::read_to_string(first).unwrap();
    let second_text = std::fs::read_to_string(second).unwrap();
    assert!(
        first_text.contains(&format!("\"{first_name}\"")),
        "{first_text}"
    );
    assert!(
        second_text.contains(&format!("\"{second_name}\"")),
        "{second_text}"
    );
    let first_positions = positions(&read_ply(&job.join(&first_name)));
    let second_positions = positions(&read_ply(&job.join(&second_name)));
    assert_position(first_positions[0], [1., 0., 0.]);
    let half = std::f64::consts::FRAC_1_SQRT_2;
    assert_position(second_positions[0], [half, half, 0.]);
}

fn split_deformed_names(shape: NodeId) -> (String, String) {
    (
        format!("skin_{shape}_standard.ply"),
        format!("skin_{shape}_mirrored.ply"),
    )
}

#[test]
fn mixed_uv_skinned_mesh_exports_one_deformed_ply_per_handedness() {
    let fixture = normal_mapped_fixture(mixed_uv_skinned_mesh(), 90.);
    let destination = fixture._temp.path().join("export");
    let scene = export_project(
        &fixture.snapshot,
        &fixture.store,
        &destination,
        None,
        || false,
    )
    .unwrap();
    let text = std::fs::read_to_string(scene).unwrap();
    let (standard_name, mirrored_name) = split_deformed_names(fixture.shape);

    assert!(
        destination.join(&standard_name).is_file(),
        "{standard_name}"
    );
    assert!(
        destination.join(&mirrored_name).is_file(),
        "{mirrored_name}"
    );
    assert!(!destination.join(deformed_name(fixture.shape)).exists());

    let lines = text.lines().collect::<Vec<_>>();
    let shapes = lines
        .iter()
        .enumerate()
        .filter(|(_, line)| line.starts_with("Shape \"plymesh\""))
        .collect::<Vec<_>>();
    assert_eq!(shapes.len(), 2, "{text}");
    assert!(
        shapes[0].1.contains(&format!("\"{standard_name}\"")),
        "{}",
        shapes[0].1
    );
    assert!(
        shapes[1].1.contains(&format!("\"{mirrored_name}\"")),
        "{}",
        shapes[1].1
    );
    assert_eq!(lines[shapes[0].0 - 1], "NamedMaterial \"Skin\"", "{text}");
    assert_eq!(
        lines[shapes[1].0 - 1],
        "NamedMaterial \"Skin:mirrored\"",
        "{text}"
    );

    let standard = read_ply(&destination.join(&standard_name));
    assert_eq!(standard.vertex_count(), 3);
    let standard_positions = positions(&standard);
    assert_position(standard_positions[0], [0., 0., 0.]);
    assert_position(standard_positions[1], [0., 1., 0.]);
    assert_position(standard_positions[2], [-1., 0., 0.]);

    let mirrored = read_ply(&destination.join(&mirrored_name));
    assert_eq!(mirrored.vertex_count(), 3);
    let mirrored_positions = positions(&mirrored);
    assert_position(mirrored_positions[0], [0., 2., 0.]);
    assert_position(mirrored_positions[1], [0., 3., 0.]);
    assert_position(mirrored_positions[2], [-1., 2., 0.]);
}

#[test]
fn standard_uv_skinned_mesh_still_exports_one_deformed_ply() {
    let fixture = normal_mapped_fixture(standard_uv_skinned_mesh(), 90.);
    let destination = fixture._temp.path().join("export");
    let scene = export_project(
        &fixture.snapshot,
        &fixture.store,
        &destination,
        None,
        || false,
    )
    .unwrap();
    let text = std::fs::read_to_string(scene).unwrap();
    let name = deformed_name(fixture.shape);
    let (standard_name, mirrored_name) = split_deformed_names(fixture.shape);

    assert!(destination.join(&name).is_file(), "{name}");
    assert!(!destination.join(&standard_name).exists());
    assert!(!destination.join(&mirrored_name).exists());
    assert_eq!(text.matches("Shape \"plymesh\"").count(), 1, "{text}");
    assert!(text.contains(&format!("\"{name}\"")), "{text}");
    assert!(!text.contains("Skin:mirrored"), "{text}");

    let deformed = read_ply(&destination.join(&name));
    let positions = positions(&deformed);
    assert_eq!(positions.len(), 3);
    assert_position(positions[0], [0., 1., 0.]);
    assert_position(positions[1], [-1., 0., 0.]);
    assert_position(positions[2], [0., 0., 0.]);
}

#[test]
fn a_shape_off_at_rest_but_keyed_on_is_written_deformed() {
    let fixture = fixture(true, 0.);
    let mut document = fixture.snapshot.document().clone();
    let scene_id = document.default_scene.unwrap();
    let mut scene = document.scenes[&scene_id].as_ref().clone();
    scene.nodes.get_mut(&fixture.shape).unwrap().active = false;
    document.scenes.insert(scene_id, std::sync::Arc::new(scene));
    let snapshot = project::ProjectSession::new(document).unwrap().snapshot();
    let mut poses = frame_poses(fixture.prepared.as_ref().unwrap(), 0.5, None);
    poses.start.active.insert(fixture.shape, true);
    let destination = fixture._temp.path().join("keyed-on");
    let scene = export_project(
        &snapshot,
        &fixture.store,
        &destination,
        Some(&poses),
        || false,
    )
    .unwrap();
    let name = deformed_name(fixture.shape);
    let text = std::fs::read_to_string(scene).unwrap();
    assert!(text.contains(&format!("\"{name}\"")), "{text}");
    let half = std::f64::consts::FRAC_1_SQRT_2;
    assert_position(
        positions(&read_ply(&destination.join(&name)))[0],
        [half, half, 0.],
    );
}
