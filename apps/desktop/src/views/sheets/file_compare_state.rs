//! Pure state and read-only probes behind the side-by-side file compare card
//! (V8-5B).
//!
//! Split out of `file_compare_sheet.rs` so the byte-difference rule, the
//! activation-independent hash state machine and the bounded media read each
//! stay small and testable without a window. Nothing here writes: the head read
//! uses `rclone cat --offset 0 --count <n>` with null stderr and the hash read
//! goes through `infra::fingerprint`, which runs `rclone lsjson --hash --stat`
//! and keeps the adapter's 15-second budget, shared cancellation and null
//! stderr.

use crate::infra::fingerprint::probe_file_fingerprint;
use crate::infra::media_meta::{
    MediaMetadata, parse_media_metadata, supports_header_metadata_probe,
};
use crate::views::format::human_bytes;
use olyvo_domain::{CloudPath, HashComparison, compare_hash_maps};
use olyvo_rclone::{AppOwnedConfigPath, FileFingerprint, RcloneClient, RcloneFailure};
use std::collections::BTreeMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

/// Header slice cap and budget for the on-demand media read.
const HEADER_PROBE_MAX_BYTES: usize = 64 * 1024;
const HEADER_PROBE_TIMEOUT: Duration = Duration::from_secs(10);

/// Difference between the two reported byte counts.
///
/// `None` means "this backend did not report a size". It is not zero, so an
/// unknown count never produces a delta and never compares equal to `0 B`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ByteDiff {
    Equal(u64),
    LeftLarger(u64),
    RightLarger(u64),
    Unknown,
}

pub(crate) fn byte_diff(left: Option<u64>, right: Option<u64>) -> ByteDiff {
    match (left, right) {
        (Some(left), Some(right)) => match left.cmp(&right) {
            std::cmp::Ordering::Equal => ByteDiff::Equal(left),
            std::cmp::Ordering::Greater => ByteDiff::LeftLarger(left - right),
            std::cmp::Ordering::Less => ByteDiff::RightLarger(right - left),
        },
        _ => ByteDiff::Unknown,
    }
}

impl ByteDiff {
    pub(crate) fn label(self) -> String {
        match self {
            Self::Equal(bytes) => format!("大小一致（{}）", human_bytes(bytes)),
            Self::LeftLarger(delta) => format!("左侧大 {}", human_bytes(delta)),
            Self::RightLarger(delta) => format!("右侧大 {}", human_bytes(delta)),
            Self::Unknown => "大小无法比较（至少一侧未报告字节数）".to_owned(),
        }
    }
}

/// One reported size; `None` reads as unknown, never as `0 B`.
pub(crate) fn bytes_label(bytes: Option<u64>) -> String {
    bytes.map_or_else(
        || "大小未知".to_owned(),
        |bytes| human_bytes(bytes).to_string(),
    )
}

/// What one side's on-demand hash read produced, reduced to the outcomes the
/// card distinguishes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum ProbeOutcome {
    Hashes(BTreeMap<String, String>),
    Cancelled,
    TimedOut,
    Failed,
}

impl ProbeOutcome {
    pub(crate) fn of(result: Result<FileFingerprint, RcloneFailure>) -> Self {
        match result {
            Ok(fingerprint) => Self::Hashes(fingerprint.hashes),
            Err(RcloneFailure::Cancelled) => Self::Cancelled,
            Err(RcloneFailure::TimedOut { .. }) => Self::TimedOut,
            Err(_) => Self::Failed,
        }
    }
}

/// Every state the card's hash verdict can be in.
#[derive(Debug, Clone)]
pub(crate) enum HashState {
    Loading { cancel: Arc<AtomicBool> },
    Ready(HashComparison),
    Failed(&'static str),
    Cancelled,
}

impl PartialEq for HashState {
    fn eq(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Loading { .. }, Self::Loading { .. }) => true,
            (Self::Ready(left), Self::Ready(right)) => left == right,
            (Self::Failed(left), Self::Failed(right)) => left == right,
            (Self::Cancelled, Self::Cancelled) => true,
            _ => false,
        }
    }
}

impl Eq for HashState {}

/// Hash-comparison state machine for one card.
///
/// `epoch` invalidates a late completion after the user cancels or starts a
/// second check, so a stale pair of reads can never overwrite the verdict the
/// user is looking at.
#[derive(Debug, Default)]
pub(crate) struct HashCompare {
    state: Option<HashState>,
    epoch: u32,
}

impl HashCompare {
    pub(crate) fn state(&self) -> Option<&HashState> {
        self.state.as_ref()
    }

    /// A probe is in flight and has not been asked to stop yet.
    pub(crate) fn is_running(&self) -> bool {
        matches!(self.state, Some(HashState::Loading { .. }))
    }

    pub(crate) fn cancelling(&self) -> bool {
        matches!(&self.state, Some(HashState::Loading { cancel }) if cancel.load(Ordering::Relaxed))
    }

    /// Starts a new pair of reads and hands back the epoch plus the shared
    /// cancellation token both sides receive.
    pub(crate) fn begin(&mut self) -> (u32, Arc<AtomicBool>) {
        self.epoch = self.epoch.wrapping_add(1);
        let cancel = Arc::new(AtomicBool::new(false));
        self.state = Some(HashState::Loading {
            cancel: Arc::clone(&cancel),
        });
        (self.epoch, cancel)
    }

    /// Asks the running probe to stop; `false` when nothing was running.
    pub(crate) fn request_cancel(&mut self) -> bool {
        let Some(HashState::Loading { cancel }) = &self.state else {
            return false;
        };
        cancel.store(true, Ordering::Relaxed);
        true
    }

    /// Records a path failure without starting a child process.
    pub(crate) fn fail(&mut self, reason: &'static str) {
        self.state = Some(HashState::Failed(reason));
    }

    /// Applies both side outcomes at once. A completion from an older epoch is
    /// dropped, which is what makes "cancel then finish" a real no-op.
    pub(crate) fn finish(&mut self, epoch: u32, left: ProbeOutcome, right: ProbeOutcome) -> bool {
        if epoch != self.epoch {
            return false;
        }
        self.state = Some(match (left, right) {
            (ProbeOutcome::Hashes(left), ProbeOutcome::Hashes(right)) => {
                HashState::Ready(compare_hash_maps(&left, &right))
            }
            (ProbeOutcome::Cancelled, _) | (_, ProbeOutcome::Cancelled) => HashState::Cancelled,
            (ProbeOutcome::TimedOut, _) | (_, ProbeOutcome::TimedOut) => {
                HashState::Failed("核对超时；请稍后重试")
            }
            _ => HashState::Failed("读取失败；请检查网络、授权或后端哈希支持后重试"),
        });
        true
    }

    /// Drops the running probe's token on the floor as cancelled.
    pub(crate) fn cancel_running(&mut self) {
        if let Some(HashState::Loading { cancel }) = &self.state {
            cancel.store(true, Ordering::Relaxed);
        }
    }
}

/// Verdict text plus whether it is a finished result (so the button offers a
/// re-check) — never a bare code.
pub(crate) fn hash_message(state: &HashState) -> (String, bool) {
    match state {
        HashState::Loading { cancel } => (
            if cancel.load(Ordering::Relaxed) {
                "正在取消并等待两侧子进程回收…".to_owned()
            } else {
                "正在并行核对两侧云端哈希（单侧最长 15 秒）…".to_owned()
            },
            false,
        ),
        HashState::Ready(HashComparison::ContentMatches(algorithm)) => {
            (format!("内容一致（仅元数据不同 · {algorithm}）"), true)
        }
        HashState::Ready(HashComparison::ContentDiffers(algorithm)) => {
            (format!("内容已变化（{algorithm} 不一致）"), true)
        }
        HashState::Ready(HashComparison::NoCommonAlgorithm) => {
            ("无法通过哈希比对（两侧没有共同算法）".to_owned(), true)
        }
        HashState::Failed(reason) => (format!("无法通过哈希比对（{reason}）"), true),
        HashState::Cancelled => ("已取消哈希核对；没有修改任何云端文件。".to_owned(), true),
    }
}

/// Per-side media metadata, read once from a bounded head slice when the card
/// opens.
#[derive(Debug)]
pub(crate) enum MediaState {
    /// The extension has no header parser; nothing is read.
    Unsupported,
    Loading,
    Ready(Box<MediaMetadata>),
    Failed,
}

impl MediaState {
    pub(crate) fn label(&self) -> String {
        match self {
            Self::Unsupported => "该类型不读取媒体信息".to_owned(),
            Self::Loading => "正在读取媒体信息…".to_owned(),
            Self::Failed => "未能读取媒体信息（可能不支持或读取失败）".to_owned(),
            Self::Ready(meta) => {
                let lines = media_lines(meta);
                if lines.is_empty() {
                    "未读取到媒体元信息".to_owned()
                } else {
                    lines
                        .iter()
                        .map(|(label, value)| format!("{label}：{value}"))
                        .collect::<Vec<_>>()
                        .join("　")
                }
            }
        }
    }
}

/// Evidence-only metadata lines; a field the header did not prove is absent.
fn media_lines(meta: &MediaMetadata) -> Vec<(&'static str, String)> {
    let mut lines = Vec::new();
    let mut push = |label: &'static str, value: Option<String>| {
        if let Some(value) = value.filter(|value| !value.trim().is_empty()) {
            lines.push((label, value));
        }
    };
    push("分辨率", meta.resolution_label());
    push("相机", meta.camera_label());
    push("拍摄时间", meta.taken_at.clone());
    push("容器", meta.container.clone());
    push("视频编码", meta.video_codec.clone());
    push("音频编码", meta.audio_codec.clone());
    push("音频标题", meta.audio_title.clone());
    push("艺术家", meta.audio_artist.clone());
    push("时长", meta.duration_secs.map(|secs| format!("{secs} 秒")));
    lines
}

/// The one cancellation token both columns' bounded media head reads share.
///
/// `probe_media(0/1)` hands each spawn a clone of [`Self::token`], so a single
/// flip stops both sides; dropping the owner is what closing the card does, and
/// it flips the token too — an in-flight `rclone cat --offset 0 --count <n>` is
/// killed and reaped at once instead of running to its 10-second budget.
#[derive(Debug)]
pub(crate) struct MediaCancel {
    token: Arc<AtomicBool>,
}

impl MediaCancel {
    pub(crate) fn new() -> Self {
        Self {
            token: Arc::new(AtomicBool::new(false)),
        }
    }

    /// The handle one spawn receives; every clone is the same token.
    pub(crate) fn token(&self) -> Arc<AtomicBool> {
        Arc::clone(&self.token)
    }

    /// True once the card has started closing.
    pub(crate) fn is_cancelled(&self) -> bool {
        self.token.load(Ordering::Relaxed)
    }

    pub(crate) fn cancel(&self) {
        self.token.store(true, Ordering::Relaxed);
    }
}

impl Default for MediaCancel {
    fn default() -> Self {
        Self::new()
    }
}

impl Drop for MediaCancel {
    fn drop(&mut self) {
        // Closing the card must never leave a media child process running.
        self.cancel();
    }
}

/// Whether one side's head read may run at all: only extensions with a parser
/// are probed, and a card that is already closing reads nothing, so no child is
/// spawned after the token was cancelled.
pub(crate) fn should_read_media_head(name: &str, cancel: &AtomicBool) -> bool {
    supports_header_metadata_probe(name) && !cancel.load(Ordering::Relaxed)
}

/// Reads at most one header slice of one file. App-owned remotes go through the
/// app-owned config, exactly like the listing path; nothing is written.
pub(crate) fn read_media_head(
    name: &str,
    path: &CloudPath,
    cancel: &AtomicBool,
) -> Option<MediaMetadata> {
    // The check happens before the client is built, so a cancelled token skips
    // the read head rather than starting and immediately killing a child.
    if !should_read_media_head(name, cancel) {
        return None;
    }
    let owned = path
        .is_app_owned()
        .then(olyvo_journal::default_data_dir)
        .flatten()
        .and_then(|dir| AppOwnedConfigPath::new(dir).ok());
    let client = match owned {
        Some(owned) => RcloneClient::new().with_app_config(owned),
        None => RcloneClient::new(),
    };
    let bytes = client
        .read_head_bytes(path, HEADER_PROBE_MAX_BYTES, HEADER_PROBE_TIMEOUT, cancel)
        .ok()?;
    Some(parse_media_metadata(name, &bytes))
}

/// One side's provider checksums, through the desktop's existing wrapper.
pub(crate) fn read_hashes(
    path: &CloudPath,
    cancel: &AtomicBool,
) -> Result<FileFingerprint, RcloneFailure> {
    probe_file_fingerprint(path, cancel)
}

/// Size cell text: the exact reported count next to a human-scale value, so a
/// difference is readable to the byte. Unknown sizes never become `0 B`.
pub(crate) fn format_size_cell(bytes: Option<u64>) -> String {
    match bytes {
        Some(bytes) => format!("{}（{bytes} 字节）", human_bytes(bytes)),
        None => bytes_label(None),
    }
}
