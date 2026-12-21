//! `浏览与安全` settings page (`SettingsView::browse_and_safety_page`).

use super::*;
use crate::infra::proxy::{ProxyMode, load_proxy_prefs, reload_rclone_proxy, save_proxy_prefs};

impl SettingsView {
    pub(super) fn browse_and_safety_page(&self, probe_enabled: bool) -> SettingPage {
        let bridge = self.bridge.clone();
        let store = self.store.clone();
        let resets = SettingsPageReset::default();

        let s_hidden_get = store.clone();
        let b_hidden_set = bridge.clone();
        let hidden_item = settings_switch_item(
            "settings-show-hidden",
            "显示隐藏文件（. 开头条目）",
            help::SHOW_HIDDEN,
            &["隐藏", "dotfile", "hidden", "浏览"],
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
            Some(true),
            &resets,
        );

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
        let sort_col_item = settings_dropdown_item(
            "settings-sort-column",
            "默认排序字段",
            help::SORT_COLUMN,
            &["排序", "名称", "大小", "修改时间", "sort"],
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
            Some("name"),
            &resets,
        );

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
        let sort_dir_item = settings_dropdown_item(
            "settings-sort-direction",
            "默认排序方向",
            help::SORT_DIRECTION,
            &["升序", "降序", "方向", "sort"],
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
            Some("asc"),
            &resets,
        );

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
        let bandwidth_item = settings_dropdown_item(
            "settings-bandwidth",
            "跨云传输带宽上限",
            help::BANDWIDTH_LIMIT,
            &["限速", "带宽", "bwlimit", "传输"],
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
            Some("unlimited"),
            &resets,
        );

        let b_probe_get = bridge.clone();
        let b_probe_set = bridge.clone();
        let probe_cap_item = settings_switch_item(
            "settings-capability-probe",
            "复制前探测远端 Hash 与服务端能力",
            help::CAPABILITY_PROBE,
            &["hash", "校验", "能力", "探测", "capability", "sha256"],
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
            Some(true),
            &resets,
        );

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
        let timeout_item = settings_dropdown_item(
            "settings-capability-timeout",
            "能力探测超时时间",
            help::CAPABILITY_TIMEOUT,
            &["超时", "timeout", "探测"],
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
            Some("3000"),
            &resets,
        )
        .disabled(!probe_enabled);

        let safety_guardrail = settings_panel_item(
            "settings-safety-guardrail",
            help::SAFETY_GUARDRAIL,
            &["安全", "只读", "copy", "ignore-existing", "不覆盖"],
            |_window, cx| {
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
            .into_any_element()
            },
        );

        let mode_options = ProxyMode::ALL
            .into_iter()
            .map(|mode| {
                (
                    SharedString::from(mode.key()),
                    SharedString::from(mode.label()),
                )
            })
            .collect();
        let proxy_mode_item = settings_dropdown_item(
            "settings-proxy-mode",
            "全局代理模式",
            help::PROXY_MODE,
            &["代理", "proxy", "网络", "系统代理", "直连"],
            mode_options,
            |_cx| SharedString::from(load_proxy_prefs().mode.key()),
            |key, cx| {
                let mut prefs = load_proxy_prefs();
                prefs.mode = ProxyMode::from_key(key.as_ref()).unwrap_or_default();
                let _ = save_proxy_prefs(&prefs);
                reload_rclone_proxy();
                cx.refresh_windows();
            },
            None,
            &resets,
        );

        let proxy_url_item = settings_input_item(
            "settings-proxy-url",
            "手动代理地址",
            help::PROXY_URL,
            &["代理", "proxy", "地址", "端口"],
            |_cx| SharedString::from(load_proxy_prefs().manual_url),
            |value, cx| {
                let mut prefs = load_proxy_prefs();
                prefs.manual_url = value.to_string();
                let _ = save_proxy_prefs(&prefs);
                reload_rclone_proxy();
                cx.refresh_windows();
            },
            None,
            &resets,
        );

        SettingPage::new("浏览与安全")
            .icon(IconName::Settings2)
            .header_style(&settings_page_hidden_header_style())
            .resettable(false)
            .default_open(true)
            .group(settings_page_scroll_header(
                "browse-safety",
                "浏览与安全",
                "浏览、传输与网络安全",
                "settings-help-transfer",
                "浏览隐藏文件、默认排序、带宽限制、Hash 与复制能力探测、超时、只读防线和网络代理。",
                &[
                    "显示隐藏文件（. 开头条目）",
                    "隐藏",
                    "dotfile",
                    "hidden",
                    "浏览",
                    "默认排序字段",
                    "默认排序方向",
                    "排序",
                    "名称",
                    "大小",
                    "修改时间",
                    "sort",
                    "升序",
                    "降序",
                    "方向",
                    "跨云传输带宽上限",
                    "限速",
                    "带宽",
                    "bwlimit",
                    "传输",
                    "复制前探测远端 Hash 与服务端能力",
                    "hash",
                    "校验",
                    "能力",
                    "探测",
                    "capability",
                    "sha256",
                    "能力探测超时时间",
                    "超时",
                    "timeout",
                    "安全",
                    "只读",
                    "copy",
                    "ignore-existing",
                    "不覆盖",
                    "全局代理模式",
                    "代理",
                    "proxy",
                    "网络",
                    "系统代理",
                    "直连",
                    "手动代理地址",
                    "地址",
                    "端口",
                ],
                &resets,
            ))
            .group(
                styled_setting_group()
                    .title("浏览")
                    .item(hidden_item)
                    .item(sort_col_item)
                    .item(sort_dir_item),
            )
            .group(
                styled_setting_group()
                    .title("传输")
                    .item(bandwidth_item)
                    .item(probe_cap_item)
                    .item(timeout_item)
                    .item(safety_guardrail),
            )
            .group(
                styled_setting_group()
                    .title("网络")
                    .item(proxy_mode_item)
                    .item(proxy_url_item),
            )
    }
}
