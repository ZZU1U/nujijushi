-- Author-scoped recurring media: when an author keeps posting the same
-- artwork, a rule hides that blob in every post (existing and future) by the
-- author. Hiding reuses media_hidden_sources, keyed by the archive-order
-- occurrence of the blob within the post's source gallery.
CREATE TABLE recurring_media (
    blob_hash TEXT NOT NULL REFERENCES blobs (hash) ON DELETE CASCADE,
    author_id INTEGER NOT NULL REFERENCES authors (id) ON DELETE CASCADE,
    created_at TEXT NOT NULL,
    PRIMARY KEY (blob_hash, author_id)
);
