# Architecture and boundaries

Status: target architecture for the 2026-11-15 reset (direction B, ADR-0007), plus the narrow app-owned-config path approved 2026-11-17 (ADR-0012). The left column of each table says what exists today; **planned** means designed here but not implemented. Do not infer an implementation from a diagram or an approval from this document.

## Package map

```mermaid
flowchart LR
    subgraph UI
      D[apps/desktop<br/>GPUI Kit shell]
      C[apps/cli<br/>read-only diagnostics]
    end
    subgraph Services
      T[olyvo-transfer<br/>implemented]
      K[olyvo-catalog<br/>implemented backend]
      KR[olyvo-catalog-rclone<br/>implemented bridge]
      O[olyvo-oauth<br/>implemented protocol]
      CR[olyvo-credentials<br/>implemented]
      SP[apps/oauth-spike<br/>non-shipping spike]
    end
    subgraph Core
      DM[olyvo-domain<br/>implemented]
      J[olyvo-journal<br/>implemented]
      R[olyvo-rclone<br/>implemented]
    end
    D --> T
    D --> K
    D --> O
    D --> CR
    C --> R
    C --> J
    T --> DM
    T --> J
    K --> Q[(bundled SQLite<br/>FTS5)]
    KR --> K
    KR --> R
    O -.-> CR
    CR --> SF[Security.framework<br/>data-protection Keychain]
    SP --> CR
    SP --> R
    R --> DM
    R --> P[rclone CLI subprocess]
    P --> S[user providers]
```

The diagram mixes implemented and target wiring. On 2026-11-17 (main `82482d6`) the desktop is the merged W5A single-window shell; W3/M21 merged an application-owned `TransferService` over `olyvo-transfer`; W4D/M27 added the adapter `create_directory`/`rclone mkdir` API, which U5/M28 now calls from the desktop for planned empty directories; C3/U3/M26 merged a background `CatalogService` that owns `olyvo-catalog` + `olyvo-catalog-rclone` for opt-in indexing and search; and U5/M28 added the dock's capability-derived per-file receipt and unified failure panel. C5/M29 added a read-only `Catalog::recent_files` query (merged `3d24134`); M32 (`df031aa`) wired it into Home/Recent as an index snapshot shown separately from local journal copy records. O5/M31 (`6aa23cc`) added the onboarding UI seam with explicitly labelled mock credential/browser gateways; the desktop still does **not** call `olyvo-credentials` or `olyvo-oauth`, and real OAuth/Keychain is BLOCKED (`-34018`). W4E/M33 (`ebb456f`) added a read-only adapter capability probe; desktop consumption is M35. S7a/M44 (`d036278`) added the read-only backend schema catalog, S7b/M45 (`28ce8cc`) the universal Add Cloud form, and S7c/M46 (`82482d6`) the app-owned config sink plus config-aware Browse, all on main `82482d6`. `apps/oauth-spike` is a proof-of-concept binary that is built in the workspace but is not a shipping product surface.

## Crates

| Crate | Status | Responsibility | May depend on | Must not depend on |
| --- | --- | --- | --- | --- |
| `crates/domain` (`olyvo-domain`) | implemented, extend | Pure models: `CloudPath`, `CloudEntry`, `CopyPlan`/`CopyPreview`, `TransferState`/`CopyJob`, `TransferManifest`/per-file status, journal event model, `ProviderCapabilities`, `TransferErrorKind`, and the capability-aware receipt/error-template model (`receipt.rs`, R1A/M22: fixed vocabulary, typed failure causes/next steps, partial artifacts; in-memory only, no serde); 59 tests | `serde` | GPUI, rclone, journal, SQLite, network, OS credential APIs, secrets |
| `crates/journal` (`olyvo-journal`) | implemented, extend | Append-only `transfers.jsonl`, fsync-before-write, corruption-tolerant load, fold support, platform data directory, format header/version, 1 MiB rotation with two retained segments, exclusive `.lock` flock, `0700`/`0600` modes; additive `item_finished` checkpoints under format v1 | std, serde, `olyvo-domain` (for shared record types only) | GPUI, rclone, network, credential APIs |
| `crates/rclone-adapter` (`olyvo-rclone`) | implemented | Argv-safe subprocess: `listremotes`, `lsjson`, `copy`/`copyto`, and W4D/M27's non-destructive `create_directory`/`rclone mkdir` (unmanaged and managed); bounded timeouts/cancellation, streaming recursive list with optional `StreamingOptions { files_only, no_mimetype }` (W4C/M23), typed errors, absolute path/version checks; managed-account env builder (`ManagedEnvBuilder`/`ManagedRclone`) with allowlist and short-lived token; W4E/M33 read-only `rclone backend features` probe; S7a/M44 read-only `BackendCatalog` over `config providers`; S7c/M46 `AppOwnedRclone` for the pinned app-owned config; 109 tests | std, serde, `olyvo-domain` | GPUI, SQLite, Keychain/credentials crate, OAuth HTTP, shell invocation |
| `crates/transfer` (`olyvo-transfer`) | implemented engine, wired via desktop `TransferService` | UI-free transfer engine: plan/approval, per-file manifest, execution, per-item `item_finished` checkpoints, cancel, verification, retry planning, journal coordination | `olyvo-domain`, `olyvo-journal`, the `RemoteBackend` trait (defined here) | GPUI, rclone, SQLite, Keychain, network, process spawning (except through the backend trait) |
| `crates/catalog` (`olyvo-catalog`) | implemented backend, wired via desktop `CatalogService` (C3/U3/M26) | SQLite FTS5 schema/migrations, NFKC + CJK bigram grams, query builder/escaping, read/write connections, scan state machine, stale metadata, tier ranking; read-only `read_status` aggregate (C4/M24) and `recent_files` (C5/M29); no content; 73 tests | `rusqlite` (bundled), `unicode-normalization`; a `ListingSource` trait implemented by `catalog-rclone`. It does not depend on `olyvo-domain` today | GPUI, rclone, network, Keychain (SQLCipher keys arrive through a trait) |
| `crates/catalog-rclone` (`olyvo-catalog-rclone`) | implemented bridge, wired via desktop `CatalogService` (C3/U3/M26) | Composition crate implementing `ListingSource` over the adapter’s streaming `lsjson -R`/directory listing; scans pass `--files-only --no-mimetype` (W4C/M23), filters directories defensively, maps exit codes/typed errors, keeps cancellation/kill+reap; 36 tests | `olyvo-catalog`, `olyvo-domain`, `olyvo-rclone` | GPUI, SQLite, network/HTTP, shell/process spawning |
| `crates/oauth` (`olyvo-oauth`) | implemented | Protocol-only PKCE S256, loopback listener, authorization/token/refresh/revoke, provider configs and scope checks; own redacting `SecretString`; caller persists at the boundary; 68 tests | approved HTTP/TLS (`ureq` + rustls), `base64`, `sha2`, `url`, `rand`, `zeroize` | GPUI, rclone, SQLite, credentials (no store dependency), network calls in tests |
| `crates/credentials` (`olyvo-credentials`) | implemented | Credential store trait, macOS data-protection Keychain implementation, in-memory fake; owns its zeroizing `SecretString`; no plaintext fallback; `probe_write`/attributes-only `list`/closed schema 1; 37 tests | `serde`, `serde_json`, `zeroize`; macOS `security-framework-sys` + `core-foundation`. It does not depend on `olyvo-domain` | GPUI, rclone, SQLite, network, file-based token storage |
| `apps/oauth-spike` | implemented spike, not shipped | Signed-build/Keychain/rclone probe binary + runbook; uses a random spike service and disposable account; no production client IDs | `olyvo-credentials`, `rand`, `serde_json` | shipping code (test/spike only); real provider accounts; production client IDs |
| `apps/desktop` | single-window shell + service-owned transfer/catalog + dock receipt + mock onboarding seam + universal backend config (W5A/M11, W3/M21, C3/U3/M26, U5/M28, O5/M31, M32, S7a/M44, S7b/M45, S7c/M46) | GPUI single-window shell: `SessionStore`/reducer/effects, Browse on Kit `DataTable`, inspector, live transfer dock and capability-derived receipt/failure dialogs; Home/Search/Recent with opt-in index and separate index/journal recent sources; Accounts/onboarding route with mock gateways plus the universal Add Cloud form and app-owned config sink; `TransferService`, `CatalogService` and the config sink own their workers/IO; `copy_plan.rs` is approval-only; owns no token | domain, journal, adapter, `olyvo-transfer`, `olyvo-catalog`/`olyvo-catalog-rclone` (via services); real oauth/credentials wiring pending (M31 ships mock seams) | token values in state; no view-owned running task; no direct SQLite/rclone in views; no fake connected account |
| `apps/cli` | keep, extend read-only | `doctor`, `remotes`, `ls`, `plan-copy`, `transfers`, `catalog status` (C4/M24, read-only; 43 tests) | domain, journal, adapter, transfer, catalog (read-only) | write commands, UI |

`RemoteBackend` is the boundary that lets `olyvo-transfer` and `olyvo-catalog` be tested without a real rclone. On main it lives in `olyvo-transfer` (`crates/transfer/src/backend.rs`) and is implemented by test fakes; W3/M21 added the desktop `RcloneBackend` and `TransferService`, so the desktop injects a concrete adapter, while the CLI still has no engine wiring. It deliberately has no overwrite, delete, move or sync method, so the engine cannot express those requests. For the catalog, `crates/catalog-rclone` (M19, 36 tests) implements `ListingSource` over `olyvo-rclone`; the desktop's `CatalogService` injects it (or a test fake) and serializes scan/search on one worker. `olyvo-rclone` must not depend on `olyvo-catalog`.

## Boundary rules

1. **`domain` is pure.** No I/O, no process, no SQLite, no GPUI, no token persistence, no secret types. `CloudPath` stays remote-relative (never a local filesystem path).
2. **`journal` is local storage.** No UI, no rclone, no network, no credentials. It is the durability boundary, not an orchestrator.
3. **`rclone-adapter` is a process adapter.** No shell (`sh -c`, `cmd /c`), no RC server and no config dumps. Managed calls never write a config. The ADR-0012 app-owned config write is implemented by S7c/M46 for generic remotes only: the adapter derives the pinned `rclone.conf` path from an injected app-owned data directory and never accepts a user/home config path; S7a/M44's `config providers` read is read-only. No OAuth HTTP. Its write commands are copy/copyto (`--ignore-existing`), W4D's non-destructive, idempotent `mkdir`, and the explicit-confirmation `rclone config create/update` against the app-owned file in S7c; there is no upload/delete/move/sync command. The managed env builder clears the child environment and emits only `PATH`/`HOME`/`TMPDIR` plus generated `RCLONE_CONFIG_OLYVO_*`; the only bearer credential is a short-lived access token; no refresh token or Microsoft/Dropbox secret can be represented; Google’s public desktop `client_secret` is the only accepted client secret. Every managed child uses `--config=` and an absolute rclone path. Managed copy only targets managed remotes in the session; imported destinations are a gap.
4. **`transfer` owns task state.** It survives view destruction. No view may own a running task, and closing a dialog must not detach a run from its journal/result path.
5. **`catalog` never lists remotes itself.** It consumes a streaming listing source; `catalog-rclone` is the only composition point that knows both catalog and adapter. `cargo tree -p olyvo-catalog` must contain no HTTP/TLS/rclone crate.
6. **`oauth` never stores tokens and does not depend on the credential store.** It exchanges and refreshes token sets and exposes a commit step; the caller converts/persists through `credentials`. It defines its own redacting `SecretString` and never imports GPUI or rclone.
7. **`credentials` never falls back to plaintext.** If the Keychain is unavailable, the account flow fails with an actionable error; it must not write a token file. `probe_write` gates onboarding before the browser flow; `list` returns attributes only; schema 1 is closed. The crate owns its `SecretString` and does not depend on `olyvo-domain`.
8. **UI holds no token.** `apps/desktop` stores account IDs and display models. Token values exist only in the credential, OAuth and adapter boundary code, in local variables, for the shortest possible lifetime.
9. **Enforcement.** `scripts/check_scaffold.py` rejects the known forbidden coupling: domain/rclone imports; journal GPUI/rclone; catalog network/TLS/rclone/GPUI dependencies and imports; transfer GPUI/rclone/process spawning; credentials file/database storage dependencies and raw file writes; oauth GPUI/rclone/SQLite/credentials dependencies; catalog-rclone GPUI/SQLite/network/process coupling; every directory under `crates/` must be a workspace member. It also rejects `sync`/`delete`/`purge`/shell argv in the adapter. The script is structural, not a compile; review still greps for `gpui_kit` imports in non-UI crates and `olyvo_rclone`/`olyvo_journal` imports in view modules.

## App-owned rclone config (ADR-0012; implemented in S7a/M44, S7b/M45 and S7c/M46)

On 2026-11-17 the owner approved the A route for a generic rclone-config UI, with the exact path `~/Library/Application Support/Olyvo/rclone.conf`. This is an additional capability with its own supervision and hardening, not a replacement for managed accounts. The adapter schema reader, desktop form and config sink are merged on main `82482d6`. No real-credential write → Browse flow has been observed on screen.

| Property | Managed OAuth path (unchanged, implemented) | App-owned generic config (ADR-0012, implemented) |
| --- | --- | --- |
| Config source | cleared env + `RCLONE_CONFIG_OLYVO_*`, `--config=` memory-only | typed schema from `rclone config providers`; written values live only in the app-owned file |
| File path | none; no config at rest | `~/Library/Application Support/Olyvo/rclone.conf` only (`0600`, data directory `0700`); never `~/.config/rclone/rclone.conf` or `RCLONE_CONFIG` user paths |
| Credential model | short-lived access token, refresh token only in Keychain | user-entered backend fields may persist in plaintext; owner knowingly accepted argv/`ps`, plaintext and `.old` backup exposure |
| UI state | account display models, never token values | remote name + non-sensitive fields; sensitive fields displayed only as “set/unset”; full command display/copy allowed only with an explicit exposure warning |
| Backup/rollback | not applicable (nothing is written) | `0600` same-directory immutable generation snapshots before overwrite, automatic restore of the exact snapshot on failure, user-confirmed rollback; failed backup aborts the write |
| Connection claim | live probe only | live probe only; writing a config entry is not “connected” and is not an Olyvo-managed account |

**Write flow (implemented):** the adapter parses the full backend list from the typed S7a schema → the Add Cloud form masks `Sensitive=true`/`IsPassword=true` fields (`Required` is not an auth signal) and validates the remote name → the confirmation lists remote name, backend, non-sensitive values and “set” markers, names the target path and explains plaintext/argv/backup risks → explicit confirm → ensure `0700`/`0600`, refuse conflicts and create a new immutable `0600` generation snapshot → `rclone config create/update` via argv against the pinned app-owned file → verify the file changed → live probe → report real state. Any failed write/probe restores the exact snapshot; a failed restore is reported as such, never as success. User rollback is a separate confirmed action. Failure states say what was preserved and what to try.

**Observed GUI (2026-11-17):** the Accounts page shows the universal entry and full installed-backend list (71 on this machine, including `local`, `alias`, `webdav`, `ftp`, `sftp`, `s3`); searching `webdav` filters to one item; the WebDAV schema form shows `url`/`user`/`pass`, remote-name validation and required/advanced fields; the confirmation shows masked secrets, the app-owned target and the exposure warnings. The real-credential write → Browse flow was not observed and needs a human test with real credentials.

**Coexistence:** an app-owned config remote is never injected into a managed child’s allowlist and never journaled as an OAuth account. Managed accounts retain `--config=`, the cleared env and the adapter’s managed env builder (`crates/rclone-adapter/src/managed.rs`). The generic config path does not grant permission for RC, `sync`/`delete`/`purge`/`move`/overwrite, automatic rclone install/upgrade, provider registration/signing, new OAuth scopes, `rclone authorize`, telemetry or any read/write of the user’s config. See `docs/SECURITY.md` for the full exception and residual-risk statement.

**Implementation order (all merged by ADR-0012 build missions on main `82482d6`):**

1. **S7a/M44 (`d036278`)** — adapter-only read-only `rclone config providers` parser into typed schema metadata plus sensitivity flags; bounded timeout/typed error; no config writes, no UI, no new dependency.
2. **S7b/M45 (`28ce8cc`)** — desktop universal “add cloud” surface (search/grouping/details, common templates, advanced fields, pre-write confirmation and “set/unset” masking); consumes S7a; writes nothing itself; GUI evidence recorded above.
3. **S7c/M46 (`82482d6`)** — approved generic config sink: app-owned path, `0600`/`0700`, explicit confirmation, `0600` immutable generation backup/rollback, sentinel/permission/argv tests proving no secret in logs/Debug/journal/export and no touch of the user config.
4. **S7d (ADR-0013, 2026-11-20)** — owner-approved cross-platform app-owned OAuth via controlled `rclone --config= authorize` (`--` before positional backend/client args, stripped parent `RCLONE_*`, null stdin/stderr, bounded stdout/timeout, kill+reap on cancel) writing/re-authorizing `[remote]` in app-owned `0600` `rclone.conf` via non-interactive `rclone config create/update` (`config_refresh_token=false`, bounded `--continue` steps) + live `lsjson` probe. Works across macOS (`~/Library/Application Support/Olyvo/rclone.conf`) and Windows (`%APPDATA%\Olyvo\rclone.conf`) without Keychain `-34018` entitlements or per-launch password prompts.

## Desktop state ownership

**Status 2026-11-17 (main `82482d6`):** W5A/M11 merged the single-window shell, W3/M21 the application-owned transfer service, W4D/M27 the adapter `mkdir` API (wired by U5/M28), C3/U3/M26 the catalog/search service, C5/M29 the read-only `Catalog::recent_files` query (wired by M32), O5/M31 the mock onboarding seam, W4E/M33 the adapter capability probe, U5/M28 the dock receipt/failure surface, and S7a/M44–S7c/M46 the universal backend config path with the app-owned sink and config-aware Browse. `CatalogService` (`apps/desktop/src/catalog_service.rs`) runs on its own thread, owns the single `Catalog` + `RcloneListingSource`, starts with a read-only status read so an un-opted-in user never gets a database, and accepts commands for global/per-account opt-in, scan, cancel, clear and search. The store holds `IndexSnapshot`/`ScanOutcome`/search state, applies worker events with request ids, and `RevealHit` waits for a fresh parent listing before selecting. Scan and search share the handle, so a search waits while a scan runs. `SessionStore` (`apps/desktop/src/store.rs`) wraps the pure `SessionState` reducer (`session.rs`): routes, pane layout/active pane, per-pane path/history/selection/filter/sort, probe/listing request IDs, inspector/dock state, interrupted-banner state and the copy-selection adapter live there. Effects run on the GPUI background executor, and stale probe/listing results are discarded by request id. `BrowsePane` projects the session into the Kit `DataTable`/`TableState` and keeps the table's own single selection in step with the keyboard focus row; an `EchoTracker` records the one selection event that programmatic write will emit and ignores exactly that echo, so Cmd/Shift-click, Shift+arrow, Cmd-A and sort-with-selection are not collapsed back to one row. The shell persists window size and route in `window.txt`: `observe_window_bounds` remembers the last bounds, `on_window_should_close` writes fresh bounds, and `on_app_quit` writes the remembered bounds because Cmd-Q runs after the window is gone.

**Transfer service and dock (W3/M21, U5/M28):** `TransferService` (`apps/desktop/src/transfer_service.rs`) owns approved runs on their own thread, wraps the per-file `olyvo-transfer` engine via `RcloneBackend`, journals through `olyvo-journal`, and reports per-item progress from engine callbacks (elapsed time at ≥1 Hz; bytes only when every size is known). `copy_plan.rs` is now the approval surface only and cannot cancel or detach a started run; the dock and Transfers route render live task snapshots and call `TransferService::cancel`. Closing the dialog, navigating or toggling the dock does not stop a run. U5/M28 builds a per-file receipt from the final manifest and domain `TransferReceipt` (`apps/desktop/src/receipt.rs`): fixed verification vocabulary, partial artifacts, unstarted/failed rows and no completion percentage for an incomplete run. SHA-256 is shown only when the backend advertises it. W4E/M33 added the adapter-side probe, but the desktop still uses declared capabilities; M35 must consume the probe and real-provider hash evidence is still missing. `apps/desktop/src/feedback.rs` renders one failure template — what happened, what state was preserved, what to try next — for both transfer receipts and Search action errors; retry is offered only when safe and always returns to the approval dialog. Local journal failures are reported in the dock instead of an empty success history. Search `copy` builds its request from a live parent listing but still goes through this same approval dialog and service. **GUI evidence is limited to the collapsed dock being visible**; close/cancel/retry/receipt/progress were not observed on screen, so P0-1/P0-3/P0-4 are not marked closed on screen evidence.

**Still target, not implemented:** desktop consumption of W4E's backend probe (M35; receipts currently trust declared capabilities), real OAuth/Keychain wiring behind O5's mock gateways, and download/open (R2). The ownership is now:

- **`SessionStore`** — implemented for routes, panes, selection, filter/sort, request IDs, inspector/dock state, banners, index snapshots/scan state and search state (query/request/results/notice); account onboarding state will extend it.
- **Reducer** — implemented as `Command` → `Effect` → `Event`; effects run off the UI thread with request IDs, and stale probe/listing/search responses are dropped. Views no longer keep per-view generation counters.
- **Services** — implemented for transfer (`TransferService` over `olyvo-transfer`/journal/adapter) and catalog/search + recent (`CatalogService` over `olyvo-catalog`/adapter); the adapter has a W4E capability probe, but OAuth/credentials services remain target after O5's mock seam.
- **Views** — implemented for the shell, Browse, Home/Search/Recent (index snapshot and journal records separate), the mock onboarding Accounts route, the live transfer dock and the receipt/failure dialogs; the copy dialog is approval-only and views only dispatch commands/read snapshots.
- **Task lifetime** — implemented: a transfer is owned by `TransferService` and a scan/search by `CatalogService`, not by a view. Closing/collapsing the dialog or dock, navigating away or switching routes does not cancel or detach them; both services are polled on the UI thread and snapshots drive repaint.

This is a rewrite of the shell, not of the backend. `crates/domain`, `crates/journal`, `crates/rclone-adapter`, `crates/transfer` and `crates/catalog` keep their invariants and tests.

## Data directory

Resolved by `olyvo_journal::default_data_dir()`:

| Platform | Path |
| --- | --- |
| macOS | `~/Library/Application Support/Olyvo/` |
| Linux | `$XDG_DATA_HOME/olyvo/` else `~/.local/share/olyvo/` |
| Windows | `%APPDATA%\Olyvo\` |

Contents (implemented unless marked):

| File | Status | Contents |
| --- | --- | --- |
| `transfers.jsonl` | implemented | Append-only transfer journal: run id, source/destination, item names/kinds/statuses, timestamps. No contents, sizes, credentials or rclone output. Starts with `{"olyvo_journal":1}`; pre-header files are read as legacy. |
| `transfers.jsonl.1`, `transfers.jsonl.2` | implemented | Rotated journal segments (1 MiB rotation, two retained), newest `.1`. Runs without `Finished` are carried into the new current file before rotation. |
| `transfers.jsonl.lock` | implemented | Sibling lock file for the exclusive append lock (`0600`); contains no data. |
| `settings.txt` | implemented | Theme mode only. Never credentials. Still written with `fs::write`, so its mode follows the umask until a later permissions task. |
| `window.txt` | implemented (W5A/M11) | Window width/height and last route. Never credentials. Written with `fs::write`, so its mode follows the umask like `settings.txt`. |
| `saved_searches.json` | implemented (V6-5A) | At most 12 explicitly saved `(id, title, query_string)` entries. Query-deduplicated, atomically replaced through a synced `0600` sibling; corrupt input degrades to an empty list. Ordinary search history is never persisted. |
| `catalog.sqlite3` (+`-wal`, `-shm`) | implemented, wired via `CatalogService` (C3/U3/M26); `recent_files` merged (C5/M29) and consumed by Home/Recent (M32) | Opt-in filename metadata index. Migration backups `catalog.sqlite3.backup-*` may appear during an upgrade and are removed by clear. |
| `logs/` | planned | Redacted diagnostic logs; no filenames, paths, queries or tokens. |
| `rclone.conf` (+ `rclone.conf.olyvo-backup.<n>`) | implemented (ADR-0012, S7c/M46) | App-owned generic remote config (`0600`) and immutable generation snapshots (`0600`); never the user's config. |

Permissions: directory `0700`, every Olyvo-written file `0600` (Unix). `olyvo_journal::ensure_data_dir()` creates the directory `0700` from the start and narrows an existing one; `ensure_private_file_mode()` forces `0600` and is applied to the journal, its rotated segments and the lock file on open/append. The catalog pre-creates the database `0600` before SQLite opens it, hardens `-wal`/`-shm`, and its clear path deletes the database, WAL, SHM, rollback journal and migration backups before recreating an empty `0600` database. The catalog uses crate-local helpers rather than the journal function; the invariant is the same. `settings.txt` and `window.txt` remain the default-mode files.

## Account model

Two account kinds coexist:

1. **Olyvo accounts** — created by in-app OAuth. Identity is the provider's stable account id (`provider:account_id`), not the email address. The rclone remote name is opaque (`olyvo_<p>_<shortid>`) and must match `[a-z0-9_]` for the env-variable mapping. The display name lives in local account metadata; emails never enter remote names, journal paths or index rows.
2. **Imported rclone remotes** — discovered by `listremotes`, read-only from Olyvo's perspective. rclone owns their credentials; Olyvo never reads the user's config. Display names may be prettified, raw names stay in tooltips. **ADR-0012 adds a third path:** app-owned generic remotes created from the Add Cloud schema form and stored only in Olyvo's own `rclone.conf`; they are not Olyvo-managed OAuth accounts and are labeled by their app-owned scope.

The sidebar groups both kinds by provider. “Connected” is only shown after a live `rclone lsd`/`lsjson` probe (or an OAuth-scoped probe) succeeds; local metadata alone is never enough.

## Listing lifecycle

**Implemented (W1A, 2026-11-16):** `lsjson --max-depth 1` through an argv vector with a bounded timeout (`DEFAULT_TIMEOUT = 30 s`) and cancellation; stdout is buffered for this non-recursive call with a `MAX_CAPTURE_BYTES = 64 MiB` cap. Remote names are parsed independently of `CloudPath`, so legal names with spaces, `+`, `@` and Unicode list correctly; malformed rows are counted and skipped instead of failing the whole list. `stream_recursive_listing` parses `lsjson -R` line by line with a 64 KiB line cap, cancellation checks before every row and at least every 50 ms, a stall timeout between lines (not a total-duration cap), kill-and-reap on cancel/timeout, and rejection of a stream missing its opening `[` or closing `]`; a non-zero exit is an error even after rows. Errors are typed; raw stderr is never surfaced.

The target listing flow is:

1. User selects account/path.
2. `CloudPath` rejects traversal; remote-name validation is separate from path validation (implemented in the adapter).
3. The effect calls the backend with a timeout and a cancellation token; it never runs on the UI thread. Adapter support exists; the catalog bridge is merged, but desktop/service wiring remains W3.
4. The adapter runs `rclone lsjson --max-depth 1 --no-mimetype <remote:path>` with no shell, parses entries defensively (skip/count malformed rows; reject the response only above a threshold). Implemented.
5. The result returns through a request ID; the reducer discards stale responses. Implemented in the W5A/M11 `SessionStore`; probe and listing effects run off the UI thread.
6. Errors are typed (`auth`, `permission`, `quota`, `network`, `not_found`, `invalid_response`, `timeout`, `unknown`), not raw stderr. The adapter emits typed `RcloneError`/`RcloneFailure`; the UI mapping is pending.

For recursive scans and folder manifests, `stream_recursive_listing` parses `lsjson -R` line by line (rclone v1.76 prints one object per line between `[` and `]`), checks cancellation per row and never buffers the whole tree. `StreamingOptions { files_only, no_mimetype }` (W4C/M23) adds those flags only when requested; the default is the unchanged plain argv, and `crates/catalog-rclone` passes both for scans. `crates/catalog-rclone` (W4B/M19) implements the catalog’s `ListingSource` over it; W3/M21 merged and the desktop injects the concrete transfer `RemoteBackend`. `Command::output()` must not be reused for catalogs or folder manifests.

## Transfer lifecycle

### Implemented today

The desktop uses the engine through `TransferService` (W3/M21, merged `08fb224`); the old dialog-owned execution path is no longer reachable.

1. **Desktop service path (W3/M21).** The approval dialog plans through `RcloneBackend` (per-file manifest, exact conflicts, counts/totals) and hands an `ApprovedTransfer` to `TransferService::start`. The service owns the run on its own thread, appends `started` before the first write, copies/verifies per file, writes `item_finished` checkpoints, and reports per-item progress and terminal state to the dock/Transfers route. Cancellation only sets a token; the task reports `Cancelled` after the adapter kills and reaps the child. Retry re-plans only unconfirmed files through the same confirmation path. Service tests cover dialog-drop survival, per-item progress, cancel-after-reap, half-copied-folder retry, ≥1 Hz elapsed time, unknown sizes and journal failure before the first write. **GUI close/cancel/retry/progress was not observed on screen.**
2. **`olyvo-transfer` engine (crates/transfer, W2/M10 + W2B/M15 + W3).** `plan()` walks the source through `RemoteBackend`, expands folders into `TransferManifest` files plus explicit empty directories, and classifies per-file conflicts (same name with equal size = skipped/verified by size; same name with a different or unknown size = pending, because the backend never overwrites; destination kind conflicts and blocked-by-file paths are recorded). Scans are bounded (`max_entries` 200,000, `max_depth` 64). `TransferPlan::approve()` is the only route to `execute()`; `execute()` appends `started` before any backend call, creates empty directories, copies pending files one at a time (`copy_file`; skip-existing is the only non-write outcome), writes an additive `item_finished` checkpoint after each resolved copy/verify step, verifies every file (presence, size, hash when `BackendCapabilities::hash` advertises one) and empty directory, then appends `finished` with the terminal state and issue paths. `CheckpointWriter` skips identical/weaker repeats so a routine copy→verify pair does not double-append. `retry_plan()` re-lists source/destination and retries only unconfirmed files; the fold only trusts a terminal `Finished` for completion, indexes checkpoints linearly (20k regression) and counts consistent repeats as `duplicate_events`, not untrusted `ignored_events`. A checkpoint append failure does not abort the run and is reported in `checkpoint_failures`/`journal_error`; it never fabricates completion. A `started` failure aborts with zero backend calls; a `finished` failure leaves the run `Interrupted`. `RemoteBackend` has no overwrite/delete/move/sync method and requires a cancellation to kill and reap any child before returning `Cancelled`. 24 tests (19 execute, 5 plan); the concrete desktop `RcloneBackend` is in `apps/desktop/src/rclone_backend.rs`. The CLI still has no engine wiring. **Empty-directory wiring (U5/M28):** the engine plans explicit empty directories; the desktop `RcloneBackend::ensure_directory` now calls W4D/M27's non-destructive, idempotent `rclone mkdir` through `RcloneClient::create_directory`/`ManagedRclone::create_directory`, invalidates the listing cache and re-lists to verify the directory, then receipts it as `copied — unverified`. A failed `mkdir` maps to a typed error with no raw stderr. The managed path still requires a managed remote.

### Target pipeline

1. **Draft** — selection (files and folders) plus destination. The engine takes both directly.
2. **Plan** — expand folders into a per-file manifest, list the destination for conflicts, compute counts/known bytes, default to skip. Implemented in `olyvo-transfer::plan`.
3. **Approve** — human confirmation of source, destination, manifest summary, conflict policy and verification level. Implemented as the plan/`ApprovedTransfer` type-state; the desktop dialog is now the approval surface only (W3/M21).
4. **Persist** — write `started` with the manifest identity and items (names/kinds only; sizes stay in memory and are re-derived on retry); `sync_data()` before the first remote write. Implemented in the engine; a journal failure aborts before the backend.
5. **Execute** — copy files one at a time with `--ignore-existing` through the injected backend; cancellation kills and reaps the child before `Cancelled`. Implemented. Additive `item_finished` checkpoints (path/status/verification/time only) are written after each resolved copy/verify step, so a crash preserves confirmed items; a checkpoint failure never fabricates completion.
6. **Verify** — per file: presence, kind, size; hash only when the backend exposes one. Implemented, including a capability-aware hash pass. Distinguish `copied — unverified`, `verified — size`, `verified — SHA-256`, `skipped — same name`, `failed`, and partial results. U5/M28 renders these through the dock receipt dialog from final manifest evidence; a SHA-256 label requires an advertised capability, an incomplete run never shows 100%, and partial artifacts/unstarted items are listed. Real-provider hash probing and screenshot QA remain open.
7. **Finish** — append `finished` with terminal state, per-item root statuses and issue paths. Implemented; the service's terminal event drives the destination refresh and journal reload.
8. **Retry** — only from an explicit user action; re-list the destination, retry only items not confirmed copied, re-confirm. `retry_plan` implements the planning half and the app reopens the confirmation dialog; never auto-resume. A retried folder is never skipped as a whole.

**Progress:** per-item `N/M` always; bytes/total when file sizes are known; speed/ETA only if a trustworthy source exists. v1 does not parse `--stats` text or stderr. `--use-json-log --stats=1s` is a future option only after a security review of the output format and redaction. If no byte source exists, show an indeterminate state and per-item counts — never a fake percentage or ETA. `TransferService` reports per-item counts and elapsed time at ≥1 Hz from engine callbacks, with bytes only when every planned size is known; the dock/Transfers route render live snapshots. GUI progress during a real copy was not observed; only the collapsed dock's presence was seen on screen.

**Journal evolution:** the terminal-only format is backward compatible; `started`/`finished` wire tokens are pinned by tests. Rotation (1 MiB), two retained segments, the exclusive `.lock` flock, the format header and parent-directory fsync are implemented (W1B). `item_finished` is implemented (W2B/M15, `a4433d9`) as an additive event under format v1 with only `id`/`at`/destination-relative `path`/`status`/`verification`; it never completes a run, old builds drop it as unknown, the fold indexes checkpoints linearly (20k regression), consistent repeats count as duplicates rather than untrusted events, and rotation carries an active run's checkpoints together with its `started`/`finished`.

## OAuth token lifecycle

**Status 2026-11-16:** the storage, protocol and managed-env pieces are implemented. `crates/credentials` (37 tests) provides the data-protection Keychain store with `probe_write`, attributes-only `list`, closed schema 1 and no plaintext fallback; `crates/oauth` (68 tests) provides PKCE/loopback/exchange/refresh/revoke, provider configs and mock HTTP; the adapter’s managed env builder (M20; 81 adapter tests at W4D, 91 after W4E, 109 after S7a/S7c) injects only a short-lived access token with a cleared allowlist and `--config=`. `apps/oauth-spike` is a non-shipping probe with 13 tests. O5/M31 added an onboarding UI with mock gateways; no real account or provider registration exists. Real-machine Keychain access remains **BLOCKED (`-34018`)** without a provisioning profile, and the rclone env probe is the only spike step that passed. The lifecycle below is the target, not an observed end-to-end flow.

```
register app (human approval)
   → authorize: state + PKCE S256 + 127.0.0.1:0 loopback + system browser
   → exchange code (POST form, no body logging)
   → resolve stable account id via provider API
   → store refresh token + metadata in Keychain (data protection)
   → access token only in process memory
   → refresh 10 min before expiry (single-flight per account)
   → inject short-lived access token into rclone env + --config= (memory)
   → on disconnect: delete local credential first, best-effort revoke, delete index/account metadata
```

Details that constrain the implementation:

- **Refresh token never leaves Keychain + process memory.** rclone receives no refresh token; the only bearer credential it receives is a short-lived access token. `rclone`'s env-only remotes do not persist a rotated refresh token (`fs/configmap.go` skips sections absent from the config file); handing it the refresh token would silently lose Microsoft's rotated token. Olyvo refreshes and persists it itself.
- **`--config=` / `--config /dev/null`** keeps rclone's config memory-only. This is the only zero-disk token path; it also means rclone cannot see the user's existing remotes, so each managed account gets its own env and probe.
- **Env, not argv.** Access tokens go into `RCLONE_CONFIG_OLYVO_<P>_<ID>_TOKEN` with a real RFC3339 expiry (minus 60 s), plus type/client-id/drive-id fields. `env_clear()` + a whitelist (`PATH`, `HOME`, `TMPDIR`, and only the generated `RCLONE_CONFIG_OLYVO_*` variables) prevents inheriting `RCLONE_CONFIG_PASS` or unrelated remotes. Google’s public desktop `client_secret` may be passed because rclone’s Drive backend requires it; it is not a bearer credential. Microsoft/Dropbox client secrets and every refresh token never enter the child environment or argv. Same-user processes can read a child's environment (`ps -E`); the mitigation is a short lifetime and minimal scope, not a claim of secrecy.
- **No managed-account config writes, no RC.** `rclone config create/update` persists tokens and leaves a backup; `rclone authorize` prints tokens to stdout, uses a fixed port and backend defaults without PKCE/minimal scopes; RC is equivalent to shell access. All three remain rejected for managed accounts (ADR-0009). ADR-0012 separately implements an app-owned config for generic remotes only, with the owner accepting plaintext/argv/backup risks; it uses the app-owned sink, not current managed-account code, and does not permit RC or `rclone authorize`.
- **Provider scopes:** Google Drive `drive.readonly` in v1; OneDrive `Files.Read` + `Files.ReadWrite` + `offline_access` + `User.Read`; Dropbox `account_info.read` + `files.metadata.read` + `files.content.read` + `files.content.write`. **`Files.ReadWrite` and `files.content.write` are broad write scopes that technically permit delete/move; the no-delete/no-move/no-overwrite guarantee is enforced by argv/code (`copy`/`copyto`, `--ignore-existing`, no `sync`/`delete`/`move`/`purge`, conflict skip before the adapter), not by OAuth scope.** No separate sharing scope is requested. Google write scopes are a separate approval; copying *to* Google uses an imported rclone remote until approved.
- **Failure mapping:** `invalid_grant`/`access_denied` → re-authorize; network → retry; missing scope → name the capability that will not work; `errSecMissingEntitlement` → “this build cannot use the system keychain; install the signed build”; expired access token → refresh once, then re-authorize.
- **UI boundary:** views receive account cards, never tokens. A view-model test constructs a sentinel token and asserts no rendered string contains it.

## Catalog scan and search lifecycle

**Schema (implemented, migration 002):** `meta` (default-off `indexing_enabled`), `accounts` (one row per rclone name, opt-in flag, scan status/generation/count/timestamps), `dirs` (refresh queue with `last_listed_at` = last attempt and `last_status`), `entries` (integer id = FTS rowid, account, remote-relative path, **sparse `normalized_name`**, kind, size, modified, indexed_at, generation, unique `(account_id, path)`), `entries_fts` (`grams`, `content=''`, `contentless_delete=1`, `unicode61`). `PRAGMA application_id = 0x4F4C5956` identifies the file; `user_version = 2` is the only migration version. Migrations live in `crates/catalog/migrations/`; an upgrade from a non-empty older schema takes a `VACUUM INTO` backup first. No content/MIME/hash/thumbnail and no duplicate display-name column (the sparse key is documented in the ADR-0010 addendum). **Bridge and desktop service:** `crates/catalog-rclone` (W4B/M19, 36 tests) implements `ListingSource` over `RcloneCli`; W4C/M23 passes `--files-only --no-mimetype` and keeps the defensive directory filter. C3/U3/M26 adds the desktop `CatalogService`, which owns one `Catalog` + `RcloneListingSource` on a worker thread: every status refresh calls `read_status` first; an existing database is then opened to read per-account rows, and that open may apply a pending migration or mark an interrupted scan as partial. Opt-in, scan/cancel/clear and search go through the same worker. C5/M29 adds the read-only `recent_files` query, now consumed by Home/Recent via M32. Catalog can only address remote names that `CloudPath` accepts; managed `olyvo_*` names always work, imported names with spaces/`+`/`@`/non-ASCII fail with an actionable message. **Status:** `olyvo_catalog::read_status` and `olyvo-cli catalog status` (C4/M24) provide a read-only aggregate (DB size/existence, indexing flag, account scan-state counts, entries/dirs, last scan times, stale/partial counts); they never create or migrate the DB, never invoke rclone/network, and print no filenames, paths or queries.

**Scan (implemented in `olyvo-catalog`):**

1. Global `indexing_enabled` is false by default in `meta`; each account is disabled by default. Both must be enabled before `scan_account`/`refresh` will touch a source (`NotOptedIn` otherwise). The user-facing privacy confirmation is still a UI task.
2. First scan: `generation += 1`, status `running`; the injected `ListingSource` (now `catalog-rclone`) streams recursive entries; limits 250,000 entries/account, 15 minutes and depth 64; upsert in batches of 1,000 with base + FTS rows in one transaction. `--tpslimit 8`/`--checkers 4` are adapter-side suggestions, not enforced by the catalog.
3. Success: delete rows with an older generation in the same transaction, set `complete`, update count/time.
4. Cancel/failure/crash or a reached limit: delete nothing; keep the partial generation and mark `cancelled`/`error`/`partial`. A `running` status found at startup becomes `partial`; no automatic resume.
5. Bounded refresh: up to 100 directories or 10 minutes per round; the current browse directory first, then never-attempted directories, then the oldest `last_listed_at`. `last_listed_at` records the attempt regardless of outcome, so a directory that keeps failing cannot starve the queue; a failed listing only marks `error` and deletes nothing. An empty successful directory deletes its direct children (plus the subtree of a removed child directory).
6. Event-driven freshness (V3-2B, closes G5 #2): `Catalog::upsert_directory(data_dir, account, dir_path, entries, listed_at)` applies a normal browse result through the same safe path, and the desktop `SessionStore` calls it for every successful live listing through `CatalogService` as a dropped command (browsing never waits and a failed write is silent). It opens the **existing** database read-write without creating or migrating it, writes nothing unless both opt-ins are on, skips an account that is mid-scan, replaces only `dir_path`'s direct children with `listed_at` as their `indexed_at`, deletes the direct children that were no longer listed and never touches a still-listed subdirectory — while leaving the account's `scan_status`, `generation` and `last_scan_finished_at` untouched, so a browse write can never present a partial index as complete.
7. Disconnect cleanup only after a successful live probe returns `ProbeOutcome::Missing`; a probe error or a missing rclone keeps every row.
8. One-click clear deletes `catalog.sqlite3`, `-wal`, `-shm`, the rollback journal and migration backups (because `DELETE` + checkpoint leaves recoverable pages), then recreates an empty `0600` database.

**Search (implemented in `olyvo-catalog`):** normalize NFKC + lowercase; split into writing-system runs. CJK/kana/Hangul runs of length ≥2 produce all adjacent 2-character bigrams; ASCII runs of length ≥2 become quoted prefix terms; single characters, symbols and emoji use the bounded fallback; every run fragment is ANDed. Punctuation and whitespace are boundaries, never indexed (so `x.txt` means `x` AND `txt`). The query builder never interpolates raw FTS5 syntax. A CJK query becomes a quoted phrase of bigrams, which preserves order/adjacency. Ranking: bm25 candidate set (`MAX_CANDIDATES = 500`), then Rust tiers exact → prefix → token-prefix → substring, with modified-desc/path tie-breaks; results are capped at `MAX_RESULTS = 200`. The `SearchResponse` carries `truncated`, `fallback_used`, `cancelled`, `partial` and `stale` (an account index older than 7 days). Bounds: 2 s query budget, 100 ms `LIKE` budget, 20,000 `LIKE` rows, cancellation through a SQLite interrupt handle. The backend returns per-account fields; the desktop (`C3/U3/M26`) groups hits by account with `SEARCH_GROUP_CAP = 50` and shows truncated/stale/partial notices. Search is debounced 150 ms (`SEARCH_DEBOUNCE`), carries request ids so stale results are dropped, and is cancellable. The `CatalogService` never lists a remote for a query; a search waits behind a running scan because both share one `Catalog` handle. Result actions re-list the parent folder: reveal selects the live name, copy builds the `TransferRequest` from the live entry and opens W3's approval dialog, and copy-path is clipboard-only. Queries never hit the network. C5/M29 adds a separate read-only `Catalog::recent_files` query (newest by `COALESCE(modified_at, indexed_at) DESC`, limit 200, `truncated`/`partial`/`stale`, redacted `Debug`; no writes/scans/network). M32 consumes it on Home/Recent with loading/refresh/error states and live-list revalidation for reveal/copy; journal copy records remain a separate section.

**Measured basis:** the original survey measured bigram recall equal to `LIKE` (100%) while `unicode61` was 0–14.2% for 2-character Chinese and `trigram` MATCH was 0; join + bm25 p50 23.9 ms / p95 76.4 ms; DB 176.5 MB, FTS 35.6 MB; batch upsert ~86k/s. M12 reported a post-implementation release run (2026-11-15, 1M synthetic names): scan 61,743 rows/s, DB 154.6 MiB, search p95 24.0–93.5 ms depending on the query and 0.12 ms in-flight cancellation. **This docs pass did not re-run the benchmark.** Targets: p95 ≤120 ms warm at 1M, DB ≤250 MB, scan ≥50k/s, cancel ≤1 s, query cancel ≤100 ms.

## Download/open lifecycle

1. User opens a file from Browse or Search.
2. Revalidate the entry with a live `--max-depth 1` listing of its parent; if missing/changed, refresh the row and explain.
3. Download into a per-run temp directory under the user's temp dir (not the data directory), with progress and cancellation; never write into the user's cloud folders.
4. Open with the system default app; leave the temp file in place for the session and show its path; clean up on a bounded schedule (or user action), never silently delete the user's only copy.
5. Failures state the object, cause and next step; a partial download is reported, never opened as if complete.

## Error model

`TransferError { kind, retryable, message_key, diagnostic_id }` with kinds: `auth`, `permission`, `quota`, `network`, `not_found`, `conflict`, `local_io`, `invalid_response`, `unsupported`, `cancelled`, `unknown`. The adapter returns typed errors and a diagnostic id; it never returns raw stderr. The UI maps the kind + operation to a message and a next action (re-authorize, retry, choose another destination, free space, update rclone). Diagnostics may log the kind, operation, exit code and duration — not stderr, paths, filenames or tokens. A user-triggered export is redacted and reviewed before shipping.

## Provider capabilities

`ProviderCapabilities { server_side_copy, supports_md5, supports_sha256, supports_mod_time, case_sensitive, supports_versioning, supports_trash, supports_resume, pagination }` is required for honest previews and receipts. Defaults are conservative (unknown = unsupported). Capabilities are probed or configured per backend, never inferred from a successful copy. `supports_md5` is informational only: v1 receipts use SHA-256 when available, otherwise size, and never display MD5 as a verification level. Case sensitivity matters for conflict detection: exact-string conflicts are not sufficient on a case-insensitive provider; the preview must use the provider's rule or state that it cannot.

## Schema and compatibility

- `schemas/001_init.sql` is **historical design only** and is not applied. Its `files` table lacks an integer id/FTS/scan state, its state tokens are PascalCase while the journal uses snake_case, and its `transfer_jobs` table was superseded by ADR-0006 (`transfers.jsonl`). Do not build on it.
- `schemas/002_*` does not exist. The implemented source of truth is `crates/catalog/migrations/002_catalog.sql`, applied by `user_version` in a transaction with a `VACUUM INTO` backup before an upgrade from a non-empty older schema.
- Journal wire tokens are pinned by tests; the current format header is `{"olyvo_journal":1}` and pre-header journals are read as legacy. New event types/fields are additive; old builds must drop unknown events rather than corrupt a fold. The journal remains readable plain text; it is metadata, not a secret store.
- `settings.txt` stays theme-only. Account metadata and tokens never enter it.

## Operational constraints

- Never invoke a shell; pass argv arrays.
- Never enable the rclone RC server, even loopback-only.
- Never write the user's `rclone.conf` or call `rclone config create/update` on their behalf. ADR-0012 permits only the separately approved app-owned `~/Library/Application Support/Olyvo/rclone.conf` path under its confirmation/masking/backup rules; S7c/M46 implements that writer.
- Never log argv/env containing tokens, request/response bodies, stderr or filenames by default.
- Keep subprocess, SQLite and file IO off the UI thread; use request IDs/generation tokens.
- Release builds use the user's local rclone (PATH, then /opt/homebrew/bin/rclone and /usr/local/bin/rclone) and verify `>=1.76.0`; Olyvo does not bundle rclone (ADR-0017).
- macOS is the release target; Linux/Windows stay at protocol level until a platform QA task exists. Non-macOS OAuth is disabled until a platform credential store is implemented (pending human approval).
- Do not add telemetry or crash reporting without approval. Auto-update is limited to the signed-release flow in ADR-0016 / docs/UPDATES.md.

## Implemented versus planned

| Area | Today (main `82482d6`) | Target |
| --- | --- | --- |
| Backend models | `CloudPath`, copy plan/preview, job state machine, journal fold with `item_finished` checkpoints, `TransferManifest`/per-file status, `VerificationLevel`, typed backend errors, and the capability-aware receipt/error-template model (R1A/M22; in-memory only, no serde); **728 workspace tests** (728 passed, 1 ignored benchmark; catalog 73, catalog-rclone 36, cli 43, credentials 37, desktop 230, domain 59, journal 36, oauth 68, oauth-spike 13, rclone 109, transfer 24) | M35 desktop consumption of the W4E probe, real OAuth/Keychain onboarding |
| Listing | Adapter: argv `lsjson --max-depth 1` with 30 s timeout/cancel, streaming `lsjson -R` with 64 KiB lines and truncated-stream rejection, separate remote-name parsing, optional `StreamingOptions { files_only, no_mimetype }` (W4C/M23); `catalog-rclone` scans use both flags; W4D/M27 adds non-destructive `create_directory`/`rclone mkdir` (unmanaged and managed), now called by the desktop for planned empty directories (U5/M28); S7a/M44 adds the read-only backend catalog and S7c/M46 the pinned app-owned config path; adapter 109 tests | Imported-name addressing; M35 consumption of the W4E backend probe |
| Transfer engine | `olyvo-transfer`: per-file manifest, approve, execute/verify/retry, journal-before-write, per-item checkpoints, no overwrite/delete/move; 24 tests; wired into the desktop via `TransferService`/`RcloneBackend` | M35 capability data in receipts; real-provider evidence |
| Transfer app | Service-owned `TransferService` (W3/M21): per-file engine, journal, per-item progress, cancel-after-reap, dialog-drop survival, live dock rows; receipt/failure panel via `receipt.rs`/`feedback.rs` (U5/M28); collapsed dock visible on screen, expand/cancel/retry/receipt GUI **unobserved** | On-screen receipt/cancel/retry QA, R2 download/open |
| Receipts | Domain receipt model (R1A/M22) plus the U5/M28 dock receipt dialog: fixed status/verification vocabulary, partial artifacts, capability-derived SHA-256 labels and one shared failure template; receipts stay in memory, never journaled, no sizes/contents | M35 probed labels, real-provider hash probing, screenshot QA |
| Catalog | `olyvo-catalog` backend: migration 002, FTS5 bigram, opt-in scan/refresh/stale/partial/clear, read-only `read_status` (C4/M24) and `recent_files` (C5/M29: `COALESCE(modified_at, indexed_at) DESC`, limit 200, truncated/partial/stale, redacted Debug); 73 tests + 1 ignored benchmark; `catalog-rclone` bridge 36 tests; wired through desktop `CatalogService` (C3/U3/M26) and consumed on Home/Recent (M32): grouped/debounced/cancelled search, index status/scan/cancel/disable/clear, separate recent sources, live-list revalidation; desktop 152 tests | imported-name addressing gap; 1M/UI p95 and screenshot QA (including Recent) |
| Credentials | `olyvo-credentials`: Keychain store, `probe_write`, attributes-only `list`, closed schema 1, no plaintext fallback; 37 tests; live Keychain **BLOCKED `-34018`**; universal config values are never stored in the Keychain or journal | Signed-build roundtrip + real wiring behind O5's gateways |
| OAuth | `crates/oauth` protocol 68 tests; `apps/oauth-spike` 13 tests; O5/M31 UI with mock browser/credential gateways | real OAuth wiring + provider registrations |
| Managed env | Adapter `ManagedEnvBuilder`/`ManagedRclone`: cleared env + allowlist, short-lived access token, no refresh token, `--config=`, absolute rclone; W4D adds managed `create_directory`, W4E adds a read-only capability probe; adapter 109 tests total | real O5 wiring via gateways; imported destinations are not supported |
| App-owned config (ADR-0012) | Implemented in S7a/M44 → S7b/M45 → S7c/M46: typed `config providers` catalog, universal desktop form with masked secrets and exposure warnings, app-owned `rclone.conf` sink (`0600`/`0700`, immutable generation backups, automatic restore, user-confirmed rollback), config-aware Browse and live-probe gating; no user-config access. S7d generic OAuth/provider registration remains unapproved | Real-credential write → Browse GUI verification; generic OAuth/provider setup (S7d, not approved) |
| Shell | Single-window shell merged (W5A/M11): sidebar routes, Kit `DataTable`/`TableState` Browse with multi-select/keyboard/filter/sort, `EchoTracker`, optional inspector, two-pane toggle, `window.txt` geometry/route restore; W3 added service-backed live dock rows, U5/M28 added the receipt/failure dialogs, and S7b/M45/S7c/M46 added the universal Add Cloud form and app-owned config sink; collapsed dock visible on screen, other GUI flows **unobserved**, with the Add Cloud form/list/search observed on 2026-11-17 but not a real-credential write | On-screen shell/receipt/cancel/retry QA and real-credential config flow |
| Download/open | None | Temp download + default app + receipt |
| CLI | `doctor`, `remotes`, `ls`, `plan-copy`, `transfers`, `catalog status` (C4/M24; 43 tests) | Add read-only `search`; no writes |
