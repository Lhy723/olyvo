# Product — Olyvo

> **Status: refreshed 2026-11-23.** Direction: **B — multi-cloud workbench, search first.** This document is the product contract for v1. ADR-0007 records the decision, the accepted costs and the rollback conditions. The repository contains the merged single-window shell, service-owned copy path, opt-in index/search, mock onboarding seam and the universal rclone backend config path (M44/M45/M46); anything below is **not implemented** unless explicitly marked **implemented**. Do not cite this document as evidence that a feature exists.

## The problem

People keep files in several clouds at once. They usually remember a file's name, not which account holds it. Finding it means opening each service, guessing the folder, and repeating the search. Moving it elsewhere means downloading and re-uploading, with no reliable statement of what actually arrived. Most tools either expose transport jargon (remotes, buckets, config files) or hide the transfer state behind an indeterminate spinner.

## Product identity (v1)

**One search box across every cloud: find it, open it, or copy it — and know exactly what happened.**

Olyvo is a local-first desktop workbench, not a two-pane FTP client. The primary surface is search and a single browsing space; the two-pane layout survives only as an optional advanced mode. Files stay in the user's own providers. Olyvo runs on the user's Mac and talks to providers through `rclone` subprocesses and first-party OAuth.

Three properties define the product:

1. **Find across accounts.** A filename search returns results grouped by account, with path, size and modification time, and never pretends an index is fresher than it is.
2. **Act safely.** Opening and copying are explicit. Copy is preview → confirm → background execution → verification receipt. v1 never overwrites, deletes or moves.
3. **Stay honest.** Progress, connection state, verification level and partial results are reported as they are. An incomplete transfer is never shown as complete.

## Target users

| Persona | Description | What they need | Why Olyvo |
| --- | --- | --- | --- |
| Knowledge worker (primary) | 2–4 cloud accounts, daily use, knows filenames but not locations | Find a file fast, open it, occasionally copy it to another account | Search-first home; grouped results; one-click open/copy |
| Creator / student (secondary) | Large photos, videos and documents; periodic migrations | Move a folder between accounts with visible progress and a trustworthy receipt | Background transfer dock, per-item progress, interruption recovery, verification receipt |
| Multi-cloud household (tertiary) | Personal Drive + work OneDrive + a NAS/WebDAV remote | Browse everything in one window without learning rclone | Imported rclone remotes, friendly names, unified browser |

**Anti-personas (v1):** users who want a mounted cloud drive, bidirectional sync, backup rules, shared-team administration, or S3/FTP operations. Do not shape v1 around them.

## Jobs to be done

1. **“I know the filename, not the account.”** Search every indexed account by filename; group by account; show path and recency. This is the core JTBD and the reason B was chosen over a copy-only product.
2. **“Open it, or copy it there.”** Open/download with the system default app, or copy the result to another account through an explicit preview. The index is only a snapshot; the file is revalidated before any write.
3. **“Tell me what actually happened.”** After an interruption, see which items were confirmed copied, which failed, which were skipped, and what verification was possible. Retry is explicit and never overwrites.
4. **“Let me connect without a terminal.”** Add an account through an in-app OAuth flow, or import remotes the user already configured in rclone. Never show credential material.

## UX principles

- **Zero silent loss.** No silent overwrite, delete, move or truncation. Every write starts from a preview that names the source, destination, items and conflict policy.
- **Honest state.** Never show 100% before verification. Never say “connected” from local metadata alone — a live `rclone` probe decides. Never present a partial index as complete.
- **Search is a snapshot.** Query results are local index data. Before opening a result, re-list the parent directory; before copying, revalidate name, kind and size. If the file changed, update the index and tell the user.
- **Three actions for a browsed copy, four from search.** Browse: select → copy-to → confirm. Search: select result → copy-to → choose destination → confirm. State the extra action instead of hiding it. After account setup, no routine copy should require more.
- **Privacy by default.** Indexing is off until the user opts in per account. Only filename metadata is stored; no contents, hashes, thumbnails or OCR. One action clears the index.
- **Local first.** The index, journal and settings live on the user's machine. No Olyvo server, no telemetry, no upload of names or paths.
- **Errors are actionable.** Every user-visible error states the object, the cause in plain language, what state was preserved, and the next step. Never show raw `rclone` stderr, exit codes alone, or “unknown error”.
- **Keyboard and pointer are peers.** Every action has a menu/pointer path and a keyboard path. Drag and drop is an enhancement, not the only way to copy.

## v1 scope (must ship)

| Capability | v1 requirement | Acceptance evidence |
| --- | --- | --- |
| **Accounts and onboarding** | In-app OAuth for Google Drive (default full read/write, with read-only and restricted-write choices), OneDrive and Dropbox; import existing rclone remotes; account health, re-auth and disconnect; no config contents shown | A non-technical tester connects two accounts without a terminal; revoked credentials show “re-authorize”, not “connected”; no token in UI, logs, journal or argv |
| **Home** | Search field, index-backed recent files plus local journal copy records, account cards with live status, “continue where you left off” | Home renders in <300 ms after startup; account state comes from a live probe. **M32 wired C5's read-only recent query into Home/Recent; sources stay separate and GUI QA is open.** |
| **Global filename search** | Opt-in local index; results grouped by account; path/size/modified; stale and partial badges; open, locate, copy-to, copy-path actions | Golden-set recall equals `LIKE`; p95 ≤120 ms at 1M rows warm; result actions revalidate first. **Implemented C3/U3/M26 plus M32 index-backed recent; open/download (R2) is missing; recall/1M/screenshot evidence is still open.** |
| **Browse** | Single-window browser with breadcrumbs, history, sort, per-folder filter, multi-select, keyboard navigation; two-pane mode as an advanced toggle | 10k-row folder scrolls smoothly; switching modes preserves locations; no permanent empty inspector |
| **Cross-cloud copy** | Preview with exact items, conflicts and verification level; default skip; background execution; per-item progress; cancel; retry; receipt | 1 GiB mixed folder copy does not block browsing; cancel confirms within 1 s and reaps the child; 0 silent overwrites in fault injection |
| **Download / open** | Download to a temp directory, open with the system default app (Quick Look where available), show progress/cancellation and a receipt; no permanent local mirror | Opening a 100 MB file shows progress (determinate when bytes are reported, otherwise an explicit indeterminate state) and a clear temp-file location; failures are actionable |
| **Transfer history** | Queue and history for running/interrupted/completed runs; retry only after reconfirmation; clear history | Interrupted runs are explained on first paint; retry never overwrites |
| **Settings and diagnostics** | Accounts, indexing/privacy controls, theme (system/light/dark), data directory, rclone version, redacted diagnostic export, clear index/history | Indexing is off by default; clear leaves no recoverable filename data; export contains no names, paths or tokens |
| **CLI (read-only)** | `doctor`, `remotes`, `ls`, `plan-copy`, `transfers`, `catalog status`; `catalog search` planned | Exit codes and messages are actionable; no write command (`plan-copy` prints a preview only) |

**Provider scopes in v1:** Quick OAuth for Google defaults to `drive` (explicit `drive.file` / `drive.readonly` choices); the legacy standalone Keychain gateway stays `drive.readonly`. OneDrive `Files.Read` + `Files.ReadWrite` + `offline_access` + `User.Read`; Dropbox `account_info.read` + `files.metadata.read` + `files.content.read` + `files.content.write`. No separate delete, move or sharing scopes are requested. **`Files.ReadWrite` and `files.content.write` are broad write scopes that technically permit delete/move.** Olyvo requests them only to write copied files; the no-delete/no-move/no-overwrite guarantee is enforced by Olyvo’s argv and code (`copy`/`copyto`, `--ignore-existing`, no `sync`/`delete`/`move`/`purge`, conflict skip before the adapter), **not by OAuth scope**. **Updated 2026-12-21:** Quick OAuth defaults Google Drive to full `drive` so Olyvo can copy into Drive, create folders, rename and edit write-back; `drive.file` and `drive.readonly` remain explicit options. The read-only choice still enables browse/search/preview and copy out of Drive. The legacy standalone Keychain `olyvo-oauth` gateway stays read-only. If scope-level containment is required, choose `drive.readonly` or an imported rclone remote; do not describe legacy gateway accounts as writable.

## Explicit non-goals for v1

These are **not** approved and must not appear as roadmap commitments without a new human decision:

- **Upload** from the local disk to a cloud account.
- **Delete, move, rename, or overwrite** of remote files. `rclone sync` (which can delete) remains forbidden.
- **Sync, backup or bidirectional mirror rules**, including “delete orphaned” and scheduled jobs.
- **Mounting** a provider as a macOS volume, Finder extension or File Provider.
- **Sharing links, permissions, version history**, team/enterprise administration.
- **AI classification, duplicate detection, photo organization**.
- **A browsable local-disk location** (local disk is a v1.1 candidate; v1 only uses a temp directory for download/open).
- **Multiple windows/tabs**; **Windows/Linux release** (protocol-level support is retained, GUI QA is macOS only).
- **Telemetry, crash reporting, paid services**. (Owner-approved auto-update added 2026-12-18; see ADR-0016 and docs/UPDATES.md.)
- **Bidirectional rclone RC**; never enable the RC server.

## Release gate (v1)

This is the canonical release gate; `docs/ROADMAP.md` G5 must match it item for item. A release is shippable only when all of the following hold, verified on a real macOS build:

1. **Onboarding:** 8 of 10 target users connect two accounts and complete a first search without help (usability test, not assumption).
2. **Search trust:** on the fixed 200-name golden set, recall equals `LIKE`; on 1M synthetic rows, p95 ≤120 ms warm and p99 ≤300 ms; after browsing a folder, its index entries are fresh within 5 minutes; stale/partial states are visible.
3. **Copy integrity:** a 1 GiB mixed folder copies with per-item progress at ≥1 Hz, browsing stays responsive, cancel reaps the child within 1 second, and fault injection produces 0 silent overwrites and 0 silent deletions.
4. **Interruption:** killing the app during a copy produces an explained interrupted run on restart; retry re-confirms, skips confirmed items and never overwrites.
5. **Verification honesty:** the receipt distinguishes “copied (unverified)”, “verified by size”, “verified by hash” and “skipped (same name)”, and explains when a provider cannot provide a hash.
6. **Credential containment:** a sentinel token appears in no log, journal, settings file, UI string, argv or diagnostic export; the only bearer credential in the rclone child environment is a short-lived access token; no refresh token or Microsoft/Dropbox client secret is present; Google’s public desktop `client_secret` may be present because rclone requires it and is not treated as a bearer credential.
7. **Index privacy:** indexing is off by default; the data directory is `0700` and database files `0600`; “clear index” leaves no recoverable filename rows in the database, WAL or SHM.
8. **Packaging:** a signed, notarized app installs and launches on a clean macOS user account; it uses the user's local rclone and verifies `>=1.76.0` (ADR-0017).
9. **Chinese input:** IME QA passes on the filter → results → copy preview → destination picker path; no stale Pinyin candidate window remains after focus transfer.
10. **No unsupported destructive feature** ships under a different name.

## B versus A: the accepted trade-off

On 2026-11-15 the project owner chose **B** after reviewing S1 and S4, both of which recommended A first. This section records the cost; it does not reopen the decision (ADR-0007).

| | A — cross-cloud mover (not chosen) | B — multi-cloud workbench (chosen) |
| --- | --- | --- |
| Primary job | Move a folder from A to B | Find a file by name, then open/copy |
| Default surface | Two panes + transfer dock | Home/search + single browser + transfer dock |
| Desktop rewrite estimate | 15–20 person-days | 25–35 person-days |
| New v1 capabilities | none beyond the rewrite | catalog/search, home/recent, OAuth onboarding, download/open |
| Ongoing cost | low | provider OAuth verification (Google restricted-scope review, annual re-verification), index freshness/trust work, signed-build/Keychain dependency, a larger UI surface |
| Main risk | narrow market; contradicts the “one space” promise | index staleness/recall erodes trust; provider approval blocks onboarding |
| Survey recommendation | S1/S4 recommended A first | chosen by the owner with the cost known |

The person-day figures come from the 2026-11-15 architecture audit (S2, ±30%, single senior Rust/GPUI engineer). **They cover the desktop rewrite only and exclude catalog, OAuth, home/search and download/open.** Do not quote 25–35 as the total cost of B, and do not turn any estimate into a delivery date.

**What B buys:** the core JTBD (“I know the filename, not the account”) actually exists in v1, and the product stops being a dual-pane transfer client wearing a cloud icon. **What B costs:** longer time to a usable release, two new trust-critical systems (index freshness, credential handling), and a hard dependency on provider OAuth approval and a signed macOS build.

**Engineering rollback conditions** (not a product re-decision): if the catalog cannot meet the recall/latency/freshness gates after the C3 milestone, or OAuth is blocked by signing/provider verification at the O1/O2 gate, the fallback is an A-shaped release — import-only rclone remotes, browse + safe copy, search disabled behind a flag — while the catalog work continues. Invoking the fallback requires a new human decision recorded in `docs/DECISIONS.md`; it must not happen silently.

## Success metrics (targets, not measured yet)

| Metric | Target | Source of truth |
| --- | --- | --- |
| Search p95 (1M rows, warm) | ≤120 ms | `catalog_bench` |
| Search p99 | ≤300 ms | `catalog_bench` |
| Golden-set recall | 100% of `LIKE` results | catalog integration test |
| Index freshness after browsing | ≤5 minutes | integration test with injected clock |
| Sessions starting from search | ≥60% | opt-in local analytics only; **not approved**, so this stays a product hypothesis |
| Search leading to an action | ≥30% | same |
| Copy start from browse | ≤3 actions | usability observation |
| Interrupted runs explained | 100% | fault-injection test |
| Silent overwrite/delete | 0 | fault-injection test |

Telemetry is not approved; the session metrics above are hypotheses for usability studies, not instrumentation requirements.

## Current state (2026-11-23, `c1af73e` + P0-B/P0-C/P1-C/P1-D)

The app is a **single-window shell with a service-owned copy path and an in-app universal backend-config form**; the backend has grown, but no v1 surface is complete:

- Implemented in the app: native GPUI single-window shell (`SessionStore` with routes Home/Search/Accounts/Recent/Transfers/Settings/Browse); Browse on the Kit `DataTable` with history/filter/sort, multi-select (click/Cmd/Shift), keyboard navigation, optional inspector and a two-pane advanced toggle; window size/route restore; rclone detection; an app-owned `TransferService` over the per-file engine with per-item progress, cancellation, live dock rows, a capability-derived receipt dialog with partial artifacts and the unified failure panel, durable `transfers.jsonl` journal, interruption recovery and retry-after-confirmation that reopens the approval dialog; planned empty directories created via W4D `rclone mkdir`; the copy dialog is approval-only and cannot detach a run; a background `CatalogService` for opt-in indexing, scan/cancel/clear and debounced search grouped by account (C3/U3/M26), with Home privacy/index cards and result actions that re-list the parent folder before reveal/copy; the Accounts/onboarding route with explicitly labelled mock gateways (O5/M31; no browser, Keychain write or account creation); index-backed recent on Home/Recent shown separately from journal records (M32); **a universal Add Cloud page (S7b/M45) driven by the full `rclone config providers` schema (S7a/M44), with search/grouping, schema forms, masked secrets, a pre-write confirmation and exposure warnings, plus the app-owned config sink (S7c/M46) with generation backups, rollback and config-aware Browse**; read-only CLI (43 tests, including `catalog status`); **337 desktop tests, 129 adapter tests**. **GUI evidence:** on 2026-11-17 the universal entry, full installed-backend list (71 on this machine), `webdav` search filtering, WebDAV schema form and safety/target notices were observed on a real macOS GUI; the older dock/onboarding/Recent/table observations remain limited to the collapsed dock's presence. Expand/cancel/retry/receipt, Cmd/Shift-click, Shift+arrow, Cmd+A, sort-with-selection, double-click, filter, the copy dialog, the two-pane toggle, the inspector, the Home/Search/index surfaces, onboarding, Recent and Cmd-K are **not visually verified**. A full real-credential write → Browse flow was **not** observed.
- Implemented backend, partially wired: `olyvo-catalog` SQLite FTS5 + CJK bigram catalog with read-only status and the C5/M29 recent-files query (74 tests + 1 ignored benchmark) and `olyvo-catalog-rclone` bridge (39 tests; scans use `--files-only --no-mimetype`) are wired through the desktop `CatalogService`; M32 consumes `recent_files` on Home/Recent as an index snapshot separate from local journal copy records. The domain receipt/error-template model (R1A/M22, 15 tests; domain 62) now feeds U5/M28's dock receipt and unified failure panel; `olyvo-credentials` Keychain store (37 tests), `olyvo-oauth` protocol (68 tests), the adapter managed-account env builder and `StreamingOptions`, and `apps/oauth-spike` (13 tests, non-shipping) remain unwired to real views: O5/M31 added only mock onboarding gateways, and real OAuth/Keychain is BLOCKED (`-34018`). W4E/M33 added an adapter capability probe, but the desktop still uses declared capabilities until M35. W4D/M27's non-destructive `create_directory`/`rclone mkdir` (81 adapter tests at W4D, 91 after W4E, 109 after M44/M46, 129 after P0-C) is wired by U5/M28 for planned empty directories. `cargo test --workspace` runs **845 tests** (862 with `--features keychain-oauth` on the desktop) and ignores 3 benchmarks. The 1M catalog benchmark was re-run on 2026-11-24: 1,000,000 rows in 16.62 s (60,156 rows/s), database 154.6 MiB, worst query p95 69.4 ms, in-flight cancel 329 µs; the new UI-path guards measure 10k rows of display data at 2.20 ms and 250-hit grouping at 82 µs. GPUI paint timing remains unmeasured.
- P0 status: W3/M21 addressed P0-1 (per-file folder copy/retry), P0-3 (service-owned task) and P0-4 (per-item/≥1 Hz progress) in code and service tests, but their GUI acceptance was not observed, so they are not marked closed on screen evidence. P0-2 (remote names with spaces/`+`/`@`) is fixed in the adapter. `settings.txt` and `window.txt` still follow the umask; the real-hardware Keychain path is BLOCKED (`-34018`).
- Merged: W3/M21 desktop transfer-service ownership at `08fb224`; W4D/M27 adapter `mkdir` at `a0cb02c`; C3/U3/M26 desktop search and Home at `0f6ce6b`; C5/M29 read-only `recent_files` at `3d24134`; U5/M28 dock receipt/failure panel and empty-directory `mkdir` wiring at `12df70e`; O5/M31 mock onboarding seam at `6aa23cc`; W4E/M33 adapter capability probe at `ebb456f`; M32 recent wiring at `df031aa`; R1A/M22, W4C/M23 and C4/M24 are also merged. **ADR-0012 S7a/M44 backend catalog (`d036278`), S7b/M45 universal Add Cloud form (`28ce8cc`) and S7c/M46 app-owned config sink (`82482d6`) are merged on main `82482d6`.** **The next wave is M35 capability consumption, R2 download/open, U6 DnD/IME and R3 packaging/signing (R4 release QA follows).**
- Missing: a real Keychain-managed onboarding path (ADR-0015 makes ADR-0013's app-owned Quick OAuth the only v1 desktop OAuth flow and compiles the blocked `-34018` Keychain path only behind `--features keychain-oauth`; the default build reports `FeatureDisabled` if that seam is ever called (the Workbench v2 shell has no Accounts route) and points at Quick OAuth), desktop consumption of W4E's probe (M35; receipts still trust declared capabilities), in-app download/open QA, signing/notarization credentials, DnD and Chinese IME QA. Managed copy only targets managed remotes; imported destinations are a gap. **Closed in the 2026-11-23 wave:** `CloudPath` now mirrors rclone's remote-name grammar (a legal imported name with spaces/`+`/`@`/non-ASCII indexes, searches, reveals, downloads and builds a cross-cloud copy plan; whitespace-only/leading-`-`/separator names stay rejected), and the catalog's scan and query channels are separate (read-only WAL snapshots answer `search`/`recent` in < 100 ms during a scan, with a cancel+clear regression test). R5 redacted diagnostics export and an unsigned local `scripts/package_macos.sh` bundle builder are implemented; notarized distribution and R4 release QA remain open. No real account, provider hash probing, 1M benchmark or on-screen QA of search/onboarding/Recent was run; only the collapsed transfer dock's presence was observed on screen, not expand/cancel/retry/receipt.
