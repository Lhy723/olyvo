//! Explicitly saved ⌘K searches. Ordinary search history never comes here.
//!
//! One small JSON list lives in the private app data directory. Writes replace
//! it through a synced `0600` sibling and an atomic rename; corrupt input is an
//! empty list with a warning flag rather than a startup failure.

use olyvo_journal::{ensure_data_dir, ensure_private_file_mode};
use std::{
    fs::{self, OpenOptions},
    io::{self, Write as _},
    path::{Path, PathBuf},
    sync::atomic::{AtomicU64, Ordering},
    time::{SystemTime, UNIX_EPOCH},
};

pub(crate) const MAX_SAVED_SEARCHES: usize = 12;
pub(crate) const SAVED_SEARCHES_FILE_NAME: &str = "saved_searches.json";
const MAX_FILE_BYTES: u64 = 64 * 1024;
const MAX_TITLE_CHARS: usize = 80;
const MAX_QUERY_CHARS: usize = 512;
static NEXT_TEMP: AtomicU64 = AtomicU64::new(0);

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct SavedSearch {
    pub id: String,
    pub title: String,
    pub query_string: String,
}

impl SavedSearch {
    /// The save button has no second form: its title is a bounded preview of
    /// the exact query, while `query_string` remains lossless for reopening.
    pub(crate) fn suggested_title(query: &str) -> String {
        let query = query.trim();
        if query.is_empty() {
            return "未命名智能视图".to_owned();
        }
        let mut title: String = query.chars().take(48).collect();
        if query.chars().count() > 48 {
            title.push('…');
        }
        title
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum SaveOutcome {
    Added,
    Duplicate,
    Full,
}

#[derive(Debug)]
pub(crate) struct SavedSearchStore {
    file: PathBuf,
    entries: Vec<SavedSearch>,
    pub load_failed: bool,
}

impl SavedSearchStore {
    pub(crate) fn load(data_dir: &Path) -> Self {
        let file = data_dir.join(SAVED_SEARCHES_FILE_NAME);
        let mut store = Self {
            file,
            entries: Vec::new(),
            load_failed: false,
        };
        if fs::metadata(&store.file).is_ok_and(|meta| meta.len() > MAX_FILE_BYTES) {
            store.load_failed = true;
            return store;
        }
        let raw = match fs::read_to_string(&store.file) {
            Ok(raw) => raw,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return store,
            Err(_) => {
                store.load_failed = true;
                return store;
            }
        };
        let Ok(value) = serde_json::from_str::<serde_json::Value>(&raw) else {
            store.load_failed = true;
            return store;
        };
        let Some(values) = value.as_array() else {
            store.load_failed = true;
            return store;
        };
        let before = values.len();
        let parsed: Vec<_> = values.iter().filter_map(parse_entry).collect();
        if parsed.len() != before {
            store.load_failed = true;
            return store;
        }
        store.entries = parsed;
        deduplicate(&mut store.entries);
        store.entries.truncate(MAX_SAVED_SEARCHES);
        store.load_failed = before > MAX_SAVED_SEARCHES;
        store
    }

    /// Used by the shell's serialized background mutations after the initial
    /// load. The caller owns the single in-flight mutation, so no write races.
    pub(crate) fn with_entries(data_dir: &Path, entries: Vec<SavedSearch>) -> Self {
        let mut entries = entries;
        deduplicate(&mut entries);
        entries.truncate(MAX_SAVED_SEARCHES);
        Self {
            file: data_dir.join(SAVED_SEARCHES_FILE_NAME),
            entries,
            load_failed: false,
        }
    }

    pub(crate) fn entries(&self) -> &[SavedSearch] {
        &self.entries
    }

    pub(crate) fn add(&mut self, title: &str, query: &str) -> io::Result<SaveOutcome> {
        let query = clean_text(query, MAX_QUERY_CHARS)
            .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "invalid saved query"))?;
        if self.entries.iter().any(|entry| entry.query_string == query) {
            return Ok(SaveOutcome::Duplicate);
        }
        if self.entries.len() >= MAX_SAVED_SEARCHES {
            return Ok(SaveOutcome::Full);
        }
        let title = clean_text(title, MAX_TITLE_CHARS)
            .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "invalid saved title"))?;
        let mut candidate = self.entries.clone();
        candidate.insert(
            0,
            SavedSearch {
                id: next_id(),
                title,
                query_string: query,
            },
        );
        self.write(&candidate)?;
        self.entries = candidate;
        Ok(SaveOutcome::Added)
    }

    pub(crate) fn remove(&mut self, id: &str) -> io::Result<bool> {
        let mut candidate = self.entries.clone();
        candidate.retain(|entry| entry.id != id);
        if candidate.len() == self.entries.len() {
            return Ok(false);
        }
        self.write(&candidate)?;
        self.entries = candidate;
        Ok(true)
    }

    fn write(&self, entries: &[SavedSearch]) -> io::Result<()> {
        let parent = self
            .file
            .parent()
            .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "missing data directory"))?;
        ensure_data_dir(parent)?;
        let values: Vec<serde_json::Value> = entries
            .iter()
            .map(|entry| {
                serde_json::json!({
                    "id": entry.id,
                    "title": entry.title,
                    "query_string": entry.query_string,
                })
            })
            .collect();
        let mut bytes = serde_json::to_vec_pretty(&values)
            .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))?;
        bytes.push(b'\n');
        let temp = parent.join(format!(
            ".{SAVED_SEARCHES_FILE_NAME}.{}.{}.tmp",
            std::process::id(),
            NEXT_TEMP.fetch_add(1, Ordering::Relaxed)
        ));
        let mut options = OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt as _;
            options.mode(0o600);
        }
        let mut file = options.open(&temp)?;
        let result = (|| {
            ensure_private_file_mode(&temp)?;
            file.write_all(&bytes)?;
            file.sync_all()?;
            Ok(())
        })();
        if let Err(error) = result {
            drop(file);
            let _ = fs::remove_file(&temp);
            return Err(error);
        }
        drop(file);
        if let Err(error) = fs::rename(&temp, &self.file) {
            let _ = fs::remove_file(&temp);
            return Err(error);
        }
        Ok(())
    }
}

fn parse_entry(value: &serde_json::Value) -> Option<SavedSearch> {
    let fields = value.as_object()?;
    if !fields
        .keys()
        .all(|key| matches!(key.as_str(), "id" | "title" | "query_string"))
    {
        return None;
    }
    Some(SavedSearch {
        id: clean_text(fields.get("id")?.as_str()?, 128)?,
        title: clean_text(fields.get("title")?.as_str()?, MAX_TITLE_CHARS)?,
        query_string: clean_text(fields.get("query_string")?.as_str()?, MAX_QUERY_CHARS)?,
    })
}

fn clean_text(raw: &str, max_chars: usize) -> Option<String> {
    let trimmed = raw.trim();
    (!trimmed.is_empty()
        && trimmed.chars().count() <= max_chars
        && !trimmed.chars().any(char::is_control))
    .then(|| trimmed.to_owned())
}

fn deduplicate(entries: &mut Vec<SavedSearch>) {
    let mut queries = Vec::new();
    let mut ids = Vec::new();
    entries.retain(|entry| {
        if queries.contains(&entry.query_string) || ids.contains(&entry.id) {
            return false;
        }
        queries.push(entry.query_string.clone());
        ids.push(entry.id.clone());
        true
    });
}

fn next_id() -> String {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |duration| duration.as_nanos());
    format!(
        "saved-{nanos}-{}-{}",
        std::process::id(),
        NEXT_TEMP.fetch_add(1, Ordering::Relaxed)
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    struct TempDir(PathBuf);
    impl TempDir {
        fn new(tag: &str) -> Self {
            let path = std::env::temp_dir()
                .join(format!("olyvo-saved-searches-{tag}-{}", std::process::id()));
            let _ = fs::remove_dir_all(&path);
            fs::create_dir_all(&path).unwrap();
            Self(path)
        }
    }
    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn saves_atomically_round_trips_and_enforces_private_modes() {
        let dir = TempDir::new("roundtrip");
        let mut store = SavedSearchStore::load(dir.0.as_path());
        assert!(!dir.0.join(SAVED_SEARCHES_FILE_NAME).exists());
        assert_eq!(
            store.add("近 7 天 PDF", "ext:pdf after:7d").unwrap(),
            SaveOutcome::Added
        );
        assert_eq!(
            store.add("工作云盘代码", "in:work ext:rs").unwrap(),
            SaveOutcome::Added
        );
        let reloaded = SavedSearchStore::load(dir.0.as_path());
        assert_eq!(reloaded.entries(), store.entries());
        assert_ne!(store.entries()[0].id, store.entries()[1].id);
        let raw = fs::read_to_string(dir.0.join(SAVED_SEARCHES_FILE_NAME)).unwrap();
        assert!(raw.contains("\"query_string\""));
        assert_eq!(fs::read_dir(&dir.0).unwrap().count(), 1, "no temp residue");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            assert_eq!(
                fs::metadata(&dir.0).unwrap().permissions().mode() & 0o777,
                0o700
            );
            assert_eq!(
                fs::metadata(dir.0.join(SAVED_SEARCHES_FILE_NAME))
                    .unwrap()
                    .permissions()
                    .mode()
                    & 0o777,
                0o600
            );
        }
    }

    #[test]
    fn deduplicates_queries_and_refuses_a_thirteenth_entry() {
        let dir = TempDir::new("cap");
        let mut store = SavedSearchStore::load(dir.0.as_path());
        assert_eq!(store.add("first", "report").unwrap(), SaveOutcome::Added);
        assert_eq!(
            store.add("duplicate", " report ").unwrap(),
            SaveOutcome::Duplicate
        );
        for index in 1..MAX_SAVED_SEARCHES {
            store
                .add(&format!("view {index}"), &format!("query-{index}"))
                .unwrap();
        }
        assert_eq!(
            store.add("overflow", "one-too-many").unwrap(),
            SaveOutcome::Full
        );
        assert_eq!(SavedSearchStore::load(dir.0.as_path()).entries().len(), 12);
    }

    #[test]
    fn corrupt_input_degrades_to_empty_and_remove_persists() {
        let dir = TempDir::new("corrupt");
        fs::write(dir.0.join(SAVED_SEARCHES_FILE_NAME), b"{broken").unwrap();
        let mut store = SavedSearchStore::load(dir.0.as_path());
        assert!(store.entries().is_empty());
        assert!(store.load_failed);
        store.add(" repaired ", "ext:pdf").unwrap();
        let id = store.entries()[0].id.clone();
        assert!(store.remove(&id).unwrap());
        assert!(!store.remove(&id).unwrap());
        let reloaded = SavedSearchStore::load(dir.0.as_path());
        assert!(reloaded.entries().is_empty());
        assert!(!reloaded.load_failed);
    }
}
