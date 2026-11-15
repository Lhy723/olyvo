# Agent-ready task queue

> Agents: choose **one** task at a time. One Task ID per branch/PR. Mark a task done only with commands, tests or on-screen evidence that match its acceptance. The default branch remains non-destructive: no delete, move, overwrite or sync.
>
> Status: reset 2026-11-15 (direction B, ADR-0007). The historical T00–T05b record at the bottom describes what was built before this reset; it is not the current plan.

## Current state (2026-11-15)

- **Works:** native GPUI window; rclone detection; two-pane browse with history/filter/sort/selection; copy-only execution with confirmation, skip-on-conflict, cancellation, presence/size verification; durable `transfers.jsonl` with interruption recovery and retry-after-confirmation; read-only CLI; 73 tests pass locally (`cargo test --workspace`, verified on code baseline `620cef2` in this worktree: domain 34, journal 9, rclone 14, desktop 16).
- **Not trustworthy:** folder copy completion/retry (P0-1); remote names with spaces/`+`/`@` (P0-2); task ownership during a copy (P0-3); progress (P0-4).
- **Missing:** catalog/search, OAuth onboarding, home/recent, download/open, background transfer dock, receipts, multi-select, packaging/signing.
- **Quality gaps:** CI omits journal/desktop tests; the data directory uses the default umask; desktop is 3,822 production lines with 586 test lines.

## P0 — close before building new surfaces

### P0-1 — Folder copy “completed/retry” is not trustworthy

Evidence: exact-name folder conflicts are treated as one item (`crates/domain/src/lib.rs`, `CopyPreview`), a retry passes the existing folder as one conflicting item (`apps/desktop/src/transfers.rs`), `copy_plan.rs` skips it before the adapter and verifies only top-level existence, then reports `Completed` with “skipped 1”. A partially copied folder can be reported as done.

Acceptance: folders expand to a per-file manifest; verification is per file (presence/kind/size, hash when supported); a retry retries only unconfirmed files and never skips the whole folder; the summary distinguishes partial/failed/skipped; regression test with a half-copied folder and a destination that already contains some files; no silent overwrite.

### P0-2 — Legal rclone remote names break the whole app

Evidence: `parse_remotes` validates each name through `CloudPath`, which only allows ASCII alphanumerics and `_-.`; rclone allows spaces, `+`, `@`. A single such name makes `listremotes` fail as `InvalidResponse`, and the desktop shows `RcloneBroken` with reinstall/re-authorize advice.

Acceptance: remote-name parsing is independent of path validation; a legal name with space/`+`/`@` (and a documented Unicode policy) lists correctly; malformed rows are counted/skipped rather than failing the list; regression tests; the error page no longer misdiagnoses this case.

### P0-3 — Closing the copy dialog can detach a running task

Evidence: `CopyPlanState` is owned by the dialog; gpui-component’s Dialog defaults allow Esc, overlay click and the title-bar close button; the footer does not cover those paths. The task can continue while its result/journal/target refresh is lost.

Acceptance: the transfer task is owned by an application-level service, not a view; navigating away or closing/collapsing the dialog/dock does not cancel or detach it; if a close path exists during a run, it is either disabled or explicitly asks “keep running in the background”; tests prove the task finishes and journals after the dialog is dropped.

### P0-4 — Progress is nominal and the copy blocks the window

Evidence: `run_copy` returns once after the whole run; `apply_copy_results` updates once; a folder is `0/1`; the adapter uses `--stats=0` and discards output; the dialog overlays the window.

Acceptance: progress updates at ≥1 Hz during a run; per-item `N/M` always; bytes/total when known; speed/ETA only from a trustworthy source, otherwise explicitly indeterminate; no fake 100% before verification; cancellation confirms only after the child is killed and reaped; browsing remains usable during a copy. The minimum is a close-to-background path (P0-3) or a non-modal progress surface; the full dock is U5. Phase 1 may keep the existing dialog as the approval surface only if it can be dismissed without detaching the task.

## Cross-cutting gaps

### G-CI — CI does not run the safety tests

`.github/workflows/ci.yml` tests only `olyvo-domain`, `olyvo-rclone` and `olyvo-cli`; the macOS job runs only `cargo check -p olyvo-desktop`. The 9 journal tests and 16 desktop tests (journal-before-write, conflict skipping) never run in CI.

Acceptance: CI runs `cargo test --workspace` and `cargo clippy --workspace --all-targets -- -D warnings`; the macOS job runs the desktop tests, not just `check`; a deliberately broken journal-order test fails CI; Keychain integration tests are gated by an environment variable and skipped on CI; no real accounts or network.

### G-DATA — Data directory permissions follow the umask

`crates/journal` uses `create_dir_all` + default `OpenOptions`, yielding `0755`/`0644`. Target: `0700` directory, `0600` files, with existing modes corrected on open and a `stat` test. Catalog must use the same helper, not its own copy.

### G-KIT — GPUI Kit 0.9.1 security upgrade (secondary)

The repo pins `=0.9.0`; 0.9.1 (2026-11-09) upgrades `rustls-webpki`/`webpki-root-certs` for CVE-2026-111943 (severity unconfirmed). This is a separate, human-approved dependency task; do not fold it into a feature PR and do not silently change the pin.

## Phase 1 — Foundation

### F1 — Transfer engine (`olyvo-transfer`)

Goal: move plan/approve/execute/verify/retry/journal coordination out of the UI into a UI-free crate.

Scope: new `crates/transfer`; domain gains a per-file manifest/item model and verification level; journal gains additive per-item completion events (or checkpoints); engine API used by desktop and CLI; a fake backend for tests. No GPUI, no rclone concrete client inside the engine (inject the `RemoteBackend` trait).

Acceptance: plan expands folders; approval is explicit; `started` is persisted before the first write; execute emits per-item events and reaps a cancelled child; verify is per file; retry re-lists the destination and retries only unconfirmed files; no auto-resume; tests cover half-copied folders, conflict, cancellation, journal failure, corrupt journal and a backend error; no overwrite/delete/move/sync argv.

Depends: F2 for streaming listings in end-to-end fixtures; can start with a fake backend.

### F2 — Adapter hardening

Scope: separate remote-name parsing (P0-2); timeouts and cancellation for probe/list; a streaming recursive listing API (line-by-line `lsjson -R`, cancellation per row, 64 KB line cap); typed errors (no raw stderr); absolute-path/version helper; keep copy-only argv and null stdio.

Acceptance: tests for space/`+`/`@` remote names, malformed rows, timeout, cancel mid-stream, huge line, invalid JSON, exit codes; existing 14 adapter tests still pass; no shell, no RC, no config write; `check_scaffold.py` still passes.

### F3 — CI workspace tests

Scope: `.github/workflows/ci.yml` (and caching if needed). Acceptance as G-CI. No product code.

### F4 — Data-directory permissions

Scope: shared `ensure_data_dir()` (journal/settings; catalog reuses it), `0700`/`0600`, chmod existing; tests under a temporary `HOME`. Acceptance as G-DATA.

### F5 — Journal hardening

Scope: size rotation/retention, single-writer lock, format version, parent-directory fsync after create, append atomicity, corrupt-line policy, concurrency test. Acceptance: a torn append never corrupts the readable prefix; rotation keeps the latest complete runs; two processes do not interleave partial lines; old journals still fold.

### F6 — Desktop task ownership and progress wiring

Scope: minimal changes to `apps/desktop` to use the F1 service; remove task ownership from the dialog; close paths disabled or “keep running”; subscribe to progress events; refresh the destination from the service result. No full shell rewrite.

Acceptance: dropping the dialog does not lose the run; closing it leaves browsing usable; progress updates; closing the app still leaves a recoverable journal; tests for the reducer/service boundary; on-screen check of close/cancel/retry.

## Phase 2 — Catalog and search (backend)

### C1 — Catalog crate, schema, grams, query

Scope: `crates/catalog` with `rusqlite` bundled; migrations `002`; `accounts`/`dirs`/`entries`/`entries_fts`; `application_id`/`user_version`; NFKC + lowercase + bigram generation; query builder/escaping; bm25 candidate + tier ranking; fixtures (200-name golden set, 10k/100k/1M generator with fixed seed).

Acceptance: golden recall equals `LIKE`; single-character/symbol fallback is bounded and interruptible; FTS syntax characters are data; `detail=column` is not used; `contentless_delete=1` works with default `columnsize`; migration from empty and upgrade with backup; no network/rclone/GPUI dependency; `cargo tree -p olyvo-catalog` check.

### C2 — Scan lifecycle, freshness, privacy, clear

Scope: streaming consumption through the adapter; opt-in global/per account; first scan limits; generation cleanup only on success; cancel/partial/crash behavior; bounded refresh (100 dirs/10 min); event-driven upsert on browse; stale thresholds; disconnect cleanup after a successful probe; one-click clear; `0700`/`0600`; logs without names/paths/queries.

Acceptance: no listing before opt-in; cancel ≤1 s; failure/crash deletes nothing; `partial` at startup; empty directory removes only direct children; a failed refresh deletes nothing; disconnect cleanup only when confirmed; clear leaves no recoverable rows; permission test; no network in logs/deps. Performance as G2.

### C3 — Search presentation and acceptance

Scope: search route/field/results grouped by account, stale/partial banner, result actions with revalidation, loading/empty/error states, performance test at 10k/1M, privacy and accessibility tests. Depends C2 and U2; can run parallel with O5.

Acceptance: p95 ≤120 ms at 1M warm in the UI path; first results ≤200 ms after 150 ms debounce; query cancellation ≤100 ms; every action revalidates; no filename/path in logs; screenshot QA; Chinese 2-character queries work.

**T06 is folded into C1–C3.** Its approved defaults (off by default, filename metadata only, local SQLite, one-click clear, no contents, ADR before implementation) are binding acceptance criteria, not a separate task. ADR-0010 records them.

## Phase 3 — OAuth and accounts

Provider scopes, the signing spike (O1) and the minimal dependency set were **approved on 2026-11-15** (recorded in `docs/DECISIONS.md`). O1 can start; O2/O3/O4/O5 follow their dependencies. Distribution channel/MAS, Google write, SQLCipher, changing biometrics/non-macOS OAuth and telemetry remain unapproved.

### O1 — Signed-build + Keychain spike

Goal: prove the data-protection Keychain works in an app bundle and that a managed rclone call can run with `--config=` and a short-lived access token. Deliverables: `Info.plist`, entitlements, a Developer ID/notarization path (or the approved alternative), Keychain add/read/delete with the required attributes, a disposable alias/env token probe, and a written runbook. **No plaintext fallback if it fails.**

### O2 — `olyvo-oauth`

PKCE S256, state, loopback 127.0.0.1:0, 5-minute timeout, Host/state/path checks, CSP, token exchange/refresh/revoke, provider configs and scopes, error mapping. Mock HTTP tests incl. RFC 7636 vector; no real credentials in tests. Acceptance: no token in `Debug`/logs; refresh rotation semantics; `invalid_grant` → re-auth; revoke requests correct.

### O3 — `olyvo-credentials`

Store trait, macOS Keychain implementation (using `olyvo-domain::SecretString`), in-memory fake, versioned JSON schema, update/add/delete/list-attributes, idempotent delete, no plaintext fallback. Tests assert attributes and isolation; missing entitlement fails with an actionable error; fake writes no files.

### O4 — Managed-account env builder

Adapter builds a cleared env + allowlist, `RCLONE_CONFIG_OLYVO_<P>_<ID>_*`, real expiry, `--config=`, absolute path/version; refresh-once on expiry; only the short-lived access token is a bearer credential; Google’s public desktop `client_secret` may be present because rclone requires it; no refresh token and no Microsoft/Dropbox client secret; argv/env assertions with a shell shim; existing copy/list behavior unchanged.

### O5 — Onboarding UI

Provider chooser, consent copy (read scopes vs write scopes: copy destination only; Google read-only; OneDrive/Dropbox write scopes technically permit delete/move, but Olyvo enforces no delete/move/overwrite in code/argv, not scope), waiting state, account cards (provider, display name, live status, scope summary), re-auth, disconnect, error states; no token in view models (sentinel test); on-screen QA. Depends O4 and U2.

## Phase 4 — Single-window shell

### U1 — SessionStore/reducer/effects

Single owner of routes, accounts, panes, selection, search, inspector, dock snapshots and banners; `Command`/`Effect`/`Event`; request IDs; no per-view generations; unit tests for navigation/selection/dock state.

### U2 — Window shell

Sidebar (Home/Search/Accounts/Recent/Transfers/Settings), 44 px toolbar, route container, inspector container (closed by default), dock container, status bar; min 960×600, default 1180×760; window size/route persistence; no static title; theme tokens.

### U3 — Home, search UI, recent

Home search field, recent files, account cards, continue; search results grouped, stale/partial banner, actions with revalidation; privacy CTA when indexing is off. Depends C2, U2.

### U4 — Browse and two-pane advanced mode

Single-window table, multi-select (click/Cmd/Shift), keyboard navigation, history, filter/sort, empty/error states, inspector; two-pane toggle with independent panes; selection survives mode changes. 10k-row test.

### U5 — Transfer dock and receipt surface

Non-modal dock rows with source/destination, state, progress, bytes/speed/ETA when available, cancel/retry/details; receipt surface with verification levels and partial artifacts; survives route changes; screenshot QA. Depends F1, F6.

### U6 — DnD spike and Chinese IME QA

1–2 week spike: 3 selected rows to the other pane, folder row/empty-space hit testing, cancel/escape, multi-select preserved. If it passes, add DnD as an enhancement; if not, record the deferral and keep the keyboard path. IME QA: filter → results → preview → destination picker; no stale Pinyin candidate window. **DnD is not release-blocking for the keyboard baseline; IME QA is mandatory for G4 and release.**

## Phase 5 — Receipts, download/open, packaging, release QA

### R1 — Verification receipt and error template

Capability-aware verification (`copied — unverified`, `verified — size`, `verified — SHA-256`, `skipped`, `failed`), partial artifacts, provider hash explanations, one error template (object/cause/preserved state/next step). Tests with fake capabilities; screenshot.

### R2 — Download/open

Revalidate, download to a per-run temp dir with progress/cancel, open with the default app, show the temp path, bounded cleanup, actionable failures; never mirror the folder permanently. Tests + on-screen check.

### R3 — Packaging, signing, notarization

`.app` bundle, Info.plist, icons, entitlements, Developer ID signing, notarization, DMG/zip, bundled signed rclone + version check, reproducible script and CI artifact, clean uninstall, license inventory, upgrade/rollback test. Human approval required (SIGNING, rclone distribution).

### R4 — Release QA

Usability (8/10, two accounts, first search), 1 GiB copy, fault injection (network drop, kill, quota, revoked token, disk full), performance (10k/1M, 60 fps target), privacy (index off/clear), accessibility, Windows/Linux explicitly out of scope, screenshots. G5 is the release gate.

### R5 — Redacted diagnostics

User-triggered export with counts, versions, error kinds and timings; no filenames, paths, queries, emails or tokens; sentinel test; UI explains what is included.

## Human approval gates

Detailed status is in `docs/DECISIONS.md` → “Human approvals: recorded and pending”.

**Approved 2026-11-15:** provider scopes (Google `drive.readonly`; OneDrive/Dropbox copy-destination write; delete/move forbidden by code/argv, not scope); signing spike O1 (distribution channel and Developer ID vs MAS/App Sandbox are **not** decided); v1 plain SQLite + `0700`/`0600` + FileVault + opt-in; minimal dependency set (HTTP/TLS, Security framework, `zeroize`, `sha2`, `base64`, `rand`, `url`, `rusqlite` bundled); biometrics off; non-macOS OAuth disabled with no plaintext fallback.

**Still unapproved:** Google write scopes; MAS/App Sandbox distribution; SQLCipher; changing biometrics or cross-platform OAuth defaults; GPUI Kit 0.9.1; rclone bundling/signing; brand/privacy/domain; telemetry; “keep both”; local-disk location; upload/delete/move/overwrite/sync.

No task may start a still-unapproved capability. Provider write scopes beyond the approved copy-destination set (Google write) remain blocked.

## Suggested next wave (build missions, no code in this reset)

These are the first six build missions after this documentation reset. Each has a disjoint primary scope, a reviewable diff and verifiable acceptance; they can be assigned as separate tower missions.

### W1 — Foundation hardening (F2 + F3 + F4, optionally F5)

- **Scope:** `crates/rclone-adapter`, `crates/journal`, `.github/workflows`, `scripts/check_scaffold.py` (only if new crate checks are added).
- **Deliverable:** P0-2 remote names; timeouts/cancel/streaming listing; typed errors; CI runs workspace tests/clippy incl. journal/desktop; `0700`/`0600` data dir; permission and remote-name regression tests.
- **Acceptance:** new tests for space/`+`/`@` names, timeout/cancel, permissions; CI demonstrates a failing journal-before-write test fails the build; no UI redesign.
- **Depends:** none. **Blocks:** W2/W3 (end-to-end), W4 (streaming/permissions).

### W2 — Transfer engine (F1)

- **Scope:** new `crates/transfer`, additive `crates/domain`/`crates/journal`, no desktop UI beyond a compile fix.
- **Deliverable:** per-file manifest, per-item journal events, engine API with fake backend, folder retry and per-file verification tests.
- **Acceptance:** half-copied folder retry test; journal-before-first-write; cancellation kill+reap; no overwrite/delete/move argv; `cargo test --workspace`.
- **Depends:** W1 for streaming; can start with a fake backend in parallel.

### W3 — Desktop task ownership and progress (F6)

- **Scope:** `apps/desktop` service/reducer wiring, dialog close paths, progress subscription; no new routes.
- **Deliverable:** closing the dialog does not detach the task; progress at ≥1 Hz; cancel/retry still safe.
- **Acceptance:** unit tests for the service boundary; on-screen close/cancel/retry; no regression in the 16 desktop tests.
- **Depends:** W2.

### W4 — Catalog core and scan (C1 + C2)

- **Scope:** new `crates/catalog`, migrations, golden fixtures, adapter streaming consumption (read-only), CLI `catalog status` optional; no UI.
- **Deliverable:** opt-in scan, refresh, stale/partial, disconnect cleanup, clear, permissions, golden recall and 1M benchmark.
- **Acceptance:** G2; no network/rclone/GPUI deps; `0600`/`0700`; crash/cancel deletes nothing; test-only benchmark.
- **Depends:** W1 (streaming/permissions). **Blocks:** C3.

### W5 — Shell skeleton, Home and Browse (U1 + U2 + U4 partial)

- **Scope:** `apps/desktop` only (new shell modules), reuse backend; no OAuth/search UI yet.
- **Deliverable:** SessionStore/reducer, single-window routes, sidebar/toolbar/status bar, Browse with multi-select/keyboard/history, optional inspector, two-pane advanced toggle.
- **Acceptance:** 10k rows; route/selection preservation; keyboard map; screenshot QA; no permanent empty inspector; no task ownership in views.
- **Depends:** W3 (dock/service contract). **Blocks:** U3/U5/O5.

### W6 — OAuth signed-build + Keychain spike (O1)

- **Scope:** packaging spike + `crates/credentials` proof-of-concept; no production client IDs, no real accounts.
- **Deliverable:** signed `.app`, entitlements, Keychain roundtrip, `--config=` env-token probe, written runbook.
- **Acceptance:** Keychain attributes verified; no token file; disposable alias probe; report explicitly if the entitlement/Keychain is unavailable.
- **Depends:** approvals 1/2/4 — recorded 2026-11-15. **Blocks:** O2–O5.

Later waves (not next): with approvals 1/2/4 recorded, O2/O3 in parallel, then O4/O5; C3/U3/U5 after W5; R1/R2 after U5; R3/R4 after G1–G4 and the signing/rclone approvals.

## Historical record (pre-reset, 2026-11-08 → 2026-11-15)

These tasks were completed before the direction reset. They are kept for traceability; their UI shape is being replaced, their safety tests are assets.

- **T00 — scaffold verification (2026-11-08):** first real build on macOS; fmt/clippy/check/scaffold green; read-only browse against a disposable alias remote; GUI observed.
- **T01 — navigation (2026-11-08/09):** double-click, breadcrumbs, keyboard, `CloudPath::segments()` tests; GUI observed.
- **T02 — onboarding (2026-11-08/09):** `probe()`/`RcloneStatus`, desktop ConnectState panels, CLI `doctor`; three panels observed, Ready via live probe.
- **T03 — two-pane explorer (2026-11-09):** independent histories/filters/selection, 10k-entry delegate tests; GUI observed.
- **T04 — copy plan preview (2026-11-09):** `CopyPreview`, recursive rejection, exact-name conflicts, Skip policy; preview observed; no write path then.
- **T05 — safe copy execution (2026-11-10):** copy-only worker, `--ignore-existing`, cancellation, destination verification; end-to-end on disposable remotes. At that time the journal was a terminal-only `~/Library/Application Support/Olyvo/jobs.log`; it was superseded by T05b’s `transfers.jsonl`.
- **T05b — durable journal (2026-11-15):** `olyvo-journal`, started-before-write, interruption banner, 传输记录 dialog, retry through confirmation, corrupt-record counting; 73 tests; CLI `transfers` against a mixed-quality journal. The desktop booted with an interrupted record, but the new dialog/banner content was **not visually observed** (no screen-recording permission); do not claim it was.
- **T06 — catalog approval (2026-11-15):** defaults approved (off by default, filename metadata only, local SQLite, one-click clear, no contents, ADR before implementation). No code was written. Folded into C1–C3.

## Verification rules for agents

1. Do not start a task whose dependency is open or whose human approval is missing.
2. Run at least: `cargo fmt --all -- --check`, `cargo test --workspace`, `cargo clippy --workspace --all-targets -- -D warnings`, `python3 scripts/check_scaffold.py`. For UI tasks, add on-screen evidence; for security tasks, add the sentinel/permission tests.
3. Never claim a GUI was observed when only the window list was checked; never claim a token control works without an end-to-end test.
4. Update `docs/DECISIONS.md` (new ADR or dated note), `docs/TASKS.md`, and `CHANGELOG.md` when behavior or a decision changes.
5. Keep the diff small and within the task scope; file out-of-scope findings instead of fixing them silently.
