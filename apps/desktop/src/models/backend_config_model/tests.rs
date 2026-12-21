//! `backend_config_model` regression tests.
//!
//! Both former inline modules — the catalog/draft/command suite and the
//! sink/rollback suite — live here as one module; assertions are untouched.

use super::*;
use olyvo_rclone::{BackendOption, BackendOptionType, BackendOverview};

fn option(
    key: &str,
    provider: Option<&str>,
    required: bool,
    secret: bool,
    advanced: bool,
) -> BackendOption {
    BackendOption {
        key: key.to_owned(),
        provider: provider.map(str::to_owned),
        kind: BackendOptionType::String,
        required,
        is_password: secret,
        sensitive: false,
        advanced,
        hide: 0,
        default: if secret {
            None
        } else {
            Some("default".to_owned())
        },
        examples: if secret {
            Vec::new()
        } else {
            vec![olyvo_rclone::BackendOptionExample {
                value: "example".to_owned(),
                help: None,
            }]
        },
        help: None,
    }
}

fn backend(name: &str, options: Vec<BackendOption>) -> BackendSpec {
    BackendSpec {
        name: name.to_owned(),
        description: format!("{name} description"),
        prefix: name.to_owned(),
        aliases: Vec::new(),
        hidden: false,
        overview: None,
        options,
    }
}

fn catalog(specs: Vec<BackendSpec>) -> CatalogView {
    CatalogView::from_specs(specs)
}

fn overview(tier: Option<&str>, virtual_backend: Option<bool>) -> BackendOverview {
    BackendOverview {
        backend: None,
        name: None,
        tier: tier.map(str::to_owned),
        maintainers: None,
        features_score: None,
        integration_tests: None,
        data_integrity: None,
        performance: None,
        adoption: None,
        docs: None,
        security: None,
        virtual_backend,
        remote: None,
        features: Vec::new(),
        hashes: Vec::new(),
        precision: None,
    }
}

#[test]
fn search_matches_name_description_prefix_and_aliases() {
    let mut webdav = backend("webdav", Vec::new());
    webdav.description = "Remote WebDAV service".to_owned();
    webdav.prefix = "wd".to_owned();
    webdav.aliases = vec!["dav-legacy".to_owned()];
    let catalog = catalog(vec![webdav]);
    for query in ["WEB", "service", "WD", "legacy"] {
        assert_eq!(group_backends(&catalog, query).len(), 1, "{query}");
    }
    assert!(group_backends(&catalog, "missing").is_empty());
}

#[test]
fn common_backends_lead_and_groups_are_stable() {
    let local = backend("local", Vec::new());
    let mut drive = backend("drive", Vec::new());
    drive.overview = Some(overview(Some("Tier 1"), None));
    let mut union = backend("union", Vec::new());
    union.overview = Some(overview(None, Some(true)));
    let rows = group_backends(&catalog(vec![drive, union, local]), "");
    assert_eq!(rows[0].name, "local");
    assert_eq!(rows[0].group, BackendGroup::Common);
    assert!(rows.iter().any(|row| row.group == BackendGroup::Virtual));
    assert!(
        rows.iter()
            .any(|row| matches!(row.group, BackendGroup::Tier(_)))
    );
}

#[test]
fn catalog_load_uses_a_generation_guard() {
    let mut state = BackendCatalogState::default();
    let first = state.begin_load();
    let second = state.begin_load();
    assert_ne!(first, second);
    let fresh = catalog(vec![backend("local", Vec::new())]);
    assert!(!state.apply_loaded(first, fresh.clone()));
    assert_eq!(state.status(), ConfigStatus::Loading);
    assert!(state.apply_loaded(second, fresh));
    assert_eq!(state.status(), ConfigStatus::Ready);
    assert_eq!(state.rows().len(), 1);

    let third = state.begin_load();
    assert!(!state.apply_failed(second, CatalogFailure::CommandFailed));
    assert!(state.apply_failed(third, CatalogFailure::TimedOut));
    assert_eq!(state.failure(), Some(CatalogFailure::TimedOut));
}

#[test]
fn secret_fields_are_masked_and_never_prefilled() {
    let secret = option("pass", None, true, true, false);
    let field = FormField::from_option(&secret, false).unwrap();
    assert!(field.secret);
    assert!(field.placeholder.is_none());
    assert!(field.example.is_none());
    let advanced = option("chunk", None, false, false, true);
    assert!(FormField::from_option(&advanced, false).is_none());
    assert!(FormField::from_option(&advanced, true).is_some());
    let regular = option("url", None, true, false, false);
    let field = FormField::from_option(&regular, false).unwrap();
    assert_eq!(field.placeholder.as_deref(), Some("default"));
}

#[test]
fn provider_same_key_fields_keep_distinct_identities() {
    let first = option("password", Some("koofr"), false, true, false);
    let second = option("password", Some("koofrnet"), false, true, false);
    assert_ne!(OptionId::new(&first), OptionId::new(&second));
    assert_eq!(OptionId::new(&first).config_key(), "koofr_password");
    assert_eq!(OptionId::new(&second).config_key(), "koofrnet_password");
}

#[test]
fn required_validation_and_remote_name_validation() {
    let catalog = catalog(vec![backend(
        "webdav",
        vec![
            option("url", None, true, false, false),
            option("pass", None, true, true, false),
        ],
    )]);
    let mut draft = ConfigDraft::new("webdav");
    draft.remote = "WebDAV".to_owned();
    assert!(!valid_remote_name(&draft.remote));
    assert_eq!(draft.missing_required(&catalog).len(), 2);
    draft.remote = "web_dav1".to_owned();
    let url = OptionId::new(&catalog.get("webdav").unwrap().options[0]);
    let pass = OptionId::new(&catalog.get("webdav").unwrap().options[1]);
    draft.set_value(url, "https://x".to_owned());
    draft.mark_secret_set(pass);
    assert!(draft.can_confirm(&catalog));
    for invalid in ["", "Upper", "has-dash", "has.dot", "中文"] {
        assert!(!valid_remote_name(invalid), "{invalid}");
    }
    assert!(valid_remote_name("a_b9"));
}

#[test]
fn template_prefill_only_uses_real_option_keys_and_non_secret_fields() {
    let catalog = catalog(vec![backend(
        "webdav",
        vec![
            option("url", None, true, false, false),
            option("pass", None, true, true, false),
        ],
    )]);
    let (values, skipped) = template_prefill(
        &catalog,
        "webdav",
        &[
            ("url", "https://example.invalid"),
            ("pass", "SENTINEL"),
            ("bogus", "x"),
        ],
    )
    .unwrap();
    assert_eq!(values.len(), 1);
    assert_eq!(skipped.len(), 2);
    assert!(values.values().all(|value| !value.contains("SENTINEL")));
    assert_eq!(
        template_prefill(&catalog, "missing", &[]),
        Err(TemplateError::UnknownBackend)
    );
}

#[test]
fn confirmation_masks_secrets_and_full_command_is_opt_in() {
    let catalog = catalog(vec![backend(
        "webdav",
        vec![
            option("url", None, true, false, false),
            option("pass", None, true, true, false),
        ],
    )]);
    let mut state = ConfigPageState::default();
    let generation = state.catalog.begin_load();
    state.apply(ConfigCommand::LoadSucceeded {
        generation,
        catalog: catalog.clone(),
    });
    let url = OptionId::new(&catalog.get("webdav").unwrap().options[0]);
    let pass = OptionId::new(&catalog.get("webdav").unwrap().options[1]);
    state.apply(ConfigCommand::SelectBackend("webdav".to_owned()));
    state.apply(ConfigCommand::SetRemote("my_drive".to_owned()));
    state.apply(ConfigCommand::SetValue {
        id: url,
        value: "https://example.invalid".to_owned(),
    });
    state.apply(ConfigCommand::SetSecret {
        id: pass.clone(),
        set: true,
    });
    state.apply(ConfigCommand::BeginReview);
    assert!(state.confirm);
    assert!(!state.command_exposed);
    let values = state.draft.as_ref().unwrap().confirmation_values();
    assert!(
        values
            .iter()
            .any(|value| value.id == pass && value.display == "已设置")
    );
    state.apply(ConfigCommand::Confirm);
    let confirmed = state.confirmed.clone().unwrap();
    assert!(format!("{confirmed:?}").contains("已设置"));

    let draft = state.draft.clone().unwrap();
    let mut secrets = BTreeMap::new();
    secrets.insert(pass, "SENTINEL".to_owned());
    let command = draft.full_command(&secrets).unwrap();
    assert!(command.contains("SENTINEL"));
    assert!(!format!("{draft:?}").contains("SENTINEL"));
    assert!(draft.full_command(&BTreeMap::new()).is_err());
    state.apply(ConfigCommand::ExposeCommand);
    assert!(state.command_exposed);
    state.apply(ConfigCommand::BackToForm);
    assert!(!state.confirm && !state.command_exposed);
}

#[test]
fn common_template_prefill_uses_declared_non_secret_keys() {
    let catalog = catalog(vec![backend(
        "s3",
        vec![
            option("provider", None, false, false, false),
            option("access_key_id", None, false, false, false),
            option("secret_access_key", None, false, true, false),
        ],
    )]);
    let (values, skipped) = common_template_prefill(&catalog, "s3").unwrap();
    assert_eq!(values.len(), 1);
    assert_eq!(values.values().next().map(String::as_str), Some("AWS S3"));
    assert_eq!(skipped.len(), 0);
    // Unknown templates are rejected from the production path too.
    assert_eq!(
        common_template_prefill(&catalog, "missing"),
        Err(TemplateError::UnknownBackend)
    );
}

#[test]
fn confirmed_handoff_is_invalidated_by_edits_and_review() {
    let catalog = catalog(vec![backend(
        "webdav",
        vec![option("url", None, true, false, false)],
    )]);
    let mut state = ConfigPageState::default();
    let generation = state.catalog.begin_load();
    state.apply(ConfigCommand::LoadSucceeded {
        generation,
        catalog,
    });
    let url = OptionId::bare("url");
    state.apply(ConfigCommand::SelectBackend("webdav".to_owned()));
    state.apply(ConfigCommand::SetRemote("my_drive".to_owned()));
    state.apply(ConfigCommand::SetValue {
        id: url.clone(),
        value: "https://example.invalid".to_owned(),
    });
    state.apply(ConfigCommand::BeginReview);
    state.apply(ConfigCommand::Confirm);
    assert!(state.confirmed.is_some());

    state.apply(ConfigCommand::BackToForm);
    assert!(state.confirmed.is_none());
    state.apply(ConfigCommand::BeginReview);
    state.apply(ConfigCommand::Confirm);
    assert!(state.confirmed.is_some());
    state.apply(ConfigCommand::SetValue {
        id: url,
        value: "https://changed.invalid".to_owned(),
    });
    assert!(state.confirmed.is_none());
    assert!(
        state
            .draft
            .as_ref()
            .unwrap()
            .values
            .values()
            .any(|value| value == "https://changed.invalid")
    );
}

#[test]
fn deselect_backend_clears_draft_and_keeps_ready_catalog() {
    let catalog = catalog(vec![backend(
        "webdav",
        vec![option("url", None, true, false, false)],
    )]);
    let mut state = ConfigPageState::default();
    let generation = state.catalog.begin_load();
    state.apply(ConfigCommand::LoadSucceeded {
        generation,
        catalog,
    });
    state.apply(ConfigCommand::SetQuery("dav".to_owned()));
    state.apply(ConfigCommand::SelectBackend("webdav".to_owned()));
    assert!(state.draft.is_some());

    state.apply(ConfigCommand::DeselectBackend);
    assert!(state.draft.is_none());
    assert!(!state.confirm);
    assert!(!state.command_exposed);
    assert!(state.confirmed.is_none());
    assert_eq!(state.catalog.status(), ConfigStatus::Ready);
    assert!(state.catalog.catalog().is_some());
    assert_eq!(state.catalog.rows().len(), 1);

    // A second DeselectBackend without a draft is a no-op.
    state.apply(ConfigCommand::DeselectBackend);
    assert!(state.draft.is_none());
    assert_eq!(state.catalog.status(), ConfigStatus::Ready);
    assert_eq!(state.catalog.rows().len(), 1);
}

#[test]
fn deselect_backend_from_confirmation_clears_review_state() {
    let catalog = catalog(vec![backend(
        "webdav",
        vec![option("url", None, true, false, false)],
    )]);
    let mut state = ConfigPageState::default();
    let generation = state.catalog.begin_load();
    state.apply(ConfigCommand::LoadSucceeded {
        generation,
        catalog,
    });
    state.apply(ConfigCommand::SelectBackend("webdav".to_owned()));
    state.apply(ConfigCommand::SetRemote("my_drive".to_owned()));
    state.apply(ConfigCommand::SetValue {
        id: OptionId::bare("url"),
        value: "https://example.invalid".to_owned(),
    });
    state.apply(ConfigCommand::BeginReview);
    state.apply(ConfigCommand::Confirm);
    assert!(state.confirm);
    assert!(state.confirmed.is_some());

    state.apply(ConfigCommand::DeselectBackend);
    assert!(!state.confirm);
    assert!(!state.command_exposed);
    assert!(state.confirmed.is_none());
    assert!(state.draft.is_none());
    assert_eq!(state.catalog.status(), ConfigStatus::Ready);

    // The M45→M46 handoff constraint still holds: confirmed can only be
    // produced by Confirm after BeginReview on a fresh draft.
    state.apply(ConfigCommand::SelectBackend("webdav".to_owned()));
    assert!(state.confirmed.is_none());
    state.apply(ConfigCommand::Confirm);
    assert!(state.confirmed.is_none());
}

#[test]
fn full_command_is_shell_quoted_for_ordinary_values() {
    let draft = ConfigDraft {
        backend: "webdav".to_owned(),
        remote: "my_drive".to_owned(),
        values: BTreeMap::from([(
            OptionId::bare("url"),
            "https://example.invalid/dav?a=1&b=2".to_owned(),
        )]),
        secrets_set: vec![OptionId::bare("pass")],
        advanced: false,
    };
    let secrets = BTreeMap::from([(OptionId::bare("pass"), "p a's$s;quote\"".to_owned())]);
    let command = draft.full_command(&secrets).unwrap();
    assert!(command.contains("'https://example.invalid/dav?a=1&b=2'"));
    assert!(command.contains(&shell_quote("p a's$s;quote\"")));
    assert_eq!(shell_quote("a'b"), "'a'\\''b'");
}

#[test]
fn retained_secrets_drop_unset_and_reclassified_values() {
    let secret_catalog = catalog(vec![backend(
        "webdav",
        vec![option("pass", None, false, true, false)],
    )]);
    let mut draft = ConfigDraft::new("webdav");
    let id = OptionId::bare("pass");
    draft.mark_secret_set(id.clone());
    let raw = BTreeMap::from([(id.clone(), "SENTINEL".to_owned())]);
    assert_eq!(
        retained_secret_values(Some(&secret_catalog), &draft, &raw).len(),
        1
    );

    draft.clear_secret(id.clone());
    assert!(retained_secret_values(Some(&secret_catalog), &draft, &raw).is_empty());

    draft.mark_secret_set(id.clone());
    // Rebuild the schema so the same key is no longer a secret field.
    let reclassified = catalog(vec![backend(
        "webdav",
        vec![option("pass", None, false, false, false)],
    )]);
    assert!(retained_secret_values(Some(&reclassified), &draft, &raw).is_empty());
}

#[test]
fn secret_value_cannot_be_written_through_set_value() {
    let catalog = catalog(vec![backend(
        "crypt",
        vec![option("password", None, false, true, false)],
    )]);
    let mut state = ConfigPageState::default();
    let generation = state.catalog.begin_load();
    state.apply(ConfigCommand::LoadSucceeded {
        generation,
        catalog,
    });
    state.apply(ConfigCommand::SelectBackend("crypt".to_owned()));
    let id = OptionId::bare("password");
    state.apply(ConfigCommand::SetValue {
        id,
        value: "SENTINEL".to_owned(),
    });
    assert!(state.draft.as_ref().unwrap().values.is_empty());
    assert!(!format!("{:?}", state.draft).contains("SENTINEL"));
}

#[test]
fn sink_handoff_uses_only_public_values() {
    let catalog = catalog(vec![backend(
        "webdav",
        vec![
            option("url", None, true, false, false),
            option("pass", None, true, true, false),
        ],
    )]);
    let mut state = ConfigPageState::default();
    let generation = state.catalog.begin_load();
    state.apply(ConfigCommand::LoadSucceeded {
        generation,
        catalog,
    });
    let url = OptionId::bare("url");
    let pass = OptionId::bare("pass");
    state.apply(ConfigCommand::SelectBackend("webdav".to_owned()));
    state.apply(ConfigCommand::SetRemote("my_drive".to_owned()));
    state.apply(ConfigCommand::SetValue {
        id: url,
        value: "https://example.invalid".to_owned(),
    });
    state.apply(ConfigCommand::SetSecret {
        id: pass.clone(),
        set: true,
    });
    state.apply(ConfigCommand::BeginReview);
    state.apply(ConfigCommand::Confirm);
    let effects = state.apply(ConfigCommand::WriteAndConnect {
        secrets: vec![(pass, "SENTINEL".to_owned())],
    });
    assert!(state.sink.is_writing());
    assert!(!format!("{state:?}").contains("SENTINEL"));
    assert!(!format!("{effects:?}").contains("SENTINEL"));
    state.apply(ConfigCommand::SinkFinished {
        remote: "my_drive".to_owned(),
        result: Err(ConfigSinkFailure::RemoteConflict),
    });
    assert!(!state.sink.is_writing());
    assert_eq!(
        state.sink.failure(),
        Some(ConfigSinkFailure::RemoteConflict)
    );
    state.apply(ConfigCommand::SinkRemotesLoaded {
        remotes: vec!["my_drive".to_owned()],
        rollback_available: true,
        rollback_reason: None,
    });
    assert_eq!(state.sink.remotes(), ["my_drive"]);
    state.apply(ConfigCommand::AskDeleteRemote("my_drive".to_owned()));
    assert_eq!(state.sink.pending_delete(), Some("my_drive"));
    let effects = state.apply(ConfigCommand::DeleteRemote);
    assert!(matches!(
        &effects[0],
        ConfigEffect::Sink(ConfigSinkEffect::Delete { remote }) if remote == "my_drive"
    ));
}

use super::{
    ConfigCommand, ConfigEffect, ConfigPageState, ConfigSinkEffect, ConfigSinkFailure,
    GoogleDriveScope, QuickOAuthPhase,
};
use crate::models::accounts_model::AccountProvider;

#[test]
fn rollback_is_offered_only_for_available_state_with_a_reason_token() {
    let mut state = ConfigPageState::default();

    // NoBackup: rollback must not be offered, and there is no reason token.
    state.apply(ConfigCommand::SinkRemotesLoaded {
        remotes: Vec::new(),
        rollback_available: false,
        rollback_reason: None,
    });
    assert!(!state.sink.rollback_available());
    assert_eq!(state.sink.rollback_reason(), None);
    state.apply(ConfigCommand::AskRollback);
    assert!(!state.sink.pending_rollback());

    // Available: rollback may be offered; no error reason is shown.
    state.apply(ConfigCommand::SinkRemotesLoaded {
        remotes: Vec::new(),
        rollback_available: true,
        rollback_reason: None,
    });
    assert!(state.sink.rollback_available());
    assert_eq!(state.sink.rollback_reason(), None);
    state.apply(ConfigCommand::AskRollback);
    assert!(state.sink.pending_rollback());

    // Unavailable: even though a backup path may exist, rollback must be
    // disabled and the fixed reason token surfaced to the UI.
    state.apply(ConfigCommand::CancelRollback);
    state.apply(ConfigCommand::SinkRemotesLoaded {
        remotes: Vec::new(),
        rollback_available: false,
        rollback_reason: Some("backup directory unreadable"),
    });
    assert!(!state.sink.rollback_available());
    assert_eq!(
        state.sink.rollback_reason(),
        Some("backup directory unreadable")
    );
    state.apply(ConfigCommand::AskRollback);
    assert!(!state.sink.pending_rollback());
}

#[test]
fn quick_oauth_commands_redact_secrets_and_track_cancel_reauth_lifecycle() {
    let mut state = ConfigPageState::default();
    let cmd = ConfigCommand::StartQuickOAuth {
        provider: AccountProvider::OneDrive,
        remote: Some("work_od".to_owned()),
        label: Some("SENTINEL_LABEL".to_owned()),
        client_id: Some("SENTINEL_CID".to_owned()),
        client_secret: Some("SENTINEL_SEC".to_owned()),
        reauth: false,
    };
    let cmd_dbg = format!("{cmd:?}");
    assert!(!cmd_dbg.contains("SENTINEL"));

    let effects = state.apply(cmd);
    assert_eq!(effects.len(), 1);
    let eff_dbg = format!("{effects:?}");
    assert!(!eff_dbg.contains("SENTINEL"));
    assert!(state.quick_oauth.is_authorizing());

    // Duplicate start while authorizing is ignored.
    assert!(
        state
            .apply(ConfigCommand::StartQuickOAuth {
                provider: AccountProvider::Dropbox,
                remote: None,
                label: None,
                client_id: None,
                client_secret: None,
                reauth: false,
            })
            .is_empty()
    );

    // Cancelling resets phase and emits CancelQuickOAuth effect.
    let cancel_effects = state.apply(ConfigCommand::CancelQuickOAuth);
    assert_eq!(
        cancel_effects,
        vec![ConfigEffect::Sink(ConfigSinkEffect::CancelQuickOAuth)]
    );
    assert!(!state.quick_oauth.is_authorizing());

    // Reauth targets existing remote and clears on success.
    state.apply(ConfigCommand::BeginQuickOAuthReauth {
        backend: "dropbox".to_owned(),
        remote: "team_box".to_owned(),
    });
    assert_eq!(state.quick_oauth.provider, AccountProvider::Dropbox);
    assert_eq!(state.quick_oauth.reauth_remote.as_deref(), Some("team_box"));

    state.apply(ConfigCommand::StartQuickOAuth {
        provider: AccountProvider::Dropbox,
        remote: Some("team_box".to_owned()),
        label: None,
        client_id: None,
        client_secret: None,
        reauth: true,
    });
    state.apply(ConfigCommand::QuickOAuthFinished {
        provider: AccountProvider::Dropbox,
        result: Ok("team_box".to_owned()),
    });
    assert_eq!(state.quick_oauth.reauth_remote, None);
    assert_eq!(
        state.quick_oauth.phase,
        QuickOAuthPhase::Connected {
            provider: AccountProvider::Dropbox,
            remote: "team_box".to_owned(),
        }
    );

    // Failure state transitions cleanly.
    state.apply(ConfigCommand::StartQuickOAuth {
        provider: AccountProvider::Google,
        remote: None,
        label: None,
        client_id: None,
        client_secret: None,
        reauth: false,
    });
    state.apply(ConfigCommand::QuickOAuthFinished {
        provider: AccountProvider::Google,
        result: Err(ConfigSinkFailure::ProbeFailed),
    });
    assert_eq!(
        state.quick_oauth.phase,
        QuickOAuthPhase::Failed {
            provider: AccountProvider::Google,
            failure: ConfigSinkFailure::ProbeFailed,
        }
    );
}

#[test]
fn update_remote_label_emits_meta_effect_with_redacted_debug() {
    let mut state = ConfigPageState::default();
    let cmd = ConfigCommand::UpdateRemoteLabel {
        remote: "google_drive".to_owned(),
        backend: "drive".to_owned(),
        label: Some("个人网盘".to_owned()),
    };
    assert!(!format!("{cmd:?}").contains("个人网盘"));

    let effects = state.apply(cmd);
    assert!(state.sink.is_writing());
    assert_eq!(
        effects,
        vec![ConfigEffect::Sink(ConfigSinkEffect::UpdateLabel {
            remote: "google_drive".to_owned(),
            backend: "drive".to_owned(),
            label: Some("个人网盘".to_owned()),
        })]
    );
    assert!(!format!("{effects:?}").contains("个人网盘"));

    state.apply(ConfigCommand::SinkFinished {
        remote: "google_drive".to_owned(),
        result: Ok(()),
    });
    assert!(!state.sink.is_writing());
    assert_eq!(state.sink.success(), Some("google_drive"));
}

#[test]
fn google_drive_scope_defaults_to_full_drive_and_supports_readonly_opt_in() {
    let start = || ConfigCommand::StartQuickOAuth {
        provider: AccountProvider::Google,
        remote: None,
        label: None,
        client_id: None,
        client_secret: None,
        reauth: false,
    };
    let authorize_effects = |scope: &str| {
        vec![ConfigEffect::Sink(ConfigSinkEffect::AuthorizeQuickOAuth {
            provider: AccountProvider::Google,
            remote: None,
            scope: Some(scope.to_owned()),
            label: None,
            client_id: None,
            client_secret: None,
            reauth: false,
        })]
    };

    assert_eq!(GoogleDriveScope::ALL[0], GoogleDriveScope::FullDrive);
    assert!(GoogleDriveScope::FullDrive.label().contains("推荐"));
    assert!(!GoogleDriveScope::ReadOnly.label().contains("推荐"));
    assert!(GoogleDriveScope::ReadOnly.summary().contains("不能写入"));

    let mut state = ConfigPageState::default();
    assert_eq!(state.quick_oauth.google_scope, GoogleDriveScope::FullDrive);
    assert_eq!(state.apply(start()), authorize_effects("drive"));

    let mut readonly = ConfigPageState::default();
    readonly.apply(ConfigCommand::SetGoogleDriveScope(
        GoogleDriveScope::ReadOnly,
    ));
    assert_eq!(readonly.apply(start()), authorize_effects("drive.readonly"));

    let mut drive_file = ConfigPageState::default();
    drive_file.apply(ConfigCommand::SetGoogleDriveScope(
        GoogleDriveScope::DriveFile,
    ));
    assert_eq!(drive_file.apply(start()), authorize_effects("drive.file"));
}
