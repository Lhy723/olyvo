//! Durable download audit: an append-only `downloads.jsonl` next to the
//! transfer journal and the upload audit.
//!
//! Mirroring `uploads.jsonl` (ADR-0018), this file is private local evidence
//! that a download started and how it settled. It never stores a raw local
//! path, byte size, content, credential or provider output: a `Started` record
//! carries only the download id, a wall-clock timestamp and the remote-relative
//! source path; a `Finished` record carries only the id, timestamp and status.
//!
//! On-disk invariants:
//!
//! - `downloads.jsonl`, its rotated segments and its `.lock` file are `0600`
//!   inside the `0700` Olyvo data directory (modes corrected on open).
//! - A new file starts with `{"olyvo_downloads":1}`; a newer header is refused
//!   instead of being appended to.
//! - Appends take an exclusive file lock, write one complete line and
//!   `sync_data` before returning. `DownloadService` writes `DownloadStarted`
//!   before spawning the copy worker.
//! - Rotation happens only before a `DownloadStarted` event, keeping the
//!   newest segments.
//! - Download ids reset to 1 each process, so reconstruction groups by event
//!   sequence: a new `DownloadStarted` for an id that still has an open record
//!   closes the older one as `Interrupted`, and any record still open at the
//!   end of the file is `Interrupted`.

use crate::models::{
    activity_history::{StoredActivityOutcome, StoredActivityRecord},
    activity_model::ActivityKind,
};
use olyvo_journal::{default_data_dir, ensure_data_dir, ensure_private_file_mode};
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    fs::{self, File, OpenOptions},
    io::{self, Read as _, Seek as _, SeekFrom, Write as _},
    path::{Path, PathBuf},
    time::{SystemTime, UNIX_EPOCH},
};

/// Download audit file name inside the Olyvo data directory.
pub(crate) const DOWNLOADS_JOURNAL_FILE_NAME: &str = "downloads.jsonl";
/// Current on-disk format version.
pub(crate) const DOWNLOADS_FORMAT_VERSION: u32 = 1;
/// Rotate before a new download once the current file reaches this size.
pub(crate) const DOWNLOADS_MAX_BYTES: u64 = 1024 * 1024;
/// Rotated segments kept next to the current file.
pub(crate) const DOWNLOADS_RETAINED_SEGMENTS: usize = 2;

const LOCK_FILE_SUFFIX: &str = ".lock";
#[cfg(unix)]
const FILE_MODE: u32 = 0o600;

fn header_line() -> String {
    format!("{{\"olyvo_downloads\":{DOWNLOADS_FORMAT_VERSION}}}")
}

/// Milliseconds since the Unix epoch, the only timestamp recorded.
pub(crate) fn unix_ms_now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |elapsed| {
            u64::try_from(elapsed.as_millis()).unwrap_or(u64::MAX)
        })
}

/// One durable download audit record. `source` is remote-relative only.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum DownloadAuditEvent {
    /// Written before the download worker is spawned.
    DownloadStarted {
        id: u64,
        at_unix_ms: u64,
        source: String,
    },
    /// Terminal outcome of one download attempt.
    DownloadFinished {
        id: u64,
        at_unix_ms: u64,
        status: DownloadAuditStatus,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum DownloadAuditStatus {
    Completed,
    Failed,
    Cancelled,
}

impl DownloadAuditStatus {
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Self::Completed => "completed",
            Self::Failed => "failed",
            Self::Cancelled => "cancelled",
        }
    }

    fn parse(value: &str) -> Option<Self> {
        match value {
            "completed" => Some(Self::Completed),
            "failed" => Some(Self::Failed),
            "cancelled" => Some(Self::Cancelled),
            _ => None,
        }
    }

    fn outcome(self) -> StoredActivityOutcome {
        match self {
            Self::Completed => StoredActivityOutcome::Completed,
            Self::Failed => StoredActivityOutcome::Failed,
            Self::Cancelled => StoredActivityOutcome::Cancelled,
        }
    }
}

impl DownloadAuditEvent {
    pub(crate) fn download_id(&self) -> u64 {
        match self {
            Self::DownloadStarted { id, .. } | Self::DownloadFinished { id, .. } => *id,
        }
    }

    fn to_json(&self) -> Value {
        match self {
            Self::DownloadStarted {
                id,
                at_unix_ms,
                source,
            } => json!({
                "event": "download_started",
                "id": id,
                "at_unix_ms": at_unix_ms,
                "source": source,
            }),
            Self::DownloadFinished {
                id,
                at_unix_ms,
                status,
            } => json!({
                "event": "download_finished",
                "id": id,
                "at_unix_ms": at_unix_ms,
                "status": status.as_str(),
            }),
        }
    }

    fn from_json(value: &Value) -> Option<Self> {
        let object = value.as_object()?;
        let id = object.get("id")?.as_u64()?;
        let at_unix_ms = object.get("at_unix_ms")?.as_u64()?;
        match object.get("event")?.as_str()? {
            "download_started" => Some(Self::DownloadStarted {
                id,
                at_unix_ms,
                source: object.get("source")?.as_str()?.to_owned(),
            }),
            "download_finished" => Some(Self::DownloadFinished {
                id,
                at_unix_ms,
                status: DownloadAuditStatus::parse(object.get("status")?.as_str()?)?,
            }),
            _ => None,
        }
    }
}

/// Handle to the append-only download audit file.
#[derive(Debug, Clone)]
pub(crate) struct DownloadAudit {
    path: PathBuf,
    max_bytes: u64,
    retained_segments: usize,
}

/// Everything readable back from the download audit, oldest segment first.
#[derive(Debug, Default)]
pub(crate) struct DownloadAuditHistory {
    pub(crate) events: Vec<DownloadAuditEvent>,
    /// Unparseable lines (a torn tail after a crash, or foreign text).
    pub(crate) skipped_lines: usize,
    /// Well-formed records of a kind this build does not know.
    pub(crate) unknown_events: usize,
}

#[derive(Debug)]
struct OpenDownload {
    id: u64,
    started_at_ms: u64,
    source: String,
}

impl OpenDownload {
    fn into_record(self, outcome: StoredActivityOutcome) -> StoredActivityRecord {
        StoredActivityRecord {
            kind: ActivityKind::Download,
            id: self.id,
            started_at_ms: self.started_at_ms,
            path: self.source,
            outcome,
            planned_files: 0,
            planned_directories: 0,
            uploaded: 0,
            skipped: 0,
            failed: 0,
            cancelled: 0,
        }
    }
}

impl DownloadAuditHistory {
    pub(crate) fn download_started(&self, download_id: u64) -> bool {
        self.events.iter().any(|event| {
            matches!(event, DownloadAuditEvent::DownloadStarted { id, .. } if *id == download_id)
        })
    }

    pub(crate) fn download_finished(&self, download_id: u64) -> Option<DownloadAuditStatus> {
        self.events.iter().rev().find_map(|event| match event {
            DownloadAuditEvent::DownloadFinished { id, status, .. } if *id == download_id => {
                Some(*status)
            }
            _ => None,
        })
    }

    /// Reconstructs durable history records in event sequence. A new
    /// `DownloadStarted` reusing an id closes its still-open predecessor as
    /// `Interrupted`; records still open at end of file stay `Interrupted`.
    pub(crate) fn activity_records(&self) -> Vec<StoredActivityRecord> {
        let mut records = Vec::new();
        let mut open: BTreeMap<u64, OpenDownload> = BTreeMap::new();
        for event in &self.events {
            match event {
                DownloadAuditEvent::DownloadStarted {
                    id,
                    at_unix_ms,
                    source,
                } => {
                    if let Some(previous) = open.remove(id) {
                        records.push(previous.into_record(StoredActivityOutcome::Interrupted));
                    }
                    open.insert(
                        *id,
                        OpenDownload {
                            id: *id,
                            started_at_ms: *at_unix_ms,
                            source: source.clone(),
                        },
                    );
                }
                DownloadAuditEvent::DownloadFinished { id, status, .. } => {
                    if let Some(current) = open.remove(id) {
                        records.push(current.into_record(status.outcome()));
                    }
                }
            }
        }
        for (_, current) in open {
            records.push(current.into_record(StoredActivityOutcome::Interrupted));
        }
        records.sort_by(|left, right| {
            left.started_at_ms
                .cmp(&right.started_at_ms)
                .then_with(|| left.id.cmp(&right.id))
        });
        records
    }
}

impl DownloadAudit {
    pub(crate) fn new(path: impl Into<PathBuf>) -> Self {
        Self {
            path: path.into(),
            max_bytes: DOWNLOADS_MAX_BYTES,
            retained_segments: DOWNLOADS_RETAINED_SEGMENTS,
        }
    }

    /// Audit in the default per-user data directory, if one exists.
    pub(crate) fn open_default() -> Option<Self> {
        Some(Self::new(
            default_data_dir()?.join(DOWNLOADS_JOURNAL_FILE_NAME),
        ))
    }

    #[must_use]
    pub(crate) fn with_rotation(mut self, max_bytes: u64, retained_segments: usize) -> Self {
        self.max_bytes = max_bytes;
        self.retained_segments = retained_segments;
        self
    }

    pub(crate) fn path(&self) -> &Path {
        &self.path
    }

    /// Appends one record and makes it durable before returning.
    pub(crate) fn append(&self, event: &DownloadAuditEvent) -> io::Result<()> {
        let parent = self
            .path
            .parent()
            .filter(|parent| !parent.as_os_str().is_empty())
            .map(Path::to_path_buf);
        if let Some(parent) = parent.as_deref() {
            ensure_data_dir(parent)?;
        }
        let line = serde_json::to_string(&event.to_json())
            .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))?;
        debug_assert!(!line.contains('\n'), "audit records are single lines");

        let _lock = self.acquire_lock()?;
        validate_segment_format(&self.path)?;
        for index in 1..=self.retained_segments {
            validate_segment_format(&self.segment_path(index))?;
        }
        let rotated = matches!(event, DownloadAuditEvent::DownloadStarted { .. })
            && self.rotate_if_needed_locked()?;
        let existed = self.path.exists();
        let mut file = open_private_append(&self.path)?;
        ensure_private_file_mode(&self.path)?;
        let len = file.metadata()?.len();
        let mut record = Vec::with_capacity(line.len() + 32);
        if len == 0 {
            record.extend_from_slice(header_line().as_bytes());
            record.push(b'\n');
        } else {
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
        // Durable before the caller relies on the record.
        file.sync_data()?;
        if (rotated || !existed)
            && let Some(parent) = parent.as_deref()
        {
            sync_directory(parent)?;
        }
        Ok(())
    }

    /// Reads every segment, oldest first. Malformed lines are counted and
    /// skipped; a header naming a newer format is an error.
    pub(crate) fn load(&self) -> io::Result<DownloadAuditHistory> {
        let mut history = DownloadAuditHistory::default();
        for index in (1..=self.retained_segments).rev() {
            self.read_segment(&self.segment_path(index), &mut history)?;
        }
        self.read_segment(&self.path, &mut history)?;
        Ok(history)
    }

    fn read_segment(&self, path: &Path, history: &mut DownloadAuditHistory) -> io::Result<()> {
        let bytes = match fs::read(path) {
            Ok(bytes) => bytes,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
            Err(error) => return Err(error),
        };
        ensure_private_file_mode(path)?;
        for raw in bytes.split(|byte| *byte == b'\n') {
            if raw.is_empty() {
                continue;
            }
            let Ok(text) = std::str::from_utf8(raw) else {
                history.skipped_lines += 1;
                continue;
            };
            let Ok(value) = serde_json::from_str::<Value>(text) else {
                history.skipped_lines += 1;
                continue;
            };
            if let Some(version) = value.get("olyvo_downloads").and_then(Value::as_u64) {
                if version > u64::from(DOWNLOADS_FORMAT_VERSION) {
                    return Err(unsupported_version(path, version));
                }
                continue;
            }
            match DownloadAuditEvent::from_json(&value) {
                Some(event) => history.events.push(event),
                None if value.get("event").is_some() => history.unknown_events += 1,
                None => history.skipped_lines += 1,
            }
        }
        Ok(())
    }

    fn segment_path(&self, index: usize) -> PathBuf {
        let mut name = self.path.as_os_str().to_owned();
        name.push(format!(".{index}"));
        PathBuf::from(name)
    }

    fn lock_path(&self) -> PathBuf {
        let mut name = self.path.as_os_str().to_owned();
        name.push(LOCK_FILE_SUFFIX);
        PathBuf::from(name)
    }

    fn acquire_lock(&self) -> io::Result<File> {
        let file = open_private_lock(&self.lock_path())?;
        file.lock()?;
        Ok(file)
    }

    /// Shifts segments and moves the current file to `.1` when it is full.
    /// Only called before a `DownloadStarted` record, under the lock.
    fn rotate_if_needed_locked(&self) -> io::Result<bool> {
        let Ok(metadata) = fs::metadata(&self.path) else {
            return Ok(false);
        };
        if metadata.len() < self.max_bytes {
            return Ok(false);
        }
        if self.retained_segments == 0 {
            fs::remove_file(&self.path)?;
            return Ok(true);
        }
        let oldest = self.segment_path(self.retained_segments);
        match fs::remove_file(&oldest) {
            Ok(()) => {}
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return Err(error),
        }
        for index in (1..self.retained_segments).rev() {
            let from = self.segment_path(index);
            let to = self.segment_path(index + 1);
            match fs::rename(&from, &to) {
                Ok(()) => {}
                Err(error) if error.kind() == io::ErrorKind::NotFound => {}
                Err(error) => return Err(error),
            }
        }
        fs::rename(&self.path, self.segment_path(1))?;
        Ok(true)
    }
}

fn unsupported_version(path: &Path, version: u64) -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidData,
        format!(
            "download audit {} uses format version {version}, but this build supports version {DOWNLOADS_FORMAT_VERSION}",
            path.display()
        ),
    )
}

/// Refuses to append to (or read as complete) a segment of a newer format.
fn validate_segment_format(path: &Path) -> io::Result<()> {
    let mut file = match File::open(path) {
        Ok(file) => file,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(error),
    };
    let mut first = String::new();
    let mut buffer = [0u8; 512];
    let read = file.read(&mut buffer)?;
    first.push_str(&String::from_utf8_lossy(&buffer[..read]));
    let line = first.lines().next().unwrap_or_default();
    if let Ok(value) = serde_json::from_str::<Value>(line)
        && let Some(version) = value.get("olyvo_downloads").and_then(Value::as_u64)
        && version > u64::from(DOWNLOADS_FORMAT_VERSION)
    {
        return Err(unsupported_version(path, version));
    }
    Ok(())
}

fn open_private_append(path: &Path) -> io::Result<File> {
    let mut options = OpenOptions::new();
    options.read(true).append(true).create(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt as _;
        options.mode(FILE_MODE);
    }
    options.open(path)
}

fn open_private_lock(path: &Path) -> io::Result<File> {
    let mut options = OpenOptions::new();
    options.read(true).write(true).create(true).truncate(false);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt as _;
        options.mode(FILE_MODE);
    }
    let file = options.open(path)?;
    ensure_private_file_mode(path)?;
    Ok(file)
}

fn sync_directory(path: &Path) -> io::Result<()> {
    match File::open(path).and_then(|dir| dir.sync_all()) {
        Ok(()) => Ok(()),
        // Some filesystems reject fsync on a directory; the file data itself
        // was already synced.
        Err(error)
            if matches!(
                error.kind(),
                io::ErrorKind::InvalidInput | io::ErrorKind::PermissionDenied
            ) =>
        {
            Ok(())
        }
        Err(error) => Err(error),
    }
}

#[cfg(test)]
mod tests {
    use super::{
        DOWNLOADS_FORMAT_VERSION, DownloadAudit, DownloadAuditEvent, DownloadAuditStatus,
        header_line,
    };
    use crate::models::activity_history::StoredActivityOutcome;
    use std::{fs, path::PathBuf};

    fn temp_dir(tag: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("olyvo-download-audit-{tag}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn started(id: u64, at: u64, source: &str) -> DownloadAuditEvent {
        DownloadAuditEvent::DownloadStarted {
            id,
            at_unix_ms: at,
            source: source.to_owned(),
        }
    }

    fn finished(id: u64, at: u64, status: DownloadAuditStatus) -> DownloadAuditEvent {
        DownloadAuditEvent::DownloadFinished {
            id,
            at_unix_ms: at,
            status,
        }
    }

    #[cfg(unix)]
    #[test]
    fn appends_are_private_header_first_and_round_trip() {
        use std::os::unix::fs::PermissionsExt as _;

        let dir = temp_dir("round-trip");
        let audit = DownloadAudit::new(dir.join("downloads.jsonl"));
        audit.append(&started(1, 10, "docs/report.pdf")).unwrap();
        audit
            .append(&finished(1, 20, DownloadAuditStatus::Completed))
            .unwrap();

        let text = fs::read_to_string(audit.path()).unwrap();
        assert!(text.starts_with(&header_line()));
        assert!(text.contains("\"source\":\"docs/report.pdf\""));
        assert!(!text.contains("/tmp/"), "no local path is recorded");
        assert!(!text.contains(dir.to_str().unwrap()));
        assert!(!text.contains("bytes"), "no size is recorded");
        assert_eq!(
            fs::metadata(audit.path()).unwrap().permissions().mode() & 0o777,
            0o600
        );
        assert_eq!(
            fs::metadata(&dir).unwrap().permissions().mode() & 0o777,
            0o700
        );
        let lock = dir.join("downloads.jsonl.lock");
        assert!(lock.is_file(), "the sibling lock file is created");
        assert_eq!(
            fs::metadata(&lock).unwrap().permissions().mode() & 0o777,
            0o600
        );

        let history = audit.load().unwrap();
        assert_eq!(history.skipped_lines, 0);
        assert_eq!(history.unknown_events, 0);
        assert!(history.download_started(1));
        assert_eq!(
            history.download_finished(1),
            Some(DownloadAuditStatus::Completed)
        );
        let records = history.activity_records();
        assert_eq!(records.len(), 1);
        assert_eq!(records[0].id, 1);
        assert_eq!(records[0].path, "docs/report.pdf");
        assert_eq!(records[0].outcome, StoredActivityOutcome::Completed);
        assert_eq!(records[0].started_at_ms, 10);
        assert!(!records[0].is_upload());
    }

    #[test]
    fn a_newer_format_is_refused_instead_of_mixed() {
        let dir = temp_dir("newer");
        let path = dir.join("downloads.jsonl");
        fs::write(&path, "{\"olyvo_downloads\":2}\n").unwrap();
        let audit = DownloadAudit::new(&path);
        assert!(audit.append(&started(1, 10, "a.pdf")).is_err());
        assert!(audit.load().is_err());
        assert_eq!(
            fs::read_to_string(&path).unwrap(),
            "{\"olyvo_downloads\":2}\n",
            "the newer file was not modified"
        );
        assert_eq!(DOWNLOADS_FORMAT_VERSION, 1);
    }

    #[test]
    fn rotation_keeps_the_newest_segments_and_drops_old_ones() {
        let dir = temp_dir("rotation");
        let audit = DownloadAudit::new(dir.join("downloads.jsonl")).with_rotation(1, 2);
        for id in 1..=4 {
            audit
                .append(&started(id, id * 10, &format!("f{id}.pdf")))
                .unwrap();
        }
        let history = audit.load().unwrap();
        assert!(history.download_started(4));
        assert!(history.download_started(3));
        assert!(
            !history.download_started(1),
            "the oldest segment was pruned"
        );
        let records = history.activity_records();
        assert_eq!(
            records.iter().map(|record| record.id).collect::<Vec<_>>(),
            vec![2, 3, 4]
        );
    }

    #[test]
    fn a_torn_tail_is_terminated_and_the_next_record_survives() {
        let dir = temp_dir("torn");
        let path = dir.join("downloads.jsonl");
        let audit = DownloadAudit::new(&path);
        audit.append(&started(1, 10, "a.pdf")).unwrap();
        let mut handle = fs::OpenOptions::new().append(true).open(&path).unwrap();
        use std::io::Write as _;
        handle.write_all(b"{\"event\":\"download_fin").unwrap();
        drop(handle);
        audit
            .append(&finished(1, 20, DownloadAuditStatus::Cancelled))
            .unwrap();
        let history = audit.load().unwrap();
        assert_eq!(history.skipped_lines, 1);
        assert_eq!(
            history.download_finished(1),
            Some(DownloadAuditStatus::Cancelled)
        );
    }

    #[test]
    fn unknown_event_kinds_are_counted_not_fatal() {
        let dir = temp_dir("unknown");
        let path = dir.join("downloads.jsonl");
        fs::write(
            &path,
            format!("{}\n{{\"event\":\"future\",\"id\":1}}\n", header_line()),
        )
        .unwrap();
        let history = DownloadAudit::new(&path).load().unwrap();
        assert_eq!(history.unknown_events, 1);
        assert!(history.events.is_empty());
    }

    #[test]
    fn concurrent_appends_serialize_complete_lines_behind_the_lock() {
        let dir = temp_dir("lock");
        let audit = std::sync::Arc::new(DownloadAudit::new(dir.join("downloads.jsonl")));
        let mut handles = Vec::new();
        for worker in 1..=4u64 {
            let audit = std::sync::Arc::clone(&audit);
            handles.push(std::thread::spawn(move || {
                for step in 1..=10u64 {
                    let id = worker * 100 + step;
                    audit
                        .append(&started(id, id, &format!("w{worker}/{step}.pdf")))
                        .unwrap();
                }
            }));
        }
        for handle in handles {
            handle.join().unwrap();
        }
        let history = audit.load().unwrap();
        assert_eq!(history.events.len(), 40);
        assert_eq!(history.skipped_lines, 0);
        assert_eq!(history.unknown_events, 0);
        // Every append was a complete line: all 40 ids reconstruct as open
        // interrupted records (no finish was written).
        assert_eq!(history.activity_records().len(), 40);
    }

    #[test]
    fn records_group_by_sequence_when_ids_reuse_across_sessions() {
        let dir = temp_dir("reuse");
        let audit = DownloadAudit::new(dir.join("downloads.jsonl"));
        // Session 1: id 1 completed.
        audit.append(&started(1, 100, "a.pdf")).unwrap();
        audit
            .append(&finished(1, 110, DownloadAuditStatus::Completed))
            .unwrap();
        // Session 2: same id 1 failed; id 2 cancelled.
        audit.append(&started(1, 200, "b.pdf")).unwrap();
        audit
            .append(&finished(1, 210, DownloadAuditStatus::Failed))
            .unwrap();
        audit.append(&started(2, 300, "c.pdf")).unwrap();
        audit
            .append(&finished(2, 310, DownloadAuditStatus::Cancelled))
            .unwrap();
        // Session 3: id 5 starts twice without finishing; the first is closed
        // as interrupted when the second reuses the id, and the second is
        // completed. A later id 1 start stays open at end of file.
        audit.append(&started(5, 400, "old.pdf")).unwrap();
        audit.append(&started(5, 500, "new.pdf")).unwrap();
        audit
            .append(&finished(5, 510, DownloadAuditStatus::Completed))
            .unwrap();
        audit.append(&started(1, 600, "dangling.pdf")).unwrap();

        let records = audit.load().unwrap().activity_records();
        let summary: Vec<(u64, u64, &str, StoredActivityOutcome)> = records
            .iter()
            .map(|record| {
                (
                    record.id,
                    record.started_at_ms,
                    record.path.as_str(),
                    record.outcome,
                )
            })
            .collect();
        assert_eq!(
            summary,
            vec![
                (1, 100, "a.pdf", StoredActivityOutcome::Completed),
                (1, 200, "b.pdf", StoredActivityOutcome::Failed),
                (2, 300, "c.pdf", StoredActivityOutcome::Cancelled),
                (5, 400, "old.pdf", StoredActivityOutcome::Interrupted),
                (5, 500, "new.pdf", StoredActivityOutcome::Completed),
                (1, 600, "dangling.pdf", StoredActivityOutcome::Interrupted),
            ]
        );
        // Reused ids keep distinct stable keys thanks to the start instant.
        assert_ne!(records[0].key_label(), records[1].key_label());
    }

    #[test]
    fn orphan_finish_without_start_is_ignored() {
        let dir = temp_dir("orphan");
        let audit = DownloadAudit::new(dir.join("downloads.jsonl"));
        audit
            .append(&finished(9, 20, DownloadAuditStatus::Completed))
            .unwrap();
        assert!(audit.load().unwrap().activity_records().is_empty());
    }
}
