//! Add Cloud regression tests.

// Explicit imports only: a glob would import GPUI's `test` macro.

// Explicit imports only: parent `gpui_kit::*` glob must not shadow `#[test]`.
use super::{
    ADD_CLOUD_FOOTER_PRIVACY, ConfirmationViewModel, next_expanded_scope_provider,
    valid_app_owned_remote_input, validate_friendly_label,
};
use crate::models::accounts_model::AccountProvider;
use crate::models::backend_config_model::{
    CONFIG_PATH_NOTICE, CONFIG_SAFETY_NOTICE, CatalogView, ConfigDraft, ConfigSinkFailure,
    EXPOSURE_STORAGE_NOTICE, EXPOSURE_WARNING, OAUTH_APP_OWNED_NOTICE, OptionId,
    WRITE_ACTION_NOTICE,
};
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
    assert!(summary.contains("Olyvo 自己的云盘配置"));
    assert!(summary.contains("不会修改你个人 rclone 的配置"));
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

#[test]
fn plain_language_copy_keeps_honest_disclosures_without_jargon() {
    let banned = [
        "0600",
        "0700",
        "live probe",
        "应用独占",
        "回滚",
        "ps ",
        "Keychain",
    ];
    let notices = [
        CONFIG_PATH_NOTICE,
        EXPOSURE_STORAGE_NOTICE,
        EXPOSURE_WARNING,
        WRITE_ACTION_NOTICE,
        CONFIG_SAFETY_NOTICE,
        OAUTH_APP_OWNED_NOTICE,
    ];
    for notice in notices {
        for word in banned {
            assert!(!notice.contains(word), "{word:?} leaked into {notice:?}");
        }
    }
    let failures = [
        ConfigSinkFailure::InvalidDraft,
        ConfigSinkFailure::RemoteConflict,
        ConfigSinkFailure::MissingSecret,
        ConfigSinkFailure::RcloneMissing,
        ConfigSinkFailure::OldRcloneVersion,
        ConfigSinkFailure::AuthorizeFailed,
        ConfigSinkFailure::AuthorizeTimedOut,
        ConfigSinkFailure::AuthorizeCancelled,
        ConfigSinkFailure::BackupFailed,
        ConfigSinkFailure::WriteFailed,
        ConfigSinkFailure::RollbackFailed,
        ConfigSinkFailure::PermissionDenied,
        ConfigSinkFailure::UnexpectedChange,
        ConfigSinkFailure::ProbeFailed,
    ];
    for failure in failures {
        let message = failure.message();
        for word in banned {
            assert!(!message.contains(word), "{word:?} leaked into {message:?}");
        }
    }

    assert!(CONFIG_PATH_NOTICE.contains("Olyvo 自己的云盘配置"));
    assert!(CONFIG_PATH_NOTICE.contains("修改前会自动备份"));
    assert!(CONFIG_PATH_NOTICE.contains("不会修改你个人 rclone 的配置"));
    assert!(CONFIG_PATH_NOTICE.contains("导入的外部 rclone 云盘只读"));
    assert!(EXPOSURE_STORAGE_NOTICE.contains("明文"));
    assert!(EXPOSURE_STORAGE_NOTICE.contains("全盘加密"));
    assert!(CONFIG_SAFETY_NOTICE.contains("不会同步、删除、移动或覆盖"));
    assert!(CONFIG_SAFETY_NOTICE.contains("导入的外部 rclone 云盘只读"));
    for notice in [
        ADD_CLOUD_FOOTER_PRIVACY,
        CONFIG_PATH_NOTICE,
        CONFIG_SAFETY_NOTICE,
        OAUTH_APP_OWNED_NOTICE,
    ] {
        assert!(!notice.contains("不会读取或修改你个人"));
        assert!(!notice.contains("不读写你的个人"));
        assert!(notice.contains("不会修改") || notice.contains("只读"));
    }
    assert!(ADD_CLOUD_FOOTER_PRIVACY.contains("外部导入的 rclone 云盘只读"));
    assert!(ADD_CLOUD_FOOTER_PRIVACY.contains("不会修改你的 rclone 配置"));
    assert!(OAUTH_APP_OWNED_NOTICE.contains("Olyvo 自己的云盘配置"));
    assert!(OAUTH_APP_OWNED_NOTICE.contains("绝不会修改你个人 rclone 的配置"));
    assert!(WRITE_ACTION_NOTICE.contains("连接检测"));
    assert!(
        ConfigSinkFailure::ProbeFailed
            .message()
            .contains("连接检测")
    );
    assert!(
        ConfigSinkFailure::BackupFailed
            .message()
            .contains("自动备份")
    );
}
