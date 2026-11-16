mod support;

use olyvo_catalog::{APPLICATION_ID, Catalog, CatalogErrorKind, SCHEMA_VERSION, ScanLimits};
use rusqlite::{Connection, OpenFlags};
use std::fs;
use std::path::Path;
use support::{FakeSource, TempDir, enable_account, scan, scan_default};

fn database(dir: &Path) -> std::path::PathBuf {
    dir.join("catalog.sqlite3")
}

fn file_names(dir: &Path) -> Vec<String> {
    let mut names: Vec<String> = fs::read_dir(dir)
        .expect("read dir")
        .flatten()
        .map(|entry| entry.file_name().to_string_lossy().into_owned())
        .collect();
    names.sort();
    names
}

fn open_read_only(path: &Path) -> Connection {
    Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY).expect("read-only open")
}

#[test]
fn missing_database_is_reported_and_not_created() {
    let dir = TempDir::new("status-missing");
    let error = Catalog::read_status(dir.path()).expect_err("no database yet");
    assert_eq!(error.kind(), CatalogErrorKind::Missing);
    assert!(!database(dir.path()).exists());
    assert!(file_names(dir.path()).is_empty());

    // A missing data directory must not be created either.
    let root = TempDir::new("status-missing-dir");
    let data = root.path().join("never-created");
    let error = Catalog::read_status(&data).expect_err("no data directory");
    assert_eq!(error.kind(), CatalogErrorKind::Missing);
    assert!(!data.exists());
}

#[test]
fn corrupt_database_is_reported_without_creating_or_rewriting_anything() {
    let dir = TempDir::new("status-corrupt");
    let path = database(dir.path());
    let garbage = b"this is not an Olyvo catalog database; PRIVATE-SENTINEL-4c21";
    fs::write(&path, garbage).expect("write garbage");
    let before = fs::read(&path).expect("snapshot");

    let error = Catalog::read_status(dir.path()).expect_err("corrupt database");
    assert_eq!(error.kind(), CatalogErrorKind::Database);
    assert_eq!(fs::read(&path).expect("unchanged"), before);
    assert_eq!(file_names(dir.path()), ["catalog.sqlite3"]);
    assert!(
        !format!("{error:?}").contains("PRIVATE-SENTINEL"),
        "catalog errors must not echo file bytes"
    );
}

#[test]
fn empty_database_is_not_migrated() {
    let dir = TempDir::new("status-empty");
    let path = database(dir.path());
    fs::write(&path, b"").expect("empty database");
    let before = fs::read(&path).expect("snapshot");

    let error = Catalog::read_status(dir.path()).expect_err("empty database");
    assert!(
        matches!(
            error.kind(),
            CatalogErrorKind::Schema | CatalogErrorKind::Database
        ),
        "unexpected kind: {:?}",
        error.kind()
    );
    assert_eq!(fs::read(&path).expect("unchanged"), before);
    assert_eq!(file_names(dir.path()), ["catalog.sqlite3"]);
}

#[test]
fn older_schema_is_reported_without_migrating_or_backing_up() {
    let dir = TempDir::new("status-v1");
    let path = database(dir.path());
    {
        let connection = Connection::open(&path).expect("raw database");
        connection
            .execute_batch(&format!(
                "PRAGMA application_id = {APPLICATION_ID};
                 PRAGMA user_version = 1;
                 CREATE TABLE legacy_notes (note TEXT NOT NULL);
                 INSERT INTO legacy_notes (note) VALUES ('keep me');"
            ))
            .expect("legacy schema");
    }
    let before = fs::read(&path).expect("snapshot");

    let error = Catalog::read_status(dir.path()).expect_err("older schema");
    assert_eq!(error.kind(), CatalogErrorKind::Schema);
    assert_eq!(fs::read(&path).expect("unchanged"), before);
    assert_eq!(
        file_names(dir.path()),
        ["catalog.sqlite3"],
        "status must not take a migration backup"
    );

    let connection = open_read_only(&path);
    let version: i64 = connection
        .pragma_query_value(None, "user_version", |row| row.get(0))
        .expect("version");
    assert_eq!(version, 1, "status must not migrate");
    let note: String = connection
        .query_row("SELECT note FROM legacy_notes", [], |row| row.get(0))
        .expect("legacy row");
    assert_eq!(note, "keep me");
}

#[test]
fn newer_schema_is_reported_without_downgrading_the_file() {
    let dir = TempDir::new("status-newer");
    let path = database(dir.path());
    {
        let connection = Connection::open(&path).expect("raw database");
        connection
            .execute_batch(&format!(
                "PRAGMA application_id = {APPLICATION_ID};
                 PRAGMA user_version = {};",
                SCHEMA_VERSION + 1
            ))
            .expect("newer schema");
    }
    let before = fs::read(&path).expect("snapshot");

    let error = Catalog::read_status(dir.path()).expect_err("newer schema");
    assert_eq!(error.kind(), CatalogErrorKind::UnsupportedVersion);
    assert_eq!(fs::read(&path).expect("unchanged"), before);
    let connection = open_read_only(&path);
    let version: i64 = connection
        .pragma_query_value(None, "user_version", |row| row.get(0))
        .expect("version");
    assert_eq!(version, SCHEMA_VERSION + 1);
}

#[test]
fn mixed_account_states_are_reported_as_aggregate_counts() {
    let dir = TempDir::new("status-mixed");
    let mut catalog = Catalog::open(dir.path()).expect("open");
    catalog
        .set_indexing_enabled(true)
        .expect("enable global index");
    for account in ["complete", "partial", "failed", "never"] {
        catalog.register_account(account).expect("register");
    }
    for account in ["complete", "partial", "failed"] {
        catalog
            .set_account_enabled(account, true)
            .expect("enable account");
    }

    let mut source = FakeSource::new();
    source.set_files(
        "complete",
        &["PRIVATE-NAME-SENTINEL-a.txt", "PRIVATE-NAME-SENTINEL-b.txt"],
    );
    assert_eq!(
        scan_default(&mut catalog, &mut source, "complete").status,
        olyvo_catalog::ScanStatus::Complete
    );
    source.set_files(
        "partial",
        &["PRIVATE-NAME-SENTINEL-c.txt", "third.txt", "fourth.txt"],
    );
    assert_eq!(
        scan(
            &mut catalog,
            &mut source,
            "partial",
            ScanLimits {
                max_entries: 1,
                ..ScanLimits::default()
            }
        )
        .status,
        olyvo_catalog::ScanStatus::Partial
    );
    source.set_files("failed", &["PRIVATE-NAME-SENTINEL-d.txt", "second.txt"]);
    source.fail_scan("failed", 1, CatalogErrorKind::Network);
    assert_eq!(
        scan_default(&mut catalog, &mut source, "failed").status,
        olyvo_catalog::ScanStatus::Error
    );
    drop(catalog);

    let status = Catalog::read_status(dir.path()).expect("status");
    assert!(status.indexing_enabled);
    assert_eq!(status.accounts, 4);
    assert_eq!(status.enabled_accounts, 3);
    assert_eq!(status.entries, 4);
    assert_eq!(status.dirs, 3);
    assert_eq!(status.status_counts.never, 1);
    assert_eq!(status.status_counts.running, 0);
    assert_eq!(status.status_counts.complete, 1);
    assert_eq!(status.status_counts.partial, 1);
    assert_eq!(status.status_counts.cancelled, 0);
    assert_eq!(status.status_counts.error, 1);
    assert_eq!(status.status_counts.total(), status.accounts);
    assert!(status.last_scan_started_at.is_some());
    assert!(status.last_scan_finished_at.is_some());
    // Partial and failed accounts both have indexed rows but no successful
    // completion, so they are both partial and stale (mirroring search banners).
    assert_eq!(status.partial_accounts, 2);
    assert_eq!(status.stale_accounts, 2);
    assert!(status.is_partial());
    assert!(status.is_stale());
    assert!(status.database_bytes > 0);
    assert!(
        !format!("{status:?}").contains("PRIVATE-NAME-SENTINEL"),
        "status must not carry indexed names"
    );
}

#[test]
fn read_only_status_does_not_modify_the_database_or_create_sidecars() {
    let dir = TempDir::new("status-readonly");
    let (catalog, _source) =
        support::index_files(&dir, "drive", &["one-PRIVATE-SENTINEL.txt", "two.txt"]);
    drop(catalog);

    let path = database(dir.path());
    let before_bytes = fs::read(&path).expect("snapshot bytes");
    let before_files = file_names(dir.path());
    let status = Catalog::read_status(dir.path()).expect("status");
    assert_eq!(status.entries, 2);
    assert_eq!(fs::read(&path).expect("unchanged bytes"), before_bytes);
    assert_eq!(file_names(dir.path()), before_files);

    let connection = open_read_only(&path);
    let query_only: i64 = connection
        .pragma_query_value(None, "query_only", |row| row.get(0))
        .expect("query_only");
    assert_eq!(query_only, 0, "query_only is per connection, not persisted");
}

#[test]
fn read_only_status_works_while_the_catalog_is_open() {
    let dir = TempDir::new("status-concurrent");
    let mut catalog = Catalog::open(dir.path()).expect("open");
    enable_account(&mut catalog, "drive");
    let mut source = FakeSource::new();
    source.set_files("drive", &["live.txt"]);
    scan_default(&mut catalog, &mut source, "drive");

    // The writer keeps its WAL connection open; the diagnostic reader must see
    // the committed rows without blocking or writing.
    let status = Catalog::read_status(dir.path()).expect("status while open");
    assert_eq!(status.accounts, 1);
    assert_eq!(status.entries, 1);
    assert!(status.indexing_enabled);
}

#[test]
fn running_scan_is_reported_but_never_recovered_to_partial() {
    let dir = TempDir::new("status-running");
    let path = database(dir.path());
    {
        let mut catalog = Catalog::open(dir.path()).expect("open");
        catalog.register_account("drive").expect("register");
    }
    {
        let connection = Connection::open(&path).expect("raw write");
        connection
            .execute("UPDATE accounts SET scan_status = 'running'", [])
            .expect("mark running");
    }
    let before = fs::read(&path).expect("snapshot");

    let status = Catalog::read_status(dir.path()).expect("status");
    assert_eq!(status.status_counts.running, 1);
    assert_eq!(status.status_counts.partial, 0);
    assert_eq!(fs::read(&path).expect("unchanged"), before);

    let connection = open_read_only(&path);
    let persisted: String = connection
        .query_row("SELECT scan_status FROM accounts", [], |row| row.get(0))
        .expect("status");
    assert_eq!(
        persisted, "running",
        "status must not run the open-time recovery"
    );
}

fn sidecar(path: &Path, suffix: &str) -> std::path::PathBuf {
    let mut name = path.as_os_str().to_os_string();
    name.push(suffix);
    std::path::PathBuf::from(name)
}

#[test]
fn wal_without_shm_is_reported_not_recovered() {
    let dir = TempDir::new("status-wal-no-shm");
    let (catalog, _source) = support::index_files(&dir, "drive", &["a.txt"]);
    drop(catalog);

    let path = database(dir.path());
    let wal = sidecar(&path, "-wal");
    let shm = sidecar(&path, "-shm");
    let _ = fs::remove_file(&shm);
    // A crash can leave a WAL with no shared-memory index. Recovering it needs
    // a write, so the read-only diagnostic must refuse and create nothing.
    fs::write(&wal, b"partial wal").expect("fake wal");
    let before = fs::read(&wal).expect("snapshot");

    let error = Catalog::read_status(dir.path()).expect_err("recovery required");
    assert_eq!(error.kind(), CatalogErrorKind::Database);
    assert_eq!(fs::read(&wal).expect("unchanged"), before);
    assert!(
        !sidecar(&path, "-shm").exists(),
        "status must not create the shared-memory index"
    );
}
