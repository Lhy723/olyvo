use crate::report::StepReport;

#[cfg(not(target_os = "macos"))]
pub fn run() -> StepReport {
    StepReport::blocked("signing", "code-signing checks are macOS-only")
}

#[cfg(target_os = "macos")]
pub fn run() -> StepReport {
    use std::env;

    let executable = match env::current_exe() {
        Ok(executable) => executable,
        Err(error) => {
            return StepReport::fail(
                "signing",
                format!("could not locate the running executable: {}", error.kind()),
            );
        }
    };
    let Some(bundle) = bundle_root(&executable) else {
        return StepReport::blocked(
            "signing",
            "not running from an .app bundle; run apps/oauth-spike/scripts/build-app.sh and \
             execute target/oauth-spike/OlyvoOAuthSpike.app/Contents/MacOS/olyvo-oauth-spike",
        );
    };
    if !bundle.join("Contents/Info.plist").is_file() {
        return StepReport::blocked(
            "signing",
            "the .app bundle is missing Contents/Info.plist; rebuild with scripts/build-app.sh",
        );
    }

    let verified = codesign(&["--verify", "--deep", "--strict"], &bundle);
    if !verified.success {
        return StepReport::blocked(
            "signing",
            "the bundle signature is missing or invalid; run scripts/build-app.sh (an unsigned \
             build cannot use the data-protection Keychain)",
        );
    }

    let details = codesign(&["-dvv"], &bundle);
    let metadata = parse_metadata(&details.stderr);
    let entitlements = codesign(&["-d", "--entitlements", "-"], &executable);
    let entitlement_text = format!("{}\n{}", entitlements.stdout, entitlements.stderr);
    let has_application_identifier =
        entitlement_text.contains("<key>com.apple.application-identifier</key>");
    let has_keychain_groups = entitlement_text.contains("<key>keychain-access-groups</key>");

    let signer = match (&metadata.authority, &metadata.team_id) {
        (Some(authority), Some(team)) => format!("{authority} (team {team})"),
        (Some(authority), None) => authority.clone(),
        (None, _) => {
            return StepReport::blocked(
                "signing",
                "the bundle is ad-hoc signed or unsigned; install an Apple Development or \
                 Developer ID identity and rerun scripts/build-app.sh",
            );
        }
    };

    if has_application_identifier && has_keychain_groups {
        StepReport::pass(
            "signing",
            format!(
                "{signer}; application-identifier and keychain-access-groups entitlements are \
                 present (the Keychain roundtrip is checked separately)"
            ),
        )
    } else {
        StepReport::blocked(
            "signing",
            format!(
                "{signer}; the bundle is signed but lacks the data-protection Keychain \
                 entitlement (com.apple.application-identifier + keychain-access-groups). Provide \
                 a provisioning profile that authorizes these entitlements via \
                 OLYVO_PROVISIONING_PROFILE and rebuild"
            ),
        )
    }
}

#[cfg(target_os = "macos")]
fn bundle_root(executable: &std::path::Path) -> Option<std::path::PathBuf> {
    use std::ffi::OsStr;

    let macos_dir = executable.parent()?;
    if macos_dir.file_name()? != OsStr::new("MacOS") {
        return None;
    }
    let contents = macos_dir.parent()?;
    if contents.file_name()? != OsStr::new("Contents") {
        return None;
    }
    let bundle = contents.parent()?;
    if bundle.extension()? != OsStr::new("app") {
        return None;
    }
    Some(bundle.to_path_buf())
}

#[cfg(target_os = "macos")]
struct CodesignOutput {
    success: bool,
    stdout: String,
    stderr: String,
}

#[cfg(target_os = "macos")]
fn codesign(args: &[&str], target: &std::path::Path) -> CodesignOutput {
    use std::process::Command;

    match Command::new("/usr/bin/codesign")
        .args(args)
        .arg(target)
        .output()
    {
        Ok(output) => CodesignOutput {
            success: output.status.success(),
            stdout: String::from_utf8_lossy(&output.stdout).into_owned(),
            stderr: String::from_utf8_lossy(&output.stderr).into_owned(),
        },
        Err(_) => CodesignOutput {
            success: false,
            stdout: String::new(),
            stderr: String::new(),
        },
    }
}

#[cfg(target_os = "macos")]
struct CodesignMetadata {
    authority: Option<String>,
    team_id: Option<String>,
}

#[cfg(target_os = "macos")]
fn parse_metadata(text: &str) -> CodesignMetadata {
    let mut authority = None;
    let mut team_id = None;
    for line in text.lines() {
        if let Some(value) = line.strip_prefix("Authority=")
            && authority.is_none()
        {
            authority = Some(value.to_owned());
        }
        if let Some(value) = line.strip_prefix("TeamIdentifier=") {
            team_id = Some(value.to_owned());
        }
    }
    CodesignMetadata { authority, team_id }
}

#[cfg(all(test, target_os = "macos"))]
mod tests {
    use super::*;

    #[test]
    fn parses_authority_and_team_without_printing_the_full_dump() {
        let metadata = parse_metadata(
            "Executable=/tmp/X.app/Contents/MacOS/x\n\
             Identifier=com.olyvo.oauthspike\n\
             Signature=adhoc\n\
             Authority=Apple Development: Test (ABCD)\n\
             Authority=Apple Worldwide Developer Relations Certification Authority\n\
             TeamIdentifier=FJ7T78T44N\n",
        );
        assert_eq!(
            metadata.authority.as_deref(),
            Some("Apple Development: Test (ABCD)")
        );
        assert_eq!(metadata.team_id.as_deref(), Some("FJ7T78T44N"));
    }

    #[test]
    fn ad_hoc_signature_has_no_authority() {
        let metadata = parse_metadata("Signature=adhoc\nTeamIdentifier=not set\n");
        assert!(metadata.authority.is_none());
    }

    #[test]
    fn finds_the_bundle_root_from_the_executable() {
        let root = std::env::temp_dir().join(format!(
            "olyvo-signing-test-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let executable = root.join("Olyvo.app/Contents/MacOS/olyvo-oauth-spike");
        std::fs::create_dir_all(executable.parent().unwrap()).unwrap();
        std::fs::write(&executable, b"test").unwrap();
        assert_eq!(
            bundle_root(&executable).as_deref(),
            Some(root.join("Olyvo.app").as_path())
        );
        assert!(bundle_root(&root.join("not-a-bundle/binary")).is_none());
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn test_binary_outside_a_bundle_is_blocked_not_passed() {
        let report = run();
        assert_ne!(report.status, crate::report::Status::Pass);
    }
}
