//! Read-only side-by-side compare of the two files selected in the two panes
//! (V8-5B).
//!
//! The dual-pane toolbar enables "对比所选两文件" only when each pane has
//! exactly one *file* selected ([`crate::session::compare_pair_gate`]). The card
//! then lines up both names — which need not match, so a renamed copy can be
//! checked against its original — the remote and relative path, the reported
//! byte count with its difference, the modified time, media metadata read on
//! demand from a bounded head slice, and one explicit parallel provider-hash
//! comparison.
//!
//! Every read is read-only: `rclone cat --offset 0 --count <n>` for a header,
//! `rclone lsjson --hash --stat <remote:path>` for a checksum, both with null
//! stderr. Nothing is written, overwritten or moved and no probe starts by
//! itself. Closing the card — `Esc` through `Command::CloseSheet`, or a click on
//! 关闭 — drops this view, which cancels the parallel hash pair and the shared
//! media token, so no child process outlives the card.
//!
//! The card's entrance rides the shell's shared `motion::overlay_transition`
//! (`OlyvoApp::render_sheet_overlay`), so it opens on the same curve and duration
//! as the other modal overlays and snaps open in one frame under Reduce Motion.
//! The view deliberately adds no entrance of its own, which would fade it twice.

use super::file_compare_state::{
    ByteDiff, HashCompare, HashState, MediaCancel, MediaState, ProbeOutcome, byte_diff,
    format_size_cell, hash_message, read_hashes, read_media_head,
};
use crate::infra::media_meta::supports_header_metadata_probe;
use crate::session::{Command, FileComparePair, FileCompareTarget};
use crate::store::SessionStore;
use crate::theme::Palette;
use crate::views::components::{COPY_CONFIRM_MS, CopyFeedbackState, section_card};
use crate::views::format::format_modified;
use gpui_kit::assets::IconName;
use gpui_kit::component::{
    Disableable as _, Icon, Sizable as _, StyledExt as _,
    button::{Button, ButtonVariants as _},
    h_flex, v_flex,
};
use gpui_kit::*;
use olyvo_domain::HashComparison;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

pub(crate) struct FileCompareSheet {
    store: Entity<SessionStore>,
    left: FileCompareTarget,
    right: FileCompareTarget,
    hash: HashCompare,
    media: [MediaState; 2],
    /// One token for both columns' bounded head reads; `Drop` flips it so a
    /// closed card cannot leave a media child behind.
    media_cancel: MediaCancel,
    /// 800 ms "已复制" confirmation, one per column.
    copied_path: [CopyFeedbackState; 2],
    /// Expiry generation and cancellation token of each column's confirmation.
    copy_expiries: [Option<(u64, Arc<AtomicBool>)>; 2],
}

impl Drop for FileCompareSheet {
    fn drop(&mut self) {
        // Closing the card must never leave a child process running: the
        // parallel hash pair and both bounded media head reads stop here, and
        // any pending copy confirmation expires with the card.
        self.hash.cancel_running();
        self.media_cancel.cancel();
        for (_, cancelled) in self.copy_expiries.iter().flatten() {
            cancelled.store(true, Ordering::Relaxed);
        }
    }
}

impl FileCompareSheet {
    pub(crate) fn new(
        store: Entity<SessionStore>,
        pair: FileComparePair,
        cx: &mut Context<Self>,
    ) -> Self {
        let mut view = Self {
            store,
            left: pair.left,
            right: pair.right,
            hash: HashCompare::default(),
            media: [MediaState::Unsupported, MediaState::Unsupported],
            media_cancel: MediaCancel::new(),
            copied_path: [CopyFeedbackState::new(), CopyFeedbackState::new()],
            copy_expiries: [None, None],
        };
        view.probe_media(0, cx);
        view.probe_media(1, cx);
        view
    }

    /// `side` is the pane index: 0 is the left column, 1 the right one.
    fn target(&self, side: usize) -> &FileCompareTarget {
        if side == 0 { &self.left } else { &self.right }
    }

    /// Reads one bounded head slice. Only extensions with a parser are probed,
    /// so comparing two text files issues no request at all, and both sides
    /// share one cancellation token so closing the card stops both at once.
    fn probe_media(&mut self, side: usize, cx: &mut Context<Self>) {
        let target = self.target(side);
        if !supports_header_metadata_probe(&target.entry.name) {
            return;
        }
        let Some(path) = target.path() else {
            return;
        };
        if self.media_cancel.is_cancelled() {
            return;
        }
        let name = target.entry.name.clone();
        let cancel = self.media_cancel.token();
        self.media[side] = MediaState::Loading;
        let work = cx.background_spawn(async move { read_media_head(&name, &path, &cancel) });
        cx.spawn(async move |this, cx| {
            let meta = work.await;
            let _ = this.update(cx, |view, cx| {
                view.media[side] = match meta {
                    Some(meta) => MediaState::Ready(Box::new(meta)),
                    None => MediaState::Failed,
                };
                cx.notify();
            });
        })
        .detach();
    }

    /// One click starts both reads; a click while they run cancels them.
    fn toggle_hash(&mut self, cx: &mut Context<Self>) {
        if self.hash.is_running() {
            if self.hash.request_cancel() {
                cx.notify();
            }
            return;
        }
        let (Some(left_path), Some(right_path)) = (self.left.path(), self.right.path()) else {
            self.hash.fail("文件路径无效；无法发起只读核对");
            cx.notify();
            return;
        };
        let (epoch, cancel) = self.hash.begin();
        cx.notify();
        // Both reads are spawned before either is awaited, so they really run
        // in parallel; each keeps the adapter's 15-second budget, null stderr
        // and the shared cancellation token.
        let left_cancel = Arc::clone(&cancel);
        let left_work = cx.background_spawn(async move { read_hashes(&left_path, &left_cancel) });
        let right_cancel = Arc::clone(&cancel);
        let right_work =
            cx.background_spawn(async move { read_hashes(&right_path, &right_cancel) });
        cx.spawn(async move |this, cx| {
            let left = left_work.await;
            let right = right_work.await;
            let _ = this.update(cx, |view, cx| {
                if view
                    .hash
                    .finish(epoch, ProbeOutcome::of(left), ProbeOutcome::of(right))
                {
                    cx.notify();
                }
            });
        })
        .detach();
    }

    fn close(&mut self, cx: &mut Context<Self>) {
        self.store
            .update(cx, |store, cx| store.dispatch(Command::CloseSheet, cx));
    }

    /// Copies one column's exact cloud location. Two remotes can share a
    /// friendly display name, so the raw string is the only thing that tells
    /// the two sides apart when the user pastes it elsewhere.
    ///
    /// The check icon lives exactly 800 ms, and a newer copy invalidates the
    /// older expiry, so a stale timer can never clear a fresher confirmation.
    fn copy_path(&mut self, side: usize, cx: &mut Context<Self>) {
        let location = self.location_of(cx, side);
        cx.write_to_clipboard(ClipboardItem::new_string(location));
        let generation = self.copied_path[side].begin(Instant::now());
        if let Some((_, cancelled)) = self.copy_expiries[side].take() {
            cancelled.store(true, Ordering::Relaxed);
        }
        let cancelled = Arc::new(AtomicBool::new(false));
        self.copy_expiries[side] = Some((generation, Arc::clone(&cancelled)));
        cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(COPY_CONFIRM_MS))
                .await;
            let _ = this.update(cx, |view, cx| {
                if cancelled.load(Ordering::Relaxed) {
                    return;
                }
                let Some((current, _)) = &view.copy_expiries[side] else {
                    return;
                };
                if *current != generation {
                    return;
                }
                if view.copied_path[side].finish_if_current(generation, Instant::now()) {
                    view.copy_expiries[side] = None;
                    cx.notify();
                }
            });
        })
        .detach();
        cx.notify();
    }

    /// One aligned row: label, left value, right value. Rows share the column
    /// widths, which is what makes two different file names comparable.
    fn row(label: &'static str, left: String, right: String, palette: &Palette) -> Div {
        let cell = |value: String| {
            div()
                .flex_1()
                .min_w_0()
                .truncate()
                .text_xs()
                .text_color(palette.text)
                .child(value)
        };
        h_flex()
            .w_full()
            .min_w_0()
            .items_start()
            .gap_2()
            .child(
                div()
                    .w(px(64.))
                    .flex_shrink_0()
                    .text_xs()
                    .text_color(palette.text_muted)
                    .child(label),
            )
            .child(cell(left))
            .child(cell(right))
    }

    /// One path cell: the cloud location plus its copy button, so either
    /// column can be copied without leaving the card. An invalid path has
    /// nothing worth copying, so it gets no button at all.
    fn path_cell(
        side: usize,
        location: String,
        copyable: bool,
        confirmed: bool,
        palette: &Palette,
        cx: &mut Context<Self>,
    ) -> Div {
        let column = if side == 0 { "左栏" } else { "右栏" };
        let mut cell = h_flex().flex_1().min_w_0().items_center().gap_1().child(
            div()
                .flex_1()
                .min_w_0()
                .truncate()
                .text_xs()
                .text_color(palette.text)
                .child(location),
        );
        if copyable {
            cell = cell.child(
                Button::new(SharedString::from(format!("file-compare-copy-path-{side}")))
                    .ghost()
                    .xsmall()
                    .icon(if confirmed {
                        IconName::CircleCheck
                    } else {
                        IconName::Copy
                    })
                    .accessibility_label(if confirmed {
                        format!("已复制{column}路径")
                    } else {
                        format!("复制{column}路径")
                    })
                    .on_click(cx.listener(move |this, _, _, cx| this.copy_path(side, cx))),
            );
        }
        cell
    }

    /// The 路径 row: same two columns as [`Self::row`], each with its own copy
    /// button and its own 800 ms confirmation.
    fn path_row(&self, palette: &Palette, cx: &mut Context<Self>) -> Div {
        let now = Instant::now();
        let left = self.location_of(cx, 0);
        let right = self.location_of(cx, 1);
        let left_copyable = self.target(0).path().is_some();
        let right_copyable = self.target(1).path().is_some();
        let left_confirmed = self.copied_path[0].is_confirmed_at(now);
        let right_confirmed = self.copied_path[1].is_confirmed_at(now);
        h_flex()
            .w_full()
            .min_w_0()
            .items_start()
            .gap_2()
            .child(
                div()
                    .w(px(64.))
                    .flex_shrink_0()
                    .text_xs()
                    .text_color(palette.text_muted)
                    .child("路径"),
            )
            .child(Self::path_cell(
                0,
                left,
                left_copyable,
                left_confirmed,
                palette,
                cx,
            ))
            .child(Self::path_cell(
                1,
                right,
                right_copyable,
                right_confirmed,
                palette,
                cx,
            ))
    }

    fn name_of(&self, side: usize) -> String {
        self.target(side).entry.name.clone()
    }

    fn remote_of(&self, cx: &App, side: usize) -> String {
        let target = self.target(side);
        self.store
            .read(cx)
            .state()
            .remote_display_name(target.parent.remote())
    }

    /// Remote plus remote-relative folder: the complete cloud location of the
    /// file, with no local filesystem path anywhere.
    fn location_of(&self, cx: &App, side: usize) -> String {
        let target = self.target(side);
        let folder = match target.path() {
            Some(path) => path.relative_path().to_owned(),
            None => return "路径无效".to_owned(),
        };
        let remote = self.remote_of(cx, side);
        if folder.is_empty() {
            format!("{remote}:")
        } else {
            format!("{remote}:{folder}")
        }
    }

    fn modified_of(&self, side: usize) -> String {
        self.target(side)
            .entry
            .modified_at
            .as_deref()
            .map_or_else(|| "未知".to_owned(), |raw| format_modified(raw).to_string())
    }
}

impl Render for FileCompareSheet {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let palette = Palette::current(cx);
        let diff = byte_diff(self.left.entry.bytes, self.right.entry.bytes);
        let diff_tone = match diff {
            ByteDiff::Equal(_) => palette.success,
            ByteDiff::Unknown => palette.text_muted,
            ByteDiff::LeftLarger(_) | ByteDiff::RightLarger(_) => palette.accent_text,
        };
        let (hash_text, finished) = self.hash.state().map_or_else(
            || {
                (
                    "点击后才会并行读取两侧云端哈希；不会自动探测，也不会修改任何文件。".to_owned(),
                    false,
                )
            },
            hash_message,
        );
        let hash_tone = match self.hash.state() {
            Some(HashState::Ready(HashComparison::ContentMatches(_))) => palette.success,
            Some(HashState::Ready(HashComparison::ContentDiffers(_)))
            | Some(HashState::Failed(_)) => palette.danger,
            _ => palette.text_muted,
        };
        let cancelling = self.hash.cancelling();
        let hash_label = if self.hash.is_running() {
            if cancelling {
                "正在取消…"
            } else {
                "取消核对"
            }
        } else if finished {
            "重新比对哈希"
        } else {
            "并行比对哈希（最长 15 秒）"
        };

        v_flex()
            .id("file-compare-modal")
            .w(px(700.))
            .p_5()
            .gap_3()
            .rounded(px(12.))
            .bg(palette.card_bg)
            .border_1()
            .border_color(palette.border_strong)
            .child(
                h_flex()
                    .w_full()
                    .items_center()
                    .gap_2()
                    .child(
                        Icon::new(IconName::Columns2)
                            .small()
                            .text_color(palette.accent_text),
                    )
                    .child(
                        div()
                            .text_size(px(15.))
                            .font_semibold()
                            .text_color(palette.text)
                            .child("对比所选两文件"),
                    ),
            )
            .child(
                div()
                    .text_xs()
                    .text_color(palette.text_muted)
                    .child("只读对比：不写入、不覆盖、不移动任何云端文件；两侧文件名不必相同。"),
            )
            .child(
                section_card(&palette)
                    .child(
                        h_flex()
                            .w_full()
                            .items_center()
                            .gap_2()
                            .child(div().w(px(64.)).flex_shrink_0())
                            .child(
                                div()
                                    .flex_1()
                                    .text_xs()
                                    .text_color(palette.text_muted)
                                    .child("左栏"),
                            )
                            .child(
                                div()
                                    .flex_1()
                                    .text_xs()
                                    .text_color(palette.text_muted)
                                    .child("右栏"),
                            ),
                    )
                    .child(Self::row(
                        "文件",
                        self.name_of(0),
                        self.name_of(1),
                        &palette,
                    ))
                    .child(Self::row(
                        "云盘",
                        self.remote_of(cx, 0),
                        self.remote_of(cx, 1),
                        &palette,
                    ))
                    .child(self.path_row(&palette, cx))
                    .child(Self::row(
                        "字节",
                        format_size_cell(self.left.entry.bytes),
                        format_size_cell(self.right.entry.bytes),
                        &palette,
                    ))
                    .child(Self::row(
                        "修改时间",
                        self.modified_of(0),
                        self.modified_of(1),
                        &palette,
                    ))
                    .child(Self::row(
                        "媒体信息",
                        self.media[0].label(),
                        self.media[1].label(),
                        &palette,
                    )),
            )
            .child(
                div()
                    .w_full()
                    .text_xs()
                    .text_color(diff_tone)
                    .child(diff.label()),
            )
            .child(
                h_flex()
                    .w_full()
                    .items_center()
                    .gap_2()
                    .child(
                        Button::new("file-compare-hash")
                            .ghost()
                            .small()
                            .icon(IconName::ShieldCheck)
                            .label(hash_label)
                            .disabled(cancelling)
                            .accessibility_label(hash_label)
                            .on_click(cx.listener(|this, _, _, cx| this.toggle_hash(cx))),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .text_xs()
                            .text_color(hash_tone)
                            .child(hash_text),
                    ),
            )
            .child(
                h_flex().w_full().justify_end().child(
                    Button::new("file-compare-close")
                        .small()
                        .label("关闭 (Esc)")
                        .on_click(cx.listener(|this, _, _, cx| this.close(cx))),
                ),
            )
    }
}

/// Builds the card for a pair the session already gated.
pub(crate) fn build_file_compare_sheet(
    store: Entity<SessionStore>,
    pair: FileComparePair,
    cx: &mut App,
) -> Entity<FileCompareSheet> {
    cx.new(|cx| FileCompareSheet::new(store, pair, cx))
}

#[cfg(test)]
#[path = "file_compare_sheet_tests.rs"]
mod tests;
