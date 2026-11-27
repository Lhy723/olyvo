//! Pure, privacy-preserving list exporters. No I/O, credentials, tokens,
//! account names or local absolute paths are accepted by this module.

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

#[cfg(test)]
mod tests {
    use super::{ExportFormat, ExportRow, render_csv, render_markdown};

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
}
