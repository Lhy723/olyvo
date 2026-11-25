//! Seams for the real account gateway.
//!
//! The desktop owns the state machine and never holds a token. These helpers
//! translate gateway results into reducer commands; every call is made on a
//! background task by `SessionStore`.

use crate::{
    models::accounts_contract::{
        AuthorizeOutcome, DisconnectOutcome, GatewayFailure, ProbeOutcome,
    },
    models::accounts_model::{AccountsCommand, OnboardingFailure},
};

/// Result of the credential-store gate that runs before any browser flow.
#[derive(Debug, Clone, PartialEq, Eq)]
#[allow(dead_code)]
pub enum CredentialGate {
    Passed,
    Blocked(OnboardingFailure),
}

/// Applies a credential-gate result to the accounts reducer through the shell
/// command type. The seam is intentionally one-way: no secret is returned.
pub fn credential_gate_command(result: Result<(), GatewayFailure>) -> AccountsCommand {
    match result {
        Ok(()) => AccountsCommand::CredentialGatePassed,
        Err(failure) => AccountsCommand::CredentialGateFailed(failure.onboarding()),
    }
}

/// Translates a completed authorization into reducer commands. A successful
/// authorization is still unverified: the reducer seeds a shell and requests a
/// live probe before any connected badge can appear.
pub fn authorize_commands(outcome: AuthorizeOutcome, reauth: bool) -> Vec<AccountsCommand> {
    match outcome {
        AuthorizeOutcome::Succeeded {
            account_id,
            email,
            remote,
            probe_at_unix,
            ..
        } => vec![
            AccountsCommand::BrowserOpened,
            if reauth {
                AccountsCommand::Reauthorized {
                    account_id,
                    email,
                    remote,
                    probe_at_unix,
                }
            } else {
                AccountsCommand::Succeeded {
                    account_id,
                    email,
                    remote,
                }
            },
        ],
        AuthorizeOutcome::Failed { failure, .. } => {
            vec![AccountsCommand::Failed(failure.onboarding())]
        }
    }
}

pub fn probe_command(outcome: ProbeOutcome) -> AccountsCommand {
    match outcome {
        ProbeOutcome::Connected { remote, at_unix } => {
            AccountsCommand::ProbeSucceeded { remote, at_unix }
        }
        ProbeOutcome::Failed { remote, failure } => {
            AccountsCommand::ProbeFailed { remote, failure }
        }
    }
}

pub fn disconnect_commands(outcome: DisconnectOutcome) -> Vec<AccountsCommand> {
    match outcome {
        DisconnectOutcome::Removed { remote, revoke, .. } => {
            vec![AccountsCommand::Disconnected { remote, revoke }]
        }
        DisconnectOutcome::Failed { remote, failure } => {
            vec![AccountsCommand::ProbeFailed { remote, failure }]
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::models::accounts_contract::ConfigurationFailure;

    #[test]
    fn missing_client_id_maps_to_a_configuration_error_without_a_browser() {
        let commands = authorize_commands(
            AuthorizeOutcome::Failed {
                step: crate::models::accounts_contract::GatewayStep::Browser,
                failure: GatewayFailure::Configuration(ConfigurationFailure::MissingClientId),
            },
            false,
        );
        assert_eq!(
            commands,
            vec![AccountsCommand::Failed(OnboardingFailure::MissingClientId)]
        );
    }

    #[test]
    fn successful_authorization_does_not_claim_a_connection() {
        let commands = authorize_commands(
            AuthorizeOutcome::Succeeded {
                account_id: "acct".to_owned(),
                email: "user@example.com".to_owned(),
                remote: "olyvo_google_acct".to_owned(),
                expires_at_unix: None,
                probe_at_unix: 42,
            },
            false,
        );
        assert!(matches!(commands[1], AccountsCommand::Succeeded { .. }));
    }
}
