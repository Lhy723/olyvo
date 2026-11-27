//! Privacy-safe row projection for list exports. Paths remain remote-relative;
//! this module performs no I/O and never accepts credentials or local paths.

use crate::views::format::kind_icon_and_label;
use olyvo_catalog::SearchHit;
use olyvo_domain::{CloudEntry, CloudPath, ExportRow};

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

#[cfg(test)]
mod tests {
    use super::rows_from_entries;
    use olyvo_domain::{CloudEntry, CloudPath, render_csv};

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
}
