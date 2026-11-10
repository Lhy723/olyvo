//! Safe copy dialog. It previews the exact items, runs a non-overwriting copy
//! through the rclone adapter, verifies the destination and appends a compact
//! journal line. File contents and credentials are never recorded.

use crate::ui::human_bytes;
use gpui_kit::assets::IconName;
use gpui_kit::component::{
    ActiveTheme as _, Disableable as _, Icon, Sizable as _, StyledExt as _, WindowExt as _,
    alert::Alert,
    button::{Button, ButtonVariants as _},
    h_flex,
    spinner::Spinner,
    v_flex,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use olyvo_domain::{
    CloudEntry, CloudPath, CopyItemStatus, CopyJob, CopyPreview, CopyPreviewItem, DomainError,
    TransferState,
};
use olyvo_rclone::{CopyOutcome, CopyRequest, RcloneClient, RcloneError};
use std::{
    io::Write as _,
    rc::Rc,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::{SystemTime, UNIX_EPOCH},
};

enum PlanState {
    Loading,
    Ready(CopyPreview),
    Failed {
        message: SharedString,
        retryable: bool,
    },
}

/// Called once when a copy job reaches a terminal state.
type FinishedCallback = Rc<dyn Fn(&mut Window, &mut App)>;

/// Builds the preview off the UI thread after listing the destination directory
/// to detect name conflicts, then owns the approved copy job and its progress.
struct CopyPlanState {
    source: CloudPath,
    destination: CloudPath,
    items: Vec<CopyPreviewItem>,
    state: PlanState,
    generation: u64,
    job: Option<CopyJob>,
    conflicts: Vec<String>,
    cancel: Arc<AtomicBool>,
    running: bool,
    cancelling: bool,
    finished: bool,
    action_error: Option<SharedString>,
    verification_issues: Vec<String>,
    on_finished: FinishedCallback,
}

impl CopyPlanState {
    pub fn new(
        _window: &mut Window,
        cx: &mut Context<Self>,
        source: CloudPath,
        destination: CloudPath,
        items: Vec<CopyPreviewItem>,
        on_finished: FinishedCallback,
    ) -> Self {
        let mut this = Self {
            source,
            destination,
            items,
            state: PlanState::Loading,
            generation: 0,
            job: None,
            conflicts: Vec::new(),
            cancel: Arc::new(AtomicBool::new(false)),
            running: false,
            cancelling: false,
            finished: false,
            action_error: None,
            verification_issues: Vec::new(),
            on_finished,
        };
        this.start_listing(cx);
        this
    }

    fn start_listing(&mut self, cx: &mut Context<Self>) {
        self.generation = self.generation.wrapping_add(1);
        let generation = self.generation;
        self.state = PlanState::Loading;
        self.action_error = None;
        cx.notify();

        let destination = self.destination.clone();
        let work =
            cx.background_spawn(async move { RcloneClient::new().list_directory(&destination) });
        cx.spawn(async move |this, cx| {
            let result = work.await;
            let _ = this.update(cx, |state, cx| {
                if state.generation != generation {
                    return;
                }
                state.apply_listing(result, cx);
            });
        })
        .detach();
    }

    fn apply_listing(
        &mut self,
        result: Result<Vec<CloudEntry>, RcloneError>,
        cx: &mut Context<Self>,
    ) {
        let next = match result {
            Ok(entries) => {
                let existing_names: Vec<String> =
                    entries.into_iter().map(|entry| entry.name).collect();
                match CopyPreview::new(
                    self.source.clone(),
                    self.destination.clone(),
                    std::mem::take(&mut self.items),
                    &existing_names,
                ) {
                    Ok(preview) => {
                        self.conflicts = preview.conflicts.clone();
                        PlanState::Ready(preview)
                    }
                    Err(error) => PlanState::Failed {
                        message: plan_error_message(&error),
                        retryable: false,
                    },
                }
            }
            Err(error) => PlanState::Failed {
                message: listing_error_message(&error),
                retryable: true,
            },
        };
        self.state = next;
        cx.notify();
    }

    /// Starts the approved job. Copying itself runs on the background executor;
    /// only validated, non-overwriting requests reach the adapter.
    fn start_copy(&mut self, _window: &mut Window, cx: &mut Context<Self>) {
        if self.running || self.finished || self.job.is_some() {
            return;
        }
        let preview = match &self.state {
            PlanState::Ready(preview) => preview.clone(),
            _ => return,
        };

        let mut job = CopyJob::from_preview(&preview);
        let transition = job
            .approve()
            .and_then(|()| job.queue())
            .and_then(|()| job.start());
        if let Err(error) = transition {
            self.action_error = Some(start_error_message(&error));
            cx.notify();
            return;
        }

        self.action_error = None;
        self.verification_issues.clear();
        self.conflicts = preview.conflicts.clone();
        self.cancel = Arc::new(AtomicBool::new(false));
        self.running = true;
        self.cancelling = false;
        self.finished = false;
        self.job = Some(job);
        cx.notify();

        let source = preview.source.clone();
        let destination = preview.destination.clone();
        let items: Vec<(String, bool)> = preview
            .items
            .iter()
            .map(|item| (item.name.clone(), item.is_dir))
            .collect();
        let conflicts = preview.conflicts.clone();
        let cancel = self.cancel.clone();
        let work = cx.background_spawn(async move {
            let client = RcloneClient::new();
            let mut outcomes = Vec::with_capacity(items.len());
            for (index, (name, is_dir)) in items.into_iter().enumerate() {
                if cancel.load(Ordering::Relaxed) {
                    break;
                }
                // Same-name items are skipped before touching the adapter.
                // `rclone copy` would merge a conflicting directory's contents,
                // which must not happen under the default skip policy.
                if skip_due_to_conflict(&name, &conflicts) {
                    outcomes.push((index, None));
                    continue;
                }
                let result = match (source.join(&name), destination.join(&name)) {
                    (Ok(item_source), Ok(item_destination)) => {
                        let request = CopyRequest {
                            source: item_source,
                            destination: item_destination,
                            is_dir,
                        };
                        client.copy_item(&request, &cancel)
                    }
                    // Item names were validated when the preview was built.
                    _ => Err(RcloneError::InvalidResponse),
                };
                outcomes.push((index, Some(result)));
            }
            outcomes
        });
        cx.spawn(async move |this, cx| {
            let outcomes = work.await;
            let _ = this.update_in(cx, |state, window, cx| {
                state.apply_copy_results(outcomes, window, cx);
            });
        })
        .detach();
    }

    fn apply_copy_results(
        &mut self,
        outcomes: Vec<(usize, Option<Result<CopyOutcome, RcloneError>>)>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.finished {
            return;
        }
        let Some(job) = self.job.as_mut() else {
            return;
        };
        if job.state != TransferState::Running {
            return;
        }

        let mut cancelled = self.cancel.load(Ordering::Relaxed);
        for (index, result) in outcomes {
            match result {
                None => {
                    let _ = job.mark_skipped(index);
                }
                Some(Ok(CopyOutcome::Copied)) => {
                    let _ = job.mark_copied(index);
                }
                Some(Ok(CopyOutcome::Cancelled)) => cancelled = true,
                Some(Err(_)) => {
                    let _ = job.mark_failed(index);
                }
            }
        }

        let mut terminal = false;
        if cancelled {
            let _ = job.cancel();
            terminal = true;
        } else if job.has_failures() || job.begin_verifying().is_err() {
            let _ = job.fail();
            terminal = true;
        }

        if terminal {
            self.finish_terminal(window, cx);
        } else {
            cx.notify();
            self.start_verification(cx);
        }
    }

    /// Lists the destination once and compares names, kinds and known sizes.
    fn start_verification(&mut self, cx: &mut Context<Self>) {
        let Some(job) = self.job.as_ref() else {
            return;
        };
        let destination = job.destination.clone();
        let expected: Vec<(String, bool, Option<u64>)> = match &self.state {
            PlanState::Ready(preview) => preview
                .items
                .iter()
                .zip(job.items.iter())
                .map(|(item, job_item)| {
                    // A skipped conflict keeps its original destination bytes;
                    // only successfully copied files may be size-checked.
                    let bytes = if job_item.status == CopyItemStatus::Copied {
                        item.bytes
                    } else {
                        None
                    };
                    (item.name.clone(), item.is_dir, bytes)
                })
                .collect(),
            _ => Vec::new(),
        };

        let work = cx.background_spawn(async move {
            match RcloneClient::new().list_directory(&destination) {
                Ok(entries) => {
                    let mut issues = Vec::new();
                    for (name, is_dir, bytes) in expected {
                        match entries.iter().find(|entry| entry.name == name) {
                            None => issues.push(name),
                            Some(entry) => {
                                let kind_mismatch = entry.is_dir != is_dir;
                                let size_mismatch =
                                    !is_dir && bytes.is_some() && entry.bytes != bytes;
                                if kind_mismatch || size_mismatch {
                                    issues.push(name);
                                }
                            }
                        }
                    }
                    Ok(issues)
                }
                Err(error) => Err(error),
            }
        });
        cx.spawn(async move |this, cx| {
            let report = work.await;
            let _ = this.update_in(cx, |state, window, cx| {
                state.apply_verification(report, window, cx);
            });
        })
        .detach();
    }

    fn apply_verification(
        &mut self,
        report: Result<Vec<String>, RcloneError>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.finished {
            return;
        }
        let Some(job) = self.job.as_mut() else {
            return;
        };
        if job.state != TransferState::Verifying {
            return;
        }

        let mut issues = Vec::new();
        if self.cancel.load(Ordering::Relaxed) {
            let _ = job.cancel();
        } else {
            match report {
                Ok(found) if found.is_empty() => {
                    let _ = job.finish();
                }
                Ok(found) => {
                    issues = found;
                    let _ = job.fail();
                }
                Err(_) => {
                    issues.push("无法读取目标目录".into());
                    let _ = job.fail();
                }
            }
        }

        self.verification_issues = issues;
        self.finish_terminal(window, cx);
    }

    fn request_cancel(&mut self, cx: &mut Context<Self>) {
        if !self.running || self.finished {
            return;
        }
        self.cancel.store(true, Ordering::Relaxed);
        self.cancelling = true;
        cx.notify();
    }

    fn finish_terminal(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.finished {
            return;
        }
        self.running = false;
        self.cancelling = false;
        self.finished = true;
        if let Some(job) = self.job.as_ref() {
            append_journal(job);
        }
        (self.on_finished)(window, cx);
        cx.notify();
    }
}

fn listing_error_message(error: &RcloneError) -> SharedString {
    match error {
        RcloneError::NotFound => "未检测到 rclone。请先安装 rclone，然后重试。".into(),
        RcloneError::CommandFailed(_) => {
            "无法读取目标文件夹。请检查网络连接与账号授权后重试。".into()
        }
        RcloneError::Io(_) => "无法启动 rclone。请确认 rclone 已正确安装后重试。".into(),
        RcloneError::InvalidResponse => "rclone 返回了无法识别的数据，请重试。".into(),
    }
}

fn plan_error_message(error: &DomainError) -> SharedString {
    match error {
        DomainError::SameSourceAndDestination => "无法生成复制计划：源与目标是同一个位置。".into(),
        DomainError::RecursiveCopy => {
            "无法生成复制计划：不能把文件夹复制到它自己的子文件夹。".into()
        }
        DomainError::InvalidRemote | DomainError::InvalidPath => {
            "无法生成复制计划：路径无效。".into()
        }
        DomainError::InvalidTransition => "无法生成复制计划：当前状态不允许复制。".into(),
    }
}

fn start_error_message(error: &DomainError) -> SharedString {
    match error {
        DomainError::InvalidTransition => "无法开始复制：当前状态不允许执行。".into(),
        other => plan_error_message(other),
    }
}

impl Render for CopyPlanState {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let mut body =
            v_flex()
                .w_full()
                .gap_3()
                .p_1()
                .child(paths_row(&self.source, &self.destination, cx));

        if let Some(message) = &self.action_error {
            body = body.child(
                Alert::error("copy-plan-action-error", message.clone()).title("无法开始复制"),
            );
        }

        match &self.state {
            PlanState::Loading => {
                body = body.child(
                    h_flex()
                        .items_center()
                        .gap_2()
                        .text_sm()
                        .text_color(cx.theme().muted_foreground)
                        .child(Spinner::new().small())
                        .child("正在读取目标文件夹…"),
                );
            }
            PlanState::Ready(preview) => match &self.job {
                Some(job) => {
                    body = body
                        .child(progress_section(job, self.cancelling, cx))
                        .child(job_items_section(job, cx));
                    if self.finished {
                        body = body.child(summary_alert(job, &self.verification_issues));
                    }
                }
                None => {
                    body = body
                        .child(plan_stats(preview, cx))
                        .child(items_section(preview, cx))
                        .when(preview.has_conflicts(), |this| {
                            this.child(
                                Alert::warning(
                                    "copy-plan-conflicts",
                                    format!(
                                        "目标位置已存在以下同名项：{}。默认跳过同名文件（不会覆盖）。",
                                        preview.conflicts.join("、")
                                    ),
                                )
                                .title("发现同名项"),
                            )
                        })
                        .child(
                            Alert::info(
                                "copy-plan-safety",
                                "复制只写入目标位置；默认跳过同名文件（不会覆盖），不会删除或移动任何文件。",
                            )
                            .title("不覆盖、不删除"),
                        );
                }
            },
            PlanState::Failed { message, retryable } => {
                body = body.child(
                    Alert::error("copy-plan-error", message.clone()).title("无法生成复制计划"),
                );
                if *retryable {
                    body = body.child(
                        Button::new("copy-plan-retry")
                            .primary()
                            .icon(IconName::RefreshCw)
                            .label("重试")
                            .on_click(cx.listener(|this, _, _, cx| this.start_listing(cx))),
                    );
                }
            }
        }

        body
    }
}

/// The dialog footer changes with the transfer lifecycle. It observes the plan
/// entity so the action set stays in sync without rebuilding the dialog.
struct CopyPlanFooter {
    state: Entity<CopyPlanState>,
    _subscription: Subscription,
}

impl CopyPlanFooter {
    fn new(state: Entity<CopyPlanState>, cx: &mut Context<Self>) -> Self {
        let subscription = cx.observe(&state, |_, _, cx| cx.notify());
        Self {
            state,
            _subscription: subscription,
        }
    }

    fn start_copy(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.state
            .update(cx, |state, cx| state.start_copy(window, cx));
    }

    fn cancel_copy(&mut self, cx: &mut Context<Self>) {
        self.state.update(cx, |state, cx| state.request_cancel(cx));
    }
}

impl Render for CopyPlanFooter {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let (running, finished, cancelling, ready, has_job) = {
            let state = self.state.read(cx);
            (
                state.running,
                state.finished,
                state.cancelling,
                matches!(&state.state, PlanState::Ready(_)),
                state.job.is_some(),
            )
        };

        let mut row = h_flex().w_full().justify_end().gap_2();
        if running {
            let mut cancel = Button::new("copy-plan-cancel")
                .danger()
                .icon(IconName::X)
                .label(if cancelling {
                    "正在取消…"
                } else {
                    "取消复制"
                })
                .disabled(cancelling);
            if !cancelling {
                cancel = cancel.on_click(cx.listener(|this, _, _, cx| this.cancel_copy(cx)));
            }
            row = row.child(cancel);
        } else if finished {
            row = row.child(close_button());
        } else {
            row = row.child(
                Button::new("copy-plan-start")
                    .primary()
                    .icon(IconName::Copy)
                    .label("开始复制")
                    .disabled(!ready || has_job)
                    .on_click(cx.listener(|this, _, window, cx| this.start_copy(window, cx))),
            );
            row = row.child(close_button());
        }

        row
    }
}

fn close_button() -> Button {
    Button::new("copy-plan-close")
        .label("关闭")
        .on_click(|_, window, cx| window.close_dialog(cx))
}

fn paths_row(source: &CloudPath, destination: &CloudPath, cx: &App) -> Div {
    h_flex()
        .w_full()
        .min_w_0()
        .items_center()
        .gap_2()
        .child(path_chip("源", source, cx))
        .child(
            Icon::new(IconName::ArrowRight)
                .small()
                .text_color(cx.theme().muted_foreground),
        )
        .child(path_chip("目标", destination, cx))
}

fn path_chip(label: &'static str, path: &CloudPath, cx: &App) -> Div {
    v_flex()
        .flex_1()
        .min_w_0()
        .gap_1()
        .child(
            div()
                .text_xs()
                .text_color(cx.theme().muted_foreground)
                .child(label),
        )
        .child(
            div()
                .w_full()
                .min_w_0()
                .truncate()
                .px_2()
                .py_1()
                .rounded(cx.theme().radius)
                .border_1()
                .border_color(cx.theme().border)
                .bg(cx.theme().muted)
                .font_family(cx.theme().mono_font_family.clone())
                .text_xs()
                .text_color(cx.theme().foreground)
                .child(SharedString::from(path.to_string())),
        )
}

fn plan_stats(preview: &CopyPreview, cx: &App) -> Div {
    h_flex()
        .w_full()
        .items_end()
        .gap_4()
        .child(stat(
            "文件",
            SharedString::from(preview.file_count().to_string()),
            cx,
        ))
        .child(stat(
            "文件夹",
            SharedString::from(preview.folder_count().to_string()),
            cx,
        ))
        .child(div().flex_1())
        .child(stat(
            "总大小",
            preview
                .total_bytes
                .map(human_bytes)
                .unwrap_or_else(|| SharedString::from("大小未知")),
            cx,
        ))
}

/// Lists every selected item with its exact source path.
fn items_section(preview: &CopyPreview, cx: &App) -> Div {
    let mut list = v_flex().w_full().gap_1();
    for item in &preview.items {
        let (icon, color) = if item.is_dir {
            (IconName::Folder, cx.theme().primary)
        } else {
            (IconName::File, cx.theme().muted_foreground)
        };
        let source_path = item_source_path(&preview.source, &item.name);
        let mut row = h_flex()
            .w_full()
            .min_w_0()
            .items_center()
            .gap_2()
            .py_1()
            .child(Icon::new(icon).small().text_color(color))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .font_family(cx.theme().mono_font_family.clone())
                    .text_xs()
                    .text_color(cx.theme().foreground)
                    .child(source_path),
            );
        if !item.is_dir
            && let Some(bytes) = item.bytes
        {
            row = row.child(
                div()
                    .flex_shrink_0()
                    .text_xs()
                    .text_color(cx.theme().muted_foreground)
                    .child(human_bytes(bytes)),
            );
        }
        list = list.child(row);
    }

    v_flex()
        .w_full()
        .gap_1()
        .child(
            div()
                .text_sm()
                .font_semibold()
                .text_color(cx.theme().foreground)
                .child("复制项目"),
        )
        .child(list)
}

fn progress_section(job: &CopyJob, cancelling: bool, cx: &App) -> Div {
    let (done, total) = job.progress();
    let mut row = h_flex()
        .w_full()
        .items_center()
        .gap_2()
        .text_sm()
        .text_color(cx.theme().foreground)
        .child(SharedString::from(format!("已处理 {done}/{total}")));

    if cancelling {
        row = row
            .child(Spinner::new().small())
            .child(div().text_color(cx.theme().warning).child("正在取消…"));
    } else if job.state == TransferState::Verifying {
        row = row.child(Spinner::new().small()).child(
            div()
                .text_color(cx.theme().muted_foreground)
                .child("正在校验复制结果…"),
        );
    } else if job.state == TransferState::Running {
        row = row.child(Spinner::new().small()).child(
            div()
                .text_color(cx.theme().muted_foreground)
                .child("正在复制…"),
        );
    }

    row
}

/// Per-item result rows while the job runs or after it finishes.
fn job_items_section(job: &CopyJob, cx: &App) -> Div {
    let mut list = v_flex().w_full().gap_1();
    for item in &job.items {
        let (icon, color, label) = match item.status {
            CopyItemStatus::Pending => (
                IconName::CircleDashed,
                cx.theme().muted_foreground,
                "等待中",
            ),
            CopyItemStatus::Copied => (IconName::CircleCheck, cx.theme().success, "已复制"),
            CopyItemStatus::Skipped => (IconName::CircleMinus, cx.theme().warning, "已跳过"),
            CopyItemStatus::Failed => (IconName::CircleX, cx.theme().danger, "失败"),
        };
        list = list.child(
            h_flex()
                .w_full()
                .min_w_0()
                .items_center()
                .gap_2()
                .py_1()
                .child(Icon::new(icon).small().text_color(color))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .font_family(cx.theme().mono_font_family.clone())
                        .text_xs()
                        .text_color(cx.theme().foreground)
                        .child(item_source_path(&job.source, &item.name)),
                )
                .child(
                    div()
                        .flex_shrink_0()
                        .text_xs()
                        .text_color(color)
                        .child(label),
                ),
        );
    }

    v_flex()
        .w_full()
        .gap_1()
        .child(
            div()
                .text_sm()
                .font_semibold()
                .text_color(cx.theme().foreground)
                .child("复制项目"),
        )
        .child(list)
}

fn summary_alert(job: &CopyJob, issues: &[String]) -> Alert {
    let (copied, skipped, failed) = job_counts(job);
    let suffix = if issues.is_empty() {
        String::new()
    } else {
        format!("（校验未通过：{}）", issues.join("、"))
    };

    match job.state {
        TransferState::Completed if skipped > 0 => Alert::warning(
            "copy-plan-summary",
            format!("复制完成：已复制 {copied} 项，跳过 {skipped} 项（同名文件未覆盖）。"),
        )
        .title("复制完成"),
        TransferState::Completed => Alert::success(
            "copy-plan-summary",
            format!("复制完成：已复制 {copied} 项。"),
        )
        .title("复制完成"),
        TransferState::Cancelled => {
            let (done, total) = job.progress();
            Alert::warning(
                "copy-plan-summary",
                format!(
                    "已取消：已复制 {copied} 项，跳过 {skipped} 项，失败 {failed} 项，待处理 {} 项。",
                    total.saturating_sub(done)
                ),
            )
            .title("已取消")
        }
        TransferState::Failed => Alert::error(
            "copy-plan-summary",
            format!("已复制 {copied} 项，跳过 {skipped} 项，失败 {failed} 项{suffix}"),
        )
        .title("复制未完成"),
        _ => Alert::info(
            "copy-plan-summary",
            format!("已复制 {copied} 项，跳过 {skipped} 项，失败 {failed} 项。"),
        )
        .title("复制状态"),
    }
}

fn job_counts(job: &CopyJob) -> (usize, usize, usize) {
    let copied = job
        .items
        .iter()
        .filter(|item| item.status == CopyItemStatus::Copied)
        .count();
    let skipped = job
        .items
        .iter()
        .filter(|item| item.status == CopyItemStatus::Skipped)
        .count();
    let failed = job
        .items
        .iter()
        .filter(|item| item.status == CopyItemStatus::Failed)
        .count();
    (copied, skipped, failed)
}

/// Best-effort local audit trail. Never contains contents or credentials.
fn append_journal(job: &CopyJob) {
    let Some(home) = std::env::var_os("HOME") else {
        return;
    };
    let directory = std::path::PathBuf::from(home)
        .join("Library")
        .join("Application Support")
        .join("Olyvo");
    if std::fs::create_dir_all(&directory).is_err() {
        return;
    }
    let Ok(mut file) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(directory.join("jobs.log"))
    else {
        return;
    };

    let (copied, skipped, failed) = job_counts(job);
    let timestamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |duration| duration.as_secs());
    let _ = writeln!(
        file,
        "{timestamp}\tcopy\tsource={}\tdestination={}\ttotal={}\tcopied={copied}\tskipped={skipped}\tfailed={failed}\tstate={:?}",
        job.source,
        job.destination,
        job.items.len(),
        job.state
    );
}

fn item_source_path(source: &CloudPath, name: &str) -> SharedString {
    match source.join(name) {
        Ok(path) => SharedString::from(path.to_string()),
        Err(_) => SharedString::from(format!("{source}/{name}")),
    }
}

fn stat(label: &'static str, value: SharedString, cx: &App) -> Div {
    v_flex()
        .gap_1()
        .child(
            div()
                .text_xs()
                .text_color(cx.theme().muted_foreground)
                .child(label),
        )
        .child(
            div()
                .text_sm()
                .font_semibold()
                .text_color(cx.theme().foreground)
                .child(value),
        )
}

/// Opens the copy confirmation dialog. The dialog itself is the approval step:
/// it lists the exact source, destination and items before anything runs.
pub fn open_copy_plan(
    window: &mut Window,
    cx: &mut App,
    source: CloudPath,
    destination: CloudPath,
    items: Vec<CopyPreviewItem>,
    on_finished: impl Fn(&mut Window, &mut App) + 'static,
) {
    let on_finished: FinishedCallback = Rc::new(on_finished);
    let state =
        cx.new(|cx| CopyPlanState::new(window, cx, source, destination, items, on_finished));
    let footer = cx.new(|cx| CopyPlanFooter::new(state.clone(), cx));
    window.open_dialog(cx, move |dialog, _window, _cx| {
        dialog
            .title("复制")
            .w(px(560.))
            .child(state.clone())
            .footer(footer.clone())
    });
}

/// Same-name items are skipped before any adapter call: `rclone copy` would
/// merge a conflicting directory's contents, violating the skip policy.
fn skip_due_to_conflict(name: &str, conflicts: &[String]) -> bool {
    conflicts.iter().any(|conflict| conflict == name)
}

#[cfg(test)]
mod tests {
    use super::skip_due_to_conflict;

    #[test]
    fn conflicts_are_skipped_before_copying() {
        let conflicts = vec!["docs".to_owned(), "readme.txt".to_owned()];
        assert!(skip_due_to_conflict("docs", &conflicts));
        assert!(skip_due_to_conflict("readme.txt", &conflicts));
        assert!(!skip_due_to_conflict("new.txt", &conflicts));
        assert!(!skip_due_to_conflict("Docs", &conflicts));
    }
}
