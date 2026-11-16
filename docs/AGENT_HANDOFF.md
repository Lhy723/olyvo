# Agent handoff — start here

This file replaces the original 2026-11-08 “paste into omp” bootstrap prompt. It is **not** a task assignment and it is not a feature description. Start from `AGENTS.md` and `docs/TASKS.md`; this page only orients you to the reset.

## What changed on 2026-11-15

- The project owner chose **direction B**: a search-first multi-cloud workbench (ADR-0007), over the surveys' recommended A (cross-cloud mover). The decision and its costs are recorded; do not re-litigate it.
- The desktop stack stays **GPUI Kit 0.9.0**, but the shell and orchestration are being rewritten (ADR-0008). The backend crates are retained.
- v1 adds in-app OAuth (ADR-0009) and an opt-in local filename catalog (ADR-0010), and is **macOS first** (ADR-0011).
- The docs were rewritten so that PRODUCT/DESIGN/ARCHITECTURE/SECURITY/ROADMAP/TASKS agree. `schemas/001_init.sql` is now explicitly historical.
- At that reset the code was still the old bootstrap: two-pane browsing, modal copy, 73 tests. The first backend waves landed on 2026-11-16; see below.

## Update 2026-11-16 — W5A merged; post-M11 waves started

- **Merged on main `4305210`:** adapter hardening (W1A/M8), journal + CI (W1B/M9), CLI diagnostics (W1C/M14), the transfer engine + per-item checkpoints (W2/M10, W2B/M15 `a4433d9`), catalog core + bridge (W4/M12, W4B/M19 `718c834`), the OAuth/Keychain spike (W6/M13 `82ca2b2`), the OAuth protocol crate (O2/M17 `76a6b83`), credentials productionization (O3/M18 `bcc4a75`), the managed-account env builder (O4/M20 `268d003`) and the single-window shell/session store/Browse (W5A/M11 `4305210`). `cargo test --workspace` runs **459 tests** and ignores 1 benchmark: catalog 54, catalog-rclone 36, cli 38, credentials 37, desktop 42, domain 44, journal 36, oauth 68, oauth-spike 13, rclone 69, transfer 22.
- **Started on branches, not merged:** W3 desktop transfer-service ownership (M21), R1A verification-receipt model (M22), W4C streaming options flags (M23) and C4 CLI `catalog status` (M24). **W3 is the prerequisite for C3/U3/U5/O5.** DnD/IME (U6), packaging (R3) and a live Keychain roundtrip remain pending.
- **Shell merged, GUI unobserved:** W5A added `SessionStore`/reducer/effects, single-window routes, Browse on the Kit `DataTable` with multi-select/keyboard/filter/sort, an `EchoTracker` that ignores exactly the programmatic selection echo, optional inspector, two-pane toggle, dock placeholder, and `window.txt` geometry/route restore via `observe_window_bounds` + `on_app_quit` (Cmd-Q runs after the window is gone). No window was launched in this docs pass: Cmd/Shift-click, Shift+arrow, Cmd+A, sort-with-selection, double-click, filter, copy dialog, two-pane toggle and inspector are **not visually verified**.
- **Still the old copy path:** the desktop still owns the copy task in the dialog and uses the journal directly; it does **not** call `olyvo-transfer`, `olyvo-catalog`, `olyvo-catalog-rclone`, `olyvo-credentials` or `olyvo-oauth`. P0-1 (folder completion/retry), P0-3 (task ownership) and P0-4 (progress) remain open in the app. P0-2 is fixed in the adapter.
- **Credentials/OAuth:** `crates/credentials` (Keychain store, `probe_write`, attributes-only `list`, closed schema 1, no plaintext fallback), `crates/oauth` (68 tests), the managed env builder and `apps/oauth-spike` are merged. The real-machine Keychain is **BLOCKED (`-34018`)** without a provisioning profile; the rclone env probe passed. No onboarding UI (O5) or real account flow exists; managed copy only targets managed remotes (imported destinations are a gap).
- **Known partial:** `settings.txt` and `window.txt` still follow the umask (F4 partially open); the Ubuntu CI job does not run transfer/catalog/catalog-rclone/credentials/oauth/oauth-spike; the 1M benchmark was not re-run by the docs passes.

## Current state in one paragraph

The backend is no longer just `domain`/`journal`/`rclone-adapter`: `olyvo-transfer` has a tested per-file manifest/execute/verify/retry engine with per-item checkpoints, `olyvo-catalog` + `olyvo-catalog-rclone` have a tested FTS5/bigram index and streaming bridge, `olyvo-credentials` has a tested Keychain store with no plaintext fallback, `olyvo-oauth` has a tested protocol crate, and the adapter has a managed-account env builder. None is wired to the desktop: the app now uses the merged W5A single-window shell (`SessionStore` + Browse on the Kit `DataTable`), but it still plans, copies, verifies and journals through `apps/desktop/src/copy_plan.rs` with a dialog-owned task. W3/M21 (transfer service), R1A/M22 (receipt model), W4C/M23 (adapter flags) and C4/M24 (CLI status) are started and not merged; W3 is the prerequisite for C3/U3/U5/O5. The Keychain path is blocked on real hardware (`-34018`) without an entitlement. Use `docs/TASKS.md` for the current wave table and the docs follow-ups gated on open missions.

## Read order

1. `AGENTS.md` — non-negotiables and boundaries.
2. `docs/PRODUCT.md` — v1 scope, non-goals, release gate.
3. `docs/DESIGN.md` — single-window IA and interaction rules.
4. `docs/ARCHITECTURE.md` — target crates and lifecycles, with implemented/not-wired markers.
5. `docs/DECISIONS.md` — ADRs, the dependency record and **pending human approvals**.
6. `docs/SECURITY.md` — token/catalog/privacy rules.
7. `docs/TASKS.md` — the task queue, merged-wave status and docs follow-ups.
8. `docs/DEVELOPMENT.md` — toolchain, tests, CI jobs, signing.

## Where to start

Do not start with a new UI. The wave order in `docs/TASKS.md` → “Suggested next wave” is now:

- **W1** foundation hardening — **merged** (W1A/M8, W1B/M9 + W1C/M14). Adapter 69 (incl. O4), journal 36, CLI 38 tests.
- **W2 + W2B** transfer engine + per-item checkpoints — **merged** (W2/M10, W2B/M15 `a4433d9`); 22 transfer/44 domain/36 journal tests.
- **W3** desktop task ownership/progress (P0-3/P0-4 wiring) — **started as M21, not merged**; depends on W2/W2B (merged) and W5A (merged `4305210`). **W3 is the prerequisite for C3/U3/U5/O5.**
- **W4 + W4B** catalog core + bridge — **merged** (W4/M12, W4B/M19 `718c834`); 54 catalog + 36 bridge tests. CLI `catalog status` is C4/M24 (started, not merged); adapter `--files-only`/`--no-mimetype` are W4C/M23 (started).
- **W5** shell skeleton/Home/Browse — **merged** as W5A/M11 `4305210`; `SessionStore`/reducer/effects, Browse on the Kit `DataTable`, `EchoTracker`, inspector, two-pane toggle, geometry/route restore; 42 desktop tests. GUI unobserved: Cmd/Shift-click, Shift+arrow, Cmd+A, sort-with-selection, double-click, filter, copy dialog, two-pane toggle and inspector are not visually verified.
- **R1A/W4C/C4** — **started on branches, not merged**: R1A/M22 (verification receipt model), W4C/M23 (streaming options flags), C4/M24 (CLI catalog status).
- **W6 + O2/O3/O4** — **merged**: W6 `82ca2b2`, O2 `76a6b83`, O3 `bcc4a75`, O4 `268d003`. Real-machine Keychain is still BLOCKED (`-34018`); distribution/MAS remains undecided; O5 is not started.

Each mission must be independently reviewable, with the acceptance listed there. OAuth spike approvals are recorded; distribution/MAS, Google write, SQLCipher and changing biometrics/cross-platform defaults remain unapproved. Do not start a task whose dependency is open, and do not treat a branch report as a merge.

## Hard rules

- No delete/move/overwrite/sync; v1 is copy-only. No upload.
- No token in UI state, logs, journal, settings, argv or test snapshots. Refresh tokens only in the Keychain; access tokens only in memory and the cleared child env.
- No `rclone.conf` writes, no `rclone config`, no `rclone authorize`, no RC.
- No shell; argv arrays only. Cancellation kills **and reaps**.
- Never fake state: live probe for “connected”, per-file verification for “copied”, stale/partial for the index, no 100% before verification.
- Keep `docs/DECISIONS.md`, `docs/TASKS.md` and `CHANGELOG.md` current when behavior or a decision changes.
- Report exactly what ran and what did not. A window list is not visual verification; a compile is not a runtime test.

## Verification baseline

On main `4305210` (2026-11-16), `cargo test --workspace` passes 459 tests and ignores 1 benchmark: catalog 54, catalog-rclone 36, cli 38, credentials 37, desktop 42, domain 44, journal 36, oauth 68, oauth-spike 13, rclone 69, transfer 22. The 2026-11-15 reset baseline was 73 tests on `620cef2` (domain 34, journal 9, rclone 14, desktop 16). CI now has `headless` (domain/journal/rclone/cli) and `mac-workspace` (`cargo test --workspace` + workspace clippy); the Ubuntu job still omits transfer/catalog/catalog-rclone/credentials/oauth/oauth-spike. The D3 docs pass changed docs only; no GUI, account, OAuth flow or 1M benchmark was run, and no real Keychain roundtrip succeeded.
