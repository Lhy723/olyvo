use super::text_view::text_truncation_notice;
use super::{PreviewContent, default_conflict_save_as_name, editor_language_for_name};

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
