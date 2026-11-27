//! Explicit, on-demand cloud fingerprint inspection. Nothing is probed until
//! the user clicks the button; no batch or automatic requests are made.

use crate::infra::fingerprint::probe_file_fingerprint;
use crate::theme::{Palette, tabular_figures};
use crate::views::components::compact_section_card;
use gpui_kit::assets::IconName;
use gpui_kit::component::{
    ActiveTheme as _, Disableable as _, Sizable as _, StyledExt as _,
    button::{Button, ButtonVariants as _},
    h_flex, v_flex,
};
use gpui_kit::*;
use olyvo_domain::CloudPath;
use olyvo_rclone::{FileFingerprint, RcloneFailure};
use std::{
    rc::Rc,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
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
}

impl Drop for FingerprintView {
    fn drop(&mut self) {
        self.cancel.store(true, Ordering::Relaxed);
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
        cx.notify();
    }

    fn probe(&mut self, cx: &mut Context<Self>) {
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
                    let digest = digest.clone();
                    let on_notice = self.on_notice.clone();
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
                                Button::new(SharedString::from(format!(
                                    "fingerprint-copy-{algorithm}"
                                )))
                                .ghost()
                                .xsmall()
                                .icon(IconName::Copy)
                                .accessibility_label(format!("复制 {algorithm} 云端哈希"))
                                .on_click(
                                    move |_, window, cx| {
                                        cx.write_to_clipboard(ClipboardItem::new_string(
                                            digest.clone(),
                                        ));
                                        on_notice("已复制云端哈希", window, cx);
                                    },
                                ),
                            ),
                    );
                }
            }
        }
        card
    }
}
