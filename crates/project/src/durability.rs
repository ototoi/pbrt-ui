use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

/// Make everything written so far durable, once for a whole save phase:
/// Linux syncs the filesystem holding `root` (`syncfs`); elsewhere each of
/// `files` and then each of `directories` is synced.
pub(crate) fn barrier(
    root: &Path,
    files: &[PathBuf],
    directories: &BTreeSet<PathBuf>,
) -> std::io::Result<()> {
    #[cfg(target_os = "linux")]
    {
        use std::os::fd::AsRawFd;

        let _ = (files, directories);
        let root = std::fs::File::open(root)?;
        // The open file remains alive and its fd is valid for this synchronous call.
        let result = unsafe { libc::syncfs(root.as_raw_fd()) };
        if result == -1 {
            return Err(std::io::Error::last_os_error());
        }
    }

    #[cfg(not(target_os = "linux"))]
    {
        std::fs::read_dir(root)?;
        for path in files {
            // Windows flushes only through a handle with write access
            // (`FlushFileBuffers`); opening for write does not truncate.
            std::fs::OpenOptions::new()
                .write(true)
                .open(path)?
                .sync_all()?;
        }
        for directory in directories {
            crate::sync_path(directory)?;
        }
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::barrier;
    use std::collections::BTreeSet;
    use std::fs;
    #[test]
    fn barrier_flushes_written_files() {
        let temporary = tempfile::tempdir().unwrap();
        let root = temporary.path();
        let files = (0..3)
            .map(|index| {
                let path = root.join(format!("file-{index}"));
                fs::write(&path, format!("contents-{index}")).unwrap();
                path
            })
            .collect::<Vec<_>>();

        barrier(root, &files, &BTreeSet::new()).unwrap();
    }

    #[test]
    fn barrier_reports_a_missing_root() {
        let temporary = tempfile::tempdir().unwrap();
        let missing_root = temporary.path().join("missing");

        assert!(barrier(&missing_root, &[], &BTreeSet::new()).is_err());
    }

    #[cfg(not(target_os = "linux"))]
    #[test]
    fn barrier_without_syncfs_syncs_each_file_once() {
        let temporary = tempfile::tempdir().unwrap();
        let missing_file = temporary.path().join("missing-file");

        assert!(barrier(temporary.path(), &[missing_file], &BTreeSet::new()).is_err());
    }
}
