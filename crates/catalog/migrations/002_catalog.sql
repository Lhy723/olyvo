-- Catalog schema, migration 002.
--
-- Source of truth for the catalog schema. `schemas/001_init.sql` is historical
-- design only and is never applied. `user_version` is the only version source;
-- `application_id` ('OLYV') prevents opening an unrelated SQLite file.
--
-- Only filename metadata is stored: the remote-relative path (the display name
-- is derived from its basename), kind, size and modification time. There is no
-- content, MIME type, hash, thumbnail, query history or account e-mail.

CREATE TABLE meta (
    key   TEXT PRIMARY KEY,
    value TEXT NOT NULL
) WITHOUT ROWID;

INSERT INTO meta (key, value) VALUES ('indexing_enabled', '0');

CREATE TABLE accounts (
    id                   INTEGER PRIMARY KEY,
    rclone_name          TEXT NOT NULL UNIQUE,
    enabled              INTEGER NOT NULL DEFAULT 0 CHECK (enabled IN (0, 1)),
    scan_status          TEXT NOT NULL DEFAULT 'never'
                         CHECK (scan_status IN
                             ('never', 'running', 'complete', 'partial', 'cancelled', 'error')),
    scan_error           TEXT
                         CHECK (scan_error IS NULL OR scan_error IN
                             ('auth', 'quota', 'network', 'not_found', 'invalid_response',
                              'cancelled', 'unknown')),
    generation           INTEGER NOT NULL DEFAULT 0,
    entry_count          INTEGER NOT NULL DEFAULT 0,
    created_at           INTEGER NOT NULL,
    last_scan_started_at INTEGER,
    last_scan_finished_at INTEGER
);

-- Bounded refresh queue. `path` is remote-relative and uses '/' separators;
-- '' is the account root. The account is enabled only when its opt-in flag and
-- the global opt-in are both on. `last_listed_at` is the last listing *attempt*
-- (success or error) and `last_status` records the outcome, so a directory that
-- keeps failing cannot starve the bounded queue.
CREATE TABLE dirs (
    account_id     INTEGER NOT NULL REFERENCES accounts(id) ON DELETE CASCADE,
    path           TEXT NOT NULL,
    last_listed_at INTEGER,
    last_status    TEXT NOT NULL DEFAULT 'never'
                   CHECK (last_status IN ('never', 'ok', 'error')),
    PRIMARY KEY (account_id, path)
);

-- One row per indexed file. Directories are tracked in `dirs`, not here; the
-- MVP indexes file names only. `id` doubles as the `entries_fts.rowid`.
CREATE TABLE entries (
    id          INTEGER PRIMARY KEY,
    account_id  INTEGER NOT NULL REFERENCES accounts(id) ON DELETE CASCADE,
    path        TEXT NOT NULL,
    -- Sparse NFKC+lowercase basename, stored only when normalization changes the
    -- display name. The bounded LIKE fallback must match full-width/compatibility
    -- forms consistently with the FTS grams; unchanged names add NULL (no copy).
    normalized_name TEXT,
    is_dir      INTEGER NOT NULL CHECK (is_dir IN (0, 1)),
    size_bytes  INTEGER,
    modified_at INTEGER,
    indexed_at  INTEGER NOT NULL,
    generation  INTEGER NOT NULL,
    UNIQUE (account_id, path)
);

CREATE INDEX entries_account_generation ON entries (account_id, generation);

-- Contentless FTS5 table. Writes and queries share the application gram
-- function. `contentless_delete=1` requires the default `columnsize`; do not add
-- `detail=column` (it rejects multi-token phrase queries, which CJK bigrams use)
-- and do not set `columnsize=0`. No row content is stored here.
CREATE VIRTUAL TABLE entries_fts USING fts5 (
    grams,
    content = '',
    contentless_delete = 1,
    tokenize = 'unicode61'
);
