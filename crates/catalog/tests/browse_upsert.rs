//! Browse-driven directory upsert (G5 #2): browsing a directory keeps that
//! directory's own index entries fresh without a scan.
//!
//! Every test here talks to a real database in a temporary directory: the
//! write path opens an existing file, refuses to create one, and the read path
//! is the same `CatalogReader` the app searches through.

mod support;

use olyvo_catalog::{
    AccountStatus, CancelToken, Catalog, CatalogErrorKind, CatalogReader, DirectoryUpsert,
    EntryFlow, IndexedEntry, ListedEntry, ListingSource, ProbeOutcome, ScanLimits, ScanRequest,
    ScanStatus, SearchOptions, UpsertSkip,
};
use std::{sync::mpsc, thread, time::Duration};
use support::{FakeSource, TempDir, enable_account, scan};

fn file(path: &str) -> ListedEntry {
    ListedEntry::file(path, Some(10), Some(1_700_000_000))
}

fn directory(path: &str) -> ListedEntry {
    ListedEntry::directory(path)
}

fn indexed_paths(catalog: &Catalog, account: &str) -> Vec<String> {
    let mut paths: Vec<String> = catalog
        .indexed_entries(account)
        .expect("entries")
        .into_iter()
        .map(|entry: IndexedEntry| entry.path)
        .collect();
    paths.sort();
    paths
}

/// Names the real search path returns for `query`, sorted.
fn search_names(reader: &CatalogReader, query: &str) -> Vec<String> {
    let mut names: Vec<String> = reader
        .search(query, &SearchOptions::default())
        .expect("search")
        .hits
        .into_iter()
        .map(|hit| hit.name)
        .collect();
    names.sort();
    names
}

#[test]
fn a_browsed_file_is_searchable_immediately_and_a_removed_file_is_gone() {
    let dir = TempDir::new("browse-upsert-search");
    let mut catalog = Catalog::open(dir.path()).expect("open");
    enable_account(&mut catalog, "drive");
    drop(catalog);

    // The first live listing of "Photos".
    assert_eq!(
        Catalog::upsert_directory(
            dir.path(),
            "drive",
            "Photos",
            &[
                file("Photos/keep.jpg"),
                file("Photos/removed.jpg"),
                directory("Photos/2026"),
            ],
            1_700_000_100,
        )
        .expect("first listing"),
        DirectoryUpsert::Applied {
            upserted: 2,
            removed: 0
        }
    );

    {
        let reader = CatalogReader::snapshot(dir.path()).expect("reader");
        assert_eq!(
            search_names(&reader, "keep"),
            ["keep.jpg"],
            "a browsed file is findable through the reader at once"
        );
        assert_eq!(search_names(&reader, "removed"), ["removed.jpg"]);
    }

    // The file disappears from the next listing of the same directory.
    assert_eq!(
        Catalog::upsert_directory(
            dir.path(),
            "drive",
            "Photos",
            &[file("Photos/keep.jpg"), directory("Photos/2026")],
            1_700_000_200,
        )
        .expect("second listing"),
        DirectoryUpsert::Applied {
            upserted: 1,
            removed: 1
        }
    );

    let reader = CatalogReader::snapshot(dir.path()).expect("reader");
    assert_eq!(search_names(&reader, "keep"), ["keep.jpg"]);
    assert!(
        search_names(&reader, "removed").is_empty(),
        "a file that left the listing must no longer be found"
    );

    // `listed_at` is the rows' indexed time: the freshness column already
    // exists, so no migration is involved.
    let reopened = Catalog::open(dir.path()).expect("reopen");
    let keep = reopened
        .indexed_entries("drive")
        .expect("entries")
        .into_iter()
        .find(|entry| entry.path == "Photos/keep.jpg")
        .expect("the kept row");
    assert_eq!(keep.indexed_at, 1_700_000_200);
}

#[test]
fn upserting_a_directory_leaves_everything_below_a_subdirectory_alone() {
    let dir = TempDir::new("browse-upsert-nested");
    let mut catalog = Catalog::open(dir.path()).expect("open");
    enable_account(&mut catalog, "drive");
    let mut source = FakeSource::new();
    source.set_files(
        "drive",
        &[
            "Photos/2026/a.jpg",
            "Photos/2026/trip/b.jpg",
            "Photos/top.txt",
        ],
    );
    let report = scan(&mut catalog, &mut source, "drive", ScanLimits::default());
    assert_eq!(report.status, ScanStatus::Complete);
    assert_eq!(
        indexed_paths(&catalog, "drive"),
        [
            "Photos/2026/a.jpg",
            "Photos/2026/trip/b.jpg",
            "Photos/top.txt"
        ]
    );
    drop(catalog);

    // Browsing "Photos" lists its subdirectory and one new file; `top.txt` is
    // gone from the live listing.
    assert_eq!(
        Catalog::upsert_directory(
            dir.path(),
            "drive",
            "Photos",
            &[directory("Photos/2026"), file("Photos/new.txt")],
            1_700_000_200,
        )
        .expect("browse"),
        DirectoryUpsert::Applied {
            upserted: 1,
            removed: 1
        }
    );

    let reopened = Catalog::open(dir.path()).expect("reopen");
    let paths = indexed_paths(&reopened, "drive");
    assert!(
        paths.contains(&"Photos/2026/a.jpg".to_owned()),
        "a subdirectory's rows must survive its parent's upsert: {paths:?}"
    );
    assert!(
        paths.contains(&"Photos/2026/trip/b.jpg".to_owned()),
        "a grandchild must survive as well: {paths:?}"
    );
    assert!(paths.contains(&"Photos/new.txt".to_owned()));
    assert!(
        !paths.contains(&"Photos/top.txt".to_owned()),
        "the removed direct child must be gone: {paths:?}"
    );

    let reader = CatalogReader::snapshot(dir.path()).expect("reader");
    assert_eq!(search_names(&reader, "a.jpg"), ["a.jpg"]);
    assert_eq!(search_names(&reader, "b.jpg"), ["b.jpg"]);
}

#[test]
fn a_browse_upsert_never_creates_a_database_and_writes_nothing_before_opt_in() {
    // No index at all: the write must not bring one into being.
    let missing = TempDir::new("browse-upsert-missing");
    assert_eq!(
        Catalog::upsert_directory(missing.path(), "drive", "", &[file("x.txt")], 1)
            .expect("no index yet"),
        DirectoryUpsert::Skipped(UpsertSkip::NotOptedIn)
    );
    assert!(
        !missing
            .path()
            .join(olyvo_catalog::DATABASE_FILE_NAME)
            .exists(),
        "a browse write must never create the database"
    );

    // An existing index whose global switch is off.
    let global_off = TempDir::new("browse-upsert-global-off");
    let mut catalog = Catalog::open(global_off.path()).expect("open");
    catalog.register_account("drive").expect("register");
    catalog
        .set_account_enabled("drive", true)
        .expect("account on");
    drop(catalog);
    assert_eq!(
        Catalog::upsert_directory(global_off.path(), "drive", "", &[file("x.txt")], 1)
            .expect("global off"),
        DirectoryUpsert::Skipped(UpsertSkip::NotOptedIn)
    );
    let reopened = Catalog::open(global_off.path()).expect("reopen");
    assert!(indexed_paths(&reopened, "drive").is_empty());
    assert_eq!(reopened.account("drive").expect("account").entry_count, 0);

    // Global on, but this account never opted in; and a remote the index has
    // never heard of.
    let account_off = TempDir::new("browse-upsert-account-off");
    let mut catalog = Catalog::open(account_off.path()).expect("open");
    catalog.set_indexing_enabled(true).expect("global on");
    catalog.register_account("drive").expect("register");
    drop(catalog);
    for account in ["drive", "unknown"] {
        assert_eq!(
            Catalog::upsert_directory(account_off.path(), account, "", &[file("x.txt")], 1)
                .expect("account off"),
            DirectoryUpsert::Skipped(UpsertSkip::NotOptedIn),
            "{account} must not be written to"
        );
    }
    let reopened = Catalog::open(account_off.path()).expect("reopen");
    assert!(indexed_paths(&reopened, "drive").is_empty());
    assert_eq!(reopened.account("drive").expect("account").entry_count, 0);
}

/// A source that signals when a scan starts and then waits for the test, so
/// the account is observably mid-scan while another thread browses.
struct BlockingSource {
    started: mpsc::Sender<()>,
    release: mpsc::Receiver<()>,
    files: Vec<ListedEntry>,
}

impl ListingSource for BlockingSource {
    fn probe_account(
        &mut self,
        _account: &str,
    ) -> Result<ProbeOutcome, olyvo_catalog::CatalogError> {
        Ok(ProbeOutcome::Present)
    }

    fn list_directory(
        &mut self,
        _account: &str,
        _directory: &str,
    ) -> Result<Vec<ListedEntry>, olyvo_catalog::CatalogError> {
        Ok(self.files.clone())
    }

    fn scan_recursive(
        &mut self,
        request: &ScanRequest<'_>,
        visit: &mut dyn FnMut(ListedEntry) -> EntryFlow,
    ) -> Result<(), olyvo_catalog::CatalogError> {
        let _ = self.started.send(());
        let _ = self.release.recv_timeout(Duration::from_secs(30));
        for entry in &self.files {
            if request.cancel.is_cancelled() {
                return Err(olyvo_catalog::CatalogError::new(
                    CatalogErrorKind::Cancelled,
                ));
            }
            if visit(entry.clone()) == EntryFlow::Stop {
                break;
            }
        }
        Ok(())
    }
}

#[test]
fn a_directory_listing_is_not_upserted_while_a_full_scan_owns_the_account() {
    let dir = TempDir::new("browse-upsert-scan-running");
    let mut catalog = Catalog::open(dir.path()).expect("open");
    enable_account(&mut catalog, "drive");
    let data_dir = dir.path().to_path_buf();
    let (started_tx, started_rx) = mpsc::channel();
    let (release_tx, release_rx) = mpsc::channel();
    let mut source = BlockingSource {
        started: started_tx,
        release: release_rx,
        files: vec![file("scanned.txt")],
    };

    let report = thread::scope(|scope| {
        let scanning = scope.spawn(|| {
            catalog.scan_account(
                "drive",
                &mut source,
                ScanLimits::default(),
                &CancelToken::new(),
            )
        });
        started_rx
            .recv_timeout(Duration::from_secs(10))
            .expect("the scan must report that it started");
        assert_eq!(
            Catalog::upsert_directory(
                &data_dir,
                "drive",
                "",
                &[file("browsed.txt")],
                1_700_000_200
            )
            .expect("browse while scanning"),
            DirectoryUpsert::Skipped(UpsertSkip::ScanRunning),
            "a running scan owns the account's rows"
        );
        release_tx.send(()).expect("release the scan");
        scanning.join().expect("scan thread").expect("scan report")
    });

    assert_eq!(report.status, ScanStatus::Complete);
    let reopened = Catalog::open(data_dir).expect("reopen");
    assert_eq!(
        indexed_paths(&reopened, "drive"),
        ["scanned.txt"],
        "the skipped browse row must never appear"
    );
    assert_eq!(
        reopened.account("drive").expect("account").status,
        AccountStatus::Complete
    );
}

#[test]
fn a_browse_upsert_never_touches_the_account_scan_state() {
    let dir = TempDir::new("browse-upsert-status");
    let mut catalog = Catalog::open(dir.path()).expect("open");
    enable_account(&mut catalog, "drive");
    let mut source = FakeSource::new();
    source.set_files("drive", &["a.txt"]);
    let report = scan(&mut catalog, &mut source, "drive", ScanLimits::default());
    assert_eq!(report.status, ScanStatus::Complete);
    let before = catalog.account("drive").expect("account");
    assert_eq!(before.status, AccountStatus::Complete);
    drop(catalog);

    assert_eq!(
        Catalog::upsert_directory(
            dir.path(),
            "drive",
            "",
            &[file("a.txt"), file("b.txt")],
            1_700_000_400,
        )
        .expect("browse"),
        DirectoryUpsert::Applied {
            upserted: 2,
            removed: 0
        }
    );

    let reopened = Catalog::open(dir.path()).expect("reopen");
    let after = reopened.account("drive").expect("account");
    assert_eq!(after.status, before.status, "an upsert is not a scan");
    assert_eq!(after.generation, before.generation);
    assert_ne!(after.generation, 0, "the fixture must have scanned");
    assert_eq!(after.last_scan_started_at, before.last_scan_started_at);
    assert_eq!(after.last_scan_finished_at, before.last_scan_finished_at);
    assert_eq!(after.scan_error, None);
    assert_eq!(
        after.entry_count, 2,
        "the count follows the rows the upsert changed"
    );

    // The freshness flags still describe the last completed scan, so a browse
    // write neither invents a partial index nor an error.
    let reader = CatalogReader::snapshot(dir.path()).expect("reader");
    let response = reader
        .search("a.txt", &SearchOptions::default())
        .expect("search");
    assert!(!response.partial);
    assert!(!response.stale);
    assert!(!response.cancelled);
}
