CREATE TABLE media_embeddings (
    blob_hash  TEXT NOT NULL REFERENCES blobs (hash) ON DELETE CASCADE,
    model      TEXT NOT NULL,
    dimensions INTEGER NOT NULL,
    vector     BLOB NOT NULL,
    created_at TEXT NOT NULL,
    PRIMARY KEY (blob_hash, model)
);

CREATE TABLE embedding_failures (
    blob_hash       TEXT NOT NULL,
    model           TEXT NOT NULL,
    attempts        INTEGER NOT NULL DEFAULT 0,
    last_error      TEXT,
    next_attempt_at TEXT,
    PRIMARY KEY (blob_hash, model)
);
