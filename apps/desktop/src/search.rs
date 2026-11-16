//! Search, index and recent-files presentation shared by the Home, Search and
//! Recent routes.
//!
//! The view never queries the catalog: it renders the session snapshot and
//! forwards result actions to the window, which re-lists the parent folder
//! before it reveals or copies anything. Buttons are GPUI Kit components and
//! every color comes from theme tokens.

use crate::index_model::{IndexAccount, IndexPhase, IndexScan, IndexSnapshot, ScanOutcome};
use crate::recent_model::{RECENT_UI_LIMIT, RecentResults, RecentRow};
use crate::search_model::{SEARCH_GROUP_CAP, SearchNotice, SearchResults};
use crate::ui::human_bytes;
use gpui_kit::assets::IconName;
use gpui_kit::component::{
    ActiveTheme as _, Disableable as _, Icon, Sizable as _, StyledExt as _,
    alert::Alert,
    button::{Button, ButtonVariants as _},
    h_flex,
    input::{Input, InputState},
    spinner::Spinner,
    v_flex,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use olyvo_catalog::{MAX_RESULTS, SearchHit};
use olyvo_domain::{CopyRecord, CopyRecordState};
use std::rc::Rc;

/// One window-level handler for a search hit.
pub(crate) type HitHandler = Rc<dyn Fn(SearchHit, &mut Window, &mut App)>;

/// Window-level handlers for one result row. Kept as callbacks so the search
/// view stays independent of the copy dialog and the transfer service.
pub(crate) struct HitActions {
    pub reveal: HitHandler,
    pub copy: HitHandler,
    pub copy_path: HitHandler,
    pub download: HitHandler,
}

/// One window-level handler for an index button.
pub(crate) type IndexHandler = Rc<dyn Fn(&ClickEvent, &mut Window, &mut App)>;

/// Index controls rendered by the Home status panel.
pub(crate) struct IndexActions {
    pub scan: IndexHandler,
    pub cancel: IndexHandler,
    pub clear: IndexHandler,
    pub disable: IndexHandler,
}

pub(crate) fn search_field(
    input: &Entity<InputState>,
    disabled: bool,
    cx: &App,
) -> impl IntoElement {
    h_flex().w_full().gap_2().child(
        Input::new(input).cleanable(true).disabled(disabled).prefix(
            Icon::new(IconName::Search)
                .small()
                .text_color(cx.theme().muted_foreground),
        ),
    )
}

/// Privacy CTA shown whenever the local index is off. The copy states every
/// approved default: filename metadata only, local, no content, no upload.
pub(crate) fn index_off_panel(
    cx: &App,
    on_enable: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> Div {
    let theme = cx.theme();
    v_flex()
        .w_full()
        .gap_3()
        .p_4()
        .rounded(theme.radius_lg)
        .border_1()
        .border_color(theme.border)
        .bg(theme.muted.opacity(0.35))
        .child(
            h_flex()
                .gap_2()
                .items_center()
                .child(
                    Icon::new(IconName::ShieldCheck)
                        .small()
                        .text_color(theme.primary),
                )
                .child(
                    div()
                        .text_sm()
                        .font_semibold()
                        .text_color(theme.foreground)
                        .child("本地文件名索引（默认关闭）"),
                ),
        )
        .child(
            div()
                .text_sm()
                .text_color(theme.muted_foreground)
                .child("打开后 Olyvo 才会在后台建立索引。索引只包含文件名、大小与修改时间。"),
        )
        .child(bullet(cx, "不读取、不上传任何文件内容；索引只保存在本机。"))
        .child(bullet(cx, "目录权限 0700、数据库 0600，可随时一键清除。"))
        .child(bullet(
            cx,
            "复制或在浏览中显示之前，会重新读取云端文件夹；索引不会被当作写入依据。",
        ))
        .child(bullet(
            cx,
            "启用总开关后，还需要为每个账号单独打开索引，才会读取该账号的文件名。",
        ))
        .child(
            h_flex()
                .gap_2()
                .items_center()
                .child(
                    Button::new("index-enable")
                        .primary()
                        .small()
                        .icon(IconName::ShieldCheck)
                        .label("启用本地索引")
                        .on_click(on_enable),
                )
                .child(
                    div()
                        .text_xs()
                        .text_color(theme.muted_foreground)
                        .child("关闭状态下 Olyvo 不会列出任何云端目录来建立索引。"),
                ),
        )
}

fn bullet(cx: &App, text: &'static str) -> Div {
    h_flex()
        .w_full()
        .gap_2()
        .items_start()
        .child(
            div()
                .flex_shrink_0()
                .text_sm()
                .text_color(cx.theme().muted_foreground)
                .child("·"),
        )
        .child(
            div()
                .text_sm()
                .text_color(cx.theme().muted_foreground)
                .child(text),
        )
}

/// Index status plus scan/cancel/clear controls.
pub(crate) fn index_status_panel(
    snapshot: &IndexSnapshot,
    phase: IndexPhase,
    scanning: Option<&IndexScan>,
    last_scan: Option<(&str, ScanOutcome)>,
    cx: &App,
    actions: &IndexActions,
) -> Div {
    let theme = cx.theme();
    let mut panel = v_flex()
        .w_full()
        .gap_2()
        .p_4()
        .rounded(theme.radius_lg)
        .border_1()
        .border_color(theme.border)
        .bg(theme.muted.opacity(0.25))
        .child(
            h_flex()
                .w_full()
                .gap_2()
                .items_center()
                .child(
                    Icon::new(IconName::Database)
                        .small()
                        .text_color(theme.primary),
                )
                .child(
                    div()
                        .text_sm()
                        .font_semibold()
                        .text_color(theme.foreground)
                        .child("本地索引"),
                )
                .child(
                    div()
                        .text_xs()
                        .text_color(theme.muted_foreground)
                        .child(phase.label()),
                ),
        )
        .child(div().text_sm().text_color(theme.foreground).child(format!(
            "已收录 {} 个文件 · {} 个账号已打开索引",
            snapshot.entries,
            snapshot.enabled_count()
        )));
    if let Some(scan) = scanning {
        panel = panel.child(
            h_flex()
                .w_full()
                .gap_2()
                .items_center()
                .child(Spinner::new().small())
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .text_xs()
                        .text_color(theme.muted_foreground)
                        .child(format!(
                            "正在索引 {}{}；索引期间搜索会等待扫描完成。",
                            scan.remote,
                            if scan.entries > 0 {
                                format!("（已读取 {} 个文件）", scan.entries)
                            } else {
                                String::new()
                            }
                        )),
                ),
        );
    } else if let Some((remote, outcome)) = last_scan {
        panel = panel.child(
            div()
                .text_xs()
                .text_color(if outcome.is_complete() {
                    theme.muted_foreground
                } else {
                    theme.warning
                })
                .child(format!(
                    "最近一次：{} · {}{}",
                    remote,
                    outcome.label(),
                    outcome
                        .failure_message()
                        .map(|message| format!(" · {message}"))
                        .unwrap_or_default()
                )),
        );
    }
    if snapshot.any_stale() {
        panel = panel.child(
            Alert::warning(
                "index-stale",
                "部分账号的索引已超过 7 天没有完整更新，搜索结果可能不完整。请重新索引。",
            )
            .title("索引已过时"),
        );
    }
    let mut buttons = h_flex().w_full().gap_2().items_center();
    if scanning.is_some() {
        buttons = buttons.child(
            Button::new("index-cancel-scan")
                .small()
                .danger()
                .icon(IconName::X)
                .label("停止索引")
                .on_click({
                    let cancel = actions.cancel.clone();
                    move |event, window, cx| cancel(event, window, cx)
                }),
        );
    } else {
        buttons = buttons.child(
            Button::new("index-start-scan")
                .primary()
                .small()
                .icon(IconName::RefreshCw)
                .label("开始索引")
                .tooltip("只扫描已打开索引的账号；随时可以停止")
                .on_click({
                    let scan = actions.scan.clone();
                    move |event, window, cx| scan(event, window, cx)
                }),
        );
    }
    buttons = buttons.child(
        Button::new("index-disable")
            .ghost()
            .small()
            .icon(IconName::X)
            .label("关闭索引")
            .tooltip("停止建立新索引；已有索引保留，可清除删除。关闭期间不执行搜索。")
            .on_click({
                let disable = actions.disable.clone();
                move |event, window, cx| disable(event, window, cx)
            }),
    );
    buttons = buttons.child(
        Button::new("index-clear")
            .ghost()
            .small()
            .icon(IconName::Trash)
            .label("清除索引")
            .tooltip("删除本地索引文件并关闭索引；不会影响云端任何文件")
            .on_click({
                let clear = actions.clear.clone();
                move |event, window, cx| clear(event, window, cx)
            }),
    );
    panel.child(buttons).child(
        div()
            .text_xs()
            .text_color(theme.muted_foreground)
            .child("清除只删除本机索引：云端文件不会被删除或移动。"),
    )
}

/// One account card row with its index status and per-account opt-in.
pub(crate) fn account_index_row(
    account: &IndexAccount,
    allow_toggle: bool,
    cx: &App,
    on_toggle: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    on_browse: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> Div {
    let theme = cx.theme();
    h_flex()
        .w_full()
        .items_center()
        .gap_3()
        .py_1()
        .child(
            Icon::new(IconName::Cloud)
                .small()
                .text_color(if account.enabled {
                    theme.primary
                } else {
                    theme.muted_foreground
                }),
        )
        .child(
            v_flex()
                .flex_1()
                .min_w_0()
                .gap_0p5()
                .child(
                    div()
                        .min_w_0()
                        .truncate()
                        .text_sm()
                        .text_color(theme.foreground)
                        .child(SharedString::from(account.remote.clone())),
                )
                .child(
                    div()
                        .min_w_0()
                        .text_xs()
                        .text_color(theme.muted_foreground)
                        .child(SharedString::from(account.detail_label())),
                ),
        )
        .child(
            Button::new(SharedString::from(format!(
                "account-index-toggle-{}",
                account.remote
            )))
            .ghost()
            .small()
            .label(if account.enabled {
                "停止索引"
            } else {
                "索引此账号"
            })
            .disabled(!allow_toggle)
            .tooltip(if !allow_toggle {
                "先打开总开关，并在索引结束后再更改账号设置"
            } else if account.enabled {
                "停止为这个账号建立索引；已建立的内容保留，可清除索引删除"
            } else {
                "打开这个账号的索引；不会立即读取目录，点“开始索引”后才扫描"
            })
            .on_click(on_toggle),
        )
        .child(
            Button::new(SharedString::from(format!(
                "account-index-browse-{}",
                account.remote
            )))
            .ghost()
            .small()
            .icon(IconName::FolderOpen)
            .label("浏览")
            .on_click(on_browse),
        )
}

pub(crate) fn result_flags(results: &SearchResults, _cx: &App) -> Div {
    let mut flags = v_flex().w_full().gap_2();
    if results.stale {
        flags = flags.child(
            Alert::warning(
                "search-stale",
                "部分账号的索引已超过 7 天未完整更新，结果可能不完整；请重新索引。",
            )
            .title("索引已过时"),
        );
    }
    if results.partial {
        flags = flags.child(
            Alert::info(
                "search-partial",
                "索引尚未完整（上次扫描部分完成、被取消或出错），结果可能不完整。",
            )
            .title("索引不完整"),
        );
    }
    if results.truncated {
        flags = flags.child(
            Alert::info(
                "search-truncated",
                format!("结果太多，只显示了前 {MAX_RESULTS} 个；请输入更具体的关键词。"),
            )
            .title("结果已截断"),
        );
    }
    flags
}

/// Grouped results with read-only and copy actions. Each row shows the account
/// and parent folder the hit belongs to, never a destination written from the
/// index.
pub(crate) fn render_results(results: &SearchResults, actions: &HitActions, cx: &App) -> Div {
    if results.is_empty() {
        return v_flex()
            .w_full()
            .items_center()
            .gap_2()
            .p_6()
            .child(
                Icon::new(IconName::Search)
                    .large()
                    .text_color(cx.theme().muted_foreground),
            )
            .child(
                div()
                    .text_sm()
                    .text_color(cx.theme().foreground)
                    .child("没有匹配的文件名"),
            )
            .child(
                div()
                    .text_xs()
                    .text_color(cx.theme().muted_foreground)
                    .child("试试文件名的一部分；中文两个字符即可搜索。索引只覆盖已打开的账号。"),
            );
    }
    let mut body = v_flex().w_full().gap_4();
    for group in &results.groups {
        let mut section = v_flex().w_full().gap_1().child(
            h_flex()
                .w_full()
                .gap_2()
                .items_center()
                .child(
                    Icon::new(IconName::Cloud)
                        .small()
                        .text_color(cx.theme().primary),
                )
                .child(
                    div()
                        .min_w_0()
                        .truncate()
                        .text_sm()
                        .font_semibold()
                        .text_color(cx.theme().foreground)
                        .child(SharedString::from(group.account.clone())),
                )
                .child(
                    div()
                        .text_xs()
                        .text_color(cx.theme().muted_foreground)
                        .child(format!("{} 个结果", group.hits.len())),
                )
                .when(group.truncated, |this| {
                    this.child(
                        div()
                            .text_xs()
                            .text_color(cx.theme().warning)
                            .child(format!("只显示前 {SEARCH_GROUP_CAP} 个")),
                    )
                }),
        );
        for hit in &group.hits {
            section = section.child(result_row(hit, actions, cx));
        }
        body = body.child(section);
    }
    body
}

fn result_row(hit: &SearchHit, actions: &HitActions, cx: &App) -> Stateful<Div> {
    let theme = cx.theme();
    let id = SharedString::from(format!("search-hit-{}-{}", hit.account, hit.path));

    let reveal = actions.reveal.clone();
    let reveal_hit = hit.clone();
    let copy = actions.copy.clone();
    let copy_hit = hit.clone();
    let copy_path = actions.copy_path.clone();
    let copy_path_hit = hit.clone();
    let download = actions.download.clone();
    let download_hit = hit.clone();

    h_flex()
        .id(id)
        .w_full()
        .min_w_0()
        .items_center()
        .gap_3()
        .p_2()
        .rounded(theme.radius)
        .border_b_1()
        .border_color(theme.border)
        .child(
            Icon::new(if hit.is_dir {
                IconName::Folder
            } else {
                IconName::File
            })
            .small()
            .text_color(if hit.is_dir {
                theme.primary
            } else {
                theme.muted_foreground
            }),
        )
        .child(
            v_flex()
                .flex_1()
                .min_w_0()
                .gap_0p5()
                .child(
                    div()
                        .min_w_0()
                        .truncate()
                        .text_sm()
                        .text_color(theme.foreground)
                        .child(SharedString::from(hit.name.clone())),
                )
                .child(
                    h_flex()
                        .w_full()
                        .min_w_0()
                        .gap_2()
                        .text_xs()
                        .text_color(theme.muted_foreground)
                        .child(
                            div()
                                .min_w_0()
                                .truncate()
                                .font_family(theme.mono_font_family.clone())
                                .child(SharedString::from(parent_label(hit))),
                        )
                        .when_some(hit.size_bytes, |this, bytes| this.child(human_bytes(bytes)))
                        .when_some(hit.modified_at, |this, modified| {
                            this.child(SharedString::from(format_epoch(modified)))
                        }),
                ),
        )
        .child(
            Button::new(SharedString::from(format!(
                "search-reveal-{}-{}",
                hit.account, hit.path
            )))
            .ghost()
            .small()
            .icon(IconName::FolderOpen)
            .label("显示")
            .tooltip("回到浏览页并重新读取所在文件夹")
            .on_click(move |_, window, cx| reveal(reveal_hit.clone(), window, cx)),
        )
        .child(
            Button::new(SharedString::from(format!(
                "search-copy-{}-{}",
                hit.account, hit.path
            )))
            .small()
            .icon(IconName::Copy)
            .label("复制到目标栏")
            .tooltip("先重新读取云端文件夹，再打开复制审批")
            .on_click(move |_, window, cx| copy(copy_hit.clone(), window, cx)),
        )
        .child(
            Button::new(SharedString::from(format!(
                "search-copy-path-{}-{}",
                hit.account, hit.path
            )))
            .ghost()
            .small()
            .label("复制路径")
            .tooltip("只把云端路径写入剪贴板，不访问网络")
            .on_click(move |_, window, cx| copy_path(copy_path_hit.clone(), window, cx)),
        )
        .when(!hit.is_dir, |this| {
            this.child(
                Button::new(SharedString::from(format!(
                    "search-download-{}-{}",
                    hit.account, hit.path
                )))
                .ghost()
                .small()
                .icon(IconName::Download)
                .label("下载")
                .tooltip("live 重新确认文件后下载到私密临时目录，并用默认应用打开")
                .on_click(move |_, window, cx| download(download_hit.clone(), window, cx)),
            )
        })
}

pub(crate) fn render_notice(notice: Option<SearchNotice>, cx: &App) -> Option<AnyElement> {
    let notice = notice?;
    if let Some(panel) = crate::feedback::search_failure(notice) {
        return Some(
            crate::feedback::render_failure_panel("search-action-failure", &panel, cx)
                .into_any_element(),
        );
    }
    Some(
        h_flex()
            .w_full()
            .gap_2()
            .items_center()
            .child(
                Icon::new(IconName::Info)
                    .small()
                    .text_color(cx.theme().muted_foreground),
            )
            .child(
                div()
                    .text_xs()
                    .text_color(cx.theme().muted_foreground)
                    .child(SharedString::from(notice.message())),
            )
            .into_any_element(),
    )
}

/// Honesty banners for an index-backed Recent snapshot. A partial or stale
/// index is never presented as a complete history.
pub(crate) fn recent_flags(results: &RecentResults, _cx: &App) -> Div {
    let mut flags = v_flex().w_full().gap_2();
    if results.stale {
        flags = flags.child(
            Alert::warning(
                "recent-stale",
                "部分账号的索引已超过 7 天未完整更新，最近文件列表可能不完整；请重新索引。",
            )
            .title("索引已过时"),
        );
    }
    if results.partial {
        flags = flags.child(
            Alert::info(
                "recent-partial",
                "索引尚未完整（上次扫描部分完成、被取消或出错），最近文件列表可能不完整。",
            )
            .title("索引不完整"),
        );
    }
    if results.truncated {
        flags = flags.child(
            Alert::info(
                "recent-truncated",
                format!("最近文件只显示前 {RECENT_UI_LIMIT} 个；这是本地索引快照，不是完整历史。"),
            )
            .title("列表已截断"),
        );
    }
    flags
}

/// Index-backed recent files grouped by day. Home shows the first three, the
/// Recent route shows the full bounded snapshot. Reveal/copy use the same
/// callbacks as search results: the parent folder is re-listed first.
pub(crate) fn recent_index_list(
    results: &RecentResults,
    actions: &HitActions,
    home: bool,
    cx: &App,
) -> Div {
    let theme = cx.theme();
    if results.is_empty() {
        return v_flex()
            .w_full()
            .items_center()
            .gap_2()
            .p_4()
            .child(
                Icon::new(IconName::Clock)
                    .small()
                    .text_color(theme.muted_foreground),
            )
            .child(
                div()
                    .text_sm()
                    .text_color(theme.muted_foreground)
                    .child("索引中还没有文件记录；建立索引后会显示文件名级的最近修改。"),
            );
    }
    let mut body = v_flex().w_full().gap_3();
    for day in &results.days {
        let mut section = v_flex().w_full().gap_1().child(
            h_flex()
                .w_full()
                .gap_2()
                .items_center()
                .child(
                    div()
                        .text_xs()
                        .font_semibold()
                        .text_color(theme.muted_foreground)
                        .child(SharedString::from(day.label.clone())),
                )
                .child(
                    div()
                        .text_xs()
                        .text_color(theme.muted_foreground)
                        .child(format!("{} 个文件", day.rows.len())),
                ),
        );
        for row in &day.rows {
            section = section.child(recent_row(row, actions, home, cx));
        }
        body = body.child(section);
    }
    body
}

fn recent_row(row: &RecentRow, actions: &HitActions, compact: bool, cx: &App) -> Stateful<Div> {
    let theme = cx.theme();
    let id = SharedString::from(format!("recent-file-{}-{}", row.account, row.path));
    let hit = row.as_action_hit();
    let reveal_hit = hit.clone();
    let copy_hit = hit.clone();
    let download_hit = hit;
    let reveal = actions.reveal.clone();
    let copy = actions.copy.clone();
    let download = actions.download.clone();

    let mut meta = h_flex()
        .w_full()
        .min_w_0()
        .gap_2()
        .text_xs()
        .text_color(theme.muted_foreground)
        .child(
            div()
                .min_w_0()
                .truncate()
                .font_family(theme.mono_font_family.clone())
                .child(SharedString::from(parent_label(&row.as_action_hit()))),
        )
        .child(
            div()
                .flex_shrink_0()
                .text_color(theme.primary)
                .child(SharedString::from(row.account.clone())),
        )
        .when_some(row.size_bytes, |this, bytes| this.child(human_bytes(bytes)));
    meta = if row.used_indexed_fallback() {
        meta.child(div().flex_shrink_0().child(SharedString::from(format!(
            "索引于 {}（云端未报告修改时间）",
            format_epoch(row.indexed_at)
        ))))
    } else {
        meta.child(div().flex_shrink_0().child(SharedString::from(format!(
            "修改于 {}",
            format_epoch(row.effective_at())
        ))))
    };

    let mut view = h_flex()
        .id(id)
        .w_full()
        .min_w_0()
        .items_center()
        .gap_3()
        .p_2()
        .rounded(theme.radius)
        .border_b_1()
        .border_color(theme.border)
        .child(
            Icon::new(if row.is_dir {
                IconName::Folder
            } else {
                IconName::File
            })
            .small()
            .text_color(if row.is_dir {
                theme.primary
            } else {
                theme.muted_foreground
            }),
        )
        .child(
            v_flex()
                .flex_1()
                .min_w_0()
                .gap_0p5()
                .child(
                    div()
                        .min_w_0()
                        .truncate()
                        .text_sm()
                        .text_color(theme.foreground)
                        .child(SharedString::from(row.name.clone())),
                )
                .child(meta),
        );
    if !compact {
        view = view
            .child(
                Button::new(SharedString::from(format!(
                    "recent-reveal-{}-{}",
                    row.account, row.path
                )))
                .ghost()
                .small()
                .icon(IconName::FolderOpen)
                .label("显示")
                .tooltip("回到浏览页并重新读取所在文件夹")
                .on_click(move |_, window, cx| reveal(reveal_hit.clone(), window, cx)),
            )
            .child(
                Button::new(SharedString::from(format!(
                    "recent-copy-{}-{}",
                    row.account, row.path
                )))
                .small()
                .icon(IconName::Copy)
                .label("复制到目标栏")
                .tooltip("先重新读取云端文件夹，再打开复制审批")
                .on_click(move |_, window, cx| copy(copy_hit.clone(), window, cx)),
            )
            .when(!row.is_dir, |this| {
                this.child(
                    Button::new(SharedString::from(format!(
                        "recent-download-{}-{}",
                        row.account, row.path
                    )))
                    .ghost()
                    .small()
                    .icon(IconName::Download)
                    .label("下载")
                    .tooltip("live 重新确认文件后下载到私密临时目录")
                    .on_click(move |_, window, cx| download(download_hit.clone(), window, cx)),
                )
            });
    }
    view
}

/// Recent local copy records from the journal only. This is a separate,
/// plainly labeled source from the index-backed recent-file snapshot. It is
/// shown when indexing is off or as a distinct section, never merged.
pub(crate) fn recent_list(records: &[CopyRecord], limit: usize, cx: &App) -> Div {
    let theme = cx.theme();
    let mut list = v_flex().w_full().gap_2();
    let recent: Vec<&CopyRecord> = records.iter().rev().take(limit).collect();
    if recent.is_empty() {
        return v_flex()
            .w_full()
            .items_center()
            .gap_2()
            .p_4()
            .child(
                Icon::new(IconName::Clock)
                    .small()
                    .text_color(theme.muted_foreground),
            )
            .child(
                div()
                    .text_sm()
                    .text_color(theme.muted_foreground)
                    .child("还没有本地复制记录"),
            );
    }
    for record in recent {
        let names = record
            .items
            .iter()
            .take(3)
            .map(|item| item.name.clone())
            .collect::<Vec<_>>()
            .join("、");
        let more = record.items.len().saturating_sub(3);
        list = list.child(
            v_flex()
                .w_full()
                .min_w_0()
                .gap_1()
                .p_2()
                .rounded(theme.radius)
                .border_1()
                .border_color(theme.border)
                .child(
                    h_flex()
                        .w_full()
                        .gap_2()
                        .items_center()
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .truncate()
                                .text_sm()
                                .text_color(theme.foreground)
                                .child(SharedString::from(if more > 0 {
                                    format!("{names} 等 {} 项", record.items.len())
                                } else {
                                    names
                                })),
                        )
                        .child(
                            div()
                                .flex_shrink_0()
                                .text_xs()
                                .text_color(record_state_color(record.state, cx))
                                .child(record_state_label(record.state)),
                        ),
                )
                .child(
                    h_flex()
                        .w_full()
                        .min_w_0()
                        .gap_2()
                        .text_xs()
                        .text_color(theme.muted_foreground)
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .truncate()
                                .font_family(theme.mono_font_family.clone())
                                .child(SharedString::from(format!(
                                    "{} → {}",
                                    record.source, record.destination
                                ))),
                        )
                        .child(SharedString::from(format_epoch(record.started_at as i64))),
                ),
        );
    }
    list
}

fn record_state_label(state: CopyRecordState) -> &'static str {
    match state {
        CopyRecordState::Completed => "完成",
        CopyRecordState::Failed => "失败",
        CopyRecordState::Cancelled => "已取消",
        CopyRecordState::Interrupted => "中断",
    }
}

fn record_state_color(state: CopyRecordState, cx: &App) -> Hsla {
    match state {
        CopyRecordState::Completed => cx.theme().success,
        CopyRecordState::Failed => cx.theme().danger,
        CopyRecordState::Cancelled => cx.theme().warning,
        CopyRecordState::Interrupted => cx.theme().warning,
    }
}

fn parent_label(hit: &SearchHit) -> String {
    match hit.path.rsplit_once('/') {
        Some((parent, _)) if !parent.is_empty() => format!("{}:{}", hit.account, parent),
        _ => format!("{}:", hit.account),
    }
}

/// `1700000000` -> `2023-11-14 22:13 UTC`. The catalog stores Unix seconds and
/// std exposes no local offset, so the label says UTC instead of pretending to
/// be local time.
fn format_epoch(seconds: i64) -> String {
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

#[cfg(test)]
mod tests {
    // Explicit imports only: sibling GPUI modules must not shadow `#[test]`.
    use super::{format_epoch, parent_label};
    use olyvo_catalog::{RankTier, SearchHit};

    fn hit(path: &str) -> SearchHit {
        SearchHit {
            entry_id: 1,
            account_id: 1,
            account: "drive".to_owned(),
            path: path.to_owned(),
            name: path.rsplit('/').next().unwrap_or(path).to_owned(),
            is_dir: false,
            size_bytes: Some(1),
            modified_at: Some(0),
            indexed_at: 0,
            tier: RankTier::Prefix,
        }
    }

    #[test]
    fn result_rows_name_the_account_and_parent_folder() {
        assert_eq!(
            parent_label(&hit("docs/2024/report.pdf")),
            "drive:docs/2024"
        );
        assert_eq!(parent_label(&hit("report.pdf")), "drive:");
    }

    #[test]
    fn epoch_formatting_is_stable_and_utc() {
        assert_eq!(format_epoch(0), "1970-01-01 00:00 UTC");
        assert_eq!(format_epoch(1_700_000_000), "2023-11-14 22:13 UTC");
        assert_eq!(format_epoch(-1), "1969-12-31 23:59 UTC");
    }
}
