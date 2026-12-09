use gltf_io::{ImportOptions, prepare};
use std::{collections::BTreeMap, env, path::Path};

fn main() {
    let mut failed = false;
    for argument in env::args_os().skip(1) {
        let path = Path::new(&argument);
        match prepare(path, &ImportOptions::default(), &env::temp_dir(), || false) {
            Ok(result) => {
                let document = result.prepared.document();
                let definitions = document
                    .resources
                    .values()
                    .filter(|resource| resource.kind == project::ResourceKind::ObjectDefinition)
                    .count();
                let materials = document
                    .resources
                    .values()
                    .filter(|resource| resource.kind == project::ResourceKind::Material)
                    .count();
                let mtoon_materials = document
                    .resources
                    .values()
                    .filter(|resource| {
                        resource.implementation == project::mtoon_material::IMPLEMENTATION
                    })
                    .count();
                let gltf_materials = materials - mtoon_materials;
                let humanoid_bones = document
                    .definition_nodes
                    .values()
                    .filter_map(|node| node.vrm.as_ref())
                    .map(|vrm| vrm.humanoid.len())
                    .sum::<usize>();
                let meshes = document
                    .assets
                    .values()
                    .filter(|asset| asset.media_type == mesh::MEDIA_TYPE)
                    .count();
                let images = document
                    .assets
                    .values()
                    .filter(|asset| asset.media_type.starts_with("image/"))
                    .count();
                let mut warnings = BTreeMap::<String, usize>::new();
                for diagnostic in &result.diagnostics {
                    *warnings.entry(diagnostic.code.clone()).or_default() += 1;
                }
                println!(
                    "{}\tdefinitions={definitions}\tmeshes={meshes}\tmaterials={materials}\tgltf_materials={gltf_materials}\tmtoon_materials={mtoon_materials}\thumanoid_bones={humanoid_bones}\timages={images}\twarnings={warnings:?}",
                    path.display()
                );
            }
            Err(error) => {
                failed = true;
                eprintln!("{}\tERROR\t{error}", path.display());
            }
        }
    }
    if failed {
        std::process::exit(1);
    }
}
