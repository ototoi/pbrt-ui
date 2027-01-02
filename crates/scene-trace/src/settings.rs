//! The render options that change the picture: path depth, pixel filter and
//! film.
use crate::scene::TraceNote;
use protocol::geometry::GeometryManifest;

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Settings {
    pub max_depth: u32,
    pub filter: Filter,
    pub imaging_ratio: f32,
    /// The limit on a sample's largest sensor component; 0 means none.
    pub max_component: f32,
    pub film_scale: f32,
    /// `path` lets interface shapes cast shadows; `volpath` does not.
    pub interfaces_block: bool,
    /// Surfaces met after a rough one are roughened.
    pub regularize: bool,
}

/// Every kind is sampled in proportion to its value, so samples weigh the same.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Filter {
    Box {
        radius: [f32; 2],
    },
    Triangle {
        radius: [f32; 2],
    },
    /// `cdf` runs from 0 to 1 over equal intervals, for each axis.
    Gaussian {
        radius: [f32; 2],
        cdf: [Vec<f32>; 2],
    },
}

pub(crate) fn settings(manifest: &GeometryManifest, notes: &mut Vec<TraceNote>) -> Settings {
    let mut note = |message: String| {
        notes.push(TraceNote {
            pick_id: None,
            message,
        })
    };
    let mut max_depth = 5;
    let integrator = manifest.integrator.as_ref();
    if let Some(integrator) = integrator {
        max_depth = integrator.max_depth;
        let kind = integrator.kind.as_str();
        if !matches!(kind, "path" | "volpath") {
            note(format!("integrator \"{kind}\" is shown as volpath"));
        }
    }
    let filter = match &manifest.filter {
        None => gaussian([1.5; 2], 0.5),
        Some(filter) => {
            let radius = filter.radius.map(|r| r as f32);
            match filter.kind.as_str() {
                "box" => Filter::Box { radius },
                "triangle" => Filter::Triangle { radius },
                "gaussian" => gaussian(filter.radius, filter.sigma),
                kind => {
                    note(format!("pixel filter \"{kind}\" is shown as gaussian"));
                    gaussian([1.5; 2], 0.5)
                }
            }
        }
    };
    let film = manifest.film.as_ref();
    if let Some(film) = film {
        if !film.sensor.eq_ignore_ascii_case("cie1931") {
            note(format!("sensor \"{}\" is shown as cie1931", film.sensor));
        }
        if film.white_balance != 0. {
            note("white balance is not applied yet".into());
        }
    }
    if let Some(camera) = &manifest.camera {
        if camera.kind != "perspective" {
            note(format!(
                "camera \"{}\" is shown as perspective",
                camera.kind
            ));
        }
        if camera.lens_radius > 0. {
            note("depth of field is not traced yet".into());
        }
    }
    for name in &manifest.color_spaces {
        note(format!("color space \"{name}\" is read as sRGB"));
    }
    Settings {
        max_depth,
        filter,
        imaging_ratio: film.map_or(1., |film| film.imaging_ratio as f32),
        max_component: film
            .and_then(|film| film.max_component_value)
            .map_or(0., |limit| limit.max(f64::from(f32::MIN_POSITIVE)) as f32),
        film_scale: film.map_or(1., |film| film.scale as f32),
        interfaces_block: integrator.is_some_and(|i| i.kind == "path"),
        regularize: integrator.is_some_and(|i| i.regularize),
    }
}

/// pbrt tabulates the filter, 32 steps per unit of radius.
fn gaussian(radius: [f64; 2], sigma: f64) -> Filter {
    let cdf = radius.map(|radius| {
        let steps = ((32. * radius) as usize).clamp(1, 1 << 16);
        let value = |x: f64| (-x * x / (2. * sigma * sigma)).exp();
        let mut sum = 0.;
        let mut cdf = vec![0.];
        for step in 0..steps {
            let x = radius * ((2 * step + 1) as f64 / steps as f64 - 1.);
            sum += (value(x) - value(radius)).max(0.);
            cdf.push(sum);
        }
        if sum <= 0. {
            // Too wide or too narrow to tell apart from flat, as pbrt does.
            return (0..=steps).map(|i| i as f32 / steps as f32).collect();
        }
        cdf.into_iter().map(|v| (v / sum) as f32).collect()
    });
    Filter::Gaussian {
        radius: radius.map(|r| r as f32),
        cdf,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use protocol::geometry::GeometryManifest;

    fn read(source: &str) -> (Settings, Vec<TraceNote>) {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("scene.pbrt");
        std::fs::write(&path, source).unwrap();
        let scene = scene_parse::parse_scene(path, Default::default()).unwrap();
        let mut notes = Vec::new();
        let settings = settings(&scene.manifest, &mut notes);
        (settings, notes)
    }

    fn cdf(filter: &Filter) -> &[Vec<f32>; 2] {
        match filter {
            Filter::Gaussian { cdf, .. } => cdf,
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn defaults_match_pbrt() {
        let mut notes = Vec::new();
        let settings = settings(&GeometryManifest::new(), &mut notes);
        assert_eq!(settings.max_depth, 5);
        assert!(matches!(
            settings.filter,
            Filter::Gaussian {
                radius: [1.5, 1.5],
                ..
            }
        ));
        assert_eq!(
            (
                settings.imaging_ratio,
                settings.max_component,
                settings.film_scale
            ),
            (1., 0., 1.)
        );
        assert!(notes.is_empty());
    }

    #[test]
    fn declared_options_are_read() {
        let (settings, notes) = read(
            "Integrator \"volpath\" \"integer maxdepth\" 0\nPixelFilter \"triangle\" \"float xradius\" 1\nFilm \"rgb\" \"float iso\" 200 \"float scale\" 3 \"float maxcomponentvalue\" 4\nWorldBegin\n",
        );
        assert_eq!(
            settings,
            Settings {
                max_depth: 0,
                filter: Filter::Triangle { radius: [1., 2.] },
                imaging_ratio: 2.,
                max_component: 4.,
                film_scale: 3.,
                interfaces_block: false,
                regularize: false,
            }
        );
        assert!(notes.is_empty());
        let (settings, _) = read("PixelFilter \"box\"\nWorldBegin\n");
        assert_eq!(settings.filter, Filter::Box { radius: [0.5; 2] });
    }

    #[test]
    fn the_gaussian_table_has_pbrts_resolution() {
        let (settings, _) = read("PixelFilter \"gaussian\" \"float yradius\" 2\nWorldBegin\n");
        let [x, y] = cdf(&settings.filter);
        assert_eq!((x.len(), y.len()), (49, 65));
        for cdf in [x, y] {
            assert_eq!((cdf[0], *cdf.last().unwrap()), (0., 1.));
            assert!(cdf.is_sorted());
            for (low, high) in cdf.iter().zip(cdf.iter().rev()) {
                assert!((low + high - 1.).abs() < 1e-6);
            }
        }
    }

    #[test]
    fn unsupported_options_are_noted() {
        for (options, world) in [
            ("PixelFilter \"mitchell\"", ""),
            ("Integrator \"bdpt\"", ""),
            ("Film \"rgb\" \"string sensor\" \"canon_eos_100d\"", ""),
            ("Film \"rgb\" \"float whitebalance\" 5000", ""),
            ("Camera \"perspective\" \"float lensradius\" 0.1", ""),
            ("Camera \"orthographic\"", ""),
            ("", "ColorSpace \"aces2065-1\""),
        ] {
            let (_, notes) = read(&format!("{options}\nWorldBegin\n{world}\n"));
            assert_eq!(notes.len(), 1, "{options} {world}: {notes:?}");
        }
    }

    #[test]
    fn regularize_and_path_are_read() {
        for (integrator, path, regularize) in [
            ("", false, false),
            ("Integrator \"volpath\"", false, false),
            ("Integrator \"path\"", true, false),
            ("Integrator \"path\" \"bool regularize\" true", true, true),
        ] {
            let (settings, notes) = read(&format!(
                "{integrator}\nWorldBegin\nMaterial \"interface\"\nShape \"sphere\"\n"
            ));
            assert_eq!(settings.interfaces_block, path, "{integrator}");
            assert_eq!(settings.regularize, regularize, "{integrator}");
            assert!(notes.is_empty(), "{notes:?}");
        }
    }

    #[test]
    fn path_and_volpath_are_not_noted() {
        for (kind, material) in [("path", "diffuse"), ("volpath", "interface")] {
            let (_, notes) = read(&format!(
                "Integrator \"{kind}\"\nCamera \"perspective\"\nFilm \"rgb\"\nWorldBegin\nMaterial \"{material}\"\nShape \"sphere\"\n"
            ));
            assert!(notes.is_empty(), "{notes:?}");
        }
    }
}
