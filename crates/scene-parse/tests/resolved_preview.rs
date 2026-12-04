use scene_parse::{GeometryCache, ParseOptions, PreviewProgram, ResolvedPreview, resolve_preview};
use std::fs;

fn write(dir: &std::path::Path, body: &str) -> std::path::PathBuf {
    let path = dir.join("scene.pbrt");
    fs::write(&path, body).unwrap();
    path
}

const BASE: &str = "WorldBegin\n\
    AttributeBegin\nMaterial \"matte\" \"rgb Kd\" [0.5 0.5 0.5]\nShape \"sphere\" \"float radius\" [1]\nAttributeEnd\n";

fn resolve(dir: &std::path::Path, body: &str, cache: &mut GeometryCache) -> ResolvedPreview {
    resolve_with_options(dir, body, ParseOptions::default(), cache)
}

fn resolve_with_options(
    dir: &std::path::Path,
    body: &str,
    options: ParseOptions,
    cache: &mut GeometryCache,
) -> ResolvedPreview {
    let path = write(dir, body);
    let document = scene_parse::document::read_document(&path).unwrap();
    let program = PreviewProgram {
        directives: document.directives,
        sources: document.sources,
        ..PreviewProgram::default()
    };
    resolve_preview(program, None, dir, options, cache).unwrap()
}

#[test]
fn material_change_keeps_mesh_key_but_changes_appearance_key() {
    let dir = tempfile::tempdir().unwrap();
    let mut cache = GeometryCache::default();
    let before = resolve(dir.path(), BASE, &mut cache);
    let hits_before = cache.stats().hits;
    let misses_before = cache.stats().misses;
    // Material-only edit: same shape, different Kd.
    let after = resolve(
        dir.path(),
        &BASE.replace("[0.5 0.5 0.5]", "[0.9 0.1 0.1]"),
        &mut cache,
    );
    assert_eq!(
        before.mesh_keys, after.mesh_keys,
        "material edit must not change mesh keys"
    );
    assert_eq!(
        before.structure_key, after.structure_key,
        "material edit must not change draw structure"
    );
    assert_ne!(
        before.appearance_keys, after.appearance_keys,
        "material edit changes appearance key"
    );
    // Mesh generator not re-run: cache hit, no new miss.
    assert!(
        cache.stats().hits > hits_before,
        "mesh cache hit on material-only edit"
    );
    assert_eq!(
        cache.stats().misses,
        misses_before,
        "no tessellation re-run"
    );
}

#[test]
fn radius_change_changes_mesh_key_and_retessellates() {
    let dir = tempfile::tempdir().unwrap();
    let mut cache = GeometryCache::default();
    let before = resolve(dir.path(), BASE, &mut cache);
    let misses_before = cache.stats().misses;
    let after = resolve(
        dir.path(),
        &BASE.replace("\"float radius\" [1]", "\"float radius\" [2]"),
        &mut cache,
    );
    assert_ne!(
        before.mesh_keys, after.mesh_keys,
        "radius change changes mesh key"
    );
    assert!(
        cache.stats().misses > misses_before,
        "radius change re-tessellates"
    );
}

#[test]
fn placement_changes_world_bounds_without_changing_object_bounds_or_resource_keys() {
    let dir = tempfile::tempdir().unwrap();
    let mut cache = GeometryCache::default();
    let before = resolve(dir.path(), BASE, &mut cache);
    let after = resolve(
        dir.path(),
        &BASE.replace("Shape", "Translate 4 5 6\nShape"),
        &mut cache,
    );
    assert_eq!(before.mesh_keys, after.mesh_keys);
    assert_eq!(before.structure_key, after.structure_key);
    assert_eq!(before.appearance_keys, after.appearance_keys);
    assert_eq!(before.object_bounds, after.object_bounds);
    assert_ne!(before.manifest.bounds, after.manifest.bounds);
}

#[test]
fn tessellation_options_are_part_of_the_mesh_key() {
    let dir = tempfile::tempdir().unwrap();
    let mut cache = GeometryCache::default();
    let before = resolve(dir.path(), BASE, &mut cache);
    let after = resolve_with_options(
        dir.path(),
        BASE,
        ParseOptions {
            angular_segments: 24,
            ..ParseOptions::default()
        },
        &mut cache,
    );
    assert_ne!(before.mesh_keys, after.mesh_keys);
    assert_ne!(
        before.manifest.meshes[0].positions.count,
        after.manifest.meshes[0].positions.count
    );
}

#[test]
fn image_payload_edits_change_appearance_but_light_placement_does_not() {
    let dir = tempfile::tempdir().unwrap();
    let mut cache = GeometryCache::default();
    let light = "LightSource \"infinite\" \"string filename\" [\"map.exr\"]\n";
    let scene = BASE.replace("WorldBegin\n", &format!("WorldBegin\n{light}"));
    let map = dir.path().join("map.exr");
    fs::write(&map, b"image bytes used for the key").unwrap();
    let before = resolve(dir.path(), &scene, &mut cache);
    let rotated = resolve(
        dir.path(),
        &scene.replace(
            light,
            &format!("AttributeBegin\nRotate 45 0 1 0\n{light}AttributeEnd\n"),
        ),
        &mut cache,
    );
    assert_ne!(
        before.manifest.lights[0].world_from_light,
        rotated.manifest.lights[0].world_from_light
    );
    assert_eq!(before.appearance_keys, rotated.appearance_keys);
    fs::write(&map, b"replacement image bytes").unwrap();
    let replacement = resolve(dir.path(), &scene, &mut cache);
    assert_ne!(before.appearance_keys, replacement.appearance_keys);
    assert_eq!(before.mesh_keys, replacement.mesh_keys);
}
