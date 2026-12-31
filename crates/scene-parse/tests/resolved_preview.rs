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

const TWO_SPHERES: &str = "WorldBegin\n\
    AttributeBegin\nTranslate 0 0 0\nShape \"sphere\" \"float radius\" [1]\nAttributeEnd\n\
    AttributeBegin\nTranslate 5 0 0\nShape \"sphere\" \"float radius\" [1]\nAttributeEnd\n";

fn resolve_entities(dir: &std::path::Path, body: &str, options: ParseOptions) -> ResolvedPreview {
    let path = write(dir, body);
    let document = scene_parse::document::read_document(&path).unwrap();
    // Each Shape line belongs to its own entity, as in a project preview.
    let entities: std::collections::BTreeMap<u32, protocol::EntityId> = body
        .lines()
        .enumerate()
        .filter(|(_, line)| line.starts_with("Shape"))
        .map(|(index, _)| {
            let line = index as u32 + 1;
            (line, protocol::EntityId(format!("node-{line}")))
        })
        .collect();
    let program = PreviewProgram {
        directives: document.directives,
        sources: document.sources,
        ..PreviewProgram::default()
    };
    resolve_preview(
        program,
        Some(&entities),
        dir,
        options,
        &mut GeometryCache::default(),
    )
    .unwrap()
}

#[test]
fn shapes_with_the_same_tessellation_draw_one_mesh() {
    let dir = tempfile::tempdir().unwrap();
    let preview = resolve_entities(dir.path(), TWO_SPHERES, ParseOptions::default());
    let manifest = &preview.manifest;
    assert_eq!(manifest.meshes.len(), 1);
    assert_eq!(manifest.draws.len(), 2);
    assert!(
        manifest
            .draws
            .iter()
            .all(|draw| draw.mesh_id == manifest.meshes[0].mesh_id)
    );
    // Distinct entities and placements, one mesh whose bounds cover both.
    assert_ne!(manifest.draws[0].entity_id, manifest.draws[1].entity_id);
    let bounds = &manifest.meshes[0].bounds;
    assert!(
        bounds.min[0] <= -0.99 && bounds.max[0] >= 5.99,
        "{bounds:?}"
    );
}

#[test]
fn a_shared_mesh_counts_once_against_the_geometry_budget() {
    let dir = tempfile::tempdir().unwrap();
    let one = resolve_entities(
        dir.path(),
        "WorldBegin\nShape \"sphere\" \"float radius\" [1]\n",
        ParseOptions::default(),
    );
    let bytes = one
        .manifest
        .blobs
        .values()
        .map(|file| file.size)
        .sum::<u64>() as usize;
    let preview = resolve_entities(
        dir.path(),
        TWO_SPHERES,
        ParseOptions {
            max_geometry_bytes: bytes,
            ..ParseOptions::default()
        },
    );
    assert_eq!(preview.manifest.draws.len(), 2);
    assert!(
        preview
            .diagnostics
            .iter()
            .all(|d| d.code != "preview_geometry_limit")
    );
}

#[test]
fn a_deformable_entity_keeps_its_own_mesh() {
    let dir = tempfile::tempdir().unwrap();
    let preview = resolve_entities(
        dir.path(),
        TWO_SPHERES,
        ParseOptions {
            unshared: ["node-8".to_string()].into(),
            ..ParseOptions::default()
        },
    );
    assert_eq!(preview.manifest.meshes.len(), 2);
    assert_ne!(
        preview.manifest.draws[0].mesh_id,
        preview.manifest.draws[1].mesh_id
    );
}

/// Two materials share the normal map `n.png`; a third has none.
const NORMAL_MAPPED: &str = "WorldBegin\n\
Material \"diffuse\" \"string normalmap\" \"n.png\"\nShape \"sphere\"\n\
Material \"conductor\" \"string normalmap\" \"n.png\"\nShape \"disk\"\n\
Material \"diffuse\" \"string normalmap\" \"\"\nShape \"disk\"\n";

fn normal_mapped(dir: &std::path::Path, normal_maps: bool) -> ResolvedPreview {
    let options = ParseOptions {
        normal_maps,
        ..Default::default()
    };
    resolve_with_options(dir, NORMAL_MAPPED, options, &mut GeometryCache::default())
}

#[test]
fn normal_maps_ride_along_only_when_asked() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join("n.png"), b"a picture").unwrap();
    let plain = normal_mapped(dir.path(), false);
    let mut asked = normal_mapped(dir.path(), true);
    assert!(plain.blobs.keys().all(|name| !name.contains("normalmap")));
    assert!(asked.diagnostics.is_empty(), "{:?}", asked.diagnostics);
    assert_eq!(asked.blobs.remove("normalmap/n.png").unwrap(), b"a picture");
    let record = asked.manifest.blobs.remove("normalmap/n.png").unwrap();
    assert_eq!(record.size, 9);
    assert_eq!(plain.blobs, asked.blobs);
    assert_eq!(plain.manifest, asked.manifest);
}

#[test]
fn measured_files_ride_along_like_normal_maps() {
    let dir = tempfile::tempdir().unwrap();
    let world = "WorldBegin\nMaterial \"measured\" \"string filename\" \"m.bsdf\"\n\
                 Shape \"sphere\"\nMaterial \"conductor\" \"string filename\" \"c\"\nShape \"disk\"\n";
    let mut resolve = |content: &[u8], normal_maps| {
        fs::write(dir.path().join("m.bsdf"), content).unwrap();
        let options = ParseOptions {
            normal_maps,
            ..Default::default()
        };
        resolve_with_options(dir.path(), world, options, &mut GeometryCache::default())
    };
    let names = |scene: &ResolvedPreview| -> Vec<_> {
        let names = scene.manifest.blobs.keys();
        names
            .filter(|n| n.contains("measured") || n.contains("/c"))
            .cloned()
            .collect()
    };
    assert!(names(&resolve(b"one", false)).is_empty());
    let one = resolve(b"one", true);
    assert_eq!(names(&one), ["measured/m.bsdf"]);
    assert_eq!(one.blobs["measured/m.bsdf"], b"one");
    let two = resolve(b"two", true);
    assert_ne!(
        one.appearance_keys["materials"],
        two.appearance_keys["materials"]
    );
}

#[test]
fn a_missing_normal_map_is_a_warning() {
    let dir = tempfile::tempdir().unwrap();
    let scene = normal_mapped(dir.path(), true);
    let codes: Vec<_> = scene.diagnostics.iter().map(|d| d.code.as_str()).collect();
    assert_eq!(codes, ["texture_failed"]);
    assert!(scene.diagnostics[0].message.contains("n.png"));
    assert_eq!(scene.manifest.draws.len(), 3);
}

#[test]
fn a_changed_normal_map_changes_the_appearance_key() {
    let dir = tempfile::tempdir().unwrap();
    for (normal_maps, changes) in [(true, true), (false, false)] {
        let mut keys = [b"one", b"two"].map(|picture| {
            fs::write(dir.path().join("n.png"), picture).unwrap();
            normal_mapped(dir.path(), normal_maps).appearance_keys
        });
        let [before, after] = keys.each_mut().map(|keys| keys.remove("materials"));
        assert!(before.is_some());
        assert_eq!(before != after, changes, "{normal_maps}");
    }
}
