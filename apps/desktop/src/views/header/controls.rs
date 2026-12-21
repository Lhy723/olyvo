use super::WorkspaceHeaderView;
use crate::infra::settings::BrowseViewMode;
use crate::motion::{effective_duration_ms, effective_reduce_motion};
use crate::session::{Command, PaneId, PaneLayout, Sort, SortColumn, SortDirection, WorkspaceView};
use crate::theme::Palette;
use crate::views::export::rows_from_entries;
use crate::views::format::kind_icon_and_label;
use gpui_kit::assets::IconName;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::Input;
use gpui_kit::component::menu::{DropdownMenu as _, PopupMenuItem};
use gpui_kit::component::{
    Disableable as _, Icon, Selectable as _, Sizable as _, StyledExt as _, h_flex,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use olyvo_domain::{CloudEntry, ExportFormat};
use std::cell::Cell;
use std::time::{Duration, Instant};

const PANE_HEADER_HEIGHT: f32 = 40.0;
const REFRESH_SPIN_MS: u64 = 480;

/// Byte threshold behind the `大文件 >50MB` chip. Files strictly larger match;
/// a file exactly at the threshold does not.
pub(crate) const LARGE_FILE_BYTES: u64 = 50 * 1024 * 1024;

/// One-click kind filter for the current directory, combined with whatever
/// keyword the `⌘F` filter box holds.
///
/// Classification is delegated to [`kind_icon_and_label`], the same helper the
/// row icons use, so a chip and a row can never disagree about what a file is;
/// the label strings matched below are that helper's stable output (the tests
/// pin the extensions). Kinds without a chip (`音频`, `压缩包`, `文件`) stay
/// reachable through [`DocFilter::All`]: the row is a shortcut, not a second
/// classification.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) enum DocFilter {
    #[default]
    All,
    Folders,
    Images,
    Documents,
    Videos,
    LargeFiles,
}

impl DocFilter {
    /// Chips in bar order. `全部` is first so the row always carries its own
    /// clear affordance.
    pub(crate) const ALL: [Self; 6] = [
        Self::All,
        Self::Folders,
        Self::Images,
        Self::Documents,
        Self::Videos,
        Self::LargeFiles,
    ];

    /// Visible chip text.
    pub(crate) fn label(self) -> &'static str {
        match self {
            Self::All => "全部",
            Self::Folders => "文件夹",
            Self::Images => "图片",
            Self::Documents => "文档",
            Self::Videos => "视频",
            Self::LargeFiles => "大文件 >50MB",
        }
    }

    /// Spoken name: the visible text alone reads as a bare noun, so the chip
    /// also says what it does.
    pub(crate) fn accessibility_label(self) -> SharedString {
        SharedString::from(match self {
            Self::All => "筛选：全部项目",
            Self::Folders => "筛选：仅文件夹",
            Self::Images => "筛选：仅图片",
            Self::Documents => "筛选：仅文档",
            Self::Videos => "筛选：仅视频",
            Self::LargeFiles => "筛选：仅大于 50 MB 的大文件",
        })
    }

    /// Hover text, which also teaches the second click that clears the chip.
    pub(crate) fn tooltip(self, is_active: bool) -> SharedString {
        if is_active {
            return SharedString::from(format!("清除筛选（{}）", self.label()));
        }
        SharedString::from(format!(
            "只显示{}（与关键字过滤组合生效）",
            match self {
                Self::All => "全部项目",
                Self::Folders => "文件夹",
                Self::Images => "图片",
                Self::Documents => "文档",
                Self::Videos => "视频",
                Self::LargeFiles => "大于 50 MB 的文件",
            }
        ))
    }

    /// Stable element-id fragment and persistence-safe key.
    fn key(self) -> &'static str {
        match self {
            Self::All => "all",
            Self::Folders => "folders",
            Self::Images => "images",
            Self::Documents => "documents",
            Self::Videos => "videos",
            Self::LargeFiles => "large",
        }
    }

    /// Whether `entry` survives this chip.
    ///
    /// An unknown byte count never counts as large: a remote that reported no
    /// size is not evidence that the file is over 50 MB.
    pub(crate) fn matches(self, entry: &CloudEntry) -> bool {
        match self {
            Self::All => true,
            Self::Folders => entry.is_dir,
            Self::LargeFiles => {
                !entry.is_dir && entry.bytes.is_some_and(|bytes| bytes > LARGE_FILE_BYTES)
            }
            Self::Images => kind_icon_and_label(entry).1 == "图片",
            Self::Documents => matches!(
                kind_icon_and_label(entry).1,
                "PDF 文档" | "文本文档" | "表格文档" | "演示文稿" | "代码文件"
            ),
            Self::Videos => kind_icon_and_label(entry).1 == "视频",
        }
    }

    /// Keeps the session's rows that this chip allows, in listing order.
    ///
    /// The returned indices address the pane's own visible-row order, which is
    /// what every row action dispatches; the view only renumbers what it paints.
    pub(crate) fn keep(self, rows: &[Option<&CloudEntry>]) -> Vec<usize> {
        rows.iter()
            .enumerate()
            .filter_map(|(ix, entry)| entry.is_some_and(|entry| self.matches(entry)).then_some(ix))
            .collect()
    }
}

/// Chip click semantics: picking the active chip again clears it, so the filter
/// is one click on and one click off.
pub(crate) fn toggled_doc_filter(current: DocFilter, clicked: DocFilter) -> DocFilter {
    if current == clicked {
        DocFilter::All
    } else {
        clicked
    }
}

thread_local! {
    /// Kind chip per pane. The chips render in the header and the rows they
    /// filter live in `FileListView`; those two entities share only the
    /// `SessionStore`, which has no field for a view-only filter, so the
    /// selection lives here on the UI thread. Nothing is persisted and nothing
    /// reaches the session: a relaunch opens every pane on `全部`.
    static DOC_FILTERS: Cell<[DocFilter; 2]> = const { Cell::new([DocFilter::All; 2]) };
}

/// The kind chip currently applied to `pane`.
pub(crate) fn doc_filter(pane: PaneId) -> DocFilter {
    DOC_FILTERS.with(|state| state.get()[pane.index()])
}

/// Applies a kind chip to `pane`. Callers repaint through
/// `App::refresh_windows`, because the file list is a separate entity.
pub(crate) fn set_doc_filter(pane: PaneId, filter: DocFilter) {
    DOC_FILTERS.with(|state| {
        let mut panes = state.get();
        panes[pane.index()] = filter;
        state.set(panes);
    });
}

/// Whether this view mode paints rows through the chip projection.
///
/// Gallery and Miller columns read `FileListView::rows` by session index (they
/// do not know about the projection), so the chips are simply not offered
/// there rather than pretending to filter a list that ignores them.
pub(crate) fn doc_chips_supported(view_mode: BrowseViewMode) -> bool {
    matches!(
        view_mode,
        BrowseViewMode::List | BrowseViewMode::CompactGrid | BrowseViewMode::LargeGrid
    )
}

/// Toolbar sort targets in shortcut order: `⌘⌥1` name, `⌘⌥2` size, `⌘⌥3`
/// modified time.
///
/// The position in this array *is* the shortcut digit, so the toolbar chip, its
/// tooltip, the `HelpSheet` row and the key binding cannot drift apart.
pub(crate) const SORT_TARGETS: [SortColumn; 3] =
    [SortColumn::Name, SortColumn::Size, SortColumn::Modified];

/// One-based shortcut digit of a sort target.
pub(crate) fn sort_target_digit(column: SortColumn) -> usize {
    SORT_TARGETS
        .iter()
        .position(|target| *target == column)
        .map_or(1, |index| index + 1)
}

/// Chip text; the glyph is the direction indicator, not decoration.
pub(crate) fn sort_target_label(column: SortColumn) -> &'static str {
    match column {
        SortColumn::Name => "名称",
        SortColumn::Size => "大小",
        SortColumn::Modified => "修改时间",
    }
}

/// Direction indicator shown on the active sort target only.
pub(crate) fn sort_direction_glyph(direction: SortDirection) -> &'static str {
    match direction {
        SortDirection::Ascending => "↑",
        SortDirection::Descending => "↓",
    }
}

/// Spoken direction, so the indicator is not an unlabeled arrow to VoiceOver.
pub(crate) fn sort_direction_label(direction: SortDirection) -> &'static str {
    match direction {
        SortDirection::Ascending => "升序",
        SortDirection::Descending => "降序",
    }
}

/// Shortcut glyph for the tooltip and the `HelpSheet` (`⌘⌥1` / `Ctrl+Alt+1`).
pub(crate) fn sort_shortcut_glyph(column: SortColumn, is_mac: bool) -> String {
    let digit = sort_target_digit(column);
    if is_mac {
        format!("⌘⌥{digit}")
    } else {
        format!("Ctrl+Alt+{digit}")
    }
}

/// Hover text: what the click will do next, including the direction it flips to.
pub(crate) fn sort_target_tooltip(sort: Sort, column: SortColumn, is_mac: bool) -> String {
    let shortcut = sort_shortcut_glyph(column, is_mac);
    if sort.column == column {
        let (current, next) = match sort.direction {
            SortDirection::Ascending => ("升序", "降序"),
            SortDirection::Descending => ("降序", "升序"),
        };
        format!(
            "当前按{}（{current}，{shortcut}）；再次按下切换为{next}",
            sort_target_label(column)
        )
    } else {
        format!(
            "按{}排序（{shortcut}），首次为升序",
            sort_target_label(column)
        )
    }
}

/// Accessible name: the arrow alone is not an accessible state.
pub(crate) fn sort_target_aria(sort: Sort, column: SortColumn) -> SharedString {
    if sort.column == column {
        SharedString::from(format!(
            "排序：{}，{}",
            sort_target_label(column),
            sort_direction_label(sort.direction)
        ))
    } else {
        SharedString::from(format!("按{}排序", sort_target_label(column)))
    }
}

impl WorkspaceHeaderView {
    pub(crate) fn focus_filter(
        &mut self,
        pane: PaneId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.store.update(cx, |s, cx| {
            s.dispatch(Command::SetFolderFilterOpen(true), cx);
        });
        let filter = self.filters[pane.index()].clone();
        filter.update(cx, |state, cx| {
            state.focus(window, cx);
        });
    }

    pub(crate) fn close_and_clear_filter(
        &mut self,
        pane: PaneId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.filter_values[pane.index()].clear();
        let filter = self.filters[pane.index()].clone();
        filter.update(cx, |state, cx| {
            state.set_value("", window, cx);
        });
        self.store.update(cx, |s, cx| {
            s.dispatch(
                Command::SetFilter {
                    pane,
                    filter: String::new(),
                },
                cx,
            );
            s.dispatch(Command::SetFolderFilterOpen(false), cx);
        });
    }

    pub(crate) fn trigger_refresh(&mut self, pane: PaneId, cx: &mut Context<Self>) {
        self.store.update(cx, |s, cx| {
            s.dispatch(Command::Refresh { pane }, cx);
        });
        let reduce = effective_reduce_motion(self.motion_pref, cx.reduce_motion());
        if effective_duration_ms(REFRESH_SPIN_MS, reduce) > Duration::ZERO {
            let until = Instant::now() + Duration::from_millis(REFRESH_SPIN_MS);
            self.refresh_spin_until = Some(until);
            cx.spawn(async move |this, cx| {
                cx.background_executor()
                    .timer(Duration::from_millis(REFRESH_SPIN_MS))
                    .await;
                _ = this.update(cx, |this, cx| {
                    if let Some(deadline) = this.refresh_spin_until
                        && Instant::now() >= deadline
                    {
                        this.refresh_spin_until = None;
                        cx.notify();
                    }
                });
            })
            .detach();
        }
        cx.notify();
    }

    pub(super) fn sync_filters_from_store(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let desired_filters = {
            let state = self.store.read(cx).state();
            [
                state.pane(PaneId::Primary).filter().to_owned(),
                state.pane(PaneId::Secondary).filter().to_owned(),
            ]
        };
        for pane in PaneId::ALL {
            let desired = &desired_filters[pane.index()];
            if &self.filter_values[pane.index()] != desired {
                self.filter_values[pane.index()] = desired.clone();
                let filter = self.filters[pane.index()].clone();
                let desired = desired.clone();
                filter.update(cx, |state, cx| {
                    state.set_value(desired, window, cx);
                });
            }
        }
    }

    fn render_refresh_button(
        id: &'static str,
        is_spinning: bool,
        reduce_motion: bool,
        on_refresh: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    ) -> AnyElement {
        let spin_duration = effective_duration_ms(REFRESH_SPIN_MS, reduce_motion);
        let icon = Icon::new(IconName::RefreshCw).small();
        if is_spinning && spin_duration > Duration::ZERO {
            let anim = icon
                .with_animation(
                    SharedString::from(format!("{id}-spin")),
                    Animation::new(spin_duration),
                    |icon, delta| icon.rotate(radians(delta * std::f32::consts::TAU)),
                )
                .into_any_element();
            return Button::new(id)
                .ghost()
                .small()
                .tooltip("刷新目录 (⌘R)")
                .accessibility_label("刷新目录")
                .on_click(on_refresh)
                .child(anim)
                .into_any_element();
        }
        Button::new(id)
            .ghost()
            .small()
            .icon(IconName::RefreshCw)
            .tooltip("刷新目录 (⌘R)")
            .accessibility_label("刷新目录")
            .on_click(on_refresh)
            .into_any_element()
    }

    /// Kind chips for `pane`, sitting next to the keyword filter box.
    ///
    /// A click writes the process-local selection and repaints *every* view
    /// through `refresh_windows`: the file list is a different entity and the
    /// store owns no filter field, so a repaint is how it learns that the
    /// projection changed. Selection is announced with `aria_selected` on a
    /// button-role chip that carries its own label.
    fn render_doc_chips(
        &self,
        id_prefix: &str,
        pane: PaneId,
        palette: &Palette,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let active = doc_filter(pane);
        let mut row = h_flex()
            .id(SharedString::from(format!("{id_prefix}-doc-chips")))
            .items_center()
            .gap_0p5()
            .flex_shrink_0();
        for chip in DocFilter::ALL {
            let is_active = chip == active;
            row = row.child(
                div()
                    .id(SharedString::from(format!(
                        "{id_prefix}-doc-chip-{}",
                        chip.key()
                    )))
                    .px_2()
                    .py_0p5()
                    .rounded(px(6.))
                    .border_1()
                    .border_color(if is_active {
                        palette.accent
                    } else {
                        palette.border
                    })
                    .bg(if is_active {
                        palette.accent_soft
                    } else {
                        gpui_kit::transparent_black()
                    })
                    .text_size(px(11.))
                    .font_medium()
                    .text_color(if is_active {
                        palette.accent_text
                    } else {
                        palette.text_muted
                    })
                    .cursor_pointer()
                    .hover(move |style| {
                        if is_active {
                            style
                        } else {
                            style.bg(palette.hover_bg).text_color(palette.text)
                        }
                    })
                    .role(Role::Button)
                    .aria_label(chip.accessibility_label())
                    .aria_selected(is_active)
                    .tooltip({
                        let tip = chip.tooltip(is_active);
                        move |window, cx| {
                            gpui_kit::component::tooltip::Tooltip::new(tip.clone())
                                .build(window, cx)
                        }
                    })
                    .on_click(cx.listener(move |_this, _, _, cx| {
                        set_doc_filter(pane, toggled_doc_filter(active, chip));
                        cx.refresh_windows();
                    }))
                    .child(chip.label()),
            );
        }
        row.into_any_element()
    }

    /// Sort targets for `pane`, with the direction indicator on the active one.
    ///
    /// A click follows exactly the column-header rule (`Sort::toggled`): a new
    /// column starts ascending, the active column flips. `⌘⌥1/2/3` dispatch the
    /// same `Command::SortBy`, so the chips and the keymap share one behaviour.
    fn render_sort_targets(
        &self,
        id_prefix: &str,
        pane: PaneId,
        sort: Sort,
        palette: &Palette,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let is_mac = cx.platform_info().is_mac();
        let mut row = h_flex()
            .id(SharedString::from(format!("{id_prefix}-sort-targets")))
            .items_center()
            .gap_0p5()
            .p_0p5()
            .rounded(px(8.))
            .border_1()
            .border_color(palette.border)
            .bg(palette.hover_bg)
            .flex_shrink_0();
        for column in SORT_TARGETS {
            let is_active = sort.column == column;
            let label = if is_active {
                SharedString::from(format!(
                    "{}{}",
                    sort_target_label(column),
                    sort_direction_glyph(sort.direction)
                ))
            } else {
                SharedString::from(sort_target_label(column))
            };
            let tooltip = sort_target_tooltip(sort, column, is_mac);
            row = row.child(
                div()
                    .id(SharedString::from(format!(
                        "{id_prefix}-sort-{}-{}",
                        pane.key(),
                        sort_target_digit(column)
                    )))
                    .px_2()
                    .py_0p5()
                    .rounded(px(6.))
                    .bg(if is_active {
                        palette.accent_soft
                    } else {
                        gpui_kit::transparent_black()
                    })
                    .text_size(px(11.))
                    .font_medium()
                    .text_color(if is_active {
                        palette.accent_text
                    } else {
                        palette.text_muted
                    })
                    .cursor_pointer()
                    .hover(move |style| {
                        if is_active {
                            style
                        } else {
                            style.bg(palette.hover_bg).text_color(palette.text)
                        }
                    })
                    .role(Role::Button)
                    .aria_label(sort_target_aria(sort, column))
                    .aria_selected(is_active)
                    .tooltip(move |window, cx| {
                        gpui_kit::component::tooltip::Tooltip::new(tooltip.clone())
                            .build(window, cx)
                    })
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.store.update(cx, |store, cx| {
                            store.dispatch(Command::SortBy { pane, column }, cx);
                        });
                    }))
                    .child(label),
            );
        }
        row.into_any_element()
    }

    /// Compact `40px` per-pane card header used in ArcMD Split-Card Dual Pane.
    pub(crate) fn render_pane_card_header(
        &self,
        header_entity: Entity<WorkspaceHeaderView>,
        pane: PaneId,
        is_active: bool,
        cx: &App,
    ) -> AnyElement {
        let palette = Palette::current(cx);
        let state = self.store.read(cx).state();
        let pane_state = state.pane(pane);
        let can_back = pane_state.can_go_back();
        let can_forward = pane_state.can_go_forward();
        let filter_open = state.folder_filter_open() && is_active;
        let has_filter = !pane_state.filter().is_empty();
        let inspector_open = state.inspector_open();
        let is_spinning = self
            .refresh_spin_until
            .is_some_and(|until| Instant::now() < until);
        let copy_possible = is_active && state.copy_selection().is_ok();
        let reduce_motion = effective_reduce_motion(self.motion_pref, cx.reduce_motion());

        let store_back = self.store.clone();
        let store_forward = self.store.clone();
        let store_activate = self.store.clone();
        let store_exit_dual = self.store.clone();
        let store_inspector = self.store.clone();
        let on_copy = self.on_copy_to_other.clone();
        let header_for_esc = header_entity.clone();
        let header_for_refresh = header_entity;

        let role_label = if pane == PaneId::Primary {
            "源"
        } else {
            "目标"
        };
        let id_prefix = format!("pane-hdr-{}", pane.key());

        h_flex()
            .id(SharedString::from(format!("{id_prefix}-bar")))
            .map(|bar| self.drag.attach(bar))
            .w_full()
            .h(px(PANE_HEADER_HEIGHT))
            .px_3()
            .gap_2()
            .items_center()
            .border_b_1()
            .border_color(palette.border)
            .on_mouse_down(MouseButton::Left, move |_, _, cx| {
                if !is_active {
                    store_activate.update(cx, |s, cx| {
                        s.dispatch(Command::SetActivePane(pane), cx);
                    });
                }
            })
            .child(
                div()
                    .px_1p5()
                    .py_0p5()
                    .rounded(px(5.))
                    .bg(if is_active {
                        palette.accent_soft
                    } else {
                        palette.elevated_bg
                    })
                    .text_xs()
                    .font_medium()
                    .text_color(if is_active {
                        palette.accent_text
                    } else {
                        palette.text_muted
                    })
                    .flex_shrink_0()
                    .child(role_label),
            )
            .child(
                Button::new(SharedString::from(format!("{id_prefix}-back")))
                    .ghost()
                    .xsmall()
                    .icon(IconName::ChevronLeft)
                    .disabled(!can_back)
                    .tooltip("后退")
                    .accessibility_label("后退")
                    .on_click(move |_, _, cx| {
                        store_back.update(cx, |s, cx| {
                            s.dispatch(Command::GoBack { pane }, cx);
                        });
                    }),
            )
            .child(
                Button::new(SharedString::from(format!("{id_prefix}-fwd")))
                    .ghost()
                    .xsmall()
                    .icon(IconName::ChevronRight)
                    .disabled(!can_forward)
                    .tooltip("前进")
                    .accessibility_label("前进")
                    .on_click(move |_, _, cx| {
                        store_forward.update(cx, |s, cx| {
                            s.dispatch(Command::GoForward { pane }, cx);
                        });
                    }),
            )
            .child(self.render_breadcrumbs(&id_prefix, pane, 4, &palette, cx, reduce_motion))
            .when(filter_open || has_filter, |this| {
                this.child(
                    div()
                        .w(px(150.))
                        .flex_shrink_0()
                        .on_key_down(move |ev: &KeyDownEvent, window, cx| {
                            if ev.keystroke.key == "escape" {
                                header_for_esc.update(cx, |hdr, cx| {
                                    hdr.close_and_clear_filter(pane, window, cx);
                                });
                            }
                        })
                        .child(
                            Input::new(&self.filters[pane.index()])
                                .xsmall()
                                .cleanable(true)
                                .prefix(
                                    Icon::new(IconName::Search)
                                        .xsmall()
                                        .text_color(palette.text_muted),
                                ),
                        ),
                )
            })
            .child(Self::render_refresh_button(
                if pane == PaneId::Primary {
                    "pane-hdr-primary-refresh"
                } else {
                    "pane-hdr-secondary-refresh"
                },
                is_spinning,
                reduce_motion,
                move |_, _, cx| {
                    header_for_refresh.update(cx, |hdr, cx| {
                        hdr.trigger_refresh(pane, cx);
                    });
                },
            ))
            .when(is_active, |this| {
                this.child(
                    Button::new("pane-hdr-copy-to-other")
                        .primary()
                        .xsmall()
                        .icon(IconName::ArrowRight)
                        .label("复制到对侧")
                        .disabled(!copy_possible)
                        .tooltip("复制选中项目到对侧面板 (F5)")
                        .on_click(move |_, window, cx| {
                            if let Some(handler) = &on_copy {
                                handler(window, cx);
                            }
                        }),
                )
                .child(
                    Button::new("pane-hdr-exit-dual")
                        .ghost()
                        .xsmall()
                        .icon(IconName::Columns2)
                        .tooltip("退出双栏模式")
                        .accessibility_label("退出双栏模式")
                        .on_click(move |_, _, cx| {
                            store_exit_dual.update(cx, |s, cx| {
                                s.dispatch(Command::SetPaneLayout(PaneLayout::Single), cx);
                            });
                        }),
                )
                .child(
                    Button::new("pane-hdr-inspector")
                        .ghost()
                        .xsmall()
                        .icon(IconName::PanelRightOpen)
                        .selected(inspector_open)
                        .tooltip("切换详情检查器 (⌘I)")
                        .accessibility_label("切换详情检查器")
                        .on_click(move |_, _, cx| {
                            store_inspector.update(cx, |s, cx| {
                                s.dispatch(Command::ToggleInspector, cx);
                            });
                        }),
                )
            })
            .into_any_element()
    }

    pub(super) fn render_browse_navigation(
        &self,
        active_pane: PaneId,
        can_back: bool,
        can_forward: bool,
        palette: &Palette,
        cx: &App,
        reduce_motion: bool,
    ) -> Div {
        let store_back = self.store.clone();
        let store_forward = self.store.clone();

        h_flex()
            .flex_1()
            .min_w_0()
            .items_center()
            .gap_1p5()
            .child(
                Button::new("hdr-back")
                    .ghost()
                    .small()
                    .icon(IconName::ChevronLeft)
                    .disabled(!can_back)
                    .tooltip("后退")
                    .accessibility_label("后退")
                    .on_click(move |_, _, cx| {
                        store_back.update(cx, |s, cx| {
                            s.dispatch(Command::GoBack { pane: active_pane }, cx);
                        });
                    }),
            )
            .child(
                Button::new("hdr-forward")
                    .ghost()
                    .small()
                    .icon(IconName::ChevronRight)
                    .disabled(!can_forward)
                    .tooltip("前进")
                    .accessibility_label("前进")
                    .on_click(move |_, _, cx| {
                        store_forward.update(cx, |s, cx| {
                            s.dispatch(Command::GoForward { pane: active_pane }, cx);
                        });
                    }),
            )
            .child(self.render_breadcrumbs("hdr", active_pane, 5, palette, cx, reduce_motion))
    }

    pub(super) fn render_home_controls(&self, mut bar: Stateful<Div>) -> Stateful<Div> {
        let store_home_refresh = self.store.clone();
        let store_home_add = self.store.clone();

        bar = bar.child(
            Button::new("hdr-home-refresh")
                .ghost()
                .small()
                .icon(IconName::RefreshCw)
                .tooltip("刷新容量与连接")
                .accessibility_label("刷新容量与连接")
                .on_click(move |_, _, cx| {
                    store_home_refresh.update(cx, |s, cx| {
                        s.dispatch(Command::Probe, cx);
                        s.dispatch(Command::ProbeAllRemotes, cx);
                        s.dispatch(
                            Command::RefreshQuotas {
                                only_unprobed: false,
                            },
                            cx,
                        );
                    });
                }),
        );
        bar.child(
            Button::new("hdr-home-add-cloud")
                .primary()
                .small()
                .icon(IconName::Settings2)
                .label("云盘管理")
                .on_click(move |_, _, cx| {
                    store_home_add.update(cx, |s, cx| {
                        s.dispatch(Command::SetWorkspaceView(WorkspaceView::AddCloud), cx);
                    });
                }),
        )
    }

    pub(super) fn render_browse_controls(
        &self,
        mut bar: Stateful<Div>,
        palette: &Palette,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let state = self.store.read(cx).state();
        let active_pane = state.active_pane();
        let pane_state = state.pane(active_pane);
        let layout = state.pane_layout();
        let can_compare = layout == PaneLayout::TwoPane
            && state.pane(PaneId::Primary).location().is_some()
            && state.pane(PaneId::Secondary).location().is_some();
        // Same gate the sheet itself uses: two panes, one *file* selected on
        // each side. Names need not match.
        let can_compare_files = state.file_compare_pair().is_some();
        let view_mode = state.browse_view_mode();
        let sort = pane_state.sort();
        let inspector_open = state.inspector_open();
        let filter_open = state.folder_filter_open() || !pane_state.filter().is_empty();
        let export_rows = pane_state.location().map_or_else(Vec::new, |parent| {
            rows_from_entries(
                parent,
                (0..pane_state.rows_count()).filter_map(|index| pane_state.visible_row(index)),
            )
        });
        let is_spinning = self
            .refresh_spin_until
            .is_some_and(|until| Instant::now() < until);
        let reduce_motion = effective_reduce_motion(self.motion_pref, cx.reduce_motion());
        let header_for_refresh = cx.entity();

        let store_layout = self.store.clone();
        let store_inspector = self.store.clone();
        let on_compare_folders = self.on_compare_folders.clone();
        let on_compare_files = self.on_compare_files.clone();

        // Built before the remaining controls because it needs `&mut Context`
        // for its click listeners; the store borrow above is finished by now.
        let doc_chips = doc_chips_supported(view_mode)
            .then(|| self.render_doc_chips("hdr", active_pane, palette, cx));

        bar = bar.when(filter_open, |this| {
            this.child(
                div()
                    .w(px(190.))
                    .flex_shrink_0()
                    .on_key_down(cx.listener(move |this, ev: &KeyDownEvent, window, cx| {
                        if ev.keystroke.key == "escape" {
                            this.close_and_clear_filter(active_pane, window, cx);
                        }
                    }))
                    .child(
                        Input::new(&self.filters[active_pane.index()])
                            .small()
                            .cleanable(true)
                            .prefix(
                                Icon::new(IconName::Search)
                                    .xsmall()
                                    .text_color(palette.text_muted),
                            ),
                    ),
            )
        });
        bar = bar.when(!filter_open, |this| {
            this.child(
                Button::new("hdr-filter-open")
                    .ghost()
                    .small()
                    .icon(IconName::Search)
                    .tooltip("过滤当前文件夹 (⌘F)")
                    .accessibility_label("过滤当前文件夹")
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.focus_filter(active_pane, window, cx);
                    })),
            )
        });
        bar = bar.when_some(doc_chips, |this, chips| this.child(chips));
        bar = bar.child(Self::render_refresh_button(
            "hdr-refresh",
            is_spinning,
            reduce_motion,
            move |_, _, cx| {
                header_for_refresh.update(cx, |hdr, cx| {
                    hdr.trigger_refresh(active_pane, cx);
                });
            },
        ));
        bar = bar.child(self.render_sort_targets("hdr", active_pane, sort, palette, cx));
        bar.child(
            h_flex()
                .id("hdr-view-mode-switcher")
                .items_center()
                .gap_0p5()
                .p_0p5()
                .rounded(px(8.))
                .border_1()
                .border_color(palette.border)
                .bg(palette.hover_bg)
                .children(BrowseViewMode::ALL.into_iter().map(|mode| {
                    let icon = match mode {
                        BrowseViewMode::List => IconName::LayoutList,
                        BrowseViewMode::CompactGrid => IconName::Grid3x3,
                        BrowseViewMode::LargeGrid => IconName::LayoutGrid,
                        BrowseViewMode::MillerColumns => IconName::Columns3,
                        BrowseViewMode::Gallery => IconName::GalleryThumbnails,
                    };
                    let store_mode = self.store.clone();
                    Button::new(("hdr-view-mode", mode as usize))
                        .ghost()
                        .xsmall()
                        .icon(icon)
                        .selected(view_mode == mode)
                        .tooltip(mode.label())
                        .accessibility_label(mode.label())
                        .on_click(move |_, _, cx| {
                            store_mode.update(cx, |s, cx| {
                                s.dispatch(Command::SetBrowseViewMode(mode), cx);
                            });
                        })
                })),
        )
        .child(
            Button::new("hdr-toggle-dual-pane")
                .ghost()
                .small()
                .icon(IconName::Columns2)
                .selected(layout == PaneLayout::TwoPane)
                .tooltip("切换双栏模式")
                .accessibility_label("切换双栏模式")
                .on_click(move |_, _, cx| {
                    store_layout.update(cx, |s, cx| {
                        s.dispatch(Command::SetPaneLayout(layout.toggled()), cx);
                    });
                }),
        )
        .when(layout == PaneLayout::TwoPane, |this| {
            this.when_some(on_compare_folders, |this, handler| {
                this.child(
                    Button::new("hdr-compare-folders")
                        .ghost()
                        .small()
                        .icon(IconName::Columns2)
                        .label("对比两栏")
                        .disabled(!can_compare)
                        .tooltip("只读对比两侧当前目录；复制仍需审批")
                        .accessibility_label("对比两栏目录")
                        .on_click(move |_, window, cx| handler(window, cx)),
                )
            })
            .when_some(on_compare_files, |this, handler| {
                this.child(
                    Button::new("hdr-compare-files")
                        .ghost()
                        .small()
                        .icon(IconName::Columns2)
                        .label("对比所选两文件")
                        .disabled(!can_compare_files)
                        .tooltip(if can_compare_files {
                            "只读并排对比左右两栏各选中的 1 个文件（文件名不必相同）"
                        } else {
                            "在左右两栏各选中 1 个文件（不能是文件夹）后可用"
                        })
                        .accessibility_label("对比所选两文件")
                        .on_click(move |_, window, cx| handler(window, cx)),
                )
            })
        })
        .child({
            let store = self.store.clone();
            let rows = export_rows;
            Button::new("hdr-export-list")
                .ghost()
                .small()
                .icon(IconName::Download)
                .label("导出清单")
                .accessibility_label("导出当前目录清单")
                .dropdown_menu(move |menu, _, _| {
                    let mut menu = menu;
                    for (format, save) in [
                        (ExportFormat::Csv, false),
                        (ExportFormat::Csv, true),
                        (ExportFormat::Markdown, false),
                        (ExportFormat::Markdown, true),
                    ] {
                        let store = store.clone();
                        let rows = rows.clone();
                        let label =
                            format!("{} {}", if save { "保存" } else { "复制" }, format.label());
                        menu = menu.item(PopupMenuItem::new(label).on_click(move |_, _, cx| {
                            store.update(cx, |store, cx| {
                                store.dispatch(
                                    Command::ExportListing {
                                        rows: rows.clone(),
                                        format,
                                        save,
                                    },
                                    cx,
                                );
                            });
                        }));
                    }
                    menu
                })
        })
        .child(
            Button::new("hdr-toggle-inspector")
                .ghost()
                .small()
                .icon(IconName::PanelRightOpen)
                .selected(inspector_open)
                .tooltip("切换详情检查器 (⌘I)")
                .accessibility_label("切换详情检查器")
                .on_click(move |_, _, cx| {
                    store_inspector.update(cx, |s, cx| {
                        s.dispatch(Command::ToggleInspector, cx);
                    });
                }),
        )
    }
}
