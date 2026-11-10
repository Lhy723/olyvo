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
    Q[Durable transfer queue - future] -.-> A
```

## Package map

- `crates/domain`: `CloudPath`, `CloudEntry`, `CopyPlan`, transfer state invariants. No I/O.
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
