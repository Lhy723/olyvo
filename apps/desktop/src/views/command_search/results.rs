use super::CommandSearchOverlay;
use crate::models::feedback::{render_failure_panel, search_failure};
use crate::models::index_model::IndexFailure;
use crate::models::search_model::{
    LiveEntry, SEARCH_GROUP_CAP, SearchActionFailure, SearchGroup, SearchNotice, SearchResults,
    find_live_entry, hit_cloud_path, hit_parent_path,
};
use crate::session::{Command, SidebarRemote, WorkspaceView};
use crate::theme::palette::{Palette, tabular_figures};
use gpui_kit::assets::IconName;
use gpui_kit::component::{
    ActiveTheme as _, Icon, Sizable as _, StyledExt as _,
    alert::Alert,
    button::{Button, ButtonVariants as _},
    h_flex,
    spinner::Spinner,
    v_flex,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use olyvo_catalog::{MAX_RESULTS, SearchHit};
use std::fmt;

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

impl CommandSearchOverlay {
    /// `定位`: dispatches live parent folder re-listing in Browse, clears IME
    /// focus, and closes the search overlay.
    pub(super) fn reveal_hit(
        &mut self,
        hit: SearchHit,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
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

    pub(super) fn render_results_body(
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

    pub(super) fn render_search_error(&self, failure: IndexFailure, cx: &mut Context<Self>) -> Div {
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

    pub(super) fn render_notice_bar(
        &self,
        notice: Option<SearchNotice>,
        cx: &App,
    ) -> Option<AnyElement> {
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
}
