-- 0008: initiator-scoped job visibility (plan §7 row "Jobs
-- list/status/cancel": admin, or initiator for own jobs).
--
-- CHOICE (documented): `initiator_user_id` is NULLABLE. NULL means a
-- CLI/system/watcher job with no user initiator; those rows are
-- admin-visible only (the stricter default: a non-admin can never see
-- a NULL-initiator job, even by guessing its id). HTTP enqueue sites
-- (scan, move, suggestions refresh) stamp the authenticated caller's
-- user id; CLI/system callers pass NULL. Existing rows stay NULL.
--
-- `ON DELETE SET NULL`: deleting a user must not delete their job
-- history, and the row only becomes admin-only. Re-enqueueing an
-- existing idempotency key returns the first row, so the initiator
-- stays with the first enqueuer and is never overwritten by a later
-- caller (see `Db::enqueue_job`).
--
-- Rollback: DROP INDEX idx_jobs_initiator; ALTER TABLE jobs DROP COLUMN
-- initiator_user_id; (in that order; no other table references it.)

ALTER TABLE jobs ADD COLUMN initiator_user_id INTEGER REFERENCES users (id) ON DELETE SET NULL;

CREATE INDEX idx_jobs_initiator ON jobs (initiator_user_id, id DESC);
