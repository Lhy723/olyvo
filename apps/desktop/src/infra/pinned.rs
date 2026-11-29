//! Pinned folders: a tiny local list of cloud directories the user wants one
//! click away.
//!
//! The file lives beside the journal (`pinned_folders.json`, mode `0600`), holds
//! at most [`MAX_PINNED`] entries, and never contains credentials — only a
//! qualified path and an optional alias the user typed. A corrupt or
//! hand-edited file degrades to an empty list: losing the pins is annoying,
//! refusing to start is not acceptable.

use crate::infra::private_fs::write_private_atomic;
use crate::infra::{RenameOutcome, clean_private_text};
use olyvo_domain::CloudPath;
use std::{
    fs, io,
    path::{Path, PathBuf},
};

/// More than this many pins stops being "one click away".
pub(crate) const MAX_PINNED: usize = 20;
pub(crate) const PINNED_FILE_NAME: &str = "pinned_folders.json";
/// Longest alias the sidebar shows and the file accepts.
pub(crate) const MAX_ALIAS_CHARS: usize = 60;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct PinnedFolder {
    pub path: CloudPath,
    /// User-supplied label; falls back to the last path segment.
    pub alias: Option<String>,
}

impl PinnedFolder {
    /// What the sidebar shows: the alias, else the folder name, else the remote.
    pub(crate) fn label(&self) -> String {
        if let Some(alias) = self
            .alias
            .as_deref()
            .filter(|alias| !alias.trim().is_empty())
        {
            return alias.to_owned();
        }
        let relative = self.path.relative_path();
        relative
            .rsplit('/')
            .next()
            .filter(|segment| !segment.is_empty())
            .map_or_else(|| self.path.remote_name().to_owned(), str::to_owned)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum PinOutcome {
    Added,
    /// Already pinned; the list is unchanged.
    Duplicate,
    /// [`MAX_PINNED`] reached; the caller must remove one first.
    Full,
}

/// In-memory list plus the file it is persisted to.
#[derive(Debug)]
pub(crate) struct PinnedStore {
    file: PathBuf,
    entries: Vec<PinnedFolder>,
    /// Set when a file existed but could not be parsed; the UI can say so
    /// honestly instead of pretending the list is simply empty.
    pub(crate) load_failed: bool,
}

impl PinnedStore {
    /// Loads `<data dir>/pinned_folders.json`. A missing file is a normal empty
    /// list; an unreadable or malformed one is reported through `load_failed`.
    pub(crate) fn load(data_dir: &Path) -> Self {
        let file = data_dir.join(PINNED_FILE_NAME);
        let mut store = Self {
            file,
            entries: Vec::new(),
            load_failed: false,
        };
        let Ok(raw) = fs::read_to_string(&store.file) else {
            // No file yet — first run.
            return store;
        };
        match serde_json::from_str::<Vec<serde_json::Value>>(&raw) {
            Ok(stored) => {
                store.entries = stored
                    .into_iter()
                    .filter_map(|pin| {
                        let path = CloudPath::parse(pin.get("path")?.as_str()?).ok()?;
                        let alias = pin
                            .get("alias")
                            .and_then(serde_json::Value::as_str)
                            .map(str::to_owned);
                        Some(PinnedFolder { path, alias })
                    })
                    .take(MAX_PINNED)
                    .collect();
                store.entries.dedup_by(|a, b| a.path == b.path);
            }
            Err(_) => store.load_failed = true,
        }
        store
    }

    pub(crate) fn entries(&self) -> &[PinnedFolder] {
        &self.entries
    }

    /// A pin's id is its qualified path: the list is a set of directories, so
    /// the path already identifies a row uniquely.
    fn index_of(&self, path: &CloudPath) -> Option<usize> {
        self.entries.iter().position(|pin| &pin.path == path)
    }

    pub(crate) fn is_pinned(&self, path: &CloudPath) -> bool {
        self.index_of(path).is_some()
    }

    /// Adds a pin and persists. Duplicates are a no-op, and the cap is enforced
    /// here rather than in the caller so no path can bypass it.
    pub(crate) fn add(&mut self, path: CloudPath, alias: Option<String>) -> io::Result<PinOutcome> {
        if self.is_pinned(&path) {
            return Ok(PinOutcome::Duplicate);
        }
        if self.entries.len() >= MAX_PINNED {
            return Ok(PinOutcome::Full);
        }
        let alias = alias.filter(|value| !value.trim().is_empty());
        let mut candidate = self.entries.clone();
        candidate.push(PinnedFolder { path, alias });
        self.save_entries(&candidate)?;
        self.entries = candidate;
        Ok(PinOutcome::Added)
    }

    /// Removes a pin; returns whether anything changed.
    pub(crate) fn remove(&mut self, path: &CloudPath) -> io::Result<bool> {
        let Some(index) = self.index_of(path) else {
            return Ok(false);
        };
        let mut candidate = self.entries.clone();
        candidate.remove(index);
        self.save_entries(&candidate)?;
        self.entries = candidate;
        Ok(true)
    }

    /// Renames one pin to `new_title`, the alias the sidebar shows.
    ///
    /// The name is bounded and stripped of control characters like every other
    /// private field, a name another pin already shows is refused, and the
    /// write is committed to memory only after it reaches disk.
    pub(crate) fn rename(
        &mut self,
        path: &CloudPath,
        new_title: &str,
    ) -> io::Result<RenameOutcome> {
        let Some(index) = self.index_of(path) else {
            return Ok(RenameOutcome::NotFound);
        };
        let Some(title) = clean_private_text(new_title, MAX_ALIAS_CHARS) else {
            return Ok(RenameOutcome::Invalid);
        };
        if self
            .entries
            .iter()
            .enumerate()
            .any(|(other, pin)| other != index && pin.alias.as_deref() == Some(title.as_str()))
        {
            return Ok(RenameOutcome::Duplicate);
        }
        if self.entries[index].alias.as_deref() == Some(title.as_str()) {
            // Same name: nothing to write, but the row did what was asked.
            return Ok(RenameOutcome::Renamed);
        }
        let mut candidate = self.entries.clone();
        candidate[index].alias = Some(title);
        self.save_entries(&candidate)?;
        self.entries = candidate;
        Ok(RenameOutcome::Renamed)
    }

    /// Moves a pin one row toward the top. The first row is already there, so
    /// the call is a no-op that never rewrites the file.
    pub(crate) fn move_up(&mut self, path: &CloudPath) -> io::Result<bool> {
        let Some(index) = self.index_of(path) else {
            return Ok(false);
        };
        if index == 0 {
            return Ok(false);
        }
        self.swap(index, index - 1)
    }

    /// Moves a pin one row toward the bottom, a no-op on the last row.
    pub(crate) fn move_down(&mut self, path: &CloudPath) -> io::Result<bool> {
        let Some(index) = self.index_of(path) else {
            return Ok(false);
        };
        if index + 1 >= self.entries.len() {
            return Ok(false);
        }
        self.swap(index, index + 1)
    }

    fn swap(&mut self, left: usize, right: usize) -> io::Result<bool> {
        let mut candidate = self.entries.clone();
        candidate.swap(left, right);
        self.save_entries(&candidate)?;
        self.entries = candidate;
        Ok(true)
    }

    /// Writes `entries` with `0600` through the shared atomic writer: the `0700`
    /// directory and the synced sibling-then-rename dance are handled there.
    fn save_entries(&self, entries: &[PinnedFolder]) -> io::Result<()> {
        let stored: Vec<serde_json::Value> = entries
            .iter()
            .map(|pin| {
                let mut value = serde_json::json!({ "path": pin.path.to_string() });
                if let Some(alias) = pin.alias.as_deref() {
                    value["alias"] = serde_json::Value::String(alias.to_owned());
                }
                value
            })
            .collect();
        let json = serde_json::to_string_pretty(&stored)
            .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))?;
        write_private_atomic(&self.file, json.as_bytes())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "olyvo-pinned-{tag}-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn path(input: &str) -> CloudPath {
        CloudPath::parse(input).unwrap()
    }

    #[test]
    fn pins_round_trip_with_private_permissions() {
        let dir = temp_dir("roundtrip");
        let mut store = PinnedStore::load(&dir);
        assert!(store.entries().is_empty());
        assert!(!store.load_failed);

        assert_eq!(
            store.add(path("app/onedrive:图片/2026"), None).unwrap(),
            PinOutcome::Added
        );
        assert_eq!(
            store
                .add(path("app/google_drive:OC"), Some("合同".to_owned()))
                .unwrap(),
            PinOutcome::Added
        );

        let reloaded = PinnedStore::load(&dir);
        assert_eq!(reloaded.entries().len(), 2);
        assert_eq!(reloaded.entries()[0].label(), "2026");
        assert_eq!(reloaded.entries()[1].label(), "合同");

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = fs::metadata(dir.join(PINNED_FILE_NAME))
                .unwrap()
                .permissions()
                .mode()
                & 0o777;
            assert_eq!(mode, 0o600, "pins must stay private");
        }
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn a_duplicate_is_refused_without_touching_the_file() {
        let dir = temp_dir("duplicate");
        let mut store = PinnedStore::load(&dir);
        store.add(path("app/onedrive:docs"), None).unwrap();
        assert_eq!(
            store.add(path("app/onedrive:docs"), None).unwrap(),
            PinOutcome::Duplicate
        );
        assert_eq!(store.entries().len(), 1);
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn the_cap_is_enforced_here_not_in_the_caller() {
        let dir = temp_dir("cap");
        let mut store = PinnedStore::load(&dir);
        for index in 0..MAX_PINNED {
            assert_eq!(
                store
                    .add(path(&format!("app/onedrive:dir{index}")), None)
                    .unwrap(),
                PinOutcome::Added
            );
        }
        assert_eq!(
            store.add(path("app/onedrive:one-too-many"), None).unwrap(),
            PinOutcome::Full
        );
        assert_eq!(store.entries().len(), MAX_PINNED);
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn removing_a_pin_persists_and_reports_whether_anything_changed() {
        let dir = temp_dir("remove");
        let mut store = PinnedStore::load(&dir);
        store.add(path("app/onedrive:docs"), None).unwrap();
        assert!(store.remove(&path("app/onedrive:docs")).unwrap());
        assert!(!store.remove(&path("app/onedrive:docs")).unwrap());
        assert!(PinnedStore::load(&dir).entries().is_empty());
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn a_corrupt_file_degrades_to_empty_instead_of_refusing_to_start() {
        let dir = temp_dir("corrupt");
        fs::write(dir.join(PINNED_FILE_NAME), b"{ this is not json").unwrap();
        let store = PinnedStore::load(&dir);
        assert!(store.entries().is_empty());
        assert!(
            store.load_failed,
            "the UI must be able to say why it is empty"
        );
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn a_pin_with_an_invalid_path_is_dropped_not_fatal() {
        let dir = temp_dir("invalid");
        fs::write(
            dir.join(PINNED_FILE_NAME),
            br#"[{"path":"not a valid path"},{"path":"app/onedrive:docs"}]"#,
        )
        .unwrap();
        let store = PinnedStore::load(&dir);
        assert_eq!(store.entries().len(), 1);
        assert_eq!(store.entries()[0].path, path("app/onedrive:docs"));
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn labels_fall_back_from_alias_to_folder_name_to_remote() {
        let pinned = PinnedFolder {
            path: path("app/onedrive:图片/2026"),
            alias: Some("   ".to_owned()),
        };
        assert_eq!(pinned.label(), "2026");
        let root = PinnedFolder {
            path: path("app/onedrive:"),
            alias: None,
        };
        assert_eq!(root.label(), "onedrive");
    }

    #[test]
    fn renaming_a_pin_refuses_invalid_and_duplicate_aliases_without_writing() {
        let dir = temp_dir("rename");
        let mut store = PinnedStore::load(&dir);
        store.add(path("app/onedrive:docs"), None).unwrap();
        store
            .add(path("app/onedrive:media"), Some("照片".to_owned()))
            .unwrap();
        let file = dir.join(PINNED_FILE_NAME);
        let before = fs::read(&file).unwrap();

        let too_long = "长".repeat(MAX_ALIAS_CHARS + 1);
        for invalid in ["", "   ", "带\n换行", too_long.as_str()] {
            assert_eq!(
                store.rename(&path("app/onedrive:docs"), invalid).unwrap(),
                RenameOutcome::Invalid,
                "an invalid alias must be refused"
            );
        }
        assert_eq!(
            store.rename(&path("app/onedrive:docs"), "照片").unwrap(),
            RenameOutcome::Duplicate
        );
        assert_eq!(
            store.rename(&path("app/onedrive:missing"), "新名").unwrap(),
            RenameOutcome::NotFound
        );
        assert_eq!(
            fs::read(&file).unwrap(),
            before,
            "a refused rename must not rewrite the file"
        );

        assert_eq!(
            store
                .rename(&path("app/onedrive:docs"), "  文档  ")
                .unwrap(),
            RenameOutcome::Renamed
        );
        let reloaded = PinnedStore::load(&dir);
        let renamed = reloaded
            .entries()
            .iter()
            .find(|pin| pin.path == path("app/onedrive:docs"))
            .unwrap();
        assert_eq!(renamed.label(), "文档");
        assert_eq!(
            renamed.alias.as_deref(),
            Some("文档"),
            "the name is trimmed"
        );

        // Renaming to the name it already shows is not a new write.
        let settled = fs::read(&file).unwrap();
        assert_eq!(
            store.rename(&path("app/onedrive:docs"), "文档").unwrap(),
            RenameOutcome::Renamed
        );
        assert_eq!(fs::read(&file).unwrap(), settled);

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = fs::metadata(&file).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode, 0o600, "a rename must keep the file private");
        }
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn moving_a_pin_stops_at_both_ends_without_rewriting() {
        let dir = temp_dir("move");
        let mut store = PinnedStore::load(&dir);
        for name in ["first", "second", "third"] {
            store
                .add(path(&format!("app/onedrive:{name}")), None)
                .unwrap();
        }
        let file = dir.join(PINNED_FILE_NAME);
        let before = fs::read(&file).unwrap();

        assert!(!store.move_up(&path("app/onedrive:first")).unwrap());
        assert!(!store.move_down(&path("app/onedrive:third")).unwrap());
        assert!(!store.move_up(&path("app/onedrive:absent")).unwrap());
        assert!(!store.move_down(&path("app/onedrive:absent")).unwrap());
        assert_eq!(
            fs::read(&file).unwrap(),
            before,
            "an out-of-range move must not rewrite the file"
        );

        assert!(store.move_down(&path("app/onedrive:first")).unwrap());
        assert!(store.move_up(&path("app/onedrive:third")).unwrap());
        let reloaded = PinnedStore::load(&dir);
        let order: Vec<String> = reloaded.entries().iter().map(PinnedFolder::label).collect();
        assert_eq!(order, ["second", "third", "first"]);
        let _ = fs::remove_dir_all(dir);
    }
}
