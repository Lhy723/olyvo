//! Unified 28px workspace footer.
//!
//! Browse counts and multi-selection aggregates come from the active pane;
//! account indexing follows that pane's remote. Density changes are deferred
//! so the button never mutates its own entity during event dispatch.

use crate::infra::settings::{RowDensity, TransferBandwidthLimit};
use crate::models::index_model::IndexSnapshot;
use crate::motion::micro_transition;
use crate::session::{PaneState, WorkspaceView};
use crate::store::{SessionStore, StoreEvent};
use crate::theme::{Palette, tabular_figures};
use crate::views::components::{BadgeTone, status_badge, status_badge_with_icon, tone_icon};
use crate::views::format::selection_summary_label;
use gpui_kit::assets::IconName;
use gpui_kit::base::transition;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::status_bar::StatusBar as KitStatusBar;
use gpui_kit::component::{Sizable as _, h_flex};
use gpui_kit::*;
use olyvo_catalog::AccountStatus;
use std::rc::Rc;

pub(crate) const STATUS_BAR_HEIGHT: Pixels = px(28.);
pub(crate) type DensityChangeHandler = Rc<dyn Fn(RowDensity, &mut App)>;

pub(crate) struct StatusBarView {
    store: Entity<SessionStore>,
    row_density: RowDensity,
    transfer_bandwidth_limit: TransferBandwidthLimit,
    on_change_density: DensityChangeHandler,
    _subscriptions: Vec<Subscription>,
}

impl StatusBarView {
    pub(crate) fn new(
        store: Entity<SessionStore>,
        row_density: RowDensity,
        transfer_bandwidth_limit: TransferBandwidthLimit,
        on_change_density: DensityChangeHandler,
        cx: &mut Context<Self>,
    ) -> Self {
        let subscription = cx.subscribe(&store, |_, _, _event: &StoreEvent, cx| cx.notify());
        Self {
            store,
            row_density,
            transfer_bandwidth_limit,
            on_change_density,
            _subscriptions: vec![subscription],
        }
    }

    pub(crate) fn set_row_density(&mut self, density: RowDensity, cx: &mut Context<Self>) {
        if self.row_density != density {
            self.row_density = density;
            cx.notify();
        }
    }

    pub(crate) fn set_bandwidth_limit(
        &mut self,
        limit: TransferBandwidthLimit,
        cx: &mut Context<Self>,
    ) {
        if self.transfer_bandwidth_limit != limit {
            self.transfer_bandwidth_limit = limit;
            cx.notify();
        }
    }
}

fn toggled_density(current: RowDensity) -> RowDensity {
    match current {
        RowDensity::Comfortable => RowDensity::Compact,
        RowDensity::Compact => RowDensity::Comfortable,
    }
}

fn density_action_label(current: RowDensity) -> &'static str {
    match current {
        RowDensity::Comfortable => "切换为紧凑行高",
        RowDensity::Compact => "切换为舒适行高",
    }
}

fn directory_count_label(total: usize, matched: usize, filter: &str) -> SharedString {
    if filter.is_empty() {
        SharedString::from(format!("{total} 个项目"))
    } else {
        SharedString::from(format!("{total} 个项目 · 筛选命中 {matched}"))
    }
}

fn pane_summary(pane: &PaneState) -> SharedString {
    let selected = pane.selected_entries();
    if selected.len() > 1 {
        return selection_summary_label(&selected);
    }
    if pane.location().is_none() {
        return SharedString::from("未打开目录");
    }
    if pane.error().is_some() {
        return SharedString::from("目录读取失败");
    }
    if pane.is_loading() && pane.rows_count() == 0 {
        return SharedString::from("正在读取目录…");
    }
    directory_count_label(pane.total_count(), pane.rows_count(), pane.filter())
}

fn account_index_status(
    snapshot: &IndexSnapshot,
    remote: Option<&str>,
    scanning_remote: Option<&str>,
) -> (&'static str, BadgeTone) {
    let Some(remote) = remote else {
        return ("未打开账号", BadgeTone::Neutral);
    };
    if scanning_remote == Some(remote) {
        return ("索引中", BadgeTone::Accent);
    }
    if !snapshot.available {
        return ("索引未建立", BadgeTone::Neutral);
    }
    if !snapshot.enabled {
        return ("索引已关闭", BadgeTone::Neutral);
    }
    let Some(account) = snapshot.account(remote) else {
        return ("未索引", BadgeTone::Neutral);
    };
    if !account.enabled {
        return ("索引已关闭", BadgeTone::Neutral);
    }
    match account.status {
        AccountStatus::Never => ("未索引", BadgeTone::Neutral),
        AccountStatus::Running => ("索引中", BadgeTone::Accent),
        AccountStatus::Complete if account.stale => ("快照过期", BadgeTone::Warning),
        AccountStatus::Complete => ("完整", BadgeTone::Success),
        AccountStatus::Partial => ("部分", BadgeTone::Warning),
        AccountStatus::Cancelled => ("已取消", BadgeTone::Warning),
        AccountStatus::Error => ("出错", BadgeTone::Danger),
    }
}

fn bandwidth_label(limit: TransferBandwidthLimit) -> Option<String> {
    match limit {
        TransferBandwidthLimit::Unlimited => None,
        TransferBandwidthLimit::LimitKiBps(_) => Some(limit.label()),
    }
}

impl Render for StatusBarView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let palette = Palette::current(cx);
        let (summary, account_name, account_label, account_tone) = {
            let state = self.store.read(cx).state();
            if state.workspace_view() != WorkspaceView::Browse {
                (
                    SharedString::from("未打开目录"),
                    None,
                    "未打开账号".to_owned(),
                    BadgeTone::Neutral,
                )
            } else {
                let pane = state.active();
                let remote = pane.location().map(|path| path.remote());
                let scanning_remote = state.scanning().map(|scan| scan.remote.as_str());
                let (status, tone) =
                    account_index_status(state.index_snapshot(), remote, scanning_remote);
                let account_name =
                    remote.map(|remote| state.remote_display_name(remote).to_owned());
                let account_label = match &account_name {
                    Some(_) => status.to_owned(),
                    None => "未打开账号".to_owned(),
                };
                (pane_summary(pane), account_name, account_label, tone)
            }
        };

        let phase = transition(
            SharedString::from(format!(
                "status-bar-{summary}-{}-{account_label}",
                account_name.as_deref().unwrap_or("")
            )),
            1.0_f32,
            micro_transition(cx.reduce_motion()),
            window,
            cx,
        );
        let next_density = toggled_density(self.row_density);
        let density_label = density_action_label(self.row_density);
        let density_icon = match self.row_density {
            RowDensity::Comfortable => IconName::LayoutList,
            RowDensity::Compact => IconName::ListChecks,
        };
        let status_entity = cx.entity().downgrade();
        let on_change_density = self.on_change_density.clone();
        let density_button = Button::new("status-bar-toggle-density")
            .ghost()
            .xsmall()
            .icon(density_icon)
            .tooltip(density_label)
            .accessibility_label(density_label)
            .on_click(move |_, _, cx| {
                let status_entity = status_entity.clone();
                let on_change_density = on_change_density.clone();
                cx.defer(move |cx| {
                    let _ = status_entity.update(cx, |view, cx| {
                        view.set_row_density(next_density, cx);
                    });
                    on_change_density(next_density, cx);
                });
            });

        let mut right = h_flex().flex_shrink_0().items_center().gap_2();
        if let Some(name) = account_name {
            right = right.child(
                div()
                    .min_w_0()
                    .max_w(px(140.))
                    .truncate()
                    .text_xs()
                    .text_color(palette.text_muted)
                    .child(name),
            );
        }
        right = right.child(status_badge_with_icon(
            tone_icon(account_tone),
            account_label,
            account_tone,
            cx,
        ));
        if let Some(label) = bandwidth_label(self.transfer_bandwidth_limit) {
            right = right.child(status_badge(label, BadgeTone::Warning, cx));
        }

        KitStatusBar::new()
            .left(
                div()
                    .min_w_0()
                    .truncate()
                    .font_features(tabular_figures())
                    .child(summary),
            )
            .right(right.child(density_button))
            .h(STATUS_BAR_HEIGHT)
            .min_h(STATUS_BAR_HEIGHT)
            .flex_shrink_0()
            .py_0()
            .px_2()
            .bg(gpui_kit::transparent_black())
            .border_color(gpui_kit::transparent_black())
            .text_color(palette.text_muted)
            .opacity(phase)
            .mt(px((1.0 - phase) * 2.0))
    }
}

#[cfg(test)]
mod tests {
    // Explicit imports only: GPUI's `test` macro must never shadow `#[test]`.
    use super::{
        STATUS_BAR_HEIGHT, account_index_status, bandwidth_label, directory_count_label,
        toggled_density,
    };
    use crate::infra::settings::{RowDensity, TransferBandwidthLimit};
    use crate::models::index_model::{IndexAccount, IndexSnapshot};
    use crate::views::components::BadgeTone;
    use olyvo_catalog::AccountStatus;

    fn account(remote: &str, enabled: bool, status: AccountStatus, stale: bool) -> IndexAccount {
        IndexAccount {
            remote: remote.to_owned(),
            enabled,
            status,
            entry_count: 0,
            stale,
            last_scan_finished_at: None,
            scan_error: None,
        }
    }

    fn snapshot(enabled: bool, accounts: Vec<IndexAccount>) -> IndexSnapshot {
        IndexSnapshot {
            available: true,
            enabled,
            entries: 0,
            accounts,
        }
    }

    #[test]
    fn status_bar_is_exactly_28px_and_density_toggles_both_ways() {
        assert_eq!(f32::from(STATUS_BAR_HEIGHT), 28.0);
        assert_eq!(
            toggled_density(RowDensity::Comfortable),
            RowDensity::Compact
        );
        assert_eq!(
            toggled_density(RowDensity::Compact),
            RowDensity::Comfortable
        );
    }

    #[test]
    fn counts_name_the_filter_match_count_without_hiding_the_total() {
        let unfiltered = directory_count_label(12, 12, "");
        assert!(unfiltered.contains("12"));
        let filtered = directory_count_label(12, 3, "pdf");
        assert!(filtered.contains("12"));
        assert!(filtered.contains("3"));
        assert!(filtered.contains("筛选"));
    }

    #[test]
    fn index_badge_follows_the_current_account_and_live_scan() {
        let index = snapshot(
            true,
            vec![
                account("drive", true, AccountStatus::Complete, false),
                account("backup", true, AccountStatus::Error, false),
            ],
        );
        assert_eq!(
            account_index_status(&index, Some("drive"), None),
            ("完整", BadgeTone::Success)
        );
        assert_eq!(
            account_index_status(&index, Some("backup"), None),
            ("出错", BadgeTone::Danger)
        );
        assert_eq!(
            account_index_status(&index, Some("drive"), Some("drive")),
            ("索引中", BadgeTone::Accent)
        );
    }

    #[test]
    fn index_badge_distinguishes_unbuilt_disabled_and_stale_states() {
        assert_eq!(
            account_index_status(&IndexSnapshot::default(), Some("drive"), None),
            ("索引未建立", BadgeTone::Neutral)
        );
        let disabled = snapshot(
            true,
            vec![account("drive", false, AccountStatus::Never, false)],
        );
        assert_eq!(
            account_index_status(&disabled, Some("drive"), None),
            ("索引已关闭", BadgeTone::Neutral)
        );
        let stale = snapshot(
            true,
            vec![account("drive", true, AccountStatus::Complete, true)],
        );
        assert_eq!(
            account_index_status(&stale, Some("drive"), None),
            ("快照过期", BadgeTone::Warning)
        );
        assert_eq!(
            account_index_status(&stale, None, None),
            ("未打开账号", BadgeTone::Neutral)
        );
    }

    #[test]
    fn unlimited_bandwidth_is_omitted_and_limits_keep_their_existing_label() {
        assert_eq!(bandwidth_label(TransferBandwidthLimit::Unlimited), None);
        assert!(
            bandwidth_label(TransferBandwidthLimit::LimitKiBps(2048)).is_some(),
            "limited transfers must remain visible"
        );
    }
}
