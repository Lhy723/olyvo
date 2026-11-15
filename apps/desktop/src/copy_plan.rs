//! Safe copy dialog. It previews the exact items, journals the run before the
//! first remote write, copies without overwriting, verifies the destination and
//! journals the outcome. File contents and credentials are never recorded.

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
    JournalEvent, TransferState,
};
use olyvo_journal::TransferJournal;
use olyvo_rclone::{CopyOutcome, CopyRequest, RcloneClient, RcloneError};
use std::{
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

/// Unique, sortable run id for the local journal: unix seconds + nanoseconds.
pub(crate) fn new_run_id(now: SystemTime) -> String {
    match now.duration_since(UNIX_EPOCH) {
        Ok(duration) => format!("{}-{:09}", duration.as_secs(), duration.subsec_nanos()),
        Err(_) => "0-000000000".to_owned(),
    }
}

pub(crate) fn unix_seconds(now: SystemTime) -> u64 {
    now.duration_since(UNIX_EPOCH)
        .map_or(0, |duration| duration.as_secs())
}

/// Result of the background copy pass.
pub(crate) struct CopyRun {
    pub outcomes: Vec<(usize, Option<Result<CopyOutcome, RcloneError>>)>,
    /// Set when the run could not be journaled; no remote write happened then.
    pub journal_error: Option<SharedString>,
}

/// Runs one approved copy plan.
///
/// The durable journal entry is written **before** the first remote write: a
/// copy that cannot be recorded locally does not start at all. Items whose
/// names already exist at the destination are skipped before touching the
/// adapter, because `rclone copy` would merge a conflicting directory.
#[allow(clippy::too_many_arguments)]
pub(crate) fn run_copy(
    client: &RcloneClient,
    source: &CloudPath,
    destination: &CloudPath,
    items: &[(String, bool)],
    conflicts: &[String],
    cancel: &AtomicBool,
    journal: Option<(&TransferJournal, &str)>,
    started_at: u64,
) -> CopyRun {
    let Some((journal, run_id)) = journal else {
        return CopyRun {
            outcomes: Vec::new(),
            journal_error: Some(SharedString::from(
                "无法定位本地数据目录，本次复制没有开始（不会在没有本地记录的情况下写入云端）。",
            )),
        };
    };
    let started = JournalEvent::started(run_id, started_at, source, destination, items);
    if let Err(error) = journal.append(&started) {
        return CopyRun {
            outcomes: Vec::new(),
            journal_error: Some(SharedString::from(format!(
                "无法写入本地传输记录（{error}）。为避免没有记录的操作，本次复制没有开始。"
            ))),
        };
    }

    let mut outcomes = Vec::with_capacity(items.len());
    for (index, (name, is_dir)) in items.iter().enumerate() {
        if cancel.load(Ordering::Relaxed) {
            break;
        }
        // Same-name items are skipped before touching the adapter.
        // `rclone copy` would merge a conflicting directory's contents,
        // which must not happen under the default skip policy.
        if skip_due_to_conflict(name, conflicts) {
            outcomes.push((index, None));
            continue;
        }
        let result = match (source.join(name), destination.join(name)) {
            (Ok(item_source), Ok(item_destination)) => {
                let request = CopyRequest {
                    source: item_source,
                    destination: item_destination,
                    is_dir: *is_dir,
                };
                client.copy_item(&request, cancel)
            }
            // Item names were validated when the preview was built.
            _ => Err(RcloneError::InvalidResponse),
        };
        outcomes.push((index, Some(result)));
    }

    CopyRun {
        outcomes,
        journal_error: None,
    }
}

/// Journals the terminal outcome of a run. Returns a message when it could not
/// be persisted, so the dialog can say the copy ran but is not in the log.
pub(crate) fn journal_finished(
    journal: Option<&TransferJournal>,
    job_id: Option<&str>,
    job: &CopyJob,
    verification_issues: &[String],
) -> Option<SharedString> {
    let (Some(journal), Some(job_id)) = (journal, job_id) else {
        return Some(SharedString::from(
            "无法定位本地数据目录，复制结果没有写入本地记录。",
        ));
    };
    let event = JournalEvent::finished(
        job_id,
        unix_seconds(SystemTime::now()),
        job.state,
        &job.items,
        verification_issues.to_vec(),
    );
    journal.append(&event).err().map(|error| {
        SharedString::from(format!(
            "复制结果未能写入本地传输记录（{error}）。复制本身已经执行，请核对目标位置。"
        ))
    })
}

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
    journal: Option<TransferJournal>,
    job_id: Option<String>,
    journal_error: Option<SharedString>,
}

impl CopyPlanState {
    pub fn new(
        _window: &mut Window,
        cx: &mut Context<Self>,
        source: CloudPath,
        destination: CloudPath,
        items: Vec<CopyPreviewItem>,
        on_finished: FinishedCallback,
        journal: Option<TransferJournal>,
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
            journal,
            job_id: None,
            journal_error: None,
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
        self.journal_error = None;
        self.verification_issues.clear();
        self.conflicts = preview.conflicts.clone();
        self.cancel = Arc::new(AtomicBool::new(false));
        self.running = true;
        self.cancelling = false;
        self.finished = false;
        self.job = Some(job);
        let job_id = new_run_id(SystemTime::now());
        let started_at = unix_seconds(SystemTime::now());
        self.job_id = Some(job_id.clone());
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
        let journal = self.journal.clone();
        let work = cx.background_spawn(async move {
            let client = RcloneClient::new();
            let journal = journal.as_ref().map(|journal| (journal, job_id.as_str()));
            run_copy(
                &client,
                &source,
                &destination,
                &items,
                &conflicts,
                &cancel,
                journal,
                started_at,
            )
        });
        cx.spawn(async move |this, cx| {
            let run = work.await;
            let _ = this.update_in(cx, |state, window, cx| {
                state.apply_copy_results(run, window, cx);
            });
        })
        .detach();
    }

    fn apply_copy_results(&mut self, run: CopyRun, window: &mut Window, cx: &mut Context<Self>) {
        if self.finished {
            return;
        }
        let Some(job) = self.job.as_mut() else {
            return;
        };
        if job.state != TransferState::Running {
            return;
        }

        // A run that could not be recorded locally never touched the remote;
        // report it as failed instead of pretending nothing happened.
        if let Some(message) = run.journal_error {
            self.journal_error = Some(message);
            let _ = job.fail();
            self.finish_terminal(window, cx);
            return;
        }

        let mut cancelled = self.cancel.load(Ordering::Relaxed);
        for (index, result) in run.outcomes {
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
        if let Some(job) = self.job.as_ref()
            && self.journal_error.is_none()
            && let Some(message) = journal_finished(
                self.journal.as_ref(),
                self.job_id.as_deref(),
                job,
                &self.verification_issues,
            )
        {
            self.journal_error = Some(message);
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

        if let Some(message) = &self.journal_error {
            body = body.child(
                Alert::warning("copy-plan-journal-error", message.clone()).title("本地传输记录"),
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
    journal: Option<TransferJournal>,
    on_finished: impl Fn(&mut Window, &mut App) + 'static,
) {
    let on_finished: FinishedCallback = Rc::new(on_finished);
    let state = cx
        .new(|cx| CopyPlanState::new(window, cx, source, destination, items, on_finished, journal));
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
    use super::{journal_finished, new_run_id, run_copy, skip_due_to_conflict};
    use olyvo_domain::{
        CloudPath, CopyItemStatus, CopyJob, CopyJobItem, JournalEvent, TransferState,
    };
    use olyvo_journal::TransferJournal;
    use olyvo_rclone::{CopyOutcome, RcloneClient};
    use std::{
        fs,
        path::{Path, PathBuf},
        sync::atomic::{AtomicBool, AtomicU32, Ordering},
        time::{Duration, UNIX_EPOCH},
    };

    #[test]
    fn conflicts_are_skipped_before_copying() {
        let conflicts = vec!["docs".to_owned(), "readme.txt".to_owned()];
        assert!(skip_due_to_conflict("docs", &conflicts));
        assert!(skip_due_to_conflict("readme.txt", &conflicts));
        assert!(!skip_due_to_conflict("new.txt", &conflicts));
        assert!(!skip_due_to_conflict("Docs", &conflicts));
    }

    #[test]
    fn run_ids_are_unique_and_sortable() {
        let base = UNIX_EPOCH + Duration::from_secs(1_700_000_000);
        let first = new_run_id(base);
        let second = new_run_id(base + Duration::from_nanos(1));
        assert_eq!(first, "1700000000-000000000");
        assert_eq!(second, "1700000000-000000001");
        assert!(first < second, "same-second ids must still sort");
        assert_ne!(new_run_id(base), new_run_id(base + Duration::from_secs(1)));
        // A clock before the epoch must not panic.
        assert_eq!(
            new_run_id(UNIX_EPOCH - Duration::from_secs(1)),
            "0-000000000"
        );
    }

    static COUNTER: AtomicU32 = AtomicU32::new(0);

    fn temp_dir(name: &str) -> PathBuf {
        let unique = COUNTER.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "olyvo-copy-plan-{}-{name}-{unique}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    /// Records the exact argument vector and a snapshot of the journal as it
    /// looked when the copy command ran.
    #[cfg(unix)]
    fn shim_client(dir: &Path, journal: &Path) -> RcloneClient {
        use std::os::unix::fs::PermissionsExt;
        let args = dir.join("args.txt");
        let snapshot = dir.join("journal-at-copy.txt");
        let script = dir.join("rclone");
        let body = format!(
            "#!/bin/sh\nprintf '%s\\n' \"$@\" > '{args}'\ncat '{journal}' > '{snapshot}' 2>/dev/null || true\nexit 0\n",
            args = args.display(),
            journal = journal.display(),
            snapshot = snapshot.display()
        );
        fs::write(&script, body).unwrap();
        let mut permissions = fs::metadata(&script).unwrap().permissions();
        permissions.set_mode(0o755);
        fs::set_permissions(&script, permissions).unwrap();
        RcloneClient::with_executable(script)
    }

    fn paths() -> (CloudPath, CloudPath) {
        (
            CloudPath::parse("drive:Projects").unwrap(),
            CloudPath::parse("backup:Projects").unwrap(),
        )
    }

    fn items(names: &[&str]) -> Vec<(String, bool)> {
        names
            .iter()
            .map(|name| ((*name).to_owned(), false))
            .collect()
    }

    #[cfg(unix)]
    #[test]
    fn journal_is_written_before_the_first_remote_write() {
        let dir = temp_dir("journal-first");
        let journal_path = dir.join("transfers.jsonl");
        let journal = TransferJournal::new(&journal_path);
        let client = shim_client(&dir, &journal_path);
        let (source, destination) = paths();
        let items = items(&["a.txt"]);

        let run = run_copy(
            &client,
            &source,
            &destination,
            &items,
            &[],
            &AtomicBool::new(false),
            Some((&journal, "run-1")),
            1_700_000_000,
        );

        assert!(run.journal_error.is_none());
        assert_eq!(run.outcomes.len(), 1);
        assert!(matches!(run.outcomes[0].1, Some(Ok(CopyOutcome::Copied))));

        // The shim snapshot proves the record existed *while* the copy ran.
        let at_copy = fs::read_to_string(dir.join("journal-at-copy.txt")).unwrap();
        assert!(at_copy.contains("\"event\":\"started\""));
        assert!(at_copy.contains("run-1"));
        assert!(at_copy.contains("drive:Projects"));

        // ...and the record survives afterwards as an interrupted run.
        let loaded = journal.load().unwrap();
        assert_eq!(loaded.stats.events, 1);
        let records = loaded.records();
        assert_eq!(records.len(), 1);
        assert!(records[0].is_interrupted());
        assert!(records[0].is_resumable());
        let _ = fs::remove_dir_all(&dir);
    }

    #[cfg(unix)]
    #[test]
    fn unwritable_journal_blocks_the_copy_entirely() {
        let dir = temp_dir("blocked-journal");
        // A file where the journal's parent directory should be makes the
        // append fail deterministically.
        let blocker = dir.join("blocked");
        fs::write(&blocker, b"not a directory").unwrap();
        let journal = TransferJournal::new(blocker.join("transfers.jsonl"));
        let client = shim_client(&dir, &dir.join("unused.jsonl"));
        let (source, destination) = paths();
        let items = items(&["a.txt"]);

        let run = run_copy(
            &client,
            &source,
            &destination,
            &items,
            &[],
            &AtomicBool::new(false),
            Some((&journal, "run-1")),
            1_700_000_000,
        );

        let message = run.journal_error.expect("journal failure is reported");
        assert!(message.contains("本次复制没有开始"));
        assert!(run.outcomes.is_empty());
        // Nothing reached the remote: the shim never ran.
        assert!(!dir.join("args.txt").exists());
        let _ = fs::remove_dir_all(&dir);
    }

    #[cfg(unix)]
    #[test]
    fn missing_journal_location_blocks_the_copy_entirely() {
        let dir = temp_dir("no-journal");
        let client = shim_client(&dir, &dir.join("unused.jsonl"));
        let (source, destination) = paths();
        let items = items(&["a.txt"]);

        let run = run_copy(
            &client,
            &source,
            &destination,
            &items,
            &[],
            &AtomicBool::new(false),
            None,
            1_700_000_000,
        );

        let message = run.journal_error.expect("missing journal is reported");
        assert!(message.contains("无法定位本地数据目录"));
        assert!(run.outcomes.is_empty());
        assert!(!dir.join("args.txt").exists());
        let _ = fs::remove_dir_all(&dir);
    }

    #[cfg(unix)]
    #[test]
    fn conflicting_items_are_skipped_without_calling_the_adapter() {
        let dir = temp_dir("conflicts");
        let journal_path = dir.join("transfers.jsonl");
        let journal = TransferJournal::new(&journal_path);
        let client = shim_client(&dir, &journal_path);
        let (source, destination) = paths();
        let items = items(&["a.txt", "b.txt"]);
        let conflicts = vec!["a.txt".to_owned()];

        let run = run_copy(
            &client,
            &source,
            &destination,
            &items,
            &conflicts,
            &AtomicBool::new(false),
            Some((&journal, "run-1")),
            1_700_000_000,
        );

        assert!(run.journal_error.is_none());
        assert_eq!(run.outcomes.len(), 2);
        assert!(run.outcomes[0].1.is_none(), "conflict is skipped");
        assert!(matches!(run.outcomes[1].1, Some(Ok(CopyOutcome::Copied))));

        // Only the non-conflicting item reached rclone.
        let args = fs::read_to_string(dir.join("args.txt")).unwrap();
        assert!(args.contains("backup:Projects/b.txt"));
        assert!(!args.contains("a.txt"));
        let _ = fs::remove_dir_all(&dir);
    }

    #[cfg(unix)]
    #[test]
    fn pre_cancelled_run_journals_but_copies_nothing() {
        let dir = temp_dir("precancelled");
        let journal_path = dir.join("transfers.jsonl");
        let journal = TransferJournal::new(&journal_path);
        let client = shim_client(&dir, &journal_path);
        let (source, destination) = paths();
        let items = items(&["a.txt"]);

        let run = run_copy(
            &client,
            &source,
            &destination,
            &items,
            &[],
            &AtomicBool::new(true),
            Some((&journal, "run-1")),
            1_700_000_000,
        );

        assert!(run.journal_error.is_none());
        assert!(run.outcomes.is_empty());
        assert!(!dir.join("args.txt").exists());
        // The start is still recorded so the app can explain the interruption.
        assert_eq!(journal.load().unwrap().stats.events, 1);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn finished_outcome_is_appended_to_the_journal() {
        let dir = temp_dir("finished");
        let journal = TransferJournal::new(dir.join("transfers.jsonl"));
        let (source, destination) = paths();
        let mut job = CopyJob::new(
            source,
            destination,
            vec![CopyJobItem {
                name: "a.txt".to_owned(),
                is_dir: false,
                status: CopyItemStatus::Pending,
            }],
        )
        .unwrap();
        // Mirror the dialog: the started record exists, then the outcome is
        // written when the job reaches a terminal state.
        let started = JournalEvent::started(
            "run-1",
            1_700_000_000,
            &job.source,
            &job.destination,
            &[("a.txt".to_owned(), false)],
        );
        journal.append(&started).unwrap();

        job.approve().unwrap();
        job.queue().unwrap();
        job.start().unwrap();
        job.mark_copied(0).unwrap();
        job.begin_verifying().unwrap();
        job.finish().unwrap();

        let error = journal_finished(Some(&journal), Some("run-1"), &job, &[]);
        assert!(error.is_none());

        let records = journal.load().unwrap().records();
        assert_eq!(records.len(), 1);
        assert_eq!(records[0].state, olyvo_domain::CopyRecordState::Completed);
        assert_eq!(
            records[0].finished_at,
            Some(super::unix_seconds(std::time::SystemTime::now()))
        );
        assert_eq!(records[0].counts(), (1, 0, 0, 0));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn finished_outcome_reports_a_missing_journal() {
        let (source, destination) = paths();
        let mut job = CopyJob::new(
            source,
            destination,
            vec![CopyJobItem {
                name: "a.txt".to_owned(),
                is_dir: false,
                status: CopyItemStatus::Pending,
            }],
        )
        .unwrap();
        job.approve().unwrap();
        job.queue().unwrap();
        job.start().unwrap();
        job.fail().unwrap();

        let error = journal_finished(None, Some("run-1"), &job, &[]);
        assert!(error.is_some());
        assert!(error.unwrap().contains("没有写入本地记录"));
        assert_eq!(job.state, TransferState::Failed);
    }
}
