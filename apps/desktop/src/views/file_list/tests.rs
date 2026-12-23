//! File list view regression tests.

// Explicit imports only: `use super::*` would import GPUI's `test` macro
// and shadow `#[test]`.

// Explicit imports only: avoid shadowing `#[test]` with GPUI's macro.
use super::drop::{
    CloudDragPayload, DropRejection, LocalDragFile, MAX_DROPPED_PATHS, drop_acceptance,
    local_available_files, normalize_dropped_paths, normalize_local_drag_files,
    selected_drag_items,
};
use super::list_view::{list_divider_aria_label, list_divider_key_step, list_divider_tooltip};
use super::{
    HOVER_DWELL_MS, SPINNER_DELAY_MS, build_row_display_data, find_type_ahead_match,
    hover_dwell_ready, project_rows, release_rows_on_tab_change, rows_need_rebuild,
    selected_paths_text,
};
use crate::infra::settings::{ListColumn, ListColumnWidths, RowDensity};
use crate::session::TabId;
use crate::views::header::DocFilter;
use gpui_kit::Modifiers;
use gpui_kit::assets::IconName;
use olyvo_domain::{CloudEntry, CloudPath};
use std::path::{Path, PathBuf};
use std::rc::Rc;

fn selected(name: &str) -> CloudEntry {
    CloudEntry {
        name: name.to_owned(),
        is_dir: false,
        bytes: Some(1),
        mime_type: None,
        modified_at: None,
    }
}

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
fn full_path_tooltip_waits_for_the_250ms_hover_dwell() {
    let started = std::time::Instant::now();
    assert_eq!(HOVER_DWELL_MS, 250);
    assert!(!hover_dwell_ready(
        Some(started),
        started + std::time::Duration::from_millis(249)
    ));
    assert!(hover_dwell_ready(
        Some(started),
        started + std::time::Duration::from_millis(250)
    ));
    assert!(hover_dwell_ready(
        Some(started),
        started + std::time::Duration::from_millis(251)
    ));
    assert!(!hover_dwell_ready(
        None,
        started + std::time::Duration::from_secs(1)
    ));
    assert!(!hover_dwell_ready(
        Some(started),
        started
            .checked_sub(std::time::Duration::from_millis(1))
            .unwrap()
    ));

    assert_eq!(SPINNER_DELAY_MS, 300);
    assert_eq!(RowDensity::Comfortable.row_height_px(), 36.);
    assert_eq!(RowDensity::Compact.row_height_px(), 28.);
}

#[test]
fn multi_selection_paths_keep_the_pane_order_one_per_line() {
    let parent = CloudPath::parse("drive:docs/2026").unwrap();
    // Deliberately not alphabetical: the pane reports selected rows in visible
    // order (here size-descending), and the clipboard must keep exactly that.
    let entries = [
        selected("报告-最终版.pdf"),
        selected("b.txt"),
        selected("A.txt"),
    ];
    assert_eq!(
        selected_paths_text(&parent, &entries).as_deref(),
        Some("drive:docs/2026/报告-最终版.pdf\ndrive:docs/2026/b.txt\ndrive:docs/2026/A.txt")
    );

    // Reversing the selection reverses the lines: nothing is re-sorted inside.
    let reversed: Vec<CloudEntry> = entries.iter().rev().cloned().collect();
    assert_eq!(
        selected_paths_text(&parent, &reversed).as_deref(),
        Some("drive:docs/2026/A.txt\ndrive:docs/2026/b.txt\ndrive:docs/2026/报告-最终版.pdf")
    );

    // A root-level folder joins without a doubled slash.
    let root = CloudPath::root("backup").unwrap();
    assert_eq!(
        selected_paths_text(&root, &[selected("a.csv"), selected("b.csv")]).as_deref(),
        Some("backup:a.csv\nbackup:b.csv")
    );

    // One path is `⇧⌘C`'s job, and an empty selection has nothing to copy.
    assert!(selected_paths_text(&parent, &entries[..1]).is_none());
    assert!(selected_paths_text(&parent, &[]).is_none());

    // A name that cannot be joined is skipped instead of emitting a partial
    // path, and one joinable line alone is not a multi-selection.
    let unjoinable = selected("nested/path");
    assert_eq!(
        selected_paths_text(&parent, &[selected("ok.txt"), unjoinable.clone()]).as_deref(),
        None
    );
    assert!(
        selected_paths_text(
            &parent,
            &[selected("ok.txt"), unjoinable, selected("fine.txt")],
        )
        .is_some_and(|text| text == "drive:docs/2026/ok.txt\ndrive:docs/2026/fine.txt")
    );
}

fn local_file(path: &str, is_dir: bool) -> LocalDragFile {
    LocalDragFile {
        path: PathBuf::from(path),
        is_dir,
    }
}

#[test]
fn drop_acceptance_names_the_modal_before_the_missing_folder() {
    assert_eq!(drop_acceptance(true, false), Ok(()));
    assert_eq!(
        drop_acceptance(false, false),
        Err(DropRejection::NoOpenFolder)
    );
    // A modal owns the interaction, so it is the reason reported even when a
    // folder happens to be open underneath it.
    assert_eq!(drop_acceptance(true, true), Err(DropRejection::ModalActive));
    assert_eq!(
        drop_acceptance(false, true),
        Err(DropRejection::ModalActive)
    );

    let messages = [
        DropRejection::NoOpenFolder.message(),
        DropRejection::ModalActive.message(),
        DropRejection::NoPaths.message(),
    ];
    for message in messages {
        assert!(!message.is_empty());
    }
    assert_ne!(messages[0], messages[1]);
    assert_ne!(messages[1], messages[2]);
}

#[test]
fn dropped_paths_keep_first_seen_order_and_skip_relative_entries() {
    let paths = vec![
        PathBuf::from("/Users/me/a.txt"),
        PathBuf::from("relative/b.txt"),
        PathBuf::from(""),
        PathBuf::from("/Users/me/a.txt"),
        PathBuf::from("/Users/me/dir"),
        PathBuf::from("/Users/me/c.txt"),
    ];
    assert_eq!(
        normalize_dropped_paths(paths),
        vec![
            PathBuf::from("/Users/me/a.txt"),
            PathBuf::from("/Users/me/dir"),
            PathBuf::from("/Users/me/c.txt"),
        ]
    );
    assert!(normalize_dropped_paths(Vec::new()).is_empty());
}

#[test]
fn dropped_paths_are_capped_at_the_bound() {
    let many: Vec<PathBuf> = (0..MAX_DROPPED_PATHS + 20)
        .map(|ix| PathBuf::from(format!("/Users/me/f{ix}.txt")))
        .collect();
    let normalized = normalize_dropped_paths(many.clone());
    assert_eq!(normalized.len(), MAX_DROPPED_PATHS);
    assert_eq!(normalized[0], many[0]);
    assert_eq!(
        normalized[MAX_DROPPED_PATHS - 1],
        many[MAX_DROPPED_PATHS - 1]
    );
}

#[test]
fn selected_drag_items_join_the_parent_and_dedupe() {
    let parent = CloudPath::parse("drive:docs/2026").unwrap();
    let entries = [
        selected("b.txt"),
        CloudEntry {
            name: "a.txt".to_owned(),
            is_dir: false,
            bytes: None,
            mime_type: None,
            modified_at: None,
        },
        CloudEntry {
            name: "folder".to_owned(),
            is_dir: true,
            bytes: None,
            mime_type: None,
            modified_at: None,
        },
        selected("b.txt"),
        selected("nested/path"),
    ];
    assert_eq!(
        selected_drag_items(&parent, &entries),
        vec![
            (CloudPath::parse("drive:docs/2026/b.txt").unwrap(), false),
            (CloudPath::parse("drive:docs/2026/a.txt").unwrap(), false),
            (CloudPath::parse("drive:docs/2026/folder").unwrap(), true),
        ]
    );

    let root = CloudPath::root("backup").unwrap();
    assert_eq!(
        selected_drag_items(&root, &[selected("x.csv")]),
        vec![(CloudPath::parse("backup:x.csv").unwrap(), false)]
    );
    assert!(selected_drag_items(&parent, &[]).is_empty());
}

#[test]
fn drag_payload_reports_paths_and_count() {
    let payload = CloudDragPayload {
        items: vec![
            (CloudPath::parse("drive:a.txt").unwrap(), false),
            (CloudPath::parse("drive:b").unwrap(), true),
        ],
        label: "a.txt 等 2 项".into(),
    };
    assert_eq!(payload.count(), 2);
    assert_eq!(payload.cloud_paths().len(), 2);
    assert_eq!(
        payload.cloud_paths()[1],
        CloudPath::parse("drive:b").unwrap()
    );
}

#[test]
fn local_drag_files_require_absolute_paths_and_dedupe() {
    let files = vec![
        local_file("/Users/me/a.txt", false),
        local_file("relative.txt", false),
        local_file("/Users/me/a.txt", false),
        local_file("/Users/me/dir", true),
    ];
    assert_eq!(
        normalize_local_drag_files(files),
        vec![
            local_file("/Users/me/a.txt", false),
            local_file("/Users/me/dir", true),
        ]
    );
}

#[test]
fn local_available_files_keep_only_confirmed_paths() {
    let candidates = vec![
        local_file("/Users/me/here.txt", false),
        local_file("/Users/me/missing.txt", false),
        local_file("/Users/me/here.txt", false),
        local_file("/Users/me/folder", true),
    ];
    let available = local_available_files(candidates, |path: &Path| {
        path == Path::new("/Users/me/here.txt") || path == Path::new("/Users/me/folder")
    });
    assert_eq!(
        available,
        vec![
            local_file("/Users/me/here.txt", false),
            local_file("/Users/me/folder", true),
        ]
    );
    assert!(local_available_files(Vec::new(), |_| true).is_empty());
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
fn inactive_tabs_release_preformatted_rows_and_rebuild_without_losing_entries() {
    let entries = [
        CloudEntry {
            name: "photo.jpg".to_owned(),
            is_dir: false,
            bytes: Some(128),
            mime_type: Some("image/jpeg".to_owned()),
            modified_at: None,
        },
        CloudEntry {
            name: "notes.txt".to_owned(),
            is_dir: false,
            bytes: Some(64),
            mime_type: None,
            modified_at: None,
        },
    ];
    let session_rows: Vec<Option<&CloudEntry>> = entries.iter().map(Some).collect();
    let mut rows = Rc::new(entries.iter().map(build_row_display_data).collect());
    let mut display = project_rows(DocFilter::Images, &session_rows).map(Rc::new);
    let mut active_tab = Some(TabId(1));
    let cached = Rc::clone(&rows);

    assert!(!release_rows_on_tab_change(
        TabId(1),
        &mut active_tab,
        &mut rows,
        &mut display,
    ));
    assert!(Rc::ptr_eq(&cached, &rows), "the active tab keeps its cache");

    assert!(release_rows_on_tab_change(
        TabId(2),
        &mut active_tab,
        &mut rows,
        &mut display,
    ));
    assert!(rows.is_empty());
    assert!(display.is_none());
    assert_eq!(
        entries.len(),
        2,
        "lightweight session rows remain available"
    );

    rows = Rc::new(entries.iter().map(build_row_display_data).collect());
    display = project_rows(DocFilter::Images, &session_rows).map(Rc::new);
    assert_eq!(rows.len(), entries.len());
    assert_eq!(display, Some(Rc::new(vec![0])));
    assert_eq!(rows[1].name.as_ref(), "notes.txt");
}

#[test]
fn a_cleared_cache_rebuilds_even_when_the_snapshot_matches() {
    assert!(rows_need_rebuild(false, 0, 0));
    assert!(rows_need_rebuild(true, 0, 12));
    assert!(rows_need_rebuild(false, 3, 3));
    assert!(!rows_need_rebuild(true, 3, 3));
    assert!(!rows_need_rebuild(true, 0, 0));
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

#[test]
fn divider_tooltip_and_aria_label_show_current_width_and_hints() {
    let size_tip = list_divider_tooltip(ListColumn::Size, 104.);
    assert_eq!(
        size_tip.as_ref(),
        "大小列宽 104px · 拖动或方向键调整，双击恢复默认"
    );
    let modified_tip = list_divider_tooltip(ListColumn::Modified, 187.6);
    assert_eq!(
        modified_tip.as_ref(),
        "修改时间列宽 188px · 拖动或方向键调整，双击恢复默认"
    );
    assert_ne!(size_tip, modified_tip);

    let size_aria = list_divider_aria_label(ListColumn::Size, 136.);
    assert!(size_aria.as_ref().contains("大小"));
    assert!(size_aria.as_ref().contains("136px"));
    assert!(size_aria.as_ref().contains("左右方向键"));
    assert!(size_aria.as_ref().contains("双击恢复默认"));
    let modified_aria = list_divider_aria_label(ListColumn::Modified, 148.);
    assert!(modified_aria.as_ref().contains("修改时间"));
    assert!(modified_aria.as_ref().contains("148px"));
    assert_ne!(size_aria, modified_aria);
}

#[test]
fn keyboard_divider_steps_adjust_both_columns_in_the_pointer_direction() {
    let defaults = ListColumnWidths::default();
    let widen = ListColumnWidths::keyboard_boundary_delta("left", false).unwrap();
    let narrow = ListColumnWidths::keyboard_boundary_delta("right", false).unwrap();
    let coarse = ListColumnWidths::keyboard_boundary_delta("left", true).unwrap();

    // Moving the divider left widens the trailing column; right narrows it.
    let widened_size = defaults.resized(ListColumn::Size, widen);
    assert_eq!(widened_size.size, 112.);
    assert_eq!(widened_size.modified, defaults.modified);

    let narrowed_modified = defaults.resized(ListColumn::Modified, narrow);
    assert_eq!(narrowed_modified.size, defaults.size);
    assert_eq!(narrowed_modified.modified, 140.);

    let coarse_modified = defaults.resized(ListColumn::Modified, coarse);
    assert_eq!(coarse_modified.modified, 180.);
    assert_eq!(ListColumnWidths::keyboard_boundary_delta("up", false), None);
}

#[test]
fn divider_key_dispatch_claims_arrows_only_while_a_divider_is_focused() {
    let plain = Modifiers::none();
    let shift = Modifiers {
        shift: true,
        ..Modifiers::none()
    };

    // Focused divider: plain arrows move 8px, Shift moves 32px, and the
    // step belongs to the divider that owns focus.
    assert_eq!(
        list_divider_key_step("left", &plain, Some(ListColumn::Size)),
        Some((ListColumn::Size, -8.))
    );
    assert_eq!(
        list_divider_key_step("right", &plain, Some(ListColumn::Modified)),
        Some((ListColumn::Modified, 8.))
    );
    assert_eq!(
        list_divider_key_step("left", &shift, Some(ListColumn::Modified)),
        Some((ListColumn::Modified, -32.))
    );
    assert_eq!(
        list_divider_key_step("right", &shift, Some(ListColumn::Size)),
        Some((ListColumn::Size, 32.))
    );

    // No divider focused: Left/Right fall through to the explorer selection
    // bindings instead of being consumed by the divider interceptor.
    assert_eq!(list_divider_key_step("left", &plain, None), None);
    assert_eq!(list_divider_key_step("right", &shift, None), None);

    // Modifier chords and other keys stay with the list/shell bindings.
    for chord in [
        Modifiers {
            platform: true,
            ..Modifiers::none()
        },
        Modifiers {
            control: true,
            ..Modifiers::none()
        },
        Modifiers {
            alt: true,
            ..Modifiers::none()
        },
        Modifiers {
            shift: true,
            platform: true,
            ..Modifiers::none()
        },
    ] {
        assert_eq!(
            list_divider_key_step("left", &chord, Some(ListColumn::Size)),
            None
        );
    }
    for key in ["up", "down", "enter", "space", "tab"] {
        assert_eq!(
            list_divider_key_step(key, &plain, Some(ListColumn::Size)),
            None
        );
    }
}
