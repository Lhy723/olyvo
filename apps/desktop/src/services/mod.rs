//! Application services that own background workers, subprocesses and handles.

#[cfg(feature = "keychain-oauth")]
pub(crate) mod account_gateway;
pub(crate) mod catalog;
#[allow(dead_code)]
pub(crate) mod download_audit;
#[allow(dead_code)]
pub(crate) mod download_service;
#[allow(dead_code)]
pub(crate) mod onboarding_service;
pub(crate) mod rclone_manager;
#[allow(dead_code)]
pub(crate) mod thumbnail_service;
pub(crate) mod transfer_service;
pub(crate) mod update_service;
#[allow(dead_code)]
pub(crate) mod upload_service;
