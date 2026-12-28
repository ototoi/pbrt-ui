//! The content identity of a project is a canonical
//! hash of what a save persists, so dirty compares content, not revisions.
//!
//! In: scenes and their nodes, resources (parameters, implementation,
//! placement), definition nodes, assets (placement, hash, size), folders,
//! imports, the project id and title. Out: the communication revision and
//! the per-record editions that move on every edit, the active/default scene
//! view state, and every cache or job status. Asset origins hash in
//! their persisted form — the resume-origin pointer is dropped at save.
use crate::model::*;
use crate::{Animator, CoordinateSystem};
use serde::Serialize;
use sha2::{Digest, Sha256};

/// The canonical content of one project, as `ContentId::of` hashes it.
#[derive(Serialize)]
struct Canonical<'a, S, D, R, A, I> {
    id: &'a ProjectId,
    title: &'a str,
    scenes: S,
    definition_nodes: D,
    resources: R,
    assets: A,
    folders: std::collections::BTreeSet<String>,
    imports: I,
}

#[derive(Serialize)]
struct CanonicalNode<'a> {
    id: &'a NodeId,
    label: &'a str,
    origin: &'a Option<Origin>,
    // Skipped when true so active nodes hash as before.
    #[serde(skip_serializing_if = "is_true")]
    active: bool,
    animator: &'a Option<Animator>,
    binding_override: &'a Option<String>,
    skin: &'a Option<crate::Skin>,
    vrm: &'a Option<crate::Vrm>,
    morph_weights: &'a Option<Vec<f32>>,
    bone: &'a Option<crate::Bone>,
    data: &'a NodeKind,
}

impl<'a> CanonicalNode<'a> {
    fn of(node: &'a Node) -> Self {
        Self {
            id: &node.id,
            label: &node.label,
            origin: &node.origin,
            active: node.active,
            animator: &node.animator,
            binding_override: &node.binding_override,
            skin: &node.skin,
            vrm: &node.vrm,
            morph_weights: &node.morph_weights,
            bone: &node.bone,
            data: &node.data,
        }
    }
}

#[derive(Serialize)]
struct CanonicalScene<'a, N> {
    id: &'a SceneId,
    label: &'a str,
    location: &'a str,
    options: &'a [NodeId],
    render_camera: Option<NodeId>,
    coordinate_system: CoordinateSystem,
    world: NodeId,
    nodes: N,
}

#[derive(Serialize)]
struct CanonicalResource<'a> {
    id: &'a ResourceId,
    label: &'a str,
    location: &'a str,
    kind: &'a ResourceKind,
    texture_value_type: &'a Option<TextureValueType>,
    implementation: &'a str,
    parameters: &'a [Parameter],
    definition_scope: &'a Option<NodeId>,
    declared_in: &'a Option<DeclarationState>,
    origin: &'a Option<Origin>,
}

#[derive(Serialize)]
struct CanonicalAsset<'a> {
    id: &'a AssetId,
    location: &'a str,
    media_type: &'a str,
    sha256: &'a str,
    size: u64,
    references: &'a [AssetId],
    /// The persisted origin: the resume pointer (`origin.origin`) is
    /// dropped at save, so it is not content either.
    origin: Option<CanonicalAssetOrigin<'a>>,
}

#[derive(Serialize)]
struct CanonicalAssetOrigin<'a> {
    logical_path: &'a str,
}

/// A map written straight into the hash. An edit hashes the whole project, so
/// building JSON values for every node first would make large projects slow.
struct Entries<F>(F);

impl<F, I, K, V> Serialize for Entries<F>
where
    F: Fn() -> I,
    I: Iterator<Item = (K, V)>,
    K: std::fmt::Display,
    V: Serialize,
{
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        // BTreeMap iteration is key order, so two equal documents hash the same bytes.
        serializer.collect_map((self.0)().map(|(key, value)| (key.to_string(), value)))
    }
}

struct HashWriter(Sha256);

impl std::io::Write for HashWriter {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        self.0.update(bytes);
        Ok(bytes.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

/// The identity of a project's saveable content: a SHA-256 over the
/// canonical form. Content does not change when revisions or
/// editions move, or when the active/default scene view state changes.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct ContentId(String);

impl ContentId {
    /// Hash a document's content. The canonical form mirrors what the
    /// folder store persists; the current branch's assets hash with the
    /// resume-origin pointer dropped, as the save does.
    pub fn of(document: &ProjectDocument) -> Self {
        let canonical = Canonical {
            id: &document.id,
            title: &document.title,
            scenes: Entries(|| {
                document.scenes.iter().map(|(id, scene)| {
                    let canonical = CanonicalScene {
                        id: &scene.id,
                        label: &scene.label,
                        location: &scene.location,
                        options: &scene.options,
                        render_camera: scene.render_camera,
                        coordinate_system: scene.coordinate_system,
                        world: scene.world,
                        nodes: Entries(|| nodes(&scene.nodes)),
                    };
                    (id, canonical)
                })
            }),
            definition_nodes: Entries(|| nodes(&document.definition_nodes)),
            resources: Entries(|| {
                document.resources.iter().map(|(id, resource)| {
                    let canonical = CanonicalResource {
                        id: &resource.id,
                        label: &resource.label,
                        location: &resource.location,
                        kind: &resource.kind,
                        texture_value_type: &resource.texture_value_type,
                        implementation: &resource.implementation,
                        parameters: &resource.parameters,
                        definition_scope: &resource.definition_scope,
                        declared_in: &resource.declared_in,
                        origin: &resource.origin,
                    };
                    (id, canonical)
                })
            }),
            // Built-in records are never saved: the nodes referring to them
            // carry the content, and an unreferenced leftover is not a change.
            assets: Entries(|| {
                document
                    .assets
                    .iter()
                    .filter(|(id, _)| crate::builtin_assets::builtin_asset(**id).is_none())
                    .map(|(id, asset)| {
                        let canonical = CanonicalAsset {
                            id: &asset.id,
                            location: &asset.location,
                            media_type: &asset.media_type,
                            sha256: &asset.sha256,
                            size: asset.size,
                            references: &asset.references,
                            origin: asset.origin.as_ref().map(|origin| CanonicalAssetOrigin {
                                logical_path: &origin.logical_path,
                            }),
                        };
                        (id, canonical)
                    })
            }),
            folders: canonical_folders(&document.folders),
            imports: Entries(|| document.imports.iter()),
        };
        let mut writer = std::io::BufWriter::new(HashWriter(Sha256::new()));
        serde_json::to_writer(&mut writer, &canonical).expect("canonical content serializes");
        let hasher = writer
            .into_inner()
            .unwrap_or_else(|_| unreachable!("hashing does not fail"))
            .0;
        Self(hex(&hasher.finalize()))
    }

    /// The hex digest, for wire receipts and records.
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

fn canonical_folders(
    folders: &std::collections::BTreeSet<String>,
) -> std::collections::BTreeSet<String> {
    let mut canonical = std::collections::BTreeSet::new();
    for folder in folders {
        let mut prefix = String::new();
        for component in folder.split('/') {
            if !prefix.is_empty() {
                prefix.push('/');
            }
            prefix.push_str(component);
            canonical.insert(prefix.clone());
        }
    }
    canonical
}

impl std::fmt::Display for ContentId {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

fn nodes(
    nodes: &std::collections::BTreeMap<NodeId, Node>,
) -> impl Iterator<Item = (&NodeId, CanonicalNode<'_>)> {
    nodes.iter().map(|(id, node)| (id, CanonicalNode::of(node)))
}

fn hex(bytes: &[u8]) -> String {
    let mut text = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        use std::fmt::Write as _;
        let _ = write!(text, "{byte:02x}");
    }
    text
}

fn is_true(value: &bool) -> bool {
    *value
}
