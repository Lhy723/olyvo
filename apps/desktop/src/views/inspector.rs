//! Slide-in 280px Inspector drawer inside the floating workspace card.
//!
//! Displays a human-readable summary card, M35 capability/verification status
//! (honestly conservative when unprobed), primary actions (Open/Download,
//! Copy to..., Copy Path), and a collapsible "技术信息" disclosure section.

use crate::infra::media_meta::{
    MediaMetadata, parse_media_metadata, supports_header_metadata_probe,
};
use crate::motion::micro_transition;
use crate::services::thumbnail_service::{
    ThumbnailEvent, ThumbnailState, ThumbnailStore, is_eligible_for_thumbnail,
};
use crate::session::{Command, ConfigScope};
use crate::store::{SessionStore, StoreEvent};
use crate::theme::tokens::{SPACE_MD, SPACE_SM};
use crate::theme::{INSPECTOR_WIDTH, Palette, tabular_figures};
use crate::views::components::{
    COPY_CONFIRM_MS, CopyFeedbackState, FingerprintNoticeHandler, FingerprintView,
    compact_section_card,
};
use crate::views::format::{
    format_modified, human_bytes, kind_icon_and_label, selection_summary_label,
};
use gpui_kit::assets::IconName;
use gpui_kit::base::transition;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::scroll::ScrollableElement as _;
use gpui_kit::component::{Disableable as _, Icon, Sizable as _, StyledExt as _, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use olyvo_domain::{CloudEntry, CloudPath};
use olyvo_rclone::{AppOwnedConfigPath, RcloneClient};
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

const MAX_MEDIA_CACHE_ENTRIES: usize = 64;
const HEADER_PROBE_MAX_BYTES: usize = 64 * 1024;
const HEADER_PROBE_TIMEOUT: Duration = Duration::from_secs(10);

#[derive(Debug, Clone)]
enum MediaProbeState {
    Loading,
    Ready(Box<MediaMetadata>),
}

pub(crate) type InspectorDownloadHandler = Rc<dyn Fn(CloudPath, CloudEntry, &mut Window, &mut App)>;
pub(crate) type InspectorCopyHandler = Rc<dyn Fn(&mut Window, &mut App)>;
pub(crate) type InspectorCopyPathHandler = Rc<dyn Fn(&mut App)>;

pub(crate) struct InspectorActions {
    pub on_preview: InspectorDownloadHandler,
    pub on_download: InspectorDownloadHandler,
    pub on_rename: InspectorDownloadHandler,
    pub on_copy: InspectorCopyHandler,
    pub on_notice: FingerprintNoticeHandler,
    pub on_copy_path: InspectorCopyPathHandler,
}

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
    thumbnails: Entity<ThumbnailStore>,
    on_preview: InspectorDownloadHandler,
    on_download: InspectorDownloadHandler,
    on_rename: InspectorDownloadHandler,
    on_copy: InspectorCopyHandler,
    on_copy_path: InspectorCopyPathHandler,
    fingerprint: Entity<FingerprintView>,
    media_cache: HashMap<CloudPath, MediaProbeState>,
    tech_expanded: bool,
    copied_path_feedback: CopyFeedbackState,
    copy_expiry: Option<(u64, Arc<AtomicBool>)>,
    _subscriptions: Vec<Subscription>,
}

impl InspectorView {
    pub(crate) fn new(
        store: Entity<SessionStore>,
        thumbnails: Entity<ThumbnailStore>,
        actions: InspectorActions,
        cx: &mut Context<Self>,
    ) -> Self {
        let sub = cx.subscribe(&store, |this, _store, _event: &StoreEvent, cx| {
            this.reset_copy_feedback();
            cx.notify();
        });
        let thumb_sub = cx.subscribe(&thumbnails, |_, _, _ev: &ThumbnailEvent, cx| {
            cx.notify();
        });
        let fingerprint = cx.new(|cx| FingerprintView::new(None, actions.on_notice.clone(), cx));
        Self {
            store,
            thumbnails,
            on_preview: actions.on_preview,
            on_download: actions.on_download,
            on_rename: actions.on_rename,
            on_copy: actions.on_copy,
            on_copy_path: actions.on_copy_path,
            fingerprint,
            media_cache: HashMap::new(),
            tech_expanded: false,
            copied_path_feedback: CopyFeedbackState::new(),
            copy_expiry: None,
            _subscriptions: vec![sub, thumb_sub],
        }
    }

    fn reset_copy_feedback(&mut self) {
        if let Some((_, cancelled)) = &self.copy_expiry {
            cancelled.store(true, Ordering::Relaxed);
        }
        self.copy_expiry = None;
        self.copied_path_feedback.reset();
    }

    fn copy_path(&mut self, path: String, _window: &mut Window, cx: &mut Context<Self>) {
        cx.write_to_clipboard(ClipboardItem::new_string(path));
        let on_copy_path = self.on_copy_path.clone();
        cx.defer(move |cx| on_copy_path(cx));
        let generation = self.copied_path_feedback.begin(Instant::now());
        if let Some((_, cancelled)) = &self.copy_expiry {
            cancelled.store(true, Ordering::Relaxed);
        }
        let cancelled = Arc::new(AtomicBool::new(false));
        self.copy_expiry = Some((generation, Arc::clone(&cancelled)));
        cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(COPY_CONFIRM_MS))
                .await;
            let _ = this.update(cx, |view, cx| {
                let Some((current, current_cancel)) = &view.copy_expiry else {
                    return;
                };
                if *current != generation || current_cancel.load(Ordering::Relaxed) {
                    return;
                }
                if view
                    .copied_path_feedback
                    .finish_if_current(generation, Instant::now())
                {
                    view.copy_expiry = None;
                    cx.notify();
                }
            });
        })
        .detach();
        cx.notify();
    }

    fn ensure_media_metadata(
        &mut self,
        path: &CloudPath,
        entry: &CloudEntry,
        cx: &mut Context<Self>,
    ) {
        if entry.is_dir || !supports_header_metadata_probe(&entry.name) {
            return;
        }
        let Ok(file_path) = path.join(&entry.name) else {
            return;
        };
        if self.media_cache.contains_key(&file_path) {
            return;
        }
        if self.media_cache.len() >= MAX_MEDIA_CACHE_ENTRIES
            && let Some(drop_key) = self.media_cache.keys().next().cloned()
        {
            self.media_cache.remove(&drop_key);
        }
        self.media_cache
            .insert(file_path.clone(), MediaProbeState::Loading);

        let entry_name = entry.name.clone();
        let probe_path = file_path.clone();
        let work = cx.background_spawn(async move {
            let client = if probe_path.is_app_owned() {
                let data_dir = olyvo_journal::default_data_dir()?;
                let owned = AppOwnedConfigPath::new(data_dir).ok()?;
                RcloneClient::new().with_app_config(owned)
            } else {
                RcloneClient::new()
            };
            let bytes = client
                .read_head_bytes(
                    &probe_path,
                    HEADER_PROBE_MAX_BYTES,
                    HEADER_PROBE_TIMEOUT,
                    &AtomicBool::new(false),
                )
                .ok()?;
            Some(parse_media_metadata(&entry_name, &bytes))
        });
        cx.spawn(async move |this, cx| {
            let meta = work.await.unwrap_or_default();
            let _ = this.update(cx, |view, cx| {
                view.media_cache
                    .insert(file_path, MediaProbeState::Ready(Box::new(meta)));
                cx.notify();
            });
        })
        .detach();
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
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let state = self.store.read(cx).state();
        if !state.inspector_open() {
            return div().into_any_element();
        }

        let palette = Palette::current(cx);
        let selection = {
            let s = self.store.read(cx).state();
            s.active()
                .selection_entries_with_path()
                .map(|(path, entries)| (path.clone(), entries))
        };
        let selection_key = selection
            .as_ref()
            .map_or_else(String::new, |(path, entries)| {
                format!(
                    "{path}\u{1f}{}",
                    entries
                        .iter()
                        .map(|entry| entry.name.as_str())
                        .collect::<Vec<_>>()
                        .join("\u{1f}")
                )
            });
        let selection_phase = transition(
            (
                SharedString::from(format!("inspector-selection-{selection_key}")),
                "opacity",
            ),
            1.0_f32,
            micro_transition(cx.reduce_motion()),
            window,
            cx,
        );
        let fingerprint_path = selection.as_ref().and_then(|(path, entries)| {
            (entries.len() == 1 && !entries[0].is_dir)
                .then(|| path.join(&entries[0].name).ok())
                .flatten()
        });
        self.fingerprint.update(cx, |view, cx| {
            view.set_path(fingerprint_path, cx);
        });

        let (copy_possible, config_scope) = {
            let s = self.store.read(cx).state();
            (
                s.copy_selection().is_ok(),
                selection.as_ref().map(|(path, _)| s.config_scope(path)),
            )
        };

        if let Some((path, entries)) = &selection
            && entries.len() == 1
        {
            let entry = &entries[0];
            self.ensure_media_metadata(path, entry, cx);
            if is_eligible_for_thumbnail(entry) {
                let p_clone = path.clone();
                let e_clone = entry.clone();
                self.thumbnails.update(cx, |thumbs, cx| {
                    thumbs.request_visible(&p_clone, &e_clone, cx);
                });
            }
        }

        let store_close = self.store.clone();
        let on_preview = self.on_preview.clone();
        let on_download = self.on_download.clone();
        let on_rename = self.on_rename.clone();
        let on_copy = self.on_copy.clone();

        let mut panel = v_flex()
            .id("inspector-drawer")
            .w(INSPECTOR_WIDTH)
            .h_full()
            .flex_shrink_0()
            .overflow_y_scrollbar()
            .border_l_1()
            .border_color(palette.border)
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
                            .accessibility_label("关闭详情面板")
                            .on_click(move |_, _, cx| {
                                store_close.update(cx, |s, cx| {
                                    s.dispatch(Command::SetInspector(false), cx);
                                });
                            }),
                    ),
            );

        let mut copy_path_target: Option<String> = None;
        let mut download_target: Option<(CloudPath, CloudEntry)> = None;
        let mut rename_target: Option<(CloudPath, CloudEntry)> = None;

        match &selection {
            Some((path, entries)) if entries.len() == 1 => {
                let entry = &entries[0];
                let (icon, kind_label) = kind_icon_and_label(entry);
                let full_path = path
                    .join(&entry.name)
                    .map(|p| p.to_string())
                    .unwrap_or_else(|_| format!("{path}/{}", entry.name));
                copy_path_target = Some(full_path.clone());
                rename_target = Some((path.clone(), entry.clone()));
                if !entry.is_dir {
                    download_target = Some((path.clone(), entry.clone()));
                }

                // Summary card
                panel = panel
                    .child(
                        compact_section_card(&palette, SPACE_MD, SPACE_SM).child(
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
                                            Icon::new(icon).small().text_color(palette.accent_text),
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

                if !entry.is_dir
                    && let Ok(file_path) = path.join(&entry.name)
                {
                    if let Some(ThumbnailState::Ready(local_path)) =
                        self.thumbnails.read(cx).state_for(&file_path).cloned()
                    {
                        panel = panel.child(
                            div()
                                .w_full()
                                .h(px(140.))
                                .rounded(px(10.))
                                .bg(palette.sidebar_bg)
                                .border_1()
                                .border_color(palette.border)
                                .overflow_hidden()
                                .flex()
                                .items_center()
                                .justify_center()
                                .child(
                                    img(local_path)
                                        .w_full()
                                        .h_full()
                                        .object_fit(ObjectFit::Contain),
                                ),
                        );
                    }
                    if let Some(MediaProbeState::Ready(media)) = self.media_cache.get(&file_path)
                        && !media.is_empty()
                    {
                        let mut media_box = v_flex()
                            .w_full()
                            .p_2p5()
                            .gap_1p5()
                            .rounded(px(8.))
                            .bg(palette.elevated_bg)
                            .border_1()
                            .border_color(palette.border)
                            .child(
                                div()
                                    .text_xs()
                                    .font_medium()
                                    .text_color(palette.text)
                                    .child("媒体与拍摄信息"),
                            );
                        if let Some(res) = media.resolution_label() {
                            media_box =
                                media_box.child(Self::detail_row("分辨率", res.into(), &palette));
                        }
                        if let Some(cam) = media.camera_label() {
                            media_box =
                                media_box.child(Self::detail_row("拍摄设备", cam.into(), &palette));
                        }
                        if let Some(taken) = &media.taken_at {
                            media_box = media_box.child(Self::detail_row(
                                "拍摄时间",
                                SharedString::from(taken.clone()),
                                &palette,
                            ));
                        }
                        if let Some(params) = media.shooting_params_label() {
                            media_box = media_box.child(Self::detail_row(
                                "相机参数",
                                params.into(),
                                &palette,
                            ));
                        }
                        if let Some(gps) = &media.gps_coords {
                            media_box = media_box.child(Self::detail_row(
                                "拍摄地点",
                                SharedString::from(gps.clone()),
                                &palette,
                            ));
                        }
                        if let Some(dur) = media.duration_label() {
                            media_box =
                                media_box.child(Self::detail_row("时长", dur.into(), &palette));
                        }
                        if let Some(title) = &media.audio_title {
                            media_box = media_box.child(Self::detail_row(
                                "曲目标题",
                                SharedString::from(title.clone()),
                                &palette,
                            ));
                        }
                        if let Some(artist) = &media.audio_artist {
                            media_box = media_box.child(Self::detail_row(
                                "艺术家",
                                SharedString::from(artist.clone()),
                                &palette,
                            ));
                        }
                        if let Some(album) = &media.audio_album {
                            media_box = media_box.child(Self::detail_row(
                                "专辑",
                                SharedString::from(album.clone()),
                                &palette,
                            ));
                        }
                        panel = panel.child(media_box);
                    }
                }
            }
            Some((path, entries)) if entries.len() > 1 => {
                copy_path_target = Some(path.to_string());
                panel = panel
                    .child(
                        compact_section_card(&palette, SPACE_MD, px(4.))
                            .child(
                                div()
                                    .text_sm()
                                    .font_semibold()
                                    .text_color(palette.text)
                                    .child(selection_summary_label(entries)),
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
                    let preview_handler = on_preview.clone();
                    let download_handler = on_download.clone();
                    let preview_path = path.clone();
                    let preview_entry = entry.clone();
                    this.child(
                        Button::new("inspector-quick-preview")
                            .primary()
                            .small()
                            .w_full()
                            .icon(IconName::Eye)
                            .label("预览文件 (Space)")
                            .on_click(move |_, window, cx| {
                                preview_handler(
                                    preview_path.clone(),
                                    preview_entry.clone(),
                                    window,
                                    cx,
                                );
                            }),
                    )
                    .child(
                        Button::new("inspector-open-download")
                            .outline()
                            .small()
                            .w_full()
                            .icon(IconName::ExternalLink)
                            .label("下载并用默认应用打开")
                            .on_click(move |_, window, cx| {
                                download_handler(path.clone(), entry.clone(), window, cx);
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
                .when_some(rename_target, |this, (path, entry)| {
                    let rename_handler = on_rename.clone();
                    this.child(
                        Button::new("inspector-rename-item")
                            .outline()
                            .small()
                            .w_full()
                            .icon(IconName::File)
                            .label("重命名 (F2)")
                            .on_click(move |_, window, cx| {
                                rename_handler(path.clone(), entry.clone(), window, cx);
                            }),
                    )
                })
                .when_some(copy_path_target, |this, path_str| {
                    let copied = self.copied_path_feedback.is_confirmed_at(Instant::now());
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
                            .accessibility_label(if copied {
                                "已复制路径"
                            } else {
                                "复制云端路径"
                            })
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.copy_path(path_str.clone(), window, cx);
                            })),
                    )
                }),
        );

        panel = panel.child(self.fingerprint.clone());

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

        panel.opacity(selection_phase).into_any_element()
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
