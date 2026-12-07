//! Preview near/far selection and its per-project desktop UI sidecar.
//!
//! The sidecar lives beside the project's other desktop UI state in
//! `.pbrtui/`; it is deliberately not part of the project format.

use protocol::geometry::Bounds;
use serde_json::{Value, json};
use std::path::{Path, PathBuf};

fn valid_manual(near: f64, far: f64) -> bool {
    near.is_finite() && far.is_finite() && near > 0. && far > near
}

pub const FILE_NAME: &str = "preview-clipping.json";
const VERSION: u32 = 1;

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub enum PreviewClipping {
    #[default]
    Auto,
    Manual {
        near: f64,
        far: f64,
    },
}

impl PreviewClipping {
    /// Validate `0 < near < far`, both finite.
    pub fn manual(near: f64, far: f64) -> Result<Self, String> {
        if valid_manual(near, far) {
            Ok(Self::Manual { near, far })
        } else {
            Err("near and far must be finite, with 0 < near < far".into())
        }
    }

    /// The near/far for this setting. Invalid manual values (only reachable
    /// by constructing the enum directly) fall back to Auto.
    pub fn resolve(self, eye: [f64; 3], target: [f64; 3], bounds: Option<&Bounds>) -> (f64, f64) {
        match self {
            Self::Auto => auto_for_view(eye, target, bounds),
            Self::Manual { near, far } if valid_manual(near, far) => (near, far),
            Self::Manual { .. } => auto_for_view(eye, target, bounds),
        }
    }
}

/// Auto clipping for a camera at `eye` looking at `target`.
///
/// Depths are measured along the camera's forward direction rather than as
/// Euclidean eye-to-center distance: after a pan the eye can be far off to
/// the side of the bounds, and that distance would push the near plane into
/// geometry that is still in front of the camera.
pub fn auto_for_view(eye: [f64; 3], target: [f64; 3], bounds: Option<&Bounds>) -> (f64, f64) {
    let (center, radius) = bounds
        .map(|bounds| (bounds.center(), bounds.half_diagonal().max(1e-3)))
        .unwrap_or(([0.; 3], 1.));
    let forward: [f64; 3] = std::array::from_fn(|axis| target[axis] - eye[axis]);
    let forward_length = forward
        .iter()
        .map(|value| value * value)
        .sum::<f64>()
        .sqrt();
    let center_depth = if forward_length.is_finite() && forward_length > 0. {
        (0..3)
            .map(|axis| (center[axis] - eye[axis]) * forward[axis])
            .sum::<f64>()
            / forward_length
    } else {
        // No usable view direction: the eye-to-center distance is the depth
        // when the camera looks at the bounds centre.
        (0..3)
            .map(|axis| (eye[axis] - center[axis]).powi(2))
            .sum::<f64>()
            .sqrt()
    };
    // The bounds' bounding sphere contains every scene point, so the near
    // and far planes bracket its view-space depth from any eye. The margin
    // keeps the bounds inside the depth range after f32 projection rounding.
    let far = (center_depth + radius * 2.).max(radius * 2.);
    // Reversed-Z with a 32-bit float depth buffer stays precise at a 1e5
    // near/far ratio; the 0.001 floor keeps very small scenes usable. When
    // the eye is inside the bounds the depth term is negative and this floor
    // is the near plane.
    let near_floor = (far * 1e-5).max(0.001);
    ((center_depth - radius * 2.).max(near_floor), far)
}

/// The per-project desktop UI sidecar path.
pub fn file_path(project_folder: &Path) -> PathBuf {
    project_folder.join(".pbrtui").join(FILE_NAME)
}

pub fn load(path: &Path) -> PreviewClipping {
    let Ok(bytes) = std::fs::read(path) else {
        return PreviewClipping::Auto;
    };
    let Ok(value) = serde_json::from_slice::<Value>(&bytes) else {
        return PreviewClipping::Auto;
    };
    if value.get("version").and_then(Value::as_u64) != Some(u64::from(VERSION)) {
        return PreviewClipping::Auto;
    }
    match value.get("mode").and_then(Value::as_str) {
        Some("auto") => PreviewClipping::Auto,
        Some("manual") => {
            let near = value.get("near").and_then(Value::as_f64);
            let far = value.get("far").and_then(Value::as_f64);
            match (near, far) {
                (Some(near), Some(far)) => PreviewClipping::manual(near, far).unwrap_or_default(),
                _ => PreviewClipping::Auto,
            }
        }
        _ => PreviewClipping::Auto,
    }
}

pub fn save(path: &Path, clipping: PreviewClipping) -> std::io::Result<()> {
    let value = match clipping {
        PreviewClipping::Manual { near, far } if valid_manual(near, far) => json!({
            "version": VERSION,
            "mode": "manual",
            "near": near,
            "far": far,
        }),
        _ => json!({"version": VERSION, "mode": "auto"}),
    };
    let parent = path.parent().ok_or(std::io::ErrorKind::InvalidInput)?;
    std::fs::create_dir_all(parent)?;
    let temporary = path.with_extension(format!("{}.tmp", uuid::Uuid::new_v4()));
    let bytes = serde_json::to_vec_pretty(&value).map_err(std::io::Error::other)?;
    std::fs::write(&temporary, bytes)?;
    if let Err(error) = std::fs::rename(&temporary, path) {
        let _ = std::fs::remove_file(temporary);
        return Err(error);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn manual_clipping_requires_finite_ordered_positive_planes() {
        assert_eq!(
            PreviewClipping::manual(0.1, 100.),
            Ok(PreviewClipping::Manual {
                near: 0.1,
                far: 100.
            })
        );
        for (near, far) in [
            (0., 1.),
            (-1., 1.),
            (1., 1.),
            (2., 1.),
            (f64::NAN, 1.),
            (0.1, f64::NAN),
            (f64::INFINITY, 100.),
            (0.1, f64::INFINITY),
        ] {
            assert!(
                PreviewClipping::manual(near, far).is_err(),
                "near={near} far={far}"
            );
        }
    }

    #[test]
    fn manual_clipping_resolves_to_its_exact_values() {
        let clipping = PreviewClipping::manual(0.05, 42.).unwrap();
        assert_eq!(clipping.resolve([0.; 3], [0., 0., -1.], None), (0.05, 42.));
    }

    #[test]
    fn auto_clipping_uses_view_depth_when_the_scene_is_off_axis() {
        let bounds = Bounds {
            min: [-1., -1., -1.],
            max: [1., 1., 1.],
        };
        // Panning keeps the view direction but moves the eye off to the side
        // of the bounds. The eye is ~107.7 from the bounds centre, while the
        // scene's view-space depths are 99..=101.
        let (near, far) = auto_for_view([40., 0., 100.], [40., 0., 0.], Some(&bounds));
        assert!(near <= 99., "near={near}");
        assert!(far >= 101., "far={far}");
        assert!(near > 0. && near < far);
    }

    #[test]
    fn clipping_sidecar_round_trips_per_project_and_defaults_to_auto() {
        let directory = tempfile::tempdir().unwrap();
        let project_a = directory.path().join("A");
        let project_b = directory.path().join("B");
        let path_a = file_path(&project_a);
        let path_b = file_path(&project_b);
        assert_ne!(path_a, path_b);
        assert_eq!(load(&path_a), PreviewClipping::Auto);

        let manual = PreviewClipping::manual(0.02, 250.).unwrap();
        save(&path_a, manual).unwrap();
        assert_eq!(load(&path_a), manual);
        assert_eq!(load(&path_b), PreviewClipping::Auto);

        save(&path_a, PreviewClipping::Auto).unwrap();
        assert_eq!(load(&path_a), PreviewClipping::Auto);
    }

    #[test]
    fn malformed_or_invalid_clipping_sidecars_fall_back_to_auto() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join(FILE_NAME);
        for contents in [
            &b"not json"[..],
            &br#"{"version":2,"mode":"auto"}"#[..],
            &br#"{"version":1,"mode":"manual","near":0.0,"far":10.0}"#[..],
            &br#"{"version":1,"mode":"manual","near":0.1}"#[..],
            &br#"{"version":1,"mode":"unknown"}"#[..],
        ] {
            std::fs::write(&path, contents).unwrap();
            assert_eq!(
                load(&path),
                PreviewClipping::Auto,
                "{}",
                String::from_utf8_lossy(contents)
            );
        }
    }
}
