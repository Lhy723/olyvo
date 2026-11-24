//! In-memory remote backend used by the transfer-engine tests.
//!
//! This module is compiled into each integration-test binary, so helpers that
//! only one test file uses are still valid here.
#![allow(dead_code)]

use olyvo_domain::{CloudEntry, CloudPath};
use olyvo_transfer::{
    BackendCapabilities, BackendError, BackendErrorKind, BatchCopyResults, CancelToken,
    CopyOutcome, CopyPair, DirectoryOutcome, HashKind, RemoteBackend, RemoteObject,
};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    thread,
    time::Duration,
};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FakeObject {
    pub is_dir: bool,
    pub bytes: Option<u64>,
    pub digest: String,
}

impl FakeObject {
    fn file(bytes: u64, digest: &str) -> Self {
        Self {
            is_dir: false,
            bytes: Some(bytes),
            digest: digest.to_owned(),
        }
    }

    fn dir() -> Self {
        Self {
            is_dir: true,
            bytes: None,
            digest: String::new(),
        }
    }
}

#[derive(Debug, Clone, Default)]
pub struct FakeState {
    objects: BTreeMap<String, FakeObject>,
    copy_calls: Vec<String>,
    batch_calls: Vec<Vec<String>>,
    created_dirs: Vec<String>,
    started_copies: usize,
    active_children: usize,
    reaped_children: usize,
    fail_copy: BTreeSet<String>,
    corrupt_digest: BTreeSet<String>,
    copy_delay: Duration,
    capabilities: BackendCapabilities,
    journal_probe: Option<PathBuf>,
    journal_snapshot: Option<String>,
    journal_to_break: Option<PathBuf>,
}

/// A backend whose only mutations are a non-overwriting file copy and
/// create-only directory creation, mirroring the real trait contract.
#[derive(Debug, Clone, Default)]
pub struct FakeBackend {
    state: Arc<Mutex<FakeState>>,
}

impl FakeBackend {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn add_file(&self, path: &str, bytes: u64, digest: &str) {
        let path = CloudPath::parse(path).expect("valid fake file path");
        let mut state = self.state.lock().unwrap();
        ensure_parents(&mut state.objects, &path);
        state
            .objects
            .insert(path.as_rclone_arg(), FakeObject::file(bytes, digest));
    }

    pub fn add_dir(&self, path: &str) {
        let path = CloudPath::parse(path).expect("valid fake directory path");
        let mut state = self.state.lock().unwrap();
        ensure_parents(&mut state.objects, &path);
        state
            .objects
            .insert(path.as_rclone_arg(), FakeObject::dir());
    }

    pub fn remove(&self, path: &str) {
        let path = CloudPath::parse(path).expect("valid fake path");
        self.state
            .lock()
            .unwrap()
            .objects
            .remove(&path.as_rclone_arg());
    }

    pub fn fail_copy(&self, path: &str) {
        let path = CloudPath::parse(path).expect("valid fake destination path");
        self.state
            .lock()
            .unwrap()
            .fail_copy
            .insert(path.as_rclone_arg());
    }

    pub fn clear_failures(&self) {
        self.state.lock().unwrap().fail_copy.clear();
    }

    /// Writes a different digest while keeping the same size.
    pub fn corrupt_digest(&self, path: &str) {
        let path = CloudPath::parse(path).expect("valid fake destination path");
        self.state
            .lock()
            .unwrap()
            .corrupt_digest
            .insert(path.as_rclone_arg());
    }

    pub fn set_copy_delay(&self, delay: Duration) {
        self.state.lock().unwrap().copy_delay = delay;
    }

    pub fn set_capabilities(&self, capabilities: BackendCapabilities) {
        self.state.lock().unwrap().capabilities = capabilities;
    }

    /// Reads the journal at the first copy call, proving what was on disk
    /// before the first remote write.
    pub fn probe_journal(&self, path: &Path) {
        self.state.lock().unwrap().journal_probe = Some(path.to_path_buf());
    }

    /// Replaces the journal file with a directory on the first copy so the
    /// terminal append must fail while the run itself succeeds.
    pub fn break_journal_on_first_copy(&self, path: &Path) {
        self.state.lock().unwrap().journal_to_break = Some(path.to_path_buf());
    }

    pub fn copy_calls(&self) -> Vec<String> {
        self.state.lock().unwrap().copy_calls.clone()
    }

    /// One entry per [`RemoteBackend::copy_batch`] call, holding the
    /// destination of each file the engine asked for, in order.
    pub fn batch_calls(&self) -> Vec<Vec<String>> {
        self.state.lock().unwrap().batch_calls.clone()
    }

    pub fn created_dirs(&self) -> Vec<String> {
        self.state.lock().unwrap().created_dirs.clone()
    }

    pub fn started_copies(&self) -> usize {
        self.state.lock().unwrap().started_copies
    }

    pub fn active_children(&self) -> usize {
        self.state.lock().unwrap().active_children
    }

    pub fn reaped_children(&self) -> usize {
        self.state.lock().unwrap().reaped_children
    }

    pub fn journal_snapshot(&self) -> Option<String> {
        self.state.lock().unwrap().journal_snapshot.clone()
    }

    /// `None` when the path is absent, `Some(None)` for a directory or an
    /// unknown size, and `Some(Some(bytes))` for a file with a known size.
    pub fn object_bytes(&self, path: &str) -> Option<Option<u64>> {
        let path = CloudPath::parse(path).ok()?;
        self.state
            .lock()
            .unwrap()
            .objects
            .get(&path.as_rclone_arg())
            .map(|object| object.bytes)
    }
}

impl RemoteBackend for FakeBackend {
    fn capabilities(&self) -> BackendCapabilities {
        self.state.lock().unwrap().capabilities
    }

    fn list(
        &self,
        path: &CloudPath,
        cancel: &CancelToken,
    ) -> Result<Vec<CloudEntry>, BackendError> {
        if cancel.is_cancelled() {
            return Err(BackendError::cancelled());
        }
        let state = self.state.lock().unwrap();
        let base = path.as_rclone_arg();
        let prefix = if path.is_root() {
            format!("{}:", path.remote())
        } else {
            format!("{base}/")
        };
        let mut entries: BTreeMap<String, CloudEntry> = BTreeMap::new();
        for (key, object) in &state.objects {
            if key == &base {
                continue;
            }
            let Some(rest) = key.strip_prefix(&prefix) else {
                continue;
            };
            if rest.is_empty() {
                continue;
            }
            let (name, nested) = match rest.split_once('/') {
                Some((name, _)) => (name, true),
                None => (rest, false),
            };
            let is_dir = nested || object.is_dir;
            let entry = entries.entry(name.to_owned()).or_insert(CloudEntry {
                name: name.to_owned(),
                is_dir,
                bytes: if is_dir { None } else { object.bytes },
                mime_type: None,
                modified_at: None,
            });
            if is_dir {
                entry.is_dir = true;
                entry.bytes = None;
            }
        }
        Ok(entries.into_values().collect())
    }

    fn stat(
        &self,
        path: &CloudPath,
        cancel: &CancelToken,
    ) -> Result<Option<RemoteObject>, BackendError> {
        if cancel.is_cancelled() {
            return Err(BackendError::cancelled());
        }
        let state = self.state.lock().unwrap();
        Ok(state
            .objects
            .get(&path.as_rclone_arg())
            .map(|object| RemoteObject {
                is_dir: object.is_dir,
                bytes: object.bytes,
            }))
    }

    fn copy_file(
        &self,
        source: &CloudPath,
        destination: &CloudPath,
        cancel: &CancelToken,
    ) -> Result<CopyOutcome, BackendError> {
        let destination_key = destination.as_rclone_arg();
        let (probe, break_path, first, fail, corrupt, delay) = {
            let mut state = self.state.lock().unwrap();
            let first = state.started_copies == 0;
            state.started_copies += 1;
            state.copy_calls.push(destination_key.clone());
            (
                state.journal_probe.clone(),
                if first {
                    state.journal_to_break.clone()
                } else {
                    None
                },
                first,
                state.fail_copy.contains(&destination_key),
                state.corrupt_digest.contains(&destination_key),
                state.copy_delay,
            )
        };

        if first {
            if let Some(path) = probe {
                let snapshot = fs::read_to_string(&path).unwrap_or_default();
                self.state.lock().unwrap().journal_snapshot = Some(snapshot);
            }
            if let Some(path) = break_path {
                // The started event is already durable; make the terminal
                // append impossible without touching earlier bytes.
                let _ = fs::remove_file(&path);
                let _ = fs::create_dir(&path);
            }
        }

        if fail {
            return Err(BackendError::failed("simulated copy failure"));
        }

        self.state.lock().unwrap().active_children += 1;
        let mut cancelled = false;
        let mut remaining = delay;
        while remaining > Duration::ZERO {
            if cancel.is_cancelled() {
                cancelled = true;
                break;
            }
            let step = remaining.min(Duration::from_millis(1));
            thread::sleep(step);
            remaining = remaining.saturating_sub(step);
        }
        if cancel.is_cancelled() {
            cancelled = true;
        }

        let mut state = self.state.lock().unwrap();
        state.active_children -= 1;
        if cancelled {
            state.reaped_children += 1;
            return Ok(CopyOutcome::Cancelled);
        }

        if state.objects.contains_key(&destination_key) {
            return Ok(CopyOutcome::SkippedExisting);
        }
        let Some(source_object) = state.objects.get(&source.as_rclone_arg()).cloned() else {
            return Err(BackendError::new(
                BackendErrorKind::NotFound,
                "source missing",
            ));
        };
        if source_object.is_dir {
            return Err(BackendError::failed("source is a directory"));
        }
        let digest = if corrupt {
            format!("corrupt-{}", source_object.digest)
        } else {
            source_object.digest.clone()
        };
        ensure_parents(&mut state.objects, destination);
        state.objects.insert(
            destination_key,
            FakeObject {
                is_dir: false,
                bytes: source_object.bytes,
                digest,
            },
        );
        Ok(CopyOutcome::Copied)
    }

    /// Records the group the engine asked for, then copies it file by file.
    ///
    /// A cancelled child stops the group, like a single rclone child that was
    /// killed: the remaining files are reported as not attempted by returning
    /// fewer results than inputs.
    fn copy_batch(&self, pairs: &[CopyPair], cancel: &CancelToken) -> BatchCopyResults {
        let destinations = pairs
            .iter()
            .map(|pair| pair.destination.as_rclone_arg())
            .collect();
        self.state.lock().unwrap().batch_calls.push(destinations);
        let mut results = Vec::with_capacity(pairs.len());
        for pair in pairs {
            let result = self.copy_file(&pair.source, &pair.destination, cancel);
            let cancelled = matches!(&result, Ok(CopyOutcome::Cancelled))
                || matches!(&result, Err(error) if error.kind == BackendErrorKind::Cancelled);
            results.push(result);
            if cancelled {
                break;
            }
        }
        results
    }

    fn ensure_directory(
        &self,
        path: &CloudPath,
        cancel: &CancelToken,
    ) -> Result<DirectoryOutcome, BackendError> {
        if cancel.is_cancelled() {
            return Ok(DirectoryOutcome::Cancelled);
        }
        let key = path.as_rclone_arg();
        let mut state = self.state.lock().unwrap();
        if let Some(object) = state.objects.get(&key) {
            return if object.is_dir {
                Ok(DirectoryOutcome::Existing)
            } else {
                Err(BackendError::failed("destination exists as a file"))
            };
        }
        ensure_parents(&mut state.objects, path);
        state.objects.insert(key, FakeObject::dir());
        state.created_dirs.push(path.as_rclone_arg());
        Ok(DirectoryOutcome::Created)
    }

    fn hash(&self, path: &CloudPath, cancel: &CancelToken) -> Result<Option<String>, BackendError> {
        if cancel.is_cancelled() {
            return Err(BackendError::cancelled());
        }
        let state = self.state.lock().unwrap();
        if state.capabilities.hash == HashKind::None {
            return Ok(None);
        }
        Ok(state
            .objects
            .get(&path.as_rclone_arg())
            .filter(|object| !object.is_dir)
            .map(|object| object.digest.clone()))
    }
}

fn ensure_parents(objects: &mut BTreeMap<String, FakeObject>, path: &CloudPath) {
    let mut ancestors = Vec::new();
    let mut parent = path.parent();
    while !parent.is_root() {
        ancestors.push(parent.clone());
        parent = parent.parent();
    }
    for ancestor in ancestors.into_iter().rev() {
        objects
            .entry(ancestor.as_rclone_arg())
            .or_insert_with(FakeObject::dir);
    }
}
