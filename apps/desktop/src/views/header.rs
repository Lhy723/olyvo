//! Unified 44px workspace top bar and 40px ArcMD per-pane card headers.
//!
//! Renders inside the floating workspace card: macOS traffic-light clearance
//! (when the sidebar is collapsed), back/forward history, clickable breadcrumbs
//! with cached sibling-directory quick-switch popovers, collapsible `⌘F` folder
//! filter pill, one-click kind filter chips
//! ([`DocFilter`]), bounded-spin `⌘R` refresh button, single/dual-pane switcher,
//! and `⌘I` inspector toggle.

use crate::infra::settings::{BrowseViewMode, MotionPreference};
use crate::motion::{
    arc_ease_out, effective_duration_ms, effective_reduce_motion, overlay_duration,
};
use crate::session::{Command, PaneId, PaneLayout, SidebarRemote, WorkspaceView};
use crate::store::{SessionStore, StoreEvent};
use crate::theme::{Palette, TOOLBAR_HEIGHT};
use crate::views::format::kind_icon_and_label;
use crate::views::window_drag::WindowDragHandle;
use gpui_kit::assets::IconName;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::{
    Disableable as _, Icon, Selectable as _, Sizable as _, StyledExt as _, h_flex, v_flex,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use olyvo_domain::{CloudEntry, CloudPath};
use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::{Duration, Instant};

const PANE_HEADER_HEIGHT: f32 = 40.0;
const REFRESH_SPIN_MS: u64 = 480;
/// A breadcrumb menu is a shortcut, not a second directory browser. Bounding
/// it keeps a 50k-row cached directory from mounting tens of thousands of
/// focusable rows; the footer discloses the omitted count.
const MAX_BREADCRUMB_MENU_PATHS: usize = 100;

pub(crate) type CopyToOtherHandler = Rc<dyn Fn(&mut Window, &mut App)>;
pub(crate) type CompareFoldersHandler = Rc<dyn Fn(&mut Window, &mut App)>;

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

/// Resolves the friendly label for one breadcrumb segment: root shows the
/// sidebar remote's display name if known; child folders show their basename.
pub(crate) fn breadcrumb_label(path: &CloudPath, remotes: &[SidebarRemote]) -> SharedString {
    if path.is_root() {
        let remote_key = path.remote();
        if let Some(found) = remotes.iter().find(|r| r.raw_name == remote_key) {
            return SharedString::from(found.display_name.clone());
        }
        return SharedString::from(remote_key.to_owned());
    }
    let name = path
        .relative_path()
        .rsplit('/')
        .next()
        .unwrap_or(path.relative_path());
    SharedString::from(name.to_owned())
}

/// Returns breadcrumb segments capped for narrow cards (`root`, `…`, last two)
/// when depth exceeds `max_segments`, preserving full clickable paths.
pub(crate) fn compact_segments(path: &CloudPath, max_segments: usize) -> Vec<(bool, CloudPath)> {
    let segs = path.segments();
    if segs.len() <= max_segments || max_segments < 3 {
        return segs.into_iter().map(|p| (false, p)).collect();
    }
    let mut out = Vec::with_capacity(max_segments);
    out.push((false, segs[0].clone()));
    // Middle ellipsis jumps back to the parent of the first kept tail segment.
    let tail_start = segs.len() - (max_segments - 2);
    out.push((true, segs[tail_start - 1].clone()));
    for seg in &segs[tail_start..] {
        out.push((false, seg.clone()));
    }
    out
}

/// The ancestor whose quick-switch popover is open. `current` is the branch
/// the active breadcrumb path is on, so the menu can mark it without guessing
/// from display text.
#[derive(Debug, Clone, PartialEq, Eq)]
struct BreadcrumbMenuTarget {
    pane: PaneId,
    ancestor: CloudPath,
    current: CloudPath,
}

/// Projects a cached parent listing to safe direct-child paths in listing
/// order. Files and malformed names never become navigation targets.
fn cached_sibling_paths(parent: &CloudPath, entries: &[CloudEntry]) -> Vec<CloudPath> {
    entries
        .iter()
        .filter(|entry| entry.is_dir)
        .filter_map(|entry| parent.join(&entry.name).ok())
        .collect()
}

/// Keeps the popover bounded while reporting how many real cached choices were
/// omitted. The caller renders `total` separately from the returned prefix.
fn bounded_menu_paths(paths: Vec<CloudPath>) -> (Vec<CloudPath>, usize) {
    let total = paths.len();
    let shown = total.min(MAX_BREADCRUMB_MENU_PATHS);
    (paths.into_iter().take(shown).collect(), total)
}

/// Closes only the popover that requested it. This identity guard matters when
/// one trigger opens a different popover during the same outside-click pass.
fn close_breadcrumb_menu(
    target: &BreadcrumbMenuTarget,
    menu: &Rc<RefCell<Option<BreadcrumbMenuTarget>>>,
    cx: &mut App,
) {
    let close = {
        let mut slot = menu.borrow_mut();
        if slot.as_ref() == Some(target) {
            slot.take();
            true
        } else {
            false
        }
    };
    if close {
        cx.refresh_windows();
    }
}

pub(crate) struct WorkspaceHeaderView {
    store: Entity<SessionStore>,
    drag: WindowDragHandle,
    filters: [Entity<InputState>; 2],
    filter_values: [String; 2],
    refresh_spin_until: Option<Instant>,
    motion_pref: MotionPreference,
    on_copy_to_other: Option<CopyToOtherHandler>,
    on_compare_folders: Option<CompareFoldersHandler>,
    /// Shared by the single-pane renderer and both dual-pane card headers.
    /// Interior mutability keeps those render paths on one implementation
    /// without routing every click back through this entity.
    breadcrumb_menu: Rc<RefCell<Option<BreadcrumbMenuTarget>>>,
    _subscriptions: Vec<Subscription>,
}

impl WorkspaceHeaderView {
    pub(crate) fn new(
        store: Entity<SessionStore>,
        on_copy_to_other: Option<CopyToOtherHandler>,
        on_compare_folders: Option<CompareFoldersHandler>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let primary_filter = cx.new(|cx| InputState::new(window, cx).placeholder("过滤当前文件夹"));
        let secondary_filter =
            cx.new(|cx| InputState::new(window, cx).placeholder("过滤目标文件夹"));

        let mut subscriptions = vec![cx.subscribe_in(
            &store,
            window,
            |this, store, _event: &StoreEvent, window, cx| {
                this.sync_filters_from_store(window, cx);
                let state = store.read(cx).state();
                let stale = this
                    .breadcrumb_menu
                    .borrow()
                    .as_ref()
                    .is_some_and(|target| {
                        state.workspace_view() != WorkspaceView::Browse
                            || state.pane(target.pane).location().is_none_or(|location| {
                                !location.segments().contains(&target.ancestor)
                            })
                    });
                if stale {
                    this.breadcrumb_menu.borrow_mut().take();
                }
                cx.notify();
            },
        )];

        for (pane, filter) in [
            (PaneId::Primary, &primary_filter),
            (PaneId::Secondary, &secondary_filter),
        ] {
            subscriptions.push(cx.subscribe_in(
                filter,
                window,
                move |this, input, event: &InputEvent, window, cx| {
                    if matches!(event, InputEvent::Change) {
                        let value = input.read(cx).value().to_string();
                        if value != this.filter_values[pane.index()] {
                            this.filter_values[pane.index()] = value.clone();
                            this.store.update(cx, |s, cx| {
                                s.dispatch(
                                    Command::SetFilter {
                                        pane,
                                        filter: value,
                                    },
                                    cx,
                                );
                            });
                        }
                    } else if matches!(event, InputEvent::PressEnter { .. }) {
                        // Keep focus cleanly in the workspace on Enter.
                        let _ = window;
                    }
                },
            ));
        }

        Self {
            store,
            drag: WindowDragHandle::new(),
            filters: [primary_filter, secondary_filter],
            filter_values: [String::new(), String::new()],
            refresh_spin_until: None,
            motion_pref: MotionPreference::System,
            on_copy_to_other,
            on_compare_folders,
            breadcrumb_menu: Rc::new(RefCell::new(None)),
            _subscriptions: subscriptions,
        }
    }

    pub(crate) fn set_motion_pref(&mut self, pref: MotionPreference, cx: &mut Context<Self>) {
        self.motion_pref = pref;
        cx.notify();
    }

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

    fn sync_filters_from_store(&mut self, window: &mut Window, cx: &mut Context<Self>) {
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

    /// Cached sibling-directory popover shared by the unified header and both
    /// ArcMD pane cards. Root switches among already-loaded sidebar remotes;
    /// every deeper segment reads only `DirListingCache` through the store.
    fn render_breadcrumb_menu(
        &self,
        id_prefix: &str,
        target: &BreadcrumbMenuTarget,
        palette: &Palette,
        cx: &App,
        reduce_motion: bool,
    ) -> AnyElement {
        let state = self.store.read(cx).state();
        let remotes = state.sidebar_remotes();
        let is_root = target.ancestor.is_root();
        let (paths, empty_message) = if is_root {
            (
                remotes
                    .iter()
                    .filter_map(|remote| CloudPath::root(&remote.raw_name).ok())
                    .collect::<Vec<_>>(),
                "暂无可切换的网盘",
            )
        } else if let Some(entries) = self
            .store
            .read(cx)
            .cached_directory(&target.ancestor.parent())
        {
            (
                cached_sibling_paths(&target.ancestor.parent(), &entries),
                "此目录没有子文件夹",
            )
        } else {
            (Vec::new(), "此目录暂无缓存，请先打开该目录后再快切")
        };
        let (shown_paths, total_paths) = bounded_menu_paths(paths);
        let shown_count = shown_paths.len();
        let current = target.current.clone();
        let title = if is_root {
            "切换网盘"
        } else {
            "切换同级目录"
        };

        let esc_state = self.breadcrumb_menu.clone();
        let esc_target = target.clone();
        let mut menu = v_flex()
            .id(SharedString::from(format!(
                "{id_prefix}-crumb-menu-{}-{}",
                target.pane.key(),
                target.ancestor
            )))
            .w(px(280.))
            .max_h(px(336.))
            .p_1()
            .gap_1()
            .rounded(px(10.))
            .bg(palette.elevated_bg)
            .border_1()
            .border_color(palette.border_strong)
            .shadow_md()
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_key_down(move |event: &KeyDownEvent, _window, cx| {
                if event.keystroke.key == "escape" {
                    close_breadcrumb_menu(&esc_target, &esc_state, cx);
                    cx.stop_propagation();
                }
            })
            .child(
                v_flex()
                    .w_full()
                    .px_1()
                    .pt_0p5()
                    .gap_0p5()
                    .child(
                        div()
                            .text_xs()
                            .font_semibold()
                            .text_color(palette.text)
                            .child(title),
                    )
                    .child(
                        div()
                            .text_xs()
                            .text_color(palette.text_muted)
                            .truncate()
                            .child(if is_root {
                                "来自当前账号列表".to_owned()
                            } else {
                                format!(
                                    "来自缓存：{}",
                                    breadcrumb_label(&target.ancestor, &remotes)
                                )
                            }),
                    ),
            );

        if shown_paths.is_empty() {
            menu = menu.child(
                div()
                    .w_full()
                    .px_2()
                    .py_3()
                    .text_xs()
                    .text_color(palette.text_muted)
                    .child(empty_message),
            );
        } else {
            let mut rows = v_flex()
                .id(SharedString::from(format!(
                    "{id_prefix}-crumb-menu-rows-{}-{}",
                    target.pane.key(),
                    target.ancestor
                )))
                .w_full()
                .max_h(px(252.))
                .gap_0p5()
                .overflow_y_scroll();
            for path in shown_paths {
                let is_current = path == current;
                let label = breadcrumb_label(&path, &remotes);
                let accessibility_label = if is_current {
                    format!("当前目录：{label}")
                } else {
                    format!("切换到目录：{label}")
                };
                let store = self.store.clone();
                let pane = target.pane;
                let menu_state = self.breadcrumb_menu.clone();
                let destination = path.clone();
                let current = current.clone();
                rows = rows.child(
                    Button::new(SharedString::from(format!(
                        "{id_prefix}-crumb-menu-item-{}-{}",
                        pane.key(),
                        path
                    )))
                    .ghost()
                    .xsmall()
                    .w_full()
                    .icon(if is_current {
                        IconName::Check
                    } else {
                        IconName::Folder
                    })
                    .label(label)
                    .selected(is_current)
                    .accessibility_label(accessibility_label)
                    .on_click(move |_, _, cx| {
                        menu_state.borrow_mut().take();
                        if destination != current {
                            store.update(cx, |store, cx| {
                                store.dispatch(
                                    Command::Navigate {
                                        pane,
                                        path: destination.clone(),
                                    },
                                    cx,
                                );
                            });
                        }
                        cx.refresh_windows();
                    }),
                );
            }
            menu = menu.child(rows);
        }

        if total_paths > shown_count {
            menu = menu.child(
                div()
                    .w_full()
                    .px_1()
                    .pb_0p5()
                    .text_xs()
                    .text_color(palette.text_muted)
                    .child(format!(
                        "仅显示前 {} 个，另有 {} 个未显示",
                        shown_count,
                        total_paths - shown_count
                    )),
            );
        }

        let duration = overlay_duration(reduce_motion);
        let easing = arc_ease_out();
        let menu: AnyElement = if duration > Duration::ZERO {
            menu.with_animation(
                SharedString::from(format!(
                    "{id_prefix}-crumb-menu-appear-{}-{}",
                    target.pane.key(),
                    target.ancestor
                )),
                Animation::new(duration).with_easing(move |progress| easing.sample(progress)),
                |element, delta| {
                    let phase = delta.clamp(0.0, 1.0);
                    element.opacity(phase).mt(px((1.0 - phase) * -4.0))
                },
            )
            .into_any_element()
        } else {
            menu.into_any_element()
        };

        deferred(
            anchored()
                .anchor(Anchor::TopLeft)
                .offset(point(px(0.), px(26.)))
                .snap_to_window_with_margin(px(8.))
                .child(menu),
        )
        .with_priority(30)
        .into_any_element()
    }

    fn render_breadcrumbs(
        &self,
        id_prefix: &str,
        pane: PaneId,
        max_segments: usize,
        palette: &Palette,
        cx: &App,
        reduce_motion: bool,
    ) -> Div {
        let state = self.store.read(cx).state();
        let remotes = state.sidebar_remotes();
        let pane_state = state.pane(pane);
        let mut bar = h_flex()
            .min_w_0()
            .flex_1()
            .items_center()
            .gap_1()
            .overflow_hidden();

        let Some(location) = pane_state.location() else {
            return bar.child(
                div()
                    .text_sm()
                    .font_medium()
                    .text_color(palette.text_muted)
                    .truncate()
                    .child(pane_state.status().to_owned()),
            );
        };

        let segments = compact_segments(location, max_segments);
        let total = segments.len();
        for (ix, (is_ellipsis, seg)) in segments.into_iter().enumerate() {
            if ix > 0 {
                bar = bar.child(
                    div()
                        .text_xs()
                        .text_color(palette.text_subtle)
                        .flex_shrink_0()
                        .child("/"),
                );
            }
            let is_last = ix + 1 == total;
            let label: SharedString = if is_ellipsis {
                SharedString::from("…")
            } else {
                breadcrumb_label(&seg, &remotes)
            };
            let store = self.store.clone();
            let path = seg.clone();
            let menu_state = self.breadcrumb_menu.clone();
            let mut crumb = h_flex()
                .id(SharedString::from(format!("{id_prefix}-crumb-{ix}-{seg}")))
                .items_center()
                .gap_0p5()
                .flex_shrink_0()
                .child(
                    div()
                        .id(SharedString::from(format!(
                            "{id_prefix}-crumb-label-{ix}-{seg}"
                        )))
                        .px_1p5()
                        .py_0p5()
                        .rounded(px(6.))
                        .max_w(px(160.))
                        .overflow_hidden()
                        .cursor_pointer()
                        .hover(|s| s.bg(palette.hover_bg))
                        .on_mouse_down(MouseButton::Left, |_, window, _| window.prevent_default())
                        .on_click(move |_, _, cx| {
                            menu_state.borrow_mut().take();
                            let target = path.clone();
                            store.update(cx, |s, cx| {
                                s.dispatch(Command::Navigate { pane, path: target }, cx);
                            });
                        })
                        .child(
                            div()
                                .text_sm()
                                .when(is_last, |d| d.font_semibold().text_color(palette.text))
                                .when(!is_last, |d| d.font_normal().text_color(palette.text_muted))
                                .truncate()
                                .child(label.clone()),
                        ),
                );

            // The text keeps its direct-navigation behavior; this separate
            // chevron is the quick-switch trigger, so a click never has to
            // guess whether the user meant "go here" or "show siblings".
            if !is_last {
                let menu_target = BreadcrumbMenuTarget {
                    pane,
                    ancestor: seg.clone(),
                    current: seg.clone(),
                };
                let is_open = self.breadcrumb_menu.borrow().as_ref() == Some(&menu_target);
                let trigger_state = self.breadcrumb_menu.clone();
                let toggle_target = menu_target.clone();
                let esc_state = self.breadcrumb_menu.clone();
                let esc_target = menu_target.clone();
                let trigger_label = if is_ellipsis {
                    "显示省略路径的同级目录".to_owned()
                } else {
                    format!("切换同级目录：{label}")
                };
                crumb = crumb.child(
                    div()
                        .id(SharedString::from(format!("{id_prefix}-crumb-switch-{ix}")))
                        .relative()
                        .on_mouse_down(MouseButton::Left, |_, window, _| window.prevent_default())
                        .on_key_down(move |event: &KeyDownEvent, _window, cx| {
                            if event.keystroke.key == "escape" {
                                close_breadcrumb_menu(&esc_target, &esc_state, cx);
                                cx.stop_propagation();
                            }
                        })
                        .child(
                            Button::new(SharedString::from(format!(
                                "{id_prefix}-crumb-switch-button-{ix}"
                            )))
                            .ghost()
                            .xsmall()
                            .icon(IconName::ChevronDown)
                            .selected(is_open)
                            .open(is_open)
                            .tooltip(trigger_label.clone())
                            .accessibility_label(trigger_label)
                            .on_click(move |_, _, cx| {
                                {
                                    let mut slot = trigger_state.borrow_mut();
                                    if slot.as_ref() == Some(&toggle_target) {
                                        slot.take();
                                    } else {
                                        slot.replace(toggle_target.clone());
                                    }
                                }
                                cx.refresh_windows();
                            }),
                        )
                        .when(is_open, |this| {
                            let close_state = self.breadcrumb_menu.clone();
                            let close_target = menu_target.clone();
                            this.on_mouse_down_out(move |_, _, cx| {
                                close_breadcrumb_menu(&close_target, &close_state, cx);
                            })
                            .child(self.render_breadcrumb_menu(
                                id_prefix,
                                &menu_target,
                                palette,
                                cx,
                                reduce_motion,
                            ))
                        }),
                );
            }
            bar = bar.child(crumb);
        }
        bar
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
}

impl Render for WorkspaceHeaderView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let palette = Palette::current(cx);
        let state = self.store.read(cx).state();
        let workspace_view = state.workspace_view();
        let welcome = state.should_show_welcome() && workspace_view == WorkspaceView::Browse;
        let active_pane = state.active_pane();
        let pane_state = state.pane(active_pane);
        let can_back = pane_state.can_go_back();
        let can_forward = pane_state.can_go_forward();
        let layout = state.pane_layout();
        let can_compare = layout == PaneLayout::TwoPane
            && state.pane(PaneId::Primary).location().is_some()
            && state.pane(PaneId::Secondary).location().is_some();
        let view_mode = state.browse_view_mode();
        let inspector_open = state.inspector_open();
        let filter_open = state.folder_filter_open() || !pane_state.filter().is_empty();
        let is_spinning = self
            .refresh_spin_until
            .is_some_and(|until| Instant::now() < until);
        let reduce_motion = effective_reduce_motion(self.motion_pref, cx.reduce_motion());
        let header_for_refresh = cx.entity();

        let store_back = self.store.clone();
        let store_forward = self.store.clone();
        let store_layout = self.store.clone();
        let store_inspector = self.store.clone();
        let store_home_refresh = self.store.clone();
        let store_home_add = self.store.clone();
        let on_compare_folders = self.on_compare_folders.clone();

        let left_area: AnyElement = if welcome {
            div()
                .text_sm()
                .font_semibold()
                .text_color(palette.text)
                .child("欢迎使用 Olyvo")
                .into_any_element()
        } else {
            match workspace_view {
                WorkspaceView::Browse => h_flex()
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
                    .child(self.render_breadcrumbs(
                        "hdr",
                        active_pane,
                        5,
                        &palette,
                        cx,
                        reduce_motion,
                    ))
                    .into_any_element(),
                WorkspaceView::Recent => h_flex()
                    .items_center()
                    .gap_2()
                    .child(
                        Icon::new(IconName::Clock)
                            .small()
                            .text_color(palette.text_muted),
                    )
                    .child(
                        div()
                            .text_sm()
                            .font_semibold()
                            .text_color(palette.text)
                            .child("最近文件"),
                    )
                    .into_any_element(),
                WorkspaceView::Home | WorkspaceView::AddCloud | WorkspaceView::Settings => h_flex()
                    .items_center()
                    .gap_2()
                    .child(
                        Icon::new(match workspace_view {
                            WorkspaceView::Home => IconName::LayoutDashboard,
                            WorkspaceView::AddCloud => IconName::Plus,
                            WorkspaceView::Settings => IconName::Settings,
                            _ => IconName::Info,
                        })
                        .small()
                        .text_color(palette.text_muted),
                    )
                    .child(
                        div()
                            .text_sm()
                            .font_semibold()
                            .text_color(palette.text)
                            .child(match workspace_view {
                                WorkspaceView::Home => "首页概览",
                                WorkspaceView::AddCloud => "添加与管理云盘",
                                WorkspaceView::Settings => "应用设置",
                                _ => "",
                            }),
                    )
                    .into_any_element(),
                WorkspaceView::Transfers => h_flex()
                    .items_center()
                    .gap_2()
                    .child(
                        Icon::new(IconName::ListChecks)
                            .small()
                            .text_color(palette.text_muted),
                    )
                    .child(
                        div()
                            .text_sm()
                            .font_semibold()
                            .text_color(palette.text)
                            .child("传输历史"),
                    )
                    .into_any_element(),
            }
        };

        // Built before the bar because it needs `&mut Context` for its click
        // listeners; the store borrow above is finished by now.
        let doc_chips =
            (!welcome && workspace_view == WorkspaceView::Browse && doc_chips_supported(view_mode))
                .then(|| self.render_doc_chips("hdr", active_pane, &palette, cx));

        h_flex()
            .id("workspace-header-44px")
            .map(|bar| self.drag.attach(bar))
            .w_full()
            .h(TOOLBAR_HEIGHT)
            .px_3()
            .gap_2()
            .items_center()
            .border_b_1()
            .border_color(palette.border)
            .child(left_area)
            // Draggable spacer occupying spare titlebar width.
            .child(
                div()
                    .id("hdr-drag-spacer")
                    .min_w(px(24.))
                    .flex_1()
                    .h_full()
                    .window_control_area(WindowControlArea::Drag),
            )
            .when(workspace_view == WorkspaceView::Home, |this| {
                this.child(
                    Button::new("hdr-home-refresh")
                        .ghost()
                        .small()
                        .icon(IconName::RefreshCw)
                        .label("刷新容量与连接")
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
                )
                .child(
                    Button::new("hdr-home-add-cloud")
                        .primary()
                        .small()
                        .icon(IconName::Plus)
                        .label("添加网盘")
                        .on_click(move |_, _, cx| {
                            store_home_add.update(cx, |s, cx| {
                                s.dispatch(Command::SetWorkspaceView(WorkspaceView::AddCloud), cx);
                            });
                        }),
                )
            })
            .when(
                !welcome && workspace_view == WorkspaceView::Browse,
                |this| {
                    this.when(filter_open, |this| {
                        this.child(
                            div()
                                .w(px(190.))
                                .flex_shrink_0()
                                .on_key_down(cx.listener(
                                    move |this, ev: &KeyDownEvent, window, cx| {
                                        if ev.keystroke.key == "escape" {
                                            this.close_and_clear_filter(active_pane, window, cx);
                                        }
                                    },
                                ))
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
                    })
                    .when(!filter_open, |this| {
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
                    })
                    .when_some(doc_chips, |this, chips| this.child(chips))
                    .child(Self::render_refresh_button(
                        "hdr-refresh",
                        is_spinning,
                        reduce_motion,
                        move |_, _, cx| {
                            header_for_refresh.update(cx, |hdr, cx| {
                                hdr.trigger_refresh(active_pane, cx);
                            });
                        },
                    ))
                    .child(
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
                },
            )
    }
}

#[cfg(test)]
mod tests {
    use super::{
        DocFilter, LARGE_FILE_BYTES, MAX_BREADCRUMB_MENU_PATHS, bounded_menu_paths,
        breadcrumb_label, cached_sibling_paths, compact_segments, toggled_doc_filter,
    };
    use crate::session::{ProbeStatus, RemoteSource, SidebarRemote};
    use olyvo_domain::CloudEntry;
    use olyvo_domain::CloudPath;

    fn entry(name: &str, is_dir: bool, bytes: Option<u64>) -> CloudEntry {
        CloudEntry {
            name: name.to_owned(),
            is_dir,
            bytes,
            mime_type: None,
            modified_at: None,
        }
    }

    #[test]
    fn each_chip_selects_its_own_kind() {
        let folder = entry("Docs", true, None);
        let image = entry("cat.png", false, Some(1024));
        let video = entry("clip.mp4", false, Some(1024));
        let document = entry("report.pdf", false, Some(1024));
        let big = entry("archive.bin", false, Some(LARGE_FILE_BYTES + 1));
        let small = entry("note.txt", false, Some(16));

        assert!(DocFilter::All.matches(&folder) && DocFilter::All.matches(&image));
        assert!(DocFilter::Folders.matches(&folder) && !DocFilter::Folders.matches(&image));
        assert!(DocFilter::Images.matches(&image) && !DocFilter::Images.matches(&video));
        assert!(DocFilter::Videos.matches(&video) && !DocFilter::Videos.matches(&image));
        assert!(DocFilter::Documents.matches(&document));
        assert!(DocFilter::LargeFiles.matches(&big));
        assert!(!DocFilter::LargeFiles.matches(&small));
        // A directory is never a "large file", however many bytes it reports.
        assert!(!DocFilter::LargeFiles.matches(&entry("big", true, Some(LARGE_FILE_BYTES * 2))));
    }

    #[test]
    fn a_chip_keeps_only_its_rows_and_composes_with_the_keyword() {
        let cat = entry("cat.png", false, Some(10));
        let report = entry("report.pdf", false, Some(20));
        // `None` stands for a row the keyword box already hid.
        let rows = [Some(&cat), Some(&report), None];
        assert_eq!(DocFilter::All.keep(&rows), vec![0, 1]);
        assert_eq!(DocFilter::Images.keep(&rows), vec![0]);
        assert_eq!(DocFilter::Documents.keep(&rows), vec![1]);
        assert_eq!(DocFilter::Videos.keep(&rows), Vec::<usize>::new());
    }

    #[test]
    fn clicking_the_active_chip_clears_it() {
        assert_eq!(
            toggled_doc_filter(DocFilter::All, DocFilter::Images),
            DocFilter::Images
        );
        assert_eq!(
            toggled_doc_filter(DocFilter::Images, DocFilter::Images),
            DocFilter::All
        );
    }

    #[test]
    fn breadcrumb_label_uses_friendly_remote_name_for_root() {
        let remotes = vec![SidebarRemote {
            raw_name: "app/work_nas".into(),
            display_name: "公司 NAS".into(),
            backend: Some("webdav".into()),
            source: RemoteSource::AppOwned,
            probe_status: ProbeStatus::Connected,
            is_app_owned: true,
        }];
        let root = CloudPath::root("app/work_nas").unwrap();
        let nested = CloudPath::parse("app/work_nas:docs/2026/Q4").unwrap();
        let unknown = CloudPath::root("other").unwrap();

        assert_eq!(breadcrumb_label(&root, &remotes).as_ref(), "公司 NAS");
        assert_eq!(breadcrumb_label(&nested, &remotes).as_ref(), "Q4");
        assert_eq!(breadcrumb_label(&unknown, &remotes).as_ref(), "other");
    }

    #[test]
    fn compact_segments_elides_middle_preserving_root_and_tail() {
        let deep = CloudPath::parse("drive:a/b/c/d/e").unwrap();
        let compact = compact_segments(&deep, 4);
        assert_eq!(compact.len(), 4);
        assert!(!compact[0].0);
        assert!(compact[0].1.is_root());
        assert!(compact[1].0);
        assert_eq!(compact[1].1.relative_path(), "a/b/c");
        assert!(!compact[2].0);
        assert_eq!(compact[2].1.relative_path(), "a/b/c/d");
        assert!(!compact[3].0);
        assert_eq!(compact[3].1.relative_path(), "a/b/c/d/e");
    }

    #[test]
    fn cached_sibling_paths_keep_only_safe_direct_child_directories() {
        let parent = CloudPath::parse("drive:projects/2026").unwrap();
        let entries = vec![
            entry("Alpha", true, None),
            entry("notes.txt", false, Some(12)),
            entry("Beta", true, None),
            entry("../escape", true, None),
            entry("nested/path", true, None),
        ];

        let paths = cached_sibling_paths(&parent, &entries);
        assert_eq!(
            paths,
            vec![
                CloudPath::parse("drive:projects/2026/Alpha").unwrap(),
                CloudPath::parse("drive:projects/2026/Beta").unwrap(),
            ]
        );
    }

    #[test]
    fn cached_sibling_paths_handle_root_and_empty_listings() {
        let root = CloudPath::root("drive").unwrap();
        assert!(cached_sibling_paths(&root, &[]).is_empty());
        assert_eq!(
            cached_sibling_paths(&root, &[entry("Docs", true, None)]),
            vec![CloudPath::parse("drive:Docs").unwrap()]
        );
    }

    #[test]
    fn breadcrumb_menu_is_bounded_without_hiding_the_omitted_count() {
        let paths = (0..MAX_BREADCRUMB_MENU_PATHS + 7)
            .map(|ix| CloudPath::parse(&format!("drive:folder-{ix}")).unwrap())
            .collect();
        let (shown, total) = bounded_menu_paths(paths);
        assert_eq!(shown.len(), MAX_BREADCRUMB_MENU_PATHS);
        assert_eq!(total, MAX_BREADCRUMB_MENU_PATHS + 7);
        assert_eq!(
            shown.last().unwrap().relative_path(),
            format!("folder-{}", MAX_BREADCRUMB_MENU_PATHS - 1)
        );
    }
}
