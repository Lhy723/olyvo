//! UI-free transfer engine: plan, approve, execute, verify and retry copies.
//!
//! The engine owns the order of a copy run and the per-file manifest, but it
//! never talks to a provider directly. Remote work goes through
//! [`RemoteBackend`], which exposes list/stat, a file-only copy operation and a
//! create-only directory operation. It has no overwrite, delete, move or sync
//! capability, so the engine cannot even express those requests.
//!
//! A run is journaled through the existing [`olyvo_journal::TransferJournal`]:
//! the `started` event is flushed before the first remote write, each resolved
//! file or empty directory appends an additive per-item checkpoint, and the
//! `finished` event carries the terminal state and per-root status. A failed
//! checkpoint is reported but never treated as completion; `started` and
//! `finished` remain the mandatory gates, and a retry still re-lists and
//! verifies the destination.
//!
//! This crate must not depend on GPUI, rclone or any concrete provider client.

mod backend;
pub mod engine;
mod issue;
pub mod plan;

pub use backend::{
    BackendCapabilities, BackendError, BackendErrorKind, BatchCopyResults, CancelToken,
    CapabilityAvailability, CaseSensitivity, CopyOutcome, CopyPair, DirectoryOutcome, HashKind,
    RemoteBackend, RemoteObject, TransferProgress,
};
pub use engine::{
    JournalFailure, JournalSink, NoopObserver, TransferObserver, TransferOutcome, TransferPhase,
    VerificationReport, verify_manifest,
};
pub use issue::{IssueReason, TransferIssue};
pub use plan::{ApprovedTransfer, PlanError, PlanOptions, TransferPlan, plan, retry_plan};

use std::{
    sync::atomic::{AtomicU64, Ordering},
    time::{SystemTime, UNIX_EPOCH},
};

/// Unix seconds for a wall-clock instant; `0` when the clock predates 1970.
pub fn unix_seconds(now: SystemTime) -> u64 {
    now.duration_since(UNIX_EPOCH)
        .map_or(0, |duration| duration.as_secs())
}

/// Unique, sortable run id: unix seconds, nanoseconds, process id and a
/// process-local counter. The journal folds one record per id, so a collision
/// would drop a run; the pid keeps concurrent processes from sharing one.
pub fn new_run_id(now: SystemTime) -> String {
    static RUN_COUNTER: AtomicU64 = AtomicU64::new(0);
    let (seconds, nanos) = now.duration_since(UNIX_EPOCH).map_or((0, 0), |duration| {
        (duration.as_secs(), duration.subsec_nanos())
    });
    let sequence = RUN_COUNTER.fetch_add(1, Ordering::Relaxed);
    format!("{seconds}-{nanos:09}-{}-{sequence:04}", std::process::id())
}
