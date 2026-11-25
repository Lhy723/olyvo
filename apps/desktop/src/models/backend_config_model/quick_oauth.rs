//! Quick OAuth onboarding/reauth state (`QuickOAuthState`).
//!
//! `ConfigPageState::apply` (in `universal.rs`) drives these fields; this
//! module owns the phase machine itself and the remote/scope target a run is
//! started against.

use super::*;

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum QuickOAuthPhase {
    #[default]
    Idle,
    Authorizing {
        provider: AccountProvider,
        remote: Option<String>,
        reauth: bool,
    },
    Connected {
        provider: AccountProvider,
        remote: String,
    },
    Failed {
        provider: AccountProvider,
        failure: ConfigSinkFailure,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QuickOAuthState {
    pub provider: AccountProvider,
    pub google_scope: GoogleDriveScope,
    pub reauth_remote: Option<String>,
    pub phase: QuickOAuthPhase,
}

impl Default for QuickOAuthState {
    fn default() -> Self {
        Self {
            provider: AccountProvider::Google,
            google_scope: GoogleDriveScope::default(),
            reauth_remote: None,
            phase: QuickOAuthPhase::Idle,
        }
    }
}

impl QuickOAuthState {
    pub fn is_authorizing(&self) -> bool {
        matches!(self.phase, QuickOAuthPhase::Authorizing { .. })
    }
}
