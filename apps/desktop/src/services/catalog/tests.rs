// Explicit imports only: sibling GPUI modules must not shadow `#[test]`.
use super::{CatalogEvent, CatalogService};
use crate::models::index_model::{IndexAction, IndexFailure, IndexSnapshot};
use olyvo_catalog::{
    AccountStatus, CancelToken, CatalogError, CatalogErrorKind, EntryFlow, ListedEntry,
    ListingSource, ProbeOutcome, RecentFilesResponse, ScanRequest, ScanStatus, SearchResponse,
};
use olyvo_domain::CloudPath;
use std::{
    fs,
    path::PathBuf,
    sync::{
        Arc,
        atomic::{AtomicU64, AtomicUsize, Ordering},
    },
    thread,
    time::{Duration, Instant},
};

#[derive(Clone)]
struct FakeSource {
    files: Arc<Vec<ListedEntry>>,
    calls: Arc<AtomicUsize>,
    row_delay: Duration,
    /// Return this error after visiting `after` rows (0 fails immediately).
    fail_after: Option<(usize, CatalogErrorKind)>,
}

impl FakeSource {
    fn new(files: Vec<ListedEntry>) -> Self {
        Self {
            files: Arc::new(files),
            calls: Arc::new(AtomicUsize::new(0)),
            row_delay: Duration::ZERO,
            fail_after: None,
        }
    }

    fn with_delay(files: Vec<ListedEntry>, row_delay: Duration) -> Self {
        Self {
            files: Arc::new(files),
            calls: Arc::new(AtomicUsize::new(0)),
            row_delay,
            fail_after: None,
        }
    }

    fn failing(files: Vec<ListedEntry>, kind: CatalogErrorKind) -> Self {
        Self::failing_after(files, 0, kind)
    }

    fn failing_after(files: Vec<ListedEntry>, after: usize, kind: CatalogErrorKind) -> Self {
        Self {
            files: Arc::new(files),
            calls: Arc::new(AtomicUsize::new(0)),
            row_delay: Duration::ZERO,
            fail_after: Some((after, kind)),
        }
    }
}

impl ListingSource for FakeSource {
    fn probe_account(&mut self, _account: &str) -> Result<ProbeOutcome, CatalogError> {
        Ok(ProbeOutcome::Present)
    }

    fn list_directory(
        &mut self,
        _account: &str,
        _directory: &str,
    ) -> Result<Vec<ListedEntry>, CatalogError> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        Ok(self.files.as_ref().clone())
    }

    fn scan_recursive(
        &mut self,
        request: &ScanRequest<'_>,
        visit: &mut dyn FnMut(ListedEntry) -> EntryFlow,
    ) -> Result<(), CatalogError> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        let mut visited = 0_usize;
        for entry in self.files.iter() {
            if let Some((after, kind)) = self.fail_after
                && visited >= after
            {
                return Err(CatalogError::new(kind));
            }
            if request.cancel.is_cancelled() {
                return Err(CatalogError::new(CatalogErrorKind::Cancelled));
            }
            if !self.row_delay.is_zero() {
                thread::sleep(self.row_delay);
            }
            visited = visited.saturating_add(1);
            if visit(entry.clone()) == EntryFlow::Stop {
                return Ok(());
            }
        }
        if let Some((after, kind)) = self.fail_after
            && visited >= after
        {
            return Err(CatalogError::new(kind));
        }
        Ok(())
    }
}

struct TempDir(PathBuf);

impl TempDir {
    fn new(tag: &str) -> Self {
        static COUNTER: AtomicU64 = AtomicU64::new(0);
        let unique = COUNTER.fetch_add(1, Ordering::SeqCst);
        let path = std::env::temp_dir().join(format!(
            "olyvo-desktop-catalog-{tag}-{}-{unique}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&path);
        fs::create_dir_all(&path).expect("temp dir");
        Self(path)
    }

    fn path(&self) -> PathBuf {
        self.0.clone()
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn file(path: &str) -> ListedEntry {
    ListedEntry::file(path, Some(10), Some(100))
}

fn wait_for(
    service: &mut CatalogService,
    timeout: Duration,
    predicate: impl Fn(&CatalogEvent) -> bool,
) -> Vec<CatalogEvent> {
    let deadline = Instant::now() + timeout;
    let mut seen = Vec::new();
    while Instant::now() < deadline {
        for event in service.poll() {
            let matched = predicate(&event);
            seen.push(event);
            if matched {
                return seen;
            }
        }
        thread::sleep(Duration::from_millis(5));
    }
    panic!("timed out waiting for a catalog event; seen: {seen:?}");
}

/// Accumulates events until the whole stream satisfies `done`. Used when
/// an operation emits a terminal event and a snapshot in that order.
fn wait_until(
    service: &mut CatalogService,
    timeout: Duration,
    done: impl Fn(&[CatalogEvent]) -> bool,
) -> Vec<CatalogEvent> {
    let deadline = Instant::now() + timeout;
    let mut seen = Vec::new();
    loop {
        seen.extend(service.poll());
        if done(&seen) {
            return seen;
        }
        if Instant::now() >= deadline {
            panic!("timed out waiting for a catalog state; seen: {seen:?}");
        }
        thread::sleep(Duration::from_millis(5));
    }
}

fn last_snapshot(events: &[CatalogEvent]) -> IndexSnapshot {
    events
        .iter()
        .rev()
        .find_map(|event| match event {
            CatalogEvent::Snapshot(snapshot) => Some(snapshot.clone()),
            _ => None,
        })
        .expect("a snapshot event")
}

fn enabled_service(tag: &str, source: FakeSource) -> (TempDir, CatalogService) {
    let dir = TempDir::new(tag);
    let mut service = CatalogService::with_source(Some(dir.path()), Box::new(source));
    service.refresh_status(vec!["drive".to_owned()]);
    wait_for(
        &mut service,
        Duration::from_secs(5),
        |event| matches!(event, CatalogEvent::Snapshot(snapshot) if snapshot.accounts.len() == 1),
    );
    service.set_indexing_enabled(true);
    wait_for(
        &mut service,
        Duration::from_secs(5),
        |event| matches!(event, CatalogEvent::Snapshot(snapshot) if snapshot.enabled),
    );
    (dir, service)
}

#[test]
fn no_listing_or_database_before_opt_in() {
    let dir = TempDir::new("no-opt-in");
    let source = FakeSource::new(vec![file("docs/report.pdf")]);
    let calls = source.calls.clone();
    let mut service = CatalogService::with_source(Some(dir.path()), Box::new(source));

    service.refresh_status(vec!["drive".to_owned()]);
    let events = wait_for(
        &mut service,
        Duration::from_secs(5),
        |event| matches!(event, CatalogEvent::Snapshot(snapshot) if snapshot.accounts.len() == 1),
    );
    let snapshot = last_snapshot(&events);
    assert!(!snapshot.available);
    assert!(!snapshot.enabled);
    assert_eq!(calls.load(Ordering::SeqCst), 0);
    assert!(!dir.path().join(olyvo_catalog::DATABASE_FILE_NAME).exists());

    service.start_scan();
    let events = wait_for(&mut service, Duration::from_secs(5), |event| {
        matches!(
            event,
            CatalogEvent::Failed {
                action: IndexAction::Scan,
                ..
            }
        )
    });
    assert!(events.iter().any(|event| matches!(
        event,
        CatalogEvent::Failed {
            action: IndexAction::Scan,
            failure: IndexFailure::NotOptedIn
        }
    )));
    assert_eq!(calls.load(Ordering::SeqCst), 0);
    assert!(!dir.path().join(olyvo_catalog::DATABASE_FILE_NAME).exists());
    service.shutdown();
}

#[test]
fn enabling_and_scanning_reports_progress_and_writes_rows() {
    let source = FakeSource::new(vec![
        file("docs/report.pdf"),
        file("notes.txt"),
        file("会议纪要.pdf"),
    ]);
    let calls = source.calls.clone();
    let (_dir, mut service) = enabled_service("scan", source);
    service.set_account_enabled("drive".to_owned(), true);
    wait_for(
        &mut service,
        Duration::from_secs(5),
        |event| matches!(event, CatalogEvent::Snapshot(snapshot) if snapshot.accounts.iter().any(|account| account.enabled)),
    );

    service.start_scan();
    let events = wait_until(&mut service, Duration::from_secs(10), |events| {
        events
            .iter()
            .any(|event| matches!(event, CatalogEvent::ScanFinished { .. }))
            && events.iter().any(
                |event| matches!(event, CatalogEvent::Snapshot(snapshot) if snapshot.entries == 3),
            )
    });
    let outcome = events
        .iter()
        .find_map(|event| match event {
            CatalogEvent::ScanFinished { outcome, .. } => Some(*outcome),
            _ => None,
        })
        .expect("scan outcome");
    assert_eq!(outcome.status, ScanStatus::Complete);
    assert_eq!(outcome.entries, 3);
    assert!(!outcome.limit_hit);
    assert!(calls.load(Ordering::SeqCst) >= 1);

    let snapshot = last_snapshot(&events);
    assert!(snapshot.available);
    assert!(snapshot.enabled);
    assert_eq!(snapshot.entries, 3);
    let account = snapshot.account("drive").expect("account row");
    assert_eq!(account.status, AccountStatus::Complete);
    assert_eq!(account.entry_count, 3);
    service.shutdown();
}

#[test]
fn explicit_compaction_prunes_removed_accounts_without_listing_or_losing_active_rows() {
    let source = FakeSource::new(vec![file("docs/keep.txt")]);
    let calls = source.calls.clone();
    let (_dir, mut service) = enabled_service("compact", source);
    service.refresh_status(vec!["drive".to_owned(), "removed".to_owned()]);
    wait_for(
        &mut service,
        Duration::from_secs(5),
        |event| matches!(event, CatalogEvent::Snapshot(snapshot) if snapshot.accounts.len() == 2),
    );
    for remote in ["drive", "removed"] {
        service.set_account_enabled(remote.to_owned(), true);
    }
    wait_for(
        &mut service,
        Duration::from_secs(5),
        |event| matches!(event, CatalogEvent::Snapshot(snapshot) if snapshot.enabled_count() == 2),
    );
    service.start_scan();
    wait_until(&mut service, Duration::from_secs(10), |events| {
        events
            .iter()
            .any(|event| matches!(event, CatalogEvent::ScanFinished { .. }))
            && events.iter().any(
                |event| matches!(event, CatalogEvent::Snapshot(snapshot) if snapshot.entries == 2),
            )
    });
    let calls_after_scan = calls.load(Ordering::SeqCst);

    // The configured set drops `removed`; both commands stay on the one worker.
    service.refresh_status(vec!["drive".to_owned()]);
    service.compact_index(vec!["drive".to_owned()]);
    let events = wait_until(&mut service, Duration::from_secs(10), |events| {
        events
            .iter()
            .any(|event| matches!(event, CatalogEvent::IndexCompacted(_)))
            && events.iter().any(|event| {
                matches!(
                    event,
                    CatalogEvent::Snapshot(snapshot)
                        if snapshot.accounts.len() == 1 && snapshot.entries == 1
                )
            })
    });
    let report = events
        .iter()
        .find_map(|event| match event {
            CatalogEvent::IndexCompacted(report) => Some(*report),
            _ => None,
        })
        .expect("maintenance report");
    assert_eq!(report.pruned_accounts, 1);
    assert!(report.after_bytes <= report.before_bytes);
    let snapshot = last_snapshot(&events);
    let active = snapshot.account("drive").expect("active account survives");
    assert_eq!(active.status, AccountStatus::Complete);
    assert_eq!(active.entry_count, 1);
    assert!(snapshot.account("removed").is_none());
    assert_eq!(
        calls.load(Ordering::SeqCst),
        calls_after_scan,
        "maintenance must never contact a remote"
    );
    service.shutdown();
}

#[test]
fn explicit_compaction_never_creates_a_missing_index() {
    let dir = TempDir::new("compact-missing");
    let source = FakeSource::new(vec![file("never-indexed.txt")]);
    let calls = source.calls.clone();
    let mut service = CatalogService::with_source(Some(dir.path()), Box::new(source));
    service.compact_index(Vec::new());
    let events = wait_for(&mut service, Duration::from_secs(5), |event| {
        matches!(
            event,
            CatalogEvent::Failed {
                action: IndexAction::Compact,
                failure: IndexFailure::NotOptedIn,
            }
        )
    });
    assert!(events.iter().any(|event| matches!(
        event,
        CatalogEvent::Failed {
            action: IndexAction::Compact,
            failure: IndexFailure::NotOptedIn,
        }
    )));
    assert!(!dir.path().join(olyvo_catalog::DATABASE_FILE_NAME).exists());
    assert_eq!(calls.load(Ordering::SeqCst), 0);
    service.shutdown();
}

#[test]
fn targeted_scan_visits_only_requested_enabled_accounts() {
    let source = FakeSource::new(vec![file("docs/report.pdf")]);
    let calls = source.calls.clone();
    let (_dir, mut service) = enabled_service("targeted-scan", source);
    service.refresh_status(vec!["drive".to_owned(), "backup".to_owned()]);
    wait_for(
        &mut service,
        Duration::from_secs(5),
        |event| matches!(event, CatalogEvent::Snapshot(snapshot) if snapshot.accounts.len() == 2),
    );
    for remote in ["drive", "backup"] {
        service.set_account_enabled(remote.to_owned(), true);
    }
    wait_for(
        &mut service,
        Duration::from_secs(5),
        |event| matches!(event, CatalogEvent::Snapshot(snapshot) if snapshot.enabled_count() == 2),
    );

    service.start_scan_for(vec!["drive".to_owned(), "not-enabled".to_owned()]);
    let events = wait_until(&mut service, Duration::from_secs(10), |events| {
        events.iter().any(
            |event| matches!(event, CatalogEvent::ScanFinished { remote, .. } if remote == "drive"),
        ) && events
            .iter()
            .any(|event| matches!(event, CatalogEvent::Snapshot(snapshot) if snapshot.entries == 1))
    });
    assert!(!events.iter().any(|event| {
        matches!(event, CatalogEvent::ScanFinished { remote, .. } if remote == "backup")
    }));
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    let snapshot = last_snapshot(&events);
    assert_eq!(
        snapshot.account("backup").unwrap().status,
        AccountStatus::Never
    );
    service.shutdown();
}

#[test]
fn a_cancelled_scan_is_not_reported_as_complete() {
    let files: Vec<ListedEntry> = (0..80)
        .map(|index| file(&format!("docs/file-{index:03}.txt")))
        .collect();
    let source = FakeSource::with_delay(files, Duration::from_millis(5));
    let (_dir, mut service) = enabled_service("cancel", source);
    service.set_account_enabled("drive".to_owned(), true);
    wait_for(
        &mut service,
        Duration::from_secs(5),
        |event| matches!(event, CatalogEvent::Snapshot(snapshot) if snapshot.accounts.iter().any(|account| account.enabled)),
    );
    service.start_scan();
    wait_for(&mut service, Duration::from_secs(5), |event| {
        matches!(event, CatalogEvent::ScanStarted { .. })
    });
    thread::sleep(Duration::from_millis(40));
    service.cancel_scan();
    let events = wait_until(&mut service, Duration::from_secs(10), |events| {
        events
            .iter()
            .any(|event| matches!(event, CatalogEvent::ScanFinished { .. }))
            && events.iter().any(|event| {
                matches!(
                    event,
                    CatalogEvent::Snapshot(snapshot)
                        if snapshot.accounts.iter().any(|account| {
                            account.status == AccountStatus::Cancelled
                        })
                )
            })
    });
    let outcome = events
        .iter()
        .find_map(|event| match event {
            CatalogEvent::ScanFinished { outcome, .. } => Some(*outcome),
            _ => None,
        })
        .expect("scan outcome");
    assert_eq!(outcome.status, ScanStatus::Cancelled);
    assert!(!outcome.is_complete());
    let snapshot = last_snapshot(&events);
    let account = snapshot.account("drive").expect("account row");
    assert_eq!(account.status, AccountStatus::Cancelled);
    // A cancelled first scan keeps the rows it already wrote and never
    // calls them complete.
    assert!(snapshot.entries < 80);
    service.shutdown();
}

#[test]
fn search_uses_the_index_and_never_lists_a_remote() {
    let source = FakeSource::new(vec![file("docs/report.pdf"), file("notes.txt")]);
    let calls = source.calls.clone();
    let (_dir, mut service) = enabled_service("search", source);
    service.set_account_enabled("drive".to_owned(), true);
    wait_for(
        &mut service,
        Duration::from_secs(5),
        |event| matches!(event, CatalogEvent::Snapshot(snapshot) if snapshot.accounts.iter().any(|account| account.enabled)),
    );
    service.start_scan();
    wait_for(&mut service, Duration::from_secs(10), |event| {
        matches!(event, CatalogEvent::ScanFinished { .. })
    });
    let calls_after_scan = calls.load(Ordering::SeqCst);

    service.search(7, "report".to_owned(), CancelToken::new());
    let events = wait_for(&mut service, Duration::from_secs(5), |event| {
        matches!(event, CatalogEvent::SearchFinished { request: 7, .. })
    });
    let response = events
        .iter()
        .find_map(|event| match event {
            CatalogEvent::SearchFinished {
                request: 7,
                result: Ok(response),
            } => Some(response.clone()),
            _ => None,
        })
        .expect("search response");
    assert_eq!(response.hits.len(), 1);
    assert_eq!(response.hits[0].name, "report.pdf");
    assert_eq!(response.hits[0].path, "docs/report.pdf");
    assert_eq!(
        calls.load(Ordering::SeqCst),
        calls_after_scan,
        "a search must never list a remote"
    );
    service.shutdown();
}

#[test]
fn a_disabled_index_refuses_to_search() {
    let source = FakeSource::new(vec![file("docs/report.pdf")]);
    let (_dir, mut service) = enabled_service("search-off", source);
    service.set_account_enabled("drive".to_owned(), true);
    wait_for(
        &mut service,
        Duration::from_secs(5),
        |event| matches!(event, CatalogEvent::Snapshot(snapshot) if snapshot.accounts.iter().any(|account| account.enabled)),
    );
    service.start_scan();
    wait_for(&mut service, Duration::from_secs(10), |event| {
        matches!(event, CatalogEvent::ScanFinished { .. })
    });
    service.set_indexing_enabled(false);
    wait_for(
        &mut service,
        Duration::from_secs(5),
        |event| matches!(event, CatalogEvent::Snapshot(snapshot) if !snapshot.enabled),
    );
    service.search(9, "report".to_owned(), CancelToken::new());
    let events = wait_for(&mut service, Duration::from_secs(5), |event| {
        matches!(event, CatalogEvent::SearchFinished { request: 9, .. })
    });
    assert!(events.iter().any(|event| matches!(
        event,
        CatalogEvent::SearchFinished {
            request: 9,
            result: Err(IndexFailure::NotOptedIn)
        }
    )));
    service.shutdown();
}

#[test]
fn recent_reads_the_index_and_never_lists_a_remote() {
    let source = FakeSource::new(vec![file("docs/report.pdf"), file("notes.txt")]);
    let calls = source.calls.clone();
    let (_dir, mut service) = enabled_service("recent", source);
    service.set_account_enabled("drive".to_owned(), true);
    wait_for(
        &mut service,
        Duration::from_secs(5),
        |event| matches!(event, CatalogEvent::Snapshot(snapshot) if snapshot.accounts.iter().any(|account| account.enabled)),
    );
    service.start_scan();
    wait_for(&mut service, Duration::from_secs(10), |event| {
        matches!(event, CatalogEvent::ScanFinished { .. })
    });
    let calls_after_scan = calls.load(Ordering::SeqCst);

    service.recent(11, 20, CancelToken::new());
    let events = wait_for(&mut service, Duration::from_secs(5), |event| {
        matches!(event, CatalogEvent::RecentFinished { request: 11, .. })
    });
    let response = events
        .iter()
        .find_map(|event| match event {
            CatalogEvent::RecentFinished {
                request: 11,
                result: Ok(response),
            } => Some(response.clone()),
            _ => None,
        })
        .expect("recent response");
    assert_eq!(response.files.len(), 2);
    assert_eq!(calls.load(Ordering::SeqCst), calls_after_scan);
    service.shutdown();
}

#[test]
fn recent_requires_opt_in_and_reports_empty_without_fake_rows() {
    let dir = TempDir::new("recent-off");
    let source = FakeSource::new(vec![file("docs/report.pdf")]);
    let calls = source.calls.clone();
    let mut service = CatalogService::with_source(Some(dir.path()), Box::new(source));
    service.recent(1, 20, CancelToken::new());
    let events = wait_for(&mut service, Duration::from_secs(5), |event| {
        matches!(event, CatalogEvent::RecentFinished { request: 1, .. })
    });
    assert!(events.iter().any(|event| matches!(
        event,
        CatalogEvent::RecentFinished {
            request: 1,
            result: Err(IndexFailure::NotOptedIn)
        }
    )));
    assert_eq!(calls.load(Ordering::SeqCst), 0);
    assert!(!dir.path().join(olyvo_catalog::DATABASE_FILE_NAME).exists());
    service.shutdown();

    let (_dir, mut service) = enabled_service("recent-empty", FakeSource::new(Vec::new()));
    service.recent(2, 20, CancelToken::new());
    let events = wait_for(&mut service, Duration::from_secs(5), |event| {
        matches!(event, CatalogEvent::RecentFinished { request: 2, .. })
    });
    let empty_response = events.iter().any(|event| match event {
        CatalogEvent::RecentFinished {
            request: 2,
            result: Ok(response),
        } => response.files.is_empty(),
        _ => false,
    });
    assert!(empty_response);
    service.shutdown();
}

#[test]
fn a_disabled_index_refuses_recent_and_a_cancelled_request_is_dropped() {
    let source = FakeSource::new(vec![file("docs/report.pdf")]);
    let (_dir, mut service) = enabled_service("recent-off-after-scan", source);
    service.set_account_enabled("drive".to_owned(), true);
    wait_for(
        &mut service,
        Duration::from_secs(5),
        |event| matches!(event, CatalogEvent::Snapshot(snapshot) if snapshot.accounts.iter().any(|account| account.enabled)),
    );
    service.start_scan();
    wait_for(&mut service, Duration::from_secs(10), |event| {
        matches!(event, CatalogEvent::ScanFinished { .. })
    });
    service.set_indexing_enabled(false);
    wait_for(
        &mut service,
        Duration::from_secs(5),
        |event| matches!(event, CatalogEvent::Snapshot(snapshot) if !snapshot.enabled),
    );

    let cancel = CancelToken::new();
    cancel.cancel();
    service.recent(9, 20, cancel);
    // Cancelled commands emit no event; a fresh request still reports the
    // typed gate failure.
    service.recent(10, 20, CancelToken::new());
    let events = wait_for(&mut service, Duration::from_secs(5), |event| {
        matches!(event, CatalogEvent::RecentFinished { request: 10, .. })
    });
    assert!(events.iter().any(|event| matches!(
        event,
        CatalogEvent::RecentFinished {
            request: 10,
            result: Err(IndexFailure::NotOptedIn)
        }
    )));
    assert!(
        events
            .iter()
            .all(|event| !matches!(event, CatalogEvent::RecentFinished { request: 9, .. }))
    );
    service.shutdown();
}

#[test]
fn recent_events_never_expose_paths_or_account_names() {
    let event = CatalogEvent::RecentFinished {
        request: 1,
        result: Ok(RecentFilesResponse {
            files: vec![olyvo_catalog::RecentFile {
                account: "PRIVATE-ACCOUNT-SENTINEL".to_owned(),
                path: "PRIVATE/PATH-SENTINEL/会议纪要.pdf".to_owned(),
                is_dir: false,
                size_bytes: Some(1),
                modified_at: None,
                indexed_at: 1,
            }],
            truncated: false,
            partial: false,
            stale: false,
        }),
    };
    let debug = format!("{event:?}");
    assert!(!debug.contains("PRIVATE-ACCOUNT-SENTINEL"));
    assert!(!debug.contains("PRIVATE/PATH-SENTINEL"));
    assert!(!debug.contains("会议纪要"));
    assert!(debug.contains("files"));
}

#[test]
fn clear_removes_rows_and_turns_indexing_off() {
    let source = FakeSource::new(vec![file("docs/report.pdf")]);
    let (_dir, mut service) = enabled_service("clear", source);
    service.set_account_enabled("drive".to_owned(), true);
    wait_for(
        &mut service,
        Duration::from_secs(5),
        |event| matches!(event, CatalogEvent::Snapshot(snapshot) if snapshot.accounts.iter().any(|account| account.enabled)),
    );
    service.start_scan();
    wait_for(&mut service, Duration::from_secs(10), |event| {
        matches!(event, CatalogEvent::ScanFinished { .. })
    });

    service.clear_index();
    let events = wait_until(&mut service, Duration::from_secs(5), |events| {
        events
            .iter()
            .any(|event| matches!(event, CatalogEvent::IndexCleared))
            && events.iter().any(|event| {
                matches!(
                    event,
                    CatalogEvent::Snapshot(snapshot)
                        if snapshot.available && !snapshot.enabled && snapshot.entries == 0
                )
            })
    });
    let snapshot = last_snapshot(&events);
    assert!(snapshot.available);
    assert!(!snapshot.enabled);
    assert_eq!(snapshot.entries, 0);
    assert_eq!(snapshot.accounts.len(), 1);
    assert_eq!(snapshot.accounts[0].entry_count, 0);
    assert_eq!(snapshot.accounts[0].status, AccountStatus::Never);

    // A second clear is idempotent and still reports success.
    service.clear_index();
    wait_for(&mut service, Duration::from_secs(5), |event| {
        matches!(event, CatalogEvent::IndexCleared)
    });
    service.shutdown();
}

/// Opt in and enable the `drive` account, so `start_scan` has work to do.
fn scan_ready_service(tag: &str, source: FakeSource) -> (TempDir, CatalogService) {
    let (dir, mut service) = enabled_service(tag, source);
    service.set_account_enabled("drive".to_owned(), true);
    wait_for(&mut service, Duration::from_secs(5), |event| {
        matches!(
            event,
            CatalogEvent::Snapshot(snapshot)
                if snapshot.accounts.iter().any(|account| account.enabled)
        )
    });
    (dir, service)
}

#[test]
fn search_and_recent_answer_while_a_scan_is_running() {
    // ~3 s of listing work: long enough that any shared-handle design
    // would make the queries wait for the scanner to finish.
    let files: Vec<ListedEntry> = (0..120)
        .map(|index| file(&format!("docs/f{index:03}.pdf")))
        .collect();
    let source = FakeSource::with_delay(files, Duration::from_millis(25));
    let (_dir, mut service) = scan_ready_service("query-during-scan", source);

    service.start_scan();
    wait_for(&mut service, Duration::from_secs(5), |event| {
        matches!(event, CatalogEvent::ScanStarted { .. })
    });

    let started = Instant::now();
    service.search(71, "f001".to_owned(), CancelToken::new());
    service.recent(72, 10, CancelToken::new());
    let mut saw_search = false;
    let mut saw_recent = false;
    while !(saw_search && saw_recent) {
        for event in service.poll() {
            match &event {
                CatalogEvent::SearchFinished { request: 71, .. } => saw_search = true,
                CatalogEvent::RecentFinished { request: 72, .. } => saw_recent = true,
                // The scanner must still be mid-run; a `ScanFinished` here
                // would make this test prove nothing.
                CatalogEvent::ScanFinished { .. } => {
                    panic!("the scan finished before the queries returned")
                }
                _ => {}
            }
        }
        assert!(
            started.elapsed() < Duration::from_millis(100),
            "search/recent must answer during a scan in < 100 ms (took {:?})",
            started.elapsed()
        );
        thread::sleep(Duration::from_millis(1));
    }

    // Drain the scan so the worker is idle before shutdown.
    service.cancel_scan();
    wait_for(&mut service, Duration::from_secs(10), |event| {
        matches!(event, CatalogEvent::ScanFinished { .. })
    });
    service.shutdown();
}

#[test]
fn cancel_then_clear_during_a_scan_deletes_the_old_index_without_handle_conflicts() {
    let files: Vec<ListedEntry> = (0..400)
        .map(|index| file(&format!("docs/f{index:03}.pdf")))
        .collect();
    let source = FakeSource::with_delay(files, Duration::from_millis(10));
    let (dir, mut service) = scan_ready_service("clear-during-scan", source);

    service.start_scan();
    wait_for(&mut service, Duration::from_secs(5), |event| {
        matches!(event, CatalogEvent::ScanStarted { .. })
    });

    // Query snapshots are open/closed on the reader thread; clearing must
    // wait for them instead of unlink()ing files under a live handle.
    service.search(81, "f001".to_owned(), CancelToken::new());
    service.recent(82, 10, CancelToken::new());
    service.cancel_scan();
    service.clear_index();

    let events = wait_until(&mut service, Duration::from_secs(15), |events| {
        let cleared = events
            .iter()
            .any(|event| matches!(event, CatalogEvent::IndexCleared));
        let scan_done = events
            .iter()
            .any(|event| matches!(event, CatalogEvent::ScanFinished { .. }));
        cleared && scan_done
    });
    assert!(
        !events.iter().any(|event| matches!(
            event,
            CatalogEvent::Failed {
                action: IndexAction::Clear,
                ..
            }
        )),
        "clear must not report a file-handle failure: {events:?}"
    );
    assert!(
        events.iter().any(|event| matches!(
            event,
            CatalogEvent::ScanFinished { outcome, .. } if outcome.status == ScanStatus::Cancelled
        )),
        "the running scan must end as cancelled: {events:?}"
    );

    // The old index is physically gone: the recreated database is empty,
    // the opt-in is off and no rollback journal survived.
    let status = olyvo_catalog::Catalog::read_status(dir.path()).expect("fresh catalog status");
    assert_eq!(status.entries, 0);
    assert_eq!(status.accounts, 0);
    assert!(!status.indexing_enabled);
    assert!(!dir.path().join("catalog.sqlite3-journal").exists());
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        for name in [
            "catalog.sqlite3",
            "catalog.sqlite3-wal",
            "catalog.sqlite3-shm",
        ] {
            let path = dir.path().join(name);
            if path.exists() {
                let mode = fs::metadata(&path)
                    .expect("sidecar metadata")
                    .permissions()
                    .mode();
                assert_eq!(mode & 0o777, 0o600, "{name} must stay private");
            }
        }
    }
    service.shutdown();
}

#[test]
fn service_events_never_expose_search_text_or_paths() {
    let response = SearchResponse {
        hits: vec![olyvo_catalog::SearchHit {
            entry_id: 1,
            account_id: 1,
            account: "drive".to_owned(),
            path: "Secret/会议纪要.pdf".to_owned(),
            name: "会议纪要.pdf".to_owned(),
            is_dir: false,
            size_bytes: Some(1),
            modified_at: None,
            indexed_at: 1,
            tier: olyvo_catalog::RankTier::Prefix,
        }],
        truncated: false,
        fallback_used: false,
        cancelled: false,
        partial: false,
        stale: false,
    };
    let event = CatalogEvent::SearchFinished {
        request: 1,
        result: Ok(response),
    };
    let debug = format!("{event:?}");
    assert!(!debug.contains("会议纪要"));
    assert!(!debug.contains("Secret"));
    assert!(debug.contains("hits"));
}

#[test]
fn a_scan_failure_keeps_an_actionable_reason() {
    let source = FakeSource::failing(vec![file("docs/report.pdf")], CatalogErrorKind::Network);
    let (_dir, mut service) = enabled_service("scan-failure", source);
    service.set_account_enabled("drive".to_owned(), true);
    wait_for(
        &mut service,
        Duration::from_secs(5),
        |event| matches!(event, CatalogEvent::Snapshot(snapshot) if snapshot.accounts.iter().any(|account| account.enabled)),
    );
    service.start_scan();
    let events = wait_until(&mut service, Duration::from_secs(10), |events| {
        events
            .iter()
            .any(|event| matches!(event, CatalogEvent::ScanFinished { .. }))
            && events.iter().any(|event| {
                matches!(
                    event,
                    CatalogEvent::Snapshot(snapshot)
                        if snapshot
                            .accounts
                            .iter()
                            .any(|account| account.status == AccountStatus::Error)
                )
            })
    });
    let outcome = events
        .iter()
        .find_map(|event| match event {
            CatalogEvent::ScanFinished { outcome, .. } => Some(*outcome),
            _ => None,
        })
        .expect("scan outcome");
    assert_eq!(outcome.status, ScanStatus::Error);
    assert_eq!(outcome.failure, Some(IndexFailure::Network));
    assert!(
        outcome
            .failure_message()
            .is_some_and(|message| message.contains("无法访问云盘"))
    );

    let snapshot = last_snapshot(&events);
    let account = snapshot.account("drive").expect("account row");
    assert_eq!(account.status, AccountStatus::Error);
    assert_eq!(account.scan_error, Some(IndexFailure::Network));
    service.shutdown();
}

#[test]
fn a_scan_failure_after_a_flush_keeps_partial_rows_and_says_so() {
    let files: Vec<ListedEntry> = (0..1_001)
        .map(|index| file(&format!("docs/file-{index:04}.txt")))
        .collect();
    let source = FakeSource::failing_after(files, 1_001, CatalogErrorKind::InvalidResponse);
    let (_dir, mut service) = enabled_service("scan-flush-failure", source);
    service.set_account_enabled("drive".to_owned(), true);
    wait_for(
        &mut service,
        Duration::from_secs(5),
        |event| matches!(event, CatalogEvent::Snapshot(snapshot) if snapshot.accounts.iter().any(|account| account.enabled)),
    );
    service.start_scan();
    let events = wait_until(&mut service, Duration::from_secs(10), |events| {
        events
            .iter()
            .any(|event| matches!(event, CatalogEvent::ScanFinished { .. }))
            && events.iter().any(|event| {
                matches!(
                    event,
                    CatalogEvent::Snapshot(snapshot)
                        if snapshot
                            .accounts
                            .iter()
                            .any(|account| account.status == AccountStatus::Error)
                )
            })
    });
    let outcome = events
        .iter()
        .find_map(|event| match event {
            CatalogEvent::ScanFinished { outcome, .. } => Some(*outcome),
            _ => None,
        })
        .expect("scan outcome");
    assert_eq!(outcome.status, ScanStatus::Error);
    assert_eq!(outcome.failure, Some(IndexFailure::InvalidResponse));
    let message = outcome.failure_message().expect("a failure message");
    assert!(message.contains("部分索引仍保留"), "{message}");
    assert!(!message.contains("没有写入"), "{message}");

    let snapshot = last_snapshot(&events);
    assert!(
        snapshot.entries >= 1_000,
        "rows flushed before the failure must be retained: {}",
        snapshot.entries
    );
    let account = snapshot.account("drive").expect("account row");
    assert_eq!(account.status, AccountStatus::Error);
    assert!(account.entry_count >= 1_000);
    assert_eq!(account.scan_error, Some(IndexFailure::InvalidResponse));
    let detail = account.detail_label();
    assert!(detail.contains("部分索引仍保留"), "{detail}");
    assert!(!detail.contains("没有写入"), "{detail}");
    service.shutdown();
}

#[test]
fn new_index_modules_never_log_user_data() {
    // Dynamic needles keep this test's own source from containing them.
    let needles = [
        format!("{}ln!", "print"),
        format!("{}ln!", "eprint"),
        format!("{}!", "dbg"),
        format!("{}::info!", "log"),
        format!("{}::warn!", "log"),
        format!("{}::debug!", "log"),
        format!("{}::error!", "log"),
        format!("{}::trace!", "log"),
        format!("{}::", "tracing"),
    ];
    for (name, source) in [
        ("catalog/mod.rs", include_str!("mod.rs")),
        ("catalog/scan_worker.rs", include_str!("scan_worker.rs")),
        ("catalog/query_worker.rs", include_str!("query_worker.rs")),
        ("catalog/tests.rs", include_str!("tests.rs")),
        (
            "search_model.rs",
            include_str!("../../models/search_model.rs"),
        ),
        (
            "index_model.rs",
            include_str!("../../models/index_model.rs"),
        ),
        (
            "views/command_search/mod.rs",
            include_str!("../../views/command_search/mod.rs"),
        ),
        (
            "views/command_search/filters.rs",
            include_str!("../../views/command_search/filters.rs"),
        ),
        (
            "views/command_search/results.rs",
            include_str!("../../views/command_search/results.rs"),
        ),
        (
            "views/command_search/tests.rs",
            include_str!("../../views/command_search/tests.rs"),
        ),
        ("views/recent.rs", include_str!("../../views/recent.rs")),
        ("shell/mod.rs", include_str!("../../shell/mod.rs")),
        ("store/mod.rs", include_str!("../../store/mod.rs")),
        ("store/listing.rs", include_str!("../../store/listing.rs")),
        ("store/config.rs", include_str!("../../store/config.rs")),
        ("store/transfer.rs", include_str!("../../store/transfer.rs")),
        ("store/probes.rs", include_str!("../../store/probes.rs")),
        ("session/mod.rs", include_str!("../../session/mod.rs")),
        ("session/types.rs", include_str!("../../session/types.rs")),
        ("session/pane.rs", include_str!("../../session/pane.rs")),
        (
            "session/commands.rs",
            include_str!("../../session/commands.rs"),
        ),
        (
            "session/reducer.rs",
            include_str!("../../session/reducer.rs"),
        ),
        ("session/tests.rs", include_str!("../../session/tests.rs")),
    ] {
        for needle in &needles {
            assert!(
                !source.contains(needle.as_str()),
                "{name} must not contain log/print output ({needle})"
            );
        }
    }
}

#[test]
fn imported_remote_names_with_spaces_build_addressable_paths() {
    // The adapter accepts legal rclone names with spaces/`+`/`@`/Unicode;
    // `CloudPath` mirrors that grammar so catalog hits stay actionable.
    assert_eq!(
        CloudPath::root("my drive").unwrap().to_string(),
        "my drive:"
    );
    assert_eq!(
        CloudPath::root("user+work@corp")
            .unwrap()
            .join("报告.pdf")
            .unwrap()
            .to_string(),
        "user+work@corp:报告.pdf"
    );
}

fn cloud_file(name: &str) -> olyvo_domain::CloudEntry {
    olyvo_domain::CloudEntry {
        name: name.to_owned(),
        is_dir: false,
        bytes: Some(10),
        mime_type: None,
        modified_at: Some("2023-11-14T22:13:20Z".to_owned()),
    }
}

#[test]
fn a_browse_upsert_reaches_the_index_without_a_scan() {
    let (_dir, mut service) = scan_ready_service("browse-upsert", FakeSource::new(Vec::new()));

    // The account is enabled but has never been scanned: a browse listing
    // is the only thing that ever writes a row here.
    service.upsert_directory(
        "drive".to_owned(),
        "Photos".to_owned(),
        vec![cloud_file("keep.jpg"), cloud_file("removed.jpg")],
        1_700_000_100,
    );
    // A later listing of the same directory no longer contains the file.
    service.upsert_directory(
        "drive".to_owned(),
        "Photos".to_owned(),
        vec![cloud_file("keep.jpg")],
        1_700_000_200,
    );
    // Commands share one channel, so this snapshot can only be emitted
    // after both writes were attempted.
    service.refresh_status(vec!["drive".to_owned()]);
    let events = wait_for(
        &mut service,
        Duration::from_secs(10),
        |event| matches!(event, CatalogEvent::Snapshot(snapshot) if snapshot.entries == 1),
    );
    let snapshot = last_snapshot(&events);
    assert!(snapshot.enabled);
    let account = snapshot.account("drive").expect("account row");
    assert_eq!(
        account.status,
        AccountStatus::Never,
        "a browse upsert is not a scan"
    );
    assert_eq!(account.entry_count, 1);

    service.search(31, "keep".to_owned(), CancelToken::new());
    let events = wait_for(&mut service, Duration::from_secs(5), |event| {
        matches!(event, CatalogEvent::SearchFinished { request: 31, .. })
    });
    let hits = events.iter().find_map(|event| match event {
        CatalogEvent::SearchFinished {
            request: 31,
            result: Ok(response),
        } => Some(response.hits.clone()),
        _ => None,
    });
    let hits = hits.expect("a search response");
    assert_eq!(hits.len(), 1);
    assert_eq!(hits[0].path, "Photos/keep.jpg");

    service.search(32, "removed".to_owned(), CancelToken::new());
    let events = wait_for(&mut service, Duration::from_secs(5), |event| {
        matches!(event, CatalogEvent::SearchFinished { request: 32, .. })
    });
    assert!(events.iter().any(|event| matches!(
        event,
        CatalogEvent::SearchFinished {
            request: 32,
            result: Ok(response)
        } if response.hits.is_empty()
    )));
    service.shutdown();
}

#[test]
fn a_browse_upsert_never_creates_the_database() {
    let dir = TempDir::new("browse-upsert-no-db");
    let mut service =
        CatalogService::with_source(Some(dir.path()), Box::new(FakeSource::new(Vec::new())));
    wait_for(&mut service, Duration::from_secs(5), |event| {
        matches!(event, CatalogEvent::Snapshot(_))
    });

    service.upsert_directory(
        "drive".to_owned(),
        String::new(),
        vec![cloud_file("x.txt")],
        1_700_000_100,
    );
    // Ordered behind the upsert: seeing this snapshot proves the write was
    // already attempted (and refused).
    service.refresh_status(vec!["drive".to_owned()]);
    let events = wait_for(
        &mut service,
        Duration::from_secs(5),
        |event| matches!(event, CatalogEvent::Snapshot(snapshot) if snapshot.accounts.len() == 1),
    );
    assert!(!last_snapshot(&events).available);
    assert!(
        !dir.path().join(olyvo_catalog::DATABASE_FILE_NAME).exists(),
        "a browse write must never create the index"
    );
    service.shutdown();
}

#[test]
fn notifier_signal_wakes_on_catalog_worker_and_query_events() {
    use crate::infra::async_signal::AsyncSignal;
    use std::{
        future::Future,
        pin::Pin,
        task::{Context, Poll, RawWaker, RawWakerVTable, Waker},
    };

    fn noop_waker() -> Waker {
        unsafe fn clone(data: *const ()) -> RawWaker {
            RawWaker::new(data, &VTABLE)
        }
        unsafe fn wake(_data: *const ()) {}
        static VTABLE: RawWakerVTable = RawWakerVTable::new(clone, wake, wake, wake);
        unsafe { Waker::from_raw(RawWaker::new(std::ptr::null(), &VTABLE)) }
    }

    let dir = TempDir::new("notifier-signal");
    let source = FakeSource::new(vec![file("docs/report.pdf")]);
    let mut service = CatalogService::with_source(Some(dir.path()), Box::new(source));
    let (sig_tx, mut sig_rx) = AsyncSignal::pair();
    service.set_notifier(sig_tx);

    let waker = noop_waker();
    let mut cx = Context::from_waker(&waker);

    // Initial status refresh from `spawn` wakes the signal (either live or
    // via pre-attach latching).
    wait_for(&mut service, Duration::from_secs(5), |event| {
        matches!(event, CatalogEvent::Snapshot(_))
    });
    {
        let mut fut = sig_rx.notified();
        assert_eq!(Pin::new(&mut fut).poll(&mut cx), Poll::Ready(()));
    }
    {
        let mut fut = sig_rx.notified();
        assert_eq!(Pin::new(&mut fut).poll(&mut cx), Poll::Pending);
    }

    // Query worker also fires the same notifier.
    service.search(42, "report".to_owned(), CancelToken::new());
    wait_for(&mut service, Duration::from_secs(5), |event| {
        matches!(event, CatalogEvent::SearchFinished { request: 42, .. })
    });
    {
        let mut fut = sig_rx.notified();
        assert_eq!(Pin::new(&mut fut).poll(&mut cx), Poll::Ready(()));
    }
    service.shutdown();
}
