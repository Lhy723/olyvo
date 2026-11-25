//! File list view regression tests.

// Explicit imports only: `use super::*` would import GPUI's `test` macro
// and shadow `#[test]`.

// Explicit imports only: avoid shadowing `#[test]` with GPUI's macro.
use super::{HOVER_DWELL_MS, SPINNER_DELAY_MS, build_row_display_data, find_type_ahead_match};
use crate::infra::settings::RowDensity;
use gpui_kit::assets::IconName;
use olyvo_domain::CloudEntry;

#[test]
fn row_display_data_precomputes_dir_placeholder_and_file_size() {
    let dir = CloudEntry {
        name: "原型稿".to_owned(),
        is_dir: true,
        bytes: Some(4096),
        mime_type: None,
        modified_at: Some("2026-11-20T14:20:00Z".to_owned()),
    };
    let dir_row = build_row_display_data(&dir);
    assert!(dir_row.is_dir);
    assert_eq!(dir_row.name.as_ref(), "原型稿");
    assert_eq!(dir_row.size_label.as_ref(), "—");
    assert_eq!(dir_row.modified_label.as_ref(), "11-20 14:20");
    assert_eq!(dir_row.kind_icon, IconName::Folder);
    assert_eq!(dir_row.kind_label, "文件夹");

    let file = CloudEntry {
        name: "路线图.pdf".to_owned(),
        is_dir: false,
        bytes: Some(15_518_925),
        mime_type: Some("application/pdf".to_owned()),
        modified_at: Some("2026-11-19T09:05:12+08:00".to_owned()),
    };
    let file_row = build_row_display_data(&file);
    assert!(!file_row.is_dir);
    assert_eq!(file_row.name.as_ref(), "路线图.pdf");
    assert_eq!(file_row.size_label.as_ref(), "14.8 MB");
    assert_eq!(file_row.modified_label.as_ref(), "11-19 09:05");
    assert_eq!(file_row.kind_icon, IconName::File);
    assert_eq!(file_row.kind_label, "PDF 文档");
}

#[test]
fn hover_dwell_threshold_is_250ms_and_spinner_delay_is_300ms() {
    assert_eq!(HOVER_DWELL_MS, 250);
    assert_eq!(SPINNER_DELAY_MS, 300);
    assert_eq!(RowDensity::Comfortable.row_height_px(), 36.);
    assert_eq!(RowDensity::Compact.row_height_px(), 28.);
}

#[test]
fn type_ahead_finds_prefix_then_substring() {
    let rows = vec![
        build_row_display_data(&CloudEntry {
            name: "alpha.txt".to_owned(),
            is_dir: false,
            bytes: Some(10),
            mime_type: None,
            modified_at: None,
        }),
        build_row_display_data(&CloudEntry {
            name: "report-2026.pdf".to_owned(),
            is_dir: false,
            bytes: Some(20),
            mime_type: None,
            modified_at: None,
        }),
    ];
    assert_eq!(find_type_ahead_match(&rows, "rep"), Some(1));
    assert_eq!(find_type_ahead_match(&rows, "2026"), Some(1));
    assert_eq!(find_type_ahead_match(&rows, "zzz"), None);
}

#[test]
fn a_fast_listing_never_flashes_a_skeleton() {
    use super::should_show_skeleton;
    let start = std::time::Instant::now();
    assert!(!should_show_skeleton(
        Some(start),
        start + std::time::Duration::from_millis(299),
        false
    ));
    assert!(should_show_skeleton(
        Some(start),
        start + std::time::Duration::from_millis(300),
        false
    ));
}

#[test]
fn a_prefilled_pane_never_needs_a_placeholder() {
    use super::should_show_skeleton;
    let start = std::time::Instant::now();
    assert!(!should_show_skeleton(
        Some(start),
        start + std::time::Duration::from_secs(5),
        true
    ));
    assert!(!should_show_skeleton(None, start, false));
}
