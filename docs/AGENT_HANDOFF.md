# Agent handoff — start here

This file replaces the original 2026-11-08 “paste into omp” bootstrap prompt. It is **not** a task assignment and it is not a feature description. Start from `AGENTS.md` and `docs/TASKS.md`; this page only orients you to the reset.

## What changed on 2026-11-15

- The project owner chose **direction B**: a search-first multi-cloud workbench (ADR-0007), over the surveys' recommended A (cross-cloud mover). The decision and its costs are recorded; do not re-litigate it.
- The desktop stack stays **GPUI Kit 0.9.0**, but the shell and orchestration are being rewritten (ADR-0008). The backend crates are retained.
- v1 adds in-app OAuth (ADR-0009) and an opt-in local filename catalog (ADR-0010), and is **macOS first** (ADR-0011).
- The docs were rewritten so that PRODUCT/DESIGN/ARCHITECTURE/SECURITY/ROADMAP/TASKS agree. `schemas/001_init.sql` is now explicitly historical.
- At that reset the code was still the old bootstrap: two-pane browsing, modal copy, 73 tests. The first backend waves landed on 2026-11-16; see below.

## Update 2026-11-16 — C3/U3 and C5 merged; search, Home, recent query

- **Merged on main `3d24134`:** adapter hardening (W1A/M8), journal + CI (W1B/M9), CLI diagnostics (W1C/M14), the transfer engine + per-item checkpoints (W2/M10, W2B/M15 `a4433d9`), catalog core + bridge (W4/M12, W4B/M19 `718c834`), the OAuth/Keychain spike (W6/M13 `82ca2b2`), the OAuth protocol crate (O2/M17 `76a6b83`), credentials productionization (O3/M18 `bcc4a75`), the managed-account env builder (O4/M20 `268d003`), the single-window shell/session store/Browse (W5A/M11 `4305210`), the verification receipt/error-template model (R1A/M22 `625801b`), streaming options flags (W4C/M23 `edbd31d`), read-only CLI `catalog status` (C4/M24 `f836f60`), the desktop transfer service (W3/M21 `08fb224`), non-destructive adapter `mkdir` (W4D/M27 `a0cb02c`), desktop search/Home on a background catalog service (C3/U3/M26 `0f6ce6b`) and the read-only catalog recent query (C5/M29 `3d24134`, source `65a270f`). `cargo test --workspace` runs **573 tests** and ignores 1 benchmark: catalog 73, catalog-rclone 36, cli 43, credentials 37, desktop 103, domain 59, journal 36, oauth 68, oauth-spike 13, rclone 81, transfer 24.
- **C3/U3/M26 merged:** `CatalogService` (`apps/desktop/src/catalog_service.rs`) owns the `Catalog` + `RcloneListingSource` on one worker thread: global/per-account opt-in, sequential scans of enabled accounts with 250 ms progress and a shared `CancelToken`, clear, and search. Every status refresh first calls `read_status` (never creates); if a database already exists it opens it to read per-account rows, and that open may apply a pending migration or mark an interrupted scan as partial. Home/Search render the search field, privacy CTA, index status and account cards (persisted scan errors included), scan/cancel/disable/clear, grouped results (50 per account) with loading/empty/error/stale/partial/truncated states, and a 150 ms debounce; reveal/copy re-list the parent folder and use the live entry through W3's approval dialog. Recent shows real local copy records only. Cmd-K focuses search. **Limits:** one catalog handle means search waits behind a scan; incompatible `CloudPath` remote names cannot be acted on from search; the GUI and 1M p95 were not observed.
- **C5/M29 merged (`3d24134`):** `Catalog::recent_files` is a read-only query over the existing index (`query_only` connection) ordered by `COALESCE(modified_at, indexed_at) DESC` with account/path tie-breaks, capped at `MAX_RECENT_FILES = 200`, returning `truncated`/`partial`/`stale` flags with redacted `Debug`. It never creates rows, scans, refreshes or contacts a provider. 7 integration + 1 unit test; catalog 65 → **73**. **Not wired to the UI:** Home/Recent still show local journal copy records until U3 consumes `recent_files`.
- **W3/M21 merged:** `TransferService` now owns copy tasks outside the dialog, wires the per-file engine and journal, reports per-item progress at ≥1 Hz, and survives dialog close; the dock shows live task rows and `copy_plan.rs` is approval-only. Transfer 24 tests; desktop 103 after M26. DnD/IME (U6), packaging (R3), the receipt UI (R1A model is merged), empty-directory desktop wiring (W4D adapter API not called yet) and a live Keychain roundtrip remain pending; U5, O5, U6 and the C5 UI wiring are the next wave.
- **Shell and index UI merged, GUI unobserved:** W5A added `SessionStore`/reducer/effects, single-window routes, Browse on the Kit `DataTable` with multi-select/keyboard/filter/sort, an `EchoTracker` that ignores exactly the programmatic selection echo, optional inspector, two-pane toggle, and `window.txt` geometry/route restore via `observe_window_bounds` + `on_app_quit` (Cmd-Q runs after the window is gone); W3 added the live dock; M26 added Home/Search/Recent and the index controls. No window was launched in this docs pass: Cmd/Shift-click, Shift+arrow, Cmd+A, sort-with-selection, double-click, filter, copy dialog, two-pane toggle, inspector, Cmd-K, Home/Search/index controls, and GUI close/cancel/retry/progress are **not visually verified**.
- **Wiring:** the desktop calls `olyvo-transfer` through `TransferService` and `olyvo-catalog`/`olyvo-catalog-rclone` through `CatalogService`; it still does **not** call `olyvo-credentials` or `olyvo-oauth`. P0-1 (folder completion/retry), P0-3 (task ownership) and P0-4 (progress) are addressed in code and service tests, but their GUI acceptance is unobserved, so they are not marked closed on screen evidence. P0-2 is fixed in the adapter.
- **Credentials/OAuth:** `crates/credentials` (Keychain store, `probe_write`, attributes-only `list`, closed schema 1, no plaintext fallback), `crates/oauth` (68 tests), the managed env builder and `apps/oauth-spike` are merged. The real-machine Keychain is **BLOCKED (`-34018`)** without a provisioning profile; the rclone env probe passed. No onboarding UI (O5) or real account flow exists; managed copy only targets managed remotes (imported destinations are a gap).
- **Known partial:** `settings.txt` and `window.txt` still follow the umask (F4 partially open); the Ubuntu CI job does not run transfer/catalog/catalog-rclone/credentials/oauth/oauth-spike; the 1M benchmark was not re-run by the docs passes.

## Current state in one paragraph

The backend is no longer just `domain`/`journal`/`rclone-adapter`: `olyvo-transfer` has a tested per-file manifest/execute/verify/retry engine with per-item checkpoints, `olyvo-catalog` + `olyvo-catalog-rclone` have a tested FTS5/bigram index, read-only status and streaming bridge, `olyvo-credentials` has a tested Keychain store with no plaintext fallback, `olyvo-oauth` has a tested protocol crate, the adapter has a managed-account env builder, `StreamingOptions` and W4D's non-destructive `create_directory`/`mkdir`, and `domain` has the capability-aware receipt/error-template model. The desktop uses the merged W5A single-window shell (`SessionStore` + Browse on the Kit `DataTable`); W3's `TransferService` owns copy tasks, the per-file engine, journal and live dock progress; and C3/U3's `CatalogService` owns the opt-in catalog, scans, clear and debounced search used by Home/Search/Recent. C5/M29 merged a read-only `Catalog::recent_files` query, but the UI does not consume it yet, so Recent still shows journal records. It still does not call credentials or OAuth. U5 (receipt surface + empty-directory wiring), O5 (onboarding), U6 (DnD/IME) and the C5 UI wiring are the next wave. The Keychain path is blocked on real hardware (`-34018`) without an entitlement. Use `docs/TASKS.md` for the current wave table and the docs follow-ups gated on open missions.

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

- **W1** foundation hardening — **merged** (W1A/M8, W1B/M9 + W1C/M14). Adapter 69 at O4 merge (71 after W4C), journal 36, CLI 38 at W1C merge (43 after C4) tests.
- **W2 + W2B** transfer engine + per-item checkpoints — **merged** (W2/M10, W2B/M15 `a4433d9`); 22 transfer/44 domain at W2B merge (59 after R1A)/36 journal tests.
- **W3** desktop task ownership/progress (P0-3/P0-4 wiring) — **merged `08fb224` (M21)**; depends on W2/W2B (merged) and W5A (merged `4305210`). `TransferService` owns copy tasks, the per-file engine/journal are wired, per-item progress and live dock rows exist; copy dialog is approval-only. Transfer 24/desktop 103 tests. P0-1/P0-3/P0-4 are code-addressed; GUI close/cancel/retry/progress is unobserved, so on-screen acceptance remains.
- **C3 + U3** desktop search and Home — **merged `0f6ce6b` (M26)**; depends on C2, W5A and W3 (all merged). `CatalogService` owns the catalog + rclone listing source on a worker thread: opt-in, scan/cancel/clear, debounced search grouped by account, Home index cards/CTA; reveal/copy re-list the parent folder and copy through W3's approval dialog. Desktop 103 tests. GUI, 1M p95 and screenshot QA are unobserved; search queues behind a running scan.
- **C5** catalog recent query — **merged `3d24134` (M29, source `65a270f`)**. `Catalog::recent_files`: read-only over existing rows, `COALESCE(modified_at, indexed_at) DESC`, limit 200, truncated/partial/stale, redacted Debug; 7 integration + 1 unit test (catalog 73). **Recent/Home still render journal records until U3 consumes it.** Next wave: U5, C5 UI wiring, O5, U6.
- **W4 + W4B** catalog core + bridge — **merged** (W4/M12, W4B/M19 `718c834`); 54 catalog at W4B merge (65 after C4, 73 after C5) + 36 bridge tests. CLI `catalog status` is **merged** (C4/M24 `f836f60`); adapter `--files-only`/`--no-mimetype` are **merged** (W4C/M23 `edbd31d`) and used by the scan.
- **W5** shell skeleton/Home/Browse — **merged** as W5A/M11 `4305210`; `SessionStore`/reducer/effects, Browse on the Kit `DataTable`, `EchoTracker`, inspector, two-pane toggle, geometry/route restore; 42 desktop tests at W5A merge (52 after W3). GUI unobserved: Cmd/Shift-click, Shift+arrow, Cmd+A, sort-with-selection, double-click, filter, copy dialog, two-pane toggle and inspector are not visually verified.
- **R1A/W4C/C4** — **merged**: R1A/M22 `625801b` (verification receipt/error-template model, domain 59 tests), W4C/M23 `edbd31d` (streaming options flags, adapter 71 at W4C merge), C4/M24 `f836f60` (read-only CLI `catalog status`, CLI 43).
- **W4D/M27** — **merged `a0cb02c`**: adapter `create_directory`/`create_directory_bounded` runs non-destructive, idempotent `rclone mkdir` (unmanaged) and the managed env-only variant with `--config=`; 10 new adapter tests (81 total). Provides the empty-directory wiring API; the desktop `RcloneBackend` does not call it yet — wiring is a follow-up.
- **W6 + O2/O3/O4** — **merged**: W6 `82ca2b2`, O2 `76a6b83`, O3 `bcc4a75`, O4 `268d003`. Real-machine Keychain is still BLOCKED (`-34018`); distribution/MAS remains undecided; O5 is not started but is unblocked (W3 merged).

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

On main `3d24134` (2026-11-16), `cargo test --workspace` passes 573 tests and ignores 1 benchmark: catalog 73, catalog-rclone 36, cli 43, credentials 37, desktop 103, domain 59, journal 36, oauth 68, oauth-spike 13, rclone 81, transfer 24. The 2026-11-15 reset baseline was 73 tests on `620cef2` (domain 34, journal 9, rclone 14, desktop 16). CI now has `headless` (domain/journal/rclone/cli) and `mac-workspace` (`cargo test --workspace` + workspace clippy); the Ubuntu job still omits transfer/catalog/catalog-rclone/credentials/oauth/oauth-spike. The M26/C5 docs passes changed docs only; no GUI, account, OAuth flow or 1M benchmark was run, and no real Keychain roundtrip succeeded.
