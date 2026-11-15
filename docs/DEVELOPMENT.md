# Local development

Status: reset 2026-11-15 (direction B). The crate names marked **planned** do not exist yet; do not add them to a branch before their task starts. This guide describes the target toolchain and the rules that apply to every task.

## Versions

| Component | Choice | Why |
| --- | --- | --- |
| Rust | `1.99.1` / 2024 edition | Pinned by `rust-toolchain.toml`; MSRV is the workspace `rust-version`. |
| GPUI Kit | `=0.9.0` | Pinned for reproducibility. 0.9.1 (2026-11-09) exists and carries a dependency security upgrade; it is a separate, human-approved task (G-KIT). Do not change the pin silently. |
| rclone | `>=1.76.0` | Tested target; release builds bundle a signed copy. Dev may use `PATH` with a warning. |
| SQLite | 3.54.1 (via `rusqlite` `bundled`) | Planned catalog dependency; must be ≥3.51.3 for the WAL-reset race fix. |
| async UI | GPUI background executor | No extra Tokio runtime for the shell. |
| transport | `std::process::Command`, argv only | No shell, no RC; copy-only writes use `--ignore-existing`. |
| credentials | macOS data-protection Keychain (planned) | Refresh tokens only; no plaintext fallback. |

Do not install a second, independently versioned GPUI crate; GPUI Kit already pins its compatible version. Ignore examples targeting older `gpui-component` APIs.

## Crates and boundaries

```
apps/desktop        GPUI Kit shell + SessionStore (views hold no tokens)
apps/cli            read-only diagnostics
crates/domain       pure models, no I/O
crates/journal      durable local journal, no UI/rclone
crates/rclone-adapter  argv-safe subprocess adapter
crates/transfer     planned: UI-free transfer engine
crates/catalog      planned: SQLite FTS5 + bigram, no network/rclone
crates/oauth        planned: PKCE/loopback/refresh/revoke
crates/credentials  planned: Keychain store (SecretString lives in domain)
```

Rules: `domain` cannot depend on GPUI/rclone/SQLite/network; `journal` cannot depend on GPUI/rclone/network; `rclone-adapter` cannot import GPUI or the Keychain implementation; `catalog` cannot depend on rclone/GPUI/network; `oauth` cannot depend on GPUI/rclone; `credentials` cannot fall back to plaintext; view modules in `apps/desktop` cannot call rclone/journal directly (composition lives in `src/services`). `scripts/check_scaffold.py` enforces part of this today and must be extended when the new crates land.

## macOS setup

```bash
xcode-select --install
brew install rclone
rustup toolchain install 1.99.1 --component rustfmt clippy
rclone version          # must be >= 1.76.0
cargo run -p olyvo-desktop
```

For the OAuth/Keychain spike (O1) you also need an Apple Developer account and a signed app bundle with the Keychain entitlement; the exact Developer ID vs App Store choice is a pending human approval. `codesign`, `notarytool`, `stapler` and `hdiutil` are available with the Command Line Tools on the tested machine, but a provisioning profile/entitlement flow may require full Xcode. Determine this in O1; do not assume.

## Windows

Install the Rust MSVC toolchain and Visual Studio C++ Build Tools, rclone 1.76+, and run `cargo run -p olyvo-desktop`. Real Windows GUI QA is **not** in v1 (ADR-0011); do not claim support. OAuth is disabled on Windows until a DPAPI-backed credential store is approved.

## Linux

Follow the GPUI Kit platform prerequisites at https://gpui-kit.com/docs/getting-started. Packages differ by distribution; for Ubuntu/Debian the ecosystem typically needs fontconfig, freetype, X11/Wayland and Vulkan/graphics development libraries. Do not guess a universal `apt install` list. Linux is not a v1 release target; OAuth is disabled.

## First run

```bash
rclone version
rclone config                 # only if importing existing remotes; OAuth onboarding is planned
cargo test --workspace
cargo run -p olyvo-cli -- doctor
cargo run -p olyvo-cli -- remotes
cargo run -p olyvo-cli -- ls 'mydrive:'
cargo run -p olyvo-cli -- transfers
cargo run -p olyvo-desktop
```

Only the desktop copy action writes: it copies selected items with `--ignore-existing` (same-name items are skipped, never overwritten) and never deletes or moves. Every copy is confirmed first, its `started` record is flushed to `transfers.jsonl` before the first remote write, and the terminal state is journaled afterwards. `rclone config` is an external interactive command and may modify rclone's own settings; Olyvo never invokes it.

## Quality commands

```bash
python3 scripts/check_scaffold.py
cargo fmt --all -- --check
cargo test --workspace
cargo clippy --workspace --all-targets -- -D warnings
cargo check -p olyvo-desktop
```

After a planned crate lands, add it to `cargo test --workspace` (automatic for workspace members) and to the scaffold check. Catalog benchmarks are `cargo bench -p olyvo-catalog` (planned; 10k smoke in CI, 100k/1M locally or nightly). Security sentinel tests run in the normal workspace test target; real Keychain tests are gated by an environment variable (for example `OLYVO_KEYCHAIN_TESTS=1`) and skipped in CI.

## CI requirements

The current CI is insufficient. Target CI:

- `check_scaffold.py`, `cargo fmt --all -- --check`.
- `cargo test --workspace` — **must include domain, journal, rclone, transfer, catalog, oauth, credentials, desktop and CLI**.
- `cargo clippy --workspace --all-targets -- -D warnings`.
- macOS job: build/test, not only `cargo check`; the journal-before-write and conflict-skip tests must run.
- No real accounts, no network OAuth, no user data; Keychain integration is gated and skipped.
- A package job (Phase 5) builds the signed/notarized artifact; credentials stay in CI secrets and never in logs.

Merging while a test that covers the change is red is not allowed. If a test cannot run (missing platform permission, no account), say which and why; do not mark it passed.

## Security development rules

1. Never print tokens, request/response bodies, `Authorization` headers, environment dumps or rclone stderr. Use `SecretString` (`Debug` → `<redacted>`), never `{:?}` a credential.
2. The UI holds account IDs, never tokens. Do not put a token in a view model, `SharedString`, journal, settings, catalog row or test snapshot.
3. Managed rclone calls use `env_clear()` + a whitelist, `--config=`, an absolute executable in release, and only a short-lived access token as the bearer credential. Google’s public desktop `client_secret` may be present because rclone requires it; no refresh token, no Microsoft/Dropbox client secret, and no bearer token in argv.
4. Never write `rclone.conf`, call `rclone config create/update`, `rclone authorize`, or enable RC. RC is equivalent to shell access.
5. Catalog: opt-in only, metadata only, no content/hash/thumbnail, no network dependency, `0700`/`0600`, clear deletes DB/WAL/SHM, logs contain no query/filename/path.
6. Data directory: use the shared `ensure_data_dir()` (`0700`/`0600`); do not copy the old default-umask pattern.
7. New dependencies need approval (see `docs/DECISIONS.md`; the minimal set was approved 2026-11-15, additional packages are not). A crate being present transitively in `Cargo.lock` is not approval.
8. Add a sentinel-token test for every surface that could render or persist account data.

## Testing notes

- `cargo test --workspace` needs no accounts and no network; it covers domain invariants, the journal (format/folding/corruption), the adapter (argv/exit codes/cancellation), and desktop logic (journal-before-write via a shell shim, retry previews, labels).
- The copy-ordering test uses a temporary shell shim in place of rclone (`RcloneClient::with_executable`), so it works on any machine with `/bin/sh`.
- Known pitfall: files that glob-import the Kit (`use gpui_kit::*;`) must not host a `mod tests` with `use super::*;` — GPUI's re-exported `test` macro shadows `#[test]` and the compiler reports a recursion-limit error. Put such tests in their own module file with explicit imports (see `apps/desktop/src/transfers_tests.rs`).
- Enabling `gpui-kit/test-support` for headless UI tests currently fails dependency resolution: `gpui-fast v0.1.13` requires `taffy =0.15.0` while the pinned `gpui-pre 0.3.11` resolves `taffy 0.15.1`. Re-check after a Kit/GPUI release; do not downgrade taffy for the app just to run tests. Until then, UI acceptance needs on-screen observation.
- GUI verification needs a human or a machine with screen-recording permission. Without it, report the window as present via the CoreGraphics window list and **do not** claim the content was observed.
- Catalog tests: golden-set recall must equal `LIKE`; there is no tolerance for “close enough” on the 2-character Chinese queries. Benchmarks record the machine, SQLite version and dataset seed.
- Fault injection is part of acceptance for transfer work: kill during copy, network drop, quota, revoked token, corrupted journal line, unwritable journal, half-copied folder.

## Local data

Resolved by `olyvo_journal::default_data_dir()`:

| Path | Contents | Permissions |
| --- | --- | --- |
| `transfers.jsonl` | Append-only copy journal: run ids, paths, item names/kinds/statuses, timestamps. No contents or credentials. | target `0600` (current default `0644`, task F4) |
| `settings.txt` | Theme mode only. | target `0600` |
| `catalog.sqlite3` (+`-wal`, `-shm`) | Planned opt-in filename index. | `0600`, directory `0700` |
| `logs/` | Planned redacted diagnostics; no names/paths/queries/tokens. | `0600` |

Delete the directory to reset settings/history/index; nothing on any remote changes. Uninstalling does not remove Keychain items; use “disconnect” before uninstalling.

## Troubleshooting

- `rclone executable not found`: install it and verify `rclone version`; release builds use a bundled absolute path.
- No configured remotes: import via `rclone config`, or use the planned OAuth onboarding.
- GPUI compilation error: check Rust, native libraries, the pinned Kit, and compare the official example.
- A remote name with spaces/`+`/`@` fails the whole list: known P0-2, do not work around it by renaming the user's remote; fix the parser.
- Keychain error in a `cargo run` binary: data-protection Keychain needs a signed app bundle; use the in-memory fake for tests, never a token file.
- GUI shows an error after account selection: run the equivalent `rclone lsjson --max-depth 1 remote:` with a **test** account; never share unredacted output or logs.

## Signing and packaging (planned, R3)

- `.app` bundle with `Info.plist`, icons and the Keychain entitlement.
- Developer ID signing + notarization + staple (or the approved App Store path); `codesign --verify --deep --strict`.
- Bundle a signed rclone ≥1.76.0; verify the version at startup; do not rely on `PATH` in release.
- Reproducible script in CI; no credentials in the artifact; license inventory/SBOM; upgrade/rollback test.
- Human approval is required before distribution (see `docs/DECISIONS.md`).
