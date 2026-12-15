-- 0007: merge suggestions queue (plan §12 item 4, suggest-only).
--
-- CHOICE (documented): ONE ROW PER GROUP in `merge_suggestions` plus a
-- `merge_suggestion_members` join, NOT one row per pair. A candidate group
-- can hold N > 2 books (e.g. three editions sharing one ISBN); a per-pair
-- table would fragment that set, need reassembly on accept, and over-count
-- the queue. `group_key` is the deterministic identity of the group (see
-- `src/suggestions.rs`): `id:{scheme}:{normalized_value}` for identifier
-- matches and `ta:{blake3 hex}` for title+author matches. `UNIQUE(group_key)`
-- + `INSERT ... ON CONFLICT DO NOTHING` is the idempotency mechanism: a
-- re-run of the suggest job never duplicates a pending group.
--
-- `state` is `pending` | `dismissed`. Dismiss is a TOMBSTONE, not a delete:
-- the dismissed row (and its members) stays, and the generator never
-- touches dismissed rows (neither resurrects nor rewrites members), so a
-- dismiss survives later job runs. Accept-merge HARD-DELETES the row (the
-- merge already hid the losers, so the group can no longer qualify — a
-- later generation only sees the survivor). Stale pending rows (books
-- edited/merged/deleted since) are pruned by the generator, which deletes
-- pending groups whose `group_key` is no longer in the desired set.
--
-- `reason` is `identifier` (same normalized identifier, score 1.0) or
-- `title_author` (same normalized title-sort + first-author sort, score
-- 0.9). Both are exact normalized equality — there is NO fuzzy matching
-- (documented threshold: a deterministic exact match is the whole
-- heuristic; anything softer would risk false suggestions). `detail` is
-- human-readable provenance for the UI ("isbn 9780…" / "title+author: …"),
-- truncated at write time, never a secret.
-- The generator considers only non-hidden books with >= 1 present file
-- (the library-wide candidate set); per-caller visibility is enforced at
-- READ time in `list_visible_suggestions` (strict: every member must be
-- visible, mirroring the exact-duplicate listing), never at generation
-- time, so one stored row serves every caller.
-- Rollback: DROP both tables (suggestions are ephemeral curation state;
-- books, files, and merges are untouched).

CREATE TABLE merge_suggestions (
  id         INTEGER PRIMARY KEY,
  group_key  TEXT NOT NULL UNIQUE,
  reason     TEXT NOT NULL CHECK (reason IN ('identifier', 'title_author')),
  score      REAL NOT NULL CHECK (score >= 0 AND score <= 1),
  detail     TEXT NOT NULL DEFAULT '',
  state      TEXT NOT NULL DEFAULT 'pending' CHECK (state IN ('pending', 'dismissed')),
  created_at TEXT NOT NULL DEFAULT (datetime('now')),
  updated_at TEXT NOT NULL DEFAULT (datetime('now'))
) STRICT;

CREATE TABLE merge_suggestion_members (
  suggestion_id INTEGER NOT NULL REFERENCES merge_suggestions (id) ON DELETE CASCADE,
  book_id       INTEGER NOT NULL REFERENCES books (id) ON DELETE CASCADE,
  PRIMARY KEY (suggestion_id, book_id)
) STRICT;

CREATE INDEX idx_merge_suggestion_members_book ON merge_suggestion_members (book_id);
