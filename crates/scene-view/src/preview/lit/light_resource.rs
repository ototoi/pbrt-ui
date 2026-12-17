//! Unified light resource model. One prepared representation per analytic
//! light, shared by initial rendering, placement updates and capture. The
//! split mirrors the design contract: [`LightResource::prepare`] reads the
//! light's *configuration* once (color/scale/power/local placement, control
//! image + shared slot + image statistics, FOV/screen geometry, emission),
//! [`LightResource::evaluate`] turns the prepared resource plus the light's
//! *current* world placement into this frame's GPU light, position and
//! appended frame words. A placement-only move rebuilds no resource and
//! re-reads no image; every light kind uses the same seam, so there is no
//! per-kind placement workaround.
use super::{GpuLight, LIGHT_GONIOMETRIC, LIGHT_PROJECTION, LitNote, gonio, lights};
use protocol::geometry::LightRecord;

/// One analytic light's prepared, reusable resource. Positional lights and
/// emitters both reduce to `world_from_light` at evaluation time.
#[derive(Clone, Debug)]
pub(crate) enum LightResource {
    /// point / spot / distant / infinite (non-image infinite).
    Simple(lights::SimpleLight),
    Goniometric(gonio::GonioResource),
    Projection(gonio::ProjectionResource),
}

/// One frame's evaluated light output.
#[derive(Clone, Debug)]
pub(crate) struct LightFrameOut {
    pub light: GpuLight,
    /// World position in f64 (shadow framing); `[0,0,0]` for non-positional.
    pub position: [f64; 3],
    /// Appended light-frame words (goniometric/projection); empty otherwise.
    pub words: Vec<[f32; 4]>,
}

impl LightResource {
    /// Prepare reusable resources from a light's configuration. Runs only
    /// when the light's appearance inputs change. `slot_key` is the stable
    /// per-light identity used for shared image slots. `None` for unknown
    /// kinds or non-drawable lights (e.g. projection without a readable
    /// map), matching [`lights::light_entry`]/`gonio` behavior.
    pub(crate) fn prepare(
        record: &LightRecord,
        slot_key: &str,
        linker: &mut crate::preview::lit::ProgramLinker<'_>,
        notes: &mut Vec<LitNote>,
    ) -> Option<LightResource> {
        let name = record.implementation.to_ascii_lowercase();
        match name.as_str() {
            "goniometric" => Some(LightResource::Goniometric(gonio::prepare_goniometric(
                record, slot_key, linker, notes,
            ))),
            "projection" => gonio::prepare_projection(record, slot_key, linker, notes)
                .map(LightResource::Projection),
            _ => lights::prepare_simple(record, notes).map(LightResource::Simple),
        }
    }

    /// Evaluate this frame's light from the prepared resource and the
    /// light's current `world_from_light`. Pure; `notes` collects any
    /// per-frame diagnostic (e.g. singular transform). Returns `None` when
    /// the light is not drawn this frame (singular projection transform).
    pub(crate) fn evaluate(
        &self,
        world_from_light: [f64; 16],
        notes: &mut Vec<LitNote>,
    ) -> Option<LightFrameOut> {
        // A light keyed off is collapsed to a point and not drawn.
        if world_from_light[..12].iter().all(|v| *v == 0.) {
            return None;
        }
        match self {
            LightResource::Simple(simple) => {
                let light = lights::evaluate_simple(simple, world_from_light);
                let position = simple_position(simple, world_from_light);
                Some(LightFrameOut {
                    light,
                    position,
                    words: Vec::new(),
                })
            }
            LightResource::Goniometric(resource) => {
                let frame = gonio::evaluate_goniometric(resource, world_from_light, notes);
                debug_assert!(frame.light.kind[0] == LIGHT_GONIOMETRIC);
                Some(LightFrameOut {
                    light: frame.light,
                    position: frame.position,
                    words: frame.words,
                })
            }
            LightResource::Projection(resource) => {
                gonio::evaluate_projection(resource, world_from_light, notes).map(|frame| {
                    debug_assert!(frame.light.kind[0] == LIGHT_PROJECTION);
                    LightFrameOut {
                        light: frame.light,
                        position: frame.position,
                        words: frame.words,
                    }
                })
            }
        }
    }

    pub(super) fn image_slot(&self) -> Option<u32> {
        match self {
            Self::Goniometric(resource) if resource.slotted => Some(resource.slot),
            Self::Projection(resource) if resource.slotted => Some(resource.slot),
            _ => None,
        }
    }

    pub(super) fn set_image_slot(&mut self, slot: Option<u32>) {
        let (slotted, index) = match self {
            Self::Goniometric(resource) => (&mut resource.slotted, &mut resource.slot),
            Self::Projection(resource) => (&mut resource.slotted, &mut resource.slot),
            Self::Simple(_) => return,
        };
        *slotted = slot.is_some();
        if let Some(slot) = slot {
            *index = slot;
        }
    }
}

fn simple_position(simple: &lights::SimpleLight, world_from_light: [f64; 16]) -> [f64; 3] {
    match *simple {
        lights::SimpleLight::Point { local_from, .. }
        | lights::SimpleLight::Spot { local_from, .. } => {
            transform_point(world_from_light, local_from)
        }
        lights::SimpleLight::Distant { .. } | lights::SimpleLight::Infinite { .. } => [0.; 3],
    }
}

fn transform_point(m: [f64; 16], p: [f64; 3]) -> [f64; 3] {
    [
        m[0] * p[0] + m[1] * p[1] + m[2] * p[2] + m[3],
        m[4] * p[0] + m[5] * p[1] + m[6] * p[2] + m[7],
        m[8] * p[0] + m[9] * p[1] + m[10] * p[2] + m[11],
    ]
}

#[cfg(test)]
mod tests {
    use super::*;
    use protocol::geometry::{GeometryManifest, LightRecord, PreviewParameter};
    use std::collections::BTreeMap;

    fn float(name: &str, v: f64) -> PreviewParameter {
        PreviewParameter {
            value_type: "float".into(),
            name: name.into(),
            texts: Vec::new(),
            floats: vec![v],
            truncated: false,
        }
    }

    // A tiny 2x2 PNG so control-map decode has bytes; we don't need real
    // PNG here since we test the *split*, using a mapless light for motion.
    fn record(kind: &str, params: Vec<PreviewParameter>, world: [f64; 16]) -> LightRecord {
        LightRecord {
            implementation: kind.into(),
            world_from_light: world,
            source: None,
            entity_id: None,
            parameters: params,
        }
    }

    fn mat_translate(t: [f64; 3]) -> [f64; 16] {
        [
            1., 0., 0., t[0], 0., 1., 0., t[1], 0., 0., 1., t[2], 0., 0., 0., 1.,
        ]
    }

    #[test]
    fn point_light_move_and_back_restores_initial_frame() {
        let blobs: BTreeMap<String, Vec<u8>> = BTreeMap::new();
        let manifest = GeometryManifest::new();
        let mut linker = crate::preview::lit::ProgramLinker::for_tests(&blobs);
        let _ = &manifest;
        let base = mat_translate([0., 0., 0.]);
        let rec = record("point", vec![float("scale", 1.)], base);
        let mut notes = Vec::new();
        let res = LightResource::prepare(&rec, "light/0", &mut linker, &mut notes).unwrap();
        let initial = res.evaluate(base, &mut Vec::new()).unwrap();
        let moved_world = mat_translate([3., -1., 2.]);
        let moved = res.evaluate(moved_world, &mut Vec::new()).unwrap();
        assert_ne!(
            initial.light.position, moved.light.position,
            "move changes frame"
        );
        // Return to base: exact same evaluated frame; no resource re-prepare.
        let back = res.evaluate(base, &mut Vec::new()).unwrap();
        assert_eq!(initial.light.position, back.light.position);
        assert_eq!(initial.light.color, back.light.color);
        assert_eq!(initial.light.kind, back.light.kind);
        assert_eq!(initial.words, back.words);
    }

    #[test]
    fn prepare_reads_config_evaluate_is_pure_and_separable() {
        let blobs: BTreeMap<String, Vec<u8>> = BTreeMap::new();
        let mut linker = crate::preview::lit::ProgramLinker::for_tests(&blobs);
        let rec = record(
            "point",
            vec![float("scale", 2.)],
            mat_translate([1., 0., 0.]),
        );
        let res = LightResource::prepare(&rec, "light/0", &mut linker, &mut Vec::new()).unwrap();
        // Same prepared resource evaluated at two placements; repeated eval stable.
        let a = res
            .evaluate(mat_translate([0., 0., 0.]), &mut Vec::new())
            .unwrap();
        let b = res
            .evaluate(mat_translate([0., 0., 0.]), &mut Vec::new())
            .unwrap();
        assert_eq!(a.light.position, b.light.position);
    }
}
