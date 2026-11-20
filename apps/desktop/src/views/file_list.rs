//! Virtualized file list view powered by GPUI `uniform_list`.
//!
//! Pre-computes [`RowDisplayData`] whenever the pane's listing snapshot, sort,
//! or filter changes so paint frames perform zero string or timestamp formatting.

use crate::session::{
    ClickModifiers, Command, FocusMovement, PaneId, Sort, SortColumn, SortDirection,
};
use crate::settings::RowDensity;
use crate::store::{SessionStore, StoreEvent};
use crate::theme::palette::{Palette, empty_state, tabular_figures};
use crate::views::format::{format_modified_short, human_bytes, kind_icon_and_label};
use gpui_kit::assets::IconName;
use gpui_kit::component::{
    Icon, Sizable as _,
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
    on_open_file: OpenFileHandler,
    on_copy_selected: CopyRequestHandler,
    on_inspect_selected: InspectRequestHandler,
    _subscriptions: Vec<Subscription>,
}

#[allow(dead_code)]
impl FileListView {
    pub(crate) fn new(
        pane: PaneId,
        store: Entity<SessionStore>,
        row_density: RowDensity,
        on_open_file: OpenFileHandler,
        on_copy_selected: CopyRequestHandler,
        on_inspect_selected: InspectRequestHandler,
        cx: &mut Context<Self>,
    ) -> Self {
        let focus_handle = cx.focus_handle();
        let subscription = cx.subscribe(&store, |this, _store, _event: &StoreEvent, cx| {
            this.sync_from_store(cx);
        });
        let mut view = Self {
            pane,
            store,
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
            on_open_file,
            on_copy_selected,
            on_inspect_selected,
            _subscriptions: vec![subscription],
        };
        view.recompute_rows_if_needed(cx);
        view
    }

    pub(crate) fn focus(&self, window: &mut Window, cx: &mut App) {
        self.focus_handle.focus(window, cx);
    }

    pub(crate) fn is_focused(&self, window: &Window) -> bool {
        self.focus_handle.is_focused(window)
    }

    pub(crate) fn set_row_density(&mut self, density: RowDensity, cx: &mut Context<Self>) {
        if self.row_density != density {
            self.row_density = density;
            cx.notify();
        }
    }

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

        let movement = match key {
            "up" => Some(FocusMovement::Up),
            "down" => Some(FocusMovement::Down),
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

    fn render_column_header(&self, p: &Palette, cx: &mut Context<Self>) -> AnyElement {
        let sort = self.store.read(cx).state().pane(self.pane).sort();
        let pane = self.pane;

        let header_cell = |id: &'static str,
                           label: &'static str,
                           column: SortColumn,
                           align_right: bool,
                           cx: &mut Context<Self>| {
            let active = sort.column == column;
            let arrow = if active {
                match sort.direction {
                    SortDirection::Ascending => " ↑",
                    SortDirection::Descending => " ↓",
                }
            } else {
                ""
            };
            let text = SharedString::from(format!("{label}{arrow}"));
            h_flex()
                .id(SharedString::from(format!(
                    "col-header-{}-{id}",
                    pane.key()
                )))
                .items_center()
                .when(align_right, |d| d.justify_end())
                .cursor_pointer()
                .text_xs()
                .font_weight(if active {
                    FontWeight::SEMIBOLD
                } else {
                    FontWeight::MEDIUM
                })
                .text_color(if active { p.text } else { p.text_muted })
                .hover(|s| s.text_color(p.text))
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.dispatch(Command::SortBy { pane, column }, cx);
                }))
                .child(text)
        };

        h_flex()
            .w_full()
            .h(px(28.))
            .px_3()
            .flex_shrink_0()
            .items_center()
            .bg(p.elevated_bg)
            .border_b_1()
            .border_color(p.border)
            .child(div().flex_1().min_w_0().child(header_cell(
                "name",
                "名称",
                SortColumn::Name,
                false,
                cx,
            )))
            .child(div().w(px(104.)).flex_shrink_0().child(header_cell(
                "size",
                "大小",
                SortColumn::Size,
                true,
                cx,
            )))
            .child(div().w(px(148.)).flex_shrink_0().child(header_cell(
                "modified",
                "修改时间",
                SortColumn::Modified,
                true,
                cx,
            )))
            .into_any_element()
    }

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

    fn render_rows(
        &mut self,
        range: Range<usize>,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let p = Palette::current(cx);
        let row_h = px(self.row_density.row_height_px());
        let pane_id = self.pane;
        let (selection, location) = {
            let state = self.store.read(cx).state();
            let pane = state.pane(pane_id);
            (pane.selection().clone(), pane.location().cloned())
        };
        let dwell_ready = self.dwell_ready_row;
        let rows_snapshot = self.rows.clone();

        let mut items = Vec::with_capacity(range.len());
        for ix in range {
            let Some(row) = rows_snapshot.get(ix).cloned() else {
                continue;
            };
            let is_selected = selection.contains(row.name.as_ref());
            let is_focused = selection.focus() == Some(row.name.as_ref());
            let group_name = SharedString::from(format!("row-grp-{}-{ix}", pane_id.key()));
            let row_id = SharedString::from(format!("file-row-{}-{}", pane_id.key(), row.name));
            let icon_color = if row.is_dir { p.accent } else { p.text_muted };
            let full_tooltip = if dwell_ready == Some(ix) {
                Some(SharedString::from(format!(
                    "{} · {}",
                    row.name, row.kind_label
                )))
            } else {
                None
            };

            let open_id = SharedString::from(format!("row-open-{}-{ix}", pane_id.key()));
            let copy_id = SharedString::from(format!("row-copy-{}-{ix}", pane_id.key()));
            let info_id = SharedString::from(format!("row-info-{}-{ix}", pane_id.key()));
            let is_dir = row.is_dir;

            let action_pill = h_flex()
                .id(SharedString::from(format!(
                    "row-actions-{}-{ix}",
                    pane_id.key()
                )))
                .items_center()
                .gap_0p5()
                .px_1()
                .py_0p5()
                .rounded(px(6.))
                .bg(p.elevated_bg)
                .border_1()
                .border_color(p.border)
                .invisible()
                .group_hover(group_name.clone(), |s| s.visible())
                .when(is_selected, |s| s.visible())
                .on_mouse_down(MouseButton::Left, |_, _, cx| {
                    cx.stop_propagation();
                })
                .child(
                    Button::new(open_id)
                        .ghost()
                        .xsmall()
                        .icon(if is_dir {
                            IconName::FolderOpen
                        } else {
                            IconName::ExternalLink
                        })
                        .tooltip(if is_dir {
                            "进入文件夹"
                        } else {
                            "下载并打开"
                        })
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.open_or_enter_row(ix, window, cx);
                        })),
                )
                .child(
                    Button::new(copy_id)
                        .ghost()
                        .xsmall()
                        .icon(IconName::Copy)
                        .tooltip("复制到…")
                        .on_click(cx.listener(move |this, _, window, cx| {
                            let already = this
                                .store
                                .read(cx)
                                .state()
                                .pane(pane_id)
                                .visible_row(ix)
                                .is_some_and(|e| {
                                    this.store
                                        .read(cx)
                                        .state()
                                        .pane(pane_id)
                                        .selection()
                                        .contains(&e.name)
                                });
                            if !already {
                                this.dispatch(
                                    Command::ClickRow {
                                        pane: pane_id,
                                        row: ix,
                                        modifiers: ClickModifiers {
                                            command: false,
                                            shift: false,
                                        },
                                    },
                                    cx,
                                );
                            }
                            (this.on_copy_selected)(pane_id, window, cx);
                        })),
                )
                .child(
                    Button::new(info_id)
                        .ghost()
                        .xsmall()
                        .icon(IconName::Info)
                        .tooltip("详情")
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.dispatch(
                                Command::ClickRow {
                                    pane: pane_id,
                                    row: ix,
                                    modifiers: ClickModifiers {
                                        command: false,
                                        shift: false,
                                    },
                                },
                                cx,
                            );
                            (this.on_inspect_selected)(pane_id, window, cx);
                        })),
                );

            let mut row_el = h_flex()
                .id(row_id)
                .group(group_name)
                .w_full()
                .h(row_h)
                .px_3()
                .items_center()
                .gap_2()
                .cursor_pointer()
                .bg(if is_selected {
                    p.selected_bg
                } else {
                    gpui_kit::transparent_black()
                })
                .hover(|s| {
                    s.bg(if is_selected {
                        p.selected_bg
                    } else {
                        p.hover_bg
                    })
                })
                .when(is_focused, |d| {
                    d.border_1().border_color(p.border_strong).rounded(px(6.))
                })
                .on_hover(cx.listener(move |this, hovered: &bool, _, cx| {
                    this.on_row_hover(ix, *hovered, cx);
                }))
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |this, event: &MouseDownEvent, window, cx| {
                        this.focus_handle.focus(window, cx);
                        if event.click_count >= 2 {
                            this.open_or_enter_row(ix, window, cx);
                        } else {
                            let modifiers = ClickModifiers {
                                command: event.modifiers.platform || event.modifiers.control,
                                shift: event.modifiers.shift,
                            };
                            this.dispatch(
                                Command::ClickRow {
                                    pane: pane_id,
                                    row: ix,
                                    modifiers,
                                },
                                cx,
                            );
                        }
                    }),
                )
                .child(
                    h_flex()
                        .flex_1()
                        .min_w_0()
                        .items_center()
                        .gap_2()
                        .child(
                            Icon::new(row.kind_icon)
                                .small()
                                .text_color(icon_color)
                                .flex_shrink_0(),
                        )
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .text_size(px(13.))
                                .text_color(p.text)
                                .text_overflow(TextOverflow::TruncateMiddle(SharedString::from(
                                    "…",
                                )))
                                .child(row.name.clone()),
                        ),
                )
                .child(
                    div()
                        .w(px(104.))
                        .flex_shrink_0()
                        .text_right()
                        .text_xs()
                        .font_features(tabular_figures())
                        .text_color(p.text_muted)
                        .child(row.size_label.clone()),
                )
                .child(
                    div()
                        .relative()
                        .w(px(148.))
                        .flex_shrink_0()
                        .flex()
                        .items_center()
                        .justify_end()
                        .child(
                            div()
                                .text_right()
                                .text_xs()
                                .font_features(tabular_figures())
                                .text_color(p.text_subtle)
                                .child(row.modified_label.clone()),
                        )
                        .child(
                            div()
                                .absolute()
                                .right_0()
                                .top_0()
                                .bottom_0()
                                .flex()
                                .items_center()
                                .child(action_pill),
                        ),
                );

            if let Some(tip) = full_tooltip {
                let _ = location.as_ref();
                row_el = row_el.tooltip(move |window, cx| {
                    gpui_kit::component::tooltip::Tooltip::new(tip.clone()).build(window, cx)
                });
            }

            items.push(row_el.into_any_element());
        }
        items
    }
}

impl Render for FileListView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.recompute_rows_if_needed(cx);
        let p = Palette::current(cx);
        let (has_location, error, is_loading, filter_empty) = {
            let state = self.store.read(cx).state();
            let pane = state.pane(self.pane);
            (
                pane.location().is_some(),
                pane.error().cloned(),
                pane.is_loading(),
                pane.filter().is_empty(),
            )
        };

        let pane_id = self.pane;
        let header = self.render_column_header(&p, cx);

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
            let count = self.rows.len();
            let list_id = SharedString::from(format!("uniform-file-list-{}", pane_id.key()));
            uniform_list(list_id, count, cx.processor(Self::render_rows))
                .track_scroll(&self.scroll_handle)
                .flex_1()
                .w_full()
                .into_any_element()
        };

        v_flex()
            .id(SharedString::from(format!(
                "file-list-pane-{}",
                pane_id.key()
            )))
            .track_focus(&self.focus_handle)
            .key_context(crate::EXPLORER_CONTEXT)
            .size_full()
            .min_w_0()
            .min_h_0()
            .bg(p.card_bg)
            .on_key_down(cx.listener(Self::handle_key_down))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, _, window, cx| {
                    this.focus_handle.focus(window, cx);
                    if this.store.read(cx).state().active_pane() != pane_id {
                        this.dispatch(Command::SetActivePane(pane_id), cx);
                    }
                }),
            )
            .child(header)
            .child(body)
    }
}

#[cfg(test)]
mod tests {
    // Explicit imports only: avoid shadowing `#[test]` with GPUI's macro.
    use super::{HOVER_DWELL_MS, SPINNER_DELAY_MS, build_row_display_data, find_type_ahead_match};
    use crate::settings::RowDensity;
    use gpui_kit::assets::IconName;
    use olyvo_domain::CloudEntry;

    #[test]
    fn row_display_data_precomputes_dir_placeholder_and_file_size() {
        let dir = CloudEntry {
            name: "原型稿".to_owned(),
            is_dir: true,
            bytes: Some(4096),
            mime_type: None,
            modified_at: Some("2026-11-20T14:20:00Z".to_owned()),
        };
        let dir_row = build_row_display_data(&dir);
        assert!(dir_row.is_dir);
        assert_eq!(dir_row.name.as_ref(), "原型稿");
        assert_eq!(dir_row.size_label.as_ref(), "—");
        assert_eq!(dir_row.modified_label.as_ref(), "11-20 14:20");
        assert_eq!(dir_row.kind_icon, IconName::Folder);
        assert_eq!(dir_row.kind_label, "文件夹");

        let file = CloudEntry {
            name: "路线图.pdf".to_owned(),
            is_dir: false,
            bytes: Some(15_518_925),
            mime_type: Some("application/pdf".to_owned()),
            modified_at: Some("2026-11-19T09:05:12+08:00".to_owned()),
        };
        let file_row = build_row_display_data(&file);
        assert!(!file_row.is_dir);
        assert_eq!(file_row.name.as_ref(), "路线图.pdf");
        assert_eq!(file_row.size_label.as_ref(), "14.8 MB");
        assert_eq!(file_row.modified_label.as_ref(), "11-19 09:05");
        assert_eq!(file_row.kind_icon, IconName::File);
        assert_eq!(file_row.kind_label, "PDF 文档");
    }

    #[test]
    fn hover_dwell_threshold_is_250ms_and_spinner_delay_is_300ms() {
        assert_eq!(HOVER_DWELL_MS, 250);
        assert_eq!(SPINNER_DELAY_MS, 300);
        assert_eq!(RowDensity::Comfortable.row_height_px(), 36.);
        assert_eq!(RowDensity::Compact.row_height_px(), 28.);
    }

    #[test]
    fn type_ahead_finds_prefix_then_substring() {
        let rows = vec![
            build_row_display_data(&CloudEntry {
                name: "alpha.txt".to_owned(),
                is_dir: false,
                bytes: Some(10),
                mime_type: None,
                modified_at: None,
            }),
            build_row_display_data(&CloudEntry {
                name: "report-2026.pdf".to_owned(),
                is_dir: false,
                bytes: Some(20),
                mime_type: None,
                modified_at: None,
            }),
        ];
        assert_eq!(find_type_ahead_match(&rows, "rep"), Some(1));
        assert_eq!(find_type_ahead_match(&rows, "2026"), Some(1));
        assert_eq!(find_type_ahead_match(&rows, "zzz"), None);
    }
}
