# Accessibility audit (V2-C1)

Date: 2026-11-24 · Scope: `apps/desktop` (GPUI 0.3.12 / gpui-kit 0.10.0) · Method: source review + static check + one live keyboard check.

VoiceOver cannot be "run" by an agent — this document separates what was **measured**, what was **fixed**, and what still needs a human listening pass.

## 1. Findings

| # | Finding | Severity | Status |
| --- | --- | --- | --- |
| F1 | 36 icon-only `Button`s had no accessible name; VoiceOver announces them as an unnamed "按钮" | High | **Fixed** — each now carries a Chinese `accessibility_label` |
| F2 | Nothing prevented the next icon-only button from shipping unnamed | High | **Fixed** — `scripts/check_scaffold.py` now fails on any icon-only button without a label (proven by removing one label: the check reports the exact `file:line`) |
| F3 | The custom ⌘K overlay is not a kit dialog; closing it left no focused element, so every global shortcut died until the next click | High | **Fixed earlier** (`7a06228`) — focus returns to the active pane; re-verified on screen (⌘K → Esc → ⌘K) |
| F4 | Kit dialogs (`window.open_dialog`) — rename/copy/receipt/download/preview — rely on the kit to restore focus on close | Medium | **Resolved by the kit** — `gpui-component`'s `open_dialog` captures `window.focused(cx)` and `close_dialog_internal` returns that handle, which the root restores; our panes own a focus handle, so `Esc` returns focus. A live keyboard pass (F2 → Esc → Space) is still worth doing once on a real session |
| F5 | Focus ring visibility on custom-drawn rows (file list, sidebar) is not styled explicitly | Medium | **Unverified** — needs a look at the running app |
| F6 | Row hit targets are custom `div`s with `on_click`; they are not AX buttons. They remain operable by keyboard through actions (`↑/↓`, `Enter`, `Space`, `F2`) | Low | **Accepted for v1**, documented |

## 2. What was measured

Keyboard map, from `apps/desktop/src/main.rs` (35 bindings, context-scoped where noted):

| Surface | Keys |
| --- | --- |
| Navigation | `⌘[` / `⌘]` back/forward, `⌥←` / `⌥→` (explorer context), `⌫` up one level, `⌘R` refresh |
| Tabs | `⌘T` new, `⌘W` close, `⌘⇧\` toggle sidebar |
| Search & commands | `⌘K` palette, `⌘F` filter, `⌘,` settings, `⌘/` help, `⌘⌥←/→` focus pane |
| File actions | `Enter` open, `Space` preview, `F2` rename, `⌘I` inspector, `⇧↑/↓/Home/End` extend selection, `⌘⌥1/2/3` sort by name/size/modified (repeat flips direction) |
| Transfers | `⌘⇧D` dock, `⌘⇧R` retry |
| App | `⌘Q` quit |

Every command in the list is reachable without a pointer; nothing in the audit found a mouse-only **command** (only mouse-only *rows*, which have keyboard equivalents).

## 3. Static enforcement

`scripts/check_scaffold.py` gained `icon_button_label_offenders()`: it walks `apps/desktop/src`, finds `Button::new(...)` chains that render only an `.icon(...)`, and fails when none of the 16 builder lines carries `accessibility_label`. Current state: **0 offenders**.

This is a heuristic, not a proof: a text label built from a non-literal expression can still be missed, which is why the 16 icon+text buttons in this pass were labelled by mirroring their visible text expression.

## 4. Still needs a human (cannot be automated here)

1. **VoiceOver listening pass** — run VoiceOver (`⌘F5`), tab through sidebar → tab bar → file list → inspector → each sheet, and confirm every stop is announced with a name and role.
2. **F4 focus return** — with a file selected: `F2` → `Esc` → `Space`; then `Space` again. If preview no longer opens, the dialog did not restore focus and the same `cx.defer` + `focus_pane` treatment as F3 is required.
3. **F5 focus ring** — keyboard-tab through the panes and confirm the focused element is visually distinguishable in both themes.
