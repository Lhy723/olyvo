//! Formatting helpers for file sizes, timestamps, and entry kinds.

use crate::models::activity_model::ActivityItem;
use crate::services::transfer_service::TaskProgress;
use crate::theme::Palette;
use gpui_kit::SharedString;
use gpui_kit::assets::IconName;
use olyvo_domain::{CloudEntry, format_bytes_human, format_unix_utc_minute};

pub(crate) fn human_bytes(bytes: u64) -> SharedString {
    SharedString::from(format_bytes_human(bytes))
}

/// Honest aggregate for two or more selected rows. Unknown file sizes are
/// counted separately and directories are never converted into zero bytes.
pub(crate) fn selection_summary_label(entries: &[CloudEntry]) -> SharedString {
    let mut files = 0;
    let mut folders = 0;
    let mut known_bytes = 0_u64;
    let mut unknown_files = 0;
    for entry in entries {
        if entry.is_dir {
            folders += 1;
        } else {
            files += 1;
            match entry.bytes {
                Some(bytes) => known_bytes = known_bytes.saturating_add(bytes),
                None => unknown_files += 1,
            }
        }
    }
    let mut size = format!("已知大小 {}", human_bytes(known_bytes));
    if unknown_files > 0 {
        size.push_str(&format!(" · {unknown_files} 个文件大小未知"));
    }
    if folders > 0 {
        size.push_str(" · 含文件夹");
    }
    SharedString::from(format!(
        "已选 {} 项 · 文件 {files} / 文件夹 {folders} · {size}",
        entries.len()
    ))
}

/// Desktop `SharedString` outlet for the search/recent UTC minute label.
pub(crate) fn format_epoch_utc(seconds: i64) -> SharedString {
    SharedString::from(format_unix_utc_minute(seconds))
}

/// `4.2 MB/s`, or `计算中` while the copy child has not measured a rate.
///
/// A `0` rate is "not measured yet", never "0 B/s" and never a number derived
/// from elapsed time.
pub(crate) fn transfer_speed_label(speed_bps: u64) -> SharedString {
    if speed_bps == 0 {
        return SharedString::from("计算中");
    }
    SharedString::from(format!("{}/s", human_bytes(speed_bps)))
}

/// `剩余约 9s` / `剩余约 1m 20s`, or `None` when rclone reported no ETA.
pub(crate) fn transfer_eta_label(eta_secs: Option<u64>) -> Option<SharedString> {
    let seconds = eta_secs?;
    Some(SharedString::from(if seconds < 60 {
        format!("剩余约 {seconds}s")
    } else {
        format!("剩余约 {}m {}s", seconds / 60, seconds % 60)
    }))
}

/// `12.4 MB / 50.2 MB` for a live copy.
///
/// A child that reported no total shows the transferred bytes alone: a `0 B`
/// denominator would read as a position that does not exist.
pub(crate) fn transfer_bytes_label(progress: &TaskProgress) -> SharedString {
    if progress.bytes_total == 0 {
        return human_bytes(progress.bytes_done);
    }
    SharedString::from(format!(
        "{} / {}",
        human_bytes(progress.bytes_done),
        human_bytes(progress.bytes_total)
    ))
}

/// Honest live-speed label for one unified activity row.
///
/// - `Some(0)` is a measured stall -> `"0 B/s"`, distinct from "not measured".
/// - `Some(n)` -> `"4.2 MB/s"`.
/// - `None` while the item is running -> `"计算中"`.
/// - `None` once terminal/idle -> `None` (no live rate to show).
pub(crate) fn activity_speed_label(item: &ActivityItem) -> Option<SharedString> {
    match item.speed_bps {
        Some(0) => Some(SharedString::from("0 B/s")),
        Some(rate) => Some(transfer_speed_label(rate)),
        None if item.running => Some(SharedString::from("计算中")),
        None => None,
    }
}

/// `12.4 MB / 50.2 MB` for one unified activity row, or the single known side.
///
/// A missing total never becomes a denominator and an unknown transferred
/// amount is omitted instead of being reported as zero bytes.
pub(crate) fn activity_bytes_label(item: &ActivityItem) -> Option<SharedString> {
    let done = item.bytes_done?;
    match item.bytes_total.filter(|total| *total > 0) {
        Some(total) => Some(SharedString::from(format!(
            "{} / {}",
            human_bytes(done),
            human_bytes(total)
        ))),
        None => Some(human_bytes(done)),
    }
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

pub(crate) fn file_kind_color(kind: &str, palette: &Palette) -> gpui_kit::Hsla {
    match kind {
        "图片" => palette.file_image,
        "视频" => palette.file_video,
        "音频" => palette.file_audio,
        "PDF 文档" | "文本文档" | "表格文档" | "演示文稿" => palette.file_document,
        "代码文件" => palette.file_code,
        "压缩包" => palette.file_archive,
        _ => palette.text_muted,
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

#[cfg(test)]
mod tests {
    use super::*;

    fn progress(bytes_done: u64, bytes_total: u64, speed: u64, eta: Option<u64>) -> TaskProgress {
        TaskProgress {
            bytes_done,
            bytes_total,
            speed_bps: speed,
            eta_secs: eta,
            progress_fraction: (bytes_total > 0)
                .then(|| (bytes_done as f64 / bytes_total as f64).min(0.99)),
        }
    }

    #[test]
    fn selection_summary_never_treats_unknown_sizes_or_folders_as_zero() {
        let entries = [
            CloudEntry {
                name: "a".into(),
                is_dir: false,
                bytes: Some(1_000),
                mime_type: None,
                modified_at: None,
            },
            CloudEntry {
                name: "b".into(),
                is_dir: false,
                bytes: None,
                mime_type: None,
                modified_at: None,
            },
            CloudEntry {
                name: "dir".into(),
                is_dir: true,
                bytes: None,
                mime_type: None,
                modified_at: None,
            },
        ];
        let label = selection_summary_label(&entries).to_string();
        assert!(label.contains("已选 3 项"));
        assert!(label.contains("文件 2 / 文件夹 1"));
        assert!(label.contains("1 个文件大小未知"));
        assert!(label.contains("含文件夹"));
    }

    #[test]
    fn a_zero_rate_is_reported_as_still_measuring() {
        assert_eq!(transfer_speed_label(0).to_string(), "计算中");
        assert_eq!(transfer_speed_label(4_404_019).to_string(), "4.2 MB/s");
    }

    #[test]
    fn eta_is_omitted_rather_than_invented() {
        assert!(transfer_eta_label(None).is_none());
        assert_eq!(
            transfer_eta_label(Some(9)).unwrap().to_string(),
            "剩余约 9s"
        );
        assert!(
            transfer_eta_label(Some(90))
                .unwrap()
                .to_string()
                .contains("1m")
        );
    }

    #[test]
    fn an_unknown_total_never_shows_a_fraction() {
        let unknown = progress(2_000_000, 0, 1_000_000, None);
        assert!(unknown.progress_fraction.is_none());
        let known = progress(2_000_000, 4_000_000, 1_000_000, Some(2));
        assert_eq!(known.progress_fraction, Some(0.5));
        // The child can report bytes == total while it is still writing; the
        // fraction must not claim completion before verification.
        let full = progress(4_000_000, 4_000_000, 1_000_000, Some(0));
        assert_eq!(full.progress_fraction, Some(0.99));
    }

    fn activity_item(
        running: bool,
        speed_bps: Option<u64>,
        bytes_done: Option<u64>,
        bytes_total: Option<u64>,
    ) -> ActivityItem {
        use crate::models::activity_model::{ActivityKey, ActivityKind, ActivityState};
        ActivityItem {
            key: ActivityKey::new(ActivityKind::Transfer, 1),
            kind: ActivityKind::Transfer,
            state: if running {
                ActivityState::Running
            } else {
                ActivityState::Completed
            },
            source: "drive:a.txt".to_owned(),
            destination: "backup:a.txt".to_owned(),
            title: "a.txt".to_owned(),
            percent: None,
            bytes_done,
            bytes_total,
            speed_bps,
            eta_secs: None,
            bandwidth_label: None,
            elapsed_secs: 1,
            cancelling: false,
            running,
            can_cancel: running,
            can_retry: false,
            started_at: std::time::Instant::now(),
        }
    }

    #[test]
    fn activity_speed_distinguishes_unmeasured_stall_and_measured_rate() {
        let unmeasured = activity_item(true, None, None, None);
        assert_eq!(
            activity_speed_label(&unmeasured).unwrap().as_ref(),
            "计算中"
        );

        let stall = activity_item(true, Some(0), None, None);
        assert_eq!(activity_speed_label(&stall).unwrap().as_ref(), "0 B/s");

        let measured = activity_item(true, Some(4_404_019), None, None);
        assert_eq!(
            activity_speed_label(&measured).unwrap().as_ref(),
            "4.2 MB/s"
        );

        let terminal = activity_item(false, None, Some(10), Some(10));
        assert!(activity_speed_label(&terminal).is_none());
    }

    #[test]
    fn activity_bytes_label_only_shows_present_sides() {
        let both = activity_item(true, Some(1), Some(1_024), Some(2_048));
        assert_eq!(
            activity_bytes_label(&both).unwrap().as_ref(),
            "1.0 KB / 2.0 KB"
        );

        let done_only = activity_item(true, Some(1), Some(512), None);
        assert_eq!(activity_bytes_label(&done_only).unwrap().as_ref(), "512 B");

        let zero_total = activity_item(true, Some(1), Some(512), Some(0));
        assert_eq!(activity_bytes_label(&zero_total).unwrap().as_ref(), "512 B");

        let unknown = activity_item(true, Some(1), None, Some(1_024));
        assert!(activity_bytes_label(&unknown).is_none());
    }
}
