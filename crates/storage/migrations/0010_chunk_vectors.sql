-- 0010: semantic vectors for full-text chunks (Phase B).
--
-- Design (see the Step 0 compatibility spike in the report): sqlite-vec
-- cannot be registered under this repo's `unsafe_code = forbid` (WASM of
-- `sqlite3_auto_extension` is an unsafe FFI call; sqlx 0.9 offers no
-- auto-extension hook), and `vec0` virtual tables add nothing over the
-- exact cosine scan at personal-library scale. So embeddings live in a
-- plain BLOB column, scored in Rust (cosine = dot of L2-normalized
-- vectors), filtered by collection ACL in SQL BEFORE the scan.
--
-- Vectors are keyed by `chunks.id` (Phase A handoff: chunks ARE the
-- unit; there is deliberately no second chunk identity).

CREATE TABLE chunk_vectors (
  chunk_id  INTEGER PRIMARY KEY REFERENCES chunks (id) ON DELETE CASCADE,
  embedding BLOB NOT NULL
) STRICT;

-- Embedding identity ("model:dims:provider") for one file's vectors:
-- a fingerprinted chunk row whose identity differs must be re-embedded,
-- never silently reused.
ALTER TABLE chunk_index_state ADD COLUMN embedding_identity TEXT;

-- Extend the deletion trigger so vector cleanup is explicit in the trigger
-- itself (the FK CASCADE would already cover it; the trigger makes the
-- contract visible and testable).
DROP TRIGGER IF EXISTS chunks_ad;

CREATE TRIGGER chunks_ad AFTER DELETE ON chunks BEGIN
  INSERT INTO chunks_fts (chunks_fts, rowid, content) VALUES ('delete', old.id, old.content);
  DELETE FROM chunk_vectors WHERE chunk_id = old.id;
END;
