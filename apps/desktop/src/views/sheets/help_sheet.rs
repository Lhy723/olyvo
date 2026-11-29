//! Keyboard-shortcut reference sheet (`HelpSheet`) generated from the active
//! macOS / cross-platform shortcut table in the Arc Floating Canvas workspace,
//! plus the `⌘K >` command-palette section derived from `CommandAction::ALL`.
//!
//! Fixes the legacy `help.rs` bug where `Cmd-K` was labeled `"即将支持"`.

use crate::models::command_actions::CommandAction;
use crate::session::Command;
use crate::store::SessionStore;
use crate::theme::palette::Palette;
use gpui_kit::assets::IconName;
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::{
    ActiveTheme as _, Icon, Sizable as _, StyledExt as _, WindowExt as _,
    button::{Button, ButtonVariants as _},
    h_flex, v_flex,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

/// One active keyboard shortcut entry displayed in `HelpSheet`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct ShortcutRow {
    pub category: &'static str,
    pub action: &'static str,
    pub glyph: &'static str,
    pub keystroke: &'static str,
}

impl ShortcutRow {
    /// Human-readable summary line for the `format_help_summary` regression test.
    ///
    /// Test-only by design (V9-1A): the rendered sheet draws category, action,
    /// glyph and keystroke as separate spans; nothing in the shipped UI joins
    /// them, so the helper is not compiled into the binary.
    #[cfg(test)]
    pub(crate) fn summary_line(&self) -> String {
        format!(
            "[{}] {} — {} ({})",
            self.category, self.action, self.glyph, self.keystroke
        )
    }
}

/// Active shortcut table for macOS (`is_mac = true`) or other platforms (`is_mac = false`).
///
/// The chord table is followed by the `⌘K >` command-palette section, which is
/// generated from [`CommandAction::ALL`]: adding a command to the palette makes
/// it appear here in the same commit, so the reference sheet cannot drift.
pub(crate) fn active_shortcuts(is_mac: bool) -> Vec<ShortcutRow> {
    let mut rows = platform_shortcuts(is_mac);
    rows.extend(command_palette_rows(is_mac));
    rows
}

/// One row per implemented `⌘K >` action. The palette is a launcher rather than
/// a chord, so the glyph shows how to reach it and the keystroke column stays
/// empty; the action column already carries the searchable title.
pub(crate) fn command_palette_rows(is_mac: bool) -> Vec<ShortcutRow> {
    let (category, glyph) = if is_mac {
        ("命令面板（⌘K >）", "⌘K >")
    } else {
        ("命令面板（Ctrl+K >）", "Ctrl+K >")
    };
    CommandAction::ALL
        .into_iter()
        .map(|action| ShortcutRow {
            category,
            action: action.spec().title,
            glyph,
            keystroke: "",
        })
        .collect()
}

fn platform_shortcuts(is_mac: bool) -> Vec<ShortcutRow> {
    if is_mac {
        vec![
            ShortcutRow {
                category: "导航与搜索",
                action: "全局跨云搜索",
                glyph: "⌘K",
                keystroke: "Cmd-K",
            },
            ShortcutRow {
                category: "导航与搜索",
                action: "切换标签（第 1–8 个 / 最后一个）",
                glyph: "⌘1…⌘8 / ⌘9",
                keystroke: "Cmd-1..8 / Cmd-9",
            },
            ShortcutRow {
                category: "导航与搜索",
                action: "恢复刚关闭的标签页",
                glyph: "⇧⌘T",
                keystroke: "Cmd-Shift-T",
            },
            ShortcutRow {
                category: "导航与搜索",
                action: "跳转到路径",
                glyph: "⇧⌘G",
                keystroke: "Cmd-Shift-G",
            },
            ShortcutRow {
                category: "导航与搜索",
                action: "折叠/展开侧栏",
                glyph: "⌘\\",
                keystroke: "Cmd-\\",
            },
            ShortcutRow {
                category: "导航与搜索",
                action: "文件详情抽屉",
                glyph: "⌘I",
                keystroke: "Cmd-I",
            },
            ShortcutRow {
                category: "导航与搜索",
                action: "当前目录筛选",
                glyph: "⌘F",
                keystroke: "Cmd-F",
            },
            ShortcutRow {
                category: "导航与搜索",
                action: "刷新目录",
                glyph: "⌘R",
                keystroke: "Cmd-R",
            },
            ShortcutRow {
                category: "导航与搜索",
                action: "后退/前进",
                glyph: "⌘[ / ⌘]",
                keystroke: "Cmd-[ / Cmd-]",
            },
            ShortcutRow {
                category: "导航与搜索",
                action: "聚焦主面板/对侧面板",
                glyph: "⌘⌥← / ⌘⌥→",
                keystroke: "Cmd-Alt-Left / Cmd-Alt-Right",
            },
            ShortcutRow {
                category: "文件与浏览",
                action: "进入目录或打开文件",
                glyph: "Enter",
                keystroke: "Enter",
            },
            ShortcutRow {
                category: "文件与浏览",
                action: "返回上级目录",
                glyph: "Backspace",
                keystroke: "Backspace",
            },
            ShortcutRow {
                category: "文件与浏览",
                action: "全选",
                glyph: "⌘A",
                keystroke: "Cmd-A",
            },
            ShortcutRow {
                category: "文件与浏览",
                action: "复制所选项目",
                glyph: "⌘C",
                keystroke: "Cmd-C",
            },
            ShortcutRow {
                category: "文件与浏览",
                action: "复制云端路径",
                glyph: "⇧⌘C",
                keystroke: "Cmd-Shift-C",
            },
            ShortcutRow {
                category: "文件与浏览",
                action: "按名称排序（重复按切换升降序）",
                glyph: "⌘⌥1",
                keystroke: "Cmd-Alt-1",
            },
            ShortcutRow {
                category: "文件与浏览",
                action: "按大小排序（重复按切换升降序）",
                glyph: "⌘⌥2",
                keystroke: "Cmd-Alt-2",
            },
            ShortcutRow {
                category: "文件与浏览",
                action: "按修改时间排序（重复按切换升降序）",
                glyph: "⌘⌥3",
                keystroke: "Cmd-Alt-3",
            },
            ShortcutRow {
                category: "传输与系统",
                action: "取消当前传输",
                glyph: "⌘.",
                keystroke: "Cmd-.",
            },
            ShortcutRow {
                category: "传输与系统",
                action: "重试中断/失败传输",
                glyph: "⇧⌘R",
                keystroke: "Cmd-Shift-R",
            },
            ShortcutRow {
                category: "传输与系统",
                action: "打开设置",
                glyph: "⌘,",
                keystroke: "Cmd-,",
            },
            ShortcutRow {
                category: "传输与系统",
                action: "关闭浮层或清空选择",
                glyph: "Esc",
                keystroke: "Esc",
            },
        ]
    } else {
        vec![
            ShortcutRow {
                category: "导航与搜索",
                action: "全局跨云搜索",
                glyph: "Ctrl+K",
                keystroke: "Ctrl-K",
            },
            ShortcutRow {
                category: "导航与搜索",
                action: "切换标签（第 1–8 个 / 最后一个）",
                glyph: "Ctrl+1…8 / Ctrl+9",
                keystroke: "Ctrl-1..8 / Ctrl-9",
            },
            ShortcutRow {
                category: "导航与搜索",
                action: "恢复刚关闭的标签页",
                glyph: "Ctrl+Shift+T",
                keystroke: "Ctrl-Shift-T",
            },
            ShortcutRow {
                category: "导航与搜索",
                action: "跳转到路径",
                glyph: "Ctrl+Shift+G",
                keystroke: "Ctrl-Shift-G",
            },
            ShortcutRow {
                category: "导航与搜索",
                action: "折叠/展开侧栏",
                glyph: "Ctrl+\\",
                keystroke: "Ctrl-\\",
            },
            ShortcutRow {
                category: "导航与搜索",
                action: "文件详情抽屉",
                glyph: "Ctrl+I",
                keystroke: "Ctrl-I",
            },
            ShortcutRow {
                category: "导航与搜索",
                action: "当前目录筛选",
                glyph: "Ctrl+F",
                keystroke: "Ctrl-F",
            },
            ShortcutRow {
                category: "导航与搜索",
                action: "刷新目录",
                glyph: "Ctrl+R",
                keystroke: "Ctrl-R",
            },
            ShortcutRow {
                category: "导航与搜索",
                action: "后退/前进",
                glyph: "Ctrl+[ / Ctrl+]",
                keystroke: "Ctrl-[ / Ctrl-]",
            },
            ShortcutRow {
                category: "导航与搜索",
                action: "聚焦主面板/对侧面板",
                glyph: "Ctrl+Alt+← / Ctrl+Alt+→",
                keystroke: "Ctrl-Alt-Left / Ctrl-Alt-Right",
            },
            ShortcutRow {
                category: "文件与浏览",
                action: "进入目录或打开文件",
                glyph: "Enter",
                keystroke: "Enter",
            },
            ShortcutRow {
                category: "文件与浏览",
                action: "返回上级目录",
                glyph: "Backspace",
                keystroke: "Backspace",
            },
            ShortcutRow {
                category: "文件与浏览",
                action: "全选",
                glyph: "Ctrl+A",
                keystroke: "Ctrl-A",
            },
            ShortcutRow {
                category: "文件与浏览",
                action: "复制所选项目",
                glyph: "Ctrl+C",
                keystroke: "Ctrl-C",
            },
            ShortcutRow {
                category: "文件与浏览",
                action: "复制云端路径",
                glyph: "Ctrl+Shift+C",
                keystroke: "Ctrl-Shift-C",
            },
            ShortcutRow {
                category: "文件与浏览",
                action: "按名称排序（重复按切换升降序）",
                glyph: "Ctrl+Alt+1",
                keystroke: "Ctrl-Alt-1",
            },
            ShortcutRow {
                category: "文件与浏览",
                action: "按大小排序（重复按切换升降序）",
                glyph: "Ctrl+Alt+2",
                keystroke: "Ctrl-Alt-2",
            },
            ShortcutRow {
                category: "文件与浏览",
                action: "按修改时间排序（重复按切换升降序）",
                glyph: "Ctrl+Alt+3",
                keystroke: "Ctrl-Alt-3",
            },
            ShortcutRow {
                category: "传输与系统",
                action: "取消当前传输",
                glyph: "Ctrl+.",
                keystroke: "Ctrl-.",
            },
            ShortcutRow {
                category: "传输与系统",
                action: "重试中断/失败传输",
                glyph: "Ctrl+Shift+R",
                keystroke: "Ctrl-Shift-R",
            },
            ShortcutRow {
                category: "传输与系统",
                action: "打开设置",
                glyph: "Ctrl+,",
                keystroke: "Ctrl-,",
            },
            ShortcutRow {
                category: "传输与系统",
                action: "关闭浮层或清空选择",
                glyph: "Esc",
                keystroke: "Esc",
            },
        ]
    }
}

/// Formats all active shortcut lines for the shortcut-table regression test.
///
/// Test-only by design (V9-1A): the sheet renders the table directly, so the
/// plain-text projection is not compiled into the shipped binary.
#[cfg(test)]
pub(crate) fn format_help_summary(is_mac: bool) -> Vec<String> {
    active_shortcuts(is_mac)
        .into_iter()
        .map(|row| row.summary_line())
        .collect()
}

/// Modal keyboard-shortcut reference sheet styled with `Palette::current(cx)`.
pub(crate) fn filter_shortcuts(rows: &[ShortcutRow], query: &str) -> Vec<ShortcutRow> {
    let query = query.trim().to_lowercase();
    if query.is_empty() {
        return rows.to_vec();
    }
    rows.iter()
        .filter(|row| {
            [row.category, row.action, row.glyph, row.keystroke]
                .into_iter()
                .any(|value| value.to_lowercase().contains(&query))
        })
        .copied()
        .collect()
}

#[derive(Default)]
pub(crate) struct HelpSheet {
    store: Option<Entity<SessionStore>>,
    filter_input: Option<Entity<InputState>>,
    filter: String,
    _subscriptions: Vec<Subscription>,
}

impl HelpSheet {
    pub(crate) fn new(
        store: Entity<SessionStore>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        Self::with_store(Some(store), window, cx)
    }

    fn with_store(
        store: Option<Entity<SessionStore>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let filter_input = cx.new(|cx| {
            InputState::new(window, cx).placeholder("搜索功能或按键，如：搜索、标签、⌘K")
        });
        let subscription = cx.subscribe_in(
            &filter_input,
            window,
            |this, input, event: &InputEvent, _window, cx| {
                if matches!(event, InputEvent::Change) {
                    this.filter = input.read(cx).value().to_string();
                    cx.notify();
                }
            },
        );
        Self {
            store,
            filter_input: Some(filter_input),
            filter: String::new(),
            _subscriptions: vec![subscription],
        }
    }

    fn close(&self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(store) = &self.store {
            store.update(cx, |store, cx| store.dispatch(Command::CloseSheet, cx));
        }
        if window.has_active_dialog(cx) {
            window.close_dialog(cx);
        }
    }
}

impl Render for HelpSheet {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let palette = Palette::current(cx);
        let is_mac = cx.platform_info().is_mac();
        let shortcuts = filter_shortcuts(&active_shortcuts(is_mac), &self.filter);

        let header = h_flex()
            .w_full()
            .items_center()
            .justify_between()
            .gap_3()
            .pb_3()
            .border_b_1()
            .border_color(palette.border)
            .child(
                v_flex()
                    .gap_0p5()
                    .child(
                        div()
                            .text_size(px(15.))
                            .font_semibold()
                            .text_color(palette.text)
                            .child("键盘快捷键"),
                    )
                    .child(
                        div()
                            .text_xs()
                            .text_color(palette.text_muted)
                            .child("所有快捷键均在当前工作区即时可用"),
                    )
                    .when_some(self.filter_input.clone(), |title, input| {
                        title.child(
                            div().w(px(360.)).pt_1().child(
                                Input::new(&input).small().cleanable(true).prefix(
                                    Icon::new(IconName::Search)
                                        .xsmall()
                                        .text_color(palette.text_muted),
                                ),
                            ),
                        )
                    }),
            )
            .child(
                Button::new("help-sheet-close-top")
                    .ghost()
                    .small()
                    .icon(IconName::X)
                    .tooltip("关闭 (Esc)")
                    .accessibility_label("关闭快捷键面板")
                    .on_click(cx.listener(|this, _, window, cx| this.close(window, cx))),
            );

        let mut list = v_flex()
            .id("help-sheet-scroll")
            .w_full()
            .max_h(px(440.))
            .overflow_y_scroll()
            .gap_1()
            .py_2();

        let mut last_category = "";
        for (idx, row) in shortcuts.iter().enumerate() {
            if row.category != last_category {
                last_category = row.category;
                list = list.child(
                    div()
                        .pt(if idx == 0 { px(2.) } else { px(10.) })
                        .pb_1()
                        .text_xs()
                        .font_semibold()
                        .text_color(palette.accent_text)
                        .child(row.category),
                );
            }
            list = list.child(render_shortcut_row(row, &palette, cx));
        }

        if shortcuts.is_empty() {
            list = list.child(
                div()
                    .w_full()
                    .py_8()
                    .text_center()
                    .text_sm()
                    .text_color(palette.text_muted)
                    .child("没有匹配的快捷键"),
            );
        }

        let footer = h_flex()
            .w_full()
            .justify_end()
            .pt_3()
            .border_t_1()
            .border_color(palette.border)
            .child(
                Button::new("help-sheet-close-footer")
                    .small()
                    .label("关闭")
                    .on_click(cx.listener(|this, _, window, cx| this.close(window, cx))),
            );

        v_flex()
            .id("help-sheet-modal")
            .w(px(520.))
            .p_5()
            .gap_2()
            .rounded(px(12.))
            .bg(palette.card_bg)
            .border_1()
            .border_color(palette.border_strong)
            .child(header)
            .child(list)
            .child(footer)
    }
}

fn render_shortcut_row(row: &ShortcutRow, palette: &Palette, cx: &App) -> Div {
    let mono = cx.theme().mono_font_family.clone();
    h_flex()
        .w_full()
        .min_w_0()
        .items_center()
        .justify_between()
        .gap_3()
        .px_2()
        .py_1p5()
        .rounded(px(6.))
        .hover(|style| style.bg(palette.hover_bg))
        .child(
            div()
                .min_w_0()
                .truncate()
                .text_size(px(13.))
                .text_color(palette.text)
                .child(row.action),
        )
        .child(
            h_flex()
                .flex_shrink_0()
                .items_center()
                .gap_1p5()
                .child(
                    div()
                        .px_2()
                        .py_0p5()
                        .rounded(px(6.))
                        .border_1()
                        .border_color(palette.border_strong)
                        .bg(palette.elevated_bg)
                        .font_family(mono)
                        .text_xs()
                        .text_color(palette.text)
                        .child(row.glyph),
                )
                .when(!row.keystroke.is_empty(), |this| {
                    this.child(
                        div()
                            .text_size(px(11.))
                            .text_color(palette.text_subtle)
                            .child(row.keystroke),
                    )
                }),
        )
}

#[cfg(test)]
mod tests {
    // Explicit imports only: parent `gpui_kit::*` glob must not shadow `#[test]`.
    use super::{
        active_shortcuts, command_palette_rows, filter_shortcuts, format_help_summary,
        platform_shortcuts,
    };
    use crate::models::command_actions::CommandAction;
    use crate::views::header::{SORT_TARGETS, sort_shortcut_glyph, sort_target_label};

    #[test]
    fn sort_digits_match_the_toolbar_sort_targets() {
        let mac_rows = active_shortcuts(true);
        for (index, column) in SORT_TARGETS.into_iter().enumerate() {
            let prefix = format!("按{}排序", sort_target_label(column));
            let row = mac_rows
                .iter()
                .find(|row| row.action.starts_with(&prefix))
                .unwrap_or_else(|| panic!("{prefix} must be documented"));
            assert_eq!(row.glyph, sort_shortcut_glyph(column, true));
            assert_eq!(row.keystroke, format!("Cmd-Alt-{}", index + 1));
        }
    }

    #[test]
    fn help_sheet_lists_cmd_k_as_active_not_coming_soon() {
        let mac_rows = active_shortcuts(true);
        let other_rows = active_shortcuts(false);
        assert_eq!(mac_rows.len(), 22 + 14);
        assert_eq!(other_rows.len(), 22 + 14);

        let mac_cmd_k = mac_rows
            .iter()
            .find(|row| row.action == "全局跨云搜索")
            .expect("mac shortcuts must include global cross-cloud search");
        assert_eq!(mac_cmd_k.glyph, "⌘K");
        assert_eq!(mac_cmd_k.keystroke, "Cmd-K");

        let other_ctrl_k = other_rows
            .iter()
            .find(|row| row.action == "全局跨云搜索")
            .expect("cross-platform shortcuts must include global cross-cloud search");
        assert_eq!(other_ctrl_k.glyph, "Ctrl+K");
        assert_eq!(other_ctrl_k.keystroke, "Ctrl-K");

        for is_mac in [true, false] {
            let summary = format_help_summary(is_mac).join("\n");
            assert!(
                !summary.contains("即将支持"),
                "HelpSheet must never label active shortcuts as '即将支持': {summary}"
            );
            assert!(summary.contains("全局跨云搜索"));
            assert!(summary.contains("切换标签"));
            assert!(summary.contains("跳转到路径"));
            assert!(summary.contains("恢复刚关闭的标签页"));
            assert!(summary.contains("折叠/展开侧栏"));
            assert!(summary.contains("文件详情抽屉"));
            assert!(summary.contains("当前目录筛选"));
            assert!(summary.contains("刷新目录"));
            assert!(summary.contains("后退/前进"));
            assert!(summary.contains("进入目录或打开文件"));
            assert!(summary.contains("返回上级目录"));
            assert!(summary.contains("全选"));
            assert!(summary.contains("复制所选项目"));
            assert!(summary.contains("复制云端路径"));
            assert!(summary.contains("聚焦主面板/对侧面板"));
            assert!(summary.contains("按名称排序"));
            assert!(summary.contains("按大小排序"));
            assert!(summary.contains("按修改时间排序"));
            assert!(summary.contains("取消当前传输"));
            assert!(summary.contains("重试中断/失败传输"));
            assert!(summary.contains("打开设置"));
            assert!(summary.contains("关闭浮层或清空选择"));
            // V9-5A: the `⌘K >` launcher is documented in the same sheet.
            assert!(summary.contains("命令面板"));
        }
    }

    #[test]
    fn command_palette_section_lists_every_implemented_action() {
        for is_mac in [true, false] {
            let palette = command_palette_rows(is_mac);
            assert_eq!(palette.len(), CommandAction::ALL.len());
            assert_eq!(palette.len(), 14);
            let category = if is_mac {
                "命令面板（⌘K >）"
            } else {
                "命令面板（Ctrl+K >）"
            };
            let glyph = if is_mac { "⌘K >" } else { "Ctrl+K >" };
            for row in &palette {
                assert_eq!(row.category, category);
                assert_eq!(row.glyph, glyph);
                assert!(row.keystroke.is_empty(), "the palette is not a chord");
            }
            // Exactly one row per action: the sheet is generated, not retyped,
            // so a duplicated or missing title would mean a broken `ALL`.
            for action in CommandAction::ALL {
                let rows = palette
                    .iter()
                    .filter(|row| row.action == action.spec().title)
                    .count();
                assert_eq!(rows, 1, "{} must appear once", action.spec().title);
            }
            for title in [
                "跳转到路径",
                "对比所选两文件",
                "清空缩略图缓存",
                "导出当前目录清单（CSV）",
            ] {
                assert!(
                    palette.iter().any(|row| row.action == title),
                    "{title} must be documented"
                );
            }
        }
    }

    #[test]
    fn the_palette_section_follows_the_chord_table_without_duplicating_it() {
        for is_mac in [true, false] {
            let rows = active_shortcuts(is_mac);
            let chords = platform_shortcuts(is_mac);
            assert_eq!(rows.len(), chords.len() + CommandAction::ALL.len());
            assert_eq!(&rows[..chords.len()], chords.as_slice());
            let palette = &rows[chords.len()..];
            assert!(palette.iter().all(|row| row.keystroke.is_empty()));
            // The chord rows keep their own categories untouched.
            assert!(chords.iter().all(|row| !row.category.contains("命令面板")));
        }
    }

    #[test]
    fn shortcut_filter_matches_chinese_actions_and_case_insensitive_keys() {
        let rows = active_shortcuts(true);
        let tags = filter_shortcuts(&rows, "标签");
        assert!(!tags.is_empty());
        assert!(tags.iter().all(|row| row.action.contains("标签")));
        let cmd_k = filter_shortcuts(&rows, "⌘K");
        assert!(cmd_k.iter().any(|row| row.action == "全局跨云搜索"));
        // The launcher rows share the `⌘K >` glyph, so the uppercase check is
        // scoped to the chord's spelled-out keystroke.
        let lower = filter_shortcuts(&rows, "cmd-k");
        assert!(lower.iter().any(|row| row.action == "全局跨云搜索"));
        assert_eq!(
            filter_shortcuts(&rows, "CMD-K").len(),
            lower.len(),
            "key matching stays case-insensitive"
        );
        assert!(
            filter_shortcuts(&rows, "缩略图")
                .iter()
                .any(|row| row.action == "清空缩略图缓存")
        );
        assert!(filter_shortcuts(&rows, "不存在的快捷键").is_empty());
        assert_eq!(filter_shortcuts(&rows, "  ").len(), rows.len());
    }
}
