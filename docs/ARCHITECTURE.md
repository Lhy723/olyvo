# Architecture and boundaries

```mermaid
flowchart LR
    U[GPUI Desktop] --> D[Domain models + state machine]
    U --> A[Rclone adapter]
    C[Read-only CLI] --> D
    C --> A
    A --> R[rclone CLI subprocess]
    R --> S[User-managed cloud providers]
    I[SQLite catalog - future] -.-> U
    J[Local transfer journal] <--> A
```

## Package map

- `crates/domain`: `CloudPath`, `CloudEntry`, `CopyPlan`, transfer state invariants. No I/O.
- `crates/journal`: append-only JSON transfer journal and platform data-directory resolution. No GPUI, no rclone, no network; only local file IO.
- `crates/rclone-adapter`: read-only `rclone listremotes` / `lsjson` wrappers plus copy-only `copy`/`copyto` with `--ignore-existing` (never overwrite/delete/move). No `sh -c`, no RC server, no config dumps.
- `apps/cli`: smoke tests and user-friendly diagnostic commands.
- `apps/desktop`: GPUI Kit 0.9.0 native UI. Async processes on background executor; generation tokens discard stale results.
- `schemas/001_init.sql`: proposed local index and transfer journal, **not applied**.

## Why rclone

Its backend ecosystem is more valuable than reimplementing individual service SDKs. Process CLI integration is easiest to debug in v0.1. Long-running transfer execution later requires a supervised worker, cancellation, progress parsing or a carefully isolated authenticated RC process. Never enable an unauthenticated RC listener.

## Lifecycle: listing

1. User selects a remote account or directory.
2. Domain rejects traversal paths.
3. GPUI shows loading, schedules read-only adapter on background thread.
4. Adapter executes `rclone lsjson --max-depth 1 remote:path` as an argument vector without shell.
5. Adapter validates JSON and returns a typed list.
6. UI discards stale results using an increasing generation counter and re-renders.

## Lifecycle: copy run and journal (implemented)

1. The copy dialog lists exact source/target/items and conflicts; that dialog is the approval step.
2. On 开始复制 the desktop writes `{"event":"started",…}` to `transfers.jsonl` and flushes it **before** any remote write; a journal failure aborts the run with an explanation.
3. Each item is copied with `--ignore-existing`; same-name items — files *and* folded directories — are skipped before the adapter is called.
4. The destination is listed and compared (name, kind, size when known).
5. The terminal state is journaled as `{"event":"finished",…}`.
6. On startup the journal is folded: a started run without a finished event is shown as 已中断 with a dismissible banner, the 传输记录 dialog lists runs, and 重试 reopens the confirmation dialog for the items that were not confirmed copied.

A crashed run may still have copied items; retrying is safe because it never overwrites, and the dialog re-lists the destination before anything runs.

## Future transfer lifecycle (not implemented)

1. `Draft`: user drags item.
2. `AwaitingApproval`: show read-only diff + destination + potential conflict, request confirmation.
3. `Queued`: durable job record committed locally.
4. `Running`: copy with bounded retries; idempotency key and resume policy.
5. `Verifying`: compare bytes and hashes when capabilities permit; otherwise explain degraded verification.
6. `Completed`: both destination and audit trail verified. For a future move, source deletion is a **second** approved operation.

Errors transition to `Failed`; cancellation never implies remote object rollback succeeded. Document partial artifacts.

## Cross-provider capability model (future)

`ProviderCapabilities { supports_server_side_copy, supports_md5, supports_sha256, supports_mod_time, case_sensitive, supports_versioning, supports_trash, supports_resume, pagination }`.

## Query/index architecture (future)

Store only metadata (name, provider, virtual path, size, timestamp, hash if available). SQLite FTS5 filenames, opt-in indexing, bounded scans and deletion-on-disconnect policy. A search result is an index snapshot and may need revalidation before mutation.

## Operational constraints

- Never execute remote commands via shell.
- Keep heavy IO off the render thread.
- All outbound API traffic goes to explicit user-configured providers.
- Data migration schema must be reversible or have backup/rollback plan.
- macOS first; Linux/Windows supported at protocol level, GPUI platform QA pending.
