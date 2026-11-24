//! Where the `rclone` executable comes from.
//!
//! macOS launches a double-clicked `.app` with a minimal `PATH`
//! (`/usr/bin:/bin:/usr/sbin:/sbin`), so a bare `PathBuf::from("rclone")`
//! cannot work on a clean account even though `scripts/package_macos.sh`
//! ships a copy in `Contents/Resources`. Resolution therefore tries, in order:
//!
//! 1. the sibling `../Resources/rclone` of `Contents/MacOS/<binary>`,
//! 2. `rclone` on `PATH` (terminal launches, development),
//! 3. the well-known macOS install directories,
//! 4. the bare name, so the existing `probe()` reports an actionable error.
//!
//! Only regular, executable files are accepted and a symlinked bundle copy is
//! rejected: the bundle is a trusted boundary and must not be redirected out
//! of it. No environment variable or user setting may override the order.

use std::{
    ffi::OsStr,
    path::{Path, PathBuf},
    sync::OnceLock,
};

/// Where a resolved `rclone` was found. Closed vocabulary: it is shown in the
/// diagnostics export, which must never contain an absolute path.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RcloneSource {
    /// `Olyvo.app/Contents/Resources/rclone` next to the running binary.
    Bundled,
    /// An executable named `rclone` on `PATH`.
    PathEnv,
    /// A well-known macOS install directory (`/opt/homebrew/bin`, `/usr/local/bin`).
    WellKnownSystem,
    /// Nothing was found; the bare name is handed to `probe()` unchanged.
    FallbackName,
}

impl RcloneSource {
    /// Label for the diagnostics export, which must not leak a path.
    pub const fn label(self) -> &'static str {
        match self {
            Self::Bundled => "内置",
            Self::PathEnv => "PATH",
            Self::WellKnownSystem => "系统目录",
            Self::FallbackName => "未找到",
        }
    }
}

/// The resolved executable and how it was found.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedRclone {
    pub path: PathBuf,
    pub source: RcloneSource,
}

/// Resolution is a few `stat` calls over a fixed candidate list; doing it once
/// per process also keeps every client (catalog, backend, config sink) on the
/// same executable.
pub fn resolve_rclone_executable() -> &'static ResolvedRclone {
    static RESOLVED: OnceLock<ResolvedRclone> = OnceLock::new();
    RESOLVED.get_or_init(|| {
        resolve_with(
            std::env::current_exe().ok().as_deref(),
            std::env::var_os("PATH").as_deref(),
            well_known_paths(),
        )
    })
}

/// Test seam: the real resolver is `resolve_rclone_executable`.
fn resolve_with(
    current_exe: Option<&Path>,
    path_var: Option<&OsStr>,
    well_known: &[PathBuf],
) -> ResolvedRclone {
    if let Some(bundled) = current_exe.and_then(bundled_sibling) {
        return ResolvedRclone {
            path: bundled,
            source: RcloneSource::Bundled,
        };
    }

    if let Some(found) = path_var.and_then(|path| {
        find_in(
            Path::new("rclone"),
            std::env::split_paths(path).filter(|dir| !dir.as_os_str().is_empty()),
        )
    }) {
        return ResolvedRclone {
            path: found,
            source: RcloneSource::PathEnv,
        };
    }

    if let Some(found) = well_known
        .iter()
        .find(|candidate| is_trusted_executable(candidate))
    {
        return ResolvedRclone {
            path: found.clone(),
            source: RcloneSource::WellKnownSystem,
        };
    }

    ResolvedRclone {
        path: PathBuf::from("rclone"),
        source: RcloneSource::FallbackName,
    }
}

fn well_known_paths() -> &'static [PathBuf] {
    #[cfg(target_os = "macos")]
    {
        static WELL_KNOWN: OnceLock<Vec<PathBuf>> = OnceLock::new();
        WELL_KNOWN.get_or_init(|| {
            vec![
                PathBuf::from("/opt/homebrew/bin/rclone"),
                PathBuf::from("/usr/local/bin/rclone"),
            ]
        })
    }
    #[cfg(not(target_os = "macos"))]
    {
        &[]
    }
}

/// `.../Olyvo.app/Contents/MacOS/<binary>` → `.../Olyvo.app/Contents/Resources/rclone`.
fn bundled_sibling(current_exe: &Path) -> Option<PathBuf> {
    let macos_dir = current_exe.parent()?;
    if macos_dir.file_name()? != "MacOS" {
        return None;
    }
    let contents = macos_dir.parent()?;
    if contents.file_name()? != "Contents" {
        return None;
    }
    let candidate = contents.join("Resources").join("rclone");
    is_trusted_executable(&candidate).then_some(candidate)
}

/// A regular executable file. A symlink is rejected so a tampered bundle cannot
/// point the copy outside itself; `is_executable_file` already rejects
/// directories and non-executable files.
fn is_trusted_executable(path: &Path) -> bool {
    let Ok(link_meta) = std::fs::symlink_metadata(path) else {
        return false;
    };
    if link_meta.file_type().is_symlink() {
        return false;
    }
    let Ok(metadata) = std::fs::metadata(path) else {
        return false;
    };
    if !metadata.is_file() {
        return false;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        metadata.permissions().mode() & 0o111 != 0
    }
    #[cfg(not(unix))]
    {
        true
    }
}

fn find_in(executable: &Path, directories: impl IntoIterator<Item = PathBuf>) -> Option<PathBuf> {
    let name = executable.file_name()?;
    for directory in directories {
        let candidate = directory.join(name);
        if is_trusted_executable(&candidate) {
            return Some(candidate);
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    fn temp_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "olyvo-discovery-{tag}-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn write_executable(path: &Path) {
        std::fs::write(path, "#!/bin/sh\nexit 0\n").unwrap();
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).unwrap();
    }

    fn bundle(root: &Path) -> PathBuf {
        let macos = root.join("Olyvo.app/Contents/MacOS");
        let resources = root.join("Olyvo.app/Contents/Resources");
        std::fs::create_dir_all(&macos).unwrap();
        std::fs::create_dir_all(&resources).unwrap();
        write_executable(&macos.join("olyvo-desktop"));
        macos.join("olyvo-desktop")
    }

    #[test]
    fn bundled_copy_wins_over_path() {
        let root = temp_dir("bundled");
        let exe = bundle(&root);
        let bundled = root.join("Olyvo.app/Contents/Resources/rclone");
        write_executable(&bundled);

        let bin = root.join("bin");
        std::fs::create_dir_all(&bin).unwrap();
        write_executable(&bin.join("rclone"));

        let resolved = resolve_with(Some(&exe), Some(OsStr::new(bin.to_str().unwrap())), &[]);
        assert_eq!(resolved.source, RcloneSource::Bundled);
        assert_eq!(resolved.path, bundled);
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn path_is_used_when_the_bundle_has_no_rclone() {
        let root = temp_dir("path");
        let exe = bundle(&root);
        let bin = root.join("bin");
        std::fs::create_dir_all(&bin).unwrap();
        write_executable(&bin.join("rclone"));

        let resolved = resolve_with(Some(&exe), Some(OsStr::new(bin.to_str().unwrap())), &[]);
        assert_eq!(resolved.source, RcloneSource::PathEnv);
        assert_eq!(resolved.path, bin.join("rclone"));
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn well_known_directory_is_the_last_resort_without_path() {
        let root = temp_dir("wellknown");
        let bin = root.join("system-bin");
        std::fs::create_dir_all(&bin).unwrap();
        write_executable(&bin.join("rclone"));

        let resolved = resolve_with(None, Some(OsStr::new("")), &[bin.join("rclone")]);
        assert_eq!(resolved.source, RcloneSource::WellKnownSystem);
        assert_eq!(resolved.path, bin.join("rclone"));
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn non_executable_bundle_copy_is_skipped() {
        let root = temp_dir("nonexec");
        let exe = bundle(&root);
        let bundled = root.join("Olyvo.app/Contents/Resources/rclone");
        std::fs::write(&bundled, "not a binary").unwrap();
        std::fs::set_permissions(&bundled, std::fs::Permissions::from_mode(0o644)).unwrap();

        let bin = root.join("bin");
        std::fs::create_dir_all(&bin).unwrap();
        write_executable(&bin.join("rclone"));

        let resolved = resolve_with(Some(&exe), Some(OsStr::new(bin.to_str().unwrap())), &[]);
        assert_eq!(resolved.source, RcloneSource::PathEnv);
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn symlinked_bundle_copy_is_rejected() {
        let root = temp_dir("symlink");
        let exe = bundle(&root);
        let outside = root.join("outside-rclone");
        write_executable(&outside);
        let bundled = root.join("Olyvo.app/Contents/Resources/rclone");
        std::os::unix::fs::symlink(&outside, &bundled).unwrap();

        let resolved = resolve_with(Some(&exe), Some(OsStr::new("")), &[]);
        assert_eq!(resolved.source, RcloneSource::FallbackName);
        assert_eq!(resolved.path, PathBuf::from("rclone"));
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn nothing_found_falls_back_to_the_bare_name() {
        let resolved = resolve_with(None, Some(OsStr::new("")), &[]);
        assert_eq!(resolved.source, RcloneSource::FallbackName);
        assert_eq!(resolved.path, PathBuf::from("rclone"));
        assert_eq!(RcloneSource::FallbackName.label(), "未找到");
    }

    #[test]
    fn labels_are_a_closed_vocabulary_without_paths() {
        for (source, label) in [
            (RcloneSource::Bundled, "内置"),
            (RcloneSource::PathEnv, "PATH"),
            (RcloneSource::WellKnownSystem, "系统目录"),
            (RcloneSource::FallbackName, "未找到"),
        ] {
            assert_eq!(source.label(), label);
            assert!(!label.contains('/'));
        }
    }
}
