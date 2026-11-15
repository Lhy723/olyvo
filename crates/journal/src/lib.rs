//! Durable local transfer journal.
//!
//! Copy jobs are journaled as line-delimited JSON events under the per-user
//! application directory: a `Started` event is flushed to disk *before* the
//! first remote write and a `Finished` event when the job reaches a terminal
//! state. A restarted app can therefore tell the user which runs were
//! interrupted and re-attempt them safely.
//!
//! On-disk invariants:
//!
//! - The data directory, the journal, its rotated segments and the sibling lock
//!   file are private (`0700`/`0600` on Unix). Loose modes left by older
//!   versions are corrected when a file is opened or read; see
//!   [`ensure_data_dir`] and [`ensure_private_file_mode`].
//! - A new journal starts with a format header (`{"olyvo_journal":1}`). Files
//!   written before the header existed are still read as legacy journals.
//!   Writes and rotations refuse a journal that declares a newer format, so a
//!   downgraded build never mixes format generations.
//! - Appends take an exclusive advisory lock on a sibling `.lock` file, so two
//!   processes cannot interleave partial records. A crash releases the lock.
//! - Each append is one `write` of a complete line plus a sync. A process that
//!   dies mid-write leaves at most one unreadable tail line; the loader skips
//!   it and the next append terminates it before writing a new record.
//! - Per-item `ItemFinished` checkpoints are additive under the same format
//!   version: they carry only a destination-relative path, status, verification
//!   level and timestamp, and can never complete a run without `Finished`.
//!   Builds that do not know the event drop it as an unknown line.
//! - When the current file reaches [`JOURNAL_MAX_BYTES`], it is rotated before a
//!   `Started` event into numbered segments, keeping the latest
//!   [`JOURNAL_RETAINED_SEGMENTS`] segments. Runs without a terminal `Finished`
//!   event are copied into the new current file first together with their
//!   checkpoints, so rotating never drops an active run, strands its later
//!   `Finished` record or reorders its checkpoint evidence; the stale copies in
//!   the rotated segment are removed.
//!
//! This crate does no network or rclone access and never stores file contents,
//! credentials or provider output. It has no GPUI dependency.

use olyvo_domain::{
    CopyRecord, JournalEvent, JournalFoldStats, TransferState, fold_journal_with_stats,
};
use std::{
    collections::{HashMap, HashSet},
    ffi::OsString,
    fs::{self, File, OpenOptions},
    io::{self, BufRead as _, Read as _, Seek as _, SeekFrom, Write as _},
    path::{Path, PathBuf},
};

/// Journal file name inside the Olyvo data directory.
pub const JOURNAL_FILE_NAME: &str = "transfers.jsonl";

/// Current on-disk journal format version.
///
/// A newly created journal starts with a `{"olyvo_journal":1}` header line.
/// Files without a header predate the version marker and are still folded as
/// legacy journals; a header naming a newer version is rejected instead of
/// being presented as a complete history. Additive per-item events do not bump
/// the version: an older build drops them and still reads the run history.
pub const JOURNAL_FORMAT_VERSION: u32 = 1;

/// Rotate to a new segment once the current journal reaches this size.
pub const JOURNAL_MAX_BYTES: u64 = 1024 * 1024;

/// Number of rotated segments kept next to the current journal.
pub const JOURNAL_RETAINED_SEGMENTS: usize = 2;

const LOCK_FILE_SUFFIX: &str = ".lock";

#[cfg(unix)]
const DATA_DIR_MODE: u32 = 0o700;
#[cfg(unix)]
const JOURNAL_FILE_MODE: u32 = 0o600;

/// On-disk format marker, derived from [`JOURNAL_FORMAT_VERSION`] so the header
/// and the accepted version cannot drift apart.
fn journal_header_line() -> String {
    format!("{{\"olyvo_journal\":{JOURNAL_FORMAT_VERSION}}}")
}

fn unsupported_version(path: &Path, version: u64) -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidData,
        format!(
            "journal {} uses format version {version}, but this build supports version {JOURNAL_FORMAT_VERSION}",
            path.display()
        ),
    )
}

/// Ensures `dir` exists as a private Olyvo data directory (`0700` on Unix).
///
/// The final directory is created with the private mode from the start, so the
/// umask can only clear bits, never grant group or other access. An existing
/// directory (or file at the same path) is corrected: a directory is narrowed
/// to `0700`, and a non-directory is reported instead of being used.
///
/// Missing ancestors are created with the platform default because only the
/// Olyvo directory itself is security-sensitive. Shared by the journal and by
/// future local stores; per-file stores must create their files with `0600` and
/// call [`ensure_private_file_mode`] to correct older files.
pub fn ensure_data_dir(dir: &Path) -> io::Result<()> {
    match create_private_dir(dir) {
        Ok(()) => {}
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            let Some(parent) = dir.parent().filter(|parent| !parent.as_os_str().is_empty()) else {
                return Err(error);
            };
            fs::create_dir_all(parent)?;
            match create_private_dir(dir) {
                Ok(()) => {}
                Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
                Err(error) => return Err(error),
            }
        }
        Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
        Err(error) => return Err(error),
    }
    let metadata = fs::metadata(dir)?;
    if !metadata.is_dir() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("{} is not a directory", dir.display()),
        ));
    }
    apply_private_dir_mode(dir, &metadata)
}

fn create_private_dir(dir: &Path) -> io::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt as _;
        let mut builder = fs::DirBuilder::new();
        builder.mode(DATA_DIR_MODE);
        builder.create(dir)
    }
    #[cfg(not(unix))]
    {
        fs::create_dir(dir)
    }
}

#[cfg(unix)]
fn apply_private_dir_mode(dir: &Path, metadata: &fs::Metadata) -> io::Result<()> {
    use std::os::unix::fs::PermissionsExt as _;
    if metadata.permissions().mode() & 0o777 != DATA_DIR_MODE {
        fs::set_permissions(dir, fs::Permissions::from_mode(DATA_DIR_MODE))?;
    }
    Ok(())
}

#[cfg(not(unix))]
fn apply_private_dir_mode(_dir: &Path, _metadata: &fs::Metadata) -> io::Result<()> {
    Ok(())
}

/// Restricts an existing regular file to owner-only access (`0600` on Unix).
///
/// Shared with future local stores so a file created by an older version, or
/// by `create_dir_all` plus default open options, is narrowed on open.
pub fn ensure_private_file_mode(path: &Path) -> io::Result<()> {
    let metadata = fs::metadata(path)?;
    if !metadata.is_file() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("{} is not a regular file", path.display()),
        ));
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        if metadata.permissions().mode() & 0o777 != JOURNAL_FILE_MODE {
            fs::set_permissions(path, fs::Permissions::from_mode(JOURNAL_FILE_MODE))?;
        }
    }
    Ok(())
}

fn open_private_append(path: &Path) -> io::Result<File> {
    let mut options = OpenOptions::new();
    options.read(true).append(true).create(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt as _;
        options.mode(JOURNAL_FILE_MODE);
    }
    let file = options.open(path)?;
    ensure_private_file_mode(path)?;
    Ok(file)
}

fn open_private_lock(path: &Path) -> io::Result<File> {
    let mut options = OpenOptions::new();
    options.read(true).write(true).create(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt as _;
        options.mode(JOURNAL_FILE_MODE);
    }
    let file = options.open(path)?;
    ensure_private_file_mode(path)?;
    Ok(file)
}

/// Per-user Olyvo data directory, or `None` when the platform provides no home.
///
/// macOS: `~/Library/Application Support/Olyvo`; Linux/BSD:
/// `$XDG_DATA_HOME/olyvo` (falling back to `~/.local/share/olyvo`);
/// Windows: `%APPDATA%\Olyvo`.
pub fn default_data_dir() -> Option<PathBuf> {
    data_dir_from(
        std::env::var_os("HOME"),
        std::env::var_os("XDG_DATA_HOME"),
        std::env::var_os("APPDATA"),
        cfg!(target_os = "macos"),
        cfg!(windows),
    )
}

/// Pure platform path logic, separated from environment lookup for testing.
fn data_dir_from(
    home: Option<OsString>,
    xdg_data_home: Option<OsString>,
    appdata: Option<OsString>,
    is_macos: bool,
    is_windows: bool,
) -> Option<PathBuf> {
    if is_macos {
        let home = PathBuf::from(home?);
        return Some(
            home.join("Library")
                .join("Application Support")
                .join("Olyvo"),
        );
    }
    if is_windows {
        let appdata = PathBuf::from(appdata?);
        return Some(appdata.join("Olyvo"));
    }
    if let Some(xdg) = xdg_data_home.filter(|value| !value.is_empty()) {
        return Some(PathBuf::from(xdg).join("olyvo"));
    }
    let home = PathBuf::from(home?);
    Some(home.join(".local").join("share").join("olyvo"))
}

/// One journal event that could not be read back, kept only as a count so the
/// UI can say "N 条记录无法读取" without printing untrusted content.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct JournalLoadStats {
    /// Events that parsed as a known journal event.
    pub events: usize,
    /// Lines that are not usable JSON or do not describe a known event shape.
    pub skipped_lines: usize,
    /// Valid JSON lines whose `event` token is not known to this build. A newer
    /// writer may add event types; they are counted, never interpreted.
    pub unknown_events: usize,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LoadedJournal {
    pub events: Vec<JournalEvent>,
    pub stats: JournalLoadStats,
    /// Folded once at load time: the history UI calls `ignored_events()` and
    /// `records()`, and folding a large run twice doubled the load cost.
    folded: FoldedJournal,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
struct FoldedJournal {
    records: Vec<CopyRecord>,
    stats: JournalFoldStats,
}

impl LoadedJournal {
    /// Folds the events into one record per copy run, in journal order.
    pub fn records(&self) -> Vec<CopyRecord> {
        self.folded.records.clone()
    }

    /// Records plus the fold counts (applied, ignored and duplicate events).
    pub fn folded(&self) -> (Vec<CopyRecord>, JournalFoldStats) {
        (self.folded.records.clone(), self.folded.stats)
    }

    /// Events that parsed as JSON but did not fold into a trustworthy record
    /// (unknown run ids, inconsistent item lists, invalid paths and event types
    /// this build does not know). Consistent duplicate checkpoints are counted
    /// in `folded().1.duplicate_events` instead: a routine copy→verify pair is
    /// not corruption and must not trigger this warning.
    pub fn ignored_events(&self) -> usize {
        self.folded.stats.ignored_events + self.stats.unknown_events
    }
}

/// Append-only journal file. Every append is flushed and synced so a crash
/// cannot hide a run that already touched the remote.
#[derive(Debug, Clone)]
pub struct TransferJournal {
    path: PathBuf,
    max_bytes: u64,
    retained_segments: usize,
}

impl TransferJournal {
    pub fn new(path: impl Into<PathBuf>) -> Self {
        Self {
            path: path.into(),
            max_bytes: JOURNAL_MAX_BYTES,
            retained_segments: JOURNAL_RETAINED_SEGMENTS,
        }
    }

    /// Journal in the default per-user data directory, if one exists.
    pub fn open_default() -> Option<Self> {
        Some(Self::new(default_data_dir()?.join(JOURNAL_FILE_NAME)))
    }

    /// Overrides rotation limits; primarily for tests and future settings.
    ///
    /// Rotation happens only before a `Started` event. A run whose `Started`
    /// line is already in the file may still be active; it is copied into the
    /// new current file before the old one is pruned.
    #[must_use]
    pub fn with_rotation(mut self, max_bytes: u64, retained_segments: usize) -> Self {
        self.max_bytes = max_bytes;
        self.retained_segments = retained_segments;
        self
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Appends one event and makes it durable before returning.
    ///
    /// The parent directory is created/maintained as `0700`; the journal file
    /// and the sibling lock file are `0600`. A torn tail left by an earlier
    /// crash is terminated first, so the new event is still readable even
    /// though the damaged line is skipped by [`Self::load`]. A current journal
    /// that declares a newer format is refused instead of being appended to.
    pub fn append(&self, event: &JournalEvent) -> io::Result<()> {
        let parent = self
            .path
            .parent()
            .filter(|parent| !parent.as_os_str().is_empty())
            .map(Path::to_path_buf);
        if let Some(parent) = parent.as_deref() {
            ensure_data_dir(parent)?;
        }
        let line = serde_json::to_string(event)
            .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))?;
        debug_assert!(!line.contains('\n'), "journal events are single lines");

        let _lock = self.acquire_lock()?;
        // A successful append is the caller's "journaled before the first
        // remote write" gate, so never write into a journal this build cannot
        // read back (for example after a downgrade from a newer format). The
        // retained segments are part of the history the loader reads, so they
        // are checked even when no rotation is due.
        validate_segment_format(&self.path)?;
        for index in 1..=self.retained_segments {
            validate_segment_format(&self.segment_path(index))?;
        }
        let rotated =
            matches!(event, JournalEvent::Started { .. }) && self.rotate_if_needed_locked()?;
        let existed = self.path.exists();
        let mut file = open_private_append(&self.path)?;
        let len = file.metadata()?.len();
        let mut record = Vec::with_capacity(line.len() + 32);
        if len == 0 {
            record.extend_from_slice(journal_header_line().as_bytes());
            record.push(b'\n');
        } else {
            // A partial line without a trailing newline would swallow the new
            // event if it were appended verbatim. Terminate it instead: the
            // loader then reports one unreadable line and keeps this event.
            file.seek(SeekFrom::Start(len - 1))?;
            let mut last = [0u8; 1];
            file.read_exact(&mut last)?;
            if last[0] != b'\n' {
                record.push(b'\n');
            }
        }
        record.extend_from_slice(line.as_bytes());
        record.push(b'\n');
        file.write_all(&record)?;
        file.flush()?;
        // Durable before the caller proceeds with a remote write.
        file.sync_data()?;
        if (rotated || !existed)
            && let Some(parent) = parent.as_deref()
        {
            sync_directory(parent)?;
        }
        Ok(())
    }

    /// Reads every event, oldest segment first. Malformed lines are counted and
    /// skipped: a partially written tail must not make the whole journal
    /// unreadable. A journal header naming a newer format version is an error,
    /// not silently empty history.
    pub fn load(&self) -> io::Result<LoadedJournal> {
        if let Some(parent) = self
            .path
            .parent()
            .filter(|parent| !parent.as_os_str().is_empty())
        {
            // A read-only visit narrows a data directory created by an older
            // version too, but never creates one.
            narrow_existing_data_dir(parent);
        }
        let mut events = Vec::new();
        let mut skipped_lines = 0;
        let mut unknown_events = 0;
        for index in (1..=self.retained_segments).rev() {
            self.read_segment(
                &self.segment_path(index),
                &mut events,
                &mut skipped_lines,
                &mut unknown_events,
            )?;
        }
        self.read_segment(
            &self.path,
            &mut events,
            &mut skipped_lines,
            &mut unknown_events,
        )?;
        let event_count = events.len();
        let (records, fold_stats) = fold_journal_with_stats(events.iter().cloned());
        Ok(LoadedJournal {
            events,
            stats: JournalLoadStats {
                events: event_count,
                skipped_lines,
                unknown_events,
            },
            folded: FoldedJournal {
                records,
                stats: fold_stats,
            },
        })
    }

    /// Convenience: load and fold in one step.
    pub fn records(&self) -> io::Result<(Vec<CopyRecord>, JournalLoadStats)> {
        let loaded = self.load()?;
        Ok((loaded.records(), loaded.stats))
    }

    fn read_segment(
        &self,
        path: &Path,
        events: &mut Vec<JournalEvent>,
        skipped_lines: &mut usize,
        unknown_events: &mut usize,
    ) -> io::Result<()> {
        let bytes = match fs::read(path) {
            Ok(bytes) => bytes,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
            Err(error) => return Err(error),
        };
        // Correct permissions left by older versions on read as well, so a
        // read-only CLI visit narrows an existing world-readable journal.
        ensure_private_file_mode(path)?;
        for raw in bytes.split(|byte| *byte == b'\n') {
            // A torn write can cut a UTF-8 sequence in half. Skipping the
            // undecodable line keeps the readable prefix; decoding lossily
            // would risk rewriting a truncated name into a plausible one.
            let Ok(decoded) = std::str::from_utf8(raw) else {
                *skipped_lines += 1;
                continue;
            };
            let line = decoded.trim();
            if line.is_empty() {
                continue;
            }
            if let Some(version) = declared_format_version(line) {
                if version != u64::from(JOURNAL_FORMAT_VERSION) {
                    return Err(unsupported_version(path, version));
                }
                continue;
            }
            match serde_json::from_str::<JournalEvent>(line) {
                Ok(event) => events.push(event),
                Err(_) if is_unknown_event(line) => *unknown_events += 1,
                Err(_) => *skipped_lines += 1,
            }
        }
        Ok(())
    }

    fn acquire_lock(&self) -> io::Result<JournalLock> {
        let file = open_private_lock(&self.lock_path())?;
        lock_exclusive(&file)?;
        // Dropping the file closes the descriptor, which releases the lock.
        Ok(JournalLock { _file: file })
    }

    fn lock_path(&self) -> PathBuf {
        let mut path = self.path.as_os_str().to_owned();
        path.push(LOCK_FILE_SUFFIX);
        PathBuf::from(path)
    }

    /// `transfers.jsonl.1` is the newest rotated segment.
    fn segment_path(&self, index: usize) -> PathBuf {
        let mut path = self.path.as_os_str().to_owned();
        path.push(format!(".{index}"));
        PathBuf::from(path)
    }

    fn rotate_if_needed_locked(&self) -> io::Result<bool> {
        let size = match fs::metadata(&self.path) {
            Ok(metadata) => metadata.len(),
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(false),
            Err(error) => return Err(error),
        };
        if size == 0 || size < self.max_bytes {
            return Ok(false);
        }
        // Runs without a terminal `Finished` event travel with the new current
        // file; otherwise their `Finished` would land after the segment holding
        // their `Started` had already been pruned. The scan also validates every
        // file it reads, so a newer format is never renamed or dropped.
        let carried = self.rotation_carry_lines()?;

        // Narrow modes before any rename, so the rotated segment is `0600` too.
        ensure_private_file_mode(&self.path)?;
        for index in 1..=self.retained_segments {
            let segment = self.segment_path(index);
            if segment.exists() {
                ensure_private_file_mode(&segment)?;
            }
        }

        if self.retained_segments == 0 {
            fs::remove_file(&self.path)?;
            if !carried.is_empty() {
                self.write_current_with_carried(&carried)?;
            }
        } else {
            remove_if_exists(&self.segment_path(self.retained_segments))?;
            for index in (1..self.retained_segments).rev() {
                rename_if_exists(&self.segment_path(index), &self.segment_path(index + 1))?;
            }
            fs::rename(&self.path, self.segment_path(1))?;
            if !carried.is_empty() {
                self.write_current_with_carried(&carried)?;
                // The carried lines now live in the new current file; the
                // copies in the rotated segment are stale and would otherwise
                // be reported as untrustworthy duplicate events.
                let carried_ids: HashSet<&str> =
                    carried.iter().map(|run| run.id.as_str()).collect();
                self.rewrite_without_carried_events(&self.segment_path(1), &carried_ids)?;
            }
        }
        if let Some(parent) = self
            .path
            .parent()
            .filter(|parent| !parent.as_os_str().is_empty())
        {
            sync_directory(parent)?;
        }
        Ok(true)
    }

    /// Lines of every run that has no terminal `Finished` event, in journal
    /// order. A run's `Started` line and its per-item checkpoints travel
    /// together; otherwise the carried start would sit after checkpoints that
    /// stayed behind in the rotated segment. A scan that meets a file written
    /// in a newer format fails before anything is renamed or removed.
    fn rotation_carry_lines(&self) -> io::Result<Vec<CarriedRun>> {
        let mut paths: Vec<PathBuf> = (1..=self.retained_segments)
            .rev()
            .map(|index| self.segment_path(index))
            .collect();
        paths.push(self.path.clone());
        let mut runs: Vec<CarriedRun> = Vec::new();
        let mut index_by_id: HashMap<String, usize> = HashMap::new();
        for path in paths {
            let bytes = match fs::read(&path) {
                Ok(bytes) => bytes,
                Err(error) if error.kind() == io::ErrorKind::NotFound => continue,
                Err(error) => return Err(error),
            };
            for raw in bytes.split(|byte| *byte == b'\n') {
                let Ok(decoded) = std::str::from_utf8(raw) else {
                    continue;
                };
                let line = decoded.trim();
                if line.is_empty() {
                    continue;
                }
                if let Some(version) = declared_format_version(line) {
                    if version != u64::from(JOURNAL_FORMAT_VERSION) {
                        return Err(unsupported_version(&path, version));
                    }
                    continue;
                }
                let Ok(event) = serde_json::from_str::<JournalEvent>(line) else {
                    continue;
                };
                match event {
                    JournalEvent::Started { id, .. } => {
                        if let std::collections::hash_map::Entry::Vacant(slot) =
                            index_by_id.entry(id.clone())
                        {
                            slot.insert(runs.len());
                            runs.push(CarriedRun {
                                id,
                                lines: vec![raw.to_vec()],
                                finished: false,
                            });
                        }
                    }
                    JournalEvent::ItemFinished { id, .. } => {
                        // A checkpoint seen before its start cannot be grouped;
                        // it stays in the rotated segment and folds as ignored.
                        if let Some(index) = index_by_id.get(&id) {
                            runs[*index].lines.push(raw.to_vec());
                        }
                    }
                    JournalEvent::Finished { id, state, .. } => {
                        if is_terminal(state)
                            && let Some(index) = index_by_id.get(&id)
                        {
                            runs[*index].finished = true;
                        }
                    }
                }
            }
        }
        Ok(runs.into_iter().filter(|run| !run.finished).collect())
    }

    fn write_current_with_carried(&self, carried: &[CarriedRun]) -> io::Result<()> {
        let mut file = open_private_append(&self.path)?;
        let mut bytes = Vec::new();
        bytes.extend_from_slice(journal_header_line().as_bytes());
        bytes.push(b'\n');
        for run in carried {
            for line in &run.lines {
                bytes.extend_from_slice(line);
                bytes.push(b'\n');
            }
        }
        file.write_all(&bytes)?;
        file.flush()?;
        file.sync_data()?;
        Ok(())
    }

    /// Atomically replaces a rotated segment with the same lines minus the
    /// `Started` and `ItemFinished` events that were just copied into the new
    /// current file.
    fn rewrite_without_carried_events(
        &self,
        segment: &Path,
        carried_ids: &HashSet<&str>,
    ) -> io::Result<()> {
        let bytes = fs::read(segment)?;
        let mut kept = Vec::with_capacity(bytes.len());
        for raw in bytes.split(|byte| *byte == b'\n') {
            let duplicated = std::str::from_utf8(raw)
                .ok()
                .and_then(|line| serde_json::from_str::<JournalEvent>(line.trim()).ok())
                .is_some_and(|event| match event {
                    JournalEvent::Started { id, .. } | JournalEvent::ItemFinished { id, .. } => {
                        carried_ids.contains(id.as_str())
                    }
                    JournalEvent::Finished { .. } => false,
                });
            if duplicated {
                continue;
            }
            kept.extend_from_slice(raw);
            kept.push(b'\n');
        }
        let temp = self.segment_temp_path();
        write_synced(&temp, &kept)?;
        // On Unix the rename replaces the segment atomically. Windows is not a
        // supported target yet and cannot rename over an existing file.
        #[cfg(not(unix))]
        remove_if_exists(segment)?;
        fs::rename(&temp, segment)?;
        Ok(())
    }

    fn segment_temp_path(&self) -> PathBuf {
        let mut path = self.segment_path(1).into_os_string();
        path.push(".tmp");
        PathBuf::from(path)
    }
}

/// Raw lines of one unfinished run that must move with the new current file.
///
/// The lines are kept in journal order; grouping several runs only reorders
/// independent runs, never events inside one run.
#[derive(Debug)]
struct CarriedRun {
    id: String,
    lines: Vec<Vec<u8>>,
    finished: bool,
}

fn is_terminal(state: TransferState) -> bool {
    matches!(
        state,
        TransferState::Completed | TransferState::Failed | TransferState::Cancelled
    )
}

/// Rejects a file whose first line declares a newer journal format. A first
/// line that is not a version header (a legacy journal or a torn write) is left
/// to the line-level loader.
fn validate_segment_format(path: &Path) -> io::Result<()> {
    let file = match File::open(path) {
        Ok(file) => file,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(error),
    };
    let mut first = Vec::new();
    io::BufReader::new(file)
        .take(256)
        .read_until(b'\n', &mut first)?;
    let Ok(text) = std::str::from_utf8(&first) else {
        return Ok(());
    };
    if let Some(version) = declared_format_version(text.trim())
        && version != u64::from(JOURNAL_FORMAT_VERSION)
    {
        return Err(unsupported_version(path, version));
    }
    Ok(())
}

/// Narrows an existing data directory on read; best-effort so a read-only
/// filesystem still loads, and never creates the directory.
fn narrow_existing_data_dir(dir: &Path) {
    let Ok(metadata) = fs::metadata(dir) else {
        return;
    };
    if metadata.is_dir() {
        let _ = apply_private_dir_mode(dir, &metadata);
    }
}

/// Writes `bytes` through a fresh `0600` file and syncs it before returning.
fn write_synced(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let mut options = OpenOptions::new();
    options.write(true).create(true).truncate(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt as _;
        options.mode(JOURNAL_FILE_MODE);
    }
    let mut file = options.open(path)?;
    ensure_private_file_mode(path)?;
    file.write_all(bytes)?;
    file.flush()?;
    file.sync_data()?;
    Ok(())
}

fn declared_format_version(line: &str) -> Option<u64> {
    if !line.contains("olyvo_journal") {
        return None;
    }
    serde_json::from_str::<serde_json::Value>(line)
        .ok()?
        .get("olyvo_journal")?
        .as_u64()
}

/// True for a valid JSON object with an `event` token this build does not know.
///
/// A newer writer may add event types; counting them separately keeps them out
/// of both the folded history and the "corrupt line" count.
fn is_unknown_event(line: &str) -> bool {
    const KNOWN_TOKENS: [&str; 3] = ["started", "finished", "item_finished"];
    let Ok(value) = serde_json::from_str::<serde_json::Value>(line) else {
        return false;
    };
    let Some(token) = value.get("event").and_then(serde_json::Value::as_str) else {
        return false;
    };
    !KNOWN_TOKENS.contains(&token)
}

fn remove_if_exists(path: &Path) -> io::Result<()> {
    match fs::remove_file(path) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error),
    }
}

fn rename_if_exists(from: &Path, to: &Path) -> io::Result<()> {
    match fs::rename(from, to) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error),
    }
}

struct JournalLock {
    _file: File,
}

#[cfg(unix)]
unsafe extern "C" {
    fn flock(fd: std::ffi::c_int, operation: std::ffi::c_int) -> std::ffi::c_int;
}

#[cfg(unix)]
fn lock_exclusive(file: &File) -> io::Result<()> {
    use std::os::fd::AsRawFd as _;
    // LOCK_EX is 2 on both Linux and the BSDs (including macOS).
    const LOCK_EX: std::ffi::c_int = 2;
    loop {
        // SAFETY: `file` owns the descriptor for the duration of the call, and
        // the lock is released when that descriptor is closed.
        let result = unsafe { flock(file.as_raw_fd(), LOCK_EX) };
        if result == 0 {
            return Ok(());
        }
        let error = io::Error::last_os_error();
        if error.kind() != io::ErrorKind::Interrupted {
            return Err(error);
        }
    }
}

#[cfg(not(unix))]
fn lock_exclusive(_file: &File) -> io::Result<()> {
    // Windows is not a supported target yet. Records are still written with a
    // single append, but cross-process serialization needs a native file lock
    // when Windows support is added.
    Ok(())
}

#[cfg(unix)]
fn sync_directory(dir: &Path) -> io::Result<()> {
    let file = File::open(dir)?;
    match file.sync_all() {
        Ok(()) => Ok(()),
        // Some filesystems reject fsync on a directory; the journal data itself
        // is already synced, so the directory barrier is best-effort there.
        Err(error)
            if matches!(
                error.kind(),
                io::ErrorKind::InvalidInput | io::ErrorKind::Unsupported
            ) =>
        {
            Ok(())
        }
        Err(error) => Err(error),
    }
}

#[cfg(not(unix))]
fn sync_directory(_dir: &Path) -> io::Result<()> {
    Ok(())
}

/// How long ago an event happened, in Chinese, without a timezone dependency.
///
/// The journal stores Unix seconds (timezone-free); the UI renders elapsed time
/// so a record never displays a misleading wall-clock hour.
pub fn elapsed_label(at: u64, now: u64) -> String {
    let elapsed = now.saturating_sub(at);
    match elapsed {
        0..=59 => "刚刚".to_owned(),
        60..=3599 => format!("{} 分钟前", elapsed / 60),
        3600..=86_399 => format!("{} 小时前", elapsed / 3600),
        86_400..=2_591_999 => format!("{} 天前", elapsed / 86_400),
        _ => "超过 30 天".to_owned(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use olyvo_domain::{
        CloudPath, CopyItemStatus, CopyRecordState, TransferState, VerificationLevel,
    };
    use std::sync::atomic::{AtomicU32, Ordering};

    static COUNTER: AtomicU32 = AtomicU32::new(0);

    fn temp_dir(name: &str) -> PathBuf {
        let unique = COUNTER.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "olyvo-journal-{}-{name}-{unique}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn started(id: &str, at: u64) -> JournalEvent {
        JournalEvent::started(
            id,
            at,
            &CloudPath::parse("drive:Projects").unwrap(),
            &CloudPath::parse("backup:Projects").unwrap(),
            &[("a.txt".to_owned(), false)],
        )
    }

    fn started_with_docs(id: &str, at: u64) -> JournalEvent {
        JournalEvent::started(
            id,
            at,
            &CloudPath::parse("drive:Projects").unwrap(),
            &CloudPath::parse("backup:Projects").unwrap(),
            &[("a.txt".to_owned(), false), ("docs".to_owned(), true)],
        )
    }

    fn item(
        id: &str,
        at: u64,
        path: &str,
        status: CopyItemStatus,
        verification: VerificationLevel,
    ) -> JournalEvent {
        JournalEvent::item_finished(id, at, path, status, verification)
    }

    fn finished(id: &str, at: u64, state: TransferState, status: CopyItemStatus) -> JournalEvent {
        JournalEvent::finished(
            id,
            at,
            state,
            &[olyvo_domain::CopyJobItem {
                name: "a.txt".to_owned(),
                is_dir: false,
                status,
            }],
            Vec::new(),
        )
    }

    #[cfg(unix)]
    fn mode_of(path: &Path) -> u32 {
        use std::os::unix::fs::PermissionsExt as _;
        fs::metadata(path).unwrap().permissions().mode() & 0o777
    }

    #[test]
    fn missing_journal_is_empty_not_an_error() {
        let dir = temp_dir("missing");
        let journal = TransferJournal::new(dir.join(JOURNAL_FILE_NAME));
        let loaded = journal.load().unwrap();
        assert!(loaded.events.is_empty());
        assert_eq!(loaded.stats, JournalLoadStats::default());
        assert!(!journal.path().exists());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn appends_persist_in_order_and_fold_into_records() {
        let dir = temp_dir("append");
        let journal = TransferJournal::new(dir.join("nested").join(JOURNAL_FILE_NAME));
        journal.append(&started("run-1", 100)).unwrap();
        journal
            .append(&finished(
                "run-1",
                140,
                TransferState::Completed,
                CopyItemStatus::Copied,
            ))
            .unwrap();
        journal.append(&started("run-2", 200)).unwrap();

        // Appending creates the parent directory on demand.
        assert!(journal.path().exists());
        let loaded = journal.load().unwrap();
        assert_eq!(loaded.stats.events, 3);
        assert_eq!(loaded.stats.skipped_lines, 0);

        let records = loaded.records();
        assert_eq!(records.len(), 2);
        assert_eq!(records[0].id, "run-1");
        assert_eq!(records[0].finished_at, Some(140));
        assert_eq!(records[1].id, "run-2");
        assert!(
            records[1].is_interrupted(),
            "unfinished run must stay visible"
        );
        assert!(records[1].is_resumable());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn malformed_lines_are_skipped_and_counted() {
        let dir = temp_dir("malformed");
        let path = dir.join(JOURNAL_FILE_NAME);
        fs::write(
            &path,
            format!(
                "{{\"event\":\"moved\"}}\nnot json at all\n\n{}\n{{\"event\":\"started\"",
                serde_json::to_string(&started("run-1", 100)).unwrap()
            ),
        )
        .unwrap();

        let journal = TransferJournal::new(&path);
        let loaded = journal.load().unwrap();
        assert_eq!(loaded.stats.events, 1);
        // The unknown event type is counted separately from the two broken
        // lines (garbage text and the truncated tail).
        assert_eq!(loaded.stats.unknown_events, 1);
        assert_eq!(loaded.stats.skipped_lines, 2);
        let records = loaded.records();
        assert_eq!(records.len(), 1);
        assert!(records[0].is_interrupted());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn unknown_event_tokens_are_counted_but_never_folded() {
        let dir = temp_dir("unknown-events");
        let path = dir.join(JOURNAL_FILE_NAME);
        let started_line = serde_json::to_string(&started("run-1", 100)).unwrap();
        fs::write(
            &path,
            format!(
                "{}\n{}\n{}\nnot json\n",
                journal_header_line(),
                started_line,
                "{\"event\":\"moved\",\"id\":\"run-1\",\"path\":\"a.txt\"}",
            ),
        )
        .unwrap();

        let loaded = TransferJournal::new(&path).load().unwrap();
        assert_eq!(loaded.stats.events, 1);
        assert_eq!(loaded.stats.unknown_events, 1);
        assert_eq!(loaded.stats.skipped_lines, 1);
        let records = loaded.records();
        assert_eq!(records.len(), 1);
        assert!(records[0].item_checkpoints.is_empty());
        assert_eq!(
            loaded.ignored_events(),
            1,
            "an unknown event is counted as unmergeable, not trusted"
        );
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn per_item_checkpoints_fold_after_a_crash() {
        let dir = temp_dir("item-checkpoints");
        let journal = TransferJournal::new(dir.join(JOURNAL_FILE_NAME));
        journal.append(&started_with_docs("run-1", 100)).unwrap();
        journal
            .append(&item(
                "run-1",
                110,
                "a.txt",
                CopyItemStatus::Copied,
                VerificationLevel::Size,
            ))
            .unwrap();
        journal
            .append(&item(
                "run-1",
                111,
                "docs/b.txt",
                CopyItemStatus::Failed,
                VerificationLevel::None,
            ))
            .unwrap();

        let loaded = journal.load().unwrap();
        assert_eq!(loaded.stats.events, 3);
        assert_eq!(loaded.stats.skipped_lines, 0);
        assert_eq!(loaded.ignored_events(), 0);
        let records = loaded.records();
        assert_eq!(records.len(), 1);
        let record = &records[0];
        // No finished event: the run is interrupted even though checkpoints
        // exist, and retry stays available.
        assert_eq!(record.state, CopyRecordState::Interrupted);
        assert!(record.is_resumable());
        assert_eq!(record.item_checkpoints.len(), 2);
        assert_eq!(
            record.checkpoint("a.txt").unwrap().verification,
            VerificationLevel::Size
        );
        assert_eq!(
            record.checkpoint("docs/b.txt").unwrap().status,
            CopyItemStatus::Failed
        );
        assert_eq!(record.confirmed_paths(), vec!["a.txt"]);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn duplicate_item_events_are_counted_once() {
        let dir = temp_dir("duplicate-items");
        let journal = TransferJournal::new(dir.join(JOURNAL_FILE_NAME));
        journal.append(&started_with_docs("run-1", 100)).unwrap();
        let event = item(
            "run-1",
            110,
            "docs/a.txt",
            CopyItemStatus::Copied,
            VerificationLevel::Size,
        );
        journal.append(&event).unwrap();
        journal.append(&event).unwrap();

        let loaded = journal.load().unwrap();
        assert_eq!(loaded.stats.skipped_lines, 0);
        let (records, stats) = loaded.folded();
        assert_eq!(records, loaded.records(), "folded() is the cached fold");
        assert_eq!(records.len(), 1);
        assert_eq!(records[0].item_checkpoints.len(), 1);
        assert_eq!(stats.duplicate_events, 1);
        assert_eq!(
            stats.ignored_events, 0,
            "a consistent repeat is not untrustworthy"
        );
        assert_eq!(
            loaded.ignored_events(),
            0,
            "routine duplicates must not trigger the unreadable-history warning"
        );
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn item_checkpoints_survive_rotation_with_their_run() {
        let dir = temp_dir("rotation-items");
        let journal = TransferJournal::new(dir.join(JOURNAL_FILE_NAME)).with_rotation(1, 2);
        journal.append(&started_with_docs("run-1", 100)).unwrap();
        journal
            .append(&item(
                "run-1",
                110,
                "docs/a.txt",
                CopyItemStatus::Copied,
                VerificationLevel::Size,
            ))
            .unwrap();
        journal
            .append(&item(
                "run-1",
                111,
                "docs/a.txt",
                CopyItemStatus::Copied,
                VerificationLevel::Hash,
            ))
            .unwrap();
        // The next run's start rotates the journal while run-1 is still active.
        journal.append(&started_with_docs("run-2", 200)).unwrap();

        let loaded = journal.load().unwrap();
        assert_eq!(loaded.stats.skipped_lines, 0);
        assert_eq!(
            loaded.ignored_events(),
            0,
            "a carried start must precede its checkpoints"
        );
        let records = loaded.records();
        assert_eq!(records.len(), 2);
        let run_1 = records.iter().find(|record| record.id == "run-1").unwrap();
        assert_eq!(run_1.item_checkpoints.len(), 1);
        assert_eq!(
            run_1.item_checkpoints[0].verification,
            VerificationLevel::Hash
        );
        assert!(run_1.is_interrupted());

        let rotated = fs::read_to_string(journal.segment_path(1)).unwrap();
        assert!(
            !rotated.contains("\"run-1\""),
            "carried lines must be removed from the rotated segment: {rotated}"
        );
        let current = fs::read_to_string(journal.path()).unwrap();
        assert_eq!(
            current
                .lines()
                .filter(|line| line.contains("\"run-1\""))
                .count(),
            3,
            "start plus two checkpoints travel together: {current}"
        );
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn active_run_checkpoints_survive_repeated_rotations() {
        let dir = temp_dir("rotation-items-repeated");
        let journal = TransferJournal::new(dir.join(JOURNAL_FILE_NAME)).with_rotation(1, 2);
        journal.append(&started_with_docs("run-1", 100)).unwrap();
        journal
            .append(&item(
                "run-1",
                110,
                "docs/a.txt",
                CopyItemStatus::Copied,
                VerificationLevel::Size,
            ))
            .unwrap();
        journal.append(&started_with_docs("run-2", 200)).unwrap();
        journal
            .append(&item(
                "run-1",
                111,
                "docs/b.txt",
                CopyItemStatus::Skipped,
                VerificationLevel::Size,
            ))
            .unwrap();
        journal.append(&started_with_docs("run-3", 300)).unwrap();

        let loaded = journal.load().unwrap();
        assert_eq!(loaded.stats.skipped_lines, 0);
        assert_eq!(loaded.ignored_events(), 0);
        let records = loaded.records();
        assert_eq!(records.len(), 3);
        let run_1 = records.iter().find(|record| record.id == "run-1").unwrap();
        assert_eq!(run_1.item_checkpoints.len(), 2);
        assert_eq!(
            run_1.checkpoint("docs/a.txt").unwrap().verification,
            VerificationLevel::Size
        );
        assert_eq!(
            run_1.checkpoint("docs/b.txt").unwrap().status,
            CopyItemStatus::Skipped
        );
        assert!(run_1.is_interrupted());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn corrupt_item_lines_do_not_hide_the_readable_prefix() {
        let dir = temp_dir("corrupt-items");
        let path = dir.join(JOURNAL_FILE_NAME);
        let started_line = serde_json::to_string(&started_with_docs("run-1", 100)).unwrap();
        let valid_item = serde_json::to_string(&item(
            "run-1",
            110,
            "docs/a.txt",
            CopyItemStatus::Copied,
            VerificationLevel::Size,
        ))
        .unwrap();
        fs::write(
            &path,
            format!(
                "{}\n{}\n{}\n{}\n{}\n",
                journal_header_line(),
                started_line,
                // A known token with an invalid status is a corrupt line.
                "{\"event\":\"item_finished\",\"id\":\"run-1\",\"at\":109,\"path\":\"docs/zzz.txt\",\"status\":\"weird\"}",
                valid_item,
                // A truncated checkpoint loses only itself.
                "{\"event\":\"item_finished\",\"id\":\"run-1\",\"at\":111",
            ),
        )
        .unwrap();

        let loaded = TransferJournal::new(&path).load().unwrap();
        assert_eq!(loaded.stats.events, 2);
        assert_eq!(loaded.stats.unknown_events, 0);
        assert_eq!(loaded.stats.skipped_lines, 2);
        let records = loaded.records();
        assert_eq!(records.len(), 1);
        assert_eq!(records[0].item_checkpoints.len(), 1);
        assert!(records[0].is_interrupted());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn empty_and_blank_files_load_as_empty() {
        let dir = temp_dir("blank");
        let path = dir.join(JOURNAL_FILE_NAME);
        fs::write(&path, "").unwrap();
        let journal = TransferJournal::new(&path);
        assert!(journal.load().unwrap().events.is_empty());

        fs::write(&path, "\n\n   \n").unwrap();
        let loaded = journal.load().unwrap();
        assert!(loaded.events.is_empty());
        assert_eq!(loaded.stats.skipped_lines, 0);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn journal_files_hold_one_record_per_line() {
        let dir = temp_dir("single-line");
        let journal = TransferJournal::new(dir.join(JOURNAL_FILE_NAME));
        journal.append(&started("run-1", 100)).unwrap();
        let raw = fs::read_to_string(journal.path()).unwrap();
        let lines: Vec<&str> = raw.lines().collect();
        assert_eq!(lines.len(), 2, "format header plus one event");
        assert_eq!(lines[0], journal_header_line().as_str());
        assert!(lines[1].contains("\"event\":\"started\""));
        assert!(raw.ends_with('\n'));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn new_journals_start_with_the_format_header_and_the_header_is_not_an_event() {
        let dir = temp_dir("header");
        let journal = TransferJournal::new(dir.join(JOURNAL_FILE_NAME));
        journal.append(&started("run-1", 100)).unwrap();
        journal
            .append(&finished(
                "run-1",
                140,
                TransferState::Completed,
                CopyItemStatus::Copied,
            ))
            .unwrap();

        let loaded = journal.load().unwrap();
        assert_eq!(loaded.stats.events, 2);
        assert_eq!(loaded.stats.skipped_lines, 0);
        assert_eq!(loaded.records()[0].state, CopyRecordState::Completed);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn legacy_journals_without_a_header_still_fold() {
        let dir = temp_dir("legacy");
        let path = dir.join(JOURNAL_FILE_NAME);
        let started_line = serde_json::to_string(&started("run-1", 100)).unwrap();
        let finished_line = serde_json::to_string(&finished(
            "run-1",
            140,
            TransferState::Completed,
            CopyItemStatus::Copied,
        ))
        .unwrap();
        fs::write(&path, format!("{started_line}\n{finished_line}\n")).unwrap();

        let loaded = TransferJournal::new(&path).load().unwrap();
        assert_eq!(loaded.stats.events, 2);
        assert_eq!(loaded.stats.skipped_lines, 0);
        let records = loaded.records();
        assert_eq!(records.len(), 1);
        assert_eq!(records[0].state, CopyRecordState::Completed);
        assert_eq!(records[0].finished_at, Some(140));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn unknown_format_versions_are_rejected_instead_of_showing_empty_history() {
        let dir = temp_dir("future-version");
        let path = dir.join(JOURNAL_FILE_NAME);
        fs::write(&path, "{\"olyvo_journal\":2}\n").unwrap();

        let error = TransferJournal::new(&path).load().unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::InvalidData);
        assert!(
            error.to_string().contains("version 2"),
            "error should name the unsupported version: {error}"
        );
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_format_header_is_derived_from_the_supported_version() {
        assert_eq!(
            declared_format_version(&journal_header_line()),
            Some(u64::from(JOURNAL_FORMAT_VERSION))
        );
    }

    #[test]
    fn append_refuses_a_journal_from_a_newer_format() {
        let dir = temp_dir("append-future-version");
        let path = dir.join(JOURNAL_FILE_NAME);
        let original = "{\"olyvo_journal\":2}\n";
        fs::write(&path, original).unwrap();

        // Rotation is due, but the file must not be appended to or rotated.
        let journal = TransferJournal::new(&path).with_rotation(1, 2);
        let error = journal.append(&started("run-1", 100)).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::InvalidData);
        assert!(error.to_string().contains("version 2"));
        assert_eq!(fs::read_to_string(&path).unwrap(), original);
        assert!(!journal.segment_path(1).exists());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn rotation_refuses_a_newer_format_segment_before_touching_files() {
        let dir = temp_dir("rotation-future-version");
        let path = dir.join(JOURNAL_FILE_NAME);
        let journal = TransferJournal::new(&path).with_rotation(1, 2);
        let current = format!(
            "{}\n{}\n",
            journal_header_line(),
            serde_json::to_string(&started("run-1", 100)).unwrap()
        );
        let segment = "{\"olyvo_journal\":2}\n";
        fs::write(&path, &current).unwrap();
        fs::write(journal.segment_path(1), segment).unwrap();

        let error = journal.append(&started("run-2", 200)).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::InvalidData);
        assert!(error.to_string().contains("version 2"));
        assert_eq!(
            fs::read_to_string(&path).unwrap(),
            current,
            "current journal is untouched"
        );
        assert_eq!(
            fs::read_to_string(journal.segment_path(1)).unwrap(),
            segment,
            "future-format segment is untouched"
        );
        assert!(
            !journal.segment_path(2).exists(),
            "no segment was shifted or dropped"
        );
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn append_refuses_a_newer_format_segment_even_without_rotation() {
        let dir = temp_dir("append-future-segment");
        let path = dir.join(JOURNAL_FILE_NAME);
        let journal = TransferJournal::new(&path);
        let current = format!("{}\n", journal_header_line());
        fs::write(&path, &current).unwrap();
        fs::write(journal.segment_path(1), "{\"olyvo_journal\":2}\n").unwrap();

        // The current file is far below the rotation limit; the retained
        // segment is still part of the history a later load would reject.
        let error = journal.append(&started("run-1", 100)).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::InvalidData);
        assert!(error.to_string().contains("version 2"));
        assert_eq!(fs::read_to_string(&path).unwrap(), current);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_torn_tail_is_isolated_from_the_next_append() {
        let dir = temp_dir("torn-tail");
        let path = dir.join(JOURNAL_FILE_NAME);
        let started_line = serde_json::to_string(&started("run-1", 100)).unwrap();
        // A crash cut the second line before its newline.
        fs::write(&path, format!("{started_line}\n{{\"event\":\"fini")).unwrap();

        let journal = TransferJournal::new(&path);
        journal
            .append(&finished(
                "run-1",
                140,
                TransferState::Completed,
                CopyItemStatus::Copied,
            ))
            .unwrap();

        let loaded = journal.load().unwrap();
        assert_eq!(loaded.stats.events, 2);
        assert_eq!(loaded.stats.skipped_lines, 1);
        let records = loaded.records();
        assert_eq!(records.len(), 1);
        assert_eq!(records[0].state, CopyRecordState::Completed);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn invalid_utf8_in_a_torn_tail_does_not_hide_the_readable_prefix() {
        let dir = temp_dir("torn-utf8");
        let path = dir.join(JOURNAL_FILE_NAME);
        let started_line = serde_json::to_string(&started("run-1", 100)).unwrap();
        let mut bytes = started_line.into_bytes();
        bytes.push(b'\n');
        bytes.extend_from_slice(&[0xC3, 0x28]);
        fs::write(&path, bytes).unwrap();

        let loaded = TransferJournal::new(&path).load().unwrap();
        assert_eq!(loaded.stats.events, 1);
        assert_eq!(loaded.stats.skipped_lines, 1);
        assert_eq!(loaded.records().len(), 1);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn rotation_keeps_the_latest_runs_and_folds_rotated_segments() {
        let dir = temp_dir("rotation");
        let journal = TransferJournal::new(dir.join(JOURNAL_FILE_NAME)).with_rotation(260, 2);
        for index in 0..6 {
            let id = format!("run-{index}");
            journal.append(&started(&id, 100 + index)).unwrap();
            journal
                .append(&finished(
                    &id,
                    200 + index,
                    TransferState::Completed,
                    CopyItemStatus::Copied,
                ))
                .unwrap();
        }

        assert!(journal.segment_path(1).exists());
        assert!(journal.segment_path(2).exists());
        assert!(
            !journal.segment_path(3).exists(),
            "retention must cap the number of segments"
        );
        for path in [
            journal.segment_path(1),
            journal.segment_path(2),
            journal.path().to_path_buf(),
        ] {
            let raw = fs::read_to_string(&path).unwrap();
            assert!(
                raw.starts_with(journal_header_line().as_str()),
                "each segment starts with its own header"
            );
        }

        let loaded = journal.load().unwrap();
        assert_eq!(loaded.stats.skipped_lines, 0);
        let records = loaded.records();
        assert_eq!(records.last().unwrap().id, "run-5");
        assert!(
            records
                .iter()
                .all(|record| record.state == CopyRecordState::Completed),
            "only complete runs are retained"
        );
        assert!(records.len() < 6, "old segments are discarded");
        assert!(!records.iter().any(|record| record.id == "run-0"));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn rotation_never_splits_a_run_between_segments() {
        let dir = temp_dir("rotation-boundary");
        let journal = TransferJournal::new(dir.join(JOURNAL_FILE_NAME)).with_rotation(1, 2);
        journal.append(&started("run-1", 100)).unwrap();
        journal
            .append(&finished(
                "run-1",
                140,
                TransferState::Completed,
                CopyItemStatus::Copied,
            ))
            .unwrap();
        journal.append(&started("run-2", 200)).unwrap();

        // run-2's start triggers rotation; run-1's start and finish stay together.
        let rotated = fs::read_to_string(journal.segment_path(1)).unwrap();
        assert!(rotated.contains("\"run-1\""), "both run-1 records rotate");
        assert_eq!(
            rotated
                .lines()
                .filter(|line| line.contains("\"run-1\""))
                .count(),
            2
        );
        let current = fs::read_to_string(journal.path()).unwrap();
        assert!(current.contains("\"run-2\""));
        assert!(!current.contains("\"run-1\""));

        let records = journal.load().unwrap().records();
        assert_eq!(records.len(), 2);
        assert_eq!(records[0].state, CopyRecordState::Completed);
        assert!(records[1].is_interrupted());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn an_interleaved_run_survives_rotation_while_other_runs_are_active() {
        let dir = temp_dir("rotation-interleaved");
        let journal = TransferJournal::new(dir.join(JOURNAL_FILE_NAME)).with_rotation(1, 2);
        for id in ["run-a", "run-b", "run-c", "run-d", "run-e"] {
            journal.append(&started(id, 100)).unwrap();
        }
        journal
            .append(&finished(
                "run-a",
                140,
                TransferState::Completed,
                CopyItemStatus::Copied,
            ))
            .unwrap();

        let loaded = journal.load().unwrap();
        assert_eq!(loaded.stats.skipped_lines, 0);
        assert_eq!(
            loaded.ignored_events(),
            0,
            "carried starts must not leave duplicate events behind"
        );
        let records = loaded.records();
        assert_eq!(records.len(), 5);
        let run_a = records.iter().find(|record| record.id == "run-a").unwrap();
        assert_eq!(
            run_a.state,
            CopyRecordState::Completed,
            "rotation must not drop an active run's started record"
        );
        assert_eq!(run_a.finished_at, Some(140));
        for record in records.iter().filter(|record| record.id != "run-a") {
            assert!(record.is_interrupted());
        }
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_completed_run_ages_out_without_leaving_an_orphan_finish() {
        let dir = temp_dir("rotation-aging");
        let journal = TransferJournal::new(dir.join(JOURNAL_FILE_NAME)).with_rotation(1, 2);
        journal.append(&started("run-a", 100)).unwrap();
        journal
            .append(&finished(
                "run-a",
                110,
                TransferState::Completed,
                CopyItemStatus::Copied,
            ))
            .unwrap();
        journal.append(&started("run-b", 200)).unwrap();
        journal
            .append(&finished(
                "run-b",
                210,
                TransferState::Completed,
                CopyItemStatus::Copied,
            ))
            .unwrap();
        journal.append(&started("run-c", 300)).unwrap();
        journal.append(&started("run-d", 400)).unwrap();

        let loaded = journal.load().unwrap();
        assert_eq!(loaded.stats.skipped_lines, 0);
        assert_eq!(
            loaded.ignored_events(),
            0,
            "a dropped segment must not leave its finished line behind"
        );
        let records = loaded.records();
        assert!(
            !records.iter().any(|record| record.id == "run-a"),
            "old history is pruned as a pair"
        );
        let run_b = records.iter().find(|record| record.id == "run-b").unwrap();
        assert_eq!(run_b.state, CopyRecordState::Completed);
        for id in ["run-c", "run-d"] {
            assert!(
                records
                    .iter()
                    .find(|record| record.id == id)
                    .unwrap()
                    .is_interrupted()
            );
        }
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn zero_retention_keeps_an_active_run_visible() {
        let dir = temp_dir("rotation-zero");
        let journal = TransferJournal::new(dir.join(JOURNAL_FILE_NAME)).with_rotation(1, 0);
        journal.append(&started("run-a", 100)).unwrap();
        journal.append(&started("run-b", 200)).unwrap();

        let loaded = journal.load().unwrap();
        assert_eq!(loaded.stats.skipped_lines, 0);
        assert_eq!(loaded.ignored_events(), 0);
        let records = loaded.records();
        assert_eq!(
            records.len(),
            2,
            "no segments are kept, but active runs survive"
        );
        assert!(records.iter().all(|record| record.is_interrupted()));
        assert!(!journal.segment_path(1).exists());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn concurrent_appends_never_interleave_records() {
        let dir = temp_dir("concurrent");
        let path = dir.join(JOURNAL_FILE_NAME);
        let workers: Vec<_> = (0..8)
            .map(|worker| {
                let path = path.clone();
                std::thread::spawn(move || {
                    let journal = TransferJournal::new(path);
                    for index in 0..25 {
                        let id = format!("run-{worker}-{index}");
                        journal.append(&started(&id, 100)).unwrap();
                        journal
                            .append(&finished(
                                &id,
                                200,
                                TransferState::Completed,
                                CopyItemStatus::Copied,
                            ))
                            .unwrap();
                    }
                })
            })
            .collect();
        for worker in workers {
            worker.join().unwrap();
        }

        let loaded = TransferJournal::new(&path).load().unwrap();
        assert_eq!(
            loaded.stats.skipped_lines, 0,
            "no interleaved partial lines"
        );
        assert_eq!(loaded.stats.events, 400);
        let records = loaded.records();
        assert_eq!(records.len(), 200);
        assert!(
            records
                .iter()
                .all(|record| record.state == CopyRecordState::Completed)
        );
        let raw = fs::read_to_string(&path).unwrap();
        assert_eq!(raw.lines().count(), 401, "header plus 400 events");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn data_dir_uses_platform_conventions() {
        let home = Some(OsString::from("/Users/example"));
        assert_eq!(
            data_dir_from(home.clone(), None, None, true, false).unwrap(),
            PathBuf::from("/Users/example/Library/Application Support/Olyvo")
        );

        assert_eq!(
            data_dir_from(
                home.clone(),
                Some(OsString::from("/data/xdg")),
                None,
                false,
                false
            )
            .unwrap(),
            PathBuf::from("/data/xdg/olyvo")
        );
        // An empty XDG_DATA_HOME falls back to the home directory.
        assert_eq!(
            data_dir_from(home.clone(), Some(OsString::from("")), None, false, false).unwrap(),
            PathBuf::from("/Users/example/.local/share/olyvo")
        );
        assert_eq!(
            data_dir_from(
                home,
                None,
                Some(OsString::from("C:\\Users\\example\\AppData\\Roaming")),
                false,
                true
            )
            .unwrap(),
            PathBuf::from("C:\\Users\\example\\AppData\\Roaming").join("Olyvo")
        );
        // No home directory means no journal location rather than a guess.
        assert_eq!(data_dir_from(None, None, None, true, false), None);
        assert_eq!(data_dir_from(None, None, None, false, false), None);
        assert_eq!(data_dir_from(None, None, None, false, true), None);
    }

    #[test]
    fn default_journal_path_ends_with_the_journal_name() {
        let Some(dir) = default_data_dir() else {
            return;
        };
        let journal = TransferJournal::open_default().unwrap();
        assert_eq!(journal.path(), dir.join(JOURNAL_FILE_NAME));
    }

    #[cfg(unix)]
    #[test]
    fn data_directory_and_journal_files_are_private_under_a_temporary_home() {
        let home = temp_dir("home");
        let data_dir = data_dir_from(
            Some(OsString::from(home.as_os_str())),
            None,
            None,
            true,
            false,
        )
        .unwrap();
        ensure_data_dir(&data_dir).unwrap();
        assert_eq!(mode_of(&data_dir), 0o700);

        let journal = TransferJournal::new(data_dir.join(JOURNAL_FILE_NAME));
        journal.append(&started("run-1", 100)).unwrap();
        assert_eq!(mode_of(journal.path()), 0o600);
        assert_eq!(mode_of(&journal.lock_path()), 0o600);
        // The file is still readable by its owner.
        assert_eq!(journal.load().unwrap().stats.events, 1);
        let _ = fs::remove_dir_all(&home);
    }

    #[cfg(unix)]
    #[test]
    fn existing_loose_permissions_are_corrected_on_load_and_append() {
        use std::os::unix::fs::PermissionsExt as _;
        let dir = temp_dir("chmod-existing");
        fs::set_permissions(&dir, fs::Permissions::from_mode(0o755)).unwrap();
        let path = dir.join(JOURNAL_FILE_NAME);
        let line = serde_json::to_string(&started("run-1", 100)).unwrap();
        fs::write(&path, format!("{line}\n")).unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o644)).unwrap();

        let journal = TransferJournal::new(&path);
        // Reading a journal written by an older version narrows it too.
        assert_eq!(journal.load().unwrap().stats.events, 1);
        assert_eq!(mode_of(&path), 0o600);

        fs::set_permissions(&dir, fs::Permissions::from_mode(0o777)).unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o644)).unwrap();
        journal.append(&started("run-2", 200)).unwrap();
        assert_eq!(mode_of(&dir), 0o700);
        assert_eq!(mode_of(&path), 0o600);
        let _ = fs::remove_dir_all(&dir);
    }

    #[cfg(unix)]
    #[test]
    fn rotation_narrows_legacy_file_modes_before_renaming() {
        use std::os::unix::fs::PermissionsExt as _;
        let dir = temp_dir("rotation-modes");
        let path = dir.join(JOURNAL_FILE_NAME);
        let journal = TransferJournal::new(&path).with_rotation(1, 2);
        // A legacy current journal and a legacy segment, both world-readable.
        let line = serde_json::to_string(&started("run-1", 100)).unwrap();
        fs::write(&path, format!("{line}\n")).unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o644)).unwrap();
        fs::write(
            journal.segment_path(1),
            format!("{}\n", journal_header_line()),
        )
        .unwrap();
        fs::set_permissions(journal.segment_path(1), fs::Permissions::from_mode(0o644)).unwrap();

        // run-2's start rotates: the shifted segment and the new current must be
        // private as soon as they exist, without waiting for a later load.
        journal.append(&started("run-2", 200)).unwrap();
        assert!(journal.segment_path(2).exists());
        assert_eq!(mode_of(&journal.segment_path(1)), 0o600);
        assert_eq!(mode_of(&journal.segment_path(2)), 0o600);
        assert_eq!(mode_of(journal.path()), 0o600);
        // The in-flight run-1 start moved along with the new current file.
        let records = journal.load().unwrap().records();
        assert_eq!(records.len(), 2);
        let _ = fs::remove_dir_all(&dir);
    }

    #[cfg(unix)]
    #[test]
    fn load_narrows_an_existing_data_directory_without_creating_it() {
        use std::os::unix::fs::PermissionsExt as _;
        let dir = temp_dir("load-dir-mode");
        fs::set_permissions(&dir, fs::Permissions::from_mode(0o755)).unwrap();
        let path = dir.join(JOURNAL_FILE_NAME);
        let line = serde_json::to_string(&started("run-1", 100)).unwrap();
        fs::write(&path, format!("{line}\n")).unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o644)).unwrap();

        let loaded = TransferJournal::new(&path).load().unwrap();
        assert_eq!(loaded.stats.events, 1);
        assert_eq!(mode_of(&dir), 0o700);
        assert_eq!(mode_of(&path), 0o600);

        // A read-only visit must not create a missing data directory.
        let missing = dir.join("missing").join(JOURNAL_FILE_NAME);
        assert!(
            TransferJournal::new(&missing)
                .load()
                .unwrap()
                .events
                .is_empty()
        );
        assert!(!dir.join("missing").exists());
        let _ = fs::remove_dir_all(&dir);
    }

    #[cfg(unix)]
    #[test]
    fn two_processes_never_interleave_records() {
        const CHILD_PATH: &str = "OLYVO_JOURNAL_TEST_CHILD_PATH";
        const CHILD_WORKER: &str = "OLYVO_JOURNAL_TEST_CHILD_WORKER";
        if let Some(path) = std::env::var_os(CHILD_PATH) {
            let worker = std::env::var(CHILD_WORKER).unwrap();
            let journal = TransferJournal::new(PathBuf::from(path));
            for index in 0..100 {
                let id = format!("proc-{worker}-{index}");
                journal.append(&started(&id, 100)).unwrap();
                journal
                    .append(&finished(
                        &id,
                        200,
                        TransferState::Completed,
                        CopyItemStatus::Copied,
                    ))
                    .unwrap();
            }
            return;
        }

        let dir = temp_dir("two-processes");
        let path = dir.join(JOURNAL_FILE_NAME);
        let executable = std::env::current_exe().unwrap();
        let children: Vec<_> = ["1", "2"]
            .into_iter()
            .map(|worker| {
                std::process::Command::new(&executable)
                    .args([
                        "--exact",
                        "tests::two_processes_never_interleave_records",
                        "--test-threads=1",
                        "--nocapture",
                    ])
                    .env(CHILD_PATH, &path)
                    .env(CHILD_WORKER, worker)
                    .output()
                    .unwrap()
            })
            .collect();
        for child in &children {
            assert!(
                child.status.success(),
                "child journal writer failed: {}",
                String::from_utf8_lossy(&child.stderr)
            );
        }

        let loaded = TransferJournal::new(&path).load().unwrap();
        assert_eq!(
            loaded.stats.skipped_lines, 0,
            "no interleaved partial lines"
        );
        assert_eq!(loaded.stats.events, 400);
        let records = loaded.records();
        assert_eq!(records.len(), 200);
        assert!(
            records
                .iter()
                .all(|record| record.state == CopyRecordState::Completed)
        );
        let raw = fs::read_to_string(&path).unwrap();
        assert_eq!(raw.lines().count(), 401, "header plus 400 events");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn ensure_data_dir_rejects_a_file_at_the_target_path() {
        let dir = temp_dir("not-a-dir");
        let path = dir.join("olyvo");
        fs::write(&path, b"not a directory").unwrap();
        let error = ensure_data_dir(&path).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::InvalidInput);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn ignored_events_are_reported_separately_from_broken_lines() {
        let dir = temp_dir("ignored");
        let path = dir.join(JOURNAL_FILE_NAME);
        let mut lines = vec![serde_json::to_string(&started("run-1", 100)).unwrap()];
        // Valid JSON, but nothing it describes can be trusted.
        lines.push(
            serde_json::json!({
                "event": "finished",
                "id": "ghost",
                "at": 101,
                "state": "completed",
                "items": [],
            })
            .to_string(),
        );
        lines.push(
            serde_json::json!({
                "event": "started",
                "id": "run-bad",
                "at": 102,
                "source": "/etc/passwd",
                "destination": "backup:Projects",
                "items": [{"name": "passwd", "is_dir": false}],
            })
            .to_string(),
        );
        lines.push("not json".to_owned());
        fs::write(&path, lines.join("\n") + "\n").unwrap();

        let loaded = TransferJournal::new(&path).load().unwrap();
        assert_eq!(loaded.stats.events, 3);
        assert_eq!(loaded.stats.skipped_lines, 1);
        assert_eq!(loaded.records().len(), 1);
        assert_eq!(loaded.ignored_events(), 2);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn elapsed_labels_are_monotonic_and_tolerate_future_events() {
        let now = 1_700_000_000;
        assert_eq!(elapsed_label(now, now), "刚刚");
        assert_eq!(elapsed_label(now - 59, now), "刚刚");
        assert_eq!(elapsed_label(now - 60, now), "1 分钟前");
        assert_eq!(elapsed_label(now - 3_599, now), "59 分钟前");
        assert_eq!(elapsed_label(now - 3_600, now), "1 小时前");
        assert_eq!(elapsed_label(now - 86_400, now), "1 天前");
        assert_eq!(elapsed_label(now - 30 * 86_400, now), "超过 30 天");
        // A clock that moved backwards must not panic or claim a negative age.
        assert_eq!(elapsed_label(now + 5_000, now), "刚刚");
    }
}
