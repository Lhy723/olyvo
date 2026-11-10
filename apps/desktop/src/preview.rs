//! Details panel for the currently selected entry. Metadata only: Olyvo never
//! reads or displays file contents.

use crate::ui::{format_modified, human_bytes};
use gpui_kit::assets::IconName;
use gpui_kit::component::{
    ActiveTheme as _, Disableable as _, Sizable as _, StyledExt as _,
    button::{Button, ButtonVariants as _},
    h_flex, v_flex,
};
use gpui_kit::*;
use olyvo_domain::{CloudEntry, CloudPath};
use std::rc::Rc;

type CopyHandler = Rc<dyn Fn(&mut Window, &mut App)>;

/// Fixed-width column that shows metadata for the selected entry and offers
/// the (not yet enabled) copy-to-other-pane entry point.
#[derive(Default)]
pub struct DetailsPanel {
    path: Option<CloudPath>,
    entry: Option<CloudEntry>,
    copy_enabled: bool,
    on_copy: Option<CopyHandler>,
}

impl DetailsPanel {
    pub fn new() -> Self {
        Self::default()
    }

    /// Replaces the shown selection. `path` is the entry's full location.
    pub fn show(&mut self, path: Option<CloudPath>, entry: Option<CloudEntry>) {
        self.path = path;
        self.entry = entry;
    }

    pub fn set_copy_enabled(&mut self, enabled: bool) {
        self.copy_enabled = enabled;
    }

    pub fn on_copy_to_other_pane(&mut self, handler: impl Fn(&mut Window, &mut App) + 'static) {
        self.on_copy = Some(Rc::new(handler));
    }

    fn render_details(&self, entry: &CloudEntry, cx: &App) -> Div {
        let theme = cx.theme();
        let type_value = if entry.is_dir {
            SharedString::from("文件夹")
        } else {
            match entry.mime_type.as_deref() {
                Some(mime) if !mime.is_empty() => SharedString::from(format!("文件 · {mime}")),
                _ => SharedString::from("文件"),
            }
        };
        let size = entry
            .bytes
            .map(human_bytes)
            .unwrap_or_else(|| SharedString::from("—"));
        let modified = entry
            .modified_at
            .as_deref()
            .map(format_modified)
            .unwrap_or_else(|| SharedString::from("—"));
        let location = self
            .path
            .as_ref()
            .map(|path| SharedString::from(path.to_string()))
            .unwrap_or_else(|| SharedString::from("—"));

        let mut copy = Button::new("details-copy-to-other-pane")
            .primary()
            .small()
            .icon(IconName::Copy)
            .label("复制到另一栏")
            .disabled(!self.copy_enabled);
        if let Some(handler) = self.on_copy.clone() {
            copy = copy.on_click(move |_, window, cx| handler(window, cx));
        }

        v_flex()
            .w_full()
            .gap_3()
            .child(detail_row(
                "名称",
                SharedString::from(entry.name.as_str()),
                cx,
            ))
            .child(detail_row("类型", type_value, cx))
            .child(detail_row("大小", size, cx))
            .child(detail_row("修改时间", modified, cx))
            .child(detail_row("位置", location, cx))
            .child(copy)
            .child(
                div()
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .child("复制只写入目标位置，同名文件默认跳过；不会覆盖、删除或移动任何文件。"),
            )
    }
}

fn detail_row(label: &'static str, value: SharedString, cx: &App) -> Div {
    h_flex()
        .w_full()
        .min_w_0()
        .items_start()
        .justify_between()
        .gap_2()
        .child(
            div()
                .flex_shrink_0()
                .text_sm()
                .text_color(cx.theme().muted_foreground)
                .child(label),
        )
        .child(
            div()
                .min_w_0()
                .truncate()
                .text_right()
                .text_sm()
                .text_color(cx.theme().foreground)
                .child(value),
        )
}

impl Render for DetailsPanel {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let mut panel = v_flex()
            .id("details-panel")
            .w(px(280.))
            .h_full()
            .flex_shrink_0()
            .gap_3()
            .p_3()
            .border_l_1()
            .border_color(theme.border)
            .child(
                div()
                    .text_sm()
                    .font_semibold()
                    .text_color(theme.foreground)
                    .child("详情"),
            );

        match &self.entry {
            Some(entry) => panel = panel.child(self.render_details(entry, cx)),
            None => {
                panel = panel.child(
                    div()
                        .text_sm()
                        .text_color(theme.muted_foreground)
                        .child("选择一个文件查看详情"),
                )
            }
        }

        panel
    }
}
