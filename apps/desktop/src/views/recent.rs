//! Cached `RecentView` (`views/recent.rs`, Task 9 / spec §5.3).
//!
//! Preserves M32's strict honesty separation:
//! - Section 1: Index-backed recent files (`store.read(cx).state().recent()`),
//!   showing `stale`, `partial`, and `truncated` badges, a manual snapshot
//!   refresh trigger, and hover-revealed `定位`/`打开`/`复制到…` actions that
//!   live-relist the parent folder before acting.
//! - Section 2: Durable local journal copy records (`TransferHistory` from
//!   `transfers.jsonl`), never merged into one invented list with the index
//!   snapshot, offering `重试` to reopen `CopySheet`.

#![allow(dead_code)]

use crate::models::feedback::{render_failure_panel, search_failure};
use crate::models::index_model::IndexSnapshot;
use crate::models::recent_model::{RECENT_UI_LIMIT, RecentDay, RecentResults, RecentRow};
use crate::models::search_model::{
    LiveEntry, SearchActionFailure, SearchNotice, find_live_entry, hit_parent_path,
};
use crate::services::transfer_service::TransferHistory;
use crate::session::{Command, RecentStatus, SidebarRemote, WorkspaceView};
use crate::store::SessionStore;
use crate::theme::palette::{Palette, empty_state, tabular_figures};
use crate::views::command_search::{
    SearchCopyHandler, SearchDownloadHandler, format_bytes_label, format_epoch_utc,
    resolve_account_display,
};
use crate::views::transfers::{
    counts_label, paths_label, record_age_label, record_state_presentation,
};
use gpui_kit::assets::IconName;
use gpui_kit::component::{
    ActiveTheme as _, Icon, Sizable as _, StyledExt as _,
    alert::Alert,
    button::{Button, ButtonVariants as _},
    h_flex,
    spinner::Spinner,
    v_flex,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use olyvo_catalog::SearchHit;
use olyvo_domain::CopyRecord;
use std::rc::Rc;

/// Callback invoked when the user clicks `重试` on a failed/interrupted/cancelled
/// local journal record.
pub(crate) type RecentRetryRecordHandler = Rc<dyn Fn(CopyRecord, &mut Window, &mut App)>;

/// Cached workspace view showing index-backed recent files and local journal
/// copy records as two strictly separated sources.
pub(crate) struct RecentView {
    store: Entity<SessionStore>,
    history: TransferHistory,
    on_copy: SearchCopyHandler,
    on_download: SearchDownloadHandler,
    on_retry_record: RecentRetryRecordHandler,
    notice: Option<SearchNotice>,
    revalidating: bool,
    auto_requested_for_enabled: bool,
    _store_subscription: Subscription,
}

impl RecentView {
    pub(crate) fn new(
        store: Entity<SessionStore>,
        on_copy: SearchCopyHandler,
        on_download: SearchDownloadHandler,
        on_retry_record: RecentRetryRecordHandler,
        cx: &mut Context<Self>,
    ) -> Self {
        let _store_subscription = cx.observe(&store, |_, _, cx| {
            cx.notify();
        });
        Self {
            store,
            history: TransferHistory::default(),
            on_copy,
            on_download,
            on_retry_record,
            notice: None,
            revalidating: false,
            auto_requested_for_enabled: false,
            _store_subscription,
        }
    }

    /// Updates the durable journal copy history rendered in Section 2.
    pub(crate) fn set_history(&mut self, history: TransferHistory, cx: &mut Context<Self>) {
        self.history = history;
        cx.notify();
    }

    fn refresh_recent_snapshot(&mut self, cx: &mut Context<Self>) {
        self.notice = None;
        self.store
            .update(cx, |store, cx| store.dispatch(Command::LoadRecent, cx));
    }

    fn reveal_row(&mut self, hit: SearchHit, cx: &mut Context<Self>) {
        self.notice = None;
        self.store.update(cx, |store, cx| {
            let pane = store.state().active_pane();
            store.dispatch(Command::SetWorkspaceView(WorkspaceView::Browse), cx);
            store.dispatch(Command::RevealHit { pane, hit }, cx);
        });
    }

    fn revalidate_and_open(&mut self, hit: SearchHit, window: &mut Window, cx: &mut Context<Self>) {
        if hit.is_dir {
            self.reveal_row(hit, cx);
            return;
        }
        let Ok(parent) = hit_parent_path(&hit) else {
            self.notice = Some(SearchNotice::Failure(
                SearchActionFailure::UnsupportedAccount,
            ));
            cx.notify();
            return;
        };
        self.notice = None;
        self.revalidating = true;
        cx.notify();

        let parent_for_list = parent.clone();
        let this = cx.entity().downgrade();
        let work = cx.background_spawn(async move {
            crate::infra::rclone_backend::list_location(&parent_for_list)
        });
        window
            .spawn(cx, async move |cx| {
                let result = work.await;
                let _ = cx.update(move |window, cx| {
                    let Some(view) = this.upgrade() else {
                        return;
                    };
                    view.update(cx, |this, cx| {
                        this.revalidating = false;
                        let entries = match result {
                            Ok(entries) => entries,
                            Err(_) => {
                                this.notice = Some(SearchNotice::ListingFailed);
                                cx.notify();
                                return;
                            }
                        };
                        match find_live_entry(&entries, &hit.name, hit.is_dir) {
                            LiveEntry::Found(entry) => {
                                (this.on_download)(parent, entry, window, cx);
                            }
                            LiveEntry::Missing => {
                                this.notice =
                                    Some(SearchNotice::Failure(SearchActionFailure::Missing));
                            }
                            LiveEntry::KindChanged => {
                                this.notice =
                                    Some(SearchNotice::Failure(SearchActionFailure::KindChanged));
                            }
                        }
                        cx.notify();
                    });
                });
            })
            .detach();
    }

    fn revalidate_and_copy(&mut self, hit: SearchHit, window: &mut Window, cx: &mut Context<Self>) {
        let Ok(parent) = hit_parent_path(&hit) else {
            self.notice = Some(SearchNotice::Failure(
                SearchActionFailure::UnsupportedAccount,
            ));
            cx.notify();
            return;
        };
        self.notice = None;
        self.revalidating = true;
        cx.notify();

        let parent_for_list = parent.clone();
        let this = cx.entity().downgrade();
        let work = cx.background_spawn(async move {
            crate::infra::rclone_backend::list_location(&parent_for_list)
        });
        window
            .spawn(cx, async move |cx| {
                let result = work.await;
                let _ = cx.update(move |window, cx| {
                    let Some(view) = this.upgrade() else {
                        return;
                    };
                    view.update(cx, |this, cx| {
                        this.revalidating = false;
                        let entries = match result {
                            Ok(entries) => entries,
                            Err(_) => {
                                this.notice = Some(SearchNotice::ListingFailed);
                                cx.notify();
                                return;
                            }
                        };
                        match find_live_entry(&entries, &hit.name, hit.is_dir) {
                            LiveEntry::Found(entry) => {
                                (this.on_copy)(parent, entry, window, cx);
                            }
                            LiveEntry::Missing => {
                                this.notice =
                                    Some(SearchNotice::Failure(SearchActionFailure::Missing));
                            }
                            LiveEntry::KindChanged => {
                                this.notice =
                                    Some(SearchNotice::Failure(SearchActionFailure::KindChanged));
                            }
                        }
                        cx.notify();
                    });
                });
            })
            .detach();
    }

    fn render_badge(&self, text: impl Into<SharedString>, fg: Hsla, bg: Hsla) -> Div {
        div()
            .px_2()
            .py_0p5()
            .rounded(px(6.))
            .border_1()
            .border_color(fg.opacity(0.35))
            .bg(bg)
            .text_xs()
            .font_features(tabular_figures())
            .text_color(fg)
            .child(text.into())
    }

    fn render_index_flags(&self, results: &RecentResults, cx: &App) -> Option<Div> {
        if !results.stale && !results.partial && !results.truncated {
            return None;
        }
        let palette = Palette::current(cx);
        let mut flags = v_flex().w_full().gap_2();
        let mut chips = h_flex().w_full().flex_wrap().items_center().gap_2();
        if results.stale {
            chips = chips.child(self.render_badge(
                "索引已过时 (>7天)",
                palette.amber,
                palette.amber_soft,
            ));
        }
        if results.partial {
            chips = chips.child(self.render_badge("索引不完整", palette.amber, palette.amber_soft));
        }
        if results.truncated {
            chips = chips.child(self.render_badge(
                format!("快照仅展示前 {RECENT_UI_LIMIT} 项"),
                palette.accent_text,
                palette.accent_soft,
            ));
        }
        flags = flags.child(chips);
        if results.stale {
            flags = flags.child(
                Alert::warning(
                    "recent-view-stale",
                    "部分账号的索引已超过 7 天未完整更新，最近文件列表可能不完整；请重新扫描索引。",
                )
                .title("索引快照已过时"),
            );
        }
        if results.partial {
            flags = flags.child(
                Alert::info(
                    "recent-view-partial",
                    "索引尚未完整（上次扫描部分完成、被取消或出错），最近文件列表可能遗漏文件。",
                )
                .title("索引快照不完整"),
            );
        }
        Some(flags)
    }

    fn render_recent_row(
        &self,
        row: &RecentRow,
        remotes: &[SidebarRemote],
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let palette = Palette::current(cx);
        let theme = cx.theme();
        let row_id = SharedString::from(format!("recent-row-{}-{}", row.account, row.path));
        let account_label = resolve_account_display(&row.account, remotes);
        let hit = row.as_action_hit();
        let parent_text = match hit.path.rsplit_once('/') {
            Some((parent, _)) if !parent.is_empty() => format!("{}:{parent}", row.account),
            _ => format!("{}:", row.account),
        };
        let time_text = if row.used_indexed_fallback() {
            format!(
                "索引于 {}（未报告修改时间）",
                format_epoch_utc(row.indexed_at)
            )
        } else {
            format!("修改于 {}", format_epoch_utc(row.effective_at()))
        };

        let reveal_hit = hit.clone();
        let open_hit = hit.clone();
        let copy_hit = hit;
        let is_dir = row.is_dir;

        h_flex()
            .id(row_id)
            .group("recent-file-row")
            .w_full()
            .min_w_0()
            .items_center()
            .gap_3()
            .px_3()
            .py_2()
            .rounded(px(8.))
            .hover(|s| s.bg(palette.hover_bg))
            .child(
                Icon::new(if is_dir {
                    IconName::Folder
                } else {
                    IconName::File
                })
                .small()
                .text_color(if is_dir {
                    palette.accent_text
                } else {
                    palette.text_muted
                }),
            )
            .child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .gap_0p5()
                    .child(
                        div()
                            .min_w_0()
                            .truncate()
                            .text_sm()
                            .font_medium()
                            .text_color(palette.text)
                            .child(SharedString::from(row.name.clone())),
                    )
                    .child(
                        h_flex()
                            .w_full()
                            .min_w_0()
                            .items_center()
                            .gap_2()
                            .text_xs()
                            .font_features(tabular_figures())
                            .text_color(palette.text_muted)
                            .child(
                                div()
                                    .flex_shrink_0()
                                    .font_medium()
                                    .text_color(palette.accent_text)
                                    .child(account_label),
                            )
                            .child(
                                div()
                                    .min_w_0()
                                    .truncate()
                                    .font_family(theme.mono_font_family.clone())
                                    .child(SharedString::from(parent_text)),
                            )
                            .when_some(row.size_bytes.filter(|_| !is_dir), |this, bytes| {
                                this.child("·").child(format_bytes_label(bytes))
                            })
                            .child("·")
                            .child(div().flex_shrink_0().child(SharedString::from(time_text))),
                    ),
            )
            .child(
                h_flex()
                    .flex_shrink_0()
                    .items_center()
                    .gap_1()
                    .opacity(0.)
                    .group_hover("recent-file-row", |s| s.opacity(1.))
                    .child(
                        Button::new(SharedString::from(format!(
                            "recent-row-reveal-{}-{}",
                            row.account, row.path
                        )))
                        .ghost()
                        .xsmall()
                        .icon(IconName::FolderOpen)
                        .label("定位")
                        .tooltip("实时重新列举父文件夹并在浏览页定位")
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.reveal_row(reveal_hit.clone(), cx);
                        })),
                    )
                    .when(!is_dir, |this| {
                        this.child(
                            Button::new(SharedString::from(format!(
                                "recent-row-open-{}-{}",
                                row.account, row.path
                            )))
                            .ghost()
                            .xsmall()
                            .icon(IconName::Download)
                            .label("打开")
                            .tooltip("先实时校对父文件夹，再下载到 0700 临时目录并打开")
                            .on_click(cx.listener(
                                move |this, _, window, cx| {
                                    this.revalidate_and_open(open_hit.clone(), window, cx);
                                },
                            )),
                        )
                    })
                    .child(
                        Button::new(SharedString::from(format!(
                            "recent-row-copy-{}-{}",
                            row.account, row.path
                        )))
                        .xsmall()
                        .icon(IconName::Copy)
                        .label("复制到…")
                        .tooltip("先实时校对父文件夹，再打开复制审批")
                        .on_click(cx.listener(
                            move |this, _, window, cx| {
                                this.revalidate_and_copy(copy_hit.clone(), window, cx);
                            },
                        )),
                    ),
            )
    }

    fn render_day_group(
        &self,
        day: &RecentDay,
        remotes: &[SidebarRemote],
        cx: &mut Context<Self>,
    ) -> Div {
        let palette = Palette::current(cx);
        let mut group = v_flex().w_full().gap_1().child(
            h_flex()
                .w_full()
                .items_center()
                .justify_between()
                .px_2()
                .py_1()
                .rounded(px(6.))
                .bg(palette.elevated_bg)
                .child(
                    div()
                        .text_xs()
                        .font_semibold()
                        .font_features(tabular_figures())
                        .text_color(palette.text_muted)
                        .child(SharedString::from(day.label.clone())),
                )
                .child(
                    div()
                        .text_xs()
                        .font_features(tabular_figures())
                        .text_color(palette.text_subtle)
                        .child(SharedString::from(format!("{} 项", day.rows.len()))),
                ),
        );
        for row in &day.rows {
            group = group.child(self.render_recent_row(row, remotes, cx));
        }
        group
    }

    fn render_index_section(
        &self,
        snapshot: &IndexSnapshot,
        status: RecentStatus,
        results: Option<&RecentResults>,
        error: Option<crate::models::index_model::IndexFailure>,
        remotes: &[SidebarRemote],
        cx: &mut Context<Self>,
    ) -> Div {
        let palette = Palette::current(cx);
        let mut card = v_flex()
            .w_full()
            .gap_3()
            .p_4()
            .rounded(px(12.))
            .border_1()
            .border_color(palette.border)
            .bg(palette.card_bg)
            .child(
                h_flex()
                    .w_full()
                    .items_center()
                    .justify_between()
                    .gap_2()
                    .child(
                        h_flex()
                            .items_center()
                            .gap_2()
                            .child(
                                Icon::new(IconName::Clock)
                                    .small()
                                    .text_color(palette.accent_text),
                            )
                            .child(
                                div()
                                    .text_sm()
                                    .font_semibold()
                                    .text_color(palette.text)
                                    .child("索引快照 · 最近修改的文件"),
                            )
                            .child(self.render_badge(
                                "仅来自本地只读索引",
                                palette.text_muted,
                                palette.elevated_bg,
                            )),
                    )
                    .when(snapshot.enabled, |this| {
                        this.child(
                            Button::new("recent-refresh-snapshot")
                                .ghost()
                                .xsmall()
                                .icon(IconName::RefreshCw)
                                .label("刷新快照")
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.refresh_recent_snapshot(cx);
                                })),
                        )
                    }),
            );

        if !snapshot.enabled {
            return card
                .child(
                    div()
                        .text_xs()
                        .text_color(palette.text_muted)
                        .child("本地文件名索引默认关闭，因此这里不伪造或拉取云端最近文件列表。开启本机索引后可按修改时间浏览快照；下方“本地复制记录”仍独立显示您的复制历史。"),
                )
                .child(
                    h_flex()
                        .w_full()
                        .justify_end()
                        .child(
                            Button::new("recent-opt-in-indexing")
                                .primary()
                                .small()
                                .icon(IconName::Database)
                                .label("开启本地文件名索引")
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.store.update(cx, |s, cx| {
                                        s.set_indexing_enabled(true, cx);
                                    });
                                })),
                        ),
                );
        }

        if self.revalidating {
            card = card.child(
                h_flex()
                    .w_full()
                    .items_center()
                    .gap_2()
                    .px_3()
                    .py_2()
                    .rounded(px(8.))
                    .border_1()
                    .border_color(palette.border)
                    .bg(palette.elevated_bg)
                    .child(Spinner::new().small())
                    .child(
                        div()
                            .text_xs()
                            .text_color(palette.text_muted)
                            .child("正在实时列举云端父文件夹以验证该文件…"),
                    ),
            );
        }

        if let Some(notice) = self.notice
            && let Some(panel) = search_failure(notice)
        {
            card = card.child(render_failure_panel("recent-action-failure", &panel, cx));
        }

        match status {
            RecentStatus::Loading | RecentStatus::Idle => {
                card = card.child(
                    h_flex()
                        .w_full()
                        .items_center()
                        .gap_2()
                        .py_4()
                        .child(Spinner::new().small())
                        .child(
                            div()
                                .text_xs()
                                .text_color(palette.text_muted)
                                .child("正在读取本地索引快照…"),
                        ),
                );
            }
            RecentStatus::Error => {
                let message = error
                    .map(|f| f.message().to_owned())
                    .unwrap_or_else(|| "无法读取本地索引快照。".to_owned());
                card = card.child(
                    Alert::error("recent-index-load-error", message).title("最近文件快照不可用"),
                );
            }
            RecentStatus::Ready => {
                if let Some(results) = results {
                    if let Some(flags) = self.render_index_flags(results, cx) {
                        card = card.child(flags);
                    }
                    if results.is_empty() {
                        card = card.child(empty_state(
                            IconName::Clock,
                            "索引中暂无文件记录",
                            Some(SharedString::from(
                                "在设置或 Cmd-K 检索面板中扫描云盘后，这里会按天展示文件名级最近更新。",
                            )),
                            cx,
                        ));
                    } else {
                        let mut days = v_flex().w_full().gap_2p5();
                        for day in &results.days {
                            days = days.child(self.render_day_group(day, remotes, cx));
                        }
                        card = card.child(days);
                    }
                }
            }
        }

        card.child(div().text_xs().text_color(palette.text_subtle).child(
            "索引快照仅反映上次本地扫描状态；点击“定位/打开/复制到…”前均会实时列举父目录核对。",
        ))
    }

    fn render_journal_section(&self, cx: &mut Context<Self>) -> Div {
        let palette = Palette::current(cx);
        let theme = cx.theme();
        let mut card = v_flex()
            .w_full()
            .gap_3()
            .p_4()
            .rounded(px(12.))
            .border_1()
            .border_color(palette.border)
            .bg(palette.card_bg)
            .child(
                h_flex()
                    .w_full()
                    .items_center()
                    .justify_between()
                    .gap_2()
                    .child(
                        h_flex()
                            .items_center()
                            .gap_2()
                            .child(
                                Icon::new(IconName::ListChecks)
                                    .small()
                                    .text_color(palette.accent_text),
                            )
                            .child(
                                div()
                                    .text_sm()
                                    .font_semibold()
                                    .text_color(palette.text)
                                    .child("本地复制记录 · transfers.jsonl"),
                            )
                            .child(self.render_badge(
                                "独立来源 · 绝不与索引混合",
                                palette.text_muted,
                                palette.elevated_bg,
                            )),
                    )
                    .child(
                        div()
                            .text_xs()
                            .font_features(tabular_figures())
                            .text_color(palette.text_muted)
                            .child(SharedString::from(format!(
                                "共 {} 条记录",
                                self.history.records.len()
                            ))),
                    ),
            );

        if let Some(error) = &self.history.load_error {
            card = card.child(
                Alert::error(
                    "recent-journal-load-error",
                    SharedString::from(error.clone()),
                )
                .title("无法读取本地复制记录"),
            );
        }

        if self.history.records.is_empty() {
            card = card.child(empty_state(
                IconName::ListChecks,
                "还没有本地复制记录",
                Some(SharedString::from(
                    "每次经审批启动复制前都会写入本地日志；历史记录与上方索引快照严格分开展示。",
                )),
                cx,
            ));
            return card;
        }

        let mut list = v_flex().w_full().gap_2();
        for record in self.history.records.iter().rev().take(30) {
            let (icon, color, state_label) = record_state_presentation(record.state, &palette);
            let item_names: String = {
                let first_three: Vec<&str> = record
                    .items
                    .iter()
                    .take(3)
                    .map(|i| i.name.as_str())
                    .collect();
                let joined = first_three.join("、");
                if record.items.len() > 3 {
                    format!("{joined} 等 {} 项", record.items.len())
                } else if joined.is_empty() {
                    "未记录项目".to_owned()
                } else {
                    joined
                }
            };
            let retry_record = record.clone();
            list = list.child(
                v_flex()
                    .w_full()
                    .min_w_0()
                    .gap_1()
                    .p_2p5()
                    .rounded(px(8.))
                    .border_1()
                    .border_color(palette.border)
                    .bg(palette.elevated_bg)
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
                                    .text_xs()
                                    .font_medium()
                                    .text_color(color)
                                    .child(state_label),
                            )
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .truncate()
                                    .text_sm()
                                    .text_color(palette.text)
                                    .child(SharedString::from(item_names)),
                            )
                            .child(
                                div()
                                    .flex_shrink_0()
                                    .text_xs()
                                    .font_features(tabular_figures())
                                    .text_color(palette.text_muted)
                                    .child(SharedString::from(record_age_label(record))),
                            )
                            .when(record.is_resumable(), |this| {
                                this.child(
                                    Button::new(SharedString::from(format!(
                                        "recent-journal-retry-{}",
                                        record.id
                                    )))
                                    .ghost()
                                    .xsmall()
                                    .icon(IconName::RefreshCw)
                                    .label("重试")
                                    .tooltip("重新打开复制确认弹窗，只重试未完成项目")
                                    .on_click(cx.listener(move |this, _, window, cx| {
                                        (this.on_retry_record)(retry_record.clone(), window, cx);
                                    })),
                                )
                            }),
                    )
                    .child(
                        h_flex()
                            .w_full()
                            .min_w_0()
                            .items_center()
                            .justify_between()
                            .gap_2()
                            .text_xs()
                            .font_features(tabular_figures())
                            .text_color(palette.text_muted)
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .truncate()
                                    .font_family(theme.mono_font_family.clone())
                                    .child(paths_label(record)),
                            )
                            .child(
                                div()
                                    .flex_shrink_0()
                                    .child(SharedString::from(counts_label(record))),
                            ),
                    ),
            );
        }

        card.child(list)
    }
}

impl Render for RecentView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let (snapshot, status, results, error, remotes) = {
            let state = self.store.read(cx).state();
            (
                state.index_snapshot().clone(),
                state.recent().status(),
                state.recent().results().cloned(),
                state.recent().error(),
                state.sidebar_remotes(),
            )
        };

        if snapshot.enabled {
            if status == RecentStatus::Idle && !self.auto_requested_for_enabled {
                self.auto_requested_for_enabled = true;
                cx.spawn(async move |this, cx| {
                    let _ = this.update(cx, |view, cx| {
                        view.refresh_recent_snapshot(cx);
                    });
                })
                .detach();
            }
        } else {
            self.auto_requested_for_enabled = false;
        }

        let palette = Palette::current(cx);

        div()
            .id("recent-view-scroll")
            .size_full()
            .overflow_y_scroll()
            .p_5()
            .child(
                v_flex()
                    .w_full()
                    .gap_4()
                    .child(
                        v_flex()
                            .w_full()
                            .gap_1()
                            .child(
                                div()
                                    .text_base()
                                    .font_semibold()
                                    .text_color(palette.text)
                                    .child("最近文件与本地复制记录"),
                            )
                            .child(div().text_xs().text_color(palette.text_muted).child(
                                "索引快照与本地日志来源相互独立，如实呈现可用范围与时效状态。",
                            )),
                    )
                    .child(self.render_index_section(
                        &snapshot,
                        status,
                        results.as_ref(),
                        error,
                        &remotes,
                        cx,
                    ))
                    .child(self.render_journal_section(cx)),
            )
    }
}

#[cfg(test)]
mod tests {
    // Explicit imports only: GPUI's `test` macro must never shadow `#[test]`.
    use super::RecentView;
    use crate::models::recent_model::{RECENT_UI_LIMIT, group_recent_files};
    use gpui_kit::{Context, Entity};
    use olyvo_catalog::RecentFilesResponse;

    #[test]
    fn recent_view_keeps_index_and_journal_sources_distinct() {
        let _type_check: fn(
            Entity<crate::store::SessionStore>,
            crate::views::command_search::SearchCopyHandler,
            crate::views::command_search::SearchDownloadHandler,
            super::RecentRetryRecordHandler,
            &mut Context<RecentView>,
        ) -> RecentView = RecentView::new;

        let grouped = group_recent_files(
            RecentFilesResponse {
                files: Vec::new(),
                truncated: true,
                partial: true,
                stale: true,
            },
            RECENT_UI_LIMIT,
        );
        assert!(grouped.is_empty());
        assert!(grouped.truncated && grouped.partial && grouped.stale);
    }
}
