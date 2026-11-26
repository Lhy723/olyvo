use super::AccountProvider;
use olyvo_rclone::{
    ManagedAccount, ManagedError, ManagedProvider, ManagedRclone, RcloneClient, StorageAboutOutcome,
};
use std::time::{Duration, SystemTime};

fn managed_provider(provider: AccountProvider) -> ManagedProvider {
    match provider {
        AccountProvider::Google => ManagedProvider::Google,
        AccountProvider::OneDrive => ManagedProvider::OneDrive,
        AccountProvider::Dropbox => ManagedProvider::Dropbox,
    }
}

/// Seam for a live managed probe. Only a success may produce a connected card.
pub trait ManagedProbe: Send + Sync {
    fn probe(
        &self,
        remote: &str,
        provider: AccountProvider,
        account_id: &str,
        access_token: &str,
        expires_at: SystemTime,
        client_id: &str,
    ) -> Result<(), ManagedError>;

    fn probe_quota(
        &self,
        remote: &str,
        provider: AccountProvider,
        account_id: &str,
        access_token: &str,
        expires_at: SystemTime,
        client_id: &str,
    ) -> Result<StorageAboutOutcome, ManagedError> {
        let _ = (
            remote,
            provider,
            account_id,
            access_token,
            expires_at,
            client_id,
        );
        Ok(StorageAboutOutcome::Unsupported)
    }
}

pub struct RealManagedProbe;

impl ManagedProbe for RealManagedProbe {
    fn probe(
        &self,
        remote: &str,
        provider: AccountProvider,
        account_id: &str,
        access_token: &str,
        expires_at: SystemTime,
        client_id: &str,
    ) -> Result<(), ManagedError> {
        let account = ManagedAccount::new(managed_provider(provider), account_id, client_id)?
            .with_access_token(access_token, expires_at)?;
        let managed = ManagedRclone::prepare(RcloneClient::new(), vec![account])?;
        managed.probe(
            remote,
            Duration::from_secs(30),
            &std::sync::atomic::AtomicBool::new(false),
        )?;
        Ok(())
    }

    fn probe_quota(
        &self,
        remote: &str,
        provider: AccountProvider,
        account_id: &str,
        access_token: &str,
        expires_at: SystemTime,
        client_id: &str,
    ) -> Result<StorageAboutOutcome, ManagedError> {
        let account = ManagedAccount::new(managed_provider(provider), account_id, client_id)?
            .with_access_token(access_token, expires_at)?;
        let managed = ManagedRclone::prepare(RcloneClient::new(), vec![account])?;
        managed.probe_storage_about(
            remote,
            Duration::from_secs(5),
            &std::sync::atomic::AtomicBool::new(false),
        )
    }
}
