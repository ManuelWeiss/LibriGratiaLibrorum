-- 0011: backfill authors.sort with the surname-aware key.
--
-- CHOICE (documented): `authors.sort` was historically written as a
-- copy of `name`. New ingest computes it in Rust (`author_sort_key`:
-- inverted "Last, First" verbatim, plain "First Last" -> "Last First",
-- single word verbatim, case-preserving, only the last token moves).
-- SQL cannot replicate that token rotation exactly without a fragile
-- last-space expression, so this migration handles the two-token
-- plain case in SQL and `Db::open` finishes the job in Rust with the
-- exact `author_sort_key` function (idempotent: it rewrites only rows
-- whose stored sort differs from the computed key). The Rust pass
-- covers multi-token names, extra whitespace, and any row this
-- statement skips; the conjunction is a no-op for inverted names
-- (their key IS the name) and for already-correct rows.
--
-- Two-token plain form: exactly one space, no leading/trailing or
-- doubled spaces, first token not ending in a comma (inverted check).
-- `instr(substr(name, instr(name, ' ') + 1), ' ') = 0` pins the
-- exactly-one-space shape.

UPDATE authors
SET sort = substr(name, instr(name, ' ') + 1) || ' ' || substr(name, 1, instr(name, ' ') - 1)
WHERE sort = name
  AND name = trim(name)
  AND instr(name, ' ') > 0
  AND instr(substr(name, instr(name, ' ') + 1), ' ') = 0
  AND instr(name, '  ') = 0
  AND substr(name, instr(name, ' ') - 1, 1) <> ',';
