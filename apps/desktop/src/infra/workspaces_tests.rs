//! Unit tests for the explicitly saved workspace presets.

// Explicit imports only: the repository forbids a glob `use super::*;` here.
use super::{MAX_WORKSPACES, SaveOutcome, WORKSPACES_FILE_NAME, WorkspaceStore};
use crate::infra::settings::TabSnapshot;
use crate::session::{MAX_TABS, PaneLayout, Route};
use olyvo_domain::CloudPath;
use std::{fs, path::PathBuf};

struct TempDir(PathBuf);

impl TempDir {
    fn new(tag: &str) -> Self {
        let path =
            std::env::temp_dir().join(format!("olyvo-workspaces-{tag}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&path);
        fs::create_dir_all(&path).unwrap();
        Self(path)
    }

    fn file(&self) -> PathBuf {
        self.0.join(WORKSPACES_FILE_NAME)
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn browse(raw: &str) -> TabSnapshot {
    TabSnapshot::from_browse(&CloudPath::parse(raw).unwrap())
}

#[test]
fn saves_atomically_round_trips_and_enforces_private_modes() {
    let dir = TempDir::new("roundtrip");
    let mut store = WorkspaceStore::load(dir.0.as_path());
    assert!(!dir.file().exists());
    let tabs = [browse("app/onedrive:工作/设计"), browse("app/s3:logs")];
    assert_eq!(
        store
            .add("多云双栏", PaneLayout::TwoPane, &tabs, 1)
            .unwrap(),
        SaveOutcome::Added
    );

    let reloaded = WorkspaceStore::load(dir.0.as_path());
    assert!(!reloaded.load_failed);
    assert_eq!(reloaded.entries(), store.entries());
    let saved = &reloaded.entries()[0];
    assert_eq!(saved.tabs, tabs);
    assert_eq!(saved.active_index, 1);
    assert_eq!(saved.pane_layout, PaneLayout::TwoPane);
    assert_eq!(saved.name, "多云双栏");

    // Only the five documented fields (plus each tab's route/path) are stored.
    let raw = fs::read_to_string(dir.file()).unwrap();
    for key in [
        "\"id\"",
        "\"name\"",
        "\"pane_layout\"",
        "\"tabs\"",
        "\"active_index\"",
    ] {
        assert!(raw.contains(key), "{key} missing from {raw}");
    }
    for forbidden in ["token", "secret", "query", "password", "email"] {
        assert!(!raw.contains(forbidden), "{forbidden} leaked into {raw}");
    }
    assert_eq!(fs::read_dir(&dir.0).unwrap().count(), 1, "no temp residue");

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        let dir_mode = fs::metadata(&dir.0).unwrap().permissions().mode() & 0o777;
        assert_eq!(dir_mode, 0o700);
        let file_mode = fs::metadata(dir.file()).unwrap().permissions().mode() & 0o777;
        assert_eq!(file_mode, 0o600, "a preset file must stay private");
    }
}

#[test]
fn caps_at_eight_and_updates_or_ignores_a_same_named_preset() {
    let dir = TempDir::new("cap");
    let mut store = WorkspaceStore::load(dir.0.as_path());
    let single = [TabSnapshot::from_route(Route::Browse)];
    for index in 0..MAX_WORKSPACES {
        assert_eq!(
            store
                .add(&format!("预设 {index}"), PaneLayout::Single, &single, 0)
                .unwrap(),
            SaveOutcome::Added
        );
    }
    assert_eq!(
        store.add("第九组", PaneLayout::Single, &single, 0).unwrap(),
        SaveOutcome::Full
    );
    // Saving the identical session again changes nothing on disk.
    let before = fs::read(dir.file()).unwrap();
    assert_eq!(
        store.add("预设 0", PaneLayout::Single, &single, 0).unwrap(),
        SaveOutcome::Unchanged
    );
    assert_eq!(fs::read(dir.file()).unwrap(), before);

    // Re-saving a name with another layout replaces that entry in place.
    let two = [browse("app/onedrive:图片"), browse("app/onedrive:归档")];
    assert_eq!(
        store.add("预设 0", PaneLayout::TwoPane, &two, 1).unwrap(),
        SaveOutcome::Updated
    );
    let loaded = WorkspaceStore::load(dir.0.as_path());
    assert_eq!(loaded.entries().len(), MAX_WORKSPACES);
    let kept: Vec<_> = loaded
        .entries()
        .iter()
        .filter(|entry| entry.name == "预设 0")
        .collect();
    assert_eq!(kept.len(), 1, "a name is stored once");
    assert_eq!(kept[0].tabs, two);
    assert_eq!(kept[0].active_index, 1);
}

#[test]
fn truncates_tabs_to_the_shell_cap_and_drops_unparsable_paths() {
    let dir = TempDir::new("tabs");
    let mut store = WorkspaceStore::load(dir.0.as_path());
    let mut tabs: Vec<TabSnapshot> = (0..(MAX_TABS + 4))
        .map(|_| browse("app/onedrive:media"))
        .collect();
    tabs.push(TabSnapshot {
        route: Route::Browse,
        browse_path: Some("not a valid path".to_owned()),
        secondary_browse_path: Some("not a valid path either".to_owned()),
    });
    tabs.push(TabSnapshot {
        route: Route::Transfers,
        browse_path: Some("app/onedrive:ignored".to_owned()),
        secondary_browse_path: Some("app/onedrive:ignored-too".to_owned()),
    });
    // A restored tab set can never exceed MAX_TABS or carry a stray path.
    store.add("溢出", PaneLayout::TwoPane, &tabs, 99).unwrap();
    let entries = WorkspaceStore::load(dir.0.as_path());
    let saved = &entries.entries()[0];
    assert_eq!(saved.tabs.len(), MAX_TABS);
    assert!(saved.active_index < MAX_TABS);
    assert!(
        saved
            .tabs
            .iter()
            .all(|tab| tab.browse_path.as_deref() != Some("not a valid path"))
    );
    assert!(
        saved
            .tabs
            .iter()
            .filter(|tab| tab.route != Route::Browse)
            .all(|tab| tab.browse_path.is_none())
    );
    // Neither an unparsable right pane nor a right pane on a non-Browse tab
    // survives, so a restore never opens an invisible second listing.
    assert!(
        saved
            .tabs
            .iter()
            .all(|tab| tab.secondary_browse_path.is_none())
    );
}

#[test]
fn two_pane_presets_round_trip_both_folders() {
    let dir = TempDir::new("two-pane");
    let mut store = WorkspaceStore::load(dir.0.as_path());
    let left = CloudPath::parse("app/onedrive:工作/设计").unwrap();
    let right = CloudPath::parse("app/s3:归档/2026").unwrap();
    let tabs = [
        TabSnapshot::from_browse_with_secondary(&left, Some(&right)),
        browse("app/s3:logs"),
    ];
    assert_eq!(
        store
            .add("双栏对比", PaneLayout::TwoPane, &tabs, 0)
            .unwrap(),
        SaveOutcome::Added
    );

    // The stored JSON names the right pane explicitly…
    let raw = fs::read_to_string(dir.file()).unwrap();
    assert!(raw.contains("\"secondary_browse_path\""), "{raw}");
    assert!(raw.contains("app/s3:归档/2026"), "{raw}");

    // …and a reload restores the same two folders, not just the left one.
    let reloaded = WorkspaceStore::load(dir.0.as_path());
    assert!(!reloaded.load_failed);
    let saved = &reloaded.entries()[0];
    assert_eq!(saved.pane_layout, PaneLayout::TwoPane);
    assert_eq!(saved.tabs, tabs);
    assert_eq!(
        saved.tabs[0].browse_path.as_deref(),
        Some("app/onedrive:工作/设计")
    );
    assert_eq!(
        saved.tabs[0].secondary_browse_path.as_deref(),
        Some("app/s3:归档/2026")
    );
    // A single-pane tab in the same preset still carries no right pane.
    assert_eq!(saved.tabs[1].secondary_browse_path, None);
}

#[test]
fn a_legacy_preset_without_secondary_paths_still_loads() {
    let dir = TempDir::new("legacy");
    // The exact on-disk shape written before two-pane presets existed.
    let legacy = r#"[{"id":"old","name":"旧预设","pane_layout":"two_pane",
        "tabs":[{"route":"browse","browse_path":"app/onedrive:docs"},{"route":"search"}],
        "active_index":0}]"#;
    fs::write(dir.file(), legacy.as_bytes()).unwrap();

    let mut store = WorkspaceStore::load(dir.0.as_path());
    assert!(!store.load_failed, "an old file is not corrupt input");
    let entry = &store.entries()[0];
    assert_eq!(entry.pane_layout, PaneLayout::TwoPane);
    assert_eq!(
        entry.tabs[0].browse_path.as_deref(),
        Some("app/onedrive:docs")
    );
    assert_eq!(entry.tabs[0].secondary_browse_path, None);
    let tabs = entry.tabs.clone();

    // Re-saving the legacy preset writes the new key only where a right pane
    // exists, so nothing is invented for the old entry.
    assert_eq!(
        store.add("旧预设", PaneLayout::TwoPane, &tabs, 0).unwrap(),
        SaveOutcome::Unchanged
    );
    let raw = fs::read_to_string(dir.file()).unwrap();
    assert!(!raw.contains("secondary_browse_path"), "{raw}");
}

#[test]
fn corrupt_input_degrades_to_empty_and_remove_persists() {
    let dir = TempDir::new("corrupt");
    fs::write(dir.file(), b"{broken").unwrap();
    let mut store = WorkspaceStore::load(dir.0.as_path());
    assert!(store.entries().is_empty());
    assert!(store.load_failed, "the UI must be able to explain the gap");

    store
        .add(
            "修复",
            PaneLayout::Single,
            &[browse("app/onedrive:docs")],
            0,
        )
        .unwrap();
    let id = store.entries()[0].id.clone();
    assert!(store.remove(&id).unwrap());
    assert!(!store.remove(&id).unwrap());
    let reloaded = WorkspaceStore::load(dir.0.as_path());
    assert!(reloaded.entries().is_empty());
    assert!(!reloaded.load_failed);

    // An unknown field is rejected entry-by-entry instead of trusted.
    fs::write(
        dir.file(),
        br#"[{"id":"a","name":"x","pane_layout":"single","tabs":[],"active_index":0,"query":"q"}]"#,
    )
    .unwrap();
    let dropped = WorkspaceStore::load(dir.0.as_path());
    assert!(dropped.entries().is_empty());
    assert!(dropped.load_failed);

    // Duplicate names and ids collapse to the first entry on load.
    let duplicated = r#"[{"id":"a","name":"同名","pane_layout":"single","tabs":[{"route":"browse"}],"active_index":0},
        {"id":"a","name":"另一个","pane_layout":"single","tabs":[{"route":"browse"}],"active_index":0},
        {"id":"b","name":"同名","pane_layout":"two_pane","tabs":[{"route":"browse"}],"active_index":0}]"#;
    fs::write(dir.file(), duplicated.as_bytes()).unwrap();
    let deduped = WorkspaceStore::load(dir.0.as_path());
    assert_eq!(deduped.entries().len(), 1);
    assert_eq!(deduped.entries()[0].pane_layout, PaneLayout::Single);
}
