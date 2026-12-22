-- Audit trail of review outcomes used by the approval-likelihood estimate.
CREATE TABLE post_review_decisions (
    id         INTEGER PRIMARY KEY AUTOINCREMENT,
    post_id    INTEGER NOT NULL REFERENCES posts (id) ON DELETE CASCADE,
    decision   TEXT NOT NULL CHECK (decision IN ('approved', 'rejected')),
    actor      TEXT,
    origin     TEXT NOT NULL DEFAULT 'manual',
    created_at TEXT NOT NULL
);
CREATE INDEX idx_post_review_decisions_post ON post_review_decisions (post_id, created_at);

-- Seed the log with existing verdicts once. `updated_at` is the best available
-- timestamp for when the post reached its current state.
INSERT INTO post_review_decisions (post_id, decision, actor, origin, created_at)
SELECT id, state, NULL, 'backfill', updated_at
FROM posts
WHERE state IN ('approved', 'rejected');
