use super::*;
use std::fs::OpenOptions;
use std::io::{self, Write};

pub(super) fn newest_backup(dir: &Path) -> Result<Option<PathBuf>, ConfigSinkError> {
    let entries = fs::read_dir(dir).map_err(|_| ConfigSinkError::BackupFailed)?;
    let mut newest: Option<(u64, PathBuf)> = None;
    for entry in entries {
        let entry = entry.map_err(|_| ConfigSinkError::BackupFailed)?;
        let name = entry.file_name();
        let lossy = name.to_string_lossy();
        let Some(rest) = lossy.strip_prefix(BACKUP_PREFIX) else {
            continue;
        };
        if let Ok(generation) = rest.parse::<u64>()
            && newest
                .as_ref()
                .is_none_or(|(current, _)| generation > *current)
        {
            newest = Some((generation, entry.path()));
        }
    }
    Ok(newest.map(|(_, path)| path))
}

pub(super) fn ensure_data_dir(dir: &Path) -> Result<(), ConfigSinkError> {
    olyvo_journal::ensure_data_dir(dir).map_err(|error| match error.kind() {
        io::ErrorKind::PermissionDenied => ConfigSinkError::PermissionDenied,
        _ => ConfigSinkError::WriteFailed,
    })
}

pub(super) fn ensure_private_file(path: &Path) -> Result<(), ConfigSinkError> {
    olyvo_journal::ensure_private_file_mode(path).map_err(|error| match error.kind() {
        io::ErrorKind::PermissionDenied => ConfigSinkError::PermissionDenied,
        _ => ConfigSinkError::WriteFailed,
    })
}

pub(super) fn read_snapshot(path: &Path) -> Result<Option<Vec<u8>>, ConfigSinkError> {
    match fs::read(path) {
        Ok(bytes) => {
            ensure_private_file(path)?;
            Ok(Some(bytes))
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) if error.kind() == io::ErrorKind::PermissionDenied => {
            Err(ConfigSinkError::PermissionDenied)
        }
        Err(_) => Err(ConfigSinkError::WriteFailed),
    }
}

pub(super) fn write_private_file(path: &Path, bytes: &[u8]) -> Result<(), ConfigSinkError> {
    #[cfg(unix)]
    use std::os::unix::fs::OpenOptionsExt as _;

    let mut options = OpenOptions::new();
    options.write(true).create(true).truncate(true);
    #[cfg(unix)]
    options.mode(0o600);
    let mut file = options.open(path).map_err(|error| match error.kind() {
        io::ErrorKind::PermissionDenied => ConfigSinkError::PermissionDenied,
        _ => ConfigSinkError::WriteFailed,
    })?;
    ensure_private_file(path)?;
    file.write_all(bytes)
        .map_err(|_| ConfigSinkError::WriteFailed)?;
    file.flush().map_err(|_| ConfigSinkError::WriteFailed)?;
    Ok(())
}

/// Read only section headers (`[remote]`) from the app-owned file. Config
/// values (including secrets) are deliberately never parsed or retained.
pub(super) fn section_headers(bytes: Option<&[u8]>) -> Vec<String> {
    let Some(bytes) = bytes else {
        return Vec::new();
    };
    String::from_utf8_lossy(bytes)
        .lines()
        .filter_map(|line| {
            let trimmed = line.trim();
            let name = trimmed.strip_prefix('[')?.strip_suffix(']')?.trim();
            (!name.is_empty()).then(|| name.to_owned())
        })
        .collect()
}

pub(super) fn contains_remote(bytes: Option<&[u8]>, remote: &str) -> bool {
    section_headers(bytes).iter().any(|item| item == remote)
}
