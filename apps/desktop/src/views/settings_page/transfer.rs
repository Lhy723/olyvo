//! `浏览与安全` settings page (`SettingsView::browse_and_safety_page`).

use super::*;
use crate::infra::proxy::{
    MANUAL_PROXY_URL_FORMAT_HINT, ManualProxyUrlState, ProxyMode, ProxyPrefs, ProxySettingsPatch,
    SystemProxy, apply_proxy_settings_patch, detect_system_proxy, effective_proxy_state,
    load_proxy_prefs, manual_proxy_url_state, proxy_status_message, reload_rclone_proxy,
};
use crate::infra::settings::DEFAULT_CAPABILITY_TIMEOUT_MS;

const PROXY_URL_PLACEHOLDER: &str = "例如 http://127.0.0.1:7890";
const PROXY_SAVE_ERROR_TEXT: &str =
    "代理设置保存失败，已恢复为上次保存的设置。请检查本机设置目录写入权限后重试。";
const CAPABILITY_TIMEOUT_OPTIONS_MS: [u64; 3] = [2000, DEFAULT_CAPABILITY_TIMEOUT_MS, 5000];

/// Proxy preferences and transient UI state held by the settings bridge so
/// render getters never touch disk or run `scutil` on the UI thread.
pub(super) struct ProxyUiState {
    /// Desired mode/manual URL; `bypass` mirrors the last persisted load.
    pub(super) prefs: ProxyPrefs,
    /// Last persisted + reloaded mode/manual URL that rclone children actually
    /// use; drives the "当前生效" status line while a save is in flight.
    pub(super) persisted_mode: ProxyMode,
    pub(super) persisted_manual_url: String,
    pub(super) url_draft: String,
    pub(super) url_state: ManualProxyUrlState,
    pub(super) url_focused: bool,
    pub(super) save_busy: bool,
    pub(super) save_pending: bool,
    pub(super) save_error: Option<&'static str>,
    pub(super) system_proxy: Option<SystemProxy>,
    pub(super) system_proxy_probing: bool,
    pub(super) system_proxy_probe_seq: u64,
}

impl ProxyUiState {
    pub(super) fn load() -> Self {
        let prefs = load_proxy_prefs();
        let url_draft = prefs.manual_url.clone();
        let url_state = manual_proxy_url_state(&url_draft);
        Self {
            persisted_mode: prefs.mode,
            persisted_manual_url: prefs.manual_url.clone(),
            prefs,
            url_draft,
            url_state,
            url_focused: false,
            save_busy: false,
            save_pending: false,
            save_error: None,
            system_proxy: None,
            system_proxy_probing: false,
            system_proxy_probe_seq: 0,
        }
    }
}

fn bandwidth_choice_label(limit: TransferBandwidthLimit) -> String {
    match limit.kibps() {
        None => "不限速".to_owned(),
        Some(512) => "512 KB/s（0.5 MB/s）".to_owned(),
        Some(kib) if kib % 1024 == 0 => format!("{} MB/s", kib / 1024),
        Some(kib) => format!("{kib} KB/s"),
    }
}

fn proxy_status_active(mode: ProxyMode, manual_url: &str, system: Option<&SystemProxy>) -> bool {
    match mode {
        ProxyMode::System => system
            .is_some_and(|system| effective_proxy_state(mode, manual_url, system).uses_proxy()),
        _ => effective_proxy_state(mode, manual_url, &SystemProxy::default()).uses_proxy(),
    }
}

fn proxy_pending_target_label(mode: ProxyMode, manual_url: &str) -> String {
    match mode {
        ProxyMode::System => "使用系统代理".to_owned(),
        ProxyMode::Direct => "关闭（直连）".to_owned(),
        ProxyMode::Manual => match manual_proxy_url_state(manual_url) {
            ManualProxyUrlState::Valid(url) => format!("手动代理 {url}"),
            ManualProxyUrlState::Empty => "手动代理（留空，将直连）".to_owned(),
            ManualProxyUrlState::Invalid => "手动代理（地址无效，将直连）".to_owned(),
        },
    }
}

fn set_proxy_mode(bridge: Entity<SettingsBridge>, mode: ProxyMode, cx: &mut App) {
    let changed = bridge.update(cx, |b, cx| {
        let changed = b.proxy.prefs.mode != mode;
        if changed {
            b.proxy.prefs.mode = mode;
            b.proxy.save_error = None;
            cx.notify();
        }
        changed
    });
    if changed {
        persist_proxy(bridge.clone(), cx);
    }
    if mode == ProxyMode::System {
        start_system_proxy_probe(bridge, cx);
    }
}

fn commit_proxy_url_value(bridge: Entity<SettingsBridge>, raw: String, cx: &mut App) {
    let state = manual_proxy_url_state(&raw);
    let normalized = match &state {
        ManualProxyUrlState::Invalid => {
            bridge.update(cx, |b, cx| {
                b.proxy.url_draft = raw;
                b.proxy.url_state = state;
                cx.notify();
            });
            return;
        }
        ManualProxyUrlState::Empty => String::new(),
        ManualProxyUrlState::Valid(url) => url.clone(),
    };
    let should_persist = bridge.update(cx, |b, cx| {
        b.proxy.url_draft = normalized.clone();
        b.proxy.url_state = state;
        b.proxy.url_focused = false;
        let changed = b.proxy.prefs.manual_url != normalized;
        if changed {
            b.proxy.prefs.manual_url = normalized;
            b.proxy.save_error = None;
        }
        cx.notify();
        changed
    });
    if should_persist {
        persist_proxy(bridge, cx);
    }
}

fn proxy_settings_patch(proxy: &ProxyUiState) -> ProxySettingsPatch {
    ProxySettingsPatch {
        mode: (proxy.prefs.mode != proxy.persisted_mode).then_some(proxy.prefs.mode),
        manual_url: (proxy.prefs.manual_url != proxy.persisted_manual_url)
            .then(|| proxy.prefs.manual_url.clone()),
    }
}

fn persist_proxy(bridge: Entity<SettingsBridge>, cx: &mut App) {
    let start = bridge.update(cx, |b, cx| {
        b.proxy.save_pending = true;
        b.proxy.save_error = None;
        if b.proxy.save_busy {
            cx.notify();
            return false;
        }
        b.proxy.save_busy = true;
        b.proxy.save_pending = false;
        cx.notify();
        true
    });
    if start {
        start_proxy_save_loop(bridge, cx);
    }
}

/// Serializes background saves: at most one load-modify-save + reload runs at
/// once, and any edits made while it is in flight are coalesced into one
/// follow-up save. Each save loads the current persisted prefs first and merges
/// only the changed Settings-owned fields (`mode` / `manual_url`), so per-cloud
/// `bypass` switches edited in 云盘管理 are never clobbered. On failure the
/// bridge reverts to the persisted prefs so the UI never claims an unsaved
/// choice is active.
fn start_proxy_save_loop(bridge: Entity<SettingsBridge>, cx: &mut App) {
    cx.spawn(async move |cx| {
        loop {
            let Some(patch) = bridge.update(cx, |b, _cx| {
                let patch = proxy_settings_patch(&b.proxy);
                (!patch.is_empty()).then_some(patch)
            }) else {
                bridge.update(cx, |b, cx| {
                    b.proxy.save_busy = false;
                    b.proxy.save_pending = false;
                    cx.notify();
                });
                break;
            };
            let work = cx.background_executor().spawn(async move {
                let outcome = apply_proxy_settings_patch(&patch);
                reload_rclone_proxy();
                outcome
            });
            let outcome = work.await;
            let keep_going = bridge.update(cx, |b, cx| match outcome {
                Ok(applied) => {
                    b.proxy.save_error = None;
                    b.proxy.prefs.bypass = applied.bypass.clone();
                    b.proxy.persisted_mode = applied.mode;
                    b.proxy.persisted_manual_url = applied.manual_url.clone();
                    if !b.proxy.save_pending {
                        b.proxy.prefs.mode = applied.mode;
                        b.proxy.prefs.manual_url = applied.manual_url.clone();
                        if !b.proxy.url_focused {
                            b.proxy.url_draft = applied.manual_url.clone();
                            b.proxy.url_state = manual_proxy_url_state(&b.proxy.url_draft);
                        }
                    }
                    if b.proxy.save_pending {
                        b.proxy.save_pending = false;
                        cx.notify();
                        true
                    } else {
                        b.proxy.save_busy = false;
                        cx.notify();
                        false
                    }
                }
                Err(persisted) => {
                    b.proxy.save_error = Some(PROXY_SAVE_ERROR_TEXT);
                    b.proxy.prefs.mode = persisted.mode;
                    b.proxy.prefs.manual_url = persisted.manual_url.clone();
                    b.proxy.prefs.bypass = persisted.bypass.clone();
                    b.proxy.persisted_mode = persisted.mode;
                    b.proxy.persisted_manual_url = persisted.manual_url.clone();
                    b.proxy.url_draft = persisted.manual_url.clone();
                    b.proxy.url_state = manual_proxy_url_state(&b.proxy.url_draft);
                    b.proxy.url_focused = false;
                    b.proxy.save_pending = false;
                    b.proxy.save_busy = false;
                    cx.notify();
                    false
                }
            });
            if !keep_going {
                break;
            }
        }
    })
    .detach();
}

/// Probes the macOS system proxy (or env fallback) off the UI thread and
/// publishes the result on the bridge. Only the newest probe may publish.
pub(super) fn start_system_proxy_probe(bridge: Entity<SettingsBridge>, cx: &mut App) {
    let seq = bridge.update(cx, |b, cx| {
        b.proxy.system_proxy_probe_seq = b.proxy.system_proxy_probe_seq.wrapping_add(1);
        b.proxy.system_proxy_probing = true;
        cx.notify();
        b.proxy.system_proxy_probe_seq
    });
    let work = cx
        .background_executor()
        .spawn(async { detect_system_proxy() });
    cx.spawn(async move |cx| {
        let system = work.await;
        bridge.update(cx, |b, cx| {
            if b.proxy.system_proxy_probe_seq == seq {
                b.proxy.system_proxy = Some(system);
                b.proxy.system_proxy_probing = false;
                cx.notify();
            }
        });
    })
    .detach();
}

fn proxy_url_item(bridge: Entity<SettingsBridge>, resets: &SettingsPageReset) -> SettingItem {
    let dirty_bridge = bridge.clone();
    let reset_bridge = bridge.clone();
    resets.register(
        Rc::new(move |cx: &App| {
            let b = dirty_bridge.read(cx);
            !b.proxy.prefs.manual_url.is_empty() || !b.proxy.url_draft.trim().is_empty()
        }),
        Rc::new(move |_window: &mut Window, cx: &mut App| {
            commit_proxy_url_value(reset_bridge.clone(), String::new(), cx);
        }),
    );
    let bridge_get = bridge.clone();
    let bridge_events = bridge;
    let item_keywords = setting_keywords(
        Some("手动代理地址"),
        &["代理", "proxy", "地址", "端口", "手动"],
    );
    SettingItem::render(move |render_options, window, cx| {
        let (draft, mode, url_state, focused) = {
            let b = bridge_get.read(cx);
            (
                b.proxy.url_draft.clone(),
                b.proxy.prefs.mode,
                b.proxy.url_state.clone(),
                b.proxy.url_focused,
            )
        };
        let disabled = render_options.is_disabled() || mode != ProxyMode::Manual;
        let state_entity = window.use_keyed_state(
            SharedString::from(format!(
                "settings-proxy-url-input-{}-{}-{}",
                render_options.page_ix(),
                render_options.group_ix(),
                render_options.item_ix()
            )),
            cx,
            {
                let initial = draft.clone();
                let bridge_events = bridge_events.clone();
                move |window, cx| {
                    let input = cx.new(|cx| {
                        InputState::new(window, cx)
                            .default_value(initial.clone())
                            .placeholder(PROXY_URL_PLACEHOLDER)
                    });
                    let _subscription = cx.subscribe(
                        &input,
                        move |_, input, event: &InputEvent, cx| match event {
                            InputEvent::Change => {
                                let value = input.read(cx).value().to_string();
                                let next_state = manual_proxy_url_state(&value);
                                bridge_events.update(cx, |b, cx| {
                                    b.proxy.url_draft = value;
                                    if b.proxy.url_state != next_state {
                                        b.proxy.url_state = next_state;
                                        cx.notify();
                                    }
                                });
                            }
                            InputEvent::Focus => {
                                bridge_events.update(cx, |b, _cx| {
                                    b.proxy.url_focused = true;
                                });
                            }
                            InputEvent::Blur => {
                                bridge_events.update(cx, |b, _cx| {
                                    b.proxy.url_focused = false;
                                });
                                let value = input.read(cx).value().to_string();
                                commit_proxy_url_value(bridge_events.clone(), value, cx);
                            }
                            InputEvent::PressEnter { .. } => {
                                let value = input.read(cx).value().to_string();
                                commit_proxy_url_value(bridge_events.clone(), value, cx);
                            }
                        },
                    );
                    SettingsInputState {
                        input,
                        _subscription,
                    }
                }
            },
        );
        state_entity.update(cx, |state, cx| {
            if !focused && state.input.read(cx).value() != draft {
                state.input.update(cx, |input, cx| {
                    input.set_value(draft.clone(), window, cx);
                });
            }
        });
        let input = state_entity.read(cx).input.clone();
        let horizontal = render_options.layout().is_horizontal();
        let palette = Palette::current(cx);
        let validation: AnyElement = if mode == ProxyMode::Manual {
            match &url_state {
                ManualProxyUrlState::Invalid => div()
                    .text_xs()
                    .text_color(palette.danger)
                    .child(format!("格式无效：{MANUAL_PROXY_URL_FORMAT_HINT}"))
                    .into_any_element(),
                ManualProxyUrlState::Empty => div()
                    .text_xs()
                    .text_color(palette.text_muted)
                    .child("留空表示不使用手动代理，将直连。")
                    .into_any_element(),
                ManualProxyUrlState::Valid(_) => div()
                    .text_xs()
                    .text_color(palette.text_muted)
                    .child("地址格式有效，按回车或离开输入框后保存。")
                    .into_any_element(),
            }
        } else {
            div()
                .text_xs()
                .text_color(palette.text_muted)
                .child("仅在选择「手动填写代理地址」时可编辑；当前模式不生效。")
                .into_any_element()
        };
        let control = v_flex()
            .gap_1()
            .min_w_0()
            .when(horizontal, |this| this.w_64())
            .when(!horizontal, |this| this.w_full())
            .child(
                Input::new(&input)
                    .aria_label(settings_control_accessibility_label(
                        "手动代理地址",
                        None,
                        help::PROXY_URL,
                    ))
                    .disabled(disabled)
                    .with_size(render_options.size())
                    .w_full()
                    .into_any_element(),
            )
            .child(validation)
            .into_any_element();
        settings_item_row(
            "settings-proxy-url",
            "手动代理地址",
            help::PROXY_URL,
            render_options,
            control,
            None,
            cx,
        )
    })
    .id("settings-proxy-url")
    .keywords(item_keywords)
}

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
            Some(sort_col_key(Sort::default().column)),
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
            Some(sort_dir_key(Sort::default().direction)),
            &resets,
        );

        let bandwidth_options = TransferBandwidthLimit::PRESETS
            .iter()
            .map(|limit| {
                (
                    SharedString::from(limit.key()),
                    SharedString::from(bandwidth_choice_label(*limit)),
                )
            })
            .collect();
        let b_bw_get = bridge.clone();
        let b_bw_set = bridge.clone();
        let bandwidth_item = settings_dropdown_item_owned(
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
            Some(SharedString::from(TransferBandwidthLimit::default().key())),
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

        let timeout_options: Vec<(SharedString, SharedString)> = CAPABILITY_TIMEOUT_OPTIONS_MS
            .iter()
            .map(|&ms| {
                let label = if ms == DEFAULT_CAPABILITY_TIMEOUT_MS {
                    format!("{} 秒（推荐）", ms / 1000)
                } else {
                    format!("{} 秒", ms / 1000)
                };
                (
                    SharedString::from(ms.to_string()),
                    SharedString::from(label),
                )
            })
            .collect();
        let b_to_get = bridge.clone();
        let b_to_set = bridge.clone();
        let timeout_item = settings_dropdown_item_owned(
            "settings-capability-timeout",
            "能力探测超时时间",
            help::CAPABILITY_TIMEOUT,
            &["超时", "timeout", "探测"],
            timeout_options,
            move |cx| SharedString::from(b_to_get.read(cx).capability_timeout_ms.to_string()),
            move |key, cx| {
                let parsed = key.parse::<u64>().unwrap_or(DEFAULT_CAPABILITY_TIMEOUT_MS);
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
            Some(SharedString::from(
                DEFAULT_CAPABILITY_TIMEOUT_MS.to_string(),
            )),
            &resets,
        )
        .disabled(!probe_enabled);

        let safety_guardrail = settings_panel_item(
            "settings-safety-guardrail",
            help::SAFETY_GUARDRAIL,
            &[
                "安全",
                "写入保护",
                "copy",
                "ignore-existing",
                "不覆盖",
                "改名",
                "回写",
            ],
            |_window, cx| {
                let palette = Palette::current(cx);
                notice_card(&palette, NoticeTone::Accent).child(
                    h_flex()
                        .w_full()
                        .items_start()
                        .gap_3()
                        .child(
                            div().mt_0p5().flex_shrink_0().child(
                                Icon::new(IconName::ShieldCheck)
                                    .small()
                                    .text_color(palette.accent),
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
                                        .child("写入保护无法在本页关闭"),
                                )
                                .child(
                                    div()
                                        .text_xs()
                                        .text_color(palette.text_muted)
                                        .child("复制始终使用 --ignore-existing，不覆盖同名文件；计划内空目录只用非破坏性 mkdir 创建。同云端同目录单层改名需先查冲突，编辑写回仅限小文本且远端未变动时先备份再回写；两者写入前均记录本机日志。sync、delete、purge、跨云端 move、静默覆盖与 rclone RC 永久禁用。"),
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
        let b_pmode_get = bridge.clone();
        let b_pmode_set = bridge.clone();
        let proxy_mode_item = settings_dropdown_item(
            "settings-proxy-mode",
            "全局代理模式",
            help::PROXY_MODE,
            &["代理", "proxy", "网络", "系统代理", "直连", "手动"],
            mode_options,
            move |cx| SharedString::from(b_pmode_get.read(cx).proxy.prefs.mode.key()),
            move |key, cx| {
                let mode = ProxyMode::from_key(key.as_ref()).unwrap_or_default();
                set_proxy_mode(b_pmode_set.clone(), mode, cx);
            },
            Some(ProxyMode::default().key()),
            &resets,
        );

        let proxy_url_item = proxy_url_item(bridge.clone(), &resets);

        let b_pstatus = bridge;
        let proxy_status_item = settings_panel_item(
            "settings-proxy-status",
            help::PROXY_STATUS,
            &["代理", "proxy", "网络", "状态", "生效", "直连"],
            move |_window, cx| {
                let palette = Palette::current(cx);
                let (
                    mode,
                    manual_url,
                    persisted_mode,
                    persisted_manual_url,
                    system,
                    probing,
                    busy,
                    pending,
                    error,
                ) = {
                    let b = b_pstatus.read(cx);
                    (
                        b.proxy.prefs.mode,
                        b.proxy.prefs.manual_url.clone(),
                        b.proxy.persisted_mode,
                        b.proxy.persisted_manual_url.clone(),
                        b.proxy.system_proxy.clone(),
                        b.proxy.system_proxy_probing,
                        b.proxy.save_busy,
                        b.proxy.save_pending,
                        b.proxy.save_error,
                    )
                };
                let status_text = if persisted_mode == ProxyMode::System && probing {
                    "正在检测系统代理…".to_owned()
                } else {
                    proxy_status_message(persisted_mode, &persisted_manual_url, system.as_ref())
                };
                let active =
                    proxy_status_active(persisted_mode, &persisted_manual_url, system.as_ref());
                let dot_color = if active {
                    palette.accent
                } else {
                    palette.text_muted
                };
                let mut column = v_flex().w_full().min_w_0().gap_2();
                if let Some(error) = error {
                    column = column.child(
                        notice_card(&palette, NoticeTone::Danger)
                            .child(div().text_xs().text_color(palette.danger).child(error)),
                    );
                }
                let status_row = h_flex()
                    .w_full()
                    .min_w_0()
                    .items_start()
                    .gap_2()
                    .child(
                        div()
                            .mt_0p5()
                            .size(px(6.))
                            .rounded_full()
                            .flex_shrink_0()
                            .bg(dot_color),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .text_xs()
                            .text_color(palette.text)
                            .child(status_text),
                    );
                column = column.child(status_row);
                let saving = busy || pending;
                let pending_change =
                    saving && (mode != persisted_mode || manual_url != persisted_manual_url);
                if pending_change {
                    column = column.child(
                        div()
                            .w_full()
                            .text_xs()
                            .text_color(palette.text_muted)
                            .child(format!(
                                "正在保存：{}，保存完成后生效。",
                                proxy_pending_target_label(mode, &manual_url)
                            )),
                    );
                } else if saving {
                    column = column.child(
                        div()
                            .w_full()
                            .text_xs()
                            .text_color(palette.text_muted)
                            .child("正在保存代理设置…"),
                    );
                }
                column.into_any_element()
            },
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
                "浏览隐藏文件、默认排序、带宽限制、Hash 与复制能力探测、超时、写入保护和网络代理。",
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
                    "写入保护",
                    "改名",
                    "回写",
                    "copy",
                    "ignore-existing",
                    "不覆盖",
                    "全局代理模式",
                    "代理",
                    "proxy",
                    "网络",
                    "系统代理",
                    "直连",
                    "手动",
                    "手动代理地址",
                    "地址",
                    "端口",
                    "状态",
                    "生效",
                ],
                &resets,
            ))
            .group(
                styled_setting_group()
                    .title("浏览")
                    .items(settings_items_with_dividers(
                        "transfer-browse",
                        [hidden_item, sort_col_item, sort_dir_item],
                    )),
            )
            .group(
                styled_setting_group()
                    .title("传输")
                    .items(settings_items_with_dividers(
                        "transfer-safety",
                        [
                            bandwidth_item,
                            probe_cap_item,
                            timeout_item,
                            safety_guardrail,
                        ],
                    )),
            )
            .group(
                styled_setting_group()
                    .title("网络")
                    .items(settings_items_with_dividers(
                        "transfer-network",
                        [proxy_mode_item, proxy_url_item, proxy_status_item],
                    )),
            )
    }
}

#[cfg(test)]
mod tests {
    // Explicit imports only: parent `gpui_kit::*` glob must not shadow `#[test]`.
    use super::{
        CAPABILITY_TIMEOUT_OPTIONS_MS, bandwidth_choice_label, proxy_pending_target_label,
        proxy_status_active, sort_col_key, sort_dir_key,
    };
    use crate::infra::proxy::{ProxyMode, SystemProxy};
    use crate::infra::settings::{DEFAULT_CAPABILITY_TIMEOUT_MS, TransferBandwidthLimit};
    use crate::session::{Sort, SortColumn, SortDirection};

    #[test]
    fn bandwidth_choice_labels_use_uniform_units_and_choice_wording() {
        assert_eq!(
            bandwidth_choice_label(TransferBandwidthLimit::Unlimited),
            "不限速"
        );
        assert_eq!(
            bandwidth_choice_label(TransferBandwidthLimit::LimitKiBps(512)),
            "512 KB/s（0.5 MB/s）"
        );
        assert_eq!(
            bandwidth_choice_label(TransferBandwidthLimit::LimitKiBps(1024)),
            "1 MB/s"
        );
        assert_eq!(
            bandwidth_choice_label(TransferBandwidthLimit::LimitKiBps(2048)),
            "2 MB/s"
        );
        assert_eq!(
            bandwidth_choice_label(TransferBandwidthLimit::LimitKiBps(5120)),
            "5 MB/s"
        );
        assert_eq!(
            bandwidth_choice_label(TransferBandwidthLimit::LimitKiBps(10240)),
            "10 MB/s"
        );
        for limit in TransferBandwidthLimit::PRESETS {
            let label = bandwidth_choice_label(limit);
            assert!(!label.contains("已限速"), "status wording leaked: {label}");
            assert!(
                label == "不限速" || label.contains("MB/s"),
                "expected uniform MB/s compare hint: {label}"
            );
        }
        assert_eq!(
            TransferBandwidthLimit::default(),
            TransferBandwidthLimit::Unlimited
        );
        let default_key = TransferBandwidthLimit::default().key();
        assert_eq!(default_key, "unlimited");
        assert!(
            TransferBandwidthLimit::PRESETS
                .iter()
                .any(|limit| limit.key() == default_key),
            "default key must be selectable in the dropdown"
        );
    }

    #[test]
    fn defaults_come_from_model_constants_instead_of_hardcoded_values() {
        assert_eq!(DEFAULT_CAPABILITY_TIMEOUT_MS, 3000);
        assert_eq!(CAPABILITY_TIMEOUT_OPTIONS_MS, [2000, 3000, 5000]);
        assert!(
            CAPABILITY_TIMEOUT_OPTIONS_MS.contains(&DEFAULT_CAPABILITY_TIMEOUT_MS),
            "default timeout must be one of the offered options"
        );
        assert_eq!(sort_col_key(Sort::default().column), "name");
        assert_eq!(sort_dir_key(Sort::default().direction), "asc");
        assert_eq!(ProxyMode::default(), ProxyMode::System);
        assert_eq!(ProxyMode::default().key(), "system");
        assert_eq!(SortColumn::Name, Sort::default().column);
        assert_eq!(SortDirection::Ascending, Sort::default().direction);
    }

    #[test]
    fn proxy_pending_target_label_names_the_not_yet_applied_target() {
        assert_eq!(
            proxy_pending_target_label(ProxyMode::Direct, ""),
            "关闭（直连）"
        );
        assert_eq!(
            proxy_pending_target_label(ProxyMode::System, ""),
            "使用系统代理"
        );
        assert_eq!(
            proxy_pending_target_label(ProxyMode::Manual, "http://127.0.0.1:7890"),
            "手动代理 http://127.0.0.1:7890"
        );
        assert!(proxy_pending_target_label(ProxyMode::Manual, "").contains("留空"));
        assert!(proxy_pending_target_label(ProxyMode::Manual, "bad").contains("无效"));
    }

    #[test]
    fn proxy_status_active_tracks_effective_state_instead_of_selected_mode() {
        let detected = SystemProxy {
            http: Some("http://127.0.0.1:7890".into()),
            https: Some("http://127.0.0.1:7890".into()),
            no_proxy: None,
        };
        assert!(proxy_status_active(ProxyMode::System, "", Some(&detected)));
        assert!(!proxy_status_active(
            ProxyMode::System,
            "",
            Some(&SystemProxy::default())
        ));
        assert!(!proxy_status_active(ProxyMode::System, "", None));
        assert!(proxy_status_active(
            ProxyMode::Manual,
            "socks5://127.0.0.1:1080",
            None
        ));
        assert!(!proxy_status_active(ProxyMode::Manual, "not-a-url", None));
        assert!(!proxy_status_active(ProxyMode::Manual, "", None));
        assert!(!proxy_status_active(
            ProxyMode::Direct,
            "http://127.0.0.1:7890",
            Some(&detected)
        ));
    }
}
