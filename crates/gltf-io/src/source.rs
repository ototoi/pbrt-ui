use crate::GltfError;
use base64::Engine;
use project::ImportDiagnostic;
use std::{
    collections::BTreeMap,
    fs,
    path::{Component, Path, PathBuf},
};

#[derive(Clone, Debug, Default)]
pub struct Buffers(pub BTreeMap<usize, Vec<u8>>);
#[derive(Clone, Debug, Default)]
pub struct Images(pub BTreeMap<usize, (Vec<u8>, String)>);

pub fn load(
    document: &gltf::Document,
    blob: Option<Vec<u8>>,
    base: &Path,
    warn: &mut Vec<ImportDiagnostic>,
) -> Result<(Buffers, Images), GltfError> {
    let mut buffers = Buffers::default();
    for buffer in document.buffers() {
        let bytes = match buffer.source() {
            gltf::buffer::Source::Bin => blob
                .clone()
                .ok_or_else(|| GltfError::Source("missing GLB binary chunk".into()))?,
            gltf::buffer::Source::Uri(uri) => read_uri(uri, base).map_err(GltfError::Source)?,
        };
        if bytes.len() < buffer.length() {
            return Err(GltfError::Source("buffer is shorter than declared".into()));
        }
        buffers.0.insert(buffer.index(), bytes);
    }
    let mut images = Images::default();
    for image in document.images() {
        let result = match image.source() {
            gltf::image::Source::View { view, mime_type } => {
                buffers.0.get(&view.buffer().index()).and_then(|b| {
                    view.offset()
                        .checked_add(view.length())
                        .and_then(|end| b.get(view.offset()..end))
                        .map(|s| (s.to_vec(), mime_type.to_owned()))
                })
            }
            gltf::image::Source::Uri { uri, mime_type } => read_uri(uri, base).ok().map(|b| {
                (
                    b,
                    mime_type
                        .map(str::to_owned)
                        .or_else(|| data_uri_media_type(uri))
                        .unwrap_or_else(|| sniff_media_type(uri)),
                )
            }),
        };
        match result {
            Some((bytes, media)) if media == "image/png" || media == "image/jpeg" => {
                images.0.insert(image.index(), (bytes, media));
            }
            _ => warn.push(ImportDiagnostic::warning(
                "gltf_image_skipped",
                "Image could not be read or uses an unsupported media type.",
                None,
            )),
        }
    }
    Ok((buffers, images))
}

fn read_uri(uri: &str, base: &Path) -> Result<Vec<u8>, String> {
    if let Some(data) = uri.strip_prefix("data:") {
        let (metadata, payload) = data
            .split_once(',')
            .ok_or_else(|| "invalid data URI".to_owned())?;
        if !metadata.ends_with(";base64") {
            return Err("only base64 data URIs are supported".into());
        }
        return base64::engine::general_purpose::STANDARD
            .decode(payload)
            .map_err(|e| e.to_string());
    }
    if uri.contains(':') || uri.starts_with('/') || uri.starts_with('\\') {
        return Err("URI is not a safe relative path".into());
    }
    let decoded = percent_decode(uri)?;
    let path = Path::new(&decoded);
    if path.components().any(|c| {
        matches!(
            c,
            Component::ParentDir | Component::RootDir | Component::Prefix(_)
        )
    }) {
        return Err("URI escapes the source directory".into());
    }
    // A symlink inside the folder must not lead outside it either.
    let root = base.canonicalize().map_err(|e| e.to_string())?;
    let target = base.join(path).canonicalize().map_err(|e| e.to_string())?;
    if !target.starts_with(&root) {
        return Err("URI escapes the source directory".into());
    }
    fs::read(target).map_err(|e| e.to_string())
}

fn percent_decode(value: &str) -> Result<String, String> {
    let bytes = value.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' {
            if i + 2 >= bytes.len() {
                return Err("invalid percent escape".into());
            }
            let hex = std::str::from_utf8(&bytes[i + 1..i + 3]).map_err(|e| e.to_string())?;
            out.push(u8::from_str_radix(hex, 16).map_err(|e| e.to_string())?);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8(out).map_err(|e| e.to_string())
}

/// `image/png` from `data:image/png;base64,...`.
fn data_uri_media_type(uri: &str) -> Option<String> {
    let media = uri.strip_prefix("data:")?.split([';', ',']).next()?;
    (!media.is_empty()).then(|| media.to_ascii_lowercase())
}

fn sniff_media_type(uri: &str) -> String {
    match PathBuf::from(uri)
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("")
        .to_ascii_lowercase()
        .as_str()
    {
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "webp" => "image/webp",
        "ktx2" => "image/ktx2",
        _ => "application/octet-stream",
    }
    .into()
}
