//! In-app file preview modal (`PreviewSheet`).
//!
//! - Images (`png`/`jpg`/`webp`/`gif`/`bmp`/`tiff`): reuses cached thumbnails or
//!   downloads bounded (`<= 50 MiB`) private `0600` temp file off-UI-thread and
//!   displays EXIF/dimension metadata.
//! - Text / Code / Markdown / JSON / CSV: streams bounded `512 KiB` via
//!   `rclone cat --offset 0 --count 524288` without downloading huge files.
//! - PDF / Audio / Video / Office: shows header-parsed metadata (duration, ID3
//!   tags) and offers one-click download + macOS Quick Look / default app open.

#![allow(dead_code)]

use crate::infra::media_meta::{
    MediaMetadata, PreviewKind, classify_preview_kind, parse_media_metadata,
    supports_header_metadata_probe,
};
use crate::infra::safe_write::{
    EditBackup, EditBaseline, WriteBackResult, create_edit_backup, execute_edit_write_back,
};
use crate::models::download_model::DownloadResult;
use crate::services::thumbnail_service::{ThumbnailState, ThumbnailStore};
use crate::theme::palette::{Palette, tabular_figures};
use crate::views::format::{format_modified, human_bytes, kind_icon_and_label};
use gpui_kit::assets::IconName;
use gpui_kit::component::{
    ActiveTheme as _, Disableable as _, Icon, Sizable as _, StyledExt as _, WindowExt as _,
    alert::Alert,
    button::{Button, ButtonVariants as _},
    h_flex,
    input::{Editor, EditorState, Input, InputState},
    spinner::Spinner,
    v_flex,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use olyvo_domain::{CloudEntry, CloudPath};
use olyvo_rclone::{AppOwnedConfigPath, RcloneClient};
use std::fs::{self, File};
use std::io::Read as _;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

const TEXT_PREVIEW_MAX_BYTES: usize = 512 * 1024;
const IMAGE_PREVIEW_MAX_BYTES: u64 = 50 * 1024 * 1024;
const HEAD_META_MAX_BYTES: usize = 64 * 1024;
const PREVIEW_TIMEOUT: Duration = Duration::from_secs(60);

pub(crate) type PreviewDownloadHandler = Rc<dyn Fn(CloudPath, CloudEntry, &mut Window, &mut App)>;
pub(crate) type PreviewWrittenHandler = Rc<dyn Fn(CloudPath, CloudEntry, &mut App)>;

#[derive(Debug, Clone)]
enum EditPhase {
    Editing,
    Saving,
    Conflict {
        reason: String,
        remote_entry: Option<CloudEntry>,
    },
    SaveError(String),
}

struct EditSession {
    editor: Entity<EditorState>,
    save_as_input: Entity<InputState>,
    backup: EditBackup,
    baseline: EditBaseline,
    phase: EditPhase,
    keep_backup_on_drop: bool,
}

enum LoadedPreview {
    Image {
        local_path: PathBuf,
        owned_temp_dir: Option<PathBuf>,
        meta: MediaMetadata,
    },
    Text {
        text: String,
        truncated: bool,
        line_count: usize,
    },
    NativeCard {
        meta: MediaMetadata,
        action_status: Option<String>,
    },
    Error(String),
}

impl PreviewContent {
    /// Releases every heavyweight buffer immediately. Image temp directories
    /// and edit backups are private Olyvo artifacts; conflict backups follow the
    /// same keep rule as `Drop`.
    fn release(&mut self) {
        match self {
            Self::Image {
                owned_temp_dir: Some(dir),
                ..
            } => {
                let _ = fs::remove_dir_all(dir);
            }
            Self::Editing(session)
                if !session.keep_backup_on_drop
                    && !matches!(session.phase, EditPhase::Conflict { .. }) =>
            {
                let _ = fs::remove_dir_all(&session.backup.dir);
            }
            _ => {}
        }
        *self = Self::Loading;
    }
}

impl From<LoadedPreview> for PreviewContent {
    fn from(loaded: LoadedPreview) -> Self {
        match loaded {
            LoadedPreview::Image {
                local_path,
                owned_temp_dir,
                meta,
            } => Self::Image {
                local_path,
                owned_temp_dir,
                meta,
            },
            LoadedPreview::Text {
                text,
                truncated,
                line_count,
            } => Self::Text {
                text,
                truncated,
                line_count,
                saved_banner: None,
            },
            LoadedPreview::NativeCard {
                meta,
                action_status,
            } => Self::NativeCard {
                meta,
                action_status,
                opening_ql: false,
            },
            LoadedPreview::Error(msg) => Self::Error(msg),
        }
    }
}

#[derive(Clone)]
enum PreviewContent {
    Loading,
    Image {
        local_path: PathBuf,
        owned_temp_dir: Option<PathBuf>,
        meta: MediaMetadata,
    },
    Text {
        text: String,
        truncated: bool,
        line_count: usize,
        saved_banner: Option<String>,
    },
    Editing(Rc<EditSession>),
    NativeCard {
        meta: MediaMetadata,
        action_status: Option<String>,
        opening_ql: bool,
    },
    Error(String),
}

pub(crate) struct PreviewSheet {
    parent: CloudPath,
    entry: CloudEntry,
    kind: PreviewKind,
    content: PreviewContent,
    cancel: Arc<AtomicBool>,
    copied_text: bool,
    on_download: PreviewDownloadHandler,
    on_written: Option<PreviewWrittenHandler>,
}

impl Drop for PreviewSheet {
    fn drop(&mut self) {
        self.cancel.store(true, Ordering::Relaxed);
        self.content.release();
    }
}

fn editor_language_for_name(name: &str) -> Option<&'static str> {
    let ext = Path::new(name).extension()?.to_str()?.to_ascii_lowercase();
    match ext.as_str() {
        "rs" => Some("rust"),
        "json" | "jsonc" => Some("json"),
        "toml" => Some("toml"),
        "yaml" | "yml" => Some("yaml"),
        "md" | "markdown" => Some("markdown"),
        "py" => Some("python"),
        "cs" => Some("csharp"),
        "js" | "jsx" => Some("javascript"),
        "ts" | "tsx" => Some("typescript"),
        "sh" | "zsh" | "bash" => Some("bash"),
        _ => None,
    }
}

fn default_conflict_save_as_name(name: &str) -> String {
    let path = Path::new(name);
    let stem = path.file_stem().and_then(|s| s.to_str()).unwrap_or(name);
    match path.extension().and_then(|s| s.to_str()) {
        Some(ext) if !ext.is_empty() => format!("{stem}.edited.{ext}"),
        _ => format!("{name}.edited"),
    }
}

impl PreviewSheet {
    fn start(
        parent: CloudPath,
        entry: CloudEntry,
        thumbnails: Entity<ThumbnailStore>,
        on_download: PreviewDownloadHandler,
        on_written: Option<PreviewWrittenHandler>,
        cx: &mut Context<Self>,
    ) -> Self {
        let kind = classify_preview_kind(&entry.name);
        let cancel = Arc::new(AtomicBool::new(false));
        let mut sheet = Self {
            parent: parent.clone(),
            entry: entry.clone(),
            kind,
            content: PreviewContent::Loading,
            cancel: Arc::clone(&cancel),
            copied_text: false,
            on_download,
            on_written,
        };

        let Ok(file_path) = parent.join(&entry.name) else {
            sheet.content = PreviewContent::Error("无法解析云端文件路径。".to_owned());
            return sheet;
        };

        if kind == PreviewKind::Image
            && let Some(ThumbnailState::Ready(local_path)) =
                thumbnails.read(cx).state_for(&file_path).cloned()
            && local_path.is_file()
            && fs::metadata(&local_path).is_ok_and(|m| m.len() > 0)
        {
            let entry_name = entry.name.clone();
            let work = cx.background_spawn(async move {
                let bytes = read_file_prefix(&local_path, HEAD_META_MAX_BYTES).unwrap_or_default();
                let meta = parse_media_metadata(&entry_name, &bytes);
                (local_path, meta)
            });
            cx.spawn(async move |this, cx| {
                let (local_path, meta) = work.await;
                let _ = this.update(cx, |s, cx| {
                    s.content = PreviewContent::Image {
                        local_path,
                        owned_temp_dir: None,
                        meta,
                    };
                    cx.notify();
                });
            })
            .detach();
            return sheet;
        }

        sheet.spawn_load(file_path, entry, kind, cancel, cx);
        sheet
    }

    fn spawn_load(
        &mut self,
        file_path: CloudPath,
        entry: CloudEntry,
        kind: PreviewKind,
        cancel: Arc<AtomicBool>,
        cx: &mut Context<Self>,
    ) {
        let work =
            cx.background_spawn(
                async move { load_preview_content(&file_path, &entry, kind, &cancel) },
            );
        cx.spawn(async move |this, cx| {
            let loaded = work.await;
            let _ = this.update(cx, |s, cx| {
                s.content = loaded.into();
                cx.notify();
            });
        })
        .detach();
    }

    fn reload_preview(&mut self, cx: &mut Context<Self>) {
        let Ok(file_path) = self.parent.join(&self.entry.name) else {
            return;
        };
        self.cancel.store(false, Ordering::Relaxed);
        self.content = PreviewContent::Loading;
        cx.notify();
        self.spawn_load(
            file_path,
            self.entry.clone(),
            self.kind,
            Arc::clone(&self.cancel),
            cx,
        );
    }

    fn trigger_quick_look(&mut self, cx: &mut Context<Self>) {
        let Ok(file_path) = self.parent.join(&self.entry.name) else {
            return;
        };
        if let PreviewContent::NativeCard {
            opening_ql,
            action_status,
            ..
        } = &mut self.content
        {
            if *opening_ql {
                return;
            }
            *opening_ql = true;
            *action_status = Some("正在下载到私密临时目录并唤起系统快速查看…".to_owned());
            cx.notify();
        }
        let entry_clone = self.entry.clone();
        let cancel = Arc::clone(&self.cancel);
        let work = cx.background_spawn(async move {
            download_and_quick_look(&file_path, &entry_clone, &cancel)
        });
        cx.spawn(async move |this, cx| {
            let result = work.await;
            let _ = this.update(cx, |s, cx| {
                if let PreviewContent::NativeCard {
                    opening_ql,
                    action_status,
                    ..
                } = &mut s.content
                {
                    *opening_ql = false;
                    *action_status = Some(match result {
                        Ok(()) => "已唤起系统快速查看（Quick Look）。".to_owned(),
                        Err(msg) => msg,
                    });
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn begin_text_edit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let PreviewContent::Text {
            text, truncated, ..
        } = &self.content
        else {
            return;
        };
        if *truncated {
            return;
        }
        let backup = match create_edit_backup(&self.entry.name, text) {
            Ok(b) => b,
            Err(msg) => {
                self.content = PreviewContent::Text {
                    text: text.clone(),
                    truncated: false,
                    line_count: text.lines().count(),
                    saved_banner: Some(msg),
                };
                cx.notify();
                return;
            }
        };
        let initial_text = text.clone();
        let lang = editor_language_for_name(&self.entry.name);
        let editor = cx.new(|cx| {
            let mut st = EditorState::new(window, cx).default_value(initial_text);
            if let Some(lang) = lang {
                st = st.language(lang);
            }
            st
        });
        let conflict_default = default_conflict_save_as_name(&self.entry.name);
        let save_as_input = cx.new(|cx| {
            InputState::new(window, cx)
                .default_value(conflict_default)
                .placeholder("输入新文件名（不覆盖原文件）")
        });
        let baseline = EditBaseline {
            parent: self.parent.clone(),
            entry_name: self.entry.name.clone(),
            original_bytes: self.entry.bytes,
            original_modified_at: self.entry.modified_at.clone(),
            backup_path: Some(backup.path.clone()),
        };
        self.content = PreviewContent::Editing(Rc::new(EditSession {
            editor,
            save_as_input,
            backup,
            baseline,
            phase: EditPhase::Editing,
            keep_backup_on_drop: false,
        }));
        cx.notify();
    }

    fn save_edit(&mut self, save_as_alt: bool, cx: &mut Context<Self>) {
        let PreviewContent::Editing(session) = &self.content else {
            return;
        };
        if matches!(session.phase, EditPhase::Saving) {
            return;
        }
        let edited_text = session.editor.read(cx).value().to_string();
        let save_as_name = if save_as_alt {
            Some(session.save_as_input.read(cx).value().to_string())
        } else {
            None
        };
        let baseline = session.baseline.clone();
        let backup = EditBackup {
            dir: session.backup.dir.clone(),
            path: session.backup.path.clone(),
        };
        let editor = session.editor.clone();
        let save_as_input = session.save_as_input.clone();

        self.content = PreviewContent::Editing(Rc::new(EditSession {
            editor: editor.clone(),
            save_as_input: save_as_input.clone(),
            backup: EditBackup {
                dir: backup.dir.clone(),
                path: backup.path.clone(),
            },
            baseline: baseline.clone(),
            phase: EditPhase::Saving,
            keep_backup_on_drop: session.keep_backup_on_drop,
        }));
        cx.notify();

        self.cancel.store(false, Ordering::Relaxed);
        let cancel = Arc::clone(&self.cancel);
        let edited_for_worker = edited_text.clone();
        let save_as_for_worker = save_as_name.clone();
        let work = cx.background_spawn(async move {
            execute_edit_write_back(
                &baseline,
                &edited_for_worker,
                save_as_for_worker.as_deref(),
                &cancel,
            )
        });
        cx.spawn(async move |this, cx| {
            let result = work.await;
            let _ = this.update(cx, |sheet, cx| {
                let saved_parent = sheet.parent.clone();
                let current_baseline = match &sheet.content {
                    PreviewContent::Editing(s) => Some(s.baseline.clone()),
                    _ => None,
                };
                match result {
                    Ok(WriteBackResult::Saved(updated_entry)) => {
                        let _ = fs::remove_dir_all(&backup.dir);
                        let lines = edited_text.lines().count();
                        sheet.entry = updated_entry.clone();
                        sheet.content = PreviewContent::Text {
                            text: edited_text,
                            truncated: false,
                            line_count: lines,
                            saved_banner: Some(format!(
                                "已通过乐观锁校验并安全写回“{}”。",
                                updated_entry.name
                            )),
                        };
                        if let Some(cb) = sheet.on_written.clone() {
                            cb(saved_parent, updated_entry, cx);
                        }
                    }
                    Ok(WriteBackResult::Conflict {
                        reason,
                        remote_entry,
                    }) => {
                        if let Some(bl) = current_baseline {
                            sheet.content = PreviewContent::Editing(Rc::new(EditSession {
                                editor,
                                save_as_input,
                                backup,
                                baseline: bl,
                                phase: EditPhase::Conflict {
                                    reason,
                                    remote_entry,
                                },
                                keep_backup_on_drop: true,
                            }));
                        }
                    }
                    Err(msg) => {
                        if let Some(bl) = current_baseline {
                            sheet.content = PreviewContent::Editing(Rc::new(EditSession {
                                editor,
                                save_as_input,
                                backup,
                                baseline: bl,
                                phase: EditPhase::SaveError(msg),
                                keep_backup_on_drop: true,
                            }));
                        }
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }
}

fn make_rclone_client(path: &CloudPath) -> Result<RcloneClient, String> {
    if path.is_app_owned() {
        let data_dir =
            olyvo_journal::default_data_dir().ok_or_else(|| "无法定位应用数据目录。".to_owned())?;
        let owned = AppOwnedConfigPath::new(data_dir)
            .map_err(|_| "无法初始化应用独占配置路径。".to_owned())?;
        Ok(RcloneClient::new().with_app_config(owned))
    } else {
        Ok(RcloneClient::new())
    }
}

fn read_file_prefix(path: &Path, cap: usize) -> Option<Vec<u8>> {
    let mut f = File::open(path).ok()?;
    let mut buf = vec![0u8; cap];
    let n = f.read(&mut buf).ok()?;
    buf.truncate(n);
    Some(buf)
}

fn load_preview_content(
    file_path: &CloudPath,
    entry: &CloudEntry,
    kind: PreviewKind,
    cancel: &AtomicBool,
) -> LoadedPreview {
    let client = match make_rclone_client(file_path) {
        Ok(c) => c,
        Err(msg) => return LoadedPreview::Error(msg),
    };

    match kind {
        PreviewKind::Image => {
            if entry.bytes.is_some_and(|b| b > IMAGE_PREVIEW_MAX_BYTES) {
                return LoadedPreview::NativeCard {
                    meta: MediaMetadata::default(),
                    action_status: Some(
                        "图片大于 50 MB，请使用「下载并打开」查看原图。".to_owned(),
                    ),
                };
            }
            match download_to_private_temp(&client, file_path, &entry.name, cancel) {
                Ok((dir, local_path)) => {
                    let head =
                        read_file_prefix(&local_path, HEAD_META_MAX_BYTES).unwrap_or_default();
                    let meta = parse_media_metadata(&entry.name, &head);
                    LoadedPreview::Image {
                        local_path,
                        owned_temp_dir: Some(dir),
                        meta,
                    }
                }
                Err(msg) => LoadedPreview::Error(msg),
            }
        }
        PreviewKind::TextCode => {
            match client.read_head_bytes(file_path, TEXT_PREVIEW_MAX_BYTES, PREVIEW_TIMEOUT, cancel)
            {
                Ok(bytes) => {
                    let text = String::from_utf8_lossy(&bytes).into_owned();
                    let truncated = entry
                        .bytes
                        .is_some_and(|total| total > TEXT_PREVIEW_MAX_BYTES as u64)
                        || bytes.len() >= TEXT_PREVIEW_MAX_BYTES;
                    let line_count = text.lines().count();
                    LoadedPreview::Text {
                        text,
                        truncated,
                        line_count,
                    }
                }
                Err(_) => LoadedPreview::Error(
                    "无法读取文件内容；请检查网络连接或云盘授权状态后重试。".to_owned(),
                ),
            }
        }
        PreviewKind::QuickLookNative | PreviewKind::Binary => {
            let meta = if supports_header_metadata_probe(&entry.name) {
                client
                    .read_head_bytes(file_path, HEAD_META_MAX_BYTES, PREVIEW_TIMEOUT, cancel)
                    .map(|bytes| parse_media_metadata(&entry.name, &bytes))
                    .unwrap_or_default()
            } else {
                MediaMetadata::default()
            };
            LoadedPreview::NativeCard {
                meta,
                action_status: None,
            }
        }
    }
}

fn download_to_private_temp(
    client: &RcloneClient,
    file_path: &CloudPath,
    name: &str,
    cancel: &AtomicBool,
) -> Result<(PathBuf, PathBuf), String> {
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());
    let dir = std::env::temp_dir().join(format!("olyvo-preview-{}-{stamp}", std::process::id()));
    fs::create_dir_all(&dir).map_err(|_| "无法创建私密预览目录。".to_owned())?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        let _ = fs::set_permissions(&dir, fs::Permissions::from_mode(0o700));
    }
    let clean_name = name.replace(['/', '\\', '\0'], "_");
    let target = dir.join(clean_name);

    let mut child = client
        .start_download(file_path, &target)
        .map_err(|_| "无法启动 rclone 读取该文件。".to_owned())?;
    let deadline = Instant::now() + PREVIEW_TIMEOUT;
    loop {
        if cancel.load(Ordering::Relaxed) || Instant::now() >= deadline {
            let _ = child.kill();
            let _ = child.wait();
            let _ = fs::remove_dir_all(&dir);
            return Err("预览加载超时或已取消。".to_owned());
        }
        match child.try_wait() {
            Ok(Some(status)) if status.success() => break,
            Ok(Some(_)) | Err(_) => {
                let _ = fs::remove_dir_all(&dir);
                return Err("下载预览文件失败；请确认云端授权或网络正常。".to_owned());
            }
            Ok(None) => std::thread::sleep(Duration::from_millis(50)),
        }
    }
    let _ = olyvo_journal::ensure_private_file_mode(&target);
    Ok((dir, target))
}

fn download_and_quick_look(
    file_path: &CloudPath,
    entry: &CloudEntry,
    cancel: &AtomicBool,
) -> Result<(), String> {
    let client = make_rclone_client(file_path)?;
    let (_dir, local_path) = download_to_private_temp(&client, file_path, &entry.name, cancel)?;
    let dl_result = DownloadResult {
        name: entry.name.clone(),
        path: local_path,
        bytes: entry.bytes,
    };
    crate::services::download_service::open_quick_look(&dl_result)
        .map_err(|_| "文件已下载，但无法启动系统快速查看或默认应用。".to_owned())
}

pub(crate) fn text_truncation_notice(truncated: bool, line_count: usize) -> Option<String> {
    truncated.then(|| {
        format!(
            "文件较大，当前仅流式预览前 512 KB（共 {line_count} 行）；如需完整阅读请点击下方「下载并用默认应用打开」。"
        )
    })
}

impl Render for PreviewSheet {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = Palette::current(cx);
        let mono = cx.theme().mono_font_family.clone();
        let (icon, kind_label) = kind_icon_and_label(&self.entry);
        let size_text = self
            .entry
            .bytes
            .map(human_bytes)
            .unwrap_or_else(|| SharedString::from("大小未知"));
        let modified_text = self
            .entry
            .modified_at
            .as_deref()
            .map(format_modified)
            .unwrap_or_else(|| SharedString::from("—"));

        let header_card = h_flex()
            .w_full()
            .items_center()
            .justify_between()
            .gap_3()
            .p_3()
            .rounded(px(10.))
            .bg(p.elevated_bg)
            .border_1()
            .border_color(p.border)
            .child(
                h_flex()
                    .flex_1()
                    .min_w_0()
                    .items_center()
                    .gap_2p5()
                    .child(Icon::new(icon).small().text_color(p.accent_text))
                    .child(
                        v_flex()
                            .flex_1()
                            .min_w_0()
                            .gap_0p5()
                            .child(
                                div()
                                    .text_sm()
                                    .font_semibold()
                                    .truncate()
                                    .text_color(p.text)
                                    .child(self.entry.name.clone()),
                            )
                            .child(div().text_xs().text_color(p.text_muted).truncate().child(
                                format!("{kind_label} · {size_text} · 修改于 {modified_text}"),
                            )),
                    ),
            );

        let body: AnyElement =
            match &self.content {
                PreviewContent::Loading => v_flex()
                    .w_full()
                    .h(px(320.))
                    .items_center()
                    .justify_center()
                    .gap_2()
                    .child(Spinner::new().small())
                    .child(
                        div()
                            .text_xs()
                            .text_color(p.text_muted)
                            .child("正在加载云端预览内容…"),
                    )
                    .into_any_element(),
                PreviewContent::Image {
                    local_path, meta, ..
                } => {
                    let mut pills = h_flex().w_full().flex_wrap().gap_1p5();
                    if let Some(res) = meta.resolution_label() {
                        pills = pills.child(meta_badge(res, &p));
                    }
                    if let Some(cam) = meta.camera_label() {
                        pills = pills.child(meta_badge(cam, &p));
                    }
                    if let Some(dt) = &meta.taken_at {
                        pills = pills.child(meta_badge(format!("拍摄 {dt}"), &p));
                    }
                    if let Some(params) = meta.shooting_params_label() {
                        pills = pills.child(meta_badge(params, &p));
                    }
                    if let Some(gps) = &meta.gps_coords {
                        pills = pills.child(meta_badge(gps.clone(), &p));
                    }
                    v_flex()
                        .w_full()
                        .gap_2p5()
                        .child(
                            div()
                                .w_full()
                                .h(px(380.))
                                .rounded(px(10.))
                                .bg(p.sidebar_bg)
                                .border_1()
                                .border_color(p.border)
                                .flex()
                                .items_center()
                                .justify_center()
                                .overflow_hidden()
                                .p_2()
                                .child(
                                    img(local_path.clone())
                                        .w_full()
                                        .h_full()
                                        .object_fit(ObjectFit::Contain),
                                )
                                .with_animation(
                                    "preview-image-reveal",
                                    Animation::new(crate::motion::effective_duration_ms(
                                        crate::motion::MICRO_MS,
                                        crate::motion::effective_reduce_motion(
                                            crate::infra::settings::MotionPreference::System,
                                            cx.reduce_motion(),
                                        ),
                                    ))
                                    .with_easing(gpui_kit::ease_out_quint()),
                                    |el, d| el.opacity(d.clamp(0.0, 1.0)),
                                ),
                        )
                        .when(!meta.is_empty(), |col| col.child(pills))
                        .into_any_element()
                }
                PreviewContent::Text {
                    text,
                    truncated,
                    line_count,
                    saved_banner,
                } => {
                    let text_copy = text.clone();
                    let editable = !*truncated;
                    let mut col = v_flex().w_full().gap_2();
                    if let Some(banner) = saved_banner {
                        col = col.child(Alert::info("preview-text-status", banner.clone()));
                    }
                    if let Some(notice) = text_truncation_notice(*truncated, *line_count) {
                        col = col.child(Alert::info("preview-text-trunc", notice));
                    }
                    col.child(
                        div()
                            .id("preview-text-scroll")
                            .w_full()
                            .h(px(360.))
                            .overflow_y_scroll()
                            .p_3()
                            .rounded(px(10.))
                            .bg(p.sidebar_bg)
                            .border_1()
                            .border_color(p.border)
                            .font_family(mono.clone())
                            .text_xs()
                            .text_color(p.text)
                            .child(SharedString::from(text.clone())),
                    )
                    .child(
                        h_flex()
                            .justify_between()
                            .items_center()
                            .gap_2()
                            .child(
                                div()
                                    .text_xs()
                                    .font_features(tabular_figures())
                                    .text_color(p.text_subtle)
                                    .child(format!("共 {line_count} 行")),
                            )
                            .child(
                                h_flex()
                                    .items_center()
                                    .gap_2()
                                    .when(editable, |row| {
                                        row.child(
                                            Button::new("preview-edit-text")
                                                .primary()
                                                .small()
                                                .icon(IconName::File)
                                                .label("编辑并安全回写")
                                                .on_click(cx.listener(|this, _, window, cx| {
                                                    this.begin_text_edit(window, cx);
                                                })),
                                        )
                                    })
                                    .child(
                                        Button::new("preview-copy-text")
                                            .ghost()
                                            .small()
                                            .icon(IconName::Copy)
                                            .label(if self.copied_text {
                                                "已复制文本"
                                            } else {
                                                "复制文本内容"
                                            })
                                            .accessibility_label(if self.copied_text {
                                                "已复制文本"
                                            } else {
                                                "复制文本内容"
                                            })
                                            .on_click(cx.listener(move |this, _, _, cx| {
                                                cx.write_to_clipboard(ClipboardItem::new_string(
                                                    text_copy.clone(),
                                                ));
                                                this.copied_text = true;
                                                cx.notify();
                                            })),
                                    ),
                            ),
                    )
                    .into_any_element()
                }
                PreviewContent::Editing(session) => {
                    let backup_hint = format!(
                        "已写入 0600 编辑前备份：{}；回写前将校验云端文件是否被外部修改。",
                        session.backup.path.display()
                    );
                    let is_saving = matches!(session.phase, EditPhase::Saving);
                    let mut col = v_flex().w_full().gap_2p5();
                    match &session.phase {
                        EditPhase::Editing => {
                            col = col.child(Alert::info("preview-edit-backup-note", backup_hint));
                        }
                        EditPhase::Saving => {
                            col = col.child(
                                h_flex()
                                    .w_full()
                                    .p_2p5()
                                    .gap_2()
                                    .items_center()
                                    .rounded(px(8.))
                                    .bg(p.elevated_bg)
                                    .border_1()
                                    .border_color(p.border)
                                    .child(Spinner::new().small())
                                    .child(
                                        div()
                                            .text_xs()
                                            .text_color(p.text_muted)
                                            .child("正在校验云端基线并写回更新…"),
                                    ),
                            );
                        }
                        EditPhase::Conflict { reason, .. } => {
                            col =
                                col.child(
                                    v_flex()
                                        .w_full()
                                        .gap_2()
                                        .p_3()
                                        .rounded(px(10.))
                                        .bg(p.elevated_bg)
                                        .border_1()
                                        .border_color(p.border_strong)
                                        .child(
                                            Alert::warning("preview-edit-conflict", reason.clone())
                                                .title("检测到远端并发修改，已阻止覆盖"),
                                        )
                                        .child(
                                            h_flex()
                                                .w_full()
                                                .items_center()
                                                .gap_2()
                                                .child(div().flex_1().min_w_0().child(
                                                    Input::new(&session.save_as_input).small(),
                                                ))
                                                .child(
                                                    Button::new("preview-edit-save-as")
                                                        .primary()
                                                        .small()
                                                        .label("另存为新文件")
                                                        .on_click(cx.listener(|this, _, _, cx| {
                                                            this.save_edit(true, cx);
                                                        })),
                                                ),
                                        ),
                                );
                        }
                        EditPhase::SaveError(msg) => {
                            col = col.child(
                                Alert::error("preview-edit-err", msg.clone()).title("未能写回云端"),
                            );
                        }
                    }

                    col.child(
                        div()
                            .w_full()
                            .h(px(350.))
                            .rounded(px(10.))
                            .overflow_hidden()
                            .border_1()
                            .border_color(p.border)
                            .child(Editor::new(&session.editor).h(px(350.)).disabled(is_saving)),
                    )
                    .child(
                        h_flex()
                            .w_full()
                            .justify_between()
                            .items_center()
                            .child(
                                Button::new("preview-edit-discard")
                                    .ghost()
                                    .small()
                                    .disabled(is_saving)
                                    .label("退出编辑（保留本地备份）")
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        let text = match &this.content {
                                            PreviewContent::Editing(s) => {
                                                s.editor.read(cx).value().to_string()
                                            }
                                            _ => String::new(),
                                        };
                                        let lines = text.lines().count();
                                        this.content = PreviewContent::Text {
                                            text,
                                            truncated: false,
                                            line_count: lines,
                                            saved_banner: Some(
                                                "已退出编辑模式，未对云端文件执行写入。".to_owned(),
                                            ),
                                        };
                                        cx.notify();
                                    })),
                            )
                            .child(
                                Button::new("preview-edit-save")
                                    .primary()
                                    .small()
                                    .disabled(is_saving)
                                    .label(if is_saving {
                                        "正在回写…"
                                    } else {
                                        "校验并回写云端"
                                    })
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.save_edit(false, cx);
                                    })),
                            ),
                    )
                    .into_any_element()
                }
                PreviewContent::NativeCard {
                    meta,
                    action_status,
                    opening_ql,
                } => {
                    let mut details = v_flex().w_full().gap_1p5();
                    if let Some(res) = meta.resolution_label() {
                        details = details.child(meta_row("分辨率", res, &p));
                    }
                    if let Some(dur) = meta.duration_label() {
                        details = details.child(meta_row("时长", dur, &p));
                    }
                    if let Some(title) = &meta.audio_title {
                        details = details.child(meta_row("标题", title.clone(), &p));
                    }
                    if let Some(artist) = &meta.audio_artist {
                        details = details.child(meta_row("艺术家", artist.clone(), &p));
                    }
                    if let Some(album) = &meta.audio_album {
                        details = details.child(meta_row("专辑", album.clone(), &p));
                    }
                    v_flex()
                        .w_full()
                        .p_5()
                        .gap_3()
                        .items_center()
                        .rounded(px(10.))
                        .bg(p.sidebar_bg)
                        .border_1()
                        .border_color(p.border)
                        .child(Icon::new(icon).large().text_color(p.accent_text))
                        .child(div().text_sm().font_medium().text_color(p.text).child(
                            match self.kind {
                                PreviewKind::QuickLookNative => {
                                    "该格式支持调用 macOS 原生快速查看（PDF / 音视频 / Office）"
                                }
                                _ => "该二进制或归档文件无法直接文本预览",
                            },
                        ))
                        .when(!meta.is_empty(), |col| {
                            col.child(
                                v_flex()
                                    .w_full()
                                    .max_w(px(360.))
                                    .p_2p5()
                                    .rounded(px(8.))
                                    .bg(p.card_bg)
                                    .border_1()
                                    .border_color(p.border)
                                    .child(details),
                            )
                        })
                        .child(
                            Button::new("preview-quick-look-btn")
                                .primary()
                                .icon(IconName::Eye)
                                .disabled(*opening_ql)
                                .label(if *opening_ql {
                                    "正在打开快速查看…"
                                } else {
                                    "调用系统快速查看 (Quick Look)"
                                })
                                .accessibility_label(if *opening_ql {
                                    "正在打开快速查看…"
                                } else {
                                    "调用系统快速查看 (Quick Look)"
                                })
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.trigger_quick_look(cx);
                                })),
                        )
                        .when_some(action_status.as_ref(), |col, status| {
                            col.child(
                                div()
                                    .text_xs()
                                    .text_color(p.text_muted)
                                    .child(status.clone()),
                            )
                        })
                        .into_any_element()
                }
                PreviewContent::Error(msg) => v_flex()
                    .w_full()
                    .gap_2p5()
                    .child(Alert::error("preview-load-err", msg.clone()).title("无法加载预览"))
                    .child(
                        h_flex().justify_end().child(
                            Button::new("preview-retry-load")
                                .primary()
                                .small()
                                .icon(IconName::RefreshCw)
                                .label("重新加载预览")
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.reload_preview(cx);
                                })),
                        ),
                    )
                    .into_any_element(),
            };

        v_flex().w_full().gap_3().child(header_card).child(body)
    }
}

struct PreviewSheetFooter {
    state: Entity<PreviewSheet>,
    _sub: Subscription,
}

impl PreviewSheetFooter {
    fn new(state: Entity<PreviewSheet>, cx: &mut Context<Self>) -> Self {
        let _sub = cx.observe(&state, |_, _, cx| cx.notify());
        Self { state, _sub }
    }
}

impl Render for PreviewSheetFooter {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let sheet = self.state.read(cx);
        let parent = sheet.parent.clone();
        let entry = sheet.entry.clone();
        let on_download = sheet.on_download.clone();
        let download_state = self.state.clone();
        let close_state = self.state.clone();

        h_flex()
            .w_full()
            .justify_between()
            .items_center()
            .child(
                Button::new("preview-download-open")
                    .ghost()
                    .small()
                    .icon(IconName::ExternalLink)
                    .label("下载并用默认应用打开")
                    .on_click(move |_, window, cx| {
                        download_state.update(cx, |sheet, _| sheet.content.release());
                        window.close_dialog(cx);
                        on_download(parent.clone(), entry.clone(), window, cx);
                    }),
            )
            .child(
                Button::new("preview-close")
                    .primary()
                    .small()
                    .label("关闭")
                    .on_click(move |_, window, cx| {
                        close_state.update(cx, |sheet, _| {
                            sheet.content.release();
                            sheet.copied_text = false;
                        });
                        window.close_dialog(cx);
                    }),
            )
    }
}

fn meta_badge(text: String, p: &Palette) -> Div {
    div()
        .px_2()
        .py_0p5()
        .rounded(px(6.))
        .bg(p.elevated_bg)
        .border_1()
        .border_color(p.border)
        .text_xs()
        .font_features(tabular_figures())
        .text_color(p.text_muted)
        .child(text)
}

fn meta_row(label: &'static str, value: String, p: &Palette) -> Div {
    h_flex()
        .w_full()
        .justify_between()
        .gap_2()
        .text_xs()
        .child(div().text_color(p.text_subtle).child(label))
        .child(
            div()
                .font_features(tabular_figures())
                .text_color(p.text)
                .truncate()
                .child(value),
        )
}

pub(crate) fn open_preview_sheet(
    parent: CloudPath,
    entry: CloudEntry,
    thumbnails: Entity<ThumbnailStore>,
    on_download: PreviewDownloadHandler,
    on_written: Option<PreviewWrittenHandler>,
    window: &mut Window,
    cx: &mut App,
) {
    let sheet =
        cx.new(|cx| PreviewSheet::start(parent, entry, thumbnails, on_download, on_written, cx));
    let footer = cx.new(|cx| PreviewSheetFooter::new(sheet.clone(), cx));
    window.open_dialog(cx, move |dialog, _window, _cx| {
        dialog
            .title("文件预览")
            .w(px(740.))
            .child(sheet.clone())
            .footer(footer.clone())
    });
}

#[cfg(test)]
mod tests {
    use super::{
        PreviewContent, default_conflict_save_as_name, editor_language_for_name,
        text_truncation_notice,
    };

    #[test]
    fn text_truncation_notice_only_appears_when_truncated() {
        assert_eq!(text_truncation_notice(false, 42), None);
        let msg = text_truncation_notice(true, 1200).expect("notice when truncated");
        assert!(msg.contains("512 KB"));
        assert!(msg.contains("1200 行"));
    }

    #[test]
    fn closing_releases_image_temp_dir_and_text_buffer() {
        let dir =
            std::env::temp_dir().join(format!("olyvo-preview-release-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("temp dir");
        let local_path = dir.join("preview.png");
        std::fs::write(&local_path, b"image").expect("temp image");
        let mut image = PreviewContent::Image {
            local_path,
            owned_temp_dir: Some(dir.clone()),
            meta: Default::default(),
        };
        image.release();
        assert!(!dir.exists(), "private preview directory must be removed");
        assert!(matches!(image, PreviewContent::Loading));

        let mut text = PreviewContent::Text {
            text: "x".repeat(512 * 1024),
            truncated: false,
            line_count: 1,
            saved_banner: None,
        };
        text.release();
        assert!(matches!(text, PreviewContent::Loading));
    }

    #[test]
    fn editor_helpers_map_extensions_and_conflict_names() {
        assert_eq!(editor_language_for_name("main.rs"), Some("rust"));
        assert_eq!(editor_language_for_name("README.MD"), Some("markdown"));
        assert_eq!(editor_language_for_name("notes.txt"), None);
        assert_eq!(default_conflict_save_as_name("todo.md"), "todo.edited.md");
        assert_eq!(default_conflict_save_as_name("Makefile"), "Makefile.edited");
    }
}
