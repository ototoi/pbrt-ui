//! Dock layout version 5: the default arrangement and where a closed panel
//! comes back. Pure so the rules can be tested without a window.
use super::PanelKind;
use gpui_kit::base::Placement;
use gpui_kit::component::dock::DockPlacement;
use serde_json::{Value, json};
use std::path::Path;

/// Saved layouts from version 4 or earlier reset to the default arrangement.
pub const LAYOUT_VERSION: usize = 6;

pub fn accepts_saved_layout(version: Option<usize>) -> bool {
    version == Some(LAYOUT_VERSION)
}

/// The Scene panel is the only native viewport today. Keep its preference in
/// a sibling file to `layout.json`, keyed by viewport name so additional
/// viewport panels can retain independent state later.
pub fn overlays_visible(bytes: &[u8], viewport: &str) -> Option<bool> {
    viewport_flag(bytes, viewport, "overlays")
}

/// Whether the Scene viewport's snap toggle is on. Missing means the
/// caller's default (off, which keeps Ctrl as the temporary snap).
pub fn snapping_enabled(bytes: &[u8], viewport: &str) -> Option<bool> {
    viewport_flag(bytes, viewport, "snapping")
}

fn viewport_flag(bytes: &[u8], viewport: &str, key: &str) -> Option<bool> {
    let value: Value = serde_json::from_slice(bytes).ok()?;
    (value["version"] == 1)
        .then(|| value["viewports"][viewport][key].as_bool())
        .flatten()
}

pub fn save_overlays(path: &Path, viewport: &str, visible: bool) -> std::io::Result<()> {
    save_viewport_flag(path, viewport, "overlays", visible)
}

pub fn save_snapping(path: &Path, viewport: &str, enabled: bool) -> std::io::Result<()> {
    save_viewport_flag(path, viewport, "snapping", enabled)
}

fn save_viewport_flag(path: &Path, viewport: &str, key: &str, value: bool) -> std::io::Result<()> {
    let mut root = std::fs::read(path)
        .ok()
        .and_then(|bytes| serde_json::from_slice::<Value>(&bytes).ok())
        .filter(|value| value["version"] == 1)
        .unwrap_or_else(|| json!({"version": 1, "viewports": {}}));
    root["viewports"][viewport][key] = json!(value);
    let parent = path.parent().ok_or(std::io::ErrorKind::InvalidInput)?;
    std::fs::create_dir_all(parent)?;
    let temporary = path.with_extension(format!("{}.tmp", uuid::Uuid::new_v4()));
    let bytes = serde_json::to_vec_pretty(&root).map_err(std::io::Error::other)?;
    std::fs::write(&temporary, bytes)?;
    std::fs::rename(temporary, path)
}

/// The tab groups of the default arrangement. Side panels live in the dock
/// area's side docks, which sit outside the center's split tree: emptying one
/// never flattens the splits around Scene and Render, so a reopened panel
/// always has its default place.
///
/// ```text
/// left dock 235px   center: h_split            right dock 330px
/// tabs[Hierarchy]   ├─ v_split                 tabs[Inspector]
///                   │  ├─ tabs[Scene]
///                   │  └─ tabs[Timeline]
///                   └─ tabs[Render]
///                   bottom dock 260px: tabs[Contents, Console, Jobs]
/// ```
pub const DEFAULT_GROUPS: [&[PanelKind]; 6] = [
    &[PanelKind::Hierarchy],
    &[PanelKind::Scene],
    // Below Scene so clips can be dragged in from Contents.
    &[PanelKind::Timeline],
    &[PanelKind::Render],
    &[PanelKind::Contents, PanelKind::Console, PanelKind::Jobs],
    &[PanelKind::Inspector],
];

pub use protocol::commands::LayoutPreset;

/// The Timeline's default height under Scene.
pub const TIMELINE_HEIGHT: f32 = 200.;

/// What a preset changes: only sizes, so every panel keeps its default place
/// and a closed panel still comes back there.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PresetSizes {
    pub timeline_height: f32,
    pub bottom_dock: f32,
    /// Render's share of the center's width; `None` splits it evenly.
    pub render_share: Option<f32>,
}

/// The Scene column's and the Render panel's widths in a window
/// `window_width` wide: Render's share of what the side docks leave to the
/// center, Scene the rest. A share scales with the window, so Render is
/// wider than in Default on any screen.
pub fn center_widths(sizes: PresetSizes, window_width: f32) -> Option<(f32, f32)> {
    let sides = [DockPlacement::Left, DockPlacement::Right]
        .map(|side| dock_size(side).unwrap_or(0.))
        .iter()
        .sum::<f32>();
    let center = (window_width - sides).max(0.);
    sizes
        .render_share
        .map(|share| (center * (1. - share), center * share))
}

pub fn preset_sizes(preset: LayoutPreset) -> PresetSizes {
    let bottom = dock_size(DockPlacement::Bottom).expect("the bottom dock has a size");
    match preset {
        LayoutPreset::Default => PresetSizes {
            timeline_height: TIMELINE_HEIGHT,
            bottom_dock: bottom,
            render_share: None,
        },
        // About six track rows; Scene takes most of the width, since the
        // animation is watched there and Render sits idle while keying.
        LayoutPreset::Animation => PresetSizes {
            timeline_height: 420.,
            bottom_dock: 180.,
            render_share: Some(0.35),
        },
        LayoutPreset::Render => PresetSizes {
            timeline_height: 140.,
            bottom_dock: bottom,
            render_share: Some(0.65),
        },
    }
}

/// Panels sharing `kind`'s default tab group, in group order.
pub fn default_siblings(kind: PanelKind) -> Vec<PanelKind> {
    DEFAULT_GROUPS
        .iter()
        .find(|group| group.contains(&kind))
        .map(|group| {
            group
                .iter()
                .copied()
                .filter(|other| *other != kind)
                .collect()
        })
        .unwrap_or_default()
}

/// Where a panel lives in the default arrangement: the center, or a side dock.
pub fn home(kind: PanelKind) -> DockPlacement {
    match kind {
        PanelKind::Hierarchy => DockPlacement::Left,
        PanelKind::Inspector => DockPlacement::Right,
        PanelKind::Contents | PanelKind::Console | PanelKind::Jobs => DockPlacement::Bottom,
        PanelKind::Scene | PanelKind::Render | PanelKind::Timeline => DockPlacement::Center,
    }
}

/// A side dock's default extent, used when the default arrangement or a
/// reopened panel creates it.
pub fn dock_size(placement: DockPlacement) -> Option<f32> {
    match placement {
        DockPlacement::Left => Some(235.),
        DockPlacement::Right => Some(330.),
        // Tall enough for the Contents search, path and one row of named items.
        DockPlacement::Bottom => Some(260.),
        DockPlacement::Center => None,
    }
}

/// Where a reopened panel goes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Reopen {
    /// Into the tab group holding this default sibling.
    JoinGroupOf(PanelKind),
    /// Into the side dock's first tab group, creating the dock if needed.
    Dock(DockPlacement),
    /// Split beside this center panel.
    Beside(PanelKind, Placement),
    /// A new tab in the center.
    Center,
}

/// A closed panel comes back to its default place, as in Unity: its home side
/// dock (beside a default sibling still there), or beside the other center
/// panel. A sibling the user moved elsewhere is not followed. `location`
/// answers where an open panel lives now, `None` when closed.
pub fn reopen(kind: PanelKind, location: impl Fn(PanelKind) -> Option<DockPlacement>) -> Reopen {
    match home(kind) {
        DockPlacement::Center => {
            let (other, placement) = match kind {
                PanelKind::Scene => (PanelKind::Render, Placement::Left),
                PanelKind::Timeline => (PanelKind::Scene, Placement::Bottom),
                _ => (PanelKind::Scene, Placement::Right),
            };
            if location(other) == Some(DockPlacement::Center) {
                Reopen::Beside(other, placement)
            } else {
                Reopen::Center
            }
        }
        side => default_siblings(kind)
            .into_iter()
            .find(|sibling| location(*sibling) == Some(side))
            .map_or(Reopen::Dock(side), Reopen::JoinGroupOf),
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn the_animation_preset_fits_six_track_rows_and_widens_scene() {
        use crate::editor::timeline::{ROW_HEIGHT, RULER_HEIGHT};
        let default = preset_sizes(LayoutPreset::Default).timeline_height;
        let animation = preset_sizes(LayoutPreset::Animation).timeline_height;
        // The Default height fits one row; the rest is the toolbar and ruler.
        let chrome = default - ROW_HEIGHT;
        assert!(chrome > RULER_HEIGHT);
        assert!(animation - chrome >= 6. * ROW_HEIGHT, "{animation}");
        let (scene, render) = center_widths(preset_sizes(LayoutPreset::Animation), 1920.).unwrap();
        assert!(scene > render, "{scene} {render}");
    }

    #[test]
    fn the_render_preset_widens_render_on_any_window() {
        for window in [1440., 1920., 2560., 3840.] {
            let center = window - 235. - 330.;
            let (scene, render) =
                center_widths(preset_sizes(LayoutPreset::Render), window).unwrap();
            assert!(render > center / 2., "{window}: {render} of {center}");
            assert!((scene + render - center).abs() < 1e-3);
        }
        assert_eq!(
            center_widths(preset_sizes(LayoutPreset::Default), 1920.),
            None
        );
    }

    #[test]
    fn the_default_preset_is_the_default_arrangement() {
        let sizes = preset_sizes(LayoutPreset::Default);
        assert_eq!(sizes.timeline_height, TIMELINE_HEIGHT);
        assert_eq!(Some(sizes.bottom_dock), dock_size(DockPlacement::Bottom));
        assert_eq!(sizes.render_share, None);
    }

    use super::*;

    #[test]
    fn a_reopened_panel_returns_to_its_default_place() {
        use DockPlacement::{Bottom, Center, Left, Right};
        let closed = |_: PanelKind| None;
        assert_eq!(reopen(PanelKind::Hierarchy, closed), Reopen::Dock(Left));
        assert_eq!(reopen(PanelKind::Inspector, closed), Reopen::Dock(Right));
        assert_eq!(reopen(PanelKind::Jobs, closed), Reopen::Dock(Bottom));
        assert_eq!(reopen(PanelKind::Render, closed), Reopen::Center);
        // A default sibling still in the bottom dock: join its tabs.
        let console_below = |kind| (kind == PanelKind::Console).then_some(Bottom);
        assert_eq!(
            reopen(PanelKind::Jobs, console_below),
            Reopen::JoinGroupOf(PanelKind::Console)
        );
        // A sibling the user moved into the center is not followed.
        let contents_moved = |kind| (kind == PanelKind::Contents).then_some(Center);
        assert_eq!(
            reopen(PanelKind::Jobs, contents_moved),
            Reopen::Dock(Bottom)
        );
        let scene_open = |kind| (kind == PanelKind::Scene).then_some(Center);
        assert_eq!(
            reopen(PanelKind::Render, scene_open),
            Reopen::Beside(PanelKind::Scene, Placement::Right)
        );
        // Scene moved into a side dock: Render still opens in the center.
        let scene_docked = |kind| (kind == PanelKind::Scene).then_some(Left);
        assert_eq!(reopen(PanelKind::Render, scene_docked), Reopen::Center);
        // Timeline comes back under Scene.
        assert_eq!(
            reopen(PanelKind::Timeline, scene_open),
            Reopen::Beside(PanelKind::Scene, Placement::Bottom)
        );
    }

    #[test]
    fn every_side_dock_has_a_default_size() {
        for kind in PanelKind::ALL {
            let side = home(kind);
            assert_eq!(dock_size(side).is_some(), side != DockPlacement::Center);
        }
    }

    #[test]
    fn layout_v5_resets_to_the_default_arrangement() {
        assert!(!accepts_saved_layout(Some(5)));
        assert!(!accepts_saved_layout(None));
        assert!(accepts_saved_layout(Some(6)));
    }

    #[test]
    fn viewport_overlay_preferences_are_independent_and_versioned() {
        let bytes =
            br#"{"version":1,"viewports":{"Scene":{"overlays":false},"Other":{"overlays":true}}}"#;
        assert_eq!(overlays_visible(bytes, "Scene"), Some(false));
        assert_eq!(overlays_visible(bytes, "Other"), Some(true));
        assert_eq!(overlays_visible(bytes, "Missing"), None);
        assert_eq!(
            overlays_visible(
                br#"{"version":2,"viewports":{"Scene":{"overlays":false}}}"#,
                "Scene"
            ),
            None
        );
    }

    #[test]
    fn viewport_snap_preferences_are_independent_and_versioned() {
        let bytes =
            br#"{"version":1,"viewports":{"Scene":{"snapping":true},"Other":{"snapping":false}}}"#;
        assert_eq!(snapping_enabled(bytes, "Scene"), Some(true));
        assert_eq!(snapping_enabled(bytes, "Other"), Some(false));
        assert_eq!(snapping_enabled(bytes, "Missing"), None);
        assert_eq!(
            snapping_enabled(
                br#"{"version":2,"viewports":{"Scene":{"snapping":true}}}"#,
                "Scene"
            ),
            None
        );
    }

    #[test]
    fn saving_one_viewport_preserves_the_others() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("viewport-overlays.json");
        save_overlays(&path, "Scene", false).unwrap();
        save_overlays(&path, "Other", true).unwrap();
        save_snapping(&path, "Scene", true).unwrap();
        save_snapping(&path, "Other", false).unwrap();
        let bytes = std::fs::read(path).unwrap();
        assert_eq!(overlays_visible(&bytes, "Scene"), Some(false));
        assert_eq!(overlays_visible(&bytes, "Other"), Some(true));
        assert_eq!(snapping_enabled(&bytes, "Scene"), Some(true));
        assert_eq!(snapping_enabled(&bytes, "Other"), Some(false));
    }

    #[test]
    fn every_panel_has_one_default_group() {
        for kind in PanelKind::ALL {
            let groups = DEFAULT_GROUPS
                .iter()
                .filter(|group| group.contains(&kind))
                .count();
            assert_eq!(groups, 1, "{}", kind.name());
        }
    }

    #[test]
    fn a_reopened_panel_rejoins_its_default_group() {
        assert_eq!(
            default_siblings(PanelKind::Jobs),
            [PanelKind::Contents, PanelKind::Console]
        );
        assert!(default_siblings(PanelKind::Timeline).is_empty());
        assert!(default_siblings(PanelKind::Inspector).is_empty());
    }
}
