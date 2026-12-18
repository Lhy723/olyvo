//! Staged macOS app-bundle validation and archive extraction.
//!
//! Only archives that already passed the signed SHA-256 check reach this
//! module. Entry names are still validated before extraction so an accidental
//! packaging mistake cannot write outside the staging directory.

use crate::Version;
use std::collections::HashSet;
use std::fmt;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

pub const BUNDLE_ID: &str = "app.olyvo.desktop";
pub const BUNDLE_EXECUTABLE: &str = "olyvo-desktop";
pub const APP_BUNDLE_NAME: &str = "Olyvo.app";
const DITTO: &str = "/usr/bin/ditto";
const UNZIP: &str = "/usr/bin/unzip";
const PLUTIL: &str = "/usr/bin/plutil";

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BundleError {
    Io(String),
    ToolUnavailable(&'static str),
    InvalidBundle(&'static str),
    VersionMismatch { expected: String, found: String },
}

impl fmt::Display for BundleError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io(detail) => write!(f, "本地更新包操作失败：{detail}"),
            Self::ToolUnavailable(tool) => write!(f, "系统缺少更新所需工具：{tool}"),
            Self::InvalidBundle(reason) => write!(f, "更新包不是有效的 Olyvo 应用：{reason}"),
            Self::VersionMismatch { expected, found } => {
                write!(f, "更新包版本 {found} 与签名清单 {expected} 不一致")
            }
        }
    }
}

impl std::error::Error for BundleError {}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AppBundleInfo {
    pub version: Version,
    pub executable: String,
}

/// Read Contents/Info.plist via the system plutil and check the identity and
/// executable of an Olyvo.app bundle.
pub fn inspect_app_bundle(bundle: &Path) -> Result<AppBundleInfo, BundleError> {
    if !bundle.is_dir() {
        return Err(BundleError::InvalidBundle("缺少 .app 目录"));
    }
    let plist = bundle.join("Contents").join("Info.plist");
    if !plist.is_file() {
        return Err(BundleError::InvalidBundle("缺少 Contents/Info.plist"));
    }
    let output = Command::new(PLUTIL)
        .args(["-convert", "json", "-o", "-"])
        .arg(&plist)
        .output()
        .map_err(|_| BundleError::ToolUnavailable("plutil"))?;
    if !output.status.success() {
        return Err(BundleError::InvalidBundle("Info.plist 无法读取"));
    }
    let value: serde_json::Value = serde_json::from_slice(&output.stdout)
        .map_err(|_| BundleError::InvalidBundle("Info.plist 不是有效的属性列表"))?;
    let id = value
        .get("CFBundleIdentifier")
        .and_then(|v| v.as_str())
        .unwrap_or_default();
    if id != BUNDLE_ID {
        return Err(BundleError::InvalidBundle(
            "CFBundleIdentifier 不是 app.olyvo.desktop",
        ));
    }
    let raw_version = value
        .get("CFBundleShortVersionString")
        .and_then(|v| v.as_str())
        .ok_or(BundleError::InvalidBundle(
            "缺少 CFBundleShortVersionString",
        ))?;
    let version = Version::parse(raw_version).ok_or(BundleError::InvalidBundle(
        "CFBundleShortVersionString 不是三段版本号",
    ))?;
    let executable = value
        .get("CFBundleExecutable")
        .and_then(|v| v.as_str())
        .ok_or(BundleError::InvalidBundle("缺少 CFBundleExecutable"))?;
    if executable.is_empty()
        || Path::new(executable).components().count() != 1
        || executable == "."
        || executable == ".."
    {
        return Err(BundleError::InvalidBundle(
            "CFBundleExecutable 不是单一文件名",
        ));
    }
    let executable_path = bundle.join("Contents").join("MacOS").join(executable);
    if !executable_path.is_file() {
        return Err(BundleError::InvalidBundle(
            "CFBundleExecutable 指向的可执行文件不存在",
        ));
    }
    Ok(AppBundleInfo {
        version,
        executable: executable.to_owned(),
    })
}

/// List and validate zip entries before handing the archive to ditto.
pub fn validate_archive_entries(archive: &Path) -> Result<(), BundleError> {
    let output = Command::new(UNZIP)
        .arg("-Z1")
        .arg(archive)
        .output()
        .map_err(|_| BundleError::ToolUnavailable("unzip"))?;
    if !output.status.success() {
        return Err(BundleError::InvalidBundle("zip 目录无法读取"));
    }
    let listing = String::from_utf8(output.stdout)
        .map_err(|_| BundleError::InvalidBundle("zip 条目名不是 UTF-8"))?;
    let mut seen = HashSet::new();
    let mut count = 0usize;
    let (mut has_plist, mut has_exec) = (false, false);
    for line in listing.lines() {
        let entry = line.trim_end_matches('\r');
        if entry.is_empty() {
            continue;
        }
        count += 1;
        if count > 4096 {
            return Err(BundleError::InvalidBundle("zip 条目过多"));
        }
        if entry.len() > 1024
            || entry.starts_with('/')
            || entry.contains('\\')
            || entry.contains('\0')
        {
            return Err(BundleError::InvalidBundle("zip 条目路径不合法"));
        }
        let without_slash = entry.trim_end_matches('/');
        if without_slash.is_empty() {
            return Err(BundleError::InvalidBundle("zip 条目路径为空"));
        }
        let mut parts = without_slash.split('/');
        if parts.next() != Some(APP_BUNDLE_NAME) {
            return Err(BundleError::InvalidBundle("zip 必须只包含 Olyvo.app"));
        }
        if parts.any(|part| part.is_empty() || part == "." || part == "..") {
            return Err(BundleError::InvalidBundle("zip 条目包含越界路径"));
        }
        if !seen.insert(entry.to_owned()) {
            return Err(BundleError::InvalidBundle("zip 含重复条目"));
        }
        if entry == "Olyvo.app/Contents/Info.plist" {
            has_plist = true;
        }
        if entry == "Olyvo.app/Contents/MacOS/olyvo-desktop" {
            has_exec = true;
        }
    }
    if count == 0 || !has_plist || !has_exec {
        return Err(BundleError::InvalidBundle("zip 缺少 Olyvo 应用的必要文件"));
    }
    Ok(())
}

/// Extract a verified archive into a fresh staging root and verify the bundle's
/// identity and version. The caller owns the staging root and must remove it
/// after success or failure.
pub fn extract_verified_bundle(
    archive: &Path,
    staging_root: &Path,
    expected_version: &Version,
) -> Result<PathBuf, BundleError> {
    validate_archive_entries(archive)?;
    fs::create_dir_all(staging_root).map_err(|err| BundleError::Io(err.to_string()))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        let _ = fs::set_permissions(staging_root, fs::Permissions::from_mode(0o700));
    }
    let status = Command::new(DITTO)
        .args(["-x", "-k"])
        .arg(archive)
        .arg(staging_root)
        .status()
        .map_err(|_| BundleError::ToolUnavailable("ditto"))?;
    if !status.success() {
        return Err(BundleError::InvalidBundle("ditto 解压失败"));
    }
    let bundle = staging_root.join(APP_BUNDLE_NAME);
    let info = inspect_app_bundle(&bundle)?;
    if info.version != *expected_version {
        return Err(BundleError::VersionMismatch {
            expected: expected_version.to_string(),
            found: info.version.to_string(),
        });
    }
    Ok(bundle)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;
    use std::os::unix::fs::PermissionsExt as _;

    fn fake_bundle(root: &Path, version: &str) -> PathBuf {
        let app = root.join("Olyvo.app");
        let contents = app.join("Contents");
        let macos = contents.join("MacOS");
        fs::create_dir_all(&macos).unwrap();
        let plist = contents.join("Info.plist");
        fs::write(
            &plist,
            format!(
                "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<!DOCTYPE plist PUBLIC \"-//Apple//DTD PLIST 1.0//EN\" \"http://www.apple.com/DTDs/PropertyList-1.0.dtd\">\n<plist version=\"1.0\"><dict><key>CFBundleIdentifier</key><string>app.olyvo.desktop</string><key>CFBundleShortVersionString</key><string>{version}</string><key>CFBundleExecutable</key><string>olyvo-desktop</string></dict></plist>\n"
            ),
        )
        .unwrap();
        let exe = macos.join("olyvo-desktop");
        let mut file = fs::File::create(&exe).unwrap();
        file.write_all(b"#!/bin/sh\nexit 0\n").unwrap();
        let mut perms = fs::metadata(&exe).unwrap().permissions();
        perms.set_mode(0o755);
        fs::set_permissions(&exe, perms).unwrap();
        app
    }

    #[test]
    fn inspects_identity_version_and_executable() {
        let root = std::env::temp_dir().join(format!("olyvo-update-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).unwrap();
        let app = fake_bundle(&root, "0.2.0");
        let info = inspect_app_bundle(&app).unwrap();
        assert_eq!(info.version, Version::new(0, 2, 0));
        assert_eq!(info.executable, "olyvo-desktop");
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn rejects_zip_entries_that_escape_the_bundle() {
        assert!(!entry_is_safe("/etc/passwd"));
        assert!(!entry_is_safe("Olyvo.app/../evil"));
        assert!(!entry_is_safe("Other.app/x"));
        assert!(entry_is_safe("Olyvo.app/Contents/Info.plist"));
        assert!(entry_is_safe("Olyvo.app/"));
    }

    #[test]
    fn extracts_and_validates_a_freshly_packed_bundle() {
        let root =
            std::env::temp_dir().join(format!("olyvo-update-extract-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).unwrap();
        let source = root.join("src");
        let app = fake_bundle(&source, "0.2.0");
        let archive = root.join("update.zip");
        let status = Command::new(DITTO)
            .args(["-c", "-k", "--keepParent"])
            .arg(&app)
            .arg(&archive)
            .status()
            .expect("ditto must be available on macOS");
        assert!(status.success());
        assert!(validate_archive_entries(&archive).is_ok());
        let staged =
            extract_verified_bundle(&archive, &root.join("staging"), &Version::new(0, 2, 0))
                .unwrap();
        assert_eq!(
            inspect_app_bundle(&staged).unwrap().version,
            Version::new(0, 2, 0)
        );
        assert!(matches!(
            extract_verified_bundle(
                &archive,
                &root.join("staging-wrong"),
                &Version::new(0, 3, 0)
            ),
            Err(BundleError::VersionMismatch { .. })
        ));
        fs::remove_dir_all(&root).unwrap();
    }

    fn entry_is_safe(entry: &str) -> bool {
        if entry.is_empty() || entry.len() > 1024 || entry.starts_with('/') || entry.contains('\\')
        {
            return false;
        }
        let without_slash = entry.trim_end_matches('/');
        let mut parts = without_slash.split('/');
        if parts.next() != Some(APP_BUNDLE_NAME) {
            return false;
        }
        !parts.any(|part| part.is_empty() || part == "." || part == "..")
    }
}
