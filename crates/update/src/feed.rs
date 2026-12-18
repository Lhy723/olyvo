//! Signed update feed: envelope parsing, signature verification and manifest
//! validation. This module never performs network access.
//!
//! Feed layout (schema 1):
//!   {"schema":1,"payload":"<base64 JSON>","signature":"<base64 RSA PKCS#1 v1.5 SHA-256>"}
//! The signature covers the decoded payload bytes. The payload is an
//! UpdateManifest with a version, release notes and per-target artifacts.
//!
//! Signature verification shells out to the OS-provided /usr/bin/openssl so
//! this crate does not add a cryptography dependency. The signed bytes are
//! written to a private 0700 scratch directory and removed on drop.

use crate::Version;
use base64::{Engine as _, engine::general_purpose::STANDARD};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::fmt;
use std::fs::{self, File, OpenOptions};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};
use url::Url;

pub const FEED_SCHEMA: u32 = 1;
pub const MANIFEST_SCHEMA: u32 = 1;
pub const MAX_FEED_BYTES: usize = 256 * 1024;
pub const MAX_PAYLOAD_BYTES: usize = 256 * 1024;
pub const MAX_NOTES_BYTES: usize = 32 * 1024;
pub const MAX_ASSET_BYTES: u64 = 1_500_000_000;
pub const MAX_TARGETS: usize = 16;
pub const OPENSSL_PATH: &str = "/usr/bin/openssl";

/// Public half of the Olyvo update signing key. The private half is kept out
/// of the repository; see docs/UPDATES.md.
pub const TRUSTED_UPDATE_PUBLIC_KEY: &str =
    include_str!("../../../assets/update-signing-public.pem");

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FeedError {
    FeedTooLarge,
    Malformed(&'static str),
    InvalidSignature,
    VerifierUnavailable,
    InvalidManifest(&'static str),
    UnsupportedSchema(u32),
    UnsupportedTarget(String),
    Io(String),
}

impl fmt::Display for FeedError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::FeedTooLarge => write!(f, "更新发布信息过大，已拒绝。"),
            Self::Malformed(reason) => write!(f, "更新发布信息格式无效（{reason}）。"),
            Self::InvalidSignature => write!(f, "更新签名校验未通过，已拒绝。"),
            Self::VerifierUnavailable => write!(f, "系统缺少可用的签名校验工具，无法验证更新。"),
            Self::InvalidManifest(reason) => write!(f, "更新清单无效（{reason}）。"),
            Self::UnsupportedSchema(schema) => write!(f, "不支持的更新清单版本：{schema}。"),
            Self::UnsupportedTarget(target) => {
                write!(f, "这个版本没有适用于当前设备（{target}）的安装包。")
            }
            Self::Io(detail) => write!(f, "更新校验的本地文件操作失败：{detail}"),
        }
    }
}

impl std::error::Error for FeedError {}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct UpdateTarget {
    pub target: String,
    pub url: String,
    pub sha256: String,
    pub size: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct UpdateManifest {
    pub schema: u32,
    pub version: String,
    pub notes: String,
    pub targets: Vec<UpdateTarget>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UpdateDecision {
    UpToDate {
        current: Version,
        latest: Version,
    },
    Available {
        version: Version,
        notes: String,
        target: UpdateTarget,
    },
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SignedFeedEnvelope {
    schema: u32,
    payload: String,
    signature: String,
}

/// Hash bytes and return lowercase hex.
pub fn sha256_hex(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    hex(&digest)
}

fn hex(digest: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(digest.len() * 2);
    for byte in digest {
        out.push(HEX[(byte >> 4) as usize] as char);
        out.push(HEX[(byte & 0x0f) as usize] as char);
    }
    out
}

/// Hash a file in streaming chunks so large archives stay off the heap.
pub fn sha256_file(path: &Path) -> Result<String, FeedError> {
    let mut file = File::open(path).map_err(|err| FeedError::Io(err.to_string()))?;
    let mut hasher = Sha256::new();
    let mut buffer = [0u8; 64 * 1024];
    loop {
        let n = file
            .read(&mut buffer)
            .map_err(|err| FeedError::Io(err.to_string()))?;
        if n == 0 {
            break;
        }
        hasher.update(&buffer[..n]);
    }
    Ok(hex(&hasher.finalize()))
}

/// Verify the RSA-PKCS#1-v1.5/SHA-256 signature and return decoded payload.
pub fn verify_signed_feed(feed: &[u8], public_key_pem: &str) -> Result<Vec<u8>, FeedError> {
    if feed.len() > MAX_FEED_BYTES {
        return Err(FeedError::FeedTooLarge);
    }
    let envelope: SignedFeedEnvelope =
        serde_json::from_slice(feed).map_err(|_| FeedError::Malformed("无法解析签名信封"))?;
    if envelope.schema != FEED_SCHEMA {
        return Err(FeedError::UnsupportedSchema(envelope.schema));
    }
    if envelope.payload.len() > MAX_PAYLOAD_BYTES * 4 || envelope.signature.len() > 8192 {
        return Err(FeedError::FeedTooLarge);
    }
    let payload = STANDARD
        .decode(envelope.payload.as_bytes())
        .map_err(|_| FeedError::Malformed("payload 不是合法 base64"))?;
    let signature = STANDARD
        .decode(envelope.signature.as_bytes())
        .map_err(|_| FeedError::Malformed("signature 不是合法 base64"))?;
    if payload.len() > MAX_PAYLOAD_BYTES {
        return Err(FeedError::FeedTooLarge);
    }
    if signature.len() < 64 || signature.len() > 1024 {
        return Err(FeedError::InvalidSignature);
    }
    if !public_key_pem.contains("BEGIN PUBLIC KEY") || public_key_pem.len() > 16 * 1024 {
        return Err(FeedError::VerifierUnavailable);
    }

    let scratch = ScratchDir::new().map_err(|err| FeedError::Io(err.to_string()))?;
    let pub_path = scratch.path().join("public-key.pem");
    let payload_path = scratch.path().join("payload.json");
    let sig_path = scratch.path().join("signature.bin");
    write_private(&pub_path, public_key_pem.as_bytes())?;
    write_private(&payload_path, &payload)?;
    write_private(&sig_path, &signature)?;

    let output = Command::new(OPENSSL_PATH)
        .args(["dgst", "-sha256", "-verify"])
        .arg(&pub_path)
        .arg("-signature")
        .arg(&sig_path)
        .arg(&payload_path)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .output()
        .map_err(|_| FeedError::VerifierUnavailable)?;

    if output.status.success() && String::from_utf8_lossy(&output.stdout).contains("Verified OK") {
        Ok(payload)
    } else {
        Err(FeedError::InvalidSignature)
    }
}

/// Verify a feed with an explicit key and parse its manifest.
pub fn load_signed_feed(feed: &[u8], public_key_pem: &str) -> Result<UpdateManifest, FeedError> {
    let payload = verify_signed_feed(feed, public_key_pem)?;
    parse_manifest(&payload)
}

/// Verify a feed with the embedded production key.
pub fn load_trusted_feed(feed: &[u8]) -> Result<UpdateManifest, FeedError> {
    load_signed_feed(feed, TRUSTED_UPDATE_PUBLIC_KEY)
}

pub fn parse_manifest(payload: &[u8]) -> Result<UpdateManifest, FeedError> {
    if payload.len() > MAX_PAYLOAD_BYTES {
        return Err(FeedError::FeedTooLarge);
    }
    let manifest: UpdateManifest =
        serde_json::from_slice(payload).map_err(|_| FeedError::Malformed("无法解析更新清单"))?;
    validate_manifest(&manifest)?;
    Ok(manifest)
}

fn validate_manifest(manifest: &UpdateManifest) -> Result<(), FeedError> {
    if manifest.schema != MANIFEST_SCHEMA {
        return Err(FeedError::UnsupportedSchema(manifest.schema));
    }
    if Version::parse(&manifest.version).is_none() {
        return Err(FeedError::InvalidManifest("版本号不是 主.次.补丁"));
    }
    if manifest.notes.len() > MAX_NOTES_BYTES {
        return Err(FeedError::InvalidManifest("更新说明过长"));
    }
    if manifest.notes.contains('\0') {
        return Err(FeedError::InvalidManifest("更新说明包含非法字符"));
    }
    if manifest.targets.is_empty() || manifest.targets.len() > MAX_TARGETS {
        return Err(FeedError::InvalidManifest("目标平台数量不合法"));
    }
    for (index, target) in manifest.targets.iter().enumerate() {
        if target.target.is_empty()
            || target.target.len() > 64
            || !target
                .target
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-' || b == b'_')
        {
            return Err(FeedError::InvalidManifest("目标平台名称不合法"));
        }
        if manifest.targets[..index]
            .iter()
            .any(|prev| prev.target == target.target)
        {
            return Err(FeedError::InvalidManifest("目标平台重复"));
        }
        validate_https_or_loopback_url(&target.url)?;
        if !is_sha256_hex(&target.sha256) {
            return Err(FeedError::InvalidManifest("sha256 不是 64 位小写十六进制"));
        }
        if target.size == 0 || target.size > MAX_ASSET_BYTES {
            return Err(FeedError::InvalidManifest("安装包大小不合法"));
        }
    }
    Ok(())
}

fn is_sha256_hex(value: &str) -> bool {
    value.len() == 64
        && value
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

fn validate_https_or_loopback_url(raw: &str) -> Result<(), FeedError> {
    let url = Url::parse(raw).map_err(|_| FeedError::InvalidManifest("下载地址不是合法 URL"))?;
    if !url.username().is_empty() || url.password().is_some() {
        return Err(FeedError::InvalidManifest("下载地址不能携带凭据"));
    }
    let host = url
        .host_str()
        .ok_or(FeedError::InvalidManifest("下载地址缺少主机"))?;
    let loopback = matches!(host, "127.0.0.1" | "localhost" | "::1");
    if url.scheme() != "https" && !(url.scheme() == "http" && loopback) {
        return Err(FeedError::InvalidManifest(
            "下载地址必须使用 https（本机回环用于测试）",
        ));
    }
    Ok(())
}

impl UpdateManifest {
    /// Compare this signed release with the running version and select the
    /// archive for the requested target.
    pub fn decide(&self, current: &str, target: &str) -> Result<UpdateDecision, FeedError> {
        let current =
            Version::parse(current).ok_or(FeedError::InvalidManifest("当前版本号无效"))?;
        let latest =
            Version::parse(&self.version).ok_or(FeedError::InvalidManifest("版本号无效"))?;
        if latest <= current {
            return Ok(UpdateDecision::UpToDate { current, latest });
        }
        let some = self
            .targets
            .iter()
            .find(|candidate| candidate.target == target)
            .cloned()
            .ok_or_else(|| FeedError::UnsupportedTarget(target.to_owned()))?;
        Ok(UpdateDecision::Available {
            version: latest,
            notes: self.notes.clone(),
            target: some,
        })
    }
}

/// Check that a downloaded archive has the signed size and SHA-256.
pub fn verify_archive(path: &Path, target: &UpdateTarget) -> Result<(), FeedError> {
    let len = fs::metadata(path)
        .map_err(|err| FeedError::Io(err.to_string()))?
        .len();
    if len != target.size {
        return Err(FeedError::InvalidManifest(
            "下载的更新包大小与签名清单不一致",
        ));
    }
    let digest = sha256_file(path)?;
    if digest != target.sha256 {
        return Err(FeedError::InvalidManifest(
            "下载的更新包 SHA-256 与签名清单不一致",
        ));
    }
    Ok(())
}

static SCRATCH_COUNTER: AtomicU64 = AtomicU64::new(0);

struct ScratchDir {
    path: PathBuf,
}

impl ScratchDir {
    fn new() -> std::io::Result<Self> {
        let base = std::env::temp_dir();
        for _ in 0..32 {
            let nonce = SCRATCH_COUNTER.fetch_add(1, Ordering::Relaxed);
            let stamp = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map_or(0, |d| d.as_nanos());
            let path = base.join(format!(
                "olyvo-update-verify-{}-{}-{}",
                std::process::id(),
                stamp,
                nonce
            ));
            #[cfg(unix)]
            {
                use std::os::unix::fs::DirBuilderExt as _;
                let mut builder = fs::DirBuilder::new();
                builder.mode(0o700);
                match builder.create(&path) {
                    Ok(()) => return Ok(Self { path }),
                    Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => continue,
                    Err(err) => return Err(err),
                }
            }
            #[cfg(not(unix))]
            {
                match fs::create_dir(&path) {
                    Ok(()) => return Ok(Self { path }),
                    Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => continue,
                    Err(err) => return Err(err),
                }
            }
        }
        Err(std::io::Error::new(
            std::io::ErrorKind::AlreadyExists,
            "could not allocate scratch directory",
        ))
    }

    fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for ScratchDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

fn write_private(path: &Path, bytes: &[u8]) -> Result<(), FeedError> {
    #[cfg(unix)]
    use std::os::unix::fs::OpenOptionsExt as _;
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    options.mode(0o600);
    let mut file = options
        .open(path)
        .map_err(|err| FeedError::Io(err.to_string()))?;
    file.write_all(bytes)
        .map_err(|err| FeedError::Io(err.to_string()))?;
    file.flush().map_err(|err| FeedError::Io(err.to_string()))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run_openssl(args: &[&str]) {
        let status = Command::new("openssl")
            .args(args)
            .status()
            .expect("openssl must be installed");
        assert!(status.success(), "openssl {args:?} failed");
    }

    fn make_signed_feed(payload: &[u8]) -> (Vec<u8>, String) {
        let dir = ScratchDir::new().unwrap();
        let key = dir.path().join("key.pem");
        let pubkey = dir.path().join("key.pub");
        let data = dir.path().join("payload.json");
        let sig = dir.path().join("payload.sig");
        fs::write(&data, payload).unwrap();
        run_openssl(&[
            "genpkey",
            "-algorithm",
            "RSA",
            "-pkeyopt",
            "rsa_keygen_bits:2048",
            "-out",
            key.to_str().unwrap(),
        ]);
        run_openssl(&[
            "pkey",
            "-in",
            key.to_str().unwrap(),
            "-pubout",
            "-out",
            pubkey.to_str().unwrap(),
        ]);
        run_openssl(&[
            "dgst",
            "-sha256",
            "-sign",
            key.to_str().unwrap(),
            "-out",
            sig.to_str().unwrap(),
            data.to_str().unwrap(),
        ]);
        let signature = fs::read(&sig).unwrap();
        let envelope = serde_json::json!({
            "schema": 1,
            "payload": STANDARD.encode(payload),
            "signature": STANDARD.encode(signature),
        });
        (
            serde_json::to_vec(&envelope).unwrap(),
            fs::read_to_string(&pubkey).unwrap(),
        )
    }

    fn sample_manifest() -> Vec<u8> {
        let manifest = UpdateManifest {
            schema: 1,
            version: "0.2.0".to_owned(),
            notes: "- 修复问题\n- 新增功能".to_owned(),
            targets: vec![UpdateTarget {
                target: "macos-aarch64".to_owned(),
                url: "https://example.com/Olyvo-0.2.0-macos-aarch64.zip".to_owned(),
                sha256: "a".repeat(64),
                size: 1234,
            }],
        };
        serde_json::to_vec(&manifest).unwrap()
    }

    #[test]
    fn verifies_a_freshly_signed_manifest_and_selects_target() {
        let (feed, key) = make_signed_feed(&sample_manifest());
        let manifest = load_signed_feed(&feed, &key).unwrap();
        assert_eq!(manifest.version, "0.2.0");
        match manifest.decide("0.1.0", "macos-aarch64").unwrap() {
            UpdateDecision::Available {
                version, target, ..
            } => {
                assert_eq!(version, Version::new(0, 2, 0));
                assert_eq!(target.target, "macos-aarch64");
            }
            other => panic!("expected Available, got {other:?}"),
        }
        assert!(matches!(
            manifest.decide("0.2.0", "macos-aarch64").unwrap(),
            UpdateDecision::UpToDate { .. }
        ));
        assert_eq!(
            manifest.decide("0.1.0", "macos-x86_64"),
            Err(FeedError::UnsupportedTarget("macos-x86_64".to_owned()))
        );
    }

    #[test]
    fn tampered_payload_or_signature_is_rejected() {
        let (feed, key) = make_signed_feed(&sample_manifest());
        let mut value: serde_json::Value = serde_json::from_slice(&feed).unwrap();
        let original = value["payload"].as_str().unwrap().to_owned();
        let mut decoded = STANDARD.decode(&original).unwrap();
        decoded.extend_from_slice(b" ");
        value["payload"] = serde_json::Value::String(STANDARD.encode(decoded));
        let tampered = serde_json::to_vec(&value).unwrap();
        assert_eq!(
            verify_signed_feed(&tampered, &key),
            Err(FeedError::InvalidSignature)
        );

        let mut value: serde_json::Value = serde_json::from_slice(&feed).unwrap();
        let mut sig = STANDARD
            .decode(value["signature"].as_str().unwrap())
            .unwrap();
        sig[0] ^= 0x01;
        value["signature"] = serde_json::Value::String(STANDARD.encode(sig));
        let tampered = serde_json::to_vec(&value).unwrap();
        assert_eq!(
            verify_signed_feed(&tampered, &key),
            Err(FeedError::InvalidSignature)
        );
    }

    #[test]
    fn manifest_validation_rejects_weak_or_malformed_fields() {
        let base = sample_manifest();
        let mut value: serde_json::Value = serde_json::from_slice(&base).unwrap();
        value["targets"][0]["url"] = serde_json::json!("http://example.com/file.zip");
        assert!(parse_manifest(&serde_json::to_vec(&value).unwrap()).is_err());

        let mut value: serde_json::Value = serde_json::from_slice(&base).unwrap();
        value["targets"][0]["sha256"] = serde_json::json!("xyz");
        assert!(parse_manifest(&serde_json::to_vec(&value).unwrap()).is_err());

        let mut value: serde_json::Value = serde_json::from_slice(&base).unwrap();
        value["targets"][0]["size"] = serde_json::json!(0);
        assert!(parse_manifest(&serde_json::to_vec(&value).unwrap()).is_err());

        let mut value: serde_json::Value = serde_json::from_slice(&base).unwrap();
        let first = value["targets"][0].clone();
        value["targets"].as_array_mut().unwrap().push(first);
        assert!(parse_manifest(&serde_json::to_vec(&value).unwrap()).is_err());

        let mut value: serde_json::Value = serde_json::from_slice(&base).unwrap();
        value["version"] = serde_json::json!("0.2.0-rc1");
        assert!(parse_manifest(&serde_json::to_vec(&value).unwrap()).is_err());
    }

    #[test]
    fn loopback_http_assets_are_allowed_only_for_local_testing() {
        let manifest = UpdateManifest {
            schema: 1,
            version: "0.2.0".to_owned(),
            notes: String::new(),
            targets: vec![UpdateTarget {
                target: "macos-aarch64".to_owned(),
                url: "http://127.0.0.1:8123/Olyvo.zip".to_owned(),
                sha256: "b".repeat(64),
                size: 10,
            }],
        };
        assert!(validate_manifest(&manifest).is_ok());
    }

    #[test]
    fn missing_target_is_un_available_but_same_version_is_up_to_date() {
        let manifest = parse_manifest(&sample_manifest()).unwrap();
        assert_eq!(
            manifest.decide("0.1.0", "windows"),
            Err(FeedError::UnsupportedTarget("windows".to_owned()))
        );
    }

    #[test]
    fn downloaded_archive_must_match_signed_size_and_sha256() {
        let dir = ScratchDir::new().unwrap();
        let archive = dir.path().join("update.zip");
        fs::write(&archive, b"hello").unwrap();
        let mut target = UpdateTarget {
            target: "macos-aarch64".to_owned(),
            url: "https://example.com/update.zip".to_owned(),
            sha256: sha256_hex(b"hello"),
            size: 5,
        };
        assert!(verify_archive(&archive, &target).is_ok());
        target.size = 6;
        assert!(verify_archive(&archive, &target).is_err());
        target.size = 5;
        target.sha256 = sha256_hex(b"other");
        assert!(verify_archive(&archive, &target).is_err());
    }
}
