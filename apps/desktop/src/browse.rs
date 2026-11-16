//! Single-window browse table: breadcrumbs, filter, sortable columns, multi-row
//! selection and empty/error states.
//!
//! Rows render through the GPUI Kit [`DataTable`], which virtualizes the
//! visible range. The table is a projection of [`SessionStore`]: rows, sort
//! order and the selected names all come from the session, and this view only
//! dispatches commands. Multi-row selection is delegate-owned via
//! [`TableState::select_on_modifier_click`], while the table's own single
//! selection tracks the keyboard focus row.

use crate::session::{
    ClickModifiers, Command, PaneId, PaneLayout, Sort, SortColumn, SortDirection,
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
    table::{Column, ColumnSort, DataTable, TableDelegate, TableEvent, TableSelection, TableState},
    v_flex,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use olyvo_domain::{CloudEntry, CloudPath};
use std::rc::Rc;

/// One download request handed to the window, which owns the service.
pub(crate) type DownloadHandler = Rc<dyn Fn(CloudPath, CloudEntry, &mut Window, &mut App)>;

pub(crate) struct BrowsePane {
    pane: PaneId,
    store: Entity<SessionStore>,
    download: DownloadHandler,
    filter: Entity<InputState>,
    filter_value: String,
    table: Entity<TableState<BrowseTableDelegate>>,
    focus_handle: FocusHandle,
    /// The one programmatic selection event this view expects the table to
    /// emit after writing the focus row. GPUI delivers emits after the
    /// deferred sync callback returns, so this must outlive the callback.
    echo: EchoTracker,
    /// Last sort applied to the table header; a change refreshes the header
    /// without touching user-resized column widths on every other event.
    last_sort: Option<Sort>,
    _subscriptions: Vec<Subscription>,
}

/// The selection event a programmatic `TableState` write will emit. Stored so
/// the table subscription can ignore exactly that echo once; without it a
/// Cmd/Shift selection would be collapsed back to a single row.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SelectionEcho {
    Row(usize),
    Clear,
}

#[derive(Debug, Default)]
struct EchoTracker {
    expected: Option<SelectionEcho>,
}

impl EchoTracker {
    fn expect_row(&mut self, row: usize) {
        self.expected = Some(SelectionEcho::Row(row));
    }

    fn expect_clear(&mut self) {
        self.expected = Some(SelectionEcho::Clear);
    }

    fn consume(&mut self, echo: SelectionEcho) -> bool {
        if self.expected == Some(echo) {
            self.expected = None;
            true
        } else {
            false
        }
    }
}

/// Returns true when `event` is the echo of this view's own table write and
/// must not reach the session; any other event is a real user action.
fn is_programmatic_echo(echo: &mut EchoTracker, event: &TableEvent) -> bool {
    match event {
        TableEvent::SelectRow(row) => echo.consume(SelectionEcho::Row(*row)),
        TableEvent::ClearSelection => echo.consume(SelectionEcho::Clear),
        _ => false,
    }
}

/// The table write needed to move the Kit's single selection to the session
/// focus row, if any. Shared by the view and the regression harness so the
/// expected echo is derived from the same decision.
fn table_write_for(current: Option<usize>, desired: Option<usize>) -> Option<SelectionEcho> {
    if current == desired {
        return None;
    }
    Some(match desired {
        Some(row) => SelectionEcho::Row(row),
        None => SelectionEcho::Clear,
    })
}

/// Table adapter: every cell reads the session, so the table never owns a
/// second copy of the listing, the filter or the selection.
pub(crate) struct BrowseTableDelegate {
    pane: PaneId,
    store: Entity<SessionStore>,
    columns: Vec<Column>,
}

impl BrowseTableDelegate {
    fn new(pane: PaneId, store: Entity<SessionStore>) -> Self {
        Self {
            pane,
            store,
            columns: vec![
                Column::new("name", "名称").width(px(360.)).sortable(),
                Column::new("size", "大小")
                    .width(px(90.))
                    .text_right()
                    .sortable(),
                Column::new("modified", "修改时间")
                    .width(px(150.))
                    .sortable(),
            ],
        }
    }

    fn entry<'a>(&self, row_ix: usize, cx: &'a App) -> Option<&'a CloudEntry> {
        self.store
            .read(cx)
            .state()
            .pane(self.pane)
            .visible_row(row_ix)
    }

    fn is_selected(&self, name: &str, cx: &App) -> bool {
        self.store
            .read(cx)
            .state()
            .pane(self.pane)
            .selection()
            .contains(name)
    }
}

fn sort_column(col_ix: usize) -> Option<SortColumn> {
    match col_ix {
        0 => Some(SortColumn::Name),
        1 => Some(SortColumn::Size),
        2 => Some(SortColumn::Modified),
        _ => None,
    }
}

impl TableDelegate for BrowseTableDelegate {
    fn columns_count(&self, _cx: &App) -> usize {
        self.columns.len()
    }

    fn rows_count(&self, cx: &App) -> usize {
        self.store.read(cx).state().pane(self.pane).rows_count()
    }

    fn column(&self, col_ix: usize, cx: &App) -> Column {
        let Some(mut column) = self.columns.get(col_ix).cloned() else {
            return Column::default();
        };
        let sort = self.store.read(cx).state().pane(self.pane).sort();
        if sort_column(col_ix) == Some(sort.column) {
            column.sort = Some(match sort.direction {
                SortDirection::Ascending => ColumnSort::Ascending,
                SortDirection::Descending => ColumnSort::Descending,
            });
        } else if column.sort.is_some() {
            // Sortable, but not the active column: neutral sort icon.
            column.sort = Some(ColumnSort::Default);
        }
        column
    }

    fn perform_sort(
        &mut self,
        col_ix: usize,
        _sort: ColumnSort,
        window: &mut Window,
        cx: &mut Context<TableState<Self>>,
    ) {
        let Some(column) = sort_column(col_ix) else {
            return;
        };
        let store = self.store.clone();
        let pane = self.pane;
        // The table is mid-update here; update the session after the effect
        // cycle so its observer never re-enters this table.
        cx.defer_in(window, move |_table, _window, cx| {
            store.update(cx, |store, cx| {
                store.dispatch(Command::SortBy { pane, column }, cx)
            });
        });
    }

    fn render_tr(
        &mut self,
        row_ix: usize,
        _window: &mut Window,
        cx: &mut Context<TableState<Self>>,
    ) -> Stateful<Div> {
        let name = self.entry(row_ix, cx).map(|entry| entry.name.clone());
        let selected = name
            .as_deref()
            .is_some_and(|name| self.is_selected(name, cx));
        let id = match name.as_deref() {
            Some(name) => SharedString::from(format!("browse-row-{}-{name}", self.pane.key())),
            // Filler rows past the listing get a per-index id so they never
            // collide with a real entry.
            None => SharedString::from(format!("browse-row-{}-filler-{row_ix}", self.pane.key())),
        };
        let store = self.store.clone();
        let pane = self.pane;

        div()
            .id(id)
            .on_mouse_down(
                MouseButton::Left,
                move |event: &MouseDownEvent, _window, cx| {
                    let modifiers = ClickModifiers {
                        command: event.modifiers.platform || event.modifiers.control,
                        shift: event.modifiers.shift,
                    };
                    // A plain click and keyboard navigation reach the session
                    // through `TableEvent::SelectRow`. Modified clicks are left
                    // to this delegate because `select_on_modifier_click` is
                    // off, so the table neither selects nor emits for them.
                    if event.click_count == 1 && (modifiers.command || modifiers.shift) {
                        store.update(cx, |store, cx| {
                            store.dispatch(
                                Command::ClickRow {
                                    pane,
                                    row: row_ix,
                                    modifiers,
                                },
                                cx,
                            )
                        });
                    }
                },
            )
            .when(selected, |this| this.bg(cx.theme().accent))
    }

    fn render_td(
        &mut self,
        row_ix: usize,
        col_ix: usize,
        _window: &mut Window,
        cx: &mut Context<TableState<Self>>,
    ) -> impl IntoElement {
        let Some((name, is_dir, bytes, modified_at)) = self.entry(row_ix, cx).map(|entry| {
            (
                entry.name.clone(),
                entry.is_dir,
                entry.bytes,
                entry.modified_at.clone(),
            )
        }) else {
            return div().into_any_element();
        };
        let selected = self.is_selected(&name, cx);
        let theme = cx.theme();
        let text_color = if selected {
            theme.accent_foreground
        } else {
            theme.foreground
        };
        let muted_color = if selected {
            theme.accent_foreground
        } else {
            theme.muted_foreground
        };

        match col_ix {
            0 => {
                let (icon, color) = if is_dir {
                    (IconName::Folder, theme.primary)
                } else {
                    (IconName::File, theme.muted_foreground)
                };
                h_flex()
                    .w_full()
                    .min_w_0()
                    .gap_2()
                    .child(Icon::new(icon).small().text_color(color))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_color(text_color)
                            .child(SharedString::from(name)),
                    )
                    .into_any_element()
            }
            1 => div()
                .w_full()
                .text_right()
                .text_color(muted_color)
                .child(if is_dir {
                    SharedString::from("—")
                } else {
                    bytes
                        .map(human_bytes)
                        .unwrap_or_else(|| SharedString::from("—"))
                })
                .into_any_element(),
            2 => div()
                .w_full()
                .truncate()
                .text_color(muted_color)
                .child(
                    modified_at
                        .as_deref()
                        .map(format_modified_short)
                        .unwrap_or_else(|| SharedString::from("—")),
                )
                .into_any_element(),
            _ => div().into_any_element(),
        }
    }

    fn cell_label(&self, row_ix: usize, col_ix: usize, cx: &App) -> Option<SharedString> {
        let entry = self.entry(row_ix, cx)?;
        Some(match col_ix {
            0 => SharedString::from(entry.name.as_str()),
            1 => {
                if entry.is_dir {
                    SharedString::from("—")
                } else {
                    entry
                        .bytes
                        .map(human_bytes)
                        .unwrap_or_else(|| SharedString::from("—"))
                }
            }
            2 => entry
                .modified_at
                .as_deref()
                .map(format_modified_short)
                .unwrap_or_else(|| SharedString::from("—")),
            _ => return None,
        })
    }

    fn loading(&self, cx: &App) -> bool {
        self.store.read(cx).state().pane(self.pane).is_loading()
    }

    fn render_empty(
        &mut self,
        _window: &mut Window,
        cx: &mut Context<TableState<Self>>,
    ) -> impl IntoElement {
        let filter_empty = self
            .store
            .read(cx)
            .state()
            .pane(self.pane)
            .filter()
            .is_empty();
        let message = if filter_empty {
            "此文件夹为空"
        } else {
            "没有匹配的项目"
        };
        v_flex()
            .size_full()
            .items_center()
            .justify_center()
            .gap_2()
            .text_sm()
            .text_color(cx.theme().muted_foreground)
            .child(Icon::new(IconName::FolderOpen).small())
            .child(message)
    }
}

impl BrowsePane {
    pub(crate) fn new(
        window: &mut Window,
        cx: &mut Context<Self>,
        pane: PaneId,
        store: Entity<SessionStore>,
        download: DownloadHandler,
    ) -> Self {
        let table = cx.new(|cx| {
            TableState::new(BrowseTableDelegate::new(pane, store.clone()), window, cx)
                .row_selectable(true)
                .sortable(true)
                .col_selectable(false)
                .cell_selectable(false)
                .select_on_modifier_click(false)
        });
        let focus_handle = table.read(cx).focus_handle(cx).clone();
        let filter = cx.new(|cx| InputState::new(window, cx).placeholder("过滤当前文件夹"));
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
                &table,
                window,
                |this, _table, event: &TableEvent, window, cx| {
                    if is_programmatic_echo(&mut this.echo, event) {
                        return;
                    }
                    let command = match event {
                        TableEvent::SelectRow(row) => Command::ClickRow {
                            pane: this.pane,
                            row: *row,
                            modifiers: ClickModifiers {
                                command: false,
                                shift: false,
                            },
                        },
                        TableEvent::DoubleClickedRow(row) => Command::ActivateRow {
                            pane: this.pane,
                            row: *row,
                        },
                        TableEvent::ClearSelection => Command::ClearSelection { pane: this.pane },
                        _ => return,
                    };
                    this.dispatch(command, cx);
                    // The session update above runs while the table entity is
                    // borrowed; repaint it once the effect cycle unwinds.
                    cx.defer_in(window, |this, _window, cx| {
                        this.sync_table_state(cx);
                        cx.notify();
                    });
                },
            ),
            cx.subscribe_in(
                &store,
                window,
                |this, _store, _event: &StoreEvent, window, cx| {
                    this.sync_filter(window, cx);
                    cx.defer_in(window, |this, _window, cx| this.sync_table_state(cx));
                    cx.notify();
                },
            ),
        ];
        Self {
            pane,
            store,
            download,
            filter,
            filter_value: String::new(),
            table,
            focus_handle,
            echo: EchoTracker::default(),
            last_sort: None,
            _subscriptions: subscriptions,
        }
    }

    pub(crate) fn focus_table(&self, window: &mut Window, cx: &mut App) {
        self.focus_handle.focus(window, cx);
    }

    /// Whether this pane's table owns keyboard focus, so row shortcuts do not
    /// steal keys (such as Cmd-A) from the filter field.
    pub(crate) fn table_focused(&self, window: &Window) -> bool {
        self.focus_handle.is_focused(window)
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

    /// Mirrors the session's focus row into the table's own single selection,
    /// so keyboard navigation continues from the row the user last touched.
    /// Each write records the selection event the table will emit later; the
    /// subscription consumes exactly that echo instead of treating it as a
    /// user click. The table repaints on every session change; its header is
    /// rebuilt only when the sort changed, which keeps user-resized widths.
    fn sync_table_state(&mut self, cx: &mut Context<Self>) {
        let (desired, sort) = {
            let pane = self.store.read(cx).state().pane(self.pane);
            (pane.focus_position(), pane.sort())
        };
        let current = self.table.read(cx).selected_row();
        match table_write_for(current, desired) {
            Some(SelectionEcho::Row(row)) => {
                self.echo.expect_row(row);
                self.table.update(cx, |table, cx| {
                    table.set_selection(TableSelection::Row(row), cx)
                });
            }
            Some(SelectionEcho::Clear) => {
                self.echo.expect_clear();
                self.table.update(cx, |table, cx| table.clear_selection(cx));
            }
            None => {}
        }
        // Repaint on every session change; rebuild the header only when the
        // sort changed, so unrelated events keep user-resized column widths.
        if self.last_sort != Some(sort) {
            self.last_sort = Some(sort);
            self.table.update(cx, |table, cx| {
                table.refresh(cx);
                cx.notify();
            });
        } else {
            self.table.update(cx, |_, cx| cx.notify());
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

        if let Some((parent, selected)) = state.pane(self.pane).selection_entries_with_path() {
            let selected_file = selected.len() == 1 && !selected[0].is_dir;
            if let Some(entry) = selected.first().filter(|_| selected_file) {
                let download_parent = parent.clone();
                let download_entry = entry.clone();
                breadcrumb = breadcrumb.child(
                    Button::new(self.element_id("download-selected"))
                        .ghost()
                        .compact()
                        .icon(IconName::Download)
                        .label("下载")
                        .tooltip(if selected_file {
                            "live 确认选中文件后下载到私密临时目录"
                        } else {
                            "只能下载单个文件；文件夹请进入后选择文件"
                        })
                        .disabled(!selected_file)
                        .on_click(cx.listener(move |this, _, window, cx| {
                            (this.download)(
                                download_parent.clone(),
                                download_entry.clone(),
                                window,
                                cx,
                            );
                        })),
                );
            }
        }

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

        let accessible_label = if pane.selection().len() > 0 {
            SharedString::from(format!("文件列表，已选中 {} 项", pane.selection().len()))
        } else {
            SharedString::from("文件列表")
        };

        div()
            .flex_1()
            .min_h_0()
            .min_w_0()
            .w_full()
            .child(
                DataTable::new(&self.table)
                    .accessibility_label(accessible_label)
                    .stripe(false)
                    .bordered(false)
                    .scroll_bounce(true)
                    .small(),
            )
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
            .items_center()
            .border_t_1()
            .border_color(cx.theme().border)
            .text_xs()
            .text_color(cx.theme().muted_foreground)
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .child(SharedString::from(pane.status().to_owned())),
            )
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
            .key_context(crate::EXPLORER_CONTEXT)
            .child(self.render_header(cx))
            .child(self.render_body(cx))
            .child(self.render_footer(cx))
    }
}

#[cfg(test)]
mod tests {
    // Explicit imports only: the parent's `gpui_kit::*` glob would otherwise
    // shadow the standard `#[test]` attribute with GPUI's test macro.
    use super::{EchoTracker, SelectionEcho, is_programmatic_echo, table_write_for};
    use crate::session::{
        ClickModifiers, Command, Effect, Event, FocusMovement, PaneId, Route, SessionState,
        SortColumn,
    };
    use gpui_kit::component::table::TableEvent;
    use olyvo_domain::{CloudEntry, CloudPath};
    use std::collections::VecDeque;

    fn entry(name: &str, bytes: u64) -> CloudEntry {
        CloudEntry {
            name: name.to_owned(),
            is_dir: false,
            bytes: Some(bytes),
            mime_type: None,
            modified_at: None,
        }
    }

    /// Names sort alphabetically; sizes sort in the reverse order, so sorting
    /// moves the focused row.
    fn five_entries() -> Vec<CloudEntry> {
        vec![
            entry("alpha", 50),
            entry("bravo", 10),
            entry("charlie", 40),
            entry("delta", 20),
            entry("echo", 30),
        ]
    }

    /// Models the parts of `BrowsePane` that matter for the programmatic-echo
    /// regression: the real session reducer, the real echo tracker, the Kit
    /// table's single selection, and the effect queue that delivers table
    /// events after the deferred sync callback returns.
    struct TableHarness {
        session: SessionState,
        echo: EchoTracker,
        table_row: Option<usize>,
        pending: VecDeque<TableEvent>,
    }

    impl TableHarness {
        fn new(entries: Vec<CloudEntry>) -> Self {
            let mut session = SessionState::new(Route::Browse);
            let effects = session.apply(Command::Navigate {
                pane: PaneId::Primary,
                path: CloudPath::parse("drive:Test").unwrap(),
            });
            let Effect::List { request, .. } = effects[0].clone() else {
                panic!("navigate must request a listing");
            };
            session.apply_event(Event::ListingFinished {
                request,
                result: Ok(entries),
            });
            Self {
                session,
                echo: EchoTracker::default(),
                table_row: None,
                pending: VecDeque::new(),
            }
        }

        fn selection_len(&self) -> usize {
            self.session.pane(PaneId::Primary).selection().len()
        }

        fn focus_position(&self) -> Option<usize> {
            self.session.pane(PaneId::Primary).focus_position()
        }

        /// The write half of `BrowsePane::sync_table_state`: record the echo
        /// before the Kit table queues it.
        fn sync(&mut self) {
            let desired = self.focus_position();
            match table_write_for(self.table_row, desired) {
                Some(SelectionEcho::Row(row)) => {
                    self.echo.expect_row(row);
                    self.table_row = Some(row);
                    self.pending.push_back(TableEvent::SelectRow(row));
                }
                Some(SelectionEcho::Clear) => {
                    self.echo.expect_clear();
                    self.table_row = None;
                    self.pending.push_back(TableEvent::ClearSelection);
                }
                None => {}
            }
        }

        /// The effect flush: table events reach the subscription only after
        /// the deferred sync callback has returned.
        fn flush(&mut self) {
            while let Some(event) = self.pending.pop_front() {
                if is_programmatic_echo(&mut self.echo, &event) {
                    continue;
                }
                match event {
                    TableEvent::SelectRow(row) => {
                        self.session.apply(Command::ClickRow {
                            pane: PaneId::Primary,
                            row,
                            modifiers: ClickModifiers {
                                command: false,
                                shift: false,
                            },
                        });
                        self.sync();
                    }
                    TableEvent::ClearSelection => {
                        self.session.apply(Command::ClearSelection {
                            pane: PaneId::Primary,
                        });
                        self.sync();
                    }
                    _ => {}
                }
            }
        }

        /// A plain Kit row click: the table selects the row and queues the
        /// matching `SelectRow` event.
        fn click(&mut self, row: usize) {
            self.table_row = Some(row);
            self.pending.push_back(TableEvent::SelectRow(row));
        }

        /// A Cmd/Shift click. `select_on_modifier_click(false)` means the Kit
        /// table emits no row event here; the delegate dispatches directly.
        fn modified_click(&mut self, row: usize, command: bool, shift: bool) {
            self.session.apply(Command::ClickRow {
                pane: PaneId::Primary,
                row,
                modifiers: ClickModifiers { command, shift },
            });
            self.sync();
        }

        fn extend(&mut self, movement: FocusMovement) {
            self.session.apply(Command::MoveFocus {
                pane: PaneId::Primary,
                movement,
                extend: true,
            });
            self.sync();
        }

        fn select_all(&mut self) {
            self.session.apply(Command::SelectAll {
                pane: PaneId::Primary,
            });
            self.sync();
        }

        fn sort(&mut self, column: SortColumn) {
            self.session.apply(Command::SortBy {
                pane: PaneId::Primary,
                column,
            });
            self.sync();
        }
    }

    #[test]
    fn command_click_selection_survives_the_programmatic_echo() {
        let mut harness = TableHarness::new(five_entries());
        harness.click(0);
        harness.flush();
        assert_eq!(harness.selection_len(), 1);

        harness.modified_click(2, true, false);
        assert_eq!(harness.selection_len(), 2);

        // The sync's SelectRow(2) arrives after the deferred callback returns.
        harness.flush();
        assert_eq!(harness.selection_len(), 2);
        assert_eq!(harness.focus_position(), Some(2));
    }

    #[test]
    fn shift_click_range_survives_the_programmatic_echo() {
        let mut harness = TableHarness::new(five_entries());
        harness.click(0);
        harness.flush();

        harness.modified_click(3, false, true);
        assert_eq!(harness.selection_len(), 4);

        harness.flush();
        assert_eq!(harness.selection_len(), 4);
        assert_eq!(harness.focus_position(), Some(3));
    }

    #[test]
    fn shift_arrow_extension_survives_the_programmatic_echo() {
        let mut harness = TableHarness::new(five_entries());
        harness.click(0);
        harness.flush();

        harness.extend(FocusMovement::Down);
        assert_eq!(harness.selection_len(), 2);

        harness.flush();
        assert_eq!(harness.selection_len(), 2);
        assert_eq!(harness.focus_position(), Some(1));
    }

    #[test]
    fn select_all_without_a_focus_survives_the_programmatic_echo() {
        let mut harness = TableHarness::new(five_entries());
        assert_eq!(harness.focus_position(), None);

        harness.select_all();
        assert_eq!(harness.selection_len(), 5);

        harness.flush();
        assert_eq!(harness.selection_len(), 5);
        assert_eq!(harness.focus_position(), Some(4));
    }

    #[test]
    fn sorting_a_multi_selection_keeps_every_row() {
        let mut harness = TableHarness::new(five_entries());
        harness.click(0);
        harness.flush();
        harness.modified_click(2, true, false);
        harness.flush();
        assert_eq!(harness.selection_len(), 2);

        harness.sort(SortColumn::Size);
        // Size ascending: bravo(10), delta(20), echo(30), charlie(40), alpha(50).
        // The focused "charlie" moved to row 3 and "alpha" to row 4.
        assert_eq!(harness.focus_position(), Some(3));
        harness.flush();
        assert_eq!(harness.selection_len(), 2);
    }

    #[test]
    fn a_genuine_row_event_after_an_expected_echo_is_still_dispatched() {
        let mut harness = TableHarness::new(five_entries());
        harness.click(0);
        harness.flush();

        harness.modified_click(2, true, false);
        // A real click arrives before the programmatic echo is delivered.
        harness.click(4);
        harness.flush();

        // The expected Row(2) echo is ignored, then Row(4) selects one row.
        assert_eq!(harness.selection_len(), 1);
        assert_eq!(harness.focus_position(), Some(4));
    }
}
