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
pub(crate) use insights::{DuplicateGroupRow, HomeInsightsState, InsightFileRow, InsightsFailure};
#[allow(unused_imports)]
pub(crate) use overview::{HomeSummaryViewModel, StorageCardModel};

use crate::services::catalog::{InsightsAnswer, InsightsService};
use crate::services::transfer_service::TransferHistory;
use crate::session::{Command, WorkspaceView};
use crate::store::{SessionStore, StoreEvent};
use crate::theme::palette::Palette;
use crate::views::format::human_bytes;
use gpui_kit::assets::IconName;
use gpui_kit::component::{
    Disableable as _, Sizable as _, StyledExt as _,
    button::{Button, ButtonVariants as _},
    h_flex, v_flex,
};
use gpui_kit::*;
use std::sync::mpsc::{Receiver, TryRecvError};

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
            format!("{} 个云盘已返回实时配额", vm.quota_reported_count)
        } else {
            "支持配额的协议可实时查询容量".to_owned()
        };

        let index_value = if vm.index_enabled {
            format!("{} 个文件", vm.index_entries)
        } else {
            "未开启".to_owned()
        };
        let index_subtitle = if vm.index_enabled {
            format!(
                "{} · {} 个盘启用{}",
                vm.index_phase_label,
                vm.index_enabled_accounts,
                if vm.index_stale { " · 含过期" } else { "" }
            )
        } else {
            "Opt-in 默认关闭 · 可在设置启用".to_owned()
        };

        let transfer_value = if vm.active_transfers > 0 {
            format!("{} 进行中", vm.active_transfers)
        } else {
            format!("{} 条记录", vm.history_total)
        };
        let transfer_subtitle = format!(
            "完成 {} · 待重试 {} · 异常 {}",
            vm.history_completed, vm.history_interrupted, vm.history_failed
        );

        let kpis = h_flex()
            .w_full()
            .flex_wrap()
            .gap_3()
            .child(Self::render_kpi_card(
                "已连接存储",
                format!("{} / {}", vm.connected_remotes, vm.total_remotes),
                format!(
                    "OAuth {} · 独占 {} · 导入 {}",
                    vm.oauth_count, vm.app_owned_count, vm.imported_count
                ),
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
                quota_subtitle,
                palette.accent,
                &palette,
            ))
            .child(Self::render_kpi_card(
                "本地文件名索引",
                index_value,
                index_subtitle,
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
                transfer_subtitle,
                if vm.history_interrupted > 0 || vm.history_failed > 0 {
                    palette.amber
                } else {
                    palette.accent
                },
                &palette,
            ));

        let mut content = v_flex()
            .w_full()
            .max_w(px(1160.))
            .mx_auto()
            .gap_4()
            .child(kpis);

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
                grid = grid.child(self.render_storage_card(model, &palette, cx));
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
