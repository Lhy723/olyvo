# Olyvo Arc Floating Canvas & Stack Upgrade Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Upgrade Olyvo's stack to `gpui-kit = "=0.10.0"` and latest stable workspace crates (Wave 0), then replace the bloated `apps/desktop` view monolith with the Option A "Arc 浮岛空间" single-window desktop shell featuring macOS vibrancy, WCAG-compliant Light/Dark tokens, spring motion, virtualized `uniform_list` browsing, `⌘K` global search, ArcMD split-card dual panes, and zero-polling service wakeups.

**Architecture:** Preserve all 8 backend crates (`domain`, `journal`, `rclone-adapter`, `transfer`, `catalog`, `catalog-rclone`, `credentials`, `oauth`) and `apps/cli` intact. Execute in two strict phases: first upgrade `gpui-kit` and existing approved direct dependencies in Wave 0 and verify full workspace green; second, build a clean theme/motion/signal/meta foundation, modernize `SessionState`/`SessionStore` for single-window Arc routing and honest lazy probing, then construct 7 `.cached()` regional views + 6 contextual modal sheets and remove the legacy `app.rs` monolith.

**Tech Stack:** Rust `1.99.1`, `gpui-kit = "=0.10.0"` (`gpui-pre = 0.3.12`, default renderer — NOT `gpui-fast`), `rusqlite = "=0.43.0"`, `sha2 = "=0.11.1"`, `base64 = "=0.23.1"`, `rand = "0.10"`, existing `serde`/`serde_json`/`ureq`/`url`/`unicode-normalization`/`zeroize`/`security-framework-sys`/`core-foundation`.

**Spec:** `docs/superpowers/specs/2026-11-20-olyvo-arc-canvas-refactor-design.md`

## Global Constraints

- **GPUI Kit pin & backend**: `apps/desktop/Cargo.toml` pins `gpui-kit = "=0.10.0"` using the default `gpui-pre` backend (do NOT enable `gpui-fast` or vendor GPUI forks); `scripts/check_scaffold.py` enforces `gpui-kit = '=0.10.0'` and requires `gpui_kit::*` + `open_window(` in `apps/desktop/src/main.rs`.
- **No new dependency categories**: Only upgrade existing approved workspace dependencies (reuse `serde` / `serde_json` already in root `[workspace.dependencies]` if needed by `apps/desktop`). Never introduce new external crates without owner approval.
- **Data safety & copy-only**: Copy remains `copy`/`copyto --ignore-existing` and non-destructive `mkdir` for planned empty dirs; `sync`/`delete`/`purge`/`move`/overwrite/upload/RC/`rclone authorize` remain forbidden. Retrying a failed/interrupted run always reopens confirmation.
- **Credential & config isolation**: Refresh tokens stay in macOS data-protection Keychain only; UI holds zero tokens; ADR-0012 app-owned `rclone.conf` stays strictly pinned to `~/Library/Application Support/Olyvo/rclone.conf` (`0600` in `0700` dir); never touch `~/.config/rclone/rclone.conf` or `RCLONE_CONFIG`.
- **Honest state & privacy**: Never mark a remote connected without a live probe; never show 100% before verification; indexing defaults off; `settings.txt`, `window.txt`, and `remotes_meta.json` must be `0600` on Unix and store zero secrets.
- **UI quality & test rules**: WCAG relative luminance contrast `>= 4.5` for all text/button pairs; `.shadow_none()` + `1px` border on menus/popovers/tooltips; respect `cx.reduce_motion()` with zero idle frames; zero blocking I/O or unconditional polling timers on the UI thread. Test modules in files with `use gpui_kit::*;` MUST use explicit imports instead of `use super::*;` so GPUI's `test` macro does not shadow `#[test]`.

## Review Focus

1. **Startup visibility vs. unprobed app-owned/imported remotes**: Launching with a WebDAV/S3 or imported remote and 0 OAuth accounts must land directly on Browse with a neutral gray `Unprobed` dot (never hidden from sidebar, never fake green), while 0 configured remotes lands on the Welcome card (Task 5).
2. **Dark/Light mode token consistency & primary button readability**: Switching macOS appearance or toggling Light/Dark must update every Kit token (`table`, `list`, `popover`, `border`, `button_primary`) and maintain `>= 4.5` contrast with zero `#0a0a0a` cutouts (Task 2).
3. **Cross-config copy rejection in single-pane Copy Sheet**: Copying from an `app/*` remote to a user-imported remote (or vice versa) must visibly disable incompatible targets with a clear policy reason in Step 1 before `plan_remote_with_client` runs (Task 10).
4. **macOS Pinyin IME focus transfer & Escape cleanup in `⌘K` Search**: Pressing `Esc` or jumping from `⌘K` search into `CopySheet` must clear `InputState` focus cleanly without trapping focus or leaving stale Pinyin candidate windows (Task 8, Task 10).
5. **AsyncSignal missed-wakeup & zero idle timer ticks**: Rapid worker events emitted while `AsyncSignal` is between polls must stay latched until consumed so zero service events are dropped, and idle windows must spawn zero periodic timers (Task 3, Task 7).

---

## Wave 0: Tech Stack & Dependency Upgrade

### Task 1: Upgrade `gpui-kit` to `=0.10.0` and Refresh Workspace Crates

**Files:**
- Modify: `Cargo.toml:25-41`
- Modify: `apps/desktop/Cargo.toml:8-16`
- Modify: `scripts/check_scaffold.py:237-242`
- Modify (only if compiler requires API adaptation): `crates/oauth/src/pkce.rs`, `crates/oauth/src/entropy.rs`, `apps/oauth-spike/src/*.rs`, `crates/catalog/src/*.rs`, `apps/desktop/src/*.rs`
- Modify: `docs/DECISIONS.md` (ADR-0001 & ADR-0008 dated 2026-11-20 addendum)

**Interfaces:**
- Produces: Workspace compiling cleanly on `gpui-kit = "=0.10.0"`, `rusqlite = "=0.43.0"`, `sha2 = "=0.11.1"`, `base64 = "=0.23.1"`, `rand = "0.10"` (or highest compatible version documented in `docs/DECISIONS.md`), with `scripts/check_scaffold.py` enforcing `=0.10.0`.

- [ ] **Step 1: Update `scripts/check_scaffold.py` version assertion first (TDD red check)**

Change `scripts/check_scaffold.py:240-241` expected `gpui-kit` version from `'=0.9.0'` to `'=0.10.0'`.

- [ ] **Step 2: Run scaffold check to confirm expected failure before Cargo manifest update**

Run: `python3 scripts/check_scaffold.py`
Expected: `Scaffold checks: FAILED` with `GPUI Kit expected =0.10.0`.

- [ ] **Step 3: Bump pins in `Cargo.toml` and `apps/desktop/Cargo.toml`, and update `Cargo.lock`**

Update `apps/desktop/Cargo.toml` to `gpui-kit = "=0.10.0"` and `serde_json.workspace = true` (needed by Task 4 `remotes_meta.json`). Update root `Cargo.toml` `[workspace.dependencies]` to `rusqlite = { version = "=0.43.0", features = ["bundled"] }`, `sha2 = "=0.11.1"`, `base64 = "=0.23.1"`, `rand = "0.10"`. Run `cargo update` to refresh `Cargo.lock` for semver-compatible `ureq`/`url`/`zeroize`/`serde`/`serde_json`/`security-framework-sys`/`core-foundation`.

- [ ] **Step 4: Run compilation and adapt any crate breaking API changes**

Run: `cargo check --workspace --all-targets`
- Adapt any breaking calls in `crates/oauth` (`sha2`/`digest`, `base64`, `rand::TryRngCore`), `apps/oauth-spike` (`rand::rng()`), `crates/catalog` (`rusqlite 0.43`), or `apps/desktop` (`gpui-kit 0.10.0`).
- Verify `gpui-kit 0.10.0` / `gpui-pre 0.3.12` registry sources for exact signatures of `Root::register_plugin`, `WindowState::style`, `WindowBackgroundAppearance::Blurred`, `Command` (`highlight_matches`), `SidebarGroup::suffix`, and `gpui_kit::base::motion`. If any major/minor crate bump causes an unresolvable transitive conflict, pin the highest compatible version and document why in `docs/DECISIONS.md`.

- [ ] **Step 5: Record ADR update and run full Wave 0 gate**

Add a dated `2026-11-20` update note under ADR-0001 and ADR-0008 in `docs/DECISIONS.md` recording owner-approved upgrade to `gpui-kit = "=0.10.0"` and latest stable dependencies.
Run:
```bash
python3 scripts/check_scaffold.py
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
```
Expected: All 4 commands PASS with 0 warnings and all existing workspace tests green.

- [ ] **Step 6: Commit Wave 0**

```bash
git add Cargo.toml Cargo.lock apps/desktop/Cargo.toml scripts/check_scaffold.py docs/DECISIONS.md crates/ apps/
git commit -m "chore: upgrade gpui-kit to 0.10.0 and refresh workspace crates"
```

---

## Wave 1: Foundation (Theme, Motion, Async Signal, Meta/Settings, Session Modernization)

### Task 2: Theme Palette, `OlyvoRootPlugin` & Motion Primitives

**Files:**
- Create: `apps/desktop/src/theme/mod.rs`
- Create: `apps/desktop/src/theme/palette.rs`
- Create: `apps/desktop/src/theme/root_plugin.rs`
- Create: `apps/desktop/src/motion.rs`
- Modify: `apps/desktop/src/main.rs` (temporarily export `mod theme; mod motion;` alongside existing modules until Task 7 switches the shell)

**Interfaces:**
- Produces in `theme/palette.rs`:
  - `pub(crate) struct Palette` (fields: `sidebar_bg`, `sidebar_selected`, `card_bg`, `elevated_bg`, `hover_bg`, `selected_bg`, `border`, `border_strong`, `inset_highlight`, `text`, `text_muted`, `text_subtle`, `accent`, `accent_fg`, `accent_soft`, `accent_text`, `success`, `success_soft`, `amber`, `amber_soft`, `danger`, `danger_soft`, `scrim`, `is_dark: bool`)
  - `impl Palette { pub(crate) fn for_mode(is_dark: bool) -> Self; pub(crate) fn current(cx: &App) -> Self; pub(crate) fn contrast_ratio(fg: Hsla, bg: Hsla) -> f32; }`
  - `pub(crate) fn apply_theme_tuning(cx: &mut App)` (updates `Theme` colors/tokens including `table`, `list`, `popover`, `sidebar`, `border`, `muted`, `accent`, `button_primary`, `list_active`, `radius = px(8.)`, `radius_lg = px(12.)`)
  - `pub(crate) const TOOLBAR_HEIGHT: Pixels = px(44.);`, `SIDEBAR_WIDTH: Pixels = px(220.);`, `INSPECTOR_WIDTH: Pixels = px(280.);`, `SEARCH_MODAL_WIDTH: Pixels = px(640.);`, `MIN_PANE_WIDTH: Pixels = px(320.);`
  - `pub(crate) fn tabular_figures() -> FontFeatures`
- Produces in `theme/root_plugin.rs`:
  - `pub(crate) struct OlyvoRootPlugin` implementing `gpui_kit::base::RootPlugin` (`prepare` keeps `rem_size = px(16.)`; `style` sets `.bg(transparent_black())`, `line_height(relative(1.4))`, and macOS `PingFang SC` font fallback)
  - `pub(crate) fn register_root_plugin(cx: &mut App)` (called strictly AFTER `gpui_kit::init(cx)`)
- Produces in `motion.rs`:
  - `pub(crate) const MICRO_MS: u64 = 135;`, `OVERLAY_MS: u64 = 160;`, `HOVER_DWELL_MS: u64 = 250;`
  - `pub(crate) fn panel_spring() -> SpringConfig` (`SpringConfig::new(380.0, 32.0, 1.0)`)
  - `pub(crate) fn effective_duration_ms(ms: u64, reduce_motion: bool) -> Duration` (`Duration::ZERO` when `reduce_motion` is true)
  - `pub(crate) fn effective_spring(reduce_motion: bool) -> Option<SpringConfig>` (`None` when `reduce_motion` is true)

- [ ] **Step 1: Write failing unit tests for WCAG >= 4.5 contrast, Dark/Light palette isolation, and Reduce Motion**

In `apps/desktop/src/theme/palette.rs` (explicit-import `mod tests`):
- `dark_and_light_palettes_meet_wcag_aa_contrast`: assert `contrast_ratio(p.text, p.card_bg) >= 4.5`, `contrast_ratio(p.text_muted, p.card_bg) >= 4.5`, `contrast_ratio(p.accent_fg, p.accent) >= 4.5`, `contrast_ratio(p.success, p.card_bg) >= 4.5`, `contrast_ratio(p.amber, p.card_bg) >= 4.5`, `contrast_ratio(p.danger, p.card_bg) >= 4.5` for both `Palette::for_mode(true)` and `Palette::for_mode(false)`.
- `dark_surface_hierarchy_is_never_inverted`: assert dark `elevated_bg` lightness > `card_bg` lightness and `card_bg` != `rgb(0x0a0a0a)`.
In `apps/desktop/src/motion.rs`:
- `reduce_motion_zeros_durations_and_disables_spring`: assert `effective_duration_ms(160, true).is_zero()` and `effective_spring(true).is_none()`.

- [ ] **Step 2: Run tests to verify failure**

Run: `cargo test -p olyvo-desktop theme::palette`
Expected: FAIL because `theme` and `motion` modules do not exist.

- [ ] **Step 3: Implement `theme/` (`mod.rs`, `palette.rs`, `root_plugin.rs`) and `motion.rs`**

Wire `thread_local!` cache inside `Palette::current(cx)` keyed by `(is_dark, accent)` so repeated reads inside views allocate zero heap memory. Implement `contrast_ratio` using WCAG 2.1 sRGB relative luminance `(L1 + 0.05) / (L2 + 0.05)`.

- [ ] **Step 4: Run tests and clippy to verify pass**

Run: `cargo test -p olyvo-desktop theme:: && cargo test -p olyvo-desktop motion:: && cargo clippy -p olyvo-desktop --all-targets -- -D warnings`
Expected: PASS.

- [ ] **Step 5: Commit Task 2**

```bash
git add apps/desktop/src/theme/ apps/desktop/src/motion.rs apps/desktop/src/main.rs
git commit -m "feat(desktop): add WCAG-checked Arc palette, RootPlugin vibrancy, and motion helpers"
```

---

### Task 3: Zero-Dependency `AsyncSignal` Wakeup Bridge & Service Event Hooks

**Files:**
- Create: `apps/desktop/src/async_signal.rs`
- Modify: `apps/desktop/src/transfer_service.rs` (add optional `SignalSender` attached via builder/setter, fired on every `sender.send(...)`)
- Modify: `apps/desktop/src/catalog_service.rs` (same for worker & query `event_tx.send(...)`)
- Modify: `apps/desktop/src/download_service.rs` (same for `sender.send(...)`)
- Modify: `apps/desktop/src/main.rs` (`mod async_signal;`)

**Interfaces:**
- Produces in `async_signal.rs`:
  - `#[derive(Clone)] pub(crate) struct SignalSender` with `pub(crate) fn notify(&self)`
  - `pub(crate) struct AsyncSignal` with `pub(crate) fn pair() -> (SignalSender, Self)` and `pub(crate) fn notified(&mut self) -> impl Future<Output = ()> + '_`
- Produces on `TransferService`, `CatalogService`, `DownloadService`:
  - `pub(crate) fn set_notifier(&mut self, notifier: SignalSender)` or `with_notifier(notifier: SignalSender)` (preserving existing `open_default()`/`new()` signatures so all existing service unit tests pass untouched!)

- [ ] **Step 1: Write failing tests for `AsyncSignal` burst & pre-await latching**

In `apps/desktop/src/async_signal.rs`:
- `notify_before_await_wakes_immediately`: call `tx.notify()` twice before `.notified()` is ever polled; verify a minimal single-poll `Future` resolves on the first poll (`Poll::Ready(())`) and a subsequent poll returns `Poll::Pending` until `notify()` runs again.
- `concurrent_burst_does_not_lose_wakeup`: spawn thread calling `tx.notify()` after `AsyncSignal` registers a waker; verify wakeup fires cleanly.

- [ ] **Step 2: Run test to verify failure**

Run: `cargo test -p olyvo-desktop async_signal`
Expected: FAIL because `async_signal` module does not exist.

- [ ] **Step 3: Implement `async_signal.rs` and attach `Option<SignalSender>` hooks to the 3 services**

In `async_signal.rs`, store `Arc<Inner>` with `notified: AtomicBool` and `waker: Mutex<Option<Waker>>`. Order `notify()`: `self.inner.notified.store(true, Ordering::Release); if let Some(w) = self.inner.waker.lock()...take() { w.wake(); }`. In `Future::poll`: check `swap(false, Ordering::AcqRel)` first, then store waker, then re-check `swap(false, Ordering::AcqRel)` before returning `Poll::Pending` (standard lost-wakeup-free double-check!). Wrap `mpsc::Sender` inside a tiny private `NotifySender<T>` helper inside each service (or shared helper) so every `send()` automatically calls `notify()`.

- [ ] **Step 4: Run tests**

Run: `cargo test -p olyvo-desktop async_signal && cargo test -p olyvo-desktop transfer_service && cargo test -p olyvo-desktop catalog_service && cargo test -p olyvo-desktop download_service`
Expected: PASS.

- [ ] **Step 5: Commit Task 3**

```bash
git add apps/desktop/src/async_signal.rs apps/desktop/src/transfer_service.rs apps/desktop/src/catalog_service.rs apps/desktop/src/download_service.rs apps/desktop/src/main.rs
git commit -m "feat(desktop): add zero-idle AsyncSignal wakeup bridge across desktop services"
```

---

### Task 4: Non-Secret `remotes_meta.json` (`0600`) & Private `settings.rs`

**Files:**
- Create: `apps/desktop/src/app_owned_meta.rs`
- Modify: `apps/desktop/src/app_owned_config.rs` (sync metadata on write/rollback/delete)
- Modify: `apps/desktop/src/settings.rs` (enforce `0700`/`0600` on `settings.txt` & `window.txt`, add `ThemePreference::{System, Light, Dark}`, `RowDensity::{Comfortable, Compact}`, `sidebar_collapsed: bool`, plus async background save helpers)
- Modify: `apps/desktop/src/main.rs` (`mod app_owned_meta;`)

**Interfaces:**
- Produces in `app_owned_meta.rs`:
  - `#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)] pub(crate) struct RemoteMeta { pub backend: String, pub label: Option<String> }`
  - `pub(crate) fn load_remotes_meta(data_dir: &Path) -> BTreeMap<String, RemoteMeta>`
  - `pub(crate) fn upsert_remote_meta(data_dir: &Path, remote: &str, meta: RemoteMeta) -> io::Result<()>`
  - `pub(crate) fn remove_remote_meta(data_dir: &Path, remote: &str) -> io::Result<()>`
  - `pub(crate) fn sync_with_active_remotes(data_dir: &Path, active: &[String]) -> io::Result<()>` (e.g. after rollback!)
- Produces in `settings.rs`:
  - `pub(crate) enum ThemePreference { System, Light, Dark }`
  - `pub(crate) enum RowDensity { Comfortable, Compact }` (`row_height_px(self) -> f32` returning `36.` / `28.`)
  - Additive fields on `UiPrefs`: `sidebar_collapsed: bool`, `row_density: RowDensity`, `last_remote: Option<String>` (old `window.txt` files without these keys parse cleanly with safe defaults!)
  - `pub(crate) fn save_ui_prefs_async(prefs: UiPrefs, executor: &BackgroundExecutor)` and `pub(crate) fn save_theme_pref_async(pref: ThemePreference, executor: &BackgroundExecutor)` (writing atomically with `olyvo_journal::ensure_data_dir()` and `ensure_private_file_mode()`, closing F4/G-DATA!).

- [ ] **Step 1: Write failing unit tests for `0600` permissions, backward-compatible `UiPrefs`, and secret-free `remotes_meta.json`**

In `apps/desktop/src/app_owned_meta.rs`:
- `meta_file_is_0600_and_contains_no_secrets`: write `RemoteMeta { backend: "webdav".into(), label: Some("家用 NAS".into()) }`, verify Unix mode `0o600`, reload round-trip, and `sync_with_active_remotes` drops rolled-back/removed entries.
In `apps/desktop/src/settings.rs`:
- `legacy_window_txt_without_new_keys_loads_with_defaults`: parse existing format (`width=1280\nheight=800\nroute=home\n`), assert `sidebar_collapsed == false` and `row_density == RowDensity::Comfortable`.
- `saved_settings_and_window_files_enforce_0600_mode`: write via private helper to tempdir and assert `(mode & 0o777) == 0o600`.

- [ ] **Step 2: Run tests to verify failure**

Run: `cargo test -p olyvo-desktop app_owned_meta && cargo test -p olyvo-desktop settings::tests::legacy_window_txt`
Expected: FAIL.

- [ ] **Step 3: Implement `app_owned_meta.rs`, hook into `app_owned_config.rs`, and update `settings.rs`**

Ensure `app_owned_meta.rs` strictly enforces `RemoteMeta` contains ONLY `backend` and `label` (and rejects empty/oversized fields), writes atomically into `0700` dir and calls `olyvo_journal::ensure_private_file_mode(&path)`. Hook `ConfigSink` write success/rollback/delete paths (or a non-blocking post-write call in `ConfigSink`) so metadata stays accurate without risking config write rollbacks (meta failure never invalidates `rclone.conf`).

- [ ] **Step 4: Run tests**

Run: `cargo test -p olyvo-desktop app_owned_meta && cargo test -p olyvo-desktop app_owned_config && cargo test -p olyvo-desktop settings`
Expected: PASS.

- [ ] **Step 5: Commit Task 4**

```bash
git add apps/desktop/src/app_owned_meta.rs apps/desktop/src/app_owned_config.rs apps/desktop/src/settings.rs apps/desktop/src/main.rs
git commit -m "feat(desktop): add 0600 remotes_meta sidecar and private async UiPrefs persistence"
```

---

### Task 5: Modernize `SessionState` & `SessionStore` for Arc Single-Window & Honest Lazy Probing

**Files:**
- Modify: `apps/desktop/src/session.rs`
- Modify: `apps/desktop/src/store.rs`

**Interfaces:**
- Produces in `session.rs`:
  - `#[derive(Debug, Clone, Copy, PartialEq, Eq)] pub enum ProbeStatus { Unprobed, Connected, Failed }`
  - `#[derive(Debug, Clone, PartialEq, Eq)] pub enum RemoteSource { ManagedOAuth, AppOwned, Imported }`
  - `#[derive(Debug, Clone, PartialEq, Eq)] pub struct SidebarRemote { pub raw_name: String, pub display_name: String, pub backend: Option<String>, pub source: RemoteSource, pub probe_status: ProbeStatus, pub is_app_owned: bool }`
  - `#[derive(Debug, Clone, Copy, PartialEq, Eq)] pub enum WorkspaceView { Browse, Recent, Transfers }`
  - `#[derive(Debug, Clone, Copy, PartialEq, Eq)] pub enum ActiveSheet { None, CommandSearch, AddCloud, Settings, Help }`
  - `impl SessionState`:
    - `pub fn sidebar_remotes(&self) -> Vec<SidebarRemote>` (includes OAuth shells, ALL `app_owned_remotes`, and ALL `remotes`; honest `ProbeStatus` — never `Connected` before live probe!)
    - `pub fn configured_remote_count(&self) -> usize`
    - `pub fn should_show_welcome(&self) -> bool` (`true` ONLY when `configured_remote_count() == 0` OR `Connection::MissingRclone` / `Broken(_)`)
    - `pub fn workspace_view(&self) -> WorkspaceView` & `pub fn active_sheet(&self) -> ActiveSheet`
    - `pub fn sidebar_collapsed(&self) -> bool` & `pub fn folder_filter_open(&self) -> bool`
    - `pub fn pane_split_ratio(&self) -> f32` (clamped `[0.25, 0.75]`, default `0.5`)
  - New `Command` variants: `ToggleSidebar`, `SetFolderFilterOpen(bool)`, `OpenSheet(ActiveSheet)`, `CloseSheet`, `SetWorkspaceView(WorkspaceView)`, `SetSplitRatio(f32)`, `SelectAccount(String)`
  - Deprecate/remove multi-tab `TabsState` pool (`SessionStore` holds `SessionState` directly, while keeping `Route` parsing compatibility for `window.txt`: legacy `Home`/`Search`/`Accounts`/`Settings` map to `Browse` + initial sheet if appropriate, defaulting startup with remotes directly to `WorkspaceView::Browse`!).
- Produces in `store.rs`:
  - `SessionStore::new(prefs: &UiPrefs)` (no `tabs: TabsState`), `auto_open_initial_remote()` triggered when first probe discovers `>= 1` configured remote and no path is open yet (preferring `prefs.last_remote` or first configured remote — triggering a single lazy `lsjson --max-depth 1` live probe instead of probing all accounts concurrently!).
  - Off-UI-thread `RefreshRollback` effect executing `ConfigSink::rollback_state()` in `cx.background_spawn` instead of blocking UI thread.
  - Updates `verified_imported` / `failed_imported` / `verified_app_owned` / `failed_app_owned` inside `finish_listing` so listing any remote updates its `ProbeStatus` honestly!

- [ ] **Step 1: Write failing unit tests in `session.rs` for unprobed visibility, welcome gate, auto-entry, and Arc workspace state**

Add unit tests in `apps/desktop/src/session.rs`:
- `unprobed_app_owned_and_imported_remotes_appear_in_sidebar_with_unprobed_status`: set `app_owned_remotes = ["nas"]` and `remotes = ["work"]` without live probe; assert `sidebar_remotes()` returns both with `ProbeStatus::Unprobed` and `should_show_welcome() == false`.
- `listing_success_promotes_remote_to_connected_and_failure_to_failed`: simulate `Event::ListingFinished` `Ok` and `Err` for both `app/nas` and `work`; assert `ProbeStatus` transitions accurately.
- `welcome_shows_only_when_zero_configured_remotes_or_broken_rclone`: verify `Connection::NoRemotes` + empty `app_owned_remotes` => `true`, adding 1 `app_owned_remote` => `false`.
- `legacy_routes_map_cleanly_to_arc_workspace_and_sheets`: verify `Route::Search`/`AddCloud`/`Settings` map cleanly without panic.

- [ ] **Step 2: Run tests to verify failure**

Run: `cargo test -p olyvo-desktop unprobed_app_owned_and_imported`
Expected: FAIL.

- [ ] **Step 3: Refactor `session.rs` and `store.rs`**

- Remove `TabsState` multi-tab machinery from `session.rs` and `store.rs` (update the old multi-tab tests in `session.rs` cleanly to test the new single-window `SessionState` / `WorkspaceView` / `ActiveSheet` / `ProbeStatus` transitions).
- Ensure `store.rs` wires `app_owned_meta::load_remotes_meta` into `SidebarRemote::backend`/`display_name`, moves `rollback_state()` into `cx.background_spawn`, and triggers lazy initial browse on first probe completion.

- [ ] **Step 4: Run tests and clippy**

Run: `cargo test -p olyvo-desktop session:: && cargo test -p olyvo-desktop store::`
Expected: PASS (note: temporarily check `app.rs` compilation only after Wave 2/3 or update minimal shims in `app.rs`? Wait — `cargo test -p olyvo-desktop` compiles the whole `olyvo-desktop` crate! Let's ensure `app.rs`/`main.rs` compile cleanly at every commit, OR keep `TabsState` thin compatibility aliases in `session.rs` / `store.rs` ONLY until Task 11 deletes `app.rs`! Wait: that is a super smart detail — keeping tiny `#[allow(dead_code)]` adapter methods like `pub(crate) fn active_tab_id(&self) -> u64 { 0 }` or updating `app.rs` call sites lightly ensures **every single intermediate commit compiles and passes `cargo test --workspace` with zero broken commits**!). Let's explicitly state that in Task 5: keep minimal compile-compatibility in `app.rs` until Task 7/11 swaps in `shell/mod.rs` so `cargo test --workspace` stays green on every commit!

- [ ] **Step 5: Commit Task 5**

```bash
git add apps/desktop/src/session.rs apps/desktop/src/store.rs apps/desktop/src/app.rs apps/desktop/src/settings.rs
git commit -m "feat(desktop): modernize SessionState for Arc workspace and honest lazy remote probing"
```

---

## Wave 2: Modular `.cached()` Views & Virtualized Browse

### Task 6: Pre-Computed `RowDisplayData` & Virtualized `FileListView`

**Files:**
- Create: `apps/desktop/src/views/mod.rs`
- Create: `apps/desktop/src/views/file_list.rs`
- Modify: `apps/desktop/src/main.rs` (`mod views;`)

**Interfaces:**
- Produces in `views/file_list.rs`:
  - `#[derive(Debug, Clone, PartialEq, Eq)] pub(crate) struct RowDisplayData { pub name: SharedString, pub size_label: SharedString, pub modified_label: SharedString, pub is_dir: bool, pub kind_icon: IconName, pub kind_label: &'static str }`
  - `pub(crate) fn build_row_display_data(entry: &CloudEntry) -> RowDisplayData` (pre-formats `human_bytes` / `"—"` and `format_modified_short` once per snapshot)
  - `pub(crate) struct FileListView` (`Entity` renderable with `.cached(...)`, owns `UniformListScrollHandle` + `FocusHandle` + `250ms` hover-dwell state + type-ahead buffer + `300ms` delayed spinner threshold)
  - Callbacks/actions: `on_open_or_enter`, `on_copy_selected`, `on_inspect_selected`, `on_activate_pane`

- [ ] **Step 1: Write failing tests for `build_row_display_data`, keyboard range/modifier rules, and `RowDensity`**

In `apps/desktop/src/views/file_list.rs` (separate explicit-import `mod tests`):
- `row_display_data_precomputes_dir_placeholder_and_file_size`: verify folder yields `size_label == "—"` and `is_dir == true`; file yields formatted size (`"14.8 MB"` / `"1.0 KB"`) and kind icon/label.
- `hover_dwell_threshold_is_250ms_and_spinner_delay_is_300ms`: verify timing constants match spec (`250ms` hover tooltip dwell, `300ms` loading indicator delay).

- [ ] **Step 2: Run test to verify failure**

Run: `cargo test -p olyvo-desktop views::file_list`
Expected: FAIL.

- [ ] **Step 3: Implement `views/file_list.rs` with `uniform_list`, `TextOverflow::TruncateMiddle`, `tnum`, and `group_hover()` action pills**

- Subscribe to `SessionStore` only recomputing `Vec<RowDisplayData>` when the pane's listing snapshot, filter, or sort generation actually changes.
- Render sticky `28px` sortable 3-column header (`名称`, `大小`, `修改时间`) + virtualized `uniform_list` (`36px` comfortable / `28px` compact) + hover-revealed right-aligned icon pill (`打开/进入`, `复制到…`, `详情`) using `group()`/`group_hover()`.
- Implement click, `Cmd`-click, `Shift`-click, `Cmd+A`, arrow/Shift+arrow/Home/End/PageUp/PageDown, `Enter`, `Backspace`, type-ahead jump, `Cmd+Shift+C`, `Cmd+C`/`Cmd+V`.
- Render honest empty state ("此文件夹为空") and inline 4-part error recovery card keeping path and selection intact.

- [ ] **Step 4: Run tests and clippy**

Run: `cargo test -p olyvo-desktop views::file_list && cargo clippy -p olyvo-desktop --all-targets -- -D warnings`
Expected: PASS.

- [ ] **Step 5: Commit Task 6**

```bash
git add apps/desktop/src/views/ apps/desktop/src/main.rs
git commit -m "feat(desktop): build virtualized FileListView with uniform_list and hover micro-actions"
```

---

### Task 7: Vibrant `SidebarView`, `44px` `WorkspaceHeaderView`, `InspectorView` & `OlyvoApp` Shell

**Files:**
- Create: `apps/desktop/src/views/sidebar.rs`
- Create: `apps/desktop/src/views/header.rs`
- Create: `apps/desktop/src/views/inspector.rs`
- Create: `apps/desktop/src/shell/mod.rs`
- Modify: `apps/desktop/src/main.rs` (swap `app::OlyvoApp` -> `shell::OlyvoApp`, configure `WindowBackgroundAppearance::Blurred` + transparent `TitlebarOptions` + `app_owns_titlebar_drag: true`, call `theme::register_root_plugin(cx)` after `init(cx)`, remove `NewTab`/`CloseTab` bindings)

**Interfaces:**
- Produces:
  - `SidebarView` (`220px ↔ 0px` spring animation, top `76px` traffic-light drag spacer + collapse icon, `⌘K` search pill, `"我的云盘"` with `SidebarGroup::suffix` `[+]` and per-remote accent/probe dots + tooltips, `最近文件`/`传输历史`, bottom `+ 添加网盘` / task badge / `⚙` settings)
  - `WorkspaceHeaderView` (`44px` unified bar, `WindowControlArea::Drag`, collapsible `⌘F` inline filter pill, `⌘R` refresh with one-shot `Instant` spin, Dual-Pane toggle, `⌘I` Inspector toggle; plus compact `40px` per-pane headers in ArcMD Split-Card mode with `复制到对侧 →`)
  - `InspectorView` (`280px` slide-in with `Presence`/spring, human type, `tnum` size/time, M35 capability summary, primary actions, collapsible `技术信息`)
  - `shell::OlyvoApp` holding the `.cached()` regional entities, 3 `AsyncSignal` `cx.spawn` wakeup loops (ZERO idle timers!), conditional `1s` elapsed timer active ONLY when `transfers.has_active() || downloads.has_active()`, and clean Welcome Card when `should_show_welcome()` is true.

- [ ] **Step 1: Write failing unit tests for shell wakeup gating and Welcome/Browse routing**

In `apps/desktop/src/shell/mod.rs` (explicit-import `mod tests`):
- `idle_elapsed_timer_is_disabled_when_no_active_tasks`: verify `needs_elapsed_ticker(false, false) == false` and `needs_elapsed_ticker(true, false) == true`.
- `split_ratio_clamps_to_safe_pane_bounds`: verify dragging below `320px` min pane width clamps cleanly and double-click resets to `0.5`.

- [ ] **Step 2: Run test to verify failure**

Run: `cargo test -p olyvo-desktop shell::`
Expected: FAIL.

- [ ] **Step 3: Implement `sidebar.rs`, `header.rs`, `inspector.rs`, `shell/mod.rs`, and wire `main.rs`**

- Note: until Tasks 8–11 finish replacing the sheets (`command_search`, `recent`, `transfers`, `transfer_pill`, `copy_sheet`, `add_cloud_sheet`, `settings_sheet`, `download_sheet`, `receipt_sheet`, `help_sheet`), `shell/mod.rs` can temporarily invoke existing dialogs/views or stubs wired cleanly so the binary compiles and runs at this commit!
- Ensure ArcMD split-card mode renders two `12px` rounded cards separated by a `10px` vibrant gap with a hover-fading vertical pill splitter (double-click 50/50) and a `2px` brand focus border on the active card.
- Ensure `WindowBackgroundAppearance::Blurred` and `traffic_light_position: Some(point(px(14.), px(14.)))` are set in `main.rs`, and wire `cx.observe_window_appearance(window, ...)` so `ThemePreference::System` re-syncs `Theme` and `Palette` live on macOS Dark/Light switches.

- [ ] **Step 4: Run workspace check & tests**

Run: `python3 scripts/check_scaffold.py && cargo test -p olyvo-desktop`
Expected: PASS.

- [ ] **Step 5: Commit Task 7**

```bash
git add apps/desktop/src/views/sidebar.rs apps/desktop/src/views/header.rs apps/desktop/src/views/inspector.rs apps/desktop/src/shell/ apps/desktop/src/main.rs
git commit -m "feat(desktop): switch to Arc Floating Canvas shell with cached Sidebar, Header, Split-Card Dual Pane, and Inspector"
```

---

## Wave 3: Search Overlay, History, Transfer Pill & Contextual Sheets

### Task 8: `⌘K` Global Cross-Cloud Search Overlay (`CommandSearchOverlay`)

**Files:**
- Create: `apps/desktop/src/views/command_search.rs`
- Modify: `apps/desktop/src/views/mod.rs` and `apps/desktop/src/shell/mod.rs`

**Interfaces:**
- Produces:
  - `pub(crate) struct CommandSearchOverlay` (`640px` centered modal overlay with `160ms` entrance, autofocused `InputState`, connected to `SessionStore` / `CatalogService` with 150ms debounce & `SearchRequestId`)
  - States: Index OFF (clean privacy opt-in card creating DB ONLY upon user click), Scanning Notice + Cancel, Searching, Empty, Error (4-part template), Grouped Account Results (max 50/account + `stale`/`partial`/`truncated` badges + match highlighting)
  - Actions: `定位` (live parent re-list -> highlight in Browse), `打开` (re-list -> `DownloadService`), `复制到…` (re-list -> clear input focus -> open `CopySheet`), `复制路径`

- [ ] **Step 1: Write failing unit tests for IME focus-clear safety and sentinel token redaction in search rendering**

In `apps/desktop/src/views/command_search.rs`:
- `closing_or_pivoting_search_clears_input_focus_flag`: verify state transition clears active search focus before handing off to `CopySheet`.
- `search_row_labels_never_contain_sentinel_tokens`: construct mock account/hit view model, assert sentinel secret strings never appear in formatted row strings.

- [ ] **Step 2: Run test to verify failure**

Run: `cargo test -p olyvo-desktop views::command_search`
Expected: FAIL.

- [ ] **Step 3: Implement `views/command_search.rs` and mount in `shell/mod.rs`**

Ensure `Esc` closes the overlay cleanly and releases focus from `InputState` before any modal handoff (for macOS Pinyin IME candidate safety).

- [ ] **Step 4: Run tests**

Run: `cargo test -p olyvo-desktop views::command_search && cargo clippy -p olyvo-desktop --all-targets -- -D warnings`
Expected: PASS.

- [ ] **Step 5: Commit Task 8**

```bash
git add apps/desktop/src/views/command_search.rs apps/desktop/src/views/mod.rs apps/desktop/src/shell/mod.rs
git commit -m "feat(desktop): add Cmd-K global cross-cloud search overlay with privacy opt-in and live revalidation"
```

---

### Task 9: `RecentView`, `TransfersView` & Floating `TransferPillView`

**Files:**
- Create: `apps/desktop/src/views/recent.rs`
- Create: `apps/desktop/src/views/transfers.rs`
- Create: `apps/desktop/src/views/transfer_pill.rs`
- Modify: `apps/desktop/src/views/mod.rs` and `apps/desktop/src/shell/mod.rs`

**Interfaces:**
- Produces:
  - `RecentView` (`.cached()` main-island view keeping M32's index-backed recent files & local journal copy records strictly separated, with `truncated`/`partial`/`stale` notices and hover-revealed `定位`/`打开`/`复制` actions)
  - `TransfersView` (`.cached()` main-island view displaying full durable `transfers.jsonl` history + in-session active/recent runs, offering `重试` -> `CopySheet` and `查看回执` -> `ReceiptSheet` for in-session runs only!)
  - `TransferPillView` (`.cached()` bottom-right floating pill `36px ↔ 380×320px` spring expansion; hidden when idle unless interrupted/active/unseen-completed; caps progress bar at `99%` until verification completes; `取消` shows `"正在取消…"` until child kill+reap confirms `Cancelled`; surfaces crashed `Interrupted` runs in amber on first paint)

- [ ] **Step 1: Write failing tests for 99% verification cap, pill visibility rules, and cancel-reap label**

In `apps/desktop/src/views/transfer_pill.rs`:
- `pill_hides_when_idle_and_no_unseen_or_interrupted_runs`: verify `should_show_pill(...)`.
- `progress_caps_at_99_percent_before_verification_completes`: verify a running/verifying transfer with all bytes copied still reports `<= 99%` until terminal verified state.
- `cancelling_state_never_claims_cancelled_before_reap`: verify `TaskState::Cancelling` maps to `"正在取消…"`, not `"已取消"`.

- [ ] **Step 2: Run test to verify failure**

Run: `cargo test -p olyvo-desktop views::transfer_pill`
Expected: FAIL.

- [ ] **Step 3: Implement `recent.rs`, `transfers.rs`, `transfer_pill.rs` and wire into `shell/mod.rs`**

Preserve M32 honest separation in `RecentView`, and reuse pure formatting helpers from `transfers.rs` (migrating them into `views/transfers.rs` before old `transfers.rs` is removed in Task 11).

- [ ] **Step 4: Run tests**

Run: `cargo test -p olyvo-desktop views::recent && cargo test -p olyvo-desktop views::transfers && cargo test -p olyvo-desktop views::transfer_pill`
Expected: PASS.

- [ ] **Step 5: Commit Task 9**

```bash
git add apps/desktop/src/views/recent.rs apps/desktop/src/views/transfers.rs apps/desktop/src/views/transfer_pill.rs apps/desktop/src/views/mod.rs apps/desktop/src/shell/mod.rs
git commit -m "feat(desktop): add RecentView, TransfersView, and floating TransferPillView"
```

---

### Task 10: Two-Step `CopySheet`, `ReceiptSheet` & `DownloadSheet`

**Files:**
- Create: `apps/desktop/src/views/sheets/mod.rs`
- Create: `apps/desktop/src/views/sheets/copy_sheet.rs`
- Create: `apps/desktop/src/views/sheets/receipt_sheet.rs`
- Create: `apps/desktop/src/views/sheets/download_sheet.rs`
- Modify: `apps/desktop/src/main.rs` / `apps/desktop/src/shell/mod.rs`

**Interfaces:**
- Produces:
  - `CopySheet`: Two-step state machine (`Step::PickDestination` | `Step::PlanAndApprove`). Two-pane triggers skip Step 1 (prefilling opposite pane with `"更改目标"` back link); single-pane / `⌘K` / Recent / Inspector / `Cmd+Shift+C` triggers open Step 1 filtering compatible targets (`source.is_app_owned() == dest.is_app_owned()`), letting user browse folders before running `plan_remote_with_client`. Step 2 shows exact counts, **one** crisp safety callout (`默认跳过同名 · 只复制，绝不覆盖或删除`), M35 capability level, and `开始后台复制` (`ApprovedTransfer` -> `TransferService`).
  - `ReceiptSheet`: Renders `domain::TransferReceipt` via existing `receipt.rs` vocabulary (`copied — unverified`, `verified — size`, `verified — SHA-256`, `skipped — same name`, `failed — reason`), partial artifacts, and unified 4-part failure panel.
  - `DownloadSheet`: Observes `DownloadService` (`0700` temp dir, determinate/honest indeterminate bar, cancel kill+reap) and launches `Command::new("open")` strictly off the UI thread (`cx.background_executor().spawn(...)`).

- [ ] **Step 1: Write failing tests for cross-config compatibility filter, two-pane auto-skip, and off-UI-thread `open`**

In `apps/desktop/src/views/sheets/copy_sheet.rs`:
- `destination_compatibility_blocks_cross_config_pairs`: verify `app/nas` is disabled when source is `gdrive:foo` (and vice versa) with clear reason text.
- `two_pane_trigger_prefills_opposite_pane_and_starts_in_plan_step`: verify `Step::PlanAndApprove` is entered immediately when opposite pane exists and is compatible.

- [ ] **Step 2: Run test to verify failure**

Run: `cargo test -p olyvo-desktop views::sheets::copy_sheet`
Expected: FAIL.

- [ ] **Step 3: Implement `views/sheets/{mod.rs, copy_sheet.rs, receipt_sheet.rs, download_sheet.rs}` and wire in `shell/mod.rs`**

Ensure `CopySheet` cancels only its read-only planning `CancelToken` on drop — never a started `TransferService` run! Ensure `DownloadSheet`'s open action uses `cx.background_executor().spawn`.

- [ ] **Step 4: Run tests**

Run: `cargo test -p olyvo-desktop views::sheets`
Expected: PASS.

- [ ] **Step 5: Commit Task 10**

```bash
git add apps/desktop/src/views/sheets/ apps/desktop/src/shell/mod.rs apps/desktop/src/main.rs
git commit -m "feat(desktop): add two-step CopySheet, ReceiptSheet, and non-blocking DownloadSheet"
```

---

### Task 11: `AddCloudSheet`, `SettingsSheet`, `HelpSheet` & Legacy Monolith Cleanup

**Files:**
- Create: `apps/desktop/src/views/sheets/add_cloud_sheet.rs`
- Create: `apps/desktop/src/views/sheets/settings_sheet.rs`
- Create: `apps/desktop/src/views/sheets/help_sheet.rs`
- Modify: `apps/desktop/src/views/sheets/mod.rs` and `apps/desktop/src/shell/mod.rs`
- Modify: `apps/desktop/src/main.rs` (drop dead legacy module declarations)
- Delete: `apps/desktop/src/app.rs`, `browse.rs`, `search.rs`, `add_cloud.rs`, `copy_plan.rs`, `destination_picker.rs`, `download_dialog.rs`, `transfers.rs`, `design.rs`, `ui.rs`, `help.rs`
- Modify: `apps/desktop/src/transfers_tests.rs` (update imports from `crate::transfers` -> `crate::views::transfers` so all 6 journal-summary/retry safety tests stay intact)

**Interfaces:**
- Produces:
  - `AddCloudSheet`: 3-segment modal (`快捷连接 OAuth` | `全部 71 种协议 (rclone)` | `已连接与回滚`) preserving OAuth Keychain `probe_write` gating (honest `-34018` message) and all S7a/S7b/S7c schema filtering, masked `Sensitive`/`IsPassword` fields, ADR-0012 pre-write exposure confirmation, and user-confirmed rollback.
  - `SettingsSheet`: Appearance (`跟随系统` / `深色` / `浅色` + Row Density `舒适 36px` / `紧凑 28px`), Privacy & Index (global & per-account toggles, scan/cancel, physical clear DB/WAL/SHM), Basic Diagnostics (rclone binary path & version, data dir path, rollback status — NO unbuilt R5 diagnostics export button!).
  - `HelpSheet`: Generated from real registered keybindings (fixing stale `"Cmd-K 即将支持"` text!).

- [ ] **Step 1: Write failing tests for sentinel token redaction across new sheets and real `Cmd-K` help table**

In `apps/desktop/src/views/sheets/add_cloud_sheet.rs` & `help_sheet.rs`:
- `add_cloud_confirmation_masks_secrets_and_redacts_sentinel`: assert `Sensitive=true`/`IsPassword=true` fields render `"已设置"` only and sentinel secret strings never leak into rendered labels unless user explicitly clicks the post-warning command reveal.
- `help_sheet_lists_cmd_k_as_active_not_coming_soon`: assert help entries contain `Cmd-K` / `Ctrl-K` without `"即将支持"`.

- [ ] **Step 2: Run test to verify failure**

Run: `cargo test -p olyvo-desktop views::sheets::add_cloud_sheet && cargo test -p olyvo-desktop views::sheets::help_sheet`
Expected: FAIL.

- [ ] **Step 3: Implement `add_cloud_sheet.rs`, `settings_sheet.rs`, `help_sheet.rs`, wire into `shell/mod.rs`, and remove legacy view files**

Migrate any pure formatting helpers needed (`human_bytes`, `format_modified_short`, `summary_label`) into a clean `apps/desktop/src/views/format.rs` (and migrate `transfers_tests.rs` assertions into `views/transfers.rs` or `transfer_service.rs` so zero test coverage is lost!). Keep `receipt.rs` / `feedback.rs` pure model formatters if reused, removing unused `Dialog` code.

- [ ] **Step 4: Run full automated verification**

Run:
```bash
python3 scripts/check_scaffold.py
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
```
Expected: ALL pass cleanly with zero dead-code warnings.

- [ ] **Step 5: Commit Task 11**

```bash
git add -A apps/desktop/src/
git commit -m "feat(desktop): add AddCloudSheet, SettingsSheet, HelpSheet and remove legacy monolith views"
```

---

## Wave 4: Real macOS GUI Observation, IME QA & Documentation Sync

### Task 12: Real macOS GUI Screenshot Verification, Polish & Docs Sync

**Files:**
- Modify (if visual QA exposes layout/contrast/IME glitches): targeted `apps/desktop/src/` fixes
- Modify: `docs/DECISIONS.md`, `docs/DESIGN.md`, `docs/TASKS.md`, `CHANGELOG.md`

- [ ] **Step 1: Launch `olyvo-desktop` and verify zero idle CPU / smooth rendering**

Run: `cargo run -p olyvo-desktop` (on real macOS display).
Verify idle CPU/wakeups stay flat when no transfer/scan runs, and inspect startup memory footprint.

- [ ] **Step 2: Capture & inspect macOS GUI screenshots in BOTH Dark Vibrant and Light Vibrant modes**

Verify every item on the spec §7.2 checklist on real macOS screen captures:
1. Initial launch: blurred translucent sidebar hosting native traffic lights + `12px` rounded floating card (both 0-remote Welcome and active Browse states)
2. Sidebar `⌘\` collapse/expand & `⌘F` expandable inline folder filter
3. Large folder scroll smoothness + hover-revealed row icon pill (`打开`/`复制`/`详情`)
4. ArcMD Split-Card Dual Pane (`10px` divider, hover pill splitter, `2px` active border, `复制到对侧 →`)
5. `⌘K` Cross-Cloud Search overlay + macOS Chinese Pinyin IME input & clean focus transfer into `CopySheet` (no lingering candidate window)
6. `⌘I` Inspector slide-in & Two-step `CopySheet`
7. Floating `TransferPillView` collapsed/expanded + `ReceiptSheet`, `RecentView`, `TransfersView`, `AddCloudSheet` (71 protocols search & confirmation), `SettingsSheet` theme/density switch

Fix any observed alignment, clipping, contrast, or IME focus bugs before proceeding.

- [ ] **Step 3: Sync repository docs honestly**

Update `docs/DECISIONS.md` (ADR-0005 addendum for `uniform_list` + `OlyvoRootPlugin` + `Palette`, ADR-0007/0008 refresh for single-window Arc layout removing multi-tab bar), `docs/DESIGN.md` (updated anatomy & screenshot evidence), `docs/TASKS.md`, and `CHANGELOG.md`, reporting exact observed vs unobserved items honestly.

- [ ] **Step 4: Final post-edit verification gate**

Run:
```bash
python3 scripts/check_scaffold.py
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
```
Expected: ALL pass cleanly.

- [ ] **Step 5: Final Commit**

```bash
git add docs/ CHANGELOG.md apps/desktop/
git commit -m "docs: update architecture decisions, design contract, and QA evidence for Arc refactor"
```
