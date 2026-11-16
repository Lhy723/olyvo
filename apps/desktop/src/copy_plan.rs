//! Copy approval dialog.
//!
//! The dialog is only the approval surface: it reads the source and the
//! destination, shows the exact per-file plan, and hands an approved transfer
//! to the application-level transfer service. It owns no running task, so
//! closing it (Esc, overlay, title bar or the button) cannot cancel or detach a
//! copy. The destination refresh and journal reload happen from the service's
//! terminal event, not from this view.

use crate::transfer_service::{self, PlanFailure, TransferCapabilities, TransferRequest};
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
use olyvo_domain::CloudPath;
use olyvo_transfer::{ApprovedTransfer, CancelToken, TransferPlan};
use std::rc::Rc;

enum PlanState {
    Loading,
    Ready(TransferPlan, TransferCapabilities),
    Failed {
        message: SharedString,
        retryable: bool,
    },
}

/// Hands an approved plan to the app-owned service. `Err` means the task could
/// not be started and nothing was written.
type ApproveHandler = Rc<
    dyn Fn(
        ApprovedTransfer,
        TransferCapabilities,
        &mut Window,
        &mut App,
    ) -> Result<(), SharedString>,
>;

struct CopyPlanState {
    request: TransferRequest,
    state: PlanState,
    /// Cancels the read-only planning pass, never an approved run.
    cancel: CancelToken,
    generation: u64,
    action_error: Option<SharedString>,
    journal_available: bool,
    on_approve: ApproveHandler,
}

impl CopyPlanState {
    fn new(
        _window: &mut Window,
        cx: &mut Context<Self>,
        request: TransferRequest,
        journal_available: bool,
        on_approve: ApproveHandler,
    ) -> Self {
        let mut this = Self {
            request,
            state: PlanState::Loading,
            cancel: CancelToken::new(),
            generation: 0,
            action_error: None,
            journal_available,
            on_approve,
        };
        this.start_planning(cx);
        this
    }

    /// Read-only planning runs off the UI thread. A new attempt supersedes the
    /// previous one: its token is cancelled and the generation guard drops a
    /// late result, so an old read cannot reopen the dialog.
    fn start_planning(&mut self, cx: &mut Context<Self>) {
        self.cancel.cancel();
        self.generation = self.generation.wrapping_add(1);
        let generation = self.generation;
        self.cancel = CancelToken::new();
        let cancel = self.cancel.clone();
        self.state = PlanState::Loading;
        self.action_error = None;
        cx.notify();

        let request = self.request.clone();
        let work =
            cx.background_spawn(async move { transfer_service::plan_remote(&request, &cancel) });
        cx.spawn(async move |this, cx| {
            let result = work.await;
            let _ = this.update(cx, |state, cx| {
                if state.generation != generation {
                    return;
                }
                state.apply_plan(result, cx);
            });
        })
        .detach();
    }

    fn apply_plan(
        &mut self,
        result: Result<transfer_service::PlanOutcome, PlanFailure>,
        cx: &mut Context<Self>,
    ) {
        self.state = match result {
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
        if matches!(self.state, PlanState::Loading) {
            self.cancel.cancel();
            // A planning pass that completes after this click must not flip
            // the dialog back to Ready.
            self.generation = self.generation.wrapping_add(1);
            self.state = PlanState::Failed {
                message: SharedString::from("已取消读取，没有写入任何文件。"),
                retryable: true,
            };
            cx.notify();
        }
    }

    /// The one approval action. The plan is consumed; on success the dialog
    /// closes and the service owns the task from then on.
    fn approve(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let PlanState::Ready(plan, capabilities) =
            std::mem::replace(&mut self.state, PlanState::Loading)
        else {
            return;
        };
        let approved = plan.approve();
        match (self.on_approve)(approved, capabilities, window, cx) {
            Ok(()) => window.close_dialog(cx),
            Err(message) => {
                // Nothing was written: the approved transfer is dropped by the
                // failed start. Re-planning is read-only and safe.
                self.action_error = Some(message.clone());
                self.state = PlanState::Failed {
                    message,
                    retryable: true,
                };
                cx.notify();
            }
        }
    }
}

impl Drop for CopyPlanState {
    fn drop(&mut self) {
        // Closing the dialog only ever cancels the read-only planning pass.
        self.cancel.cancel();
    }
}

impl Render for CopyPlanState {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let mut body = v_flex().w_full().gap_3().p_1().child(paths_row(
            &self.request.source,
            &self.request.destination,
            cx,
        ));

        if !self.journal_available {
            body = body.child(
                Alert::error(
                    "copy-plan-no-journal",
                    "无法定位本地数据目录，复制不可用：没有本地记录就不会写入云端。请检查 HOME 环境变量后重启应用。",
                )
                .title("无法写入本地记录"),
            );
        }
        if let Some(message) = &self.action_error {
            body = body.child(
                Alert::error("copy-plan-action-error", message.clone()).title("无法开始复制"),
            );
        }

        match &self.state {
            PlanState::Loading => {
                body = body
                    .child(
                        h_flex()
                            .items_center()
                            .gap_2()
                            .text_sm()
                            .text_color(cx.theme().muted_foreground)
                            .child(Spinner::new().small())
                            .child("正在读取源与目标位置，生成逐文件清单…"),
                    )
                    .child(
                        div()
                            .text_xs()
                            .text_color(cx.theme().muted_foreground)
                            .child("这一步只读取，不会写入、覆盖或删除任何文件。"),
                    );
            }
            PlanState::Ready(plan, capabilities) => {
                body = body
                    .child(plan_stats(plan, cx))
                    .child(capability_section(capabilities, cx))
                    .child(roots_section(plan, cx))
                    .when(!plan.manifest().conflicts().is_empty(), |this| {
                        let conflicts = plan.manifest().conflicts();
                        this.child(
                            Alert::warning(
                                "copy-plan-conflicts",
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
                                "copy-plan-issues",
                                format!(
                                    "{} 个项目已存在或受阻（{}），不会覆盖。",
                                    paths.len(),
                                    summarize_paths(&paths),
                                ),
                            )
                            .title("部分项目不会写入"),
                        )
                    })
                    .child(
                        Alert::info(
                            "copy-plan-safety",
                            "复制只写入目标位置：同名文件跳过（不会覆盖），空文件夹用非破坏性的 mkdir 创建，不会删除或移动任何文件。开始后任务由后台传输服务持有，关闭此对话框或切换页面都不会取消。",
                        )
                        .title("不覆盖、不删除；开始后进入后台"),
                    );
            }
            PlanState::Failed { message, retryable } => {
                body = body.child(
                    Alert::error("copy-plan-error", message.clone()).title("无法生成复制计划"),
                );
                if *retryable {
                    body = body.child(
                        Button::new("copy-plan-retry")
                            .primary()
                            .icon(IconName::RefreshCw)
                            .label("重新读取")
                            .on_click(cx.listener(|this, _, _, cx| this.start_planning(cx))),
                    );
                }
            }
        }

        body
    }
}

/// Footer observes the plan so its actions follow the plan state without
/// rebuilding the dialog.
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

    fn approve(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.state.update(cx, |state, cx| state.approve(window, cx));
    }

    fn cancel_planning(&mut self, cx: &mut Context<Self>) {
        self.state.update(cx, |state, cx| state.cancel_planning(cx));
    }
}

impl Render for CopyPlanFooter {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let (loading, ready, retryable, journal_available) = {
            let state = self.state.read(cx);
            (
                matches!(state.state, PlanState::Loading),
                matches!(state.state, PlanState::Ready(_, _)),
                matches!(
                    state.state,
                    PlanState::Failed {
                        retryable: true,
                        ..
                    }
                ),
                state.journal_available,
            )
        };

        let mut row = h_flex().w_full().justify_end().gap_2();
        if loading {
            row = row.child(
                Button::new("copy-plan-cancel-planning")
                    .icon(IconName::X)
                    .label("取消读取")
                    .on_click(cx.listener(|this, _, _, cx| this.cancel_planning(cx))),
            );
        } else if ready {
            row = row.child(
                Button::new("copy-plan-start")
                    .primary()
                    .icon(IconName::Copy)
                    .label("开始复制")
                    .disabled(!journal_available)
                    .tooltip(if journal_available {
                        "批准逐文件清单并交给后台传输服务"
                    } else {
                        "无法定位本地数据目录，复制不可用"
                    })
                    .on_click(cx.listener(|this, _, window, cx| this.approve(window, cx))),
            );
        } else if retryable {
            row = row.child(
                Button::new("copy-plan-retry-footer")
                    .primary()
                    .icon(IconName::RefreshCw)
                    .label("重新读取")
                    .on_click(cx.listener(|this, _, _, cx| this.re_read(cx))),
            );
        }
        row = row.child(
            Button::new("copy-plan-close")
                .label("关闭")
                .on_click(|_, window, cx| window.close_dialog(cx)),
        );
        row
    }
}

impl CopyPlanFooter {
    fn re_read(&mut self, cx: &mut Context<Self>) {
        self.state.update(cx, |state, cx| state.start_planning(cx));
    }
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

fn plan_stats(plan: &TransferPlan, cx: &App) -> Div {
    let manifest = plan.manifest();
    h_flex()
        .w_full()
        .items_end()
        .gap_4()
        .child(stat(
            "文件",
            SharedString::from(manifest.files.len().to_string()),
            cx,
        ))
        .child(stat(
            "空文件夹",
            SharedString::from(manifest.empty_directories.len().to_string()),
            cx,
        ))
        .child(stat(
            "同名跳过",
            SharedString::from(manifest.conflicts().len().to_string()),
            cx,
        ))
        .child(div().flex_1())
        .child(stat(
            "总大小",
            manifest
                .total_bytes()
                .map(human_bytes)
                .unwrap_or_else(|| SharedString::from("大小未知")),
            cx,
        ))
}

/// Lists each approved root with what it expands to. Long folder expansions
/// are summarized by count instead of dumping every path.
fn roots_section(plan: &TransferPlan, cx: &App) -> Div {
    let manifest = plan.manifest();
    let mut list = v_flex().w_full().gap_1();
    for root in &manifest.roots {
        let (icon, color) = if root.is_dir {
            (IconName::Folder, cx.theme().primary)
        } else {
            (IconName::File, cx.theme().muted_foreground)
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
                Some(bytes) => format!("文件 · {}", human_bytes(bytes)),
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
                        .font_family(cx.theme().mono_font_family.clone())
                        .text_xs()
                        .text_color(cx.theme().foreground)
                        .child(SharedString::from(root.name.clone())),
                )
                .child(
                    div()
                        .flex_shrink_0()
                        .text_xs()
                        .text_color(cx.theme().muted_foreground)
                        .child(SharedString::from(detail)),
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
                .child("批准的项目"),
        )
        .child(list)
}

fn capability_section(capabilities: &TransferCapabilities, cx: &App) -> Div {
    div()
        .text_xs()
        .text_color(cx.theme().muted_foreground)
        .child(SharedString::from(transfer_service::capability_note(
            capabilities,
        )))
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

/// Opens the approval dialog for one copy request.
pub(crate) fn open_copy_plan(
    window: &mut Window,
    cx: &mut App,
    request: TransferRequest,
    journal_available: bool,
    on_approve: impl Fn(
        ApprovedTransfer,
        TransferCapabilities,
        &mut Window,
        &mut App,
    ) -> Result<(), SharedString>
    + 'static,
) {
    let on_approve: ApproveHandler = Rc::new(on_approve);
    let state = cx.new(|cx| CopyPlanState::new(window, cx, request, journal_available, on_approve));
    let footer = cx.new(|cx| CopyPlanFooter::new(state.clone(), cx));
    window.open_dialog(cx, move |dialog, _window, _cx| {
        dialog
            .title("复制")
            .w(px(620.))
            .child(state.clone())
            .footer(footer.clone())
    });
}
