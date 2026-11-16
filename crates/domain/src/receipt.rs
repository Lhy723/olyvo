//! Capability-aware verification receipts and the single error template.
//!
//! A receipt is derived, in-memory evidence for one copy run. It is never
//! journaled and never carries sizes, file contents, credentials or provider
//! output: it holds destination-relative paths, the fixed receipt vocabulary,
//! the observed verification level and a typed failure cause.
//!
//! The per-item vocabulary is fixed by `docs/DESIGN.md`:
//! `copied — unverified`, `verified — size`, `verified — SHA-256`,
//! `skipped — same name`, `failed — reason`.
//!
//! Honesty rules encoded here:
//!
//! - Presence evidence is never reported as size or hash verification.
//! - `VerificationLevel::Hash` is only shown as `verified — SHA-256` when the
//!   provider advertises SHA-256. MD5 is a capability flag, never a receipt
//!   level; MD5-only and hash-less providers fall back to `verified — size`
//!   because a `Hash` level implies the size check passed first.
//! - A skipped item is a same-name conflict, never content verification, even
//!   when the destination size matched.
//! - An item without an outcome (still pending) has no receipt status; it is
//!   listed as not started and can never make a run complete.
//! - A run may only claim `Completed` when no item is failed or unstarted.
//!   Completion is not verification: a completed run may still have
//!   `copied — unverified` items, and the receipt says so.

use crate::{
    CloudPath, CopyItemStatus, CopyRecordState, DomainError, TransferManifest, TransferState,
    VerificationLevel,
};
use std::collections::HashMap;

/// Content-hash capability of the destination provider, as far as receipts
/// are concerned.
///
/// Defaults are conservative: an unknown provider is `Unavailable`. This is
/// the receipt-facing subset of the provider capabilities in
/// `docs/ARCHITECTURE.md`; hash availability is probed or configured, never
/// inferred from a successful copy.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum HashCapability {
    /// The provider exposes no usable content hash.
    #[default]
    Unavailable,
    /// The provider exposes only MD5. MD5 is never a receipt verification
    /// level.
    Md5Only,
    /// The provider exposes SHA-256.
    Sha256,
}

impl HashCapability {
    /// True only for a provider that can support `verified — SHA-256`.
    pub fn supports_sha256(self) -> bool {
        matches!(self, Self::Sha256)
    }

    /// Strongest receipt evidence this capability can support.
    ///
    /// Size verification is independent of hash availability; only SHA-256
    /// upgrades an item beyond `VerificationLevel::Size`.
    pub fn strongest_verification(self) -> VerificationLevel {
        if self.supports_sha256() {
            VerificationLevel::Hash
        } else {
            VerificationLevel::Size
        }
    }

    /// Plain-language explanation for the receipt's verification method.
    ///
    /// Never a generic "verified": a provider without SHA-256 must say so.
    pub fn explanation(self) -> &'static str {
        match self {
            Self::Unavailable => {
                "This provider does not provide a hash; copies are verified by size only."
            }
            Self::Md5Only => {
                "This provider provides only MD5, which Olyvo does not show as a verification \
                 level; copies are verified by size only."
            }
            Self::Sha256 => {
                "This provider provides SHA-256 hashes; copies can be verified by content."
            }
        }
    }
}

/// Display state of one receipt. This is a superset of the terminal transfer
/// states because a receipt can also describe an interrupted run or a live one.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReceiptState {
    /// Draft, awaiting approval, queued, running or verifying.
    InProgress,
    Completed,
    Failed,
    Cancelled,
    /// A persisted start without a terminal finish.
    Interrupted,
}

impl ReceiptState {
    pub fn from_transfer_state(state: TransferState) -> Self {
        match state {
            TransferState::Draft
            | TransferState::AwaitingApproval
            | TransferState::Queued
            | TransferState::Running
            | TransferState::Verifying => Self::InProgress,
            TransferState::Completed => Self::Completed,
            TransferState::Failed => Self::Failed,
            TransferState::Cancelled => Self::Cancelled,
        }
    }

    pub fn from_record_state(state: CopyRecordState) -> Self {
        match state {
            CopyRecordState::Interrupted => Self::Interrupted,
            CopyRecordState::Completed => Self::Completed,
            CopyRecordState::Failed => Self::Failed,
            CopyRecordState::Cancelled => Self::Cancelled,
        }
    }

    /// Stable key for surfaces and logs.
    pub fn token(self) -> &'static str {
        match self {
            Self::InProgress => "in_progress",
            Self::Completed => "completed",
            Self::Failed => "failed",
            Self::Cancelled => "cancelled",
            Self::Interrupted => "interrupted",
        }
    }

    pub fn is_completed(self) -> bool {
        matches!(self, Self::Completed)
    }
}

/// Fixed per-item receipt vocabulary.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReceiptStatus {
    /// The object is present, but nothing beyond presence was confirmed.
    CopiedUnverified,
    /// The destination size matched the source size.
    VerifiedSize,
    /// The destination SHA-256 matched the source SHA-256.
    VerifiedSha256,
    /// A destination object with the same name already existed; nothing was
    /// overwritten.
    SkippedSameName,
    /// The item failed; the cause carries the reason.
    Failed,
}

impl ReceiptStatus {
    /// Maps observed run evidence to the receipt vocabulary.
    ///
    /// `None` means the item has no outcome yet (`Pending`) and must never be
    /// rendered as copied, skipped or verified.
    pub fn classify(
        status: CopyItemStatus,
        verification: VerificationLevel,
        capability: HashCapability,
    ) -> Option<Self> {
        match status {
            CopyItemStatus::Pending => None,
            CopyItemStatus::Failed => Some(Self::Failed),
            CopyItemStatus::Skipped => Some(Self::SkippedSameName),
            CopyItemStatus::Copied => Some(match verification {
                VerificationLevel::None | VerificationLevel::Presence => Self::CopiedUnverified,
                VerificationLevel::Size => Self::VerifiedSize,
                VerificationLevel::Hash if capability.supports_sha256() => Self::VerifiedSha256,
                // A Hash level implies the size check passed first. Without a
                // SHA-256 capability the evidence can only be shown as size.
                VerificationLevel::Hash => Self::VerifiedSize,
            }),
        }
    }

    /// Stable key for surfaces and logs.
    pub fn token(self) -> &'static str {
        match self {
            Self::CopiedUnverified => "copied_unverified",
            Self::VerifiedSize => "verified_size",
            Self::VerifiedSha256 => "verified_sha256",
            Self::SkippedSameName => "skipped_same_name",
            Self::Failed => "failed",
        }
    }

    /// The exact label fixed by `docs/DESIGN.md`.
    pub fn label(self) -> &'static str {
        match self {
            Self::CopiedUnverified => "copied — unverified",
            Self::VerifiedSize => "verified — size",
            Self::VerifiedSha256 => "verified — SHA-256",
            Self::SkippedSameName => "skipped — same name",
            Self::Failed => "failed",
        }
    }

    /// True only for `verified — size` and `verified — SHA-256`.
    pub fn is_verified(self) -> bool {
        matches!(self, Self::VerifiedSize | Self::VerifiedSha256)
    }

    /// True when this run wrote the object, so it is a partial artifact if the
    /// run does not complete. Skipped objects existed before the run.
    pub fn is_written(self) -> bool {
        matches!(
            self,
            Self::CopiedUnverified | Self::VerifiedSize | Self::VerifiedSha256
        )
    }

    pub fn is_failed(self) -> bool {
        matches!(self, Self::Failed)
    }
}

/// Why an item or a run failed, as far as typed evidence allows.
///
/// Causes are supplied by the layer that owns the typed backend error; they
/// are never parsed out of raw stderr. `Unknown` is the honest bucket when a
/// provider failed without a classifiable kind, and it is still shown through
/// the error template with preserved state and a next step.
///
/// Declaration order is also the tie-break priority when several causes occur
/// in one run: earlier causes win a tie.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum FailureCause {
    /// The sign-in expired or was revoked.
    Auth,
    /// The network dropped or the provider was unreachable.
    Network,
    /// The destination account is out of space.
    Quota,
    /// The account may not write to this destination.
    Permission,
    /// The source or destination object no longer exists.
    NotFound,
    /// Something already exists at the destination and is in the way; Olyvo
    /// never overwrites.
    DestinationConflict,
    /// The copied object did not match the source once verified.
    Verification,
    /// The provider failed without a classifiable kind.
    Unknown,
}

impl FailureCause {
    /// Declaration order; also the run-level tie-break priority.
    pub const ALL: [Self; 8] = [
        Self::Auth,
        Self::Network,
        Self::Quota,
        Self::Permission,
        Self::NotFound,
        Self::DestinationConflict,
        Self::Verification,
        Self::Unknown,
    ];

    /// Stable key for surfaces and logs.
    pub fn token(self) -> &'static str {
        match self {
            Self::Auth => "auth",
            Self::Network => "network",
            Self::Quota => "quota",
            Self::Permission => "permission",
            Self::NotFound => "not_found",
            Self::DestinationConflict => "destination_conflict",
            Self::Verification => "verification",
            Self::Unknown => "unknown",
        }
    }

    /// Plain-language cause: what happened, without raw provider output.
    pub fn explanation(self) -> &'static str {
        match self {
            Self::Auth => "The sign-in expired or was revoked before the copy could finish.",
            Self::Network => "The network dropped or the provider could not be reached.",
            Self::Quota => "The destination account is out of space.",
            Self::Permission => "The account is not allowed to write to this destination.",
            Self::NotFound => "The source or destination no longer exists.",
            Self::DestinationConflict => {
                "The destination already contains an object in the way; Olyvo never overwrites."
            }
            Self::Verification => "The copied object did not match the source.",
            Self::Unknown => "The provider reported a failure Olyvo could not classify.",
        }
    }

    /// The one primary action the error template offers.
    pub fn primary_next_step(self) -> NextStep {
        match self {
            Self::Auth => NextStep::Reauthorize,
            Self::Network | Self::Unknown => NextStep::RetryUnfinished,
            Self::Quota | Self::Permission => NextStep::ChooseAnotherDestination,
            Self::NotFound => NextStep::Refresh,
            // Retrying a conflict or a mismatch cannot help: the copy path
            // never overwrites, so the user must pick a different destination.
            Self::DestinationConflict | Self::Verification => NextStep::ChooseAnotherDestination,
        }
    }

    /// The secondary action, safe to offer for every cause.
    pub fn secondary_next_step(self) -> NextStep {
        match self {
            Self::DestinationConflict | Self::Verification => NextStep::ReviewReceipt,
            Self::Auth
            | Self::Network
            | Self::Quota
            | Self::Permission
            | Self::NotFound
            | Self::Unknown => NextStep::CopyDiagnostics,
        }
    }
}

/// One actionable next step in the error template.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NextStep {
    /// Retry only the items that are not confirmed copied. Safe: the copy path
    /// never overwrites.
    RetryUnfinished,
    Reauthorize,
    ChooseAnotherDestination,
    /// Re-list the location; the object may have been moved or removed.
    Refresh,
    ReviewReceipt,
    CopyDiagnostics,
}

impl NextStep {
    /// Stable key for surfaces and logs.
    pub fn token(self) -> &'static str {
        match self {
            Self::RetryUnfinished => "retry_unfinished",
            Self::Reauthorize => "reauthorize",
            Self::ChooseAnotherDestination => "choose_another_destination",
            Self::Refresh => "refresh",
            Self::ReviewReceipt => "review_receipt",
            Self::CopyDiagnostics => "copy_diagnostics",
        }
    }

    /// Plain-language action label.
    pub fn action_label(self) -> &'static str {
        match self {
            Self::RetryUnfinished => "Retry unfinished items",
            Self::Reauthorize => "Re-authorize",
            Self::ChooseAnotherDestination => "Choose another destination",
            Self::Refresh => "Refresh the location",
            Self::ReviewReceipt => "Review the receipt",
            Self::CopyDiagnostics => "Copy diagnostics",
        }
    }
}

/// One resolved item in a receipt.
///
/// Construct through [`ReceiptItem::from_evidence`] or
/// [`TransferReceipt::from_manifest`]; both normalize the status from the
/// observed evidence, so the item can never claim a stronger verification than
/// the provider actually supports.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReceiptItem {
    relative_path: String,
    is_dir: bool,
    status: ReceiptStatus,
    verification: VerificationLevel,
    cause: Option<FailureCause>,
}

impl ReceiptItem {
    /// Normalizes observed evidence into a receipt item.
    ///
    /// Returns `None` for a `Pending` item, which has no outcome yet. A failed
    /// item without a cause is recorded as [`FailureCause::Unknown`]; a
    /// non-failed item never carries a cause.
    pub fn from_evidence(
        relative_path: impl Into<String>,
        is_dir: bool,
        status: CopyItemStatus,
        verification: VerificationLevel,
        capability: HashCapability,
        cause: Option<FailureCause>,
    ) -> Option<Self> {
        let status = ReceiptStatus::classify(status, verification, capability)?;
        Some(Self {
            relative_path: relative_path.into(),
            is_dir,
            status,
            verification,
            cause: if status.is_failed() {
                Some(cause.unwrap_or(FailureCause::Unknown))
            } else {
                None
            },
        })
    }

    /// Destination-relative, slash-separated path inside a selected root.
    pub fn relative_path(&self) -> &str {
        &self.relative_path
    }

    pub fn is_dir(&self) -> bool {
        self.is_dir
    }

    pub fn status(&self) -> ReceiptStatus {
        self.status
    }

    /// Strongest destination evidence observed for this item.
    pub fn verification(&self) -> VerificationLevel {
        self.verification
    }

    /// Set only for a failed item.
    pub fn cause(&self) -> Option<FailureCause> {
        self.cause
    }

    /// One plain-language sentence for this item.
    ///
    /// The wording never claims more than the observed level: presence-only is
    /// not size, size is not content, and a skipped item is not verified.
    pub fn explanation(&self, capability: HashCapability) -> &'static str {
        if self.is_dir {
            return match self.status {
                ReceiptStatus::Failed => self.cause.unwrap_or(FailureCause::Unknown).explanation(),
                ReceiptStatus::SkippedSameName => {
                    "Skipped: the directory already existed at the destination and was left \
                     untouched."
                }
                _ => {
                    "The directory exists at the destination; directories have no content to \
                      verify."
                }
            };
        }
        match self.status {
            ReceiptStatus::CopiedUnverified => match self.verification {
                VerificationLevel::Presence => {
                    "Copied, but only presence was confirmed; size and content are unverified."
                }
                _ => {
                    "Copied, but the destination was not checked; size and content are unverified."
                }
            },
            ReceiptStatus::VerifiedSize => match capability {
                HashCapability::Sha256 => {
                    "Copied and verified by size; no SHA-256 hash was available for this item."
                }
                HashCapability::Md5Only => {
                    "Copied and verified by size. The provider's hash is MD5, which Olyvo does \
                     not show as a verification level."
                }
                HashCapability::Unavailable => {
                    "Copied and verified by size. This provider does not provide SHA-256, so \
                     content was not checked."
                }
            },
            ReceiptStatus::VerifiedSha256 => {
                "Copied and verified by a matching SHA-256 content hash."
            }
            ReceiptStatus::SkippedSameName => {
                "Skipped: a destination object with the same name already existed and was left \
                 untouched."
            }
            ReceiptStatus::Failed => self.cause.unwrap_or(FailureCause::Unknown).explanation(),
        }
    }

    /// True when this item's status, verification level and cause obey the
    /// receipt honesty rules for `capability`.
    pub fn is_consistent(&self, capability: HashCapability) -> bool {
        let observed = match self.status {
            ReceiptStatus::CopiedUnverified
            | ReceiptStatus::VerifiedSize
            | ReceiptStatus::VerifiedSha256 => CopyItemStatus::Copied,
            ReceiptStatus::SkippedSameName => CopyItemStatus::Skipped,
            ReceiptStatus::Failed => CopyItemStatus::Failed,
        };
        ReceiptStatus::classify(observed, self.verification, capability) == Some(self.status)
            && self.status.is_failed() == self.cause.is_some()
    }
}

/// Counts across a receipt, also used as the "preserved state" part of the
/// error template.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ReceiptSummary {
    pub copied_unverified: usize,
    pub verified_size: usize,
    pub verified_sha256: usize,
    pub skipped: usize,
    pub failed: usize,
    /// Items that never started; they are neither failures nor artifacts.
    pub not_started: usize,
}

impl ReceiptSummary {
    pub fn verified(&self) -> usize {
        self.verified_size + self.verified_sha256
    }

    /// Objects this run wrote (verified or not).
    pub fn written(&self) -> usize {
        self.copied_unverified + self.verified()
    }

    /// Items with a receipt outcome.
    pub fn resolved(&self) -> usize {
        self.written() + self.skipped + self.failed
    }

    pub fn total(&self) -> usize {
        self.resolved() + self.not_started
    }

    /// True when every item has an outcome and none failed. This says nothing
    /// about verification strength.
    pub fn is_complete(&self) -> bool {
        self.failed == 0 && self.not_started == 0
    }
}

/// Objects this run wrote that remain at the destination.
///
/// Only confirmed writes are listed. A failed item's destination state is
/// unknown and is never claimed as an artifact; it appears in
/// [`TransferReceipt::failed_items`] instead. Non-empty artifacts on a run
/// that is not completed are partial results: preserved state, never
/// completion.
#[derive(Debug, Clone, Copy)]
pub struct PartialArtifacts<'a> {
    items: &'a [ReceiptItem],
}

impl<'a> PartialArtifacts<'a> {
    /// Every confirmed write, files and directories.
    pub fn items(&self) -> impl Iterator<Item = &'a ReceiptItem> + '_ {
        self.items.iter().filter(|item| item.status().is_written())
    }

    pub fn files(&self) -> impl Iterator<Item = &'a ReceiptItem> + '_ {
        self.items().filter(|item| !item.is_dir())
    }

    pub fn directories(&self) -> impl Iterator<Item = &'a ReceiptItem> + '_ {
        self.items().filter(|item| item.is_dir())
    }

    /// Files whose size and content were not confirmed.
    pub fn unverified_files(&self) -> impl Iterator<Item = &'a ReceiptItem> + '_ {
        self.files()
            .filter(|item| item.status() == ReceiptStatus::CopiedUnverified)
    }

    pub fn file_count(&self) -> usize {
        self.files().count()
    }

    pub fn directory_count(&self) -> usize {
        self.directories().count()
    }

    pub fn is_empty(&self) -> bool {
        self.items().next().is_none()
    }
}

/// The object an error template refers to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ErrorObject {
    /// The whole run.
    Run {
        source: CloudPath,
        destination: CloudPath,
    },
    /// One item inside the run.
    Item { relative_path: String },
}

/// The single error template: object, cause, preserved state and next step.
///
/// Every field is data, not a rendered sentence, so a surface can localize it.
/// [`FailureCause::explanation`] supplies the cause text,
/// [`ReceiptSummary`] supplies the preserved-state counts and
/// [`NextStep::action_label`] supplies the actions.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ErrorTemplate {
    pub object: ErrorObject,
    pub cause: FailureCause,
    /// What is safe: verified, copied-unverified, skipped and not-started
    /// counts. Never claims an unverified item was verified.
    pub preserved: ReceiptSummary,
    pub next_step: NextStep,
    pub secondary_step: NextStep,
}

/// Honest, capability-aware receipt for one copy run.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TransferReceipt {
    run_id: String,
    source: CloudPath,
    destination: CloudPath,
    state: ReceiptState,
    hash_capability: HashCapability,
    items: Vec<ReceiptItem>,
    not_started: Vec<String>,
}

impl TransferReceipt {
    /// Builds a receipt from a per-file manifest without changing it.
    ///
    /// `failure_causes` maps destination-relative paths to typed causes (the
    /// caller owns the backend error classification); a failed item without an
    /// entry becomes [`FailureCause::Unknown`]. Pending items are moved to
    /// [`Self::not_started`] and never become receipt outcomes.
    ///
    /// A run may not claim completion while any item is failed or unstarted;
    /// that is rejected with [`DomainError::InvalidTransition`].
    pub fn from_manifest(
        run_id: impl Into<String>,
        state: ReceiptState,
        manifest: &TransferManifest,
        capability: HashCapability,
        failure_causes: &HashMap<String, FailureCause>,
    ) -> Result<Self, DomainError> {
        let mut items = Vec::with_capacity(manifest.files.len() + manifest.empty_directories.len());
        let mut not_started = Vec::new();

        for file in &manifest.files {
            if file.status == CopyItemStatus::Pending {
                not_started.push(file.relative_path.clone());
                continue;
            }
            if let Some(item) = ReceiptItem::from_evidence(
                file.relative_path.clone(),
                false,
                file.status,
                file.verification,
                capability,
                failure_causes.get(&file.relative_path).copied(),
            ) {
                items.push(item);
            }
        }
        for directory in &manifest.empty_directories {
            if directory.status == CopyItemStatus::Pending {
                not_started.push(directory.relative_path.clone());
                continue;
            }
            if let Some(item) = ReceiptItem::from_evidence(
                directory.relative_path.clone(),
                true,
                directory.status,
                directory.verification,
                capability,
                failure_causes.get(&directory.relative_path).copied(),
            ) {
                items.push(item);
            }
        }

        let receipt = Self {
            run_id: run_id.into(),
            source: manifest.source.clone(),
            destination: manifest.destination.clone(),
            state,
            hash_capability: capability,
            items,
            not_started,
        };
        if receipt.state.is_completed() && !receipt.summary().is_complete() {
            return Err(DomainError::InvalidTransition);
        }
        Ok(receipt)
    }

    pub fn run_id(&self) -> &str {
        &self.run_id
    }

    pub fn source(&self) -> &CloudPath {
        &self.source
    }

    pub fn destination(&self) -> &CloudPath {
        &self.destination
    }

    pub fn state(&self) -> ReceiptState {
        self.state
    }

    pub fn hash_capability(&self) -> HashCapability {
        self.hash_capability
    }

    /// Resolved items only, in manifest order: files first, then directories.
    pub fn items(&self) -> &[ReceiptItem] {
        &self.items
    }

    /// Paths that never started, in manifest order.
    pub fn not_started(&self) -> &[String] {
        &self.not_started
    }

    pub fn failed_items(&self) -> impl Iterator<Item = &ReceiptItem> + '_ {
        self.items.iter().filter(|item| item.status().is_failed())
    }

    pub fn skipped_items(&self) -> impl Iterator<Item = &ReceiptItem> + '_ {
        self.items
            .iter()
            .filter(|item| item.status() == ReceiptStatus::SkippedSameName)
    }

    pub fn summary(&self) -> ReceiptSummary {
        let mut summary = ReceiptSummary {
            not_started: self.not_started.len(),
            ..ReceiptSummary::default()
        };
        for item in &self.items {
            match item.status() {
                ReceiptStatus::CopiedUnverified => summary.copied_unverified += 1,
                ReceiptStatus::VerifiedSize => summary.verified_size += 1,
                ReceiptStatus::VerifiedSha256 => summary.verified_sha256 += 1,
                ReceiptStatus::SkippedSameName => summary.skipped += 1,
                ReceiptStatus::Failed => summary.failed += 1,
            }
        }
        summary
    }

    /// True only for a completed run whose every item has an outcome and none
    /// failed. Completion is not verification: call [`Self::summary`] to see
    /// how much was actually verified.
    pub fn is_complete(&self) -> bool {
        self.state.is_completed() && self.summary().is_complete()
    }

    /// Objects this run wrote that remain at the destination.
    pub fn partial_artifacts(&self) -> PartialArtifacts<'_> {
        PartialArtifacts { items: &self.items }
    }

    /// Why the provider could not confirm more than it did, in plain language.
    pub fn capability_explanation(&self) -> &'static str {
        self.hash_capability.explanation()
    }

    /// True when every item still obeys the receipt honesty rules.
    ///
    /// Receipts built through this module always satisfy it; the check exists
    /// for surfaces that received a receipt from across a boundary.
    pub fn is_consistent(&self) -> bool {
        self.items
            .iter()
            .all(|item| item.is_consistent(self.hash_capability))
            && (!self.state.is_completed() || self.summary().is_complete())
    }

    /// The single error template for this run, when there is an error to show.
    ///
    /// `None` for a completed run without failed items and for a cancelled run
    /// without failed items (cancellation is reported through the state and
    /// partial artifacts, not an error cause).
    pub fn error_template(&self) -> Option<ErrorTemplate> {
        if let Some(cause) = self.dominant_failure_cause() {
            return Some(self.run_template(cause));
        }
        if self.state == ReceiptState::Failed {
            // A run can fail without an item-level cause (for example, the
            // journal rejected the terminal event). Never hide it.
            return Some(self.run_template(FailureCause::Unknown));
        }
        None
    }

    /// The error template for one failed item, when that item failed.
    pub fn item_error_template(&self, relative_path: &str) -> Option<ErrorTemplate> {
        let item = self
            .items
            .iter()
            .find(|item| item.relative_path() == relative_path)?;
        if !item.status().is_failed() {
            return None;
        }
        let cause = item.cause().unwrap_or(FailureCause::Unknown);
        Some(ErrorTemplate {
            object: ErrorObject::Item {
                relative_path: item.relative_path().to_owned(),
            },
            cause,
            preserved: self.summary(),
            next_step: cause.primary_next_step(),
            secondary_step: cause.secondary_next_step(),
        })
    }

    /// Most frequent failure cause; ties keep the earlier
    /// [`FailureCause::ALL`] entry. Deterministic across runs.
    fn dominant_failure_cause(&self) -> Option<FailureCause> {
        let mut counts: HashMap<FailureCause, usize> = HashMap::new();
        for item in self.failed_items() {
            *counts
                .entry(item.cause().unwrap_or(FailureCause::Unknown))
                .or_default() += 1;
        }
        let mut best: Option<(FailureCause, usize)> = None;
        for cause in FailureCause::ALL {
            let count = counts.get(&cause).copied().unwrap_or(0);
            if count == 0 {
                continue;
            }
            if best.is_none_or(|(_, best_count)| count > best_count) {
                best = Some((cause, count));
            }
        }
        best.map(|(cause, _)| cause)
    }

    fn run_template(&self, cause: FailureCause) -> ErrorTemplate {
        ErrorTemplate {
            object: ErrorObject::Run {
                source: self.source.clone(),
                destination: self.destination.clone(),
            },
            cause,
            preserved: self.summary(),
            next_step: cause.primary_next_step(),
            secondary_step: cause.secondary_next_step(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{
        ErrorObject, FailureCause, HashCapability, NextStep, ReceiptItem, ReceiptState,
        ReceiptStatus, ReceiptSummary, TransferReceipt,
    };
    use crate::{
        CloudPath, CopyItemStatus, CopyPreviewItem, CopyRecordState, DomainError,
        TransferDirectory, TransferFile, TransferManifest, TransferState, VerificationLevel,
    };
    use std::collections::HashMap;

    fn manifest_with(
        files: Vec<TransferFile>,
        directories: Vec<TransferDirectory>,
    ) -> TransferManifest {
        TransferManifest::new(
            CloudPath::parse("drive:Projects").unwrap(),
            CloudPath::parse("backup:Projects").unwrap(),
            vec![CopyPreviewItem {
                name: "docs".to_owned(),
                is_dir: true,
                bytes: None,
            }],
            files,
            directories,
        )
        .unwrap()
    }

    fn file(
        relative_path: &str,
        status: CopyItemStatus,
        verification: VerificationLevel,
    ) -> TransferFile {
        TransferFile {
            relative_path: relative_path.to_owned(),
            bytes: Some(5),
            status,
            verification,
        }
    }

    fn receipt_for(
        state: ReceiptState,
        files: Vec<TransferFile>,
        directories: Vec<TransferDirectory>,
        capability: HashCapability,
        causes: &[(&str, FailureCause)],
    ) -> TransferReceipt {
        let causes: HashMap<String, FailureCause> = causes
            .iter()
            .map(|(path, cause)| ((*path).to_owned(), *cause))
            .collect();
        TransferReceipt::from_manifest(
            "run-1",
            state,
            &manifest_with(files, directories),
            capability,
            &causes,
        )
        .unwrap()
    }

    #[test]
    fn receipt_labels_match_the_fixed_vocabulary() {
        assert_eq!(ReceiptStatus::CopiedUnverified.token(), "copied_unverified");
        assert_eq!(
            ReceiptStatus::CopiedUnverified.label(),
            "copied — unverified"
        );
        assert_eq!(ReceiptStatus::VerifiedSize.token(), "verified_size");
        assert_eq!(ReceiptStatus::VerifiedSize.label(), "verified — size");
        assert_eq!(ReceiptStatus::VerifiedSha256.token(), "verified_sha256");
        assert_eq!(ReceiptStatus::VerifiedSha256.label(), "verified — SHA-256");
        assert_eq!(ReceiptStatus::SkippedSameName.token(), "skipped_same_name");
        assert_eq!(
            ReceiptStatus::SkippedSameName.label(),
            "skipped — same name"
        );
        assert_eq!(ReceiptStatus::Failed.token(), "failed");
        assert_eq!(ReceiptStatus::Failed.label(), "failed");
        assert!(ReceiptStatus::VerifiedSize.is_verified());
        assert!(ReceiptStatus::VerifiedSha256.is_verified());
        assert!(!ReceiptStatus::CopiedUnverified.is_verified());
        assert!(!ReceiptStatus::SkippedSameName.is_verified());
        assert!(!ReceiptStatus::Failed.is_verified());
        assert!(ReceiptStatus::CopiedUnverified.is_written());
        assert!(!ReceiptStatus::SkippedSameName.is_written());
        assert!(!ReceiptStatus::Failed.is_written());
    }

    #[test]
    fn presence_is_never_reported_as_size_or_hash() {
        for capability in [
            HashCapability::Unavailable,
            HashCapability::Md5Only,
            HashCapability::Sha256,
        ] {
            assert_eq!(
                ReceiptStatus::classify(
                    CopyItemStatus::Copied,
                    VerificationLevel::Presence,
                    capability
                ),
                Some(ReceiptStatus::CopiedUnverified),
                "{capability:?}"
            );
            assert_eq!(
                ReceiptStatus::classify(
                    CopyItemStatus::Copied,
                    VerificationLevel::None,
                    capability
                ),
                Some(ReceiptStatus::CopiedUnverified),
                "{capability:?}"
            );
        }
        let item = ReceiptItem::from_evidence(
            "docs/a.txt",
            false,
            CopyItemStatus::Copied,
            VerificationLevel::Presence,
            HashCapability::Sha256,
            None,
        )
        .unwrap();
        assert_eq!(item.status(), ReceiptStatus::CopiedUnverified);
        let explanation = item.explanation(HashCapability::Sha256);
        assert!(explanation.contains("only presence"), "{explanation}");
        assert!(!explanation.contains("verified by size"), "{explanation}");

        // A copied item that was never re-checked must not claim presence.
        let unchecked = ReceiptItem::from_evidence(
            "docs/b.txt",
            false,
            CopyItemStatus::Copied,
            VerificationLevel::None,
            HashCapability::Sha256,
            None,
        )
        .unwrap();
        assert_eq!(unchecked.status(), ReceiptStatus::CopiedUnverified);
        assert!(
            unchecked
                .explanation(HashCapability::Sha256)
                .contains("was not checked")
        );
    }

    #[test]
    fn hash_level_requires_a_sha256_capability() {
        assert_eq!(
            ReceiptStatus::classify(
                CopyItemStatus::Copied,
                VerificationLevel::Hash,
                HashCapability::Sha256
            ),
            Some(ReceiptStatus::VerifiedSha256)
        );
        // MD5 is a capability flag only, and a hash-less provider cannot
        // support a SHA-256 receipt. Both downgrade honestly to size, because
        // the engine checks size before it hashes.
        assert_eq!(
            ReceiptStatus::classify(
                CopyItemStatus::Copied,
                VerificationLevel::Hash,
                HashCapability::Md5Only
            ),
            Some(ReceiptStatus::VerifiedSize)
        );
        assert_eq!(
            ReceiptStatus::classify(
                CopyItemStatus::Copied,
                VerificationLevel::Hash,
                HashCapability::Unavailable
            ),
            Some(ReceiptStatus::VerifiedSize)
        );

        let md5 = ReceiptItem::from_evidence(
            "docs/a.txt",
            false,
            CopyItemStatus::Copied,
            VerificationLevel::Hash,
            HashCapability::Md5Only,
            None,
        )
        .unwrap();
        assert_eq!(md5.status(), ReceiptStatus::VerifiedSize);
        assert_ne!(md5.status(), ReceiptStatus::VerifiedSha256);
        let explanation = md5.explanation(HashCapability::Md5Only);
        assert!(explanation.contains("MD5"), "{explanation}");
        assert!(explanation.contains("verified by size"), "{explanation}");
    }

    #[test]
    fn size_evidence_maps_to_verified_size_only() {
        assert_eq!(
            ReceiptStatus::classify(
                CopyItemStatus::Copied,
                VerificationLevel::Size,
                HashCapability::Sha256
            ),
            Some(ReceiptStatus::VerifiedSize)
        );
        assert_eq!(
            ReceiptStatus::classify(
                CopyItemStatus::Copied,
                VerificationLevel::None,
                HashCapability::Sha256
            ),
            Some(ReceiptStatus::CopiedUnverified)
        );
        assert_eq!(
            HashCapability::Unavailable.explanation(),
            "This provider does not provide a hash; copies are verified by size only."
        );
        assert_eq!(
            HashCapability::Md5Only.explanation(),
            "This provider provides only MD5, which Olyvo does not show as a verification level; \
             copies are verified by size only."
        );
        assert_eq!(
            HashCapability::Sha256.strongest_verification(),
            VerificationLevel::Hash
        );
        assert_eq!(
            HashCapability::Unavailable.strongest_verification(),
            VerificationLevel::Size
        );
    }

    #[test]
    fn skipped_items_are_same_name_conflicts_not_verification() {
        for capability in [HashCapability::Sha256, HashCapability::Unavailable] {
            for verification in [
                VerificationLevel::None,
                VerificationLevel::Presence,
                VerificationLevel::Size,
                VerificationLevel::Hash,
            ] {
                assert_eq!(
                    ReceiptStatus::classify(CopyItemStatus::Skipped, verification, capability),
                    Some(ReceiptStatus::SkippedSameName)
                );
            }
        }
        let item = ReceiptItem::from_evidence(
            "docs/b.txt",
            false,
            CopyItemStatus::Skipped,
            VerificationLevel::Size,
            HashCapability::Sha256,
            Some(FailureCause::Auth),
        )
        .unwrap();
        assert_eq!(item.status(), ReceiptStatus::SkippedSameName);
        assert!(!item.status().is_verified());
        assert_eq!(item.cause(), None, "a skip is not a failure");
        assert!(
            item.explanation(HashCapability::Sha256)
                .contains("left untouched")
        );
    }

    #[test]
    fn pending_items_have_no_receipt_outcome() {
        for verification in [
            VerificationLevel::None,
            VerificationLevel::Presence,
            VerificationLevel::Size,
            VerificationLevel::Hash,
        ] {
            assert_eq!(
                ReceiptStatus::classify(
                    CopyItemStatus::Pending,
                    verification,
                    HashCapability::Sha256
                ),
                None
            );
        }
        let receipt = receipt_for(
            ReceiptState::Cancelled,
            vec![
                file(
                    "docs/a.txt",
                    CopyItemStatus::Copied,
                    VerificationLevel::Size,
                ),
                file(
                    "docs/b.txt",
                    CopyItemStatus::Pending,
                    VerificationLevel::None,
                ),
            ],
            Vec::new(),
            HashCapability::Unavailable,
            &[],
        );
        assert_eq!(receipt.items().len(), 1);
        assert_eq!(receipt.not_started(), ["docs/b.txt".to_owned()]);
        assert_eq!(receipt.summary().not_started, 1);
        assert!(!receipt.is_complete());
        assert!(receipt.partial_artifacts().files().count() == 1);
    }

    #[test]
    fn receipt_separates_outcomes_skips_failures_and_not_started() {
        let receipt = receipt_for(
            ReceiptState::Failed,
            vec![
                file(
                    "docs/a.txt",
                    CopyItemStatus::Copied,
                    VerificationLevel::Size,
                ),
                file(
                    "docs/b.txt",
                    CopyItemStatus::Copied,
                    VerificationLevel::Hash,
                ),
                file(
                    "docs/c.txt",
                    CopyItemStatus::Skipped,
                    VerificationLevel::Size,
                ),
                file(
                    "docs/d.txt",
                    CopyItemStatus::Failed,
                    VerificationLevel::Presence,
                ),
                file(
                    "docs/e.txt",
                    CopyItemStatus::Pending,
                    VerificationLevel::None,
                ),
            ],
            vec![TransferDirectory {
                relative_path: "docs/empty".to_owned(),
                status: CopyItemStatus::Copied,
                verification: VerificationLevel::Presence,
            }],
            HashCapability::Sha256,
            &[("docs/d.txt", FailureCause::Network)],
        );
        assert_eq!(receipt.state(), ReceiptState::Failed);
        assert_eq!(receipt.items().len(), 5);
        assert_eq!(receipt.not_started(), ["docs/e.txt".to_owned()]);
        assert_eq!(
            receipt.summary(),
            ReceiptSummary {
                copied_unverified: 1,
                verified_size: 1,
                verified_sha256: 1,
                skipped: 1,
                failed: 1,
                not_started: 1,
            }
        );
        assert_eq!(receipt.summary().written(), 3);
        assert_eq!(receipt.summary().verified(), 2);
        assert_eq!(receipt.summary().resolved(), 5);
        assert_eq!(receipt.summary().total(), 6);
        let failed: Vec<_> = receipt.failed_items().collect();
        assert_eq!(failed.len(), 1);
        assert_eq!(failed[0].relative_path(), "docs/d.txt");
        assert_eq!(failed[0].cause(), Some(FailureCause::Network));
        assert_eq!(
            receipt
                .skipped_items()
                .map(|item| item.relative_path())
                .collect::<Vec<_>>(),
            vec!["docs/c.txt"]
        );
        // The created directory is written but has no content to verify.
        let directory = receipt.items().iter().find(|item| item.is_dir()).unwrap();
        assert_eq!(directory.status(), ReceiptStatus::CopiedUnverified);
        assert!(
            directory
                .explanation(HashCapability::Sha256)
                .contains("directory")
        );
        assert!(receipt.is_consistent());
    }

    #[test]
    fn failed_items_default_to_unknown_and_never_borrow_other_causes() {
        let receipt = receipt_for(
            ReceiptState::Failed,
            vec![
                file(
                    "docs/a.txt",
                    CopyItemStatus::Failed,
                    VerificationLevel::None,
                ),
                file(
                    "docs/b.txt",
                    CopyItemStatus::Copied,
                    VerificationLevel::None,
                ),
            ],
            Vec::new(),
            HashCapability::Unavailable,
            // A cause for a copied item must be ignored: only failures carry one.
            &[
                ("docs/a.txt", FailureCause::Auth),
                ("docs/b.txt", FailureCause::Quota),
            ],
        );
        assert_eq!(receipt.items()[0].cause(), Some(FailureCause::Auth));
        assert_eq!(receipt.items()[1].cause(), None);
        assert_eq!(receipt.items()[1].status(), ReceiptStatus::CopiedUnverified);

        let unknown = receipt_for(
            ReceiptState::Failed,
            vec![file(
                "docs/a.txt",
                CopyItemStatus::Failed,
                VerificationLevel::None,
            )],
            Vec::new(),
            HashCapability::Unavailable,
            &[],
        );
        assert_eq!(unknown.items()[0].cause(), Some(FailureCause::Unknown));
        assert_eq!(
            unknown.items()[0].explanation(HashCapability::Unavailable),
            FailureCause::Unknown.explanation()
        );
    }

    #[test]
    fn completion_is_rejected_while_items_are_failed_or_unstarted() {
        let manifest = manifest_with(
            vec![
                file(
                    "docs/a.txt",
                    CopyItemStatus::Copied,
                    VerificationLevel::Size,
                ),
                file(
                    "docs/b.txt",
                    CopyItemStatus::Pending,
                    VerificationLevel::None,
                ),
            ],
            Vec::new(),
        );
        assert_eq!(
            TransferReceipt::from_manifest(
                "run-1",
                ReceiptState::Completed,
                &manifest,
                HashCapability::Sha256,
                &HashMap::new(),
            )
            .unwrap_err(),
            DomainError::InvalidTransition
        );

        let failed = manifest_with(
            vec![file(
                "docs/a.txt",
                CopyItemStatus::Failed,
                VerificationLevel::None,
            )],
            Vec::new(),
        );
        assert_eq!(
            TransferReceipt::from_manifest(
                "run-1",
                ReceiptState::Completed,
                &failed,
                HashCapability::Sha256,
                &HashMap::new(),
            )
            .unwrap_err(),
            DomainError::InvalidTransition
        );

        // The same evidence is reported honestly under a non-completed state.
        let receipt = TransferReceipt::from_manifest(
            "run-1",
            ReceiptState::Failed,
            &failed,
            HashCapability::Sha256,
            &HashMap::new(),
        )
        .unwrap();
        assert_eq!(receipt.state(), ReceiptState::Failed);
        assert!(!receipt.is_complete());
    }

    #[test]
    fn completion_does_not_imply_verification() {
        let receipt = receipt_for(
            ReceiptState::Completed,
            vec![file(
                "docs/a.txt",
                CopyItemStatus::Copied,
                VerificationLevel::None,
            )],
            Vec::new(),
            HashCapability::Unavailable,
            &[],
        );
        assert!(receipt.is_complete());
        assert_eq!(receipt.summary().verified(), 0);
        assert_eq!(receipt.summary().written(), 1);
        assert_eq!(receipt.items()[0].status(), ReceiptStatus::CopiedUnverified);
        assert!(receipt.error_template().is_none());
    }

    #[test]
    fn partial_artifacts_list_only_confirmed_writes() {
        let receipt = receipt_for(
            ReceiptState::Cancelled,
            vec![
                file(
                    "docs/a.txt",
                    CopyItemStatus::Copied,
                    VerificationLevel::Size,
                ),
                file(
                    "docs/b.txt",
                    CopyItemStatus::Copied,
                    VerificationLevel::None,
                ),
                file(
                    "docs/c.txt",
                    CopyItemStatus::Skipped,
                    VerificationLevel::Size,
                ),
                file(
                    "docs/d.txt",
                    CopyItemStatus::Failed,
                    VerificationLevel::None,
                ),
                file(
                    "docs/e.txt",
                    CopyItemStatus::Pending,
                    VerificationLevel::None,
                ),
            ],
            vec![
                TransferDirectory {
                    relative_path: "docs/empty".to_owned(),
                    status: CopyItemStatus::Copied,
                    verification: VerificationLevel::Presence,
                },
                TransferDirectory {
                    relative_path: "docs/empty-skipped".to_owned(),
                    status: CopyItemStatus::Skipped,
                    verification: VerificationLevel::None,
                },
            ],
            HashCapability::Unavailable,
            &[],
        );
        let artifacts = receipt.partial_artifacts();
        assert!(!artifacts.is_empty());
        assert_eq!(artifacts.file_count(), 2);
        assert_eq!(artifacts.directory_count(), 1);
        let files: Vec<_> = artifacts.files().map(|item| item.relative_path()).collect();
        assert_eq!(files, vec!["docs/a.txt", "docs/b.txt"]);
        assert_eq!(
            artifacts
                .unverified_files()
                .map(|item| item.relative_path())
                .collect::<Vec<_>>(),
            vec!["docs/b.txt"]
        );
        // Skipped and failed items are not artifacts of this run.
        assert!(!files.contains(&"docs/c.txt"));
        assert!(!files.contains(&"docs/d.txt"));
        assert!(
            !artifacts
                .directories()
                .any(|item| item.relative_path() == "docs/empty-skipped")
        );
        assert!(!receipt.is_complete());
    }

    #[test]
    fn error_template_carries_object_cause_preserved_state_and_next_step() {
        let receipt = receipt_for(
            ReceiptState::Failed,
            vec![
                file(
                    "docs/a.txt",
                    CopyItemStatus::Failed,
                    VerificationLevel::None,
                ),
                file(
                    "docs/b.txt",
                    CopyItemStatus::Failed,
                    VerificationLevel::None,
                ),
                file(
                    "docs/c.txt",
                    CopyItemStatus::Failed,
                    VerificationLevel::None,
                ),
                file(
                    "docs/d.txt",
                    CopyItemStatus::Copied,
                    VerificationLevel::Size,
                ),
            ],
            Vec::new(),
            HashCapability::Sha256,
            &[
                ("docs/a.txt", FailureCause::Auth),
                ("docs/b.txt", FailureCause::Network),
                ("docs/c.txt", FailureCause::Network),
            ],
        );
        let template = receipt.error_template().unwrap();
        assert_eq!(
            template.object,
            ErrorObject::Run {
                source: CloudPath::parse("drive:Projects").unwrap(),
                destination: CloudPath::parse("backup:Projects").unwrap(),
            }
        );
        // Network is the most frequent cause even though auth is listed first.
        assert_eq!(template.cause, FailureCause::Network);
        assert_eq!(template.preserved, receipt.summary());
        assert_eq!(template.preserved.verified(), 1);
        assert_eq!(template.preserved.failed, 3);
        assert_eq!(template.next_step, NextStep::RetryUnfinished);
        assert_eq!(template.secondary_step, NextStep::CopyDiagnostics);
        assert_eq!(template.next_step.action_label(), "Retry unfinished items");

        assert_eq!(
            FailureCause::Auth.primary_next_step(),
            NextStep::Reauthorize
        );
        assert_eq!(
            FailureCause::Quota.primary_next_step(),
            NextStep::ChooseAnotherDestination
        );
        assert_eq!(
            FailureCause::NotFound.primary_next_step(),
            NextStep::Refresh
        );
        for cause in [
            FailureCause::DestinationConflict,
            FailureCause::Verification,
        ] {
            assert_eq!(
                cause.primary_next_step(),
                NextStep::ChooseAnotherDestination
            );
            assert_eq!(cause.secondary_next_step(), NextStep::ReviewReceipt);
        }

        let item = receipt.item_error_template("docs/a.txt").unwrap();
        assert_eq!(
            item.object,
            ErrorObject::Item {
                relative_path: "docs/a.txt".to_owned()
            }
        );
        assert_eq!(item.cause, FailureCause::Auth);
        assert_eq!(item.next_step, NextStep::Reauthorize);
        assert_eq!(item.preserved, receipt.summary());
        assert!(receipt.item_error_template("docs/d.txt").is_none());
        assert!(receipt.item_error_template("docs/missing.txt").is_none());
    }

    #[test]
    fn error_template_exists_only_when_there_is_an_error() {
        let completed = receipt_for(
            ReceiptState::Completed,
            vec![file(
                "docs/a.txt",
                CopyItemStatus::Copied,
                VerificationLevel::Size,
            )],
            Vec::new(),
            HashCapability::Unavailable,
            &[],
        );
        assert!(completed.error_template().is_none());

        let cancelled = receipt_for(
            ReceiptState::Cancelled,
            vec![file(
                "docs/a.txt",
                CopyItemStatus::Pending,
                VerificationLevel::None,
            )],
            Vec::new(),
            HashCapability::Unavailable,
            &[],
        );
        assert!(cancelled.error_template().is_none());

        // A failed run without item-level causes still produces a template.
        let empty = TransferManifest::new(
            CloudPath::parse("drive:Projects").unwrap(),
            CloudPath::parse("backup:Projects").unwrap(),
            Vec::new(),
            Vec::new(),
            Vec::new(),
        )
        .unwrap();
        let failed = TransferReceipt::from_manifest(
            "run-1",
            ReceiptState::Failed,
            &empty,
            HashCapability::Unavailable,
            &HashMap::new(),
        )
        .unwrap();
        let template = failed.error_template().unwrap();
        assert_eq!(template.cause, FailureCause::Unknown);
        assert_eq!(template.preserved.total(), 0);
    }

    #[test]
    fn receipt_state_maps_both_state_machines_honestly() {
        assert_eq!(
            ReceiptState::from_transfer_state(TransferState::Running),
            ReceiptState::InProgress
        );
        assert_eq!(
            ReceiptState::from_transfer_state(TransferState::Verifying),
            ReceiptState::InProgress
        );
        assert_eq!(
            ReceiptState::from_transfer_state(TransferState::Completed),
            ReceiptState::Completed
        );
        assert_eq!(
            ReceiptState::from_record_state(CopyRecordState::Interrupted),
            ReceiptState::Interrupted
        );
        assert_eq!(
            ReceiptState::from_record_state(CopyRecordState::Cancelled),
            ReceiptState::Cancelled
        );
        assert_eq!(ReceiptState::InProgress.token(), "in_progress");
        assert_eq!(ReceiptState::Interrupted.token(), "interrupted");
        assert!(!ReceiptState::Interrupted.is_completed());
        assert!(ReceiptState::Completed.is_completed());
    }

    #[test]
    fn receipt_property_sweep_keeps_items_honest_and_counts_consistent() {
        let statuses = [
            CopyItemStatus::Pending,
            CopyItemStatus::Copied,
            CopyItemStatus::Skipped,
            CopyItemStatus::Failed,
        ];
        let levels = [
            VerificationLevel::None,
            VerificationLevel::Presence,
            VerificationLevel::Size,
            VerificationLevel::Hash,
        ];
        let capabilities = [
            HashCapability::Unavailable,
            HashCapability::Md5Only,
            HashCapability::Sha256,
        ];

        for status in statuses {
            for verification in levels {
                for capability in capabilities {
                    let files = vec![file("docs/a.txt", status, verification)];
                    let state =
                        if status == CopyItemStatus::Pending || status == CopyItemStatus::Failed {
                            ReceiptState::Failed
                        } else {
                            ReceiptState::Completed
                        };
                    let receipt = receipt_for(state, files, Vec::new(), capability, &[]);

                    // Completion is only accepted when no item is unresolved.
                    if state.is_completed()
                        && (status == CopyItemStatus::Pending || status == CopyItemStatus::Failed)
                    {
                        panic!("completion accepted for {status:?}");
                    }
                    assert!(receipt.is_consistent(), "{status:?} {verification:?}");
                    assert_eq!(receipt.summary().total(), 1);
                    assert_eq!(receipt.items().len() + receipt.not_started().len(), 1);

                    match ReceiptStatus::classify(status, verification, capability) {
                        None => {
                            assert_eq!(receipt.items().len(), 0);
                            assert_eq!(receipt.not_started(), ["docs/a.txt".to_owned()]);
                            assert_eq!(receipt.summary().not_started, 1);
                        }
                        Some(expected) => {
                            assert_eq!(receipt.not_started().len(), 0);
                            let item = &receipt.items()[0];
                            assert_eq!(item.status(), expected);
                            assert_eq!(item.verification(), verification);
                            assert!(item.is_consistent(capability));
                            assert_eq!(
                                item.status().is_verified(),
                                matches!(
                                    expected,
                                    ReceiptStatus::VerifiedSize | ReceiptStatus::VerifiedSha256
                                )
                            );
                            // A SHA-256 claim is impossible without the capability.
                            if expected == ReceiptStatus::VerifiedSha256 {
                                assert!(capability.supports_sha256());
                            }
                            // Status never outruns the observed verification level.
                            match expected {
                                ReceiptStatus::CopiedUnverified => assert!(
                                    matches!(
                                        verification,
                                        VerificationLevel::None | VerificationLevel::Presence
                                    ),
                                    "{status:?} {verification:?} {capability:?}"
                                ),
                                ReceiptStatus::VerifiedSize => assert!(
                                    matches!(
                                        verification,
                                        VerificationLevel::Size | VerificationLevel::Hash
                                    ),
                                    "{status:?} {verification:?} {capability:?}"
                                ),
                                ReceiptStatus::VerifiedSha256 => {
                                    assert_eq!(verification, VerificationLevel::Hash);
                                    assert!(capability.supports_sha256());
                                }
                                _ => {}
                            }
                        }
                    }

                    // Every failed item has a cause; no other item does.
                    for item in receipt.items() {
                        assert_eq!(item.status().is_failed(), item.cause().is_some());
                    }
                    // Error template presence follows failed evidence.
                    assert_eq!(
                        receipt.error_template().is_some(),
                        status == CopyItemStatus::Failed || state == ReceiptState::Failed
                    );
                    // Partial artifacts are exactly the confirmed writes.
                    let written = receipt
                        .items()
                        .iter()
                        .filter(|item| item.status().is_written())
                        .count();
                    assert_eq!(receipt.partial_artifacts().items().count(), written);
                    assert_eq!(
                        receipt.partial_artifacts().is_empty(),
                        written == 0,
                        "{status:?} {verification:?} {capability:?}"
                    );
                }
            }
        }
    }
}
