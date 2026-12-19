//! Pure state machine for the first-run / add-cloud wizard.
//!
//! This model never runs a subprocess, reads rclone configuration or touches
//! credentials. It maps a read-only environment probe into four honest
//! states (plus a broken-rclone case), tracks the user's place in the guided
//! steps, and records remote
//! selection as unverified until a caller supplies a successful live listing.
//! Secrets and raw stderr are not representable in any command or event.

/// Minimum rclone version advertised by the adapter.
pub const MINIMUM_VERSION: (u32, u32, u32) = (1, 76, 0);
pub const INSTALL_COMMAND: &str = "brew install rclone";
pub const VERIFY_COMMAND: &str = "rclone version";
pub const INSTALL_URL: &str = "https://rclone.org/install/";
pub const CONFIG_URL: &str = "https://rclone.org/docs/";

/// The four environment states the wizard can explain and act on.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RcloneState {
    Missing,
    /// rclone exists but could not be run or its version could not be read.
    /// Never claim a version comparison in this state.
    Broken {
        version: Option<String>,
    },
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
    /// Maps the adapter's probe plus our local version floor. `Outdated` is
    /// reserved for a successfully parsed version below the floor; an
    /// unparseable version or a failed probe is `Broken`, with no version
    /// comparison claimed.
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
        // A genuinely parsed below-floor version is the only Outdated case,
        // even if a later command also failed. Otherwise a probe failure or
        // unreadable version is Broken, never a false version comparison.
        if parsed.is_some_and(|parsed| parsed < MINIMUM_VERSION) {
            return Self::Outdated { version };
        }
        if command_failed || parsed.is_none() {
            return Self::Broken { version };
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
            Self::Broken { version }
            | Self::Outdated { version }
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

pub(crate) fn parse_version(raw: &str) -> Option<(u32, u32, u32)> {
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
            Self::Authentication => {
                "下一步：点击“添加云端（全部 rclone 后端）”检查或重新配置凭据，然后回来重试。"
            }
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
    listing_generation: u64,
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
            listing_generation: 0,
        }
    }
}

/// Commands are plain values; the app dispatches a `Probe` effect for
/// `Refresh`, copies install/verify command strings and runs a live listing
/// for `SelectRemote`. No command contains a path or a secret. Adding a cloud
/// is a route change owned by the app, not a setup state transition.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SetupCommand {
    Open,
    Refresh,
    CopyInstallCommand,
    CopyVerifyCommand,
    SelectRemote {
        remote: String,
    },
    RetryProbe,
    ProbeSucceeded {
        generation: u64,
    },
    ProbeFailed {
        failure: ProbeFailure,
        generation: u64,
    },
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
        generation: u64,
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
            SetupCommand::SelectRemote { remote } => {
                if !self.rclone.remotes().contains(&remote) {
                    return Vec::new();
                }
                let generation = self.start_listing();
                self.selected_remote = Some(remote.clone());
                vec![SetupEffect::LiveList { remote, generation }]
            }
            SetupCommand::RetryProbe => {
                let Some(remote) = self.selected_remote.clone() else {
                    return Vec::new();
                };
                let generation = self.start_listing();
                vec![SetupEffect::LiveList { remote, generation }]
            }
            SetupCommand::ProbeSucceeded { generation } => {
                if !self.is_current_listing(generation) {
                    return Vec::new();
                }
                // The effect runner calls this only after a live listing.
                self.probe = ProbeOutcome::Listed;
                self.indexing_offered = true;
                Vec::new()
            }
            SetupCommand::ProbeFailed {
                failure,
                generation,
            } => {
                if !self.is_current_listing(generation) {
                    return Vec::new();
                }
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

    fn start_listing(&mut self) -> u64 {
        self.listing_generation = self.listing_generation.wrapping_add(1);
        self.probe = ProbeOutcome::Listing;
        self.indexing_offered = false;
        self.listing_generation
    }

    fn is_current_listing(&self, generation: u64) -> bool {
        self.listing_generation == generation && self.selected_remote.is_some()
    }

    /// Applies a completed environment probe. Superseded request ids are
    /// filtered by the caller before this method runs.
    pub fn apply_probe(&mut self, rclone: RcloneState) -> Vec<SetupEffect> {
        self.probing = false;
        self.rclone = rclone.clone();
        self.step = match rclone {
            RcloneState::Missing | RcloneState::Broken { .. } | RcloneState::Outdated { .. } => {
                SetupStep::Install
            }
            RcloneState::ReadyNoRemotes { .. } => SetupStep::Configure,
            RcloneState::HasRemotes { .. } => SetupStep::Verify,
        };
        // A refreshed environment supersedes any in-flight live listing; only
        // the next explicit selection/retry can produce a connected card.
        self.listing_generation = self.listing_generation.wrapping_add(1);
        if let Some(remote) = &self.selected_remote
            && !rclone.remotes().contains(remote)
        {
            self.selected_remote = None;
            self.probe = ProbeOutcome::Never;
        } else {
            self.probe = ProbeOutcome::Never;
        }
        self.indexing_offered = false;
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

pub const SETUP_ADD_CLOUD_NOTICE: &str =
    "rclone 已就绪，但还没有云盘。在应用内即可配置 rclone 支持的全部后端；写入只发生在你确认之后。";
pub const SETUP_MANUAL_IMPORT_NOTICE: &str =
    "已有终端配置的进阶用户可选：从本机 rclone 导入。这不是默认下一步。";
pub const PROVIDER_HINT: &str = "支持 Google Drive、OneDrive、Dropbox、S3、WebDAV 等 rclone 后端；具体可用范围由本机已安装的 rclone 后端决定。";
pub const PRIVACY_NOTICE: &str =
    "索引默认关闭，只在本机记录文件名；不会读取文件内容、哈希或缩略图。开启后仍只用于本机搜索。";
pub const BROKEN_NOTICE: &str = "本机 rclone 暂时无法正常运行，或无法读取版本信息；这里不会把执行失败当作版本过低。请用“重新检测”重试，或查看官方安装说明。";
pub const SAFETY_NOTICE: &str = "Olyvo 不会读取或显示 rclone 配置与令牌；复制只写入目标位置，同名默认跳过，不覆盖、不删除、不同步。";

#[cfg(test)]
mod tests {
    use super::*;

    fn live_generation(effects: &[SetupEffect]) -> u64 {
        match effects {
            [SetupEffect::LiveList { generation, .. }] => *generation,
            other => panic!("expected one live-list effect, got {other:?}"),
        }
    }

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
    fn probe_failure_and_unparseable_version_are_broken_not_outdated() {
        assert_eq!(
            RcloneState::from_probe(None, vec!["drive".into()], false, true),
            RcloneState::Broken { version: None }
        );
        assert_eq!(
            RcloneState::from_probe(Some("version".into()), vec![], false, false),
            RcloneState::Broken {
                version: Some("version".into())
            }
        );
        // A parsed version below the floor is the only genuine Outdated case.
        assert_eq!(
            RcloneState::from_probe(Some("rclone v1.75.9".into()), vec![], false, true),
            RcloneState::Outdated {
                version: Some("rclone v1.75.9".into())
            }
        );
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
        assert_eq!(state.copied, Some(VERIFY_COMMAND));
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
        let effects = state.apply(SetupCommand::SelectRemote {
            remote: "drive".into(),
        });
        let generation = live_generation(&effects);
        assert_eq!(
            effects,
            vec![SetupEffect::LiveList {
                remote: "drive".into(),
                generation
            }]
        );
        assert!(!state.connected());
        assert_eq!(state.probe, ProbeOutcome::Listing);
        state.apply(SetupCommand::ProbeFailed {
            failure: ProbeFailure::Network,
            generation,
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
        let effects = state.apply(SetupCommand::SelectRemote {
            remote: "drive".into(),
        });
        let generation = live_generation(&effects);
        state.apply(SetupCommand::ProbeSucceeded { generation });
        assert!(state.connected());
    }

    #[test]
    fn a_stale_success_for_another_selection_cannot_connect_the_new_remote() {
        let mut state = SetupState::default();
        state.apply_probe(RcloneState::HasRemotes {
            version: Some("rclone v1.76.0".into()),
            remotes: vec!["drive".into(), "backup".into()],
        });
        let effects_a = state.apply(SetupCommand::SelectRemote {
            remote: "drive".into(),
        });
        let gen_a = live_generation(&effects_a);
        let effects_b = state.apply(SetupCommand::SelectRemote {
            remote: "backup".into(),
        });
        let gen_b = live_generation(&effects_b);
        assert_ne!(gen_a, gen_b);

        // A's late success arrives after B was selected; it must be ignored.
        state.apply(SetupCommand::ProbeSucceeded { generation: gen_a });
        assert_eq!(state.selected_remote.as_deref(), Some("backup"));
        assert_eq!(state.probe, ProbeOutcome::Listing);
        assert!(!state.connected());
        assert!(!state.indexing_cta_visible());

        // B's own success still works.
        state.apply(SetupCommand::ProbeSucceeded { generation: gen_b });
        assert!(state.connected());
    }

    #[test]
    fn repeated_selection_of_the_same_remote_invalidates_the_earlier_listing() {
        let mut state = SetupState::default();
        state.apply_probe(RcloneState::HasRemotes {
            version: None,
            remotes: vec!["drive".into()],
        });
        let first = live_generation(&state.apply(SetupCommand::SelectRemote {
            remote: "drive".into(),
        }));
        let second = live_generation(&state.apply(SetupCommand::SelectRemote {
            remote: "drive".into(),
        }));
        assert_ne!(first, second);
        state.apply(SetupCommand::ProbeSucceeded { generation: first });
        assert!(!state.connected());
        state.apply(SetupCommand::ProbeSucceeded { generation: second });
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
        let generation = live_generation(&state.apply(SetupCommand::SelectRemote {
            remote: "drive".into(),
        }));
        assert!(!state.indexing_cta_visible());
        state.apply(SetupCommand::ProbeSucceeded { generation });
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
            SETUP_ADD_CLOUD_NOTICE,
            SETUP_MANUAL_IMPORT_NOTICE,
            PROVIDER_HINT,
            PRIVACY_NOTICE,
            BROKEN_NOTICE,
            SAFETY_NOTICE,
        ] {
            assert!(!notice.to_lowercase().contains("token"));
            assert!(!notice.to_lowercase().contains("stderr"));
            assert!(!notice.contains("rclone.conf"));
        }
        assert!(SETUP_ADD_CLOUD_NOTICE.contains("应用内"));
        assert!(SETUP_MANUAL_IMPORT_NOTICE.contains("进阶用户可选"));
        assert!(!PROVIDER_HINT.contains("终端"));
        assert!(!ProbeFailure::Authentication.next_step().contains("终端"));
    }
}
