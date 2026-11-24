//! Pinned folders: a tiny local list of cloud directories the user wants one
//! click away.
//!
//! The file lives beside the journal (`pinned_folders.json`, mode `0600`), holds
//! at most [`MAX_PINNED`] entries, and never contains credentials — only a
//! qualified path and an optional alias the user typed. A corrupt or
//! hand-edited file degrades to an empty list: losing the pins is annoying,
//! refusing to start is not acceptable.

use olyvo_domain::CloudPath;
use std::{
    fs, io,
    path::{Path, PathBuf},
};

/// More than this many pins stops being "one click away".
pub(crate) const MAX_PINNED: usize = 20;
pub(crate) const PINNED_FILE_NAME: &str = "pinned_folders.json";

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

    pub(crate) fn is_pinned(&self, path: &CloudPath) -> bool {
        self.entries.iter().any(|pin| &pin.path == path)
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
        self.entries.push(PinnedFolder { path, alias });
        self.save()?;
        Ok(PinOutcome::Added)
    }

    /// Removes a pin; returns whether anything changed.
    pub(crate) fn remove(&mut self, path: &CloudPath) -> io::Result<bool> {
        let before = self.entries.len();
        self.entries.retain(|pin| &pin.path != path);
        if self.entries.len() == before {
            return Ok(false);
        }
        self.save()?;
        Ok(true)
    }

    /// Writes the list with `0600`. The directory itself is already `0700` (the
    /// journal creates it), so the file is the only new artefact.
    fn save(&self) -> io::Result<()> {
        let stored: Vec<serde_json::Value> = self
            .entries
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
        if let Some(parent) = self.file.parent() {
            fs::create_dir_all(parent)?;
        }
        // Write to a sibling first so a crash cannot leave half a JSON document.
        let temp = self.file.with_extension("json.tmp");
        fs::write(&temp, json.as_bytes())?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&temp, fs::Permissions::from_mode(0o600))?;
        }
        fs::rename(&temp, &self.file)?;
        Ok(())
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
}
