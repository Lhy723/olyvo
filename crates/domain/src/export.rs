//! Pure, privacy-preserving list and receipt exporters. No I/O, credentials,
//! tokens, account names or local absolute paths are accepted by this module.

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExportRow {
    pub name: String,
    /// Remote-relative path only; never a local filesystem path.
    pub relative_path: String,
    pub kind: String,
    /// Unknown stays unknown; it is never rendered as zero.
    pub size_bytes: Option<u64>,
    pub modified_at: Option<String>,
}

/// One copy inside the read-only duplicate-candidate report.
///
/// Only remote-relative data leaves the app: the group's shared basename, this
/// copy's remote-relative path and its reported facts. No account name, remote
/// name, local filesystem path or credential has a field here, so none can
/// reach an exported report.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DuplicateExportRow {
    /// 1-based group ordinal so the copies of one group stay together.
    pub group_index: usize,
    /// Basename the group's copies share (the catalog's normalized form).
    pub name: String,
    /// 1-based index of this copy inside the group.
    pub copy_index: usize,
    /// How many copies the group reported (a bounded count).
    pub copy_count: usize,
    /// Remote-relative path only; never a local filesystem path.
    pub relative_path: String,
    pub size_bytes: u64,
    pub modified_at: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExportFormat {
    Csv,
    Markdown,
}

impl ExportFormat {
    pub const fn extension(self) -> &'static str {
        match self {
            Self::Csv => "csv",
            Self::Markdown => "md",
        }
    }

    pub const fn label(self) -> &'static str {
        match self {
            Self::Csv => "CSV",
            Self::Markdown => "Markdown",
        }
    }
}

fn csv_cell(value: &str) -> String {
    let safe = if value
        .chars()
        .next()
        .is_some_and(|first| matches!(first, '=' | '+' | '-' | '@' | '\t' | '\r'))
    {
        format!("'{value}")
    } else {
        value.to_owned()
    };
    if safe.contains([',', '"', '\n', '\r']) {
        format!("\"{}\"", safe.replace('"', "\"\""))
    } else {
        safe
    }
}

fn markdown_cell(value: &str) -> String {
    value.replace('|', "\\|").replace(['\n', '\r'], "<br>")
}

fn size_label(bytes: Option<u64>) -> String {
    bytes.map_or_else(|| "未知".to_owned(), |bytes| bytes.to_string())
}

/// One exported receipt line.
///
/// Only three things leave the receipt: the destination-relative path, the
/// result status and (for failures) the typed cause. Source/destination remotes,
/// account names, credentials and local filesystem paths have no field here, so
/// they cannot reach an exported file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReceiptExportRow {
    /// Destination-relative, slash-separated path inside a selected root.
    pub relative_path: String,
    pub status: String,
    /// Typed failure cause; `None` for every non-failed line.
    pub cause: Option<String>,
}

/// True for a path a receipt may export: relative, slash-separated, without
/// traversal, backslashes, control characters, a drive letter or a `remote:`
/// qualifier.
///
/// This is a second line of defence. Receipts are built from validated manifest
/// paths, but a surface that hands over an arbitrary string must not be able to
/// turn an export into a local-path or remote-name leak. A colon is rejected
/// outright because `remote:path` and `app/remote:path` are the only shapes a
/// remote name can take, and an ambiguous line is dropped rather than exported.
fn is_exportable_relative_path(path: &str) -> bool {
    !path.is_empty()
        && !path.starts_with('/')
        && !path.starts_with('\\')
        && !path.contains('\\')
        && !path.contains(':')
        && !path
            .split('/')
            .any(|segment| matches!(segment, "." | "..") || segment.is_empty())
        && !path.chars().any(char::is_control)
}

pub fn render_receipt_csv(rows: &[ReceiptExportRow]) -> String {
    let mut output = String::from("相对路径,状态,原因\r\n");
    for row in rows {
        if !is_exportable_relative_path(&row.relative_path) {
            continue;
        }
        output.push_str(&csv_cell(&row.relative_path));
        output.push(',');
        output.push_str(&csv_cell(&row.status));
        output.push(',');
        output.push_str(&csv_cell(row.cause.as_deref().unwrap_or("")));
        output.push_str("\r\n");
    }
    output
}

pub fn render_receipt_markdown(rows: &[ReceiptExportRow]) -> String {
    let mut output = String::from("| 相对路径 | 状态 | 原因 |\n");
    output.push_str("| --- | --- | --- |\n");
    for row in rows {
        if !is_exportable_relative_path(&row.relative_path) {
            continue;
        }
        output.push_str("| ");
        output.push_str(&markdown_cell(&row.relative_path));
        output.push_str(" | ");
        output.push_str(&markdown_cell(&row.status));
        output.push_str(" | ");
        output.push_str(&markdown_cell(row.cause.as_deref().unwrap_or("")));
        output.push_str(" |\n");
    }
    output
}

pub fn render_csv(rows: &[ExportRow]) -> String {
    let mut output = String::from("文件名,相对路径,类型,大小,修改时间\r\n");
    for row in rows {
        output.push_str(&csv_cell(&row.name));
        output.push(',');
        output.push_str(&csv_cell(&row.relative_path));
        output.push(',');
        output.push_str(&csv_cell(&row.kind));
        output.push(',');
        output.push_str(&csv_cell(&size_label(row.size_bytes)));
        output.push(',');
        output.push_str(&csv_cell(row.modified_at.as_deref().unwrap_or("未知")));
        output.push_str("\r\n");
    }
    output
}

pub fn render_markdown(rows: &[ExportRow]) -> String {
    let mut output = String::from("| 文件名 | 相对路径 | 类型 | 大小 | 修改时间 |\n");
    output.push_str("| --- | --- | --- | --- | --- |\n");
    for row in rows {
        output.push_str("| ");
        output.push_str(&markdown_cell(&row.name));
        output.push_str(" | ");
        output.push_str(&markdown_cell(&row.relative_path));
        output.push_str(" | ");
        output.push_str(&markdown_cell(&row.kind));
        output.push_str(" | ");
        output.push_str(&markdown_cell(&size_label(row.size_bytes)));
        output.push_str(" | ");
        output.push_str(&markdown_cell(row.modified_at.as_deref().unwrap_or("未知")));
        output.push_str(" |\n");
    }
    output
}

/// Renders the duplicate-candidate report as CSV.
///
/// Every text cell goes through [`csv_cell`], so a filename or path that starts
/// with `=`, `+`, `-`, `@`, a tab or a carriage return is exported as data with
/// the same `'` guard as the listing and receipt exporters. A copy whose path is
/// not remote-relative is dropped rather than exported.
pub fn render_duplicate_csv(rows: &[DuplicateExportRow]) -> String {
    let mut output = String::from("组,文件名,副本,相对路径,大小,修改时间\r\n");
    for row in rows {
        if !is_exportable_relative_path(&row.relative_path) {
            continue;
        }
        output.push_str(&row.group_index.to_string());
        output.push(',');
        output.push_str(&csv_cell(&row.name));
        output.push(',');
        output.push_str(&csv_cell(&format!("{}/{}", row.copy_index, row.copy_count)));
        output.push(',');
        output.push_str(&csv_cell(&row.relative_path));
        output.push(',');
        output.push_str(&row.size_bytes.to_string());
        output.push(',');
        output.push_str(&csv_cell(row.modified_at.as_deref().unwrap_or("未知")));
        output.push_str("\r\n");
    }
    output
}

/// Renders the same report as a Markdown table. Pipes and newlines are escaped
/// so one hostile filename cannot break the table apart.
pub fn render_duplicate_markdown(rows: &[DuplicateExportRow]) -> String {
    let mut output = String::from("| 组 | 文件名 | 副本 | 相对路径 | 大小 | 修改时间 |\n");
    output.push_str("| --- | --- | --- | --- | --- | --- |\n");
    for row in rows {
        if !is_exportable_relative_path(&row.relative_path) {
            continue;
        }
        output.push_str("| ");
        output.push_str(&row.group_index.to_string());
        output.push_str(" | ");
        output.push_str(&markdown_cell(&row.name));
        output.push_str(" | ");
        output.push_str(&markdown_cell(&format!(
            "{}/{}",
            row.copy_index, row.copy_count
        )));
        output.push_str(" | ");
        output.push_str(&markdown_cell(&row.relative_path));
        output.push_str(" | ");
        output.push_str(&row.size_bytes.to_string());
        output.push_str(" | ");
        output.push_str(&markdown_cell(row.modified_at.as_deref().unwrap_or("未知")));
        output.push_str(" |\n");
    }
    output
}

#[cfg(test)]
mod tests {
    use super::{
        DuplicateExportRow, ExportFormat, ExportRow, ReceiptExportRow, render_csv,
        render_duplicate_csv, render_duplicate_markdown, render_markdown, render_receipt_csv,
        render_receipt_markdown,
    };

    fn row(name: &str, path: &str) -> ExportRow {
        ExportRow {
            name: name.to_owned(),
            relative_path: path.to_owned(),
            kind: "文件".to_owned(),
            size_bytes: None,
            modified_at: Some("2026-11-27T10:00:00Z".to_owned()),
        }
    }

    #[test]
    fn csv_escapes_quotes_commas_newlines_and_formula_prefixes() {
        let rows = [
            row("中文,\"报告\"\n最终版", "docs/中文报告.csv"),
            row("=CMD()", "docs/formula.csv"),
            row("+SUM(A1)", "docs/plus.csv"),
            row("-1", "docs/minus.csv"),
            row("@SUM(A1)", "docs/at.csv"),
            row("\tTAB", "docs/tab.csv"),
        ];
        let csv = render_csv(&rows);
        assert!(csv.contains("\"中文,\"\"报告\"\"\n最终版\""));
        assert!(csv.contains("'=CMD()"));
        assert!(csv.contains("'+SUM(A1)"));
        assert!(csv.contains("'-1"));
        assert!(csv.contains("'@SUM(A1)"));
        assert!(csv.contains("'\tTAB"));
        assert!(csv.contains(",未知,"));
        assert_eq!(ExportFormat::Csv.extension(), "csv");
    }

    #[test]
    fn markdown_escapes_pipes_and_newlines_without_losing_unknown_sizes() {
        let markdown = render_markdown(&[row("a|b\nc", "docs/a|b\nc")]);
        assert!(markdown.contains("a\\|b<br>c"));
        assert!(markdown.contains("docs/a\\|b<br>c"));
        assert!(markdown.contains("| 未知 |"));
        assert_eq!(ExportFormat::Markdown.extension(), "md");
    }

    fn receipt_row(path: &str, status: &str, cause: Option<&str>) -> ReceiptExportRow {
        ReceiptExportRow {
            relative_path: path.to_owned(),
            status: status.to_owned(),
            cause: cause.map(str::to_owned),
        }
    }

    #[test]
    fn receipt_csv_and_markdown_prefix_formula_cells() {
        // A file whose name starts with a spreadsheet formula prefix is data,
        // not a formula: every exported cell keeps the same `'` guard.
        let rows = [
            receipt_row("=HYPERLINK(1).xlsx", "失败", Some("=1+1")),
            receipt_row("+SUM(A1)", "已跳过", None),
            receipt_row("-1", "已写入（未校验）", None),
            receipt_row("@SUM(A1)", "已校验", None),
            receipt_row("docs/报告,\"终版\".csv", "已校验", None),
        ];
        let csv = render_receipt_csv(&rows);
        assert!(csv.starts_with("相对路径,状态,原因\r\n"), "{csv}");
        assert!(csv.contains("'=HYPERLINK"), "{csv}");
        assert!(csv.contains("'=1+1"), "{csv}");
        assert!(csv.contains("'+SUM(A1)"), "{csv}");
        assert!(csv.contains("'-1"), "{csv}");
        assert!(csv.contains("'@SUM(A1)"), "{csv}");
        assert!(csv.contains("\"docs/报告,\"\"终版\"\".csv\""), "{csv}");

        let markdown = render_receipt_markdown(&rows);
        assert!(
            markdown.starts_with("| 相对路径 | 状态 | 原因 |\n"),
            "{markdown}"
        );
        assert!(markdown.contains("docs/报告,\"终版\""), "{markdown}");
        // Markdown is not spreadsheet input, so it stays literally readable;
        // pipes and newlines are still escaped to keep the table intact.
        assert!(
            markdown.contains("'=1+1") || markdown.contains("=1+1"),
            "{markdown}"
        );
        assert!(markdown.contains("| 已校验 |  |"), "{markdown}");
    }

    #[test]
    fn receipt_renderers_drop_local_and_remote_qualified_paths() {
        let rows = [
            receipt_row("docs/report.csv", "已校验", None),
            receipt_row("/Users/someone/Library/secret.txt", "失败", Some("auth")),
            receipt_row("C:\\Users\\someone\\secret.txt", "失败", Some("auth")),
            receipt_row("C:/Users/someone/secret.txt", "失败", Some("auth")),
            receipt_row("drive:docs/secret.txt", "失败", Some("auth")),
            receipt_row("app/drive:docs/secret.txt", "失败", Some("auth")),
            receipt_row("../../etc/passwd", "失败", Some("auth")),
            receipt_row("docs/../secret.txt", "失败", Some("auth")),
            receipt_row("docs\0secret.txt", "失败", Some("auth")),
            receipt_row("docs/line\nbreak.txt", "失败", Some("auth")),
            receipt_row("docs//double.txt", "失败", Some("auth")),
        ];
        let csv = render_receipt_csv(&rows);
        assert!(csv.contains("docs/report.csv"), "{csv}");
        for leaked in [
            "Users",
            "secret.txt",
            "C:",
            "drive:",
            "app/",
            "passwd",
            "../",
            "break.txt",
            "double.txt",
        ] {
            assert!(!csv.contains(leaked), "{leaked} leaked into {csv}");
        }
        // Header plus exactly one exportable row.
        assert_eq!(csv.lines().count(), 2, "{csv}");

        let markdown = render_receipt_markdown(&rows);
        assert!(markdown.contains("docs/report.csv"), "{markdown}");
        for leaked in ["Users", "secret.txt", "drive:", "passwd"] {
            assert!(
                !markdown.contains(leaked),
                "{leaked} leaked into {markdown}"
            );
        }
        assert_eq!(markdown.lines().count(), 3, "{markdown}");
    }

    #[test]
    fn receipt_export_is_readable_for_every_status_bucket() {
        let rows = [
            receipt_row("docs/verified.csv", "已校验", None),
            receipt_row("docs/unverified.csv", "已写入（未校验）", None),
            receipt_row("docs/skipped.csv", "已跳过", None),
            receipt_row("docs/failed.csv", "失败", Some("网络中断")),
            receipt_row("docs/pending.csv", "未开始", None),
        ];
        let markdown = render_receipt_markdown(&rows);
        for label in [
            "已校验",
            "已写入（未校验）",
            "已跳过",
            "失败",
            "未开始",
            "网络中断",
        ] {
            assert!(markdown.contains(label), "{label} missing from {markdown}");
        }
    }

    fn duplicate_row(
        group_index: usize,
        name: &str,
        copy_index: usize,
        copy_count: usize,
        path: &str,
    ) -> DuplicateExportRow {
        DuplicateExportRow {
            group_index,
            name: name.to_owned(),
            copy_index,
            copy_count,
            relative_path: path.to_owned(),
            size_bytes: 4_096,
            modified_at: Some("2026-11-27T10:00:00Z".to_owned()),
        }
    }

    #[test]
    fn duplicate_csv_prefixes_formula_cells_and_keeps_group_order() {
        // A filename or path that starts with a spreadsheet formula prefix is
        // data, not a formula: every text cell carries the same `'` guard as
        // the listing and receipt exporters.
        let rows = [
            duplicate_row(1, "=HYPERLINK(1).pdf", 1, 2, "docs/=HYPERLINK(1).pdf"),
            duplicate_row(1, "=HYPERLINK(1).pdf", 2, 2, "backup/=HYPERLINK(1).pdf"),
            duplicate_row(2, "+SUM(A1)", 1, 2, "+SUM(A1)"),
            duplicate_row(2, "+SUM(A1)", 2, 2, "-1/@SUM(A1)"),
            duplicate_row(
                3,
                "report,\"最终版\".csv",
                1,
                3,
                "docs/report,\"最终版\".csv",
            ),
        ];
        let csv = render_duplicate_csv(&rows);
        assert!(
            csv.starts_with("组,文件名,副本,相对路径,大小,修改时间\r\n"),
            "{csv}"
        );
        // Group/copy ordinals stay plain numbers; text cells are guarded.
        assert!(
            csv.contains("\r\n1,'=HYPERLINK(1).pdf,1/2,docs/=HYPERLINK(1).pdf,4096,"),
            "{csv}"
        );
        assert!(csv.contains("2,'+SUM(A1),1/2,'+SUM(A1),4096,"), "{csv}");
        assert!(csv.contains("2,'+SUM(A1),2/2,'-1/@SUM(A1),4096,"), "{csv}");
        assert!(csv.contains("\"report,\"\"最终版\"\".csv\""), "{csv}");
        assert!(csv.contains("\"docs/report,\"\"最终版\"\".csv\""), "{csv}");
        // Header plus one line per copy.
        assert_eq!(csv.lines().count(), rows.len() + 1, "{csv}");
    }

    #[test]
    fn duplicate_markdown_escapes_pipes_and_newlines_without_breaking_the_table() {
        let rows = [duplicate_row(1, "a|b\nc", 1, 2, "docs/a.csv")];
        let markdown = render_duplicate_markdown(&rows);
        assert!(
            markdown.starts_with("| 组 | 文件名 | 副本 | 相对路径 | 大小 | 修改时间 |\n"),
            "{markdown}"
        );
        assert!(
            markdown.contains("| 1 | a\\|b<br>c | 1/2 | docs/a.csv | 4096 |"),
            "{markdown}"
        );
        // Header, separator and one row only — the embedded newline is gone.
        assert_eq!(markdown.lines().count(), 3, "{markdown}");
    }

    #[test]
    fn duplicate_report_drops_local_and_remote_qualified_paths() {
        let rows = [
            duplicate_row(1, "report.csv", 1, 2, "docs/report.csv"),
            duplicate_row(1, "report.csv", 2, 2, "/Users/someone/Library/secret.txt"),
            duplicate_row(2, "secret.txt", 1, 2, "drive:docs/secret.txt"),
            duplicate_row(2, "secret.txt", 2, 2, "C:\\Users\\someone\\secret.txt"),
            duplicate_row(3, "passwd", 1, 2, "../../etc/passwd"),
            duplicate_row(3, "passwd", 2, 2, "docs/line\nbreak.txt"),
        ];
        let csv = render_duplicate_csv(&rows);
        assert!(csv.contains("docs/report.csv"), "{csv}");
        for leaked in [
            "Users",
            "secret.txt",
            "C:",
            "drive:",
            "passwd",
            "../",
            "break.txt",
        ] {
            assert!(!csv.contains(leaked), "{leaked} leaked into {csv}");
        }
        assert_eq!(csv.lines().count(), 2, "{csv}");

        let markdown = render_duplicate_markdown(&rows);
        assert!(markdown.contains("docs/report.csv"), "{markdown}");
        for leaked in ["Users", "secret.txt", "drive:", "passwd"] {
            assert!(
                !markdown.contains(leaked),
                "{leaked} leaked into {markdown}"
            );
        }
        assert_eq!(markdown.lines().count(), 3, "{markdown}");
    }
}
