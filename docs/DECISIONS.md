# Architecture decision records

Status vocabulary: **accepted** = decided; **provisional** = temporary; **superseded** = replaced; **accepted (design)** = design approved, implementation still gated by the listed approvals. New records are additive; do not rewrite old ones except for dated update notes.

## Index

| ADR | Date | Status | Subject |
| --- | --- | --- | --- |
| 0001 | 2026-11-08 | accepted | Native Rust + GPUI Kit |
| 0002 | 2026-11-08 | accepted | Read-only rclone subprocess |
| 0003 | 2026-11-08 | accepted, partially implemented | Explicit staged writes |
| 0004 | 2026-11-08 | provisional | Olyvo name |
| 0005 | 2026-11-09 | accepted | UI from GPUI Kit components and theme tokens |
| 0006 | 2026-11-15 | accepted | Durable local transfer journal |
| 0007 | 2026-11-15 | accepted | Product direction B: search-first multi-cloud workbench |
| 0008 | 2026-11-15 | accepted | Keep GPUI Kit, rewrite the shell and orchestration |
| 0009 | 2026-11-15 | accepted (design) | In-app OAuth + Keychain + short-lived access token |
| 0010 | 2026-11-15 | accepted (design) | Catalog: SQLite FTS5 + app-layer CJK bigram, opt-in |
| 0011 | 2026-11-15 | accepted | macOS first, cross-platform retained |
| 0012 | 2026-11-17 | accepted; S7a–S7c implemented | App-owned rclone config: approved A-route exception |
| 0013 | 2026-11-20 | accepted; implemented | Cross-platform app-owned `rclone authorize` OAuth & unified `0600` persistence |
| 0014 | 2026-11-21 | accepted; implemented | Safe same-directory rename, optimistic-locking edit write-back, optional Google Drive writable scopes |
| 0015 | 2026-11-23 | accepted; implemented | ADR-0013 is the only v1 desktop OAuth path; `keychain-oauth` becomes an opt-in feature |
| 0016 | 2026-12-18 | accepted; implemented | Signed in-app auto-update for macOS: signed feed, staged verification and rollback |
| 0017 | 2026-12-20 | accepted; implemented | Local rclone only: no bundling; Homebrew-managed install/update |

## ADR-0001: Native Rust + GPUI Kit

Date: 2026-11-08. Status: accepted.

Why: desktop UX needs dense lists, split panes, keyboard navigation and native background operations; GPUI Kit is a packaged, version-aligned component layer. Cost: unstable pre-1.0 APIs and OS build requirements. Keep the domain crate UI-agnostic.

Update 2026-11-09: pin moved to `=0.9.0` (GPUI snapshot 0.3.10 → 0.3.11) after verifying release notes — the only breaking change was public theme structs becoming `#[non_exhaustive]`, unused here — with zero source changes, green fmt/clippy/tests, and a successful window boot.

Update 2026-11-15: GPUI Kit 0.9.1 was released on 2026-11-09 and includes a dependency security upgrade (`rustls-webpki` / `webpki-root-certs`, CVE-2026-111943; the advisory detail was unavailable and severity is unconfirmed). The repository stays pinned to `=0.9.0` until a human approves a separate upgrade task. The stack choice and its **exit conditions** are now recorded in ADR-0008; the 2026-11-15 stack evaluation found GPUI Kit competitive only after migration cost and DnD scope are discounted.

Update 2026-11-20: owner-approved Wave 0 stack upgrade moved the pin to `gpui-kit = "=0.10.0"` (`gpui-pre 0.3.12`, default renderer backend — `gpui-fast` is not enabled; `rustls-webpki 0.103.17`, superseding the pending 0.9.1 security upgrade) and refreshed approved workspace dependencies to latest stable releases (`rusqlite = "=0.43.0"` / `libsqlite3-sys 0.40.0`, `sha2 = "=0.11.1"`, `base64 = "=0.23.1"`, `rand = "0.10"` / `0.10.4`, `zeroize 1.9.2`, `serde_json` shared with `apps/desktop` from root `[workspace.dependencies]`). Only `rand 0.10` trait imports (`rand::Rng` in `apps/oauth-spike` and `rand::{TryRng, rngs::SysRng}` in `crates/oauth/src/entropy.rs`) required minor source adaptation; no new dependency categories were added.

Update 2026-12-08: owner-requested stack refresh to the latest published versions. Pin moved to `gpui-kit = "=0.13.0"` (`gpui-pre 0.3.16`, `gpui-base`/`gpui-component` 0.13.0, released 2026-12-07; default `gpui-pre` backend, `gpui-fast` still not enabled). Workspace pins refreshed to `sha2 = "=0.11.3"`, `ureq = "=3.6.0"` (still rustls, default features off), `url = "=2.5.9"`, and `serde_json 1.0.157` in the lock; `base64 =0.23.1`, `rusqlite =0.43.0`, `unicode-normalization =0.1.26`, `rand 0.10.4`, `core-foundation 0.10.1`, `security-framework-sys 2.17.0`, `zeroize 1.9.2` and Rust `1.100.1` were already the latest stable releases. Source adaptation was confined to `apps/desktop/src/main.rs`: `WindowBounds::centered` now takes `(Option<DisplayId>, size, cx)` and `gpui_kit::open_window` returns a `Task<Result<…>>`, so the startup path awaits it in `cx.spawn`, records `window_open_ms` on success, and prints plus quits on failure instead of silently detaching. `cargo check --workspace --all-targets` is clean, `cargo test --workspace` passes **1,196 / 3 ignored**, and `gpui-kit/test-support` remains unusable because `gpui-pre 0.3.16` requires the unpublished `gpui-pre-bench-metrics =0.3.16`.

## ADR-0002: Read-only rclone subprocess

Date: 2026-11-08. Status: accepted.

Why: rclone is mature and multi-provider; no need to reimplement protocols. Start with process invocation without shell and without exposing the privileged RC endpoint. Limit scope to `listremotes`/`lsjson`/`version` until an audited worker exists.

Update 2026-11-15: copy-only writes (`copy`/`copyto` with `--ignore-existing`) are now implemented in the same argv-safe style. OAuth-managed accounts add a memory-only config and a short-lived access token (ADR-0009). RC remains excluded. The adapter must not write a config file or invoke `rclone config` on the user's behalf.

Update 2026-11-17: ADR-0012 records a **narrow, owner-approved exception** for an app-owned `~/Library/Application Support/Olyvo/rclone.conf` used by the approved generic rclone-config capability. It does **not** authorize touching the user’s `~/.config/rclone/rclone.conf` or any user-selected config, and the managed OAuth path still uses memory-only `--config=`. RC and `rclone authorize` remain excluded.

Update 2026-11-20: ADR-0013 records the owner-approved S7d extension allowing controlled `rclone --config= authorize` and app-owned `0600` OAuth token persistence on macOS and Windows (without touching user `~/.config/rclone/rclone.conf`); RC, `sync`/`delete`/`move`/`purge`/overwrite, and logging secrets/stderr remain forbidden.

## ADR-0003: Explicit, staged writes

Date: 2026-11-08. Status: accepted as a safety principle; partially implemented.

All copy jobs require plan + approval + persistent job state + verification. Never implicitly delete originals. The copy-only path (T05/T05b) implements plan, approval, journal-before-write and presence/size verification. Destructive operations (delete, move, overwrite, sync) remain **unimplemented and unapproved**; any future proposal needs a confirmation UI, dry run, conflict strategy, partial-artifact reporting and replayable fault-injection tests.

## ADR-0004: Name is provisional

Date: 2026-11-08. Status: provisional.

“Olyvo” is a temporary working brand, not legally cleared. Avoid registering domains or publishing official installers without trademark and app-store collision checks. Provider OAuth verification requires a public homepage and privacy policy, so the brand must be settled before production OAuth submission.

## ADR-0005: UI is built from GPUI Kit components and theme tokens

Date: 2026-11-09. Status: accepted.

Why: the first bootstrap UI hand-rolled lists, breadcrumbs, focus and keyboard handling with hardcoded hex colors. That duplicated behavior the Kit already ships (virtual scrolling, row selection, keyboard navigation, accessibility semantics) and diverged from its visual system. The desktop UI composes Sidebar, DataTable, Alert, Button, Icon, Spinner and StatusBar, reads colors from `cx.theme()`, uses `SharedString` for persistent text, and routes keyboard commands through typed Actions with key bindings. Cost: the UI is coupled to pre-1.0 Kit component APIs; upgrades require reading release notes and re-verifying the surface. The rewritten shell keeps this rule.

Update 2026-11-20 (Arc Floating Canvas Wave 1–3): `apps/desktop/src/theme/{palette.rs, root_plugin.rs}` centralize `OlyvoRootPlugin`, WCAG AA `Palette` tokens, and `apply_theme_tuning(cx)`. `views/file_list.rs` replaces the Kit `DataTable`/`EchoTracker` workaround with GPUI `uniform_list` (`36px`/`28px` `RowDensity`, `250ms` hover dwell, `300ms` delayed spinner, middle-truncated filenames, tabular figures, keyboard type-ahead, and direct selection projection from `SessionState`), while keeping Kit `Sidebar`, `Button`, `Icon`, `Input`, `Spinner`, `Dialog`, `Alert`, `WindowExt`, and `cx.theme()` tokens across the shell and sheets.

## ADR-0006: Durable local transfer journal

Date: 2026-11-15. Status: accepted.

Why: T05 appended only a terminal summary line, so a crash or force quit during a copy left no local trace — remote files may have been written that Olyvo could not explain afterwards. `docs/SECURITY.md` requires persisting a transfer **before** execution.

Decision: a small `crates/journal` crate (`olyvo-journal`, no GPUI, no rclone) owns an append-only line-delimited JSON journal, `transfers.jsonl`, in the per-user data directory:

- `{"event":"started",…}` is written and `sync_data()`-flushed before the first remote write. If it cannot be persisted, **no copy starts**.
- `{"event":"finished",…}` carries the terminal state, per-item status and verification issues.
- `olyvo-domain::fold_journal` replays events into `CopyRecord`s. A `started` without `finished` is `Interrupted`. Any event that does not replay into a validated run — unknown id, non-terminal state, duplicate id, mismatched item list, non-cloud/invalid path, traversal item name, recursive destination — is counted and dropped instead of trusted.
- Retrying a recorded run reopens the normal confirmation dialog; nothing is retried automatically. The copy path keeps `--ignore-existing`, so a retry can never overwrite.
- The journal stores names, `is_dir` flags and statuses only: no contents, sizes, credentials or rclone output.

Costs: one journal read at startup, two fsyncs per copy run, and an on-disk format that must stay backward compatible — the wire tokens are pinned by a test.

Update 2026-11-15: the per-file manifest work (ADR-0007 / Phase 1) adds per-item completion events so a crash preserves confirmed files; the event format must remain additive and old builds must drop unknown events. The data directory and journal file are currently created with the default umask (`0755`/`0644`); target is `0700`/`0600` (task F4). The plain-text journal is metadata and can be deleted, which clears the history.

### Addendum 2026-11-16: hardening and per-item events merged

- **Journal hardening is implemented (W1B/M9):** new journals start with `{"olyvo_journal":1}`; pre-header journals still fold as legacy; a newer header is refused. Rotation at 1 MiB keeps two retained segments and carries active runs into the new current file; appends take an exclusive `flock` on a sibling `.lock`; the directory and all journal/lock files are `0700`/`0600` (existing modes corrected); the parent directory is fsynced after create/rotate. This supersedes the “current default umask” sentence in the 2026-11-15 update.
- **Per-item events are merged (`a4433d9`, W2B/M15).** The additive wire event is `item_finished` with only `id`, `at`, destination-relative `path`, `status` and `verification` (no size/content/credential). Format version stays 1; builds that do not know the event treat the line as an unknown event. Only terminal `Finished` can complete a run; a checkpoint never does, and a checkpoint on an already terminal run is ignored.
- **Duplicate/ignored semantics:** the transfer `CheckpointWriter` skips an append that repeats the same status and no stronger verification, so a routine copy→verify pair does not write an identical line twice. The fold counts consistent/weaker checkpoint repeats as `duplicate_events` (counted once, never applied twice, **not** untrustworthy). `ignored_events` covers untrustworthy input — unknown run ids/paths, pending status, invalid paths and post-terminal checkpoints — and also repeated `started`/terminal `finished` events, which are both duplicated and ignored; checkpoint repeats are duplicates only. The history warning therefore does not fire for healthy runs.
- **Fold cost:** `fold_journal_with_stats` uses a run-id index and a per-record path→checkpoint index, so folding is linear; a 20k-checkpoint regression pins this (the previous per-checkpoint linear scan was O(paths²)).
- **Failure policy:** a per-item checkpoint append failure does not abort the run and is reported in `TransferOutcome::checkpoint_failures` plus the first `journal_error`; it never fabricates a checkpoint. `started` remains the mandatory gate before any remote write; a failed `finished` leaves the run `Interrupted`; retry still re-lists/verifies through `retry_plan`. Rotation carries an active run's `started`, `item_finished` lines and later `finished` together and removes the stale copies from the rotated segment.
- **Tests on main:** transfer 22, domain 44, journal 36 (including checkpoint crash/retry, duplicate counts, rotation and 20k fold).

## ADR-0007: Product direction B — search-first multi-cloud workbench

Date: 2026-11-15. Status: accepted (project owner).

Context: the 2026-11-15 product and UX audits (S1/S4) found the product identity split: a two-pane transfer client implementing half of an “all clouds, one space” promise. Both audits recommended building A (a cross-cloud mover) first, then B. The owner reviewed the costs and chose **B directly**: a multi-cloud workbench with global filename search as the core job, keeping GPUI Kit and rewriting the shell/orchestration. The owner also chose macOS first and in-app OAuth for v1. This decision is not reopened by documentation; the trade-off is recorded and the engineering team works within it.

Decision:

- v1 is **B**: home/search, recent, single-window browse, cross-cloud copy, download/open, OAuth onboarding, transfer dock and receipts.
- **Not in v1 (2026-11-15):** upload, delete, move, rename, overwrite, sync/backup, mount, sharing, AI/duplicate detection, local-disk location, multi-window, telemetry, auto-update, Windows/Linux release. **Update 2026-12-18:** owner requested in-app auto-update; ADR-0016 records the approved signed flow. Telemetry and crash reporting remain excluded.
- The two-pane layout is an optional advanced mode, not the default information architecture.
- Backend assets (`domain`, `journal`, `rclone-adapter`) and the safety invariants are retained; the desktop shell and orchestration are rewritten.

Costs accepted:

- Desktop rewrite: **25–35 person-days** (S2 estimate, ±30%, desktop only, excludes new capabilities) versus 15–20 for A. Catalog, OAuth, home/search and download/open are **additional and were not estimated** by the surveys. No estimate is a delivery date.
- Google Drive’s read scope (`drive.readonly`) is restricted: verification, an annual re-verification, a homepage/privacy policy/authorized domains, and a possible security assessment. Writing to Google needs another scope approval or an imported rclone remote.
- The index is a trust-critical system: stale or incomplete results directly erode the core promise. Freshness, recall and privacy work is part of v1, not polish.
- A signed macOS build is a dependency for the data-protection Keychain; packaging is manual with GPUI Kit (no bundler/updater).
- The UI surface is larger than A, and the product competes with Finder/Spotlight and provider clients on search quality.

Consequences and rollback:

- Success is measured by search recall/latency/freshness, copy integrity and onboarding completion (see `docs/PRODUCT.md` release gate), not by feature count.
- If the catalog cannot meet the recall/latency/freshness gate after C3, or OAuth is blocked by signing/provider verification at O1/O2, the fallback is an **A-shaped release** (import-only rclone remotes, browse + safe copy, search behind a flag). Invoking the fallback requires a new human decision recorded here; it must not happen silently.
- What does not change in any fallback: copy-only safety, journal-before-write, no overwrite/delete/move, no plaintext credentials.

Update 2026-11-20 (Arc Floating Canvas): the single-window shell removes the multi-tab `TabBar` (`M53`), `24px` bottom `StatusBar`, and separate Home/Search/Accounts/Setup pages in favor of the Arc Floating Canvas: translucent `220px` collapsible `SidebarView`, `8px`-inset floating `12px` card(s) (`WorkspaceView::{Browse, Recent, Transfers}`, optional ArcMD Split-Card Dual Pane), `⌘K` `CommandSearchOverlay`, `280px` slide-in `InspectorView`, floating `TransferPillView`, and inline/modal sheets (`CopySheet`, `ReceiptSheet`, `DownloadSheet`, `AddCloudSheet`, `SettingsSheet`, `HelpSheet`).

## ADR-0008: Keep GPUI Kit, rewrite the shell and orchestration

Date: 2026-11-15. Status: accepted.

Context: the 2026-11-15 stack evaluation (S3) scored five candidates on 10 weighted criteria and then discounted them for migration cost and for the confirmed downgrade of cross-pane drag and drop from P0 to an enhancement.

| View | Tauri 2 | GPUI Kit | SwiftUI | egui | Flutter |
| --- | ---: | ---: | ---: | ---: | ---: |
| Pure capability | 90.4 | 73.6 | 84.6 | 58.8 | 62.0 |
| + migration cost | 80.3 | 78.9 | 71.7 | 59.0 | 53.6 |
| + DnD weight reduced | 80.7 | 80.0 | — | — | — |

Decision: keep **GPUI Kit 0.9.0** and Rust, and rewrite `apps/desktop`'s shell, state ownership and orchestration. Reasons:

- 4,408 lines of desktop source (3,822 production + 586 tests) already run; the problem is information architecture and task ownership, not the renderer.
- The backend crates are UI-agnostic and stay; Tauri would still rewrite the UI and add a second language/runtime.
- After migration cost and the DnD scope change, the capability gap versus Tauri is ~0.7 points, not 16.8.
- macOS-only v1 avoids the cross-platform packaging burden that favors Tauri today.

Rejected alternatives:

- **Tauri 2** (capability leader): would rewrite the full UI, add Rust + TypeScript toolchains and IPC, keep a WebView, and still lack native Quick Look/menu parity; Tauri 3 is already at alpha. Reconsider if DnD becomes non-negotiable and the spike fails, or if a hard cross-platform requirement appears.
- **SwiftUI** (84.6): the local toolchain (Command Line Tools only) cannot compile `@State` without full Xcode; it would abandon the Rust crates or require UniFFI, and lock the product to Apple platforms.
- **egui** (58.8): no bundler, weak accessibility, unresolved IME issues (70 open), and a weaker table than the current Kit.
- **Flutter** (62.0): its built-in DataTable is not virtualized, macOS notarization still needs Xcode, and all Rust bridging would be rewritten for a lower ceiling.

Mitigations and exit conditions:

- Keep a thin `ui/kit` adapter layer so Kit components are imported in one place, making a future stack change cheaper.
- Run a **1–2 week DnD spike** before promising row dragging: 3 selected rows to the other pane, folder row and empty-space hit testing, cancel/escape, multi-select preserved. The keyboard/“Copy to…” path remains the baseline if it fails.
- Re-evaluate the stack if any of these occur: the DnD spike fails and DnD is declared non-negotiable; two consecutive Kit upgrades require business-code changes; packaging/notarization cannot be reproduced in CI; the Kit is archived or has another 6-month release gap; cross-platform becomes a hard v1 requirement; an open IME bug blocks Chinese input in a core flow; a security advisory requires an incompatible major upgrade.
- Accepted costs: manual packaging and no built-in updater; row DnD, Shift-range selection, Quick Look-style preview and native menus are self-built or deferred; pre-1.0 pin; weekly snapshots and a single-maintainer concentration; debug binary 111 MB (release size unmeasured).

Update 2026-11-20: on 2026-11-20 the project owner approved upgrading to `gpui-kit = "=0.10.0"` (`gpui-pre 0.3.12`, default backend) and refreshing existing approved workspace dependencies (`rusqlite = "=0.43.0"`, `sha2 = "=0.11.1"`, `base64 = "=0.23.1"`, `rand = "0.10"`) as Wave 0 before the Option A ("Arc Floating Canvas") desktop shell refactor. `gpui-kit 0.10.0` provides `Root::register_plugin` (`RootPlugin`), `gpui_kit::base::motion::{transition, Presence}`, system/explicit reduced-motion preference (`#3881`), `Command::highlight_matches`, `SidebarGroup::suffix`, and `gpui-pre 0.3.12` `WindowBackgroundAppearance::Blurred`, `TitlebarOptions`, `AnimationExt::with_spring`, and `uniform_list`. On the same day Waves 1–3 replaced the legacy `app.rs`/`browse.rs`/`search.rs`/`design.rs` monolith with `shell::OlyvoApp`, `views/*`, `views/sheets/*`, `async_signal::AsyncSignal` zero-idle wakeups (replacing fixed `500ms`/`60ms` polling loops), `0600` non-secret `remotes_meta.json` (friendly remote display labels), and `0600` private-mode writes for `settings.txt` and `window.txt` (`F4`/`G-DATA`).

## ADR-0009: In-app OAuth + Keychain + short-lived access token

Date: 2026-11-15. Status: accepted (design). **Approved 2026-11-15:** Google read-only scope, OneDrive/Dropbox copy-destination write scopes, the signed-build/Keychain spike (O1) and the minimal dependency set. **Still pending:** distribution channel/MAS vs Developer ID, SQLCipher, changing biometrics, and non-macOS OAuth. **Scope update 2026-12-21:** this legacy Keychain gateway remains read-only for Google; Quick OAuth (ADR-0013/0014) now defaults Google Drive to full `drive` with explicit `drive.file` / `drive.readonly` choices.

Context: v1 needs non-technical onboarding. rclone’s shared Google client is retiring, and provider rules differ: Google desktop apps are public clients and must use PKCE with loopback; Microsoft native apps must not use a client secret and rotate refresh tokens; Dropbox recommends PKCE for desktop apps without a secret. rclone’s env-defined remotes do **not** persist a rotated refresh token, so handing rclone the refresh token would silently lose Microsoft’s new token. macOS requires an explicit data-protection Keychain (`kSecUseDataProtectionKeychain`) for `kSecAttrAccessible` to apply, and that requires a signed app with an entitlement.

Decision:

- **Authorization:** PKCE S256, 32-byte `state`, one-shot `127.0.0.1` loopback listener with a random port, system browser, 5-minute timeout, Host/state/path validation, CSP on the callback page.
- **Storage:** only the refresh token and metadata in the macOS data-protection Keychain (`AfterFirstUnlockThisDeviceOnly`, non-synchronizable, default access group, `provider:account_id` key). Access tokens live only in process memory and the managed child environment, are never persisted, and are refreshed 10 minutes before expiry, single-flight per account.
- **Injection:** each managed account gets an opaque remote (`olyvo_<p>_<id>`), a cleared environment plus an allowlist, `RCLONE_CONFIG_OLYVO_<P>_<ID>_*` fields, a real RFC3339 expiry, and `--config=` / `--config /dev/null` so rclone’s config is memory-only. The only bearer credential injected is the short-lived access token. Google’s public desktop `client_secret` may be passed because rclone’s Drive backend requires it and is not a bearer credential; Microsoft/Dropbox client secrets and every refresh token never enter the child environment or argv.
- **Provider scopes:** Google Drive `drive.readonly` in v1; OneDrive `Files.Read` + `Files.ReadWrite` + `offline_access` + `User.Read`; Dropbox `account_info.read` + `files.metadata.read` + `files.content.read` + `files.content.write`. **`Files.ReadWrite` and `files.content.write` are broad write scopes that technically permit delete/move; Olyvo requests them only for copy destinations and enforces no-delete/no-move/no-overwrite in argv/code (`copy`/`copyto`, `--ignore-existing`, no `sync`/`delete`/`move`/`purge`, conflict skip before the adapter), not by OAuth scope.** No separate sharing scope is requested. **Approved 2026-11-15:** Google read-only plus OneDrive/Dropbox copy-destination write scopes. **Google write scopes remain unapproved**, so copying *to* Google uses an imported rclone remote. The read-only fallback for OneDrive/Dropbox is not the approved path; changing it requires a new decision.
- **Refresh/rotation:** Olyvo owns refresh. Microsoft’s new refresh token replaces the old one; Google/Dropbox keep the old value if the response omits a new one. After a refresh failure with an expired token, retry once, then ask the user to re-authorize.
- **Disconnect:** delete the local Keychain entry first (local access stops), then best-effort revoke at the provider, then delete account metadata and its index rows. Uninstalling does not remove Keychain items; the UI says so.
- **No plaintext fallback.** If the Keychain is unavailable, account setup fails with an actionable error.

Rejected alternatives:

- **`rclone authorize`:** tokens on stdout, fixed port 53682, backend defaults without PKCE/minimal scopes for Dropbox/OneDrive, shared client, parsing an unstable human-readable output. Usable only as a manual rescue path, not production.
- **`rclone.conf` / `config create` / temporary config:** tokens persist (plus an `.old` backup); config encryption puts the password in an environment variable; it modifies the user’s config and creates account-boundary confusion. **This rejection still governs OAuth-managed accounts**; ADR-0012 (2026-11-17) adds a separate, explicitly approved app-owned config path for the generic remote-config capability.
- **rclone RC:** officially equivalent to shell access, `config/dump` exposes credentials, no per-endpoint scopes, and it needs a long-lived daemon with its own credentials.
- **Refresh token in the child environment:** same-user processes can read it via `ps -E`; it would also be lost on rotation because env-only remotes are not written back.

Consequences: three provider integrations, Google restricted-scope verification and annual review, an unknown Dropbox production-review process, a signed-build/entitlement dependency, per-provider refresh/rotation/revocation maintenance, and a ~1-hour exposure window for the access token to same-user processes. Keychain protects at-rest data and other apps/users, not a compromised same-user session. Non-macOS platforms are unsupported until a platform credential store exists (ADR-0011).

### Addendum 2026-11-16: W6/O2/O3/O4 merged; O5 later landed as a mock seam (see D6 addendum)

- **Merged `82ca2b2` (M13/W6):** `crates/credentials` and `apps/oauth-spike` are on main. The store implements the data-protection Keychain path (`kSecUseDataProtectionKeychain`, `AfterFirstUnlockThisDeviceOnly`, non-synchronizable, default access group) with no plaintext fallback; the spike contains the signing/Keychain/rclone probes and runbook. 13 spike tests; credentials tests 23 at merge.
- **Merged `bcc4a75` (M18/O3):** `olyvo-credentials` has 37 tests. `probe_write()` is the onboarding gate (add+delete a disposable non-secret item under `<service>.write-probe`); `list()` is attributes-only and never returns the secret; `load()` maps only `errSecItemNotFound` to `Ok(None)`; schema 1 is closed (unknown fields and unknown/older schema numbers are rejected before payload parsing); the fake is in-memory and writes no files. The crate owns its own zeroizing `SecretString` and does not depend on `olyvo-domain`.
- **Merged `76a6b83` (M17/O2):** `crates/oauth` has 68 tests. It owns provider configs/scopes, PKCE S256 + 256-bit state, one-shot `127.0.0.1:0` loopback with 5-minute timeout/Host/state/path/CSP, exchange/refresh/revoke, Microsoft rotation and Google/Dropbox retention, `invalid_grant` → re-auth. It uses its own redacting `SecretString`, depends on neither `olyvo-credentials` nor rclone/GPUI, and is tested offline with mock HTTP. No real accounts or provider registrations; O5 wiring is absent.
- **Merged `268d003` (M20/O4):** the adapter’s managed-account env builder is on main. `ManagedEnvBuilder` clears the child environment and emits exactly `PATH`/`HOME`/`TMPDIR` plus generated `RCLONE_CONFIG_OLYVO_<P>_<ID>_*`; the token JSON contains only `access_token`/`token_type`/`expiry` (caller expiry minus 60 s); every child uses `--config=` and an absolute rclone; missing/expired tokens are typed errors before spawn. The adapter never refreshes and cannot represent a refresh token; Google’s public desktop `client_secret` is the only client secret accepted, and Microsoft/Dropbox secrets are refused. Adapter tests 69 (24 new). **Gap:** managed copy only targets managed remotes in the session; imported rclone destinations are rejected.
- **The real-hardware result is negative:** on 2026-11-15 this Mac produced `signing BLOCKED` (Apple Development identity, no provisioning profile), `keychain BLOCKED` (`SecItemAdd` + `kSecUseDataProtectionKeychain` → `errSecMissingEntitlement -34018`), and `rclone env PASS` (v1.76.0, `--config=`, cleared six-variable env, no config file). The merge is **not** a verified Keychain roundtrip; a signed build with a matching profile must run the probe and save/load/delete before any “Keychain works” claim. At the time of this addendum O5 was not started; the later O5/M31 merge is recorded in the D6 addendum below.

## ADR-0010: Catalog — SQLite FTS5 + app-layer CJK bigram, opt-in

Date: 2026-11-15. Status: accepted (design); T06’s default-retention approval was recorded on 2026-11-15. **Approved 2026-11-15:** v1 uses plain SQLite + directory `0700`/files `0600` + FileVault guidance + opt-in. **SQLCipher remains pending** and needs a separate ADR and benchmark before a public release; do not claim encryption until implemented and verified.

Context: global filename search is the core v1 job. FTS5’s `unicode61` treats a run of Han characters as one token, so 2-character Chinese queries recall 0–14.2%; `trigram` cannot match queries shorter than 3 characters (0% for 2-character Chinese). A measured 1M-row synthetic benchmark on 2026-11-15 compared tokenizers.

Decision:

- **Index:** SQLite FTS5, `content=''`, `contentless_delete=1`, `unicode61`, storing only space-separated grams. The **application** normalizes (NFKC + lowercase), splits writing-system runs, emits all adjacent 2-character bigrams for CJK/kana/Hangul, and keeps ASCII runs as prefix terms. Writes and queries share the same gram function.
- **Query:** CJK terms become quoted bigram phrases (order/adjacency, equivalent to substring); ASCII terms become prefixes; all terms AND; FTS5 syntax characters are always treated as data; a bounded `LIKE` fallback covers single CJK characters, symbols/emoji and low-hit short terms, with an interrupt handle.
- **Ranking:** bm25 candidates (limit 500) re-ranked in Rust by exact → prefix → token-prefix → substring, then modified-desc/path; grouped by account; no fake global counts.
- **Privacy:** metadata only (path, kind, size, modified), no name duplication, no content/hash/thumbnail/OCR; opt-in globally and per account, default off; directory `0700`, DB/WAL/SHM `0600`; clear deletes the database files. v1 plain SQLite is approved 2026-11-15; SQLCipher remains deferred to a separate ADR and benchmark, and no encryption claim may be made until it is implemented and verified.
- **Lifecycle:** first recursive streaming scan with limits (250k/account, 15 min, depth 64), generation-based cleanup only on success, bounded refresh (100 directories/10 min), event-driven upsert on browse, stale/partial markers, disconnect cleanup only after a successful probe, no automatic resume.
- **Migrations:** `user_version` + `application_id`; migrations live in `crates/catalog/migrations/`; `schemas/001` is historical and `schemas/002` (if added) is design-only.
- **Dependency:** `rusqlite` with `bundled` (SQLite 3.54.1; must be ≥3.51.3 to include the WAL-reset race fix). New dependency requires approval.

Measured basis (2026-11-15, 1M synthetic names): bigram recall 100% for 2-character queries versus 0–14.2% (`unicode61`) and 0 (`trigram` MATCH); join + bm25 p50 23.9 ms / p95 76.4 ms, cold first query 563 ms; full DB 176.5 MB (FTS 35.6 MB; `unicode61` 53.6 MB; `trigram` 102.1 MB); batch upsert ~86k/s; WAL read during write 2.3 ms.

Rejected alternatives:

- `unicode61` alone: unacceptable recall for Chinese.
- `trigram` as primary: cannot answer 2-character queries and is the largest index.
- A custom FTS5 tokenizer (C extension): high FFI/signing complexity; `rusqlite` does not expose registration; revisit only if scale/quality demands.
- Tantivy/ngram: a second index, storage and migration surface; not “small changes”.
- External search service: violates local-first/no-server and privacy.
- Pure `LIKE`: acceptable only as a bounded fallback (≈50 ms/1M with no hits, linear growth).

Consequences and open items: FTS volume (~36 MB/1M), app-level gram consistency tests, query escaping, no FTS `highlight()` (highlight in Rust), `detail=column` is incompatible with multi-token phrase queries, `contentless_delete` is incompatible with `columnsize=0`; SQLCipher implementation, indexing folder names, per-account path filters, single-character policy, simplified/traditional mapping, retention limits and an exact-prefix `name` index remain open (see the human-approvals table and S6 §11).

### Addendum 2026-11-16: implementation details from W4/M12

These details were settled while implementing the catalog; they refine the decision above without changing it.

- **`entries.normalized_name` is a sparse search key, not a second display name.** It stores the NFKC+lowercase basename only when normalization changes the display name (full-width forms, compatibility characters, case); names that are already normalized store `NULL`. The raw remote-relative path remains the display value and the unique key `(account_id, path)`. The column exists so the bounded `LIKE` fallback matches full-width/case variants consistently with the FTS grams. It stores no content, hash, thumbnail or OCR result and does not duplicate every name, so the “filename metadata only” promise is unchanged.
- **`dirs.last_listed_at` means the last listing *attempt* (success or error), not the last success.** `last_status` (`never`/`ok`/`error`) records the outcome. Refresh selection orders the current browse directory first, then never-attempted directories, then the oldest attempt, so a directory that keeps failing cannot starve the bounded queue; a failed listing deletes nothing.
- **Punctuation is a query boundary, not data.** Indexing and querying split text into CJK/kana/Hangul runs and alphanumeric word runs; whitespace, punctuation, symbols and emoji are boundaries and never enter the index. All run fragments are ANDed, so the query `x.txt` is treated as `x` AND `txt` and can match a name such as `x1txt`; it is not a literal-substring or highlighting guarantee. Single CJK characters, single-character ASCII terms, symbols and emoji go to the bounded `LIKE` path (`LIKE_SCAN_LIMIT = 20_000` rows, 100 ms budget, interruptible); CJK runs of length ≥2 become quoted bigram phrases; ASCII runs of length ≥2 become quoted prefix terms, with a bounded substring supplement below the result cap. C3 may revisit literal highlighting; the golden set documents the current semantics.
- **`cache_size = -32768` (32 MiB) and `temp_store = MEMORY` on the write connection.** The cache bounds memory while keeping FTS/bm25 pages warm for interactive search; `temp_store = MEMORY` keeps transient sort/merge data out of temp files (those can contain indexed name fragments). The write connection also uses WAL, `synchronous = NORMAL`, `wal_autocheckpoint = 1000`, `secure_delete = ON`, `busy_timeout = 5000` and `foreign_keys = ON`; the read connection is `query_only = ON` with the same timeout/foreign-key settings. The index is rebuildable local metadata, so `NORMAL` trades a possible last-transaction loss after a power cut for speed; no user source file is stored here. Changing any of these requires re-running the benchmark and the crash/cancel tests.
- **Measured basis after implementation (M12 report, 2026-11-15, release build, 1M synthetic names):** scan 61,743 rows/s, DB 154.6 MiB, search p95 47.6/54.2/93.5/44.8/67.7/24.0 ms for `会议纪要`/`年度报告`/`报告`/`invoice`/`会议`/`会`, in-flight query cancel 0.12 ms. This docs pass did **not** re-run the benchmark; reproduce with `cargo test --release -p olyvo-catalog --test benchmark_1m -- --ignored --nocapture`. The numbers are evidence for the G2 targets, not a release claim.
- **C3/U3 desktop search (merged `0f6ce6b`).** The desktop consumes the catalog through `CatalogService`: one worker thread owns the `Catalog` + `RcloneListingSource`; the database is created only for an explicit opt-in or a clear, and every status refresh first calls `read_status` (which never creates); when a database already exists the refresh opens it to read per-account rows, and that open may apply a pending migration or mark an interrupted scan as partial. Scans cover enabled accounts sequentially with 250 ms progress and a `CancelToken`; clear is the catalog's file-deleting clear. Search stays backend-ranked and is grouped by account with a 50-row group cap in the UI; 150 ms debounce and request ids discard stale results. Result actions re-list the parent folder and take existence/kind/size from the live entry, never from index metadata; copy reuses W3's approval dialog. One `Catalog` handle is shared by scan and search, so search waits during a scan.
- **C5 recent query (merged `3d24134`, source `65a270f`).** `Catalog::recent_files` is a read-only query on the existing index (`query_only` connection), ordered by `COALESCE(modified_at, indexed_at) DESC` with account/path tie-breaks and capped at `MAX_RECENT_FILES = 200`; it returns real rows plus `truncated`/`partial`/`stale` flags and redacts account/path in `Debug`. It never creates rows, scans, refreshes or contacts a provider, and it deliberately adds no index on the sort key (a future migration may if Home startup at 1M rows needs it). At the time of this note the desktop did not consume it; M32 later wired it into Home/Recent as noted below.
- **Unchanged privacy commitments:** opt-in globally and per account (default off), filename metadata only (path, kind, size, modified, indexed_at, generation), no contents/hashes/thumbnails/OCR, local SQLite, `0700`/`0600`, clear deletes the database, WAL, SHM and migration backups, and logs carry counts and enum tokens only.

### Addendum 2026-11-27: continuous-unfocus idle reclaim

The desktop may run one lightweight memory-hygiene pass after the main window
has remained continuously unfocused for **5 minutes** and no transfer, queued
transfer, download or catalog scan is active. GPUI's window-activation observer
starts/resets the period; a single timer avoids idle polling. If work is still
active at the threshold, the opportunity is deferred until a service-completion
check in the same unfocused period, never repeated after success, and cleared on
refocus.

The pass only prunes expired directory listings (preserving the visible
directory even if its entry is past TTL), removes thumbnail failure records, and
asks the catalog worker to execute `PRAGMA shrink_memory` on its already-open
read-only connection. It does not open/migrate a database, delete thumbnail
files, mutate session/view state, release preview or text buffers, cancel work,
or add telemetry/dependencies. This refines ADR-0010's existing read-only
connection hygiene; it does not change catalog schema, retention or privacy.

## ADR-0011: macOS first, cross-platform retained

Date: 2026-11-15. Status: accepted.

Decision: v1 ships and is QA’d on macOS only. Crates and protocols remain platform-neutral; Linux/Windows keep code paths and data-directory resolution but are not release targets and have no GUI/OAuth QA. GPUI Kit’s Windows/Linux prerequisites remain documented, not verified.

Consequences: signing/notarization is a macOS problem; the data-protection Keychain and OAuth loopback listener are macOS-first; Windows/Linux OAuth is disabled by approved default (2026-11-15) with “not supported on this platform yet” and no plaintext fallback. Enabling it or adding a plaintext fallback requires a new decision and a platform credential store. Do not advertise Windows/Linux support. If cross-platform becomes a hard requirement, run a stack spike before committing to GPUI Kit packaging (ADR-0008).

## ADR-0012: App-owned rclone config — approved A-route exception

Date: 2026-11-17. Status: accepted (narrow exception); S7a/M44 (`d036278`), S7b/M45 (`28ce8cc`) and S7c/M46 (`82482d6`) are merged on main `82482d6`. **Approved by the project owner on 2026-11-17** after the M41 read-only S7 survey. This ADR narrows the wording of ADR-0002, ADR-0009 and the “never write `rclone.conf`” rule only for the exact app-owned path and controls below; it does not authorize the still-unapproved S7d generic OAuth/provider setup.

Context: M41 confirmed that `rclone config providers` exposes a machine-readable schema (71 backends on the surveyed machine, with `Required`/`IsPassword`/`Sensitive`/`Advanced` metadata), while `rclone config create/update` has no stdin secret channel — secret values and results appear in argv and can therefore be visible to same-user processes. The survey did **not** observe a `.old` backup during its temporary-config test, so `.old` files are a documented rclone behavior/risk, not a measured result of that test. It recommended a memory-only template path (its option B) and explicitly required human approval before any config-file write. The owner instead chose route A with three explicit safety exceptions.

### Approval recorded 2026-11-17

1. **A-route risk accepted:** the owner explicitly accepts secrets entering rclone argv / same-user `ps`, a persisted plaintext `rclone.conf`, and possible `.old` backups as residual risks of this route. This is a knowing exception to ADR-0009’s rejected-alternatives list, not a statement that those risks disappeared.
2. **Application-owned config:** Olyvo may use `~/Library/Application Support/Olyvo/rclone.conf` (and its `0600` backup/rollback files) for the approved generic-config capability. It must never read, create, modify or rename the user’s `~/.config/rclone/rclone.conf` (or another user-managed config selected by `RCLONE_CONFIG`). The app-owned file must be created with `0600` in the already-`0700` Olyvo data directory and have existing modes narrowed on open.
3. **Full command display/copy allowed:** the owner explicitly chooses to allow showing and copying the complete command, including secret-bearing values, so that the user can inspect or reproduce it. The UI must say plainly that revealing or copying the command exposes secrets to anything that can read the clipboard or screen, and must not auto-log or auto-copy it. This does not permit logging argv/env, stderr, a diagnostic export, the journal, the catalog or a test snapshot.

### Decision

- **Path and coexistence.** The app-owned config is an additional, explicitly approved path only for the approved generic remote-config capability. ADR-0009’s managed account path remains the default and unchanged: cleared child environment + `RCLONE_CONFIG_OLYVO_*` allowlist, short-lived access tokens, browser/PKCE onboarding and `--config=` memory-only config. A config-file-based remote must never be mixed into a managed child’s environment or journaled as an Olyvo-managed account. Imported/user remotes still require an honest live probe before any “connected” label; a written config entry is not proof of connectivity.
- **Write flow.** Before any app-owned config write, show a confirmation page listing the remote name, backend type and non-sensitive fields, and showing sensitive fields only as “已设置 / set” (never their value or a partial value). The confirmation must name the target file, the fact that secrets will be stored in plaintext and passed via argv, and the `.old` backup risk. Only an explicit confirmation may write. Use argv vectors, never a shell.
- **Schema handling.** Parse `rclone config providers` metadata as typed schema data; mark `Sensitive=true` and `IsPassword=true` fields as secret-bearing and mask them in every form, confirmation, `Debug`, log and export. `Required` is not a synonym for authentication-required (M41 found provider tokens marked optional). Do not let schema content execute, spawn processes or become an unescaped command string.
- **Backup and rollback.** Before overwriting an existing app-owned config, create a same-directory backup with `0600` (for example `rclone.conf.old`) and provide an explicit rollback that restores that file. Never create or touch a backup of the user’s config. Rollback is a user-confirmed action, not an automatic retry. A failed backup aborts the write; Olyvo must not claim the change was applied or rolled back unless the file operation succeeded.
- **Auth/secret limits.** The UI may show “set/unset” state for `token`, `client_secret`, passwords and access keys, but must not receive, echo, save, export or derive a token from a schema form. `rclone authorize` stays forbidden: Olyvo does not reuse its fixed port, backend-default scopes or stdout token flow. Generic backend OAuth setup is **not** approved by this ADR: no provider registration, new client ID/secret, new scope, or `rclone authorize` call may be added without a separate approval (ADR-0009 approvals remain the only ones). A config-based remote is not an Olyvo-managed account and must not be displayed as one.
- **Still forbidden from the app-owned path:** rclone RC (equivalent to shell access, `config/dump` exposes credentials); `sync`, `delete`, `purge`, `move` and overwrite; automatic rclone install or upgrade; reading/writing the user’s config; provider registration/signing and new OAuth scopes; telemetry; and collecting provider secrets into the journal, catalog, settings or diagnostic export. Copy remains `copy`/`copyto` with `--ignore-existing`; the transfer journal and approval rules are unchanged.
- **Residual risk / user responsibility.** A same-user process can read argv via `ps` and the plaintext file while it exists; clipboard managers, screen sharing and backups can retain revealed/copied commands; an `.old` backup or a filesystem snapshot can preserve an older secret after rotation. The UI must explain these limits before the write and in the config surface. FileVault guidance applies, but this ADR adds no encryption claim. Any future encrypted store, keychain-backed secret or non-macOS store needs a separate ADR/approval.

### Implementation status 2026-11-17

- **S7a/M44 (`d036278`)** added `olyvo_rclone::BackendCatalog` from `rclone config providers`, with typed `Required`/`IsPassword`/`Sensitive`/`Advanced` metadata, bounded/limited fields, dropped sensitive defaults/examples and typed errors. The installed-rclone schema check runs when rclone is available; 109 adapter tests total.
- **S7b/M45 (`28ce8cc`)** added the desktop universal Add Cloud page: all installed backends (71 on the surveyed machine), search/grouping, common templates, schema-driven required/advanced fields, remote-name validation, secret-only-as-set confirmation and explicit exposure warnings. Desktop 152 → 208 tests. GUI observed the entry, full list, `webdav` search filtering to one item, the WebDAV form and the safety/target notices; real-credential write and Browse were not observed.
- **S7c/M46 (`82482d6`)** added `AppOwnedRclone` and the desktop `ConfigSink`: app-owned `--config=` only, `0600`/`0700` checks, immutable generation snapshots (`rclone.conf.olyvo-backup.<n>`, `0600`, never truncated), automatic restore of the exact snapshot on failed write/probe, honest `RollbackState`, user-confirmed rollback, config-aware Browse and live-probe gating. Desktop 208 → 230 tests. No user config or `RCLONE_CONFIG` path is read.
- **Deviation from the design wording:** the ADR's `.old` backup example became append-only generation snapshots, which preserve older states instead of truncating one backup. The accepted residual risks (argv/`ps`, plaintext file, retained backup) are unchanged and are shown in the confirmation UI.
- **S7d** (generic OAuth/provider registration, signing/provisioning and scopes) stays unapproved and is not part of this wave. Adding a direct dependency still requires the ADR-0009 approval table process; S7a–S7c used no new direct dependency.

### Implementation boundary / next waves

This decision is implemented by S7a–S7c as recorded above. Generic backend OAuth remains outside its scope: no provider registration, new client ID/secret/scope or `rclone authorize` may be added without a separate approval (ADR-0009 approvals remain the only ones). The config-file remote is never an Olyvo-managed account, and a written entry never implies connectivity without a live probe.

## Dependency record after the merged waves (2026-11-16)

This note records what is actually pinned and used, not what was planned. A transitive entry in `Cargo.lock` is not approval, and a branch pin is not a merge.

On main `82482d6` (W1A/W1B/W1C/W2+W2B/W3/W4+W4B/W4C/W4D/W5A/W6/O2/O3/O4/O5/W4E/M32/R1A/C4/C3+U3/C5/U5/S7a/S7b/S7c merged):

| Direct dependency | Pin | Used by | License | Status |
| --- | --- | --- | --- | --- |
| `serde` / `serde_json` | `1` (workspace; lock `serde 1.0.229`, `serde_json 1.0.154`) | domain, journal, rclone, desktop, cli, credentials, oauth-spike | MIT/Apache-2.0 | pre-existing |
| `rusqlite` (`bundled`) | `=0.41.1` | catalog | MIT | **approved** 2026-11-15 (SQLite family) |
| `unicode-normalization` | `=0.1.26` | catalog | `(MIT OR Apache-2.0) AND Unicode-3.0` | **approved** 2026-11-15 after M12’s clarify request; needed for the ADR-0010 NFKC rule; pure Rust, no build script, transitive `tinyvec 1.13.3` |
| `security-framework-sys` | `2.17` (lock `2.17.0`), feature `OSX_10_15` | credentials (macOS only) | MIT OR Apache-2.0 | **approved** Security-framework family; W6/M13 merged `82ca2b2` |
| `core-foundation` | `0.10` (lock `0.10.1`) | credentials (macOS only) | MIT OR Apache-2.0 | **approved** Security-framework family; W6/M13 merged `82ca2b2` |
| `zeroize` | `1` (lock `1.9.1`) | credentials, oauth | Apache-2.0 OR MIT | **approved** 2026-11-15 (crypto family); direct in credentials and OAuth |
| `rand` | `0.9` (lock `0.9.5`) | oauth, oauth-spike | MIT OR Apache-2.0 | **approved** 2026-11-15; direct in OAuth and the spike |
| `base64` | `=0.22.1` (lock also has `0.23.1` transitively) | oauth | MIT/Apache-2.0 | **approved** 2026-11-15 (crypto/encoding); O2/M17 merged `76a6b83` |
| `sha2` | `0.10.9` (lock also has `0.11.1` transitively) | oauth | MIT/Apache-2.0 | **approved** 2026-11-15 (crypto); O2/M17 merged `76a6b83` |
| `url` | `2.5.8` | oauth | MIT/Apache-2.0 | **approved** 2026-11-15; O2/M17 merged `76a6b83` |
| `ureq` | `3.5.2` (default features off; rustls only, no redirects/proxy) | oauth | MIT/Apache-2.0 | **approved** HTTP/TLS family; O2/M17 merged `76a6b83`; lock also carries `rustls 0.23.46` |
| `gpui-kit` | `=0.9.0` | desktop | see upstream | pinned by ADR-0001; no change |

`rusqlite 0.41.1` bundles **SQLite 3.54.1** through `libsqlite3-sys 0.39.1`; a catalog unit test rejects a bundled build older than 3.51.3 (the WAL-reset race fix). The normal macOS tree for `olyvo-catalog` is those two direct crates plus MIT/Apache-2.0/Zlib transitive crates (`bitflags`, `fallible-iterator`, `fallible-streaming-iterator`, `hashlink` → `hashbrown` → `foldhash` (Zlib), `smallvec`, `tinyvec`); target-only `sqlite-wasm-rs`/`vcpkg` are not in it. `cargo tree -p olyvo-catalog -e normal` is a review check; `scripts/check_scaffold.py` rejects network/TLS/rclone/GPUI dependencies or imports there.

Update 2026-12-08 (stack refresh, ADR-0001): the live pins are `gpui-kit = "=0.13.0"` (desktop, `gpui-pre 0.3.16`), `rusqlite = "=0.43.0"` (catalog), `sha2 = "=0.11.3"`, `base64 = "=0.23.1"`, `url = "=2.5.9"`, `ureq = "=3.6.0"`, `unicode-normalization = "=0.1.26"`, `rand 0.10.4`, `zeroize 1.9.2`, `core-foundation 0.10.1`, `security-framework-sys 2.17.0`, `serde 1.0.229` and `serde_json 1.0.157`. No new direct dependency category was added; licenses are unchanged.

The credentials crate uses **`security-framework-sys` directly** (raw `SecItem*` FFI with `OSX_10_15`); `security-framework 3.7.0` remains a transitive dependency of GPUI Kit and is not a direct credentials dependency. `crates/credentials` does **not** depend on `olyvo-domain`; it owns its own zeroizing `SecretString`. `olyvo-catalog-rclone` is a workspace composition crate (W4B/M19) depending only on `olyvo-catalog`, `olyvo-domain` and `olyvo-rclone`; it adds no external dependency. `olyvo-oauth` owns a redacting `SecretString` and does not depend on `olyvo-credentials`, rclone, GPUI or SQLite.

No branch-only direct pins remain after the M15/M17/M19/M20 merges. W5A/M11, R1A/M22, W4C/M23, C4/M24, W3/M21, W4D/M27, C3/U3/M26, C5/M29, U5/M28 and S7a/M44–S7c/M46 add no new external dependency (C4 uses the workspace `olyvo-catalog` read-only API; W3 uses the workspace `olyvo-transfer` crate; W4D adds adapter subprocess code; U5 wires its existing `create_directory` API into the desktop; S7a extends the adapter with a spec parser, S7b uses existing desktop state/UI facilities, and S7c composes its existing adapter and desktop code).

Not approved and not present as direct dependencies: SQLCipher, any telemetry/crash-reporting crate, and any rclone bundling change. Adding one needs the approval from the table below.

## Human approvals: recorded and pending

On 2026-11-15 the project owner recorded the approvals below. **Approved** items no longer block their tasks; **pending** items remain unapproved and must not be implemented. The table is the status source of truth; do not read an “approved” default as approval of a broader change.

| # | Decision | Status (2026-11-15, updated 2026-11-16) | Still unapproved / impact |
| --- | --- | --- | --- |
| 1 | **Provider scopes** — Google Drive, OneDrive, Dropbox | **Approved and updated:** Quick OAuth defaults Google Drive to `drive` (full read/write; owner update 2026-12-21), with explicit `drive.file` and `drive.readonly` choices; the legacy standalone Keychain gateway remains `drive.readonly`. OneDrive `Files.ReadWrite` and Dropbox `files.content.write` are used for copy destinations. These broad write scopes technically permit delete/move; Olyvo forbids delete/move/overwrite in argv/code, not via scope. **Not approved:** additional scopes beyond these, or relying on OAuth scope as the safety boundary. | Google verification/annual re-verification, homepage/privacy policy/authorized domains, possible security assessment; broader scopes expand review and privacy surface |
| 2 | **Signing and distribution** — Developer ID + notarized `.app` vs Mac App Store + App Sandbox | **Partially approved / unblocked for desktop OAuth:** O1 spike merged (`82ca2b2`), signing/Keychain (`-34018`) blocked without a provisioning profile; distribution channel remains pending, while ADR-0013 (2026-11-20) removes `-34018` as an interactive OAuth blocker on unsigned macOS/Windows builds via app-owned `0600` `rclone.conf`. | Still needed for public macOS distribution/notarization ($99/yr Developer ID vs MAS sandbox) |
| 3 | **SQLCipher timing** — plain SQLite + `0600` + FileVault vs SQLCipher | **Approved for v1:** plain SQLite + directory `0700`/files `0600` + FileVault guidance + opt-in. **Not approved:** SQLCipher implementation; requires a separate ADR and benchmark before a public release. Do not claim encryption until implemented and verified. | Key stored in Keychain, scan while locked, performance, migration via `sqlcipher_export` |
| 4 | **New direct dependencies** — HTTP/TLS, Security framework, crypto/encoding, SQLite | **Approved:** minimal pinned set — HTTP/TLS client (`ureq`/`reqwest` + rustls), Security framework (`security-framework`/`core-foundation`; credentials uses `security-framework-sys` directly), `zeroize`, `sha2`, `base64`, `rand`, `url`, `rusqlite` (bundled), and `unicode-normalization` (added 2026-11-15 for the ADR-0010 NFKC rule; see the dependency record above). **Merged pins on main:** `security-framework-sys 2.17.0`, `core-foundation 0.10.1`, `zeroize 1.9.1`, `rand 0.9.5`, `base64 0.22.1`, `sha2 0.10.9`, `url 2.5.8`, `ureq 3.5.2` (refreshed 2026-12-08 to `url 2.5.9` / `ureq 3.6.0`, see the dependency record above); no branch-only direct dependency remains. **Not approved:** additional dependencies beyond this set. | Supply chain, licenses, native build requirements, CI time; a transitive crate in `Cargo.lock` is not approval. `unicode-normalization 0.1.26` carries `(MIT OR Apache-2.0) AND Unicode-3.0` |
| 5 | **Biometrics** — none vs optional “require Touch ID on launch” | **Approved default:** none in v1. **Not approved:** enabling a Touch ID requirement; that is a future decision. | `kSecAccessControlUserPresence`, locked-screen refresh failures, extra UX and test matrix |
| 6 | **Cross-platform OAuth** — disabled vs app-owned `0600` persistence | **Approved 2026-11-20 (ADR-0013; Google scope default updated 2026-12-21):** interactive desktop OAuth (`Google Drive` with selected `drive`/`drive.file`/`drive.readonly` scope, `OneDrive`, `Dropbox`) uses controlled `rclone --config= authorize` and persists in Olyvo's cross-platform app-owned `0600` `rclone.conf` (`~/Library/Application Support/Olyvo/rclone.conf` on macOS, `%APPDATA%\Olyvo\rclone.conf` on Windows) with no per-launch password prompt; `olyvo-credentials` keeps its Keychain-only crate invariant (`no plaintext fallback`). | User responsibility for FileVault / BitLocker disk encryption and OS account boundary |
| 7 | **GPUI Kit 0.9.1 upgrade** (secondary, recorded by S3) | **Pending.** | Dependency security fix; separate task after release notes and test re-run; do not fold into a feature PR |
| 8 | **rclone distribution** (secondary) | **Decided 2026-12-20: no bundling (ADR-0017).** | Use the user's local rclone; Homebrew-mediated install/update is allowed; never edit Homebrew-managed files |
| 9 | **Brand/privacy policy/domain** (secondary) | **Pending.** | Google/Dropbox verification requires public materials; ADR-0004 still provisional |
| 10 | **Telemetry / conflict “keep both” / local-disk location** (secondary) | **Pending / not approved.** | Each needs its own product and safety review; local disk remains a v1.1 candidate |

**Resolved by ADR-0014 (2026-11-21):** Safe same-directory cloud rename (`rclone moveto`), optimistic-locking edit write-back, and optional user-selected Google Drive writable scopes (`drive` / `drive.file`) are now approved. **Still unapproved, explicitly:** the MAS/App Sandbox distribution choice, SQLCipher, enabling launch biometrics, brand/privacy/domain, telemetry, “keep both”, a browsable local-disk location. **Superseded 2026-12-20 by ADR-0017:** rclone is not bundled; Homebrew-mediated local rclone install/update is approved. None of these may be implemented by implication.

## ADR-0014: Safe same-directory cloud rename (`rclone moveto`), optimistic-locking edit write-back, and optional Google Drive writable scopes

Date: 2026-11-21. Status: accepted and implemented (Wave 4 on `feat/arc-canvas-refactor`). **Explicitly approved by the project owner (Option A) on 2026-11-21.**

### Owner decisions recorded 2026-11-21

1. **Same-directory `SafeRename` (`rclone moveto`):** Only single-level same-parent, same-remote renames are permitted (`--no-traverse`, no cross-remote `moveto`). Mandatory preflight performs a live `lsjson` check to reject name collisions (honoring case-insensitive storage collisions), probes `rclone backend features` (`Features.DirMove`), and requires explicit risk acknowledgement before renaming a directory on non-atomic object-storage/WebDAV backends. Unverified rename failure keeps the original path untouched.
2. **Optimistic-locking `SafeEditWriteBack`:** Editing complete small text/code files (`<= 512 KiB`) captures a baseline remote snapshot `(size, modified_at)` and saves a private `.olyvo-edit-backup` snapshot in a `0700` directory (`0600` file). Before writing back (`rclone copyto` without `--ignore-existing`), Olyvo performs a fresh live `lsjson` check on the remote parent directory: if the remote object vanished or its `(size, modified_at)` changed externally, write-back is aborted without overwriting and the UI offers "另存为新文件名" or "放弃回写（保留本地备份）".
3. **Google Drive OAuth scopes (`drive` / `drive.file` / `drive.readonly`):** Originally (2026-11-21) Quick OAuth retained `drive.readonly` as the default safe option and required explicit opt-in for `drive` / `drive.file`. **Amended 2026-12-21 by the product owner after a product-value review:** new Quick OAuth Google Drive connections default to full `drive` (“完整读写（推荐）”) so copy-to-Drive, folder creation, guarded rename and edit write-back work without an extra detour; `drive.file` (“受限写入”) and `drive.readonly` (“仅浏览（安全）”) remain explicit choices with capability descriptions. Existing connections are not silently upgraded; users re-authorize to change scope.
4. **Preserved permanent bans:** `rclone sync`, `rclone delete`, `rclone purge`, cross-remote `move`, silent overwrite (`copy`/`copyto` for transfers stays `--ignore-existing`), and rclone RC remain strictly forbidden. Every `SafeRename` and `SafeEditWriteBack` run records durable `Started` + fsync before remote write and `Finished` audit events in `transfers.jsonl`.

### Amendment 2026-12-21: Google Drive Quick OAuth default scope

- **Owner decision:** After the product-value review, new Google Drive Quick OAuth connections default to `drive` (“完整读写（推荐）”) because copying into Drive, folder creation, guarded rename and edit write-back are core Olyvo workbench actions. `drive.file` and `drive.readonly` remain explicit options; the picker explains each scope’s capabilities and cannot do. Existing connections are not upgraded automatically — users select the scope in Add Cloud or Re-authorization.
- **Safety boundary unchanged:** the no-delete/no-move/no-overwrite promise continues to come from argv/code (`copy`/`copyto --ignore-existing`, no `sync`/`delete`/`move`/`purge`, conflict checks), not from OAuth scope. The legacy standalone Keychain gateway (`olyvo-oauth`, ADR-0009) remains limited to `drive.readonly`; this amendment covers only the interactive desktop Quick OAuth flow.
- **UI contract:** the Google provider card’s badge and the permission summary follow the selected scope in real time (可读写 / 受限写入 / 只读浏览).

## ADR-0013: Cross-platform app-owned `rclone authorize` OAuth & unified `0600` persistence

Date: 2026-11-20. Status: accepted and implemented (S7d extension on `feat/arc-canvas-refactor`). **Explicitly approved by the project owner on 2026-11-20** so interactive desktop OAuth works identically on macOS and Windows without Apple Developer Keychain entitlements (`-34018`) or per-launch password prompts.

### Owner decisions recorded 2026-11-20

1. **Isolated app-owned target config:** OAuth remotes (`drive`, `onedrive`, `dropbox`) persist only in Olyvo's app-owned `rclone.conf` inside `olyvo_journal::default_data_dir()` (`~/Library/Application Support/Olyvo/rclone.conf` on macOS, `%APPDATA%\Olyvo\rclone.conf` on Windows), with `0700`/`0600` POSIX modes on Unix and OS ACL isolation on Windows. Olyvo never reads, modifies, renames, or backs up the user's `~/.config/rclone/rclone.conf` or `RCLONE_CONFIG`.
2. **Controlled `rclone authorize` flow:** Allows `rclone --config= authorize` for Google Drive (scope comes from the Quick OAuth selection; default `drive` with `drive.file` / `drive.readonly` options), OneDrive, and Dropbox, using `rclone`'s built-in shared public client by default with optional user-supplied `client_id` / `client_secret`. Authorization strips all parent `RCLONE_*` environment variables, runs with `stdin=null`/`stderr=null`, bounds stdout capture (`128 KiB`) and timeout (`180s`), terminates flags with `--` before positional backend/client args, kills and reaps the child immediately on cancellation, validates single-line `AuthorizedToken` JSON (redacted in `Debug`/`Display`, wiped on drop), and writes/updates `rclone.conf` via non-interactive `rclone config create/update` (`config_refresh_token=false`, bounded `--continue` steps rejecting interactive auth re-prompts).
3. **Unified cross-platform persistence & preserved non-negotiables:** macOS and Windows both use `0600` app-owned config persistence with immutable `0600` generation snapshots (`rclone.conf.olyvo-backup.<n>`), automatic rollback/cleanup on failure, pre-auth disk-encryption guidance (FileVault / BitLocker), and live `lsjson --max-depth 1` probe gating before any remote becomes "connected". Non-destructive copy-only execution (`copy`/`copyto --ignore-existing`, empty-dir `mkdir`), bans on `sync`/`delete`/`move`/purge/overwrite and rclone RC, and zero secrets/stderr in logs/journal/catalog/diagnostics remain strictly enforced. The standalone `olyvo-credentials` (Keychain-only), `olyvo-oauth` (PKCE), and `ManagedRclone` crates keep their invariants and tests intact.

### Addendum 2026-11-17: ADR-0012 app-owned config approval and implementation

- The owner chose the **A route** on 2026-11-17 and explicitly accepted its risks: secrets in rclone argv / same-user `ps`, a persisted plaintext config and retained `0600` backup snapshots. The owner also chose an **app-owned config** (`~/Library/Application Support/Olyvo/rclone.conf`, `0600`, never the user’s `~/.config/rclone/rclone.conf`) and explicitly allowed **displaying/copying the full command** including secrets. ADR-0012 records the hardening: a pre-write confirmation showing non-sensitive fields and “set” state for sensitive fields, `0600` backup/rollback, no user-config access, and continued bans on RC, `sync`/`delete`/`move`, automatic rclone install and provider registration/signing.
- **Approved:** the design and S7a/S7b/S7c, all merged on `82482d6` (see the ADR-0012 implementation status above). **Still not approved:** S7d generic OAuth/provider registration, new scopes/client IDs, automatic install/upgrade, encrypted secret storage and any destructive operation. The implementation uses immutable generation backups (not a single `.old`) and gated the full-command display/copy behind an explicit user action with a warning.
- **Verified scope:** 728 workspace tests pass with 1 ignored benchmark; scaffold, fmt and clippy are clean. Real credentials, a real OAuth/Keychain roundtrip, provider hash probing, the 1M benchmark and a full GUI write→Browse flow remain unverified. The GUI observation covered the Add Cloud entry, the full backend list, `webdav` search filtering, the WebDAV form and the safety/target notices.

### Addendum 2026-11-16 (D6): O5 mock seam, W4E probe and M32 recent wiring merged

- **Merged O5/M31 (`6aa23cc`):** the Accounts route implements provider choice, approved scope/consent copy, onboarding phases, account cards and live-probe labels. The desktop still does not link `olyvo-oauth`/`olyvo-credentials` (no new dependency approval); `CredentialGateProbe`/`BrowserGateway` seams use an explicitly labelled `MockBlockedCredentialGate` (real `errSecMissingEntitlement -34018`) and `NoBrowserGateway`. They open no browser, write no Keychain item and create no account; the UI displays a mock notice and marks an account connected only after a real live probe. Real OAuth/Keychain wiring remains BLOCKED until the signed entitlement/profile is available, and the flow has no GUI observation.
- **Merged W4E/M33 (`ebb456f`):** `rclone-adapter` probes `rclone backend features <remote>: --json` for unmanaged and managed remotes. `BackendCapabilities` defaults missing fields to `Unknown`, prefers SHA-256 over MD5, and returns a typed error on failure; managed calls use the cleared allowlist and `--config=`. This is backend evidence only — receipts still use declared capabilities, and M35 must consume the probe before any probed label is claimed. No real-provider or hash evidence was collected.
- **Merged M32 (`df031aa`):** Home/Recent consume `Catalog::recent_files` via `CatalogService` with freshness flags and live parent revalidation for reveal/copy. Index-backed recency and local journal copy records are shown as **separate sources**, never merged into a fabricated timeline; the GUI was not observed.
- **Verification:** on main `82482d6`, `cargo test --workspace` passed 728 tests with 1 ignored benchmark (catalog 73, catalog-rclone 36, cli 43, credentials 37, desktop 230, domain 59, journal 36, oauth 68, oauth-spike 13, rclone 109, transfer 24); scaffold, fmt and clippy were clean. The 2026-11-17 Add Cloud GUI observation is recorded in the ADR-0012 implementation status; real accounts, provider hash probing, the 1M benchmark, live Keychain and the full config write→Browse flow remain unverified. The next wave is M35 capability consumption, R2 download/open, U6 DnD/IME and R3 packaging/signing; no unmerged mission is marked merged.

### Addendum 2026-11-20 (Arc Canvas Home Overview & Full-Page AddCloud/Settings on `feat/arc-canvas-refactor`)

- **Home Overview (`WorkspaceView::Home` + read-only `rclone about` probe):** Added read-only `probe_storage_about` / `BackendCapabilities::about` (`Features.About`) in `crates/rclone-adapter` (`119` unit + `1` live schema check = `120` adapter tests), bounded concurrent quota + root reachability probes in `SessionStore`, and `HomeView` (`apps/desktop/src/views/home.rs`) rendering real capacity `BarChart` and multi-metric `PieChart` (`已用空间` / `索引文件数` / `连通状态`) alongside per-space health cards. `ManagedOAuth` quota probing remains inactive in `desktop` so entering `Home` never triggers Keychain `-34018` prompts, and unprobed/unsupported protocols never display fabricated numbers.
- **Modal-to-page migrations (`AddCloudView` & 4-page `SettingsView`):** Retired `AddCloudSheet` and `SettingsSheet` (plus `ActiveSheet::{AddCloud, Settings}`) in favor of full workspace routes rendered in the Arc `main_surface`: `AddCloudView` (`apps/desktop/src/views/add_cloud.rs`, clearing transient secrets on route exit) and `SettingsView` (`apps/desktop/src/views/settings_page.rs`) built with GPUI Kit `0.10.0` `Settings` (`外观`, `浏览与安全`, `索引`, `存储`) and `zh-CN` locale (`set_locale("zh-CN")`).
- **Genuine preference wiring & temp-cache hygiene:** Added persisted `window.txt` controls (`StartupPage`, `PaneLayout`, `Sort`, `show_hidden` dotfile filtering in `PaneState`, `MotionPreference` wired into `header`/`transfer_pill`/`command_search`, and `probe_capabilities` + `capability_timeout_ms` read by `TransferService::plan_remote`), plus background-scanned `DataDirUsage` and two-step confirmed cleanup restricted strictly to orphaned `olyvo-download-*` temp directories (skipping active downloads and live PIDs without `unsafe`).
- **Cross-platform App-Owned Quick OAuth (ADR-0013, 2026-11-20):** With explicit owner sign-off on `feat/arc-canvas-refactor`, `AppOwnedRclone` (`authorize_oauth` & `write_oauth_remote`) + `ConfigSink::authorize_and_probe_oauth` + `AddCloudTab::QuickOAuth` replace the blocked Keychain `-34018` path for desktop Quick OAuth (`drive` `drive.readonly`, `onedrive`, `dropbox`). Credentials persist in Olyvo's isolated app-owned `0600` `rclone.conf` (`default_data_dir()`) across macOS and Windows with zero per-launch password prompts, immutable `0600` backup/rollback snapshots, FileVault/BitLocker disclosure, and live `lsjson` gating, while user `~/.config/rclone/rclone.conf` remains untouched and `olyvo-credentials` keeps its Keychain-only invariant.
- **Verification & honest GUI status:** `python3 scripts/check_scaffold.py`, `cargo fmt --all -- --check`, and `cargo clippy --workspace --all-targets -- -D warnings` pass; `cargo test --workspace` passes **823 tests, 0 failed, 1 ignored** (`olyvo-desktop` **308**, `olyvo-rclone` **125 unit + 1 live schema**, plus unchanged `catalog` 73, `catalog-rclone` 36, `cli` 38+5, `credentials` 37, `domain` 59, `journal` 36, `oauth` 68, `oauth-spike` 13, `transfer` 24). Real browser OAuth end-to-end login against live Google/Microsoft/Dropbox accounts remains unverified offline (tested via shell-shim `rclone` + cancellation + rollback + redaction unit tests).

## ADR-0015: ADR-0013 is the only v1 desktop OAuth path (`keychain-oauth` is opt-in)

Date: 2026-11-23. Status: accepted and implemented. **Explicitly approved by the project owner on 2026-11-23**, choosing Plan A of the P1-A task in `docs/AGENT_DEVELOPMENT_GUIDE.md`: do not chase an Apple Developer ID + provisioning profile for v1, and stop paying the compile/dead-code cost of the blocked Keychain path in the default build.

### Context

Two desktop OAuth tracks exist side by side:

- **ADR-0009 / `olyvo-oauth` + `olyvo-credentials`** — Keychain-managed accounts with short-lived access tokens. On real hardware the Keychain write returns `-34018` without a data-protection entitlement and a matching provisioning profile, so the path is **BLOCKED** and no account can be created through it.
- **ADR-0013** — app-owned `rclone --config= authorize`, tokens persisted in Olyvo's isolated `0600` `rclone.conf`. Implemented, shipped and used by `AddCloudView`'s Quick OAuth for `drive`/`onedrive`/`dropbox` with no per-launch prompt.

Keeping the blocked track linked in every build costs a `Security.framework` dependency, ~1.7k lines of desktop gateway code that cannot succeed, and a permanent "which path is real?" ambiguity for users and contributors.

### Decision

1. **ADR-0013 is the single desktop OAuth path for v1.** Quick OAuth in `AddCloudView` is the supported flow; no feature or UI implies that a Keychain-managed account can be created in an unsigned build.
2. **The Keychain/`olyvo-oauth` implementation is compiled only behind an opt-in feature.** `apps/desktop/Cargo.toml` declares:
   ```toml
   [features]
   default = []
   keychain-oauth = ["dep:olyvo-credentials", "dep:olyvo-oauth"]
   ```
   `olyvo-credentials` and `olyvo-oauth` are `optional = true`. `apps/desktop/src/account_gateway.rs` is `#[cfg(feature = "keychain-oauth")]`.
3. **The shell keeps a dependency-free contract.** `apps/desktop/src/accounts_contract.rs` owns the outcome types, typed failures, the `AccountGateway` seam and the fixed user-facing strings, with no provider crate dependency. `production_gateway()` selects the real gateway under the feature and otherwise returns `DisabledAccountGateway`, which answers every call with `ConfigurationFailure::FeatureDisabled` → `OnboardingFailure::FeatureDisabled`. The seam therefore stays honest — it opens no browser, writes no credential and saves nothing, and its user copy points at Quick OAuth. Note that the Workbench v2 shell has **no Accounts route** any more, so in the default build this path is unreachable rather than merely disabled; the stub exists so a future signed build cannot silently inherit a half-wired seam.
4. **Nothing is deleted.** `crates/oauth`, `crates/credentials`, their tests and `apps/oauth-spike` remain workspace members and keep passing; re-enabling the path is a one-flag change plus a signed build.
5. **Drift guards.** `scripts/check_scaffold.py` fails if the desktop default feature list becomes non-empty, if `keychain-oauth` stops gating exactly `dep:olyvo-credentials` + `dep:olyvo-oauth`, or if either dependency stops being optional. macOS CI runs `cargo test`/`cargo clippy` for the desktop **with** `--features keychain-oauth` so the gated code cannot rot.

### Consequences

- The default `olyvo-desktop` build no longer links `olyvo-credentials`/`olyvo-oauth`, and `security-framework` / `security-framework-sys` leave the normal dependency graph entirely, so no Olyvo crate in that build can reach a Keychain API. (The binary still carries a `Security.framework` load command because a UI dependency links it; that is not an Olyvo credential path.) The 17 `account_gateway` tests only run with the feature.
- Default desktop tests: **320**; with `--features keychain-oauth`: **337**. Workspace: **845** default / **862** with the feature (1 ignored benchmark in both).
- `olyvo-credentials` keeps its Keychain-only invariant and `olyvo-oauth` keeps its protocol scope; neither crate learns about the desktop.
- Unchanged by this ADR: ADR-0013's `0600` app-owned config, its backup/rollback, its live-probe gate, and every ADR-0002/0003/0012 prohibition (no RC, no `sync`/`delete`/`move`/overwrite, no secrets in logs/journal/catalog/diagnostics).
- **Not verified:** a real Keychain roundtrip on a signed build (still BLOCKED `-34018`), and on-screen observation of the Accounts route in either configuration. Reopening Plan B (Developer ID + provisioning profile) requires a signed-build probe plus an amendment here, not a silent feature flip.

### Rollback

Remove `--features keychain-oauth` gating and the `DisabledAccountGateway`, restore the two crates as non-optional dependencies, and drop the scaffold guard. The contract module can stay; it is a strict subset of the current gateway surface. No data migration is involved because the disabled path never wrote a credential.

### Addendum 2026-11-25 (V3-4A breadcrumb quick-switch)

- **Scope:** implements the already-approved V3-4A header interaction; no new ADR, provider scope, dependency or cloud mutation is introduced.
- **Interaction:** breadcrumb text keeps its direct `Navigate` behavior. A separate, labelled chevron opens the sibling quick-switch popover, so navigation and branch switching are never ambiguous.
- **Evidence boundary:** the root popover uses the already-loaded sidebar remote list; deeper popovers use only `DirListingCache` through safe `CloudPath::join` projection. No listing/probe is started by opening the menu. Missing and empty caches are distinct honest states, and menus show at most 100 real cached choices with the omitted count disclosed.
- **Shared behavior:** the unified header and both ArcMD pane cards share one implementation and one open target. `Esc`, outside click, route/path changes and selecting a destination close it; the current branch is marked. Motion uses the shared overlay duration and Arc easing, collapsing to one frame under Reduce Motion.
- **Verification:** desktop unit tests cover root/deep projection, file exclusion, malformed names and the menu bound; desktop clippy and the scaffold gate pass. The popover's on-screen click/keyboard path remains unobserved and is not claimed as GUI acceptance.

### Addendum 2026-11-26 (V4 Wave 1/2 structural layering and reuse)

- **Desktop source layering:** `apps/desktop/src/` now separates pure `models/`, background `services/`, local `infra/`, and the existing `session/`, `shell/`, `theme/`, `views/`. `ui_path_bench.rs` lives under `infra/` so the root has exactly 10 entries. This is a move-only boundary change; no service acquires UI ownership and no view gains direct rclone/journal/catalog access.
- **Hotspot splits:** command search, Home and catalog service are directory modules with explicit re-exports preserving existing crate paths. Tests moved without assertion changes and use explicit imports in GPUI glob-import modules.
- **Shared pure formatting:** `olyvo_domain::fmt_util` owns the single civil-date implementation plus byte/duration/Unix-time formatting contracts. It uses only `std`. `oauth-spike` adds a workspace-internal path edge to reuse it; no third-party dependency is introduced. Catalog keeps its local private-directory helper because it remains a standalone SQLite store without a journal dependency.
- **Shared UI primitives:** spacing/radius/typography/layer tokens live in `theme/tokens.rs`; reusable card, badge, empty/error, filter-pill, inline-status and copyable-path builders live in `views/components/`. Existing views reuse only behavior-equivalent primitives. The copyable-path primitive is retained for future behavior-approved migration but is not wired into a new user action in this zero-behavior-change pass.
- **Verification boundary:** root entries 36 → 10; the three specified hotspots' largest implementation 2302 → 886 lines; `civil_from_days` 7 → 1; `ensure_private_dir` 3 → 1; all `views/**/*.rs` 24448 → 24447 lines. The desktop-wide largest file remains `store.rs` at 1862 lines, so the broader ≤1200 scorecard target remains open. No GUI observation is claimed.

## Decision note — queued transfer prioritization (2026-11-27)

- **Scope:** a user-requested extension of the existing single-running-task FIFO. A queued task at waiting-queue position 2 or later may be moved to the front; the running task is never part of that reorder.
- **Service boundary:** `TransferService::prioritize(id)` is the only mutation entry point. It validates membership and queued state, moves the existing in-memory `QueuedTransfer` closure without recreating it, refreshes `queue_position`, and returns `false` for unknown, running, terminal, cancelled or already-first tasks. It performs no journal/config/file I/O, does not change cancellation tokens and does not spawn or stop a worker.
- **UI/accessibility:** `TransfersView` renders a pure-icon `ArrowUpToLine` button only when `TaskSnapshot::can_prioritize()` is true, with the Chinese accessibility label `优先执行排队任务 {id}` and a tooltip stating that the current task is not interrupted.
- **Re-entrancy:** the shell callback defers both the service reorder and `sync_transfer_views` by one turn with `cx.defer`, because the click listener still borrows `TransfersView` and the refresh updates that same entity.
- **Evidence:** the three-task service regression proves execution order **1 → 3 → 2**, unchanged running-task state, no additional worker start and no child reap during reorder. This is an in-memory scheduling preference only: it is not journaled, not restored after restart and not exposed through the CLI. On-screen interaction remains unobserved.

## Decision note — on-demand Folder Diff hash evidence (2026-11-27)

- **Explicit consent:** hash reads are per-row user actions. Rendering, filtering or refreshing a Folder Diff never starts a probe, and there is no batch entry point.
- **Evidence rule:** `olyvo_domain::compare_hash_maps` uses only a common usable algorithm, ordered `SHA-256` > `MD5` > `QuickXorHash`, with ASCII case-insensitive algorithm/digest comparison. No common algorithm, an empty digest or a failed/timed-out probe is labeled unable to compare; it is never promoted to content equality.
- **Process boundary:** each click starts the left and right V6-5B fingerprint probes in parallel through the desktop infra wrapper. The existing 15-second per-probe timeout, cancellation kill+reap and null stderr remain the only process behavior. Reload/close cancels outstanding reads and generation/token guards discard stale responses.
- **Scope:** this adds read-only evidence to Folder Diff mismatch rows only. It does not change copy approval, conflict policy, receipts or `CopySheet`.

## ADR-0016: Signed in-app auto-update for macOS

Date: 2026-12-18. Status: accepted; implemented.

Context: the owner asked for in-app auto-update. The earlier v1 scope excluded auto-update and Olyvo had only manual packaging. Shipping an updater creates a new trust boundary: a forged update must not be installable even if the transport is intercepted.

Decision:

1. **Feed and trust.** The production feed is `https://github.com/Lhy723/olyvo/releases/latest/download/olyvo-update.json`. It is a schema-1 signed envelope: base64 payload plus a base64 RSA-PKCS#1-v1.5/SHA-256 signature over the exact payload bytes. The RSA-3072 public key is `assets/update-signing-public.pem` and is embedded in the new `olyvo-update` crate; the private key stays outside the repository. Verification runs the OS `/usr/bin/openssl dgst -sha256 -verify` over files in a private temporary directory, so no new direct crypto dependency is introduced. A test-only `OLYVO_UPDATE_FEED_URL` may select https or loopback, but can never bypass signature verification.
2. **Manifest.** `{schema, version, notes, targets:[{target,url,sha256,size}]}`. Versions are strict three-part numeric versions and must be greater than the running version. Targets are `macos-aarch64` and `macos-x86_64`. URLs must be https (loopback http allowed for tests). The download is rejected unless its exact size and SHA-256 match the signed manifest. Unknown fields, unsupported schema and duplicate/invalid targets fail closed.
3. **Staging.** Downloads are streamed to `<data>/updates/staging/<version>-<generation>/update.zip` on the background executor, with a shared byte counter for UI progress and cancellation. `unzip -Z1` validates archive paths before `ditto` extracts; `plutil` via `inspect_app_bundle` checks `app.olyvo.desktop`, the signed version and the executable. Nothing is executed until these checks pass.
4. **Transactional install and rollback.** The app writes a 0600 `apply-<token>.json` in the updates directory, spawns the same binary with `--olyvo-apply-update <request.json>` and quits. The helper waits for the old pid to exit, renames the old `Olyvo.app` to a sibling backup, moves the staged app into place, and launches it with `--olyvo-update-confirm <marker>`. The new app writes that marker only after its first main window has opened. If the child exits or does not confirm within 30 seconds, the helper kills it, restores the backup, relaunches the old app, and records a `rolled_back` notice. On success it removes the backup and staging directory. A failure before the swap leaves the old bundle untouched. Only a regular `.app` bundle enables installation (a development build can check but cannot install).
5. **User control and privacy.** The Settings → 软件更新 page shows the running version, manual checking, update notes/size, real download progress with cancellation, install-and-restart, and the one-shot result notice. Auto-check on launch is on by default and persisted as `auto_update_check` in `window.txt`; it can be disabled. Auto-check makes a direct HTTPS request to the fixed GitHub feed (and update archive URLs from the signed manifest), with no proxy inherited, no account/file data, and only `User-Agent: Olyvo/<version>`.
6. **Release tooling.** `scripts/package_macos.sh` with `OLYVO_BUILD_UPDATE_ZIP=1` creates `Olyvo-<version>-<arch>.zip` after signing/notarization. `scripts/make_update_manifest.py` hashes artifacts, builds the payload, signs it with the release private key, verifies with the committed public key, and writes `olyvo-update.json`. Release operators upload both archives and the manifest to the latest non-prerelease GitHub Release. Private key loss/rotation and full steps are in `docs/UPDATES.md`.

Consequences and limits:

- Only macOS is covered. Windows/Linux and other updater frameworks remain out of scope.
- This is a full-zip updater: no delta packages, no silent install, no resume, no downgrade, and no automatic rollback after the new app has confirmed its window.
- Application-level manifest verification is independent of macOS codesign/notarization; official releases should still use `scripts/package_macos.sh`'s signing and notarization credentials.
- Updating `crates/update` is a new workspace member, not a new third-party dependency; transport uses the already approved `ureq`/`sha2` family.
- This records an explicit scope change from the 2026-11-15 no-auto-update note; the older note is left in place with this cross-reference.

## ADR-0017: Local rclone only; Homebrew-managed install/update

Date: 2026-12-20. Status: accepted; implemented.

Context: the owner recalled the original design: rclone must not be put in the app package. The 2026-11-15 approval record indeed marked `rclone distribution` Pending and explicitly left `rclone bundling/signing` and `automatic rclone install/upgrade` unapproved. A later full package nevertheless shipped a bundled rclone; this ADR reverses that default.

Decision:
1. Olyvo does not bundle rclone. `scripts/package_macos.sh` defaults `OLYVO_BUNDLE_RCLONE=0`; the old full/lite split is removed. The legacy `OLYVO_BUNDLE_RCLONE=1` switch is not for releases. The app uses the user's locally installed rclone and keeps the `>=1.76.0` floor.
2. Discovery order is PATH, then the well-known macOS install directories (`/opt/homebrew/bin/rclone`, `/usr/local/bin/rclone`), then the bare name for an actionable error. Homebrew's symlink shims are accepted; the bundle-copy symlink rule remains for any legacy bundle. The resolver is re-settable so an install can be re-probed in the same process.
3. Homebrew path: Settings → 存储 shows "通过 Homebrew 安装 rclone" when missing or "通过 Homebrew 升级 rclone" when a parsed version is below 1.76.0. Olyvo finds `/opt/homebrew/bin/brew` / `/usr/local/bin/brew`, runs `brew install rclone` or `brew upgrade rclone` with argv arrays and `HOMEBREW_NO_AUTO_UPDATE=1`, and never overwrites Homebrew-owned files. Upgrade is only attempted after `brew list --versions rclone` confirms Homebrew owns it. After success the resolver cache is reset and Command::Probe runs.
4. This supersedes the 2026-11-15 `rclone distribution` pending item and the earlier "bundled signed rclone" notes in ARCHITECTURE/SECURITY/DEVELOPMENT. A no-Homebrew fallback is a follow-up, not part of this cut.
5. A version string that cannot be parsed does not authorize a brew action (no false Outdated claim).

## ADR-0018: Owner-approved local upload (`copyto --ignore-existing`) and a separate upload audit

Date: 2026-12-24. Status: accepted; non-UI foundation implemented (M89).

Context: uploading selected local files to the current cloud folder was deferred in v1. On 2026-12-24 the owner explicitly approved implementing it. An upload is the first flow where Olyvo reads the user's local disk and writes to a remote, so it needs the same data-safety invariants as copy: no overwrite, no delete, durable local evidence before the first remote write, honest partial results and cancellation that reaps the child.

Decision:

1. **Direction is one-way and non-destructive.** The only remote mutations are `rclone copyto <absolute local file> <remote:path> --ignore-existing` (per file) and `rclone copy <absolute local root> <remote:dir> --ignore-existing --files-from <0600 list>` (batched), plus the already-permitted idempotent `rclone mkdir` for planned empty folders. Olyvo reads only the selected local folder. No `sync`, `delete`, `purge`, `move`, cross-remote move, overwrite, rclone RC server, shell or automatic rclone install is added; the existing bans stay in force.
2. **Local paths are validated, remote paths stay `CloudPath`.** The source must be absolute, existing and of the expected kind (regular file or directory), and UTF-8; it is passed as one argv element. The destination is validated by `CloudPath`. App-owned destinations keep the pinned `--config=` file; managed destinations keep the cleared, allowlisted environment with `--config=` and no token in argv.
Execution: the child is bounded and cancellable, with stats-only stderr. A same-name destination object is detected by a read-only listing and reported as skipped; it is never overwritten. A successful exit is not completion: each uploaded file is confirmed by a fresh listing (size compared when both sides know it) or marked failed.
3. **Durable audit lives in a separate `uploads.jsonl`.** `transfers.jsonl` folds `Started`/`Finished`/`ItemFinished` into `CopyRecord`s keyed by run id, and its event model is in `olyvo-domain`/`olyvo-journal`, outside M89's scope; injecting upload events there would risk corrupting copy folding for a different record shape. `uploads.jsonl` sits in the same `0700` data directory, is `0600`, starts with `{"olyvo_uploads":1}`, takes a sibling lock, fsyncs every append, rotates before a new job and keeps two segments. A `JobStarted` record is written and synced before the first remote write (mkdir included); if it cannot be written, the job fails with zero backend calls. Records hold destination-relative paths, counts, statuses and a verified flag only: no local paths, credentials, file contents or provider output.
4. **Retry needs re-approval.** A retry is a new job built from a fresh approval that contains only failed/cancelled entries of the same local root and destination. The old approval is never reused, and the service never auto-resumes.
5. **Limits of this cut.** This mission delivers the adapter primitive, pure model types, the upload service and its audit with tests, but no upload UI: the approval sheet and browse integration are a follow-up. GUI evidence therefore does not exist yet and no upload interaction is claimed as observed.

## ADR-0019: Unified in-memory activity surface for uploads, downloads and cloud transfers

Date: 2026-12-24. Status: accepted; implemented in code and unit tests (M93–M96). GUI behavior is not observed on screen.

Context: the owner asked that every upload, download and storage-to-storage transfer be previewable from the bottom button and fully shown in the sidebar transfer-history page, including running animation and each task's live speed. Three existing services already own these jobs: `TransferService` (cloud-to-cloud copy runs), `UploadService` (local uploads) and `DownloadService` (downloads). The history page previously knew only `TaskSnapshot` runs plus durable `transfers.jsonl` records.

Decision:

1. **Three services feed one pure activity model; no service changes owner.** `models/activity_model.rs` derives `ActivityItem` from transfer, upload and download snapshots without I/O: stable `ActivityKey(kind, id)`, unified `ActivityState`, honest percent/bytes/speed/ETA, elapsed time, and `running`/`cancelling`/`can_cancel`/`can_retry` flags. Ordering uses each snapshot's real start instant so terminal rows do not drift with poll time as `now` advances. The bottom dock (`views/transfer_pill.rs`) and the sidebar transfer-history page (`views/transfers.rs`) both consume this model.
2. **Session-only rows are never durable journal records.** Uploads and downloads are in-memory session snapshots (UploadService retains at most 16 terminal jobs; DownloadService at most 8 tasks). The history page renders them as separate `Activity` timeline rows marked `仅当前会话`, never as `Journal` rows and never merged into `transfers.jsonl`; transfer runs keep their existing `Session`/`Journal` rows, receipts and folder trees. The cumulative insights bar stays transfer/journal-only and is explicitly labelled `仅云间传输 …（不含上传/下载）`, with a tooltip explaining that upload/download sessions are excluded.
3. **Progress and live speed stay honest.** A percent bar paints only a real measured percent; active values are capped at 99 and 100 is reserved for verified terminal completion. A missing percent is an indeterminate flow animation only while active and paints no bar once terminal. Speed comes only from service measurements: `None` while running reads `计算中`, `Some(0)` reads `0 B/s` as a measured stall, `Some(n)` reads the formatted rate, and terminal snapshots drop the live rate. ETA is shown only when the provider/service measured one. All row animation (active pulse, progress flow/sheen, speed pulse) is gated by Reduce Motion.
4. **Actions dispatch by kind; retry is always re-approved.** `OlyvoApp::cancel_activity(&ActivityKey, cx)` routes to `TransferService::cancel`, `UploadService::cancel` or `DownloadService::cancel`, and cancellation is a request: a cancelling row reads `正在取消…` and disables repeat cancel, never `已取消` before the child/worker confirms the terminal state. `OlyvoApp::retry_activity(&ActivityKey, window, cx)` reopens the copy approval sheet for a transfer and a fresh narrowed upload approval sheet for a failed/cancelled upload; downloads have no retry. `open_activity_receipt` and folder trees apply only to cloud-to-cloud transfers. View callbacks defer one turn before calling the shell so a child-view listener never re-enters `sync_transfer_views` on the same borrowed entity.
5. **Shell feed.** `sync_transfer_views` derives upload/download `ActivityItem`s from `unified_activity(...)` (all kinds except transfers) and passes them to `TransfersView::set_snapshots`, alongside transfer snapshots, history and task item evidence. The history page includes these rows in its `进行中 / 已完成 / 失败·中断` sections, `全部 / 进行中 / 失败·中断` filters, keyword search (source, destination, title, kind, state/cancelling text), header totals and retryable counts.

Consequences and limits:
- No dependency, OAuth scope, provider API or data-safety rule changes. Upload/download retry still requires user re-approval and never auto-resumes; downloads remain non-mutating of the remote.
- Upload/download session rows disappear when their service prunes terminal jobs or on relaunch; `uploads.jsonl`/`transfers.jsonl` remain the durable audit surfaces. The transfer-history page does not claim session rows are journal evidence.
- Evidence is unit/service tests over grouping, filters, keyword search, speed/progress honesty, Reduce Motion gating, per-kind action visibility and no journal merge; desktop tests, clippy, fmt and scaffold pass. On-screen GUI behavior (spinner, flow animation, cancel/retry clicks, overlay layout) and real-account upload/download/transfer execution are not observed and are not claimed as GUI acceptance.

### Addendum 2026-12-24 (M97 removed arbitrary caps; M98 durable upload/download history)

This addendum supersedes the session-only wording above where it conflicts; the historical M93–M96 record is left intact.

1. **Arbitrary activity caps removed (M97, merged `2b90cd4`).** The owner questioned why activity was memory-only, why only 16 upload jobs and 8 downloads were retained, and why a drag of more than 10 files started only 9; the queue, retention, drop and history-display caps had no safety role. `UploadService` no longer has `MAX_TASKS=16`, `MAX_QUEUED=8`, the `10_000` file or depth-`32` walk limits, and no longer returns `QueueFull`; `TransferService` no longer caps tasks/queue at 16/8; `DownloadService` no longer caps tasks at 8 or drag-out batches at 16; drop normalization no longer truncates at 64 paths; and `TransfersView` no longer hides journal rows beyond 60. Every requested file/drop/task is accepted and retained, and every accepted item starts subject to the real per-file execution rules. **Safety bounds that remain unchanged:** no `sync`/`delete`/`purge`/overwrite, approval before any mutation, the durable `started`/audit record before the first remote write, `--ignore-existing`, per-file verification, cancellation kill+reap, bounded listing/child timeouts, null stdio for mutations, the `0600`/`0700` audit files with 1 MiB × 2-segment rotation, catalog result/privacy bounds, and natural OS resource limits. Removing a configured cap does not license fabricating progress, completion or verification.
2. **Durable upload/download history sources (M98).** Upload history is reconstructed from the existing `uploads.jsonl` v1 audit (`JobStarted`/`FileFinished`/`JobFinished`) with no format change, so old builds stay compatible. Downloads now have a private `downloads.jsonl` in the `0700` data directory (`0600`, sibling `.lock`, exclusive-lock + fsync append, rotation before `DownloadStarted`, keeps two 1 MiB segments, header `{"olyvo_downloads":1}`, newer-format refusal) written by `DownloadService`: `DownloadStarted { id, at_unix_ms, source }` before the worker spawns and `DownloadFinished { id, at_unix_ms, status: completed|failed|cancelled }` when the worker settles, with a failed record closing a spawn failure. `DownloadService::new_audited_with_signal` attaches the default audit in the shell; test constructors keep the no-audit default. An audit append failure is recorded on the download snapshot's `audit_error` (fixed user-facing text, no raw OS path) and surfaced once by the shell as a non-blocking toast; the download itself is never blocked.
3. **Privacy fields.** Upload records hold destination-relative paths, counts, statuses and a verified flag; download records hold only the remote-relative source path and outcome timestamps. Neither file stores local absolute paths, byte sizes, speeds, durations, file contents, credentials or provider output. Records are `Debug`-redacted in the UI model.
4. **Grouping across process sessions.** Upload job ids and download ids reset to 1 each process. Reconstruction walks events in sequence: a new `JobStarted`/`DownloadStarted` reusing an id with an open record closes the older record as `Interrupted`, and any record still open at end of file is `Interrupted`; orphan finishes without a start are ignored. `JobStarted` reusing an open id behaves the same way. Stable UI keys include the recorded start millisecond so reused ids stay distinct.
5. **Session-only vs durable distinction.** `OlyvoApp` captures the boot wall-clock millisecond once; `refresh_history` loads `transfers.jsonl`, `uploads.jsonl` and `downloads.jsonl` off the UI thread and keeps only durable records started strictly before boot, so the in-memory session rows (`仅当前会话`) are never duplicated. Durable upload/download rows render in `进行中 / 已完成 / 失败·中断` (completed → `已完成`, failed/cancelled/interrupted → `失败·中断`), filters, keyword search, day grouping and counts as read-only `历史记录` rows with kind icon/label, destination or remote source, outcome and upload counts; they offer no cancel, retry, receipt or folder tree because the durable record lacks the approval/root binding, and they never invent bytes, speed or duration. `transfers.jsonl` rows stay distinct and the cumulative insights bar stays transfer/journal-only.
6. **Evidence boundary.** `cargo test --workspace` (1469 passed / 4 ignored; desktop 804 passed / 2 ignored default), `check_scaffold.py`, `cargo fmt --all -- --check` and desktop clippy pass; no on-screen GUI observation or real-account upload/download run is claimed.
