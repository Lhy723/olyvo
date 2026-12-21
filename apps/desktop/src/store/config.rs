use super::SessionStore;
use crate::models::accounts_model::AccountsCommand;
use crate::models::backend_config_model::{CatalogFailure, CatalogView, ConfigCommand};
use crate::session::Command;
use gpui_kit::{AppContext as _, ClipboardItem, Context};
use olyvo_rclone::{RcloneClient, RcloneError};
use std::sync::Arc;

impl SessionStore {
    /// Runs one account effect on a background task. The gateway owns all
    /// OAuth, Keychain and managed-rclone calls; only safe command values come
    /// back to the reducer. The browser gate is still enforced here: no
    /// authorization may start unless a fresh credential-gate pass occurred.
    pub(super) fn run_accounts_effect(
        &mut self,
        effect: crate::models::accounts_model::AccountsEffect,
        cx: &mut Context<Self>,
    ) {
        use crate::models::accounts_model::AccountsEffect;
        match effect {
            AccountsEffect::CheckCredentialStore => {
                let accounts = self.accounts.clone();
                let work = cx.background_spawn(async move { accounts.probe_credentials() });
                cx.spawn(async move |this, cx| {
                    let result = work.await;
                    let _ = this.update(cx, |store, cx| {
                        let command =
                            crate::services::onboarding_service::credential_gate_command(result);
                        let effects = store.apply_command_global(Command::Accounts(command));
                        store.run_effects(effects, cx);
                        store.changed(cx);
                    });
                })
                .detach();
            }
            AccountsEffect::OpenBrowser {
                provider,
                email_hint,
            } => {
                if !self.state().accounts().browser_permitted() {
                    let effects = self.apply_command_global(Command::Accounts(
                        AccountsCommand::CredentialGateFailed(
                            crate::models::accounts_model::OnboardingFailure::CredentialUnavailable,
                        ),
                    ));
                    self.run_effects(effects, cx);
                    self.changed(cx);
                    return;
                }
                let existing = self.state().accounts().reauth_identity.clone();
                let is_reauth = existing.is_some();
                let accounts = self.accounts.clone();
                let work = cx.background_spawn(async move {
                    accounts.authorize(provider, &email_hint, existing)
                });
                cx.spawn(async move |this, cx| {
                    let outcome = work.await;
                    let _ = this.update(cx, |store, cx| {
                        let commands = crate::services::onboarding_service::authorize_commands(
                            outcome, is_reauth,
                        );
                        for command in commands {
                            let effects = store.apply_command_global(Command::Accounts(command));
                            store.run_effects(effects, cx);
                        }
                        store.update_catalog_accounts();
                        store.changed(cx);
                    });
                })
                .detach();
            }
            AccountsEffect::Reauth { remote, account_id } => {
                // Remember which identity the fresh authorization must reuse.
                // No old-credential probe runs here: the new authorization's
                // own live probe is the only state-changing evidence.
                let identity =
                    crate::models::accounts_contract::AccountIdentity::new(account_id, remote);
                for tab in &mut self.tabs {
                    tab.state.set_reauth_identity(identity.clone());
                }
                self.changed(cx);
            }
            AccountsEffect::ProbeLive { remote } => {
                self.probe_live_account(remote, cx);
            }
            AccountsEffect::Disconnect { remote, account_id } => {
                let accounts = self.accounts.clone();
                let disconnect_remote = remote.clone();
                let work = cx.background_spawn(async move {
                    accounts.disconnect(&disconnect_remote, &account_id)
                });
                cx.spawn(async move |this, cx| {
                    let outcome = work.await;
                    let _ = this.update(cx, |store, cx| {
                        let commands =
                            crate::services::onboarding_service::disconnect_commands(outcome);
                        for command in commands {
                            let effects = store.apply_command_global(Command::Accounts(command));
                            store.run_effects(effects, cx);
                        }
                        store.changed(cx);
                    });
                })
                .detach();
            }
        }
    }

    /// Loads the typed backend catalog off the UI thread. `--config=` inside
    /// M44's read-only command ensures the user's config is never touched.
    pub(super) fn run_config_effect(
        &mut self,
        owner: crate::session::TabId,
        effect: crate::models::backend_config_model::ConfigEffect,
        cx: &mut Context<Self>,
    ) {
        use crate::models::backend_config_model::ConfigEffect;
        let ConfigEffect::LoadCatalog { generation } = effect else {
            let ConfigEffect::Sink(effect) = effect else {
                unreachable!();
            };
            self.run_config_sink_effect(owner, effect, cx);
            return;
        };
        let work = cx.background_spawn(async move {
            olyvo_rclone::RcloneClient::new().backend_catalog(
                olyvo_rclone::DEFAULT_TIMEOUT,
                &std::sync::atomic::AtomicBool::new(false),
            )
        });
        cx.spawn(async move |this, cx| {
            let result = work.await;
            let _ = this.update(cx, |store, cx| {
                let command = match result {
                    Ok(catalog) => ConfigCommand::LoadSucceeded {
                        generation,
                        catalog: CatalogView::from_catalog(catalog),
                    },
                    Err(failure) => ConfigCommand::LoadFailed {
                        generation,
                        failure: map_catalog_failure(failure),
                    },
                };
                let effects = store.apply_store_command(Command::ConfigResult { owner, command });
                store.run_effects(effects, cx);
                store.changed(cx);
            });
        })
        .detach();
    }

    /// Runs one app-owned config write/delete/refresh off the UI thread. Only
    /// public values come back to the reducer; no secret, config value or
    /// stderr is retained in session state.
    fn run_config_sink_effect(
        &mut self,
        owner: crate::session::TabId,
        effect: crate::models::backend_config_model::ConfigSinkEffect,
        cx: &mut Context<Self>,
    ) {
        use crate::models::backend_config_model::{ConfigSinkEffect, ConfigSinkFailure};

        if matches!(effect, ConfigSinkEffect::CancelQuickOAuth) {
            if let Some(cancel) = self.quick_oauth_cancel.take() {
                cancel.store(true, std::sync::atomic::Ordering::Relaxed);
            }
            return;
        }

        let dir = olyvo_journal::default_data_dir();
        let Some(directory) = dir else {
            let command = match effect {
                ConfigSinkEffect::AuthorizeQuickOAuth { provider, .. } => {
                    crate::models::backend_config_model::ConfigCommand::QuickOAuthFinished {
                        provider,
                        result: Err(ConfigSinkFailure::PermissionDenied),
                    }
                }
                _ => crate::models::backend_config_model::ConfigCommand::SinkFinished {
                    remote: String::new(),
                    result: Err(ConfigSinkFailure::PermissionDenied),
                },
            };
            let effects = self.apply_store_command(Command::ConfigResult { owner, command });
            self.run_effects(effects, cx);
            return;
        };

        match effect {
            ConfigSinkEffect::Rollback => {
                let work = cx.background_spawn(async move {
                    crate::infra::app_owned_config::ConfigSink::new(
                        directory,
                        olyvo_rclone::RcloneClient::new(),
                    )
                    .rollback()
                    .map_err(ConfigSinkFailure::from)
                });
                cx.spawn(async move |this, cx| {
                    let result = work.await;
                    let _ = this.update(cx, |store, cx| {
                        store.listing_cache = crate::infra::listing_cache::DirListingCache::default();
                        let command = Command::ConfigResult {
                            owner,
                            command: crate::models::backend_config_model::ConfigCommand::SinkFinished {
                                remote: String::new(),
                                result,
                            },
                        };
                        let effects = store.apply_store_command(command);
                        store.run_effects(effects, cx);
                        let owner_idx = store.tab_index_by_id(owner).unwrap_or(store.active_tab);
                        let refresh = store.apply_command_in_tab(
                            owner_idx,
                            crate::session::Command::Config(
                                crate::models::backend_config_model::ConfigCommand::RefreshManagedRemotes,
                            ),
                        );
                        store.run_effects(refresh, cx);
                        store.changed(cx);
                    });
                })
                .detach();
            }
            ConfigSinkEffect::RefreshRemotes => {
                let work = cx.background_spawn(async move {
                    let sink = crate::infra::app_owned_config::ConfigSink::new(
                        directory.clone(),
                        olyvo_rclone::RcloneClient::new(),
                    );
                    let remotes = sink.list_remotes().unwrap_or_default();
                    let rollback = sink.rollback_state();
                    let meta = crate::infra::app_owned_meta::load_remotes_meta(&directory);
                    (remotes, rollback, meta)
                });
                cx.spawn(async move |this, cx| {
                    let (remotes, rollback, meta) = work.await;
                    let _ = this.update(cx, |store, cx| {
                        let (rollback_available, rollback_reason) = rollback_availability(rollback);
                        let _ = store.apply_command_global(Command::AppOwnedMetaLoaded(meta));
                        let owner_idx = store.tab_index_by_id(owner).unwrap_or(store.active_tab);
                        let command = crate::session::Command::Config(
                            crate::models::backend_config_model::ConfigCommand::SinkRemotesLoaded {
                                remotes: remotes.clone(),
                                rollback_available,
                                rollback_reason,
                            },
                        );
                        let effects = store.apply_command_in_tab(owner_idx, command);
                        store.run_effects(effects, cx);
                        let effects = store.apply_command_global(
                            crate::session::Command::AppOwnedRemotesLoaded(remotes),
                        );
                        store.run_effects(effects, cx);
                        store.auto_open_initial_remote(cx);
                        store.update_catalog_accounts();
                        store.changed(cx);
                    });
                })
                .detach();
            }
            ConfigSinkEffect::Write {
                remote,
                backend,
                values,
                secrets,
            } => {
                let work_remote = remote.clone();
                let work = cx.background_spawn(async move {
                    let sink = crate::infra::app_owned_config::ConfigSink::new(
                        directory,
                        olyvo_rclone::RcloneClient::new(),
                    );
                    let mut secret_map = std::collections::BTreeMap::new();
                    for (id, value) in secrets {
                        secret_map.insert(id, value);
                    }
                    sink.write_and_probe(&crate::infra::app_owned_config::WriteRequest {
                        confirmation: crate::models::backend_config_model::ConfigConfirmResult {
                            backend,
                            remote: work_remote,
                            values,
                        },
                        secrets: secret_map,
                    })
                    .map(|_| ())
                    .map_err(ConfigSinkFailure::from)
                });
                cx.spawn(async move |this, cx| {
                    let result = work.await;
                    let _ = this.update(cx, |store, cx| {
                        let succeeded = result.is_ok();
                        let verified_remote = remote.clone();
                        store.invalidate_listing_cache_remote(&verified_remote);
                        let command = Command::ConfigResult {
                            owner,
                            command: crate::models::backend_config_model::ConfigCommand::SinkFinished {
                                remote,
                                result,
                            },
                        };
                        let effects = store.apply_store_command(command);
                        store.run_effects(effects, cx);
                        let owner_idx = store.tab_index_by_id(owner).unwrap_or(store.active_tab);
                        let refresh = store.apply_command_in_tab(
                            owner_idx,
                            crate::session::Command::Config(
                                crate::models::backend_config_model::ConfigCommand::RefreshManagedRemotes,
                            ),
                        );
                        store.run_effects(refresh, cx);
                        if succeeded {
                            let effects = store.apply_command_global(
                                crate::session::Command::AppOwnedVerified(verified_remote),
                            );
                            store.run_effects(effects, cx);
                            store.update_catalog_accounts();
                        } else {
                            let effects = store.apply_command_global(
                                crate::session::Command::AppOwnedProbeFailed(verified_remote),
                            );
                            store.run_effects(effects, cx);
                        }
                        store.changed(cx);
                    });
                })
                .detach();
            }
            ConfigSinkEffect::Delete { remote } => {
                let work_remote = remote.clone();
                let work = cx.background_spawn(async move {
                    crate::infra::app_owned_config::ConfigSink::new(
                        directory,
                        olyvo_rclone::RcloneClient::new(),
                    )
                    .delete_remote(&work_remote)
                    .map(|_| ())
                    .map_err(ConfigSinkFailure::from)
                });
                cx.spawn(async move |this, cx| {
                    let result = work.await;
                    let _ = this.update(cx, |store, cx| {
                        let removed_remote = remote.clone();
                        if result.is_ok() {
                            store.invalidate_listing_cache_remote(&removed_remote);
                        }
                        let command = Command::ConfigResult {
                            owner,
                            command: crate::models::backend_config_model::ConfigCommand::SinkFinished {
                                remote,
                                result,
                            },
                        };
                        let effects = store.apply_store_command(command);
                        store.run_effects(effects, cx);
                        let owner_idx = store.tab_index_by_id(owner).unwrap_or(store.active_tab);
                        let refresh = store.apply_command_in_tab(
                            owner_idx,
                            crate::session::Command::Config(
                                crate::models::backend_config_model::ConfigCommand::RefreshManagedRemotes,
                            ),
                        );
                        store.run_effects(refresh, cx);
                        let effects = store.apply_command_global(
                            crate::session::Command::AppOwnedRemoved(removed_remote),
                        );
                        store.run_effects(effects, cx);
                        store.update_catalog_accounts();
                        store.changed(cx);
                    });
                })
                .detach();
            }
            ConfigSinkEffect::UpdateLabel {
                remote,
                backend,
                label,
            } => {
                let work_remote = remote.clone();
                let work = cx.background_spawn(async move {
                    let meta = crate::infra::app_owned_meta::RemoteMeta { backend, label };
                    crate::infra::app_owned_meta::upsert_remote_meta(
                        &directory,
                        &work_remote,
                        meta,
                    )
                    .map_err(|err| match err.kind() {
                        std::io::ErrorKind::InvalidInput => ConfigSinkFailure::InvalidDraft,
                        std::io::ErrorKind::PermissionDenied => ConfigSinkFailure::PermissionDenied,
                        _ => ConfigSinkFailure::WriteFailed,
                    })?;
                    Ok::<_, ConfigSinkFailure>(crate::infra::app_owned_meta::load_remotes_meta(
                        &directory,
                    ))
                });
                cx.spawn(async move |this, cx| {
                    let result = work.await;
                    let _ = this.update(cx, |store, cx| {
                        let finish_result = match result {
                            Ok(meta) => {
                                let _ =
                                    store.apply_command_global(Command::AppOwnedMetaLoaded(meta));
                                Ok(())
                            }
                            Err(failure) => Err(failure),
                        };
                        let command = Command::ConfigResult {
                            owner,
                            command:
                                crate::models::backend_config_model::ConfigCommand::SinkFinished {
                                    remote,
                                    result: finish_result,
                                },
                        };
                        let effects = store.apply_store_command(command);
                        store.run_effects(effects, cx);
                        store.changed(cx);
                    });
                })
                .detach();
            }
            ConfigSinkEffect::AuthorizeQuickOAuth {
                provider,
                remote,
                scope,
                label,
                client_id,
                client_secret,
                reauth,
            } => {
                if let Some(prev) = self.quick_oauth_cancel.take() {
                    prev.store(true, std::sync::atomic::Ordering::Relaxed);
                }
                let cancel = Arc::new(std::sync::atomic::AtomicBool::new(false));
                self.quick_oauth_cancel = Some(cancel.clone());
                let task_cancel = cancel.clone();
                let backend =
                    crate::models::backend_config_model::oauth_backend_for_provider(provider)
                        .to_owned();
                let scope = scope.or_else(|| {
                    crate::models::backend_config_model::oauth_scope_for_provider(provider)
                        .map(str::to_owned)
                });
                let reauth_target = if reauth { remote.clone() } else { None };
                let work = cx.background_spawn(async move {
                    let sink = crate::infra::app_owned_config::ConfigSink::new(
                        directory,
                        olyvo_rclone::RcloneClient::new(),
                    );
                    let request = crate::infra::app_owned_config::QuickOAuthWriteRequest {
                        backend,
                        remote,
                        scope,
                        label,
                        client_id,
                        client_secret,
                        reauth,
                    };
                    sink.authorize_and_probe_oauth(&request, &task_cancel)
                        .map(|(resolved_remote, _)| resolved_remote)
                        .map_err(ConfigSinkFailure::from)
                });
                cx.spawn(async move |this, cx| {
                    let result = work.await;
                    let _ = this.update(cx, |store, cx| {
                        let is_current = store
                            .quick_oauth_cancel
                            .as_ref()
                            .is_some_and(|current| Arc::ptr_eq(current, &cancel));
                        if !is_current {
                            return;
                        }
                        store.quick_oauth_cancel = None;
                        let verified_remote = result.as_ref().ok().cloned();
                        if let Some(name) = &verified_remote {
                            store.invalidate_listing_cache_remote(name);
                        }
                        let command = Command::ConfigResult {
                            owner,
                            command:
                                crate::models::backend_config_model::ConfigCommand::QuickOAuthFinished {
                                    provider,
                                    result,
                                },
                        };
                        let effects = store.apply_store_command(command);
                        store.run_effects(effects, cx);
                        let owner_idx = store.tab_index_by_id(owner).unwrap_or(store.active_tab);
                        let refresh = store.apply_command_in_tab(
                            owner_idx,
                            crate::session::Command::Config(
                                crate::models::backend_config_model::ConfigCommand::RefreshManagedRemotes,
                            ),
                        );
                        store.run_effects(refresh, cx);
                        if let Some(verified_remote) = verified_remote {
                            let app_remote = format!("app/{verified_remote}");
                            let effects = store.apply_command_global(
                                crate::session::Command::AppOwnedVerified(verified_remote),
                            );
                            store.run_effects(effects, cx);
                            let quota_effects = store.apply_command_global(
                                crate::session::Command::RefreshRemoteQuota(app_remote),
                            );
                            store.run_effects(quota_effects, cx);
                            store.update_catalog_accounts();
                        } else if let Some(target) = reauth_target {
                            let effects = store.apply_command_global(
                                crate::session::Command::AppOwnedProbeFailed(target),
                            );
                            store.run_effects(effects, cx);
                        }
                        store.changed(cx);
                    });
                })
                .detach();
            }
            ConfigSinkEffect::CancelQuickOAuth => {}
        }
    }

    fn probe_live_account(&mut self, remote: String, cx: &mut Context<Self>) {
        let account_id = self
            .state()
            .accounts()
            .accounts
            .iter()
            .find(|account| account.remote == remote)
            .map(|account| account.account_id.clone())
            .unwrap_or_default();
        let started = self.apply_command_global(Command::Accounts(AccountsCommand::ProbeStarted {
            remote: remote.clone(),
        }));
        self.run_effects(started, cx);
        let accounts = self.accounts.clone();
        let work = cx.background_spawn(async move { accounts.probe_live(&remote, &account_id) });
        cx.spawn(async move |this, cx| {
            let outcome = work.await;
            let _ = this.update(cx, |store, cx| {
                let command = crate::services::onboarding_service::probe_command(outcome);
                let effects = store.apply_command_global(Command::Accounts(command));
                store.run_effects(effects, cx);
                store.changed(cx);
            });
        })
        .detach();
    }

    /// Runs the wizard's side effects. Refresh reuses the same read-only
    /// rclone probe as the shell; live listing decides connection state.
    pub(super) fn run_setup_effect(
        &mut self,
        owner: crate::session::TabId,
        effect: crate::models::setup_model::SetupEffect,
        cx: &mut Context<Self>,
    ) {
        use crate::models::setup_model::{ProbeFailure, SetupCommand, SetupEffect};
        match effect {
            SetupEffect::Refresh => {
                // Reuse the shell's canonical probe/effect path; its result
                // updates both `Connection` and the wizard's `RcloneState`.
                self.dispatch(Command::Probe, cx);
            }
            SetupEffect::CopyCommand(command) => {
                cx.write_to_clipboard(ClipboardItem::new_string(command.to_owned()));
            }
            SetupEffect::LiveList { remote, generation } => {
                let path = match olyvo_domain::CloudPath::root(&remote) {
                    Ok(path) => path,
                    Err(_) => {
                        let effects = self.apply_store_command(Command::SetupResult {
                            owner,
                            command: SetupCommand::ProbeFailed {
                                failure: ProbeFailure::Unknown,
                                generation,
                            },
                        });
                        self.run_effects(effects, cx);
                        return;
                    }
                };
                let work =
                    cx.background_spawn(async move { RcloneClient::new().list_directory(&path) });
                cx.spawn(async move |this, cx| {
                    let result = work.await;
                    let _ = this.update(cx, move |store, cx| {
                        let failure = match result {
                            Ok(_) => None,
                            Err(RcloneError::NotFound | RcloneError::Io(_)) => {
                                Some(ProbeFailure::RcloneUnavailable)
                            }
                            Err(RcloneError::CommandFailed(_)) => {
                                // Classify without reading any stderr; the adapter
                                // never exposes provider output here.
                                Some(ProbeFailure::Authentication)
                            }
                            Err(RcloneError::InvalidResponse) => Some(ProbeFailure::Network),
                        };
                        let command = match failure {
                            None => SetupCommand::ProbeSucceeded { generation },
                            Some(failure) => SetupCommand::ProbeFailed {
                                failure,
                                generation,
                            },
                        };
                        let effects =
                            store.apply_store_command(Command::SetupResult { owner, command });
                        store.run_effects(effects, cx);
                        store.changed(cx);
                    });
                })
                .detach();
            }
        }
    }
}

/// Map rollback state to UI availability. Only an actually restorable
/// snapshot enables rollback; an `Unavailable` state yields a fixed,
/// secret-free reason token that the UI can show.
fn rollback_availability(
    state: crate::infra::app_owned_config::RollbackState,
) -> (bool, Option<&'static str>) {
    use crate::infra::app_owned_config::RollbackState;
    match state {
        RollbackState::Available { .. } => (true, None),
        RollbackState::NoBackup => (false, None),
        RollbackState::Unavailable { reason } => (false, Some(reason)),
    }
}

fn map_catalog_failure(failure: olyvo_rclone::RcloneFailure) -> CatalogFailure {
    use olyvo_rclone::RcloneFailure as F;
    match failure {
        F::NotFound => CatalogFailure::RcloneUnavailable,
        F::CommandFailed(_) | F::UnsupportedVersion { .. } | F::ProxyPolicyConflict => {
            CatalogFailure::CommandFailed
        }
        F::Io(_) => CatalogFailure::RcloneUnavailable,
        F::InvalidResponse => CatalogFailure::InvalidResponse,
        F::TimedOut { .. } => CatalogFailure::TimedOut,
        F::Cancelled => CatalogFailure::Cancelled,
        F::OutputTooLarge { .. } => CatalogFailure::OutputTooLarge,
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn rollback_availability_maps_all_three_states() {
        use super::rollback_availability;
        use crate::infra::app_owned_config::RollbackState;

        let available = RollbackState::Available {
            path: std::path::PathBuf::from("/tmp/Olyvo/rclone.conf.olyvo-backup.1"),
        };
        assert_eq!(rollback_availability(available), (true, None));
        assert_eq!(
            rollback_availability(RollbackState::NoBackup),
            (false, None)
        );
        assert_eq!(
            rollback_availability(RollbackState::Unavailable {
                reason: "backup directory unreadable"
            }),
            (false, Some("backup directory unreadable"))
        );
    }
}
