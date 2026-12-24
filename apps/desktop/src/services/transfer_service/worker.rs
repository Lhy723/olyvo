//! Background execution thread and per-run state machine.
//!
//! `TransferService` (in `mod.rs`) owns the task list; this module owns one
//! `TaskRecord` per run — the incrementally maintained per-item aggregates and
//! the counters a snapshot is rendered from — plus the event types the worker
//! thread sends back and the [`TransferObserver`] adapter that turns engine
//! callbacks into those events.

use super::*;

struct ItemState {
    is_dir: bool,
    bytes: Option<u64>,
    status: CopyItemStatus,
}

pub(super) struct TaskRecord {
    pub(super) snapshot: TaskSnapshot,
    items: BTreeMap<String, ItemState>,
    /// Capabilities observed before the task started. Only `hash` can affect
    /// verification labels; a successful copy never implies a capability.
    capabilities: TransferCapabilities,
    /// Per-item aggregates maintained incrementally, so item events are O(1)
    /// and a large manifest is never rescanned on the UI thread. The full sum
    /// is rebuilt only at start and once at the terminal outcome.
    known_total_bytes: u64,
    unknown_size_files: usize,
    copied_known_bytes: u64,
    copied_unknown_size_files: usize,
    pub(super) started: Instant,
    pub(super) finished_at: Option<Instant>,
    pub(super) cancel: CancelToken,
    /// Set when the user cancels; the terminal event turns it into
    /// `snapshot.cancel_reap_ms`.
    pub(super) cancel_requested_at: Option<Instant>,
    #[cfg(test)]
    pub(super) aggregate_recomputations: usize,
    /// Bumped whenever the item map or one item status actually changes.
    items_generation: u64,
}

impl TaskRecord {
    /// Copies the current per-item states for the read-only view snapshot.
    pub(super) fn item_snapshots(&self) -> Vec<TaskItemSnapshot> {
        self.items
            .iter()
            .map(|(relative_path, item)| TaskItemSnapshot {
                relative_path: relative_path.clone(),
                is_dir: item.is_dir,
                status: item.status,
            })
            .collect()
    }

    pub(super) fn items_generation(&self) -> u64 {
        self.items_generation
    }

    pub(super) fn begin(
        id: TaskId,
        approved: &ApprovedTransfer,
        capabilities: TransferCapabilities,
        bandwidth_limit: TransferBandwidthLimit,
    ) -> Self {
        let started = Instant::now();
        let snapshot = TaskSnapshot {
            id,
            run_id: approved.run_id().to_owned(),
            source: approved.manifest().source.clone(),
            destination: approved.manifest().destination.clone(),
            state: TaskState::Running,
            queue_position: None,
            phase: None,
            files_total: approved.manifest().files.len(),
            dirs_total: approved.manifest().empty_directories.len(),
            copied: 0,
            skipped: 0,
            failed: 0,
            pending: 0,
            bytes_total: None,
            bytes_copied: None,
            progress: None,
            current_item: None,
            cancelling: false,
            elapsed_secs: 0,
            started,
            issues: approved
                .issues()
                .iter()
                .map(|issue| TaskIssue {
                    path: issue.path.clone(),
                    message: issue_message(&issue.reason).to_owned(),
                })
                .collect(),
            journal_error: None,
            checkpoint_failures: 0,
            verification: approved.manifest().verification_level(),
            capabilities,
            bandwidth_limit,
            roots: approved.manifest().roots.clone(),
            receipt: None,
            cancel_reap_ms: None,
        };
        let mut record = Self {
            snapshot,
            items: BTreeMap::new(),
            capabilities,
            known_total_bytes: 0,
            unknown_size_files: 0,
            copied_known_bytes: 0,
            copied_unknown_size_files: 0,
            started,
            finished_at: None,
            cancel: CancelToken::new(),
            cancel_requested_at: None,
            #[cfg(test)]
            aggregate_recomputations: 0,
            items_generation: 0,
        };
        record.rebuild_items(approved.manifest());
        record
    }

    fn rebuild_items(&mut self, manifest: &TransferManifest) {
        self.items_generation = self.items_generation.wrapping_add(1);
        self.items.clear();
        for file in &manifest.files {
            self.items.insert(
                file.relative_path.clone(),
                ItemState {
                    is_dir: false,
                    bytes: file.bytes,
                    status: file.status,
                },
            );
        }
        for directory in &manifest.empty_directories {
            self.items.insert(
                directory.relative_path.clone(),
                ItemState {
                    is_dir: true,
                    bytes: None,
                    status: directory.status,
                },
            );
        }
        self.recompute_aggregates();
    }

    /// Full scan, used only when the item set is (re)built.
    fn recompute_aggregates(&mut self) {
        #[cfg(test)]
        {
            self.aggregate_recomputations += 1;
        }
        let mut copied = 0;
        let mut skipped = 0;
        let mut failed = 0;
        let mut pending = 0;
        let mut known_total_bytes = 0_u64;
        let mut unknown_size_files = 0;
        let mut copied_known_bytes = 0_u64;
        let mut copied_unknown_size_files = 0;
        for item in self.items.values() {
            match item.status {
                CopyItemStatus::Copied => copied += 1,
                CopyItemStatus::Skipped => skipped += 1,
                CopyItemStatus::Failed => failed += 1,
                CopyItemStatus::Pending => pending += 1,
            }
            if item.is_dir {
                continue;
            }
            match item.bytes {
                Some(bytes) => {
                    known_total_bytes = known_total_bytes.saturating_add(bytes);
                    if item.status == CopyItemStatus::Copied {
                        copied_known_bytes = copied_known_bytes.saturating_add(bytes);
                    }
                }
                None => {
                    unknown_size_files += 1;
                    if item.status == CopyItemStatus::Copied {
                        copied_unknown_size_files += 1;
                    }
                }
            }
        }
        self.known_total_bytes = known_total_bytes;
        self.unknown_size_files = unknown_size_files;
        self.copied_known_bytes = copied_known_bytes;
        self.copied_unknown_size_files = copied_unknown_size_files;
        self.snapshot.copied = copied;
        self.snapshot.skipped = skipped;
        self.snapshot.failed = failed;
        self.snapshot.pending = pending;
        self.snapshot.bytes_total = (unknown_size_files == 0).then_some(known_total_bytes);
        self.snapshot.bytes_copied = (copied_unknown_size_files == 0).then_some(copied_known_bytes);
    }

    /// O(1) status update: counts and byte sums move with the one item, so a
    /// copy→verify pair on a 200k-file manifest does not rescan the manifest.
    fn update_item_status(&mut self, path: &str, status: CopyItemStatus) {
        let Some(item) = self.items.get(path) else {
            return;
        };
        let old = item.status;
        if old == status {
            return;
        }
        self.items_generation = self.items_generation.wrapping_add(1);
        let (is_dir, bytes) = (item.is_dir, item.bytes);
        bump_status(&mut self.snapshot, old, false);
        bump_status(&mut self.snapshot, status, true);
        if !is_dir {
            match bytes {
                Some(bytes) => {
                    if old == CopyItemStatus::Copied {
                        self.copied_known_bytes = self.copied_known_bytes.saturating_sub(bytes);
                    }
                    if status == CopyItemStatus::Copied {
                        self.copied_known_bytes = self.copied_known_bytes.saturating_add(bytes);
                    }
                }
                None => {
                    if old == CopyItemStatus::Copied {
                        self.copied_unknown_size_files =
                            self.copied_unknown_size_files.saturating_sub(1);
                    }
                    if status == CopyItemStatus::Copied {
                        self.copied_unknown_size_files += 1;
                    }
                }
            }
        }
        if let Some(item) = self.items.get_mut(path) {
            item.status = status;
        }
        self.snapshot.bytes_total =
            (self.unknown_size_files == 0).then_some(self.known_total_bytes);
        self.snapshot.bytes_copied =
            (self.copied_unknown_size_files == 0).then_some(self.copied_known_bytes);
    }

    /// Applies one event; returns the final snapshot once the run is terminal.
    pub(super) fn apply(&mut self, event: TaskEvent, now: Instant) -> Option<TaskSnapshot> {
        match event {
            TaskEvent::Phase(phase) => {
                self.snapshot.phase = Some(phase);
                self.snapshot.current_item = None;
                if phase != TransferPhase::Copying {
                    // A finished copy phase has no live rate: a stale one would
                    // read as throughput that is not happening any more.
                    self.snapshot.progress = None;
                }
            }
            TaskEvent::ItemStarted { path } => {
                self.snapshot.current_item = Some(path);
                // The next child has its own byte counters; keeping the previous
                // child's snapshot would attribute one copy's rate to another.
                self.snapshot.progress = None;
            }
            TaskEvent::Progress(progress) => {
                self.snapshot.progress = Some(TaskProgress::from_backend(progress));
            }
            TaskEvent::ItemFinished { path, status } => {
                self.update_item_status(&path, status);
                if self.snapshot.current_item.as_deref() == Some(path.as_str()) {
                    self.snapshot.current_item = None;
                }
            }
            TaskEvent::Finished(outcome) => {
                let outcome = *outcome;
                self.finished_at = Some(now);
                self.snapshot.started = self.started;
                self.snapshot.elapsed_secs = now.saturating_duration_since(self.started).as_secs();
                self.snapshot.state = TaskState::from(outcome.state);
                self.snapshot.phase = None;
                self.snapshot.current_item = None;
                self.snapshot.progress = None;
                self.snapshot.cancelling = false;
                self.snapshot.cancel_reap_ms = cancel_reap_ms(self.cancel_requested_at, now);
                if let Some(value) = self.snapshot.cancel_reap_ms {
                    super::record_cancel_reap_ms(value);
                }
                self.snapshot.verification = outcome.verification_level();
                self.snapshot.checkpoint_failures = outcome.checkpoint_failures;
                // A `started` append fails before any remote call, so no item
                // is copied or failed. A terminal append fails after the run,
                // where copied/failed items are evidence that it did run.
                let any_remote_attempt =
                    outcome.manifest.files.iter().any(|file| {
                        matches!(file.status, CopyItemStatus::Copied | CopyItemStatus::Failed)
                    }) || outcome.manifest.empty_directories.iter().any(|directory| {
                        matches!(
                            directory.status,
                            CopyItemStatus::Copied | CopyItemStatus::Failed
                        )
                    });
                self.snapshot.journal_error = outcome
                    .journal_error
                    .as_ref()
                    .map(|failure| journal_error_message(failure, any_remote_attempt));
                self.snapshot.issues = outcome
                    .issues
                    .iter()
                    .map(|issue| TaskIssue {
                        path: issue.path.clone(),
                        message: issue_message(&issue.reason).to_owned(),
                    })
                    .collect();
                // The receipt is derived from the final manifest only. An
                // inconsistent manifest (for example completion with pending
                // items) yields no receipt instead of a stronger claim.
                let causes = failure_causes(&outcome.issues);
                self.snapshot.receipt = TransferReceipt::from_manifest(
                    outcome.run_id.clone(),
                    ReceiptState::from_transfer_state(outcome.state),
                    &outcome.manifest,
                    self.capabilities.hash,
                    &causes,
                )
                .ok();
                self.rebuild_items(&outcome.manifest);
                return Some(self.snapshot.clone());
            }
        }
        None
    }
}

fn bump_status(snapshot: &mut TaskSnapshot, status: CopyItemStatus, add: bool) {
    let counter = match status {
        CopyItemStatus::Copied => &mut snapshot.copied,
        CopyItemStatus::Skipped => &mut snapshot.skipped,
        CopyItemStatus::Failed => &mut snapshot.failed,
        CopyItemStatus::Pending => &mut snapshot.pending,
    };
    if add {
        *counter += 1;
    } else {
        *counter = counter.saturating_sub(1);
    }
}

pub(super) enum TaskEvent {
    Phase(TransferPhase),
    Progress(TransferProgress),
    ItemStarted {
        path: String,
    },
    ItemFinished {
        path: String,
        status: CopyItemStatus,
    },
    Finished(Box<TransferOutcome>),
}

pub(super) struct ServiceEvent {
    pub(super) task: TaskId,
    pub(super) event: TaskEvent,
}

pub(super) struct ServiceObserver {
    pub(super) task: TaskId,
    pub(super) sender: NotifySender<ServiceEvent>,
}

impl TransferObserver for ServiceObserver {
    fn phase(&self, phase: TransferPhase) {
        let _ = self.sender.send(ServiceEvent {
            task: self.task,
            event: TaskEvent::Phase(phase),
        });
    }

    /// Forwards a measured stats snapshot; nothing else about the child's
    /// stderr ever reaches this layer.
    fn transfer_progress(&self, progress: TransferProgress) {
        let _ = self.sender.send(ServiceEvent {
            task: self.task,
            event: TaskEvent::Progress(progress),
        });
    }

    fn item_started(&self, relative_path: &str, _is_dir: bool) {
        let _ = self.sender.send(ServiceEvent {
            task: self.task,
            event: TaskEvent::ItemStarted {
                path: relative_path.to_owned(),
            },
        });
    }

    fn item_finished(
        &self,
        relative_path: &str,
        status: CopyItemStatus,
        _verification: VerificationLevel,
    ) {
        let _ = self.sender.send(ServiceEvent {
            task: self.task,
            event: TaskEvent::ItemFinished {
                path: relative_path.to_owned(),
                status,
            },
        });
    }
}

pub(super) fn journal_error_message(failure: &JournalFailure, any_remote_attempt: bool) -> String {
    let hint = match failure.kind {
        std::io::ErrorKind::PermissionDenied => "请检查数据目录权限",
        _ => "请检查磁盘空间与数据目录权限",
    };
    if any_remote_attempt {
        format!(
            "本地传输记录写入失败。复制已经执行，已确认写入的文件保留在目标位置；重启后这条记录可能显示为中断。请核对目标位置（{hint}）。"
        )
    } else {
        format!(
            "本地传输记录写入失败，复制没有开始：没有向云端写入任何文件。请处理本地记录问题后重试（{hint}）。"
        )
    }
}

/// Typed causes for the items a receipt would show as failed.
///
/// `IssueReason` is what the engine observed; it never carries raw stderr. A
/// backend failure without a classifiable kind stays [`FailureCause::Unknown`]
/// rather than being guessed from detail text.
fn failure_causes(issues: &[olyvo_transfer::TransferIssue]) -> HashMap<String, FailureCause> {
    let mut causes = HashMap::new();
    for issue in issues {
        let cause = match &issue.reason {
            IssueReason::SizeMismatch { .. }
            | IssueReason::DestinationIsDirectory
            | IssueReason::DestinationIsFile
            | IssueReason::BlockedByFile => FailureCause::DestinationConflict,
            IssueReason::MissingAtDestination => FailureCause::NotFound,
            IssueReason::HashMismatch => FailureCause::Verification,
            IssueReason::BackendFailed { .. }
            | IssueReason::VerificationFailed { .. }
            | IssueReason::ItemFailed
            | IssueReason::NotAttempted => FailureCause::Unknown,
        };
        causes.insert(issue.path.clone(), cause);
    }
    causes
}

fn issue_message(reason: &IssueReason) -> &'static str {
    match reason {
        IssueReason::SizeMismatch { .. } => "目标已有同名但大小不同的项，未覆盖",
        IssueReason::DestinationIsDirectory => "目标位置已有同名文件夹",
        IssueReason::DestinationIsFile => "目标位置已有同名文件",
        IssueReason::BlockedByFile => "上级路径是文件，无法创建",
        IssueReason::MissingAtDestination => "复制后目标位置找不到该项",
        IssueReason::HashMismatch => "内容哈希不一致",
        IssueReason::BackendFailed { .. } => "rclone 未能完成该项",
        IssueReason::VerificationFailed { .. } => "校验未能完成",
        IssueReason::ItemFailed => "该项失败",
        IssueReason::NotAttempted => "未尝试（复制已取消或失败）",
    }
}
