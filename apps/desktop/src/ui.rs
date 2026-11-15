//! Small rendering helpers shared by the window and the browsing pane.

use gpui_kit::component::{ActiveTheme as _, h_flex, table::ColumnSort, v_flex};
use gpui_kit::*;
use olyvo_domain::CloudEntry;

pub(crate) fn centered_panel(panel: impl IntoElement) -> Stateful<Div> {
    div()
        .id("centered-panel")
        .flex_1()
        .h_full()
        .min_w_0()
        .overflow_y_scroll()
        .flex()
        .items_center()
        .justify_center()
        .p_6()
        .child(panel)
}

pub(crate) fn guide_panel() -> Div {
    v_flex().w(px(560.)).gap_4()
}

pub(crate) fn guide_step(index: u8, text: impl Into<SharedString>, cx: &App) -> Div {
    let text: SharedString = text.into();
    h_flex()
        .w_full()
        .items_start()
        .gap_2()
        .child(
            div()
                .flex_shrink_0()
                .text_sm()
                .text_color(cx.theme().primary)
                .child(format!("{index}.")),
        )
        .child(
            div()
                .text_sm()
                .text_color(cx.theme().foreground)
                .child(text),
        )
}

pub(crate) fn command_chip(command: &'static str, cx: &App) -> Div {
    div()
        .w_full()
        .px_3()
        .py_2()
        .rounded(cx.theme().radius)
        .border_1()
        .border_color(cx.theme().border)
        .bg(cx.theme().muted)
        .font_family(cx.theme().mono_font_family.clone())
        .text_sm()
        .child(command)
}

pub(crate) fn readonly_note(cx: &App) -> Div {
    div()
        .text_xs()
        .text_color(cx.theme().muted_foreground)
        .child("Olyvo 复制只写入目标位置：同名默认跳过，不覆盖、不删除；不会读取或显示 rclone 配置内容。")
}

pub(crate) fn entry_size(entry: &CloudEntry) -> u64 {
    entry.bytes.unwrap_or(0)
}

pub(crate) fn sort_entries(entries: &mut [CloudEntry], col_ix: usize, sort: ColumnSort) {
    match (col_ix, sort) {
        (1, ColumnSort::Ascending) => entries.sort_by(|a, b| {
            entry_size(a)
                .cmp(&entry_size(b))
                .then_with(|| a.name.cmp(&b.name))
        }),
        (1, ColumnSort::Descending) => entries.sort_by(|a, b| {
            entry_size(b)
                .cmp(&entry_size(a))
                .then_with(|| a.name.cmp(&b.name))
        }),
        (0, ColumnSort::Descending) => {
            entries.sort_by_cached_key(|entry| std::cmp::Reverse(entry.name.to_lowercase()));
        }
        _ => entries.sort_by_cached_key(|entry| entry.name.to_lowercase()),
    }
}

pub(crate) fn human_bytes(bytes: u64) -> SharedString {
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

/// `2026-11-09T15:52:48.388554290+08:00` -> `2026-11-09 15:52`
pub(crate) fn format_modified(raw: &str) -> SharedString {
    match raw.split_once('T') {
        Some((date, rest)) => {
            let time = rest.get(..5).unwrap_or(rest);
            SharedString::from(format!("{date} {time}"))
        }
        None => SharedString::from(raw),
    }
}

/// `2026-11-09T15:52:48.388554290+08:00` -> `11-09 15:52` for narrow table cells.
pub(crate) fn format_modified_short(raw: &str) -> SharedString {
    match raw.split_once('T') {
        Some((date, rest)) => {
            let day = date.get(5..).unwrap_or(date);
            let time = rest.get(..5).unwrap_or(rest);
            SharedString::from(format!("{day} {time}"))
        }
        None => SharedString::from(raw),
    }
}

/// Wall-clock seconds since the Unix epoch, used for local journal records.
pub(crate) fn unix_now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |duration| duration.as_secs())
}
