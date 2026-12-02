//! `Library/Derived/<asset sha256>.ply`: the PLY pbrt reads for a mesh
//! asset, beside `<asset sha256>.ply.sha256` holding the PLY's own sha256
//! (the preview geometry cache verifies files by it). Regenerable, never
//! copied by Save As; a save prunes the ones no saved asset uses.
use super::ProjectStore;
use crate::{Asset, ProjectDocument, ProjectError, Result};
use image::{DynamicImage, GrayImage, ImageBuffer, ImageFormat, Luma};
use sha2::{Digest, Sha256};
use std::io::Write;
use std::path::{Path, PathBuf};

pub const DERIVED_PLY_VERSION: u32 = 1;
pub const DERIVED_CHANNEL_VERSION: u32 = 1;

/// Stable filename component for a thresholded alpha mask.
pub fn mask_key(threshold: f64) -> u32 {
    let threshold = if threshold.is_nan() {
        0.
    } else {
        threshold.clamp(0., 1.)
    };
    (threshold * 10_000.).round() as u32
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Channel {
    R,
    G,
    B,
    A,
}

impl Channel {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::R => "r",
            Self::G => "g",
            Self::B => "b",
            Self::A => "a",
        }
    }

    fn index(self) -> usize {
        match self {
            Self::R => 0,
            Self::G => 1,
            Self::B => 2,
            Self::A => 3,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DerivedPly {
    pub path: PathBuf,
    pub sha256: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DerivedFile {
    pub path: PathBuf,
    pub sha256: String,
}

pub(crate) fn derived_root(project: &Path) -> PathBuf {
    project
        .join("Library/Derived")
        .join(DERIVED_PLY_VERSION.to_string())
}

fn is_sha256(text: &str) -> bool {
    text.len() == 64 && text.bytes().all(|b| b.is_ascii_hexdigit())
}

/// Temp file in the same folder, then rename: a preview and a render making
/// the same PLY at once both publish whole files.
fn publish(directory: &Path, name: &str, bytes: &[u8]) -> Result<()> {
    let mut file = tempfile::Builder::new()
        .prefix(".derived-")
        .tempfile_in(directory)?;
    file.write_all(bytes)?;
    let target = directory.join(name);
    match file.persist(&target) {
        Ok(_) => Ok(()),
        // Windows refuses to replace a file another process (a render) has
        // open; the same bytes already there are as good as ours.
        Err(_) if std::fs::read(&target).is_ok_and(|existing| existing == bytes) => Ok(()),
        Err(error) => Err(error.error.into()),
    }
}

impl ProjectStore {
    pub fn derived_root(&self) -> PathBuf {
        derived_root(self.directory())
    }

    /// The derived PLY when it and its sidecar are already there, without
    /// resolving or reading the asset.
    pub fn existing_derived_ply(&self, asset: &Asset) -> Option<DerivedPly> {
        if !is_sha256(&asset.sha256) {
            return None;
        }
        let name = format!("{}.ply", asset.sha256);
        let path = self.derived_root().join(&name);
        let sha256 = std::fs::read_to_string(self.derived_root().join(format!("{name}.sha256")))
            .ok()
            .filter(|sha256| is_sha256(sha256))?;
        path.is_file().then_some(DerivedPly { path, sha256 })
    }

    /// A previously generated single-channel PNG, without reading the source asset.
    pub fn existing_derived_channel(&self, asset: &Asset, channel: Channel) -> Option<DerivedFile> {
        if !is_sha256(&asset.sha256) {
            return None;
        }
        let name = format!("{}.{}.png", asset.sha256, channel.as_str());
        let root = self.derived_root();
        let path = root.join(&name);
        let sha256 = std::fs::read_to_string(root.join(format!("{name}.sha256")))
            .ok()
            .filter(|sha256| is_sha256(sha256))?;
        path.is_file().then_some(DerivedFile { path, sha256 })
    }

    /// Throws away the derived channel image and its sidecar and makes them
    /// again, for an image whose bytes no longer match its sidecar.
    pub fn rebuild_derived_channel(
        &self,
        asset: &Asset,
        source: &Path,
        channel: Channel,
    ) -> Result<DerivedFile> {
        let name = format!("{}.{}.png", asset.sha256, channel.as_str());
        for path in [
            self.derived_root().join(format!("{name}.sha256")),
            self.derived_root().join(&name),
        ] {
            match std::fs::remove_file(path) {
                Err(error) if error.kind() != std::io::ErrorKind::NotFound => {
                    return Err(error.into());
                }
                _ => {}
            }
        }
        self.derived_channel(asset, source, channel)
    }

    /// A previously generated thresholded alpha mask, without reading its source.
    pub fn existing_derived_mask(&self, asset: &Asset, threshold: f64) -> Option<DerivedFile> {
        if !is_sha256(&asset.sha256) {
            return None;
        }
        let name = format!("{}.mask-{}.png", asset.sha256, mask_key(threshold));
        let root = self.derived_root();
        let path = root.join(&name);
        let sha256 = std::fs::read_to_string(root.join(format!("{name}.sha256")))
            .ok()
            .filter(|sha256| is_sha256(sha256))?;
        path.is_file().then_some(DerivedFile { path, sha256 })
    }

    /// Throws away a derived mask and its sidecar and makes them again.
    pub fn rebuild_derived_mask(
        &self,
        asset: &Asset,
        source: &Path,
        threshold: f64,
    ) -> Result<DerivedFile> {
        let name = format!("{}.mask-{}.png", asset.sha256, mask_key(threshold));
        for path in [
            self.derived_root().join(format!("{name}.sha256")),
            self.derived_root().join(&name),
        ] {
            match std::fs::remove_file(path) {
                Err(error) if error.kind() != std::io::ErrorKind::NotFound => {
                    return Err(error.into());
                }
                _ => {}
            }
        }
        self.derived_mask(asset, source, threshold)
    }

    /// A previously generated normal map with its green channel flipped.
    pub fn existing_derived_normal_flip_g(&self, asset: &Asset) -> Option<DerivedFile> {
        if !is_sha256(&asset.sha256) {
            return None;
        }
        let name = format!("{}.normal-flip-g.png", asset.sha256);
        let root = self.derived_root();
        let path = root.join(&name);
        let sha256 = std::fs::read_to_string(root.join(format!("{name}.sha256")))
            .ok()
            .filter(|sha256| is_sha256(sha256))?;
        path.is_file().then_some(DerivedFile { path, sha256 })
    }

    /// Throws away a derived normal map and its sidecar and makes them again.
    pub fn rebuild_derived_normal_flip_g(
        &self,
        asset: &Asset,
        source: &Path,
    ) -> Result<DerivedFile> {
        let name = format!("{}.normal-flip-g.png", asset.sha256);
        for path in [
            self.derived_root().join(format!("{name}.sha256")),
            self.derived_root().join(&name),
        ] {
            match std::fs::remove_file(path) {
                Err(error) if error.kind() != std::io::ErrorKind::NotFound => {
                    return Err(error.into());
                }
                _ => {}
            }
        }
        self.derived_normal_flip_g(asset, source)
    }

    /// Flip only the green channel of an image asset, preserving its precision.
    pub fn derived_normal_flip_g(&self, asset: &Asset, source: &Path) -> Result<DerivedFile> {
        if !asset.media_type.starts_with("image/") {
            return Err(ProjectError::Invalid(format!(
                "{} is not an image asset",
                asset.location
            )));
        }
        if !is_sha256(&asset.sha256) {
            return Err(ProjectError::Invalid(format!(
                "{} has no valid sha256",
                asset.location
            )));
        }
        let bytes = std::fs::read(source)?;
        if format!("{:x}", Sha256::digest(&bytes)) != asset.sha256 {
            return Err(ProjectError::Invalid(format!(
                "asset changed outside the application: {}",
                asset.location
            )));
        }
        if let Some(derived) = self.existing_derived_normal_flip_g(asset) {
            return Ok(derived);
        }
        let decoded = image::load_from_memory(&bytes)
            .map_err(|error| ProjectError::Invalid(format!("{}: {error}", asset.location)))?;
        let flipped = match decoded {
            DynamicImage::ImageRgb8(mut image) => {
                for pixel in image.pixels_mut() {
                    pixel[1] = 255 - pixel[1];
                }
                DynamicImage::ImageRgb8(image)
            }
            DynamicImage::ImageRgba8(mut image) => {
                for pixel in image.pixels_mut() {
                    pixel[1] = 255 - pixel[1];
                }
                DynamicImage::ImageRgba8(image)
            }
            DynamicImage::ImageRgb16(mut image) => {
                for pixel in image.pixels_mut() {
                    pixel[1] = 65535 - pixel[1];
                }
                DynamicImage::ImageRgb16(image)
            }
            DynamicImage::ImageRgba16(mut image) => {
                for pixel in image.pixels_mut() {
                    pixel[1] = 65535 - pixel[1];
                }
                DynamicImage::ImageRgba16(image)
            }
            _ => {
                return Err(ProjectError::Invalid(format!(
                    "{} has an unsupported normal map representation",
                    asset.location
                )));
            }
        };
        let mut encoded = std::io::Cursor::new(Vec::new());
        flipped
            .write_to(&mut encoded, ImageFormat::Png)
            .map_err(|error| ProjectError::Invalid(format!("{}: {error}", asset.location)))?;
        let png = encoded.into_inner();
        let sha256 = format!("{:x}", Sha256::digest(&png));
        let name = format!("{}.normal-flip-g.png", asset.sha256);
        let root = self.derived_root();
        std::fs::create_dir_all(&root)?;
        publish(&root, &name, &png)?;
        publish(&root, &format!("{name}.sha256"), sha256.as_bytes())?;
        Ok(DerivedFile {
            path: root.join(name),
            sha256,
        })
    }

    /// Bake an alpha threshold into an 8-bit grayscale PNG.
    pub fn derived_mask(
        &self,
        asset: &Asset,
        source: &Path,
        threshold: f64,
    ) -> Result<DerivedFile> {
        if !asset.media_type.starts_with("image/") {
            return Err(ProjectError::Invalid(format!(
                "{} is not an image asset",
                asset.location
            )));
        }
        if !is_sha256(&asset.sha256) {
            return Err(ProjectError::Invalid(format!(
                "{} has no valid sha256",
                asset.location
            )));
        }
        let bytes = std::fs::read(source)?;
        if format!("{:x}", Sha256::digest(&bytes)) != asset.sha256 {
            return Err(ProjectError::Invalid(format!(
                "asset changed outside the application: {}",
                asset.location
            )));
        }
        if let Some(derived) = self.existing_derived_mask(asset, threshold) {
            return Ok(derived);
        }
        let decoded = image::load_from_memory(&bytes)
            .map_err(|error| ProjectError::Invalid(format!("{}: {error}", asset.location)))?;
        let (width, height) = (decoded.width(), decoded.height());
        let cutoff = if threshold.is_nan() {
            0.
        } else {
            threshold.clamp(0., 1.)
        };
        let rgba = decoded.to_rgba16();
        let gray = GrayImage::from_raw(
            width,
            height,
            rgba.pixels()
                .map(|pixel| {
                    if f64::from(pixel[3]) / 65535. >= cutoff {
                        255
                    } else {
                        0
                    }
                })
                .collect(),
        )
        .expect("channel count preserves dimensions");
        let mut encoded = std::io::Cursor::new(Vec::new());
        DynamicImage::ImageLuma8(gray)
            .write_to(&mut encoded, ImageFormat::Png)
            .map_err(|error| ProjectError::Invalid(format!("{}: {error}", asset.location)))?;
        let png = encoded.into_inner();
        let sha256 = format!("{:x}", Sha256::digest(&png));
        let name = format!("{}.mask-{}.png", asset.sha256, mask_key(threshold));
        let root = self.derived_root();
        std::fs::create_dir_all(&root)?;
        publish(&root, &name, &png)?;
        publish(&root, &format!("{name}.sha256"), sha256.as_bytes())?;
        Ok(DerivedFile {
            path: root.join(name),
            sha256,
        })
    }

    /// Extract one channel from an image asset as a grayscale PNG.
    pub fn derived_channel(
        &self,
        asset: &Asset,
        source: &Path,
        channel: Channel,
    ) -> Result<DerivedFile> {
        if !asset.media_type.starts_with("image/") {
            return Err(ProjectError::Invalid(format!(
                "{} is not an image asset",
                asset.location
            )));
        }
        if !is_sha256(&asset.sha256) {
            return Err(ProjectError::Invalid(format!(
                "{} has no valid sha256",
                asset.location
            )));
        }
        let bytes = std::fs::read(source)?;
        if format!("{:x}", Sha256::digest(&bytes)) != asset.sha256 {
            return Err(ProjectError::Invalid(format!(
                "asset changed outside the application: {}",
                asset.location
            )));
        }
        if let Some(derived) = self.existing_derived_channel(asset, channel) {
            return Ok(derived);
        }
        let decoded = image::load_from_memory(&bytes)
            .map_err(|error| ProjectError::Invalid(format!("{}: {error}", asset.location)))?;
        let index = channel.index();
        let gray = match decoded {
            DynamicImage::ImageLuma8(image) => {
                let values = image.pixels().map(|pixel| pixel[0]).collect();
                DynamicImage::ImageLuma8(
                    ImageBuffer::<Luma<u8>, Vec<u8>>::from_raw(
                        image.width(),
                        image.height(),
                        values,
                    )
                    .expect("channel count preserves dimensions"),
                )
            }
            DynamicImage::ImageLumaA8(image) => {
                let values = image
                    .pixels()
                    .map(|pixel| if index == 3 { pixel[1] } else { pixel[0] })
                    .collect();
                DynamicImage::ImageLuma8(
                    GrayImage::from_raw(image.width(), image.height(), values)
                        .expect("channel count preserves dimensions"),
                )
            }
            DynamicImage::ImageRgb8(image) => {
                let values = image.pixels().map(|pixel| pixel[index.min(2)]).collect();
                DynamicImage::ImageLuma8(
                    GrayImage::from_raw(image.width(), image.height(), values)
                        .expect("channel count preserves dimensions"),
                )
            }
            DynamicImage::ImageRgba8(image) => {
                let values = image.pixels().map(|pixel| pixel[index]).collect();
                DynamicImage::ImageLuma8(
                    GrayImage::from_raw(image.width(), image.height(), values)
                        .expect("channel count preserves dimensions"),
                )
            }
            DynamicImage::ImageLuma16(image) => {
                let values = image.pixels().map(|pixel| pixel[0]).collect();
                DynamicImage::ImageLuma16(
                    ImageBuffer::<Luma<u16>, Vec<u16>>::from_raw(
                        image.width(),
                        image.height(),
                        values,
                    )
                    .expect("channel count preserves dimensions"),
                )
            }
            DynamicImage::ImageLumaA16(image) => {
                let values = image
                    .pixels()
                    .map(|pixel| if index == 3 { pixel[1] } else { pixel[0] })
                    .collect();
                DynamicImage::ImageLuma16(
                    ImageBuffer::<Luma<u16>, Vec<u16>>::from_raw(
                        image.width(),
                        image.height(),
                        values,
                    )
                    .expect("channel count preserves dimensions"),
                )
            }
            DynamicImage::ImageRgb16(image) => {
                let values = image.pixels().map(|pixel| pixel[index.min(2)]).collect();
                DynamicImage::ImageLuma16(
                    ImageBuffer::<Luma<u16>, Vec<u16>>::from_raw(
                        image.width(),
                        image.height(),
                        values,
                    )
                    .expect("channel count preserves dimensions"),
                )
            }
            DynamicImage::ImageRgba16(image) => {
                let values = image.pixels().map(|pixel| pixel[index]).collect();
                DynamicImage::ImageLuma16(
                    ImageBuffer::<Luma<u16>, Vec<u16>>::from_raw(
                        image.width(),
                        image.height(),
                        values,
                    )
                    .expect("channel count preserves dimensions"),
                )
            }
            DynamicImage::ImageRgb32F(image) => {
                let values = image
                    .pixels()
                    .map(|pixel| (pixel[index.min(2)].clamp(0., 1.) * 65535.).round() as u16)
                    .collect();
                DynamicImage::ImageLuma16(
                    ImageBuffer::<Luma<u16>, Vec<u16>>::from_raw(
                        image.width(),
                        image.height(),
                        values,
                    )
                    .expect("channel count preserves dimensions"),
                )
            }
            DynamicImage::ImageRgba32F(image) => {
                let values = image
                    .pixels()
                    .map(|pixel| (pixel[index].clamp(0., 1.) * 65535.).round() as u16)
                    .collect();
                DynamicImage::ImageLuma16(
                    ImageBuffer::<Luma<u16>, Vec<u16>>::from_raw(
                        image.width(),
                        image.height(),
                        values,
                    )
                    .expect("channel count preserves dimensions"),
                )
            }
            _ => {
                return Err(ProjectError::Invalid(format!(
                    "{} has an unsupported image representation",
                    asset.location
                )));
            }
        };
        let mut encoded = std::io::Cursor::new(Vec::new());
        gray.write_to(&mut encoded, ImageFormat::Png)
            .map_err(|error| ProjectError::Invalid(format!("{}: {error}", asset.location)))?;
        let png = encoded.into_inner();
        let sha256 = format!("{:x}", Sha256::digest(&png));
        let name = format!("{}.{}.png", asset.sha256, channel.as_str());
        let root = self.derived_root();
        std::fs::create_dir_all(&root)?;
        publish(&root, &name, &png)?;
        publish(&root, &format!("{name}.sha256"), sha256.as_bytes())?;
        Ok(DerivedFile {
            path: root.join(name),
            sha256,
        })
    }

    /// `source` holds the asset's current bytes (`ProjectSnapshot::asset_path`,
    /// so an Undo payload works too).
    pub fn derived_ply(&self, asset: &Asset, source: &Path) -> Result<DerivedPly> {
        if asset.media_type != mesh::MEDIA_TYPE {
            return Err(ProjectError::Invalid(format!(
                "{} is not a mesh asset",
                asset.location
            )));
        }
        if !is_sha256(&asset.sha256) {
            return Err(ProjectError::Invalid(format!(
                "{} has no valid sha256",
                asset.location
            )));
        }
        if let Some(derived) = self.existing_derived_ply(asset) {
            return Ok(derived);
        }
        let root = self.derived_root();
        let name = format!("{}.ply", asset.sha256);
        let path = root.join(&name);
        let bytes = std::fs::read(source)?;
        if format!("{:x}", Sha256::digest(&bytes)) != asset.sha256 {
            return Err(ProjectError::Invalid(format!(
                "asset changed outside the application: {}",
                asset.location
            )));
        }
        let mesh =
            mesh::decode(&bytes).map_err(|error| ProjectError::Invalid(error.to_string()))?;
        let mut ply = Vec::new();
        mesh::to_ply(&mesh, &mut ply).map_err(|error| ProjectError::Invalid(error.to_string()))?;
        let sha256 = format!("{:x}", Sha256::digest(&ply));
        std::fs::create_dir_all(&root)?;
        publish(&root, &name, &ply)?;
        publish(&root, &format!("{name}.sha256"), sha256.as_bytes())?;
        Ok(DerivedPly { path, sha256 })
    }

    /// Throws away the derived PLY and its sidecar and makes them again, for
    /// a PLY whose bytes no longer match its sidecar.
    pub fn rebuild_derived_ply(&self, asset: &Asset, source: &Path) -> Result<DerivedPly> {
        let name = format!("{}.ply", asset.sha256);
        for path in [
            self.derived_root().join(format!("{name}.sha256")),
            self.derived_root().join(&name),
        ] {
            match std::fs::remove_file(path) {
                Err(error) if error.kind() != std::io::ErrorKind::NotFound => {
                    return Err(error.into());
                }
                _ => {}
            }
        }
        self.derived_ply(asset, source)
    }
}

/// A temp file this old belongs to a write that never finished.
const STALE_TEMPORARY: std::time::Duration = std::time::Duration::from_secs(3600);

/// Removes derived PLYs (and sidecars) no mesh asset of `document` uses.
/// Best effort: a file that cannot be removed waits for the next save.
pub(crate) fn prune(project: &Path, document: &ProjectDocument) {
    let used: std::collections::BTreeSet<&str> = document
        .assets
        .values()
        .filter(|asset| asset.media_type == mesh::MEDIA_TYPE)
        .map(|asset| asset.sha256.as_str())
        .collect();
    let used_images: std::collections::BTreeSet<&str> = document
        .assets
        .values()
        .filter(|asset| asset.media_type.starts_with("image/"))
        .map(|asset| asset.sha256.as_str())
        .collect();
    if let Ok(entries) = std::fs::read_dir(derived_root(project)) {
        for entry in entries.flatten() {
            let name = entry.file_name();
            let Some(name) = name.to_str() else { continue };
            let ply_stem = name
                .strip_suffix(".ply.sha256")
                .or_else(|| name.strip_suffix(".ply"));
            if name.starts_with(".derived-") {
                let stale = entry
                    .metadata()
                    .and_then(|metadata| metadata.modified())
                    .ok()
                    .and_then(|modified| modified.elapsed().ok())
                    .is_some_and(|age| age > STALE_TEMPORARY);
                if stale {
                    let _ = std::fs::remove_file(entry.path());
                }
                continue;
            }
            // Only our own names: a temp file being written is left alone.
            if let Some(stem) = ply_stem
                && is_sha256(stem)
                && !used.contains(stem)
            {
                let _ = std::fs::remove_file(entry.path());
            }
            let channel_stem = name
                .strip_suffix(".png.sha256")
                .or_else(|| name.strip_suffix(".png"));
            if let Some((hash, channel)) = channel_stem.and_then(|stem| stem.rsplit_once('.'))
                && is_sha256(hash)
                && matches!(channel, "r" | "g" | "b" | "a")
                && !used_images.contains(hash)
            {
                let _ = std::fs::remove_file(entry.path());
            }
            let mask_stem = name
                .strip_suffix(".png.sha256")
                .or_else(|| name.strip_suffix(".png"));
            if let Some((hash, mask)) = mask_stem.and_then(|stem| stem.rsplit_once('.'))
                && is_sha256(hash)
                && mask.strip_prefix("mask-").is_some_and(|key| {
                    !key.is_empty() && key.bytes().all(|byte| byte.is_ascii_digit())
                })
                && !used_images.contains(hash)
            {
                let _ = std::fs::remove_file(entry.path());
            }
            if let Some(hash) = name
                .strip_suffix(".normal-flip-g.png.sha256")
                .or_else(|| name.strip_suffix(".normal-flip-g.png"))
                && is_sha256(hash)
                && !used_images.contains(hash)
            {
                let _ = std::fs::remove_file(entry.path());
            }
        }
    }

    let versions = project.join("Library/Derived");
    let Ok(entries) = std::fs::read_dir(versions) else {
        return;
    };
    let current = DERIVED_PLY_VERSION.to_string();
    for entry in entries.flatten() {
        let name = entry.file_name();
        let Some(name) = name.to_str() else { continue };
        if name != current && !name.is_empty() && name.bytes().all(|byte| byte.is_ascii_digit()) {
            let _ = std::fs::remove_dir_all(entry.path());
        }
    }
}
