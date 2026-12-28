//! PBRT input generation for an explicit render camera.
//!
//! `root` is an export of ours: directives before `WorldBegin` are rewritten and
//! the world, which can be hundreds of megabytes, is copied as it is.
use super::*;
pub(super) fn write_view_scene(
    root: &str,
    view: &protocol::view::ViewState,
    directory: &Path,
) -> Result<PathBuf, ErrorPayload> {
    use scene_parse::{lexer::Lexer, params::DirectiveReader};
    let root = Path::new(root);
    let source = fs::read_to_string(root).map_err(fail)?;
    let world = if source.starts_with("WorldBegin\n") {
        0
    } else {
        source
            .find("\nWorldBegin\n")
            .ok_or_else(|| fail("the exported scene has no WorldBegin"))?
            + 1
    };
    let (header, world) = source.split_at(world);
    let mut lexer = Lexer::new(root.display().to_string(), header);
    let mut reader = DirectiveReader::new(&mut lexer);
    let mut directives = Vec::new();
    while let Some(directive) = reader.read_directive().map_err(fail)? {
        directives.push(directive);
    }
    let camera = &view.camera;
    let aspect = view.size[0] as f64 / view.size[1] as f64;
    // The scene is drawn as it is when its motion starts, so the shutter closes at
    // that time. How long it was open sets the exposure, as in the scene's camera.
    let shutter_time = directives
        .iter()
        .rfind(|directive| directive.name == "Camera")
        .map(|directive| {
            let params = directive.params();
            params.float("shutterclose", 1.) - params.float("shutteropen", 0.)
        })
        .filter(|time| *time > 0.)
        .unwrap_or(1.);
    let camera_directive = format!(
        "Identity\n{}LookAt {} {} {} {} {} {} {} {} {}\nMediumInterface \"\" \"\"\nCamera \"perspective\" \"float fov\" [{}] \"float screenwindow\" [{} {} -1 1] \"float lensradius\" [0] \"float shutteropen\" [{}] \"float shutterclose\" [{}]\n",
        // A right-handed scene's mirror, as its own cameras carry it.
        if camera.mirror { "Scale -1 1 1\n" } else { "" },
        camera.eye[0],
        camera.eye[1],
        camera.eye[2],
        camera.target[0],
        camera.target[1],
        camera.target[2],
        camera.up[0],
        camera.up[1],
        camera.up[2],
        camera.fov_y_degrees,
        -aspect,
        aspect,
        -shutter_time,
        0.0,
    );
    let mut output = String::new();
    if !directives
        .iter()
        .any(|directive| directive.name == "Camera")
    {
        output.push_str(&camera_directive);
    }
    if !directives.iter().any(|directive| directive.name == "Film") {
        output.push_str(&format!(
            "Film \"rgb\" \"integer xresolution\" [{}] \"integer yresolution\" [{}]\n",
            view.size[0], view.size[1],
        ));
    }
    for d in directives {
        if matches!(
            d.name.as_str(),
            "LookAt"
                | "Translate"
                | "Scale"
                | "Rotate"
                | "Transform"
                | "ConcatTransform"
                | "Identity"
                | "ActiveTransform"
                | "CoordSysTransform"
        ) {
            continue;
        }
        if d.name == "Camera" {
            output.push_str(&camera_directive);
            continue;
        }
        output.push_str(&d.name);
        for token in &d.positional_tokens {
            output.push(' ');
            output.push_str(token);
        }
        for parameter in d.parameters {
            if d.name == "Film"
                && matches!(
                    parameter.name.as_str(),
                    "xresolution" | "yresolution" | "cropwindow" | "pixelbounds"
                )
            {
                continue;
            }
            output.push(' ');
            output.push_str(
                &serde_json::to_string(&format!("{} {}", parameter.value_type, parameter.name))
                    .unwrap(),
            );
            output.push_str(" [");
            for token in parameter.value_tokens {
                output.push(' ');
                output.push_str(&token);
            }
            output.push_str(" ]");
        }
        if d.name == "Film" {
            output.push_str(&format!(
                " \"integer xresolution\" [{}] \"integer yresolution\" [{}] \"float cropwindow\" [0 1 0 1]",
                view.size[0], view.size[1],
            ));
        }
        output.push('\n');
    }
    output.push_str(world);
    // Beside the export, whose folder the asset paths are relative to; the job's
    // own name keeps it apart from another render of the same export.
    let job = directory.file_name().unwrap_or_default().to_string_lossy();
    let path = root.with_file_name(format!("view-scene-{job}.pbrt"));
    fs::write(&path, output).map_err(fail)?;
    Ok(path)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Render View of a mirrored (right-handed) view puts the same
    /// `Scale -1 1 1` before its LookAt that the scene's cameras carry, so
    /// the render matches the viewport.
    #[test]
    fn mirrored_views_write_the_camera_mirror() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("scene.pbrt");
        fs::write(&root, "Camera \"perspective\"\nWorldBegin\n").unwrap();
        let mut view = protocol::view::initial_view(None);
        let written = |view: &protocol::view::ViewState| {
            let path = write_view_scene(root.to_str().unwrap(), view, temp.path()).unwrap();
            fs::read_to_string(path).unwrap()
        };
        assert!(!written(&view).contains("Scale -1 1 1"));
        view.camera.mirror = true;
        assert!(written(&view).contains("Identity\nScale -1 1 1\nLookAt "));
    }

    /// pbrt-r4 refuses a shutter that does not open, and exposes by its time.
    #[test]
    fn views_keep_the_exposure_of_the_scene_camera_without_motion() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("scene.pbrt");
        let view = protocol::view::initial_view(None);
        for (camera, open) in [
            ("", "-1"),
            ("Camera \"perspective\"\n", "-1"),
            (
                "Camera \"perspective\" \"float shutteropen\" 0.5 \"float shutterclose\" 0.75\n",
                "-0.25",
            ),
        ] {
            fs::write(&root, format!("{camera}WorldBegin\n")).unwrap();
            let path = write_view_scene(root.to_str().unwrap(), &view, temp.path()).unwrap();
            let text = fs::read_to_string(path).unwrap();
            let shutter = format!("\"float shutteropen\" [{open}] \"float shutterclose\" [0]");
            assert!(text.contains(&shutter), "{text}");
        }
    }

    /// A large scene's export goes past the source limit for opened files.
    #[test]
    fn a_large_world_is_copied_as_it_is() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("scene.pbrt");
        let world = format!(
            "WorldBegin\n# {}\nShape \"plymesh\" \"string filename\" [ \"assets/a.ply\" ]\n",
            "x".repeat(128 * 1024 * 1024)
        );
        fs::write(&root, format!("Camera \"perspective\"\n{world}")).unwrap();
        let view = protocol::view::initial_view(None);
        let path = write_view_scene(root.to_str().unwrap(), &view, temp.path()).unwrap();
        // The asset paths are relative to the export's folder.
        assert_eq!(path.parent(), root.parent());
        assert!(fs::read_to_string(path).unwrap().ends_with(&world));
    }
}
