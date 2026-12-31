use protocol::geometry::GeometryManifest;
use scene_trace::TraceRenderer;
use scene_view::{
    LitDebug, PreviewMode, PreviewRenderer, ViewerCamera, render_preview_at_time_with_options,
};
use serde_json::json;
use std::{
    collections::BTreeMap,
    path::{Component, Path, PathBuf},
};

mod capture_server;
mod path_trace;

fn main() {
    if let Err(error) = run() {
        eprintln!("pbrt-ui-capture: {error}");
        std::process::exit(2);
    }
}

/// The one renderer the server keeps. A capture in the other kind of mode
/// replaces it, so the GPU never holds the scene twice.
enum Renderer {
    Raster(Box<PreviewRenderer>),
    Trace(Box<TraceRenderer>),
}

/// Resident mode: one device/renderer serves NDJSON requests on stdin/stdout,
/// reusing the GPU scene while the geometry key is unchanged.
fn server() -> Result<(), Box<dyn std::error::Error>> {
    let mut renderer = None;
    // What the path tracer holds.
    let mut traced: Option<GeometryManifest> = None;
    let stdin = std::io::stdin().lock();
    let stdout = std::io::stdout();
    capture_server::serve(
        stdin,
        stdout,
        Box::new(move |request, geometry| {
            let spec = &request.spec;
            let trace = capture_server::path_trace(spec);
            if matches!(renderer, Some(Renderer::Trace(_))) != trace {
                renderer = None;
                traced = None;
            }
            let renderer = match &mut renderer {
                Some(renderer) => renderer,
                none if trace => none.insert(Renderer::Trace(Box::new(TraceRenderer::new()?))),
                none => none.insert(Renderer::Raster(Box::new(PreviewRenderer::new()?))),
            };
            match renderer {
                Renderer::Raster(renderer) => {
                    if let Some(geometry) = geometry {
                        let editions = mesh_editions(&geometry.manifest, &geometry.blobs)?;
                        renderer.update_scene(&geometry.manifest, &geometry.blobs, &editions)?;
                    }
                    let frame = renderer.render_with_options(
                        camera_of(request),
                        spec.size[0],
                        spec.size[1],
                        mode_of(spec)?,
                        spec.time,
                        debug_of(spec)?,
                    )?;
                    Ok((frame, json!(renderer.lit_notes())))
                }
                Renderer::Trace(renderer) => {
                    if let Some(capture_server::Geometry { manifest, blobs }) = geometry {
                        let before = traced.take();
                        let moved = before.is_some_and(|before| only_moved(&before, manifest))
                            && renderer.update_placements(&manifest.draws, &manifest.lights)?;
                        if !moved {
                            renderer.set_scene(manifest, blobs)?;
                        }
                        traced = Some(manifest.clone());
                    }
                    let Some(prefix) = &request.progress else {
                        return path_trace::draw(renderer, spec, None);
                    };
                    let total = spec.samples;
                    let mut count = 0;
                    // The capture is worth more than its progress.
                    let mut report = |done, frame: &scene_view::PreviewFrame| {
                        let image = format!("{prefix}{count:03}.png");
                        if capture_server::save_png(Path::new(&image), frame).is_ok() {
                            count += 1;
                            let progress = json!({"done": done, "total": total, "image": image});
                            println!("{}", json!({ "progress": progress }));
                        }
                    };
                    path_trace::draw(renderer, spec, Some(&mut report))
                }
            }
        }),
    )
    .map_err(|error| -> Box<dyn std::error::Error> { error.into() })
}

/// Whether the path tracer has to read nothing of `after` but where its shapes
/// are; it checks those itself. It takes the view from the request.
fn only_moved(before: &GeometryManifest, after: &GeometryManifest) -> bool {
    let rest = |manifest: &GeometryManifest| {
        let mut rest = GeometryManifest {
            draws: Vec::new(),
            bounds: None,
            animation_seconds: 0.,
            ..manifest.clone()
        };
        if let Some(camera) = &mut rest.camera {
            camera.camera_from_world = [0.; 16];
            camera.look_at = None;
            camera.fov_degrees = None;
        }
        rest
    };
    rest(before) == rest(after)
}

fn debug_of(spec: &protocol::jobs::CaptureSpec) -> Result<LitDebug, String> {
    match (spec.debug_albedo, spec.debug_ao) {
        (true, true) => Err("debug_albedo and debug_ao are exclusive".into()),
        (true, false) => Ok(LitDebug::Albedo),
        (false, true) => Ok(LitDebug::Ao),
        (false, false) => Ok(LitDebug::Off),
    }
}

fn mode_of(spec: &protocol::jobs::CaptureSpec) -> Result<PreviewMode, String> {
    match spec.mode {
        protocol::view::DisplayMode::Solid => Ok(PreviewMode::Solid),
        protocol::view::DisplayMode::Normal => Ok(PreviewMode::Normal),
        protocol::view::DisplayMode::Wireframe => Ok(PreviewMode::Wireframe),
        protocol::view::DisplayMode::Lit => Ok(PreviewMode::Lit),
        // The server draws it; a single run could not report its notes.
        protocol::view::DisplayMode::PathTrace => Err("path_trace needs --server".into()),
    }
}

fn camera_of(request: &capture_server::CaptureRequest) -> ViewerCamera {
    let c = &request.spec.camera;
    ViewerCamera {
        eye: c.eye,
        target: c.target,
        up: c.up,
        fov_y_degrees: c.fov_y_degrees,
        near: c.near,
        far: c.far,
        mirror: c.mirror,
    }
}

/// Mesh editions for the renderer: content digests of each mesh's blob, so
/// equal content keeps its GPU buffers across requests. The whole blob is
/// hashed; sampling its head would let same-length edits reuse stale buffers.
fn mesh_editions(
    manifest: &GeometryManifest,
    blobs: &BTreeMap<String, Vec<u8>>,
) -> Result<BTreeMap<u64, u64>, String> {
    capture_server::mesh_editions(manifest, blobs)
}

#[derive(clap::Parser)]
#[command(name = "pbrt-ui-capture", version)]
#[command(group(clap::ArgGroup::new("operation").args(["server", "convert", "convert_f32", "spec"])))]
struct Args {
    #[arg(long, conflicts_with = "positional")]
    server: bool,
    #[arg(long, num_args = 2, value_names = ["INPUT", "OUTPUT"], conflicts_with = "positional")]
    convert: Vec<PathBuf>,
    #[arg(long, num_args = 2, value_names = ["INPUT", "OUTPUT"], conflicts_with = "positional")]
    convert_f32: Vec<PathBuf>,
    #[arg(long)]
    spec: Option<PathBuf>,
    #[arg(value_name = "GEOMETRY_OR_OUTPUT", num_args = 0..=5)]
    positional: Vec<std::ffi::OsString>,
}

fn run() -> Result<(), Box<dyn std::error::Error>> {
    use clap::Parser;

    let args = Args::parse();
    if args.server {
        return server();
    }
    let float_snapshot = !args.convert_f32.is_empty();
    let conversion = if float_snapshot {
        args.convert_f32
    } else {
        args.convert
    };
    if let [input, output] = conversion.as_slice() {
        let image = if float_snapshot {
            let bytes = std::fs::read(input)?;
            if bytes.len() < 8 {
                return Err("truncated RGB snapshot".into());
            }
            let width = u32::from_le_bytes(bytes[0..4].try_into()?);
            let height = u32::from_le_bytes(bytes[4..8].try_into()?);
            if width == 0
                || height == 0
                || width > 8192
                || height > 8192
                || width as u64 * height as u64 > 16_777_216
                || bytes.len() as u64 != 8 + width as u64 * height as u64 * 12
            {
                return Err("invalid RGB snapshot dimensions".into());
            }
            let values = bytes[8..]
                .as_chunks::<4>()
                .0
                .iter()
                .map(|value| f32::from_le_bytes(*value))
                .collect();
            image::Rgb32FImage::from_raw(width, height, values).ok_or("invalid RGB snapshot")?
        } else {
            // Radiance HDR renders keep their float light (image 0.24's
            // DynamicImage path would clamp them before the tone map).
            let bytes = std::fs::read(input)?;
            if scene_parse::hdr::is_hdr(&bytes, input) {
                scene_parse::hdr::decode(&bytes)?.to_rgb32f()
            } else {
                image::open(input)?.to_rgb32f()
            }
        };
        // Use the same conversion as the Image Viewer when opening EXR/HDR renders.
        scene_view::tonemap::reinhard_srgb(&image).save(output)?;
        return Ok(());
    }
    let spec: Option<protocol::jobs::CaptureSpec> = args
        .spec
        .map(|path| -> Result<_, Box<dyn std::error::Error>> {
            Ok(serde_json::from_slice(&std::fs::read(path)?)?)
        })
        .transpose()?;
    let mut args = args.positional.into_iter();
    let manifest_path = if let Some(spec) = &spec {
        PathBuf::from(&spec.geometry_path)
    } else {
        PathBuf::from(args.next().ok_or("missing geometry manifest path")?)
    };
    let output = PathBuf::from(args.next().ok_or("missing output PNG path")?);
    let mut width = args
        .next()
        .map(|v| v.to_string_lossy().parse::<u32>())
        .transpose()?
        .unwrap_or(1280);
    let mut height = args
        .next()
        .map(|v| v.to_string_lossy().parse::<u32>())
        .transpose()?
        .unwrap_or(720);
    let mut debug = LitDebug::Off;
    let mut mode = match args
        .next()
        .map(|v| v.to_string_lossy().to_ascii_lowercase())
    {
        None => PreviewMode::Solid,
        Some(v) if v == "solid" => PreviewMode::Solid,
        Some(v) if v == "normal" => PreviewMode::Normal,
        Some(v) if v == "wireframe" => PreviewMode::Wireframe,
        Some(v) if v == "lit" => PreviewMode::Lit,
        Some(v) if v == "debug_albedo" => {
            debug = LitDebug::Albedo;
            PreviewMode::Lit
        }
        Some(v) if v == "debug_ao" => {
            debug = LitDebug::Ao;
            PreviewMode::Lit
        }
        Some(v) => return Err(format!("unknown preview mode {v:?}").into()),
    };
    if let Some(spec) = &spec {
        [width, height] = spec.size;
        mode = mode_of(spec)?;
        if debug == LitDebug::Off {
            debug = debug_of(spec)?;
        }
    }
    if width == 0
        || height == 0
        || width > 8192
        || height > 8192
        || width as u64 * height as u64 > 16_777_216
    {
        return Err("capture dimensions exceed limit".into());
    }
    // Draw larger and average down, as the capture daemon does.
    let factor = spec.as_ref().map_or(1, |spec| spec.supersample);
    if factor == 0 || factor > protocol::jobs::MAX_SUPERSAMPLE {
        return Err("supersample must be 1 to 4".into());
    }
    if args.next().is_some() {
        return Err("too many arguments".into());
    }
    let manifest_path = manifest_path.canonicalize()?;
    let directory = manifest_path
        .parent()
        .ok_or("geometry manifest has no parent")?;
    let manifest: GeometryManifest = serde_json::from_slice(&std::fs::read(&manifest_path)?)?;
    let mut blobs = BTreeMap::new();
    for name in manifest.blobs.keys() {
        let rel = Path::new(name);
        if rel.components().any(|c| !matches!(c, Component::Normal(_))) {
            return Err(format!("unsafe blob path {name}").into());
        }
        let path = directory.join(rel).canonicalize()?;
        if !path.starts_with(directory) {
            return Err(format!("blob escapes geometry directory: {name}").into());
        }
        blobs.insert(name.clone(), std::fs::read(path)?);
    }
    let camera = if let Some(spec) = &spec {
        let c = &spec.camera;
        ViewerCamera {
            eye: c.eye,
            target: c.target,
            up: c.up,
            fov_y_degrees: c.fov_y_degrees,
            near: c.near,
            far: c.far,
            mirror: c.mirror,
        }
    } else {
        ViewerCamera::from_manifest(&manifest, width as f64 / height as f64)
    };
    let time = spec.as_ref().map_or_else(
        || manifest.supported_times[manifest.supported_times.len() / 2],
        |spec| spec.time,
    );
    let frame = capture_server::downsample(
        render_preview_at_time_with_options(
            &manifest,
            &blobs,
            camera,
            width * factor,
            height * factor,
            mode,
            time,
            debug,
        )?,
        factor,
    );
    image::RgbaImage::from_raw(width, height, frame.rgba.clone())
        .ok_or("invalid RGBA frame size")?
        .save(&output)?;
    if spec.is_some() {
        std::fs::write(
            output.with_extension("pick"),
            frame
                .pick_ids
                .iter()
                .flat_map(|id| id.to_le_bytes())
                .collect::<Vec<_>>(),
        )?;
    }
    let mut coverage = BTreeMap::<u32, u64>::new();
    for id in &frame.pick_ids {
        if *id != 0 {
            *coverage.entry(*id).or_default() += 1;
        }
    }
    println!(
        "{}",
        serde_json::to_string_pretty(&json!({
            "output": output.canonicalize()?.display().to_string(), "width": width, "height": height,
            "mode": format!("{mode:?}").to_ascii_lowercase(), "debug_albedo": debug == LitDebug::Albedo, "debug_ao": debug == LitDebug::Ao, "backend": frame.backend,
            "draw_count": manifest.draws.len(), "picked_draws": coverage.len(), "covered_pixels": coverage.values().sum::<u64>()
        }))?
    );
    Ok(())
}

#[test]
fn only_the_places_of_shapes_the_camera_and_the_time_may_differ() {
    let camera = json!({"kind":"perspective","camera_from_world":vec![0.;16],"shutter":[0.,1.]});
    let before = GeometryManifest {
        camera: Some(serde_json::from_value(camera).unwrap()),
        ..Default::default()
    };
    let changed = |change: &dyn Fn(&mut GeometryManifest)| {
        let mut after = before.clone();
        change(&mut after);
        only_moved(&before, &after)
    };
    assert!(changed(&|_| ()));
    assert!(changed(&|after| {
        after.animation_seconds = 1.;
        let camera = after.camera.as_mut().unwrap();
        camera.camera_from_world[3] = 2.;
        camera.fov_degrees = Some(20.);
    }));
    assert!(!changed(&|after| after
        .camera
        .as_mut()
        .unwrap()
        .lens_radius = 1.));
    assert!(!changed(&|after| after
        .color_spaces
        .push("aces2065-1".into())));
    let file = protocol::package::PackageFile {
        size: 1,
        sha256: "new".into(),
    };
    let add = |after: &mut GeometryManifest| {
        after
            .blobs
            .insert("texture/spectrum/a".into(), file.clone());
    };
    assert!(!changed(&add));
}
