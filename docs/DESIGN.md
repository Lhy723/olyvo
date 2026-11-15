# Experience direction — Olyvo

Target: calm, native, useful. Not an FTP client UI with a cloud icon.

## Information architecture

Sidebar: unified home, locations (per provider), favorites (future), transfers (future), settings.
Center: files and folders with breadcrumbs, virtualized rows and sorting (done).
Inspector: selected file metadata, source/provider, path, available operations (future).
Bottom: transfer queue with explicit status (future).

## Interaction rules

- Single click selects; double click opens on desktop (current bootstrap uses click-to-open for folders, to be corrected).
- Keyboard-first: Cmd/Ctrl+K global search, arrows navigate, space quick look (future).
- Background indexing does not hijack focus.
- Never call a provider 'offline' based only on one transient timeout.
- Progress is real; never show 100% before verification.
- Accessibility: focus outlines, text labels, high contrast, full keyboard navigation.

## Visual language

Initial palette: deep navy backgrounds, warm off-white text, restrained teal for action, subtle slate borders. Follow system theme later. Prefer spacing and typography over decorative gradients. Use GPUI Kit semantic theme tokens once integrated; current bootstrap has constant colors only.

## Screens for future design review

1. First launch / connect provider.
2. Unified home (recent, favorites and search).
3. Two-pane cross-cloud file manager.
4. Transfer approval diff: source, target, collisions, estimated cost.
5. Transfer center with recoverable error states. *(Bootstrap: 传输记录 dialog lists runs with state and counts, offers 重试 through the confirmation dialog, and a dismissible banner announces interrupted runs. A real queue with progress and per-item retry is future work.)*

Require screenshot QA on macOS/Windows/Linux before closing any user-facing task.
