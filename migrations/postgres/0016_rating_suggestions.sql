CREATE TABLE post_rating_suggestions (
    post_id     BIGINT PRIMARY KEY REFERENCES posts (id) ON DELETE CASCADE,
    fingerprint TEXT,
    label       TEXT,
    score       DOUBLE PRECISION,
    scores      TEXT,
    model       TEXT,
    images      TEXT NOT NULL DEFAULT '[]',
    created_at  TEXT
);
