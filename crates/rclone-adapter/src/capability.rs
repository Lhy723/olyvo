//! Read-only provider capability probe built on `rclone backend features`.
//!
//! Only explicit rclone evidence is trusted. A missing field stays unknown, and
//! a failed probe returns a typed error instead of a capability set; callers
//! must keep the conservative [`BackendCapabilities::default`] in that case.
//!
//! The probe is storage read-only but not completely inert: rclone may create a
//! missing config file at startup. Unmanaged callers must choose a non-writable
//! config path such as `/dev/null`; managed calls always use `--config=`.

use crate::{RcloneFailure, parse};
use serde::Deserialize;
use std::{error::Error, fmt};

/// Content hash advertised by a backend.
///
/// `None` means no usable hash was observed. SHA-256 wins when a backend lists
/// several hashes; MD5 is a capability flag only and is never receipt evidence.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum HashKind {
    #[default]
    None,
    Md5,
    Sha256,
}

/// Explicitness of a probed capability.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Availability {
    #[default]
    Unknown,
    Supported,
    Unsupported,
}

/// Case behavior advertised by a backend. Unknown is `None`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CaseSensitivity {
    Sensitive,
    Insensitive,
}

/// Conservative, backend-reported capabilities.
///
/// Defaults are intentionally not “supported”: an unprobed or partially
/// reported backend cannot claim SHA-256 verification, server-side copy, mod
/// times, versioning or a case rule.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct BackendCapabilities {
    pub hash: HashKind,
    pub server_side_copy: Availability,
    pub case_sensitivity: Option<CaseSensitivity>,
    pub mod_time: Availability,
    pub versioning: Availability,
    pub about: Availability,
    pub move_item: Availability,
    pub dir_move: Availability,
}

/// Typed failure for an unmanaged capability probe. No variant carries stderr,
/// config contents, tokens or remote paths beyond the requested name.
#[derive(Debug)]
pub enum CapabilityProbeError {
    InvalidRemoteName,
    Rclone(RcloneFailure),
}

impl fmt::Display for CapabilityProbeError {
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

impl Error for CapabilityProbeError {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        match self {
            Self::Rclone(failure) => Some(failure),
            Self::InvalidRemoteName => None,
        }
    }
}

impl From<RcloneFailure> for CapabilityProbeError {
    fn from(failure: RcloneFailure) -> Self {
        Self::Rclone(failure)
    }
}

pub(crate) fn validate_remote_name(remote: &str) -> Result<(), CapabilityProbeError> {
    if parse::is_valid_remote_name(remote) {
        Ok(())
    } else {
        Err(CapabilityProbeError::InvalidRemoteName)
    }
}

pub(crate) fn features_argv(target: &str) -> [&str; 4] {
    ["backend", "features", target, "--json"]
}

pub(crate) fn parse_features_output(raw: &str) -> Result<BackendCapabilities, RcloneFailure> {
    let response: FeaturesResponse =
        serde_json::from_str(raw).map_err(|_| RcloneFailure::InvalidResponse)?;
    let hash = response
        .hashes
        .as_deref()
        .map(|hashes| {
            if hashes
                .iter()
                .any(|name| name.eq_ignore_ascii_case("sha256"))
            {
                HashKind::Sha256
            } else if hashes.iter().any(|name| name.eq_ignore_ascii_case("md5")) {
                HashKind::Md5
            } else {
                HashKind::None
            }
        })
        .unwrap_or_default();
    let flags = response.features.unwrap_or_default();
    Ok(BackendCapabilities {
        hash,
        server_side_copy: Availability::from_bool(flags.copy),
        case_sensitivity: flags.case_insensitive.map(|insensitive| {
            if insensitive {
                CaseSensitivity::Insensitive
            } else {
                CaseSensitivity::Sensitive
            }
        }),
        mod_time: match response.precision {
            Some(precision) if precision > 0.0 => Availability::Supported,
            Some(_) => Availability::Unsupported,
            None => Availability::Unknown,
        },
        versioning: Availability::from_bool(flags.versioning),
        about: Availability::from_bool(flags.about),
        move_item: Availability::from_bool(flags.move_item),
        dir_move: Availability::from_bool(flags.dir_move),
    })
}

impl Availability {
    fn from_bool(value: Option<bool>) -> Self {
        match value {
            Some(true) => Self::Supported,
            Some(false) => Self::Unsupported,
            None => Self::Unknown,
        }
    }
}

#[derive(Deserialize)]
struct FeaturesResponse {
    #[serde(rename = "Hashes")]
    hashes: Option<Vec<String>>,
    #[serde(rename = "Features")]
    features: Option<FeatureFlags>,
    #[serde(rename = "Precision")]
    precision: Option<f64>,
}

#[derive(Default, Deserialize)]
struct FeatureFlags {
    #[serde(rename = "Copy")]
    copy: Option<bool>,
    #[serde(rename = "CaseInsensitive")]
    case_insensitive: Option<bool>,
    #[serde(rename = "Versioning")]
    versioning: Option<bool>,
    #[serde(rename = "About")]
    about: Option<bool>,
    #[serde(rename = "Move")]
    move_item: Option<bool>,
    #[serde(rename = "DirMove")]
    dir_move: Option<bool>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn explicit_features_set_only_observed_capabilities() {
        let capabilities = parse_features_output(
            r#"{
                "Hashes":["md5","sha256"],
                "Precision":1,
                "Features":{"Copy":true,"CaseInsensitive":true,"Versioning":true,"About":true,"Move":true,"DirMove":false}
            }"#,
        )
        .unwrap();
        assert_eq!(
            capabilities,
            BackendCapabilities {
                hash: HashKind::Sha256,
                server_side_copy: Availability::Supported,
                case_sensitivity: Some(CaseSensitivity::Insensitive),
                mod_time: Availability::Supported,
                versioning: Availability::Supported,
                about: Availability::Supported,
                move_item: Availability::Supported,
                dir_move: Availability::Unsupported,
            }
        );
    }

    #[test]
    fn absent_and_empty_features_never_claim_capabilities() {
        let capabilities = parse_features_output(
            r#"{"Hashes":[],"Precision":0,"Features":{"Copy":false,"CaseInsensitive":false,"About":false}}"#,
        )
        .unwrap();
        assert_eq!(
            capabilities,
            BackendCapabilities {
                hash: HashKind::None,
                server_side_copy: Availability::Unsupported,
                case_sensitivity: Some(CaseSensitivity::Sensitive),
                mod_time: Availability::Unsupported,
                versioning: Availability::Unknown,
                about: Availability::Unsupported,
                move_item: Availability::Unknown,
                dir_move: Availability::Unknown,
            }
        );
        assert_eq!(
            parse_features_output("{}").unwrap(),
            BackendCapabilities::default()
        );
    }

    #[test]
    fn malformed_features_output_is_a_typed_invalid_response() {
        assert!(matches!(
            parse_features_output("not json"),
            Err(RcloneFailure::InvalidResponse)
        ));
        assert!(matches!(
            parse_features_output(r#"{"Hashes":"md5"}"#),
            Err(RcloneFailure::InvalidResponse)
        ));
    }

    #[cfg(unix)]
    fn capability_shim(
        name: &str,
        body: &str,
    ) -> (crate::RcloneClient, std::path::PathBuf, std::path::PathBuf) {
        use crate::RcloneClient;
        use std::os::unix::fs::PermissionsExt;

        let root =
            std::env::temp_dir().join(format!("olyvo-rclone-cap-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        let args_file = root.join("args.txt");
        let script = root.join("rclone");
        std::fs::write(
            &script,
            format!(
                "#!/bin/sh\nprintf '%s\\n' \"$@\" > '{}'\n{body}\n",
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
    fn cleanup(root_file: &std::path::Path, args_file: &std::path::Path) {
        let _ = std::fs::remove_file(args_file);
        let _ = std::fs::remove_file(root_file);
        if let Some(dir) = root_file.parent() {
            let _ = std::fs::remove_dir(dir);
        }
    }

    #[cfg(unix)]
    #[test]
    fn probe_reads_supported_hashes_from_a_read_only_shim() {
        let (client, script, args_file) = capability_shim(
            "supported",
            "cat <<'OLYVO_FEATURES'\n{\"Hashes\":[\"md5\",\"sha256\"],\"Precision\":1,\"Features\":{\"Copy\":true,\"CaseInsensitive\":true,\"Versioning\":true}}\nOLYVO_FEATURES",
        );
        let capabilities = client
            .probe_capabilities(
                "drive",
                std::time::Duration::from_secs(2),
                &std::sync::atomic::AtomicBool::new(false),
            )
            .unwrap();
        assert_eq!(capabilities.hash, HashKind::Sha256);
        assert_eq!(capabilities.server_side_copy, Availability::Supported);
        assert_eq!(
            capabilities.case_sensitivity,
            Some(CaseSensitivity::Insensitive)
        );
        assert_eq!(capabilities.mod_time, Availability::Supported);
        assert_eq!(capabilities.versioning, Availability::Supported);
        let recorded = std::fs::read_to_string(&args_file).unwrap();
        assert_eq!(
            recorded.lines().collect::<Vec<_>>(),
            vec!["backend", "features", "drive:", "--json"]
        );
        cleanup(&script, &args_file);
    }

    #[cfg(unix)]
    #[test]
    fn probe_reports_no_hash_without_claiming_other_capabilities() {
        let (client, script, args_file) = capability_shim(
            "unsupported",
            "cat <<'OLYVO_FEATURES'\n{\"Hashes\":[],\"Precision\":0,\"Features\":{\"Copy\":false,\"CaseInsensitive\":false}}\nOLYVO_FEATURES",
        );
        let capabilities = client
            .probe_capabilities(
                "remote with space",
                std::time::Duration::from_secs(2),
                &std::sync::atomic::AtomicBool::new(false),
            )
            .unwrap();
        assert_eq!(capabilities.hash, HashKind::None);
        assert_eq!(capabilities.server_side_copy, Availability::Unsupported);
        assert_eq!(
            capabilities.case_sensitivity,
            Some(CaseSensitivity::Sensitive)
        );
        assert_eq!(capabilities.mod_time, Availability::Unsupported);
        assert_eq!(capabilities.versioning, Availability::Unknown);
        let recorded = std::fs::read_to_string(&args_file).unwrap();
        assert_eq!(
            recorded.lines().collect::<Vec<_>>(),
            vec!["backend", "features", "remote with space:", "--json"]
        );
        cleanup(&script, &args_file);
    }

    #[cfg(unix)]
    #[test]
    fn failed_probe_returns_typed_error_and_no_capabilities() {
        let (client, script, args_file) = capability_shim(
            "unknown-backend",
            "echo 'SECRET-STDERR-CAPABILITY' >&2\nexit 1",
        );
        let error = client
            .probe_capabilities(
                "missing",
                std::time::Duration::from_secs(2),
                &std::sync::atomic::AtomicBool::new(false),
            )
            .unwrap_err();
        assert!(matches!(
            error,
            CapabilityProbeError::Rclone(RcloneFailure::CommandFailed(Some(1)))
        ));
        assert!(!error.to_string().contains("SECRET-STDERR-CAPABILITY"));
        assert_eq!(BackendCapabilities::default().hash, HashKind::None);
        assert_eq!(
            BackendCapabilities::default().server_side_copy,
            Availability::Unknown
        );
        let recorded = std::fs::read_to_string(&args_file).unwrap();
        assert_eq!(
            recorded.lines().collect::<Vec<_>>(),
            vec!["backend", "features", "missing:", "--json"]
        );
        cleanup(&script, &args_file);
    }

    #[test]
    fn invalid_remote_names_are_rejected_before_spawn() {
        let client = crate::RcloneClient::with_executable(std::path::PathBuf::from(
            "olyvo-nonexistent-rclone-capability",
        ));
        for remote in ["", "bad:name", "bad\nname", "app/qualified_remote"] {
            let error = client
                .probe_capabilities(
                    remote,
                    std::time::Duration::from_secs(1),
                    &std::sync::atomic::AtomicBool::new(false),
                )
                .unwrap_err();
            assert!(matches!(error, CapabilityProbeError::InvalidRemoteName));
        }
    }

    #[cfg(unix)]
    #[test]
    fn probe_capabilities_with_app_config_adds_config_flag() {
        let (client, script, args_file) = capability_shim(
            "app-config",
            "cat <<'OLYVO_FEATURES'\n{\"Hashes\":[\"sha256\"],\"Precision\":1,\"Features\":{\"Copy\":true}}\nOLYVO_FEATURES",
        );
        let data_dir =
            std::env::temp_dir().join(format!("olyvo-cap-test-{}/Olyvo", std::process::id()));
        let app_config = crate::AppOwnedConfigPath::new(data_dir).unwrap();
        let client = client.with_app_config(app_config.clone());
        let capabilities = client
            .probe_capabilities(
                "myremote",
                std::time::Duration::from_secs(2),
                &std::sync::atomic::AtomicBool::new(false),
            )
            .unwrap();
        assert_eq!(capabilities.hash, HashKind::Sha256);
        assert_eq!(capabilities.server_side_copy, Availability::Supported);
        let recorded = std::fs::read_to_string(&args_file).unwrap();
        assert_eq!(
            recorded.lines().collect::<Vec<_>>(),
            vec![
                "backend",
                "features",
                "myremote:",
                "--json",
                &format!("--config={}", app_config.config_path().display())
            ]
        );
        cleanup(&script, &args_file);
    }

    #[cfg(unix)]
    #[test]
    fn probe_capabilities_for_path_app_owned_extracts_remote_and_adds_config() {
        let (client, script, args_file) = capability_shim(
            "path-app-config",
            "cat <<'OLYVO_FEATURES'\n{\"Hashes\":[\"sha256\"],\"Precision\":1,\"Features\":{\"Copy\":true}}\nOLYVO_FEATURES",
        );
        let data_dir =
            std::env::temp_dir().join(format!("olyvo-cap-path-test-{}/Olyvo", std::process::id()));
        let app_config = crate::AppOwnedConfigPath::new(data_dir).unwrap();
        let client = client.with_app_config(app_config.clone());
        let path = olyvo_domain::CloudPath::parse("app/webdav_backup:folder/file.txt").unwrap();
        let capabilities = client
            .probe_capabilities_for_path(
                &path,
                std::time::Duration::from_secs(2),
                &std::sync::atomic::AtomicBool::new(false),
            )
            .unwrap();
        assert_eq!(capabilities.hash, HashKind::Sha256);
        assert_eq!(capabilities.server_side_copy, Availability::Supported);
        let recorded = std::fs::read_to_string(&args_file).unwrap();
        assert_eq!(
            recorded.lines().collect::<Vec<_>>(),
            vec![
                "backend",
                "features",
                "webdav_backup:",
                "--json",
                &format!("--config={}", app_config.config_path().display())
            ]
        );
        cleanup(&script, &args_file);
    }

    #[cfg(unix)]
    #[test]
    fn probe_capabilities_for_path_unmanaged_omits_config_even_with_app_config() {
        let (client, script, args_file) = capability_shim(
            "path-unmanaged",
            "cat <<'OLYVO_FEATURES'\n{\"Hashes\":[\"md5\"],\"Precision\":1,\"Features\":{\"Copy\":false}}\nOLYVO_FEATURES",
        );
        let data_dir =
            std::env::temp_dir().join(format!("olyvo-cap-unman-test-{}/Olyvo", std::process::id()));
        let app_config = crate::AppOwnedConfigPath::new(data_dir).unwrap();
        let client = client.with_app_config(app_config);
        let path = olyvo_domain::CloudPath::parse("google_drive:documents").unwrap();
        let capabilities = client
            .probe_capabilities_for_path(
                &path,
                std::time::Duration::from_secs(2),
                &std::sync::atomic::AtomicBool::new(false),
            )
            .unwrap();
        assert_eq!(capabilities.hash, HashKind::Md5);
        assert_eq!(capabilities.server_side_copy, Availability::Unsupported);
        let recorded = std::fs::read_to_string(&args_file).unwrap();
        assert_eq!(
            recorded.lines().collect::<Vec<_>>(),
            vec!["backend", "features", "google_drive:", "--json"]
        );
        cleanup(&script, &args_file);
    }

    #[cfg(unix)]
    #[test]
    fn probe_capabilities_for_path_unmanaged_without_app_config_succeeds() {
        let (client, script, args_file) = capability_shim(
            "path-no-app-config",
            "cat <<'OLYVO_FEATURES'\n{\"Hashes\":[\"sha256\"],\"Precision\":1,\"Features\":{\"Copy\":true}}\nOLYVO_FEATURES",
        );
        let path = olyvo_domain::CloudPath::parse("dropbox:photos").unwrap();
        let capabilities = client
            .probe_capabilities_for_path(
                &path,
                std::time::Duration::from_secs(2),
                &std::sync::atomic::AtomicBool::new(false),
            )
            .unwrap();
        assert_eq!(capabilities.hash, HashKind::Sha256);
        let recorded = std::fs::read_to_string(&args_file).unwrap();
        assert_eq!(
            recorded.lines().collect::<Vec<_>>(),
            vec!["backend", "features", "dropbox:", "--json"]
        );
        cleanup(&script, &args_file);
    }

    #[test]
    fn probe_capabilities_for_path_app_owned_without_config_fails_without_spawn() {
        let client = crate::RcloneClient::with_executable(std::path::PathBuf::from(
            "olyvo-nonexistent-rclone",
        ));
        let path = olyvo_domain::CloudPath::parse("app/my_remote:folder").unwrap();
        let error = client
            .probe_capabilities_for_path(
                &path,
                std::time::Duration::from_secs(1),
                &std::sync::atomic::AtomicBool::new(false),
            )
            .unwrap_err();
        assert!(matches!(
            error,
            CapabilityProbeError::Rclone(RcloneFailure::InvalidResponse)
        ));
    }
}
