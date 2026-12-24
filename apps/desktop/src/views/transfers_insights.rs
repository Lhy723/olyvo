//! Pure cumulative folding for the `TransfersView` summary bar (Task V9-3B).
//!
//! The bar answers "what did all of this add up to" without touching anything:
//! [`fold_transfer_insights`] reads only the session snapshots and journal
//! records the view already holds in memory, so rendering the summary performs
//! no journal read, no catalog query and no backend call.
//!
//! Two accounting rules keep the numbers honest:
//! 1. A run is counted once. A live run appears both as a session snapshot and
//!    as its journal record, and the live snapshot is the fresher evidence.
//! 2. A folder root is never counted as a file. The journal declares the roots
//!    the user picked, so a folder root stands for an unknown number of files
//!    and only its per-file checkpoints are tallied.

use crate::services::transfer_service::TaskSnapshot;
use olyvo_domain::{CopyItemStatus, CopyRecord};

/// Cumulative tallies folded from evidence the view already holds.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct TransferInsights {
    /// Distinct runs known in memory; a run is counted once even when both the
    /// live session snapshots and the journal know it.
    pub(crate) runs: usize,
    /// Objects the recorded evidence reports as written.
    pub(crate) confirmed_files: usize,
    /// Objects the destination already had (`--ignore-existing` never overwrites).
    pub(crate) skipped_same_name: usize,
    /// Objects that failed or never started.
    pub(crate) pending_or_failed: usize,
}

impl TransferInsights {
    /// `云间传输累计运行 N 次 · 已确认文件 X · 跳过同名 Y`, i.e. the line without
    /// the problem count that the bar turns into a button. The label states its
    /// scope: upload/download rows (in-memory session or durable audit history)
    /// are excluded from these totals and are never presented as journal evidence.
    pub(crate) fn headline_label(&self) -> String {
        format!(
            "仅云间传输累计运行 {} 次 · 已确认文件 {} · 跳过同名 {}（不含上传/下载）",
            self.runs, self.confirmed_files, self.skipped_same_name
        )
    }

    /// `云间传输待处理/失败 Z`: the count clicking the bar narrows the
    /// timeline to. Scoped to transfers/journal for the same reason.
    pub(crate) fn problems_label(&self) -> String {
        format!("云间传输待处理/失败 {}", self.pending_or_failed)
    }

    /// Full one-line summary: the bar renders [`Self::headline_label`] plus a
    /// button carrying [`Self::problems_label`], and the tooltip spells out both.
    pub(crate) fn summary_label(&self) -> String {
        format!("{} · {}", self.headline_label(), self.problems_label())
    }

    /// True when at least one recorded object still needs attention.
    pub(crate) fn has_unfinished_items(&self) -> bool {
        self.pending_or_failed > 0
    }
}

/// Per-run file tallies, with folder roots never counted as files.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
struct RunTally {
    confirmed: usize,
    skipped: usize,
    unfinished: usize,
}

impl RunTally {
    fn push(&mut self, status: CopyItemStatus) {
        match status {
            CopyItemStatus::Copied => self.confirmed += 1,
            CopyItemStatus::Skipped => self.skipped += 1,
            CopyItemStatus::Failed | CopyItemStatus::Pending => self.unfinished += 1,
        }
    }
}

/// File tallies for one durable journal record.
///
/// The journal's `started` event declares the roots the user picked, so a folder
/// root is one entry standing for an unknown number of files. Counting roots as
/// items would report a whole copied folder as a single confirmed file, so a
/// record whose roots are folders is tallied from its per-file checkpoints and
/// the root entries themselves are skipped. Files the journal never checkpointed
/// stay uncounted instead of being invented as pending: absence of evidence is
/// not a claim about the destination.
fn journal_record_tally(record: &CopyRecord) -> RunTally {
    let mut tally = RunTally::default();
    if record.item_checkpoints.is_empty() {
        for item in record.items.iter().filter(|item| !item.is_dir) {
            tally.push(item.status);
        }
        return tally;
    }
    for checkpoint in &record.item_checkpoints {
        // An empty folder root is checkpointed as a directory, so it must not be
        // counted as one more file on top of the files the same record logged.
        let is_folder_root = record
            .items
            .iter()
            .any(|item| item.is_dir && item.name == checkpoint.relative_path);
        if !is_folder_root {
            tally.push(checkpoint.status);
        }
    }
    tally
}

/// File tallies for one live session snapshot.
///
/// The snapshot counts planned items (files plus explicitly empty folders) and
/// never the folder roots the user picked, so nothing here can double count a
/// folder root.
fn session_task_tally(task: &TaskSnapshot) -> RunTally {
    RunTally {
        confirmed: task.copied,
        skipped: task.skipped,
        unfinished: task.failed.saturating_add(task.pending),
    }
}

/// Folds every run the view already holds into one cumulative summary.
///
/// Live session snapshots win over the journal record of the same run id: a run
/// that is running or just finished appears in both, and adding both would
/// report the same objects twice. The fold reads only the slices passed in, so
/// re-rendering the bar performs no I/O.
pub(crate) fn fold_transfer_insights(
    tasks: &[TaskSnapshot],
    records: &[CopyRecord],
) -> TransferInsights {
    let mut insights = TransferInsights::default();
    let mut seen_run_ids = std::collections::HashSet::with_capacity(tasks.len() + records.len());
    let add = |tally: RunTally, insights: &mut TransferInsights| {
        insights.runs += 1;
        insights.confirmed_files += tally.confirmed;
        insights.skipped_same_name += tally.skipped;
        insights.pending_or_failed += tally.unfinished;
    };
    for task in tasks {
        if seen_run_ids.insert(task.run_id.as_str()) {
            add(session_task_tally(task), &mut insights);
        }
    }
    for record in records {
        if seen_run_ids.insert(record.id.as_str()) {
            add(journal_record_tally(record), &mut insights);
        }
    }
    insights
}
