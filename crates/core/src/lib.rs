//! Single-owner application state shared by GUI and socket callers.
pub use protocol as proto;
pub mod preview_bindings;
pub mod preview_update;
mod project_io;
pub mod runtime;
pub mod sequence;
pub mod services;
pub mod socket;
pub mod state;
pub mod view;
pub use runtime::{CoreHandle, CoreHost};
pub use state::{CoreState, LoadTask};

pub mod render_progress;

/// An absolute project path for unit tests on every platform.
#[cfg(test)]
pub(crate) const TEST_PROJECT: &str = if cfg!(windows) {
    r"C:\project"
} else {
    "/project"
};

mod import_prepare;
mod preview_patch;
mod preview_retarget;
mod preview_timing;

/// Per-user settings directory.
/// `XDG_CONFIG_HOME` wins on every OS so tests and development can redirect it;
/// otherwise the platform default: `~/.config`, `~/Library/Application Support`
/// or `%APPDATA%`.
pub fn config_directory(
    var: impl Fn(&str) -> Option<std::ffi::OsString>,
) -> Option<std::path::PathBuf> {
    let root = match var("XDG_CONFIG_HOME") {
        Some(root) => std::path::PathBuf::from(root),
        None if cfg!(target_os = "macos") => {
            std::path::PathBuf::from(var("HOME")?).join("Library/Application Support")
        }
        None if cfg!(windows) => std::path::PathBuf::from(var("APPDATA")?),
        None => std::path::PathBuf::from(var("HOME")?).join(".config"),
    };
    Some(root.join("pbrt-ui"))
}
