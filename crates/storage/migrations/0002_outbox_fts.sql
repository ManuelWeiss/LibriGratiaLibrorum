-- 0002: outbox, FTS5 search index, token/session prefixes, job claims.
--
-- The outbox makes domain writes and event publication atomic; the dispatcher
-- delivers and acks. FTS5 is an external-content index maintained by triggers;
-- relational tables stay the source of truth (`reindex_fts` rebuilds it).

CREATE TABLE outbox (
  id            INTEGER PRIMARY KEY,
  topic         TEXT NOT NULL,
  payload_json  TEXT NOT NULL DEFAULT '{}',
  claim         TEXT,
  claimed_until TEXT,
  attempts      INTEGER NOT NULL DEFAULT 0,
  delivered_at  TEXT,
  created_at    TEXT NOT NULL DEFAULT (datetime('now'))
) STRICT;

CREATE INDEX idx_outbox_pending
  ON outbox (delivered_at, claimed_until, created_at);

ALTER TABLE jobs ADD COLUMN worker_claim TEXT;

CREATE INDEX idx_jobs_state ON jobs (state, run_after, priority);

ALTER TABLE api_tokens ADD COLUMN prefix TEXT;
CREATE UNIQUE INDEX idx_tokens_prefix ON api_tokens (prefix);

ALTER TABLE sessions ADD COLUMN prefix TEXT;

-- Search index. A plain (content-holding) FTS5 table maintained by triggers;
-- relational tables stay the source of truth (`reindex_fts` rebuilds it).
-- (External-content mode would require the content table to carry the
-- indexed columns, which the normalized schema deliberately does not.)
CREATE VIRTUAL TABLE books_fts USING fts5(
  title, authors, series, tags, description,
  tokenize = 'unicode61 remove_diacritics 2'
);

-- Triggers keep the index in sync transactionally. Aggregates are inlined
-- because FTS5 external-content tables cannot call application functions.

CREATE TRIGGER books_ai AFTER INSERT ON books BEGIN
  INSERT INTO books_fts (rowid, title, authors, series, tags, description)
  SELECT new.id,
         new.title,
         COALESCE((SELECT group_concat(a.name, ' ') FROM book_authors ba JOIN authors a ON a.id = ba.author_id WHERE ba.book_id = new.id), ''),
         COALESCE((SELECT s.name FROM series s WHERE s.id = new.series_id), ''),
         COALESCE((SELECT group_concat(t.name, ' ') FROM book_tags bt JOIN tags t ON t.id = bt.tag_id WHERE bt.book_id = new.id), ''),
         COALESCE(new.description, '');
END;

CREATE TRIGGER books_ad AFTER DELETE ON books BEGIN
  DELETE FROM books_fts WHERE rowid = old.id;
END;

CREATE TRIGGER books_au AFTER UPDATE ON books BEGIN
  DELETE FROM books_fts WHERE rowid = old.id;
  INSERT INTO books_fts (rowid, title, authors, series, tags, description)
  SELECT new.id,
         new.title,
         COALESCE((SELECT group_concat(a.name, ' ') FROM book_authors ba JOIN authors a ON a.id = ba.author_id WHERE ba.book_id = new.id), ''),
         COALESCE((SELECT s.name FROM series s WHERE s.id = new.series_id), ''),
         COALESCE((SELECT group_concat(t.name, ' ') FROM book_tags bt JOIN tags t ON t.id = bt.tag_id WHERE bt.book_id = new.id), ''),
         COALESCE(new.description, '');
END;

CREATE TRIGGER book_authors_ai AFTER INSERT ON book_authors BEGIN
  DELETE FROM books_fts WHERE rowid = new.book_id;
  INSERT INTO books_fts (rowid, title, authors, series, tags, description)
  SELECT b.id,
         b.title,
         COALESCE((SELECT group_concat(a.name, ' ') FROM book_authors ba JOIN authors a ON a.id = ba.author_id WHERE ba.book_id = b.id), ''),
         COALESCE((SELECT s.name FROM series s WHERE s.id = b.series_id), ''),
         COALESCE((SELECT group_concat(t.name, ' ') FROM book_tags bt JOIN tags t ON t.id = bt.tag_id WHERE bt.book_id = b.id), ''),
         COALESCE(b.description, '')
  FROM books b WHERE b.id = new.book_id;
END;

CREATE TRIGGER book_authors_ad AFTER DELETE ON book_authors BEGIN
  DELETE FROM books_fts WHERE rowid = old.book_id;
  INSERT INTO books_fts (rowid, title, authors, series, tags, description)
  SELECT b.id,
         b.title,
         COALESCE((SELECT group_concat(a.name, ' ') FROM book_authors ba JOIN authors a ON a.id = ba.author_id WHERE ba.book_id = b.id), ''),
         COALESCE((SELECT s.name FROM series s WHERE s.id = b.series_id), ''),
         COALESCE((SELECT group_concat(t.name, ' ') FROM book_tags bt JOIN tags t ON t.id = bt.tag_id WHERE bt.book_id = b.id), ''),
         COALESCE(b.description, '')
  FROM books b WHERE b.id = old.book_id;
END;

CREATE TRIGGER book_tags_ai AFTER INSERT ON book_tags BEGIN
  DELETE FROM books_fts WHERE rowid = new.book_id;
  INSERT INTO books_fts (rowid, title, authors, series, tags, description)
  SELECT b.id,
         b.title,
         COALESCE((SELECT group_concat(a.name, ' ') FROM book_authors ba JOIN authors a ON a.id = ba.author_id WHERE ba.book_id = b.id), ''),
         COALESCE((SELECT s.name FROM series s WHERE s.id = b.series_id), ''),
         COALESCE((SELECT group_concat(t.name, ' ') FROM book_tags bt JOIN tags t ON t.id = bt.tag_id WHERE bt.book_id = b.id), ''),
         COALESCE(b.description, '')
  FROM books b WHERE b.id = new.book_id;
END;

CREATE TRIGGER book_tags_ad AFTER DELETE ON book_tags BEGIN
  DELETE FROM books_fts WHERE rowid = old.book_id;
  INSERT INTO books_fts (rowid, title, authors, series, tags, description)
  SELECT b.id,
         b.title,
         COALESCE((SELECT group_concat(a.name, ' ') FROM book_authors ba JOIN authors a ON a.id = ba.author_id WHERE ba.book_id = b.id), ''),
         COALESCE((SELECT s.name FROM series s WHERE s.id = b.series_id), ''),
         COALESCE((SELECT group_concat(t.name, ' ') FROM book_tags bt JOIN tags t ON t.id = bt.tag_id WHERE bt.book_id = b.id), ''),
         COALESCE(b.description, '')
  FROM books b WHERE b.id = old.book_id;
END;

-- Vocabulary renames rebuild every affected book row.
CREATE TRIGGER authors_u AFTER UPDATE OF name ON authors BEGIN
  DELETE FROM books_fts WHERE rowid IN (SELECT book_id FROM book_authors WHERE author_id = new.id);
  INSERT INTO books_fts (rowid, title, authors, series, tags, description)
  SELECT b.id,
         b.title,
         COALESCE((SELECT group_concat(a.name, ' ') FROM book_authors ba JOIN authors a ON a.id = ba.author_id WHERE ba.book_id = b.id), ''),
         COALESCE((SELECT s.name FROM series s WHERE s.id = b.series_id), ''),
         COALESCE((SELECT group_concat(t.name, ' ') FROM book_tags bt JOIN tags t ON t.id = bt.tag_id WHERE bt.book_id = b.id), ''),
         COALESCE(b.description, '')
  FROM books b WHERE b.id IN (SELECT book_id FROM book_authors WHERE author_id = new.id);
END;

CREATE TRIGGER tags_u AFTER UPDATE OF name ON tags BEGIN
  DELETE FROM books_fts WHERE rowid IN (SELECT book_id FROM book_tags WHERE tag_id = new.id);
  INSERT INTO books_fts (rowid, title, authors, series, tags, description)
  SELECT b.id,
         b.title,
         COALESCE((SELECT group_concat(a.name, ' ') FROM book_authors ba JOIN authors a ON a.id = ba.author_id WHERE ba.book_id = b.id), ''),
         COALESCE((SELECT s.name FROM series s WHERE s.id = b.series_id), ''),
         COALESCE((SELECT group_concat(t.name, ' ') FROM book_tags bt JOIN tags t ON t.id = bt.tag_id WHERE bt.book_id = b.id), ''),
         COALESCE(b.description, '')
  FROM books b WHERE b.id IN (SELECT book_id FROM book_tags WHERE tag_id = new.id);
END;

CREATE TRIGGER series_u AFTER UPDATE OF name ON series BEGIN
  DELETE FROM books_fts WHERE rowid IN (SELECT id FROM books WHERE series_id = new.id);
  INSERT INTO books_fts (rowid, title, authors, series, tags, description)
  SELECT b.id,
         b.title,
         COALESCE((SELECT group_concat(a.name, ' ') FROM book_authors ba JOIN authors a ON a.id = ba.author_id WHERE ba.book_id = b.id), ''),
         COALESCE((SELECT s.name FROM series s WHERE s.id = b.series_id), ''),
         COALESCE((SELECT group_concat(t.name, ' ') FROM book_tags bt JOIN tags t ON t.id = bt.tag_id WHERE bt.book_id = b.id), ''),
         COALESCE(b.description, '')
  FROM books b WHERE b.series_id = new.id;
END;
