mod support;

use olyvo_catalog::{AccountStatus, Catalog, CatalogErrorKind, IndexedEntry, ScanStatus};
use std::{
    fs,
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
};
use support::{FakeSource, TempDir, enable_account, scan_default};

#[cfg(unix)]
fn mode(path: &Path) -> u32 {
    fs::metadata(path)
        .unwrap_or_else(|error| panic!("metadata {}: {error}", path.display()))
        .permissions()
        .mode()
        & 0o777
}

fn sidecar(path: &Path, suffix: &str) -> PathBuf {
    let mut name = path.as_os_str().to_os_string();
    name.push(suffix);
    PathBuf::from(name)
}

#[test]
fn prune_and_vacuum_remove_orphans_preserve_active_rows_and_keep_private_modes() {
    let dir = TempDir::new("maintenance-compact");
    let mut catalog = Catalog::open(dir.path()).expect("open catalog");
    let mut source = FakeSource::new();

    enable_account(&mut catalog, "drive");
    source.set_files("drive", &["keep-active.txt", "docs/keep-report.pdf"]);
    assert_eq!(
        scan_default(&mut catalog, &mut source, "drive").status,
        ScanStatus::Complete
    );

    enable_account(&mut catalog, "removed-account");
    source.generate("removed-account", 20_000);
    assert_eq!(
        scan_default(&mut catalog, &mut source, "removed-account").status,
        ScanStatus::Complete
    );

    let active_before = catalog.account("drive").expect("active account");
    let entries_before = catalog.indexed_entries("drive").expect("active entries");
    assert_eq!(active_before.status, AccountStatus::Complete);
    assert_eq!(entries_before.len(), 2);

    // Maintenance must restore, not merely inherit, the privacy boundary.
    fs::set_permissions(dir.path(), fs::Permissions::from_mode(0o755)).expect("dir mode");
    fs::set_permissions(catalog.database_path(), fs::Permissions::from_mode(0o644))
        .expect("db mode");
    for suffix in ["-wal", "-shm"] {
        let path = sidecar(catalog.database_path(), suffix);
        if path.exists() {
            fs::set_permissions(path, fs::Permissions::from_mode(0o644)).expect("sidecar mode");
        }
    }

    let removed = catalog
        .prune_removed_accounts(&["drive".to_owned(), "future-account".to_owned()])
        .expect("prune removed account");
    assert_eq!(removed, 1);
    assert_eq!(mode(dir.path()), 0o700);
    assert_eq!(mode(catalog.database_path()), 0o600);
    for suffix in ["-wal", "-shm"] {
        let path = sidecar(catalog.database_path(), suffix);
        if path.exists() {
            assert_eq!(mode(&path), 0o600, "{suffix} must stay private");
        }
    }

    let accounts = catalog.accounts().expect("accounts after prune");
    assert_eq!(accounts.len(), 1, "unknown active names are not registered");
    assert_eq!(accounts[0], active_before);
    assert_eq!(
        catalog
            .indexed_entries("drive")
            .expect("active entries after prune"),
        entries_before
    );
    assert_eq!(
        catalog.index_stats().expect("stats after prune").entries,
        entries_before.len() as u64
    );
    assert!(catalog.account("removed-account").is_err());
    let active_hits = catalog
        .search("keep-active", &Default::default())
        .expect("search active rows")
        .hits;
    assert_eq!(active_hits.len(), 1);
    assert_eq!(active_hits[0].path, "keep-active.txt");

    let (before, after) = catalog.compact_database().expect("vacuum catalog");
    assert!(
        after < before,
        "VACUUM must shrink the database after orphan cleanup: {before} -> {after}"
    );
    assert_eq!(
        fs::metadata(catalog.database_path())
            .expect("db size")
            .len(),
        after
    );
    assert_eq!(mode(dir.path()), 0o700);
    assert_eq!(mode(catalog.database_path()), 0o600);
    for suffix in ["-wal", "-shm"] {
        let path = sidecar(catalog.database_path(), suffix);
        if path.exists() {
            assert_eq!(
                mode(&path),
                0o600,
                "{suffix} must stay private after VACUUM"
            );
        }
    }

    // The rewrite must not alter the surviving account, its FTS rows or metadata.
    assert_eq!(
        catalog.account("drive").expect("active account"),
        active_before
    );
    assert_eq!(
        catalog
            .indexed_entries("drive")
            .expect("active entries after VACUUM"),
        entries_before
    );
    assert_eq!(
        catalog
            .search("keep-active", &Default::default())
            .expect("search after VACUUM")
            .hits
            .len(),
        1
    );
    assert_eq!(
        catalog
            .prune_removed_accounts(&["drive".to_owned()])
            .expect("prune is idempotent"),
        0
    );
}

#[test]
fn maintenance_refuses_a_running_scan_without_changing_any_rows() {
    let dir = TempDir::new("maintenance-running");
    let mut catalog = Catalog::open(dir.path()).expect("open catalog");
    let mut source = FakeSource::new();
    enable_account(&mut catalog, "drive");
    source.set_files("drive", &["keep.txt"]);
    scan_default(&mut catalog, &mut source, "drive");
    enable_account(&mut catalog, "removed-account");
    source.set_files("removed-account", &["orphan.txt"]);
    scan_default(&mut catalog, &mut source, "removed-account");

    let active_before: Vec<IndexedEntry> = catalog
        .indexed_entries("drive")
        .expect("active rows before guard");
    let orphan_before: Vec<IndexedEntry> = catalog
        .indexed_entries("removed-account")
        .expect("orphan rows before guard");

    // Simulate a scan persisted by another worker/process. `Catalog::open` would
    // recover this as interrupted, but a live handle must refuse maintenance now.
    let raw = rusqlite::Connection::open(catalog.database_path()).expect("raw connection");
    raw.execute(
        "UPDATE accounts SET scan_status = 'running' WHERE rclone_name = 'drive'",
        [],
    )
    .expect("mark scan running");
    let accounts_running = catalog.accounts().expect("accounts while scan is running");

    let prune_error = catalog
        .prune_removed_accounts(&["drive".to_owned()])
        .expect_err("prune must refuse an active scan");
    assert_eq!(prune_error.kind(), CatalogErrorKind::ScanRunning);
    let compact_error = catalog
        .compact_database()
        .expect_err("VACUUM must refuse an active scan");
    assert_eq!(compact_error.kind(), CatalogErrorKind::ScanRunning);

    assert_eq!(
        catalog.accounts().expect("accounts after refusal"),
        accounts_running
    );
    assert_eq!(
        catalog
            .indexed_entries("drive")
            .expect("active rows after refusal"),
        active_before
    );
    assert_eq!(
        catalog
            .indexed_entries("removed-account")
            .expect("orphan rows after refusal"),
        orphan_before
    );

    raw.execute(
        "UPDATE accounts SET scan_status = 'complete' WHERE rclone_name = 'drive'",
        [],
    )
    .expect("restore scan status");
}

#[test]
fn an_empty_active_list_removes_every_account_and_compacts_an_empty_index() {
    let dir = TempDir::new("maintenance-empty");
    let mut catalog = Catalog::open(dir.path()).expect("open catalog");
    let mut source = FakeSource::new();
    for remote in ["drive", "backup"] {
        enable_account(&mut catalog, remote);
        source.set_files(remote, &["file.txt"]);
        scan_default(&mut catalog, &mut source, remote);
    }

    assert_eq!(
        catalog
            .prune_removed_accounts(&[])
            .expect("no configured accounts"),
        2
    );
    assert!(catalog.accounts().expect("no accounts").is_empty());
    assert_eq!(catalog.index_stats().expect("empty stats").entries, 0);
    let (before, after) = catalog.compact_database().expect("compact empty index");
    assert!(after <= before, "{before} -> {after}");
    assert!(catalog.accounts().expect("still no accounts").is_empty());
}
