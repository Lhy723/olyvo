# Architecture decision records

## ADR-0001: Native Rust + GPUI Kit 0.8.1

Date: 2026-11-08. Status: accepted for bootstrap.

Why: Desktop UX needs dense lists, split panes, keyboard navigation and native background operations; GPUI Kit is a packaged and version-aligned component layer. Cost: unstable pre-1.0 APIs and OS build requirements. Keep domain crate UI-agnostic.

Update 2026-11-09: pin moved to `=0.9.0` (GPUI snapshot 0.3.10 → 0.3.11) after verifying release notes — the only breaking change is public theme structs becoming `#[non_exhaustive]`, unused here — with zero source changes, green fmt/clippy/tests, and a successful window boot on the upgraded build.

## ADR-0002: Read-only rclone subprocess for bootstrap

Date: 2026-11-08. Status: accepted for bootstrap.

Why: rclone is mature and multi-provider; no need to reimplement protocols. Start with process invocation without shell and without exposing privileged RC. Limit scope to listremotes/lsjson/version until audited worker exists.

## ADR-0003: Explicit, staged writes

Date: 2026-11-08. Status: accepted as safety principle (implementation pending).

All future copy jobs require plan + approval + persistent job state + verification. Never implicitly delete originals. Revisit API design with UI and security review prior to T05.

## ADR-0004: Name is provisional

Date: 2026-11-08. Status: provisional.

'Olyvo' is a temporary working brand, not legally cleared. Avoid registering domains or publishing official installers without trademark and app-store collision checks.

## ADR-0005: UI is built from GPUI Kit components and theme tokens

Date: 2026-11-09. Status: accepted.

Why: the first bootstrap UI hand-rolled lists, breadcrumbs, focus and keyboard handling with hardcoded hex colors. That duplicated behavior the Kit already ships (virtual scrolling, row selection, keyboard navigation, accessibility semantics) and diverged from its visual system. The desktop UI now composes Sidebar, DataTable, Alert, Button, Icon, Spinner and StatusBar, reads colors from `cx.theme()`, uses `SharedString` for persistent text, and routes keyboard commands through typed Actions with key bindings. Cost: the UI is coupled to Kit component APIs (pre-1.0); upgrades require reading release notes and re-verifying the surface.

## ADR-0006: Durable local transfer journal

Date: 2026-11-15. Status: accepted.

Why: T05 appended only a terminal summary line, so a crash or force quit during a copy left no local trace — remote files may have been written that Olyvo could not explain afterwards. `docs/SECURITY.md` requires persisting a transfer **before** execution.

Decision: a small `crates/journal` crate (`olyvo-journal`, no GPUI, no rclone) owns an append-only line-delimited JSON journal, `transfers.jsonl`, in the per-user data directory (macOS `~/Library/Application Support/Olyvo`, Linux `$XDG_DATA_HOME/olyvo` else `~/.local/share/olyvo`, Windows `%APPDATA%\Olyvo`):

- `{"event":"started",…}` is written and `sync_data()`-flushed before the first remote write. If it cannot be persisted, **no copy starts** — a copy with no local record is not allowed.
- `{"event":"finished",…}` carries the terminal state, per-item status, and verification issues.
- `olyvo-domain::fold_journal` replays events into `CopyRecord`s. A `started` without `finished` is `Interrupted` (app exited mid-copy). Any event that does not replay into a validated run — unknown id, non-terminal state, duplicate id, mismatched item list, non-cloud/invalid path, traversal item name, recursive destination — is counted and dropped instead of trusted.
- Retrying a recorded run reopens the normal confirmation dialog; nothing is retried automatically. The copy path keeps `--ignore-existing`, so a retry can never overwrite.
- The journal stores names, `is_dir` flags and statuses only: no file contents, no sizes, no credentials, no rclone output.

Costs: one journal read at startup, two fsyncs per copy run, and an on-disk format that must stay backward compatible — the wire tokens are pinned by a test. The plain-text journal is readable by the local user; it is metadata only and can be deleted, which simply clears the history.
