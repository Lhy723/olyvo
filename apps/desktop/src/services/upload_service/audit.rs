//! Durable upload audit: an append-only `uploads.jsonl` next to the transfer
//! journal.
//!
//! Why a separate file instead of new events in `transfers.jsonl` (ADR-0018):
//! the transfer journal folds `Started`/`Finished`/`ItemFinished` into
//! `CopyRecord`s keyed by run id, and its event enum lives in `olyvo-domain` /
//! `olyvo-journal`, outside this mission's scope. Adding an upload event there
//! would risk corrupting that folding for a feature whose records have a
//! different shape (a local source manifest, pre-write skip decisions and
//! per-file verification). A separate journal keeps the copy history intact.
//!
//! On-disk invariants, matching the transfer journal:
//!
//! - `uploads.jsonl`, its rotated segments and its `.lock` file are `0600`
//!   inside the `0700` Olyvo data directory (modes corrected on open).
//! - A new file starts with `{"olyvo_uploads":1}`; a newer header is refused
//!   instead of being appended to.
//! - Appends take an exclusive file lock, write one complete line and
//!   `sync_data` before returning. The service writes `JobStarted` before the
//!   first remote write, so a crash cannot leave an upload with no record.
//! - Rotation happens only before a `JobStarted` event, keeping the newest
//!   segments.
//! - Records contain destination-relative paths only: no local paths, no
//!   credentials, no file contents and no provider output.

use crate::models::activity_history::{StoredActivityOutcome, StoredActivityRecord};
use crate::models::activity_model::ActivityKind;
use olyvo_journal::{default_data_dir, ensure_data_dir, ensure_private_file_mode};
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    fs::{self, File, OpenOptions},
    io::{self, Read as _, Seek as _, SeekFrom, Write as _},
    path::{Path, PathBuf},
    time::{SystemTime, UNIX_EPOCH},
};

/// Upload audit file name inside the Olyvo data directory.
pub(crate) const UPLOADS_JOURNAL_FILE_NAME: &str = "uploads.jsonl";
/// Current on-disk format version.
pub(crate) const UPLOADS_FORMAT_VERSION: u32 = 1;
/// Rotate before a new job once the current file reaches this size.
pub(crate) const UPLOADS_MAX_BYTES: u64 = 1024 * 1024;
/// Rotated segments kept next to the current file.
pub(crate) const UPLOADS_RETAINED_SEGMENTS: usize = 2;

const LOCK_FILE_SUFFIX: &str = ".lock";
#[cfg(unix)]
const FILE_MODE: u32 = 0o600;

fn header_line() -> String {
    format!("{{\"olyvo_uploads\":{UPLOADS_FORMAT_VERSION}}}")
}

/// Milliseconds since the Unix epoch, the only timestamp recorded.
pub(crate) fn unix_ms_now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |elapsed| {
            u64::try_from(elapsed.as_millis()).unwrap_or(u64::MAX)
        })
}

/// One durable audit record. Every path is destination-relative.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum UploadAuditEvent {
    /// Written and synced before the first remote write of a job.
    JobStarted {
        job_id: u64,
        at_unix_ms: u64,
        files: usize,
        directories: usize,
        /// Destination root relative path, without the remote name.
        destination_root: String,
    },
    /// One file settled; `verified` is true only after a fresh listing
    /// confirmed the object.
    FileFinished {
        job_id: u64,
        at_unix_ms: u64,
        relative_path: String,
        status: UploadAuditFileStatus,
        verified: bool,
    },
    /// Terminal summary of one job.
    JobFinished {
        job_id: u64,
        at_unix_ms: u64,
        status: UploadAuditJobStatus,
        uploaded: usize,
        skipped: usize,
        failed: usize,
        cancelled: usize,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum UploadAuditFileStatus {
    Uploaded,
    Skipped,
    Failed,
    Cancelled,
}

impl UploadAuditFileStatus {
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Self::Uploaded => "uploaded",
            Self::Skipped => "skipped",
            Self::Failed => "failed",
            Self::Cancelled => "cancelled",
        }
    }

    fn parse(value: &str) -> Option<Self> {
        match value {
            "uploaded" => Some(Self::Uploaded),
            "skipped" => Some(Self::Skipped),
            "failed" => Some(Self::Failed),
            "cancelled" => Some(Self::Cancelled),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum UploadAuditJobStatus {
    Completed,
    CompletedWithIssues,
    Failed,
    Cancelled,
}

impl UploadAuditJobStatus {
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Self::Completed => "completed",
            Self::CompletedWithIssues => "completed_with_issues",
            Self::Failed => "failed",
            Self::Cancelled => "cancelled",
        }
    }

    fn parse(value: &str) -> Option<Self> {
        match value {
            "completed" => Some(Self::Completed),
            "completed_with_issues" => Some(Self::CompletedWithIssues),
            "failed" => Some(Self::Failed),
            "cancelled" => Some(Self::Cancelled),
            _ => None,
        }
    }
}

impl UploadAuditEvent {
    pub(crate) fn job_id(&self) -> u64 {
        match self {
            Self::JobStarted { job_id, .. }
            | Self::FileFinished { job_id, .. }
            | Self::JobFinished { job_id, .. } => *job_id,
        }
    }

    fn to_json(&self) -> Value {
        match self {
            Self::JobStarted {
                job_id,
                at_unix_ms,
                files,
                directories,
                destination_root,
            } => json!({
                "event": "job_started",
                "job_id": job_id,
                "at_unix_ms": at_unix_ms,
                "files": files,
                "directories": directories,
                "destination_root": destination_root,
            }),
            Self::FileFinished {
                job_id,
                at_unix_ms,
                relative_path,
                status,
                verified,
            } => json!({
                "event": "file_finished",
                "job_id": job_id,
                "at_unix_ms": at_unix_ms,
                "relative_path": relative_path,
                "status": status.as_str(),
                "verified": verified,
            }),
            Self::JobFinished {
                job_id,
                at_unix_ms,
                status,
                uploaded,
                skipped,
                failed,
                cancelled,
            } => json!({
                "event": "job_finished",
                "job_id": job_id,
                "at_unix_ms": at_unix_ms,
                "status": status.as_str(),
                "uploaded": uploaded,
                "skipped": skipped,
                "failed": failed,
                "cancelled": cancelled,
            }),
        }
    }

    fn from_json(value: &Value) -> Option<Self> {
        let object = value.as_object()?;
        let job_id = object.get("job_id")?.as_u64()?;
        let at_unix_ms = object.get("at_unix_ms")?.as_u64()?;
        match object.get("event")?.as_str()? {
            "job_started" => Some(Self::JobStarted {
                job_id,
                at_unix_ms,
                files: usize::try_from(object.get("files")?.as_u64()?).ok()?,
                directories: usize::try_from(object.get("directories")?.as_u64()?).ok()?,
                destination_root: object.get("destination_root")?.as_str()?.to_owned(),
            }),
            "file_finished" => Some(Self::FileFinished {
                job_id,
                at_unix_ms,
                relative_path: object.get("relative_path")?.as_str()?.to_owned(),
                status: UploadAuditFileStatus::parse(object.get("status")?.as_str()?)?,
                verified: object.get("verified")?.as_bool()?,
            }),
            "job_finished" => Some(Self::JobFinished {
                job_id,
                at_unix_ms,
                status: UploadAuditJobStatus::parse(object.get("status")?.as_str()?)?,
                uploaded: usize::try_from(object.get("uploaded")?.as_u64()?).ok()?,
                skipped: usize::try_from(object.get("skipped")?.as_u64()?).ok()?,
                failed: usize::try_from(object.get("failed")?.as_u64()?).ok()?,
                cancelled: usize::try_from(object.get("cancelled")?.as_u64()?).ok()?,
            }),
            _ => None,
        }
    }
}

/// Handle to the append-only upload audit file.
#[derive(Debug, Clone)]
pub(crate) struct UploadAudit {
    path: PathBuf,
    max_bytes: u64,
    retained_segments: usize,
}

/// Everything readable back from the audit, oldest segment first.
#[derive(Debug, Default)]
pub(crate) struct UploadAuditHistory {
    pub(crate) events: Vec<UploadAuditEvent>,
    /// Unparseable lines (a torn tail after a crash, or foreign text).
    pub(crate) skipped_lines: usize,
    /// Well-formed records of a kind this build does not know.
    pub(crate) unknown_events: usize,
}

impl UploadAuditHistory {
    pub(crate) fn job_started(&self, job_id: u64) -> bool {
        self.events.iter().any(|event| {
            matches!(event, UploadAuditEvent::JobStarted { job_id: id, .. } if *id == job_id)
        })
    }

    pub(crate) fn job_finished(&self, job_id: u64) -> Option<UploadAuditJobStatus> {
        self.events.iter().rev().find_map(|event| match event {
            UploadAuditEvent::JobFinished {
                job_id: id, status, ..
            } if *id == job_id => Some(*status),
            _ => None,
        })
    }

    pub(crate) fn files_for(&self, job_id: u64) -> Vec<(String, UploadAuditFileStatus, bool)> {
        self.events
            .iter()
            .filter_map(|event| match event {
                UploadAuditEvent::FileFinished {
                    job_id: id,
                    relative_path,
                    status,
                    verified,
                    ..
                } if *id == job_id => Some((relative_path.clone(), *status, *verified)),
                _ => None,
            })
            .collect()
    }

    /// Reconstructs durable upload history records in event sequence.
    ///
    /// A `JobStarted` reusing a job id that is still open closes the older
    /// record as `Interrupted`; a record still open at end of file stays
    /// `Interrupted`. `JobFinished` summary counts win; for an interrupted
    /// record the `FileFinished` checkpoints provide the counts.
    pub(crate) fn activity_records(&self) -> Vec<StoredActivityRecord> {
        let mut records = Vec::new();
        let mut open: BTreeMap<u64, OpenUpload> = BTreeMap::new();
        for event in &self.events {
            match event {
                UploadAuditEvent::JobStarted {
                    job_id,
                    at_unix_ms,
                    files,
                    directories,
                    destination_root,
                } => {
                    if let Some(previous) = open.remove(job_id) {
                        records.push(previous.into_record(StoredActivityOutcome::Interrupted));
                    }
                    open.insert(
                        *job_id,
                        OpenUpload {
                            job_id: *job_id,
                            started_at_ms: *at_unix_ms,
                            planned_files: *files,
                            planned_directories: *directories,
                            destination_root: destination_root.clone(),
                            uploaded: 0,
                            skipped: 0,
                            failed: 0,
                            cancelled: 0,
                        },
                    );
                }
                UploadAuditEvent::FileFinished { job_id, status, .. } => {
                    let Some(current) = open.get_mut(job_id) else {
                        continue;
                    };
                    match status {
                        UploadAuditFileStatus::Uploaded => current.uploaded += 1,
                        UploadAuditFileStatus::Skipped => current.skipped += 1,
                        UploadAuditFileStatus::Failed => current.failed += 1,
                        UploadAuditFileStatus::Cancelled => current.cancelled += 1,
                    }
                }
                UploadAuditEvent::JobFinished {
                    job_id,
                    status,
                    uploaded,
                    skipped,
                    failed,
                    cancelled,
                    ..
                } => {
                    let Some(mut current) = open.remove(job_id) else {
                        continue;
                    };
                    current.uploaded = *uploaded;
                    current.skipped = *skipped;
                    current.failed = *failed;
                    current.cancelled = *cancelled;
                    let outcome = match status {
                        UploadAuditJobStatus::Completed => StoredActivityOutcome::Completed,
                        // Partial work is never reported as completed.
                        UploadAuditJobStatus::CompletedWithIssues
                        | UploadAuditJobStatus::Failed => StoredActivityOutcome::Failed,
                        UploadAuditJobStatus::Cancelled => StoredActivityOutcome::Cancelled,
                    };
                    records.push(current.into_record(outcome));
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

#[derive(Debug)]
struct OpenUpload {
    job_id: u64,
    started_at_ms: u64,
    planned_files: usize,
    planned_directories: usize,
    destination_root: String,
    uploaded: usize,
    skipped: usize,
    failed: usize,
    cancelled: usize,
}

impl OpenUpload {
    fn into_record(self, outcome: StoredActivityOutcome) -> StoredActivityRecord {
        StoredActivityRecord {
            kind: ActivityKind::Upload,
            id: self.job_id,
            started_at_ms: self.started_at_ms,
            path: self.destination_root,
            outcome,
            planned_files: self.planned_files,
            planned_directories: self.planned_directories,
            uploaded: self.uploaded,
            skipped: self.skipped,
            failed: self.failed,
            cancelled: self.cancelled,
        }
    }
}

impl UploadAudit {
    pub(crate) fn new(path: impl Into<PathBuf>) -> Self {
        Self {
            path: path.into(),
            max_bytes: UPLOADS_MAX_BYTES,
            retained_segments: UPLOADS_RETAINED_SEGMENTS,
        }
    }

    /// Audit in the default per-user data directory, if one exists.
    pub(crate) fn open_default() -> Option<Self> {
        Some(Self::new(
            default_data_dir()?.join(UPLOADS_JOURNAL_FILE_NAME),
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
    pub(crate) fn append(&self, event: &UploadAuditEvent) -> io::Result<()> {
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
        let rotated = matches!(event, UploadAuditEvent::JobStarted { .. })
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
        // Durable before the caller starts the first remote write.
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
    pub(crate) fn load(&self) -> io::Result<UploadAuditHistory> {
        let mut history = UploadAuditHistory::default();
        for index in (1..=self.retained_segments).rev() {
            self.read_segment(&self.segment_path(index), &mut history)?;
        }
        self.read_segment(&self.path, &mut history)?;
        Ok(history)
    }

    fn read_segment(&self, path: &Path, history: &mut UploadAuditHistory) -> io::Result<()> {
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
            if let Some(version) = value.get("olyvo_uploads").and_then(Value::as_u64) {
                if version > u64::from(UPLOADS_FORMAT_VERSION) {
                    return Err(unsupported_version(path, version));
                }
                continue;
            }
            match UploadAuditEvent::from_json(&value) {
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
    /// Only called before a `JobStarted` record, under the lock.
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
            "upload audit {} uses format version {version}, but this build supports version {UPLOADS_FORMAT_VERSION}",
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
        && let Some(version) = value.get("olyvo_uploads").and_then(Value::as_u64)
        && version > u64::from(UPLOADS_FORMAT_VERSION)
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
        UPLOADS_FORMAT_VERSION, UploadAudit, UploadAuditEvent, UploadAuditFileStatus,
        UploadAuditJobStatus, header_line, unix_ms_now,
    };
    use crate::models::activity_history::StoredActivityOutcome;
    use std::{fs, path::PathBuf};

    fn temp_dir(tag: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("olyvo-upload-audit-{tag}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn started(job_id: u64) -> UploadAuditEvent {
        UploadAuditEvent::JobStarted {
            job_id,
            at_unix_ms: 1,
            files: 2,
            directories: 1,
            destination_root: "backup/docs".to_owned(),
        }
    }

    fn file(job_id: u64, path: &str, status: UploadAuditFileStatus) -> UploadAuditEvent {
        UploadAuditEvent::FileFinished {
            job_id,
            at_unix_ms: 2,
            relative_path: path.to_owned(),
            status,
            verified: status == UploadAuditFileStatus::Uploaded,
        }
    }

    #[cfg(unix)]
    #[test]
    fn appends_are_private_header_first_and_round_trip() {
        use std::os::unix::fs::PermissionsExt as _;

        let dir = temp_dir("round-trip");
        let audit = UploadAudit::new(dir.join("uploads.jsonl"));
        audit.append(&started(1)).unwrap();
        audit
            .append(&file(1, "sub/a.txt", UploadAuditFileStatus::Uploaded))
            .unwrap();
        audit
            .append(&file(1, "taken.txt", UploadAuditFileStatus::Skipped))
            .unwrap();
        audit
            .append(&UploadAuditEvent::JobFinished {
                job_id: 1,
                at_unix_ms: 3,
                status: UploadAuditJobStatus::Completed,
                uploaded: 1,
                skipped: 1,
                failed: 0,
                cancelled: 0,
            })
            .unwrap();

        let text = fs::read_to_string(audit.path()).unwrap();
        assert!(text.starts_with(&header_line()));
        assert!(!text.contains("/tmp/"), "no local path is recorded");
        assert!(!text.contains(dir.to_str().unwrap()));
        assert!(!text.contains("total_bytes"), "no size is recorded");
        assert_eq!(
            fs::metadata(audit.path()).unwrap().permissions().mode() & 0o777,
            0o600
        );
        assert_eq!(
            fs::metadata(&dir).unwrap().permissions().mode() & 0o777,
            0o700
        );

        let history = audit.load().unwrap();
        assert_eq!(history.skipped_lines, 0);
        assert_eq!(history.unknown_events, 0);
        assert!(history.job_started(1));
        assert_eq!(
            history.job_finished(1),
            Some(UploadAuditJobStatus::Completed)
        );
        assert_eq!(
            history.files_for(1),
            vec![
                (
                    "sub/a.txt".to_owned(),
                    UploadAuditFileStatus::Uploaded,
                    true
                ),
                (
                    "taken.txt".to_owned(),
                    UploadAuditFileStatus::Skipped,
                    false
                ),
            ]
        );
    }

    #[test]
    fn a_newer_format_is_refused_instead_of_mixed() {
        let dir = temp_dir("newer");
        let path = dir.join("uploads.jsonl");
        fs::write(&path, "{\"olyvo_uploads\":2}\n").unwrap();
        let audit = UploadAudit::new(&path);
        assert!(audit.append(&started(1)).is_err());
        assert!(audit.load().is_err());
        assert_eq!(
            fs::read_to_string(&path).unwrap(),
            "{\"olyvo_uploads\":2}\n",
            "the newer file was not modified"
        );
        assert_eq!(UPLOADS_FORMAT_VERSION, 1);
    }

    #[test]
    fn rotation_keeps_the_newest_segments_and_drops_old_ones() {
        let dir = temp_dir("rotation");
        let audit = UploadAudit::new(dir.join("uploads.jsonl")).with_rotation(1, 2);
        for job in 1..=4 {
            audit.append(&started(job)).unwrap();
        }
        let history = audit.load().unwrap();
        assert!(history.job_started(4));
        assert!(history.job_started(3));
        assert!(!history.job_started(1), "the oldest segment was pruned");
    }

    #[test]
    fn a_torn_tail_is_terminated_and_the_next_record_survives() {
        let dir = temp_dir("torn");
        let path = dir.join("uploads.jsonl");
        let audit = UploadAudit::new(&path);
        audit.append(&started(1)).unwrap();
        let mut handle = fs::OpenOptions::new().append(true).open(&path).unwrap();
        use std::io::Write as _;
        handle.write_all(b"{\"event\":\"file_fin").unwrap();
        drop(handle);
        audit
            .append(&file(1, "a.txt", UploadAuditFileStatus::Failed))
            .unwrap();
        let history = audit.load().unwrap();
        assert_eq!(history.skipped_lines, 1);
        assert_eq!(history.files_for(1).len(), 1);
    }

    #[test]
    fn unknown_event_kinds_are_counted_not_fatal() {
        let dir = temp_dir("unknown");
        let path = dir.join("uploads.jsonl");
        fs::write(
            &path,
            format!("{}\n{{\"event\":\"future\",\"job_id\":1}}\n", header_line()),
        )
        .unwrap();
        let history = UploadAudit::new(&path).load().unwrap();
        assert_eq!(history.unknown_events, 1);
        assert!(history.events.is_empty());
    }

    #[test]
    fn timestamp_is_a_real_epoch_reading() {
        assert!(unix_ms_now() > 1_700_000_000_000);
    }

    fn started_at(job_id: u64, at: u64, root: &str) -> UploadAuditEvent {
        UploadAuditEvent::JobStarted {
            job_id,
            at_unix_ms: at,
            files: 3,
            directories: 2,
            destination_root: root.to_owned(),
        }
    }

    #[test]
    fn activity_records_reconstruct_statuses_counts_and_interruption() {
        let dir = temp_dir("records");
        let audit = UploadAudit::new(dir.join("uploads.jsonl"));
        // Session 1: id 1 completed with a skip.
        audit.append(&started_at(1, 100, "backup/docs")).unwrap();
        audit
            .append(&file(1, "a.txt", UploadAuditFileStatus::Uploaded))
            .unwrap();
        audit
            .append(&file(1, "taken.txt", UploadAuditFileStatus::Skipped))
            .unwrap();
        audit
            .append(&UploadAuditEvent::JobFinished {
                job_id: 1,
                at_unix_ms: 110,
                status: UploadAuditJobStatus::Completed,
                uploaded: 1,
                skipped: 1,
                failed: 0,
                cancelled: 0,
            })
            .unwrap();
        // Session 2: id 1 reused and failed; id 2 partial counts as failed.
        audit.append(&started_at(1, 200, "backup/other")).unwrap();
        audit
            .append(&file(1, "x.txt", UploadAuditFileStatus::Failed))
            .unwrap();
        audit
            .append(&UploadAuditEvent::JobFinished {
                job_id: 1,
                at_unix_ms: 220,
                status: UploadAuditJobStatus::Failed,
                uploaded: 0,
                skipped: 0,
                failed: 1,
                cancelled: 0,
            })
            .unwrap();
        audit.append(&started_at(2, 300, "backup/partial")).unwrap();
        audit
            .append(&file(2, "ok.txt", UploadAuditFileStatus::Uploaded))
            .unwrap();
        audit
            .append(&UploadAuditEvent::JobFinished {
                job_id: 2,
                at_unix_ms: 320,
                status: UploadAuditJobStatus::CompletedWithIssues,
                uploaded: 1,
                skipped: 0,
                failed: 1,
                cancelled: 0,
            })
            .unwrap();
        // Session 3: id 3 started, wrote two checkpoints, never finished;
        // id 4 started, then id 4 was reused while still open, then finished.
        audit.append(&started_at(3, 400, "backup/crash")).unwrap();
        audit
            .append(&file(3, "one.txt", UploadAuditFileStatus::Uploaded))
            .unwrap();
        audit
            .append(&file(3, "two.txt", UploadAuditFileStatus::Cancelled))
            .unwrap();
        audit.append(&started_at(4, 500, "backup/old")).unwrap();
        audit.append(&started_at(4, 600, "backup/new")).unwrap();
        audit
            .append(&UploadAuditEvent::JobFinished {
                job_id: 4,
                at_unix_ms: 610,
                status: UploadAuditJobStatus::Cancelled,
                uploaded: 0,
                skipped: 0,
                failed: 0,
                cancelled: 3,
            })
            .unwrap();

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
                (1, 100, "backup/docs", StoredActivityOutcome::Completed),
                (1, 200, "backup/other", StoredActivityOutcome::Failed),
                (2, 300, "backup/partial", StoredActivityOutcome::Failed),
                (3, 400, "backup/crash", StoredActivityOutcome::Interrupted),
                (4, 500, "backup/old", StoredActivityOutcome::Interrupted),
                (4, 600, "backup/new", StoredActivityOutcome::Cancelled),
            ]
        );
        assert!(records.iter().all(|record| record.is_upload()));
        assert_ne!(records[0].key_label(), records[1].key_label());

        // Completed record uses the summary counts and planned sizes.
        assert_eq!(records[0].planned_files, 3);
        assert_eq!(records[0].planned_directories, 2);
        assert_eq!(
            records[0].upload_counts_label().as_deref(),
            Some("已上传 1 · 跳过 1 · 失败 0 · 取消 0 · 计划文件 3 · 空文件夹 2")
        );
        // Interrupted record falls back to its file checkpoints and keeps
        // no fabricated duration, size or local path.
        assert_eq!(records[3].uploaded, 1);
        assert_eq!(records[3].cancelled, 1);
        assert_eq!(records[3].failed, 0);
        assert_eq!(records[3].planned_files, 3);
        assert!(records[3].history_note().contains("不含本地路径"));
    }

    #[test]
    fn orphan_finish_without_start_is_ignored() {
        let dir = temp_dir("orphan-finish");
        let audit = UploadAudit::new(dir.join("uploads.jsonl"));
        audit
            .append(&UploadAuditEvent::JobFinished {
                job_id: 9,
                at_unix_ms: 10,
                status: UploadAuditJobStatus::Completed,
                uploaded: 1,
                skipped: 0,
                failed: 0,
                cancelled: 0,
            })
            .unwrap();
        assert!(audit.load().unwrap().activity_records().is_empty());
    }
}
