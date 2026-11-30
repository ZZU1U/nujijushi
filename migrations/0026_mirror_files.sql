-- Which exact file each restorable sink holds for a post, so local copies can
-- be reclaimed once every enabled sink has the current archive. A row exists
-- only for a file that was uploaded (or that a previous upload of the same
-- content placed at the same key), and `archived_at` is set when the local
-- copy has been removed - the sink is then the only copy.
CREATE TABLE mirror_files (
    post_id INTEGER NOT NULL REFERENCES posts (id) ON DELETE CASCADE,
    sink TEXT NOT NULL,
    role TEXT NOT NULL,
    blob_hash TEXT NOT NULL REFERENCES blobs (hash) ON DELETE CASCADE,
    object_key TEXT NOT NULL,
    bytes INTEGER NOT NULL DEFAULT 0,
    archived_at TEXT,
    PRIMARY KEY (post_id, sink, role, blob_hash, object_key)
);
CREATE INDEX idx_mirror_files_blob ON mirror_files (blob_hash);
