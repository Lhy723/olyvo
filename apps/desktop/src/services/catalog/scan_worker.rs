use super::query_worker::Query;
use super::{CatalogEvent, CatalogService};
use crate::{
    infra::async_signal::{NotifierSlot, NotifySender},
    models::index_model::{
        IndexAccount, IndexAction, IndexFailure, IndexMaintenanceReport, IndexSnapshot,
        ScanOutcome, scan_error_from_token,
    },
};
use olyvo_catalog::{
    AccountStatus, CancelToken, Catalog, CatalogError, CatalogErrorKind, EntryFlow, ListedEntry,
    ListingSource, ProbeOutcome, STALE_ACCOUNT_AGE_SECS, ScanLimits, ScanRequest, ScanStatus,
};
use olyvo_domain::{CloudEntry, now_unix_secs_signed};
use std::{
    path::PathBuf,
    sync::{
        Arc, Mutex,
        atomic::{AtomicU64, Ordering},
        mpsc::{self, Receiver},
    },
    thread,
    time::{Duration, Instant},
};

/// Scan progress is pushed at most this often; a completed row batch supplies
/// the count in between.
const PROGRESS_INTERVAL: Duration = Duration::from_millis(250);

/// Commands the UI sends to the index worker.
pub(super) enum CatalogCommand {
    RefreshStatus {
        remotes: Vec<String>,
    },
    SetKnownRemotes(Vec<String>),
    SetIndexingEnabled {
        enabled: bool,
    },
    SetAccountEnabled {
        remote: String,
        enabled: bool,
    },
    StartScan,
    StartScanFor(Vec<String>),
    ClearIndex,
    CompactIndex {
        active_accounts: Vec<String>,
    },
    /// Apply one successful live browse listing to an existing index (G5 #2).
    /// Fire-and-forget: the worker answers with nothing, not even a failure.
    UpsertDirectory {
        remote: String,
        directory: String,
        entries: Vec<CloudEntry>,
        listed_at: i64,
    },
    // Release the page cache of the idle read-only connection.
    ShrinkMemory,
    Shutdown,
}

/// Cancellation handle shared with the window. The UI can stop a running scan
/// without waiting for the worker to poll its command channel.
#[derive(Default)]
pub(super) struct ScanControl {
    cancel: Mutex<Option<CancelToken>>,
}

impl ScanControl {
    fn begin(&self, token: CancelToken) {
        *self
            .cancel
            .lock()
            .unwrap_or_else(|poison| poison.into_inner()) = Some(token);
    }

    fn finish(&self) {
        *self
            .cancel
            .lock()
            .unwrap_or_else(|poison| poison.into_inner()) = None;
    }

    pub(super) fn cancel(&self) {
        if let Some(token) = self
            .cancel
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .as_ref()
        {
            token.cancel();
        }
    }

    /// Authoritative worker-side scan state. Unlike the rendered index
    /// snapshot, this has no event-delivery lag at the end of a scan.
    pub(super) fn is_scanning(&self) -> bool {
        self.cancel
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .is_some()
    }
}

impl CatalogService {
    pub(super) fn spawn(
        data_dir: Option<PathBuf>,
        source: Box<dyn ListingSource + Send>,
        notifier: NotifierSlot,
    ) -> Self {
        let (commands, command_rx) = mpsc::channel();
        let (raw_event_tx, events) = mpsc::channel();
        let event_tx = NotifySender::with_slot(raw_event_tx, notifier.clone());
        let scan = Arc::new(ScanControl::default());
        let worker_scan = scan.clone();
        let (queries, query_rx) = mpsc::channel();
        let query_events = event_tx.clone();
        let query_dir = data_dir.clone();
        // Clear unlinks the SQLite files. Wait for open snapshots only for
        // that operation; a remote scan never holds this mutex.
        let lifecycle = Arc::new(Mutex::new(()));
        let reader_lock = lifecycle.clone();
        let reader = super::query_worker::spawn(query_dir, query_rx, query_events, reader_lock);
        let worker = thread::Builder::new()
            .name("olyvo-catalog".to_owned())
            .spawn(move || {
                Worker {
                    lifecycle,
                    data_dir,
                    source,
                    catalog: None,
                    known_remotes: Vec::new(),
                    events: event_tx,
                    scan: worker_scan,
                }
                .run(command_rx);
            })
            .expect("failed to spawn the catalog worker");
        let service = Self {
            commands,
            queries,
            reader: Some(reader),
            events,
            notifier,
            scan,
            worker: Some(worker),
        };
        // Read-only: this must not create the database (see the module docs).
        service.refresh_status(Vec::new());
        service
    }
}

impl Drop for CatalogService {
    fn drop(&mut self) {
        self.scan.cancel();
        let _ = self.queries.send(Query::Shutdown);
        let _ = self.commands.send(CatalogCommand::Shutdown);
        // Joining would freeze the closing window behind a remote listing; the
        // adapter kills and reaps its child on cancellation and the process is
        // exiting anyway. Dropping the handle detaches the worker thread.
        if let Some(worker) = self.worker.take() {
            drop(worker);
            drop(self.reader.take());
        }
    }
}

struct Worker {
    lifecycle: Arc<Mutex<()>>,
    data_dir: Option<PathBuf>,
    source: Box<dyn ListingSource + Send>,
    catalog: Option<Catalog>,
    known_remotes: Vec<String>,
    events: NotifySender<CatalogEvent>,
    scan: Arc<ScanControl>,
}

impl Worker {
    fn run(mut self, commands: Receiver<CatalogCommand>) {
        while let Ok(command) = commands.recv() {
            if self.handle(command) {
                break;
            }
        }
    }

    fn handle(&mut self, command: CatalogCommand) -> bool {
        match command {
            CatalogCommand::Shutdown => return true,
            CatalogCommand::RefreshStatus { remotes } => {
                self.known_remotes = remotes;
                self.emit_snapshot();
            }
            CatalogCommand::SetKnownRemotes(remotes) => {
                self.known_remotes = remotes;
            }
            CatalogCommand::SetIndexingEnabled { enabled } => self.set_indexing_enabled(enabled),
            CatalogCommand::SetAccountEnabled { remote, enabled } => {
                self.set_account_enabled(&remote, enabled)
            }
            CatalogCommand::StartScan => self.start_scan(),
            CatalogCommand::StartScanFor(remotes) => self.start_scan_for(Some(remotes)),
            CatalogCommand::ClearIndex => self.clear_index(),
            CatalogCommand::CompactIndex { active_accounts } => {
                self.compact_index(&active_accounts)
            }
            CatalogCommand::UpsertDirectory {
                remote,
                directory,
                entries,
                listed_at,
            } => self.upsert_directory(&remote, &directory, entries, listed_at),
            CatalogCommand::ShrinkMemory => self.shrink_memory(),
        }
        false
    }

    /// Applies one browse listing to the local index. Never creates it, never
    /// reports anything, and never opens the writable handle first: the opt-in
    /// state comes from the read-only path, which reports "no database" without
    /// creating one, so a disabled or not-yet-created index stays that way.
    fn upsert_directory(
        &mut self,
        remote: &str,
        directory: &str,
        entries: Vec<CloudEntry>,
        listed_at: i64,
    ) {
        let Some(data_dir) = self.data_dir.clone() else {
            return;
        };
        match self.index_state_readonly() {
            Ok(Some((true, _))) => {}
            // Off, missing, or unreadable: nothing to keep fresh, and nothing
            // to say about it.
            _ => return,
        }
        // A listing whose every row was unusable must not be applied as an
        // empty directory: that would delete a directory's children instead of
        // doing nothing.
        let raw_rows = entries.len();
        let listed = olyvo_catalog_rclone::listed_children(directory, entries);
        if listed.is_empty() && raw_rows > 0 {
            return;
        }
        let _ = Catalog::upsert_directory(&data_dir, remote, directory, &listed, listed_at);
    }

    /// Runs the shrink pragma on the idle read-only connection, if this worker
    /// has one open. A failure is ignored on purpose: reclaiming memory is a
    /// best-effort idle pass and must never surface a dialog or a log line.
    fn shrink_memory(&self) {
        if let Some(catalog) = &self.catalog {
            let _ = catalog.shrink_memory();
        }
    }

    fn fail(&self, action: IndexAction, failure: IndexFailure) {
        let _ = self.events.send(CatalogEvent::Failed { action, failure });
    }

    fn emit_snapshot(&mut self) {
        let snapshot = self.build_snapshot();
        let _ = self.events.send(CatalogEvent::Snapshot(snapshot));
    }

    /// Opens (and creates) the catalog. Only called for an explicit opt-in,
    /// query over an existing index, or a clear.
    fn ensure_open(&mut self) -> Result<(), IndexFailure> {
        if self.catalog.is_some() {
            return Ok(());
        }
        let Some(data_dir) = self.data_dir.clone() else {
            return Err(IndexFailure::NoDataDir);
        };
        let catalog =
            Catalog::open(data_dir).map_err(|error| IndexFailure::from_kind(error.kind()))?;
        self.catalog = Some(catalog);
        Ok(())
    }

    /// Reads the persisted opt-in without creating, migrating or repairing the
    /// database. `None` means the database does not exist yet.
    fn index_state_readonly(&self) -> Result<Option<(bool, u64)>, IndexFailure> {
        let Some(data_dir) = &self.data_dir else {
            return Err(IndexFailure::NoDataDir);
        };
        match Catalog::read_status(data_dir) {
            Ok(status) => Ok(Some((status.indexing_enabled, status.entries))),
            Err(error) if error.kind() == CatalogErrorKind::Missing => Ok(None),
            Err(error) => Err(IndexFailure::from_kind(error.kind())),
        }
    }

    fn build_snapshot(&mut self) -> IndexSnapshot {
        let (enabled, entries) = match self.index_state_readonly() {
            Err(_) => return IndexSnapshot::default(),
            Ok(None) => return self.snapshot_from_known(false, false, 0),
            Ok(Some((enabled, entries))) => (enabled, entries),
        };
        match self.catalog_rows() {
            Ok((mut accounts, entries, enabled)) => {
                self.merge_known_remotes(&mut accounts);
                IndexSnapshot {
                    available: true,
                    enabled,
                    entries,
                    accounts,
                }
            }
            Err(_) => self.snapshot_from_known(true, enabled, entries),
        }
    }

    fn snapshot_from_known(&self, available: bool, enabled: bool, entries: u64) -> IndexSnapshot {
        let mut accounts: Vec<IndexAccount> = self
            .known_remotes
            .iter()
            .map(|remote| IndexAccount {
                remote: remote.clone(),
                enabled: false,
                status: AccountStatus::Never,
                entry_count: 0,
                stale: false,
                last_scan_finished_at: None,
                scan_error: None,
            })
            .collect();
        accounts.sort_by(|left, right| left.remote.cmp(&right.remote));
        IndexSnapshot {
            available,
            enabled,
            entries,
            accounts,
        }
    }

    fn merge_known_remotes(&self, accounts: &mut Vec<IndexAccount>) {
        for remote in &self.known_remotes {
            if !accounts.iter().any(|account| &account.remote == remote) {
                accounts.push(IndexAccount {
                    remote: remote.clone(),
                    enabled: false,
                    status: AccountStatus::Never,
                    entry_count: 0,
                    stale: false,
                    last_scan_finished_at: None,
                    scan_error: None,
                });
            }
        }
        accounts.sort_by(|left, right| left.remote.cmp(&right.remote));
    }

    fn catalog_rows(&mut self) -> Result<(Vec<IndexAccount>, u64, bool), IndexFailure> {
        self.ensure_open()?;
        let catalog = self.catalog.as_ref().expect("just opened");
        let now = now_unix_secs_signed();
        let accounts = catalog
            .accounts()
            .map_err(|error| IndexFailure::from_kind(error.kind()))?;
        let stats = catalog
            .index_stats()
            .map_err(|error| IndexFailure::from_kind(error.kind()))?;
        let rows = accounts
            .into_iter()
            .map(|account| {
                let stale =
                    account.entry_count > 0 && account.is_stale(now, STALE_ACCOUNT_AGE_SECS);
                IndexAccount {
                    remote: account.remote,
                    enabled: account.enabled,
                    status: account.status,
                    entry_count: account.entry_count.max(0) as u64,
                    stale,
                    last_scan_finished_at: account.last_scan_finished_at,
                    scan_error: account.scan_error.and_then(scan_error_from_token),
                }
            })
            .collect();
        Ok((rows, stats.entries, stats.indexing_enabled))
    }

    fn set_indexing_enabled(&mut self, enabled: bool) {
        if enabled {
            if let Err(failure) = self.ensure_open() {
                self.fail(IndexAction::ToggleIndexing, failure);
                return;
            }
            let remotes = self.known_remotes.clone();
            let result = {
                let catalog = self.catalog.as_mut().expect("opened above");
                catalog.set_indexing_enabled(true).and_then(|()| {
                    for remote in &remotes {
                        catalog.register_account(remote)?;
                    }
                    Ok(())
                })
            };
            if let Err(error) = result {
                self.fail(
                    IndexAction::ToggleIndexing,
                    IndexFailure::from_kind(error.kind()),
                );
            }
            self.emit_snapshot();
            return;
        }

        // Turning indexing off must not create an index.
        match self.index_state_readonly() {
            Err(failure) => self.fail(IndexAction::ToggleIndexing, failure),
            Ok(None) => {}
            Ok(Some(_)) => match self.ensure_open() {
                Err(failure) => self.fail(IndexAction::ToggleIndexing, failure),
                Ok(()) => {
                    let result = self
                        .catalog
                        .as_mut()
                        .expect("opened above")
                        .set_indexing_enabled(false);
                    if let Err(error) = result {
                        self.fail(
                            IndexAction::ToggleIndexing,
                            IndexFailure::from_kind(error.kind()),
                        );
                    }
                }
            },
        }
        self.emit_snapshot();
    }

    fn set_account_enabled(&mut self, remote: &str, enabled: bool) {
        match self.index_state_readonly() {
            Err(failure) => self.fail(IndexAction::ToggleAccount, failure),
            Ok(None) => self.fail(IndexAction::ToggleAccount, IndexFailure::NotOptedIn),
            Ok(Some((false, _))) => self.fail(IndexAction::ToggleAccount, IndexFailure::NotOptedIn),
            Ok(Some((true, _))) => {
                if let Err(failure) = self.ensure_open() {
                    self.fail(IndexAction::ToggleAccount, failure);
                    return;
                }
                let result = {
                    let catalog = self.catalog.as_mut().expect("opened above");
                    catalog
                        .register_account(remote)
                        .and_then(|_| catalog.set_account_enabled(remote, enabled).map(|_| ()))
                };
                if let Err(error) = result {
                    self.fail(
                        IndexAction::ToggleAccount,
                        IndexFailure::from_kind(error.kind()),
                    );
                }
            }
        }
        self.emit_snapshot();
    }

    fn start_scan(&mut self) {
        self.start_scan_for(None);
    }

    fn start_scan_for(&mut self, requested: Option<Vec<String>>) {
        match self.index_state_readonly() {
            Err(failure) => {
                self.fail(IndexAction::Scan, failure);
                return;
            }
            Ok(None) | Ok(Some((false, _))) => {
                self.fail(IndexAction::Scan, IndexFailure::NotOptedIn);
                return;
            }
            Ok(Some((true, _))) => {}
        }
        if let Err(failure) = self.ensure_open() {
            self.fail(IndexAction::Scan, failure);
            return;
        }
        let mut catalog = self.catalog.take().expect("opened above");
        let remotes: Vec<String> = match catalog.accounts() {
            Ok(accounts) => accounts
                .into_iter()
                .filter(|account| {
                    account.enabled
                        && requested
                            .as_ref()
                            .is_none_or(|wanted| wanted.contains(&account.remote))
                })
                .map(|account| account.remote)
                .collect(),
            Err(error) => {
                self.catalog = Some(catalog);
                self.fail(IndexAction::Scan, IndexFailure::from_kind(error.kind()));
                self.emit_snapshot();
                return;
            }
        };
        if remotes.is_empty() {
            self.catalog = Some(catalog);
            self.fail(IndexAction::Scan, IndexFailure::NotOptedIn);
            self.emit_snapshot();
            return;
        }

        let cancel = CancelToken::new();
        self.scan.begin(cancel.clone());
        for remote in remotes {
            if cancel.is_cancelled() {
                break;
            }
            let _ = self.events.send(CatalogEvent::ScanStarted {
                remote: remote.clone(),
            });
            let outcome = {
                let mut progress = ProgressSource {
                    inner: &mut *self.source,
                    events: self.events.clone(),
                    seen: Arc::new(AtomicU64::new(0)),
                    last_sent: Instant::now(),
                };
                match catalog.scan_account(&remote, &mut progress, ScanLimits::default(), &cancel) {
                    Ok(report) => ScanOutcome {
                        status: report.status,
                        entries: report.entries_seen,
                        limit_hit: report.limit_hit.is_some(),
                        failure: report.error_kind.map(IndexFailure::from_kind),
                    },
                    Err(error) => ScanOutcome {
                        status: if error.kind() == CatalogErrorKind::Cancelled {
                            ScanStatus::Cancelled
                        } else {
                            ScanStatus::Error
                        },
                        entries: 0,
                        limit_hit: false,
                        failure: Some(IndexFailure::from_kind(error.kind())),
                    },
                }
            };
            let _ = self
                .events
                .send(CatalogEvent::ScanFinished { remote, outcome });
        }
        self.scan.finish();
        self.catalog = Some(catalog);
        self.emit_snapshot();
    }

    fn compact_index(&mut self, active_accounts: &[String]) {
        if self.scan.is_scanning() {
            self.fail(IndexAction::Compact, IndexFailure::ScanRunning);
            return;
        }
        // Wait for any in-flight query snapshot, then keep the lifecycle lock
        // until VACUUM and its final checkpoint have finished.
        let lifecycle = self.lifecycle.clone();
        let _guard = lifecycle.lock().unwrap_or_else(|e| e.into_inner());
        match self.index_state_readonly() {
            Err(failure) => {
                self.fail(IndexAction::Compact, failure);
                self.emit_snapshot();
                return;
            }
            Ok(None) => {
                self.fail(IndexAction::Compact, IndexFailure::NotOptedIn);
                self.emit_snapshot();
                return;
            }
            Ok(Some(_)) => {}
        }
        if let Err(failure) = self.ensure_open() {
            self.fail(IndexAction::Compact, failure);
            self.emit_snapshot();
            return;
        }
        let result = {
            let catalog = self.catalog.as_mut().expect("opened above");
            catalog
                .prune_removed_accounts(active_accounts)
                .and_then(|pruned_accounts| {
                    catalog
                        .compact_database()
                        .map(|(before_bytes, after_bytes)| IndexMaintenanceReport {
                            pruned_accounts,
                            before_bytes,
                            after_bytes,
                        })
                })
        };
        match result {
            Ok(report) => {
                let _ = self.events.send(CatalogEvent::IndexCompacted(report));
            }
            Err(error) => self.fail(IndexAction::Compact, IndexFailure::from_kind(error.kind())),
        }
        self.emit_snapshot();
    }

    fn clear_index(&mut self) {
        let lifecycle = self.lifecycle.clone();
        let _guard = lifecycle.lock().unwrap_or_else(|e| e.into_inner());
        match self.index_state_readonly() {
            Err(failure) => {
                self.fail(IndexAction::Clear, failure);
                return;
            }
            Ok(None) => {
                self.catalog = None;
                let _ = self.events.send(CatalogEvent::IndexCleared);
                self.emit_snapshot();
                return;
            }
            Ok(Some(_)) => {}
        }
        let taken = self.catalog.take();
        let cleared = match taken {
            Some(catalog) => catalog.clear(),
            None => match self.data_dir.clone() {
                Some(data_dir) => match Catalog::open(data_dir) {
                    Ok(catalog) => catalog.clear(),
                    Err(error) => Err(error),
                },
                None => {
                    self.fail(IndexAction::Clear, IndexFailure::NoDataDir);
                    return;
                }
            },
        };
        match cleared {
            Ok(catalog) => {
                self.catalog = Some(catalog);
                let _ = self.events.send(CatalogEvent::IndexCleared);
            }
            Err(error) => {
                let failure = IndexFailure::from_kind(error.kind());
                // Reopen so the service stays usable; never claim the data is
                // gone when a file could not be deleted.
                self.catalog = self
                    .data_dir
                    .clone()
                    .and_then(|data_dir| Catalog::open(data_dir).ok());
                self.fail(IndexAction::Clear, failure);
            }
        }
        self.emit_snapshot();
    }
}

/// Counts streamed rows and forwards a throttled `ScanProgress` event. The
/// catalog's own scan report remains the authority on entries seen/indexed.
struct ProgressSource<'a> {
    inner: &'a mut dyn ListingSource,
    events: NotifySender<CatalogEvent>,
    seen: Arc<AtomicU64>,
    last_sent: Instant,
}

impl ListingSource for ProgressSource<'_> {
    fn probe_account(&mut self, account: &str) -> Result<ProbeOutcome, CatalogError> {
        self.inner.probe_account(account)
    }

    fn list_directory(
        &mut self,
        account: &str,
        directory: &str,
    ) -> Result<Vec<ListedEntry>, CatalogError> {
        self.inner.list_directory(account, directory)
    }

    fn scan_recursive(
        &mut self,
        request: &ScanRequest<'_>,
        visit: &mut dyn FnMut(ListedEntry) -> EntryFlow,
    ) -> Result<(), CatalogError> {
        let events = self.events.clone();
        let seen = self.seen.clone();
        let mut last_sent = self.last_sent;
        self.inner.scan_recursive(request, &mut |entry| {
            let flow = visit(entry);
            let count = seen.fetch_add(1, Ordering::Relaxed) + 1;
            if last_sent.elapsed() >= PROGRESS_INTERVAL {
                last_sent = Instant::now();
                let _ = events.send(CatalogEvent::ScanProgress { entries: count });
            }
            flow
        })
    }
}

#[cfg(test)]
mod tests {
    use super::ScanControl;
    use olyvo_catalog::CancelToken;

    #[test]
    fn scan_control_stays_busy_until_the_worker_finishes_reaping() {
        let control = ScanControl::default();
        assert!(!control.is_scanning());
        let token = CancelToken::new();
        control.begin(token.clone());
        assert!(control.is_scanning());

        control.cancel();
        assert!(token.is_cancelled());
        assert!(
            control.is_scanning(),
            "a cancel request is not an idle scan until the worker finishes"
        );
        control.finish();
        assert!(!control.is_scanning());
    }
}
