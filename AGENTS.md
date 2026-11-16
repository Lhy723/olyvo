# Agent operating contract — Olyvo

> **MUST READ before any edits.** Applies to omp/Oh My Pi, Codex, Claude Code, Cursor and any autonomous coding agent.

## Mission

Build a local-first **multi-cloud workbench** for macOS: one search box across the user's cloud accounts, a calm single-window browser, and a safe cross-cloud copy path whose results are verifiable. Direction B was chosen by the project owner on 2026-11-15 (ADR-0007); the repo contains a merged single-window shell (W5A/M11) and an application-owned `TransferService` (W3/M21), not the target product.

The backend crates (`domain`, `journal`, `rclone-adapter`, `transfer`, `catalog`, `catalog-rclone`, `credentials`, `oauth`) are implemented on main and keep their boundaries. W5A/M11 merged the single-window shell and `SessionStore` at `4305210`; W3/M21 merged the app-owned transfer service, per-file engine, live progress/dock and approval-only copy dialog at `08fb224`; R1A/M22 (domain receipt/error-template model), W4C/M23 (adapter `StreamingOptions`, catalog scans with `--files-only --no-mimetype`), C4/M24 (read-only `catalog status`) and W4D/M27 (non-destructive adapter `create_directory`/`rclone mkdir`) are merged. C3/U3 merged as M26 at `0f6ce6b`: the desktop calls `olyvo-catalog`/`olyvo-catalog-rclone` through a background `CatalogService` for opt-in indexing, scan/cancel/clear and debounced grouped search; result actions re-list the parent folder and copy through W3's approval dialog. C5/M29 merged at `3d24134`: `olyvo-catalog` has a read-only `recent_files` query (ordering, limit 200, truncated/partial/stale flags). W4E/M33 merged at `ebb456f`: the adapter probes `rclone backend features` with conservative capabilities and typed failures; the desktop still uses declared capabilities, and consuming the probe is M35. M32 (`df031aa`) wired `recent_files` into Home/Recent: the index-backed recent list and the local journal copy records are shown as separate sources with truncated/partial/stale notices, never merged into one invented list. O5/M31 merged at `6aa23cc`: the Accounts/onboarding UI uses explicitly labelled mock gateways (real OAuth/Keychain crates are not linked); real OAuth and Keychain remain **BLOCKED `-34018`** without the entitlement/profile, and no account is shown connected without a live probe. U5/M28 merged at `12df70e`: the dock exposes a capability-derived per-file receipt, partial artifacts and the unified failure template; retry still reopens the approval dialog; W4D's `rclone mkdir` is wired into the desktop for planned empty directories. Main `df031aa` has **632 workspace tests** (catalog 73, catalog-rclone 36, cli 43, credentials 37, desktop 152, domain 59, journal 36, oauth 68, oauth-spike 13, rclone 91, transfer 24; 1 ignored 1M benchmark). P0-1/P0-3/P0-4 are addressed in code and service tests, but GUI close/cancel/retry/receipt/progress, onboarding and Recent are unobserved, so they are not marked closed on screen evidence. The next wave is M35 capability consumption, R2 download/open, U6 DnD/IME and R3 packaging/signing (R4 release QA follows); distribution/Keychain on real hardware, real accounts, provider hash probing, the GUI and the 1M benchmark remain unverified.

## Non-negotiables

1. **Data safety first.** Do not implement delete, move, overwrite or sync without a human-reviewed confirmation UI, dry run, conflict strategy, partial-artifact reporting and replayable tests. `rclone sync` may DELETE files; it is forbidden. v1 is copy-only; upload is not approved either. W4D's non-destructive, idempotent `rclone mkdir` is the only permitted directory creation; U5/M28 wired it into the desktop only for planned empty directories.
2. **Credential isolation.** Never print, log or persist tokens, secrets, config contents or stderr that may contain them. The UI holds no token. In the cleared rclone environment the only bearer credential is a short-lived access token; no refresh token or Microsoft/Dropbox client secret is ever present; Google’s public desktop `client_secret` may be present because rclone requires it and is not a bearer credential. Refresh tokens live only in the Keychain and process memory. Never enable the rclone RC server or write `rclone.conf`.
3. **Never fake state.** A displayed account is “connected” only after a live probe. Progress, verification level, index freshness and partial results must be reported honestly; an incomplete transfer is never “completed”. Demo/test fixtures must be labeled; remotes come from rclone/OAuth, never hardcoded.
4. **Small changes.** One Task ID per branch/PR; prefer a minimal, complete vertical slice over new abstractions. Do not start a task whose dependency or human approval is missing.
5. **Respect boundaries.** `domain` has no I/O/UI/rclone/SQLite/secret types. `journal` has no UI/rclone/network. `rclone-adapter` has no GPUI/Keychain and its managed env builder carries no refresh token. `catalog` has no GPUI/rclone/network; `catalog-rclone` is the only composition crate that knows both catalog and adapter. `oauth` has no GPUI/rclone/SQLite and does not depend on `credentials`; `credentials` has no plaintext fallback. Views in `desktop` do not call rclone/journal/catalog directly; the transfer task is owned by a service, not a dialog, and the index/search surface goes through `CatalogService`.
6. **UX consistency.** Any user-visible error explains what happened, what state was preserved and what to try. No raw stderr, exit codes alone or “unknown error”. Do not bury errors in logs.
7. **Pins and dependencies.** GPUI Kit stays `=0.9.0` until a separate approved upgrade task. The minimal dependency set (HTTP/TLS, Security framework, SQLite, crypto, URL) was approved 2026-11-15; additional direct dependencies require a new approval. A transitive entry in `Cargo.lock` is not approval.
8. **Environment honesty.** If a test or GUI check cannot run, say why, which checks ran and which remain unverified. Never claim a window was observed when only the process/window list was checked.
9. **Catalog privacy.** Opt-in only, default off; filename metadata only (no contents, hashes, thumbnails, OCR); local only; `0700`/`0600`; clear deletes DB/WAL/SHM; logs contain no query, filename or path.
10. **No silent direction changes.** B, GPUI, macOS-first and OAuth are recorded decisions. Do not re-litigate them in code or docs; if an engineering gate fails, record the failure and escalate. Switching stack/transport/security architecture requires a new ADR and human approval.

## Agent workflow

- Read `docs/PRODUCT.md`, `docs/ARCHITECTURE.md`, `docs/DESIGN.md`, `docs/SECURITY.md`, `docs/ROADMAP.md`, `docs/TASKS.md`, `docs/DEVELOPMENT.md` and the relevant ADRs before editing.
- Pick the top unblocked task in `docs/TASKS.md`; do not skip a P0 or a gate.
- State a short plan and the affected files before implementing.
- Run at least `cargo fmt --all -- --check`, `cargo test --workspace`, `cargo clippy --workspace --all-targets -- -D warnings` and `python3 scripts/check_scaffold.py`.
- Add tests for boundary conditions and explain the UX impact. Security work needs sentinel/permission tests; UI work needs on-screen evidence.
- Update `docs/DECISIONS.md` (dated note/ADR), `docs/TASKS.md` and `CHANGELOG.md` when behavior or a decision changes.
- Request human approval before: destructive actions, new OAuth scopes/providers, switching transport/security architecture, collecting telemetry, adding paid services, changing licensing, or adding the dependencies listed in `docs/DECISIONS.md`.

## Implementation notes

- Use `gpui_kit::application().with_assets(...)`, `gpui_kit::init(cx)` and `gpui_kit::open_window(...)` as documented by GPUI Kit 0.9.0.
- Build UI from GPUI Kit components (Sidebar, DataTable, Alert, Button, Icon, Spinner, StatusBar, Dock, Dialog/Sheet, Resizable) and read colors from `cx.theme()` tokens. No hardcoded hex, no hand-rolled replacements for components the Kit provides. Persistent text uses `SharedString`; element IDs come from stable domain values, never mutable indices.
- The target shell is a single-window, search-first IA: Home/Search, Browse (single window; two panes as an advanced toggle), optional Inspector, bottom Transfer dock. Do not reintroduce modal-only copy or a permanent empty details column. See `docs/DESIGN.md`.
- Never block the GPUI UI thread on subprocess, SQLite or file IO. Use background effects, request IDs and generation guards; no per-view generation counters once `SessionStore` exists.
- `CloudPath` is remote-relative, never a local filesystem path. Remote-name rules are separate from path rules (rclone allows spaces, `+`, `@`; Olyvo-generated names use `[a-z0-9_]`).
- Transfer pipeline: plan (expand folders to a per-file manifest) → approve → persist `started` + fsync **before the first remote write** → execute with per-item events → verify per file → journal `finished` → retry only after reconfirmation. Never auto-resume; never skip a whole folder as the retry unit.
- Copy argv is `copy`/`copyto` with `--ignore-existing`; W4D adds only non-destructive `mkdir`; no sync/delete/move/purge; no shell; null stdio for copy. Cancellation kills **and reaps** the child.
- Journal wire tokens are pinned; new events/fields are additive and old builds must drop unknown events. Journal/settings contain no credentials, sizes or contents.
- OAuth: PKCE S256 + state + 127.0.0.1 loopback + system browser; refresh token only in the data-protection Keychain; access token only in memory and the child env; refresh 10 minutes before expiry; single-flight; Microsoft rotates, Google/Dropbox keep the old token if none is returned; `invalid_grant` → re-authorize.
- Catalog: SQLite FTS5 + application-level CJK bigram + contentless-delete; NFKC/lowercase; ASCII prefix terms; quoted bigram phrases for CJK; bounded `LIKE` fallback; bm25 candidates re-ranked in Rust; no FTS syntax interpolation. Migrations live in `crates/catalog/migrations/`; `schemas/001` is historical. The desktop `CatalogService` is the only owner of the `Catalog` handle; scan and search share the handle, so a search waits while a scan runs. Search results are a snapshot: reveal/copy re-list the parent folder first. C5/M29 adds a read-only `Catalog::recent_files` query (`COALESCE(modified_at, indexed_at) DESC`, limit 200, truncated/partial/stale, redacted `Debug`); M32 wires it into Home/Recent as an index snapshot shown separately from local journal copy records. Cmd-K focuses the search field.
- Provider capabilities (`server_side_copy`, hash availability, timestamps, case sensitivity, versioning) must be explicit; never infer “verified” from a successful copy. W4E/M33 probes backend features in `rclone-adapter` and defaults missing fields to unknown; M35 must wire the typed result into the desktop receipt path before any probed label is claimed. The O5 gateway is a mock: it opens no browser, writes no Keychain item and creates no account.
- Unit tests in files that glob-import the Kit must not `use super::*` (GPUI's re-exported `test` macro shadows `#[test]`); put them in a separate module with explicit imports.
- DnD is an enhancement gated by a spike; the keyboard/“Copy to…” path is the baseline. Chinese IME QA covers filter → results → preview → destination picker.

## Commands

```bash
python3 scripts/check_scaffold.py
cargo fmt --all -- --check
cargo test --workspace
cargo clippy --workspace --all-targets -- -D warnings
cargo run -p olyvo-cli -- doctor
cargo run -p olyvo-cli -- transfers
cargo run -p olyvo-desktop
cargo test -p olyvo-transfer -p olyvo-catalog -p olyvo-catalog-rclone -p olyvo-credentials -p olyvo-oauth -p olyvo-oauth-spike
cargo test --release -p olyvo-catalog --test benchmark_1m -- --ignored --nocapture
```

CI must run the workspace tests (including journal/desktop/credentials/oauth) and workspace clippy; the macOS `mac-workspace` job runs `cargo test --workspace`, while the Ubuntu `headless` job still omits the newer portable crates. Do not merge with a red test that covers the change.

## Definition of Done

A change is done only if acceptance criteria and tests pass, docs match code, no secrets leak, and GUI behavior was actually observed on a real supported OS when UI changed. For security work, the sentinel and permission tests pass. For docs, `check_scaffold.py` passes and no stale assertion remains. Never claim a UI or a credential control was verified when it was not.
