//! `外观与工作区` settings page (`SettingsView::appearance_page`).

use super::*;

impl SettingsView {
    pub(super) fn appearance_page(&self) -> SettingPage {
        let bridge = self.bridge.clone();

        let theme_options = vec![
            (SharedString::from("system"), SharedString::from("跟随系统")),
            (SharedString::from("light"), SharedString::from("浅色")),
            (SharedString::from("dark"), SharedString::from("深色")),
        ];
        let b_theme_get = bridge.clone();
        let b_theme_set = bridge.clone();
        let theme_item = SettingItem::new(
            "外观模式",
            SettingField::dropdown(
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
            )
            .default_value("system"),
        )
        .description("切换浅色、深色主题，或随 macOS 系统外观自动变化")
        .keywords(["主题", "外观", "深色", "浅色", "theme", "dark", "light"]);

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
        let motion_item = SettingItem::new(
            "动效与过渡",
            SettingField::dropdown(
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
            )
            .default_value("system"),
        )
        .description("控制界面微交互、状态切换与加载动画的柔和程度")
        .keywords(["动效", "动画", "减弱", "motion", "reduce"]);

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
        let density_item = SettingItem::new(
            "文件列表行高密度",
            SettingField::dropdown(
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
            )
            .default_value("comfortable"),
        )
        .description("调整文件列表行间距；紧凑模式可在单屏内显示更多条目")
        .keywords(["行高", "密度", "列表", "compact", "comfortable"]);

        let layout_options = vec![
            (SharedString::from("single"), SharedString::from("单栏浏览")),
            (
                SharedString::from("two_pane"),
                SharedString::from("双栏分屏浏览"),
            ),
        ];
        let b_layout_get = bridge.clone();
        let b_layout_set = bridge.clone();
        let layout_item = SettingItem::new(
            "默认浏览面板布局",
            SettingField::dropdown(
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
            )
            .default_value("single"),
        )
        .description("控制「文件浏览」初始采用单栏或左右双栏分屏视图")
        .keywords(["分屏", "双栏", "单栏", "layout", "pane"]);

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
        let startup_item = SettingItem::new(
            "启动默认页面",
            SettingField::dropdown(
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
            )
            .default_value("home"),
        )
        .description("下次打开 Olyvo 时进入首页空间概览、文件浏览或恢复上次工作路由")
        .keywords(["启动", "默认页", "首页", "startup", "home"]);

        SettingPage::new("外观与工作区")
            .icon(IconName::Palette)
            .description("配置界面主题、动效偏好、列表行高及工作区默认打开方式")
            .default_open(true)
            .group(
                SettingGroup::new()
                    .title("主题与动效")
                    .item(theme_item)
                    .item(motion_item),
            )
            .group(
                SettingGroup::new()
                    .title("列表与工作区布局")
                    .item(density_item)
                    .item(layout_item)
                    .item(startup_item),
            )
    }
}
