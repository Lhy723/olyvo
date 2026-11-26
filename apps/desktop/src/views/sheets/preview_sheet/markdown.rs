use crate::theme::palette::Palette;
use crate::views::sheets::preview_helpers::{MarkdownBlock, MarkdownSpan};
use gpui_kit::component::{StyledExt as _, h_flex, v_flex};
use gpui_kit::*;

pub(super) fn markdown_spans(spans: Vec<MarkdownSpan>, p: &Palette, mono: &SharedString) -> Div {
    let mut row = h_flex().flex_wrap().min_w_0().gap_1();
    for span in spans {
        row = row.child(match span {
            MarkdownSpan::Text(text) => div().text_xs().text_color(p.text).child(text),
            MarkdownSpan::Code(code) => div()
                .px_1()
                .rounded(px(3.))
                .bg(p.elevated_bg)
                .font_family(mono.clone())
                .text_xs()
                .text_color(p.accent_text)
                .child(code),
        });
    }
    row
}

pub(super) fn render_markdown_blocks(
    blocks: Vec<MarkdownBlock>,
    p: &Palette,
    mono: &SharedString,
) -> Stateful<Div> {
    let mut view = v_flex()
        .id("preview-markdown-scroll")
        .w_full()
        .h(px(360.))
        .overflow_y_scroll()
        .p_3()
        .rounded(px(10.))
        .bg(p.sidebar_bg)
        .border_1()
        .border_color(p.border)
        .gap_2();
    for (index, block) in blocks.into_iter().enumerate() {
        view = view.child(match block {
            MarkdownBlock::Heading(level, spans) => div()
                .id(SharedString::from(format!("preview-md-heading-{index}")))
                .text_size(match level {
                    1 => px(20.),
                    2 => px(17.),
                    3 => px(15.),
                    _ => px(13.),
                })
                .font_semibold()
                .text_color(p.text)
                .child(markdown_spans(spans, p, mono)),
            MarkdownBlock::Paragraph(spans) => div()
                .id(SharedString::from(format!("preview-md-paragraph-{index}")))
                .child(markdown_spans(spans, p, mono)),
            MarkdownBlock::List(items) => {
                let mut list = v_flex()
                    .id(SharedString::from(format!("preview-md-list-{index}")))
                    .w_full()
                    .gap_1();
                for (item_index, spans) in items.into_iter().enumerate() {
                    list = list.child(
                        h_flex()
                            .id(SharedString::from(format!(
                                "preview-md-item-{index}-{item_index}"
                            )))
                            .w_full()
                            .gap_2()
                            .child(div().text_xs().text_color(p.accent_text).child("•"))
                            .child(markdown_spans(spans, p, mono)),
                    );
                }
                list
            }
            MarkdownBlock::Code(code) => div()
                .id(SharedString::from(format!("preview-md-code-{index}")))
                .w_full()
                .p_2()
                .rounded(px(6.))
                .bg(p.elevated_bg)
                .font_family(mono.clone())
                .text_xs()
                .text_color(p.text)
                .child(code),
        });
    }
    view
}
