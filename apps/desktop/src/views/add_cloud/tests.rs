//! Add Cloud regression tests.

// Explicit imports only: a glob would import GPUI's `test` macro.

// Explicit imports only: parent `gpui_kit::*` glob must not shadow `#[test]`.
use super::{
    ConfirmationViewModel, next_expanded_scope_provider, valid_app_owned_remote_input,
    validate_friendly_label,
};
use crate::models::accounts_model::AccountProvider;
use crate::models::backend_config_model::{CatalogView, ConfigDraft, OptionId};
use olyvo_rclone::{BackendOption, BackendOptionType, BackendSpec};
use std::collections::BTreeMap;

fn make_option(key: &str, required: bool, is_password: bool, sensitive: bool) -> BackendOption {
    BackendOption {
        key: key.to_owned(),
        provider: None,
        kind: BackendOptionType::String,
        required,
        is_password,
        sensitive,
        advanced: false,
        hide: 0,
        default: None,
        examples: Vec::new(),
        help: None,
    }
}

#[test]
fn add_cloud_confirmation_masks_secrets_and_redacts_sentinel() {
    const SENTINEL_PASS: &str = "OLYVO_SENTINEL_PASSWORD_9F3A";
    const SENTINEL_TOKEN: &str = "OLYVO_SENTINEL_BEARER_8C1E";

    let catalog = CatalogView::from_specs(vec![BackendSpec {
        name: "webdav".to_owned(),
        description: "WebDAV".to_owned(),
        prefix: "webdav".to_owned(),
        aliases: Vec::new(),
        hidden: false,
        overview: None,
        options: vec![
            make_option("url", true, false, false),
            make_option("user", false, false, false),
            make_option("pass", true, true, false),
            make_option("bearer_token", false, false, true),
        ],
    }]);

    let url_id = OptionId::bare("url");
    let user_id = OptionId::bare("user");
    let pass_id = OptionId::bare("pass");
    let token_id = OptionId::bare("bearer_token");

    let mut draft = ConfigDraft::new("webdav");
    draft.remote = "home_nas".to_owned();
    draft.set_value(url_id, "https://nas.example.invalid/dav".to_owned());
    draft.set_value(user_id, "alice".to_owned());
    draft.mark_secret_set(pass_id.clone());
    // Leave `bearer_token` unset in draft to verify `"未设置"` masking too.

    let mut secret_values = BTreeMap::new();
    secret_values.insert(pass_id.clone(), SENTINEL_PASS.to_owned());
    secret_values.insert(token_id.clone(), SENTINEL_TOKEN.to_owned());

    let vm = ConfirmationViewModel::build(
        &draft,
        Some(&catalog),
        Some("家用 NAS"),
        false,
        &secret_values,
    );

    let pass_row = vm
        .rows
        .iter()
        .find(|r| r.id == pass_id)
        .expect("pass field row must be present");
    assert!(pass_row.secret);
    assert!(pass_row.is_set);
    assert_eq!(pass_row.display_value, "已设置");

    let token_row = vm
        .rows
        .iter()
        .find(|r| r.id == token_id)
        .expect("sensitive bearer_token row must be present");
    assert!(token_row.secret);
    assert!(!token_row.is_set);
    assert_eq!(token_row.display_value, "未设置");

    assert!(vm.exposed_command.is_none());

    let summary = vm.summary_lines().join("\n");
    assert!(summary.contains("已设置"));
    assert!(summary.contains("未设置"));
    assert!(summary.contains("~/Library/Application Support/Olyvo/rclone.conf"));
    assert!(summary.contains("家用 NAS"));
    assert!(!summary.contains(SENTINEL_PASS));
    assert!(!summary.contains(SENTINEL_TOKEN));

    let debug_repr = format!("{vm:?}");
    assert!(!debug_repr.contains(SENTINEL_PASS));
    assert!(!debug_repr.contains(SENTINEL_TOKEN));

    // Even when full command is explicitly exposed after warning, the field
    // summary rows and summary lines still keep secrets masked as "已设置".
    let exposed_vm = ConfirmationViewModel::build(
        &draft,
        Some(&catalog),
        Some("家用 NAS"),
        true,
        &secret_values,
    );
    let exposed_summary = exposed_vm.summary_lines().join("\n");
    assert!(exposed_summary.contains("已设置"));
    assert!(!exposed_summary.contains(SENTINEL_PASS));
    assert!(!exposed_summary.contains(SENTINEL_TOKEN));
    let cmd = exposed_vm
        .exposed_command
        .expect("explicit command exposure should assemble quoted command");
    assert!(cmd.contains(SENTINEL_PASS));
    assert!(!cmd.contains(SENTINEL_TOKEN));
}

#[test]
fn remote_and_friendly_label_validation_enforces_safety_rules() {
    assert!(valid_app_owned_remote_input("home_nas_1"));
    assert!(!valid_app_owned_remote_input("olyvo_google_1"));
    assert!(!valid_app_owned_remote_input("Home-NAS"));
    assert!(!valid_app_owned_remote_input(""));

    assert_eq!(validate_friendly_label("   "), Ok(None));
    assert_eq!(
        validate_friendly_label("  家用 NAS  "),
        Ok(Some("家用 NAS".to_owned()))
    );
    assert!(validate_friendly_label("bad\nlabel").is_err());
    assert!(validate_friendly_label(&"a".repeat(129)).is_err());
}

#[test]
fn scope_preview_toggle_switches_between_collapsed_and_expanded_providers() {
    let opened = next_expanded_scope_provider(None, AccountProvider::Google);
    assert_eq!(opened, Some(AccountProvider::Google));

    let closed = next_expanded_scope_provider(opened, AccountProvider::Google);
    assert_eq!(closed, None);

    let switched = next_expanded_scope_provider(opened, AccountProvider::OneDrive);
    assert_eq!(switched, Some(AccountProvider::OneDrive));
}
