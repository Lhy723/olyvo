# Changelog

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
