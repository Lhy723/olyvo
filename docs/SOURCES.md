# Version and API references

Reviewed 2026-11-15 for the product/architecture reset. These are pin decisions and sources, not perpetual claims about the latest releases. Re-verify before upgrading or shipping.

## Pins in this repository

- Rust 1.100.1 (2026-11-25) — https://blog.rust-lang.org/releases/ ; release table https://forge.rust-lang.org/
- GPUI Kit **`=0.13.0`** (2026-12-07, `gpui-pre 0.3.16`) — https://github.com/longbridge/gpui-kit/releases ; quick start https://gpui-kit.com/docs/getting-started ; async patterns https://github.com/longbridge/gpui-kit/blob/main/skills/gpui-kit/references/gpui/context.md
  - Adopted 2026-12-08 by the owner-approved stack refresh (ADR-0001), superseding the 0.9.0/0.10.0 pins. Migration surface: `open_window` returns a `Task` (drive it or `.detach_and_log_err(cx)`), `WindowBounds::centered` takes `(Option<DisplayId>, size, cx)`, and `Assets` should be attached with `application().with_assets(...)`.
  - `gpui-kit/test-support` still cannot resolve: `gpui-pre 0.3.16` requires the unpublished `gpui-pre-bench-metrics =0.3.16`; headless UI tests remain unavailable.
  - Packaging is manual: `Info.plist` → `codesign` → `hdiutil` → `notarytool` → `stapler`; no bundler/updater. https://gpui-kit.com/docs/packaging
- rclone 1.76.0 (2026-11-06) — https://rclone.org/changelog/ ; docs https://rclone.org/docs/ ; `lsjson` https://rclone.org/commands/rclone_lsjson/
- rclone RC security — https://rclone.org/rc/ (equivalent to shell access; not used)
- SQLite 3.54.1 via `rusqlite` `bundled` (catalog) — https://sqlite.org/fts5.html , https://sqlite.org/wal.html ; rusqlite/libsqlite3-sys https://docs.rs/crate/libsqlite3-sys/latest
- `unicode-normalization` 0.1.26 (catalog NFKC) — https://docs.rs/unicode-normalization/0.1.26/ ; license `(MIT OR Apache-2.0) AND Unicode-3.0`
- SQLCipher (deferred) — `rusqlite` `bundled-sqlcipher`; decision and benchmark required before public release.

## OAuth and credentials (implemented; ADR-0009)

- Google Identity, native app: https://developers.google.com/identity/protocols/oauth2/native-app
- Google Drive scopes (restricted/sensitive): https://developers.google.com/workspace/drive/api/guides/api-specific-auth
- Google OAuth verification: https://support.google.com/cloud/answer/9110914 ; branding: https://support.google.com/cloud/answer/10311615
- Microsoft identity platform auth code + PKCE: https://learn.microsoft.com/en-us/entra/identity-platform/v2-oauth2-auth-code-flow
- Microsoft redirect URI rules (`http://localhost`, port ignored): https://learn.microsoft.com/en-us/entra/identity-platform/reply-url
- Microsoft Graph permissions: https://learn.microsoft.com/en-us/graph/permissions-reference
- Dropbox OAuth guide: https://developers.dropbox.com/oauth-guide
- Apple TN3137, macOS Keychains (file-based vs data protection): https://developer.apple.com/documentation/technotes/tn3137-on-mac-keychains
- Apple keychain data protection: https://support.apple.com/guide/security/keychain-data-protection-secb0694df1a/web
- Keychain access groups: https://developer.apple.com/documentation/security/sharing-access-to-keychain-items-among-a-collection-of-apps
- Keychain accessibility/access control: https://developer.apple.com/documentation/security/restricting-keychain-item-accessibility
- rclone source behaviors: `fs/configmap.go` (env-only sections are not written back), `fs/config/config.go` + `default_storage.go` (`--config=` memory-only), `lib/oauthutil/oauthutil.go` (token JSON/expiry, fixed port 53682), `fs/config/authorize.go` (stdout token, no config write).

## Stack evaluation (2026-11-15, ADR-0008)

- GPUI Kit releases/activity: https://github.com/longbridge/gpui-kit
- Tauri 2: https://v2.tauri.app/ ; macOS signing/notarization https://v2.tauri.app/distribute/sign/macos/
- egui/eframe: https://github.com/emilk/egui ; egui issues (IME) https://github.com/emilk/egui/issues
- SwiftUI `Table`: https://developer.apple.com/documentation/swiftui/table
- Flutter desktop/macOS: https://docs.flutter.dev/platform-integration/macos/building

## Olyvo documentation

- Product: `docs/PRODUCT.md`
- Design: `docs/DESIGN.md`
- Architecture: `docs/ARCHITECTURE.md`
- Decisions: `docs/DECISIONS.md`
- Security: `docs/SECURITY.md`
- Roadmap/tasks: `docs/ROADMAP.md`, `docs/TASKS.md`
- Development: `docs/DEVELOPMENT.md`

## Internal surveys (2026-11-15)

The reset is based on six read-only surveys (S1 product audit, S2 architecture audit, S3 stack evaluation, S4 UX/IA, S5 OAuth design, S6 catalog design). Their reports live in the tower workspace, **not in this repository**, and are not runtime documentation. Key measured facts are restated in the ADRs with their dates; code paths are cited where relevant. Treat numbers such as the 1M-row search benchmark, the 73-test count and the stack scores as measurements/judgments from that date, not as guarantees.

Freshness warning: verify versions, provider policies and measured baselines again before upgrading, submitting OAuth apps or publishing installers.
