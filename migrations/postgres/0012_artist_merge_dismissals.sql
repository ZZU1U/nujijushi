CREATE TABLE artist_merge_dismissals (
    left_account_id  BIGINT NOT NULL REFERENCES authors (id) ON DELETE CASCADE,
    right_account_id BIGINT NOT NULL REFERENCES authors (id) ON DELETE CASCADE,
    created_at       TEXT NOT NULL,
    PRIMARY KEY (left_account_id, right_account_id),
    CHECK (left_account_id < right_account_id)
);
