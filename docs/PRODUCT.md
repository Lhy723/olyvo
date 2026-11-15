# Product requirement document (PRD) — Olyvo

## User problem

People store files across Google Drive, OneDrive, S3, NAS/WebDAV and other services. Finding one file requires remembering its location. Moving files across accounts involves downloads/uploads and uncertain progress. Existing UI often exposes transport jargon or unclear transfer state.

## Product promise

**Your clouds, one space.** Ordinary file browsing first; provider-specific complexity hidden until necessary. All changes auditable and reversible where the underlying provider allows.

## Personas

1. Everyday multi-cloud user (2–4 accounts): browse/search and copy small files.
2. Creator/student (large photos/videos/documents): find, preview, organize, migrate with status.
3. Power user with NAS/S3: durable queued transfers and sync rules.

## Jobs to be done

- 'I know the filename, not the cloud account.' → global indexed search (Phase 2).
- 'Move this folder from account A to B.' → drag/drop copy plan, review conflicts, verify result, optional cleanup (Phase 1/2).
- 'Keep this folder backed up without duplicates.' → safe one-way backup policy with preview (later).

## UX principles

- Zero data loss: no silent overwrite or delete.
- Three clicks or fewer for routine cross-cloud copy *after* account setup; validate by usability testing, not assumption.
- Incomplete transfer must never be displayed as 'completed'.
- Default to original file names/structure. Virtual collections do not move originals.
- Permission and billing/API quota costs explained before onboarding when relevant.

## Scope

### Current bootstrap (implemented)
- Native GPUI window.
- Detect existing rclone remotes; two-pane browsing with history, filter, details and sorting.
- Copy-only execution: confirmation dialog, exact items, skip-on-conflict, cancellation, destination verification.
- Durable local journal (`transfers.jsonl`): written before the first remote write; interrupted runs are listed after restart and can be retried only through the confirmation dialog.
- CLI (`doctor`, `remotes`, `ls`, `plan-copy`, `transfers`); domain and journal invariant tests.

### MVP target (not implemented)
- Connect account wizard and provider capability indicators.
- Two-pane browser with drag/drop, sort, selection, pagination and scalable virtual lists.
- **Copy only** with explicit preview, no overwrite by default, progress, cancellation, restart recovery (done), checksums where supported (pending).
- Safe task persistence and diagnostic logs with redaction.

### Post-MVP
- Cross-cloud full-text or filename search (index opt-in).
- Favorites and recents across providers.
- Sync/backup rules (not destructive mirror by default).
- Mount/cloud drive, AI classification, duplicate detection (only after measured need).

## Non-goals until after MVP

- Replacing provider sync clients or offering unlimited cloud storage.
- Uploading data to Olyvo-owned servers.
- Guaranteeing cloud-to-cloud server-side transfer: many providers require local relay.
- Running rclone's privileged RC endpoint on public network interfaces.
- Auto-deleting source after copy without explicit approval and verification.

## Release gate

A non-technical user successfully connects two test accounts, copies a 1 GiB mixed folder, interrupts and resumes, encounters a deliberate filename conflict, and can explain what actually happened. No silent data loss in fault injection tests.
