//! Read-only storage quota probe built on `rclone about --json`.
//!
//! Only explicit numeric values returned by rclone are stored: absent or `null`
//! fields stay `None` and are never replaced with `0`. Backends that advertise
//! `"Features":{"About":false}` via `rclone backend features` return
//! [`StorageAboutOutcome::Unsupported`] without needing stderr inspection.

use crate::{CapabilityProbeError, RcloneFailure, capability};
use serde::Deserialize;
use std::{error::Error, fmt};

/// Byte-level storage quota figures returned by `rclone about --json`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct StorageQuota {
    pub total_bytes: Option<u64>,
    pub used_bytes: Option<u64>,
    pub free_bytes: Option<u64>,
    pub trashed_bytes: Option<u64>,
    pub other_bytes: Option<u64>,
}

/// Result of probing a remote's storage quota.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StorageAboutOutcome {
    Available(StorageQuota),
    Unsupported,
}

/// Typed failure for a storage quota probe. Never exposes stderr, secrets, or config contents.
#[derive(Debug)]
pub enum AboutProbeError {
    InvalidRemoteName,
    Rclone(RcloneFailure),
}

impl fmt::Display for AboutProbeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidRemoteName => write!(
                f,
                "remote name must be non-empty and contain no ':' or control characters"
            ),
            Self::Rclone(failure) => failure.fmt(f),
        }
    }
}

impl Error for AboutProbeError {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        match self {
            Self::Rclone(failure) => Some(failure),
            Self::InvalidRemoteName => None,
        }
    }
}

impl From<RcloneFailure> for AboutProbeError {
    fn from(failure: RcloneFailure) -> Self {
        Self::Rclone(failure)
    }
}

impl From<CapabilityProbeError> for AboutProbeError {
    fn from(error: CapabilityProbeError) -> Self {
        match error {
            CapabilityProbeError::InvalidRemoteName => Self::InvalidRemoteName,
            CapabilityProbeError::Rclone(failure) => Self::Rclone(failure),
        }
    }
}

pub(crate) fn validate_remote_name(remote: &str) -> Result<(), AboutProbeError> {
    capability::validate_remote_name(remote).map_err(AboutProbeError::from)
}

pub(crate) fn about_argv(target: &str) -> [&str; 3] {
    ["about", target, "--json"]
}

pub(crate) fn parse_about_output(raw: &str) -> Result<StorageQuota, RcloneFailure> {
    let response: AboutResponse =
        serde_json::from_str(raw).map_err(|_| RcloneFailure::InvalidResponse)?;
    Ok(StorageQuota {
        total_bytes: response.total,
        used_bytes: response.used,
        free_bytes: response.free,
        trashed_bytes: response.trashed,
        other_bytes: response.other,
    })
}

#[derive(Deserialize)]
struct AboutResponse {
    total: Option<u64>,
    used: Option<u64>,
    free: Option<u64>,
    trashed: Option<u64>,
    other: Option<u64>,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Availability, RcloneClient};

    #[test]
    fn parse_about_preserves_present_and_missing_fields_without_inventing_zero() {
        let full = parse_about_output(
            r#"{"total":1073741824,"used":268435456,"free":805306368,"trashed":4096,"other":1024}"#,
        )
        .unwrap();
        assert_eq!(
            full,
            StorageQuota {
                total_bytes: Some(1_073_741_824),
                used_bytes: Some(268_435_456),
                free_bytes: Some(805_306_368),
                trashed_bytes: Some(4_096),
                other_bytes: Some(1_024),
            }
        );

        let partial = parse_about_output(r#"{"used":512,"total":null}"#).unwrap();
        assert_eq!(
            partial,
            StorageQuota {
                total_bytes: None,
                used_bytes: Some(512),
                free_bytes: None,
                trashed_bytes: None,
                other_bytes: None,
            }
        );

        assert_eq!(parse_about_output("{}").unwrap(), StorageQuota::default());
    }

    #[test]
    fn parse_about_rejects_malformed_or_negative_json() {
        assert!(matches!(
            parse_about_output("not json"),
            Err(RcloneFailure::InvalidResponse)
        ));
        assert!(matches!(
            parse_about_output(r#"{"used":"512"}"#),
            Err(RcloneFailure::InvalidResponse)
        ));
        assert!(matches!(
            parse_about_output(r#"{"used":-1}"#),
            Err(RcloneFailure::InvalidResponse)
        ));
    }

    #[test]
    fn invalid_remote_names_are_rejected_without_spawning() {
        for bad in ["", "drive:", "a/b", "bad\nname"] {
            let client = RcloneClient::with_executable(std::path::PathBuf::from(
                "/nonexistent-olyvo-rclone",
            ));
            let err = client
                .probe_storage_about(
                    bad,
                    std::time::Duration::from_secs(1),
                    &std::sync::atomic::AtomicBool::new(false),
                )
                .unwrap_err();
            assert!(matches!(err, AboutProbeError::InvalidRemoteName));
        }
    }

    #[cfg(unix)]
    fn about_shim(
        name: &str,
        body: &str,
    ) -> (RcloneClient, std::path::PathBuf, std::path::PathBuf) {
        use std::os::unix::fs::PermissionsExt;

        let root =
            std::env::temp_dir().join(format!("olyvo-rclone-about-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        let args_file = root.join("args.txt");
        let script = root.join("rclone");
        std::fs::write(
            &script,
            format!(
                "#!/bin/sh\nprintf '%s\\n' \"$@\" >> '{}'\n{body}\n",
                args_file.display()
            ),
        )
        .unwrap();
        let mut permissions = std::fs::metadata(&script).unwrap().permissions();
        permissions.set_mode(0o755);
        std::fs::set_permissions(&script, permissions).unwrap();
        (
            RcloneClient::with_executable(script.clone()),
            script,
            args_file,
        )
    }

    #[cfg(unix)]
    fn cleanup(script: &std::path::Path) {
        if let Some(dir) = script.parent() {
            let _ = std::fs::remove_dir_all(dir);
        }
    }

    #[cfg(unix)]
    #[test]
    fn unsupported_about_feature_skips_about_command() {
        let (client, script, args_file) = about_shim(
            "unsupported",
            "if [ \"$1\" = backend ]; then\n\
             cat <<'JSON'\n{\"Hashes\":[],\"Features\":{\"About\":false}}\nJSON\n\
             exit 0\n\
             fi\n\
             exit 99",
        );
        let (caps, outcome) = client
            .probe_storage_about_with_capabilities(
                "local_s3",
                std::time::Duration::from_secs(2),
                &std::sync::atomic::AtomicBool::new(false),
            )
            .unwrap();
        assert_eq!(caps.about, Availability::Unsupported);
        assert_eq!(outcome, StorageAboutOutcome::Unsupported);
        let recorded = std::fs::read_to_string(&args_file).unwrap();
        assert_eq!(
            recorded.lines().collect::<Vec<_>>(),
            vec!["backend", "features", "local_s3:", "--json"]
        );
        cleanup(&script);
    }

    #[cfg(unix)]
    #[test]
    fn supported_about_returns_quota_and_app_owned_config_flag() {
        let (base_client, script, args_file) = about_shim(
            "supported",
            "if [ \"$1\" = backend ]; then\n\
             cat <<'JSON'\n{\"Features\":{\"About\":true,\"Copy\":true}}\nJSON\n\
             exit 0\n\
             fi\n\
             if [ \"$1\" = about ]; then\n\
             cat <<'JSON'\n{\"total\":2000,\"used\":500,\"free\":1500}\nJSON\n\
             exit 0\n\
             fi\n\
             exit 1",
        );
        let data_dir = script.parent().unwrap().join("Olyvo");
        std::fs::create_dir_all(&data_dir).unwrap();
        let config_path = crate::AppOwnedConfigPath::new(data_dir).unwrap();
        let expected_flag = format!("--config={}", config_path.config_path().display());
        let client = base_client.with_app_config(config_path);

        let outcome = client
            .probe_storage_about(
                "gdrive",
                std::time::Duration::from_secs(2),
                &std::sync::atomic::AtomicBool::new(false),
            )
            .unwrap();
        assert_eq!(
            outcome,
            StorageAboutOutcome::Available(StorageQuota {
                total_bytes: Some(2000),
                used_bytes: Some(500),
                free_bytes: Some(1500),
                trashed_bytes: None,
                other_bytes: None,
            })
        );
        let recorded = std::fs::read_to_string(&args_file).unwrap();
        let lines: Vec<_> = recorded.lines().collect();
        assert_eq!(
            lines,
            vec![
                "backend",
                "features",
                "gdrive:",
                "--json",
                expected_flag.as_str(),
                "about",
                "gdrive:",
                "--json",
                expected_flag.as_str(),
            ]
        );
        cleanup(&script);
    }
}
