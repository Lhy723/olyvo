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
