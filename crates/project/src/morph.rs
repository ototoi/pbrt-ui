use crate::{NodeId, Vrm};
use mesh::{Mesh, Positions};
use std::collections::BTreeMap;

/// Apply glTF morph deltas before skinning.
pub fn apply_morph(mesh: &Mesh, weights: &[f32]) -> Mesh {
    let mut result = mesh.clone();
    for (index, target) in mesh.morph_targets.iter().enumerate() {
        let weight = weights.get(index).copied().unwrap_or(0.0);
        match &mut result.positions {
            Positions::F32(positions) => {
                for (position, delta) in positions.iter_mut().zip(&target.positions) {
                    for axis in 0..3 {
                        position[axis] += delta[axis] * weight;
                    }
                }
            }
            Positions::F64(positions) => {
                for (position, delta) in positions.iter_mut().zip(&target.positions) {
                    for axis in 0..3 {
                        position[axis] += f64::from(delta[axis] * weight);
                    }
                }
            }
        }
    }
    if let Some(normals) = &mut result.normals {
        for (index, target) in mesh.morph_targets.iter().enumerate() {
            let Some(deltas) = &target.normals else {
                continue;
            };
            let weight = weights.get(index).copied().unwrap_or(0.0);
            for (normal, delta) in normals.iter_mut().zip(deltas) {
                for axis in 0..3 {
                    normal[axis] += delta[axis] * weight;
                }
            }
        }
        for normal in normals {
            let length =
                (normal[0] * normal[0] + normal[1] * normal[1] + normal[2] * normal[2]).sqrt();
            if length.is_finite() && length > 0.0 {
                for value in normal {
                    *value /= length;
                }
            }
        }
    }
    result
}

/// Compose a shape's defaults with all expression binds that name it.
pub fn effective_morph_weights(
    node: NodeId,
    base: Option<&[f32]>,
    target_count: usize,
    vrms: &[(NodeId, &Vrm)],
    frame_weights: Option<&[f32]>,
    frame_expression_weights: Option<&BTreeMap<NodeId, BTreeMap<String, f32>>>,
) -> Vec<f32> {
    let mut result = vec![0.0; target_count];
    if let Some(base) = frame_weights.or(base) {
        for (dst, src) in result.iter_mut().zip(base) {
            *dst = *src;
        }
    }
    for (group, vrm) in vrms {
        let mut values = vrm.expression_weights.clone();
        // Keyed values of this VRM group win over its own values.
        if let Some(frame_values) = frame_expression_weights.and_then(|frame| frame.get(group)) {
            values.extend(
                frame_values
                    .iter()
                    .map(|(name, weight)| (name.clone(), *weight)),
            );
        }
        for (name, expression) in &vrm.expressions {
            let raw = values.get(name).copied().unwrap_or(0.0);
            values.insert(
                name.clone(),
                if expression.is_binary {
                    if raw > 0.5 { 1.0 } else { 0.0 }
                } else {
                    raw.clamp(0.0, 1.0)
                },
            );
        }
        let categories: [(&[&str], fn(&crate::VrmExpression) -> &String); 3] = [
            (&["blink", "blinkLeft", "blinkRight"], |e| &e.override_blink),
            (&["lookUp", "lookDown", "lookLeft", "lookRight"], |e| {
                &e.override_look_at
            }),
            (&["aa", "ih", "ou", "ee", "oh"], |e| &e.override_mouth),
        ];
        // VRM 1.0: each category is scaled once by 1 - the strongest
        // override, measured on the values before any override.
        let before = values.clone();
        for (names, override_mode) in categories {
            let amount = vrm
                .expressions
                .iter()
                .map(|(source, expression)| {
                    let value = before.get(source).copied().unwrap_or(0.0);
                    match override_mode(expression).as_str() {
                        "block" if value > 0.0 => 1.0,
                        "blend" => value,
                        _ => 0.0,
                    }
                })
                .fold(0.0_f32, f32::max);
            for name in names {
                if let Some(value) = values.get_mut(*name) {
                    *value *= 1.0 - amount;
                }
            }
        }
        for (name, expression) in &vrm.expressions {
            let value = values.get(name).copied().unwrap_or(0.0);
            for bind in &expression.binds {
                if bind.node == node && bind.index < target_count {
                    result[bind.index] += value * bind.weight;
                }
            }
        }
    }
    result
        .iter_mut()
        .for_each(|weight| *weight = weight.clamp(0.0, 1.0));
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{MorphBind, VrmExpression};
    use std::collections::BTreeMap;

    fn expression(bind: MorphBind, binary: bool, mouth: &str) -> VrmExpression {
        VrmExpression {
            binds: vec![bind],
            is_binary: binary,
            override_blink: "none".into(),
            override_look_at: "none".into(),
            override_mouth: mouth.into(),
        }
    }

    #[test]
    fn frame_morph_weights_replace_the_node_defaults() {
        let node = NodeId::new();
        let weights =
            effective_morph_weights(node, Some(&[0.1, 0.2]), 2, &[], Some(&[0.7, 0.8]), None);
        assert_eq!(weights, vec![0.7, 0.8]);
    }

    #[test]
    fn apply_morph_changes_positions_and_normalizes_normals() {
        let source = Mesh {
            positions: Positions::F32(vec![[1.0, 0.0, 0.0]]),
            normals: Some(vec![[0.0, 1.0, 0.0]]),
            morph_targets: vec![mesh::MorphTarget {
                name: "move".into(),
                positions: vec![[0.0, 2.0, 0.0]],
                normals: Some(vec![[0.0, 1.0, 0.0]]),
            }],
            ..Mesh::default()
        };
        let actual = apply_morph(&source, &[0.5]);
        assert_eq!(actual.positions, Positions::F32(vec![[1.0, 1.0, 0.0]]));
        assert_eq!(actual.normals, Some(vec![[0.0, 1.0, 0.0]]));
    }

    #[test]
    fn effective_weights_apply_binary_and_mouth_blend_override() {
        let node = NodeId::new();
        let mut expressions = BTreeMap::new();
        expressions.insert(
            "happy".into(),
            expression(
                MorphBind {
                    node,
                    index: 0,
                    weight: 0.5,
                },
                true,
                "blend",
            ),
        );
        expressions.insert(
            "aa".into(),
            expression(
                MorphBind {
                    node,
                    index: 1,
                    weight: 0.8,
                },
                false,
                "none",
            ),
        );
        let vrm = Vrm {
            spec_version: "1.0".into(),
            humanoid: BTreeMap::new(),
            meta: Default::default(),
            expressions,
            expression_weights: BTreeMap::from([("happy".into(), 0.7), ("aa".into(), 0.8)]),
            spring_bone: None,
            node_constraints: Vec::new(),
        };
        let weights = effective_morph_weights(
            node,
            Some(&[0.1, 0.1]),
            2,
            &[(NodeId::new(), &vrm)],
            None,
            None,
        );
        assert_eq!(weights, vec![0.6, 0.1]);
    }

    #[test]
    fn block_override_suppresses_blink_expressions() {
        let node = NodeId::new();
        let mut happy = expression(
            MorphBind {
                node,
                index: 0,
                weight: 1.0,
            },
            false,
            "none",
        );
        happy.override_blink = "block".into();
        let mut expressions = BTreeMap::new();
        expressions.insert("happy".into(), happy);
        expressions.insert(
            "blink".into(),
            expression(
                MorphBind {
                    node,
                    index: 1,
                    weight: 1.0,
                },
                false,
                "none",
            ),
        );
        let vrm = Vrm {
            spec_version: "1.0".into(),
            humanoid: BTreeMap::new(),
            meta: Default::default(),
            expressions,
            expression_weights: BTreeMap::from([("happy".into(), 1.0), ("blink".into(), 0.9)]),
            spring_bone: None,
            node_constraints: Vec::new(),
        };
        assert_eq!(
            effective_morph_weights(node, None, 2, &[(NodeId::new(), &vrm)], None, None),
            vec![1.0, 0.0]
        );
    }

    #[test]
    fn overrides_take_the_strongest_amount_once() {
        let node = NodeId::new();
        let mut expressions = BTreeMap::new();
        for (name, index) in [("happy", 0), ("sad", 1)] {
            let mut source = expression(
                MorphBind {
                    node,
                    index,
                    weight: 0.0,
                },
                false,
                "blend",
            );
            source.override_mouth = "blend".into();
            expressions.insert(name.to_owned(), source);
        }
        expressions.insert(
            "aa".into(),
            expression(
                MorphBind {
                    node,
                    index: 2,
                    weight: 1.0,
                },
                false,
                "none",
            ),
        );
        let vrm = Vrm {
            spec_version: "1.0".into(),
            humanoid: BTreeMap::new(),
            meta: Default::default(),
            expressions,
            expression_weights: BTreeMap::from([
                ("happy".into(), 0.5),
                ("sad".into(), 0.25),
                ("aa".into(), 1.0),
            ]),
            spring_bone: None,
            node_constraints: Vec::new(),
        };
        // 1 - max(0.5, 0.25) = 0.5; a product would give 0.375.
        assert_eq!(
            effective_morph_weights(node, None, 3, &[(NodeId::new(), &vrm)], None, None),
            vec![0.0, 0.0, 0.5]
        );
    }
}
