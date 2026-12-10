-- 0003: absolute session expiry (idle + absolute enforcement, plan 6.3).

ALTER TABLE sessions ADD COLUMN absolute_expires_at TEXT;
