//! Seams for the O5 onboarding service.
//!
//! The desktop crate may not link `olyvo-oauth` or `olyvo-credentials` in this
//! mission (no manifest change was approved). These traits name the exact
//! boundaries a later mission will implement with those crates. The default
//! gateway is an explicitly labelled mock: it never opens a browser, never
//! writes a Keychain item and never manufactures a connected account.

use crate::accounts_model::{AccountProvider, OnboardingFailure};

/// Result of the credential-store gate that must run before any browser flow.
#[derive(Debug, Clone, PartialEq, Eq)]
#[allow(dead_code)]
pub enum CredentialGate {
    Passed,
    Blocked(OnboardingFailure),
}

/// Credential-store seam. A real implementation maps `probe_write()` here;
/// `errSecMissingEntitlement (-34018)` maps to
/// `OnboardingFailure::CredentialBlocked { status: Some(-34018) }`.
pub trait CredentialGateProbe: Send + Sync {
    fn probe_write(&self) -> CredentialGate;
}

/// Browser seam. A real implementation opens the system browser with the URL
/// built by `olyvo-oauth`; this mission's gateway never opens anything.
#[allow(dead_code)]
pub trait BrowserGateway: Send + Sync {
    fn open_authorization(
        &self,
        provider: AccountProvider,
        email_hint: &str,
    ) -> Result<(), OnboardingFailure>;
}

/// Offline fake used by the desktop shell until the approved wiring mission.
/// It is deliberately blocked: the signed-build entitlement is unavailable on
/// this Mac (`-34018`), so onboarding must show an actionable error instead of
/// opening a browser that cannot complete.
#[derive(Debug, Default, Clone, Copy)]
pub struct MockBlockedCredentialGate;

impl CredentialGateProbe for MockBlockedCredentialGate {
    fn probe_write(&self) -> CredentialGate {
        CredentialGate::Blocked(OnboardingFailure::CredentialBlocked {
            status: Some(-34018),
        })
    }
}

/// A browser gateway that reports unavailability rather than pretending a
/// browser was opened.
#[derive(Debug, Default, Clone, Copy)]
#[allow(dead_code)]
pub struct NoBrowserGateway;

impl BrowserGateway for NoBrowserGateway {
    fn open_authorization(
        &self,
        _provider: AccountProvider,
        _email_hint: &str,
    ) -> Result<(), OnboardingFailure> {
        Err(OnboardingFailure::BrowserUnavailable)
    }
}

/// A mock that is only safe in tests: it reports a successful probe so the
/// state machine can be exercised without a credential store. It creates no
/// file, Keychain item or account.
#[derive(Debug, Default, Clone, Copy)]
#[allow(dead_code)]
pub struct MockPassingCredentialGate;

impl CredentialGateProbe for MockPassingCredentialGate {
    fn probe_write(&self) -> CredentialGate {
        CredentialGate::Passed
    }
}

/// Applies a credential-gate result to the accounts reducer through the shell
/// command type. The seam is intentionally one-way: no secret is returned.
pub fn credential_gate_command(result: CredentialGate) -> crate::accounts_model::AccountsCommand {
    match result {
        CredentialGate::Passed => crate::accounts_model::AccountsCommand::CredentialGatePassed,
        CredentialGate::Blocked(failure) => {
            crate::accounts_model::AccountsCommand::CredentialGateFailed(failure)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mock_gate_reports_the_real_blocked_status_without_touching_storage() {
        let gate = MockBlockedCredentialGate;
        assert_eq!(
            gate.probe_write(),
            CredentialGate::Blocked(OnboardingFailure::CredentialBlocked {
                status: Some(-34018)
            })
        );
    }

    #[test]
    fn no_browser_gateway_never_claims_success() {
        let gateway = NoBrowserGateway;
        assert_eq!(
            gateway.open_authorization(AccountProvider::Google, "user@example.com"),
            Err(OnboardingFailure::BrowserUnavailable)
        );
    }
}
