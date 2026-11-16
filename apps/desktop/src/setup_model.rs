//! Pure state machine for the first-run / add-cloud wizard.
//!
//! This model never runs a subprocess, reads rclone configuration or touches
//! credentials. It maps a read-only environment probe into four honest
//! states, tracks the user's place in the guided steps, and records remote
//! selection as unverified until a caller supplies a successful live listing.
//! Secrets and raw stderr are not representable in any command or event.

/// Minimum rclone version advertised by the adapter.
pub const MINIMUM_VERSION: (u32, u32, u32) = (1, 76, 0);
pub const INSTALL_COMMAND: &str = "brew install rclone";
pub const VERIFY_COMMAND: &str = "rclone version";
pub const CONFIG_COMMAND: &str = "rclone config";
pub const INSTALL_URL: &str = "https://rclone.org/install/";
pub const CONFIG_URL: &str = "https://rclone.org/docs/";

/// The four environment states the wizard can explain and act on.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RcloneState {
    Missing,
    Outdated {
        version: Option<String>,
    },
    ReadyNoRemotes {
        version: Option<String>,
    },
    HasRemotes {
        version: Option<String>,
        remotes: Vec<String>,
    },
}

impl RcloneState {
    /// Maps the adapter's probe plus our local version floor. A missing or
    /// unparseable version on a ready probe is treated as outdated: the user
    /// gets an actionable upgrade step instead of a silent success.
    pub fn from_probe(
        version: Option<String>,
        remotes: Vec<String>,
        executable_missing: bool,
        command_failed: bool,
    ) -> Self {
        if executable_missing {
            return Self::Missing;
        }
        let parsed = version.as_deref().and_then(parse_version);
        if command_failed || parsed.is_none_or(|parsed| parsed < MINIMUM_VERSION) {
            return Self::Outdated { version };
        }
        if remotes.is_empty() {
            Self::ReadyNoRemotes { version }
        } else {
            Self::HasRemotes { version, remotes }
        }
    }

    pub fn version(&self) -> Option<&str> {
        match self {
            Self::Missing => None,
            Self::Outdated { version }
            | Self::ReadyNoRemotes { version }
            | Self::HasRemotes { version, .. } => version.as_deref(),
        }
    }

    pub fn remotes(&self) -> &[String] {
        match self {
            Self::HasRemotes { remotes, .. } => remotes,
            _ => &[],
        }
    }
}

fn parse_version(raw: &str) -> Option<(u32, u32, u32)> {
    let token = raw.lines().next()?.split_whitespace().find_map(|token| {
        let rest = token.strip_prefix('v')?;
        rest.chars()
            .next()
            .is_some_and(|c| c.is_ascii_digit())
            .then_some(rest)
    })?;
    let core: String = token
        .chars()
        .take_while(|c| c.is_ascii_digit() || *c == '.')
        .collect();
    let mut parts = core.split('.');
    Some((
        parts.next()?.parse().ok()?,
        parts.next()?.parse().ok()?,
        parts.next().map_or(Ok(0), |part| part.parse()).ok()?,
    ))
}

/// Three guided problem paths; `Verify` is only reached after a live probe.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SetupStep {
    Detect,
    Install,
    Configure,
    Verify,
}

impl SetupStep {
    pub fn index(self) -> u8 {
        match self {
            Self::Detect => 0,
            Self::Install => 1,
            Self::Configure => 2,
            Self::Verify => 3,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Detect => "检测环境",
            Self::Install => "安装 rclone",
            Self::Configure => "添加云盘",
            Self::Verify => "验证并浏览",
        }
    }

    pub const ALL: [Self; 4] = [Self::Detect, Self::Install, Self::Configure, Self::Verify];
}

/// Live listing outcome for one selected remote. Only `Listed` may set
/// `connected`, and raw error output is never stored.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ProbeOutcome {
    Never,
    Listing,
    Listed,
    Failed(ProbeFailure),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProbeFailure {
    RcloneUnavailable,
    Authentication,
    Network,
    Unknown,
}

impl ProbeFailure {
    pub fn title(self) -> &'static str {
        match self {
            Self::RcloneUnavailable => "rclone 不可用",
            Self::Authentication => "凭据或授权失效",
            Self::Network => "网络暂时不可用",
            Self::Unknown => "无法读取这个云盘",
        }
    }

    pub fn detail(self) -> &'static str {
        match self {
            Self::RcloneUnavailable => {
                "本机 rclone 没有响应；没有显示任何云端数据，也没有把该云盘标为已连接。"
            }
            Self::Authentication => {
                "rclone 中保存的授权可能已过期；没有自动修改配置，也没有显示任何云端数据。"
            }
            Self::Network => {
                "这次 live listing 没有完成；没有显示任何云端数据，也没有把该云盘标为已连接。"
            }
            Self::Unknown => "live listing 失败；没有显示任何云端数据，也没有把该云盘标为已连接。",
        }
    }

    pub fn next_step(self) -> &'static str {
        match self {
            Self::RcloneUnavailable => "下一步：重新安装或升级 rclone 后重试检测。",
            Self::Authentication => "下一步：在终端运行 rclone config 检查授权，然后回来重试。",
            Self::Network => "下一步：检查网络后重试；重复点击不会修改任何配置。",
            Self::Unknown => "下一步：重试 live listing；仍失败时换一个云盘或重新配置 rclone。",
        }
    }
}

impl ProbeOutcome {
    pub fn failure(&self) -> Option<ProbeFailure> {
        match self {
            Self::Failed(failure) => Some(*failure),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SetupState {
    pub step: SetupStep,
    pub rclone: RcloneState,
    pub probing: bool,
    pub selected_remote: Option<String>,
    pub probe: ProbeOutcome,
    pub copied: Option<&'static str>,
    pub indexing_offered: bool,
}

impl Default for SetupState {
    fn default() -> Self {
        Self {
            step: SetupStep::Detect,
            rclone: RcloneState::Missing,
            probing: false,
            selected_remote: None,
            probe: ProbeOutcome::Never,
            copied: None,
            indexing_offered: false,
        }
    }
}

/// Commands are plain values; the app dispatches a `Probe` effect for
/// `Refresh`, copies the command string for `CopyCommand` and runs a live
/// listing for `SelectRemote`. No command contains a path or a secret.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SetupCommand {
    Open,
    Refresh,
    CopyInstallCommand,
    CopyVerifyCommand,
    CopyConfigCommand,
    SelectRemote { remote: String },
    RetryProbe,
    ProbeSucceeded,
    ProbeFailed { failure: ProbeFailure },
    Finish,
    Back,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SetupEffect {
    /// Re-run the read-only `rclone probe` and map it into `RcloneState`.
    Refresh,
    CopyCommand(&'static str),
    LiveList {
        remote: String,
    },
}

impl SetupState {
    pub fn apply(&mut self, command: SetupCommand) -> Vec<SetupEffect> {
        match command {
            SetupCommand::Open => Vec::new(),
            SetupCommand::Refresh => {
                self.probing = true;
                self.copied = None;
                vec![SetupEffect::Refresh]
            }
            SetupCommand::CopyInstallCommand => {
                self.copied = Some(INSTALL_COMMAND);
                vec![SetupEffect::CopyCommand(INSTALL_COMMAND)]
            }
            SetupCommand::CopyVerifyCommand => {
                self.copied = Some(VERIFY_COMMAND);
                vec![SetupEffect::CopyCommand(VERIFY_COMMAND)]
            }
            SetupCommand::CopyConfigCommand => {
                self.copied = Some(CONFIG_COMMAND);
                vec![SetupEffect::CopyCommand(CONFIG_COMMAND)]
            }
            SetupCommand::SelectRemote { remote } => {
                if !self.rclone.remotes().contains(&remote) {
                    return Vec::new();
                }
                self.selected_remote = Some(remote.clone());
                self.probe = ProbeOutcome::Listing;
                self.indexing_offered = false;
                vec![SetupEffect::LiveList { remote }]
            }
            SetupCommand::RetryProbe => {
                let Some(remote) = self.selected_remote.clone() else {
                    return Vec::new();
                };
                self.probe = ProbeOutcome::Listing;
                self.indexing_offered = false;
                vec![SetupEffect::LiveList { remote }]
            }
            SetupCommand::ProbeSucceeded => {
                // The effect runner calls this only after a live listing.
                self.probe = ProbeOutcome::Listed;
                self.indexing_offered = true;
                Vec::new()
            }
            SetupCommand::ProbeFailed { failure } => {
                self.probe = ProbeOutcome::Failed(failure);
                self.indexing_offered = false;
                Vec::new()
            }
            SetupCommand::Finish => Vec::new(),
            SetupCommand::Back => {
                self.step = match self.step {
                    SetupStep::Detect | SetupStep::Install => SetupStep::Detect,
                    SetupStep::Configure => SetupStep::Install,
                    SetupStep::Verify => SetupStep::Configure,
                };
                Vec::new()
            }
        }
    }

    /// Applies a completed environment probe. Superseded request ids are
    /// filtered by the caller before this method runs.
    pub fn apply_probe(&mut self, rclone: RcloneState) -> Vec<SetupEffect> {
        self.probing = false;
        self.rclone = rclone.clone();
        self.step = match rclone {
            RcloneState::Missing => SetupStep::Install,
            RcloneState::Outdated { .. } => SetupStep::Install,
            RcloneState::ReadyNoRemotes { .. } => SetupStep::Configure,
            RcloneState::HasRemotes { .. } => SetupStep::Verify,
        };
        if let Some(remote) = &self.selected_remote
            && !rclone.remotes().contains(remote)
        {
            self.selected_remote = None;
            self.probe = ProbeOutcome::Never;
            self.indexing_offered = false;
        }
        Vec::new()
    }

    /// True only when a live listing succeeded for the current selection.
    pub fn connected(&self) -> bool {
        self.probe == ProbeOutcome::Listed && self.selected_remote.is_some()
    }

    /// Indexing is an opt-in follow-up; it is never enabled by the wizard.
    pub fn indexing_cta_visible(&self) -> bool {
        self.connected() && self.indexing_offered
    }
}

pub const PROVIDER_HINT: &str = "支持 Google Drive、OneDrive、Dropbox、S3、WebDAV 等 rclone 后端；具体可用范围由你在终端的 rclone 配置决定。";
pub const OAUTH_MOCK_NOTICE: &str = "应用内 OAuth/Keychain 流程当前为 mock，真机受保护 Keychain 写入返回 BLOCKED (-34018)：这里不会打开真实授权页，也不会创建账号。请通过终端 rclone config 添加云盘。";
pub const PRIVACY_NOTICE: &str =
    "索引默认关闭，只在本机记录文件名；不会读取文件内容、哈希或缩略图。开启后仍只用于本机搜索。";
pub const SAFETY_NOTICE: &str = "Olyvo 不会读取或显示 rclone 配置与令牌；复制只写入目标位置，同名默认跳过，不覆盖、不删除、不同步。";

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn four_environment_states_map_from_a_probe() {
        assert_eq!(
            RcloneState::from_probe(None, Vec::new(), true, false),
            RcloneState::Missing
        );
        assert_eq!(
            RcloneState::from_probe(Some("rclone v1.75.9".into()), vec![], false, false),
            RcloneState::Outdated {
                version: Some("rclone v1.75.9".into())
            }
        );
        assert_eq!(
            RcloneState::from_probe(Some("rclone v1.76.0".into()), vec![], false, false),
            RcloneState::ReadyNoRemotes {
                version: Some("rclone v1.76.0".into())
            }
        );
        assert_eq!(
            RcloneState::from_probe(
                Some("rclone v1.76.0".into()),
                vec!["drive".into()],
                false,
                false
            ),
            RcloneState::HasRemotes {
                version: Some("rclone v1.76.0".into()),
                remotes: vec!["drive".into()]
            }
        );
    }

    #[test]
    fn a_failed_or_unparseable_version_is_outdated_not_success() {
        assert!(matches!(
            RcloneState::from_probe(None, vec!["drive".into()], false, true),
            RcloneState::Outdated { .. }
        ));
        assert!(matches!(
            RcloneState::from_probe(Some("version".into()), vec![], false, false),
            RcloneState::Outdated { .. }
        ));
    }

    #[test]
    fn copy_commands_are_explicit_effects() {
        let mut state = SetupState::default();
        assert_eq!(
            state.apply(SetupCommand::CopyInstallCommand),
            vec![SetupEffect::CopyCommand(INSTALL_COMMAND)]
        );
        assert_eq!(state.copied, Some(INSTALL_COMMAND));
        assert_eq!(
            state.apply(SetupCommand::CopyVerifyCommand),
            vec![SetupEffect::CopyCommand(VERIFY_COMMAND)]
        );
        assert_eq!(
            state.apply(SetupCommand::CopyConfigCommand),
            vec![SetupEffect::CopyCommand(CONFIG_COMMAND)]
        );
    }

    #[test]
    fn refresh_is_a_effect_and_state_follows_the_result() {
        let mut state = SetupState::default();
        assert_eq!(
            state.apply(SetupCommand::Refresh),
            vec![SetupEffect::Refresh]
        );
        assert!(state.probing);
        state.apply_probe(RcloneState::ReadyNoRemotes {
            version: Some("rclone v1.76.0".into()),
        });
        assert!(!state.probing);
        assert_eq!(state.step, SetupStep::Configure);
    }

    #[test]
    fn selecting_a_remote_starts_live_listing_and_only_success_connects() {
        let mut state = SetupState::default();
        state.apply_probe(RcloneState::HasRemotes {
            version: Some("rclone v1.76.0".into()),
            remotes: vec!["drive".into(), "backup".into()],
        });
        assert_eq!(
            state.apply(SetupCommand::SelectRemote {
                remote: "drive".into()
            }),
            vec![SetupEffect::LiveList {
                remote: "drive".into()
            }]
        );
        assert!(!state.connected());
        assert_eq!(state.probe, ProbeOutcome::Listing);
        state.apply(SetupCommand::ProbeFailed {
            failure: ProbeFailure::Network,
        });
        assert!(!state.connected());
        assert!(!state.indexing_cta_visible());
        assert_eq!(state.probe, ProbeOutcome::Failed(ProbeFailure::Network));
        assert_eq!(
            state.apply(SetupCommand::SelectRemote {
                remote: "unknown".into()
            }),
            Vec::new()
        );
        state.apply(SetupCommand::ProbeSucceeded);
        assert!(state.connected());
    }

    #[test]
    fn indexing_cta_is_default_off_and_only_after_live_success() {
        let mut state = SetupState::default();
        state.apply_probe(RcloneState::HasRemotes {
            version: None,
            remotes: vec!["drive".into()],
        });
        assert!(!state.indexing_cta_visible());
        state.apply(SetupCommand::SelectRemote {
            remote: "drive".into(),
        });
        assert!(!state.indexing_cta_visible());
        state.apply(SetupCommand::ProbeSucceeded);
        assert!(state.indexing_cta_visible());
        assert!(PRIVACY_NOTICE.contains("默认关闭"));
    }

    #[test]
    fn back_and_finish_navigate_without_changing_environment() {
        let mut state = SetupState::default();
        state.apply_probe(RcloneState::HasRemotes {
            version: None,
            remotes: vec!["drive".into()],
        });
        assert_eq!(state.step, SetupStep::Verify);
        state.apply(SetupCommand::Back);
        assert_eq!(state.step, SetupStep::Configure);
        state.apply(SetupCommand::Finish);
        assert_eq!(state.step, SetupStep::Configure);
    }

    #[test]
    fn notices_never_contain_secret_material_or_raw_output() {
        for notice in [
            INSTALL_COMMAND,
            VERIFY_COMMAND,
            CONFIG_COMMAND,
            PROVIDER_HINT,
            OAUTH_MOCK_NOTICE,
            PRIVACY_NOTICE,
            SAFETY_NOTICE,
        ] {
            assert!(!notice.to_lowercase().contains("token"));
            assert!(!notice.to_lowercase().contains("stderr"));
            assert!(!notice.contains("rclone.conf"));
        }
    }
}
