# Olyvo Storage Overview Home, Full-Page AddCloud & Multi-Page Settings Design

**Date:** 2026-11-20
**Branch target:** `feat/arc-canvas-refactor`
**Status:** Draft for user approval

---

## 1. Intent & Why

Users managing multiple cloud accounts need three foundational experiences inside the Arc Floating Canvas main window rather than cramped floating dialogs:

1. **A real Home Overview page (`首页`)**: a single glanceable dashboard displaying live connectivity, real storage capacity (via read-only `rclone about --json` where backends support it), local filename-index coverage, and recent transfer activity using native GPUI Kit charts (`BarChart` & `PieChart`) — strictly grounded in honest, observed data with zero fabricated quotas.
2. **Full-page Add & Manage Cloud (`添加与管理云盘`)**: moving `AddCloud` out of modal `ActiveSheet` into the main workspace canvas (`WorkspaceView::AddCloud`) gives both the redesigned Quick OAuth workflow and the 71-backend schema catalog / ADR-0012 form generous breathing room.
3. **Full-page Multi-Category Settings (`设置`)**: moving `Settings` out of modal `ActiveSheet` into `WorkspaceView::Settings` powered by GPUI Kit 0.10.0's native searchable two-column `Settings` (`SettingPage` / `SettingGroup` / `SettingItem`), and expanding real persisted controls across Appearance & Workspace, Browse & Transfer Safety, Local Index & Privacy, and Storage Config & Diagnostics.

---

## 2. Goals, Non-Goals & Anti-Goals

### Goals
- Promote `Home`, `AddCloud`, and `Settings` to first-class `WorkspaceView` destinations inside the floating workspace card while keeping contextual task flows (`CommandSearch`, `CopySheet`, `ReceiptSheet`, `DownloadSheet`, `HelpSheet`) as lightweight overlays.
- Add a bounded, read-only, cancellable `rclone about <remote>: --json` adapter probe (`StorageQuota`) supporting all three remote origins (`Imported`, `AppOwned --config=<path>`, and `ManagedOAuth` cleared-env `--config=`).
- Render real storage quota & local catalog/transfer visualizations using GPUI Kit 0.10.0 `BarChart` and `PieChart` (donut), gracefully falling back when backends do not support `about` or before probing runs.
- Persist new workspace/browse/motion preferences safely (`0600` key-value files in `window.txt` / `settings.txt`) with full backward compatibility and zero secrets on disk.
- Organize Settings into 4 searchable, practical categories with real working actions (including hidden-file filter toggle, capability-probe toggle/timeout, safe finished-download temp cleanup, startup page preference, default pane layout & sort, reduce-motion override, full index management, and rclone/0600 rollback visibility).

### Non-Goals
- No automatic periodic background polling of `rclone about` on a timer (probed on Home entry / explicit user refresh).
- No destructive remote actions (`delete`, `move`, `sync`, `overwrite`, or clearing user `~/.config/rclone/rclone.conf`).
- No fabricated OAuth tokens, Keychain items, or fake storage numbers when `rclone about` is unprobed or unsupported.

### Anti-Goals
- Never invent or estimate storage capacity numbers (`used`, `total`, `free`) when rclone returns `Unsupported`, fails, or omits a field.
- Never add non-functional "placeholder" switches to Settings; every toggle, dropdown, or action button must mutate persisted preferences, session state, or an existing safe service boundary.
- Never block the GPUI UI thread on `rclone about`, filesystem scans, temp cache cleanup, or preferences I/O.

---

## 3. Architectural Constraints (`AGENTS.md` & `SECURITY.md`)

- **Boundaries**: `domain` stays pure; `rclone-adapter` (`olyvo_rclone`) holds the `rclone about` argv/JSON parser without GPUI/Keychain; `apps/desktop` views dispatch commands through `SessionStore` and never spawn `rclone` or touch disk directly on the UI thread.
- **Credential & Config Isolation**:
  - `app/` remotes probe `about` with explicit `--config=<app_owned_path>` (and `process::isolate_config_environment` removing parent `RCLONE_*`).
  - `ManagedOAuth` remotes (`olyvo_*`) only probe via `ManagedRclone` with cleared env, `--config=`, and short-lived access token (never refresh token).
  - Imported user remotes run without `--config=` override.
  - All `about` child processes use `Stdio::null()` for stdin/stderr (`--stats=0` / bounded capture) so no raw stderr leaks into errors, logs, or UI.
- **No New Dependencies**: GPUI Kit remains pinned at `=0.10.0`; `BarChart`, `PieChart`, `Settings`, `SettingPage`, `SettingGroup`, `SettingItem`, `Switch`, `Select` are already part of `gpui-kit = 0.10.0`.

---

## 4. Approaches Considered

| Approach | Summary | Trade-offs | Decision |
|---|---|---|---|
| **Approach A (Selected)** | Add read-only `rclone about --json` quota probe in `olyvo-rclone` + full-page `Home` (real quota + index + transfer charts), `AddCloud`, and 4-category `Settings` | Modifies `crates/rclone-adapter` alongside `apps/desktop`; gives users genuine storage capacity bars/charts while honestly reporting unsupported/unprobed backends | **Selected by user** |
| **Approach B** | Keep `olyvo-rclone` unchanged and build `Home` charts solely from local index counts, connection status, and transfer history | Zero adapter changes, but lacks GB capacity utilization / free space visibility across cloud accounts | Rejected by user |

---

## 5. Detailed Design

### 5.1 Workspace Routing & Navigation (`session.rs`, `settings.rs`, `sidebar.rs`, `header.rs`, `shell/mod.rs`)

1. **`WorkspaceView` Expansion**:
   ```rust
   pub enum WorkspaceView {
       Home,
       #[default]
       Browse,
       Recent,
       Transfers,
       AddCloud,
       Settings,
   }
   ```
   - `Route::to_arc_state()` maps:
     - `Route::Home` -> `(WorkspaceView::Home, ActiveSheet::None)`
     - `Route::Browse` -> `(WorkspaceView::Browse, ActiveSheet::None)`
     - `Route::Recent` -> `(WorkspaceView::Recent, ActiveSheet::None)`
     - `Route::Transfers` -> `(WorkspaceView::Transfers, ActiveSheet::None)`
     - `Route::AddCloud | Route::Accounts | Route::Setup` -> `(WorkspaceView::AddCloud, ActiveSheet::None)`
     - `Route::Settings` -> `(WorkspaceView::Settings, ActiveSheet::None)`
   - `SessionState::route()` mirrors the active `WorkspaceView` cleanly (with `ActiveSheet::CommandSearch` mapping to `Route::Search`).
   - `ActiveSheet` drops `AddCloud` and `Settings` modal variants (remaining: `None`, `CommandSearch`, `Help`, plus `OlyvoApp`'s `CopySheet`, `ReceiptSheet`, `DownloadSheet` overlays).
   - `should_show_welcome()` still reports true when `MissingRclone | Broken | 0 remotes`, **but only `WorkspaceView::Browse` renders the empty-remote Welcome card**. `Home`, `AddCloud`, `Settings`, `Recent`, and `Transfers` always render directly so onboarding/diagnostics/home are never blocked by the Browse welcome screen.

2. **Sidebar Navigation (`views/sidebar.rs`)**:
   - `视图` group items in order:
     1. **首页概览** (`WorkspaceView::Home`, `IconName::LayoutDashboard` or `IconName::Cloud` / `IconName::Home` verified at plan time)
     2. **文件浏览** (`WorkspaceView::Browse`, `IconName::FolderOpen`) — makes switching back to active browsing 1 click even when no remote is clicked yet, complementing clicking a remote under `我的云盘`
     3. **最近文件** (`WorkspaceView::Recent`, `IconName::Clock`)
     4. **传输历史** (`WorkspaceView::Transfers`, `IconName::ListChecks` + active badge)
   - Footer actions:
     - `+ 添加网盘` -> `Command::SetWorkspaceView(WorkspaceView::AddCloud)` (highlighted active state when `workspace_view == WorkspaceView::AddCloud`)
     - `⚙ 设置` -> `Command::SetWorkspaceView(WorkspaceView::Settings)` (highlighted active state when `workspace_view == WorkspaceView::Settings`)
   - Empty-remotes placeholder item and `我的云盘` `+` header button also dispatch `Command::SetWorkspaceView(WorkspaceView::AddCloud)`.

3. **Workspace Header (`views/header.rs`)**:
   - `WorkspaceHeaderView::render` handles `left_area` for all 6 `WorkspaceView`s (`Home`: `"首页概览"`, `Browse`: back/forward/breadcrumbs, `Recent`: `"最近文件"`, `Transfers`: `"传输历史"`, `AddCloud`: `"添加与管理云盘"`, `Settings`: `"设置"`).
   - View-specific quick actions (e.g. `Home` shows `"刷新容量与连接"` + `"+ 添加网盘"`, while keeping `44px` draggable header consistency across every page).

4. **Startup, `RestoreLast`, & Lazy Remote Preload (`main.rs`, `shell/mod.rs`, `store.rs`)**:
   - `Cmd+1` (`GoHome`) -> `Command::SetWorkspaceView(WorkspaceView::Home)`.
   - `Cmd+2` (`GoBrowse`) -> `Command::SetWorkspaceView(WorkspaceView::Browse)`.
   - `Cmd+3` (`GoSearch`) -> `Command::OpenSheet(ActiveSheet::CommandSearch)`.
   - `Cmd+,` (`OpenSettings`) -> `Command::SetWorkspaceView(WorkspaceView::Settings)`.
   - `StartupPage` enum (`StartupPage::{Home, RestoreLast, Browse}`, with `StartupPage::default() == StartupPage::Home`) determines the initial `WorkspaceView` on launch. When `StartupPage::RestoreLast` is chosen:
     - `Home | Browse | Recent | Transfers` restore directly.
     - Transient pages (`AddCloud`, `Settings`, `Search`, `Accounts`, `Setup`) fall back cleanly to `Browse` (when remotes exist) or `Home` (otherwise), never trapping relaunch inside Settings or a search modal.
   - `SessionStore::auto_open_initial_remote()` is suppressed whenever `workspace_view != WorkspaceView::Browse` so launching on `Home`, `Settings`, or `AddCloud` never yanks the user to `Browse` when startup probe completes; the moment the user switches to `Browse` (`Cmd+2` or clicking `文件浏览`), `auto_open_initial_remote()` lazily opens `last_remote` (or the first configured remote).
   - Default pane layout (`PaneLayout::{Single, TwoPane}`) and default sort (`Sort`) from `UiPrefs` initialize `SessionState` on startup.

---

### 5.2 Read-Only Storage Quota Probe (`crates/rclone-adapter/src/about.rs` & Desktop Integration)

1. **`rclone-adapter` API**:
   - New module `crates/rclone-adapter/src/about.rs`:
     ```rust
     #[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
     pub struct StorageQuota {
         pub total_bytes: Option<u64>,
         pub used_bytes: Option<u64>,
         pub free_bytes: Option<u64>,
         pub trashed_bytes: Option<u64>,
         pub other_bytes: Option<u64>,
     }

     #[derive(Debug, Clone, PartialEq, Eq)]
     pub enum StorageAboutOutcome {
         Available(StorageQuota),
         Unsupported,
     }

     #[derive(Debug)]
     pub enum AboutProbeError {
         InvalidRemoteName,
         Rclone(RcloneFailure),
     }
     ```
   - `parse_about_output(raw: &str) -> Result<StorageQuota, RcloneFailure>` parses JSON keys `total`, `used`, `free`, `trashed`, `other` (`Option<u64>`). Absent or `null` keys stay `None` (never defaulted to `0`).
   - `RcloneClient::probe_storage_about(&self, remote: &str, timeout: Duration, cancel: &AtomicBool) -> Result<StorageAboutOutcome, AboutProbeError>`:
     - Validates remote name (`parse::is_valid_remote_name`).
     - Probes capabilities via `rclone backend features <remote>: --json` (extending `BackendCapabilities` with `pub about: Availability` parsed from `features.About` in `capability.rs`). If `about == Availability::Unsupported`, immediately returns `Ok(StorageAboutOutcome::Unsupported)` without spawning `about` or inspecting stderr.
     - Otherwise runs `rclone about <remote>: --json` (appending `--config=<app_owned_path>` when `self.owned` is `Some`), bounded by `timeout` (`5s`) and cancellable via `cancel`.
   - `ManagedRclone::probe_storage_about` implements the symmetric cleared-env `--config=` path in `crates/rclone-adapter/src/managed.rs` (access token + expiry only, never refresh token), unit-tested in `crates/rclone-adapter`.

2. **Desktop Quota State, `AccountGateway` Boundary & Connectivity Rules (`session.rs`, `store.rs`)**:
   - `RemoteQuotaState` in `SessionState`:
     ```rust
     #[derive(Debug, Clone, PartialEq, Eq, Default)]
     pub enum RemoteQuotaState {
         #[default]
         Unprobed,
         Probing,
         Available(olyvo_rclone::StorageQuota),
         Unsupported,
         Unavailable,
     }
     ```
   - **Boundary choice for `ManagedOAuth`**: `AccountGateway` (`apps/desktop/src/account_gateway.rs`) keeps its existing `probe_credentials` / `authorize` / `probe_live` / `disconnect` surface unchanged so navigating to `Home` never triggers eager Keychain (`-34018`) prompts or unrequested OAuth token refreshes across accounts. `ManagedOAuth` accounts display `RemoteQuotaState::Unprobed` ("完成实时授权后可检测") until OAuth/Keychain entitlement is enabled and wired.
   - **`Imported` and `AppOwned` probing & `ProbeStatus` separation**:
     - `ProbeStatus` (`Connected` / `Failed` / `Unprobed`) remains strictly governed by live reachability checks (`ProbeAccount` / root `lsjson` or `ListingFinished`) per `AGENTS.md` ("connected only after a live probe"). `StorageAboutOutcome::Available` updates `RemoteQuotaState` only (never synthesizes `Connected` without a listing/live probe), and `Unsupported` never triggers `Failed`.
     - Entering `WorkspaceView::Home` automatically runs `RefreshQuotas` (`features` + `about` only, bounded `5s` timeout, max 4 concurrent background tasks) for `Imported`/`AppOwned` remotes that are still `Unprobed`, without blasting root directory listings on startup.
     - Clicking **"刷新容量与连接"** on `Home` (or **"检测"** on an individual storage card) explicitly runs `Probe` + `RefreshQuotas` **plus** bounded read-only root listing check (`ProbeAccount` for `Imported`/`AppOwned`) so both real capacity (`RemoteQuotaState`) and real live connectivity (`ProbeStatus`) update accurately.

---

### 5.3 Home Overview Page (`apps/desktop/src/views/home.rs`)

Rendered inside `main_surface` when `WorkspaceView::Home` is active (`Scrollable` vertical canvas, `max_w(px(1160.))` centered with comfortable padding):

1. **Row 1 — Top Metric Summary Cards (4 equal-width cards)**:
   - **已配置存储**：`connected / total` + breakdown (`OAuth`, `独占 0600`, `本机导入`)
   - **已探明容量**：sum of `used_bytes` / sum of `total_bytes` across `Available` remotes + count of quota-supported vs unsupported/unprobed remotes (shows `"待探测"` / `"未报告容量"` when `0` remotes have `total_bytes` + `used_bytes`, never `0 B / 0 B` fake zero!)
   - **本地文件索引**：`snapshot.entries` indexed names across `enabled_count` remotes + scan phase (`空闲 / 扫描中 / 含过期`)
   - **传输活动**：running tasks count + completed/failed/interrupted summary from `TransferHistory` (clicking jumps to `Transfers`)

2. **Row 2 — Native GPUI Kit Visualizations (2 equal-width chart cards)**:
   - **Chart A — `云盘存储空间分布` (`BarChart`)**:
     - Shows each remote that returned real `used_bytes` / `total_bytes` (in GiB/MiB scaled cleanly with formatted tooltip showing exact `human_bytes` `已用 / 总量 / 剩余`).
     - When `0` remotes currently report byte quotas (e.g., before probing or all remotes lack quota support), switches gracefully to a helpful chart state: **"暂无支持配额的云盘数据"** + 1-click **"探测存储容量"** button (never displays fake bars!).
   - **Chart B — `多维构成分布` (`PieChart` donut, `.inner_radius_ratio(0.62)`)**:
     - Includes an inline metric switcher pill in the card header: `[ 已用空间 | 索引文件数 | 连通状态 ]`.
     - Smart default metric: uses `已用空间` when >= 1 remote has `used_bytes > 0`, otherwise automatically defaults to `索引文件数` (if > 0) or `连通状态` (always non-empty when remotes exist!), while letting user toggle freely.
     - Right side renders a neat tabular color legend with exact counts/sizes and percentage share.

3. **Row 3 — All Managed Storage Spaces Grid (`所有存储空间`)**:
   - Responsive multi-column card grid (2–3 columns based on width, `min_w(px(300.))`) showing every configured `SidebarRemote`:
     - Header: Icon, Friendly display name (`display_name`), backend chip, source badge (`OAuth Keychain` / `独占 0600` / `本机导入`), live probe status dot + text (`已连接` / `未检测` / `连接失败`).
     - Storage capacity bar & figures:
       - `Available`: proportional progress bar (`used / total`, accent -> amber >= 80% -> danger >= 92%) + `已用 · 剩余 · 总量` (+ `回收站` if present); if `total_bytes` is `None` while `used_bytes` is `Some`, shows `"已用 X（提供方未报告总容量）"` without a fake percentage bar.
       - `Probing`: inline `Spinner` + `"正在读取配额…"`.
       - `Unsupported`: muted badge `"该协议不提供配额接口"`.
       - `Unavailable`: `"配额暂不可用"`.
       - `Unprobed`: `"尚未探测配额"`.
     - Index & quick-action footer: indexed count / freshness + `浏览` button (`SelectAccount` + switch to `Browse`), `扫描` button (when indexing enabled for that remote), `探测容量` button.

4. **Zero-Remote / Missing-rclone Hero State**:
   - When `0` remotes are configured or `rclone` is missing/broken, `Home` displays a crisp onboarding card explaining Olyvo's read-only + non-overwriting model with direct CTAs to **`前往添加网盘`** (`WorkspaceView::AddCloud`) or **`检查 rclone 环境`** (`WorkspaceView::Settings`).

---

### 5.4 Full-Page Add & Manage Cloud (`apps/desktop/src/views/add_cloud.rs`)

- Refactored from `views/sheets/add_cloud_sheet.rs` (`AddCloudSheet` -> `AddCloudView`, plus preserving/migrating pure models & unit tests).
- Rendered directly inside `main_surface` on `WorkspaceView::AddCloud` (`overflow_y_scroll`, `max_w(px(980.))` centered with generous whitespace).
- Retains our newly cleaned 3-tab structure (`快捷连接 OAuth`, `全部 71 种协议`, `已连接与回滚`) with enhanced full-page comfort:
  - **Tab 1 (`快捷连接 OAuth`)**: 3-column provider cards + single focused connect/consent panel + expandable ADR-0009 scope tokens (`approved_scopes`) + honest mock/Keychain notices.
  - **Tab 2 (`全部 71 种协议`)**: generous search toolbar + responsive multi-column grid of `COMMON_TEMPLATES` & catalog protocols + wide 2-column or uncramped form (`ConfigDraft`) + ADR-0012 pre-write confirmation & explicit opt-in exposure warning.
  - **Tab 3 (`已连接与回滚`)**: full-width account & remote management list + `Browse` action jumping straight to `WorkspaceView::Browse` + OAuth reauth/disconnect + app-owned delete & 0600 backup rollback.
- Removes `Dialog` wrapper, top `×` close button, and bottom modal `"关闭"` footer (optional quick `"返回首页"` / `"去浏览"` links instead).

---

### 5.5 Full-Page Redesigned Settings (`apps/desktop/src/views/settings_page.rs`)

Built with GPUI Kit 0.10.0's native `Settings` (`gpui_kit::component::setting::{Settings, SettingPage, SettingGroup, SettingItem, SettingField, ...}`) with `gpui_kit::component::set_locale("zh-CN")` configured at app init so the sidebar search box, reset action, and empty states render cleanly in Simplified Chinese. Its internal sidebar keeps `transparent_black()` / `card_bg` surface styling via `sidebar_style` so it harmonizes seamlessly inside the `main_surface` floating card.

**4 Functional Setting Pages (`SettingPage`)**:

1. **外观与工作区 (`Appearance & Workspace`)**:
   - **主题外观**：跟随系统 / 浅色模式 / 深色模式 (`settings.txt`)
   - **文件列表行高**：舒适 (`36px`) / 紧凑 (`28px`) (`window.txt`)
   - **启动时默认打开**：首页概览（默认）/ 恢复上次页面 / 文件浏览 (`window.txt` `startup_page`)
   - **默认浏览分栏**：单栏视图（默认）/ 双栏对比 (`window.txt` `default_layout`)
   - **默认文件排序**：默认排序列（名称 / 大小 / 修改时间）与方向（升序 / 降序）(`window.txt` `default_sort`)
   - **界面动态效果**：跟随系统减弱动态效果（默认）/ 始终开启 / 始终减弱 (`window.txt` `motion_pref`, wired via shared helper `motion::effective_reduce_motion`)

2. **浏览与传输安全 (`Browse & Transfer`)**:
   - **显示隐藏文件**：控制浏览文件列表时是否显示 `.` 开头条目（`window.txt` `show_hidden`，默认 `true` 保持兼容；关闭后在 `PaneState` 可见条目与计数层统一隐藏 `.` 开头条目，避免空隐藏目录显示误导性总数）。
   - **复制前后端能力探测**：开关控制执行跨盘复制前是否运行 `rclone backend features`（默认开启；关闭时保持保守默认能力，不发探测命令）与探测超时设置（`2 秒` / `3 秒` / `5 秒`，默认 `3 秒`）（`window.txt`）。
   - **临时下载缓存管理**：后台异步扫描 `std::env::temp_dir()` 下匹配真实前缀 `olyvo-download-`（由 `download_model::create_run_dir_at` 创建的 `olyvo-download-{millis}-{pid}-run-{sequence}`）的目录，过滤掉当前进程 `DownloadService` 活动任务目录以及文件名中 `{pid}` 仍存活的其他进程目录，统计可清理的已结束/孤立目录数量与总字节大小，并提供 **「清理已结束临时文件…」→ 二次确认删除面板**（符合 `AGENTS.md` Rule #1 人工确认删除要求；不改动退出只清理空目录的 `CLEANUP_NOTICE` 自动行为）。
   - **安全传输基线（只读展示）**：明示 v1 强制禁止 `sync / delete / move / overwrite`，写操作仅限 `copy / copyto --ignore-existing` 与空目录 `mkdir`。

3. **本地索引与隐私 (`Local Index & Privacy`)**:
   - **本地文件名索引总开关（Opt-in）**：`Switch` 控制开启/关闭
   - **扫描状态与操作**：实时进度条 / 停止扫描 / 立即扫描已启用账号 / 7 天过期提醒
   - **逐账号索引控制**：每个已配置账号独立 `Switch`（及收录文件数 / 上次扫描结果）
   - **物理清除本机索引**：带二次确认的安全清除面板（删除 DB + WAL + SHM，绝不触碰云端）

4. **存储配置与诊断 (`Storage, Config & Diagnostics`)**:
   - **rclone 运行环境**：检测状态、当前版本号、最低版本要求（`>= 1.76.0`）及「重新检测 rclone」按钮
   - **应用独占配置与写前快照**：`~/Library/Application Support/Olyvo/rclone.conf` (`0600`) 状态、最新写前备份快照可用性、刷新状态、以及一键前往「添加与管理云盘 → 已连接与回滚」管理回滚的跳转按钮
   - **数据目录与磁盘明细**：解析后的本机数据目录完整路径 + 「复制路径」按钮，以及异步统计的应用本地文件占用（索引库大小、传输日志大小、独占配置与备份总大小 — 仅聚合字节大小，零路径/文件名/密钥泄露）。

---

## 6. Persistence & Data Safety Guarantees

- **New persisted `UiPrefs` fields in `window.txt`** (additive `key=value` lines; older builds ignore unknown keys per `AGENTS.md`!):
  - `startup_page=home|restore|browse` (default `home`)
  - `default_layout=single|two_pane` (default `single`)
  - `default_sort_col=name|size|modified` (default `name`)
  - `default_sort_dir=asc|desc` (default `asc`)
  - `show_hidden=true|false` (default `true`)
  - `motion_pref=system|enabled|reduced` (default `system`)
  - `probe_capabilities=true|false` (default `true`)
  - `capability_timeout_ms=2000|3000|5000` (default `3000`)
- All written atomically/privately via existing `write_private_text_file` (`0700` dir / `0600` file), carrying zero credentials, remote paths beyond existing `last_remote`/tab browse paths, or search terms.
- `settings.txt` keeps its backward-compatible `ThemePreference` key format so existing `settings.txt` readers/tests remain unbroken.

---

## 7. Testing Strategy

1. **`crates/rclone-adapter`**:
   - Unit tests for `about.rs` JSON parsing (complete payload, partial/missing fields remaining `None`, null fields remaining `None`, malformed JSON rejection, invalid remote name rejection, app-owned `--config=` vs imported argv isolation).
   - Managed `about` env tests confirming cleared env + access token only (no refresh token / secrets).
2. **`apps/desktop` models & persistence**:
   - `settings.rs`: round-trip & sanitization tests for all new `UiPrefs` fields, backward compatibility with old files missing new keys, invalid values falling back safely.
   - `session.rs`: `WorkspaceView::{Home, AddCloud, Settings}` route mapping, `should_show_welcome` non-blocking behavior for non-Browse views, `RemoteQuotaState` generation-guard dropping stale results, `show_hidden` filtering helper.
   - `views/home.rs`: pure view-model aggregation tests ensuring unprobed/unsupported remotes never synthesize `0` capacity, pie-chart smart fallback selection, and quota sum logic.
   - `views/settings_page.rs`: diagnostics summary & finished-download cache cleanup helper tests (verifying active run directories are never deleted).
   - `views/add_cloud.rs`: existing confirmation secret-masking & OAuth scope-preview tests preserved.
3. **Full Gates**:
   - `python3 scripts/check_scaffold.py`
   - `cargo fmt --all -- --check`
   - `cargo clippy --workspace --all-targets -- -D warnings`
   - `cargo test --workspace`
