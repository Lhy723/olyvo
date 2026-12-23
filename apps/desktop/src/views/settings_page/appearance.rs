//! `外观` settings page (`SettingsView::appearance_page`).

use super::*;
use crate::infra::settings::UiPrefs;
use crate::theme::typography::{TypographyPrefs, UiFontSize, UiFontWeight, UiTextContrast};
use gpui_kit::component::Theme;

const PAGE_TITLE: &str = "外观";
const PAGE_DESCRIPTION: &str = "主题、动效、字体、对比度、行高、默认布局与启动页";
const PAGE_HELP: &str = "外观模式、动效、字体、对比度、行高、默认布局与启动页均在此页；除「启动时打开」在下次启动生效外，其余修改即时生效并保存。";

const THEME_CAPTION_DARK: &str = "当前系统：深色";
const THEME_CAPTION_LIGHT: &str = "当前系统：浅色";
const LAYOUT_CAPTION: &str = "立即切换当前布局，并保存为默认";
const STARTUP_CAPTION: &str = "下次打开 Olyvo 时生效";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct AppearanceItemSpec {
    key: &'static str,
    title: &'static str,
    help: &'static str,
    keywords: &'static [&'static str],
}

const APPEARANCE_ITEMS: [AppearanceItemSpec; 8] = [
    AppearanceItemSpec {
        key: "settings-theme",
        title: "外观模式",
        help: help::THEME,
        keywords: &[
            "主题", "外观", "深色", "浅色", "系统", "自动", "暗色", "theme", "dark", "light",
            "system", "auto",
        ],
    },
    AppearanceItemSpec {
        key: "settings-motion",
        title: "动效与过渡",
        help: help::MOTION,
        keywords: &[
            "动效",
            "动画",
            "减弱",
            "过渡",
            "无障碍",
            "motion",
            "reduce",
            "animation",
            "accessibility",
        ],
    },
    AppearanceItemSpec {
        key: "settings-row-density",
        title: "文件列表行高",
        help: help::ROW_DENSITY,
        keywords: &["行高", "密度", "行距", "列表", "compact", "comfortable"],
    },
    AppearanceItemSpec {
        key: "settings-font-size",
        title: "界面字号",
        help: help::FONT_SIZE,
        keywords: &[
            "字号", "字体", "大小", "缩放", "font", "size", "zoom", "scale",
        ],
    },
    AppearanceItemSpec {
        key: "settings-font-weight",
        title: "界面字重",
        help: help::FONT_WEIGHT,
        keywords: &["字重", "粗细", "weight", "bold"],
    },
    AppearanceItemSpec {
        key: "settings-text-contrast",
        title: "次要文字对比度",
        help: help::TEXT_CONTRAST,
        keywords: &["颜色", "对比度", "文字", "contrast", "muted"],
    },
    AppearanceItemSpec {
        key: "settings-default-layout",
        title: "默认浏览布局",
        help: help::DEFAULT_LAYOUT,
        keywords: &[
            "分屏", "双栏", "单栏", "布局", "面板", "layout", "pane", "split",
        ],
    },
    AppearanceItemSpec {
        key: "settings-startup-page",
        title: "启动时打开",
        help: help::STARTUP_PAGE,
        keywords: &[
            "启动",
            "默认页",
            "首页",
            "启动页",
            "startup",
            "home",
            "restore",
            "browse",
        ],
    },
];

const THEME_VALUES: [ThemePreference; 3] = [
    ThemePreference::System,
    ThemePreference::Light,
    ThemePreference::Dark,
];
const MOTION_VALUES: [MotionPreference; 3] = [
    MotionPreference::System,
    MotionPreference::Enabled,
    MotionPreference::Reduced,
];
const DENSITY_VALUES: [RowDensity; 2] = [RowDensity::Comfortable, RowDensity::Compact];
const STARTUP_VALUES: [StartupPage; 3] = [
    StartupPage::Home,
    StartupPage::RestoreLast,
    StartupPage::Browse,
];
const LAYOUT_VALUES: [PaneLayout; 2] = [PaneLayout::Single, PaneLayout::TwoPane];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct AppearanceDefaults {
    theme: &'static str,
    motion: &'static str,
    density: &'static str,
    font_size: &'static str,
    font_weight: &'static str,
    text_contrast: &'static str,
    layout: &'static str,
    startup: &'static str,
}

fn enum_options<T: Copy>(
    values: impl IntoIterator<Item = T>,
    key: fn(T) -> &'static str,
    label: fn(T) -> &'static str,
) -> Vec<(SharedString, SharedString)> {
    values
        .into_iter()
        .map(|value| {
            (
                SharedString::from(key(value)),
                SharedString::from(label(value)),
            )
        })
        .collect()
}

fn theme_options() -> Vec<(SharedString, SharedString)> {
    enum_options(THEME_VALUES, ThemePreference::key, ThemePreference::label)
}

fn motion_options() -> Vec<(SharedString, SharedString)> {
    enum_options(
        MOTION_VALUES,
        MotionPreference::key,
        MotionPreference::label,
    )
}

fn density_options() -> Vec<(SharedString, SharedString)> {
    enum_options(DENSITY_VALUES, RowDensity::key, RowDensity::label)
}

fn font_size_options() -> Vec<(SharedString, SharedString)> {
    enum_options(UiFontSize::ALL, UiFontSize::key, UiFontSize::label)
}

fn font_weight_options() -> Vec<(SharedString, SharedString)> {
    enum_options(UiFontWeight::ALL, UiFontWeight::key, UiFontWeight::label)
}

fn text_contrast_options() -> Vec<(SharedString, SharedString)> {
    enum_options(
        UiTextContrast::ALL,
        UiTextContrast::key,
        UiTextContrast::label,
    )
}

fn layout_options() -> Vec<(SharedString, SharedString)> {
    enum_options(LAYOUT_VALUES, pane_layout_key, pane_layout_label)
}

fn startup_options() -> Vec<(SharedString, SharedString)> {
    enum_options(STARTUP_VALUES, StartupPage::key, StartupPage::label)
}

fn appearance_defaults() -> AppearanceDefaults {
    let prefs = UiPrefs::default();
    let typography = TypographyPrefs::default();
    AppearanceDefaults {
        theme: ThemePreference::default().key(),
        motion: prefs.motion_pref.key(),
        density: prefs.row_density.key(),
        font_size: typography.font_size.key(),
        font_weight: typography.font_weight.key(),
        text_contrast: typography.text_contrast.key(),
        layout: pane_layout_key(prefs.default_layout),
        startup: prefs.startup_page.key(),
    }
}

fn appearance_header_keywords() -> Vec<SharedString> {
    let mut keywords = Vec::new();
    for spec in APPEARANCE_ITEMS {
        keywords.push(SharedString::from(spec.title));
        keywords.extend(spec.keywords.iter().copied().map(SharedString::from));
    }
    keywords
}

fn system_theme_caption(pref: ThemePreference, current_is_dark: bool) -> Option<&'static str> {
    match pref {
        ThemePreference::System => Some(if current_is_dark {
            THEME_CAPTION_DARK
        } else {
            THEME_CAPTION_LIGHT
        }),
        ThemePreference::Light | ThemePreference::Dark => None,
    }
}

impl SettingsView {
    pub(super) fn appearance_page(&self) -> SettingPage {
        let bridge = self.bridge.clone();
        let resets = SettingsPageReset::default();
        let defaults = appearance_defaults();
        let [
            theme_spec,
            motion_spec,
            density_spec,
            font_size_spec,
            font_weight_spec,
            text_contrast_spec,
            layout_spec,
            startup_spec,
        ] = APPEARANCE_ITEMS;

        let b_theme_get = bridge.clone();
        let b_theme_set = bridge.clone();
        let b_theme_caption = bridge.clone();
        let theme_item = settings_dropdown_item_with_caption(
            theme_spec.key,
            theme_spec.title,
            theme_spec.help,
            theme_spec.keywords,
            theme_options(),
            move |cx| SharedString::from(b_theme_get.read(cx).theme_pref.key()),
            move |key, cx| {
                let next = ThemePreference::from_key(key.as_ref()).unwrap_or_default();
                let cb = b_theme_set.update(cx, |b, cx| {
                    b.theme_pref = next;
                    cx.notify();
                    b.callbacks.on_change_theme.clone()
                });
                cb(next, cx);
            },
            Some(defaults.theme),
            move |cx| {
                let pref = b_theme_caption.read(cx).theme_pref;
                system_theme_caption(pref, Theme::global(cx).mode.is_dark()).map(SharedString::from)
            },
            &resets,
        );

        let b_motion_get = bridge.clone();
        let b_motion_set = bridge.clone();
        let motion_item = settings_dropdown_item(
            motion_spec.key,
            motion_spec.title,
            motion_spec.help,
            motion_spec.keywords,
            motion_options(),
            move |cx| SharedString::from(b_motion_get.read(cx).motion_pref.key()),
            move |key, cx| {
                let next = MotionPreference::from_key(key.as_ref()).unwrap_or_default();
                let cb = b_motion_set.update(cx, |b, cx| {
                    b.motion_pref = next;
                    cx.notify();
                    b.callbacks.on_change_motion.clone()
                });
                cb(next, cx);
            },
            Some(defaults.motion),
            &resets,
        );

        let b_density_get = bridge.clone();
        let b_density_set = bridge.clone();
        let density_item = settings_dropdown_item(
            density_spec.key,
            density_spec.title,
            density_spec.help,
            density_spec.keywords,
            density_options(),
            move |cx| SharedString::from(b_density_get.read(cx).row_density.key()),
            move |key, cx| {
                let next = RowDensity::from_key(key.as_ref()).unwrap_or_default();
                let cb = b_density_set.update(cx, |b, cx| {
                    b.row_density = next;
                    cx.notify();
                    b.callbacks.on_change_density.clone()
                });
                cb(next, cx);
            },
            Some(defaults.density),
            &resets,
        );

        let b_font_size_get = bridge.clone();
        let b_font_size_set = bridge.clone();
        let font_size_item = settings_dropdown_item(
            font_size_spec.key,
            font_size_spec.title,
            font_size_spec.help,
            font_size_spec.keywords,
            font_size_options(),
            move |cx| SharedString::from(b_font_size_get.read(cx).typography.font_size.key()),
            move |key, cx| {
                let next = UiFontSize::from_key(key.as_ref()).unwrap_or_default();
                let (typography, cb) = b_font_size_set.update(cx, |b, cx| {
                    b.typography.font_size = next;
                    cx.notify();
                    (b.typography, b.callbacks.on_change_typography.clone())
                });
                cb(typography, cx);
            },
            Some(defaults.font_size),
            &resets,
        );

        let b_font_weight_get = bridge.clone();
        let b_font_weight_set = bridge.clone();
        let font_weight_item = settings_dropdown_item(
            font_weight_spec.key,
            font_weight_spec.title,
            font_weight_spec.help,
            font_weight_spec.keywords,
            font_weight_options(),
            move |cx| SharedString::from(b_font_weight_get.read(cx).typography.font_weight.key()),
            move |key, cx| {
                let next = UiFontWeight::from_key(key.as_ref()).unwrap_or_default();
                let (typography, cb) = b_font_weight_set.update(cx, |b, cx| {
                    b.typography.font_weight = next;
                    cx.notify();
                    (b.typography, b.callbacks.on_change_typography.clone())
                });
                cb(typography, cx);
            },
            Some(defaults.font_weight),
            &resets,
        );

        let b_contrast_get = bridge.clone();
        let b_contrast_set = bridge.clone();
        let text_contrast_item = settings_dropdown_item(
            text_contrast_spec.key,
            text_contrast_spec.title,
            text_contrast_spec.help,
            text_contrast_spec.keywords,
            text_contrast_options(),
            move |cx| SharedString::from(b_contrast_get.read(cx).typography.text_contrast.key()),
            move |key, cx| {
                let next = UiTextContrast::from_key(key.as_ref()).unwrap_or_default();
                let (typography, cb) = b_contrast_set.update(cx, |b, cx| {
                    b.typography.text_contrast = next;
                    cx.notify();
                    (b.typography, b.callbacks.on_change_typography.clone())
                });
                cb(typography, cx);
            },
            Some(defaults.text_contrast),
            &resets,
        );

        let b_layout_get = bridge.clone();
        let b_layout_set = bridge.clone();
        let layout_item = settings_dropdown_item_with_caption(
            layout_spec.key,
            layout_spec.title,
            layout_spec.help,
            layout_spec.keywords,
            layout_options(),
            move |cx| SharedString::from(pane_layout_key(b_layout_get.read(cx).default_layout)),
            move |key, cx| {
                let next = pane_layout_from_key(key.as_ref()).unwrap_or(PaneLayout::Single);
                let cb = b_layout_set.update(cx, |b, cx| {
                    b.default_layout = next;
                    cx.notify();
                    b.callbacks.on_change_default_layout.clone()
                });
                cb(next, cx);
            },
            Some(defaults.layout),
            |_| Some(SharedString::from(LAYOUT_CAPTION)),
            &resets,
        );

        let b_start_get = bridge.clone();
        let b_start_set = bridge;
        let startup_item = settings_dropdown_item_with_caption(
            startup_spec.key,
            startup_spec.title,
            startup_spec.help,
            startup_spec.keywords,
            startup_options(),
            move |cx| SharedString::from(b_start_get.read(cx).startup_page.key()),
            move |key, cx| {
                let next = StartupPage::from_key(key.as_ref()).unwrap_or_default();
                let cb = b_start_set.update(cx, |b, cx| {
                    b.startup_page = next;
                    cx.notify();
                    b.callbacks.on_change_startup_page.clone()
                });
                cb(next, cx);
            },
            Some(defaults.startup),
            |_| Some(SharedString::from(STARTUP_CAPTION)),
            &resets,
        );

        SettingPage::new(PAGE_TITLE)
            .icon(IconName::Palette)
            .header_style(&settings_page_hidden_header_style())
            .resettable(false)
            .default_open(true)
            .group(settings_page_scroll_header_with_keywords(
                "appearance",
                PAGE_TITLE,
                PAGE_DESCRIPTION,
                "settings-help-appearance",
                PAGE_HELP,
                appearance_header_keywords(),
                &resets,
            ))
            .group(
                styled_setting_group()
                    .title("外观与动效")
                    .items(settings_items_with_dividers(
                        "appearance-theme",
                        [theme_item, motion_item],
                    )),
            )
            .group(styled_setting_group().title("字体与对比度").items(
                settings_items_with_dividers(
                    "appearance-type",
                    [font_size_item, font_weight_item, text_contrast_item],
                ),
            ))
            .group(
                styled_setting_group()
                    .title("布局与启动")
                    .items(settings_items_with_dividers(
                        "appearance-layout",
                        [density_item, layout_item, startup_item],
                    )),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::{
        APPEARANCE_ITEMS, PAGE_DESCRIPTION, PAGE_HELP, THEME_CAPTION_DARK, THEME_CAPTION_LIGHT,
        appearance_defaults, appearance_header_keywords, density_options, font_size_options,
        font_weight_options, help, layout_options, motion_options, startup_options,
        system_theme_caption, text_contrast_options, theme_options,
    };
    use crate::infra::settings::{
        MotionPreference, RowDensity, StartupPage, ThemePreference, UiPrefs,
    };
    use crate::theme::typography::{TypographyPrefs, UiFontSize, UiFontWeight, UiTextContrast};
    use std::collections::BTreeSet;

    fn assert_enum_options<T: Copy>(
        options: &[(gpui_kit::SharedString, gpui_kit::SharedString)],
        values: impl IntoIterator<Item = T>,
        key: fn(T) -> &'static str,
        label: fn(T) -> &'static str,
    ) {
        let expected: Vec<(String, String)> = values
            .into_iter()
            .map(|value| (key(value).to_owned(), label(value).to_owned()))
            .collect();
        let actual: Vec<(String, String)> = options
            .iter()
            .map(|(key, label)| (key.to_string(), label.to_string()))
            .collect();
        assert_eq!(actual, expected);
    }

    #[test]
    fn appearance_descriptors_keep_unique_keys_and_help_copy() {
        assert_eq!(APPEARANCE_ITEMS.len(), 8);
        let mut keys = BTreeSet::new();
        for spec in APPEARANCE_ITEMS {
            assert!(keys.insert(spec.key), "duplicate item key: {}", spec.key);
            assert!(spec.key.starts_with("settings-"));
            assert!(spec.title.chars().count() >= 3);
            assert!(spec.help.chars().count() >= 20);
            assert!(!spec.keywords.is_empty());
        }
        let expected_help = [
            help::THEME,
            help::MOTION,
            help::ROW_DENSITY,
            help::FONT_SIZE,
            help::FONT_WEIGHT,
            help::TEXT_CONTRAST,
            help::DEFAULT_LAYOUT,
            help::STARTUP_PAGE,
        ];
        let actual_help: Vec<&str> = APPEARANCE_ITEMS.iter().map(|spec| spec.help).collect();
        assert_eq!(actual_help, expected_help);
        assert_eq!(
            APPEARANCE_ITEMS
                .iter()
                .map(|spec| spec.title)
                .collect::<Vec<_>>(),
            [
                "外观模式",
                "动效与过渡",
                "文件列表行高",
                "界面字号",
                "界面字重",
                "次要文字对比度",
                "默认浏览布局",
                "启动时打开",
            ]
        );
    }

    #[test]
    fn appearance_page_description_and_help_cover_every_setting_group() {
        for needle in [
            "主题",
            "动效",
            "字体",
            "对比度",
            "行高",
            "默认布局",
            "启动页",
        ] {
            assert!(
                PAGE_DESCRIPTION.contains(needle),
                "page description is missing {needle}"
            );
        }
        for needle in [
            "外观模式",
            "动效",
            "字体",
            "对比度",
            "行高",
            "默认布局",
            "启动页",
        ] {
            assert!(
                PAGE_HELP.contains(needle),
                "page help copy is missing {needle}"
            );
        }
        assert!(PAGE_HELP.contains("下次启动"));
        assert!(PAGE_HELP.contains("即时生效"));
    }

    #[test]
    fn appearance_options_are_derived_from_setting_models() {
        assert_enum_options(
            &theme_options(),
            [
                ThemePreference::System,
                ThemePreference::Light,
                ThemePreference::Dark,
            ],
            ThemePreference::key,
            ThemePreference::label,
        );
        assert_enum_options(
            &motion_options(),
            [
                MotionPreference::System,
                MotionPreference::Enabled,
                MotionPreference::Reduced,
            ],
            MotionPreference::key,
            MotionPreference::label,
        );
        assert_enum_options(
            &density_options(),
            [RowDensity::Comfortable, RowDensity::Compact],
            RowDensity::key,
            RowDensity::label,
        );
        assert_enum_options(
            &font_size_options(),
            UiFontSize::ALL,
            UiFontSize::key,
            UiFontSize::label,
        );
        assert_enum_options(
            &font_weight_options(),
            UiFontWeight::ALL,
            UiFontWeight::key,
            UiFontWeight::label,
        );
        assert_enum_options(
            &text_contrast_options(),
            UiTextContrast::ALL,
            UiTextContrast::key,
            UiTextContrast::label,
        );
        assert_enum_options(
            &startup_options(),
            [
                StartupPage::Home,
                StartupPage::RestoreLast,
                StartupPage::Browse,
            ],
            StartupPage::key,
            StartupPage::label,
        );
        let layouts: Vec<(String, String)> = layout_options()
            .into_iter()
            .map(|(key, label)| (key.to_string(), label.to_string()))
            .collect();
        assert_eq!(
            layouts,
            vec![
                ("single".to_owned(), "单栏浏览".to_owned()),
                ("two_pane".to_owned(), "双栏分屏浏览".to_owned()),
            ]
        );
    }

    #[test]
    fn appearance_defaults_follow_prefs_and_model_defaults() {
        let defaults = appearance_defaults();
        let prefs = UiPrefs::default();
        let typography = TypographyPrefs::default();
        assert_eq!(defaults.theme, ThemePreference::default().key());
        assert_eq!(defaults.motion, prefs.motion_pref.key());
        assert_eq!(defaults.density, prefs.row_density.key());
        assert_eq!(defaults.font_size, typography.font_size.key());
        assert_eq!(defaults.font_weight, typography.font_weight.key());
        assert_eq!(defaults.text_contrast, typography.text_contrast.key());
        assert_eq!(
            defaults.layout,
            super::pane_layout_key(prefs.default_layout)
        );
        assert_eq!(defaults.startup, prefs.startup_page.key());
        assert_eq!(
            ThemePreference::from_key(defaults.theme),
            Some(ThemePreference::default())
        );
        assert_eq!(
            MotionPreference::from_key(defaults.motion),
            Some(prefs.motion_pref)
        );
        assert_eq!(
            RowDensity::from_key(defaults.density),
            Some(prefs.row_density)
        );
        assert_eq!(
            UiFontSize::from_key(defaults.font_size),
            Some(typography.font_size)
        );
        assert_eq!(
            UiFontWeight::from_key(defaults.font_weight),
            Some(typography.font_weight)
        );
        assert_eq!(
            UiTextContrast::from_key(defaults.text_contrast),
            Some(typography.text_contrast)
        );
        assert_eq!(
            super::pane_layout_from_key(defaults.layout),
            Some(prefs.default_layout)
        );
        assert_eq!(
            StartupPage::from_key(defaults.startup),
            Some(prefs.startup_page)
        );
    }

    #[test]
    fn appearance_header_keywords_include_every_item_title_and_keyword() {
        let keywords: BTreeSet<String> = appearance_header_keywords()
            .into_iter()
            .map(|keyword| keyword.to_string())
            .collect();
        for spec in APPEARANCE_ITEMS {
            assert!(
                keywords.contains(spec.title),
                "missing title {}",
                spec.title
            );
            for keyword in spec.keywords {
                assert!(
                    keywords.contains(*keyword),
                    "missing keyword {keyword} from {}",
                    spec.key
                );
            }
        }
        for synonym in [
            "系统",
            "自动",
            "暗色",
            "缩放",
            "行距",
            "启动页",
            "无障碍",
            "reduce",
        ] {
            assert!(
                keywords.contains(synonym),
                "missing search synonym {synonym}"
            );
        }
    }

    #[test]
    fn system_theme_caption_only_appears_for_follow_system() {
        assert_eq!(
            system_theme_caption(ThemePreference::System, true),
            Some(THEME_CAPTION_DARK)
        );
        assert_eq!(
            system_theme_caption(ThemePreference::System, false),
            Some(THEME_CAPTION_LIGHT)
        );
        assert_eq!(system_theme_caption(ThemePreference::Light, true), None);
        assert_eq!(system_theme_caption(ThemePreference::Dark, false), None);
    }
}
