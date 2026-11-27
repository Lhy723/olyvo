//! User-triggered private list and receipt export writes. Files are always new
//! (`create_new`) and `0600`; an existing path is never silently overwritten.

use crate::infra::private_fs::write_private_new;
use olyvo_domain::ExportFormat;
use std::{io, path::Path};

pub(crate) fn suggested_name(format: ExportFormat) -> String {
    format!("olyvo-list-{}", format.extension())
}

/// Suggested file name for a receipt export (CSV/Markdown).
pub(crate) fn suggested_receipt_name(format: ExportFormat) -> String {
    format!("olyvo-receipt-{}", format.extension())
}

/// Writes one export through the single private `0600` helper
/// (`infra::private_fs::write_private_new`): a brand-new file, fsynced, never an
/// overwrite.
pub(crate) fn write_private(path: &Path, contents: &str) -> io::Result<()> {
    write_private_new(path, contents.as_bytes())
}

#[cfg(test)]
mod tests {
    use super::{suggested_name, suggested_receipt_name, write_private};
    use olyvo_domain::ExportFormat;
    use std::fs;

    #[test]
    fn suggested_names_carry_the_format_extension() {
        assert_eq!(suggested_name(ExportFormat::Csv), "olyvo-list-csv");
        assert_eq!(suggested_name(ExportFormat::Markdown), "olyvo-list-md");
        assert_eq!(
            suggested_receipt_name(ExportFormat::Csv),
            "olyvo-receipt-csv"
        );
        assert_eq!(
            suggested_receipt_name(ExportFormat::Markdown),
            "olyvo-receipt-md"
        );
    }

    #[test]
    fn export_is_private_and_never_overwrites_an_existing_file() {
        let dir = std::env::temp_dir().join(format!(
            "olyvo-list-export-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .as_nanos()
        ));
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join(suggested_name(ExportFormat::Csv));
        write_private(&path, "first").unwrap();
        assert!(write_private(&path, "second").is_err());
        assert_eq!(fs::read_to_string(&path).unwrap(), "first");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            assert_eq!(
                fs::metadata(&path).unwrap().permissions().mode() & 0o777,
                0o600
            );
        }
        let _ = fs::remove_dir_all(&dir);
    }
}
