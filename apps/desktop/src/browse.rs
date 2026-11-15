//! Single-window browse table: breadcrumbs, filter, sortable columns, multi-row
//! selection, keyboard navigation, history and empty/error states.
//!
//! Rows render through `uniform_list`, so a 10,000-entry folder only lays out
//! the visible range. All selection state lives in the session store; this view
//! is a projection that dispatches commands and scrolls the focused row into
//! view.

use crate::session::{
    ClickModifiers, Command, FocusMovement, PaneId, PaneLayout, SortColumn, SortDirection,
};
use crate::store::{SessionStore, StoreEvent};
use crate::ui::{centered_panel, format_modified_short, human_bytes};
use gpui_kit::assets::IconName;
use gpui_kit::component::{
    ActiveTheme as _, Disableable as _, Icon, Sizable as _,
    alert::Alert,
    button::{Button, ButtonVariants as _},
    h_flex,
    input::{Input, InputEvent, InputState},
    spinner::Spinner,
    v_flex,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

const ROW_HEIGHT: Pixels = px(30.);

pub(crate) struct BrowsePane {
    pane: PaneId,
    store: Entity<SessionStore>,
    filter: Entity<InputState>,
    filter_value: String,
    focus_handle: FocusHandle,
    scroll: UniformListScrollHandle,
    _subscriptions: Vec<Subscription>,
}

impl BrowsePane {
    pub(crate) fn new(
        window: &mut Window,
        cx: &mut Context<Self>,
        pane: PaneId,
        store: Entity<SessionStore>,
    ) -> Self {
        let filter = cx.new(|cx| InputState::new(window, cx).placeholder("过滤当前文件夹"));
        let focus_handle = cx.focus_handle();
        let subscriptions = vec![
            cx.subscribe_in(
                &filter,
                window,
                |this, _input, event: &InputEvent, _window, cx| {
                    if matches!(event, InputEvent::Change) {
                        let value = this.filter.read(cx).value().to_string();
                        if value != this.filter_value {
                            this.filter_value = value.clone();
                            this.dispatch(
                                Command::SetFilter {
                                    pane: this.pane,
                                    filter: value,
                                },
                                cx,
                            );
                        }
                    }
                },
            ),
            cx.subscribe_in(
                &store,
                window,
                |this, _store, _event: &StoreEvent, window, cx| {
                    this.sync_filter(window, cx);
                    cx.notify();
                },
            ),
        ];
        Self {
            pane,
            store,
            filter,
            filter_value: String::new(),
            focus_handle,
            scroll: UniformListScrollHandle::default(),
            _subscriptions: subscriptions,
        }
    }

    pub(crate) fn focus_table(&self, window: &mut Window, cx: &mut App) {
        self.focus_handle.focus(window, cx);
    }

    /// Cmd-F: put the caret in this pane's filter field.
    pub(crate) fn focus_filter(&self, window: &mut Window, cx: &mut App) {
        self.filter.read(cx).focus_handle(cx).focus(window, cx);
    }

    fn dispatch(&mut self, command: Command, cx: &mut Context<Self>) {
        self.store
            .update(cx, |store, cx| store.dispatch(command, cx));
    }

    /// Keeps the visible filter text in step with the session (navigation and
    /// the empty-state "clear" action reset it outside this input).
    fn sync_filter(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let wanted = self
            .store
            .read(cx)
            .state()
            .pane(self.pane)
            .filter()
            .to_owned();
        if wanted != self.filter_value {
            self.filter_value = wanted.clone();
            self.filter
                .update(cx, |input, cx| input.set_value(wanted, window, cx));
        }
    }

    fn scroll_to_focus(&mut self, cx: &App) {
        if let Some(row) = self.store.read(cx).state().pane(self.pane).focus_position() {
            self.scroll.scroll_to_item(row, ScrollStrategy::Nearest);
        }
    }

    fn on_key_down(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        if !self.focus_handle.is_focused(window) {
            return;
        }
        let modifiers = event.keystroke.modifiers;
        let extend = modifiers.shift;
        let movement = match event.keystroke.key.as_str() {
            "up" => Some(FocusMovement::Up),
            "down" => Some(FocusMovement::Down),
            "home" => Some(FocusMovement::Home),
            "end" => Some(FocusMovement::End),
            "pageup" => Some(FocusMovement::PageUp),
            "pagedown" => Some(FocusMovement::PageDown),
            _ => None,
        };
        if let Some(movement) = movement {
            cx.stop_propagation();
            self.dispatch(
                Command::MoveFocus {
                    pane: self.pane,
                    movement,
                    extend,
                },
                cx,
            );
            self.scroll_to_focus(cx);
            return;
        }

        let command = match event.keystroke.key.as_str() {
            "enter" => Some(Command::ActivateSelected { pane: self.pane }),
            "escape" => Some(Command::ClearSelection { pane: self.pane }),
            "a" if modifiers.platform || modifiers.control => {
                Some(Command::SelectAll { pane: self.pane })
            }
            _ => None,
        };
        if let Some(command) = command {
            cx.stop_propagation();
            self.dispatch(command, cx);
            self.scroll_to_focus(cx);
        }
    }

    fn breadcrumb_label(path: &olyvo_domain::CloudPath) -> SharedString {
        if path.is_root() {
            SharedString::from(path.remote())
        } else {
            SharedString::from(
                path.relative_path()
                    .rsplit('/')
                    .next()
                    .unwrap_or(path.relative_path()),
            )
        }
    }

    fn render_header(&self, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme();
        let state = self.store.read(cx).state();
        let pane = state.pane(self.pane);
        let location = pane.location().cloned();
        let can_back = pane.can_go_back();
        let can_forward = pane.can_go_forward();
        let layout = state.pane_layout();
        let role = if layout == PaneLayout::TwoPane {
            Some(if self.pane == state.active_pane() {
                SharedString::from("源")
            } else {
                SharedString::from("目标")
            })
        } else {
            None
        };

        let mut breadcrumb = h_flex()
            .w_full()
            .min_w_0()
            .flex_shrink_0()
            .flex_wrap()
            .items_center()
            .px_3()
            .pt_2()
            .pb_1()
            .gap_1();

        if let Some(role) = role {
            breadcrumb = breadcrumb.child(
                div()
                    .flex_shrink_0()
                    .px_1p5()
                    .rounded(theme.radius)
                    .bg(theme.muted)
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .child(role),
            );
        }

        match location {
            Some(current) => {
                breadcrumb = breadcrumb.child(
                    Button::new(self.element_id("back"))
                        .ghost()
                        .compact()
                        .icon(IconName::ChevronLeft)
                        .tooltip("后退")
                        .accessibility_label("后退")
                        .disabled(!can_back)
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.dispatch(Command::GoBack { pane: this.pane }, cx);
                        })),
                );
                breadcrumb = breadcrumb.child(
                    Button::new(self.element_id("forward"))
                        .ghost()
                        .compact()
                        .icon(IconName::ChevronRight)
                        .tooltip("前进")
                        .accessibility_label("前进")
                        .disabled(!can_forward)
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.dispatch(Command::GoForward { pane: this.pane }, cx);
                        })),
                );
                for (index, segment) in current.segments().into_iter().enumerate() {
                    if index > 0 {
                        breadcrumb = breadcrumb.child(
                            div()
                                .text_sm()
                                .text_color(theme.muted_foreground)
                                .child("/"),
                        );
                    }
                    breadcrumb = breadcrumb.child(
                        Button::new(self.element_id(&format!("crumb-{segment}")))
                            .ghost()
                            .compact()
                            .label(Self::breadcrumb_label(&segment))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.dispatch(
                                    Command::Navigate {
                                        pane: this.pane,
                                        path: segment.clone(),
                                    },
                                    cx,
                                );
                            })),
                    );
                }
                if !current.is_root() {
                    let parent = current.parent();
                    breadcrumb = breadcrumb.child(
                        Button::new(self.element_id("up"))
                            .ghost()
                            .compact()
                            .icon(IconName::ArrowUp)
                            .tooltip("上一级")
                            .accessibility_label("上一级")
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.dispatch(
                                    Command::Navigate {
                                        pane: this.pane,
                                        path: parent.clone(),
                                    },
                                    cx,
                                );
                            })),
                    );
                }
                breadcrumb = breadcrumb.child(
                    Button::new(self.element_id("refresh"))
                        .ghost()
                        .compact()
                        .icon(IconName::RefreshCw)
                        .tooltip("刷新")
                        .accessibility_label("刷新")
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.dispatch(Command::Refresh { pane: this.pane }, cx);
                        })),
                );
            }
            None => {
                breadcrumb = breadcrumb.child(
                    div()
                        .text_sm()
                        .text_color(theme.muted_foreground)
                        .child(self.empty_title()),
                );
            }
        }

        breadcrumb = breadcrumb.child(div().flex_1());

        let show_filter = pane.location().is_none()
            || !pane.filter().is_empty()
            || pane.total_count() > 0
            || pane.is_loading()
            || pane.error().is_some();

        v_flex()
            .w_full()
            .flex_shrink_0()
            .border_b_1()
            .border_color(theme.border)
            .child(breadcrumb)
            .when(show_filter, |this| {
                this.child(
                    h_flex().w_full().px_3().pb_2().gap_2().child(
                        Input::new(&self.filter).small().cleanable(true).prefix(
                            Icon::new(IconName::Search)
                                .xsmall()
                                .text_color(theme.muted_foreground),
                        ),
                    ),
                )
            })
            .into_any_element()
    }

    fn render_body(&self, cx: &mut Context<Self>) -> AnyElement {
        let (foreground, muted_foreground) = {
            let theme = cx.theme();
            (theme.foreground, theme.muted_foreground)
        };
        let state = self.store.read(cx).state();
        let pane = state.pane(self.pane);

        if pane.location().is_none() {
            return centered_panel(
                v_flex()
                    .items_center()
                    .gap_2()
                    .child(
                        Icon::new(if self.pane == PaneId::Primary {
                            IconName::Cloud
                        } else {
                            IconName::FolderOpen
                        })
                        .large()
                        .text_color(muted_foreground),
                    )
                    .child(div().text_color(foreground).child(self.empty_title()))
                    .child(
                        div()
                            .text_sm()
                            .text_color(muted_foreground)
                            .child(self.empty_detail()),
                    ),
            )
            .into_any_element();
        }

        if let Some(error) = pane.error() {
            let retry_path = error.path.clone();
            return v_flex()
                .flex_1()
                .min_h_0()
                .w_full()
                .gap_3()
                .p_4()
                .child(
                    h_flex()
                        .w_full()
                        .items_start()
                        .gap_2()
                        .child(
                            div().flex_1().min_w_0().child(
                                Alert::error(
                                    self.element_id("listing-error"),
                                    error.message.clone(),
                                )
                                .title("读取失败"),
                            ),
                        )
                        .child(
                            Button::new(self.element_id("retry-listing"))
                                .primary()
                                .label("重试")
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.dispatch(
                                        Command::Navigate {
                                            pane: this.pane,
                                            path: retry_path.clone(),
                                        },
                                        cx,
                                    );
                                })),
                        ),
                )
                .into_any_element();
        }

        if pane.is_loading() {
            return centered_panel(
                v_flex()
                    .items_center()
                    .gap_2()
                    .child(Spinner::new().small())
                    .child(
                        div()
                            .text_sm()
                            .text_color(muted_foreground)
                            .child(pane.status().to_owned()),
                    ),
            )
            .into_any_element();
        }

        let rows = pane.rows_count();
        if rows == 0 {
            let message = if pane.filter().is_empty() {
                "此文件夹为空"
            } else {
                "没有匹配的项目"
            };
            return v_flex()
                .flex_1()
                .min_h_0()
                .w_full()
                .child(self.render_columns(cx))
                .child(
                    v_flex()
                        .flex_1()
                        .items_center()
                        .justify_center()
                        .gap_2()
                        .text_sm()
                        .text_color(muted_foreground)
                        .child(Icon::new(IconName::FolderOpen).small())
                        .child(message),
                )
                .into_any_element();
        }

        let store = self.store.clone();
        let pane_id = self.pane;
        let focus_handle = self.focus_handle.clone();
        let scroll = self.scroll.clone();
        let list_id = SharedString::from(format!("browse-rows-{}", pane_id.key()));

        v_flex()
            .flex_1()
            .min_h_0()
            .w_full()
            .child(self.render_columns(cx))
            .child(
                div().flex_1().min_h_0().w_full().child(
                    uniform_list(list_id, rows, move |range, _window, cx| {
                        let state = store.read(cx);
                        let pane = state.state().pane(pane_id);
                        let mut elements = Vec::with_capacity(range.len());
                        for row_ix in range {
                            let Some(entry) = pane.visible_row(row_ix) else {
                                continue;
                            };
                            let name = entry.name.clone();
                            let is_dir = entry.is_dir;
                            let bytes = entry.bytes;
                            let modified = entry.modified_at.clone();
                            let selected = pane.selection().contains(&entry.name);
                            let row_id = SharedString::from(format!(
                                "browse-row-{}-{}",
                                pane_id.key(),
                                entry.name
                            ));
                            let store = store.clone();
                            let focus_handle = focus_handle.clone();
                            let row = render_row(
                                SharedString::from(name),
                                is_dir,
                                bytes,
                                modified.as_deref(),
                                selected,
                                cx,
                            )
                            .id(row_id)
                            .on_mouse_down(
                                MouseButton::Left,
                                move |event: &MouseDownEvent, window, cx| {
                                    focus_handle.focus(window, cx);
                                    let command = if event.click_count >= 2 {
                                        Command::ActivateRow {
                                            pane: pane_id,
                                            row: row_ix,
                                        }
                                    } else {
                                        Command::ClickRow {
                                            pane: pane_id,
                                            row: row_ix,
                                            modifiers: ClickModifiers {
                                                command: event.modifiers.platform
                                                    || event.modifiers.control,
                                                shift: event.modifiers.shift,
                                            },
                                        }
                                    };
                                    store.update(cx, |store, cx| store.dispatch(command, cx));
                                },
                            );
                            elements.push(row);
                        }
                        elements
                    })
                    .size_full()
                    .track_scroll(&scroll),
                ),
            )
            .into_any_element()
    }

    fn render_columns(&self, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme();
        let sort = self.store.read(cx).state().pane(self.pane).sort();
        h_flex()
            .w_full()
            .h(px(28.))
            .flex_shrink_0()
            .items_center()
            .px_3()
            .gap_2()
            .border_b_1()
            .border_color(theme.border)
            .bg(theme.muted)
            .text_xs()
            .text_color(theme.muted_foreground)
            .child(div().w(px(16.)).flex_shrink_0())
            .child(self.sort_header("名称", SortColumn::Name, None, false, sort, cx))
            .child(self.sort_header("大小", SortColumn::Size, Some(px(90.)), true, sort, cx))
            .child(self.sort_header(
                "修改时间",
                SortColumn::Modified,
                Some(px(150.)),
                true,
                sort,
                cx,
            ))
            .into_any_element()
    }

    fn sort_header(
        &self,
        label: &'static str,
        column: SortColumn,
        width: Option<Pixels>,
        right_aligned: bool,
        sort: crate::session::Sort,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let active = sort.column == column;
        let ascending = sort.direction == SortDirection::Ascending;
        let mut cell = h_flex()
            .id(SharedString::from(format!(
                "sort-{}-{}",
                self.pane.key(),
                label
            )))
            .h_full()
            .items_center()
            .gap_1()
            .cursor_pointer()
            .when(right_aligned, |this| this.justify_end())
            .when_some(width, |this, width| this.w(width).flex_shrink_0())
            .when(width.is_none(), |this| this.flex_1().min_w_0())
            .child(label);
        if active {
            cell = cell.child(
                Icon::new(if ascending {
                    IconName::ChevronUp
                } else {
                    IconName::ChevronDown
                })
                .xsmall(),
            );
        }
        cell.on_click(cx.listener(move |this, _, _, cx| {
            this.dispatch(
                Command::SortBy {
                    pane: this.pane,
                    column,
                },
                cx,
            );
        }))
        .into_any_element()
    }

    fn render_footer(&self, cx: &mut Context<Self>) -> AnyElement {
        let state = self.store.read(cx).state();
        let pane = state.pane(self.pane);
        let visible = pane.rows_count();
        let total = pane.total_count();
        let counts = if visible == total {
            format!("{total} 个项目")
        } else {
            format!("{visible} / {total} 个项目")
        };
        let selected = pane.selection().len();
        h_flex()
            .w_full()
            .flex_shrink_0()
            .px_3()
            .py_1()
            .gap_3()
            .justify_end()
            .border_t_1()
            .border_color(cx.theme().border)
            .text_xs()
            .text_color(cx.theme().muted_foreground)
            .when(selected > 0, |this| {
                this.child(SharedString::from(format!("已选 {selected} 项")))
            })
            .child(SharedString::from(counts))
            .into_any_element()
    }

    fn empty_title(&self) -> SharedString {
        match self.pane {
            PaneId::Primary => SharedString::from("从侧栏选择一个云盘"),
            PaneId::Secondary => SharedString::from("为目标栏选择文件夹"),
        }
    }

    fn empty_detail(&self) -> SharedString {
        match self.pane {
            PaneId::Primary => SharedString::from("选择云盘后即可浏览；复制只写入目标位置。"),
            PaneId::Secondary => SharedString::from("切换到双栏后，在这里选择复制目标文件夹。"),
        }
    }

    fn element_id(&self, name: &str) -> SharedString {
        SharedString::from(format!("browse-{}-{name}", self.pane.key()))
    }
}

fn render_row(
    name: SharedString,
    is_dir: bool,
    bytes: Option<u64>,
    modified: Option<&str>,
    selected: bool,
    cx: &App,
) -> Div {
    let theme = cx.theme();
    let (icon, icon_color) = if is_dir {
        (IconName::Folder, theme.primary)
    } else {
        (IconName::File, theme.muted_foreground)
    };
    let size = if is_dir {
        SharedString::from("—")
    } else {
        bytes
            .map(human_bytes)
            .unwrap_or_else(|| SharedString::from("—"))
    };
    let modified = modified
        .map(format_modified_short)
        .unwrap_or_else(|| SharedString::from("—"));
    h_flex()
        .w_full()
        .h(ROW_HEIGHT)
        .min_w_0()
        .items_center()
        .px_3()
        .gap_2()
        .when(selected, |this| {
            this.bg(theme.accent).text_color(theme.accent_foreground)
        })
        .child(
            div()
                .w(px(16.))
                .flex_shrink_0()
                .child(Icon::new(icon).small().text_color(icon_color)),
        )
        .child(div().flex_1().min_w_0().truncate().child(name))
        .child(
            div()
                .w(px(90.))
                .flex_shrink_0()
                .text_right()
                .text_color(if selected {
                    theme.accent_foreground
                } else {
                    theme.muted_foreground
                })
                .child(size),
        )
        .child(
            div()
                .w(px(150.))
                .flex_shrink_0()
                .text_right()
                .truncate()
                .text_color(if selected {
                    theme.accent_foreground
                } else {
                    theme.muted_foreground
                })
                .child(modified),
        )
}

impl Render for BrowsePane {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        v_flex()
            .id(SharedString::from(format!(
                "browse-pane-{}",
                self.pane.key()
            )))
            .size_full()
            .min_w_0()
            .bg(theme.background)
            .track_focus(&self.focus_handle)
            .key_context(crate::EXPLORER_CONTEXT)
            .on_key_down(cx.listener(Self::on_key_down))
            .child(self.render_header(cx))
            .child(self.render_body(cx))
            .child(self.render_footer(cx))
    }
}
