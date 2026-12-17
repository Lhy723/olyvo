//! Arc Home Overview page (`WorkspaceView::Home`): real storage capacity
//! visualization (`BarChart`), multi-dimensional breakdown (`PieChart`), live
//! account health, local catalog summary, and quick actions per managed space.
//!
//! Strictly obeys `AGENTS.md` Rule #3: never invents quota figures for
//! unprobed or unsupported remotes, and never claims a remote is connected
//! without a live probe.
//!
//! The storage-insights section (V3-5B) answers three questions from the local
//! filename index only: the file-type breakdown feeds the existing breakdown
//! chart, and the biggest files plus the duplicate candidates are listed for
//! inspection. It asks the index once when Home is shown and again only on an
//! explicit refresh, never lists a remote, never removes or dedupes anything,
//! and labels every panel "仅基于当前本地索引快照" while the index is partial or
//! stale.

mod charts;
mod insights;
mod overview;
#[cfg(test)]
mod tests;

#[allow(unused_imports)]
pub(crate) use charts::{BarUnit, HomePieMetric, PieSliceDatum, QuotaBarDatum, kind_label};
#[allow(unused_imports)]
pub(crate) use insights::{
    DuplicateGroupRow, HomeInsightsState, InsightFileRow, InsightsFailure, duplicate_export_rows,
};
#[allow(unused_imports)]
pub(crate) use overview::{HomeSummaryViewModel, StorageCardModel};

use crate::infra::saved_searches::SavedSearch;
use crate::infra::workspaces::Workspace;
use crate::services::catalog::{InsightsAnswer, InsightsService};
use crate::services::transfer_service::TransferHistory;
use crate::session::{Command, WorkspaceView};
use crate::store::{SessionStore, StoreEvent};
use crate::theme::palette::Palette;
use crate::theme::tokens::RADIUS_PILL;
use crate::views::components::{BadgeTone, status_badge};
use crate::views::format::human_bytes;
use gpui_kit::assets::IconName;
use gpui_kit::component::{
    Disableable as _, Icon, Sizable as _, StyledExt as _,
    button::{Button, ButtonVariants as _},
    h_flex, v_flex,
};
use gpui_kit::*;
use std::rc::Rc;
use std::sync::mpsc::{Receiver, TryRecvError};

/// At most this many recently saved presets / smart views fit in the Home
/// "快速继续" bar. Both stores already keep newest first; the bar only reads
/// that order and never writes anything.
pub(crate) const QUICK_CONTINUE_LIMIT: usize = 3;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum QuickContinueKind {
    Workspace,
    SavedSearch,
}

/// One entry of the Home "快速继续" bar. `value` is the workspace id or the
/// saved search's exact query, so a click can reopen it losslessly.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct QuickContinueItem {
    pub kind: QuickContinueKind,
    pub id: String,
    pub label: String,
    pub value: String,
    saved_at_nanos: u128,
}

/// What a Home "快速继续" click asks the shell to do.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum QuickContinueIntent {
    OpenWorkspace(String),
    OpenSavedSearch(String),
}

pub(crate) type QuickContinueHandler = Rc<dyn Fn(QuickContinueIntent, &mut Window, &mut App)>;

/// Merges the two newest-first stores into one newest-first list and keeps the
/// first [`QUICK_CONTINUE_LIMIT`] entries.
///
/// The persisted id carries the save timestamp (`workspace-{nanos}-…` /
/// `saved-{nanos}-…`); parsing it is what lets entries from both stores be
/// interleaved by real save time instead of grouping one kind first. An id
/// without a readable timestamp keeps its store order and sorts last.
pub(crate) fn quick_continue_items(
    workspaces: &[Workspace],
    saved_searches: &[SavedSearch],
) -> Vec<QuickContinueItem> {
    let mut items = Vec::with_capacity(workspaces.len() + saved_searches.len());
    for workspace in workspaces {
        items.push(QuickContinueItem {
            kind: QuickContinueKind::Workspace,
            id: workspace.id.clone(),
            label: workspace.name.clone(),
            value: workspace.id.clone(),
            saved_at_nanos: saved_at_nanos(&workspace.id),
        });
    }
    for search in saved_searches {
        items.push(QuickContinueItem {
            kind: QuickContinueKind::SavedSearch,
            id: search.id.clone(),
            label: search.title.clone(),
            value: search.query_string.clone(),
            saved_at_nanos: saved_at_nanos(&search.id),
        });
    }
    // Stable sort keeps each store's newest-first order for unparseable ids.
    items.sort_by_key(|item| std::cmp::Reverse(item.saved_at_nanos));
    items.truncate(QUICK_CONTINUE_LIMIT);
    items
}

fn saved_at_nanos(id: &str) -> u128 {
    id.split_once('-')
        .and_then(|(_, rest)| rest.split('-').next())
        .and_then(|nanos| nanos.parse().ok())
        .unwrap_or(0)
}

pub(crate) struct HomeView {
    store: Entity<SessionStore>,
    active_transfers: usize,
    history: TransferHistory,
    selected_pie_metric: Option<HomePieMetric>,
    insights: HomeInsightsState,
    insights_service: InsightsService,
    /// The in-flight request's answer channel; `None` when nothing is pending.
    insights_answer: Option<Receiver<InsightsAnswer>>,
    /// Outcome of the last row action (path copied, or why it was not).
    insight_notice: Option<&'static str>,
    /// Newest-first snapshots owned by the shell. Empty lists collapse the
    /// whole "快速继续" bar to zero height.
    quick_workspaces: Vec<Workspace>,
    quick_saved_searches: Vec<SavedSearch>,
    on_quick_continue: QuickContinueHandler,
    _subscriptions: Vec<Subscription>,
}

impl HomeView {
    pub(crate) fn new(store: Entity<SessionStore>, cx: &mut Context<Self>) -> Self {
        let sub = cx.subscribe(&store, |_this, _store, _event: &StoreEvent, cx| {
            cx.notify();
        });
        let mut insights_service = InsightsService::new();
        // One wakeup loop for the life of the view: the insights worker signals
        // when an answer is ready, so nobody polls or blocks the UI thread.
        if let Some(mut signal) = insights_service.take_signal() {
            cx.spawn(async move |this, cx| {
                loop {
                    signal.notified().await;
                    if this.update(cx, |view, cx| view.poll_insights(cx)).is_err() {
                        break;
                    }
                }
            })
            .detach();
        }
        let mut view = Self {
            store,
            active_transfers: 0,
            history: TransferHistory::default(),
            selected_pie_metric: None,
            insights: HomeInsightsState::default(),
            insights_service,
            insights_answer: None,
            insight_notice: None,
            quick_workspaces: Vec::new(),
            quick_saved_searches: Vec::new(),
            on_quick_continue: Rc::new(|_, _, _| {}),
            _subscriptions: vec![sub],
        };
        // Asked once when Home is shown; afterwards only an explicit refresh
        // reads the index again.
        view.refresh_insights(cx);
        view
    }

    /// Asks the read-only insights worker for a fresh snapshot.
    ///
    /// Ignored while a request is already in flight, so a burst of clicks cannot
    /// queue reads behind each other.
    fn refresh_insights(&mut self, cx: &mut Context<Self>) {
        if self.insights.loading {
            return;
        }
        self.insights.loading = true;
        self.insights.failure = None;
        self.insights_answer = Some(self.insights_service.request());
        cx.notify();
    }

    /// Drains the pending answer, if it has arrived. Never blocks.
    fn poll_insights(&mut self, cx: &mut Context<Self>) {
        let received = match self.insights_answer.as_ref() {
            Some(answers) => answers.try_recv(),
            None => return,
        };
        match received {
            Ok(Ok(snapshot)) => {
                self.insights_answer = None;
                self.insights.snapshot = Some(snapshot);
                self.insights.loading = false;
                self.insights.failure = None;
            }
            Ok(Err(failure)) => {
                self.insights_answer = None;
                self.insights.loading = false;
                self.insights.failure = Some(InsightsFailure::Catalog(failure));
            }
            Err(TryRecvError::Empty) => return,
            Err(TryRecvError::Disconnected) => {
                self.insights_answer = None;
                self.insights.loading = false;
                self.insights.failure = Some(InsightsFailure::WorkerStopped);
            }
        }
        cx.notify();
    }

    pub(crate) fn set_transfer_summary(
        &mut self,
        active_transfers: usize,
        history: TransferHistory,
        cx: &mut Context<Self>,
    ) {
        self.active_transfers = active_transfers;
        self.history = history;
        cx.notify();
    }

    /// Shell-pushed newest-first workspace snapshot for the quick bar.
    pub(crate) fn set_quick_workspaces(
        &mut self,
        workspaces: Vec<Workspace>,
        cx: &mut Context<Self>,
    ) {
        self.quick_workspaces = workspaces;
        cx.notify();
    }

    /// Shell-pushed newest-first smart-view snapshot for the quick bar.
    pub(crate) fn set_quick_saved_searches(
        &mut self,
        saved_searches: Vec<SavedSearch>,
        cx: &mut Context<Self>,
    ) {
        self.quick_saved_searches = saved_searches;
        cx.notify();
    }

    /// Installed once by the shell, which owns both persisted stores.
    pub(crate) fn set_quick_continue_handler(&mut self, handler: QuickContinueHandler) {
        self.on_quick_continue = handler;
    }

    /// Compact one-line "快速继续" pill bar. Returns `None` — and therefore
    /// adds no gap or height — while both snapshots are empty.
    fn render_quick_continue(&self, palette: &Palette) -> Option<Div> {
        let items = quick_continue_items(&self.quick_workspaces, &self.quick_saved_searches);
        if items.is_empty() {
            return None;
        }
        let handler = self.on_quick_continue.clone();
        let mut bar = h_flex()
            .w_full()
            .items_center()
            .flex_wrap()
            .gap_2()
            .px_3()
            .py_2()
            .rounded(RADIUS_PILL)
            .bg(palette.elevated_bg)
            .border_1()
            .border_color(palette.border)
            .child(
                Icon::new(IconName::Clock)
                    .xsmall()
                    .text_color(palette.text_muted),
            )
            .child(
                div()
                    .text_xs()
                    .font_medium()
                    .text_color(palette.text_muted)
                    .child("快速继续"),
            );
        for item in items {
            let (prefix, icon, intent, spoken) = match item.kind {
                QuickContinueKind::Workspace => (
                    "workspace",
                    IconName::LayoutGrid,
                    QuickContinueIntent::OpenWorkspace(item.value),
                    format!("快速继续：打开工作区预设 {}", item.label),
                ),
                QuickContinueKind::SavedSearch => (
                    "saved-search",
                    IconName::Search,
                    QuickContinueIntent::OpenSavedSearch(item.value),
                    format!("快速继续：打开智能视图 {}", item.label),
                ),
            };
            let handler = handler.clone();
            bar = bar.child(
                Button::new(SharedString::from(format!(
                    "home-quick-{prefix}-{}",
                    item.id
                )))
                .ghost()
                .xsmall()
                .rounded(RADIUS_PILL)
                .icon(icon)
                .label(item.label.clone())
                .tooltip(spoken.clone())
                .accessibility_label(spoken)
                .max_w(px(280.))
                .on_click(move |_, window, cx| handler(intent.clone(), window, cx)),
            );
        }
        Some(bar)
    }
}

impl Render for HomeView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let palette = Palette::current(cx);
        let mut vm = {
            let state = self.store.read(cx).state();
            HomeSummaryViewModel::build(
                state,
                self.active_transfers,
                &self.history,
                self.insights.snapshot.as_ref(),
            )
        };
        vm.apply_insights_state(&self.insights);
        let health_running = self.store.read(cx).health_check_running();

        let quota_value = match (vm.probed_used_bytes, vm.probed_total_bytes) {
            (Some(used), Some(total)) => {
                format!("{} / {}", human_bytes(used), human_bytes(total))
            }
            (Some(used), None) => format!("已用 {}", human_bytes(used)),
            (None, _) => {
                if vm.quota_probing_count > 0 {
                    "探测中…".to_owned()
                } else if vm.total_remotes == 0 {
                    "暂无数据".to_owned()
                } else if vm.quota_unsupported_count == vm.total_remotes {
                    "协议不支持".to_owned()
                } else {
                    "待探测".to_owned()
                }
            }
        };
        let quota_subtitle = if vm.quota_reported_count > 0 {
            format!("{} 个盘有实时配额", vm.quota_reported_count)
        } else if vm.quota_probing_count > 0 {
            "正在探测".to_owned()
        } else {
            "尚未探测".to_owned()
        };

        let index_value = if vm.index_enabled {
            format!("{} 个文件", vm.index_entries)
        } else {
            "未开启".to_owned()
        };
        let index_detail: AnyElement = if vm.index_enabled {
            let phase_tone = match vm.index_phase_label {
                "索引完整" => BadgeTone::Success,
                "索引部分完成" => BadgeTone::Warning,
                "索引出错" => BadgeTone::Danger,
                "正在索引" => BadgeTone::Accent,
                _ => BadgeTone::Neutral,
            };
            let mut detail = h_flex().w_full().flex_wrap().gap_1().child(status_badge(
                vm.index_phase_label.trim_start_matches("索引"),
                phase_tone,
                cx,
            ));
            detail = detail.child(status_badge(
                format!("{} 个盘启用", vm.index_enabled_accounts),
                BadgeTone::Neutral,
                cx,
            ));
            if vm.index_stale {
                detail = detail.child(status_badge("含过期", BadgeTone::Warning, cx));
            }
            detail.into_any_element()
        } else {
            div()
                .text_xs()
                .text_color(palette.text_subtle)
                .child("默认关闭 · 在设置启用")
                .into_any_element()
        };

        let transfer_value = if vm.active_transfers > 0 {
            format!("{} 进行中", vm.active_transfers)
        } else {
            format!("{} 条记录", vm.history_total)
        };
        let transfer_detail = h_flex()
            .w_full()
            .flex_wrap()
            .gap_1()
            .child(status_badge(
                format!("完成 {}", vm.history_completed),
                if vm.history_completed > 0 {
                    BadgeTone::Success
                } else {
                    BadgeTone::Neutral
                },
                cx,
            ))
            .child(status_badge(
                format!("待重试 {}", vm.history_interrupted),
                if vm.history_interrupted > 0 {
                    BadgeTone::Warning
                } else {
                    BadgeTone::Neutral
                },
                cx,
            ))
            .child(status_badge(
                format!("异常 {}", vm.history_failed),
                if vm.history_failed > 0 {
                    BadgeTone::Danger
                } else {
                    BadgeTone::Neutral
                },
                cx,
            ))
            .into_any_element();

        let kpis = h_flex()
            .w_full()
            .flex_wrap()
            .gap_3()
            .child(Self::render_kpi_card(
                "已连接存储",
                format!("{} / {}", vm.connected_remotes, vm.total_remotes),
                h_flex()
                    .w_full()
                    .flex_wrap()
                    .gap_1()
                    .child(status_badge(
                        format!("OAuth {}", vm.oauth_count),
                        BadgeTone::Neutral,
                        cx,
                    ))
                    .child(status_badge(
                        format!("独占 {}", vm.app_owned_count),
                        BadgeTone::Accent,
                        cx,
                    ))
                    .child(status_badge(
                        format!("导入 {}", vm.imported_count),
                        BadgeTone::Neutral,
                        cx,
                    ))
                    .into_any_element(),
                if vm.connected_remotes > 0 {
                    palette.success
                } else {
                    palette.text_subtle
                },
                &palette,
            ))
            .child(Self::render_kpi_card(
                "已探明容量",
                quota_value,
                div()
                    .text_xs()
                    .text_color(palette.text_subtle)
                    .child(quota_subtitle)
                    .into_any_element(),
                palette.accent,
                &palette,
            ))
            .child(Self::render_kpi_card(
                "本地文件名索引",
                index_value,
                index_detail,
                if vm.index_stale {
                    palette.amber
                } else if vm.index_enabled {
                    palette.success
                } else {
                    palette.text_subtle
                },
                &palette,
            ))
            .child(Self::render_kpi_card(
                "近期传输",
                transfer_value,
                transfer_detail,
                if vm.history_interrupted > 0 || vm.history_failed > 0 {
                    palette.amber
                } else {
                    palette.accent
                },
                &palette,
            ));

        let mut content = v_flex().w_full().max_w(px(1160.)).mx_auto().gap_4();

        // "快速继续" sits above everything else and occupies no space at all
        // when neither store has a saved entry.
        if let Some(quick) = self.render_quick_continue(&palette) {
            content = content.child(quick);
        }
        content = content.child(kpis);

        if vm.total_remotes == 0 || vm.missing_rclone {
            content = content.child(self.render_onboarding_hero(&vm, &palette, cx));
        }

        if vm.total_remotes > 0 {
            content = content.child(
                div()
                    .grid()
                    .grid_cols(2)
                    .w_full()
                    .gap_3()
                    .child(self.render_bar_chart_card(&vm, &palette, cx))
                    .child(self.render_pie_chart_card(&vm, &palette, window, cx)),
            );

            // Storage insights (V3-5B): the same local index snapshot the chart
            // above reads, listed for inspection. Nothing here can write.
            content = content.child(
                v_flex()
                    .w_full()
                    .gap_3()
                    .child(self.render_top_files_card(&vm, &palette, cx))
                    .child(self.render_duplicate_candidates_card(&vm, &palette, cx)),
            );

            let mut grid = h_flex().w_full().flex_wrap().gap_3();
            for model in &vm.cards {
                grid = grid.child(self.render_storage_card(model, &palette, window, cx));
            }
            content = content.child(
                v_flex()
                    .w_full()
                    .gap_2p5()
                    .child(
                        h_flex()
                            .w_full()
                            .items_center()
                            .justify_between()
                            .child(
                                div()
                                    .text_sm()
                                    .font_semibold()
                                    .text_color(palette.text)
                                    .child(format!("所有存储空间（{}）", vm.cards.len())),
                            )
                            .child(
                                h_flex()
                                    .gap_2()
                                    .child(
                                        Button::new("home-health-check-all")
                                            .ghost()
                                            .small()
                                            .icon(IconName::RefreshCw)
                                            .label(if health_running {
                                                "巡检中…"
                                            } else {
                                                "全部重新检测"
                                            })
                                            .disabled(health_running)
                                            .on_click(cx.listener(|this, _, _, cx| {
                                                this.store.update(cx, |s, cx| {
                                                    s.dispatch(Command::HealthCheckAll, cx);
                                                });
                                            })),
                                    )
                                    .child(
                                        Button::new("home-grid-add-cloud")
                                            .ghost()
                                            .small()
                                            .icon(IconName::Plus)
                                            .label("添加网盘")
                                            .on_click(cx.listener(|this, _, _, cx| {
                                                this.store.update(cx, |s, cx| {
                                                    s.dispatch(
                                                        Command::SetWorkspaceView(
                                                            WorkspaceView::AddCloud,
                                                        ),
                                                        cx,
                                                    );
                                                });
                                            })),
                                    ),
                            ),
                    )
                    .child(grid),
            );
        }

        div()
            .id("home-overview-scroll")
            .size_full()
            .overflow_y_scroll()
            .p_5()
            .child(content)
    }
}
