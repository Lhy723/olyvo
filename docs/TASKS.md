# Agent-ready task queue

> Agents: choose **one** task at a time. Only mark done with commands/screenshots verifying acceptance. Default branch remains safe/read-only.

## T00 — Verify scaffold (highest priority, unblocked)

**Acceptance:** Mac compiles and opens GPUI window; `cargo test -p olyvo-domain -p olyvo-rclone` passes; CLI `doctor` gives actionable error without rclone; real test remote browses files; CI formatting/checks green. Fix only compatibility and boot bugs. **No mutation operations.**

**Verification (2026-11-08, macOS 27.2.0 arm64, rustc/cargo 1.99.1, rclone 1.76.0):** local equivalents of the CI checks green; CI workflow itself unverified until the repo gains a remote. `cargo fmt --all -- --check` green (after `cargo fmt --all`); tests 5 (domain) + 4 (rclone) pass; `cargo clippy --workspace --all-targets -- -D warnings` green after removing an unused `ButtonVariants` import and collapsing one `if let`/`if` in `apps/desktop/src/main.rs`; `cargo check -p olyvo-desktop` green; `scripts/check_scaffold.py` PASS. GUI verified on screen: empty state with actionable message, disposable `alias` remote (defined via `RCLONE_CONFIG_*` env vars, no `rclone.conf` change) detected, root listing, descend into subfolder and back all work read-only. `cargo run -p olyvo-cli -- doctor` reports "rclone executable not found; install rclone >= 1.76.0" when rclone is absent from PATH. Remaining third-party note: `block v0.1.6` future-incompat warning inside the gpui dependency tree (not our code).

## T01 — Double-click navigation + breadcrumb (blocked by T00)

**Acceptance:** single click selects file/folder, double click opens folder, breadcrumb and back work; keyboard navigation; loading state doesn't block UI; staleness guard prevents wrong folder results; tests for path traversal.

**Verification (2026-11-08, macOS 27.2.0 arm64):** implemented in `apps/desktop/src/main.rs` (breadcrumb from new `CloudPath::segments()`, single-click select / double-click navigate via `click_count`, ArrowUp/Down + Enter + Escape/Backspace on a focusable list container) and `crates/domain/src/lib.rs` (segments + 4 tests incl. traversal round-trip; extended with empty-component tests after review). Observed on screen against a disposable env-var `alias` remote: single click selects + highlights, double click enters folder exactly once, breadcrumb segments jump to ancestors, 返回上一级 works, ↓/Enter keyboard navigation works, Escape returns to parent, stale in-flight results still discarded by the generation guard. Post-review build (accessibility roles + tab-stop fixes) is fmt/clippy/test green but those interactions await re-observation after screen unlock; known deferred items: selected row does not scroll into view (T03 virtualization), shared generation counter lets 刷新云盘 drop an in-flight listing (pre-existing, noted for T03).

## T02 — Guided read-only remote onboarding (blocked by T00)

**Acceptance:** app detects rclone binary and existing remotes; connect screen explains `rclone config` and guides user without exposing config contents; handle missing executable, revoked credentials, empty account list.

**Verification (2026-11-08, macOS 27.2.0 arm64):** adapter gained `RcloneClient::probe()` / `RcloneStatus` / `RcloneProbe` with 9 unit tests incl. Ready-with-remotes and Ready-with-empty-remotes arms (temp-script shims, deterministic on macOS ARM). Desktop gained a `ConnectState` onboarding flow (Probing / Ready / MissingRclone / RcloneBroken / NoRemotes) with Chinese guidance, retry buttons, no config/stderr exposure; listing failures keep the browse position with an inline actionable status + 重试 instead of the credentials panel (review fix). `olyvo-cli doctor` rewritten on probe: Ready → exit 0 (+ next step at 0 remotes), ExecutableMissing / CommandFailed → actionable Chinese + exit 1 — verified in four environments (with remotes, zero remotes, rclone absent, fake failing binary). GUI observed on screen: probe detects env remote and opens Ready explorer; the three guidance panels (MissingRclone / RcloneBroken / NoRemotes) are code-reviewed and compile but their on-screen rendering awaits observation after screen unlock. Review findings fixed before commit: file rows now expose `Role::Button` + aria labels + AX click (restored after the Button→div regression), file list is a tab stop so keyboard navigation works without a prior mouse click, and doctor output is fully Chinese.

## T03 — Two-pane file explorer (blocked by T01)

**Acceptance:** independent pane histories, keyboard focus, list virtualization for 10k synthetic entries, sorting, item selection; no data mutations; screenshot QA.

## T04 — Copy plan preview & risk engine (blocked by T03)

**Acceptance:** preview from 2 remotes, exact source/target, conflict/no-overwrite default, estimated cost and capabilities; no writing. Unit and property tests for safe path/recursive transfer.

## T05 — Safe copy worker MVP (blocked by T04; human security approval REQUIRED)

**Acceptance:** user explicitly approves; durable queue journal; copy only; verification, retries, cancellation with partial artifact details; interruption and collision fixture tests; no implicit delete; end-to-end test against disposable isolated remotes.

## T06 — SQLite catalog and unified search (blocked by T03)

**Acceptance:** opt-in index of only filename metadata, provider + path, timestamps, bounded refresh; FTS5 queries; account disconnect cleanup; stale result indicators and no leak of contents.

## T07 — Packaging, signing, QA (blocked by T05)

**Acceptance:** signed notarized Mac build, Windows+Linux builds, clean uninstall, no credentials included, license inventory, test upgrade/rollback. Human approval for telemetry.

## Human approval gates

- OAuth permissions and user account access patterns.
- Any destructive operation, copy overwrite behavior, move/source cleanup.
- Data retention/indexing/telemetry defaults.
- Release branding, trademark, commercial licensing and signing.
