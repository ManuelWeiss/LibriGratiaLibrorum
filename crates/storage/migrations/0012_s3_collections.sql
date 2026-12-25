-- no-transaction
-- 0012: s3-backed collections (ADR-0004 D3).
--
-- CHOICE (documented): this migration MUST run without sqlx's
-- per-migration transaction, so the file starts with the exact flag
-- `-- no-transaction` (sqlx 0.9 `Migrate` no-tx opt-out). The
-- `root_path` column must become nullable (NULL for s3 rows; the
-- brief forbids a display string like `s3://...` in its place) and
-- SQLite has no `ALTER COLUMN ... DROP NOT NULL`, so the table is
-- rebuilt (new table -> copy with explicit column lists -> DROP old
-- -> RENAME). A transactional DROP of the parent table while
-- `foreign_keys` is ON would cascade-delete every child row of
-- `book_files` / `collection_access` / `scanner_state`, and
-- `PRAGMA foreign_keys=OFF` is a no-op inside a transaction. The
-- no-transaction run does PRAGMA foreign_keys=OFF *outside* the
-- BEGIN, rebuilds, and restores ON before COMMIT returns the
-- connection to the pool (so `Db::open`'s fail-closed FK assert on
-- the pooled connection still sees ON).
--
-- Discipline (integrity is a database property, not convention):
--   * `backend` defaults to 'local' for every pre-existing row; the
--     copy below writes 'local' explicitly and preserves every
--     stored value (`root_path` included) byte-for-byte, so a
--     DB migrated through 0011 upgrades with zero behaviour change.
--   * `root_path` keeps its UNIQUE semantics for local rows:
--     SQLite UNIQUE permits multiple NULLs, so s3 rows (NULL
--     root_path) never collide with each other or with local rows.
--   * Cross-column CHECK: local rows carry a non-NULL root_path
--     and NULL s3 outputs; s3 rows carry a NULL root_path and a
--     non-NULL, non-empty s3_bucket/s3_prefix. s3_region /
--     s3_endpoint are nullable for s3 (fall back to `[s3]` config
--     at Slices 2+); they are NULL for local rows. Bucket/prefix
--     *key* validation (no `..`/empty segments, no backslashes,
--     endpoint shape) lives in Rust (`Db::create_s3_collection`);
--     the CHECK pins the shape the app enforces.
--   * Partial unique index on (s3_bucket, s3_prefix) for s3 rows
--     only: duplicate (bucket, prefix) surfaces as the same
--     `StorageError::Conflict` (sqlx unique violation) as the
--     existing name/root_path duplicates, never as an app-level
--     race. Local rows are outside the index.
--
-- Rollback: the rebuild is not reversible by a down migration
-- (sqlx only runs up files here); the pre-0012 schema is 0001's
-- `collections` definition with the five s3 columns dropped and
-- root_path NOT NULL. No data lives in the s3 columns before this
-- migration, so dropping them loses nothing.

PRAGMA foreign_keys=OFF;
BEGIN;

CREATE TABLE collections_new (
  id               INTEGER PRIMARY KEY,
  uuid             TEXT NOT NULL UNIQUE,
  name             TEXT NOT NULL UNIQUE,
  root_path        TEXT UNIQUE,
  mode             TEXT NOT NULL CHECK (mode IN ('readonly', 'managed')),
  follow_symlinks  INTEGER NOT NULL DEFAULT 0,
  scan_interval_secs INTEGER,
  settings_json    TEXT NOT NULL DEFAULT '{}',
  owner_user_id    TEXT,
  created_at       TEXT NOT NULL DEFAULT (datetime('now')),
  backend          TEXT NOT NULL DEFAULT 'local' CHECK (backend IN ('local', 's3')),
  s3_bucket        TEXT,
  s3_prefix        TEXT,
  s3_region        TEXT,
  s3_endpoint      TEXT,
  CHECK (
    (backend = 'local' AND root_path IS NOT NULL
      AND s3_bucket IS NULL AND s3_prefix IS NULL
      AND s3_region IS NULL AND s3_endpoint IS NULL)
    OR
    (backend = 's3' AND root_path IS NULL
      AND s3_bucket IS NOT NULL AND length(trim(s3_bucket)) > 0
      AND s3_prefix IS NOT NULL AND length(s3_prefix) > 0)
  )
) STRICT;

INSERT INTO collections_new
  (id, uuid, name, root_path, mode, follow_symlinks, scan_interval_secs,
   settings_json, owner_user_id, created_at, backend, s3_bucket, s3_prefix,
   s3_region, s3_endpoint)
SELECT id, uuid, name, root_path, mode, follow_symlinks, scan_interval_secs,
       settings_json, owner_user_id, created_at, 'local', NULL, NULL, NULL, NULL
  FROM collections;

DROP TABLE collections;

ALTER TABLE collections_new RENAME TO collections;

CREATE UNIQUE INDEX idx_collections_s3_bucket_prefix
  ON collections (s3_bucket, s3_prefix) WHERE backend = 's3';

COMMIT;

PRAGMA foreign_keys=ON;
