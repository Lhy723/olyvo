//! Concrete [`RemoteBackend`] over the rclone adapter.
//!
//! This is the composition boundary the transfer engine requires: the engine
//! never names rclone, and views never call it. Every mutation is a
//! non-overwriting `copyto`/`copy` (`--ignore-existing`) or an idempotent
//! `mkdir` for a planned empty directory; there is no delete, move, sync or
//! overwrite request in this file, and a cancelled child is killed and reaped
//! by the adapter before `Cancelled` is returned.
//!
//! `stat` lists the parent directory, because the adapter exposes listings
//! rather than a single-object probe. Listings are cached only until the next
//! mutation of that directory, so verification never reuses a pre-copy view.

use olyvo_domain::{CloudEntry, CloudPath};
use olyvo_rclone::{
    Availability as AdapterAvailability, BackendCapabilities as AdapterCapabilities,
    CaseSensitivity as AdapterCaseSensitivity, CopyOutcome as RcloneCopyOutcome, CopyRequest,
    DEFAULT_TIMEOUT, HashKind as AdapterHashKind, MkdirOutcome, RcloneClient, RcloneError,
};
use olyvo_transfer::{
    BackendCapabilities, BackendError, BackendErrorKind, CancelToken, CapabilityAvailability,
    CaseSensitivity, CopyOutcome, DirectoryOutcome, HashKind, RemoteBackend, RemoteObject,
};
use std::{
    collections::HashMap,
    sync::{Mutex, MutexGuard, atomic::AtomicBool},
    time::Duration,
};

pub(crate) struct RcloneBackend {
    client: RcloneClient,
    /// Timeout for one directory listing. Interactive browsing keeps the
    /// adapter default; transfer planning uses a longer budget because a cold
    /// provider listing (Google Drive root, for example) can take 20–40 s.
    list_timeout: Duration,
    /// Name→entry indexes of parent directories used by `stat`, invalidated on
    /// every write so verification never reads a pre-copy view. Indexing by
    /// name keeps `stat` O(1) instead of cloning a whole directory per file.
    listings: Mutex<HashMap<String, HashMap<String, CloudEntry>>>,
    /// Read-only result of M33's probe. `None` means not probed or probe
    /// failed; callers then see conservative defaults and no capability claim.
    capabilities: Mutex<Option<BackendCapabilities>>,
}

/// Constructs the desktop data-plane client. A missing data directory leaves
/// qualified locations unavailable, without falling back to imported remotes.
pub(crate) fn location_client(client: RcloneClient) -> RcloneClient {
    match olyvo_journal::default_data_dir()
        .and_then(|dir| olyvo_rclone::AppOwnedConfigPath::new(dir).ok())
    {
        Some(path) => client.with_app_config(path),
        None => client,
    }
}

pub(crate) fn list_location(path: &CloudPath) -> Result<Vec<CloudEntry>, RcloneError> {
    location_client(RcloneClient::new()).list_directory(path)
}

/// Probes explicit capabilities for a location. Bounded to `timeout` (e.g. 3s).
/// If the probe fails, times out, or cancel is requested, returns `None`
/// (conservative fallback) without failing.
pub(crate) fn probe_location_capabilities(
    client: &RcloneClient,
    path: &CloudPath,
    timeout: std::time::Duration,
    cancel: &CancelToken,
) -> Option<AdapterCapabilities> {
    if cancel.is_cancelled() {
        return None;
    }
    // A cold provider often misses the first short probe; one bounded retry
    // with a doubled budget avoids reporting "未探测到哈希能力" for a remote
    // that does advertise hashes.
    client
        .probe_capabilities_for_path(path, timeout, cancel.flag())
        .ok()
        .or_else(|| {
            if cancel.is_cancelled() {
                return None;
            }
            client
                .probe_capabilities_for_path(path, timeout.saturating_mul(2), cancel.flag())
                .ok()
        })
}

impl RcloneBackend {
    pub(crate) fn new() -> Self {
        Self::with_client(location_client(RcloneClient::new()))
    }

    pub(crate) fn with_client(client: RcloneClient) -> Self {
        Self::with_client_and_capabilities(client, None)
    }

    /// Constructs a backend from an M33 probe result. `None` covers both
    /// "not probed" and "probe failed": every capability stays conservative.
    pub(crate) fn with_client_and_capabilities(
        client: RcloneClient,
        probed: Option<AdapterCapabilities>,
    ) -> Self {
        Self {
            client,
            list_timeout: DEFAULT_TIMEOUT,
            listings: Mutex::new(HashMap::new()),
            capabilities: Mutex::new(Some(
                probed.map(map_adapter_capabilities).unwrap_or_default(),
            )),
        }
    }

    /// Overrides the per-listing timeout (planning uses a longer budget).
    pub(crate) fn with_list_timeout(mut self, timeout: Duration) -> Self {
        self.list_timeout = timeout.max(Duration::from_millis(1));
        self
    }

    fn list_dir(&self, path: &CloudPath) -> Result<Vec<CloudEntry>, BackendError> {
        self.client
            .list_directory_bounded(path, self.list_timeout, &AtomicBool::new(false))
            .map_err(|failure| backend_error(RcloneError::from(failure)))
    }

    pub(crate) fn capabilities(&self) -> BackendCapabilities {
        <Self as RemoteBackend>::capabilities(self)
    }

    fn listings(&self) -> MutexGuard<'_, HashMap<String, HashMap<String, CloudEntry>>> {
        // A poisoned cache only means slower stats; it never changes a result.
        self.listings
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    fn invalidate_parent(&self, path: &CloudPath) {
        self.listings().remove(&path.parent().to_string());
    }
}

fn map_availability(value: AdapterAvailability) -> CapabilityAvailability {
    match value {
        AdapterAvailability::Unknown => CapabilityAvailability::Unknown,
        AdapterAvailability::Supported => CapabilityAvailability::Supported,
        AdapterAvailability::Unsupported => CapabilityAvailability::Unsupported,
    }
}

fn map_case(value: Option<AdapterCaseSensitivity>) -> Option<CaseSensitivity> {
    value.map(|case| match case {
        AdapterCaseSensitivity::Sensitive => CaseSensitivity::Sensitive,
        AdapterCaseSensitivity::Insensitive => CaseSensitivity::Insensitive,
    })
}

/// Maps only explicitly probed adapter fields into UI-neutral transfer
/// capabilities. No successful copy or listing can reach this mapping; the
/// caller passes `None` whenever M33's probe failed.
fn map_adapter_capabilities(value: AdapterCapabilities) -> BackendCapabilities {
    let hash = match value.hash {
        AdapterHashKind::None => HashKind::None,
        AdapterHashKind::Md5 => HashKind::Md5,
        AdapterHashKind::Sha256 => HashKind::Sha256,
    };
    BackendCapabilities {
        hash,
        server_side_copy: map_availability(value.server_side_copy),
        case_sensitivity: map_case(value.case_sensitivity),
        mod_time: map_availability(value.mod_time),
        versioning: map_availability(value.versioning),
    }
}

fn remote_object(entry: &CloudEntry) -> RemoteObject {
    RemoteObject {
        is_dir: entry.is_dir,
        bytes: entry.bytes,
    }
}

impl RemoteBackend for RcloneBackend {
    fn capabilities(&self) -> BackendCapabilities {
        self.capabilities
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .unwrap_or_default()
    }

    fn list(
        &self,
        path: &CloudPath,
        cancel: &CancelToken,
    ) -> Result<Vec<CloudEntry>, BackendError> {
        if cancel.is_cancelled() {
            return Err(BackendError::cancelled());
        }
        // A listing is a read; it is not cached because planning walks the
        // source and the destination at different times.
        self.list_dir(path)
    }

    fn stat(
        &self,
        path: &CloudPath,
        cancel: &CancelToken,
    ) -> Result<Option<RemoteObject>, BackendError> {
        if path.is_root() {
            return Ok(Some(RemoteObject {
                is_dir: true,
                bytes: None,
            }));
        }
        if cancel.is_cancelled() {
            return Err(BackendError::cancelled());
        }
        let parent = path.parent();
        let name = path.relative_path().rsplit('/').next().unwrap_or_default();
        let key = parent.to_string();
        if let Some(entries) = self.listings().get(&key) {
            return Ok(entries.get(name).map(remote_object));
        }
        let entries = self.list_dir(&parent)?;
        let index: HashMap<String, CloudEntry> = entries
            .into_iter()
            .map(|entry| (entry.name.clone(), entry))
            .collect();
        let result = index.get(name).map(remote_object);
        self.listings().insert(key, index);
        Ok(result)
    }

    fn copy_file(
        &self,
        source: &CloudPath,
        destination: &CloudPath,
        cancel: &CancelToken,
    ) -> Result<CopyOutcome, BackendError> {
        if cancel.is_cancelled() {
            return Ok(CopyOutcome::Cancelled);
        }
        let request = CopyRequest {
            source: source.clone(),
            destination: destination.clone(),
            is_dir: false,
        };
        let outcome = self.client.copy_item(&request, cancel.flag());
        self.invalidate_parent(destination);
        match outcome.map_err(backend_error)? {
            // `--ignore-existing` exits successfully without writing when the
            // destination appeared after planning. The engine verifies the
            // destination next, so that race is reported, never hidden.
            RcloneCopyOutcome::Copied => Ok(CopyOutcome::Copied),
            RcloneCopyOutcome::Cancelled => Ok(CopyOutcome::Cancelled),
        }
    }

    fn ensure_directory(
        &self,
        path: &CloudPath,
        cancel: &CancelToken,
    ) -> Result<DirectoryOutcome, BackendError> {
        if let Some(object) = self.stat(path, cancel)? {
            return if object.is_dir {
                Ok(DirectoryOutcome::Existing)
            } else {
                Err(BackendError::failed(
                    "destination already exists as a file and is never replaced",
                ))
            };
        }
        if cancel.is_cancelled() {
            return Ok(DirectoryOutcome::Cancelled);
        }
        // Non-destructive, idempotent `rclone mkdir`; cancellation kills and
        // reaps the child inside the adapter. `mkdir` only creates the target
        // directory and never deletes, moves or overwrites an object.
        let outcome = self
            .client
            .create_directory_bounded(path, DEFAULT_TIMEOUT, cancel.flag())
            .map_err(|failure| backend_error(RcloneError::from(failure)))?;
        let directory = directory_outcome(outcome);
        if directory == DirectoryOutcome::Created {
            // The parent listing that said "missing" is now stale; the
            // verification pass must re-list instead of reusing it.
            self.invalidate_parent(path);
        }
        Ok(directory)
    }
}

/// `Ensured` means the directory exists after an idempotent `mkdir`; because
/// the caller already observed it missing, that is a creation for this run.
fn directory_outcome(outcome: MkdirOutcome) -> DirectoryOutcome {
    match outcome {
        MkdirOutcome::Ensured => DirectoryOutcome::Created,
        MkdirOutcome::Cancelled => DirectoryOutcome::Cancelled,
    }
}

fn backend_error(error: RcloneError) -> BackendError {
    match error {
        // The adapter also uses `NotFound` for a missing executable; that is an
        // environment failure, not a missing remote object.
        RcloneError::NotFound => BackendError::new(
            BackendErrorKind::Io,
            "rclone executable is missing; install rclone and retry",
        ),
        RcloneError::CommandFailed(code) => BackendError::new(
            BackendErrorKind::Failed,
            format!("rclone exited with status {code:?}; no raw stderr is exposed"),
        ),
        RcloneError::Io(error) => BackendError::new(BackendErrorKind::Io, error.kind().to_string()),
        RcloneError::InvalidResponse => BackendError::new(
            BackendErrorKind::InvalidResponse,
            "rclone returned unexpected data",
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::transfer_service::{TaskState, TransferRequest, plan_with_backend};
    use olyvo_journal::TransferJournal;
    use olyvo_transfer::{CapabilityAvailability, CaseSensitivity, HashKind};
    use std::{
        fs,
        path::{Path, PathBuf},
        sync::{
            Arc,
            atomic::{AtomicU32, Ordering},
        },
        thread,
        time::{Duration, Instant},
    };

    static COUNTER: AtomicU32 = AtomicU32::new(0);

    fn temp_dir(name: &str) -> PathBuf {
        let unique = COUNTER.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "olyvo-rclone-backend-{}-{name}-{unique}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn cloud(input: &str) -> CloudPath {
        CloudPath::parse(input).unwrap()
    }

    /// A shim that answers `lsjson`, records every argv, creates a marker on
    /// `mkdir` and records the journal as it looked at the first copy. The
    /// destination listing only contains the file after a copy ran and the
    /// empty directory only after `mkdir` ran, so verification re-lists.
    #[cfg(unix)]
    fn shim(dir: &Path, journal: &Path) -> RcloneBackend {
        use std::os::unix::fs::PermissionsExt;
        let args = dir.join("args.txt");
        let snapshot = dir.join("journal-at-copy.txt");
        let copied = dir.join("copied");
        let made_dir = dir.join("mkdir-done");
        let script = dir.join("rclone");
        let body = format!(
            "#!/bin/sh\n\
             printf '%s\\n' \"$*\" >> '{args}'\n\
             if [ \"$1\" = \"lsjson\" ]; then\n\
             \x20 case \"$4\" in\n\
             \x20   backup:*)\n\
             \x20     printf '['\n\
             \x20     sep=''\n\
             \x20     if [ -f '{copied}' ]; then\n\
             \x20       printf '%s{{\"Name\":\"a.txt\",\"Size\":5,\"IsDir\":false}}' \"$sep\"\n\
             \x20       sep=','\n\
             \x20     fi\n\
             \x20     if [ -f '{made_dir}' ]; then\n\
             \x20       printf '%s{{\"Name\":\"empty\",\"Size\":-1,\"IsDir\":true}}' \"$sep\"\n\
             \x20     fi\n\
             \x20     printf ']\\n'\n\
             \x20     ;;\n\
             \x20   *)\n\
             \x20     printf '[{{\"Name\":\"a.txt\",\"Size\":5,\"IsDir\":false}}]\\n'\n\
             \x20     ;;\n\
             \x20 esac\n\
             \x20 exit 0\n\
             fi\n\
             if [ \"$1\" = \"mkdir\" ]; then\n\
             \x20 touch '{made_dir}'\n\
             \x20 exit 0\n\
             fi\n\
             cat '{journal}' > '{snapshot}' 2>/dev/null || true\n\
             touch '{copied}'\n\
             exit 0\n",
            args = args.display(),
            journal = journal.display(),
            snapshot = snapshot.display(),
            copied = copied.display(),
            made_dir = made_dir.display(),
        );
        fs::write(&script, body).unwrap();
        let mut permissions = fs::metadata(&script).unwrap().permissions();
        permissions.set_mode(0o755);
        fs::set_permissions(&script, permissions).unwrap();
        RcloneBackend::with_client(RcloneClient::with_executable(script))
    }

    fn run_until_terminal(
        service: &mut crate::transfer_service::TransferService,
        timeout: Duration,
    ) -> crate::transfer_service::TaskSnapshot {
        let deadline = Instant::now() + timeout;
        loop {
            let report = service.poll(Instant::now());
            if let Some(snapshot) = report.finished.into_iter().next() {
                return snapshot;
            }
            assert!(Instant::now() < deadline, "task did not finish in time");
            thread::sleep(Duration::from_millis(2));
        }
    }

    #[cfg(unix)]
    #[test]
    fn service_copies_through_rclone_with_started_durable_before_the_write() {
        let dir = temp_dir("started-first");
        let journal_path = dir.join("transfers.jsonl");
        let backend = shim(&dir, &journal_path);
        let request = TransferRequest {
            source: cloud("drive:"),
            destination: cloud("backup:"),
            items: vec![olyvo_domain::CopyPreviewItem {
                name: "a.txt".to_owned(),
                is_dir: false,
                bytes: Some(5),
            }],
        };
        let approved = plan_with_backend(&backend, &request, &CancelToken::new())
            .unwrap()
            .approve();
        let mut service = crate::transfer_service::TransferService::with_journal(Some(Arc::new(
            TransferJournal::new(&journal_path),
        )));
        service.start(approved, backend).unwrap();

        let finished = run_until_terminal(&mut service, Duration::from_secs(10));
        assert_eq!(finished.state, TaskState::Completed);
        assert_eq!(finished.copied, 1);
        assert_eq!(finished.verification, olyvo_domain::VerificationLevel::Size);

        let args = fs::read_to_string(dir.join("args.txt")).unwrap();
        assert!(args.contains("copyto"), "{args}");
        assert!(args.contains("--ignore-existing"), "{args}");
        assert!(args.contains("backup:a.txt"), "{args}");
        assert!(
            !args.contains("copy ") && !args.contains("sync") && !args.contains("delete"),
            "only a non-overwriting copy may run: {args}"
        );

        let snapshot = fs::read_to_string(dir.join("journal-at-copy.txt")).unwrap();
        assert!(snapshot.contains("\"event\":\"started\""), "{snapshot}");
        assert!(
            !snapshot.contains("\"event\":\"finished\""),
            "the run must still be open at the first write: {snapshot}"
        );

        let records = TransferJournal::new(&journal_path)
            .load()
            .unwrap()
            .records();
        assert_eq!(records.len(), 1);
        assert_eq!(records[0].state, olyvo_domain::CopyRecordState::Completed);
        let _ = fs::remove_dir_all(&dir);
    }

    #[cfg(unix)]
    #[test]
    fn empty_directory_is_created_with_mkdir_and_is_idempotent() {
        let dir = temp_dir("empty-dir");
        let backend = shim(&dir, &dir.join("unused.jsonl"));
        let path = cloud("backup:empty");

        assert_eq!(
            backend.ensure_directory(&path, &CancelToken::new()),
            Ok(DirectoryOutcome::Created)
        );
        let args = fs::read_to_string(dir.join("args.txt")).unwrap();
        assert!(
            args.lines().any(|line| line == "mkdir backup:empty"),
            "mkdir must run with the exact remote path: {args}"
        );
        for forbidden in ["copyto", "copy ", "sync", "delete", "move", "purge"] {
            assert!(
                !args.contains(forbidden),
                "no destructive or copy command may run for a directory: {args}"
            );
        }

        // The second call sees the directory in a fresh listing (the parent
        // cache was invalidated after mkdir) and writes nothing more.
        assert_eq!(
            backend.ensure_directory(&path, &CancelToken::new()),
            Ok(DirectoryOutcome::Existing)
        );
        let args = fs::read_to_string(dir.join("args.txt")).unwrap();
        assert_eq!(
            args.matches("mkdir backup:empty").count(),
            1,
            "an existing directory must not be re-created: {args}"
        );
        let _ = fs::remove_dir_all(&dir);
    }

    #[cfg(unix)]
    #[test]
    fn a_failed_mkdir_maps_to_a_typed_error_without_stderr() {
        use std::os::unix::fs::PermissionsExt;
        let dir = temp_dir("empty-fail");
        let args = dir.join("args.txt");
        let script = dir.join("rclone");
        let body = format!(
            "#!/bin/sh\n\
             printf '%s\\n' \"$*\" >> '{args}'\n\
             if [ \"$1\" = \"lsjson\" ]; then printf '[]\\n'; exit 0; fi\n\
             echo 'SECRET-STDERR' >&2\n\
             exit 4\n",
            args = args.display(),
        );
        fs::write(&script, body).unwrap();
        let mut permissions = fs::metadata(&script).unwrap().permissions();
        permissions.set_mode(0o755);
        fs::set_permissions(&script, permissions).unwrap();
        let backend = RcloneBackend::with_client(RcloneClient::with_executable(script));

        let error = backend
            .ensure_directory(&cloud("backup:empty"), &CancelToken::new())
            .unwrap_err();
        assert_eq!(error.kind, BackendErrorKind::Failed);
        assert!(!error.detail.contains("SECRET-STDERR"), "{error:?}");
        let args = fs::read_to_string(&args).unwrap();
        assert!(args.contains("mkdir backup:empty"), "{args}");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn mkdir_outcomes_map_to_generic_directory_outcomes() {
        assert_eq!(
            directory_outcome(MkdirOutcome::Ensured),
            DirectoryOutcome::Created
        );
        assert_eq!(
            directory_outcome(MkdirOutcome::Cancelled),
            DirectoryOutcome::Cancelled
        );
    }

    #[test]
    fn injected_capabilities_default_to_unknown_and_never_claim_a_hash() {
        let backend = RcloneBackend::with_client(RcloneClient::with_executable(PathBuf::from(
            "olyvo-nonexistent-rclone-capability",
        )));
        let unprobed = backend.capabilities();
        assert_eq!(unprobed.hash, HashKind::None);
        assert_eq!(unprobed.server_side_copy, CapabilityAvailability::Unknown);
        assert_eq!(unprobed.case_sensitivity, None);
        assert_eq!(unprobed.mod_time, CapabilityAvailability::Unknown);
        assert_eq!(unprobed.versioning, CapabilityAvailability::Unknown);

        // A failed probe is represented by `None`; it must not claim a hash.
        let failed_probe = RcloneBackend::with_client_and_capabilities(
            RcloneClient::with_executable(PathBuf::from("olyvo-nonexistent-rclone-capability")),
            None,
        );
        assert_eq!(failed_probe.capabilities(), unprobed);
    }

    #[test]
    fn a_full_probe_snapshot_is_exposed_to_transfer_unchanged() {
        let probed = AdapterCapabilities {
            hash: AdapterHashKind::Md5,
            server_side_copy: AdapterAvailability::Supported,
            case_sensitivity: Some(AdapterCaseSensitivity::Insensitive),
            mod_time: AdapterAvailability::Unsupported,
            versioning: AdapterAvailability::Unknown,
            ..AdapterCapabilities::default()
        };
        let backend = RcloneBackend::with_client_and_capabilities(
            RcloneClient::with_executable(PathBuf::from("olyvo-nonexistent-rclone-capability")),
            Some(probed),
        );
        assert_eq!(
            backend.capabilities(),
            olyvo_transfer::BackendCapabilities {
                hash: HashKind::Md5,
                server_side_copy: CapabilityAvailability::Supported,
                case_sensitivity: Some(CaseSensitivity::Insensitive),
                mod_time: CapabilityAvailability::Unsupported,
                versioning: CapabilityAvailability::Unknown,
            }
        );
    }

    #[test]
    fn backend_errors_never_repeat_raw_detail() {
        let error = backend_error(RcloneError::CommandFailed(Some(3)));
        assert!(!error.detail.contains("token"));
        assert_eq!(error.kind, BackendErrorKind::Failed);
        let missing = backend_error(RcloneError::NotFound);
        assert_eq!(missing.kind, BackendErrorKind::Io);
    }

    #[test]
    fn probe_location_capabilities_returns_none_on_cancelled_or_error() {
        use std::time::Duration;

        let client = RcloneClient::with_executable(PathBuf::from("olyvo-nonexistent-rclone"));
        let path = CloudPath::parse("drive:").unwrap();
        let cancel = CancelToken::new();
        cancel.cancel();
        assert!(
            probe_location_capabilities(&client, &path, Duration::from_secs(1), &cancel).is_none()
        );

        let uncancelled = CancelToken::new();
        assert!(
            probe_location_capabilities(&client, &path, Duration::from_secs(1), &uncancelled)
                .is_none()
        );
    }
}
