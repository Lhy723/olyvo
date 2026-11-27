//! Single home for Olyvo's private (`0600`) local writes.
//!
//! Every file the desktop app persists — workspace presets, saved searches,
//! pinned folders, diagnostics exports and list exports — is created through one
//! of the helpers below, so the invariants (a private directory, a `0600` file,
//! `sync_all` before the file is visible, an atomic replace, and no silent
//! overwrite) are defined exactly once and cannot drift between stores.

use olyvo_journal::{ensure_data_dir, ensure_private_file_mode};
use std::{
    fs::{self, OpenOptions},
    io::{self, Write as _},
    path::Path,
    sync::atomic::{AtomicU64, Ordering},
};

/// Distinguishes concurrent temp files written by the same process.
static NEXT_TEMP: AtomicU64 = AtomicU64::new(0);

/// Replaces `path` with `bytes` through a private sibling temp file.
///
/// The parent directory is created (or narrowed) to `0700`, the temp file is
/// opened `create_new` + `0600` + `sync_all`, and the final `rename` is atomic
/// on the same filesystem — a crash can never leave half a document and the
/// destination is never world-readable. Any failure removes the temp file before
/// returning, so no partial artefact is left behind.
pub(crate) fn write_private_atomic(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let parent = path
        .parent()
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "missing data directory"))?;
    ensure_data_dir(parent)?;
    let stem = path.file_name().map_or_else(
        || String::from("private"),
        |name| name.to_string_lossy().into_owned(),
    );
    let temp = parent.join(format!(
        ".{stem}.{}.{}.tmp",
        std::process::id(),
        NEXT_TEMP.fetch_add(1, Ordering::Relaxed)
    ));
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt as _;
        options.mode(0o600);
    }
    let mut file = options.open(&temp)?;
    let result = (|| {
        ensure_private_file_mode(&temp)?;
        file.write_all(bytes)?;
        file.sync_all()
    })();
    drop(file);
    if let Err(error) = result {
        let _ = fs::remove_file(&temp);
        return Err(error);
    }
    if let Err(error) = fs::rename(&temp, path) {
        let _ = fs::remove_file(&temp);
        return Err(error);
    }
    Ok(())
}

/// Creates a brand-new `0600` file holding `bytes` and fsyncs it.
///
/// `create_new` turns an existing path into an `AlreadyExists` error, so a
/// user-chosen export target is never silently overwritten. The caller picks a
/// unique final name, so there is no temp file or rename — only one durable
/// write. Unlike [`write_private_atomic`] the parent directory is left as the
/// user chose it: the destination may be an ordinary folder (e.g. the export
/// dialog's `HOME`) that must not be narrowed to `0700`.
pub(crate) fn write_private_new(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt as _;
        options.mode(0o600);
    }
    let mut file = options.open(path)?;
    let result = (|| {
        ensure_private_file_mode(path)?;
        file.write_all(bytes)?;
        file.sync_all()
    })();
    drop(file);
    if let Err(error) = result {
        let _ = fs::remove_file(path);
        return Err(error);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::{write_private_atomic, write_private_new};
    use std::{
        fs,
        path::{Path, PathBuf},
    };

    struct TempDir(PathBuf);

    impl TempDir {
        fn new(tag: &str) -> Self {
            let path = std::env::temp_dir().join(format!(
                "olyvo-private-fs-{tag}-{}-{}",
                std::process::id(),
                std::thread::current().name().unwrap_or("main")
            ));
            let _ = fs::remove_dir_all(&path);
            fs::create_dir_all(&path).unwrap();
            Self(path)
        }

        fn path(&self) -> &Path {
            &self.0
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[cfg(unix)]
    fn mode_of(path: &Path) -> u32 {
        use std::os::unix::fs::PermissionsExt as _;
        fs::metadata(path).unwrap().permissions().mode() & 0o777
    }

    #[test]
    fn atomic_write_replaces_atomically_with_private_modes_and_no_residue() {
        let dir = TempDir::new("atomic");
        let target = dir.path().join("store.json");

        write_private_atomic(&target, b"first").unwrap();
        assert_eq!(fs::read_to_string(&target).unwrap(), "first");
        write_private_atomic(&target, b"second").unwrap();
        assert_eq!(fs::read_to_string(&target).unwrap(), "second");
        assert_eq!(
            fs::read_dir(dir.path()).unwrap().count(),
            1,
            "no temp residue"
        );

        #[cfg(unix)]
        {
            assert_eq!(mode_of(dir.path()), 0o700, "parent must be 0700");
            assert_eq!(mode_of(&target), 0o600, "file must be 0600");
        }
    }

    #[test]
    fn atomic_write_creates_a_missing_parent_as_a_private_directory() {
        let dir = TempDir::new("atomic-parent");
        let nested = dir.path().join("nested");
        let target = nested.join("store.json");
        write_private_atomic(&target, b"x").unwrap();
        assert_eq!(fs::read_to_string(&target).unwrap(), "x");
        #[cfg(unix)]
        assert_eq!(mode_of(&nested), 0o700);
    }

    #[test]
    fn new_write_is_private_and_never_overwrites() {
        let dir = TempDir::new("new");
        // A plain, user-owned parent must keep its mode — write_private_new does
        // not narrow an arbitrary export directory.
        let target = dir.path().join("export.csv");
        #[cfg(unix)]
        let parent_mode_before = mode_of(dir.path());

        write_private_new(&target, b"first").unwrap();
        assert_eq!(fs::read_to_string(&target).unwrap(), "first");
        assert!(write_private_new(&target, b"second").is_err());
        assert_eq!(fs::read_to_string(&target).unwrap(), "first");

        #[cfg(unix)]
        {
            assert_eq!(mode_of(&target), 0o600);
            assert_eq!(
                mode_of(dir.path()),
                parent_mode_before,
                "the export directory must not be narrowed"
            );
        }
    }

    #[test]
    fn new_write_leaves_no_partial_file_when_the_open_fails() {
        let dir = TempDir::new("new-fail");
        let missing = dir.path().join("does-not-exist").join("export.csv");
        assert!(write_private_new(&missing, b"x").is_err());
        assert!(!missing.exists());
    }
}
