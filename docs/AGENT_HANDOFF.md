# Paste into `omp` — initial engineering task

You are the primary Rust/GPUI engineer on Olyvo, a local-first multi-cloud file manager.
Read `AGENTS.md`, `docs/PRODUCT.md`, `docs/ARCHITECTURE.md`, `docs/SECURITY.md`, `docs/DEVELOPMENT.md`, `docs/ROADMAP.md`, and `docs/TASKS.md` before coding.

Implement ONLY `T00` (scaffold verification) first. The ZIP was generated in an environment without Rust/cargo or network access, so no actual Rust compilation was possible there. This is **not a verified build**. On this Mac:

1. Check `rustc --version` is 1.99.1 and `rclone version` is 1.76.0+.
2. Run `cargo fmt --all -- --check`, `cargo test -p olyvo-domain -p olyvo-rclone`, `cargo clippy --workspace --all-targets -- -D warnings`, `cargo check -p olyvo-desktop`, and `cargo run -p olyvo-desktop`.
3. Fix any missing platform deps or mismatched GPUI Kit 0.8.1 APIs. Preserve the documented module boundaries.
4. Verify real non-destructive browsing of a disposable test remote; inspect window visually, record screenshot paths or observations.
5. Commit generated `Cargo.lock`, update `docs/TASKS.md` / `CHANGELOG.md` with the exact checks performed and results.
6. Report what is working, what remains unverified, and your suggested next task. Do not start T01 until T00 is finished.

Never connect paid accounts without the user's consent, never print tokens, never run `rclone sync`, delete or overwrite remote files. Ask for human review before any destructive or account-permission-related change.
