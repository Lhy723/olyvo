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

use crate::infra::settings::MotionPreference;
use crate::models::feedback::{render_failure_panel, search_failure};
use crate::models::index_model::{IndexFailure, IndexPhase, IndexScan, IndexSnapshot};
use crate::models::search_model::{
    LiveEntry, SEARCH_GROUP_CAP, SearchActionFailure, SearchGroup, SearchNotice, SearchResults,
    SearchStatus, find_live_entry, hit_cloud_path, hit_parent_path,
};
use crate::motion::{OVERLAY_MS, effective_reduce_motion, overlay_transition};
use crate::session::{ActiveSheet, Command, SidebarRemote, WorkspaceView};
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
use olyvo_catalog::{
    MAX_RESULTS, QueryFilter, QueryFilterKey, QueryFilterToken, SearchHit, SearchOptions,
    parse_query_filters,
};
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

/// Extensions behind the kind chips. The catalog filters on the last path
/// segment, so `图片` and a typed `ext:jpg,png…` are the same dimension.
pub(crate) const IMAGE_EXTENSIONS: [&str; 9] = [
    "jpg", "jpeg", "png", "gif", "webp", "heic", "bmp", "tiff", "svg",
];
pub(crate) const DOCUMENT_EXTENSIONS: [&str; 13] = [
    "pdf", "md", "txt", "rtf", "doc", "docx", "xls", "xlsx", "csv", "tsv", "ppt", "pptx", "key",
];
pub(crate) const VIDEO_EXTENSIONS: [&str; 5] = ["mp4", "mov", "mkv", "webm", "avi"];
/// Size presets, matching `size:>10mb` / `size:>100mb`.
pub(crate) const SIZE_10MB: u64 = 10 * 1024 * 1024;
pub(crate) const SIZE_100MB: u64 = 100 * 1024 * 1024;

/// One toggle in the palette's filter row.
///
/// The chips carry no filter state of their own: each one writes (or removes)
/// a `key:value` token in the query, so the debounced search that already runs
/// carries the filter into [`SearchOptions`] and the token stays visible and
/// removable. `Folder` is the one client-side chip: directory rows are not in
/// the index yet, so it narrows the rendered hits instead of the query.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum FilterChip {
    All,
    Folder,
    Image,
    Document,
    Video,
    Above10Mb,
    Above100Mb,
    Within7Days,
    Within30Days,
}

impl FilterChip {
    /// Every chip, in render order.
    pub(crate) const ROW: [Self; 9] = [
        Self::All,
        Self::Folder,
        Self::Image,
        Self::Document,
        Self::Video,
        Self::Above10Mb,
        Self::Above100Mb,
        Self::Within7Days,
        Self::Within30Days,
    ];

    pub(crate) fn label(self) -> &'static str {
        match self {
            Self::All => "全部",
            Self::Folder => "文件夹",
            Self::Image => "图片",
            Self::Document => "文档",
            Self::Video => "视频",
            Self::Above10Mb => ">10MB",
            Self::Above100Mb => ">100MB",
            Self::Within7Days => "7天内",
            Self::Within30Days => "30天内",
        }
    }

    /// Which query dimension the chip owns; `None` for the client-side folder
    /// chip.
    pub(crate) fn dimension(self) -> Option<QueryFilterKey> {
        match self {
            Self::All | Self::Image | Self::Document | Self::Video => {
                Some(QueryFilterKey::Extensions)
            }
            Self::Folder => None,
            Self::Above10Mb | Self::Above100Mb => Some(QueryFilterKey::Size),
            Self::Within7Days | Self::Within30Days => Some(QueryFilterKey::After),
        }
    }

    pub(crate) fn extensions(self) -> &'static [&'static str] {
        match self {
            Self::Image => &IMAGE_EXTENSIONS,
            Self::Document => &DOCUMENT_EXTENSIONS,
            Self::Video => &VIDEO_EXTENSIONS,
            _ => &[],
        }
    }

    /// The token this chip writes into the query, or `None` for `全部` and the
    /// client-side `文件夹`.
    pub(crate) fn token(self) -> Option<String> {
        match self {
            Self::Image | Self::Document | Self::Video => {
                Some(format!("ext:{}", self.extensions().join(",")))
            }
            Self::Above10Mb => Some("size:>10mb".to_owned()),
            Self::Above100Mb => Some("size:>100mb".to_owned()),
            Self::Within7Days => Some("after:7d".to_owned()),
            Self::Within30Days => Some("after:30d".to_owned()),
            Self::All | Self::Folder => None,
        }
    }
}

/// Whether a chip reads as active for the current query/tokens.
pub(crate) fn chip_is_active(
    chip: FilterChip,
    tokens: &[QueryFilterToken],
    folder_only: bool,
) -> bool {
    let has_extension_token = tokens
        .iter()
        .any(|token| token.key() == QueryFilterKey::Extensions);
    match chip {
        FilterChip::Folder => folder_only,
        FilterChip::All => !has_extension_token && !folder_only,
        FilterChip::Image | FilterChip::Document | FilterChip::Video => {
            let wanted = chip.extensions();
            tokens.iter().any(|token| match &token.filter {
                QueryFilter::Extensions(list) => {
                    list.len() == wanted.len()
                        && wanted
                            .iter()
                            .all(|extension| list.iter().any(|value| value == extension))
                }
                _ => false,
            })
        }
        FilterChip::Above10Mb => has_size_floor(tokens, SIZE_10MB),
        FilterChip::Above100Mb => has_size_floor(tokens, SIZE_100MB),
        FilterChip::Within7Days => has_modified_window(tokens, 7),
        FilterChip::Within30Days => has_modified_window(tokens, 30),
    }
}

fn has_size_floor(tokens: &[QueryFilterToken], floor: u64) -> bool {
    tokens.iter().any(|token| match token.filter {
        QueryFilter::MinBytes(bytes) => bytes >= floor,
        _ => false,
    })
}

fn has_modified_window(tokens: &[QueryFilterToken], days: u32) -> bool {
    tokens.iter().any(|token| match token.filter {
        QueryFilter::ModifiedAfter {
            days: token_days, ..
        } => {
            // `after:30d` also satisfies the 7-day chip, never the reverse.
            token_days >= days
        }
        _ => false,
    })
}

/// The [`SearchOptions`] the palette's current chips and typed tokens describe.
///
/// This is the same fold `olyvo_catalog::CatalogReader::search` applies, so the
/// palette's client-side state and the catalog's effective filters cannot
/// drift apart — and the palette still issues exactly one search per edit.
pub(crate) fn palette_options(query: &str) -> SearchOptions {
    let (_, tokens) = parse_query_filters(query);
    SearchOptions::default().with_query_filters(&tokens)
}

/// Number of filter dimensions currently narrowing the search. Drives the
/// `已筛选 N 项` label and the `清除` affordance.
pub(crate) fn active_filter_count(options: &SearchOptions, folder_only: bool) -> usize {
    usize::from(options.account.is_some())
        + usize::from(!options.extensions.is_empty())
        + usize::from(options.min_bytes.is_some() || options.max_bytes.is_some())
        + usize::from(options.modified_after.is_some())
        + usize::from(folder_only)
}

/// Rebuilds the query with one dimension replaced.
///
/// Every token of that dimension is dropped and, unless the chip was already
/// active, the chip's own token is appended: toggling is exact, and a chip can
/// never leave two contradictory tokens behind. All other dimensions, the
/// keyword and any unparsable `key:value` text are preserved verbatim.
pub(crate) fn toggle_chip_query(query: &str, chip: FilterChip, folder_only: bool) -> String {
    let Some(dimension) = chip.dimension() else {
        return query.to_owned();
    };
    let (keyword, tokens) = parse_query_filters(query);
    let active = chip_is_active(chip, &tokens, folder_only);
    let mut parts: Vec<String> = Vec::new();
    if !keyword.is_empty() {
        parts.push(keyword);
    }
    for token in &tokens {
        if token.key() != dimension {
            parts.push(token.raw.clone());
        }
    }
    if !active && let Some(token) = chip.token() {
        parts.push(token);
    }
    parts.join(" ")
}

/// Rebuilds the query with the account dimension replaced (`None` = all).
pub(crate) fn set_account_query(query: &str, account: Option<&str>) -> String {
    let (keyword, tokens) = parse_query_filters(query);
    let mut parts: Vec<String> = Vec::new();
    if !keyword.is_empty() {
        parts.push(keyword);
    }
    for token in &tokens {
        if token.key() != QueryFilterKey::Account {
            parts.push(token.raw.clone());
        }
    }
    if let Some(account) = account {
        parts.push(account_token(account));
    }
    parts.join(" ")
}

/// `in:drive` or, for a remote whose name contains whitespace, `in:"my drive"`.
pub(crate) fn account_token(account: &str) -> String {
    if account.chars().any(char::is_whitespace) {
        format!("in:\"{account}\"")
    } else {
        format!("in:{account}")
    }
}

/// Rebuilds the query with every filter token removed, keeping the keyword.
pub(crate) fn cleared_query(query: &str) -> String {
    parse_query_filters(query).0
}

/// Removes one exact token, keeping the keyword and the other tokens.
pub(crate) fn query_without_token(query: &str, raw: &str) -> String {
    let (keyword, tokens) = parse_query_filters(query);
    let mut parts: Vec<String> = Vec::new();
    if !keyword.is_empty() {
        parts.push(keyword);
    }
    for token in &tokens {
        if token.raw != raw {
            parts.push(token.raw.clone());
        }
    }
    parts.join(" ")
}

/// Pill label for one active filter token.
pub(crate) fn filter_pill_label(token: &QueryFilterToken, remotes: &[SidebarRemote]) -> String {
    match &token.filter {
        QueryFilter::Account(account) => {
            format!("账号: {}", resolve_account_display(account, remotes))
        }
        QueryFilter::Extensions(list) => {
            let matching_chip = [FilterChip::Image, FilterChip::Document, FilterChip::Video]
                .into_iter()
                .find(|chip| {
                    let wanted = chip.extensions();
                    list.len() == wanted.len()
                        && wanted
                            .iter()
                            .all(|extension| list.iter().any(|value| value == extension))
                });
            match matching_chip {
                Some(chip) => format!("类型: {}", chip.label()),
                None => format!("扩展名: {}", list.join(", ")),
            }
        }
        QueryFilter::MinBytes(bytes) => {
            format!("大小: > {}", format_bytes_label(*bytes))
        }
        QueryFilter::MaxBytes(bytes) => {
            format!("大小: < {}", format_bytes_label(*bytes))
        }
        QueryFilter::ModifiedAfter { days, .. } => format!("时间: {days} 天内"),
    }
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
    /// Client-side chips that are not part of the query text: the folder
    /// toggle (directory rows are not indexed yet) and the open state of the
    /// account dropdown.
    folder_only: bool,
    account_menu_open: bool,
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
                this.account_menu_open = false;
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
            folder_only: false,
            account_menu_open: false,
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
        self.store.update(cx, |store, cx| {
            store.dispatch(Command::SetSearchQuery(query.clone()), cx);
        });
        self.search_input
            .update(cx, |input, cx| input.set_value(query, window, cx));
        // The chip row is mouse-driven; hand the caret back so typing continues.
        self.focus_input(window, cx);
    }

    /// Toggles one filter chip. `文件夹` is the client-side exception; every
    /// other chip writes its `key:value` token into the query.
    pub(crate) fn toggle_chip(
        &mut self,
        chip: FilterChip,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if chip == FilterChip::Folder {
            self.folder_only = !self.folder_only;
            cx.notify();
            self.focus_input(window, cx);
            return;
        }
        let query = self.current_query(cx);
        let next = toggle_chip_query(&query, chip, self.folder_only);
        if next == query {
            cx.notify();
            return;
        }
        self.apply_query(next, window, cx);
    }

    /// Applies the account dropdown choice (`None` = 全部账号).
    pub(crate) fn set_account(
        &mut self,
        account: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.account_menu_open = false;
        let query = self.current_query(cx);
        let next = set_account_query(&query, account.as_deref());
        if next == query {
            cx.notify();
            return;
        }
        self.apply_query(next, window, cx);
    }

    /// Dismissing a pill drops exactly that token and keeps the rest.
    pub(crate) fn remove_filter_token(
        &mut self,
        raw: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let query = self.current_query(cx);
        self.apply_query(query_without_token(&query, &raw), window, cx);
    }

    /// `清除`: one click drops every filter dimension, keeping the keyword.
    pub(crate) fn clear_filters(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let query = self.current_query(cx);
        let next = cleared_query(&query);
        self.folder_only = false;
        self.account_menu_open = false;
        if next == query {
            cx.notify();
            return;
        }
        self.apply_query(next, window, cx);
    }

    /// Accounts offered by the dropdown: the ones the current results are
    /// grouped by, completed with the enabled accounts so the list is never a
    /// dead end when a filter has narrowed the results.
    pub(crate) fn account_choices(
        results: Option<&SearchResults>,
        snapshot: &IndexSnapshot,
    ) -> Vec<String> {
        let mut accounts: Vec<String> = Vec::new();
        if let Some(results) = results {
            for group in &results.groups {
                if !accounts.contains(&group.account) {
                    accounts.push(group.account.clone());
                }
            }
        }
        for account in snapshot.enabled_accounts() {
            if !accounts.contains(&account.remote) {
                accounts.push(account.remote.clone());
            }
        }
        accounts
    }

    /// Compact filter row under the input: account dropdown trigger, kind
    /// chips, size presets, time presets, then the active filters as removable
    /// pills with a single clear action.
    fn render_filter_row(
        &self,
        snapshot: &IndexSnapshot,
        results: Option<&SearchResults>,
        remotes: &[SidebarRemote],
        query: &str,
        cx: &mut Context<Self>,
    ) -> Div {
        let palette = Palette::current(cx);
        let (_, tokens) = parse_query_filters(query);
        let options = palette_options(query);
        let active = active_filter_count(&options, self.folder_only);

        let account_label = options.account.as_deref().map_or_else(
            || SharedString::from("全部账号"),
            |account| resolve_account_display(account, remotes),
        );

        let mut chips = h_flex().w_full().flex_wrap().items_center().gap_1p5();
        chips = chips.child(
            Button::new("cmd-search-filter-account")
                .ghost()
                .xsmall()
                .icon(IconName::Cloud)
                .label(account_label)
                .tooltip("按云盘账号筛选")
                .on_click(cx.listener(|this, _, _, cx| {
                    this.account_menu_open = !this.account_menu_open;
                    cx.notify();
                })),
        );
        for (index, chip) in FilterChip::ROW.into_iter().enumerate() {
            // A dot separates the kind group from the size and time presets.
            if index == 5 || index == 7 {
                chips = chips.child(
                    div()
                        .px_1()
                        .text_xs()
                        .text_color(palette.text_subtle)
                        .child("|"),
                );
            }
            let is_active = chip_is_active(chip, &tokens, self.folder_only);
            let button = if is_active {
                Button::new(SharedString::from(format!("cmd-search-chip-{index}")))
                    .primary()
                    .xsmall()
                    .label(chip.label())
            } else {
                Button::new(SharedString::from(format!("cmd-search-chip-{index}")))
                    .ghost()
                    .xsmall()
                    .label(chip.label())
            };
            chips = chips.child(button.on_click(cx.listener(move |this, _, window, cx| {
                this.toggle_chip(chip, window, cx);
            })));
        }

        let mut row = v_flex()
            .w_full()
            .gap_1p5()
            .px_4()
            .pt_1()
            .pb_2()
            .border_b_1()
            .border_color(palette.border)
            .child(chips);

        if self.account_menu_open {
            let mut menu = h_flex().w_full().flex_wrap().items_center().gap_1p5();
            let all_active = options.account.is_none();
            let all = if all_active {
                Button::new("cmd-search-account-all").primary()
            } else {
                Button::new("cmd-search-account-all").ghost()
            };
            menu =
                menu.child(all.xsmall().label("全部账号").on_click(
                    cx.listener(|this, _, window, cx| this.set_account(None, window, cx)),
                ));
            for (index, account) in Self::account_choices(results, snapshot)
                .into_iter()
                .enumerate()
            {
                let selected = options.account.as_deref() == Some(account.as_str());
                let button = if selected {
                    Button::new(SharedString::from(format!("cmd-search-account-{index}"))).primary()
                } else {
                    Button::new(SharedString::from(format!("cmd-search-account-{index}"))).ghost()
                };
                let display = resolve_account_display(&account, remotes);
                menu = menu.child(button.xsmall().label(display).on_click(cx.listener(
                    move |this, _, window, cx| this.set_account(Some(account.clone()), window, cx),
                )));
            }
            row = row.child(menu);
        }

        if active == 0 && !self.folder_only {
            return row;
        }

        let mut pills = h_flex().w_full().flex_wrap().items_center().gap_1p5();
        for (index, token) in tokens.iter().enumerate() {
            let label = filter_pill_label(token, remotes);
            let raw = token.raw.clone();
            pills = pills.child(
                h_flex()
                    .items_center()
                    .gap_1()
                    .pl_2()
                    .pr_1()
                    .py_0p5()
                    .rounded(px(9.))
                    .border_1()
                    .border_color(palette.border)
                    .bg(palette.accent_soft)
                    .child(
                        div()
                            .text_xs()
                            .text_color(palette.accent_text)
                            .child(SharedString::from(label)),
                    )
                    .child(
                        Button::new(SharedString::from(format!("cmd-search-pill-{index}")))
                            .ghost()
                            .xsmall()
                            .icon(IconName::X)
                            .accessibility_label("移除该筛选")
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.remove_filter_token(raw.clone(), window, cx);
                            })),
                    ),
            );
        }
        if self.folder_only {
            pills = pills.child(
                h_flex()
                    .items_center()
                    .gap_1()
                    .pl_2()
                    .pr_1()
                    .py_0p5()
                    .rounded(px(9.))
                    .border_1()
                    .border_color(palette.border)
                    .bg(palette.accent_soft)
                    .child(
                        div()
                            .text_xs()
                            .text_color(palette.accent_text)
                            .child("类型: 文件夹(仅本地视图)"),
                    )
                    .child(
                        Button::new("cmd-search-pill-folder")
                            .ghost()
                            .xsmall()
                            .icon(IconName::X)
                            .accessibility_label("移除文件夹筛选")
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.folder_only = false;
                                this.focus_input(window, cx);
                                cx.notify();
                            })),
                    ),
            );
        }
        row = row.child(
            h_flex()
                .w_full()
                .items_center()
                .justify_between()
                .gap_2()
                .child(pills)
                .child(
                    Button::new("cmd-search-clear-filters")
                        .ghost()
                        .xsmall()
                        .icon(IconName::X)
                        .label("清除筛选")
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.clear_filters(window, cx);
                        })),
                ),
        );
        row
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
        let work = cx.background_spawn(async move {
            crate::infra::rclone_backend::list_location(&parent_for_list)
        });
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
        let work = cx.background_spawn(async move {
            crate::infra::rclone_backend::list_location(&parent_for_list)
        });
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
        // `文件夹` is a client-side chip: the index stores files only, so it
        // narrows the rows on screen and explains itself when nothing is left.
        let folder_only = self.folder_only;
        let visible = if folder_only {
            results
                .groups
                .iter()
                .map(|group| SearchGroup {
                    account: group.account.clone(),
                    hits: group
                        .hits
                        .iter()
                        .filter(|hit| hit.is_dir)
                        .cloned()
                        .collect(),
                    truncated: group.truncated,
                })
                .filter(|group| !group.hits.is_empty())
                .collect::<Vec<SearchGroup>>()
        } else {
            results.groups.clone()
        };

        if visible.iter().all(|group| group.hits.is_empty()) {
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
                        .child(if folder_only {
                            "本地索引里还没有文件夹"
                        } else {
                            "没有匹配的文件名"
                        }),
                )
                .child(div().text_xs().text_color(palette.text_muted).child(
                    if folder_only {
                        "本地索引目前只记录文件，文件夹未收录：取消「文件夹」筛选即可看到文件结果。"
                    } else {
                        "试试文件名的一部分；中文两个字符即可检索，结果仅覆盖已开启索引的云盘。"
                    },
                ));
        }

        let mut list = v_flex().w_full().gap_3();
        if let Some(badges) = self.render_result_badges(results, cx) {
            list = list.child(badges);
        }
        for group in &visible {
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
        // Filter tokens are not keyword text: highlighting uses the plain part
        // so `ext:pdf` never highlights the extension inside a filename.
        let keyword = cleared_query(&query);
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
                        content = content
                            .child(self.render_results_body(results, &keyword, &remotes, cx));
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
            .when(snapshot.enabled && snapshot.enabled_count() > 0, |this| {
                this.child(self.render_filter_row(
                    &snapshot,
                    search.results(),
                    &remotes,
                    &query,
                    cx,
                ))
            })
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
    use crate::models::index_model::IndexFailure;
    use crate::models::search_model::{SearchActionFailure, SearchNotice};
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
