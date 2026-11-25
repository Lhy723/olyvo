//! Guarded cloud file / folder rename modal (`RenameSheet` — ADR-0014).
//!
//! Executes `safe_write::preflight_rename` (live `lsjson` collision check +
//! `Features.DirMove` probe) off-UI-thread before spawning `rclone moveto
//! --no-traverse`, prompts explicitly for non-atomic directory renames, and
//! writes `Started`/`Finished` audit events to `transfers.jsonl`.

#![allow(dead_code)]

use crate::infra::safe_write::{
    RenamePreflight, execute_rename, preflight_rename, validate_new_entry_name,
};
use crate::theme::palette::Palette;
use crate::views::format::kind_icon_and_label;
use gpui_kit::assets::IconName;
use gpui_kit::component::{
    ActiveTheme as _, Disableable as _, Icon, Sizable as _, StyledExt as _, WindowExt as _,
    alert::Alert,
    button::{Button, ButtonVariants as _},
    h_flex,
    input::{Input, InputEvent, InputState},
    spinner::Spinner,
    v_flex,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use olyvo_domain::{CloudEntry, CloudPath};
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

pub(crate) type RenameCompletedHandler = Rc<dyn Fn(CloudPath, CloudEntry, &mut Window, &mut App)>;

#[derive(Debug, Clone)]
enum RenamePhase {
    Input { validation_error: Option<String> },
    PreflightChecking,
    ConfirmNonAtomicDir { preflight: RenamePreflight },
    Executing { target_name: String },
    Succeeded { updated: CloudEntry },
    Failed(String),
}

pub(crate) struct RenameSheet {
    parent: CloudPath,
    entry: CloudEntry,
    name_input: Entity<InputState>,
    phase: RenamePhase,
    dir_risk_acknowledged: bool,
    cancel: Arc<AtomicBool>,
    on_renamed: RenameCompletedHandler,
    _sub: Subscription,
}

impl Drop for RenameSheet {
    fn drop(&mut self) {
        self.cancel.store(true, Ordering::Relaxed);
    }
}

impl RenameSheet {
    fn new(
        parent: CloudPath,
        entry: CloudEntry,
        on_renamed: RenameCompletedHandler,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let initial_name = entry.name.clone();
        let name_input = cx.new(|cx| {
            InputState::new(window, cx)
                .default_value(initial_name)
                .placeholder("输入新名称（不能包含 / 或 \\）")
        });
        let _sub = cx.subscribe(&name_input, |this, _, event: &InputEvent, cx| {
            if let InputEvent::Change = event
                && matches!(this.phase, RenamePhase::Input { .. })
            {
                let candidate = this.name_input.read(cx).value().to_string();
                let err = validate_new_entry_name(&this.entry.name, &candidate)
                    .err()
                    .map(str::to_owned);
                this.phase = RenamePhase::Input {
                    validation_error: err,
                };
                cx.notify();
            }
        });
        Self {
            parent,
            entry,
            name_input,
            phase: RenamePhase::Input {
                validation_error: None,
            },
            dir_risk_acknowledged: false,
            cancel: Arc::new(AtomicBool::new(false)),
            on_renamed,
            _sub,
        }
    }

    fn start_preflight(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let candidate = self.name_input.read(cx).value().to_string();
        if let Err(err) = validate_new_entry_name(&self.entry.name, &candidate) {
            self.phase = RenamePhase::Input {
                validation_error: Some(err.to_owned()),
            };
            cx.notify();
            return;
        }
        self.cancel.store(false, Ordering::Relaxed);
        self.phase = RenamePhase::PreflightChecking;
        self.dir_risk_acknowledged = false;
        cx.notify();

        let parent = self.parent.clone();
        let entry = self.entry.clone();
        let cancel = Arc::clone(&self.cancel);
        let work =
            cx.background_spawn(
                async move { preflight_rename(&parent, &entry, &candidate, &cancel) },
            );
        let window_handle = window.window_handle();
        cx.spawn(async move |this, cx| {
            let outcome = work.await;
            let _ = this.update(cx, |sheet, cx| match outcome {
                Ok(preflight) => {
                    if preflight.non_atomic_dir_warning.is_some() {
                        sheet.phase = RenamePhase::ConfirmNonAtomicDir { preflight };
                        cx.notify();
                    } else {
                        sheet.run_execute_with_handle(preflight, window_handle, cx);
                    }
                }
                Err(msg) => {
                    sheet.phase = RenamePhase::Failed(msg);
                    cx.notify();
                }
            });
        })
        .detach();
    }

    fn run_execute_with_handle(
        &mut self,
        preflight: RenamePreflight,
        window_handle: AnyWindowHandle,
        cx: &mut Context<Self>,
    ) {
        self.cancel.store(false, Ordering::Relaxed);
        self.phase = RenamePhase::Executing {
            target_name: preflight.new_name.clone(),
        };
        cx.notify();

        let parent = self.parent.clone();
        let cancel = Arc::clone(&self.cancel);
        let work = cx.background_spawn(async move { execute_rename(&preflight, &cancel) });
        cx.spawn(async move |this, cx| {
            let res = work.await;
            let _ = this.update(cx, |sheet, cx| match res {
                Ok(updated) => {
                    sheet.phase = RenamePhase::Succeeded {
                        updated: updated.clone(),
                    };
                    let on_renamed = sheet.on_renamed.clone();
                    let _ = window_handle.update(cx, |_, window, cx| {
                        window.close_dialog(cx);
                        on_renamed(parent, updated, window, cx);
                    });
                }
                Err(msg) => {
                    sheet.phase = RenamePhase::Failed(msg);
                    cx.notify();
                }
            });
        })
        .detach();
    }
}

impl Render for RenameSheet {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = Palette::current(cx);
        let mono = cx.theme().mono_font_family.clone();
        let (icon, kind_label) = kind_icon_and_label(&self.entry);

        let header = h_flex()
            .w_full()
            .items_center()
            .gap_2p5()
            .p_3()
            .rounded(px(10.))
            .bg(p.elevated_bg)
            .border_1()
            .border_color(p.border)
            .child(Icon::new(icon).small().text_color(p.accent_text))
            .child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .gap_0p5()
                    .child(
                        div()
                            .text_sm()
                            .font_semibold()
                            .truncate()
                            .text_color(p.text)
                            .child(self.entry.name.clone()),
                    )
                    .child(
                        div()
                            .text_xs()
                            .font_family(mono.clone())
                            .truncate()
                            .text_color(p.text_muted)
                            .child(format!("{kind_label} · {}", self.parent)),
                    ),
            );

        let body: AnyElement = match &self.phase {
            RenamePhase::Input { validation_error } => {
                let is_dir = self.entry.is_dir;
                v_flex()
                    .w_full()
                    .gap_2p5()
                    .child(
                        v_flex()
                            .w_full()
                            .gap_1p5()
                            .child(
                                div()
                                    .text_xs()
                                    .font_medium()
                                    .text_color(p.text_muted)
                                    .child("新名称"),
                            )
                            .child(Input::new(&self.name_input).small().cleanable(true))
                            .when_some(validation_error.as_ref(), |col, msg| {
                                col.child(
                                    div()
                                        .text_xs()
                                        .text_color(p.danger)
                                        .child(msg.clone()),
                                )
                            }),
                    )
                    .child(
                        Alert::info(
                            "rename-safety-note",
                            if is_dir {
                                "仅允许同目录安全改名；系统将在执行前实时检查重名冲突与目录原子移动支持度，并写入审计日志。"
                            } else {
                                "仅允许同目录安全改名；系统将在执行前实时检查同名冲突（含大小写规则），绝不静默覆盖。"
                            },
                        ),
                    )
                    .into_any_element()
            }
            RenamePhase::PreflightChecking => h_flex()
                .w_full()
                .p_4()
                .gap_2()
                .items_center()
                .child(Spinner::new().small())
                .child(
                    div()
                        .text_xs()
                        .text_color(p.text_muted)
                        .child("正在执行实时重名检查与云盘能力探测…"),
                )
                .into_any_element(),
            RenamePhase::ConfirmNonAtomicDir { preflight } => v_flex()
                .w_full()
                .gap_2p5()
                .child(
                    Alert::warning(
                        "rename-dir-warning",
                        preflight.non_atomic_dir_warning.clone().unwrap_or_default(),
                    )
                    .title("文件夹非原子移动风险提示"),
                )
                .child(
                    h_flex()
                        .id("rename-dir-ack-toggle")
                        .w_full()
                        .p_2p5()
                        .gap_2()
                        .items_center()
                        .rounded(px(8.))
                        .cursor_pointer()
                        .bg(if self.dir_risk_acknowledged {
                            p.accent_soft
                        } else {
                            p.elevated_bg
                        })
                        .border_1()
                        .border_color(if self.dir_risk_acknowledged {
                            p.accent
                        } else {
                            p.border
                        })
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.dir_risk_acknowledged = !this.dir_risk_acknowledged;
                            cx.notify();
                        }))
                        .child(
                            Icon::new(if self.dir_risk_acknowledged {
                                IconName::CircleCheck
                            } else {
                                IconName::Info
                            })
                            .small()
                            .text_color(
                                if self.dir_risk_acknowledged {
                                    p.accent_text
                                } else {
                                    p.text_muted
                                },
                            ),
                        )
                        .child(div().text_xs().text_color(p.text).child(format!(
                            "我已知晓上述风险，确认将文件夹重命名为“{}”",
                            preflight.new_name
                        ))),
                )
                .into_any_element(),
            RenamePhase::Executing { target_name } => h_flex()
                .w_full()
                .p_4()
                .gap_2()
                .items_center()
                .child(Spinner::new().small())
                .child(
                    div()
                        .text_xs()
                        .text_color(p.text_muted)
                        .child(format!("正在写入审计日志并重命名为“{target_name}”…")),
                )
                .into_any_element(),
            RenamePhase::Succeeded { updated } => Alert::success(
                "rename-ok",
                format!("已重命名为“{}”，正在刷新目录…", updated.name),
            )
            .into_any_element(),
            RenamePhase::Failed(msg) => Alert::error("rename-err", msg.clone())
                .title("未执行重命名")
                .into_any_element(),
        };

        v_flex().w_full().gap_3().child(header).child(body)
    }
}

struct RenameSheetFooter {
    state: Entity<RenameSheet>,
    _sub: Subscription,
}

impl RenameSheetFooter {
    fn new(state: Entity<RenameSheet>, cx: &mut Context<Self>) -> Self {
        let _sub = cx.observe(&state, |_, _, cx| cx.notify());
        Self { state, _sub }
    }
}

impl Render for RenameSheetFooter {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let sheet = self.state.read(cx);
        let sheet_entity = self.state.clone();
        match &sheet.phase {
            RenamePhase::Input { validation_error } => {
                let candidate = sheet.name_input.read(cx).value().to_string();
                let valid = validation_error.is_none()
                    && validate_new_entry_name(&sheet.entry.name, &candidate).is_ok();
                h_flex()
                    .w_full()
                    .justify_end()
                    .gap_2()
                    .child(
                        Button::new("rename-cancel")
                            .ghost()
                            .small()
                            .label("取消")
                            .on_click(|_, window, cx| window.close_dialog(cx)),
                    )
                    .child(
                        Button::new("rename-confirm")
                            .primary()
                            .small()
                            .disabled(!valid)
                            .label("检查并重命名")
                            .on_click(move |_, window, cx| {
                                sheet_entity.update(cx, |s, cx| s.start_preflight(window, cx));
                            }),
                    )
            }
            RenamePhase::PreflightChecking | RenamePhase::Executing { .. } => {
                h_flex().w_full().justify_end().child(
                    Button::new("rename-abort")
                        .ghost()
                        .small()
                        .label("取消")
                        .on_click(move |_, window, cx| {
                            sheet_entity.update(cx, |s, _| {
                                s.cancel.store(true, Ordering::Relaxed);
                            });
                            window.close_dialog(cx);
                        }),
                )
            }
            RenamePhase::ConfirmNonAtomicDir { preflight } => {
                let ack = sheet.dir_risk_acknowledged;
                let preflight = preflight.clone();
                let back_sheet = sheet_entity.clone();
                h_flex()
                    .w_full()
                    .justify_between()
                    .gap_2()
                    .child(
                        Button::new("rename-back")
                            .ghost()
                            .small()
                            .label("返回修改名称")
                            .on_click(move |_, _, cx| {
                                back_sheet.update(cx, |s, cx| {
                                    s.phase = RenamePhase::Input {
                                        validation_error: None,
                                    };
                                    cx.notify();
                                });
                            }),
                    )
                    .child(
                        Button::new("rename-dir-confirm")
                            .primary()
                            .small()
                            .disabled(!ack)
                            .label("确认重命名文件夹")
                            .on_click(move |_, window, cx| {
                                let handle = window.window_handle();
                                sheet_entity.update(cx, |s, cx| {
                                    s.run_execute_with_handle(preflight.clone(), handle, cx);
                                });
                            }),
                    )
            }
            RenamePhase::Failed(_) => h_flex()
                .w_full()
                .justify_end()
                .gap_2()
                .child(
                    Button::new("rename-fail-close")
                        .ghost()
                        .small()
                        .label("关闭")
                        .on_click(|_, window, cx| window.close_dialog(cx)),
                )
                .child(
                    Button::new("rename-retry-input")
                        .primary()
                        .small()
                        .label("返回修改")
                        .on_click(move |_, _, cx| {
                            sheet_entity.update(cx, |s, cx| {
                                s.phase = RenamePhase::Input {
                                    validation_error: None,
                                };
                                cx.notify();
                            });
                        }),
                ),
            RenamePhase::Succeeded { .. } => h_flex().w_full().justify_end().child(
                Button::new("rename-done")
                    .primary()
                    .small()
                    .label("完成")
                    .on_click(|_, window, cx| window.close_dialog(cx)),
            ),
        }
    }
}

pub(crate) fn open_rename_sheet(
    parent: CloudPath,
    entry: CloudEntry,
    on_renamed: RenameCompletedHandler,
    window: &mut Window,
    cx: &mut App,
) {
    let sheet = cx.new(|cx| RenameSheet::new(parent, entry, on_renamed, window, cx));
    let footer = cx.new(|cx| RenameSheetFooter::new(sheet.clone(), cx));
    window.open_dialog(cx, move |dialog, _window, _cx| {
        dialog
            .title("安全重命名（ADR-0014）")
            .w(px(480.))
            .child(sheet.clone())
            .footer(footer.clone())
    });
}
