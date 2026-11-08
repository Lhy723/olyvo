//! Safe, read-only rclone command adapter.
//! No shell, no mutation commands, no raw secrets in error messages.

use olyvo_domain::{CloudEntry, CloudPath};
use serde::Deserialize;
use std::{error::Error, fmt, path::PathBuf, process::Command};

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
}
