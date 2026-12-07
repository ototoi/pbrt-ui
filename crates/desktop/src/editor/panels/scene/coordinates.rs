//! Image-space picking coordinates and letterboxing.
use gpui_kit::{Bounds, Pixels, Point, point, px, size};
// GPUI coordinates are logical pixels. Normalize inside the contained image,
// excluding letterbox bars, so DPI and panel docking cannot offset picking.
#[cfg(test)]
fn image_coordinates(bounds: Bounds<Pixels>, point: Point<Pixels>) -> Option<[f64; 2]> {
    image_coordinates_for_size(bounds, point, [1280, 720])
}
pub(super) fn image_coordinates_for_size(
    bounds: Bounds<Pixels>,
    point: Point<Pixels>,
    size: [u32; 2],
) -> Option<[f64; 2]> {
    let width = f64::from(f32::from(bounds.size.width));
    let height = f64::from(f32::from(bounds.size.height));
    let image_width = size[0] as f64;
    let image_height = size[1] as f64;
    let scale = (width / image_width).min(height / image_height);
    if scale <= 0. {
        return None;
    }
    let x = (f64::from(f32::from(point.x - bounds.origin.x)) - (width - image_width * scale) / 2.)
        / (image_width * scale);
    let y = (f64::from(f32::from(point.y - bounds.origin.y))
        - (height - image_height * scale) / 2.)
        / (image_height * scale);
    ((0.0..=1.0).contains(&x) && (0.0..=1.0).contains(&y)).then_some([x, y])
}
/// The contained image's placement: (top-left, screen pixels per image
/// pixel). Gizmo drawing and hit tests work in image pixels.
pub(super) fn image_placement(
    bounds: Bounds<Pixels>,
    size: [u32; 2],
) -> Option<(Point<Pixels>, f64)> {
    let width = f64::from(f32::from(bounds.size.width));
    let height = f64::from(f32::from(bounds.size.height));
    let scale = (width / size[0] as f64).min(height / size[1] as f64);
    (scale.is_finite() && scale > 0.).then(|| {
        let x = (width - size[0] as f64 * scale) / 2.;
        let y = (height - size[1] as f64 * scale) / 2.;
        (
            gpui_kit::point(
                bounds.origin.x + gpui_kit::px(x as f32),
                bounds.origin.y + gpui_kit::px(y as f32),
            ),
            scale,
        )
    })
}
/// The largest centered rectangle of `aspect` (width / height) inside
/// `bounds`, in the same logical pixels. `None` for a degenerate
/// viewport or aspect.
pub(super) fn aspect_frame(bounds: Bounds<Pixels>, aspect: f64) -> Option<Bounds<Pixels>> {
    let width = f64::from(f32::from(bounds.size.width));
    let height = f64::from(f32::from(bounds.size.height));
    if !(width > 0. && height > 0. && aspect.is_finite() && aspect > 0.) {
        return None;
    }
    let (frame_width, frame_height) = if width / height > aspect {
        (height * aspect, height)
    } else {
        (width, width / aspect)
    };
    let x = (width - frame_width) / 2.;
    let y = (height - frame_height) / 2.;
    Some(Bounds::new(
        point(
            bounds.origin.x + px(x as f32),
            bounds.origin.y + px(y as f32),
        ),
        size(px(frame_width as f32), px(frame_height as f32)),
    ))
}

/// The film frame to paint over the preview. When the viewport looks
/// through the followed render camera (`through_camera`), the preview's
/// vertical FOV is the film's, so the film spans the full preview height
/// and its width follows the film aspect — a landscape film in a square
/// panel is wider than the viewport, and the matte falls outside it.
/// Otherwise the largest film-aspect rectangle that fits, a guide only.
pub(super) fn film_frame(
    bounds: Bounds<Pixels>,
    aspect: f64,
    through_camera: bool,
) -> Option<Bounds<Pixels>> {
    if !through_camera {
        return aspect_frame(bounds, aspect);
    }
    let width = f64::from(f32::from(bounds.size.width));
    let height = f64::from(f32::from(bounds.size.height));
    if !(width > 0. && height > 0. && aspect.is_finite() && aspect > 0.) {
        return None;
    }
    let frame_width = height * aspect;
    let x = (width - frame_width) / 2.;
    Some(Bounds::new(
        point(bounds.origin.x + px(x as f32), bounds.origin.y),
        size(px(frame_width as f32), bounds.size.height),
    ))
}

#[cfg(test)]
mod tests {
    use super::{aspect_frame, film_frame, image_coordinates};
    use gpui_kit::{Bounds, point, px, size};
    #[test]
    fn picking_excludes_letterbox_and_uses_logical_panel_coordinates() {
        let bounds = Bounds::new(point(px(100.), px(50.)), size(px(800.), px(800.)));
        assert_eq!(
            image_coordinates(bounds, point(px(500.), px(450.))),
            Some([0.5, 0.5])
        );
        assert!(image_coordinates(bounds, point(px(500.), px(70.))).is_none());
        assert_eq!(
            image_coordinates(bounds, point(px(100.), px(225.))),
            Some([0., 0.])
        );
    }

    #[test]
    fn aspect_frame_fits_the_film_rect_inside_the_viewport() {
        let bounds = Bounds::new(point(px(100.), px(50.)), size(px(800.), px(800.)));
        let landscape = aspect_frame(bounds, 16. / 9.).unwrap();
        assert_eq!(f32::from(landscape.origin.x), 100.);
        assert_eq!(f32::from(landscape.origin.y), 225.);
        assert_eq!(f32::from(landscape.size.width), 800.);
        assert_eq!(f32::from(landscape.size.height), 450.);

        let portrait = aspect_frame(bounds, 9. / 16.).unwrap();
        assert_eq!(f32::from(portrait.origin.x), 275.);
        assert_eq!(f32::from(portrait.origin.y), 50.);
        assert_eq!(f32::from(portrait.size.width), 450.);
        assert_eq!(f32::from(portrait.size.height), 800.);

        let same = aspect_frame(bounds, 1.).unwrap();
        assert_eq!(same, bounds);
        assert!(aspect_frame(bounds, 0.).is_none());
        assert!(aspect_frame(bounds, f64::NAN).is_none());
    }

    #[test]
    fn film_frame_uses_the_full_preview_height_through_the_render_camera() {
        let bounds = Bounds::new(point(px(100.), px(50.)), size(px(800.), px(800.)));
        // Not following: the overlay stays the fit-inside guide.
        assert_eq!(
            film_frame(bounds, 16. / 9., false),
            aspect_frame(bounds, 16. / 9.)
        );
        // Following: the preview's vertical FOV is the film's, so a 16:9
        // film spans the full height and extends past a square viewport.
        let landscape = film_frame(bounds, 16. / 9., true).unwrap();
        let width = 800. * 16. / 9.;
        assert_eq!(f32::from(landscape.origin.y), 50.);
        assert_eq!(f32::from(landscape.size.height), 800.);
        assert!((f32::from(landscape.size.width) - width as f32).abs() < 1e-3);
        assert!((f32::from(landscape.origin.x) - (100. + (800. - width) / 2.) as f32).abs() < 1e-3);
        // A portrait film still fits inside the viewport.
        assert_eq!(
            film_frame(bounds, 9. / 16., true),
            aspect_frame(bounds, 9. / 16.)
        );
        assert!(film_frame(bounds, 0., true).is_none());
        assert!(film_frame(bounds, f64::NAN, true).is_none());
    }
}
