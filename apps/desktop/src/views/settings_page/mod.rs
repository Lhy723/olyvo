//! Full-page 5-category settings workspace (`WorkspaceView::Settings`).
//!
//! Uses GPUI Kit `Settings` (`SettingPage` / `SettingGroup`) with Olyvo-owned
//! tooltip-enabled setting rows and a scrollable page header across 5 searchable
//! categories:
//! 1. `外观` — theme, motion preference, row density, default pane layout, startup page
//! 2. `浏览与安全` — hidden files visibility, default sort, capability probing & read-only guardrails
//! 3. `索引` — opt-in SQLite FTS5 filename index, per-account toggles, scan/cancel/physical clear
//! 4. `存储` — reclaimable download cache scan/confirm-delete, data dir breakdown, rclone & rollback diagnostics
//! 5. `更新` — signed update checks, download progress, install-and-restart and result notices

use crate::infra::diagnostics::{self, EXCLUDED_ITEMS, INCLUDED_ITEMS};
use crate::infra::settings::{
    AutoIndexRefreshInterval, MotionPreference, RowDensity, StartupPage, ThemePreference,
    ThumbnailCacheBudget, TransferBandwidthLimit, normalize_capability_timeout_ms,
};
use crate::models::accounts_model::AccountsCommand;
use crate::models::backend_config_model::ConfigCommand;
use crate::services::rclone_manager::RcloneUpdateCheck;
use crate::services::thumbnail_service::ThumbnailStore;
use crate::services::update_service::UpdateService;
use crate::session::{Command, PaneLayout, Sort, SortColumn, SortDirection, WorkspaceView};
use crate::store::{SessionStore, StoreEvent, connection_label, connection_status_token};
use crate::theme::palette::{Palette, tabular_figures};
use crate::theme::tokens::{SPACE_MD, SPACE_SM, SPACE_XS};
use crate::views::components::{
    NoticeTone, empty_or_error_panel, inline_empty_state, notice_card, record_card, record_row_card,
};
use crate::views::format::human_bytes;
use crate::views::toast::{ToastHost, ToastKind};
use gpui_kit::assets::IconName;
use gpui_kit::base::{AxisExt as _, LogicalStyledExt as _, transition};
use gpui_kit::component::group_box::GroupBoxVariant;
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::label::Label;
use gpui_kit::component::menu::{DropdownMenu as _, PopupMenuItem};
use gpui_kit::component::setting::{
    RenderOptions, SettingGroup, SettingItem, SettingPage, Settings,
};
use gpui_kit::component::switch::Switch;
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::component::{
    ActiveTheme as _, Disableable as _, Icon, Sizable as _, StyledExt as _,
    alert::Alert,
    button::{Button, ButtonVariants as _},
    h_flex,
    spinner::Spinner,
    v_flex,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use std::cell::RefCell;
use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::rc::Rc;

mod appearance;
mod help;
mod indexing;
mod storage_diag;
mod transfer;
mod updates;

pub(crate) const DATA_DIR_DISPLAY_PATH: &str = "~/Library/Application Support/Olyvo";

const DOWNLOAD_RUN_DIR_PREFIX: &str = "olyvo-download-";

/// Shared settings-page header treatment: a larger title (1.5rem, 24px at the
/// standard scale) with tighter leading than the library default. rem-based
/// so it follows the user's interface font-size preference.
pub(super) fn settings_page_header_style() -> StyleRefinement {
    StyleRefinement::default()
        .text_size(rems(1.5))
        .font_weight(FontWeight::MEDIUM)
        .line_height(relative(1.3))
}

/// Section headings are quiet 0.8125rem labels (13px at the standard scale);
/// item titles/descriptions keep their own 0.875rem size and color hierarchy
/// inside the card.
pub(super) fn styled_setting_group() -> SettingGroup {
    SettingGroup::new().text_size(rems(0.8125))
}

/// A small page-level help affordance. Detailed copy stays hidden until hover,
/// so the page body can stay compact.
pub(super) fn settings_help_button(
    id: &'static str,
    page_title: &'static str,
    text: &'static str,
) -> Button {
    Button::new(id)
        .ghost()
        .small()
        .icon(IconName::Info)
        .tooltip(text)
        .accessibility_label(settings_help_accessible_label(page_title, text))
}

pub(super) fn settings_help_accessible_label(page_title: &str, help_text: &str) -> SharedString {
    SharedString::from(format!("{page_title}页设置说明：{help_text}"))
}

pub(super) fn settings_control_accessibility_label(
    title: &str,
    value: Option<&str>,
    help_text: &str,
) -> SharedString {
    match value {
        Some(value) => SharedString::from(format!("{title}: {value}。{help_text}")),
        None => SharedString::from(format!("{title}。{help_text}")),
    }
}

/// The kit's `SettingPage` pins its own header above the scrollable list. We
/// keep the page title for the sidebar menu but hide that fixed header so the
/// page heading can scroll with the content inside a leading group.
pub(super) fn settings_page_hidden_header_style() -> StyleRefinement {
    StyleRefinement::default().hidden()
}

type ResetDirtyFn = Rc<dyn Fn(&App) -> bool>;
type ResetActionFn = Rc<dyn Fn(&mut Window, &mut App)>;
type SharedStringGetter = Rc<dyn Fn(&App) -> SharedString>;
type SharedStringSetter = Rc<dyn Fn(SharedString, &mut App)>;
type BoolGetter = Rc<dyn Fn(&App) -> bool>;
type BoolSetter = Rc<dyn Fn(bool, &mut App)>;
type RowCaptionFn = Rc<dyn Fn(&App) -> Option<SharedString>>;

/// Collects each item's dirty check and reset action for a page, so the
/// scrollable page heading can show its reset button and restore defaults.
#[derive(Clone, Default)]
pub(super) struct SettingsPageReset {
    entries: Rc<RefCell<Vec<(ResetDirtyFn, ResetActionFn)>>>,
}

impl SettingsPageReset {
    fn register(&self, dirty: ResetDirtyFn, reset: ResetActionFn) {
        self.entries.borrow_mut().push((dirty, reset));
    }

    pub(super) fn any_dirty(&self, cx: &App) -> bool {
        self.entries.borrow().iter().any(|(dirty, _)| dirty(cx))
    }

    pub(super) fn reset_all(&self, window: &mut Window, cx: &mut App) {
        let entries = self.entries.borrow().clone();
        for (_, reset) in entries {
            reset(window, cx);
        }
    }
}

fn setting_keywords(
    title: Option<&'static str>,
    keywords: &'static [&'static str],
) -> Vec<SharedString> {
    title
        .into_iter()
        .chain(keywords.iter().copied())
        .map(SharedString::from)
        .collect()
}

const SETTINGS_TOOLTIP_MAX_WIDTH: f32 = 340.;
const SETTINGS_TOOLTIP_LINE_HEIGHT: f32 = 1.35;

fn settings_item_tooltip(tooltip: impl Into<SharedString>) -> Tooltip {
    let tooltip: SharedString = tooltip.into();
    Tooltip::new(tooltip)
        .text_xs()
        .line_height(relative(SETTINGS_TOOLTIP_LINE_HEIGHT))
        .whitespace_normal()
        .max_w(px(SETTINGS_TOOLTIP_MAX_WIDTH))
        .py_1()
}

fn settings_item_tooltip_shell(
    key: &'static str,
    tooltip: &'static str,
    content: AnyElement,
) -> AnyElement {
    div()
        .id(SharedString::from(format!("{key}-row")))
        .w_full()
        .tooltip(move |window, cx| settings_item_tooltip(tooltip).build(window, cx))
        .child(content)
        .into_any_element()
}

fn settings_panel_tooltip_shell(
    key: &'static str,
    tooltip: &'static str,
    content: AnyElement,
) -> AnyElement {
    div()
        .id(SharedString::from(format!("{key}-row")))
        .w_full()
        .role(Role::Group)
        .aria_label(tooltip)
        .tooltip(move |window, cx| settings_item_tooltip(tooltip).build(window, cx))
        .child(content)
        .into_any_element()
}

fn settings_item_row(
    key: &'static str,
    title: &'static str,
    tooltip: &'static str,
    options: &RenderOptions,
    control: AnyElement,
    caption: Option<SharedString>,
    cx: &mut App,
) -> AnyElement {
    let horizontal = options.layout().is_horizontal();
    let title_column = v_flex()
        .when(horizontal, |this| this.flex_1().max_w_3_5())
        .when(!horizontal, |this| this.w_full())
        .child(Label::new(SharedString::from(title)).text_sm());
    let field = v_flex()
        .id(SharedString::from(format!("{key}-field")))
        .gap_1()
        .min_w_0()
        .when(horizontal, |this| this.items_end())
        .when(!horizontal, |this| this.w_full())
        .child(control)
        .when_some(caption, |this, caption| {
            this.child(
                Label::new(caption)
                    .text_xs()
                    .text_color(cx.theme().muted_foreground)
                    .whitespace_normal(),
            )
        });
    let body = if horizontal {
        h_flex()
            .flex_row_dir(cx)
            .justify_between()
            .items_center()
            .gap_3()
            .child(title_column)
            .child(field)
    } else {
        v_flex().gap_3().child(title_column).child(field)
    };
    settings_item_tooltip_shell(key, tooltip, body.into_any_element())
}

fn register_key_reset(
    resets: &SettingsPageReset,
    get: SharedStringGetter,
    set: SharedStringSetter,
    default_value: SharedString,
) {
    let dirty_default = default_value.clone();
    resets.register(
        Rc::new(move |cx: &App| get(cx) != dirty_default),
        Rc::new(move |_window: &mut Window, cx: &mut App| {
            set(default_value.clone(), cx);
        }),
    );
}

#[allow(clippy::too_many_arguments)]
pub(super) fn settings_dropdown_item<G, S>(
    key: &'static str,
    title: &'static str,
    tooltip: &'static str,
    keywords: &'static [&'static str],
    options: Vec<(SharedString, SharedString)>,
    get: G,
    set: S,
    default_value: Option<&'static str>,
    resets: &SettingsPageReset,
) -> SettingItem
where
    G: Fn(&App) -> SharedString + 'static,
    S: Fn(SharedString, &mut App) + 'static,
{
    settings_dropdown_item_inner(
        key,
        title,
        tooltip,
        keywords,
        options,
        get,
        set,
        Rc::new(|_| true),
        default_value.map(SharedString::from),
        None,
        resets,
    )
}

#[allow(clippy::too_many_arguments)]
pub(super) fn settings_dropdown_item_owned<G, S>(
    key: &'static str,
    title: &'static str,
    tooltip: &'static str,
    keywords: &'static [&'static str],
    options: Vec<(SharedString, SharedString)>,
    get: G,
    set: S,
    default_value: Option<SharedString>,
    resets: &SettingsPageReset,
) -> SettingItem
where
    G: Fn(&App) -> SharedString + 'static,
    S: Fn(SharedString, &mut App) + 'static,
{
    settings_dropdown_item_inner(
        key,
        title,
        tooltip,
        keywords,
        options,
        get,
        set,
        Rc::new(|_| true),
        default_value,
        None,
        resets,
    )
}

#[allow(clippy::too_many_arguments)]
pub(super) fn settings_dropdown_item_with_caption<G, S, C>(
    key: &'static str,
    title: &'static str,
    tooltip: &'static str,
    keywords: &'static [&'static str],
    options: Vec<(SharedString, SharedString)>,
    get: G,
    set: S,
    default_value: Option<&'static str>,
    caption: C,
    resets: &SettingsPageReset,
) -> SettingItem
where
    G: Fn(&App) -> SharedString + 'static,
    S: Fn(SharedString, &mut App) + 'static,
    C: Fn(&App) -> Option<SharedString> + 'static,
{
    settings_dropdown_item_inner(
        key,
        title,
        tooltip,
        keywords,
        options,
        get,
        set,
        Rc::new(|_| true),
        default_value.map(SharedString::from),
        Some(Rc::new(caption)),
        resets,
    )
}

/// Dropdown row whose control can also be disabled dynamically from live app
/// state (for example a dependent option whose master switch is off).
#[allow(clippy::too_many_arguments)]
pub(super) fn settings_dropdown_item_when<G, S, E>(
    key: &'static str,
    title: &'static str,
    tooltip: &'static str,
    keywords: &'static [&'static str],
    options: Vec<(SharedString, SharedString)>,
    get: G,
    set: S,
    enabled: E,
    default_value: Option<&'static str>,
    resets: &SettingsPageReset,
) -> SettingItem
where
    G: Fn(&App) -> SharedString + 'static,
    S: Fn(SharedString, &mut App) + 'static,
    E: Fn(&App) -> bool + 'static,
{
    let enabled: Rc<dyn Fn(&App) -> bool> = Rc::new(enabled);
    settings_dropdown_item_inner(
        key,
        title,
        tooltip,
        keywords,
        options,
        get,
        set,
        enabled,
        default_value.map(SharedString::from),
        None,
        resets,
    )
}

#[allow(clippy::too_many_arguments)]
fn settings_dropdown_item_inner<G, S>(
    key: &'static str,
    title: &'static str,
    tooltip: &'static str,
    keywords: &'static [&'static str],
    options: Vec<(SharedString, SharedString)>,
    get: G,
    set: S,
    enabled: Rc<dyn Fn(&App) -> bool>,
    default_value: Option<SharedString>,
    caption: Option<RowCaptionFn>,
    resets: &SettingsPageReset,
) -> SettingItem
where
    G: Fn(&App) -> SharedString + 'static,
    S: Fn(SharedString, &mut App) + 'static,
{
    let get: SharedStringGetter = Rc::new(get);
    let set: SharedStringSetter = Rc::new(set);
    if let Some(default_value) = default_value {
        register_key_reset(resets, get.clone(), set.clone(), default_value);
    }
    let item_keywords = setting_keywords(Some(title), keywords);
    SettingItem::render(move |render_options, _window, cx| {
        let current = get(cx);
        let caption_text = caption.as_ref().and_then(|caption| caption(cx));

        let disabled = render_options.is_disabled() || !enabled(cx);
        let old_label = options
            .iter()
            .find(|(value, _)| *value == current)
            .map(|(_, label)| label.clone())
            .unwrap_or_else(|| current.clone());
        let options_for_menu = options.clone();
        let current_for_menu = current.clone();
        let set_for_menu = set.clone();
        let control = Button::new(SharedString::from(format!("{key}-control")))
            .when(render_options.layout().is_vertical(), |this| this.w_full())
            .accessibility_label(settings_control_accessibility_label(
                title,
                Some(old_label.as_ref()),
                tooltip,
            ))
            .label(old_label)
            .dropdown_caret(true)
            .outline()
            .disabled(disabled)
            .with_size(render_options.size())
            .dropdown_menu_with_anchor(Anchor::TopRight, move |menu, _, _| {
                let set_for_menu = set_for_menu.clone();
                let current_for_menu = current_for_menu.clone();
                options_for_menu.iter().fold(menu, |menu, (value, label)| {
                    let checked = &current_for_menu == value;
                    menu.item(
                        PopupMenuItem::new(label.clone())
                            .checked(checked)
                            .on_click({
                                let value = value.clone();
                                let set_for_menu = set_for_menu.clone();
                                move |_, _, cx| set_for_menu(value.clone(), cx)
                            }),
                    )
                })
            })
            .into_any_element();
        settings_item_row(
            key,
            title,
            tooltip,
            render_options,
            control,
            caption_text,
            cx,
        )
    })
    .id(key)
    .keywords(item_keywords)
}

#[allow(clippy::too_many_arguments)]
pub(super) fn settings_switch_item<G, S>(
    key: &'static str,
    title: &'static str,
    tooltip: &'static str,
    keywords: &'static [&'static str],
    get: G,
    set: S,
    default_value: Option<bool>,
    resets: &SettingsPageReset,
) -> SettingItem
where
    G: Fn(&App) -> bool + 'static,
    S: Fn(bool, &mut App) + 'static,
{
    let get: BoolGetter = Rc::new(get);
    let set: BoolSetter = Rc::new(set);
    if let Some(default_value) = default_value {
        let dirty_get = get.clone();
        let reset_set = set.clone();
        resets.register(
            Rc::new(move |cx: &App| dirty_get(cx) != default_value),
            Rc::new(move |_window: &mut Window, cx: &mut App| reset_set(default_value, cx)),
        );
    }
    let item_keywords = setting_keywords(Some(title), keywords);
    SettingItem::render(move |render_options, _window, cx| {
        let checked = get(cx);
        let set = set.clone();
        let control = Switch::new(SharedString::from(format!("{key}-control")))
            .accessibility_label(settings_control_accessibility_label(title, None, tooltip))
            .checked(checked)
            .disabled(render_options.is_disabled())
            .with_size(render_options.size())
            .on_click(move |checked: &bool, _, cx: &mut App| set(*checked, cx))
            .into_any_element();
        settings_item_row(key, title, tooltip, render_options, control, None, cx)
    })
    .id(key)
    .keywords(item_keywords)
}

struct SettingsInputState {
    input: Entity<InputState>,
    _subscription: Subscription,
}

pub(super) fn settings_panel_item<R>(
    key: &'static str,
    tooltip: &'static str,
    keywords: &'static [&'static str],
    render: R,
) -> SettingItem
where
    R: Fn(&mut Window, &mut App) -> AnyElement + 'static,
{
    SettingItem::render(move |_options, window, cx| {
        let content = render(window, cx);
        settings_panel_tooltip_shell(key, tooltip, content)
    })
    .id(key)
    .keywords(setting_keywords(None, keywords))
}

/// Leading scrollable group that reproduces the kit page header (title, info
/// help button, description and page reset) inside the page's scrolled list.
pub(super) fn settings_page_scroll_header(
    page_key: &'static str,
    title: &'static str,
    description: &'static str,
    help_id: &'static str,
    help_text: &'static str,
    keywords: &'static [&'static str],
    resets: &SettingsPageReset,
) -> SettingGroup {
    settings_page_scroll_header_with_keywords(
        page_key,
        title,
        description,
        help_id,
        help_text,
        keywords.iter().copied().map(SharedString::from).collect(),
        resets,
    )
}

/// Same header as [`settings_page_scroll_header`] with page-owned keywords
/// (for pages that derive their search terms from item descriptors).
pub(super) fn settings_page_scroll_header_with_keywords(
    page_key: &'static str,
    title: &'static str,
    description: &'static str,
    help_id: &'static str,
    help_text: &'static str,
    mut header_keywords: Vec<SharedString>,
    resets: &SettingsPageReset,
) -> SettingGroup {
    let resets = resets.clone();
    header_keywords.push(SharedString::from(title));
    header_keywords.push(SharedString::from(description));
    let item = SettingItem::render(move |_options, _window, cx| {
        let palette = Palette::current(cx);
        let resettable = resets.any_dirty(cx);
        let resets_for_click = resets.clone();
        let reset_id = SharedString::from(format!("settings-page-reset-{page_key}"));
        v_flex()
            .id(SharedString::from(format!(
                "settings-page-header-{page_key}"
            )))
            .w_full()
            .gap_3()
            .border_b_1()
            .border_color(palette.border)
            .child(
                h_flex()
                    .w_full()
                    .items_center()
                    .justify_between()
                    .gap_2()
                    .child(
                        h_flex()
                            .items_center()
                            .gap_1()
                            .child(
                                div()
                                    .refine_style(&settings_page_header_style())
                                    .child(SharedString::from(title)),
                            )
                            .child(settings_help_button(help_id, title, help_text)),
                    )
                    .when(resettable, |row| {
                        row.child(
                            Button::new(reset_id)
                                .icon(IconName::Undo2)
                                .ghost()
                                .small()
                                .tooltip("将此页所有设置恢复为默认值")
                                .accessibility_label("将此页设置恢复为默认值")
                                .on_click(move |_, window, cx| {
                                    resets_for_click.reset_all(window, cx);
                                }),
                        )
                    }),
            )
            .child(
                Label::new(SharedString::from(description))
                    .text_sm()
                    .text_color(cx.theme().muted_foreground),
            )
            .into_any_element()
    })
    .id(SharedString::from(format!(
        "settings-page-header-item-{page_key}"
    )))
    .keywords(header_keywords);
    SettingGroup::new()
        .variant(GroupBoxVariant::Normal)
        .item(item)
}

/// Initial preference snapshot passed into `SettingsView` from `OlyvoApp`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct SettingsInitialPrefs {
    pub theme_pref: ThemePreference,
    pub row_density: RowDensity,
    pub motion_pref: MotionPreference,
    pub typography: crate::theme::typography::TypographyPrefs,
    pub startup_page: StartupPage,
    pub default_layout: PaneLayout,
    pub probe_capabilities: bool,
    pub capability_timeout_ms: u64,
    pub transfer_bandwidth_limit: TransferBandwidthLimit,
    pub auto_index_refresh: AutoIndexRefreshInterval,
    pub auto_update_check: bool,
}

pub(crate) type ThemePrefHandler = Rc<dyn Fn(ThemePreference, &mut App)>;
pub(crate) type MotionPrefHandler = Rc<dyn Fn(MotionPreference, &mut App)>;
pub(crate) type TypographyPrefHandler =
    Rc<dyn Fn(crate::theme::typography::TypographyPrefs, &mut App)>;
pub(crate) type DensityPrefHandler = Rc<dyn Fn(RowDensity, &mut App)>;
pub(crate) type LayoutPrefHandler = Rc<dyn Fn(PaneLayout, &mut App)>;
pub(crate) type StartupPageHandler = Rc<dyn Fn(StartupPage, &mut App)>;
pub(crate) type BrowseDefaultsHandler = Rc<dyn Fn(&mut App)>;
pub(crate) type CapabilityProbeHandler = Rc<dyn Fn(bool, u64, &mut App)>;
pub(crate) type BandwidthPrefHandler = Rc<dyn Fn(TransferBandwidthLimit, &mut App)>;
pub(crate) type AutoIndexPrefHandler = Rc<dyn Fn(AutoIndexRefreshInterval, &mut App)>;
pub(crate) type AutoUpdatePrefHandler = Rc<dyn Fn(bool, &mut App)>;
pub(crate) type ThumbnailBudgetHandler = Rc<dyn Fn(ThumbnailCacheBudget, &mut App)>;
pub(crate) type ActiveDownloadDirsFn = Rc<dyn Fn(&App) -> BTreeSet<PathBuf>>;

/// App-level callbacks invoked by `SettingsView` controls with only `&mut App` / `&App`.
#[derive(Clone)]
pub(crate) struct SettingsCallbacks {
    pub on_change_theme: ThemePrefHandler,
    pub on_change_motion: MotionPrefHandler,
    pub on_change_typography: TypographyPrefHandler,
    pub on_change_density: DensityPrefHandler,
    pub on_change_default_layout: LayoutPrefHandler,
    pub on_change_startup_page: StartupPageHandler,
    pub on_browse_defaults_changed: BrowseDefaultsHandler,
    pub on_change_capability_probe: CapabilityProbeHandler,
    pub on_change_bandwidth: BandwidthPrefHandler,
    pub on_change_auto_index: AutoIndexPrefHandler,
    pub on_change_thumbnail_budget: ThumbnailBudgetHandler,
    pub on_change_auto_update_check: AutoUpdatePrefHandler,
    pub active_download_dirs: ActiveDownloadDirsFn,
}

/// Pure diagnostics summary for testing and rendering in Storage & Diagnostics.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct DiagnosticsSummary {
    pub rclone_status: String,
    pub rclone_version: String,
    pub data_dir_path: String,
    pub rollback_status: String,
    pub rollback_available: bool,
}

/// Builds the secret-free diagnostics summary shown in Settings Page 4.
pub(crate) fn build_diagnostics_summary(
    rclone_status: &str,
    rclone_version: Option<&str>,
    rollback_available: bool,
    rollback_reason: Option<&str>,
) -> DiagnosticsSummary {
    let rollback_status = if rollback_available {
        "可用（已有修改前自动备份，可在「云盘管理 → 已连接」中恢复）".to_owned()
    } else if let Some(reason) = rollback_reason {
        format!("不可用（{reason}）")
    } else {
        "暂无备份（首次写入或删除 Olyvo 云盘配置前会自动备份）".to_owned()
    };

    DiagnosticsSummary {
        rclone_status: rclone_status.to_owned(),
        rclone_version: rclone_version.unwrap_or("未检测到").to_owned(),
        data_dir_path: format!("{DATA_DIR_DISPLAY_PATH}（仅当前电脑账户可读）"),
        rollback_status,
        rollback_available,
    }
}

/// Human-readable breakdown of the diagnostics export. The Storage card keeps
/// one concise line and moves the full included/excluded lists into hover help.
pub(crate) fn diagnostics_detail_tooltip() -> String {
    format!(
        "包含：{}。\n绝不包含：{}。",
        INCLUDED_ITEMS.join("；"),
        EXCLUDED_ITEMS.join("；")
    )
}

/// One candidate `olyvo-download-*` directory discovered inside temp storage.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ReclaimableTempDir {
    pub path: PathBuf,
    pub bytes: u64,
    pub pid: Option<u32>,
}

/// Aggregate result of scanning temp storage for orphaned `olyvo-download-*` dirs.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct ReclaimableScanReport {
    pub reclaimable: Vec<ReclaimableTempDir>,
    pub total_bytes: u64,
    pub skipped_active_count: usize,
    pub skipped_live_pid_count: usize,
}

/// Aggregate result of user-confirmed deletion of reclaimed download directories.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct DeleteReclaimableOutcome {
    pub deleted_dirs: usize,
    pub freed_bytes: u64,
    pub failed_dirs: usize,
}

/// Real on-disk breakdown of Olyvo's private data directory (`default_data_dir()`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct DataDirUsage {
    pub journal_bytes: u64,
    pub catalog_bytes: u64,
    pub config_and_meta_bytes: u64,
    pub total_bytes: u64,
}

/// Category for one slice of the Storage → 数据目录 usage bar.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum DataDirUsageKind {
    Journal,
    Catalog,
    ConfigAndMeta,
    Other,
}

impl DataDirUsageKind {
    pub(crate) const fn key(self) -> &'static str {
        match self {
            Self::Journal => "journal",
            Self::Catalog => "catalog",
            Self::ConfigAndMeta => "config-meta",
            Self::Other => "other",
        }
    }

    pub(crate) const fn label(self) -> &'static str {
        match self {
            Self::Journal => "传输历史日志",
            Self::Catalog => "本机文件名索引",
            Self::ConfigAndMeta => "配置与元数据",
            Self::Other => "其他文件（缩略图缓存、设置等）",
        }
    }
}

/// One real, byte-backed slice of [`DataDirUsage`]. `Other` is the honest
/// remainder (`total - journal - catalog - config_and_meta`, saturating) so
/// the four slices always account for the displayed total.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct DataDirUsageSegment {
    pub kind: DataDirUsageKind,
    pub bytes: u64,
    pub percent: u32,
    pub fraction: f32,
}

/// Splits real scanned bytes into the four usage-bar segments. A zero total
/// yields zero bytes, percentages and fractions for every segment instead of
/// fabricated shares.
pub(crate) fn data_dir_usage_segments(usage: &DataDirUsage) -> [DataDirUsageSegment; 4] {
    let categorized = usage
        .journal_bytes
        .saturating_add(usage.catalog_bytes)
        .saturating_add(usage.config_and_meta_bytes);
    let other = usage.total_bytes.saturating_sub(categorized);
    let total = usage.total_bytes;
    let segment = |kind: DataDirUsageKind, bytes: u64| {
        let fraction = if total == 0 {
            0.0
        } else {
            bytes as f32 / total as f32
        };
        DataDirUsageSegment {
            kind,
            bytes,
            percent: (fraction * 100.0).round() as u32,
            fraction,
        }
    };
    [
        segment(DataDirUsageKind::Journal, usage.journal_bytes),
        segment(DataDirUsageKind::Catalog, usage.catalog_bytes),
        segment(DataDirUsageKind::ConfigAndMeta, usage.config_and_meta_bytes),
        segment(DataDirUsageKind::Other, other),
    ]
}

/// Extracts the creator PID from `olyvo-download-{millis}-{pid}-run-{seq}`.
pub(crate) fn parse_download_run_pid(dir_name: &str) -> Option<u32> {
    let rest = dir_name.strip_prefix(DOWNLOAD_RUN_DIR_PREFIX)?;
    let (prefix, _seq) = rest.split_once("-run-")?;
    let (_millis, pid_str) = prefix.rsplit_once('-')?;
    pid_str.parse::<u32>().ok().filter(|&p| p > 0)
}

#[cfg(unix)]
fn is_other_pid_alive(pid: u32) -> bool {
    let current = std::process::id();
    if pid == 0 || pid == current {
        return false;
    }
    std::process::Command::new("kill")
        .args(["-0", &pid.to_string()])
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()
        .is_ok_and(|status| status.success())
}

#[cfg(not(unix))]
fn is_other_pid_alive(pid: u32) -> bool {
    let _ = pid;
    false
}

/// Computes total regular-file bytes under `root` without following symlinks.
fn dir_regular_bytes(root: &Path) -> u64 {
    let Ok(entries) = fs::read_dir(root) else {
        return 0;
    };
    let mut sum = 0u64;
    for entry in entries.flatten() {
        let Ok(meta) = fs::symlink_metadata(entry.path()) else {
            continue;
        };
        if meta.file_type().is_symlink() {
            continue;
        }
        if meta.is_file() {
            sum = sum.saturating_add(meta.len());
        } else if meta.is_dir() {
            sum = sum.saturating_add(dir_regular_bytes(&entry.path()));
        }
    }
    sum
}

/// Scans `base` for `olyvo-download-*` directories that are safe to reclaim.
pub(crate) fn scan_reclaimable_download_dirs(
    base: &Path,
    active_run_dirs: &BTreeSet<PathBuf>,
) -> ReclaimableScanReport {
    scan_reclaimable_download_dirs_with(base, active_run_dirs, is_other_pid_alive)
}

pub(crate) fn scan_reclaimable_download_dirs_with<F>(
    base: &Path,
    active_run_dirs: &BTreeSet<PathBuf>,
    mut pid_alive: F,
) -> ReclaimableScanReport
where
    F: FnMut(u32) -> bool,
{
    let mut report = ReclaimableScanReport::default();
    let Ok(entries) = fs::read_dir(base) else {
        return report;
    };
    let current_pid = std::process::id();
    for entry in entries.flatten() {
        let path = entry.path();
        let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
            continue;
        };
        if !name.starts_with(DOWNLOAD_RUN_DIR_PREFIX) {
            continue;
        }
        let Ok(meta) = fs::symlink_metadata(&path) else {
            continue;
        };
        if meta.file_type().is_symlink() || !meta.is_dir() {
            continue;
        }
        if active_run_dirs.contains(&path) {
            report.skipped_active_count += 1;
            continue;
        }
        let pid = parse_download_run_pid(name);
        if let Some(p) = pid
            && p != current_pid
            && pid_alive(p)
        {
            report.skipped_live_pid_count += 1;
            continue;
        }
        let bytes = dir_regular_bytes(&path);
        report.total_bytes = report.total_bytes.saturating_add(bytes);
        report
            .reclaimable
            .push(ReclaimableTempDir { path, bytes, pid });
    }
    report.reclaimable.sort_by(|a, b| a.path.cmp(&b.path));
    report
}

/// Deletes previously scanned `olyvo-download-*` directories inside `base`,
/// re-checking prefix/parent/active-dir/live-PID guards right before removal.
pub(crate) fn delete_reclaimable_download_dirs(
    base: &Path,
    targets: &[ReclaimableTempDir],
    active_run_dirs: &BTreeSet<PathBuf>,
) -> DeleteReclaimableOutcome {
    delete_reclaimable_download_dirs_with(base, targets, active_run_dirs, is_other_pid_alive)
}

pub(crate) fn delete_reclaimable_download_dirs_with<F>(
    base: &Path,
    targets: &[ReclaimableTempDir],
    active_run_dirs: &BTreeSet<PathBuf>,
    mut pid_alive: F,
) -> DeleteReclaimableOutcome
where
    F: FnMut(u32) -> bool,
{
    let mut outcome = DeleteReclaimableOutcome::default();
    let current_pid = std::process::id();

    for target in targets {
        let Some(name) = target.path.file_name().and_then(|n| n.to_str()) else {
            continue;
        };
        if target.path.parent() != Some(base) || !name.starts_with(DOWNLOAD_RUN_DIR_PREFIX) {
            continue;
        }
        if active_run_dirs.contains(&target.path) {
            continue;
        }
        if let Some(pid) = parse_download_run_pid(name)
            && pid != current_pid
            && pid_alive(pid)
        {
            continue;
        }
        let Ok(meta) = fs::symlink_metadata(&target.path) else {
            continue;
        };
        if meta.file_type().is_symlink() || !meta.is_dir() {
            continue;
        }
        match fs::remove_dir_all(&target.path) {
            Ok(()) => {
                outcome.deleted_dirs += 1;
                outcome.freed_bytes = outcome.freed_bytes.saturating_add(target.bytes);
            }
            Err(_) => {
                outcome.failed_dirs += 1;
            }
        }
    }
    outcome
}

/// Summarizes on-disk usage inside `data_dir` by file role.
pub(crate) fn compute_data_dir_usage(data_dir: &Path) -> DataDirUsage {
    let mut usage = DataDirUsage::default();
    let Ok(entries) = fs::read_dir(data_dir) else {
        return usage;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let Ok(meta) = fs::symlink_metadata(&path) else {
            continue;
        };
        if meta.file_type().is_symlink() {
            continue;
        }
        let bytes = if meta.is_file() {
            meta.len()
        } else if meta.is_dir() {
            dir_regular_bytes(&path)
        } else {
            0
        };
        usage.total_bytes = usage.total_bytes.saturating_add(bytes);
        let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
            continue;
        };
        if name.starts_with("transfers.jsonl") {
            usage.journal_bytes = usage.journal_bytes.saturating_add(bytes);
        } else if name.starts_with("catalog.db") {
            usage.catalog_bytes = usage.catalog_bytes.saturating_add(bytes);
        } else if name.starts_with("rclone.conf") || name == "remotes_meta.json" {
            usage.config_and_meta_bytes = usage.config_and_meta_bytes.saturating_add(bytes);
        }
    }
    usage
}

fn pane_layout_key(layout: PaneLayout) -> &'static str {
    match layout {
        PaneLayout::Single => "single",
        PaneLayout::TwoPane => "two_pane",
    }
}

fn pane_layout_from_key(raw: &str) -> Option<PaneLayout> {
    match raw.trim() {
        "single" => Some(PaneLayout::Single),
        "two_pane" => Some(PaneLayout::TwoPane),
        _ => None,
    }
}

fn pane_layout_label(layout: PaneLayout) -> &'static str {
    match layout {
        PaneLayout::Single => "单栏浏览",
        PaneLayout::TwoPane => "双栏分屏浏览",
    }
}

fn sort_col_key(column: SortColumn) -> &'static str {
    match column {
        SortColumn::Name => "name",
        SortColumn::Size => "size",
        SortColumn::Modified => "modified",
    }
}

fn sort_col_from_key(raw: &str) -> SortColumn {
    match raw {
        "size" => SortColumn::Size,
        "modified" => SortColumn::Modified,
        _ => SortColumn::Name,
    }
}

fn sort_dir_key(direction: SortDirection) -> &'static str {
    match direction {
        SortDirection::Ascending => "asc",
        SortDirection::Descending => "desc",
    }
}

fn sort_dir_from_key(raw: &str) -> SortDirection {
    match raw {
        "desc" => SortDirection::Descending,
        _ => SortDirection::Ascending,
    }
}

/// Independent state bridge read & mutated by settings item closures
/// (`&App` / `&mut App`) without colliding with `SettingsView::render` borrows.
struct SettingsBridge {
    store: Entity<SessionStore>,
    thumbnails: Entity<ThumbnailStore>,
    theme_pref: ThemePreference,
    row_density: RowDensity,
    motion_pref: MotionPreference,
    typography: crate::theme::typography::TypographyPrefs,
    startup_page: StartupPage,
    default_layout: PaneLayout,
    probe_capabilities: bool,
    capability_timeout_ms: u64,
    transfer_bandwidth_limit: TransferBandwidthLimit,
    auto_index_refresh: AutoIndexRefreshInterval,
    callbacks: SettingsCallbacks,
    temp_scan: Option<ReclaimableScanReport>,
    temp_scanning: bool,
    temp_deleting: bool,
    confirming_temp_delete: bool,
    last_delete_outcome: Option<DeleteReclaimableOutcome>,
    data_dir_usage: Option<DataDirUsage>,
    data_dir_scanning: bool,
    confirming_clear_index: bool,
    compacting_index: bool,
    index_scan_active: bool,
    diagnostics_export: Option<DiagnosticsExportState>,
    proxy: transfer::ProxyUiState,
    rclone_action_busy: bool,
    rclone_action_outcome: Option<RcloneActionOutcome>,
    rclone_check_busy: bool,
    rclone_check_outcome: Option<RcloneUpdateCheck>,
}

/// Result of the last "导出诊断摘要" action.
///
/// Only the export's *file name* is kept: the absolute data-directory path is
/// never rendered, and the export text itself goes to the clipboard instead of
/// being retained in memory.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct DiagnosticsExportState {
    pub file_name: String,
    pub copied: bool,
    /// Stable token for the failure line; never an OS error string.
    pub failure: Option<&'static str>,
}

/// Result of the last "通过 Homebrew 安装/升级 rclone" action.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct RcloneActionOutcome {
    pub ok: bool,
    pub message: String,
}

impl SettingsBridge {
    fn start_rclone_update_check(bridge: Entity<Self>, cx: &mut App) {
        let busy = {
            let b = bridge.read(cx);
            b.rclone_check_busy || b.rclone_action_busy
        };
        if busy {
            return;
        }
        bridge.update(cx, |b, cx| {
            b.rclone_check_busy = true;
            b.rclone_check_outcome = None;
            cx.notify();
        });
        let work = cx
            .background_executor()
            .spawn(async move { crate::services::rclone_manager::check_rclone_update() });
        cx.spawn(async move |cx| {
            let outcome = work.await;
            bridge.update(cx, |b, cx| {
                b.rclone_check_busy = false;
                b.rclone_check_outcome = Some(outcome);
                cx.notify();
            });
        })
        .detach();
    }

    fn start_homebrew_rclone_action(bridge: Entity<Self>, cx: &mut App) {
        let (busy, version) = {
            let b = bridge.read(cx);
            (
                b.rclone_action_busy || b.rclone_check_busy,
                b.store.read(cx).state().rclone_version().map(str::to_owned),
            )
        };
        if busy {
            return;
        }
        let Some(action) = crate::services::rclone_manager::action_for_version(version.as_deref())
        else {
            return;
        };
        Self::run_homebrew_rclone_action(action, bridge, cx);
    }

    /// Runs `brew upgrade rclone` from an update-check result even when the
    /// installed version already meets Olyvo's minimum.
    fn start_homebrew_rclone_upgrade(bridge: Entity<Self>, cx: &mut App) {
        let busy = {
            let b = bridge.read(cx);
            b.rclone_action_busy || b.rclone_check_busy
        };
        if busy {
            return;
        }
        Self::run_homebrew_rclone_action(
            crate::services::rclone_manager::RcloneAction::Upgrade,
            bridge,
            cx,
        );
    }

    fn run_homebrew_rclone_action(
        action: crate::services::rclone_manager::RcloneAction,
        bridge: Entity<Self>,
        cx: &mut App,
    ) {
        if crate::services::rclone_manager::find_homebrew().is_none() {
            bridge.update(cx, |b, cx| {
                b.rclone_action_outcome = Some(RcloneActionOutcome {
                    ok: false,
                    message: "未检测到 Homebrew。请先安装 Homebrew，或手动安装 rclone 1.76.0 或更高版本。".to_owned(),
                });
                cx.notify();
            });
            return;
        }
        bridge.update(cx, |b, cx| {
            b.rclone_action_busy = true;
            b.rclone_action_outcome = None;
            cx.notify();
        });
        let store_for_probe = bridge.read(cx).store.clone();
        let work = cx
            .background_executor()
            .spawn(async move { crate::services::rclone_manager::run_homebrew_action(action) });
        cx.spawn(async move |cx| {
            let outcome = work.await;
            let ok = outcome.is_ok();
            let message = match outcome {
                Ok(()) => "Homebrew 操作完成，已重新检测 rclone。".to_owned(),
                Err(message) => message,
            };
            bridge.update(cx, |b, cx| {
                b.rclone_action_busy = false;
                b.rclone_action_outcome = Some(RcloneActionOutcome { ok, message });
                if ok {
                    b.rclone_check_outcome = None;
                }
                cx.notify();
            });
            if ok {
                olyvo_rclone::reset_rclone_executable_cache();
                store_for_probe.update(cx, |store, cx| store.dispatch(Command::Probe, cx));
            }
        })
        .detach();
    }

    fn start_index_compaction(bridge: Entity<Self>, cx: &mut App) {
        let (busy, available, scanning) = {
            let b = bridge.read(cx);
            let state = b.store.read(cx).state();
            (
                b.compacting_index,
                state.index_snapshot().available,
                state.scanning().is_some(),
            )
        };
        if busy || !available || scanning {
            return;
        }
        bridge.update(cx, |b, cx| {
            b.compacting_index = true;
            b.confirming_clear_index = false;
            cx.notify();
        });
        let store = bridge.read(cx).store.clone();
        store.update(cx, |store, cx| store.compact_index(cx));
    }

    fn start_temp_scan(bridge: Entity<Self>, cx: &mut App) {
        let active = bridge.read(cx).callbacks.active_download_dirs.clone();
        let active_dirs = active(cx);
        let already_busy = bridge.read(cx).temp_scanning || bridge.read(cx).temp_deleting;
        if already_busy {
            return;
        }
        bridge.update(cx, |b, cx| {
            b.temp_scanning = true;
            b.confirming_temp_delete = false;
            b.last_delete_outcome = None;
            cx.notify();
        });
        let base = std::env::temp_dir();
        let work = cx
            .background_executor()
            .spawn(async move { scan_reclaimable_download_dirs(&base, &active_dirs) });
        cx.spawn(async move |cx| {
            let report = work.await;
            bridge.update(cx, |b, cx| {
                b.temp_scan = Some(report);
                b.temp_scanning = false;
                cx.notify();
            });
        })
        .detach();
    }

    fn start_temp_delete(bridge: Entity<Self>, cx: &mut App) {
        let (targets, active_fn, already_deleting) = {
            let b = bridge.read(cx);
            let targets = b
                .temp_scan
                .as_ref()
                .map(|r| r.reclaimable.clone())
                .unwrap_or_default();
            (
                targets,
                b.callbacks.active_download_dirs.clone(),
                b.temp_deleting,
            )
        };
        if already_deleting || targets.is_empty() {
            return;
        }
        let active_dirs = active_fn(cx);
        bridge.update(cx, |b, cx| {
            b.temp_deleting = true;
            b.confirming_temp_delete = false;
            cx.notify();
        });
        let base = std::env::temp_dir();
        let work = cx.background_executor().spawn(async move {
            let outcome = delete_reclaimable_download_dirs(&base, &targets, &active_dirs);
            let refreshed = scan_reclaimable_download_dirs(&base, &active_dirs);
            (outcome, refreshed)
        });
        cx.spawn(async move |cx| {
            let (outcome, refreshed) = work.await;
            bridge.update(cx, |b, cx| {
                b.last_delete_outcome = Some(outcome);
                b.temp_scan = Some(refreshed);
                b.temp_deleting = false;
                cx.notify();
            });
        })
        .detach();
    }

    fn start_data_dir_scan(bridge: Entity<Self>, cx: &mut App) {
        if bridge.read(cx).data_dir_scanning {
            return;
        }
        let Some(dir) = olyvo_journal::default_data_dir() else {
            bridge.update(cx, |b, cx| {
                b.data_dir_usage = Some(DataDirUsage::default());
                cx.notify();
            });
            return;
        };
        bridge.update(cx, |b, cx| {
            b.data_dir_scanning = true;
            cx.notify();
        });
        let work = cx
            .background_executor()
            .spawn(async move { compute_data_dir_usage(&dir) });
        cx.spawn(async move |cx| {
            let usage = work.await;
            bridge.update(cx, |b, cx| {
                b.data_dir_usage = Some(usage);
                b.data_dir_scanning = false;
                cx.notify();
            });
        })
        .detach();
    }

    /// Builds the redacted R5 export on a background thread, writes it `0600`
    /// into the private data directory and copies the text to the clipboard.
    ///
    /// Only the fixed `connection_status_token` label, a validated rclone
    /// version, the remote *count* and aggregate counters leave the UI — no
    /// name, path or query is ever handed to the exporter.
    fn export_diagnostics(bridge: Entity<Self>, cx: &mut App) {
        let (status, version, remotes, runtime) = {
            let b = bridge.read(cx);
            let state = b.store.read(cx).state();
            let (listing_directories, listing_entries) = b.store.read(cx).listing_cache_stats();
            let (thumbnail_count, thumbnail_bytes) = b.thumbnails.read(cx).stats();
            let temp_hygiene = crate::infra::temp_hygiene::last_sweep();
            (
                connection_status_token(state.connection()),
                state.rclone_version().map(str::to_owned),
                state.configured_remote_names().len(),
                diagnostics::RuntimeStats {
                    rss_bytes: diagnostics::current_rss_bytes(),
                    listing_directories,
                    listing_entries,
                    thumbnail_count,
                    thumbnail_bytes,
                    temp_dirs_removed: temp_hygiene.removed_dirs,
                    temp_bytes_freed: temp_hygiene.freed_bytes,
                },
            )
        };
        let data_dir = olyvo_journal::default_data_dir();
        let uptime = diagnostics::process_uptime();
        bridge.update(cx, |b, cx| {
            b.diagnostics_export = None;
            cx.notify();
        });
        let work = cx.background_executor().spawn(async move {
            let Some(data_dir) = data_dir else {
                return Err("no_data_dir");
            };
            let text = diagnostics::build_export_with_runtime(
                Some(&data_dir),
                status,
                version.as_deref(),
                remotes,
                uptime,
                runtime,
            );
            diagnostics::write_export(&data_dir, &text)
                .map(|path| (text, path))
                .map_err(|_| "write_failed")
        });
        cx.spawn(async move |cx| {
            let outcome = work.await;
            bridge.update(cx, |b, cx| {
                b.diagnostics_export = Some(match outcome {
                    Ok((text, path)) => {
                        cx.write_to_clipboard(ClipboardItem::new_string(text));
                        DiagnosticsExportState {
                            file_name: path
                                .file_name()
                                .map(|name| name.to_string_lossy().into_owned())
                                .unwrap_or_default(),
                            copied: true,
                            failure: None,
                        }
                    }
                    Err(token) => DiagnosticsExportState {
                        file_name: String::new(),
                        copied: false,
                        failure: Some(token),
                    },
                });
                cx.notify();
            });
        })
        .detach();
    }
}

pub(crate) struct SettingsView {
    store: Entity<SessionStore>,
    bridge: Entity<SettingsBridge>,
    update_service: Entity<UpdateService>,
    index_toast_host: Entity<ToastHost>,
    _subscriptions: Vec<Subscription>,
}

impl SettingsView {
    pub(crate) fn new(
        store: Entity<SessionStore>,
        thumbnails: Entity<ThumbnailStore>,
        update_service: Entity<UpdateService>,
        initial: SettingsInitialPrefs,
        callbacks: SettingsCallbacks,
        cx: &mut Context<Self>,
    ) -> Self {
        let store_for_bridge = store.clone();
        let thumbnails_for_bridge = thumbnails.clone();
        let initial_scan_active = store.read(cx).state().scanning().is_some();
        let bridge = cx.new(move |_| SettingsBridge {
            store: store_for_bridge,
            thumbnails: thumbnails_for_bridge,
            theme_pref: initial.theme_pref,
            row_density: initial.row_density,
            motion_pref: initial.motion_pref,
            typography: initial.typography,
            startup_page: initial.startup_page,
            default_layout: initial.default_layout,
            probe_capabilities: initial.probe_capabilities,
            capability_timeout_ms: normalize_capability_timeout_ms(initial.capability_timeout_ms),
            transfer_bandwidth_limit: initial.transfer_bandwidth_limit,
            auto_index_refresh: initial.auto_index_refresh,
            callbacks,
            temp_scan: None,
            temp_scanning: false,
            temp_deleting: false,
            confirming_temp_delete: false,
            last_delete_outcome: None,
            data_dir_usage: None,
            data_dir_scanning: false,
            confirming_clear_index: false,
            compacting_index: false,
            index_scan_active: initial_scan_active,
            diagnostics_export: None,
            proxy: transfer::ProxyUiState::load(),
            rclone_action_busy: false,
            rclone_action_outcome: None,
            rclone_check_busy: false,
            rclone_check_outcome: None,
        });

        transfer::start_system_proxy_probe(bridge.clone(), cx);

        let index_toast_host = cx.new(|_| ToastHost::with_scope("settings-index-toast"));
        index_toast_host.update(cx, |host, cx| {
            host.set_motion_pref(initial.motion_pref, cx);
        });
        let bridge_sub = cx.observe(&bridge, |_, _, cx| cx.notify());
        // UpdateService owns the background check/download state; repaint the
        // settings page whenever its phase or progress changes.
        let update_sub = cx.observe(&update_service, |_, _, cx| cx.notify());
        // The storage page prints live thumbnail numbers, so a fetch completing
        // or a budget change must redraw them without leaving Settings.
        let thumbnails_sub = cx.observe(&thumbnails, |_, _, cx| cx.notify());
        let toast_for_store = index_toast_host.clone();
        let bridge_for_store = bridge.clone();
        let store_sub = cx.subscribe(&store, move |_this, store, event, cx| match event {
            StoreEvent::CatalogMaintenanceFinished(report) => {
                let text = report.toast_text();
                bridge_for_store.update(cx, |b, cx| {
                    b.compacting_index = false;
                    cx.notify();
                });
                toast_for_store.update(cx, |host, cx| {
                    host.push(ToastKind::Success, text, cx);
                });
            }
            StoreEvent::Changed => {
                let (compact_failed, scanning_now) = {
                    let state = store.read(cx).state();
                    (
                        state.index_failure().is_some_and(|(action, _)| {
                            action == crate::models::index_model::IndexAction::Compact
                        }),
                        state.scanning().is_some(),
                    )
                };
                let scan_started = scanning_now && !bridge_for_store.read(cx).index_scan_active;
                bridge_for_store.update(cx, |b, cx| {
                    let mut bridge_changed = false;
                    if compact_failed && b.compacting_index {
                        b.compacting_index = false;
                        bridge_changed = true;
                    }
                    if scan_started && b.confirming_clear_index {
                        b.confirming_clear_index = false;
                        bridge_changed = true;
                    }
                    if b.index_scan_active != scanning_now {
                        b.index_scan_active = scanning_now;
                        bridge_changed = true;
                    }
                    if bridge_changed {
                        cx.notify();
                    }
                });
                // The settings view is cached by the shell; every catalog/store
                // change (scan progress, finish, failure, clear) must repaint
                // the indexing panel even when no bridge flag changed.
                cx.notify();
            }
            StoreEvent::HealthCheckFinished(_) => {}
        });

        Self {
            store,
            bridge,
            update_service,
            index_toast_host,
            _subscriptions: vec![bridge_sub, update_sub, thumbnails_sub, store_sub],
        }
    }

    pub(crate) fn sync_prefs(&mut self, prefs: SettingsInitialPrefs, cx: &mut Context<Self>) {
        self.index_toast_host.update(cx, |host, cx| {
            host.set_motion_pref(prefs.motion_pref, cx);
        });
        self.bridge.update(cx, |b, cx| {
            let next_timeout = normalize_capability_timeout_ms(prefs.capability_timeout_ms);
            let changed = b.theme_pref != prefs.theme_pref
                || b.row_density != prefs.row_density
                || b.motion_pref != prefs.motion_pref
                || b.typography != prefs.typography
                || b.startup_page != prefs.startup_page
                || b.default_layout != prefs.default_layout
                || b.probe_capabilities != prefs.probe_capabilities
                || b.capability_timeout_ms != next_timeout
                || b.transfer_bandwidth_limit != prefs.transfer_bandwidth_limit
                || b.auto_index_refresh != prefs.auto_index_refresh;
            b.theme_pref = prefs.theme_pref;
            b.row_density = prefs.row_density;
            b.motion_pref = prefs.motion_pref;
            b.typography = prefs.typography;
            b.startup_page = prefs.startup_page;
            b.default_layout = prefs.default_layout;
            b.probe_capabilities = prefs.probe_capabilities;
            b.capability_timeout_ms = next_timeout;
            b.transfer_bandwidth_limit = prefs.transfer_bandwidth_limit;
            b.auto_index_refresh = prefs.auto_index_refresh;
            if changed {
                cx.notify();
            }
        });
    }

    pub(crate) fn set_motion_pref(&mut self, pref: MotionPreference, cx: &mut Context<Self>) {
        self.index_toast_host.update(cx, |host, cx| {
            host.set_motion_pref(pref, cx);
        });
        self.bridge.update(cx, |b, cx| {
            if b.motion_pref != pref {
                b.motion_pref = pref;
                cx.notify();
            }
        });
    }

    pub(crate) fn export_diagnostics(&mut self, cx: &mut Context<Self>) {
        SettingsBridge::export_diagnostics(self.bridge.clone(), cx);
    }

    pub(crate) fn compact_index(&mut self, cx: &mut Context<Self>) {
        SettingsBridge::start_index_compaction(self.bridge.clone(), cx);
    }

    pub(crate) fn refresh_storage_stats(&mut self, cx: &mut Context<Self>) {
        let bridge = self.bridge.clone();
        SettingsBridge::start_data_dir_scan(bridge.clone(), cx);
        if bridge.read(cx).temp_scan.is_none() {
            SettingsBridge::start_temp_scan(bridge, cx);
        }
    }
}

impl Render for SettingsView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let probe_enabled = self.bridge.read(cx).probe_capabilities;
        let sidebar_style = StyleRefinement::default().bg(cx.theme().transparent);

        let settings = Settings::new("olyvo-settings")
            .sidebar_width(px(228.))
            .sidebar_size_range(px(184.)..px(280.))
            .sidebar_style(&sidebar_style)
            .with_group_variant(GroupBoxVariant::Fill)
            .pages([
                self.appearance_page(),
                self.browse_and_safety_page(probe_enabled),
                self.index_page(),
                self.storage_and_diagnostics_page(),
                self.updates_page(),
            ]);

        div()
            .id("olyvo-settings-page-root")
            .relative()
            .size_full()
            .min_w_0()
            .min_h_0()
            .child(settings)
            .child(self.index_toast_host.clone())
    }
}

fn kv_row(
    label: &'static str,
    value: String,
    use_mono: bool,
    mono_font: &SharedString,
    palette: &Palette,
) -> Div {
    let mut val = div()
        .min_w_0()
        .truncate()
        .text_right()
        .text_xs()
        .text_color(palette.text)
        .font_features(tabular_figures());
    if use_mono {
        val = val.font_family(mono_font.clone());
    }
    h_flex()
        .w_full()
        .min_w_0()
        .items_center()
        .justify_between()
        .gap_3()
        .child(
            div()
                .flex_shrink_0()
                .text_xs()
                .text_color(palette.text_muted)
                .child(label),
        )
        .child(val.child(SharedString::from(value)))
}

#[cfg(test)]
mod tests {
    // Explicit imports only: parent `gpui_kit::*` glob must not shadow `#[test]`.
    use super::{
        DATA_DIR_DISPLAY_PATH, DataDirUsage, DataDirUsageKind, SETTINGS_TOOLTIP_LINE_HEIGHT,
        SETTINGS_TOOLTIP_MAX_WIDTH, build_diagnostics_summary, compute_data_dir_usage,
        data_dir_usage_segments, delete_reclaimable_download_dirs_with, diagnostics_detail_tooltip,
        help, pane_layout_from_key, pane_layout_key, pane_layout_label, parse_download_run_pid,
        scan_reclaimable_download_dirs_with, settings_control_accessibility_label,
        settings_help_accessible_label, settings_item_tooltip,
    };
    use crate::infra::diagnostics::{EXCLUDED_ITEMS, INCLUDED_ITEMS};
    use crate::infra::settings::MotionPreference;
    use crate::session::PaneLayout;
    use gpui_kit::{SharedString, Styled as _, px, relative, rems};
    use std::collections::BTreeSet;
    use std::fs;
    use std::path::PathBuf;
    use std::time::{Duration, SystemTime, UNIX_EPOCH};

    fn unique_test_dir(tag: &str) -> PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!(
            "olyvo-settings-page-test-{tag}-{}-{nanos}",
            std::process::id()
        ));
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn diagnostics_summary_reports_honest_rollback_and_data_dir() {
        let available = build_diagnostics_summary("已连接", Some("v1.76.0"), true, None);
        assert_eq!(available.rclone_version, "v1.76.0");
        assert!(available.data_dir_path.contains(DATA_DIR_DISPLAY_PATH));
        assert!(available.rollback_available);
        assert!(available.rollback_status.contains("修改前自动备份"));
        assert!(!available.rollback_status.contains("0600"));
        assert!(!available.data_dir_path.contains("0600"));
        assert!(!available.data_dir_path.contains("0700"));

        let unavailable = build_diagnostics_summary(
            "已连接",
            None,
            false,
            Some("无法读取 Olyvo 配置目录中的备份文件"),
        );
        assert_eq!(unavailable.rclone_version, "未检测到");
        assert!(!unavailable.rollback_available);
        assert!(
            unavailable
                .rollback_status
                .contains("无法读取 Olyvo 配置目录中的备份文件")
        );

        let no_backup = build_diagnostics_summary("尚未配置云盘", Some("v1.76.2"), false, None);
        assert!(!no_backup.rollback_available);
        assert!(no_backup.rollback_status.contains("暂无备份"));
        assert!(!no_backup.rollback_status.contains("0600"));
        assert!(!no_backup.rollback_status.contains("应用独占"));
    }

    #[test]
    fn index_help_copy_keeps_local_only_privacy_facts() {
        for text in [help::ENABLE_INDEX, help::INDEX_STATUS] {
            assert!(text.contains("本机"));
            assert!(text.contains("文件名"));
            assert!(text.contains("绝不读取") || text.contains("不读取"));
            assert!(text.contains("内容"));
            assert!(text.contains("哈希"));
            assert!(text.contains("缩略图"));
            assert!(text.contains("OCR"));
            assert!(text.contains("日志不记录"));
            assert!(text.contains("查询词"));
            assert!(text.contains("路径"));
            assert!(!text.contains("0700"));
            assert!(!text.contains("0600"));
        }
        assert!(help::ENABLE_INDEX.contains("默认关闭"));
        assert!(help::ENABLE_INDEX.contains("相对路径"));
        assert!(help::ENABLE_INDEX.contains("大小"));
        assert!(help::ENABLE_INDEX.contains("修改时间"));
        assert!(help::INDEX_STATUS.contains("只读取文件名元数据"));
    }

    #[test]
    fn reclaimable_download_scan_only_picks_olyvo_download_dirs_and_skips_active_and_live_pids() {
        let base = unique_test_dir("reclaim");
        let reclaimable_dir = base.join("olyvo-download-100-424242-run-1");
        let active_dir = base.join("olyvo-download-101-434343-run-2");
        let live_pid_dir = base.join("olyvo-download-102-999999-run-3");
        let unrelated_dir = base.join("other-app-temp");

        fs::create_dir_all(&reclaimable_dir).unwrap();
        fs::create_dir_all(&active_dir).unwrap();
        fs::create_dir_all(&live_pid_dir).unwrap();
        fs::create_dir_all(&unrelated_dir).unwrap();

        fs::write(reclaimable_dir.join("a.bin"), vec![0u8; 256]).unwrap();
        fs::write(active_dir.join("b.bin"), vec![1u8; 128]).unwrap();
        fs::write(live_pid_dir.join("c.bin"), vec![2u8; 512]).unwrap();
        fs::write(unrelated_dir.join("keep.txt"), vec![3u8; 1024]).unwrap();

        assert_eq!(
            parse_download_run_pid("olyvo-download-100-424242-run-1"),
            Some(424242)
        );
        assert_eq!(parse_download_run_pid("other-app-temp"), None);

        let mut active = BTreeSet::new();
        active.insert(active_dir.clone());

        let report = scan_reclaimable_download_dirs_with(&base, &active, |pid| pid == 999999);
        assert_eq!(report.reclaimable.len(), 1);
        assert_eq!(report.reclaimable[0].path, reclaimable_dir);
        assert_eq!(report.reclaimable[0].bytes, 256);
        assert_eq!(report.total_bytes, 256);
        assert_eq!(report.skipped_active_count, 1);
        assert_eq!(report.skipped_live_pid_count, 1);

        let outcome =
            delete_reclaimable_download_dirs_with(&base, &report.reclaimable, &active, |pid| {
                pid == 999999
            });
        assert_eq!(outcome.deleted_dirs, 1);
        assert_eq!(outcome.freed_bytes, 256);
        assert_eq!(outcome.failed_dirs, 0);
        assert!(!reclaimable_dir.exists());
        assert!(active_dir.exists());
        assert!(live_pid_dir.exists());
        assert!(unrelated_dir.join("keep.txt").exists());

        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn compute_data_dir_usage_breaks_down_journal_catalog_and_config_bytes() {
        let dir = unique_test_dir("usage");
        fs::write(dir.join("transfers.jsonl"), vec![0u8; 100]).unwrap();
        fs::write(dir.join("catalog.db"), vec![1u8; 300]).unwrap();
        fs::write(dir.join("catalog.db-wal"), vec![2u8; 50]).unwrap();
        fs::write(dir.join("rclone.conf"), vec![3u8; 200]).unwrap();
        fs::write(dir.join("remotes_meta.json"), vec![4u8; 40]).unwrap();
        fs::write(dir.join("window.txt"), vec![5u8; 10]).unwrap();

        let usage = compute_data_dir_usage(&dir);
        assert_eq!(usage.journal_bytes, 100);
        assert_eq!(usage.catalog_bytes, 350);
        assert_eq!(usage.config_and_meta_bytes, 240);
        assert_eq!(usage.total_bytes, 700);

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn diagnostics_detail_tooltip_keeps_every_included_and_excluded_fact() {
        let detail = diagnostics_detail_tooltip();
        assert!(detail.contains("包含："));
        assert!(detail.contains("绝不包含："));
        for item in INCLUDED_ITEMS {
            assert!(detail.contains(item), "missing included item: {item}");
        }
        for item in EXCLUDED_ITEMS {
            assert!(detail.contains(item), "missing excluded item: {item}");
        }
    }

    #[test]
    fn data_dir_usage_segments_keep_zero_total_honest() {
        let segments = data_dir_usage_segments(&DataDirUsage::default());
        assert_eq!(segments.len(), 4);
        for segment in segments {
            assert_eq!(segment.bytes, 0);
            assert_eq!(segment.percent, 0);
            assert_eq!(segment.fraction, 0.0);
        }
        let kinds: Vec<_> = segments.iter().map(|segment| segment.kind).collect();
        assert_eq!(
            kinds,
            [
                DataDirUsageKind::Journal,
                DataDirUsageKind::Catalog,
                DataDirUsageKind::ConfigAndMeta,
                DataDirUsageKind::Other,
            ]
        );
    }

    #[test]
    fn data_dir_usage_segments_include_honest_other_bucket_and_sum_to_total() {
        let usage = DataDirUsage {
            journal_bytes: 100,
            catalog_bytes: 300,
            config_and_meta_bytes: 200,
            total_bytes: 1000,
        };
        let segments = data_dir_usage_segments(&usage);
        let by_kind = |kind| {
            segments
                .iter()
                .find(|segment| segment.kind == kind)
                .copied()
                .expect("segment present")
        };
        assert_eq!(by_kind(DataDirUsageKind::Journal).bytes, 100);
        assert_eq!(by_kind(DataDirUsageKind::Journal).percent, 10);
        assert_eq!(by_kind(DataDirUsageKind::Catalog).bytes, 300);
        assert_eq!(by_kind(DataDirUsageKind::Catalog).percent, 30);
        assert_eq!(by_kind(DataDirUsageKind::ConfigAndMeta).bytes, 200);
        assert_eq!(by_kind(DataDirUsageKind::Other).bytes, 400);
        assert_eq!(by_kind(DataDirUsageKind::Other).percent, 40);
        let byte_sum: u64 = segments.iter().map(|segment| segment.bytes).sum();
        let fraction_sum: f32 = segments.iter().map(|segment| segment.fraction).sum();
        assert_eq!(byte_sum, usage.total_bytes);
        assert!((fraction_sum - 1.0).abs() < 1e-6);

        // A malformed snapshot where categories exceed total saturates `other`
        // at zero instead of underflowing or inventing negative bytes.
        let malformed = DataDirUsage {
            journal_bytes: 100,
            catalog_bytes: 100,
            config_and_meta_bytes: 0,
            total_bytes: 50,
        };
        let malformed_segments = data_dir_usage_segments(&malformed);
        assert_eq!(malformed_segments[3].bytes, 0);
        assert_eq!(malformed_segments[3].percent, 0);
        assert_eq!(
            DataDirUsageKind::Other.label(),
            "其他文件（缩略图缓存、设置等）"
        );
    }

    #[test]
    fn data_dir_animation_gating_follows_reduce_motion() {
        let reduced = crate::motion::effective_reduce_motion(MotionPreference::Reduced, false);
        assert!(reduced);
        assert!(crate::motion::micro_duration(reduced).is_zero());
        let enabled = crate::motion::effective_reduce_motion(MotionPreference::Enabled, true);
        assert!(!enabled);
        assert_eq!(
            crate::motion::micro_duration(enabled),
            Duration::from_millis(crate::motion::MICRO_MS)
        );
    }

    #[test]
    fn settings_item_tooltip_uses_small_wrapped_text_with_bounded_width() {
        let mut tooltip = settings_item_tooltip(
            "调整说明文字、时间戳等次要信息的对比度。柔和更低但较淡；标准适合大多数场景；清晰会加深次要文字以便阅读，但主次层次更接近。",
        );
        let style = tooltip.style();
        assert_eq!(style.text.font_size, Some(rems(0.75).into()));
        assert_eq!(
            style.text.line_height,
            Some(relative(SETTINGS_TOOLTIP_LINE_HEIGHT))
        );
        assert_eq!(style.text.white_space, Some(gpui_kit::WhiteSpace::Normal));
        assert_eq!(
            style.max_size.width,
            Some(px(SETTINGS_TOOLTIP_MAX_WIDTH).into())
        );
        assert!((300.0..=360.0).contains(&SETTINGS_TOOLTIP_MAX_WIDTH));
    }

    #[test]
    fn page_help_accessible_labels_are_page_specific_and_include_help_copy() {
        let appearance = settings_help_accessible_label("外观", "外观页说明文本");
        let updates = settings_help_accessible_label("更新", "更新页说明文本");
        assert!(appearance.contains("外观页设置说明"));
        assert!(appearance.contains("外观页说明文本"));
        assert!(updates.contains("更新页设置说明"));
        assert!(updates.contains("更新页说明文本"));
        assert_ne!(appearance, updates);
    }

    #[test]
    fn control_accessible_labels_keep_title_value_and_append_hover_help() {
        let dropdown = settings_control_accessibility_label(
            "外观模式",
            Some("深色"),
            "跟随系统会随系统外观变化。",
        );
        assert!(dropdown.starts_with("外观模式: 深色"));
        assert!(dropdown.contains("跟随系统会随系统外观变化。"));
        let switch = settings_control_accessibility_label("显示隐藏文件", None, "只影响浏览显示。");
        assert!(switch.starts_with("显示隐藏文件。"));
        assert!(switch.contains("只影响浏览显示。"));
        assert_eq!(
            settings_control_accessibility_label("标题", None, "说明"),
            SharedString::from("标题。说明")
        );
    }

    #[test]
    fn pane_layout_helpers_round_trip_and_have_distinct_labels() {
        for layout in [PaneLayout::Single, PaneLayout::TwoPane] {
            let key = pane_layout_key(layout);
            assert_eq!(pane_layout_from_key(key), Some(layout));
            assert_eq!(pane_layout_from_key(&format!(" {key} ")), Some(layout));
            assert!(!pane_layout_label(layout).is_empty());
        }
        assert_ne!(
            pane_layout_label(PaneLayout::Single),
            pane_layout_label(PaneLayout::TwoPane)
        );
        assert_eq!(pane_layout_from_key("three_pane"), None);
        assert_eq!(pane_layout_from_key(""), None);
    }
}
