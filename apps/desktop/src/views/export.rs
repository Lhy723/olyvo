//! Privacy-safe row projection for list and receipt exports. Paths remain
//! remote-relative; this module performs no I/O and never accepts credentials
//! or local paths.

use crate::models::feedback::cause_label;
use crate::views::format::kind_icon_and_label;
use olyvo_catalog::SearchHit;
use olyvo_domain::{
    CloudEntry, CloudPath, ExportRow, ReceiptExportRow, ReceiptStatus, TransferReceipt,
};

pub(crate) fn rows_from_entries<'a>(
    parent: &CloudPath,
    entries: impl IntoIterator<Item = &'a CloudEntry>,
) -> Vec<ExportRow> {
    entries
        .into_iter()
        .filter_map(|entry| {
            let path = parent.join(&entry.name).ok()?;
            Some(row_from_entry(&entry.name, path.relative_path(), entry))
        })
        .collect()
}

/// Export rows for the *selected subset* of a listing.
///
/// An export launched from a multi-selection must never widen to the folder it
/// was launched in, so the only rows that reach `domain::export` are the ones
/// the user selected, in the pane's visible order. Redaction is unchanged:
/// [`rows_from_entries`] still projects remote-relative paths only.
pub(crate) fn rows_from_selected(parent: &CloudPath, selected: &[CloudEntry]) -> Vec<ExportRow> {
    rows_from_entries(parent, selected.iter())
}

pub(crate) fn row_from_entry(name: &str, relative_path: &str, entry: &CloudEntry) -> ExportRow {
    let (_, kind) = kind_icon_and_label(entry);
    ExportRow {
        name: name.to_owned(),
        relative_path: relative_path.to_owned(),
        kind: kind.to_owned(),
        size_bytes: entry.bytes,
        modified_at: entry.modified_at.clone(),
    }
}

pub(crate) fn row_from_hit(hit: &SearchHit) -> ExportRow {
    let kind = if hit.is_dir { "文件夹" } else { "文件" };
    ExportRow {
        name: hit.name.clone(),
        relative_path: hit.path.clone(),
        kind: kind.to_owned(),
        size_bytes: hit.size_bytes,
        modified_at: hit.modified_at.map(|timestamp| timestamp.to_string()),
    }
}

/// Status bucket of one exported receipt line.
///
/// `已校验` / `已跳过` / `失败` are the three outcome buckets; a write whose
/// size or content was never confirmed is exported as `已写入（未校验）`
/// instead of borrowing `已校验`, and an item without an outcome is `未开始`.
/// The export never upgrades evidence the receipt did not observe.
pub(crate) fn receipt_status_label(status: ReceiptStatus) -> &'static str {
    match status {
        ReceiptStatus::VerifiedSize | ReceiptStatus::VerifiedSha256 => "已校验",
        ReceiptStatus::SkippedSameName => "已跳过",
        ReceiptStatus::Failed => "失败",
        ReceiptStatus::CopiedUnverified => "已写入（未校验）",
    }
}

/// The fixed label for an item that never started. Pending is not an outcome,
/// so it can never be exported as copied, skipped or verified.
pub(crate) const RECEIPT_NOT_STARTED_LABEL: &str = "未开始";

/// Projects one in-memory receipt into export rows.
///
/// Every row carries only the destination-relative path, the status bucket and
/// (for failures) the typed cause label. Remotes, account names, credentials and
/// local filesystem paths are never read here, so they cannot be exported.
pub(crate) fn receipt_rows(receipt: &TransferReceipt) -> Vec<ReceiptExportRow> {
    let mut rows: Vec<ReceiptExportRow> = receipt
        .items()
        .iter()
        .map(|item| ReceiptExportRow {
            relative_path: item.relative_path().to_owned(),
            status: receipt_status_label(item.status()).to_owned(),
            cause: item.cause().map(|cause| cause_label(cause).to_owned()),
        })
        .collect();
    rows.extend(receipt.not_started().iter().map(|path| ReceiptExportRow {
        relative_path: path.clone(),
        status: RECEIPT_NOT_STARTED_LABEL.to_owned(),
        cause: None,
    }));
    rows
}

#[cfg(test)]
mod tests {
    use super::{RECEIPT_NOT_STARTED_LABEL, receipt_rows, receipt_status_label, rows_from_entries};
    use olyvo_domain::{
        CloudEntry, CloudPath, CopyItemStatus, CopyPreviewItem, FailureCause, HashCapability,
        ReceiptState, ReceiptStatus, TransferDirectory, TransferFile, TransferManifest,
        TransferReceipt, VerificationLevel, render_csv, render_receipt_csv,
        render_receipt_markdown,
    };
    use std::collections::HashMap;

    fn entry(name: &str, bytes: u64) -> CloudEntry {
        CloudEntry {
            name: name.to_owned(),
            is_dir: false,
            bytes: Some(bytes),
            mime_type: None,
            modified_at: Some("2026-11-27T10:00:00Z".to_owned()),
        }
    }

    #[test]
    fn selection_export_contains_only_the_selected_subset() {
        let parent = CloudPath::parse("drive:docs").unwrap();
        let listing = [
            entry("alpha.csv", 1),
            entry("beta.csv", 2),
            entry("gamma.csv", 3),
            entry("delta.csv", 4),
        ];
        // Selected rows arrive in visible order, not click order.
        let selected = [listing[3].clone(), listing[1].clone()];
        let rows = super::rows_from_selected(&parent, &selected);
        assert_eq!(rows.len(), 2, "an export must not widen to the folder");
        assert_eq!(
            rows.iter()
                .map(|row| row.relative_path.as_str())
                .collect::<Vec<_>>(),
            vec!["docs/delta.csv", "docs/beta.csv"]
        );

        let csv = olyvo_domain::render_csv(&rows);
        assert!(csv.contains("docs/delta.csv"), "{csv}");
        assert!(csv.contains("docs/beta.csv"), "{csv}");
        for unselected in ["alpha.csv", "gamma.csv"] {
            assert!(!csv.contains(unselected), "{unselected} leaked into {csv}");
        }
        // Redaction is unchanged: remote name and local paths never appear.
        assert!(!csv.contains("drive:"), "{csv}");
        assert!(!csv.contains("/Users/"), "{csv}");
    }

    #[test]
    fn directory_export_keeps_only_remote_relative_metadata() {
        let parent = CloudPath::parse("drive:docs").unwrap();
        let entry = CloudEntry {
            name: "report.csv".to_owned(),
            is_dir: false,
            bytes: None,
            mime_type: Some("text/csv".to_owned()),
            modified_at: None,
        };
        let rows = rows_from_entries(&parent, [&entry]);
        assert_eq!(rows[0].relative_path, "docs/report.csv");
        let csv = render_csv(&rows);
        assert!(csv.contains("docs/report.csv"));
        assert!(!csv.contains("drive:"));
        assert!(!csv.contains("/Users/"));
        assert!(!csv.contains("rclone.conf"));
        assert!(csv.contains(",未知,"));
    }

    fn file(path: &str, status: CopyItemStatus, verification: VerificationLevel) -> TransferFile {
        TransferFile {
            relative_path: path.to_owned(),
            bytes: Some(10),
            status,
            verification,
        }
    }

    fn receipt(causes: &[(&str, FailureCause)]) -> TransferReceipt {
        let manifest = TransferManifest::new(
            CloudPath::parse("drive:secret_source").unwrap(),
            CloudPath::parse("backup:secret_destination").unwrap(),
            vec![CopyPreviewItem {
                name: "docs".to_owned(),
                is_dir: true,
                bytes: None,
            }],
            vec![
                file(
                    "docs/verified.csv",
                    CopyItemStatus::Copied,
                    VerificationLevel::Hash,
                ),
                file(
                    "docs/unverified.csv",
                    CopyItemStatus::Copied,
                    VerificationLevel::Presence,
                ),
                file(
                    "docs/=CMD|1.xlsx",
                    CopyItemStatus::Skipped,
                    VerificationLevel::Size,
                ),
                file(
                    "docs/failed.csv",
                    CopyItemStatus::Failed,
                    VerificationLevel::None,
                ),
                file(
                    "docs/pending.csv",
                    CopyItemStatus::Pending,
                    VerificationLevel::None,
                ),
            ],
            vec![TransferDirectory {
                relative_path: "docs/empty".to_owned(),
                status: CopyItemStatus::Copied,
                verification: VerificationLevel::Presence,
            }],
        )
        .unwrap();
        let causes: HashMap<String, FailureCause> = causes
            .iter()
            .map(|(path, cause)| ((*path).to_owned(), *cause))
            .collect();
        TransferReceipt::from_manifest(
            "run-1",
            ReceiptState::Failed,
            &manifest,
            HashCapability::Sha256,
            &causes,
        )
        .unwrap()
    }

    #[test]
    fn receipt_export_rows_use_honest_status_buckets() {
        let receipt = receipt(&[("docs/failed.csv", FailureCause::Network)]);
        let rows = receipt_rows(&receipt);
        let status_of = |path: &str| {
            rows.iter()
                .find(|row| row.relative_path == path)
                .map(|row| row.status.as_str())
                .unwrap_or("<missing>")
        };
        assert_eq!(status_of("docs/verified.csv"), "已校验");
        assert_eq!(status_of("docs/unverified.csv"), "已写入（未校验）");
        assert_eq!(status_of("docs/=CMD|1.xlsx"), "已跳过");
        assert_eq!(status_of("docs/failed.csv"), "失败");
        assert_eq!(status_of("docs/empty"), "已写入（未校验）");
        assert_eq!(status_of("docs/pending.csv"), RECEIPT_NOT_STARTED_LABEL);

        let failed = rows
            .iter()
            .find(|row| row.relative_path == "docs/failed.csv")
            .unwrap();
        assert_eq!(failed.cause.as_deref(), Some("网络中断"));
        assert!(
            rows.iter()
                .filter(|row| row.relative_path != "docs/failed.csv")
                .all(|row| row.cause.is_none()),
            "only a failed line may carry a cause"
        );
        assert_eq!(
            receipt_status_label(ReceiptStatus::VerifiedSha256),
            "已校验"
        );
        assert_ne!(
            receipt_status_label(ReceiptStatus::CopiedUnverified),
            "已校验"
        );
    }

    #[test]
    fn receipt_export_never_leaks_remotes_credentials_or_local_paths() {
        let receipt = receipt(&[("docs/failed.csv", FailureCause::Auth)]);
        let rows = receipt_rows(&receipt);
        let csv = render_receipt_csv(&rows);
        let markdown = render_receipt_markdown(&rows);
        for leaked in [
            "secret_source",
            "secret_destination",
            "drive:",
            "backup:",
            "/Users/",
            "rclone.conf",
            "token",
            "Authorization",
        ] {
            assert!(!csv.contains(leaked), "{leaked} leaked into {csv}");
            assert!(
                !markdown.contains(leaked),
                "{leaked} leaked into {markdown}"
            );
        }
        // The failure reason is exported as a plain-language cause, never as
        // raw provider output.
        assert!(csv.contains("登录已失效"), "{csv}");
        assert!(csv.contains("docs/verified.csv"), "{csv}");
        assert!(markdown.contains("docs/verified.csv"), "{markdown}");
    }

    #[test]
    fn receipt_export_escapes_formula_injection_in_a_file_name() {
        let receipt = receipt(&[("docs/failed.csv", FailureCause::Network)]);
        let csv = render_receipt_csv(&receipt_rows(&receipt));
        // The row's path starts with `docs/`, so the formula guard is tested on
        // a root-level path, which the projection passes through unchanged.
        assert!(csv.contains("docs/=CMD|1.xlsx"), "{csv}");
        let injected = olyvo_domain::ReceiptExportRow {
            relative_path: "=HYPERLINK(1).xlsx".to_owned(),
            status: "失败".to_owned(),
            cause: Some("-1+cmd|x".to_owned()),
        };
        let csv = render_receipt_csv(std::slice::from_ref(&injected));
        assert!(csv.contains("'=HYPERLINK"), "{csv}");
        assert!(csv.contains("'-1+cmd|x"), "{csv}");
        // Markdown is never spreadsheet input, so the file name stays readable
        // there; only the CSV cells carry the `'` guard.
        let markdown = render_receipt_markdown(&[injected]);
        assert!(markdown.contains("=HYPERLINK(1).xlsx"), "{markdown}");
    }
}
