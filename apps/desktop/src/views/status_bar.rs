//! Unified 28px workspace footer.
//!
//! Browse counts and multi-selection aggregates come from the active pane;
//! account indexing follows that pane's remote.

use crate::infra::settings::TransferBandwidthLimit;
use crate::models::index_model::IndexSnapshot;
use crate::motion::micro_transition;
use crate::session::{PaneState, WorkspaceView};
use crate::store::{SessionStore, StoreEvent};
use crate::theme::{Palette, tabular_figures};
use crate::views::components::{BadgeTone, status_badge, status_badge_with_icon, tone_icon};
use crate::views::format::selection_summary_label;
use crate::views::transfer_pill::{
    PillTriggerModel, PillTriggerTone, TRIGGER_SIZE, TransferPillView,
};
use gpui_kit::assets::IconName;
use gpui_kit::base::transition;
use gpui_kit::component::button::ButtonVariants as _;
use gpui_kit::component::status_bar::StatusBar as KitStatusBar;
use gpui_kit::component::{
    Icon, Selectable as _, Sizable as _, StyledExt as _, button::Button, h_flex, spinner::Spinner,
};
use gpui_kit::*;
use olyvo_catalog::AccountStatus;

pub(crate) const STATUS_BAR_HEIGHT: Pixels = px(28.);

pub(crate) struct StatusBarView {
    store: Entity<SessionStore>,
    transfer_pill: Entity<TransferPillView>,
    transfer_bandwidth_limit: TransferBandwidthLimit,
    _subscriptions: Vec<Subscription>,
}

impl StatusBarView {
    pub(crate) fn new(
        store: Entity<SessionStore>,
        transfer_pill: Entity<TransferPillView>,
        transfer_bandwidth_limit: TransferBandwidthLimit,
        cx: &mut Context<Self>,
    ) -> Self {
        let subscription = cx.subscribe(&store, |_, _, _event: &StoreEvent, cx| cx.notify());
        let pill_subscription = cx.observe(&transfer_pill, |_, _, cx| cx.notify());
        Self {
            store,
            transfer_pill,
            transfer_bandwidth_limit,
            _subscriptions: vec![subscription, pill_subscription],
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

    fn render_transfer_trigger(
        &self,
        model: PillTriggerModel,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let palette = Palette::current(cx);
        let tone = trigger_tone_color(model.tone, &palette);
        let id = SharedString::from("status-bar-transfer-trigger");
        let button = if model.running {
            Button::new(id).ghost().icon(Spinner::new().xsmall())
        } else {
            Button::new(id)
                .ghost()
                .icon(Icon::new(IconName::ListChecks))
        };
        let button = button
            .with_size(TRIGGER_SIZE)
            .rounded(px(6.))
            .text_color(tone)
            .selected(model.expanded)
            .aria_expanded(model.expanded)
            .tooltip(model.tooltip)
            .accessibility_label(model.accessibility_label)
            .on_click(cx.listener(|this, _, _, cx| {
                this.transfer_pill
                    .update(cx, |pill, cx| pill.toggle_expanded(cx));
            }));
        let badge = model.badge.map(|count| {
            let color = trigger_tone_color(model.badge_tone, &palette);
            // Keep the badge fully inside the 24px wrapper: the Kit StatusBar
            // right region clips overflow, so negative insets cut the pill edge
            // and trailing glyphs of multi-digit counts.
            div()
                .absolute()
                .top(px(0.))
                .right(px(0.))
                .min_w(px(13.))
                .h(px(13.))
                .px(px(2.))
                .flex()
                .items_center()
                .justify_center()
                .rounded_full()
                .border_1()
                .border_color(color.opacity(0.45))
                .bg(trigger_tone_surface(model.badge_tone, &palette))
                .text_size(px(9.))
                .font_semibold()
                .font_features(tabular_figures())
                .text_color(color)
                .child(badge_label(count))
        });
        div()
            .relative()
            .flex_shrink_0()
            .size(TRIGGER_SIZE)
            .child(button)
            .children(badge)
            .into_any_element()
    }
}

fn directory_count_label(total: usize, matched: usize, filter: &str) -> SharedString {
    if filter.is_empty() {
        SharedString::from(format!("{total} 个项目"))
    } else {
        SharedString::from(format!("{total} 个项目 · 筛选命中 {matched}"))
    }
}

fn pane_summary(pane: &PaneState) -> Option<SharedString> {
    let selected = pane.selected_entries();
    if selected.len() > 1 {
        return Some(selection_summary_label(&selected));
    }
    pane.location()?;
    if pane.error().is_some() {
        return Some(SharedString::from("目录读取失败"));
    }
    if pane.is_loading() && pane.rows_count() == 0 {
        return Some(SharedString::from("正在读取目录…"));
    }
    Some(directory_count_label(
        pane.total_count(),
        pane.rows_count(),
        pane.filter(),
    ))
}

struct StatusBarContent {
    summary: Option<SharedString>,
    account_name: Option<SharedString>,
    account_badge: Option<(&'static str, BadgeTone)>,
}

fn status_bar_content(
    view: WorkspaceView,
    pane_summary: Option<SharedString>,
    remote: Option<&str>,
    account_name: Option<&str>,
    snapshot: &IndexSnapshot,
    scanning_remote: Option<&str>,
) -> StatusBarContent {
    if view != WorkspaceView::Browse {
        return StatusBarContent {
            summary: None,
            account_name: None,
            account_badge: None,
        };
    }
    let account_badge =
        remote.map(|remote| account_index_status(snapshot, Some(remote), scanning_remote));
    let account_name = remote
        .zip(account_name)
        .map(|(_, name)| SharedString::from(name));
    StatusBarContent {
        summary: pane_summary,
        account_name,
        account_badge,
    }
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

fn trigger_tone_color(tone: PillTriggerTone, palette: &Palette) -> Hsla {
    match tone {
        PillTriggerTone::Accent => palette.accent_text,
        PillTriggerTone::Amber => palette.amber,
        PillTriggerTone::Danger => palette.danger,
        PillTriggerTone::Success => palette.success,
    }
}

fn trigger_tone_surface(tone: PillTriggerTone, palette: &Palette) -> Hsla {
    match tone {
        PillTriggerTone::Accent => palette.accent_soft,
        PillTriggerTone::Amber => palette.amber_soft,
        PillTriggerTone::Danger => palette.danger_soft,
        PillTriggerTone::Success => palette.success_soft,
    }
}

fn badge_label(count: usize) -> SharedString {
    if count > 99 {
        SharedString::from("99+")
    } else {
        SharedString::from(count.to_string())
    }
}

impl Render for StatusBarView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let palette = Palette::current(cx);
        let content = {
            let state = self.store.read(cx).state();
            let view = state.workspace_view();
            if view != WorkspaceView::Browse {
                status_bar_content(
                    view,
                    None,
                    None,
                    None,
                    state.index_snapshot(),
                    state.scanning().map(|scan| scan.remote.as_str()),
                )
            } else {
                let pane = state.active();
                let remote = pane.location().map(|path| path.remote());
                let display_name =
                    remote.map(|remote| state.remote_display_name(remote).to_owned());
                let summary = pane_summary(pane);
                status_bar_content(
                    view,
                    summary,
                    remote,
                    display_name.as_deref(),
                    state.index_snapshot(),
                    state.scanning().map(|scan| scan.remote.as_str()),
                )
            }
        };
        let summary_key = content
            .summary
            .as_ref()
            .map(ToString::to_string)
            .unwrap_or_default();
        let account_key = content
            .account_name
            .as_ref()
            .map(ToString::to_string)
            .unwrap_or_default();
        let account_label = content.account_badge.map(|(label, _)| label).unwrap_or("");
        let phase = transition(
            SharedString::from(format!(
                "status-bar-{summary_key}-{account_key}-{account_label}"
            )),
            1.0_f32,
            micro_transition(cx.reduce_motion()),
            window,
            cx,
        );
        let mut left = div().min_w_0().truncate().font_features(tabular_figures());
        if let Some(summary) = content.summary {
            left = left.child(summary);
        }
        let mut right = h_flex().flex_shrink_0().items_center().gap_2();
        if let Some(name) = content.account_name {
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
        if let Some((label, tone)) = content.account_badge {
            right = right.child(status_badge_with_icon(tone_icon(tone), label, tone, cx));
        }
        if let Some(label) = bandwidth_label(self.transfer_bandwidth_limit) {
            right = right.child(status_badge(label, BadgeTone::Warning, cx));
        }
        let trigger = self.transfer_pill.read(cx).trigger_model();
        if let Some(model) = trigger {
            right = right.child(self.render_transfer_trigger(model, cx));
        }

        KitStatusBar::new()
            .left(left)
            .right(right)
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
        STATUS_BAR_HEIGHT, account_index_status, badge_label, bandwidth_label,
        directory_count_label, status_bar_content, trigger_tone_color, trigger_tone_surface,
    };
    use crate::infra::settings::TransferBandwidthLimit;
    use crate::models::index_model::{IndexAccount, IndexSnapshot};
    use crate::session::WorkspaceView;
    use crate::theme::Palette;
    use crate::views::components::BadgeTone;
    use crate::views::transfer_pill::PillTriggerTone;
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
    fn status_bar_is_exactly_28px() {
        assert_eq!(f32::from(STATUS_BAR_HEIGHT), 28.0);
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
    fn non_browse_routes_hide_directory_and_account_placeholders() {
        let index = snapshot(
            true,
            vec![account("drive", true, AccountStatus::Complete, false)],
        );
        for view in [
            WorkspaceView::Home,
            WorkspaceView::Recent,
            WorkspaceView::Transfers,
            WorkspaceView::AddCloud,
            WorkspaceView::Settings,
        ] {
            let content = status_bar_content(
                view,
                Some("12 个项目".into()),
                Some("drive"),
                Some("Drive"),
                &index,
                None,
            );
            assert!(content.summary.is_none(), "{view:?} must hide summary");
            assert!(
                content.account_name.is_none(),
                "{view:?} must hide account name"
            );
            assert!(
                content.account_badge.is_none(),
                "{view:?} must hide placeholder badge"
            );
        }
    }

    #[test]
    fn browse_without_a_location_hides_placeholders() {
        let index = snapshot(
            true,
            vec![account("drive", true, AccountStatus::Complete, false)],
        );
        let content = status_bar_content(WorkspaceView::Browse, None, None, None, &index, None);
        assert!(content.summary.is_none());
        assert!(content.account_name.is_none());
        assert!(content.account_badge.is_none());
    }

    #[test]
    fn browse_with_a_location_keeps_summary_and_index_badge() {
        let index = snapshot(
            true,
            vec![account("drive", true, AccountStatus::Complete, false)],
        );
        let content = status_bar_content(
            WorkspaceView::Browse,
            Some("12 个项目 · 筛选命中 3".into()),
            Some("drive"),
            Some("Drive"),
            &index,
            None,
        );
        assert_eq!(
            content.summary.as_deref().map(ToString::to_string),
            Some("12 个项目 · 筛选命中 3".to_owned())
        );
        assert_eq!(
            content.account_name.as_deref().map(ToString::to_string),
            Some("Drive".to_owned())
        );
        assert_eq!(content.account_badge, Some(("完整", BadgeTone::Success)));
    }

    #[test]
    fn trigger_badge_caps_the_label_and_state_tones_use_semantic_palette() {
        assert_eq!(badge_label(2).as_ref(), "2");
        assert_eq!(badge_label(99).as_ref(), "99");
        assert_eq!(badge_label(120).as_ref(), "99+");

        for dark in [true, false] {
            let palette = Palette::for_mode(dark);
            assert_eq!(
                trigger_tone_color(PillTriggerTone::Accent, &palette),
                palette.accent_text
            );
            assert_eq!(
                trigger_tone_color(PillTriggerTone::Amber, &palette),
                palette.amber
            );
            assert_eq!(
                trigger_tone_color(PillTriggerTone::Danger, &palette),
                palette.danger
            );
            assert_eq!(
                trigger_tone_color(PillTriggerTone::Success, &palette),
                palette.success
            );
            assert_eq!(
                trigger_tone_surface(PillTriggerTone::Amber, &palette),
                palette.amber_soft
            );
        }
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
