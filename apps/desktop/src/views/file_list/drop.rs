//! External file drop-in and drag-out plumbing for the Browse file list.
//!
//! The view never touches the filesystem itself: dropped paths are normalized
//! and handed to a shell callback, and a dragged row asks a shell provider for
//! local paths that already exist before offering a native drag. Everything in
//! this module is pure so it can be unit-tested without a window.

use super::*;

/// Upper bound on paths handed to the upload stub or offered to the platform
/// from one gesture, so a runaway Finder selection cannot queue unbounded work.
pub(crate) const MAX_DROPPED_PATHS: usize = 64;

/// Why an external drop was refused before it reached the upload stub.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum DropRejection {
    /// The pane has no remote folder open to receive the files.
    NoOpenFolder,
    /// A modal sheet owns the interaction while it is open.
    ModalActive,
    /// The platform handed over nothing usable (empty or relative paths).
    NoPaths,
}

impl DropRejection {
    /// Honest, user-facing explanation of what was skipped and why.
    pub(crate) fn message(self) -> &'static str {
        match self {
            Self::NoOpenFolder => "未打开云端目录，已忽略拖入的文件",
            Self::ModalActive => "有弹窗或菜单打开时不能接收拖入的文件，请先关闭",
            Self::NoPaths => "拖入的内容里没有可用的本地路径",
        }
    }
}

/// Whether an external file drop can be accepted right now. A modal owns the
/// interaction while it is open, so it is reported before the missing folder.
pub(crate) fn drop_acceptance(
    has_open_folder: bool,
    modal_active: bool,
) -> Result<(), DropRejection> {
    if modal_active {
        Err(DropRejection::ModalActive)
    } else if !has_open_folder {
        Err(DropRejection::NoOpenFolder)
    } else {
        Ok(())
    }
}

/// Normalizes the paths the platform handed us: drops empty and relative
/// entries, de-duplicates while keeping first-seen order, and caps the batch.
pub(crate) fn normalize_dropped_paths(paths: impl IntoIterator<Item = PathBuf>) -> Vec<PathBuf> {
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for path in paths {
        if out.len() >= MAX_DROPPED_PATHS {
            break;
        }
        if path.as_os_str().is_empty() || !path.is_absolute() {
            continue;
        }
        if seen.insert(path.clone()) {
            out.push(path);
        }
    }
    out
}

/// A local file that a later shell provider has confirmed exists on disk.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct LocalDragFile {
    pub path: PathBuf,
    pub is_dir: bool,
}

/// The cloud rows behind one drag gesture, in pane order and de-duplicated.
/// A row that cannot be joined to its folder is skipped rather than emitted as
/// a partial path.
pub(crate) fn selected_drag_items(
    parent: &CloudPath,
    entries: &[CloudEntry],
) -> Vec<(CloudPath, bool)> {
    let mut seen = HashSet::new();
    entries
        .iter()
        .filter_map(|entry| {
            parent
                .join(&entry.name)
                .ok()
                .map(|path| (path, entry.is_dir))
        })
        .filter(|(path, _)| seen.insert(path.clone()))
        .collect()
}

/// Normalizes what the shell provider resolved: only absolute, de-duplicated,
/// capped entries survive.
pub(crate) fn normalize_local_drag_files(
    files: impl IntoIterator<Item = LocalDragFile>,
) -> Vec<LocalDragFile> {
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for file in files {
        if out.len() >= MAX_DROPPED_PATHS {
            break;
        }
        if file.path.as_os_str().is_empty() || !file.path.is_absolute() {
            continue;
        }
        if seen.insert(file.path.clone()) {
            out.push(file);
        }
    }
    out
}

/// What a drag-out gesture can download: files in request order, plus why
/// other dragged rows were left out. Directories are never downloaded as a
/// file, and the cap bounds how many rclone children one gesture starts.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct DragOutRequests {
    pub files: Vec<CloudPath>,
    pub skipped_dirs: usize,
    pub skipped_over_limit: usize,
}

pub(crate) fn drag_out_requests(items: &[(CloudPath, bool)], max_files: usize) -> DragOutRequests {
    let mut seen = HashSet::new();
    let mut requests = DragOutRequests::default();
    for (path, is_dir) in items {
        if *is_dir {
            requests.skipped_dirs += 1;
            continue;
        }
        if !seen.insert(path.clone()) {
            continue;
        }
        if requests.files.len() >= max_files {
            requests.skipped_over_limit += 1;
            continue;
        }
        requests.files.push(path.clone());
    }
    requests
}

/// What a row drag carries: the cloud paths (and whether each is a directory)
/// plus the label the preview paints.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct CloudDragPayload {
    pub items: Vec<(CloudPath, bool)>,
    pub label: SharedString,
}

impl CloudDragPayload {
    pub(crate) fn count(&self) -> usize {
        self.items.len()
    }

    pub(crate) fn preview(&self) -> FileDragPreview {
        FileDragPreview {
            label: self.label.clone(),
            count: self.count(),
            is_dir: self.items.len() == 1 && self.items[0].1,
        }
    }
}

/// The chip that follows the pointer while a file row is dragged: file name,
/// kind icon and, for a multi-selection, the number of extra items.
pub(crate) struct FileDragPreview {
    label: SharedString,
    count: usize,
    is_dir: bool,
}

impl Render for FileDragPreview {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = Palette::current(cx);
        h_flex()
            .id("file-drag-preview")
            .items_center()
            .gap_1p5()
            .px_2()
            .py_1()
            .rounded(px(8.))
            .bg(p.elevated_bg)
            .border_1()
            .border_color(p.border_strong)
            .child(
                Icon::new(if self.is_dir {
                    IconName::Folder
                } else {
                    IconName::File
                })
                .xsmall()
                .text_color(p.accent),
            )
            .child(
                div()
                    .max_w(px(220.))
                    .truncate()
                    .text_xs()
                    .text_color(p.text)
                    .child(self.label.clone()),
            )
            .when(self.count > 1, |chip| {
                chip.child(
                    div()
                        .text_xs()
                        .font_features(tabular_figures())
                        .text_color(p.text_muted)
                        .child(SharedString::from(format!("+{}", self.count - 1))),
                )
            })
    }
}
