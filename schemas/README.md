# Schema artifacts

Design notes only. **Nothing in this directory is applied by the application or read at runtime.**

## `001_init.sql` — historical design

Written during the 2026-11-08 bootstrap and never applied. It is kept for traceability and must not be used as an implementation base:

- `files` has no integer id, no FTS table, no scan state or generation, and stores `name` redundantly.
- State tokens are PascalCase (`Draft`, `Running`, …), while the actual journal wire format uses snake_case.
- `transfer_jobs` was superseded by ADR-0006: the durable transfer journal is the append-only `transfers.jsonl`, not a SQL table.
- It has no `application_id`, `user_version`, account opt-in, stale/scan metadata or privacy model.

## `002_*` and migrations — catalog ownership

If a `002_catalog.sql` design file is added, it is a **design artifact**, not the source of truth. The executable schema and every upgrade live in:

```
crates/catalog/migrations/
```

Rules for the catalog schema (ADR-0010):

- `PRAGMA application_id` identifies an Olyvo catalog file; `PRAGMA user_version` is the only migration version source.
- Migrations run in order inside a transaction; before an upgrade, `VACUUM INTO 'catalog.sqlite3.bak'` (mode `0600`). A version newer than the binary is refused, not downgraded.
- The catalog is rebuildable: a failed migration may offer “reset index” (delete and recreate) because no cloud data is affected.
- Only filename metadata is stored: remote-relative path, kind, size, modified, indexed time, generation. No contents, hashes, MIME, thumbnails, OCR or query history.
- FTS5 uses `content=''`, `contentless_delete=1` and application-generated bigram grams; `detail=column` is incompatible with the multi-token CJK phrase queries, and `contentless_delete` is incompatible with `columnsize=0`.
- Data directory `0700`; pre-create the database with `0600` before SQLite opens it so `-wal`/`-shm` inherit the mode. The journal’s current default-umask behavior is a known defect (task F4), not a pattern to copy.
- “Clear index” deletes the database, WAL and SHM; a `DELETE` + checkpoint leaves recoverable pages.

The transfer journal is not SQL; see ADR-0006 and `crates/journal`.
