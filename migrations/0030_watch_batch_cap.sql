-- Raise the first-check discovery limit from 100 to 3000.
--
-- SQLite cannot widen a CHECK constraint in place, so rebuild the table with
-- every column and constraint copied. migrate() disables foreign keys around
-- this migration: watched_items and watched_pixiv_seen must keep their
-- REFERENCES clauses and rows while the parent table is replaced.
CREATE TABLE watched_sources_new (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    name TEXT NOT NULL,
    url TEXT NOT NULL UNIQUE,
    initial_batch INTEGER NOT NULL CHECK (initial_batch BETWEEN 1 AND 3000),
    checkpoint TEXT,
    last_job_id INTEGER REFERENCES jobs (id) ON DELETE SET NULL,
    enabled INTEGER NOT NULL DEFAULT 1 CHECK (enabled IN (0, 1)),
    last_run_at TEXT,
    pixiv_baselined INTEGER NOT NULL DEFAULT 0 CHECK (pixiv_baselined IN (0, 1))
);

INSERT INTO watched_sources_new
    (id, name, url, initial_batch, checkpoint, last_job_id, enabled, last_run_at, pixiv_baselined)
SELECT id, name, url, initial_batch, checkpoint, last_job_id, enabled, last_run_at, pixiv_baselined
FROM watched_sources;

DROP TABLE watched_sources;

ALTER TABLE watched_sources_new RENAME TO watched_sources;
