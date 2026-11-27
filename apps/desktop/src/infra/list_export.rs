//! User-triggered private list export writes. Files are always new (`create_new`)
//! and `0600`; an existing path is never silently overwritten.

use olyvo_domain::ExportFormat;
use std::{
    fs::OpenOptions,
    io::{self, Write},
    path::Path,
};

pub(crate) fn suggested_name(format: ExportFormat) -> String {
    format!("olyvo-list-{}", format.extension())
}

pub(crate) fn write_private(path: &Path, contents: &str) -> io::Result<()> {
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt as _;
        options.mode(0o600);
    }
    let mut file = options.open(path)?;
    file.write_all(contents.as_bytes())?;
    file.flush()?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::{suggested_name, write_private};
    use olyvo_domain::ExportFormat;
    use std::fs;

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
