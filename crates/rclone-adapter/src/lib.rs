//! Safe rclone command adapter.
//! Copy-only, non-overwriting mutations; no shell; no raw secrets in errors.

use olyvo_domain::{CloudEntry, CloudPath};
use serde::Deserialize;
use std::{
    error::Error,
    fmt,
    path::PathBuf,
    process::{Command, Stdio},
    sync::atomic::Ordering,
    time::Duration,
};

#[derive(Debug)]
pub enum RcloneError {
    NotFound,
    CommandFailed(Option<i32>),
    Io(std::io::Error),
    InvalidResponse,
}
impl fmt::Display for RcloneError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NotFound => write!(f, "rclone executable not found; install rclone >= 1.76.0"),
            Self::CommandFailed(code) => write!(
                f,
                "rclone returned non-zero exit status ({code:?}); no raw stderr was exposed"
            ),
            Self::Io(err) => write!(f, "unable to execute rclone: {}", err.kind()),
            Self::InvalidResponse => write!(f, "rclone returned unexpected data"),
        }
    }
}
impl Error for RcloneError {}

#[derive(Debug, Clone)]
pub struct RcloneClient {
    executable: PathBuf,
}
impl Default for RcloneClient {
    fn default() -> Self {
        Self::new()
    }
}
impl RcloneClient {
    pub fn new() -> Self {
        Self {
            executable: PathBuf::from("rclone"),
        }
    }

    /// Primarily for tests and managed installs. Never accept an untrusted binary path.
    pub fn with_executable(executable: PathBuf) -> Self {
        Self { executable }
    }

    fn execute(&self, args: &[&str]) -> Result<String, RcloneError> {
        // Avoid shell expansion, interpolation, or logging command args.
        let output = Command::new(&self.executable)
            .args(args)
            .output()
            .map_err(|err| {
                if err.kind() == std::io::ErrorKind::NotFound {
                    RcloneError::NotFound
                } else {
                    RcloneError::Io(err)
                }
            })?;
        if !output.status.success() {
            return Err(RcloneError::CommandFailed(output.status.code()));
        }
        String::from_utf8(output.stdout).map_err(|_| RcloneError::InvalidResponse)
    }

    pub fn version(&self) -> Result<String, RcloneError> {
        let output = self.execute(&["version"])?;
        output
            .lines()
            .next()
            .map(str::to_owned)
            .ok_or(RcloneError::InvalidResponse)
    }

    pub fn list_remotes(&self) -> Result<Vec<String>, RcloneError> {
        parse_remotes(&self.execute(&["listremotes"])?).ok_or(RcloneError::InvalidResponse)
    }

    pub fn list_directory(&self, path: &CloudPath) -> Result<Vec<CloudEntry>, RcloneError> {
        let target = path.as_rclone_arg();
        let response = self.execute(&["lsjson", "--max-depth", "1", &target])?;
        parse_entries(&response)
    }

    /// Copy one item without overwriting. Never deletes or moves anything.
    pub fn copy_item(
        &self,
        request: &CopyRequest,
        cancel: &std::sync::atomic::AtomicBool,
    ) -> Result<CopyOutcome, RcloneError> {
        if cancel.load(Ordering::Relaxed) {
            return Ok(CopyOutcome::Cancelled);
        }
        let subcommand = if request.is_dir { "copy" } else { "copyto" };
        let source = request.source.as_rclone_arg();
        let destination = request.destination.as_rclone_arg();
        // Output is discarded: rclone output may contain paths or credentials.
        let mut child = Command::new(&self.executable)
            .args([
                subcommand,
                source.as_str(),
                destination.as_str(),
                "--ignore-existing",
                "--stats=0",
            ])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|err| {
                if err.kind() == std::io::ErrorKind::NotFound {
                    RcloneError::NotFound
                } else {
                    RcloneError::Io(err)
                }
            })?;

        loop {
            if cancel.load(Ordering::Relaxed) {
                let _ = child.kill();
                let _ = child.wait();
                return Ok(CopyOutcome::Cancelled);
            }
            match child.try_wait() {
                Ok(Some(status)) => {
                    return if status.success() {
                        Ok(CopyOutcome::Copied)
                    } else {
                        Err(RcloneError::CommandFailed(status.code()))
                    };
                }
                Ok(None) => std::thread::sleep(Duration::from_millis(100)),
                Err(err) => {
                    let _ = child.kill();
                    let _ = child.wait();
                    return Err(RcloneError::Io(err));
                }
            }
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CopyRequest {
    pub source: CloudPath,
    pub destination: CloudPath,
    pub is_dir: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CopyOutcome {
    Copied,
    Cancelled,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RcloneStatus {
    Ready,
    ExecutableMissing,
    CommandFailed(Option<i32>),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RcloneProbe {
    pub status: RcloneStatus,
    pub version: Option<String>,
    pub remotes: Vec<String>,
}

fn status_from_error(err: RcloneError) -> RcloneStatus {
    match err {
        RcloneError::NotFound => RcloneStatus::ExecutableMissing,
        RcloneError::CommandFailed(code) => RcloneStatus::CommandFailed(code),
        RcloneError::Io(_) | RcloneError::InvalidResponse => RcloneStatus::CommandFailed(None),
    }
}

impl RcloneClient {
    /// Best-effort environment snapshot. Never exposes stderr or config contents.
    pub fn probe(&self) -> RcloneProbe {
        let version = match self.version() {
            Ok(version) => version,
            Err(err) => {
                return RcloneProbe {
                    status: status_from_error(err),
                    version: None,
                    remotes: Vec::new(),
                };
            }
        };
        // Remotes are only reported once both commands succeed: Ready means the
        // environment is fully usable, not just that a binary exists.
        match self.list_remotes() {
            Ok(remotes) => RcloneProbe {
                status: RcloneStatus::Ready,
                version: Some(version),
                remotes,
            },
            Err(err) => RcloneProbe {
                status: status_from_error(err),
                version: Some(version),
                remotes: Vec::new(),
            },
        }
    }
}

fn parse_remotes(raw: &str) -> Option<Vec<String>> {
    raw.lines()
        .map(|line| {
            let name = line.strip_suffix(':')?;
            CloudPath::root(name).ok()?;
            Some(name.to_owned())
        })
        .collect()
}

#[derive(Debug, Deserialize)]
struct RcloneJsonEntry {
    #[serde(rename = "Name")]
    name: String,
    #[serde(rename = "IsDir")]
    is_dir: bool,
    #[serde(rename = "Size")]
    size: Option<i64>,
    #[serde(rename = "MimeType")]
    mime_type: Option<String>,
    #[serde(rename = "ModTime")]
    modified_at: Option<String>,
}

fn parse_entries(raw: &str) -> Result<Vec<CloudEntry>, RcloneError> {
    let entries: Vec<RcloneJsonEntry> =
        serde_json::from_str(raw).map_err(|_| RcloneError::InvalidResponse)?;
    Ok(entries
        .into_iter()
        .map(|e| CloudEntry {
            name: e.name,
            is_dir: e.is_dir,
            bytes: e.size.and_then(|v| u64::try_from(v).ok()),
            mime_type: e.mime_type,
            modified_at: e.modified_at,
        })
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicBool;
    #[test]
    fn parses_remotes() {
        assert_eq!(
            parse_remotes("drive:\ns3:\n"),
            Some(vec!["drive".into(), "s3".into()])
        );
        assert!(parse_remotes("bad remote:\n").is_none());
    }
    #[test]
    fn parses_lsjson() {
        let sample = r#"[{"Name":"docs","IsDir":true,"Size":-1},{"Name":"file.txt","IsDir":false,"Size":42,"MimeType":"text/plain"}]"#;
        let result = parse_entries(sample).unwrap();
        assert_eq!(result[0].bytes, None);
        assert_eq!(result[1].bytes, Some(42));
        assert_eq!(result[1].mime_type.as_deref(), Some("text/plain"));
    }
    #[test]
    fn rejects_invalid_json() {
        assert!(parse_entries("{}").is_err());
    }
    #[test]
    fn malformed_remote_output_is_rejected() {
        assert!(parse_remotes("some text\n").is_none());
    }
    #[test]
    fn probe_reports_missing_executable() {
        let client =
            RcloneClient::with_executable(std::path::PathBuf::from("olyvo-nonexistent-rclone"));
        let probe = client.probe();
        assert_eq!(probe.status, RcloneStatus::ExecutableMissing);
        assert_eq!(probe.version, None);
        assert!(probe.remotes.is_empty());
    }
    #[test]
    fn probe_reports_command_failure() {
        let client = RcloneClient::with_executable(std::path::PathBuf::from("/usr/bin/false"));
        let probe = client.probe();
        assert_eq!(probe.status, RcloneStatus::CommandFailed(Some(1)));
        assert_eq!(probe.version, None);
        assert!(probe.remotes.is_empty());
    }
    #[test]
    fn probe_reports_version_without_valid_remotes() {
        // `/bin/echo version` yields a version line, but `listremotes` echoes
        // "listremotes", which is not a valid remote list: the probe keeps the
        // version and reports CommandFailed(None) rather than Ready.
        let client = RcloneClient::with_executable(std::path::PathBuf::from("/bin/echo"));
        let probe = client.probe();
        assert_eq!(probe.version.as_deref(), Some("version"));
        assert_eq!(probe.status, RcloneStatus::CommandFailed(None));
        assert!(probe.remotes.is_empty());
    }
    #[cfg(unix)]
    fn probe_script(name: &str, body: &str) -> (RcloneClient, std::path::PathBuf) {
        use std::os::unix::fs::PermissionsExt;
        let dir_name = format!("olyvo-rclone-probe-{}-{name}", std::process::id());
        let dir = std::env::temp_dir().join(dir_name);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("rclone");
        std::fs::write(&path, format!("#!/bin/sh\n{body}\n")).unwrap();
        let mut permissions = std::fs::metadata(&path).unwrap().permissions();
        permissions.set_mode(0o755);
        std::fs::set_permissions(&path, permissions).unwrap();
        (RcloneClient::with_executable(path.clone()), path)
    }
    #[cfg(unix)]
    fn cleanup_script(path: &std::path::Path) {
        let _ = std::fs::remove_file(path);
        if let Some(dir) = path.parent() {
            let _ = std::fs::remove_dir(dir);
        }
    }
    #[cfg(unix)]
    #[test]
    fn probe_ready_with_remotes() {
        let (client, script) = probe_script("ready-with-remotes", "echo 'a:'");
        let probe = client.probe();
        assert_eq!(probe.status, RcloneStatus::Ready);
        assert!(probe.version.is_some());
        assert_eq!(probe.remotes, vec!["a".to_owned()]);
        cleanup_script(&script);
    }
    #[cfg(unix)]
    #[test]
    fn probe_ready_with_empty_remotes() {
        // `probe()` asks for a version first and treats empty output as
        // InvalidResponse, so the script answers `version` and prints nothing
        // for `listremotes`: an empty account must still probe as Ready.
        let (client, script) = probe_script(
            "ready-empty-remotes",
            "if [ \"$1\" = version ]; then echo 'rclone v1.76.0'; else exit 0; fi",
        );
        let probe = client.probe();
        assert_eq!(probe.status, RcloneStatus::Ready);
        assert!(probe.version.is_some());
        assert!(probe.remotes.is_empty());
        cleanup_script(&script);
    }
    #[cfg(unix)]
    fn copy_script(
        name: &str,
        body: &str,
    ) -> (RcloneClient, std::path::PathBuf, std::path::PathBuf) {
        use std::os::unix::fs::PermissionsExt;
        let dir_name = format!("olyvo-rclone-copy-{}-{name}", std::process::id());
        let dir = std::env::temp_dir().join(dir_name);
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let args_file = dir.join("args.txt");
        let path = dir.join("rclone");
        let body = body.replace("{args}", args_file.to_str().unwrap());
        std::fs::write(&path, format!("#!/bin/sh\n{body}\n")).unwrap();
        let mut permissions = std::fs::metadata(&path).unwrap().permissions();
        permissions.set_mode(0o755);
        std::fs::set_permissions(&path, permissions).unwrap();
        (RcloneClient::with_executable(path.clone()), path, args_file)
    }
    #[cfg(unix)]
    fn cleanup_copy_script(script: &std::path::Path, args_file: &std::path::Path) {
        let _ = std::fs::remove_file(args_file);
        cleanup_script(script);
    }
    fn file_copy_request() -> CopyRequest {
        CopyRequest {
            source: CloudPath::parse("drive:docs/a.txt").unwrap(),
            destination: CloudPath::parse("drive:backup/a.txt").unwrap(),
            is_dir: false,
        }
    }
    #[cfg(unix)]
    #[test]
    fn copy_item_file_uses_copyto_without_forbidden_commands() {
        let (client, script, args_file) =
            copy_script("file-args", "printf '%s\\n' \"$@\" > '{args}'\nexit 0");
        let outcome = client
            .copy_item(&file_copy_request(), &AtomicBool::new(false))
            .unwrap();
        assert_eq!(outcome, CopyOutcome::Copied);
        let recorded = std::fs::read_to_string(&args_file).unwrap();
        let lines: Vec<&str> = recorded.lines().collect();
        assert_eq!(lines.first(), Some(&"copyto"));
        assert!(lines.contains(&"drive:docs/a.txt"));
        assert!(lines.contains(&"drive:backup/a.txt"));
        assert!(lines.contains(&"--ignore-existing"));
        let forbidden = vec![
            String::from("sync"),
            String::from("delete"),
            String::from("move"),
        ];
        for command in forbidden {
            assert!(!recorded.contains(&command));
        }
        cleanup_copy_script(&script, &args_file);
    }
    #[cfg(unix)]
    #[test]
    fn copy_item_dir_uses_copy() {
        let (client, script, args_file) =
            copy_script("dir-args", "printf '%s\\n' \"$@\" > '{args}'\nexit 0");
        let request = CopyRequest {
            source: CloudPath::parse("drive:docs").unwrap(),
            destination: CloudPath::parse("drive:backup/docs").unwrap(),
            is_dir: true,
        };
        let outcome = client.copy_item(&request, &AtomicBool::new(false)).unwrap();
        assert_eq!(outcome, CopyOutcome::Copied);
        let recorded = std::fs::read_to_string(&args_file).unwrap();
        let lines: Vec<&str> = recorded.lines().collect();
        assert_eq!(lines.first(), Some(&"copy"));
        assert!(!lines.contains(&"copyto"));
        assert!(lines.contains(&"--ignore-existing"));
        cleanup_copy_script(&script, &args_file);
    }
    #[cfg(unix)]
    #[test]
    fn copy_item_reports_non_zero_exit() {
        let (client, script, args_file) = copy_script("failure", "exit 3");
        let result = client.copy_item(&file_copy_request(), &AtomicBool::new(false));
        assert!(matches!(result, Err(RcloneError::CommandFailed(Some(3)))));
        cleanup_copy_script(&script, &args_file);
    }
    #[cfg(unix)]
    #[test]
    fn copy_item_skips_spawn_when_precancelled() {
        let (client, script, args_file) =
            copy_script("precancelled", "printf '%s\\n' \"$@\" > '{args}'\nexit 0");
        let outcome = client
            .copy_item(&file_copy_request(), &AtomicBool::new(true))
            .unwrap();
        assert_eq!(outcome, CopyOutcome::Cancelled);
        assert!(!args_file.exists());
        cleanup_copy_script(&script, &args_file);
    }
    #[test]
    fn copy_item_reports_missing_executable() {
        let client = RcloneClient::with_executable(std::path::PathBuf::from(
            "olyvo-nonexistent-rclone-copy",
        ));
        let result = client.copy_item(&file_copy_request(), &AtomicBool::new(false));
        assert!(matches!(result, Err(RcloneError::NotFound)));
    }
}
