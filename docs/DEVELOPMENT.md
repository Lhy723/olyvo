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
cargo test -p olyvo-domain -p olyvo-rclone
cargo run -p olyvo-cli -- doctor
cargo run -p olyvo-cli -- remotes
cargo run -p olyvo-cli -- ls mydrive:
cargo run -p olyvo-desktop
```

Only the desktop copy action writes: it copies the selected items into the other pane with `--ignore-existing` (same-name files are skipped, never overwritten) and never deletes or moves anything. Every copy is confirmed in a dialog first and journaled locally. rclone's own `config` is an external interactive configuration command and may modify its own settings.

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
