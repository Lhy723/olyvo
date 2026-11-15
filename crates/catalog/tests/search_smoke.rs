mod support;

use olyvo_catalog::{CancelToken, RankTier, SearchOptions};
use support::{TempDir, index_files};

#[test]
fn searches_cjk_ascii_symbols_and_full_width_names() {
    let dir = TempDir::new("search-smoke");
    let (catalog, _source) = index_files(
        &dir,
        "drive",
        &[
            "会议纪要.pdf",
            "年度报告.docx",
            "report_2024.txt",
            "2024-report.pdf",
            "meeting-notes.md",
            "ＡＢＣ报告.txt",
            "100%完成.txt",
            "📄扫描件.png",
            "会.txt",
        ],
    );

    let names = |query: &str| {
        let response = catalog
            .search(query, &SearchOptions::default())
            .expect("search");
        let mut names: Vec<String> = response.hits.into_iter().map(|hit| hit.name).collect();
        names.sort();
        names
    };

    assert_eq!(names("会议"), ["会议纪要.pdf"]);
    assert_eq!(names("报告"), ["年度报告.docx", "ＡＢＣ报告.txt"]);
    assert_eq!(names("report"), ["2024-report.pdf", "report_2024.txt"]);
    assert_eq!(names("port"), ["2024-report.pdf", "report_2024.txt"]);
    assert_eq!(names("会"), ["会.txt", "会议纪要.pdf"]);
    assert_eq!(names("100%"), ["100%完成.txt"]);
    assert_eq!(names("📄"), ["📄扫描件.png"]);
    assert_eq!(names("\"会议\""), ["会议纪要.pdf"]);
    assert!(names("zzzz").is_empty());

    let response = catalog
        .search("report", &SearchOptions::default())
        .expect("search");
    assert_eq!(response.hits[0].tier, RankTier::Prefix);

    let cancel = CancelToken::new();
    cancel.cancel();
    let response = catalog
        .search("report", &SearchOptions::with_cancel(cancel))
        .expect("search");
    assert!(response.cancelled);
    assert!(response.hits.is_empty());
}
