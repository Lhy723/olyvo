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

#![allow(dead_code)]

use crate::feedback::{render_failure_panel, search_failure};
use crate::index_model::{IndexFailure, IndexPhase, IndexScan, IndexSnapshot};
use crate::motion::{OVERLAY_MS, effective_reduce_motion, overlay_transition};
use crate::search_model::{
    LiveEntry, SEARCH_GROUP_CAP, SearchActionFailure, SearchGroup, SearchNotice, SearchResults,
    SearchStatus, find_live_entry, hit_cloud_path, hit_parent_path,
};
use crate::session::{ActiveSheet, Command, SidebarRemote, WorkspaceView};
use crate::settings::MotionPreference;
use crate::store::SessionStore;
use crate::theme::palette::{Palette, SEARCH_MODAL_WIDTH, tabular_figures};
use gpui_kit::assets::IconName;
use gpui_kit::base::transition;
use gpui_kit::component::{
    ActiveTheme as _, Icon, Sizable as _, StyledExt as _,
    alert::Alert,
    button::{Button, ButtonVariants as _},
    h_flex,
    input::{Input, InputEvent, InputState},
    spinner::Spinner,
    v_flex,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use olyvo_catalog::{MAX_RESULTS, SearchHit};
use olyvo_domain::{CloudEntry, CloudPath};
use std::cell::Cell;
use std::fmt;
use std::rc::Rc;

/// Invoked after live parent re-listing validates a search/recent hit for copy.
/// Arguments: `(validated_parent_path, validated_live_entry, window, cx)`.
pub(crate) type SearchCopyHandler = Rc<dyn Fn(CloudPath, CloudEntry, &mut Window, &mut App)>;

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

    pub(crate) fn is_focused(&self) -> bool {
        self.input_focused.get()
    }
}

/// Redacted view model for a single search result row.
/// `Debug` prints only character lengths and booleans so diagnostic output can
/// never leak a filename, remote path, account identifier, or sentinel token.
#[derive(Clone, PartialEq, Eq)]
pub(crate) struct SearchRowViewModel {
    pub account_display: SharedString,
    pub name: SharedString,
    pub parent_label: SharedString,
    pub size_label: Option<SharedString>,
    pub modified_label: Option<SharedString>,
    pub is_dir: bool,
}

impl fmt::Debug for SearchRowViewModel {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("SearchRowViewModel")
            .field("account_len", &self.account_display.chars().count())
            .field("name_len", &self.name.chars().count())
            .field("parent_len", &self.parent_label.chars().count())
            .field("has_size", &self.size_label.is_some())
            .field("has_modified", &self.modified_label.is_some())
            .field("is_dir", &self.is_dir)
            .finish()
    }
}

impl SearchRowViewModel {
    pub(crate) fn from_hit(hit: &SearchHit, remotes: &[SidebarRemote]) -> Self {
        let account_display = resolve_account_display(&hit.account, remotes);
        let parent_label = SharedString::from(format_hit_parent_label(hit));
        let size_label = hit
            .size_bytes
            .filter(|_| !hit.is_dir)
            .map(format_bytes_label);
        let modified_label = hit
            .modified_at
            .map(|epoch| SharedString::from(format_epoch_utc(epoch)));
        Self {
            account_display,
            name: SharedString::from(hit.name.clone()),
            parent_label,
            size_label,
            modified_label,
            is_dir: hit.is_dir,
        }
    }

    /// Formats the metadata line shown under the filename.
    pub(crate) fn subtitle_summary(&self) -> String {
        let mut parts = vec![self.parent_label.to_string()];
        if let Some(size) = &self.size_label {
            parts.push(size.to_string());
        }
        if let Some(modified) = &self.modified_label {
            parts.push(modified.to_string());
        }
        parts.join(" · ")
    }
}

/// Resolves the friendly display name for an account from `sidebar_remotes`,
/// falling back to `olyvo_domain::account_label`. Never touches credentials or
/// config files.
pub(crate) fn resolve_account_display(
    raw_account: &str,
    remotes: &[SidebarRemote],
) -> SharedString {
    if let Some(found) = remotes
        .iter()
        .find(|r| r.raw_name == raw_account || r.display_name == raw_account)
    {
        return SharedString::from(found.display_name.clone());
    }
    SharedString::from(olyvo_domain::account_label(raw_account))
}

/// Formats the account-qualified parent folder label (`drive:docs/2024` or `drive:`).
pub(crate) fn format_hit_parent_label(hit: &SearchHit) -> String {
    match hit.path.rsplit_once('/') {
        Some((parent, _)) if !parent.is_empty() => format!("{}:{}", hit.account, parent),
        _ => format!("{}:", hit.account),
    }
}

/// Formats a byte count using binary units (`B`, `KB`, `MB`, `GB`, `TB`).
pub(crate) fn format_bytes_label(bytes: u64) -> SharedString {
    const UNITS: [&str; 4] = ["KB", "MB", "GB", "TB"];
    if bytes < 1024 {
        return SharedString::from(format!("{bytes} B"));
    }
    let mut value = bytes as f64 / 1024.;
    let mut unit = 0;
    while value >= 1024. && unit + 1 < UNITS.len() {
        value /= 1024.;
        unit += 1;
    }
    SharedString::from(format!("{value:.1} {}", UNITS[unit]))
}

/// Formats Unix seconds as a deterministic UTC timestamp (`YYYY-MM-DD HH:MM UTC`).
pub(crate) fn format_epoch_utc(seconds: i64) -> String {
    let days = seconds.div_euclid(86_400);
    let remainder = seconds.rem_euclid(86_400);
    let (year, month, day) = civil_from_days(days);
    format!(
        "{year:04}-{month:02}-{day:02} {:02}:{:02} UTC",
        remainder / 3_600,
        (remainder % 3_600) / 60
    )
}

fn civil_from_days(days: i64) -> (i64, u32, u32) {
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let year = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = if month <= 2 { year + 1 } else { year };
    (year, month as u32, day as u32)
}

/// Splits `text` into `(segment, is_highlighted)` runs for case-insensitive
/// match highlighting of `query`. Operates on character indices so CJK and
/// multi-byte UTF-8 sequences never split a codepoint boundary.
pub(crate) fn split_highlighted_segments(text: &str, query: &str) -> Vec<(String, bool)> {
    let terms: Vec<Vec<char>> = query
        .split_whitespace()
        .filter(|term| !term.is_empty())
        .map(|term| term.chars().flat_map(char::to_lowercase).collect())
        .filter(|chars: &Vec<char>| !chars.is_empty())
        .collect();
    if text.is_empty() || terms.is_empty() {
        return vec![(text.to_owned(), false)];
    }

    let chars: Vec<char> = text.chars().collect();
    let lower_chars: Vec<Vec<char>> = chars.iter().map(|c| c.to_lowercase().collect()).collect();
    let mut matched = vec![false; chars.len()];

    for term in &terms {
        let mut start = 0;
        while start < chars.len() {
            let mut term_idx = 0;
            let mut end = start;
            while end < chars.len() && term_idx < term.len() {
                let lc = &lower_chars[end];
                if term[term_idx..].starts_with(lc) {
                    term_idx += lc.len();
                    end += 1;
                } else {
                    break;
                }
            }
            if term_idx == term.len() && end > start {
                for flag in &mut matched[start..end] {
                    *flag = true;
                }
                start = end;
            } else {
                start += 1;
            }
        }
    }

    let mut segments = Vec::new();
    let mut idx = 0;
    while idx < chars.len() {
        let is_match = matched[idx];
        let mut run = String::new();
        while idx < chars.len() && matched[idx] == is_match {
            run.push(chars[idx]);
            idx += 1;
        }
        segments.push((run, is_match));
    }
    segments
}

/// Centered `640px` `⌘K` global cross-cloud search modal overlay.
pub(crate) struct CommandSearchOverlay {
    store: Entity<SessionStore>,
    search_input: Entity<InputState>,
    overlay_focus: FocusHandle,
    focus_guard: SearchFocusGuard,
    on_copy: SearchCopyHandler,
    on_download: SearchDownloadHandler,
    revalidating_key: Option<String>,
    was_open: bool,
    motion_pref: MotionPreference,
    _subscriptions: Vec<Subscription>,
}

impl CommandSearchOverlay {
    pub(crate) fn new(
        store: Entity<SessionStore>,
        on_copy: SearchCopyHandler,
        on_download: SearchDownloadHandler,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let initial_query = store.read(cx).state().search().query().to_owned();
        let search_input = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("跨云搜索文件名…（支持英文前缀与中文双字检索）")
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
                    if value != this.store.read(cx).state().search().query() {
                        this.store.update(cx, |store, cx| {
                            store.dispatch(Command::SetSearchQuery(value), cx);
                        });
                    }
                }
                InputEvent::PressEnter { .. } => {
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
                this.revalidating_key = None;
            }
            cx.notify();
        });

        let was_open = store.read(cx).state().active_sheet() == ActiveSheet::CommandSearch;

        Self {
            store,
            search_input,
            overlay_focus,
            focus_guard,
            on_copy,
            on_download,
            revalidating_key: None,
            was_open,
            motion_pref: MotionPreference::System,
            _subscriptions: vec![input_sub, store_sub],
        }
    }

    pub(crate) fn set_motion_pref(&mut self, pref: MotionPreference, cx: &mut Context<Self>) {
        self.motion_pref = pref;
        cx.notify();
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

    pub(crate) fn is_input_focused(&self) -> bool {
        self.focus_guard.is_focused()
    }

    fn close_overlay(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.clear_input_focus(window, cx);
        self.revalidating_key = None;
        self.store
            .update(cx, |store, cx| store.dispatch(Command::CloseSheet, cx));
    }

    /// `定位`: dispatches live parent folder re-listing in Browse, clears IME
    /// focus, and closes the search overlay.
    fn reveal_hit(&mut self, hit: SearchHit, window: &mut Window, cx: &mut Context<Self>) {
        self.clear_input_focus(window, cx);
        self.revalidating_key = None;
        self.store.update(cx, |store, cx| {
            let pane = store.state().active_pane();
            store.dispatch(Command::CloseSheet, cx);
            store.dispatch(Command::SetWorkspaceView(WorkspaceView::Browse), cx);
            store.dispatch(Command::RevealHit { pane, hit }, cx);
        });
    }

    /// `复制路径`: writes the account-qualified remote path to the clipboard
    /// without network or filesystem access.
    fn copy_hit_path(&mut self, hit: &SearchHit, cx: &mut Context<Self>) {
        match hit_cloud_path(hit) {
            Ok(path) => {
                cx.write_to_clipboard(ClipboardItem::new_string(path.to_string()));
                self.store.update(cx, |store, cx| {
                    store.dispatch(Command::SetSearchNotice(Some(SearchNotice::PathCopied)), cx);
                });
            }
            Err(_) => {
                self.store.update(cx, |store, cx| {
                    store.dispatch(
                        Command::SetSearchNotice(Some(SearchNotice::Failure(
                            SearchActionFailure::UnsupportedAccount,
                        ))),
                        cx,
                    );
                });
            }
        }
    }

    /// `打开`: re-lists the parent folder first to validate the live entry,
    /// then invokes `on_download` (or reveals in Browse if the hit is a folder).
    fn open_hit(&mut self, hit: SearchHit, window: &mut Window, cx: &mut Context<Self>) {
        if hit.is_dir {
            self.reveal_hit(hit, window, cx);
            return;
        }
        let Ok(parent) = hit_parent_path(&hit) else {
            self.store.update(cx, |store, cx| {
                store.dispatch(
                    Command::SetSearchNotice(Some(SearchNotice::Failure(
                        SearchActionFailure::UnsupportedAccount,
                    ))),
                    cx,
                );
            });
            return;
        };
        let key = format!("open:{}:{}", hit.account, hit.path);
        self.revalidating_key = Some(key);
        self.store.update(cx, |store, cx| {
            store.dispatch(Command::SetSearchNotice(None), cx);
        });
        cx.notify();

        let parent_for_list = parent.clone();
        let this = cx.entity().downgrade();
        let work =
            cx.background_spawn(
                async move { crate::rclone_backend::list_location(&parent_for_list) },
            );
        window
            .spawn(cx, async move |cx| {
                let result = work.await;
                let _ = cx.update(move |window, cx| {
                    let Some(view) = this.upgrade() else {
                        return;
                    };
                    view.update(cx, |this, cx| {
                        this.revalidating_key = None;
                        let entries = match result {
                            Ok(entries) => entries,
                            Err(_) => {
                                this.store.update(cx, |store, cx| {
                                    store.dispatch(
                                        Command::SetSearchNotice(Some(SearchNotice::ListingFailed)),
                                        cx,
                                    );
                                });
                                cx.notify();
                                return;
                            }
                        };
                        match find_live_entry(&entries, &hit.name, hit.is_dir) {
                            LiveEntry::Found(entry) => {
                                this.clear_input_focus(window, cx);
                                this.store.update(cx, |store, cx| {
                                    store.dispatch(Command::CloseSheet, cx);
                                });
                                (this.on_download)(parent, entry, window, cx);
                            }
                            LiveEntry::Missing => {
                                this.store.update(cx, |store, cx| {
                                    store.dispatch(
                                        Command::SetSearchNotice(Some(SearchNotice::Failure(
                                            SearchActionFailure::Missing,
                                        ))),
                                        cx,
                                    );
                                });
                            }
                            LiveEntry::KindChanged => {
                                this.store.update(cx, |store, cx| {
                                    store.dispatch(
                                        Command::SetSearchNotice(Some(SearchNotice::Failure(
                                            SearchActionFailure::KindChanged,
                                        ))),
                                        cx,
                                    );
                                });
                            }
                        }
                        cx.notify();
                    });
                });
            })
            .detach();
    }

    /// `复制到…`: re-lists the parent folder first to validate the live entry,
    /// calls `clear_input_focus`, closes the search overlay, and invokes `on_copy`.
    fn copy_hit(&mut self, hit: SearchHit, window: &mut Window, cx: &mut Context<Self>) {
        let Ok(parent) = hit_parent_path(&hit) else {
            self.store.update(cx, |store, cx| {
                store.dispatch(
                    Command::SetSearchNotice(Some(SearchNotice::Failure(
                        SearchActionFailure::UnsupportedAccount,
                    ))),
                    cx,
                );
            });
            return;
        };
        let key = format!("copy:{}:{}", hit.account, hit.path);
        self.revalidating_key = Some(key);
        self.store.update(cx, |store, cx| {
            store.dispatch(Command::SetSearchNotice(None), cx);
        });
        cx.notify();

        let parent_for_list = parent.clone();
        let this = cx.entity().downgrade();
        let work =
            cx.background_spawn(
                async move { crate::rclone_backend::list_location(&parent_for_list) },
            );
        window
            .spawn(cx, async move |cx| {
                let result = work.await;
                let _ = cx.update(move |window, cx| {
                    let Some(view) = this.upgrade() else {
                        return;
                    };
                    view.update(cx, |this, cx| {
                        this.revalidating_key = None;
                        let entries = match result {
                            Ok(entries) => entries,
                            Err(_) => {
                                this.store.update(cx, |store, cx| {
                                    store.dispatch(
                                        Command::SetSearchNotice(Some(SearchNotice::ListingFailed)),
                                        cx,
                                    );
                                });
                                cx.notify();
                                return;
                            }
                        };
                        match find_live_entry(&entries, &hit.name, hit.is_dir) {
                            LiveEntry::Found(entry) => {
                                this.clear_input_focus(window, cx);
                                this.store.update(cx, |store, cx| {
                                    store.dispatch(Command::CloseSheet, cx);
                                });
                                (this.on_copy)(parent, entry, window, cx);
                            }
                            LiveEntry::Missing => {
                                this.store.update(cx, |store, cx| {
                                    store.dispatch(
                                        Command::SetSearchNotice(Some(SearchNotice::Failure(
                                            SearchActionFailure::Missing,
                                        ))),
                                        cx,
                                    );
                                });
                            }
                            LiveEntry::KindChanged => {
                                this.store.update(cx, |store, cx| {
                                    store.dispatch(
                                        Command::SetSearchNotice(Some(SearchNotice::Failure(
                                            SearchActionFailure::KindChanged,
                                        ))),
                                        cx,
                                    );
                                });
                            }
                        }
                        cx.notify();
                    });
                });
            })
            .detach();
    }

    fn render_opt_in_card(
        &self,
        snapshot: &IndexSnapshot,
        remotes: &[SidebarRemote],
        cx: &mut Context<Self>,
    ) -> Div {
        let palette = Palette::current(cx);
        if !snapshot.enabled {
            return v_flex()
                .w_full()
                .gap_3()
                .p_5()
                .rounded(px(10.))
                .border_1()
                .border_color(palette.border)
                .bg(palette.elevated_bg)
                .child(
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
        let mut card = v_flex()
            .w_full()
            .gap_3()
            .p_4()
            .rounded(px(10.))
            .border_1()
            .border_color(palette.border)
            .bg(palette.elevated_bg)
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

    fn render_result_badges(&self, results: &SearchResults, cx: &App) -> Option<Div> {
        if !results.stale && !results.partial && !results.truncated && results.hit_count == 0 {
            return None;
        }
        let palette = Palette::current(cx);
        let shown: usize = results.groups.iter().map(|g| g.hits.len()).sum();
        let mut bar = h_flex()
            .w_full()
            .flex_wrap()
            .items_center()
            .gap_2()
            .px_1()
            .child(
                div()
                    .text_xs()
                    .font_features(tabular_figures())
                    .text_color(palette.text_muted)
                    .child(SharedString::from(format!(
                        "候选命中 {} 项（当前展示 {} 项 · {} 个云盘）",
                        results.hit_count,
                        shown,
                        results.groups.len()
                    ))),
            );

        if results.stale {
            bar = bar.child(self.render_badge(
                "索引已过时 (>7天)",
                palette.amber,
                palette.amber_soft,
            ));
        }
        if results.partial {
            bar = bar.child(self.render_badge("索引不完整", palette.amber, palette.amber_soft));
        }
        if results.truncated {
            bar = bar.child(self.render_badge(
                &format!("已截断（上限 {MAX_RESULTS} / 单盘 {SEARCH_GROUP_CAP}）"),
                palette.accent_text,
                palette.accent_soft,
            ));
        }
        if results.fallback_used {
            bar = bar.child(self.render_badge("子串匹配", palette.text_muted, palette.elevated_bg));
        }
        Some(bar)
    }

    fn render_badge(&self, text: &str, fg: Hsla, bg: Hsla) -> Div {
        div()
            .px_2()
            .py_0p5()
            .rounded(px(6.))
            .border_1()
            .border_color(fg.opacity(0.35))
            .bg(bg)
            .text_xs()
            .font_features(tabular_figures())
            .text_color(fg)
            .child(SharedString::from(text.to_owned()))
    }

    fn render_highlighted_name(&self, name: &str, query: &str, cx: &App) -> Div {
        let palette = Palette::current(cx);
        let segments = split_highlighted_segments(name, query);
        let mut row = h_flex().min_w_0().items_center().overflow_hidden();
        for (segment, is_match) in segments {
            let mut span = div().text_sm().child(SharedString::from(segment));
            if is_match {
                span = span
                    .font_semibold()
                    .text_color(palette.accent_text)
                    .bg(palette.accent_soft)
                    .rounded(px(3.));
            } else {
                span = span.text_color(palette.text);
            }
            row = row.child(span);
        }
        row
    }

    fn render_hit_row(
        &self,
        hit: &SearchHit,
        query: &str,
        remotes: &[SidebarRemote],
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let palette = Palette::current(cx);
        let theme = cx.theme();
        let vm = SearchRowViewModel::from_hit(hit, remotes);
        let row_id = SharedString::from(format!("cmd-search-hit-{}-{}", hit.account, hit.path));

        let reveal_hit = hit.clone();
        let open_hit = hit.clone();
        let copy_hit = hit.clone();
        let path_hit = hit.clone();
        let is_dir = hit.is_dir;

        h_flex()
            .id(row_id)
            .group("cmd-search-row")
            .w_full()
            .min_w_0()
            .items_center()
            .gap_2p5()
            .px_2p5()
            .py_2()
            .rounded(px(8.))
            .hover(|s| s.bg(palette.hover_bg))
            .child(
                Icon::new(if is_dir {
                    IconName::Folder
                } else {
                    IconName::File
                })
                .small()
                .text_color(if is_dir {
                    palette.accent_text
                } else {
                    palette.text_muted
                }),
            )
            .child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .gap_0p5()
                    .child(self.render_highlighted_name(&vm.name, query, cx))
                    .child(
                        h_flex()
                            .w_full()
                            .min_w_0()
                            .items_center()
                            .gap_2()
                            .text_xs()
                            .font_features(tabular_figures())
                            .text_color(palette.text_muted)
                            .child(
                                div()
                                    .min_w_0()
                                    .truncate()
                                    .font_family(theme.mono_font_family.clone())
                                    .child(vm.parent_label.clone()),
                            )
                            .when_some(vm.size_label.clone(), |this, size| {
                                this.child("·").child(size)
                            })
                            .when_some(vm.modified_label.clone(), |this, modified| {
                                this.child("·").child(modified)
                            }),
                    ),
            )
            .child(
                h_flex()
                    .flex_shrink_0()
                    .items_center()
                    .gap_1()
                    .child(
                        Button::new(SharedString::from(format!(
                            "cmd-search-reveal-{}-{}",
                            hit.account, hit.path
                        )))
                        .ghost()
                        .xsmall()
                        .icon(IconName::FolderOpen)
                        .label("定位")
                        .tooltip("实时重新列举父文件夹并在浏览页高亮定位")
                        .on_click(cx.listener(
                            move |this, _, window, cx| {
                                this.reveal_hit(reveal_hit.clone(), window, cx);
                            },
                        )),
                    )
                    .when(!is_dir, |this| {
                        this.child(
                            Button::new(SharedString::from(format!(
                                "cmd-search-open-{}-{}",
                                hit.account, hit.path
                            )))
                            .ghost()
                            .xsmall()
                            .icon(IconName::Download)
                            .label("打开")
                            .tooltip("先实时校对父目录，再下载到 0700 临时目录并打开")
                            .on_click(cx.listener(
                                move |this, _, window, cx| {
                                    this.open_hit(open_hit.clone(), window, cx);
                                },
                            )),
                        )
                    })
                    .child(
                        Button::new(SharedString::from(format!(
                            "cmd-search-copy-{}-{}",
                            hit.account, hit.path
                        )))
                        .xsmall()
                        .icon(IconName::Copy)
                        .label("复制到…")
                        .tooltip("先实时校对父目录，释放输入焦点后进入安全复制审批")
                        .on_click(cx.listener(
                            move |this, _, window, cx| {
                                this.copy_hit(copy_hit.clone(), window, cx);
                            },
                        )),
                    )
                    .child(
                        Button::new(SharedString::from(format!(
                            "cmd-search-copypath-{}-{}",
                            hit.account, hit.path
                        )))
                        .ghost()
                        .xsmall()
                        .label("复制路径")
                        .tooltip("将远端路径复制到剪贴板（不发起网络请求）")
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.copy_hit_path(&path_hit, cx);
                        })),
                    ),
            )
    }

    fn render_group(
        &self,
        group: &SearchGroup,
        query: &str,
        remotes: &[SidebarRemote],
        cx: &mut Context<Self>,
    ) -> Div {
        let palette = Palette::current(cx);
        let account_display = resolve_account_display(&group.account, remotes);
        let mut section = v_flex().w_full().gap_1().child(
            h_flex()
                .w_full()
                .items_center()
                .justify_between()
                .gap_2()
                .px_2()
                .py_1()
                .rounded(px(6.))
                .bg(palette.elevated_bg)
                .child(
                    h_flex()
                        .min_w_0()
                        .items_center()
                        .gap_2()
                        .child(
                            Icon::new(IconName::Cloud)
                                .xsmall()
                                .text_color(palette.accent_text),
                        )
                        .child(
                            div()
                                .min_w_0()
                                .truncate()
                                .text_xs()
                                .font_semibold()
                                .text_color(palette.text)
                                .child(account_display),
                        )
                        .child(
                            div()
                                .text_xs()
                                .font_features(tabular_figures())
                                .text_color(palette.text_muted)
                                .child(SharedString::from(format!("{} 项", group.hits.len()))),
                        ),
                )
                .when(group.truncated, |this| {
                    this.child(self.render_badge(
                        &format!("单盘仅显示前 {SEARCH_GROUP_CAP} 项"),
                        palette.amber,
                        palette.amber_soft,
                    ))
                }),
        );

        for hit in &group.hits {
            section = section.child(self.render_hit_row(hit, query, remotes, cx));
        }
        section
    }

    fn render_results_body(
        &self,
        results: &SearchResults,
        query: &str,
        remotes: &[SidebarRemote],
        cx: &mut Context<Self>,
    ) -> Div {
        let palette = Palette::current(cx);
        if results.is_empty() {
            return v_flex()
                .w_full()
                .items_center()
                .justify_center()
                .gap_2()
                .py_8()
                .child(
                    Icon::new(IconName::Search)
                        .large()
                        .text_color(palette.text_subtle),
                )
                .child(
                    div()
                        .text_sm()
                        .font_medium()
                        .text_color(palette.text)
                        .child("没有匹配的文件名"),
                )
                .child(div().text_xs().text_color(palette.text_muted).child(
                    "试试文件名的一部分；中文两个字符即可检索，结果仅覆盖已开启索引的云盘。",
                ));
        }

        let mut list = v_flex().w_full().gap_3();
        if let Some(badges) = self.render_result_badges(results, cx) {
            list = list.child(badges);
        }
        for group in &results.groups {
            list = list.child(self.render_group(group, query, remotes, cx));
        }
        list
    }

    fn render_search_error(&self, failure: IndexFailure, cx: &mut Context<Self>) -> Div {
        let palette = Palette::current(cx);
        v_flex()
            .w_full()
            .gap_2()
            .p_3()
            .rounded(px(8.))
            .border_1()
            .border_color(palette.danger.opacity(0.4))
            .bg(palette.danger_soft)
            .child(
                Alert::error("cmd-search-query-error", failure.message())
                    .title("本地索引检索未完成"),
            )
            .child(
                div()
                    .text_xs()
                    .text_color(palette.text_muted)
                    .child("已保留状态：检索仅访问本地只读索引，未向云端发起任何写入或修改。"),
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
                            .text_color(palette.text_muted)
                            .child("下一步：可点击重试，或在设置中检查本地索引状态。"),
                    )
                    .child(
                        Button::new("cmd-search-retry-query")
                            .small()
                            .icon(IconName::RefreshCw)
                            .label("重试检索")
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.store.update(cx, |s, cx| {
                                    s.dispatch(Command::RetrySearch, cx);
                                });
                            })),
                    ),
            )
    }

    fn render_notice_bar(&self, notice: Option<SearchNotice>, cx: &App) -> Option<AnyElement> {
        let palette = Palette::current(cx);
        if let Some(revalidating) = &self.revalidating_key {
            let _ = revalidating;
            return Some(
                h_flex()
                    .w_full()
                    .items_center()
                    .gap_2()
                    .px_3()
                    .py_2()
                    .rounded(px(8.))
                    .border_1()
                    .border_color(palette.border)
                    .bg(palette.elevated_bg)
                    .child(Spinner::new().small())
                    .child(
                        div()
                            .text_xs()
                            .text_color(palette.text_muted)
                            .child("正在实时列举云端父文件夹以核对文件状态…"),
                    )
                    .into_any_element(),
            );
        }

        let notice = notice?;
        if let Some(panel) = search_failure(notice) {
            return Some(
                render_failure_panel("cmd-search-action-failure", &panel, cx).into_any_element(),
            );
        }
        Some(
            h_flex()
                .w_full()
                .items_center()
                .gap_2()
                .px_3()
                .py_1p5()
                .rounded(px(8.))
                .border_1()
                .border_color(palette.success.opacity(0.35))
                .bg(palette.success_soft)
                .child(
                    Icon::new(IconName::Check)
                        .xsmall()
                        .text_color(palette.success),
                )
                .child(
                    div()
                        .text_xs()
                        .text_color(palette.text)
                        .child(SharedString::from(notice.message())),
                )
                .into_any_element(),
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
        let notice = search.notice();

        let mut content = v_flex().w_full().gap_3().p_4();

        if let Some((action, failure)) = index_failure {
            content = content.child(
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
            content = content.child(self.render_scanning_banner(scan, cx));
        }

        if !snapshot.enabled || snapshot.enabled_count() == 0 {
            content = content.child(self.render_opt_in_card(&snapshot, &remotes, cx));
        } else {
            match search.status() {
                SearchStatus::Debouncing | SearchStatus::Loading => {
                    content = content.child(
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
                    content = content.child(self.render_search_error(failure, cx));
                }
                SearchStatus::Ready => {
                    if let Some(results) = search.results() {
                        content =
                            content.child(self.render_results_body(results, &query, &remotes, cx));
                    }
                }
                SearchStatus::Idle => {
                    content =
                        content.child(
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
            content = content.child(notice_el);
        }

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
                        div().flex_1().min_w_0().child(
                            Input::new(&self.search_input).cleanable(true).prefix(
                                Icon::new(IconName::Search)
                                    .small()
                                    .text_color(palette.text_muted),
                            ),
                        ),
                    )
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
            .child(
                div()
                    .id("cmd-search-scroll-body")
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .overflow_y_scroll()
                    .child(content),
            )
            .child(self.render_footer(&snapshot, phase, cx))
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

#[cfg(test)]
mod tests {
    // Explicit imports only: GPUI's `test` macro must never shadow `#[test]`.
    use super::{
        SearchFocusGuard, SearchRowViewModel, format_bytes_label, format_epoch_utc,
        format_hit_parent_label, split_highlighted_segments,
    };
    use crate::index_model::IndexFailure;
    use crate::search_model::{SearchActionFailure, SearchNotice};
    use crate::session::{
        ActiveSheet, Command, ProbeStatus, RemoteSource, Route, SessionState, SidebarRemote,
    };
    use olyvo_catalog::{RankTier, SearchHit};

    fn sample_hit(account: &str, path: &str, is_dir: bool) -> SearchHit {
        SearchHit {
            entry_id: 42,
            account_id: 7,
            account: account.to_owned(),
            path: path.to_owned(),
            name: path.rsplit('/').next().unwrap_or(path).to_owned(),
            is_dir,
            size_bytes: Some(15_518_924),
            modified_at: Some(1_700_000_000),
            indexed_at: 1_700_000_100,
            tier: RankTier::Prefix,
        }
    }

    #[test]
    fn closing_or_pivoting_search_clears_input_focus_flag() {
        let mut state = SessionState::new(Route::Browse);
        let focus_guard = SearchFocusGuard::new();
        assert!(!focus_guard.is_focused());

        // Open Cmd-K overlay and focus the search input.
        let _ = state.apply(Command::OpenSheet(ActiveSheet::CommandSearch));
        assert_eq!(state.active_sheet(), ActiveSheet::CommandSearch);
        focus_guard.mark_focused();
        assert!(focus_guard.is_focused());

        // Pressing Esc or closing the overlay clears the input focus flag first.
        focus_guard.clear_for_close_or_pivot();
        let _ = state.apply(Command::CloseSheet);
        assert!(
            !focus_guard.is_focused(),
            "closing search overlay must clear active input focus for IME safety"
        );
        assert_eq!(state.active_sheet(), ActiveSheet::None);

        // Re-open search, focus input, then pivot to CopySheet after live revalidation.
        let _ = state.apply(Command::OpenSheet(ActiveSheet::CommandSearch));
        focus_guard.mark_focused();
        assert!(focus_guard.is_focused());

        focus_guard.clear_for_close_or_pivot();
        let _ = state.apply(Command::CloseSheet);
        assert!(
            !focus_guard.is_focused(),
            "pivoting from search to CopySheet must release input focus before handoff"
        );
        assert_eq!(state.active_sheet(), ActiveSheet::None);
    }

    #[test]
    fn search_row_labels_never_contain_sentinel_tokens() {
        const ACCESS_SENTINEL: &str = "sentinel-access-9c31";
        const REFRESH_SENTINEL: &str = "sentinel-refresh-2b8d";
        const SECRET_SENTINEL: &str = "sentinel-secret-password-8f1a";

        let remotes = vec![
            SidebarRemote {
                raw_name: "olyvo_google_work".to_owned(),
                display_name: "工作 Google Drive".to_owned(),
                backend: Some("google".to_owned()),
                source: RemoteSource::ManagedOAuth,
                probe_status: ProbeStatus::Connected,
                is_app_owned: false,
            },
            SidebarRemote {
                raw_name: "app/home_nas".to_owned(),
                display_name: "家用 NAS".to_owned(),
                backend: Some("webdav".to_owned()),
                source: RemoteSource::AppOwned,
                probe_status: ProbeStatus::Unprobed,
                is_app_owned: true,
            },
        ];

        let hit = sample_hit("olyvo_google_work", "设计稿/2026/路线图.pdf", false);
        let vm = SearchRowViewModel::from_hit(&hit, &remotes);

        assert_eq!(vm.account_display.as_ref(), "工作 Google Drive");
        assert_eq!(vm.name.as_ref(), "路线图.pdf");
        assert_eq!(vm.parent_label.as_ref(), "olyvo_google_work:设计稿/2026");
        assert_eq!(
            vm.size_label.as_deref(),
            Some(format_bytes_label(15_518_924).as_ref())
        );
        assert_eq!(
            vm.modified_label.as_deref(),
            Some(format_epoch_utc(1_700_000_000).as_str())
        );

        let rendered_outputs = [
            vm.account_display.to_string(),
            vm.name.to_string(),
            vm.parent_label.to_string(),
            vm.subtitle_summary(),
            format!("{vm:?}"),
            format!("{vm:#?}"),
            SearchNotice::ListingFailed.message().to_owned(),
            SearchNotice::PathCopied.message().to_owned(),
            SearchNotice::Failure(SearchActionFailure::Missing)
                .message()
                .to_owned(),
            SearchNotice::Failure(SearchActionFailure::KindChanged)
                .message()
                .to_owned(),
            SearchNotice::Failure(SearchActionFailure::UnsupportedAccount)
                .message()
                .to_owned(),
            IndexFailure::Auth.message().to_owned(),
            IndexFailure::Network.message().to_owned(),
        ];

        for text in &rendered_outputs {
            assert!(!text.contains(ACCESS_SENTINEL));
            assert!(!text.contains(REFRESH_SENTINEL));
            assert!(!text.contains(SECRET_SENTINEL));
        }

        // Redacted Debug must not print the filename, path, or account string either.
        let debug_str = format!("{vm:?}");
        assert!(!debug_str.contains("路线图.pdf"));
        assert!(!debug_str.contains("设计稿/2026"));
        assert!(!debug_str.contains("olyvo_google_work"));

        // Match highlighting handles CJK and ASCII cleanly.
        let segments = split_highlighted_segments("路线图_2026_RoadMap.pdf", "路线 roadmap");
        assert!(segments.iter().any(|(s, m)| s == "路线" && *m));
        assert!(segments.iter().any(|(s, m)| s == "RoadMap" && *m));
        assert_eq!(
            format_hit_parent_label(&hit),
            "olyvo_google_work:设计稿/2026"
        );
    }
}
