//! Upload service behaviour against a fake backend and a real audit file.
//!
//! The fake records the order of backend calls, whether the durable
//! `JobStarted` record already existed when the first write was attempted,
//! and can fail, lose or block a chosen destination. The audit is the real
//! append-only implementation in a temporary directory, so the
//! journal-before-write gate, rotation-independent permissions and the retry
//! rules are tested end to end without an rclone child.

use super::{
    UploadBackend, UploadBackendError, UploadFileOutcome, UploadPlanError, UploadRetryError,
    UploadService, UploadStartError,
    audit::{UploadAudit, UploadAuditFileStatus, UploadAuditJobStatus},
    plan_local_upload,
};
use crate::models::upload_model::{
    UploadApproval, UploadFileEntry, UploadFileStatus, UploadJobId, UploadJobStatus, UploadManifest,
};
use olyvo_domain::{CloudEntry, CloudPath};
use olyvo_transfer::CancelToken;
use std::{
    collections::BTreeMap,
    fs,
    path::{Path, PathBuf},
    sync::{Arc, Mutex, atomic::AtomicU32},
    thread,
    time::{Duration, Instant},
};

static COUNTER: AtomicU32 = AtomicU32::new(0);

fn temp_dir(tag: &str) -> PathBuf {
    let unique = COUNTER.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!(
        "olyvo-upload-service-{}-{tag}-{unique}",
        std::process::id()
    ));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

fn cloud(input: &str) -> CloudPath {
    CloudPath::parse(input).unwrap()
}

#[derive(Debug, Clone)]
struct FakeObject {
    is_dir: bool,
    bytes: Option<u64>,
}

#[derive(Default)]
struct FakeState {
    objects: BTreeMap<String, FakeObject>,
    uploads: Vec<String>,
    mkdirs: Vec<String>,
    order: Vec<String>,
    /// Destination args whose upload returns an error.
    fail: Vec<String>,
    /// Destination args whose upload reports success but creates nothing.
    lose: Vec<String>,
    /// Destination arg whose upload blocks until cancelled.
    block: Option<String>,
    /// For every upload attempt: did the audit already hold `job_started`?
    audit_seen_before_write: Vec<bool>,
}

#[derive(Clone, Default)]
struct FakeBackend {
    state: Arc<Mutex<FakeState>>,
    audit_path: Option<PathBuf>,
}

impl FakeBackend {
    fn with_audit(path: &Path) -> Self {
        Self {
            state: Arc::default(),
            audit_path: Some(path.to_path_buf()),
        }
    }

    fn file(&self, path: &str, bytes: u64) {
        self.state.lock().unwrap().objects.insert(
            cloud(path).as_rclone_arg(),
            FakeObject {
                is_dir: false,
                bytes: Some(bytes),
            },
        );
    }

    fn dir(&self, path: &str) {
        self.state.lock().unwrap().objects.insert(
            cloud(path).as_rclone_arg(),
            FakeObject {
                is_dir: true,
                bytes: None,
            },
        );
    }

    fn fail(&self, path: &str) {
        self.state
            .lock()
            .unwrap()
            .fail
            .push(cloud(path).as_rclone_arg());
    }

    fn lose(&self, path: &str) {
        self.state
            .lock()
            .unwrap()
            .lose
            .push(cloud(path).as_rclone_arg());
    }

    fn block(&self, path: &str) {
        self.state.lock().unwrap().block = Some(cloud(path).as_rclone_arg());
    }

    fn uploads(&self) -> Vec<String> {
        self.state.lock().unwrap().uploads.clone()
    }

    fn audit_seen(&self) -> Vec<bool> {
        self.state.lock().unwrap().audit_seen_before_write.clone()
    }

    fn audit_has_job_started(&self) -> bool {
        let Some(path) = self.audit_path.as_deref() else {
            return false;
        };
        fs::read_to_string(path)
            .map(|text| text.contains("\"event\":\"job_started\""))
            .unwrap_or(false)
    }
}

impl UploadBackend for FakeBackend {
    fn upload_file(
        &self,
        local: &Path,
        destination: &CloudPath,
        cancel: &CancelToken,
        _on_progress: &mut dyn FnMut(u64),
    ) -> Result<UploadFileOutcome, UploadBackendError> {
        let destination_arg = destination.as_rclone_arg();
        {
            let mut state = self.state.lock().unwrap();
            let seen = self.audit_has_job_started();
            state.audit_seen_before_write.push(seen);
            state.uploads.push(destination_arg.clone());
            state.order.push(format!("upload:{destination_arg}"));
            if state.block.as_deref() == Some(destination_arg.as_str()) {
                drop(state);
                loop {
                    if cancel.is_cancelled() {
                        return Ok(UploadFileOutcome::Cancelled);
                    }
                    thread::sleep(Duration::from_millis(5));
                }
            }
            if state.fail.contains(&destination_arg) {
                return Err(UploadBackendError::Failed);
            }
            if state.lose.contains(&destination_arg) {
                return Ok(UploadFileOutcome::Uploaded);
            }
            let bytes = fs::metadata(local).ok().map(|metadata| metadata.len());
            state.objects.insert(
                destination_arg,
                FakeObject {
                    is_dir: false,
                    bytes,
                },
            );
        }
        Ok(UploadFileOutcome::Uploaded)
    }

    fn create_directory(
        &self,
        destination: &CloudPath,
        _cancel: &CancelToken,
    ) -> Result<(), UploadBackendError> {
        let destination_arg = destination.as_rclone_arg();
        let mut state = self.state.lock().unwrap();
        state.mkdirs.push(destination_arg.clone());
        state.order.push(format!("mkdir:{destination_arg}"));
        state.objects.insert(
            destination_arg,
            FakeObject {
                is_dir: true,
                bytes: None,
            },
        );
        Ok(())
    }

    fn list_directory(
        &self,
        path: &CloudPath,
        _cancel: &CancelToken,
    ) -> Result<Vec<CloudEntry>, UploadBackendError> {
        let parent = path.as_rclone_arg();
        let mut state = self.state.lock().unwrap();
        state.order.push(format!("list:{parent}"));
        let prefix = format!("{parent}/");
        let mut entries: Vec<CloudEntry> = state
            .objects
            .iter()
            .filter_map(|(key, object)| {
                let name = key.strip_prefix(&prefix)?;
                if name.contains('/') {
                    return None;
                }
                Some(CloudEntry {
                    name: name.to_owned(),
                    is_dir: object.is_dir,
                    bytes: object.bytes,
                    mime_type: None,
                    modified_at: None,
                })
            })
            .collect();
        entries.sort_by(|left, right| left.name.cmp(&right.name));
        Ok(entries)
    }
}

fn manifest(files: &[(&str, u64)], directories: &[&str]) -> UploadManifest {
    UploadManifest {
        files: files
            .iter()
            .map(|(path, bytes)| UploadFileEntry {
                relative_path: (*path).to_owned(),
                bytes: *bytes,
            })
            .collect(),
        directories: directories
            .iter()
            .map(|path| crate::models::upload_model::UploadDirectoryEntry {
                relative_path: (*path).to_owned(),
            })
            .collect(),
        total_bytes: files.iter().map(|(_, bytes)| bytes).sum(),
        skipped_entries: 0,
    }
}

fn approval(
    local_root: &Path,
    destination: &str,
    files: &[(&str, u64)],
    directories: &[&str],
) -> UploadApproval {
    UploadApproval {
        job_id: 0,
        local_root: local_root.to_path_buf(),
        destination_root: cloud(destination),
        manifest: manifest(files, directories),
    }
}

/// Writes the local files an approval names, one byte count each.
fn materialize(root: &Path, files: &[(&str, u64)]) {
    for (relative, bytes) in files {
        let path = root.join(relative);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, vec![b'x'; usize::try_from(*bytes).unwrap()]).unwrap();
    }
}

fn wait_terminal(service: &mut UploadService, id: UploadJobId) -> super::UploadJobSnapshot {
    let deadline = Instant::now() + Duration::from_secs(15);
    loop {
        service.poll(Instant::now());
        if let Some(snapshot) = service.job(id)
            && snapshot.is_terminal()
        {
            return snapshot.clone();
        }
        assert!(Instant::now() < deadline, "upload job {id} never finished");
        thread::sleep(Duration::from_millis(10));
    }
}

#[test]
fn planning_expands_files_and_leaf_empty_directories() {
    let root = temp_dir("plan");
    fs::write(root.join("a.txt"), b"abc").unwrap();
    fs::create_dir_all(root.join("sub")).unwrap();
    fs::write(root.join("sub/b.txt"), b"de").unwrap();
    fs::create_dir_all(root.join("empty")).unwrap();
    fs::create_dir_all(root.join("outer/inner")).unwrap();

    let manifest = plan_local_upload(&root).unwrap();
    let files: Vec<(&str, u64)> = manifest
        .files
        .iter()
        .map(|file| (file.relative_path.as_str(), file.bytes))
        .collect();
    assert_eq!(files, vec![("a.txt", 3), ("sub/b.txt", 2)]);
    let dirs: Vec<&str> = manifest
        .directories
        .iter()
        .map(|dir| dir.relative_path.as_str())
        .collect();
    assert_eq!(dirs, vec!["empty", "outer/inner"]);
    assert_eq!(manifest.total_bytes, 5);
    assert_eq!(manifest.skipped_entries, 0);
}

#[cfg(unix)]
#[test]
fn planning_skips_symlinks_instead_of_following_them() {
    let root = temp_dir("plan-symlink");
    fs::write(root.join("real.txt"), b"abc").unwrap();
    std::os::unix::fs::symlink(root.join("real.txt"), root.join("link.txt")).unwrap();
    let manifest = plan_local_upload(&root).unwrap();
    assert_eq!(manifest.files.len(), 1);
    assert_eq!(manifest.skipped_entries, 1);
}

#[test]
fn planning_walks_deep_folders_without_a_depth_or_file_cap() {
    let root = temp_dir("plan-deep");
    let mut deep = root.clone();
    for level in 0..40 {
        deep.push(format!("d{level}"));
    }
    fs::create_dir_all(&deep).unwrap();
    fs::write(deep.join("deep.txt"), b"x").unwrap();
    for index in 0..40 {
        fs::write(root.join(format!("f{index}.txt")), b"x").unwrap();
    }
    let manifest = plan_local_upload(&root).unwrap();
    assert_eq!(manifest.files.len(), 41);
    assert!(
        manifest
            .files
            .iter()
            .any(|file| file.relative_path.ends_with("deep.txt"))
    );
}

#[test]
fn planning_refuses_missing_files_and_empty_folders() {
    let root = temp_dir("plan-errors");
    assert_eq!(
        plan_local_upload(&root.join("missing")).unwrap_err(),
        UploadPlanError::Missing
    );
    fs::write(root.join("file.txt"), b"x").unwrap();
    assert_eq!(
        plan_local_upload(&root.join("file.txt")).unwrap_err(),
        UploadPlanError::NotDirectory
    );
    let empty = root.join("empty");
    fs::create_dir_all(&empty).unwrap();
    assert_eq!(
        plan_local_upload(&empty).unwrap_err(),
        UploadPlanError::Empty
    );
}

#[test]
fn the_audit_job_started_record_exists_before_the_first_remote_write() {
    let dir = temp_dir("audit-first");
    let audit = Arc::new(UploadAudit::new(dir.join("uploads.jsonl")));
    let fake = FakeBackend::with_audit(audit.path());
    let local = temp_dir("audit-first-local");
    materialize(&local, &[("a.txt", 3), ("sub/b.txt", 4)]);
    let mut service = UploadService::new(Arc::new(fake.clone()), Some(audit.clone()));
    let id = service
        .start(
            approval(&local, "one:backup", &[("a.txt", 3), ("sub/b.txt", 4)], &[]),
            Instant::now(),
        )
        .unwrap();
    let snapshot = wait_terminal(&mut service, id);

    assert_eq!(snapshot.status, UploadJobStatus::Completed);
    assert_eq!(snapshot.counts.uploaded, 2);
    assert_eq!(snapshot.bytes_uploaded, 7);
    assert_eq!(fake.uploads().len(), 2);
    assert_eq!(fake.audit_seen(), vec![true, true]);
    let history = audit.load().unwrap();
    assert!(history.job_started(id));
    assert_eq!(
        history.job_finished(id),
        Some(UploadAuditJobStatus::Completed)
    );
    assert_eq!(history.files_for(id).len(), 2);
}

#[test]
fn same_name_at_destination_is_skipped_and_never_uploaded() {
    let dir = temp_dir("skip");
    let audit = Arc::new(UploadAudit::new(dir.join("uploads.jsonl")));
    let fake = FakeBackend::with_audit(audit.path());
    fake.file("one:backup/a.txt", 99);
    let local = temp_dir("skip-local");
    materialize(&local, &[("a.txt", 3)]);
    let mut service = UploadService::new(Arc::new(fake.clone()), Some(audit.clone()));
    let id = service
        .start(
            approval(&local, "one:backup", &[("a.txt", 3)], &[]),
            Instant::now(),
        )
        .unwrap();
    let snapshot = wait_terminal(&mut service, id);

    assert_eq!(snapshot.status, UploadJobStatus::Completed);
    assert_eq!(snapshot.counts.skipped, 1);
    assert_eq!(snapshot.counts.uploaded, 0);
    assert!(fake.uploads().is_empty(), "nothing was copied over it");
    assert_eq!(snapshot.files[0].status, UploadFileStatus::Skipped);
    let history = audit.load().unwrap();
    assert_eq!(
        history.files_for(id),
        vec![("a.txt".to_owned(), UploadAuditFileStatus::Skipped, false)]
    );
}

#[test]
fn empty_directories_are_created_before_files() {
    let dir = temp_dir("mkdir");
    let audit = Arc::new(UploadAudit::new(dir.join("uploads.jsonl")));
    let fake = FakeBackend::with_audit(audit.path());
    let local = temp_dir("mkdir-local");
    materialize(&local, &[("a.txt", 1)]);
    let mut service = UploadService::new(Arc::new(fake.clone()), Some(audit));
    let id = service
        .start(
            approval(&local, "one:backup", &[("a.txt", 1)], &["empty"]),
            Instant::now(),
        )
        .unwrap();
    let snapshot = wait_terminal(&mut service, id);
    assert_eq!(snapshot.status, UploadJobStatus::Completed);
    assert_eq!(snapshot.dirs_created, 1);
    assert_eq!(
        fake.state.lock().unwrap().order.first().map(String::as_str),
        Some("mkdir:one:backup/empty")
    );
}

#[test]
fn cancel_stops_the_job_and_settles_every_remaining_file() {
    let dir = temp_dir("cancel");
    let audit = Arc::new(UploadAudit::new(dir.join("uploads.jsonl")));
    let fake = FakeBackend::with_audit(audit.path());
    fake.block("one:backup/a.txt");
    let local = temp_dir("cancel-local");
    materialize(&local, &[("a.txt", 1), ("b.txt", 1)]);
    let mut service = UploadService::new(Arc::new(fake.clone()), Some(audit.clone()));
    let id = service
        .start(
            approval(&local, "one:backup", &[("a.txt", 1), ("b.txt", 1)], &[]),
            Instant::now(),
        )
        .unwrap();
    let deadline = Instant::now() + Duration::from_secs(10);
    while fake.uploads().is_empty() {
        service.poll(Instant::now());
        assert!(Instant::now() < deadline, "the upload never started");
        thread::sleep(Duration::from_millis(5));
    }
    assert!(service.cancel(id, Instant::now()));
    let snapshot = wait_terminal(&mut service, id);

    assert_eq!(snapshot.status, UploadJobStatus::Cancelled);
    assert_eq!(snapshot.counts.uploaded, 0);
    assert_eq!(snapshot.counts.pending, 0);
    assert!(snapshot.counts.cancelled >= 1);
    assert!(
        snapshot
            .files
            .iter()
            .all(|file| file.status != UploadFileStatus::Pending)
    );
    assert_eq!(fake.uploads().len(), 1, "b.txt was never attempted");
    assert_eq!(
        audit.load().unwrap().job_finished(id),
        Some(UploadAuditJobStatus::Cancelled)
    );
}

#[test]
fn cancelling_a_queued_job_settles_rows_and_keeps_it_reapprovable() {
    let dir = temp_dir("queued-cancel");
    let audit = Arc::new(UploadAudit::new(dir.join("uploads.jsonl")));
    let fake = FakeBackend::with_audit(audit.path());
    fake.block("one:backup/slow.txt");
    let local = temp_dir("queued-cancel-local");
    materialize(&local, &[("slow.txt", 1), ("b.txt", 1)]);
    let mut service = UploadService::new(Arc::new(fake.clone()), Some(audit));
    let running = service
        .start(
            approval(&local, "one:backup", &[("slow.txt", 1)], &[]),
            Instant::now(),
        )
        .unwrap();
    let deadline = Instant::now() + Duration::from_secs(10);
    while fake.uploads().is_empty() {
        service.poll(Instant::now());
        assert!(Instant::now() < deadline, "the first upload never started");
        thread::sleep(Duration::from_millis(5));
    }
    let queued = service
        .start(
            approval(&local, "one:backup", &[("b.txt", 1)], &[]),
            Instant::now(),
        )
        .unwrap();
    assert!(service.cancel(queued, Instant::now()));

    let snapshot = service.job(queued).unwrap().clone();
    assert_eq!(snapshot.status, UploadJobStatus::Cancelled);
    assert_eq!(snapshot.counts.pending, 0);
    assert_eq!(snapshot.counts.cancelled, 1);
    assert_eq!(snapshot.files[0].status, UploadFileStatus::Cancelled);
    assert!(snapshot.can_retry(), "a queued cancel stays retryable");

    // Let the running job stop and be reaped.
    assert!(service.cancel(running, Instant::now()));
    let _ = wait_terminal(&mut service, running);

    // Retrying needs (and accepts) a fresh approval of the untouched file.
    let retry = service
        .retry(
            queued,
            approval(&local, "one:backup", &[("b.txt", 1)], &[]),
            Instant::now(),
        )
        .unwrap();
    let retried = wait_terminal(&mut service, retry);
    assert_eq!(retried.status, UploadJobStatus::Completed);
    assert_eq!(retried.counts.uploaded, 1);
}

#[test]
fn more_than_old_queue_limit_standalone_approvals_all_start_in_order() {
    let dir = temp_dir("many-queue");
    let audit = Arc::new(UploadAudit::new(dir.join("uploads.jsonl")));
    let fake = FakeBackend::with_audit(audit.path());
    fake.block("one:backup/f0.txt");
    let local = temp_dir("many-queue-local");
    let names: Vec<String> = (0..12).map(|index| format!("f{index}.txt")).collect();
    for name in &names {
        fs::write(local.join(name), b"x").unwrap();
    }
    let mut service = UploadService::new(Arc::new(fake.clone()), Some(audit));
    let mut ids = Vec::new();
    for name in &names {
        let approval = approval(&local, "one:backup", &[(name.as_str(), 1)], &[]);
        ids.push(service.start(approval, Instant::now()).unwrap());
    }
    assert_eq!(service.jobs().count(), 12);
    let deadline = Instant::now() + Duration::from_secs(10);
    while fake.uploads().is_empty() {
        service.poll(Instant::now());
        assert!(Instant::now() < deadline, "the first upload never started");
        thread::sleep(Duration::from_millis(5));
    }
    for id in &ids {
        if !service.job(*id).unwrap().is_terminal() {
            service.cancel(*id, Instant::now());
        }
    }
    for id in ids {
        let snapshot = wait_terminal(&mut service, id);
        assert!(snapshot.is_terminal());
    }
    assert_eq!(fake.uploads().len(), 1, "queued jobs wait for the first");
}

#[test]
fn a_lost_upload_is_a_failure_never_a_completion() {
    let dir = temp_dir("lost");
    let audit = Arc::new(UploadAudit::new(dir.join("uploads.jsonl")));
    let fake = FakeBackend::with_audit(audit.path());
    fake.lose("one:backup/a.txt");
    let local = temp_dir("lost-local");
    materialize(&local, &[("a.txt", 1)]);
    let mut service = UploadService::new(Arc::new(fake), Some(audit));
    let id = service
        .start(
            approval(&local, "one:backup", &[("a.txt", 1)], &[]),
            Instant::now(),
        )
        .unwrap();
    let snapshot = wait_terminal(&mut service, id);
    assert_eq!(snapshot.status, UploadJobStatus::CompletedWithIssues);
    assert_eq!(snapshot.files[0].status, UploadFileStatus::Failed);
    assert!(!snapshot.files[0].verified);
    assert_eq!(snapshot.bytes_uploaded, 0);
}

#[test]
fn partial_failure_is_retryable_only_after_a_narrowed_reapproval() {
    let dir = temp_dir("retry");
    let audit = Arc::new(UploadAudit::new(dir.join("uploads.jsonl")));
    let fake = FakeBackend::with_audit(audit.path());
    fake.fail("one:backup/b.txt");
    let local = temp_dir("retry-local");
    materialize(&local, &[("a.txt", 1), ("b.txt", 1)]);
    let original = approval(&local, "one:backup", &[("a.txt", 1), ("b.txt", 1)], &[]);
    let mut service = UploadService::new(Arc::new(fake.clone()), Some(audit));
    let id = service.start(original.clone(), Instant::now()).unwrap();
    let snapshot = wait_terminal(&mut service, id);
    assert_eq!(snapshot.status, UploadJobStatus::CompletedWithIssues);
    assert_eq!(snapshot.counts.uploaded, 1);
    assert_eq!(snapshot.counts.failed, 1);
    assert_eq!(
        snapshot.retryable_files(),
        vec![UploadFileEntry {
            relative_path: "b.txt".to_owned(),
            bytes: 1
        }]
    );

    // Reusing the old approval (which also contains the uploaded a.txt) is
    // refused: a retry needs a fresh, narrowed approval.
    assert_eq!(
        service.retry(id, original, Instant::now()).unwrap_err(),
        UploadRetryError::NotReapproved
    );
    // A different destination is refused too.
    assert_eq!(
        service
            .retry(
                id,
                approval(&local, "one:elsewhere", &[("b.txt", 1)], &[]),
                Instant::now(),
            )
            .unwrap_err(),
        UploadRetryError::NotReapproved
    );

    fake.state.lock().unwrap().fail.clear();
    let retry = service
        .retry(
            id,
            approval(&local, "one:backup", &[("b.txt", 1)], &[]),
            Instant::now(),
        )
        .unwrap();
    assert_ne!(retry, id, "a retry is a new job");
    let retried = wait_terminal(&mut service, retry);
    assert_eq!(retried.status, UploadJobStatus::Completed);
    assert_eq!(retried.counts.uploaded, 1);
    assert_eq!(
        fake.uploads()
            .iter()
            .filter(|path| path.ends_with("b.txt"))
            .count(),
        2
    );
}

#[test]
fn a_failed_audit_blocks_every_remote_write() {
    let dir = temp_dir("audit-failure");
    // A directory at the audit path makes every append fail.
    let broken_path = dir.join("uploads.jsonl");
    fs::create_dir_all(&broken_path).unwrap();
    let audit = Arc::new(UploadAudit::new(&broken_path));
    let fake = FakeBackend::default();
    let local = temp_dir("audit-failure-local");
    materialize(&local, &[("a.txt", 1)]);
    let mut service = UploadService::new(Arc::new(fake.clone()), Some(audit));
    let id = service
        .start(
            approval(&local, "one:backup", &[("a.txt", 1)], &[]),
            Instant::now(),
        )
        .unwrap();
    let snapshot = wait_terminal(&mut service, id);
    assert_eq!(snapshot.status, UploadJobStatus::Failed);
    assert!(snapshot.audit_error.is_some());
    assert!(fake.uploads().is_empty());
}

#[test]
fn starting_without_an_audit_is_refused() {
    let local = temp_dir("no-audit-local");
    materialize(&local, &[("a.txt", 1)]);
    let mut service = UploadService::new(Arc::new(FakeBackend::default()), None);
    assert_eq!(
        service
            .start(
                approval(&local, "one:backup", &[("a.txt", 1)], &[]),
                Instant::now()
            )
            .unwrap_err(),
        UploadStartError::NoAudit
    );
    assert!(service.jobs().next().is_none());
}
