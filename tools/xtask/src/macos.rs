//! The macOS app bundle and its disk image.
use crate::{BINARIES, status};
use std::{fs, os::unix::fs::symlink, path::Path, process::Command};

const IDENTIFIER: &str = "io.github.ototoi.pbrt-ui";
/// The oldest macOS the aarch64 toolchain targets by default.
const MINIMUM_SYSTEM: &str = "11.0";

/// Completes `app` (its `Contents/MacOS` already holds the programs) and signs it.
pub fn bundle(root: &Path, app: &Path) -> Result<(), String> {
    let contents = app.join("Contents");
    write(&contents.join("Info.plist"), &info_plist())?;
    let resources = contents.join("Resources");
    fs::create_dir_all(&resources).map_err(|e| format!("{}: {e}", resources.display()))?;
    icns(
        &root.join("crates/desktop/assets/pbrt-ui.png"),
        &resources.join("pbrt-ui.icns"),
        &root.join("target/pbrt-ui.iconset"),
    )?;
    sign(app)
}

fn info_plist() -> String {
    let version = env!("CARGO_PKG_VERSION");
    format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
	<key>CFBundleDevelopmentRegion</key>
	<string>en</string>
	<key>CFBundleDisplayName</key>
	<string>pbrt-ui</string>
	<key>CFBundleExecutable</key>
	<string>pbrt-ui</string>
	<key>CFBundleIconFile</key>
	<string>pbrt-ui</string>
	<key>CFBundleIdentifier</key>
	<string>{IDENTIFIER}</string>
	<key>CFBundleInfoDictionaryVersion</key>
	<string>6.0</string>
	<key>CFBundleName</key>
	<string>pbrt-ui</string>
	<key>CFBundlePackageType</key>
	<string>APPL</string>
	<key>CFBundleShortVersionString</key>
	<string>{version}</string>
	<key>CFBundleVersion</key>
	<string>{version}</string>
	<key>LSApplicationCategoryType</key>
	<string>public.app-category.graphics-design</string>
	<key>LSMinimumSystemVersion</key>
	<string>{MINIMUM_SYSTEM}</string>
	<key>NSHighResolutionCapable</key>
	<true/>
	<key>NSSupportsAutomaticGraphicsSwitching</key>
	<true/>
</dict>
</plist>
"#
    )
}

/// Scales the 256 px source into an iconset, then packs it.
fn icns(source: &Path, out: &Path, iconset: &Path) -> Result<(), String> {
    if iconset.exists() {
        fs::remove_dir_all(iconset).map_err(|e| format!("{}: {e}", iconset.display()))?;
    }
    fs::create_dir_all(iconset).map_err(|e| format!("{}: {e}", iconset.display()))?;
    for (name, pixels) in [
        ("icon_16x16", 16),
        ("icon_16x16@2x", 32),
        ("icon_32x32", 32),
        ("icon_32x32@2x", 64),
        ("icon_128x128", 128),
        ("icon_128x128@2x", 256),
        ("icon_256x256", 256),
    ] {
        let pixels = pixels.to_string();
        status(
            Command::new("sips")
                .args(["-z", &pixels, &pixels])
                .arg(source)
                .arg("--out")
                .arg(iconset.join(format!("{name}.png")))
                .stdout(std::process::Stdio::null()),
        )?;
    }
    status(
        Command::new("iconutil")
            .args(["-c", "icns", "-o"])
            .arg(out)
            .arg(iconset),
    )
}

/// Ad hoc for now: the helpers first, then the bundle, which seals
/// `Info.plist` and the resources with the main executable. A Developer ID
/// signature and notarization replace this step later.
fn sign(app: &Path) -> Result<(), String> {
    let programs = app.join("Contents/MacOS");
    for entry in fs::read_dir(&programs).map_err(|e| format!("{}: {e}", programs.display()))? {
        let path = entry.map_err(|e| e.to_string())?.path();
        if path.file_name().is_some_and(|name| name != BINARIES[0]) {
            status(codesign().arg(&path))?;
        }
    }
    status(codesign().arg(app))?;
    status(
        Command::new("codesign")
            .args(["--verify", "--strict", "--deep"])
            .arg(app),
    )
}

fn codesign() -> Command {
    let mut command = Command::new("codesign");
    command.args(["--force", "--sign", "-"]);
    command
}

/// Packs the release folder with an `/Applications` link beside the app.
pub fn dmg(root: &Path, dist: &Path, out: &Path) -> Result<(), String> {
    if !dist.join(crate::APP).is_dir() {
        return Err(format!("{} holds no {}", dist.display(), crate::APP));
    }
    let name = out
        .file_stem()
        .and_then(|stem| stem.to_str())
        .ok_or_else(|| format!("{}: no file name", out.display()))?;
    let staging = root.join("target/dmg").join(name);
    if staging.exists() {
        fs::remove_dir_all(&staging).map_err(|e| format!("{}: {e}", staging.display()))?;
    }
    fs::create_dir_all(staging.parent().unwrap_or(root))
        .map_err(|e| format!("{}: {e}", staging.display()))?;
    // ditto keeps the signature and extended attributes intact.
    status(Command::new("ditto").arg(dist).arg(&staging))?;
    symlink("/Applications", staging.join("Applications"))
        .map_err(|e| format!("{}: {e}", staging.display()))?;
    if let Some(parent) = out.parent().filter(|parent| !parent.as_os_str().is_empty()) {
        fs::create_dir_all(parent).map_err(|e| format!("{}: {e}", parent.display()))?;
    }
    status(
        Command::new("hdiutil")
            .args([
                "create", "-volname", name, "-fs", "HFS+", "-format", "UDZO", "-ov",
            ])
            .arg("-srcfolder")
            .arg(&staging)
            .arg(out),
    )?;
    println!("Built disk image: {}", out.display());
    Ok(())
}

fn write(path: &Path, text: &str) -> Result<(), String> {
    fs::write(path, text).map_err(|e| format!("{}: {e}", path.display()))
}
