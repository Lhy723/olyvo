# Changelog

## Unreleased — 2026-11-15 (review fixes and recorded human approvals)

- **Review fixes:** PRODUCT and ROADMAP G5 are now the same 10-item canonical release gate (packaging, Chinese IME and no-destructive conditions included). OAuth child-env wording is consistent: only the short-lived access token is a bearer credential; Google’s public desktop `client_secret` may be present because rclone requires it; Microsoft/Dropbox client secrets and every refresh token never enter the child environment or argv. OneDrive `Files.ReadWrite` and Dropbox `files.content.write` are documented as broad write scopes that technically permit delete/move, with the no-delete/no-move/no-overwrite guarantee enforced by argv/code, not scope. ROADMAP/TASKS OAuth gating, IME vs DnD status, T06 history, `plan-copy`, MD5 capability-only and search action counts are aligned.
- **Recorded 2026-11-15 human approvals:** provider scopes (Google read-only; OneDrive/Dropbox copy-destination write; Google write still unapproved); signed-build/Keychain spike O1 (distribution/MAS still undecided); v1 plain SQLite + `0700`/`0600` + FileVault + opt-in (SQLCipher pending); minimal dependency set; biometrics off; non-macOS OAuth disabled with no plaintext fallback. Still unapproved: Google write, MAS/App Sandbox, SQLCipher, changing biometrics/cross-platform defaults, GPUI Kit 0.9.1, rclone bundling/signing, brand/privacy/domain, telemetry, “keep both”, local-disk location.
- **Docs only; no code changes.** Verification: `python3 scripts/check_scaffold.py` PASS, `cargo fmt --all -- --check` clean, `cargo test --workspace` 73 passed (domain 34, journal 9, rclone 14, desktop 16), `git diff --check` clean, relative links 0 broken, PRODUCT/ROADMAP canonical gate comparison identical.

## Unreleased — 2026-11-15 (product and architecture reset docs, D1/M7)

- **Direction reset:** the project owner chose **B — a search-first multi-cloud workbench** over the surveys' recommended A (cross-cloud mover). ADR-0007 records the decision, the accepted costs (desktop rewrite 25–35 person-days vs 15–20; catalog/OAuth/home/download additional and unestimated; Google restricted-scope verification; index-trust and signed-build dependencies) and the engineering fallback conditions. The decision is not reopened by these docs.
- **Product/design:** rewrote `docs/PRODUCT.md` (B positioning, personas, JTBD, v1 scope, explicit non-goals, release gate, B-vs-A cost) and `docs/DESIGN.md` (single-window IA, Home/Search/Browse/Inspector/Transfer dock, states, density, keyboard map, error/recovery pattern, journey action counts, DnD and IME gates, two panes as an advanced mode).
- **Architecture/security:** rewrote `docs/ARCHITECTURE.md` around the target crates (`domain`, `journal`, `rclone`, `transfer`, `catalog`, `oauth`, `credentials`, `desktop`), with OAuth token, catalog scan/search and transfer lifecycles, per-file manifest/retry, typed errors, session-store ownership and the “UI holds no token” boundary. Rewrote `docs/SECURITY.md` with the Keychain/access-token model, rclone env allowlist and absolute path, catalog privacy (`0700`/`0600`, default off, clear deletes DB/WAL/SHM, SQLCipher gated by an ADR), OAuth approval gate and an honest status for partial-artifact reporting (still not satisfied).
- **Decisions:** added ADR-0007 (direction B), ADR-0008 (keep GPUI Kit, rewrite the shell; rejected Tauri/SwiftUI/egui/Flutter with re-evaluation triggers), ADR-0009 (OAuth + Keychain + short-lived access token; rejected `rclone authorize`, `rclone.conf`, RC), ADR-0010 (FTS5 + application-layer CJK bigram + contentless, opt-in, with the measured unicode61/trigram data) and ADR-0011 (macOS first). Added a separate pending-human-approval list with defaults and impacts.
- **Roadmap/tasks:** rewrote `docs/ROADMAP.md` and `docs/TASKS.md` into verifiable phases (foundation/P0/transfer, catalog/search, OAuth, shell/IA, receipts/download/packaging/QA), with gates G1–G5, dependencies, the four P0s, the CI gap, the data-directory permission gap, T06 folded into C1–C3, and suggested next-wave build missions W1–W6. No upload/delete/move/overwrite/sync is committed.
- **Development/agents:** updated `docs/DEVELOPMENT.md`, `AGENTS.md`, `README.md`, `docs/AGENT_HANDOFF.md` and `docs/SOURCES.md`; marked `schemas/001_init.sql` as historical and added `schemas/README.md` explaining that catalog migrations live in `crates/catalog/migrations/` (002 is design-only). Removed stale claims about credential storage, the retired `jobs.log`, the 0.8.1 pin, “restart recovery”, click-to-open navigation, and future-only index/transfer language.
- **No code changes.** Verification: `python3 scripts/check_scaffold.py` PASS; `cargo test --workspace` 73 passed (domain 34, journal 9, rclone 14, desktop 16) on code baseline `620cef2` in this worktree, with the target directory outside the repo. No GUI was launched and no account was connected in this docs-only change; the target UI, OAuth, catalog and packaging are not implemented and are not claimed as verified.

## 0.1.0 — 2026-11-15 (durable transfer journal, T05b)

- **Crash safety:** a copy run now writes `{"event":"started",…}` to `transfers.jsonl` and fsyncs it **before** the first remote write. If the record cannot be written, the copy does not start (the dialog explains why) — an untracked remote write is no longer possible. The terminal state is journaled as `{"event":"finished",…}` with per-item statuses and verification issues.
- **New crate `olyvo-journal`** (`crates/journal`): append-only JSON journal, platform data-directory resolution (macOS `~/Library/Application Support/Olyvo`, Linux `$XDG_DATA_HOME/olyvo`, Windows `%APPDATA%\Olyvo`), corruption-tolerant loading (broken lines are counted, not fatal), and no GPUI/rclone dependencies.
- **Recovery + retry:** on startup the journal is folded with `olyvo_domain::fold_journal`; a run with a start but no finish is 已中断. A dismissible banner announces interrupted runs, the new 传输记录 dialog lists runs with state/counts and offers 重试, and retrying reopens the normal confirmation dialog for the items that are not confirmed copied. Nothing is retried automatically and the copy path still uses `--ignore-existing`, so a retry can never overwrite.
- **Refuses to trust bad data:** unknown run ids, non-terminal `finished` states, duplicate ids, mismatched item lists, non-cloud paths, traversal item names and recursive destinations are dropped and counted (`已忽略 N 条`), separately from unparseable lines. Journal wire tokens are pinned by a test.
- **CLI:** `olyvo-cli transfers` prints the local journal read-only (records, states, counts, which runs are retryable) — still no write path in the CLI. `settings.txt` moved to the same per-platform data directory.
- **Removed:** the old terminal-only `jobs.log` writer, superseded by `transfers.jsonl`.
- Tests: 73 green with `cargo test --workspace` (domain 34, journal 9, rclone 14, desktop 16). A shell-shim test snapshots the journal file *while* the copy command runs, proving the record exists before the remote write; other tests prove an unwritable or missing journal produces zero adapter calls, and that conflicting items never reach the adapter.
- Verified: `cargo fmt --all -- --check`, `cargo clippy --workspace --all-targets -- -D warnings`, `cargo test --workspace`, `python3 scripts/check_scaffold.py` (now also checks the journal crate boundary); `olyvo-cli transfers` against a mixed-quality journal in an isolated `HOME` (1 已完成, 1 已中断 · 可重试, 1 行无法解析, 1 条内容不可信); the desktop binary boots with an interrupted record and shows an on-screen window (CoreGraphics window list).
- **Not verified:** the new dialog/banner content was not visually inspected — this session has no macOS screen-recording permission, so no screenshot or UI-content claim is made; a human should confirm the 传输记录 dialog, banner and 重试 flow on screen.
- Deferred: hash verification when the backend provides it, an automatic resume queue (intentionally absent), and the transfer-queue UI beyond the record list. T06 (SQLite index + search) was blocked on the human approval gate for local-indexing defaults at the time of this entry. **Update 2026-11-15: the defaults were approved later the same day and T06 is folded into C1–C3 (ADR-0010).**

## 0.1.0 — 2026-11-10 (safe copy execution, T05)

- Copy is now executable: adapter `copy_item` (rclone `copyto`/`copy` with `--ignore-existing`, null stdio, cancellable child), domain `CopyJob` state machine with per-item progress, and a dialog flow (plan → 开始复制 → per-item status → cancel → destination verification → summary).
- Safety: never overwrites (skip), never deletes or moves; conflicting items — files **and folders** — are skipped before any adapter call, so `rclone copy` can never merge a same-name directory's contents; every copy is confirmed in a dialog listing exact source/target/items; jobs are journaled to `~/Library/Application Support/Olyvo/jobs.log` (paths/counts only); destination refresh after completion.
- UI labels updated from read-only to 浏览与复制 / 复制不覆盖 · 不删除.
- Verified: 44 tests green; GUI end-to-end copy, conflict skip (destination unchanged), and mid-copy cancel against disposable remotes.
- Deferred: retry UI, resumable queue across restarts, hash verification.

## 0.1.0 — 2026-11-09 (two-pane explorer + copy plan preview, T03/T04)

- Per-pane back/forward history (Alt-Left/Alt-Right, header chevrons) with correct semantics: refresh and breadcrumb re-clicks do not add steps; history buttons carry accessibility labels and the help dialog documents the shortcuts.
- Two-pane explorer: independent left/right panes with their own path, table, filter and selection; resizable split; active-pane border and click activation; sidebar opens remotes in the active pane; Enter/Backspace/Cmd-R act on the active pane; Cmd-1/Cmd-2 switch panes.
- Per-pane live filter (case-insensitive, keeps sort order) and 10,000-entry delegate tests; details panel shows the selected entry's metadata and a 复制到另一栏 action; help dialog lists shortcuts.
- T04 copy plan preview: domain `CopyPreview` (exact-name conflicts, counts, totals, Skip policy, same/recursive rejection, 5 tests) and a 复制计划（预览） dialog that inspects the destination via `list_directory` and shows conflicts + explicit read-only notice. No write path exists.
- Fixed during on-screen verification: pane activation stealing focus from the filter input, details panel overflow, gpui `test` macro shadowing in unit tests.
- Verified: fmt/clippy `-D warnings`/28 tests/scaffold green; GUI: two panes, filtering, details, copy-plan conflict warning, help, keyboard navigation, empty states.

## 0.1.0 — 2026-11-09 (settings dialog)

- Added a 设置 dialog (GPUI Kit Dialog, opened from the toolbar gear): light/dark theme switching applied instantly and persisted to `~/Library/Application Support/Olyvo/settings.txt`, rclone environment summary (version, configured remote count) with a 重新检测 action, and an about/read-only policy note.
- Verified on screen: dialog opens, dark mode repaints the whole window, and the choice survives an app restart; fmt/clippy `-D warnings`/20 tests green.

## 0.1.0 — 2026-11-09 (UI rebuilt on GPUI Kit components)

- Rewrote `apps/desktop/src/main.rs` from hand-rolled divs/hex colors into GPUI Kit components: Sidebar for remotes, DataTable for the file list (virtual scrolling, sortable columns, row selection, double-click activation, keyboard navigation), Alert + Spinner for onboarding states, StatusBar footer, Icon/Button throughout.
- All colors now come from `cx.theme()` tokens; persistent UI text uses `SharedString`; element IDs derive from domain values (remote names, path segments).
- Keyboard commands are typed Actions with key bindings: Enter opens the selected directory, Backspace goes up, Cmd/Ctrl-R refreshes; row activation flows through `TableEvent::DoubleClickedRow`.
- Friendly timestamps (`2026-11-09 15:52`) instead of raw ISO strings; empty directories show 此文件夹为空.
- Fixes found during on-screen verification: multiple `render_*` calls holding `&mut Context` (borrow conflict) resolved by inline chaining; scroll container needs a stateful id; `cx.activate(true)` added so the window actually appears when launched from a terminal/bare binary.
- Verified on screen (macOS): Ready browsing with table columns/icons/sorting, double-click navigation, breadcrumb jumps, Enter/Backspace, empty folder, and all three onboarding panels (missing rclone, broken rclone, no remotes). fmt/clippy `-D warnings`/20 tests/scaffold check green.

## 0.1.0 — 2026-11-09 (GPUI Kit 0.9.0)

- Upgraded the pinned GPUI Kit from `=0.8.1` to `=0.9.0` (GPUI snapshot 0.3.10 → 0.3.11, gpui-component/base 0.9.0). Release notes list one breaking change — public theme structs are now `#[non_exhaustive]` — which this codebase does not use; the upgrade required zero source changes.
- Verified: workspace compiles, 20 tests pass, clippy `-D warnings` and rustfmt clean, and the 0.9.0 build boots a native window. On-screen re-observation of the browse/onboarding flows on 0.9.0 is still pending.
- Docs updated to the new pin: AGENTS.md, README, ARCHITECTURE, DEVELOPMENT, SECURITY, SOURCES, DECISIONS (ADR-0001 update note).

## 0.1.0 — 2026-11-08 (T01 + T02: navigation and onboarding)

- T01: double-click navigation, clickable breadcrumb from new `CloudPath::segments()`, keyboard navigation (↑/↓/Enter/Escape/Backspace) with a tab-stop file list, row selection highlight; 6 new domain tests (4 initial + 2 from review).
- T02: `RcloneClient::probe()` environment detection (`RcloneStatus`/`RcloneProbe`), desktop `ConnectState` onboarding flow (rclone missing / broken / no remotes / ready) with actionable Chinese guidance and no config exposure, listing failures keep browse position with inline retry; `olyvo-cli doctor` rewritten on probe with exit-code semantics; 5 new adapter tests (3 classification + 2 temp-script Ready arms).
- Independent code review findings fixed: accessibility regression (rows re-exposed as AX buttons with labels and click actions), listing-failure escalation (no longer masquerades as revoked credentials), keyboard navigation reachable via Tab, `segments()` empty-component handling, doctor language consistency.
- Verified: fmt/clippy `-D warnings`/20 tests (domain 11 + rclone 9)/checks green; GUI observed for ready-state browsing, selection, double-click, breadcrumb, keyboard nav; onboarding panels pending on-screen observation. Known deferred: keyboard selection scroll-into-view and shared generation counter (T03), Finder-launch PATH for rclone (T07).

## 0.1.0 — 2026-11-08 (T00 scaffold verified on macOS)

- Verified first real build with rustc/cargo 1.99.1: `scripts/check_scaffold.py`, `cargo fmt --all -- --check`, `cargo test -p olyvo-domain -p olyvo-rclone` (9 tests), `cargo clippy --workspace --all-targets -- -D warnings`, `cargo check -p olyvo-desktop` all green.
- Fixed formatting drift (`cargo fmt --all`), removed an unused `ButtonVariants` import and collapsed a nested `if` in `apps/desktop/src/main.rs` for clippy `-D warnings`.
- Committed resolved `Cargo.lock` for reproducible application builds.
- GUI verified on-screen: actionable empty state, remote detection, read-only root/subfolder browsing and back navigation against a disposable local `alias` remote defined through `RCLONE_CONFIG_*` env vars (no `rclone.conf` modified, no credentials involved).

## 0.1.0 — 2026-11-08 (bootstrap, unverified build)

- Added GPUI Kit 0.8.1 desktop source with asynchronous read-only rclone remote/directory browsing.
- Added read-only CLI with `doctor`, `remotes`, `ls`, `plan-copy`.
- Added transport-neutral paths, transfer state machine and unit tests.
- Added security, product, architecture and agent development documentation.
- Added starter CI, SQL schema, JSON fixture and scaffold consistency checker.
- Compilation and GUI runtime verification pending on a Rust-enabled machine.
