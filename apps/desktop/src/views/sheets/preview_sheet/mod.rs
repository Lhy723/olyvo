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
use crate::theme::palette::Palette;
use crate::views::components::FingerprintView;
use crate::views::format::{format_modified, human_bytes, kind_icon_and_label};
use crate::views::sheets::preview_helpers::{
    next_rotation, step_index, structured_kind, zoom_step,
};
use crate::views::sheets::preview_sheet::find::TextFindState;
use gpui_kit::assets::IconName;
use gpui_kit::component::{
    ActiveTheme as _, Icon, Sizable as _, StyledExt as _, WindowExt as _,
    alert::Alert,
    button::{Button, ButtonVariants as _},
    h_flex,
    input::{EditorState, InputEvent, InputState},
    spinner::Spinner,
    v_flex,
};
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

mod find;
mod image_view;
mod markdown;
mod text_view;

const TEXT_PREVIEW_MAX_BYTES: usize = 512 * 1024;
const IMAGE_PREVIEW_MAX_BYTES: u64 = 50 * 1024 * 1024;
const HEAD_META_MAX_BYTES: usize = 64 * 1024;
const PREVIEW_TIMEOUT: Duration = Duration::from_secs(60);

pub(crate) type PreviewDownloadHandler = Rc<dyn Fn(CloudPath, CloudEntry, &mut Window, &mut App)>;
pub(crate) type PreviewWrittenHandler = Rc<dyn Fn(CloudPath, CloudEntry, &mut App)>;
pub(crate) type PreviewNoticeHandler = Rc<dyn Fn(&str, &mut Window, &mut App)>;

pub(crate) struct PreviewCallbacks {
    pub on_download: PreviewDownloadHandler,
    pub on_written: Option<PreviewWrittenHandler>,
    pub on_notice: PreviewNoticeHandler,
}

#[derive(Debug, Clone)]
pub(super) enum EditPhase {
    Editing,
    Saving,
    Conflict {
        reason: String,
        remote_entry: Option<CloudEntry>,
    },
    SaveError(String),
}

pub(super) struct EditSession {
    pub(super) editor: Entity<EditorState>,
    pub(super) save_as_input: Entity<InputState>,
    pub(super) backup: EditBackup,
    pub(super) baseline: EditBaseline,
    pub(super) phase: EditPhase,
    pub(super) keep_backup_on_drop: bool,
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

pub(super) enum PreviewContent {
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

pub(crate) struct PreviewSheet {
    pub(super) parent: CloudPath,
    pub(super) entry: CloudEntry,
    pub(super) kind: PreviewKind,
    pub(super) content: PreviewContent,
    cancel: Arc<AtomicBool>,
    pub(super) copied_text: bool,
    load_generation: u64,
    pub(super) siblings: Vec<CloudEntry>,
    pub(super) sibling_index: Option<usize>,
    pub(super) image_source: Option<PathBuf>,
    pub(super) image_zoom: f32,
    pub(super) image_actual: bool,
    pub(super) image_rotation: u32,
    pub(super) image_notice: Option<String>,
    pub(super) text_structured: bool,
    pub(super) word_wrap: bool,
    pub(super) find_open: bool,
    pub(super) find: TextFindState,
    pub(super) find_input: Entity<InputState>,
    pub(super) text_scroll: ScrollHandle,
    pub(super) text_layout: Option<Rc<text_view::TextLayout>>,
    pub(super) image_focus: FocusHandle,
    on_download: PreviewDownloadHandler,
    on_written: Option<PreviewWrittenHandler>,
    on_notice: PreviewNoticeHandler,
    fingerprint: Entity<FingerprintView>,
    _subscriptions: Vec<Subscription>,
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
    pub(crate) fn release_for_reclaim(&mut self, cx: &mut Context<Self>) {
        self.cancel.store(true, Ordering::Relaxed);
        self.load_generation = self.load_generation.wrapping_add(1);
        self.content.release();
        self.siblings.clear();
        self.sibling_index = None;
        self.image_source = None;
        self.image_notice = None;
        self.find_open = false;
        self.find.clear();
        self.text_layout = None;
        cx.notify();
    }

    pub(super) fn start(
        parent: CloudPath,
        entry: CloudEntry,
        thumbnails: Entity<ThumbnailStore>,
        callbacks: PreviewCallbacks,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let kind = classify_preview_kind(&entry.name);
        let cancel = Arc::new(AtomicBool::new(false));
        let image_focus = cx.focus_handle();
        let find_input =
            cx.new(|cx| InputState::new(window, cx).placeholder("查找文本（中英文不区分大小写）"));
        let find_subscription = cx.subscribe_in(
            &find_input,
            window,
            |this, input, event: &InputEvent, _window, cx| match event {
                InputEvent::Change => {
                    let query = input.read(cx).value().to_string();
                    this.update_find(&query, cx);
                }
                InputEvent::PressEnter { shift, .. } => {
                    this.step_find(!shift, cx);
                }
                InputEvent::Focus | InputEvent::Blur => {}
            },
        );
        let fingerprint_path = parent.join(&entry.name).ok();
        let fingerprint =
            cx.new(|cx| FingerprintView::new(fingerprint_path, callbacks.on_notice.clone(), cx));
        let mut sheet = Self {
            parent: parent.clone(),
            entry: entry.clone(),
            kind,
            content: PreviewContent::Loading,
            cancel: Arc::clone(&cancel),
            copied_text: false,
            load_generation: 0,
            siblings: Vec::new(),
            sibling_index: None,
            image_source: None,
            image_zoom: 1.0,
            image_actual: false,
            image_rotation: 0,
            image_notice: None,
            text_structured: false,
            word_wrap: false,
            find_open: false,
            find: TextFindState::default(),
            find_input,
            text_scroll: ScrollHandle::default(),
            text_layout: None,
            image_focus,
            on_download: callbacks.on_download,
            on_written: callbacks.on_written,
            on_notice: callbacks.on_notice,
            fingerprint,
            _subscriptions: vec![find_subscription],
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
            let generation = sheet.load_generation;
            let work = cx.background_spawn(async move {
                let bytes = read_file_prefix(&local_path, HEAD_META_MAX_BYTES).unwrap_or_default();
                let meta = parse_media_metadata(&entry_name, &bytes);
                (local_path, meta)
            });
            cx.spawn(async move |this, cx| {
                let (local_path, meta) = work.await;
                let _ = this.update(cx, |s, cx| {
                    if s.load_generation != generation {
                        return;
                    }
                    s.image_source = Some(local_path.clone());
                    s.content = PreviewContent::Image {
                        local_path,
                        owned_temp_dir: None,
                        meta,
                    };
                    cx.notify();
                });
            })
            .detach();
            sheet.spawn_sibling_lookup(cx);
            return sheet;
        }

        sheet.spawn_load(file_path, entry, kind, cancel, cx);
        sheet
    }

    pub(super) fn spawn_load(
        &mut self,
        file_path: CloudPath,
        entry: CloudEntry,
        kind: PreviewKind,
        cancel: Arc<AtomicBool>,
        cx: &mut Context<Self>,
    ) {
        self.load_generation = self.load_generation.wrapping_add(1);
        let generation = self.load_generation;
        let work =
            cx.background_spawn(
                async move { load_preview_content(&file_path, &entry, kind, &cancel) },
            );
        cx.spawn(async move |this, cx| {
            let loaded = work.await;
            let _ = this.update(cx, |s, cx| {
                if s.load_generation != generation {
                    return;
                }
                match loaded {
                    LoadedPreview::Image {
                        local_path,
                        owned_temp_dir,
                        meta,
                    } => {
                        s.image_source = Some(local_path.clone());
                        s.content = PreviewContent::Image {
                            local_path,
                            owned_temp_dir,
                            meta,
                        };
                    }
                    other => s.content = other.into(),
                }
                cx.notify();
            });
        })
        .detach();
        if kind == PreviewKind::Image {
            self.spawn_sibling_lookup(cx);
        }
    }

    pub(super) fn spawn_sibling_lookup(&mut self, cx: &mut Context<Self>) {
        let parent = self.parent.clone();
        let current_name = self.entry.name.clone();
        let view_entity = cx.entity().downgrade();
        let work = cx.background_spawn(async move {
            crate::infra::rclone_backend::list_location(&parent).unwrap_or_default()
        });
        cx.spawn(async move |_this, cx| {
            let entries = work.await;
            cx.update(|cx| {
                let Some(view) = view_entity.upgrade() else {
                    return;
                };
                view.update(cx, |sheet, cx| {
                    sheet.siblings = entries
                        .into_iter()
                        .filter(|entry| classify_preview_kind(&entry.name) == PreviewKind::Image)
                        .collect();
                    sheet.sibling_index = sheet
                        .siblings
                        .iter()
                        .position(|entry| entry.name == current_name);
                    cx.notify();
                });
            });
        })
        .detach();
    }

    pub(super) fn step_sibling(&mut self, delta: i32, cx: &mut Context<Self>) {
        let Some(index) = step_index(self.siblings.len(), self.sibling_index, delta) else {
            return;
        };
        let Some(entry) = self.siblings.get(index).cloned() else {
            return;
        };
        self.entry = entry;
        self.sibling_index = Some(index);
        self.image_notice = None;
        self.reload_preview(cx);
    }

    pub(super) fn reload_preview(&mut self, cx: &mut Context<Self>) {
        let Ok(file_path) = self.parent.join(&self.entry.name) else {
            return;
        };
        self.cancel.store(true, Ordering::Relaxed);
        self.cancel = Arc::new(AtomicBool::new(false));
        self.content.release();
        self.content = PreviewContent::Loading;
        self.image_source = None;
        self.image_zoom = 1.0;
        self.image_actual = false;
        self.image_rotation = 0;
        self.image_notice = None;
        self.text_structured = false;
        self.copied_text = false;
        self.find_open = false;
        self.find.clear();
        self.text_layout = None;
        cx.notify();
        self.spawn_load(
            file_path,
            self.entry.clone(),
            self.kind,
            Arc::clone(&self.cancel),
            cx,
        );
    }

    pub(super) fn adjust_image_zoom(&mut self, delta: f32, cx: &mut Context<Self>) {
        let has_dimensions = matches!(
            &self.content,
            PreviewContent::Image { meta, .. } if meta.dimensions.is_some()
        );
        if !has_dimensions {
            self.image_notice = Some("无法证明图片原始尺寸，当前保持适应窗口。".to_owned());
            cx.notify();
            return;
        }
        self.image_actual = true;
        self.image_zoom = zoom_step(self.image_zoom, delta);
        self.image_notice = None;
        cx.notify();
    }

    pub(super) fn reset_image_zoom(&mut self, cx: &mut Context<Self>) {
        self.image_actual = false;
        self.image_zoom = 1.0;
        self.image_notice = None;
        cx.notify();
    }

    pub(super) fn toggle_image_actual(&mut self, cx: &mut Context<Self>) {
        let has_dimensions = matches!(
            &self.content,
            PreviewContent::Image { meta, .. } if meta.dimensions.is_some()
        );
        if !has_dimensions {
            self.image_notice = Some("无法证明图片原始尺寸，不能切换到 1:1。".to_owned());
            cx.notify();
            return;
        }
        self.image_actual = !self.image_actual;
        self.image_zoom = 1.0;
        self.image_notice = None;
        cx.notify();
    }

    pub(super) fn rotate_image(&mut self, delta: i32, cx: &mut Context<Self>) {
        let Some(source) = self.image_source.clone() else {
            return;
        };
        let rotation = next_rotation(self.image_rotation, delta);
        let meta = match &self.content {
            PreviewContent::Image { meta, .. } => meta.clone(),
            _ => return,
        };
        let work = cx.background_spawn(async move {
            if rotation == 0 {
                Ok((source, None))
            } else {
                image_view::rotate_private_copy(&source, rotation)
                    .map(|(dir, path)| (path, Some(dir)))
            }
        });
        cx.spawn(async move |this, cx| {
            let result = work.await;
            let _ = this.update(cx, |sheet, cx| {
                let Ok((local_path, owned_temp_dir)) = result else {
                    sheet.image_notice = Some("图片旋转失败，云端文件未修改。".to_owned());
                    cx.notify();
                    return;
                };
                sheet.content.release();
                sheet.image_rotation = rotation;
                sheet.content = PreviewContent::Image {
                    local_path,
                    owned_temp_dir,
                    meta,
                };
                sheet.image_notice = None;
                cx.notify();
            });
        })
        .detach();
    }

    pub(super) fn toggle_structured_text(&mut self, cx: &mut Context<Self>) {
        if structured_kind(&self.entry.name).is_some() {
            self.text_structured = !self.text_structured;
            cx.notify();
        }
    }

    pub(super) fn open_find(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !matches!(self.content, PreviewContent::Text { .. }) {
            return;
        }
        self.text_structured = false;
        self.find_open = true;
        if let PreviewContent::Text { text, .. } = &self.content {
            let query = self.find_input.read(cx).value().to_string();
            self.find.update(text, &query);
        }
        let handle = self.find_input.read(cx).focus_handle(cx);
        handle.focus(window, cx);
        cx.notify();
    }

    pub(super) fn close_find(&mut self, cx: &mut Context<Self>) {
        self.find_open = false;
        self.find.clear();
        self.text_layout = None;
        cx.notify();
    }

    pub(super) fn update_find(&mut self, query: &str, cx: &mut Context<Self>) {
        if let PreviewContent::Text { text, .. } = &self.content {
            self.find.update(text, query);
        } else {
            self.find.clear();
        }
        cx.notify();
    }

    pub(super) fn step_find(&mut self, forward: bool, cx: &mut Context<Self>) {
        let Some(found) = self.find.step(forward) else {
            cx.notify();
            return;
        };
        let line = self
            .text_layout
            .as_ref()
            .map_or(0, |layout| layout.line_for_offset(found.start));
        self.text_scroll
            .set_offset(point(px(0.), px(-(line as f32 * 18.0))));
        cx.notify();
    }

    pub(super) fn toggle_word_wrap(&mut self, cx: &mut Context<Self>) {
        self.word_wrap = !self.word_wrap;
        self.text_layout = None;
        cx.notify();
    }

    pub(super) fn copy_all_text(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let text = match &self.content {
            PreviewContent::Text { text, .. } => text.clone(),
            PreviewContent::Editing(session) => session.editor.read(cx).value().to_string(),
            _ => return,
        };
        cx.write_to_clipboard(ClipboardItem::new_string(text));
        self.copied_text = true;
        (self.on_notice)("已复制全部文本", window, cx);
        cx.notify();
    }

    pub(super) fn trigger_quick_look(&mut self, cx: &mut Context<Self>) {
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

    pub(super) fn begin_text_edit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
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
                self.text_layout = None;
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

    pub(super) fn save_edit(&mut self, save_as_alt: bool, cx: &mut Context<Self>) {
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
                        sheet.text_layout = None;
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

impl Render for PreviewSheet {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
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

        let body: AnyElement = match &self.content {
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
            } => image_view::render_image_view(self, local_path.clone(), meta, &p, window, cx)
                .into_any_element(),
            PreviewContent::Text { .. } => text_view::render_text_view(self, &p, &mono, cx),
            PreviewContent::Editing(_) => text_view::render_editing_view(self, &p, cx),
            PreviewContent::NativeCard {
                meta,
                action_status,
                opening_ql,
            } => text_view::render_native_card(self, meta, action_status, opening_ql, icon, &p, cx)
                .into_any_element(),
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

        v_flex()
            .id("preview-sheet-root")
            .w_full()
            .gap_3()
            .on_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| {
                if event.keystroke.key == "escape" {
                    match find::preview_escape_action(this.find_open) {
                        find::PreviewEscapeAction::CloseFind => this.close_find(cx),
                        find::PreviewEscapeAction::CloseSheet => window.close_dialog(cx),
                    }
                    cx.stop_propagation();
                } else if event.keystroke.modifiers.secondary(cx) && event.keystroke.key == "f" {
                    this.open_find(window, cx);
                    cx.stop_propagation();
                }
            }))
            .child(header_card)
            .child(self.fingerprint.clone())
            .child(body)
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

pub(crate) fn open_preview_sheet(
    parent: CloudPath,
    entry: CloudEntry,
    thumbnails: Entity<ThumbnailStore>,
    callbacks: PreviewCallbacks,
    window: &mut Window,
    cx: &mut App,
) {
    let sheet = cx.new(|cx| PreviewSheet::start(parent, entry, thumbnails, callbacks, window, cx));
    crate::infra::memory_reclaim::register_preview(sheet.downgrade());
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
mod tests;
