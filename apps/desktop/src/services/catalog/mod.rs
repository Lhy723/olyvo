//! Application-level owner of the local filename index.
//!
//! Two dedicated OS threads serve the index and nothing in a view touches
//! SQLite, rclone or the listing trait directly: views dispatch commands and
//! read [`IndexSnapshot`]s from the session, exactly like the transfer service
//! owns copy tasks.
//!
//! - the **scan worker** owns the writable [`olyvo_catalog::Catalog`] handle and
//!   the rclone-backed [`ListingSource`]; it performs opt-ins, scans and clears;
//! - the **query worker** opens a `SQLITE_OPEN_READ_ONLY` +
//!   `PRAGMA query_only` [`olyvo_catalog::CatalogReader`] snapshot per request
//!   and answers `search`/`recent` from the last committed WAL revision. It
//!   never creates, migrates or writes the database, so searches keep
//!   answering while a recursive scan is still running.
//!
//! Both channels share one `lifecycle` mutex that only `clear` and explicit
//! compaction take: the query worker holds it for the duration of a snapshot,
//! so unlinking the database or rewriting it with `VACUUM` can never race a live
//! read handle. A remote scan never touches it.
//!
//! Safety rules enforced here:
//!
//! - opening the catalog creates the database, so it happens only for an
//!   explicit opt-in, a query over an existing index or a clear. A status
//!   check first uses [`olyvo_catalog::Catalog::read_status`], which never
//!   creates or migrates anything; when the database already exists this worker
//!   also opens it to read per-account rows, and that open may apply a pending
//!   migration or mark an interrupted scan as partial. The privacy promise is
//!   unchanged: a user who never opted in never gets a database, and a disabled
//!   index never lists a remote;
//! - no listing is requested before both the global and the account opt-in are
//!   on; the [`olyvo_catalog::Catalog`] enforces the same rule a second time;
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

mod query_worker;
mod scan_worker;

#[cfg(test)]
mod tests;

use crate::{
    infra::async_signal::{AsyncSignal, NotifierSlot, SignalSender},
    models::index_model::{
        IndexAction, IndexFailure, IndexMaintenanceReport, IndexSnapshot, ScanOutcome,
    },
};
#[cfg(test)]
use olyvo_catalog::ListingSource;
use olyvo_catalog::{CancelToken, SearchResponse};
use olyvo_catalog_rclone::RcloneListingSource;
use olyvo_domain::CloudEntry;
use query_worker::Query;
use scan_worker::{CatalogCommand, ScanControl};
use std::{
    fmt,
    path::PathBuf,
    sync::{
        Arc,
        mpsc::{Receiver, Sender},
    },
    thread::JoinHandle,
};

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
    IndexCompacted(IndexMaintenanceReport),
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
            Self::IndexCompacted(report) => formatter
                .debug_struct("IndexCompacted")
                .field("pruned_accounts", &report.pruned_accounts)
                .field("before_bytes", &report.before_bytes)
                .field("after_bytes", &report.after_bytes)
                .finish(),
            Self::Failed { action, failure } => formatter
                .debug_struct("Failed")
                .field("action", action)
                .field("failure", failure)
                .finish(),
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

    /// Refreshes only the requested accounts that are still globally and
    /// per-account opted in. The worker re-checks both flags before listing.
    pub(crate) fn start_scan_for(&self, remotes: Vec<String>) {
        let _ = self.commands.send(CatalogCommand::StartScanFor(remotes));
    }

    pub(crate) fn clear_index(&self) {
        let _ = self.commands.send(CatalogCommand::ClearIndex);
    }

    /// Explicitly prunes removed accounts and compacts the existing local index.
    /// The worker re-checks the persisted scan state and never creates a missing
    /// database; no timer, scan or idle reclaim calls this method.
    pub(crate) fn compact_index(&self, active_accounts: Vec<String>) {
        let _ = self
            .commands
            .send(CatalogCommand::CompactIndex { active_accounts });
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
    /// treats the request as a no-op. The request is fire-and-forget so the UI
    /// never waits on the worker.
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

    /// Whether the catalog worker is currently scanning. The unfocused idle
    /// reclaim gate uses this instead of the presentation snapshot so it can
    /// never shrink the catalog underneath active scan work.
    pub(crate) fn is_scanning(&self) -> bool {
        self.scan.is_scanning()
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
/// writable [`olyvo_catalog::Catalog`] handle and its status refresh opens — and may therefore
/// migrate or repair — an existing database, while an insights read must leave a
/// missing, older or disabled index exactly as it found it.
pub(crate) struct InsightsService {
    requests: Sender<Sender<InsightsAnswer>>,
    signal: Option<AsyncSignal>,
    worker: Option<JoinHandle<()>>,
}
