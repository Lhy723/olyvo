//! Transfer history dialog.
//!
//! Shows the local copy journal — one row per run with its terminal or
//! interrupted state — and offers a retry entry point for runs that did not
//! complete. Retrying never starts a copy on its own: it reopens the normal
//! confirmation dialog, which re-lists the destination and keeps the
//! non-overwriting skip policy.

use gpui_kit::assets::IconName;
use gpui_kit::component::{
    ActiveTheme as _, Icon, Sizable as _, WindowExt as _, alert::Alert, button::Button, h_flex,
    v_flex,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use olyvo_domain::{CopyPreviewItem, CopyRecord, CopyRecordState};
use olyvo_journal::TransferJournal;
use std::rc::Rc;

/// History shown by the dialog. Loaded before opening so rendering stays pure.
#[derive(Debug, Clone, Default)]
pub(crate) struct TransferHistory {
    pub records: Vec<CopyRecord>,
    pub load_error: Option<SharedString>,
    pub skipped_lines: usize,
    /// Parsed events that could not be folded into a trustworthy record.
    pub ignored_events: usize,
    pub journal_path: Option<SharedString>,
}

impl TransferHistory {
    /// Loads the journal. I/O failures become an actionable message instead of
    /// an empty history, so "no records" is never confused with "unreadable".
    pub(crate) fn load(journal: Option<&TransferJournal>) -> Self {
        let Some(journal) = journal else {
            return Self {
                load_error: Some(SharedString::from(
                    "无法定位本地数据目录，复制记录暂不可用。请检查 HOME 环境变量。",
                )),
                ..Self::default()
            };
        };
        let journal_path = SharedString::from(journal.path().display().to_string());
        match journal.load() {
            Ok(loaded) => Self {
                skipped_lines: loaded.stats.skipped_lines,
                ignored_events: loaded.ignored_events(),
                records: loaded.records(),
                load_error: None,
                journal_path: Some(journal_path),
            },
            Err(error) => Self {
                load_error: Some(SharedString::from(format!(
                    "无法读取本地传输记录（{error}）。请检查磁盘权限后重试。"
                ))),
                journal_path: Some(journal_path),
                ..Self::default()
            },
        }
    }

    pub(crate) fn interrupted_count(&self) -> usize {
        self.records
            .iter()
            .filter(|record| record.is_interrupted())
            .count()
    }

    pub(crate) fn resumable_count(&self) -> usize {
        self.records
            .iter()
            .filter(|record| record.is_resumable())
            .count()
    }
}

type RetryHandler = Rc<dyn Fn(CopyRecord, &mut Window, &mut App)>;

struct TransferCenter {
    history: TransferHistory,
    on_retry: RetryHandler,
}

impl TransferCenter {
    fn retry(&self, record: CopyRecord, window: &mut Window, cx: &mut App) {
        (self.on_retry)(record, window, cx);
    }

    fn render_empty(&self, cx: &App) -> Div {
        v_flex()
            .w_full()
            .gap_2()
            .py_4()
            .items_center()
            .child(
                div()
                    .text_sm()
                    .text_color(cx.theme().foreground)
                    .child("还没有复制记录"),
            )
            .child(
                div()
                    .text_xs()
                    .text_color(cx.theme().muted_foreground)
                    .child("每次复制开始前都会写入本地记录；完成或中断后可以在这里查看。"),
            )
    }

    fn render_row(&self, record: &CopyRecord, cx: &mut Context<Self>) -> Div {
        let theme = cx.theme();
        let (icon, color, label) = record_state_style(record.state, cx);
        let counts = counts_label(record);
        let mut row = v_flex()
            .w_full()
            .min_w_0()
            .gap_1()
            .p_2()
            .rounded(theme.radius)
            .border_1()
            .border_color(theme.border)
            .child(
                h_flex()
                    .w_full()
                    .min_w_0()
                    .items_center()
                    .gap_2()
                    .child(Icon::new(icon).small().text_color(color))
                    .child(
                        div()
                            .flex_shrink_0()
                            .text_sm()
                            .text_color(color)
                            .child(label),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .font_family(theme.mono_font_family.clone())
                            .text_xs()
                            .text_color(theme.foreground)
                            .child(paths_label(record)),
                    )
                    .child(
                        div()
                            .flex_shrink_0()
                            .text_xs()
                            .text_color(theme.muted_foreground)
                            .child(record_age_label(record)),
                    )
                    .when(record.is_resumable(), |this| {
                        let record = record.clone();
                        this.child(
                            Button::new(SharedString::from(format!(
                                "transfers-retry-{}",
                                record.id
                            )))
                            .small()
                            .icon(IconName::RefreshCw)
                            .label("重试")
                            .on_click(cx.listener(
                                move |this, _, window, cx| {
                                    this.retry(record.clone(), window, cx);
                                },
                            )),
                        )
                    }),
            )
            .child(
                div()
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .child(counts),
            );

        if !record.verification_issues.is_empty() {
            row = row.child(div().text_xs().text_color(theme.danger).child(format!(
                "校验未通过：{}",
                record.verification_issues.join("、")
            )));
        }

        row
    }
}

impl Render for TransferCenter {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let mut body = v_flex().w_full().gap_2().p_1();

        if let Some(message) = &self.history.load_error {
            body = body.child(
                Alert::error("transfers-load-error", message.clone()).title("无法读取本地传输记录"),
            );
        }
        if self.history.skipped_lines > 0 || self.history.ignored_events > 0 {
            let mut details = Vec::new();
            if self.history.skipped_lines > 0 {
                details.push(format!("{} 行无法解析", self.history.skipped_lines));
            }
            if self.history.ignored_events > 0 {
                details.push(format!(
                    "{} 条内容不可信（例如路径无效）",
                    self.history.ignored_events
                ));
            }
            body = body.child(
                Alert::warning(
                    "transfers-skipped-lines",
                    format!("{}；其他记录仍然可用。", details.join("，")),
                )
                .title("部分记录无法读取"),
            );
        }

        if self.history.records.is_empty() {
            body = body.child(self.render_empty(cx));
        } else {
            let resumable = self.history.resumable_count();
            body = body.child(
                h_flex()
                    .w_full()
                    .items_center()
                    .gap_2()
                    .text_xs()
                    .text_color(cx.theme().muted_foreground)
                    .child(SharedString::from(format!(
                        "共 {} 条记录",
                        self.history.records.len()
                    )))
                    .when(resumable > 0, |this| {
                        this.child(SharedString::from(format!("· {resumable} 条可重试")))
                    }),
            );
            let records: Vec<CopyRecord> = self
                .history
                .records
                .iter()
                .rev()
                .take(MAX_VISIBLE_RECORDS)
                .cloned()
                .collect();
            // The list scrolls on its own so a long history cannot push the
            // dialog footer off screen.
            let mut list: Stateful<Div> = v_flex()
                .id("transfers-list")
                .w_full()
                .gap_2()
                .max_h(px(420.))
                .overflow_y_scroll();
            for record in &records {
                list = list.child(self.render_row(record, cx));
            }
            body = body.child(list);
            if self.history.records.len() > records.len() {
                body = body.child(
                    div()
                        .text_xs()
                        .text_color(cx.theme().muted_foreground)
                        .child(format!(
                            "仅显示最近 {} 条，共 {} 条记录。",
                            MAX_VISIBLE_RECORDS,
                            self.history.records.len()
                        )),
                );
            }
        }

        body.child(
            div()
                .text_xs()
                .text_color(cx.theme().muted_foreground)
                .child("重试会在确认后重新复制未完成的项；同名文件仍会跳过，不会覆盖、删除或移动任何文件。"),
        )
    }
}

const MAX_VISIBLE_RECORDS: usize = 40;

fn record_state_style(state: CopyRecordState, cx: &App) -> (IconName, Hsla, &'static str) {
    let theme = cx.theme();
    match state {
        CopyRecordState::Completed => (IconName::CircleCheck, theme.success, "已完成"),
        CopyRecordState::Failed => (IconName::CircleX, theme.danger, "未完成"),
        CopyRecordState::Cancelled => (IconName::CircleMinus, theme.warning, "已取消"),
        CopyRecordState::Interrupted => (IconName::CircleDashed, theme.warning, "已中断"),
    }
}

pub(crate) fn paths_label(record: &CopyRecord) -> SharedString {
    SharedString::from(format!("{} → {}", record.source, record.destination))
}

pub(crate) fn record_age_label(record: &CopyRecord) -> SharedString {
    let now = crate::ui::unix_now();
    SharedString::from(olyvo_journal::elapsed_label(record.started_at, now))
}

pub(crate) fn counts_label(record: &CopyRecord) -> SharedString {
    let (copied, skipped, failed, pending) = record.counts();
    let mut label = format!("已复制 {copied} · 跳过 {skipped}");
    if failed > 0 {
        label.push_str(&format!(" · 失败 {failed}"));
    }
    if pending > 0 {
        label.push_str(&format!(" · 待处理 {pending}"));
    }
    SharedString::from(label)
}

/// Maps a retryable record into preview items for the confirmation dialog.
pub(crate) fn retry_preview_items(record: &CopyRecord) -> Vec<CopyPreviewItem> {
    record
        .retry_items()
        .into_iter()
        .map(|item| CopyPreviewItem {
            name: item.name,
            is_dir: item.is_dir,
            // Sizes were never journaled; the preview says 大小未知 rather
            // than inventing a byte count.
            bytes: None,
        })
        .collect()
}

/// Opens the transfer history dialog.
pub(crate) fn open_transfer_center(
    window: &mut Window,
    cx: &mut App,
    history: TransferHistory,
    on_retry: impl Fn(CopyRecord, &mut Window, &mut App) + 'static,
) {
    let on_retry: RetryHandler = Rc::new(on_retry);
    let state = cx.new(|_| TransferCenter { history, on_retry });
    let journal_path = state.read(cx).history.journal_path.clone();
    window.open_dialog(cx, move |dialog, _window, cx| {
        let journal_path = journal_path.clone();
        dialog
            .title("传输记录")
            .w(px(620.))
            .child(state.clone())
            .footer(
                h_flex()
                    .w_full()
                    .items_center()
                    .gap_2()
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .font_family(cx.theme().mono_font_family.clone())
                            .text_xs()
                            .text_color(cx.theme().muted_foreground)
                            .child(
                                journal_path
                                    .unwrap_or_else(|| SharedString::from("本地日志不可用")),
                            ),
                    )
                    .child(
                        Button::new("transfers-close")
                            .label("关闭")
                            .on_click(|_, window, cx| window.close_dialog(cx)),
                    ),
            )
    });
}
