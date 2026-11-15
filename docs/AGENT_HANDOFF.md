# Agent handoff — start here

This file replaces the original 2026-11-08 “paste into omp” bootstrap prompt. It is **not** a task assignment and it is not a feature description. Start from `AGENTS.md` and `docs/TASKS.md`; this page only orients you to the reset.

## What changed on 2026-11-15

- The project owner chose **direction B**: a search-first multi-cloud workbench (ADR-0007), over the surveys' recommended A (cross-cloud mover). The decision and its costs are recorded; do not re-litigate it.
- The desktop stack stays **GPUI Kit 0.9.0**, but the shell and orchestration are being rewritten (ADR-0008). The backend crates are retained.
- v1 adds in-app OAuth (ADR-0009) and an opt-in local filename catalog (ADR-0010), and is **macOS first** (ADR-0011).
- The docs were rewritten so that PRODUCT/DESIGN/ARCHITECTURE/SECURITY/ROADMAP/TASKS agree. `schemas/001_init.sql` is now explicitly historical.
- The code is still the old bootstrap: two-pane browsing, modal copy, 73 tests. Nothing in the new docs is implemented unless it says so.

## Current state in one paragraph

The backend (`domain`, `journal`, `rclone-adapter`) is clean and tested. The desktop is 3,822 production lines with 586 test lines; `copy_plan.rs` owns planning, execution, verification, journaling and rendering. Four P0s are open: folder copy “completed/retry” is not trustworthy, legal rclone remote names break the list, closing the copy dialog can detach the task, and progress is nominal while the window is blocked. CI does not run the journal or desktop tests, and the data directory uses the default umask. Search, OAuth, home/recent, download/open, the transfer dock, receipts and packaging do not exist.

## Read order

1. `AGENTS.md` — non-negotiables and boundaries.
2. `docs/PRODUCT.md` — v1 scope, non-goals, release gate.
3. `docs/DESIGN.md` — single-window IA and interaction rules.
4. `docs/ARCHITECTURE.md` — target crates and lifecycles.
5. `docs/DECISIONS.md` — ADRs and **pending human approvals**.
6. `docs/SECURITY.md` — token/catalog/privacy rules.
7. `docs/TASKS.md` — the task queue and suggested next missions.
8. `docs/DEVELOPMENT.md` — toolchain, tests, signing.

## Where to start

Do not start with a new UI. The first wave is in `docs/TASKS.md` → “Suggested next wave”:

- **W1** foundation hardening (P0-2, adapter timeouts/streaming, CI workspace tests, `0700`/`0600` data dir).
- **W2** transfer engine (`olyvo-transfer`, per-file manifest, per-item journal, safe folder retry).
- **W3** desktop task ownership/progress (P0-3/P0-4 wiring) after W2.
- **W4** catalog core/scan (`olyvo-catalog`) after W1.
- **W5** shell skeleton/Home/Browse after W3.
- **W6** signed-build + Keychain spike — **approvals 1/2/4 were recorded 2026-11-15**; distribution/MAS remains undecided.

Each mission must be independently reviewable, with the acceptance listed there. OAuth spike approvals are recorded; distribution/MAS, Google write, SQLCipher and changing biometrics/cross-platform defaults remain unapproved. Do not start a task whose dependency is open.

## Hard rules

- No delete/move/overwrite/sync; v1 is copy-only. No upload.
- No token in UI state, logs, journal, settings, argv or test snapshots. Refresh tokens only in the Keychain; access tokens only in memory and the cleared child env.
- No `rclone.conf` writes, no `rclone config`, no `rclone authorize`, no RC.
- No shell; argv arrays only. Cancellation kills **and reaps**.
- Never fake state: live probe for “connected”, per-file verification for “copied”, stale/partial for the index, no 100% before verification.
- Keep `docs/DECISIONS.md`, `docs/TASKS.md` and `CHANGELOG.md` current when behavior or a decision changes.
- Report exactly what ran and what did not. A window list is not visual verification; a compile is not a runtime test.

## Verification baseline

At the reset, `cargo test --workspace` passed with 73 tests on code baseline `620cef2` (domain 34, journal 9, rclone 14, desktop 16), and `python3 scripts/check_scaffold.py` passed. CI still omits journal/desktop tests; do not treat a green CI as proof of copy safety until F3 lands.
