mod support;

use olyvo_catalog::{
    AccountStatus, CancelToken, Catalog, CatalogErrorKind, DirectoryUpsert, IndexedEntry,
    ListedEntry, RefreshOptions, ScanLimit, ScanLimits, ScanStatus, UpsertSkip,
};
use std::{
    panic::{AssertUnwindSafe, catch_unwind},
    sync::mpsc,
    thread,
    time::{Duration, Instant},
};
use support::{FakeSource, TempDir, enable_account, scan, scan_default};

fn file(path: &str) -> ListedEntry {
    ListedEntry::file(path, Some(10), Some(1_700_000_000))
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

fn search_names(catalog: &Catalog, query: &str) -> Vec<String> {
    let mut names: Vec<String> = catalog
        .search(query, &Default::default())
        .expect("search")
        .hits
        .into_iter()
        .map(|hit| hit.name)
        .collect();
    names.sort();
    names
}

fn refresh_one(
    catalog: &mut Catalog,
    source: &mut FakeSource,
    current: Option<(&str, &str)>,
) -> olyvo_catalog::RefreshReport {
    catalog
        .refresh(
            source,
            RefreshOptions {
                current_directory: current
                    .map(|(account, directory)| (account.to_owned(), directory.to_owned())),
                max_directories: 1,
                ..RefreshOptions::default()
            },
            &CancelToken::new(),
        )
        .expect("refresh")
}

#[test]
fn no_listing_before_both_opt_ins() {
    let dir = TempDir::new("lifecycle-optin");
    let mut catalog = Catalog::open(dir.path()).expect("open");
    catalog.register_account("drive").expect("register");
    let mut source = FakeSource::new();
    source.set_files("drive", &["secret-file.txt"]);
    let cancel = CancelToken::new();

    // Global off, account off.
    let error = catalog
        .scan_account("drive", &mut source, ScanLimits::default(), &cancel)
        .expect_err("must not scan");
    assert_eq!(error.kind(), CatalogErrorKind::NotOptedIn);
    assert_eq!(source.scan_calls, 0);

    // Global on, account off.
    catalog.set_indexing_enabled(true).expect("global");
    let error = catalog
        .scan_account("drive", &mut source, ScanLimits::default(), &cancel)
        .expect_err("must not scan");
    assert_eq!(error.kind(), CatalogErrorKind::NotOptedIn);
    assert_eq!(source.scan_calls, 0);

    // Global off, account on.
    catalog.set_indexing_enabled(false).expect("global off");
    catalog.set_account_enabled("drive", true).expect("account");
    let error = catalog
        .scan_account("drive", &mut source, ScanLimits::default(), &cancel)
        .expect_err("must not scan");
    assert_eq!(error.kind(), CatalogErrorKind::NotOptedIn);
    assert_eq!(source.scan_calls, 0);

    // Refresh and browse freshness must also stay silent before opt-in.
    let refresh_error = catalog
        .refresh(&mut source, RefreshOptions::default(), &cancel)
        .expect_err("must not refresh");
    assert_eq!(refresh_error.kind(), CatalogErrorKind::NotOptedIn);
    assert_eq!(source.list_calls, 0);
    assert_eq!(
        Catalog::upsert_directory(dir.path(), "drive", "", &[file("secret-file.txt")], 1)
            .expect("browse upsert stays silent"),
        DirectoryUpsert::Skipped(UpsertSkip::NotOptedIn)
    );
    assert!(catalog.index_stats().expect("stats").entries == 0);
}

#[test]
fn first_scan_indexes_and_completes() {
    let dir = TempDir::new("lifecycle-first");
    let mut catalog = Catalog::open(dir.path()).expect("open");
    enable_account(&mut catalog, "drive");
    let mut source = FakeSource::new();
    source.set_files("drive", &["a.txt", "b.txt", "c.txt"]);

    let report = scan(
        &mut catalog,
        &mut source,
        "drive",
        ScanLimits {
            max_entries: 10,
            ..ScanLimits::default()
        },
    );
    assert_eq!(report.status, ScanStatus::Complete);
    assert_eq!(report.entries_seen, 3);
    assert_eq!(report.files_indexed, 3);
    assert_eq!(report.limit_hit, None);
    assert_eq!(report.generation, 1);

    let account = catalog.account("drive").expect("account");
    assert_eq!(account.status, AccountStatus::Complete);
    assert_eq!(account.entry_count, 3);
    assert!(account.last_scan_finished_at.is_some());
    assert_eq!(
        indexed_paths(&catalog, "drive"),
        ["a.txt", "b.txt", "c.txt"]
    );
}

#[test]
fn first_scan_limit_is_partial_and_deletes_nothing() {
    let dir = TempDir::new("lifecycle-limit");
    let mut catalog = Catalog::open(dir.path()).expect("open");
    enable_account(&mut catalog, "drive");
    let mut source = FakeSource::new();
    source.set_files("drive", &["old.txt"]);
    assert_eq!(
        scan_default(&mut catalog, &mut source, "drive").status,
        ScanStatus::Complete
    );

    source.set_files(
        "drive",
        &[
            "new0.txt", "new1.txt", "new2.txt", "new3.txt", "new4.txt", "old.txt",
        ],
    );
    let report = scan(
        &mut catalog,
        &mut source,
        "drive",
        ScanLimits {
            max_entries: 4,
            ..ScanLimits::default()
        },
    );
    assert_eq!(report.status, ScanStatus::Partial);
    assert_eq!(report.limit_hit, Some(ScanLimit::Entries));
    assert_eq!(report.files_indexed, 4);

    let account = catalog.account("drive").expect("account");
    assert_eq!(account.status, AccountStatus::Partial);
    assert_eq!(account.entry_count, 5);
    // The old generation is still present; nothing was deleted on a partial scan.
    assert_eq!(
        index_paths(&catalog, "drive"),
        ["new0.txt", "new1.txt", "new2.txt", "new3.txt", "old.txt"]
    );
}

fn index_paths(catalog: &Catalog, account: &str) -> Vec<String> {
    indexed_paths(catalog, account)
}

#[test]
fn cancellation_stops_within_one_second_and_deletes_nothing() {
    let dir = TempDir::new("lifecycle-cancel");
    let mut catalog = Catalog::open(dir.path()).expect("open");
    enable_account(&mut catalog, "drive");
    let mut source = FakeSource::new();
    source.set_files("drive", &["keep-me.txt"]);
    scan_default(&mut catalog, &mut source, "drive");

    source.generate("drive", 300_000);
    let cancel = CancelToken::new();
    let cancel_thread = cancel.clone();
    let (sender, receiver) = mpsc::channel();
    let worker = thread::spawn(move || {
        let result = catalog.scan_account(
            "drive",
            &mut source,
            ScanLimits {
                max_entries: 1_000_000,
                ..ScanLimits::default()
            },
            &cancel_thread,
        );
        sender.send((catalog, result)).expect("send");
    });

    thread::sleep(Duration::from_millis(30));
    let started = Instant::now();
    cancel.cancel();
    let (catalog, result) = receiver
        .recv_timeout(Duration::from_secs(1))
        .expect("scan must stop within one second of cancellation");
    assert!(started.elapsed() < Duration::from_secs(1));
    worker.join().expect("worker");

    let report = result.expect("cancelled scan still returns a report");
    assert_eq!(report.status, ScanStatus::Cancelled);
    assert_eq!(
        catalog.account("drive").expect("account").status,
        AccountStatus::Cancelled
    );
    assert!(index_paths(&catalog, "drive").contains(&"keep-me.txt".to_owned()));
}

#[test]
fn failed_scan_keeps_old_and_partial_rows() {
    let dir = TempDir::new("lifecycle-failure");
    let mut catalog = Catalog::open(dir.path()).expect("open");
    enable_account(&mut catalog, "drive");
    let mut source = FakeSource::new();
    source.set_files("drive", &["old.txt"]);
    scan_default(&mut catalog, &mut source, "drive");
    let first_finished = catalog
        .account("drive")
        .expect("account")
        .last_scan_finished_at;

    source.set_files("drive", &["new0.txt", "new1.txt", "new2.txt", "new3.txt"]);
    source.fail_scan("drive", 3, CatalogErrorKind::Network);
    let report = scan_default(&mut catalog, &mut source, "drive");
    assert_eq!(report.status, ScanStatus::Error);
    assert_eq!(report.error_kind, Some(CatalogErrorKind::Network));

    let account = catalog.account("drive").expect("account");
    assert_eq!(account.status, AccountStatus::Error);
    assert_eq!(account.scan_error, Some("network"));
    assert_eq!(account.last_scan_finished_at, first_finished);
    // Three rows from the failed attempt were flushed and the old row remains.
    assert_eq!(
        index_paths(&catalog, "drive"),
        ["new0.txt", "new1.txt", "new2.txt", "old.txt"]
    );
    assert_eq!(search_names(&catalog, "old"), ["old.txt"]);
}

#[test]
fn unreadable_subtree_keeps_rows_and_reports_partial_not_error() {
    // A provider-locked folder makes the source fail *after* usable rows.
    let dir = TempDir::new("partial-source");
    let mut catalog = Catalog::open(dir.path()).expect("open");
    enable_account(&mut catalog, "drive");
    let mut source = FakeSource::new();
    source.set_files(
        "drive",
        &["docs/a.txt", "docs/b.txt", "docs/c.txt", "docs/d.txt"],
    );
    source.fail_scan("drive", 3, CatalogErrorKind::SourcePartial);

    let report = scan(
        &mut catalog,
        &mut source,
        "drive",
        ScanLimits {
            max_entries: 10,
            ..ScanLimits::default()
        },
    );
    assert_eq!(report.status, ScanStatus::Partial);
    assert_eq!(report.error_kind, None, "partial is not an error token");
    assert_eq!(report.limit_hit, None, "partial did not come from a limit");
    assert_eq!(report.deleted_stale_rows, 0);
    assert_eq!(report.files_indexed, 3);

    // The rows already committed survive, and the account is not "complete".
    assert_eq!(
        indexed_paths(&catalog, "drive"),
        ["docs/a.txt", "docs/b.txt", "docs/c.txt"]
    );
    let account = catalog.account("drive").expect("account");
    assert_eq!(account.status, AccountStatus::Partial);
    assert_eq!(account.entry_count, 3);
}

#[test]
fn interrupted_running_scan_becomes_partial_on_reopen() {
    let dir = TempDir::new("lifecycle-crash");
    let mut catalog = Catalog::open(dir.path()).expect("open");
    enable_account(&mut catalog, "drive");
    let mut source = FakeSource::new();
    source.set_files("drive", &["old.txt"]);
    scan_default(&mut catalog, &mut source, "drive");

    source.set_files("drive", &["new0.txt", "new1.txt", "new2.txt"]);
    source.panic_after = Some(2);
    let cancel = CancelToken::new();
    let outcome = catch_unwind(AssertUnwindSafe(|| {
        catalog.scan_account("drive", &mut source, ScanLimits::default(), &cancel)
    }));
    assert!(outcome.is_err(), "the fake crash must unwind");
    drop(catalog);

    let catalog = Catalog::open(dir.path()).expect("reopen");
    let account = catalog.account("drive").expect("account");
    assert_eq!(account.status, AccountStatus::Partial);
    // No automatic resume: the generation is not advanced again by open().
    assert_eq!(account.generation, 2);
    let response = catalog.search("old", &Default::default()).expect("search");
    assert_eq!(response.hits.len(), 1);
    assert!(response.partial, "a partial scan must flag the result set");
    assert!(
        !response.stale,
        "the last completed scan is still fresh; partial and stale are distinct"
    );
}

#[test]
fn successful_rescan_deletes_only_older_generations() {
    let dir = TempDir::new("lifecycle-rescan");
    let mut catalog = Catalog::open(dir.path()).expect("open");
    enable_account(&mut catalog, "drive");
    let mut source = FakeSource::new();
    source.set_files("drive", &["keep.txt", "removed-a.txt", "removed-b.txt"]);
    scan_default(&mut catalog, &mut source, "drive");

    source.set_files("drive", &["keep.txt"]);
    let report = scan_default(&mut catalog, &mut source, "drive");
    assert_eq!(report.status, ScanStatus::Complete);
    assert_eq!(report.deleted_stale_rows, 2);
    assert_eq!(index_paths(&catalog, "drive"), ["keep.txt"]);
    assert!(
        catalog
            .search("removed-a", &Default::default())
            .unwrap()
            .hits
            .is_empty()
    );
    assert!(
        catalog
            .search("removed-b", &Default::default())
            .unwrap()
            .hits
            .is_empty()
    );
    assert_eq!(search_names(&catalog, "keep"), ["keep.txt"]);
}

#[test]
fn empty_refresh_deletes_only_direct_children_and_their_subtrees() {
    let dir = TempDir::new("lifecycle-refresh-empty");
    let mut catalog = Catalog::open(dir.path()).expect("open");
    enable_account(&mut catalog, "drive");
    let mut source = FakeSource::new();
    source.set_entries(
        "drive",
        vec![
            file("a/x.txt"),
            file("a/y.txt"),
            file("a/sub/deep.txt"),
            file("b/z.txt"),
        ],
    );
    scan_default(&mut catalog, &mut source, "drive");
    assert_eq!(
        index_paths(&catalog, "drive"),
        ["a/sub/deep.txt", "a/x.txt", "a/y.txt", "b/z.txt"]
    );

    // The remote's "a" became empty and its subdirectory is gone.
    source.set_entries("drive", vec![file("b/z.txt")]);
    let cancel = CancelToken::new();
    let report = catalog
        .refresh(
            &mut source,
            RefreshOptions {
                current_directory: Some(("drive".to_owned(), "a".to_owned())),
                max_directories: 1,
                ..RefreshOptions::default()
            },
            &cancel,
        )
        .expect("refresh");
    assert_eq!(report.directories_refreshed, 1);
    assert_eq!(report.directories_failed, 0);
    assert_eq!(report.entries_removed, 3);

    assert_eq!(index_paths(&catalog, "drive"), ["b/z.txt"]);
    assert_eq!(catalog.index_stats().expect("stats").dirs, 3);
    assert_eq!(search_names(&catalog, "z"), ["z.txt"]);
    // "y.txt" cannot match "z.txt": punctuation is a query boundary, so the
    // fragments are "y" and "txt". "x.txt" would match ".txt" in "z.txt".
    assert!(
        catalog
            .search("y.txt", &Default::default())
            .unwrap()
            .hits
            .is_empty()
    );
    assert!(
        catalog
            .search("deep", &Default::default())
            .unwrap()
            .hits
            .is_empty()
    );
}

#[test]
fn failed_refresh_marks_error_and_deletes_nothing() {
    let dir = TempDir::new("lifecycle-refresh-failure");
    let mut catalog = Catalog::open(dir.path()).expect("open");
    enable_account(&mut catalog, "drive");
    let mut source = FakeSource::new();
    source.set_entries(
        "drive",
        vec![file("a/x.txt"), file("a/sub/deep.txt"), file("b/z.txt")],
    );
    scan_default(&mut catalog, &mut source, "drive");
    let before = index_paths(&catalog, "drive");

    source.fail_directory("drive", "a");
    let report = catalog
        .refresh(
            &mut source,
            RefreshOptions {
                current_directory: Some(("drive".to_owned(), "a".to_owned())),
                max_directories: 1,
                ..RefreshOptions::default()
            },
            &CancelToken::new(),
        )
        .expect("refresh returns a report");
    assert_eq!(report.directories_failed, 1);
    assert_eq!(report.directories_refreshed, 0);
    assert_eq!(report.failed_kinds, [CatalogErrorKind::Network]);
    assert_eq!(report.entries_removed, 0);
    assert_eq!(index_paths(&catalog, "drive"), before);
}

#[test]
fn failed_refresh_advances_the_bounded_queue() {
    let dir = TempDir::new("lifecycle-refresh-fair");
    let mut catalog = Catalog::open(dir.path()).expect("open");
    enable_account(&mut catalog, "drive");
    let mut source = FakeSource::new();
    source.set_entries(
        "drive",
        vec![
            ListedEntry::directory("a"),
            file("a/x.txt"),
            ListedEntry::directory("b"),
            file("b/y.txt"),
        ],
    );
    scan_default(&mut catalog, &mut source, "drive");

    source.fail_directory("drive", "a");
    let failed = refresh_one(&mut catalog, &mut source, Some(("drive", "a")));
    assert_eq!(failed.directories_failed, 1);

    // The failed attempt records its time, so the next rounds move on to the
    // never-listed directories instead of retrying "a" forever.
    assert_eq!(
        refresh_one(&mut catalog, &mut source, None).directories_refreshed,
        1
    );
    assert_eq!(
        refresh_one(&mut catalog, &mut source, None).directories_refreshed,
        1
    );

    let listed: Vec<&str> = source
        .listed
        .iter()
        .skip(1)
        .map(|(_, directory)| directory.as_str())
        .collect();
    assert_eq!(
        listed,
        ["", "b"],
        "a failing directory must not starve the bounded queue"
    );
    assert_eq!(index_paths(&catalog, "drive"), ["a/x.txt", "b/y.txt"]);
}

#[test]
fn browse_freshness_is_a_noop_until_enabled_then_uses_the_same_safe_path() {
    let dir = TempDir::new("lifecycle-browse");
    let mut catalog = Catalog::open(dir.path()).expect("open");
    catalog.register_account("drive").expect("register");
    assert_eq!(
        Catalog::upsert_directory(dir.path(), "drive", "", &[file("root.txt")], 1_700_000_100)
            .expect("record disabled"),
        DirectoryUpsert::Skipped(UpsertSkip::NotOptedIn)
    );
    assert_eq!(catalog.index_stats().expect("stats").entries, 0);

    enable_account(&mut catalog, "drive");
    assert_eq!(
        Catalog::upsert_directory(dir.path(), "drive", "", &[file("root.txt")], 1_700_000_100)
            .expect("record enabled"),
        DirectoryUpsert::Applied {
            upserted: 1,
            removed: 0
        }
    );
    assert_eq!(
        Catalog::upsert_directory(dir.path(), "drive", "a", &[file("a/x.txt")], 1_700_000_200)
            .expect("record subdir"),
        DirectoryUpsert::Applied {
            upserted: 1,
            removed: 0
        }
    );
    assert_eq!(index_paths(&catalog, "drive"), ["a/x.txt", "root.txt"]);
    let account = catalog.account("drive").expect("account");
    assert_eq!(account.entry_count, 2, "browse upserts update the snapshot");
    assert_eq!(
        account.status,
        AccountStatus::Never,
        "a browse upsert never turns into a completed scan"
    );
    let response = catalog.search("root", &Default::default()).expect("search");
    assert!(
        response.stale,
        "rows exist but no completed scan does, so the index is stale"
    );
    assert!(!response.partial, "a never-scanned account is not partial");

    assert_eq!(
        Catalog::upsert_directory(dir.path(), "drive", "a", &[], 1_700_000_300)
            .expect("record empty"),
        DirectoryUpsert::Applied {
            upserted: 0,
            removed: 1
        }
    );
    assert_eq!(index_paths(&catalog, "drive"), ["root.txt"]);
    assert_eq!(
        catalog.account("drive").expect("account").entry_count,
        1,
        "an empty listing updates the snapshot as well"
    );
}

#[test]
fn disconnect_cleanup_requires_a_successful_missing_probe() {
    let dir = TempDir::new("lifecycle-prune");
    let mut catalog = Catalog::open(dir.path()).expect("open");
    let mut source = FakeSource::new();
    for account in ["present", "gone", "error"] {
        enable_account(&mut catalog, account);
        source.set_files(account, &[&format!("{account}-unique.txt")]);
        scan_default(&mut catalog, &mut source, account);
    }
    source.mark_missing("gone");
    source.fail_probe("error");

    let report = catalog.prune_disconnected(&mut source).expect("prune");
    assert_eq!(report.probed, 3);
    assert_eq!(report.removed, 1);
    assert_eq!(report.kept, 1);
    assert_eq!(report.probe_failed, 1);
    assert!(catalog.account("gone").is_err());
    assert!(catalog.account("present").is_ok());
    assert!(catalog.account("error").is_ok());
    assert!(
        catalog
            .search("gone-unique", &Default::default())
            .unwrap()
            .hits
            .is_empty()
    );
    assert_eq!(
        search_names(&catalog, "present-unique"),
        ["present-unique.txt"]
    );
    assert_eq!(search_names(&catalog, "error-unique"), ["error-unique.txt"]);
}

#[test]
fn prune_makes_no_probe_when_indexing_is_off() {
    let dir = TempDir::new("lifecycle-prune-off");
    let mut catalog = Catalog::open(dir.path()).expect("open");
    let mut source = FakeSource::new();
    let report = catalog.prune_disconnected(&mut source).expect("prune");
    assert_eq!(report.probed, 0);
    assert_eq!(source.probe_calls, 0);
}

#[test]
fn manual_account_removal_is_local_and_idempotent() {
    let dir = TempDir::new("lifecycle-remove");
    let mut catalog = Catalog::open(dir.path()).expect("open");
    let mut source = FakeSource::new();
    for account in ["one", "two"] {
        enable_account(&mut catalog, account);
        source.set_files(account, &[&format!("{account}.txt")]);
        scan_default(&mut catalog, &mut source, account);
    }
    assert!(catalog.remove_account("one").expect("remove"));
    assert!(!catalog.remove_account("one").expect("idempotent"));
    assert!(catalog.account("one").is_err());
    assert_eq!(index_paths(&catalog, "two"), ["two.txt"]);
    assert!(
        catalog
            .search("one.txt", &Default::default())
            .unwrap()
            .hits
            .is_empty()
    );
}

#[test]
fn reports_and_errors_never_contain_names_paths_or_queries() {
    let dir = TempDir::new("lifecycle-privacy");
    let mut catalog = Catalog::open(dir.path()).expect("open");
    enable_account(&mut catalog, "secret-account");
    let mut source = FakeSource::new();
    source.set_files(
        "secret-account",
        &["PRIVATE-SENTINEL-77c1-会议纪要.pdf", "second.txt"],
    );
    let scan_report = scan_default(&mut catalog, &mut source, "secret-account");

    let mut failing = FakeSource::new();
    failing.set_files(
        "secret-account",
        &["PRIVATE-SENTINEL-77c1-new.pdf", "another.txt"],
    );
    failing.fail_scan("secret-account", 1, CatalogErrorKind::Network);
    let failure_report = scan_default(&mut catalog, &mut failing, "secret-account");

    let refresh_report = catalog
        .refresh(
            &mut source,
            RefreshOptions {
                current_directory: Some(("secret-account".to_owned(), "".to_owned())),
                max_directories: 1,
                ..RefreshOptions::default()
            },
            &CancelToken::new(),
        )
        .expect("refresh");
    let prune_report = catalog.prune_disconnected(&mut source).expect("prune");
    let error = catalog
        .scan_account(
            "missing-account",
            &mut source,
            ScanLimits::default(),
            &CancelToken::new(),
        )
        .expect_err("unknown account");

    for text in [
        format!("{scan_report:?}"),
        format!("{failure_report:?}"),
        format!("{refresh_report:?}"),
        format!("{prune_report:?}"),
        error.to_string(),
        format!("{error:?}"),
    ] {
        assert!(!text.contains("PRIVATE-SENTINEL"), "{text}");
        assert!(!text.contains("会议纪要"), "{text}");
        assert!(!text.contains("secret-account"), "{text}");
    }
    assert_eq!(failure_report.error_kind, Some(CatalogErrorKind::Network));
}
