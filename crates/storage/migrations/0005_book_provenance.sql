-- 0005: book provenance for merge/split (plan §11 lifecycle).
--
-- `provenance_json` is a versioned JSON object recording where a book came
-- from, on the row that describes it:
--   merge survivor: {"v":1,"merged_from":["<loser uuid>", ...]}
--     (accumulated: a survivor that absorbs further books keeps its prior
--     merged-from list and appends the new losers, de-duplicated)
--   merge loser (now hidden): {"v":1,"merged_into_uuid":"<survivor uuid>"}
--     (any prior merged_from list on that row is preserved)
--   split product: {"v":1,"split_from_uuid":"<source uuid>"}
--   ordinary books: {"v":1} (no provenance keys)
-- The column is provenance only: dropping it (rollback) restores the prior
-- schema without touching books, files, or user state.

ALTER TABLE books ADD COLUMN provenance_json TEXT NOT NULL DEFAULT '{"v":1}';
