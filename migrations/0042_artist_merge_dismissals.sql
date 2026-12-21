-- Operator decisions that two artist accounts are not the same person. Pairs
-- follow account identity, so later group merges and unlinks keep the decision.
CREATE TABLE artist_merge_dismissals (
    left_account_id  INTEGER NOT NULL REFERENCES authors (id) ON DELETE CASCADE,
    right_account_id INTEGER NOT NULL REFERENCES authors (id) ON DELETE CASCADE,
    created_at       TEXT NOT NULL,
    PRIMARY KEY (left_account_id, right_account_id),
    CHECK (left_account_id < right_account_id)
);
