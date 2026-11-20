# Olyvo Home Overview, Full-Page AddCloud & Multi-Page Settings Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Promote Home Overview (`首页`), Add & Manage Cloud (`添加网盘`), and a redesigned 4-category Settings (`设置`) into full workspace pages inside the Arc Floating Canvas shell, backed by read-only `rclone about` capacity probing, GPUI Kit `BarChart`/`PieChart`, and native `Settings`.

**Architecture:** `crates/rclone-adapter` gains `BackendCapabilities::about` (`Features.About`) and read-only `probe_storage_about` (`rclone about --json`) across unmanaged, `app/` (`--config=<path>`), and managed OAuth (`--config=` + cleared env) boundaries. `apps/desktop` extends `WorkspaceView`, `UiPrefs` (`window.txt`), `SessionState`, `SessionStore`, `TransferService`, and replaces modal `AddCloudSheet`/`SettingsSheet` with full-canvas `HomeView`, `AddCloudView`, and `SettingsView` coordinated by `SidebarView`, `WorkspaceHeaderView`, and `OlyvoApp`.

**Tech Stack:** Rust workspace, GPUI Kit `=0.10.0` (`BarChart`, `PieChart`, `Settings`, `SettingPage`, `SettingGroup`, `SettingItem`, `set_locale("zh-CN")`), `olyvo-rclone`, `olyvo-catalog`, `olyvo-journal`.

**Spec:** [2026-11-20-olyvo-pages-and-home-design.md](file:///Users/lhy/Project/Client/olyvo/docs/superpowers/specs/2026-11-20-olyvo-pages-and-home-design.md)

## Global Constraints

- `gpui-kit = "=0.10.0"` stays pinned; zero new dependencies in `Cargo.toml` / `Cargo.lock`.
- Copy-only safety (`AGENTS.md`): never add remote delete/move/sync/overwrite; temp download cleanup only removes inactive `olyvo-download-*` directories whose PID is not live, and only after explicit inline confirmation.
- Credential isolation: `rclone about` never receives refresh tokens or logs stderr; `app/` remotes pass explicit `--config=<path>` with parent `RCLONE_*` cleared; `ManagedOAuth` quota probing stays inactive in `desktop` until real OAuth/Keychain entitlement exists so `Home` never triggers `-34018` prompts.
- Honest state: never synthesize `0 B` for unprobed/unsupported quotas, and never mark `ProbeStatus::Connected` from `about` alone without a live reachability probe.
- UI rules: GPUI Kit components + `Palette::current(cx)` tokens only, no UI-thread I/O, explicit imports inside `#[cfg(test)] mod tests` for files glob-importing `gpui_kit::*`.

## Review Focus

1. Partial/null `rclone about` JSON (e.g. `used` present, `total: null`) must keep missing fields `None` and show `已用 X（未报告总容量）` instead of computing `%` against zero.
2. Launching on `StartupPage::Home` or `RestoreLast` must never allow `auto_open_initial_remote()` to hijack `workspace_view` back to `Browse` when startup probes complete.
3. Temp download scan/delete must skip active `DownloadService` `run_dir`s and any `olyvo-download-{millis}-{pid}-run-{seq}` directory whose `{pid}` is still a live OS process, avoiding `unsafe` code.
4. `snapshot_prefs()` on route change / window close must preserve all persisted `UiPrefs` fields (`startup_page`, `default_layout`, `default_sort`, `show_hidden`, `motion_pref`, `probe_capabilities`, `capability_timeout_ms`).
5. Filtering dotfiles (`show_hidden == false`) in `PaneState` must adjust `counts_status` totals so a directory holding only `.DS_Store` does not display `"0 / 1 个项目"` when no text filter is typed.

---

### Task 1: Read-Only `rclone about` Quota Probe in `crates/rclone-adapter`

**Files:**
- Modify: `crates/rclone-adapter/src/capability.rs:48-172`
- Create: `crates/rclone-adapter/src/about.rs`
- Modify: `crates/rclone-adapter/src/lib.rs:5-28, 250-265`
- Modify: `crates/rclone-adapter/src/managed.rs:590-615`

**Interfaces:**
- Produces:
  - `BackendCapabilities::about: Availability`
  - `olyvo_rclone::{StorageQuota, StorageAboutOutcome, AboutProbeError}`
  - `RcloneClient::probe_storage_about(&self, remote: &str, timeout: Duration, cancel: &AtomicBool) -> Result<StorageAboutOutcome, AboutProbeError>`
  - `RcloneClient::probe_storage_about_with_capabilities(&self, remote: &str, timeout: Duration, cancel: &AtomicBool) -> Result<(BackendCapabilities, StorageAboutOutcome), AboutProbeError>`
  - `ManagedRclone::probe_storage_about(&self, remote: &str, timeout: Duration, cancel: &AtomicBool) -> Result<StorageAboutOutcome, ManagedError>`

- [ ] **Step 1: Add failing unit tests in `capability.rs` (`Features.About`) and `about.rs`**
  - Test `parse_features_output` with `"About": true`, `"About": false`, and absent `"About"`.
  - Test `parse_about_output` with full fields, partial/null fields (`used` without `total`), `{}` empty object, invalid JSON -> `RcloneFailure::InvalidResponse`.
  - Test `validate_remote_name` rejects empty, `:`, control chars; test fake `rclone` script checks `features` -> skips `about` when `About: false` (`StorageAboutOutcome::Unsupported`); test `--config=<app_owned_path>` included for `with_app_config`.
  - Test `ManagedRclone::probe_storage_about` uses cleared env + `--config=` + short-lived access token only.
- [ ] **Step 2: Implement `BackendCapabilities.about`, `about.rs`, `RcloneClient` methods, and `ManagedRclone::probe_storage_about`**
- [ ] **Step 3: Run `cargo test -p olyvo-rclone && cargo clippy -p olyvo-rclone --all-targets -- -D warnings`**
- [ ] **Step 4: Commit** `feat(rclone): add read-only storage about quota probe`

---

### Task 2: Extended `UiPrefs`, `MotionPreference`, `WorkspaceView`, `PaneState`, & `TransferService`

**Files:**
- Modify: `apps/desktop/src/settings.rs`
- Modify: `apps/desktop/src/motion.rs`
- Modify: `apps/desktop/src/session.rs`
- Modify: `apps/desktop/src/transfer_service.rs`
- Modify: `apps/desktop/src/views/header.rs` & `transfer_pill.rs` & `command_search.rs` (only motion helper wiring if touched later; `motion::effective_reduce_motion` ready)

**Interfaces:**
- Produces:
  - `settings::{StartupPage, MotionPreference, CapabilityTimeout}` + `UiPrefs` fields (`startup_page`, `default_layout`, `default_sort`, `show_hidden`, `motion_pref`, `probe_capabilities`, `capability_timeout_ms`)
  - `motion::effective_reduce_motion(pref: MotionPreference, system_reduced: bool) -> bool`
  - `session::WorkspaceView::{Home, Browse, Recent, Transfers, AddCloud, Settings}`
  - `session::RemoteQuotaState::{Unprobed, Probing, Available(StorageQuota), Unsupported, Unavailable}`
  - `session::{Command::{RefreshQuotas, ProbeAccount, ProbeAllRemotes, SetShowHidden}, Event::{QuotasStarted, QuotaFinished}}`
  - `PaneState::set_show_hidden(&mut self, show: bool)`
  - `transfer_service::CapabilityProbeConfig` (`enabled: bool`, `timeout: Duration`) on `TransferRequest` / `TransferService`

- [ ] **Step 1: Write failing unit tests in `settings.rs`, `motion.rs`, `session.rs`, `transfer_service.rs`**
  - `UiPrefs` round-trip & backward compatibility with minimal pre-existing `window.txt`.
  - `StartupPage::RestoreLast` fallback for transient routes (`AddCloud`, `Settings`, `Search`, `Accounts`, `Setup`).
  - `PaneState::set_show_hidden(false)` hides `.`-prefixed names and updates `counts_status` base total cleanly.
  - `RemoteQuotaState` generation-guard ignores stale `Event::QuotaFinished` after newer `RefreshQuotas`.
  - `TransferService` skips `probe_location_capabilities` when `probe_capabilities == false`.
- [ ] **Step 2: Implement structs, enum variants, serialization, reducer transitions, and probe config wiring**
- [ ] **Step 3: Run `cargo test -p olyvo-desktop`** (update any route mapping test in `session.rs` matching the new `WorkspaceView` variants)
- [ ] **Step 4: Commit** `feat(desktop): extend UiPrefs, WorkspaceView routing, and quota state`

---

### Task 3: `SessionStore` Background Quota & Connectivity Runners + Lazy Initial Remote

**Files:**
- Modify: `apps/desktop/src/store.rs`

**Interfaces:**
- Produces:
  - `SessionStore::auto_open_initial_remote` suppressed unless `workspace_view == WorkspaceView::Browse`
  - `Effect::ProbeQuotas { generation, remotes }` & `Effect::ProbeRemote { remote, scope }` handlers using `RcloneClient` (`Default`) and `ConfigSink` (`AppOwned`), bounded concurrency (max 4), `5s` timeout
  - `SessionStore::from_prefs` applying initial `default_layout`, `default_sort`, and `show_hidden`

- [ ] **Step 1: Add unit test in `store.rs` verifying `auto_open_initial_remote` does not yank away from `WorkspaceView::Home` and lazily opens upon switching to `WorkspaceView::Browse`, plus `ProbeQuotas` generation check**
- [ ] **Step 2: Implement store effect runners (`ProbeQuotas`, `ProbeRemote`), updating existing catalog/probe tests as needed**
- [ ] **Step 3: Run `cargo test -p olyvo-desktop store::tests`**
- [ ] **Step 4: Commit** `feat(desktop): wire background quota/probe runners and lazy Browse open`

---

### Task 4: `HomeView` Storage Overview Page with `BarChart` & `PieChart`

**Files:**
- Create: `apps/desktop/src/views/home.rs`
- Modify: `apps/desktop/src/views/mod.rs`

**Interfaces:**
- Produces:
  - `HomePieMetric::{QuotaUsed, IndexedFiles, Connectivity}`
  - `HomeSummaryViewModel::build(state: &SessionState, active_tasks: usize, history: &TransferHistory) -> HomeSummaryViewModel`
  - `views::home::HomeView` (`cx.new(|cx| HomeView::new(store, cx))`, `set_transfer_summary(active: usize, history: TransferHistory, cx)`)

- [ ] **Step 1: Write unit tests in `views/home.rs` for `HomeSummaryViewModel::build`**
  - Verify unprobed & `Unsupported` remotes never invent `0` byte totals.
  - Verify partial quota (`used_bytes` only, `total_bytes: None`) aggregates used without faking percent capacity.
  - Verify smart Pie metric selection falls back from `QuotaUsed` -> `IndexedFiles` -> `Connectivity` when no byte usage is probed yet.
- [ ] **Step 2: Implement `HomeSummaryViewModel` and `HomeView` with 4 KPI cards, GPUI Kit `BarChart` + `PieChart`, responsive storage cards grid, and empty/missing-rclone onboarding card**
- [ ] **Step 3: Run `cargo test -p olyvo-desktop views::home::tests`**
- [ ] **Step 4: Commit** `feat(desktop): add HomeView dashboard with storage charts`

---

### Task 5: Full-Page `AddCloudView`

**Files:**
- Create: `apps/desktop/src/views/add_cloud.rs` (migrated & enhanced from `views/sheets/add_cloud_sheet.rs`)
- Modify: `apps/desktop/src/views/mod.rs` & `apps/desktop/src/views/sheets/mod.rs`
- Delete: `apps/desktop/src/views/sheets/add_cloud_sheet.rs`

**Interfaces:**
- Produces:
  - `views::add_cloud::{AddCloudView, AddCloudTab, ConfirmationViewModel, ...}` (full-canvas layout without `Dialog` wrapper, plus quick navigation to `Browse` / `Home`)

- [ ] **Step 1: Move `add_cloud_sheet.rs` -> `views/add_cloud.rs`, adapt container chrome to full workspace page (`max_w(px(980.))`, multi-column Tab 2 template grid & uncramped form/confirmation), preserve all unit tests**
- [ ] **Step 2: Update `views/mod.rs` and `views/sheets/mod.rs`**
- [ ] **Step 3: Run `cargo test -p olyvo-desktop views::add_cloud::tests`**
- [ ] **Step 4: Commit** `refactor(desktop): convert AddCloudSheet into full-page AddCloudView`

---

### Task 6: Full-Page 4-Category `SettingsView` with GPUI Kit `Settings`

**Files:**
- Create: `apps/desktop/src/views/settings_page.rs` (replacing `views/sheets/settings_sheet.rs`)
- Modify: `apps/desktop/src/views/mod.rs` & `apps/desktop/src/views/sheets/mod.rs`
- Delete: `apps/desktop/src/views/sheets/settings_sheet.rs`

**Interfaces:**
- Produces:
  - `views::settings_page::{SettingsView, SettingsUiCallbacks, DiagnosticsSummary, DownloadCacheScan, scan_reclaimable_download_dirs, delete_reclaimable_download_dirs, compute_data_dir_usage}`

- [ ] **Step 1: Write unit tests for `scan_reclaimable_download_dirs` / `delete_reclaimable_download_dirs` (active dir excluded, live-PID dir excluded, dead-PID/current-PID finished dir cleaned, non-`olyvo-download-` paths untouched) & `DiagnosticsSummary` & `compute_data_dir_usage`**
- [ ] **Step 2: Implement `SettingsView` using GPUI Kit `Settings`, `SettingPage`, `SettingGroup`, `SettingItem` across 4 pages: `外观与工作区`, `浏览与传输安全`, `本地索引与隐私`, `存储配置与诊断`**
- [ ] **Step 3: Run `cargo test -p olyvo-desktop views::settings_page::tests`**
- [ ] **Step 4: Commit** `feat(desktop): replace SettingsSheet with 4-page native SettingsView`

---

### Task 7: Navigation, `OlyvoApp` Shell Wiring, Docs Sync & Full Verification

**Files:**
- Modify: `apps/desktop/src/main.rs` (`gpui_kit::component::set_locale("zh-CN")`, startup route from `StartupPage`)
- Modify: `apps/desktop/src/views/sidebar.rs` (add `首页概览` & `文件浏览` items, route `+ 添加网盘` & `⚙ 设置` to `WorkspaceView`)
- Modify: `apps/desktop/src/views/header.rs` (headers + actions for `Home`, `AddCloud`, `Settings`)
- Modify: `apps/desktop/src/shell/mod.rs` (mount `HomeView`, `AddCloudView`, `SettingsView` inside `main_surface`, suppress Welcome on non-`Browse` views, wire `OpenSettings`/`GoHome`/callbacks/reduce-motion/`CapabilityProbeConfig`, preserve all `UiPrefs` fields in `snapshot_prefs`, trigger `RefreshQuotas` on entering `Home`)
- Modify: `docs/DECISIONS.md`, `docs/TASKS.md`, `CHANGELOG.md`

- [ ] **Step 1: Wire `main.rs`, `sidebar.rs`, `header.rs`, `shell/mod.rs`, `file_list.rs` (`show_hidden`), and `motion` preference checks**
- [ ] **Step 2: Run full verification suite:**
  - `python3 scripts/check_scaffold.py`
  - `cargo fmt --all -- --check`
  - `cargo clippy --workspace --all-targets -- -D warnings`
  - `cargo test --workspace`
- [ ] **Step 3: Update `docs/DECISIONS.md`, `docs/TASKS.md`, `CHANGELOG.md` matching implemented behavior, re-run `scripts/check_scaffold.py`**
- [ ] **Step 4: Commit** `feat(desktop): integrate Home, AddCloud, and Settings workspace pages`
