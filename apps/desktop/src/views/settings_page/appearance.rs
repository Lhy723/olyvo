//! `外观` settings page (`SettingsView::appearance_page`).

use super::*;
use crate::theme::typography::{UiFontSize, UiFontWeight, UiTextContrast};

impl SettingsView {
    pub(super) fn appearance_page(&self) -> SettingPage {
        let bridge = self.bridge.clone();
        let resets = SettingsPageReset::default();

        let theme_options = vec![
            (SharedString::from("system"), SharedString::from("跟随系统")),
            (SharedString::from("light"), SharedString::from("浅色")),
            (SharedString::from("dark"), SharedString::from("深色")),
        ];
        let b_theme_get = bridge.clone();
        let b_theme_set = bridge.clone();
        let theme_item = settings_dropdown_item(
            "settings-theme",
            "外观模式",
            help::THEME,
            &["主题", "外观", "深色", "浅色", "theme", "dark", "light"],
            theme_options,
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
            Some("system"),
            &resets,
        );

        let motion_options = vec![
            (SharedString::from("system"), SharedString::from("跟随系统")),
            (
                SharedString::from("enabled"),
                SharedString::from("始终开启动效"),
            ),
            (
                SharedString::from("reduced"),
                SharedString::from("始终减弱动效"),
            ),
        ];
        let b_motion_get = bridge.clone();
        let b_motion_set = bridge.clone();
        let motion_item = settings_dropdown_item(
            "settings-motion",
            "动效与过渡",
            help::MOTION,
            &["动效", "动画", "减弱", "motion", "reduce"],
            motion_options,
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
            Some("system"),
            &resets,
        );

        let density_options = vec![
            (
                SharedString::from("comfortable"),
                SharedString::from("舒适（标准行高）"),
            ),
            (
                SharedString::from("compact"),
                SharedString::from("紧凑（高密度列表）"),
            ),
        ];
        let b_density_get = bridge.clone();
        let b_density_set = bridge.clone();
        let density_item = settings_dropdown_item(
            "settings-row-density",
            "文件列表行高密度",
            help::ROW_DENSITY,
            &["行高", "密度", "列表", "compact", "comfortable"],
            density_options,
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
            Some("comfortable"),
            &resets,
        );

        let font_size_options = UiFontSize::ALL
            .iter()
            .map(|size| {
                (
                    SharedString::from(size.key()),
                    SharedString::from(size.label()),
                )
            })
            .collect();
        let b_font_size_get = bridge.clone();
        let b_font_size_set = bridge.clone();
        let font_size_item = settings_dropdown_item(
            "settings-font-size",
            "界面字号",
            help::FONT_SIZE,
            &["字号", "字体", "大小", "font", "size", "zoom"],
            font_size_options,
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
            Some(UiFontSize::Standard.key()),
            &resets,
        );

        let font_weight_options = UiFontWeight::ALL
            .iter()
            .map(|weight| {
                (
                    SharedString::from(weight.key()),
                    SharedString::from(weight.label()),
                )
            })
            .collect();
        let b_font_weight_get = bridge.clone();
        let b_font_weight_set = bridge.clone();
        let font_weight_item = settings_dropdown_item(
            "settings-font-weight",
            "界面字重",
            help::FONT_WEIGHT,
            &["字重", "粗细", "weight", "bold"],
            font_weight_options,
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
            Some(UiFontWeight::Regular.key()),
            &resets,
        );

        let text_contrast_options = UiTextContrast::ALL
            .iter()
            .map(|contrast| {
                (
                    SharedString::from(contrast.key()),
                    SharedString::from(contrast.label()),
                )
            })
            .collect();
        let b_contrast_get = bridge.clone();
        let b_contrast_set = bridge.clone();
        let text_contrast_item = settings_dropdown_item(
            "settings-text-contrast",
            "次要文字对比度",
            help::TEXT_CONTRAST,
            &["颜色", "对比度", "文字", "contrast", "muted"],
            text_contrast_options,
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
            Some(UiTextContrast::Standard.key()),
            &resets,
        );

        let layout_options = vec![
            (SharedString::from("single"), SharedString::from("单栏浏览")),
            (
                SharedString::from("two_pane"),
                SharedString::from("双栏分屏浏览"),
            ),
        ];
        let b_layout_get = bridge.clone();
        let b_layout_set = bridge.clone();
        let layout_item = settings_dropdown_item(
            "settings-default-layout",
            "默认浏览面板布局",
            help::DEFAULT_LAYOUT,
            &["分屏", "双栏", "单栏", "layout", "pane"],
            layout_options,
            move |cx| SharedString::from(pane_layout_key(b_layout_get.read(cx).default_layout)),
            move |key, cx| {
                let next = pane_layout_from_key(key.as_ref());
                let cb = b_layout_set.update(cx, |b, cx| {
                    b.default_layout = next;
                    cx.notify();
                    b.callbacks.on_change_default_layout.clone()
                });
                cb(next, cx);
            },
            Some("single"),
            &resets,
        );

        let startup_options = vec![
            (SharedString::from("home"), SharedString::from("首页概览")),
            (
                SharedString::from("restore"),
                SharedString::from("恢复上次页面"),
            ),
            (SharedString::from("browse"), SharedString::from("文件浏览")),
        ];
        let b_start_get = bridge.clone();
        let b_start_set = bridge;
        let startup_item = settings_dropdown_item(
            "settings-startup-page",
            "启动默认页面",
            help::STARTUP_PAGE,
            &["启动", "默认页", "首页", "startup", "home"],
            startup_options,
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
            Some("home"),
            &resets,
        );

        SettingPage::new("外观")
            .icon(IconName::Palette)
            .header_style(&settings_page_hidden_header_style())
            .resettable(false)
            .default_open(true)
            .group(settings_page_scroll_header(
                "appearance",
                "外观",
                "主题、字体、动效与默认布局",
                "settings-help-appearance",
                "外观模式、动效、字体、行高、默认布局与启动页均在此页；修改即时生效并保存。",
                &[
                    "外观模式",
                    "主题",
                    "外观",
                    "深色",
                    "浅色",
                    "theme",
                    "dark",
                    "light",
                    "动效与过渡",
                    "动效",
                    "动画",
                    "减弱",
                    "motion",
                    "reduce",
                    "文件列表行高密度",
                    "行高",
                    "密度",
                    "列表",
                    "compact",
                    "comfortable",
                    "界面字号",
                    "字号",
                    "字体",
                    "大小",
                    "font",
                    "size",
                    "zoom",
                    "界面字重",
                    "字重",
                    "粗细",
                    "weight",
                    "bold",
                    "次要文字对比度",
                    "颜色",
                    "对比度",
                    "文字",
                    "contrast",
                    "muted",
                    "默认浏览面板布局",
                    "分屏",
                    "双栏",
                    "单栏",
                    "layout",
                    "pane",
                    "启动默认页面",
                    "启动",
                    "默认页",
                    "首页",
                    "startup",
                    "home",
                ],
                &resets,
            ))
            .group(
                styled_setting_group()
                    .title("主题")
                    .item(theme_item)
                    .item(motion_item),
            )
            .group(
                styled_setting_group()
                    .title("字体")
                    .item(font_size_item)
                    .item(font_weight_item)
                    .item(text_contrast_item),
            )
            .group(
                styled_setting_group()
                    .title("布局")
                    .item(density_item)
                    .item(layout_item)
                    .item(startup_item),
            )
    }
}
