//! User-authored workspace presets: a saved tab set plus its pane layout.
//!
//! Nothing is written until the user explicitly clicks “保存当前工作区”. A write
//! replaces `workspaces.json` through a synced `0600` sibling and an atomic
//! rename; corrupt input degrades to an empty list with a warning flag instead
//! of blocking startup. A preset can only carry its id, name, pane layout, tab
//! snapshots (route + cloud directory) and the active index, so no credential,
//! token or search term has a field to live in — and the diagnostics export
//! never reads this file.

use crate::infra::settings::TabSnapshot;
use crate::session::{MAX_TABS, PaneLayout, Route};
use olyvo_domain::CloudPath;
use olyvo_journal::{ensure_data_dir, ensure_private_file_mode};
use std::{
    fs::{self, OpenOptions},
    io::{self, Write as _},
    path::{Path, PathBuf},
    sync::atomic::{AtomicU64, Ordering},
    time::{SystemTime, UNIX_EPOCH},
};

pub(crate) const MAX_WORKSPACES: usize = 8;
pub(crate) const WORKSPACES_FILE_NAME: &str = "workspaces.json";
const MAX_FILE_BYTES: u64 = 128 * 1024;
/// Longest preset label the sidebar shows and the file accepts.
pub(crate) const MAX_WORKSPACE_NAME_CHARS: usize = 60;
const MAX_PATH_CHARS: usize = 1024;
static NEXT_TEMP: AtomicU64 = AtomicU64::new(0);

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Workspace {
    pub id: String,
    pub name: String,
    pub pane_layout: PaneLayout,
    pub tabs: Vec<TabSnapshot>,
    pub active_index: usize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum SaveOutcome {
    Added,
    /// The same name already existed with another tab set and was replaced.
    Updated,
    /// Byte-identical to the stored preset; the file was not touched.
    Unchanged,
    /// [`MAX_WORKSPACES`] reached; the caller must delete one first.
    Full,
}

#[derive(Debug)]
pub(crate) struct WorkspaceStore {
    file: PathBuf,
    entries: Vec<Workspace>,
    pub load_failed: bool,
}

impl WorkspaceStore {
    pub(crate) fn load(data_dir: &Path) -> Self {
        let mut store = Self::with_entries(data_dir, Vec::new());
        if fs::metadata(&store.file).is_ok_and(|meta| meta.len() > MAX_FILE_BYTES) {
            store.load_failed = true;
            return store;
        }
        let raw = match fs::read_to_string(&store.file) {
            Ok(raw) => raw,
            Err(error) => {
                // A missing file is the ordinary first run; anything else is
                // reported so the sidebar can say why the list is empty.
                store.load_failed = error.kind() != io::ErrorKind::NotFound;
                return store;
            }
        };
        let Ok(serde_json::Value::Array(values)) = serde_json::from_str(&raw) else {
            store.load_failed = true;
            return store;
        };
        let parsed: Vec<_> = values.iter().filter_map(parse_workspace).collect();
        store.load_failed = parsed.len() != values.len() || values.len() > MAX_WORKSPACES;
        store.entries = parsed;
        deduplicate(&mut store.entries);
        store.entries.truncate(MAX_WORKSPACES);
        store
    }

    /// Used by the shell's serialized background mutations after the initial
    /// load. The caller owns the single in-flight mutation, so no write races.
    pub(crate) fn with_entries(data_dir: &Path, entries: Vec<Workspace>) -> Self {
        let mut entries = entries;
        deduplicate(&mut entries);
        entries.truncate(MAX_WORKSPACES);
        Self {
            file: data_dir.join(WORKSPACES_FILE_NAME),
            entries,
            load_failed: false,
        }
    }

    pub(crate) fn entries(&self) -> &[Workspace] {
        &self.entries
    }

    pub(crate) fn add(
        &mut self,
        name: &str,
        pane_layout: PaneLayout,
        tabs: &[TabSnapshot],
        active_index: usize,
    ) -> io::Result<SaveOutcome> {
        let name = clean_text(name, MAX_WORKSPACE_NAME_CHARS)
            .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "invalid workspace name"))?;
        let mut tabs = tabs.to_vec();
        sanitize_tabs(&mut tabs);
        let active_index = active_index.min(tabs.len() - 1);
        let existing = self.entries.iter().position(|entry| entry.name == name);
        if existing.is_none() && self.entries.len() >= MAX_WORKSPACES {
            return Ok(SaveOutcome::Full);
        }
        let mut candidate = self.entries.clone();
        let outcome = match existing {
            Some(index) => {
                let entry = &mut candidate[index];
                if entry.pane_layout == pane_layout
                    && entry.tabs == tabs
                    && entry.active_index == active_index
                {
                    return Ok(SaveOutcome::Unchanged);
                }
                entry.pane_layout = pane_layout;
                entry.tabs = tabs;
                entry.active_index = active_index;
                SaveOutcome::Updated
            }
            None => {
                let id = next_id();
                candidate.insert(
                    0,
                    Workspace {
                        id,
                        name,
                        pane_layout,
                        tabs,
                        active_index,
                    },
                );
                SaveOutcome::Added
            }
        };
        self.write(&candidate)?;
        self.entries = candidate;
        Ok(outcome)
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

    fn write(&self, entries: &[Workspace]) -> io::Result<()> {
        let values: Vec<serde_json::Value> = entries
            .iter()
            .map(|entry| {
                let tabs: Vec<serde_json::Value> = entry
                    .tabs
                    .iter()
                    .map(|tab| match tab.browse_path.as_deref() {
                        Some(path) => serde_json::json!({
                            "route": tab.route.key(),
                            "browse_path": path,
                        }),
                        None => serde_json::json!({ "route": tab.route.key() }),
                    })
                    .collect();
                serde_json::json!({
                    "id": entry.id,
                    "name": entry.name,
                    "pane_layout": pane_layout_key(entry.pane_layout),
                    "tabs": tabs,
                    "active_index": entry.active_index,
                })
            })
            .collect();
        let mut bytes = serde_json::to_vec_pretty(&values)
            .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))?;
        bytes.push(b'\n');
        write_private_atomic(&self.file, &bytes)
    }
}

/// Sibling `0600` temp file + `sync_all` + rename: a crash can never leave half
/// a JSON document, and the destination is never world-readable.
fn write_private_atomic(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let parent = path
        .parent()
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "missing data directory"))?;
    ensure_data_dir(parent)?;
    let temp = parent.join(format!(
        ".{WORKSPACES_FILE_NAME}.{}.{}.tmp",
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
        file.write_all(bytes)?;
        file.sync_all()
    })();
    drop(file);
    if let Err(error) = result {
        let _ = fs::remove_file(&temp);
        return Err(error);
    }
    if let Err(error) = fs::rename(&temp, path) {
        let _ = fs::remove_file(&temp);
        return Err(error);
    }
    Ok(())
}

fn parse_workspace(value: &serde_json::Value) -> Option<Workspace> {
    let fields = value.as_object()?;
    let known = |key: &str| matches!(key, "id" | "name" | "pane_layout" | "tabs" | "active_index");
    if !fields.keys().all(|key| known(key)) {
        return None;
    }
    let mut tabs = Vec::new();
    for tab in fields.get("tabs")?.as_array()? {
        let tab = tab.as_object()?;
        if !tab
            .keys()
            .all(|key| matches!(key.as_str(), "route" | "browse_path"))
        {
            return None;
        }
        tabs.push(TabSnapshot {
            route: Route::from_key(tab.get("route")?.as_str()?)?,
            browse_path: tab
                .get("browse_path")
                .and_then(serde_json::Value::as_str)
                .and_then(clean_path),
        });
    }
    sanitize_tabs(&mut tabs);
    let active_index = fields
        .get("active_index")
        .and_then(serde_json::Value::as_u64)
        .unwrap_or(0)
        .min(tabs.len().saturating_sub(1) as u64) as usize;
    Some(Workspace {
        id: clean_text(fields.get("id")?.as_str()?, 128)?,
        name: clean_text(fields.get("name")?.as_str()?, MAX_WORKSPACE_NAME_CHARS)?,
        pane_layout: pane_layout_from_key(fields.get("pane_layout")?.as_str()?)?,
        tabs,
        active_index,
    })
}

fn pane_layout_key(layout: PaneLayout) -> &'static str {
    match layout {
        PaneLayout::Single => "single",
        PaneLayout::TwoPane => "two_pane",
    }
}

fn pane_layout_from_key(raw: &str) -> Option<PaneLayout> {
    Some(match raw {
        "single" => PaneLayout::Single,
        "two_pane" => PaneLayout::TwoPane,
        _ => return None,
    })
}

/// Keeps only facts a restore can use: at most [`MAX_TABS`] tabs, a cloud path
/// that really parses (and only on a Browse tab), and at least one tab.
fn sanitize_tabs(tabs: &mut Vec<TabSnapshot>) {
    for tab in tabs.iter_mut() {
        tab.browse_path = match (tab.route, tab.browse_path.as_deref()) {
            (Route::Browse, Some(raw)) => clean_path(raw),
            _ => None,
        };
    }
    tabs.truncate(MAX_TABS);
    if tabs.is_empty() {
        tabs.push(TabSnapshot::from_route(Route::Browse));
    }
}

fn clean_path(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.chars().count() > MAX_PATH_CHARS {
        return None;
    }
    CloudPath::parse(trimmed).ok().map(|path| path.to_string())
}

fn clean_text(raw: &str, max_chars: usize) -> Option<String> {
    let trimmed = raw.trim();
    (!trimmed.is_empty()
        && trimmed.chars().count() <= max_chars
        && !trimmed.chars().any(char::is_control))
    .then(|| trimmed.to_owned())
}

fn deduplicate(entries: &mut Vec<Workspace>) {
    let mut names = Vec::new();
    let mut ids = Vec::new();
    entries.retain(|entry| {
        if names.contains(&entry.name) || ids.contains(&entry.id) {
            return false;
        }
        names.push(entry.name.clone());
        ids.push(entry.id.clone());
        true
    });
}

fn next_id() -> String {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |duration| duration.as_nanos());
    format!(
        "workspace-{nanos}-{}-{}",
        std::process::id(),
        NEXT_TEMP.fetch_add(1, Ordering::Relaxed)
    )
}

#[cfg(test)]
#[path = "workspaces_tests.rs"]
mod tests;
