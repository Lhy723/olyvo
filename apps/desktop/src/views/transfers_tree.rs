//! Pure folder-tree reconstruction for per-file transfer evidence.
//!
//! A transfer shows a layered folder tree only when the evidence the view
//! already holds describes files inside folders: live session items from the
//! transfer service, terminal receipt items, or durable journal checkpoints.
//! Nothing here reads the journal, the catalog or the network, and an implied
//! parent folder is structural evidence from a real path — never an invented
//! file or a fabricated child.
//!
//! Expansion is view state keyed by `(owner, path)`: toggling a nested folder
//! only reveals its direct children, and the key stays stable across live
//! polls because it uses the task id or journal record id, not a row index.

use crate::services::transfer_service::{TaskItemSnapshot, TaskSnapshot, TaskState};
use olyvo_domain::{
    CopyItemStatus, CopyRecord, CopyRecordState, HashCapability, ReceiptState, ReceiptStatus,
    VerificationLevel,
};
use std::collections::{BTreeMap, HashMap, HashSet};

/// What the evidence actually says about one path's kind.
///
/// Journal `ItemFinished` checkpoints carry no `is_dir`, so a nested path that
/// is neither a declared root file nor structurally a parent folder stays
/// [`Self::Unknown`] instead of being guessed as a file (empty directories are
/// checkpointed too).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) enum TreeEntryKind {
    File,
    Directory,
    #[default]
    Unknown,
}

/// One honest per-item outcome shown in the folder tree.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum TreeItemState {
    Pending,
    CopiedUnverified,
    VerifiedSize,
    VerifiedSha256,
    SkippedSameName,
    Failed,
}

impl TreeItemState {
    /// Maps fixed receipt vocabulary directly.
    pub(crate) fn from_receipt_status(status: ReceiptStatus) -> Self {
        match status {
            ReceiptStatus::CopiedUnverified => Self::CopiedUnverified,
            ReceiptStatus::VerifiedSize => Self::VerifiedSize,
            ReceiptStatus::VerifiedSha256 => Self::VerifiedSha256,
            ReceiptStatus::SkippedSameName => Self::SkippedSameName,
            ReceiptStatus::Failed => Self::Failed,
        }
    }

    /// Maps a raw copy status conservatively.
    ///
    /// Live item events and journal checkpoints carry no backend capability
    /// evidence, so a hash-level observation is never promoted beyond size
    /// verification — the same rule the receipt and task rows already use.
    pub(crate) fn from_copy_status(
        status: CopyItemStatus,
        verification: VerificationLevel,
    ) -> Self {
        if status == CopyItemStatus::Pending {
            return Self::Pending;
        }
        match ReceiptStatus::classify(status, verification, HashCapability::Unavailable) {
            Some(status) => Self::from_receipt_status(status),
            None => Self::Pending,
        }
    }

    pub(crate) fn label(self) -> &'static str {
        match self {
            Self::Pending => "待处理",
            Self::CopiedUnverified => "已复制（未校验）",
            Self::VerifiedSize => "已校验大小",
            Self::VerifiedSha256 => "已校验内容哈希",
            Self::SkippedSameName => "跳过同名",
            Self::Failed => "失败",
        }
    }

    /// Folder-specific wording: a directory has no content to verify.
    pub(crate) fn dir_label(self) -> &'static str {
        match self {
            Self::Pending => "待处理",
            Self::CopiedUnverified | Self::VerifiedSize | Self::VerifiedSha256 => "已创建",
            Self::SkippedSameName => "已存在同名",
            Self::Failed => "失败",
        }
    }

    /// Neutral wording when the journal cannot tell a file from an empty folder.
    pub(crate) fn unknown_label(self) -> &'static str {
        match self {
            Self::Pending => "待处理",
            Self::Failed => "失败",
            Self::CopiedUnverified
            | Self::VerifiedSize
            | Self::VerifiedSha256
            | Self::SkippedSameName => "已确认存在",
        }
    }
}

/// One per-item observation supplied by a live task, receipt or journal.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct TreeEvidenceItem {
    pub(crate) relative_path: String,
    pub(crate) kind: TreeEntryKind,
    pub(crate) state: TreeItemState,
}

/// Honest aggregate over the entries below one tree node.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct TreeSummary {
    /// Known file entries only; unknown-kind journal entries are never counted.
    pub(crate) files: usize,
    pub(crate) dirs: usize,
    pub(crate) unknown: usize,
    pub(crate) verified: usize,
    pub(crate) copied_unverified: usize,
    pub(crate) skipped: usize,
    pub(crate) failed: usize,
    pub(crate) pending: usize,
    pub(crate) unknown_confirmed: usize,
}

impl TreeSummary {
    fn record(&mut self, kind: TreeEntryKind, state: TreeItemState) {
        match kind {
            TreeEntryKind::File => {
                self.files += 1;
                match state {
                    TreeItemState::Pending => self.pending += 1,
                    TreeItemState::CopiedUnverified => self.copied_unverified += 1,
                    TreeItemState::VerifiedSize | TreeItemState::VerifiedSha256 => {
                        self.verified += 1
                    }
                    TreeItemState::SkippedSameName => self.skipped += 1,
                    TreeItemState::Failed => self.failed += 1,
                }
            }
            TreeEntryKind::Unknown => {
                self.unknown += 1;
                match state {
                    TreeItemState::Pending => self.pending += 1,
                    TreeItemState::Failed => self.failed += 1,
                    TreeItemState::CopiedUnverified
                    | TreeItemState::VerifiedSize
                    | TreeItemState::VerifiedSha256
                    | TreeItemState::SkippedSameName => self.unknown_confirmed += 1,
                }
            }
            TreeEntryKind::Directory => {}
        }
    }

    fn add_child(&mut self, child: &Self, child_kind: TreeEntryKind) {
        self.files += child.files;
        self.unknown += child.unknown;
        self.verified += child.verified;
        self.copied_unverified += child.copied_unverified;
        self.skipped += child.skipped;
        self.failed += child.failed;
        self.pending += child.pending;
        self.unknown_confirmed += child.unknown_confirmed;
        self.dirs += child.dirs + usize::from(child_kind == TreeEntryKind::Directory);
    }

    /// Compact Chinese count line for a folder row or the tree header.
    pub(crate) fn label(&self) -> String {
        if self.files == 0 && self.dirs == 0 && self.unknown == 0 {
            return "空文件夹".to_owned();
        }
        let mut parts = Vec::new();
        if self.files > 0 {
            parts.push(format!("{} 个文件", self.files));
        }
        if self.dirs > 0 {
            parts.push(format!("{} 个子文件夹", self.dirs));
        }
        if self.unknown > 0 {
            parts.push(format!("{} 个未分类条目", self.unknown));
        }
        if self.verified > 0 {
            parts.push(format!("已校验 {}", self.verified));
        }
        if self.copied_unverified > 0 {
            parts.push(format!("已复制未校验 {}", self.copied_unverified));
        }
        if self.skipped > 0 {
            parts.push(format!("跳过 {}", self.skipped));
        }
        if self.unknown_confirmed > 0 {
            parts.push(format!("已确认存在 {}", self.unknown_confirmed));
        }
        if self.failed > 0 {
            parts.push(format!("失败 {}", self.failed));
        }
        if self.pending > 0 {
            parts.push(format!("待处理 {}", self.pending));
        }
        parts.join(" · ")
    }
}

/// One folder, file or unknown-kind node in a reconstructed transfer tree.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct TreeNode {
    pub(crate) name: String,
    pub(crate) path: String,
    pub(crate) kind: TreeEntryKind,
    /// Direct evidence for this exact path; `None` for a folder implied only
    /// by deeper file paths.
    pub(crate) state: Option<TreeItemState>,
    pub(crate) children: Vec<TreeNode>,
    pub(crate) summary: TreeSummary,
}

impl TreeNode {
    /// True when this folder has direct children that can be expanded.
    pub(crate) fn is_expandable(&self) -> bool {
        self.kind == TreeEntryKind::Directory && !self.children.is_empty()
    }

    /// Label matching the node's known kind; unknown path-only entries use
    /// neutral wording instead of file-only claims.
    pub(crate) fn status_label(&self) -> Option<&'static str> {
        let state = self.state?;
        Some(match self.kind {
            TreeEntryKind::Directory => state.dir_label(),
            TreeEntryKind::File => state.label(),
            TreeEntryKind::Unknown => state.unknown_label(),
        })
    }
}

/// Reconstructed folder tree for one transfer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct TransferTree {
    pub(crate) roots: Vec<TreeNode>,
    pub(crate) summary: TreeSummary,
}

#[derive(Default)]
struct NodeBuilder {
    name: String,
    path: String,
    kind: TreeEntryKind,
    state: Option<TreeItemState>,
    children: BTreeMap<String, NodeBuilder>,
}

fn merge_kind(
    existing: TreeEntryKind,
    incoming: TreeEntryKind,
    has_children: bool,
) -> TreeEntryKind {
    if has_children {
        return TreeEntryKind::Directory;
    }
    match (existing, incoming) {
        (_, TreeEntryKind::Directory) => TreeEntryKind::Directory,
        (TreeEntryKind::Directory, _) => TreeEntryKind::Directory,
        (_, TreeEntryKind::File) => TreeEntryKind::File,
        (TreeEntryKind::File, _) => TreeEntryKind::File,
        _ => TreeEntryKind::Unknown,
    }
}

fn insert_segments(
    children: &mut BTreeMap<String, NodeBuilder>,
    segments: &[&str],
    prefix: &str,
    kind: TreeEntryKind,
    state: TreeItemState,
) {
    let Some((first, rest)) = segments.split_first() else {
        return;
    };
    let path = if prefix.is_empty() {
        (*first).to_owned()
    } else {
        format!("{prefix}/{first}")
    };
    let node = children
        .entry((*first).to_owned())
        .or_insert_with(|| NodeBuilder {
            name: (*first).to_owned(),
            path: path.clone(),
            kind: if rest.is_empty() {
                kind
            } else {
                TreeEntryKind::Directory
            },
            state: None,
            children: BTreeMap::new(),
        });
    if rest.is_empty() {
        node.kind = merge_kind(node.kind, kind, !node.children.is_empty());
        // A terminal/verified observation wins over an earlier pending one;
        // a late pending duplicate never erases known evidence.
        match (node.state, state) {
            (Some(existing), TreeItemState::Pending) if existing != TreeItemState::Pending => {}
            _ => node.state = Some(state),
        }
    } else {
        node.kind = TreeEntryKind::Directory;
        insert_segments(&mut node.children, rest, &path, kind, state);
    }
}

fn kind_rank(kind: TreeEntryKind) -> u8 {
    match kind {
        TreeEntryKind::Directory => 0,
        TreeEntryKind::File => 1,
        TreeEntryKind::Unknown => 2,
    }
}

fn sort_nodes(nodes: &mut [TreeNode]) {
    nodes.sort_by(|a, b| {
        kind_rank(a.kind)
            .cmp(&kind_rank(b.kind))
            .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
            .then_with(|| a.name.cmp(&b.name))
    });
}

fn build_node(builder: NodeBuilder) -> TreeNode {
    let mut children: Vec<TreeNode> = builder.children.into_values().map(build_node).collect();
    sort_nodes(&mut children);
    let kind = if children.is_empty() {
        builder.kind
    } else {
        TreeEntryKind::Directory
    };
    let mut summary = TreeSummary::default();
    if kind == TreeEntryKind::Directory {
        for child in &children {
            summary.add_child(&child.summary, child.kind);
        }
    } else {
        summary.record(kind, builder.state.unwrap_or(TreeItemState::Pending));
    }
    TreeNode {
        name: builder.name,
        path: builder.path,
        kind,
        state: builder.state,
        children,
        summary,
    }
}

fn tree_has_nested_directory(node: &TreeNode) -> bool {
    (node.kind == TreeEntryKind::Directory && !node.children.is_empty())
        || node.children.iter().any(tree_has_nested_directory)
}

/// Builds a layered folder tree from real per-item evidence.
///
/// Returns `None` when there is no folder structure to explore: empty
/// evidence, a single top-level file root, or a lone folder root without any
/// child evidence. A tree is never invented for a non-folder transfer.
pub(crate) fn build_transfer_tree(evidence: &[TreeEvidenceItem]) -> Option<TransferTree> {
    let mut root: BTreeMap<String, NodeBuilder> = BTreeMap::new();
    for item in evidence {
        if item.relative_path.trim().is_empty() {
            continue;
        }
        let segments: Vec<&str> = item
            .relative_path
            .split('/')
            .filter(|segment| !segment.is_empty())
            .collect();
        if segments.is_empty() {
            continue;
        }
        insert_segments(&mut root, &segments, "", item.kind, item.state);
    }
    let mut roots: Vec<TreeNode> = root.into_values().map(build_node).collect();
    sort_nodes(&mut roots);
    if roots.is_empty() || !roots.iter().any(tree_has_nested_directory) {
        return None;
    }
    let mut summary = TreeSummary::default();
    for node in &roots {
        summary.add_child(&node.summary, node.kind);
    }
    Some(TransferTree { roots, summary })
}

/// Tree for one session task from live item snapshots plus its terminal receipt.
///
/// Live items carry planned/observed paths (pending until an item event
/// resolves them) and a receipt overlays capability-aware verification. A task
/// with neither yields `None`.
pub(crate) fn session_task_tree(
    task: &TaskSnapshot,
    live_items: &[TaskItemSnapshot],
) -> Option<TransferTree> {
    let mut evidence: Vec<TreeEvidenceItem> = Vec::new();
    for item in live_items {
        evidence.push(TreeEvidenceItem {
            relative_path: item.relative_path.clone(),
            kind: if item.is_dir {
                TreeEntryKind::Directory
            } else {
                TreeEntryKind::File
            },
            state: TreeItemState::from_copy_status(item.status, VerificationLevel::None),
        });
    }
    if let Some(receipt) = task.receipt() {
        for item in receipt.items() {
            evidence.push(TreeEvidenceItem {
                relative_path: item.relative_path().to_owned(),
                kind: if item.is_dir() {
                    TreeEntryKind::Directory
                } else {
                    TreeEntryKind::File
                },
                state: TreeItemState::from_receipt_status(item.status()),
            });
        }
        for path in receipt.not_started() {
            let kind =
                if let Some(live) = live_items.iter().find(|item| item.relative_path == *path) {
                    if live.is_dir {
                        TreeEntryKind::Directory
                    } else {
                        TreeEntryKind::File
                    }
                } else if let Some(root) = task.roots.iter().find(|root| root.name == *path) {
                    if root.is_dir {
                        TreeEntryKind::Directory
                    } else {
                        TreeEntryKind::File
                    }
                } else {
                    TreeEntryKind::Unknown
                };
            evidence.push(TreeEvidenceItem {
                relative_path: path.clone(),
                kind,
                state: TreeItemState::Pending,
            });
        }
    }
    build_transfer_tree(&evidence)
}

/// Tree for one durable journal record from its checkpoints and root items.
///
/// Folder roots are represented by their checkpointed descendants and are
/// never turned into fake files; a folder root with no checkpoints has no
/// per-file evidence, so it cannot produce a tree on its own. Journal
/// checkpoints carry no `is_dir`, so a nested path that is neither a known
/// root file nor an ancestor of another checkpoint stays
/// [`TreeEntryKind::Unknown`] instead of being guessed as a file.
pub(crate) fn journal_record_tree(record: &CopyRecord) -> Option<TransferTree> {
    let root_kind = |path: &str| {
        record
            .items
            .iter()
            .find(|item| item.name == path)
            .map(|item| {
                if item.is_dir {
                    TreeEntryKind::Directory
                } else {
                    TreeEntryKind::File
                }
            })
    };
    let mut evidence: Vec<TreeEvidenceItem> = Vec::new();
    for checkpoint in &record.item_checkpoints {
        let prefix = format!("{}/", checkpoint.relative_path);
        let kind = if let Some(kind) = root_kind(&checkpoint.relative_path) {
            kind
        } else if record
            .item_checkpoints
            .iter()
            .any(|other| other.relative_path.starts_with(&prefix))
        {
            TreeEntryKind::Directory
        } else {
            TreeEntryKind::Unknown
        };
        evidence.push(TreeEvidenceItem {
            relative_path: checkpoint.relative_path.clone(),
            kind,
            state: TreeItemState::from_copy_status(checkpoint.status, checkpoint.verification),
        });
    }
    for item in &record.items {
        let has_checkpoint = record
            .item_checkpoints
            .iter()
            .any(|checkpoint| checkpoint.relative_path == item.name);
        let has_children = record.item_checkpoints.iter().any(|checkpoint| {
            checkpoint
                .relative_path
                .starts_with(&format!("{}/", item.name))
        });
        if has_checkpoint || (item.is_dir && has_children) {
            continue;
        }
        evidence.push(TreeEvidenceItem {
            relative_path: item.name.clone(),
            kind: if item.is_dir {
                TreeEntryKind::Directory
            } else {
                TreeEntryKind::File
            },
            state: TreeItemState::from_copy_status(item.status, VerificationLevel::None),
        });
    }
    build_transfer_tree(&evidence)
}

const FNV_OFFSET: u64 = 0xcbf2_9ce4_8422_2325;
const FNV_PRIME: u64 = 0x0000_0100_0000_01b3;

fn fnv_u8(mut hash: u64, value: u8) -> u64 {
    hash ^= u64::from(value);
    hash.wrapping_mul(FNV_PRIME)
}

fn fnv_u64(mut hash: u64, value: u64) -> u64 {
    for byte in value.to_le_bytes() {
        hash = fnv_u8(hash, byte);
    }
    hash
}

fn fnv_str(mut hash: u64, value: &str) -> u64 {
    hash = fnv_u64(hash, value.len() as u64);
    for byte in value.as_bytes() {
        hash = fnv_u8(hash, *byte);
    }
    hash
}

fn copy_status_tag(status: CopyItemStatus) -> u8 {
    match status {
        CopyItemStatus::Copied => 1,
        CopyItemStatus::Skipped => 2,
        CopyItemStatus::Failed => 3,
        CopyItemStatus::Pending => 4,
    }
}

fn verification_tag(level: VerificationLevel) -> u8 {
    match level {
        VerificationLevel::None => 1,
        VerificationLevel::Presence => 2,
        VerificationLevel::Size => 3,
        VerificationLevel::Hash => 4,
    }
}

fn record_state_tag(state: CopyRecordState) -> u8 {
    match state {
        CopyRecordState::Interrupted => 1,
        CopyRecordState::Completed => 2,
        CopyRecordState::Failed => 3,
        CopyRecordState::Cancelled => 4,
    }
}

fn task_state_tag(state: TaskState) -> u8 {
    match state {
        TaskState::Queued => 1,
        TaskState::Running => 2,
        TaskState::Completed => 3,
        TaskState::Failed => 4,
        TaskState::Cancelled => 5,
    }
}

fn receipt_state_tag(state: ReceiptState) -> u8 {
    match state {
        ReceiptState::InProgress => 1,
        ReceiptState::Completed => 2,
        ReceiptState::Failed => 3,
        ReceiptState::Cancelled => 4,
        ReceiptState::Interrupted => 5,
    }
}

/// Cheap signature covering every input of [`session_task_tree`].
///
/// `items_generation` comes from the service's versioned item snapshot, so an
/// unchanged task hashes in O(roots) without walking or cloning its items.
/// A receipt overlay is created only when the run turns terminal, when the
/// worker also bumps the generation; its presence/state/lengths are hashed as
/// an extra guard for synthetic snapshots.
pub(crate) fn session_tree_signature(
    task: &TaskSnapshot,
    items_generation: Option<u64>,
    live_items: &[TaskItemSnapshot],
) -> u64 {
    let mut hash = fnv_u64(FNV_OFFSET, items_generation.unwrap_or(u64::MAX));
    hash = fnv_u64(hash, live_items.len() as u64);
    if items_generation.is_none() {
        for item in live_items {
            hash = fnv_str(hash, &item.relative_path);
            hash = fnv_u8(hash, u8::from(item.is_dir));
            hash = fnv_u8(hash, copy_status_tag(item.status));
        }
    }
    hash = fnv_u8(hash, task_state_tag(task.state));
    hash = fnv_u64(hash, task.roots.len() as u64);
    for root in &task.roots {
        hash = fnv_str(hash, &root.name);
        hash = fnv_u8(hash, u8::from(root.is_dir));
    }
    match task.receipt() {
        Some(receipt) => {
            hash = fnv_u8(hash, 1);
            hash = fnv_u8(hash, receipt_state_tag(receipt.state()));
            hash = fnv_u64(hash, receipt.items().len() as u64);
            hash = fnv_u64(hash, receipt.not_started().len() as u64);
        }
        None => {
            hash = fnv_u8(hash, 0);
        }
    }
    hash
}

/// Cheap signature covering every input of [`journal_record_tree`].
///
/// Hashing is allocation-free and linear in the journaled items/checkpoints,
/// so unchanged records reuse the cached tree instead of rebuilding and
/// sorting it on every render, filter change or expand/collapse click.
pub(crate) fn journal_tree_signature(record: &CopyRecord) -> u64 {
    let mut hash = fnv_str(FNV_OFFSET, &record.id);
    hash = fnv_u8(hash, record_state_tag(record.state));
    hash = fnv_u64(hash, record.items.len() as u64);
    for item in &record.items {
        hash = fnv_str(hash, &item.name);
        hash = fnv_u8(hash, u8::from(item.is_dir));
        hash = fnv_u8(hash, copy_status_tag(item.status));
    }
    hash = fnv_u64(hash, record.item_checkpoints.len() as u64);
    for checkpoint in &record.item_checkpoints {
        hash = fnv_str(hash, &checkpoint.relative_path);
        hash = fnv_u8(hash, copy_status_tag(checkpoint.status));
        hash = fnv_u8(hash, verification_tag(checkpoint.verification));
    }
    hash
}

struct CachedTree {
    signature: u64,
    tree: Option<TransferTree>,
}

/// Per-owner memoization for built trees, keyed by an evidence signature.
///
/// The cache stores the whole tree including collapsed subtrees; expansion
/// still flattens freshly from the cached tree, so toggling a folder never
/// rebuilds it. `None` results are cached too, so non-folder rows never repeat
/// the evidence extraction on every render.
#[derive(Default)]
pub(crate) struct TreeCache {
    entries: HashMap<String, CachedTree>,
}

impl TreeCache {
    pub(crate) fn get_or_build(
        &mut self,
        owner: &str,
        signature: u64,
        build: impl FnOnce() -> Option<TransferTree>,
    ) -> Option<&TransferTree> {
        let needs_build = self
            .entries
            .get(owner)
            .is_none_or(|cached| cached.signature != signature);
        if needs_build {
            let tree = build();
            self.entries
                .insert(owner.to_owned(), CachedTree { signature, tree });
        }
        self.entries
            .get(owner)
            .and_then(|cached| cached.tree.as_ref())
    }

    pub(crate) fn retain(&mut self, keep: impl Fn(&str) -> bool) {
        self.entries.retain(|owner, _| keep(owner));
    }

    #[cfg(test)]
    pub(crate) fn len(&self) -> usize {
        self.entries.len()
    }
}

/// Stable expansion key for one folder node across live polls.
pub(crate) fn tree_node_key(owner: &str, path: &str) -> String {
    format!("{owner}|{path}")
}

/// Whether `path` under `owner` is currently expanded.
pub(crate) fn is_tree_node_expanded(expanded: &HashSet<String>, owner: &str, path: &str) -> bool {
    expanded.contains(&tree_node_key(owner, path))
}

/// Toggles one folder node independently and returns its new expanded state.
pub(crate) fn toggle_tree_node(expanded: &mut HashSet<String>, owner: &str, path: &str) -> bool {
    let key = tree_node_key(owner, path);
    if expanded.remove(&key) {
        false
    } else {
        expanded.insert(key);
        true
    }
}

/// One visible row after applying the current expansion set.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct VisibleTreeRow<'a> {
    pub(crate) node: &'a TreeNode,
    pub(crate) depth: usize,
    pub(crate) expanded: bool,
}

/// Flattens the tree to the rows currently visible, one layer at a time.
///
/// A collapsed folder contributes only its own row; expanding it reveals its
/// direct children, and each child folder's own expansion is evaluated
/// independently.
pub(crate) fn visible_tree_rows<'a>(
    tree: &'a TransferTree,
    expanded: &HashSet<String>,
    owner: &str,
) -> Vec<VisibleTreeRow<'a>> {
    let mut rows = Vec::new();
    for root in &tree.roots {
        push_visible(root, 0, expanded, owner, &mut rows);
    }
    rows
}

fn push_visible<'a>(
    node: &'a TreeNode,
    depth: usize,
    expanded: &HashSet<String>,
    owner: &str,
    rows: &mut Vec<VisibleTreeRow<'a>>,
) {
    let is_expanded = node.is_expandable() && is_tree_node_expanded(expanded, owner, &node.path);
    rows.push(VisibleTreeRow {
        node,
        depth,
        expanded: is_expanded,
    });
    if is_expanded {
        for child in &node.children {
            push_visible(child, depth + 1, expanded, owner, rows);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{
        TreeEntryKind, TreeEvidenceItem, TreeItemState, TreeSummary, build_transfer_tree,
        is_tree_node_expanded, journal_record_tree, session_task_tree, toggle_tree_node,
        tree_node_key, visible_tree_rows,
    };
    use crate::services::transfer_service::{
        TaskItemSnapshot, TaskSnapshot, TaskState, TransferCapabilities,
    };
    use olyvo_domain::{
        CloudPath, CopyItemStatus, CopyPreviewItem, FailureCause, HashCapability, JournalEvent,
        ReceiptState, TransferFile, TransferManifest, TransferReceipt, TransferState,
        VerificationLevel, fold_journal,
    };
    use std::collections::HashSet;

    fn evidence(path: &str, kind: TreeEntryKind, state: TreeItemState) -> TreeEvidenceItem {
        TreeEvidenceItem {
            relative_path: path.to_owned(),
            kind,
            state,
        }
    }

    fn find<'a>(nodes: &'a [super::TreeNode], path: &str) -> Option<&'a super::TreeNode> {
        for node in nodes {
            if node.path == path {
                return Some(node);
            }
            if let Some(found) = find(&node.children, path) {
                return Some(found);
            }
        }
        None
    }

    fn task_with_receipt(
        receipt: Option<TransferReceipt>,
        roots: Vec<CopyPreviewItem>,
    ) -> TaskSnapshot {
        TaskSnapshot {
            id: 9,
            run_id: "run-tree".to_owned(),
            source: CloudPath::parse("drive:Projects").unwrap(),
            destination: CloudPath::parse("backup:Projects").unwrap(),
            state: TaskState::Failed,
            queue_position: None,
            phase: None,
            files_total: 3,
            dirs_total: 0,
            copied: 1,
            skipped: 0,
            failed: 1,
            pending: 1,
            bytes_total: None,
            bytes_copied: None,
            progress: None,
            current_item: None,
            cancelling: false,
            elapsed_secs: 2,
            started: std::time::Instant::now(),
            issues: Vec::new(),
            journal_error: None,
            checkpoint_failures: 0,
            verification: VerificationLevel::None,
            capabilities: TransferCapabilities::default(),
            bandwidth_limit: crate::infra::settings::TransferBandwidthLimit::Unlimited,
            roots,
            receipt,
            cancel_reap_ms: None,
        }
    }

    fn folder_record(
        id: &str,
        root: &str,
        checkpoints: &[(&str, CopyItemStatus, VerificationLevel)],
        finish: Option<TransferState>,
    ) -> olyvo_domain::CopyRecord {
        let source = CloudPath::parse("drive:").unwrap();
        let destination = CloudPath::parse("backup:").unwrap();
        let roots = vec![(root.to_owned(), true)];
        let mut events = vec![JournalEvent::started(
            id,
            1_700_000_000,
            &source,
            &destination,
            &roots,
        )];
        for (index, (path, status, verification)) in checkpoints.iter().enumerate() {
            events.push(JournalEvent::ItemFinished {
                id: id.to_owned(),
                at: 1_700_000_010 + index as u64,
                path: (*path).to_owned(),
                status: *status,
                verification: *verification,
            });
        }
        if let Some(state) = finish {
            let items = roots
                .iter()
                .map(|(name, is_dir)| olyvo_domain::CopyJobItem {
                    name: name.clone(),
                    is_dir: *is_dir,
                    status: CopyItemStatus::Copied,
                })
                .collect::<Vec<_>>();
            events.push(JournalEvent::finished(
                id,
                1_700_000_100,
                state,
                &items,
                Vec::new(),
            ));
        }
        fold_journal(events).remove(0)
    }

    #[test]
    fn builds_nested_tree_with_directories_first_and_honest_counts() {
        let tree = build_transfer_tree(&[
            evidence("folder/b.txt", TreeEntryKind::File, TreeItemState::Pending),
            evidence(
                "folder/a.txt",
                TreeEntryKind::File,
                TreeItemState::VerifiedSize,
            ),
            evidence(
                "folder/sub/c.txt",
                TreeEntryKind::File,
                TreeItemState::Failed,
            ),
            evidence(
                "folder/sub/d.txt",
                TreeEntryKind::File,
                TreeItemState::SkippedSameName,
            ),
            evidence(
                "folder/sub/deep/e.txt",
                TreeEntryKind::File,
                TreeItemState::CopiedUnverified,
            ),
        ])
        .expect("nested files produce a tree");

        assert_eq!(tree.roots.len(), 1);
        let folder = &tree.roots[0];
        assert_eq!(folder.path, "folder");
        assert_eq!(folder.kind, TreeEntryKind::Directory);
        assert_eq!(
            folder
                .children
                .iter()
                .map(|child| child.name.as_str())
                .collect::<Vec<_>>(),
            vec!["sub", "a.txt", "b.txt"],
            "directories sort before files, then by name"
        );
        let summary = folder.summary;
        assert_eq!(summary.files, 5);
        assert_eq!(summary.dirs, 2);
        assert_eq!(summary.verified, 1);
        assert_eq!(summary.copied_unverified, 1);
        assert_eq!(summary.skipped, 1);
        assert_eq!(summary.failed, 1);
        assert_eq!(summary.pending, 1);

        let sub = find(&tree.roots, "folder/sub").unwrap();
        assert_eq!(
            sub.children
                .iter()
                .map(|child| child.name.as_str())
                .collect::<Vec<_>>(),
            vec!["deep", "c.txt", "d.txt"]
        );
        assert_eq!(sub.summary.files, 3);
        let deep = find(&tree.roots, "folder/sub/deep").unwrap();
        assert_eq!(deep.summary.files, 1);
        assert_eq!(deep.summary.copied_unverified, 1);
        assert_eq!(
            folder.summary.label(),
            "5 个文件 · 2 个子文件夹 · 已校验 1 · 已复制未校验 1 · 跳过 1 · 失败 1 · 待处理 1"
        );
    }

    #[test]
    fn non_folder_or_incomplete_evidence_never_invents_a_tree() {
        assert!(build_transfer_tree(&[]).is_none());
        assert!(
            build_transfer_tree(&[evidence(
                "report.pdf",
                TreeEntryKind::File,
                TreeItemState::VerifiedSize
            )])
            .is_none(),
            "a single file root has no folder layers"
        );
        assert!(
            build_transfer_tree(&[evidence(
                "only-folder",
                TreeEntryKind::Directory,
                TreeItemState::Pending
            )])
            .is_none(),
            "a folder root without any per-file evidence cannot be expanded"
        );
    }

    #[test]
    fn conservative_hash_mapping_never_claims_sha256_without_capability() {
        assert_eq!(
            TreeItemState::from_copy_status(CopyItemStatus::Copied, VerificationLevel::Hash),
            TreeItemState::VerifiedSize
        );
        assert_eq!(
            TreeItemState::from_copy_status(CopyItemStatus::Copied, VerificationLevel::Presence),
            TreeItemState::CopiedUnverified
        );
        assert_eq!(
            TreeItemState::from_copy_status(CopyItemStatus::Pending, VerificationLevel::None),
            TreeItemState::Pending
        );
        assert_eq!(
            TreeItemState::from_copy_status(CopyItemStatus::Skipped, VerificationLevel::None),
            TreeItemState::SkippedSameName
        );
    }

    #[test]
    fn journal_checkpoints_build_a_tree_without_counting_the_folder_root() {
        let record = folder_record(
            "run-folder",
            "Projects",
            &[
                (
                    "Projects/sub/a.txt",
                    CopyItemStatus::Copied,
                    VerificationLevel::Size,
                ),
                (
                    "Projects/b.txt",
                    CopyItemStatus::Copied,
                    VerificationLevel::Hash,
                ),
            ],
            Some(TransferState::Completed),
        );
        let tree = journal_record_tree(&record).expect("checkpoints produce a tree");
        assert_eq!(tree.roots.len(), 1);
        assert_eq!(tree.roots[0].path, "Projects");
        assert_eq!(tree.roots[0].kind, TreeEntryKind::Directory);
        assert_eq!(
            tree.roots[0].summary.files, 0,
            "path-only nested checkpoints are not known files"
        );
        assert_eq!(tree.roots[0].summary.unknown, 2);
        assert_eq!(tree.roots[0].summary.unknown_confirmed, 2);
        assert_eq!(
            tree.roots[0].summary.verified, 0,
            "unknown-kind entries do not claim file verification counts"
        );
        let sub = find(&tree.roots, "Projects/sub").unwrap();
        assert_eq!(sub.kind, TreeEntryKind::Directory);
        assert_eq!(sub.children.len(), 1);
        assert_eq!(sub.children[0].kind, TreeEntryKind::Unknown);
        assert_eq!(
            sub.children[0].state,
            Some(TreeItemState::VerifiedSize),
            "a checkpoint hash level stays size-verified without capability evidence"
        );
        assert_eq!(sub.children[0].status_label(), Some("已确认存在"));
    }

    #[test]
    fn interrupted_journal_record_without_checkpoints_has_no_tree() {
        let record = folder_record("run-interrupted", "Projects", &[], None);
        assert!(journal_record_tree(&record).is_none());
    }

    #[test]
    fn receipt_overlays_capability_aware_status_on_live_items() {
        let manifest = TransferManifest::new(
            CloudPath::parse("drive:Projects").unwrap(),
            CloudPath::parse("backup:Projects").unwrap(),
            vec![CopyPreviewItem {
                name: "Projects".to_owned(),
                is_dir: true,
                bytes: None,
            }],
            vec![
                TransferFile {
                    relative_path: "Projects/ok.txt".to_owned(),
                    bytes: Some(10),
                    status: CopyItemStatus::Copied,
                    verification: VerificationLevel::Size,
                },
                TransferFile {
                    relative_path: "Projects/bad.txt".to_owned(),
                    bytes: Some(5),
                    status: CopyItemStatus::Failed,
                    verification: VerificationLevel::None,
                },
            ],
            Vec::new(),
        )
        .unwrap();
        let causes = std::collections::HashMap::from([(
            "Projects/bad.txt".to_owned(),
            FailureCause::Network,
        )]);
        let receipt = TransferReceipt::from_manifest(
            "run-tree",
            ReceiptState::Failed,
            &manifest,
            HashCapability::Unavailable,
            &causes,
        )
        .unwrap();
        let task = task_with_receipt(Some(receipt), Vec::new());
        let live_items = vec![
            TaskItemSnapshot {
                relative_path: "Projects/ok.txt".to_owned(),
                is_dir: false,
                status: CopyItemStatus::Copied,
            },
            TaskItemSnapshot {
                relative_path: "Projects/bad.txt".to_owned(),
                is_dir: false,
                status: CopyItemStatus::Failed,
            },
        ];
        let tree = session_task_tree(&task, &live_items).expect("receipt items build a tree");
        let folder = &tree.roots[0];
        assert_eq!(folder.path, "Projects");
        assert_eq!(folder.summary.files, 2);
        assert_eq!(folder.summary.verified, 1);
        assert_eq!(folder.summary.failed, 1);
        assert_eq!(
            find(&tree.roots, "Projects/ok.txt").unwrap().state,
            Some(TreeItemState::VerifiedSize)
        );
        assert_eq!(
            find(&tree.roots, "Projects/bad.txt").unwrap().state,
            Some(TreeItemState::Failed)
        );
    }

    #[test]
    fn live_items_without_receipt_show_pending_until_items_finish() {
        let task = task_with_receipt(None, Vec::new());
        let live_items = vec![
            TaskItemSnapshot {
                relative_path: "Projects/a.txt".to_owned(),
                is_dir: false,
                status: CopyItemStatus::Pending,
            },
            TaskItemSnapshot {
                relative_path: "Projects/sub/b.txt".to_owned(),
                is_dir: false,
                status: CopyItemStatus::Copied,
            },
        ];
        let tree =
            session_task_tree(&task, &live_items).expect("planned folder items build a tree");
        assert_eq!(tree.roots[0].summary.pending, 1);
        assert_eq!(tree.roots[0].summary.copied_unverified, 1);
        assert!(session_task_tree(&task, &[]).is_none());
    }

    #[test]
    fn receipt_not_started_paths_show_as_pending_in_the_tree() {
        let manifest = TransferManifest::new(
            CloudPath::parse("drive:Projects").unwrap(),
            CloudPath::parse("backup:Projects").unwrap(),
            vec![CopyPreviewItem {
                name: "Projects".to_owned(),
                is_dir: true,
                bytes: None,
            }],
            vec![
                TransferFile {
                    relative_path: "Projects/done.txt".to_owned(),
                    bytes: Some(1),
                    status: CopyItemStatus::Copied,
                    verification: VerificationLevel::Size,
                },
                TransferFile::pending("Projects/later.txt", Some(2)),
            ],
            Vec::new(),
        )
        .unwrap();
        let receipt = TransferReceipt::from_manifest(
            "run-tree",
            ReceiptState::Failed,
            &manifest,
            HashCapability::Unavailable,
            &std::collections::HashMap::new(),
        )
        .unwrap();
        let task = task_with_receipt(Some(receipt), Vec::new());
        // Without live item metadata the manifest's not_started path kind is
        // unknown; it is shown as a neutral pending entry, not counted as a file.
        let tree = session_task_tree(&task, &[]).expect("receipt + not_started build a tree");
        assert_eq!(tree.roots[0].summary.files, 1);
        assert_eq!(tree.roots[0].summary.unknown, 1);
        assert_eq!(tree.roots[0].summary.verified, 1);
        assert_eq!(tree.roots[0].summary.pending, 1);
        assert_eq!(tree.roots[0].summary.failed, 0);
        let later = find(&tree.roots, "Projects/later.txt").unwrap();
        assert_eq!(later.state, Some(TreeItemState::Pending));
        assert_eq!(later.kind, TreeEntryKind::Unknown);
        assert_eq!(later.status_label(), Some("待处理"));

        // With live item metadata the pending path is a known file.
        let live_items = vec![TaskItemSnapshot {
            relative_path: "Projects/later.txt".to_owned(),
            is_dir: false,
            status: CopyItemStatus::Pending,
        }];
        let known = session_task_tree(&task, &live_items).expect("known file metadata builds tree");
        assert_eq!(known.roots[0].summary.files, 2);
        assert_eq!(known.roots[0].summary.pending, 1);
        let later = find(&known.roots, "Projects/later.txt").unwrap();
        assert_eq!(later.kind, TreeEntryKind::File);
        assert_eq!(later.status_label(), Some("待处理"));
    }

    #[test]
    fn expansion_reveals_one_layer_at_a_time_and_is_independent_per_owner() {
        let tree = build_transfer_tree(&[
            evidence(
                "root/a.txt",
                TreeEntryKind::File,
                TreeItemState::VerifiedSize,
            ),
            evidence(
                "root/sub/b.txt",
                TreeEntryKind::File,
                TreeItemState::Pending,
            ),
            evidence(
                "root/sub/deep/c.txt",
                TreeEntryKind::File,
                TreeItemState::Pending,
            ),
        ])
        .unwrap();
        let owner = "task-9";
        let other_owner = "task-10";
        let mut expanded = HashSet::new();

        let initial = visible_tree_rows(&tree, &expanded, owner);
        assert_eq!(
            initial
                .iter()
                .map(|row| row.node.path.as_str())
                .collect::<Vec<_>>(),
            vec!["root"]
        );
        assert!(!initial[0].expanded);

        // Expand the root: its direct children appear, but `sub` stays closed.
        assert!(toggle_tree_node(&mut expanded, owner, "root"));
        let root_open = visible_tree_rows(&tree, &expanded, owner);
        assert_eq!(
            root_open
                .iter()
                .map(|row| (row.node.path.as_str(), row.depth))
                .collect::<Vec<_>>(),
            vec![("root", 0), ("root/sub", 1), ("root/a.txt", 1)]
        );

        // Expanding the nested folder reveals its own layer without touching root.
        assert!(toggle_tree_node(&mut expanded, owner, "root/sub"));
        let nested_open = visible_tree_rows(&tree, &expanded, owner);
        assert_eq!(
            nested_open
                .iter()
                .map(|row| (row.node.path.as_str(), row.depth))
                .collect::<Vec<_>>(),
            vec![
                ("root", 0),
                ("root/sub", 1),
                ("root/sub/deep", 2),
                ("root/sub/b.txt", 2),
                ("root/a.txt", 1),
            ]
        );
        assert!(is_tree_node_expanded(&expanded, owner, "root/sub"));

        // Collapsing root hides descendants while preserving sub's own state.
        assert!(!toggle_tree_node(&mut expanded, owner, "root"));
        let root_closed = visible_tree_rows(&tree, &expanded, owner);
        assert_eq!(root_closed.len(), 1);
        assert!(is_tree_node_expanded(&expanded, owner, "root/sub"));

        // Another task with the same path is unaffected by this task's set.
        let other = visible_tree_rows(&tree, &expanded, other_owner);
        assert_eq!(other.len(), 1);
        assert_ne!(
            tree_node_key(owner, "root"),
            tree_node_key(other_owner, "root")
        );
        assert_eq!(
            tree_node_key(owner, "root"),
            tree_node_key(owner, "root"),
            "the same task keeps the same key across polls"
        );

        // Re-expanding root restores the remembered nested expansion.
        assert!(toggle_tree_node(&mut expanded, owner, "root"));
        let reopened = visible_tree_rows(&tree, &expanded, owner);
        assert!(reopened.iter().any(|row| row.node.path == "root/sub/b.txt"));
    }

    #[test]
    fn node_labels_and_empty_summary_are_plain_and_honest() {
        assert_eq!(TreeItemState::VerifiedSha256.label(), "已校验内容哈希");
        assert_eq!(TreeItemState::CopiedUnverified.label(), "已复制（未校验）");
        assert_eq!(TreeItemState::SkippedSameName.label(), "跳过同名");
        assert_eq!(TreeItemState::Failed.label(), "失败");
        assert_eq!(TreeItemState::Pending.label(), "待处理");
        assert_eq!(TreeItemState::VerifiedSize.dir_label(), "已创建");
        assert_eq!(TreeSummary::default().label(), "空文件夹");
    }
}

#[cfg(test)]
mod regression_and_cache_tests {
    use super::{
        TreeCache, TreeEntryKind, journal_record_tree, journal_tree_signature, session_task_tree,
        session_tree_signature, tree_node_key,
    };
    use crate::services::transfer_service::{
        TaskItemSnapshot, TaskItemsSnapshot, TaskSnapshot, TaskState, TransferCapabilities,
    };
    use olyvo_domain::{
        CloudPath, CopyItemStatus, CopyJobItem, JournalEvent, TransferState, VerificationLevel,
        fold_journal,
    };
    use std::cell::Cell;
    use std::sync::Arc;

    fn find<'a>(nodes: &'a [super::TreeNode], path: &str) -> Option<&'a super::TreeNode> {
        for node in nodes {
            if node.path == path {
                return Some(node);
            }
            if let Some(found) = find(&node.children, path) {
                return Some(found);
            }
        }
        None
    }

    fn task(state: TaskState) -> TaskSnapshot {
        TaskSnapshot {
            id: 12,
            run_id: "run-cache".to_owned(),
            source: CloudPath::parse("drive:Projects").unwrap(),
            destination: CloudPath::parse("backup:Projects").unwrap(),
            state,
            queue_position: None,
            phase: None,
            files_total: 2,
            dirs_total: 0,
            copied: 0,
            skipped: 0,
            failed: 0,
            pending: 2,
            bytes_total: None,
            bytes_copied: None,
            progress: None,
            current_item: None,
            cancelling: false,
            elapsed_secs: 1,
            started: std::time::Instant::now(),
            issues: Vec::new(),
            journal_error: None,
            checkpoint_failures: 0,
            verification: VerificationLevel::None,
            capabilities: TransferCapabilities::default(),
            bandwidth_limit: crate::infra::settings::TransferBandwidthLimit::Unlimited,
            roots: vec![olyvo_domain::CopyPreviewItem {
                name: "Projects".to_owned(),
                is_dir: true,
                bytes: None,
            }],
            receipt: None,
            cancel_reap_ms: None,
        }
    }

    #[test]
    fn journal_nested_empty_directory_checkpoint_is_not_rendered_or_counted_as_a_file() {
        let source = CloudPath::parse("drive:").unwrap();
        let destination = CloudPath::parse("backup:").unwrap();
        let roots = vec![
            ("Projects".to_owned(), true),
            ("readme.txt".to_owned(), false),
        ];
        let checkpoints = [
            (
                "Projects/empty",
                CopyItemStatus::Copied,
                VerificationLevel::Presence,
            ),
            (
                "Projects/sub/a.txt",
                CopyItemStatus::Copied,
                VerificationLevel::Size,
            ),
            (
                "readme.txt",
                CopyItemStatus::Copied,
                VerificationLevel::Presence,
            ),
            (
                "Projects/broken",
                CopyItemStatus::Failed,
                VerificationLevel::None,
            ),
        ];
        let mut events = vec![JournalEvent::started(
            "run-empty-dir",
            1_700_000_000,
            &source,
            &destination,
            &roots,
        )];
        for (index, (path, status, verification)) in checkpoints.iter().enumerate() {
            events.push(JournalEvent::ItemFinished {
                id: "run-empty-dir".to_owned(),
                at: 1_700_000_010 + index as u64,
                path: (*path).to_owned(),
                status: *status,
                verification: *verification,
            });
        }
        let finished_items = roots
            .iter()
            .map(|(name, is_dir)| CopyJobItem {
                name: name.clone(),
                is_dir: *is_dir,
                status: CopyItemStatus::Copied,
            })
            .collect::<Vec<_>>();
        events.push(JournalEvent::finished(
            "run-empty-dir",
            1_700_000_100,
            TransferState::Completed,
            &finished_items,
            Vec::new(),
        ));
        let record = fold_journal(events).remove(0);
        let tree = journal_record_tree(&record).expect("checkpoints build a tree");
        let projects = find(&tree.roots, "Projects").unwrap();
        assert_eq!(projects.kind, TreeEntryKind::Directory);

        // The engine checkpoints empty directories with Copied/Presence and the
        // journal carries no is_dir, so a path-only nested checkpoint must stay
        // neutral rather than claim file/copied-unverified semantics.
        let empty = find(&tree.roots, "Projects/empty").unwrap();
        assert_eq!(empty.kind, TreeEntryKind::Unknown);
        assert_eq!(empty.status_label(), Some("已确认存在"));
        assert_ne!(empty.status_label(), Some("已复制（未校验）"));

        let broken = find(&tree.roots, "Projects/broken").unwrap();
        assert_eq!(broken.kind, TreeEntryKind::Unknown);
        assert_eq!(broken.status_label(), Some("失败"));

        // Implied directories stay directories; known root files keep file semantics.
        let sub = find(&tree.roots, "Projects/sub").unwrap();
        assert_eq!(sub.kind, TreeEntryKind::Directory);
        let readme = find(&tree.roots, "readme.txt").unwrap();
        assert_eq!(readme.kind, TreeEntryKind::File);
        assert_eq!(readme.status_label(), Some("已复制（未校验）"));

        // Unknown empty-directory checkpoints are not counted as files.
        assert_eq!(projects.summary.files, 0);
        assert_eq!(projects.summary.unknown, 3);
        assert_eq!(projects.summary.unknown_confirmed, 2);
        assert_eq!(projects.summary.failed, 1);
        assert_eq!(projects.summary.dirs, 1);
        assert!(!projects.summary.label().contains("0 个文件"));
        assert!(projects.summary.label().contains("3 个未分类条目"));
        assert!(
            !projects.summary.label().contains("个文件 · 1 个子文件夹"),
            "empty directory must not inflate file counts: {}",
            projects.summary.label()
        );
        assert_eq!(tree.summary.files, 1, "only the known root file counts");
        assert_eq!(tree.summary.unknown, 3);
        assert_eq!(tree.summary.unknown_confirmed, 2);
        assert_eq!(tree.summary.failed, 1);
    }

    #[test]
    fn tree_cache_reuses_unchanged_evidence_and_rebuilds_on_signature_change() {
        let task = task(TaskState::Running);
        let live = vec![TaskItemSnapshot {
            relative_path: "Projects/a.txt".to_owned(),
            is_dir: false,
            status: CopyItemStatus::Pending,
        }];
        let snapshot = TaskItemsSnapshot {
            generation: 1,
            items: Arc::new(live.clone()),
        };
        let mut cache = TreeCache::default();
        let builds = Cell::new(0);
        let build = || {
            builds.set(builds.get() + 1);
            session_task_tree(&task, &live)
        };

        let first =
            session_tree_signature(&task, Some(snapshot.generation), snapshot.items.as_slice());
        let replanned =
            session_tree_signature(&task, Some(snapshot.generation), snapshot.items.as_slice());
        assert_eq!(
            first, replanned,
            "unchanged evidence keeps the same signature"
        );
        assert!(cache.get_or_build("task-12", first, build).is_some());
        assert_eq!(builds.get(), 1);
        assert!(cache.get_or_build("task-12", replanned, build).is_some());
        assert_eq!(builds.get(), 1, "same signature reuses the cached tree");

        let next_generation = session_tree_signature(&task, Some(2), snapshot.items.as_slice());
        assert_ne!(first, next_generation, "generation bump invalidates");
        let mut finished = task.clone();
        finished.state = TaskState::Completed;
        let state_changed = session_tree_signature(
            &finished,
            Some(snapshot.generation),
            snapshot.items.as_slice(),
        );
        assert_ne!(first, state_changed, "task state change invalidates");
        assert!(
            cache
                .get_or_build("task-12", next_generation, build)
                .is_some()
        );
        assert_eq!(builds.get(), 2);

        // Non-folder evidence caches the `None` result too.
        let single_file = vec![TaskItemSnapshot {
            relative_path: "report.pdf".to_owned(),
            is_dir: false,
            status: CopyItemStatus::Copied,
        }];
        let none_builds = Cell::new(0);
        let none_build = || {
            none_builds.set(none_builds.get() + 1);
            session_task_tree(&task, &single_file)
        };
        let none_signature = session_tree_signature(&task, Some(3), &single_file);
        assert!(
            cache
                .get_or_build("task-13", none_signature, none_build)
                .is_none()
        );
        assert!(
            cache
                .get_or_build("task-13", none_signature, none_build)
                .is_none()
        );
        assert_eq!(none_builds.get(), 1, "cached None is not rebuilt");

        cache.retain(|owner| owner == "task-12");
        assert_eq!(cache.len(), 1);

        // Journal signatures cover every tree-relevant field.
        let record = journal_signature_record(CopyItemStatus::Copied);
        let same = journal_signature_record(CopyItemStatus::Copied);
        let changed = journal_signature_record(CopyItemStatus::Failed);
        assert_eq!(
            journal_tree_signature(&record),
            journal_tree_signature(&same)
        );
        assert_ne!(
            journal_tree_signature(&record),
            journal_tree_signature(&changed)
        );
    }

    fn journal_signature_record(status: CopyItemStatus) -> olyvo_domain::CopyRecord {
        let source = CloudPath::parse("drive:").unwrap();
        let destination = CloudPath::parse("backup:").unwrap();
        let roots = vec![("Projects".to_owned(), true)];
        fold_journal([
            JournalEvent::started("run-sig", 1_700_000_000, &source, &destination, &roots),
            JournalEvent::ItemFinished {
                id: "run-sig".to_owned(),
                at: 1_700_000_010,
                path: "Projects/a.txt".to_owned(),
                status,
                verification: VerificationLevel::Size,
            },
        ])
        .remove(0)
    }

    #[test]
    fn expansion_keys_remain_stable_for_cached_trees() {
        assert_eq!(tree_node_key("task-12", "root/sub"), "task-12|root/sub");
        assert_ne!(
            tree_node_key("task-12", "root/sub"),
            tree_node_key("record-12", "root/sub")
        );
    }
}
