# Changelog

## 0.1.0 — 2026-11-08 (T00 scaffold verified on macOS)

- Verified first real build with rustc/cargo 1.99.1: `scripts/check_scaffold.py`, `cargo fmt --all -- --check`, `cargo test -p olyvo-domain -p olyvo-rclone` (9 tests), `cargo clippy --workspace --all-targets -- -D warnings`, `cargo check -p olyvo-desktop` all green.
- Fixed formatting drift (`cargo fmt --all`), removed an unused `ButtonVariants` import and collapsed a nested `if` in `apps/desktop/src/main.rs` for clippy `-D warnings`.
- Committed resolved `Cargo.lock` for reproducible application builds.
- GUI verified on-screen: actionable empty state, remote detection, read-only root/subfolder browsing and back navigation against a disposable local `alias` remote defined through `RCLONE_CONFIG_*` env vars (no `rclone.conf` modified, no credentials involved).

## 0.1.0 — 2026-11-08 (bootstrap, unverified build)

- Added GPUI Kit 0.8.1 desktop source with asynchronous read-only rclone remote/directory browsing.
- Added read-only CLI with `doctor`, `remotes`, `ls`, `plan-copy`.
- Added transport-neutral paths, transfer state machine and unit tests.
- Added security, product, architecture and agent development documentation.
- Added starter CI, SQL schema, JSON fixture and scaffold consistency checker.
- Compilation and GUI runtime verification pending on a Rust-enabled machine.
