//! Index lifecycle: opt-in, first scan, bounded refresh, freshness and clear.
//!
//! Safety invariants enforced here:
//!
//! - no listing is requested before the global opt-in and the account opt-in
//!   are both on;
//! - a new scan writes a new generation and only a **successful** scan deletes
//!   rows from older generations; cancellation, failure, a reached limit and a
//!   crash delete nothing;
//! - a directory refresh deletes rows only after a successful listing, and only
//!   the direct children that were not returned (plus the subtree of a removed
//!   child directory);
//! - a browse-driven directory upsert writes only that directory's direct
//!   children, never creates a database, never migrates and never changes the
//!   account's scan status or generation;
//! - a failed refresh changes `last_status` to `error` and deletes nothing;
//! - disconnect cleanup needs a successful `Missing` probe; a probe error or a
//!   missing rclone keeps every row;
//! - a `running` scan found at startup becomes `partial` and is never resumed
//!   automatically.

use crate::{
    Catalog, CatalogError, CatalogErrorKind, DATABASE_FILE_NAME,
    db::{now_unix, open_existing_for_write},
    grams::NameGrams,
    listing::{
        CancelToken, EntryFlow, ListedEntry, ListingSource, ProbeOutcome, ScanLimits, ScanRequest,
        ancestor_dirs, depth, direct_child_name, entry_name, validate_entry_path, validated_child,
    },
    status::validate_schema,
};
use rusqlite::{Connection, OptionalExtension, params};
use std::{
    collections::HashSet,
    fmt,
    path::Path,
    time::{Duration, Instant},
};

const BATCH_SIZE: usize = 1_000;
const MAX_INVALID_ROWS: u64 = 1_000;

/// Persisted account scan state.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AccountStatus {
    Never,
    Running,
    Complete,
    Partial,
    Cancelled,
    Error,
}

impl AccountStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Never => "never",
            Self::Running => "running",
            Self::Complete => "complete",
            Self::Partial => "partial",
            Self::Cancelled => "cancelled",
            Self::Error => "error",
        }
    }

    fn parse(value: &str) -> Self {
        match value {
            "never" => Self::Never,
            "running" => Self::Running,
            "complete" => Self::Complete,
            "partial" => Self::Partial,
            "cancelled" => Self::Cancelled,
            _ => Self::Error,
        }
    }
}

/// Terminal state of one scan attempt.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScanStatus {
    Complete,
    Partial,
    Cancelled,
    Error,
}

impl ScanStatus {
    pub fn account_status(self) -> AccountStatus {
        match self {
            Self::Complete => AccountStatus::Complete,
            Self::Partial => AccountStatus::Partial,
            Self::Cancelled => AccountStatus::Cancelled,
            Self::Error => AccountStatus::Error,
        }
    }
}

/// Which first-scan safety limit stopped the scan.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScanLimit {
    Entries,
    Duration,
    Depth,
}

/// Why a bounded refresh stopped before considering every directory.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RefreshLimit {
    Directories,
    Duration,
}

/// Counts only: safe to log without names, paths or queries.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScanReport {
    pub status: ScanStatus,
    pub generation: i64,
    pub entries_seen: u64,
    pub files_indexed: u64,
    pub skipped_entries: u64,
    pub limit_hit: Option<ScanLimit>,
    pub error_kind: Option<CatalogErrorKind>,
    pub deleted_stale_rows: u64,
    pub elapsed: Duration,
}

/// Counts only: safe to log without names or paths.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RefreshReport {
    pub directories_selected: usize,
    pub directories_refreshed: usize,
    pub directories_failed: usize,
    pub entries_upserted: u64,
    pub entries_removed: u64,
    pub failed_kinds: Vec<CatalogErrorKind>,
    pub cancelled: bool,
    pub limit_hit: Option<RefreshLimit>,
}

/// Aggregate counts for `catalog status`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct IndexStats {
    pub accounts: u64,
    pub entries: u64,
    pub dirs: u64,
    pub indexing_enabled: bool,
}

/// Outcome of one browse-driven directory upsert. Counts and enum tokens only,
/// so it is safe to log without names, paths or queries.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DirectoryUpsert {
    /// The listing replaced `dir_path`'s direct children.
    Applied { upserted: u64, removed: u64 },
    /// Nothing was written and nothing was created.
    Skipped(UpsertSkip),
}

/// Why a browse listing was not applied to the index.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UpsertSkip {
    /// No index database exists, or the global/account opt-in is off.
    NotOptedIn,
    /// A full scan currently owns this account's rows.
    ScanRunning,
}

/// Result of a disconnect probe sweep.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PruneReport {
    pub probed: usize,
    pub removed: usize,
    pub kept: usize,
    pub probe_failed: usize,
}

/// One account row as presented to the caller. Remote names are opaque display
/// values; no token or e-mail is stored in the catalog.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AccountSnapshot {
    pub id: i64,
    pub remote: String,
    pub enabled: bool,
    pub status: AccountStatus,
    pub scan_error: Option<&'static str>,
    pub generation: i64,
    pub entry_count: i64,
    pub created_at: i64,
    pub last_scan_started_at: Option<i64>,
    /// Last **successful** completion, not the end of a failed attempt.
    pub last_scan_finished_at: Option<i64>,
}

impl AccountSnapshot {
    /// Whether this account's index is older than `max_age` or was never fully
    /// scanned. Presentation chooses the banner threshold (usually 7 days).
    pub fn is_stale(&self, now: i64, max_age: i64) -> bool {
        match self.last_scan_finished_at {
            Some(finished_at) => now.saturating_sub(finished_at) > max_age,
            None => true,
        }
    }
}

/// One indexed file, for read-only diagnostics and tests. The path is sensitive
/// user data; never log or export it without explicit user action.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IndexedEntry {
    pub path: String,
    pub is_dir: bool,
    pub size_bytes: Option<u64>,
    pub modified_at: Option<i64>,
    pub indexed_at: i64,
    pub generation: i64,
}

/// Bounded refresh options. `Debug` omits account and directory names.
#[derive(Clone, PartialEq, Eq)]
pub struct RefreshOptions {
    /// Limit the round to one account. `None` covers every enabled account.
    pub account: Option<String>,
    /// Directory to move to the head of the queue (the one the user is viewing).
    pub current_directory: Option<(String, String)>,
    pub max_directories: usize,
    pub max_duration: Duration,
}

impl Default for RefreshOptions {
    fn default() -> Self {
        Self {
            account: None,
            current_directory: None,
            max_directories: 100,
            max_duration: Duration::from_secs(10 * 60),
        }
    }
}

impl fmt::Debug for RefreshOptions {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("RefreshOptions")
            .field("scoped_to_account", &self.account.is_some())
            .field("has_current_directory", &self.current_directory.is_some())
            .field("max_directories", &self.max_directories)
            .field("max_duration", &self.max_duration)
            .finish_non_exhaustive()
    }
}

struct AccountRow {
    id: i64,
    enabled: bool,
    generation: i64,
}

impl Catalog {
    /// Global opt-in. Defaults to false and is stored in the catalog database;
    /// clearing the index resets it to false.
    pub fn indexing_enabled(&self) -> Result<bool, CatalogError> {
        Ok(read_meta(self.read(), "indexing_enabled")?
            .as_deref()
            .is_some_and(|value| value == "1"))
    }

    pub fn set_indexing_enabled(&mut self, enabled: bool) -> Result<(), CatalogError> {
        write_meta(
            self.write(),
            "indexing_enabled",
            if enabled { "1" } else { "0" },
        )
    }

    /// Registers an account without enabling it. Idempotent.
    pub fn register_account(&mut self, remote: &str) -> Result<AccountSnapshot, CatalogError> {
        validate_account_name(remote)?;
        let now = now_unix();
        self.write().execute(
            "INSERT INTO accounts (rclone_name, created_at) VALUES (?1, ?2)
             ON CONFLICT (rclone_name) DO NOTHING",
            params![remote, now],
        )?;
        self.account(remote)
    }

    /// Enables or disables indexing for one account. Enabling only records
    /// consent; it does not start a scan or make a listing request.
    pub fn set_account_enabled(
        &mut self,
        remote: &str,
        enabled: bool,
    ) -> Result<AccountSnapshot, CatalogError> {
        let account = self.account_row(remote)?;
        self.write().execute(
            "UPDATE accounts SET enabled = ?2 WHERE id = ?1",
            params![account.id, i64::from(enabled)],
        )?;
        if enabled {
            self.write().execute(
                "INSERT OR IGNORE INTO dirs (account_id, path) VALUES (?1, '')",
                params![account.id],
            )?;
        }
        self.account(remote)
    }

    pub fn account(&self, remote: &str) -> Result<AccountSnapshot, CatalogError> {
        self.read()
            .query_row(
                "SELECT id, rclone_name, enabled, scan_status, scan_error, generation,
                        entry_count, created_at, last_scan_started_at, last_scan_finished_at
                 FROM accounts WHERE rclone_name = ?1",
                params![remote],
                map_account,
            )
            .optional()?
            .ok_or_else(|| CatalogError::new(CatalogErrorKind::AccountNotFound))
    }

    pub fn accounts(&self) -> Result<Vec<AccountSnapshot>, CatalogError> {
        let mut statement = self.read().prepare(
            "SELECT id, rclone_name, enabled, scan_status, scan_error, generation,
                    entry_count, created_at, last_scan_started_at, last_scan_finished_at
             FROM accounts ORDER BY rclone_name",
        )?;
        let rows = statement.query_map([], map_account)?;
        rows.collect::<Result<Vec<_>, _>>().map_err(Into::into)
    }

    pub fn index_stats(&self) -> Result<IndexStats, CatalogError> {
        let accounts = count(self.read(), "accounts")?;
        let entries = count(self.read(), "entries")?;
        let dirs = count(self.read(), "dirs")?;
        Ok(IndexStats {
            accounts,
            entries,
            dirs,
            indexing_enabled: self.indexing_enabled()?,
        })
    }

    pub fn indexed_entries(&self, remote: &str) -> Result<Vec<IndexedEntry>, CatalogError> {
        let account = self.account_row(remote)?;
        let mut statement = self.read().prepare(
            "SELECT path, is_dir, size_bytes, modified_at, indexed_at, generation
             FROM entries WHERE account_id = ?1 ORDER BY path",
        )?;
        let rows = statement.query_map(params![account.id], |row| {
            Ok(IndexedEntry {
                path: row.get(0)?,
                is_dir: row.get::<_, i64>(1)? != 0,
                size_bytes: row
                    .get::<_, Option<i64>>(2)?
                    .and_then(|value| u64::try_from(value).ok()),
                modified_at: row.get(3)?,
                indexed_at: row.get(4)?,
                generation: row.get(5)?,
            })
        })?;
        rows.collect::<Result<Vec<_>, _>>().map_err(Into::into)
    }

    /// Runs one recursive first/refresh scan for an account.
    ///
    /// The caller must have enabled indexing globally and for the account;
    /// otherwise this returns [`CatalogErrorKind::NotOptedIn`] before touching
    /// the source.
    pub fn scan_account(
        &mut self,
        remote: &str,
        source: &mut dyn ListingSource,
        limits: ScanLimits,
        cancel: &CancelToken,
    ) -> Result<ScanReport, CatalogError> {
        let account = self.account_row(remote)?;
        if !self.indexing_enabled()? || !account.enabled {
            return Err(CatalogError::new(CatalogErrorKind::NotOptedIn));
        }
        let limits = ScanLimits {
            max_entries: limits.max_entries.max(1),
            max_duration: limits.max_duration.max(Duration::from_millis(1)),
            max_depth: limits.max_depth.max(1),
        };
        let generation = account.generation.saturating_add(1);
        let started_at = now_unix();
        self.write().execute(
            "UPDATE accounts
             SET scan_status = 'running', scan_error = NULL, generation = ?2,
                 last_scan_started_at = ?3
             WHERE id = ?1",
            params![account.id, generation, started_at],
        )?;
        self.write().execute(
            "INSERT OR IGNORE INTO dirs (account_id, path) VALUES (?1, '')",
            params![account.id],
        )?;

        let started = Instant::now();
        let request = ScanRequest {
            account: remote,
            root: "",
            limits,
            cancel: cancel.clone(),
        };

        let mut batch: Vec<ListedEntry> = Vec::with_capacity(BATCH_SIZE);
        let mut seen = 0_u64;
        let mut files_indexed = 0_u64;
        let mut skipped = 0_u64;
        let mut limit_hit: Option<ScanLimit> = None;
        let mut db_error: Option<CatalogError> = None;
        let mut invalid_rows_fatal = false;

        let result = {
            let conn = self.write_mut();
            let mut visit = |entry: ListedEntry| -> EntryFlow {
                if cancel.is_cancelled() {
                    return EntryFlow::Stop;
                }
                if started.elapsed() >= limits.max_duration {
                    limit_hit = Some(ScanLimit::Duration);
                    return EntryFlow::Stop;
                }
                if seen >= limits.max_entries {
                    limit_hit = Some(ScanLimit::Entries);
                    return EntryFlow::Stop;
                }
                match validate_entry_path(&entry.path) {
                    Ok(()) => {}
                    Err(_) => {
                        skipped = skipped.saturating_add(1);
                        if skipped > MAX_INVALID_ROWS && skipped * 20 > seen.max(1) {
                            invalid_rows_fatal = true;
                            return EntryFlow::Stop;
                        }
                        return EntryFlow::Continue;
                    }
                }
                if depth(&entry.path) > limits.max_depth {
                    limit_hit = Some(ScanLimit::Depth);
                    return EntryFlow::Stop;
                }
                seen = seen.saturating_add(1);
                batch.push(entry);
                if batch.len() >= BATCH_SIZE {
                    match flush_scan_batch(conn, account.id, generation, &batch) {
                        Ok(indexed) => {
                            files_indexed = files_indexed.saturating_add(indexed);
                            batch.clear();
                        }
                        Err(error) => {
                            db_error = Some(error);
                            return EntryFlow::Stop;
                        }
                    }
                }
                EntryFlow::Continue
            };
            source.scan_recursive(&request, &mut visit)
        };

        if let Some(error) = db_error {
            self.finish_account_scan(account.id, ScanStatus::Error, Some(error.kind()))?;
            return Err(error);
        }

        if !batch.is_empty() {
            match flush_scan_batch(self.write(), account.id, generation, &batch) {
                Ok(indexed) => files_indexed = files_indexed.saturating_add(indexed),
                Err(error) => {
                    self.finish_account_scan(account.id, ScanStatus::Error, Some(error.kind()))?;
                    return Err(error);
                }
            }
            batch.clear();
        }

        let source_error = result.err();
        let status = if cancel.is_cancelled() {
            ScanStatus::Cancelled
        } else if let Some(error) = &source_error {
            if error.kind() == CatalogErrorKind::Cancelled {
                ScanStatus::Cancelled
            } else if error.kind() == CatalogErrorKind::SourcePartial && seen > 0 {
                // Usable rows were committed before the source failed on an
                // unreadable subtree; keep them and say "partial", never
                // "complete" and never a fabricated "network" error.
                ScanStatus::Partial
            } else {
                ScanStatus::Error
            }
        } else if limit_hit.is_some() {
            ScanStatus::Partial
        } else if invalid_rows_fatal {
            ScanStatus::Error
        } else {
            ScanStatus::Complete
        };

        let mut error_kind = source_error.as_ref().map(|error| error.kind());
        if status == ScanStatus::Partial && error_kind == Some(CatalogErrorKind::SourcePartial) {
            error_kind = None;
        }
        if error_kind.is_none() && status == ScanStatus::Error {
            error_kind = Some(CatalogErrorKind::InvalidResponse);
        }
        let deleted_stale_rows = if status == ScanStatus::Complete {
            self.complete_account_scan(account.id, generation)?
        } else {
            self.finish_account_scan(account.id, status, error_kind)?;
            0
        };

        if status == ScanStatus::Complete {
            self.checkpoint();
        }

        Ok(ScanReport {
            status,
            generation,
            entries_seen: seen,
            files_indexed,
            skipped_entries: skipped,
            limit_hit,
            error_kind,
            deleted_stale_rows,
            elapsed: started.elapsed(),
        })
    }

    /// Refreshes up to `max_directories` directories, oldest attempt first. A
    /// failed listing marks the directory `error`, records the attempt so a
    /// repeatedly failing directory cannot starve the queue, and never deletes
    /// rows.
    pub fn refresh(
        &mut self,
        source: &mut dyn ListingSource,
        options: RefreshOptions,
        cancel: &CancelToken,
    ) -> Result<RefreshReport, CatalogError> {
        if !self.indexing_enabled()? {
            return Err(CatalogError::new(CatalogErrorKind::NotOptedIn));
        }
        if let Some(account) = &options.account {
            let account = self.account_row(account)?;
            if !account.enabled {
                return Err(CatalogError::new(CatalogErrorKind::NotOptedIn));
            }
        }

        let selected = self.select_refresh_directories(&options)?;
        let started = Instant::now();
        let mut report = RefreshReport {
            directories_selected: selected.len(),
            directories_refreshed: 0,
            directories_failed: 0,
            entries_upserted: 0,
            entries_removed: 0,
            failed_kinds: Vec::new(),
            cancelled: false,
            limit_hit: None,
        };

        for (account_id, remote, directory) in selected {
            if cancel.is_cancelled() {
                report.cancelled = true;
                break;
            }
            if started.elapsed() >= options.max_duration {
                report.limit_hit = Some(RefreshLimit::Duration);
                break;
            }
            match source.list_directory(&remote, &directory) {
                Err(error) => {
                    if cancel.is_cancelled() || error.kind() == CatalogErrorKind::Cancelled {
                        report.cancelled = true;
                        break;
                    }
                    if !report.failed_kinds.contains(&error.kind()) {
                        report.failed_kinds.push(error.kind());
                    }
                    report.directories_failed += 1;
                    self.mark_directory_error(account_id, &directory)?;
                }
                Ok(entries) => {
                    if entries
                        .iter()
                        .any(|entry| validated_child(entry, &directory).is_err())
                    {
                        if !report
                            .failed_kinds
                            .contains(&CatalogErrorKind::InvalidResponse)
                        {
                            report.failed_kinds.push(CatalogErrorKind::InvalidResponse);
                        }
                        report.directories_failed += 1;
                        self.mark_directory_error(account_id, &directory)?;
                        continue;
                    }
                    let account = self.account_row(&remote)?;
                    let (upserted, removed) = apply_directory_listing(
                        self.write_mut(),
                        account.id,
                        account.generation,
                        &directory,
                        &entries,
                        now_unix(),
                    )?;
                    report.entries_upserted = report.entries_upserted.saturating_add(upserted);
                    report.entries_removed = report.entries_removed.saturating_add(removed);
                    report.directories_refreshed += 1;
                }
            }
        }
        if report.directories_refreshed > 0 {
            self.checkpoint();
        }
        Ok(report)
    }

    /// Applies one successful live **browse** listing to an existing index.
    ///
    /// This is the event-driven freshness path (G5 #2): browsing a directory
    /// makes that directory's own entries fresh without waiting for a scan. It
    /// is deliberately not a scan:
    ///
    /// - nothing is created — a missing database, an older/newer schema or a
    ///   switched-off opt-in is reported as [`DirectoryUpsert::Skipped`] and
    ///   leaves no file behind;
    /// - nothing is written unless the global opt-in and the account opt-in are
    ///   both on;
    /// - an account that a full scan currently owns is skipped, so a browse
    ///   write never competes with the generation the scan is building;
    /// - only `dir_path`'s **direct children** change: the listed entries are
    ///   inserted or replaced with `listed_at` as their indexed time, direct
    ///   children that were not listed are deleted, and nothing below a
    ///   subdirectory is touched (a removed child directory takes its subtree
    ///   with it, exactly like `refresh`);
    /// - the account's `scan_status`, `generation` and `last_scan_finished_at`
    ///   are untouched: a browse write never starts, finishes or rescans
    ///   anything, so it can never present a partial index as complete.
    ///
    /// `listed_at` is the moment the live listing was obtained; it becomes the
    /// rows' `indexed_at` and the directory's `last_listed_at`.
    pub fn upsert_directory(
        data_dir: impl AsRef<Path>,
        account: &str,
        dir_path: &str,
        entries: &[ListedEntry],
        listed_at: i64,
    ) -> Result<DirectoryUpsert, CatalogError> {
        let database = data_dir.as_ref().join(DATABASE_FILE_NAME);
        if !database.try_exists()? {
            return Ok(DirectoryUpsert::Skipped(UpsertSkip::NotOptedIn));
        }
        let mut connection = open_existing_for_write(&database)?;
        validate_schema(&connection)?;
        if read_meta(&connection, "indexing_enabled")?.as_deref() != Some("1") {
            return Ok(DirectoryUpsert::Skipped(UpsertSkip::NotOptedIn));
        }
        let Some(target) = browse_target(&connection, account)? else {
            // Never registered means never opted in: nothing to write to.
            return Ok(DirectoryUpsert::Skipped(UpsertSkip::NotOptedIn));
        };
        if !target.enabled {
            return Ok(DirectoryUpsert::Skipped(UpsertSkip::NotOptedIn));
        }
        if target.scanning {
            return Ok(DirectoryUpsert::Skipped(UpsertSkip::ScanRunning));
        }
        if !dir_path.is_empty() {
            validate_entry_path(dir_path)
                .map_err(|_| CatalogError::new(CatalogErrorKind::InvalidEntry))?;
        }
        for entry in entries {
            validated_child(entry, dir_path)
                .map_err(|_| CatalogError::new(CatalogErrorKind::InvalidResponse))?;
        }
        let (upserted, removed) = apply_directory_listing(
            &mut connection,
            target.account_id,
            target.generation,
            dir_path,
            entries,
            listed_at,
        )?;
        Ok(DirectoryUpsert::Applied { upserted, removed })
    }

    /// Removes disconnected accounts only after a successful `Missing` probe.
    /// Probe errors and unavailable rclone keep every row. Only enabled accounts
    /// are probed, so a disabled account is never touched by a background sweep.
    pub fn prune_disconnected(
        &mut self,
        source: &mut dyn ListingSource,
    ) -> Result<PruneReport, CatalogError> {
        if !self.indexing_enabled()? {
            return Ok(PruneReport {
                probed: 0,
                removed: 0,
                kept: 0,
                probe_failed: 0,
            });
        }
        let accounts = {
            let mut statement = self
                .read()
                .prepare("SELECT id, rclone_name FROM accounts WHERE enabled = 1 ORDER BY id")?;
            let rows = statement.query_map([], |row| {
                Ok((row.get::<_, i64>(0)?, row.get::<_, String>(1)?))
            })?;
            rows.collect::<Result<Vec<_>, _>>()?
        };

        let mut report = PruneReport {
            probed: 0,
            removed: 0,
            kept: 0,
            probe_failed: 0,
        };
        for (account_id, remote) in accounts {
            report.probed += 1;
            match source.probe_account(&remote) {
                Ok(ProbeOutcome::Missing) => {
                    self.remove_account_by_id(account_id)?;
                    report.removed += 1;
                }
                Ok(ProbeOutcome::Present) => report.kept += 1,
                Err(_) => report.probe_failed += 1,
            }
        }
        Ok(report)
    }

    /// Manual "clear this account's index". Does not probe or list; it only
    /// deletes local rows. Idempotent.
    pub fn remove_account(&mut self, remote: &str) -> Result<bool, CatalogError> {
        match self.account(remote) {
            Ok(account) => {
                self.remove_account_by_id(account.id)?;
                Ok(true)
            }
            Err(error) if error.kind() == CatalogErrorKind::AccountNotFound => Ok(false),
            Err(error) => Err(error),
        }
    }

    pub(crate) fn recover_interrupted_scans(&mut self) -> Result<(), CatalogError> {
        self.write().execute(
            "UPDATE accounts SET scan_status = 'partial' WHERE scan_status = 'running'",
            [],
        )?;
        Ok(())
    }

    fn account_row(&self, remote: &str) -> Result<AccountRow, CatalogError> {
        self.read()
            .query_row(
                "SELECT id, enabled, generation
                 FROM accounts WHERE rclone_name = ?1",
                params![remote],
                |row| {
                    Ok(AccountRow {
                        id: row.get(0)?,
                        enabled: row.get::<_, i64>(1)? != 0,
                        generation: row.get(2)?,
                    })
                },
            )
            .optional()?
            .ok_or_else(|| CatalogError::new(CatalogErrorKind::AccountNotFound))
    }

    fn finish_account_scan(
        &mut self,
        account_id: i64,
        status: ScanStatus,
        error: Option<CatalogErrorKind>,
    ) -> Result<(), CatalogError> {
        self.write().execute(
            "UPDATE accounts
             SET scan_status = ?2, scan_error = ?3,
                 entry_count = (SELECT COUNT(*) FROM entries WHERE account_id = ?1)
             WHERE id = ?1",
            params![
                account_id,
                status.account_status().as_str(),
                error.map(CatalogErrorKind::as_token)
            ],
        )?;
        Ok(())
    }

    fn complete_account_scan(
        &mut self,
        account_id: i64,
        generation: i64,
    ) -> Result<u64, CatalogError> {
        let finished_at = now_unix();
        let transaction = self.write_mut().transaction()?;
        transaction.execute(
            "DELETE FROM entries_fts
             WHERE rowid IN (SELECT id FROM entries WHERE account_id = ?1 AND generation <> ?2)",
            params![account_id, generation],
        )?;
        let deleted = transaction.execute(
            "DELETE FROM entries WHERE account_id = ?1 AND generation <> ?2",
            params![account_id, generation],
        )?;
        transaction.execute(
            "UPDATE accounts
             SET scan_status = 'complete', scan_error = NULL,
                 entry_count = (SELECT COUNT(*) FROM entries WHERE account_id = ?1),
                 last_scan_finished_at = ?2
             WHERE id = ?1",
            params![account_id, finished_at],
        )?;
        transaction.commit()?;
        Ok(deleted as u64)
    }

    fn mark_directory_error(
        &mut self,
        account_id: i64,
        directory: &str,
    ) -> Result<(), CatalogError> {
        // Recording the attempt keeps the bounded queue fair: a directory that
        // keeps failing moves behind never-attempted and older entries instead
        // of being retried in every round. `last_status` keeps the outcome
        // honest, and no row is deleted for a failed listing.
        self.write().execute(
            "UPDATE dirs
             SET last_status = 'error', last_listed_at = ?3
             WHERE account_id = ?1 AND path = ?2",
            params![account_id, directory, now_unix()],
        )?;
        Ok(())
    }

    fn select_refresh_directories(
        &self,
        options: &RefreshOptions,
    ) -> Result<Vec<(i64, String, String)>, CatalogError> {
        if options.max_directories == 0 {
            return Ok(Vec::new());
        }
        let (current_account, current_directory) = options
            .current_directory
            .as_ref()
            .map_or(("", ""), |(account, directory)| {
                (account.as_str(), directory.as_str())
            });
        let mut statement = self.read().prepare(
            "SELECT d.account_id, a.rclone_name, d.path
             FROM dirs d JOIN accounts a ON a.id = d.account_id
             WHERE a.enabled = 1
               AND (?1 IS NULL OR a.rclone_name = ?1)
             ORDER BY
               CASE WHEN ?2 <> '' AND a.rclone_name = ?2 AND d.path = ?3 THEN 0 ELSE 1 END,
               (d.last_listed_at IS NOT NULL) ASC,
               d.last_listed_at ASC,
               d.path ASC
             LIMIT ?4",
        )?;
        let rows = statement.query_map(
            params![
                options.account.as_deref(),
                current_account,
                current_directory,
                options.max_directories as i64
            ],
            |row| {
                Ok((
                    row.get::<_, i64>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, String>(2)?,
                ))
            },
        )?;
        rows.collect::<Result<Vec<_>, _>>().map_err(Into::into)
    }

    fn remove_account_by_id(&mut self, account_id: i64) -> Result<(), CatalogError> {
        let transaction = self.write_mut().transaction()?;
        transaction.execute(
            "DELETE FROM entries_fts
             WHERE rowid IN (SELECT id FROM entries WHERE account_id = ?1)",
            params![account_id],
        )?;
        transaction.execute("DELETE FROM accounts WHERE id = ?1", params![account_id])?;
        transaction.commit()?;
        Ok(())
    }
}

/// What a browse write needs from one account row: identity, the generation to
/// stamp rows with, the account opt-in and whether a scan owns the rows.
struct BrowseTarget {
    account_id: i64,
    generation: i64,
    enabled: bool,
    scanning: bool,
}

fn browse_target(
    connection: &Connection,
    remote: &str,
) -> Result<Option<BrowseTarget>, CatalogError> {
    connection
        .query_row(
            "SELECT id, generation, enabled, scan_status
             FROM accounts WHERE rclone_name = ?1",
            params![remote],
            |row| {
                Ok(BrowseTarget {
                    account_id: row.get(0)?,
                    generation: row.get(1)?,
                    enabled: row.get::<_, i64>(2)? != 0,
                    scanning: row.get::<_, String>(3)? == AccountStatus::Running.as_str(),
                })
            },
        )
        .optional()
        .map_err(Into::into)
}

fn map_account(row: &rusqlite::Row<'_>) -> rusqlite::Result<AccountSnapshot> {
    let scan_error: Option<String> = row.get(4)?;
    Ok(AccountSnapshot {
        id: row.get(0)?,
        remote: row.get(1)?,
        enabled: row.get::<_, i64>(2)? != 0,
        status: AccountStatus::parse(&row.get::<_, String>(3)?),
        scan_error: scan_error.as_deref().map(static_scan_error),
        generation: row.get(5)?,
        entry_count: row.get(6)?,
        created_at: row.get(7)?,
        last_scan_started_at: row.get(8)?,
        last_scan_finished_at: row.get(9)?,
    })
}

fn static_scan_error(token: &str) -> &'static str {
    match token {
        "auth" => "auth",
        "quota" => "quota",
        "network" => "network",
        "not_found" => "not_found",
        "invalid_response" => "invalid_response",
        "cancelled" => "cancelled",
        _ => "unknown",
    }
}

fn validate_account_name(remote: &str) -> Result<(), CatalogError> {
    let remote = remote.strip_prefix("app/").unwrap_or(remote);
    if remote.is_empty()
        || remote.chars().any(char::is_control)
        || remote.contains(':')
        || remote.contains('/')
        || remote.contains('\\')
    {
        Err(CatalogError::new(CatalogErrorKind::InvalidAccount))
    } else {
        Ok(())
    }
}

pub(crate) fn read_meta(
    connection: &Connection,
    key: &str,
) -> Result<Option<String>, CatalogError> {
    connection
        .query_row(
            "SELECT value FROM meta WHERE key = ?1",
            params![key],
            |row| row.get(0),
        )
        .optional()
        .map_err(Into::into)
}

fn write_meta(connection: &Connection, key: &str, value: &str) -> Result<(), CatalogError> {
    connection.execute(
        "INSERT INTO meta (key, value) VALUES (?1, ?2)
         ON CONFLICT (key) DO UPDATE SET value = excluded.value",
        params![key, value],
    )?;
    Ok(())
}

fn count(connection: &Connection, table: &str) -> Result<u64, CatalogError> {
    let sql = match table {
        "accounts" => "SELECT COUNT(*) FROM accounts",
        "entries" => "SELECT COUNT(*) FROM entries",
        "dirs" => "SELECT COUNT(*) FROM dirs",
        _ => return Err(CatalogError::new(CatalogErrorKind::Database)),
    };
    let count: i64 = connection.query_row(sql, [], |row| row.get(0))?;
    Ok(count.max(0) as u64)
}

fn size_to_db(size: Option<u64>) -> Option<i64> {
    size.and_then(|value| i64::try_from(value).ok())
}

/// Stores the normalized basename only when normalization changes it. Names
/// that are already NFKC/lowercase add NULL and are matched by the raw-path
/// fallback instead, so the column does not duplicate every display name.
fn normalized_search_key(name: &str, grams: &NameGrams) -> Option<String> {
    (grams.normalized != name).then(|| grams.normalized.clone())
}

/// Flushes one batch of scan entries in a single transaction. Files go to
/// `entries` + `entries_fts`; directories only create refresh queue rows.
fn flush_scan_batch(
    connection: &Connection,
    account_id: i64,
    generation: i64,
    entries: &[ListedEntry],
) -> Result<u64, CatalogError> {
    if entries.is_empty() {
        return Ok(0);
    }
    let indexed_at = now_unix();
    let transaction = connection.unchecked_transaction()?;
    let mut files = 0_u64;
    // Borrow the ancestor strings from the batch instead of allocating a copy
    // per row; a 1M-row scan would otherwise allocate millions of duplicates.
    let mut directories: HashSet<&str> = HashSet::new();
    {
        let mut upsert = transaction.prepare_cached(
            "INSERT INTO entries
                 (account_id, path, normalized_name, is_dir, size_bytes, modified_at,
                  indexed_at, generation)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)
             ON CONFLICT (account_id, path) DO UPDATE SET
                 normalized_name = excluded.normalized_name,
                 is_dir = excluded.is_dir,
                 size_bytes = excluded.size_bytes,
                 modified_at = excluded.modified_at,
                 indexed_at = excluded.indexed_at,
                 generation = excluded.generation
             RETURNING id",
        )?;
        let mut fts = transaction
            .prepare_cached("INSERT OR REPLACE INTO entries_fts (rowid, grams) VALUES (?1, ?2)")?;
        let mut dirs = transaction
            .prepare_cached("INSERT OR IGNORE INTO dirs (account_id, path) VALUES (?1, ?2)")?;

        for entry in entries {
            for ancestor in ancestor_dirs(&entry.path) {
                directories.insert(ancestor);
            }
            if entry.is_dir {
                directories.insert(entry.path.as_str());
                continue;
            }
            let name = entry_name(&entry.path);
            let name_grams = NameGrams::new(name);
            let normalized_name = normalized_search_key(name, &name_grams);
            let id: i64 = upsert.query_row(
                params![
                    account_id,
                    entry.path,
                    normalized_name,
                    i64::from(entry.is_dir),
                    size_to_db(entry.size_bytes),
                    entry.modified_at,
                    indexed_at,
                    generation
                ],
                |row| row.get(0),
            )?;
            fts.execute(params![id, name_grams.grams])?;
            files = files.saturating_add(1);
        }
        for directory in directories {
            dirs.execute(params![account_id, directory])?;
        }
    }
    transaction.commit()?;
    Ok(files)
}

/// Applies one successful directory listing: upserts returned children and
/// removes only direct children that were not returned. The caller validates
/// that every entry is a direct child of `directory`.
fn apply_directory_listing(
    connection: &mut Connection,
    account_id: i64,
    generation: i64,
    directory: &str,
    entries: &[ListedEntry],
    now: i64,
) -> Result<(u64, u64), CatalogError> {
    let transaction = connection.transaction()?;
    let indexed_at = now;
    let mut returned_files: HashSet<String> = HashSet::new();
    let mut returned_dirs: HashSet<String> = HashSet::new();
    let mut directories: HashSet<&str> = HashSet::new();
    let mut upserted = 0_u64;
    let mut removed = 0_u64;

    {
        let mut upsert = transaction.prepare_cached(
            "INSERT INTO entries
                 (account_id, path, normalized_name, is_dir, size_bytes, modified_at,
                  indexed_at, generation)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)
             ON CONFLICT (account_id, path) DO UPDATE SET
                 normalized_name = excluded.normalized_name,
                 is_dir = excluded.is_dir,
                 size_bytes = excluded.size_bytes,
                 modified_at = excluded.modified_at,
                 indexed_at = excluded.indexed_at,
                 generation = excluded.generation
             RETURNING id",
        )?;
        let mut fts = transaction
            .prepare_cached("INSERT OR REPLACE INTO entries_fts (rowid, grams) VALUES (?1, ?2)")?;
        let mut dirs = transaction.prepare_cached(
            "INSERT OR IGNORE INTO dirs (account_id, path, last_status) VALUES (?1, ?2, 'never')",
        )?;
        let mut delete_fts_for_path = transaction.prepare_cached(
            "DELETE FROM entries_fts
             WHERE rowid IN (SELECT id FROM entries WHERE account_id = ?1 AND path = ?2)",
        )?;
        let mut delete_entry_for_path = transaction
            .prepare_cached("DELETE FROM entries WHERE account_id = ?1 AND path = ?2")?;

        for entry in entries {
            for ancestor in ancestor_dirs(&entry.path) {
                directories.insert(ancestor);
            }
            if entry.is_dir {
                returned_dirs.insert(entry.path.clone());
                directories.insert(entry.path.as_str());
                // Kind changed from file to directory: drop the stale file row.
                delete_fts_for_path.execute(params![account_id, entry.path])?;
                delete_entry_for_path.execute(params![account_id, entry.path])?;
            } else {
                returned_files.insert(entry.path.clone());
                // Kind changed from directory to file: drop the old subtree.
                removed = removed.saturating_add(remove_directory_subtree(
                    &transaction,
                    account_id,
                    &entry.path,
                )?);
                let name_grams = NameGrams::new(entry_name(&entry.path));
                let normalized_name = normalized_search_key(entry_name(&entry.path), &name_grams);
                let id: i64 = upsert.query_row(
                    params![
                        account_id,
                        entry.path,
                        normalized_name,
                        0_i64,
                        size_to_db(entry.size_bytes),
                        entry.modified_at,
                        indexed_at,
                        generation
                    ],
                    |row| row.get(0),
                )?;
                fts.execute(params![id, name_grams.grams])?;
                upserted = upserted.saturating_add(1);
            }
        }
        for directory_to_queue in directories {
            dirs.execute(params![account_id, directory_to_queue])?;
        }
    }

    // Find direct children that existed before this successful listing.
    let existing_files = direct_children(&transaction, account_id, directory, true)?;
    let existing_dirs = direct_children(&transaction, account_id, directory, false)?;

    for path in existing_files {
        if !returned_files.contains(&path) {
            removed = removed.saturating_add(delete_single_entry(&transaction, account_id, &path)?);
        }
    }
    for path in existing_dirs {
        if path != directory && !returned_dirs.contains(&path) {
            removed =
                removed.saturating_add(remove_directory_subtree(&transaction, account_id, &path)?);
        }
    }

    transaction.execute(
        "INSERT INTO dirs (account_id, path, last_listed_at, last_status)
         VALUES (?1, ?2, ?3, 'ok')
         ON CONFLICT (account_id, path) DO UPDATE SET
             last_listed_at = excluded.last_listed_at,
             last_status = 'ok'",
        params![account_id, directory, now],
    )?;
    // Browse/refresh can insert or delete rows outside a scan; keep the account
    // snapshot and the search freshness flags consistent with `entries`.
    transaction.execute(
        "UPDATE accounts
         SET entry_count = (SELECT COUNT(*) FROM entries WHERE account_id = ?1)
         WHERE id = ?1",
        params![account_id],
    )?;
    transaction.commit()?;
    Ok((upserted, removed))
}

/// Existing direct-child file entries or directory rows under `directory`.
fn direct_children(
    connection: &Connection,
    account_id: i64,
    directory: &str,
    files: bool,
) -> Result<Vec<String>, CatalogError> {
    let mut children = Vec::new();
    if directory.is_empty() {
        if files {
            let mut statement = connection.prepare(
                "SELECT path FROM entries WHERE account_id = ?1 AND instr(path, '/') = 0",
            )?;
            let rows = statement.query_map(params![account_id], |row| row.get::<_, String>(0))?;
            children.extend(rows.collect::<Result<Vec<_>, _>>()?);
        } else {
            let mut statement = connection.prepare(
                "SELECT path FROM dirs WHERE account_id = ?1 AND path <> '' AND instr(path, '/') = 0",
            )?;
            let rows = statement.query_map(params![account_id], |row| row.get::<_, String>(0))?;
            children.extend(rows.collect::<Result<Vec<_>, _>>()?);
        }
        return Ok(children);
    }

    let (lower, upper) = subtree_bounds(directory);
    if files {
        let mut statement = connection.prepare(
            "SELECT path FROM entries
             WHERE account_id = ?1 AND path >= ?2 AND path < ?3",
        )?;
        let rows = statement.query_map(params![account_id, lower, upper], |row| {
            row.get::<_, String>(0)
        })?;
        for path in rows.collect::<Result<Vec<_>, _>>()? {
            if direct_child_name(&path, directory).is_some() {
                children.push(path);
            }
        }
    } else {
        let mut statement = connection.prepare(
            "SELECT path FROM dirs
             WHERE account_id = ?1 AND path >= ?2 AND path < ?3 AND path <> ?4",
        )?;
        let rows = statement.query_map(params![account_id, lower, upper, directory], |row| {
            row.get::<_, String>(0)
        })?;
        for path in rows.collect::<Result<Vec<_>, _>>()? {
            if direct_child_name(&path, directory).is_some() {
                children.push(path);
            }
        }
    }
    Ok(children)
}

fn subtree_bounds(directory: &str) -> (String, String) {
    let lower = format!("{directory}/");
    let upper = format!("{lower}\u{10FFFF}");
    (lower, upper)
}

fn delete_single_entry(
    transaction: &rusqlite::Transaction<'_>,
    account_id: i64,
    path: &str,
) -> Result<u64, CatalogError> {
    transaction.execute(
        "DELETE FROM entries_fts
         WHERE rowid IN (SELECT id FROM entries WHERE account_id = ?1 AND path = ?2)",
        params![account_id, path],
    )?;
    let deleted = transaction.execute(
        "DELETE FROM entries WHERE account_id = ?1 AND path = ?2",
        params![account_id, path],
    )?;
    Ok(deleted as u64)
}

/// Deletes a directory row and every descendant entry/directory row. The file
/// entry at `directory` itself is untouched (callers handle kind transitions).
fn remove_directory_subtree(
    transaction: &rusqlite::Transaction<'_>,
    account_id: i64,
    directory: &str,
) -> Result<u64, CatalogError> {
    let (lower, upper) = subtree_bounds(directory);
    transaction.execute(
        "DELETE FROM entries_fts
         WHERE rowid IN (SELECT id FROM entries
                         WHERE account_id = ?1 AND path >= ?2 AND path < ?3)",
        params![account_id, lower, upper],
    )?;
    let removed = transaction.execute(
        "DELETE FROM entries WHERE account_id = ?1 AND path >= ?2 AND path < ?3",
        params![account_id, lower, upper],
    )?;
    transaction.execute(
        "DELETE FROM dirs
         WHERE account_id = ?1 AND (path = ?2 OR (path >= ?3 AND path < ?4))",
        params![account_id, directory, lower, upper],
    )?;
    Ok(removed as u64)
}

/// A debug-only redaction audit for the scan types: they must never carry a
/// filename, path or query.
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reports_contain_counts_only() {
        let report = ScanReport {
            status: ScanStatus::Complete,
            generation: 1,
            entries_seen: 10,
            files_indexed: 10,
            skipped_entries: 0,
            limit_hit: None,
            error_kind: None,
            deleted_stale_rows: 0,
            elapsed: Duration::from_millis(1),
        };
        let debug = format!("{report:?}");
        assert!(!debug.contains("会议纪要"));
        assert!(!debug.contains(".pdf"));

        let options = RefreshOptions {
            account: Some("Private Account".to_owned()),
            current_directory: Some(("Private Account".to_owned(), "Secret/Project".to_owned())),
            ..RefreshOptions::default()
        };
        let debug = format!("{options:?}");
        assert!(!debug.contains("Private Account"));
        assert!(!debug.contains("Secret/Project"));
    }

    #[test]
    fn account_name_validation_allows_rclone_spaces_plus_and_at() {
        for good in [
            "Google Drive",
            "Work+Backup",
            "me@home",
            "olyvo_drive_1",
            "会议",
        ] {
            assert!(validate_account_name(good).is_ok(), "{good}");
        }
        for bad in ["", "a:b", "a/b", "a\\b", "a\nb"] {
            assert_eq!(
                validate_account_name(bad).unwrap_err().kind(),
                CatalogErrorKind::InvalidAccount
            );
        }
    }

    #[test]
    fn account_staleness_uses_last_successful_scan() {
        let snapshot = AccountSnapshot {
            id: 1,
            remote: "drive".to_owned(),
            enabled: true,
            status: AccountStatus::Complete,
            scan_error: None,
            generation: 1,
            entry_count: 1,
            created_at: 0,
            last_scan_started_at: Some(100),
            last_scan_finished_at: Some(1_000),
        };
        assert!(!snapshot.is_stale(1_000 + 60, 24 * 60 * 60));
        assert!(snapshot.is_stale(1_000 + 2 * 24 * 60 * 60, 24 * 60 * 60));
        assert!(snapshot.is_stale(1_000_000, 0));
    }

    #[test]
    fn subtree_bounds_cover_descendants_only() {
        let (lower, upper) = subtree_bounds("a");
        assert_eq!(lower, "a/");
        assert!("a/b" >= lower.as_str());
        assert!("a/b" < upper.as_str());
        assert!("a" < lower.as_str());
        assert!("b" > upper.as_str());
    }
}
