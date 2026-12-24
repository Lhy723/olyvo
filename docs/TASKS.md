# Agent-ready task queue

> Agents: choose **one** task at a time. One Task ID per branch/PR. Mark a task done only with commands, tests or on-screen evidence that match its acceptance. The default branch remains non-destructive: no delete, move, overwrite or sync.
>
> Status: reset 2026-11-15 (direction B, ADR-0007); wave status refreshed 2026-11-16 after O5/M31, W4E/M33 and U3-recent/M32 merged on main `df031aa`; 2026-11-17 adds the owner-approved ADR-0012 app-owned-config design and records the three completed S7a/S7b/S7c merges that implemented it (M44 `d036278`, M45 `28ce8cc`, M46 `82482d6`). The historical T00–T05b record at the bottom describes what was built before this reset; it is not the current plan.

## Unified activity surface (2026-12-24, M93–M96)

| Mission | Status | Evidence / boundary |
| --- | --- | --- |
| M93 — unified activity model & live speed sampling | DONE (merged on main, `f6e434a`/`a56c059`) | `models/activity_model.rs` derives `ActivityItem` over transfer/upload/download snapshots with stable keys, real start-instant ordering, active percent capped at 99, measured `speed_bps` on upload/download snapshots and redacted `Debug`. Unit tests cover ordering stability, terminal percent, measured stall and key stability. GUI unobserved. |
| M94 — upload approval sheet and drag-to-upload | DONE (merged on main, `675294e`/`aab5d68`) | `UploadService` wired into `OlyvoApp` (`jobs`, `cancel_upload`, `open_upload_retry`, `upload_approvals`); `UploadSheet` approval, drag-in upload path and retry via fresh narrowed approval. Service/desktop tests pass; real-account GUI unobserved. |
| M95 — unified bottom activity dock | DONE in code and unit tests | Bottom transfer pill consumes `ActivityItem` for uploads/downloads/transfers: spinner while active, per-kind actions (`cancel_activity`, `retry_activity`, `open_activity_receipt`), honest speed labels (`计算中`, `0 B/s`, measured rates), Reduce Motion gating. No on-screen animation/click observation claimed. |
| M96 — unified transfer-history page | DONE in code and unit tests | Sidebar `TransfersView` shows upload/download session activities alongside transfer runs and durable `transfers.jsonl` rows in `进行中 / 已完成 / 失败·中断`, including filters, keyword search, counts, cancelling state (`正在取消…`), upload-only re-approved retry, download no-retry/no-receipt/no-tree, honest speed/progress and `仅当前会话` labels; session rows never merge into journal records; insights bar explicitly scoped to transfers/journal (`仅云间传输 … 不含上传/下载`). GUI unobserved. |

**Boundary (superseded by M97–M98 below):** the M93–M96 cut kept uploads/downloads as in-memory session snapshots (then UploadService ≤16 terminal jobs, DownloadService ≤8 tasks), not durable journal records; ADR-0019 records the unified activity decision and its 2026-12-24 addendum records what changed.

**Verification at M96 merge (historical):** `python3 scripts/check_scaffold.py`, `cargo fmt --all -- --check`, `cargo test -p olyvo-desktop` (**779 passed / 2 ignored** default features; 772 before M96) and `cargo clippy -p olyvo-desktop --all-targets -- -D warnings` passed. No on-screen GUI observation is claimed.

## Durable upload/download history and removed caps (2026-12-24, M97–M98)

| Mission | Status | Evidence / boundary |
| --- | --- | --- |
| M97 — remove arbitrary activity caps | DONE (merged on main, `2b90cd4`) | Removed UploadService 16-task retention / 8-queue `QueueFull` / 10,000-file / depth-32 limits, TransferService 16-task / 8-queue limits, DownloadService 8-task retention / 16 drag-out cap, 64 dropped-path cap and TransfersView 60-row display cap. Every requested item is accepted/retained; approval, audit-before-write, `--ignore-existing`, cancellation kill+reap, timeouts, audit rotation and privacy bounds remain. |
| M98 — durable upload/download history | DONE in code and unit tests | `uploads.jsonl` events reconstruct durable upload records; new private `downloads.jsonl` audit (0600/0700, lock, fsync, 1 MiB × 2 rotation, `{"olyvo_downloads":1}`) written by `DownloadService`; `refresh_history` loads both audits off the UI thread and excludes records started at/after boot; `TransfersView` renders read-only `历史记录` rows in sections, filters, keyword search, day grouping and counts; transfers/journal rows stay distinct and insights stay transfer/journal-only. GUI unobserved. |

**Boundary:** durable upload/download records hold only destination-relative paths, remote-relative download sources, counts/statuses and timestamps — no local paths, sizes, durations, contents, credentials or provider output; durable rows are read-only and offer no cancel/retry/receipt/tree. Current-session rows remain `仅当前会话`. On-screen GUI behavior and real-account upload/download/transfer runs remain unverified.

**Verification (2026-12-24 M98):** `python3 scripts/check_scaffold.py`, `cargo fmt --all -- --check`, `cargo test --workspace` (**1342 passed / 2 ignored**; desktop **802 passed / 2 ignored** default features) and `cargo clippy -p olyvo-desktop --all-targets -- -D warnings` pass. No on-screen GUI observation is claimed.

## Stack refresh (2026-12-08)

Owner-requested upgrade to the latest published stack; only `apps/desktop/src/main.rs` needed source changes.

| Item | Result | Evidence / boundary |
| --- | --- | --- |
| GPUI Kit | `=0.10.0` → **`=0.13.0`** (`gpui-pre 0.3.16`) | Facade diff: async `open_window` returning `Task<Result<..>>`; `WindowBounds::centered(None, size, cx)`. |
| Workspace pins | `sha2 =0.11.3`, `ureq =3.6.0`, `url =2.5.9`; lock `serde_json 1.0.157` | Others already latest; licenses unchanged; no new dependency category. |
| Toolchain | Rust `1.100.1` | `rustup check`: up to date (2026-12-08). |
| Tests | **1,196 passed / 4 ignored** | desktop 561 default; `keychain-oauth` desktop 578; catalog 74（+2 ignored：1M benchmark、insights 预算）。 |
| CI | 2 jobs：`mac-workspace`（唯一跑测试）+ `linux-check`（仅 `cargo check`） | 2026-12-09 移除 Ubuntu 上重复的 test/clippy job；Linux 无运行时测试覆盖。 |
| Headless UI tests | Still blocked | `gpui-pre 0.3.16` requires unpublished `gpui-pre-bench-metrics =0.3.16`. |
| Runtime window | Created, content unobserved | 2026-12-08 launch: focused 1354×760 window on pid 95451, `window.txt` rewritten 23:38:29, clean SIGTERM exit; Screen Recording/Accessibility not granted, so no on-screen claim. |

## V9 Wave 1–5 acceptance scorecard (2026-11-29)

Nine atomic commits: `cb5ea75` (V9-1A), `53e2fde` (V9-1B), `205f8f2` (V9-2A), `88d24c2` (V9-3A), `776e214` (V9-3B), `41abfd7` (V9-4A), `db1f901` (V9-4B), `cebbad6` (V9-5A), `HEAD` (V9-5B). Every commit passed scaffold, fmt, workspace clippy, workspace tests and desktop `keychain-oauth` tests.

| Metric | Final result | Evidence / boundary |
| --- | --- | --- |
| Workspace tests | **1,196 passed / 3 ignored** | Default desktop **561 passed / 2 ignored**; `keychain-oauth` desktop **578 passed / 2 ignored**. |
| File-wide dead-code allows | **0** | `grep` zero; scaffold guard plus self-check rejects new file-level allows. |
| Largest non-test desktop implementation | **1,186 (`views/sidebar.rs`)** | **0** files over 1,200; `temp_hygiene.rs` 219, `file_compare_sheet.rs` under 400. |
| Release / 1M | **19.136 MB / Lite DMG 9.179 MB / 85.521 ms** | Full DMG 44.571 MB, icon 260,083 bytes. Binary **missed the ≤18.8 MB target**; recorded honestly. |
| Compare cancellation | Done in code and tests | Shared media token passed to both bounded reads, Drop cancels hash+media, cancelled token skips the head read, both paths copy with 800ms feedback. |
| Temp / sidebar / insights | Done in code and tests | Four-class temp guards and numeric diagnostics; atomic rename/reorder/remove; deduplicated transfer fold with folder-root exclusion. |
| Theme / overlay / palette | Done in code and tests | WCAG 2.1 thresholds + compositing tests; shared overlay transition with Reduce Motion; 14 actions and generated HelpSheet rows; app-wide chord uniqueness. |
| Cross-module closure | Done in code and tests | Duplicate report is formula-safe, relative-path-only, `0600`, and compares the first two distinct copies through the existing File Compare sheet. |

**V9-6A human macOS/cloud checklist:** export diagnostics for real `[启动耗时]`, five-stage RSS and temp-sweep counts; exercise sidebar rename/reorder/remove, transfer insight failure filter, 14-action `⌘K>`, Go-to-Path Tab completion, dual-pane preset right path, Home duplicate report and one-click compare with real cloud hashes, CSV/MD receipts and VoiceOver. No GUI, real-account or live RSS observation is claimed.

## V8 Wave 4–5 acceptance scorecard (2026-11-27)

Four atomic commits: `654ef25` (V8-4A), `90c195b` (V8-4B), `5f88c7c` (V8-5A), `HEAD` (V8-5B). Every commit passed scaffold, fmt, workspace clippy, workspace tests and desktop `keychain-oauth` tests.

| Metric | Final result | Evidence / boundary |
| --- | --- | --- |
| Workspace tests | **1,149 passed / 3 ignored** | Default desktop **517 passed / 2 ignored**; `keychain-oauth` desktop **534 passed / 2 ignored**. |
| Largest non-test desktop implementation | **1,190 (`views/sheets/preview_sheet/mod.rs`)** | **0** files over 1,200; `file_compare_sheet.rs` **394**, state split into a 296-line module. |
| Home continue / empty states | Done in code and tests | ≤3 newest preset/search shortcuts, zero node when empty; soft icon disc and one-action hierarchy with WCAG contrast test. |
| Precise transitions | Done in code and tests | Hash verdict, path highlight and quota bar use Reduce Motion-aware micro transitions; ids replay only on a real switch. |
| Multi-select / sorting | Done in code and tests | ≥2-row path copy and selection-only export; three sort chords with visible direction, HelpSheet and accessibility updated; pane-focus chord moved. |
| Side-by-side compare | Done in code and tests | Two-pane one-file gate without name matching, unknown-safe byte delta, on-demand bounded media, explicit parallel hash/cancel, read-only, Esc focus. |

**Wave 6A human macOS/cloud checklist still open:** 20-minute V6/V7/V8 script; five-stage RSS plus `[启动耗时]`; real-cloud hash and media comparison; Home quick continue with empty/non-empty stores; visual/WCAG empty states; transition smoothness and Reduce Motion; multi-select menu, selection export/Finder and moved sort/pane chords; file compare with different names, cancel/timeout and Esc; VoiceOver pass.

## V8 Wave 1–3 acceptance scorecard (2026-11-27)

Five atomic commits: `96cc9ca` (V8-1A), `17cfb62` (V8-1B), `cf26bed` (V8-2A), `a260734` (V8-3A), `HEAD` (V8-3B). Every commit passed scaffold, fmt, workspace clippy, workspace tests and desktop `keychain-oauth` tests.

| Metric | Final result | Evidence / boundary |
| --- | --- | --- |
| Workspace tests | **1,129 passed / 3 ignored** | Default desktop **497 passed / 2 ignored**; `keychain-oauth` desktop **514 passed / 2 ignored**. |
| Largest non-test desktop implementation | **1,190 (`views/sheets/preview_sheet/mod.rs`)** | **0** files over 1,200; Transfers tests moved out to preserve the cap. |
| F1–F5 audit defects | **5/5 cleared** | Dual-pane right path, GoToPath keyboard completion/no allow, dead CopyablePath removal, unique private_fs writer, pinyin + lifecycle lock evidence. |
| Thumbnail cache control | Done in code and tests | 32/64/128 MiB persisted budget, immediate LRU shrink, live stats, clear keeps 0700. |
| Release / benchmark | **19.003 MB / 9.120 MB / 69.489 ms** | Binary ≤20 MB, Lite DMG ≤9.5 MB, worst Chinese 1M p95 ≤120 ms; exact bytes recorded in CHANGELOG. |
| Transfer search / receipts | Done in code and tests | Zero-I/O keyword/status/cause filtering; formula-safe relative-path-only CSV/Markdown receipts via private new-file and Finder Toast. |
| CLI read-only matrix | Done in code and integration tests | `hash` and `about` normal/unsupported/invalid-path/leak coverage. |

**Human GUI/real-cloud acceptance still open:** thumbnail budget dropdown/live stats/clear Toast, transfer keyword UI, receipt save/Finder reveal, real-cloud `hash/about`, and the existing V3–V8 visual/VoiceOver/RSS acceptance script. No screen, real-account or live RSS observation is claimed.

## V7 Wave 3–5 acceptance scorecard (2026-11-27)

Five atomic commits: `e9491fd` (V7-3A), `02c1b45` (V7-3B), `d1b1690` (V7-4A), `7c6cf41` (V7-4B), `HEAD` (V7-5A). Every commit passed scaffold, fmt, workspace clippy, workspace tests and desktop `keychain-oauth` tests.

| Metric | Final result | Evidence / boundary |
| --- | --- | --- |
| Workspace tests | **1,102 passed / 3 ignored** | Default desktop **476 passed / 2 ignored**; `keychain-oauth` desktop **493 passed / 2 ignored**. |
| Largest non-test desktop implementation | **1,190 (`views/sheets/preview_sheet/mod.rs`)** | **0** files over 1,200. |
| File semantics / timeline | Done in code and tests | Six high-contrast dark/light file colors, Folder Diff stripes, local-day transfer groups and normalized ratio bars. |
| Copy feedback / motion | Done in code and tests | 800ms Copy→Check with stale-generation guards; StatusBar and Preview zoom use Reduce Motion-aware micro transitions. Sidebar submenu keeps Kit-native expansion because the component exposes no public animated submenu state. |
| Command palette | Done in code and tests | Static ten implemented actions, `>` mode, Chinese/English/pinyin filtering, arrow selection, Enter execution and focus return. |
| Go to Path | Done in code and tests | Shift-Cmd-G, absolute/relative CloudPath, live validation before dispatch, cache-only completions, Esc focus return. |
| Workspace presets | Done in code and tests | Explicit-save atomic 0600, eight-item cap, corrupt fallback, five-field layout-only schema, dual-pane/multi-tab restore, accessible delete, diagnostics sentinel. |

**Wave 6A human macOS/cloud items still unobserved:** real command-palette execution/focus, Chinese IME path jump, workspace save/switch/delete and VoiceOver; semantic-color readability, timeline grouping, copy check feedback, sidebar native collapse and image zoom animation; plus the existing V3–V6 RSS, Folder Diff hash, export/Finder, queue and maintenance checks. No GUI, real-account or live RSS observation is claimed.

## V7 Wave 1–2 acceptance scorecard (2026-11-27)

Four atomic commits: `8ab189e` (V7-1A), `c14b962` (V7-1B), `60fab93` (V7-2A), `HEAD` (V7-2B). Every commit passed scaffold, fmt, workspace clippy, workspace tests and desktop `keychain-oauth` tests.

| Metric | Final result | Evidence / boundary |
| --- | --- | --- |
| Workspace tests | **1,078 passed / 3 ignored** | Default desktop **452 passed / 2 ignored**; `keychain-oauth` desktop **469 passed / 2 ignored**. |
| Largest non-test desktop implementation | **1,190 (`views/sheets/preview_sheet/mod.rs`)** | **0** files over 1,200; CopySheet summary moved to its own submodule. |
| Startup observability | Done in code and sentinel test | Four fixed numeric millisecond labels in diagnostics; no paths/secrets; provider schemas and history remain off the first-frame path. |
| Catalog maintenance | Done in code and integration tests | Explicit orphan pruning + VACUUM, running-scan refusal, before/after bytes, active rows preserved, 0700/0600 retained, Settings Toast. |
| Packaging | arm64 path exercised; x86_64 parameter implemented | `OLYVO_ARCH` selects Rust target/artifact/DMG name and validates binary/rclone architecture; Info.plist has version/copyright metadata. x86_64 target was not installed, so no cross-build is claimed. |
| Folder Diff hashes | Done in code and pure/UI tests | Strongest common SHA-256/MD5/QuickXorHash, ASCII case normalization, per-row parallel on-demand probes, cancel/stale guards, no batch requests. |
| CopySheet estimates | Done in code and pure tests | Pending/skipped known and unknown totals; theoretical duration only with explicit KiB/s limit and all pending sizes known. |

**Still unobserved on real macOS/cloud:** diagnostics startup export, Catalog compaction button/Toast and real space release, x86_64 package, Folder Diff hash click/cancel/result presentation, CopySheet summary/estimate presentation, and VoiceOver. No screen or live user-database observation is claimed.

## V7-2A — Folder Diff on-demand hash comparison (2026-11-27)

- **DONE in code and focused tests; GUI/real-cloud unobserved.** `olyvo_domain::compare_hash_maps` is pure, normalizes algorithm/digest ASCII case, ignores unusable empty digests and selects the strongest common algorithm in the order `SHA-256` > `MD5` > `QuickXorHash`. Four domain tests cover priority, normalization, matching/differing evidence and no common algorithm.
- Every direct or recursive mismatch row carries exact left/right cloud paths and an explicit “核对哈希” button. A click spawns both V6-5B fingerprint probes before awaiting either; each keeps the existing 15-second timeout, shared cancellation and null stderr. Reload/close cancels outstanding probes and stale results are discarded by load generation plus cancellation-token identity.
- The row reports only `内容一致（仅元数据不同 · 算法）`, `内容已变化（算法 不一致）`, or `无法通过哈希比对` (including timeout/read failure). No automatic or batch hash request exists, and copy approval/overwrite behavior is unchanged.
- **Evidence:** focused domain/desktop tests, desktop full suite, scaffold and domain/desktop clippy pass. `folder_diff.rs` remains below the 1,200-line implementation cap. No real provider hash result, click/cancel flow or screen observation is claimed.

## V5 Wave 3–5 acceptance scorecard (2026-11-27)

Five atomic commits: `ae5e6c1` (V5-3A), `d7e8e05` (V5-3B), `880bc60` (V5-4A), `9400d7e` (V5-4B), `HEAD` (V5-5A). Every commit passed `scripts/check_scaffold.py`, `cargo fmt --all -- --check`, `cargo clippy --workspace --all-targets -- -D warnings`, `cargo test --workspace`, and `cargo test -p olyvo-desktop --features keychain-oauth`.

| Metric | V5 Wave 1–2 baseline | Wave 3–5 final result | Acceptance note |
| --- | --- | --- | --- |
| Workspace tests | 1,003 passed / 3 ignored | **1,019 passed / 3 ignored** | Default desktop **407 passed / 2 ignored**; `keychain-oauth` desktop **424 passed / 2 ignored**. |
| Largest non-test desktop implementation | 1,197 (`shell/mod.rs`) | **1,198 (`shell/mod.rs`)** | **0** files over 1,200 lines. |
| Home → search | No type drill-down | File-type slices open ⌘K with matching chips | Image/video/document/audio/archive/code covered; `Other` opens unfiltered search. GUI unobserved. |
| MillerColumns | Fixed equal columns | Per-tab clamped ratios, drag/reset, 250 ms full-path hover | Pure clamp/restore/dwell tests pass; drag/tooltip GUI unobserved. |
| Motion | Existing shared 135 ms primitive | Tab/pin/Diff/Inspector micro transitions | Arc endpoint/monotonic and Reduce Motion tests pass; visual smoothness unobserved. |
| Keyboard/sidebar/history | No numeric tab shortcuts or context menu | ⌘1–⌘8 / ⌘9, five-action remote menu, eight-entry memory-only history | Clamp/Help/dedup/cap/zero-I/O tests pass; real keyboard/menu/IME behavior unobserved. |
| Preview find | No in-page find | ⌘F, UTF-8 ASCII/CJK matches, cyclic navigation, layered Esc, wrap, copy-all Toast | Pure match/cycle/Esc tests pass; real focus/scroll/IME behavior unobserved. |
| Safe list export | None | CSV/Markdown copy/save from Browse/search/Diff; new 0600 files; Finder Toast | Formula/escaping/unknown-size/relative-path/no-overwrite tests pass; picker/Folder/real export unobserved. |

**Task status:** V5-3A, V5-3B, V5-4A, V5-4B and V5-5A are **DONE in code and unit tests**. Search history has no persistence path; exports contain only name, remote-relative path, type, size and modification time; no credentials, tokens, account names or local config paths are added. No Cargo direct dependency was added; Wave 6B ADR-gated writes remain unstarted.

**Wave 6A human macOS / real-cloud acceptance still open:** breadcrumb quick-switch and Esc/outside-click; five-stage RSS sampling; Preview 2.0 plus V5-4B find/wrap/copy; FIFO plus bandwidth limiting; Toast/focus-ring/shortcut/multi-select behavior; Folder Diff 2.0 safe copy and recursive cancel; Miller drag/hover; Home type drill-down; sidebar context menu; memory search history with Chinese IME; CSV/Markdown file picker, 0600 output and Finder reveal; VoiceOver pass. No screen observation is claimed for these items.

## V6 Wave 1–2 acceptance scorecard (2026-11-27)

Four atomic commits: `04832d9` (V6-1A), `b5fb019` (V6-1B), `e765632` (V6-2A), `HEAD` (V6-2B). Every commit passed scaffold, fmt, workspace clippy, workspace tests and desktop `keychain-oauth` tests.

| Metric | Final result | Evidence / boundary |
| --- | --- | --- |
| Workspace tests | **1,036 passed / 3 ignored** | Default desktop **422 passed / 2 ignored**; `keychain-oauth` desktop **439 passed / 2 ignored**. |
| Largest non-test desktop implementation | **1,188 (`shell/mod.rs`)** | **0** files over 1,200 lines. |
| `olyvo-desktop` | **18,622,432 bytes / 18.622 MB** | Below the 22 MB regression warning threshold. |
| Full `.app` / Full DMG | **107,971,389 / 44,315,080 bytes** | Unsigned arm64, bundled rclone v1.76.0. |
| Lite `.app` / Lite DMG | **18,958,500 / 8,976,217 bytes** | Unsigned arm64, requires rclone on PATH. |
| Icon | **260,083 bytes** | Below the 400 KB regression warning threshold. |
| Release 1M benchmark | **54,308 rows/s; 71.331 ms** worst Chinese p95 | ≤120 ms target; run on 2026-11-27. |
| Default Cargo features | No redundant defaults | Desktop `default = []`; `keychain-oauth` explicit opt-in; other crates implicitly empty. |
| Idle reclaim / Preview virtualization | Done in code and pure tests | Five-minute focus gate, busy deferral, TTL/current-directory preservation, failure-only thumbnail cleanup, SQLite shrink; 2,000-line layout/find mapping and UTF-8 wrap tests. |
| Optional auto-index | Done; default **Off** | `0600` round-trip, one next-due timer, transfer/scan deferral, opted-in overdue account targeting, immediate disable cancellation. |
| FIFO priority | Done in code and service test | Position 2+ only; running task untouched; **1 → 3 → 2** regression. |
| CLI `folder-diff` | Done in code and integration tests | Read-only `lsjson`, text/CSV/Markdown, invalid paths rejected before rclone, no config/token/stderr leaks or mutating argv. |

**Wave 6A human macOS / real-cloud acceptance still open:** Full/Lite DMG install and Finder launch; five-stage RSS sampling; continuous five-minute focus/refocus reclaim and before/after RSS; virtualized long Preview + Word Wrap + ⌘F on screen; auto-index settings/timer with real opted-in accounts; queue-priority button interaction; CLI against real remotes; VoiceOver pass. No screen, real-cloud or live RSS observation is claimed.

### Queued transfer prioritization (2026-11-27)

- **DONE in code and unit tests; GUI unobserved.** Follow-up to V4-4B: `TransfersView` offers an icon-only “优先执行” action only when a task is `Queued` at waiting-queue position 2 or later. The Chinese accessibility name is `优先执行排队任务 {id}`.
- `TransferService::prioritize(id)` validates that the task is still queued and not already first, moves only its in-memory `QueuedTransfer` to the front, and refreshes every waiting position. It does not touch the running task, cancellation tokens, journal or worker spawning; unknown/running/terminal/cancelled/already-first ids return `false`.
- The shell routes the callback through `cx.defer` before service mutation and same-entity snapshot refresh, matching the existing cancel re-entrancy fix.
- Regression: with task 1 running and tasks 2/3 queued, prioritizing 3 produces **1 → 3 → 2**; the test also proves no extra child starts and no running child is reaped during reorder. Queue prioritization remains desktop-only; the companion CLI `folder-diff` is a separate read-only comparison/export command.

### Continuous-unfocus idle reclaim (2026-11-27)

- **DONE in code and pure unit tests.** GPUI/macOS window-activation events track one continuous unfocused period. A single 5-minute timer fires once only when transfers (including queued work), downloads and catalog scans are idle; busy threshold checks defer to service completion, and refocus resets the timer/latch.
- **Mild scope only:** prune expired `DirListingCache` entries except the current directory, clear `ThumbnailStore` failure records, and run `PRAGMA shrink_memory` on the catalog worker's existing read-only connection. No session/view reset, thumbnail-file deletion, row-cache release, preview/text-buffer release, task cancellation, database creation/migration or new dependency.
- **Tests:** injected `Instant` values pin the exact 300-second threshold, duplicate blur handling, one-shot behavior, refocus reset and busy deferral without sleeps or host CPU timing; cache tests prove current-directory preservation and expired-row accounting; thumbnail tests prove ready/loading/files survive while failures are removed.
- **Still unverified:** live macOS focus/refocus delivery after five minutes and before/after RSS. No GUI or memory-size observation is claimed.

## V6 Wave 3–5 acceptance scorecard (2026-11-27)

Six atomic commits: `5c957eb` (V6-3A), `eb96381` (V6-3B), `3c78b3e` (V6-4A), `3c8e773` (V6-4B), `766b2b5` (V6-5A), `HEAD` (V6-5B). Every commit passed scaffold, fmt, workspace clippy, workspace tests and desktop `keychain-oauth` tests.

| Metric | Final result | Evidence / boundary |
| --- | --- | --- |
| Workspace tests | **1,063 passed / 3 ignored** | Default desktop **446 passed / 2 ignored**; `keychain-oauth` desktop **463 passed / 2 ignored**. |
| Largest non-test desktop implementation | **1,190 (`views/sheets/preview_sheet/mod.rs`)** | **0** files over 1,200 lines. |
| StatusBar / highlights / quotas | Done in code and pure tests | 28px footer; pane/index/bandwidth/density state; UTF-8 Chinese/English/Emoji highlighting; exact 85%/95% quota thresholds and no fake zero progress. |
| Micro transitions | Done in code | Browse mode/filter, Home chart and ⌘K results use 135ms Arc ease-out; Reduce Motion tests prove single-frame completion. |
| Tab loop | Done in code and boundary tests | Eight-entry memory-only LIFO, `⇧⌘T`, duplicate/close/close-other/close-right, MAX_TABS and one-tab invariants. |
| List widths / Help filter | Done in code and tests | Clamped drag, double-click reset, locked 0600 persistence, startup restore, Chinese/key shortcut filtering. |
| Saved Searches | Done in code and security tests | Explicit-save-only atomic 0600 JSON, 12-item cap, dedup/corrupt fallback/delete, collapsible sidebar, diagnostics sentinel non-leak. |
| File fingerprints | Done in code and adapter tests | Explicit per-file `lsjson --hash --stat`, 15s timeout/cancel kill+reap, multi-algorithm/empty-hash parsing, no raw stderr, Inspector/Preview copy Toast. |

**Wave 6A 15-minute human macOS / real-cloud script remains open:**
1. Finder-launch the latest Full `.app`; confirm bundled rclone in diagnostics and record cold-start RSS.
2. Browse a 10k directory; record RSS; drag/reset List and Miller columns; use breadcrumb/chips; test `⌘1..⌘9`, `⌘W` and `⇧⌘T`.
3. Home image drill-down to highlighted ⌘K results; preview five images and record RSS; exercise text/Markdown/JSON `⌘F`, wrap and one explicit Inspector fingerprint; close Preview and record RSS.
4. Set 2 MB/s bandwidth; run Folder Diff filters/recursive cancel; generate safe copy plans and verify FIFO priority; inspect receipts/Toasts; export CSV/Markdown and reveal in Finder.
5. Close to Dock and record final RSS; reopen; run VoiceOver across sidebar, StatusBar and ⌘K. No real-screen, real-cloud or live RSS observation is claimed.

## V6-4A — tab close/reopen loop (2026-11-27)

- **DONE in code and unit tests; GUI unobserved.** `SessionState` keeps an eight-entry, memory-only `VecDeque<TabSnapshot>` mirrored by `SessionStore`; it is not part of `UiPrefs` or any persisted settings shape.
- `⇧⌘T` / `Ctrl+Shift+T` restores the most recently closed route and Browse directory LIFO. Restore and duplicate both respect `MAX_TABS = 8`; a restore attempted while full leaves the snapshot queued.
- Tab right-click actions are exactly “复制此标签页”“关闭此标签页”“关闭其他标签页”“关闭右侧标签页”. Close-other keeps and activates its anchor, close-right truncates after its anchor, and no close path can remove the last tab. Popup dispatch uses `cx.defer` before the synchronous store-change refresh.
- `HelpSheet` and the global shortcut table include the restore action. No HelpSheet search or List column-width work is part of V6-4A.
- `session/tests.rs` covers the eight-snapshot cap, LIFO restoration with a fresh owned listing, duplicate route/directory copying, max-tab protection, close-other/close-right boundaries, unknown IDs and the one-tab invariant. All non-test desktop implementation files remain ≤1,200 lines.
- **Still unverified:** real macOS right-click menu, keyboard delivery and on-screen restore behavior.

## V6-5A — Saved Searches / 智能视图 (2026-11-27)

- **DONE in code; GUI unobserved.** The new `infra/saved_searches.rs` (346 lines including tests) owns only explicitly saved `(id, title, query_string)` entries. Save/delete intents are serialized by the shell and executed off the UI thread; a synced `0600` sibling is atomically renamed over `saved_searches.json` inside the `0700` data directory. Queries are trimmed and deduplicated, the 13th distinct query is refused without changing the list, and malformed/unreadable input becomes an empty list with `load_failed` surfaced in the sidebar.
- ⌘K writes nothing until its “保存为智能视图” button is clicked. The sidebar's collapsible “智能视图” submenu reuses `OpenSearchWithQuery` (one query, the existing 150 ms debounce and local index), and every delete button has a Chinese `accessibility_label`. Save/delete failures stay inline with preserved-state/retry guidance.
- `diagnostics.rs` seeds saved-title and saved-query sentinels into the real private file and asserts zero hits in the export. `command_search/history.rs` is unchanged and still has a source-level no-file-I/O regression.
- **Still unverified:** on-screen save/reopen/delete/collapse behavior, Chinese IME around the new button and VoiceOver pronunciation.

## V5 Wave 1–2 acceptance scorecard (2026-11-26)

Six atomic commits: `2dab151` (V5-1A Part 1), `0bb68a1` (V5-1A Part 2), `519db04` (V5-1B), `b36f89a` (V5-2A), `e4b1b8d` (V5-2B), `HEAD` (V5-2C). Every commit passed `scripts/check_scaffold.py`, `cargo fmt --all -- --check`, `cargo clippy --workspace --all-targets -- -D warnings`, `cargo test --workspace`, and `cargo test -p olyvo-desktop --features keychain-oauth`.

| Metric | V4 baseline | V5 final measured result | Acceptance note |
| --- | --- | --- | --- |
| Largest desktop non-test implementation | 1,877 (`store.rs`) | **1,177 (`models/accounts_model.rs`)** | All desktop non-test implementation files are ≤1,200 lines; **0** exceed the cap. |
| Workspace tests | 993 passed / 3 ignored | **1,003 passed / 3 ignored** | Default desktop **392 passed / 2 ignored**; `keychain-oauth` desktop **410 passed / 2 ignored**. |
| Inactive-tab display cache | Two reused FileList entities; no explicit tab-change release | Tab change and Dock-only reclaim drop `RowDisplayData`; retained `CloudEntry` rows rebuild on return | Unit test proves release + rebuild without data loss. No live RSS curve captured. |
| Runtime RSS / cache watermarks | Instrumented, no live sample | Unified reclaim includes FileList, PreviewSheet, `DirListingCache`, `ThumbnailStore` and catalog | No real five-stage RSS sample was captured; instrumentation remains unit-tested only. |
| Transfer bandwidth | No `--bwlimit` | Validated persisted presets; structured `--bwlimit <N>K` only for limited new tasks | Adapter exact-argv/zero/illegal tests and settings `0600` round-trip pass. Real throughput control unobserved. |
| Folder Diff | Direct-child only, no filters | Kind chips + keyword + optional recursive read-only compare, **5,000 items / 30 s**, cancel kill+reap, explicit partial labels | Domain relative-path/truncation tests and desktop cancel/reap test pass; real-cloud/GUI unobserved. |
| Multi-account health | Per-account probe only | Home/Add Cloud “全部重新检测”, max **4** concurrent, count-only Toast and managed reauth action | Mixed-state/sentinel test passes; live provider and GUI behavior unobserved. |
| Release size / 1M benchmark | 18,373,776-byte fat binary; 70.6 ms worst p95 | **Not rerun in V5** | V4 values remain the latest measured artifacts; no V5 size/performance claim. |

**Task status:** V5-1A, V5-1B, V5-2A, V5-2B and V5-2C are **DONE in code and unit tests**. Pure structural commits changed no behavior; no Cargo direct dependency was added; the default-vs-`keychain-oauth` boundary remains isolated; Wave 6B ADR-gated writes remain unstarted.

**Still requires human macOS GUI / real-cloud acceptance:** tab-switch cache rebuild and Dock-only RSS curve; Settings bandwidth presets and CopySheet/TransferPill labels; real `--bwlimit` throughput; Folder Diff chips/keyword/recursive cancel/partial copy flows; all-account health Toast and reauthorization jump. No screen observation is claimed for these V5 items.

## V4 Wave 3 → 6A acceptance scorecard (2026-11-26)

Six atomic commits: `30b9fe2` (V4-3A), `5f4360f` (V4-3B), `18d8296` (V4-4A), `5f570ca` (V4-4B), `1b91ad6` (V4-5A/5B), and the V4-6A Folder Diff commit. Every commit passed scaffold, fmt, workspace clippy, workspace tests and desktop `keychain-oauth` tests. Final quiet counts: **workspace 993 passed / 0 failed / 3 ignored**, default desktop **387 passed / 2 ignored**, `keychain-oauth` desktop **404 passed / 2 ignored**.

| Metric | V3/V4 baseline | Final measured result | Acceptance note |
| --- | --- | --- | --- |
| `apps/desktop/src/` root entries | 36 | **10** | Target ≤10 met. |
| Largest desktop implementation file | 2,302 (`command_search.rs`) | **1,877 (`store.rs`)** | Reduced, but the broader ≤1,200 target is **not met**; `preview_sheet.rs` is 1,776 and `account_gateway.rs` 1,718. |
| `civil_from_days` implementations | 7 | **1** | Repo-wide grep target met. |
| `ensure_private_dir` implementations | 3 | **1** | Only catalog's documented standalone exception remains. |
| `olyvo.icns` | 1,199,699 bytes | **260,083 bytes** | ≤350 KB target met; generated asset remains ignored by git and is rebuilt by `build_icns.sh`. |
| Release `olyvo-desktop` | V3 documented 21.2 MB; measured thin LTO 22,470,624 bytes | **18,373,776 bytes** final fat-LTO build | Thin→fat checkpoint was 22,470,624 → 18,208,000 (−19.0%); final includes all Wave 3–6A features. |
| 1M benchmark | V3 p95 75.6 ms | **worst p95 70.6 ms**, 55,826 rows/s | Fat-LTO checkpoint meets ≤120 ms and ≥50k rows/s. |
| Full / Lite DMG | V3 documented 42 MB / 8.8 MB | **44,272,699 / 8,870,924 bytes** final unsigned DMGs | Full grew with the new feature set; Lite remains about 8.46 MiB. Mount/install not observed. |
| Runtime RSS / cache watermarks | Not available | Real `task_info` RSS + listing directory/entry counts + thumbnail count/bytes in redacted diagnostics | Sentinel and positive-RSS tests pass; no before/after live-process RSS sample was captured. |
| Preview 2.0 / Folder Diff | Preview interactions withdrawn / no diff | Global preview route, image zoom/rotate/siblings, safe Markdown/JSON, live current-directory diff | Unit-tested; real-cloud and GUI paths remain unobserved. |

**Unit-tested in this wave:** Preview buffer/temp cleanup; zoom/sibling/rotation bounds; JSON fallback; Markdown zero-URL emission; global preview command/effect; FIFO order and zero-child queued cancel; failed-only retry projection; toast action lifetime; multi-select unknown-size handling; Folder Diff case/size/mtime/`None`/empty behavior and non-overwrite copy projection.

**Still requires human macOS GUI acceptance:** Lite missing-rclone copy/Toast/re-probe; Preview close/Esc focus, zoom/wheel/rotation/sibling keys, Markdown/JSON views; FIFO queue labels/cancel and failed-only approval; Toast stacking/action animation in both themes and Reduce Motion; focus-ring contrast; ⌘I/⇧⌘C clipboard behavior; Folder Diff grouping, collapse and both CopySheet flows against real accounts. No screen observation is claimed for these items. Wave 6B write features remain unstarted.

## Current state (2026-11-23, `c1af73e` + AGENT_DEVELOPMENT_GUIDE wave)

> Guide: [`docs/AGENT_DEVELOPMENT_GUIDE.md`](AGENT_DEVELOPMENT_GUIDE.md). Gates for this wave: `python3 scripts/check_scaffold.py` PASS · `cargo fmt --all -- --check` PASS · `cargo clippy --workspace --all-targets -- -D warnings` PASS · `cargo test --workspace` **845 passed / 0 failed / 1 ignored** by default (`benchmark_1m`), and `cargo test -p olyvo-desktop --features keychain-oauth` restores desktop 337 / workspace 862. No on-screen GUI observation was made in this pass.

- **Task P0-A — clean baseline + documentation convergence: DONE.** The four uncommitted desktop diffs were reviewed and committed as one UI-polish change (inset 12 px dividers, Home overview cards on a 2-column grid with `min_w_0`, de-duplicated view backgrounds, rounded bottom banner). Local agent tooling (`.alma-snapshots`, `skills/`) is ignored instead of tracked. `README.md`, `AGENTS.md`, `docs/PRODUCT.md` and `docs/ROADMAP.md` now state GPUI Kit `=0.10.0`, the 862-test baseline and "unit-tested vs on-screen observed" honestly; the "GPUI Kit 0.9.0 / 728 tests" contradictions are gone.
- **Task P0-B — catalog scan/query separation: DONE (code was already split; the contract is now pinned by tests).** `apps/desktop/src/catalog_service.rs` keeps the writable `Catalog` on the scan worker and answers queries on a second thread that opens a `SQLITE_OPEN_READ_ONLY` + `PRAGMA query_only` `CatalogReader` snapshot. New tests: `search_and_recent_answer_while_a_scan_is_running` (both < 100 ms while a delayed scan is still listing) and `cancel_then_clear_during_a_scan_deletes_the_old_index_without_handle_conflicts` (no `Clear` failure, DB/WAL/SHM `0600`, no rollback journal, cancelled scan reported as cancelled). Stale module docs corrected.
- **Task P0-C — `CloudPath` remote-name rules: DONE.** `crates/domain` now mirrors the adapter's `listremotes` grammar: a non-empty name without `:`/`/`/`\` or control characters is legal, including spaces, `+`, `@` and non-ASCII; leading/trailing whitespace, a leading `-` (rclone would parse it as an option) and a bare `app/` are rejected. `CloudPath::root` validates the raw name first so `bad:name` can no longer be reinterpreted as remote `bad` + path `name:`. Tests cover parse/round-trip/`parent`/`segments`/`join` for the guide's examples, `catalog-rclone` indexes+searches such an account and proves the `remote:path` argv token stays intact, and `apps/desktop` builds a cross-cloud copy plan between two imported names. `olyvo-cli doctor` now says these names are supported (no rename advice).
- **Task P1-C — R5 redacted diagnostics export: DONE.** `apps/desktop/src/diagnostics.rs` builds an aggregate-only summary (app version, OS/arch, uptime, rclone status + validated version, remote count + backend-type distribution, catalog counts, journal run/item/error counts) and writes it `0600` with `create_new` into the `0700` data directory. Settings → 存储 shows the exact include/exclude list, an "导出并复制诊断摘要" button and the resulting file name. A sentinel regression test seeds a remote name, file name, path, query, token, client secret, stderr text, e-mail and `/Users/...` path into the meta/journal/catalog sources and asserts **zero** hits in the export.
- **Task P1-D — CI coverage + macOS packaging: DONE (unsigned local bundle).** The Ubuntu `headless` job now also runs `olyvo-transfer`, `olyvo-catalog`, `olyvo-catalog-rclone` and `olyvo-oauth` tests + clippy. `scripts/package_macos.sh` builds release, assembles `Olyvo.app` (`Info.plist`, optional icon, optional bundled rclone, SBOM with crate licences), verifies `rclone >= 1.76.0` before and after embedding, and only signs/notarizes when `OLYVO_CODESIGN_IDENTITY` / `OLYVO_NOTARY_PROFILE` are supplied. Verified locally: bundle at `target/package/Olyvo.app` (arm64, `rclone v1.76.0` self-check, `Info.plist` validated) — unsigned, so double-click launch is a human step and is **not** claimed.
- **Task P1-B — all three `apps/desktop` monoliths split: DONE (no behaviour change).**
  - **PR 1 — `session.rs` (4,807) → `session/{mod,types,pane,commands,reducer,tests}.rs`** (164 / 605 / 540 / 265 / 1417 / 1874).
  - **PR 3 — `views/file_list.rs` (2,438) → `views/file_list/{mod,list_view,grid_view,miller_view,gallery_view,tests}.rs`** (1131 / 382 / 346 / 222 / 313 / 74). The `Render` impl keeps dispatching by `BrowseViewMode`; only the five render entry points gained `pub(super)`.
  - **PR 2 — `views/add_cloud.rs` (3,448) → `views/add_cloud/{mod,quick_oauth,universal,manage,tests}.rs`** (962 / 775 / 995 / 586 / 153). Transient-secret clearing on route exit stays in `mod.rs`; tab render entry points gained `pub(super)`.
  - Every file is now under 1,200 lines except `session/reducer.rs` (1,417, the reducer itself). Desktop tests are unchanged at **320** default / **337** with `keychain-oauth`; workspace stays **845**. Clippy `-D warnings` and fmt are clean.
- **Task P1-A — ADR-0015: ADR-0013 is the only v1 desktop OAuth path: DONE (owner-approved 2026-11-23).** `apps/desktop/Cargo.toml` gained `[features] default = []` + `keychain-oauth = ["dep:olyvo-credentials", "dep:olyvo-oauth"]` with both crates `optional = true`; `apps/desktop/src/account_gateway.rs` is `#[cfg(feature = "keychain-oauth")]` and the shell now talks to the dependency-free `accounts_contract` module (`AccountGateway`, outcomes, typed failures, fixed copy). Without the feature, `production_gateway()` returns `DisabledAccountGateway`, which answers every call with `ConfigurationFailure::FeatureDisabled` → `OnboardingFailure::FeatureDisabled` (no browser, no credential, no account) and points at Quick OAuth. The Workbench v2 shell has no Accounts route, so the default build simply cannot reach the path. `cargo tree -p olyvo-desktop` shows neither crate in the default build. `scripts/check_scaffold.py` fails if the default feature list becomes non-empty, if `keychain-oauth` stops gating exactly the two `dep:` entries, or if either crate stops being optional; macOS CI tests and clippies the desktop with `--features keychain-oauth`. Crates, tests and `apps/oauth-spike` are untouched.
- **Task P2-A — 1M index and UI-path benchmarks: DONE (2026-11-24, release build).** `cargo test --release -p olyvo-catalog --test benchmark_1m -- --ignored --nocapture`: **1,000,000 rows in 16.62 s (60,156 rows/s), database 154.6 MiB, worst query p95 69.4 ms (`会议`), in-flight cancel 329 µs** — every ADR-0010 target met with headroom (≥50k rows/s, ≤250 MB, p95 ≤120 ms, cancel ≤100 ms). Added `apps/desktop/src/ui_path_bench.rs` with two ignored guards: 10k rows rebuild display data in **2.20 ms** (≤ one 60 fps frame) and 250 hits group in **82 µs** (≤5 ms guard). Run them with `cargo test --release -p olyvo-desktop --bin olyvo-desktop -- --ignored --nocapture ui_path`. GPUI paint itself remains unmeasured headlessly.
- **Task P2-B — DnD (U6) spike: explicitly deferred.** It requires a real pointer/screen session (drag 3 selected rows to another pane, folder/blank-area hit testing, Esc cancel, selection retention). No GUI observation is possible here, so the keyboard baseline is untouched and no result is claimed.
- **Acceptance finding A (fixed 2026-11-24) — false `network` error on a provider-locked subtree.** OneDrive's Personal Vault makes `rclone lsjson -R` exit 1 *after* streaming every readable row. That is now `CatalogErrorKind::SourcePartial` → `ScanStatus::Partial` (rows kept, no error token, label "部分完成（部分目录无法读取）"), not an error. Live evidence: `app/onedrive | partial | (null) | 1493`; CLI `已完成 1 · 部分 1 · 错误 0`; ⌘K footer "索引部分完成". Malformed streams still fail as `InvalidResponse`, and zero-row failures keep their typed error.
- **Acceptance finding B (fixed 2026-11-24) — ⌘Q now quits while closing the last window keeps the process alive.** Owner's decision: macOS document-style. Added a `QuitApp` action + `cmd-q` binding + application menu (GPUI has no default menu, so ⌘Q was never a key equivalent), and `Application::on_reopen` re-creates the window when the Dock icon is used with no windows. Verified on screen: close → process alive; reopen → same pid with the OneDrive route restored; ⌘Q → process exits.
- **GUI acceptance 2026-11-24 — checklist items 4 and 5: PASS (one sub-item unmeasured).** Safe writes: rename + conflict block + revert, edit backup `0600`, optimistic-lock refusal after an external change, and a clean write-back all observed on screen. Cross-cloud copy: plan/capabilities/approval/background run/receipt observed, hard-kill → **已中断** banner on relaunch, retry re-opened approval. **Found and fixed:** cancelling from the transfers list aborted the process (re-entrant entity borrow in the view listener) — now deferred; re-verified with no crash and no stray rclone child.
- **Acceptance findings (fixed 2026-11-24):** planning listings now get 75 s (app-owned browse/picker 60 s) with honest retry wording; the capability probe retries once at double budget; prefilled (possibly partial) rows show a "来自本地索引缓存，正在校准…" banner until the live listing wins. The Dock-reopen handler now counts live windows instead of trusting `App::windows()`. On-screen re-verification of these four is pending (the Mac was locked during the pass); all gates are green.
- **GUI acceptance — checklist item 7 (Chinese IME): PASS (owner-observed 2026-11-24).** Filter box, ⌘K search, `F2` rename (accepted 播放控制.cs) and focus switching produced no leftover candidate window, no dropped characters and no ghosting. Human observation, not an automated test. **All seven §5 items now have evidence.**
- **Open:** the sub-1 s cancel-latency measurement, a signed-build Keychain roundtrip, the three acceptance findings above (cold Drive listing timeout, capability-probe inconsistency, transient partial listing), and P2-B (DnD spike, needs a real pointer session).

## Current state (2026-11-21, `feat/arc-canvas-refactor` Workbench v2 Waves 1–4 + ADR-0014)

- **Workbench v2 (2026-11-21, branch `feat/arc-canvas-refactor`, Waves 1–4 implemented under ADR-0014 Option A):**
  - **Wave 1 (Multi-tab, Browse speedup, Copy/Paste, Unified Timeline, Friendly Labels, 3-step Add Cloud):** integrated `36px` macOS TabBar (`MAX_TABS = 8`, `⌘T`/`⌘W`, persisted tabs, `owner: TabId` isolation); `--no-mimetype` directory listing + LRU+SWR `DirListingCache` (`128`/`300s`) + `Catalog::read_directory_snapshot` prefill; `CopyClipboard` (`⌘C`/`⌘V`, context menu, paste bar → `CopySheet`); merged chronological `transfers.jsonl` + session timeline deduplicated by `run_id`; `0600` `remotes_meta.json` inline `改名`; 3-step `快捷连接 OAuth` wizard with collapsible disclosures.
  - **Wave 2 (Multi-view Browse & Lazy Thumbnails):** persisted `BrowseViewMode::{List, CompactGrid, LargeGrid, MillerColumns, Gallery}` switcher (`hdr-view-mode-switcher`), `ThumbnailStore` (`96` items, `20 MiB` cap, max `3` concurrent, `0700` dir/`0600` files cleaned on drop) for visible items only.
  - **Wave 3 (In-app Preview, Quick Look & Inspector 2.0):** `RcloneClient::read_head_bytes` (`cat --offset 0 --count N`), zero-dependency bounded `media_meta.rs` (JPEG EXIF, PNG/GIF/WebP/BMP dimensions, ID3v2/MP4 metadata), `PreviewSheet` (`Image`, streaming `512 KiB` `TextCode`, macOS `qlmanage -p` / default app), and Inspector 2.0 media metadata card.
  - **Wave 4 (ADR-0014 `SafeRename`, `SafeEditWriteBack` & Optional Google Drive Scopes):** `rclone-adapter` `Features.{Move, DirMove}`, same-remote `moveto --no-traverse`, and `copyto --stats=0`; `safe_write.rs` collision/non-atomic-folder/optimistic-lock guards + `0700`/`0600` `.olyvo-edit-backup` + `transfers.jsonl` audit events; `RenameSheet` (`F2`/context menu/Inspector), `PreviewSheet` `EditorState` editing + conflict Save As, and opt-in `GoogleDriveScope::{ReadOnly, DriveFile, FullDrive}` in Quick OAuth.
  - **Verification & honest GUI status:** `python3 scripts/check_scaffold.py` PASS; `cargo fmt --all -- --check` PASS; `cargo clippy --workspace --all-targets -- -D warnings` PASS; `cargo test --workspace` **847 passed, 0 failed, 1 ignored** (`benchmark_1m`). Real macOS GUI launch (`screencapture`) verified window startup; multi-view switching, `RenameSheet`, `PreviewSheet` editing, live thumbnails, and live OAuth/cloud mutations remain unverified interactively on live cloud accounts.

## Current state (2026-11-20, `feat/arc-canvas-refactor` Pages & Home Overview)

- **Arc Floating Canvas refactor (2026-11-20, branch `feat/arc-canvas-refactor`, Wave 0–4 + Pages & Home Tasks 1–7):**
  - **Wave 0 (`0e2c643`):** upgraded `gpui-kit` to `=0.10.0` (`gpui-pre 0.3.12`, default backend) and refreshed `rusqlite = "=0.43.0"`, `sha2 = "=0.11.1"`, `base64 = "=0.23.1"`, `rand = "0.10"`.
  - **Wave 1 (`c0af43e`, `5feb763`, `0cb2074`, `900c5a3`):** added `theme/{palette.rs, root_plugin.rs}` (`OlyvoRootPlugin`, WCAG AA `Palette`, `apply_theme_tuning`), `motion.rs`, `async_signal.rs` (zero-idle notifiers wired into `TransferService`, `DownloadService`, `CatalogService`), `app_owned_meta.rs` (`0600` non-secret `remotes_meta.json`), `0600` private writes for `settings.txt`/`window.txt` (`ThemePreference`, `RowDensity`), and single-window `SessionStore` refactoring.
  - **Wave 2–3 (`158db49`, `8218ca3`, `ce4e71b`, `3f0f1ad`):** replaced the legacy desktop monolith with `shell::OlyvoApp`, `views/*`, and modal sheets (`CopySheet`, `ReceiptSheet`, `DownloadSheet`, `HelpSheet`).
  - **Pages & Home Overview (Tasks 1–7 on `feat/arc-canvas-refactor`):**
    - `crates/rclone-adapter` (`bb861d0`): read-only `rclone about` probe (`StorageAboutOutcome`, `BackendCapabilities::about` parsed from `Features.About`, cleared-env `ManagedRclone::probe_storage_about`, `--config=<app_owned>` support).
    - `apps/desktop` (`22b4c99`..Task 7 + ADR-0013): added `HomeView` (`WorkspaceView::Home`, default landing page) with GPUI Kit `BarChart` & multi-dimension `PieChart`, KPI summary row, and per-space quick actions backed by bounded `SessionStore` quota/reachability probes (`ManagedOAuth` kept inactive to avoid `-34018`); converted `AddCloud` and `Settings` from modal `ActiveSheet` dialogs into full workspace pages (`views/add_cloud.rs` clearing transient secrets on exit; `views/settings_page.rs` 4-category GPUI Kit `Settings` in `zh-CN`); and implemented **ADR-0013 Cross-Platform App-Owned Quick OAuth** (`authorize_oauth` + `write_oauth_remote` in `rclone-adapter`, `ConfigSink::authorize_and_probe_oauth` + `ConfigPageState::quick_oauth` + `QuickOAuth` UI/reauth in `desktop`, writing isolated `0600` `rclone.conf` across macOS/Windows without Keychain `-34018` or user config access).
  - **Verification & honest GUI status:** `python3 scripts/check_scaffold.py` PASS; `cargo fmt --all -- --check` PASS; `cargo clippy --workspace --all-targets -- -D warnings` PASS; `cargo test --workspace` **823 passed, 0 failed, 1 ignored** (`olyvo-desktop`: **308 passed**, `olyvo-rclone`: **125 unit + 1 live schema**). Interactive browser login against live Google/OneDrive/Dropbox providers has not been exercised in headless tests (covered via `rclone` shim, cancel/reap, conflict check, `0600` backup/rollback, and secret-redaction tests).

## Current state (2026-11-17, main `82482d6`)

- **UI polish pass (2026-11-19, branch `feat/ui-polish`, no Task ID — owner-requested):** shared visual tokens in `apps/desktop/src/design.rs`, centered/bounded Home/Search field, de-duplicated title-bar brand and page headings, tabular figures in Browse/inspector numeric cells, one shared empty-state primitive, teal brand primary buttons in both themes with a lifted layered dark background, and content-height cards. Design-contract conformance only; no IA/dependency/security change. Workspace tests green (desktop **258**, +2 token tests); **GUI observed on a real macOS GUI**: dark Home and light Settings captured via the KimiCU CodeAct service (the shell lacks Screen Recording permission); Browse tables, dock receipts, IME remain unobserved (see DESIGN.md "Screenshot QA").

- **Works (implemented; GUI not fully observed):** native GPUI single-window shell (`OlyvoApp`/`SessionStore`); sidebar routes Home/Search/Accounts/Recent/Transfers/Settings/Browse, 44 px toolbar and status bar; Home/Search with an opt-in filename index; rclone detection; Browse on the Kit `DataTable`/`TableState` with history, filter, sort, multi-select (click/Cmd/Shift), keyboard navigation including Shift+arrow/Home/End/PageUp/PageDown, Cmd-A, a two-pane advanced toggle and an optional inspector; window size/route persistence; app-owned `TransferService` with per-file manifest/execute/verify/retry, per-item progress, cancellation and the durable journal; the copy dialog is the approval surface only and a running task survives its close; a service-backed transfer dock shows live task rows with a capability-derived per-file receipt (fixed verification vocabulary, partial artifacts and a unified failure panel; retry only after a new approval); planned empty directories are created through the W4D `rclone mkdir` wiring; interruption recovery and retry-after-confirmation; read-only CLI including `catalog status`; a background `CatalogService` (C3/U3/M26) that owns the catalog + rclone listing source, global/per-account opt-in, scan progress/cancel/clear, and debounced search with results grouped by account; search result actions re-list the parent folder and copy through the existing W3 approval dialog. **728 tests pass** on main `82482d6` with `cargo test --workspace` (catalog 73, catalog-rclone 36, cli 43, credentials 37, desktop 230, domain 59, journal 36, oauth 68, oauth-spike 13, rclone 109, transfer 24; 1 ignored 1M benchmark). C5/M29's read-only `recent_files` query is now consumed by Home/Recent (M32) as a separate index snapshot alongside local journal copy records. **On 2026-11-17 the Accounts route was observed on a real macOS GUI:** the universal Add Cloud entry opens a full backend list from the installed rclone (71 backends on this machine, including `local`, `alias`, `webdav`, `ftp`, `sftp` and `s3`); searching `webdav` filters to one item; the WebDAV schema form renders `url`/`user`/`pass`, remote-name validation and required/advanced fields; the confirmation shows masked sensitive fields, the app-owned target path and the exposure warnings. A full entry with real credentials → write → Browse flow was **not** observed; it needs a human test with real credentials. The older dock/onboarding/Recent observations remain limited to the collapsed dock's presence: expand/cancel/retry/receipt interactions, GUI close/progress, the new onboarding route and the Recent index list were not observed on screen. Cmd/Shift-click, Shift+arrow, Cmd+A, sort-with-selection, double-click, filter, the copy dialog, the two-pane toggle, the inspector, the Home/Search/index surfaces and Cmd-K are covered by unit tests or code inspection only, not by on-screen observation. No real account, provider hash probing, OAuth/Keychain roundtrip or 1M benchmark was run.
- **Desktop wiring (2026-11-17):** the desktop calls `olyvo-transfer` and the journal through `TransferService`, the adapter's non-destructive `mkdir` for planned empty directories, and `olyvo-catalog`/`olyvo-catalog-rclone` through `CatalogService`. M44/M45/M46 added the universal config path: the adapter reads the full `rclone config providers` schema read-only, the desktop renders every installed backend plus search/grouping/schema forms, and the app-owned sink writes only `~/Library/Application Support/Olyvo/rclone.conf` after confirmation; app-owned navigation and probes pass `--config=<app-owned path>` and never consult the user's config. The S7 changes bring adapter tests to 109 (18 added: 11 in S7a, 7 in S7c; 108 unit + 1 live-schema check) and 78 desktop tests (152 → 230). The desktop still does **not** call `olyvo-credentials` or `olyvo-oauth` in a real OAuth flow, and that flow is BLOCKED (`-34018`). The CLI has no OAuth or search command, but it does have read-only `catalog status` (C4/M24). `olyvo-domain` carries the capability-aware receipt/error-template model (R1A/M22, in-memory only, never journaled); U5/M28 builds the dock receipt/failure panel from that model without persisting receipts. `olyvo-credentials` (Keychain store), `olyvo-oauth` (protocol crate) and the adapter's managed-account env builder remain unwired to real onboarding; W4E/M33 added an adapter capability probe, but M35 must consume it before receipt labels claim probed evidence. `apps/oauth-spike` is a non-shipping proof of concept.
- **P0 status in the app:** W3 merged the per-file engine, application-owned task and per-item progress into the desktop, so P0-1 (folder completion/retry), P0-3 (task ownership) and P0-4 (progress) are addressed in code and covered by service/engine tests. The GUI close/cancel/retry/progress flows were **not observed on screen**, so they are not marked closed: on-screen acceptance is still outstanding. Remote names with spaces/`+`/`@` (P0-2) are fixed in the adapter. C3/U3 do not change these screen-evidence statuses.
- **No build mission is in progress. Next wave:** M35 capability consumption, R2 download/open, U6 DnD/IME and R3 packaging/signing (R4 release QA follows). **Still missing:** real OAuth/Keychain onboarding (O5 is a labelled mock; `-34018` remains blocked), desktop consumption of W4E's backend probe (receipt levels still follow declared capabilities), download/open, packaging/signing, DnD and Chinese IME QA. O5/M31 (`6aa23cc`), W4E/M33 (`ebb456f`), U3-recent/M32 (`df031aa`), U5/M28, W3/M21, W4D/M27, W5A/M11, C3/U3/M26 and C5/M29 are merged, as are the S7a/M44 (`d036278`), S7b/M45 (`28ce8cc`) and S7c/M46 (`82482d6`) config missions on main `82482d6`. Distribution/Keychain on real hardware, GUI observation beyond the Add Cloud page, real accounts, full credential write/Browse roundtrip, provider hash probing and the 1M benchmark remain unverified.
- **Quality gaps:** the Ubuntu CI job omits transfer/catalog/catalog-rclone/credentials/oauth/oauth-spike (the macOS job runs the full workspace); catalog uses crate-local `0700`/`0600` helpers; `settings.txt` and `window.txt` still follow the umask; the real-hardware Keychain probe is **BLOCKED (`-34018`)**; managed copy only targets managed remotes (imported destinations are a gap); `CloudPath` rejects imported remote names containing spaces/`+`/`@`/non-ASCII, so search/catalog actions on such accounts fail with an actionable message (managed `olyvo_*` names work); one `Catalog` handle is shared by scan and search, so a search issued during a scan waits for the scan thread (the UI says so and offers cancel); Cmd-K is wired and unit-tested but not GUI-observed; the 1M benchmark was not re-run and the p95 UI-path evidence is still missing.

### Waves and in-flight missions (2026-11-17)

| Wave | Mission | Status | Evidence on main |
| --- | --- | --- | --- |
| W1A — adapter hardening | M8 | **merged** | Adapter argv/timeouts/streaming/name parsing; `olyvo-rclone` had 69 tests at O4 merge (71 after W4C; 81 after W4D), including O4. Remote names parse independently of `CloudPath` (spaces/`+`/`@`/Unicode), malformed rows counted, 64 KiB stream lines, truncated-stream rejection; copy argv unchanged. |
| W1B — journal + CI | M9 | **merged** | `olyvo-journal` 36 tests after W2B: format header, legacy read, 1 MiB rotation with 2 retained segments and checkpoint carry-over, exclusive `.lock` flock, `0700`/`0600`, parent fsync. |
| W1C — CLI diagnostics | M14 | **merged** | `olyvo-cli` 38 tests at W1C merge (43 after C4): exit codes, Chinese actionable messages, no config/stderr/token output, version/name warnings, `plan-copy` reuses `CopyPreview`. |
| W2 + W2B — transfer engine + per-item journal | M10, M15 | **merged** (`a4433d9` for W2B) | `olyvo-transfer` 22 tests: per-file manifest, explicit approve, `started` before the first write, per-item `item_finished` checkpoints, per-file verification/retry, empty dirs, cancellation, capability-aware hash. `domain` 44 at W2B merge (59 after R1A) / `journal` 36 tests cover checkpoint fold, duplicate vs ignored semantics and the 20k-checkpoint regression; format v1 is unchanged. |
| W4 + W4B — catalog + adapter bridge | M12, M19 | **merged** (`718c834` for W4B) | `olyvo-catalog` 54 tests at W4B merge (65 after C4) + 1 ignored 1M benchmark; `olyvo-catalog-rclone` 36 tests (8 unit + 19 shell-shim source + 9 catalog integration) implements `ListingSource` over the adapter stream. Adapter `--no-mimetype`/`--files-only` are implemented by W4C/M23 (merged `edbd31d`) and used by the catalog scan; catalog can only address managed `olyvo_` names (imported names with spaces/`+`/`@` fail `CloudPath`). |
| W6 — OAuth signing/Keychain spike | M13 | **merged** `82ca2b2` | `crates/credentials` + `apps/oauth-spike`. Real machine: **signing BLOCKED**, **Keychain BLOCKED `-34018`**, rclone env probe PASS. 13 spike tests. |
| O2 — OAuth protocol crate | M17 | **merged** `76a6b83` | `crates/oauth` 68 tests: provider configs, PKCE S256/state/loopback/CSP, exchange/refresh/revoke, Microsoft rotation and Google/Dropbox retention, offline mock HTTP; own redacting `SecretString`; no credentials/GPUI/rclone dependency. No real accounts. |
| O3 — credentials productionization | M18 | **merged** `bcc4a75` | `olyvo-credentials` 37 tests: `probe_write` gate, attributes-only `list`, closed schema 1, no file/env fallback. Live Keychain roundtrip still BLOCKED. |
| O4 — managed-account env builder | M20 | **merged** `268d003` | Adapter 69 tests at O4 merge (24 new; 71 after W4C; 81 after W4D): `ManagedEnvBuilder` cleared env + exactly `PATH`/`HOME`/`TMPDIR` + generated `RCLONE_CONFIG_OLYVO_*`; token JSON only `access_token`/`token_type`/`expiry`; `--config=`; absolute rclone; typed expiry; no refresh token or MS/Dropbox client secret. **Gap:** managed copy only targets managed remotes in the session; an imported rclone destination is rejected. |
| W5A — shell/session store/browse | M11 | **merged** `4305210` | `apps/desktop/src/session.rs` (18 tests) + `store.rs`: `SessionStore`/`SessionState`/`Command`/`Effect`/`Event`, routes, pane layout, per-pane path/history/selection/filter/sort, request IDs, interrupted-banner state, copy-selection adapter. `browse.rs` (6 tests): Kit `DataTable`/`TableState`, three sortable columns, filter, multi-select, keyboard extension, two-pane toggle. `EchoTracker` records the one selection event a programmatic `TableState` write will emit and ignores exactly that echo, so Cmd/Shift-click, Shift+arrow, Cmd-A and sort-with-selection survive. `app.rs`: single-window shell, sidebar/toolbar/routes, inspector, dock placeholder; `observe_window_bounds` remembers bounds for `on_app_quit` (Cmd-Q runs after the window is gone) and `window.txt` restores size/route (min 960×600, default 1180×760). Desktop 42 tests. **GUI unverified** (see the list above). |
| W3 — desktop task ownership/progress | M21 | **merged** `08fb224` | `TransferService` (`apps/desktop/src/transfer_service.rs`) owns approved runs on their own thread with the per-file `olyvo-transfer` engine and journal; per-item progress, honest unknown sizes, cancel-only-after-reap; the dialog is approval-only and a running task survives its close (`a_running_task_finishes_after_its_approval_surface_is_dropped`); the dock shows live task rows. Transfer 24 tests; desktop 52 at the W3 merge (103 after M26). **GUI close/cancel/retry/progress not observed.** |
| R1A — verification receipt model | M22 | **merged** `625801b` | `crates/domain` receipt/error-template model (15 new tests; domain 59 total): fixed receipt vocabulary (`copied — unverified`, `verified — size`, `verified — SHA-256`, `skipped — same name`, `failed — reason`), typed failure causes and next steps, partial artifacts and run-level error template. In-memory only, never journaled, no serde on receipts; MD5 counts only as size verification; `Pending` has no outcome; `Completed` cannot mask failed/unstarted items. No UI wiring. |
| W4C — streaming options flags | M23 | **merged** `edbd31d` | Adapter `StreamingOptions { files_only, no_mimetype }` (default `false`, so the plain argv is unchanged); catalog-rclone scans pass both flags. Adapter 71 tests at W4C merge (2 new; 81 after W4D), catalog-rclone 36 tests; cancellation/64 KiB/kill+reap behavior unchanged. |
| W4D — adapter mkdir | M27 | **merged** `a0cb02c`; wired by U5/M28 | Adapter `create_directory`/`create_directory_bounded` runs `rclone mkdir <remote:path>` (unmanaged) and the managed env-only variant with `--config=`, non-destructive/idempotent with typed timeout/cancel/exit handling. 10 new adapter tests (81 total). U5/M28 now calls it from the desktop `RcloneBackend` for planned empty directories; the managed path still requires a managed remote. |
| C4 — CLI catalog status | M24 | **merged** `f836f60` | Read-only `olyvo-cli catalog status` over `olyvo_catalog::read_status`: database size/existence, indexing flag, account counts by scan state, entry/dir counts, last scan times, stale/partial accounts. Never creates/migrates the DB, never writes, never invokes rclone/network, and prints no filename/path/query. 10 catalog status tests; CLI 43 tests total. |
| C3 + U3 — desktop search and Home | M26 | **merged** `0f6ce6b` | `CatalogService` (`apps/desktop/src/catalog_service.rs`) owns the `Catalog` + `RcloneListingSource` on one worker thread: global + per-account opt-in, sequential scans of enabled accounts with 250 ms progress and a shared `CancelToken`, cancel/clear, and search over the existing index. Home/Search render the search field, privacy CTA, per-account index cards with status/scan-error detail, scan/cancel/disable/clear controls, grouped results (50 per account) with loading/empty/error/stale/partial/truncated states, and a 150 ms debounce; result actions re-list the parent folder and build the copy request from the live entry before the existing W3 approval dialog. Cmd-K focuses search. Desktop 103 tests. **Limits:** search queues behind a running scan; Recent lists only local journal copy records until U3 consumes C5's merged `recent_files`; `CloudPath`-incompatible remote names cannot be opened/copied from search; GUI, 1M p95 and screenshot QA were not observed. |
| C5 — catalog recent query | M29 | **merged** `3d24134` | `Catalog::recent_files` (source `65a270f`): read-only query over existing index rows on the `query_only` connection, ordered by `COALESCE(modified_at, indexed_at) DESC` with account/path tie-breaks, `MAX_RECENT_FILES = 200`, `truncated`/`partial`/`stale` flags, redacted `Debug`; never creates rows, scans or contacts a provider. 7 integration + 1 unit test (catalog 73). M32 wired it into Home/Recent as an index snapshot shown separately from local journal copy records. |
| S7a — typed backend catalog | M44 | **merged** `d036278` | `crates/rclone-adapter/src/backend_catalog.rs` reads `rclone config providers` through `["--config=", "config", "providers"]`, parses typed `BackendSpec`/`BackendOption` metadata (`Required`/`IsPassword`/`Sensitive`/`Advanced`), drops sensitive defaults/examples, bounds and validates fields, and returns typed errors without raw stderr. M44 added 11 adapter tests in `backend_catalog.rs` plus `tests/live_schema_check.rs` (91 → 102; the live check is skipped only when rclone is unavailable); M46 added 7 in `src/app_owned.rs` (102 → 109). No config write. |
| S7b — universal Add Cloud UI | M45 | **merged** `28ce8cc` | `apps/desktop/src/add_cloud.rs` + `backend_config_model.rs` render the full backend list from S7a with search by name/description/prefix/alias, common templates, grouped/all views, schema-driven required/advanced fields, remote-name validation, masked sensitive values (set/unset only), generation-aware state guards, and a pre-write confirmation with explicit plaintext/argv/clipboard exposure warnings. A full command with secrets is shown/copied only on explicit user action after the warning; the form itself writes nothing. Desktop 152 → 208 tests at this merge. **GUI observed 2026-11-17:** universal entry, 71 backends, `webdav` search filtering to one item, WebDAV form and safety notices; real-credential write and Browse were not observed. |
| S7c — app-owned config sink | M46 | **merged** `82482d6` | `crates/rclone-adapter/src/app_owned.rs` + `apps/desktop/src/app_owned_config.rs` implement the approved app-owned path only: explicit `--config=<app-owned file>`, `0600` file and directory checks, immutable generation snapshots `rclone.conf.olyvo-backup.<n>` (`0600`, never truncated), automatic restore of the exact snapshot on a failed write/probe, honest `RollbackState`, user-confirmed rollback, conflict checks, typed actionable errors, and a live probe before an account is shown connected. Config-aware Browse uses that file; no user config or `RCLONE_CONFIG` path is read. Tests cover sentinel secret redaction, no user-config access, argv/path pinning, backup immutability and rollback. Desktop 208 → **230** tests. **Not visually verified:** real credential write → Browse. |

## ADR-0012 — app-owned rclone config (approved and implemented 2026-11-17)

The owner chose route A and explicitly accepted its risks: secrets in rclone argv/same-user `ps`, a persisted plaintext app-owned `rclone.conf` and retained `0600` backup snapshots; chose an app-owned config (`~/Library/Application Support/Olyvo/rclone.conf`, `0600`, never the user’s `~/.config/rclone/rclone.conf`); and explicitly allowed displaying/copying the full command including secrets. ADR-0012 records the hardening and the residual-risk/user-responsibility statement. S7a/M44, S7b/M45 and S7c/M46 are merged on main `82482d6`; this is an implemented capability with the limits below, not a design-only approval.

- Existing managed path is unchanged: cleared env + `RCLONE_CONFIG_OLYVO_*`, short-lived access token, `--config=` memory-only config. The app-owned file is never an OAuth-managed account; a live probe is still required before “connected”.
- Before any config write the confirmation names the target file, remote and backend; non-sensitive values are visible, `Sensitive=true`/`IsPassword=true` fields are shown only as “set”, and the UI states the plaintext/argv/`ps` and backup exposure. `0600` directory/file and immutable `0600` generation backups precede the write; a failed backup aborts, and a failed write/probe restores that exact snapshot. Never touch the user’s config or its backup.
- Still forbidden: RC, `sync`/`delete`/`purge`/`move`/overwrite, automatic rclone install/upgrade, provider registration/signing, new OAuth scopes/client IDs, `rclone authorize`, telemetry, and secrets in logs/Debug/journal/settings/catalog/export. S7d generic OAuth/provider setup remains unapproved and unstarted.

### S7 build missions (merged 2026-11-17; S7d still unapproved)

| Mission | Scope | Deliverable / acceptance | Depends | Status |
| --- | --- | --- | --- | --- |
| **S7a** — typed backend schema | `crates/rclone-adapter` only | Read-only `rclone config providers` parser into typed metadata + sensitivity flags; bounded timeout, typed errors, no config writes, no new dependency; tests for required/password/sensitive flags. | none | **merged `d036278` (M44)** |
| **S7b** — generic add-cloud form | `apps/desktop` | Search/grouping/details, common templates, advanced fields, pre-write confirmation with “set/unset” masking and exposure warning; consumes S7a; no config writer; on-screen evidence required. | S7a | **merged `28ce8cc` (M45)**; GUI evidence recorded above |
| **S7c** — app-owned config sink | adapter/service boundary | Only the approved app-owned path, `0600`/`0700`, explicit confirmation, `0600` backup/rollback, non-OAuth backends first; sentinel/permission/argv tests prove no secret in logs/Debug/journal/export and no user-config access. | S7a, S7b | **merged `82482d6` (M46)**; real-credential write → Browse not GUI-verified |
| **S7d** — generic OAuth/provider setup | auth/signing | Provider registration, new client IDs/scopes, signing/provisioning; never reuse `rclone authorize`. | separate human approvals | **Not approved — do not start** |

## P0 — close before building new surfaces

### P0-1 — Folder copy “completed/retry” is not trustworthy

Evidence: exact-name folder conflicts are treated as one item (`crates/domain/src/lib.rs`, `CopyPreview`), a retry passes the existing folder as one conflicting item (`apps/desktop/src/transfers.rs`), `copy_plan.rs` skips it before the adapter and verifies only top-level existence, then reports `Completed` with “skipped 1”. A partially copied folder can be reported as done.

Acceptance: folders expand to a per-file manifest; verification is per file (presence/kind/size, hash when supported); a retry retries only unconfirmed files and never skips the whole folder; the summary distinguishes partial/failed/skipped; regression test with a half-copied folder and a destination that already contains some files; no silent overwrite.

**Update 2026-11-16 (W3 merged `08fb224`): addressed in code.** The desktop service path expands folders to a per-file manifest, verifies each file and retries only unconfirmed files; `TransferService` has a half-copied-folder retry test and the dialog shows the per-file plan. The GUI folder-copy/retry flow was **not observed on screen**, so P0-1 is not marked closed; on-screen acceptance remains outstanding.

### P0-2 — Legal rclone remote names break the whole app

Evidence: `parse_remotes` validates each name through `CloudPath`, which only allows ASCII alphanumerics and `_-.`; rclone allows spaces, `+`, `@`. A single such name makes `listremotes` fail as `InvalidResponse`, and the desktop shows `RcloneBroken` with reinstall/re-authorize advice.

Acceptance: remote-name parsing is independent of path validation; a legal name with space/`+`/`@` (and a documented Unicode policy) lists correctly; malformed rows are counted/skipped rather than failing the list; regression tests; the error page no longer misdiagnoses this case.

**Update 2026-11-16 — fixed in the adapter (W1A):** remote-name parsing is independent of `CloudPath`; names with spaces, `+`, `@` and Unicode list correctly; malformed rows are counted and skipped; `olyvo-cli doctor` warns about names older builds could not read. Regression tests cover the three characters and Unicode. The desktop inherits the fix through `olyvo-rclone`.

### P0-3 — Closing the copy dialog can detach a running task

Evidence: `CopyPlanState` is owned by the dialog; gpui-component’s Dialog defaults allow Esc, overlay click and the title-bar close button; the footer does not cover those paths. The task can continue while its result/journal/target refresh is lost.

Acceptance: the transfer task is owned by an application-level service, not a view; navigating away or closing/collapsing the dialog/dock does not cancel or detach it; if a close path exists during a run, it is either disabled or explicitly asks “keep running in the background”; tests prove the task finishes and journals after the dialog is dropped.

**Update 2026-11-16 (W3 merged `08fb224`): addressed in code.** `TransferService` owns the run outside any view; `CopyPlanState` is approval-only and owns no task; `a_running_task_finishes_after_its_approval_surface_is_dropped` proves the task finishes and journals after the dialog is dropped. The GUI close/cancel/retry flow was **not observed on screen**, so P0-3 is not marked closed; on-screen acceptance remains outstanding.

### P0-4 — Progress is nominal and the copy blocks the window

Evidence: `run_copy` returns once after the whole run; `apply_copy_results` updates once; a folder is `0/1`; the adapter uses `--stats=0` and discards output; the dialog overlays the window.

Acceptance: progress updates at ≥1 Hz during a run; per-item `N/M` always; bytes/total when known; speed/ETA only from a trustworthy source, otherwise explicitly indeterminate; no fake 100% before verification; cancellation confirms only after the child is killed and reaped; browsing remains usable during a copy. The minimum is a close-to-background path (P0-3) or a non-modal progress surface; the full dock is U5. Phase 1 may keep the existing dialog as the approval surface only if it can be dismissed without detaching the task.

**Update 2026-11-16 (W3 merged `08fb224`): addressed in code.** `TransferService` derives per-item progress from engine callbacks, reports elapsed time at ≥1 Hz, shows bytes only when every planned size is known, and reports `Cancelled` only after kill+reap; the dock and Transfers route render live task snapshots. GUI progress during a real copy was **not observed on screen**, so P0-4 is not marked closed; on-screen acceptance remains outstanding.

## Cross-cutting gaps

### G-CI — CI does not run the safety tests

Status 2026-11-16: **closed for the workspace on macOS.** `.github/workflows/ci.yml` has two jobs: `headless` (Ubuntu: scaffold, fmt, `cargo test -p olyvo-domain -p olyvo-journal -p olyvo-rclone -p olyvo-cli`, clippy for those crates) and `mac-workspace` (macOS: `cargo test --workspace` and `cargo clippy --workspace --all-targets -- -D warnings`). The journal, desktop, adapter (including managed env tests), credentials and OAuth tests run in the macOS job; a journal-order or rotation failure fails the build.

Remaining gap: the Ubuntu job does not run `olyvo-transfer`, `olyvo-catalog`, `olyvo-catalog-rclone`, `olyvo-credentials`, `olyvo-oauth` or the `olyvo-oauth-spike` binary, although most of that code is platform-neutral; they run only on the macOS job. The credentials live-Keychain test tolerates a blocked environment and needs no account; a real roundtrip remains BLOCKED (`-34018`). No real accounts or network OAuth.

### G-DATA — Data directory permissions follow the umask

Status 2026-11-20: **closed across journal, catalog, app-owned metadata, and desktop preferences.** Journal (`0700`/`0600`), catalog (`0600`), and `app_owned_meta.rs` (`remotes_meta.json`, `0600` in `0700`) enforce private permissions, and Wave 1 (`c0af43e`) updated `apps/desktop/src/settings.rs` so `settings.txt` and `window.txt` are also written with `0600` private permissions inside a `0700` data directory. `crates/credentials` uses the data-protection Keychain only.

Deviation (non-blocking): `crates/catalog` (`crates/catalog/src/db.rs`) and `apps/desktop/src/{settings.rs, app_owned_meta.rs}` carry local private-mode helpers with unit tests rather than sharing one crate dependency; all enforce `0700`/`0600`.

### G-KIT — GPUI Kit 0.9.1 security upgrade (secondary)

The repo pins `=0.9.0`; 0.9.1 (2026-11-09) upgrades `rustls-webpki`/`webpki-root-certs` for CVE-2026-111943 (severity unconfirmed). This is a separate, human-approved dependency task; do not fold it into a feature PR and do not silently change the pin.

## Phase 1 — Foundation

### F1 — Transfer engine (`olyvo-transfer`)

Goal: move plan/approve/execute/verify/retry/journal coordination out of the UI into a UI-free crate.

Scope: new `crates/transfer`; domain gains a per-file manifest/item model and verification level; journal gains additive per-item completion events (or checkpoints); engine API used by desktop and CLI; a fake backend for tests. No GPUI, no rclone concrete client inside the engine (inject the `RemoteBackend` trait).

Acceptance: plan expands folders; approval is explicit; `started` is persisted before the first write; execute emits per-item events and reaps a cancelled child; verify is per file; retry re-lists the destination and retries only unconfirmed files; no auto-resume; tests cover half-copied folders, conflict, cancellation, journal failure, corrupt journal and a backend error; no overwrite/delete/move/sync argv.

Status 2026-11-16: **merged as `crates/transfer` (W2/M10 + W2B/M15, `a4433d9`), engine acceptance complete.** Delivered: manifest/folder expansion, `TransferPlan::approve`, `started` before the first write, additive per-item `item_finished` checkpoints (path/status/verification/time only), per-file verification, `retry_plan`, empty directories, cancellation, fake backend, 22 tests. `domain` folds checkpoints with a linear index (20k regression), counts consistent repeats as `duplicate_events` rather than untrusted `ignored_events`, and only `Finished` completes a run; a checkpoint append failure is reported in `checkpoint_failures`/`journal_error` and never fabricates completion. Not delivered: desktop/CLI wiring (W3). Format version stays 1; old builds drop `item_finished` as unknown.

### F2 — Adapter hardening

Scope: separate remote-name parsing (P0-2); timeouts and cancellation for probe/list; a streaming recursive listing API (line-by-line `lsjson -R`, cancellation per row, 64 KB line cap); typed errors (no raw stderr); absolute-path/version helper; keep copy-only argv and null stdio.

Acceptance: tests for space/`+`/`@` remote names, malformed rows, timeout, cancel mid-stream, huge line, invalid JSON, exit codes; existing 14 adapter tests still pass; no shell, no RC, no config write; `check_scaffold.py` still passes.

Status 2026-11-16: **merged (W1A/M8), extended by O4/M20, W4C/M23, W4D/M27 and W4E/M33.** `olyvo-rclone` has 91 tests (81 at W4D; 91 after W4E), including legal/Unicode remote names, malformed-row counting, bounded timeouts, mid-stream cancellation, 64 KiB line handling, truncated-stream rejection, argv assertions, the managed-account env builder (cleared env + allowlist, short-lived access token, no refresh token, `--config=`), `StreamingOptions { files_only, no_mimetype }` (default false keeps the plain argv) and the non-destructive `create_directory`/`rclone mkdir` API (unmanaged and managed). Copy remains `copy`/`copyto` with `--ignore-existing`; no shell, RC or config write.

### F3 — CI workspace tests

Scope: `.github/workflows/ci.yml` (and caching if needed). Acceptance as G-CI. No product code.

Status 2026-11-16: **merged (W1B/M9).** Job names are `headless` and `mac-workspace`; see G-CI for the remaining Ubuntu-job gap.

### F4 — Data-directory permissions

Scope: shared `ensure_data_dir()` (journal/settings; catalog reuses it), `0700`/`0600`, chmod existing; tests under a temporary `HOME`. Acceptance as G-DATA.

Status 2026-11-20: **closed.** Journal, catalog, `remotes_meta.json`, `settings.txt`, and `window.txt` all enforce `0700`/`0600` private permissions with unit tests; see G-DATA.

### F5 — Journal hardening

Scope: size rotation/retention, single-writer lock, format version, parent-directory fsync after create, append atomicity, corrupt-line policy, concurrency test. Acceptance: a torn append never corrupts the readable prefix; rotation keeps the latest complete runs; two processes do not interleave partial lines; old journals still fold.

Status 2026-11-16: **merged (W1B/M9).** Format header `{"olyvo_journal":1}` with legacy journals still folded; 1 MiB rotation keeping two segments; runs without `Finished` are carried into the new current file before rotation; append takes an exclusive `flock` on a sibling `.lock`; parent directory is fsynced after create/rotate; a torn tail line is skipped and terminated by the next append. 30 journal tests at W1B merge (36 after W2B).

### F6 — Desktop task ownership and progress wiring

Scope: minimal changes to `apps/desktop` to use the F1 service; remove task ownership from the dialog; close paths disabled or “keep running”; subscribe to progress events; refresh the destination from the service result. No full shell rewrite.

Acceptance: dropping the dialog does not lose the run; closing it leaves browsing usable; progress updates; closing the app still leaves a recoverable journal; tests for the reducer/service boundary; on-screen check of close/cancel/retry.

Status 2026-11-16: **merged `08fb224` (W3/M21).** `TransferService` owns the task, the per-file engine and journal are wired into the app, per-item progress and live dock snapshots are implemented, and the approval dialog cannot detach a run. P0-1/P0-3/P0-4 are addressed in code; their GUI close/cancel/retry/progress acceptance is still unobserved, so they are not marked closed on screen evidence.

## Phase 2 — Catalog and search (backend)

### C1 — Catalog crate, schema, grams, query

Scope: `crates/catalog` with `rusqlite` bundled; migrations `002`; `accounts`/`dirs`/`entries`/`entries_fts`; `application_id`/`user_version`; NFKC + lowercase + bigram generation; query builder/escaping; bm25 candidate + tier ranking; fixtures (200-name golden set, 10k/100k/1M generator with fixed seed).

Acceptance: golden recall equals `LIKE`; single-character/symbol fallback is bounded and interruptible; FTS syntax characters are data; `detail=column` is not used; `contentless_delete=1` works with default `columnsize`; migration from empty and upgrade with backup; no network/rclone/GPUI dependency; `cargo tree -p olyvo-catalog` check.

Status 2026-11-16: **merged (W4/M12), extended by C4/M24.** 54 tests at W4 merge, **65 after C4**: 29 unit, 4 golden-recall, 6 permission, 15 scan-lifecycle, 1 search smoke, 10 status. `cargo tree -p olyvo-catalog -e normal` is `rusqlite 0.41.1` + `unicode-normalization 0.1.26` and their MIT/Apache/Zlib transitive crates; no HTTP/TLS/socket/rclone/GPUI. The 1M benchmark is an ignored test and was **not re-run** in this docs pass; M12 reported scan 61,743 rows/s, DB 154.6 MiB, search p95 24.0–93.5 ms and cancel 0.12 ms (2026-11-15, release build). See the ADR-0010 addendum for `normalized_name`, `last_listed_at`, punctuation and pragma choices.

### C2 — Scan lifecycle, freshness, privacy, clear

Scope: streaming consumption through the adapter; opt-in global/per account; first scan limits; generation cleanup only on success; cancel/partial/crash behavior; bounded refresh (100 dirs/10 min); event-driven upsert on browse; stale thresholds; disconnect cleanup after a successful probe; one-click clear; `0700`/`0600`; logs without names/paths/queries.

Acceptance: no listing before opt-in; cancel ≤1 s; failure/crash deletes nothing; `partial` at startup; empty directory removes only direct children; a failed refresh deletes nothing; disconnect cleanup only when confirmed; clear leaves no recoverable rows; permission test; no network in logs/deps. Performance as G2.

Status 2026-11-16: **merged backend (W4/M12) and bridge (W4B/M19, `718c834`).** Tests cover no listing before opt-in, generation cleanup only on `Complete`, failed/cancelled/limited scans deleting nothing, refresh failure/limit behavior, startup `running`→`partial`, disconnect cleanup only on `ProbeOutcome::Missing`, and clear removing DB/WAL/SHM and backups. `crates/catalog-rclone` implements the streaming `ListingSource` with 36 tests; W4C/M23 adds `--files-only --no-mimetype` to its scan argv. CLI `catalog status` is merged in C4. Remaining limitation: catalog can only address managed `olyvo_` names because `CloudPath` still rejects imported names with spaces/`+`/`@`/non-ASCII.

### C3 — Search presentation and acceptance

Scope: search route/field/results grouped by account, stale/partial banner, result actions with revalidation, loading/empty/error states, performance test at 10k/1M, privacy and accessibility tests. Depends C2, U2 (merged `4305210`) and W3 (merged `08fb224`); O5 is also unblocked.

Acceptance: p95 ≤120 ms at 1M warm in the UI path; first results ≤200 ms after 150 ms debounce; query cancellation ≤100 ms; every action revalidates; no filename/path in logs; screenshot QA; Chinese 2-character queries work.

Status 2026-11-16: **merged as C3/U3/M26 (`0f6ce6b`).** The desktop `CatalogService` wires the catalog and rclone bridge; Home/Search/Recent, privacy CTA, index status/scan/cancel/disable/clear, grouped results and live-list revalidation are implemented. **Acceptance is not fully evidenced:** the 150 ms debounce, request-id cancellation and grouping are unit-tested, but no on-screen screenshot QA was performed and the 1M/UI-path p95 ≤120 ms evidence was not reproduced in this docs pass. Cmd-K is wired but not GUI-observed. Search waits behind a running scan because scan and search share one `Catalog` handle. The 1M benchmark remains an ignored test.

### C4 — CLI catalog status

Scope: `olyvo_catalog::read_status` plus `olyvo-cli catalog status`; aggregate counts/flags/timestamps only; no database creation or migration, no rclone/network, no filename/path/query output.

Acceptance: missing DB exits successfully with zero counts and creates nothing; corrupt/unreadable DB gives an actionable error; mixed account scan states, enabled/partial/stale and last scan times are reported; read-only `query_only` handle; no writes; exit codes/messages follow the CLI rules.

Status 2026-11-16: **merged `f836f60` (M24).** 10 catalog status tests; `olyvo-cli` 43 tests total. `catalog status` never creates the data directory or DB, never migrates, never invokes rclone or the network, and prints no account names, filenames, paths or queries.

### C5 — Catalog recent query

Scope: `Catalog::recent_files` read-only over existing index rows; newest by `COALESCE(modified_at, indexed_at)` with account/path tie-breaks; bounded at `MAX_RECENT_FILES = 200`; `truncated`/`partial`/`stale` flags; redacted `Debug`; no writes, scans, refresh or provider access. Home/Recent consumption is a U3 follow-up.

Acceptance: ordering and `indexed_at` fallback; bounded limit and truncation; stable tie-breaks; partial/stale flags; an empty index returns no rows without creating any; the query does not write or scan; no account/path in `Debug`; no schema change required.

Status 2026-11-16: **merged `3d24134` (M29, source `65a270f`).** 7 integration + 1 unit test; catalog 73 tests. **Backend only:** Home/Recent still render journal copy records until U3 consumes `recent_files`; no on-screen UI claim.

**T06 is folded into C1–C5.** Its approved defaults (off by default, filename metadata only, local SQLite, one-click clear, no contents, ADR before implementation) are binding acceptance criteria, not a separate task. ADR-0010 records them.

## Phase 3 — OAuth and accounts

Provider scopes, the signing spike (O1) and the minimal dependency set were **approved on 2026-11-15** (recorded in `docs/DECISIONS.md`). **O1–O5 are merged; O5/M31 is a mock onboarding seam with real OAuth/Keychain BLOCKED (`-34018`).** Distribution channel/MAS, Google write, SQLCipher, changing biometrics/non-macOS OAuth and telemetry remain unapproved.

### O1 — Signed-build + Keychain spike

Goal: prove the data-protection Keychain works in an app bundle and that a managed rclone call can run with `--config=` and a short-lived access token. Deliverables: `Info.plist`, entitlements, a Developer ID/notarization path (or the approved alternative), Keychain add/read/delete with the required attributes, a disposable alias/env token probe, and a written runbook. **No plaintext fallback if it fails.**

Status 2026-11-16: **merged `82ca2b2` (M13).** `crates/credentials` and `apps/oauth-spike` are on main; spike tests 13; credentials tests 23 at merge (37 after O3). Real-machine result: **signing BLOCKED** (Apple Development signature, no provisioning profile), **Keychain BLOCKED `-34018`** (missing entitlement), **rclone env probe PASS** (v1.76.0, `--config=`, exactly six env vars, token only in its own env var, no config file). The merge records the spike artifacts and the negative result; it does **not** mean the Keychain works. O2–O5 still need the entitlement/distribution approval.

### O2 — `olyvo-oauth`

PKCE S256, state, loopback 127.0.0.1:0, 5-minute timeout, Host/state/path checks, CSP, token exchange/refresh/revoke, provider configs and scopes, error mapping. Mock HTTP tests incl. RFC 7636 vector; no real credentials in tests. Acceptance: no token in `Debug`/logs; refresh rotation semantics; `invalid_grant` → re-auth; revoke requests correct.

Status 2026-11-16: **merged `76a6b83` (M17).** `crates/oauth` has 68 tests: provider configs and scopes, PKCE S256 + 256-bit `state`, one-shot `127.0.0.1:0` loopback with 5-minute timeout/Host/state/path checks/CSP, exchange/refresh/revoke, Microsoft rotation and Google/Dropbox retention, `invalid_grant` → re-auth. It defines its own redacting `SecretString`, does not depend on `olyvo-credentials`/rclone/GPUI, and tests are offline (mock HTTP). No real accounts or provider registrations; O5 wiring is not built.

### O3 — `olyvo-credentials`

Store trait, macOS Keychain implementation, in-memory fake, versioned JSON schema, update/add/delete/list-attributes, idempotent delete, no plaintext fallback. Tests assert attributes and isolation; missing entitlement fails with an actionable error; fake writes no files.

Status 2026-11-16: **merged `bcc4a75` (M18).** `olyvo-credentials` has 37 tests. `probe_write` is the onboarding gate (add+delete a disposable non-secret item under a separate service); `list` returns attributes only and never the secret; `load` maps only `errSecItemNotFound` to `Ok(None)`; schema 1 is closed (unknown fields and unknown/older schema numbers are rejected before payload parsing); no file/environment fallback. The crate defines its own zeroizing `SecretString` and does not depend on `olyvo-domain`. Live Keychain roundtrip remains **BLOCKED (`-34018`)**.

### O4 — Managed-account env builder

Adapter builds a cleared env + allowlist, `RCLONE_CONFIG_OLYVO_<P>_<ID>_*`, real expiry, `--config=`, absolute path/version; refresh-once on expiry; only the short-lived access token is a bearer credential; Google’s public desktop `client_secret` may be present because rclone requires it; no refresh token and no Microsoft/Dropbox client secret; argv/env assertions with a shell shim; existing copy/list behavior unchanged.

Status 2026-11-16: **merged `268d003` (M20).** `olyvo-rclone` has 69 tests at O4 merge (24 new; 71 after W4C; 81 after W4D). `ManagedEnvBuilder` clears the environment and emits exactly `PATH`/`HOME`/`TMPDIR` plus generated `RCLONE_CONFIG_OLYVO_<P>_<ID>_*`; the token JSON contains only `access_token`/`token_type`/`expiry` (caller expiry minus 60 s); `--config=` and an absolute rclone path are required; missing/expired tokens return typed errors before spawn; the adapter never refreshes and cannot represent a refresh token. Google’s public `client_secret` is the only client secret accepted; Microsoft/Dropbox secrets are refused. **Gap:** managed copy only targets managed remotes in the session; an imported rclone destination is rejected (`ManagedError::UnknownRemote`), and imported destinations are not yet supported.

### O5 — Onboarding UI

Provider chooser, consent copy (read scopes vs write scopes: copy destination only; Google read-only; OneDrive/Dropbox write scopes technically permit delete/move, but Olyvo enforces no delete/move/overwrite in code/argv, not scope), waiting state, account cards (provider, display name, live status, scope summary), re-auth, disconnect, error states; no token in view models (sentinel test); on-screen QA. Depends O4, U2 (merged) and W3 (merged `08fb224`).

Status 2026-11-16: **merged `6aa23cc` (M31) as an onboarding UI seam with mock gateways.** The Accounts route offers provider choice, approved scope copy, consent/waiting/error/re-auth/disconnect states and account cards; it never holds a token and marks an account connected only after a live probe. The default `MockBlockedCredentialGate` reports the real `errSecMissingEntitlement -34018` blocker, and `NoBrowserGateway` reports unavailability; no browser opens, no Keychain item is written and no account is manufactured. Real OAuth/Keychain wiring remains BLOCKED until the signed entitlement/profile is available, so the UI labels the flow as a mock. **No GUI observation** of the onboarding route was made.

## Phase 4 — Single-window shell

### U1 — SessionStore/reducer/effects

Single owner of routes, accounts, panes, selection, search, inspector, dock snapshots and banners; `Command`/`Effect`/`Event`; request IDs; no per-view generations; unit tests for navigation/selection/dock state.

Status 2026-11-16: **merged `4305210` (W5A/M11).** `SessionStore`/`SessionState` implement routes, pane layout/active pane, per-pane path/history/selection/filter/sort, request IDs, inspector/dock/banner state and the copy-selection adapter; 18 session tests. Not yet: accounts/search state and transfer-service integration (W3/O5/C3).

### U2 — Window shell

Sidebar (Home/Search/Accounts/Recent/Transfers/Settings), 44 px toolbar, route container, inspector container (closed by default), dock container, status bar; min 960×600, default 1180×760; window size/route persistence; no static title; theme tokens.

Status 2026-11-16: **merged `4305210` (W5A/M11).** The sidebar, toolbar, routes, inspector, dock placeholder and status bar exist; `window.txt` restores size and route, with `observe_window_bounds` + `on_app_quit` covering Cmd-Q. Persistence is unit-tested; the window and its contents were **not observed** in this docs pass.

### U3 — Home, search UI, recent

Home search field, recent files, account cards, continue; search results grouped, stale/partial banner, actions with revalidation; privacy CTA when indexing is off. Depends C2, U2 and W3 (merged `08fb224`).

Status 2026-11-16: **merged as C3/U3/M26 (`0f6ce6b`) and extended by M32 (`df031aa`).** Home renders the shared search field, a privacy CTA when the index is off, per-account index cards with persisted scan-error detail, index status with scan/cancel/disable/clear, Home search feedback (searching/empty/error + retry), and the recent-copy list; Search renders grouped results and action notices. M32 wires C5's read-only `recent_files` query into Home (3 rows) and Recent (up to 20 rows, grouped by day) with `truncated`/`partial`/`stale` flags, refresh, and loading/error/empty states; reveal/copy actions re-list the parent folder before opening W3's approval dialog. **Indexed recent files and local journal copy records stay separate** — never one fabricated timeline. **No on-screen observation** was made; the Home/Search/Recent layout, Cmd-K, index controls and Recent list are unit-tested only.

### U4 — Browse and two-pane advanced mode

Single-window table, multi-select (click/Cmd/Shift), keyboard navigation, history, filter/sort, empty/error states, inspector; two-pane toggle with independent panes; selection survives mode changes. 10k-row test.

Status 2026-11-16: **partially merged `4305210` (W5A/M11).** Browse uses the Kit `DataTable`/`TableState` with sortable columns, filter, click/Cmd/Shift multi-select, keyboard extension, history, empty/error states, inspector and a two-pane toggle; the 10k-row test is in `session.rs`. **GUI unverified:** Cmd/Shift-click, Shift+arrow, Cmd-A, sort-with-selection, double-click, filter, copy dialog, two-pane toggle and inspector were not observed on screen. DnD/IME remain U6.

### U5 — Transfer dock and receipt surface

Non-modal dock rows with source/destination, state, progress, bytes/speed/ETA when available, cancel/retry/details; receipt surface with verification levels and partial artifacts; survives route changes; screenshot QA. Depends F1, F6/W3 (merged `08fb224`) and R1A (merged).

Status 2026-11-16: **merged `12df70e` (M28).** The dock exposes a capability-derived per-file receipt built from the R1A domain model: fixed verification vocabulary, partial artifacts and unstarted/failed rows; the unified failure panel (what happened, what was preserved, next step) is shared with Search actions. Retry is offered only when safe and always reopens the approval dialog; an incomplete receipt never shows 100%. Planned empty directories are created through W4D's non-destructive `rclone mkdir`, with typed local journal failures reported in the dock. **GUI evidence is limited to the collapsed dock being visible:** expand/cancel/retry/receipt interactions and GUI close/progress were not observed. U6/IME and R4 screenshot QA remain open.

### W4E — Provider capability probe

Read-only `rclone backend features <remote>: --json` probe in `rclone-adapter`, with explicit per-field availability and conservative defaults. Depends only on W1A/M8.

Status 2026-11-16: **merged `ebb456f` (M33).** `RcloneClient::probe_capabilities` and the managed `ManagedRclone::probe_capabilities` return typed `BackendCapabilities` (`HashKind`, server-side copy, case sensitivity, mod time, versioning); missing fields stay `Unknown`, a failed probe yields a typed error, and managed calls reuse the cleared allowlist with `--config=`. SHA-256 wins when a backend lists several hashes; MD5 is a flag, never receipt evidence. **Desktop consumption is M35:** receipts still follow declared capabilities, and no live-provider or hash evidence was collected.

### U6 — DnD spike and Chinese IME QA

1–2 week spike: 3 selected rows to the other pane, folder row/empty-space hit testing, cancel/escape, multi-select preserved. If it passes, add DnD as an enhancement; if not, record the deferral and keep the keyboard path. IME QA: filter → results → preview → destination picker; no stale Pinyin candidate window. **DnD is not release-blocking for the keyboard baseline; IME QA is mandatory for G4 and release.**

Status 2026-11-16: **not started.** No DnD spike and no Chinese IME QA run; the W5A multi-select/table does not change that. Do not claim either until observed on screen.

## Phase 5 — Receipts, download/open, packaging, release QA

### R1 — Verification receipt and error template

Capability-aware verification (`copied — unverified`, `verified — size`, `verified — SHA-256`, `skipped`, `failed`), partial artifacts, provider hash explanations, one error template (object/cause/preserved state/next step). Tests with fake capabilities; screenshot.

Status 2026-11-16: **model merged (R1A/M22, `625801b`); dock receipt UI merged (U5/M28, `12df70e`).** Domain 59 tests cover the fixed vocabulary, MD5-as-size, pending/no-outcome, completed-cannot-mask-failures, partial artifacts and the error template; the desktop builds receipts from final manifest evidence, never from a successful copy alone, and labels SHA-256 only when the backend advertises the capability. The receipt dialog and unified failure panel exist; screenshot QA, hash capability probing against real accounts and on-screen retry/receipt observation remain open.

### R2 — Download/open

Revalidate, download to a per-run temp dir with progress/cancel, open with the default app, show the temp path, bounded cleanup, actionable failures; never mirror the folder permanently. Tests + on-screen check.

Status 2026-11-20: **implemented in `download_model.rs`, `download_service.rs`, and `views/sheets/download_sheet.rs` (unit-tested; GUI unverified).** `DownloadSheet` spawns `open_with_default_app` off the UI thread via `cx.background_spawn` and preserves typed open failures over stale finished snapshots. On-screen GUI check remains open.

### R3 — Packaging, signing, notarization

`.app` bundle, Info.plist, icons, entitlements, Developer ID signing, notarization, DMG/zip, bundled signed rclone + version check, reproducible script and CI artifact, clean uninstall, license inventory, upgrade/rollback test. Human approval required (SIGNING, rclone distribution).

### R4 — Release QA

Usability (8/10, two accounts, first search), 1 GiB copy, fault injection (network drop, kill, quota, revoked token, disk full), performance (10k/1M, 60 fps target), privacy (index off/clear), accessibility, Windows/Linux explicitly out of scope, screenshots. G5 is the release gate.

### R5 — Redacted diagnostics

User-triggered export with counts, versions, error kinds and timings; no filenames, paths, queries, emails or tokens; sentinel test; UI explains what is included.

## Human approval gates

Detailed status is in `docs/DECISIONS.md` → “Human approvals: recorded and pending”.

**Approved 2026-11-15:** provider scopes (Google `drive.readonly`; OneDrive/Dropbox copy-destination write; delete/move forbidden by code/argv, not scope); signing spike O1 (distribution channel and Developer ID vs MAS/App Sandbox are **not** decided); v1 plain SQLite + `0700`/`0600` + FileVault + opt-in; minimal dependency set (HTTP/TLS, Security framework, `zeroize`, `sha2`, `base64`, `rand`, `url`, `rusqlite` bundled, `unicode-normalization`); biometrics off; non-macOS OAuth disabled with no plaintext fallback.

**Approved 2026-11-17:** ADR-0012's narrow app-owned generic-config exception and S7a/S7b/S7c. All three missions are merged (`d036278` / `28ce8cc` / `82482d6`) and constrained to the app-owned config path; the approval does not extend to the still-forbidden operations below.

**Still unapproved:** Google write scopes; MAS/App Sandbox distribution; SQLCipher; changing biometrics or cross-platform OAuth defaults; GPUI Kit 0.9.1; rclone bundling/signing; brand/privacy/domain; telemetry; “keep both”; local-disk location; upload/delete/move/overwrite/sync; ADR-0012 S7d generic OAuth/provider registration, new scopes/client IDs, automatic rclone install/upgrade, and encrypted secret storage. ADR-0012 approves only the narrow app-owned generic-config design and S7a–S7c, not the still-forbidden operations listed in its decision.

No task may start a still-unapproved capability. Provider write scopes beyond the approved copy-destination set (Google write) remain blocked.

## Suggested next wave (build missions, no code in this reset)

These are the first build missions after this documentation reset. The ADR-0012 S7a/S7b/S7c missions listed above are all merged on main `82482d6`; only S7d remains unapproved. **Status 2026-11-17 on main `82482d6`: W1A, W1B, W1C, W2+W2B, W3/M21, W4+W4B, W4C/M23, W4D/M27, W5A/M11, W6, O2, O3, O4, O5/M31, W4E/M33, U3-recent/M32, R1A/M22, C4/M24, C3/U3/M26, C5/M29, U5/M28, S7a/M44, S7b/M45 and S7c/M46 are merged.** The next wave is M35 capability consumption, R2 download/open, U6 DnD/IME and R3 packaging/signing (R4 release QA follows); real OAuth/Keychain, DnD/IME, packaging and GUI observation remain pending.

### W1 — Foundation hardening (F2 + F3 + F4, optionally F5)

- **Scope:** `crates/rclone-adapter`, `crates/journal`, `.github/workflows`, `scripts/check_scaffold.py` (only if new crate checks are added).
- **Deliverable:** P0-2 remote names; timeouts/cancel/streaming listing; typed errors; CI runs workspace tests/clippy incl. journal/desktop; `0700`/`0600` data dir; permission and remote-name regression tests.
- **Acceptance:** new tests for space/`+`/`@` names, timeout/cancel, permissions; CI demonstrates a failing journal-before-write test fails the build; no UI redesign.
- **Depends:** none. **Blocks:** W2/W3 (end-to-end), W4 (streaming/permissions).
- **Status:** merged as W1A/M8 + W1B/M9 (+ W1C/M14 for CLI diagnostics). Adapter 69 tests at O4 merge (71 after W4C; 81 after W4D), journal 36, CLI 38 at W1C merge (43 after C4).

### W2 — Transfer engine (F1)

- **Scope:** new `crates/transfer`, additive `crates/domain`/`crates/journal`, no desktop UI beyond a compile fix.
- **Deliverable:** per-file manifest, per-item journal events, engine API with fake backend, folder retry and per-file verification tests.
- **Acceptance:** half-copied folder retry test; journal-before-first-write; cancellation kill+reap; no overwrite/delete/move argv; `cargo test --workspace`.
- **Depends:** W1 for streaming; can start with a fake backend in parallel.
- **Status:** merged as M10 + W2B/M15 (`a4433d9`) with 22 tests; per-item checkpoint acceptance is included.

### W2B — Per-item journal events (F1 remainder)

- **Scope:** additive `crates/domain` journal event or checkpoint type, `crates/transfer` emission after each copy/verify, tests; no change to the pinned `started`/`finished` wire semantics; no sizes/contents/credentials.
- **Deliverable:** a crash between per-item appends keeps confirmed files; old builds drop unknown events; a per-item append failure never fabricates completion.
- **Acceptance:** crash/interruption fold test; retry only unconfirmed files; missing/corrupt/unknown per-item events do not claim completion; rotation/version compatibility; cancellation/duplicate-event tests.
- **Depends:** W2 (merged). **Status:** **merged `a4433d9` (M15).** `item_finished` is additive under format v1 (id/at/path/status/verification); `CheckpointWriter` suppresses routine duplicate evidence; the fold counts consistent/weaker repeats as `duplicate_events`, reserves `ignored_events` for unknown runs/paths/pending/post-terminal checkpoints, and indexes checkpoints for linear folding (20k regression). A checkpoint append failure is reported and never fabricates completion. 22 transfer, 44 domain at W2B merge (59 after R1A) and 36 journal tests on main.

### W3 — Desktop task ownership and progress (F6)

- **Scope:** `apps/desktop` service/reducer wiring, dialog close paths, progress subscription; no new routes.
- **Deliverable:** closing the dialog does not detach the task; progress at ≥1 Hz; cancel/retry still safe.
- **Acceptance:** unit tests for the service boundary; on-screen close/cancel/retry; no regression in the 52 desktop tests at the W3 merge (103 after M26); P0-1/P0-3/P0-4 close only with on-screen evidence.
- **Depends:** W2/W2B (merged) and W5A/M11 (merged `4305210`). **Status:** **merged `08fb224` (M21).** `TransferService` owns the task, the per-file engine and journal are wired, and the live dock/progress tests pass; P0-1/P0-3/P0-4 are code-addressed but their GUI acceptance is unobserved. **W3 unblocks C3/U3/U5/O5.**

### W4 — Catalog core and scan (C1 + C2)

- **Scope:** new `crates/catalog`, migrations, golden fixtures, adapter streaming consumption (read-only), CLI `catalog status` optional; no UI.
- **Deliverable:** opt-in scan, refresh, stale/partial, disconnect cleanup, clear, permissions, golden recall and 1M benchmark.
- **Acceptance:** G2; no network/rclone/GPUI deps; `0600`/`0700`; crash/cancel deletes nothing; test-only benchmark.
- **Depends:** W1 (streaming/permissions). **Blocks:** C3.
- **Status:** merged as M12 with 54 tests + 1 ignored benchmark; the bridge is W4B/M19 (merged).

### W4B — Catalog adapter wiring and read-only status

- **Scope:** `crates/rclone-adapter` (or a small bridge module) implementing `olyvo_catalog::ListingSource` over `stream_recursive_listing`/`list_directory`; `apps/cli` read-only `catalog status`; no UI, no writes.
- **Deliverable:** real streaming scan/refresh through the adapter with cancellation, typed errors and no raw stderr; `clear` reachable from the CLI; a live probe maps to `Present`/`Missing` only on success.
- **Acceptance:** fake- and shim-based integration tests; no listing before opt-in; cancel kills and reaps; malformed rows counted, not fatal; `check_scaffold.py` green; no filename/path/query in logs.
- **Depends:** W4 (merged) and W1A streaming (merged). **Blocks:** C3 and any real-account catalog QA.
- **Status:** **merged `718c834` (M19).** `crates/catalog-rclone` implements the bridge with 36 tests (8 unit + 19 shell-shim source + 9 catalog integration). It does **not** add the CLI `catalog status` itself; C4/M24 added that separately. Adapter `--no-mimetype`/`--files-only` arrived in W4C/M23 and the bridge uses both; catalog is now wired through the desktop `CatalogService` (C3/U3/M26); it can address any remote name accepted by `CloudPath`, so imported names with spaces/`+`/`@`/non-ASCII are not addressable and fail with an actionable message.

### W5 — Shell skeleton, Home and Browse (U1 + U2 + U4 partial)

- **Scope:** `apps/desktop` only (new shell modules), reuse backend; no OAuth/search UI yet.
- **Deliverable:** SessionStore/reducer, single-window routes, sidebar/toolbar/status bar, Browse with multi-select/keyboard/history, optional inspector, two-pane advanced toggle.
- **Acceptance:** 10k rows; route/selection preservation; keyboard map; screenshot QA; no permanent empty inspector; no task ownership in views.
- **Depends:** W2/W2B (merged) for read paths; W3/M21 (merged `08fb224`) consumes this shell. **Blocks:** U3/U5/O5 are unblocked.
- **Status:** **merged `4305210` as W5A/M11.** Delivered `SessionStore`/reducer/effects, single-window routes, sidebar/toolbar/status bar, Browse on the Kit `DataTable` with multi-select/keyboard/history/filter/sort, optional inspector and two-pane toggle; 42 desktop tests at W5A merge (52 after W3). W3 later made the copy task service-owned and the dock live, and C3/U3/M26 wired Home/Search/Recent and the catalog service; **no on-screen observation** was made: Cmd/Shift-click, Shift+arrow, Cmd+A, sort-with-selection, double-click, filter, copy dialog, two-pane toggle, inspector, Cmd-K, Home/Search/index controls and search actions remain unverified on screen.

### W6 — OAuth signed-build + Keychain spike (O1)

- **Scope:** packaging spike + `crates/credentials` proof-of-concept; no production client IDs, no real accounts.
- **Deliverable:** signed `.app`, entitlements, Keychain roundtrip, `--config=` env-token probe, written runbook.
- **Acceptance:** Keychain attributes verified; no token file; disposable alias probe; report explicitly if the entitlement/Keychain is unavailable.
- **Depends:** approvals 1/2/4 — recorded 2026-11-15. **Blocks:** O2–O5.
- **Status:** **merged `82ca2b2` (M13).** `crates/credentials` and `apps/oauth-spike` are on main; 13 spike tests, 23 credentials tests at merge. Real-machine result: signing BLOCKED (no provisioning profile), Keychain BLOCKED (`-34018`), rclone env probe PASS. Merged artifacts are not a working Keychain; the entitlement/distribution decision is still pending.

### O2 — OAuth protocol crate (M17)

- **Scope:** `crates/oauth` PKCE/loopback/exchange/refresh/revoke, provider configs, mock HTTP; no credential storage, UI or real accounts.
- **Deliverable:** protocol-only crate with redacting token types and a caller-persisted refresh token.
- **Status:** **merged `76a6b83` (M17).** 68 tests; Microsoft rotation/Google-Dropbox retention and `invalid_grant` → re-auth are covered offline; no `olyvo-credentials` dependency.

### O3 — Credentials productionization (M18)

- **Scope:** `crates/credentials` schema/list/probe hardening; no production OAuth or UI.
- **Deliverable:** `probe_write` onboarding gate, attributes-only `list`, closed schema 1, no file/env fallback.
- **Status:** **merged `bcc4a75` (M18).** 37 credentials tests on main; live Keychain roundtrip still BLOCKED (`-34018`).

### O4 — Managed-account env builder (M20)

- **Scope:** adapter data-only managed account/env builder; no Keychain/OAuth/credentials dependency.
- **Deliverable:** cleared env + allowlist, generated `RCLONE_CONFIG_OLYVO_*`, short-lived access token, `--config=`, absolute rclone; no refresh token.
- **Status:** **merged `268d003` (M20).** Adapter 69 tests at O4 merge (24 new; 71 after W4C; 81 after W4D). Managed copy only targets managed remotes in the session; imported destinations are a gap.

Later waves: M35 consuming W4E's capability probe in the desktop (receipts still trust declared capabilities); U6 DnD/IME; R2 download/open; R3 packaging/signing; R4 release QA. O5/M31 (mock seam; real OAuth/Keychain remains BLOCKED `-34018`), W4E/M33 (backend probe only) and U3-recent/M32 (index snapshot shown separately from journal records) are merged on `df031aa`; U5/M28 merged the dock receipt/failure surface and empty-directory `mkdir` wiring; R1A is the underlying receipt model, and R2 follows the merged dock/receipt path. The ADR-0012 S7a/M44, S7b/M45 and S7c/M46 config missions merged on `82482d6` (2026-11-17). GUI observation, DnD/IME, packaging, a real Keychain roundtrip, a real-credential config write/Browse flow and real-provider hash probing remain open. O1–O4, W3, W4C, W4D, C4, C3/U3, C5 and U5 are also merged.

## Docs follow-ups gated on open missions (2026-11-16)

These are deliberately **not** written as delivered until the owning branch merges and its tests run on main. Status after the M26/C5 merges and this docs pass:

1. **M11/W5A (shell/session store/browse):** **resolved by the D3 docs pass** — ARCHITECTURE/TASKS/DEVELOPMENT/DESIGN/CHANGELOG record `4305210`, the DataTable/EchoTracker/geometry work and the M11 baseline (459 at `4305210`). No on-screen observation was possible, so Cmd/Shift-click, Shift+arrow, Cmd+A, sort-with-selection, double-click, filter, copy dialog, two-pane toggle and inspector remain unverified.
2. **W3 (desktop ownership/progress):** merged `08fb224`; P0-1/P0-3/P0-4 are code-addressed and service-tested, but their GUI acceptance is unobserved. Close them only after an on-screen close/cancel/retry/progress check; update DESIGN/TASKS/CHANGELOG with the observed behavior.
3. **O5 real wiring (follow-up to M31):** the mock UI seam is merged; wire `olyvo-oauth` + `olyvo-credentials` + the managed env builder behind the merged gateways. A signed build with the data-protection entitlement and profile is required before any Keychain claim; `-34018` still blocks the real flow.
4. **C3/U3 and the 1M benchmark:** C3/U3 merged at `0f6ce6b`; the 150 ms debounce, request-id cancellation, grouping, opt-in, scan/cancel/clear and live-list revalidation are unit-tested. The 1M benchmark is an ignored test and was not re-run in the 2026-11-16 docs passes; the UI-path p95 ≤120 ms, screenshot QA and real-account search are still missing. Re-run `cargo test --release -p olyvo-catalog --test benchmark_1m -- --ignored --nocapture` before repeating M12's numbers.
5. **CI gap:** extend the Ubuntu `headless` job to the portable crates (`olyvo-transfer`, `olyvo-catalog`, `olyvo-catalog-rclone`, `olyvo-credentials`, `olyvo-oauth`) and the `olyvo-oauth-spike` binary, or add a separate portable job. The desktop build stays macOS-only.
6. **Live Keychain:** the O1/M13 and O3/M18 code is merged, but no signed build with a provisioning profile has round-tripped a data-protection Keychain item (`-34018`). Do not claim credential storage is end-to-end verified until that run succeeds.
7. **Imported destinations:** managed rclone copies target only managed remotes in the session; `ManagedRclone::copy_item` rejects imported rclone destinations. Catalog/search can address only remote names accepted by `CloudPath`; imported names with spaces/`+`/`@`/non-ASCII are not addressable and the UI says so. Record the supported path rather than implying imported-destination or imported-name parity.
8. **Adapter flags:** merged in W4C/M23 (`edbd31d`); catalog scans pass both `--files-only` and `--no-mimetype`, and the default `StreamingOptions` keeps the old argv for other callers.
9. **R1A/W4C/C4 and U5:** R1A/M22 (`625801b`), W4C/M23 (`edbd31d`), C4/M24 (`f836f60`) and U5/M28 (`12df70e`) are merged and reflected in this docs pass; the receipt UI is now built, but on-screen receipt/cancel/retry QA and real-provider hash probing remain open.
10. **C5 recent UI wiring — resolved by M32 (`df031aa`):** Home/Recent consume `recent_files` with `truncated`/`partial`/`stale` flags, separate journal records and live-list revalidation before reveal/copy. Remaining: on-screen QA of the Recent index list and its refresh/error states.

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
6. The 1M catalog benchmark is opt-in and ignored by default: `cargo test --release -p olyvo-catalog --test benchmark_1m -- --ignored --nocapture`. A benchmark number quoted in docs must name the release build and the date it ran.

## V2 (RC 收官)

- **V2-A1 打通 `.app` 内置 rclone 发现 — DONE (2026-11-24).** `discovery.rs` 按「bundle → PATH → 系统目录 → 裸名」解析一次并全局复用；`diagnostics` 只输出闭集来源标签，绝不输出绝对路径。实机：在真实 bundle 内以 Finder 级 `PATH`（`/usr/bin:/bin`）运行，命中 `Contents/Resources/rclone`，`source=内置`。
- **V2-A2 取消时延插桩与故障注入 — DONE (2026-11-24).** `cancel_reap_ms` 记录「取消请求 → 终态」的墙钟耗时（仅内存，不入 journal）；`cancel_latency.rs` 用真实挂起子进程断言 `< 1000 ms` 且子进程被回收；`fault_injection.rs` 覆盖中途失败、文件/文件夹同名冲突、不可写 journal 三种故障，统一断言 0 覆盖 / 0 删除 / 0 无记录远端写入。**实机一次真实取消的 `cancel_reap_ms` 已采集（2026-11-24）：53 ms**（OneDrive→Drive，27 项，中途取消；诊断导出 `最近取消回收: 53 ms`，同一份导出显示 `来源: 内置`）。
- **V2-A3 分支清理与 Dock reopen 复测 — DONE (2026-11-24).** 已合并 `feat/*` 分支删除 56 个（保留 `main` 与两个 worktree 分支）；Dock reopen 实机复测 PASS（关窗后进程存活 → 重建窗口并恢复 OneDrive 路由 → `window.txt` 落盘）；V1 §5 七项已全部勾选并附观察日期。
- **V2-B1 第二轮文件拆分（3 个 PR）— DONE (2026-11-24).** `settings_page`（2164 → 857/178/251/426/477）、`shell`（2583 → 996/617/466/415/186）、`transfer_service`（2688 → 851/412 + 1440 测试）、`backend_config_model`（2381 → 1102/51/534/720 测试）全部改为目录模块，纯搬移、零测试改动，组装回原文 diff 仅 rustfmt 换行。`transfer_service/tests.rs` 1440 行属测试数据，故保留。
- **V2-B2 `.dmg` 与干净账户安装 — 部分完成 (2026-11-24).** `OLYVO_BUILD_DMG=1` 产出 `.dmg` + `.sha256`（已验证可挂载、含 `/Applications` 软链与内置 rclone），签名/公证路径已接好但无证书；`docs/DEVELOPMENT.md` 增加干净账户安装/首启/卸载/残留检查。**「新建干净 macOS 账户并安装」仍需人类执行。**
- **V2-B3 `olyvo-cli catalog search` — DONE (2026-11-24).** 只读搜索（默认 50、上限 200、`--account` 过滤），复用 `CatalogReader::snapshot`；顺手修掉它比 `catalog status` 宽松的打开方式（会重建 `-wal`/`-shm`）。CLI 测试 4 个新增；实机 `catalog search 微信 --limit 3` 命中 2 个账号并给出 partial/stale/truncated 警告。

### V2 进度（2026-11-24）

| 任务 | 状态 |
| --- | --- |
| V2-A1 内置 rclone 发现 | DONE（实机：`PATH=/usr/bin:/bin` 下命中 bundle 副本） |
| V2-A2 取消时延 + 故障注入 | 自动化 DONE；实机取消耗时待采集 |
| V2-A3 分支清理 + Dock reopen | DONE（删除 56 个已合并分支；reopen PASS） |
| V2-B1 四个大文件拆分 | DONE（3 个纯搬移提交，零测试改动） |
| V2-B2 `.dmg` + 干净账户 | 脚本与文档 DONE；干净账户安装待人类执行 |
| V2-B3 CLI 只读搜索 | DONE（含 `-wal`/`-shm` 泄漏修复） |
| F-A 按目录批量复制 | DONE（61 文件：2 个子进程 / 364 s，原 61 子进程 / ~2440 s） |
| V2-C1 无障碍审计 | 静态部分 DONE（36 个图标按钮补名 + 门禁校验 + `docs/A11Y_AUDIT.md`）；VoiceOver 听测与对话框焦点回归需人类 |
| V2-C2 G5 演练 / 品牌决策 | 压测按同协议缩放到 210 MiB 完成（`docs/BENCHMARK_MIXED_COPY.md`）：20 MB 文件 40.7 s/个、1 KB 文件 40 s/个、取消 96 ms、强杀重试跳过 3 项零覆盖；1 GiB 原尺寸与可用性测试需人类 |

### V3 进度

| 任务 | 状态 |
| --- | --- |
| V3-1A Release 瘦身 + Lite 变体 + 许可证 | DONE（21.2 MB / 106 MB / 42 MB / lite 8.8 MB；1M p95 75.6 ms） |
| V3-1B 缩略图降采样与预算 | DONE（sips 512px，64 MiB + 96 项双上限，cancel_outside） |
| V3-1C 目录缓存预算与常驻回收 | DONE（5 万条目预算；关窗后 prune + shrink_memory） |
| V3-2A 实时速率与 ETA | DONE（结构化 stats，仅数值字段；0.99 封顶） |
| V3-2B 浏览即刷新索引 | DONE（`Catalog::upsert_directory` + 丢弃式 `UpsertDirectory`；不建库、不迁移、扫描中跳过、只改直接子项；实机 5 分钟新鲜度观察待人类） |
| V3-3A 动效接入 | DONE（零 dead_code，Reduce Motion 单帧） |
| V3-3B Toast / 骨架屏 / 筛选芯片 / 图标 | DONE（图标为占位，需人类定稿） |
| V3-5A 多维度搜索过滤 | DONE（SQL 绑定参数 + 调色板芯片 + CLI 参数） |
| V3-5B 空间洞察 | DONE（类型占比 / Top20 / 重复候选，纯只读） |
| V3-5C 预览 2.0 | 部分（媒体元数据完成；缩放/旋转/←→/Markdown/JSON 视图待做） |
| V3-4A 键盘与焦点 | 代码 DONE：二维方向键 ✅、弹窗焦点回归（kit 自带，F4 关闭）、面包屑快切 ✅（缓存同级目录浮层）；浮层实机交互观察待补 |
| V3-4B 置顶文件夹 | DONE（0600 JSON、上限 20、损坏降级、侧边栏常用位置） |

### 下次接续：V3 剩余项与交接（2026-11-25）

**V3-4A 键盘与焦点**，建议按 3 步拆，每步单独提交：

1. **弹窗焦点回归（最小、最接近验收）** — `docs/A11Y_AUDIT.md` 的 F4。
   - 目标：`CopySheet` / `RenameSheet` / `PreviewSheet` / `ReceiptSheet` / `DownloadSheet` / `HelpSheet` 在 `Esc` 关闭后把焦点还给打开前的 Pane。
   - 已修的先例：`CommandSearchOverlay` 用 `CommandSearch → None` 转移 + `focus_pane`（提交 `7a06228`），照抄这条路径即可。
   - 验收：`F2 → Esc → Space`、`⌘K → Esc → ⌘K` 全链路不用鼠标。当前 **F2 未选中行时是 no-op**，先确认选中/焦点链路再做结论。
2. **二维方向键** — `session/{pane,reducer}.rs` + `views/file_list/{grid_view,gallery_view}.rs`。
   - `←/→/↑/↓` 按列数换算索引，`Shift+方向` 连续多选，`Enter/Space/F2` 与 List 一致；`session/tests.rs` 补换算与多选测试。
3. **面包屑快切 — DONE（代码与单测，2026-11-25）** — `views/header.rs` 在祖先文字旁增加独立 chevron，文字仍直达跳转；单栏与双栏共用浮层。根层使用已加载的 sidebar remotes，深层只读 `DirListingCache`，空/缺失缓存有诚实文案，100 项上限并显示省略数量，支持 `Esc`/外部点击/Reduce Motion。实机浮层点击与键盘路径仍待观察。

**V3-5C 预览 2.0 交互**（媒体元数据已在 `d0c96c0` 落地，只差 UI）：
- 已确认：GPUI 0.3.12 **没有旋转 transform**，旋转必须走 `sips -r` 生成 `0600` 私有副本（`thumbnail_service` 同款做法），四转回原图不损失质量。
- 纯 helper 可以直接复用上一轮被回退的实现（`clamp_zoom` / `step_index` / `pretty_json` / 净化版 markdown 解析器）：当时它们编译通过、只差接进 `render`。
- 顺序建议：先接 `on_key_down`（⌘+/⌘-/⌘0、←/→）与 `on_scroll`，再接工具栏，最后才是 Markdown/JSON 视图。

**踩过的坑，别重复**：
- `cargo test --workspace` 首跑偶发 1 个失败（多为 `olyvo-catalog-rclone` 的 shim 时序），重跑即过；判断回归前先跑两次。
- 子 agent 容易撞步数上限留半成品：每个任务做完必须自己跑 5 条门禁，**不留编译不过的树**。
- `check_scaffold.py` 的图标按钮规则：`.label(...)` 任意形态算可见文字，`.child(...)` 仅字符串字面量算；新控件照此加 `accessibility_label`。

### V4 Wave 1/2 进度（2026-11-26）

| 任务 | 状态 |
| --- | --- |
| Step 0 — V3-4A Part 2 基线 | DONE（`ef07477`，工作区干净后开工） |
| V4-1A 桌面模块分层 | DONE（`c3fdb7b`；根级条目 36 → 10） |
| V4-1B 三个热点文件拆分 | DONE（`2351134`；command_search/home/catalog_service 拆为目录模块，三个热点最大实现 2302 → 886 行） |
| V4-2A 跨 Crate 工具去重 | DONE（`ce97a1a`；`civil_from_days` 7 → 1，桌面字节格式化统一 `views::format`，`ensure_private_dir` 3 → 1） |
| V4-2B 共享 UI 原语与 Token | DONE（`theme/tokens.rs` + `views/components/`；Home、CommandSearch、Inspector、Transfers、Recent 复用；视图总行数 24448 → 24447，净 −1） |

**量化边界与未完成项**
- 桌面端全局最大实现文件仍为 `store.rs` 1862 行；V4-1B 只拆分指定的三个 2000+ 行热点，因此“全桌面任意实现文件 ≤1200 行”的记分卡目标尚未达成，不能标为已完成。
- `oauth-spike` 为复用 `olyvo-domain` 的纯 std 格式化模块新增一条 workspace path 依赖；未新增第三方依赖。
- 最终门禁：scaffold / fmt / workspace clippy 全绿；workspace tests **976 passed / 3 ignored**；默认 desktop **373 passed / 2 ignored**；`--features keychain-oauth` desktop **390 passed / 2 ignored**。
- 本轮为纯结构与复用性重构，未做 GUI 屏幕观察；不声称视觉或交互已实机验收。
