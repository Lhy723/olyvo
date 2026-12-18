# Roadmap and release gates

Direction: **B — multi-cloud workbench, search first** (ADR-0007). macOS first (ADR-0011), GPUI Kit retained with a rewritten shell (ADR-0008), in-app OAuth (ADR-0009), opt-in catalog (ADR-0010). Dates are not promises; estimates are labeled as estimates.

## State at the reset (2026-11-15)

| Area | State |
| --- | --- |
| Backend | `domain` + `journal` + `rclone-adapter` are clean and tested: 1,202 production lines / 1,412 test lines; 57 backend tests (domain 34, journal 9, rclone 14), 73 workspace tests including desktop 16. |
| Desktop | 3,822 production lines / 586 test lines; two-pane browser, modal copy dialog, 280 px details, settings/help; `copy_plan.rs` owns planning, execution, verification, journaling and rendering. |
| Copy | Copy-only with `--ignore-existing`, journal-before-write, interruption recovery, retry-after-confirmation. Folder completion/retry is not trustworthy; progress is nominal; the dialog owns the task. |
| Catalog/search | Not implemented. `schemas/001` is a historical design; T06’s defaults were approved on 2026-11-15, but no catalog implementation task or ADR existed before this reset (ADR-0010 and C1–C3 now record them). |
| OAuth | Not implemented. Onboarding is terminal `rclone config` guidance. |
| Packaging | Not implemented. No `.app`, entitlements, notarization or updater. |
| Quality gates | `cargo test --workspace` passes locally, but CI runs only domain/rclone/CLI and only `cargo check` for desktop; journal/desktop tests are not in CI. |

## State after the merged waves (2026-11-23, `c1af73e` + P0/P1 wave)

| Area | State on `c1af73e` + 2026-11-23 wave |
| --- | --- |
| Backend | `domain`, `journal`, `rclone-adapter` plus `olyvo-transfer`, `olyvo-catalog`, `olyvo-catalog-rclone`, `olyvo-credentials` and `olyvo-oauth`; **845 workspace tests** by default (catalog 74, catalog-rclone 39, cli 43, credentials 37, desktop 320, domain 62, journal 36, oauth 68, oauth-spike 13, rclone 129, transfer 24) + 1 ignored benchmark; `--features keychain-oauth` restores desktop 337 / workspace 862. `olyvo-catalog` includes C5/M29's read-only `recent_files`, now consumed by Home/Recent (M32). |
| Backend config (S7) | S7a/M44 backend catalog parses `rclone config providers` read-only (71 backends on this machine); S7b/M45 universal Add Cloud form searches/groups all backends, renders schema forms, masks secrets and warns on full-command display; S7c/M46 writes only the app-owned `rclone.conf` with `0600`/`0700`, immutable generation backups, automatic restore, user-confirmed rollback and config-aware Browse. Live probe gates “connected”. No user config, RC, authorize, sync/delete/move/overwrite or S7d provider setup. Merged `d036278`/`28ce8cc`/`82482d6`. GUI observed: entry, full list, `webdav` search, WebDAV form and notices; real-credential write→Browse not observed. |
| Adapter | Remote-name parsing independent of `CloudPath` (spaces/`+`/`@`/Unicode), bounded timeouts/cancel, streaming `lsjson -R`, typed errors (W1A/M8); managed env builder with allowlist/short-lived token (O4/M20); optional `StreamingOptions { files_only, no_mimetype }` (W4C/M23); non-destructive `create_directory`/`rclone mkdir` unmanaged+managed (W4D/M27), 109 adapter tests (81 at W4D; 91 after W4E; 109 after S7a/S7c). Catalog scans use both flags; U5/M28 wired `mkdir` into the desktop for planned empty directories. W4E/M33 (`ebb456f`) now probes `rclone backend features` with conservative defaults for unmanaged/managed remotes; the desktop consumes it in M35. |
| Copy | The desktop uses W3/M21's `TransferService`: per-file manifest/execute/verify/retry, journal, per-item progress, cancel-after-reap and dialog-drop survival; `copy_plan.rs` is approval-only and the dock shows live tasks. P0-1/P0-3/P0-4 are code-addressed; their GUI close/cancel/retry/progress acceptance is unobserved, so they are not screen-closed. P0-2 fixed. |
| Receipts | `crates/domain` R1A/M22 receipt/error-template model merged (fixed vocabulary, typed causes/next steps, partial artifacts; in-memory only, never journaled, no serde; 15 tests, domain 59 total); U5/M28 (`12df70e`) merged the dock receipt dialog and unified failure panel (capability-derived labels, partial artifacts, no fake 100%, retry only after new approval). On-screen receipt/cancel/retry QA and real hash probing remain open. |
| Catalog/search | Backend + `catalog-rclone` bridge (W4/M12, W4B/M19) are wired to the desktop through `CatalogService` (C3/U3/M26 `0f6ce6b`): opt-in global/per-account indexing, scan/cancel/clear, 150 ms debounced search grouped by account (50/group), stale/partial/truncated states, and reveal/copy actions that re-list the parent folder first. Read-only `catalog status` is merged (C4/M24); scans use `--files-only --no-mimetype` (W4C/M23); C5/M29 (`3d24134`) adds a read-only `recent_files` query (`COALESCE(modified_at, indexed_at) DESC`, limit 200, truncated/partial/stale, redacted Debug). M32 (`df031aa`) wired `recent_files` into Home (3 rows) and Recent (up to 20/day) as an index snapshot with `truncated`/`partial`/`stale` flags, separate from local journal copy records. **Measured 2026-11-24:** 1M scan 60.2k rows/s, DB 154.6 MiB, worst query p95 69.4 ms, cancel 0.33 ms; UI path 10k rows 2.2 ms, 250-hit grouping 82 µs. **Open:** screenshot QA (GUI Recent list unobserved) and GPUI paint timing. **Closed 2026-11-23:** imported names with spaces/`+`/`@`/non-ASCII are addressable (P0-C), and the scan worker / read-only query-worker split answers `search`/`recent` during a scan in < 100 ms, with a cancel+clear regression test (P0-B). |
| Journal | Format header, 1 MiB rotation + 2 segments, flock, `0700`/`0600`, parent fsync (W1B/M9); `item_finished` checkpoints, duplicate/ignored semantics and 20k linear-fold regression (W2B/M15). |
| Credentials | Implemented (W6/M13 + O3/M18): Keychain store, `probe_write`, attributes-only `list`, closed schema 1, no plaintext fallback; 37 tests. Live Keychain **BLOCKED (`-34018`)** without a provisioning profile; O5/M31 is a labelled mock gateway. |
| OAuth | `crates/oauth` protocol implemented (68 tests) and `apps/oauth-spike` (13 tests) on main; O5/M31 (`6aa23cc`) added an onboarding UI seam with mock credential/browser gateways, not real OAuth; no real accounts or provider registrations. |
| Shell | W5A/M11 merged `4305210`: single-window shell, `SessionStore`/reducer/effects, Browse on the Kit `DataTable` with multi-select/keyboard/filter/sort, `EchoTracker`, optional inspector, two-pane toggle and `window.txt` geometry/route restore; W3/M21 added a live service-backed transfer dock; C3/U3/M26 added Home/Search/Recent, the privacy CTA, index status/scan/cancel/disable/clear and grouped, debounced, revalidated search through `CatalogService`; U5/M28 added the receipt/failure dialogs and empty-directory `mkdir` wiring; O5/M31 added the mock onboarding route and M32 wired the Recent index list. **Only the collapsed dock was observed on screen**; Cmd-K, Home/Search/index controls, search actions, onboarding and Recent are not visually verified. |
| CI | `headless` (Ubuntu: scaffold + fmt + domain/journal/rclone/cli/transfer/catalog/catalog-rclone/oauth) + `mac-workspace` (full workspace incl. desktop and Keychain crates). `scripts/package_macos.sh` builds an unsigned local `.app` and verifies `rclone >= 1.76.0`; signing/notarization are env-var opt-ins. |
| Partial | `settings.txt` and `window.txt` still follow the umask; catalog uses crate-local permission helpers; the 1M benchmark was re-run on 2026-11-24 (60,156 rows/s, 154.6 MiB, worst p95 69.4 ms) and the UI-path guards were added; the Keychain has no successful real roundtrip; managed copy/imported destinations are a gap; R5 diagnostics export and local packaging are implemented but a notarized build is still open; the `session.rs` module split (P1-B PR 1) landed while `add_cloud.rs`/`file_list.rs` splits remain; O5 is a mock with real OAuth/Keychain BLOCKED (`-34018`); W4E backend probing is merged but desktop consumption is M35 and real-provider hash evidence is missing; no on-screen shell, search/index, onboarding, Recent or receipt/cancel/retry QA; the Add Cloud form/list/search was observed on 2026-11-17, but a real-credential write → Browse flow was not. |

## Phase 0 — Reset (this change)

Docs reset, no code changes. Exit when the six surveys are reconciled into PRODUCT/DESIGN/ARCHITECTURE/DECISIONS/SECURITY/ROADMAP/TASKS/DEVELOPMENT/AGENTS and `python3 scripts/check_scaffold.py` passes. No feature claim.

## Phase 1 — Foundation, P0 fixes and the transfer engine

Goal: make the existing copy path trustworthy and move task ownership out of the UI before building new surfaces.

Tasks: **F1** transfer engine; **F2** adapter hardening; **F3** CI; **F4** data-directory permissions; **F5** journal hardening; **F6** desktop wiring for task ownership/progress.

Exit gate **G1**:

- All four P0s closed with tests: folder retry never skips a whole folder; remote names with spaces/`+`/`@` list correctly; closing a dialog cannot detach a running task; progress updates during the run (per-item, no fake percentage).
- `cargo test --workspace` and `cargo clippy --workspace --all-targets -- -D warnings` run in CI, including journal and desktop; the macOS job runs tests, not only `cargo check`.
- Data directory `0700`, journal/settings `0600`, verified by a `stat` test.
- Fault injection: kill during copy, destination re-listing, conflict, unwritable journal → no untracked write, no silent overwrite/delete, actionable messages.
- Per-file manifest and per-item journal events exist; a retried folder resumes unconfirmed files, not the folder as a unit.
- No UI redesign yet; the existing dialog may remain as the approval surface, but the task survives it.

Status 2026-11-16 (post-M11): **code-level gates met; on-screen gate open.** P0-2 is fixed in the adapter; W3/M21 merged the per-file engine, application-owned transfer service, per-item progress, per-item checkpoints, journal hardening and CI workspace tests into the desktop. P0-1/P0-3/P0-4 are addressed in code and service tests, but the GUI close/cancel/retry/progress flows were not observed, so G1 stays open on screen evidence. `settings.txt` and `window.txt` still follow the umask.

Estimate reference: the architecture audit estimated the desktop rewrite at 25–35 person-days and A at 15–20; Phase 1 is the safety foundation, not the rewrite. No separate estimate is asserted here.

## Phase 2 — Catalog and filename search (backend)

Goal: a local, opt-in filename index that is fast enough and honest enough to be the product’s front door.

Tasks: **C1** catalog crate, schema/migrations, grams, query builder, ranking; **C2** streaming scan, bounded refresh, stale/partial states, disconnect cleanup, clear, privacy and permission tests; **C3** search presentation (with Phase 4 shell) and performance/privacy acceptance.

Exit gate **G2** (backend):

- Migration 002 applies from an empty database and upgrades `user_version` transactionally with a `VACUUM INTO` backup.
- Golden-set recall equals `LIKE` on the fixed 200-name fixture (Chinese 2/3-character, mixed, ASCII); `unicode61`/`trigram` alternatives would fail this test.
- 1M synthetic rows: p95 ≤120 ms warm, p99 ≤300 ms, database ≤250 MB; 100k: p95 ≤40 ms, database ≤25 MB.
- Index default off; no listing request before opt-in; per-account enable/disable; stale/partial markers; disconnect cleanup only after a successful probe; clear deletes DB/WAL/SHM and leaves no recoverable filename rows.
- `olyvo-catalog` has no GPUI/rclone/network dependency; logs contain no query, filename or path; DB/WAL/SHM are `0600`.
- Cancel scan ≤1 s; crash during scan becomes `partial` and does not delete rows; no automatic resume.

Status 2026-11-16 (post-M32): **backend goals met per M12/M29; C3 UI and M32 recent wiring merged; UI evidence still open.** 73 catalog tests plus 36 catalog-rclone bridge tests cover migration/permissions/scan lifecycle/golden recall/streaming/cancel, the read-only status path and C5's recent-files query; M12 reported the 1M targets (scan 61,743 rows/s, DB 154.6 MiB, p95 24.0–93.5 ms, cancel 0.12 ms). The 1M benchmark is not in CI and was not re-run by the 2026-11-16 docs passes. The bridge and CLI `catalog status` (C4/M24) are merged; adapter `--no-mimetype`/`--files-only` (W4C/M23) is used by the scan; C3/U3/M26 (`0f6ce6b`) merged the desktop `CatalogService`, Home/Search/Recent and grouped, debounced, revalidated search; C5/M29 (`3d24134`) merged `recent_files`. M32 (`df031aa`) now consumes `recent_files` on Home/Recent with separate journal records and freshness flags. **Still open:** on-screen screenshot QA (including Recent and onboarding), the 1M/UI-path p95 reproduction, and imported-name addressing (`CloudPath` rejects spaces/`+`/`@`/non-ASCII).

User-facing search is not closed until **G4** (the shell and search UI exist). Do not claim a search feature from a backend benchmark.

## Phase 3 — OAuth and account onboarding

Goal: a non-technical user can add an account without a terminal, and no long-lived token is stored outside the Keychain. Provider scopes are minimal: Google read-only; OneDrive/Dropbox write only for copy destinations (approved 2026-11-15; these are broad write scopes that technically permit delete/move, so the no-delete/no-move guarantee is enforced by argv/code, not scope). **Provider scopes, the signing spike (O1) and minimal dependencies were approved on 2026-11-15. O1–O5 are merged; O5 is a mock UI seam with real OAuth/Keychain BLOCKED (`-34018`). Distribution channel/MAS, Google write, SQLCipher, changing biometrics/non-macOS OAuth and telemetry remain unapproved.**

Tasks: **O1** signed-build + data-protection Keychain spike (approval-gated); **O2** `olyvo-oauth` (PKCE/loopback/exchange/refresh/revoke/provider configs); **O3** `olyvo-credentials` (store trait, Keychain, in-memory fake); **O4** managed-account env builder + absolute path/version + refresh-once; **O5** onboarding UI, account cards, re-auth and disconnect.

Exit gate **G3**:

- A signed `.app` reads/writes/deletes a data-protection Keychain item, with the required entitlement and no plaintext fallback. If this spike fails, stop OAuth and report; do not ship a token file.
- PKCE S256 vector, state/Host/path rejection, loopback binding, timeout and CSP tests pass with mock HTTP.
- A real disposable account completes authorize → probe → browse; refresh works; rotation persists the new refresh token; disconnect deletes locally and best-effort revokes.
- Sentinel token appears in no log, journal, settings, catalog row, UI string, argv or diagnostic export; the only bearer credential in the child env is the short-lived access token; Google’s public desktop `client_secret` may be present because rclone requires it; no refresh token or Microsoft/Dropbox client secret.
- Re-auth/denied/network/quota/keychain-unavailable states each have an actionable message.
- Non-macOS shows “not supported on this platform yet”, with no plaintext fallback.

Status 2026-11-16 (post-M31): **not met.** `crates/credentials` (37 tests), `crates/oauth` (68 tests) and the adapter managed env builder (81 adapter tests at W4D, 91 after W4E) are merged, but the real-hardware Keychain returns `-34018` without a provisioning profile, so no signed-build roundtrip is verified. `apps/oauth-spike` reports signing BLOCKED, Keychain BLOCKED and rclone env PASS. O5/M31 (`6aa23cc`) added the onboarding UI and labelled mock gateways; it opens no browser, writes no Keychain item and creates no account, so there is still no real OAuth account flow. Managed copy only targets managed remotes (imported destinations are a gap). G3 stays open.

## Phase 4 — Single-window shell and information architecture

Goal: replace the two-pane + modal-dialog shell with the search-first workbench, without regressing safety.

Tasks: **U1** `SessionStore`/reducer/effects; **U2** window shell (sidebar, toolbar, routes, status bar, inspector/dock containers); **U3** Home + search UI + recent (merged as C3/U3/M26 `0f6ce6b`; C5's `recent_files` consumed by M32 `df031aa`); **U4** Browse (single window, multi-select, keyboard, history, two-pane advanced); **U5** transfer dock + receipt surface + empty-directory wiring (merged `12df70e`); **U6** DnD spike (enhancement, not release-blocking) and Chinese IME QA (mandatory for G4/release).

Exit gate **G4**:

- The default route is Home/Search; two panes are an explicit advanced mode; no permanent empty inspector.
- 10k-row folder scrolls smoothly; navigation keeps path/selection; search results open/locate/copy with revalidation.
- Copy starts in ≤3 actions from Browse and ≤4 from Search; a running copy does not block browsing; the dock survives route changes.
- Keyboard map in `docs/DESIGN.md` is implemented and the help sheet is generated from it; no “coming soon” entries.
- Chinese IME QA passes on the filter → results → copy preview → destination picker path (no stale candidate window).
- DnD spike passes or is explicitly deferred; the keyboard path remains complete either way.
- On-screen macOS QA with screenshots/observations; if screen recording is unavailable, the task stays open.

Status 2026-11-16 (post-M32): **not met.** W5A/M11 merged the single-window shell, `SessionStore` and Browse at `4305210`; W3/M21 merged the service-owned copy path and live dock at `08fb224`; C3/U3/M26 merged Home/Search/Recent on a background `CatalogService` at `0f6ce6b`; U5/M28 (`12df70e`) merged the dock receipt/failure dialog and empty-directory `mkdir` wiring; O5/M31 (`6aa23cc`) added the mock onboarding UI; W4E/M33 (`ebb456f`) added the adapter capability probe; and M32 (`df031aa`) wired `recent_files` into Home/Recent with journal records kept separate. G4 is still open: the “continue where you left off” card is missing, W4E desktop consumption (M35) and U6 DnD/IME were not run, onboarding has no real OAuth/Keychain flow (`-34018`), and **on-screen QA is incomplete** — only the collapsed dock's presence was observed; Cmd/Shift-click, Shift+arrow, Cmd+A, sort-with-selection, double-click, filter, copy dialog, two-pane toggle, inspector, Cmd-K, Home/Search/index controls, onboarding, Recent and dock expand/cancel/retry/receipt remain unverified. A running scan blocks search (one `Catalog` handle). M35, U6 and R2/R3/R4 are next.

## Phase 5 — Receipts, download/open, packaging and release QA

Goal: a releasable macOS build whose receipt is as honest as its copy path.

Tasks: **R1** capability-aware verification receipt + error template; **R2** download/open (temp, default app, progress, cleanup); **R3** packaging/signing/notarization/bundled rclone/version check/reproducible CI; **R4** release QA (usability, 1 GiB, fault injection, performance, privacy, accessibility); **R5** redacted diagnostics export.

Exit gate **G5** is the canonical PRODUCT release gate (the same gate, not a second list):

1. **Onboarding:** 8 of 10 target users connect two accounts and complete a first search without help (usability test, not assumption).
2. **Search trust:** on the fixed 200-name golden set, recall equals `LIKE`; on 1M synthetic rows, p95 ≤120 ms warm and p99 ≤300 ms; after browsing a folder, its index entries are fresh within 5 minutes; stale/partial states are visible.
3. **Copy integrity:** a 1 GiB mixed folder copies with per-item progress at ≥1 Hz, browsing stays responsive, cancel reaps the child within 1 second, and fault injection produces 0 silent overwrites and 0 silent deletions.
4. **Interruption:** killing the app during a copy produces an explained interrupted run on restart; retry re-confirms, skips confirmed items and never overwrites.
5. **Verification honesty:** the receipt distinguishes “copied (unverified)”, “verified by size”, “verified by hash” and “skipped (same name)”, and explains when a provider cannot provide a hash.
6. **Credential containment:** a sentinel token appears in no log, journal, settings file, UI string, argv or diagnostic export; the only bearer credential in the rclone child environment is a short-lived access token; no refresh token or Microsoft/Dropbox client secret is present; Google’s public desktop `client_secret` may be present because rclone requires it and is not treated as a bearer credential.
7. **Index privacy:** indexing is off by default; the data directory is `0700` and database files `0600`; “clear index” leaves no recoverable filename rows in the database, WAL or SHM.
8. **Packaging:** a signed, notarized app installs and launches on a clean macOS user account; the bundled rclone passes the `>=1.76.0` version check.
9. **Chinese input:** IME QA passes on the filter → results → copy preview → destination picker path; no stale Pinyin candidate window remains after focus transfer.
10. **No unsupported destructive feature** ships under a different name.

Status 2026-11-16 (post-M32): **not met.** R1A/M22 (verification receipt model) is merged (`625801b`, domain 59 tests) and U5/M28 (`12df70e`) merged the dock receipt dialog and unified failure panel with capability-derived labels and partial artifacts; W4E/M33 merged the backend probe but M35 must consume it. R2 download/open, R3 packaging/signing and R4 release QA are not started. Real-provider hash probing and screenshot QA are open, the live Keychain roundtrip is still BLOCKED (`-34018`), and packaging remains approval-gated.

## Dependencies and allowed parallelism

| Workstream | Depends on | Can run in parallel with |
| --- | --- | --- |
| F2 adapter hardening | — | F1, F3, F4 |
| F1 transfer engine | F2 streaming/trait for end-to-end fixtures | F3, F4 |
| F6 desktop wiring (W3) | F1, U1/U2 (merged `4305210`); W3 merged `08fb224` | F5, R1A (merged `625801b`) |
| C1 catalog core | — (fixtures) | F1/F2 |
| C2 scan lifecycle | C1, F2 streaming, F4 permissions | F6 |
| C4 CLI catalog status | merged `f836f60`; C1 read-only status API | — |
| W4C streaming flags | merged `edbd31d`; adapter streaming argv | — |
| O1 Keychain spike | approvals recorded 2026-11-15 (provider scopes, signing spike, minimal deps) | C2 |
| O2 OAuth crate | approvals recorded; mock HTTP; integration needs O1 | O3 |
| O3 credentials crate | approvals recorded; O1 for real Keychain; fake tests | O2 |
| O4 managed env | O2, O3, F2 absolute path | C2 |
| O5 onboarding UI | M31 merged `6aa23cc` (mock gateway; real OAuth/Keychain BLOCKED `-34018`) | M35, real wiring |
| R1 receipt | F1, W3 and U5 (all merged); R1A model `625801b`, receipt UI `12df70e`; backend probe merged | R2, M35 |
| W4E capability probe | M33 merged `ebb456f` in adapter; desktop consumption pending | M35, R4, real-account QA |
| M35 capability consumption | W4E backend probe merged | R4, real-provider hash evidence |
| C3/U3 search + Home | C2, U2, W3 (all merged); C3/U3 merged `0f6ce6b` | U5 (merged), C5 UI |
| C5 catalog recent | merged `3d24134`; UI wiring merged under M32 `df031aa` (index snapshot separate from journal) | G4 on-screen QA |
| U1/U2 shell (W5A) | — (merged `4305210`) | C2/O3 |
| R2 download/open | F2, U4 | R1 (merged) |
| R3 packaging | O1, distribution/rclone approvals | — |
| R4 QA | G1–G4 | R5 |

Rules: one task per branch/PR; no task may merge destructively or bypass a gate; if a gate fails, fix it rather than redefining the gate. The DnD spike (U6) must not block the keyboard baseline; IME QA is mandatory for G4.

## Explicitly deferred / not approved

- Upload, delete, move, rename, overwrite; sync/backup/mirror; mount/Finder extension; sharing/version history.
- “Keep both” auto-rename conflict policy (needs naming/case rules and tests).
- Local disk as a browsable location (v1.1 candidate; v1 only downloads to temp).
- Multi-window/tabs; Windows/Linux release and OAuth; telemetry/crash reporting. Auto-update was approved and implemented separately on 2026-12-18 (ADR-0016).
- Indexing folder names, per-account path filters, simplified/traditional mapping, SQLCipher (each needs a decision/benchmark).
- AI classification, duplicate detection, photo organization.

## Estimate caveats

- S2: A 15–20 person-days, B 25–35, C 45–65 (±30%, single senior Rust/GPUI engineer, desktop only, excludes new capabilities). Relative ~1x/1.8x/3.5x.
- S3: stack scores 90.4 (Tauri) vs 73.6 (GPUI) pure; 80.3 vs 78.9 with migration cost; 80.7 vs 80.0 with DnD downgraded. These are judgments, not measurements.
- S5/S6 give design and measured baselines, not schedules. Do not present any of these as a committed delivery date.
