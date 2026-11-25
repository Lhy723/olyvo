# What we keep in the test suite

A green suite is only worth what its assertions protect. This file exists so the
next contributor — human or agent — writes tests that earn their place and
deletes the ones that do not.

## Keep

1. **Safety and security invariants.** No overwrite, no delete, no credential or
   path leak, `0600`/`0700` permissions, "indexing off writes nothing". These are
   the product's promises; a test is the only thing that keeps a refactor from
   quietly breaking them.
2. **Regressions of bugs that actually shipped.** `SIGABRT` on cancel, ⌘K losing
   focus after Esc, OneDrive's partial subtree being reported as a network
   error, per-file copy spawning 61 children. Each of those cost real time once.
3. **Boundary contracts.** Journal wire format, SQLite schema and read-only
   opening, the exact `rclone` argv we send, CLI exit codes, `--files-from` as
   the approval boundary.
4. **Rules with branching**, where the interesting part is *which* branch: label
   precedence (alias → folder → remote), a folder root never reading as one
   pending file, a probe that failed being distinct from a probe that found no
   usable hash.

## Do not write (and delete on sight)

1. **Duplicates.** The same body in two modules, or a test that re-checks what an
   integration test already covers with a real journal.
2. **Cosmetic string assertions.** `assert_eq!(label, "已复制 1 · 跳过 0")`,
   `"11.8 MB / 47.9 MB · 4.2 MB/s · 剩余约 9s"`. They fail on any wording change
   and protect no behaviour. Assert the *rule* instead: the rate is `计算中` when
   zero, the fraction is capped below 1.0, a folder root is never counted as one
   pending file.
3. **Trivial getter/setter round-trips** with no branch behind them.
4. **Tests that only exercise the test double** (`FakeBackend` proving
   `add_file` stores a file).
5. **Tests that pin an implementation detail the user cannot observe**, e.g. an
   internal enum's `Debug` spelling when no security property depends on it.

## House rules

- A test that needs `sleep` to pass is measuring the machine, not the code. Bound
  a stall (a child that should die) and keep the bound far below the shim's own
  runtime; put strict latency budgets in the adapter test that owns them.
- **Never leave an uncompilable tree.** Run the five gates after each step:
  ```bash
  python3 scripts/check_scaffold.py
  cargo fmt --all -- --check
  cargo clippy --workspace --all-targets -- -D warnings
  cargo test --workspace
  cargo test -p olyvo-desktop --features keychain-oauth
  ```
- `cargo test --workspace` can flake once on a cold run (the `catalog-rclone`
  shim timing tests). Run it twice before calling something a regression.

## Pruned on 2026-11-25

| Removed | Why |
| --- | --- |
| `apps/desktop/src/transfers_tests.rs` (5 tests) | Byte-duplicate of the inline module in `views/transfers.rs`; both ran on every gate |
| `views::format::the_progress_line_composes_bytes_speed_and_eta` | Asserted one exact formatted string; the zero-rate and fraction rules remain |
| `views::transfers::counts_label_omits_defaults_and_reports_pending` | Three exact strings; the folder-root rule test remains |
