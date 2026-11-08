# Agent-ready task queue

> Agents: choose **one** task at a time. Only mark done with commands/screenshots verifying acceptance. Default branch remains safe/read-only.

## T00 — Verify scaffold (highest priority, unblocked)

**Acceptance:** Mac compiles and opens GPUI window; `cargo test -p olyvo-domain -p olyvo-rclone` passes; CLI `doctor` gives actionable error without rclone; real test remote browses files; CI formatting/checks green. Fix only compatibility and boot bugs. **No mutation operations.**

**Verification (2026-11-08, macOS 27.2.0 arm64, rustc/cargo 1.99.1, rclone 1.76.0):** local equivalents of the CI checks green; CI workflow itself unverified until the repo gains a remote. `cargo fmt --all -- --check` green (after `cargo fmt --all`); tests 5 (domain) + 4 (rclone) pass; `cargo clippy --workspace --all-targets -- -D warnings` green after removing an unused `ButtonVariants` import and collapsing one `if let`/`if` in `apps/desktop/src/main.rs`; `cargo check -p olyvo-desktop` green; `scripts/check_scaffold.py` PASS. GUI verified on screen: empty state with actionable message, disposable `alias` remote (defined via `RCLONE_CONFIG_*` env vars, no `rclone.conf` change) detected, root listing, descend into subfolder and back all work read-only. `cargo run -p olyvo-cli -- doctor` reports "rclone executable not found; install rclone >= 1.76.0" when rclone is absent from PATH. Remaining third-party note: `block v0.1.6` future-incompat warning inside the gpui dependency tree (not our code).

## T01 — Double-click navigation + breadcrumb (blocked by T00)

**Acceptance:** single click selects file/folder, double click opens folder, breadcrumb and back work; keyboard navigation; loading state doesn't block UI; staleness guard prevents wrong folder results; tests for path traversal.

## T02 — Guided read-only remote onboarding (blocked by T00)

**Acceptance:** app detects rclone binary and existing remotes; connect screen explains `rclone config` and guides user without exposing config contents; handle missing executable, revoked credentials, empty account list.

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
