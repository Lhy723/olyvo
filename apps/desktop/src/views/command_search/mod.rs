//! `⌘K` global cross-cloud search modal overlay (`CommandSearchOverlay`, spec §5.3.7).
//!
//! Enforces Olyvo's catalog privacy and data-safety rules:
//! - Local indexing is strictly opt-in and default off; no SQLite database is
//!   created until the user clicks the opt-in button.
//! - Search queries are debounced (`150ms`) through [`SessionStore`] and tagged
//!   with [`SearchRequestId`] so stale responses are dropped.
//! - Every row action (`定位`, `打开`, `复制到…`) re-lists the live parent
//!   folder before revealing, downloading, or opening `CopySheet`; cached index
//!   metadata never authorizes a write.
//! - Closing the overlay or pivoting into `CopySheet` explicitly clears
//!   [`InputState`] focus (`window.blur(cx)`) so macOS Chinese Pinyin IME
//!   candidate windows never linger over the next modal.

use crate::infra::saved_searches::SavedSearch;
use crate::infra::settings::MotionPreference;
use crate::models::command_actions::{
    CommandAction, CommandMode, command_keyword, command_mode, filter_commands, selected_command,
};
use crate::models::index_model::{IndexFailure, IndexPhase, IndexScan, IndexSnapshot};
use crate::models::search_model::SearchStatus;
use crate::motion::{OVERLAY_MS, effective_reduce_motion, micro_transition, overlay_transition};
use crate::session::{ActiveSheet, Command, SidebarRemote};
use crate::store::SessionStore;
use crate::theme::palette::{Palette, SEARCH_MODAL_WIDTH, tabular_figures};
use crate::views::components::workspace_card;
use gpui_kit::assets::IconName;
use gpui_kit::base::transition;
use gpui_kit::component::{
    Disableable as _, Icon, Sizable as _, StyledExt as _,
    alert::Alert,
    button::{Button, ButtonVariants as _},
    h_flex,
    input::{Input, InputEvent, InputState},
    menu::{DropdownMenu as _, PopupMenuItem},
    spinner::Spinner,
    v_flex,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use history::SearchHistory;
use olyvo_domain::{CloudEntry, CloudPath, ExportFormat};
use std::cell::Cell;
use std::rc::Rc;

mod actions;
mod filters;
mod history;
mod results;
#[cfg(test)]
mod tests;

#[allow(unused_imports)]
pub(crate) use crate::views::export::row_from_hit;
#[allow(unused_imports)]
pub(crate) use crate::views::format::{format_epoch_utc, human_bytes as format_bytes_label};
#[allow(unused_imports)]
pub(crate) use filters::{
    DOCUMENT_EXTENSIONS, FilterChip, IMAGE_EXTENSIONS, SIZE_10MB, SIZE_100MB, VIDEO_EXTENSIONS,
    account_token, active_filter_count, chip_is_active, cleared_query, filter_pill_label,
    palette_options, query_without_token, set_account_query, toggle_chip_query,
};
#[allow(unused_imports)]
pub(crate) use results::{
    SearchRowViewModel, format_hit_parent_label, resolve_account_display,
    split_highlighted_segments,
};

/// Invoked after live parent re-listing validates a search/recent hit for copy.
/// Arguments: `(validated_parent_path, validated_live_entry, window, cx)`.
pub(crate) type SearchCopyHandler = Rc<dyn Fn(CloudPath, CloudEntry, &mut Window, &mut App)>;

/// Executes one fully implemented palette action in the shell.
pub(crate) type CommandActionHandler = Rc<dyn Fn(CommandAction, &mut Window, &mut App)>;

/// Explicit save-button intent. The shell owns the private file and defers the
/// mutation so this listener never re-enters its own entity borrow.
pub(crate) type SavedSearchHandler = Rc<dyn Fn(String, String, &mut Window, &mut App)>;

/// Invoked after live parent re-listing validates a search/recent hit for download/open.
/// Arguments: `(validated_parent_path, validated_live_entry, window, cx)`.
pub(crate) type SearchDownloadHandler = Rc<dyn Fn(CloudPath, CloudEntry, &mut Window, &mut App)>;

/// Pure focus state tracker ensuring input focus is cleared before closing the
/// search overlay or handing off to `CopySheet` (macOS Pinyin IME candidate safety).
#[derive(Debug, Clone, Default)]
pub(crate) struct SearchFocusGuard {
    input_focused: Cell<bool>,
}

impl SearchFocusGuard {
    pub(crate) fn new() -> Self {
        Self {
            input_focused: Cell::new(false),
        }
    }

    pub(crate) fn mark_focused(&self) {
        self.input_focused.set(true);
    }

    pub(crate) fn clear_for_close_or_pivot(&self) {
        self.input_focused.set(false);
    }

    /// Test-only observer for the focus invariant: production code drives the
    /// guard through `mark_focused` / `clear_for_close_or_pivot` and never needs
    /// to read it back, so the accessor is not compiled into the binary.
    #[cfg(test)]
    pub(crate) fn is_focused(&self) -> bool {
        self.input_focused.get()
    }
}

/// Centered `640px` `⌘K` global cross-cloud search modal overlay.
pub(crate) struct CommandSearchOverlay {
    store: Entity<SessionStore>,
    search_input: Entity<InputState>,
    overlay_focus: FocusHandle,
    focus_guard: SearchFocusGuard,
    mode: CommandMode,
    command_query: String,
    selected_command: usize,
    on_command: CommandActionHandler,
    on_save: SavedSearchHandler,
    on_copy: SearchCopyHandler,
    on_download: SearchDownloadHandler,
    saved_searches: Vec<SavedSearch>,
    saved_searches_ready: bool,
    saved_searches_busy: bool,
    save_pending: bool,
    /// `(success, message)`, kept inline rather than toast-only on failure.
    saved_search_notice: Option<(bool, &'static str)>,
    revalidating_key: Option<String>,
    was_open: bool,
    motion_pref: MotionPreference,
    /// Client-side chips that are not part of the query text: the folder
    /// toggle (directory rows are not indexed yet) and the open state of the
    /// account dropdown.
    folder_only: bool,
    account_menu_open: bool,
    history: SearchHistory,
    applying_history: bool,
    _subscriptions: Vec<Subscription>,
}

impl CommandSearchOverlay {
    pub(crate) fn new(
        store: Entity<SessionStore>,
        on_command: CommandActionHandler,
        on_save: SavedSearchHandler,
        on_copy: SearchCopyHandler,
        on_download: SearchDownloadHandler,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let initial_query = store.read(cx).state().search().query().to_owned();
        let search_input = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("搜索文件，或输入 > 使用快捷命令…")
                .default_value(initial_query)
        });
        let overlay_focus = cx.focus_handle();
        let focus_guard = SearchFocusGuard::new();

        let input_sub = cx.subscribe_in(
            &search_input,
            window,
            |this, input, event: &InputEvent, window, cx| match event {
                InputEvent::Focus => {
                    this.focus_guard.mark_focused();
                }
                InputEvent::Blur => {
                    this.focus_guard.clear_for_close_or_pivot();
                }
                InputEvent::Change => {
                    let value = input.read(cx).value().to_string();
                    this.mode = command_mode(&value);
                    this.selected_command = 0;
                    if this.mode == CommandMode::Commands {
                        this.command_query = command_keyword(&value).to_owned();
                        this.saved_search_notice = None;
                    } else {
                        this.command_query.clear();
                        if value != this.store.read(cx).state().search().query() {
                            this.saved_search_notice = None;
                            if !this.applying_history {
                                this.history.reset_cursor();
                            }
                            this.store.update(cx, |store, cx| {
                                store.dispatch(Command::SetSearchQuery(value), cx);
                            });
                        }
                    }
                }
                InputEvent::PressEnter { .. } => {
                    if this.mode == CommandMode::Commands {
                        let actions = filter_commands(&this.command_query);
                        if let Some(action) = selected_command(&actions, this.selected_command) {
                            this.execute_command(action, window, cx);
                        }
                        return;
                    }
                    let query = this.store.read(cx).state().search().query().to_owned();
                    this.history.record(&query);
                    let results = this.store.read(cx).state().search().results().cloned();
                    if let Some(first_hit) = results
                        .as_ref()
                        .and_then(|r| r.groups.first())
                        .and_then(|g| g.hits.first())
                        .cloned()
                    {
                        this.reveal_hit(first_hit, window, cx);
                    }
                }
            },
        );

        let store_sub = cx.observe(&store, |this, store, cx| {
            let is_open = store.read(cx).state().active_sheet() == ActiveSheet::CommandSearch;
            if this.was_open && !is_open {
                this.focus_guard.clear_for_close_or_pivot();
                this.reset_command_mode();
                this.revalidating_key = None;
                this.account_menu_open = false;
                this.saved_search_notice = None;
            }
            cx.notify();
        });

        let was_open = store.read(cx).state().active_sheet() == ActiveSheet::CommandSearch;

        Self {
            store,
            search_input,
            overlay_focus,
            focus_guard,
            mode: CommandMode::Files,
            command_query: String::new(),
            selected_command: 0,
            on_command,
            on_save,
            on_copy,
            on_download,
            saved_searches: Vec::new(),
            saved_searches_ready: false,
            saved_searches_busy: false,
            save_pending: false,
            saved_search_notice: None,
            revalidating_key: None,
            was_open,
            motion_pref: MotionPreference::System,
            folder_only: false,
            account_menu_open: false,
            history: SearchHistory::default(),
            applying_history: false,
            _subscriptions: vec![input_sub, store_sub],
        }
    }

    pub(crate) fn set_motion_pref(&mut self, pref: MotionPreference, cx: &mut Context<Self>) {
        self.motion_pref = pref;
        cx.notify();
    }

    pub(crate) fn set_saved_searches(
        &mut self,
        entries: Vec<SavedSearch>,
        ready: bool,
        busy: bool,
        cx: &mut Context<Self>,
    ) {
        self.saved_searches = entries;
        self.saved_searches_ready = ready;
        self.saved_searches_busy = busy;
        if ready && !busy {
            self.save_pending = false;
        }
        cx.notify();
    }

    pub(crate) fn finish_saved_search_save(
        &mut self,
        success: bool,
        message: &'static str,
        cx: &mut Context<Self>,
    ) {
        self.save_pending = false;
        self.saved_search_notice = Some((success, message));
        cx.notify();
    }

    fn save_current_view(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let query = self.current_query(cx);
        let duplicate = self
            .saved_searches
            .iter()
            .any(|entry| entry.query_string == query.trim());
        if !self.saved_searches_ready
            || self.saved_searches_busy
            || self.save_pending
            || query.trim().is_empty()
            || duplicate
        {
            return;
        }
        self.save_pending = true;
        self.saved_search_notice = None;
        cx.notify();
        let title = SavedSearch::suggested_title(&query);
        (self.on_save)(title, query, window, cx);
    }

    fn render_saved_search_button(&self, query: &str, cx: &mut Context<Self>) -> Button {
        let duplicate = self
            .saved_searches
            .iter()
            .any(|entry| entry.query_string == query.trim());
        let disabled = !self.saved_searches_ready
            || self.saved_searches_busy
            || self.save_pending
            || self.folder_only
            || query.trim().is_empty()
            || duplicate;
        Button::new("cmd-search-save-view")
            .ghost()
            .xsmall()
            .icon(IconName::Pin)
            .label("保存为智能视图")
            .accessibility_label("保存为智能视图")
            .tooltip(if self.folder_only {
                "文件夹筛选仅在当前 ⌘K 生效；清除该筛选后才能保存"
            } else if duplicate {
                "相同查询已保存，可在侧栏智能视图中打开"
            } else {
                "将当前查询与筛选条件保存到本机侧栏"
            })
            .disabled(disabled)
            .on_click(cx.listener(|this, _, window, cx| {
                this.save_current_view(window, cx);
            }))
    }

    /// Synchronizes an externally supplied structured query before focusing.
    pub(crate) fn open_with_query(&mut self, query: String, window: &mut Window, cx: &mut App) {
        self.reset_command_mode();
        self.search_input
            .update(cx, |input, cx| input.set_value(query, window, cx));
        self.focus_input(window, cx);
    }

    /// Focuses the search input and marks the IME focus guard active.
    pub(crate) fn focus_input(&self, window: &mut Window, cx: &mut App) {
        self.focus_guard.mark_focused();
        let handle = self.search_input.read(cx).focus_handle(cx);
        handle.focus(window, cx);
    }

    /// Explicitly blurs and clears input focus before closing the overlay or
    /// handing off to `CopySheet`, preventing macOS Chinese Pinyin IME
    /// candidate windows from lingering.
    pub(crate) fn clear_input_focus(&mut self, window: &mut Window, cx: &mut App) {
        self.focus_guard.clear_for_close_or_pivot();
        window.blur(cx);
    }

    fn close_overlay(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let query = self.current_query(cx);
        self.history.record(&query);
        self.clear_input_focus(window, cx);
        self.revalidating_key = None;
        self.account_menu_open = false;
        self.store
            .update(cx, |store, cx| store.dispatch(Command::CloseSheet, cx));
    }

    fn current_query(&self, cx: &App) -> String {
        self.store.read(cx).state().search().query().to_owned()
    }

    /// Pushes a rewritten query into the single debounced search request the
    /// palette already owns: the chips create no extra query, no extra thread
    /// and no second index handle.
    fn apply_query(&mut self, query: String, window: &mut Window, cx: &mut Context<Self>) {
        self.saved_search_notice = None;
        self.store.update(cx, |store, cx| {
            store.dispatch(Command::SetSearchQuery(query.clone()), cx);
        });
        self.search_input
            .update(cx, |input, cx| input.set_value(query, window, cx));
        // The chip row is mouse-driven; hand the caret back so typing continues.
        self.focus_input(window, cx);
    }

    fn history_step(&mut self, older: bool, window: &mut Window, cx: &mut Context<Self>) {
        if !self.current_query(cx).trim().is_empty() {
            return;
        }
        let query = if older {
            self.history.previous()
        } else {
            self.history.next()
        };
        let Some(query) = query else {
            return;
        };
        self.applying_history = true;
        self.apply_query(query, window, cx);
        self.applying_history = false;
    }

    fn render_opt_in_card(
        &self,
        snapshot: &IndexSnapshot,
        remotes: &[SidebarRemote],
        cx: &mut Context<Self>,
    ) -> Div {
        let palette = Palette::current(cx);
        if !snapshot.enabled {
            return workspace_card(&palette, px(20.)).child(
                    h_flex()
                        .w_full()
                        .items_center()
                        .gap_2()
                        .child(
                            Icon::new(IconName::Database)
                                .small()
                                .text_color(palette.accent_text),
                        )
                        .child(
                            div()
                                .text_sm()
                                .font_semibold()
                                .text_color(palette.text)
                                .child("本地文件名索引尚未开启（默认关闭）"),
                        ),
                )
                .child(
                    div()
                        .text_xs()
                        .text_color(palette.text_muted)
                        .child("为保护隐私，Olyvo 默认不创建本地索引数据库。开启后，仅在本机 0700/0600 私有目录记录已选云盘的文件名、相对路径、大小和修改时间；绝不读取文件内容、不计算哈希、不生成缩略图，也不上传任何数据。"),
                )
                .child(
                    h_flex()
                        .w_full()
                        .items_center()
                        .justify_between()
                        .gap_2()
                        .child(
                            div()
                                .text_xs()
                                .text_color(palette.text_subtle)
                                .child("随时可在设置中关闭或物理删除本地索引文件"),
                        )
                        .child(
                            Button::new("cmd-search-opt-in-enable")
                                .primary()
                                .small()
                                .icon(IconName::Check)
                                .label("开启本地文件名索引")
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.store.update(cx, |s, cx| {
                                        s.set_indexing_enabled(true, cx);
                                    });
                                    this.focus_input(window, cx);
                                })),
                        ),
                );
        }

        // Index global switch is ON, but 0 accounts are enabled for indexing yet.
        let mut card = workspace_card(&palette, px(16.))
            .child(
                h_flex()
                    .w_full()
                    .items_center()
                    .gap_2()
                    .child(
                        Icon::new(IconName::Cloud)
                            .small()
                            .text_color(palette.accent_text),
                    )
                    .child(
                        div()
                            .text_sm()
                            .font_semibold()
                            .text_color(palette.text)
                            .child("选择要纳入本地检索的云盘"),
                    ),
            )
            .child(div().text_xs().text_color(palette.text_muted).child(
                "本地索引总开关已开启。勾选需要检索的云盘即可开始只读扫描（仅拉取文件名元数据）。",
            ));

        if remotes.is_empty() {
            card = card.child(
                div()
                    .text_xs()
                    .text_color(palette.text_subtle)
                    .child("当前尚未检测到已探测通过的云盘；请先在浏览页连接云盘后再建立索引。"),
            );
        } else {
            let mut list = v_flex().w_full().gap_1p5();
            for remote in remotes {
                let raw_name = remote.raw_name.clone();
                let display = remote.display_name.clone();
                list = list.child(
                    h_flex()
                        .w_full()
                        .items_center()
                        .justify_between()
                        .gap_2()
                        .px_2p5()
                        .py_1p5()
                        .rounded(px(8.))
                        .border_1()
                        .border_color(palette.border)
                        .bg(palette.card_bg)
                        .child(
                            div()
                                .min_w_0()
                                .truncate()
                                .text_xs()
                                .font_medium()
                                .text_color(palette.text)
                                .child(SharedString::from(display)),
                        )
                        .child(
                            Button::new(SharedString::from(format!(
                                "cmd-search-enable-account-{raw_name}"
                            )))
                            .primary()
                            .xsmall()
                            .icon(IconName::RefreshCw)
                            .label("启用并扫描")
                            .on_click(cx.listener(
                                move |this, _, window, cx| {
                                    let target = raw_name.clone();
                                    this.store.update(cx, |s, cx| {
                                        s.set_account_indexing(target, true, cx);
                                        s.start_index_scan(cx);
                                    });
                                    this.focus_input(window, cx);
                                },
                            )),
                        ),
                );
            }
            card = card.child(list);
        }
        card
    }

    fn render_scanning_banner(&self, scan: &IndexScan, cx: &mut Context<Self>) -> Div {
        let palette = Palette::current(cx);
        h_flex()
            .w_full()
            .items_center()
            .justify_between()
            .gap_3()
            .px_3()
            .py_2()
            .rounded(px(8.))
            .border_1()
            .border_color(palette.accent.opacity(0.35))
            .bg(palette.accent_soft)
            .child(
                h_flex()
                    .flex_1()
                    .min_w_0()
                    .items_center()
                    .gap_2()
                    .child(Spinner::new().small())
                    .child(
                        div()
                            .min_w_0()
                            .truncate()
                            .text_xs()
                            .font_features(tabular_figures())
                            .text_color(palette.text)
                            .child(SharedString::from(format!(
                                "正在索引 {}{} · 搜索展示已提交快照",
                                scan.remote,
                                if scan.entries > 0 {
                                    format!("（已读取 {} 个文件）", scan.entries)
                                } else {
                                    String::new()
                                }
                            ))),
                    ),
            )
            .child(
                Button::new("cmd-search-cancel-scan")
                    .danger()
                    .xsmall()
                    .icon(IconName::X)
                    .label("停止索引")
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.store.update(cx, |s, cx| {
                            s.cancel_index_scan(cx);
                        });
                    })),
            )
    }

    fn render_footer(
        &self,
        snapshot: &IndexSnapshot,
        phase: IndexPhase,
        cx: &mut Context<Self>,
    ) -> Div {
        let palette = Palette::current(cx);
        h_flex()
            .w_full()
            .items_center()
            .justify_between()
            .gap_3()
            .px_4()
            .py_2p5()
            .border_t_1()
            .border_color(palette.border)
            // Same reason as the header: no full-bleed tint over the radius.
            .bg(palette.card_bg)
            .child(
                h_flex()
                    .min_w_0()
                    .items_center()
                    .gap_2()
                    .text_xs()
                    .font_features(tabular_figures())
                    .text_color(palette.text_muted)
                    .child(SharedString::from(format!(
                        "{} · 已收录 {} 个文件 · {} 个云盘已启用",
                        phase.label(),
                        snapshot.entries,
                        snapshot.enabled_count()
                    ))),
            )
            .child(
                h_flex()
                    .items_center()
                    .gap_2()
                    .child(
                        div()
                            .text_xs()
                            .text_color(palette.text_subtle)
                            .child(format!("Enter 定位首项 · Esc 关闭 ({OVERLAY_MS}ms)")),
                    )
                    .when(snapshot.enabled && snapshot.enabled_count() > 0, |this| {
                        this.child(
                            Button::new("cmd-search-trigger-scan")
                                .ghost()
                                .xsmall()
                                .icon(IconName::RefreshCw)
                                .label("更新索引")
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.store.update(cx, |s, cx| {
                                        s.start_index_scan(cx);
                                    });
                                })),
                        )
                    }),
            )
    }
}

impl Render for CommandSearchOverlay {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let (is_open, snapshot, phase, scanning, index_failure, search, remotes) = {
            let state = self.store.read(cx).state();
            (
                state.active_sheet() == ActiveSheet::CommandSearch,
                state.index_snapshot().clone(),
                state.index_phase(),
                state.scanning().cloned(),
                state.index_failure(),
                state.search().clone(),
                state.sidebar_remotes(),
            )
        };

        // Sampled on every frame — including while the overlay is closed — so
        // opening interpolates from transparent instead of adopting its target
        // on the first rendered frame. Under Reduce Motion the policy is
        // zero-length, so this resolves to exactly `1.0` in one frame and no
        // animation callback survives to fade the palette in.
        let reduce_motion = effective_reduce_motion(self.motion_pref, cx.reduce_motion());
        let appear = transition(
            "cmd-search-appear",
            if is_open { 1.0_f32 } else { 0.0_f32 },
            overlay_transition(reduce_motion),
            window,
            cx,
        );

        if !is_open {
            self.was_open = false;
            return div().id("cmd-search-hidden").into_any_element();
        }

        if !self.was_open {
            self.was_open = true;
            let current_val = self.search_input.read(cx).value().to_string();
            if current_val != search.query() {
                let q = search.query().to_owned();
                self.search_input
                    .update(cx, |input, cx| input.set_value(q, window, cx));
            }
            self.focus_input(window, cx);
        }

        let palette = Palette::current(cx);
        let query = search.query().to_owned();
        // Filter tokens are not keyword text: highlighting uses the plain part
        // so `ext:pdf` never highlights the extension inside a filename.
        let keyword = cleared_query(&query);
        let notice = search.notice();
        let result_count = search.results().map_or(0, |results| {
            results
                .groups
                .iter()
                .map(|group| group.hits.len())
                .sum::<usize>()
        });
        let first_result = search
            .results()
            .and_then(|results| results.groups.first())
            .and_then(|group| group.hits.first())
            .map(|hit| format!("{}:{}", hit.account, hit.path));
        let results_phase = transition(
            SharedString::from(format!(
                "cmd-search-results-{query}-{:?}-{result_count}-{first_result:?}",
                search.status()
            )),
            if search.status() == SearchStatus::Ready {
                1.0_f32
            } else {
                0.0_f32
            },
            micro_transition(reduce_motion),
            window,
            cx,
        );
        let export_rows = search.results().map_or_else(Vec::new, |results| {
            results
                .groups
                .iter()
                .flat_map(|group| group.hits.iter())
                .map(row_from_hit)
                .collect::<Vec<_>>()
        });

        let mut file_content = v_flex().w_full().gap_3().p_4();

        if let Some((success, message)) = self.saved_search_notice {
            let alert = if success {
                Alert::success("cmd-search-saved-view-feedback", message)
            } else {
                Alert::error("cmd-search-saved-view-feedback", message)
            };
            file_content = file_content.child(alert.title("智能视图"));
        }

        if let Some((action, failure)) = index_failure {
            file_content = file_content.child(
                h_flex()
                    .w_full()
                    .items_center()
                    .gap_2()
                    .child(
                        div().flex_1().min_w_0().child(
                            Alert::error(
                                "cmd-search-index-failure",
                                SharedString::from(action.message(failure)),
                            )
                            .title("索引操作未成功"),
                        ),
                    )
                    .child(
                        Button::new("cmd-search-dismiss-index-failure")
                            .ghost()
                            .xsmall()
                            .icon(IconName::X)
                            .label("关闭")
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.store.update(cx, |s, cx| {
                                    s.dispatch(Command::DismissIndexFailure, cx);
                                });
                            })),
                    ),
            );
        }

        if let Some(scan) = &scanning {
            file_content = file_content.child(self.render_scanning_banner(scan, cx));
        }

        if !snapshot.enabled || snapshot.enabled_count() == 0 {
            file_content = file_content.child(self.render_opt_in_card(&snapshot, &remotes, cx));
        } else {
            match search.status() {
                SearchStatus::Debouncing | SearchStatus::Loading => {
                    file_content = file_content.child(
                        h_flex()
                            .w_full()
                            .items_center()
                            .justify_center()
                            .gap_2()
                            .py_8()
                            .child(Spinner::new().small())
                            .child(
                                div()
                                    .text_sm()
                                    .text_color(palette.text_muted)
                                    .child("正在检索本地文件名索引…"),
                            ),
                    );
                }
                SearchStatus::Error => {
                    let failure = search.error().unwrap_or(IndexFailure::Database);
                    file_content = file_content.child(self.render_search_error(failure, cx));
                }
                SearchStatus::Ready => {
                    if let Some(results) = search.results() {
                        file_content = file_content.child(
                            div()
                                .opacity(results_phase)
                                .mt(px((1.0 - results_phase) * 4.0))
                                .child(self.render_results_body(results, &keyword, &remotes, cx)),
                        );
                    }
                }
                SearchStatus::Idle => {
                    file_content =
                        file_content.child(
                            v_flex()
                                .w_full()
                                .items_center()
                                .justify_center()
                                .gap_1p5()
                                .py_8()
                                .child(
                                    Icon::new(IconName::Search)
                                        .large()
                                        .text_color(palette.text_subtle),
                                )
                                .child(
                                    div()
                                        .text_sm()
                                        .text_color(palette.text_muted)
                                        .child("输入文件名的一部分即可跨云盘搜索"),
                                )
                                .child(div().text_xs().text_color(palette.text_subtle).child(
                                    "支持英文前缀与中文双字（CJK 二元组）检索 · 150ms 防抖",
                                )),
                        );
                }
            }
        }

        if let Some(notice_el) = self.render_notice_bar(notice, cx) {
            file_content = file_content.child(notice_el);
        }

        let content = if self.mode == CommandMode::Commands {
            v_flex()
                .w_full()
                .gap_3()
                .p_4()
                .child(self.render_command_body(cx))
        } else {
            file_content
        };

        let modal_card = v_flex()
            .id("cmd-search-modal-card")
            .w(SEARCH_MODAL_WIDTH)
            .max_h(px(540.))
            .rounded(px(12.))
            .border_1()
            .border_color(palette.border_strong)
            .bg(palette.card_bg)
            .overflow_hidden()
            .occlude()
            .on_mouse_down(MouseButton::Left, |_, _, cx| {
                cx.stop_propagation();
            })
            .child(
                // Top search input bar
                h_flex()
                    .w_full()
                    .items_center()
                    .gap_2()
                    .px_4()
                    .py_3()
                    .border_b_1()
                    .border_color(palette.border)
                    // Keep the card background: a full-bleed tinted strip paints
                    // square corners over the card's 12 px radius.
                    .bg(palette.card_bg)
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .on_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| {
                                match event.keystroke.key.as_str() {
                                    "up" if this.mode == CommandMode::Commands => {
                                        this.step_command_selection(false, cx);
                                        cx.stop_propagation();
                                    }
                                    "down" if this.mode == CommandMode::Commands => {
                                        this.step_command_selection(true, cx);
                                        cx.stop_propagation();
                                    }
                                    "up" if this.current_query(cx).trim().is_empty() => {
                                        this.history_step(true, window, cx);
                                        cx.stop_propagation();
                                    }
                                    "down" if this.current_query(cx).trim().is_empty() => {
                                        this.history_step(false, window, cx);
                                        cx.stop_propagation();
                                    }
                                    _ => {}
                                }
                            }))
                            .child(
                                Input::new(&self.search_input).cleanable(true).prefix(
                                    Icon::new(if self.mode == CommandMode::Commands {
                                        IconName::Command
                                    } else {
                                        IconName::Search
                                    })
                                    .small()
                                    .text_color(palette.text_muted),
                                ),
                            ),
                    )
                    .child(self.render_mode_switch(cx))
                    .when(self.mode == CommandMode::Files, |this| {
                        this.child(self.render_saved_search_button(&query, cx))
                    })
                    .when(self.mode == CommandMode::Files, |this| {
                        this.child({
                            let store = self.store.clone();
                            let rows = export_rows;
                            Button::new("cmd-search-export-list")
                                .ghost()
                                .xsmall()
                                .icon(IconName::Download)
                                .label("导出清单")
                                .accessibility_label("导出搜索结果清单")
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
                                        let label = format!(
                                            "{} {}",
                                            if save { "保存" } else { "复制" },
                                            format.label()
                                        );
                                        menu = menu.item(PopupMenuItem::new(label).on_click(
                                            move |_, _, cx| {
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
                                            },
                                        ));
                                    }
                                    menu
                                })
                        })
                    })
                    .child(
                        Button::new("cmd-search-close-btn")
                            .ghost()
                            .xsmall()
                            .icon(IconName::X)
                            .label("Esc")
                            .tooltip("关闭跨云搜索并释放输入法焦点")
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.close_overlay(window, cx);
                            })),
                    ),
            )
            .when(
                self.mode == CommandMode::Files && snapshot.enabled && snapshot.enabled_count() > 0,
                |this| {
                    this.child(self.render_filter_row(
                        &snapshot,
                        search.results(),
                        &remotes,
                        &query,
                        cx,
                    ))
                },
            )
            .child(
                div()
                    .id("cmd-search-scroll-body")
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .overflow_y_scroll()
                    .child(content),
            )
            .child(if self.mode == CommandMode::Commands {
                self.render_command_footer(cx)
            } else {
                self.render_footer(&snapshot, phase, cx)
            })
            .opacity(appear)
            .mt(px((1.0 - appear) * 8.0));

        div()
            .id("cmd-search-scrim")
            .track_focus(&self.overlay_focus)
            .absolute()
            .inset_0()
            .flex()
            .items_start()
            .justify_center()
            .pt(px(72.))
            .bg(palette.scrim)
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, window, cx| {
                    this.close_overlay(window, cx);
                }),
            )
            .on_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| {
                if event.keystroke.key == "escape" {
                    this.close_overlay(window, cx);
                }
            }))
            .child(modal_card)
            .into_any_element()
    }
}
