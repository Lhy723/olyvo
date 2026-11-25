//! Non-secret companion metadata for app-owned rclone remotes (`remotes_meta.json`).
//!
//! Stores only `(remote_name -> { backend, label })` in the private `0700`
//! data directory with file mode `0600`. Secrets, tokens, passwords, URLs and
//! arbitrary rclone options are never accepted or persisted here.

use serde_json::{Map, Value};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs::{self, OpenOptions},
    io::{self, Write},
    path::{Path, PathBuf},
};

pub(crate) const REMOTES_META_FILE_NAME: &str = "remotes_meta.json";
const MAX_BACKEND_LEN: usize = 64;
const MAX_LABEL_LEN: usize = 128;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct RemoteMeta {
    pub backend: String,
    pub label: Option<String>,
}

pub(crate) fn meta_path(data_dir: &Path) -> PathBuf {
    data_dir.join(REMOTES_META_FILE_NAME)
}

fn valid_backend_name(backend: &str) -> bool {
    !backend.is_empty()
        && backend.len() <= MAX_BACKEND_LEN
        && backend
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'_' | b'-'))
}

fn sanitize_label(label: Option<&str>) -> io::Result<Option<String>> {
    let Some(raw) = label else {
        return Ok(None);
    };
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Ok(None);
    }
    if trimmed.len() > MAX_LABEL_LEN || trimmed.chars().any(char::is_control) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "invalid remote label",
        ));
    }
    Ok(Some(trimmed.to_owned()))
}

fn valid_app_owned_remote_name(remote: &str) -> bool {
    !remote.starts_with("olyvo_") && crate::models::backend_config_model::valid_remote_name(remote)
}

fn validate_meta(remote: &str, meta: &RemoteMeta) -> io::Result<RemoteMeta> {
    if !valid_app_owned_remote_name(remote) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "invalid remote name",
        ));
    }
    let backend = meta.backend.trim().to_ascii_lowercase();
    if !valid_backend_name(&backend) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "invalid backend name",
        ));
    }
    let label = sanitize_label(meta.label.as_deref())?;
    Ok(RemoteMeta { backend, label })
}

pub(crate) fn load_remotes_meta(data_dir: &Path) -> BTreeMap<String, RemoteMeta> {
    let path = meta_path(data_dir);
    let Ok(raw) = fs::read_to_string(&path) else {
        return BTreeMap::new();
    };
    let _ = olyvo_journal::ensure_private_file_mode(&path);
    parse_remotes_meta(&raw)
}

fn parse_remotes_meta(raw: &str) -> BTreeMap<String, RemoteMeta> {
    let Ok(Value::Object(root)) = serde_json::from_str::<Value>(raw) else {
        return BTreeMap::new();
    };
    let mut out = BTreeMap::new();
    for (remote, value) in root {
        if !valid_app_owned_remote_name(&remote) {
            continue;
        }
        let Value::Object(fields) = value else {
            continue;
        };
        // Closed schema: reject any entry carrying unexpected fields (e.g. secrets/options).
        if !fields.keys().all(|key| key == "backend" || key == "label") {
            continue;
        }
        let Some(backend) = fields.get("backend").and_then(Value::as_str) else {
            continue;
        };
        let backend = backend.trim().to_ascii_lowercase();
        if !valid_backend_name(&backend) {
            continue;
        }
        let label = match fields.get("label") {
            None | Some(Value::Null) => None,
            Some(Value::String(text)) => match sanitize_label(Some(text)) {
                Ok(clean) => clean,
                Err(_) => continue,
            },
            Some(_) => continue,
        };
        out.insert(remote, RemoteMeta { backend, label });
    }
    out
}

pub(crate) fn upsert_remote_meta(
    data_dir: &Path,
    remote: &str,
    meta: RemoteMeta,
) -> io::Result<()> {
    let validated = validate_meta(remote, &meta)?;
    let mut all = load_remotes_meta(data_dir);
    all.insert(remote.to_owned(), validated);
    write_remotes_meta(data_dir, &all)
}

pub(crate) fn remove_remote_meta(data_dir: &Path, remote: &str) -> io::Result<()> {
    let path = meta_path(data_dir);
    if !path.exists() {
        return Ok(());
    }
    let mut all = load_remotes_meta(data_dir);
    if all.remove(remote).is_some() {
        write_remotes_meta(data_dir, &all)?;
    }
    Ok(())
}

pub(crate) fn sync_with_active_remotes(data_dir: &Path, active: &[String]) -> io::Result<()> {
    let path = meta_path(data_dir);
    if !path.exists() {
        return Ok(());
    }
    let active_set: BTreeSet<&str> = active.iter().map(String::as_str).collect();
    let mut all = load_remotes_meta(data_dir);
    let before_len = all.len();
    all.retain(|remote, _| active_set.contains(remote.as_str()));
    if all.len() != before_len {
        write_remotes_meta(data_dir, &all)?;
    }
    Ok(())
}

fn write_remotes_meta(data_dir: &Path, map: &BTreeMap<String, RemoteMeta>) -> io::Result<()> {
    olyvo_journal::ensure_data_dir(data_dir)?;
    let mut root = Map::new();
    for (remote, meta) in map {
        let mut obj = Map::new();
        obj.insert("backend".to_owned(), Value::String(meta.backend.clone()));
        if let Some(label) = &meta.label {
            obj.insert("label".to_owned(), Value::String(label.clone()));
        }
        root.insert(remote.clone(), Value::Object(obj));
    }
    let mut serialized = serde_json::to_vec_pretty(&Value::Object(root))
        .map_err(|err| io::Error::new(io::ErrorKind::InvalidData, err))?;
    serialized.push(b'\n');

    let path = meta_path(data_dir);
    let tmp_path = data_dir.join(".remotes_meta.json.tmp");
    write_private_bytes(&tmp_path, &serialized)?;
    fs::rename(&tmp_path, &path)?;
    olyvo_journal::ensure_private_file_mode(&path)?;
    Ok(())
}

fn write_private_bytes(path: &Path, bytes: &[u8]) -> io::Result<()> {
    #[cfg(unix)]
    use std::os::unix::fs::OpenOptionsExt as _;

    let mut options = OpenOptions::new();
    options.write(true).create(true).truncate(true);
    #[cfg(unix)]
    options.mode(0o600);
    let mut file = options.open(path)?;
    olyvo_journal::ensure_private_file_mode(path)?;
    file.write_all(bytes)?;
    file.flush()?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[cfg(unix)]
    use std::os::unix::fs::PermissionsExt as _;

    fn temp_dir(name: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("olyvo-remotes-meta-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        dir
    }

    #[test]
    fn meta_file_is_0600_and_contains_no_secrets() {
        let dir = temp_dir("basic");
        upsert_remote_meta(
            &dir,
            "home_nas",
            RemoteMeta {
                backend: "webdav".to_owned(),
                label: Some("家用 NAS".to_owned()),
            },
        )
        .unwrap();
        upsert_remote_meta(
            &dir,
            "archive_s3",
            RemoteMeta {
                backend: "s3".to_owned(),
                label: None,
            },
        )
        .unwrap();

        let path = meta_path(&dir);
        assert!(path.exists());
        #[cfg(unix)]
        {
            let dir_mode = fs::metadata(&dir).unwrap().permissions().mode() & 0o777;
            assert_eq!(dir_mode, 0o700);
            let file_mode = fs::metadata(&path).unwrap().permissions().mode() & 0o777;
            assert_eq!(file_mode, 0o600);
        }

        let raw = fs::read_to_string(&path).unwrap();
        assert!(!raw.contains("token"));
        assert!(!raw.contains("secret"));
        assert!(!raw.contains("password"));

        let loaded = load_remotes_meta(&dir);
        assert_eq!(loaded.len(), 2);
        assert_eq!(
            loaded.get("home_nas"),
            Some(&RemoteMeta {
                backend: "webdav".to_owned(),
                label: Some("家用 NAS".to_owned()),
            })
        );
        assert_eq!(
            loaded.get("archive_s3"),
            Some(&RemoteMeta {
                backend: "s3".to_owned(),
                label: None,
            })
        );

        sync_with_active_remotes(&dir, &["home_nas".to_owned()]).unwrap();
        let after_sync = load_remotes_meta(&dir);
        assert_eq!(after_sync.len(), 1);
        assert!(after_sync.contains_key("home_nas"));
        assert!(!after_sync.contains_key("archive_s3"));

        remove_remote_meta(&dir, "home_nas").unwrap();
        assert!(load_remotes_meta(&dir).is_empty());

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn closed_schema_rejects_entries_with_secret_or_unknown_fields_and_invalid_names() {
        let dir = temp_dir("closed-schema");
        assert!(
            upsert_remote_meta(
                &dir,
                "olyvo_google_1",
                RemoteMeta {
                    backend: "drive".to_owned(),
                    label: None,
                },
            )
            .is_err(),
            "managed olyvo_ prefix must be rejected"
        );

        let injected = r#"{
            "good_nas": { "backend": "webdav", "label": "NAS" },
            "bad_secret": { "backend": "webdav", "pass": "SENTINEL" },
            "olyvo_managed": { "backend": "drive" }
        }"#;
        let parsed = parse_remotes_meta(injected);
        assert_eq!(parsed.len(), 1);
        assert!(parsed.contains_key("good_nas"));
        assert!(!parsed.contains_key("bad_secret"));
        assert!(!parsed.contains_key("olyvo_managed"));
    }
}
