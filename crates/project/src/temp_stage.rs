//! Private temp stages (`pbrt-ui-payloads-*`, `pbrt-ui-import-*`) carry
//! their creator's pid, and the creator holds one owner lock for its
//! lifetime. A killed or crashed process cannot remove its stages, so the
//! first stage of every process sweeps the stages whose owner lock is free.
//! Same pattern as the desktop's preview slots.
use std::{
    collections::{BTreeMap, HashMap},
    fs::{self, File, OpenOptions},
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex, OnceLock, Weak,
        atomic::{AtomicBool, Ordering},
    },
};

const KINDS: [&str; 4] = [
    "pbrt-ui-payloads-",
    "pbrt-ui-import-",
    "pbrt-ui-viewer-",
    "pbrt-ui-jobs-",
];
const OWNER_PREFIX: &str = "pbrt-ui-stage-";

/// Create a stage of `kind` (one of `KINDS`) below `base`, readable by this user only:
/// staged payloads are hard links to project assets, and a world-readable
/// stage would expose them to other users.
pub(crate) fn tempdir_in(base: &Path, kind: &str) -> std::io::Result<Stage> {
    fs::create_dir_all(base)?;
    let owner = ensure_base(base)?;
    let mut builder = tempfile::Builder::new();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        builder.permissions(fs::Permissions::from_mode(0o700));
    }
    let dir = builder.prefix(&prefix(kind)).tempdir_in(base)?;
    Ok(Stage {
        dir: Some(dir),
        owner,
    })
}

/// A temporary stage and the owner lock protecting every stage in its base.
#[derive(Debug)]
pub struct Stage {
    // `Some` until drop, which removes the directory before the owner can go.
    dir: Option<tempfile::TempDir>,
    owner: Arc<OwnerLock>,
}

impl Stage {
    pub fn path(&self) -> &Path {
        self.dir
            .as_ref()
            .expect("a stage keeps its directory until drop")
            .path()
    }
}

impl Drop for Stage {
    fn drop(&mut self) {
        // A directory that resists removal keeps the owner marker, so a later
        // process's sweep can retry it.
        if let Some(dir) = self.dir.take()
            && dir.close().is_err()
        {
            self.owner.keep_marker.store(true, Ordering::Relaxed);
        }
    }
}

/// Create a swept, private temporary project root for a PBRT Viewer session.
pub fn viewer_tempdir_in(base: &Path) -> std::io::Result<Stage> {
    tempdir_in(base, KINDS[2])
}

/// Create a swept, private folder for one process's render and capture jobs.
pub fn jobs_tempdir_in(base: &Path) -> std::io::Result<Stage> {
    tempdir_in(base, KINDS[3])
}

/// Create directory components with private permissions where they are user
/// cache directories. Existing project directories retain their permissions.
pub(crate) fn create_private_dir_all(path: &Path) -> std::io::Result<()> {
    fs::create_dir_all(path)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(path, fs::Permissions::from_mode(0o700))?;
    }
    Ok(())
}

/// Takes this process's owner lock before the first stage exists, and
/// starts the one-time sweep.
#[derive(Debug)]
struct OwnerLock {
    path: PathBuf,
    file: Option<File>,
    /// Set when a stage under this owner could not be removed.
    keep_marker: AtomicBool,
}

impl Drop for OwnerLock {
    fn drop(&mut self) {
        // Only the holder of the lock owns the marker; it goes before the
        // lock does, so no sweep sees a free lock beside a live stage.
        if self.file.is_some() && !self.keep_marker.load(Ordering::Relaxed) {
            let _ = fs::remove_file(&self.path);
        }
    }
}

fn ensure_base(base: &Path) -> std::io::Result<Arc<OwnerLock>> {
    static OWNERS: OnceLock<Mutex<HashMap<PathBuf, Weak<OwnerLock>>>> = OnceLock::new();
    let pid = std::process::id();
    let owners = OWNERS.get_or_init(|| Mutex::new(HashMap::new()));
    // Taking the lock and publishing the owner happen under one guard: two
    // threads staging into a new base at once must not race, or one could
    // publish a lockless owner while the other drops the only lock. Nothing
    // in here can fail with `?`.
    let (owner, fresh) = {
        let mut owners = owners.lock().expect("stage owner map poisoned");
        match owners.get(base).and_then(Weak::upgrade) {
            Some(owner) => (owner, false),
            None => {
                // An owner file that is already there and free belongs to a
                // dead predecessor with this pid; the sweep skips its own
                // pid, so its stages go here, before this process creates any.
                let inherited = owner_path(base, pid).is_file();
                let file = take_owner_lock(base, pid);
                if inherited
                    && file.is_some()
                    && let Some(dirs) = stages_by_pid(base).remove(&pid)
                {
                    remove_all(dirs);
                }
                let owner = Arc::new(OwnerLock {
                    path: owner_path(base, pid),
                    file,
                    keep_marker: AtomicBool::new(false),
                });
                owners.insert(base.to_path_buf(), Arc::downgrade(&owner));
                (owner, true)
            }
        }
    };
    if fresh {
        let sweep_base = base.to_path_buf();
        std::thread::spawn(move || sweep(&sweep_base, pid));
    }
    Ok(owner)
}

fn prefix(kind: &str) -> String {
    let pid = std::process::id();
    format!("{kind}{pid}-")
}

fn owner_path(base: &Path, pid: u32) -> PathBuf {
    base.join(format!("{OWNER_PREFIX}{pid}.owner"))
}

fn take_owner_lock(base: &Path, pid: u32) -> Option<File> {
    let path = owner_path(base, pid);
    // A symlinked lock would be followed into someone else's file.
    if path
        .symlink_metadata()
        .is_ok_and(|metadata| !metadata.is_file())
    {
        return None;
    }
    let file = OpenOptions::new()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .open(&path)
        .ok()?;
    // Without the lock this process's stages are never judged orphaned:
    // they only miss the sweep.
    file.try_lock().ok().map(|()| file)
}

/// `<kind><pid>-<random>` → pid; anything else (older random-only names,
/// unrelated entries) is never touched.
fn stage_pid(name: &str) -> Option<u32> {
    let rest = KINDS.iter().find_map(|kind| name.strip_prefix(kind))?;
    let (pid, random) = rest.split_once('-')?;
    (!random.is_empty() && !pid.is_empty() && pid.bytes().all(|b| b.is_ascii_digit()))
        .then(|| pid.parse().ok())
        .flatten()
}

fn owner_pid(name: &str) -> Option<u32> {
    let pid = name.strip_prefix(OWNER_PREFIX)?.strip_suffix(".owner")?;
    (!pid.is_empty() && pid.bytes().all(|b| b.is_ascii_digit()))
        .then(|| pid.parse().ok())
        .flatten()
}

fn stages_by_pid(base: &Path) -> BTreeMap<u32, Vec<PathBuf>> {
    let mut stages: BTreeMap<u32, Vec<PathBuf>> = BTreeMap::new();
    let Ok(entries) = fs::read_dir(base) else {
        return stages;
    };
    for entry in entries.flatten() {
        let name = entry.file_name();
        let Some(name) = name.to_str() else { continue };
        if let Some(pid) = owner_pid(name) {
            stages.entry(pid).or_default();
        } else if let Some(pid) = stage_pid(name)
 // Directories only: a symlink is never followed or removed.
            && entry.file_type().is_ok_and(|kind| kind.is_dir())
        {
            stages.entry(pid).or_default().push(entry.path());
        }
    }
    stages
}

/// Best effort: errors are skipped, and the next process retries.
fn sweep(base: &Path, own_pid: u32) {
    let stages = stages_by_pid(base);
    for (pid, dirs) in stages {
        if pid == own_pid {
            continue;
        }
        let path = owner_path(base, pid);
        // No owner file: a stage being created right now, or one whose
        // owner never got the lock. Locked: the owner is alive.
        if !path
            .symlink_metadata()
            .is_ok_and(|metadata| metadata.is_file())
        {
            continue;
        }
        let Ok(owner) = OpenOptions::new().read(true).write(true).open(&path) else {
            continue;
        };
        if owner.try_lock().is_err() {
            continue;
        }
        // Holding the freed lock keeps a new process with the same pid out
        // until its predecessor's stages are gone. A stage that resists
        // removal keeps the owner file, so a later sweep retries it.
        if remove_all(dirs) {
            let _ = fs::remove_file(&path);
        }
    }
}

fn remove_all(dirs: Vec<PathBuf>) -> bool {
    // Try every directory even after a failure (`all` would stop at the first).
    dirs.into_iter()
        .filter(|dir| fs::remove_dir_all(dir).is_err())
        .count()
        == 0
}

#[cfg(test)]
mod tests {
    use super::*;

    fn stage(base: &Path, kind: &str, pid: u32) -> PathBuf {
        let dir = base.join(format!("{kind}{pid}-AbC123"));
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("x.payload"), b"bytes").unwrap();
        dir
    }

    fn owner_is_locked(base: &Path) -> bool {
        let path = owner_path(base, std::process::id());
        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .open(path)
            .unwrap();
        file.try_lock().is_err()
    }

    #[test]
    fn concurrent_first_stages_keep_a_locked_owner() {
        // Threads that stage into a new base at once must end up sharing the
        // owner that holds the lock, never a lockless one.
        for _ in 0..30 {
            let temporary = tempfile::tempdir().unwrap();
            let base = temporary.path().to_path_buf();
            let barrier = std::sync::Arc::new(std::sync::Barrier::new(8));
            let stages = (0..8)
                .map(|index| {
                    let (base, barrier) = (base.clone(), barrier.clone());
                    std::thread::spawn(move || {
                        barrier.wait();
                        tempdir_in(&base, KINDS[index % 2]).unwrap()
                    })
                })
                .collect::<Vec<_>>()
                .into_iter()
                .map(|thread| thread.join().unwrap())
                .collect::<Vec<_>>();
            assert!(owner_path(&base, std::process::id()).exists());
            assert!(owner_is_locked(&base));
            assert_eq!(stages.len(), 8);
        }
    }

    #[cfg(unix)]
    #[test]
    fn a_stage_that_resists_removal_keeps_its_owner_marker() {
        use std::os::unix::fs::PermissionsExt;
        // Permissions do not stop root, so there is nothing to observe.
        if unsafe { libc::geteuid() } == 0 {
            return;
        }
        let temporary = tempfile::tempdir().unwrap();
        let base = temporary.path();
        let stage = tempdir_in(base, KINDS[0]).unwrap();
        let stuck = stage.path().join("stuck");
        fs::create_dir(&stuck).unwrap();
        fs::write(stuck.join("payload"), b"x").unwrap();
        fs::set_permissions(&stuck, fs::Permissions::from_mode(0o500)).unwrap();
        let stage_path = stage.path().to_path_buf();
        {
            let _stage = stage;
        }
        // A later sweep can only retry a stage whose owner marker is left.
        assert!(owner_path(base, std::process::id()).exists());
        fs::set_permissions(&stuck, fs::Permissions::from_mode(0o700)).unwrap();
        fs::remove_dir_all(&stage_path).unwrap();
    }

    #[test]
    fn the_last_stage_of_a_base_releases_its_owner() {
        let temporary = tempfile::tempdir().unwrap();
        let base = temporary.path();
        let stage = tempdir_in(base, KINDS[0]).unwrap();
        let owner = owner_path(base, std::process::id());

        assert!(owner.exists());
        assert!(owner_is_locked(base));

        drop(stage);

        assert!(!owner.exists());
    }

    #[test]
    fn stages_in_one_base_share_one_owner() {
        let temporary = tempfile::tempdir().unwrap();
        let base = temporary.path();
        let first = tempdir_in(base, KINDS[0]).unwrap();
        let second = tempdir_in(base, KINDS[1]).unwrap();
        let owner = owner_path(base, std::process::id());

        drop(first);
        assert!(owner.exists());
        assert!(owner_is_locked(base));

        drop(second);
        assert!(!owner.exists());
    }

    #[test]
    fn a_released_base_takes_its_owner_again() {
        let temporary = tempfile::tempdir().unwrap();
        let base = temporary.path();
        let first = tempdir_in(base, KINDS[0]).unwrap();
        let owner = owner_path(base, std::process::id());
        drop(first);
        assert!(!owner.exists());

        let second = tempdir_in(base, KINDS[0]).unwrap();

        assert!(owner.exists());
        assert!(owner_is_locked(base));
        drop(second);
    }

    #[test]
    fn an_owner_that_never_got_the_lock_removes_nothing() {
        let temporary = tempfile::tempdir().unwrap();
        let base = temporary.path();
        let owner = take_owner_lock(base, std::process::id()).unwrap();
        let stage = tempdir_in(base, KINDS[0]).unwrap();
        let path = owner_path(base, std::process::id());

        drop(stage);

        assert!(path.exists());
        assert!(owner_is_locked(base));
        let _owner = owner;
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn no_owner_file_stays_open_after_release() {
        let temporary = tempfile::tempdir().unwrap();
        let base = temporary.path();
        let stage = tempdir_in(base, KINDS[0]).unwrap();
        let owner = owner_path(base, std::process::id());
        let owner_string = owner.to_string_lossy().into_owned();

        drop(stage);

        let open_owner = fs::read_dir("/proc/self/fd")
            .unwrap()
            .flatten()
            .filter_map(|entry| fs::read_link(entry.path()).ok())
            .any(|path| path.to_string_lossy() == owner_string);
        assert!(!open_owner, "owner descriptor remains open: {owner:?}");
    }

    #[test]
    fn sweep_removes_stages_of_freed_owners_only() {
        let temporary = tempfile::tempdir().unwrap();
        let base = temporary.path();
        let own = 10;
        let (live, dead, no_owner) = (20, 30, 40);
        let own_stage = stage(base, KINDS[0], own);
        let live_stage = stage(base, KINDS[0], live);
        let dead_stages = [stage(base, KINDS[0], dead), stage(base, KINDS[1], dead)];
        let unknown = stage(base, KINDS[0], no_owner);
        let legacy = base.join("pbrt-ui-payloads-0a1616");
        fs::create_dir(&legacy).unwrap();
        let _live_owner = take_owner_lock(base, live).unwrap();
        // A dead owner leaves its file unlocked.
        File::create(owner_path(base, dead)).unwrap();
        File::create(owner_path(base, own)).unwrap();

        sweep(base, own);

        assert!(dead_stages.iter().all(|dir| !dir.exists()));
        assert!(!owner_path(base, dead).exists());
        for kept in [&own_stage, &live_stage, &unknown, &legacy] {
            assert!(kept.exists(), "{kept:?} must be kept");
        }
        assert!(owner_path(base, live).exists());
    }

    #[cfg(unix)]
    #[test]
    fn a_stage_that_resists_removal_keeps_its_owner_for_a_retry() {
        use std::os::unix::fs::PermissionsExt;
        let temporary = tempfile::tempdir().unwrap();
        let base = temporary.path();
        let dead = 30;
        let stuck = stage(base, KINDS[0], dead).join("held");
        fs::create_dir(&stuck).unwrap();
        fs::write(stuck.join("open"), b"bytes").unwrap();
        fs::set_permissions(&stuck, fs::Permissions::from_mode(0o500)).unwrap();
        File::create(owner_path(base, dead)).unwrap();

        sweep(base, 10);
        let kept = owner_path(base, dead).exists();
        fs::set_permissions(&stuck, fs::Permissions::from_mode(0o700)).unwrap();
        sweep(base, 10);

        assert!(kept, "the owner file must survive a failed removal");
        assert!(!stuck.exists() && !owner_path(base, dead).exists());
    }

    #[test]
    fn a_reused_pid_clears_its_predecessors_stages_first() {
        let temporary = tempfile::tempdir().unwrap();
        let base = temporary.path();
        let own = std::process::id();
        let old = stage(base, KINDS[3], own);
        File::create(owner_path(base, own)).unwrap();

        let new = tempdir_in(base, KINDS[3]).unwrap();

        assert!(
            !old.exists(),
            "the predecessor's stage goes before the first new one"
        );
        assert!(new.path().exists());
    }

    #[test]
    fn first_stage_sweeps_only_its_own_base() {
        let first = tempfile::tempdir().unwrap();
        let second = tempfile::tempdir().unwrap();
        let dead_pid = std::process::id().wrapping_add(100_000);
        let first_orphan = stage(first.path(), KINDS[0], dead_pid);
        let second_orphan = stage(second.path(), KINDS[0], dead_pid);
        File::create(owner_path(first.path(), dead_pid)).unwrap();
        File::create(owner_path(second.path(), dead_pid)).unwrap();

        let _stage = tempdir_in(first.path(), KINDS[0]).unwrap();
        for _ in 0..100 {
            if !first_orphan.exists() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        }

        assert!(!first_orphan.exists());
        assert!(second_orphan.exists());
    }

    #[cfg(unix)]
    #[test]
    fn stages_are_private_to_their_user() {
        use std::os::unix::fs::PermissionsExt;
        let temporary = tempfile::tempdir().unwrap();
        let stage = tempdir_in(temporary.path(), KINDS[0]).unwrap();
        let mode = fs::metadata(stage.path()).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o700);
    }

    #[test]
    fn only_pid_named_stages_parse() {
        assert_eq!(stage_pid("pbrt-ui-payloads-123-Xy9z0a"), Some(123));
        assert_eq!(stage_pid("pbrt-ui-import-7-Xy9z0a"), Some(7));
        assert_eq!(stage_pid("pbrt-ui-viewer-7-Xy9z0a"), Some(7));
        assert_eq!(stage_pid("pbrt-ui-jobs-7-Xy9z0a"), Some(7));
        assert_eq!(stage_pid("pbrt-ui-payloads-0a1616"), None);
        assert_eq!(stage_pid("pbrt-ui-payloads-123456"), None);
        assert_eq!(stage_pid("pbrt-ui-preview-1-2-3"), None);
        assert_eq!(owner_pid("pbrt-ui-stage-55.owner"), Some(55));
        assert_eq!(owner_pid("pbrt-ui-stage-x.owner"), None);
    }
}
