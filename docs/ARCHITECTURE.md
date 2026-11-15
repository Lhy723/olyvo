# Architecture and boundaries

Status: target architecture for the 2026-11-15 reset (direction B, ADR-0007). The left column of each table says what exists today; **planned** means designed here but not implemented. Do not infer an implementation from a diagram.

## Package map

```mermaid
flowchart LR
    subgraph UI
      D[apps/desktop<br/>GPUI Kit shell]
      C[apps/cli<br/>read-only diagnostics]
    end
    subgraph Services
      T[olyvo-transfer<br/>planned]
      K[olyvo-catalog<br/>planned]
      O[olyvo-oauth<br/>planned]
      CR[olyvo-credentials<br/>planned]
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
    T --> R
    K --> DM
    O --> CR
    O --> DM
    CR --> DM
    R --> DM
    R --> P[rclone CLI subprocess]
    P --> S[user providers]
```

## Crates

| Crate | Status | Responsibility | May depend on | Must not depend on |
| --- | --- | --- | --- | --- |
| `crates/domain` (`olyvo-domain`) | implemented, extend | Pure models: `CloudPath`, `CloudEntry`, `CopyPlan`/`CopyPreview`, `TransferState`/`CopyJob`, journal event model, `ProviderCapabilities`, `TransferErrorKind`, generic `SecretString` (redacted/zeroizing; no token semantics) | `serde`, `zeroize` (new) | GPUI, rclone, journal, SQLite, network, OS credential APIs |
| `crates/journal` (`olyvo-journal`) | implemented, extend | Append-only `transfers.jsonl`, fsync-before-write, corruption-tolerant load, fold support, platform data directory; planned rotation/lock/version/parent-fsync | std, serde, `olyvo-domain` (for shared record types only) | GPUI, rclone, network, credential APIs |
| `crates/rclone-adapter` (`olyvo-rclone`) | implemented, harden | Argv-safe subprocess: `listremotes`, `lsjson`, `copy`/`copyto`; planned streaming recursive list, timeouts, cancellation, managed-account env builder, typed errors | std, serde, `olyvo-domain` (including `SecretString`) | GPUI, SQLite, Keychain/credentials crate, OAuth HTTP, shell invocation |
| `crates/transfer` (`olyvo-transfer`) | **planned** | UI-free transfer engine: plan/approval, folder manifest, execution, cancel, verification, retry planning, journal coordination; shared by desktop/CLI | `olyvo-domain`, `olyvo-journal`, the `RemoteBackend` trait | GPUI, SQLite, Keychain, network (except through the backend trait) |
| `crates/catalog` (`olyvo-catalog`) | **planned** | SQLite FTS5 schema/migrations, CJK bigram grams, query builder/escaping, read/write connections, scan state machine, stale metadata, tier ranking; no content | `rusqlite` (bundled), `olyvo-domain`; a `ListingSource` trait implemented by the caller | GPUI, rclone, network, Keychain (SQLCipher keys arrive through a trait) |
| `crates/oauth` (`olyvo-oauth`) | **planned** | PKCE S256, loopback listener, authorization/token/refresh/revoke, provider configs and scope checks; returns credentials through the store trait | HTTP/TLS client, `olyvo-credentials` (types/store trait) | GPUI, rclone, SQLite |
| `crates/credentials` (`olyvo-credentials`) | **planned** | Credential store trait, macOS data-protection Keychain implementation, in-memory fake; uses `olyvo-domain::SecretString`; no plaintext fallback | Security.framework (`security-framework`/`core-foundation`), `zeroize`, `olyvo-domain` | GPUI, rclone, SQLite, network |
| `apps/desktop` | rewrite shell | GPUI views, `SessionStore`/reducer, effects, transfer dock, onboarding; owns no token | all of the above through services | direct journal/rclone calls in view modules; token values in state |
| `apps/cli` | keep, extend read-only | `doctor`, `remotes`, `ls`, `plan-copy`, `transfers`; planned `catalog status` | domain, journal, adapter, transfer (read-only) | write commands, UI |

`RemoteBackend` is the boundary that lets `olyvo-transfer` and `olyvo-catalog` be tested without a real rclone. It lives in `olyvo-rclone` (or a small `backend` module) and is implemented by `RcloneCli` plus test fakes. The desktop/CLI composition root injects the concrete backend; views and domain never see it. For the catalog, the desktop/CLI supplies a small adapter from `RcloneCli` to the catalog's `ListingSource` trait; `olyvo-rclone` does not depend on `olyvo-catalog`.

## Boundary rules

1. **`domain` is pure.** No I/O, no process, no SQLite, no GPUI, no token persistence. `CloudPath` stays remote-relative (never a local filesystem path).
2. **`journal` is local storage.** No UI, no rclone, no network, no credentials. It is the durability boundary, not an orchestrator.
3. **`rclone-adapter` is a process adapter.** No shell (`sh -c`, `cmd /c`), no RC server, no config dumps, no `rclone config` writes, no OAuth HTTP. It receives an access token only at the env-builder boundary; it never reads Keychain.
4. **`transfer` owns task state.** It survives view destruction. No view may own a running task, and closing a dialog must not detach a run from its journal/result path.
5. **`catalog` never lists remotes itself.** It consumes a streaming listing source; the caller (desktop service or CLI) wires `rclone-adapter` to it. `cargo tree -p olyvo-catalog` must contain no HTTP/TLS/rclone crate.
6. **`oauth` never stores tokens.** It exchanges and refreshes them and hands them to `credentials`. It never imports GPUI or rclone.
7. **`credentials` never falls back to plaintext.** If the Keychain is unavailable, the account flow fails with an actionable error; it must not write a token file.
8. **UI holds no token.** `apps/desktop` stores account IDs and display models. Token values exist only in the credential, OAuth and adapter boundary code, in local variables, for the shortest possible lifetime.
9. **Enforcement.** `scripts/check_scaffold.py` already rejects some forbidden imports and unsafe commands; it must grow checks for the new crates (catalog no network/rclone, credentials no plaintext, transfer no GPUI) as those crates land. Review also greps for `gpui_kit` imports in non-UI crates and `olyvo_rclone`/`olyvo_journal` imports in view modules.

## Desktop state ownership

The current `OlyvoApp` coordinates two pane entities, a details view and a dialog-owned copy task. That ownership is the structural cause of P0-3 (closing the dialog loses the task) and P0-4 (nominal progress). The target shell replaces it with:

- **`SessionStore`** — the single owner of: accounts and their live status, current route, per-pane path/history/selection/filter, search query/results/state, inspector selection, transfer dock snapshot, banners and toasts.
- **Reducer** — `Command` in, `Effect` out, `Event` back in. Effects are async background jobs (listing, probe, search, transfer, OAuth) tagged with a request ID. The reducer discards stale responses; views never keep their own generation counters.
- **Services** — thin application services around `olyvo-transfer`, `olyvo-catalog`, `olyvo-oauth`/`credentials` and the rclone backend. They are the only place that touches those crates; view modules import snapshots and commands only.
- **Views** — render an immutable snapshot and dispatch commands. No business logic, no `Rc<dyn Fn>` cross-module callbacks, no subprocess or database calls on the UI thread.
- **Task lifetime** — a transfer is owned by the transfer service, not by a dialog or the dock. Closing or collapsing the dock, navigating away or switching routes does not cancel or detach it.

This is a rewrite of the shell, not of the backend. `crates/domain`, `crates/journal` and `crates/rclone-adapter` keep their invariants and tests.

## Data directory

Resolved by `olyvo_journal::default_data_dir()`:

| Platform | Path |
| --- | --- |
| macOS | `~/Library/Application Support/Olyvo/` |
| Linux | `$XDG_DATA_HOME/olyvo/` else `~/.local/share/olyvo/` |
| Windows | `%APPDATA%\Olyvo\` |

Contents (planned unless marked):

| File | Status | Contents |
| --- | --- | --- |
| `transfers.jsonl` | implemented | Append-only transfer journal: run id, source/destination, item names/kinds/statuses, timestamps. No contents, sizes, credentials or rclone output. |
| `settings.txt` | implemented | Theme mode only. Never credentials. |
| `catalog.sqlite3` (+`-wal`, `-shm`) | planned | Filename metadata index; opt-in. |
| `logs/` | planned | Redacted diagnostic logs; no filenames, paths, queries or tokens. |

Permissions: directory `0700`, every file `0600` (Unix). The catalog must pre-create the database with mode `0600` before SQLite opens it; WAL and SHM inherit the mode. **Current defect:** `crates/journal` uses `create_dir_all` + default `OpenOptions`, so with a default umask the directory is `0755` and `transfers.jsonl` is `0644`. Fixing this is task F4; catalog must not copy the pattern.

## Account model

Two account kinds coexist:

1. **Olyvo accounts** — created by in-app OAuth. Identity is the provider's stable account id (`provider:account_id`), not the email address. The rclone remote name is opaque (`olyvo_<p>_<shortid>`) and must match `[a-z0-9_]` for the env-variable mapping. The display name lives in local account metadata; emails never enter remote names, journal paths or index rows.
2. **Imported rclone remotes** — discovered by `listremotes`, read-only from Olyvo's perspective. rclone owns their credentials; Olyvo never reads the config file. Display names may be prettified, raw names stay in tooltips.

The sidebar groups both kinds by provider. “Connected” is only shown after a live `rclone lsd`/`lsjson` probe (or an OAuth-scoped probe) succeeds; local metadata alone is never enough.

## Listing lifecycle

**Implemented:** `lsjson --max-depth 1` via an argument vector, full stdout buffered, no timeout/cancel; remote names are validated through `CloudPath`, so a legal rclone name with a space, `+` or `@` fails the whole list (P0-2). Target:

1. User selects account/path.
2. `CloudPath` rejects traversal; remote-name validation is separate from path validation.
3. The effect calls the backend with a timeout and a cancellation token; it never runs on the UI thread.
4. The adapter runs `rclone lsjson --max-depth 1 --no-mimetype <remote:path>` with no shell, parses entries defensively (skip/count malformed rows; reject the response only above a threshold).
5. The result returns through a request ID; the reducer discards stale responses.
6. Errors are typed (`auth`, `permission`, `quota`, `network`, `not_found`, `invalid_response`, `timeout`, `unknown`), not raw stderr.

For recursive scans and folder manifests, the adapter gains a **streaming** API that parses `lsjson -R` line by line (rclone v1.76 prints one object per line between `[` and `]`), checks cancellation per row and never buffers the whole tree. The current `Command::output()` path must not be reused for catalogs or folder manifests.

## Transfer lifecycle

### Implemented today

`CopyPlan`/`CopyPreview` validates source/destination, rejects recursive destinations, detects exact-name conflicts and computes counts/totals. The dialog lists exact top-level items; `CopyJob` walks the state machine; `copy_item` runs `rclone copyto`/`copy` with `--ignore-existing`, null stdio and a 100 ms cancellation poll that kills and reaps the child. `started` is flushed to `transfers.jsonl` before the first write; `finished` records per-item status and verification issues. On restart, a start without a finish is `Interrupted`; retry reopens the confirmation dialog. Verification is presence/kind/known size; folders are only checked for top-level existence. A folder is one item, so progress is `0/1` and a retried folder is skipped wholesale — the root cause of P0-1/P0-4.

### Target pipeline

1. **Draft** — selection (files and folders) plus destination.
2. **Plan** — expand folders into a per-file manifest (streaming source listing), list the destination prefix for conflicts, compute counts/known bytes, choose per-file conflict decisions (default skip). The preview must say when a folder's size is unknown until listing completes.
3. **Approve** — human confirmation of source, destination, manifest summary, conflict policy and verification level. No automatic approval.
4. **Persist** — write `started` with the manifest identity and items (names/kinds only; sizes stay in memory and are re-derived on retry); `sync_data()` before the first remote write. If it cannot be persisted, no copy starts.
5. **Execute** — copy files one at a time (or a bounded small concurrency) with `--ignore-existing`; append per-item completion events (or periodic checkpoints) so a crash preserves confirmed items; cancellation kills and reaps the child and records `Cancelled`.
6. **Verify** — per file: presence, kind, size; hash only when the provider exposes one and the user chose hash verification. A folder is verified only when every manifest file is confirmed. Distinguish `copied — unverified`, `verified — size`, `verified — SHA-256`, `skipped — same name`, `failed`, and partial results.
7. **Finish** — append `finished` with terminal state, per-item statuses, verification level and partial artifacts; refresh the destination view.
8. **Retry** — only from an explicit user action; re-list the destination, retry only items not confirmed copied, re-confirm. Never auto-resume. A retried folder must never be skipped as a whole.

**Progress:** per-item `N/M` always; bytes/total when file sizes are known; speed/ETA only if a trustworthy source exists. v1 does not parse `--stats` text or stderr. `--use-json-log --stats=1s` is a future option only after a security review of the output format and redaction. If no byte source exists, show an indeterminate bar and per-item counts — never a fake percentage or ETA.

**Journal evolution:** the terminal-only format is backward compatible; per-item events are additive and carry an event type/version. Old builds must ignore unknown event types rather than corrupt the fold; the wire-format test pins the tokens. Rotation/locking/parent-directory fsync are planned hardening, not present.

## OAuth token lifecycle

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
- **No config writes, no RC.** `rclone config create/update` persists tokens and leaves a `.old` backup; `rclone authorize` prints tokens to stdout, uses a fixed port and backend defaults without PKCE/minimal scopes; RC is equivalent to shell access. All three are rejected (ADR-0009).
- **Provider scopes:** Google Drive `drive.readonly` in v1; OneDrive `Files.Read` + `Files.ReadWrite` + `offline_access` + `User.Read`; Dropbox `account_info.read` + `files.metadata.read` + `files.content.read` + `files.content.write`. **`Files.ReadWrite` and `files.content.write` are broad write scopes that technically permit delete/move; the no-delete/no-move/no-overwrite guarantee is enforced by argv/code (`copy`/`copyto`, `--ignore-existing`, no `sync`/`delete`/`move`/`purge`, conflict skip before the adapter), not by OAuth scope.** No separate sharing scope is requested. Google write scopes are a separate approval; copying *to* Google uses an imported rclone remote until approved.
- **Failure mapping:** `invalid_grant`/`access_denied` → re-authorize; network → retry; missing scope → name the capability that will not work; `errSecMissingEntitlement` → “this build cannot use the system keychain; install the signed build”; expired access token → refresh once, then re-authorize.
- **UI boundary:** views receive account cards, never tokens. A view-model test constructs a sentinel token and asserts no rendered string contains it.

## Catalog scan and search lifecycle

**Schema (design, migration 002):** `accounts` (one row per rclone name, opt-in flag, scan status/generation/count), `dirs` (bounded refresh queue with `last_listed_at`/`last_status`), `entries` (integer id = FTS rowid, account, remote-relative path, kind, size, modified, indexed_at, generation, unique `(account_id, path)`), `entries_fts` (`grams`, `content=''`, `contentless_delete=1`, `unicode61`). `PRAGMA application_id` identifies the file; `user_version` is the only migration version. No name duplication, no MIME/hash/content/thumbnail.

**Scan:**

1. Global `indexing_enabled` is false by default; each account is disabled by default. Both must be enabled, and the user must read the privacy note and confirm.
2. First scan: `generation += 1`, status `running`; stream `rclone lsjson -R --no-mimetype --files-only` (limits: 250k entries/account, 15 min, depth 64, `--tpslimit 8`, `--checkers 4`); upsert in batches of 1,000 inside a transaction, writing base and FTS rows together.
3. Success: delete rows with an older generation in the same transaction, set `complete`, update count/time.
4. Cancel/failure/crash: delete nothing; keep the partial generation and mark `cancelled`/`error`/`partial`. A `running` status found at startup becomes `partial`; no automatic resume.
5. Bounded refresh: up to 100 directories or 10 minutes per round, oldest `last_listed_at` first, current browse directory first. A failed listing only marks `error`; it never deletes rows. An empty successful directory deletes its direct children.
6. Event-driven freshness: every normal browse upserts its `--max-depth 1` result through the same code path.
7. Disconnect cleanup only after a successful probe confirms the remote is gone; never clean up when rclone is missing or probing failed.
8. One-click clear deletes `catalog.sqlite3`, `-wal` and `-shm` (because `DELETE` + checkpoint leaves recoverable pages), then recreates an empty `0600` database.

**Search:** normalize NFKC + lowercase; split into writing-system runs. CJK/kana/Hangul runs of length ≥2 produce all adjacent 2-character bigrams; ASCII runs become prefix terms; every term is ANDed. The query builder never interpolates raw FTS5 syntax. A CJK query becomes a quoted phrase of bigrams, which preserves order/adjacency and matches `LIKE` semantics. Fallback: single CJK characters, emoji/symbol-only queries, and low-hit short terms use a bounded `LIKE` scan with an interrupt handle. Ranking: bm25 candidate set (limit 500), then Rust tiers exact → prefix → token-prefix → substring, with modified-desc/path tie-breaks. Results group by account, cap 50 per group / 200 total, and carry `indexed_at`. Queries never hit the network; every action revalidates first.

**Measured basis (2026-11-15, 1M synthetic names):** bigram recall equals `LIKE` (100%) while `unicode61` is 0–14.2% for 2-character Chinese and `trigram` MATCH is 0 for 2-character queries; join + bm25 p50 23.9 ms / p95 76.4 ms; full DB 176.5 MB, FTS 35.6 MB; batch upsert ~86k/s. These are survey measurements, not re-run by this document. Targets: p95 ≤120 ms warm at 1M, DB ≤250 MB, scan ≥50k/s, cancel ≤1 s, query cancel ≤100 ms.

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
- `schemas/002_*` (when added) is a design artifact; the source of truth for catalog migrations is `crates/catalog/migrations/`, applied by `user_version` in a transaction with a `VACUUM INTO` backup before upgrade.
- Journal wire tokens are pinned by tests. New event types/fields are additive; old builds must drop unknown events rather than corrupt a fold. The journal remains readable plain text; it is metadata, not a secret store.
- `settings.txt` stays theme-only. Account metadata and tokens never enter it.

## Operational constraints

- Never invoke a shell; pass argv arrays.
- Never enable the rclone RC server, even loopback-only.
- Never write `rclone.conf` or call `rclone config create/update` on the user's behalf.
- Never log argv/env containing tokens, request/response bodies, stderr or filenames by default.
- Keep subprocess, SQLite and file IO off the UI thread; use request IDs/generation tokens.
- Release builds use an absolute, bundled, signed rclone path and verify `>=1.76.0`; development may use `PATH` with a warning.
- macOS is the release target; Linux/Windows stay at protocol level until a platform QA task exists. Non-macOS OAuth is disabled until a platform credential store is implemented (pending human approval).
- Do not add telemetry, crash reporting or auto-update without approval.

## Implemented versus planned

| Area | Today | Target |
| --- | --- | --- |
| Backend models | `CloudPath`, copy plan/preview, job state machine, journal fold; 57 backend tests (73 workspace) | Add manifest/per-file status, capabilities, typed errors, secret wrapper |
| Listing | `lsjson --max-depth 1`, full buffer, no timeout; remote-name bug | Streaming, timeouts, cancellation, separate remote-name rules |
| Transfer | Dialog-owned, top-level items, presence/size verification, folder retry broken | Service-owned, per-file manifest/journal, real progress, per-file verification, safe retry |
| Catalog | None (`schemas/001` only) | SQLite FTS5 + bigram, opt-in scan/refresh, search UI |
| OAuth | None (terminal `rclone config` guidance) | PKCE + loopback + Keychain + env injection |
| Shell | Two-pane + modal dialog + 280 px inspector | Single-window search-first shell + dock + optional inspector/two-pane |
| Download/open | None | Temp download + default app + receipt |
| CLI | `doctor`, `remotes`, `ls`, `plan-copy`, `transfers` | Add read-only `catalog status`/`search`; no writes |
