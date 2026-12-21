# Experience direction — Olyvo

Target: **calm, native, search-first**. Not an FTP client with a cloud icon, and not a second Finder. The window has one job: help the user find a file across accounts and act on it safely.

Status: design contract for v1, reset 2026-11-15; refreshed 2026-11-17 after S7a/M44, S7b/M45 and S7c/M46 merged on main `82482d6`. W5A/M11 merged the single-window shell (sidebar routes, 44 px toolbar, Browse on the Kit DataTable, optional inspector, two-pane advanced toggle, window geometry/route restore); W3 added an app-owned `TransferService` with per-item progress and a live dock, and the copy dialog is now approval-only; U5/M28 merged the dock's capability-derived receipt/failure dialog and wired W4D's non-destructive `mkdir` for planned empty directories; C3/U3 added the Home/Search/Recent surfaces: a shared search field, a privacy CTA, index status with scan/cancel/disable/clear, and grouped results with 150 ms debounce and live-list revalidation. C5/M29 added a read-only `recent_files` query, now consumed by M32 on Home/Recent as an index snapshot separate from journal copy records; O5/M31 added the Accounts/onboarding route with labelled mock gateways; W4E/M33 added a read-only adapter capability probe whose desktop consumption is M35. S7a/M44 added the typed backend catalog, S7b/M45 the universal Add Cloud form, and S7c/M46 the app-owned config sink and config-aware Browse. **On-screen evidence:** on 2026-11-17 the accounts entry, full backend list, `webdav` search, WebDAV schema form and safety/target notices were observed; the older dock/onboarding/Recent/table observations remain limited to the collapsed dock's presence. Expand/cancel/retry/receipt, a real-credential write → Browse flow, and the rest of the layout below remain unverified, so it is a target description, not a claim about the current build.

## Principles

1. **Search is the front door.** The home screen leads with a search field, recent files and account state — not with two empty panes.
2. **One window, one place.** Navigation changes the main content; it never opens a second window or a modal that blocks the task.
3. **The transfer is not a dialog.** It is a dock at the bottom, visible across navigation, collapsible, and never owns the task state.
4. **Density over decoration.** Compact rows, visible paths, few chrome elements. Brand comes from spacing, type and restrained color, not from a navy wash.
5. **Progressive disclosure.** Raw remote names, rclone versions, MIME/charset, journal paths and exit codes live in settings/diagnostics or tooltips, not in the main surface.
6. **Honest state.** Loading, stale, partial, offline, cancelling and verifying are distinct states, each with its own copy. No 100% before verification.
7. **Keyboard and pointer are peers.** Every command has a keyboard path; drag and drop is an enhancement gated by a spike (see “Drag and drop”).
8. **Recovery is a first-class screen.** Interruptions, auth failures and quota errors are surfaced on first paint with a next action, not buried in logs.

## Window anatomy

Implemented Option A (**Arc Floating Canvas**, 2026-11-20):

```
┌────────────────────────────────────────────────────────────────────────────────┐
│ Sidebar 220 (vibrant, ⌘\) │ 8px inset canvas around 12px-rounded card(s)       │
│  [traffic lights]  [⌘\]   │ ┌────────────────────────────────────────────────┐ │
│  [⌘K 搜索云端文件…]       │ │ Header 44: ‹ ›  breadcrumbs  [⌘F] [⌘R] [◫] [⌘I]│ │
│  我的云盘             [+] │ ├──────────────────────────────────┬─────────────┤ │
│    Drive  ●               │ │ WorkspaceView (Browse / Recent / │ Inspector   │ │
│    NAS    ●               │ │ Transfers) or ArcMD Split-Card   │ 280 px      │ │
│  视图                     │ │ Dual Pane (10px vibrant gap +    │ (optional,  │ │
│    最近文件               │ │ 40px per-pane headers)           │  ⌘I)        │ │
│    传输历史  2            │ │                    ┌─────────────┴───────────┐ │ │
│  + 添加网盘          [⚙]  │ │                    │ Floating TransferPill   │ │ │
└───────────────────────────┴─┴────────────────────┴─────────────────────────┴─┴─┘
```

- **Sidebar 220 px (translucent vibrant canvas, collapsible via `⌘\`):** macOS traffic-light clearance + drag region, `⌘K` search pill (`CommandSearchOverlay`), `"我的云盘"` (`[+]` suffix opens `AddCloudSheet`; each remote renders an honest `ProbeStatus` dot — green only after live probe/listing), `"视图"` (`最近文件`, `传输历史` with active badge), a collapsible `"智能视图"` submenu (explicitly saved queries; click reopens ⌘K, per-row accessible delete), and single-line bottom `+ 添加网盘` / `⚙` (`SettingsSheet`).
- **Workspace Header 44 px (unified inside floating card; or 40 px per-pane cards in Dual Pane):** traffic-light clearance & expand toggle when sidebar is collapsed, back/forward history, friendly clickable breadcrumbs (middle-elided on deep paths), collapsible `⌘F` folder filter pill, bounded-spin `⌘R` refresh, Dual-Pane toggle, and `⌘I` Inspector toggle.
- **Main surface:** Welcome Gate (only when 0 remotes exist or `rclone` is missing/broken), `FileListView` (`uniform_list` virtualized list with `36px`/`28px` `RowDensity`, `250ms` hover dwell micro-actions, `300ms` delayed spinner, middle-truncated names, tabular figures), ArcMD Split-Card Dual Pane (`10px` vibrant gap + hover pill splitter clamping against `320px` min card width, double-click resets `0.5`), `RecentView`, or `TransfersView`.
- **Inspector 280 px:** closed by default; opens via `⌘I` or row inspect action; human summary card, conservative M35 capability/verification note, primary actions (`下载并用默认应用打开`, `复制到…`, `复制云端路径`), and collapsible `技术信息`.
- **Floating TransferPill (`TransferPillView`):** bottom-right `36px` capsule ↔ `380px` expanded card (never a blocking modal; hidden when idle with no unseen/interrupted runs); opens `ReceiptSheet`, `CopySheet` retry, or `TransfersView`.
- **Modal Sheets:** `CommandSearchOverlay` (`640px` `⌘K` spotlight with IME `SearchFocusGuard`), `CopySheet` (2-step PickDestination → PlanAndApprove; dual-pane prefills opposite pane, search/recent always starts at Step 1), `ReceiptSheet`, `DownloadSheet`, `AddCloudSheet` (3 tabs: OAuth / 71-protocol Universal Rclone / Connected & Rollback), `SettingsSheet`, and `HelpSheet` (`⌘/`).

Window minimum 960×600; default 1180×760. Sidebar collapsed state, row density, last remote, and window size/route persist in `0600` `window.txt`.

## Routes and states

| Route | Content | States to design |
| --- | --- | --- |
| **Onboarding** | Provider cards, permission explanation, browser hand-off, success/failure | First run, no accounts, keychain unavailable, rclone missing, provider denied, scope missing, network failure |
| **Home** | Large search field, recent files, account cards, “continue where you left off” | Empty (no accounts), ready, recently used missing, index off, index partial |
| **Search** | Query field, grouped results per account, stale/partial banner, result actions | Typing/debouncing, searching, no results, index off, index stale, index error, result vanished |
| **Browse** | Breadcrumbs, table (name/size/modified), multi-select, filter, sort, empty folder | Loading skeleton, ready, empty, filter-empty, permission/auth error, provider error, disconnected account |
| **Transfers** | Running, interrupted, completed, failed runs; retry/clear/details | Empty, running, cancelling, verifying, interrupted, failed, partially verified |
| **Settings** | Accounts, indexing/privacy, appearance, diagnostics, about | Index off/on, clear confirmation, keychain unavailable, rclone version, export running |
| **Inspector** | Selected file metadata and actions | No selection (closed), file, folder, multiple selection, unknown size/type |
| **Recovery** | Interrupted-run banner, auth-needed card, quota/network error panel | One run, several runs, retry in progress, retry failed |
| **Two-pane mode** | Source and destination panes, per-pane history/selection | Active pane, no destination, recursive-copy rejection, conflict |

### Home

Search field (autofocus), a short privacy line (“Searches filenames only; indexing is off until you enable it.”), recent files (up to 20, grouped by day), and account cards. Account cards show provider, display name, live status and last probe time; “Add account” is the primary action. If there are no accounts, the empty state explains OAuth and the import alternative in one sentence each.

**Implemented (C3/U3/M26):** Home renders the shared search field (Cmd-K from any route), a privacy CTA when the index is off, index status with scan/cancel/disable/clear, per-account index cards (status, entry count, persisted scan-error reason) and the recent copy list (3 here, 50 on Recent). Home search feedback covers searching/empty/error with retry, and links to the grouped results on Search. M32 consumes C5's read-only `recent_files` query on Home (3 rows) and Recent (up to 20/day): index-backed recent files appear in a separate group with `truncated`/`partial`/`stale` notices, refresh and loading/error/empty states, alongside real local journal copy records. The profile/continue card is not built, and the surface was not observed on screen.

### Search

- Query results are grouped by account, not interleaved. Each group shows the account name and how many rows it owns in the fetched candidate window (“N in the first 500”), plus up to 50 displayed rows; never a fake global count.
- Each row: filename (middle-truncated with tooltip), parent path, size, modified time, and state badges (`indexed 3h ago`, `possibly stale`).
- A stale/partial banner appears when the account's last complete scan is older than 7 days, the scan was partial, or the index is off. It offers “Rescan account” and “Why?”. **Implemented (C3/U3/M26):** the Search route shows stale, partial and truncated alerts; an off index shows the privacy CTA instead of running a query; scan errors surface the persisted reason on the account card and in the global index status.
- Actions: open/download, show in folder (locate), copy to…, copy path. All actions revalidate the entry against a live listing first; if it changed, show “This file changed since it was indexed” and refresh the row.
- A query shorter than 2 characters for CJK, or a pure-symbol query, may use a bounded `LIKE` fallback; the UI shows “searching” without pretending the FTS index answered.

**Implemented (C3/U3/M26):** results are grouped by account with a 50-row cap per group and explicit truncated/stale/partial notices; the query is debounced 150 ms and previous requests are cancelled by request id; `show in browse` re-lists the parent folder and selects the name only from that live listing; `copy` re-lists first and builds the transfer request from the live entry before W3's approval dialog; `copy path` is clipboard-only. Open/download (R2) is not implemented; M32 wired C5's read-only `recent_files` into Home/Recent with live parent revalidation before reveal/copy. Read-only search snapshots remain available during a scan through the separate query worker. **V6-5A:** an explicit “保存为智能视图” button stores the current query/filter string in the private local saved-search list; the sidebar reopens the same ⌘K query path. Normal search history remains memory-only.

### Browse

- Breadcrumbs show the account and path; the account name uses the friendly display name, raw remote name in the tooltip.
- Columns: name (flexible), size (right-aligned, folder shows “—”), modified (right-aligned). Maximum three columns. Modification time is sortable; folders sort first by default (user can change).
- Multi-select with click, Cmd-click and Shift-range; keyboard selection and type-ahead. Selection survives pane switches; only the active pane owns keyboard focus.
- Row height: 28 px compact / 36 px comfortable; header 28 px. At least 12 rows visible at 720 px height.
- Empty folder: “This folder is empty” + Refresh. No filter box when the folder cannot be filtered usefully.
- Errors keep the current path and selection, and offer Retry / Re-authorize / Choose another account as appropriate.

### Inspector

Name, human-readable type (“PDF document”, “Folder”, “Image”), size, modified time, account and path, provider, and actions (Open, Download, Copy to…, Copy path). Raw MIME/charset and ids collapse under “Technical info”. No inspector when nothing is selected.

### Transfer dock and receipt

- Each run row: source → destination, state chip, progress bar, bytes copied/total when known, speed/ETA when available, and item count. If byte-level progress is unavailable, show an indeterminate bar plus per-item counts — never a fake percentage.
- Running rows offer Cancel; queued rows beyond the first waiting position also offer an icon-only “优先执行” action that moves the task to the waiting-queue front without interrupting the running task. Interrupted/failed rows offer Retry and Details; completed rows offer Show in destination and Receipt.
- Cancel shows “Cancelling…” until the child process is reaped, then “Cancelled”. It never claims cancellation earlier.
- Receipt: per-item status (`copied — unverified`, `verified — size`, `verified — SHA-256`, `skipped — same name`, `failed — reason`), verification method per provider capability, and partial-artifact notes. “Copied” and “verified” are distinct words and distinct colors.
- The dock is not a modal. Browsing, search and settings remain usable during a copy.

**Implemented (U5/M28, `12df70e`):** dock rows carry run state, per-item progress and a receipt dialog sourced from the final manifest via the domain `TransferReceipt`; the receipt lists per-item verification labels, partial artifacts and unstarted/failed rows, never shows 100% for an incomplete run, and only labels a copy `verified — SHA-256` when the backend advertised that capability. The unified failure panel answers what happened, what state was preserved and what to try next, and is shared with Search action errors; retry is offered only when safe and always reopens the approval dialog. Planned empty directories are created through W4D's non-destructive `rclone mkdir` and receipted as unverified. Local journal failures are shown in the dock rather than as an empty success history. **GUI evidence is limited to the collapsed dock's presence**; expand/cancel/retry/receipt interactions, onboarding, Recent and real-provider hash probing remain unverified. W4E/M33 added the adapter probe; M35 must consume it in the desktop.

### Onboarding (`AddCloudView` / Quick OAuth)

1. On the 云盘管理 page choose `添加云盘` and a provider: Google Drive (default `drive`, with explicit `drive.file` / `drive.readonly` choices), OneDrive, or Dropbox; or configure any installed backend under “全部协议” / manage existing rclone remotes under “已连接”.
2. Explain before the browser opens (ADR-0013): what Olyvo will read, copy-only write boundaries (`copy`/`copyto --ignore-existing`, `mkdir` only; no delete/move/overwrite/`sync`), optional custom remote/label/client ID, and that credentials persist in Olyvo's cross-platform `0600` app-owned `rclone.conf` (macOS `Application Support` / Windows `%APPDATA%`, FileVault / BitLocker recommended, never touching user `~/.config/rclone/rclone.conf`, zero per-launch password prompts).
3. Run controlled `rclone --config= authorize` (system browser); show a waiting state with “取消授权” (kills & reaps child immediately).
4. On return: backup existing `0600` config, write/update non-interactively, verify via live `lsjson` probe (`ProbeStatus`), and surface an immediate “立即浏览该云盘” action or rollback cleanly on failure.
5. Re-authorization for existing app-owned OAuth remotes is accessible directly from “已连接与回滚”.

The terminal `rclone config` path remains available as an import fallback, but it must not be the first-run primary path. **Implemented 2026-11-17 (S7a/M44, S7b/M45, S7c/M46):** Accounts also exposes a universal Add Cloud form built from the installed rclone's full backend schema (71 backends on this machine), with search/grouping, schema-driven fields, remote-name validation, masked secrets, a pre-write confirmation that names the app-owned target and explains plaintext/argv/`ps`/backup risks, and opt-in full-command display/copy. Writing targets only `~/Library/Application Support/Olyvo/rclone.conf` with `0600`/`0700`, immutable generation backups and rollback; live probe gates “connected”. GUI observed: entry, full list, `webdav` search, WebDAV form and notices. Not observed: a full real-credential write → Browse flow. Managed OAuth first-run still uses the labelled mock gateways (real OAuth/Keychain BLOCKED `-34018`); config-based remotes are separate from Olyvo-managed accounts. Command blocks that are shown are copyable with an explicit exposure warning.

## Key journeys and action counts

Action = a deliberate click/keypress that changes state, excluding typing the query or the browser's consent page.

| Journey | Steps | Count |
| --- | --- | --- |
| Find a file by name — click | Cmd-K → type → click result | 2 (including the search open) |
| Find a file by name — keyboard | Cmd-K → type → ↓ → Enter | 3 (including the search open) |
| Open a found file | search → select → Enter (downloads to temp, opens default app) | 1 after selection |
| Copy a search result | select → Copy to… → choose recent target or picker → confirm preview | 4 |
| Copy from Browse | select (multi) → Copy to… → confirm preview | 3 |
| Copy to the other pane (two-pane mode) | select → drag (spike-gated) or Cmd-C → Cmd-V → confirm | 2–3 |
| Connect a second account | Add account → choose provider → browser consent → return | 3 in-app + browser consent |
| Resume after interruption | banner (visible) → Details → Retry → confirm | 3 clicks after launch |
| Clear the index | Settings → Indexing → Clear → confirm | 4 (including opening Settings) |

These counts are design targets; they must be validated by usability testing, not asserted in release notes. The search-copy path is intentionally one action longer than browse-copy because destination choice is explicit.

## Density and layout

- Sidebar 220 px; main content min 480 px; inspector 300 px only when open; two-pane min 320 px per pane.
- Row heights 28/36 px; header 28 px; toolbar 44 px; status bar 24 px; dock 36 collapsed / 200–320 expanded.
- Type: 13 px body, 11 px metadata, two sizes per row at most; tabular figures for sizes and times; monospace only for diagnostic paths.
- Settings hierarchy: page title 1.5 rem / 1.3 / medium, section labels 0.8125 rem muted, item titles 0.875 rem on filled group cards; all three scale with the interface font-size preference. Long per-item explanations stay hidden in the page help tooltip; sidebar categories use short labels. Chinese fallback is PingFang SC first on macOS, Noto Sans SC / Source Han Sans SC where installed, and Microsoft YaHei UI / Microsoft YaHei on Windows.
- Sizes: one decimal + unit; times: `MM-DD HH:mm` this year, `YYYY-MM-DD` otherwise; folders show “—” for size.
- Every surface has one primary button. Accent color only for primary actions, focus and progress. Amber for conflicts, red for failure/cancel, green only for verified.
- Follow the system appearance by default (light/dark), with a manual override. Use semantic theme tokens from `cx.theme()`; no hardcoded hex values in UI code. A teal accent token is the brand action color; it must not be used for status.
- Motion 120–160 ms ease-out; respect Reduce Motion; no decorative gradients or glow.
- Contrast ≥4.5:1 for body text; focus ring 2 px and always visible; color is never the only state indicator.

**Implementation status (2026-11-19):** the shared dimensions, the tabular-figure helper, the common card surface and the single empty-state primitive live in `apps/desktop/src/design.rs`; the app-owned theme tuning keeps the 34 px custom title bar aligned with macOS traffic lights (it is intentionally *not* raised to a 48 px Windows-style bar) and re-applies after light/dark switches. Home/Search use a centered, bounded search field. The teal brand accent from this section is now installed on the primary-action tokens: dark mode uses a light teal `#22d3ee` with a lifted charcoal background (`#27272a`) instead of the Kit default near-black + near-white button; light mode uses a darker teal `#0e7490` for ≥4.5:1 contrast. Brand hex values live only in the centralized `design.rs` token layer, never in a view. Page content no longer repeats the toolbar's route title; standalone cards use content height instead of stretching to fill the pane. **Observed on a real macOS GUI (2026-11-19):** the dark Home page (teal primary buttons, layered dark surfaces, single toolbar title, compact cards) and the light Settings page (teal primary button, correct contrast) were captured and reviewed; see "Screenshot QA".

## Keyboard map (macOS; Ctrl on Windows/Linux)

| Action | Shortcut | Scope |
| --- | --- | --- |
| Search | Cmd-K | Global |
| Open / enter folder | Enter | Current view |
| Up one folder | Backspace | Browse |
| Back / forward | Cmd-[ / Cmd-] | Current route |
| Refresh | Cmd-R | Current view |
| Filter current folder | Cmd-F | Browse |
| Select all | Cmd-A | Current list |
| Clear selection / close layer | Esc | Current view |
| Copy (selection to clipboard as a transfer intent) | Cmd-C | Browse/Search |
| Paste into destination | Cmd-V | Browse (two-pane or current account) |
| Copy to… (choose destination) | Cmd-Shift-C | Browse/Search |
| Toggle transfer dock | Cmd-J | Global |
| Cancel active task | Cmd-. | Transfer dock |
| Retry interrupted/failed | Cmd-Shift-R | Transfer dock |
| Toggle sidebar | Cmd-\ | Global |
| Inspector | Cmd-I | Global |
| Settings | Cmd-, | Global |
| Help / shortcuts | Cmd-/ | Global |
| Switch route | Cmd-1 Recent, Cmd-2 Browse, Cmd-3 Search (`⌘K` overlay) | Global |
| Focus left/right pane (two-pane mode only) | Cmd-Option-1 / Cmd-Option-2 | Two-pane mode |

Rules: every menu/context item maps to the same command as the shortcut; disabled items explain why in a tooltip and offer the fixing action; the help sheet is generated from the real command table, never a “coming soon” list. Routes keep Cmd-1/2/3 in every mode; two-pane pane focus uses Cmd-Option-1/2 so the two maps never collide.

## Feedback and latency budgets

| Event | Budget | Behavior |
| --- | --- | --- |
| Click/keypress | ≤100 ms | Immediate pressed state, row highlight, focus ring |
| Route change | ≤100 ms skeleton | Content p50 ≤300 ms from local/cache; preserve layout |
| Spinner | only after 300 ms | With a label (“Reading…”); cancellable after 1 s |
| Search input | 150 ms debounce | First results ≤200 ms from the local index; stale query results discarded |
| Progress | first ≤500 ms, then ≥1 Hz | Bytes/total when known; per-item counts otherwise; hide ETA if unknown |
| Cancel | ≤100 ms acknowledgement | “Cancelling…” until the child exits and is reaped |
| Error | ≤200 ms inline | Keep current path and selection; no toast-only errors |
| Verification | separate state | “Verifying…” after transfer; progress caps at 99% until verified |
| Interruption notice | first paint after launch | “2 runs interrupted; 3/17 items confirmed copied” + View / Dismiss |

## Error and recovery pattern

Every error answers four questions in this order:

1. **Object:** what failed (“Could not copy to OneDrive/Backups”).
2. **Cause:** plain language (“Your sign-in expired”, “The destination folder no longer exists”, “The network dropped”, “Not enough space”).
3. **Preserved state:** what is safe (“3 of 12 items were copied and will not be repeated; 9 have not started”).
4. **Next step:** one primary action (“Re-authorize”, “Retry unfinished items”, “Choose another destination”) and one secondary (“Copy diagnostics”).

Forbidden: “Unknown error”, a bare exit code, a log-only message, or a disabled button with no explanation. Cancellation and failure must list partial artifacts. Retry is idempotent and re-lists the destination.

## Trust and verification

- Conflict policy is visible before the copy starts; default is skip. Overwrite, delete and move do not exist in v1. “Keep both” (auto-rename) is not v1; it needs cross-provider case-sensitivity rules and tests first.
- Receipt status vocabulary is fixed: `copied — unverified`, `verified — size`, `verified — SHA-256`, `skipped — same name`, `failed — reason`. v1 receipts use SHA-256 when available; MD5 is a capability flag only and is never shown as a receipt verification level.
- If a provider does not expose hashes, say so: “This provider does not provide a hash; verified by size only.” Never print a generic “verified”.
- The “never overwrites or deletes” statement appears once, at the preview decision point. Do not repeat it in every status bar.
- The journal invariant stays: `started` is flushed before the first remote write; an interrupted run is surfaced, never auto-resumed; retry always re-confirms.

## Drag and drop

- The baseline copy path is keyboard/pointer: select → Copy to… → confirm. Drag and drop is an **enhancement**, never the only path.
- A 1–2 week spike must prove: dragging 3 selected rows to the other pane, hitting a folder row, hitting empty space, cancel/escape, and preserving multi-select. GPUI Kit 0.9.x DataTable has no row-level drag and drop; the W5A/M11 Browse delegate now implements Shift-range selection (with an `EchoTracker` for programmatic selection writes), but DnD remains unimplemented and unspiked. If the spike fails, the product still ships with the three-action path; do not promise DnD in release notes before it passes.
- While dragging, show a copy cursor (cross-cloud copy never moves), highlight valid targets and explain invalid ones (“Cannot copy a folder into itself”).

## Chinese input (IME) QA

GPUI Kit has open macOS Pinyin issues (notably #3605, candidate popup surviving focus transfer to a dialog). These paths are mandatory QA: filter field → search results → copy preview dialog → destination picker. The candidate window must not survive focus transfer, and text must not be inserted into the wrong field. Do not claim Chinese input is verified without an on-screen test.

## Accessibility and performance

- Every action is keyboard reachable; focus order follows the visual layout; focus is never lost after navigation or a transfer update.
- AX semantics for tables/rows/cells come from the Kit; each row label includes name, kind and size; state is not conveyed by color alone.
- At 200% text scaling, primary actions and paths remain readable; respect Reduce Motion.
- 10k-row lists are virtualized; UI thread never does subprocess or database IO; navigation uses generation tokens to discard stale results; selection and progress update incrementally, not by rebuilding the table.
- 60 fps is a target verified by a real benchmark, not an assumption. Large folders must not block typing or scrolling.

## Screenshot QA

Every user-facing task closes only after on-screen observation on macOS (or the target platform). If screen recording is unavailable, say “window present, content not observed” and leave the task open. Never claim a UI was visually verified when it was not.

**2026-11-19 UI-polish pass:** **observed on a real macOS GUI.** With the screen unlocked and the app frontmost, captures were taken through the KimiCU CodeAct service (the shell's own `screencapture` lacks Screen Recording permission; the service has it). The dark Home page showed teal primary buttons (the add-cloud and recheck buttons), layered dark surfaces, a single route title in the toolbar (the duplicate large page heading is gone), compact content-height cards and the centered bounded search field. The light Settings page showed the teal primary button with legible white text and intact card/border hierarchy. This corrects the earlier "window present, content not observed" note for this pass. Still not specifically re-checked on screen after these changes: Browse tables, dock receipt dialogs, Chinese IME and search result actions.

**2026-11-20 Arc Floating Canvas refactor (Wave 0–4):** `target/debug/olyvo-desktop` was launched on macOS and observed at runtime: layer-0 window `CGWindowID 5440` appeared with zero stdout/stderr panics/errors, **`0.0%` idle CPU** across consecutive 2s samples (`0:00.36` steady cumulative CPU time, proving zero idle timer wakeups), and `126,288 KB` RSS. `screencapture -x -l 5440` failed with `could not create image from window` because Screen Recording permission is unavailable in this shell, so live pixel layout, light/dark vibrancy, `⌘K` spotlight, ArcMD split cards, sheets, and Chinese IME **remain visually unobserved (`window present, content not observed`)**.
