CREATE TABLE IF NOT EXISTS media_embeddings (
    blob_hash  VARCHAR(128) NOT NULL,
    model      VARCHAR(255) NOT NULL,
    dimensions BIGINT NOT NULL,
    vector     LONGBLOB NOT NULL,
    created_at VARCHAR(64) NOT NULL,
    PRIMARY KEY (blob_hash, model),
    CONSTRAINT fk_media_embeddings_blob FOREIGN KEY (blob_hash)
        REFERENCES blobs (hash) ON DELETE CASCADE
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_0900_ai_ci;

CREATE TABLE IF NOT EXISTS embedding_failures (
    blob_hash       VARCHAR(128) NOT NULL,
    model           VARCHAR(255) NOT NULL,
    attempts        BIGINT NOT NULL DEFAULT 0,
    last_error      TEXT,
    next_attempt_at VARCHAR(64),
    PRIMARY KEY (blob_hash, model)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_0900_ai_ci;
