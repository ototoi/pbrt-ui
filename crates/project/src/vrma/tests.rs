use super::*;

fn rot(degrees: f64, axis: [f64; 3]) -> Mat4 {
    Mat4::rotation(degrees, axis[0], axis[1], axis[2])
}

fn keys(values: &[Vec<f64>]) -> VrmaKeys {
    VrmaKeys {
        interpolation: AnimationInterpolation::Linear,
        keys: values
            .iter()
            .enumerate()
            .map(|(i, value)| AnimationKey {
                time_seconds: i as f64,
                value: value.clone(),
                in_tangent: None,
                out_tangent: None,
            })
            .collect(),
    }
}

fn same_rotation(a: &[f64], b: [f64; 4]) -> bool {
    let dot: f64 = a.iter().zip(b).map(|(x, y)| x * y).sum();
    (dot.abs() - 1.0).abs() < 1e-9
}

fn target(bones: Vec<(&str, RestBone)>) -> RetargetTarget {
    RetargetTarget {
        binding: "Model".into(),
        bones: bones
            .into_iter()
            .map(|(name, rest)| {
                (
                    name.to_owned(),
                    TargetBone {
                        path: vec![name.to_owned()],
                        rest,
                    },
                )
            })
            .collect(),
        unaddressable: BTreeSet::new(),
        expressions: BTreeSet::from(["happy".to_owned()]),
    }
}

#[test]
fn source_rest_pose_becomes_target_rest_pose() {
    // Source upper arm rests rotated 90° about Z under an identity parent;
    // the target's rests at identity under a parent turned 30° about Y.
    let source_local = rot(90.0, [0., 0., 1.]);
    let target_parent = rot(30.0, [0., 1., 0.]);
    let motion = VrmaMotion {
        bones: BTreeMap::from([(
            "leftUpperArm".to_owned(),
            RestBone {
                world: source_local,
                parent_frame: Mat4::identity(),
            },
        )]),
        rotations: BTreeMap::from([(
            "leftUpperArm".to_owned(),
            keys(&[rotation_of(&source_local).to_vec()]),
        )]),
        ..Default::default()
    };
    let target = target(vec![(
        "leftUpperArm",
        RestBone {
            world: target_parent,
            parent_frame: target_parent,
        },
    )]);
    let (clip, report) = retarget(&motion, &target);
    assert!(report.missing_bones.is_empty());
    assert!(same_rotation(
        &clip.channels[0].keys[0].value,
        [0., 0., 0., 1.]
    ));
}

#[test]
fn a_turn_from_rest_turns_the_target_the_same_way_in_model_space() {
    // The source bone turns 45° about model X away from its rest; the target
    // bone, with a different rest, must reach the same model-space turn.
    let source_rest = rot(90.0, [0., 0., 1.]);
    let turn = rot(45.0, [1., 0., 0.]);
    let animated = turn.compose(source_rest);
    let target_parent = rot(30.0, [0., 1., 0.]);
    let target_rest_local = rot(-20.0, [0., 0., 1.]);
    let target_world = target_parent.compose(target_rest_local);
    let motion = VrmaMotion {
        bones: BTreeMap::from([(
            "head".to_owned(),
            RestBone {
                world: source_rest,
                parent_frame: Mat4::identity(),
            },
        )]),
        rotations: BTreeMap::from([("head".to_owned(), keys(&[rotation_of(&animated).to_vec()]))]),
        ..Default::default()
    };
    let target = target(vec![(
        "head",
        RestBone {
            world: target_world,
            parent_frame: target_parent,
        },
    )]);
    let (clip, _) = retarget(&motion, &target);
    let local = clip.channels[0].keys[0].value.clone();
    let world = target_parent.compose(quaternion_matrix([local[0], local[1], local[2], local[3]]));
    assert!(same_rotation(
        &rotation_of(&world),
        rotation_of(&turn.compose(target_world))
    ));
}

#[test]
fn hips_translation_scales_by_hips_height() {
    let motion = VrmaMotion {
        bones: BTreeMap::from([(
            "hips".to_owned(),
            RestBone {
                world: Mat4::translation(0., 1.0, 0.),
                parent_frame: Mat4::identity(),
            },
        )]),
        hips_translation: Some(keys(&[vec![0., 1.0, 0.], vec![0.5, 1.0, 0.]])),
        ..Default::default()
    };
    // The target's hips sit at 0.8 under a parent offset by 0.1.
    let target = target(vec![(
        "hips",
        RestBone {
            world: Mat4::translation(0., 0.8, 0.),
            parent_frame: Mat4::translation(0., 0.1, 0.),
        },
    )]);
    let (clip, _) = retarget(&motion, &target);
    let values = clip.channels[0]
        .keys
        .iter()
        .map(|key| key.value.clone())
        .collect::<Vec<_>>();
    for (value, expected) in values.iter().zip([[0., 0.7, 0.], [0.4, 0.7, 0.]]) {
        for (a, b) in value.iter().zip(expected) {
            assert!((a - b).abs() < 1e-9, "{values:?}");
        }
    }
}

#[test]
fn hips_at_the_target_origin_keep_the_motion_unscaled() {
    let motion = VrmaMotion {
        bones: BTreeMap::from([(
            "hips".to_owned(),
            RestBone {
                world: Mat4::translation(0., 1.0, 0.),
                parent_frame: Mat4::identity(),
            },
        )]),
        hips_translation: Some(keys(&[vec![0., 1.0, 0.], vec![0.5, 1.0, 0.]])),
        ..Default::default()
    };
    // A model whose origin is its hips: height 0 must not collapse the keys.
    let target = target(vec![(
        "hips",
        RestBone {
            world: Mat4::identity(),
            parent_frame: Mat4::identity(),
        },
    )]);
    let (clip, _) = retarget(&motion, &target);
    let values = clip.channels[0]
        .keys
        .iter()
        .map(|key| key.value.clone())
        .collect::<Vec<_>>();
    for (value, expected) in values.iter().zip([[0., 1.0, 0.], [0.5, 1.0, 0.]]) {
        for (a, b) in value.iter().zip(expected) {
            assert!((a - b).abs() < 1e-9, "{values:?}");
        }
    }
}

#[test]
fn missing_bones_and_expressions_are_reported() {
    let motion = VrmaMotion {
        rotations: BTreeMap::from([("leftToes".to_owned(), keys(&[vec![0., 0., 0., 1.]]))]),
        expressions: BTreeMap::from([
            ("happy".to_owned(), keys(&[vec![1.0]])),
            ("sad".to_owned(), keys(&[vec![1.0]])),
        ]),
        ..Default::default()
    };
    let (clip, report) = retarget(&motion, &target(Vec::new()));
    assert_eq!(report.missing_bones, ["leftToes"]);
    assert_eq!(report.missing_expressions, ["sad"]);
    assert_eq!(clip.channels.len(), 1);
    assert_eq!(clip.channels[0].expression.as_deref(), Some("happy"));
}

#[test]
fn hips_height_ignores_a_sideways_offset() {
    // Equal heights, the target's hips offset sideways: a rest key stays put.
    let motion = VrmaMotion {
        bones: BTreeMap::from([(
            "hips".to_owned(),
            RestBone {
                world: Mat4::translation(0., 1.0, 0.),
                parent_frame: Mat4::identity(),
            },
        )]),
        hips_translation: Some(keys(&[vec![0., 1.0, 0.]])),
        ..Default::default()
    };
    let target = target(vec![(
        "hips",
        RestBone {
            world: Mat4::translation(0.5, 1.0, 0.),
            parent_frame: Mat4::identity(),
        },
    )]);
    let (clip, _) = retarget(&motion, &target);
    let value = &clip.channels[0].keys[0].value;
    assert!((value[1] - 1.0).abs() < 1e-9, "{value:?}");
}

#[test]
fn bones_the_model_cannot_address_are_reported_apart_from_missing_ones() {
    let motion = VrmaMotion {
        rotations: BTreeMap::from([
            ("leftToes".to_owned(), keys(&[vec![0., 0., 0., 1.]])),
            ("spine".to_owned(), keys(&[vec![0., 0., 0., 1.]])),
        ]),
        ..Default::default()
    };
    let mut target = target(Vec::new());
    target.unaddressable.insert("spine".to_owned());
    let (_, report) = retarget(&motion, &target);
    assert_eq!(report.missing_bones, ["leftToes"]);
    assert_eq!(report.unaddressable_bones, ["spine"]);
}
