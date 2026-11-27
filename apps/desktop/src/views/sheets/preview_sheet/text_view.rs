use crate::infra::media_meta::{MediaMetadata, PreviewKind};
use crate::theme::palette::{Palette, tabular_figures};
use crate::views::sheets::preview_helpers::{parse_markdown, pretty_json, structured_kind};
use gpui_kit::assets::IconName;
use gpui_kit::component::{
    ActiveTheme as _, Disableable as _, Icon, Selectable as _, Sizable as _, StyledExt as _,
    alert::Alert,
    button::{Button, ButtonVariants as _},
    h_flex,
    input::{Editor, Input},
    spinner::Spinner,
    v_flex,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use std::{ops::Range, rc::Rc};

use super::markdown::render_markdown_blocks;
use super::{EditPhase, PreviewContent, PreviewSheet};

pub(super) fn render_text_view(
    sheet: &mut PreviewSheet,
    p: &Palette,
    mono: &SharedString,
    cx: &mut Context<PreviewSheet>,
) -> AnyElement {
    let PreviewContent::Text {
        text,
        truncated,
        line_count,
        saved_banner,
    } = &sheet.content
    else {
        unreachable!()
    };
    let text = text.clone();
    let truncated = *truncated;
    let line_count = *line_count;
    let saved_banner = saved_banner.clone();
    let editable = !truncated;
    sheet.ensure_text_layout(&text);
    let mut col = v_flex().w_full().gap_2();
    if let Some(banner) = saved_banner {
        col = col.child(Alert::info("preview-text-status", banner.clone()));
    }
    if let Some(notice) = text_truncation_notice(truncated, line_count) {
        col = col.child(Alert::info("preview-text-trunc", notice));
    }
    if sheet.find_open {
        col = col.child(
            h_flex()
                .w_full()
                .items_center()
                .gap_2()
                .p_2()
                .rounded(px(8.))
                .bg(p.elevated_bg)
                .border_1()
                .border_color(p.border)
                .child(
                    div().w(px(280.)).child(
                        Input::new(&sheet.find_input).small().prefix(
                            Icon::new(IconName::Search)
                                .xsmall()
                                .text_color(p.text_muted),
                        ),
                    ),
                )
                .child(
                    div()
                        .min_w(px(70.))
                        .text_xs()
                        .text_color(p.text_muted)
                        .child(sheet.find.label()),
                )
                .child(
                    Button::new("preview-find-previous")
                        .ghost()
                        .small()
                        .label("上一个")
                        .on_click(cx.listener(|this, _, _, cx| this.step_find(false, cx))),
                )
                .child(
                    Button::new("preview-find-next")
                        .ghost()
                        .small()
                        .label("下一个")
                        .on_click(cx.listener(|this, _, _, cx| this.step_find(true, cx))),
                )
                .child(
                    Button::new("preview-find-close")
                        .ghost()
                        .small()
                        .label("关闭查找")
                        .on_click(cx.listener(|this, _, _, cx| this.close_find(cx))),
                ),
        );
    }
    let structured = structured_kind(&sheet.entry.name);
    let show_structured = sheet.text_structured && structured.is_some();
    let body = if show_structured {
        match structured {
            Some(crate::views::sheets::preview_helpers::StructuredKind::Markdown) => {
                render_markdown_blocks(parse_markdown(&text), p, mono).into_any_element()
            }
            Some(crate::views::sheets::preview_helpers::StructuredKind::Json) => {
                match pretty_json(&text) {
                    Ok(pretty) => {
                        sheet.rebuild_text_layout(&pretty);
                        source_text_view(sheet, p, mono, cx).into_any_element()
                    }
                    Err(message) => v_flex()
                        .w_full()
                        .gap_2()
                        .child(Alert::warning("preview-json-invalid", message))
                        .child(source_text_view(sheet, p, mono, cx))
                        .into_any_element(),
                }
            }
            None => source_text_view(sheet, p, mono, cx).into_any_element(),
        }
    } else {
        source_text_view(sheet, p, mono, cx).into_any_element()
    };
    col = col.child(body);
    col.child(
                        h_flex()
                            .justify_between()
                            .items_center()
                            .gap_2()
                            .child(
                                div()
                                    .text_xs()
                                    .font_features(tabular_figures())
                                    .text_color(p.text_subtle)
                                    .child(format!("共 {line_count} 行")),
                            )
                            .child(
                                h_flex()
                                    .items_center()
                                    .gap_2()
                                    .when_some(structured, |row, kind| {
                                        row.child(
                                            Button::new("preview-text-mode")
                                                .ghost()
                                                .small()
                                                .label(match kind {
                                                    crate::views::sheets::preview_helpers::StructuredKind::Markdown => {
                                                        if show_structured { "查看源码" } else { "结构化阅读" }
                                                    }
                                                    crate::views::sheets::preview_helpers::StructuredKind::Json => {
                                                        if show_structured { "查看源码" } else { "美化 JSON" }
                                                    }
                                                })
                                                .on_click(cx.listener(|this, _, _, cx| {
                                                    this.toggle_structured_text(cx);
                                                })),
                                        )
                                    })
                                    .when(editable && !show_structured, |row| {
                                        row.child(
                                            Button::new("preview-edit-text")
                                                .primary()
                                                .small()
                                                .icon(IconName::File)
                                                .label("编辑并安全回写")
                                                .on_click(cx.listener(|this, _, window, cx| {
                                                    this.begin_text_edit(window, cx);
                                                })),
                                        )
                                    })
                                    .child(
                                        Button::new("preview-find-open")
                                            .ghost().small().icon(IconName::Search).label("查找")
                                            .accessibility_label("查找文本")
                                            .on_click(cx.listener(|this, _, window, cx| this.open_find(window, cx))),
                                    )
                                    .child(
                                        Button::new("preview-word-wrap")
                                            .ghost().small()
                                            .label(if sheet.word_wrap { "自动换行：开" } else { "自动换行：关" })
                                            .selected(sheet.word_wrap)
                                            .on_click(cx.listener(|this, _, _, cx| this.toggle_word_wrap(cx))),
                                    )
                                    .child(
                                        Button::new("preview-copy-text")
                                            .ghost()
                                            .small()
                                            .icon(IconName::Copy)
                                            .label(if sheet.copied_text {
                                                "已复制文本"
                                            } else {
                                                "复制全部内容"
                                            })
                                            .accessibility_label(if sheet.copied_text {
                                                "已复制文本"
                                            } else {
                                                "复制全部内容"
                                            })
                                            .on_click(cx.listener(|this, _, window, cx| {
                                                this.copy_all_text(window, cx);
                                            })),
                                    ),
                            ),
                    )
                    .into_any_element()
}

pub(super) fn render_editing_view(
    sheet: &PreviewSheet,
    p: &Palette,
    cx: &mut Context<PreviewSheet>,
) -> AnyElement {
    let PreviewContent::Editing(session) = &sheet.content else {
        unreachable!()
    };
    let backup_hint = format!(
        "已写入 0600 编辑前备份：{}；回写前将校验云端文件是否被外部修改。",
        session.backup.path.display()
    );
    let is_saving = matches!(session.phase, EditPhase::Saving);
    let mut col = v_flex().w_full().gap_2p5();
    match &session.phase {
        EditPhase::Editing => {
            col = col.child(Alert::info("preview-edit-backup-note", backup_hint));
        }
        EditPhase::Saving => {
            col = col.child(
                h_flex()
                    .w_full()
                    .p_2p5()
                    .gap_2()
                    .items_center()
                    .rounded(px(8.))
                    .bg(p.elevated_bg)
                    .border_1()
                    .border_color(p.border)
                    .child(Spinner::new().small())
                    .child(
                        div()
                            .text_xs()
                            .text_color(p.text_muted)
                            .child("正在校验云端基线并写回更新…"),
                    ),
            );
        }
        EditPhase::Conflict { reason, .. } => {
            col = col.child(
                v_flex()
                    .w_full()
                    .gap_2()
                    .p_3()
                    .rounded(px(10.))
                    .bg(p.elevated_bg)
                    .border_1()
                    .border_color(p.border_strong)
                    .child(
                        Alert::warning("preview-edit-conflict", reason.clone())
                            .title("检测到远端并发修改，已阻止覆盖"),
                    )
                    .child(
                        h_flex()
                            .w_full()
                            .items_center()
                            .gap_2()
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .child(Input::new(&session.save_as_input).small()),
                            )
                            .child(
                                Button::new("preview-edit-save-as")
                                    .primary()
                                    .small()
                                    .label("另存为新文件")
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.save_edit(true, cx);
                                    })),
                            ),
                    ),
            );
        }
        EditPhase::SaveError(msg) => {
            col = col.child(Alert::error("preview-edit-err", msg.clone()).title("未能写回云端"));
        }
    }

    col.child(
        div()
            .w_full()
            .h(px(350.))
            .rounded(px(10.))
            .overflow_hidden()
            .border_1()
            .border_color(p.border)
            .child(Editor::new(&session.editor).h(px(350.)).disabled(is_saving)),
    )
    .child(
        h_flex()
            .w_full()
            .justify_between()
            .items_center()
            .child(
                Button::new("preview-edit-discard")
                    .ghost()
                    .small()
                    .disabled(is_saving)
                    .label("退出编辑（保留本地备份）")
                    .on_click(cx.listener(|this, _, _, cx| {
                        let text = match &this.content {
                            PreviewContent::Editing(s) => s.editor.read(cx).value().to_string(),
                            _ => String::new(),
                        };
                        let lines = text.lines().count();
                        this.content = PreviewContent::Text {
                            text,
                            truncated: false,
                            line_count: lines,
                            saved_banner: Some("已退出编辑模式，未对云端文件执行写入。".to_owned()),
                        };
                        this.text_layout = None;
                        cx.notify();
                    })),
            )
            .child(
                Button::new("preview-edit-save")
                    .primary()
                    .small()
                    .disabled(is_saving)
                    .label(if is_saving {
                        "正在回写…"
                    } else {
                        "校验并回写云端"
                    })
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.save_edit(false, cx);
                    })),
            ),
    )
    .into_any_element()
}

pub(super) fn render_native_card(
    sheet: &PreviewSheet,
    meta: &MediaMetadata,
    action_status: &Option<String>,
    opening_ql: &bool,
    icon: IconName,
    p: &Palette,
    cx: &mut Context<PreviewSheet>,
) -> AnyElement {
    let mut details = v_flex().w_full().gap_1p5();
    if let Some(res) = meta.resolution_label() {
        details = details.child(meta_row("分辨率", res, p));
    }
    if let Some(dur) = meta.duration_label() {
        details = details.child(meta_row("时长", dur, p));
    }
    if let Some(title) = &meta.audio_title {
        details = details.child(meta_row("标题", title.clone(), p));
    }
    if let Some(artist) = &meta.audio_artist {
        details = details.child(meta_row("艺术家", artist.clone(), p));
    }
    if let Some(album) = &meta.audio_album {
        details = details.child(meta_row("专辑", album.clone(), p));
    }
    v_flex()
        .w_full()
        .p_5()
        .gap_3()
        .items_center()
        .rounded(px(10.))
        .bg(p.sidebar_bg)
        .border_1()
        .border_color(p.border)
        .child(Icon::new(icon).large().text_color(p.accent_text))
        .child(
            div()
                .text_sm()
                .font_medium()
                .text_color(p.text)
                .child(match sheet.kind {
                    PreviewKind::QuickLookNative => {
                        "该格式支持调用 macOS 原生快速查看（PDF / 音视频 / Office）"
                    }
                    _ => "该二进制或归档文件无法直接文本预览",
                }),
        )
        .when(!meta.is_empty(), |col| {
            col.child(
                v_flex()
                    .w_full()
                    .max_w(px(360.))
                    .p_2p5()
                    .rounded(px(8.))
                    .bg(p.card_bg)
                    .border_1()
                    .border_color(p.border)
                    .child(details),
            )
        })
        .child(
            Button::new("preview-quick-look-btn")
                .primary()
                .icon(IconName::Eye)
                .disabled(*opening_ql)
                .label(if *opening_ql {
                    "正在打开快速查看…"
                } else {
                    "调用系统快速查看 (Quick Look)"
                })
                .accessibility_label(if *opening_ql {
                    "正在打开快速查看…"
                } else {
                    "调用系统快速查看 (Quick Look)"
                })
                .on_click(cx.listener(|this, _, _, cx| {
                    this.trigger_quick_look(cx);
                })),
        )
        .when_some(action_status.as_ref(), |col, status| {
            col.child(
                div()
                    .text_xs()
                    .text_color(p.text_muted)
                    .child(status.clone()),
            )
        })
        .into_any_element()
}

fn meta_row(label: &'static str, value: String, p: &Palette) -> Div {
    h_flex()
        .w_full()
        .justify_between()
        .gap_2()
        .text_xs()
        .child(div().text_color(p.text_subtle).child(label))
        .child(
            div()
                .font_features(tabular_figures())
                .text_color(p.text)
                .truncate()
                .child(value),
        )
}

pub(crate) fn text_truncation_notice(truncated: bool, line_count: usize) -> Option<String> {
    truncated.then(|| {
        format!(
            "文件较大，当前仅流式预览前 512 KB（共 {line_count} 行）；如需完整阅读请点击下方「下载并用默认应用打开」。"
        )
    })
}

const PREVIEW_LINE_HEIGHT: f32 = 18.0;
const PREVIEW_WRAP_COLUMNS: u32 = 96;

#[derive(Debug)]
pub(crate) struct TextLayout {
    lines: Vec<String>,
    /// UTF-8 byte range in the original text for each visual line.
    ranges: Vec<Range<usize>>,
    source_len: usize,
    word_wrap: bool,
}

impl TextLayout {
    pub(super) fn build(text: &str, word_wrap: bool) -> Self {
        let mut lines = Vec::new();
        let mut ranges = Vec::new();
        if text.is_empty() {
            lines.push(String::new());
            ranges.push(0..0);
        } else {
            let mut offset = 0;
            for raw in text.split_inclusive('\n') {
                let line = raw.strip_suffix('\n').unwrap_or(raw);
                let line_start = offset;
                if word_wrap {
                    for (chunk, range) in wrap_line(line, PREVIEW_WRAP_COLUMNS) {
                        lines.push(chunk.to_owned());
                        ranges.push((line_start + range.start)..(line_start + range.end));
                    }
                } else {
                    lines.push(line.to_owned());
                    ranges.push(line_start..(line_start + line.len()));
                }
                offset += raw.len();
            }
        }
        Self {
            lines,
            ranges,
            source_len: text.len(),
            word_wrap,
        }
    }

    pub(super) fn matches(&self, text: &str, word_wrap: bool) -> bool {
        self.source_len == text.len() && self.word_wrap == word_wrap
    }

    pub(super) fn len(&self) -> usize {
        self.lines.len()
    }

    pub(super) fn line(&self, index: usize) -> Option<&str> {
        self.lines.get(index).map(String::as_str)
    }

    pub(super) fn range(&self, index: usize) -> Option<&Range<usize>> {
        self.ranges.get(index)
    }

    pub(super) fn line_for_offset(&self, offset: usize) -> usize {
        if self.ranges.is_empty() {
            return 0;
        }
        self.ranges
            .partition_point(|range| range.start <= offset)
            .saturating_sub(1)
            .min(self.ranges.len() - 1)
    }
}

fn display_columns(ch: char) -> u32 {
    if ch.is_ascii() { 1 } else { 2 }
}

fn wrap_line(line: &str, max_columns: u32) -> Vec<(&str, Range<usize>)> {
    let mut rows = Vec::new();
    let mut start = 0;
    let mut columns = 0;
    for (index, ch) in line.char_indices() {
        let width = display_columns(ch);
        if columns + width > max_columns && index > start {
            rows.push((&line[start..index], start..index));
            start = index;
            columns = 0;
        }
        columns += width;
    }
    rows.push((&line[start..], start..line.len()));
    rows
}

impl PreviewSheet {
    pub(super) fn ensure_text_layout(&mut self, text: &str) {
        if !self
            .text_layout
            .as_ref()
            .is_some_and(|layout| layout.matches(text, self.word_wrap))
        {
            self.rebuild_text_layout(text);
        }
    }

    pub(super) fn rebuild_text_layout(&mut self, text: &str) {
        self.text_layout = Some(Rc::new(TextLayout::build(text, self.word_wrap)));
    }

    pub(super) fn text_layout(&self) -> Option<&TextLayout> {
        self.text_layout.as_deref()
    }

    pub(super) fn render_preview_text_lines(
        &mut self,
        range: Range<usize>,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let palette = Palette::current(cx);
        let mono = cx.theme().mono_font_family.clone();
        let Some(layout) = self.text_layout.as_ref() else {
            return Vec::new();
        };
        let active = self.find.active();
        range
            .filter_map(|index| {
                let source_range = layout.range(index)?;
                let text = layout.line(index)?;
                let mut row = div()
                    .id(SharedString::from(format!("preview-text-line-{index}")))
                    .h(px(PREVIEW_LINE_HEIGHT))
                    .line_height(px(PREVIEW_LINE_HEIGHT))
                    .whitespace_nowrap()
                    .font_family(mono.clone())
                    .text_xs()
                    .text_color(palette.text);
                let mut cursor = source_range.start;
                for found in self.find.ranges() {
                    let start = found.start.max(source_range.start);
                    let end = found.end.min(source_range.end);
                    if start >= end || found.end <= source_range.start {
                        continue;
                    }
                    if start > cursor {
                        row = row.child(SharedString::from(
                            text[cursor - source_range.start..start - source_range.start]
                                .to_owned(),
                        ));
                    }
                    let highlighted = div()
                        .bg(if active == Some(*found) {
                            palette.accent_soft
                        } else {
                            palette.hover_bg
                        })
                        .text_color(if active == Some(*found) {
                            palette.accent_text
                        } else {
                            palette.text
                        })
                        .child(SharedString::from(
                            text[start - source_range.start..end - source_range.start].to_owned(),
                        ));
                    row = row.child(highlighted);
                    cursor = end;
                }
                if cursor < source_range.end {
                    row = row.child(SharedString::from(
                        text[cursor - source_range.start..].to_owned(),
                    ));
                }
                Some(row.into_any_element())
            })
            .collect()
    }
}

fn source_text_view(
    sheet: &mut PreviewSheet,
    p: &Palette,
    mono: &SharedString,
    cx: &mut Context<PreviewSheet>,
) -> Stateful<Div> {
    let count = sheet.text_layout().map_or(0, TextLayout::len);
    div()
        .id("preview-text-scroll")
        .w_full()
        .h(px(360.))
        .overflow_y_scroll()
        .track_scroll(&sheet.text_scroll)
        .p_3()
        .rounded(px(10.))
        .bg(p.sidebar_bg)
        .border_1()
        .border_color(p.border)
        .font_family(mono.clone())
        .text_xs()
        .text_color(p.text)
        .child(
            uniform_list(
                SharedString::from(format!("preview-text-lines-{}", sheet.entry.name)),
                count,
                cx.processor(PreviewSheet::render_preview_text_lines),
            )
            .line_height(px(PREVIEW_LINE_HEIGHT))
            .size_full(),
        )
}
