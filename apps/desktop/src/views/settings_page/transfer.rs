//! `浏览与传输安全` settings page (`SettingsView::browse_and_safety_page`).

use super::*;
use crate::infra::proxy::{ProxyMode, load_proxy_prefs, reload_rclone_proxy, save_proxy_prefs};

impl SettingsView {
    pub(super) fn browse_and_safety_page(&self, probe_enabled: bool) -> SettingPage {
        let bridge = self.bridge.clone();
        let store = self.store.clone();

        let s_hidden_get = store.clone();
        let b_hidden_set = bridge.clone();
        let hidden_item = SettingItem::new(
            "显示隐藏文件（. 开头条目）",
            SettingField::switch(
                move |cx| {
                    let state = s_hidden_get.read(cx).state();
                    state.pane(state.active_pane()).show_hidden()
                },
                move |next, cx| {
                    let (s, cb) = {
                        let b = b_hidden_set.read(cx);
                        (
                            b.store.clone(),
                            b.callbacks.on_browse_defaults_changed.clone(),
                        )
                    };
                    s.update(cx, |st, cx| {
                        st.dispatch(Command::SetShowHidden(next), cx);
                    });
                    cb(cx);
                },
            )
            .default_value(true),
        )
        .description("关闭后浏览面板将过滤所有点号开头的隐藏文件与隐藏文件夹")
        .keywords(["隐藏", "dotfile", "hidden", "浏览"]);

        let sort_col_options = vec![
            (SharedString::from("name"), SharedString::from("名称")),
            (SharedString::from("size"), SharedString::from("大小")),
            (
                SharedString::from("modified"),
                SharedString::from("修改时间"),
            ),
        ];
        let s_scol_get = store.clone();
        let b_scol_set = bridge.clone();
        let sort_col_item = SettingItem::new(
            "默认排序字段",
            SettingField::dropdown(
                sort_col_options,
                move |cx| {
                    let state = s_scol_get.read(cx).state();
                    SharedString::from(sort_col_key(state.pane(state.active_pane()).sort().column))
                },
                move |key, cx| {
                    let col = sort_col_from_key(key.as_ref());
                    let (s, cb) = {
                        let b = b_scol_set.read(cx);
                        (
                            b.store.clone(),
                            b.callbacks.on_browse_defaults_changed.clone(),
                        )
                    };
                    s.update(cx, |st, cx| {
                        let state = st.state();
                        let dir = state.pane(state.active_pane()).sort().direction;
                        st.dispatch(
                            Command::SetDefaultSort(Sort {
                                column: col,
                                direction: dir,
                            }),
                            cx,
                        );
                    });
                    cb(cx);
                },
            )
            .default_value("name"),
        )
        .description("文件夹始终优先于文件显示，该设置决定组内排序依据")
        .keywords(["排序", "名称", "大小", "修改时间", "sort"]);

        let sort_dir_options = vec![
            (
                SharedString::from("asc"),
                SharedString::from("升序（A → Z / 小到大）"),
            ),
            (
                SharedString::from("desc"),
                SharedString::from("降序（Z → A / 新到旧）"),
            ),
        ];
        let s_sdir_get = store;
        let b_sdir_set = bridge.clone();
        let sort_dir_item = SettingItem::new(
            "默认排序方向",
            SettingField::dropdown(
                sort_dir_options,
                move |cx| {
                    let state = s_sdir_get.read(cx).state();
                    SharedString::from(sort_dir_key(
                        state.pane(state.active_pane()).sort().direction,
                    ))
                },
                move |key, cx| {
                    let dir = sort_dir_from_key(key.as_ref());
                    let (s, cb) = {
                        let b = b_sdir_set.read(cx);
                        (
                            b.store.clone(),
                            b.callbacks.on_browse_defaults_changed.clone(),
                        )
                    };
                    s.update(cx, |st, cx| {
                        let state = st.state();
                        let column = state.pane(state.active_pane()).sort().column;
                        st.dispatch(
                            Command::SetDefaultSort(Sort {
                                column,
                                direction: dir,
                            }),
                            cx,
                        );
                    });
                    cb(cx);
                },
            )
            .default_value("asc"),
        )
        .description("选择新建浏览标签页与默认列表的排列顺序")
        .keywords(["升序", "降序", "方向", "sort"]);

        let bandwidth_options = TransferBandwidthLimit::PRESETS
            .iter()
            .map(|limit| {
                (
                    SharedString::from(limit.key()),
                    SharedString::from(limit.label()),
                )
            })
            .collect();
        let b_bw_get = bridge.clone();
        let b_bw_set = bridge.clone();
        let bandwidth_item = SettingItem::new(
            "跨云传输带宽上限",
            SettingField::dropdown(
                bandwidth_options,
                move |cx| SharedString::from(b_bw_get.read(cx).transfer_bandwidth_limit.key()),
                move |key, cx| {
                    let Some(limit) = TransferBandwidthLimit::from_key(key.as_ref()) else {
                        return;
                    };
                    let cb = b_bw_set.update(cx, |b, cx| {
                        b.transfer_bandwidth_limit = limit;
                        cx.notify();
                        b.callbacks.on_change_bandwidth.clone()
                    });
                    cb(limit, cx);
                },
            )
            .default_value("unlimited"),
        )
        .description("仅限制新启动的跨云复制任务；不限速时不会向 rclone 传递 --bwlimit")
        .keywords(["限速", "带宽", "bwlimit", "传输"]);

        let b_probe_get = bridge.clone();
        let b_probe_set = bridge.clone();
        let probe_cap_item = SettingItem::new(
            "复制前探测远端 Hash 与服务端能力",
            SettingField::switch(
                move |cx| b_probe_get.read(cx).probe_capabilities,
                move |enabled, cx| {
                    let (timeout_ms, cb) = b_probe_set.update(cx, |b, cx| {
                        b.probe_capabilities = enabled;
                        cx.notify();
                        (
                            b.capability_timeout_ms,
                            b.callbacks.on_change_capability_probe.clone(),
                        )
                    });
                    cb(enabled, timeout_ms, cx);
                },
            )
            .default_value(true),
        )
        .description("开启后在执行跨云复制前探测目标协议是否支持 SHA-256 与服务端复制，以便在回执中如实标注校验级别")
        .keywords(["hash", "校验", "能力", "探测", "capability", "sha256"]);

        let timeout_options = vec![
            (SharedString::from("2000"), SharedString::from("2 秒")),
            (
                SharedString::from("3000"),
                SharedString::from("3 秒（推荐）"),
            ),
            (SharedString::from("5000"), SharedString::from("5 秒")),
        ];
        let b_to_get = bridge.clone();
        let b_to_set = bridge;
        let timeout_item = SettingItem::new(
            "能力探测超时时间",
            SettingField::dropdown(
                timeout_options,
                move |cx| SharedString::from(b_to_get.read(cx).capability_timeout_ms.to_string()),
                move |key, cx| {
                    let parsed = key.parse::<u64>().unwrap_or(3000);
                    let next = normalize_capability_timeout_ms(parsed);
                    let (enabled, cb) = b_to_set.update(cx, |b, cx| {
                        b.capability_timeout_ms = next;
                        cx.notify();
                        (
                            b.probe_capabilities,
                            b.callbacks.on_change_capability_probe.clone(),
                        )
                    });
                    cb(enabled, next, cx);
                },
            )
            .default_value("3000"),
        )
        .disabled(!probe_enabled)
        .description("超过时限未返回能力描述时，回退至保守默认校验级别并继续安全复制")
        .keywords(["超时", "timeout", "探测"]);

        let safety_guardrail = SettingItem::render(|_options, _window, cx| {
            let palette = Palette::current(cx);
            notice_card(&palette, NoticeTone::Success).child(
                h_flex()
                    .w_full()
                    .items_start()
                    .gap_3()
                    .child(
                        div().mt_0p5().flex_shrink_0().child(
                            Icon::new(IconName::ShieldCheck)
                                .small()
                                .text_color(palette.success),
                        ),
                    )
                    .child(
                        v_flex()
                            .flex_1()
                            .min_w_0()
                            .gap_1()
                            .child(
                                div()
                                    .text_xs()
                                    .font_semibold()
                                    .text_color(palette.text)
                                    .child("不可绕过的只读与不覆盖安全防线"),
                            )
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(palette.text_muted)
                                    .child("Olyvo v1 仅使用 rclone copy / copyto --ignore-existing 与非破坏性 mkdir 创建计划内空目录。严禁 sync、delete、move、purge 或覆盖同名文件；任何跨云盘写入都必须经过逐文件预览确认，并在启动前将任务持久化到本机日志。"),
                            ),
                    ),
            )
        })
        .keywords(["安全", "只读", "copy", "ignore-existing", "不覆盖"]);

        let mode_options = ProxyMode::ALL
            .into_iter()
            .map(|mode| {
                (
                    SharedString::from(mode.key()),
                    SharedString::from(mode.label()),
                )
            })
            .collect();
        let proxy_mode_item = SettingItem::new(
            "全局代理模式",
            SettingField::dropdown(
                mode_options,
                |_cx| SharedString::from(load_proxy_prefs().mode.key()),
                |key, cx| {
                    let mut prefs = load_proxy_prefs();
                    prefs.mode = ProxyMode::from_key(key.as_ref()).unwrap_or_default();
                    let _ = save_proxy_prefs(&prefs);
                    reload_rclone_proxy();
                    cx.refresh_windows();
                },
            ),
        )
        .description("系统代理读取 macOS 的 HTTP / HTTPS / SOCKS 代理设置（不支持 PAC 自动配置，请改用手动地址）；手动模式使用下方地址；直连会忽略继承的代理环境变量。每个网盘是否走代理，在「已连接」页对应云盘条目里单独开关。")
        .keywords(["代理", "proxy", "网络", "系统代理", "直连"]);

        let proxy_url_item = SettingItem::new(
            "手动代理地址",
            SettingField::input(
                |_cx| SharedString::from(load_proxy_prefs().manual_url),
                |value, cx| {
                    let mut prefs = load_proxy_prefs();
                    prefs.manual_url = value.to_string();
                    let _ = save_proxy_prefs(&prefs);
                    reload_rclone_proxy();
                    cx.refresh_windows();
                },
            ),
        )
        .description(
            "仅「手动填写代理地址」模式使用，例如 http://127.0.0.1:7890 或 socks5://127.0.0.1:1080",
        )
        .keywords(["代理", "proxy", "地址", "端口"]);

        SettingPage::new("浏览与传输安全")
            .icon(IconName::Settings2)
            .header_style(&settings_page_header_style())
            .description("管理浏览过滤、默认排序、远端校验能力探测与不覆盖传输保障")
            .default_open(true)
            .group(
                styled_setting_group()
                    .title("文件浏览默认行为")
                    .item(hidden_item)
                    .item(sort_col_item)
                    .item(sort_dir_item),
            )
            .group(
                styled_setting_group()
                    .title("传输校验与安全策略")
                    .item(bandwidth_item)
                    .item(probe_cap_item)
                    .item(timeout_item)
                    .item(safety_guardrail),
            )
            .group(
                styled_setting_group()
                    .title("网络与代理")
                    .item(proxy_mode_item)
                    .item(proxy_url_item),
            )
    }
}
