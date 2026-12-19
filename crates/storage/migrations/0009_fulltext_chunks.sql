-- 0009: full-text chunks (Phase A FTS5 search over EPUB body text).
--
-- Chunks key off the FILE (book_files.id), never the book: LGL books are
-- work-level with multiple editions in book_files, so a book_id key would
-- corrupt when a second edition appears. FTS5 is an external-content index
-- over `chunks` maintained by triggers; the relational table stays the
-- source of truth.
--
-- Tokenizer: `porter unicode61 remove_diacritics 2`. This differs from
-- books_fts (`unicode61 remove_diacritics 2`, no porter) deliberately:
-- body-text search benefits from porter stemming (run/runs match), while
-- the metadata index stays exact. remove_diacritics 2 matches books_fts so
-- accented body text folds the same way.

CREATE TABLE chunks (
  id            INTEGER PRIMARY KEY,
  file_id       INTEGER NOT NULL REFERENCES book_files (id) ON DELETE CASCADE,
  chapter_title TEXT,
  location      TEXT,
  chunk_index   INTEGER NOT NULL,
  content       TEXT NOT NULL
) STRICT;

CREATE INDEX idx_chunks_file ON chunks (file_id, chunk_index);

CREATE VIRTUAL TABLE chunks_fts USING fts5(
  content,
  content = 'chunks',
  content_rowid = 'id',
  tokenize = 'porter unicode61 remove_diacritics 2'
);

CREATE TRIGGER chunks_ai AFTER INSERT ON chunks BEGIN
  INSERT INTO chunks_fts (rowid, content) VALUES (new.id, new.content);
END;

CREATE TRIGGER chunks_ad AFTER DELETE ON chunks BEGIN
  INSERT INTO chunks_fts (chunks_fts, rowid, content) VALUES ('delete', old.id, old.content);
END;

CREATE TRIGGER chunks_au AFTER UPDATE ON chunks BEGIN
  INSERT INTO chunks_fts (chunks_fts, rowid, content) VALUES ('delete', old.id, old.content);
  INSERT INTO chunks_fts (rowid, content) VALUES (new.id, new.content);
END;

-- Idempotency / resumability for the indexing pipeline: a file whose stored
-- fingerprint matches `book_files.fingerprint` is skipped. The fingerprint
-- is the file's existing scanner/storage value (size + head/tail blake3),
-- never a second hash.
CREATE TABLE chunk_index_state (
  file_id    INTEGER PRIMARY KEY REFERENCES book_files (id) ON DELETE CASCADE,
  fingerprint TEXT NOT NULL,
  chunk_count INTEGER,
  indexed_at  TEXT NOT NULL DEFAULT (datetime('now'))
) STRICT;
