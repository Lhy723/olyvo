//! Read-only CLI directory comparison. Formatting stays in `olyvo-domain`;
//! this module only performs two explicit `lsjson` reads and prints the result.

use super::{display_text, parse_path, rclone_error_label, rclone_failure_hint, usage_error};
use olyvo_domain::{
    CloudEntry, CloudPath, ExportRow, FolderDiffEntry, FolderDiffSummary, compare_directories,
    render_csv, render_markdown,
};
use olyvo_rclone::RcloneClient;
use std::process::ExitCode;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum OutputFormat {
    Text,
    Csv,
    Markdown,
}

pub(super) fn run(client: &RcloneClient, args: &[String]) -> ExitCode {
    let mut paths = Vec::new();
    let mut format = OutputFormat::Text;
    let mut index = 0;
    while index < args.len() {
        match args[index].as_str() {
            "--format" => {
                index += 1;
                let Some(raw) = args.get(index) else {
                    return usage_error(
                        "folder-diff",
                        "<左侧目录> <右侧目录> [--format text|csv|markdown]",
                        "folder-diff drive:docs s3:backup --format csv",
                    );
                };
                format = match raw.as_str() {
                    "text" => OutputFormat::Text,
                    "csv" => OutputFormat::Csv,
                    "markdown" => OutputFormat::Markdown,
                    _ => {
                        return usage_error(
                            "folder-diff",
                            "<左侧目录> <右侧目录> [--format text|csv|markdown]",
                            "folder-diff drive:docs s3:backup --format markdown",
                        );
                    }
                };
            }
            value if value.starts_with("--") => {
                return usage_error(
                    "folder-diff",
                    "<左侧目录> <右侧目录> [--format text|csv|markdown]",
                    "folder-diff drive:docs s3:backup",
                );
            }
            value => paths.push(value),
        }
        index += 1;
    }
    let [left_raw, right_raw] = paths.as_slice() else {
        return usage_error(
            "folder-diff",
            "<左侧目录> <右侧目录> [--format text|csv|markdown]",
            "folder-diff drive:docs s3:backup --format csv",
        );
    };
    let left = match parse_path("左侧目录", left_raw) {
        Ok(path) => path,
        Err(code) => return code,
    };
    let right = match parse_path("右侧目录", right_raw) {
        Ok(path) => path,
        Err(code) => return code,
    };
    let left_entries = match list_directory(client, &left, "左侧") {
        Ok(entries) => entries,
        Err(code) => return code,
    };
    let right_entries = match list_directory(client, &right, "右侧") {
        Ok(entries) => entries,
        Err(code) => return code,
    };
    let summary = compare_directories(&left_entries, &right_entries);
    let output = match format {
        OutputFormat::Text => render_text(&left, &right, &summary),
        OutputFormat::Csv => render_csv(&export_rows(&summary)),
        OutputFormat::Markdown => render_markdown(&export_rows(&summary)),
    };
    print!("{output}");
    ExitCode::SUCCESS
}

fn list_directory(
    client: &RcloneClient,
    path: &CloudPath,
    side: &str,
) -> Result<Vec<CloudEntry>, ExitCode> {
    client.list_directory(path).map_err(|error| {
        println!(
            "status: 无法读取{side}目录 `{}`({})。",
            display_text(&path.to_string()),
            rclone_error_label(&error)
        );
        println!("{}", rclone_failure_hint(&error));
        println!("next: 检查网络或授权后重试;没有修改任何云盘文件。");
        ExitCode::FAILURE
    })
}

fn export_rows(summary: &FolderDiffSummary) -> Vec<ExportRow> {
    summary
        .entries
        .iter()
        .map(|entry| match entry {
            FolderDiffEntry::OnlyInLeft(entry) => row("仅左侧", entry),
            FolderDiffEntry::OnlyInRight(entry) => row("仅右侧", entry),
            FolderDiffEntry::SizeMismatch { left, .. } => row("元数据不同", left),
            FolderDiffEntry::Identical { left, .. } => row("一致", left),
        })
        .collect()
}

fn row(kind: &str, entry: &CloudEntry) -> ExportRow {
    ExportRow {
        name: entry.name.clone(),
        relative_path: entry.name.clone(),
        kind: if entry.is_dir {
            format!("{kind} · 文件夹")
        } else {
            format!("{kind} · 文件")
        },
        size_bytes: entry.bytes,
        modified_at: entry.modified_at.clone(),
    }
}

fn render_text(left: &CloudPath, right: &CloudPath, summary: &FolderDiffSummary) -> String {
    let mut output = format!(
        "只读目录对比: {} ↔ {}\n仅左侧: {} · 仅右侧: {} · 元数据不同: {} · 一致: {}\n",
        display_text(&left.to_string()),
        display_text(&right.to_string()),
        summary.only_left,
        summary.only_right,
        summary.mismatched,
        summary.identical,
    );
    if summary.entries.is_empty() {
        output.push_str("两侧目录均为空。\n");
    }
    for entry in &summary.entries {
        let (label, item) = match entry {
            FolderDiffEntry::OnlyInLeft(item) => ("仅左侧", item),
            FolderDiffEntry::OnlyInRight(item) => ("仅右侧", item),
            FolderDiffEntry::SizeMismatch { left, .. } => ("元数据不同", left),
            FolderDiffEntry::Identical { left, .. } => ("一致", left),
        };
        output.push_str(&format!(
            "[{label}] {}  {}  {}\n",
            if item.is_dir { "DIR " } else { "FILE" },
            item.bytes
                .map(|bytes| bytes.to_string())
                .unwrap_or_else(|| "未知".to_owned()),
            display_text(&item.name),
        ));
    }
    output.push_str("只读完成: 未复制、覆盖、删除或移动任何文件。\n");
    output
}
