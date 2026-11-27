//! Explicit, on-demand cloud fingerprint inspection. Nothing is probed until
//! the user clicks the button; no batch or automatic requests are made.

use crate::infra::fingerprint::probe_file_fingerprint;
use crate::motion::micro_transition;
use crate::theme::{Palette, tabular_figures};
use crate::views::components::{COPY_CONFIRM_MS, CopyFeedbackState, compact_section_card};
use gpui_kit::assets::IconName;
use gpui_kit::base::transition;
use gpui_kit::component::{
    ActiveTheme as _, Disableable as _, Icon, Sizable as _, StyledExt as _,
    button::{Button, ButtonVariants as _},
    h_flex, v_flex,
};
use gpui_kit::*;
use olyvo_domain::CloudPath;
use olyvo_rclone::{FileFingerprint, RcloneFailure};
use std::{
    collections::HashMap,
    rc::Rc,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};

pub(crate) type FingerprintNoticeHandler = Rc<dyn Fn(&str, &mut Window, &mut App)>;

#[derive(Debug, Clone)]
enum FingerprintState {
    Idle,
    Loading,
    Ready(FileFingerprint),
    Unsupported,
    Failed(&'static str),
}

pub(crate) struct FingerprintView {
    path: Option<CloudPath>,
    state: FingerprintState,
    cancel: Arc<AtomicBool>,
    on_notice: FingerprintNoticeHandler,
    copied_hashes: HashMap<String, CopyFeedbackState>,
    copy_expiries: HashMap<String, (u64, Arc<AtomicBool>)>,
}

impl Drop for FingerprintView {
    fn drop(&mut self) {
        self.cancel.store(true, Ordering::Relaxed);
        for (_, cancelled) in self.copy_expiries.values() {
            cancelled.store(true, Ordering::Relaxed);
        }
    }
}

impl FingerprintView {
    pub(crate) fn new(
        path: Option<CloudPath>,
        on_notice: FingerprintNoticeHandler,
        _cx: &mut Context<Self>,
    ) -> Self {
        Self {
            path,
            state: FingerprintState::Idle,
            cancel: Arc::new(AtomicBool::new(false)),
            on_notice,
            copied_hashes: HashMap::new(),
            copy_expiries: HashMap::new(),
        }
    }

    pub(crate) fn set_path(&mut self, path: Option<CloudPath>, cx: &mut Context<Self>) {
        if self.path == path {
            return;
        }
        self.cancel.store(true, Ordering::Relaxed);
        self.cancel = Arc::new(AtomicBool::new(false));
        self.path = path;
        self.state = FingerprintState::Idle;
        self.copied_hashes.clear();
        self.copy_expiries.clear();
        cx.notify();
    }

    fn copy_hash(
        &mut self,
        key: String,
        digest: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        cx.write_to_clipboard(ClipboardItem::new_string(digest));
        (self.on_notice)("已复制云端哈希", window, cx);
        let now = Instant::now();
        let generation = self
            .copied_hashes
            .entry(key.clone())
            .or_insert_with(CopyFeedbackState::new)
            .begin(now);
        if let Some((_, cancelled)) = self.copy_expiries.get_mut(&key) {
            cancelled.store(true, Ordering::Relaxed);
        }
        let cancelled = Arc::new(AtomicBool::new(false));
        self.copy_expiries
            .insert(key.clone(), (generation, Arc::clone(&cancelled)));
        cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(COPY_CONFIRM_MS))
                .await;
            let _ =
                this.update(cx, |view, cx| {
                    let Some((current, current_cancel)) = view.copy_expiries.get(&key) else {
                        return;
                    };
                    if *current != generation || current_cancel.load(Ordering::Relaxed) {
                        return;
                    }
                    if view.copied_hashes.get_mut(&key).is_some_and(|feedback| {
                        feedback.finish_if_current(generation, Instant::now())
                    }) {
                        view.copy_expiries.remove(&key);
                        cx.notify();
                    }
                });
        })
        .detach();
        cx.notify();
    }

    fn probe(&mut self, cx: &mut Context<Self>) {
        for (_, cancelled) in self.copy_expiries.values() {
            cancelled.store(true, Ordering::Relaxed);
        }
        self.copy_expiries.clear();
        self.copied_hashes.clear();
        if matches!(self.state, FingerprintState::Loading) {
            return;
        }
        let Some(path) = self.path.clone() else {
            return;
        };
        self.cancel.store(true, Ordering::Relaxed);
        let cancel = Arc::new(AtomicBool::new(false));
        self.cancel = Arc::clone(&cancel);
        self.state = FingerprintState::Loading;
        cx.notify();
        let work = cx.background_spawn(async move { probe_file_fingerprint(&path, &cancel) });
        cx.spawn(async move |this, cx| {
            let result = work.await;
            let _ = this.update(cx, |view, cx| {
                view.state = match result {
                    Ok(fingerprint) if fingerprint.hashes.is_empty() => {
                        FingerprintState::Unsupported
                    }
                    Ok(fingerprint) => FingerprintState::Ready(fingerprint),
                    Err(RcloneFailure::Cancelled) => FingerprintState::Idle,
                    Err(RcloneFailure::TimedOut { .. }) => {
                        FingerprintState::Failed("核对超时；没有修改任何云端文件。")
                    }
                    Err(_) => FingerprintState::Failed(
                        "暂时无法核对云端哈希；请检查网络、授权或后端支持后重试。",
                    ),
                };
                cx.notify();
            });
        })
        .detach();
    }
}

impl Render for FingerprintView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let palette = Palette::current(cx);
        let mono = cx.theme().mono_font_family.clone();
        let now = Instant::now();
        let mut card = compact_section_card(&palette, px(10.), px(6.)).child(
            h_flex()
                .w_full()
                .items_center()
                .justify_between()
                .gap_2()
                .child(
                    v_flex()
                        .min_w_0()
                        .gap_0p5()
                        .child(
                            div()
                                .text_xs()
                                .font_semibold()
                                .text_color(palette.text)
                                .child("云端哈希快查"),
                        )
                        .child(
                            div()
                                .text_xs()
                                .text_color(palette.text_muted)
                                .child("仅在你点击后读取当前文件；不会批量请求或修改云端内容"),
                        ),
                )
                .child(
                    Button::new("fingerprint-probe")
                        .ghost()
                        .small()
                        .icon(IconName::RefreshCw)
                        .label(match self.state {
                            FingerprintState::Loading => "正在核对…",
                            _ => "核对云端哈希",
                        })
                        .disabled(
                            self.path.is_none() || matches!(self.state, FingerprintState::Loading),
                        )
                        .accessibility_label("核对当前文件的云端哈希")
                        .on_click(cx.listener(|this, _, _, cx| this.probe(cx))),
                ),
        );

        match &self.state {
            FingerprintState::Idle | FingerprintState::Loading => {}
            FingerprintState::Unsupported => {
                card = card.child(
                    div()
                        .text_xs()
                        .text_color(palette.text_muted)
                        .child("该云盘未提供校验和；不能据此判断文件内容是否一致。"),
                );
            }
            FingerprintState::Failed(message) => {
                card = card.child(div().text_xs().text_color(palette.danger).child(*message));
            }
            FingerprintState::Ready(fingerprint) => {
                for (algorithm, digest) in &fingerprint.hashes {
                    let key = algorithm.to_string();
                    let digest_for_copy = digest.clone();
                    let feedback = self
                        .copied_hashes
                        .get(&key)
                        .is_some_and(|feedback| feedback.is_confirmed_at(now));
                    let copied = transition(
                        (
                            SharedString::from(format!("fingerprint-copy-{algorithm}")),
                            "copy-feedback",
                        ),
                        if feedback { 1.0_f32 } else { 0.0_f32 },
                        micro_transition(cx.reduce_motion()),
                        _window,
                        cx,
                    );
                    let copy_button = Button::new(SharedString::from(format!(
                        "fingerprint-copy-button-{algorithm}"
                    )))
                    .ghost()
                    .xsmall()
                    .icon(IconName::Copy)
                    .accessibility_label(if feedback {
                        format!("已复制 {algorithm} 云端哈希")
                    } else {
                        format!("复制 {algorithm} 云端哈希")
                    })
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.copy_hash(key.clone(), digest_for_copy.clone(), window, cx);
                    }));
                    card = card.child(
                        h_flex()
                            .w_full()
                            .items_center()
                            .gap_2()
                            .child(
                                div()
                                    .w(px(110.))
                                    .flex_shrink_0()
                                    .text_xs()
                                    .text_color(palette.text_muted)
                                    .child(algorithm.clone()),
                            )
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .truncate()
                                    .font_family(mono.clone())
                                    .font_features(tabular_figures())
                                    .text_xs()
                                    .text_color(palette.text)
                                    .child(digest.clone()),
                            )
                            .child(
                                div()
                                    .id(SharedString::from(format!("fingerprint-copy-{algorithm}")))
                                    .relative()
                                    .flex_shrink_0()
                                    .child(copy_button)
                                    .child(
                                        div()
                                            .absolute()
                                            .inset_0()
                                            .flex()
                                            .items_center()
                                            .justify_center()
                                            .text_color(palette.success)
                                            .opacity(copied)
                                            .child(Icon::new(IconName::CircleCheck).xsmall()),
                                    ),
                            ),
                    );
                }
            }
        }
        card
    }
}
