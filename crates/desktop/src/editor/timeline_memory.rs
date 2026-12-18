//! The timeline each project scene had selected, kept in `timelines.json`
//! in the config folder so reopening a project selects it again. Timeline
//! selection is session state in the core; the project is never touched.

use serde_json::{Value, json};
use std::path::{Path, PathBuf};

/// A project and one of its scenes, as UUID strings.
pub type SceneKey = (String, String);

/// Entries kept; the least recently changed ones go first.
const LIMIT: usize = 200;

#[derive(Default)]
pub struct TimelineMemory {
    path: Option<PathBuf>,
    /// Most recently changed first.
    entries: Vec<(SceneKey, String)>,
    key: Option<SceneKey>,
    /// The timeline last seen (or being restored) for `key`.
    seen: Option<String>,
    /// A restore was asked for and has not shown up yet.
    restoring: bool,
}

impl TimelineMemory {
    pub fn load(path: Option<PathBuf>) -> Self {
        let mut memory = Self {
            path,
            ..Self::default()
        };
        memory.reload();
        memory
    }

    /// Another window may have written the file since.
    fn reload(&mut self) {
        if let Some(path) = &self.path {
            self.entries = std::fs::read(path)
                .map(|bytes| parse(&bytes))
                .unwrap_or_default();
        }
    }

    /// Follow the open scene and its selected timeline. Returns the timeline
    /// to select when a scene with a remembered timeline has just opened.
    pub fn observe(&mut self, key: Option<SceneKey>, current: Option<String>) -> Option<String> {
        if key != self.key {
            self.reload();
            self.seen = key.as_ref().and_then(|key| self.lookup(key));
            self.key = key.clone();
            self.restoring = self.seen.is_some() && self.seen != current;
            if !self.restoring {
                return None;
            }
            // Forgotten until the restore lands, so a timeline deleted since
            // is tried once instead of on every reopen.
            if let Some(key) = key {
                self.remember(key, None);
            }
            return self.seen.clone();
        }
        let Some(key) = self.key.clone() else {
            return None;
        };
        if current == self.seen {
            if std::mem::take(&mut self.restoring) {
                self.remember(key, current);
            }
            return None;
        }
        // Before the restore lands the scene still shows no timeline.
        if self.restoring && current.is_none() {
            return None;
        }
        self.restoring = false;
        self.seen = current.clone();
        self.remember(key, current);
        None
    }

    fn remember(&mut self, key: SceneKey, timeline: Option<String>) {
        self.reload();
        self.entries.retain(|(entry, _)| *entry != key);
        if let Some(timeline) = timeline {
            self.entries.insert(0, (key, timeline));
            self.entries.truncate(LIMIT);
        }
        if let Some(path) = &self.path {
            let _ = save(path, &self.entries);
        }
    }

    fn lookup(&self, key: &SceneKey) -> Option<String> {
        self.entries
            .iter()
            .find(|(entry, _)| entry == key)
            .map(|(_, timeline)| timeline.clone())
    }
}

/// A missing, unreadable or malformed file is empty; bad entries are skipped.
fn parse(bytes: &[u8]) -> Vec<(SceneKey, String)> {
    let Ok(value) = serde_json::from_slice::<Value>(bytes) else {
        return Vec::new();
    };
    let field = |entry: &Value, name: &str| {
        entry[name]
            .as_str()
            .filter(|text| uuid::Uuid::parse_str(text).is_ok())
            .map(str::to_owned)
    };
    value["entries"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|entry| {
            Some((
                (field(entry, "project")?, field(entry, "scene")?),
                field(entry, "timeline")?,
            ))
        })
        .take(LIMIT)
        .collect()
}

/// Write through a temporary file and rename, like `recent.json`.
fn save(path: &Path, entries: &[(SceneKey, String)]) -> std::io::Result<()> {
    let parent = path.parent().ok_or(std::io::ErrorKind::InvalidInput)?;
    std::fs::create_dir_all(parent)?;
    let value = json!({
        "version": 1,
        "entries": entries.iter().map(|((project, scene), timeline)| json!({
            "project": project, "scene": scene, "timeline": timeline,
        })).collect::<Vec<_>>(),
    });
    let temporary = path.with_extension(format!("{}.tmp", uuid::Uuid::new_v4()));
    std::fs::write(&temporary, serde_json::to_vec_pretty(&value)?)?;
    std::fs::rename(temporary, path)
}

#[cfg(test)]
mod tests {
    use super::*;

    const P: &str = "6a5aeea1-11be-472a-a20c-a523532be79e";
    const S: &str = "9a2b2fb6-a28d-48be-be95-8ad317a57584";
    const T: &str = "4ea11ca1-c323-4f1d-b0c8-5aef8c6495aa";
    const U: &str = "209d7c20-ca6d-4965-a471-405c97e13662";

    fn key() -> Option<SceneKey> {
        Some((P.into(), S.into()))
    }

    #[test]
    fn a_selected_timeline_is_restored_after_reopening() {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("timelines.json");
        let mut memory = TimelineMemory::load(Some(path.clone()));
        assert_eq!(memory.observe(key(), None), None);
        assert_eq!(memory.observe(key(), Some(T.into())), None);
        // The project closes, then opens again in a new window.
        assert_eq!(memory.observe(None, None), None);
        let mut reopened = TimelineMemory::load(Some(path));
        assert_eq!(reopened.observe(key(), None), Some(T.into()));
        // No timeline yet while the restore is on its way: nothing forgotten.
        assert_eq!(reopened.observe(key(), None), None);
        assert_eq!(reopened.observe(key(), Some(T.into())), None);
        assert_eq!(reopened.lookup(&key().unwrap()), Some(T.into()));
    }

    #[test]
    fn clearing_or_changing_the_selection_is_remembered() {
        let mut memory = TimelineMemory::default();
        memory.observe(key(), None);
        memory.observe(key(), Some(T.into()));
        memory.observe(key(), Some(U.into()));
        assert_eq!(memory.lookup(&key().unwrap()), Some(U.into()));
        memory.observe(key(), None);
        assert_eq!(memory.lookup(&key().unwrap()), None);
    }

    #[test]
    fn an_already_selected_timeline_is_not_selected_again() {
        let mut memory = TimelineMemory {
            entries: vec![((P.into(), S.into()), T.into())],
            ..TimelineMemory::default()
        };
        assert_eq!(memory.observe(key(), Some(T.into())), None);
    }

    #[test]
    fn a_restore_that_never_lands_is_not_retried() {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("timelines.json");
        save(&path, &[((P.into(), S.into()), T.into())]).unwrap();
        let mut memory = TimelineMemory::load(Some(path.clone()));
        // The timeline was deleted: the select fails and nothing changes.
        assert_eq!(memory.observe(key(), None), Some(T.into()));
        assert_eq!(memory.observe(key(), None), None);
        assert_eq!(TimelineMemory::load(Some(path)).observe(key(), None), None);
    }

    #[test]
    fn two_windows_keep_each_others_selections() {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("timelines.json");
        let other: SceneKey = (U.into(), S.into());
        let mut first = TimelineMemory::load(Some(path.clone()));
        let mut second = TimelineMemory::load(Some(path.clone()));
        first.observe(key(), None);
        second.observe(Some(other.clone()), None);
        first.observe(key(), Some(T.into()));
        second.observe(Some(other.clone()), Some(T.into()));
        let reread = TimelineMemory::load(Some(path));
        assert_eq!(reread.lookup(&key().unwrap()), Some(T.into()));
        assert_eq!(reread.lookup(&other), Some(T.into()));
    }

    #[test]
    fn malformed_files_and_entries_are_skipped() {
        assert!(parse(b"not json").is_empty());
        let bytes = json!({"entries":[
            {"project":P,"scene":S,"timeline":T},
            {"project":P,"scene":"x","timeline":T},
            {"project":P,"scene":S},
        ]})
        .to_string();
        assert_eq!(
            parse(bytes.as_bytes()),
            vec![((P.into(), S.into()), T.into())]
        );
    }
}
