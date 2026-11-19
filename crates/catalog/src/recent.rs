//! Read-only "recently modified" view over the local filename index.
//!
//! `Catalog::recent_files` answers the Home/Recent question "which indexed
//! files changed most recently?" without scanning, writing or contacting a
//! provider. It uses the read-only `query_only` connection, so it cannot create
//! rows, advance a generation or start a refresh.
//!
//! Ordering is by the effective modification time
//! (`COALESCE(modified_at, indexed_at)`) descending. A provider that does not
//! report a modification time falls back to the time the row was indexed, which
//! is real local metadata, never a fabricated timestamp. Ties break by account
//! name and then path so the list is stable between calls.
//!
//! The result contains real index rows only: account, remote-relative path,
//! kind, size when the provider reported one, and both timestamps. The
//! `partial`/`stale` flags mirror [`crate::SearchResponse`] so Home can label an
//! incomplete index honestly instead of presenting it as a full history.
//!
//! There is no index on the sort key (that needs a schema migration, which this
//! read path deliberately does not perform), so SQLite sorts the `entries`
//! table for the query. The returned rows stay bounded by
//! [`MAX_RECENT_FILES`]; if Home startup performance at a million rows becomes
//! a problem, add a covering index in a separate migration task.

use crate::{Catalog, CatalogError};
use rusqlite::params;

/// Maximum rows `recent_files` returns, matching the search presentation cap.
pub const MAX_RECENT_FILES: usize = 200;

/// One indexed file ordered by effective modification time.
///
/// `account` and `path` are sensitive; the manual `Debug` implementation prints
/// only lengths, and callers must never log the values themselves.
#[derive(Clone, PartialEq, Eq)]
pub struct RecentFile {
    /// rclone remote name the row belongs to.
    pub account: String,
    /// Remote-relative path with `/` separators.
    pub path: String,
    /// `true` only for a directory row; the MVP indexes files only.
    pub is_dir: bool,
    /// Size when the provider reported it; never guessed.
    pub size_bytes: Option<u64>,
    /// Provider modification time in Unix seconds, when reported.
    pub modified_at: Option<i64>,
    /// Local time the row was last indexed, in Unix seconds.
    pub indexed_at: i64,
}

impl RecentFile {
    /// The timestamp this row was ordered by: `modified_at` when present,
    /// otherwise the local `indexed_at` fallback.
    pub fn effective_modified_at(&self) -> i64 {
        self.modified_at.unwrap_or(self.indexed_at)
    }
}

impl std::fmt::Debug for RecentFile {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("RecentFile")
            .field("account_len", &self.account.chars().count())
            .field("path_len", &self.path.chars().count())
            .field("is_dir", &self.is_dir)
            .field("size_bytes", &self.size_bytes)
            .field("modified_at", &self.modified_at)
            .field("indexed_at", &self.indexed_at)
            .finish()
    }
}

/// Bounded recent-files result plus the honesty flags Home needs.
///
/// `files` may be empty for an empty index or a zero limit; it is never padded
/// with placeholder or demo rows. `Debug` prints only counts and flags.
#[derive(Clone, PartialEq, Eq)]
pub struct RecentFilesResponse {
    /// Newest rows first, capped at [`MAX_RECENT_FILES`].
    pub files: Vec<RecentFile>,
    /// More rows exist beyond the requested limit.
    pub truncated: bool,
    /// Some indexed account is running/partial/cancelled/error.
    pub partial: bool,
    /// An account with rows has never completed a scan, or is older than
    /// [`crate::STALE_ACCOUNT_AGE_SECS`].
    pub stale: bool,
}

impl std::fmt::Debug for RecentFilesResponse {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("RecentFilesResponse")
            .field("files", &self.files.len())
            .field("truncated", &self.truncated)
            .field("partial", &self.partial)
            .field("stale", &self.stale)
            .finish()
    }
}

impl Catalog {
    pub fn recent_files(&self, limit: usize) -> Result<RecentFilesResponse, CatalogError> {
        self.reader.recent_files(limit)
    }
}

impl crate::CatalogReader {
    /// Returns the most recently modified indexed files, newest first.
    ///
    /// This is a pure read over an already-open catalog: it never creates the
    /// database (open does that), never scans, refreshes or writes, and never
    /// touches a provider. `limit` is clamped to [`MAX_RECENT_FILES`]; `0`
    /// returns no rows but still reports the index freshness flags.
    pub fn recent_files(&self, limit: usize) -> Result<RecentFilesResponse, CatalogError> {
        let limit = limit.min(MAX_RECENT_FILES);
        let (partial, stale) = self.freshness_flags()?;
        if limit == 0 {
            return Ok(RecentFilesResponse {
                files: Vec::new(),
                truncated: false,
                partial,
                stale,
            });
        }

        let mut statement = self.read().prepare(
            "SELECT a.rclone_name, e.path, e.is_dir, e.size_bytes,
                    e.modified_at, e.indexed_at
             FROM entries e
             JOIN accounts a ON a.id = e.account_id
             ORDER BY COALESCE(e.modified_at, e.indexed_at) DESC,
                      a.rclone_name ASC,
                      e.path ASC
             LIMIT ?1",
        )?;
        let rows = statement.query_map(params![(limit as i64).saturating_add(1)], |row| {
            Ok(RecentFile {
                account: row.get(0)?,
                path: row.get(1)?,
                is_dir: row.get::<_, i64>(2)? != 0,
                size_bytes: row
                    .get::<_, Option<i64>>(3)?
                    .and_then(|value| u64::try_from(value).ok()),
                modified_at: row.get(4)?,
                indexed_at: row.get(5)?,
            })
        })?;
        let mut files = rows
            .collect::<Result<Vec<_>, _>>()
            .map_err(CatalogError::from)?;
        let truncated = files.len() > limit;
        files.truncate(limit);

        Ok(RecentFilesResponse {
            files,
            truncated,
            partial,
            stale,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recent_types_debug_omits_account_and_path() {
        let file = RecentFile {
            account: "PRIVATE-ACCOUNT-SENTINEL".to_owned(),
            path: "PRIVATE-PATH-SENTINEL/会议纪要.pdf".to_owned(),
            is_dir: false,
            size_bytes: Some(42),
            modified_at: Some(1_700_000_000),
            indexed_at: 1_700_000_001,
        };
        for text in [format!("{file:?}"), format!("{file:#?}")] {
            assert!(!text.contains("PRIVATE-ACCOUNT-SENTINEL"));
            assert!(!text.contains("PRIVATE-PATH-SENTINEL"));
            assert!(!text.contains("会议纪要"));
        }
        assert_eq!(file.effective_modified_at(), 1_700_000_000);

        let undated = RecentFile {
            modified_at: None,
            ..file.clone()
        };
        assert_eq!(undated.effective_modified_at(), 1_700_000_001);

        let response = RecentFilesResponse {
            files: vec![file],
            truncated: true,
            partial: true,
            stale: false,
        };
        let debug = format!("{response:?}");
        assert!(!debug.contains("PRIVATE-ACCOUNT-SENTINEL"));
        assert!(!debug.contains("会议纪要"));
        assert!(debug.contains("truncated"));
    }
}
