//! Workspace header regression tests.
//!
//! Explicit imports only: `use super::*` would import GPUI's `test` macro
//! and shadow `#[test]`.

use super::breadcrumbs::{
    MAX_BREADCRUMB_MENU_PATHS, bounded_menu_paths, breadcrumb_label, cached_sibling_paths,
    compact_segments,
};
use super::controls::{
    DocFilter, LARGE_FILE_BYTES, SORT_TARGETS, sort_direction_glyph, sort_shortcut_glyph,
    sort_target_aria, sort_target_digit, sort_target_label, sort_target_tooltip,
    toggled_doc_filter,
};
use crate::session::{ProbeStatus, RemoteSource, SidebarRemote, Sort, SortColumn, SortDirection};
use olyvo_domain::CloudEntry;
use olyvo_domain::CloudPath;

fn entry(name: &str, is_dir: bool, bytes: Option<u64>) -> CloudEntry {
    CloudEntry {
        name: name.to_owned(),
        is_dir,
        bytes,
        mime_type: None,
        modified_at: None,
    }
}

#[test]
fn each_chip_selects_its_own_kind() {
    let folder = entry("Docs", true, None);
    let image = entry("cat.png", false, Some(1024));
    let video = entry("clip.mp4", false, Some(1024));
    let document = entry("report.pdf", false, Some(1024));
    let big = entry("archive.bin", false, Some(LARGE_FILE_BYTES + 1));
    let small = entry("note.txt", false, Some(16));

    assert!(DocFilter::All.matches(&folder) && DocFilter::All.matches(&image));
    assert!(DocFilter::Folders.matches(&folder) && !DocFilter::Folders.matches(&image));
    assert!(DocFilter::Images.matches(&image) && !DocFilter::Images.matches(&video));
    assert!(DocFilter::Videos.matches(&video) && !DocFilter::Videos.matches(&image));
    assert!(DocFilter::Documents.matches(&document));
    assert!(DocFilter::LargeFiles.matches(&big));
    assert!(!DocFilter::LargeFiles.matches(&small));
    // A directory is never a "large file", however many bytes it reports.
    assert!(!DocFilter::LargeFiles.matches(&entry("big", true, Some(LARGE_FILE_BYTES * 2))));
}

#[test]
fn a_chip_keeps_only_its_rows_and_composes_with_the_keyword() {
    let cat = entry("cat.png", false, Some(10));
    let report = entry("report.pdf", false, Some(20));
    // `None` stands for a row the keyword box already hid.
    let rows = [Some(&cat), Some(&report), None];
    assert_eq!(DocFilter::All.keep(&rows), vec![0, 1]);
    assert_eq!(DocFilter::Images.keep(&rows), vec![0]);
    assert_eq!(DocFilter::Documents.keep(&rows), vec![1]);
    assert_eq!(DocFilter::Videos.keep(&rows), Vec::<usize>::new());
}

#[test]
fn clicking_the_active_chip_clears_it() {
    assert_eq!(
        toggled_doc_filter(DocFilter::All, DocFilter::Images),
        DocFilter::Images
    );
    assert_eq!(
        toggled_doc_filter(DocFilter::Images, DocFilter::Images),
        DocFilter::All
    );
}

#[test]
fn sort_shortcuts_cycle_ascending_and_descending_per_column() {
    // `⌘⌥1/2/3` dispatch `Command::SortBy`, whose reducer calls
    // `Sort::toggled`; this walks that exact rule for every target.
    let mut sort = Sort::default();
    assert_eq!(sort.column, SortColumn::Name);
    assert_eq!(sort.direction, SortDirection::Ascending);

    for (index, column) in SORT_TARGETS.into_iter().enumerate() {
        assert_eq!(
            sort_target_digit(column),
            index + 1,
            "the shortcut digit is the target position"
        );

        // A column that is already active flips; a new column starts ascending.
        let expected_first = if sort.column == column {
            SortDirection::Descending
        } else {
            SortDirection::Ascending
        };
        sort = sort.toggled(column);
        assert_eq!(sort.column, column);
        assert_eq!(sort.direction, expected_first, "{column:?} first press");

        // Pressing the same digit again returns to the other direction.
        sort = sort.toggled(column);
        assert_eq!(sort.column, column);
        assert_eq!(
            sort.direction,
            match expected_first {
                SortDirection::Ascending => SortDirection::Descending,
                SortDirection::Descending => SortDirection::Ascending,
            },
            "{column:?} second press must flip"
        );
    }

    // Order of the three targets is the documented 1=name, 2=size, 3=modified.
    assert_eq!(
        SORT_TARGETS,
        [SortColumn::Name, SortColumn::Size, SortColumn::Modified]
    );
}

#[test]
fn sort_indicator_names_the_direction_and_the_next_click() {
    let sort = Sort {
        column: SortColumn::Size,
        direction: SortDirection::Descending,
    };
    assert_eq!(sort_direction_glyph(SortDirection::Ascending), "↑");
    assert_eq!(sort_direction_glyph(SortDirection::Descending), "↓");
    assert_eq!(sort_target_label(SortColumn::Name), "名称");
    assert_eq!(sort_target_label(SortColumn::Size), "大小");
    assert_eq!(sort_target_label(SortColumn::Modified), "修改时间");
    assert_eq!(sort_shortcut_glyph(SortColumn::Name, true), "⌘⌥1");
    assert_eq!(sort_shortcut_glyph(SortColumn::Size, true), "⌘⌥2");
    assert_eq!(sort_shortcut_glyph(SortColumn::Modified, true), "⌘⌥3");
    assert_eq!(sort_shortcut_glyph(SortColumn::Name, false), "Ctrl+Alt+1");

    assert_eq!(
        sort_target_aria(sort, SortColumn::Size).as_ref(),
        "排序：大小，降序"
    );
    assert_eq!(
        sort_target_aria(sort, SortColumn::Name).as_ref(),
        "按名称排序"
    );
    assert!(sort_target_tooltip(sort, SortColumn::Size, true).contains("切换为升序"));
    assert!(sort_target_tooltip(sort, SortColumn::Modified, true).contains("⌘⌥3"));
    assert!(sort_target_tooltip(sort, SortColumn::Name, false).contains("Ctrl+Alt+1"));
}

#[test]
fn breadcrumb_label_uses_friendly_remote_name_for_root() {
    let remotes = vec![SidebarRemote {
        raw_name: "app/work_nas".into(),
        display_name: "公司 NAS".into(),
        backend: Some("webdav".into()),
        source: RemoteSource::AppOwned,
        probe_status: ProbeStatus::Connected,
        is_app_owned: true,
    }];
    let root = CloudPath::root("app/work_nas").unwrap();
    let nested = CloudPath::parse("app/work_nas:docs/2026/Q4").unwrap();
    let unknown = CloudPath::root("other").unwrap();

    assert_eq!(breadcrumb_label(&root, &remotes).as_ref(), "公司 NAS");
    assert_eq!(breadcrumb_label(&nested, &remotes).as_ref(), "Q4");
    assert_eq!(breadcrumb_label(&unknown, &remotes).as_ref(), "other");
}

#[test]
fn compact_segments_elides_middle_preserving_root_and_tail() {
    let deep = CloudPath::parse("drive:a/b/c/d/e").unwrap();
    let compact = compact_segments(&deep, 4);
    assert_eq!(compact.len(), 4);
    assert!(!compact[0].0);
    assert!(compact[0].1.is_root());
    assert!(compact[1].0);
    assert_eq!(compact[1].1.relative_path(), "a/b/c");
    assert!(!compact[2].0);
    assert_eq!(compact[2].1.relative_path(), "a/b/c/d");
    assert!(!compact[3].0);
    assert_eq!(compact[3].1.relative_path(), "a/b/c/d/e");
}

#[test]
fn cached_sibling_paths_keep_only_safe_direct_child_directories() {
    let parent = CloudPath::parse("drive:projects/2026").unwrap();
    let entries = vec![
        entry("Alpha", true, None),
        entry("notes.txt", false, Some(12)),
        entry("Beta", true, None),
        entry("../escape", true, None),
        entry("nested/path", true, None),
    ];

    let paths = cached_sibling_paths(&parent, &entries);
    assert_eq!(
        paths,
        vec![
            CloudPath::parse("drive:projects/2026/Alpha").unwrap(),
            CloudPath::parse("drive:projects/2026/Beta").unwrap(),
        ]
    );
}

#[test]
fn cached_sibling_paths_handle_root_and_empty_listings() {
    let root = CloudPath::root("drive").unwrap();
    assert!(cached_sibling_paths(&root, &[]).is_empty());
    assert_eq!(
        cached_sibling_paths(&root, &[entry("Docs", true, None)]),
        vec![CloudPath::parse("drive:Docs").unwrap()]
    );
}

#[test]
fn breadcrumb_menu_is_bounded_without_hiding_the_omitted_count() {
    let paths = (0..MAX_BREADCRUMB_MENU_PATHS + 7)
        .map(|ix| CloudPath::parse(&format!("drive:folder-{ix}")).unwrap())
        .collect();
    let (shown, total) = bounded_menu_paths(paths);
    assert_eq!(shown.len(), MAX_BREADCRUMB_MENU_PATHS);
    assert_eq!(total, MAX_BREADCRUMB_MENU_PATHS + 7);
    assert_eq!(
        shown.last().unwrap().relative_path(),
        format!("folder-{}", MAX_BREADCRUMB_MENU_PATHS - 1)
    );
}
