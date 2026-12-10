-- 0004: public uuid for shelves (the table predates the uuid convention;
-- internal rowids are never exposed over the API). Existing rows are
-- backfilled by `Db::open` (a migration cannot mint v7 uuids in SQL).

ALTER TABLE shelves ADD COLUMN uuid TEXT;
CREATE UNIQUE INDEX idx_shelves_uuid ON shelves (uuid);
