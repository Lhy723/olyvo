mod support;

use olyvo_catalog::{
    Catalog, ListedEntry, MAX_RECENT_FILES, RecentFilesResponse, ScanLimits, ScanStatus,
};
use std::fs;
use std::path::{Path, PathBuf};
use support::{FakeSource, TempDir, enable_account, index_files, scan, scan_default};

fn recent(catalog: &Catalog, limit: usize) -> RecentFilesResponse {
    catalog.recent_files(limit).expect("recent query")
}

fn paths(response: &RecentFilesResponse) -> Vec<&str> {
    response
        .files
        .iter()
        .map(|file| file.path.as_str())
        .collect()
}

fn sidecar(database: &Path, suffix: &str) -> PathBuf {
    let mut name = database.as_os_str().to_os_string();
    name.push(suffix);
    PathBuf::from(name)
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

#[test]
fn recent_orders_by_modification_time_and_falls_back_to_indexed_time() {
    let dir = TempDir::new("recent-order");
    let mut catalog = Catalog::open(dir.path()).expect("open catalog");
    enable_account(&mut catalog, "drive");
    let mut source = FakeSource::new();
    source.set_entries(
        "drive",
        vec![
            ListedEntry::file("old.txt", Some(10), Some(1_000)),
            ListedEntry::file("middle.txt", Some(20), Some(2_000)),
            ListedEntry::file("newest.txt", Some(30), Some(3_000)),
            ListedEntry::file("undated.txt", Some(40), None),
        ],
    );
    assert_eq!(
        scan_default(&mut catalog, &mut source, "drive").status,
        ScanStatus::Complete
    );

    let response = recent(&catalog, 10);
    assert!(!response.truncated);
    assert!(!response.partial);
    assert!(!response.stale);
    assert_eq!(
        paths(&response),
        ["undated.txt", "newest.txt", "middle.txt", "old.txt"]
    );

    let undated = &response.files[0];
    assert_eq!(undated.account, "drive");
    assert!(!undated.is_dir);
    assert_eq!(undated.size_bytes, Some(40));
    assert_eq!(undated.modified_at, None);
    assert!(
        undated.indexed_at > 3_000,
        "indexed_at is a real local timestamp"
    );
    assert_eq!(undated.effective_modified_at(), undated.indexed_at);

    let effective: Vec<i64> = response
        .files
        .iter()
        .map(|file| file.effective_modified_at())
        .collect();
    assert!(
        effective.windows(2).all(|pair| pair[0] >= pair[1]),
        "effective modification times must be descending: {effective:?}"
    );
    assert_eq!(response.files[1].size_bytes, Some(30));
    assert_eq!(response.files[3].size_bytes, Some(10));
}

#[test]
fn recent_limit_is_bounded_and_reports_truncation() {
    let dir = TempDir::new("recent-limit");
    let mut catalog = Catalog::open(dir.path()).expect("open catalog");
    enable_account(&mut catalog, "drive");
    let entries: Vec<ListedEntry> = (0..205)
        .map(|index| {
            ListedEntry::file(
                format!("f{index:03}.txt"),
                Some(index as u64),
                Some(1_000 + index as i64),
            )
        })
        .collect();
    let mut source = FakeSource::new();
    source.set_entries("drive", entries);
    assert_eq!(
        scan_default(&mut catalog, &mut source, "drive").status,
        ScanStatus::Complete
    );

    let response = recent(&catalog, 3);
    assert_eq!(paths(&response), ["f204.txt", "f203.txt", "f202.txt"]);
    assert!(response.truncated);

    let empty = recent(&catalog, 0);
    assert!(empty.files.is_empty());
    assert!(!empty.truncated);
    assert!(!empty.partial);
    assert!(!empty.stale);

    let capped = recent(&catalog, 10_000);
    assert_eq!(capped.files.len(), MAX_RECENT_FILES);
    assert!(capped.truncated, "205 rows exist but the cap is 200");
    assert_eq!(capped.files[0].path, "f204.txt");
    assert_eq!(
        capped.files.last().expect("200 rows").path,
        "f005.txt",
        "the cap must keep the newest rows, not an arbitrary slice"
    );
}

#[test]
fn empty_catalog_returns_an_empty_list_without_creating_rows() {
    let dir = TempDir::new("recent-empty");
    let catalog = Catalog::open(dir.path()).expect("open catalog");
    let response = recent(&catalog, 20);
    assert!(response.files.is_empty());
    assert!(!response.truncated);
    assert!(!response.partial);
    assert!(!response.stale);
    assert_eq!(catalog.index_stats().expect("stats").entries, 0);
}

#[test]
fn recent_interleaves_accounts_by_effective_time() {
    let dir = TempDir::new("recent-accounts");
    let mut catalog = Catalog::open(dir.path()).expect("open catalog");
    enable_account(&mut catalog, "alpha");
    enable_account(&mut catalog, "beta");
    let mut source = FakeSource::new();
    source.set_entries(
        "alpha",
        vec![
            ListedEntry::file("old.txt", Some(1), Some(1_000)),
            ListedEntry::file("newest.txt", Some(2), Some(5_000)),
        ],
    );
    source.set_entries(
        "beta",
        vec![
            ListedEntry::file("middle.txt", Some(3), Some(3_000)),
            ListedEntry::file("newer.txt", Some(4), Some(4_000)),
        ],
    );
    assert_eq!(
        scan_default(&mut catalog, &mut source, "alpha").status,
        ScanStatus::Complete
    );
    assert_eq!(
        scan_default(&mut catalog, &mut source, "beta").status,
        ScanStatus::Complete
    );

    let response = recent(&catalog, 10);
    let rows: Vec<(&str, &str)> = response
        .files
        .iter()
        .map(|file| (file.account.as_str(), file.path.as_str()))
        .collect();
    assert_eq!(
        rows,
        [
            ("alpha", "newest.txt"),
            ("beta", "newer.txt"),
            ("beta", "middle.txt"),
            ("alpha", "old.txt"),
        ]
    );
}

#[test]
fn recent_ties_break_by_account_then_path() {
    let dir = TempDir::new("recent-ties");
    let mut catalog = Catalog::open(dir.path()).expect("open catalog");
    enable_account(&mut catalog, "alpha");
    enable_account(&mut catalog, "beta");
    let mut source = FakeSource::new();
    source.set_entries(
        "alpha",
        vec![
            ListedEntry::file("b.txt", Some(2), Some(2_000)),
            ListedEntry::file("a.txt", Some(1), Some(2_000)),
        ],
    );
    source.set_entries(
        "beta",
        vec![ListedEntry::file("z.txt", Some(3), Some(2_000))],
    );
    scan_default(&mut catalog, &mut source, "alpha");
    scan_default(&mut catalog, &mut source, "beta");

    let response = recent(&catalog, 10);
    let rows: Vec<(&str, &str)> = response
        .files
        .iter()
        .map(|file| (file.account.as_str(), file.path.as_str()))
        .collect();
    assert_eq!(
        rows,
        [("alpha", "a.txt"), ("alpha", "b.txt"), ("beta", "z.txt"),]
    );
}

#[test]
fn partial_index_is_flagged_and_never_padded() {
    let dir = TempDir::new("recent-partial");
    let mut catalog = Catalog::open(dir.path()).expect("open catalog");
    enable_account(&mut catalog, "drive");
    let mut source = FakeSource::new();
    source.set_entries(
        "drive",
        vec![
            ListedEntry::file("one.txt", Some(1), Some(1_000)),
            ListedEntry::file("two.txt", Some(2), Some(2_000)),
            ListedEntry::file("three.txt", Some(3), Some(3_000)),
        ],
    );
    let report = scan(
        &mut catalog,
        &mut source,
        "drive",
        ScanLimits {
            max_entries: 2,
            ..ScanLimits::default()
        },
    );
    assert_eq!(report.status, ScanStatus::Partial);
    assert_eq!(report.files_indexed, 2);

    let response = recent(&catalog, 10);
    assert_eq!(paths(&response), ["two.txt", "one.txt"]);
    assert_eq!(response.files.len(), 2, "partial results stay real rows");
    assert!(response.partial, "an incomplete scan must be visible");
    assert!(response.stale, "no successful completion yet");
    assert!(!response.truncated);

    let empty = recent(&catalog, 0);
    assert!(empty.files.is_empty());
    assert!(empty.partial, "freshness flags survive a zero limit");
    assert!(empty.stale);
}

#[test]
fn recent_query_does_not_write_or_scan() {
    let dir = TempDir::new("recent-readonly");
    let (catalog, _source) = index_files(&dir, "drive", &["one.txt", "two.txt"]);
    let database = dir.path().join(olyvo_catalog::DATABASE_FILE_NAME);
    let wal = sidecar(&database, "-wal");
    let before_database = fs::read(&database).expect("snapshot database");
    let before_wal = fs::read(&wal).ok();
    let before_files = file_names(dir.path());
    let before_entries = catalog.indexed_entries("drive").expect("entries");
    let before_account = catalog.account("drive").expect("account");
    let before_stats = catalog.index_stats().expect("stats");

    let first = recent(&catalog, 10);
    let second = recent(&catalog, 10);
    assert_eq!(first, second, "repeated reads are deterministic");
    assert_eq!(
        paths(&first),
        ["one.txt", "two.txt"],
        "equal modified_at ties break by path"
    );

    assert_eq!(
        fs::read(&database).expect("database"),
        before_database,
        "recent_files must not write the database"
    );
    assert_eq!(
        fs::read(&wal).ok(),
        before_wal,
        "recent_files must not checkpoint or append to the WAL"
    );
    assert_eq!(
        file_names(dir.path()),
        before_files,
        "recent_files must not create files"
    );
    assert_eq!(
        catalog.indexed_entries("drive").expect("entries"),
        before_entries
    );
    assert_eq!(catalog.account("drive").expect("account"), before_account);
    assert_eq!(catalog.index_stats().expect("stats"), before_stats);
}
