# Agent handoff — start here

This file replaces the original 2026-11-08 “paste into omp” bootstrap prompt. It is **not** a task assignment and it is not a feature description. Start from `AGENTS.md` and `docs/TASKS.md`; this page only orients you to the reset.

## What changed on 2026-11-15

- The project owner chose **direction B**: a search-first multi-cloud workbench (ADR-0007), over the surveys' recommended A (cross-cloud mover). The decision and its costs are recorded; do not re-litigate it.
- The desktop stack stays **GPUI Kit 0.9.0**, but the shell and orchestration are being rewritten (ADR-0008). The backend crates are retained.
- v1 adds in-app OAuth (ADR-0009) and an opt-in local filename catalog (ADR-0010), and is **macOS first** (ADR-0011).
- The docs were rewritten so that PRODUCT/DESIGN/ARCHITECTURE/SECURITY/ROADMAP/TASKS agree. `schemas/001_init.sql` is now explicitly historical.
- At that reset the code was still the old bootstrap: two-pane browsing, modal copy, 73 tests. The first backend waves landed on 2026-11-16; see below.

## Update 2026-11-16 — first merged backend waves

- **Merged on main `95268a2`:** adapter hardening (W1A/M8), journal + CI (W1B/M9), CLI diagnostics (W1C/M14), the transfer engine (W2/M10) and catalog core/scan (W4/M12). `cargo test --workspace` runs **240 tests** and ignores 1 benchmark: catalog 54, cli 38, desktop 16, domain 39, journal 30, rclone 45, transfer 18.
- **In progress / not on main:** W5A shell/session store (M11) and W2B per-item journal events (M15) are in progress; the W6 OAuth signing/Keychain spike (M13) is completed on its branch but **not merged**; W3 (desktop task ownership) and W4B (catalog adapter wiring) have not started.
- **Still the old app:** the desktop uses the dialog-owned copy path and the journal directly; it does **not** call `olyvo-transfer` or `olyvo-catalog`. P0-1 (folder completion/retry), P0-3 (task ownership) and P0-4 (progress) remain open in the app. P0-2 is fixed in the adapter.
- **Not on main:** no `crates/oauth`, no `crates/credentials`, no search UI, OAuth onboarding, download/open, transfer dock, receipts or packaging.
- **Known partial:** `settings.txt` still follows the umask (F4 partially open); the Ubuntu CI job does not run transfer/catalog; the 1M benchmark was not re-run by the docs pass.

## Current state in one paragraph

The backend is no longer just `domain`/`journal`/`rclone-adapter`: `olyvo-transfer` has a tested per-file manifest/execute/verify/retry engine, and `olyvo-catalog` has a tested SQLite FTS5 schema, CJK bigram search and safe scan lifecycle. Neither is wired to the desktop or CLI, so the app still plans, copies, verifies and journals through `apps/desktop/src/copy_plan.rs` with a dialog-owned task. The shell is still the pre-reset two-pane UI; W5A (M11) is rewriting it on a branch. OAuth and credentials do not exist on main. Use `docs/TASKS.md` for the current wave table and the docs follow-ups gated on open missions.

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

- **W1** foundation hardening — **merged** (W1A/M8, W1B/M9 + W1C/M14). Adapter 45, journal 30, CLI 38 tests.
- **W2** transfer engine — **merged** (W2/M10, 18 tests); **W2B** per-item journal events is in progress (M15).
- **W3** desktop task ownership/progress (P0-3/P0-4 wiring) — **not started**; depends on W2 and W5A.
- **W4** catalog core/scan — **merged** (W4/M12, 54 tests + ignored benchmark); **W4B** adapter bridge + `catalog status` — **not started**.
- **W5** shell skeleton/Home/Browse — **in progress** as W5A/M11.
- **W6** signed-build + Keychain spike — **completed on the M13 branch, not merged**; main has no OAuth/credentials code. Approvals 1/2/4 were recorded 2026-11-15; distribution/MAS remains undecided.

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

On main `95268a2` (2026-11-16), `cargo test --workspace` passes 240 tests and ignores 1 benchmark: catalog 54, cli 38, desktop 16, domain 39, journal 30, rclone 45, transfer 18. The 2026-11-15 reset baseline was 73 tests on `620cef2` (domain 34, journal 9, rclone 14, desktop 16). CI now has `headless` (domain/journal/rclone/cli) and `mac-workspace` (`cargo test --workspace` + workspace clippy); the Ubuntu job still omits transfer/catalog. The 2026-11-16 docs pass changed docs and `scripts/check_scaffold.py` only; no GUI, account or 1M benchmark was run.
