//! Local, opt-in filename metadata catalog.
//!
//! `olyvo-catalog` owns the SQLite/FTS5 schema, the application-level NFKC +
//! CJK bigram grammar, the query builder, the bounded scan/refresh state
//! machine and the local index lifecycle. It never lists remotes itself: the
//! caller injects a [`ListingSource`] (W4B wires the rclone adapter), so this
//! crate has no network, rclone or GPUI dependency.
//!
//! Privacy defaults are enforced here, not only in the UI:
//!
//! - global indexing and every account are off by default; a scan before both
//!   opt-ins returns [`CatalogErrorKind::NotOptedIn`] without touching the
//!   source;
//! - only filename metadata is stored (remote-relative path, kind, size,
//!   modification time, indexed time, generation) — no content, MIME, hash or
//!   thumbnails;
//! - the data directory is `0700`, the database is pre-created `0600` before
//!   SQLite opens it, and existing files are corrected on open;
//! - scan/report types contain counts and enum tokens only, so they can be
//!   logged without leaking queries, filenames or paths;
//! - [`Catalog::clear`] deletes the database, `-wal` and `-shm` and recreates
//!   an empty `0600` database;
//! - [`Catalog::prune_removed_accounts`] and [`Catalog::compact_database`] are
//!   explicit maintenance only: both refuse to run during an active scan,
//!   preserve `0700`/`0600`, and are never triggered by open, scan or idle reclaim;
//! - [`Catalog::read_status`] opens an existing database read-only, never
//!   creates, migrates or repairs it, and returns aggregate counts only;
//! - [`Catalog::upsert_directory`] applies one browse listing to the index
//!   without creating, migrating or rescanning anything, and only for an
//!   account that opted in and is not mid-scan;
//! - [`Catalog::recent_files`] reads the newest indexed rows through the
//!   `query_only` connection, never scans or writes, and reports freshness
//!   flags so a partial/stale index is never presented as a complete history;
//! - [`Catalog::read_insights`] aggregates kind totals, the biggest files and
//!   duplicate candidates from the same read-only snapshot, answers an empty
//!   snapshot instead of an error when the index is missing or indexing is off,
//!   and offers no dedupe/removal path at all.
//!
//! [`Catalog::open`] expects the Olyvo data directory; platform path discovery
//! and the shared `ensure_data_dir()` helper belong to the composition root
//! (W1B/M9), not to this crate.

mod db;
mod error;
mod grams;
mod insights;
mod listing;
mod recent;
mod scan;
mod search;
mod status;

pub use db::{APPLICATION_ID, Catalog, CatalogReader, SCHEMA_VERSION};
pub use error::{CatalogError, CatalogErrorKind};
pub use grams::{NameGrams, NormalizedQuery, normalize};
pub use insights::{
    DEFAULT_DUPLICATE_GROUPS, DEFAULT_LARGEST_FILES, DuplicateCandidates, DuplicateCopy,
    DuplicateGroup, FileKind, KindTotals, LargestFile, LargestFiles, MAX_DUPLICATE_COPIES,
    MAX_DUPLICATE_GROUPS, MAX_LARGEST_FILES, StorageInsights, TypeBreakdown,
};
pub use listing::{
    CancelToken, EntryFlow, ListedEntry, ListingSource, ProbeOutcome, ScanLimits, ScanRequest,
};
pub use recent::{MAX_RECENT_FILES, RecentFile, RecentFilesResponse};
pub use scan::{
    AccountSnapshot, AccountStatus, DirectoryUpsert, IndexStats, IndexedEntry, PruneReport,
    RefreshOptions, RefreshReport, ScanLimit, ScanReport, ScanStatus, UpsertSkip,
};
pub use search::{
    MAX_RESULTS, QueryFilter, QueryFilterKey, QueryFilterToken, RankTier, STALE_ACCOUNT_AGE_SECS,
    SearchHit, SearchOptions, SearchResponse, parse_query_filters, parse_size,
};
pub use status::{AccountStatusCounts, CatalogStatus, DirectorySnapshotEntry};

/// Canonical file name of the catalog database inside the data directory.
pub const DATABASE_FILE_NAME: &str = "catalog.sqlite3";
/// Suffixes SQLite may create next to the database; clear must remove them too.
pub const DATABASE_SIDECAR_SUFFIXES: [&str; 2] = ["-wal", "-shm"];
