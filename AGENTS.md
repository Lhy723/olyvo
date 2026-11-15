# Agent operating contract — Olyvo

> **MUST READ before any edits.** Applies to omp/Oh My Pi, Codex, Claude Code, Cursor, and any autonomous coding agent.

## Mission

Build the best local-first desktop client for multiple cloud storage providers: one place, safe operations, a calm and fast native UX. The repo currently contains a **browsing + copy-only bootstrap** (copy skips conflicts and never overwrites/deletes/moves), not a finished product.

## Non-negotiables

1. **Data safety first.** Do not implement delete, move, overwrite, or sync without a human-reviewed confirmation UI, dry run, conflict strategy, and replayable tests. `rclone sync` may DELETE files; forbidden in the initial milestones.
2. **Credential isolation.** Do not print rclone config, tokens, secrets, stderr that may contain secrets, or mount RC externally. rclone RC is privileged; use read-only subprocesses first.
3. **Never fake state.** Demo/test fixtures must be clearly labeled. All displayed connected remotes come from rclone, never hardcoded.
4. **Small changes.** One Task ID per branch/PR. Prefer a minimal, complete vertical slice over new broad abstractions.
5. **Respect boundaries.** `domain` cannot depend on gpui/rclone; `rclone-adapter` cannot import gpui; `desktop` orchestrates view state.
6. **UX consistency.** Any user-visible error explains what happened and what to try. Do not bury errors in logs only.
7. **Avoid ungrounded version upgrades.** GPUI Kit is pinned to `=0.9.0` for reproducibility. Verify docs/releases before changing versions. Commit a Cargo.lock after the first successful dependency resolution.
8. **Environment honesty.** If tests cannot run, explicitly report why, which checks ran, and which remain unverified.

## Agent workflow

- Read `docs/PRODUCT.md`, `docs/ARCHITECTURE.md`, `docs/SECURITY.md`, `docs/ROADMAP.md`, `docs/TASKS.md`.
- Pick top unblocked task in `docs/TASKS.md`.
- Describe a short plan and affected files; implement focused changes.
- Run `cargo fmt --all -- --check`, `cargo test -p olyvo-domain -p olyvo-rclone`, `cargo clippy ...`, and `cargo check -p olyvo-desktop` if toolchain is available.
- Add tests for boundary conditions and explain UX impact.
- Update `docs/DECISIONS.md`, `docs/TASKS.md`, and `CHANGELOG.md` when behavior changes.
- Request human approval before: destructive actions, new OAuth permissions, switching transport/security architecture, collecting telemetry, adding paid cloud services, or changing licensing.

## Implementation notes

- Use `gpui_kit::application().with_assets(...)`, `gpui_kit::init(cx)`, and `gpui_kit::open_window(...)` as documented by GPUI Kit 0.9.0.
- Build UI from GPUI Kit components (Sidebar, DataTable, Alert, Button, Icon, Spinner, StatusBar, …) and read colors from `cx.theme()` tokens. No hardcoded hex colors, no hand-rolled replacements for components the Kit already provides. Persistent UI text uses `SharedString`; element IDs come from stable domain values, never mutable indices.
- Never block the GPUI UI thread on subprocess IO. Use background tasks and generation guards.
- `CloudPath` is a remote-relative path, not a local filesystem path.
- Implement **copy then verify then optionally delete** for future moves, never direct remote-to-remote destructive rename by default.
- Journal invariant: the `started` transfer record is flushed to disk **before** the first remote write; if it cannot be written, the copy must not start. Never auto-resume an interrupted run — surface it and retry only through the confirmation dialog.
- Unit tests live in files that must not `use super::*` under a Kit glob import (GPUI's re-exported `test` macro shadows `#[test]`); put such tests in their own module file with explicit imports.
- Provider capability differences must be explicit (`server_side_copy`, hash availability, timestamps, case sensitivity, versioning).

## Commands

```bash
python3 scripts/check_scaffold.py
cargo fmt --all -- --check
cargo test --workspace
cargo clippy --workspace --all-targets -- -D warnings
cargo run -p olyvo-cli -- doctor
cargo run -p olyvo-cli -- transfers
cargo run -p olyvo-desktop
```

## Definition of Done

A change is done only if acceptance criteria and tests pass, docs match code, no secrets leaked, and GUI behavior was actually observed on a real supported OS when UI changed. Never claim a UI was visually verified if it was not.
