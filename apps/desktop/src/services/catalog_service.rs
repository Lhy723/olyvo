//! Application-level owner of the local filename index.
//!
//! Two dedicated OS threads serve the index and nothing in a view touches
//! SQLite, rclone or the listing trait directly: views dispatch commands and
//! read [`IndexSnapshot`]s from the session, exactly like the transfer service
//! owns copy tasks.
//!
//! - the **scan worker** owns the writable [`Catalog`] handle and the
//!   rclone-backed [`ListingSource`]; it performs opt-ins, scans and clears;
//! - the **query worker** opens a `SQLITE_OPEN_READ_ONLY` +
//!   `PRAGMA query_only` [`olyvo_catalog::CatalogReader`] snapshot per request
//!   and answers `search`/`recent` from the last committed WAL revision. It
//!   never creates, migrates or writes the database, so searches keep
//!   answering while a recursive scan is still running.
//!
//! Both channels share one `lifecycle` mutex that only `clear` takes: the
//! query worker holds it for the duration of a snapshot, so unlink()ing the
//! database can never race a live read handle. A remote scan never touches it.
//!
//! Safety rules enforced here:
//!
//! - opening the catalog creates the database, so it happens only for an
//!   explicit opt-in, a query over an existing index or a clear. A status
//!   check first uses [`Catalog::read_status`], which never creates or migrates
//!   anything; when the database already exists this worker also opens it to
//!   read per-account rows, and that open may apply a pending migration or mark
//!   an interrupted scan as partial. The privacy promise is unchanged: a user
//!   who never opted in never gets a database, and a disabled index never lists
//!   a remote;
//! - no listing is requested before both the global and the account opt-in are
//!   on; the [`Catalog`] enforces the same rule a second time;
//! - a scan reports counts only, is cancellable from the UI through a shared
//!   [`CancelToken`] (the catalog checks it every few milliseconds) and never
//!   claims completeness for a cancelled/limited/error run;
//! - search results and scan reports are never logged; their `Debug` output is
//!   counts and enum tokens only;
//! - a successful live browse listing is written back through
//!   [`CatalogService::upsert_directory`] as a dropped command: the worker
//!   re-checks both opt-ins without opening (and therefore without creating)
//!   the database, applies only that directory's direct children and reports
//!   nothing, so browsing neither waits nor shows an error for a write it did
//!   not need.
//!
//! A first build is still incomplete until its scan commits: the UI keeps the
//! honest "正在索引（结果可能不完整）" badge and offers cancel, and a query
//! returns the rows committed so far instead of pretending the index is whole.
//! The UI thread itself never opens the database.

use crate::{
    infra::async_signal::{AsyncSignal, NotifierSlot, NotifySender, SignalSender},
    models::index_model::{
        IndexAccount, IndexAction, IndexFailure, IndexSnapshot, ScanOutcome, scan_error_from_token,
    },
};
use olyvo_catalog::{
    AccountStatus, CancelToken, Catalog, CatalogError, CatalogErrorKind, EntryFlow, ListedEntry,
    ListingSource, ProbeOutcome, STALE_ACCOUNT_AGE_SECS, ScanLimits, ScanRequest, ScanStatus,
    SearchOptions, SearchResponse,
};
use olyvo_catalog_rclone::RcloneListingSource;
use olyvo_domain::CloudEntry;
use std::{
    fmt,
    path::PathBuf,
    sync::{
        Arc, Mutex,
        atomic::{AtomicU64, Ordering},
        mpsc::{self, Receiver, Sender},
    },
    thread::{self, JoinHandle},
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

/// Scan progress is pushed at most this often; a completed row batch supplies
/// the count in between.
const PROGRESS_INTERVAL: Duration = Duration::from_millis(250);

/// Commands the UI sends to the index worker.
enum CatalogCommand {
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
    ClearIndex,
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

enum Query {
    Search {
        request: u64,
        query: String,
        cancel: CancelToken,
    },
    Recent {
        request: u64,
        limit: usize,
        cancel: CancelToken,
    },
    Shutdown,
}

/// Events the worker sends back. `SearchFinished` carries the raw response;
/// `Debug` prints hit counts only.
pub(crate) enum CatalogEvent {
    Snapshot(IndexSnapshot),
    ScanStarted {
        remote: String,
    },
    ScanProgress {
        entries: u64,
    },
    ScanFinished {
        remote: String,
        outcome: ScanOutcome,
    },
    SearchFinished {
        request: u64,
        result: Result<SearchResponse, IndexFailure>,
    },
    RecentFinished {
        request: u64,
        result: Result<olyvo_catalog::RecentFilesResponse, IndexFailure>,
    },
    IndexCleared,
    Failed {
        action: IndexAction,
        failure: IndexFailure,
    },
}

impl fmt::Debug for CatalogEvent {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Snapshot(snapshot) => formatter
                .debug_struct("Snapshot")
                .field("available", &snapshot.available)
                .field("enabled", &snapshot.enabled)
                .field("entries", &snapshot.entries)
                .field("accounts", &snapshot.accounts.len())
                .finish(),
            Self::ScanStarted { remote } => formatter
                .debug_struct("ScanStarted")
                .field("remote_len", &remote.chars().count())
                .finish(),
            Self::ScanProgress { entries } => formatter
                .debug_struct("ScanProgress")
                .field("entries", entries)
                .finish(),
            Self::ScanFinished { remote, outcome } => formatter
                .debug_struct("ScanFinished")
                .field("remote_len", &remote.chars().count())
                .field("outcome", outcome)
                .finish(),
            Self::SearchFinished { request, result } => formatter
                .debug_struct("SearchFinished")
                .field("request", request)
                .field(
                    "hits",
                    &result
                        .as_ref()
                        .map(|response| response.hits.len())
                        .unwrap_or(0),
                )
                .field("failed", &result.is_err())
                .finish(),
            Self::RecentFinished { request, result } => formatter
                .debug_struct("RecentFinished")
                .field("request", request)
                .field(
                    "files",
                    &result
                        .as_ref()
                        .map(|response| response.files.len())
                        .unwrap_or(0),
                )
                .field("failed", &result.is_err())
                .finish(),
            Self::IndexCleared => formatter.write_str("IndexCleared"),
            Self::Failed { action, failure } => formatter
                .debug_struct("Failed")
                .field("action", action)
                .field("failure", failure)
                .finish(),
        }
    }
}

/// Cancellation handle shared with the window. The UI can stop a running scan
/// without waiting for the worker to poll its command channel.
#[derive(Default)]
struct ScanControl {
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

    fn cancel(&self) {
        if let Some(token) = self
            .cancel
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .as_ref()
        {
            token.cancel();
        }
    }
}

/// UI-side handle. Cheap to keep in the session store; dropping it asks the
/// worker to stop but never blocks the closing window on a remote listing.
pub(crate) struct CatalogService {
    commands: Sender<CatalogCommand>,
    queries: Sender<Query>,
    reader: Option<JoinHandle<()>>,
    events: Receiver<CatalogEvent>,
    notifier: NotifierSlot,
    scan: Arc<ScanControl>,
    worker: Option<JoinHandle<()>>,
}

impl CatalogService {
    /// Production service: the rclone adapter supplies the listing source.
    pub(crate) fn new(data_dir: Option<PathBuf>) -> Self {
        Self::spawn(
            data_dir,
            Box::new(RcloneListingSource::with_client(
                crate::infra::rclone_backend::location_client(olyvo_rclone::RcloneClient::new()),
            )),
            NotifierSlot::new(),
        )
    }

    #[allow(dead_code)]
    pub(crate) fn new_with_signal(data_dir: Option<PathBuf>, signal: SignalSender) -> Self {
        Self::spawn(
            data_dir,
            Box::new(RcloneListingSource::with_client(
                crate::infra::rclone_backend::location_client(olyvo_rclone::RcloneClient::new()),
            )),
            NotifierSlot::with_signal(signal),
        )
    }

    /// Attaches an async wakeup notifier fired whenever the catalog worker or
    /// query reader emits a [`CatalogEvent`].
    #[allow(dead_code)]
    pub(crate) fn set_notifier(&self, signal: SignalSender) {
        self.notifier.set(signal);
    }

    /// Builder helper attaching an async wakeup notifier.
    #[allow(dead_code)]
    pub(crate) fn with_notifier(self, signal: SignalSender) -> Self {
        self.set_notifier(signal);
        self
    }

    /// Test/service-injection constructor: any listing source can be used, so
    /// the opt-in and scan tests never spawn rclone.
    #[cfg(test)]
    pub(crate) fn with_source(
        data_dir: Option<PathBuf>,
        source: Box<dyn ListingSource + Send>,
    ) -> Self {
        Self::spawn(data_dir, source, NotifierSlot::new())
    }

    fn spawn(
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
        let reader = thread::Builder::new()
            .name("olyvo-catalog-query".into())
            .spawn(move || {
                while let Ok(query) = query_rx.recv() {
                    let _guard = reader_lock.lock().unwrap_or_else(|e| e.into_inner());
                    let open = || {
                        let dir = query_dir.as_deref().ok_or(IndexFailure::NoDataDir)?;
                        olyvo_catalog::CatalogReader::snapshot(dir).map_err(|e| match e.kind() {
                            CatalogErrorKind::Missing => IndexFailure::NotOptedIn,
                            kind => IndexFailure::from_kind(kind),
                        })
                    };
                    let event = match query {
                        Query::Shutdown => break,
                        Query::Search {
                            request,
                            query,
                            cancel,
                        } if !cancel.is_cancelled() => {
                            let result = open().and_then(|reader| {
                                reader
                                    .search(&query, &SearchOptions::with_cancel(cancel))
                                    .map_err(|e| IndexFailure::from_kind(e.kind()))
                            });
                            CatalogEvent::SearchFinished { request, result }
                        }
                        Query::Recent {
                            request,
                            limit,
                            cancel,
                        } if !cancel.is_cancelled() => {
                            let result = open().and_then(|reader| {
                                reader
                                    .recent_files(limit)
                                    .map_err(|e| IndexFailure::from_kind(e.kind()))
                            });
                            CatalogEvent::RecentFinished { request, result }
                        }
                        _ => continue,
                    };
                    let _ = query_events.send(event);
                }
            })
            .expect("failed to spawn the catalog query worker");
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

    pub(crate) fn refresh_status(&self, remotes: Vec<String>) {
        let _ = self
            .commands
            .send(CatalogCommand::RefreshStatus { remotes });
    }

    pub(crate) fn set_known_remotes(&self, remotes: Vec<String>) {
        let _ = self.commands.send(CatalogCommand::SetKnownRemotes(remotes));
    }

    pub(crate) fn set_indexing_enabled(&self, enabled: bool) {
        let _ = self
            .commands
            .send(CatalogCommand::SetIndexingEnabled { enabled });
    }

    pub(crate) fn set_account_enabled(&self, remote: String, enabled: bool) {
        let _ = self
            .commands
            .send(CatalogCommand::SetAccountEnabled { remote, enabled });
    }

    pub(crate) fn start_scan(&self) {
        let _ = self.commands.send(CatalogCommand::StartScan);
    }

    pub(crate) fn clear_index(&self) {
        let _ = self.commands.send(CatalogCommand::ClearIndex);
    }

    /// Hands one successful live listing to the index worker (G5 #2).
    ///
    /// Browsing never waits for it: the command is dropped into the worker's
    /// queue and the caller keeps rendering. The worker re-checks the opt-ins
    /// against the database and refuses to create one, so a session that never
    /// enabled indexing pays a channel send and nothing else. A failed write is
    /// silent by design — no event, no dialog, no log line with a name or a
    /// path.
    pub(crate) fn upsert_directory(
        &self,
        remote: String,
        directory: String,
        entries: Vec<CloudEntry>,
        listed_at: i64,
    ) {
        let _ = self.commands.send(CatalogCommand::UpsertDirectory {
            remote,
            directory,
            entries,
            listed_at,
        });
    }

    /// Asks the catalog worker to run `PRAGMA shrink_memory` on the read-only
    /// connection it keeps open between scans and queries, releasing SQLite's
    /// page cache while the app is idle.
    ///
    /// Nothing is opened, created or migrated: a worker that never opened a
    /// catalog (indexing off, or no index yet) simply has nothing to shrink and
    /// treats the request as a no-op. The request is fire-and-forget so the
    /// closing window never waits on the worker.
    pub(crate) fn shrink_memory(&self) {
        let _ = self.commands.send(CatalogCommand::ShrinkMemory);
    }

    pub(crate) fn search(&self, request: u64, query: String, cancel: CancelToken) {
        let _ = self.queries.send(Query::Search {
            request,
            query,
            cancel,
        });
    }

    /// Reads the bounded recent-files snapshot on the catalog worker. The
    /// command carries its own request id and cancel token so superseded reads
    /// are dropped in the store, exactly like search.
    pub(crate) fn recent(&self, request: u64, limit: usize, cancel: CancelToken) {
        let _ = self.queries.send(Query::Recent {
            request,
            limit,
            cancel,
        });
    }

    /// Stops the running scan (if any) without waiting for the worker loop.
    pub(crate) fn cancel_scan(&self) {
        self.scan.cancel();
    }

    /// Drains worker events. Called from the UI timer; never blocks.
    pub(crate) fn poll(&mut self) -> Vec<CatalogEvent> {
        let mut events = Vec::new();
        while let Ok(event) = self.events.try_recv() {
            events.push(event);
        }
        events
    }

    /// Deterministic shutdown for tests (and a future explicit app teardown).
    #[cfg(test)]
    pub(crate) fn shutdown(mut self) {
        self.scan.cancel();
        let _ = self.queries.send(Query::Shutdown);
        let _ = self.commands.send(CatalogCommand::Shutdown);
        if let Some(reader) = self.reader.take() {
            let _ = reader.join();
        }
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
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

/// One answer to a storage-insights question: the read-only snapshot, or the
/// typed reason it could not be read.
pub(crate) type InsightsAnswer = Result<olyvo_catalog::StorageInsights, IndexFailure>;

/// Read-only storage-insights handle for a view (V3-5B).
///
/// The app-wide [`CatalogService`] lives inside `SessionStore`, which hands no
/// handle to a view, and a view must neither open SQLite nor read the data
/// directory itself (AGENTS.md #5, and "never block the GPUI UI thread on
/// SQLite"). This handle is the smallest surface that keeps both rules: one
/// worker thread answering [`olyvo_catalog::Catalog::read_insights`] requests, a
/// fresh reply channel per request, and one wakeup signal so the view repaints
/// once per answer instead of polling.
///
/// It deliberately does **not** reuse the scan/query worker: that worker owns a
/// writable [`Catalog`] handle and its status refresh opens — and may therefore
/// migrate or repair — an existing database, while an insights read must leave a
/// missing, older or disabled index exactly as it found it.
pub(crate) struct InsightsService {
    requests: Sender<Sender<InsightsAnswer>>,
    signal: Option<AsyncSignal>,
    worker: Option<JoinHandle<()>>,
}

impl InsightsService {
    pub(crate) fn new() -> Self {
        let (requests, request_rx) = mpsc::channel::<Sender<InsightsAnswer>>();
        let (signal_tx, signal) = AsyncSignal::pair();
        let worker = thread::Builder::new()
            .name("olyvo-catalog-insights".to_owned())
            .spawn(move || {
                while let Ok(reply) = request_rx.recv() {
                    let _ = reply.send(read_insights_once());
                    // Wake the view even when the answer is a failure: it must
                    // replace the spinner with the honest failure text.
                    signal_tx.notify();
                }
            })
            .expect("failed to spawn the catalog insights worker");
        Self {
            requests,
            signal: Some(signal),
            worker: Some(worker),
        }
    }

    /// Asks for one snapshot. The answer arrives on the returned receiver and
    /// fires the wakeup signal; an answer to a superseded request is dropped
    /// with its receiver.
    pub(crate) fn request(&self) -> Receiver<InsightsAnswer> {
        let (reply, answers) = mpsc::channel();
        let _ = self.requests.send(reply);
        answers
    }

    /// Hands the wakeup receiver to its owner once, for its notify loop.
    pub(crate) fn take_signal(&mut self) -> Option<AsyncSignal> {
        self.signal.take()
    }
}

impl Drop for InsightsService {
    fn drop(&mut self) {
        // Dropping the request channel after this body ends the worker loop. The
        // thread handle is dropped rather than joined so a read in flight never
        // delays a window close.
        drop(self.worker.take());
    }
}

/// Reads one snapshot from the existing local index, off the UI thread.
///
/// [`olyvo_catalog::Catalog::read_insights`] never creates, migrates or writes
/// the database and answers an empty snapshot when the index is missing or the
/// opt-in is off, so a user who never enabled indexing sees an honest empty
/// section instead of an error or a fabricated zero.
fn read_insights_once() -> InsightsAnswer {
    let Some(data_dir) = olyvo_journal::default_data_dir() else {
        return Err(IndexFailure::NoDataDir);
    };
    olyvo_catalog::Catalog::read_insights(data_dir)
        .map_err(|error| IndexFailure::from_kind(error.kind()))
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
            CatalogCommand::ClearIndex => self.clear_index(),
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
                    scan_error: None,
                });
            }
        }
        accounts.sort_by(|left, right| left.remote.cmp(&right.remote));
    }

    fn catalog_rows(&mut self) -> Result<(Vec<IndexAccount>, u64, bool), IndexFailure> {
        self.ensure_open()?;
        let catalog = self.catalog.as_ref().expect("just opened");
        let now = now_secs();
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
                .filter(|account| account.enabled)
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

fn now_secs() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |duration| duration.as_secs() as i64)
}

#[cfg(test)]
mod tests {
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
            ("catalog_service.rs", include_str!("catalog_service.rs")),
            ("search_model.rs", include_str!("../models/search_model.rs")),
            ("index_model.rs", include_str!("../models/index_model.rs")),
            (
                "views/command_search.rs",
                include_str!("../views/command_search.rs"),
            ),
            ("views/recent.rs", include_str!("../views/recent.rs")),
            ("shell/mod.rs", include_str!("../shell/mod.rs")),
            ("store.rs", include_str!("../store.rs")),
            ("session/mod.rs", include_str!("../session/mod.rs")),
            ("session/types.rs", include_str!("../session/types.rs")),
            ("session/pane.rs", include_str!("../session/pane.rs")),
            (
                "session/commands.rs",
                include_str!("../session/commands.rs"),
            ),
            ("session/reducer.rs", include_str!("../session/reducer.rs")),
            ("session/tests.rs", include_str!("../session/tests.rs")),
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
}
