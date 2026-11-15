# Agent-ready task queue

> Agents: choose **one** task at a time. Only mark done with commands/screenshots verifying acceptance. Default branch remains safe/read-only.

## T00 — Verify scaffold (highest priority, unblocked)

**Acceptance:** Mac compiles and opens GPUI window; `cargo test -p olyvo-domain -p olyvo-rclone` passes; CLI `doctor` gives actionable error without rclone; real test remote browses files; CI formatting/checks green. Fix only compatibility and boot bugs. **No mutation operations.**

**Verification (2026-11-08, macOS 27.2.0 arm64, rustc/cargo 1.99.1, rclone 1.76.0):** local equivalents of the CI checks green; CI workflow itself unverified until the repo gains a remote. `cargo fmt --all -- --check` green (after `cargo fmt --all`); tests 5 (domain) + 4 (rclone) pass; `cargo clippy --workspace --all-targets -- -D warnings` green after removing an unused `ButtonVariants` import and collapsing one `if let`/`if` in `apps/desktop/src/main.rs`; `cargo check -p olyvo-desktop` green; `scripts/check_scaffold.py` PASS. GUI verified on screen: empty state with actionable message, disposable `alias` remote (defined via `RCLONE_CONFIG_*` env vars, no `rclone.conf` change) detected, root listing, descend into subfolder and back all work read-only. `cargo run -p olyvo-cli -- doctor` reports "rclone executable not found; install rclone >= 1.76.0" when rclone is absent from PATH. Remaining third-party note: `block v0.1.6` future-incompat warning inside the gpui dependency tree (not our code).

## T01 — Double-click navigation + breadcrumb (blocked by T00)

**Acceptance:** single click selects file/folder, double click opens folder, breadcrumb and back work; keyboard navigation; loading state doesn't block UI; staleness guard prevents wrong folder results; tests for path traversal.

**Verification (2026-11-08/09, macOS 27.2.0 arm64):** implemented in `apps/desktop/src/main.rs` — now rebuilt on GPUI Kit components (DataTable + Sidebar + Alert + StatusBar + theme tokens), see the 2026-11-09 UI entry in CHANGELOG. Observed on screen against a disposable env-var `alias` remote: single click selects a row, double click enters a folder exactly once (`TableEvent::DoubleClickedRow`), breadcrumb segments jump to ancestors, 上一级 works, Enter opens the selected directory, Backspace goes up, Cmd-R refreshes, size sorting toggles asc/desc, empty directories show 此文件夹为空, and AX exposes the table with rows/cells/sort buttons. `crates/domain/src/lib.rs` provides `CloudPath::segments()` with 6 tests incl. traversal round-trip and empty-component handling. Known deferred: the shared generation counter lets 刷新云盘 drop an in-flight listing (pre-existing, noted for T03); keyboard selection scroll-into-view is now handled by DataTable.

## T02 — Guided read-only remote onboarding (blocked by T00)

**Acceptance:** app detects rclone binary and existing remotes; connect screen explains `rclone config` and guides user without exposing config contents; handle missing executable, revoked credentials, empty account list.

**Verification (2026-11-08/09, macOS 27.2.0 arm64):** adapter gained `RcloneClient::probe()` / `RcloneStatus` / `RcloneProbe` with 9 unit tests incl. Ready-with-remotes and Ready-with-empty-remotes arms (temp-script shims, deterministic on macOS ARM). Desktop gained a `ConnectState` onboarding flow (Probing / Ready / MissingRclone / RcloneBroken / NoRemotes) built from Alert/Spinner/Button components with Chinese guidance, retry buttons, and no config/stderr exposure; listing failures keep the browse position with an inline actionable status + 重试 instead of the credentials panel (review fix). `olyvo-cli doctor` rewritten on probe: Ready → exit 0 (+ next step at 0 remotes), ExecutableMissing / CommandFailed → actionable Chinese + exit 1 — verified in four environments (with remotes, zero remotes, rclone absent, fake failing binary). GUI observed on screen for all three guidance panels: MissingRclone (install steps + command chips), RcloneBroken (exit code + rclone config guidance), NoRemotes (backend list + config explanation); the Ready state was observed with a live probe. Review findings fixed before commit: file rows expose `Role::Button` + aria labels + AX click (superseded by the DataTable rewrite, which exposes native table/row/cell semantics), the file list is reachable by keyboard, and doctor output is fully Chinese.

## T03 — Two-pane file explorer (blocked by T01)

**Acceptance:** independent pane histories, keyboard focus, list virtualization for 10k synthetic entries, sorting, item selection; no data mutations; screenshot QA.

**Verification (2026-11-09, macOS 27.2.0 arm64):** implemented as `OlyvoApp` (app.rs) hosting two `ExplorerPane` entities (explorer.rs) inside a resizable split, plus a fixed details column. Each pane keeps its own path, table, filter text, selection and listing generation; the active pane is marked with a primary border and receives Enter/Backspace/Cmd-R; Cmd-1/Cmd-2 switch panes; the sidebar opens remotes in the active pane; each pane has a live case-insensitive filter that preserves the applied sort. `FileTableDelegate` tests cover filtering and name/size sorting over 10,000 synthetic entries; DataTable provides virtualized rendering. Observed on screen: independent histories (source `olyvotest:`, destination `olyvodest:`), per-pane back/forward stacks (Alt-Left/Alt-Right, header chevrons disabled when empty), filter typing narrowing to 1/3 items, selection driving the details panel, keyboard Enter/Backspace navigation, empty-destination placeholder. No mutations.

## T04 — Copy plan preview & risk engine (blocked by T03)

**Acceptance:** preview from 2 remotes, exact source/target, conflict/no-overwrite default, estimated cost and capabilities; no writing. Unit and property tests for safe path/recursive transfer.

**Verification (2026-11-09, macOS 27.2.0 arm64):** domain gained `CopyPreview`/`CopyPreviewItem`/`OverwritePolicy::Skip` with validation through `CopyPlan::new` (same source/destination and recursive destinations rejected), exact-name conflict detection, file/folder counts and byte totals; 6 deterministic tests including a property-style sweep over 4 sources × 4 item sets × 5 destinations that asserts: recursive destinations (pane-level and inside any selected folder) are always rejected with `RecursiveCopy` and nothing else is, conflicts are exactly the items present in the destination listing, totals are `Some(sum)` iff every file size is known and no folder is selected, and counts match the item list. The desktop 复制到另一栏 action opens a 复制计划（预览） dialog that lists the destination through `list_directory`, shows 源/目标, counts, total size, the exact 复制项目 paths, a warning listing conflicting names with 默认跳过同名文件（不会覆盖）, and an explicit 仅预览：不会写入、覆盖或删除任何云端数据 note. Observed on screen with two disposable `alias` remotes: preview of `olyvotest:readme.txt → olyvodest:` reported the existing `readme.txt` conflict and the Skip policy, and a folder preview showed 大小未知. Capability flags remain a future model (ProviderCapabilities). No write command exists in the adapter or UI.

## T05 — Safe copy worker MVP (blocked by T04; human security approval REQUIRED)

**Acceptance:** user explicitly approves; durable queue journal; copy only; verification, retries, cancellation with partial artifact details; interruption and collision fixture tests; no implicit delete; end-to-end test against disposable isolated remotes.

**Verification (2026-11-10, macOS 27.2.0 arm64):** implemented as a copy-only worker. Adapter `copy_item` runs `rclone copyto` (files) / `copy` (folders) with `--ignore-existing --stats=0`, null stdio (no output exposure), 100 ms cancellation polling that kills and reaps the child; unit tests assert the exact argument vector (copyto/copy, both remote args, `--ignore-existing`, no sync/delete/move), failure exit codes, pre-cancelled requests, and missing executables. Domain `CopyJob` reuses `TransferState` (Draft→AwaitingApproval→Queued→Running→Verifying→Completed, plus Failed/Cancelled), tracks per-item status and progress, validates destinations through `CopyPreview`, and has 6 deterministic tests. The desktop flow: plan dialog (exact source/target/items, conflicts, 默认跳过) → 开始复制 → per-item status and N/M progress → cancellation (取消复制) → destination listing verification (presence/kind/known sizes) → terminal summary. Journal appends to `~/Library/Application Support/Olyvo/jobs.log` (timestamp, paths, counts, state; no contents/credentials). Observed end-to-end on screen with two disposable `alias` remotes: a new file was copied (destination pane refreshed, 10 B on disk, journal `state=Completed`); an existing same-name file was skipped (destination byte-for-byte unchanged, journal `skipped=1`); an existing same-name **folder** was skipped before any adapter call (destination folder kept only its original file, no contents merged — `rclone copy` would otherwise merge); a slow copy was cancelled mid-flight (job `state=Cancelled`, no destination file, item left 待处理). No delete/move/overwrite command exists in the adapter or UI. Deferred then and now resolved in T05b: the journal only recorded outcomes at the terminal state and there was no retry UI. Still deferred: hash verification when the backend provides it.

## T05b — Durable transfer journal, interruption recovery and retry (blocked by T05)

**Acceptance:** a `started` record is flushed to disk before the first remote write and a journal failure prevents the write; the terminal outcome is journaled; a restarted app lists interrupted runs and explains them; retry reopens the confirmation dialog and never overwrites; corrupt or untrustworthy journal lines are counted, not trusted; the CLI can read the journal; tests cover ordering, format and recovery.

**Verification (2026-11-15, macOS 27.2.0 arm64, rustc/cargo 1.99.1, rclone 1.76.0):** new `crates/journal` (`olyvo-journal`, no GPUI/rclone) owns `transfers.jsonl` in the per-user data directory; domain gained `JournalEvent`/`JournalItem`/`CopyRecord`/`fold_journal` with defensive validation (unknown id, non-terminal state, duplicate id, item-list mismatch, non-cloud path, traversal item name, recursive destination all dropped and counted) and a pinned wire-format test. Desktop `run_copy` writes and `sync_data`s the started record before the first adapter call and returns a `journal_error` instead of copying when it cannot; the terminal outcome is journaled in `finish_terminal`; the 传输记录 dialog lists runs with state/counts and offers 重试 for non-completed runs, which reopens the normal confirmation dialog with the non-copied items; a dismissible banner announces interrupted runs at startup; `olyvo-cli transfers` prints the same journal read-only; `settings.txt` now shares the platform data directory.

Tests: 73 total green (`cargo test --workspace`) — domain 34 (8 new journal tests), journal 9, rclone 14, desktop 16 (including a shell-shim test that snapshots the journal file *while* the copy command runs, proving the record exists before the remote write, and tests that an unwritable/missing journal produces zero adapter calls). A mixed-quality journal in an isolated `HOME` produced `olyvo-cli transfers`: 1 已完成, 1 已中断 · 可重试, 1 行无法解析, 1 条内容不可信. The desktop binary boots with an interrupted record present and shows an on-screen window (verified via the CoreGraphics window list); **the new dialog/banner content was not visually observed in this session** because the harness lacks macOS screen-recording permission.

Deferred: hash verification, automatic resume across restarts (deliberate — retry always re-confirms), and a transfer-queue UI beyond the record list.

## T06 — SQLite catalog and unified search (unblocked 2026-11-15; approval recorded)

**Acceptance:** opt-in index of only filename metadata, provider + path, timestamps, bounded refresh; FTS5 queries; account disconnect cleanup; stale result indicators and no leak of contents.

**Approval (2026-11-15, project owner):** proceed with the default data-retention design — indexing **off by default**, filename metadata only (name, provider, path, kind, size, modified time), local SQLite database, one-click 清除索引, and an ADR recording the privacy/encryption tradeoff before implementation. Do not index file contents. Do not turn indexing on for a user without an explicit action.

## T07 — Packaging, signing, QA (blocked by T05)

**Acceptance:** signed notarized Mac build, Windows+Linux builds, clean uninstall, no credentials included, license inventory, test upgrade/rollback. Human approval for telemetry.

## Human approval gates

- OAuth permissions and user account access patterns.
- Any destructive operation, copy overwrite behavior, move/source cleanup.
- Data retention/indexing/telemetry defaults (blocks T06) — **approved 2026-11-15** for the default design above; still requires an ADR before implementation, and any telemetry remains unapproved.
- Release branding, trademark, commercial licensing and signing.
