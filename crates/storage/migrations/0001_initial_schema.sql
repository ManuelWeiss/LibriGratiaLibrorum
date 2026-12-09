-- 0001: initial schema. Full FKs + uniqueness everywhere; integrity is a
-- database property, not application convention.
--
-- Conventions: internal INTEGER PRIMARY KEY rowids; public TEXT uuids (v7);
-- timestamps TEXT ISO-8601 UTC via datetime('now') (lexically comparable);
-- JSON columns carry {"v": N, ...} envelopes validated in Rust.

CREATE TABLE collections (
  id               INTEGER PRIMARY KEY,
  uuid             TEXT NOT NULL UNIQUE,
  name             TEXT NOT NULL UNIQUE,
  root_path        TEXT NOT NULL UNIQUE,
  mode             TEXT NOT NULL CHECK (mode IN ('readonly', 'managed')),
  follow_symlinks  INTEGER NOT NULL DEFAULT 0,
  scan_interval_secs INTEGER,
  settings_json    TEXT NOT NULL DEFAULT '{}',
  owner_user_id    TEXT,
  created_at       TEXT NOT NULL DEFAULT (datetime('now'))
) STRICT;

CREATE TABLE authors (
  id   INTEGER PRIMARY KEY,
  name TEXT NOT NULL,
  sort TEXT NOT NULL,
  UNIQUE (name)
) STRICT;

CREATE TABLE series (
  id   INTEGER PRIMARY KEY,
  name TEXT NOT NULL,
  sort TEXT NOT NULL,
  UNIQUE (name)
) STRICT;

CREATE TABLE publishers (
  id   INTEGER PRIMARY KEY,
  name TEXT NOT NULL UNIQUE
) STRICT;

CREATE TABLE tags (
  id   INTEGER PRIMARY KEY,
  name TEXT NOT NULL UNIQUE
) STRICT;

CREATE TABLE books (
  id                  INTEGER PRIMARY KEY,
  uuid                TEXT NOT NULL UNIQUE,
  title               TEXT NOT NULL,
  title_sort          TEXT NOT NULL,
  series_id           INTEGER REFERENCES series (id),
  series_index        REAL,
  publisher_id        INTEGER REFERENCES publishers (id),
  pubdate             TEXT,
  language            TEXT,
  description         TEXT,
  source_rating       INTEGER,
  hidden              INTEGER NOT NULL DEFAULT 0,
  metadata_locked_json TEXT NOT NULL DEFAULT '{}',
  added_at            TEXT NOT NULL DEFAULT (datetime('now')),
  updated_at          TEXT NOT NULL DEFAULT (datetime('now'))
) STRICT;

CREATE TABLE book_files (
  id            INTEGER PRIMARY KEY,
  uuid          TEXT NOT NULL UNIQUE,
  book_id       INTEGER NOT NULL REFERENCES books (id) ON DELETE CASCADE,
  collection_id INTEGER NOT NULL REFERENCES collections (id) ON DELETE CASCADE,
  rel_path_raw  TEXT NOT NULL,
  rel_path_norm TEXT NOT NULL,
  format        TEXT NOT NULL CHECK (format IN ('epub', 'mobi', 'azw3')),
  size          INTEGER NOT NULL,
  mtime_ns      INTEGER NOT NULL,
  fingerprint   TEXT NOT NULL,
  content_hash  TEXT,
  status        TEXT NOT NULL DEFAULT 'present' CHECK (status IN ('present', 'missing')),
  last_seen_at  TEXT NOT NULL DEFAULT (datetime('now')),
  missing_since TEXT,
  UNIQUE (collection_id, rel_path_raw),
  UNIQUE (collection_id, rel_path_norm)
) STRICT;

CREATE INDEX idx_book_files_book ON book_files (book_id);
CREATE INDEX idx_book_files_collection_status ON book_files (collection_id, status);
CREATE INDEX idx_book_files_hash ON book_files (content_hash);
CREATE INDEX idx_book_files_fingerprint ON book_files (fingerprint);

CREATE TABLE book_authors (
  book_id   INTEGER NOT NULL REFERENCES books (id) ON DELETE CASCADE,
  author_id INTEGER NOT NULL REFERENCES authors (id),
  position  INTEGER NOT NULL DEFAULT 0,
  PRIMARY KEY (book_id, author_id)
) STRICT;

CREATE TABLE book_tags (
  book_id INTEGER NOT NULL REFERENCES books (id) ON DELETE CASCADE,
  tag_id  INTEGER NOT NULL REFERENCES tags (id),
  PRIMARY KEY (book_id, tag_id)
) STRICT;

CREATE TABLE identifiers (
  book_id INTEGER NOT NULL REFERENCES books (id) ON DELETE CASCADE,
  scheme  TEXT NOT NULL,
  value   TEXT NOT NULL,
  PRIMARY KEY (book_id, scheme, value)
) STRICT;

CREATE TABLE book_assets (
  book_id       INTEGER NOT NULL REFERENCES books (id) ON DELETE CASCADE,
  kind          TEXT NOT NULL,
  variant       TEXT NOT NULL,
  path          TEXT NOT NULL,
  source_file_id INTEGER REFERENCES book_files (id) ON DELETE SET NULL,
  PRIMARY KEY (book_id, kind, variant)
) STRICT;

CREATE TABLE field_definitions (
  id          INTEGER PRIMARY KEY,
  key         TEXT NOT NULL UNIQUE,
  label       TEXT NOT NULL,
  type        TEXT NOT NULL,
  multi       INTEGER NOT NULL DEFAULT 0,
  owner       TEXT NOT NULL,
  config_json TEXT NOT NULL DEFAULT '{}'
) STRICT;

CREATE TABLE field_values (
  book_id    INTEGER NOT NULL REFERENCES books (id) ON DELETE CASCADE,
  field_id   INTEGER NOT NULL REFERENCES field_definitions (id),
  value_json TEXT NOT NULL,
  PRIMARY KEY (book_id, field_id, value_json)
) STRICT;

CREATE TABLE users (
  id            INTEGER PRIMARY KEY,
  uuid          TEXT NOT NULL UNIQUE,
  username      TEXT NOT NULL UNIQUE,
  display_name  TEXT,
  password_hash TEXT,
  role          TEXT NOT NULL CHECK (role IN ('admin', 'user')),
  disabled      INTEGER NOT NULL DEFAULT 0,
  created_at    TEXT NOT NULL DEFAULT (datetime('now'))
) STRICT;

CREATE TABLE sessions (
  id         TEXT PRIMARY KEY,
  user_id    INTEGER NOT NULL REFERENCES users (id) ON DELETE CASCADE,
  expires_at TEXT NOT NULL,
  user_agent TEXT
) STRICT;

CREATE TABLE api_tokens (
  id           INTEGER PRIMARY KEY,
  user_id      INTEGER NOT NULL REFERENCES users (id) ON DELETE CASCADE,
  name         TEXT NOT NULL,
  token_hash   TEXT NOT NULL,
  scopes       TEXT NOT NULL DEFAULT '[]',
  last_used_at TEXT,
  expires_at   TEXT
) STRICT;

CREATE TABLE collection_access (
  collection_id INTEGER NOT NULL REFERENCES collections (id) ON DELETE CASCADE,
  user_id       INTEGER NOT NULL REFERENCES users (id) ON DELETE CASCADE,
  level         TEXT NOT NULL CHECK (level IN ('read', 'write')),
  granted_by    TEXT,
  granted_at    TEXT NOT NULL DEFAULT (datetime('now')),
  PRIMARY KEY (collection_id, user_id)
) STRICT;

CREATE TABLE user_book_state (
  user_id      INTEGER NOT NULL REFERENCES users (id) ON DELETE CASCADE,
  book_id      INTEGER NOT NULL REFERENCES books (id) ON DELETE CASCADE,
  status       TEXT,
  rating       INTEGER,
  progress_json TEXT,
  updated_at   TEXT NOT NULL DEFAULT (datetime('now')),
  PRIMARY KEY (user_id, book_id)
) STRICT;

CREATE TABLE shelves (
  id      INTEGER PRIMARY KEY,
  user_id INTEGER NOT NULL REFERENCES users (id) ON DELETE CASCADE,
  name    TEXT NOT NULL,
  shared  INTEGER NOT NULL DEFAULT 0
) STRICT;

CREATE TABLE shelf_books (
  shelf_id INTEGER NOT NULL REFERENCES shelves (id) ON DELETE CASCADE,
  book_id  INTEGER NOT NULL REFERENCES books (id) ON DELETE CASCADE,
  position INTEGER NOT NULL DEFAULT 0,
  PRIMARY KEY (shelf_id, book_id)
) STRICT;

CREATE TABLE jobs (
  id              INTEGER PRIMARY KEY,
  kind            TEXT NOT NULL,
  idempotency_key TEXT NOT NULL UNIQUE,
  payload_json    TEXT NOT NULL DEFAULT '{}',
  state           TEXT NOT NULL DEFAULT 'queued',
  priority        INTEGER NOT NULL DEFAULT 0,
  attempts        INTEGER NOT NULL DEFAULT 0,
  max_attempts    INTEGER NOT NULL DEFAULT 5,
  error           TEXT,
  run_after       TEXT NOT NULL DEFAULT (datetime('now')),
  lease_until     TEXT,
  created_at      TEXT NOT NULL DEFAULT (datetime('now')),
  started_at      TEXT,
  finished_at     TEXT
) STRICT;

CREATE TABLE scanner_state (
  collection_id INTEGER PRIMARY KEY REFERENCES collections (id) ON DELETE CASCADE,
  generation    INTEGER NOT NULL DEFAULT 0,
  locked_until  TEXT,
  last_outcome  TEXT,
  updated_at    TEXT NOT NULL DEFAULT (datetime('now'))
) STRICT;
