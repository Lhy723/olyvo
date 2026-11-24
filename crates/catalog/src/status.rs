//! Read-only aggregate status for the local catalog.
//!
//! Status is a diagnostic path, not an open path: it never creates the data
//! directory or database, never migrates the schema, never marks interrupted
//! scans as partial and never writes index rows. The connection is read-only
//! with `query_only`, and the returned snapshot contains counts, flags and
//! timestamps only, so it can be printed or logged without exposing a
//! filename, path or query.
//!
//! A cleanly closed catalog has no `-wal`/`-shm`. That case is opened with
//! `immutable=1` so SQLite does not recreate the sidecars just to read the
//! main database. When a live writer has a WAL, the existing sidecars are read
//! with a normal read-only handle; no new rows are written either way.

use crate::{
    APPLICATION_ID, Catalog, CatalogError, CatalogErrorKind, DATABASE_FILE_NAME, SCHEMA_VERSION,
    STALE_ACCOUNT_AGE_SECS, db::now_unix,
};
use rusqlite::{Connection, OpenFlags, OptionalExtension, params};
use std::{
    fmt, fs, io,
    path::{Path, PathBuf},
};

/// How many accounts are in each persisted scan state. Counts only.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct AccountStatusCounts {
    pub never: u64,
    pub running: u64,
    pub complete: u64,
    pub partial: u64,
    pub cancelled: u64,
    pub error: u64,
}

impl AccountStatusCounts {
    pub fn total(self) -> u64 {
        self.never
            .saturating_add(self.running)
            .saturating_add(self.complete)
            .saturating_add(self.partial)
            .saturating_add(self.cancelled)
            .saturating_add(self.error)
    }
}

/// Aggregate, read-only catalog status.
///
/// The snapshot deliberately carries no account names, indexed paths or query
/// text. `partial_accounts` and `stale_accounts` mirror the
/// `SearchResponse::partial` / `SearchResponse::stale` banners: both only count
/// accounts that already have indexed rows.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CatalogStatus {
    /// Size of `catalog.sqlite3` in bytes at read time; sidecars are excluded.
    pub database_bytes: u64,
    pub indexing_enabled: bool,
    pub accounts: u64,
    pub enabled_accounts: u64,
    pub entries: u64,
    pub dirs: u64,
    pub status_counts: AccountStatusCounts,
    /// Most recent scan start across accounts.
    pub last_scan_started_at: Option<i64>,
    /// Most recent **successful** completion across accounts.
    pub last_scan_finished_at: Option<i64>,
    /// Accounts with indexed rows whose last scan was not `complete`.
    pub partial_accounts: u64,
    /// Accounts with indexed rows whose last successful scan is missing or
    /// older than [`STALE_ACCOUNT_AGE_SECS`].
    pub stale_accounts: u64,
}

impl CatalogStatus {
    pub fn is_partial(&self) -> bool {
        self.partial_accounts > 0
    }

    pub fn is_stale(&self) -> bool {
        self.stale_accounts > 0
    }
}

impl Catalog {
    /// Reads aggregate status without creating, migrating or writing anything.
    ///
    /// A missing database returns [`CatalogErrorKind::Missing`]; an unreadable
    /// or non-Olyvo database returns `Database`, `Schema` or
    /// `UnsupportedVersion`. Callers must not substitute `Catalog::open` for
    /// this path when they only want diagnostics: `open` creates and migrates.
    pub fn read_status(data_dir: impl AsRef<Path>) -> Result<CatalogStatus, CatalogError> {
        let database = data_dir.as_ref().join(DATABASE_FILE_NAME);
        let metadata = match fs::metadata(&database) {
            Ok(metadata) => metadata,
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                return Err(CatalogError::new(CatalogErrorKind::Missing));
            }
            Err(error) => return Err(CatalogError::from(error)),
        };
        if !metadata.is_file() {
            return Err(CatalogError::new(CatalogErrorKind::Io));
        }

        let connection = open_read_only(&database)?;
        validate_schema(&connection)?;
        read_status(&connection, metadata.len())
    }

    /// Reads direct-child entries for one directory from the existing local
    /// catalog without creating, migrating, writing, or contacting any remote.
    ///
    /// Returns `Ok(None)` when indexing is disabled, the database/account does
    /// not exist, or neither a scan nor a prior listing populated `directory`.
    pub fn read_directory_snapshot(
        data_dir: impl AsRef<Path>,
        remote: &str,
        directory: &str,
    ) -> Result<Option<Vec<DirectorySnapshotEntry>>, CatalogError> {
        let database = data_dir.as_ref().join(DATABASE_FILE_NAME);
        let Ok(metadata) = fs::metadata(&database) else {
            return Ok(None);
        };
        if !metadata.is_file() {
            return Ok(None);
        }
        let connection = match open_read_only(&database) {
            Ok(conn) => conn,
            Err(_) => return Ok(None),
        };
        if validate_schema(&connection).is_err() {
            return Ok(None);
        }
        read_directory_children(&connection, remote, directory)
    }
}

/// One direct child returned from the read-only local catalog snapshot.
/// Redacted in `Debug` so filenames never leak through diagnostic formatting.
#[derive(Clone, PartialEq, Eq)]
pub struct DirectorySnapshotEntry {
    pub name: String,
    pub is_dir: bool,
    pub size_bytes: Option<u64>,
    pub modified_at: Option<i64>,
}

impl fmt::Debug for DirectorySnapshotEntry {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("DirectorySnapshotEntry")
            .field("is_dir", &self.is_dir)
            .field("size_bytes", &self.size_bytes)
            .field("modified_at", &self.modified_at)
            .finish_non_exhaustive()
    }
}

fn read_directory_children(
    connection: &Connection,
    remote: &str,
    directory: &str,
) -> Result<Option<Vec<DirectorySnapshotEntry>>, CatalogError> {
    let indexing_enabled = connection
        .query_row(
            "SELECT value FROM meta WHERE key = 'indexing_enabled'",
            [],
            |row| row.get::<_, String>(0),
        )
        .optional()?
        .is_some_and(|value| value == "1");
    if !indexing_enabled {
        return Ok(None);
    }

    let account = connection
        .query_row(
            "SELECT id, enabled, scan_status, entry_count FROM accounts WHERE rclone_name = ?1",
            params![remote],
            |row| {
                Ok((
                    row.get::<_, i64>(0)?,
                    row.get::<_, i64>(1)? != 0,
                    row.get::<_, String>(2)?,
                    row.get::<_, i64>(3)?,
                ))
            },
        )
        .optional()?;
    let Some((account_id, enabled, scan_status, entry_count)) = account else {
        return Ok(None);
    };
    if !enabled {
        return Ok(None);
    }

    let dir_clean = directory.trim_matches('/');
    let dir_listed_ok = connection
        .query_row(
            "SELECT last_status FROM dirs WHERE account_id = ?1 AND path = ?2",
            params![account_id, dir_clean],
            |row| row.get::<_, String>(0),
        )
        .optional()?
        .is_some_and(|status| status == "ok");
    let has_usable_scan = matches!(scan_status.as_str(), "complete" | "partial") && entry_count > 0;
    if !dir_listed_ok && !has_usable_scan {
        return Ok(None);
    }

    let mut items = Vec::new();
    let mut seen_dirs = std::collections::HashSet::new();

    if dir_clean.is_empty() {
        let mut dir_stmt = connection.prepare(
            "SELECT path FROM dirs
             WHERE account_id = ?1 AND path <> '' AND instr(path, '/') = 0",
        )?;
        let dir_rows = dir_stmt.query_map(params![account_id], |row| row.get::<_, String>(0))?;
        for path in dir_rows {
            let name = path?;
            if seen_dirs.insert(name.clone()) {
                items.push(DirectorySnapshotEntry {
                    name,
                    is_dir: true,
                    size_bytes: None,
                    modified_at: None,
                });
            }
        }
        let mut file_stmt = connection.prepare(
            "SELECT path, size_bytes, modified_at FROM entries
             WHERE account_id = ?1 AND instr(path, '/') = 0",
        )?;
        let file_rows = file_stmt.query_map(params![account_id], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, Option<i64>>(1)?,
                row.get::<_, Option<i64>>(2)?,
            ))
        })?;
        for row in file_rows {
            let (name, size, modified_at) = row?;
            items.push(DirectorySnapshotEntry {
                name,
                is_dir: false,
                size_bytes: size.and_then(|v| u64::try_from(v).ok()),
                modified_at,
            });
        }
    } else {
        let lower = format!("{dir_clean}/");
        let upper = format!("{lower}\u{10FFFF}");
        let mut dir_stmt = connection.prepare(
            "SELECT path FROM dirs
             WHERE account_id = ?1 AND path >= ?2 AND path < ?3 AND path <> ?4",
        )?;
        let dir_rows = dir_stmt.query_map(params![account_id, lower, upper, dir_clean], |row| {
            row.get::<_, String>(0)
        })?;
        for path in dir_rows {
            let path = path?;
            if let Some(child) = crate::listing::direct_child_name(&path, dir_clean)
                && seen_dirs.insert(child.to_owned())
            {
                items.push(DirectorySnapshotEntry {
                    name: child.to_owned(),
                    is_dir: true,
                    size_bytes: None,
                    modified_at: None,
                });
            }
        }
        let mut file_stmt = connection.prepare(
            "SELECT path, size_bytes, modified_at FROM entries
             WHERE account_id = ?1 AND path >= ?2 AND path < ?3",
        )?;
        let file_rows = file_stmt.query_map(params![account_id, lower, upper], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, Option<i64>>(1)?,
                row.get::<_, Option<i64>>(2)?,
            ))
        })?;
        for row in file_rows {
            let (path, size, modified_at) = row?;
            if let Some(child) = crate::listing::direct_child_name(&path, dir_clean) {
                items.push(DirectorySnapshotEntry {
                    name: child.to_owned(),
                    is_dir: false,
                    size_bytes: size.and_then(|v| u64::try_from(v).ok()),
                    modified_at,
                });
            }
        }
    }

    Ok(Some(items))
}

pub(crate) fn open_read_only(database: &Path) -> Result<Connection, CatalogError> {
    // A cleanly closed catalog has no `-wal`: open it with `immutable=1` so
    // SQLite does not recreate `-wal`/`-shm` just to read the main database.
    // A live writer leaves both sidecars; read them with a plain read-only
    // connection. A WAL with no `-shm` needs recovery, which a read-only
    // diagnostic must not attempt (it would write); report it instead.
    let wal = sidecar_path(database, "-wal");
    let shm = sidecar_path(database, "-shm");
    let connection = if wal.exists() {
        if !shm.exists() {
            return Err(CatalogError::new(CatalogErrorKind::Database));
        }
        Connection::open_with_flags(database, OpenFlags::SQLITE_OPEN_READ_ONLY)?
    } else {
        match immutable_uri(database) {
            Some(uri) => Connection::open_with_flags(
                uri,
                OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_URI,
            )?,
            None => Connection::open_with_flags(database, OpenFlags::SQLITE_OPEN_READ_ONLY)?,
        }
    };
    connection.execute_batch(
        "PRAGMA busy_timeout = 5000;
         PRAGMA query_only = ON;",
    )?;
    Ok(connection)
}

/// Builds `file:...?immutable=1` for the no-WAL case. `None` means the path is
/// not representable as a UTF-8 URI; the caller falls back to a plain
/// read-only open.
fn immutable_uri(database: &Path) -> Option<String> {
    let raw = database.to_str()?;
    #[cfg(windows)]
    let raw = raw.replace('\\', "/");
    let mut uri = String::from("file:");
    if !raw.starts_with('/') {
        uri.push('/');
    }
    for ch in raw.chars() {
        match ch {
            '%' => uri.push_str("%25"),
            '?' => uri.push_str("%3F"),
            '#' => uri.push_str("%23"),
            ch if ch.is_control() => return None,
            ch if ch.is_ascii() => uri.push(ch),
            ch => {
                let mut buffer = [0_u8; 4];
                for byte in ch.encode_utf8(&mut buffer).bytes() {
                    uri.push_str(&format!("%{byte:02X}"));
                }
            }
        }
    }
    uri.push_str("?immutable=1");
    Some(uri)
}

fn sidecar_path(database: &Path, suffix: &str) -> PathBuf {
    let mut name = database.as_os_str().to_os_string();
    name.push(suffix);
    PathBuf::from(name)
}

pub(crate) fn validate_schema(connection: &Connection) -> Result<(), CatalogError> {
    let application_id: i64 =
        connection.pragma_query_value(None, "application_id", |row| row.get(0))?;
    let user_version: i64 =
        connection.pragma_query_value(None, "user_version", |row| row.get(0))?;
    if application_id != APPLICATION_ID {
        return Err(CatalogError::new(CatalogErrorKind::Schema));
    }
    if user_version > SCHEMA_VERSION {
        return Err(CatalogError::new(CatalogErrorKind::UnsupportedVersion));
    }
    if user_version != SCHEMA_VERSION {
        // Status must not run the migration (or take the pre-upgrade backup).
        return Err(CatalogError::new(CatalogErrorKind::Schema));
    }
    Ok(())
}

fn read_status(
    connection: &Connection,
    database_bytes: u64,
) -> Result<CatalogStatus, CatalogError> {
    let indexing_enabled = connection
        .query_row(
            "SELECT value FROM meta WHERE key = 'indexing_enabled'",
            [],
            |row| row.get::<_, String>(0),
        )
        .optional()?
        .is_some_and(|value| value == "1");
    let accounts = count_query(connection, "SELECT COUNT(*) FROM accounts")?;
    let enabled_accounts = count_query(
        connection,
        "SELECT COUNT(*) FROM accounts WHERE enabled = 1",
    )?;
    let entries = count_query(connection, "SELECT COUNT(*) FROM entries")?;
    let dirs = count_query(connection, "SELECT COUNT(*) FROM dirs")?;
    let status_counts = connection.query_row(
        "SELECT
             COUNT(CASE WHEN scan_status = 'never' THEN 1 END),
             COUNT(CASE WHEN scan_status = 'running' THEN 1 END),
             COUNT(CASE WHEN scan_status = 'complete' THEN 1 END),
             COUNT(CASE WHEN scan_status = 'partial' THEN 1 END),
             COUNT(CASE WHEN scan_status = 'cancelled' THEN 1 END),
             COUNT(CASE WHEN scan_status = 'error' THEN 1 END)
         FROM accounts",
        [],
        |row| {
            Ok(AccountStatusCounts {
                never: count_column(row, 0)?,
                running: count_column(row, 1)?,
                complete: count_column(row, 2)?,
                partial: count_column(row, 3)?,
                cancelled: count_column(row, 4)?,
                error: count_column(row, 5)?,
            })
        },
    )?;
    let (last_scan_started_at, last_scan_finished_at) = connection.query_row(
        "SELECT MAX(last_scan_started_at), MAX(last_scan_finished_at) FROM accounts",
        [],
        |row| Ok((row.get(0)?, row.get(1)?)),
    )?;
    let partial_accounts = count_query(
        connection,
        "SELECT COUNT(*) FROM accounts
         WHERE entry_count > 0 AND scan_status NOT IN ('complete', 'never')",
    )?;
    let stale_threshold = now_unix().saturating_sub(STALE_ACCOUNT_AGE_SECS);
    let stale_accounts = connection.query_row(
        "SELECT COUNT(*) FROM accounts
         WHERE entry_count > 0
           AND (last_scan_finished_at IS NULL OR last_scan_finished_at < ?1)",
        params![stale_threshold],
        |row| count_column(row, 0),
    )?;

    Ok(CatalogStatus {
        database_bytes,
        indexing_enabled,
        accounts,
        enabled_accounts,
        entries,
        dirs,
        status_counts,
        last_scan_started_at,
        last_scan_finished_at,
        partial_accounts,
        stale_accounts,
    })
}

fn count_query(connection: &Connection, sql: &str) -> Result<u64, CatalogError> {
    connection
        .query_row(sql, [], |row| count_column(row, 0))
        .map_err(Into::into)
}

fn count_column(row: &rusqlite::Row<'_>, index: usize) -> rusqlite::Result<u64> {
    let value: i64 = row.get(index)?;
    Ok(value.max(0) as u64)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn status_structs_contain_no_names_paths_or_queries() {
        let status = CatalogStatus {
            database_bytes: 1,
            indexing_enabled: true,
            accounts: 1,
            enabled_accounts: 1,
            entries: 10,
            dirs: 2,
            status_counts: AccountStatusCounts {
                complete: 1,
                ..AccountStatusCounts::default()
            },
            last_scan_started_at: Some(100),
            last_scan_finished_at: Some(101),
            partial_accounts: 0,
            stale_accounts: 0,
        };
        let debug = format!("{status:?}");
        assert!(!debug.contains("会议纪要"));
        assert!(!debug.contains("PRIVATE-SENTINEL"));
        assert_eq!(status.status_counts.total(), 1);
    }

    #[test]
    fn read_directory_snapshot_returns_direct_children_when_indexed_and_redacts_debug() {
        let dir =
            std::env::temp_dir().join(format!("olyvo-catalog-dir-snap-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();

        // Missing DB returns None cleanly without creating any file.
        assert_eq!(
            Catalog::read_directory_snapshot(&dir, "drive", "").unwrap(),
            None
        );
        assert!(!dir.join(DATABASE_FILE_NAME).exists());

        let mut catalog = Catalog::open(&dir).unwrap();
        catalog.set_indexing_enabled(true).unwrap();
        catalog.register_account("drive").unwrap();
        catalog.set_account_enabled("drive", true).unwrap();
        drop(catalog);

        // The browse upsert writes through its own short-lived connection.
        Catalog::upsert_directory(
            &dir,
            "drive",
            "Photos",
            &[
                crate::ListedEntry::file("Photos/PRIVATE-SENTINEL.jpg", Some(42), Some(100)),
                crate::ListedEntry::directory("Photos/2026"),
            ],
            1_700_000_000,
        )
        .expect("recorded directory");

        let rows = Catalog::read_directory_snapshot(&dir, "drive", "Photos")
            .unwrap()
            .expect("recorded directory must yield snapshot");
        assert_eq!(rows.len(), 2);
        assert!(rows.iter().any(|r| r.name == "2026" && r.is_dir));
        assert!(
            rows.iter()
                .any(|r| r.name == "PRIVATE-SENTINEL.jpg" && !r.is_dir && r.size_bytes == Some(42))
        );
        let debug = format!("{rows:?}");
        assert!(!debug.contains("PRIVATE-SENTINEL"));
        assert!(
            Catalog::read_directory_snapshot(&dir, "drive", "UnlistedDir")
                .unwrap()
                .is_none()
        );
        let _ = fs::remove_dir_all(&dir);
    }
}
