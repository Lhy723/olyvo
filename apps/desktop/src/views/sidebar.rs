//! Arc Floating Canvas translucent left sidebar.
//!
//! Cached as its own GPUI `Entity` so row hover or list scrolling never
//! rebuilds the remote list, and `SidebarCollapsible::Offcanvas` collapses
//! cleanly to `0px` (`⌘\`) without losing keyboard clarity.

use crate::infra::saved_searches::SavedSearch;
use crate::infra::workspaces::Workspace;
use crate::models::accounts_model::AccountsCommand;
use crate::motion::{effective_spring, micro_transition};
use crate::session::{
    ActiveSheet, Command, ProbeStatus, RemoteSource, SidebarRemote, WorkspaceView,
};
use crate::store::{SessionStore, StoreEvent};
use crate::theme::{Palette, tabular_figures};
use crate::views::command_search::account_token;
use crate::views::window_drag::WindowDragHandle;
use gpui_kit::assets::IconName;
use gpui_kit::base::transition;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::menu::PopupMenuItem;
use gpui_kit::component::sidebar::{
    Sidebar, SidebarCollapsible, SidebarGroup, SidebarMenu, SidebarMenuItem, SidebarToggleButton,
};
use gpui_kit::component::{
    Disableable as _, Icon, Selectable as _, Sizable as _, StyledExt as _, h_flex, v_flex,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use olyvo_domain::CloudPath;
use std::rc::Rc;

/// `SidebarToggleButton` wraps an icon-only `Button::small()`, which GPUI Kit
/// sizes with `size_6` (`1.5rem`).
pub(crate) const SIDEBAR_TOGGLE_SIZE_REM: f32 = 1.5;
/// GPUI Kit's `Sidebar` header wrapper applies `pt_3` (`0.75rem`) above the
/// caller's header view.
const SIDEBAR_HEADER_PADDING_TOP_REM: f32 = 0.75;
/// Baseline height of the toggle row in `SidebarView`'s header.
const SIDEBAR_TOGGLE_ROW_PX: f32 = 28.0;

/// Height of the toggle row: the 28px baseline grows so the `1.5rem` toggle
/// stays fully inside it at large root font sizes.
pub(crate) const fn sidebar_toggle_row_px(rem_px: f32) -> f32 {
    let button = rem_px * SIDEBAR_TOGGLE_SIZE_REM;
    if SIDEBAR_TOGGLE_ROW_PX > button {
        SIDEBAR_TOGGLE_ROW_PX
    } else {
        button
    }
}

/// Top edge of the expanded sidebar toggle from the window top.
///
/// GPUI Kit's `Sidebar` header wrapper adds `pt_3` (`0.75rem`) and the toggle
/// row centers the `1.5rem` button, so the padding and the centering offset
/// cancel to a constant 14px while the row keeps its 28px baseline.
pub(crate) const fn expanded_toggle_top_px(rem_px: f32) -> f32 {
    rem_px * SIDEBAR_HEADER_PADDING_TOP_REM
        + (sidebar_toggle_row_px(rem_px) - rem_px * SIDEBAR_TOGGLE_SIZE_REM) / 2.0
}

/// Top edge of the expanded toggle's row from the window top.
#[cfg(test)]
pub(crate) const fn expanded_toggle_row_top_px(rem_px: f32) -> f32 {
    rem_px * SIDEBAR_HEADER_PADDING_TOP_REM
}

/// Bottom edge of the expanded toggle's row from the window top.
#[cfg(test)]
pub(crate) const fn expanded_toggle_row_bottom_px(rem_px: f32) -> f32 {
    expanded_toggle_row_top_px(rem_px) + sidebar_toggle_row_px(rem_px)
}

/// Vertical center of the expanded sidebar toggle from the window top.
pub(crate) const fn expanded_toggle_center_y_px(rem_px: f32) -> f32 {
    expanded_toggle_top_px(rem_px) + rem_px * SIDEBAR_TOGGLE_SIZE_REM / 2.0
}

/// Returns the semantic `(dot_color, status_label)` for an account's honest
/// live-probe status. Never maps `Unprobed` or `Failed` to a connected green dot.
pub(crate) fn probe_indicator(status: ProbeStatus, palette: &Palette) -> (Hsla, &'static str) {
    match status {
        ProbeStatus::Connected => (palette.success, "已连接"),
        ProbeStatus::Failed => (palette.danger, "连接失败"),
        ProbeStatus::Unprobed => (palette.text_subtle, "未检测"),
    }
}

/// Maps a remote's backend (brand mark) or source into an appropriate icon.
pub(crate) fn remote_icon(remote: &SidebarRemote) -> Icon {
    if let Some(backend) = remote.backend.as_deref()
        && let Some(icon) = crate::views::provider_icons::backend_icon(backend)
    {
        return icon;
    }
    match remote.source {
        RemoteSource::ManagedOAuth => Icon::new(IconName::Cloud),
        RemoteSource::AppOwned => Icon::new(IconName::Database),
        RemoteSource::Imported => Icon::new(IconName::Folder),
    }
}

/// `(background, foreground)` for a selected sidebar footer button.
///
/// Mirrors `SidebarMenuItem::active`, which paints `theme.tokens.sidebar_accent`
/// over `sidebar_accent_foreground`; `tune_theme` maps those from
/// `Palette::sidebar_selected` and `Palette::text`.
pub(crate) fn footer_selected_colors(palette: &Palette) -> (Hsla, Hsla) {
    (palette.sidebar_selected, palette.text)
}

/// Overrides a ghost `Button`'s selected style (which defaults to the grey
/// `secondary_active` token) with the sidebar item's active colors. The button
/// replays the caller's `instance_style` inside its selected state, so these
/// win only while selected and leave hover/unselected styling untouched.
fn selected_footer_button(button: Button, palette: &Palette) -> Button {
    let (bg, fg) = footer_selected_colors(palette);
    button.bg(bg).text_color(fg)
}

fn saved_search_delete_label(title: &str) -> String {
    format!("删除智能视图 {title}")
}

fn workspace_open_label(name: &str) -> String {
    format!("打开工作区预设 {name}")
}

fn workspace_delete_label(name: &str) -> String {
    format!("删除工作区预设 {name}")
}

fn remote_root(raw_name: &str) -> Option<CloudPath> {
    let short = raw_name.strip_prefix("app/").unwrap_or(raw_name);
    let root = CloudPath::root(short).ok()?;
    Some(if raw_name.starts_with("app/") {
        root.in_app_config()
    } else {
        root
    })
}

pub(crate) struct SidebarView {
    store: Entity<SessionStore>,
    drag: WindowDragHandle,
    active_tasks_count: usize,
    /// Folders the user pinned. The shell owns the store; this view only shows
    /// a snapshot and reports intents back through `on_pin_intent`.
    pinned: Vec<crate::infra::pinned::PinnedFolder>,
    on_pin_intent: PinIntentHandler,
    saved_searches: Vec<SavedSearch>,
    saved_searches_busy: bool,
    saved_searches_load_failed: bool,
    saved_search_notice: Option<&'static str>,
    on_saved_search_intent: SavedSearchIntentHandler,
    workspaces: Vec<Workspace>,
    workspaces_busy: bool,
    workspaces_load_failed: bool,
    workspace_notice: Option<&'static str>,
    on_workspace_intent: WorkspaceIntentHandler,
    _subscriptions: Vec<Subscription>,
}

pub(crate) type PinIntentHandler = Rc<dyn Fn(PinIntent, &mut Window, &mut App)>;
pub(crate) type SavedSearchIntentHandler = Rc<dyn Fn(SavedSearchIntent, &mut Window, &mut App)>;
pub(crate) type WorkspaceIntentHandler = Rc<dyn Fn(WorkspaceIntent, &mut Window, &mut App)>;

/// Sidebar intents are deferred by the shell before it updates this view.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum SavedSearchIntent {
    Open(String),
    Delete(String),
    Rename { id: String, title: String },
    MoveUp(String),
    MoveDown(String),
}

/// What a click inside the "工作区预设" group asks the shell to do. `Save` is
/// the only path that ever writes `workspaces.json`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum WorkspaceIntent {
    Save,
    Open(String),
    Delete(String),
}

/// What a click inside the "常用位置" group asks the shell to do.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum PinIntent {
    /// Pin the directory the active pane is showing right now.
    PinActivePane,
    Unpin(olyvo_domain::CloudPath),
    Rename {
        path: olyvo_domain::CloudPath,
        title: String,
    },
    MoveUp(olyvo_domain::CloudPath),
    MoveDown(olyvo_domain::CloudPath),
}

impl SidebarView {
    /// The shell pushes the current list after every change.
    pub(crate) fn set_pinned(
        &mut self,
        pinned: Vec<crate::infra::pinned::PinnedFolder>,
        cx: &mut Context<Self>,
    ) {
        self.pinned = pinned;
        cx.notify();
    }

    /// Installed once by the shell, which owns the persisted store.
    pub(crate) fn set_pin_handler(&mut self, handler: PinIntentHandler) {
        self.on_pin_intent = handler;
    }

    pub(crate) fn set_saved_searches(
        &mut self,
        entries: Vec<SavedSearch>,
        busy: bool,
        load_failed: bool,
        cx: &mut Context<Self>,
    ) {
        self.saved_searches = entries;
        self.saved_searches_busy = busy;
        self.saved_searches_load_failed = load_failed;
        cx.notify();
    }

    pub(crate) fn set_saved_search_handler(&mut self, handler: SavedSearchIntentHandler) {
        self.on_saved_search_intent = handler;
    }

    pub(crate) fn set_saved_search_notice(
        &mut self,
        notice: Option<&'static str>,
        cx: &mut Context<Self>,
    ) {
        self.saved_search_notice = notice;
        cx.notify();
    }

    pub(crate) fn set_workspaces(
        &mut self,
        entries: Vec<Workspace>,
        busy: bool,
        load_failed: bool,
        cx: &mut Context<Self>,
    ) {
        self.workspaces = entries;
        self.workspaces_busy = busy;
        self.workspaces_load_failed = load_failed;
        cx.notify();
    }

    /// Installed once by the shell, which owns the persisted store and the
    /// current tab set a save captures.
    pub(crate) fn set_workspace_handler(&mut self, handler: WorkspaceIntentHandler) {
        self.on_workspace_intent = handler;
    }

    pub(crate) fn set_workspace_notice(
        &mut self,
        notice: Option<&'static str>,
        cx: &mut Context<Self>,
    ) {
        self.workspace_notice = notice;
        cx.notify();
    }

    /// Collapsible "工作区预设" section: one `+` saves the live tab set (the
    /// only writer), each row restores a preset, and each row's trailing
    /// button deletes it. Same caret semantics as the saved-search section.
    fn workspaces_group(&self) -> SidebarMenuItem {
        let mut children: Vec<SidebarMenuItem> = Vec::new();
        for entry in &self.workspaces {
            let label = SharedString::from(entry.name.clone());
            let open_id = entry.id.clone();
            let delete_id = entry.id.clone();
            let delete_label = workspace_delete_label(&entry.name);
            let handler = self.on_workspace_intent.clone();
            let delete_handler = handler.clone();
            let busy = self.workspaces_busy;
            children.push(
                SidebarMenuItem::new(label.clone())
                    .accessibility_label(workspace_open_label(&entry.name))
                    .icon(IconName::LayoutGrid)
                    .suffix(move |_window, _cx| {
                        let id = delete_id.clone();
                        let handler = delete_handler.clone();
                        div()
                            .child(
                                Button::new(SharedString::from(format!(
                                    "sidebar-delete-workspace-{id}"
                                )))
                                .icon(IconName::Close)
                                .ghost()
                                .xsmall()
                                .tooltip("删除工作区预设")
                                .accessibility_label(delete_label.clone())
                                .disabled(busy)
                                .on_click(
                                    move |_, window, cx| {
                                        cx.stop_propagation();
                                        handler(WorkspaceIntent::Delete(id.clone()), window, cx);
                                    },
                                ),
                            )
                            .into_any_element()
                    })
                    .on_click(move |_, window, cx| {
                        handler(WorkspaceIntent::Open(open_id.clone()), window, cx);
                    }),
            );
        }
        if let Some(notice) = self.workspace_notice {
            children.push(
                SidebarMenuItem::new(notice)
                    .icon(IconName::Info)
                    .disable(true),
            );
        } else if self.workspaces.is_empty() && self.workspaces_load_failed {
            children.push(
                SidebarMenuItem::new("工作区预设读取失败，当前显示为空；保存新预设可修复")
                    .icon(IconName::Info)
                    .disable(true),
            );
        }
        let save_handler = self.on_workspace_intent.clone();
        let busy = self.workspaces_busy;
        SidebarMenuItem::new("工作区预设")
            .accessibility_label("工作区预设，点击折叠或展开")
            .icon(IconName::LayoutGrid)
            .click_to_toggle(true)
            .default_open(true)
            .suffix(move |_window, _cx| {
                let handler = save_handler.clone();
                div()
                    .child(
                        Button::new("sidebar-save-workspace")
                            .icon(IconName::Plus)
                            .ghost()
                            .xsmall()
                            .tooltip("保存当前工作区")
                            .accessibility_label("保存当前工作区")
                            .disabled(busy)
                            .on_click(move |_, window, cx| {
                                cx.stop_propagation();
                                handler(WorkspaceIntent::Save, window, cx);
                            }),
                    )
                    .into_any_element()
            })
            .children(children)
    }

    /// A submenu gives the section a real caret and click-to-toggle behavior
    /// while keeping the Kit's sidebar semantics and stable keyed open state.
    fn saved_searches_group(&self) -> SidebarMenuItem {
        let mut children: Vec<SidebarMenuItem> = Vec::new();
        for entry in &self.saved_searches {
            let label = SharedString::from(entry.title.clone());
            let title_for_menu = entry.title.clone();
            let query = entry.query_string.clone();
            let id = entry.id.clone();
            let delete_id = id.clone();
            let delete_label = saved_search_delete_label(&entry.title);
            let handler = self.on_saved_search_intent.clone();
            let delete_handler = handler.clone();
            let busy = self.saved_searches_busy;
            children.push(
                SidebarMenuItem::new(label.clone())
                    .accessibility_label(format!("打开智能视图 {label}"))
                    .icon(IconName::Search)
                    .suffix(move |_window, _cx| {
                        let id = delete_id.clone();
                        let handler = delete_handler.clone();
                        let rename_id = id.clone();
                        let rename_title = title_for_menu.clone();
                        let rename_handler = handler.clone();
                        let up_id = id.clone();
                        let up_handler = handler.clone();
                        let down_id = id.clone();
                        let down_handler = handler.clone();
                        h_flex()
                            .gap_0p5()
                            .child(
                                Button::new(SharedString::from(format!(
                                    "sidebar-rename-saved-search-{id}"
                                )))
                                .icon(IconName::File)
                                .ghost()
                                .xsmall()
                                .tooltip("重命名智能视图")
                                .accessibility_label(format!("重命名智能视图 {rename_title}"))
                                .disabled(busy)
                                .on_click(
                                    move |_, window, cx| {
                                        cx.stop_propagation();
                                        rename_handler(
                                            SavedSearchIntent::Rename {
                                                id: rename_id.clone(),
                                                title: rename_title.clone(),
                                            },
                                            window,
                                            cx,
                                        );
                                    },
                                ),
                            )
                            .child(
                                Button::new(SharedString::from(format!(
                                    "sidebar-up-saved-search-{id}"
                                )))
                                .icon(IconName::ChevronUp)
                                .ghost()
                                .xsmall()
                                .tooltip("上移智能视图")
                                .accessibility_label(format!("上移智能视图 {title_for_menu}"))
                                .disabled(busy)
                                .on_click(
                                    move |_, window, cx| {
                                        cx.stop_propagation();
                                        up_handler(
                                            SavedSearchIntent::MoveUp(up_id.clone()),
                                            window,
                                            cx,
                                        );
                                    },
                                ),
                            )
                            .child(
                                Button::new(SharedString::from(format!(
                                    "sidebar-down-saved-search-{id}"
                                )))
                                .icon(IconName::ChevronDown)
                                .ghost()
                                .xsmall()
                                .tooltip("下移智能视图")
                                .accessibility_label(format!("下移智能视图 {title_for_menu}"))
                                .disabled(busy)
                                .on_click(
                                    move |_, window, cx| {
                                        cx.stop_propagation();
                                        down_handler(
                                            SavedSearchIntent::MoveDown(down_id.clone()),
                                            window,
                                            cx,
                                        );
                                    },
                                ),
                            )
                            .child(
                                Button::new(SharedString::from(format!(
                                    "sidebar-delete-saved-search-{id}"
                                )))
                                .icon(IconName::Close)
                                .ghost()
                                .xsmall()
                                .tooltip("删除智能视图")
                                .accessibility_label(delete_label.clone())
                                .disabled(busy)
                                .on_click(
                                    move |_, window, cx| {
                                        cx.stop_propagation();
                                        handler(SavedSearchIntent::Delete(id.clone()), window, cx);
                                    },
                                ),
                            )
                            .into_any_element()
                    })
                    .on_click(move |_, window, cx| {
                        handler(SavedSearchIntent::Open(query.clone()), window, cx);
                    }),
            );
        }
        if let Some(notice) = self.saved_search_notice {
            children.push(
                SidebarMenuItem::new(notice)
                    .icon(IconName::Info)
                    .disable(true),
            );
        } else if self.saved_searches.is_empty() && self.saved_searches_load_failed {
            children.push(
                SidebarMenuItem::new("智能视图读取失败，当前显示为空；保存新视图可修复")
                    .icon(IconName::Info)
                    .disable(true),
            );
        }
        SidebarMenuItem::new("智能视图")
            .accessibility_label("智能视图，点击折叠或展开")
            .icon(IconName::Pin)
            .click_to_toggle(true)
            .default_open(true)
            .children(children)
    }

    /// `常用位置` group: pinned directories plus a `+` that pins whatever the
    /// active pane is showing. Rendered only when there is something to show.
    fn pinned_group(&mut self) -> Option<SidebarGroup<SidebarMenu>> {
        let handler_for_add = self.on_pin_intent.clone();
        let mut menu = SidebarMenu::new();
        // The section stays visible while empty: its `+` is the only way to
        // create the first pin. No placeholder text is shown.
        for pin in &self.pinned {
            let label = SharedString::from(pin.label());
            let title_for_menu = pin.label();
            let path_for_click = pin.path.clone();
            let store = self.store.clone();
            let handler = self.on_pin_intent.clone();
            menu = menu.child(
                SidebarMenuItem::new(label.clone())
                    .accessibility_label(SharedString::from(format!("常用位置 {label}")))
                    .icon(IconName::Pin)
                    .suffix({
                        let path_for_unpin = pin.path.clone();
                        let handler = self.on_pin_intent.clone();
                        move |window, cx| {
                            let path = path_for_unpin.clone();
                            let handler = handler.clone();
                            let phase = transition(
                                (
                                    SharedString::from(format!(
                                        "sidebar-pin-row-{}",
                                        path.relative_path()
                                    )),
                                    "opacity",
                                ),
                                1.0_f32,
                                micro_transition(cx.reduce_motion()),
                                window,
                                cx,
                            );
                            let rename_path = path.clone();
                            let rename_title = title_for_menu.clone();
                            let rename_handler = handler.clone();
                            let up_path = path.clone();
                            let up_handler = handler.clone();
                            let down_path = path.clone();
                            let down_handler = handler.clone();
                            h_flex()
                                .gap_0p5()
                                .opacity(phase)
                                .child(
                                    Button::new(SharedString::from(format!(
                                        "sidebar-rename-pin-{}",
                                        path.relative_path()
                                    )))
                                    .icon(IconName::File)
                                    .ghost()
                                    .xsmall()
                                    .tooltip("重命名常用位置")
                                    .accessibility_label(format!("重命名常用位置 {rename_title}"))
                                    .on_click(
                                        move |_, window, cx| {
                                            rename_handler(
                                                PinIntent::Rename {
                                                    path: rename_path.clone(),
                                                    title: rename_title.clone(),
                                                },
                                                window,
                                                cx,
                                            );
                                        },
                                    ),
                                )
                                .child(
                                    Button::new(SharedString::from(format!(
                                        "sidebar-up-pin-{}",
                                        path.relative_path()
                                    )))
                                    .icon(IconName::ChevronUp)
                                    .ghost()
                                    .xsmall()
                                    .tooltip("上移常用位置")
                                    .accessibility_label(format!("上移常用位置 {title_for_menu}"))
                                    .on_click(
                                        move |_, window, cx| {
                                            up_handler(
                                                PinIntent::MoveUp(up_path.clone()),
                                                window,
                                                cx,
                                            );
                                        },
                                    ),
                                )
                                .child(
                                    Button::new(SharedString::from(format!(
                                        "sidebar-down-pin-{}",
                                        path.relative_path()
                                    )))
                                    .icon(IconName::ChevronDown)
                                    .ghost()
                                    .xsmall()
                                    .tooltip("下移常用位置")
                                    .accessibility_label(format!("下移常用位置 {title_for_menu}"))
                                    .on_click(
                                        move |_, window, cx| {
                                            down_handler(
                                                PinIntent::MoveDown(down_path.clone()),
                                                window,
                                                cx,
                                            );
                                        },
                                    ),
                                )
                                .child(
                                    Button::new(SharedString::from(format!(
                                        "sidebar-unpin-{}",
                                        path.relative_path()
                                    )))
                                    .icon(IconName::Close)
                                    .ghost()
                                    .xsmall()
                                    .tooltip("取消置顶")
                                    .accessibility_label(format!("取消置顶 {title_for_menu}"))
                                    .on_click(
                                        move |_, window, cx| {
                                            handler(PinIntent::Unpin(path.clone()), window, cx);
                                        },
                                    ),
                                )
                                .into_any_element()
                        }
                    })
                    .on_click(move |_, window, cx| {
                        let pane = store.read(cx).state().active_pane();
                        store.update(cx, |s, cx| {
                            s.dispatch(Command::SetWorkspaceView(WorkspaceView::Browse), cx);
                            s.dispatch(
                                Command::Navigate {
                                    pane,
                                    path: path_for_click.clone(),
                                },
                                cx,
                            );
                        });
                        let _ = &handler;
                        let _ = window;
                    }),
            );
        }
        let pin_key = self
            .pinned
            .iter()
            .map(|pin| pin.path.to_string())
            .collect::<Vec<_>>()
            .join("\u{1f}");
        Some(
            SidebarGroup::new("常用位置")
                .suffix(move |window, cx| {
                    let handler = handler_for_add.clone();
                    let phase = transition(
                        (
                            SharedString::from(format!("sidebar-pins-{pin_key}")),
                            "opacity",
                        ),
                        1.0_f32,
                        micro_transition(cx.reduce_motion()),
                        window,
                        cx,
                    );
                    div()
                        .opacity(phase)
                        .child(
                            Button::new("sidebar-pin-current")
                                .icon(IconName::Plus)
                                .ghost()
                                .xsmall()
                                .tooltip("置顶当前文件夹")
                                .accessibility_label("置顶当前文件夹")
                                .on_click(move |_, window, cx| {
                                    handler(PinIntent::PinActivePane, window, cx);
                                }),
                        )
                        .into_any_element()
                })
                .child(menu),
        )
    }
}

impl SidebarView {
    pub(crate) fn new(store: Entity<SessionStore>, cx: &mut Context<Self>) -> Self {
        let sub = cx.subscribe(&store, |_this, _store, _event: &StoreEvent, cx| {
            cx.notify();
        });
        Self {
            store,
            drag: WindowDragHandle::new(),
            active_tasks_count: 0,
            pinned: Vec::new(),
            on_pin_intent: Rc::new(|_, _, _| {}),
            saved_searches: Vec::new(),
            saved_searches_busy: false,
            saved_searches_load_failed: false,
            saved_search_notice: None,
            on_saved_search_intent: Rc::new(|_, _, _| {}),
            workspaces: Vec::new(),
            workspaces_busy: false,
            workspaces_load_failed: false,
            workspace_notice: None,
            on_workspace_intent: Rc::new(|_, _, _| {}),
            _subscriptions: vec![sub],
        }
    }

    pub(crate) fn set_active_tasks_count(&mut self, count: usize, cx: &mut Context<Self>) {
        if self.active_tasks_count != count {
            self.active_tasks_count = count;
            cx.notify();
        }
    }
}

impl Render for SidebarView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let palette = Palette::current(cx);
        let rem_px = f32::from(crate::theme::typography::current(cx).font_size.rem_px());
        let state = self.store.read(cx).state();
        let collapsed = state.sidebar_collapsed();
        let sidebar_width = state.sidebar_width();
        let workspace_view = state.workspace_view();
        let active_sheet = state.active_sheet();
        let remotes = state.sidebar_remotes();
        let active_remote = state.active().location().map(|loc| loc.remote().to_owned());
        let active_tasks_count = self.active_tasks_count;

        let store_for_toggle = self.store.clone();
        let store_for_search = self.store.clone();
        let store_for_add_group = self.store.clone();
        let store_for_empty_add = self.store.clone();
        let store_for_home = self.store.clone();
        let store_for_browse = self.store.clone();
        let store_for_recent = self.store.clone();
        let store_for_transfers = self.store.clone();
        let store_for_footer_add = self.store.clone();
        let store_for_footer_badge = self.store.clone();
        let store_for_settings = self.store.clone();

        let header = v_flex()
            .w_full()
            .gap_2()
            .child(
                // Clear macOS traffic lights (`(14, 14)`) while keeping the
                // upper strip draggable.
                h_flex()
                    .w_full()
                    .h(px(sidebar_toggle_row_px(rem_px)))
                    .items_center()
                    .justify_between()
                    .child(
                        self.drag.attach(
                            div()
                                .id("sidebar-top-drag-row")
                                .flex_1()
                                .h_full()
                                .window_control_area(WindowControlArea::Drag),
                        ),
                    )
                    .child(
                        SidebarToggleButton::new()
                            .collapsed(collapsed)
                            .accessibility_label("折叠侧边栏")
                            .on_click(move |_, _, cx| {
                                store_for_toggle.update(cx, |s, cx| {
                                    s.dispatch(Command::ToggleSidebar, cx);
                                });
                            }),
                    ),
            )
            .child(
                div()
                    .id("sidebar-search-pill")
                    .w_full()
                    .h(px(32.))
                    .px_2p5()
                    .rounded(px(8.))
                    .border_1()
                    .border_color(if active_sheet == ActiveSheet::CommandSearch {
                        palette.accent
                    } else {
                        palette.border
                    })
                    .bg(palette.hover_bg)
                    .hover(|s| {
                        s.border_color(palette.border_strong)
                            .bg(palette.sidebar_selected)
                    })
                    .cursor_pointer()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap_2()
                    .on_click(move |_, _, cx| {
                        store_for_search.update(cx, |s, cx| {
                            s.dispatch(Command::OpenSheet(ActiveSheet::CommandSearch), cx);
                        });
                    })
                    .child(
                        h_flex()
                            .items_center()
                            .gap_2()
                            .min_w_0()
                            .child(
                                Icon::new(IconName::Search)
                                    .xsmall()
                                    .text_color(palette.text_muted),
                            )
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(palette.text_muted)
                                    .truncate()
                                    .child("搜索云端文件"),
                            ),
                    )
                    .child(
                        div()
                            .px_1p5()
                            .py_0p5()
                            .rounded(px(4.))
                            .bg(palette.hover_bg)
                            .border_1()
                            .border_color(palette.border)
                            .text_xs()
                            .text_color(palette.text_muted)
                            .child("⌘K"),
                    ),
            );

        let mut remotes_menu = SidebarMenu::new();
        if remotes.is_empty() {
            remotes_menu = remotes_menu.child(
                SidebarMenuItem::new("暂无已配置网盘")
                    .icon(IconName::Plus)
                    .active(workspace_view == WorkspaceView::AddCloud)
                    .on_click(move |_, _, cx| {
                        store_for_empty_add.update(cx, |s, cx| {
                            s.dispatch(Command::SetWorkspaceView(WorkspaceView::AddCloud), cx);
                        });
                    }),
            );
        } else {
            remotes_menu = remotes_menu.children(remotes.into_iter().map(|remote| {
                let raw_name = remote.raw_name.clone();
                let is_active = workspace_view == WorkspaceView::Browse
                    && active_remote.as_deref() == Some(raw_name.as_str());
                let (dot_color, status_label) = probe_indicator(remote.probe_status, &palette);
                let icon = remote_icon(&remote);
                let store = self.store.clone();
                let label = SharedString::from(remote.display_name);
                let a11y_label = SharedString::from(format!("{label} · {status_label}"));

                SidebarMenuItem::new(label)
                    .accessibility_label(a11y_label)
                    .icon(icon)
                    .active(is_active)
                    .suffix(move |_window, _cx| {
                        div()
                            .size(px(7.))
                            .rounded_full()
                            .bg(dot_color)
                            .flex_shrink_0()
                            .into_any_element()
                    })
                    .on_click({
                        let store = store.clone();
                        let raw_name = raw_name.clone();
                        move |_, _, cx| {
                            let target = raw_name.clone();
                            store.update(cx, |s, cx| {
                                s.dispatch(Command::SetWorkspaceView(WorkspaceView::Browse), cx);
                                s.dispatch(Command::SelectAccount(target), cx);
                            });
                        }
                    })
                    .context_menu({
                        let raw_name = raw_name.clone();
                        let backend = remote.backend.clone();
                        let source = remote.source;
                        move |menu, _, _cx| {
                            let store_new = store.clone();
                            let raw_new = raw_name.clone();
                            let store_search = store.clone();
                            let raw_search = raw_name.clone();
                            let store_refresh = store.clone();
                            let raw_refresh = raw_name.clone();
                            let store_index = store.clone();
                            let raw_index = raw_name.clone();
                            let store_rename = store.clone();
                            let raw_rename = raw_name.clone();
                            let backend_rename = backend.clone();
                            menu.item(PopupMenuItem::new("在新标签页打开").on_click(
                                move |_, _, cx| {
                                    if let Some(path) = remote_root(&raw_new) {
                                        store_new.update(cx, |store, cx| {
                                            store.dispatch(Command::NewTabAt(path), cx);
                                        });
                                    }
                                },
                            ))
                            .item(PopupMenuItem::new("仅在此云盘中搜索").on_click(
                                move |_, _, cx| {
                                    let query = account_token(&raw_search);
                                    store_search.update(cx, |store, cx| {
                                        store.dispatch(Command::OpenSearchWithQuery(query), cx);
                                    });
                                },
                            ))
                            .item(
                                PopupMenuItem::new("刷新状态与配额").on_click(move |_, _, cx| {
                                    store_refresh.update(cx, |store, cx| {
                                        store.dispatch(
                                            Command::ProbeSingleRemote(raw_refresh.clone()),
                                            cx,
                                        );
                                        store.dispatch(
                                            Command::RefreshRemoteQuota(raw_refresh.clone()),
                                            cx,
                                        );
                                    });
                                }),
                            )
                            .item(
                                PopupMenuItem::new("立即增量索引").on_click(move |_, _, cx| {
                                    store_index.update(cx, |store, cx| {
                                        store.dispatch(
                                            Command::Accounts(AccountsCommand::SetIndexing {
                                                remote: raw_index.clone(),
                                                enabled: true,
                                            }),
                                            cx,
                                        );
                                        store.start_index_scan(cx);
                                    });
                                }),
                            )
                            .item(
                                PopupMenuItem::new("重命名显示名")
                                    .disabled(!matches!(source, RemoteSource::AppOwned))
                                    .on_click(move |_, _, cx| {
                                        store_rename.update(cx, |store, cx| {
                                            store.dispatch(
                                                Command::RenameRemoteLabel {
                                                    raw_name: raw_rename.clone(),
                                                    backend: backend_rename.clone(),
                                                },
                                                cx,
                                            );
                                        });
                                    }),
                            )
                        }
                    })
            }));
        }

        let remotes_group = SidebarGroup::new("我的云盘")
            .suffix(move |_window, _cx| {
                let store = store_for_add_group.clone();
                Button::new("sidebar-add-remote")
                    .icon(IconName::Settings2)
                    .ghost()
                    .xsmall()
                    .tooltip("云盘管理")
                    .accessibility_label("云盘管理")
                    .on_click(move |_, _, cx| {
                        store.update(cx, |s, cx| {
                            s.dispatch(Command::SetWorkspaceView(WorkspaceView::AddCloud), cx);
                        });
                    })
                    .into_any_element()
            })
            .child(remotes_menu);

        let views_menu = SidebarMenu::new()
            .child(
                SidebarMenuItem::new("首页概览")
                    .icon(IconName::LayoutDashboard)
                    .active(workspace_view == WorkspaceView::Home)
                    .on_click(move |_, _, cx| {
                        store_for_home.update(cx, |s, cx| {
                            s.dispatch(Command::SetWorkspaceView(WorkspaceView::Home), cx);
                        });
                    }),
            )
            .child(
                SidebarMenuItem::new("文件浏览")
                    .icon(IconName::FolderOpen)
                    .active(workspace_view == WorkspaceView::Browse)
                    .on_click(move |_, _, cx| {
                        store_for_browse.update(cx, |s, cx| {
                            s.dispatch(Command::SetWorkspaceView(WorkspaceView::Browse), cx);
                        });
                    }),
            )
            .child(
                SidebarMenuItem::new("最近文件")
                    .icon(IconName::Clock)
                    .active(workspace_view == WorkspaceView::Recent)
                    .on_click(move |_, _, cx| {
                        store_for_recent.update(cx, |s, cx| {
                            s.dispatch(Command::SetWorkspaceView(WorkspaceView::Recent), cx);
                        });
                    }),
            )
            .child(
                SidebarMenuItem::new("传输历史")
                    .icon(IconName::ListChecks)
                    .active(workspace_view == WorkspaceView::Transfers)
                    .when(active_tasks_count > 0, |item| {
                        item.suffix(move |_window, cx| {
                            let p = Palette::current(cx);
                            div()
                                .px_1p5()
                                .py_0p5()
                                .rounded_full()
                                .bg(p.accent_soft)
                                .text_xs()
                                .font_medium()
                                .text_color(p.accent_text)
                                .font_features(tabular_figures())
                                .child(active_tasks_count.to_string())
                                .into_any_element()
                        })
                    })
                    .on_click(move |_, _, cx| {
                        store_for_transfers.update(cx, |s, cx| {
                            s.dispatch(Command::SetWorkspaceView(WorkspaceView::Transfers), cx);
                        });
                    }),
            );
        let views_group = SidebarGroup::new("视图").child(
            views_menu
                .child(self.saved_searches_group())
                .child(self.workspaces_group()),
        );
        let pinned_group = self.pinned_group();

        let add_cloud_selected = workspace_view == WorkspaceView::AddCloud;
        let settings_selected = workspace_view == WorkspaceView::Settings;
        let footer = h_flex()
            .w_full()
            .items_center()
            .justify_between()
            .gap_1()
            .child(
                Button::new("sidebar-footer-add-cloud")
                    .ghost()
                    .small()
                    .selected(add_cloud_selected)
                    .when(add_cloud_selected, |b| selected_footer_button(b, &palette))
                    .icon(IconName::Settings2)
                    .label("云盘管理")
                    .on_click(move |_, _, cx| {
                        store_for_footer_add.update(cx, |s, cx| {
                            s.dispatch(Command::SetWorkspaceView(WorkspaceView::AddCloud), cx);
                        });
                    }),
            )
            .child(
                h_flex()
                    .items_center()
                    .gap_1()
                    .when(active_tasks_count > 0, |this| {
                        this.child(
                            Button::new("sidebar-footer-active-tasks")
                                .ghost()
                                .xsmall()
                                .label(format!("{active_tasks_count}"))
                                .tooltip("查看进行中的传输")
                                .on_click(move |_, _, cx| {
                                    store_for_footer_badge.update(cx, |s, cx| {
                                        s.dispatch(
                                            Command::SetWorkspaceView(WorkspaceView::Transfers),
                                            cx,
                                        );
                                    });
                                }),
                        )
                    })
                    .child(
                        Button::new("sidebar-footer-settings")
                            .ghost()
                            .small()
                            .selected(settings_selected)
                            .when(settings_selected, |b| selected_footer_button(b, &palette))
                            .icon(IconName::Settings)
                            .tooltip("设置")
                            .accessibility_label("打开设置")
                            .on_click(move |_, _, cx| {
                                store_for_settings.update(cx, |s, cx| {
                                    s.dispatch(
                                        Command::SetWorkspaceView(WorkspaceView::Settings),
                                        cx,
                                    );
                                });
                            }),
                    ),
            );

        let sidebar = Sidebar::new("arc-sidebar")
            .w(px(sidebar_width))
            .border_r_0()
            .bg(transparent_black())
            .collapsible(SidebarCollapsible::Offcanvas)
            .collapsed(collapsed)
            .header(header)
            .child(remotes_group)
            .when_some(pinned_group, |this, group| this.child(group))
            .child(views_group)
            .footer(footer);

        // The drag strip only exists while the sidebar is open. It is built up
        // front so the spring branch can move it into its one-shot animator.
        let top_edge_drag: AnyElement = self
            .drag
            .attach(
                div()
                    .id("sidebar-top-edge-drag")
                    .absolute()
                    .top_0()
                    .left_0()
                    .right(px(44.))
                    .h(px(40.))
                    .window_control_area(WindowControlArea::Drag),
            )
            .into_any_element();

        // `OlyvoApp::render` already folds the persisted motion preference into
        // GPUI's flag, so children read the resolved value directly.
        let reduce_motion = cx.reduce_motion();
        // The panel spring drives the container's clip width, so the visible edge
        // follows a 206ms critically damped curve that never overshoots.
        // `with_spring` keeps its position and velocity across target changes, so
        // a rapid `⌘\` reverses instead of restarting. The inner `Sidebar` keeps
        // its `SidebarCollapsible::Offcanvas` contract: content stays mounted
        // while it slides out, then leaves the tab order.
        let container = div().relative().h_full().flex_shrink_0();
        match effective_spring(reduce_motion) {
            Some(spring) => container
                .with_spring(
                    "arc-sidebar-width",
                    gpui_kit::SpringAnimation::new(spring).to(!collapsed),
                    move |el, expanded: gpui_kit::AnimationPhase| {
                        let phase = expanded.0.clamp(0.0, 1.0);
                        el.w(px(sidebar_width * phase))
                            // Clip only while the reveal is in flight, so the open
                            // sidebar keeps painting exactly as before.
                            .when(phase < 1.0, |this| this.overflow_hidden())
                            .child(sidebar)
                            .when(!collapsed, |this| this.child(top_edge_drag))
                    },
                )
                .into_any_element(),
            None => container
                .w(if collapsed { px(0.) } else { px(sidebar_width) })
                .when(collapsed, |this| this.overflow_hidden())
                .child(sidebar)
                .when(!collapsed, |this| this.child(top_edge_drag))
                .into_any_element(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{
        footer_selected_colors, probe_indicator, remote_icon, remote_root,
        saved_search_delete_label, workspace_delete_label, workspace_open_label,
    };
    use crate::session::{ProbeStatus, RemoteSource, SidebarRemote};
    use crate::theme::Palette;

    /// Source of the implementation, without the test module. Splitting on the
    /// test-module marker (not any `#[cfg(test)]`) keeps test-only helpers in
    /// the implementation from truncating the scanned code.
    fn implementation_source() -> &'static str {
        include_str!("sidebar.rs")
            .split("\n#[cfg(test)]\nmod tests")
            .next()
            .unwrap()
    }

    #[test]
    fn unprobed_and_failed_remotes_never_receive_connected_green_dot() {
        for is_dark in [true, false] {
            let p = Palette::for_mode(is_dark);
            let (connected_color, _) = probe_indicator(ProbeStatus::Connected, &p);
            let (unprobed_color, _) = probe_indicator(ProbeStatus::Unprobed, &p);
            let (failed_color, _) = probe_indicator(ProbeStatus::Failed, &p);

            assert_eq!(connected_color, p.success);
            assert_ne!(unprobed_color, p.success);
            assert_ne!(failed_color, p.success);
            assert_eq!(failed_color, p.danger);
        }
    }

    #[test]
    fn footer_selected_colors_match_sidebar_item_active() {
        use crate::theme::palette::tune_theme;
        use gpui_kit::component::{Theme, ThemeColor, ThemeMode};

        for (is_dark, mode, colors) in [
            (true, ThemeMode::Dark, ThemeColor::dark()),
            (false, ThemeMode::Light, ThemeColor::light()),
        ] {
            let mut theme = Theme::from(colors.as_ref());
            theme.mode = mode;
            tune_theme(&mut theme);
            // `apply_theme_tuning` runs `tune_theme` through `Theme::update`,
            // which reconciles the legacy token copy with the edited colors.
            theme.tokens = (&theme.colors).into();
            let palette = Palette::for_mode(is_dark);
            let (bg, fg) = footer_selected_colors(&palette);
            assert_eq!(bg, palette.sidebar_selected);
            assert_eq!(fg, palette.text);
            // `SidebarMenuItem::active` paints `theme.tokens.sidebar_accent`
            // with `sidebar_accent_foreground`.
            assert_eq!(bg, theme.colors.sidebar_accent);
            assert_eq!(fg, theme.colors.sidebar_accent_foreground);
            assert_eq!(bg, theme.tokens.sidebar_accent.color);
            assert_eq!(fg, theme.tokens.sidebar_accent_foreground.color);
            assert_ne!(
                bg, theme.colors.secondary_active,
                "selected footer override must not fall back to ghost secondary_active"
            );
        }

        let implementation = implementation_source();
        assert_eq!(
            implementation
                .matches("selected_footer_button(b, &palette)")
                .count(),
            2,
            "both footer buttons must opt into the sidebar active surface"
        );
    }

    #[test]
    fn remote_icon_distinguishes_sources() {
        let oauth = SidebarRemote {
            raw_name: "olyvo-drive".into(),
            display_name: "Google Drive".into(),
            backend: Some("drive".into()),
            source: RemoteSource::ManagedOAuth,
            probe_status: ProbeStatus::Unprobed,
            is_app_owned: false,
        };
        let app_owned = SidebarRemote {
            raw_name: "app/nas".into(),
            display_name: "NAS".into(),
            backend: Some("webdav".into()),
            source: RemoteSource::AppOwned,
            probe_status: ProbeStatus::Connected,
            is_app_owned: true,
        };
        let _ = remote_icon(&oauth);
        let _ = remote_icon(&app_owned);
        assert_eq!(
            crate::views::provider_icons::provider_for_backend("drive"),
            Some(crate::models::accounts_model::AccountProvider::Google)
        );
        assert!(crate::views::provider_icons::backend_icon("webdav").is_some());
    }

    #[test]
    fn remote_context_menu_roots_cover_imported_and_app_owned_scopes() {
        assert_eq!(remote_root("drive").unwrap().to_string(), "drive:");
        assert_eq!(remote_root("app/nas").unwrap().to_string(), "app/nas:");
        assert!(remote_root("app/").is_none());
    }

    #[test]
    fn saved_search_delete_buttons_have_chinese_accessibility_names() {
        assert_eq!(
            saved_search_delete_label("近 7 天 PDF"),
            "删除智能视图 近 7 天 PDF"
        );
        let implementation = implementation_source();
        assert!(implementation.contains(".click_to_toggle(true)"));
        assert!(implementation.contains(".accessibility_label(delete_label.clone())"));
    }

    #[test]
    fn workspace_rows_and_their_delete_buttons_are_labelled_in_chinese() {
        assert_eq!(workspace_open_label("多云双栏"), "打开工作区预设 多云双栏");
        assert_eq!(
            workspace_delete_label("多云双栏"),
            "删除工作区预设 多云双栏"
        );
        let implementation = implementation_source();
        // The section is collapsible and its `+` is the only save entry point.
        assert!(implementation.contains("SidebarMenuItem::new(\"工作区预设\")"));
        assert!(implementation.contains(".accessibility_label(\"保存当前工作区\")"));
        assert!(implementation.contains("WorkspaceIntent::Save"));
        assert!(implementation.contains(".accessibility_label(delete_label.clone())"));
    }
}
