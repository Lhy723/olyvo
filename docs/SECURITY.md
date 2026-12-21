# Security / privacy / data-loss contract

This is a file-management product. The biggest failure is not a crash: it is silently corrupting, exposing or deleting user data.

Status: contract for the 2026-11-15 reset (ADRs 0007–0011), updated 2026-11-17 with the implemented ADR-0012 app-owned-config exception (S7a/M44, S7b/M45, S7c/M46 merged on `82482d6`). “Planned” means designed but **not implemented**. Do not describe a planned control as present; likewise, do not describe the merged config writer as planned.

## Threat model and boundary

Olyvo protects:

- **Remote file data** from silent overwrite, deletion or truncation by Olyvo.
- **Long-lived refresh tokens** from disk theft, other apps and other users, by storing them only in the macOS data-protection Keychain.
- **Short-lived access tokens for OAuth-managed accounts** by minimizing their lifetime and scope and never putting them in argv, logs, the journal or the UI. (The approved generic-config path can persist other backend secrets in argv and a plaintext file, but never an OAuth access/refresh token.) The separately approved generic-config path (ADR-0012) deliberately accepts that rclone config secrets enter argv/`ps` and a plaintext app-owned file; that is an explicit exception, not a general relaxation.
- **Filename metadata** in the catalog by local-only storage, opt-in defaults, restrictive permissions and one-action deletion.
- **The app-owned generic config** (ADR-0012, approved 2026-11-17) from the user’s own rclone config by using only `~/Library/Application Support/Olyvo/rclone.conf` (`0600`), never reading or modifying `~/.config/rclone/rclone.conf` or another user-managed config.

Olyvo does **not** protect against a compromised same-user session. A malicious process running as the user can read Olyvo's memory, attach to it, or read a child’s environment (`ps -E` works for same-user processes). Keychain protects data at rest and isolates other apps/users; it does not make a live process invulnerable. Crash dumps and swap are a residual risk that cannot be fully controlled from the app. Do not overpromise “the token cannot leak”.

## ADR-0012 exception — implemented app-owned rclone config (merged 2026-11-17)

The owner explicitly chose route A after the M41 survey and approved three exceptions: (1) accept that rclone config secrets can enter argv and be visible to same-user `ps`, that an app-owned `rclone.conf` persists secrets in plaintext, and that a backup may retain an older secret; (2) use only `~/Library/Application Support/Olyvo/rclone.conf`, `0600` in the `0700` Olyvo data directory, and never read, write, rename or back up the user’s `~/.config/rclone/rclone.conf` (or a config selected by `RCLONE_CONFIG`); (3) allow the user to display and copy the complete command including secrets. Exception (3) is an explicit user choice with a warning about clipboard/screen exposure — it does **not** authorize logging argv/env, stderr or a diagnostic export, or placing secrets in the UI state, journal, settings, catalog or tests.

Implemented controls (S7a/M44 `d036278`, S7b/M45 `28ce8cc`, S7c/M46 `82482d6`):

- The confirmation page names the target file/remote/backend and lists non-sensitive fields; `Sensitive=true`/`IsPassword=true` fields (tokens, client secrets, passwords, access keys) appear only as **已设置 / set**, never as values or partial values. The exposure warning is shown before the full command can be revealed or copied, and neither happens automatically.
- The confirmation explains plaintext storage, argv/`ps` exposure and retained backups; writing requires an explicit action. Before a change the sink creates a new immutable `0600` generation snapshot (`rclone.conf.olyvo-backup.<n>`, never truncated) in the same app-owned directory. A failed backup aborts the write; a failed write or probe restores that exact snapshot and reports failure honestly. A user-confirmed rollback restores the newest snapshot; an absent/unreadable backup is reported as such. The user’s config is never touched.
- Schema metadata comes from `rclone config providers` as typed, masked data; `Required` is not treated as an authentication requirement. No secret is accepted through a schema form for OAuth: no token receipt, no `rclone authorize`, no provider registration, new client ID/secret or new scope under this approval.
- The managed OAuth path is unchanged and remains the default: cleared child environment, `RCLONE_CONFIG_OLYVO_*`, short-lived access token and `--config=` memory-only config. A config-file remote is never presented as an Olyvo-managed account, and “connected” still requires a live probe.

**Still forbidden under ADR-0012 / ADR-0013 / ADR-0014:** rclone RC (equivalent to shell access; `config/dump` exposes credentials); `sync`, `delete`, `purge`, cross-remote `move`, and unguarded overwrite; automatic rclone install/upgrade; any read/write of the user’s config; telemetry; and collecting provider secrets/stderr into logs, `Debug` output, the journal, catalog, settings or diagnostic exports. Cross-cloud copy stays `copy`/`copyto` with `--ignore-existing` and the existing approval/journal rules.

## ADR-0014 exception — Safe same-directory rename & optimistic-locking edit write-back (2026-11-21)

By explicit owner decision (Option A) on 2026-11-21:

- **Controlled `rclone moveto` (`SafeRename`):** Restricted strictly to single-level same-remote, same-parent path renames (`--no-traverse`). Before spawning `moveto`, the desktop performs a fresh live `lsjson` collision check (blocking existing exact or case-insensitive collisions on case-insensitive backends) and probes `Features.DirMove` so directory renames on non-atomic backends require explicit risk acknowledgement.
- **Controlled `copyto` write-back (`SafeEditWriteBack`):** Allowed only inside `PreviewSheet`'s in-app editor for loaded text/code (`<= 512 KiB`) after saving a local `0600` `.olyvo-edit-backup` snapshot in a `0700` directory and confirming via a fresh live `lsjson` check that `(size, modified_at)` match the baseline captured when the file was loaded. Any external modification aborts write-back with zero overwrite and guides the user to save under a non-conflicting new name or discard while preserving the local backup.
- **Durable audit trail:** Both `SafeRename` and `SafeEditWriteBack` flush `Started` to `transfers.jsonl` before mutating remote state and append `Finished` on completion/failure.
- **Google Drive scopes in Quick OAuth:** New Google Drive connections default to full `drive` scope (“完整读写（推荐）”) so browse, copy-to-Drive, folder creation, guarded rename and edit write-back work out of the box. Users can still choose `drive.readonly` (“仅浏览（安全）”) or `drive.file` (“受限写入”) explicitly. Olyvo still forbids delete/move/overwrite in argv/code; scope is not the safety boundary.

## ADR-0013 exception — cross-platform app-owned `rclone authorize` OAuth (2026-11-20)

By explicit owner decision on 2026-11-20, interactive desktop Quick OAuth (`Google Drive` with the selected `drive` / `drive.file` / `drive.readonly` scope, `OneDrive`, `Dropbox`) routes through `AppOwnedRclone` and `ConfigSink` into the app-owned `0600` `rclone.conf` (`~/Library/Application Support/Olyvo/rclone.conf` on macOS, `%APPDATA%\Olyvo\rclone.conf` on Windows) across both platforms without per-launch password prompts or Apple provisioning entitlements (`-34018`):

- **Authorization hardening:** `rclone --config= authorize` strips all inherited `RCLONE_*` environment variables (`isolate_config_environment`), uses `stdin=null`/`stderr=null`, inserts `--` before positional `<backend> [client_id client_secret]` arguments, bounds stdout (`128 KiB`) and time (`180s`), and kills/reaps the child immediately on UI cancel or `SessionStore` drop.
- **Token hygiene and atomic rollback:** stdout is validated to a compact single-line JSON `AuthorizedToken` (`Debug`/`Display` `<redacted>`, non-`Clone`, zeroized on drop). Remote creation and re-authorization run `rclone config create/update --non-interactive` with `config_refresh_token=false` (bounded `--continue` loop refusing interactive auth loops), snapshot an immutable `0600` backup (`rclone.conf.olyvo-backup.<n>`) beforehand, restore or remove partial files on error, enforce `0600` file mode, and gate "connected" on a live `lsjson --max-depth 1` probe.
- **Preserved crate boundary:** `crates/credentials` continues to enforce `no plaintext fallback` (verified by `scripts/check_scaffold.py` and its Keychain unit tests); the app-owned config sink operates purely in `crates/rclone-adapter` (`app_owned.rs`) + `apps/desktop` (`app_owned_config.rs`), which never store OAuth secrets inside `Settings`, `Journal`, `Catalog`, or `SessionState`.
- **Pre-auth user disclosure:** Quick OAuth surfaces plaintext `0600` storage notices and recommends enabling OS full-disk encryption (FileVault on macOS, BitLocker on Windows) alongside the copy-only (`--ignore-existing`) boundary before launching the browser.

**Residual risk and user responsibility:** a same-user process can inspect argv via `ps` and read the plaintext file while it exists; clipboard managers, screen sharing and backups can retain a revealed/copied command; a `0600` backup or a filesystem snapshot can preserve an older secret after rotation. The UI states this before the write. FileVault guidance applies, but no encryption claim is made. Any encrypted/keychain-backed secret store or non-macOS store needs a separate ADR/approval.

## Current state (2026-11-15)

Copy-only writes are wired (T05 + T05b): the desktop can copy selected items into the other pane. Copy uses `rclone copy`/`copyto` with `--ignore-existing` only — it never overwrites, deletes or moves; every execution starts from a confirmation dialog that lists exact source/target/items and the skip policy; the job is cancellable and verified by destination presence/size.

Every run is journaled to `transfers.jsonl` in the per-user data directory:

- A `started` record is flushed to disk **before** the first remote write. If it cannot be written, the copy does not start — no untracked remote write is allowed.
- A `finished` record carries the terminal state, per-item status and verification issues.
- Per-item `item_finished` checkpoints are additive under format v1 and carry only destination-relative path, status, verification level and time. They never complete a run; only `finished` does. Consistent repeats are counted as duplicates, not as untrusted records.
- The journal holds names, item kinds and statuses only: no contents, sizes, credentials or rclone output. It is plain text readable by the local user; deleting it only clears the history.
- A run that ends without a `finished` record (crash, force quit, power loss) is shown as 已中断 after restart. Retrying reopens the confirmation dialog and still never overwrites.
- Unparseable or untrustworthy records are counted and skipped; a partial journal never blocks the readable remainder.

**Credential storage is implemented (W6/M13 + O3/M18); the live Keychain path is not verified.** `crates/credentials` stores refresh tokens only in the macOS data-protection Keychain; access tokens exist only in process memory and the managed child environment and are never persisted. On this Mac a real `SecItemAdd` with `kSecUseDataProtectionKeychain=true` returns `errSecMissingEntitlement (-34018)` without a provisioning profile; the in-memory fake, attribute/query construction and schema tests pass. Onboarding must gate on `probe_write()` and must not claim credential storage works until a signed build round-trips.

Known defects/gaps that must not be mistaken for compliance:

- The journal directory, `transfers.jsonl`, rotated segments and `.lock` are `0700`/`0600` (W1B, implemented). `settings.txt` and `window.txt` are still written with `fs::write` and follow the umask; F4 is partially open.
- W3/M21 merged the per-file service path into the desktop: `TransferService` owns the task, consumes the engine's per-item checkpoints/progress and reports cancel only after kill+reap; folder retry is per file at the service level. U5/M28 added the dock's capability-derived per-file receipt (partial artifacts, unstarted/failed rows, no fake 100%) and the unified failure panel shared with Search; retry still reopens the approval dialog. Planned empty directories use W4D's non-destructive `mkdir` and are receipted as unverified. **Only the collapsed dock's presence was observed on screen:** cancel/retry/receipt/GUI progress are unobserved, so P0-1/P0-3/P0-4 are code-addressed but not screen-closed.
- CI runs all tests (journal, desktop, adapter, credentials, OAuth, transfer, catalog) and workspace clippy on the macOS `mac-workspace` job; the Ubuntu `linux-check` job only type-checks the platform-independent crates (`cargo check --all-targets`), so no Linux runtime test runs in CI.
- Hash verification is implemented in the engine when the backend advertises a hash, and U5/M28's receipt labels SHA-256 only on that advertised capability (otherwise `verified — size` or `copied — unverified`). W4E/M33 merged a read-only adapter probe for `rclone backend features`, but the desktop still uses declared capabilities until M35; no real-provider hash probe has been run, so do not describe the app as hash-verified against a live account. MD5 is a capability flag, never hash-verification evidence.
- The Keychain path is unverified on real hardware (`-34018`). O5/M31 merged an onboarding UI with explicitly labelled mock gateways: the credential gate reports the blocked status and the browser gateway reports unavailability; it writes no Keychain item, opens no browser and creates no account. Real OAuth/Keychain wiring remains blocked until a signed build with the data-protection entitlement/profile is available.
- Managed copy only targets managed remotes in the session; an imported rclone destination is rejected. Catalog can only address managed `olyvo_` names until the domain remote-name grammar accepts imported names.

## Token model (storage/protocol implemented, ADR-0009; onboarding not)

### Storage

- **Refresh token + metadata only** in the macOS data-protection Keychain: `kSecClassGenericPassword`, service `com.olyvo.credentials`, account `<provider>:<account_id>`, `kSecUseDataProtectionKeychain=true`, `kSecAttrAccessibleAfterFirstUnlockThisDeviceOnly`, not synchronizable, default access group, no biometric access control in v1.
- **No access token at rest.** It is refreshed into memory 10 minutes before expiry; there is no “1-hour copy” in the Keychain.
- Value is versioned JSON (`schema:1`, provider, stable account id, email for display, refresh token, scopes, client id, provider extras, timestamps). OneDrive extras include `drive_id`/`drive_type`; Google/Dropbox keep their client id. Schema 1 is **closed**: unknown fields and unknown/older schema numbers are rejected before payload parsing; a future layout needs a schema bump and explicit migration.
- Write path: `SecItemUpdate`, then `SecItemAdd` on `errSecItemNotFound`, update on duplicate. `probe_write()` add+deletes a disposable non-secret item under `<service>.write-probe` before the browser flow. Read with `kSecMatchLimitOne` + `kSecReturnData`; `list` requests attributes only and never the secret. Delete is idempotent on `errSecItemNotFound`.
- **No plaintext fallback, ever.** `errSecMissingEntitlement` (unsigned or unbundled build) or an unavailable Keychain fails the account flow with “install the signed build / this system cannot store credentials securely”. Do not write a token file, environment file or settings entry.
- Non-macOS platforms return “not supported on this platform yet” until a platform credential store (DPAPI/libsecret) is approved. No temporary plaintext store.

### Injection into rclone

The only **bearer credential** that crosses into the child process is the short-lived access token. Google’s public desktop `client_secret` may also be present because rclone’s Drive backend requires it; it is not a bearer credential and is not treated as a security boundary. Microsoft/Dropbox client secrets and every refresh token never enter the child environment or argv.

This is implemented in `crates/rclone-adapter/src/managed.rs` (O4/M20): `ManagedEnvBuilder` clears the environment and emits exactly `PATH`/`HOME`/`TMPDIR` plus generated `RCLONE_CONFIG_OLYVO_*`; the token JSON contains only `access_token`/`token_type`/`expiry`; missing or soon-expiring tokens return typed errors before spawn; the adapter has no refresh code and cannot represent a refresh token; Google is the only provider whose optional public desktop client secret is accepted. Managed copy targets only managed remotes in the session; imported rclone destinations are a gap. Adapter tests 69 (24 new) cover the exact env, token-free argv and no config-file writes.

```
argv: <absolute-rclone> <subcommand> <source> <dest> --ignore-existing --stats=0 --config=
env:  PATH=/usr/bin:/bin  HOME=<user home>  TMPDIR=<tmp>
      RCLONE_CONFIG_OLYVO_<P>_<ID>_TYPE=drive|onedrive|dropbox
      RCLONE_CONFIG_OLYVO_<P>_<ID>_TOKEN={"access_token":"…","token_type":"Bearer","expiry":"<RFC3339>"}
      RCLONE_CONFIG_OLYVO_<P>_<ID>_CLIENT_ID=<public client id>
      RCLONE_CONFIG_OLYVO_<P>_<ID>_CLIENT_SECRET=<Google only; non-secret by design>
      RCLONE_CONFIG_OLYVO_<P>_<ID>_DRIVE_ID=<OneDrive only>
      RCLONE_CONFIG_OLYVO_<P>_<ID>_DRIVE_TYPE=<OneDrive only>
```

Rules:

- `env_clear()` then an explicit allowlist. Never inherit `RCLONE_CONFIG_PASS`, arbitrary `RCLONE_*` variables or the user's remotes.
- `--config=` (empty) or `--config /dev/null` makes rclone's config memory-only; the child sees only the env-defined managed remote. Never pass `--config <path>` to a file containing managed OAuth tokens. The ADR-0012 app-owned file is a separate generic-config capability and must never be used to persist managed-account tokens.
- Use a real expiry (now + `expires_in` − 60 s). A fake far-future expiry produces opaque 401s after real expiry.
- No refresh token, no Microsoft/Dropbox client secret, and no bearer token in argv. Google’s public desktop `client_secret` may be present because rclone’s Drive backend requires it; it is not a bearer credential and is not treated as a security boundary.
- Release builds resolve the user's local rclone from PATH or the well-known macOS install dirs (`/opt/homebrew/bin`, `/usr/local/bin`), with a `>=1.76.0` version check; Homebrew symlinks are accepted. Olyvo never bundles or overwrites the user's rclone (ADR-0017). A hijacked rclone inherits the access token.
- Never parse stderr. Copy stdout/stderr are null; probe commands read stdout only. Error classification uses exit code + local token state, not stderr text.
- Never invoke `rclone config create/update`, `rclone authorize`, or the RC server on the user's behalf. The RC API is equivalent to shell access; `config/dump` exposes credentials; it is excluded. **ADR-0012 (2026-11-17)** permits writes only to the app-owned Olyvo config under the confirmation/masking/backup rules above; it is implemented by S7a/M44, S7b/M45 and S7c/M46. The generic config form itself writes nothing until the explicit confirm action, and the sink uses a pinned app-owned `--config=` path only. `rclone authorize` and provider registration remain forbidden; Homebrew-mediated rclone install/upgrade is allowed by ADR-0017, but Olyvo never edits Homebrew-managed files.

### Refresh, rotation, revocation

- Single-flight refresh per account; no two background tasks may rotate the same refresh token.
- Persist the new refresh token **before** using the new access token. Microsoft always rotates; Google/Dropbox keep the previous value if the response omits one. If the Keychain write fails, keep the new token in memory for the current operation and tell the user “credentials could not be saved; you may need to sign in again” — never silently drop a rotated token.
- `invalid_grant` / `access_denied` → “needs re-authorization”; do not loop. Network errors are retryable. Missing scope names the disabled capability. Expired access token → refresh once, then re-authorize.
- Disconnect: delete the Keychain entry first, then best-effort revoke (Google `POST /revoke` with the token in the body; Dropbox `POST /2/auth/token/revoke`; Microsoft has no confirmed per-app revoke endpoint — delete locally and link the user to the provider's privacy page). Then delete account metadata and its index rows. Uninstalling does not remove Keychain items; the UI/README says so.
- Re-authorization that returns a different stable account id creates a new account; it must never overwrite another account's credential.

### Logging and memory hygiene

- `SecretString` (`Debug`/`Display` → `<redacted>`, no `Clone`/`Serialize`, `expose()` only at the boundary, `zeroize` on drop) is the only way to carry a token.
- Never log request/response bodies, headers, `Authorization`, token JSON, environment dumps, `Command` debug output, or full stderr. Never `{:?}` a credential struct.
- No token, email or account id in the journal, `settings.txt`, catalog rows or UI strings beyond the account display model. Remote names are opaque; emails never enter remote names or paths, because journal paths persist.
- Panic hook prints only the location, not the payload; `setrlimit(RLIMIT_CORE, 0)` best-effort on Unix. Crash reports are residual risk.
- UI view-model test: construct a sentinel token, render every account/search/transfer surface, assert no rendered string contains the sentinel.

## Catalog privacy (wired through `CatalogService` in C3/U3/M26; read-only `recent_files` in C5/M29; ADR-0010)

- **Default off**, globally and per account. The catalog enforces this itself: `meta.indexing_enabled` and `accounts.enabled` both start at 0 and a scan/refresh returns `NotOptedIn` before touching the listing source. The privacy-note UI is built: Home shows the opt-in CTA and per-account switches, and warns that enabling the index is required before any listing. The desktop `CatalogService` creates the database only for an explicit opt-in or a clear; every status refresh first calls `read_status` (which never creates anything) and, when a database already exists, opens it to read per-account rows — that open may apply a pending migration or mark an interrupted scan as partial. A user who never opted in never gets a database.
- **Metadata only:** remote-relative path (name derived from basename), kind, size, modified time, indexed time, generation. M32 consumes this index through `recent_files` on Home/Recent, shown separately from journal copy records with `truncated`/`partial`/`stale` flags; queries and filenames are not logged. It also stores a **sparse `normalized_name`** only when NFKC+lowercase changes the basename (a search key for the bounded `LIKE` fallback, not a second display name). No contents, hashes, MIME, thumbnails, OCR, query history or annotations. C5/M29's `recent_files` reads these existing rows through the read-only `query_only` connection; it never creates rows, starts a scan/refresh or contacts a provider, and its `Debug` output carries lengths/counts only.
- **Local only:** `olyvo-catalog` has no network dependency; `cargo tree -p olyvo-catalog -e normal` is `rusqlite` + `unicode-normalization` and their transitive deps, and `scripts/check_scaffold.py` rejects network/TLS/rclone/GPUI dependencies or imports there. No telemetry, no crash reporting, no third-party sharing. Paths are treated as sensitive.
- **Permissions:** data directory `0700`; create `catalog.sqlite3` with `0600` before SQLite opens it, so `-wal`/`-shm` inherit it; harden existing modes on open. The catalog uses crate-local helpers with the same invariant as the journal.
- **Logs:** only counts, durations and a `CatalogErrorKind`; never query text, filenames, paths or rclone stderr. CLI output is aggregate only; a diagnostic export is explicit, redacted and reviewed. The M26 desktop modules have a source-level test that rejects `println!`/`eprintln!`/`dbg!`/`tracing`/`log` output, and `CatalogEvent`/`IndexSnapshot`/`SearchResults` Debug output carries counts and enum tokens only.
- **Clear:** “clear index” deletes `catalog.sqlite3`, `-wal`, `-shm`, the rollback journal and migration backups, then recreates an empty `0600` database. A mere `DELETE` + checkpoint leaves recoverable pages even with `secure_delete=ON`; if deletion of the files fails, report the path/permission/holder and do not claim the data is gone.
- **Disconnect cleanup** runs only after a successful live probe returns `ProbeOutcome::Missing`; never clean up when rclone is missing or the probe failed.
- **Encryption:** **approved 2026-11-15:** v1 uses plain SQLite + directory `0700`/files `0600` + FileVault guidance + opt-in. SQLCipher (`bundled-sqlcipher`, key in Keychain via `PRAGMA key`, `AfterFirstUnlockThisDeviceOnly`) remains pending and requires a separate ADR, benchmark and locked-screen UX check before any public release. **Do not market the index as encrypted until that exists.**
- Limits implemented in the catalog: 250k entries/account, 15-minute scan, depth 64; hitting a limit marks the index `partial`, never `complete`. A 500 MB database cap is a design target, not implemented.

## Data directory permissions

| Object | Required | Current |
| --- | --- | --- |
| Data directory (`~/Library/Application Support/Olyvo/` etc.) | `0700` | `0700` once the journal or catalog opens (implemented) |
| `transfers.jsonl` | `0600` | `0600`; existing modes corrected on open (implemented) |
| `transfers.jsonl.1`/`.2` and `.lock` | `0600` | `0600` (implemented) |
| `rclone.conf` | implemented (ADR-0012, M44/M45/M46) | App-owned generic remote config, written only after confirmation; directory `0700`, file `0600`. Immutable generation snapshots `rclone.conf.olyvo-backup.<n>` are `0600` and append-only. |
| `settings.txt` | `0600` | follows the umask (open item) |
| `saved_searches.json` | `0600` | Explicit saved titles/queries only; atomic private replacement, 12-entry cap, query deduplication, corrupt input degrades to empty. Never included in diagnostics; ordinary search history remains memory-only. |
| `catalog.sqlite3`/`-wal`/`-shm` | `0600` | `0600` (implemented; wired via `CatalogService`) |

Implemented: `olyvo_journal::ensure_data_dir()` creates the directory with `0700` from the start and narrows an existing one; `ensure_private_file_mode()` sets `0600` and is applied to the journal, its rotated segments and the lock file. The catalog has crate-local equivalents (same invariant). Fix `settings.txt` with the shared helper next. Permission tests exist for the journal and for the catalog (`crates/catalog/tests/permissions.rs`, Unix-only) and inspect `stat` modes.

## OAuth approval gate

**Approved on 2026-11-15** (recorded in `docs/DECISIONS.md`):

- **Provider scopes:** Quick OAuth for Google defaults to full `drive` (owner decision 2026-12-21; explicit `drive.file` / `drive.readonly` options remain); the legacy standalone Keychain gateway stays `drive.readonly`. OneDrive `Files.ReadWrite` and Dropbox `files.content.write` are used for copy destinations. These are broad write scopes that technically permit delete/move; Olyvo forbids delete/move/overwrite in argv/code, not via scope. No separate sharing scope is requested.
- **Signing spike (O1):** proceed with a signed-build/Keychain spike. It ran and merged (`82ca2b2`), but signing and Keychain were **BLOCKED** without a provisioning profile (`-34018`); the distribution channel and the Developer ID vs MAS/App Sandbox choice are **not** decided.
- **Minimal dependency set:** HTTP/TLS client, `security-framework`/`core-foundation`, `zeroize`, `sha2`, `base64`, `rand`, `url`, `rusqlite` (bundled), `unicode-normalization`; the W6 direct pins (`security-framework-sys 2.17.0`, `core-foundation 0.10.1`, `zeroize 1.9.1`, `rand 0.9.5`) are on main.
- **Defaults:** biometrics off; non-macOS OAuth disabled with no plaintext fallback.

**Still pending / must not be implemented without a new decision:**

- Distribution channel / MAS vs Developer ID; decide after O1.
- ADR-0012 S7d generic OAuth/provider registration, unmanaged client IDs and rclone auto-install/upgrade: **not approved** by the config-file exception.
- SQLCipher (separate ADR + benchmark; no encryption claim until implemented and verified).
- **Approved 2026-11-21 (ADR-0014):** Google write scopes (`drive` / `drive.file`) in Quick OAuth and guarded `SafeRename` / `SafeEditWriteBack`. **Updated 2026-12-21 by the owner:** Quick OAuth defaults Google Drive to full `drive` (“完整读写（推荐）”); `drive.file` and `drive.readonly` remain explicit choices.
- Changing the biometrics or cross-platform OAuth defaults.
- Brand/privacy policy/domain, rclone bundling/signing, telemetry, “keep both”, local-disk location.

Development client IDs for the approved scope set may be created, but production OAuth submission still requires the brand/privacy/verification work and Google’s restricted-scope review. No real credentials belong in tests.

The consent screen must state: what is read, what is written (only files the user explicitly copies; Google is read-only in v1), where the token is stored, how to disconnect, and that Olyvo has no server. Scope minimization is mandatory; requesting a broader scope than the feature uses is a review finding. OneDrive/Dropbox write scopes (`Files.ReadWrite`, `files.content.write`) exist only to support the copy destination; they are broad scopes that technically permit delete/move, and Olyvo enforces no delete/move/overwrite in its code and argv, not in the scope. No separate sharing scope is requested.

## Mandatory before any write support

1. Human approval for exact source, destination, operation and overwrite policy.
2. Explicit conflict resolution: skip / rename / overwrite with versioned backup where possible. Default skip. v1 has skip only; “keep both” needs naming/case rules and tests.
3. Copy-first, verify size/hash where the backend supports it, report unverifiable cases; never promise bit-perfect integrity without hashes.
4. Persist the job **before** execution; expose retry and cancellation with partial-file reporting.
   - **Satisfied in the engine:** `started` is flushed before the first write; per-item `item_finished` checkpoints are implemented and merged (W2B/M15, `a4433d9`); `retry_plan` re-confirms and never overwrites; the backend contract requires cancellation to kill and reap the child; per-file verification, folder retry and the desktop `TransferService` path are tested (24 transfer + 103 desktop tests).
   - **Implemented in the app (U5/M28):** a dedicated dock receipt/failure panel shows partial artifacts, verification level and next step, with retry gated on a fresh approval. **Not screen-closed:** only the collapsed dock's presence was observed; GUI close/cancel/retry/receipt/progress and real-provider hash probing remain unverified. Do not claim this item is fully met on screen evidence.
5. Do not hide quota, bandwidth, API limits or egress costs. The catalog’s first scan must warn about extra listing calls; copy previews must state when a provider cannot report size/hash.
6. Reject absolute/traversal paths and prevent destructive sync-root mistakes.
7. End-to-end tests with a fake provider and fault injection: network drop, interrupted upload, same names, truncated output, quota exceeded, revoked access, kill during copy.
8. Any future delete/move/overwrite/sync requires a separate human-approved design with dry run, confirmation UI, conflict strategy, rollback/trash story and replayable tests. `rclone sync` (which can delete) remains forbidden.

## rclone process hardening

- Argument vectors only; never a shell.
- Absolute executable in release; version check; no user-supplied path in managed mode.
- Clear environment + allowlist; memory-only config for managed accounts; no RC or config dump. `rclone config create/update` is used only by the ADR-0012 app-owned sink and only against the injected `~/Library/Application Support/Olyvo/rclone.conf` after confirmation, with immutable `0600` generation backups and rollback. S7a/M44's `config providers` read is read-only; S7b/M45's form writes nothing by itself. Any logging of argv/env containing secrets, the user's config, `rclone authorize` and RC remain forbidden.
- Null stdio for copy; stdout-only for probes; typed errors; no stderr in the UI or logs.
- Cancellation kills **and reaps** the child; no orphan process may continue after the UI says “cancelled”.
- Bundled rclone is signed and version-pinned; upgrades run the env-injection regression tests.

## Supply chain and reporting

- Pin GPUI Kit to `=0.9.0`; 0.9.1 contains a dependency security upgrade and is pending a separate approval/task.
- Audit direct and native dependencies; record licenses; do not add telemetry/crash SDKs.
- Do not send remote names, paths, filenames, tokens or usage data anywhere without explicit opt-in (telemetry is not approved).
- Provide a responsible vulnerability-reporting route before public launch.
- Do not publish official installers before the brand/trademark and signing decisions are recorded (ADR-0004).

## Security test checklist

- [ ] Sentinel token appears in no log, journal, settings, catalog row, UI string, argv or diagnostic export.
- [ ] Child env contains only the allowlist + the generated `RCLONE_CONFIG_OLYVO_*`; no inherited `RCLONE_CONFIG_PASS`, no user remotes, no refresh token.
- [ ] `--config=` present; copy stdio null; probe reads stdout only.
- [ ] PKCE S256 RFC 7636 vector; state mismatch, duplicate callback, wrong path and wrong Host are rejected; listener binds `127.0.0.1` only; timeout closes it.
- [ ] Token endpoint errors keep only an error code; no body/Authorization in `Debug`/logs.
- [ ] Refresh rotation: new token persisted before use; missing refresh token does not overwrite the old one; `invalid_grant` maps to re-authorize.
- [ ] Keychain attributes asserted (`kSecUseDataProtectionKeychain`, `AfterFirstUnlockThisDeviceOnly`, non-synchronizable, default group); duplicate account updates; delete is idempotent; two accounts isolated; missing entitlement fails without a file.
- [ ] Data directory `0700`, files `0600`; catalog DB/WAL/SHM `0600`; clear leaves no recoverable rows.
- [ ] Catalog has no network/rclone/GPUI dependencies; logs contain no query/path/filename.
- [ ] Fault injection: kill during copy, rclone exit codes, invalid JSON, DB lock/corruption/disk full, permission denied, revoked token, quota error → no silent overwrite/delete, actionable message.
- [ ] `ps -E` check: a running managed child has an access token and no refresh token.
- [x] ADR-0012 (implemented in M44/M45/M46): app-owned config and its immutable generation backups are `0600` inside a `0700` data directory; the user’s `~/.config/rclone/rclone.conf` is untouched; sentinel secrets appear in no log, `Debug`, journal, settings, catalog row or diagnostic export.
- [x] ADR-0012: a pre-write confirmation masks sensitive fields as “set”, full-command display/copy is opt-in after a warning, an exact automatic restore runs on failed write/probe, and user-confirmed rollback restores the newest immutable backup; a failed backup blocks the write. The full real-credential write→Browse flow still needs human GUI verification.
- [ ] Crash smoke: `kill -9` the child; best-effort check that no sentinel appears in `~/Library/Logs/DiagnosticReports` (manual, system-policy dependent).
