CREATE TABLE IF NOT EXISTS post_rating_suggestions (
    post_id     BIGINT NOT NULL,
    fingerprint TEXT,
    label       TEXT,
    score       DOUBLE,
    scores      MEDIUMTEXT,
    model       VARCHAR(255),
    images      MEDIUMTEXT NOT NULL DEFAULT ('[]'),
    created_at  VARCHAR(64),
    PRIMARY KEY (post_id),
    CONSTRAINT fk_post_rating_suggestions_post FOREIGN KEY (post_id)
        REFERENCES posts (id) ON DELETE CASCADE
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_0900_ai_ci;
