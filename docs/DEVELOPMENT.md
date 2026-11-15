# Local development

## Versions (checked 2026-11-08)

| Component | Choice | Why |
| --- | --- | --- |
| Rust | `1.99.1` / 2024 edition | latest stable patch (2026-10-15) |
| GPUI Kit | `=0.9.0` | released 2026-11-02; supplies pinned GPUI 0.3.11 snapshot. 0.9.0 breaking change is limited to `#[non_exhaustive]` theme structs (unused here); upgrade verified 2026-11-09 |
| rclone | `>=1.76.0` tested target | current upstream release (2026-11-06), with security fixes |
| async UI | GPUI background executor | no extra Tokio runtime needed for startup explorer |
| transport | `std::process::Command`, copy-only writes | avoids exposing privileged RC server; `--ignore-existing` guarantees no overwrite |
| index (future) | SQLite + FTS5 | no server requirement |

Do not install a second, independently versioned GPUI crate; GPUI Kit already pins its compatible version. Ignore examples targeting older `gpui-component` APIs.

## macOS

```bash
xcode-select --install
brew install rclone
rustup toolchain install 1.99.1 --component rustfmt clippy
rclone config
cargo run -p olyvo-desktop
```

## Windows

Install Rust MSVC toolchain and Visual Studio C++ Build Tools. Install rclone 1.76.0+ and put it in PATH; then `cargo run -p olyvo-desktop`. Real Windows GUI verification is pending.

## Linux

Follow GPUI Kit platform prerequisites at https://gpui-kit.com/docs/getting-started ; packages differ by distribution. For Ubuntu/Debian the GPUI ecosystem typically needs system development libraries for fontconfig, freetype, X11, Wayland and Vulkan/graphics. Do not guess a universal `apt install` list; check the current official instructions before deployment.

## First run

```bash
rclone version
rclone config
cargo test --workspace
cargo run -p olyvo-cli -- doctor
cargo run -p olyvo-cli -- remotes
cargo run -p olyvo-cli -- ls mydrive:
cargo run -p olyvo-cli -- transfers   # read-only view of the local copy journal
cargo run -p olyvo-desktop
```

Only the desktop copy action writes: it copies the selected items into the other pane with `--ignore-existing` (same-name files are skipped, never overwritten) and never deletes or moves anything. Every copy is confirmed in a dialog first, its `started` record is flushed to `transfers.jsonl` before the first remote write, and the terminal state is journaled afterwards. rclone's own `config` is an external interactive configuration command and may modify its own settings.

## CI and release hygiene

- CI tests domain/adapter/CLI without real accounts, and checks desktop on macOS.
- On a networked developer machine run `cargo generate-lockfile` and **commit Cargo.lock** for application reproducibility; initial ZIP cannot include a resolved lockfile if no registry access is available.
- Desktop must undergo platform smoke and screenshot testing before release.
- Build signing/notarization/installers/auto-update are roadmap items.

## Troubleshooting

- `rclone executable not found`: install it and verify `rclone version` works in your shell PATH.
- No configured remotes: `rclone config` then refresh the sidebar.
- GPUI compilation error: check Rust toolchain, native libraries, GPUI Kit pinned version, and compare the official Kit example.
- GUI shows an error after account selection: run the equivalent `rclone lsjson --max-depth 1 remote:` directly with a **test** account; avoid sharing unredacted output or logs.

## Local data

Olyvo keeps a small local state directory, resolved per platform by `olyvo_journal::default_data_dir()`:

| Path | Contents |
| --- | --- |
| `transfers.jsonl` | append-only copy journal: run ids, paths, item names/kinds/statuses, timestamps. No contents or credentials. |
| `settings.txt` | theme mode only. |

Delete the directory to reset the UI settings and copy history; nothing on any remote changes.

## Test and verification notes

- `cargo test --workspace` covers domain invariants, the journal (format, folding, corruption), the rclone adapter (argument vectors, exit codes, cancellation) and desktop logic (journal-before-write ordering via a shell shim, retry previews, labels). It needs no accounts and no network.
- The copy-ordering test uses a temporary shell shim in place of `rclone` (`RcloneClient::with_executable`), so it works on any machine with `/bin/sh`.
- Known pitfall: files that glob-import the Kit (`use gpui_kit::*;`) must not host a `mod tests` with a `use super::*;` — GPUI's re-exported `test` macro then shadows `#[test]` and the compiler reports a recursion limit error. Put such tests in their own module file with explicit imports (see `apps/desktop/src/transfers_tests.rs`).
- Enabling `gpui-kit/test-support` (for headless UI tests) currently fails dependency resolution: `gpui-fast v0.1.13` requires `taffy =0.15.0` while the pinned `gpui-pre 0.3.11` resolves `taffy 0.15.1`, so the resolver reports a conflict. Re-check this after a GPUI Kit/GPUI release before attempting headless UI tests again; do not downgrade taffy for the app merely to run tests.
- GUI verification still needs a human or a machine with screen-recording permission. In sessions without it, report the window as present (CoreGraphics window list) but do not claim the UI content was observed.
