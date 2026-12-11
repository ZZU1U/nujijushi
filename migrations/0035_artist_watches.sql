-- A watch can follow one archive artist account. Detaching or deleting the
-- account leaves the watch itself alone.
ALTER TABLE watched_sources ADD COLUMN author_id INTEGER REFERENCES authors (id) ON DELETE SET NULL;

CREATE INDEX idx_watched_sources_author ON watched_sources (author_id);
