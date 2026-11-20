//! Slide-in 280px Inspector drawer inside the floating workspace card.
//!
//! Displays a human-readable summary card, M35 capability/verification status
//! (honestly conservative when unprobed), primary actions (Open/Download,
//! Copy to..., Copy Path), and a collapsible "技术信息" disclosure section.

use crate::session::{Command, ConfigScope};
use crate::store::{SessionStore, StoreEvent};
use crate::theme::{INSPECTOR_WIDTH, Palette, tabular_figures};
use crate::views::format::{format_modified, human_bytes, kind_icon_and_label};
use gpui_kit::assets::IconName;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::scroll::ScrollableElement as _;
use gpui_kit::component::{Disableable as _, Icon, Sizable as _, StyledExt as _, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use olyvo_domain::{CloudEntry, CloudPath};
use std::rc::Rc;

pub(crate) type InspectorDownloadHandler = Rc<dyn Fn(CloudPath, CloudEntry, &mut Window, &mut App)>;
pub(crate) type InspectorCopyHandler = Rc<dyn Fn(&mut Window, &mut App)>;

/// Formats a concise multi-item total size label. Returns `None` when any item
/// is a folder or has unknown byte size so totals are never guessed.
pub(crate) fn selection_total_label(entries: &[CloudEntry]) -> SharedString {
    let total = entries
        .iter()
        .try_fold(0_u64, |sum, entry| entry.bytes.map(|bytes| sum + bytes));
    total
        .map(human_bytes)
        .unwrap_or_else(|| SharedString::from("包含文件夹，大小未知"))
}

pub(crate) fn config_scope_label(scope: ConfigScope) -> &'static str {
    match scope {
        ConfigScope::Default => "默认 / 托管路径",
        ConfigScope::AppOwned => "应用独占 rclone.conf",
    }
}

pub(crate) struct InspectorView {
    store: Entity<SessionStore>,
    on_download: InspectorDownloadHandler,
    on_copy: InspectorCopyHandler,
    tech_expanded: bool,
    copied_path_feedback: bool,
    _subscriptions: Vec<Subscription>,
}

impl InspectorView {
    pub(crate) fn new(
        store: Entity<SessionStore>,
        on_download: InspectorDownloadHandler,
        on_copy: InspectorCopyHandler,
        cx: &mut Context<Self>,
    ) -> Self {
        let sub = cx.subscribe(&store, |this, _store, _event: &StoreEvent, cx| {
            this.copied_path_feedback = false;
            cx.notify();
        });
        Self {
            store,
            on_download,
            on_copy,
            tech_expanded: false,
            copied_path_feedback: false,
            _subscriptions: vec![sub],
        }
    }

    fn detail_row(label: &'static str, value: SharedString, palette: &Palette) -> Div {
        h_flex()
            .w_full()
            .min_w_0()
            .items_start()
            .justify_between()
            .gap_2()
            .child(
                div()
                    .flex_shrink_0()
                    .text_xs()
                    .text_color(palette.text_muted)
                    .child(label),
            )
            .child(
                div()
                    .min_w_0()
                    .truncate()
                    .text_right()
                    .text_xs()
                    .font_features(tabular_figures())
                    .text_color(palette.text)
                    .child(value),
            )
    }
}

impl Render for InspectorView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let state = self.store.read(cx).state();
        if !state.inspector_open() {
            return div().into_any_element();
        }

        let palette = Palette::current(cx);
        let selection = state
            .active()
            .selection_entries_with_path()
            .map(|(path, entries)| (path.clone(), entries));
        let copy_possible = state.copy_selection().is_ok();
        let config_scope = selection.as_ref().map(|(path, _)| state.config_scope(path));

        let store_close = self.store.clone();
        let on_download = self.on_download.clone();
        let on_copy = self.on_copy.clone();

        let mut panel = v_flex()
            .id("inspector-drawer")
            .w(INSPECTOR_WIDTH)
            .h_full()
            .flex_shrink_0()
            .overflow_y_scrollbar()
            .border_l_1()
            .border_color(palette.border)
            .bg(palette.card_bg)
            .p_3()
            .gap_3()
            .child(
                h_flex()
                    .w_full()
                    .items_center()
                    .justify_between()
                    .child(
                        div()
                            .text_sm()
                            .font_semibold()
                            .text_color(palette.text)
                            .child("详情"),
                    )
                    .child(
                        Button::new("inspector-close")
                            .ghost()
                            .xsmall()
                            .icon(IconName::X)
                            .tooltip("关闭详情 (⌘I)")
                            .on_click(move |_, _, cx| {
                                store_close.update(cx, |s, cx| {
                                    s.dispatch(Command::SetInspector(false), cx);
                                });
                            }),
                    ),
            );

        let mut copy_path_target: Option<String> = None;
        let mut download_target: Option<(CloudPath, CloudEntry)> = None;

        match &selection {
            Some((path, entries)) if entries.len() == 1 => {
                let entry = &entries[0];
                let (icon, kind_label) = kind_icon_and_label(entry);
                let full_path = path
                    .join(&entry.name)
                    .map(|p| p.to_string())
                    .unwrap_or_else(|_| format!("{path}/{}", entry.name));
                copy_path_target = Some(full_path.clone());
                if !entry.is_dir {
                    download_target = Some((path.clone(), entry.clone()));
                }

                // Summary card
                panel = panel
                    .child(
                        v_flex()
                            .w_full()
                            .p_3()
                            .gap_2()
                            .rounded(px(10.))
                            .bg(palette.elevated_bg)
                            .border_1()
                            .border_color(palette.border)
                            .child(
                                h_flex()
                                    .items_center()
                                    .gap_2p5()
                                    .min_w_0()
                                    .child(
                                        div()
                                            .size(px(34.))
                                            .rounded(px(8.))
                                            .bg(palette.accent_soft)
                                            .flex()
                                            .items_center()
                                            .justify_center()
                                            .flex_shrink_0()
                                            .child(
                                                Icon::new(icon)
                                                    .small()
                                                    .text_color(palette.accent_text),
                                            ),
                                    )
                                    .child(
                                        v_flex()
                                            .min_w_0()
                                            .flex_1()
                                            .gap_0p5()
                                            .child(
                                                div()
                                                    .text_sm()
                                                    .font_semibold()
                                                    .text_color(palette.text)
                                                    .truncate()
                                                    .child(entry.name.clone()),
                                            )
                                            .child(
                                                div()
                                                    .text_xs()
                                                    .text_color(palette.text_muted)
                                                    .child(kind_label),
                                            ),
                                    ),
                            ),
                    )
                    .child(
                        v_flex()
                            .w_full()
                            .gap_2()
                            .child(Self::detail_row(
                                "大小",
                                entry
                                    .bytes
                                    .map(human_bytes)
                                    .unwrap_or_else(|| SharedString::from("—")),
                                &palette,
                            ))
                            .child(Self::detail_row(
                                "修改时间",
                                entry
                                    .modified_at
                                    .as_deref()
                                    .map(format_modified)
                                    .unwrap_or_else(|| SharedString::from("—")),
                                &palette,
                            ))
                            .child(Self::detail_row(
                                "所在目录",
                                SharedString::from(path.to_string()),
                                &palette,
                            )),
                    );
            }
            Some((path, entries)) if entries.len() > 1 => {
                copy_path_target = Some(path.to_string());
                panel = panel
                    .child(
                        v_flex()
                            .w_full()
                            .p_3()
                            .gap_1()
                            .rounded(px(10.))
                            .bg(palette.elevated_bg)
                            .border_1()
                            .border_color(palette.border)
                            .child(
                                div()
                                    .text_sm()
                                    .font_semibold()
                                    .text_color(palette.text)
                                    .child(format!("已选择 {} 个项目", entries.len())),
                            )
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(palette.text_muted)
                                    .truncate()
                                    .child(
                                        entries
                                            .iter()
                                            .take(4)
                                            .map(|e| e.name.as_str())
                                            .collect::<Vec<_>>()
                                            .join("、"),
                                    ),
                            ),
                    )
                    .child(
                        v_flex()
                            .w_full()
                            .gap_2()
                            .child(Self::detail_row(
                                "合计大小",
                                selection_total_label(entries),
                                &palette,
                            ))
                            .child(Self::detail_row(
                                "所在目录",
                                SharedString::from(path.to_string()),
                                &palette,
                            )),
                    );
            }
            _ => {
                panel = panel.child(
                    div()
                        .p_4()
                        .rounded(px(10.))
                        .border_1()
                        .border_color(palette.border)
                        .bg(palette.elevated_bg)
                        .text_xs()
                        .text_color(palette.text_muted)
                        .child("在列表中选择一个文件或文件夹以查看详细信息。"),
                );
            }
        }

        // Honest conservative capability / verification note (M35 pending UI wiring).
        panel = panel.child(
            v_flex()
                .w_full()
                .p_2p5()
                .gap_1()
                .rounded(px(8.))
                .border_1()
                .border_color(palette.border)
                .bg(palette.elevated_bg)
                .child(
                    div()
                        .text_xs()
                        .font_medium()
                        .text_color(palette.text)
                        .child("校验能力与安全策略"),
                )
                .child(
                    div()
                        .text_xs()
                        .text_color(palette.text_muted)
                        .child("仅执行不覆盖复制（--ignore-existing）；未实测远端哈希能力前，回执按保守级别标注校验结果。"),
                ),
        );

        // Primary actions
        panel = panel.child(
            v_flex()
                .w_full()
                .gap_2()
                .when_some(download_target, |this, (path, entry)| {
                    let handler = on_download.clone();
                    this.child(
                        Button::new("inspector-open-download")
                            .primary()
                            .small()
                            .w_full()
                            .icon(IconName::ExternalLink)
                            .label("下载并用默认应用打开")
                            .on_click(move |_, window, cx| {
                                handler(path.clone(), entry.clone(), window, cx);
                            }),
                    )
                })
                .child(
                    Button::new("inspector-copy-to")
                        .when(selection.is_some(), |b| b.outline())
                        .small()
                        .w_full()
                        .icon(IconName::Copy)
                        .label("复制到…")
                        .disabled(!copy_possible)
                        .on_click(move |_, window, cx| {
                            on_copy(window, cx);
                        }),
                )
                .when_some(copy_path_target, |this, path_str| {
                    let copied = self.copied_path_feedback;
                    this.child(
                        Button::new("inspector-copy-path")
                            .ghost()
                            .small()
                            .w_full()
                            .icon(if copied {
                                IconName::CircleCheck
                            } else {
                                IconName::Copy
                            })
                            .label(if copied {
                                "已复制路径"
                            } else {
                                "复制云端路径"
                            })
                            .on_click(cx.listener(move |this, _, _, cx| {
                                cx.write_to_clipboard(ClipboardItem::new_string(path_str.clone()));
                                this.copied_path_feedback = true;
                                cx.notify();
                            })),
                    )
                }),
        );

        // Collapsible "技术信息"
        if let Some((path, entries)) = &selection {
            let expanded = self.tech_expanded;
            let scope_text = config_scope
                .map(config_scope_label)
                .unwrap_or("默认 / 托管路径");
            let mime = if entries.len() == 1 {
                entries[0]
                    .mime_type
                    .as_deref()
                    .filter(|m| !m.is_empty())
                    .unwrap_or("未提供")
            } else {
                "多项选择"
            };

            panel = panel.child(
                v_flex()
                    .w_full()
                    .pt_2()
                    .border_t_1()
                    .border_color(palette.border)
                    .gap_2()
                    .child(
                        Button::new("inspector-tech-toggle")
                            .ghost()
                            .xsmall()
                            .w_full()
                            .icon(if expanded {
                                IconName::ChevronDown
                            } else {
                                IconName::ChevronRight
                            })
                            .label("技术信息")
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.tech_expanded = !this.tech_expanded;
                                cx.notify();
                            })),
                    )
                    .when(expanded, |this| {
                        this.child(Self::detail_row(
                            "配置来源",
                            SharedString::from(scope_text),
                            &palette,
                        ))
                        .child(Self::detail_row(
                            "MIME 类型",
                            SharedString::from(mime),
                            &palette,
                        ))
                        .child(Self::detail_row(
                            "远端标识",
                            SharedString::from(path.remote().to_owned()),
                            &palette,
                        ))
                    }),
            );
        }

        panel.into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::{config_scope_label, selection_total_label};
    use crate::session::ConfigScope;
    use olyvo_domain::CloudEntry;

    #[test]
    fn selection_total_label_handles_known_and_unknown_sizes() {
        let files = vec![
            CloudEntry {
                name: "a.txt".into(),
                is_dir: false,
                bytes: Some(1024),
                modified_at: None,
                mime_type: None,
            },
            CloudEntry {
                name: "b.txt".into(),
                is_dir: false,
                bytes: Some(2048),
                modified_at: None,
                mime_type: None,
            },
        ];
        assert_eq!(selection_total_label(&files).as_ref(), "3.0 KB");

        let with_dir = vec![CloudEntry {
            name: "docs".into(),
            is_dir: true,
            bytes: None,
            modified_at: None,
            mime_type: None,
        }];
        assert_eq!(
            selection_total_label(&with_dir).as_ref(),
            "包含文件夹，大小未知"
        );
    }

    #[test]
    fn config_scope_label_distinguishes_app_owned_and_default() {
        assert_ne!(
            config_scope_label(ConfigScope::Default),
            config_scope_label(ConfigScope::AppOwned)
        );
    }
}
