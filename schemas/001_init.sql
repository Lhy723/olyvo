-- HISTORICAL DESIGN ONLY. Not applied, not read at runtime, do not build on it.
-- Kept for traceability of the 2026-11-08 bootstrap. Known mismatches:
--   * files: no integer id, no FTS/scan state/generation, redundant name column;
--   * state tokens are PascalCase while the journal wire format is snake_case;
--   * transfer_jobs is superseded by ADR-0006 (append-only transfers.jsonl), not SQL.
-- The catalog schema/migrations belong to crates/catalog/migrations/ (see schemas/README.md).
PRAGMA foreign_keys = ON;
CREATE TABLE IF NOT EXISTS remotes (
  id TEXT PRIMARY KEY,
  display_name TEXT NOT NULL,
  rclone_name TEXT NOT NULL UNIQUE,
  capability_json TEXT NOT NULL DEFAULT '{}',
  last_indexed_at TEXT
);
CREATE TABLE IF NOT EXISTS files (
  remote_id TEXT NOT NULL REFERENCES remotes(id) ON DELETE CASCADE,
  relative_path TEXT NOT NULL,
  name TEXT NOT NULL,
  is_dir INTEGER NOT NULL CHECK(is_dir IN (0,1)),
  size_bytes INTEGER,
  modified_at TEXT,
  indexed_at TEXT NOT NULL,
  PRIMARY KEY(remote_id, relative_path)
);
CREATE INDEX IF NOT EXISTS idx_files_name ON files(name);
-- FTS5 virtual table will be created in a separately reviewed migration.
CREATE TABLE IF NOT EXISTS transfer_jobs (
  id TEXT PRIMARY KEY,
  source_remote TEXT NOT NULL,
  source_path TEXT NOT NULL,
  destination_remote TEXT NOT NULL,
  destination_path TEXT NOT NULL,
  state TEXT NOT NULL CHECK(state IN
    ('Draft','AwaitingApproval','Queued','Running','Verifying','Completed','Failed','Cancelled')),
  approved_at TEXT,
  created_at TEXT NOT NULL,
  updated_at TEXT NOT NULL,
  error_code TEXT,
  verification_level TEXT
);
