//! Local-disk upload primitives (owner-approved 2026-12-24, ADR-0018).
//!
//! An upload writes one or more selected local files to a remote destination.
//! It never overwrites: every argv carries `--ignore-existing`, and the only
//! subcommands are `copyto` (one file) and `copy` (a list of files under one
//! local root). No shell is involved, stdin/stdout stay null, stderr is read
//! only for the numeric stats stream, and a cancelled or timed-out child is
//! killed and reaped before the call returns.
//!
//! The local source is a filesystem path, so it is validated here (absolute,
//! existing, regular file or directory) instead of going through
//! [`CloudPath`], which describes remote-relative names only.

use crate::{
    COPY_STATS_ARGS, CopyBatchOutcome, CopyChildExit, FileList, RcloneClient, RcloneError,
    RcloneFailure, TransferProgress, is_transferable_name, run_copy_child,
};
use olyvo_domain::CloudPath;
use std::{
    path::{Path, PathBuf},
    sync::atomic::{AtomicBool, Ordering},
    time::Duration,
};

/// Upper bound accepted for `--bwlimit`, in KiB/s. Shared with the copy paths.
const MAX_BANDWIDTH_KIB: u32 = 1024 * 1024;

/// One local file to upload to exactly one remote path.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UploadRequest {
    /// Absolute path of a regular local file.
    pub local_path: PathBuf,
    /// Remote file path to create; an existing object is never replaced.
    pub destination: CloudPath,
    /// `None` means unlimited. Emitted as structured `--bwlimit <N>K`.
    pub bandwidth_limit_kib: Option<u32>,
}

/// One batched upload: several files under one local root into one remote
/// directory.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UploadBatchRequest {
    /// Absolute path of an existing local directory.
    pub local_root: PathBuf,
    /// Remote directory that receives the files.
    pub destination: CloudPath,
    /// `/`-separated paths relative to `local_root`.
    pub files: Vec<String>,
    /// `None` means unlimited. Emitted as structured `--bwlimit <N>K`.
    pub bandwidth_limit_kib: Option<u32>,
}

/// Outcome of one non-overwriting upload.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UploadOutcome {
    /// The child exited successfully.
    ///
    /// `progress` is the last numeric stats snapshot, if rclone printed one.
    /// A successful exit does not say whether the file was newly written or
    /// skipped because the destination already existed: `--ignore-existing`
    /// exits zero in both cases. The caller learns that by listing the
    /// destination before and after the upload, never by guessing here.
    Uploaded { progress: Option<TransferProgress> },
    /// No child ran, or a running child was killed and reaped.
    Cancelled,
}

impl UploadOutcome {
    /// The last stats snapshot the child reported, if any.
    pub fn progress(self) -> Option<TransferProgress> {
        match self {
            Self::Uploaded { progress } => progress,
            Self::Cancelled => None,
        }
    }
}

fn validate_bandwidth_limit(limit: Option<u32>) -> Result<(), RcloneFailure> {
    match limit {
        None => Ok(()),
        Some(value) if (1..=MAX_BANDWIDTH_KIB).contains(&value) => Ok(()),
        Some(_) => Err(RcloneFailure::InvalidResponse),
    }
}

/// Absolute, UTF-8 local path that exists and has the expected kind.
///
/// rclone receives the path as one argv element, so a non-UTF-8 path is
/// refused rather than lossily converted into a different file name.
fn validate_local_path(path: &Path, expect_dir: bool) -> Result<&str, RcloneFailure> {
    if !path.is_absolute() {
        return Err(RcloneFailure::InvalidResponse);
    }
    let metadata = std::fs::metadata(path).map_err(RcloneFailure::Io)?;
    if expect_dir != metadata.is_dir() || (!expect_dir && !metadata.is_file()) {
        return Err(RcloneFailure::InvalidResponse);
    }
    path.to_str().ok_or(RcloneFailure::InvalidResponse)
}

impl RcloneClient {
    /// Uploads one local file without a timeout.
    pub fn upload_file(
        &self,
        request: &UploadRequest,
        cancel: &AtomicBool,
    ) -> Result<UploadOutcome, RcloneError> {
        self.upload_file_bounded(request, crate::DEFAULT_TIMEOUT, cancel)
            .map_err(RcloneError::from)
    }

    /// Uploads one local file with a bounded, cancellable child.
    ///
    /// The argv is `copyto <absolute local file> <remote path>
    /// --ignore-existing [--bwlimit <N>K] <stats flags> [--config=<app file>]`.
    /// A non-zero exit is [`RcloneFailure::CommandFailed`]; a reached deadline
    /// is [`RcloneFailure::TimedOut`]; a cancelled child is reported as
    /// [`UploadOutcome::Cancelled`] only after it was killed and reaped.
    pub fn upload_file_bounded(
        &self,
        request: &UploadRequest,
        timeout: Duration,
        cancel: &AtomicBool,
    ) -> Result<UploadOutcome, RcloneFailure> {
        self.upload_file_reporting(request, timeout, cancel, &mut |_| {})
    }

    /// [`Self::upload_file_bounded`] with live numeric progress.
    ///
    /// `on_progress` receives the parsed numeric fields of each stats line;
    /// paths, tokens and human text are dropped by the parser before reaching
    /// the callback.
    pub fn upload_file_reporting(
        &self,
        request: &UploadRequest,
        timeout: Duration,
        cancel: &AtomicBool,
        on_progress: &mut dyn FnMut(TransferProgress),
    ) -> Result<UploadOutcome, RcloneFailure> {
        if cancel.load(Ordering::Relaxed) {
            return Ok(UploadOutcome::Cancelled);
        }
        validate_bandwidth_limit(request.bandwidth_limit_kib)?;
        let local = validate_local_path(&request.local_path, false)?;
        let destination = request.destination.as_rclone_arg();
        let config = self.location_config(&request.destination)?;
        let mut args = vec!["copyto", local, destination.as_str(), "--ignore-existing"];
        let bandwidth_arg = request.bandwidth_limit_kib.map(|kib| format!("{kib}K"));
        if let Some(arg) = &bandwidth_arg {
            args.extend(["--bwlimit", arg.as_str()]);
        }
        args.extend(COPY_STATS_ARGS);
        args.extend(config.as_deref());
        match run_copy_child(
            &self.executable,
            &args,
            None,
            Some(timeout),
            cancel,
            on_progress,
        )? {
            CopyChildExit::Cancelled => Ok(UploadOutcome::Cancelled),
            CopyChildExit::Exited { status, progress } => {
                if status.success() {
                    Ok(UploadOutcome::Uploaded { progress })
                } else {
                    Err(RcloneFailure::CommandFailed(status.code()))
                }
            }
        }
    }

    /// Uploads several files under one local root into one remote directory.
    ///
    /// `files` are `/`-separated paths relative to `local_root`; they are
    /// written to a `0600` list file read by `--files-from`, so the child sees
    /// exactly those names. The argv is `copy <local root> <remote dir>
    /// --ignore-existing --files-from <list> [--bwlimit <N>K] <stats flags>
    /// [--config=<app file>]`. `--ignore-existing` keeps same-name destination
    /// objects untouched. The list file is removed on every exit path.
    pub fn upload_batch_reporting(
        &self,
        request: &UploadBatchRequest,
        timeout: Duration,
        cancel: &AtomicBool,
        on_progress: &mut dyn FnMut(TransferProgress),
    ) -> Result<CopyBatchOutcome, RcloneFailure> {
        validate_bandwidth_limit(request.bandwidth_limit_kib)?;
        if cancel.load(Ordering::Relaxed) {
            return Ok(CopyBatchOutcome::Cancelled);
        }
        if request.files.is_empty() || request.files.iter().any(|name| !is_transferable_name(name))
        {
            return Err(RcloneFailure::InvalidResponse);
        }
        let root = validate_local_path(&request.local_root, true)?;
        let config = self.location_config(&request.destination)?;
        let destination_arg = request.destination.as_rclone_arg();
        let list = FileList::write(&request.files).map_err(|error| match error {
            RcloneError::NotFound => RcloneFailure::NotFound,
            RcloneError::CommandFailed(code) => RcloneFailure::CommandFailed(code),
            RcloneError::Io(err) => RcloneFailure::Io(err),
            RcloneError::InvalidResponse => RcloneFailure::InvalidResponse,
        })?;
        let list_arg = list.path.to_str().ok_or(RcloneFailure::InvalidResponse)?;
        let mut args = vec![
            "copy",
            root,
            destination_arg.as_str(),
            "--ignore-existing",
            "--files-from",
            list_arg,
        ];
        let bandwidth_arg = request.bandwidth_limit_kib.map(|kib| format!("{kib}K"));
        if let Some(arg) = &bandwidth_arg {
            args.extend(["--bwlimit", arg.as_str()]);
        }
        args.extend(COPY_STATS_ARGS);
        args.extend(config.as_deref());
        match run_copy_child(
            &self.executable,
            &args,
            None,
            Some(timeout),
            cancel,
            on_progress,
        )? {
            CopyChildExit::Cancelled => Ok(CopyBatchOutcome::Cancelled),
            CopyChildExit::Exited { status, progress } => Ok(if status.success() {
                CopyBatchOutcome::Completed { progress }
            } else {
                CopyBatchOutcome::Failed(status.code())
            }),
        }
    }
}
