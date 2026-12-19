# Local development

Status: refreshed 2026-11-17 after the S7a/M44, S7b/M45 and S7c/M46 merges on main `82482d6`. `olyvo-transfer`, `olyvo-catalog`, `olyvo-catalog-rclone`, `olyvo-credentials` and `olyvo-oauth` exist on main; `apps/oauth-spike` is a non-shipping spike. The desktop is the merged single-window shell (SessionStore + Browse) with an app-owned `TransferService`, per-file engine, live dock and approval-only copy dialog, plus a background `CatalogService` for opt-in indexing and grouped search (Home/Search/Recent). U5/M28 added the dock's capability-derived receipt/failure dialog and wired W4D's non-destructive `mkdir` for planned empty directories. The catalog's read-only recent-files query (C5/M29) is consumed by Home/Recent (M32) as a snapshot separate from journal copy records; the Accounts route has an O5 onboarding UI seam with labelled mock gateways, and the adapter has a W4E capability probe whose desktop consumption is M35. S7a/M44 added the read-only backend schema catalog, S7b/M45 the universal Add Cloud form and S7c/M46 the app-owned config sink plus config-aware Browse. 728 workspace tests pass (desktop 230, adapter 109; 1 ignored 1M benchmark). GUI evidence: on 2026-11-17 the universal entry, full backend list, `webdav` search filtering, WebDAV form and safety/target notices were observed; the older dock/onboarding/Recent/table observations remain limited to the collapsed dock's presence; a real-credential write → Browse flow is unverified. This guide describes the toolchain and the rules that apply to every task.

## Versions

| Component | Choice | Why |
| --- | --- | --- |
| Rust | `1.100.1` / 2024 edition | Pinned by `rust-toolchain.toml`; MSRV is the workspace `rust-version`. |
| GPUI Kit | `=0.13.0` (`gpui-pre 0.3.16`) | Pinned for reproducibility; upgraded from `=0.10.0` by the owner-approved 2026-12-08 stack refresh (ADR-0001). Upgrade again only as a separate approved task.
| rclone | `>=1.76.0` | Tested target; release builds bundle a signed copy. Dev may use `PATH` with a warning. |
| SQLite | 3.54.1 (via `rusqlite =0.43.0`, `bundled`) | Implemented catalog dependency; must be ≥3.51.3 for the WAL-reset race fix. `unicode-normalization =0.1.26` provides NFKC (`(MIT OR Apache-2.0) AND Unicode-3.0`). |
| async UI | GPUI background executor | No extra Tokio runtime for the shell. |
| transport | `std::process::Command`, argv only | No shell, no RC; copy-only writes use `--ignore-existing`. |
| credentials | macOS data-protection Keychain (implemented) | Refresh tokens only; no plaintext fallback. `security-framework-sys 2.17` / `core-foundation 0.10` / `zeroize 1` on macOS; live Keychain access is BLOCKED (`-34018`) without a provisioning profile. |
| OAuth protocol | `olyvo-oauth` (implemented) | `base64 0.23.1`, `sha2 0.11.3`, `url 2.5.9`, `ureq 3.6.0` with rustls, default features off, no redirects/proxy; offline mock HTTP tests. No credential store dependency. |

Do not install a second, independently versioned GPUI crate; GPUI Kit already pins its compatible version. Ignore examples targeting older `gpui-component` APIs.

## Crates and boundaries

```
apps/desktop        GPUI Kit single-window shell + SessionStore/effects + TransferService + CatalogService
                    (copy dialog approval-only; views hold no tokens; Home/Search index UI;
                     dock receipt/failure dialogs and empty-directory mkdir wiring, U5/M28)
apps/cli            read-only diagnostics incl. `catalog status` (C4)
apps/oauth-spike    non-shipping signing/Keychain/rclone probe (workspace member)
crates/domain       pure models incl. receipt/error-template (R1A), no I/O
crates/journal      durable local journal, no UI/rclone
crates/rclone-adapter  argv-safe subprocess adapter with StreamingOptions (W4C), non-destructive mkdir (W4D), read-only backend catalog (S7a) and pinned app-owned config argv (S7c)
crates/transfer     UI-free transfer engine (wired into desktop via TransferService)
crates/catalog      SQLite FTS5 + bigram + read-only recent query (C5), no network/rclone (wired via CatalogService)
crates/catalog-rclone  catalog ListingSource over the adapter (wired via desktop CatalogService)
crates/credentials  Keychain store (implemented; owns its zeroizing SecretString; not wired to views)
crates/oauth        PKCE/loopback/refresh/revoke protocol, no credential store (implemented; not wired to views)
```

Rules: `domain` cannot depend on GPUI/rclone/SQLite/network and holds no secret type; `journal` cannot depend on GPUI/rclone/network; `rclone-adapter` cannot import GPUI or the Keychain implementation, and its managed env builder may carry only a short-lived access token (no refresh token; Google public `client_secret` only); `catalog` cannot depend on rclone/GPUI/network and today uses only `rusqlite` + `unicode-normalization`; `catalog-rclone` is the only crate that may know both catalog and adapter; `transfer` cannot depend on GPUI, rclone or process spawning (remote work goes through `RemoteBackend`); `oauth` cannot depend on GPUI/rclone/SQLite or `credentials` (it defines its own redacting secret and the caller persists); `credentials` cannot fall back to plaintext and must not use file/database storage; view modules in `apps/desktop` cannot call rclone/journal/catalog/SQLite directly; composition lives in `transfer_service.rs`, `catalog_service.rs` and `rclone_backend.rs`. `scripts/check_scaffold.py` enforces these dependency/import rules statically, checks that every `crates/*` directory is a workspace member, and keeps the adapter’s forbidden-command check.

## macOS setup

```bash
xcode-select --install
brew install rclone
rustup toolchain install 1.100.1 --component rustfmt clippy
rclone version          # must be >= 1.76.0
cargo run -p olyvo-desktop
```

For the OAuth/Keychain spike (O1) you also need an Apple Developer account and a signed app bundle with the Keychain entitlement; the exact Developer ID vs App Store choice is a pending human approval. `codesign`, `notarytool`, `stapler` and `hdiutil` are available with the Command Line Tools on the tested machine, but a provisioning profile/entitlement flow may require full Xcode. The merged M13 spike reports that signing is blocked without a profile and the Keychain API returns `-34018` without the entitlement; that is a spike result, not a verified production path. The merged O3 code adds a `probe_write` gate so onboarding surfaces this before the browser flow.

## Windows

Install the Rust MSVC toolchain and Visual Studio C++ Build Tools, rclone 1.76+, and run `cargo run -p olyvo-desktop`. Real Windows GUI QA is **not** in v1 (ADR-0011); do not claim support. OAuth is disabled on Windows until a DPAPI-backed credential store is approved. `crates/catalog/tests/permissions.rs` is Unix-only and compiles to an empty module on Windows.

## Linux

Follow the GPUI Kit platform prerequisites at https://gpui-kit.com/docs/getting-started. Packages differ by distribution; for Ubuntu/Debian the ecosystem typically needs fontconfig, freetype, X11/Wayland and Vulkan/graphics development libraries. Do not guess a universal `apt install` list. Linux is not a v1 release target; OAuth is disabled. The Ubuntu `linux-check` job only runs `cargo check` on the platform-independent crates and does not build the desktop (see CI requirements).

## First run

```bash
rclone version
cargo test --workspace
cargo run -p olyvo-cli -- doctor
cargo run -p olyvo-cli -- remotes
cargo run -p olyvo-cli -- ls 'mydrive:'
cargo run -p olyvo-cli -- transfers
cargo run -p olyvo-cli -- catalog status
cargo run -p olyvo-desktop   # Accounts → Add Cloud for the full backend form; Home/Search needs indexing enabled
```

Only the desktop copy action writes: it copies selected items with `--ignore-existing` (same-name items are skipped, never overwritten) and never deletes or moves. Every copy is confirmed first, its `started` record is flushed to `transfers.jsonl` before the first remote write, and the terminal state is journaled afterwards. `rclone config` is an external interactive command and may modify rclone’s own settings; Olyvo never invokes it. The `olyvo-transfer` engine is wired into the desktop through `TransferService`; U5/M28 added the dock receipt/failure dialog and wired W4D's non-destructive `mkdir` for planned empty directories; the catalog is wired through `CatalogService` (opt-in search on Home/Search); C5's read-only `recent_files` query is merged and consumed by Home/Recent since M32; its index snapshot and the local journal copy records are separate. W4E/M33 added an adapter capability probe (desktop consumption is M35), and O5/M31 added an Accounts onboarding UI with mock gateways: no browser opens, no Keychain item is written and no account is created; real OAuth/Keychain remains BLOCKED (`-34018`). Read-only `catalog status` is merged.

## Quality commands

```bash
python3 scripts/check_scaffold.py
cargo fmt --all -- --check
cargo test --workspace
cargo clippy --workspace --all-targets -- -D warnings
cargo test -p olyvo-transfer -p olyvo-catalog -p olyvo-catalog-rclone -p olyvo-credentials -p olyvo-oauth -p olyvo-oauth-spike
cargo tree -p olyvo-catalog -e normal
cargo test --release -p olyvo-catalog --test benchmark_1m -- --ignored --nocapture
cargo check -p olyvo-desktop
```

On main `82482d6`, `cargo test --workspace` passes **728 tests** and ignores 1 benchmark: catalog 73, catalog-rclone 36, cli 43, credentials 37, desktop 230, domain 59, journal 36, oauth 68, oauth-spike 13, rclone 109, transfer 24. The M26 desktop additions run without rclone: `CatalogService` is tested with an injected `ListingSource` (`catalog_service` 12, `index_model` 12, `search_model` 11, `search` 3, plus search/index reducer/store/app tests). U5/M28 adds desktop tests for capability-derived receipt labels (SHA-256 only when advertised, no fake 100%, partial/unstarted rows), the unified failure panel, local journal failures, and empty-directory `mkdir`/typed errors; desktop 103 → 125 at M28, 152 after M31/M32, **208 after S7b/M45 and 230 after S7c/M46**. S7b adds model tests for full backend search/grouping, templates, remote-name/required-field validation, secret masking, opt-in command display and confirmed-handoff invalidation; S7c adds sink tests for `0600`/`0700`, immutable generation backups (including two successive operations without truncation), automatic restore, rollback state, conflict refusal, sentinel redaction and adapter path pinning. S7a adds typed `config providers` parsing tests (10) plus `tests/live_schema_check.rs` (1) for adapter 91 → **102**; S7c adds 7 `app_owned.rs` tests for 102 → **109** overall (the live check runs when an installed rclone is available, with no real account). C5/M29 adds 7 `crates/catalog/tests/recent.rs` integration tests plus 1 unit test: ordering/fallback to `indexed_at`, bounded limit/truncation, empty index without row creation, cross-account ordering, tie-breaks, partial flags and the no-write/no-scan guarantee. W4E/M33 adds 10 adapter probe tests (81 → 91) for explicit features, unknown defaults, typed failures and managed `--config=`; O5/M31 adds mock gateway/account-state tests and M32 adds recent grouping/reducer tests. Catalog performance work is opt-in: the normal suite has the golden-recall and search-smoke tests, while the 1M benchmark is `#[ignore]` and 10k/100k measurements are local or nightly. Security sentinel tests run in the normal workspace test target. The credentials live-Keychain test uses a unique service and passes with an actionable blocked result on this machine; it needs no account or env var, but a real roundtrip is **not** available here (`-34018`).

## CI requirements

Current `.github/workflows/ci.yml` has two jobs:

- `mac-workspace` (macOS): `python3 scripts/check_scaffold.py`, `cargo fmt --all -- --check`, `cargo test --workspace`, `cargo clippy --workspace --all-targets -- -D warnings`, plus the ADR-0015 `--features keychain-oauth` desktop test and clippy. This is the only job that runs tests; the desktop, credentials, OAuth and the full workspace run here.
- `linux-check` (Ubuntu): `cargo check --all-targets` for `olyvo-domain`, `olyvo-journal`, `olyvo-rclone`, `olyvo-cli`, `olyvo-transfer`, `olyvo-catalog`, `olyvo-catalog-rclone` and `olyvo-oauth` — a portability type-check with no duplicate test or clippy run.

Requirements for new work:

- A test that covers the change must run in CI; merging while it is red is not allowed.
- **Known gap:** no test runs on Linux. The Ubuntu `linux-check` job only type-checks the eight portable crates, so a Linux-only runtime defect in them is not caught by CI; do not infer Linux behavior from a green run.
- No real accounts, no network OAuth, no user data. The live Keychain test tolerates a blocked environment and writes only to a unique test service; it does not prove the production entitlement path.
- A package job (Phase 5) builds the signed/notarized artifact; credentials stay in CI secrets and never in logs.

If a test cannot run (missing platform permission, no account), say which and why; do not mark it passed.

## Security development rules

1. Never print tokens, request/response bodies, `Authorization` headers, environment dumps or rclone stderr. Use `SecretString` (`Debug` → `<redacted>`), never `{:?}` a credential.
2. The UI holds account IDs, never tokens. Do not put a token in a view model, `SharedString`, journal, settings, catalog row or test snapshot.
3. Managed rclone calls use `env_clear()` + a whitelist, `--config=`, an absolute executable in release, and only a short-lived access token as the bearer credential. Google’s public desktop `client_secret` may be present because rclone requires it; no refresh token, no Microsoft/Dropbox client secret, and no bearer token in argv.
4. Never write the user’s `rclone.conf`, call `rclone config create/update` on their config, or enable RC. ADR-0012 (2026-11-17) approved the app-owned `~/Library/Application Support/Olyvo/rclone.conf` path (`0600`/`0700`, immutable generation backups, rollback, masked confirmations), and ADR-0013 (2026-11-20) extended it to controlled `rclone --config= authorize` (`RCLONE_*` stripped, null stdin/stderr, bounded stdout/timeout, kill+reap on cancel, non-interactive `config_refresh_token=false` write, FileVault/BitLocker guidance) for cross-platform macOS/Windows interactive OAuth (`Google Drive drive.readonly`, `OneDrive`, `Dropbox`). RC (`rcd`/rc endpoints), `sync`/`delete`/`purge`/`move`/overwrite, automatic rclone install, and logging secrets/stderr remain forbidden. `olyvo-credentials` keeps its Keychain-only crate boundary, and `ManagedRclone` retains cleared env + `--config=` isolation.
5. Catalog: opt-in only, metadata only, no content/hash/thumbnail, no network dependency, `0700`/`0600`, clear deletes DB/WAL/SHM and migration backups, logs contain no query/filename/path. The catalog stores a sparse `normalized_name` only when NFKC/lowercase changes the basename; it is not a second display name (ADR-0010 addendum).
6. Data directory: use the shared `ensure_data_dir()`/`ensure_private_file_mode()` (`0700`/`0600`); do not copy the old default-umask pattern. Catalog uses crate-local helpers with the same invariant. `settings.txt` still follows the umask and is a known open item.
7. New dependencies need approval (see `docs/DECISIONS.md`; the minimal set was approved 2026-11-15 and now includes `unicode-normalization`; additional packages are not). A crate being present transitively in `Cargo.lock` is not approval.
8. Journal `item_finished` checkpoints carry only destination-relative path/status/verification/time: no size, content, credentials or provider output. A checkpoint never completes a run; only `finished` is terminal, and a checkpoint append failure must be reported rather than faked.
9. Add a sentinel-token test for every surface that could render or persist account data.

## Testing notes

- `cargo test --workspace` needs no accounts and no network; it covers domain invariants including the receipt/error-template model (R1A), the journal (format/rotation/locking/permissions/folding/corruption, `item_finished` checkpoints), the adapter (argv/exit codes/cancellation/streaming, `StreamingOptions`, non-destructive `mkdir`, managed env allowlist, S7a typed schema parsing, S7c app-owned argv/path pinning, plus a live-schema check when rclone is installed), the transfer engine (fake backend/checkpoints), the desktop `TransferService` (dialog-drop survival, per-item progress, cancel-after-reap, half-copied-folder retry, ≥1 Hz elapsed, unknown sizes, journal failure before write), the U5 receipt/failure surface (capability-derived verification labels, partial/unstarted rows, no fake completion, unified failure template, typed local journal failures) and empty-directory `mkdir`, the W4E adapter capability probe (explicit fields, conservative defaults, typed failures), the catalog (fake `ListingSource`, read-only status, C5 `recent_files` ordering/flags/no-write tests), M32's recent grouping/revalidation, O5's mock gateways and account-state rules, the catalog-rclone shell shim, credentials (in-memory fake + Keychain attribute/query construction), OAuth mock HTTP, the oauth-spike helpers, and desktop logic: the pure `SessionState` reducer (routes, history, selection, filter/sort, 10k rows, inspector/dock state, stale results), the Browse `EchoTracker` regressions, and window-preference parsing. M26 adds `CatalogService` tests with a fake `ListingSource` (no listing or database before opt-in, progress, cancel, search never lists, clear, persisted scan-error retention, Debug/no-log privacy), the pure `index_model`/`search_model` rules, and reducer search/debounce/reveal/clear tests.
- The copy-ordering test uses a temporary shell shim in place of rclone (`RcloneClient::with_executable`), so it works on any machine with `/bin/sh`.
- Transfer tests (`crates/transfer/tests/`) use the fake backend in `tests/support/mod.rs` and a temporary journal. They assert `started` is on disk before the first remote call, a half-copied folder retries only unconfirmed files, cancellation stops writes, a corrupt journal is never auto-resumed, per-item checkpoint failures are reported without faking completion, and a journal failure before the first write performs zero backend calls.
- Catalog tests (73 total: 30 unit + 43 integration under `crates/catalog/tests/`) use a fake `ListingSource` and temporary data directories. `golden_recall` compares bigram recall against `LIKE` on a fixed 200-name set; `scan_lifecycle` covers opt-in, generation cleanup, refresh limits/failures, startup `partial`, disconnect cleanup and clear; `status` covers a missing/corrupt DB, mixed account scan states, enabled/partial/stale and the read-only/no-write guarantee; `permissions` is Unix-only. `crates/catalog-rclone/tests/` adds 36 tests over a fake rclone shell shim (stream, cancel, exit codes, malformed/truncated/oversized lines, directory filtering, `--files-only --no-mimetype`).
- Credentials tests (`crates/credentials/src`) cover the in-memory store (save/load/delete/list/probe, isolation, redaction, no file IO), the Keychain add/query dictionaries and security attributes, schema-1 closure, and a live-Keychain test that accepts an actionable blocked result (`-34018`) **or** a full roundtrip. The live test writes only to a unique `com.olyvo.credentials.test.*` service and removes its own item; it does not prove the production entitlement path. The oauth-spike tests (13) cover report/signing/Keychain-step formatting; they do not call a provider.
- OAuth tests (`crates/oauth`, 68) are offline mock-HTTP tests: RFC 7636 vector, state/Host/path rejection, timeout, token endpoint errors, refresh rotation/retention, `invalid_grant`, revoke. They do not contact a provider or use real client IDs.
- Adapter managed tests (32 of the 109; the remaining 77 cover argv/streaming/name parsing/mkdir, the W4E backend-feature probe, and S7a's typed `config providers`/S7c's pinned app-owned argv, including `StreamingOptions` pinned in both the plain and managed paths) use a shell shim to assert the exact allowlisted env, no refresh token, token/secret-free argv, `--config=`, expiry errors before spawn and null stdio.
- The 1M benchmark is `#[ignore]` and must be run explicitly in release: `cargo test --release -p olyvo-catalog --test benchmark_1m -- --ignored --nocapture`. It is not part of `cargo test --workspace` and is not run by CI. Record the machine, SQLite version, dataset seed and date when quoting numbers.
- Known pitfall: files that glob-import the Kit (`use gpui_kit::*;`) must not host a `mod tests` with `use super::*;` — GPUI’s re-exported `test` macro shadows `#[test]` and the compiler reports a recursion-limit error. Put such tests in their own module file with explicit imports (see `apps/desktop/src/transfers_tests.rs`).
- Enabling `gpui-kit/test-support` for headless UI tests still fails dependency resolution after the 0.13.0 upgrade: `gpui-pre 0.3.16` requires `gpui-pre-bench-metrics =0.3.16`, which is not published (crates.io stops at 0.3.12). Re-check after a Kit/GPUI release; do not downgrade for the app just to run tests. Until then, UI acceptance needs on-screen observation.
- GUI verification needs a human or a machine with screen-recording permission. Without it, report the window as present via the CoreGraphics window list and **do not** claim the content was observed. The W5A single-window shell, W3 transfer service, U5 receipt/failure dialogs, C3/U3 search/index UI, O5 onboarding seam, M32 Recent wiring and S7a–S7c config path are merged, but the 2026-11-16 docs passes observed only the collapsed transfer dock's presence: Cmd/Shift-click, Shift+arrow, Cmd+A, sort-with-selection, double-click, filter, the copy dialog, the two-pane toggle, the inspector, Cmd-K, the Home/Search/Recent/index controls and search actions, onboarding/account cards, the Recent index list, and dock expand/cancel/retry/receipt/GUI progress remain unverified on screen. **On 2026-11-17 the Accounts page's universal Add Cloud entry, full backend list (71 on this machine), `webdav` search filtering to one item, WebDAV schema form and safety/target notices were observed**; a full real-credential write → Browse flow was not and needs a human test with real credentials. The OAuth/Keychain result is a command-line spike plus a mock UI seam, not a GUI or credential flow.
- Fault injection is part of acceptance for transfer work: kill during copy, network drop, quota, revoked token, corrupted journal line, unwritable journal, half-copied folder. Engine/service tests cover the journal, dialog-drop, cancel/reap and half-copied-folder cases with a fake backend; real-provider fault injection remains R4.

## Local data

Resolved by `olyvo_journal::default_data_dir()`:

| Path | Contents | Permissions |
| --- | --- | --- |
| `transfers.jsonl` | Append-only copy journal: run ids, paths, item names/kinds/statuses, timestamps. Starts with `{"olyvo_journal":1}`. No contents or credentials. | `0600` (implemented; existing modes corrected on open) |
| `transfers.jsonl.1`, `.2` | Rotated segments, 1 MiB rotation, two retained. Active runs are carried into the new current file before rotation. | `0600` |
| `transfers.jsonl.lock` | Exclusive append lock; no data. | `0600` |
| `settings.txt` | Theme mode only. | follows the umask (open item; target `0600`) |
| `window.txt` | Window width/height and last route (W5A/M11); no credentials. | follows the umask (open item; target `0600`) |
| `saved_searches.json` | Up to 12 explicitly saved search titles/queries; ordinary history stays memory-only. | `0600`, atomic sibling rename in `0700` directory |
| `catalog.sqlite3` (+`-wal`, `-shm`) | Opt-in filename index (wired through `CatalogService`, C3/U3/M26; read-only `recent_files` query C5/M29, consumed by Home/Recent via M32 with journal records kept separate). Migration backups `catalog.sqlite3.backup-*` may appear during an upgrade. | `0600`, directory `0700` |
| `rclone.conf` (+ `rclone.conf.olyvo-backup.<n>`) | App-owned generic remote config (`0600`, ADR-0012/S7c) and immutable generation backups (`0600`); never the user's config. Secrets are plaintext and may appear in argv. | `0600`, directory `0700` |

The directory itself is `0700` once the journal opens (`olyvo_journal::ensure_data_dir()`). Delete the directory to reset settings/history/index; nothing on any remote changes.

Credentials are **not files**: `olyvo-credentials` stores the refresh token and metadata in macOS data-protection Keychain items (service `com.olyvo.credentials`, account `<provider>:<account_id>`, `AfterFirstUnlockThisDeviceOnly`, non-synchronizable, default access group). The in-memory fake is test-only. Uninstalling does not remove Keychain items; use “disconnect” before uninstalling. A real Keychain roundtrip cannot run without a signed build/provisioning profile and is BLOCKED (`-34018`) on this machine.

## Troubleshooting

- `rclone executable not found`: install it and verify `rclone version`; release builds use a bundled absolute path.
- No configured remotes and you want a new one: use the desktop Accounts → universal Add Cloud form (all installed backends, schema-driven fields, masked secrets, confirmation); a terminal `rclone config` is optional only for managing remotes outside Olyvo. O5/M31 provides an onboarding UI with mock gateways, but real OAuth/Keychain wiring is BLOCKED (`-34018`) and no browser flow or account creation is available there.
- A config write shows `ProbeFailed`: the entry was written, but no live probe succeeded, so it is not displayed as connected. Check the backend values/network and retry the connection; the app-owned config and its backup are preserved.
- GPUI compilation error: check Rust, native libraries, the pinned Kit, and compare the official example.
- A remote name with spaces/`+`/`@` used to fail the whole list: fixed in the adapter on 2026-11-16 (P0-2). If it recurs, file a bug with the adapter’s row-count output; do not rename the user’s remote as a workaround.
- Keychain error in a `cargo run` binary (`errSecMissingEntitlement -34018`): the data-protection Keychain needs a signed app bundle with a matching provisioning profile. `probe_write` surfaces this before the browser flow; use the in-memory fake for tests, never a token file.
- GUI shows an error after account selection: run the equivalent `rclone lsjson --max-depth 1 remote:` with a **test** account; never share unredacted output or logs.
- Catalog `NotOptedIn`: enabling the database is not enough; both global indexing and the account flag must be on. The Home route has the global switch, per-account switches and scan/cancel/disable/clear controls (C3/U3/M26); a search issued while a scan runs waits for the scan to finish.
- Recent has two sources: M32 consumes C5/M29's read-only `recent_files` query with `partial`/`stale`/`truncated` flags and live revalidation for reveal/copy; local journal copy records remain a separate section. Never merge them into one fabricated timeline.
- Catalog `InvalidAccount` for an imported remote name with spaces/`+`/`@`/non-ASCII: `CloudPath` still rejects those names, so only managed `olyvo_<provider>_<id>` names are addressable. Do not rename the user’s remote as a workaround; this is a domain-name grammar follow-up.
- Managed copy to an imported rclone destination: rejected by `ManagedRclone` with `ManagedError::UnknownRemote`; managed copy only targets managed remotes in the session.
- Catalog `UnsupportedVersion`/`Schema`: the file was written by a newer schema or is not an Olyvo catalog. Do not delete a user’s file automatically; report the path and ask.
- Credentials `UnsupportedSchema`: a newer or older schema number was found; the store rejects it instead of guessing. Do not delete the Keychain item automatically; report it and require an explicit migration.

## Signing, packaging and distribution (R3)

`scripts/package_macos.sh` assembles the bundle; `OLYVO_BUILD_DMG=1` adds a disk image.

| Artefact | How | Notes |
| --- | --- | --- |
| `Olyvo.app` | `scripts/package_macos.sh` | ~22 MiB; no bundled rclone (ADR-0017); `Info.plist`, optional icon, SBOM |
| `Olyvo-<version>-<arch>.dmg` | `OLYVO_BUILD_DMG=1 scripts/package_macos.sh` | contains `Olyvo.app` and an `/Applications` symlink; a `.dmg.sha256` is written next to it |
| bundled legacy (not for release) | `OLYVO_BUNDLE_RCLONE=1 scripts/package_macos.sh` | opt-in only; ADR-0017 says releases must not bundle rclone |
| signed build | `OLYVO_CODESIGN_IDENTITY="Developer ID Application: …"` | app and DMG are signed; with `OLYVO_NOTARY_PROFILE` the DMG is notarized and stapled |
| unsigned build | default | the script prints `signature: NONE` and says Gatekeeper will block a double-click; local testing only |

Default Cargo feature audit (2026-11-27): `olyvo-desktop` is the only workspace
crate that declares features, with `default = []`; `keychain-oauth` remains an
explicit opt-in for the credentials/OAuth boundary. Every other workspace crate
uses Cargo's implicit empty default feature set. No redundant default feature is
enabled.

Release measurements on this macOS/arm64 machine (2026-11-27; `lto = "fat"`,
`codegen-units = 1`, `strip = "symbols"`, `opt-level = "s"`):

| Artefact | Exact bytes | Decimal MB |
| --- | --- | --- |
| `olyvo-desktop` | **18,622,432** | **18.622** |
| `Olyvo.app` (full, bundled rclone v1.76.0) | **107,971,389** | **107.971** |
| `Olyvo-0.1.0-arm64.dmg` (full) | **44,315,080** | **44.315** |
| `Olyvo.app` (lite) | **18,958,500** | **18.959** |
| `Olyvo-0.1.0-arm64-lite.dmg` | **8,976,217** | **8.976** |
| `olyvo.icns` | **260,083** | **0.260** |

The release 1M benchmark scanned at **54,308 rows/s**; its slowest Chinese query
p95 was **71.331 ms** for `会议` (budget **120 ms**). The package script now
prints exact-byte/MB summaries and non-fatal regression warnings when the binary
exceeds **22 MB** or the icon exceeds **400 KB**.

`Contents/Resources/licenses/rclone-LICENSE` is now populated from Homebrew's
`Cellar` copy; the script used to look only next to the linked binary, which is
why the directory was empty.

- Olyvo does not bundle rclone (ADR-0017). `crates/rclone-adapter/src/discovery.rs` resolves the user's local rclone from PATH, then `/opt/homebrew/bin/rclone` / `/usr/local/bin/rclone` (Homebrew symlinks accepted), and the `>= 1.76.0` floor is checked at startup. Settings → 存储配置与诊断 offers Homebrew install/upgrade when missing or outdated.
- `hdiutil` prints deprecation warnings on recent macOS; the image is still created, mounts and contains the symlink. Re-verify after a macOS update.
- Human approval is required before distributing a signed build (see `docs/DECISIONS.md`).

### Clean macOS account: install, first run, uninstall

1. **Install** — copy the `.dmg` over, double-click it (signed build) or `hdiutil attach <file.dmg>` for a local test build, then drag `Olyvo.app` into `/Applications`. Never run it from the mounted volume: it disappears on eject.
2. **First run** — a clean account has no rclone; the app shows the install guidance instead of a bundled copy. With a local rclone installed (PATH or `/opt/homebrew/bin`, `>=1.76.0`) the live probe should pass.
3. **Smoke test** — connect one account, browse one folder, run `⌘K`, quit with `⌘Q`. `window.txt` in the data directory must record the last route.
4. **Uninstall** — quit the app, then `disconnect` each account from inside the app *before* deleting it (Keychain items survive deleting the bundle), remove `/Applications/Olyvo.app`, then delete `~/Library/Application Support/olyvo` (journal, settings, index, app-owned `rclone.conf`).
5. **Residue check** — `ls "~/Library/Application Support/olyvo"` must fail, and `security find-generic-password -s com.olyvo.credentials` (metadata only, no `-w`) must find nothing. Deleting any of this never touches a remote; it only forgets local history.
