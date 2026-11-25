//! Two-step safe copy approval modal (`CopySheet`).
//!
//! Replaces legacy `destination_picker.rs` and `copy_plan.rs` with a unified
//! two-step state machine:
//! - [`Step::PickDestination`]: Browses configured remotes and subfolders off
//!   the UI thread, disabling cross-config targets (`app/*` vs imported/OAuth)
//!   with an explicit policy explanation.
//! - [`Step::PlanAndApprove`]: Runs read-only `transfer_service::plan_remote`
//!   off the UI thread with a generation + [`CancelToken`] guard, displays
//!   expanded file/empty-dir/conflict counts, M35 probed verification level,
//!   and one crisp non-destructive safety callout before handing the approved
//!   plan to `TransferService`.
//!
//! Dropping `CopySheet` cancels ONLY the read-only planning pass, never an
//! approved background transfer.

#![allow(dead_code)]

use crate::services::transfer_service::{self, PlanFailure, TransferCapabilities, TransferRequest};
use crate::theme::palette::{Palette, tabular_figures};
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
use olyvo_domain::{CloudPath, CopyPreviewItem};
use olyvo_transfer::{ApprovedTransfer, CancelToken, TransferPlan};
use std::rc::Rc;

/// Exact single-place non-destructive copy policy callout (spec §5.3.9).
pub(crate) const SAFETY_POLICY_NOTICE: &str = "安全策略：默认跳过同名文件，绝不覆盖或删除原文件。";

/// Cross-config copy rejection reason shown in Step 1.
pub(crate) const CROSS_CONFIG_REASON: &str =
    "配置来源不同（应用独立配置与导入配置暂不支持跨源直接复制）";

/// Same-location rejection reason shown in Step 1.
pub(crate) const SAME_LOCATION_REASON: &str = "目标位置不能与来源相同";

/// Two-step state machine for the copy modal.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Step {
    PickDestination,
    PlanAndApprove,
}

/// Pure compatibility check between a copy source and a candidate destination.
///
/// Rejects cross-config pairs (`app/*` vs imported/OAuth) and identical
/// source/destination locations with user-facing explanations.
pub(crate) fn is_destination_compatible(
    source: &CloudPath,
    candidate: &CloudPath,
) -> Result<(), &'static str> {
    if source.is_app_owned() != candidate.is_app_owned() {
        return Err(CROSS_CONFIG_REASON);
    }
    if source == candidate {
        return Err(SAME_LOCATION_REASON);
    }
    Ok(())
}

/// Determines the initial step when opening `CopySheet`.
///
/// Two-pane triggers pass `Some(opposite_pane_path)`; when compatible with
/// `source`, the sheet skips Step 1 and opens directly in [`Step::PlanAndApprove`]
/// with a `"更改目标"` back action. Single-pane, `⌘K`, Recent, Inspector, and
/// incompatible prefills start in [`Step::PickDestination`].
pub(crate) fn initial_copy_step(
    source: &CloudPath,
    prefilled_destination: Option<&CloudPath>,
) -> Step {
    match prefilled_destination {
        Some(dest) if is_destination_compatible(source, dest).is_ok() => Step::PlanAndApprove,
        _ => Step::PickDestination,
    }
}

/// Hands an approved transfer plan to the app-owned `TransferService`.
pub(crate) type ApproveTransferHandler = Rc<
    dyn Fn(
        ApprovedTransfer,
        TransferCapabilities,
        &mut Window,
        &mut App,
    ) -> Result<(), SharedString>,
>;

enum FoldersState {
    Idle,
    Loading,
    Ready(Vec<CloudPath>),
    Failed,
}

enum PlanState {
    Loading,
    Ready(TransferPlan, TransferCapabilities),
    Failed {
        message: SharedString,
        retryable: bool,
    },
}

pub(crate) struct CopySheet {
    source: CloudPath,
    items: Vec<CopyPreviewItem>,
    accounts: Vec<CloudPath>,
    step: Step,
    picker_location: Option<CloudPath>,
    folders: FoldersState,
    folder_generation: u64,
    destination: Option<CloudPath>,
    plan_state: PlanState,
    /// Cancels only the read-only planning pass, never an approved transfer.
    plan_cancel: CancelToken,
    plan_generation: u64,
    action_error: Option<SharedString>,
    journal_available: bool,
    on_approve: ApproveTransferHandler,
}

impl CopySheet {
    fn new(
        source: CloudPath,
        items: Vec<CopyPreviewItem>,
        remotes: Vec<String>,
        prefilled_destination: Option<CloudPath>,
        journal_available: bool,
        on_approve: ApproveTransferHandler,
        cx: &mut Context<Self>,
    ) -> Self {
        let mut accounts: Vec<CloudPath> = remotes
            .iter()
            .filter_map(|name| CloudPath::root(name).ok())
            .collect();
        if let Ok(source_root) = CloudPath::root(source.remote())
            && !accounts
                .iter()
                .any(|root| root.remote() == source_root.remote())
        {
            accounts.push(source_root);
        }
        if let Some(prefill) = &prefilled_destination
            && let Ok(prefill_root) = CloudPath::root(prefill.remote())
            && !accounts
                .iter()
                .any(|root| root.remote() == prefill_root.remote())
        {
            accounts.push(prefill_root);
        }

        let step = initial_copy_step(&source, prefilled_destination.as_ref());
        let mut this = Self {
            source,
            items,
            accounts,
            step,
            picker_location: None,
            folders: FoldersState::Idle,
            folder_generation: 0,
            destination: None,
            plan_state: PlanState::Loading,
            plan_cancel: CancelToken::new(),
            plan_generation: 0,
            action_error: None,
            journal_available,
            on_approve,
        };

        match step {
            Step::PlanAndApprove => {
                if let Some(dest) = prefilled_destination {
                    this.picker_location = Some(dest.clone());
                    this.destination = Some(dest);
                    this.start_planning(cx);
                }
            }
            Step::PickDestination => {
                if let Some(dest) = prefilled_destination
                    && dest.is_app_owned() == this.source.is_app_owned()
                {
                    this.visit_location(dest, cx);
                }
            }
        }
        this
    }

    fn visit_location(&mut self, path: CloudPath, cx: &mut Context<Self>) {
        if path.is_app_owned() != self.source.is_app_owned() {
            return;
        }
        self.picker_location = Some(path.clone());
        self.folders = FoldersState::Loading;
        self.folder_generation = self.folder_generation.wrapping_add(1);
        let generation = self.folder_generation;
        cx.notify();

        let target = path.clone();
        let work = cx.background_spawn(async move {
            crate::infra::rclone_backend::list_location(&target).map(|rows| {
                rows.into_iter()
                    .filter(|row| row.is_dir)
                    .filter_map(|row| target.join(&row.name).ok())
                    .collect::<Vec<CloudPath>>()
            })
        });
        cx.spawn(async move |this, cx| {
            let result = work.await;
            let _ = this.update(cx, |sheet, cx| {
                if sheet.folder_generation != generation
                    || sheet.picker_location.as_ref() != Some(&path)
                {
                    return;
                }
                sheet.folders = match result {
                    Ok(folders) => FoldersState::Ready(folders),
                    Err(_) => FoldersState::Failed,
                };
                cx.notify();
            });
        })
        .detach();
    }

    fn clear_picker_location(&mut self, cx: &mut Context<Self>) {
        self.folder_generation = self.folder_generation.wrapping_add(1);
        self.picker_location = None;
        self.folders = FoldersState::Idle;
        cx.notify();
    }

    fn can_advance_to_plan(&self) -> bool {
        self.picker_location
            .as_ref()
            .is_some_and(|loc| is_destination_compatible(&self.source, loc).is_ok())
            && matches!(self.folders, FoldersState::Ready(_))
    }

    fn advance_to_plan(&mut self, cx: &mut Context<Self>) {
        let Some(destination) = self.picker_location.clone() else {
            return;
        };
        if is_destination_compatible(&self.source, &destination).is_err() {
            return;
        }
        self.destination = Some(destination);
        self.step = Step::PlanAndApprove;
        self.start_planning(cx);
    }

    fn return_to_pick_destination(&mut self, cx: &mut Context<Self>) {
        self.plan_cancel.cancel();
        self.plan_generation = self.plan_generation.wrapping_add(1);
        self.step = Step::PickDestination;
        self.action_error = None;
        if let Some(location) = self.picker_location.clone() {
            if !matches!(self.folders, FoldersState::Ready(_)) {
                self.visit_location(location, cx);
                return;
            }
        } else if let Some(destination) = self.destination.clone() {
            self.visit_location(destination, cx);
            return;
        }
        cx.notify();
    }

    fn start_planning(&mut self, cx: &mut Context<Self>) {
        let Some(destination) = self.destination.clone() else {
            return;
        };
        self.plan_cancel.cancel();
        self.plan_generation = self.plan_generation.wrapping_add(1);
        let generation = self.plan_generation;
        self.plan_cancel = CancelToken::new();
        let cancel = self.plan_cancel.clone();
        self.plan_state = PlanState::Loading;
        self.action_error = None;
        cx.notify();

        let request = TransferRequest {
            source: self.source.clone(),
            destination,
            items: self.items.clone(),
        };
        let work =
            cx.background_spawn(async move { transfer_service::plan_remote(&request, &cancel) });
        cx.spawn(async move |this, cx| {
            let result = work.await;
            let _ = this.update(cx, |sheet, cx| {
                if sheet.plan_generation != generation {
                    return;
                }
                sheet.apply_plan(result, cx);
            });
        })
        .detach();
    }

    fn apply_plan(
        &mut self,
        result: Result<transfer_service::PlanOutcome, PlanFailure>,
        cx: &mut Context<Self>,
    ) {
        self.plan_state = match result {
            Ok(transfer_service::PlanOutcome { plan, capabilities }) => {
                PlanState::Ready(plan, capabilities)
            }
            Err(PlanFailure::Cancelled) => PlanState::Failed {
                message: SharedString::from("已取消读取，没有写入任何文件。"),
                retryable: true,
            },
            Err(PlanFailure::Message(message)) => PlanState::Failed {
                message: SharedString::from(message),
                retryable: true,
            },
        };
        cx.notify();
    }

    fn cancel_planning(&mut self, cx: &mut Context<Self>) {
        if matches!(self.plan_state, PlanState::Loading) {
            self.plan_cancel.cancel();
            self.plan_generation = self.plan_generation.wrapping_add(1);
            self.plan_state = PlanState::Failed {
                message: SharedString::from("已取消读取，没有写入任何文件。"),
                retryable: true,
            };
            cx.notify();
        }
    }

    fn approve(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let PlanState::Ready(plan, capabilities) =
            std::mem::replace(&mut self.plan_state, PlanState::Loading)
        else {
            return;
        };
        let approved = plan.approve();
        match (self.on_approve)(approved, capabilities, window, cx) {
            Ok(()) => window.close_dialog(cx),
            Err(message) => {
                self.action_error = Some(message.clone());
                self.plan_state = PlanState::Failed {
                    message,
                    retryable: true,
                };
                cx.notify();
            }
        }
    }

    fn render_pick_destination(&self, palette: &Palette, cx: &mut Context<Self>) -> Div {
        let mono = cx.theme().mono_font_family.clone();
        let mut body = v_flex().w_full().gap_3().p_1().child(
            h_flex()
                .w_full()
                .min_w_0()
                .items_center()
                .justify_between()
                .gap_2()
                .px_3()
                .py_2()
                .rounded(px(8.))
                .border_1()
                .border_color(palette.border)
                .bg(palette.elevated_bg)
                .child(
                    h_flex()
                        .flex_1()
                        .min_w_0()
                        .items_center()
                        .gap_2()
                        .child(
                            div()
                                .flex_shrink_0()
                                .text_xs()
                                .text_color(palette.text_muted)
                                .child("来源"),
                        )
                        .child(
                            div()
                                .min_w_0()
                                .truncate()
                                .font_family(mono.clone())
                                .text_xs()
                                .text_color(palette.text)
                                .child(SharedString::from(self.source.to_string())),
                        ),
                )
                .child(
                    div()
                        .flex_shrink_0()
                        .font_features(tabular_figures())
                        .text_xs()
                        .text_color(palette.text_muted)
                        .child(SharedString::from(format!("已选 {} 项", self.items.len()))),
                ),
        );

        if let Some(current_path) = self.picker_location.clone() {
            let parent = (!current_path.is_root()).then(|| current_path.parent());
            let compatibility_err = is_destination_compatible(&self.source, &current_path).err();

            body = body.child(
                h_flex()
                    .w_full()
                    .min_w_0()
                    .items_center()
                    .justify_between()
                    .gap_2()
                    .child(
                        Button::new("copy-sheet-picker-back")
                            .ghost()
                            .small()
                            .icon(IconName::ArrowLeft)
                            .label(if parent.is_some() {
                                "上一级"
                            } else {
                                "切换目标云盘"
                            })
                            .accessibility_label(if parent.is_some() {
                                "返回上一级"
                            } else {
                                "切换目标云盘"
                            })
                            .on_click(cx.listener(move |this, _, _, cx| {
                                if let Some(parent_path) = &parent {
                                    this.visit_location(parent_path.clone(), cx);
                                } else {
                                    this.clear_picker_location(cx);
                                }
                            })),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .px_2()
                            .py_1()
                            .rounded(px(6.))
                            .border_1()
                            .border_color(palette.border)
                            .bg(palette.elevated_bg)
                            .font_family(mono.clone())
                            .text_xs()
                            .text_color(palette.text)
                            .child(SharedString::from(current_path.to_string())),
                    ),
            );

            if let Some(reason) = compatibility_err {
                body = body.child(
                    h_flex()
                        .w_full()
                        .items_center()
                        .gap_2()
                        .px_3()
                        .py_2()
                        .rounded(px(8.))
                        .border_1()
                        .border_color(palette.amber.opacity(0.35))
                        .bg(palette.amber_soft)
                        .text_xs()
                        .text_color(palette.amber)
                        .child(Icon::new(IconName::Info).small().text_color(palette.amber))
                        .child(SharedString::from(format!(
                            "{reason}；请选择子文件夹或切换其他目标云盘。"
                        ))),
                );
            }

            let mut folder_list = v_flex()
                .id("copy-sheet-destination-folders")
                .w_full()
                .max_h(px(260.))
                .overflow_y_scroll()
                .gap_1()
                .p_1()
                .rounded(px(8.))
                .border_1()
                .border_color(palette.border)
                .bg(palette.card_bg);

            match &self.folders {
                FoldersState::Idle | FoldersState::Loading => {
                    folder_list = folder_list.child(
                        h_flex()
                            .w_full()
                            .items_center()
                            .gap_2()
                            .p_3()
                            .text_xs()
                            .text_color(palette.text_muted)
                            .child(Spinner::new().small())
                            .child("正在读取文件夹…"),
                    );
                }
                FoldersState::Ready(folders) => {
                    if folders.is_empty() {
                        folder_list = folder_list.child(
                            div()
                                .p_3()
                                .text_xs()
                                .text_color(palette.text_muted)
                                .child("此位置没有子文件夹，可直接将当前目录作为目标位置。"),
                        );
                    } else {
                        for folder in folders {
                            let folder_name = folder
                                .relative_path()
                                .rsplit('/')
                                .next()
                                .unwrap_or_default()
                                .to_owned();
                            let target = folder.clone();
                            folder_list =
                                folder_list.child(
                                    Button::new(SharedString::from(format!(
                                        "copy-dest-folder-{}",
                                        folder
                                    )))
                                    .ghost()
                                    .small()
                                    .w_full()
                                    .icon(IconName::Folder)
                                    .accessibility_label(format!("打开文件夹 {folder_name}"))
                                    .label(folder_name)
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.visit_location(target.clone(), cx);
                                    })),
                                );
                        }
                    }
                }
                FoldersState::Failed => {
                    let retry_path = current_path.clone();
                    folder_list = folder_list.child(
                        v_flex()
                            .w_full()
                            .gap_2()
                            .p_2()
                            .child(Alert::warning(
                                "copy-sheet-folder-error",
                                "无法读取此位置。可以重试或返回选择其他文件夹。",
                            ))
                            .child(
                                Button::new("copy-sheet-folder-retry")
                                    .small()
                                    .icon(IconName::RefreshCw)
                                    .label("重新读取")
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.visit_location(retry_path.clone(), cx);
                                    })),
                            ),
                    );
                }
            }

            body = body.child(folder_list);
        } else {
            body = body.child(
                div()
                    .text_xs()
                    .font_semibold()
                    .text_color(palette.text_muted)
                    .child("第一步：选择兼容的目标云盘与目录"),
            );

            let mut remote_list = v_flex()
                .id("copy-sheet-destination-remotes")
                .w_full()
                .max_h(px(280.))
                .overflow_y_scroll()
                .gap_1()
                .p_1()
                .rounded(px(8.))
                .border_1()
                .border_color(palette.border)
                .bg(palette.card_bg);

            if self.accounts.is_empty() {
                remote_list = remote_list.child(
                    div()
                        .p_3()
                        .text_xs()
                        .text_color(palette.text_muted)
                        .child("暂无可用目标云盘。"),
                );
            } else {
                for root in &self.accounts {
                    let display = olyvo_domain::account_label(root.remote());
                    let scope_compatible = root.is_app_owned() == self.source.is_app_owned();
                    let label = if scope_compatible {
                        format!("{display} ({})", root.remote())
                    } else {
                        format!("{display} ({}) · {CROSS_CONFIG_REASON}", root.remote())
                    };
                    let target = root.clone();
                    remote_list = remote_list.child(
                        Button::new(SharedString::from(format!("copy-dest-remote-{}", root)))
                            .ghost()
                            .small()
                            .w_full()
                            .icon(IconName::Cloud)
                            .accessibility_label(format!("选择目标云盘 {display}"))
                            .label(label)
                            .disabled(!scope_compatible)
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.visit_location(target.clone(), cx);
                            })),
                    );
                }
            }

            body = body.child(remote_list);
        }

        body
    }

    fn render_plan_and_approve(&self, palette: &Palette, cx: &mut Context<Self>) -> Div {
        let destination = self.destination.as_ref().unwrap_or(&self.source).clone();

        let mut body = v_flex().w_full().gap_3().p_1().child(
            h_flex()
                .w_full()
                .min_w_0()
                .items_end()
                .gap_2()
                .child(paths_row(&self.source, &destination, palette, cx))
                .child(
                    Button::new("copy-sheet-change-target")
                        .ghost()
                        .small()
                        .icon(IconName::Folder)
                        .label("更改目标")
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.return_to_pick_destination(cx);
                        })),
                ),
        );

        if !self.journal_available {
            body = body.child(
                Alert::error(
                    "copy-sheet-no-journal",
                    "无法定位本地数据目录，复制不可用：没有本地记录就不会写入云端。请检查 HOME 环境变量后重启应用。",
                )
                .title("无法写入本地记录"),
            );
        }

        if let Some(message) = &self.action_error {
            body = body.child(
                Alert::error("copy-sheet-action-error", message.clone()).title("无法开始复制"),
            );
        }

        match &self.plan_state {
            PlanState::Loading => {
                body = body
                    .child(
                        h_flex()
                            .items_center()
                            .gap_2()
                            .text_sm()
                            .text_color(palette.text_muted)
                            .child(Spinner::new().small())
                            .child("正在读取源与目标位置，生成逐文件清单…"),
                    )
                    .child(
                        div()
                            .text_xs()
                            .text_color(palette.text_subtle)
                            .child("这一步只读取，不会写入、覆盖或删除任何文件。"),
                    );
            }
            PlanState::Ready(plan, capabilities) => {
                body = body
                    .child(plan_stats(plan, palette))
                    .child(safety_policy_banner(palette))
                    .child(capability_section(capabilities, palette))
                    .child(roots_section(plan, palette, cx))
                    .when(!plan.manifest().conflicts().is_empty(), |this| {
                        let conflicts = plan.manifest().conflicts();
                        this.child(
                            Alert::warning(
                                "copy-sheet-conflicts",
                                format!(
                                    "目标位置已存在 {} 个同名项（例如 {}）。这些项会跳过，不会覆盖。",
                                    conflicts.len(),
                                    summarize_paths(&conflicts),
                                ),
                            )
                            .title("发现同名项"),
                        )
                    })
                    .when(!plan.issues().is_empty(), |this| {
                        let paths: Vec<&str> = plan
                            .issues()
                            .iter()
                            .map(|issue| issue.path.as_str())
                            .collect();
                        this.child(
                            Alert::warning(
                                "copy-sheet-issues",
                                format!(
                                    "{} 个项目已存在或受阻（{}），不会覆盖。",
                                    paths.len(),
                                    summarize_paths(&paths),
                                ),
                            )
                            .title("部分项目不会写入"),
                        )
                    });
            }
            PlanState::Failed { message, retryable } => {
                body = body.child(
                    Alert::error("copy-sheet-plan-error", message.clone())
                        .title("无法生成复制清单"),
                );
                if *retryable {
                    body = body.child(
                        h_flex().gap_2().child(
                            Button::new("copy-sheet-retry-plan")
                                .primary()
                                .small()
                                .icon(IconName::RefreshCw)
                                .label("重新读取")
                                .on_click(cx.listener(|this, _, _, cx| this.start_planning(cx))),
                        ),
                    );
                }
            }
        }

        body
    }
}

impl Drop for CopySheet {
    fn drop(&mut self) {
        // Closing CopySheet cancels ONLY the read-only planning pass, never a
        // running transfer in TransferService.
        self.plan_cancel.cancel();
    }
}

impl Render for CopySheet {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let palette = Palette::current(cx);
        match self.step {
            Step::PickDestination => self.render_pick_destination(&palette, cx),
            Step::PlanAndApprove => self.render_plan_and_approve(&palette, cx),
        }
    }
}

struct CopySheetFooter {
    state: Entity<CopySheet>,
    _subscription: Subscription,
}

impl CopySheetFooter {
    fn new(state: Entity<CopySheet>, cx: &mut Context<Self>) -> Self {
        let subscription = cx.observe(&state, |_, _, cx| cx.notify());
        Self {
            state,
            _subscription: subscription,
        }
    }
}

impl Render for CopySheetFooter {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let (step, can_advance, loading, ready, retryable, journal_available) = {
            let sheet = self.state.read(cx);
            (
                sheet.step,
                sheet.can_advance_to_plan(),
                matches!(sheet.plan_state, PlanState::Loading),
                matches!(sheet.plan_state, PlanState::Ready(_, _)),
                matches!(
                    sheet.plan_state,
                    PlanState::Failed {
                        retryable: true,
                        ..
                    }
                ),
                sheet.journal_available,
            )
        };

        let mut row = h_flex().w_full().justify_end().gap_2();
        match step {
            Step::PickDestination => {
                row = row.child(
                    Button::new("copy-sheet-next-step")
                        .primary()
                        .icon(IconName::ArrowRight)
                        .label("下一步：生成复制清单")
                        .disabled(!can_advance)
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.state.update(cx, |sheet, cx| sheet.advance_to_plan(cx));
                        })),
                );
            }
            Step::PlanAndApprove => {
                if loading {
                    row = row.child(
                        Button::new("copy-sheet-cancel-planning")
                            .icon(IconName::X)
                            .label("取消读取")
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.state.update(cx, |sheet, cx| sheet.cancel_planning(cx));
                            })),
                    );
                } else if ready {
                    row = row.child(
                        Button::new("copy-sheet-approve-start")
                            .primary()
                            .icon(IconName::Copy)
                            .label("开始后台复制")
                            .disabled(!journal_available)
                            .tooltip(if journal_available {
                                "批准逐文件清单并交给后台传输服务"
                            } else {
                                "无法定位本地数据目录，复制不可用"
                            })
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.state.update(cx, |sheet, cx| sheet.approve(window, cx));
                            })),
                    );
                } else if retryable {
                    row = row.child(
                        Button::new("copy-sheet-retry-footer")
                            .primary()
                            .icon(IconName::RefreshCw)
                            .label("重新读取")
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.state.update(cx, |sheet, cx| sheet.start_planning(cx));
                            })),
                    );
                }
            }
        }

        row.child(
            Button::new("copy-sheet-close")
                .label("关闭")
                .on_click(|_, window, cx| window.close_dialog(cx)),
        )
    }
}

fn paths_row(source: &CloudPath, destination: &CloudPath, palette: &Palette, cx: &App) -> Div {
    h_flex()
        .flex_1()
        .min_w_0()
        .items_center()
        .gap_2()
        .child(path_chip("来源", source, palette, cx))
        .child(
            Icon::new(IconName::ArrowRight)
                .small()
                .text_color(palette.text_muted),
        )
        .child(path_chip("目标", destination, palette, cx))
}

fn path_chip(label: &'static str, path: &CloudPath, palette: &Palette, cx: &App) -> Div {
    v_flex()
        .flex_1()
        .min_w_0()
        .gap_1()
        .child(div().text_xs().text_color(palette.text_muted).child(label))
        .child(
            div()
                .w_full()
                .min_w_0()
                .truncate()
                .px_2()
                .py_1()
                .rounded(px(6.))
                .border_1()
                .border_color(palette.border)
                .bg(palette.elevated_bg)
                .font_family(cx.theme().mono_font_family.clone())
                .text_xs()
                .text_color(palette.text)
                .child(SharedString::from(path.to_string())),
        )
}

fn plan_stats(plan: &TransferPlan, palette: &Palette) -> Div {
    let manifest = plan.manifest();
    h_flex()
        .w_full()
        .items_end()
        .gap_4()
        .px_3()
        .py_2()
        .rounded(px(8.))
        .border_1()
        .border_color(palette.border)
        .bg(palette.elevated_bg)
        .child(stat(
            "文件",
            SharedString::from(manifest.files.len().to_string()),
            palette,
        ))
        .child(stat(
            "空文件夹",
            SharedString::from(manifest.empty_directories.len().to_string()),
            palette,
        ))
        .child(stat(
            "同名跳过",
            SharedString::from(manifest.conflicts().len().to_string()),
            palette,
        ))
        .child(div().flex_1())
        .child(stat(
            "总大小",
            manifest
                .total_bytes()
                .map(format_bytes)
                .unwrap_or_else(|| SharedString::from("大小未知")),
            palette,
        ))
}

fn safety_policy_banner(palette: &Palette) -> Div {
    h_flex()
        .w_full()
        .items_center()
        .gap_2()
        .px_3()
        .py_2()
        .rounded(px(8.))
        .border_1()
        .border_color(palette.success.opacity(0.35))
        .bg(palette.success_soft)
        .text_xs()
        .text_color(palette.success)
        .child(
            Icon::new(IconName::CircleCheck)
                .small()
                .text_color(palette.success),
        )
        .child(SAFETY_POLICY_NOTICE)
}

fn capability_section(capabilities: &TransferCapabilities, palette: &Palette) -> Div {
    div()
        .text_xs()
        .text_color(palette.text_muted)
        .child(SharedString::from(transfer_service::capability_note(
            capabilities,
        )))
}

fn roots_section(plan: &TransferPlan, palette: &Palette, cx: &App) -> Div {
    let manifest = plan.manifest();
    let mono = cx.theme().mono_font_family.clone();
    let mut list = v_flex()
        .id("copy-sheet-approved-roots")
        .w_full()
        .max_h(px(180.))
        .overflow_y_scroll()
        .gap_1();

    for root in &manifest.roots {
        let (icon, color) = if root.is_dir {
            (IconName::Folder, palette.accent_text)
        } else {
            (IconName::File, palette.text_muted)
        };
        let detail = if root.is_dir {
            let files = manifest
                .files
                .iter()
                .filter(|file| first_component(&file.relative_path) == root.name)
                .count();
            let dirs = manifest
                .empty_directories
                .iter()
                .filter(|directory| first_component(&directory.relative_path) == root.name)
                .count();
            if dirs > 0 {
                format!("文件夹 · 展开为 {files} 个文件、{dirs} 个空文件夹")
            } else {
                format!("文件夹 · 展开为 {files} 个文件")
            }
        } else {
            let bytes = manifest
                .files
                .iter()
                .find(|file| file.relative_path == root.name)
                .and_then(|file| file.bytes);
            match bytes {
                Some(bytes) => format!("文件 · {}", format_bytes(bytes)),
                None => "文件 · 大小未知".to_owned(),
            }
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
                        .font_family(mono.clone())
                        .text_xs()
                        .text_color(palette.text)
                        .child(SharedString::from(root.name.clone())),
                )
                .child(
                    div()
                        .flex_shrink_0()
                        .font_features(tabular_figures())
                        .text_xs()
                        .text_color(palette.text_muted)
                        .child(SharedString::from(detail)),
                ),
        );
    }

    v_flex()
        .w_full()
        .gap_1()
        .child(
            div()
                .text_xs()
                .font_semibold()
                .text_color(palette.text)
                .child("批准的项目"),
        )
        .child(list)
}

fn summarize_paths(paths: &[&str]) -> String {
    const SHOWN: usize = 4;
    let shown: Vec<&str> = paths.iter().copied().take(SHOWN).collect();
    if paths.len() > SHOWN {
        format!("{} 等", shown.join("、"))
    } else {
        shown.join("、")
    }
}

fn first_component(relative_path: &str) -> &str {
    relative_path.split('/').next().unwrap_or("")
}

fn stat(label: &'static str, value: SharedString, palette: &Palette) -> Div {
    v_flex()
        .gap_1()
        .child(div().text_xs().text_color(palette.text_muted).child(label))
        .child(
            div()
                .font_features(tabular_figures())
                .text_sm()
                .font_semibold()
                .text_color(palette.text)
                .child(value),
        )
}

fn format_bytes(bytes: u64) -> SharedString {
    const UNITS: [&str; 4] = ["KB", "MB", "GB", "TB"];
    if bytes < 1024 {
        return SharedString::from(format!("{bytes} B"));
    }
    let mut value = bytes as f64 / 1024.;
    let mut unit = 0;
    while value >= 1024. && unit + 1 < UNITS.len() {
        value /= 1024.;
        unit += 1;
    }
    SharedString::from(format!("{value:.1} {}", UNITS[unit]))
}

/// Opens the unified two-step copy approval sheet.
#[allow(clippy::too_many_arguments)]
pub(crate) fn open_copy_sheet(
    source: CloudPath,
    items: Vec<CopyPreviewItem>,
    remotes: Vec<String>,
    prefilled_destination: Option<CloudPath>,
    journal_available: bool,
    on_approve: ApproveTransferHandler,
    window: &mut Window,
    cx: &mut App,
) {
    let sheet = cx.new(|cx| {
        CopySheet::new(
            source,
            items,
            remotes,
            prefilled_destination,
            journal_available,
            on_approve,
            cx,
        )
    });
    let footer = cx.new(|cx| CopySheetFooter::new(sheet.clone(), cx));
    window.open_dialog(cx, move |dialog, _window, _cx| {
        dialog
            .title("复制到…")
            .w(px(620.))
            .child(sheet.clone())
            .footer(footer.clone())
    });
}

#[cfg(test)]
mod tests {
    // Explicit imports only: parent module glob-imports `gpui_kit::*`, which
    // brings in GPUI's `test` macro and would shadow standard `#[test]`.
    use super::{
        CROSS_CONFIG_REASON, SAME_LOCATION_REASON, Step, initial_copy_step,
        is_destination_compatible,
    };
    use olyvo_domain::CloudPath;

    #[test]
    fn destination_compatibility_blocks_cross_config_pairs() {
        let imported_source = CloudPath::parse("gdrive:docs").expect("valid imported path");
        let app_owned_dest = CloudPath::parse("app/nas:backup").expect("valid app-owned path");
        let imported_dest = CloudPath::parse("onedrive:archive").expect("valid imported path");

        assert_eq!(
            is_destination_compatible(&imported_source, &app_owned_dest),
            Err(CROSS_CONFIG_REASON)
        );
        assert_eq!(
            is_destination_compatible(&app_owned_dest, &imported_source),
            Err(CROSS_CONFIG_REASON)
        );
        assert_eq!(
            is_destination_compatible(&imported_source, &imported_source),
            Err(SAME_LOCATION_REASON)
        );
        assert_eq!(
            is_destination_compatible(&imported_source, &imported_dest),
            Ok(())
        );
    }

    #[test]
    fn two_pane_trigger_prefills_opposite_pane_and_starts_in_plan_step() {
        let source = CloudPath::parse("gdrive:design").expect("valid source");
        let opposite_compatible = CloudPath::parse("onedrive:backup").expect("valid destination");
        let opposite_cross_config =
            CloudPath::parse("app/nas:backup").expect("valid app-owned destination");

        assert_eq!(
            initial_copy_step(&source, Some(&opposite_compatible)),
            Step::PlanAndApprove
        );
        // If the opposite pane is in a different config scope or identical to source,
        // fallback safely to Step::PickDestination instead of running an invalid plan.
        assert_eq!(
            initial_copy_step(&source, Some(&opposite_cross_config)),
            Step::PickDestination
        );
        assert_eq!(
            initial_copy_step(&source, Some(&source)),
            Step::PickDestination
        );
    }

    #[test]
    fn single_pane_trigger_without_prefill_starts_in_pick_destination_step() {
        let source = CloudPath::parse("app/nas:photos").expect("valid app-owned source");
        assert_eq!(initial_copy_step(&source, None), Step::PickDestination);
    }
}
