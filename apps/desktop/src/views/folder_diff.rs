//! Read-only Folder Diff 2.0: direct or bounded recursive comparison, keyword
//! and kind filters, and safe single-sided copy projections.

use crate::motion::micro_transition;
use crate::services::transfer_service::TransferRequest;
use crate::session::Command;
use crate::store::SessionStore;
use crate::theme::{Palette, tabular_figures};
use crate::views::components::{empty_or_error_panel, inline_status_panel, section_card};
use crate::views::format::{human_bytes, kind_icon_and_label};
use gpui_kit::assets::IconName;
use gpui_kit::base::transition;
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::menu::{DropdownMenu as _, PopupMenuItem};
use gpui_kit::component::{
    Disableable as _, Icon, Selectable as _, Sizable as _, StyledExt as _, WindowExt as _,
    alert::Alert,
    button::{Button, ButtonVariants as _},
    h_flex, v_flex,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use olyvo_domain::{
    CloudPath, ExportFormat, ExportRow, FolderCopyPlan, FolderDiffEntry, FolderDiffSummary,
    HashComparison, RecursiveDiffEntry, RecursiveFolderDiffSummary, compare_directories,
    compare_hash_maps,
};
use olyvo_rclone::RcloneFailure;
use std::{
    collections::HashMap,
    rc::Rc,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
};

const MAX_GROUP_ROWS: usize = 200;

pub(crate) type FolderDiffCopyHandler = Rc<dyn Fn(TransferRequest, &mut Window, &mut App)>;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum DiffFilter {
    All,
    OnlyLeft,
    OnlyRight,
    Mismatch,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RowKind {
    OnlyLeft,
    OnlyRight,
    Mismatch,
    Identical,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct DiffRow {
    name: String,
    kind: RowKind,
    left_bytes: Option<u64>,
    right_bytes: Option<u64>,
    size_differs: bool,
    modified_differs: bool,
    type_label: &'static str,
    modified_at: Option<String>,
    left_path: Option<CloudPath>,
    right_path: Option<CloudPath>,
}

#[derive(Debug, Clone)]
enum HashProbeState {
    Loading { cancel: Arc<AtomicBool> },
    Ready(HashComparison),
    Failed(&'static str),
    Cancelled,
}

fn hash_probe_message(state: &HashProbeState) -> Option<String> {
    match state {
        HashProbeState::Loading { cancel } => Some(if cancel.load(Ordering::Relaxed) {
            "正在取消并等待两侧子进程回收…".to_owned()
        } else {
            "正在并行核对两侧哈希（最长 15 秒）…".to_owned()
        }),
        HashProbeState::Ready(HashComparison::ContentMatches(algorithm)) => {
            Some(format!("内容一致（仅元数据不同 · {algorithm}）"))
        }
        HashProbeState::Ready(HashComparison::ContentDiffers(algorithm)) => {
            Some(format!("内容已变化（{algorithm} 不一致）"))
        }
        HashProbeState::Ready(HashComparison::NoCommonAlgorithm) => {
            Some("无法通过哈希比对".to_owned())
        }
        HashProbeState::Failed(reason) => Some(format!("无法通过哈希比对（{reason}）")),
        HashProbeState::Cancelled => Some("已取消哈希核对；没有修改任何云端文件。".to_owned()),
    }
}

struct DiffResults {
    rows: Vec<DiffRow>,
    left_to_right: Option<FolderCopyPlan>,
    right_to_left: Option<FolderCopyPlan>,
    truncated: bool,
}

impl DiffResults {
    fn export_rows(&self) -> Vec<ExportRow> {
        self.rows
            .iter()
            .map(|row| ExportRow {
                name: row.name.rsplit('/').next().unwrap_or(&row.name).to_owned(),
                relative_path: row.name.clone(),
                kind: row.type_label.to_owned(),
                size_bytes: row.left_bytes.or(row.right_bytes),
                modified_at: row.modified_at.clone(),
            })
            .collect()
    }

    fn direct(summary: FolderDiffSummary, left: &CloudPath, right: &CloudPath) -> Self {
        let rows = summary
            .entries
            .iter()
            .map(|entry| match entry {
                FolderDiffEntry::OnlyInLeft(entry) => DiffRow {
                    name: entry.name.clone(),
                    kind: RowKind::OnlyLeft,
                    left_bytes: entry.bytes,
                    right_bytes: None,
                    size_differs: false,
                    modified_differs: false,
                    type_label: kind_icon_and_label(entry).1,
                    modified_at: entry.modified_at.clone(),
                    left_path: None,
                    right_path: None,
                },
                FolderDiffEntry::OnlyInRight(entry) => DiffRow {
                    name: entry.name.clone(),
                    kind: RowKind::OnlyRight,
                    left_bytes: None,
                    right_bytes: entry.bytes,
                    size_differs: false,
                    modified_differs: false,
                    type_label: kind_icon_and_label(entry).1,
                    modified_at: entry.modified_at.clone(),
                    left_path: None,
                    right_path: None,
                },
                FolderDiffEntry::SizeMismatch {
                    left: left_entry,
                    right: right_entry,
                    size_differs,
                    modified_differs,
                } => DiffRow {
                    name: left_entry.name.clone(),
                    kind: RowKind::Mismatch,
                    left_bytes: left_entry.bytes,
                    right_bytes: right_entry.bytes,
                    size_differs: *size_differs,
                    modified_differs: *modified_differs,
                    type_label: kind_icon_and_label(left_entry).1,
                    modified_at: left_entry.modified_at.clone(),
                    left_path: left.join(&left_entry.name).ok(),
                    right_path: right.join(&right_entry.name).ok(),
                },
                FolderDiffEntry::Identical { left, .. } => DiffRow {
                    name: left.name.clone(),
                    kind: RowKind::Identical,
                    left_bytes: left.bytes,
                    right_bytes: left.bytes,
                    size_differs: false,
                    modified_differs: false,
                    type_label: kind_icon_and_label(left).1,
                    modified_at: left.modified_at.clone(),
                    left_path: None,
                    right_path: None,
                },
            })
            .collect();
        let left_to_right = summary.copy_request(left, right, true);
        let right_to_left = summary.copy_request(left, right, false);
        Self {
            rows,
            left_to_right,
            right_to_left,
            truncated: false,
        }
    }

    fn recursive(summary: RecursiveFolderDiffSummary, left: &CloudPath, right: &CloudPath) -> Self {
        let rows = summary
            .entries
            .iter()
            .map(|entry| match entry {
                RecursiveDiffEntry::OnlyInLeft(file) => DiffRow {
                    name: file.relative_path.clone(),
                    kind: RowKind::OnlyLeft,
                    left_bytes: file.bytes,
                    right_bytes: None,
                    size_differs: false,
                    modified_differs: false,
                    type_label: "文件",
                    modified_at: file.modified_at.clone(),
                    left_path: None,
                    right_path: None,
                },
                RecursiveDiffEntry::OnlyInRight(file) => DiffRow {
                    name: file.relative_path.clone(),
                    kind: RowKind::OnlyRight,
                    left_bytes: None,
                    right_bytes: file.bytes,
                    size_differs: false,
                    modified_differs: false,
                    type_label: "文件",
                    modified_at: file.modified_at.clone(),
                    left_path: None,
                    right_path: None,
                },
                RecursiveDiffEntry::MetadataMismatch {
                    left: left_file,
                    right: right_file,
                    size_differs,
                    modified_differs,
                } => DiffRow {
                    name: left_file.relative_path.clone(),
                    kind: RowKind::Mismatch,
                    left_bytes: left_file.bytes,
                    right_bytes: right_file.bytes,
                    size_differs: *size_differs,
                    modified_differs: *modified_differs,
                    type_label: "文件",
                    modified_at: left_file.modified_at.clone(),
                    left_path: left.join_relative(&left_file.relative_path).ok(),
                    right_path: right.join_relative(&right_file.relative_path).ok(),
                },
                RecursiveDiffEntry::Identical(file) => DiffRow {
                    name: file.relative_path.clone(),
                    kind: RowKind::Identical,
                    left_bytes: file.bytes,
                    right_bytes: file.bytes,
                    size_differs: false,
                    modified_differs: false,
                    type_label: "文件",
                    modified_at: file.modified_at.clone(),
                    left_path: None,
                    right_path: None,
                },
            })
            .collect();
        let left_to_right = summary.copy_request(left, right, true);
        let right_to_left = summary.copy_request(left, right, false);
        Self {
            rows,
            left_to_right,
            right_to_left,
            truncated: summary.truncated,
        }
    }
}

enum DiffLoad {
    Loading,
    Ready(Box<DiffResults>),
    Failed,
    Cancelled,
}

pub(crate) struct FolderDiffView {
    store: Entity<SessionStore>,
    left: CloudPath,
    right: CloudPath,
    load: DiffLoad,
    recursive: bool,
    recursive_cancel: Option<Arc<AtomicBool>>,
    load_generation: u64,
    hash_probes: HashMap<String, HashProbeState>,
    filter: DiffFilter,
    show_identical: bool,
    keyword: String,
    keyword_input: Entity<InputState>,
    on_copy: FolderDiffCopyHandler,
    _subscriptions: Vec<Subscription>,
}

impl Drop for FolderDiffView {
    fn drop(&mut self) {
        if let Some(cancel) = &self.recursive_cancel {
            cancel.store(true, Ordering::Relaxed);
        }
        for state in self.hash_probes.values() {
            if let HashProbeState::Loading { cancel } = state {
                cancel.store(true, Ordering::Relaxed);
            }
        }
    }
}

impl FolderDiffView {
    pub(crate) fn new(
        store: Entity<SessionStore>,
        left: CloudPath,
        right: CloudPath,
        on_copy: FolderDiffCopyHandler,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let keyword_input =
            cx.new(|cx| InputState::new(window, cx).placeholder("过滤文件名或相对路径"));
        let subscription = cx.subscribe_in(
            &keyword_input,
            window,
            |this, input, event: &InputEvent, _window, cx| {
                if matches!(event, InputEvent::Change) {
                    this.keyword = input.read(cx).value().to_string();
                    cx.notify();
                }
            },
        );
        let mut view = Self {
            store,
            left,
            right,
            load: DiffLoad::Loading,
            recursive: false,
            recursive_cancel: None,
            load_generation: 0,
            hash_probes: HashMap::new(),
            filter: DiffFilter::All,
            show_identical: false,
            keyword: String::new(),
            keyword_input,
            on_copy,
            _subscriptions: vec![subscription],
        };
        view.start_load(false, cx);
        view
    }

    fn start_load(&mut self, recursive: bool, cx: &mut Context<Self>) {
        if let Some(cancel) = &self.recursive_cancel {
            cancel.store(true, Ordering::Relaxed);
        }
        self.recursive_cancel = None;
        for state in self.hash_probes.values() {
            if let HashProbeState::Loading { cancel } = state {
                cancel.store(true, Ordering::Relaxed);
            }
        }
        self.hash_probes.clear();
        self.recursive = recursive;
        self.load_generation = self.load_generation.wrapping_add(1);
        let generation = self.load_generation;
        self.load = DiffLoad::Loading;
        cx.notify();
        let this = cx.entity().downgrade();
        if recursive {
            let cancel = Arc::new(AtomicBool::new(false));
            self.recursive_cancel = Some(Arc::clone(&cancel));
            let left = self.left.clone();
            let right = self.right.clone();
            let work = cx.background_spawn(async move {
                crate::store::diff::load_recursive_diff(&left, &right, &cancel)
            });
            cx.spawn(async move |_this, cx| {
                let result = work.await;
                cx.update(|cx| {
                    let Some(view) = this.upgrade() else { return };
                    view.update(cx, |view, cx| {
                        if view.load_generation != generation {
                            return;
                        }
                        view.recursive_cancel = None;
                        view.load = match result {
                            Ok(summary) => DiffLoad::Ready(Box::new(DiffResults::recursive(
                                summary,
                                &view.left,
                                &view.right,
                            ))),
                            Err(crate::store::diff::RecursiveDiffFailure::Cancelled) => {
                                DiffLoad::Cancelled
                            }
                            Err(crate::store::diff::RecursiveDiffFailure::Failed) => {
                                DiffLoad::Failed
                            }
                        };
                        cx.notify();
                    });
                });
            })
            .detach();
            return;
        }
        let left = self.left.clone();
        let right = self.right.clone();
        let left_work =
            cx.background_spawn(async move { crate::infra::rclone_backend::list_location(&left) });
        let right_work =
            cx.background_spawn(async move { crate::infra::rclone_backend::list_location(&right) });
        cx.spawn(async move |_this, cx| {
            let left = left_work.await;
            let right = right_work.await;
            cx.update(|cx| {
                let Some(view) = this.upgrade() else { return };
                view.update(cx, |view, cx| {
                    if view.load_generation != generation {
                        return;
                    }
                    view.load = match (left, right) {
                        (Ok(left), Ok(right)) => DiffLoad::Ready(Box::new(DiffResults::direct(
                            compare_directories(&left, &right),
                            &view.left,
                            &view.right,
                        ))),
                        _ => DiffLoad::Failed,
                    };
                    cx.notify();
                });
            });
        })
        .detach();
    }

    fn cancel_recursive(&mut self, cx: &mut Context<Self>) {
        let Some(cancel) = self.recursive_cancel.take() else {
            return;
        };
        cancel.store(true, Ordering::Relaxed);
        self.load_generation = self.load_generation.wrapping_add(1);
        self.load = DiffLoad::Cancelled;
        cx.notify();
    }

    fn toggle_recursive(&mut self, cx: &mut Context<Self>) {
        self.start_load(!self.recursive, cx);
    }

    fn probe_hashes(&mut self, name: String, cx: &mut Context<Self>) {
        if matches!(
            self.hash_probes.get(&name),
            Some(HashProbeState::Loading { .. })
        ) {
            return;
        }
        let paths = match &self.load {
            DiffLoad::Ready(results) => results
                .rows
                .iter()
                .find(|row| row.name == name)
                .and_then(|row| Some((row.left_path.clone()?, row.right_path.clone()?))),
            _ => None,
        };
        let Some((left_path, right_path)) = paths else {
            self.hash_probes.insert(
                name,
                HashProbeState::Failed("文件路径无效；无法发起只读核对"),
            );
            cx.notify();
            return;
        };
        let cancel = Arc::new(AtomicBool::new(false));
        self.hash_probes.insert(
            name.clone(),
            HashProbeState::Loading {
                cancel: Arc::clone(&cancel),
            },
        );
        cx.notify();
        let generation = self.load_generation;
        let this = cx.entity().downgrade();
        // V6-5B's desktop wrapper calls `probe_file_hashes_cancellable` with
        // a 15-second per-probe budget, shared cancellation and null stderr.
        // Spawn both before awaiting either so the reads run in parallel.
        let left_cancel = Arc::clone(&cancel);
        let left_work = cx.background_spawn(async move {
            crate::infra::fingerprint::probe_file_fingerprint(&left_path, &left_cancel)
        });
        let right_cancel = Arc::clone(&cancel);
        let right_work = cx.background_spawn(async move {
            crate::infra::fingerprint::probe_file_fingerprint(&right_path, &right_cancel)
        });
        cx.spawn(async move |_this, cx| {
            let left = left_work.await;
            let right = right_work.await;
            cx.update(|cx| {
                let Some(view) = this.upgrade() else { return };
                view.update(cx, |view, cx| {
                    if view.load_generation != generation {
                        return;
                    }
                    let Some(HashProbeState::Loading { cancel: active }) =
                        view.hash_probes.get(&name)
                    else {
                        return;
                    };
                    if !Arc::ptr_eq(active, &cancel) {
                        return;
                    }
                    let state = match (left, right) {
                        (Ok(left), Ok(right)) => {
                            HashProbeState::Ready(compare_hash_maps(&left.hashes, &right.hashes))
                        }
                        (Err(RcloneFailure::Cancelled), _) | (_, Err(RcloneFailure::Cancelled)) => {
                            HashProbeState::Cancelled
                        }
                        (Err(RcloneFailure::TimedOut { .. }), _)
                        | (_, Err(RcloneFailure::TimedOut { .. })) => {
                            HashProbeState::Failed("核对超时；请稍后重试")
                        }
                        _ => HashProbeState::Failed("读取失败；请检查网络、授权或后端支持后重试"),
                    };
                    view.hash_probes.insert(name, state);
                    cx.notify();
                });
            });
        })
        .detach();
    }

    fn toggle_hash_probe(&mut self, name: String, cx: &mut Context<Self>) {
        if let Some(HashProbeState::Loading { cancel }) = self.hash_probes.get_mut(&name) {
            cancel.store(true, Ordering::Relaxed);
            cx.notify();
            return;
        }
        self.probe_hashes(name, cx);
    }

    fn copy_plan(&self, left_to_right: bool) -> Option<FolderCopyPlan> {
        match &self.load {
            DiffLoad::Ready(results) => {
                if left_to_right {
                    results.left_to_right.clone()
                } else {
                    results.right_to_left.clone()
                }
            }
            _ => None,
        }
    }

    fn copy(&mut self, left_to_right: bool, window: &mut Window, cx: &mut Context<Self>) {
        let Some(plan) = self.copy_plan(left_to_right) else {
            return;
        };
        let request = TransferRequest {
            source: plan.source,
            destination: plan.destination,
            items: plan.items,
        };
        window.close_dialog(cx);
        (self.on_copy)(request, window, cx);
    }

    fn row(kind: RowKind, name: &str, bytes: Option<u64>, palette: &Palette) -> Div {
        let stripe = match kind {
            RowKind::OnlyLeft => palette.amber,
            RowKind::OnlyRight => palette.accent,
            RowKind::Mismatch => palette.danger,
            RowKind::Identical => gpui_kit::transparent_black(),
        };
        h_flex()
            .w_full()
            .min_w_0()
            .relative()
            .items_center()
            .gap_2()
            .pl(px(10.))
            .pr_2()
            .py_1()
            .text_xs()
            .child(
                div()
                    .absolute()
                    .left_0()
                    .top_0()
                    .bottom_0()
                    .w(px(3.))
                    .bg(stripe),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_color(palette.text)
                    .child(name.to_owned()),
            )
            .child(
                div()
                    .flex_shrink_0()
                    .font_features(tabular_figures())
                    .text_color(palette.text_muted)
                    .child(bytes.map_or_else(
                        || "大小未知".to_owned(),
                        |bytes| human_bytes(bytes).to_string(),
                    )),
            )
    }

    fn group(
        &self,
        title: &str,
        rows: &[&DiffRow],
        palette: &Palette,
        cx: &mut Context<Self>,
    ) -> Div {
        let mut group = section_card(palette).child(
            div()
                .text_sm()
                .font_semibold()
                .text_color(palette.text)
                .child(title.to_owned()),
        );
        for row in rows.iter().take(MAX_GROUP_ROWS) {
            group = group.child(match row.kind {
                RowKind::OnlyLeft | RowKind::OnlyRight | RowKind::Identical => Self::row(
                    row.kind,
                    &row.name,
                    row.left_bytes.or(row.right_bytes),
                    palette,
                )
                .into_any_element(),
                RowKind::Mismatch => {
                    let state = self.hash_probes.get(&row.name);
                    let mut mismatch = v_flex()
                        .w_full()
                        .gap_0p5()
                        .child(Self::row(row.kind, &row.name, row.left_bytes, palette))
                        .child(div().px_2().text_xs().text_color(palette.text_muted).child(
                            format!(
                                "右侧 {} · 大小不同 {} · 修改时间不同 {}",
                                row.right_bytes.map_or_else(
                                    || "大小未知".to_owned(),
                                    |bytes| human_bytes(bytes).to_string(),
                                ),
                                row.size_differs,
                                row.modified_differs,
                            ),
                        ));
                    if let Some(message) = state.and_then(hash_probe_message) {
                        let color = match state {
                            Some(HashProbeState::Ready(HashComparison::ContentMatches(_))) => {
                                palette.success
                            }
                            Some(HashProbeState::Ready(HashComparison::ContentDiffers(_)))
                            | Some(HashProbeState::Failed(_)) => palette.danger,
                            _ => palette.text_muted,
                        };
                        mismatch =
                            mismatch.child(div().px_2().text_xs().text_color(color).child(message));
                    }
                    let cancelling = matches!(
                        state,
                        Some(HashProbeState::Loading { cancel }) if cancel.load(Ordering::Relaxed)
                    );
                    let paths_available = row.left_path.is_some() && row.right_path.is_some();
                    let label = if !paths_available {
                        "无法核对"
                    } else {
                        match state {
                            Some(HashProbeState::Loading { cancel })
                                if cancel.load(Ordering::Relaxed) =>
                            {
                                "正在取消…"
                            }
                            Some(HashProbeState::Loading { .. }) => "取消核对",
                            Some(_) => "重新核对哈希",
                            None => "核对哈希",
                        }
                    };
                    let name = row.name.clone();
                    mismatch
                        .child(
                            h_flex().px_2().justify_end().child(
                                Button::new(SharedString::from(format!(
                                    "folder-diff-hash-{}",
                                    row.name
                                )))
                                .ghost()
                                .small()
                                .label(label)
                                .disabled(!paths_available || cancelling)
                                .accessibility_label(format!("{label}：{}", row.name))
                                .on_click(cx.listener(
                                    move |this, _, _, cx| this.toggle_hash_probe(name.clone(), cx),
                                )),
                            ),
                        )
                        .into_any_element()
                }
            });
        }
        if rows.len() > MAX_GROUP_ROWS {
            group = group.child(
                div()
                    .text_xs()
                    .text_color(palette.text_muted)
                    .child(format!(
                        "仅显示前 {MAX_GROUP_ROWS} 项，其余 {} 项未展开。",
                        rows.len() - MAX_GROUP_ROWS
                    )),
            );
        }
        group
    }

    fn animated_group(
        &self,
        title: String,
        rows: &[&DiffRow],
        palette: &Palette,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Div {
        let phase = transition(
            (
                SharedString::from(format!("folder-diff-group-{title}")),
                "opacity",
            ),
            1.0_f32,
            micro_transition(cx.reduce_motion()),
            window,
            cx,
        );
        self.group(&title, rows, palette, cx)
            .opacity(phase)
            .mt(px((1.0 - phase) * 4.0))
    }

    fn filtered_rows<'a>(&self, results: &'a DiffResults) -> Vec<&'a DiffRow> {
        let needle = self.keyword.trim().to_lowercase();
        results
            .rows
            .iter()
            .filter(|row| {
                let kind_matches = match self.filter {
                    DiffFilter::All => row.kind != RowKind::Identical || self.show_identical,
                    DiffFilter::OnlyLeft => row.kind == RowKind::OnlyLeft,
                    DiffFilter::OnlyRight => row.kind == RowKind::OnlyRight,
                    DiffFilter::Mismatch => row.kind == RowKind::Mismatch,
                };
                kind_matches && (needle.is_empty() || row.name.to_lowercase().contains(&needle))
            })
            .collect()
    }

    fn filter_chip(
        &self,
        id: &'static str,
        label: &'static str,
        filter: DiffFilter,
        cx: &mut Context<Self>,
    ) -> Button {
        Button::new(id)
            .ghost()
            .small()
            .label(label)
            .selected(self.filter == filter)
            .on_click(cx.listener(move |this, _, _, cx| {
                this.filter = filter;
                if filter != DiffFilter::All {
                    this.show_identical = false;
                }
                cx.notify();
            }))
    }
}

impl Render for FolderDiffView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let palette = Palette::current(cx);
        let loading_recursive = self.recursive && matches!(self.load, DiffLoad::Loading);
        let mut body = v_flex().w_full().gap_3().child(
            section_card(&palette)
                .child(
                    h_flex().w_full().items_center().gap_2()
                        .child(div().flex_1().min_w_0().truncate().text_xs().text_color(palette.text).child(self.left.to_string()))
                        .child(Icon::new(IconName::ArrowRight).small().text_color(palette.accent_text))
                        .child(div().flex_1().min_w_0().truncate().text_xs().text_color(palette.text).child(self.right.to_string())),
                )
                .child(div().text_xs().text_color(palette.text_muted).child(if self.recursive {
                    "递归只读对比：最多 5,000 项 / 30 秒，可随时取消；达到上限或超时会明确标注为部分对比。"
                } else {
                    "仅对比两侧当前目录的实时列表，不递归、不自动写入。大小或修改时间不同的同名项默认跳过。"
                }))
                .child(div().text_xs().text_color(palette.text_muted).child(
                    "“核对哈希”仅在点击后并行读取该行两侧文件；单侧最长 15 秒，可取消，不会自动批量探测。",
                ))
                .child(
                    h_flex().w_full().flex_wrap().items_center().gap_2()
                        .child(
                            Button::new("folder-diff-recursive")
                                .ghost().small()
                                .label(if self.recursive { "包含子目录：已开启" } else { "包含子目录（最多 5,000 项 / 30 秒）" })
                                .selected(self.recursive)
                                .on_click(cx.listener(|this, _, _, cx| this.toggle_recursive(cx))),
                        )
                        .when(loading_recursive, |this| this.child(
                            Button::new("folder-diff-cancel-recursive")
                                .ghost().small().label("取消递归对比")
                                .on_click(cx.listener(|this, _, _, cx| this.cancel_recursive(cx))),
                        )),
                ),
        );

        body = body.child(match &self.load {
            DiffLoad::Loading => inline_status_panel(
                if self.recursive {
                    "正在流式读取两侧文件树…"
                } else {
                    "正在读取两侧当前目录…"
                },
                &palette,
            )
            .h(px(240.))
            .justify_center()
            .into_any_element(),
            DiffLoad::Failed => empty_or_error_panel(
                "folder-diff-load-failed",
                "目录对比失败",
                "无法读取两侧目录。没有开始任何复制；请检查网络或授权后重试。",
                None,
                None,
                &palette,
            )
            .into_any_element(),
            DiffLoad::Cancelled => Alert::warning(
                "folder-diff-cancelled",
                "递归对比已取消，子进程已回收；没有开始任何复制。",
            ).title("已取消对比").into_any_element(),
            DiffLoad::Ready(results) => {
                let rows = self.filtered_rows(results);
                let only_left: Vec<_> = rows.iter().copied().filter(|row| row.kind == RowKind::OnlyLeft).collect();
                let only_right: Vec<_> = rows.iter().copied().filter(|row| row.kind == RowKind::OnlyRight).collect();
                let mismatched: Vec<_> = rows.iter().copied().filter(|row| row.kind == RowKind::Mismatch).collect();
                let identical_all: Vec<_> = results.rows.iter().filter(|row| row.kind == RowKind::Identical).collect();
                let identical_phase = transition(
                    ("folder-diff-identical-opacity", "opacity"),
                    if self.show_identical { 1.0_f32 } else { 0.0_f32 },
                    micro_transition(cx.reduce_motion()),
                    window,
                    cx,
                );
                let left_count = results.left_to_right.as_ref().map_or(0, |plan| plan.items.len());
                let right_count = results.right_to_left.as_ref().map_or(0, |plan| plan.items.len());
                let export_rows = results.export_rows();
                let store_export = self.store.clone();
                let mut content = v_flex().w_full().gap_3()
                    .child(
                        h_flex().w_full().flex_wrap().items_center().gap_2()
                            .child(self.filter_chip("folder-diff-filter-all", "全部差异", DiffFilter::All, cx))
                            .child(self.filter_chip("folder-diff-filter-left", "仅左侧", DiffFilter::OnlyLeft, cx))
                            .child(self.filter_chip("folder-diff-filter-right", "仅右侧", DiffFilter::OnlyRight, cx))
                            .child(self.filter_chip("folder-diff-filter-mismatch", "大小或时间不同", DiffFilter::Mismatch, cx))
                            .child(
                                Button::new("folder-diff-filter-identical")
                                    .ghost().small().label("显示一致项").selected(self.show_identical)
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.show_identical = !this.show_identical;
                                        if this.show_identical { this.filter = DiffFilter::All; }
                                        cx.notify();
                                    })),
                            )
                            .child(div().w(px(220.)).child(
                                Input::new(&self.keyword_input).xsmall().cleanable(true).prefix(
                                    Icon::new(IconName::Search).xsmall().text_color(palette.text_muted),
                                ),
                            )),
                    )
                    .when(results.truncated, |this| this.child(Alert::warning(
                        "folder-diff-partial",
                        "部分对比（已达上限或超时）：以下结果不完整，不能据此判断两侧完全一致。",
                    ).title("结果不完整")))
                    .child(
                        h_flex().w_full().flex_wrap().items_center().gap_2()
                            .child({
                                let store = store_export.clone();
                                let rows = export_rows.clone();
                                Button::new("folder-diff-export-list")
                                    .ghost().small().icon(IconName::Download).label("导出清单")
                                    .accessibility_label("导出目录对比清单")
                                    .dropdown_menu(move |menu, _, _| {
                                        let mut menu = menu;
                                        for (format, save) in [
                                            (ExportFormat::Csv, false),
                                            (ExportFormat::Csv, true),
                                            (ExportFormat::Markdown, false),
                                            (ExportFormat::Markdown, true),
                                        ] {
                                            let store = store.clone();
                                            let rows = rows.clone();
                                            let label = format!(
                                                "{} {}",
                                                if save { "保存" } else { "复制" },
                                                format.label()
                                            );
                                            menu = menu.item(PopupMenuItem::new(label).on_click(
                                                move |_, _, cx| {
                                                    store.update(cx, |store, cx| {
                                                        store.dispatch(
                                                            Command::ExportListing {
                                                                rows: rows.clone(),
                                                                format,
                                                                save,
                                                            },
                                                            cx,
                                                        );
                                                    });
                                                },
                                            ));
                                        }
                                        menu
                                    })
                            })
                            .child(
                                Button::new("folder-diff-copy-left").primary().small()
                                    .icon(IconName::ArrowRight)
                                    .label(format!("将仅左侧文件复制到右侧（{left_count}）"))
                                    .disabled(left_count == 0)
                                    .on_click(cx.listener(|this, _, window, cx| this.copy(true, window, cx))),
                            )
                            .child(
                                Button::new("folder-diff-copy-right").primary().small()
                                    .icon(IconName::ArrowLeft)
                                    .label(format!("将仅右侧文件复制到左侧（{right_count}）"))
                                    .disabled(right_count == 0)
                                    .on_click(cx.listener(|this, _, window, cx| this.copy(false, window, cx))),
                            ),
                    )
                    .child(Alert::info(
                        "folder-diff-no-overwrite",
                        "复制仍会进入现有预览审批，并使用 --ignore-existing。同名大小/修改时间不同的文件不会自动覆盖。",
                    ))
                    .child(self.animated_group(format!("仅左侧存在（{}）", only_left.len()), &only_left, &palette, window, cx))
                    .child(self.animated_group(format!("仅右侧存在（{}）", only_right.len()), &only_right, &palette, window, cx))
                    .child(self.animated_group(format!("同名但大小/修改时间不同（{}）", mismatched.len()), &mismatched, &palette, window, cx));
                if !identical_all.is_empty()
                    && (self.show_identical || identical_phase > 0.01)
                {
                    content = content.child(
                        self.group("完全一致", &identical_all, &palette, cx)
                            .opacity(identical_phase)
                            .mt(px((1.0 - identical_phase) * 4.0)),
                    );
                }
                content.into_any_element()
            }
        });
        body
    }
}

pub(crate) fn open_folder_diff_sheet(
    store: Entity<SessionStore>,
    left: CloudPath,
    right: CloudPath,
    on_copy: FolderDiffCopyHandler,
    window: &mut Window,
    cx: &mut App,
) {
    let view = cx.new(|cx| FolderDiffView::new(store, left, right, on_copy, window, cx));
    window.open_dialog(cx, move |dialog, _window, _cx| {
        dialog.title("对比两栏目录").w(px(760.)).child(view.clone())
    });
}

#[cfg(test)]
mod tests {
    use super::{DiffResults, HashProbeState, RowKind, hash_probe_message};
    use olyvo_domain::{
        CloudEntry, CloudPath, HashComparison, compare_directories, compare_relative_files,
    };

    #[test]
    fn mismatch_rows_carry_exact_paths_for_on_demand_hash_probes() {
        let left = CloudPath::parse("drive:dir").unwrap();
        let right = CloudPath::parse("backup:copy").unwrap();
        let file = |name: &str, bytes| CloudEntry {
            name: name.into(),
            is_dir: false,
            bytes,
            mime_type: None,
            modified_at: None,
        };
        let direct = DiffResults::direct(
            compare_directories(
                &[file("same.txt", Some(1)), file("left.txt", Some(1))],
                &[file("same.txt", Some(2)), file("right.txt", Some(2))],
            ),
            &left,
            &right,
        );
        let mismatch = direct
            .rows
            .iter()
            .find(|row| row.kind == RowKind::Mismatch)
            .unwrap();
        assert_eq!(
            mismatch.left_path.as_ref().map(CloudPath::to_string),
            Some("drive:dir/same.txt".to_owned())
        );
        assert_eq!(
            mismatch.right_path.as_ref().map(CloudPath::to_string),
            Some("backup:copy/same.txt".to_owned())
        );
        assert!(
            direct
                .rows
                .iter()
                .filter(|row| row.kind != RowKind::Mismatch)
                .all(|row| row.left_path.is_none() && row.right_path.is_none())
        );

        let relative = |bytes| olyvo_domain::RelativeDiffFile {
            relative_path: "sub/same.txt".to_owned(),
            bytes,
            modified_at: None,
        };
        let recursive = DiffResults::recursive(
            compare_relative_files(&[relative(Some(1))], &[relative(Some(2))], false),
            &left,
            &right,
        );
        let mismatch = recursive
            .rows
            .iter()
            .find(|row| row.kind == RowKind::Mismatch)
            .unwrap();
        assert_eq!(
            mismatch.left_path.as_ref().map(CloudPath::to_string),
            Some("drive:dir/sub/same.txt".to_owned())
        );
        assert_eq!(
            mismatch.right_path.as_ref().map(CloudPath::to_string),
            Some("backup:copy/sub/same.txt".to_owned())
        );
    }

    #[test]
    fn hash_probe_messages_report_only_observed_evidence() {
        assert_eq!(
            hash_probe_message(&HashProbeState::Ready(HashComparison::ContentMatches(
                "SHA-256".to_owned()
            )))
            .as_deref(),
            Some("内容一致（仅元数据不同 · SHA-256）")
        );
        assert_eq!(
            hash_probe_message(&HashProbeState::Ready(HashComparison::ContentDiffers(
                "MD5".to_owned()
            )))
            .as_deref(),
            Some("内容已变化（MD5 不一致）")
        );
        assert_eq!(
            hash_probe_message(&HashProbeState::Ready(HashComparison::NoCommonAlgorithm))
                .as_deref(),
            Some("无法通过哈希比对")
        );
        assert_eq!(
            hash_probe_message(&HashProbeState::Failed("核对超时；请稍后重试")).as_deref(),
            Some("无法通过哈希比对（核对超时；请稍后重试）")
        );
    }

    #[test]
    fn desktop_copy_plan_excludes_mismatches_and_directories() {
        let left = CloudPath::parse("drive:a").unwrap();
        let right = CloudPath::parse("backup:b").unwrap();
        let file = |name: &str, bytes| CloudEntry {
            name: name.into(),
            is_dir: false,
            bytes,
            mime_type: None,
            modified_at: None,
        };
        let mut folder = file("folder", None);
        folder.is_dir = true;
        let summary = compare_directories(
            &[file("left.txt", Some(1)), file("same.txt", Some(1)), folder],
            &[file("right.txt", Some(2)), file("same.txt", Some(9))],
        );
        let plan = summary.copy_request(&left, &right, true).unwrap();
        assert_eq!(plan.items.len(), 1);
        assert_eq!(plan.items[0].name, "left.txt");
        assert_eq!(plan.destination, right);
    }
}
