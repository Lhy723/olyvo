//! Read-only current-directory comparison for the two Browse panes.

use crate::services::transfer_service::TransferRequest;
use crate::theme::{Palette, tabular_figures};
use crate::views::components::section_card;
use crate::views::format::human_bytes;
use gpui_kit::assets::IconName;
use gpui_kit::component::{
    Disableable as _, Icon, Selectable as _, Sizable as _, StyledExt as _, WindowExt as _,
    alert::Alert,
    button::{Button, ButtonVariants as _},
    h_flex,
    spinner::Spinner,
    v_flex,
};
use gpui_kit::*;
use olyvo_domain::{
    CloudPath, FolderCopyPlan, FolderDiffEntry, FolderDiffSummary, compare_directories,
};
use std::rc::Rc;

const MAX_GROUP_ROWS: usize = 200;

pub(crate) type FolderDiffCopyHandler = Rc<dyn Fn(TransferRequest, &mut Window, &mut App)>;

enum DiffLoad {
    Loading,
    Ready(FolderDiffSummary),
    Failed,
}

pub(crate) struct FolderDiffView {
    left: CloudPath,
    right: CloudPath,
    load: DiffLoad,
    show_identical: bool,
    on_copy: FolderDiffCopyHandler,
}

impl FolderDiffView {
    pub(crate) fn new(
        left: CloudPath,
        right: CloudPath,
        on_copy: FolderDiffCopyHandler,
        cx: &mut Context<Self>,
    ) -> Self {
        let left_work = {
            let left = left.clone();
            cx.background_spawn(async move { crate::infra::rclone_backend::list_location(&left) })
        };
        let right_work = {
            let right = right.clone();
            cx.background_spawn(async move { crate::infra::rclone_backend::list_location(&right) })
        };
        let this = cx.entity().downgrade();
        cx.spawn(async move |_this, cx| {
            let left = left_work.await;
            let right = right_work.await;
            cx.update(|cx| {
                let Some(view) = this.upgrade() else {
                    return;
                };
                view.update(cx, |view, cx| {
                    view.load = match (left, right) {
                        (Ok(left), Ok(right)) => {
                            DiffLoad::Ready(compare_directories(&left, &right))
                        }
                        _ => DiffLoad::Failed,
                    };
                    cx.notify();
                });
            });
        })
        .detach();
        Self {
            left,
            right,
            load: DiffLoad::Loading,
            show_identical: false,
            on_copy,
        }
    }

    fn copy_plan(&self, left_to_right: bool) -> Option<FolderCopyPlan> {
        match &self.load {
            DiffLoad::Ready(summary) => {
                summary.copy_request(&self.left, &self.right, left_to_right)
            }
            _ => None,
        }
    }

    fn copy(&mut self, left_to_right: bool, window: &mut Window, cx: &mut Context<Self>) {
        let Some(plan) = self.copy_plan(left_to_right) else {
            return;
        };
        let request = TransferRequest {
            source: plan.source,
            destination: plan.destination,
            items: plan.items,
        };
        window.close_dialog(cx);
        (self.on_copy)(request, window, cx);
    }

    fn row(name: &str, bytes: Option<u64>, palette: &Palette) -> Div {
        h_flex()
            .w_full()
            .min_w_0()
            .items_center()
            .gap_2()
            .px_2()
            .py_1()
            .text_xs()
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_color(palette.text)
                    .child(name.to_owned()),
            )
            .child(
                div()
                    .flex_shrink_0()
                    .font_features(tabular_figures())
                    .text_color(palette.text_muted)
                    .child(bytes.map_or_else(
                        || "大小未知".to_owned(),
                        |bytes| human_bytes(bytes).to_string(),
                    )),
            )
    }

    fn group(title: &str, entries: &[&FolderDiffEntry], palette: &Palette) -> Div {
        let mut group = section_card(palette).child(
            div()
                .text_sm()
                .font_semibold()
                .text_color(palette.text)
                .child(title.to_owned()),
        );
        for entry in entries.iter().take(MAX_GROUP_ROWS) {
            group =
                group.child(match entry {
                    FolderDiffEntry::OnlyInLeft(entry) | FolderDiffEntry::OnlyInRight(entry) => {
                        Self::row(&entry.name, entry.bytes, palette).into_any_element()
                    }
                    FolderDiffEntry::SizeMismatch {
                        left,
                        right,
                        size_differs,
                        modified_differs,
                    } => v_flex()
                        .w_full()
                        .gap_0p5()
                        .child(Self::row(&left.name, left.bytes, palette))
                        .child(div().px_2().text_xs().text_color(palette.text_muted).child(
                            format!(
                                "右侧 {} · 大小不同 {} · 修改时间不同 {}",
                                right.bytes.map_or_else(
                                    || "大小未知".to_owned(),
                                    |bytes| human_bytes(bytes).to_string()
                                ),
                                size_differs,
                                modified_differs,
                            ),
                        ))
                        .into_any_element(),
                    FolderDiffEntry::Identical { left, .. } => {
                        Self::row(&left.name, left.bytes, palette).into_any_element()
                    }
                });
        }
        if entries.len() > MAX_GROUP_ROWS {
            group = group.child(
                div()
                    .text_xs()
                    .text_color(palette.text_muted)
                    .child(format!(
                        "仅显示前 {MAX_GROUP_ROWS} 项，其余 {} 项未展开。",
                        entries.len() - MAX_GROUP_ROWS
                    )),
            );
        }
        group
    }
}

impl Render for FolderDiffView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let palette = Palette::current(cx);
        let mut body = v_flex().w_full().gap_3().child(
            section_card(&palette)
                .child(
                    h_flex()
                        .w_full()
                        .items_center()
                        .gap_2()
                        .child(div().flex_1().min_w_0().truncate().text_xs().text_color(palette.text).child(self.left.to_string()))
                        .child(Icon::new(IconName::ArrowRight).small().text_color(palette.accent_text))
                        .child(div().flex_1().min_w_0().truncate().text_xs().text_color(palette.text).child(self.right.to_string())),
                )
                .child(div().text_xs().text_color(palette.text_muted).child(
                    "仅对比两侧当前目录的实时列表，不递归、不自动写入。大小或修改时间不同的同名项默认跳过。",
                )),
        );

        body = body.child(match &self.load {
            DiffLoad::Loading => v_flex()
                .h(px(240.))
                .w_full()
                .items_center()
                .justify_center()
                .gap_2()
                .child(Spinner::new().small())
                .child(div().text_xs().text_color(palette.text_muted).child("正在读取两侧当前目录…"))
                .into_any_element(),
            DiffLoad::Failed => Alert::error(
                "folder-diff-load-failed",
                "无法读取两侧当前目录。没有开始任何复制；请检查网络或授权后重试。",
            )
            .title("目录对比失败")
            .into_any_element(),
            DiffLoad::Ready(summary) => {
                let left_plan = self.copy_plan(true);
                let right_plan = self.copy_plan(false);
                let left_count = left_plan.as_ref().map_or(0, |plan| plan.items.len());
                let right_count = right_plan.as_ref().map_or(0, |plan| plan.items.len());
                let only_left: Vec<_> = summary.entries.iter().filter(|entry| matches!(entry, FolderDiffEntry::OnlyInLeft(_))).collect();
                let only_right: Vec<_> = summary.entries.iter().filter(|entry| matches!(entry, FolderDiffEntry::OnlyInRight(_))).collect();
                let mismatched: Vec<_> = summary.entries.iter().filter(|entry| matches!(entry, FolderDiffEntry::SizeMismatch { .. })).collect();
                let identical: Vec<_> = summary.entries.iter().filter(|entry| matches!(entry, FolderDiffEntry::Identical { .. })).collect();
                let mut content = v_flex().w_full().gap_3()
                    .child(
                        h_flex().w_full().flex_wrap().items_center().gap_2()
                            .child(
                                Button::new("folder-diff-copy-left")
                                    .primary()
                                    .small()
                                    .icon(IconName::ArrowRight)
                                    .label(format!("将仅左侧文件复制到右侧（{left_count}）"))
                                    .disabled(left_count == 0)
                                    .on_click(cx.listener(|this, _, window, cx| this.copy(true, window, cx))),
                            )
                            .child(
                                Button::new("folder-diff-copy-right")
                                    .primary()
                                    .small()
                                    .icon(IconName::ArrowLeft)
                                    .label(format!("将仅右侧文件复制到左侧（{right_count}）"))
                                    .disabled(right_count == 0)
                                    .on_click(cx.listener(|this, _, window, cx| this.copy(false, window, cx))),
                            ),
                    )
                    .child(Alert::info(
                        "folder-diff-no-overwrite",
                        "复制仍会进入现有预览审批，并使用 --ignore-existing。同名大小/修改时间不同的文件不会自动覆盖。",
                    ))
                    .child(Self::group(&format!("仅左侧存在（{}）", only_left.len()), &only_left, &palette))
                    .child(Self::group(&format!("仅右侧存在（{}）", only_right.len()), &only_right, &palette))
                    .child(Self::group(&format!("同名但大小/修改时间不同（{}）", mismatched.len()), &mismatched, &palette));
                if !identical.is_empty() {
                    content = content.child(
                        Button::new("folder-diff-toggle-identical")
                            .ghost()
                            .small()
                            .label(format!("完全一致（{}）· {}", identical.len(), if self.show_identical { "收起" } else { "展开" }))
                            .selected(self.show_identical)
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.show_identical = !this.show_identical;
                                cx.notify();
                            })),
                    );
                    if self.show_identical {
                        content = content.child(Self::group("完全一致", &identical, &palette));
                    }
                }
                content.into_any_element()
            }
        });
        body
    }
}

pub(crate) fn open_folder_diff_sheet(
    left: CloudPath,
    right: CloudPath,
    on_copy: FolderDiffCopyHandler,
    window: &mut Window,
    cx: &mut App,
) {
    let view = cx.new(|cx| FolderDiffView::new(left, right, on_copy, cx));
    window.open_dialog(cx, move |dialog, _window, _cx| {
        dialog.title("对比两栏目录").w(px(760.)).child(view.clone())
    });
}

#[cfg(test)]
mod tests {
    use olyvo_domain::{CloudEntry, CloudPath, compare_directories};

    #[test]
    fn desktop_copy_plan_excludes_mismatches_and_directories() {
        let left = CloudPath::parse("drive:a").unwrap();
        let right = CloudPath::parse("backup:b").unwrap();
        let file = |name: &str, bytes| CloudEntry {
            name: name.into(),
            is_dir: false,
            bytes,
            mime_type: None,
            modified_at: None,
        };
        let mut folder = file("folder", None);
        folder.is_dir = true;
        let summary = compare_directories(
            &[file("left.txt", Some(1)), file("same.txt", Some(1)), folder],
            &[file("right.txt", Some(2)), file("same.txt", Some(9))],
        );
        let plan = summary.copy_request(&left, &right, true).unwrap();
        assert_eq!(plan.items.len(), 1);
        assert_eq!(plan.items[0].name, "left.txt");
        assert_eq!(plan.destination, right);
    }
}
