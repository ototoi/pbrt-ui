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

/// Whether a PNG or JPEG stores no colour, read from its header alone.
pub fn is_grayscale(bytes: &[u8]) -> bool {
    if bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
        // IHDR's colour type: 0 is gray and 4 is gray with alpha.
        return matches!(bytes.get(25), Some(0 | 4));
    }
    // JPEG: step over the segments to the frame header (SOF).
    let mut rest = match bytes.strip_prefix(&[0xff, 0xd8]) {
        Some(rest) => rest,
        None => return false,
    };
    while let [0xff, marker, high, low, ..] = *rest {
        if marker == 0xff {
            // A fill byte before the marker.
            rest = &rest[1..];
            continue;
        }
        // C4, C8 and CC are not frame headers.
        if matches!(marker, 0xc0..=0xcf) && !matches!(marker, 0xc4 | 0xc8 | 0xcc) {
            // Length (2), precision (1), size (4), then the component count.
            return rest.get(9) == Some(&1);
        }
        let length = usize::from(u16::from_be_bytes([high, low]));
        rest = rest.get(2 + length..).unwrap_or_default();
    }
    false
}

#[cfg(test)]
mod tests {
    use super::is_grayscale;

    #[test]
    fn grayscale_is_read_from_the_header() {
        let png = |colour: u8| {
            let mut bytes = b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR\0\0\0\x01\0\0\0\x01\x08".to_vec();
            bytes.push(colour);
            bytes
        };
        assert!(is_grayscale(&png(0)) && is_grayscale(&png(4)));
        assert!(!is_grayscale(&png(2)) && !is_grayscale(&png(3)) && !is_grayscale(&png(6)));
        let jpeg = |components: u8| {
            let mut bytes = vec![0xff, 0xd8, 0xff, 0xe0, 0, 4, 1, 2, 0xff, 0xc4, 0, 3, 9];
            bytes.extend([0xff, 0xff, 0xc2, 0, 11, 8, 0, 1, 0, 1, components]);
            bytes
        };
        assert!(is_grayscale(&jpeg(1)));
        assert!(!is_grayscale(&jpeg(3)));
        for broken in [&b""[..], b"\xff\xd8", b"\xff\xd8\xff\xe0\0\0", b"GIF89a"] {
            assert!(!is_grayscale(broken));
        }
    }
}
