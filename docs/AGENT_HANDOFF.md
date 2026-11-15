# Agent handoff — start here

This file replaces the original 2026-11-08 “paste into omp” bootstrap prompt. It is **not** a task assignment and it is not a feature description. Start from `AGENTS.md` and `docs/TASKS.md`; this page only orients you to the reset.

## What changed on 2026-11-15

- The project owner chose **direction B**: a search-first multi-cloud workbench (ADR-0007), over the surveys' recommended A (cross-cloud mover). The decision and its costs are recorded; do not re-litigate it.
- The desktop stack stays **GPUI Kit 0.9.0**, but the shell and orchestration are being rewritten (ADR-0008). The backend crates are retained.
- v1 adds in-app OAuth (ADR-0009) and an opt-in local filename catalog (ADR-0010), and is **macOS first** (ADR-0011).
- The docs were rewritten so that PRODUCT/DESIGN/ARCHITECTURE/SECURITY/ROADMAP/TASKS agree. `schemas/001_init.sql` is now explicitly historical.
- At that reset the code was still the old bootstrap: two-pane browsing, modal copy, 73 tests. The first backend waves landed on 2026-11-16; see below.

## Update 2026-11-16 — first merged backend waves

- **Merged on main `bcc4a75`:** adapter hardening (W1A/M8), journal + CI (W1B/M9), CLI diagnostics (W1C/M14), the transfer engine (W2/M10), catalog core/scan (W4/M12), the OAuth/Keychain spike with the credentials crate (W6/M13, `82ca2b2`) and credentials productionization (O3/M18, `bcc4a75`). `cargo test --workspace` runs **290 tests** and ignores 1 benchmark: catalog 54, cli 38, credentials 37, desktop 16, domain 39, journal 30, oauth-spike 13, rclone 45, transfer 18.
- **In progress / not on main:** W5A shell/session store (M11) and O2 `crates/oauth` (M17) are in progress; W2B per-item journal events (M15) is in progress with reviewer verdict `p2-2items` (duplicate checkpoint false warning; O(paths²) fold); W4B catalog bridge (M19) is completed on its branch and in review; W3 (desktop task ownership) has not started.
- **Still the old app:** the desktop uses the dialog-owned copy path and the journal directly; it does **not** call `olyvo-transfer`, `olyvo-catalog` or `olyvo-credentials`. P0-1 (folder completion/retry), P0-3 (task ownership) and P0-4 (progress) remain open in the app. P0-2 is fixed in the adapter.
- **Credentials/OAuth:** `crates/credentials` is merged with a data-protection Keychain store, `probe_write`, attributes-only `list`, closed schema 1 and no plaintext fallback. The real-machine Keychain is **BLOCKED (`-34018`)** without a provisioning profile; the rclone env probe passed. There is no production OAuth protocol crate or onboarding UI on main.
- **Known partial:** `settings.txt` still follows the umask (F4 partially open); the Ubuntu CI job does not run transfer/catalog/credentials/oauth-spike; the 1M benchmark was not re-run by the docs passes.

## Current state in one paragraph

The backend is no longer just `domain`/`journal`/`rclone-adapter`: `olyvo-transfer` has a tested per-file manifest/execute/verify/retry engine, `olyvo-catalog` has a tested SQLite FTS5 schema/CJK bigram search/safe scan lifecycle, and `olyvo-credentials` has a tested Keychain store with no plaintext fallback. None is wired to the desktop, so the app still plans, copies, verifies and journals through `apps/desktop/src/copy_plan.rs` with a dialog-owned task. The shell is still the pre-reset two-pane UI; W5A (M11) is rewriting it on a branch. The production OAuth protocol crate (`crates/oauth`) is only on the M17 branch; the Keychain path is blocked on real hardware without an entitlement. Use `docs/TASKS.md` for the current wave table and the docs follow-ups gated on open missions.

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
- **W2** transfer engine — **merged** (W2/M10, 18 tests); **W2B** per-item journal events is in progress (M15) with two P2 findings.
- **W3** desktop task ownership/progress (P0-3/P0-4 wiring) — **not started**; depends on W2 and W5A.
- **W4** catalog core/scan — **merged** (W4/M12, 54 tests + ignored benchmark); **W4B** adapter bridge (M19) is completed on its branch and in review, not merged; no CLI `catalog status` yet.
- **W5** shell skeleton/Home/Browse — **in progress** as W5A/M11.
- **W6** signed-build + Keychain spike — **merged `82ca2b2`** with `crates/credentials`; O3 productionization **merged `bcc4a75`**. Real-machine Keychain is still BLOCKED (`-34018`); distribution/MAS remains undecided.
- **O2** `crates/oauth` — **in progress** on the M17 branch, not on main.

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

On main `bcc4a75` (2026-11-16), `cargo test --workspace` passes 290 tests and ignores 1 benchmark: catalog 54, cli 38, credentials 37, desktop 16, domain 39, journal 30, oauth-spike 13, rclone 45, transfer 18. The 2026-11-15 reset baseline was 73 tests on `620cef2` (domain 34, journal 9, rclone 14, desktop 16). CI now has `headless` (domain/journal/rclone/cli) and `mac-workspace` (`cargo test --workspace` + workspace clippy); the Ubuntu job still omits transfer/catalog/credentials/oauth-spike. The 2026-11-16 docs passes changed docs and `scripts/check_scaffold.py` only; no GUI, account, OAuth flow or 1M benchmark was run, and no real Keychain roundtrip succeeded.
