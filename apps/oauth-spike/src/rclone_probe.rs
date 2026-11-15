use std::{
    collections::BTreeSet,
    env, fmt, fs, io,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    time::{SystemTime, UNIX_EPOCH},
};

use rand::RngCore;

use crate::{report::StepReport, timefmt::format_rfc3339};

const MINIMUM_VERSION: Version = Version {
    major: 1,
    minor: 76,
    patch: 0,
};

pub fn run() -> StepReport {
    match probe() {
        Ok(detail) => StepReport::pass("rclone", detail),
        Err(failure) => failure.into_report(),
    }
}

fn probe() -> Result<String, ProbeFailure> {
    let rclone = resolve_rclone();
    let version = rclone_version(&rclone)?;
    if version < MINIMUM_VERSION {
        return Err(ProbeFailure::Fail(format!(
            "rclone {version} is older than the required {MINIMUM_VERSION}; upgrade rclone"
        )));
    }

    let root = TempRoot::new()?;
    let fixture = Fixture::create(root.path())?;
    let command = fixture.command(&rclone);
    execute(command, &fixture, version)
}

/// Resolves the executable before the child environment is cleared, so the
/// managed PATH cannot hide or hijack rclone.
fn resolve_rclone() -> PathBuf {
    let requested = env::var_os("RCLONE_BIN")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("rclone"));
    if requested.is_absolute() || requested.components().count() > 1 {
        return requested;
    }
    if let Some(path) = env::var_os("PATH") {
        for directory in env::split_paths(&path) {
            let candidate = directory.join(&requested);
            if candidate.is_file() {
                return candidate;
            }
        }
    }
    requested
}

fn rclone_version(rclone: &Path) -> Result<Version, ProbeFailure> {
    let output = Command::new(rclone)
        .arg("version")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .output()
        .map_err(|error| {
            if error.kind() == io::ErrorKind::NotFound {
                ProbeFailure::Blocked(
                    "rclone executable not found; install rclone >= 1.76.0 (or set RCLONE_BIN)"
                        .to_owned(),
                )
            } else {
                ProbeFailure::Fail(format!("could not execute rclone: {}", error.kind()))
            }
        })?;
    if !output.status.success() {
        return Err(ProbeFailure::Fail(
            "rclone version exited non-zero; its output was suppressed".to_owned(),
        ));
    }
    let stdout = String::from_utf8_lossy(&output.stdout);
    parse_version(&stdout).ok_or_else(|| {
        ProbeFailure::Fail("rclone returned an unrecognized version string".to_owned())
    })
}

fn parse_version(output: &str) -> Option<Version> {
    let first = output.lines().next()?;
    let rest = first.strip_prefix("rclone v")?;
    let mut parts = rest.split('.');
    let major = parts.next()?.parse().ok()?;
    let minor = parts.next()?.parse().ok()?;
    let patch: String = parts
        .next()?
        .chars()
        .take_while(char::is_ascii_digit)
        .collect();
    Some(Version {
        major,
        minor,
        patch: patch.parse().ok()?,
    })
}

fn execute(
    mut command: Command,
    fixture: &Fixture,
    version: Version,
) -> Result<String, ProbeFailure> {
    let argument_count = inspect_command(&command, fixture)?;
    let output = command.output().map_err(|error| {
        ProbeFailure::Fail(format!(
            "could not run the disposable rclone probe: {}",
            error.kind()
        ))
    })?;

    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    if stdout.contains(&fixture.access_token) || stderr.contains(&fixture.access_token) {
        return Err(ProbeFailure::Fail(
            "the short-lived access token appeared in rclone stdout/stderr".to_owned(),
        ));
    }
    if !output.status.success() {
        return Err(ProbeFailure::Fail(format!(
            "rclone exited with status {}; stdout and stderr were suppressed",
            output
                .status
                .code()
                .map(|code| code.to_string())
                .unwrap_or_else(|| "signal".to_owned())
        )));
    }

    for expected in ["one.txt", "two.txt"] {
        if !stdout.lines().any(|line| line == expected) {
            return Err(ProbeFailure::Fail(format!(
                "the disposable alias remote did not list {expected}"
            )));
        }
    }

    check_no_persisted_files(fixture)?;

    let detail = format!(
        "env-only alias remote={} listed=2; --config= present; argv token-free ({argument_count} args); \
         env allowlist={} names with only a short-lived access token; stdout/stderr token-free; \
         no config or token file written; rclone {version}",
        fixture.remote,
        fixture.env_pairs().len()
    );
    if detail.contains(&fixture.access_token) {
        return Err(ProbeFailure::Fail(
            "the probe evidence summary contains the access token".to_owned(),
        ));
    }
    Ok(detail)
}

fn inspect_command(command: &Command, fixture: &Fixture) -> Result<usize, ProbeFailure> {
    let args: Vec<String> = command
        .get_args()
        .map(|arg| arg.to_string_lossy().into_owned())
        .collect();
    if !args.iter().any(|arg| arg == "--config=") {
        return Err(ProbeFailure::Fail(
            "the probe argv does not contain --config=".to_owned(),
        ));
    }
    if args.iter().any(|arg| arg.contains(&fixture.access_token)) {
        return Err(ProbeFailure::Fail(
            "the access token appeared in the probe argv".to_owned(),
        ));
    }
    let lowered_args = args.join("\n").to_ascii_lowercase();
    if lowered_args.contains("refresh_token") || lowered_args.contains("client_secret") {
        return Err(ProbeFailure::Fail(
            "a refresh token or client secret name appeared in the probe argv".to_owned(),
        ));
    }

    let env: Vec<(String, String)> = command
        .get_envs()
        .map(|(name, value)| {
            (
                name.to_string_lossy().into_owned(),
                value
                    .map(|value| value.to_string_lossy().into_owned())
                    .unwrap_or_default(),
            )
        })
        .collect();
    let actual_names: BTreeSet<&str> = env.iter().map(|(name, _)| name.as_str()).collect();
    let expected_pairs = fixture.env_pairs();
    let expected_names: BTreeSet<&str> = expected_pairs
        .iter()
        .map(|(name, _)| name.as_str())
        .collect();
    if actual_names != expected_names {
        return Err(ProbeFailure::Fail(
            "the child environment is not the exact managed allowlist".to_owned(),
        ));
    }
    if env.iter().any(|(name, _)| {
        name == "RCLONE_CONFIG"
            || name == "RCLONE_CONFIG_PASS"
            || name.to_ascii_uppercase().contains("REFRESH")
    }) {
        return Err(ProbeFailure::Fail(
            "the child environment contains a forbidden rclone variable".to_owned(),
        ));
    }

    let token_name = format!(
        "RCLONE_CONFIG_{}_TOKEN",
        fixture.remote.to_ascii_uppercase()
    );
    let token_value = env
        .iter()
        .find(|(name, _)| name == &token_name)
        .map(|(_, value)| value)
        .ok_or_else(|| {
            ProbeFailure::Fail("the managed token environment variable is missing".to_owned())
        })?;
    let lowered = token_value.to_ascii_lowercase();
    if lowered.contains("refresh_token") || lowered.contains("client_secret") {
        return Err(ProbeFailure::Fail(
            "the injected token payload contains a refresh token or client secret".to_owned(),
        ));
    }
    let token: serde_json::Value = serde_json::from_str(token_value)
        .map_err(|_| ProbeFailure::Fail("the injected token is not valid JSON".to_owned()))?;
    let object = token
        .as_object()
        .ok_or_else(|| ProbeFailure::Fail("the injected token is not a JSON object".to_owned()))?;
    let keys: BTreeSet<&str> = object.keys().map(String::as_str).collect();
    if keys != BTreeSet::from(["access_token", "expiry", "token_type"]) {
        return Err(ProbeFailure::Fail(
            "the injected token has unexpected JSON fields".to_owned(),
        ));
    }
    if token["access_token"].as_str() != Some(fixture.access_token.as_str())
        || token["token_type"].as_str() != Some("Bearer")
        || token["expiry"].as_str().is_none()
    {
        return Err(ProbeFailure::Fail(
            "the injected access token payload is malformed".to_owned(),
        ));
    }
    for (name, value) in &env {
        if name != &token_name && value.contains(&fixture.access_token) {
            return Err(ProbeFailure::Fail(
                "the access token appears outside its dedicated environment variable".to_owned(),
            ));
        }
    }
    Ok(args.len())
}

fn check_no_persisted_files(fixture: &Fixture) -> Result<(), ProbeFailure> {
    let mut files = Vec::new();
    walk(&fixture.root, &mut files).map_err(|error| {
        ProbeFailure::Fail(format!(
            "could not inspect the probe directory: {}",
            error.kind()
        ))
    })?;
    for file in &files {
        let bytes = fs::read(file).map_err(|error| {
            ProbeFailure::Fail(format!("could not read a probe file: {}", error.kind()))
        })?;
        if contains(&bytes, fixture.access_token.as_bytes()) {
            return Err(ProbeFailure::Fail(
                "the access token was written to a file during the probe".to_owned(),
            ));
        }
    }
    let unexpected = files
        .iter()
        .filter(|file| !file.starts_with(&fixture.data))
        .count();
    if unexpected > 0 {
        return Err(ProbeFailure::Fail(format!(
            "rclone wrote {unexpected} unexpected file(s) outside the fixture data directory"
        )));
    }
    Ok(())
}

fn walk(directory: &Path, files: &mut Vec<PathBuf>) -> io::Result<()> {
    for entry in fs::read_dir(directory)? {
        let entry = entry?;
        let file_type = entry.file_type()?;
        let path = entry.path();
        if file_type.is_dir() {
            walk(&path, files)?;
        } else if file_type.is_file() {
            files.push(path);
        }
    }
    Ok(())
}

fn contains(haystack: &[u8], needle: &[u8]) -> bool {
    !needle.is_empty()
        && haystack
            .windows(needle.len())
            .any(|window| window == needle)
}

fn now_unix() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_secs())
        .unwrap_or_default()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
struct Version {
    major: u64,
    minor: u64,
    patch: u64,
}

impl fmt::Display for Version {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "v{}.{}.{}", self.major, self.minor, self.patch)
    }
}

struct TempRoot {
    path: PathBuf,
}

impl TempRoot {
    fn new() -> Result<Self, ProbeFailure> {
        let path = env::temp_dir().join(format!(
            "olyvo-oauth-spike-{}-{:016x}",
            std::process::id(),
            rand::rng().next_u64()
        ));
        fs::create_dir_all(&path).map_err(|error| {
            ProbeFailure::Fail(format!(
                "could not create the probe temp directory: {}",
                error.kind()
            ))
        })?;
        Ok(Self { path })
    }

    fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for TempRoot {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

struct Fixture {
    root: PathBuf,
    data: PathBuf,
    home: PathBuf,
    tmp: PathBuf,
    cwd: PathBuf,
    remote: String,
    access_token: String,
}

impl Fixture {
    fn create(root: &Path) -> Result<Self, ProbeFailure> {
        let data = root.join("data");
        let home = root.join("home");
        let tmp = root.join("tmp");
        let cwd = root.join("cwd");
        for directory in [&data, &home, &tmp, &cwd] {
            fs::create_dir_all(directory).map_err(|error| {
                ProbeFailure::Fail(format!(
                    "could not create the probe fixture: {}",
                    error.kind()
                ))
            })?;
        }
        for (name, contents) in [("one.txt", b"one\n" as &[u8]), ("two.txt", b"two\n")] {
            fs::write(data.join(name), contents).map_err(|error| {
                ProbeFailure::Fail(format!(
                    "could not write the probe fixture: {}",
                    error.kind()
                ))
            })?;
        }
        let suffix = format!("{:012x}", rand::rng().next_u64() & 0xffff_ffff_ffff);
        Ok(Self {
            root: root.to_path_buf(),
            data,
            home,
            tmp,
            cwd,
            remote: format!("olyvo_spike_{suffix}"),
            access_token: format!("sentinel-access-token-{:016x}", rand::rng().next_u64()),
        })
    }

    fn env_pairs(&self) -> Vec<(String, String)> {
        let prefix = format!("RCLONE_CONFIG_{}_", self.remote.to_ascii_uppercase());
        let token = serde_json::json!({
            "access_token": self.access_token.as_str(),
            "token_type": "Bearer",
            "expiry": format_rfc3339(now_unix() + 3_600),
        })
        .to_string();
        vec![
            ("PATH".to_owned(), "/usr/bin:/bin".to_owned()),
            ("HOME".to_owned(), self.home.to_string_lossy().into_owned()),
            ("TMPDIR".to_owned(), self.tmp.to_string_lossy().into_owned()),
            (format!("{prefix}TYPE"), "alias".to_owned()),
            (
                format!("{prefix}REMOTE"),
                self.data.to_string_lossy().into_owned(),
            ),
            (format!("{prefix}TOKEN"), token),
        ]
    }

    fn command(&self, rclone: &Path) -> Command {
        let mut command = Command::new(rclone);
        command
            .arg("lsf")
            .arg("--config=")
            .arg(format!("{}:", self.remote))
            .env_clear()
            .envs(self.env_pairs())
            .current_dir(&self.cwd)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        command
    }
}

#[derive(Debug)]
enum ProbeFailure {
    Blocked(String),
    Fail(String),
}

impl ProbeFailure {
    fn into_report(self) -> StepReport {
        match self {
            Self::Blocked(detail) => StepReport::blocked("rclone", detail),
            Self::Fail(detail) => StepReport::fail("rclone", detail),
        }
    }

    #[cfg(test)]
    fn detail(&self) -> &str {
        match self {
            Self::Blocked(detail) | Self::Fail(detail) => detail,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_rclone_version_lines() {
        assert_eq!(
            parse_version("rclone v1.76.0\n- os/version: darwin\n"),
            Some(Version {
                major: 1,
                minor: 76,
                patch: 0
            })
        );
        assert_eq!(
            parse_version("rclone v1.75.3-beta.1\n"),
            Some(Version {
                major: 1,
                minor: 75,
                patch: 3
            })
        );
        assert_eq!(parse_version("not rclone"), None);
    }

    #[test]
    fn managed_command_is_env_only_and_token_free_in_argv() {
        let root = TempRoot::new().unwrap();
        let fixture = Fixture::create(root.path()).unwrap();
        let command = fixture.command(Path::new("rclone"));
        let argument_count = inspect_command(&command, &fixture).unwrap();
        assert_eq!(argument_count, 3);

        let args: Vec<String> = command
            .get_args()
            .map(|arg| arg.to_string_lossy().into_owned())
            .collect();
        assert_eq!(args[0], "lsf");
        assert_eq!(args[1], "--config=");
        assert!(args[2].starts_with("olyvo_spike_"));
        assert!(!args.iter().any(|arg| arg.contains(&fixture.access_token)));

        let env = fixture.env_pairs();
        assert_eq!(env.len(), 6);
        assert!(env.iter().all(|(name, _)| name != "RCLONE_CONFIG_PASS"));
        let token = env
            .iter()
            .find(|(name, _)| name.ends_with("_TOKEN"))
            .map(|(_, value)| value)
            .unwrap();
        assert!(token.contains(&fixture.access_token));
        assert!(!token.contains("refresh_token"));
        assert!(!token.contains("client_secret"));
    }

    #[test]
    fn real_disposable_alias_probe_runs_when_rclone_is_available() {
        match probe() {
            Ok(detail) => {
                assert!(detail.contains("listed=2"));
                assert!(detail.contains("no config or token file written"));
            }
            Err(ProbeFailure::Blocked(reason)) if reason.contains("not found") => {}
            Err(failure) => panic!("unexpected rclone probe failure: {}", failure.detail()),
        }
    }
}
