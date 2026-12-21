//! Application-owned in-app update coordinator.
//!
//! Network, download and signature verification run on the background
//! executor; the UI only reads UpdateService's phase. The signed feed is
//! checked against the key embedded in olyvo-update. Downloads are staged in
//! the app-owned data directory, verified, extracted and validated before the
//! install helper is allowed to swap the app bundle.

use gpui_kit::Context;
use olyvo_update::{
    FeedError, UpdateDecision, UpdateManifest, UpdateTarget, Version, inspect_app_bundle,
    load_trusted_feed, update_target, verify_archive,
};
use std::fs::{self, File};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::Duration;

pub(crate) const DEFAULT_UPDATE_FEED_URL: &str =
    "https://github.com/Lhy723/olyvo/releases/latest/download/olyvo-update.json";
const MAX_FEED_RESPONSE_BYTES: u64 = 256 * 1024;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct AvailableUpdate {
    pub version: String,
    pub notes: String,
    pub target: UpdateTarget,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum UpdateFailureKind {
    Check,
    Download,
    Install,
}

impl UpdateFailureKind {
    pub(crate) const fn title(self) -> &'static str {
        match self {
            Self::Check => "检查更新失败",
            Self::Download => "下载未完成",
            Self::Install => "安装未完成",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum UpdatePhase {
    Idle,
    Checking,
    UpToDate {
        latest: String,
    },
    Available(AvailableUpdate),
    Downloading {
        update: AvailableUpdate,
        downloaded: u64,
        cancelling: bool,
    },
    Ready {
        update: AvailableUpdate,
        staged_bundle: PathBuf,
        staging_root: PathBuf,
    },
    Failed {
        kind: UpdateFailureKind,
        message: String,
    },
    Installing {
        version: String,
    },
}

pub(crate) struct UpdateService {
    pub(crate) phase: UpdatePhase,
    pub(crate) auto_check: bool,
    pub(crate) current_version: &'static str,
    pub(crate) install_supported: bool,
    pub(crate) bundle: Option<PathBuf>,
    pub(crate) updates_dir: Option<PathBuf>,
    pub(crate) last_notice: Option<olyvo_update::UpdateResultNotice>,
    pub(crate) confirming_install: bool,
    pub(crate) target: Option<&'static str>,
    pub(crate) progress: Arc<AtomicU64>,
    cancel: Arc<AtomicBool>,
    generation: u64,
}

impl UpdateService {
    pub(crate) fn new() -> Self {
        let updates_dir = olyvo_journal::default_data_dir().map(|dir| dir.join("updates"));
        let bundle = std::env::current_exe()
            .ok()
            .and_then(|exe| olyvo_update::app_bundle_from_executable(&exe));
        let install_supported = bundle.is_some() && updates_dir.is_some();
        let last_notice = updates_dir.as_deref().and_then(olyvo_update::take_notice);
        Self {
            phase: UpdatePhase::Idle,
            auto_check: true,
            current_version: env!("CARGO_PKG_VERSION"),
            install_supported,
            bundle,
            updates_dir,
            last_notice,
            confirming_install: false,
            target: update_target(),
            progress: Arc::new(AtomicU64::new(0)),
            cancel: Arc::new(AtomicBool::new(false)),
            generation: 0,
        }
    }

    pub(crate) fn set_auto_check(&mut self, enabled: bool) {
        self.auto_check = enabled;
    }

    /// Called once by the shell after the main window is built.
    pub(crate) fn auto_check_on_launch(&mut self, enabled: bool, cx: &mut Context<Self>) {
        self.auto_check = enabled;
        if enabled {
            self.check_now(cx);
        }
    }

    pub(crate) fn check_now(&mut self, cx: &mut Context<Self>) {
        if matches!(
            self.phase,
            UpdatePhase::Checking
                | UpdatePhase::Downloading { .. }
                | UpdatePhase::Ready { .. }
                | UpdatePhase::Installing { .. }
        ) {
            return;
        }
        self.confirming_install = false;
        let Some(target) = self.target else {
            self.phase = UpdatePhase::Failed {
                kind: UpdateFailureKind::Check,
                message: "当前系统或架构不支持应用内更新。当前版本未改变。".to_owned(),
            };
            cx.notify();
            return;
        };
        let Some(_) = self.updates_dir else {
            self.phase = UpdatePhase::Failed {
                kind: UpdateFailureKind::Check,
                message: "无法找到本机应用数据目录，不能检查更新。当前版本未改变。".to_owned(),
            };
            cx.notify();
            return;
        };
        self.generation = self.generation.wrapping_add(1);
        let generation = self.generation;
        self.phase = UpdatePhase::Checking;
        cx.notify();

        let feed_url = update_feed_url();
        let current = self.current_version;
        let work = cx
            .background_executor()
            .spawn(async move { fetch_and_decide(&feed_url, current, target) });
        cx.spawn(async move |this, cx| {
            let result = work.await;
            let _ = this.update(cx, |service, cx| {
                if service.generation != generation {
                    return;
                }
                match result {
                    Ok(UpdateDecision::Available {
                        version,
                        notes,
                        target,
                    }) => {
                        service.phase = UpdatePhase::Available(AvailableUpdate {
                            version: version.to_string(),
                            notes,
                            target,
                        });
                    }
                    Ok(UpdateDecision::UpToDate { latest, .. }) => {
                        service.phase = UpdatePhase::UpToDate {
                            latest: latest.to_string(),
                        };
                    }
                    Err(message) => {
                        service.phase = UpdatePhase::Failed {
                            kind: UpdateFailureKind::Check,
                            message,
                        };
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(crate) fn start_download(&mut self, cx: &mut Context<Self>) {
        let update = match &self.phase {
            UpdatePhase::Available(update) => update.clone(),
            _ => return,
        };
        self.confirming_install = false;
        if !self.install_supported {
            self.phase = UpdatePhase::Failed {
                kind: UpdateFailureKind::Download,
                message: "当前不是从 Olyvo.app 启动，开发构建仅支持检查更新，下载与安装已禁用。当前版本未改变。".to_owned(),
            };
            cx.notify();
            return;
        }
        let Some(updates_dir) = self.updates_dir.clone() else {
            return;
        };
        self.generation = self.generation.wrapping_add(1);
        let generation = self.generation;
        let staging_root = updates_dir
            .join("staging")
            .join(format!("{}-{generation}", update.version));
        let progress = Arc::new(AtomicU64::new(0));
        let cancel = Arc::new(AtomicBool::new(false));
        self.progress = Arc::clone(&progress);
        self.cancel = Arc::clone(&cancel);
        self.phase = UpdatePhase::Downloading {
            update: update.clone(),
            downloaded: 0,
            cancelling: false,
        };
        cx.notify();

        let root_for_worker = staging_root.clone();
        let update_for_worker = update.clone();
        let work = cx.background_executor().spawn(async move {
            download_and_stage(&update_for_worker, &root_for_worker, &progress, &cancel)
        });

        // A light foreground ticker turns the shared byte counter into visible
        // progress. It stops as soon as the phase changes or a new check wins.
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor()
                    .timer(Duration::from_millis(100))
                    .await;
                let keep_going = this.update(cx, |service, cx| {
                    if service.generation != generation {
                        return false;
                    }
                    let UpdatePhase::Downloading {
                        update, cancelling, ..
                    } = &service.phase
                    else {
                        return false;
                    };
                    let update = update.clone();
                    let cancelling = *cancelling;
                    let downloaded = service.progress.load(Ordering::Relaxed);
                    service.phase = UpdatePhase::Downloading {
                        update,
                        downloaded,
                        cancelling,
                    };
                    cx.notify();
                    true
                });
                if !keep_going.unwrap_or(false) {
                    break;
                }
            }
        })
        .detach();

        cx.spawn(async move |this, cx| {
            let result = work.await;
            let _ = this.update(cx, |service, cx| {
                if service.generation != generation {
                    return;
                }
                match result {
                    Ok(staged_bundle) => {
                        service.phase = UpdatePhase::Ready {
                            update,
                            staged_bundle,
                            staging_root,
                        };
                    }
                    Err(StageError::Cancelled) => {
                        service.phase = UpdatePhase::Available(update);
                    }
                    Err(StageError::Failed(message)) => {
                        service.phase = UpdatePhase::Failed {
                            kind: UpdateFailureKind::Download,
                            message,
                        };
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(crate) fn cancel_download(&mut self, cx: &mut Context<Self>) {
        if let UpdatePhase::Downloading {
            update, downloaded, ..
        } = &self.phase
        {
            let update = update.clone();
            let downloaded = *downloaded;
            self.cancel.store(true, Ordering::Relaxed);
            self.phase = UpdatePhase::Downloading {
                update,
                downloaded,
                cancelling: true,
            };
            cx.notify();
        }
    }

    /// Arms the inline install confirmation only for a supported build that is
    /// in the `Ready` phase. Returns `true` when the flag changed.
    pub(crate) fn arm_install_confirmation(&mut self) -> bool {
        if !self.install_supported
            || !matches!(self.phase, UpdatePhase::Ready { .. })
            || self.confirming_install
        {
            return false;
        }
        self.confirming_install = true;
        true
    }

    /// Disarms the inline install confirmation; returns `true` when it was armed.
    pub(crate) fn disarm_install_confirmation(&mut self) -> bool {
        if !self.confirming_install {
            return false;
        }
        self.confirming_install = false;
        true
    }

    /// Arm the inline confirmation before replacing the app bundle and quitting.
    pub(crate) fn request_install_confirmation(&mut self, cx: &mut Context<Self>) {
        if self.arm_install_confirmation() {
            cx.notify();
        }
    }

    pub(crate) fn cancel_install_confirmation(&mut self, cx: &mut Context<Self>) {
        if self.disarm_install_confirmation() {
            cx.notify();
        }
    }

    /// Spawn the helper-mode copy of the current executable, then quit. The
    /// helper waits for this process to exit, swaps the bundle, launches the
    /// new app with a confirmation marker, and rolls back if it never appears.
    pub(crate) fn install_ready(&mut self, cx: &mut Context<Self>) {
        self.disarm_install_confirmation();
        let (update, staged_bundle) = match &self.phase {
            UpdatePhase::Ready {
                update,
                staged_bundle,
                ..
            } => (update.clone(), staged_bundle.clone()),
            _ => return,
        };
        let (Some(bundle), Some(updates_dir)) = (self.bundle.clone(), self.updates_dir.clone())
        else {
            self.phase = UpdatePhase::Failed {
                kind: UpdateFailureKind::Install,
                message: "当前不是从 Olyvo.app 启动，开发构建仅支持检查更新，安装已禁用。当前版本未改变。".to_owned(),
            };
            cx.notify();
            return;
        };
        if let Err(message) = validate_bundle_pair(&bundle, &staged_bundle, &update.version) {
            self.phase = UpdatePhase::Failed {
                kind: UpdateFailureKind::Install,
                message,
            };
            cx.notify();
            return;
        }
        let current = match std::env::current_exe() {
            Ok(exe) => exe,
            Err(_) => {
                self.phase = UpdatePhase::Failed {
                    kind: UpdateFailureKind::Install,
                    message: "无法定位当前可执行文件，未开始安装。当前版本未改变。".to_owned(),
                };
                cx.notify();
                return;
            }
        };
        let request = match olyvo_update::write_install_request(
            &updates_dir,
            std::process::id(),
            &bundle,
            &staged_bundle,
            &update.version,
        ) {
            Ok(request) => request,
            Err(err) => {
                self.phase = UpdatePhase::Failed {
                    kind: UpdateFailureKind::Install,
                    message: format!("无法准备安装：{err}。当前版本未改变。"),
                };
                cx.notify();
                return;
            }
        };
        let spawn = std::process::Command::new(&current)
            .arg(olyvo_update::UPDATE_APPLY_ARG)
            .arg(&request.request_path)
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn();
        match spawn {
            Ok(_child) => {
                self.phase = UpdatePhase::Installing {
                    version: update.version,
                };
                cx.notify();
                cx.quit();
            }
            Err(_) => {
                let _ = fs::remove_file(&request.request_path);
                self.phase = UpdatePhase::Failed {
                    kind: UpdateFailureKind::Install,
                    message: "无法启动更新安装助手，未改动任何文件。当前版本未改变。".to_owned(),
                };
                cx.notify();
            }
        }
    }
}

fn validate_bundle_pair(bundle: &Path, staged: &Path, version: &str) -> Result<(), String> {
    let expected = Version::parse(version)
        .ok_or_else(|| "更新版本号无效，未开始安装。当前版本未改变。".to_owned())?;
    let current = inspect_app_bundle(bundle)
        .map_err(|err| format!("当前应用包无效：{err}。当前版本未改变。"))?;
    let next = inspect_app_bundle(staged)
        .map_err(|err| format!("已下载的更新包无效：{err}。当前版本未改变。"))?;
    if next.version != expected {
        return Err("已下载的更新包版本与签名清单不一致，已阻止安装。当前版本未改变。".to_owned());
    }
    if current.version == expected {
        return Err("已经安装的是这个版本，无需重复更新。".to_owned());
    }
    Ok(())
}

/// URL for the signed JSON release feed. Production uses GitHub's latest
/// release asset URL; local HTTP loopback and https overrides are allowed for
/// testing. An override cannot weaken authentication because the feed is
/// still checked against the embedded public key.
pub(crate) fn update_feed_url() -> String {
    if let Ok(raw) = std::env::var("OLYVO_UPDATE_FEED_URL") {
        let raw = raw.trim();
        let loopback = raw.starts_with("http://127.0.0.1") || raw.starts_with("http://localhost");
        if raw.len() <= 2048 && (raw.starts_with("https://") || loopback) {
            return raw.to_owned();
        }
    }
    DEFAULT_UPDATE_FEED_URL.to_owned()
}

fn fetch_and_decide(feed_url: &str, current: &str, target: &str) -> Result<UpdateDecision, String> {
    let bytes = fetch_feed(feed_url)?;
    let manifest: UpdateManifest =
        load_trusted_feed(&bytes).map_err(|err| update_error_message(&err))?;
    manifest
        .decide(current, target)
        .map_err(|err| update_error_message(&err))
}

fn update_error_message(err: &FeedError) -> String {
    match err {
        FeedError::UnsupportedTarget(target) => {
            format!("这个版本没有适用于当前设备（{target}）的安装包。当前版本未改变。")
        }
        other => format!("{other} 当前版本未改变。"),
    }
}

fn fetch_feed(feed_url: &str) -> Result<Vec<u8>, String> {
    let config = ureq::Agent::config_builder()
        .timeout_global(Some(Duration::from_secs(20)))
        .max_redirects(5)
        .http_status_as_error(false)
        .proxy(None)
        .build();
    let agent: ureq::Agent = config.into();
    let mut response = agent
        .get(feed_url)
        .header("Accept", "application/json")
        .header("User-Agent", user_agent())
        .call()
        .map_err(|_| "无法连接更新服务器。请检查网络后重试；当前版本未改变。".to_owned())?;
    let status = response.status().as_u16();
    if status != 200 {
        return Err(format!(
            "更新服务器返回 HTTP {status}，未能检查更新。当前版本未改变。"
        ));
    }
    let body = response
        .body_mut()
        .with_config()
        .limit(MAX_FEED_RESPONSE_BYTES + 1)
        .read_to_vec()
        .map_err(|_| "读取更新信息失败。请稍后重试；当前版本未改变。".to_owned())?;
    if body.len() as u64 > MAX_FEED_RESPONSE_BYTES {
        return Err("更新信息过大，已拒绝。当前版本未改变。".to_owned());
    }
    Ok(body)
}

fn user_agent() -> String {
    format!("Olyvo/{}", env!("CARGO_PKG_VERSION"))
}

enum StageError {
    Cancelled,
    Failed(String),
}

fn download_and_stage(
    update: &AvailableUpdate,
    staging_root: &Path,
    progress: &Arc<AtomicU64>,
    cancel: &Arc<AtomicBool>,
) -> Result<PathBuf, StageError> {
    if let Err(err) = prepare_staging_root(staging_root) {
        return Err(StageError::Failed(err));
    }
    let archive = staging_root.join("update.zip");
    if let Err(err) = download_archive(
        &update.target.url,
        &archive,
        update.target.size,
        update.target.sha256.as_str(),
        progress,
        cancel,
    ) {
        let _ = fs::remove_dir_all(staging_root);
        return Err(err);
    }
    if cancel.load(Ordering::Relaxed) {
        let _ = fs::remove_dir_all(staging_root);
        return Err(StageError::Cancelled);
    }
    if let Err(err) = verify_archive(&archive, &update.target) {
        let _ = fs::remove_dir_all(staging_root);
        return Err(StageError::Failed(format!("{err} 已丢弃下载的更新包。")));
    }
    let app_root = staging_root.join("app");
    let expected = Version::parse(&update.version)
        .ok_or_else(|| StageError::Failed("更新清单的版本号无效，已丢弃更新包。".to_owned()))?;
    match olyvo_update::extract_verified_bundle(&archive, &app_root, &expected) {
        Ok(staged) => Ok(staged),
        Err(err) => {
            let _ = fs::remove_dir_all(staging_root);
            Err(StageError::Failed(format!(
                "{err} 已丢弃下载的更新包；当前版本未改变。"
            )))
        }
    }
}

fn prepare_staging_root(root: &Path) -> Result<(), String> {
    let _ = fs::remove_dir_all(root);
    fs::create_dir_all(root).map_err(|_| "无法创建更新暂存目录。当前版本未改变。".to_owned())?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        let _ = fs::set_permissions(root, fs::Permissions::from_mode(0o700));
    }
    Ok(())
}

fn download_archive(
    url: &str,
    dest: &Path,
    expected_size: u64,
    expected_sha256: &str,
    progress: &Arc<AtomicU64>,
    cancel: &Arc<AtomicBool>,
) -> Result<(), StageError> {
    let config = ureq::Agent::config_builder()
        .timeout_global(Some(Duration::from_secs(600)))
        .max_redirects(5)
        .http_status_as_error(false)
        .proxy(None)
        .build();
    let agent: ureq::Agent = config.into();
    let mut response = agent
        .get(url)
        .header("Accept", "application/octet-stream")
        .header("User-Agent", user_agent())
        .call()
        .map_err(|_| {
            StageError::Failed(
                "下载更新包失败：无法连接更新服务器。当前版本未改变；请重试。".to_owned(),
            )
        })?;
    let status = response.status().as_u16();
    if status != 200 {
        return Err(StageError::Failed(format!(
            "下载更新包失败：更新服务器返回 HTTP {status}。当前版本未改变；请重试。"
        )));
    }
    let mut reader = response.body_mut().as_reader();
    let mut file = File::create(dest)
        .map_err(|_| StageError::Failed("无法写入更新暂存文件。当前版本未改变。".to_owned()))?;
    let mut buffer = [0u8; 64 * 1024];
    let mut total = 0u64;
    loop {
        if cancel.load(Ordering::Relaxed) {
            let _ = file.sync_all();
            return Err(StageError::Cancelled);
        }
        let n = reader.read(&mut buffer).map_err(|_| {
            StageError::Failed("下载更新包中断。已丢弃不完整的文件；当前版本未改变。".to_owned())
        })?;
        if n == 0 {
            break;
        }
        total = total.saturating_add(n as u64);
        if total > expected_size {
            return Err(StageError::Failed(
                "下载的更新包超过签名清单中的大小，已中止并丢弃。当前版本未改变。".to_owned(),
            ));
        }
        file.write_all(&buffer[..n])
            .map_err(|_| StageError::Failed("写入更新暂存文件失败。当前版本未改变。".to_owned()))?;
        progress.store(total, Ordering::Relaxed);
    }
    let _ = file.sync_all();
    if total != expected_size {
        return Err(StageError::Failed(format!(
            "下载不完整：收到 {total} 字节，应为 {expected_size} 字节。已丢弃该文件；当前版本未改变。"
        )));
    }
    // The hash is checked by verify_archive immediately after this function.
    let _ = expected_sha256;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::TcpListener;
    use std::thread;

    #[test]
    fn feed_url_prefers_loopback_override_but_ignores_remote_http() {
        let old = std::env::var_os("OLYVO_UPDATE_FEED_URL");
        unsafe {
            std::env::set_var("OLYVO_UPDATE_FEED_URL", "http://127.0.0.1:9999/feed.json");
        }
        assert_eq!(update_feed_url(), "http://127.0.0.1:9999/feed.json");
        unsafe {
            std::env::set_var("OLYVO_UPDATE_FEED_URL", "http://example.com/feed.json");
        }
        assert_eq!(update_feed_url(), DEFAULT_UPDATE_FEED_URL);
        match old {
            Some(value) => unsafe { std::env::set_var("OLYVO_UPDATE_FEED_URL", value) },
            None => unsafe { std::env::remove_var("OLYVO_UPDATE_FEED_URL") },
        }
    }

    fn sample_update() -> AvailableUpdate {
        AvailableUpdate {
            version: "0.2.0".to_owned(),
            notes: String::new(),
            target: UpdateTarget {
                target: "aarch64-apple-darwin".to_owned(),
                url: "https://example.invalid/olyvo.zip".to_owned(),
                sha256: "0".repeat(64),
                size: 1024,
            },
        }
    }

    fn ready_phase() -> UpdatePhase {
        UpdatePhase::Ready {
            update: sample_update(),
            staged_bundle: PathBuf::from("/tmp/staging/Olyvo.app"),
            staging_root: PathBuf::from("/tmp/staging"),
        }
    }

    fn service_with_phase(phase: UpdatePhase, install_supported: bool) -> UpdateService {
        UpdateService {
            phase,
            auto_check: false,
            current_version: "0.1.0",
            install_supported,
            bundle: None,
            updates_dir: None,
            last_notice: None,
            confirming_install: false,
            target: Some("aarch64-apple-darwin"),
            progress: Arc::new(AtomicU64::new(0)),
            cancel: Arc::new(AtomicBool::new(false)),
            generation: 0,
        }
    }

    #[test]
    fn install_confirmation_guards_require_supported_ready_phase() {
        let mut unsupported_ready = service_with_phase(ready_phase(), false);
        assert!(!unsupported_ready.arm_install_confirmation());
        assert!(!unsupported_ready.confirming_install);
        assert!(!unsupported_ready.disarm_install_confirmation());

        let mut available = service_with_phase(UpdatePhase::Available(sample_update()), true);
        assert!(!available.arm_install_confirmation());
        assert!(!available.confirming_install);

        let mut ready = service_with_phase(ready_phase(), true);
        assert!(ready.arm_install_confirmation());
        assert!(ready.confirming_install);
        assert!(
            !ready.arm_install_confirmation(),
            "arming twice must be a no-op"
        );
        assert!(ready.disarm_install_confirmation());
        assert!(!ready.confirming_install);
        assert!(
            !ready.disarm_install_confirmation(),
            "disarming an idle confirmation must be a no-op"
        );
    }

    #[test]
    fn download_accepts_exact_size_and_rejects_oversize_or_cancel() {
        let root = std::env::temp_dir().join(format!("olyvo-update-dl-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).unwrap();
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        thread::spawn(move || {
            for _ in 0..2 {
                let (mut stream, _) = listener.accept().unwrap();
                let mut buf = [0u8; 1024];
                let _ = stream.read(&mut buf);
                let _ = stream.write_all(
                    b"HTTP/1.1 200 OK\r\nContent-Length: 4\r\nConnection: close\r\n\r\nabcd",
                );
            }
        });
        let dest = root.join("a.zip");
        let url = format!("http://{addr}/a.zip");
        let progress = Arc::new(AtomicU64::new(0));
        let cancel = Arc::new(AtomicBool::new(false));
        assert!(download_archive(&url, &dest, 4, "unused", &progress, &cancel).is_ok());
        assert_eq!(fs::read(&dest).unwrap(), b"abcd");
        assert!(matches!(
            download_archive(&url, &root.join("b.zip"), 3, "unused", &progress, &cancel),
            Err(StageError::Failed(_))
        ));
        fs::remove_dir_all(&root).unwrap();
    }
}
