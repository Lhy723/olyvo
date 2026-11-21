//! Formatting helpers for file sizes, timestamps, and entry kinds.

use gpui_kit::SharedString;
use gpui_kit::assets::IconName;
use olyvo_domain::CloudEntry;

pub(crate) fn human_bytes(bytes: u64) -> SharedString {
    const UNITS: [&str; 4] = ["KB", "MB", "GB", "TB"];
    if bytes < 1024 {
        return SharedString::from(format!("{bytes} B"));
    }
    let mut value = bytes as f64 / 1024.;
    let mut unit = 0;
    while value >= 1024. && unit + 1 < UNITS.len() {
        value /= 1024.;
        unit += 1;
    }
    SharedString::from(format!("{value:.1} {}", UNITS[unit]))
}

/// `2026-11-09T15:52:48.388554290+08:00` -> `2026-11-09 15:52`
#[allow(dead_code)]
pub(crate) fn format_modified(raw: &str) -> SharedString {
    match raw.split_once('T') {
        Some((date, rest)) => {
            let time = rest.get(..5).unwrap_or(rest);
            SharedString::from(format!("{date} {time}"))
        }
        None => SharedString::from(raw.to_owned()),
    }
}

/// `2026-11-09T15:52:48.388554290+08:00` -> `11-09 15:52` for compact table cells.
pub(crate) fn format_modified_short(raw: &str) -> SharedString {
    match raw.split_once('T') {
        Some((date, rest)) => {
            let day = date.get(5..).unwrap_or(date);
            let time = rest.get(..5).unwrap_or(rest);
            SharedString::from(format!("{day} {time}"))
        }
        None => SharedString::from(raw.to_owned()),
    }
}

pub(crate) fn kind_icon_and_label(entry: &CloudEntry) -> (IconName, &'static str) {
    if entry.is_dir {
        return (IconName::Folder, "文件夹");
    }
    let ext = entry
        .name
        .rsplit_once('.')
        .map(|(_, ext)| ext.to_ascii_lowercase())
        .unwrap_or_default();
    match ext.as_str() {
        "pdf" => (IconName::File, "PDF 文档"),
        "md" | "txt" | "rtf" | "doc" | "docx" => (IconName::File, "文本文档"),
        "xls" | "xlsx" | "csv" | "tsv" => (IconName::File, "表格文档"),
        "ppt" | "pptx" | "key" => (IconName::File, "演示文稿"),
        "png" | "jpg" | "jpeg" | "gif" | "webp" | "svg" | "heic" | "bmp" => {
            (IconName::FileImage, "图片")
        }
        "mp4" | "mov" | "mkv" | "webm" | "avi" => (IconName::FileVideoCamera, "视频"),
        "mp3" | "wav" | "flac" | "m4a" | "aac" | "ogg" => (IconName::FileMusic, "音频"),
        "zip" | "tar" | "gz" | "tgz" | "7z" | "rar" | "xz" => (IconName::File, "压缩包"),
        "rs" | "py" | "js" | "ts" | "tsx" | "go" | "c" | "cpp" | "h" | "json" | "toml" | "yaml"
        | "yml" | "sh" => (IconName::File, "代码文件"),
        _ => (IconName::File, "文件"),
    }
}

pub(crate) fn is_thumbnail_image_name(name: &str) -> bool {
    let ext = name
        .rsplit_once('.')
        .map(|(_, ext)| ext.to_ascii_lowercase())
        .unwrap_or_default();
    matches!(
        ext.as_str(),
        "png" | "jpg" | "jpeg" | "webp" | "gif" | "bmp" | "tiff" | "tif"
    )
}
