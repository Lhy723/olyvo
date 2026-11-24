//! Virtualized file list view powered by GPUI `uniform_list`.
//!
//! Pre-computes [`RowDisplayData`] whenever the pane's listing snapshot, sort,
//! or filter changes so paint frames perform zero string or timestamp formatting.

use crate::session::{
    ClickModifiers, Command, FocusMovement, PaneId, PaneLayout, Sort, SortColumn, SortDirection,
};
use crate::settings::{BrowseViewMode, RowDensity};
use crate::store::{SessionStore, StoreEvent};
use crate::theme::{
    INSPECTOR_WIDTH, SIDEBAR_WIDTH,
    palette::{Palette, empty_state, tabular_figures},
};
use crate::thumbnail_service::{
    ThumbnailEvent, ThumbnailState, ThumbnailStore, is_eligible_for_thumbnail,
};
use crate::views::format::{
    format_modified, format_modified_short, human_bytes, kind_icon_and_label,
};
use gpui_kit::assets::IconName;
use gpui_kit::component::{
    Icon, Sizable as _, StyledExt as _,
    button::{Button, ButtonVariants as _},
    h_flex,
    spinner::Spinner,
    v_flex,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use olyvo_domain::{CloudEntry, CloudPath};
use std::{
    ops::Range,
    rc::Rc,
    time::{Duration, Instant},
};

pub(crate) const HOVER_DWELL_MS: u64 = crate::motion::HOVER_DWELL_MS;
pub(crate) const SPINNER_DELAY_MS: u64 = crate::motion::SPINNER_DELAY_MS;
const TYPE_AHEAD_RESET_MS: u64 = 750;

pub(crate) type OpenFileHandler = Rc<dyn Fn(CloudPath, CloudEntry, &mut Window, &mut App)>;
pub(crate) type CopyRequestHandler = Rc<dyn Fn(PaneId, &mut Window, &mut App)>;
pub(crate) type InspectRequestHandler = Rc<dyn Fn(PaneId, &mut Window, &mut App)>;
pub(crate) type PasteRequestHandler = Rc<dyn Fn(PaneId, &mut Window, &mut App)>;

struct ThumbBoxOptions {
    box_size: Pixels,
    corner: Pixels,
    fit: ObjectFit,
    reduce_motion: bool,
    retry_target: Option<(CloudPath, CloudEntry)>,
}

#[derive(Debug, Clone, Copy)]
struct ContextMenuState {
    row_ix: Option<usize>,
    position: Point<Pixels>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct RowDisplayData {
    pub name: SharedString,
    pub size_label: SharedString,
    pub modified_label: SharedString,
    pub is_dir: bool,
    pub kind_icon: IconName,
    pub kind_label: &'static str,
}

pub(crate) fn build_row_display_data(entry: &CloudEntry) -> RowDisplayData {
    let (kind_icon, kind_label) = kind_icon_and_label(entry);
    let size_label = if entry.is_dir {
        SharedString::from("—")
    } else {
        entry
            .bytes
            .map(human_bytes)
            .unwrap_or_else(|| SharedString::from("—"))
    };
    let modified_label = entry
        .modified_at
        .as_deref()
        .map(format_modified_short)
        .unwrap_or_else(|| SharedString::from("—"));
    RowDisplayData {
        name: SharedString::from(entry.name.clone()),
        size_label,
        modified_label,
        is_dir: entry.is_dir,
        kind_icon,
        kind_label,
    }
}

/// Pure type-ahead matcher: finds the first row whose name starts with
/// `query` (case-insensitive), falling back to a substring match.
pub(crate) fn find_type_ahead_match(rows: &[RowDisplayData], query: &str) -> Option<usize> {
    let needle = query.trim().to_lowercase();
    if needle.is_empty() {
        return None;
    }
    rows.iter()
        .position(|row| row.name.to_lowercase().starts_with(&needle))
        .or_else(|| {
            rows.iter()
                .position(|row| row.name.to_lowercase().contains(&needle))
        })
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct SnapshotSignature {
    location: Option<CloudPath>,
    total_count: usize,
    visible_count: usize,
    filter: String,
    sort: Sort,
    first_name: Option<String>,
    last_name: Option<String>,
    is_loading: bool,
    has_error: bool,
}

#[allow(dead_code)]
pub(crate) struct FileListView {
    pane: PaneId,
    store: Entity<SessionStore>,
    thumbnails: Entity<ThumbnailStore>,
    scroll_handle: UniformListScrollHandle,
    focus_handle: FocusHandle,
    row_density: RowDensity,
    rows: Rc<Vec<RowDisplayData>>,
    signature: Option<SnapshotSignature>,
    loading_started_at: Option<Instant>,
    show_delayed_spinner: bool,
    hovered_row: Option<usize>,
    dwell_ready_row: Option<usize>,
    type_ahead_buffer: String,
    type_ahead_last_at: Option<Instant>,
    context_menu: Option<ContextMenuState>,
    on_open_file: OpenFileHandler,
    on_preview_file: OpenFileHandler,
    on_rename_file: OpenFileHandler,
    on_copy_selected: CopyRequestHandler,
    on_inspect_selected: InspectRequestHandler,
    on_paste_here: PasteRequestHandler,
    _subscriptions: Vec<Subscription>,
}

impl FileListView {
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn new(
        pane: PaneId,
        store: Entity<SessionStore>,
        thumbnails: Entity<ThumbnailStore>,
        row_density: RowDensity,
        on_open_file: OpenFileHandler,
        on_preview_file: OpenFileHandler,
        on_rename_file: OpenFileHandler,
        on_copy_selected: CopyRequestHandler,
        on_inspect_selected: InspectRequestHandler,
        on_paste_here: PasteRequestHandler,
        cx: &mut Context<Self>,
    ) -> Self {
        let focus_handle = cx.focus_handle();
        let subscription = cx.subscribe(&store, |this, _store, _event: &StoreEvent, cx| {
            this.sync_from_store(cx);
        });
        let thumb_sub = cx.subscribe(&thumbnails, |this, _thumbs, _ev: &ThumbnailEvent, cx| {
            let mode = this.store.read(cx).state().browse_view_mode();
            if mode != BrowseViewMode::List {
                cx.notify();
            }
        });
        let mut view = Self {
            pane,
            store,
            thumbnails,
            scroll_handle: UniformListScrollHandle::default(),
            focus_handle,
            row_density,
            rows: Rc::new(Vec::new()),
            signature: None,
            loading_started_at: None,
            show_delayed_spinner: false,
            hovered_row: None,
            dwell_ready_row: None,
            type_ahead_buffer: String::new(),
            type_ahead_last_at: None,
            context_menu: None,
            on_open_file,
            on_preview_file,
            on_rename_file,
            on_copy_selected,
            on_inspect_selected,
            on_paste_here,
            _subscriptions: vec![subscription, thumb_sub],
        };
        view.recompute_rows_if_needed(cx);
        view
    }

    pub(crate) fn focus(&self, window: &mut Window, cx: &mut App) {
        self.focus_handle.focus(window, cx);
    }

    /// Kept as public view API; the split removed its last in-tree caller.
    #[allow(dead_code)]
    pub(crate) fn is_focused(&self, window: &Window) -> bool {
        self.focus_handle.is_focused(window)
    }

    pub(crate) fn set_row_density(&mut self, density: RowDensity, cx: &mut Context<Self>) {
        if self.row_density != density {
            self.row_density = density;
            cx.notify();
        }
    }

    /// Kept as public view API; callers read the field directly today.
    #[allow(dead_code)]
    pub(crate) fn row_density(&self) -> RowDensity {
        self.row_density
    }

    fn dispatch(&self, command: Command, cx: &mut Context<Self>) {
        self.store
            .update(cx, |store, cx| store.dispatch(command, cx));
    }

    fn sync_from_store(&mut self, cx: &mut Context<Self>) {
        let is_loading = self.store.read(cx).state().pane(self.pane).is_loading();
        if is_loading {
            if self.loading_started_at.is_none() {
                let started = Instant::now();
                self.loading_started_at = Some(started);
                self.show_delayed_spinner = false;
                let delay = Duration::from_millis(SPINNER_DELAY_MS);
                cx.spawn(async move |this, cx| {
                    cx.background_executor().timer(delay).await;
                    let _ = this.update(cx, |view, cx| {
                        if view.loading_started_at == Some(started) {
                            view.show_delayed_spinner = true;
                            cx.notify();
                        }
                    });
                })
                .detach();
            }
        } else {
            self.loading_started_at = None;
            self.show_delayed_spinner = false;
        }
        self.recompute_rows_if_needed(cx);
        cx.notify();
    }

    fn recompute_rows_if_needed(&mut self, cx: &App) {
        let state = self.store.read(cx).state();
        let pane = state.pane(self.pane);
        let visible_count = pane.rows_count();
        let first_name = pane.visible_row(0).map(|e| e.name.clone());
        let last_name = visible_count
            .checked_sub(1)
            .and_then(|ix| pane.visible_row(ix))
            .map(|e| e.name.clone());
        let sig = SnapshotSignature {
            location: pane.location().cloned(),
            total_count: pane.total_count(),
            visible_count,
            filter: pane.filter().to_owned(),
            sort: pane.sort(),
            first_name,
            last_name,
            is_loading: pane.is_loading(),
            has_error: pane.error().is_some(),
        };
        if self.signature.as_ref() == Some(&sig) {
            return;
        }
        let location_changed = self
            .signature
            .as_ref()
            .is_some_and(|prev| prev.location != sig.location);
        self.signature = Some(sig);

        let mut built = Vec::with_capacity(visible_count);
        for ix in 0..visible_count {
            if let Some(entry) = pane.visible_row(ix) {
                built.push(build_row_display_data(entry));
            }
        }
        self.rows = Rc::new(built);
        if location_changed {
            self.scroll_handle.scroll_to_item(0, ScrollStrategy::Top);
            self.hovered_row = None;
            self.dwell_ready_row = None;
        }
    }

    fn on_row_hover(&mut self, row_ix: usize, hovered: bool, cx: &mut Context<Self>) {
        if !hovered {
            if self.hovered_row == Some(row_ix) {
                self.hovered_row = None;
                self.dwell_ready_row = None;
                cx.notify();
            }
            return;
        }
        if self.hovered_row == Some(row_ix) {
            return;
        }
        self.hovered_row = Some(row_ix);
        self.dwell_ready_row = None;
        let dwell = Duration::from_millis(HOVER_DWELL_MS);
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(dwell).await;
            let _ = this.update(cx, |view, cx| {
                if view.hovered_row == Some(row_ix) {
                    view.dwell_ready_row = Some(row_ix);
                    cx.notify();
                }
            });
        })
        .detach();
    }

    fn open_or_enter_row(&self, row_ix: usize, window: &mut Window, cx: &mut Context<Self>) {
        let (location, entry) = {
            let state = self.store.read(cx).state();
            let pane = state.pane(self.pane);
            (pane.location().cloned(), pane.visible_row(row_ix).cloned())
        };
        let Some(entry) = entry else {
            return;
        };
        if entry.is_dir {
            self.dispatch(
                Command::ActivateRow {
                    pane: self.pane,
                    row: row_ix,
                },
                cx,
            );
        } else if let Some(parent) = location {
            self.dispatch(
                Command::ClickRow {
                    pane: self.pane,
                    row: row_ix,
                    modifiers: ClickModifiers {
                        command: false,
                        shift: false,
                    },
                },
                cx,
            );
            (self.on_preview_file)(parent, entry, window, cx);
        }
    }

    fn download_open_row(&self, row_ix: usize, window: &mut Window, cx: &mut Context<Self>) {
        let (location, entry) = {
            let state = self.store.read(cx).state();
            let pane = state.pane(self.pane);
            (pane.location().cloned(), pane.visible_row(row_ix).cloned())
        };
        if let (Some(parent), Some(entry)) = (location, entry)
            && !entry.is_dir
        {
            (self.on_open_file)(parent, entry, window, cx);
        }
    }

    fn handle_key_down(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let key = event.keystroke.key.as_str();
        let mods = &event.keystroke.modifiers;
        let cmd = mods.platform || mods.control;

        if cmd && !mods.alt {
            match key {
                "a" | "A" if !mods.shift => {
                    self.dispatch(Command::SelectAll { pane: self.pane }, cx);
                    return;
                }
                "c" | "C" if mods.shift => {
                    (self.on_copy_selected)(self.pane, window, cx);
                    return;
                }
                "c" | "C" if !mods.shift => {
                    let paths = {
                        let state = self.store.read(cx).state();
                        let pane = state.pane(self.pane);
                        pane.selection_entries_with_path()
                            .map(|(parent, entries)| {
                                entries
                                    .into_iter()
                                    .filter_map(|e| parent.join(&e.name).ok())
                                    .map(|p| p.to_string())
                                    .collect::<Vec<_>>()
                            })
                            .unwrap_or_default()
                    };
                    if !paths.is_empty() {
                        cx.write_to_clipboard(ClipboardItem::new_string(paths.join("\n")));
                    }
                    return;
                }
                "v" | "V" if !mods.shift => {
                    (self.on_copy_selected)(self.pane, window, cx);
                    return;
                }
                _ => {}
            }
        }

        let view_mode = self.store.read(cx).state().browse_view_mode();
        if view_mode == BrowseViewMode::MillerColumns && !mods.alt && !cmd {
            if key == "left" {
                self.dispatch(Command::NavigateUp { pane: self.pane }, cx);
                return;
            }
            if key == "right" {
                if let Some(focus_ix) = self.store.read(cx).state().pane(self.pane).focus_position()
                    && self.rows.get(focus_ix).is_some_and(|r| r.is_dir)
                {
                    self.open_or_enter_row(focus_ix, window, cx);
                }
                return;
            }
        }

        let movement = match key {
            "up" => Some(FocusMovement::Up),
            "down" => Some(FocusMovement::Down),
            "left"
                if matches!(
                    view_mode,
                    BrowseViewMode::CompactGrid
                        | BrowseViewMode::LargeGrid
                        | BrowseViewMode::Gallery
                ) =>
            {
                Some(FocusMovement::Up)
            }
            "right"
                if matches!(
                    view_mode,
                    BrowseViewMode::CompactGrid
                        | BrowseViewMode::LargeGrid
                        | BrowseViewMode::Gallery
                ) =>
            {
                Some(FocusMovement::Down)
            }
            "home" => Some(FocusMovement::Home),
            "end" => Some(FocusMovement::End),
            "pageup" => Some(FocusMovement::PageUp),
            "pagedown" => Some(FocusMovement::PageDown),
            _ => None,
        };
        if let Some(movement) = movement {
            self.dispatch(
                Command::MoveFocus {
                    pane: self.pane,
                    movement,
                    extend: mods.shift,
                },
                cx,
            );
            if let Some(focus_ix) = self.store.read(cx).state().pane(self.pane).focus_position() {
                self.scroll_handle
                    .scroll_to_item(focus_ix, ScrollStrategy::Nearest);
            }
            return;
        }

        match key {
            "enter" => {
                if let Some(focus_ix) = self.store.read(cx).state().pane(self.pane).focus_position()
                {
                    self.open_or_enter_row(focus_ix, window, cx);
                } else {
                    self.dispatch(Command::ActivateSelected { pane: self.pane }, cx);
                }
                return;
            }
            "backspace" => {
                self.dispatch(Command::NavigateUp { pane: self.pane }, cx);
                return;
            }
            "escape" => {
                if self.context_menu.take().is_some() {
                    cx.notify();
                    return;
                }
                self.dispatch(Command::ClearSelection { pane: self.pane }, cx);
                return;
            }
            _ => {}
        }

        // Type-ahead jump on single printable character without modifiers.
        if !cmd
            && !mods.alt
            && key.chars().count() == 1
            && let Some(ch) = key.chars().next()
            && !ch.is_control()
        {
            let now = Instant::now();
            let expired = self.type_ahead_last_at.is_none_or(|last| {
                now.saturating_duration_since(last) > Duration::from_millis(TYPE_AHEAD_RESET_MS)
            });
            if expired {
                self.type_ahead_buffer.clear();
            }
            self.type_ahead_buffer.push(ch);
            self.type_ahead_last_at = Some(now);
            if let Some(target_ix) = find_type_ahead_match(&self.rows, &self.type_ahead_buffer) {
                self.dispatch(
                    Command::ClickRow {
                        pane: self.pane,
                        row: target_ix,
                        modifiers: ClickModifiers {
                            command: false,
                            shift: false,
                        },
                    },
                    cx,
                );
                self.scroll_handle
                    .scroll_to_item(target_ix, ScrollStrategy::Nearest);
            }
        }
    }
}

impl FileListView {
    fn render_error_card(
        &self,
        path: CloudPath,
        message: String,
        p: &Palette,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let retry_path = path.clone();
        let can_up = !path.is_root();
        let parent_path = path.parent();
        let pane = self.pane;

        v_flex()
            .flex_1()
            .w_full()
            .items_center()
            .justify_center()
            .p_6()
            .child(
                v_flex()
                    .max_w(px(460.))
                    .w_full()
                    .p_4()
                    .gap_2p5()
                    .rounded(px(10.))
                    .bg(p.elevated_bg)
                    .border_1()
                    .border_color(p.border_strong)
                    .child(
                        h_flex()
                            .gap_2()
                            .items_center()
                            .child(Icon::new(IconName::CircleX).small().text_color(p.danger))
                            .child(
                                div()
                                    .text_size(px(14.))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(p.text)
                                    .child("无法读取目录"),
                            ),
                    )
                    .child(
                        div()
                            .text_size(px(13.))
                            .text_color(p.text_muted)
                            .child(SharedString::from(message)),
                    )
                    .child(
                        div()
                            .text_xs()
                            .text_color(p.text_subtle)
                            .child("当前路径与历史记录已保留，未对云端执行任何写入或改动。"),
                    )
                    .child(
                        h_flex()
                            .pt_1()
                            .gap_2()
                            .child(
                                Button::new(SharedString::from(format!(
                                    "retry-list-{}",
                                    pane.key()
                                )))
                                .primary()
                                .small()
                                .icon(IconName::RefreshCw)
                                .label("重试")
                                .on_click(cx.listener(
                                    move |this, _, _, cx| {
                                        this.dispatch(
                                            Command::Navigate {
                                                pane,
                                                path: retry_path.clone(),
                                            },
                                            cx,
                                        );
                                    },
                                )),
                            )
                            .when(can_up, |d| {
                                d.child(
                                    Button::new(SharedString::from(format!(
                                        "up-list-{}",
                                        pane.key()
                                    )))
                                    .ghost()
                                    .small()
                                    .icon(IconName::ArrowUp)
                                    .label("返回上一级")
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.dispatch(
                                            Command::Navigate {
                                                pane,
                                                path: parent_path.clone(),
                                            },
                                            cx,
                                        );
                                    })),
                                )
                            }),
                    ),
            )
            .into_any_element()
    }
}

impl Render for FileListView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.recompute_rows_if_needed(cx);
        let p = Palette::current(cx);
        let (has_location, error, is_loading, filter_empty, view_mode, prefill) = {
            let state = self.store.read(cx).state();
            let pane = state.pane(self.pane);
            (
                pane.location().is_some(),
                pane.error().cloned(),
                pane.is_loading(),
                pane.filter().is_empty(),
                state.browse_view_mode(),
                pane.prefill_notice(),
            )
        };

        let pane_id = self.pane;
        let header = (view_mode == BrowseViewMode::List).then(|| self.render_column_header(&p, cx));

        let body: AnyElement = if !has_location {
            v_flex()
                .flex_1()
                .w_full()
                .items_center()
                .justify_center()
                .child(empty_state(
                    if pane_id == PaneId::Primary {
                        IconName::Cloud
                    } else {
                        IconName::FolderOpen
                    },
                    if pane_id == PaneId::Primary {
                        "从左侧选择一个云盘"
                    } else {
                        "为对侧分屏选择目标目录"
                    },
                    Some(SharedString::from(
                        "选择云盘后即可高速浏览文件；跨云复制默认跳过同名文件，绝不覆盖或删除。",
                    )),
                    cx,
                ))
                .into_any_element()
        } else if let Some(err) = error {
            self.render_error_card(err.path, err.message, &p, cx)
        } else if is_loading && self.rows.is_empty() {
            v_flex()
                .flex_1()
                .w_full()
                .items_center()
                .justify_center()
                .gap_2()
                .when(self.show_delayed_spinner, |d| {
                    d.child(Spinner::new().small()).child(
                        div()
                            .text_xs()
                            .text_color(p.text_muted)
                            .child("正在读取云端目录…"),
                    )
                })
                .into_any_element()
        } else if self.rows.is_empty() {
            if !filter_empty {
                v_flex()
                    .flex_1()
                    .w_full()
                    .items_center()
                    .justify_center()
                    .gap_2()
                    .child(empty_state(
                        IconName::Search,
                        "没有匹配当前筛选条件的文件",
                        Some(SharedString::from(
                            "按 Esc 或点击下方按钮可清空当前目录筛选。",
                        )),
                        cx,
                    ))
                    .child(
                        Button::new(SharedString::from(format!(
                            "clear-filter-{}",
                            pane_id.key()
                        )))
                        .ghost()
                        .small()
                        .label("清空筛选")
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.dispatch(
                                Command::SetFilter {
                                    pane: pane_id,
                                    filter: String::new(),
                                },
                                cx,
                            );
                        })),
                    )
                    .into_any_element()
            } else {
                v_flex()
                    .flex_1()
                    .w_full()
                    .items_center()
                    .justify_center()
                    .child(empty_state(
                        IconName::FolderOpen,
                        "此文件夹为空",
                        Some(SharedString::from("该云端目录下没有任何文件或子文件夹。")),
                        cx,
                    ))
                    .into_any_element()
            }
        } else {
            let reduce_motion = crate::motion::effective_reduce_motion(
                crate::settings::MotionPreference::System,
                cx.reduce_motion(),
            );
            let anim_dur =
                crate::motion::effective_duration_ms(crate::motion::MICRO_MS, reduce_motion);
            let mode_content: AnyElement = match view_mode {
                BrowseViewMode::List => {
                    let count = self.rows.len();
                    let list_id =
                        SharedString::from(format!("uniform-file-list-{}", pane_id.key()));
                    uniform_list(list_id, count, cx.processor(Self::render_rows))
                        .track_scroll(&self.scroll_handle)
                        .flex_1()
                        .w_full()
                        .into_any_element()
                }
                BrowseViewMode::CompactGrid | BrowseViewMode::LargeGrid => {
                    let is_large = view_mode == BrowseViewMode::LargeGrid;
                    let cols = self.grid_columns_count(is_large, window, cx);
                    let grid_rows = self.rows.len().div_ceil(cols);
                    let list_id = SharedString::from(format!(
                        "uniform-file-grid-{}-{}",
                        if is_large { "lg" } else { "sm" },
                        pane_id.key()
                    ));
                    uniform_list(
                        list_id,
                        grid_rows,
                        cx.processor(move |this, range, window, cx| {
                            this.render_grid_rows(is_large, range, window, cx)
                        }),
                    )
                    .track_scroll(&self.scroll_handle)
                    .flex_1()
                    .w_full()
                    .into_any_element()
                }
                BrowseViewMode::MillerColumns => self.render_miller_columns(cx),
                BrowseViewMode::Gallery => self.render_gallery(cx),
            };
            let stage = div()
                .id(SharedString::from(format!(
                    "browse-mode-{}-{view_mode:?}",
                    pane_id.key()
                )))
                .flex_1()
                .w_full()
                .min_h_0()
                .flex()
                .flex_col()
                .child(mode_content);
            if anim_dur > Duration::ZERO {
                stage
                    .with_animation(
                        SharedString::from(format!(
                            "browse-mode-anim-{}-{view_mode:?}",
                            pane_id.key()
                        )),
                        Animation::new(anim_dur).with_easing(gpui_kit::ease_out_quint()),
                        |el, delta| {
                            let d = delta.clamp(0.0, 1.0);
                            el.opacity(0.45 + 0.55 * d).pt(px((1.0 - d) * 4.0))
                        },
                    )
                    .into_any_element()
            } else {
                stage.into_any_element()
            }
        };

        let clipboard_bar = if has_location {
            let clip_info = self
                .store
                .read(cx)
                .clipboard()
                .map(|c| (c.items.len(), c.source.to_string()));
            clip_info.map(|(count, src)| {
                let store_clear = self.store.clone();
                h_flex()
                    .id(SharedString::from(format!(
                        "clipboard-paste-bar-{}",
                        pane_id.key()
                    )))
                    .w_full()
                    .h(px(34.))
                    .px_3()
                    .items_center()
                    .justify_between()
                    .gap_2()
                    .border_t_1()
                    .border_color(p.border)
                    .rounded_b(px(11.))
                    .bg(p.accent_soft)
                    .child(
                        h_flex()
                            .items_center()
                            .gap_1p5()
                            .min_w_0()
                            .child(Icon::new(IconName::Copy).xsmall().text_color(p.accent_text))
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(p.text)
                                    .truncate()
                                    .child(format!("已复制 {count} 项（来自 {src}）")),
                            ),
                    )
                    .child(
                        h_flex()
                            .items_center()
                            .gap_1p5()
                            .child(
                                Button::new(SharedString::from(format!(
                                    "clipboard-paste-btn-{}",
                                    pane_id.key()
                                )))
                                .primary()
                                .xsmall()
                                .label("粘贴到此目录 (⌘V)")
                                .on_click(cx.listener(
                                    move |this, _, window, cx| {
                                        (this.on_paste_here)(pane_id, window, cx);
                                    },
                                )),
                            )
                            .child(
                                Button::new(SharedString::from(format!(
                                    "clipboard-clear-btn-{}",
                                    pane_id.key()
                                )))
                                .ghost()
                                .xsmall()
                                .label("清空")
                                .on_click(move |_, _, cx| {
                                    store_clear.update(cx, |s, cx| s.clear_clipboard(cx));
                                }),
                            ),
                    )
            })
        } else {
            None
        };

        let context_overlay = self.render_context_menu(cx);

        v_flex()
            .id(SharedString::from(format!(
                "file-list-pane-{}",
                pane_id.key()
            )))
            .relative()
            .track_focus(&self.focus_handle)
            .key_context(crate::EXPLORER_CONTEXT)
            .size_full()
            .min_w_0()
            .min_h_0()
            .on_key_down(cx.listener(Self::handle_key_down))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, _, window, cx| {
                    this.context_menu = None;
                    this.focus_handle.focus(window, cx);
                    if this.store.read(cx).state().active_pane() != pane_id {
                        this.dispatch(Command::SetActivePane(pane_id), cx);
                    }
                    cx.notify();
                }),
            )
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(move |this, event: &MouseDownEvent, window, cx| {
                    this.focus_handle.focus(window, cx);
                    if this.store.read(cx).state().active_pane() != pane_id {
                        this.dispatch(Command::SetActivePane(pane_id), cx);
                    }
                    if this
                        .store
                        .read(cx)
                        .state()
                        .pane(pane_id)
                        .location()
                        .is_some()
                    {
                        this.context_menu = Some(ContextMenuState {
                            row_ix: None,
                            position: event.position,
                        });
                        cx.notify();
                    }
                }),
            )
            .when_some(header, |this, h| this.child(h))
            .when_some(prefill, |this, notice| {
                this.child(
                    h_flex()
                        .id("file-list-prefill-notice")
                        .w_full()
                        .flex_shrink_0()
                        .items_center()
                        .gap_2()
                        .px_3()
                        .py_1()
                        .border_b_1()
                        .border_color(p.border)
                        .bg(p.accent_soft)
                        .child(Spinner::new().xsmall())
                        .child(
                            div()
                                .text_xs()
                                .text_color(p.accent_text)
                                .child(SharedString::from(notice)),
                        ),
                )
            })
            .child(body)
            .when_some(clipboard_bar, |this, bar| this.child(bar))
            .when_some(context_overlay, |this, menu| this.child(menu))
    }
}

impl FileListView {
    fn render_context_menu(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let menu = self.context_menu?;
        let p = Palette::current(cx);
        let pane_id = self.pane;
        let (has_location, row_entry, has_clipboard, location) = {
            let store = self.store.read(cx);
            let pane = store.state().pane(pane_id);
            let loc = pane.location().cloned();
            let entry = menu.row_ix.and_then(|ix| pane.visible_row(ix).cloned());
            (loc.is_some(), entry, store.clipboard().is_some(), loc)
        };
        if !has_location {
            return None;
        }
        let menu_item = |id: &'static str, icon: IconName, label: &'static str| {
            h_flex()
                .id(SharedString::from(format!("{id}-{}", pane_id.key())))
                .w_full()
                .h(px(28.))
                .px_2p5()
                .gap_2()
                .items_center()
                .rounded(px(6.))
                .cursor_pointer()
                .text_xs()
                .text_color(p.text)
                .hover(|s| s.bg(p.hover_bg))
                .child(Icon::new(icon).xsmall().text_color(p.text_muted))
                .child(label)
        };

        let mut list = v_flex()
            .id(SharedString::from(format!(
                "file-ctx-menu-{}",
                pane_id.key()
            )))
            .w(px(208.))
            .p_1()
            .gap_0p5()
            .rounded(px(10.))
            .bg(p.elevated_bg)
            .border_1()
            .border_color(p.border_strong)
            .shadow_md()
            .on_mouse_down(MouseButton::Left, |_, _, cx| {
                cx.stop_propagation();
            });

        if let (Some(row_ix), Some(entry)) = (menu.row_ix, row_entry) {
            list = list.child(
                menu_item(
                    "ctx-open",
                    if entry.is_dir {
                        IconName::FolderOpen
                    } else {
                        IconName::Eye
                    },
                    if entry.is_dir {
                        "打开文件夹"
                    } else {
                        "快速预览 (Space)"
                    },
                )
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.context_menu = None;
                    this.open_or_enter_row(row_ix, window, cx);
                })),
            );
            if !entry.is_dir {
                list = list.child(
                    menu_item(
                        "ctx-dl-open",
                        IconName::ExternalLink,
                        "下载并用默认应用打开",
                    )
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.context_menu = None;
                        this.download_open_row(row_ix, window, cx);
                    })),
                );
            }
            if entry.is_dir
                && let Some(parent) = location.as_ref()
                && let Ok(folder_path) = parent.join(&entry.name)
            {
                list = list.child(
                    menu_item("ctx-new-tab", IconName::Plus, "在新标签页打开").on_click(
                        cx.listener(move |this, _, _, cx| {
                            this.context_menu = None;
                            this.dispatch(Command::NewTabAt(folder_path.clone()), cx);
                        }),
                    ),
                );
            }
            list =
                list.child(div().w_full().h(px(1.)).my_0p5().bg(p.border))
                    .child(menu_item("ctx-copy", IconName::Copy, "复制 (⌘C)").on_click(
                        cx.listener(move |this, _, _, cx| {
                            this.context_menu = None;
                            this.store.update(cx, |s, cx| {
                                let _ = s.copy_active_selection_to_clipboard(cx);
                            });
                        }),
                    ))
                    .child(
                        menu_item("ctx-copy-to", IconName::ArrowRight, "复制到其他位置…").on_click(
                            cx.listener(move |this, _, window, cx| {
                                this.context_menu = None;
                                (this.on_copy_selected)(pane_id, window, cx);
                            }),
                        ),
                    );
            if let Some(parent) = location.clone() {
                let rename_entry = entry.clone();
                list = list.child(
                    menu_item("ctx-rename", IconName::File, "重命名 (F2)").on_click(cx.listener(
                        move |this, _, window, cx| {
                            this.context_menu = None;
                            (this.on_rename_file)(parent.clone(), rename_entry.clone(), window, cx);
                        },
                    )),
                );
            }
            list = list.child(
                menu_item("ctx-inspect", IconName::Info, "查看详情 (⌘I)").on_click(cx.listener(
                    move |this, _, window, cx| {
                        this.context_menu = None;
                        (this.on_inspect_selected)(pane_id, window, cx);
                    },
                )),
            );
        }

        if has_clipboard {
            if menu.row_ix.is_some() {
                list = list.child(div().w_full().h(px(1.)).my_0p5().bg(p.border));
            }
            list = list.child(
                menu_item("ctx-paste", IconName::Folder, "粘贴到当前目录 (⌘V)").on_click(
                    cx.listener(move |this, _, window, cx| {
                        this.context_menu = None;
                        (this.on_paste_here)(pane_id, window, cx);
                    }),
                ),
            );
        }

        list = list.child(
            menu_item("ctx-refresh", IconName::RefreshCw, "刷新目录 (⌘R)").on_click(cx.listener(
                move |this, _, _, cx| {
                    this.context_menu = None;
                    this.dispatch(Command::Refresh { pane: pane_id }, cx);
                },
            )),
        );

        Some(
            deferred(
                anchored()
                    .position(menu.position)
                    .snap_to_window_with_margin(px(8.))
                    .child(list),
            )
            .with_priority(20)
            .into_any_element(),
        )
    }
}

mod gallery_view;
mod grid_view;
mod list_view;
mod miller_view;

#[cfg(test)]
mod tests;
