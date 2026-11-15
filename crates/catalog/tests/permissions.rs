mod support;

#[cfg(unix)]
mod unix {
    use super::support::{FakeSource, TempDir, enable_account, scan_default};
    use olyvo_catalog::{Catalog, ScanStatus};
    use std::{
        fs::{self, File},
        os::unix::fs::PermissionsExt,
        path::{Path, PathBuf},
    };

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
    fn fresh_open_creates_private_directory_and_database() {
        let dir = TempDir::new("permissions-fresh");
        let catalog = Catalog::open(dir.path()).expect("open");
        assert_eq!(mode(dir.path()), 0o700);
        assert_eq!(mode(catalog.database_path()), 0o600);
    }

    #[test]
    fn existing_permissive_modes_are_corrected_on_open() {
        let dir = TempDir::new("permissions-existing");
        fs::set_permissions(dir.path(), fs::Permissions::from_mode(0o755)).expect("dir mode");
        let database = dir.path().join("catalog.sqlite3");
        File::create(&database).expect("create db");
        fs::set_permissions(&database, fs::Permissions::from_mode(0o644)).expect("db mode");

        let catalog = Catalog::open(dir.path()).expect("open");
        assert_eq!(mode(dir.path()), 0o700);
        assert_eq!(mode(catalog.database_path()), 0o600);
    }

    #[test]
    fn wal_and_shm_are_0600() {
        let dir = TempDir::new("permissions-wal");
        let mut catalog = Catalog::open(dir.path()).expect("open");
        enable_account(&mut catalog, "drive");
        let mut source = FakeSource::new();
        source.set_files("drive", &["meeting.pdf"]);
        let report = scan_default(&mut catalog, &mut source, "drive");
        assert_eq!(report.status, ScanStatus::Complete);

        let database = catalog.database_path().to_path_buf();
        for suffix in ["-wal", "-shm"] {
            let path = sidecar(&database, suffix);
            assert!(path.exists(), "{suffix} should exist while connected");
            assert_eq!(mode(&path), 0o600, "{suffix} must be private");
        }
    }

    #[test]
    fn clear_removes_rows_wal_shm_and_backups_then_recreates_private_db() {
        let dir = TempDir::new("permissions-clear");
        let sentinel = "UNIQUE-SENTINEL-9f3a";
        let mut catalog = Catalog::open(dir.path()).expect("open");
        enable_account(&mut catalog, "drive");
        let mut source = FakeSource::new();
        source.set_files(
            "drive",
            &[
                "绝密会议纪要-UNIQUE-SENTINEL-9f3a.pdf",
                "机密财务报告-UNIQUE-SENTINEL-9f3a.docx",
            ],
        );
        scan_default(&mut catalog, &mut source, "drive");
        assert!(
            catalog
                .search(sentinel, &Default::default())
                .unwrap()
                .hits
                .len()
                == 2
        );

        let catalog = catalog.clear().expect("clear");
        assert!(!catalog.indexing_enabled().expect("flag"));
        assert!(catalog.accounts().expect("accounts").is_empty());
        assert_eq!(catalog.index_stats().expect("stats").entries, 0);
        assert!(
            catalog
                .search(sentinel, &Default::default())
                .unwrap()
                .hits
                .is_empty()
        );

        assert_eq!(mode(dir.path()), 0o700);
        assert_eq!(mode(catalog.database_path()), 0o600);

        // Raw byte scan: neither the database nor any sidecar/backup may still
        // contain the indexed filename.
        for entry in fs::read_dir(dir.path()).expect("read data dir") {
            let path = entry.expect("entry").path();
            if !path.is_file() {
                continue;
            }
            let bytes = fs::read(&path).expect("read file");
            assert!(
                !bytes
                    .windows(sentinel.len())
                    .any(|window| window == sentinel.as_bytes()),
                "clear left recoverable data in {}",
                path.file_name().unwrap_or_default().to_string_lossy()
            );
        }
    }

    #[test]
    fn upgrade_from_v1_takes_a_0600_backup_and_clear_removes_it() {
        let dir = TempDir::new("permissions-upgrade");
        let database = dir.path().join("catalog.sqlite3");
        {
            let connection = rusqlite::Connection::open(&database).expect("raw db");
            connection
                .execute_batch(
                    "PRAGMA application_id = 0x4F4C5956;
                     PRAGMA user_version = 1;
                     CREATE TABLE legacy_notes (note TEXT NOT NULL);
                     INSERT INTO legacy_notes (note) VALUES ('keep me');",
                )
                .expect("legacy schema");
        }

        let catalog = Catalog::open(dir.path()).expect("open and migrate");
        assert_eq!(mode(dir.path()), 0o700);
        assert_eq!(mode(catalog.database_path()), 0o600);

        let checks = rusqlite::Connection::open(&database).expect("raw reopen");
        let version: i64 = checks
            .pragma_query_value(None, "user_version", |row| row.get(0))
            .expect("version");
        assert_eq!(version, 2);
        let note: String = checks
            .query_row("SELECT note FROM legacy_notes", [], |row| row.get(0))
            .expect("legacy row");
        assert_eq!(note, "keep me");
        drop(checks);

        let mut backups: Vec<PathBuf> = fs::read_dir(dir.path())
            .expect("read dir")
            .flatten()
            .map(|entry| entry.path())
            .filter(|path| {
                path.file_name().is_some_and(|name| {
                    name.to_string_lossy()
                        .starts_with("catalog.sqlite3.backup-v1-")
                })
            })
            .collect();
        assert_eq!(backups.len(), 1, "one backup for one upgrade");
        let backup = backups.pop().unwrap();
        assert_eq!(mode(&backup), 0o600);

        let catalog = catalog.clear().expect("clear");
        assert!(!catalog.indexing_enabled().expect("flag"));
        let remaining_backups = fs::read_dir(dir.path())
            .expect("read dir")
            .flatten()
            .filter(|entry| {
                entry
                    .file_name()
                    .to_string_lossy()
                    .starts_with("catalog.sqlite3.backup-")
            })
            .count();
        assert_eq!(remaining_backups, 0, "clear must remove migration backups");
    }

    #[test]
    fn reopen_after_clear_uses_default_off_and_full_schema() {
        let dir = TempDir::new("permissions-reopen");
        let catalog = Catalog::open(dir.path()).expect("open");
        let catalog = catalog.clear().expect("clear");
        drop(catalog);
        let catalog = Catalog::open(dir.path()).expect("reopen");
        assert!(!catalog.indexing_enabled().expect("flag"));
        assert_eq!(catalog.index_stats().expect("stats").entries, 0);
        assert_eq!(mode(catalog.database_path()), 0o600);
    }
}
