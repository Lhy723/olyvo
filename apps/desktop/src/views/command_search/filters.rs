use super::{CommandSearchOverlay, format_bytes_label, resolve_account_display};
use crate::models::index_model::IndexSnapshot;
use crate::models::search_model::SearchResults;
use crate::session::SidebarRemote;
use crate::theme::palette::Palette;
use crate::views::components::filter_pill;
use gpui_kit::assets::IconName;
use gpui_kit::component::{
    Selectable as _, Sizable as _,
    button::{Button, ButtonVariants as _},
    h_flex,
    menu::{DropdownMenu as _, PopupMenuItem},
    v_flex,
};
use gpui_kit::*;
use olyvo_catalog::{
    QueryFilter, QueryFilterKey, QueryFilterToken, SearchOptions, parse_query_filters,
};

/// Extensions behind the kind chips. The catalog filters on the last path
/// segment, so `图片` and a typed `ext:jpg,png…` are the same dimension.
pub(crate) const IMAGE_EXTENSIONS: [&str; 9] = [
    "jpg", "jpeg", "png", "gif", "webp", "heic", "bmp", "tiff", "svg",
];
pub(crate) const DOCUMENT_EXTENSIONS: [&str; 13] = [
    "pdf", "md", "txt", "rtf", "doc", "docx", "xls", "xlsx", "csv", "tsv", "ppt", "pptx", "key",
];
pub(crate) const VIDEO_EXTENSIONS: [&str; 5] = ["mp4", "mov", "mkv", "webm", "avi"];
pub(crate) const AUDIO_EXTENSIONS: [&str; 8] =
    ["mp3", "wav", "flac", "aac", "m4a", "ogg", "opus", "aiff"];
pub(crate) const ARCHIVE_EXTENSIONS: [&str; 7] = ["zip", "rar", "7z", "tar", "gz", "bz2", "xz"];
pub(crate) const CODE_EXTENSIONS: [&str; 16] = [
    "rs", "py", "js", "jsx", "ts", "tsx", "java", "c", "cc", "cpp", "h", "hpp", "go", "rb", "php",
    "swift",
];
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
    Audio,
    Archive,
    Code,
    Above10Mb,
    Above100Mb,
    Within7Days,
    Within30Days,
}

impl FilterChip {
    /// Every chip, in render order.
    pub(crate) const ROW: [Self; 12] = [
        Self::All,
        Self::Folder,
        Self::Image,
        Self::Document,
        Self::Video,
        Self::Audio,
        Self::Archive,
        Self::Code,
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
            Self::Audio => "音频",
            Self::Archive => "压缩包",
            Self::Code => "代码",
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
            Self::All
            | Self::Image
            | Self::Document
            | Self::Video
            | Self::Audio
            | Self::Archive
            | Self::Code => Some(QueryFilterKey::Extensions),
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
            Self::Audio => &AUDIO_EXTENSIONS,
            Self::Archive => &ARCHIVE_EXTENSIONS,
            Self::Code => &CODE_EXTENSIONS,
            _ => &[],
        }
    }

    /// The token this chip writes into the query, or `None` for `全部` and the
    /// client-side `文件夹`.
    pub(crate) fn token(self) -> Option<String> {
        match self {
            Self::Image
            | Self::Document
            | Self::Video
            | Self::Audio
            | Self::Archive
            | Self::Code => Some(format!("ext:{}", self.extensions().join(","))),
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
        FilterChip::Image
        | FilterChip::Document
        | FilterChip::Video
        | FilterChip::Audio
        | FilterChip::Archive
        | FilterChip::Code => {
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
            let matching_chip = [
                FilterChip::Image,
                FilterChip::Document,
                FilterChip::Video,
                FilterChip::Audio,
                FilterChip::Archive,
                FilterChip::Code,
            ]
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

impl CommandSearchOverlay {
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
    pub(super) fn render_filter_row(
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
        // Only the four quick toggles stay inline; the remaining kinds and
        // the size/time presets fold into one "更多" menu so the row never
        // wraps into a wall of chips.
        const QUICK_CHIPS: usize = 4;
        for (index, chip) in FilterChip::ROW.into_iter().take(QUICK_CHIPS).enumerate() {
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
        let hidden = &FilterChip::ROW[QUICK_CHIPS..];
        let hidden_active: Vec<bool> = hidden
            .iter()
            .map(|chip| chip_is_active(*chip, &tokens, self.folder_only))
            .collect();
        let extra_active = hidden_active.iter().filter(|active| **active).count();
        let view = cx.entity().downgrade();
        let more = Button::new("cmd-search-more-filters")
            .ghost()
            .xsmall()
            .icon(IconName::ListFilter)
            .selected(extra_active > 0)
            .label(if extra_active > 0 {
                format!("更多 · {extra_active}")
            } else {
                "更多".to_owned()
            })
            .tooltip("更多筛选：音视频、压缩包、代码、大小与时间")
            .dropdown_menu(move |menu, _, _| {
                let mut menu = menu;
                for (chip, active) in hidden.iter().copied().zip(hidden_active.iter().copied()) {
                    let label = if active {
                        format!("✓ {}", chip.label())
                    } else {
                        chip.label().to_owned()
                    };
                    let view = view.clone();
                    menu = menu.item(PopupMenuItem::new(label).on_click(move |_, window, cx| {
                        let _ = view.update(cx, |this, cx| {
                            this.toggle_chip(chip, window, cx);
                        });
                    }));
                }
                menu
            });
        chips = chips.child(more);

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
            pills = pills.child(filter_pill(
                SharedString::from(format!("cmd-search-pill-{index}")),
                SharedString::from(label),
                "移除该筛选",
                cx.listener(move |this, _, window, cx| {
                    this.remove_filter_token(raw.clone(), window, cx);
                }),
                &palette,
            ));
        }
        if self.folder_only {
            pills = pills.child(filter_pill(
                "cmd-search-pill-folder",
                "类型: 文件夹(仅本地视图)",
                "移除文件夹筛选",
                cx.listener(move |this, _, window, cx| {
                    this.folder_only = false;
                    this.focus_input(window, cx);
                    cx.notify();
                }),
                &palette,
            ));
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
}
