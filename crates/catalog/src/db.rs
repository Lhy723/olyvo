//! Database open/migration/permission layer.
//!
//! The catalog database is always a single file in a caller-supplied data
//! directory. The directory is `0700`, the file is pre-created `0600` before
//! SQLite opens it (so WAL/SHM inherit the mode), and existing modes are
//! corrected on every open. Migrations run in a transaction and an upgrade from
//! a non-empty older schema takes a `VACUUM INTO` backup first.

use crate::{CatalogError, CatalogErrorKind, DATABASE_FILE_NAME, DATABASE_SIDECAR_SUFFIXES};
use rusqlite::{Connection, OpenFlags, TransactionBehavior, params};
use std::{
    collections::HashSet,
    ffi::OsString,
    fs::{self, OpenOptions},
    io,
    path::{Path, PathBuf},
    time::{SystemTime, UNIX_EPOCH},
};

const MIGRATION_002: &str = include_str!("../migrations/002_catalog.sql");
const BACKUP_PREFIX: &str = "catalog.sqlite3.backup-";

/// SQLite `application_id` written into the database header. ASCII `OLYV`.
pub const APPLICATION_ID: i64 = 0x4F4C_5956;
/// Catalog schema version stored in `PRAGMA user_version`.
pub const SCHEMA_VERSION: i64 = 2;

/// One catalog handle with a write connection and a read-only connection.
///
/// `rusqlite::Connection` is not `Sync`, so the handle is intended to live on
/// one background worker; the UI must never open the database on its render
/// thread.
pub struct Catalog {
    data_dir: PathBuf,
    database: PathBuf,
    write: Connection,
    pub(crate) reader: CatalogReader,
}

/// A query connection. Opening a snapshot never creates or migrates an index.
/// The deferred transaction pins all statements in a query to one WAL revision.
pub struct CatalogReader(Connection);

impl CatalogReader {
    pub fn snapshot(data_dir: &Path) -> Result<Self, CatalogError> {
        let path = data_dir.join(DATABASE_FILE_NAME);
        if !path.try_exists()? {
            return Err(CatalogError::new(CatalogErrorKind::Missing));
        }
        // Same guarded opener as `read_status`: a cleanly closed index is read
        // through `immutable=1`, so a query never recreates `-wal`/`-shm`.
        let connection = crate::status::open_read_only(&path)?;
        configure_read(&connection)?;
        connection.execute_batch("BEGIN DEFERRED")?;
        crate::status::validate_schema(&connection)?;
        let enabled = crate::scan::read_meta(&connection, "indexing_enabled")?;
        if enabled.as_deref() != Some("1") {
            return Err(CatalogError::new(CatalogErrorKind::NotOptedIn));
        }
        Ok(Self(connection))
    }

    pub(crate) fn read(&self) -> &Connection {
        &self.0
    }

    /// Releases SQLite's per-connection page cache and lookaside memory.
    ///
    /// `PRAGMA shrink_memory` touches no file and writes no row, so it is legal
    /// on this `query_only` snapshot; it is exactly the pragma and nothing else,
    /// which makes it safe to run on an idle connection between queries. A
    /// connection that holds nothing (an empty or already closed index) pays a
    /// single pragma call and reports success.
    pub fn shrink_memory(&self) -> Result<(), CatalogError> {
        self.0.execute_batch("PRAGMA shrink_memory;")?;
        Ok(())
    }

    /// [`CatalogReader::shrink_memory`] for a caller that does not already own a
    /// connection: opens the existing read-only connection, shrinks it and drops
    /// it. Nothing is created, migrated, validated or queried.
    ///
    /// When the index does not exist yet there is nothing to reclaim, and the
    /// caller gets [`CatalogErrorKind::Missing`] back instead of a panic or a
    /// freshly created database.
    pub fn shrink_memory_at(data_dir: &Path) -> Result<(), CatalogError> {
        let path = data_dir.join(DATABASE_FILE_NAME);
        if !path.try_exists()? {
            return Err(CatalogError::new(CatalogErrorKind::Missing));
        }
        let connection = crate::status::open_read_only(&path)?;
        configure_read(&connection)?;
        Self(connection).shrink_memory()
    }
}

impl Catalog {
    /// Opens (or creates) the catalog in `data_dir`, runs migrations and marks
    /// interrupted scans as partial.
    pub fn open(data_dir: impl AsRef<Path>) -> Result<Self, CatalogError> {
        let data_dir = data_dir.as_ref().to_path_buf();
        ensure_private_dir(&data_dir)?;
        let database = data_dir.join(DATABASE_FILE_NAME);
        precreate_private_file(&database)?;

        let mut write = open_connection(&database)?;
        configure_write(&write)?;
        validate_and_migrate(&mut write, &database)?;

        let read = open_connection(&database)?;
        configure_read(&read)?;
        harden_sidecars(&database);

        let mut catalog = Self {
            data_dir,
            database,
            write,
            reader: CatalogReader(read),
        };
        catalog.recover_interrupted_scans()?;
        Ok(catalog)
    }

    pub fn data_dir(&self) -> &Path {
        &self.data_dir
    }

    pub fn database_path(&self) -> &Path {
        &self.database
    }

    pub(crate) fn write(&self) -> &Connection {
        &self.write
    }

    pub(crate) fn write_mut(&mut self) -> &mut Connection {
        &mut self.write
    }

    pub(crate) fn read(&self) -> &Connection {
        self.reader.read()
    }

    /// Deletes the database, WAL, SHM and migration backups, then recreates an
    /// empty database with the default-off opt-in.
    ///
    /// If any file cannot be deleted the error lists its fixed name and the
    /// caller must not claim the data is gone.
    pub fn clear(self) -> Result<Self, CatalogError> {
        let data_dir = self.data_dir.clone();
        drop(self);

        let database = data_dir.join(DATABASE_FILE_NAME);
        let mut remaining: Vec<&'static str> = Vec::new();

        remove_if_present(&database, DATABASE_FILE_NAME, &mut remaining);
        for suffix in DATABASE_SIDECAR_SUFFIXES {
            let path = with_suffix(&database, suffix);
            remove_if_present(&path, sidecar_name(suffix), &mut remaining);
        }
        // Rollback journals can appear after a failed transaction; they also
        // contain index pages and must not survive a clear.
        remove_if_present(
            &with_suffix(&database, "-journal"),
            "catalog.sqlite3-journal",
            &mut remaining,
        );

        // Migration backups contain the same filename metadata. Privacy wins
        // over the migration safety net once the user asks for a clear.
        match fs::read_dir(&data_dir) {
            Ok(entries) => {
                for entry in entries.flatten() {
                    let name = entry.file_name();
                    if name.to_string_lossy().starts_with(BACKUP_PREFIX)
                        && entry.path().is_file()
                        && fs::remove_file(entry.path()).is_err()
                    {
                        remaining.push("catalog.sqlite3.backup-*");
                    }
                }
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(_) => remaining.push("catalog.sqlite3.backup-*"),
        }

        if !remaining.is_empty() {
            remaining.sort_unstable();
            remaining.dedup();
            return Err(CatalogError::clear_failed(remaining));
        }

        Self::open(data_dir)
    }

    pub(crate) fn checkpoint(&self) {
        // A reader may make TRUNCATE a no-op; the WAL is still bounded by the
        // autocheckpoint setting. Never fail a completed scan for this.
        let _ = self.write.execute_batch("PRAGMA wal_checkpoint(TRUNCATE);");
    }

    /// Runs `PRAGMA shrink_memory` on the read-only connection this handle keeps
    /// open between queries: the one that sits idle whenever no search, recent
    /// read or scan is running. Nothing is opened, created or migrated here, so
    /// calling it for an app that never opted in costs nothing.
    pub fn shrink_memory(&self) -> Result<(), CatalogError> {
        self.reader.shrink_memory()
    }

    /// Physically removes accounts that are no longer present in configuration.
    ///
    /// This is an explicit maintenance operation, never part of [`Catalog::open`]
    /// or a scan. The immediate transaction re-checks the persisted scan state
    /// while holding SQLite's write lock, then removes each stale account's FTS
    /// rows before the account row; foreign-key cascades remove its entries and
    /// directories. Active accounts and their rows are untouched.
    ///
    /// Returns the number of removed account rows. Call [`Catalog::compact_database`]
    /// afterwards if the freed pages should also be returned to the filesystem.
    pub fn prune_removed_accounts(
        &mut self,
        active_accounts: &[String],
    ) -> Result<usize, CatalogError> {
        self.harden_maintenance_files()?;
        let active: HashSet<&str> = active_accounts.iter().map(String::as_str).collect();
        let transaction = self
            .write_mut()
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        ensure_no_active_scan(&transaction)?;

        let removed_ids = {
            let mut statement =
                transaction.prepare("SELECT id, rclone_name FROM accounts ORDER BY id")?;
            let rows = statement.query_map([], |row| {
                Ok((row.get::<_, i64>(0)?, row.get::<_, String>(1)?))
            })?;
            let mut removed = Vec::new();
            for row in rows {
                let (id, remote) = row?;
                if !active.contains(remote.as_str()) {
                    removed.push(id);
                }
            }
            removed
        };

        let mut removed_accounts = 0_usize;
        for account_id in removed_ids {
            // entries_fts is contentless and has no trigger: delete its rowids
            // before the cascading account/entries delete, in the same transaction.
            transaction.execute(
                "DELETE FROM entries_fts
                 WHERE rowid IN (SELECT id FROM entries WHERE account_id = ?1)",
                params![account_id],
            )?;
            let deleted =
                transaction.execute("DELETE FROM accounts WHERE id = ?1", params![account_id])?;
            if deleted != 1 {
                return Err(CatalogError::new(CatalogErrorKind::Database));
            }
            removed_accounts = removed_accounts.saturating_add(1);
        }
        transaction.commit()?;
        self.harden_maintenance_files()?;
        Ok(removed_accounts)
    }

    /// Reclaims free SQLite pages with `VACUUM` and returns `(before, after)` bytes.
    ///
    /// Maintenance is explicit and refuses to run while any persisted account is
    /// `running`. Checkpointing before the measurement folds committed deletions
    /// into the main database without deleting their free pages; `VACUUM` then
    /// rebuilds it, and the final checkpoint leaves no recoverable deleted rows in
    /// the WAL. The database, sidecars and data directory remain private.
    pub fn compact_database(&mut self) -> Result<(u64, u64), CatalogError> {
        self.harden_maintenance_files()?;
        ensure_no_active_scan(self.write())?;
        checkpoint_truncate(self.write())?;
        let before = database_bytes(&self.database)?;

        // Re-check immediately before the filesystem-level rewrite. The writable
        // handle is worker-owned, so no scan on this handle can overlap `VACUUM`.
        ensure_no_active_scan(self.write())?;
        self.write().execute_batch("VACUUM;")?;
        checkpoint_truncate(self.write())?;
        let after = database_bytes(&self.database)?;
        self.harden_maintenance_files()?;
        Ok((before, after))
    }

    /// Restores the privacy boundary before and after controlled maintenance.
    fn harden_maintenance_files(&self) -> Result<(), CatalogError> {
        ensure_private_dir(&self.data_dir)?;
        harden_private_file(&self.database)?;
        for suffix in DATABASE_SIDECAR_SUFFIXES {
            let path = with_suffix(&self.database, suffix);
            if path.exists() {
                harden_private_file(&path)?;
            }
        }
        Ok(())
    }
}

fn ensure_no_active_scan(connection: &Connection) -> Result<(), CatalogError> {
    let running: bool = connection.query_row(
        "SELECT EXISTS(SELECT 1 FROM accounts WHERE scan_status = 'running')",
        [],
        |row| row.get(0),
    )?;
    if running {
        Err(CatalogError::new(CatalogErrorKind::ScanRunning))
    } else {
        Ok(())
    }
}

fn checkpoint_truncate(connection: &Connection) -> Result<(), CatalogError> {
    let busy: i64 =
        connection.query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |row| row.get(0))?;
    if busy != 0 {
        return Err(CatalogError::new(CatalogErrorKind::Database));
    }
    Ok(())
}

fn database_bytes(database: &Path) -> Result<u64, CatalogError> {
    Ok(fs::metadata(database)?.len())
}

fn open_connection(database: &Path) -> Result<Connection, CatalogError> {
    let flags = OpenFlags::SQLITE_OPEN_READ_WRITE
        | OpenFlags::SQLITE_OPEN_CREATE
        | OpenFlags::SQLITE_OPEN_URI;
    Connection::open_with_flags(database, flags).map_err(CatalogError::from)
}

/// Opens an **existing** catalog database for writing.
///
/// [`Catalog::open`] is the only path that creates the data directory, lets
/// SQLite create the file and runs migrations. This opener deliberately does
/// none of that, so a best-effort background write can never bring an index
/// into being: a missing file is [`CatalogErrorKind::Missing`], and an older or
/// newer schema is rejected instead of being migrated (or backed up) behind the
/// owning worker's back.
///
/// The pragmas match [`configure_write`] except `journal_mode`: the database is
/// already in WAL mode and switching it is a write this short-lived connection
/// has no business performing.
pub(crate) fn open_existing_for_write(database: &Path) -> Result<Connection, CatalogError> {
    if !database.try_exists()? {
        return Err(CatalogError::new(CatalogErrorKind::Missing));
    }
    let connection = Connection::open_with_flags(
        database,
        OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_URI,
    )?;
    connection.execute_batch(
        "PRAGMA busy_timeout = 5000;
         PRAGMA foreign_keys = ON;
         PRAGMA secure_delete = ON;",
    )?;
    Ok(connection)
}

fn configure_write(connection: &Connection) -> Result<(), CatalogError> {
    connection.execute_batch(
        "PRAGMA busy_timeout = 5000;
         PRAGMA foreign_keys = ON;
         PRAGMA secure_delete = ON;
         PRAGMA synchronous = NORMAL;
         PRAGMA wal_autocheckpoint = 1000;
         PRAGMA cache_size = -32768;
         PRAGMA temp_store = MEMORY;",
    )?;
    connection.pragma_update(None, "journal_mode", "WAL")?;
    Ok(())
}

fn configure_read(connection: &Connection) -> Result<(), CatalogError> {
    connection.execute_batch(
        "PRAGMA busy_timeout = 5000;
         PRAGMA foreign_keys = ON;
         PRAGMA query_only = ON;",
    )?;
    Ok(())
}

fn validate_and_migrate(connection: &mut Connection, database: &Path) -> Result<(), CatalogError> {
    let application_id: i64 =
        connection.pragma_query_value(None, "application_id", |row| row.get(0))?;
    let user_version: i64 =
        connection.pragma_query_value(None, "user_version", |row| row.get(0))?;

    if application_id != 0 && application_id != APPLICATION_ID {
        return Err(CatalogError::new(CatalogErrorKind::Schema));
    }
    if user_version > SCHEMA_VERSION {
        return Err(CatalogError::new(CatalogErrorKind::UnsupportedVersion));
    }
    if application_id == APPLICATION_ID && user_version == 0 {
        return Err(CatalogError::new(CatalogErrorKind::Schema));
    }

    if user_version == 0 {
        if has_user_schema(connection)? {
            return Err(CatalogError::new(CatalogErrorKind::Schema));
        }
        apply_migration(connection)?;
        return Ok(());
    }

    if application_id != APPLICATION_ID {
        return Err(CatalogError::new(CatalogErrorKind::Schema));
    }
    if user_version < SCHEMA_VERSION {
        backup_before_upgrade(connection, database, user_version)?;
        apply_migration(connection)?;
    }
    Ok(())
}

fn has_user_schema(connection: &Connection) -> Result<bool, CatalogError> {
    let count: i64 = connection.query_row(
        "SELECT COUNT(*) FROM sqlite_master
         WHERE type IN ('table', 'view', 'index', 'trigger')
           AND name NOT LIKE 'sqlite_%'",
        [],
        |row| row.get(0),
    )?;
    Ok(count > 0)
}

fn apply_migration(connection: &mut Connection) -> Result<(), CatalogError> {
    let transaction = connection.transaction()?;
    transaction.execute_batch(MIGRATION_002)?;
    transaction.pragma_update(None, "application_id", APPLICATION_ID)?;
    transaction.pragma_update(None, "user_version", SCHEMA_VERSION)?;
    transaction.commit()?;
    Ok(())
}

fn backup_before_upgrade(
    connection: &Connection,
    database: &Path,
    from_version: i64,
) -> Result<PathBuf, CatalogError> {
    let stamp = now_unix();
    let mut attempt = 0_u32;
    let backup = loop {
        let candidate = database.with_file_name(format!(
            "catalog.sqlite3.backup-v{from_version}-{stamp}-{attempt}"
        ));
        if !candidate.exists() {
            break candidate;
        }
        attempt = attempt.saturating_add(1);
    };
    // VACUUM INTO refuses an existing target, so the file cannot be
    // pre-created with 0600. It is created inside the 0700 directory and its
    // mode is tightened immediately below.
    let backup_text = backup.to_string_lossy().into_owned();
    connection.execute("VACUUM INTO ?1", params![backup_text])?;
    harden_private_file(&backup)?;
    Ok(backup)
}

/// Creates the data directory if needed and forces mode `0700` on Unix.
///
/// Catalog intentionally keeps this local instead of depending on
/// `olyvo-journal`: it is a standalone SQLite store, while the journal owns
/// transfer durability and platform data-directory composition. The local
/// helper also preserves catalog's direct `CatalogError` mapping.
pub(crate) fn ensure_private_dir(directory: &Path) -> Result<(), CatalogError> {
    fs::create_dir_all(directory)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(directory, fs::Permissions::from_mode(0o700))?;
    }
    Ok(())
}

fn precreate_private_file(path: &Path) -> Result<(), CatalogError> {
    let mut options = OpenOptions::new();
    options.create(true).write(true).truncate(false);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let file = options.open(path)?;
    drop(file);
    harden_private_file(path)?;
    Ok(())
}

fn harden_private_file(path: &Path) -> Result<(), CatalogError> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(path, fs::Permissions::from_mode(0o600))?;
    }
    let _ = path;
    Ok(())
}

fn harden_sidecars(database: &Path) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        for suffix in DATABASE_SIDECAR_SUFFIXES {
            let path = with_suffix(database, suffix);
            if path.exists()
                && let Ok(metadata) = fs::metadata(&path)
                && metadata.permissions().mode() & 0o777 != 0o600
            {
                let _ = fs::set_permissions(&path, fs::Permissions::from_mode(0o600));
            }
        }
    }
    let _ = database;
}

fn with_suffix(path: &Path, suffix: &str) -> PathBuf {
    let mut name = OsString::from(path.as_os_str());
    name.push(suffix);
    PathBuf::from(name)
}

fn sidecar_name(suffix: &str) -> &'static str {
    match suffix {
        "-wal" => "catalog.sqlite3-wal",
        "-shm" => "catalog.sqlite3-shm",
        _ => "catalog.sqlite3-sidecar",
    }
}

fn remove_if_present(path: &Path, name: &'static str, remaining: &mut Vec<&'static str>) {
    match fs::remove_file(path) {
        Ok(()) => {}
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        Err(_) => remaining.push(name),
    }
}

pub(crate) fn now_unix() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |duration| duration.as_secs() as i64)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn schema_sql() -> String {
        MIGRATION_002
            .lines()
            .filter(|line| !line.trim_start().starts_with("--"))
            .collect::<Vec<_>>()
            .join("\n")
            .to_lowercase()
    }

    #[test]
    fn migration_uses_contentless_delete_without_detail_column() {
        let sql = schema_sql();
        assert!(sql.contains("contentless_delete = 1"));
        assert!(!sql.contains("detail"));
        assert!(!sql.contains("columnsize"));
        assert!(sql.contains("content = ''"));
        assert!(sql.contains("create virtual table entries_fts"));
        assert_eq!(APPLICATION_ID, 0x4F4C_5956);
        assert_eq!(SCHEMA_VERSION, 2);
    }

    #[test]
    fn schema_stores_no_content_or_raw_display_name_column() {
        let sql = schema_sql();
        for forbidden in ["content_hash", "mime", "thumbnail"] {
            assert!(
                !sql.contains(forbidden),
                "migration must not add {forbidden}"
            );
        }
        for line in sql.lines() {
            let column = line.split_whitespace().next().unwrap_or("");
            assert_ne!(column, "name", "raw display name must not be duplicated");
        }
        assert!(sql.contains("normalized_name text"));
    }

    fn scratch_data_dir(tag: &str) -> PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|elapsed| elapsed.as_nanos())
            .unwrap_or_default();
        let dir = std::env::temp_dir().join(format!(
            "olyvo-catalog-{tag}-{}-{nanos}",
            std::process::id()
        ));
        fs::create_dir_all(&dir).expect("scratch dir");
        dir
    }

    #[test]
    fn shrink_memory_is_a_no_op_on_an_empty_reader() {
        // The reclaim pass runs the pragma unconditionally, so a connection that
        // holds nothing at all (no schema, no cached pages) must report success
        // and stay usable.
        let reader = CatalogReader(Connection::open_in_memory().expect("in-memory catalog"));
        reader.shrink_memory().expect("shrink an empty reader");
        reader.shrink_memory().expect("shrink is repeatable");
        let open: i64 = reader
            .read()
            .pragma_query_value(None, "query_only", |row| row.get(0))
            .expect("connection still answers");
        assert_eq!(open, 0);
    }

    #[test]
    fn shrink_memory_succeeds_on_an_empty_catalog() {
        let dir = scratch_data_dir("shrink-empty");
        let catalog = Catalog::open(&dir).expect("open catalog");
        catalog.shrink_memory().expect("shrink an empty catalog");
        catalog
            .shrink_memory()
            .expect("a second idle pass is harmless");
        drop(catalog);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn shrink_memory_at_reports_a_missing_database_instead_of_panicking() {
        let dir = scratch_data_dir("shrink-missing");
        let error = CatalogReader::shrink_memory_at(&dir).expect_err("no database yet");
        assert_eq!(error.kind(), CatalogErrorKind::Missing);
        // The typed error must be actionable and must not leak the path.
        assert!(!error.to_string().contains(&dir.display().to_string()));
        // And it must not have created anything on the way.
        assert!(!dir.join(DATABASE_FILE_NAME).exists());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn bundled_sqlite_is_new_enough_for_the_adr_floor() {
        let version = rusqlite::version();
        let parts: Vec<u32> = version
            .split('.')
            .filter_map(|part| part.parse().ok())
            .collect();
        let parsed = (
            parts.first().copied().unwrap_or(0),
            parts.get(1).copied().unwrap_or(0),
            parts.get(2).copied().unwrap_or(0),
        );
        assert!(
            parsed >= (3, 51, 3),
            "bundled SQLite {version} is below the ADR-0010 floor 3.51.3 \
             (contentless_delete needs 3.43+; 3.51.3 contains the WAL-reset fix)"
        );
    }
}
