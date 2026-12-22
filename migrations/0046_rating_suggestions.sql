CREATE TABLE post_rating_suggestions (
    post_id     INTEGER PRIMARY KEY REFERENCES posts (id) ON DELETE CASCADE,
    fingerprint TEXT,
    label       TEXT,
    score       REAL,
    scores      TEXT,
    model       TEXT,
    images      TEXT NOT NULL DEFAULT '[]',
    created_at  TEXT
);
