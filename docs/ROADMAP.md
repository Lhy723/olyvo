# Roadmap and release gates

## Phase 0 — Scaffold and verification (current)

- [x] Workspace and crates
- [x] Read-only rclone CLI adapter with JSON parsing
- [x] Domain invariants and unit tests
- [x] GPUI Kit native explorer source with background listing
- [x] Agent guidelines / architecture / security docs / CI config
- [x] **Run cargo build/tests on an actual Rust environment**
- [x] Screenshot QA on macOS
- [x] Generate and commit `Cargo.lock` after dependency resolution

## Phase 1 — First usable vertical slice

- [x] Rclone onboarding flow for existing remotes (first no OAuth automation)
- [ ] Two-pane navigator with keyboard, drag and drop
- [ ] Explicit copy preview with conflicts and confirmation
- [x] Durable copy job + cancellation + verification (journal written before the first write)
- [x] Recover from interruption / repeated command safely (interrupted runs are surfaced and retried only after re-confirmation)
- [ ] Automatic resume of an interrupted run without user confirmation (deliberately not implemented)

## Phase 2 — One-space experience

- [ ] Local SQLite index with provider-aware scan, metadata privacy controls
- [ ] Unified global search with stale-result marker
- [ ] Recent and favorites, virtual collections
- [ ] Transfer queue & local notifications

## Phase 3 — Distribution

- [ ] Signed macOS release; Windows and Linux QA
- [ ] Account import wizard; least-scope OAuth where possible
- [ ] Auto updates and crash reporting (opt-in)
- [ ] Installer, migration and rollback story

## Deferred

- One-way sync / backup, mount, AI categorization, photo duplicate detection, source deletion/move. Never let these distract from safe basic copy.
