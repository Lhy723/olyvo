#![cfg(unix)]

mod support;

use olyvo_catalog::{
    AccountStatus, CancelToken, Catalog, CatalogErrorKind, RefreshOptions, ScanLimit, ScanLimits,
    ScanStatus, SearchOptions,
};
use std::time::Duration;
use support::{Shim, TempDir, empty_stream, slow_stream, stream_body};

fn enabled_catalog(dir: &TempDir, account: &str) -> Catalog {
    let mut catalog = Catalog::open(dir.path()).expect("open catalog");
    catalog.set_indexing_enabled(true).expect("enable indexing");
    catalog.register_account(account).expect("register account");
    catalog
        .set_account_enabled(account, true)
        .expect("enable account");
    catalog
}

#[test]
fn scan_indexes_streamed_files_and_search_finds_them() {
    let rows = [
        r#"{"Path":"docs/alpha.txt","Name":"alpha.txt","IsDir":false,"Size":10,"MimeType":"text/plain","ModTime":"2024-01-02T03:04:05Z"}"#,
        r#"{"Path":"docs","Name":"docs","IsDir":true,"Size":96}"#,
        r#"{"Path":"docs/会议纪要.pdf","Name":"会议纪要.pdf","IsDir":false,"Size":20}"#,
    ];
    let shim = Shim::new("catalog-scan", &stream_body(&rows, true, 0));
    let dir = TempDir::new("catalog-scan-db");
    let mut catalog = enabled_catalog(&dir, "acct");
    let mut source = shim.source();

    let report = catalog
        .scan_account(
            "acct",
            &mut source,
            ScanLimits::default(),
            &CancelToken::new(),
        )
        .expect("scan succeeds");
    assert_eq!(report.status, ScanStatus::Complete);
    assert_eq!(report.files_indexed, 2);
    assert_eq!(report.skipped_entries, 0);
    assert_eq!(report.deleted_stale_rows, 0);

    let indexed = catalog.indexed_entries("acct").expect("indexed entries");
    assert_eq!(
        indexed
            .iter()
            .map(|entry| entry.path.as_str())
            .collect::<Vec<_>>(),
        ["docs/alpha.txt", "docs/会议纪要.pdf"]
    );
    assert!(indexed.iter().all(|entry| !entry.is_dir));
    assert_eq!(indexed[0].size_bytes, Some(10));
    assert_eq!(indexed[0].modified_at, Some(1_704_164_645));

    let response = catalog
        .search("alpha", &SearchOptions::default())
        .expect("search");
    assert_eq!(response.hits.len(), 1);
    assert_eq!(response.hits[0].path, "docs/alpha.txt");
    assert!(!response.partial);
    assert!(!response.stale);

    let account = catalog.account("acct").expect("account");
    assert_eq!(account.status, AccountStatus::Complete);
    assert_eq!(account.entry_count, 2);
}

#[test]
fn empty_stream_is_a_complete_empty_scan() {
    let shim = Shim::new("catalog-empty", &empty_stream());
    let dir = TempDir::new("catalog-empty-db");
    let mut catalog = enabled_catalog(&dir, "acct");
    let mut source = shim.source();
    let report = catalog
        .scan_account(
            "acct",
            &mut source,
            ScanLimits::default(),
            &CancelToken::new(),
        )
        .expect("scan succeeds");
    assert_eq!(report.status, ScanStatus::Complete);
    assert_eq!(report.files_indexed, 0);
    assert!(catalog.indexed_entries("acct").unwrap().is_empty());
}

#[test]
fn catalog_limit_marks_partial_and_stops_the_stream() {
    let shim = Shim::new("catalog-limit", &slow_stream(1_000));
    let dir = TempDir::new("catalog-limit-db");
    let mut catalog = enabled_catalog(&dir, "acct");
    let mut source = shim.source();
    let started = std::time::Instant::now();
    let report = catalog
        .scan_account(
            "acct",
            &mut source,
            ScanLimits {
                max_entries: 3,
                ..ScanLimits::default()
            },
            &CancelToken::new(),
        )
        .expect("scan returns a report");
    assert_eq!(report.status, ScanStatus::Partial);
    assert_eq!(report.limit_hit, Some(ScanLimit::Entries));
    assert_eq!(report.entries_seen, 3);
    assert_eq!(report.files_indexed, 3);
    // The property is "the limit stops the 1,000-row stream early", not "this
    // machine spawns a shell in under two seconds". `entries_seen == 3` proves
    // the stop; these two bounds only have to be far below the shim's own
    // runtime, so a loaded CI box cannot turn them into a false failure. The
    // strict 1 s cancel budget lives in `crates/rclone-adapter/tests/cancel_latency.rs`.
    assert!(started.elapsed() < Duration::from_secs(10));
    assert!(
        shim.wait_until_dead(Duration::from_secs(10)),
        "a catalog limit must stop and reap the adapter child"
    );
    let account = catalog.account("acct").unwrap();
    assert_eq!(account.status, AccountStatus::Partial);
    assert_eq!(account.entry_count, 3);
}

#[test]
fn catalog_cancel_preserves_partial_rows_and_reaps_the_child() {
    let shim = Shim::new("catalog-cancel", &slow_stream(1_000));
    let dir = TempDir::new("catalog-cancel-db");
    let mut catalog = enabled_catalog(&dir, "acct");
    let mut source = shim.source();
    let cancel = CancelToken::new();
    let cancel_from_thread = cancel.clone();
    let pid_path = shim.pid_path().to_path_buf();
    let trigger = std::thread::spawn(move || {
        let deadline = std::time::Instant::now() + Duration::from_secs(2);
        while !pid_path.exists() && std::time::Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(5));
        }
        std::thread::sleep(Duration::from_millis(100));
        cancel_from_thread.cancel();
    });
    let report = catalog
        .scan_account("acct", &mut source, ScanLimits::default(), &cancel)
        .expect("a cancelled scan is still a report");
    trigger.join().unwrap();
    assert_eq!(report.status, ScanStatus::Cancelled);
    assert!(!catalog.indexed_entries("acct").unwrap().is_empty());
    assert_eq!(
        catalog.account("acct").unwrap().status,
        AccountStatus::Cancelled
    );
    // Same reasoning: the scan already returned `Cancelled`; this only checks
    // the child is gone, not how fast this host is.
    assert!(shim.wait_until_dead(Duration::from_secs(10)));
}

#[test]
fn failed_stream_deletes_nothing_from_the_previous_generation() {
    let good = Shim::new(
        "catalog-good",
        &stream_body(
            &[r#"{"Path":"keep.txt","Name":"keep.txt","IsDir":false,"Size":1}"#],
            true,
            0,
        ),
    );
    let dir = TempDir::new("catalog-failed-scan-db");
    let mut catalog = enabled_catalog(&dir, "acct");
    let mut source = good.source();
    let first = catalog
        .scan_account(
            "acct",
            &mut source,
            ScanLimits::default(),
            &CancelToken::new(),
        )
        .unwrap();
    assert_eq!(first.status, ScanStatus::Complete);

    let bad = Shim::new(
        "catalog-bad",
        &stream_body(&[r#"{"Path":"keep.txt","Name":"keep.txt"}"#], true, 0),
    );
    let mut source = bad.source();
    let second = catalog
        .scan_account(
            "acct",
            &mut source,
            ScanLimits::default(),
            &CancelToken::new(),
        )
        .unwrap();
    assert_eq!(second.status, ScanStatus::Error);
    assert_eq!(second.error_kind, Some(CatalogErrorKind::InvalidResponse));
    assert_eq!(second.deleted_stale_rows, 0);
    let indexed = catalog.indexed_entries("acct").unwrap();
    assert_eq!(indexed.len(), 1);
    assert_eq!(indexed[0].path, "keep.txt");
}

#[test]
fn refresh_uses_the_max_depth_listing_and_keeps_unchanged_rows() {
    let body = r#"case "$2" in
  -R)
    printf '[\n{"Path":"dir/a.txt","Name":"a.txt","IsDir":false,"Size":5}\n]\n'
    exit 0
    ;;
  --max-depth)
    printf '[\n{"Name":"a.txt","IsDir":false,"Size":5},{"Name":"newdir","IsDir":true,"Size":96}\n]\n'
    exit 0
    ;;
esac
exit 2
"#;
    let shim = Shim::new("catalog-refresh", body);
    let dir = TempDir::new("catalog-refresh-db");
    let mut catalog = enabled_catalog(&dir, "acct");
    let mut source = shim.source();
    let scan = catalog
        .scan_account(
            "acct",
            &mut source,
            ScanLimits::default(),
            &CancelToken::new(),
        )
        .unwrap();
    assert_eq!(scan.status, ScanStatus::Complete);

    let report = catalog
        .refresh(
            &mut source,
            RefreshOptions {
                account: Some("acct".to_owned()),
                current_directory: Some(("acct".to_owned(), "dir".to_owned())),
                max_directories: 1,
                ..RefreshOptions::default()
            },
            &CancelToken::new(),
        )
        .unwrap();
    assert_eq!(report.directories_selected, 1);
    assert_eq!(report.directories_refreshed, 1);
    assert_eq!(report.directories_failed, 0);
    assert_eq!(report.entries_upserted, 1);
    assert_eq!(shim.args(), vec!["lsjson", "--max-depth", "1", "acct:dir"]);
    let indexed = catalog.indexed_entries("acct").unwrap();
    assert_eq!(indexed.len(), 1);
    assert_eq!(indexed[0].path, "dir/a.txt");
}

#[test]
fn refresh_failure_keeps_rows_and_records_a_typed_error() {
    let body = r#"case "$2" in
  -R)
    printf '[\n{"Path":"dir/a.txt","Name":"a.txt","IsDir":false,"Size":5}\n]\n'
    exit 0
    ;;
  --max-depth)
    exit 7
    ;;
esac
exit 2
"#;
    let shim = Shim::new("catalog-refresh-fail", body);
    let dir = TempDir::new("catalog-refresh-fail-db");
    let mut catalog = enabled_catalog(&dir, "acct");
    let mut source = shim.source();
    catalog
        .scan_account(
            "acct",
            &mut source,
            ScanLimits::default(),
            &CancelToken::new(),
        )
        .unwrap();
    let report = catalog
        .refresh(
            &mut source,
            RefreshOptions {
                account: Some("acct".to_owned()),
                current_directory: Some(("acct".to_owned(), "dir".to_owned())),
                max_directories: 1,
                ..RefreshOptions::default()
            },
            &CancelToken::new(),
        )
        .unwrap();
    assert_eq!(report.directories_failed, 1);
    assert_eq!(report.entries_removed, 0);
    assert_eq!(report.failed_kinds, vec![CatalogErrorKind::Network]);
    assert_eq!(catalog.indexed_entries("acct").unwrap().len(), 1);
}

#[test]
fn prune_removes_rows_only_after_a_confirmed_missing_probe() {
    let body = r#"case "$2" in
  -R)
    printf '[\n{"Path":"a.txt","Name":"a.txt","IsDir":false,"Size":1}\n]\n'
    exit 0
    ;;
  --max-depth)
    exit 3
    ;;
esac
exit 2
"#;
    let shim = Shim::new("catalog-prune-missing", body);
    let dir = TempDir::new("catalog-prune-missing-db");
    let mut catalog = enabled_catalog(&dir, "acct");
    let mut source = shim.source();
    catalog
        .scan_account(
            "acct",
            &mut source,
            ScanLimits::default(),
            &CancelToken::new(),
        )
        .unwrap();
    let report = catalog.prune_disconnected(&mut source).unwrap();
    assert_eq!(report.probed, 1);
    assert_eq!(report.removed, 1);
    assert_eq!(report.probe_failed, 0);
    assert!(catalog.accounts().unwrap().is_empty());
    assert_eq!(
        catalog.indexed_entries("acct").unwrap_err().kind(),
        CatalogErrorKind::AccountNotFound
    );
}

#[test]
fn prune_keeps_rows_when_the_probe_itself_fails() {
    let body = r#"case "$2" in
  -R)
    printf '[\n{"Path":"a.txt","Name":"a.txt","IsDir":false,"Size":1}\n]\n'
    exit 0
    ;;
  --max-depth)
    exit 7
    ;;
esac
exit 2
"#;
    let shim = Shim::new("catalog-prune-failed", body);
    let dir = TempDir::new("catalog-prune-failed-db");
    let mut catalog = enabled_catalog(&dir, "acct");
    let mut source = shim.source();
    catalog
        .scan_account(
            "acct",
            &mut source,
            ScanLimits::default(),
            &CancelToken::new(),
        )
        .unwrap();
    let report = catalog.prune_disconnected(&mut source).unwrap();
    assert_eq!(report.probed, 1);
    assert_eq!(report.removed, 0);
    assert_eq!(report.probe_failed, 1);
    assert_eq!(catalog.accounts().unwrap().len(), 1);
    assert_eq!(catalog.indexed_entries("acct").unwrap().len(), 1);
}

/// Imported rclone remotes may legally contain spaces, `+`, `@` and non-ASCII
/// characters. The catalog addresses accounts through `CloudPath`, so such a
/// name must index, search and reach the shim as one intact argv token.
#[test]
fn imported_remote_names_with_spaces_plus_at_and_unicode_are_addressable() {
    let account = "user+work@corp 家庭";
    let rows = [
        r#"{"Path":"报告/2026/预算.pdf","Name":"预算.pdf","IsDir":false,"Size":42,"MimeType":"application/pdf","ModTime":"2024-01-02T03:04:05Z"}"#,
    ];
    let shim = Shim::new("catalog-imported-name", &stream_body(&rows, true, 0));
    let dir = TempDir::new("catalog-imported-name-db");
    let mut catalog = enabled_catalog(&dir, account);
    let mut source = shim.source();

    let report = catalog
        .scan_account(
            account,
            &mut source,
            ScanLimits::default(),
            &CancelToken::new(),
        )
        .expect("scan succeeds");
    assert_eq!(report.status, ScanStatus::Complete);
    assert_eq!(report.files_indexed, 1);

    let found = catalog
        .search("预算", &SearchOptions::default())
        .expect("search");
    assert_eq!(found.hits.len(), 1);
    assert_eq!(found.hits[0].account, account);
    assert_eq!(found.hits[0].path, "报告/2026/预算.pdf");

    // `remote:path` must stay a single argv token: no shell, no re-splitting.
    let args = shim.args();
    assert!(
        args.iter().any(|arg| arg == &format!("{account}:")),
        "argv must carry the whole remote name as one token, got {args:?}"
    );
    // The adapter's path resolution agrees with the domain grammar.
    let root = olyvo_domain::CloudPath::root(found.hits[0].account.as_str()).expect("root path");
    assert_eq!(root.as_rclone_arg(), format!("{account}:"));
}

/// A provider can refuse a single subtree (OneDrive's Personal Vault answers
/// `invalidResourceId`) yet still stream every readable row, with rclone then
/// exiting non-zero. That must keep the rows and mark the account `partial`,
/// never `error` and never `complete`.
#[test]
fn non_zero_exit_after_rows_is_partial_and_keeps_them() {
    let rows = [
        r#"{"Path":"docs/a.txt","Name":"a.txt","IsDir":false,"Size":1}"#,
        r#"{"Path":"docs/b.txt","Name":"b.txt","IsDir":false,"Size":2}"#,
        r#"{"Path":"docs/c.txt","Name":"c.txt","IsDir":false,"Size":3}"#,
    ];
    let shim = Shim::new("catalog-partial", &stream_body(&rows, true, 1));
    let dir = TempDir::new("catalog-partial-db");
    let mut catalog = enabled_catalog(&dir, "acct");
    let mut source = shim.source();

    let report = catalog
        .scan_account(
            "acct",
            &mut source,
            ScanLimits::default(),
            &CancelToken::new(),
        )
        .expect("a partial source is a report, not an error");
    assert_eq!(report.status, ScanStatus::Partial);
    assert_eq!(report.error_kind, None);
    assert_eq!(report.limit_hit, None);
    assert_eq!(report.files_indexed, 3);
    assert_eq!(report.deleted_stale_rows, 0);

    assert_eq!(catalog.indexed_entries("acct").unwrap().len(), 3);
    let account = catalog.account("acct").unwrap();
    assert_eq!(account.status, AccountStatus::Partial);
    assert_eq!(account.entry_count, 3);
}
