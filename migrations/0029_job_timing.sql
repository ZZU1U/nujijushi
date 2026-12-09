-- Keep queue time and progress updates separate from the measured runtime.
-- Historical jobs have no reliable start time, so leave their timing unknown.
ALTER TABLE jobs ADD COLUMN started_at TEXT;
ALTER TABLE jobs ADD COLUMN finished_at TEXT;
